use super::*;
use ragon_remote_node::setup::Processes;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

#[test]
fn setup_takes_the_box_name_and_its_options_in_any_order() {
    assert_eq!(
        SetupArgs::parse(&args(&["remote.example.org"])),
        Some(SetupArgs { dns_name: "remote.example.org".into(), ..Default::default() })
    );
    assert_eq!(
        SetupArgs::parse(&args(&["--yes", "--ssh", "box-alias", "remote.example.org", "--ca-scope", "example.org"])),
        Some(SetupArgs {
            dns_name: "remote.example.org".into(),
            ssh: Some("box-alias".into()),
            ca_scope: Some("example.org".into()),
            yes: true
        })
    );
    for bad in [
        &[][..],
        &["--yes"][..],
        &["a.example.org", "b.example.org"][..],
        &["a.example.org", "--ssh"][..],
        &["a.example.org", "--ssh", "--yes"][..],
        &["a.example.org", "--yes", "--yes"][..],
        &["a.example.org", "--box-only"][..],
    ] {
        assert_eq!(SetupArgs::parse(&args(bad)), None, "{bad:?}");
    }
    let routed = super::super::super::Request::from_args(&args(&["setup", "remote.example.org", "--yes"]));
    assert_eq!(
        routed,
        super::super::super::Request::Primary(super::super::Command::Setup(SetupArgs {
            dns_name: "remote.example.org".into(),
            yes: true,
            ..Default::default()
        }))
    );
}

/// A supervisor on a state folder: takes request files, keeps `sidecars-state.json` as the real
/// one does (a start runs only what the settings switch on).
struct FakeSupervisor {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeSupervisor {
    fn start(root: &Path, ids: &[&'static str]) -> FakeSupervisor {
        let state = root.join("node");
        std::fs::create_dir_all(&state).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let ids = ids.to_vec();
        let root = root.to_path_buf();
        let thread = std::thread::spawn(move || {
            let mut running: std::collections::BTreeSet<String> = Default::default();
            while !flag.load(Ordering::SeqCst) {
                let settings = std::fs::read_to_string(root.join(switch::SETTINGS_FILE)).unwrap_or_default();
                let enabled = |id: &str| {
                    json::parse(&settings).ok().and_then(|v| v.get(id).and_then(|c| c.get("enabled")).cloned()) == Some(Value::Bool(true))
                };
                for entry in std::fs::read_dir(&state).unwrap().flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let Some(rest) = name.strip_prefix(switch::REQUEST_PREFIX) else { continue };
                    let _ = std::fs::remove_file(entry.path());
                    match rest.split_once('-') {
                        Some(("start", id)) if enabled(id) => {
                            running.insert(id.to_string());
                        }
                        Some(("stop", id)) => {
                            running.remove(id);
                        }
                        _ => {}
                    }
                }
                let cards: Vec<String> = ids
                    .iter()
                    .map(|id| {
                        format!(
                            r#"{{"id": "{id}", "state": "{}", "enabled": {}}}"#,
                            if running.contains(*id) { "running" } else { "stopped" },
                            enabled(id)
                        )
                    })
                    .collect();
                std::fs::write(state.join(ragon_remote_node::status::STATE_FILE), format!("[{}]", cards.join(","))).unwrap();
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        FakeSupervisor { stop, thread: Some(thread) }
    }
}

impl Drop for FakeSupervisor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[test]
fn the_supervised_start_is_switched_on_and_asked_for_and_the_stop_waits_for_it() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("node");
    let _supervisor = FakeSupervisor::start(root.path(), &[SERVER_SIDECAR, TUNNEL_SIDECAR]);
    std::thread::sleep(Duration::from_millis(200));
    let mut processes = Supervised { state: state.clone(), log: root.path().join("first.log"), first: None };
    processes.stop_tunnel().unwrap();
    assert_eq!(switch::state_of(&state, SERVER_SIDECAR), "switched off");
    processes.start_supervised().unwrap();
    assert_eq!(switch::state_of(&state, SERVER_SIDECAR), "running");
    let settings = std::fs::read_to_string(root.path().join(switch::SETTINGS_FILE)).unwrap();
    let settings = json::parse(&settings).unwrap();
    assert_eq!(settings.get(SERVER_SIDECAR).and_then(|c| c.get("enabled")), Some(&Value::Bool(true)));
    assert_eq!(settings.get(TUNNEL_SIDECAR).and_then(|c| c.get("enabled")), Some(&Value::Bool(false)), "the stage switches only the control plane on");
    processes.stop_server().unwrap();
    assert_eq!(switch::state_of(&state, SERVER_SIDECAR), "stopped");
    start_sidecar(&state, TUNNEL_SIDECAR).unwrap();
    assert_eq!(switch::state_of(&state, TUNNEL_SIDECAR), "running");
    processes.stop_tunnel().unwrap();
    assert_eq!(switch::state_of(&state, TUNNEL_SIDECAR), "switched off");
}

#[test]
fn the_first_start_is_this_processes_child_and_never_outlives_the_stage() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("node");
    std::fs::create_dir_all(&state).unwrap();
    let log = root.path().join("first.log");
    let mut processes = Supervised { state, log: log.clone(), first: None };
    let command = control_plane::Command {
        program: PathBuf::from("/bin/sh"),
        args: vec!["-c".into(), "echo started:$RAGON_TEST_FIRST; exec sleep 60".into()],
        env: vec![("RAGON_TEST_FIRST".into(), "yes".into())],
    };
    processes.start_first(&command).unwrap();
    let pid = processes.first.as_ref().unwrap().id();
    std::thread::sleep(Duration::from_millis(300));
    processes.stop_server().unwrap();
    assert!(processes.first.is_none());
    assert!(std::fs::read_to_string(&log).unwrap().contains("started:yes"));
    assert!(!Path::new(&format!("/proc/{pid}")).exists(), "stopped and reaped");
    processes.start_first(&command).unwrap();
    let pid = processes.first.as_ref().unwrap().id();
    drop(processes);
    std::thread::sleep(Duration::from_millis(100));
    assert!(!Path::new(&format!("/proc/{pid}")).exists(), "dropped, the first start is gone");
}

#[test]
fn a_supervisor_that_does_not_answer_is_named() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("node");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join(ragon_remote_node::status::STATE_FILE), r#"[{"id": "netbird-server", "state": "stopped", "enabled": false}]"#).unwrap();
    let late = switch::wait_for(&state, SERVER_SIDECAR, |w| !switch::not_running(w), Duration::from_millis(600)).unwrap_err();
    assert!(late.contains("is the node running?"), "{late}");
    assert!(state.read_dir().unwrap().count() == 1);
}

struct NoManagement;

impl ragon_remote_node::management::Transport for NoManagement {
    fn request(&mut self, _: &str, _: &str, _: Option<&str>, _: Option<&str>) -> (u16, String) {
        (0, String::new())
    }
}

/// A refused proof starts and stops nothing (the tunnel runs on as it was); a bootstrap that fails
/// after the stage stopped the tunnel leaves it stopped: only `run` starts it, after the stage's Ok.
#[test]
fn a_failed_bootstrap_leaves_the_tunnel_off() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("node");
    let _supervisor = FakeSupervisor::start(root.path(), &[SERVER_SIDECAR, TUNNEL_SIDECAR]);
    std::thread::sleep(Duration::from_millis(200));
    start_sidecar(&state, TUNNEL_SIDECAR).unwrap();
    let dirs = RemoteDirs::unix(root.path());
    let install = root.path().join("install");
    std::fs::create_dir_all(&install).unwrap();
    let stage = Stage::new(&dirs, &install, false, "remote.example.org", "remote.example.org", "01234567-89ab-cdef-0123-456789abcdef", "20261218");
    let mut processes = Supervised { state: state.clone(), log: root.path().join("first.log"), first: None };
    let refused = stage::control_plane(&stage, &mut NoManagement, &mut processes, |_| Err("not confined".to_string())).unwrap_err();
    assert!(refused.0.contains("not confined"), "{}", refused.0);
    assert_eq!(switch::state_of(&state, TUNNEL_SIDECAR), "running", "a refused proof stops nothing");
    assert_eq!(switch::state_of(&state, SERVER_SIDECAR), "switched off", "and starts nothing");

    // The stage's own order when management never answers: the tunnel stops, the server starts and stops.
    processes.stop_tunnel().unwrap();
    processes.start_supervised().unwrap();
    processes.stop_server().unwrap();
    assert_eq!(switch::state_of(&state, TUNNEL_SIDECAR), "switched off");
    let settings = json::parse(&std::fs::read_to_string(root.path().join(switch::SETTINGS_FILE)).unwrap()).unwrap();
    assert_eq!(settings.get(TUNNEL_SIDECAR).and_then(|c| c.get("enabled")), Some(&Value::Bool(false)), "and off at the node's next start too");
}

/// Setup's names for the node's own peer are the locator's overlay prefixes.
#[test]
fn the_node_peer_prefixes_are_the_locators() {
    let mut locator = vec![ragon_node_locator::OVERLAY_PREFIX];
    locator.extend(ragon_node_locator::LEGACY_OVERLAY_PREFIXES.iter().copied());
    assert_eq!(setup_run::NODE_PEER_PREFIXES.to_vec(), locator);
}
