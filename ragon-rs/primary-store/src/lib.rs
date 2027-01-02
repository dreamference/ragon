//! The OS user's primary binding and Codex credential, serialized by an OS file lock.
//! A writer holds the same lock from checking the previous generation through publishing the next.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ragon_supervisor::private_file;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Account,
    Key,
}

/// The authority confirmed for this operating-system user. No field contains a credential.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Primary {
    pub primary_id: String,
    pub primary_name: String,
    pub authority_sha256: String,
    /// Machine authority attested by the cluster door, when it differs from the cluster CA.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_sha256: Option<String>,
    pub kind: Option<Kind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_mark: Option<String>,
}

impl Primary {
    fn valid(&self) -> bool {
        !self.primary_id.is_empty()
            && !self.primary_name.is_empty()
            && self.authority_sha256.len() == 64
            && self.authority_sha256.bytes().all(|b| b.is_ascii_hexdigit())
    }

    /// Whether this is the primary of `former`, also after it proved the cluster authority of the
    /// machine that `former` was bound to.
    fn succeeds(&self, former: &Self) -> bool {
        self.primary_id == former.primary_id
            && (self.authority_sha256 == former.authority_sha256
                || self.machine_sha256.as_ref() == Some(&former.authority_sha256))
    }

    /// Whether the sign-in that a caller read as `former` is still the stored one.
    fn holds(&self, former: &Self) -> bool {
        self == former
            || (self.generation.is_some()
                && self.generation == former.generation
                && self.kind == former.kind
                && self.key_mark == former.key_mark
                && self.succeeds(former))
    }

    fn accepts(&self, entry: &Value) -> bool {
        match (self.kind, credential(entry)) {
            (Some(Kind::Account), Some(Identity::Account { primary, .. })) => {
                self.key_mark.is_none() && self.primary_id == primary
            }
            (Some(Kind::Key), Some(Identity::Key(mark))) => self.key_mark.as_ref() == Some(&mark),
            _ => false,
        }
    }

    fn with_entry(mut self, entry: &Value) -> io::Result<Self> {
        match credential(entry) {
            Some(Identity::Account { primary, .. }) if primary == self.primary_id => {
                self.kind = Some(Kind::Account);
                self.key_mark = None;
            }
            Some(Identity::Key(mark)) => {
                self.kind = Some(Kind::Key);
                self.key_mark = Some(mark);
            }
            _ => return Err(refused()),
        }
        Ok(self)
    }
}

#[derive(Eq, PartialEq)]
enum Identity {
    Key(String),
    Account { primary: String, subject: String },
}

/// Domain-separated mark used in the public status document and the binding.
pub fn key_mark(key: &str) -> String {
    let digest = Sha256::new()
        .chain_update(b"ragon api key\0")
        .chain_update(key.as_bytes())
        .finalize();
    digest[..16].iter().map(|b| format!("{b:02x}")).collect()
}

fn credential(entry: &Value) -> Option<Identity> {
    let doc = entry.as_object()?;
    if doc.contains_key("version")
        || [
            "agent_identity",
            "personal_access_token",
            "bedrock_api_key",
            "bedrock_access_keys",
        ]
        .iter()
        .any(|name| doc.get(*name).is_some_and(|v| !v.is_null()))
    {
        return None;
    }
    let mode = entry.get("auth_mode").filter(|v| !v.is_null());
    let key = entry.get("OPENAI_API_KEY").filter(|v| !v.is_null());
    let tokens = entry.get("tokens").filter(|v| !v.is_null());
    match (key, tokens) {
        (Some(key), None) if mode.is_none_or(|v| v == "apikey") => Some(Identity::Key(key_mark(
            key.as_str().filter(|s| !s.trim().is_empty())?,
        ))),
        (None, Some(tokens)) if mode.is_none_or(|v| v == "chatgpt") => {
            let text = |field: &str| tokens.get(field)?.as_str().filter(|s| !s.is_empty());
            text("access_token")?;
            let payload = text("id_token")?.split('.').nth(1)?;
            let claims: Value =
                serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
            let primary = claims["https://ragon.dev/auth"]["org"]
                .as_str()
                .filter(|s| !s.is_empty())?;
            let subject = claims["sub"].as_str().filter(|s| !s.is_empty())?;
            Some(Identity::Account {
                primary: primary.into(),
                subject: subject.into(),
            })
        }
        _ => None,
    }
}

fn refused() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "The sign-in does not match the confirmed primary or account.",
    )
}

fn lock(home: &Path) -> io::Result<File> {
    fs::create_dir_all(home)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let path = home.join("sign-in.lock");
    let file = match File::open(&path) {
        Ok(existing) => existing,
        Err(e) if e.kind() == io::ErrorKind::NotFound => options.open(path)?,
        Err(e) => return Err(e),
    };
    #[cfg(not(windows))]
    file.lock()?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{LOCKFILE_EXCLUSIVE_LOCK, LockFileEx};
        // Byte zero is also locked by the pairing client's msvcrt.locking.
        let mut region = Default::default();
        if unsafe {
            LockFileEx(
                file.as_raw_handle(),
                LOCKFILE_EXCLUSIVE_LOCK,
                0,
                1,
                0,
                &mut region,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(file)
}

fn writer_lock(home: &Path) -> io::Result<File> {
    let file = lock(home)?;
    recover(home)?;
    remove_folder(&home.join(PENDING))?;
    return_kept(home)?;
    Ok(file)
}

fn remove_folder(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Staged files of a writer. The next writer removes what an interrupted one left here.
const PENDING: &str = ".sign-in-pending";
const BEFORE: &str = ".sign-in-pending/before.json";

/// The files that a replacement takes the place of, written before it changes the first of them.
/// Until it is moved away, in one rename when the new pair is complete, the old sign-in is the stored one.
#[derive(Deserialize, Serialize)]
struct Before {
    next: Vec<u8>,
    record: Option<Vec<u8>>,
    credential: Option<Vec<u8>>,
    history: Option<Vec<u8>>,
    #[serde(default)]
    migration: Option<MigrationBefore>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adopted_credential: Option<Vec<u8>>,
}

#[derive(Deserialize, Serialize)]
struct MigrationBefore {
    update: Option<Vec<u8>>,
    archive: Option<Vec<u8>>,
}

impl Before {
    fn put_back(&self, home: &Path) -> io::Result<()> {
        // A list that cannot be restored must not stand in the way of the sign-in.
        let _ = restore(&home.join(HISTORY), self.history.as_deref());
        let auth = home.join("auth.json");
        // Some programs read the two files themselves: neither record ever stands beside the other's
        // credential. A cut-off restore is signed out for them.
        let current_auth = bytes_if_present(&auth)?;
        let restore_auth =
            self.adopted_credential.is_none() || current_auth == self.adopted_credential;
        // Adoption restores the credential atomically. A second stop must leave the adopted
        // bytes available to distinguish our write from another writer's change.
        if self.adopted_credential.is_none() && current_auth != self.credential {
            remove(&auth)?;
        }
        restore(&home.join("primary.json"), self.record.as_deref())?;
        if restore_auth {
            restore(&auth, self.credential.as_deref())?;
        }
        if let Some(migration) = &self.migration {
            restore(&home.join(UPDATE), migration.update.as_deref())?;
            restore(&home.join(ARCHIVE), migration.archive.as_deref())?;
        }
        remove(&home.join(BEFORE)).map(drop)
    }
}

fn restore(path: &Path, bytes: Option<&[u8]>) -> io::Result<()> {
    if bytes_if_present(path)?.as_deref() == bytes {
        return Ok(());
    }
    match bytes {
        Some(bytes) => private_file::write(path, bytes),
        None => remove(path).map(drop),
    }
}

/// The replacement that is not complete, unless something else changed the record since.
fn unfinished(home: &Path) -> io::Result<Option<Before>> {
    let Some(before) = read_file::<Before>(&home.join(BEFORE))? else {
        return Ok(None);
    };
    let now = bytes_if_present(&home.join("primary.json"))?;
    Ok((now == before.record || now.as_ref() == Some(&before.next)).then_some(before))
}

/// Put the old sign-in back after a replacement that was cut off. The caller holds the lock.
fn recover(home: &Path) -> io::Result<()> {
    unfinished(home)?.map_or(Ok(()), |before| before.put_back(home))
}

/// Links that a replacement moved aside, beside the record of the sign-in they are of, and beside the
/// next one of the same account when that signs in again while a link still waits here.
const KEPT: &str = ".sign-in-kept";
const NEXT_OWNER: &str = "next.json";

/// Put kept links back while their sign-in is still the stored one. Another one never gets them.
fn return_kept(home: &Path) -> io::Result<()> {
    let kept = home.join(KEPT);
    let stored = primary(home)?;
    let mut owned = false;
    for name in ["primary.json", NEXT_OWNER] {
        let owner = read_file::<Primary>(&kept.join(name))?;
        owned |= owner.is_some_and(|owner| stored.as_ref().is_some_and(|now| now.holds(&owner)));
    }
    if owned && !move_back(home) {
        return Ok(());
    }
    remove_folder(&kept)
}

/// Whether no link waits any more. One that still cannot be put back does not hold up the others.
fn move_back(home: &Path) -> bool {
    let mut settled = true;
    for link in [SERVED_ACCOUNT, DEVICE_COOKIE, SYNC_PAIRING] {
        let (from, to) = (home.join(KEPT).join(link), home.join(link));
        settled &= match from.symlink_metadata() {
            // A link made since then stays. Anything else in its place is none, and the kept one waits.
            Ok(_) => match linked(&to) {
                Ok(true) => accepted(link, &to),
                Ok(false) => move_link(&from, &to).is_ok(),
                Err(_) => false,
            },
            Err(e) => matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ),
        };
    }
    settled
}

/// Whether a link is at its place. A folder of that name is none.
fn linked(path: &Path) -> io::Result<bool> {
    match fs::metadata(path) {
        Ok(found) => Ok(found.is_file()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Whether the program that reads this link would take what the file holds, by that program's own rule.
fn accepted(link: &str, path: &Path) -> bool {
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    match link {
        // `DeviceFile::parse` in ragon-rs/sync/src/config.rs.
        SYNC_PAIRING => toml::from_str::<toml::Table>(&text).is_ok_and(|table| {
            ["device", "secret"]
                .iter()
                .all(|key| table.get(*key).is_some_and(toml::Value::is_str))
        }),
        SERVED_ACCOUNT => {
            serde_json::from_str::<Value>(&text).is_ok_and(|served| served["user_id"].is_string())
        }
        _ => !text.trim().is_empty(),
    }
}

/// Whether a link is to move aside: never a file that is none over the one which waits there.
fn movable(home: &Path, link: &str) -> io::Result<bool> {
    let place = home.join(link);
    Ok(linked(&place)?
        && (accepted(link, &place) || !linked(&home.join(KEPT).join(link)).unwrap_or(false)))
}

fn move_link(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder)?;
    }
    rename(from, to)
}

fn read_file<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Read only the non-secret binding. Unattended runs may call this without opening auth.json.
pub fn primary(home: &Path) -> io::Result<Option<Primary>> {
    let record = match unfinished(home)? {
        Some(before) => before
            .record
            .and_then(|bytes| serde_json::from_slice(&bytes).ok()),
        None => read_file(&home.join("primary.json"))?,
    };
    Ok(record.filter(Primary::valid))
}

/// Read the credential and binding together. A partial replacement or an old file is signed out.
fn read(home: &Path) -> io::Result<Option<(Primary, Value)>> {
    if primary(home)?.is_none() {
        return Ok(None);
    }
    let _guard = lock(home)?;
    // For the programs that read the files themselves. In a home that cannot be written they stay.
    let _ = recover(home);
    let Some(binding) = primary(home)? else {
        return Ok(None);
    };
    let entry: Option<Value> = match unfinished(home)? {
        Some(before) => before
            .credential
            .and_then(|bytes| serde_json::from_slice(&bytes).ok()),
        None => read_file(&home.join("auth.json"))?,
    };
    Ok(entry
        .filter(|value| binding.accepts(value))
        .map(|value| (binding, value)))
}

/// Return the credential only for the generation selected by the caller.
pub fn read_bound(home: &Path, expected: &Primary) -> io::Result<Option<Value>> {
    Ok(read(home)?.and_then(|(actual, entry)| actual.holds(expected).then_some(entry)))
}

/// Details used for offline status. No bearer is exposed by this interface.
pub struct Status {
    pub primary: Primary,
    pub user: Option<String>,
    pub role: Option<String>,
}

pub fn status(home: &Path) -> io::Result<Option<Status>> {
    let Some((primary, entry)) = read(home)? else {
        return Ok(None);
    };
    let claims = entry
        .pointer("/tokens/id_token")
        .and_then(Value::as_str)
        .and_then(|token| token.split('.').nth(1))
        .and_then(|payload| URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok())
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let user = claims
        .as_ref()
        .and_then(|c| {
            ["preferred_username", "username", "sub"]
                .iter()
                .find_map(|k| c[*k].as_str())
        })
        .map(str::to_owned);
    let role = claims.as_ref().map(|c| {
        c.pointer("/https:~1~1api.openai.com~1auth/chatgpt_plan_type")
            .and_then(Value::as_str)
            .unwrap_or("user")
            .to_owned()
    });
    Ok(Some(Status {
        primary,
        user,
        role,
    }))
}

fn put(home: &Path, name: &str, value: &impl Serialize) -> io::Result<()> {
    private_file::write(&home.join(name), &serde_json::to_vec_pretty(value)?)
}

fn remove(path: &Path) -> io::Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Commit a successful launcher sign-in only if the binding which the user agreed to replace is current.
pub fn replace(
    home: &Path,
    expected: Option<&Primary>,
    next: Primary,
    entry: &Value,
    agreed: bool,
) -> io::Result<Primary> {
    if !next.valid() {
        return Err(refused());
    }
    let mut next = next.with_entry(entry)?;
    next.generation = Some(uuid::Uuid::new_v4().to_string());
    let _guard = writer_lock(home)?;
    let current = current(home, expected)?;
    // A record without a credential has no sign-in that could be lost.
    if !agreed && let Some(old) = current.filter(|old| old.kind.is_some()) {
        let same_binding = next.succeeds(&old);
        let same_sign_in = read_file::<Value>(&home.join("auth.json"))?.is_some_and(|previous| {
            old.accepts(&previous) && credential(&previous) == credential(entry)
        });
        if !same_binding || !same_sign_in {
            return Err(io::Error::other(
                "Confirm replacement of the existing sign-in with --replace.",
            ));
        }
    }
    publish(home, &next, Some(entry), rename)?;

    Ok(next)
}

/// The stored record, when it is still the one the caller acts on.
fn current(home: &Path, expected: Option<&Primary>) -> io::Result<Option<Primary>> {
    let stored = primary(home)?;
    let same = match (&stored, expected) {
        (Some(stored), Some(expected)) => stored.holds(expected),
        (None, None) => true,
        _ => false,
    };
    same.then_some(stored).ok_or_else(refused)
}

/// Whether two entries are of one account of one primary, or are one key.
pub fn same_identity(one: &Value, other: &Value) -> bool {
    credential(one).is_some_and(|identity| credential(other) == Some(identity))
}

/// Keep the credential and its generation when the primary proves its cluster authority.
pub fn update_authority(
    home: &Path,
    expected: &Primary,
    authority: String,
    machine: String,
) -> io::Result<Primary> {
    let _guard = writer_lock(home)?;
    let mut next = current(home, Some(expected))?.ok_or_else(refused)?;
    next.authority_sha256 = authority;
    next.machine_sha256 = Some(machine);
    if !next.valid() {
        return Err(refused());
    }
    put(home, "primary.json", &next)?;
    Ok(next)
}

/// Record a confirmed primary even when it has accounts disabled. A stored sign-in is refused,
/// unless the user agreed that this primary takes its place: then it is removed with its links. A file
/// that no record binds is no sign-in: it stays, and this record never adopts it.
pub fn bind(
    home: &Path,
    expected: Option<&Primary>,
    mut next: Primary,
    agreed: bool,
) -> io::Result<Primary> {
    if !next.valid() || next.kind.is_some() || next.key_mark.is_some() {
        return Err(refused());
    }
    let _guard = writer_lock(home)?;
    let expected = current(home, expected)?;
    next.generation = Some(uuid::Uuid::new_v4().to_string());
    let signed_in = expected.as_ref().is_some_and(|p| p.kind.is_some());
    if signed_in && !agreed {
        return Err(refused());
    }
    if signed_in || expected.is_some_and(|old| !next.succeeds(&old)) {
        publish(home, &next, None, rename)?;
    } else {
        put(home, "primary.json", &next)?;
    }
    Ok(next)
}

fn rename(old: &Path, new: &Path) -> io::Result<()> {
    #[cfg(windows)]
    for _ in 0..10 {
        match fs::rename(old, new) {
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 33)) => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            result => return result,
        }
    }
    fs::rename(old, new)
}

fn bytes_if_present(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

const HISTORY: &str = "primary-history.json";
const DAMAGED_HISTORY: &str = "primary-history.damaged.json";
const SERVED_ACCOUNT: &str = "web/served-account.json";
/// The session the primary gave this device when it was paired; only that primary may see it.
const DEVICE_COOKIE: &str = "web/device-cookie";
/// Written when a messenger was paired: the primary that its bridge serves (ragon-chat's bindings.rs).
const BRIDGES: &str = "chat/primary.json";

fn serves_account(home: &Path, old: &Value) -> io::Result<bool> {
    let Some(Identity::Account { subject, .. }) = credential(old) else {
        return Ok(false);
    };
    Ok(read_file::<Value>(&home.join(SERVED_ACCOUNT))?
        .and_then(|served| served["user_id"].as_str().map(str::to_owned))
        .is_some_and(|id| id == subject))
}

/// Links removed when this generation took the place of another sign-in.
pub fn unlinked(home: &Path, generation: &str) -> io::Result<Vec<String>> {
    let history = read_file::<Vec<Value>>(&home.join(HISTORY))?.unwrap_or_default();
    Ok(history
        .iter()
        .rev()
        .find(|row| row["generation"].as_str() == Some(generation))
        .and_then(|row| row["unlinked"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect())
}

fn publish(
    home: &Path,
    binding: &Primary,
    entry: Option<&Value>,
    move_file: impl Fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    publish_with_update(home, binding, entry, MigrationWrite::Clear, move_file).map(drop)
}

enum MigrationWrite<'a> {
    Clear,
    Adopt {
        update: &'a SignInUpdate,
        archive: &'a serde_json::Map<String, Value>,
        auth: &'a ObservedFile,
    },
    Repeat {
        auth: &'a ObservedFile,
    },
}

fn publish_with_update(
    home: &Path,
    binding: &Primary,
    entry: Option<&Value>,
    migration: MigrationWrite<'_>,
    move_file: impl Fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<bool> {
    let repeat = matches!(migration, MigrationWrite::Repeat { .. });
    let expected_auth = match migration {
        MigrationWrite::Adopt { auth, .. } | MigrationWrite::Repeat { auth } => Some(auth),
        MigrationWrite::Clear => None,
    };
    let pending = home.join(PENDING);
    fs::create_dir_all(&pending)?;
    let dir = tempfile::Builder::new()
        .prefix("pair-")
        .tempdir_in(pending)?;
    let staged = dir.path();
    put(staged, "primary.json", binding)?;
    if let Some(entry) = entry {
        put(staged, "auth.json", entry)?;
    }
    if let MigrationWrite::Adopt {
        update, archive, ..
    } = &migration
    {
        put(staged, UPDATE, update)?;
        if !archive.is_empty() {
            put(staged, ARCHIVE, archive)?;
        }
    }
    let record = home.join("primary.json");
    let auth = home.join("auth.json");
    let old_record = bytes_if_present(&record)?;
    let old_auth = bytes_if_present(&auth)?;
    // Whether the new record would take up the old credential: an account is known by its primary only.
    let adopted = old_auth
        .as_deref()
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
        .is_some_and(|before| binding.accepts(&before));
    let former = old_record
        .as_deref()
        .and_then(|bytes| serde_json::from_slice::<Primary>(bytes).ok());
    // A file that nothing bound stays until a sign-in takes its place.
    let unowned = entry.is_none() && former.as_ref().is_none_or(|old| old.kind.is_none());
    let credential_before = old_auth
        .as_deref()
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
        .filter(|before| former.as_ref().is_some_and(|old| old.accepts(before)));
    let replaced = former.filter(|old| {
        !binding.succeeds(old)
            || credential_before
                .as_ref()
                .is_some_and(|before| credential(before) != entry.and_then(credential))
    });
    let renewal = replaced.is_none() && credential_before.is_some();
    // For who reads the files themselves, the old credential goes first where a new record beside it would
    // sign in who was replaced, and where nothing takes its place.
    let removed = if entry.is_some() {
        adopted && !renewal
    } else {
        !unowned
    };
    let mut links = Vec::new();
    let mut changed_history = false;
    if let Some(old) = replaced {
        if let Some(before) = &credential_before
            && serves_account(home, before)?
        {
            links.push((SERVED_ACCOUNT, "Web account"));
        }
        if movable(home, DEVICE_COOKIE)? {
            links.push((DEVICE_COOKIE, "Paired device"));
        }
        if movable(home, SYNC_PAIRING)? {
            links.push((SYNC_PAIRING, "Sync"));
        }
        // These stay where they are: the primary alone keeps the sessions, and a bridge stops by itself.
        let mut stopped = Vec::new();
        if old.kind == Some(Kind::Account) {
            stopped.push("Remote sessions");
        }
        if home.join(BRIDGES).try_exists()? {
            stopped.push("Messenger bridges");
        }
        let history_path = home.join(HISTORY);
        let mut history: Vec<Value> = match bytes_if_present(&history_path)? {
            // A damaged list is set aside: it must not stand in the way of a sign-in.
            Some(bytes) => match serde_json::from_slice(&bytes) {
                Ok(rows) => rows,
                Err(_) => {
                    private_file::write(&home.join(DAMAGED_HISTORY), &bytes)?;
                    Vec::new()
                }
            },
            None => Vec::new(),
        };
        let until = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis();
        history.push(serde_json::json!({"primary_id":old.primary_id,"name":old.primary_name,"until":until,
            "generation":binding.generation,"unlinked":links.iter().map(|(_, label)| *label).chain(stopped).collect::<Vec<_>>()}));
        put(staged, HISTORY, &history)?;
        changed_history = true;
    }
    let kept = home.join(KEPT);
    // Another sign-in's links go aside with their owner; what already waits for this account stays its own.
    let waiting = renewal && kept.try_exists()?;
    if let Some(bytes) = &old_record
        && (waiting || !links.is_empty())
    {
        private_file::write(&kept.join("primary.json"), bytes)?;
    }
    if waiting {
        put(&kept, NEXT_OWNER, binding)?;
    }
    let next_auth = staged.join("auth.json");
    let before = Before {
        adopted_credential: expected_auth.map(|_| fs::read(&next_auth)).transpose()?,
        next: fs::read(staged.join("primary.json"))?,
        record: old_record,
        credential: old_auth,
        history: bytes_if_present(&home.join(HISTORY))?,
        migration: match migration {
            MigrationWrite::Repeat { .. } => None,
            _ => Some(MigrationBefore {
                update: bytes_if_present(&home.join(UPDATE))?,
                archive: bytes_if_present(&home.join(ARCHIVE))?,
            }),
        },
    };
    private_file::write(&home.join(BEFORE), &serde_json::to_vec(&before)?)?;
    let install = (|| {
        if let Some(expected_auth) = expected_auth {
            // Legacy renewals can ignore both locks. Keep the final observation beside the rename.
            if &observe(home, Path::new("auth.json"))? != expected_auth {
                remove(&home.join(BEFORE))?;
                return Ok(false);
            }
            move_file(&next_auth, &auth)?;
        } else if removed {
            remove(&auth)?;
        }
        for (link, _) in &links {
            move_link(&home.join(link), &kept.join(link))?;
        }
        if changed_history {
            rename(&staged.join(HISTORY), &home.join(HISTORY))?;
        }
        if !matches!(migration, MigrationWrite::Repeat { .. }) {
            move_file(&staged.join("primary.json"), &record)?;
        }
        if expected_auth.is_none() && entry.is_some() {
            move_file(&next_auth, &auth)?;
        }
        match migration {
            MigrationWrite::Clear => {
                remove(&home.join(ARCHIVE))?;
                remove(&home.join(UPDATE))?;
            }
            MigrationWrite::Adopt { archive, .. } => {
                if archive.is_empty() {
                    remove(&home.join(ARCHIVE))?;
                } else {
                    move_file(&staged.join(ARCHIVE), &home.join(ARCHIVE))?;
                }
                move_file(&staged.join(UPDATE), &home.join(UPDATE))?;
            }
            MigrationWrite::Repeat { .. } => {}
        }
        // From here on the new sign-in is the stored one.
        move_file(&home.join(BEFORE), &staged.join("before.json"))?;
        Ok(true)
    })();
    match install {
        Ok(false) => return Ok(false),
        Ok(true) => {}
        Err(error) => {
            // The caller hears why the install failed. What cannot be put back now waits for the next writer.
            let _ = before.put_back(home);
            if move_back(home) {
                let _ = remove_folder(&kept);
            }
            return Err(error);
        }
    }
    // A repeated adoption keeps the sign-in's record, so the links that wait are still its own.
    if !waiting && !repeat {
        // The next writer removes them too: they are of another sign-in now.
        let _ = remove_folder(&kept);
    }
    Ok(true)
}

const UPDATE: &str = "sign-in-update.json";
const ARCHIVE: &str = "auth-other-primaries.json";

// An owner-approved exception names one target release here.
const END_SIGN_INS_IN: &str = "";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AdoptionOutcome {
    NoSignIn,
    AlreadyBound,
    Adopted,
    Refused,
    Ended,
    NotReached,
    Superseded,
}

/// The identity and file evidence captured before a new client changes any pin.
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
pub struct SignInUpdate {
    pub release: String,
    pub user_id: Option<String>,
    pub primary_id: Option<String>,
    pub session: Option<u64>,
    pub auth_sha256: Option<String>,
    pub pin_sha256: Option<String>,
    pub pin_predates_update: bool,
    source_safe: bool,
    pub result: Option<AdoptionOutcome>,
}

/// Everything the caller may use for authority proof. No credential is given to the caller.
pub struct AdoptionRequest<'a> {
    pub home: &'a Path,
    pub primary_id: &'a str,
    pub pin: Option<&'a [u8]>,
}

/// Proof must cover the selected primary and this home. A remote proof must use the supplied pin.
pub enum AdoptionProof {
    Local(Primary),
    Remote(Primary),
    Refused,
    NotReached,
}

fn store_error(file: &str, kind: io::ErrorKind) -> io::Error {
    io::Error::new(kind, format!("Could not use {file} in the sign-in store."))
}

fn decode_store<T: serde::de::DeserializeOwned>(bytes: &[u8], file: &str) -> io::Result<T> {
    serde_json::from_slice(bytes).map_err(|_| store_error(file, io::ErrorKind::InvalidData))
}

fn store_read<T: serde::de::DeserializeOwned>(home: &Path, file: &str) -> io::Result<Option<T>> {
    match observe(home, Path::new(file))? {
        ObservedFile::Missing => Ok(None),
        ObservedFile::Unsafe => Err(store_error(file, io::ErrorKind::PermissionDenied)),
        ObservedFile::Present { bytes, .. } => decode_store(&bytes, file).map(Some),
    }
}

pub fn read_sign_in_update(home: &Path) -> io::Result<Option<SignInUpdate>> {
    if let Some(before) = unfinished(home)?
        && let Some(migration) = before.migration
    {
        return migration
            .update
            .as_deref()
            .map(|bytes| decode_store(bytes, UPDATE))
            .transpose();
    }
    store_read(home, UPDATE)
}

/// A snapshot takes over the inherited entries of its home, so others may be able to write it too.
fn snapshot_unsafe(home: &Path) -> io::Result<bool> {
    Ok(observe(home, Path::new(UPDATE))? == ObservedFile::Unsafe)
}

/// The record as every reader takes it, without the file rules of an adoption.
fn adoption_record(home: &Path) -> io::Result<Option<Primary>> {
    let path = home.join("primary.json");
    if fs::metadata(&path).is_ok_and(|metadata| !metadata.is_file()) {
        return Err(store_error("primary.json", io::ErrorKind::InvalidData));
    }
    let record = bytes_if_present(&path)
        .map_err(|error| store_error("primary.json", error.kind()))?
        .map(|bytes| decode_store::<Primary>(&bytes, "primary.json"))
        .transpose()?;
    if let Some(record) = &record {
        let valid_hex = |value: &str, len| {
            value.len() == len && value.bytes().all(|byte| byte.is_ascii_hexdigit())
        };
        let matching_kind = match record.kind {
            Some(Kind::Key) => record
                .key_mark
                .as_deref()
                .is_some_and(|mark| valid_hex(mark, 32)),
            _ => record.key_mark.is_none(),
        };
        if !record.valid()
            || !primary_id_safe(&record.primary_id)
            || !matching_kind
            || record
                .machine_sha256
                .as_deref()
                .is_some_and(|hash| !valid_hex(hash, 64))
        {
            return Err(store_error("primary.json", io::ErrorKind::InvalidData));
        }
    }
    Ok(record)
}

/// Decide a home that has nothing to adopt, as `read` does: whoever can write its files has no part in it.
/// A credential that cannot be read or understood here is left to the adoption.
fn settled(home: &Path, binding: Option<&Primary>) -> Option<AdoptionOutcome> {
    let path = home.join("auth.json");
    if let Err(error) = fs::symlink_metadata(&path)
        && error.kind() == io::ErrorKind::NotFound
    {
        return Some(AdoptionOutcome::NoSignIn);
    }
    if !fs::metadata(&path).is_ok_and(|metadata| metadata.is_file()) {
        return None;
    }
    let document: Value = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
    if binding.is_some_and(|record| record.accepts(&document)) {
        Some(AdoptionOutcome::AlreadyBound)
    } else if no_active_entry(&document) {
        Some(AdoptionOutcome::NoSignIn)
    } else {
        None
    }
}

/// 0.9.11.1 leaves such a file after a sign-out, also while other entries remain.
fn no_active_entry(document: &Value) -> bool {
    if document["version"].as_u64() != Some(2) {
        return false;
    }
    match &document["active"] {
        Value::Null => true,
        Value::String(id) => match &document["entries"] {
            Value::Null => true,
            Value::Object(entries) => entries.get(id).is_none_or(Value::is_null),
            _ => false,
        },
        _ => false,
    }
}

fn primary_id_safe(id: &str) -> bool {
    id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

struct Legacy {
    id: String,
    user: Option<String>,
    session: Option<u64>,
    entry: Value,
    archive: serde_json::Map<String, Value>,
    versioned: bool,
}

impl Legacy {
    fn select(value: Value) -> Option<Self> {
        let versioned = value.get("version").is_some();
        let (key, entry, archive) = if versioned {
            if value["version"].as_u64() != Some(2) {
                return None;
            }
            let key = value["active"].as_str()?.to_owned();
            let mut entries = value["entries"].as_object()?.clone();
            let entry = entries.remove(&key)?;
            (Some(key), entry, entries)
        } else {
            (None, value, Default::default())
        };
        let (id, user) = match credential(&entry)? {
            Identity::Key(_) => (key?, None),
            Identity::Account { primary, subject } => {
                if key.is_some_and(|key| key != primary) {
                    return None;
                }
                (primary, Some(subject))
            }
        };
        if !primary_id_safe(&id) {
            return None;
        }
        let session = entry
            .pointer("/tokens/id_token")
            .and_then(Value::as_str)
            .and_then(|token| token.split('.').nth(1))
            .and_then(|body| URL_SAFE_NO_PAD.decode(body.trim_end_matches('=')).ok())
            .and_then(|body| serde_json::from_slice::<Value>(&body).ok())
            .and_then(|claims| claims["https://ragon.dev/auth"]["sid"].as_u64());
        Some(Self {
            id,
            user,
            session,
            entry,
            archive,
            versioned,
        })
    }

    fn same_session(&self, snapshot: &SignInUpdate, binding: &Primary) -> bool {
        snapshot.result == Some(AdoptionOutcome::Adopted)
            && self.user.is_some()
            && self.user == snapshot.user_id
            && self.session.is_some()
            && self.session == snapshot.session
            && snapshot.primary_id.as_ref() == Some(&self.id)
            && binding.primary_id == self.id
            && binding.kind == Some(Kind::Account)
    }
}

/// 0.9.11.1's launcher takes a create-new lock file, rather than a kernel lock.
struct LegacyLock(PathBuf);

impl LegacyLock {
    fn take(home: &Path) -> io::Result<Self> {
        let path = home.join("auth.json.lock");
        let start = Instant::now();
        loop {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    let modified =
                        fs::symlink_metadata(&path).and_then(|metadata| metadata.modified());
                    if modified
                        .ok()
                        .and_then(|time| time.elapsed().ok())
                        .is_some_and(|age| age > Duration::from_secs(30))
                    {
                        remove(&path)?;
                    }
                    if start.elapsed() >= Duration::from_secs(10) {
                        return Err(store_error("auth.json.lock", io::ErrorKind::TimedOut));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(error) => return Err(store_error("auth.json.lock", error.kind())),
            }
        }
    }
}

impl Drop for LegacyLock {
    fn drop(&mut self) {
        let _ = remove(&self.0);
    }
}

#[derive(Eq, PartialEq)]
enum ObservedFile {
    Missing,
    Unsafe,
    Present {
        bytes: Vec<u8>,
        modified: SystemTime,
    },
}

impl ObservedFile {
    fn bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Present { bytes, .. } => Some(bytes),
            _ => None,
        }
    }

    fn digest(&self) -> Option<String> {
        self.bytes()
            .map(|bytes| format!("{:x}", Sha256::digest(bytes)))
    }

    fn before(&self, arrival: Option<SystemTime>) -> bool {
        matches!(self, Self::Present { modified, .. } if arrival.is_some_and(|time| *modified < time))
    }
}

#[cfg(unix)]
fn owned_path(path: &Path, metadata: &fs::Metadata, folder: bool) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;

    // SAFETY: this reads the effective Unix identity and takes no pointers.
    let uid = unsafe { libc::geteuid() };
    let correct_type = if folder {
        metadata.is_dir()
    } else {
        metadata.is_file() && metadata.nlink() == 1
    };
    Ok(correct_type
        && metadata.uid() == uid
        && metadata.mode() & 0o002 == 0
        && others_only_read(path, metadata, uid))
}

#[cfg(target_os = "linux")]
fn others_only_read(path: &Path, metadata: &fs::Metadata, uid: libc::uid_t) -> bool {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    // The group mode bits mask every named user and group ACL entry.
    if metadata.mode() & 0o020 == 0 {
        return true;
    }
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // The largest value the kernel stores.
    let mut list = vec![0u8; 65536];
    // SAFETY: the name and the buffer outlive the call, which writes at most the given length.
    let size = unsafe {
        libc::lgetxattr(
            path.as_ptr(),
            c"system.posix_acl_access".as_ptr(),
            list.as_mut_ptr().cast(),
            list.len(),
        )
    };
    let Ok(size) = usize::try_from(size) else {
        return matches!(
            io::Error::last_os_error().raw_os_error(),
            Some(libc::ENODATA | libc::ENOTSUP)
        ) && private_group(metadata.gid(), uid);
    };
    acl_others_only_read(&list[..size], uid, |gid| {
        private_group(gid.unwrap_or(metadata.gid()), uid)
    })
}

/// `own_group` says whether a group, or with `None` the group of the file, has no other member.
#[cfg(target_os = "linux")]
fn acl_others_only_read(
    list: &[u8],
    uid: libc::uid_t,
    own_group: impl Fn(Option<libc::gid_t>) -> bool,
) -> bool {
    const VERSION: [u8; 4] = 2u32.to_le_bytes();
    const USER_OBJ: u16 = 0x01;
    const USER: u16 = 0x02;
    const GROUP_OBJ: u16 = 0x04;
    const GROUP: u16 = 0x08;
    const MASK: u16 = 0x10;
    const WRITE: u16 = 0x02;

    let Some(entries) = list.strip_prefix(&VERSION) else {
        return false;
    };
    let entries = entries.chunks_exact(8);
    entries.remainder().is_empty()
        && entries.into_iter().all(|entry| {
            let tag = u16::from_le_bytes([entry[0], entry[1]]);
            let rights = u16::from_le_bytes([entry[2], entry[3]]);
            let id = u32::from_le_bytes([entry[4], entry[5], entry[6], entry[7]]);
            match tag {
                USER_OBJ | MASK => true,
                _ if rights & WRITE == 0 => true,
                USER => id == uid,
                GROUP_OBJ => own_group(None),
                GROUP => own_group(Some(id)),
                _ => false,
            }
        })
}

#[cfg(target_os = "macos")]
fn others_only_read(path: &Path, metadata: &fs::Metadata, uid: libc::uid_t) -> bool {
    use std::ffi::{c_char, c_int, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::ptr::null_mut;

    const ACL_TYPE_EXTENDED: c_int = 0x100;
    const ACL_FIRST_ENTRY: c_int = 0;
    const ACL_NEXT_ENTRY: c_int = -1;
    const ACL_EXTENDED_ALLOW: c_int = 1;
    const ACL_EXTENDED_DENY: c_int = 2;
    // The rights of sys/acl.h that only read: data, execute, attributes, extended attributes, the
    // access list, and synchronize. Any other bit counts as writing.
    const READS: u64 = 1 << 1 | 1 << 3 | 1 << 7 | 1 << 9 | 1 << 11 | 1 << 20;

    unsafe extern "C" {
        fn acl_get_link_np(path: *const c_char, kind: c_int) -> *mut c_void;
        fn acl_get_entry(acl: *mut c_void, index: c_int, entry: *mut *mut c_void) -> c_int;
        fn acl_get_tag_type(entry: *mut c_void, tag: *mut c_int) -> c_int;
        fn acl_get_permset_mask_np(entry: *mut c_void, rights: *mut u64) -> c_int;
        fn acl_get_qualifier(entry: *mut c_void) -> *mut c_void;
        fn acl_free(item: *mut c_void) -> c_int;
        fn mbr_uid_to_uuid(uid: libc::uid_t, uuid: *mut u8) -> c_int;
    }

    if metadata.mode() & 0o020 != 0 && !private_group(metadata.gid(), uid) {
        return false;
    }

    struct AclAllocation(*mut c_void);
    impl Drop for AclAllocation {
        fn drop(&mut self) {
            // SAFETY: each successful ACL allocation belongs to exactly one guard.
            unsafe { acl_free(self.0) };
        }
    }

    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: Darwin owns the pointers returned by these calls until their guards free them.
    unsafe {
        let acl = acl_get_link_np(path.as_ptr(), ACL_TYPE_EXTENDED);
        if acl.is_null() {
            return io::Error::last_os_error().raw_os_error() == Some(libc::ENOENT);
        }
        let acl = AclAllocation(acl);
        let mut own = [0u8; 16];
        if mbr_uid_to_uuid(uid, own.as_mut_ptr()) != 0 {
            return false;
        }
        let mut index = ACL_FIRST_ENTRY;
        loop {
            let mut entry = null_mut();
            if acl_get_entry(acl.0, index, &mut entry) != 0 {
                return io::Error::last_os_error().raw_os_error() == Some(libc::EINVAL);
            }
            index = ACL_NEXT_ENTRY;
            let mut tag = 0;
            if acl_get_tag_type(entry, &mut tag) != 0 {
                return false;
            }
            match tag {
                ACL_EXTENDED_DENY => {}
                ACL_EXTENDED_ALLOW => {
                    let mut rights = 0;
                    if acl_get_permset_mask_np(entry, &mut rights) != 0 {
                        return false;
                    }
                    if rights & !READS == 0 {
                        continue;
                    }
                    let principal = acl_get_qualifier(entry);
                    if principal.is_null() {
                        return false;
                    }
                    let principal = AclAllocation(principal);
                    if *principal.0.cast::<[u8; 16]>() != own {
                        return false;
                    }
                }
                _ => return false,
            }
        }
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn others_only_read(_: &Path, _: &fs::Metadata, _: libc::uid_t) -> bool {
    false
}

#[cfg(unix)]
fn private_group(gid: libc::gid_t, uid: libc::uid_t) -> bool {
    use std::ffi::CStr;
    use std::ptr::null_mut;

    // The passwd enumeration has a process-wide cursor. Serialize this check even when several
    // homes are first opened together.
    static ACCOUNT_DB: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let Ok(_guard) = ACCOUNT_DB.lock() else {
        return false;
    };

    let group = {
        let mut group = std::mem::MaybeUninit::<libc::group>::uninit();
        let mut result = null_mut();
        let mut buffer = vec![0u8; 16384];
        // SAFETY: the result and all record fields are read while the buffer is alive.
        unsafe {
            if libc::getgrgid_r(
                gid,
                group.as_mut_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut result,
            ) != 0
                || result.is_null()
                || (*result).gr_mem.is_null()
            {
                return false;
            }
            let mut members = (*result).gr_mem;
            let name = CStr::from_ptr((*result).gr_name).to_owned();
            while !(*members).is_null() {
                if CStr::from_ptr(*members) != name.as_c_str() {
                    return false;
                }
                members = members.add(1);
            }
            name
        }
    };

    // SAFETY: each record is checked before the next database call can replace it.
    unsafe {
        libc::setpwent();
        let mut own_group = false;
        loop {
            let entry = libc::getpwent();
            if entry.is_null() {
                break;
            }
            if (*entry).pw_gid != gid {
                continue;
            }
            if (*entry).pw_uid != uid || CStr::from_ptr((*entry).pw_name) != group.as_c_str() {
                libc::endpwent();
                return false;
            }
            own_group = true;
        }
        libc::endpwent();
        own_group
    }
}

#[cfg(windows)]
fn owned_path(path: &Path, metadata: &fs::Metadata, folder: bool) -> io::Result<bool> {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

    let correct_type = if folder {
        metadata.is_dir()
    } else {
        metadata.is_file()
    };
    Ok(correct_type
        && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
        && ragon_log::telemetry::only_this_account_writes(path).is_ok())
}

#[cfg(not(any(unix, windows)))]
fn owned_path(_: &Path, _: &fs::Metadata, _: bool) -> io::Result<bool> {
    Ok(false)
}

fn observe(home: &Path, relative: &Path) -> io::Result<ObservedFile> {
    let name = relative
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("sign-in file");
    let mut path = home.to_path_buf();
    let mut walk = relative.iter().peekable();
    while let Some(part) = walk.next() {
        path.push(part);
        let folder = walk.peek().is_some();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(ObservedFile::Missing);
            }
            Err(error) => return Err(store_error(name, error.kind())),
        };
        if !owned_path(&path, &metadata, folder)? {
            return Ok(ObservedFile::Unsafe);
        }
        if !folder {
            let bytes = fs::read(&path).map_err(|error| store_error(name, error.kind()))?;
            let modified = metadata
                .modified()
                .map_err(|error| store_error(name, error.kind()))?;
            return Ok(ObservedFile::Present { bytes, modified });
        }
    }
    Ok(ObservedFile::Missing)
}

fn write_update(home: &Path, update: &SignInUpdate) -> io::Result<()> {
    // Use a private stage so a refusal does not adjust the home's own permissions.
    let staged = tempfile::tempdir_in(home).map_err(|error| store_error(UPDATE, error.kind()))?;
    put(staged.path(), UPDATE, update)
        .and_then(|()| rename(&staged.path().join(UPDATE), &home.join(UPDATE)))
        .map_err(|error| store_error(UPDATE, error.kind()))
}

struct AdoptionFiles {
    /// Nobody else can write the home or the record in it.
    home_safe: bool,
    auth: ObservedFile,
    pin: ObservedFile,
    legacy: Option<Legacy>,
}

impl AdoptionFiles {
    fn read(home: &Path) -> io::Result<Self> {
        let home_safe = owned_path(home, &fs::symlink_metadata(home)?, true)?
            && observe(home, Path::new("primary.json"))? != ObservedFile::Unsafe;
        let auth = observe(home, Path::new("auth.json"))?;
        let legacy = auth
            .bytes()
            .map(|bytes| decode_store::<Value>(bytes, "auth.json"))
            .transpose()?
            .and_then(Legacy::select);
        let pin = match &legacy {
            Some(entry) => observe(home, &Path::new("nodes").join(&entry.id).join("ca.pem"))?,
            None => ObservedFile::Missing,
        };
        Ok(Self {
            home_safe,
            auth,
            pin,
            legacy,
        })
    }

    fn source_safe(&self) -> bool {
        self.home_safe && self.auth != ObservedFile::Unsafe && self.pin != ObservedFile::Unsafe
    }

    fn snapshot(&self, release: &str, arrival: Option<SystemTime>) -> SignInUpdate {
        SignInUpdate {
            release: release.to_owned(),
            user_id: self.legacy.as_ref().and_then(|legacy| legacy.user.clone()),
            primary_id: self.legacy.as_ref().map(|legacy| legacy.id.clone()),
            session: self
                .legacy
                .as_ref()
                .and_then(|legacy| legacy.session.clone()),
            auth_sha256: self.auth.digest(),
            pin_sha256: self.pin.digest(),
            pin_predates_update: self.pin.before(arrival),
            source_safe: self.source_safe(),
            result: None,
        }
    }

    fn looks_like(&self, snapshot: &SignInUpdate, late: bool) -> bool {
        (late || self.auth.digest() == snapshot.auth_sha256)
            && self.pin.digest() == snapshot.pin_sha256
    }
}

fn adoption_home(home: &Path) -> io::Result<Option<PathBuf>> {
    match home.canonicalize() {
        Ok(home) => Ok(Some(home)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(store_error("Ragon home", error.kind())),
    }
}

fn recover_adoption(home: &Path) -> io::Result<()> {
    recover(home)?;
    remove_folder(&home.join(PENDING))
}

/// Capture the old evidence before a pin writer runs. Repeated calls leave that evidence untouched.
pub fn snapshot_sign_in_update(
    home: &Path,
    release: &str,
    arrival: Option<SystemTime>,
) -> io::Result<()> {
    let Some(home) = adoption_home(home)? else {
        return Ok(());
    };
    let _guard = lock(&home)?;
    recover_adoption(&home)?;
    let binding = adoption_record(&home)?;
    if binding.is_some()
        || settled(&home, None).is_some()
        || snapshot_unsafe(&home)?
        || read_sign_in_update(&home)?.is_some()
    {
        return Ok(());
    }
    let files = AdoptionFiles::read(&home)?;
    write_update(&home, &files.snapshot(release, arrival))
}

/// Adopt an old sign-in without renewing it. The caller proves the primary outside both locks.
pub fn adopt_sign_in_update(
    home: &Path,
    release: &str,
    arrival: Option<SystemTime>,
    prove: impl FnOnce(&AdoptionRequest<'_>) -> io::Result<AdoptionProof>,
) -> io::Result<AdoptionOutcome> {
    use AdoptionOutcome::*;
    let Some(home) = adoption_home(home)? else {
        return Ok(NoSignIn);
    };
    let (binding, files, snapshot) = {
        let _guard = lock(&home)?;
        recover_adoption(&home)?;
        let binding = adoption_record(&home)?;
        if let Some(outcome) = settled(&home, binding.as_ref()) {
            return Ok(outcome);
        }
        if snapshot_unsafe(&home)? {
            return Ok(Refused);
        }
        let files = AdoptionFiles::read(&home)?;
        let snapshot = match read_sign_in_update(&home)? {
            Some(snapshot) => snapshot,
            None if binding.is_some() => return Ok(Superseded),
            None => {
                let snapshot = files.snapshot(release, arrival);
                write_update(&home, &snapshot)?;
                snapshot
            }
        };
        (binding, files, snapshot)
    };

    let late = binding.is_some();
    if let Some(record) = &binding
        && !files
            .legacy
            .as_ref()
            .is_some_and(|legacy| legacy.versioned && legacy.same_session(&snapshot, record))
    {
        return Ok(Superseded);
    }
    if !files.looks_like(&snapshot, late) {
        return Ok(Superseded);
    }
    if !late && let Some(result @ (Refused | Ended)) = snapshot.result {
        return Ok(result);
    }

    let end_by_decision = !release.is_empty() && END_SIGN_INS_IN == release;
    let eligible_pin = snapshot
        .pin_predates_update
        .then(|| files.pin.bytes())
        .flatten();
    let proof = match &files.legacy {
        Some(legacy) if snapshot.source_safe && files.source_safe() && !end_by_decision => {
            prove(&AdoptionRequest {
                home: &home,
                primary_id: &legacy.id,
                pin: eligible_pin,
            })?
        }
        _ => AdoptionProof::Refused,
    };
    let _guard = lock(&home)?;
    let _old_guard = LegacyLock::take(&home)?;
    recover_adoption(&home)?;
    let now = AdoptionFiles::read(&home)?;
    if adoption_record(&home)? != binding {
        return Ok(Superseded);
    }
    if snapshot_unsafe(&home)? {
        return Ok(Refused);
    }
    if read_sign_in_update(&home)?.as_ref() != Some(&snapshot)
        || now.home_safe != files.home_safe
        || now.auth != files.auth
        || now.pin != files.pin
    {
        return Ok(Superseded);
    }
    let proven = match proof {
        AdoptionProof::NotReached => return Ok(NotReached),
        AdoptionProof::Local(primary) => Some(primary),
        AdoptionProof::Remote(primary) if eligible_pin.is_some() => Some(primary),
        _ => None,
    };
    if let (Some(legacy), Some(mut primary)) = (files.legacy, proven)
        && primary.valid()
        && primary.primary_id == legacy.id
    {
        let published = if let Some(record) = binding {
            if !primary.succeeds(&record) {
                return Ok(Refused);
            }
            publish_with_update(
                &home,
                &record,
                Some(&legacy.entry),
                MigrationWrite::Repeat { auth: &now.auth },
                |source, target| fs::rename(source, target),
            )?
        } else {
            primary = primary.with_entry(&legacy.entry)?;
            primary.generation = Some(uuid::Uuid::new_v4().to_string());
            let update = SignInUpdate {
                result: Some(Adopted),
                ..snapshot
            };
            publish_with_update(
                &home,
                &primary,
                Some(&legacy.entry),
                MigrationWrite::Adopt {
                    update: &update,
                    archive: &legacy.archive,
                    auth: &now.auth,
                },
                |source, target| fs::rename(source, target),
            )?
        };
        return Ok(if published { Adopted } else { Superseded });
    }
    let result = if end_by_decision { Ended } else { Refused };
    if !late {
        write_update(
            &home,
            &SignInUpdate {
                result: Some(result),
                ..snapshot
            },
        )?;
    }
    Ok(result)
}

/// Only the upstream test build and its test runner use the original Codex storage. A release build
/// never does, also when the switch is set where it is compiled and where it runs.
pub fn upstream_test_store() -> bool {
    cfg!(debug_assertions)
        && option_env!("RAGON_UPSTREAM_TESTS") == Some("1")
        && std::env::var("RAGON_UPSTREAM_TESTS").as_deref() == Ok("1")
}

/// The process binding is installed by the launcher before it starts a Codex session.
pub const SESSION_ENV: &str = "RAGON_SIGNIN_CONTEXT";
pub const SIGNED_OUT: &str = "signed-out";

static ADOPTED: std::sync::Mutex<Option<(std::path::PathBuf, String)>> =
    std::sync::Mutex::new(None);

/// An in-process sign-in rebinds its own account manager after the launcher saved the grant.
pub fn adopt_session(home: &Path, primary: &Primary, entry: &Value) {
    *ADOPTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = primary
        .identity_context(entry)
        .map(|id| (home.to_owned(), id));
}

fn context(home: &Path) -> Option<String> {
    let adopted = ADOPTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((path, value)) = adopted.as_ref()
        && path == home
    {
        return Some(value.clone());
    }
    std::env::var(SESSION_ENV).ok()
}

impl Primary {
    fn identity_context(&self, entry: &Value) -> Option<String> {
        let subject = match credential(entry)? {
            Identity::Key(mark) => mark,
            Identity::Account { subject, .. } => subject,
        };
        serde_json::to_string(&(&self.primary_id, &self.authority_sha256, self.kind, subject)).ok()
    }

    /// Whether a session started as `context` is of this sign-in, also after the record moved from
    /// the machine's authority to the one of its cluster.
    fn is_of_context(&self, entry: &Value, context: &str) -> bool {
        let Ok((_, authority, _, _)) =
            serde_json::from_str::<(Value, String, Value, Value)>(context)
        else {
            return false;
        };
        let same_authority =
            self.authority_sha256 == authority || self.machine_sha256.as_ref() == Some(&authority);
        let former = Self {
            authority_sha256: authority,
            ..self.clone()
        };
        same_authority && former.identity_context(entry).as_deref() == Some(context)
    }

    /// Identify the account or key for this exact binding when the launcher starts a session.
    pub fn session_context(&self, home: &Path) -> io::Result<String> {
        Ok(read_bound(home, self)?
            .and_then(|entry| self.identity_context(&entry))
            .unwrap_or_else(|| SIGNED_OUT.to_owned()))
    }
}

/// Drop any in-process sign-in before establishing a new session.
pub fn reset_session() {
    *ADOPTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

fn session_pair(home: &Path) -> io::Result<Option<(Primary, Value)>> {
    let Some(ctx) = context(home).filter(|s| s != SIGNED_OUT) else {
        return Ok(None);
    };
    Ok(read(home)?.filter(|(binding, entry)| binding.is_of_context(entry, &ctx)))
}

/// A long-lived account manager keeps the primary it started with.
pub fn session_read(home: &Path) -> io::Result<Option<Value>> {
    Ok(session_pair(home)?.map(|(_, entry)| entry))
}

/// Codex sign-out after a concurrent launcher replacement leaves the new sign-in intact.
pub fn session_delete(home: &Path) -> io::Result<bool> {
    let Some((binding, _)) = session_pair(home)? else {
        return Ok(false);
    };
    sign_out(home, &binding)
}

/// Saves a first sign-in at the primary that the launcher confirmed, given the record stored now.
pub type FirstSignIn =
    std::sync::Arc<dyn Fn(Option<&Primary>, &Value) -> io::Result<()> + Send + Sync>;

/// Asks the primary that the launcher confirmed whether it accepts a key.
pub type KeyCheck = std::sync::Arc<dyn Fn(&str) -> io::Result<()> + Send + Sync>;

static CONFIRMED: std::sync::Mutex<Option<(std::path::PathBuf, KeyCheck, FirstSignIn)>> =
    std::sync::Mutex::new(None);

/// The launcher holds a confirmed primary for `home` in this process, or, with `None`, holds none.
pub fn confirm_session(home: &Path, confirmed: Option<(KeyCheck, FirstSignIn)>) {
    *CONFIRMED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        confirmed.map(|(check, first)| (home.to_owned(), check, first));
}

/// What a person's sign-in in Codex saves (one-time code, browser, API key). Beside this session's own
/// sign-in it is a renewal of that, for a key once the primary accepted it; otherwise it is a first one,
/// and the launcher saves it. A token refresh never comes here: it calls [`renew`], so it asks nothing
/// more and cannot bring back a sign-in that was removed.
pub fn sign_in(home: &Path, entry: &Value) -> io::Result<()> {
    let own = session_pair(home)?;
    let confirmed = CONFIRMED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .filter(|(path, ..)| path == home)
        .map(|(_, check, first)| (check.clone(), first.clone()))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "No primary is confirmed here. Sign in with ragon login.",
            )
        });
    if let Some((binding, _)) = own {
        if let Some(key) = entry["OPENAI_API_KEY"].as_str() {
            (confirmed?.0)(key)?;
        }
        return renew_bound(home, &binding, entry);
    }
    (confirmed?.1)(primary(home)?.as_ref(), entry)
}

/// Codex may save an account renewal or the same key. Changing identities requires a launcher sign-in.
pub fn renew(home: &Path, entry: &Value) -> io::Result<()> {
    let (binding, _) = session_pair(home)?.ok_or_else(refused)?;
    renew_bound(home, &binding, entry)
}

/// Complete a request only while the launcher still owns the same generation.
pub fn renew_bound(home: &Path, expected: &Primary, entry: &Value) -> io::Result<()> {
    let _guard = writer_lock(home)?;
    let binding = primary(home)?
        .filter(|actual| actual.holds(expected))
        .ok_or_else(refused)?;
    let old: Value = read_file(&home.join("auth.json"))?.ok_or_else(refused)?;
    if !binding.accepts(&old) || credential(&old) != credential(entry) {
        return Err(refused());
    }
    let pending = home.join(PENDING);
    fs::create_dir_all(&pending)?;
    let stage = tempfile::Builder::new()
        .prefix("renew-")
        .tempdir_in(pending)?;
    put(stage.path(), "auth.json", entry)?;
    rename(&stage.path().join("auth.json"), &home.join("auth.json"))
}

/// Remove only the sign-in for the binding the caller actually selected.
pub fn sign_out(home: &Path, expected: &Primary) -> io::Result<bool> {
    let _guard = writer_lock(home)?;
    if !primary(home)?.is_some_and(|stored| stored.holds(expected)) {
        return Ok(false);
    }
    remove_sign_in(home)
}

/// Remove what is stored without a valid record: the file of an older Ragon, or a damaged pair.
/// A sign-in that was completed meanwhile stays.
pub fn sign_out_unbound(home: &Path) -> io::Result<bool> {
    let _guard = writer_lock(home)?;
    if primary(home)?.is_some() {
        return Ok(false);
    }
    remove_sign_in(home)
}

const SYNC_PAIRING: &str = "sync/device.toml";
/// A sign-out that could not unlink the pairing still ends its use.
pub const SYNC_DISABLED: &str = ".sync-pairing-disabled";

/// Install an explicitly paired device before lifting a previous sign-out.
pub fn save_sync_pairing(home: &Path, text: &str) -> io::Result<()> {
    // A standalone sync device has no sign-in lock. Only a locked writer may
    // lift a revocation that could have arrived while the device file was saved.
    let guard =
        if home.join("sign-in.lock").try_exists()? || home.join(SYNC_DISABLED).try_exists()? {
            Some(lock(home)?)
        } else {
            None
        };
    private_file::write(&home.join(SYNC_PAIRING), text.as_bytes())?;
    if guard.is_some() {
        remove(&home.join(SYNC_DISABLED))?;
    }
    Ok(())
}

fn remove_sign_in(home: &Path) -> io::Result<bool> {
    if remove(&home.join(SYNC_PAIRING)).is_err() {
        private_file::write(&home.join(SYNC_DISABLED), b"")?;
    }
    let served = read_file::<Value>(&home.join("auth.json"))?
        .map(|entry| serves_account(home, &entry))
        .transpose()?
        .unwrap_or(false);
    if served {
        remove(&home.join(SERVED_ACCOUNT))?;
    }
    remove(&home.join(DEVICE_COOKIE))?;
    remove_folder(&home.join(KEPT))?;
    remove(&home.join(ARCHIVE))?;
    remove(&home.join(UPDATE))?;
    // The credential goes first. Alone it could be taken for an old sign-in and adopted again.
    let removed = remove(&home.join("auth.json"))?;
    remove(&home.join("primary.json"))?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A process has one session: the tests that adopt one take turns.
    static ONE_SESSION: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn one_session() -> std::sync::MutexGuard<'static, ()> {
        ONE_SESSION
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn authority(id: &str) -> Primary {
        Primary {
            primary_id: id.into(),
            primary_name: id.into(),
            authority_sha256: "ab".repeat(32),
            kind: None,
            generation: None,
            key_mark: None,
            machine_sha256: None,
        }
    }

    #[test]
    fn a_first_sign_in_needs_the_confirmed_primary_and_a_refresh_never_makes_one() {
        let _turn = one_session();
        let home = tempfile::tempdir().unwrap();
        let path = home.path().to_owned();
        let entry = json!({"OPENAI_API_KEY":"fixture"});
        let error = sign_in(&path, &entry).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("No primary is confirmed here"));

        let confirmed: FirstSignIn = std::sync::Arc::new({
            let path = path.clone();
            move |stored, entry| {
                let saved = replace(&path, stored, authority("one"), entry, false)?;
                adopt_session(&path, &saved, entry);
                Ok(())
            }
        });
        let asked = std::sync::Arc::new(std::sync::Mutex::new((Vec::new(), true)));
        let check: KeyCheck = std::sync::Arc::new({
            let (asked, path) = (asked.clone(), path.clone());
            move |key: &str| {
                // The primary is asked while nobody is kept from the store.
                drop(writer_lock(&path)?);
                let mut asked = asked.lock().unwrap();
                asked.0.push(key.to_owned());
                asked.1.then_some(()).ok_or_else(refused)
            }
        });
        // One for another home is none for this.
        confirm_session(
            Path::new("elsewhere"),
            Some((check.clone(), confirmed.clone())),
        );
        assert!(sign_in(&path, &entry).is_err());
        confirm_session(&path, Some((check.clone(), confirmed.clone())));
        assert!(renew(&path, &entry).is_err());
        assert!(read(&path).unwrap().is_none());

        sign_in(&path, &entry).unwrap();
        assert_eq!(session_read(&path).unwrap(), Some(entry.clone()));
        let generation = primary(&path).unwrap().unwrap().generation;
        // Beside the session's own sign-in this is a renewal: of the same identity alone.
        sign_in(&path, &entry).unwrap();
        assert!(sign_in(&path, &json!({"OPENAI_API_KEY":"other"})).is_err());
        assert_eq!(primary(&path).unwrap().unwrap().generation, generation);
        assert_eq!(asked.lock().unwrap().0, ["fixture", "other"]);

        // The stored key is refused once the primary refuses it, or when none is confirmed.
        let files = || ["primary.json", "auth.json"].map(|name| fs::read(path.join(name)).unwrap());
        let before = files();
        let again = json!({"OPENAI_API_KEY":"fixture","last_refresh":"later"});
        asked.lock().unwrap().1 = false;
        assert!(sign_in(&path, &again).is_err());
        confirm_session(&path, None);
        assert!(sign_in(&path, &again).is_err());
        assert_eq!(files(), before);
        // A refresh asks nothing.
        renew(&path, &entry).unwrap();
        assert_eq!(asked.lock().unwrap().0, ["fixture", "other", "fixture"]);
        confirm_session(&path, Some((check, confirmed)));

        assert!(session_delete(&path).unwrap());
        assert!(renew(&path, &entry).is_err());
        assert!(read(&path).unwrap().is_none());
        let next = json!({"OPENAI_API_KEY":"next"});
        sign_in(&path, &next).unwrap();
        assert_eq!(session_read(&path).unwrap(), Some(next));
        confirm_session(&path, None);
        reset_session();
    }

    #[test]
    fn replacement_restores_the_original_pair_on_publication_error() {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path();
        let first = json!({"OPENAI_API_KEY":"fixture-one"});
        let second = json!({"OPENAI_API_KEY":"fixture-two"});
        let before = replace(directory, None, authority("first"), &first, true).unwrap();
        let after = authority("second").with_entry(&second).unwrap();
        for filename in ["primary.json", "auth.json"] {
            let result = publish(directory, &after, Some(&second), |src, dst| {
                assert_eq!(
                    read_file::<Value>(&directory.join("auth.json"))?,
                    Some(first.clone()),
                    "the old one goes only when the new one takes its place"
                );
                if dst.ends_with(filename) {
                    return Err(io::Error::other("fixture"));
                }
                rename(src, dst)
            });
            assert!(result.is_err());
            assert_eq!(
                read(directory).unwrap(),
                Some((before.clone(), first.clone()))
            );
        }
    }

    #[test]
    fn a_replaced_generation_cannot_renew_or_sign_out() {
        let home = tempfile::tempdir().unwrap();
        let credential = json!({"OPENAI_API_KEY":"fixture"});
        let first = replace(home.path(), None, authority("first"), &credential, true).unwrap();
        let next = replace(
            home.path(),
            Some(&first),
            authority("second"),
            &credential,
            true,
        )
        .unwrap();
        assert!(renew_bound(home.path(), &first, &credential).is_err());
        assert!(!sign_out(home.path(), &first).unwrap());
        assert_eq!(
            read(home.path()).unwrap(),
            Some((next.clone(), credential.clone()))
        );
        assert!(sign_out(home.path(), &next).unwrap());
        assert!(renew_bound(home.path(), &next, &credential).is_err());
        assert!(read(home.path()).unwrap().is_none());
    }

    #[test]
    fn same_account_context_survives_sign_in_and_requires_an_existing_credential() {
        let home = tempfile::tempdir().unwrap();
        let entry = json!({"OPENAI_API_KEY":"fixture-key"});
        let first = replace(home.path(), None, authority("one"), &entry, true).unwrap();
        let next = replace(home.path(), Some(&first), authority("one"), &entry, true).unwrap();
        assert_eq!(
            first.identity_context(&entry),
            next.identity_context(&entry)
        );
        assert_ne!(first.generation, next.generation);
        assert!(bind(home.path(), Some(&next), authority("other"), false).is_err());
        assert_eq!(read_bound(home.path(), &next).unwrap(), Some(entry.clone()));
        fs::remove_file(home.path().join("auth.json")).unwrap();
        assert!(renew_bound(home.path(), &next, &entry).is_err());
    }

    #[test]
    fn replacement_preserves_local_history_and_unlinks_the_previous_device_once() {
        let home = tempfile::tempdir().unwrap();
        let entry = serde_json::json!({"OPENAI_API_KEY":"fixture-key"});
        let first = replace(home.path(), None, authority("one"), &entry, false).unwrap();
        fs::create_dir(home.path().join("sync")).unwrap();
        fs::write(home.path().join("sync/device.toml"), b"fixture").unwrap();
        fs::write(home.path().join("history.jsonl"), b"one thread").unwrap();
        assert!(replace(home.path(), Some(&first), authority("two"), &entry, false).is_err());
        assert_eq!(
            fs::read(home.path().join("sync/device.toml")).unwrap(),
            b"fixture"
        );
        assert!(!home.path().join(HISTORY).exists());
        let next = replace(home.path(), Some(&first), authority("two"), &entry, true).unwrap();
        assert_eq!(
            unlinked(home.path(), next.generation.as_deref().unwrap()).unwrap(),
            ["Sync"]
        );
        assert!(!home.path().join("sync/device.toml").exists());
        assert_eq!(
            fs::read(home.path().join("history.jsonl")).unwrap(),
            b"one thread"
        );
        let later = replace(home.path(), Some(&next), authority("three"), &entry, true).unwrap();
        let rows: Vec<Value> = read_file(&home.path().join(HISTORY)).unwrap().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["name"], "one");
        assert_eq!(rows[1]["name"], "two");
        assert!(
            unlinked(home.path(), later.generation.as_deref().unwrap())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_record_without_a_sign_in_leaves_a_file_nobody_owns_and_never_adopts_it() {
        let home = tempfile::tempdir().unwrap();
        let entry = serde_json::to_vec(&json!({"OPENAI_API_KEY":"fixture-key"})).unwrap();
        fs::write(home.path().join("auth.json"), &entry).unwrap();
        let mut before = None;
        for (id, agreed) in [("one", false), ("one", true), ("two", false)] {
            let bound = bind(home.path(), before.as_ref(), authority(id), agreed).unwrap();
            assert_eq!(
                fs::read(home.path().join("auth.json")).unwrap(),
                entry,
                "{id}"
            );
            assert_eq!(primary(home.path()).unwrap(), Some(bound.clone()));
            assert_eq!(read_bound(home.path(), &bound).unwrap(), None);
            assert!(
                !bound.session_context(home.path()).unwrap().contains(id),
                "signed out"
            );
            before = Some(bound);
        }
        let signed_in = json!({"OPENAI_API_KEY":"another-key"});
        let bound = replace(
            home.path(),
            before.as_ref(),
            authority("two"),
            &signed_in,
            false,
        )
        .unwrap();
        assert_eq!(read_bound(home.path(), &bound).unwrap(), Some(signed_in));
    }

    fn account(primary: &str) -> Value {
        let claims = json!({"sub":"fixture","https://ragon.dev/auth":{"org":primary}}).to_string();
        let claims =
            base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, claims);
        json!({"tokens":{"id_token":format!("e30.{claims}.fixture"),"access_token":"fixture","refresh_token":"fixture"}})
    }

    #[test]
    fn a_replacement_names_the_remote_sessions_and_the_bridges_that_stop() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join("chat")).unwrap();
        fs::write(home.path().join(BRIDGES), b"{}").unwrap();
        let first = replace(home.path(), None, authority("one"), &account("one"), false).unwrap();
        assert!(
            !home.path().join(HISTORY).exists(),
            "a first sign-in replaces nothing"
        );
        let next = replace(
            home.path(),
            Some(&first),
            authority("two"),
            &account("two"),
            true,
        )
        .unwrap();
        assert_eq!(
            unlinked(home.path(), next.generation.as_deref().unwrap()).unwrap(),
            ["Remote sessions", "Messenger bridges"]
        );
        assert!(
            home.path().join(BRIDGES).exists(),
            "the bridge reads there that it was set up elsewhere"
        );
    }

    #[test]
    fn a_paired_device_session_leaves_with_its_primary() {
        let home = tempfile::tempdir().unwrap();
        let cookie = home.path().join("web/device-cookie");
        let entry = json!({"OPENAI_API_KEY":"fixture-key"});
        fs::create_dir_all(home.path().join("web")).unwrap();
        let first = bind(home.path(), None, authority("one"), false).unwrap();
        fs::write(&cookie, b"fixture-session").unwrap();
        let same = replace(home.path(), Some(&first), authority("one"), &entry, false).unwrap();
        assert!(cookie.exists(), "a sign-in at the same primary keeps it");
        assert!(sign_out(home.path(), &same).unwrap());
        assert!(!cookie.exists(), "a sign-out removes it");
        // A record without a credential gives way without an agreement; its session goes all the same.
        for bind_only in [true, false] {
            let old = primary(home.path()).unwrap();
            let old = bind(home.path(), old.as_ref(), authority("two"), true).unwrap();
            fs::write(&cookie, b"fixture-session").unwrap();
            let next = if bind_only {
                bind(home.path(), Some(&old), authority("three"), false).unwrap()
            } else {
                replace(home.path(), Some(&old), authority("three"), &entry, false).unwrap()
            };
            assert!(!cookie.exists());
            assert_eq!(
                unlinked(home.path(), next.generation.as_deref().unwrap()).unwrap(),
                ["Paired device"]
            );
        }
    }

    #[test]
    fn an_agreed_binding_takes_the_place_of_the_stored_sign_in_and_lists_its_links_once() {
        let home = tempfile::tempdir().unwrap();
        let entry = json!({"OPENAI_API_KEY":"fixture-key"});
        let old = replace(home.path(), None, authority("one"), &entry, false).unwrap();
        fs::create_dir_all(home.path().join("sync")).unwrap();
        fs::write(home.path().join("sync/device.toml"), b"fixture").unwrap();
        assert!(bind(home.path(), Some(&old), authority("two"), false).is_err());
        assert_eq!(read_bound(home.path(), &old).unwrap(), Some(entry));
        let next = bind(home.path(), Some(&old), authority("two"), true).unwrap();
        assert_eq!(primary(home.path()).unwrap(), Some(next.clone()));
        assert!(!home.path().join("auth.json").exists());
        assert!(!home.path().join("sync/device.toml").exists());
        assert_eq!(
            unlinked(home.path(), next.generation.as_deref().unwrap()).unwrap(),
            ["Sync"]
        );
        // The agreement named `old`: once another sign-in is recorded it does not count.
        assert!(bind(home.path(), Some(&old), authority("three"), true).is_err());
        assert_eq!(primary(home.path()).unwrap(), Some(next));
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_reader_leaves_staging_cleanup_to_the_writer() {
        use std::os::unix::fs::PermissionsExt as _;
        let home = tempfile::tempdir().unwrap();
        let entry = json!({"OPENAI_API_KEY":"fixture-key"});
        let bound = replace(home.path(), None, authority("one"), &entry, true).unwrap();
        let pending = home.path().join(".sign-in-pending");
        fs::create_dir_all(&pending).unwrap();
        fs::write(pending.join("interrupted"), b"fixture").unwrap();
        fs::set_permissions(
            home.path().join("sign-in.lock"),
            fs::Permissions::from_mode(0o400),
        )
        .unwrap();
        fs::set_permissions(home.path(), fs::Permissions::from_mode(0o500)).unwrap();
        let read = read_bound(home.path(), &bound);
        fs::set_permissions(home.path(), fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(read.unwrap(), Some(entry));
        assert!(pending.join("interrupted").exists());
        sign_out(home.path(), &bound).unwrap();
        assert!(!pending.exists());
    }

    #[test]
    fn the_pairing_client_and_store_share_the_lock() {
        use std::io::{BufRead, BufReader, Write};
        use std::process::{Command, Stdio};
        let home = tempfile::tempdir().unwrap();
        let program = r#"import os,sys
f=open(sys.argv[1],"a+b")
if os.name=="nt":
 import msvcrt
 msvcrt.locking(f.fileno(),msvcrt.LK_NBLCK,1)
else:
 import fcntl
 fcntl.flock(f,fcntl.LOCK_EX|fcntl.LOCK_NB)
print("held",flush=True)
input()
"#;
        let mut child = Command::new(if cfg!(windows) { "python" } else { "python3" })
            .args(["-c", program])
            .arg(home.path().join("sign-in.lock"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        assert_eq!(ready.trim(), "held");
        let (started, waiting) = std::sync::mpsc::channel();
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let path = home.path();
            scope.spawn(move || {
                started.send(()).unwrap();
                done.send(replace(
                    path,
                    None,
                    authority("first"),
                    &json!({"OPENAI_API_KEY":"fixture"}),
                    false,
                ))
                .unwrap();
            });
            waiting.recv().unwrap();
            let blocked = finished.recv_timeout(std::time::Duration::from_millis(200));
            child.stdin.take().unwrap().write_all(b"\n").unwrap();
            assert!(child.wait().unwrap().success());
            assert!(matches!(
                blocked,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ));
            finished
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
                .unwrap();
        });
        assert!(home.path().join("sign-in.lock").is_file());
    }

    fn cluster_of(machine: &Primary) -> Primary {
        Primary {
            authority_sha256: "cd".repeat(32),
            machine_sha256: Some(machine.authority_sha256.clone()),
            ..authority(&machine.primary_id)
        }
    }

    #[test]
    fn a_running_session_goes_on_when_its_primary_proves_the_cluster_authority() {
        let _turn = one_session();
        let home = tempfile::tempdir().unwrap();
        let entry = json!({"OPENAI_API_KEY":"fixture"});
        let first = replace(home.path(), None, authority("first"), &entry, false).unwrap();
        adopt_session(home.path(), &first, &entry);
        let cluster = cluster_of(&first);
        let moved = update_authority(
            home.path(),
            &first,
            cluster.authority_sha256.clone(),
            first.authority_sha256.clone(),
        )
        .unwrap();
        assert_eq!(moved.generation, first.generation);
        assert_eq!(session_read(home.path()).unwrap(), Some(entry.clone()));
        assert_eq!(
            read_bound(home.path(), &first).unwrap(),
            Some(entry.clone())
        );
        renew_bound(home.path(), &first, &entry).unwrap();
        renew(home.path(), &entry).unwrap();
        // The same primary id under an authority that nobody vouched for is another one.
        let other = Primary {
            authority_sha256: "ef".repeat(32),
            ..authority("first")
        };
        replace(home.path(), Some(&moved), other, &entry, true).unwrap();
        assert_eq!(session_read(home.path()).unwrap(), None);
        reset_session();
    }

    #[test]
    fn the_same_account_signs_in_again_once_its_primary_has_a_cluster_without_losing_links() {
        let home = tempfile::tempdir().unwrap();
        let entry = json!({"OPENAI_API_KEY":"fixture"});
        let first = replace(home.path(), None, authority("first"), &entry, false).unwrap();
        put(home.path(), "sync/device.toml", &"device").unwrap();
        replace(home.path(), Some(&first), cluster_of(&first), &entry, false).unwrap();
        assert!(home.path().join("sync/device.toml").exists());
        assert!(!home.path().join(HISTORY).exists());
    }

    #[test]
    fn sign_out_removes_a_sign_in_that_no_valid_record_binds() {
        for record in [None, Some("{")] {
            let home = tempfile::tempdir().unwrap();
            fs::write(home.path().join("auth.json"), r#"{"version":2}"#).unwrap();
            if let Some(text) = record {
                fs::write(home.path().join("primary.json"), text).unwrap();
            }
            assert!(sign_out_unbound(home.path()).unwrap());
            assert!(!home.path().join("auth.json").exists());
            assert!(!home.path().join("primary.json").exists());
        }
        let home = tempfile::tempdir().unwrap();
        let entry = json!({"OPENAI_API_KEY":"fixture"});
        let kept = replace(home.path(), None, authority("first"), &entry, false).unwrap();
        assert!(!sign_out_unbound(home.path()).unwrap());
        assert_eq!(read(home.path()).unwrap(), Some((kept, entry)));
    }

    #[test]
    fn a_damaged_history_is_set_aside_and_the_replacement_goes_on() {
        let home = tempfile::tempdir().unwrap();
        let entry = json!({"OPENAI_API_KEY":"fixture"});
        let first = replace(home.path(), None, authority("first"), &entry, false).unwrap();
        fs::write(home.path().join(HISTORY), "[{").unwrap();
        replace(home.path(), Some(&first), authority("second"), &entry, true).unwrap();
        let rows: Vec<Value> = read_file(&home.path().join(HISTORY)).unwrap().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["primary_id"], "first");
        assert_eq!(
            fs::read_to_string(home.path().join(DAMAGED_HISTORY)).unwrap(),
            "[{"
        );
    }

    #[test]
    fn a_failed_replacement_puts_the_links_of_the_former_sign_in_back() {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path();
        let entry = json!({"OPENAI_API_KEY":"fixture"});
        replace(directory, None, authority("first"), &entry, false).unwrap();
        put(directory, "sync/device.toml", &"device").unwrap();
        put(directory, DEVICE_COOKIE, &"cookie").unwrap();
        let after = authority("second").with_entry(&entry).unwrap();
        for filename in ["primary.json", "auth.json"] {
            let result = publish(directory, &after, Some(&entry), |src, dst| {
                assert!(!directory.join("sync/device.toml").exists());
                if dst.ends_with(filename) {
                    return Err(io::Error::other("fixture"));
                }
                rename(src, dst)
            });
            assert!(result.is_err());
            assert!(directory.join("sync/device.toml").exists());
            assert!(directory.join(DEVICE_COOKIE).exists());
            assert!(!directory.join(HISTORY).exists());
        }
    }

    /// A replacement of the key sign-in `one` whose last step fails, while the folder of the Sync pairing
    /// has turned into a file: on every system and for every user nothing can be put back into it.
    fn failed_replacement(home: &Path, entry: Option<&Value>) -> (Primary, Value) {
        let old = json!({"OPENAI_API_KEY":"fixture-one"});
        let before = replace(home, None, authority("one"), &old, false).unwrap();
        put(home, SYNC_PAIRING, &"device").unwrap();
        put(home, DEVICE_COOKIE, &"cookie").unwrap();
        let mut after = authority("two");
        if let Some(entry) = entry {
            after = after.with_entry(entry).unwrap();
        }
        let last = if entry.is_some() {
            "auth.json"
        } else {
            "primary.json"
        };
        let error = publish(home, &after, entry, |src, dst| {
            if dst.ends_with(last) {
                fs::remove_dir(home.join("sync"))?;
                fs::write(home.join("sync"), b"")?;
                return Err(io::Error::other("the install failed"));
            }
            rename(src, dst)
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "the install failed");
        (before, old)
    }

    #[test]
    fn a_rollback_with_a_failing_step_still_restores_the_credential() {
        let next = json!({"OPENAI_API_KEY":"fixture-two"});
        for entry in [Some(&next), None] {
            let home = tempfile::tempdir().unwrap();
            let old = failed_replacement(home.path(), entry);
            assert_eq!(read(home.path()).unwrap(), Some(old));
            assert!(home.path().join(DEVICE_COOKIE).exists());
            assert!(!home.path().join(HISTORY).exists());
        }
    }

    #[test]
    fn a_pairing_that_could_not_be_put_back_returns_with_a_later_write() {
        let home = tempfile::tempdir().unwrap();
        let next = json!({"OPENAI_API_KEY":"fixture-two"});
        let (bound, entry) = failed_replacement(home.path(), Some(&next));
        renew_bound(home.path(), &bound, &entry).unwrap();
        fs::remove_file(home.path().join("sync")).unwrap();
        renew_bound(home.path(), &bound, &entry).unwrap();
        assert_eq!(
            read_file::<Value>(&home.path().join(SYNC_PAIRING)).unwrap(),
            Some(json!("device"))
        );
    }

    #[test]
    fn a_pairing_that_could_not_be_put_back_goes_with_its_sign_in() {
        let next = json!({"OPENAI_API_KEY":"fixture-two"});
        for signed_out in [true, false] {
            let home = tempfile::tempdir().unwrap();
            let (bound, entry) = failed_replacement(home.path(), Some(&next));
            assert!(home.path().join(KEPT).join(SYNC_PAIRING).exists());
            if signed_out {
                assert!(sign_out(home.path(), &bound).unwrap());
                assert!(
                    !home.path().join(KEPT).exists(),
                    "a sign-out leaves no pairing behind"
                );
                fs::remove_file(home.path().join("sync")).unwrap();
            } else {
                fs::remove_file(home.path().join("sync")).unwrap();
                // Another program stored another sign-in.
                put(
                    home.path(),
                    "primary.json",
                    &authority("two").with_entry(&entry).unwrap(),
                )
                .unwrap();
            }
            let stored = primary(home.path()).unwrap();
            replace(home.path(), stored.as_ref(), authority("two"), &entry, true).unwrap();
            assert!(!home.path().join(SYNC_PAIRING).exists());
            assert!(!home.path().join(KEPT).exists());
        }
    }

    #[test]
    fn a_waiting_pairing_stays_with_the_account_that_signs_in_again() {
        let home = tempfile::tempdir().unwrap();
        let next = json!({"OPENAI_API_KEY":"fixture-two"});
        let (mut bound, entry) = failed_replacement(home.path(), Some(&next));
        for _ in 0..2 {
            // The pairing's folder is still a file.
            bound = replace(home.path(), Some(&bound), authority("one"), &entry, false).unwrap();
            assert!(!home.path().join(SYNC_PAIRING).exists());
        }
        fs::remove_file(home.path().join("sync")).unwrap();
        renew_bound(home.path(), &bound, &entry).unwrap();
        assert_eq!(
            read_file::<Value>(&home.path().join(SYNC_PAIRING)).unwrap(),
            Some(json!("device"))
        );
        assert!(!home.path().join(KEPT).exists());
    }

    #[test]
    fn a_link_that_still_waits_does_not_hold_up_the_others() {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path();
        let entry = json!({"OPENAI_API_KEY":"fixture"});
        let bound = replace(directory, None, authority("one"), &entry, false).unwrap();
        put(directory, SYNC_PAIRING, &"device").unwrap();
        put(directory, DEVICE_COOKIE, &"cookie").unwrap();
        let after = authority("two").with_entry(&entry).unwrap();
        publish(directory, &after, Some(&entry), |_, _| {
            for folder in ["sync", "web"] {
                fs::remove_dir(directory.join(folder))?;
                fs::write(directory.join(folder), b"")?;
            }
            Err(io::Error::other("the install failed"))
        })
        .unwrap_err();
        for (folder, link) in [("sync", SYNC_PAIRING), ("web", DEVICE_COOKIE)] {
            fs::remove_file(directory.join(folder)).unwrap();
            renew_bound(directory, &bound, &entry).unwrap();
            assert!(directory.join(link).exists(), "{link}");
        }
    }

    #[test]
    fn a_pairing_is_never_without_a_durable_place() {
        let next = json!({"OPENAI_API_KEY":"fixture-two"});
        // The place for what cannot be put back is taken when the install fails; or the process ends there.
        for ends in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let directory = home.path();
            let entry = json!({"OPENAI_API_KEY":"fixture-one"});
            let bound = replace(directory, None, authority("one"), &entry, false).unwrap();
            put(directory, SYNC_PAIRING, &"device").unwrap();
            if ends {
                cut_off(directory, authority("two"), Some(&next), "primary.json");
            } else {
                let after = authority("two").with_entry(&next).unwrap();
                publish(directory, &after, Some(&next), |_, _| {
                    fs::remove_dir(directory.join("sync"))?;
                    fs::write(directory.join("sync"), b"")?;
                    let _ = fs::write(directory.join(KEPT), b"");
                    Err(io::Error::other("the install failed"))
                })
                .unwrap_err();
                fs::remove_file(directory.join("sync")).unwrap();
                let _ = fs::remove_file(directory.join(KEPT));
            }
            renew_bound(directory, &bound, &entry).unwrap();
            assert!(directory.join(SYNC_PAIRING).exists(), "ends: {ends}");
        }
    }

    #[test]
    fn an_old_credential_is_not_put_beside_a_new_record_that_would_take_it_up() {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path();
        let old = account("one");
        replace(directory, None, authority("one"), &old, false).unwrap();
        let mut entry = account("one");
        entry["tokens"]["access_token"] = json!("fixture-new");
        // The same id under an authority that nobody vouched for.
        let other = Primary {
            authority_sha256: "ef".repeat(32),
            ..authority("one")
        };
        let after = other.with_entry(&entry).unwrap();
        let result = publish(directory, &after, Some(&entry), |src, dst| {
            if dst.ends_with("auth.json") {
                // The record turns into one that cannot be replaced by a file.
                fs::remove_file(directory.join("primary.json"))?;
                fs::create_dir(directory.join("primary.json"))?;
                return Err(io::Error::other("the install failed"));
            }
            rename(src, dst)
        });
        assert_eq!(result.unwrap_err().to_string(), "the install failed");
        assert!(!directory.join("auth.json").exists());
    }

    #[test]
    fn adoption_rollback_keeps_the_credential_when_the_record_cannot_be_restored() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let auth = home.join("auth.json");
        let record = home.join("primary.json");
        let old = b"old credential";
        let adopted = b"adopted credential";
        let before = Before {
            next: Vec::new(),
            record: None,
            credential: Some(old.to_vec()),
            history: None,
            migration: None,
            adopted_credential: Some(adopted.to_vec()),
        };
        fs::write(&auth, adopted).unwrap();
        fs::create_dir(&record).unwrap();

        assert!(before.put_back(home).is_err());
        assert!(fs::read(&auth).is_ok_and(|bytes| bytes == adopted));

        fs::remove_dir(&record).unwrap();
        before.put_back(home).unwrap();
        assert!(fs::read(auth).is_ok_and(|bytes| bytes == old));
    }

    #[test]
    fn an_unlocked_renewal_before_publication_wins() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let auth = home.join("auth.json");
        let old = include_bytes!("../tests/fixtures/0.9.11.1-two/auth.json");
        fs::write(&auth, old).unwrap();
        let files = AdoptionFiles::read(home).unwrap();
        let snapshot = files.snapshot("0.9.13", None);
        write_update(home, &snapshot).unwrap();
        let legacy = files.legacy.unwrap();
        let record = authority("primary").with_entry(&legacy.entry).unwrap();
        let update = SignInUpdate {
            result: Some(AdoptionOutcome::Adopted),
            ..snapshot.clone()
        };
        let renewed = [old.as_slice(), b"\n"].concat();
        fs::write(&auth, &renewed).unwrap();

        publish_with_update(
            home,
            &record,
            Some(&legacy.entry),
            MigrationWrite::Adopt {
                update: &update,
                archive: &legacy.archive,
                auth: &files.auth,
            },
            rename,
        )
        .unwrap();

        assert!(
            fs::read(&auth).unwrap() == renewed,
            "the renewed file must win"
        );
        assert!(!home.join("primary.json").exists());
        assert!(!home.join(ARCHIVE).exists());
        assert!(!home.join(BEFORE).exists());
        assert!(read_sign_in_update(home).unwrap().as_ref() == Some(&snapshot));
    }

    /// The replacement of `first` by `next` ends without a rollback before `step` is in place.
    #[test]
    fn adoption_recovers_each_published_file_as_one_transaction() {
        let old = include_bytes!("../tests/fixtures/0.9.11.1-two/auth.json");
        let entry = serde_json::from_slice::<Value>(old).unwrap();
        let legacy = Legacy::select(entry).unwrap();
        let archive = &legacy.archive;
        let record = authority("primary").with_entry(&legacy.entry).unwrap();

        // Stop after the credential, record, archive, result, and commit-marker writes.
        // Before the commit marker moves, recovery restores all four original files.
        for stop_at in 1..=5 {
            let home = tempfile::tempdir().unwrap();
            let home = home.path();
            fs::write(home.join("auth.json"), old).unwrap();
            let files = AdoptionFiles::read(home).unwrap();
            let snapshot = files.snapshot("0.9.13", None);
            write_update(home, &snapshot).unwrap();
            let update = SignInUpdate {
                result: Some(AdoptionOutcome::Adopted),
                ..snapshot.clone()
            };
            let step = std::cell::Cell::new(0);
            let stop = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = publish_with_update(
                    home,
                    &record,
                    Some(&legacy.entry),
                    MigrationWrite::Adopt {
                        update: &update,
                        archive,
                        auth: &files.auth,
                    },
                    |source, target| {
                        rename(source, target)?;
                        step.set(step.get() + 1);
                        assert_ne!(step.get(), stop_at, "simulated process stop");
                        Ok(())
                    },
                );
            }));
            assert!(stop.is_err());
            let _guard = writer_lock(home).unwrap();
            if stop_at < 5 {
                assert!(fs::read(home.join("auth.json")).unwrap() == old);
                assert!(!home.join("primary.json").exists());
                assert!(!home.join(ARCHIVE).exists());
                assert!(read_sign_in_update(home).unwrap().as_ref() == Some(&snapshot));
            } else {
                assert!(adoption_record(home).unwrap().as_ref() == Some(&record));
                assert!(
                    store_read::<Value>(home, "auth.json").unwrap().as_ref() == Some(&legacy.entry)
                );
                assert!(
                    store_read::<serde_json::Map<String, Value>>(home, ARCHIVE)
                        .unwrap()
                        .as_ref()
                        == Some(archive)
                );
                assert!(read_sign_in_update(home).unwrap().as_ref() == Some(&update));
            }
        }
    }

    fn cut_off(home: &Path, next: Primary, entry: Option<&Value>, step: &str) {
        let after = entry.map_or(next.clone(), |entry| next.with_entry(entry).unwrap());
        let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = publish(home, &after, entry, |src, dst| {
                assert!(!dst.ends_with(step), "cut off");
                rename(src, dst)
            });
        }));
        assert!(cut.is_err());
    }

    #[test]
    fn a_sign_in_that_is_cut_off_before_the_new_record_keeps_the_old_one() {
        let first = json!({"OPENAI_API_KEY":"fixture-one"});
        let second = json!({"OPENAI_API_KEY":"fixture-two"});
        let home = tempfile::tempdir().unwrap();
        let old = replace(home.path(), None, authority("one"), &first, false).unwrap();
        cut_off(home.path(), authority("two"), Some(&second), "primary.json");
        assert_eq!(read(home.path()).unwrap(), Some((old, first)));
    }

    /// Old and new sign-ins: another primary, another account of one primary, the same id under another
    /// authority, the same person again, and a primary that is confirmed without a sign-in.
    fn replacements() -> Vec<(Value, Primary, Option<Value>)> {
        let mut other = account("one");
        let claims = json!({"sub":"another","https://ragon.dev/auth":{"org":"one"}}).to_string();
        other["tokens"]["id_token"] =
            json!(format!("e30.{}.fixture", URL_SAFE_NO_PAD.encode(claims)));
        let mut again = account("one");
        again["tokens"]["access_token"] = json!("fixture-again");
        let unvouched = Primary {
            authority_sha256: "ef".repeat(32),
            ..authority("one")
        };
        let key = |name: &str| json!({"OPENAI_API_KEY":name});
        vec![
            (
                key("fixture-one"),
                authority("two"),
                Some(key("fixture-two")),
            ),
            (account("one"), authority("two"), Some(account("two"))),
            (account("one"), authority("one"), Some(other)),
            (account("one"), unvouched, Some(account("one"))),
            (account("one"), authority("one"), Some(again)),
            (account("one"), authority("two"), None),
        ]
    }

    #[test]
    fn a_sign_in_that_is_cut_off_at_any_step_keeps_the_old_one() {
        for (index, (entry, next, new)) in replacements().into_iter().enumerate() {
            for step in ["primary.json", "auth.json", "before.json"] {
                if new.is_none() && step == "auth.json" {
                    continue;
                }
                let home = tempfile::tempdir().unwrap();
                let directory = home.path();
                let old = replace(directory, None, authority("one"), &entry, false).unwrap();
                put(directory, SYNC_PAIRING, &"device").unwrap();
                cut_off(directory, next.clone(), new.as_ref(), step);
                // Who reads the files themselves never finds the old credential under a record that takes it up.
                if matches!(index, 2 | 3) && step == "auth.json" {
                    assert!(!directory.join("auth.json").exists(), "{index}");
                }
                assert_eq!(
                    primary(directory).unwrap(),
                    Some(old.clone()),
                    "{index} {step}"
                );
                assert_eq!(
                    read(directory).unwrap(),
                    Some((old.clone(), entry.clone())),
                    "{index} {step}"
                );
                // The files are the old ones again, and the next write brings the pairing back.
                assert_eq!(
                    read_file(&directory.join("primary.json")).unwrap(),
                    Some(old.clone())
                );
                assert_eq!(
                    read_file(&directory.join("auth.json")).unwrap(),
                    Some(entry.clone())
                );
                assert!(!directory.join(HISTORY).exists());
                renew_bound(directory, &old, &entry).unwrap();
                assert!(directory.join(SYNC_PAIRING).exists(), "{index} {step}");
                assert!(!directory.join(PENDING).join("before.json").exists());
            }
        }
    }

    #[test]
    fn a_replacement_that_cannot_be_completed_is_undone() {
        for (index, (entry, next, new)) in replacements().into_iter().enumerate() {
            let home = tempfile::tempdir().unwrap();
            let old = replace(home.path(), None, authority("one"), &entry, false).unwrap();
            let after = new
                .as_ref()
                .map_or(next.clone(), |new| next.with_entry(new).unwrap());
            let result = publish(home.path(), &after, new.as_ref(), |src, dst| {
                if dst.ends_with("before.json") {
                    return Err(io::Error::other("the last step failed"));
                }
                rename(src, dst)
            });
            assert!(result.is_err(), "{index}");
            assert_eq!(read(home.path()).unwrap(), Some((old, entry)), "{index}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_cut_off_sign_in_reads_as_the_old_one_in_a_read_only_home() {
        use std::os::unix::fs::PermissionsExt as _;
        let home = tempfile::tempdir().unwrap();
        let old = replace(home.path(), None, authority("one"), &account("one"), false).unwrap();
        cut_off(
            home.path(),
            authority("two"),
            Some(&account("two")),
            "auth.json",
        );
        let folders = [home.path().to_owned(), home.path().join(PENDING)];
        let mode = |bits| {
            for folder in &folders {
                fs::set_permissions(folder, fs::Permissions::from_mode(bits)).unwrap();
            }
        };
        mode(0o500);
        let found = read(home.path());
        mode(0o700);
        assert_eq!(found.unwrap(), Some((old, account("one"))));
    }

    #[test]
    fn a_cut_off_sign_in_does_not_bring_back_what_was_removed_or_replaced() {
        let cut = || {
            let home = tempfile::tempdir().unwrap();
            let old = replace(home.path(), None, authority("one"), &account("one"), false).unwrap();
            cut_off(
                home.path(),
                authority("two"),
                Some(&account("two")),
                "auth.json",
            );
            (home, old)
        };
        let (home, old) = cut();
        assert!(sign_out(home.path(), &old).unwrap());
        assert!(read(home.path()).unwrap().is_none());
        for name in ["primary.json", "auth.json", PENDING, KEPT] {
            assert!(!home.path().join(name).exists(), "{name}");
        }
        // Another program stored another sign-in meanwhile.
        let (home, _) = cut();
        let third = authority("three").with_entry(&account("three")).unwrap();
        put(home.path(), "primary.json", &third).unwrap();
        put(home.path(), "auth.json", &account("three")).unwrap();
        assert_eq!(read(home.path()).unwrap(), Some((third, account("three"))));
    }

    #[test]
    fn a_pairing_waits_while_a_folder_stands_in_its_place() {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path();
        let entry = json!({"OPENAI_API_KEY":"fixture-one"});
        let mut bound = replace(directory, None, authority("one"), &entry, false).unwrap();
        put(directory, SYNC_PAIRING, &"device").unwrap();
        let next = json!({"OPENAI_API_KEY":"fixture-two"});
        let after = authority("two").with_entry(&next).unwrap();
        publish(directory, &after, Some(&next), |_, _| {
            fs::create_dir(directory.join(SYNC_PAIRING))?;
            Err(io::Error::other("the install failed"))
        })
        .unwrap_err();
        let waits = || read_file::<Value>(&directory.join(KEPT).join(SYNC_PAIRING)).unwrap();
        assert_eq!(waits(), Some(json!("device")), "after the rollback");
        renew_bound(directory, &bound, &entry).unwrap();
        assert_eq!(waits(), Some(json!("device")), "after a write");
        bound = replace(directory, Some(&bound), authority("one"), &entry, false).unwrap();
        assert_eq!(
            waits(),
            Some(json!("device")),
            "after the same account signed in again"
        );
        fs::remove_dir(directory.join(SYNC_PAIRING)).unwrap();
        renew_bound(directory, &bound, &entry).unwrap();
        assert_eq!(
            read_file(&directory.join(SYNC_PAIRING)).unwrap(),
            Some(json!("device"))
        );
        assert!(!directory.join(KEPT).exists());
    }

    #[test]
    fn a_pairing_waits_while_a_file_that_is_none_stands_in_its_place() {
        for blocker in [
            "",
            "device = \"cut o",
            "device = \"d\"\n",
            "[device]\nsecret = \"s\"\n",
        ] {
            let home = tempfile::tempdir().unwrap();
            let directory = home.path();
            let entry = json!({"OPENAI_API_KEY":"fixture-one"});
            let mut bound = replace(directory, None, authority("one"), &entry, false).unwrap();
            let pairing = "device = \"old\"\nsecret = \"fixture\"\n";
            save_sync_pairing(directory, pairing).unwrap();
            let next = json!({"OPENAI_API_KEY":"fixture-two"});
            let after = authority("two").with_entry(&next).unwrap();
            let fails = || {
                publish(directory, &after, Some(&next), |_, _| {
                    fs::write(directory.join(SYNC_PAIRING), blocker)?;
                    Err(io::Error::other("the install failed"))
                })
                .unwrap_err()
            };
            let waits = || fs::read_to_string(directory.join(KEPT).join(SYNC_PAIRING)).ok();
            fails();
            assert_eq!(
                waits().as_deref(),
                Some(pairing),
                "{blocker:?}: after the rollback"
            );
            renew_bound(directory, &bound, &entry).unwrap();
            assert_eq!(
                waits().as_deref(),
                Some(pairing),
                "{blocker:?}: after a write"
            );
            bound = replace(directory, Some(&bound), authority("one"), &entry, false).unwrap();
            assert_eq!(
                waits().as_deref(),
                Some(pairing),
                "{blocker:?}: after the same account signed in again"
            );
            fails();
            assert_eq!(
                waits().as_deref(),
                Some(pairing),
                "{blocker:?}: after another rollback"
            );
            fs::remove_file(directory.join(SYNC_PAIRING)).unwrap();
            renew_bound(directory, &bound, &entry).unwrap();
            assert_eq!(
                fs::read_to_string(directory.join(SYNC_PAIRING)).unwrap(),
                pairing
            );
            assert!(!directory.join(KEPT).exists());
        }
    }

    #[test]
    fn a_waiting_link_gives_way_only_to_one_that_its_reader_accepts() {
        for (link, blockers, newer) in [
            (
                SYNC_PAIRING,
                ["", "device"],
                "device = \"new\"\nsecret = \"fixture\"\n",
            ),
            (
                SERVED_ACCOUNT,
                ["", "{\"username\":\"fixture\"}"],
                "{\"user_id\":\"fixture\"}",
            ),
            (DEVICE_COOKIE, ["", "\n"], "fixture\n"),
        ] {
            let home = tempfile::tempdir().unwrap();
            let directory = home.path();
            let entry = json!({"OPENAI_API_KEY":"fixture-one"});
            let bound = replace(directory, None, authority("one"), &entry, false).unwrap();
            let waiting = directory.join(KEPT).join(link);
            put(directory, &format!("{KEPT}/primary.json"), &bound).unwrap();
            private_file::write(&waiting, b"kept").unwrap();
            for blocker in blockers {
                private_file::write(&directory.join(link), blocker.as_bytes()).unwrap();
                renew_bound(directory, &bound, &entry).unwrap();
                assert!(waiting.is_file(), "{link}: {blocker:?}");
            }
            fs::write(directory.join(link), newer).unwrap();
            renew_bound(directory, &bound, &entry).unwrap();
            assert_eq!(fs::read_to_string(directory.join(link)).unwrap(), newer);
            assert!(!directory.join(KEPT).exists(), "{link}");
        }
    }

    #[test]
    fn a_folder_in_the_place_of_a_waiting_pairing_does_not_hold_up_another_sign_in() {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path();
        let entry = json!({"OPENAI_API_KEY":"fixture-one"});
        let bound = replace(directory, None, authority("one"), &entry, false).unwrap();
        put(directory, &format!("{KEPT}/primary.json"), &bound).unwrap();
        put(directory, &format!("{KEPT}/{SYNC_PAIRING}"), &"device").unwrap();
        fs::create_dir_all(directory.join(SYNC_PAIRING)).unwrap();
        let next = json!({"OPENAI_API_KEY":"fixture-two"});
        let saved = replace(directory, Some(&bound), authority("two"), &next, true).unwrap();
        assert_eq!(read(directory).unwrap(), Some((saved, next)));
        assert!(
            !directory.join(KEPT).exists(),
            "the pairing was of the former sign-in"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_waiting_pairing_that_cannot_be_looked_at_is_not_taken_for_none() {
        use std::os::unix::fs::PermissionsExt as _;
        let home = tempfile::tempdir().unwrap();
        let directory = home.path();
        let next = json!({"OPENAI_API_KEY":"fixture-two"});
        let (bound, entry) = failed_replacement(directory, Some(&next));
        fs::remove_file(directory.join("sync")).unwrap();
        let folder = directory.join(KEPT).join("sync");
        let mode = |bits| fs::set_permissions(&folder, fs::Permissions::from_mode(bits)).unwrap();
        mode(0o000);
        let written = renew_bound(directory, &bound, &entry);
        if folder.exists() {
            mode(0o700);
        }
        written.unwrap();
        renew_bound(directory, &bound, &entry).unwrap();
        assert_eq!(
            read_file(&directory.join(SYNC_PAIRING)).unwrap(),
            Some(json!("device"))
        );
    }
}
