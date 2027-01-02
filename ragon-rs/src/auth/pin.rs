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
//! authority renews is no change; another node of that authority at the name is one (tracker #2508).

use std::ffi::OsString;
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
    let outcome = check_or_pin_without_copies(codex_home, node_id, presented)?;
    if matches!(outcome, Outcome::Known(_)) {
        refresh_copies(codex_home, &[node_id], presented);
    }
    Ok(outcome)
}

fn check_or_pin_without_copies(home: &Path, id: &str, presented: &str) -> anyhow::Result<Outcome> {
    let target = path(home, id);
    let _lock = lock_pins(&target)?;
    match held_authority_matches(&target, presented)? {
        Some(true) => {
            renew_pin_locked(home, &target, presented)?;
            Ok(Outcome::Known(target))
        }
        Some(false) => Ok(Outcome::Changed),
        None => {
            // What was proven by a pin now gone counts for nothing.
            remove_beside(home, id)?;
            write_private(&target, presented.as_bytes())?;
            Ok(Outcome::Pinned(target))
        }
    }
}

/// What [`meet`] would find of a primary reached at `gate` under the name `host`, with nothing written:
/// `Known` with the file that holds `presented`, `Changed`, or `None` for one never confirmed here.
///
/// # Errors
/// The store cannot be read, or the certificate or the id could not be kept in it.
pub(crate) fn look(codex_home: &Path, gate: &str, host: &str, node_id: &str, presented: &str) -> anyhow::Result<Option<Outcome>> {
    storable(node_id, presented)?;
    if replaces(codex_home, trusted_at(codex_home, host)?.as_deref(), node_id, presented)? {
        return Ok(Some(Outcome::Changed));
    }
    if let Some(kept) = known_beside(codex_home, gate, node_id, presented)? {
        return Ok(Some(Outcome::Known(kept)));
    }
    let target = path(codex_home, node_id);
    Ok(held_authority_matches(&target, presented)?.map(|same| if same { Outcome::Known(target) } else { Outcome::Changed }))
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

fn held_authority_matches(path: &Path, presented: &str) -> std::io::Result<Option<bool>> {
    let stored = read_file(path).map_err(|why| std::io::Error::other(format!("{}: {why}", path.display())))?;
    Ok(stored.map(|stored| same_authority(&String::from_utf8_lossy(&stored), presented)))
}

pub(super) fn authority_cache(home: &Path, digest: &str) -> PathBuf {
    home.join("authorities").join(format!("{digest}.pem"))
}

pub(super) fn bound_authority(home: &Path, id: &str, digest: &str) -> anyhow::Result<Option<String>> {
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Ok(None);
    }
    for file in [authority_cache(home, &digest.to_ascii_lowercase()), path(home, id), door_path(home, id), machine_path(home, id)] {
        if let Some(bytes) = read_file(&file).map_err(anyhow::Error::msg)?
            && let Ok(cert) = String::from_utf8(bytes)
            && fingerprint(&cert).eq_ignore_ascii_case(digest)
        {
            return Ok(Some(cert));
        }
    }
    Ok(None)
}

fn read_pin_text(target: &Path) -> anyhow::Result<Option<String>> {
    let Some(bytes) = read_file(target).map_err(anyhow::Error::msg)? else { return Ok(None) };
    Ok(Some(String::from_utf8(bytes)?))
}

fn renew_pin_locked(home: &Path, target: &Path, presented: &str) -> anyhow::Result<bool> {
    let Some(old) = read_pin_text(target)? else { return Ok(false) };
    renew_matching_pin_locked(home, target, &old, presented)
}

fn renew_matching_pin_locked(home: &Path, target: &Path, old: &str, presented: &str) -> anyhow::Result<bool> {
    if !same_authority(old, presented) {
        return Ok(false);
    }
    if !same(old, presented) {
        // Keep the original DER reachable by the old binding if the process stops here.
        let archive = authority_cache(home, &fingerprint(old));
        write_private(&archive, old.as_bytes())?;
        write_private(target, presented.as_bytes())?;
    }
    Ok(true)
}

fn refresh_known_pin(home: &Path, file: &Path, presented: &str) -> anyhow::Result<()> {
    let _lock = lock_pins(file)?;
    anyhow::ensure!(renew_pin_locked(home, file, presented)?, "The pinned authority changed. Try again.");
    Ok(())
}

pub(super) fn refresh_known(home: &Path, id: &str, file: &Path, presented: &str) -> anyhow::Result<()> {
    refresh_known_pin(home, file, presented)?;
    let name = if is_of_door(file) { format!("{id}-door") } else { id.to_string() };
    refresh_copies(home, &[&name], presented);
    Ok(())
}

pub(super) fn renew_held(home: &Path, id: &str, presented: &str) -> anyhow::Result<()> {
    let primary = path(home, id);
    let lock = lock_pins(&primary)?;
    // The primary was already proven. An unreadable copy cannot vouch for a renewal.
    let renew_copy = |target: &Path| match read_pin_text(target) {
        Ok(Some(old)) => renew_matching_pin_locked(home, target, &old, presented),
        Ok(None) | Err(_) => Ok(false),
    };
    let main = renew_copy(&primary)?;
    let door = renew_copy(&door_path(home, id))?;
    let machine = renew_copy(&machine_path(home, id))?;
    drop(lock);
    let door_id = format!("{id}-door");
    let names: Vec<_> = [(main || machine, id), (door, door_id.as_str())].into_iter()
        .filter_map(|(matched, name)| matched.then_some(name)).collect();
    refresh_copies(home, &names, presented);
    Ok(())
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
    /// Its cluster's authority (PEM), where the machine proved another one than `presented` to be that.
    pub cluster: Option<String>,
}

/// What a refusal at an address adds: the certificate may cover only the primary's name (#5611). Empty at a name.
pub(crate) fn by_name_hint(host: &str) -> &'static str {
    if host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_err() {
        return "";
    }
    " If your primary has a name, reach it by that: ragon login --primary https://<name>:8000"
}

impl std::fmt::Display for Replaced {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} was replaced or set up again: its certificate is not the one this computer remembers. \
             To use the new one, sign in again: ragon login.{}",
            self.host,
            by_name_hint(&self.host)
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
        // Another node of a cluster this computer knows, met before: what is held of it stays.
        let known = self.former.is_some() && holds(codex_home, &self.node_id, &self.presented)?;
        if !known && held_matches(&target, &self.presented)? != Some(true) {
            write_private(&target, self.presented.as_bytes())?;
            // The page's certificate and those beside the pin went with the old one, as in [`reset`].
            remove(&target.with_file_name("web-ca.pem"))?;
            remove_beside(codex_home, &self.node_id)?;
        }
        // By it a former primary that is on again is known for one of the same cluster (tracker #2559).
        if let Some(cluster) = &self.cluster
            && !holds(codex_home, &self.node_id, cluster)?
        {
            storable(&self.node_id, cluster)?;
            write_private(&door_path(codex_home, &self.node_id), cluster.as_bytes())?;
        }
        write_private(&record, self.node_id.as_bytes())?;
        Ok(target)
    }
}

/// Where the cluster's authority is kept for the primary `node_id`: what its door shows (port 443,
/// tracker #2047), beside the pin it was proven by and never in its place. It is no pin itself: it counts
/// only while there is one, and goes with it.
fn door_path(codex_home: &Path, node_id: &str) -> PathBuf {
    path(codex_home, node_id).with_file_name(DOOR_FILE)
}

const DOOR_FILE: &str = "door-ca.pem";
const MACHINE_FILE: &str = "machine-ca.pem";

/// Where the machine's own authority is kept for a primary first met at its door, whose pin is the
/// cluster's (tracker #2321): what its model port shows, and any port at its VPN name. As the door's,
/// it is no pin itself.
fn machine_path(codex_home: &Path, node_id: &str) -> PathBuf {
    path(codex_home, node_id).with_file_name(MACHINE_FILE)
}

/// The file with the authority that the machine of the primary `node_id` shows at its model port and at
/// its VPN name: its own, once that was proven at the door, else the pin.
pub(crate) fn of_machine(codex_home: &Path, node_id: &str) -> PathBuf {
    let pin = path(codex_home, node_id);
    let own = machine_path(codex_home, node_id);
    if pin.is_file() && own.is_file() { own } else { pin }
}

/// Removes what was proven by the pin of `node_id`.
fn remove_beside(codex_home: &Path, node_id: &str) -> std::io::Result<()> {
    remove(&door_path(codex_home, node_id))?;
    remove(&machine_path(codex_home, node_id))
}

/// Whether `file`, one of this store's, holds the authority of a door.
pub(crate) fn is_of_door(file: &Path) -> bool {
    file.file_name().is_some_and(|name| name == DOOR_FILE)
}

/// Whether `gate` is the address of a door. At an overlay name the pin alone counts (REMOTE_ACCESS §16.4.1).
pub(crate) fn is_door(gate: &str) -> bool {
    !crate::proxy::is_overlay_host(gate) && reqwest::Url::parse(gate.trim()).is_ok_and(|url| url.scheme() == "https" && url.port_or_known_default() == Some(ragon_node_locator::DOOR_PORT))
}

/// Whether the primary shows its cluster's certificate at `gate`, its own id in it. For `localhost` a door
/// shows the model port's own (`ClusterTls.door_server_context` in dreamference/node/cluster_tls.py).
pub(crate) fn shows_door(gate: &str) -> bool {
    is_door(gate) && crate::proxy::parsed_host(gate).is_some_and(|host| ragon_node_locator::shows_door(&host, ragon_node_locator::DOOR_PORT))
}

/// What a client that calls the primary `node_id` at `gate` trusts: `pem`, the authority of
/// [`path_at`], for that primary alone.
pub(crate) fn trust(pem: &[u8], node_id: &str, gate: &str) -> ragon_remote_node::primary_trust::Trust {
    ragon_remote_node::primary_trust::Trust { pem: pem.to_vec(), node: Some(node_id.to_string()), at_door: shows_door(gate), system: false, any_name: false }
}

/// The id of the primary whose authority `file` is, when it is one of this store's.
pub(crate) fn node_of(file: &Path) -> Option<String> {
    let folder = file.parent()?;
    let own = ["ca.pem", DOOR_FILE, MACHINE_FILE].iter().any(|name| file.ends_with(name)) && folder.parent()?.ends_with("nodes");
    own.then(|| folder.file_name()?.to_str().map(str::to_string)).flatten()
}

/// The file with the authority that the primary `node_id` shows at `gate`: the cluster's at its door,
/// once that was proven, else the pin; elsewhere [`of_machine`].
pub(crate) fn path_at(codex_home: &Path, node_id: &str, gate: &str) -> PathBuf {
    if !is_door(gate) {
        return of_machine(codex_home, node_id);
    }
    let pin = path(codex_home, node_id);
    let door = door_path(codex_home, node_id);
    if pin.is_file() && door.is_file() { door } else { pin }
}

/// The authority kept beside the pin for `gate` when `presented` is that one; `None` leaves the question
/// to [`meet`]. Nothing is written.
///
/// # Errors
/// The kept file cannot be read.
pub(crate) fn known_beside(codex_home: &Path, gate: &str, node_id: &str, presented: &str) -> anyhow::Result<Option<PathBuf>> {
    let kept = path_at(codex_home, node_id, gate);
    Ok((kept != path(codex_home, node_id) && held_authority_matches(&kept, presented)? == Some(true)).then_some(kept))
}

/// [`known_beside`] for the primary met at `host`, the name in `gate`, which is remembered as the one
/// trusted there; `None` too when it took another one's place ([`replaces`]).
///
/// # Errors
/// The store cannot be read or written.
pub(crate) fn meet_beside(codex_home: &Path, gate: &str, host: &str, node_id: &str, presented: &str) -> anyhow::Result<Option<PathBuf>> {
    let record = name_file(codex_home, host);
    let _names = lock_pins(&record)?;
    let trusted = trusted_at(codex_home, host)?;
    if replaces(codex_home, trusted.as_deref(), node_id, presented)? {
        return Ok(None);
    }
    let kept = known_beside(codex_home, gate, node_id, presented)?;
    if let Some(path) = &kept {
        refresh_known_pin(codex_home, path, presented)?;
        if trusted.as_deref() != Some(node_id) {
            write_private(&record, node_id.as_bytes())?;
        }
        drop(_names);
        let name = if is_of_door(path) { format!("{node_id}-door") } else { node_id.to_string() };
        refresh_copies(codex_home, &[&name], presented);
    }
    Ok(kept)
}

/// The authorities held of `node_id`: its pin, and what was proven by it. None without a pin.
fn authorities(codex_home: &Path, node_id: &str) -> anyhow::Result<Vec<String>> {
    let Some(pin) = held(codex_home, node_id)? else { return Ok(Vec::new()) };
    let mut all = vec![pin];
    for file in [door_path(codex_home, node_id), machine_path(codex_home, node_id)] {
        let bytes = read_file(&file).map_err(|why| anyhow::anyhow!("{}: {why}", file.display()))?;
        all.extend(bytes.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()));
    }
    Ok(all)
}

/// Whether `presented` is one of the authorities held of `node_id`.
fn holds(codex_home: &Path, node_id: &str, presented: &str) -> anyhow::Result<bool> {
    Ok(authorities(codex_home, node_id)?.iter().any(|one| same_authority(one, presented)))
}

/// The pin of `node_id`, as text; `None` when there is none.
///
/// # Errors
/// There is one and it cannot be read: that is no first contact.
pub(crate) fn held(codex_home: &Path, node_id: &str) -> anyhow::Result<Option<String>> {
    let file = path(codex_home, node_id);
    let bytes = read_file(&file).map_err(|why| anyhow::anyhow!("{}: {why}", file.display()))?;
    Ok(bytes.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
}

/// Whether two certificates are the same, whatever their line endings.
pub(crate) fn same(one: &str, other: &str) -> bool {
    canonical(one) == canonical(other)
}

/// Keeps `presented`, the authority at the door of the primary `node_id`, which was just proven under
/// `pinned`, the pin held for it. The pin stays as it is. Returns the file, and whether it is news.
///
/// # Errors
/// The store cannot be written, the certificate is too large for it, or another process changed the pin.
pub(crate) fn keep_door(codex_home: &Path, host: &str, node_id: &str, pinned: &str, presented: &str) -> anyhow::Result<(PathBuf, bool)> {
    keep_beside(codex_home, host, node_id, pinned, presented, door_path(codex_home, node_id))
}

/// Keeps `own`, the authority of the machine of the primary `node_id`, which its door just proved under
/// `pinned`, the cluster's authority held for it, as [`keep_door`] does.
///
/// # Errors
/// As [`keep_door`].
pub(crate) fn keep_machine(codex_home: &Path, host: &str, node_id: &str, pinned: &str, own: &str) -> anyhow::Result<(PathBuf, bool)> {
    keep_beside(codex_home, host, node_id, pinned, own, machine_path(codex_home, node_id))
}

fn keep_beside(codex_home: &Path, host: &str, node_id: &str, pinned: &str, presented: &str, file: PathBuf) -> anyhow::Result<(PathBuf, bool)> {
    storable(node_id, presented)?;
    let record = name_file(codex_home, host);
    let _names = lock_pins(&record)?;
    let pin = path(codex_home, node_id);
    let _lock = lock_pins(&pin)?;
    anyhow::ensure!(held_matches(&pin, pinned)? == Some(true), "The certificate of {node_id} was changed by another program. Try again.");
    let news = held_matches(&file, presented)? != Some(true);
    if news {
        write_private(&file, presented.as_bytes())?;
    }
    write_private(&record, node_id.as_bytes())?;
    Ok((file, news))
}

/// Removes `file`; one that is not there is as good.
fn remove(file: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(file) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The bytes (DER) of `pem`; `None` unless it is one whole certificate and nothing but white space
/// around it. What is cut off, labelled as something else or more than one is never half read.
fn der(pem: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let body = pem.trim().strip_prefix("-----BEGIN CERTIFICATE-----")?.strip_suffix("-----END CERTIFICATE-----")?;
    if !body.starts_with(['\r', '\n']) || !body.ends_with(['\r', '\n']) {
        return None;
    }
    base64::engine::general_purpose::STANDARD.decode(canonical(body)).ok().filter(|der| !der.is_empty())
}

/// One definite-length DER value. Return both its original encoding and its contents.
fn take_der<'a>(input: &mut &'a [u8], tag: u8) -> Option<(&'a [u8], &'a [u8])> {
    let source = *input;
    let (&actual, rest) = source.split_first()?;
    let (&first, rest) = rest.split_first()?;
    if actual != tag {
        return None;
    }
    let (length, rest) = if first < 128 {
        (usize::from(first), rest)
    } else {
        let count = usize::from(first & 127);
        if count == 0 || count > std::mem::size_of::<usize>() {
            return None;
        }
        let (bytes, rest) = rest.split_at_checked(count)?;
        if bytes[0] == 0 {
            return None;
        }
        let length = bytes.iter().fold(0usize, |n, b| (n << 8) | usize::from(*b));
        if length < 128 {
            return None;
        }
        (length, rest)
    };
    let (contents, remaining) = rest.split_at_checked(length)?;
    let encoded = &source[..source.len() - remaining.len()];
    *input = remaining;
    Some((encoded, contents))
}

struct Authority<'a> {
    tbs: &'a [u8],
    signature: &'a [u8],
    signature_algorithm: &'a [u8],
    key_algorithm: &'a [u8],
    key: &'a [u8],
    // These are the two slices of the signed body around its serial number and validity.
    issuer_and_algorithm: &'a [u8],
    subject_key_and_extensions: &'a [u8],
    validity: &'a [u8],
}

impl<'a> Authority<'a> {
    fn parse(mut bytes: &'a [u8]) -> Option<Self> {
        let (_, mut envelope) = take_der(&mut bytes, 0x30)?;
        let (tbs, mut fields) = take_der(&mut envelope, 0x30)?;
        let (_, signature_algorithm) = take_der(&mut envelope, 0x30)?;
        let (_, signature) = take_der(&mut envelope, 0x03)?;
        if !bytes.is_empty() || !envelope.is_empty() {
            return None;
        }
        let (_, version) = take_der(&mut fields, 0xa0)?;
        if version != [0x02, 0x01, 0x02] {
            return None;
        }
        take_der(&mut fields, 0x02)?;
        let issuer_and_algorithm = fields;
        let (_, algorithm) = take_der(&mut fields, 0x30)?;
        let (_, issuer) = take_der(&mut fields, 0x30)?;
        let issuer_and_algorithm = &issuer_and_algorithm[..issuer_and_algorithm.len() - fields.len()];
        let (_, validity) = take_der(&mut fields, 0x30)?;
        let subject_key_and_extensions = fields;
        let (_, subject) = take_der(&mut fields, 0x30)?;
        let (_, mut spki) = take_der(&mut fields, 0x30)?;
        let (_, key_algorithm) = take_der(&mut spki, 0x30)?;
        let (_, key) = take_der(&mut spki, 0x03)?;
        if !spki.is_empty() || issuer != subject || algorithm != signature_algorithm {
            return None;
        }
        // The remainder stays byte-for-byte identical, including every extension and its
        // critical bit. Also require an explicit CA basic constraint before treating it as one.
        for tag in [0x81, 0x82] {
            if fields.first() == Some(&tag) {
                take_der(&mut fields, tag)?;
            }
        }
        let (_, mut extensions) = take_der(&mut fields, 0xa3)?;
        let (_, mut entries) = take_der(&mut extensions, 0x30)?;
        if !fields.is_empty() || !extensions.is_empty() {
            return None;
        }
        let mut ca = false;
        while !entries.is_empty() {
            let (_, mut extension) = take_der(&mut entries, 0x30)?;
            let (_, oid) = take_der(&mut extension, 0x06)?;
            if extension.first() == Some(&0x01) {
                take_der(&mut extension, 0x01)?;
            }
            let (_, value) = take_der(&mut extension, 0x04)?;
            if !extension.is_empty() {
                return None;
            }
            if oid == [0x55, 0x1d, 0x13] {
                let mut value = value;
                let (_, mut constraints) = take_der(&mut value, 0x30)?;
                let (_, is_ca) = take_der(&mut constraints, 0x01)?;
                if ca || is_ca != [0xff] || !value.is_empty() {
                    return None;
                }
                ca = true;
            }
        }
        ca.then_some(Self {
            tbs, signature: signature.strip_prefix(&[0])?, signature_algorithm,
            key_algorithm, key: key.strip_prefix(&[0])?, issuer_and_algorithm,
            subject_key_and_extensions, validity,
        })
    }

    fn dates(&self) -> Option<(chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>)> {
        fn date(input: &mut &[u8]) -> Option<chrono::DateTime<chrono::Utc>> {
            let tag = *input.first()?;
            let (_, bytes) = take_der(input, tag)?;
            let text = std::str::from_utf8(bytes).ok()?;
            let text = match tag {
                0x17 if text.len() == 13 => {
                    let year = text.get(..2)?.parse::<u8>().ok()?;
                    format!("{}{text}", if year < 50 { "20" } else { "19" })
                }
                0x18 if text.len() == 15 => text.to_string(),
                _ => return None,
            };
            chrono::NaiveDateTime::parse_from_str(&text, "%Y%m%d%H%M%SZ").ok().map(|date| date.and_utc())
        }

        let mut fields = self.validity;
        let dates = (date(&mut fields)?, date(&mut fields)?);
        fields.is_empty().then_some(dates)
    }

    fn verifies_with(&self, old: &Self) -> bool {
        rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms.all.iter().any(|algorithm| {
            algorithm.public_key_alg_id().as_ref() == old.key_algorithm
                && algorithm.signature_alg_id().as_ref() == self.signature_algorithm
                && algorithm.verify_signature(old.key, self.tbs, self.signature).is_ok()
        })
    }
}

/// Do not use a self-issued CA outside the dates written on it. TLS libraries can
/// omit this check on a trust anchor even while checking the leaf's dates.
pub(super) fn check_authority_dates(pem: &str) -> anyhow::Result<()> {
    if let Some(bytes) = der(pem)
        && let Some(authority) = Authority::parse(&bytes)
    {
        let (start, end) = authority.dates().context("The primary's authority has invalid validity dates.")?;
        let now = chrono::Utc::now();
        anyhow::ensure!(start <= now && now < end,
            "The primary's authority is outside its validity dates ({} to {}). Ask the node owner to renew it, then retry.",
            start.format("%Y-%m-%d"), end.format("%Y-%m-%d"));
    }
    Ok(())
}

/// For a saved pin, accept an in-date successor that changes only validity and serial.
pub(crate) fn same_authority(held: &str, presented: &str) -> bool {
    if same(held, presented) {
        return true;
    }
    successor(held, presented).unwrap_or(false)
}

fn successor(held: &str, presented: &str) -> Option<bool> {
    let old = der(held)?;
    let new = der(presented)?;
    let old = Authority::parse(&old)?;
    let new = Authority::parse(&new)?;
    let now = chrono::Utc::now();
    let (starts, ends) = new.dates()?;
    Some(old.issuer_and_algorithm == new.issuer_and_algorithm
        && old.subject_key_and_extensions == new.subject_key_and_extensions
        && starts <= now && now < ends
        && new.verifies_with(&old))
}

/// Whether what a node answers as its authority is one whole certificate.
pub(crate) fn is_certificate(pem: &str) -> bool {
    der(pem).is_some()
}

/// The SHA-256 of a PEM certificate's bytes, in lower-case hex; of the text when it is no PEM.
pub fn fingerprint(pem: &str) -> String {
    use sha2::Digest as _;
    let bytes = der(pem).unwrap_or_else(|| canonical(pem).into_bytes());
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

/// Whether `node_id` took the place of the id last `trusted` at its name, of which a pin is held
/// (FRONTDOOR OP24, tracker #2508). One that was never met did. One that was, a former primary that is
/// switched on again, did when both are of one cluster: an authority held of the other is `presented` or
/// held of this one. With none in common they are two clusters of one name, both trusted. Nothing is
/// written.
///
/// # Errors
/// A pin, or what is kept beside it, cannot be read.
pub(crate) fn replaces(codex_home: &Path, trusted: Option<&str>, node_id: &str, presented: &str) -> anyhow::Result<bool> {
    let Some(former) = trusted.filter(|former| *former != node_id) else { return Ok(false) };
    let theirs = authorities(codex_home, former)?;
    if theirs.is_empty() {
        return Ok(false);
    }
    let own = authorities(codex_home, node_id)?;
    Ok(own.is_empty() || theirs.iter().any(|one| same_authority(one, presented) || own.iter().any(|other| same_authority(one, other) || same_authority(other, one))))
}

/// Whether `node_id` and the other id last trusted at `host` are both held with no authority in common: two
/// clusters of one name, as far as is known here.
///
/// # Errors
/// As [`replaces`], or the record of the name cannot be read.
pub(crate) fn seems_another_cluster(codex_home: &Path, host: &str, node_id: &str, presented: &str) -> anyhow::Result<bool> {
    let trusted = trusted_at(codex_home, host)?.filter(|former| former != node_id);
    let Some(former) = trusted else { return Ok(false) };
    let both = held(codex_home, &former)?.is_some() && held(codex_home, node_id)?.is_some();
    Ok(both && !replaces(codex_home, Some(&former), node_id, presented)?)
}

/// Whether `presented` is an authority of the primary last trusted at `host`: then a machine that does
/// not prove to be the one it says it is needs no question, it is refused.
///
/// # Errors
/// The record of the name, or what is held of that primary, cannot be read.
pub(crate) fn is_known_at(codex_home: &Path, host: &str, presented: &str) -> anyhow::Result<bool> {
    trusted_at(codex_home, host)?.map_or(Ok(false), |id| holds(codex_home, &id, presented))
}

/// [`check_or_pin`] for a primary reached at `host`, a name or an address without its port.
///
/// First contact is remembered silently. It is a change when the id holds another certificate, or
/// when it took the place of another id at `host` ([`replaces`]). Between two clusters of the same
/// name, both trusted, there is no such change, so a computer that moves between them asks at most once.
///
/// # Errors
/// The store cannot be read or written, the certificate is too large for it, or the node gives no id.
pub fn meet(codex_home: &Path, host: &str, node_id: &str, presented: &str) -> anyhow::Result<Outcome> {
    storable(node_id, presented)?;
    let record = name_file(codex_home, host);
    let _names = lock_pins(&record)?;
    let trusted = trusted_at(codex_home, host)?;
    if replaces(codex_home, trusted.as_deref(), node_id, presented)? {
        return Ok(Outcome::Changed);
    }
    let outcome = check_or_pin_without_copies(codex_home, node_id, presented)?;
    if outcome != Outcome::Changed && trusted.as_deref() != Some(node_id) {
        write_private(&record, node_id.as_bytes())?;
    }
    drop(_names);
    if matches!(outcome, Outcome::Known(_)) {
        refresh_copies(codex_home, &[node_id], presented);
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
    let lock = lock_pins(&target)?;
    let machine = of_machine(home, id);
    let pairs = [(&machine, gate), (&target.with_file_name("web-ca.pem"), web)];
    for (file, pem) in &pairs {
        if !pem.is_empty() && held_authority_matches(file, pem)? == Some(false) {
            anyhow::bail!(
                "The join file's certificate for {id} differs from the one this computer holds for {}. Nothing was changed; \
                 if that node was set up again, run `ragon node remote reset-pin --node {id}` first, otherwise ask the node's owner.",
                holder(home, id)
            );
        }
    }
    let mut refresh = Vec::new();
    if store {
        for (file, pem) in pairs {
            if pem.is_empty() {
                continue;
            }
            if held_matches(file, pem)?.is_none() {
                if *file == target {
                    remove_beside(home, id)?;
                }
                write_private(file, pem.as_bytes())?;
            } else if renew_pin_locked(home, file, pem)? {
                refresh.push(pem);
            }
        }
    }
    drop(lock);
    for pem in refresh {
        refresh_copies(home, &[id], pem);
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

/// Forgets the node's local web and gate pins, and what was kept of its door. Returns whether a pin was
/// removed.
pub fn reset(codex_home: &Path, node_id: &str) -> bool {
    let gate = path(codex_home, node_id);
    let Ok(_lock) = lock_pins(&gate) else { return false };
    if remove_beside(codex_home, node_id).is_err() {
        return false;
    }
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
    let write = || -> anyhow::Result<()> {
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
        file.sync_all()?;
        drop(file);
        std::fs::rename(&staging, target)?;
        Ok(())
    };
    write().inspect_err(|_| {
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
        let _ = std::process::Command::new(ragon_safegit::programs::system("icacls.exe")).args(windows_acl_args(file, &user)).output();
    }
    #[cfg(not(windows))]
    let _ = file;
}

/// The commands that add the CA they read as their standard input to the user's own trust store on
/// `os` (`linux`, `macos`), each as a program and arguments. Nothing is system-wide. Paths stay as
/// the system gives them: one that is not Unicode still names its file. Windows needs no command
/// ([`root_store`]).
pub fn trust_commands(os: &str, home: &Path, name: &str) -> Vec<Vec<OsString>> {
    let words = |words: &[&str]| words.iter().map(OsString::from).collect::<Vec<_>>();
    match os {
        "linux" => {
            let mut store = OsString::from("sql:");
            store.push(home.join(".pki").join("nssdb"));
            let mut command = words(&["certutil", "-d"]);
            command.push(store);
            // Without `-i` it reads its input to the end; by a name it asks for a size, and a pipe has none.
            command.extend(words(&["-A", "-t", "C,,", "-n", &format!("ragon-{name}")]));
            vec![command]
        }
        "macos" => {
            let mut command = words(&["security", "add-trusted-cert", "-r", "trustRoot", "-k"]);
            command.push(home.join("Library").join("Keychains").join("login.keychain-db").into());
            command.push("/dev/stdin".into());
            vec![command]
        }
        _ => Vec::new(),
    }
}

/// Where the user's certificate directory keeps the copy the desktop app reads (Linux).
pub fn user_certificate_copy(home: &Path, name: &str) -> PathBuf {
    home.join(".local").join("share").join("ca-certificates").join(format!("ragon-{name}.crt"))
}

fn copy_notice(
    place: &str,
    copy: &str,
    presented: &str,
    now: chrono::DateTime<chrono::Utc>,
    remedy: &str,
) -> Option<String> {
    if !same_authority(copy, presented) {
        return None;
    }
    let bytes = der(copy)?;
    let (_, end) = Authority::parse(&bytes)?.dates()?;
    let due = end.checked_sub_months(chrono::Months::new(12))?;
    (now >= due).then(|| {
        format!("The authority copy in {place} ends on {}. {remedy}", end.format("%Y-%m-%d"))
    })
}

fn refresh_file_copy(path: &Path, presented: &str) -> anyhow::Result<()> {
    let Some(old) = read_file(path).map_err(anyhow::Error::msg)? else { return Ok(()) };
    let old = std::str::from_utf8(&old)?;
    if !same(old, presented) && same_authority(old, presented) {
        write_private(path, presented.as_bytes())?;
        let read_back = read_file(path).map_err(anyhow::Error::msg)?.context("the copy disappeared")?;
        anyhow::ensure!(same(std::str::from_utf8(&read_back)?, presented), "the store still shows a different certificate");
    }
    Ok(())
}

fn copy_warning(
    path: &Path,
    presented: &str,
    now: chrono::DateTime<chrono::Utc>,
    remedy: &str,
) -> Option<String> {
    let copy = read_file(path).ok()??;
    copy_notice(&path.display().to_string(), std::str::from_utf8(&copy).ok()?, presented, now, remedy)
}

/// Serializes a native store attempt for one certificate across starts. A declined prompt is
/// remembered in the launcher home. A failed operation or a stopped process can be retried.
fn refresh_user_store(
    home: &Path,
    presented: &str,
    can_ask: impl FnOnce() -> bool + Send + 'static,
    wait: std::time::Duration,
    work: impl FnOnce() -> anyhow::Result<bool> + Send + 'static,
) -> bool {
    let dir = home.join("trust-store-renewals");
    let digest = fingerprint(presented);
    at_most(wait, std::thread::Builder::new(), move || {
        if !can_ask() {
            return Ok(());
        }
        std::fs::create_dir_all(&dir)?;
        let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true)
            .open(dir.join(format!("{digest}.lock")))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
            Err(std::fs::TryLockError::Error(why)) => return Err(why.into()),
        }
        let refused = dir.join(format!("{digest}.declined"));
        if !refused.try_exists()? && !work()? {
            write_private(&refused, b"declined\n")?;
            eprintln!("The renewed authority was declined in this account's trust store. A browser may warn about the node's page.");
        }
        Ok(())
    }, |why| {
        eprintln!("Could not refresh the authority copy in this account's trust store: {why}. Retry on the next connection.");
    })
}

/// The platform decides how to read or add a certificate. Only a matching old copy authorizes
/// an update, and the new text must read back before the update counts. False records a refusal.
fn update_user_store(
    presented: &str,
    mut read: impl FnMut() -> anyhow::Result<Vec<String>>,
    add: impl FnOnce() -> anyhow::Result<bool>,
) -> anyhow::Result<bool> {
    let copies = read()?;
    if copies.iter().any(|copy| same(copy, presented))
        || !copies.iter().any(|copy| same_authority(copy, presented))
    {
        return Ok(true);
    }
    if !add()? {
        return Ok(false);
    }
    anyhow::ensure!(read()?.iter().any(|copy| same(copy, presented)), "the store did not read back the renewed certificate");
    Ok(true)
}

fn refresh_copies(codex_home: &Path, ids: &[&str], presented: &str) {
    if ids.is_empty() || check_authority_dates(presented).is_err() {
        return;
    }
    // Unit tests explicitly place stand-ins under their private launcher home.
    #[cfg(test)]
    let home = codex_home.to_path_buf();
    #[cfg(not(test))]
    let Some(home) = ragon_node_locator::home_dir() else { return };

    let names: Vec<String> = ids.iter().map(|id| id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect()).collect();
    if cfg!(target_os = "linux") {
        for name in &names {
            let copy = user_certificate_copy(&home, name);
            if copy.is_file()
                && let Err(why) = lock_pins(&copy).and_then(|_lock| refresh_file_copy(&copy, presented))
            {
                eprintln!("Could not refresh the authority copy in {}: {why:#}. Retry on the next connection.", copy.display());
            }
        }
    }

    #[cfg(not(test))]
    {
        if !(cfg!(windows) && std::env::var_os("RAGON_TEST_CASE_FILE").is_some()) && is_certificate(presented) {
            let pem = presented.to_string();
            refresh_user_store(codex_home, presented, can_ask_about_store, TRUST_STORE_WAIT, move || {
                for name in names {
                    if !refresh_native_copy(&home, &name, &pem)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            });
        }
        for id in ids {
            if let Some(copy) = crate::remote_join::system_store().and_then(|store| store.file_for(id)) {
                if let Some(notice) = copy_warning(&copy, presented, chrono::Utc::now(), "To refresh the system store, run ragon node remote trust-ca (asks for sudo).") {
                    eprintln!("{notice}");
                }
            }
        }
        for var in ["SSL_CERT_FILE", "NODE_EXTRA_CA_CERTS", "REQUESTS_CA_BUNDLE"] {
            if let Some(path) = std::env::var_os(var)
                && let Some(notice) = copy_warning(Path::new(&path), presented, chrono::Utc::now(), "Replace this copy with the current authority exported from the node.")
            {
                eprintln!("{notice}");
            }
        }
    }
}

#[cfg(not(test))]
fn can_ask_about_store() -> bool {
    use std::io::IsTerminal as _;

    cfg!(target_os = "linux") || std::io::stdin().is_terminal() || desktop_session()
}

#[cfg(all(not(test), target_os = "macos"))]
fn desktop_session() -> bool {
    std::process::Command::new("/bin/launchctl").arg("managername")
        .output().is_ok_and(|answer| answer.status.success() && answer.stdout.trim_ascii() == b"Aqua")
}

#[cfg(all(not(test), windows))]
fn desktop_session() -> bool {
    use windows_sys::Win32::System::StationsAndDesktops::{
        GetProcessWindowStation, GetUserObjectInformationW, UOI_FLAGS, USEROBJECTFLAGS,
    };

    let mut flags: USEROBJECTFLAGS = unsafe { std::mem::zeroed() };
    let mut needed = 0;
    // SAFETY: the station belongs to this process and both output buffers have the given sizes.
    let read = unsafe {
        GetUserObjectInformationW(GetProcessWindowStation(), UOI_FLAGS, (&mut flags as *mut USEROBJECTFLAGS).cast(),
            std::mem::size_of::<USEROBJECTFLAGS>() as u32, &mut needed)
    };
    read != 0 && crate::winsta::is_visible(flags.dwFlags)
}

#[cfg(all(not(test), not(any(target_os = "macos", windows))))]
fn desktop_session() -> bool {
    false
}

#[cfg(all(not(test), not(windows)))]
fn refresh_native_copy(home: &Path, name: &str, presented: &str) -> anyhow::Result<bool> {
    let os = std::env::consts::OS;
    let commands = trust_commands(os, home, name);
    let Some((program, add)) = commands.first().and_then(|command| command.split_first()) else { return Ok(true) };
    if os == "linux" && !home.join(".pki/nssdb/cert9.db").is_file() {
        return Ok(true);
    }
    let executable = || ragon_safegit::programs::given(program)?.into_program();
    let read = || -> anyhow::Result<Vec<String>> {
        let mut command = executable()?;
        if os == "linux" {
            let store = &add[1];
            command.arg("-d").arg(store).args(["-L", "-a", "-n", &format!("ragon-{name}")]);
        } else {
            command.args(["find-certificate", "-a", "-p"]).arg(&add[4]);
        }
        let output = command.output()?;
        if !output.status.success() {
            return Ok(Vec::new());
        }
        Ok(std::str::from_utf8(&output.stdout)?.split_inclusive("-----END CERTIFICATE-----")
            .filter_map(|block| block.find("-----BEGIN CERTIFICATE-----").map(|start| block[start..].to_string()))
            .collect())
    };
    update_user_store(presented, read, || {
        let mut command = executable()?;
        command.args(add).env("LC_ALL", "C");
        let output = run_certificate_command(command, presented, std::io::pipe()?, os == "macos")?;
        if output.status.success() {
            return Ok(true);
        }
        let error = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
        if os == "macos" && (["canceled by the user", "cancelled by the user", "canceled by user", "cancelled by user",
            "user canceled", "user cancelled"].iter().any(|message| error.contains(message)))
        {
            return Ok(false);
        }
        anyhow::bail!("the trust store command ended with {}", output.status)
    })
}

#[cfg(all(not(test), windows))]
fn refresh_native_copy(_home: &Path, _name: &str, presented: &str) -> anyhow::Result<bool> {
    use base64::Engine as _;
    use windows_sys::Win32::Foundation::{ERROR_CANCELLED, E_ABORT};

    let store = root_store::Store::user_root()?;
    let der = der(presented).context(NOT_A_CERTIFICATE)?;
    let read = || Ok(store.certificates().iter().map(|bytes| {
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        format!("-----BEGIN CERTIFICATE-----\n{encoded}\n-----END CERTIFICATE-----")
    }).collect());
    update_user_store(presented, read, || match store.add(&der) {
        Ok(()) => Ok(true),
        Err(why) if why.raw_os_error().is_some_and(|code| code == ERROR_CANCELLED as i32 || code == (0x8007_0000 | ERROR_CANCELLED) as i32 || code == E_ABORT) => Ok(false),
        Err(why) => Err(why.into()),
    })
}

/// How long a start waits for the user's trust store to take the CA.
const TRUST_STORE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Adds the CA `pem`, the certificate that was just checked and pinned for `node_id`, to the user's
/// trust store, best effort: a failure is one line and only means a browser warns, so nothing here
/// stops a start. It takes the certificate and not the pin's path: a pin that is reset or replaced
/// meanwhile never decides what is trusted.
///
/// Windows and macOS first ask the user in a window of their own. A start waits
/// [`TRUST_STORE_WAIT`] for the answer and goes on; one given later still counts.
pub fn import_into_trust_store(pem: &str, node_id: &str) {
    // On Windows and macOS the store is the account's own wherever HOME points: a test's
    // certificate does not belong in it. Integration tests link the ordinary library; on macOS one
    // of them checks the command itself with a stand-in.
    let integration_test = cfg!(windows) && std::env::var_os("RAGON_TEST_CASE_FILE").is_some();
    if (cfg!(test) && !cfg!(target_os = "linux")) || integration_test {
        return;
    }
    let (pem, id, node) = (pem.to_string(), node_id.to_string(), node_id.to_string());
    let work = move || import_certificate(&pem, &id);
    at_most(TRUST_STORE_WAIT, std::thread::Builder::new(), work, move |why| {
        let why = why.trim_end_matches('.');
        eprintln!("The certificate of {node} was not added to this account's trust store: {why}. A browser may warn about the node's page.");
    });
}

/// Runs `work` on a `thread` of its own and waits at most `limit` for it. Work that takes longer
/// goes on, with all it owns. A failure is told to `say` once, whenever it comes, also when the
/// thread does not start. Returns whether the work ended in time.
fn at_most(
    limit: std::time::Duration,
    thread: std::thread::Builder,
    work: impl FnOnce() -> anyhow::Result<()> + Send + 'static,
    say: impl Fn(&str) + Clone + Send + 'static,
) -> bool {
    let (done, ended) = std::sync::mpsc::channel();
    let tell = say.clone();
    let started = thread.spawn(move || {
        if let Err(why) = work() {
            tell(&format!("{why:#}"));
        }
        let _ = done.send(());
    });
    if let Err(why) = started {
        say(&format!("no thread for it: {why}"));
        return true;
    }
    ended.recv_timeout(limit).is_ok()
}

/// Why no trust store is touched for what is not one whole certificate.
const NOT_A_CERTIFICATE: &str = "it is not one whole certificate";

#[cfg(windows)]
fn import_certificate(pem: &str, _node_id: &str) -> anyhow::Result<()> {
    let der = der(pem).context(NOT_A_CERTIFICATE)?;
    Ok(root_store::Store::user_root()?.add(&der)?)
}

#[cfg(not(windows))]
fn import_certificate(pem: &str, node_id: &str) -> anyhow::Result<()> {
    let home = std::env::var_os("HOME").map(PathBuf::from).context("HOME is not set")?;
    import_by_command(std::env::consts::OS, &home, pem, node_id, &mut |program, args| {
        let mut command = ragon_safegit::programs::given(program)?.into_program()?;
        command.args(args);
        run_with_input(command, pem, std::io::pipe()?, cfg!(target_os = "macos"))
    })
}

/// Runs `command` to its end with `input` as its standard input, through `pipe`.
///
/// `first`: the input is whole in the pipe, and the pipe closed, before the command starts. macOS's
/// command needs that: it asks once, when it opens its input, how much there is. One that does not
/// fit starts nothing. Otherwise the command starts first and reads while this writes, so a pipe of
/// any size will do: Linux gives an account that holds many of them a small one.
#[cfg(not(windows))]
fn run_with_input(
    command: std::process::Command,
    input: &str,
    (reader, writer): (std::io::PipeReader, std::io::PipeWriter),
    first: bool,
) -> anyhow::Result<()> {
    let program = command.get_program().to_os_string();
    let output = run_certificate_command(command, input, (reader, writer), first)?;
    anyhow::ensure!(output.status.success(), "{} ended with {}", program.display(), output.status);
    Ok(())
}

#[cfg(not(windows))]
fn run_certificate_command(
    command: std::process::Command,
    input: &str,
    (reader, mut writer): (std::io::PipeReader, std::io::PipeWriter),
    first: bool,
) -> anyhow::Result<std::process::Output> {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::process::Stdio;
    let program = command.get_program().to_os_string();
    if first {
        // SAFETY: the descriptor is open while `writer` lives; only the flags of this end change.
        let set = unsafe {
            let flags = libc::fcntl(writer.as_raw_fd(), libc::F_GETFL);
            flags != -1 && libc::fcntl(writer.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) != -1
        };
        anyhow::ensure!(set, "the pipe to {} cannot be set up: {}", program.display(), std::io::Error::last_os_error());
        writer.write_all(input.as_bytes()).with_context(|| format!("the pipe to {} does not hold it", program.display()))?;
    }
    // By value: a reader kept here would let the write below wait for a command that has ended.
    let start = |mut command: std::process::Command| command.stdin(reader).stdout(Stdio::null()).stderr(Stdio::piped()).spawn();
    let (child, written) = if first {
        drop(writer);
        (start(command), Ok(()))
    } else {
        let child = start(command);
        let written = if child.is_ok() { writer.write_all(input.as_bytes()) } else { Ok(()) };
        drop(writer);
        (child, written)
    };
    let output = child.with_context(|| format!("{} did not start", program.display()))?.wait_with_output()?;
    if output.status.success() {
        written.with_context(|| format!("{} did not read it whole", program.display()))?;
    }
    Ok(output)
}

/// The largest certificate a command is given: less than a pipe holds on macOS (64 KiB), where it
/// is written whole before anyone reads. A CA is under 4 KiB.
#[cfg(not(windows))]
const MAX_COMMAND_INPUT: usize = 16 << 10;

/// [`import_certificate`] by the commands of `os`, each given to `run`, which returns when it has
/// ended. Each reads `pem` as its standard input, from a pipe ([`run_with_input`]): no file and no
/// name that another account, a changed pin or a changed temporary folder could lead elsewhere.
#[cfg(not(windows))]
fn import_by_command(
    os: &str,
    home: &Path,
    pem: &str,
    node_id: &str,
    run: &mut dyn FnMut(&std::ffi::OsStr, &[OsString]) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    anyhow::ensure!(is_certificate(pem), NOT_A_CERTIFICATE);
    anyhow::ensure!(pem.len() <= MAX_COMMAND_INPUT, "it is larger than {} KiB", MAX_COMMAND_INPUT >> 10);
    let name: String = node_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    let copied = if os == "linux" { write_private(&user_certificate_copy(home, &name), pem.as_bytes()) } else { Ok(()) };
    for command in trust_commands(os, home, &name) {
        if let Some((program, args)) = command.split_first() {
            run(program, args)?;
        }
    }
    copied
}

/// The current user's own Root store, in this process: the certificate goes from memory into the
/// store, with no file or command in between that another account could change.
#[cfg(windows)]
mod root_store {
    use std::io::{Error, Result};

    use windows_sys::Win32::Security::Cryptography::{
        CERT_STORE_ADD_REPLACE_EXISTING, CERT_STORE_PROV_SYSTEM_W, CERT_SYSTEM_STORE_CURRENT_USER_ID, CERT_SYSTEM_STORE_LOCATION_SHIFT,
        CertAddEncodedCertificateToStore, CertCloseStore, CertEnumCertificatesInStore, CertOpenStore, HCERTSTORE, X509_ASN_ENCODING,
    };

    /// An open certificate store, closed when dropped.
    pub(super) struct Store(HCERTSTORE);

    impl Store {
        pub(super) fn user_root() -> Result<Self> {
            let name: Vec<u16> = "Root".encode_utf16().chain(Some(0)).collect();
            // SAFETY: the provider takes a NUL-terminated wide name, which outlives the call.
            Self::opened(unsafe {
                CertOpenStore(CERT_STORE_PROV_SYSTEM_W, 0, 0, CERT_SYSTEM_STORE_CURRENT_USER_ID << CERT_SYSTEM_STORE_LOCATION_SHIFT, name.as_ptr().cast())
            })
        }

        fn opened(store: HCERTSTORE) -> Result<Self> {
            if store.is_null() { Err(Error::last_os_error()) } else { Ok(Self(store)) }
        }

        #[cfg(not(test))]
        pub(super) fn certificates(&self) -> Vec<Vec<u8>> {
            let mut certificates = Vec::new();
            let mut previous = std::ptr::null();
            loop {
                // SAFETY: this store is open and enumeration releases the last context.
                previous = unsafe { CertEnumCertificatesInStore(self.0, previous) };
                if previous.is_null() {
                    return certificates;
                }
                // SAFETY: the bytes live until the next enumeration call.
                let bytes = unsafe {
                    std::slice::from_raw_parts((*previous).pbCertEncoded, (*previous).cbCertEncoded as usize)
                };
                certificates.push(bytes.to_vec());
            }
        }

        /// Adds the certificate, in place of the same one. Windows asks the user first when the
        /// store is the Root store; a no is an error.
        pub(super) fn add(&self, der: &[u8]) -> Result<()> {
            let length = u32::try_from(der.len()).map_err(Error::other)?;
            // SAFETY: the store is open until `self` is dropped, `der` is readable for `length`
            // bytes, and no context is asked back.
            let added = unsafe {
                CertAddEncodedCertificateToStore(self.0, X509_ASN_ENCODING, der.as_ptr(), length, CERT_STORE_ADD_REPLACE_EXISTING, std::ptr::null_mut())
            };
            if added == 0 { Err(Error::last_os_error()) } else { Ok(()) }
        }
    }

    impl Drop for Store {
        fn drop(&mut self) {
            // SAFETY: opened by this value and closed only here.
            unsafe { CertCloseStore(self.0, 0) };
        }
    }

    #[cfg(test)]
    mod tests {
        use windows_sys::Win32::Security::Cryptography::CERT_STORE_PROV_MEMORY;

        use super::*;

        /// The bytes of every certificate in `store`.
        fn held(store: &Store) -> Vec<Vec<u8>> {
            let mut held = Vec::new();
            let mut context = std::ptr::null_mut();
            loop {
                // SAFETY: the store is open; the call frees the context it is given and returns the
                // next, whose bytes are copied before that.
                unsafe {
                    context = CertEnumCertificatesInStore(store.0, context);
                    if context.is_null() {
                        return held;
                    }
                    held.push(std::slice::from_raw_parts((*context).pbCertEncoded, (*context).cbCertEncoded as usize).to_vec());
                }
            }
        }

        /// In a store of memory only: the account's own is not touched.
        #[test]
        fn a_store_takes_the_checked_certificate_once_and_nothing_else() {
            // SAFETY: this provider takes no name.
            let store = Store::opened(unsafe { CertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, 0, std::ptr::null()) }).unwrap();
            let pem = rcgen::generate_simple_self_signed(vec!["ragon.local".into()]).unwrap().cert.pem();
            let der = super::super::der(&pem).unwrap();
            store.add(&der).unwrap();
            store.add(&der).unwrap();
            assert!(store.add(b"no certificate").is_err());
            assert_eq!(held(&store), [der]);
        }
    }
}

#[cfg(test)]
mod name_tests {
    use super::*;

    const OLD: &str = "-----BEGIN CERTIFICATE-----\nT0xE\n-----END CERTIFICATE-----\n";
    const NEW: &str = "-----BEGIN CERTIFICATE-----\nTkVX\n-----END CERTIFICATE-----\n";

    fn replaced(host: &str, id: &str, former: Option<&str>) -> Replaced {
        Replaced { host: host.into(), node_id: id.into(), node_name: "box".into(), former: former.map(str::to_string), presented: NEW.into(), cluster: None }
    }

    #[test]
    fn a_reissued_authority_with_the_same_key_is_no_change() {
        use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, date_time_ymd};

        let mut params = CertificateParams::default();
        params.distinguished_name.push(DnType::CommonName, "cluster fixture");
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.not_after = date_time_ymd(2040, 1, 1);
        let key = KeyPair::generate().unwrap();
        let old = params.self_signed(&key).unwrap().pem();
        params.not_after = date_time_ymd(2055, 1, 1);
        let renewed = params.self_signed(&key).unwrap().pem();
        let home = tempfile::tempdir().unwrap();
        let file = path(home.path(), "fixture");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, &old).unwrap();

        assert_eq!(meet(home.path(), "fixture.local", "fixture", &renewed).unwrap(), Outcome::Known(file.clone()));
        assert_eq!(std::fs::read_to_string(file).unwrap(), renewed);
        let archive = authority_cache(home.path(), &fingerprint(&old));
        assert_eq!(std::fs::read_to_string(archive).unwrap(), old);
    }

    #[test]
    fn a_join_file_refreshes_only_the_same_machine_authority() {
        let home = tempfile::tempdir().unwrap();
        let id = "fixture";
        let mut params = rcgen::CertificateParams::default();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Constrained(0));
        let key = rcgen::KeyPair::generate().unwrap();
        let old = params.clone().self_signed(&key).unwrap().pem();
        params.not_after = rcgen::date_time_ymd(2055, 1, 1);
        let renewed = params.clone().self_signed(&key).unwrap().pem();
        let other = params.self_signed(&rcgen::KeyPair::generate().unwrap()).unwrap().pem();
        let cluster = rcgen::generate_simple_self_signed(vec!["fixture.local".into()]).unwrap().cert.pem();
        check_or_pin(home.path(), id, &cluster).unwrap();
        let (file, _) = keep_machine(home.path(), "fixture.local", id, &cluster, &old).unwrap();

        assert!(bundle_pins(home.path(), id, &other, "").is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), old);
        check_bundle_pins(home.path(), id, &renewed, "").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), old);
        bundle_pins(home.path(), id, &renewed, "").unwrap();
        assert_eq!(std::fs::read_to_string(file).unwrap(), renewed);
        assert_eq!(held(home.path(), id).unwrap().unwrap(), cluster);
    }

    #[test]
    fn store_refresh_remembers_refusal_and_reads_back_a_later_success() {
        use std::sync::{Arc, Mutex};
        let home = tempfile::tempdir().unwrap();
        let accepted = Arc::new(Mutex::new(Vec::new()));
        assert!(refresh_user_store(home.path(), OLD, || true, TRUST_STORE_WAIT, || Ok(false)));
        let store = accepted.clone();
        let (asked, result) = std::sync::mpsc::channel();
        assert!(refresh_user_store(home.path(), OLD, || true, TRUST_STORE_WAIT, move || {
            asked.send(()).unwrap();
            Ok(false)
        }));
        assert!(result.try_recv().is_err(), "asked again for a refused authority");

        let mut params = rcgen::CertificateParams::default();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Constrained(0));
        let key = rcgen::KeyPair::generate().unwrap();
        let old = params.clone().self_signed(&key).unwrap().pem();
        params.not_after = rcgen::date_time_ymd(2055, 1, 1);
        let renewed = params.self_signed(&key).unwrap().pem();
        *accepted.lock().unwrap() = vec![old];
        let pem = renewed.clone();
        assert!(refresh_user_store(home.path(), &renewed, || true, TRUST_STORE_WAIT, move || {
            update_user_store(&pem, || Ok(store.lock().unwrap().clone()), || {
                *store.lock().unwrap() = vec![pem.clone()];
                Ok(true)
            })
        }));
        assert_eq!(*accepted.lock().unwrap(), [renewed]);
    }

    #[test]
    fn store_refresh_does_not_ask_without_an_interactive_session() {
        let home = tempfile::tempdir().unwrap();
        let (asked, result) = std::sync::mpsc::channel();
        assert!(refresh_user_store(home.path(), NEW, || false, TRUST_STORE_WAIT, move || {
            asked.send(()).unwrap();
            Ok(true)
        }));
        assert!(result.try_recv().is_err());
    }

    #[test]
    fn slow_store_refresh_releases_the_start_and_shares_an_in_flight_prompt() {
        use std::sync::mpsc;
        use std::time::Duration;

        let home = tempfile::tempdir().unwrap();
        let at = home.path().to_path_buf();
        let (started, inside) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let (returned, result) = mpsc::channel();
        let first = std::thread::spawn(move || {
            let ended = refresh_user_store(&at, NEW, || true, Duration::from_millis(20), move || {
                started.send(std::thread::current().id()).unwrap();
                gate.recv_timeout(Duration::from_secs(3))?;
                Ok(true)
            });
            returned.send(ended).unwrap();
        });
        let store_thread = inside.recv_timeout(Duration::from_secs(3)).unwrap();
        let outcome = result.recv_timeout(Duration::from_millis(500));
        let (asked, twice) = mpsc::channel();
        assert!(refresh_user_store(home.path(), NEW, || true, TRUST_STORE_WAIT, move || {
            asked.send(()).unwrap();
            Ok(true)
        }));
        let _ = release.send(());
        let start_thread = first.thread().id();
        first.join().unwrap();
        assert_ne!(store_thread, start_thread);
        assert!(!outcome.unwrap());
        assert!(twice.try_recv().is_err());
    }

    #[test]
    fn renewal_refuses_a_different_name_or_wider_limits() {
        use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, date_time_ymd};

        let mut params = CertificateParams::default();
        params.distinguished_name.push(DnType::CommonName, "cluster fixture");
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.not_after = date_time_ymd(2040, 1, 1);
        let key = KeyPair::generate().unwrap();
        let old = params.self_signed(&key).unwrap().pem();
        let home = tempfile::tempdir().unwrap();
        let node = "fixture";
        meet(home.path(), "fixture.local", node, &old).unwrap();

        params.not_after = date_time_ymd(2055, 1, 1);
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(1));
        let wider = params.self_signed(&key).unwrap().pem();
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.distinguished_name.push(DnType::CommonName, "other fixture");
        let renamed = params.self_signed(&key).unwrap().pem();
        for other in [wider, renamed] {
            assert_eq!(meet(home.path(), "fixture.local", node, &other).unwrap(), Outcome::Changed);
            assert_eq!(std::fs::read_to_string(path(home.path(), node)).unwrap(), old);
        }
    }

    #[test]
    fn an_exported_copy_warns_one_year_before_its_own_end() {
        use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, date_time_ymd};

        let mut params = CertificateParams::default();
        params.distinguished_name.push(DnType::CommonName, "cluster fixture");
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.not_after = date_time_ymd(2040, 2, 29);
        let key = KeyPair::generate().unwrap();
        let old = params.self_signed(&key).unwrap().pem();
        params.not_after = date_time_ymd(2055, 1, 1);
        let renewed = params.self_signed(&key).unwrap().pem();
        let home = tempfile::tempdir().unwrap();
        let copy = home.path().join("exported.pem");
        std::fs::write(&copy, &old).unwrap();

        let time = |text| chrono::DateTime::parse_from_rfc3339(text).unwrap().to_utc();
        let warning = |now| copy_warning(&copy, &renewed, time(now), "Replace the exported copy.");
        assert!(warning("2039-02-27T23:59:59Z").is_none());
        let note = warning("2039-02-28T00:00:00Z").unwrap();
        assert!(note.contains("exported.pem") && note.contains("2040-02-29") && note.contains("Replace the exported copy."));
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), old);
        std::fs::write(&copy, &renewed).unwrap();
        assert!(warning("2039-02-28T00:00:00Z").is_none());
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

    /// Tracker #2047: what was kept of the cluster under a pin goes with that pin.
    #[test]
    fn the_authority_of_the_door_goes_with_the_pin_it_was_proven_by() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        for file in ["door-ca.pem", "machine-ca.pem"] {
            let beside = path(home, "id").with_file_name(file);
            meet(home, "ragon.local", "id", OLD).unwrap();
            std::fs::write(&beside, OLD).unwrap();
            replaced("ragon.local", "id", None).trust(home).unwrap();
            assert!(!beside.exists(), "{file}");
            std::fs::write(&beside, OLD).unwrap();
            assert!(reset(home, "id") && !beside.exists(), "{file}");
            // It is no pin itself: without one the next contact is the first.
            std::fs::write(&beside, OLD).unwrap();
            assert_eq!(of_machine(home, "id"), path(home, "id"));
            assert!(matches!(meet(home, "ragon.local", "id", NEW).unwrap(), Outcome::Pinned(_)));
            assert!(!beside.exists() && reset(home, "id"), "{file}");
        }
    }

    #[test]
    fn a_moved_or_restored_primary_is_not_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        meet(home, "ragon.local", "id", OLD).unwrap();
        // Another address and another cluster name.
        assert!(matches!(meet(home, "192.0.2.7", "id", OLD).unwrap(), Outcome::Known(_)));
        assert!(matches!(meet(home, "office.local", "id", OLD).unwrap(), Outcome::Known(_)));
        // The authority restored on another box is one question (tracker #2508).
        assert_eq!(meet(home, "ragon.local", "restored", OLD).unwrap(), Outcome::Changed);
        // Another cluster at a name never met is a first contact.
        assert!(matches!(meet(home, "other.local", "third", NEW).unwrap(), Outcome::Pinned(_)));
        // A pin the user dropped is met again as at first.
        assert!(reset(home, "third"));
        assert!(matches!(meet(home, "other.local", "fourth", OLD).unwrap(), Outcome::Pinned(_)));
    }

    /// Tracker #2508: another node at a known name is one question under the same authority too,
    /// whether it was never met or is a former primary that is switched on again.
    #[test]
    fn another_node_of_the_same_authority_at_a_known_name_is_a_change_until_it_is_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let record = |host: &str| trusted_at(home, host).unwrap();
        for known in [false, true] {
            let _ = std::fs::remove_dir_all(home.join("nodes"));
            if known {
                meet(home, "ragon.local", "b", OLD).unwrap();
                std::fs::remove_file(name_file(home, "ragon.local")).unwrap();
            }
            meet(home, "ragon.local", "a", OLD).unwrap();
            for _ in 0..2 {
                assert_eq!(meet(home, "ragon.local", "b", OLD).unwrap(), Outcome::Changed, "met before: {known}");
                assert!(path(home, "b").exists() == known && record("ragon.local").as_deref() == Some("a"));
            }
            // A name of its own is a first contact, and a yes there is none here.
            meet(home, "b.local", "b", OLD).unwrap();
            assert_eq!(meet(home, "ragon.local", "b", OLD).unwrap(), Outcome::Changed);
            Replaced { presented: OLD.into(), ..replaced("ragon.local", "b", Some("a")) }.trust(home).unwrap();
            assert_eq!(record("ragon.local").as_deref(), Some("b"));
            for host in ["ragon.local", "b.local", "192.0.2.7"] {
                assert!(matches!(meet(home, host, "b", OLD).unwrap(), Outcome::Known(_)), "{host}");
            }
            // The one it replaced is another node there from now on.
            assert_eq!(meet(home, "ragon.local", "a", OLD).unwrap(), Outcome::Changed);
        }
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

    /// Tracker #2321: a join file names the machine's own authority, and a client that first met the
    /// primary at its door has the cluster's as its pin.
    #[test]
    fn a_join_file_of_a_primary_first_met_at_its_door_fits() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        meet(home, "ragon.local", "id", "cluster").unwrap();
        assert!(check_bundle_pins(home, "id", "machine", "web").is_err());
        keep_machine(home, "ragon.local", "id", "cluster", "machine").unwrap();
        bundle_pins(home, "id", "machine", "web").unwrap();
        assert_eq!(std::fs::read_to_string(path(home, "id")).unwrap(), "cluster");
        assert_eq!(std::fs::read_to_string(of_machine(home, "id")).unwrap(), "machine");
        assert!(bundle_pins(home, "id", "other", "web").is_err());
        assert!(bundle_pins(home, "id", "machine", "other web").is_err());
    }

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

    const CHECKED: &str = "-----BEGIN CERTIFICATE-----\nQ0hFQ0tFRA==\n-----END CERTIFICATE-----\n";

    #[cfg(target_os = "linux")]
    #[test]
    fn missing_certutil_notice_uses_one_full_stop() {
        const CHILD: &str = "RAGON_TEST_CERTUTIL_NOTICE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            import_into_trust_store(CHECKED, "fixture");
            return;
        }

        let home = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "auth::pin::bundle_tests::missing_certutil_notice_uses_one_full_stop", "--nocapture"])
            .env(CHILD, "1")
            .env("HOME", home.path())
            .env("PATH", home.path())
            .output()
            .unwrap();
        assert!(output.status.success());
        let note = String::from_utf8(output.stderr).unwrap();
        assert!(note.contains("certutil was not found"), "{note}");
        assert!(note.contains("on PATH. A browser may warn"), "{note}");
    }

    /// Every system's command is run once for the certificate, and its failure is the import's.
    #[cfg(not(windows))]
    #[test]
    fn an_import_runs_the_command_of_the_system() {
        for (os, program, last) in [("linux", "certutil", "ragon-id"), ("macos", "security", "/dev/stdin")] {
            let home = tempfile::tempdir().unwrap();
            let mut ran = Vec::new();
            import_by_command(os, home.path(), CHECKED, "id", &mut |program, args| {
                ran.push((program.to_os_string(), args.last().unwrap().clone()));
                Ok(())
            })
            .unwrap();
            assert_eq!(ran, [(program.into(), last.into())], "{os}");
            let copy = std::fs::read_to_string(user_certificate_copy(home.path(), "id")).ok();
            assert_eq!(copy.as_deref(), (os == "linux").then_some(CHECKED), "{os}");
            let error = import_by_command(os, home.path(), CHECKED, "id", &mut |_, _| anyhow::bail!("refused")).unwrap_err();
            assert_eq!(error.to_string(), "refused", "{os}");
        }
    }

    /// A shell command that finds `file` as its first argument.
    #[cfg(not(windows))]
    fn shell(script: &str, file: &Path) -> std::process::Command {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", script, "sh"]).arg(file);
        command
    }

    /// The command gets every byte, also when it reads late, whether the pipe is filled first or not.
    #[cfg(not(windows))]
    #[test]
    fn a_command_reads_its_whole_input() {
        let dir = tempfile::tempdir().unwrap();
        let read = dir.path().join("read");
        let largest = "0123456789abcde\n".repeat(MAX_COMMAND_INPUT / 16);
        for (input, first) in [(CHECKED, true), (CHECKED, false), (&largest, true), (&largest, false)] {
            run_with_input(shell("sleep 0.2; cat > \"$1\"", &read), input, std::io::pipe().unwrap(), first).unwrap();
            assert!(std::fs::read_to_string(&read).unwrap() == input, "{} {first}", input.len());
        }
        let error = run_with_input(shell("cat > \"$1\"; exit 3", &read), CHECKED, std::io::pipe().unwrap(), false).unwrap_err();
        assert_eq!(error.to_string(), "sh ended with exit status: 3");
        let missing = || std::process::Command::new("no-such-ragon-tool");
        for first in [true, false] {
            let error = run_with_input(missing(), CHECKED, std::io::pipe().unwrap(), first).unwrap_err();
            assert!(error.to_string().starts_with("no-such-ragon-tool did not start"), "{error}");
        }
    }

    /// An account that holds many pipes gets small ones: a command that is running reads the input
    /// through one, one that ends without reading is a failure and no wait, and one that needs its
    /// input beforehand is not started.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_small_pipe_never_holds_an_import() {
        use std::os::fd::AsRawFd;
        let dir = tempfile::tempdir().unwrap();
        let read = dir.path().join("read");
        let small = || {
            let pipe = std::io::pipe().unwrap();
            // SAFETY: the descriptor is open; the call takes a number and returns the new size.
            let size = unsafe { libc::fcntl(pipe.1.as_raw_fd(), libc::F_SETPIPE_SZ, 1) };
            (pipe, usize::try_from(size).unwrap())
        };
        let input = "0123456789abcde\n".repeat(small().1 / 16 * 13 / 4);
        let (done, ended) = std::sync::mpsc::channel();
        let file = read.clone();
        let sent = input.clone();
        std::thread::spawn(move || {
            let run = |script: &str, first: bool| run_with_input(shell(script, &file), &sent, small().0, first).map_err(|why| why.to_string());
            done.send(run("cat > \"$1\"", true)).unwrap();
            done.send(if file.exists() { Err("it started".into()) } else { Ok(()) }).unwrap();
            done.send(run("sleep 0.2; cat > \"$1\"", false)).unwrap();
            done.send(run("exit 0", false)).unwrap();
        });
        let next = || ended.recv_timeout(std::time::Duration::from_secs(20)).expect("the import hangs");
        assert_eq!(next(), Err("the pipe to sh does not hold it".into()));
        assert_eq!(next(), Ok(()));
        assert_eq!(next(), Ok(()));
        assert!(std::fs::read_to_string(&read).unwrap() == input);
        assert_eq!(next(), Err("sh did not read it whole".into()));
    }

    /// What is not one whole certificate, or more than a pipe holds, reaches no command and no file.
    #[cfg(not(windows))]
    #[test]
    fn only_a_whole_certificate_is_imported() {
        let home = tempfile::tempdir().unwrap();
        let cut = CHECKED.replace("-----END CERTIFICATE-----\n", "");
        let large = format!("{CHECKED}{}", "\n".repeat(MAX_COMMAND_INPUT + 1 - CHECKED.len()));
        for (pem, why) in [(cut, NOT_A_CERTIFICATE), (large, "it is larger than 16 KiB")] {
            let error = import_by_command("linux", home.path(), &pem, "id", &mut |_, _| panic!("a command ran")).unwrap_err();
            assert_eq!(error.to_string(), why);
        }
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
    }

    /// The trust store waits for a window nobody answers: the start goes on, the command still runs
    /// to its end when the answer comes, and a no is said then, once.
    #[cfg(not(windows))]
    #[test]
    fn a_trust_store_question_nobody_answers_does_not_hold_the_start() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().to_path_buf();
        let (answer, answered) = std::sync::mpsc::channel::<()>();
        let (tell, told) = std::sync::mpsc::channel();
        let (say, said) = std::sync::mpsc::channel();
        let started = std::time::Instant::now();
        let work = move || {
            import_by_command("macos", &root, CHECKED, "id", &mut |_, _| {
                answered.recv().unwrap();
                tell.send(()).unwrap();
                anyhow::bail!("the user said no")
            })
        };
        let in_time = at_most(std::time::Duration::from_millis(300), std::thread::Builder::new(), work, move |why| say.send(why.to_string()).unwrap());
        assert!(!in_time && started.elapsed() < std::time::Duration::from_secs(10));
        assert!(said.try_recv().is_err());
        answer.send(()).unwrap();
        assert_eq!(told.recv(), Ok(()));
        assert_eq!(said.recv().as_deref(), Ok("the user said no"));
        // The thread ends without another word.
        assert!(said.recv().is_err());
    }

    /// No system gives a thread this much memory.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_thread_that_does_not_start_is_said() {
        let (say, said) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new().stack_size(1 << 60);
        assert!(at_most(TRUST_STORE_WAIT, thread, || panic!("it ran"), move |why| say.send(why.to_string()).unwrap()));
        assert!(said.recv().unwrap().starts_with("no thread for it"));
        assert!(said.recv().is_err());
    }

    #[test]
    fn a_certificates_bytes_are_what_its_pem_holds() {
        let made = rcgen::generate_simple_self_signed(vec!["ragon.local".into()]).unwrap().cert;
        let pem = made.pem();
        assert_eq!(der(&pem).as_deref(), Some(made.der().as_ref()));
        assert_eq!(der(&format!("\r\n {}\n", pem.replace('\n', "\r\n"))).as_deref(), Some(made.der().as_ref()));
        for refused in [
            String::new(),
            "checked".into(),
            "-----BEGIN CERTIFICATE-----\n-----END CERTIFICATE-----\n".into(),
            pem.replace("-----END CERTIFICATE-----", ""),
            pem.replace("-----BEGIN CERTIFICATE-----", ""),
            pem.replace("CERTIFICATE", "PUBLIC KEY"),
            pem.replace("BEGIN CERTIFICATE", "BEGIN TRUSTED CERTIFICATE"),
            pem.replacen('M', "!", 1),
            format!("{pem}{pem}"),
            format!("a note\n{pem}"),
            format!("{pem}a note\n"),
        ] {
            assert!(!is_certificate(&refused), "{refused}");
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
        let blank = Replaced { host: "new.local".into(), node_id: " ".into(), node_name: "box".into(), former: None, presented: "A".into(), cluster: None };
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
            Replaced { host: "mill.local".into(), node_id: "id".into(), node_name: "box".into(), former: None, presented: pem.into(), cluster: None }.trust(home).map(drop)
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

    #[test]
    fn a_file_of_the_store_names_its_primary() {
        let home = Path::new("/home/u/.ragon");
        for file in [path(home, "one"), door_path(home, "one"), machine_path(home, "one")] {
            assert_eq!(node_of(&file).as_deref(), Some("one"), "{}", file.display());
        }
        for file in ["/home/u/.ragon/nodes/one/bundle.pem", "/home/u/.local/share/dreamference/tls/ca.pem", "ca.pem"] {
            assert_eq!(node_of(Path::new(file)), None, "{file}");
        }
        assert!(shows_door("https://ragon.local") && shows_door("https://fixture.local:443/"));
        assert!(!shows_door("https://localhost") && !shows_door("https://fixture.local:8000") && !shows_door("http://fixture.local"));
    }
}
