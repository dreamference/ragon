//! Pairing with a node over SSH, in Rust (the port of `NodePairing` and the node half of
//! `NodeServe`, specs/DREAMFERENCE_WINDOWS_NODE.md WN1). No Python runs on the node.
//!
//! The protocol is unchanged: the sender's key goes into the node's `authorized_keys` with one
//! forced command, `serve-job`, and every restriction; the sender then asks `info` through the new
//! key and keeps the pairing only when the node reports the id it advertised. Against Win32-OpenSSH
//! the account is an ordinary user (never an administrator, whose keys live in another file), so
//! the file is `<profile>\.ssh\authorized_keys`, and its ACL is cut down to that user, SYSTEM and
//! the administrators, which `StrictModes` demands.

use std::io::Read;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;
use std::sync::mpsc::Receiver;
use std::time::Duration;
use std::time::Instant;

use base64::Engine;
use hmac::Mac;
use ragon_remote_node::cluster_certificate;
use ragon_remote_node::node_account::{InstalledNode, NodeFiles};
use ragon_remote_node::primary_pin::named_in;
use ragon_safegit::programs::Given;
use sha2::Digest;
use sha2::Sha256;

use crate::night_send::Reply;
use crate::node_pair_ends::Attempt;
use crate::node_records::Records;

pub const KEY_NAME: &str = "ragon-node_ed25519";
/// What the restricted key may not do (`restrict` covers every capability a later OpenSSH adds).
pub const KEY_RESTRICTIONS: &str = "restrict,no-pty,no-port-forwarding,no-agent-forwarding,no-X11-forwarding,no-user-rc";
/// Marks Ragon's lines in `authorized_keys` from the user's own.
pub const KEY_COMMENT: &str = "ragon-node";
/// Before it on the line of a primary's key: whose key it is, so that the next primary's replaces it.
const KEY_PRIMARY: &str = "primary=";
/// Where the node keeps its authorised keys, below the account's profile. On Windows the profile
/// is `%USERPROFILE%`; the path does not come from the state layout (that is the service's
/// ProgramData tree) but from what OpenSSH reads for a non-administrator account.
pub const AUTHORIZED_KEYS: &str = ".ssh/authorized_keys";
/// The lock of that file, beside it.
const KEYS_LOCK: &str = ".ragon-keys.lock";

/// The name a node's host key is stored under until the node has said its id.
pub(crate) const PENDING_ALIAS: &str = "ragon-node-pending";

/// How long `pair` waits for the node to answer through the new key.
const PAIR_CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
/// How long the login that authorises the key may take, its password included (`STEP_TIMEOUT` in
/// node_pairing.py).
const AUTHORIZE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// Whether `id` may name a node: it names a record file and a host-key alias.
pub fn is_node_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

/// The name a node's host key is stored under: pinned to the node, not to an address.
pub fn host_alias(node_id: &str) -> String {
    format!("ragon-node-{node_id}")
}

/// The `authorized_keys` line for a paired sender: one forced command, no terminal, no forwarding.
pub fn authorized_line(public_key: &str, serve_command: &str) -> Result<String, String> {
    let trimmed = public_key.trim();
    let fields: Vec<&str> = trimmed.split_whitespace().collect();
    if fields.len() < 2 || trimmed.contains('\n') || !["ssh-", "ecdsa-", "sk-"].iter().any(|p| fields[0].starts_with(p)) {
        return Err("not a public key".into());
    }
    // OpenSSH's `command="…"` keeps a backslash as it is unless a quote follows it, so a Windows
    // path's backslashes stand; a quote, a line break or a backslash before the closing quote cannot.
    if serve_command.chars().any(|c| matches!(c, '"' | '\n' | '\r')) || serve_command.ends_with('\\') {
        return Err("the forced command cannot be quoted".into());
    }
    let primary = named_in(trimmed).map(|id| format!("{KEY_PRIMARY}{id} ")).unwrap_or_default();
    Ok(format!("command=\"{serve_command}\",{KEY_RESTRICTIONS} {} {} {primary}{KEY_COMMENT}", fields[0], fields[1]))
}

/// Cuts `text` at the first of `ends` outside quotes, where an escaped quote does not end one.
fn cut<'a>(text: &'a str, ends: &[char]) -> (&'a str, &'a str) {
    let (mut quoted, mut before) = (false, ' ');
    for (index, c) in text.char_indices() {
        if c == '"' && !(quoted && before == '\\') {
            quoted = !quoted;
        } else if !quoted && ends.contains(&c) {
            return (&text[..index], &text[index + c.len_utf8()..]);
        }
        before = c;
    }
    (text, "")
}

/// A line that Ragon wrote: its forced command is `serve-job`, its comment has Ragon's mark. A Linux
/// node reads them in the same way (dreamference/node/key_line.py); tests/fixtures/node_key_lines.json
/// holds the cases of both.
struct KeyLine<'a> {
    options: &'a str,
    /// The key's type, its body, and the words of the comment.
    words: Vec<&'a str>,
    /// Where Ragon's mark is among them.
    mark: usize,
    /// With the prefix of a staged key.
    tag: &'a str,
}

impl<'a> KeyLine<'a> {
    /// Reads a line whatever else its administrator added to it; None when it is not Ragon's.
    fn read(line: &'a str) -> Option<Self> {
        let (options, rest) = cut(line.trim(), &[' ', '\t']);
        let words: Vec<&str> = rest.split_whitespace().collect();
        let mark = words.iter().skip(2).position(|word| *word == KEY_COMMENT)? + 2;
        let mut left = if options.starts_with('#') { "" } else { options };
        while !left.is_empty() {
            let (option, more) = cut(left, &[',']);
            left = more;
            let (name, value) = option.split_once('=').unwrap_or((option, ""));
            let command: Vec<&str> = value.trim_matches('"').split_whitespace().collect();
            if let [.., "serve-job", "--key", tag] = command[..]
                && name.eq_ignore_ascii_case("command")
                && is_tag(tag)
            {
                return Some(Self { options, words, mark, tag });
            }
        }
        None
    }

    /// The primary whose key the line says it is; None when it does not say.
    fn primary(&self) -> Option<&'a str> {
        self.words[self.mark - 1].strip_prefix(KEY_PRIMARY).filter(|primary| !primary.is_empty())
    }

    /// The same line, saying whose key it is.
    fn naming(&self, primary: &str) -> String {
        let named = self.words[self.mark - 1].starts_with(KEY_PRIMARY);
        let kept = self.words[..self.mark - usize::from(named)].join(" ");
        format!("{} {kept} {KEY_PRIMARY}{primary} {}", self.options, self.words[self.mark..].join(" "))
    }
}

fn has_tag(line: &str, tag: &str) -> bool {
    KeyLine::read(line).is_some_and(|key| key.tag == tag)
}

/// A short digest of the key, written into its forced command so `unpair` removes that key's line
/// and no other.
pub fn key_tag(public_key: &str) -> Result<String, String> {
    let body = public_key.trim().split_whitespace().nth(1).ok_or("not a public key")?;
    let digest = Sha256::digest(body.as_bytes());
    Ok(digest.iter().take(8).map(|b| format!("{b:02x}")).collect())
}

/// Marks the forced command of a primary's key until that primary has confirmed the membership: the
/// key then answers for the node's id and nothing else (`PAIRING_PROBE_PREFIX` on Linux).
pub const PROBE_PREFIX: &str = "probe-";

fn is_tag(tag: &str) -> bool {
    let tag = tag.strip_prefix(PROBE_PREFIX).unwrap_or(tag);
    tag.len() == 16 && tag.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The file text after authorising `public_key`: any earlier line of the same key is replaced, the
/// other lines stay, the new one is last. A former primary's stays too: the new one has saved nothing
/// yet ([`without_former`]).
pub fn with_authorised(existing: &str, public_key: &str, serve_command_for: &dyn Fn(&str) -> String) -> Result<String, String> {
    let tag = key_tag(public_key)?;
    let line = authorized_line(public_key, &serve_command_for(&tag))?;
    let probe = format!("{PROBE_PREFIX}{tag}");
    let mut kept: Vec<&str> = existing.lines().filter(|l| !has_tag(l, &tag) && !has_tag(l, &probe)).collect();
    kept.push(&line);
    Ok(kept.join("\n") + "\n")
}

/// The file text without the keys of every primary but `follows`: a node follows one, and lets no
/// other in.
fn without_former(existing: &str, follows: &str) -> String {
    let former = |line: &str| KeyLine::read(line).and_then(|key| key.primary()).is_some_and(|primary| primary != follows);
    existing.lines().filter(|line| !former(line)).map(|line| format!("{line}\n")).collect()
}

/// The file text once the primary that `tag`'s line names has saved its pairing; None when nothing
/// is to be removed, or this node does not follow that primary. `follows` says whom, and is asked only
/// when there is something to remove.
fn with_former_ended(existing: &str, tag: &str, follows: impl FnOnce() -> Result<Option<String>, String>) -> Option<String> {
    let primary = existing.lines().filter_map(KeyLine::read).find(|key| key.tag == tag)?.primary()?;
    let left = without_former(existing, primary);
    (left.lines().count() < existing.lines().count() && follows().ok().flatten().as_deref() == Some(primary)).then_some(left)
}

/// Which keys no pairing removes, since their lines name no primary, and how to do it; None without
/// one. `but` is the key that is being authorised.
fn staying_keys(existing: &str, path: &Path, but: &str) -> Option<String> {
    let but = key_tag(but).unwrap_or_default();
    let said: Vec<String> = (1..)
        .zip(existing.lines())
        .filter_map(|(number, line)| Some((number, KeyLine::read(line)?)))
        // A staged key opens nothing.
        .filter(|(_, key)| key.primary().is_none() && key.tag != but && !key.tag.starts_with(PROBE_PREFIX))
        .map(|(number, key)| format!("line {number} of {}, by `ragon node unauthorize {}`", path.display(), key.tag))
        .collect();
    (!said.is_empty()).then(|| {
        format!("An SSH key paired by an earlier version, or by a machine that is no primary, stays until you remove it here: {}.", said.join("; "))
    })
}

/// The file text with a primary's key that may only prove which node answers; None when the key is
/// authorised in full already, which stays.
pub fn with_probe(existing: &str, public_key: &str, serve_command_for: &dyn Fn(&str) -> String) -> Result<Option<String>, String> {
    let tag = key_tag(public_key)?;
    if existing.lines().any(|line| has_tag(line, &tag)) {
        return Ok(None);
    }
    let probe = format!("{PROBE_PREFIX}{tag}");
    let line = authorized_line(public_key, &serve_command_for(&probe))?;
    let mut kept: Vec<&str> = existing.lines().filter(|l| !has_tag(l, &probe)).collect();
    kept.push(&line);
    Ok(Some(kept.join("\n") + "\n"))
}

/// The file text after the primary confirmed the membership, which it has saved: the probe line gives
/// way to the full one. A full line of an earlier pairing keeps what was added to it, but names its
/// primary from now on. None when it holds neither line, so that nothing is authorised which this node
/// did not stage.
pub fn with_probe_promoted(existing: &str, public_key: &str, serve_command_for: &dyn Fn(&str) -> String) -> Result<Option<String>, String> {
    let tag = key_tag(public_key)?;
    let primary = named_in(public_key);
    if existing.lines().any(|line| has_tag(line, &tag)) {
        let named = |line: &str| match (KeyLine::read(line), primary) {
            (Some(key), Some(primary)) if key.tag == tag && key.primary() != Some(primary) => key.naming(primary),
            _ => line.to_string(),
        };
        Ok(Some(existing.lines().map(|line| named(line) + "\n").collect()))
    } else if existing.lines().any(|line| has_tag(line, &format!("{PROBE_PREFIX}{tag}"))) {
        with_authorised(existing, public_key, serve_command_for).map(Some)
    } else {
        Ok(None)
    }
}

/// The file text after removing the line `tag` wrote, or None when no Ragon line carries it. A
/// line of the user's own that mentions the tag is never removed.
pub fn without_tag(existing: &str, tag: &str) -> Option<String> {
    if !is_tag(tag) {
        return None;
    }
    let lines: Vec<&str> = existing.lines().collect();
    let kept: Vec<&str> = lines.iter().copied().filter(|l| !has_tag(l, tag)).collect();
    if kept.len() == lines.len() {
        return None;
    }
    Some(if kept.is_empty() { String::new() } else { kept.join("\n") + "\n" })
}

/// `<home>/.ssh/authorized_keys`.
pub fn authorized_keys_path(home: &Path) -> PathBuf {
    home.join(AUTHORIZED_KEYS)
}

/// Writes `text` to `path` through a staging file, readable by the account only.
pub fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let staging = parent.join(format!(".{}.{}.tmp", path.file_name().and_then(|n| n.to_str()).unwrap_or("keys"), std::process::id()));
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&staging)?;
    let result = (|| {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        restrict(&staging)?;
        std::fs::rename(&staging, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&staging);
    }
    result
}

#[cfg(unix)]
fn restrict(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

/// Win32-OpenSSH with StrictModes refuses a key file others can write: inheritance is cut and the
/// account, SYSTEM and the administrators keep full control. The account is named by its token's
/// SID, never by `USERNAME`: a wrong or empty name (a service, a cleared environment) would cut a
/// non-administrator off the file it is about to rename into place.
#[cfg(windows)]
fn restrict(path: &Path) -> std::io::Result<()> {
    let sid = ragon_supervisor::windows_service::current_user_sid()?;
    let status = Command::new(ragon_safegit::programs::system("icacls.exe"))
        .arg(path)
        .args(["/inheritance:r", "/grant:r"])
        .arg(format!("*{sid}:F"))
        .args(["/grant:r", "*S-1-5-18:F", "/grant:r", "*S-1-5-32-544:F"])
        .stdout(Stdio::null())
        .status()?;
    if status.success() { Ok(()) } else { Err(std::io::Error::other("icacls refused the key file")) }
}

#[cfg(not(any(unix, windows)))]
fn restrict(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Held from reading `authorized_keys` to replacing it, so that two changes cannot undo each other.
/// The file is the one of `NodeServe.keys_lock` (node_serve.py), which every other writer takes.
fn keys_lock(path: &Path) -> std::io::Result<std::fs::File> {
    let parent = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    // Windows locks no file that is open only for appending.
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(parent.join(KEYS_LOCK))?;
    lock.lock()?;
    Ok(lock)
}

/// A missing key list is empty; a list we cannot read must be left alone.
fn read_key_list(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(format!("could not read {}: {error}", path.display())),
    }
}

/// The node half of `authorize`: puts the restricted line for `public_key` into `path`.
pub fn authorize(path: &Path, public_key: &str, serve_command_for: &dyn Fn(&str) -> String) -> Result<(), String> {
    let _lock = keys_lock(path).map_err(|e| e.to_string())?;
    let existing = read_key_list(path)?;
    let text = with_authorised(&existing, public_key, serve_command_for)?;
    write_private(path, &text).map_err(|e| e.to_string())
}

/// Authorises a primary's key for its first proof only: which node this is ([`with_probe`]).
pub fn stage(path: &Path, public_key: &str) -> Result<(), String> {
    let _lock = keys_lock(path).map_err(|e| e.to_string())?;
    let existing = read_key_list(path)?;
    match with_probe(&existing, public_key, &serve_command)? {
        Some(text) => write_private(path, &text).map_err(|e| e.to_string()),
        None => Ok(()),
    }
}

/// Authorises a staged key in full, once its primary confirmed the membership. The former primary's
/// goes in the same write when this node `follows` the new one, which is asked under the lock.
pub fn promote(path: &Path, public_key: &str, follows: impl FnOnce() -> Result<Option<String>, String>) -> Result<(), String> {
    let _lock = keys_lock(path).map_err(|e| e.to_string())?;
    let existing = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let text = with_probe_promoted(&existing, public_key, &serve_command)?.ok_or("the primary's key is no longer staged here")?;
    let text = with_former_ended(&text, &key_tag(public_key)?, follows).unwrap_or(text);
    if text == existing { Ok(()) } else { write_private(path, &text).map_err(|e| e.to_string()) }
}

/// Looks at Ragon's lines in the file at `path` under its lock; without a file there are none.
fn any_key(path: &Path, wanted: impl Fn(&KeyLine<'_>) -> bool) -> Result<bool, String> {
    let _lock = keys_lock(path).map_err(|e| e.to_string())?;
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text.lines().filter_map(KeyLine::read).any(|key| wanted(&key))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

/// Whether this key is authorised here, in full or staged.
pub fn holds(path: &Path, public_key: &str) -> Result<bool, String> {
    let tag = key_tag(public_key)?;
    any_key(path, |key| key.tag.strip_prefix(PROBE_PREFIX).unwrap_or(key.tag) == tag)
}

/// Whether a key authorised in full here is this primary's, or may be: its line names none.
pub fn lets_in(path: &Path, primary: &str) -> Result<bool, String> {
    any_key(path, |key| !key.tag.starts_with(PROBE_PREFIX) && key.primary().is_none_or(|named| named == primary))
}

/// The node half of `unpair`: true when a line was removed.
pub fn unauthorize(path: &Path, tag: &str) -> std::io::Result<bool> {
    if !is_tag(tag) {
        return Ok(false);
    }
    let _lock = keys_lock(path)?;
    let existing = match std::fs::read_to_string(path) {
        Ok(existing) => existing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let Some(text) = without_tag(&existing, tag) else {
        return Ok(false);
    };
    write_private(path, &text)?;
    Ok(true)
}

/// Removes the former primary's key once the followed one, whose key has this tag, asks for the node's
/// certificate. It asks after it has saved the pairing, and again every day; before that a pairing may
/// still fail, and take its own key back.
fn end_former(tag: &str) {
    let Some(path) = home().map(|home| authorized_keys_path(&home)) else { return };
    if !path.is_file() {
        return;
    }
    // Found before the lock: a Windows node may hand its files over to the service first.
    let files = node_files();
    if let Err(error) = end_former_in(&path, tag, || files.and_then(|files| files.follows())) {
        eprintln!("Could not remove the former primary's key: {error}");
    }
}

/// [`end_former`] in the file at `path`, where `follows` says whom this node follows. A primary's key is
/// written only after the pin that names it. So the pin is read (it takes no lock) while the keys are
/// held: read before, it can be out of date for a newer key.
fn end_former_in(path: &Path, tag: &str, follows: impl FnOnce() -> Result<Option<String>, String>) -> std::io::Result<()> {
    let _lock = keys_lock(path)?;
    let existing = std::fs::read_to_string(path)?;
    with_former_ended(&existing, tag, follows).map_or(Ok(()), |text| write_private(path, &text))
}

fn report_unpair(path: &Path, tag: &str) -> i32 {
    answer_unpair(path, tag, &mut std::io::stdout(), &mut std::io::stderr())
}

/// Unpairs and answers as node_serve.py does; a failed write is never taken for a missing key.
pub(crate) fn answer_unpair(path: &Path, tag: &str, out: &mut dyn std::io::Write, err: &mut dyn std::io::Write) -> i32 {
    unpair(path, tag, node_files, out, err)
}

/// [`answer_unpair`], where `files` finds the node's pin. When the primary it names is removing this
/// node, the pin goes first: after the key nothing could be asked for again. A staged key pinned
/// nothing. A service that is not running keeps the pin, and holds up nobody else's key.
pub(crate) fn unpair(path: &Path, tag: &str, files: impl FnOnce() -> Result<NodeFiles, String>, out: &mut dyn std::io::Write, err: &mut dyn std::io::Write) -> i32 {
    if !tag.starts_with(PROBE_PREFIX)
        && let Err(reason) = files().and_then(|files| match path.ancestors().nth(2) {
            Some(home) => files.leave_from(home),
            None => files.leave(),
        })
    {
        let _ = writeln!(err, "The pin of this node's primary was not looked at: {reason}");
    }
    match unauthorize(path, tag) {
        Ok(true) => {
            let _ = writeln!(out, "unpaired");
            0
        }
        Ok(false) => {
            let _ = writeln!(out, "no such key");
            1
        }
        Err(_) => {
            let _ = writeln!(err, "Could not update authorized_keys; retry unpair.");
            1
        }
    }
}

/// Whether a known-hosts line's first field names `alias`: as it is, or as `HashKnownHosts yes` (the
/// default on Debian and Ubuntu) makes ssh write it, `|1|<salt>|<HMAC-SHA1 of the name>`.
fn names_alias(field: &str, alias: &str) -> bool {
    let Some((salt, hash)) = field.strip_prefix("|1|").and_then(|f| f.split_once('|')) else {
        return field == alias;
    };
    let decode = |text: &str| base64::engine::general_purpose::STANDARD.decode(text).ok();
    let (Some(salt), Some(hash)) = (decode(salt), decode(hash)) else { return false };
    hmac::Hmac::<sha1::Sha1>::new_from_slice(&salt)
        .is_ok_and(|mac| mac.chain_update(alias).verify_slice(&hash).is_ok())
}

/// A known-hosts text without the lines that name `alias`.
pub(crate) fn without_alias(known_hosts: &str, alias: &str) -> String {
    known_hosts
        .lines()
        .filter(|l| !l.split_whitespace().next().is_some_and(|field| names_alias(field, alias)))
        .map(|l| format!("{l}\n"))
        .collect()
}

/// The host-key lines (`<type> <key>`) pinned under `alias` in a known-hosts text.
pub(crate) fn pinned(known_hosts: &str, alias: &str) -> Vec<String> {
    known_hosts
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            (f.len() >= 3 && names_alias(f[0], alias)).then(|| format!("{} {}", f[1], f[2]))
        })
        .collect()
}

/// What pinning a session's host keys does to the known-hosts text: `Ok(Some(new text))` writes,
/// `Ok(None)` is already pinned, `Err` is a different key than the one pinned before.
pub fn pin_host_keys(known_hosts: &str, node_id: &str, keys: &[String]) -> Result<Option<String>, String> {
    if keys.is_empty() {
        return Err("The provisioning session recorded no host key to pin.".into());
    }
    let alias = host_alias(node_id);
    let have = pinned(known_hosts, &alias);
    if !have.is_empty() {
        if have.iter().any(|k| keys.contains(k)) {
            return Ok(None);
        }
        return Err(format!(
            "The host key of {}… differs from the one pinned at an earlier pairing; refusing. If the machine was reinstalled, remove its pairing first: `ragon node unpair {node_id}`.",
            node_id.chars().take(8).collect::<String>()
        ));
    }
    let mut text = known_hosts.to_string();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    for key in keys {
        text.push_str(&format!("{alias} {key}\n"));
    }
    Ok(Some(text))
}

/// The options every connection to a paired node uses. It neither goes over a connection that the person
/// left open nor leaves its key in their agent, and so their own logins there never get the pairing key's
/// forced command, nor this one their shell.
pub fn ssh_options(key: &Path, known_hosts: &Path, node_id: &str, port: u16) -> Vec<String> {
    let mut args = identity_options(key);
    args.extend(["BatchMode=yes", "ControlPath=none", "AddKeysToAgent=no"].iter().flat_map(|option| ["-o".into(), option.to_string()]));
    args.extend(login_options(known_hosts, &host_alias(node_id), port, "yes"));
    args
}

/// The options of the person's own login while pairing, with whatever key or password they sign in there. It
/// names no key: a node that has the pairing key already would run that key's forced command (#1954).
pub fn login_options(known_hosts: &Path, alias: &str, port: u16, strict: &str) -> Vec<String> {
    let mut args = vec!["-p".into(), port.to_string()];
    let known = format!("UserKnownHostsFile={}", known_hosts.display());
    let options = [known, format!("HostKeyAlias={alias}"), format!("StrictHostKeyChecking={strict}"), "ConnectTimeout=10".into()];
    args.extend(options.into_iter().flat_map(|option| ["-o".into(), option]));
    args
}

/// Offers this one key and no other (many agent keys end a login with "Too many authentication failures").
pub fn identity_options(identity: &Path) -> Vec<String> {
    vec!["-i".into(), identity.display().to_string(), "-o".into(), "IdentitiesOnly=yes".into()]
}

/// Where the pairing key lives for `home`.
pub fn key_path(home: &Path) -> PathBuf {
    home.join(".ssh").join(KEY_NAME)
}

/// Creates the key pair on first use, and a missing `.pub` file from its private key; the public key's text,
/// or None when `ssh-keygen` failed. A private key that is there is never replaced: every paired node trusts it.
pub fn ensure_key(key: &Path) -> Option<String> {
    if let Some(text) = public_text(key) {
        return Some(text);
    }
    let folder = key.parent()?;
    std::fs::create_dir_all(folder).ok()?;
    // One caller at a time, `NodePairing.ensure_key` (Python) included, which locks the same file.
    let held = folder.join(format!(".{KEY_NAME}.lock"));
    let held = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(held).ok()?;
    held.lock().ok()?;
    public_text(key).or_else(|| make_key(key, folder))
}

/// The text of the `.pub` file beside a private key that is there; None unless its key is whole.
fn public_text(key: &Path) -> Option<String> {
    let text = key.is_file().then(|| std::fs::read_to_string(format!("{}.pub", key.display())).ok()).flatten()?;
    let mut fields = text.split_whitespace();
    let (kind, data) = (fields.next()?, fields.next()?);
    whole_key(kind, data).then(|| text.trim().to_string())
}

/// Whether `data` holds the whole key of type `kind`: an SSH key is a row of strings, each behind its
/// length, the type first, so a cut one does not add up.
fn whole_key(kind: &str, data: &str) -> bool {
    let Ok(data) = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data) else { return false };
    let (mut rest, mut parts) = (data.as_slice(), Vec::new());
    while let Some((length, more)) = rest.split_first_chunk::<4>() {
        let Some((part, more)) = more.split_at_checked(u32::from_be_bytes(*length) as usize) else { return false };
        parts.push(part);
        rest = more;
    }
    rest.is_empty() && parts.len() >= 2 && parts.first() == Some(&kind.as_bytes())
}

/// Makes what is missing of the pair in a folder of its own and moves it in whole. The caller holds the lock.
fn make_key(key: &Path, folder: &Path) -> Option<String> {
    let public = PathBuf::from(format!("{}.pub", key.display()));
    let made = tempfile::Builder::new().prefix(&format!(".{KEY_NAME}.")).tempdir_in(folder).ok()?;
    let made_key = made.path().join(KEY_NAME);
    let made_public = made.path().join(format!("{KEY_NAME}.pub"));
    if key.is_file() {
        // An empty passphrase: a key that has one fails here instead of asking for it.
        let shown = ragon_safegit::programs::start("ssh-keygen").args(["-y", "-P", "", "-f"]).arg(key).output().ok()?;
        let text = String::from_utf8(shown.stdout).ok()?;
        let mut fields = text.split_whitespace();
        let (true, Some(kind), Some(data)) = (shown.status.success(), fields.next(), fields.next()) else {
            return None;
        };
        std::fs::write(&made_public, format!("{kind} {data} {KEY_COMMENT}\n")).ok()?;
    } else {
        // An old public file that stays would answer for the new key: then no key is made.
        match std::fs::remove_file(&public) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return None,
            _ => {}
        }
        let ok = ragon_safegit::programs::start("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", KEY_COMMENT, "-f"])
            .arg(&made_key)
            .stdout(Stdio::null())
            .status()
            .ok()?
            .success();
        if !ok {
            return None;
        }
        std::fs::rename(&made_key, key).ok()?;
    }
    std::fs::rename(&made_public, &public).ok()?;
    public_text(key)
}

/// What the `info` request answered, reduced to the id it reports.
pub fn reported_node(info_json: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(info_json).ok()?;
    value.get("node")?.as_str().map(str::to_string)
}

/// The record kept per paired node (never an address).
pub fn record_json(node: &str, name: &str, user: &str, ssh_port: u16) -> serde_json::Value {
    serde_json::json!({"node": node, "name": name, "user": user, "ssh_port": ssh_port})
}

pub(crate) fn home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).filter(|p| !p.as_os_str().is_empty())
}

pub(crate) fn nodes_dir(home: &Path) -> PathBuf {
    home.join(".config").join("dreamference").join("nodes")
}

/// The forced command for `exe`: `<exe> node serve-job --key <tag>`. sshd hands it to the account's
/// shell (cmd or PowerShell on Windows, the login shell elsewhere), and no quoting reads the same in
/// all of them, so the path may hold only letters, digits and `:\\/._-`: a path with a space (the
/// Windows `Program Files`) is refused here rather than written into a line that would not run.
pub fn forced_command(exe: &str, tag: &str) -> Result<String, String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, ':' | '\\' | '/' | '.' | '_' | '-');
    if exe.is_empty() || !exe.chars().all(plain) {
        return Err(format!("Ragon's path {exe:?} cannot be a forced command (only letters, digits and :\\/._- run unquoted in every shell); install it where the path has no space."));
    }
    if !is_tag(tag) {
        return Err("not a key tag".into());
    }
    Ok(format!("{exe} node serve-job --key {tag}"))
}

/// The node's own forced command: this executable by its full path, `node serve-job --key <tag>`. sshd's
/// login shell would look any other name up again, so without that path no key is authorised.
fn serve_command(tag: &str) -> String {
    serve_command_of(std::env::current_exe(), tag)
}

fn serve_command_of(own: std::io::Result<PathBuf>, tag: &str) -> String {
    let exe = own.map_err(|e| format!("Ragon cannot tell which program it is ({e}), so no key is authorised."));
    let exe = exe.and_then(|exe| match ragon_safegit::programs::is_full(&exe) {
        true => Ok(exe.display().to_string()),
        false => Err(format!("{} is not the full path of Ragon, so no key is authorised.", exe.display())),
    });
    // An unusable path gives a line `authorized_line` refuses (it ends in a backslash), never a
    // command that runs something else.
    exe.and_then(|exe| forced_command(&exe, tag)).unwrap_or_else(|e| {
        eprintln!("{e}");
        "\\".into()
    })
}

/// Splits an `SSH_ORIGINAL_COMMAND` as a POSIX shell would (the sender quotes with `shlex.quote`):
/// single quotes, double quotes with `\\` escapes, backslash outside quotes. None when a quote is
/// left open, so a half request is refused rather than guessed.
pub fn split_request(request: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = request.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | '\n' => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        other => word.push(other),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            e @ ('"' | '\\' | '$' | '`') => word.push(e),
                            '\n' => {}
                            other => {
                                word.push('\\');
                                word.push(other);
                            }
                        },
                        other => word.push(other),
                    }
                }
            }
            '\\' => {
                in_word = true;
                match chars.next()? {
                    '\n' => {}
                    other => word.push(other),
                }
            }
            other => {
                in_word = true;
                word.push(other);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Some(words)
}

/// What a paired key's request is, once it passed the allow-list.
#[derive(Debug, PartialEq, Eq)]
pub enum Served {
    /// `info`: the node's id and name, as JSON.
    Info,
    /// `certificate-read` and `certificate-install`: the node's half of its cluster certificate
    /// (ragon_remote_node::cluster_certificate).
    Certificate(String),
    /// `unpair`: remove the connecting key's own line.
    Unpair,
    /// `status`, `start`, `stop` and the job operations: `ragon server <these words>` on this node
    /// (the supervisor's, which checks a job's id and request itself).
    Server(Vec<String>),
    /// A Night Shift hand-over (`night-submit`, `night-status`, `night-cancel`, `night-fetched`,
    /// with its one argument): served by night_node.rs on a Windows node; elsewhere answered with
    /// [`NIGHT_REFUSAL`] as the JSON error the sender reads, so its task fails with that reason
    /// instead of waiting for a node that will never work it.
    Night(Vec<String>),
    /// `model-receive <key> <bytes>`: a model's cache folders as a tar on standard input
    /// (`ragon-admin node sync-model`), received into the Windows node's models folder by
    /// ragon_supervisor::model_inbox; elsewhere refused with [`MODEL_REFUSAL`].
    Model(String, String),
    /// Inventory of verified files available for a model copy.
    ModelHave(String),
    /// `model-sync-version <key>` (probe) and `model-sync-v2 <key>`: the verified-file transfer
    /// (node_model_transfer.rs); a sender falls back to `model-have`/`model-receive` when refused.
    ModelTransfer { key: String, probe: bool },
    /// `advisor-probe <bytes>`, `advisor-key`, `advisor-status`, `advisor-record`: about this box's half
    /// of an Advisor pair (ragon_supervisor::advisor_answers). Refused as any unknown request while no
    /// setup offers one here, and always on a node other than a Windows one.
    Advisor(Vec<String>),
}

/// Why a node other than a Linux or Windows one (the Mac node) takes no Night Shift task from
/// another machine: nothing there works them.
pub const NIGHT_REFUSAL: &str = "Night Shift does not take tasks from other machines on this node in this version; \
run the task on a Linux or Windows node, or here with `ragon night add` and `ragon night run`.";

/// What a node without the receiver says to `model-receive` (exit 2, a refusal).
pub const MODEL_REFUSAL: &str = "This node does not receive model copies in this version; \
copy the model's folders by hand (see the node's install notes).";

/// The operations a paired key may ask for and how each is carried out; None refuses. Arguments
/// are passed as words, never through a shell, and none may look like an option.
pub fn route(words: &[String]) -> Option<Served> {
    let (operation, arguments) = words.split_first()?;
    let word = |w: &String| !w.is_empty() && !w.starts_with('-') && w.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '='));
    match (operation.as_str(), arguments) {
        ("info", []) => Some(Served::Info),
        _ if ragon_supervisor::advisor_answers::is_request(words) => Some(Served::Advisor(words.to_vec())),
        (op, []) if cluster_certificate::OPERATIONS.contains(&op) => Some(Served::Certificate(operation.clone())),
        ("model-sync-version" | "model-sync-v2", [key]) if word(key) => Some(Served::ModelTransfer {
            key: key.clone(), probe: operation == "model-sync-version",
        }),
        ("unpair", []) => Some(Served::Unpair),
        ("status" | "start" | "stop", []) => Some(Served::Server(vec![operation.clone()])),
        ("night-submit" | "night-status" | "night-cancel" | "night-fetched", [_]) => Some(Served::Night(words.to_vec())),
        ("model-have", [key]) if word(key) => Some(Served::ModelHave(key.clone())),
        ("model-receive", [key, size]) if word(key) && !size.is_empty() && size.bytes().all(|b| b.is_ascii_digit()) => {
            Some(Served::Model(key.clone(), size.clone()))
        }
        (op, args) if JOB_OPERATIONS.contains(&op) && args.len() <= 2 && args.iter().all(word) => Some(Served::Server(words.to_vec())),
        // `git push` and `git fetch` of a job repository (the job's commit, a Night Shift task's
        // base, the result branch): git names it as `'/jobs/<name>.git'`; the supervisor checks
        // the path again and maps it to the jobs folder.
        (op, [path]) if ragon_supervisor::job_cli::GIT_SERVICES.contains(&op) && ragon_supervisor::job_cli::job_repo_slug(path).is_some() => {
            Some(Served::Server(words.to_vec()))
        }
        _ => None,
    }
}

/// The job operations the sender asks a node for (`NodeJobSender`), served by `ragon server`.
pub const JOB_OPERATIONS: [&str; 6] = ["job-submit", "job-list", "job-logs", "job-fetched", "job-cancel", "job-out"];

/// What the node says to a request it does not carry out.
pub const REFUSAL: &str = "ragon node serve-job: this key may only ask for Ragon node operations \
(info, status, start, stop, unpair, certificate-read, certificate-install, the jobs' and git's push and fetch of jobs/<name>.git).";

/// The tag in the forced command's own arguments: `serve-job --key <tag>`.
pub fn serve_key(args: &[String]) -> Option<&str> {
    match args {
        [cmd, flag, tag] if cmd == "serve-job" && flag == "--key" && is_tag(tag) => Some(tag),
        _ => None,
    }
}

/// What a primary's key gets before its membership is confirmed (node_serve.py does the same): the
/// node's id, its own removal, and a refusal of everything else. None for a key authorised in full,
/// whose request the caller then serves.
pub fn answer_probe(
    args: &[String],
    request: &str,
    node: Option<&str>,
    keys: Option<&Path>,
    out: &mut dyn std::io::Write,
    err: &mut dyn std::io::Write,
) -> Option<i32> {
    let tag = serve_key(args).filter(|tag| tag.starts_with(PROBE_PREFIX))?;
    Some(match (split_request(request).and_then(|words| route(&words)), node, keys) {
        (Some(Served::Info), Some(node), _) => {
            let _ = writeln!(out, "{}", serde_json::json!({ "node": node }));
            0
        }
        (Some(Served::Unpair), _, Some(keys)) => answer_unpair(keys, tag, out, err),
        _ => {
            let _ = writeln!(err, "{REFUSAL}");
            2
        }
    })
}

/// [`answer_probe`] for this machine; every forced command asks it before anything else.
pub fn serve_probe(args: &[String], request: &str) -> Option<i32> {
    let keys = home().map(|home| authorized_keys_path(&home));
    answer_probe(args, request, own_node_id().as_deref(), keys.as_deref(), &mut std::io::stdout(), &mut std::io::stderr())
}

/// The `info` answer: the keys the sender reads (`node`, `name`), the rest as the Linux node's,
/// unknown ones null (a Windows node has no lingering: its jobs run under the service).
/// `follows` is the id of the primary in this node's pin; it is empty when there is no pin, or one
/// from before the id was kept, and the primary then asks for a new pairing.
pub fn info_json(node: &str, name: &str, user: &str, version: &str, model_port: u16, follows: Option<&str>) -> serde_json::Value {
    serde_json::json!({
        "node": node, "name": name, "user": user, "version": version, "linger": null,
        "model_port": model_port, "mem_available": null, "mem_total": null, "runner": null,
        "follows": follows.unwrap_or_default(),
    })
}

/// This node's id, or None when it is not a node (no id file, or an empty one).
pub(crate) fn own_node_id() -> Option<String> {
    let read = |path: PathBuf| {
        let id = std::fs::read_to_string(path).ok()?.trim().to_string();
        is_node_id(&id).then_some(id)
    };
    // A Mac node advertises the id in its daemon's home (install.sh `mac_node_id`), so that is the
    // id a pairing looks for; the account that is logged in to has one only on other nodes.
    #[cfg(target_os = "macos")]
    if let Some(id) = read(Path::new(ragon_supervisor::macos_launchd::NODE_HOME).join(".config/dreamference/node-id")) {
        return Some(id);
    }
    read(ragon_node_locator::node_id_file()?)
}

fn host_name() -> String {
    ragon_supervisor::host::host_name().unwrap_or_else(|| "node".into())
}

fn user_name() -> String {
    std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).unwrap_or_default()
}

/// `ragon node id`: the id, then the host name, one per line (what the sender reads as
/// `node id && hostname` from a Linux node, in one command every shell runs).
pub fn run_id() -> i32 {
    match own_node_id() {
        Some(id) => {
            println!("{id}\n{}", host_name());
            0
        }
        None => {
            eprintln!("This machine is not a Ragon node (no node id).");
            1
        }
    }
}

/// `ragon node serve-job --key <tag>`: the forced command of every paired key. sshd starts it
/// whatever the client asked, with the request in `SSH_ORIGINAL_COMMAND`.
pub fn run_serve_job(args: &[String]) -> i32 {
    let Some(tag) = serve_key(args) else {
        eprintln!("{REFUSAL}");
        return 2;
    };
    let request = std::env::var("SSH_ORIGINAL_COMMAND").unwrap_or_default();
    if let Some(code) = serve_probe(args, &request) {
        return code;
    }
    let Some(served) = split_request(&request).and_then(|words| route(&words)) else {
        eprintln!("{REFUSAL}");
        return 2;
    };
    match served {
        Served::ModelTransfer { key, probe } => crate::node_model_transfer::receive_windows(&key, tag, probe),
        Served::Info => serve_info(),
        Served::Certificate(operation) => serve_certificate(&operation, tag),
        Served::Unpair => {
            let Some(home) = home() else {
                eprintln!("Could not locate authorized_keys; retry unpair.");
                return 1;
            };
            report_unpair(&authorized_keys_path(&home), tag)
        }
        Served::Night(words) => serve_night(&words),
        Served::Advisor(words) => serve_advisor(&words, tag),
        Served::Model(key, size) => serve_model(&key, Some(&size)),
        Served::ModelHave(key) => serve_model(&key, None),
        Served::Server(words) => {
            let Ok(exe) = std::env::current_exe() else { return 1 };
            run_server(&exe, &words)
        }
    }
}

/// `ragon server <words>` for another machine; its exit code.
pub(crate) fn run_server(ragon: &Path, words: &[String]) -> i32 {
    // Asked by another machine: this one's notice about its own settings is not for it.
    Command::new(ragon).arg("server").args(words).env("DREAMFERENCE_AGENT", "codex").status().ok().and_then(|s| s.code()).unwrap_or(1)
}

/// Answers the other half of an Advisor pair, or refuses like any request that is none.
fn serve_advisor(words: &[String], tag: &str) -> i32 {
    use ragon_supervisor::advisor_answers;

    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    advisor_answers::folder().and_then(|folder| advisor_answers::serve(&folder, words, tag, &advisor_answers::since_boot, &mut out, &mut err)).unwrap_or_else(|| {
        eprintln!("{REFUSAL}");
        2
    })
}

/// `ragon node advisor-stage ...`: this box's half of the Advisor pair, for the service manager alone.
#[cfg(windows)]
fn run_advisor_stage(words: &[String]) -> i32 {
    use ragon_supervisor::{advisor_answers, advisor_stage, windows_service};

    let words = words.to_vec();
    let body = move |stop: std::sync::Arc<std::sync::atomic::AtomicBool>| match advisor_answers::folder() {
        Some(folder) => advisor_stage::run(&folder, &words, (advisor_stage::LINK_PORT, advisor_stage::FRONT_PORT), &find_half, &stop),
        None => 1,
    };
    windows_service::run_as_service(advisor_stage::SERVICE, Box::new(body)).unwrap_or_else(|e| {
        eprintln!("ragon node advisor-stage is started by the service {}: {e}", advisor_stage::SERVICE);
        1
    })
}

#[cfg(not(windows))]
fn run_advisor_stage(_: &[String]) -> i32 {
    eprintln!("ragon node advisor-stage runs on Windows only.");
    2
}

/// Where the other half's box is now: as it advertises itself, or else by its name.
#[cfg(windows)]
fn find_half(stage: &ragon_supervisor::advisor_stage::Stage) -> Option<String> {
    use crate::node::Browser as _;
    use std::net::ToSocketAddrs as _;

    let wanted = ragon_node_locator::Node { node: stage.node.clone(), name: stage.peer.clone(), ..Default::default() };
    let advertised = crate::node::MdnsBrowser.browse(Some(&wanted)).into_iter().find(|advert| advert.node.node == stage.node);
    advertised.map(|advert| advert.node.address).filter(|address| !address.is_empty()).or_else(|| {
        let named = (stage.peer.as_str(), ragon_supervisor::advisor_stage::LINK_PORT).to_socket_addrs().ok()?;
        named.map(|address| address.ip()).find(std::net::IpAddr::is_ipv4).map(|ip| ip.to_string())
    })
}

/// The two requests a pairing itself needs, which a Mac node's forced command (node_job_macos.rs)
/// answers here too; None for any other request.
pub fn serve_pairing(args: &[String], request: &str) -> Option<i32> {
    match split_request(request).and_then(|words| route(&words))? {
        Served::Info => Some(serve_info()),
        Served::Certificate(operation) => Some(serve_certificate(&operation, serve_key(args).unwrap_or_default())),
        _ => None,
    }
}

/// What `info` answers for the node `id`. A service that does not say whom the node follows is no
/// reason to answer nothing: a sender that is no primary needs only the rest. The reason is told on
/// standard error, and the empty `follows` lets a primary take the node for one that has no pin.
fn info_of(id: &str, files: Result<NodeFiles, String>) -> serde_json::Value {
    let follows = files.and_then(|files| files.follows()).unwrap_or_else(|reason| {
        eprintln!("This node cannot say which primary it follows: {reason}");
        None
    });
    info_json(id, &host_name(), &user_name(), env!("CARGO_PKG_VERSION"), ragon_node_locator::DEFAULT_MODEL_PORT, follows.as_deref())
}

fn serve_info() -> i32 {
    match own_node_id() {
        Some(id) => {
            println!("{}", info_of(&id, node_files()));
            0
        }
        None => {
            eprintln!("This machine is not a Ragon node (no node id).");
            1
        }
    }
}

/// The key, certificate and pin of the node this account pairs: with the installed service, when that
/// has an account of its own, else in this account's home. A service that cannot be looked up is an
/// error, never the home instead: what is written there is read by nobody.
///
/// A Windows node paired before its service kept these files has them in the profile of the paired
/// account, which alone can read them: the first of its commands hands them over.
pub(crate) fn node_files() -> Result<NodeFiles, String> {
    let Some(InstalledNode { service, .. }) = InstalledNode::find()? else {
        return home().map(|home| NodeFiles::Own(home, own_node_id())).ok_or_else(|| "no profile directory".into());
    };
    if cfg!(windows)
        && let Some(home) = home()
    {
        match service.take_over(&home) {
            Ok(said) if said.is_empty() => {}
            Ok(refused) => eprintln!("The earlier cluster certificate was not taken over; the primary sends another: {refused}"),
            Err(reason) => eprintln!("The earlier pairing was not taken over: {reason}"),
        }
    }
    Ok(NodeFiles::Service(service))
}

/// Answers the certificate operation of the primary whose pairing key is `tag`.
fn serve_certificate(operation: &str, tag: &str) -> i32 {
    after_former(|| end_former(tag), |began| certificate_answer(operation, began))
}

/// Ends the former primary's keys, then `serve`s with the time at which the command began: the wait
/// for the lock of the keys is a part of what the primary waits for (#1902).
fn after_former<T>(end_former: impl FnOnce(), serve: impl FnOnce(Instant) -> T) -> T {
    let began = Instant::now();
    end_former();
    serve(began)
}

fn certificate_answer(operation: &str, began: Instant) -> i32 {
    match node_files() {
        Ok(files) => {
            let (mut source, mut out, mut err) = (std::io::stdin(), std::io::stdout(), std::io::stderr());
            serve_and_name(operation, &files, began, &mut source, &mut out, &mut err, still_open)
        }
        Err(reason) => {
            eprintln!("{reason}");
            1
        }
    }
}

/// The primary gives the whole command 60 s (`NODE_TIMEOUT_S`, dreamference/node/node_certificate.py).
const PRIMARY_WAITS: Duration = Duration::from_secs(50);
/// For everything that follows an installed certificate, together: it only says which web servers to
/// restart. A closed server looks for its primary on the network before it answers.
const AFTERWARDS: Duration = Duration::from_secs(12);

/// Answers the certificate operation, and after an installed certificate names the web servers that
/// did not close: the primary passes these lines on to the person who pairs. `open` gets the time that
/// is left for it since the command `began`. Whether the node is paired now is what the primary sent:
/// asking the service again could take longer than the primary waits, for a pairing that worked.
fn serve_and_name(
    operation: &str,
    files: &NodeFiles,
    began: Instant,
    source: &mut dyn Read,
    out: &mut dyn Write,
    err: &mut dyn Write,
    open: impl FnOnce(Duration) -> Vec<String>,
) -> i32 {
    if operation != cluster_certificate::INSTALL_OPERATION {
        return files.serve(operation, source, out, err);
    }
    let mut sent = Vec::new();
    if let Err(error) = source.take(cluster_certificate::MAX_BYTES).read_to_end(&mut sent) {
        let _ = writeln!(err, "The certificate was not installed: {error}");
        return 1;
    }
    let code = files.serve(operation, &mut sent.as_slice(), out, err);
    if code == 0 && brings_a_certificate(&sent) {
        for line in open(PRIMARY_WAITS.saturating_sub(began.elapsed()).min(AFTERWARDS)) {
            let _ = writeln!(err, "{line}");
        }
    }
    code
}

/// Whether this installation pairs the node; the primary takes a certificate back with an empty one.
fn brings_a_certificate(sent: &[u8]) -> bool {
    let sent: serde_json::Value = serde_json::from_slice(sent).unwrap_or_default();
    sent["certificate"].as_str().is_some_and(|certificate| !certificate.is_empty())
}

/// After a request that ended well: what `open` says of this machine's web servers when the node is
/// paired. The question whether it is and `open` share one limit. `joined`: the primary's key was let
/// in just now, so a service that fails to say it is told to the person too.
pub(crate) fn open_when_paired(files: &NodeFiles, joined: bool, within: Duration, open: impl FnOnce(Duration) -> Vec<String>) -> Vec<String> {
    let until = Instant::now() + within;
    let files = files.clone();
    let (tell, told) = std::sync::mpsc::channel();
    // Not waited for: one that hangs ends with the command.
    std::thread::spawn(move || tell.send(files.certified()));
    match told.recv_timeout(within) {
        Ok(Ok(true)) => open(until.saturating_duration_since(Instant::now())),
        Ok(Ok(false)) => Vec::new(),
        Ok(Err(_)) if !joined => Vec::new(),
        _ => vec!["⚠️ The node's service did not say whether this node is paired, so its web servers were not checked. If it is paired, restart each `ragon web` that was started before the last update.".into()],
    }
}

/// The same for [`still_open`], within the time for everything that follows a pairing.
pub(crate) fn still_open_when_paired(files: &NodeFiles, joined: bool) -> Vec<String> {
    open_when_paired(files, joined, AFTERWARDS, still_open)
}

/// A line for each web server of this machine that did not close ([`ragon_web_server::old_servers`]).
fn still_open(within: Duration) -> Vec<String> {
    let home = ragon_airgapped::codex_home().unwrap_or_default();
    ragon_web_server::old_servers::open_here(&ragon_web_server::auth::state_dir(&home), within)
}

/// `model-receive <key> <bytes>`: the copy on standard input, into the service's models folder
/// once the service has taken it in. Exit 0 with one JSON line, 1 when the copy failed, 2 when it
/// was refused, as the Linux node's receiver.
fn serve_model(key: &str, size: Option<&str>) -> i32 {
    #[cfg(windows)]
    {
        use ragon_supervisor::model_inbox::{self, Wanted};
        let registry = crate::model_registry::ModelRegistry::bundled();
        let wanted: Option<Vec<Wanted>> = registry
            .ok()
            .and_then(|r| r.sync_folders(key))
            .map(|folders| folders.into_iter().map(|(repo, revision)| Wanted { repo, revision }).collect());
        let jobs = ragon_supervisor::job_cli::default_jobs_dir();
        let Some(size) = size else {
            let Some(wanted) = wanted else {
                eprintln!("Unknown model key {key:?}");
                return 2;
            };
            println!("{}", serde_json::json!({"have": model_inbox::model_have(&jobs, key, &wanted)}));
            return 0;
        };
        let answer = model_inbox::serve_receive(
            &jobs,
            key,
            size,
            wanted.as_deref(),
            model_inbox::free_space(&jobs),
            std::io::stdin().lock(),
            &|dir| model_inbox::make_private_dir(dir, ragon_supervisor::cli::DEFAULT_SERVICE_NAME),
            model_inbox::ADOPT_WAIT,
        );
        if answer.code == 0 {
            println!("{}", answer.line);
        } else {
            eprintln!("{}", answer.line);
        }
        answer.code
    }
    #[cfg(not(windows))]
    {
        let _ = (key, size);
        eprintln!("❌ {MODEL_REFUSAL}");
        2
    }
}

/// A Night Shift request: the one JSON line the sender reads, and the exit code.
fn serve_night(words: &[String]) -> i32 {
    #[cfg(windows)]
    {
        let places = crate::night_node::Places::node();
        let words = match crate::night_node::with_input(words, &mut std::io::stdin()) {
            Ok(words) => words,
            Err(error) => {
                println!("{}", serde_json::json!({ "error": error }));
                return 2;
            }
        };
        match crate::night_node::serve(&places, &words[0], &words[1..], chrono::Local::now()) {
            Some((code, reply)) => {
                println!("{reply}");
                code
            }
            None => {
                eprintln!("{REFUSAL}");
                2
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = words;
        println!("{}", serde_json::json!({ "error": NIGHT_REFUSAL }));
        2
    }
}

/// `ragon node authorize` (public key on stdin) and `ragon node unauthorize <tag>`: the node half.
pub fn run_node_side(args: &[String]) -> i32 {
    // Before anything of a profile is looked at: the service's account has none to speak of.
    if let Some((_, words)) = args.split_first().filter(|(cmd, _)| *cmd == "advisor-stage") {
        return run_advisor_stage(words);
    }
    let Some(home) = home() else {
        eprintln!("no profile directory");
        return 1;
    };
    let path = authorized_keys_path(&home);
    match args {
        [cmd] if cmd == "authorize" => {
            let mut key = String::new();
            let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut key);
            // A primary's key says whom this node follows from now on; checked before the key counts.
            let mut refused_key = None;
            let grant = || authorize(&path, &key, &serve_command).inspect_err(|error| refused_key = Some(error.clone()));
            let pinned = node_files().and_then(|files| files.keep(&key, grant));
            let staying = || staying_keys(&std::fs::read_to_string(&path).unwrap_or_default(), &path, &key).filter(|_| named_in(&key).is_some());
            match (pinned, refused_key) {
                (Ok(()), _) => {
                    println!("Authorised for Ragon node operations only ({}).", path.display());
                    staying().inspect(|staying| println!("{staying}"));
                    0
                }
                (Err(_), Some(e)) => {
                    println!("{e}");
                    1
                }
                (Err(reason), None) => {
                    eprintln!("❌ {reason}");
                    staying().inspect(|staying| eprintln!("{staying}"));
                    1
                }
            }
        }
        [cmd] if cmd == "id" => run_id(),
        [cmd, ..] if cmd == "serve-job" => run_serve_job(args),
        [cmd, tag] if cmd == "unauthorize" => report_unpair(&path, tag),
        _ => 2,
    }
}

/// What a client asks a node over its first login: (the command that prints the node id and its
/// name, the command that authorises the key). A Linux node has `ragon-admin` (its `ragon node id`
/// is Usage there). An installed Mac node has none there and answers by its own `ragon`, which is named
/// by its path: sshd on a Mac gives a command `/usr/bin:/bin:/usr/sbin:/sbin` and nothing of the user's.
/// Only a machine that says it is a Mac is asked there.
/// Both are one command, because each command is a login that may ask for the password again, and fish
/// reads them as sh does. A Windows node answers `ragon node` itself.
const PAIR_REMOTE_COMMANDS: [(&str, &str); 2] = [
    (
        "uname | grep -q Darwin && test ! -x \"$HOME/.local/share/dreamference/venv/bin/ragon-admin\" && exec /usr/local/lib/ragon/bin/ragon node id; \
\"$HOME/.local/share/dreamference/venv/bin/ragon-admin\" node id && hostname",
        "uname | grep -q Darwin && test ! -x \"$HOME/.local/share/dreamference/venv/bin/ragon-admin\" && exec /usr/local/lib/ragon/bin/ragon node authorize; \
\"$HOME/.local/share/dreamference/venv/bin/ragon-admin\" node authorize",
    ),
    ("ragon node id", "ragon node authorize"),
];

/// The node id and name a `node id` answer carries (two words, the first a node id).
fn parse_node_answer(text: &str) -> Option<(String, String)> {
    let mut words = text.split_whitespace();
    let (id, name) = (words.next()?, words.next()?);
    is_node_id(id).then(|| (id.to_string(), name.to_string()))
}

/// Sends the key and checks that the node answers through it. The attempt is on record from before the
/// key is sent until the node has given it back, however either of them ends.
fn authorize_and_confirm(mut attempt: Attempt<'_>, public: &str, login: impl FnOnce() -> Given) -> std::io::Result<bool> {
    if let Err(error) = attempt.records.publish_provisional(&mut attempt.record) {
        if attempt.earlier.is_none() {
            let _ = attempt.records.drop_pairing(attempt.record["node"].as_str().unwrap_or_default());
        }
        return Err(error);
    }
    let authorized = send_key(login(), public);
    if authorized.code != 0 {
        attempt.unauthorized(&authorized)?;
        return Ok(false);
    }
    // Key login only, nothing to type: bounded, so a login that never closes cannot hold `pair`.
    let check = (attempt.ask)("info", PAIR_CHECK_TIMEOUT);
    if check.code != 0 || reported_node(&check.stdout).as_deref() != attempt.record["node"].as_str() {
        eprintln!("{} did not answer through the new key.", attempt.record["name"].as_str().unwrap_or_default());
        attempt.unconfirmed()?;
        return Ok(false);
    }
    attempt.records.publish(&attempt.record).inspect_err(|_| attempt.say_kept())?;
    Ok(true)
}

/// Runs the login that authorises the key. What it says is passed on as it comes, and read: whether the
/// node may have the key depends on it. ssh asks for the password on the terminal itself.
fn send_key(mut login: Given, public: &str) -> Reply {
    let mut child = match login.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
        Ok(child) => child,
        // Nothing was sent.
        Err(error) => return Reply { code: 1, stdout: String::new(), stderr: error.to_string() },
    };
    let said = child.stdout.take().map(|pipe| passed_on(pipe, std::io::stdout()));
    let told = child.stderr.take().map(|pipe| passed_on(pipe, std::io::stderr()));
    if let Some(mut stdin) = child.stdin.take() {
        let _ = std::io::Write::write_all(&mut stdin, format!("{public}\n").as_bytes());
    }
    let code = crate::night_send::wait_bounded(child, AUTHORIZE_TIMEOUT).ok().and_then(|output| output.status.code());
    // A connection that ssh leaves open for later logins may hold the pipes, so their end is not awaited.
    let whole = |read: Option<Receiver<Vec<u8>>>| {
        let mut bytes = Vec::new();
        while let Some(more) = read.as_ref().and_then(|read| read.recv_timeout(std::time::Duration::from_secs(1)).ok()) {
            bytes.extend(more);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    };
    Reply { code: code.unwrap_or(crate::night_send::SSH_FAILED), stdout: whole(said), stderr: whole(told) }
}

/// Copies `pipe` to `shown` as it comes; each piece can be received too.
fn passed_on(mut pipe: impl std::io::Read + Send + 'static, mut shown: impl std::io::Write + Send + 'static) -> Receiver<Vec<u8>> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = [0; 4096];
        while let Ok(read @ 1..) = pipe.read(&mut buffer) {
            let _ = shown.write_all(&buffer[..read]).and_then(|()| shown.flush());
            let _ = sender.send(buffer[..read].to_vec());
        }
    });
    receiver
}

/// Asks the node behind `target` (`user@host`) for one operation, over the pairing key.
pub(crate) fn ask(home: &Path, target: &str, node: &str, port: u16, request: &str, timeout: std::time::Duration) -> Reply {
    let output = ragon_safegit::programs::start("ssh")
        .args(ssh_options(&key_path(home), &nodes_dir(home).join("known_hosts"), node, port))
        .arg("-n")
        .arg(target)
        .arg(request)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|child| crate::night_send::wait_bounded(child, timeout));
    crate::night_send::reply_of(output)
}

/// `word` as a person types it in a shell of this machine.
fn shell_word(word: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "@._-:%+/".contains(c) || (cfg!(windows) && c == '\\');
    if word.chars().all(plain) {
        word.to_string()
    } else if cfg!(windows) {
        format!("\"{word}\"")
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// `ragon node pair <user@host> [port]`: the sender half, over the real protocol. The node's
/// password is asked once, by ssh itself, on the terminal.
pub fn run_pair(target: &str, port: u16) -> i32 {
    let Some(home) = home() else { return 1 };
    let Some((user, host)) = target.split_once('@') else {
        eprintln!("Usage: ragon node pair <user@host> [port]");
        return 2;
    };
    let Some(public) = ensure_key(&key_path(&home)) else {
        eprintln!("ssh-keygen could not create the pairing key.");
        return 1;
    };
    let known = nodes_dir(&home).join("known_hosts");
    let _ = std::fs::create_dir_all(nodes_dir(&home));
    let records = Records::new(&home);
    // An attempt that stopped halfway leaves its pending key, perhaps another machine's: it pins nothing.
    if let Err(e) = records.drop_pending_pin() {
        eprintln!("{e}");
        return 1;
    }
    // One login: its id and name, then the authorisation, the host key pinned by the first. A
    // Linux or Mac node answers through its `ragon-admin`; a Windows node (no ragon-admin) through
    // its own `ragon node`. Each is tried in turn; the one that reported the id also authorises.
    let mut found: Option<(String, String, &'static str)> = None;
    let mut ssh_error = None;
    for (id_command, authorize_command) in PAIR_REMOTE_COMMANDS {
        let ask_id = |own_connection: &[&str]| {
            let mut login = ragon_safegit::programs::start("ssh");
            login.args(own_connection).args(login_options(&known, PENDING_ALIAS, port, "accept-new"));
            login.arg("-n").arg(target).arg(id_command).output()
        };
        let Ok(mut out) = ask_id(&[]) else { return 1 };
        if crate::node_pair_ends::broken_off() {
            return 1; // nothing was sent
        }
        // Over a connection that the person has open already, ssh neither checks nor saves a host key. The
        // node is asked again over one of its own, so that the id and the key are the same machine's (#1978).
        if out.status.success() && matches!(records.has_pending_pin(), Ok(false)) {
            let Ok(again) = ask_id(&["-o", "ControlPath=none"]) else { return 1 };
            if crate::node_pair_ends::broken_off() {
                return 1;
            }
            out = again;
        }
        if out.status.code() == Some(crate::night_send::SSH_FAILED) {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if let Some(line) = stderr.lines().rev().map(str::trim).find(|line| !line.is_empty()) {
                ssh_error = Some(line.chars().filter(|ch| !ch.is_control()).collect::<String>());
            }
        }
        if let Some((id, name)) = parse_node_answer(&String::from_utf8_lossy(&out.stdout)) {
            if out.status.success() {
                found = Some((id, name, authorize_command));
                break;
            }
        }
    }
    let Some((id, name, authorize_command)) = found else {
        match ssh_error {
            Some(error) => eprintln!("{error}"),
            None => eprintln!("{host} did not report a node id (is Ragon installed there?)."),
        }
        return 1;
    };
    let (id, name) = (id.as_str(), name.as_str());
    let paired = records
        .lock(id, || eprintln!("Another pairing or removal of this node is going on. Waiting for it to end."))
        .and_then(|_lock| {
            let serde_json::Value::Object(record) = record_json(id, name, user, port) else { unreachable!("an object") };
            let earlier = records.stored(id)?;
            // Under the lock: whoever ends a pairing of this node takes the host key with it.
            if let Err(reason) = records.pin(id)? {
                eprintln!("{reason}");
                return Ok(false);
            }
            let attempt = Attempt {
                records: &records,
                record,
                earlier,
                again: format!("ragon node pair {} {port}", shell_word(target)),
                ask: &|request, timeout| ask(&home, target, id, port, request, timeout),
            };
            authorize_and_confirm(attempt, &public, || {
                let mut login = ragon_safegit::programs::start("ssh");
                login.args(login_options(&known, &host_alias(id), port, "yes")).arg(target).arg(authorize_command);
                login
            })
        });
    match paired {
        Ok(true) => {}
        Ok(false) => return 1,
        Err(error) => {
            eprintln!("The pairing with {name} could not be read or written on this machine: {error}");
            return 1;
        }
    }
    println!("Paired with {name}. This key can ask it for node operations and nothing else.");
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "ssh-ed25519 AAAAfirst a";

    /// A node whose service answers `quick` operations with success and nothing else at all.
    #[cfg(unix)]
    fn stalled_service(name: &str, quick: &'static str) -> (PathBuf, NodeFiles) {
        use ragon_remote_node::node_account::{SOCKET_NAME, ServiceNode};
        // Short: a socket's address is.
        let state = Path::new("/tmp").join(format!("ragon-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&state);
        std::fs::create_dir_all(&state).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(state.join(SOCKET_NAME)).unwrap();
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut line = String::new();
                std::io::BufRead::read_line(&mut std::io::BufReader::new(&stream), &mut line).unwrap();
                if line.split(' ').next() == Some(quick) {
                    stream.write_all(b"0  \n").unwrap();
                }
                held.push(stream);
            }
        });
        let files = NodeFiles::Service(ServiceNode::new(&state));
        (state, files)
    }

    /// What `work` returns, and how long it took; it fails when that is longer than a test waits.
    #[cfg(unix)]
    fn timed<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> (T, Duration) {
        let began = Instant::now();
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || tell.send(work()));
        (told.recv_timeout(Duration::from_secs(10)).expect("the command ends in time"), began.elapsed())
    }

    const PAIRS: &str = r#"{"token": "t", "certificate": "c", "trust": "t"}"#;

    /// #1486: a web server that was started before an update does not read that the node is paired. A
    /// service that installs the certificate and then says nothing more does not hold the answer up.
    #[cfg(unix)]
    #[test]
    fn a_pairing_names_the_web_servers_that_stay_open_whatever_the_service_does_afterwards() {
        let (state, files) = stalled_service("install", "certificate-install");
        let said = |sent: &'static str, ago: u64| {
            let files = files.clone();
            let (answer, took) = timed(move || {
                let began = Instant::now().checked_sub(Duration::from_secs(ago)).unwrap();
                let mut err = Vec::new();
                let open = |within: Duration| vec![format!("⚠️ an open server, {} s", within.as_secs_f32().ceil())];
                let code = serve_and_name("certificate-install", &files, began, &mut sent.as_bytes(), &mut Vec::new(), &mut err, open);
                (code, String::from_utf8(err).unwrap())
            });
            assert!(took < Duration::from_secs(5), "{took:?}");
            answer
        };
        assert_eq!(said(PAIRS, 0), (0, "⚠️ an open server, 12 s\n".into()));
        assert_eq!(said(PAIRS, 45), (0, "⚠️ an open server, 5 s\n".into()), "what came before is off the limit");
        assert_eq!(said(PAIRS, 70), (0, "⚠️ an open server, 0 s\n".into()));
        let taken_back = r#"{"token": "t", "certificate": "", "trust": ""}"#;
        assert_eq!(said(taken_back, 0), (0, String::new()), "nothing has to close");
        std::fs::remove_dir_all(&state).unwrap();
    }

    /// #1902: another command may hold the lock of the keys while the primary already waits.
    #[test]
    fn the_wait_for_the_keys_of_a_former_primary_is_off_the_limit_too() {
        let held = Duration::from_millis(200);
        let elapsed = after_former(|| std::thread::sleep(held), |began| began.elapsed());
        assert!(elapsed >= held, "{elapsed:?}");
    }

    #[test]
    fn a_certificate_that_is_not_installed_names_no_web_server() {
        let home = tempfile::tempdir().unwrap();
        let files = NodeFiles::Own(home.path().into(), None);
        for (operation, code) in [("certificate-install", 1), ("certificate-read", 0)] {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let open = |_| panic!("{operation}: nothing was installed");
            assert_eq!(serve_and_name(operation, &files, Instant::now(), &mut PAIRS.as_bytes(), &mut out, &mut err, open), code);
        }
    }

    /// The same at this machine's own request, where the service is asked whether the node is paired.
    #[cfg(unix)]
    #[test]
    fn a_service_that_does_not_say_whether_the_node_is_paired_does_not_hold_the_request_up() {
        let (state, files) = stalled_service("request", "none");
        let (lines, took) = timed(move || open_when_paired(&files, false, Duration::from_secs(1), |_| panic!("no time is left")));
        assert!(took >= Duration::from_secs(1) && took < Duration::from_secs(5), "{took:?}");
        assert!(lines.len() == 1 && lines[0].starts_with("⚠️") && lines[0].contains("did not say whether this node is paired"), "{lines:?}");
        std::fs::remove_dir_all(&state).unwrap();
        let gone = NodeFiles::Service(ragon_remote_node::node_account::ServiceNode::new(&state));
        let ask = |joined| open_when_paired(&gone, joined, Duration::from_secs(5), |_| panic!("not known"));
        assert_eq!((ask(false).len(), ask(true).len()), (0, 1), "one that is not there matters after a pairing only");
    }

    #[test]
    fn a_request_names_open_web_servers_only_on_a_paired_node() {
        let home = tempfile::tempdir().unwrap();
        let files = NodeFiles::Own(home.path().into(), None);
        let named = || open_when_paired(&files, true, AFTERWARDS, |within| vec![format!("open {}", within <= AFTERWARDS)]);
        assert_eq!(named(), Vec::<String>::new());
        let folder = cluster_certificate::directory(home.path());
        std::fs::create_dir_all(&folder).unwrap();
        [cluster_certificate::NODE_FILE, cluster_certificate::TRUST_FILE].iter().for_each(|name| std::fs::write(folder.join(name), "held").unwrap());
        assert_eq!(named(), ["open true"]);
    }

    #[test]
    fn pair_asks_a_linux_node_through_ragon_admin_and_a_windows_node_through_ragon() {
        // `ragon node id` is Usage (exit 2) on a Linux or Mac node: ragon-admin must come first.
        assert!(PAIR_REMOTE_COMMANDS[0].0.contains("ragon-admin\" node id && hostname"));
        assert!(PAIR_REMOTE_COMMANDS[0].1.ends_with("ragon-admin\" node authorize"));
        assert_eq!(PAIR_REMOTE_COMMANDS[1], ("ragon node id", "ragon node authorize"));
        let id = "0123abcd-0123-4abc-8abc-0123456789ab";
        assert_eq!(parse_node_answer(&format!("{id}\nbox\n")), Some((id.into(), "box".into())));
        assert_eq!(parse_node_answer("usage: ragon node\n"), None);
        assert_eq!(parse_node_answer(""), None);
    }

    /// Both systems at the same PATH of ssh, with a program at the Mac's fixed place and none of `ragon-admin`.
    #[cfg(unix)]
    #[test]
    fn only_a_mac_is_paired_through_the_ragon_at_its_fixed_path() {
        use std::os::unix::fs::PermissionsExt as _;
        let id = "0123abcd-0123-4abc-8abc-0123456789ab";
        for (system, answers) in [("Darwin", "fixed"), ("Linux", "on-path")] {
            let home = tempfile::tempdir().unwrap();
            let script = |path: &str, text: &str| {
                let path = home.path().join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, format!("#!/bin/sh\n{text}\n")).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            };
            let ragon = |path: &str, name: &str| {
                script(path, &format!("[ \"$1 $2\" = 'node id' ] && printf '{id}\\n{name}\\n' || echo \"{name} $1 $2 $(cat)\""));
            };
            let run = |command: &str| {
                let command = command.replace("/usr/local/lib/ragon", home.path().join("mac").to_str().unwrap());
                let path = format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", home.path().join("bin").display());
                let mut shell = std::process::Command::new("/bin/sh");
                shell.args(["-c", &command]).env_clear().env("HOME", home.path()).env("PATH", path);
                let mut shell = shell.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
                let _ = std::io::Write::write_all(&mut shell.stdin.take().unwrap(), b"the key");
                let done = shell.wait_with_output().unwrap();
                (done.status.success(), String::from_utf8(done.stdout).unwrap())
            };
            // As `pair` does it: who answers with an id is sent the key.
            let pair = || {
                PAIR_REMOTE_COMMANDS.iter().find_map(|(ask, authorise)| {
                    let (_, name) = Some(run(ask)).filter(|(done, _)| *done).and_then(|(_, said)| parse_node_answer(&said))?;
                    Some((name, run(authorise).1))
                })
            };
            script("bin/uname", &format!("echo {system}"));
            assert_eq!(pair(), None, "{system} without Ragon");
            ragon("mac/bin/ragon", "fixed");
            if system == "Linux" {
                assert_eq!(pair(), None, "a program at a Mac's place is not looked at on Linux");
            }
            ragon("bin/ragon", "on-path");
            assert_eq!(pair(), Some((answers.into(), format!("{answers} node authorize the key\n"))), "{system}");
            script(".local/share/dreamference/venv/bin/ragon-admin", &format!("[ \"$2\" = id ] && echo {id} || echo \"admin $1 $2 $(cat)\""));
            script("bin/hostname", "echo box");
            assert_eq!(pair(), Some(("box".into(), "admin node authorize the key\n".into())), "{system} with ragon-admin");
        }
    }

    fn command(tag: &str) -> String {
        format!("/bin/ragon node serve-job --key {tag}")
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ragon-pairing-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[cfg(unix)]
    #[test]
    fn a_service_with_a_name_and_a_folder_of_its_own_gets_the_pairing() {
        use ragon_supervisor::macos_launchd::{Daemon, NODE_HOME, label_for, plist};
        let daemons = dir("daemons");
        // Short: a socket's address has room for about 100 characters.
        let state = Path::new("/tmp").join(format!("ragon-own-{}", std::process::id()));
        std::fs::create_dir_all(&state).unwrap();
        assert!(InstalledNode::in_plists(&daemons).unwrap().is_none(), "nothing is installed");
        let words = ["server", "run", "--name", "my-node", "--state-dir", state.to_str().unwrap(), "--", "/x/ragon-serve"];
        let words = words.map(String::from);
        let job = Daemon::new("my-node", words.to_vec(), state.to_str().unwrap());
        std::fs::write(daemons.join(format!("{}.plist", label_for("my-node"))), plist(&job)).unwrap();
        let opts = ragon_supervisor::cli::parse(&words[1..]).unwrap();
        let places = ragon_remote_node::primary_only::Places::only(&state);
        crate::node_link::keep_and_tell(Path::new(NODE_HOME), &opts, places);
        let service = InstalledNode::in_plists(&daemons).unwrap().expect("the installed service").service;
        assert_eq!(service.serve("certificate-read", &mut std::io::empty(), &mut Vec::new(), &mut Vec::new()), 0);
        assert!(cluster_certificate::directory(&state).join("node.key").is_file());
        std::fs::write(daemons.join("ai.dreamference.my-node.plist"), "bplist00").unwrap();
        assert!(InstalledNode::in_plists(&daemons).is_err_and(|reason| reason.to_string().contains("my-node.plist")), "never the login account instead");
        for folder in [daemons, state] {
            std::fs::remove_dir_all(folder).unwrap();
        }
    }

    #[test]
    fn the_line_forces_one_command_and_restricts_everything() {
        let line = authorized_line(KEY, "/bin/ragon node serve-job --key x").unwrap();
        assert!(line.starts_with("command=\"/bin/ragon node serve-job --key x\",restrict,no-pty"));
        assert!(line.ends_with("ssh-ed25519 AAAAfirst ragon-node"));
    }

    #[test]
    fn something_that_is_not_one_public_key_is_refused() {
        for key in ["", "ssh-ed25519", "not a key at all", "ssh-ed25519 AAAA\nssh-ed25519 BBBB"] {
            assert!(authorized_line(key, "x").is_err(), "{key:?}");
        }
        assert!(authorized_line(KEY, "a\"b").is_err());
        assert!(authorized_line(KEY, "a\\").is_err(), "a backslash before the closing quote");
        assert!(authorized_line(KEY, "a\rb").is_err());
        assert!(authorized_line(KEY, "C:\\Ragon\\ragon.exe node serve-job --key x").is_ok(), "a Windows path");
    }

    #[test]
    fn authorising_twice_keeps_one_line_and_the_users_own() {
        let d = dir("twice");
        let path = authorized_keys_path(&d);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "ssh-ed25519 AAAAown my laptop\n").unwrap();
        authorize(&path, KEY, &command).unwrap();
        authorize(&path, KEY, &command).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches("AAAAfirst").count(), 1);
        assert!(text.contains("AAAAown"));
    }

    /// Tracker #1559: its pin was deleted by hand, so it never took its key back itself.
    #[test]
    fn the_key_of_a_new_primary_takes_the_place_of_the_former_ones() {
        let d = dir("former");
        let path = authorized_keys_path(&d);
        let key = |body: &str, primary: &str| format!("ssh-ed25519 {body} ragon-admin-primary-v1:{primary}:node-n:AAAA");
        let (first, second, laptop) = (key("AAAAfirst", "node-a"), key("AAAAsecond", "node-b"), "ssh-ed25519 AAAAlaptop c");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "ssh-ed25519 AAAAown primary=node-a ragon-node\n").unwrap();
        for sender in [laptop, &first] {
            authorize(&path, sender, &command).unwrap();
        }
        let text = || std::fs::read_to_string(&path).unwrap();
        assert!(text().ends_with(" AAAAfirst primary=node-a ragon-node\n"), "{}", text());

        // Staged only: the new primary has confirmed nothing yet.
        std::fs::write(&path, with_probe(&text(), &second, &command).unwrap().unwrap()).unwrap();
        assert!(text().contains("AAAAfirst") && text().contains("--key probe-"));
        let staged = text();
        let follows = |primary: &str| Ok(Some(primary.to_string()));
        let bodies = |text: &str| -> Vec<&'static str> { ["AAAAown", "AAAAlaptop", "AAAAfirst", "AAAAsecond"].into_iter().filter(|b| text.contains(b)).collect() };
        // One that was overtaken, or does not know whom the node follows, removes nobody's key.
        for other in [follows("node-c"), Ok(None), Err("the service does not answer".to_string())] {
            std::fs::write(&path, &staged).unwrap();
            promote(&path, &second, || other).unwrap();
            assert_eq!(bodies(&text()), ["AAAAown", "AAAAlaptop", "AAAAfirst", "AAAAsecond"]);
        }
        std::fs::write(&path, &staged).unwrap();
        promote(&path, &second, || follows("node-b")).unwrap();
        let promoted = text();
        assert_eq!(bodies(&promoted), ["AAAAown", "AAAAlaptop", "AAAAsecond"]);

        // A laptop's key, or the same primary's again, takes nobody's place.
        authorize(&path, laptop, &command).unwrap();
        assert_eq!(bodies(&text()), bodies(&promoted));
        assert!(unauthorize(&path, &key_tag(&second).unwrap()).unwrap() && !text().contains("AAAAsecond"));

        // A line from before it named its primary is written anew when that primary pairs again.
        let old = authorized_line("ssh-ed25519 AAAAsecond b", &command(&key_tag(&second).unwrap())).unwrap() + "\n";
        assert!(with_probe_promoted(&old, &second, &command).unwrap().unwrap().ends_with(" AAAAsecond primary=node-b ragon-node\n"));
        std::fs::remove_dir_all(d).unwrap();
    }

    /// Tracker #1559: over a login the key is authorised before the new primary has saved anything.
    #[test]
    fn a_key_authorised_over_a_login_leaves_the_former_primarys() {
        let first = "ssh-ed25519 AAAAfirst ragon-admin-primary-v1:node-a:node-n:AAAA";
        let second = "ssh-ed25519 AAAAsecond ragon-admin-primary-v1:node-b:node-n:AAAA";
        let text = with_authorised(&with_authorised("", first, &command).unwrap(), second, &command).unwrap();
        assert!(text.contains("AAAAfirst") && text.contains("AAAAsecond"), "{text}");

        // It goes when the primary that this node follows asks over its own key for the certificate.
        let (first, second) = (key_tag(first).unwrap(), key_tag(second).unwrap());
        let ended = |tag: &str, follows: &str| with_former_ended(&text, tag, || Ok(Some(follows.to_string())));
        assert_eq!(ended(&second, "node-b"), without_tag(&text, &first));
        assert_eq!(ended(&second, "node-a"), None, "this node follows another");
        assert_eq!(ended(&first, "node-b"), None, "the former primary asks");
        let left = without_tag(&text, &first).unwrap();
        assert_eq!(with_former_ended(&left, &second, || panic!("there is nothing to remove")), None);
    }

    /// Tracker #1559: node-a's renewal looked, then node-b's pairing was saved, and the renewal removed it.
    #[test]
    fn a_renewal_that_overlaps_a_change_of_primary_leaves_the_new_key() {
        use std::sync::{Mutex, mpsc};
        let d = dir("overlap");
        let path = authorized_keys_path(&d);
        let key = |name: &str| format!("ssh-ed25519 AAAA{name} ragon-admin-primary-v1:node-{name}:node-n:AAAA");
        // The node followed both others before, so node-b's earlier key is there too.
        for name in ["x", "b", "a"] {
            authorize(&path, &key(name), &command).unwrap();
        }
        let pin = Mutex::new("node-a".to_string());
        let (saved, waited) = mpsc::channel();
        std::thread::scope(|scope| {
            let (pin, path, key) = (&pin, &path, &key);
            let looked = move || {
                let primary = pin.lock().unwrap().clone();
                scope.spawn(move || {
                    *pin.lock().unwrap() = "node-b".into();
                    authorize(path, &key("b"), &command).unwrap();
                    let _ = saved.send(()); // nobody waits any more once the time was up
                });
                // It goes on when the renewal keeps the pairing waiting.
                let _ = waited.recv_timeout(std::time::Duration::from_secs(1));
                Ok(Some(primary))
            };
            end_former_in(path, &key_tag(&key("a")).unwrap(), looked).unwrap();
        });
        let named = || -> Vec<String> {
            let text = std::fs::read_to_string(&path).unwrap();
            text.lines().map(|line| KeyLine::read(line).unwrap().primary().unwrap().to_string()).collect()
        };
        assert_eq!(named(), ["node-a", "node-b"]);

        // node-a, which is the former one now, removes nothing; node-b's own request removes its key.
        let follows = || Ok(Some(pin.lock().unwrap().clone()));
        end_former_in(&path, &key_tag(&key("a")).unwrap(), follows).unwrap();
        assert_eq!(named(), ["node-a", "node-b"]);
        end_former_in(&path, &key_tag(&key("b")).unwrap(), follows).unwrap();
        assert_eq!(named(), ["node-b"]);
        std::fs::remove_dir_all(d).unwrap();
    }

    /// Tracker #1559: a released version wrote no name on its line, so no pairing removes it.
    #[test]
    fn a_key_line_without_a_name_is_named_for_removal_by_hand() {
        let second = "ssh-ed25519 AAAAsecond ragon-admin-primary-v1:node-b:node-n:AAAA";
        let path = Path::new("/home/x/.ssh/authorized_keys");
        let old = with_authorised("ssh-ed25519 AAAAown me\n", KEY, &command).unwrap();
        let text = with_authorised(&old, second, &command).unwrap();
        let said = staying_keys(&text, path, second).unwrap();
        assert!(said.contains(&format!("line 2 of {}, by `ragon node unauthorize {}`.", path.display(), key_tag(KEY).unwrap())), "{said}");
        assert_eq!(staying_keys(&old, path, KEY), None, "the key that is being authorised");

        // A full line that pairs again keeps what was added to it.
        let limited = old.replace("command=", "from=\"192.0.2.1\",command=");
        let first = "ssh-ed25519 AAAAfirst ragon-admin-primary-v1:node-a:node-n:AAAA";
        let promoted = with_probe_promoted(&limited, first, &command).unwrap().unwrap();
        assert_eq!(promoted, limited.replace(" ragon-node\n", " primary=node-a ragon-node\n"));
    }

    /// `dreamference/node/key_line.py` answers to the same file.
    #[test]
    fn a_key_line_is_read_as_the_linux_node_reads_it() {
        let file: serde_json::Value = serde_json::from_str(include_str!("../tests/fixtures/node_key_lines.json")).unwrap();
        let second = "ssh-ed25519 AAAAsecond ragon-admin-primary-v1:node-b:node-n:AAAA";
        let own = "ssh-ed25519 AAAAown me\n";
        let mut wrong = Vec::new();
        for case in file["cases"].as_array().unwrap() {
            let (about, line) = (case["about"].as_str().unwrap(), case["line"].as_str().unwrap());
            let text = format!("{own}{line}\n");
            let removed = without_tag(&text, case["tag"].as_str().unwrap_or("0123456789abcdef"));
            if removed.as_deref() != case["tag"].as_str().map(|_| own) {
                wrong.push(format!("{about}: unpairing leaves {removed:?}"));
            }
            // Another primary's pairing takes the place of a line that names one, and of no other.
            let staged = with_probe(&text, second, &command).unwrap().unwrap();
            let promoted = with_probe_promoted(&staged, second, &command).unwrap().unwrap();
            let promoted = with_former_ended(&promoted, &key_tag(second).unwrap(), || Ok(Some("node-b".into()))).unwrap_or(promoted);
            let names_one = case["primary"].as_str().is_some_and(|primary| !primary.is_empty());
            let kept = if names_one { own.to_string() } else { format!("{own}{}\n", line.trim_end_matches('\r')) };
            if promoted != kept + &authorized_line(second, &command(&key_tag(second).unwrap())).unwrap() + "\n" {
                wrong.push(format!("{about}: another primary's pairing leaves {promoted:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn unpairing_removes_only_the_connecting_keys_line() {
        let d = dir("unpair");
        let path = authorized_keys_path(&d);
        let second = "ssh-ed25519 AAAAsecond b";
        authorize(&path, KEY, &command).unwrap();
        authorize(&path, second, &command).unwrap();
        assert!(unauthorize(&path, &key_tag(KEY).unwrap()).unwrap());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("AAAAfirst") && text.contains("AAAAsecond"));
    }

    /// The primary took the certificate back before it asks for its key's removal.
    #[test]
    fn only_a_primary_that_removes_this_node_takes_its_pin_along() {
        use ragon_remote_node::primary_pin;
        let home = dir("unpair-pin");
        let (path, pin) = (authorized_keys_path(&home), primary_pin::path(&home));
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        std::fs::write(&pin, "Primary-Node: primary-p\nkey").unwrap();
        let asked = |tag: &str, files: Result<NodeFiles, String>| {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = unpair(&path, tag, || files, &mut out, &mut err);
            (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
        };
        let own = || Ok(NodeFiles::Own(home.clone(), None));
        let laptop = "ssh-ed25519 AAAAlaptop b";
        let (tag, unpaired) = (key_tag(KEY).unwrap(), (0, "unpaired\n".to_string(), String::new()));

        let service_key = pin.with_file_name("service-key");
        std::fs::write(&service_key, "sk-ragon-a").unwrap();

        authorize(&path, laptop, &command).unwrap();
        assert_eq!(asked(&key_tag(laptop).unwrap(), own()), unpaired);
        assert!(pin.exists() && service_key.exists(), "a laptop that only ran jobs here");

        std::fs::write(pin.with_extension("withdrawn"), "").unwrap();
        stage(&path, KEY).unwrap();
        assert_eq!(asked(&format!("{PROBE_PREFIX}{tag}"), own()), unpaired);
        assert!(pin.exists(), "a primary that was never confirmed");

        authorize(&path, KEY, &command).unwrap();
        assert_eq!(asked(&tag, own()), unpaired);
        assert!(!pin.exists());
        assert!(!service_key.exists(), "#6457: a later primary would get the former one's key");

        authorize(&path, KEY, &command).unwrap();
        let (code, _, err) = asked(&tag, Err("the service does not answer".into()));
        assert!(code == 0 && err.contains("does not answer"), "the key goes all the same: {err}");
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn unpairing_retries_after_the_key_file_could_not_be_replaced() {
        let home = dir("unpair-retry");
        let path = authorized_keys_path(&home);
        let tag = key_tag(KEY).unwrap();
        authorize(&path, KEY, &command).unwrap();
        authorize(&path, "ssh-ed25519 AAAAsecond b", &command).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        let own = || Ok(NodeFiles::Own(home.clone(), None)); // never a node that is installed here (#1748)
        let answered = || unpair(&path, &tag, own, &mut Vec::new(), &mut Vec::new());
        let staging = path.with_file_name(format!(".authorized_keys.{}.tmp", std::process::id()));
        std::fs::create_dir(&staging).unwrap();

        assert!(unauthorize(&path, &tag).is_err());
        assert_eq!(answered(), 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        std::fs::remove_dir(&staging).unwrap();

        assert_eq!(answered(), 0);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            without_tag(&before, &tag).unwrap()
        );
        assert!(!unauthorize(&path, &tag).unwrap());
    }

    #[test]
    fn unpairing_without_a_real_tag_removes_nothing() {
        let d = dir("badtag");
        let path = authorized_keys_path(&d);
        authorize(&path, KEY, &command).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        for tag in ["", "not-a-tag", "0123456789abcdef --key x"] {
            assert!(!unauthorize(&path, tag).unwrap(), "{tag:?}");
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn a_users_own_line_naming_the_same_tag_is_never_removed() {
        let tag = key_tag(KEY).unwrap();
        let own = format!("ssh-ed25519 AAAAown my laptop --key {tag}\n");
        assert_eq!(without_tag(&own, &tag), None);
    }

    #[test]
    fn authorising_something_that_is_not_a_public_key_writes_nothing() {
        let d = dir("notkey");
        let path = authorized_keys_path(&d);
        for key in ["", "ssh-ed25519", "not a key at all"] {
            assert!(authorize(&path, key, &command).is_err());
        }
        assert!(!path.exists());
    }

    #[test]
    fn the_key_tag_is_sixteen_hex_digits_of_the_keys_body() {
        let tag = key_tag(KEY).unwrap();
        assert!(is_tag(&tag));
        assert_ne!(tag, key_tag("ssh-ed25519 AAAAsecond b").unwrap());
        assert_eq!(tag, key_tag("ssh-ed25519 AAAAfirst another comment").unwrap());
    }

    #[test]
    fn a_node_id_names_no_other_path() {
        assert!(is_node_id("0123abcd-4567"));
        for bad in ["", "-a", "../x", "a/b", "a b", &"a".repeat(65)] {
            assert!(!is_node_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_host_key_is_pinned_to_the_node_and_a_different_one_is_refused() {
        let first = vec!["ssh-ed25519 AAAAone".to_string()];
        let text = pin_host_keys("", "node-a", &first).unwrap().unwrap();
        assert_eq!(text, "ragon-node-node-a ssh-ed25519 AAAAone\n");
        assert_eq!(pin_host_keys(&text, "node-a", &first), Ok(None));
        let other = vec!["ssh-ed25519 AAAAtwo".to_string()];
        assert!(pin_host_keys(&text, "node-a", &other).is_err());
        // a key pinned for one node does not refuse another
        assert!(pin_host_keys(&text, "node-b", &other).unwrap().is_some());
        assert!(pin_host_keys("", "node-a", &[]).is_err());
    }

    /// Lines `ssh-keygen -H` wrote for `ragon-node-pending` and `ragon-node-node-a`.
    const HASHED: &str = "\
|1|KZpEoCF431Z5XkcL7AuyHjnRYOU=|JDntz2D/bA5WZii2g/PT5K2DRuw= ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEB\n\
|1|q3BuraATnDm6uBT+iIiDUme1W/I=|mdg8m0pgHbcvxN1Otg1VEEmM9Ls= ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgIC\n";

    #[test]
    fn hashed_known_hosts_entries_are_found_and_a_different_key_is_still_refused() {
        let one = vec!["ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEB".to_string()];
        let two = vec!["ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgIC".to_string()];
        assert_eq!(pinned(HASHED, PENDING_ALIAS), one);
        assert_eq!(pinned(HASHED, "ragon-node-node-a"), two);
        assert!(pinned(HASHED, "ragon-node-node-b").is_empty());
        assert_eq!(pin_host_keys(HASHED, "node-a", &two), Ok(None));
        assert!(pin_host_keys(HASHED, "node-a", &one).is_err(), "a changed host key");
        let rest = without_alias(HASHED, PENDING_ALIAS);
        assert_eq!(rest, format!("{}\n", HASHED.lines().nth(1).unwrap()));
        for damaged in ["|1|", "|1|AAAA", "|1|%%|%%", "|1|AAAA|", "|2|AAAA|AAAA"] {
            assert!(!names_alias(damaged, PENDING_ALIAS), "{damaged}");
        }
    }

    #[test]
    fn every_connection_checks_the_pinned_key_and_offers_only_the_pairing_key() {
        let args = ssh_options(Path::new("/k"), Path::new("/kh"), "n1", 2222);
        assert!(args.windows(2).any(|w| w == ["-o", "StrictHostKeyChecking=yes"]));
        assert!(args.windows(2).any(|w| w == ["-o", "IdentitiesOnly=yes"]));
        assert!(args.windows(2).any(|w| w == ["-o", "HostKeyAlias=ragon-node-n1"]));
        assert!(args.windows(2).any(|w| w == ["-p", "2222"]));
        // Neither in the person's agent nor over their open connection: their own login must not meet this key.
        assert!(args.windows(2).any(|w| w == ["-o", "AddKeysToAgent=no"]));
        assert!(args.windows(2).any(|w| w == ["-o", "ControlPath=none"]));
    }

    #[test]
    fn the_password_login_asks_with_every_option_whole() {
        let args = login_options(Path::new("/kh"), "ragon-node-n1", 22, "yes");
        for (i, a) in args.iter().enumerate() {
            if a == "-o" {
                let value = args.get(i + 1).expect("a value after -o");
                assert!(!value.starts_with('-') && value.contains('='), "-o {value}");
            }
        }
        assert!(args.contains(&"StrictHostKeyChecking=yes".to_string()));
        // It may ask, and it offers what the person signs in with, never the pairing key.
        assert!(!args.iter().any(|a| a == "-i" || a.starts_with("BatchMode=") || a.starts_with("IdentitiesOnly=")));
    }

    #[test]
    fn only_the_advertised_id_confirms_a_pairing() {
        assert_eq!(reported_node("{\"node\":\"n1\"}").as_deref(), Some("n1"));
        for bad in ["", "not json", "{}", "[]", "{\"node\":3}"] {
            assert_eq!(reported_node(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_record_carries_no_address() {
        let record = record_json("n1", "spark", "me", 22);
        assert!(record.get("address").is_none());
        assert_eq!(record["node"], "n1");
    }

    fn words(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_request_splits_as_the_senders_shlex_quoted_it() {
        assert_eq!(split_request("info"), Some(words(&["info"])));
        assert_eq!(split_request("  job-logs  20261125-1000-abc 42 "), Some(words(&["job-logs", "20261125-1000-abc", "42"])));
        assert_eq!(split_request("job-submit 'a b'\"c\\\"d\""), Some(words(&["job-submit", "a bc\"d"])));
        assert_eq!(split_request("a\\ b ''"), Some(words(&["a b", ""])));
        assert_eq!(split_request(""), Some(vec![]));
        for open in ["info 'x", "info \"x", "info \\"] {
            assert_eq!(split_request(open), None, "{open:?}");
        }
    }

    #[test]
    fn only_the_node_operations_are_served_and_nothing_reaches_a_shell() {
        assert_eq!(route(&words(&["info"])), Some(Served::Info));
        for request in [&["advisor-probe", "67108864"][..], &["advisor-key"], &["advisor-status"], &["advisor-record"]] {
            assert_eq!(route(&words(request)), Some(Served::Advisor(words(request))));
        }
        for refused in [&["advisor-probe"][..], &["advisor-probe", "-1"], &["advisor-key", "private"], &["advisor-stage"]] {
            assert_eq!(route(&words(refused)), None, "{refused:?}");
        }
        assert_eq!(route(&words(&["unpair"])), Some(Served::Unpair));
        for operation in ["certificate-read", "certificate-install"] {
            assert_eq!(route(&words(&[operation])), Some(Served::Certificate(operation.into())));
            assert_eq!(route(&words(&[operation, "x"])), None);
        }
        assert_eq!(route(&words(&["status"])), Some(Served::Server(words(&["status"]))));
        assert_eq!(route(&words(&["job-list"])), Some(Served::Server(words(&["job-list"]))));
        assert_eq!(route(&words(&["job-logs", "20261125-1000-abc", "42"])), Some(Served::Server(words(&["job-logs", "20261125-1000-abc", "42"]))));
        assert_eq!(route(&words(&["job-submit", "eyJ0ZXN0IjoxfQ=="])), Some(Served::Server(words(&["job-submit", "eyJ0ZXN0IjoxfQ=="]))));
        for refused in [
            &["powershell"][..], &["cmd", "/c", "whoami"], &["info", "x"], &["status", "--all"], &["unpair", "0123456789abcdef"],
            &["job-list", "--help"], &["job-logs", "a b"], &["job-logs", "x;calc"], &["job-logs", "..\\x"], &["job-cancel", "a", "b", "c"],
            &["set-model", "m"], &["night-run"], &[],
            &["git-receive-pack"], &["git-receive-pack", "x.git"], &["git-receive-pack", "jobs/../x.git"],
            &["git-upload-pack", "C:/Users/x/repo.git"], &["git-upload-pack", "jobs/x.git", "y"], &["git-upload-archive", "jobs/x.git"],
        ] {
            assert_eq!(route(&words(refused)), None, "{refused:?}");
        }
        assert_eq!(route(&words(&["night-submit", "eyJpZCI6MX0="])), Some(Served::Night(words(&["night-submit", "eyJpZCI6MX0="]))));
        assert_eq!(route(&words(&["night-status", "20261125-1000-abc"])), Some(Served::Night(words(&["night-status", "20261125-1000-abc"]))));
        assert_eq!(route(&words(&["night-submit"])), None);
        assert_eq!(
            route(&words(&["model-receive", "qwen3.8-27b-nvfp4-dflash2", "21952000000"])),
            Some(Served::Model("qwen3.8-27b-nvfp4-dflash2".into(), "21952000000".into()))
        );
        assert_eq!(route(&words(&["model-have", "the-key"])), Some(Served::ModelHave("the-key".into())));
        for refused in [&["model-have"][..], &["model-have", "a/b"], &["model-have", "k", "extra"], &["model-receive", "k"][..], &["model-receive", "k", "-1"], &["model-receive", "k", "1e9"], &["model-receive", "--k", "5"], &["model-receive", "a/b", "5"], &["model-receive", "k", "5", "x"]] {
            assert_eq!(route(&words(refused)), None, "{refused:?}");
        }
        // git's own request, as sshd hands it over: the path quoted, with a leading slash from an ssh:// URL.
        for request in ["git-receive-pack '/jobs/demo-1a2b.git'", "git-upload-pack 'jobs/demo-1a2b.git'"] {
            let asked = split_request(request).unwrap();
            assert_eq!(route(&asked), Some(Served::Server(asked.clone())), "{request}");
        }
    }

    #[test]
    fn a_mac_nodes_other_requests_are_not_the_pairings() {
        for request in ["job-list", "status", "unpair", "certificate-read x", "certificate-read; id", "powershell", ""] {
            assert_eq!(serve_pairing(&[], request), None, "{request:?}");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn nodes_without_an_inventory_return_the_forced_command_refusal_code() {
        assert_eq!(serve_model("the-key", None), 2);
    }

    #[test]
    fn the_forced_command_takes_its_tag_from_its_own_arguments_only() {
        let tag = "0123456789abcdef";
        assert_eq!(serve_key(&words(&["serve-job", "--key", tag])), Some(tag));
        for bad in [&["serve-job"][..], &["serve-job", "--key"], &["serve-job", "--key", "x"], &["serve-job", "--key", tag, "info"], &["id", "--key", tag]] {
            assert_eq!(serve_key(&words(bad)), None, "{bad:?}");
        }
    }

    /// sshd's login shell would look a bare or relative name up again: no such line is ever written.
    #[test]
    fn no_key_is_authorised_while_this_programs_full_path_is_unknown() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("authorized_keys");
        let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJ1Yh0n7lC0m5p4xkq7m7u0yJwT2dJb5m6m2m1m0m9m8 peer";
        let unknown = || Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        for (case, own) in [("unknown", unknown as fn() -> std::io::Result<PathBuf>), ("bare", || Ok("ragon".into())), ("relative", || Ok("bin/ragon".into()))] {
            std::fs::write(&path, "ssh-ed25519 AAAA mine\n").unwrap();
            let refused = authorize(&path, key, &|tag| serve_command_of(own(), tag));
            assert!(refused.is_err(), "{case}: {refused:?}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "ssh-ed25519 AAAA mine\n", "{case}");
        }
        // On Windows the path that install.ps1 gives a node, not the temporary folder's: a short name
        // there (`RUNNER~1`) or a space in the user's is refused, as the next test has it.
        let own = if cfg!(windows) { PathBuf::from(r"C:\Ragon\bin\ragon.exe") } else { folder.path().join("ragon") };
        let expected = format!("command=\"{} node serve-job --key", own.display());
        authorize(&path, key, &|tag| serve_command_of(Ok(own.clone()), tag)).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains(&expected));
    }

    #[test]
    fn a_windows_path_without_a_space_is_the_forced_command_and_one_with_a_space_is_refused() {
        let tag = "0123456789abcdef";
        let exe = "C:\\Users\\user\\AppData\\Local\\Programs\\Ragon\\bin\\ragon.exe";
        let command = forced_command(exe, tag).unwrap();
        assert_eq!(command, format!("{exe} node serve-job --key {tag}"));
        assert!(authorized_line(KEY, &command).unwrap().starts_with(&format!("command=\"{exe} node")));
        assert!(forced_command("/home/u/.local/bin/ragon", tag).is_ok());
        for bad in ["C:\\Program Files\\Ragon\\ragon.exe", "C:\\R&D\\ragon.exe", "C:\\x\"\\ragon.exe", "a;b", ""] {
            assert!(forced_command(bad, tag).is_err(), "{bad:?}");
        }
        assert!(forced_command(exe, "x").is_err());
    }

    #[test]
    fn a_windows_line_is_written_and_removed_by_its_tag_alone() {
        let d = dir("windows-line");
        let path = authorized_keys_path(&d);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "ssh-ed25519 AAAAown my laptop\n").unwrap();
        let windows = |tag: &str| forced_command("C:\\Ragon\\bin\\ragon.exe", tag).unwrap();
        authorize(&path, KEY, &windows).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let tag = key_tag(KEY).unwrap();
        assert!(text.contains(&format!("command=\"C:\\Ragon\\bin\\ragon.exe node serve-job --key {tag}\",restrict,")), "{text}");
        assert!(unauthorize(&path, &tag).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "ssh-ed25519 AAAAown my laptop\n");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn info_reports_the_id_the_sender_checks() {
        let info = info_json("11111111-1111-4111-8111-111111111111", "WINNODE", "ragon-node", "0.9.10", 8000, None);
        assert_eq!(reported_node(&info.to_string()).as_deref(), Some("11111111-1111-4111-8111-111111111111"));
        assert_eq!(info["model_port"], 8000);
        assert!(info["linger"].is_null());
    }

    #[test]
    fn info_names_the_primary_this_node_follows() {
        let primary = "22222222-2222-4222-8222-222222222222";
        let follows = |primary: Option<&str>| info_json("11111111-1111-4111-8111-111111111111", "MAC", "user", "0.9.12", 8000, primary)["follows"].clone();
        assert_eq!(follows(Some(primary)), primary);
        assert_eq!(follows(Some("")), "", "a pin from before the id was kept");
        assert_eq!(follows(None), "");
    }

    /// The service of an installed node keeps the pin in a folder of its own; the account that is
    /// asked for `info` has none.
    #[cfg(unix)]
    #[test]
    fn info_names_the_primary_that_the_installed_service_follows() {
        use ragon_remote_node::node_account::{NodeKeeper, SOCKET_NAME, ServiceNode, administers};
        use ragon_remote_node::primary_pin;
        let (id, primary) = ("11111111-1111-4111-8111-111111111111", "22222222-2222-4222-8222-222222222222");
        // Short: a socket's address is.
        let state = Path::new("/tmp").join(format!("ragon-info-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&state);
        let pin = primary_pin::path(&state);
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        let service = || Ok(NodeFiles::Service(ServiceNode::new(&state)));
        let silent = info_of(id, service());
        assert_eq!((&silent["node"], &silent["follows"]), (&id.into(), &"".into()), "it still says who it is");
        NodeKeeper::new(&state, &state.join("node-id"), administers).open(&state.join(SOCKET_NAME)).unwrap();
        assert_eq!(info_of(id, service())["follows"], "");
        std::fs::write(&pin, format!("Primary-Node: {primary}\nkey")).unwrap();
        assert_eq!(info_of(id, service())["follows"], primary);
        std::fs::remove_dir_all(&state).unwrap();
    }

    #[test]
    fn ensure_key_rebuilds_missing_pub_without_replacing_private_key() {
        let d = dir("rebuild-pub");
        let key = key_path(&d);
        let made = ensure_key(&key).unwrap();
        let private = std::fs::read(&key).unwrap();
        let public = PathBuf::from(format!("{}.pub", key.display()));
        std::fs::remove_file(&public).unwrap();
        let again = ensure_key(&key);
        assert!(std::fs::read(&key).unwrap() == private, "the private key that every paired node trusts is gone");
        assert_eq!(again.as_deref(), Some(made.as_str()));
        assert_eq!(std::fs::read_to_string(&public).unwrap().trim(), made);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn callers_at_once_get_the_one_key_and_never_a_cut_public_file() {
        let d = dir("key-at-once");
        let key = key_path(&d);
        let public = PathBuf::from(format!("{}.pub", key.display()));
        let at_once = || -> Vec<Option<String>> {
            let together = std::sync::Barrier::new(8);
            std::thread::scope(|scope| {
                let callers: Vec<_> = (0..8)
                    .map(|_| scope.spawn(|| { together.wait(); ensure_key(&key) }))
                    .collect();
                callers.into_iter().map(|caller| caller.join().unwrap()).collect()
            })
        };
        let first = at_once();
        let made = std::fs::read_to_string(&public).unwrap().trim().to_string();
        assert!(made.starts_with("ssh-ed25519 "), "{made:?}");
        assert_eq!(first, vec![Some(made.clone()); 8]);
        let private = std::fs::read(&key).unwrap();
        for _ in 0..10 {
            std::fs::remove_file(&public).unwrap();
            assert_eq!(at_once(), vec![Some(made.clone()); 8]);
        }
        assert!(std::fs::read(&key).unwrap() == private);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_public_key_file_cut_before_its_first_byte_is_made_whole() {
        let d = dir("cut-pub");
        let key = key_path(&d);
        let made = ensure_key(&key).unwrap();
        let public = PathBuf::from(format!("{}.pub", key.display()));
        std::fs::write(&public, "").unwrap();
        assert_eq!(ensure_key(&key).as_deref(), Some(made.as_str()));
        assert_eq!(std::fs::read_to_string(&public).unwrap().trim(), made);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_public_key_file_with_part_of_a_key_is_made_whole() {
        let d = dir("part-pub");
        let key = key_path(&d);
        let made = ensure_key(&key).unwrap();
        let public = PathBuf::from(format!("{}.pub", key.display()));
        let private = std::fs::read(&key).unwrap();
        let data = made.split_whitespace().nth(1).unwrap();
        for kept in [20, 40, 67] {
            std::fs::write(&public, format!("ssh-ed25519 {} ragon-node\n", &data[..kept])).unwrap();
            assert_eq!(ensure_key(&key).as_deref(), Some(made.as_str()), "{kept}");
            assert_eq!(std::fs::read_to_string(&public).unwrap().trim(), made, "{kept}");
        }
        assert!(std::fs::read(&key).unwrap() == private);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn no_private_key_is_made_beside_a_public_file_that_cannot_be_removed() {
        let d = dir("stuck-pub");
        let key = key_path(&d);
        // A folder stands for a file that is held: neither a removal nor a rename over it works.
        std::fs::create_dir_all(format!("{}.pub/held", key.display())).unwrap();
        assert_eq!(ensure_key(&key), None);
        assert!(!key.exists(), "a private key was published beside a public file of another");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Runs the forced command a line carries, as sshd would, against a node called `node-b`.
    fn asked(text: &str, request: &str, keys: &Path) -> (Option<i32>, String) {
        let forced = text.lines().last().unwrap().split('"').nth(1).unwrap();
        let args: Vec<String> = forced.split(' ').skip(2).map(str::to_string).collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = answer_probe(&args, request, Some("node-b"), Some(keys), &mut out, &mut err);
        (code, String::from_utf8(out).unwrap())
    }

    #[test]
    fn a_primary_that_is_not_confirmed_may_only_ask_which_node_this_is() {
        let d = dir("probe");
        let keys = authorized_keys_path(&d);
        let own = "ssh-ed25519 AAAAown my laptop\n";
        let staged = with_probe(own, KEY, &command).unwrap().unwrap();
        assert!(staged.starts_with(own) && staged.contains("--key probe-"), "{staged}");
        assert_eq!(asked(&staged, "info", &keys), (Some(0), "{\"node\":\"node-b\"}\n".into()));
        for request in ["", "status", "stop", "job-list", "job-submit e30=", "certificate-read", "certificate-install", "model-have k",
            "night-submit e30=", "git-upload-pack '/jobs/a.git'", "info x", "bash -c id"] {
            assert_eq!(asked(&staged, request, &keys), (Some(2), String::new()), "{request}");
        }
        // It may take itself back, and nothing else goes with it.
        write_private(&keys, &staged).unwrap();
        assert_eq!(asked(&staged, "unpair", &keys), (Some(0), "unpaired\n".into()));
        assert_eq!(std::fs::read_to_string(&keys).unwrap(), own);
        // A key authorised in full is not the probe's to answer.
        assert_eq!(asked(&with_authorised("", KEY, &command).unwrap(), "info", &keys).0, None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn every_change_of_the_keys_waits_for_the_one_that_goes_on() {
        type Change = fn(&Path);
        let changes: [(&str, Change); 4] = [
            ("authorize", |keys| authorize(keys, KEY, &command).unwrap()),
            ("stage", |keys| stage(keys, KEY).unwrap()),
            ("promote", |keys| promote(keys, KEY, || Ok(None)).unwrap()),
            ("unauthorize", |keys| assert!(unauthorize(keys, &key_tag(KEY).unwrap()).unwrap())),
        ];
        for (name, change) in changes {
            let d = dir(&format!("lock-{name}"));
            let keys = authorized_keys_path(&d);
            std::fs::create_dir_all(keys.parent().unwrap()).unwrap();
            let before = match name {
                "promote" => with_probe("", KEY, &command).unwrap().unwrap(),
                "unauthorize" => with_authorised("", KEY, &command).unwrap(),
                _ => String::new(),
            };
            std::fs::write(&keys, &before).unwrap();
            // As `NodeServe.keys_lock` holds it.
            let held = std::fs::File::create(keys.with_file_name(".ragon-keys.lock")).unwrap();
            held.lock().unwrap();
            let own = "ssh-ed25519 AAAAown my laptop\n";
            std::thread::scope(|scope| {
                let changing = scope.spawn(|| change(&keys));
                std::thread::sleep(std::time::Duration::from_millis(300));
                assert!(!changing.is_finished(), "{name} did not wait");
                std::fs::write(&keys, format!("{own}{before}")).unwrap();
                held.unlock().unwrap();
                changing.join().unwrap();
            });
            let after = std::fs::read_to_string(&keys).unwrap();
            assert!(after.starts_with(own) && after != format!("{own}{before}"), "{name}: {after}");
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn keys_that_cannot_be_read_are_not_written_over() {
        let d = dir("stage");
        let keys = authorized_keys_path(&d);
        stage(&keys, KEY).unwrap();
        assert!(std::fs::read_to_string(&keys).unwrap().contains("--key probe-"), "a new file");
        let unreadable = [&b"ssh-ed25519 AAAAown "[..], &[0xff, 0xfe]].concat();
        std::fs::write(&keys, &unreadable).unwrap();
        assert!(stage(&keys, KEY).is_err() && promote(&keys, KEY, || Ok(None)).is_err());
        assert_eq!(std::fs::read(&keys).unwrap(), unreadable);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn authorize_leaves_a_key_file_it_cannot_read() {
        let home = tempfile::tempdir().unwrap();
        let keys = authorized_keys_path(home.path());
        authorize(&keys, KEY, &command).unwrap();
        assert_eq!(std::fs::read_to_string(&keys).unwrap(), with_authorised("", KEY, &command).unwrap());

        let before = b"ssh-ed25519 AAAAown \xff\n";
        std::fs::write(&keys, before).unwrap();
        let result = authorize(&keys, KEY, &command);
        assert_eq!(std::fs::read(&keys).unwrap(), before);
        assert!(result.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn authorize_leaves_a_key_file_without_read_permission() {
        use std::os::unix::fs::PermissionsExt;

        let home = tempfile::tempdir().unwrap();
        let keys = authorized_keys_path(home.path());
        std::fs::create_dir(keys.parent().unwrap()).unwrap();
        let before = b"ssh-ed25519 AAAAown owned\n";
        std::fs::write(&keys, before).unwrap();
        let original_permissions = std::fs::metadata(&keys).unwrap().permissions();
        std::fs::set_permissions(&keys, std::fs::Permissions::from_mode(0o200)).unwrap();
        if std::fs::read(&keys).is_ok() {
            // A privileged test account may read despite the mode bits.
            return;
        }
        let result = authorize(&keys, KEY, &command);
        std::fs::set_permissions(&keys, original_permissions).unwrap();
        assert_eq!(std::fs::read(&keys).unwrap(), before);
        assert!(result.is_err());
    }

    /// Tracker #1559: what a pairing request asks before it says that the primary's key is gone.
    #[test]
    fn a_key_is_looked_for_in_full_and_staged() {
        let d = dir("looked-for");
        let keys = authorized_keys_path(&d);
        let key = "ssh-ed25519 AAAAsecond ragon-admin-primary-v1:node-b:node-n:AAAA";
        let look = || (holds(&keys, key).unwrap(), lets_in(&keys, "node-b").unwrap());
        assert_eq!(look(), (false, false), "no file");
        std::fs::write(&keys, "ssh-ed25519 AAAAsecond own\n").unwrap();
        assert_eq!(look(), (false, false), "a line of the user's own");
        stage(&keys, key).unwrap();
        assert_eq!(look(), (true, false), "staged");
        promote(&keys, key, || Ok(None)).unwrap();
        assert_eq!((look(), lets_in(&keys, "node-a")), ((true, true), Ok(false)));
        std::fs::write(&keys, "").unwrap();
        authorize(&keys, "ssh-ed25519 AAAAlaptop c", &command).unwrap();
        assert_eq!(look(), (false, true), "a line that names nobody may be the primary's");
        std::fs::write(&keys, [0xff, 0xfe]).unwrap();
        assert!(holds(&keys, key).is_err() && lets_in(&keys, "node-b").is_err());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_confirmed_primary_gets_the_full_line_in_place_of_the_probe() {
        let own = "ssh-ed25519 AAAAown my laptop\n";
        let full = with_authorised(own, KEY, &command).unwrap();
        let staged = with_probe(own, KEY, &command).unwrap().unwrap();
        assert_eq!(with_probe(&staged, KEY, &command).unwrap(), Some(staged.clone()), "staged once");
        assert_eq!(with_probe_promoted(&staged, KEY, &command).unwrap(), Some(full.clone()));
        assert_eq!(with_authorised(&staged, KEY, &command).unwrap(), full, "sshd reads the first line of a key: no probe may stay");
        assert_eq!(with_probe(&full, KEY, &command).unwrap(), None, "a full key is never cut down");
        assert_eq!(with_probe_promoted(&full, KEY, &command).unwrap(), Some(full));
        assert_eq!(with_probe_promoted(own, KEY, &command).unwrap(), None, "nothing was staged");
        assert_eq!(with_probe_promoted(&staged, "ssh-ed25519 AAAAother b", &command).unwrap(), None);
    }
}

#[cfg(all(test, unix))]
#[path = "node_pair_ends_tests.rs"]
mod ends_tests;
