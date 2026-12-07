//! §6.4 with real processes: the environment of the spawned app-server, and the limits of the
//! `systemd-run --user --scope` a run starts in (`RuntimeMaxSec` and `MemoryMax`).
//!
//! The app-server is a small scripted Python process that speaks just enough of the protocol. The
//! scope tests need a user systemd manager with the memory controller delegated; where there is
//! none (a container, macOS) they print why and pass without checking, never allocating anything
//! outside a cap. The memory test allocates 300 MiB against a 64 MiB cap and swap 0, never more.

#![cfg(target_os = "linux")]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ragon_automations::{
    AutomationCreate, AutomationFile, AutomationKind, AutomationStatus, AutomationStore, RunMode,
    RunState, Sidecar,
};
use ragon_automations_runner::appserver::{ChildTransport, Client, Recv, Transport};
use ragon_automations_runner::env::run_env;
use ragon_automations_runner::limits::{Limits, scope_unit};
use ragon_automations_runner::run::{Host, RunInput, run};

const SERVER: &str = r#"
import json, os, sys, time
mode = os.environ.get("FAKE_MODE", "hang")
def out(m):
    sys.stdout.write(json.dumps(m) + "\n"); sys.stdout.flush()
if mode == "env":
    out({"method": "env", "params": {k: os.environ.get(k) for k in ("CODEX_HOME", "DREAMFERENCE_VLLM_HOST", "RAGON_AUTOMATION_ID", "DREAMFERENCE_RAGON_AIRGAPPED")}})
    time.sleep(2)
    sys.exit(0)
for line in sys.stdin:
    msg = json.loads(line)
    method, rid = msg.get("method"), msg.get("id")
    if rid is None:
        continue
    if method == "initialize":
        out({"id": rid, "result": {"userAgent": "scripted"}})
    elif method == "configRequirements/read":
        out({"id": rid, "result": {"requirements": None}})
    elif method == "config/read":
        out({"id": rid, "result": {"config": {"sandbox_mode": "workspace-write"}, "origins": {}}})
    elif method == "thread/start":
        out({"id": rid, "result": {"thread": {"id": "thr1"}, "approvalPolicy": "never",
             "sandbox": {"type": "workspaceWrite", "networkAccess": False, "writableRoots": []}}})
    elif method == "turn/start":
        out({"id": rid, "result": {"turn": {"id": "turn1", "status": "inProgress"}}})
        if mode == "alloc":
            blob = bytearray(b"x") * (300 * 1024 * 1024)
            assert len(blob) > 0
            out({"method": "item/completed", "params": {"threadId": "thr1", "item": {"type": "agentMessage", "text": "NO_FINDINGS"}}})
            out({"method": "turn/completed", "params": {"threadId": "thr1", "turn": {"id": "turn1", "status": "completed"}}})
        else:
            time.sleep(600)
"#;

struct FakeHost;

impl Host for FakeHost {
    fn airgapped_on(&self, _cwd: &Path) -> bool {
        false
    }
    fn now_ms(&self) -> i64 {
        1_800_000_000_000
    }
}

fn python() -> Option<PathBuf> {
    ["/usr/bin/python3", "/usr/local/bin/python3"].iter().map(PathBuf::from).find(|p| p.is_file())
}

fn scope_works() -> bool {
    let ok = Command::new("systemd-run")
        .args(["--user", "--scope", "--quiet", "--collect", "-p", "MemoryMax=64M", "-p", "MemorySwapMax=0", "true"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("skipped: no user systemd scope with a memory cap here");
    }
    ok
}

fn unit(name: &str) -> String {
    scope_unit(&format!("test-{}-{name}", std::process::id()))
}

fn stop(unit: &str) {
    let _ = Command::new("systemctl")
        .args(["--user", "stop", &format!("{unit}.scope")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn scope_active(unit: &str) -> bool {
    Command::new("systemctl")
        .args(["--user", "is-active", "--quiet", &format!("{unit}.scope")])
        .status()
        .is_ok_and(|s| s.success())
}

struct Rig {
    dir: tempfile::TempDir,
    script: PathBuf,
}

fn rig() -> Option<Rig> {
    python()?;
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("server.py");
    std::fs::write(&script, SERVER).unwrap();
    std::fs::create_dir_all(dir.path().join("project")).unwrap();
    Some(Rig { dir, script })
}

fn server_argv(rig: &Rig) -> Vec<OsString> {
    vec![python().unwrap().into_os_string(), rig.script.clone().into_os_string()]
}

fn automation(store: &AutomationStore, project: &Path) -> ragon_automations::LoadedAutomation {
    let file = AutomationFile::new(
        AutomationCreate {
            id: Some("scoped".to_owned()),
            kind: AutomationKind::Cron,
            name: "Scoped".to_owned(),
            prompt: "p".to_owned(),
            status: AutomationStatus::Active,
            rrule: "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0".to_owned(),
            cwds: vec![project.to_string_lossy().into_owned()],
            model: None,
            reasoning_effort: None,
            target_thread_id: None,
            destination: None,
            extra: Default::default(),
        },
        1_700_000_000_000,
    )
    .unwrap();
    let sidecar = Sidecar { run_in: Some(RunMode::Local), ..Sidecar::default() };
    store.create(&file, Some(&sidecar)).unwrap()
}

/// Runs the scripted server for a whole run inside a real scope with `limits`.
fn run_in_scope(rig: &Rig, limits: &Limits, mode: &str, deadline: Option<Duration>, unit: &str) -> (ragon_automations::RunRecord, Duration) {
    let home = rig.dir.path().join("home");
    let project = rig.dir.path().join("project");
    let store = AutomationStore::new(&home);
    let auto = automation(&store, &project);
    let input = RunInput {
        store: &store,
        automation: &auto,
        run_id: "run-1".to_owned(),
        scheduled_at_ms: 1_799_999_000_000,
        project: project.clone(),
        machine: None,
        limits: limits.clone(),
        deadline_override: deadline,
    };
    let argv = limits.wrap(unit, &server_argv(rig));
    let mut env = run_env(&home, "scoped", Some("model-host.invalid"), false);
    env.push(("FAKE_MODE".to_owned(), mode.to_owned()));
    let started = Instant::now();
    let record = run(&input, &FakeHost, |cwd, _| {
        ChildTransport::spawn(&argv, &env, cwd).map(Client::new).map_err(|e| e.to_string())
    });
    let took = started.elapsed();
    stop(unit);
    (record, took)
}

#[test]
fn codex_home_and_the_model_host_reach_the_spawned_app_server() {
    let Some(rig) = rig() else { return eprintln!("skipped: no python3") };
    let home = rig.dir.path().join("home");
    let mut env = run_env(&home, "scoped", Some("model-host.invalid"), true);
    env.push(("FAKE_MODE".to_owned(), "env".to_owned()));
    // Plain spawn, and through a real scope when there is one: both give the child the variables.
    let mut variants: Vec<(Vec<OsString>, Option<String>)> = vec![(server_argv(&rig), None)];
    if scope_works() {
        let u = unit("env");
        variants.push((Limits::new(None, None).wrap(&u, &server_argv(&rig)), Some(u)));
    }
    for (argv, scope) in variants {
        let mut child = ChildTransport::spawn(&argv, &env, &rig.dir.path().join("project")).unwrap();
        let Recv::Msg(m) = child.recv(Duration::from_secs(20)) else { panic!("the server said nothing") };
        let p = &m["params"];
        assert_eq!(p["CODEX_HOME"], home.to_string_lossy().as_ref(), "{scope:?}");
        assert_eq!(p["DREAMFERENCE_VLLM_HOST"], "model-host.invalid", "{scope:?}");
        assert_eq!(p["RAGON_AUTOMATION_ID"], "scoped");
        assert_eq!(p["DREAMFERENCE_RAGON_AIRGAPPED"], "on");
        child.kill();
        if let Some(u) = scope {
            stop(&u);
        }
    }
}

#[test]
fn the_run_scope_carries_the_cap_and_the_runtime_limit() {
    // The unscaled prefix is what a real run uses: runtime = max_minutes * 60 + the 120 s grace.
    let prefix = Limits::new(Some(1), Some("64M")).scope_prefix("u");
    for prop in ["MemoryMax=64M", "MemorySwapMax=0", "RuntimeMaxSec=180"] {
        assert!(prefix.windows(2).any(|w| w[0] == "-p" && w[1] == prop), "{prop} in {prefix:?}");
    }
}

#[test]
fn runtime_max_sec_stops_a_hanging_process_in_a_real_scope() {
    if !scope_works() {
        return;
    }
    // systemd enforces the property: the prefix a run uses, with the runtime cut to 3 s so the
    // test does not wait three minutes.
    let u = unit("runtime");
    let mut argv = Limits::new(Some(1), None).scope_prefix(&u);
    for arg in &mut argv {
        if arg.starts_with("RuntimeMaxSec=") {
            *arg = "RuntimeMaxSec=3".to_owned();
        }
    }
    let started = Instant::now();
    let status = Command::new(&argv[0])
        .args(&argv[1..])
        .args(["sleep", "120"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    let took = started.elapsed();
    assert!(!status.success(), "the hanging process was not stopped");
    assert!(took >= Duration::from_secs(2) && took < Duration::from_secs(60), "{took:?}");
    assert!(!scope_active(&u));
}

#[test]
fn a_hanging_run_in_a_real_scope_ends_timed_out_at_the_cap_and_leaves_no_scope() {
    let Some(rig) = rig() else { return eprintln!("skipped: no python3") };
    if !scope_works() {
        return;
    }
    let u = unit("hang");
    let (rec, took) = run_in_scope(&rig, &Limits::new(Some(1), None), "hang", Some(Duration::from_secs(3)), &u);
    assert_eq!(rec.state, RunState::TimedOut, "{rec:?}");
    assert_eq!(rec.error.as_deref(), Some("time limit reached"));
    assert!(took >= Duration::from_secs(3) && took < Duration::from_secs(60), "{took:?}");
    assert!(!scope_active(&u), "the scope outlived the run");
    assert_eq!(rig_store(&rig).load_run("scoped", "run-1").unwrap(), rec);
}

fn rig_store(rig: &Rig) -> AutomationStore {
    AutomationStore::new(&rig.dir.path().join("home"))
}

#[test]
fn memory_max_kills_an_over_allocating_app_server_and_the_run_fails_cleanly() {
    let Some(rig) = rig() else { return eprintln!("skipped: no python3") };
    if !scope_works() {
        return;
    }
    // Control: the same server allocating 300 MiB under a 1 GiB cap completes.
    let u = unit("mem-ok");
    let (ok, _) = run_in_scope(&rig, &Limits::new(None, Some("1G")), "alloc", None, &u);
    assert_eq!(ok.state, RunState::Done, "{ok:?}");
    std::fs::remove_dir_all(rig.dir.path().join("home")).unwrap();

    // 300 MiB against a 64 MiB cap with no swap: the kernel kills the server, the run fails.
    let u = unit("mem-cap");
    let (rec, took) = run_in_scope(&rig, &Limits::new(None, Some("64M")), "alloc", None, &u);
    assert_eq!(rec.state, RunState::Failed, "{rec:?}");
    assert_eq!(rec.error.as_deref(), Some("app-server exited"));
    assert!(rec.ended_at_ms.is_some() && rec.findings);
    assert!(took < Duration::from_secs(60), "{took:?}");
    assert!(!scope_active(&u));
    assert_eq!(rig_store(&rig).load_run("scoped", "run-1").unwrap(), rec);
}
