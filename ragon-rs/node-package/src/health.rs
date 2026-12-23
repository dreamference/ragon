//! After an install or update: is every sidecar the archive brought healthy? Read from the
//! supervisor's state file `sidecars-state.json` (interface I2: a list of `{id, label, state,
//! running, enabled, reason, line, ...}`, `state` being `running` only once the health check has
//! answered). A sidecar switched off in the node's settings counts as healthy (the admin's choice);
//! an on-demand one that is not running gets one start request (`ragon server sidecar start <id>`),
//! so the update proves it too. On-demand sidecars are proven one at a time (a 64 GB node runs one
//! on-demand sidecar at a time, interface I1): the next is asked for only once the one before has
//! answered, and a sidecar proven once stays proven when the supervisor later stops it. A state file
//! older than the service's start is not read: the old version's file must not pass the new one.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::Value;

/// The supervisor's state file in its state folder (`ProgramData\Ragon\node`).
pub const STATE_FILE: &str = "sidecars-state.json";

/// The state file as read, with its write time.
pub struct StateFile {
    pub written: SystemTime,
    pub text: String,
}

/// What the wait needs from the node; the tests pass a scripted one.
pub trait Probe {
    /// The state file, or `None` while the supervisor has written none.
    fn state(&self) -> Result<Option<StateFile>, String>;
    /// Asks the supervisor to start an on-demand sidecar.
    fn request_start(&self, id: &str) -> Result<(), String>;
    /// Time since the wait began.
    fn elapsed(&self) -> Duration;
    /// Waits one poll interval.
    fn pause(&self);
}

#[derive(Debug, PartialEq, Eq)]
enum Seen {
    Healthy,
    Off,
    OnDemand,
    Waiting(String),
}

fn classify(entry: Option<&Value>, id: &str) -> Seen {
    let Some(e) = entry else {
        return Seen::Waiting(format!("{id}: not in the supervisor's list yet"));
    };
    let text = |key: &str| e.get(key).and_then(Value::as_str).unwrap_or_default();
    if e.get("enabled").and_then(Value::as_bool) == Some(false) {
        return Seen::Off;
    }
    if text("state") == "running" {
        return Seen::Healthy;
    }
    // `hold` once the supervisor writes it (HOOK asked of rel11-w-shared); its wording until then.
    if text("hold") == "demand" || text("reason").starts_with("on demand") {
        return Seen::OnDemand;
    }
    let line = text("line");
    Seen::Waiting(if line.is_empty() { format!("{id}: {}", text("state")) } else { line.to_string() })
}

/// Waits until every sidecar in `expected` is healthy (or switched off), for at most `limit`.
/// `since` is when the service was started; an older state file is not believed. The error names
/// each sidecar not yet proven with its status line.
///
/// An always-on sidecar must be healthy in the snapshot the wait ends on: one that answered once
/// and then stopped is not healthy. Only an on-demand sidecar (one the wait saw held on demand) is
/// remembered once it answered, because the 64 GB policy runs one at a time: the supervisor may
/// stop it again to give the next one its slot.
pub fn wait_healthy(probe: &dyn Probe, expected: &[String], since: SystemTime, limit: Duration) -> Result<(), String> {
    // On-demand sidecars seen answering: they may yield their slot afterwards.
    let mut proven = std::collections::BTreeSet::new();
    // Sidecars this wait saw held on demand.
    let mut demand = std::collections::BTreeSet::new();
    // The on-demand sidecar asked to start and not yet seen answering: at most one at a time.
    let mut turn: Option<String> = None;
    loop {
        let waiting: Vec<String> = match probe.state()? {
            None => vec!["the supervisor has not written its sidecar state yet".into()],
            Some(file) if file.written < since => vec!["the supervisor's sidecar state is older than the new start".into()],
            Some(file) => {
                let list: Vec<Value> = match serde_json::from_str::<Value>(&file.text) {
                    Ok(Value::Array(list)) => list,
                    // Caught mid-write: read again next time.
                    _ => Vec::new(),
                };
                let mut waiting = Vec::new();
                for id in expected {
                    if proven.contains(id) {
                        continue;
                    }
                    let entry = list.iter().find(|e| e.get("id").and_then(Value::as_str) == Some(id));
                    match classify(entry, id) {
                        Seen::Healthy | Seen::Off => {
                            if demand.contains(id) {
                                proven.insert(id.clone());
                            }
                            if turn.as_deref() == Some(id.as_str()) {
                                turn = None;
                            }
                        }
                        Seen::OnDemand => {
                            demand.insert(id.clone());
                            match &turn {
                                None => {
                                    probe.request_start(id)?;
                                    turn = Some(id.clone());
                                    waiting.push(format!("{id}: started on demand, not answering yet"));
                                }
                                Some(other) if other == id => waiting.push(format!("{id}: started on demand, not answering yet")),
                                Some(other) => waiting.push(format!("{id}: on demand, waits for {other} to answer first")),
                            }
                        }
                        Seen::Waiting(line) => waiting.push(line),
                    }
                }
                waiting
            }
        };
        if waiting.is_empty() {
            return Ok(());
        }
        if probe.elapsed() >= limit {
            return Err(format!("not healthy after {} s: {}", limit.as_secs(), waiting.join("; ")));
        }
        probe.pause();
    }
}

/// The wait's limit: every descriptor's `start_timeout_s` added up (on-demand sidecars start one
/// after another), plus the supervisor's first poll and a start request's round trip.
pub fn limit_for(descriptors: &[crate::manifest::DescriptorRef]) -> Duration {
    let starts: u64 = descriptors.iter().map(|d| d.start_timeout_s).sum();
    Duration::from_secs(if descriptors.is_empty() { 60 } else { starts } + 30)
}

/// The real node: the state file in `state_dir`, start requests through the installed `ragon`.
pub struct NodeProbe {
    pub state_dir: PathBuf,
    /// The new version's `ragon` (`ragon.exe` in `current\bin`), which sends `server sidecar start`.
    pub ragon: PathBuf,
    pub started: std::time::Instant,
    pub interval: Duration,
}

impl NodeProbe {
    pub fn new(state_dir: &Path, ragon: &Path) -> NodeProbe {
        NodeProbe { state_dir: state_dir.into(), ragon: ragon.into(), started: std::time::Instant::now(), interval: Duration::from_secs(2) }
    }
}

impl Probe for NodeProbe {
    fn state(&self) -> Result<Option<StateFile>, String> {
        let path = self.state_dir.join(STATE_FILE);
        let Ok(meta) = std::fs::metadata(&path) else { return Ok(None) };
        let written = meta.modified().map_err(|e| format!("{}: {e}", path.display()))?;
        match std::fs::read_to_string(&path) {
            Ok(text) => Ok(Some(StateFile { written, text })),
            Err(_) => Ok(None),
        }
    }

    fn request_start(&self, id: &str) -> Result<(), String> {
        let out = std::process::Command::new(&self.ragon)
            .args(["server", "sidecar", "start", id, "--state-dir"])
            .arg(&self.state_dir)
            .output()
            .map_err(|e| format!("could not run {}: {e}", self.ragon.display()))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!("ragon server sidecar start {id}: {}", String::from_utf8_lossy(&out.stderr).trim()))
        }
    }

    fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    fn pause(&self) {
        std::thread::sleep(self.interval);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// Hands out the scripted state files one per read (the last one repeats); one second a pause.
    struct Script {
        files: RefCell<Vec<Option<(SystemTime, String)>>>,
        clock: Cell<u64>,
        starts: RefCell<Vec<String>>,
        /// The clock at each start request.
        asked_at: RefCell<Vec<u64>>,
    }

    impl Script {
        fn new(files: Vec<Option<(SystemTime, &str)>>) -> Script {
            Script {
                files: RefCell::new(files.into_iter().map(|f| f.map(|(t, s)| (t, s.to_string()))).collect()),
                clock: Cell::new(0),
                starts: RefCell::new(Vec::new()),
                asked_at: RefCell::new(Vec::new()),
            }
        }
    }

    impl Probe for Script {
        fn state(&self) -> Result<Option<StateFile>, String> {
            let mut files = self.files.borrow_mut();
            let next = if files.len() > 1 { files.remove(0) } else { files[0].clone() };
            Ok(next.map(|(written, text)| StateFile { written, text }))
        }
        fn request_start(&self, id: &str) -> Result<(), String> {
            self.starts.borrow_mut().push(id.into());
            self.asked_at.borrow_mut().push(self.clock.get());
            Ok(())
        }
        fn elapsed(&self) -> Duration {
            Duration::from_secs(self.clock.get())
        }
        fn pause(&self) {
            self.clock.set(self.clock.get() + 1);
        }
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    const SEARCH_UP: &str = r#"{"id":"search","state":"running","running":true,"enabled":true,"reason":null,"line":"Web search (search): running"}"#;
    const VOICE_DEMAND: &str = r#"{"id":"voice","state":"stopped","running":false,"enabled":true,"reason":"on demand: not running","line":"Voice (voice): on demand: not running"}"#;
    const VOICE_UP: &str = r#"{"id":"voice","state":"running","running":true,"enabled":true,"reason":null,"line":"Voice (voice): running"}"#;
    const FORGE_OFF: &str = r#"{"id":"forge","state":"stopped","running":false,"enabled":false,"reason":"off (switched off in the settings)","line":"Forge (forge): off"}"#;

    #[test]
    fn healthy_when_every_sidecar_runs_is_switched_off_or_comes_up_on_request() {
        let t = SystemTime::now();
        let first = format!("[{SEARCH_UP},{VOICE_DEMAND},{FORGE_OFF}]");
        let second = format!("[{SEARCH_UP},{VOICE_UP},{FORGE_OFF}]");
        let probe = Script::new(vec![None, Some((t, &first)), Some((t, &second))]);
        wait_healthy(&probe, &ids(&["search", "voice", "forge"]), t, Duration::from_secs(60)).unwrap();
        assert_eq!(*probe.starts.borrow(), ids(&["voice"]), "one start request for the on-demand sidecar");
    }

    const IMAGES_DEMAND: &str = r#"{"id":"image-search","state":"stopped","running":false,"enabled":true,"reason":"on demand: not running","line":"Image search (image-search): on demand: not running"}"#;
    const IMAGES_UP: &str = r#"{"id":"image-search","state":"running","running":true,"enabled":true,"reason":null,"line":"Image search (image-search): running"}"#;

    #[test]
    fn on_a_64_gb_node_the_two_on_demand_sidecars_are_proven_one_after_the_other() {
        // The 64 GB policy: voice and image-search both on demand, one running at a time. The
        // supervisor stops voice to start image-search; voice stays proven.
        let t = SystemTime::now();
        let both_idle = format!("[{SEARCH_UP},{VOICE_DEMAND},{IMAGES_DEMAND}]");
        let voice_up = format!("[{SEARCH_UP},{VOICE_UP},{IMAGES_DEMAND}]");
        let voice_still_up = voice_up.clone();
        let images_up = format!("[{SEARCH_UP},{VOICE_DEMAND},{IMAGES_UP}]");
        let probe = Script::new(vec![
            Some((t, &both_idle)),
            Some((t, &both_idle)),
            Some((t, &voice_up)),
            Some((t, &voice_still_up)),
            Some((t, &images_up)),
        ]);
        wait_healthy(&probe, &ids(&["search", "voice", "image-search"]), t, Duration::from_secs(60)).unwrap();
        assert_eq!(*probe.starts.borrow(), ids(&["voice", "image-search"]), "one start request each");
        // image-search is asked for only on the poll that saw voice answer, never beside it.
        assert_eq!(*probe.asked_at.borrow(), vec![0, 2]);
    }

    const SEARCH_DOWN: &str = r#"{"id":"search","state":"stopped","running":false,"enabled":true,"reason":"exited with code 1","line":"Web search (search): exited with code 1"}"#;

    #[test]
    fn an_always_on_sidecar_that_answered_once_and_then_stopped_is_not_healthy() {
        // Review rv3: search answers on the first poll and dies while voice starts on demand. The
        // snapshot the wait ends on shows search stopped, so the update is not healthy.
        let t = SystemTime::now();
        let first = format!("[{SEARCH_UP},{VOICE_DEMAND}]");
        let search_died = format!("[{SEARCH_DOWN},{VOICE_UP}]");
        let probe = Script::new(vec![Some((t, &first)), Some((t, &search_died))]);
        let err = wait_healthy(&probe, &ids(&["search", "voice"]), t, Duration::from_secs(5)).unwrap_err();
        assert!(err.contains("Web search (search): exited with code 1"), "{err}");
        assert!(!err.contains("voice"), "voice answered on demand and stays proven: {err}");
        // Search back up: healthy, and voice is not asked for twice.
        let back = format!("[{SEARCH_UP},{VOICE_DEMAND}]");
        let probe = Script::new(vec![Some((t, &first)), Some((t, &search_died)), Some((t, &back))]);
        wait_healthy(&probe, &ids(&["search", "voice"]), t, Duration::from_secs(5)).unwrap();
        assert_eq!(*probe.starts.borrow(), ids(&["voice"]));
    }

    #[test]
    fn on_a_64_gb_node_an_always_on_sidecar_must_still_run_when_the_on_demand_ones_are_done() {
        // Both 64 GB on-demand sidecars proven in turn, but search stopped meanwhile: not healthy.
        let t = SystemTime::now();
        let both_idle = format!("[{SEARCH_UP},{VOICE_DEMAND},{IMAGES_DEMAND}]");
        let voice_up = format!("[{SEARCH_UP},{VOICE_UP},{IMAGES_DEMAND}]");
        let images_up_search_down = format!("[{SEARCH_DOWN},{VOICE_DEMAND},{IMAGES_UP}]");
        let probe = Script::new(vec![Some((t, &both_idle)), Some((t, &voice_up)), Some((t, &images_up_search_down))]);
        let err = wait_healthy(&probe, &ids(&["search", "voice", "image-search"]), t, Duration::from_secs(6)).unwrap_err();
        assert_eq!(err, "not healthy after 6 s: Web search (search): exited with code 1");
        assert_eq!(*probe.starts.borrow(), ids(&["voice", "image-search"]));
    }

    #[test]
    fn the_second_on_demand_sidecar_waits_while_the_first_never_answers() {
        let t = SystemTime::now();
        let both_idle = format!("[{VOICE_DEMAND},{IMAGES_DEMAND}]");
        let probe = Script::new(vec![Some((t, &both_idle))]);
        let err = wait_healthy(&probe, &ids(&["voice", "image-search"]), t, Duration::from_secs(5)).unwrap_err();
        assert_eq!(*probe.starts.borrow(), ids(&["voice"]));
        assert!(err.contains("voice: started on demand, not answering yet"), "{err}");
        assert!(err.contains("image-search: on demand, waits for voice to answer first"), "{err}");
    }

    #[test]
    fn the_old_versions_state_file_is_not_believed() {
        let since = SystemTime::now();
        let old = since - Duration::from_secs(5);
        let all_up = format!("[{SEARCH_UP}]");
        let probe = Script::new(vec![Some((old, &all_up))]);
        let err = wait_healthy(&probe, &ids(&["search"]), since, Duration::from_secs(3)).unwrap_err();
        assert!(err.contains("older than the new start"), "{err}");
    }

    #[test]
    fn a_sidecar_that_never_answers_fails_the_update_with_its_status_line() {
        let t = SystemTime::now();
        let looping = r#"[{"id":"search","state":"stopped","running":false,"enabled":true,
            "reason":"stopped after 5 failures in 10 minutes","line":"Web search (search): stopped after 5 failures in 10 minutes"}]"#;
        let probe = Script::new(vec![Some((t, looping))]);
        let err = wait_healthy(&probe, &ids(&["search", "voice"]), t, Duration::from_secs(10)).unwrap_err();
        assert!(err.contains("not healthy after 10 s"), "{err}");
        assert!(err.contains("Web search (search): stopped after 5 failures"), "{err}");
        assert!(err.contains("voice: not in the supervisor's list yet"), "{err}");
        assert!(probe.starts.borrow().is_empty());
    }

    #[test]
    fn the_limit_adds_up_every_start_plus_a_margin() {
        let d = |s| crate::manifest::DescriptorRef { id: "x".into(), program: "x".into(), start_timeout_s: s };
        assert_eq!(limit_for(&[d(30), d(120)]), Duration::from_secs(180));
        assert_eq!(limit_for(&[]), Duration::from_secs(90));
    }

    #[test]
    fn classify_reads_hold_reason_and_line_in_that_order() {
        let v = |text: &str| serde_json::from_str::<Value>(text).unwrap();
        assert!(matches!(classify(None, "voice"), Seen::Waiting(m) if m == "voice: not in the supervisor's list yet"));
        // Switched off wins over everything else, even a running state.
        assert!(matches!(classify(Some(&v(r#"{"enabled":false,"state":"running"}"#)), "x"), Seen::Off));
        assert!(matches!(classify(Some(&v(r#"{"state":"running"}"#)), "x"), Seen::Healthy));
        assert!(matches!(classify(Some(&v(r#"{"state":"stopped","hold":"demand"}"#)), "x"), Seen::OnDemand));
        assert!(matches!(classify(Some(&v(r#"{"state":"stopped","reason":"on demand: idle"}"#)), "x"), Seen::OnDemand));
        assert!(matches!(classify(Some(&v(r#"{"state":"stopped","reason":"crashed"}"#)), "x"), Seen::Waiting(m) if m == "x: stopped"));
        assert!(matches!(classify(Some(&v(r#"{"state":"starting","line":"Voice: starting"}"#)), "x"), Seen::Waiting(m) if m == "Voice: starting"));
    }

    #[test]
    fn the_node_probe_reads_the_state_file_and_treats_a_missing_one_as_none() {
        let dir = std::env::temp_dir().join(format!("ragon-probe-{}-{}", std::process::id(), crate::unique_suffix()));
        std::fs::create_dir_all(&dir).unwrap();
        let probe = NodeProbe::new(&dir, Path::new("ragon"));
        assert!(probe.state().unwrap().is_none());
        std::fs::write(dir.join(STATE_FILE), "{\"a\":1}").unwrap();
        let file = probe.state().unwrap().unwrap();
        assert_eq!(file.text, "{\"a\":1}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn state_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-health-{}-{}", std::process::id(), crate::unique_suffix()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_node_probe_reads_no_state_file_as_none_and_a_present_one_as_its_text() {
        let dir = state_dir();
        let probe = NodeProbe::new(&dir, Path::new("ragon"));
        assert!(probe.state().unwrap().is_none());
        std::fs::write(dir.join(STATE_FILE), r#"{"a":1}"#).unwrap();
        let file = probe.state().unwrap().expect("state file");
        assert_eq!(file.text, r#"{"a":1}"#);
        // A directory in the file's place cannot be read: not an error, just no state.
        std::fs::remove_file(dir.join(STATE_FILE)).unwrap();
        std::fs::create_dir(dir.join(STATE_FILE)).unwrap();
        assert!(probe.state().unwrap().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_start_request_names_the_program_that_could_not_run() {
        let dir = state_dir();
        let probe = NodeProbe::new(&dir, &dir.join("no-such-ragon"));
        let err = probe.request_start("whisper").unwrap_err();
        assert!(err.contains("could not run") && err.contains("no-such-ragon"), "{err}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// `true` or `false`, which macOS has in `/usr/bin` only.
    #[cfg(unix)]
    fn system_program(name: &str) -> PathBuf {
        ["/bin", "/usr/bin"].map(|dir| Path::new(dir).join(name)).into_iter().find(|path| path.exists()).expect(name)
    }

    #[cfg(unix)]
    #[test]
    fn a_start_request_fails_when_ragon_is_missing_or_exits_non_zero() {
        let dir = std::env::temp_dir();
        let missing = NodeProbe::new(&dir, Path::new("/nonexistent/ragon-xyz"));
        assert!(missing.request_start("a").unwrap_err().contains("could not run"));
        let failing = NodeProbe::new(&dir, &system_program("false"));
        assert!(failing.request_start("a").unwrap_err().starts_with("ragon server sidecar start a"));
        let ok = NodeProbe::new(&dir, &system_program("true"));
        assert!(ok.request_start("a").is_ok());
    }

    /// A start of a script this test has just written: another test's child, between its fork and its exec, may
    /// still hold the file open for writing ("Text file busy"). That passes within moments; nothing else is tried again.
    #[cfg(unix)]
    fn start_when_free(probe: &NodeProbe, id: &str) -> Result<(), String> {
        for _ in 0..200 {
            match probe.request_start(id) {
                Err(err) if err.contains("Text file busy") => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                done => return done,
            }
        }
        probe.request_start(id)
    }

    #[cfg(unix)]
    #[test]
    fn a_start_request_passes_the_id_and_state_dir_and_reports_a_refusal() {
        use std::os::unix::fs::PermissionsExt;
        let dir = state_dir();
        let fake = dir.join("ragon");
        let log = dir.join("args.txt");
        let script = format!("#!/bin/sh\necho \"$@\" > '{}'\n", log.display());
        std::fs::write(&fake, script).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let probe = NodeProbe::new(&dir, &fake);
        start_when_free(&probe, "whisper").unwrap();
        let args = std::fs::read_to_string(&log).unwrap();
        assert_eq!(args.trim(), format!("server sidecar start whisper --state-dir {}", dir.display()));
        let _ = std::fs::remove_file(&log);
        let refuse = dir.join("refuse");
        std::fs::write(&refuse, "#!/bin/sh\necho 'no such sidecar' >&2\nexit 3\n").unwrap();
        std::fs::set_permissions(&refuse, std::fs::Permissions::from_mode(0o755)).unwrap();
        let refusing = NodeProbe::new(&dir, &refuse);
        let err = start_when_free(&refusing, "bad").unwrap_err();
        assert!(err.contains("ragon server sidecar start bad") && err.contains("no such sidecar"), "{err}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
