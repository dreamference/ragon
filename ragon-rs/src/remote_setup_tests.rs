use super::*;
use ragon_remote_node::public_cert::RunOutput;
use ragon_remote_node::setup::Processes;
use ragon_supervisor::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

#[test]
fn extension_numbers_leave_the_setup_record_readable() {
    let home = tempfile::tempdir().unwrap();
    let dirs = RemoteDirs::unix(home.path());
    std::fs::create_dir_all(&dirs.state).unwrap();
    for n in include_str!("../remote-node/tests/fixtures/extension-numbers.txt").lines() {
        std::fs::write(
            dirs.record(),
            format!(r#"{{"dns_name":"box.example.org","future":{n}}}"#),
        )
        .unwrap();
        let found = records(&dirs, &[dirs.state.join(record_fault::SWITCH_FILE)]);
        assert!(found.record.is_some() && found.refusal().is_none(), "{n}");
    }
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
            narrow_ca: false,
            yes: true
        })
    );
    assert_eq!(
        SetupArgs::parse(&args(&["remote.example.org", "--narrow-ca", "--yes"])),
        Some(SetupArgs { dns_name: "remote.example.org".into(), narrow_ca: true, yes: true, ..Default::default() })
    );
    assert_eq!(SetupArgs::parse(&args(&["remote.example.org", "--narrow-ca", "--narrow-ca"])), None);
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

/// A sidecar's process in [`FakeSupervisor`], as `ragon_supervisor::fleet` moves it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Down,
    /// Live, its health check not answered yet (ticks left).
    Starting(u8),
    Healthy,
    /// Down after a crash, restarting by itself after the ticks left unless held.
    Waiting(u8),
}

#[derive(Clone, Copy, Debug)]
struct FakeMember {
    off: bool,
    requested: bool,
    phase: Phase,
}

type Members = Arc<std::sync::Mutex<std::collections::BTreeMap<String, FakeMember>>>;

/// A supervisor on a state folder: takes request files (removing them), keeps
/// `sidecars-state.json` with the cards the real one writes (`state` running only when healthy,
/// `running` for a live process, `reason` whenever held or down), holds a stopped sidecar until its
/// next start request, restarts a crashed one by itself unless held, and switches a sidecar on at a
/// start request when the settings now say so. `events` records every start and stop it made.
struct FakeSupervisor {
    stop: Arc<AtomicBool>,
    members: Members,
    events: Arc<std::sync::Mutex<Vec<String>>>,
    /// State files written so far.
    ticks: Arc<AtomicU64>,
    /// While set, no process moves to its next phase; requests are still taken.
    frozen: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeSupervisor {
    fn start(root: &Path, ids: &[&'static str]) -> FakeSupervisor {
        let state = root.join("node");
        std::fs::create_dir_all(&state).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let settings_path = root.join(switch::SETTINGS_FILE);
        let enabled = move |id: &str| {
            let settings = std::fs::read_to_string(&settings_path).unwrap_or_default();
            json::parse(&settings).ok().and_then(|v| v.get(id).and_then(|c| c.get("enabled")).cloned()) == Some(Value::Bool(true))
        };
        let members: Members = Arc::new(std::sync::Mutex::new(
            ids.iter().map(|id| (id.to_string(), FakeMember { off: !enabled(id), requested: false, phase: Phase::Down })).collect(),
        ));
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (flag, shared, log) = (stop.clone(), members.clone(), events.clone());
        let ticks = Arc::new(AtomicU64::new(0));
        let frozen = Arc::new(AtomicBool::new(false));
        let (written, held_still) = (ticks.clone(), frozen.clone());
        let thread = std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                let mut all = shared.lock().unwrap();
                let mut requests: Vec<_> = std::fs::read_dir(&state).unwrap().flatten().collect();
                requests.sort_by_key(|e| e.metadata().and_then(|m| m.modified()).ok());
                for entry in requests {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let Some(rest) = name.strip_prefix(switch::REQUEST_PREFIX) else { continue };
                    let _ = std::fs::remove_file(entry.path());
                    let Some((verb, id)) = rest.split_once('-') else { continue };
                    let Some(m) = all.get_mut(id) else { continue };
                    match verb {
                        "start" => {
                            if m.off && enabled(id) {
                                m.off = false;
                            }
                            if !m.off {
                                m.requested = false;
                                if matches!(m.phase, Phase::Down | Phase::Waiting(_)) {
                                    m.phase = Phase::Starting(2);
                                    log.lock().unwrap().push(format!("start {id}"));
                                }
                            }
                        }
                        "stop" => {
                            if !enabled(id) {
                                m.off = true;
                            }
                            m.requested = true;
                            if m.phase != Phase::Down {
                                log.lock().unwrap().push(format!("stop {id}"));
                            }
                            m.phase = Phase::Down;
                        }
                        _ => {}
                    }
                }
                let still = held_still.load(Ordering::SeqCst);
                for (id, m) in all.iter_mut().filter(|_| !still) {
                    m.phase = match m.phase {
                        Phase::Starting(0) => Phase::Healthy,
                        Phase::Starting(n) => Phase::Starting(n - 1),
                        Phase::Waiting(0) if !m.off && !m.requested => {
                            log.lock().unwrap().push(format!("respawn {id}"));
                            Phase::Starting(2)
                        }
                        Phase::Waiting(0) => Phase::Down,
                        Phase::Waiting(n) => Phase::Waiting(n - 1),
                        other => other,
                    };
                }
                let cards: Vec<String> = all
                    .iter()
                    .map(|(id, m)| {
                        let running = matches!(m.phase, Phase::Starting(_) | Phase::Healthy);
                        let held = m.off || m.requested;
                        let reason = match (held, running, m.phase) {
                            (false, true, _) => "null".to_string(),
                            (true, _, _) if m.off => r#""off (switched off in the settings)""#.into(),
                            (true, _, _) => r#""stopped (stop request)""#.into(),
                            (false, false, Phase::Waiting(n)) => format!(r#""restarting in {n} s (exit 1)""#),
                            _ => r#""stopped""#.into(),
                        };
                        format!(
                            r#"{{"id": "{id}", "state": "{}", "running": {running}, "enabled": {}, "reason": {reason}, "line": ""}}"#,
                            if m.phase == Phase::Healthy && !held { "running" } else { "stopped" },
                            !m.off
                        )
                    })
                    .collect();
                drop(all);
                let file = state.join(ragon_remote_node::status::STATE_FILE);
                let temporary = state.join(".state.tmp");
                std::fs::write(&temporary, format!("[{}]", cards.join(","))).unwrap();
                std::fs::rename(&temporary, &file).unwrap();
                written.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        FakeSupervisor { stop, members, events, ticks, frozen, thread: Some(thread) }
    }

    /// Puts `id`'s process in `phase` (a crash, a slow start), as if it got there by itself.
    fn set(&self, id: &str, phase: Phase) {
        self.members.lock().unwrap().get_mut(id).unwrap().phase = phase;
    }

    fn freeze(&self, on: bool) {
        self.frozen.store(on, Ordering::SeqCst);
    }

    /// Waits for `n` more state files. With two or more, the last one was made wholly after the
    /// call, so it shows what was set before it, however slowly the supervisor's thread runs.
    fn wait_ticks(&self, n: u64) {
        let target = self.ticks.load(Ordering::SeqCst) + n;
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        while self.ticks.load(Ordering::SeqCst) < target {
            assert!(std::time::Instant::now() < deadline, "the fake supervisor stopped writing");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn events(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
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
    let supervisor = FakeSupervisor::start(root.path(), &[SERVER_SIDECAR, TUNNEL_SIDECAR]);
    std::thread::sleep(Duration::from_millis(200));
    let mut processes = Supervised { state: state.clone(), log: root.path().join("first.log"), first: None };
    processes.stop_tunnel().unwrap();
    assert_eq!(switch::state_of(&state, SERVER_SIDECAR), "switched off");
    processes.start_supervised().unwrap();
    assert!(switch::card_of(&state, SERVER_SIDECAR).unwrap().running);
    let settings = std::fs::read_to_string(root.path().join(switch::SETTINGS_FILE)).unwrap();
    let settings = json::parse(&settings).unwrap();
    assert_eq!(settings.get(SERVER_SIDECAR).and_then(|c| c.get("enabled")), Some(&Value::Bool(true)));
    assert_eq!(settings.get(TUNNEL_SIDECAR).and_then(|c| c.get("enabled")), Some(&Value::Bool(false)), "the stage switches only the control plane on");
    processes.stop_server().unwrap();
    assert_eq!(switch::state_of(&state, SERVER_SIDECAR), "stopped (stop request)");
    start_sidecar(&state, TUNNEL_SIDECAR).unwrap();
    assert!(switch::card_of(&state, TUNNEL_SIDECAR).unwrap().running);
    processes.stop_tunnel().unwrap();
    assert_eq!(switch::state_of(&state, TUNNEL_SIDECAR), "switched off");
    assert_eq!(supervisor.events(), ["start netbird-server", "stop netbird-server", "start netbird-tunnel", "stop netbird-tunnel"]);
}

/// A tunnel that is starting, not answering or waiting to restart reads as not healthy in the
/// state file; the stage still stops it, and one waiting to restart does not come back.
#[test]
fn a_tunnel_starting_or_waiting_to_restart_is_stopped_and_stays_stopped() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("node");
    let supervisor = FakeSupervisor::start(root.path(), &[SERVER_SIDECAR, TUNNEL_SIDECAR]);
    std::thread::sleep(Duration::from_millis(200));
    start_sidecar(&state, TUNNEL_SIDECAR).unwrap();
    let mut processes = Supervised { state: state.clone(), log: root.path().join("first.log"), first: None };
    for phase in [Phase::Starting(200), Phase::Waiting(20)] {
        // Frozen until the stop is in: a slow test would otherwise find the restart already over.
        supervisor.freeze(true);
        supervisor.set(TUNNEL_SIDECAR, phase);
        supervisor.wait_ticks(2);
        assert_ne!(switch::state_of(&state, TUNNEL_SIDECAR), "running", "{phase:?} is not healthy");
        processes.stop_tunnel().unwrap();
        supervisor.freeze(false);
        // More ticks than the restart's back-off: a sidecar left waiting would be back by now.
        supervisor.wait_ticks(30);
        let card = switch::card_of(&state, TUNNEL_SIDECAR).unwrap();
        assert!(!card.running && !card.enabled, "{phase:?}: {card:?}");
        start_sidecar(&state, TUNNEL_SIDECAR).unwrap();
    }
    assert!(!supervisor.events().iter().any(|e| e.starts_with("respawn")), "{:?}", supervisor.events());
}

/// A rerun restarts a control plane that already runs, so it serves the certificate and the
/// configuration the stage has just written.
#[test]
fn the_supervised_start_restarts_a_running_control_plane() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("node");
    let supervisor = FakeSupervisor::start(root.path(), &[SERVER_SIDECAR, TUNNEL_SIDECAR]);
    std::thread::sleep(Duration::from_millis(200));
    start_sidecar(&state, SERVER_SIDECAR).unwrap();
    switch::wait_for(&state, SERVER_SIDECAR, |c| c.is_some_and(|c| c.healthy), Duration::from_secs(5)).unwrap();
    let mut processes = Supervised { state: state.clone(), log: root.path().join("first.log"), first: None };
    processes.start_supervised().unwrap();
    assert_eq!(supervisor.events(), ["start netbird-server", "stop netbird-server", "start netbird-server"]);
}

#[test]
fn the_first_start_is_this_processes_child_and_never_outlives_the_stage() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("node");
    let _supervisor = FakeSupervisor::start(root.path(), &[SERVER_SIDECAR, TUNNEL_SIDECAR]);
    let log = root.path().join("first.log");
    let mut processes = Supervised { state, log: log.clone(), first: None };
    // One process that says its variable and then stays, in each system's own shell.
    #[cfg(unix)]
    let (program, script) = ("/bin/sh", ["-c", "echo started:$RAGON_TEST_FIRST; exec sleep 60"]);
    #[cfg(windows)]
    let (program, script) = ("powershell.exe", ["-NoProfile", "-Command", "Write-Output ('started:' + $env:RAGON_TEST_FIRST); Start-Sleep -Seconds 60"]);
    let said = || {
        // PowerShell can start slowly under load on hosted Windows runners.
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        while !std::fs::read_to_string(&log).unwrap().contains("started:yes") {
            assert!(std::time::Instant::now() < deadline, "the first start said nothing");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let command = control_plane::Command {
        program: PathBuf::from(program),
        args: script.map(Into::into).to_vec(),
        env: vec![("RAGON_TEST_FIRST".into(), "yes".into())],
    };
    processes.start_first(&command).unwrap();
    let pid = processes.first.as_ref().unwrap().id();
    said();
    processes.stop_server().unwrap();
    assert!(processes.first.is_none());
    assert!(!process_exists(pid), "stopped and reaped");
    processes.start_first(&command).unwrap();
    let pid = processes.first.as_ref().unwrap().id();
    drop(processes);
    std::thread::sleep(Duration::from_millis(100));
    assert!(!process_exists(pid), "dropped, the first start is gone");
}

#[cfg(unix)]
fn process_exists(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(windows)]
fn process_exists(pid: u32) -> bool {
    let out = std::process::Command::new("tasklist.exe").args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"]).output().unwrap();
    assert!(out.status.success(), "tasklist failed");
    String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
}

#[test]
fn a_supervisor_that_does_not_answer_is_named() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("node");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join(ragon_remote_node::status::STATE_FILE), r#"[{"id": "netbird-server", "state": "stopped", "running": false, "enabled": false}]"#).unwrap();
    let late = switch::wait_for(&state, SERVER_SIDECAR, |c| c.is_some_and(|c| c.running), Duration::from_millis(600)).unwrap_err();
    assert!(late.contains("is the node running?"), "{late}");
    let refused = start_sidecar(&state, SERVER_SIDECAR).unwrap_err();
    assert!(refused.contains("did not take the start request"), "{refused}");
    let mut processes = Supervised { state: state.clone(), log: root.path().join("first.log"), first: None };
    let unheld = processes.stop_tunnel().unwrap_err();
    assert!(unheld.contains("did not take the stop request for netbird-tunnel"), "setup never goes on unheld: {unheld}");
    let unheld = processes.stop_server().unwrap_err();
    assert!(unheld.contains("did not take the stop request for netbird-server"), "{unheld}");
    assert_eq!(state.read_dir().unwrap().count(), 1, "no request left behind");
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
    assert!(switch::card_of(&state, TUNNEL_SIDECAR).unwrap().running, "a refused proof stops nothing");
    assert_eq!(switch::state_of(&state, SERVER_SIDECAR), "switched off", "and starts nothing");

    // The stage's own order when management never answers: the tunnel stops, the server starts and stops.
    processes.stop_tunnel().unwrap();
    processes.start_supervised().unwrap();
    processes.stop_server().unwrap();
    assert_eq!(switch::state_of(&state, TUNNEL_SIDECAR), "switched off");
    let settings = json::parse(&std::fs::read_to_string(root.path().join(switch::SETTINGS_FILE)).unwrap()).unwrap();
    assert_eq!(settings.get(TUNNEL_SIDECAR).and_then(|c| c.get("enabled")), Some(&Value::Bool(false)), "and off at the node's next start too");
}

/// Tracker #6218: a rerun on a working primary whose box cannot be reached must leave the tunnel as
/// it found it, once the control plane is known to have its owner.
#[test]
fn a_rerun_that_fails_on_the_box_leaves_a_working_tunnel_on() {
    let owned = |processes: &mut Supervised| {
        // What the stage does on a control plane that has its owner.
        stage::Processes::stop_tunnel(processes)?;
        stage::Processes::start_supervised(processes)?;
        Ok("token".to_string())
    };
    for (was_on, same_box) in [(true, true), (true, false), (false, true)] {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("node");
        let _supervisor = FakeSupervisor::start(root.path(), &[SERVER_SIDECAR, TUNNEL_SIDECAR]);
        std::thread::sleep(Duration::from_millis(200));
        if was_on {
            start_sidecar(&state, TUNNEL_SIDECAR).unwrap();
        }
        let mut processes = Supervised { state: state.clone(), log: root.path().join("first.log"), first: None };
        let outcome = control_plane_then_box(&mut processes, same_box, owned, || Err("no way in".into()));
        assert_eq!(outcome, Err("no way in".to_string()));
        let card = switch::card_of(&state, TUNNEL_SIDECAR).unwrap();
        // Another box's tunnel, or one its owner switched off, stays off.
        let wanted = was_on && same_box;
        assert_eq!((card.enabled, card.running), (wanted, wanted), "{was_on} {same_box}: {card:?}");
    }
}

/// A stage that fails says nothing of an owner: the tunnel stays off, and the error says so.
#[test]
fn a_stage_that_fails_keeps_the_tunnel_off_and_says_it() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("node");
    let _supervisor = FakeSupervisor::start(root.path(), &[SERVER_SIDECAR, TUNNEL_SIDECAR]);
    std::thread::sleep(Duration::from_millis(200));
    start_sidecar(&state, TUNNEL_SIDECAR).unwrap();
    let mut processes = Supervised { state: state.clone(), log: root.path().join("first.log"), first: None };
    let stopped = |processes: &mut Supervised| {
        stage::Processes::stop_tunnel(processes)?;
        Err("it does not answer".to_string())
    };
    let why = control_plane_then_box(&mut processes, true, stopped, || panic!("the box is not asked")).unwrap_err();
    assert!(why.contains("it does not answer") && why.contains("tunnel to the box is off"), "{why}");
    assert!(!switch::card_of(&state, TUNNEL_SIDECAR).unwrap().enabled);
}

/// Setup's names for the node's own peer are the locator's overlay prefixes.
#[test]
fn the_node_peer_prefixes_are_the_locators() {
    let mut locator = vec![ragon_node_locator::OVERLAY_PREFIX];
    locator.extend(ragon_node_locator::LEGACY_OVERLAY_PREFIXES.iter().copied());
    assert_eq!(setup_run::NODE_PEER_PREFIXES.to_vec(), locator);
}

#[test]
fn setup_refuses_up_front_where_it_cannot_finish() {
    assert_eq!(unsupported_platform("windows"), None);
    for os in ["linux", "macos"] {
        let why = unsupported_platform(os).unwrap();
        assert!(why.contains(os) && why.contains("Nothing was changed"), "{why}");
    }
}

/// `setup` for `dns_name` on a folder of its own, with an ssh that does not get in: the outcome
/// and what ssh was asked.
fn set_up_on(root: &Path, dns_name: &str) -> (Result<(), Failure>, Vec<String>) {
    use super::super::remove::tests::Asked;
    let dirs = RemoteDirs::unix(root);
    let switches = [dirs.state.join("hooks.json")];
    let install = root.join("install");
    std::fs::create_dir_all(&install).unwrap();
    std::fs::write(install.join(control_plane::program_name(cfg!(windows))), "x").unwrap();
    let mut ssh = Asked { answer: RunOutput { code: 255, stdout: String::new(), stderr: "no way in".into() }, ..Default::default() };
    let args = SetupArgs { dns_name: dns_name.into(), narrow_ca: true, yes: true, ..Default::default() };
    let outcome = set_up_here(&args, &dirs, &switches, &install, Some("01234567-89ab-cdef-0123-456789abcdef".into()), &mut ssh);
    (outcome, ssh.commands)
}

#[test]
fn setup_asks_the_box_nothing_when_the_records_cannot_be_used_or_name_hooks() {
    use super::super::remove::tests::{NOT_USABLE, held, placed};
    for (named, record, switch) in NOT_USABLE {
        for dns_name in ["remote.example.org", "another.example.org"] {
            let root = tempfile::tempdir().unwrap();
            let dirs = RemoteDirs::unix(root.path());
            let before = placed(&dirs, record, switch);
            let (outcome, asked) = set_up_on(root.path(), dns_name);
            let (code, why) = outcome.unwrap_err();
            assert_eq!(code, 1);
            assert!(why.contains(named) && why.contains("Nothing was changed"), "{record:?} {switch:?}: {why}");
            assert!(asked.is_empty(), "{record:?} {switch:?}: {asked:?}");
            assert_eq!(held(&dirs), before, "{record:?} {switch:?}");
        }
    }
}

#[test]
fn setup_goes_on_to_the_box_over_a_record_without_hooks() {
    use super::super::remove::tests::placed;
    let sound = r#"{"dns_name": "remote.example.org", "ssh": "the-box", "public_certificate": {"issued": "x"}, "relay_pushed": false}"#;
    for (record, switch) in [(None, None), (Some(sound), None), (Some(sound), Some(r#"{"enabled": false}"#))] {
        let root = tempfile::tempdir().unwrap();
        placed(&RemoteDirs::unix(root.path()), record, switch);
        let (outcome, asked) = set_up_on(root.path(), "remote.example.org");
        assert!(outcome.unwrap_err().1.contains("no way in") && asked.len() == 1, "{asked:?}");
    }
}

/// Tracker #4257: a purge that succeeds must not leave the next setup refused.
#[test]
fn a_windows_purge_allows_setup_again_with_the_profile_listener_off() {
    use super::super::remove::tests::{removed_with, split_layout};
    let root = tempfile::tempdir().unwrap();
    let (node, _profile, switches) = split_layout(root.path(), r#"{"dns_name": "remote.example.org"}"#, r#"{"enabled": false}"#);
    let purge = super::super::remove::RemoveArgs { purge: true, yes: true };
    let (purged, asked, _) = removed_with(&node, &switches, root.path().join("supervisor").join("node"), &purge);
    assert_eq!((purged, asked.len()), (Ok(()), 1));
    assert!(!node.record().exists());

    let install = root.path().join("install");
    std::fs::create_dir_all(&install).unwrap();
    std::fs::write(install.join(control_plane::program_name(cfg!(windows))), "x").unwrap();
    let mut ssh = super::super::remove::tests::Asked { answer: RunOutput { code: 255, stdout: String::new(), stderr: "no way in".into() }, ..Default::default() };
    let args = SetupArgs { dns_name: "remote.example.org".into(), narrow_ca: true, yes: true, ..Default::default() };
    let outcome = set_up_here(&args, &node, &switches, &install, Some("01234567-89ab-cdef-0123-456789abcdef".into()), &mut ssh);
    // The ssh here gets in nowhere: setup must have got as far as asking the box.
    assert!(!ssh.commands.is_empty(), "{outcome:?}");
}

/// An ssh that copies the files and then loses the box's script.
struct CutOff(Vec<String>);

impl Ssh for CutOff {
    fn run(&mut self, argv: &[String], _input: Option<&[u8]>, _timeout: Duration) -> RunOutput {
        self.0.push(argv.join(" "));
        let code = if self.0.len() == 1 { 0 } else { 255 };
        RunOutput { code, stdout: String::new(), stderr: "haproxy cannot bind port 443".into() }
    }
}

/// `install_box` on `dirs` for a box reached as `ssh_to`.
fn first_deploy(dirs: &RemoteDirs, ssh_to: &str, ssh: &mut dyn Ssh) -> Result<(), String> {
    let run = Inputs {
        dns_name: "remote.example.org".into(),
        scope: "example.org".into(),
        ssh_to: Some(ssh_to.into()),
        node_id: "01234567-89ab-cdef-0123-456789abcdef".into(),
        overlay_name: "ragon-01234567.example.internal".into(),
    };
    let files = BoxFiles {
        dns_name: &run.dns_name,
        relay_name: &run.dns_name,
        arch: "amd64",
        packages: "apt",
        secret: "secret",
        relay_certificate: b"certificate",
        relay_key: b"key",
        tunnel_public_key: "ssh-ed25519 AAAA ragon-remote-tunnel",
        relay_binary: b"relay",
    };
    install_box(dirs, &run, &[], &files, ssh)
}

/// The same, stopped inside the box's script.
fn failed_first_deploy(dirs: &RemoteDirs, ssh_to: &str) {
    let mut ssh = CutOff(Vec::new());
    let why = first_deploy(dirs, ssh_to, &mut ssh).unwrap_err();
    assert!(why.contains("cannot bind port 443") && ssh.0.len() == 2, "{why}");
}

/// Tracker #6173: the box was changed, but nothing on this machine said which box it was.
#[test]
fn a_first_deploy_that_fails_on_the_box_is_cleaned_there_by_remove() {
    use super::super::remove::tests::{placed, removed_with};
    for purge in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let dirs = RemoteDirs::unix(root.path());
        placed(&dirs, None, None);
        failed_first_deploy(&dirs, "the-box");
        let args = super::super::remove::RemoveArgs { purge, yes: true };
        let switches = [dirs.state.join("hooks.json")];
        let (outcome, asked, _) = removed_with(&dirs, &switches, root.path().join("supervisor").join("node"), &args);
        assert_eq!(outcome, Ok(()), "purge {purge}");
        assert!(asked.len() == 1 && asked[0].contains(" the-box "), "purge {purge}: {asked:?}");
    }
}

/// The note is of one box only until `remote.json` names it, and stays while the box is not clean.
#[test]
fn the_note_of_an_unfinished_box_goes_with_the_record_or_the_removal() {
    use super::super::remove::tests::{placed, removed_with};
    let root = tempfile::tempdir().unwrap();
    let dirs = RemoteDirs::unix(root.path());
    let remove = || {
        let args = super::super::remove::RemoveArgs { purge: false, yes: true };
        removed_with(&dirs, &[dirs.state.join("hooks.json")], root.path().join("supervisor").join("node"), &args)
    };
    let sound = r#"{"dns_name": "old.example.org", "ssh": "old-box"}"#;
    placed(&dirs, Some(sound), None);
    failed_first_deploy(&dirs, "new-box");
    let (outcome, asked, _) = remove();
    assert_eq!(outcome, Ok(()));
    assert!(asked.len() == 2 && asked[0].contains(" old-box ") && asked[1].contains(" new-box "), "{asked:?}");
    assert!(!setup_run::unfinished_box(&dirs).exists());

    failed_first_deploy(&dirs, "old-box");
    assert_eq!(remove().1.len(), 1, "the box on record is cleaned once");

    failed_first_deploy(&dirs, "old-box");
    setup_run::write_record(&dirs, &json::parse(sound).unwrap()).unwrap();
    assert!(!setup_run::unfinished_box(&dirs).exists(), "the record names that same box now");

    std::fs::write(setup_run::unfinished_box(&dirs), "{").unwrap();
    let (code, why) = remove().0.unwrap_err();
    assert!(code == 1 && why.contains("box-unfinished.json"), "{why}");
    assert!(setup_run::unfinished_box(&dirs).exists());
}

const NO_ANSWER: &str = "ssh: connect to host: no route";

/// `remove` on `dirs` while no box answers.
fn removed_unanswered(root: &Path, dirs: &RemoteDirs, purge: bool) -> (Result<(), Failure>, Vec<String>) {
    let args = super::super::remove::RemoveArgs { purge, yes: true };
    let silent = RunOutput { code: 255, stdout: String::new(), stderr: NO_ANSWER.into() };
    let (outcome, asked, _) =
        super::super::remove::tests::removed_answering(dirs, &[dirs.state.join("hooks.json")], root.join("supervisor").join("node"), &args, silent);
    (outcome, asked)
}

fn removed_answered(root: &Path, dirs: &RemoteDirs, purge: bool) -> (Result<(), Failure>, Vec<String>) {
    let args = super::super::remove::RemoveArgs { purge, yes: true };
    let (outcome, asked, _) =
        super::super::remove::tests::removed_with(dirs, &[dirs.state.join("hooks.json")], root.join("supervisor").join("node"), &args);
    (outcome, asked)
}

/// Tracker #6173: one unreachable box during a purge must not lose the only word of which box it is.
#[test]
fn a_box_that_does_not_answer_a_removal_is_tried_again_by_the_next_one() {
    use super::super::remove::tests::placed;
    let on_record = r#"{"dns_name": "old.example.org", "ssh": "old-box"}"#;
    for (record, purge) in [(None, false), (None, true), (Some(on_record), true)] {
        let root = tempfile::tempdir().unwrap();
        let dirs = RemoteDirs::unix(root.path());
        placed(&dirs, record, None);
        failed_first_deploy(&dirs, "new-box");
        let boxes = 1 + usize::from(record.is_some());
        for _ in 0..2 {
            let (outcome, asked) = removed_unanswered(root.path(), &dirs, purge);
            assert!(outcome.is_err() && asked.len() == boxes, "{record:?} purge {purge}: {outcome:?} {asked:?}");
        }
        let (outcome, asked) = removed_answered(root.path(), &dirs, purge);
        assert!(outcome.is_ok() && asked.len() == boxes, "{record:?} purge {purge}: {outcome:?} {asked:?}");
        assert!(asked.iter().any(|command| command.contains(" new-box ")), "{asked:?}");
        assert!(!setup_run::unfinished_box(&dirs).exists(), "clean: nothing is noted any more");
        if purge {
            assert!(removed_answered(root.path(), &dirs, purge).1.is_empty(), "and nothing is asked again");
        }
    }
}

/// A setup of another box, failed or finished, says nothing about the first one.
#[test]
fn a_later_setup_of_another_box_keeps_the_note_of_the_unfinished_one() {
    use super::super::remove::tests::placed;
    let root = tempfile::tempdir().unwrap();
    let dirs = RemoteDirs::unix(root.path());
    placed(&dirs, None, None);
    failed_first_deploy(&dirs, "first-box");
    failed_first_deploy(&dirs, "second-box");
    let second = r#"{"dns_name": "remote.example.org", "ssh": "second-box"}"#;
    setup_run::write_record(&dirs, &json::parse(second).unwrap()).unwrap();
    let (outcome, asked) = removed_answered(root.path(), &dirs, false);
    assert_eq!(outcome, Ok(()));
    assert_eq!(asked.len(), 2, "{asked:?}");
    for name in [" first-box ", " second-box "] {
        assert!(asked.iter().any(|command| command.contains(name)), "{name}: {asked:?}");
    }
}

/// A note that cannot be read may name a box: neither a setup nor a purge writes it off.
#[test]
fn a_note_that_cannot_be_used_is_kept_by_a_purge() {
    use super::super::remove::tests::placed;
    let root = tempfile::tempdir().unwrap();
    let dirs = RemoteDirs::unix(root.path());
    placed(&dirs, None, None);
    std::fs::write(setup_run::unfinished_box(&dirs), "{").unwrap();
    let (code, why) = removed_answered(root.path(), &dirs, true).0.unwrap_err();
    assert!(code == 1 && why.contains("box-unfinished.json"), "{why}");
    assert_eq!(std::fs::read_to_string(setup_run::unfinished_box(&dirs)).unwrap(), "{");
}

/// Setup and remove of one node never overlap: the later one waits, then reads the records again.
#[test]
fn setup_and_remove_wait_for_each_other() {
    use super::super::remove::tests::placed;
    for removing in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().to_path_buf();
        let dirs = RemoteDirs::unix(root.path());
        placed(&dirs, Some(r#"{"dns_name": "remote.example.org", "ssh": "old-box"}"#), None);
        let other = std::fs::File::create(dirs.state.join("hooks.lock")).unwrap();
        other.lock().unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let command = std::thread::spawn(move || {
            let dirs = RemoteDirs::unix(&folder);
            let asked = if removing { removed_answered(&folder, &dirs, false).1 } else { set_up_on(&folder, "remote.example.org").1 };
            let _ = sender.send(asked);
        });
        assert!(receiver.recv_timeout(Duration::from_secs(1)).is_err(), "removing {removing}: it went on beside the other command");
        std::fs::write(dirs.record(), r#"{"dns_name": "remote.example.org", "ssh": "the-box"}"#).unwrap();
        other.unlock().unwrap();
        let asked = receiver.recv_timeout(Duration::from_secs(60)).expect("it goes on afterwards");
        assert!(asked.len() == 1 && asked[0].contains(" the-box "), "removing {removing}: {asked:?}");
        command.join().unwrap();
    }
}

/// A box that setup could use, if its relay did not run under its former service (tracker #7184).
struct NotMoved(Vec<String>);

impl Ssh for NotMoved {
    fn run(&mut self, argv: &[String], _input: Option<&[u8]>, _timeout: Duration) -> RunOutput {
        self.0.push(argv.join(" "));
        if self.0.len() > 1 {
            return super::super::remove::tests::refused();
        }
        RunOutput { code: 0, stdout: "arch=x86_64\nroot=yes\npackages=apt\nhost_key=ssh-ed25519 AAAA\n".into(), stderr: String::new() }
    }
}

#[test]
fn a_setup_changes_nothing_on_a_box_that_was_not_moved() {
    let root = tempfile::tempdir().unwrap();
    let dirs = RemoteDirs::unix(root.path());
    std::fs::create_dir_all(&dirs.state).unwrap();
    // No CA can be made here: a setup that goes on ends there, before it touches this machine.
    std::fs::write(ca::ca_certificate(&dirs).parent().unwrap(), "x").unwrap();
    let install = root.path().join("install");
    std::fs::create_dir_all(&install).unwrap();
    std::fs::write(install.join(control_plane::program_name(cfg!(windows))), "x").unwrap();
    let mut ssh = NotMoved(Vec::new());
    let args = SetupArgs { dns_name: "remote.example.org".into(), yes: true, ..Default::default() };
    let outcome = set_up_here(&args, &dirs, &[], &install, Some("01234567-89ab-cdef-0123-456789abcdef".into()), &mut ssh);
    let (code, why) = outcome.unwrap_err();
    assert!(code == 1 && why.contains("former service, formername-relay.service. Ask whoever runs the relay box"), "{why}");
    assert_eq!(ssh.0.len(), 2, "{:?}", ssh.0);
    assert!(!dirs.record().exists() && !dirs.server.join("config.yaml").exists());
}

/// The files are copied, then the box's script looks again and refuses.
#[test]
#[ignore = "bug #7184: a late refusal leaves the box noted as half set up"]
fn a_setup_that_is_refused_late_leaves_the_note_as_it_was() {
    use super::super::remove::tests::{held, placed};
    for noted in [None, Some("other-box"), Some("the-box")] {
        let root = tempfile::tempdir().unwrap();
        let dirs = RemoteDirs::unix(root.path());
        placed(&dirs, None, None);
        if let Some(noted) = noted {
            failed_first_deploy(&dirs, noted);
        }
        let before = held(&dirs);
        let mut ssh = NotMoved(Vec::new());
        let why = first_deploy(&dirs, "the-box", &mut ssh).unwrap_err();
        assert!(why.contains("former service, formername-relay.service") && ssh.0.len() == 2, "{noted:?}: {why}");
        assert_eq!(held(&dirs), before, "{noted:?}");
    }
}
