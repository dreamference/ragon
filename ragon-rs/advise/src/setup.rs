//! The advisor's setup state, as `ragon-admin advisor setup` wrote it, and what the launcher exports
//! from it. The advisor is OFF unless the setup state says it is installed: a variable that is set
//! by hand, or left over, does not switch it on, and a variable that is unset is not what keeps it off.
use serde_json::Value;
use std::path::{Path, PathBuf};

/// What the setup state records that a session needs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Setup {
    pub installed: bool,
    pub url: String,
    pub ca_file: String,
    /// The setup recorded the peer it paired with AND left the pairing's key files beside the state
    /// (`link.key`, `link.peers`, written only after the node pairing vouched for the peer and
    /// deleted by remove). A state file edited by hand, or copied from elsewhere, lacks them (AD1 F1).
    pub paired: bool,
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

/// Reads `<dir>/state.json`; a missing or damaged file is the empty state (not set up).
pub fn read(dir: &Path) -> Setup {
    let Ok(text) = std::fs::read_to_string(dir.join("state.json")) else { return Setup::default() };
    let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&text) else { return Setup::default() };
    let text_of = |key: &str| data.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    let provenance = !text_of("peer").is_empty() && ["link.key", "link.peers"].iter().all(|name| dir.join(name).is_file());
    Setup { installed: data.get("installed").and_then(Value::as_bool) == Some(true), url: text_of("url"), ca_file: text_of("ca_file"), paired: provenance }
}

/// The variables the launcher exports for a session: none unless the advisor is set up and has an
/// address and a pairing provenance (`Setup::paired`); `RAGON_ADVISOR_PAIRED` is `1` only then.
pub fn exports(setup: &Setup) -> Vec<(&'static str, String)> {
    if !setup.installed || !setup.paired || setup.url.trim().is_empty() {
        return Vec::new();
    }
    let mut vars = vec![("RAGON_ADVISOR_URL", setup.url.clone()), ("RAGON_ADVISOR_PAIRED", "1".to_string())];
    if !setup.ca_file.trim().is_empty() {
        vars.push(("RAGON_ADVISOR_CA", setup.ca_file.clone()));
    }
    vars
}

/// The variables a session must NOT inherit when the advisor is not set up (a stale export).
pub const ALL: [&str; 3] = ["RAGON_ADVISOR_URL", "RAGON_ADVISOR_CA", "RAGON_ADVISOR_PAIRED"];
