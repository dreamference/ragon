//! The bearer the local tools send to the gate (specs/DREAMFERENCE_AUTH.md §14.5).
//! A launcher session supplies the credential scope for a local tool.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// The variable that carries a key and wins over the file.
pub const RAGON_API_KEY_ENV: &str = "RAGON_API_KEY";

/// What a tool prints when there is no bearer.
pub const NOT_SIGNED_IN: &str = "Not signed in. Run ragon login.";

/// Parse an individual credential. Older versioned documents are signed out.
pub fn bearer_from_text(text: &str) -> Option<String> {
    let entry: Value = serde_json::from_str(text).ok()?;
    if entry.get("version").is_some() { return None }
    bearer_of_entry(&entry)
}

/// The bearer of one `auth.json` entry: its key, else its access token.
pub(crate) fn bearer_of_entry(entry: &Value) -> Option<String> {
    let key = entry.get("OPENAI_API_KEY").and_then(Value::as_str).filter(|k| !k.is_empty());
    let token = entry.pointer("/tokens/access_token").and_then(Value::as_str).filter(|t| !t.is_empty());
    match (key, token) { (Some(value), None) | (None, Some(value)) => Some(value.to_owned()), _ => None }
}

/// Return the credential only for the already proven gate of this process.
pub fn bearer(home: &Path, env_key: Option<&str>) -> Option<String> {
    let gate = crate::configured_vllm_host()?;
    // The setting may say `http://` where the session went on over TLS.
    let peer = super::prove::session(home, &ragon_node_locator::over_tls(&gate).unwrap_or(gate))?;
    if let Some(key) = env_key.filter(|key| !key.trim().is_empty()) {
        return (peer.info().accounts && key.trim().starts_with("sk-ragon-")).then(|| key.trim().to_owned());
    }
    peer.bearer(home)
}

/// The Ragon home of this process: `CODEX_HOME`, else `~/.ragon`.
pub fn ragon_home() -> Option<PathBuf> {
    ragon_node_locator::codex_home()
}

/// The `RAGON_API_KEY` a child tool is started with: the current bearer, or `None` (the child
/// then prints `NOT_SIGNED_IN` itself).
pub fn child_env() -> Option<(&'static str, String)> {
    super::prove::environment_key().ok().flatten().map(|key| (RAGON_API_KEY_ENV, key))
}
