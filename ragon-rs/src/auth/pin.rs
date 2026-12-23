//! The CA pinning store: `~/.ragon/nodes/<node id>/ca.pem` (spec §6, §15).
//!
//! Written at first contact with a node id and at pairing; a different CA presented later for the
//! same id is a [`Outcome::Changed`]. The pinned CA is also added to the user's own trust store
//! (never the system's) so browsers and the desktop app warn about nothing.
//!
//! This is the one store and the one rule of every client: the terminal, the desktop app and the
//! editor extension all reach their primary through the launcher (specs/DREAMFERENCE_FRONTDOOR.md
//! R13). [`meet`] adds the name the primary was reached at (`nodes/.names/<name>` holds the id last
//! trusted there), because a fresh primary under the old cluster name has another id: by id alone
//! it would be a first contact. What is pinned is the authority, so a certificate the same
//! authority renews is no change.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use anyhow::Context;

/// What a presented CA means against the store.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// First contact: the CA was stored at this path.
    Pinned(PathBuf),
    /// The stored CA is the presented one.
    Known(PathBuf),
    /// The stored CA is another one.
    Changed,
}

/// The pinned CA of a node id under `codex_home`. The id is reduced to a safe folder name.
pub fn path(codex_home: &Path, node_id: &str) -> PathBuf {
    let safe: String = node_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' }).collect();
    codex_home.join("nodes").join(safe.trim_matches('.')).join("ca.pem")
}

/// The largest file the pin store holds, written or read (a CA is under 4 KiB).
const MAX_PIN: usize = 64 << 10;

/// The bytes of a pin file, `None` when there is none, else why it is not read. The one reader of
/// the pin store's files: a regular file of at most [`MAX_PIN`]. A link, a pipe or
/// a file that grew cannot hold a command up or fill its memory.
pub(crate) fn read_file(path: &Path) -> Result<Option<Vec<u8>>, String> {
    use std::io::Read;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let unreadable = |error: std::io::Error| error.kind().to_string();
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(unreadable(error)),
    };
    if !file.metadata().map_err(unreadable)?.is_file() {
        return Err("not a regular file".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_PIN as u64 + 1).read_to_end(&mut bytes).map_err(unreadable)?;
    if bytes.len() > MAX_PIN {
        return Err("the pin exceeds the size limit".into());
    }
    Ok(Some(bytes))
}

/// Whether any node is paired with this machine: a pinned CA of one is stored. Reads a folder only.
pub fn any(codex_home: &Path) -> bool {
    std::fs::read_dir(codex_home.join("nodes")).is_ok_and(|nodes| nodes.flatten().any(|node| node.path().join("ca.pem").is_file()))
}

/// The certificate's text without line endings and spacing, so a CRLF copy compares equal.
fn canonical(pem: &str) -> String {
    pem.split_whitespace().collect()
}

/// Refuses what the store would not give back, before anything of it is stored: a certificate
/// above [`read_file`]'s limit, and a blank id, whose record [`trusted_at`] calls damaged.
fn storable(node_id: &str, pem: &str) -> anyhow::Result<()> {
    anyhow::ensure!(!node_id.trim().is_empty(), "The node gives no id. Nothing was stored.");
    anyhow::ensure!(
        pem.len() <= MAX_PIN,
        "The certificate of {node_id} is larger than the {} KiB this computer can remember. Nothing was stored.",
        MAX_PIN >> 10
    );
    Ok(())
}

/// Pins `presented` for `node_id` when none is stored; otherwise compares.
///
/// # Errors
/// The store cannot be written, or the certificate is too large for it.
pub fn check_or_pin(codex_home: &Path, node_id: &str, presented: &str) -> anyhow::Result<Outcome> {
    storable(node_id, presented)?;
    let target = path(codex_home, node_id);
    let _lock = lock_pins(&target)?;
    match held_matches(&target, presented)? {
        Some(true) => Ok(Outcome::Known(target)),
        Some(false) => Ok(Outcome::Changed),
        None => {
            write_private(&target, presented.as_bytes())?;
            Ok(Outcome::Pinned(target))
        }
    }
}

fn lock_pins(target: &Path) -> anyhow::Result<std::fs::File> {
    let dir = target.parent().context("a pin has no folder")?;
    std::fs::create_dir_all(dir)?;
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(".pins.lock"))?;
    file.lock()?;
    Ok(file)
}

fn held_matches(path: &Path, presented: &str) -> std::io::Result<Option<bool>> {
    let stored = read_file(path).map_err(|why| std::io::Error::other(format!("{}: {why}", path.display())))?;
    Ok(stored.map(|stored| canonical(&String::from_utf8_lossy(&stored)) == canonical(presented)))
}

/// Who holds `id` here, for a refusal: the node's name when `node.json` is for that id, else the id.
fn holder(home: &Path, id: &str) -> String {
    std::fs::read_to_string(home.join("node.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .filter(|record| record["node"].as_str() == Some(id))
        .and_then(|record| record["name"].as_str().filter(|name| !name.is_empty()).map(str::to_string))
        .unwrap_or_else(|| id.to_string())
}

/// A primary that does not present the certificate this computer remembers (FRONTDOOR OP24): the
/// client stops and asks once whether to trust the new one. It carries the certificate that was
/// presented, so a yes trusts that one and no other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replaced {
    /// The name (or address) the primary was reached at.
    pub host: String,
    /// The id it gives now.
    pub node_id: String,
    /// The name it gives now.
    pub node_name: String,
    /// The id this computer expected there, when that is another one.
    pub former: Option<String>,
    /// The authority's certificate it presents (PEM).
    pub presented: String,
}

impl std::fmt::Display for Replaced {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} was replaced or set up again: its certificate is not the one this computer remembers. \
             To trust the new one, run ragon login --reset-pin.",
            self.host
        )
    }
}

impl std::error::Error for Replaced {}

impl Replaced {
    /// The presented certificate's SHA-256, in lower-case hex: what a question names and its answer repeats.
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.presented)
    }

    /// Remembers the presented certificate in place of the old one. Returns the pin.
    ///
    /// # Errors
    /// The store cannot be written, or the certificate is too large for it.
    pub fn trust(&self, codex_home: &Path) -> anyhow::Result<PathBuf> {
        storable(&self.node_id, &self.presented)?;
        let record = name_file(codex_home, &self.host);
        let _names = lock_pins(&record)?;
        let target = path(codex_home, &self.node_id);
        let _lock = lock_pins(&target)?;
        if held_matches(&target, &self.presented)? != Some(true) {
            write_private(&target, self.presented.as_bytes())?;
            // The page's certificate went with the old one, as in [`reset`].
            match std::fs::remove_file(target.with_file_name("web-ca.pem")) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        write_private(&record, self.node_id.as_bytes())?;
        Ok(target)
    }
}

/// The SHA-256 of a PEM certificate's bytes, in lower-case hex; of the text when it is no PEM.
pub fn fingerprint(pem: &str) -> String {
    use base64::Engine as _;
    use sha2::Digest as _;
    let body: String = pem.lines().map(str::trim).skip_while(|line| !line.starts_with("-----BEGIN")).skip(1).take_while(|line| !line.starts_with("-----END")).collect();
    let bytes = base64::engine::general_purpose::STANDARD.decode(body).ok().filter(|der| !der.is_empty()).unwrap_or_else(|| canonical(pem).into_bytes());
    sha2::Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Where the id last trusted at `host` is kept. A folder of its own: no node id gives a name that
/// starts with a dot ([`path`]).
fn name_file(codex_home: &Path, host: &str) -> PathBuf {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let safe: String = host.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect();
    codex_home.join("nodes").join(".names").join(format!("{safe}.id"))
}

/// The id last trusted at `host`; `None` only when no record of the name exists.
///
/// # Errors
/// The record cannot be read, or holds no id. That is no first contact: the question about a
/// replaced primary would be skipped.
pub fn trusted_at(codex_home: &Path, host: &str) -> std::io::Result<Option<String>> {
    let file = name_file(codex_home, host);
    let Some(bytes) = read_file(&file).map_err(|why| std::io::Error::other(format!("{}: {why}", file.display())))? else {
        return Ok(None);
    };
    match std::str::from_utf8(&bytes).map(str::trim) {
        Ok(id) if !id.is_empty() => Ok(Some(id.to_string())),
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{}: the record of the node trusted at {host} is damaged. Delete this file to meet {host} as a new node.", file.display()),
        )),
    }
}

/// [`check_or_pin`] for a primary reached at `host`, a name or an address without its port.
///
/// First contact is remembered silently. It is a change when the id holds another certificate, or
/// when the id is new here and `host` was last another id's with another certificate. A
/// certificate this computer already holds for the id is never a change, so a computer that moves
/// between two clusters of the same name asks at most once.
///
/// # Errors
/// The store cannot be read or written, the certificate is too large for it, or the node gives no id.
pub fn meet(codex_home: &Path, host: &str, node_id: &str, presented: &str) -> anyhow::Result<Outcome> {
    storable(node_id, presented)?;
    let record = name_file(codex_home, host);
    let _names = lock_pins(&record)?;
    let trusted = trusted_at(codex_home, host)?;
    if held_matches(&path(codex_home, node_id), presented)?.is_none()
        && let Some(former) = trusted.as_deref().filter(|former| *former != node_id)
        && held_matches(&path(codex_home, former), presented)? == Some(false)
    {
        return Ok(Outcome::Changed);
    }
    let outcome = check_or_pin(codex_home, node_id, presented)?;
    if outcome != Outcome::Changed && trusted.as_deref() != Some(node_id) {
        write_private(&record, node_id.as_bytes())?;
    }
    Ok(outcome)
}

/// Checks both certificates against the held pins under one lock and, when `store` is set, writes
/// the missing ones before releasing it. A bundle that claims an id this computer holds under
/// another certificate is refused, naming the node that holds it.
fn bundle_pins_locked(home: &Path, id: &str, gate: &str, web: &str, store: bool) -> anyhow::Result<()> {
    storable(id, gate)?;
    storable(id, web)?;
    let target = path(home, id);
    let _lock = lock_pins(&target)?;
    let pairs = [(&target, gate), (&target.with_file_name("web-ca.pem"), web)];
    for (path, pem) in &pairs {
        if !pem.is_empty() && held_matches(path, pem)? == Some(false) {
            anyhow::bail!(
                "The join file's certificate for {id} differs from the one this computer holds for {}. Nothing was changed; \
                 if that node was set up again, run `ragon node remote reset-pin --node {id}` first, otherwise ask the node's owner.",
                holder(home, id)
            );
        }
    }
    if store {
        for (path, pem) in &pairs {
            if !pem.is_empty() && held_matches(path, pem)?.is_none() {
                write_private(path, pem.as_bytes())?;
            }
        }
    }
    Ok(())
}

/// Checks both certificates against the held pins and stores nothing.
pub(crate) fn check_bundle_pins(home: &Path, id: &str, gate: &str, web: &str) -> anyhow::Result<()> {
    bundle_pins_locked(home, id, gate, web, false)
}

/// Check both certificates before adding either, under one lock, so a refusal and a write cannot
/// be split by another join. An old bundle cannot erase a held pin.
pub(crate) fn bundle_pins(home: &Path, id: &str, gate: &str, web: &str) -> anyhow::Result<()> {
    bundle_pins_locked(home, id, gate, web, true)
}

/// Forgets the node's local web and gate pins. Returns whether a pin was removed.
pub fn reset(codex_home: &Path, node_id: &str) -> bool {
    let gate = path(codex_home, node_id);
    let Ok(_lock) = lock_pins(&gate) else { return false };
    let removed_web = match std::fs::remove_file(gate.with_file_name("web-ca.pem")) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => return false,
    };
    match std::fs::remove_file(gate) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => removed_web,
        Err(_) => false,
    }
}

/// Writes a file only the current user can read, making its folders.
pub(crate) fn write_private(target: &Path, contents: &[u8]) -> anyhow::Result<()> {
    let dir = target.parent().context("a pin has no folder")?;
    std::fs::create_dir_all(dir).with_context(|| format!("could not make {}", dir.display()))?;
    let staging = dir.join(format!(".{}.{}.tmp", target.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()), std::process::id()));
    {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&staging).with_context(|| format!("could not write {}", staging.display()))?;
        file.write_all(contents)?;
    }
    std::fs::rename(&staging, target).inspect_err(|_| {
        let _ = std::fs::remove_file(&staging);
    })?;
    restrict_to_current_user(target);
    Ok(())
}

/// The arguments of the command that leaves a Windows file to the current user alone: no inherited
/// entries, full control for the user. Codex sets mode 0600 on Unix only (spec §15).
pub fn windows_acl_args(file: &Path, user: &str) -> Vec<String> {
    vec![file.to_string_lossy().into_owned(), "/inheritance:r".into(), "/grant:r".into(), format!("{user}:(F)")]
}

/// Restricts a file to the current user on Windows; a no-op elsewhere (the mode did it).
pub fn restrict_to_current_user(file: &Path) {
    #[cfg(windows)]
    if let Ok(user) = std::env::var("USERNAME") {
        let _ = std::process::Command::new("icacls").args(windows_acl_args(file, &user)).output();
    }
    #[cfg(not(windows))]
    let _ = file;
}

/// The commands that add a CA file to the user's own trust store on `os` (`linux`, `macos`,
/// `windows`), each as a program and arguments. Nothing is system-wide. Paths stay as the system
/// gives them: one that is not Unicode still names its file.
pub fn trust_commands(os: &str, home: &Path, pem: &Path, name: &str) -> Vec<Vec<OsString>> {
    let words = |words: &[&str]| words.iter().map(OsString::from).collect::<Vec<_>>();
    let mut command = match os {
        "linux" => {
            let mut store = OsString::from("sql:");
            store.push(home.join(".pki").join("nssdb"));
            let mut command = words(&["certutil", "-d"]);
            command.push(store);
            command.extend(words(&["-A", "-t", "C,,", "-n", &format!("ragon-{name}"), "-i"]));
            command
        }
        "macos" => {
            let mut command = words(&["security", "add-trusted-cert", "-r", "trustRoot", "-k"]);
            command.push(home.join("Library").join("Keychains").join("login.keychain-db").into());
            command
        }
        "windows" => words(&["certutil", "-user", "-addstore", "Root"]),
        _ => return Vec::new(),
    };
    command.push(pem.into());
    vec![command]
}

/// Where the user's certificate directory keeps the copy the desktop app reads (Linux).
pub fn user_certificate_copy(home: &Path, name: &str) -> PathBuf {
    home.join(".local").join("share").join("ca-certificates").join(format!("ragon-{name}.crt"))
}

/// Adds the CA `pem`, the certificate that was just checked and pinned for `node_id`, to the user's
/// trust store, best effort: a missing tool or a refusal only means a browser warns, so nothing here
/// stops a start. It takes the certificate and not the pin's path: a pin that is reset or replaced
/// meanwhile never decides what is trusted.
pub fn import_into_trust_store(codex_home: &Path, pem: &str, node_id: &str) {
    let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from) else { return };
    let _ = import_certificate(std::env::consts::OS, &home, codex_home, pem, node_id, &mut |program, args| {
        let _ = std::process::Command::new(program).args(args).stdin(std::process::Stdio::null()).output();
    });
}

/// [`import_into_trust_store`] on `os`, each command given to `run`. The commands read a file that
/// holds `pem`, only this account can open and is gone afterwards. It is in Ragon's own home: the
/// system's folder for temporary files may be shared with other accounts.
fn import_certificate(
    os: &str,
    home: &Path,
    codex_home: &Path,
    pem: &str,
    node_id: &str,
    run: &mut dyn FnMut(&OsStr, &[OsString]),
) -> std::io::Result<()> {
    let name: String = node_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    if os == "linux" {
        let _ = write_private(&user_certificate_copy(home, &name), pem.as_bytes());
    }
    let folder = tempfile::Builder::new().prefix(".trust-").tempdir_in(codex_home)?;
    let file = folder.path().join("authority.pem");
    ragon_supervisor::private_file::write(&file, pem.as_bytes())?;
    for command in trust_commands(os, home, &file, &name) {
        if let Some((program, args)) = command.split_first() {
            run(program, args);
        }
    }
    Ok(())
}

#[cfg(test)]
mod name_tests {
    use super::*;

    const OLD: &str = "-----BEGIN CERTIFICATE-----\nT0xE\n-----END CERTIFICATE-----\n";
    const NEW: &str = "-----BEGIN CERTIFICATE-----\nTkVX\n-----END CERTIFICATE-----\n";

    fn replaced(host: &str, id: &str, former: Option<&str>) -> Replaced {
        Replaced { host: host.into(), node_id: id.into(), node_name: "box".into(), former: former.map(str::to_string), presented: NEW.into() }
    }

    #[test]
    fn a_fresh_primary_under_the_old_name_is_a_change_until_it_is_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        assert!(matches!(meet(home, "ragon.local", "old", OLD).unwrap(), Outcome::Pinned(_)));
        assert!(matches!(meet(home, "RAGON.local.", "old", OLD).unwrap(), Outcome::Known(_)));
        assert_eq!(meet(home, "ragon.local", "new", NEW).unwrap(), Outcome::Changed);
        // Asked again, not remembered by the asking.
        assert_eq!(meet(home, "ragon.local", "new", NEW).unwrap(), Outcome::Changed);
        assert!(!path(home, "new").exists());
        assert_eq!(trusted_at(home, "ragon.local").unwrap().as_deref(), Some("old"));
        replaced("ragon.local", "new", Some("old")).trust(home).unwrap();
        assert!(matches!(meet(home, "ragon.local", "new", NEW).unwrap(), Outcome::Known(_)));
        // Two clusters of one name, both trusted: no question on the way back either.
        assert!(matches!(meet(home, "ragon.local", "old", OLD).unwrap(), Outcome::Known(_)));
        assert!(matches!(meet(home, "ragon.local", "new", NEW).unwrap(), Outcome::Known(_)));
    }

    #[test]
    fn the_same_id_with_another_authority_is_a_change_at_any_name() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        meet(home, "ragon.local", "id", OLD).unwrap();
        let web = path(home, "id").with_file_name("web-ca.pem");
        std::fs::write(&web, OLD).unwrap();
        assert_eq!(meet(home, "ragon.local", "id", NEW).unwrap(), Outcome::Changed);
        assert_eq!(meet(home, "192.0.2.7", "id", NEW).unwrap(), Outcome::Changed);
        assert!(web.exists());
        let pin = replaced("ragon.local", "id", None).trust(home).unwrap();
        assert_eq!(std::fs::read_to_string(pin).unwrap(), NEW);
        assert!(!web.exists());
    }

    #[test]
    fn a_moved_or_restored_primary_is_not_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        meet(home, "ragon.local", "id", OLD).unwrap();
        // Another address, another cluster name, and the authority restored on another box.
        assert!(matches!(meet(home, "192.0.2.7", "id", OLD).unwrap(), Outcome::Known(_)));
        assert!(matches!(meet(home, "office.local", "id", OLD).unwrap(), Outcome::Known(_)));
        assert!(matches!(meet(home, "ragon.local", "restored", OLD).unwrap(), Outcome::Pinned(_)));
        // Another cluster at a name never met is a first contact.
        assert!(matches!(meet(home, "other.local", "third", NEW).unwrap(), Outcome::Pinned(_)));
        // A pin the user dropped is met again as at first.
        assert!(reset(home, "third"));
        assert!(matches!(meet(home, "other.local", "fourth", OLD).unwrap(), Outcome::Pinned(_)));
    }

    #[test]
    fn a_fingerprint_is_the_certificates_and_not_its_line_endings() {
        // sha256 of the bytes "OLD".
        let want: String = sha2::Digest::finalize(sha2::Digest::chain_update(<sha2::Sha256 as sha2::Digest>::new(), b"OLD")).iter().map(|b: &u8| format!("{b:02x}")).collect();
        assert_eq!(fingerprint(OLD), want);
        assert_eq!(fingerprint(&OLD.replace('\n', "\r\n")), want);
        assert_ne!(fingerprint(NEW), want);
    }
}

#[cfg(test)]
mod bundle_tests {
    use super::*;

    #[test]
    fn concurrent_joins_never_mix_two_nodes_pins() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let start = std::sync::Barrier::new(2);
        let claim = |value| {
            start.wait();
            bundle_pins(root, "id", value, value).is_ok()
        };
        std::thread::scope(|scope| {
            let first = scope.spawn(|| claim("first"));
            let second = scope.spawn(|| claim("second"));
            assert_ne!(first.join().unwrap(), second.join().unwrap());
        });
        let gate = path(root, "id");
        let held = std::fs::read_to_string(&gate).unwrap();
        bundle_pins(root, "id", "", "").unwrap();
        assert_eq!(std::fs::read_to_string(&gate).unwrap(), held);
        let web = gate.with_file_name("web-ca.pem");
        assert_eq!(std::fs::read_to_string(&web).unwrap(), held);
        assert!(reset(root, "id"));
        assert!(!gate.exists() && !web.exists());
        assert!(!reset(root, "id"));
    }

    /// The access list Windows reports for the file: this account owns it, nobody else is named.
    #[cfg(windows)]
    fn assert_only_the_owner(file: &Path) {
        let script = "$a = Get-Acl -LiteralPath $env:RAGON_TEST_FILE; $s = [Security.Principal.SecurityIdentifier]; \
            $a.AreAccessRulesProtected; $a.GetOwner($s).Value; \
            $a.GetAccessRules($true, $true, $s) | ForEach-Object { \"$($_.IdentityReference.Value) $($_.AccessControlType) $($_.FileSystemRights)\" }";
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("RAGON_TEST_FILE", file)
            .output()
            .unwrap();
        let sid = ragon_supervisor::windows_service::current_user_sid().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = said.lines().map(str::trim).collect();
        assert_eq!(lines, ["True", sid.as_str(), format!("{sid} Allow FullControl").as_str()], "{}", String::from_utf8_lossy(&out.stderr));
    }

    /// Every system's command reads the certificate it was given, whole, from a file of its own that
    /// is not the pin and does not stay behind.
    #[test]
    fn an_import_reads_the_checked_certificate_on_every_system() {
        for os in ["linux", "macos", "windows"] {
            let home = tempfile::tempdir().unwrap();
            let pin = path(home.path(), "id");
            check_or_pin(home.path(), "id", "checked").unwrap();
            let mut read = Vec::new();
            import_certificate(os, home.path(), home.path(), "checked", "id", &mut |_, args| {
                std::fs::write(&pin, "another").unwrap();
                let file = PathBuf::from(args.last().unwrap());
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
                }
                #[cfg(windows)]
                assert_only_the_owner(&file);
                read.push((std::fs::read_to_string(&file).unwrap(), file));
            })
            .unwrap();
            let [(given, file)] = read.as_slice() else { panic!("{os}: {read:?}") };
            assert_eq!(given, "checked", "{os}");
            assert!(*file != pin && file.starts_with(home.path()) && !file.parent().unwrap().exists(), "{os}");
            let copy = std::fs::read_to_string(user_certificate_copy(home.path(), "id")).ok();
            assert_eq!(copy.as_deref(), (os == "linux").then_some("checked"), "{os}");
        }
    }

    /// A held pin that cannot be read whole is an error: neither a match nor a first contact.
    #[test]
    fn a_pin_larger_than_the_limit_is_neither_known_nor_replaced() {
        let home = tempfile::tempdir().unwrap();
        let file = path(home.path(), "id");
        assert_eq!(check_or_pin(home.path(), "id", "A").unwrap(), Outcome::Pinned(file.clone()));
        assert_eq!(check_or_pin(home.path(), "id", "A").unwrap(), Outcome::Known(file.clone()));
        let large = format!("A{}", "\n".repeat(64 << 10));
        std::fs::write(&file, &large).unwrap();
        let error = check_or_pin(home.path(), "id", "A").unwrap_err().to_string();
        assert!(error.contains("size limit"), "{error}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), large);
    }

    /// A name record that cannot be read whole is an error too: another primary under the same name
    /// is never taken for a first contact.
    #[test]
    fn a_name_record_larger_than_the_limit_is_no_first_contact() {
        let home = tempfile::tempdir().unwrap();
        meet(home.path(), "mill.local", "id", "A").unwrap();
        assert_eq!(trusted_at(home.path(), "mill.local").unwrap().as_deref(), Some("id"));
        std::fs::write(name_file(home.path(), "mill.local"), format!("id{}", " ".repeat(64 << 10))).unwrap();
        let error = meet(home.path(), "mill.local", "other", "B").unwrap_err().to_string();
        assert!(error.contains("size limit"), "{error}");
        assert!(!path(home.path(), "other").exists());
    }

    /// Only a missing record is a first contact. A damaged one stops, names its file and changes
    /// nothing, for the node it was and for another one.
    #[test]
    fn a_damaged_name_record_is_no_first_contact() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        assert_eq!(trusted_at(home, "mill.local").unwrap(), None);
        meet(home, "mill.local", "id", "A").unwrap();
        assert_eq!(trusted_at(home, "mill.local").unwrap().as_deref(), Some("id"));
        let record = name_file(home, "mill.local");
        for damaged in [&b""[..], b" \n", b"\xff\xfe", b"id\xff"] {
            std::fs::write(&record, damaged).unwrap();
            assert_eq!(trusted_at(home, "mill.local").unwrap_err().kind(), std::io::ErrorKind::InvalidData);
            for (id, pem) in [("other", "B"), ("id", "A")] {
                let error = meet(home, "mill.local", id, pem).unwrap_err().to_string();
                assert!(error.contains(&record.display().to_string()) && error.contains("damaged"), "{error}");
            }
            assert!(!path(home, "other").exists());
            assert_eq!(std::fs::read(&record).unwrap(), damaged);
        }
        // What the message says to do works, and the pin itself was never touched.
        std::fs::remove_file(&record).unwrap();
        assert!(matches!(meet(home, "mill.local", "id", "A").unwrap(), Outcome::Known(_)));
        assert_eq!(trusted_at(home, "mill.local").unwrap().as_deref(), Some("id"));
        // A node without an id would leave such a record behind.
        assert!(meet(home, "new.local", " ", "A").is_err());
        let blank = Replaced { host: "new.local".into(), node_id: " ".into(), node_name: "box".into(), former: None, presented: "A".into() };
        assert!(blank.trust(home).is_err());
        assert_eq!(trusted_at(home, "new.local").unwrap(), None);
    }

    /// Every way into the store takes what the store can give back, and refuses the next byte
    /// before anything is written.
    #[test]
    fn a_certificate_is_stored_only_when_it_can_be_read_again() {
        let fits = "A".repeat(MAX_PIN);
        let large = "A".repeat(MAX_PIN + 1);
        let trust = |home: &Path, pem: &str| {
            Replaced { host: "mill.local".into(), node_id: "id".into(), node_name: "box".into(), former: None, presented: pem.into() }.trust(home).map(drop)
        };
        type Entry<'a> = &'a dyn Fn(&Path, &str) -> anyhow::Result<()>;
        let entries: [(&str, Entry, &str); 5] = [
            ("pin", &|home, pem| check_or_pin(home, "id", pem).map(drop), "ca.pem"),
            ("meet", &|home, pem| meet(home, "mill.local", "id", pem).map(drop), "ca.pem"),
            ("trust", &trust, "ca.pem"),
            ("gate", &|home, pem| bundle_pins(home, "id", pem, "B"), "ca.pem"),
            ("web", &|home, pem| bundle_pins(home, "id", "B", pem), "web-ca.pem"),
        ];
        for (name, store, file) in entries {
            let home = tempfile::tempdir().unwrap();
            let error = store(home.path(), &large).unwrap_err().to_string();
            assert!(error.contains("64 KiB"), "{name}: {error}");
            assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0, "{name}: something was written");
            store(home.path(), &fits).unwrap();
            let held = read_file(&path(home.path(), "id").with_file_name(file));
            assert_eq!(held, Ok(Some(fits.clone().into_bytes())), "{name}");
            store(home.path(), &fits).unwrap();
        }
        // A join checks before it changes the network, so the refusal comes there too.
        let home = tempfile::tempdir().unwrap();
        assert!(check_bundle_pins(home.path(), "id", &large, "").is_err());
        assert!(check_bundle_pins(home.path(), "id", "", &large).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_or_a_folder_in_a_pins_place_is_not_read() {
        let home = tempfile::tempdir().unwrap();
        let (target, link) = (home.path().join("target"), home.path().join("link"));
        std::fs::write(&target, "A").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_eq!(read_file(&target), Ok(Some(b"A".to_vec())));
        assert!(read_file(&link).is_err());
        assert!(read_file(home.path()).is_err());
        assert_eq!(read_file(&home.path().join("none")), Ok(None));
    }
}
