//! Remote access's sidecars switched on and off for `remote setup` and `remote remove` (spec §0.6:
//! nothing of remote access runs until its owner sets it up). The node policy ships the three
//! switched off; the node's settings file (`sidecars.json`, interfaces I1) switches them on, and a
//! start or stop request (`ragon server sidecar start|stop <id>`, I2) makes the running supervisor
//! read the settings again for that sidecar (`ragon_supervisor::fleet::Fleet::switch`).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ragon_supervisor::json::{self, Value};

use crate::paths::{SERVER_SIDECAR, STATE_SIDECAR};
use crate::status::{STATE_FILE, TUNNEL_SIDECAR, sidecar_word};

/// The node's settings file, in the supervisor's data root (`ragon_supervisor::sidecar::SETTINGS_FILE`).
pub const SETTINGS_FILE: &str = "sidecars.json";
/// A request file's prefix in the supervisor's state folder (`ragon_supervisor::sidecar_run::REQUEST_PREFIX`).
pub const REQUEST_PREFIX: &str = "sidecar-";
/// The three, in the order setup switches them on.
pub const SIDECARS: [&str; 3] = [SERVER_SIDECAR, TUNNEL_SIDECAR, STATE_SIDECAR];

/// The settings text with `"enabled": on` for each of `ids`, every other choice kept as it was.
/// Refused when the file is not a JSON object (the supervisor would refuse it too).
pub fn switched(settings: Option<&str>, ids: &[&str], on: bool) -> Result<String, String> {
    let mut all = match settings.map(str::trim).filter(|t| !t.is_empty()) {
        None => Value::Object(Vec::new()),
        Some(text) => json::parse(text).map_err(|e| format!("{SETTINGS_FILE} is not JSON: {e}"))?,
    };
    if !matches!(all, Value::Object(_)) {
        return Err(format!("{SETTINGS_FILE} is not a JSON object"));
    }
    for id in ids {
        let mut choice = all.get(id).cloned().unwrap_or(Value::Object(Vec::new()));
        if !matches!(choice, Value::Object(_)) {
            return Err(format!("{SETTINGS_FILE}: {id} is not a JSON object"));
        }
        choice.set("enabled", Value::Bool(on));
        all.set(id, choice);
    }
    Ok(all.to_json_pretty())
}

/// The supervisor's data root (`ProgramData\Ragon` on Windows): its state folder's parent.
pub fn data_root(state_dir: &Path) -> PathBuf {
    state_dir.parent().map_or_else(|| state_dir.to_path_buf(), Path::to_path_buf)
}

/// [`switched`] written back whole: a temporary file beside it, then renamed over it, so the
/// supervisor never reads half a file. Nothing is written when nothing changes.
pub fn switch(state_dir: &Path, ids: &[&str], on: bool) -> Result<(), String> {
    let path = data_root(state_dir).join(SETTINGS_FILE);
    let before = match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("Cannot read {}: {e}", path.display())),
    };
    let after = switched(before.as_deref(), ids, on)?;
    if before.as_deref().and_then(|t| json::parse(t).ok()) == json::parse(&after).ok() {
        return Ok(());
    }
    let temporary = path.with_file_name(format!(".{SETTINGS_FILE}.{}", std::process::id()));
    let written = std::fs::write(&temporary, format!("{after}\n")).and_then(|()| std::fs::rename(&temporary, &path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written.map_err(|e| format!("Cannot write {}: {e}", path.display()))
}

/// Leaves a start or stop request for the supervisor (what `ragon server sidecar start|stop` does).
pub fn request(state_dir: &Path, start: bool, id: &str) -> Result<(), String> {
    let path = state_dir.join(format!("{REQUEST_PREFIX}{}-{id}", if start { "start" } else { "stop" }));
    std::fs::write(&path, b"").map_err(|e| format!("Cannot leave the request at {}: {e}", path.display()))
}

/// The sidecar's word in the supervisor's state file ([`sidecar_word`]).
pub fn state_of(state_dir: &Path, id: &str) -> String {
    sidecar_word(std::fs::read_to_string(state_dir.join(STATE_FILE)).ok().as_deref(), id)
}

/// Waits until the state file says `wanted(word)`; the last word on timeout.
pub fn wait_for(state_dir: &Path, id: &str, wanted: impl Fn(&str) -> bool, within: Duration) -> Result<(), String> {
    let deadline = Instant::now() + within;
    loop {
        let word = state_of(state_dir, id);
        if wanted(&word) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "the node's supervisor reports {id} as {word} after {} s (is the node running? `ragon server status`)",
                within.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Not running in any sense: stopped, switched off, or not planned at all.
pub fn not_running(word: &str) -> bool {
    word != "running" && word != "starting" && word != "not answering"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_keeps_every_other_choice() {
        let before = r#"{"search": {"enabled": false, "ports": {"http": 8890}}, "netbird-server": {"share_mb": 768}}"#;
        let after = switched(Some(before), &SIDECARS, true).unwrap();
        let v = json::parse(&after).unwrap();
        assert_eq!(v.get("search").unwrap().get("enabled"), Some(&Value::Bool(false)));
        assert_eq!(v.get("search").unwrap().get("ports").unwrap().get("http").unwrap().as_u64(), Some(8890));
        assert_eq!(v.get("netbird-server").unwrap().get("share_mb").unwrap().as_u64(), Some(768));
        for id in SIDECARS {
            assert_eq!(v.get(id).unwrap().get("enabled"), Some(&Value::Bool(true)), "{id}");
        }
        let off = json::parse(&switched(Some(&after), &[TUNNEL_SIDECAR], false).unwrap()).unwrap();
        assert_eq!(off.get(TUNNEL_SIDECAR).unwrap().get("enabled"), Some(&Value::Bool(false)));
        assert_eq!(off.get(SERVER_SIDECAR).unwrap().get("enabled"), Some(&Value::Bool(true)));
        assert!(switched(None, &[SERVER_SIDECAR], true).unwrap().contains("\"enabled\": true"));
        assert!(switched(Some("[]"), &[SERVER_SIDECAR], true).is_err());
        assert!(switched(Some(r#"{"netbird-server": 1}"#), &[SERVER_SIDECAR], true).is_err());
        assert!(switched(Some("{"), &[SERVER_SIDECAR], true).is_err());
    }

    #[test]
    fn the_settings_file_is_replaced_whole_and_requests_are_left_for_the_supervisor() {
        let root = std::env::temp_dir().join(format!("ragon-switch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = root.join("node");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(root.join(SETTINGS_FILE), r#"{"voice": {"share_mb": 900}}"#).unwrap();
        switch(&state, &[SERVER_SIDECAR], true).unwrap();
        let text = std::fs::read_to_string(root.join(SETTINGS_FILE)).unwrap();
        assert!(text.contains("\"share_mb\": 900") && text.contains("\"enabled\": true"), "{text}");
        let mtime = std::fs::metadata(root.join(SETTINGS_FILE)).unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        switch(&state, &[SERVER_SIDECAR], true).unwrap();
        assert_eq!(std::fs::metadata(root.join(SETTINGS_FILE)).unwrap().modified().unwrap(), mtime, "unchanged, unwritten");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2, "no temporary file left");
        std::fs::write(root.join(SETTINGS_FILE), "[1]").unwrap();
        assert!(switch(&state, &[SERVER_SIDECAR], true).is_err());
        assert_eq!(std::fs::read_to_string(root.join(SETTINGS_FILE)).unwrap(), "[1]", "a refused file is left alone");
        request(&state, true, SERVER_SIDECAR).unwrap();
        request(&state, false, TUNNEL_SIDECAR).unwrap();
        assert!(state.join("sidecar-start-netbird-server").is_file());
        assert!(state.join("sidecar-stop-netbird-tunnel").is_file());
        std::fs::write(state.join(STATE_FILE), r#"[{"id": "netbird-server", "state": "running", "enabled": true}]"#).unwrap();
        assert!(wait_for(&state, SERVER_SIDECAR, |w| w == "running", Duration::from_secs(1)).is_ok());
        let late = wait_for(&state, TUNNEL_SIDECAR, |w| w == "running", Duration::from_millis(600)).unwrap_err();
        assert!(late.contains("netbird-tunnel as not installed"), "{late}");
        assert!(wait_for(&state, TUNNEL_SIDECAR, not_running, Duration::from_secs(1)).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_names_are_the_supervisors() {
        assert_eq!(SETTINGS_FILE, ragon_supervisor::sidecar::SETTINGS_FILE);
        assert_eq!(REQUEST_PREFIX, ragon_supervisor::sidecar_run::REQUEST_PREFIX);
        assert_eq!(STATE_FILE, ragon_supervisor::sidecar_run::STATE);
    }
}
