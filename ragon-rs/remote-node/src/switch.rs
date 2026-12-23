//! Remote access's sidecars switched on and off for `remote setup` and `remote remove` (spec §0.6:
//! nothing of remote access runs until its owner sets it up). The node policy ships the three
//! switched off; the node's settings file (`sidecars.json`, interfaces I1) switches them on, and a
//! start or stop request (`ragon server sidecar start|stop <id>`, I2) makes the running supervisor
//! read the settings again for that sidecar.
//!
//! A stop is always asked for, whatever the state file says: a sidecar that is starting, not
//! answering or waiting to restart reads as not healthy there, and only the request holds it. A
//! stop is done when the supervisor has taken the request (the file is gone) and the sidecar's
//! process has ended (`running` false in its card).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ragon_supervisor::json::{self, Value};

use crate::paths::{SERVER_SIDECAR, STATE_SIDECAR};
use crate::status::{Card, STATE_FILE, TUNNEL_SIDECAR, card, sidecar_word};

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
    // A home where no supervisor ever ran has no such folder yet.
    if let Some(folder) = path.parent()
        && let Err(e) = std::fs::create_dir_all(folder)
    {
        return Err(format!("Cannot write {}: {e}", path.display()));
    }
    let temporary = path.with_file_name(format!(".{SETTINGS_FILE}.{}", std::process::id()));
    let written = std::fs::write(&temporary, format!("{after}\n")).and_then(|()| std::fs::rename(&temporary, &path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written.map_err(|e| format!("Cannot write {}: {e}", path.display()))
}

/// How long the running supervisor may take to pick a request up (it looks every two seconds).
pub const TAKE_WAIT: Duration = Duration::from_secs(10);

fn request_path(state_dir: &Path, start: bool, id: &str) -> PathBuf {
    state_dir.join(format!("{REQUEST_PREFIX}{}-{id}", if start { "start" } else { "stop" }))
}

/// Leaves a start or stop request for the supervisor (what `ragon server sidecar start|stop` does).
pub fn request(state_dir: &Path, start: bool, id: &str) -> Result<(), String> {
    let path = request_path(state_dir, start, id);
    std::fs::write(&path, b"").map_err(|e| format!("Cannot leave the request at {}: {e}", path.display()))
}

/// The sidecar's word in the supervisor's state file ([`sidecar_word`]).
pub fn state_of(state_dir: &Path, id: &str) -> String {
    sidecar_word(read_state(state_dir).as_deref(), id)
}

/// The sidecar's card in the supervisor's state file ([`card`]).
pub fn card_of(state_dir: &Path, id: &str) -> Option<Card> {
    card(read_state(state_dir).as_deref(), id)
}

fn read_state(state_dir: &Path) -> Option<String> {
    std::fs::read_to_string(state_dir.join(STATE_FILE)).ok()
}

/// Waits until `wanted(card)` (None: the file does not name it); the last word on timeout.
pub fn wait_for(state_dir: &Path, id: &str, wanted: impl Fn(Option<&Card>) -> bool, within: Duration) -> Result<(), String> {
    let deadline = Instant::now() + within;
    loop {
        if wanted(card_of(state_dir, id).as_ref()) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "the node's supervisor reports {id} as {} after {} s (is the node running? `ragon server status`)",
                state_of(state_dir, id),
                within.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Whether the supervisor took the request within [`TAKE_WAIT`] (or `within`, when shorter).
fn taken(state_dir: &Path, start: bool, id: &str, within: Duration) -> bool {
    let path = request_path(state_dir, start, id);
    let deadline = Instant::now() + within.min(TAKE_WAIT);
    while path.exists() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    true
}

/// How a stop ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    /// The supervisor took the request and the sidecar's process has ended.
    Done,
    /// No supervisor took the request (the node is not running, so neither is the sidecar); the
    /// request is taken back.
    NoSupervisor,
}

/// Asks the supervisor to stop `id`, whatever its state file says, and waits until it took the
/// request and the process ended. A stop request holds the sidecar until the next start request,
/// a restart that was waiting included.
pub fn stop(state_dir: &Path, id: &str, within: Duration) -> Result<Stopped, String> {
    // A node whose supervisor never ran has no state folder to leave a request in, and runs nothing.
    if !state_dir.exists() {
        return Ok(Stopped::NoSupervisor);
    }
    request(state_dir, false, id)?;
    if !taken(state_dir, false, id, within) {
        let _ = std::fs::remove_file(request_path(state_dir, false, id));
        return Ok(Stopped::NoSupervisor);
    }
    wait_for(state_dir, id, |card| card.is_none_or(|c| !c.running), within)?;
    Ok(Stopped::Done)
}

/// Switches `id` on in the settings, asks the supervisor to start it and waits until its process
/// runs.
pub fn start(state_dir: &Path, id: &str, within: Duration) -> Result<(), String> {
    switch(state_dir, &[id], true)?;
    request(state_dir, true, id)?;
    if !taken(state_dir, true, id, within) {
        let _ = std::fs::remove_file(request_path(state_dir, true, id));
        return Err(format!("the node's supervisor did not take the start request for {id} (is the node running? `ragon server status`)"));
    }
    wait_for(state_dir, id, |card| card.is_some_and(|c| c.running), within).map_err(|why| {
        if card_of(state_dir, id).is_some_and(|c| !c.enabled) {
            format!("the node's supervisor keeps {id} switched off: it did not take the settings' switch while it runs ({why})")
        } else {
            why
        }
    })
}

/// [`stop`] then [`start`]: a sidecar that reads its files only when it starts (the control plane's
/// certificate and configuration) serves the new ones. A stop that no supervisor takes is fine
/// here; the start then says the node is not running.
pub fn restart(state_dir: &Path, id: &str, within: Duration) -> Result<(), String> {
    stop(state_dir, id, within)?;
    start(state_dir, id, within)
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
    fn switching_creates_the_settings_folder_when_no_supervisor_ever_ran() {
        let root = std::env::temp_dir().join(format!("ragon-switch-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = root.join("home").join("state").join("node");
        assert!(!root.exists());
        switch(&state, &[SERVER_SIDECAR], true).unwrap();
        let text = std::fs::read_to_string(root.join("home").join("state").join(SETTINGS_FILE)).unwrap();
        assert!(text.contains("\"enabled\": true"), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_stop_on_a_node_whose_supervisor_never_ran_finds_nothing_to_stop() {
        let root = std::env::temp_dir().join(format!("ragon-switch-never-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = root.join("home").join("state").join("node");
        switch(&state, &[TUNNEL_SIDECAR], false).unwrap();
        assert_eq!(stop(&state, TUNNEL_SIDECAR, Duration::from_millis(300)), Ok(Stopped::NoSupervisor));
        assert!(!state.exists(), "nothing is made for a request nobody reads");
        let _ = std::fs::remove_dir_all(&root);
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
        std::fs::write(state.join(STATE_FILE), r#"[{"id": "netbird-server", "state": "running", "running": true, "enabled": true}]"#).unwrap();
        assert!(wait_for(&state, SERVER_SIDECAR, |c| c.is_some_and(|c| c.running), Duration::from_secs(1)).is_ok());
        let late = wait_for(&state, TUNNEL_SIDECAR, |c| c.is_some(), Duration::from_millis(600)).unwrap_err();
        assert!(late.contains("netbird-tunnel as not installed"), "{late}");
        // Nobody takes the requests: a stop says so and takes its request back; a start fails.
        std::fs::remove_file(state.join("sidecar-stop-netbird-tunnel")).unwrap();
        std::fs::remove_file(state.join("sidecar-start-netbird-server")).unwrap();
        assert_eq!(stop(&state, TUNNEL_SIDECAR, Duration::from_millis(500)), Ok(Stopped::NoSupervisor));
        assert!(!state.join("sidecar-stop-netbird-tunnel").exists(), "taken back");
        std::fs::write(root.join(SETTINGS_FILE), "{}").unwrap();
        let none = start(&state, TUNNEL_SIDECAR, Duration::from_millis(500)).unwrap_err();
        assert!(none.contains("did not take the start request"), "{none}");
        assert!(!state.join("sidecar-start-netbird-tunnel").exists(), "taken back");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A supervisor without the live switch takes the start request and keeps the sidecar off:
    /// the start says so instead of a bare timeout.
    #[test]
    fn a_start_the_supervisor_keeps_switched_off_says_so() {
        let root = std::env::temp_dir().join(format!("ragon-switch-off-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = root.join("node");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join(STATE_FILE), r#"[{"id": "netbird-server", "state": "stopped", "running": false, "enabled": false, "reason": "off (switched off in the settings)"}]"#).unwrap();
        let taker = {
            let state = state.clone();
            std::thread::spawn(move || {
                let request = state.join("sidecar-start-netbird-server");
                for _ in 0..100 {
                    if std::fs::remove_file(&request).is_ok() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            })
        };
        let off = start(&state, SERVER_SIDECAR, Duration::from_millis(800)).unwrap_err();
        taker.join().unwrap();
        assert!(off.contains("keeps netbird-server switched off"), "{off}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A stand-in supervisor: takes each request file as it appears and writes the state it names.
    fn supervisor(state: &Path, takes: Vec<(&'static str, &'static str)>) -> std::thread::JoinHandle<()> {
        let state = state.to_path_buf();
        std::thread::spawn(move || {
            for (request, after) in takes {
                let request = state.join(request);
                for _ in 0..200 {
                    if std::fs::remove_file(&request).is_ok() {
                        // By rename, as the supervisor does: a half-written state reads as "no process".
                        let staged = state.join("staged");
                        std::fs::write(&staged, after).unwrap();
                        std::fs::rename(staged, state.join(STATE_FILE)).unwrap();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        })
    }

    const RUNNING: &str = r#"[{"id": "netbird-server", "state": "running", "running": true, "enabled": true}]"#;
    const STOPPED: &str = r#"[{"id": "netbird-server", "state": "stopped", "running": false, "enabled": true}]"#;

    #[test]
    fn a_stop_the_supervisor_takes_is_done_once_the_process_has_ended() {
        let root = std::env::temp_dir().join(format!("ragon-switch-stop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = root.join("node");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join(STATE_FILE), RUNNING).unwrap();
        let sup = supervisor(&state, vec![("sidecar-stop-netbird-server", STOPPED)]);
        assert_eq!(stop(&state, SERVER_SIDECAR, Duration::from_secs(3)), Ok(Stopped::Done));
        sup.join().unwrap();
        assert!(!card_of(&state, SERVER_SIDECAR).unwrap().running);
        // Taken but the process never ends: the wait names the sidecar's state instead of hanging.
        std::fs::write(state.join(STATE_FILE), RUNNING).unwrap();
        let sup = supervisor(&state, vec![("sidecar-stop-netbird-server", RUNNING)]);
        let stuck = stop(&state, SERVER_SIDECAR, Duration::from_millis(600)).unwrap_err();
        sup.join().unwrap();
        assert!(stuck.contains("netbird-server") && stuck.contains("after 0 s"), "{stuck}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_start_switches_the_sidecar_on_and_waits_for_its_process() {
        let root = std::env::temp_dir().join(format!("ragon-switch-start-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = root.join("node");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join(STATE_FILE), STOPPED).unwrap();
        let sup = supervisor(&state, vec![("sidecar-start-netbird-server", RUNNING)]);
        start(&state, SERVER_SIDECAR, Duration::from_secs(3)).unwrap();
        sup.join().unwrap();
        let settings = std::fs::read_to_string(root.join(SETTINGS_FILE)).unwrap();
        assert!(settings.contains("\"netbird-server\"") && settings.contains("\"enabled\": true"), "{settings}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_restart_stops_then_starts_and_a_stop_nobody_takes_does_not_block_the_start() {
        let root = std::env::temp_dir().join(format!("ragon-switch-restart-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = root.join("node");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join(STATE_FILE), RUNNING).unwrap();
        let sup = supervisor(
            &state,
            vec![("sidecar-stop-netbird-server", STOPPED), ("sidecar-start-netbird-server", RUNNING)],
        );
        restart(&state, SERVER_SIDECAR, Duration::from_secs(3)).unwrap();
        sup.join().unwrap();
        assert!(card_of(&state, SERVER_SIDECAR).unwrap().running);
        // No supervisor at all: the stop is fine, the start says the node is not running.
        std::fs::remove_file(state.join(STATE_FILE)).unwrap();
        let err = restart(&state, SERVER_SIDECAR, Duration::from_millis(400)).unwrap_err();
        assert!(err.contains("did not take the start request"), "{err}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_names_are_the_supervisors() {
        assert_eq!(SETTINGS_FILE, ragon_supervisor::sidecar::SETTINGS_FILE);
        assert_eq!(REQUEST_PREFIX, ragon_supervisor::sidecar_run::REQUEST_PREFIX);
        assert_eq!(STATE_FILE, ragon_supervisor::sidecar_run::STATE);
    }
}
