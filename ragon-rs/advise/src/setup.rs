//! The advisor's setup state, as `ragon-admin advisor setup` wrote it, and what the launcher exports
//! from it. The advisor is OFF unless the setup state says it is installed: a variable that is set
//! by hand, or left over, does not switch it on, and a variable that is unset is not what keeps it off.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// What the setup state records that a session needs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Setup {
    pub installed: bool,
    pub url: String,
    pub ca_file: String,
    /// The identity of the pairing this setup was made under: the digest in `link.bind`, or `None` when
    /// it does not verify. It verifies when the setup recorded the peer it paired with, left the
    /// pairing's key files beside the state (`link.key`, `link.peers`: written only after the node
    /// pairing vouched for the peer, deleted by remove) AND `link.bind` matches this state's peer,
    /// address and CA against those key files (`binding_digest`). A state edited by hand (another
    /// address or CA), copied from elsewhere, or left over after the pairing keys changed does not
    /// verify. It covers both boxes' keys, so another peer at the same address is another identity.
    pub pair: Option<String>,
    /// The advisor is the chain of Macs (`[features] advisor_mac_chain`): the setup recorded the
    /// machines of its stages. A pair records only its peer.
    pub chain: bool,
}

/// The folder of `state.json`: `RAGON_ADVISOR_STATE_DIR`, else `~/.local/share/dreamference/advisor`
/// (the folder `ragon-admin advisor` uses).
pub fn state_dir() -> Option<PathBuf> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    if let Some(dir) = var("RAGON_ADVISOR_STATE_DIR") {
        return Some(PathBuf::from(dir));
    }
    let home = var("HOME").or_else(|| var("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".local/share/dreamference/advisor"))
}

/// The digest `link.bind` holds: SHA-256 over the length-prefixed (8 bytes big-endian) parts tag, peer,
/// address, CA path, CA bytes, pairing key and the peer's public key. The setup (`link_binding.py`)
/// writes it; both sides share the test vector in `tests/setup.rs`.
pub fn binding_digest(peer: &str, url: &str, ca_file: &str, ca_bytes: &[u8], key: &[u8], peers: &[u8]) -> String {
    let mut hasher = Sha256::new();
    let tag: &[u8] = b"ragon-advisor-link-binding-v1";
    for part in [tag, peer.as_bytes(), url.as_bytes(), ca_file.as_bytes(), ca_bytes, key, peers] {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part);
    }
    format!("{:x}", hasher.finalize())
}

/// The folder's `link.bind`, when it is the binding of these values and its key files.
fn bound(dir: &Path, peer: &str, url: &str, ca_file: &str) -> Option<String> {
    let (Ok(key), Ok(peers), Ok(recorded)) =
        (std::fs::read(dir.join("link.key")), std::fs::read(dir.join("link.peers")), std::fs::read_to_string(dir.join("link.bind")))
    else {
        return None;
    };
    if key.is_empty() || !peers.starts_with(b"ssh-ed25519 ") {
        return None;
    }
    let ca_bytes = if ca_file.is_empty() {
        Vec::new()
    } else {
        std::fs::read(ca_file).ok()?
    };
    let digest = binding_digest(peer, url, ca_file, &ca_bytes, &key, &peers);
    (recorded.trim() == digest).then_some(digest)
}

/// Reads `<dir>/state.json`; a missing or damaged file is the empty state (not set up).
pub fn read(dir: &Path) -> Setup {
    let Ok(text) = std::fs::read_to_string(dir.join("state.json")) else { return Setup::default() };
    let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&text) else { return Setup::default() };
    let text_of = |key: &str| data.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    let (peer, url, ca_file) = (text_of("peer"), text_of("url"), text_of("ca_file"));
    let pair = if peer.is_empty() { None } else { bound(dir, &peer, &url, &ca_file) };
    let chain = data.get("machines").and_then(Value::as_array).is_some_and(|machines| !machines.is_empty());
    Setup { installed: data.get("installed").and_then(Value::as_bool) == Some(true), url, ca_file, pair, chain }
}

/// The variables the launcher exports for a session: none unless the advisor is set up and has an
/// address and a verified pairing. `RAGON_ADVISOR_PAIR` is that pairing's identity (`Setup::pair`): a
/// hook consults only while the setup still has it, so a re-paired box is not asked by old sessions.
pub fn exports(setup: &Setup) -> Vec<(&'static str, String)> {
    let Some(pair) = setup.pair.as_ref().filter(|_| setup.installed && !setup.url.trim().is_empty()) else {
        return Vec::new();
    };
    let mut vars = vec![("RAGON_ADVISOR_URL", setup.url.clone()), ("RAGON_ADVISOR_PAIR", pair.clone())];
    if !setup.ca_file.trim().is_empty() {
        vars.push(("RAGON_ADVISOR_CA", setup.ca_file.clone()));
    }
    vars
}

/// The variables a session never inherits: the launcher removes each one before it sets [`exports`].
/// `RAGON_ADVISOR_PAIRED` is only removed: `RAGON_ADVISOR_PAIR` says which pairing a session has.
/// [`DOOR`] and [`DOOR_NODE`] are set for a session whose cluster has an advisor, and none is set up here.
pub const ALL: [&str; 6] = ["RAGON_ADVISOR_URL", "RAGON_ADVISOR_CA", "RAGON_ADVISOR_PAIR", "RAGON_ADVISOR_PAIRED", DOOR, DOOR_NODE];

/// The gate of the cluster's primary, for a session that asks the cluster's advisor there.
pub const DOOR: &str = "RAGON_ADVISOR_DOOR";
/// The id of that primary, whose pinned CA the gate has to show.
pub const DOOR_NODE: &str = "RAGON_ADVISOR_DOOR_NODE";
