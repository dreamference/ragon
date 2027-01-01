//! Chat identities bound to node users (specs/DREAMFERENCE_AUTH.md §14.1).
//!
//! A chat identity (a Telegram user id, a Discord user id, a Matrix user id) is bound to one
//! **existing** node user. `ragon chat pair <kind>` on a signed-in machine asks the primary for a
//! pairing code; the user sends it to the bot; the bridge redeems it at the primary with the
//! node's service key and keeps the binding key the primary minted, in `bindings.json` (0600).
//! The bridge then reaches the model with that key as a Bearer, as that user, never with the
//! device cookie.
//!
//! The files, in the chat folder (0700):
//!
//! - `bindings.json`: `{"bindings": {"<kind>:<identity>": {"username", "key", "chat"}}}`;
//! - `bindings.v2`: the marker that the 0.9.8 pairings were dropped (see [`drop_old_pairings`]);
//! - `primary.json`: `{"gate", "node", "node_id", "ca_pem"}`, written by `ragon chat pair`: where the
//!   primary is, and its CA when it has its own;
//! - `primary-ca.pem`: that CA again, for a bridge of an earlier release; read only where
//!   `primary.json` has no `ca_pem` at all, as an earlier release wrote it (`null`: no CA);
//! - `pairing-hints.json`: when each chat was last told how to pair (once a day).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::telegram::{REPLY_LIMIT, read_up_to};

/// The chat kinds a pairing code can be for (the primary checks the same list).
pub const KINDS: [&str; 6] = ["telegram", "discord", "matrix", "kakao", "wechat", "wecom"];

/// How long an unbound chat is left alone after it was told how to pair.
pub const HINT_EVERY_SECS: u64 = 24 * 60 * 60;

/// One bound chat identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    /// The node user's name.
    pub username: String,
    /// The key the primary minted for this binding; revoked when the binding is removed.
    pub key: String,
    /// The hub's chat key (`telegram:<chat id>`, …) the identity talks in.
    pub chat: String,
}

/// The bindings of one bridge, as `bindings.json` holds them.
#[derive(Clone, Debug, Default)]
pub struct Bindings {
    map: BTreeMap<String, Binding>,
    original: Option<BTreeMap<String, Binding>>,
}

impl PartialEq for Bindings {
    fn eq(&self, other: &Self) -> bool { self.map == other.map }
}
impl Eq for Bindings {}

const MAX_BINDINGS: usize = 1024 * 1024;
const MAX_REDEEM_REPLY: usize = 64 * 1024;

fn identity_key(kind: &str, identity: &str) -> String {
    format!("{kind}:{identity}")
}

fn path(dir: &Path) -> PathBuf {
    dir.join("bindings.json")
}

/// Writes `text` to `path` readable by the owner only. The file is replaced by a rename, so an
/// interrupted write leaves the old content and never a part of the new one.
pub(crate) fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    Prepared::new(path, text)?.put_in_place()
}

/// A file's new content, written beside it and not in its place yet.
struct Prepared {
    temporary: tempfile::NamedTempFile,
    target: PathBuf,
}

impl Prepared {
    fn new(path: &Path, text: &str) -> std::io::Result<Self> {
        use std::io::Write;
        // A symbolic link stays: what it names is replaced.
        let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let dir = target.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
        // Owner only from its creation on Unix.
        let mut temporary = tempfile::NamedTempFile::new_in(dir)?;
        temporary.write_all(text.as_bytes())?;
        temporary.as_file().sync_all()?;
        Ok(Self { temporary, target })
    }

    fn put_in_place(self) -> std::io::Result<()> {
        self.temporary.persist(&self.target)?;
        Ok(())
    }
}

impl Bindings {
    /// Reads `bindings.json`; empty when there is none.
    pub fn load(dir: &Path) -> Bindings {
        recover_interrupted_pairing(dir)
            .and_then(|()| Self::read(dir, crate::kakao::KakaoConfig::path(dir).exists())).unwrap_or_else(|_| Bindings {
            map: BTreeMap::new(), original: Some(BTreeMap::new()),
        })
    }

    pub(crate) fn try_load(dir: &Path) -> std::io::Result<Bindings> {
        recover_interrupted_pairing(dir)?;
        Self::read(dir, true)
    }

    /// What the file holds and still counts: a stopped bridge ([`set_up_elsewhere`]) is bound to nobody.
    fn read(dir: &Path, kakao: bool) -> std::io::Result<Bindings> {
        if set_up_elsewhere(dir) {
            return Ok(Bindings { map: BTreeMap::new(), original: Some(BTreeMap::new()) });
        }
        Self::read_all(dir, kakao)
    }

    /// The chats bound in the file, whichever primary they were bound with.
    pub(crate) fn all_chats(dir: &Path) -> Vec<String> {
        recover_interrupted_pairing(dir).and_then(|()| Self::read_all(dir, false)).unwrap_or_default().map.into_values().map(|binding| binding.chat).collect()
    }

    fn read_all(dir: &Path, kakao: bool) -> std::io::Result<Bindings> {
        let file = path(dir);
        let source = if kakao {
            crate::hooks::read_regular(&file, MAX_BINDINGS, false)
        } else {
            std::fs::read(file)
        };
        let bytes = match source {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Bindings { map: BTreeMap::new(), original: Some(BTreeMap::new()) });
            }
            Err(err) => return Err(err),
        };
        let value: Value = serde_json::from_slice(&bytes)?;
        let invalid = || std::io::Error::other("invalid bindings file");
        let items = value.get("bindings").and_then(Value::as_object).ok_or_else(invalid)?;
        let mut map = BTreeMap::new();
        for (id, item) in items {
            let field = |name| item.get(name).and_then(Value::as_str).map(str::to_string);
            let (Some(username), Some(key)) = (field("username"), field("key")) else {
                if kakao { return Err(invalid()); }
                continue;
            };
            map.insert(id.clone(), Binding {
                username, key,
                chat: field("chat").unwrap_or_default(),
            });
        }
        Ok(Bindings { original: Some(map.clone()), map })
    }

    /// Saves the bindings, mode 0600.
    ///
    /// # Errors
    /// The file cannot be written.
    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        self.save_checked(dir, crate::kakao::KakaoConfig::path(dir).exists())
    }

    fn save_checked(&self, dir: &Path, kakao: bool) -> std::io::Result<()> {
        let _guard = crate::kakao::file_lock(dir, "bindings.lock")?;
        recover_bindings(dir)?;
        // A different adapter may have updated the shared file since this caller loaded it.
        // Apply only this caller's edits, so a stale writer cannot resurrect a removed key.
        let mut map = Self::read(dir, kakao)?.map;
        if let Some(original) = &self.original {
            map.retain(|id, _| !original.contains_key(id) || self.map.contains_key(id));
            for (id, binding) in &self.map {
                if original.get(id) != Some(binding) {
                    map.insert(id.clone(), binding.clone());
                }
            }
        } else {
            map.clone_from(&self.map);
        }
        Self::write(dir, kakao, &map)
    }

    /// Replaces (`None`: removes) the binding of an identity only while it still holds `key`: a chat
    /// paired again since `key` was read keeps its new binding. Whether it did.
    ///
    /// # Errors
    /// The file cannot be read or written.
    pub(crate) fn replace_if(dir: &Path, kind: &str, identity: &str, key: &str, new: Option<Binding>) -> std::io::Result<bool> {
        let kakao = crate::kakao::KakaoConfig::path(dir).exists();
        let _guard = crate::kakao::file_lock(dir, "bindings.lock")?;
        recover_bindings(dir)?;
        let mut map = Self::read(dir, kakao)?.map;
        let id = identity_key(kind, identity);
        if map.get(&id).is_none_or(|now| now.key != key) {
            return Ok(false);
        }
        match new {
            Some(binding) => map.insert(id, binding),
            None => map.remove(&id),
        };
        Self::write(dir, kakao, &map)?;
        Ok(true)
    }

    /// Writes the file; the caller holds `bindings.lock`.
    fn write(dir: &Path, kakao: bool, map: &BTreeMap<String, Binding>) -> std::io::Result<()> {
        let items: serde_json::Map<String, Value> = map.iter().map(|(id, b)| (
            id.clone(), json!({ "username": b.username, "key": b.key, "chat": b.chat })
        )).collect();
        let data = serde_json::to_vec_pretty(&json!({ "bindings": items }))?;
        if kakao && data.len() > MAX_BINDINGS { return Err(std::io::Error::other("bindings file too large")); }
        crate::kakao::write_private(&path(dir), &data)
    }

    /// Binds (or moves) an identity: one identity maps to exactly one user.
    pub fn bind(&mut self, kind: &str, identity: &str, binding: Binding) {
        self.map.insert(identity_key(kind, identity), binding);
    }

    /// Removes an identity's binding.
    pub fn remove(&mut self, kind: &str, identity: &str) -> bool {
        self.map.remove(&identity_key(kind, identity)).is_some()
    }

    /// The binding of an identity.
    pub fn get(&self, kind: &str, identity: &str) -> Option<&Binding> {
        self.map.get(&identity_key(kind, identity))
    }

    /// The binding whose chat key is `chat` (a topic suffix after the chat id is ignored by the
    /// caller, which passes the base).
    pub fn for_chat(&self, chat: &str) -> Option<&Binding> {
        self.map.values().find(|b| b.chat == chat)
    }

    /// The chat keys of every binding that holds `key`.
    pub fn chats_of_key(&self, key: &str) -> Vec<String> {
        self.map.values().filter(|b| b.key == key).map(|b| b.chat.clone()).collect()
    }

    /// The identities bound for one chat kind.
    pub fn identities(&self, kind: &str) -> Vec<String> {
        let prefix = format!("{kind}:");
        self.map.keys().filter_map(|k| k.strip_prefix(&prefix).map(str::to_string)).collect()
    }

    /// Removes every identity of one kind.
    pub fn remove_kind(&mut self, kind: &str) -> usize {
        let prefix = format!("{kind}:");
        let before = self.map.len();
        self.map.retain(|id, _| !id.starts_with(&prefix));
        before - self.map.len()
    }

    /// The current identity and binding for each private chat of this messenger.
    pub fn for_kind<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = (&'a str, &'a Binding)> {
        let prefix = format!("{kind}:");
        self.map.iter().filter_map(move |(key, binding)| {
            Some((key.strip_prefix(&prefix)?, binding))
        })
    }

    /// How many identities are bound.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether nothing is bound.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// Drops every binding of one chat kind from `bindings.json` (an adapter turned off or moved to
/// another bot). A binding's key is held only here, so dropping it cuts that chat off at once.
pub fn drop_kind(dir: &Path, kind: &str) -> std::io::Result<()> {
    let mut bindings = Bindings::try_load(dir)?;
    if bindings.remove_kind(kind) > 0 {
        bindings.save_checked(dir, true)?;
    }
    Ok(())
}

/// The upgrade to 0.9.9: every pairing of the earlier releases is dropped, once (§14.1). The paired
/// user ids of `telegram.json` and `discord.json` go and the allow-list marker is written; every
/// phone pairs again. Runs only on a node whose gate advertises accounts ([`settle_pairings`]).
/// Returns whether anything was dropped (false on every later start).
pub fn drop_old_pairings(dir: &Path) -> bool {
    let marker = dir.join("bindings.v2");
    if marker.exists() {
        return false;
    }
    backup_before_drop(dir);
    for (file, field) in [("telegram.json", "users"), ("discord.json", "users")] {
        let file = dir.join(file);
        let Some(mut value) = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { continue };
        if let Some(object) = value.as_object_mut()
            && object.contains_key(field)
        {
            object.insert(field.to_string(), if field == "users" && file.ends_with("discord.json") { json!({}) } else { json!([]) });
            let _ = write_private(&file, &serde_json::to_string_pretty(&value).unwrap_or_default());
        }
    }
    let _ = std::fs::remove_file(path(dir));
    for sub in ["pairing", "discord/pairing"] {
        let _ = std::fs::remove_dir_all(dir.join(sub));
    }
    let _ = std::fs::write(&marker, ACCOUNTS_MARKER);
    // The 0.9.8 repair's marker was informational only; the real drop has run, so it goes.
    let _ = std::fs::remove_file(dir.join(REPAIRED_MARKER));
    true
}

/// Today's UTC date as `YYYY-MM-DD`.
fn utc_date() -> String {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400) as i64;
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Copies the files the drop changes to `<name>.bak-<date>` beside them, private like the originals
/// (they hold bot tokens). A file that is absent is skipped; an existing backup is not overwritten.
fn backup_before_drop(dir: &Path) {
    let date = utc_date();
    for name in ["telegram.json", "discord.json", "bindings.json"] {
        let Ok(text) = std::fs::read_to_string(dir.join(name)) else { continue };
        let target = dir.join(format!("{name}.bak-{date}"));
        if !target.exists() {
            let _ = write_private(&target, &text);
        }
    }
}

/// What the one-time drop writes to `bindings.v2` when it runs on a node with accounts.
pub const ACCOUNTS_MARKER: &str = "accounts\n";
/// What 0.9.8 wrote there: it dropped the pairings whether or not the node had accounts.
pub const RELEASE_098_MARKER: &str = "0.9.9";
/// Where [`repair_098_drop`] moves 0.9.8's marker: kept, not deleted, as a record.
pub const REPAIRED_MARKER: &str = "bindings.v2.dropped-0.9.8";

/// Whether the bridge pairs through accounts, from the gate's answer (`Some(true)`: it advertises
/// an accounts service; `Some(false)`: it answered successfully without one; `None`: no answer or
/// an error answer). It fails closed: accounts are off only for a definite "no accounts" while
/// nothing is bound and no accounts drop ever ran. Otherwise the folder decides (a chat is bound,
/// or the accounts marker is there), so a wrong answer cannot hand a bound node back to the
/// unauthenticated 0.9.7 pairing.
pub fn accounts_mode(dir: &Path, gate: Option<bool>) -> bool {
    gate == Some(true) || marker_text(dir).as_deref() == Some(ACCOUNTS_MARKER.trim()) || !Bindings::load(dir).is_empty()
}

fn marker_text(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join("bindings.v2")).ok().map(|text| text.trim().to_string())
}

/// What `serve` does to the folder for the gate's answer; returns the line to print, if any.
/// With accounts: the one-time drop of the 0.9.7 pairings. Without: the repair of a 0.9.8 drop.
/// Without an answer: nothing.
pub fn settle_pairings(dir: &Path, gate: Option<bool>) -> Option<&'static str> {
    match gate {
        Some(true) => drop_old_pairings(dir).then_some(
            "ragon chat: earlier pairings were dropped; pair each chat again with `ragon pair <telegram|discord|matrix>`.",
        ),
        Some(false) => repair_098_drop(dir).then_some(
            "ragon chat: 0.9.8 dropped this node's Telegram and Discord pairings, which cannot be restored: pair each user again with `ragon chat telegram pair` or `ragon chat discord pair`. Matrix needs nothing.",
        ),
        None => None,
    }
}

/// Undoes what 0.9.8 left on a node without accounts: its drop ran there although nothing could
/// replace the pairings, and its marker would stop the real drop when accounts arrive. The marker
/// is moved aside (not deleted) so that drop runs again then; the dropped lists themselves are gone
/// (0.9.8 emptied them in place), so the users pair again. Touches nothing when a chat is bound,
/// and returns whether it moved the marker.
pub fn repair_098_drop(dir: &Path) -> bool {
    if marker_text(dir).as_deref() != Some(RELEASE_098_MARKER) || !Bindings::load(dir).is_empty() {
        return false;
    }
    std::fs::rename(dir.join("bindings.v2"), dir.join(REPAIRED_MARKER)).is_ok()
}

/// `/whoami` and `/sessions` on a node without accounts.
pub const NO_ACCOUNTS: &str = "This node has no accounts: everyone paired with this bot talks to it as its owner.";

/// The one reply an unbound chat gets (at most once a day), and a wrong code's reply.
pub fn instruction(kind: &str) -> String {
    format!("This {kind} chat is not paired to a Ragon account. On a machine where you are signed in to Ragon, run `ragon pair {kind}`, then send me the code it shows.")
}

/// [`instruction`] of the bridge in `dir`, which says first that it stopped with the sign-in it was set up under.
pub fn instruction_in(dir: &Path, kind: &str) -> String {
    if set_up_elsewhere(dir) { stopped_line(kind) } else { instruction(kind) }
}

/// What a chat reads once the computer was signed in to another primary than its bridge was set up with.
pub fn stopped_line(kind: &str) -> String {
    format!("This computer is signed in to another Ragon primary now, so this {kind} bridge has stopped. To use it again, run `ragon pair {kind}` on that computer, then send me the code it shows.")
}

/// Whether the bridge in `dir` was set up under another primary than the one its home is bound to now: its keys are
/// that one's, so it stops until `ragon pair` sets it up again. A record nobody can read stops it too. A home with
/// no record, or a setup that names no node, says nothing: a node's own bridge runs on the service key.
pub fn set_up_elsewhere(dir: &Path) -> bool {
    let Some(home) = dir.parent() else { return false };
    match ragon_primary_store::primary(home) {
        Ok(Some(bound)) => node_id(dir).is_some_and(|id| id != bound.primary_id),
        // A record that names nobody is not the primary of this setup either.
        _ => home.join("primary.json").symlink_metadata().is_ok(),
    }
}

/// The id of the primary this bridge was set up with.
fn node_id(dir: &Path) -> Option<String> {
    setup_field(dir, "node_id")
}

fn setup_field(dir: &Path, field: &str) -> Option<String> {
    let value: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("primary.json")).ok()?).ok()?;
    value.get(field).and_then(Value::as_str).map(str::to_string)
}

/// Whether `chat` may be told how to pair now (once a day), and records that it was.
pub fn hint_due(dir: &Path, chat: &str, now_secs: u64) -> bool {
    let file = dir.join("pairing-hints.json");
    let mut value: Value = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
    let last = value.get(chat).and_then(Value::as_u64);
    if last.is_some_and(|at| now_secs.saturating_sub(at) < HINT_EVERY_SECS) {
        return false;
    }
    if let Some(object) = value.as_object_mut() {
        object.retain(|_, at| at.as_u64().is_some_and(|at| now_secs.saturating_sub(at) < HINT_EVERY_SECS));
        object.insert(chat.to_string(), json!(now_secs));
    }
    let _ = write_private(&file, &value.to_string());
    true
}

/// The `/whoami` line.
pub fn whoami(username: &str, node: &str) -> String {
    format!("Paired to {username} on {node}")
}

/// The primary named by the bridge, with its address in the form the client uses.
#[derive(PartialEq, Eq, serde::Serialize)]
pub(crate) struct BridgePrimary {
    gate: String,
    node: String,
    node_id: Option<String>,
}

/// What `primary.json` itself says of the CA: none (an empty one is none too), or this one. The outer
/// `None`: an earlier release wrote it, and `primary-ca.pem` decides.
fn own_ca(setup: &Value) -> std::io::Result<Option<Option<Vec<u8>>>> {
    match setup.get("ca_pem") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(pem)) => Ok(Some((!pem.is_empty()).then(|| pem.as_bytes().to_vec()))),
        Some(_) => Err(std::io::Error::other("primary.json has no valid ca_pem")),
    }
}

/// The setup that `read` gives (`primary.json`), and the CA that belongs to it. A pairing writes an
/// earlier release's CA into `primary.json` before it replaces `primary-ca.pem` ([`write_primary`]):
/// a setup that still is what it was after `ca` was read had that CA.
fn setup_with_ca(
    read: impl Fn() -> std::io::Result<Option<Value>>,
    ca: impl Fn() -> std::io::Result<Option<Vec<u8>>>,
) -> std::io::Result<Option<(Value, Option<Vec<u8>>)>> {
    let mut setup = read()?;
    loop {
        let Some(value) = setup else { return Ok(None) };
        if let Some(own) = own_ca(&value)? {
            return Ok(Some((value, own)));
        }
        let beside = ca();
        let now = read()?;
        if now.as_ref() == Some(&value) {
            return Ok(Some((value, beside?)));
        }
        setup = now;
    }
}

/// `None` for a file that is not there.
fn read_if_there(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn read_setup(dir: &Path) -> std::io::Result<Option<Value>> {
    read_if_there(&dir.join("primary.json"))?.map(|bytes| serde_json::from_slice(&bytes).map_err(Into::into)).transpose()
}

impl BridgePrimary {
    pub(crate) fn read(dir: &Path) -> std::io::Result<Option<Self>> {
        read_setup(dir)?.map(|setup| Self::of(&setup)).transpose()
    }

    fn of(setup: &Value) -> std::io::Result<Self> {
        let gate = setup.get("gate").and_then(Value::as_str)
            .ok_or_else(|| std::io::Error::other("primary.json has no gate"))?;
        Ok(Self {
            gate: gate.trim_end_matches('/').to_string(),
            node: setup.get("node").and_then(Value::as_str).unwrap_or("this node").to_string(),
            node_id: setup.get("node_id").and_then(Value::as_str).map(str::to_string),
        })
    }
}

/// What the bridge knows of its primary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Primary {
    /// The gate's base URL.
    pub gate: String,
    /// The node's display name, for the confirmation line.
    pub node: String,
    /// The node's service key, which only redeems codes.
    pub service_key: String,
    /// The primary's CA, when it has its own.
    pub ca_pem: Option<Vec<u8>>,
    /// The node's id, which its cluster's certificate has to name; an older pairing wrote none.
    pub node_id: Option<String>,
}

/// The authority a primary is trusted by, and the id of that primary.
#[derive(Clone, Copy, Debug)]
pub struct Authority<'a> {
    pub pem: &'a [u8],
    pub node_id: Option<&'a str>,
}

/// What a person reads when their code was not judged, so it was not counted.
pub const CODE_NOT_CHECKED: &str = "I could not check that code: the accounts server did not answer, or it refused this node. It was not counted as a wrong code. Try again in a moment, or ask the node's owner.";

/// Why a code did not bind.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// The primary said the code is not valid (a wrong code is the same reply as an expired one).
    Invalid,
    /// The primary could not be asked: no configuration, or it is down (§7).
    Unreachable,
}

/// A redeemed code.
#[derive(Debug, PartialEq, Eq)]
pub struct Redeemed {
    pub username: String,
    pub key: String,
}

/// Writes where the primary is, for the bridge: called by the pairing step. The bindings of another primary go:
/// their keys are never sent to this one.
///
/// # Errors
/// The folder cannot be written.
pub fn write_primary(dir: &Path, gate: &str, node: &str, authority: Option<Authority<'_>>) -> std::io::Result<()> {
    PrimaryWrite::prepare(dir, gate, node, authority)?.commit()
}

/// A staged primary replacement. Holding it keeps other pairing and binding writers out
/// while the caller checks the other destination.
pub struct PrimaryWrite {
    dir: PathBuf,
    primary: Prepared,
    ca: Option<(Prepared, Option<Vec<u8>>)>,
    other: bool,
    _guard: std::fs::File,
}

impl PrimaryWrite {
    /// Stage the replacement files without changing the active primary or its bindings.
    ///
    /// # Errors
    /// The current files cannot be recovered or the directory cannot accept the replacement.
    pub fn prepare(dir: &Path, gate: &str, node: &str, authority: Option<Authority<'_>>) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        // A node's bridge folder stays as it is: it is not the caller's to open or close.
        let guard = crate::kakao::file_lock_in(dir, "bindings.lock")?;
        recover_bindings(dir)?;
        let file = dir.join("primary.json");
        let ca_file = dir.join("primary-ca.pem");
        check_not_directory(std::fs::metadata(&file), "primary.json")?;
        let id = authority.and_then(|authority| authority.node_id);
        let pem = authority.map(|authority| String::from_utf8_lossy(authority.pem));
        let mut setup = json!({ "gate": gate, "node": node, "ca_pem": pem });
        if let Some(id) = id {
            setup["node_id"] = id.into();
        }
        let same = match (node_id(dir), id) {
            (Some(former), Some(id)) => former == id,
            // One of the two setups does not say whose it is: only the address can tell.
            _ => setup_field(dir, "gate").is_some_and(|former| former.trim_end_matches('/') == gate.trim_end_matches('/')),
        };
        let other = !same && file.symlink_metadata().is_ok();
        if other {
            check_not_directory(path(dir).symlink_metadata(), "bindings.json")?;
        }
        let primary = Prepared::new(&file, &setup.to_string())?;
        let ca = pem.map(|pem| {
            let former = read_if_there(&ca_file)?;
            Ok::<_, std::io::Error>((Prepared::new(&ca_file, &pem)?, former))
        }).transpose()?;
        Ok(Self { dir: dir.to_path_buf(), primary, ca, other, _guard: guard })
    }

    /// Install the staged setup. The primary rename decides which bindings are active.
    ///
    /// # Errors
    /// The replacement could not be installed.
    pub fn commit(self) -> std::io::Result<()> {
        self.commit_and_hold().map(drop)
    }

    /// Install the setup and retain the write lock until the caller finishes its other destination.
    ///
    /// # Errors
    /// The replacement could not be installed.
    pub fn commit_and_hold(self) -> std::io::Result<std::fs::File> {
        let Self { dir, primary, ca, other, _guard: guard } = self;
        let former_ca = match ca {
            Some((ca, former)) => {
                keep_ca_with_setup(&dir, former.as_deref())?;
                ca.put_in_place()?;
                Some(former)
            }
            None => None,
        };
        let result = (|| {
            if other {
                set_aside(&dir)?;
            }
            primary.put_in_place()
        })();
        // Keep the journal if recovery fails so the next restart or attempt can retry.
        let recovered = recover_bindings(&dir);
        if let Err(err) = result {
            // Only a bridge of an earlier release still reads this file: the former setup has its own.
            let ca_file = dir.join("primary-ca.pem");
            let _ = match former_ca {
                Some(Some(former)) => write_private(&ca_file, &String::from_utf8_lossy(&former)),
                Some(None) => std::fs::remove_file(&ca_file),
                None => Ok(()),
            };
            recovered?;
            return Err(err);
        }
        // The new primary is active. A failed cleanup can be retried under the same lock.
        Ok(guard)
    }
}

fn check_not_directory(metadata: std::io::Result<std::fs::Metadata>, name: &str) -> std::io::Result<()> {
    match metadata {
        Ok(found) if found.is_dir() => Err(std::io::Error::other(format!("{name} is a folder"))),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Writes the CA of an earlier release's setup into its `primary.json`, which changes nothing that the
/// setup says and lets `primary-ca.pem` go to another one.
fn keep_ca_with_setup(dir: &Path, ca: Option<&[u8]>) -> std::io::Result<()> {
    // A setup that nobody can read has no CA to keep.
    let Ok(Some(mut setup)) = read_setup(dir) else { return Ok(()) };
    if setup.get("ca_pem").is_some() {
        return Ok(());
    }
    let Some(fields) = setup.as_object_mut() else { return Ok(()) };
    fields.insert("ca_pem".into(), json!(ca.map(String::from_utf8_lossy)));
    write_private(&dir.join("primary.json"), &setup.to_string())
}

const FORMER_BINDINGS: &str = "bindings.json.former";
const FORMER_PRIMARY: &str = "bindings.json.former-primary";

/// Save which primary owns the archived bindings before moving them out of sight.
fn set_aside(dir: &Path) -> std::io::Result<()> {
    let bindings = path(dir);
    match bindings.symlink_metadata() {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    }
    let former = std::fs::read_to_string(dir.join("primary.json"))?;
    if former.len() > MAX_BINDINGS {
        return Err(std::io::Error::other("former primary file too large"));
    }
    write_private(&dir.join(FORMER_PRIMARY), &former)?;
    std::fs::rename(bindings, dir.join(FORMER_BINDINGS))
}

/// Readers only need a lock when a writer left a journal.
fn recover_interrupted_pairing(dir: &Path) -> std::io::Result<()> {
    match dir.join(FORMER_PRIMARY).symlink_metadata() {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    let _guard = crate::kakao::file_lock_in(dir, "bindings.lock")?;
    recover_bindings(dir)
}

/// Recover under bindings.lock. Once the primary changed, the archived keys must never be restored.
fn recover_bindings(dir: &Path) -> std::io::Result<()> {
    let marker = dir.join(FORMER_PRIMARY);
    let former = match crate::hooks::read_regular(&marker, MAX_BINDINGS, false) {
        Ok(former) => former,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    let aside = dir.join(FORMER_BINDINGS);
    let bindings = path(dir);
    match bindings.symlink_metadata() {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound
            && read_if_there(&dir.join("primary.json"))?.as_ref() == Some(&former) => {
            crate::kakao::already_removed(std::fs::rename(&aside, bindings))?;
        }
        Ok(_) => crate::kakao::already_removed(std::fs::remove_file(&aside))?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            crate::kakao::already_removed(std::fs::remove_file(&aside))?;
        }
        Err(err) => return Err(err),
    }
    std::fs::remove_file(marker)
}

/// The node's service key: `RAGON_API_KEY`, else `~/.config/dreamference/service-key`.
pub fn service_key(home: &Path) -> Option<String> {
    if let Ok(key) = std::env::var("RAGON_API_KEY") {
        let key = key.trim().to_string();
        if !key.is_empty() {
            return Some(key);
        }
    }
    let raw = std::fs::read_to_string(home.join(".config/dreamference/service-key")).ok()?;
    let key = raw.trim().to_string();
    (!key.is_empty()).then_some(key)
}

/// The node's service key for an explicitly supervised sidecar: checks `RAGON_API_KEY`, then the
/// explicit `node_roots` (`<node_dir>/secrets/service-key`, `<node_dir>/service-key`) and the
/// sidecar's own private `dir`, before falling back to `home/.config/dreamference/service-key`.
/// Never inspects `dir.parent()` or `home.parent()`.
pub fn supervised_service_key(dir: &Path, node_roots: &[PathBuf], home: &Path) -> Option<String> {
    if let Ok(key) = std::env::var("RAGON_API_KEY") {
        let key = key.trim().to_string();
        if !key.is_empty() {
            return Some(key);
        }
    }
    let mut candidates = Vec::new();
    for root in node_roots {
        candidates.push(root.join("secrets/service-key"));
        candidates.push(root.join("service-key"));
    }
    candidates.push(dir.join("secrets/service-key"));
    candidates.push(dir.join("service-key"));
    candidates.push(home.join(".config/dreamference/service-key"));
    for path in candidates {
        if let Ok(raw) = std::fs::read_to_string(path) {
            let key = raw.trim().to_string();
            if !key.is_empty() {
                return Some(key);
            }
        }
    }
    None
}

impl Primary {
    /// Reads `primary.json` and the service key; `None` while the machine was never paired from.
    pub fn load(dir: &Path, home: &Path) -> Option<Primary> {
        Self::load_with_key(dir, service_key(home).unwrap_or_default())
    }

    /// Reads `primary.json` and the service key for an explicitly supervised bridge sidecar.
    pub fn load_supervised(dir: &Path, node_roots: &[PathBuf], home: &Path) -> Option<Primary> {
        Self::load_with_key(dir, supervised_service_key(dir, node_roots, home).unwrap_or_default())
    }

    fn load_with_key(dir: &Path, service_key: String) -> Option<Primary> {
        if set_up_elsewhere(dir) {
            return None;
        }
        let (setup, ca_pem) = setup_with_ca(|| read_setup(dir), || read_if_there(&dir.join("primary-ca.pem"))).ok()??;
        let BridgePrimary { gate, node, node_id } = BridgePrimary::of(&setup).ok()?;
        Some(Primary { gate, node, service_key, ca_pem, node_id })
    }

    /// The Kakao request path bounds every input before constructing a primary client.
    fn for_kakao(dir: &Path, home: &Path) -> Option<Primary> {
        if set_up_elsewhere(dir) {
            return None;
        }
        let setup = || {
            let bytes = crate::hooks::read_file(&dir.join("primary.json"), MAX_REDEEM_REPLY, false);
            bytes.map(|bytes| serde_json::from_slice(&bytes).map_err(Into::into)).transpose()
        };
        let (config, ca_pem) = setup_with_ca(setup, || match crate::hooks::read_regular(&dir.join("primary-ca.pem"), 256 * 1024, false) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }).ok()??;
        let key = std::env::var("RAGON_API_KEY").ok().or_else(|| {
            let bytes = crate::hooks::read_file(&home.join(".config/dreamference/service-key"), 4096, false)?;
            String::from_utf8(bytes).ok()
        })?;
        let key = key.trim();
        if key.is_empty() || key.len() > 4096 { return None; }
        Some(Primary {
            gate: config.get("gate")?.as_str()?.trim_end_matches('/').into(),
            node: config.get("node").and_then(Value::as_str).unwrap_or("this node").into(),
            service_key: key.into(),
            ca_pem,
            node_id: config.get("node_id").and_then(Value::as_str).map(str::to_string),
        })
    }

    fn client(&self) -> Result<reqwest::Client, Refused> { self.client_for(false) }

    fn client_for(&self, kakao: bool) -> Result<reqwest::Client, Refused> {
        let mut builder = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(10));
        if kakao {
            builder = builder.redirect(reqwest::redirect::Policy::none());
        }
        if let Some(pem) = &self.ca_pem {
            // The service key goes to this one primary: a former one has the cluster's certificate too.
            let gate = reqwest::Url::parse(&self.gate).map_err(|_| Refused::Unreachable)?;
            let (host, port) = (gate.host_str().unwrap_or_default(), gate.port_or_known_default().unwrap_or_default());
            let trust = ragon_web_server::accounts_forward::trust(pem, self.node_id.as_deref(), host, port, true);
            builder = builder.use_preconfigured_tls(trust.config().map_err(|_| Refused::Unreachable)?);
        }
        builder.build().map_err(|_| Refused::Unreachable)
    }

    /// Redeems a pairing code for the chat identity: the primary binds it to the code's user and
    /// answers the user's name and the binding's key (shown once).
    ///
    /// # Errors
    /// [`Refused::Invalid`] for a code the primary refuses, [`Refused::Unreachable`] otherwise.
    pub async fn redeem(&self, code: &str, kind: &str, identity: &str) -> Result<Redeemed, Refused> {
        if self.service_key.is_empty() {
            return Err(Refused::Unreachable);
        }
        let body = json!({ "code": code, "chat_kind": kind, "chat_identity": identity });
        let response = self
            .client_for(kind == crate::kakao::ADAPTER)?
            .post(format!("{}/ragon/v1/bindings/redeem", self.gate))
            .bearer_auth(&self.service_key)
            .json(&body)
            .send()
            .await
            .map_err(|_| Refused::Unreachable)?;
        let status = response.status();
        let Ok(Some(bytes)) = read_up_to(response, MAX_REDEEM_REPLY as u64).await else { return Err(Refused::Unreachable) };
        let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if status.is_success() {
            let field = |name: &str| value.get(name).and_then(Value::as_str).map(str::to_string);
            return match (field("username"), field("key")) {
                (Some(username), Some(key)) if !matches!(kind, "wecom" | "wechat" | crate::kakao::ADAPTER) || (!username.trim().is_empty() && !key.trim().is_empty()) => Ok(Redeemed { username, key }),
                _ => Err(Refused::Unreachable),
            };
        }
        // Only the gate's `invalid_code` is a wrong code: a refused service key (401, 403) or any
        // other answer says nothing about the code the person typed (#2415).
        let wrong_code = status == reqwest::StatusCode::BAD_REQUEST
            && value.pointer("/error/code").and_then(Value::as_str) == Some("invalid_code");
        if wrong_code { Err(Refused::Invalid) } else { Err(Refused::Unreachable) }
    }
}

/// The home a chat folder (`<home>/.ragon/chat`) sits in.
pub fn home_of(dir: &Path) -> PathBuf {
    dir.parent().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default()
}

/// Whether a whole message is shaped like a pairing code (six letters and digits).
pub fn looks_like_code(text: &str) -> bool {
    let text = text.trim();
    text.len() == 6 && text.chars().all(|c| "ABCDEFGHJKMNPQRSTUVWXYZ23456789".contains(c))
}

/// The node name `primary.json` holds, for `/whoami`.
pub fn node_name(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("primary.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("node").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| "this node".to_string())
}

/// The account commands chat refuses: they are answered at a computer, where the password is
/// typed (§14.1). `/whoami` and `/sessions` are the only ones chat answers.
pub const REFUSED_COMMANDS: [&str; 9] = ["/login", "/logout", "/users", "/password", "/keys", "/user", "/account", "/signin", "/signout"];

/// The refusal line.
pub const REFUSAL: &str = "Account commands are not available in chat: run them at a computer where you are signed in. /whoami and /sessions work here.";

/// How long the bridge waits to hear whether a binding stands: a chat's messages wait behind it.
const STANDS_TIMEOUT: Duration = Duration::from_secs(3);

/// How many bindings `/sessions` asks for at once: the most the gate gives in one page.
const SESSIONS_PAGE: usize = 1000;

/// How long all the pages of `/sessions` may take together: as long as any one request.
const SESSIONS_TIMEOUT: Duration = Duration::from_secs(10);

impl Primary {
    /// The chat bindings of the user whose binding key is `key`: `(id, kind, identity)`.
    ///
    /// A user may bind any number of chats (AUTH §14.1), so the list is asked for in pages, each
    /// read up to [`REPLY_LIMIT`]. A gate from before the pages answers with the whole list at once.
    pub async fn sessions(&self, key: &str) -> Result<Vec<(String, String, String)>, Refused> {
        tokio::time::timeout(SESSIONS_TIMEOUT, self.session_pages(key)).await.map_err(|_| Refused::Unreachable)?
    }

    async fn session_pages(&self, key: &str) -> Result<Vec<(String, String, String)>, Refused> {
        let client = self.client()?;
        let text = |item: &Value, name: &str| item.get(name).map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string)).unwrap_or_default();
        let mut listed = Vec::new();
        let mut asked = vec![("limit", SESSIONS_PAGE.to_string())];
        loop {
            let response = client.get(format!("{}/ragon/v1/bindings", self.gate)).query(&asked).bearer_auth(key).send().await.map_err(|_| Refused::Unreachable)?;
            if !response.status().is_success() {
                return Err(Refused::Unreachable);
            }
            let Ok(Some(bytes)) = read_up_to(response, REPLY_LIMIT).await else { return Err(Refused::Unreachable) };
            let value: Value = serde_json::from_slice(&bytes).map_err(|_| Refused::Unreachable)?;
            let items = value.get("bindings").and_then(Value::as_array).ok_or(Refused::Unreachable)?;
            listed.extend(items.iter().map(|b| (text(b, "id"), text(b, "chat_kind"), text(b, "chat_identity"))));
            let Some(next) = value.get("next") else { return Ok(listed) };
            let next = next.as_str().ok_or(Refused::Unreachable)?;
            // A page that leads nowhere: part of the list is never shown as the whole.
            if items.is_empty() || asked.get(1).is_some_and(|(_, after)| after == next) {
                return Err(Refused::Unreachable);
            }
            asked.truncate(1);
            asked.push(("after", next.to_string()));
        }
    }

    /// Whether the binding of `key` still stands: `false` once it was revoked (on the Account page,
    /// by `/sessions revoke` in another chat, or with its user), `None` when the primary did not say.
    pub async fn stands(&self, key: &str) -> Option<bool> { self.stands_for(false, key).await }

    async fn stands_for(&self, kakao: bool, key: &str) -> Option<bool> {
        let asked = self.client_for(kakao).ok()?.get(format!("{}/ragon/v1/bindings", self.gate)).bearer_auth(key).send();
        match tokio::time::timeout(STANDS_TIMEOUT, asked).await.ok()?.ok()?.status().as_u16() {
            200 => Some(true),
            401 | 403 => Some(false),
            _ => None,
        }
    }

    /// Revokes one of the user's bindings (and its key).
    pub async fn revoke(&self, key: &str, id: &str) -> Result<(), Refused> {
        let response = self.client()?.delete(format!("{}/ragon/v1/bindings/{id}", self.gate)).bearer_auth(key).send().await.map_err(|_| Refused::Unreachable)?;
        if response.status().is_success() { Ok(()) } else { Err(Refused::Invalid) }
    }
}

/// Drops the binding of `identity` when the primary says it was revoked (on the Account page, say),
/// so that `/pair` can pair the account again. `true` when it was dropped: a primary that does not
/// say drops nothing.
pub async fn forget_revoked(dir: &Path, home: &Path, kind: &str, identity: &str) -> bool {
    let Some(binding) = Bindings::load(dir).get(kind, identity).cloned() else { return false };
    let kakao = kind == crate::kakao::ADAPTER;
    let Some(primary) = (if kakao { Primary::for_kakao(dir, home) } else { Primary::load(dir, home) }) else { return false };
    if primary.stands_for(kakao, &binding.key).await != Some(false) {
        return false;
    }
    // Another chat may have paired while the primary was asked: only the revoked key goes.
    Bindings::replace_if(dir, kind, identity, &binding.key, None).unwrap_or(false)
}

/// The code of a `/pair <code>` message.
pub(crate) fn pair_code(text: &str) -> Option<&str> {
    let rest = text.trim().strip_prefix("/pair")?;
    let code = rest.trim_start();
    (code.len() < rest.len() && looks_like_code(code)).then_some(code)
}

/// Binds `identity` to the user the code belongs to, through the primary, and saves the binding.
/// The one call the adapters make when a message carries a code.
///
/// # Errors
/// [`Refused`], or `Unreachable` when the binding could not be saved.
pub async fn pair(dir: &Path, home: &Path, kind: &str, code: &str, identity: &str, chat: &str) -> Result<(Redeemed, String), Refused> {
    if kind == crate::kakao::ADAPTER {
        let setup = crate::kakao::KakaoConfig::load(dir).ok_or(Refused::Unreachable)?;
        return pair_kakao(dir, home, code, identity, &setup).await;
    }
    let primary = Primary::load(dir, home).ok_or(Refused::Unreachable)?;
    redeem_and_store(dir, &primary, kind, code, identity, chat).await
}

/// [`pair`] for an explicitly supervised bridge sidecar, resolving the machine service key from
/// `node_roots` (`<node_dir>/secrets/service-key`) before `home/.config/dreamference/service-key`.
///
/// # Errors
/// [`Refused`], or `Unreachable` when the binding could not be saved.
pub async fn pair_supervised(
    dir: &Path,
    node_roots: &[PathBuf],
    home: &Path,
    kind: &str,
    code: &str,
    identity: &str,
    chat: &str,
) -> Result<(Redeemed, String), Refused> {
    let primary = Primary::load_supervised(dir, node_roots, home).ok_or(Refused::Unreachable)?;
    redeem_and_store(dir, &primary, kind, code, identity, chat).await
}

/// The messengers whose pairing is refused rather than saved in a doubtful place.
fn is_strict(kind: &str) -> bool {
    matches!(kind, "wecom" | "wechat" | crate::kakao::ADAPTER)
}

/// A strict pairing's key is not written through a chat folder that is itself a link. A link further up
/// (macOS's `/var`, a home on another drive) is an ordinary home.
fn refuse_linked_folder(dir: &Path) -> Result<(), Refused> {
    if dir.symlink_metadata().is_ok_and(|data| data.file_type().is_symlink()) { Err(Refused::Unreachable) } else { Ok(()) }
}

async fn redeem_and_store(
    dir: &Path,
    primary: &Primary,
    kind: &str,
    code: &str,
    identity: &str,
    chat: &str,
) -> Result<(Redeemed, String), Refused> {
    if is_strict(kind) { refuse_linked_folder(dir)?; }
    let snapshot = match kind {
        "wecom" => Some(PairingSetup::Wecom(crate::store::WecomConfig::load(dir).ok_or(Refused::Unreachable)?)),
        "wechat" => Some(PairingSetup::Wechat(crate::store::WechatConfig::load_unchecked(dir).ok_or(Refused::Unreachable)?)),
        _ => None,
    };
    let redeemed = primary.redeem(code, kind, identity).await?;
    let _lock = if let Some(expected) = snapshot {
        let lock = crate::store::messenger_lock(dir).map_err(|_| Refused::Unreachable)?;
        if !expected.is_current(dir) {
            return Err(Refused::Unreachable);
        }
        Some(lock)
    } else {
        None
    };
    persist(dir, &primary, kind, identity, chat, redeemed)
}

enum PairingSetup {
    Wecom(crate::store::WecomConfig),
    Wechat(crate::store::WechatConfig),
}

impl PairingSetup {
    fn is_current(&self, dir: &Path) -> bool {
        match self {
            Self::Wecom(expected) => crate::store::WecomConfig::load(dir).as_ref() == Some(expected),
            Self::Wechat(expected) => crate::store::WechatConfig::load_unchecked(dir).as_ref() == Some(expected),
        }
    }
}

pub(crate) async fn pair_kakao(dir: &Path, home: &Path, code: &str, user: &str, setup: &crate::kakao::KakaoConfig) -> Result<(Redeemed, String), Refused> {
    let current_setup = || {
        let current = crate::kakao::KakaoConfig::load(dir).ok_or(Refused::Unreachable)?;
        if current.bot_id == setup.bot_id && current.setup_id == setup.setup_id && current.consented == setup.consented
            && current.pairing_revision == setup.pairing_revision { Ok(()) } else { Err(Refused::Unreachable) }
    };
    refuse_linked_folder(dir)?;
    current_setup()?;
    let primary = Primary::for_kakao(dir, home).ok_or(Refused::Unreachable)?;
    let redeemed = primary.redeem(code, crate::kakao::ADAPTER, user).await?;
    let _guard = crate::kakao::setup_lock(dir).map_err(|_| Refused::Unreachable)?;
    current_setup()?;
    persist(dir, &primary, crate::kakao::ADAPTER, user, &crate::kakao::chat_key(user), redeemed)
}

fn persist(dir: &Path, primary: &Primary, kind: &str, identity: &str, chat: &str, redeemed: Redeemed) -> Result<(Redeemed, String), Refused> {
    let strict = is_strict(kind);
    if strict { refuse_linked_folder(dir)?; }
    let mut bindings = if strict {
        Bindings::try_load(dir).map_err(|_| Refused::Unreachable)?
    } else {
        Bindings::load(dir)
    };
    bindings.bind(kind, identity, Binding { username: redeemed.username.clone(), key: redeemed.key.clone(), chat: chat.to_string() });
    bindings.save_checked(dir, strict).map_err(|_| Refused::Unreachable)?;
    let line = whoami(&redeemed.username, &primary.node);
    Ok((redeemed, line))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two `ragon pair` at once write the address and the authority of two primaries: whatever the
    /// order, the bridge takes both from one of them. Here the other's authority lands last.
    #[test]
    fn a_primary_is_never_read_with_the_authority_of_another_pairing() {
        let home = tempfile::tempdir().unwrap();
        let (dir, keys) = (home.path().join("chat"), home.path().join(".config/dreamference"));
        std::fs::create_dir_all(&keys).unwrap();
        std::fs::write(keys.join("service-key"), "key").unwrap();
        let authority = |pem| Some(Authority { pem, node_id: None });
        write_primary(&dir, "https://a.test:8000", "a", authority(b"authority a")).unwrap();
        write_primary(&dir, "https://b.test:8000", "b", authority(b"authority b")).unwrap();
        std::fs::write(dir.join("primary-ca.pem"), "authority a").unwrap();
        for primary in [Primary::load(&dir, home.path()), Primary::for_kakao(&dir, home.path())] {
            let primary = primary.unwrap();
            assert_eq!((primary.gate.as_str(), primary.ca_pem.as_deref()), ("https://b.test:8000", Some(&b"authority b"[..])));
        }
    }

    /// A pairing that cannot write the new authority leaves the former setup whole, its bindings too.
    #[test]
    fn a_pairing_cut_short_leaves_the_former_primary_whole() {
        let home = tempfile::tempdir().unwrap();
        let (dir, ca) = (home.path().join("chat"), home.path().join("chat/primary-ca.pem"));
        write_primary(&dir, "https://a.test:8000", "a", Some(Authority { pem: b"authority a", node_id: Some("a") })).unwrap();
        std::fs::write(dir.join("bindings.json"), "{}").unwrap();
        // A folder in the place of the file: no platform and no account can replace it.
        std::fs::remove_file(&ca).unwrap();
        std::fs::create_dir_all(ca.join("full")).unwrap();
        write_primary(&dir, "https://b.test:8000", "b", Some(Authority { pem: b"authority b", node_id: Some("b") })).unwrap_err();
        let primary = Primary::load(&dir, home.path()).unwrap();
        assert_eq!(
            (primary.gate.as_str(), primary.node_id.as_deref(), primary.ca_pem.as_deref()),
            ("https://a.test:8000", Some("a"), Some(&b"authority a"[..]))
        );
        assert!(dir.join("bindings.json").exists());
    }

    fn authority(name: &'static str) -> Option<Authority<'static>> {
        Some(Authority { pem: name.as_bytes(), node_id: Some(name) })
    }

    /// A chat folder set up by a release that kept the authority only in `primary-ca.pem`.
    fn set_up_by_an_earlier_release(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("primary-ca.pem"), "a").unwrap();
        std::fs::write(dir.join("primary.json"), json!({ "gate": "https://a.test:8000", "node": "a", "node_id": "a" }).to_string()).unwrap();
    }

    fn address_and_authority(dir: &Path, home: &Path) -> (String, Option<Vec<u8>>) {
        let primary = Primary::load(dir, home).unwrap();
        (primary.gate, primary.ca_pem)
    }

    /// A new pairing that fails after the authority was replaced leaves a setup of an earlier release
    /// with its own authority.
    #[test]
    fn a_failed_pairing_leaves_an_earlier_releases_setup_its_authority() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("chat");
        set_up_by_an_earlier_release(&dir);
        // A folder in the place of the bindings: no platform and no account can remove it as a file.
        std::fs::create_dir_all(dir.join("bindings.json/full")).unwrap();
        write_primary(&dir, "https://b.test:8000", "b", authority("b")).unwrap_err();
        assert_eq!(address_and_authority(&dir, home.path()), ("https://a.test:8000".into(), Some(b"a".to_vec())));
    }

    /// The bridge reads while `ragon pair` replaces a setup of an earlier release: address and authority
    /// are of one pairing each time. (On Windows a file that is being read may refuse to be replaced.)
    #[cfg(unix)]
    #[test]
    fn a_bridge_reading_during_a_pairing_sees_one_setup_whole() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let home = tempfile::tempdir().unwrap();
        let (chat, done) = (home.path().to_path_buf(), AtomicBool::new(false));
        for round in 0..40 {
            let dir = chat.join(format!("chat-{round}"));
            set_up_by_an_earlier_release(&dir);
            done.store(false, Ordering::SeqCst);
            let seen = std::thread::scope(|scope| {
                let reader = scope.spawn(|| {
                    let mut seen = Vec::new();
                    while !done.load(Ordering::SeqCst) {
                        let now = address_and_authority(&dir, home.path());
                        if seen.last() != Some(&now) { seen.push(now); }
                    }
                    seen
                });
                let written = write_primary(&dir, "https://b.test:8000", "b", authority("b"));
                done.store(true, Ordering::SeqCst);
                written.unwrap();
                reader.join().unwrap()
            });
            for (gate, ca) in seen {
                let own = if gate == "https://a.test:8000" { b"a" } else { b"b" };
                assert_eq!(ca.as_deref(), Some(&own[..]), "{gate} with the other's authority");
            }
        }
    }

    /// The last step of a pairing fails: the former bindings and the former authority are still there.
    #[test]
    fn a_pairing_that_fails_at_its_last_step_keeps_the_bindings() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("chat");
        std::fs::create_dir_all(dir.join("primary.json/full")).unwrap(); // No file can take its place.
        std::fs::write(dir.join("primary-ca.pem"), "a").unwrap();
        std::fs::write(dir.join("bindings.json"), "{}").unwrap();
        write_primary(&dir, "https://b.test:8000", "b", authority("b")).unwrap_err();
        assert_eq!(std::fs::read_to_string(dir.join("bindings.json")).unwrap(), "{}");
        assert_eq!(std::fs::read_to_string(dir.join("primary-ca.pem")).unwrap(), "a");
        let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.retain(|name| !name.ends_with(".lock"));
        left.sort();
        assert_eq!(left, ["bindings.json", "primary-ca.pem", "primary.json"]);
    }

    #[test]
    fn a_staged_pairing_that_cannot_publish_its_primary_restores_the_bindings() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("chat");
        set_up_by_an_earlier_release(&dir);
        let mut bindings = Bindings::default();
        bindings.bind("matrix", "room", bound("a"));
        bindings.save(&dir).unwrap();
        let mut staged = PrimaryWrite::prepare(&dir, "https://b.test", "b", authority("b")).unwrap();
        // Fail the final rename after the former bindings have been set aside.
        let blocked = dir.join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        staged.primary.target = blocked;
        staged.commit().unwrap_err();
        assert_eq!(Bindings::load(&dir).get("matrix", "room"), Some(&bound("a")));
        assert_eq!(address_and_authority(&dir, home.path()), ("https://a.test:8000".into(), Some(b"a".to_vec())));
        assert!(!dir.join(FORMER_BINDINGS).exists());
        assert!(!dir.join(FORMER_PRIMARY).exists());
    }

    #[test]
    fn interrupted_primary_replacement_recovers_only_the_active_primarys_bindings() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("chat");
        let primary = dir.join("primary.json");
        for (changed, read_first) in [(false, true), (true, true), (false, false), (true, false)] {
            write_primary(&dir, "https://a.test", "a", authority("a")).unwrap();
            let mut bindings = Bindings::default();
            bindings.bind("matrix", "room", bound("a"));
            bindings.save(&dir).unwrap();
            // The writer exits just after archiving the bindings, or just after installing the primary.
            set_aside(&dir).unwrap();
            let gate = if changed { "https://b.test" } else { "https://a.test" };
            let name = if changed { "b" } else { "a" };
            if changed {
                std::fs::write(&primary, r#"{"gate":"https://b.test","node":"b","node_id":"b","ca_pem":"b"}"#).unwrap();
            }
            let expected = (!changed).then(|| bound("a"));
            if read_first {
                assert_eq!(Bindings::load(&dir).get("matrix", "room"), expected.as_ref());
            }
            write_primary(&dir, gate, name, authority(name)).unwrap();
            assert_eq!(Bindings::load(&dir).get("matrix", "room"), expected.as_ref());
            assert!(!dir.join(FORMER_BINDINGS).exists());
            assert!(!dir.join(FORMER_PRIMARY).exists());
        }
    }

    /// A primary without an authority of its own is not read with the one a former pairing left.
    #[test]
    fn a_primary_without_an_authority_does_not_take_a_former_one() {
        let home = tempfile::tempdir().unwrap();
        let (dir, keys) = (home.path().join("chat"), home.path().join(".config/dreamference"));
        std::fs::create_dir_all(&keys).unwrap();
        std::fs::write(keys.join("service-key"), "key").unwrap();
        for none in [None, Some(Authority { pem: b"", node_id: None })] {
            write_primary(&dir, "https://a.test:8000", "a", authority("a")).unwrap();
            write_primary(&dir, "http://b.test:8000", "b", none).unwrap();
            std::fs::write(dir.join("primary-ca.pem"), "a").unwrap();
            for primary in [Primary::load(&dir, home.path()), Primary::for_kakao(&dir, home.path())] {
                let primary = primary.unwrap();
                assert_eq!((primary.gate.as_str(), primary.ca_pem), ("http://b.test:8000", None));
            }
        }
    }

    #[test]
    fn write_private_replaces_the_file_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("discord.json");
        write_private(&path, "the old token").unwrap();
        let before = dir.path().join("before.json");
        std::fs::hard_link(&path, &before).unwrap();
        write_private(&path, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(&before).unwrap(), "the old token", "the old file was written into");
    }

    #[test]
    fn every_adapter_that_redeems_a_code_can_be_paired() {
        // The WeChat poller redeems `chat_kind: "wechat"` on an accounts node (wechat_ilink.rs), the
        // others likewise; `ragon pair <kind>` and the primary accept only what KINDS lists.
        for kind in ["telegram", "discord", "matrix", "kakao", "wechat"] {
            assert!(KINDS.contains(&kind), "{kind}");
        }
    }

    /// A name no other call in this process gets. The clock alone is not enough: macOS reads it in whole
    /// microseconds, so two parallel tests could be handed one folder.
    fn scratch_name() -> String {
        static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let clock = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        format!("ragon-bindings-{}-{clock}-{call}", std::process::id())
    }

    fn dir() -> PathBuf {
        let dir = std::env::temp_dir().join(scratch_name());
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn parallel_tests_never_share_a_scratch_folder() {
        const THREADS: usize = 16;
        const CALLS: usize = 20_000;
        let start = std::sync::Barrier::new(THREADS);
        let names: Vec<String> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..THREADS)
                .map(|_| scope.spawn(|| {
                    start.wait();
                    (0..CALLS).map(|_| scratch_name()).collect::<Vec<_>>()
                }))
                .collect();
            workers.into_iter().flat_map(|worker| worker.join().unwrap()).collect()
        });
        let distinct: std::collections::HashSet<&String> = names.iter().collect();
        assert_eq!(distinct.len(), THREADS * CALLS);

        // `dir` itself: `create_dir` refuses a folder that is already there.
        let dirs: Vec<PathBuf> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..THREADS).map(|_| scope.spawn(dir)).collect();
            workers.into_iter().map(|worker| worker.join().unwrap()).collect()
        });
        assert_eq!(dirs.iter().collect::<std::collections::HashSet<_>>().len(), THREADS);
        for dir in dirs {
            std::fs::remove_dir(dir).unwrap();
        }
    }

    #[test]
    fn a_binding_round_trips_and_one_identity_has_one_user() {
        let dir = dir();
        let mut bindings = Bindings::default();
        bindings.bind("telegram", "42", Binding { username: "ada".into(), key: "sk-ragon-1".into(), chat: "telegram:42".into() });
        bindings.bind("telegram", "42", Binding { username: "bob".into(), key: "sk-ragon-2".into(), chat: "telegram:42".into() });
        bindings.save(&dir).unwrap();
        let loaded = Bindings::load(&dir);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.get("telegram", "42").unwrap().username, "bob");
        assert_eq!(loaded.for_chat("telegram:42").unwrap().key, "sk-ragon-2");
        #[cfg(unix)]
        assert_eq!(std::fs::metadata(path(&dir)).unwrap().permissions().mode_bits(), 0o600);
    }

    #[cfg(unix)]
    trait Bits {
        fn mode_bits(&self) -> u32;
    }
    #[cfg(unix)]
    impl Bits for std::fs::Permissions {
        fn mode_bits(&self) -> u32 {
            std::os::unix::fs::PermissionsExt::mode(self) & 0o777
        }
    }

    #[test]
    fn the_upgrade_drops_old_pairings_once() {
        let dir = dir();
        std::fs::write(dir.join("telegram.json"), r#"{"token":"t","users":[1,2]}"#).unwrap();
        std::fs::write(dir.join("discord.json"), r#"{"token":"d","users":{"9":"c"}}"#).unwrap();
        assert!(drop_old_pairings(&dir));
        let telegram: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("telegram.json")).unwrap()).unwrap();
        assert_eq!(telegram["users"], json!([]));
        assert_eq!(telegram["token"], "t");
        let discord: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("discord.json")).unwrap()).unwrap();
        assert_eq!(discord["users"], json!({}));
        assert!(!drop_old_pairings(&dir), "the second start drops nothing");
    }

    #[test]
    fn an_unbound_chat_is_told_once_a_day() {
        let dir = dir();
        assert!(hint_due(&dir, "telegram:1", 1_000));
        assert!(!hint_due(&dir, "telegram:1", 1_000 + 60));
        assert!(hint_due(&dir, "telegram:2", 1_060));
        assert!(hint_due(&dir, "telegram:1", 1_000 + HINT_EVERY_SECS));
    }

    #[test]
    fn the_instruction_names_the_command_and_the_confirmation_the_account() {
        assert!(instruction("matrix").contains("ragon pair matrix"));
        assert_eq!(whoami("ada", "dgx-1"), "Paired to ada on dgx-1");
    }

    #[tokio::test]
    async fn service_key_ignores_unrelated_parent_files_and_scopes_node_secrets_to_supervised_calls() {
        let scratch = dir();
        let users_root = scratch.join("users");
        let home = users_root.join("ada");
        let chat_dir = home.join(".ragon/chat");
        let program_data = scratch.join("ProgramData");
        let node_dir = program_data.join("Ragon");
        let bridge_dir = node_dir.join("bridge-telegram");
        std::fs::create_dir_all(&chat_dir).unwrap();
        std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
        std::fs::create_dir_all(&bridge_dir).unwrap();

        // Decoy keys in parent and sibling folders must never override `~/.config/dreamference/service-key`.
        std::fs::create_dir_all(users_root.join("secrets")).unwrap();
        std::fs::write(users_root.join("service-key"), "sk-wrong-users-parent\n").unwrap();
        std::fs::write(users_root.join("secrets/service-key"), "sk-wrong-users-secret\n").unwrap();
        std::fs::write(home.join("service-key"), "sk-wrong-home-root\n").unwrap();
        std::fs::create_dir_all(home.join("secrets")).unwrap();
        std::fs::write(home.join("secrets/service-key"), "sk-wrong-home-secrets\n").unwrap();
        std::fs::write(home.join(".ragon/service-key"), "sk-wrong-ragon-parent\n").unwrap();
        std::fs::write(program_data.join("service-key"), "sk-wrong-pd-parent\n").unwrap();
        std::fs::write(home.join(".config/dreamference/service-key"), "sk-user-valid\n").unwrap();

        assert_eq!(service_key(&home).as_deref(), Some("sk-user-valid"));
        write_primary(&chat_dir, "http://127.0.0.1:9", "node-a", None).unwrap();
        assert_eq!(Primary::load(&chat_dir, &home).unwrap().service_key, "sk-user-valid");

        // Machine secret in `ProgramData\Ragon\secrets\service-key` is used only by supervised calls,
        // while ordinary `service_key` and `Primary::load` keep the user's configured precedence.
        std::fs::create_dir_all(node_dir.join("secrets")).unwrap();
        std::fs::write(node_dir.join("secrets/service-key"), "sk-node-machine\n").unwrap();
        assert_eq!(service_key(&home).as_deref(), Some("sk-user-valid"));
        assert_eq!(Primary::load(&chat_dir, &home).unwrap().service_key, "sk-user-valid");

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gate = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let seen_auth = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let auth_for_srv = seen_auth.clone();
        let srv = tokio::spawn(async move {
            let app = axum::Router::new().route(
                "/ragon/v1/bindings/redeem",
                axum::routing::post(move |headers: axum::http::HeaderMap| {
                    let seen = auth_for_srv.clone();
                    async move {
                        let auth = headers
                            .get(axum::http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_string();
                        seen.lock().unwrap().push(auth);
                        axum::Json(json!({ "username": "ada", "key": "sk-bound-tg" }))
                    }
                }),
            );
            let _ = axum::serve(listener, app).await;
        });

        write_primary(&bridge_dir, &gate, "win-node", None).unwrap();
        let (redeemed, line) = pair_supervised(
            &bridge_dir,
            std::slice::from_ref(&node_dir),
            &home,
            "telegram",
            "BCD234",
            "777",
            "telegram:777",
        )
        .await
        .unwrap();
        assert_eq!(redeemed.username, "ada");
        assert_eq!(line, "Paired to ada on win-node");
        assert_eq!(*seen_auth.lock().unwrap(), vec!["Bearer sk-node-machine".to_string()]);
        assert_eq!(Bindings::load(&bridge_dir).for_chat("telegram:777").unwrap().key, "sk-bound-tg");

        srv.abort();
        let _ = std::fs::remove_dir_all(&scratch);
    }

    fn bound(chat: &str) -> Binding {
        Binding { username: "ada".into(), key: "sk-ragon-1".into(), chat: chat.into() }
    }

    #[test]
    fn remove_kind_drops_only_that_kinds_identities_and_counts_them() {
        let mut bindings = Bindings::default();
        bindings.bind("kakao", "a", bound("kakao:a"));
        bindings.bind("kakao", "b", bound("kakao:b"));
        bindings.bind("telegram", "1", bound("telegram:1"));
        assert_eq!(bindings.remove_kind("kakao"), 2);
        assert_eq!(bindings.len(), 1);
        assert!(bindings.get("telegram", "1").is_some());
        assert_eq!(bindings.remove_kind("kakao"), 0);
        // The prefix includes the colon: a kind that merely starts with the same letters stays.
        bindings.bind("telegram2", "9", bound("telegram2:9"));
        assert_eq!(bindings.remove_kind("telegram"), 1);
        assert!(bindings.get("telegram2", "9").is_some());
    }

    #[test]
    fn drop_kind_rewrites_the_file_without_that_kind_and_keeps_the_others() {
        let dir = dir();
        let mut bindings = Bindings::default();
        bindings.bind("kakao", "a", bound("kakao:a"));
        bindings.bind("telegram", "1", bound("telegram:1"));
        bindings.save(&dir).unwrap();
        drop_kind(&dir, "kakao").unwrap();
        let loaded = Bindings::load(&dir);
        assert!(loaded.get("kakao", "a").is_none());
        assert_eq!(loaded.get("telegram", "1").unwrap().key, "sk-ragon-1");
        // Dropping a kind nobody holds is not an error and changes nothing.
        drop_kind(&dir, "kakao").unwrap();
        assert_eq!(Bindings::load(&dir).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stale_writer_neither_resurrects_a_removed_key_nor_loses_a_fresh_one() {
        let dir = dir();
        let mut seed = Bindings::default();
        seed.bind("telegram", "1", bound("telegram:1"));
        seed.bind("telegram", "2", bound("telegram:2"));
        seed.save(&dir).unwrap();
        let mut stale = Bindings::load(&dir);
        let mut other = Bindings::load(&dir);
        assert!(other.remove("telegram", "1"));
        other.bind("discord", "9", bound("discord:9"));
        other.save(&dir).unwrap();
        stale.bind("kakao", "k", bound("kakao:k"));
        stale.bind("telegram", "3", bound("telegram:3"));
        stale.save(&dir).unwrap();
        let loaded = Bindings::load(&dir);
        assert!(loaded.get("telegram", "1").is_none(), "the other writer's removal must survive");
        assert!(loaded.get("telegram", "2").is_some());
        assert!(loaded.get("kakao", "k").is_some());
        assert!(loaded.get("telegram", "3").is_some(), "the stale writer's own new binding is kept");
        assert!(loaded.get("discord", "9").is_some(), "the other writer's concurrent addition survives");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn try_load_tells_a_missing_file_from_a_corrupt_one_while_load_fails_open() {
        let dir = dir();
        assert!(Bindings::try_load(&dir).unwrap().is_empty(), "no file is an empty set, not an error");
        std::fs::write(path(&dir), "{ not json").unwrap();
        assert!(Bindings::try_load(&dir).is_err(), "a corrupt file must not read as empty");
        std::fs::write(path(&dir), r#"{"bindings":[]}"#).unwrap();
        assert!(Bindings::try_load(&dir).is_err(), "bindings must be an object");
        assert!(Bindings::load(&dir).is_empty(), "the lenient load starts empty");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_malformed_entry_is_skipped_by_the_lenient_read_and_refused_by_the_kakao_read() {
        let dir = dir();
        std::fs::write(path(&dir), r#"{"bindings":{"telegram:1":{"username":"ada","key":"k"},"telegram:2":{"username":"bob"}}}"#).unwrap();
        let lenient = Bindings::read(&dir, false).unwrap();
        assert_eq!(lenient.len(), 1);
        assert!(lenient.get("telegram", "1").is_some());
        assert!(Bindings::read(&dir, true).is_err(), "the kakao read refuses an entry without a key");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_kakao_read_refuses_an_oversize_bindings_file() {
        let dir = dir();
        std::fs::write(path(&dir), vec![b' '; MAX_BINDINGS + 1]).unwrap();
        assert!(Bindings::read(&dir, true).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A chat paired again between the primary's answer and the removal keeps the new pairing (#3860).
    #[test]
    fn a_late_removal_leaves_the_pairing_that_replaced_the_revoked_one() {
        use std::io::{Read, Write};
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".ragon/chat");
        std::fs::create_dir_all(&dir).unwrap();
        let bound = |key: &str| Binding { username: "ada".into(), key: key.into(), chat: "telegram:7".into() };
        let mut bindings = Bindings::default();
        bindings.bind("telegram", "7", bound("old"));
        bindings.save(&dir).unwrap();
        let primary = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        write_primary(&dir, &format!("http://{}", primary.local_addr().unwrap()), "node-one", None).unwrap();
        // The file is held by another writer when the primary says the key was revoked.
        let held = crate::kakao::file_lock(&dir, "bindings.lock").unwrap();
        let (folder, at) = (dir.clone(), home.path().to_path_buf());
        let removal = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(forget_revoked(&folder, &at, "telegram", "7"))
        });
        let (mut asked, _) = primary.accept().unwrap();
        let _ = asked.read(&mut [0u8; 4096]).unwrap();
        asked.write_all(b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").unwrap();
        // Time for a removal that compares before it waits for the file.
        std::thread::sleep(Duration::from_millis(500));
        let fresh = json!({ "bindings": { "telegram:7": { "username": "ada", "key": "new", "chat": "telegram:7" } } });
        std::fs::write(path(&dir), fresh.to_string()).unwrap();
        drop(held);
        assert!(!removal.join().unwrap(), "the old pairing was no longer there to drop");
        assert_eq!(Bindings::load(&dir).get("telegram", "7"), Some(&bound("new")));
    }

    #[test]
    fn a_pair_message_carries_a_code() {
        assert_eq!(pair_code(" /pair  ABC234 "), Some("ABC234"));
        for text in ["/pair", "/pairABC234", "/pair abc", "ABC234", "/pair ABC234 now"] {
            assert_eq!(pair_code(text), None, "{text}");
        }
    }

    #[test]
    fn a_pairing_code_is_six_characters_of_the_unambiguous_alphabet() {
        assert!(looks_like_code("ABC234"));
        assert!(looks_like_code("  ABC234\n"));
        assert!(!looks_like_code("ABC23"));
        assert!(!looks_like_code("ABC2345"));
        assert!(!looks_like_code("abc234"));
        for bad in ["ABCDE0", "ABCDE1", "ABCDEI", "ABCDEL", "ABCDEO"] {
            assert!(!looks_like_code(bad), "{bad}");
        }
        assert!(!looks_like_code("ÅBC234"));
        assert!(!looks_like_code(""));
    }

    #[test]
    fn the_home_and_node_name_come_from_the_chat_folder() {
        assert_eq!(home_of(Path::new("/h/u/.ragon/chat")), PathBuf::from("/h/u"));
        assert_eq!(home_of(Path::new("chat")), PathBuf::new());
        let dir = dir();
        assert_eq!(node_name(&dir), "this node");
        std::fs::write(dir.join("primary.json"), "not json").unwrap();
        assert_eq!(node_name(&dir), "this node");
        std::fs::write(dir.join("primary.json"), r#"{"node": 5}"#).unwrap();
        assert_eq!(node_name(&dir), "this node");
        std::fs::write(dir.join("primary.json"), r#"{"node": "studio"}"#).unwrap();
        assert_eq!(node_name(&dir), "studio");
    }

    #[test]
    fn chats_and_identities_are_listed_per_key_and_per_kind() {
        let mut bindings = Bindings::default();
        let b = |user: &str, key: &str, chat: &str| Binding { username: user.into(), key: key.into(), chat: chat.into() };
        bindings.bind("telegram", "1", b("ada", "k1", "telegram:1"));
        bindings.bind("matrix", "@a:x", b("ada", "k1", "matrix:!r"));
        bindings.bind("telegram", "2", b("bob", "k2", "telegram:2"));
        let mut chats = bindings.chats_of_key("k1");
        chats.sort();
        assert_eq!(chats, vec!["matrix:!r".to_string(), "telegram:1".to_string()]);
        assert!(bindings.chats_of_key("none").is_empty());
        let mut ids = bindings.identities("telegram");
        ids.sort();
        assert_eq!(ids, vec!["1".to_string(), "2".to_string()]);
        assert_eq!(bindings.identities("tele"), Vec::<String>::new());
    }

    #[cfg(unix)]
    #[test]
    fn the_strict_read_refuses_a_symlinked_or_oversize_bindings_file() {
        let dir = dir();
        let target = dir.join("elsewhere.json");
        std::fs::write(&target, r#"{"bindings":{}}"#).unwrap();
        std::os::unix::fs::symlink(&target, path(&dir)).unwrap();
        assert!(Bindings::try_load(&dir).is_err(), "a symlink is not followed in kakao mode");
        std::fs::remove_file(path(&dir)).unwrap();
        std::fs::write(path(&dir), vec![b' '; MAX_BINDINGS + 1]).unwrap();
        assert!(Bindings::try_load(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stale_writer_replaces_the_complete_binding_for_the_id_it_changed() {
        let dir = dir();
        let mut seed = Bindings::default();
        seed.bind("telegram", "1", bound("telegram:1"));
        seed.bind("telegram", "2", bound("telegram:2"));
        seed.save(&dir).unwrap();
        let mut first = Bindings::try_load(&dir).unwrap();
        let mut stale = Bindings::try_load(&dir).unwrap();
        let first_conflict = Binding {
            username: "test-first".into(),
            key: "fixture-first".into(),
            chat: "telegram:11".into(),
        };
        let first_only = Binding {
            username: "test-first-only".into(),
            key: "fixture-first-only".into(),
            chat: "telegram:22".into(),
        };
        let winner = Binding {
            username: "test-stale".into(),
            key: "fixture-stale".into(),
            chat: "telegram:33".into(),
        };

        first.bind("telegram", "1", first_conflict);
        first.bind("telegram", "2", first_only.clone());
        first.save(&dir).unwrap();
        stale.bind("telegram", "1", winner.clone());
        stale.save(&dir).unwrap();

        let merged = Bindings::try_load(&dir).unwrap();
        assert_eq!(merged.get("telegram", "1"), Some(&winner));
        assert_eq!(merged.get("telegram", "2"), Some(&first_only));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_default_bindings_set_saves_as_the_whole_truth() {
        let dir = dir();
        let mut seed = Bindings::default();
        seed.bind("telegram", "1", bound("telegram:1"));
        seed.save(&dir).unwrap();
        // No loaded snapshot: the set replaces the file instead of merging.
        let mut fresh = Bindings::default();
        fresh.bind("matrix", "9", bound("matrix:9"));
        fresh.save(&dir).unwrap();
        let read = Bindings::try_load(&dir).unwrap();
        assert_eq!(read.len(), 1);
        assert!(read.get("matrix", "9").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_kakao_save_that_would_exceed_the_file_cap_is_refused_and_leaves_the_file() {
        let dir = dir();
        let mut small = Bindings::default();
        small.bind("telegram", "1", bound("telegram:1"));
        small.save(&dir).unwrap();
        let before = std::fs::read(path(&dir)).unwrap();
        let mut big = Bindings::load(&dir);
        big.bind("kakao", "big", Binding { username: "ada".into(), key: "k".repeat(MAX_BINDINGS), chat: "kakao:big".into() });
        assert!(big.save_checked(&dir, true).is_err());
        assert_eq!(std::fs::read(path(&dir)).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    fn matrix_and_wechat() -> Bindings {
        let mut bindings = Bindings::default();
        for (kind, id) in [("matrix", "m"), ("wechat", "w")] {
            bindings.bind(kind, id, bound(&format!("{kind}:{id}")));
        }
        bindings
    }

    /// A home reached through a link (macOS's `/var`, a home on another drive) is an ordinary home.
    #[cfg(unix)]
    #[test]
    fn bindings_load_and_save_through_a_linked_ancestor() {
        let root = dir();
        let (chat, alias) = (root.join("real/.ragon/chat"), root.join("linked/.ragon/chat"));
        std::fs::create_dir(root.join("real")).unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("linked")).unwrap();
        // The first save makes the missing folders beneath the link.
        matrix_and_wechat().save_checked(&alias, true).unwrap();
        assert_eq!(Bindings::try_load(&chat).unwrap(), matrix_and_wechat());
        let mut loaded = Bindings::try_load(&alias).unwrap();
        assert_eq!(loaded.remove_kind("matrix"), 1);
        loaded.save_checked(&alias, true).unwrap();
        assert_eq!(Bindings::try_load(&chat).unwrap().identities("wechat"), ["w"]);
        assert!(Bindings::try_load(&chat).unwrap().identities("matrix").is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The chat folder itself must not be a link for a strict pairing (KakaoTalk, WeChat, WeCom): the
    /// key would be written wherever the link points.
    #[cfg(unix)]
    #[test]
    fn a_strict_pairing_refuses_a_linked_chat_folder_and_leaves_its_target_alone() {
        let root = dir();
        let (real, linked) = (root.join("real"), root.join("linked"));
        matrix_and_wechat().save(&real).unwrap();
        std::os::unix::fs::symlink(&real, &linked).unwrap();
        let before = std::fs::read(path(&real)).unwrap();
        let primary = Primary { gate: "http://gate.test".into(), node: "node".into(), service_key: "key".into(), ca_pem: None, node_id: None };
        let redeemed = || Redeemed { username: "ada".into(), key: "key-2".into() };
        for kind in ["kakao", "wechat", "wecom"] {
            assert!(persist(&linked, &primary, kind, "w", "chat", redeemed()).is_err(), "{kind}");
        }
        assert_eq!(std::fs::read(path(&real)).unwrap(), before);
        assert!(persist(&real, &primary, "wechat", "w", "chat", redeemed()).is_ok(), "the folder itself still pairs");
        std::fs::remove_dir_all(root).unwrap();
    }
}
