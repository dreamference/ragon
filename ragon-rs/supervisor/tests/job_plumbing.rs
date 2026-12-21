//! Gaps in the 0.9.11 job plumbing: the jobs folder override, the `job-list` projection, signalling
//! a job's processes, the runner wake-up and the new `server job` flags.
#![cfg(unix)]

use std::collections::BTreeSet;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ragon_supervisor::footprint::{Footprint, SIGKILL, signal_job};
use ragon_supervisor::job_cli;
use ragon_supervisor::job_exec::Sandbox;
use ragon_supervisor::job_runner::{InProcessSpawner, Runner};
use ragon_supervisor::job_socket::Wake;
use ragon_supervisor::jobs::Store;
use ragon_supervisor::json::{self, Value};

const SUPERVISOR: &str = env!("CARGO_BIN_EXE_ragon-supervisor");
const JOB: &str = "20261201-0000-001";

fn temp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rsj-plumb-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A jobs folder holding one record for [`JOB`].
fn jobs_with_record(dir: &std::path::Path) {
    let record = json::parse(&format!(r#"{{"id": "{JOB}", "status": "done"}}"#)).unwrap();
    Store::new(dir).write(&record).unwrap();
}

/// `ragon-supervisor server job <args>` with the given environment; returns (exit code, stdout, stderr).
fn job(args: &[&str], env: &[(&str, &std::path::Path)], clear: &[&str]) -> (i32, String, String) {
    let mut cmd = Command::new(SUPERVISOR);
    cmd.args(["server", "job"]).args(args);
    for k in clear {
        cmd.env_remove(k);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into(), String::from_utf8_lossy(&out.stderr).into())
}

/// The environment goes to a subprocess: the harness's own threads never see it change.
#[test]
fn jobs_dir_env_overrides_and_empty_is_ignored() {
    let root = temp("env");
    let (over, codex) = (root.join("over"), root.join("codex"));
    jobs_with_record(&over);
    jobs_with_record(&codex.join("jobs"));
    let empty = std::path::Path::new("");
    // RAGON_JOBS_DIR names the folder (it wins over CODEX_HOME, which has the record too).
    let (code, out, _) = job(&["status", JOB], &[("RAGON_JOBS_DIR", &over), ("CODEX_HOME", &root.join("none"))], &[]);
    assert_eq!((code, out.contains(JOB)), (0, true));
    // An empty override is ignored: the folder is the CODEX_HOME one (the Mac node's is fixed).
    if !cfg!(target_os = "macos") {
        let (code, out, _) = job(&["status", JOB], &[("RAGON_JOBS_DIR", empty), ("CODEX_HOME", &codex)], &[]);
        assert_eq!((code, out.contains(JOB)), (0, true), "empty override falls through to CODEX_HOME/jobs");
        let (code, _, err) = job(&["status", JOB], &[("RAGON_JOBS_DIR", empty), ("CODEX_HOME", &root.join("none"))], &[]);
        assert_eq!(code, 1, "{err}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn list_entry_projects_the_listed_keys_and_prune_after() {
    let record = json::parse(
        r#"{"id": "20261201-0000-001", "status": "done", "command": "make", "finished": "2026-11-25T10:00:00Z",
            "exit_code": 0, "secret_token": "hidden"}"#,
    )
    .unwrap();
    let entry = job_cli::list_entry(&record);
    assert_eq!(entry.get("id").and_then(Value::as_str), Some("20261201-0000-001"));
    assert_eq!(entry.get("status").and_then(Value::as_str), Some("done"));
    assert!(entry.get("secret_token").is_none(), "only the listed keys are shown");
    assert!(entry.get("branch").is_some_and(Value::is_null), "a missing key is null, not absent");
    assert_eq!(entry.get("prune_after").and_then(Value::as_str), Some("2026-12-09T10:00:00Z"));
    // A running job has no prune time.
    let running = json::parse(r#"{"id": "x", "status": "running"}"#).unwrap();
    assert!(job_cli::list_entry(&running).get("prune_after").is_some_and(Value::is_null));
}

#[test]
fn signal_job_kills_the_group_and_the_listed_pids() {
    // A child leading its own group dies by the group signal.
    let mut grouped = Command::new("sleep").arg("60").process_group(0).stderr(Stdio::null()).spawn().unwrap();
    let pgid = grouped.id() as i32;
    signal_job(pgid, &BTreeSet::new(), SIGKILL);
    assert_eq!(grouped.wait().unwrap().signal(), Some(SIGKILL));
    // A child that left the group is still caught through the pid list.
    let mut loose = Command::new("sleep").arg("60").process_group(0).stderr(Stdio::null()).spawn().unwrap();
    let pid = loose.id() as i32;
    signal_job(0, &[pid].into_iter().collect(), SIGKILL);
    assert_eq!(loose.wait().unwrap().signal(), Some(SIGKILL));
}

#[test]
fn footprint_total_sums_the_job_pids() {
    struct Fake;
    impl Footprint for Fake {
        fn pids(&self, pgid: i32, leader: i32) -> BTreeSet<i32> {
            [pgid, leader, 7].into_iter().collect()
        }
        fn bytes(&self, pid: i32) -> u64 {
            pid as u64 * 100
        }
    }
    // pids {3, 5, 7} (a pgid equal to the leader counts once)
    assert_eq!(Fake.total(3, 5), 1500);
    assert_eq!(Fake.total(5, 5), 1200);
}

#[test]
fn wake_is_remembered_consumed_and_times_out() {
    let wake = Wake::default();
    wake.notify();
    let t = Instant::now();
    wake.wait_timeout(Duration::from_secs(5));
    assert!(t.elapsed() < Duration::from_secs(2), "a pending notify returns at once");
    let t = Instant::now();
    wake.wait_timeout(Duration::from_millis(150));
    assert!(t.elapsed() >= Duration::from_millis(100), "the notify was consumed");
    let wake = Arc::new(Wake::default());
    let other = Arc::clone(&wake);
    let h = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        other.notify();
    });
    let t = Instant::now();
    wake.wait_timeout(Duration::from_secs(10));
    assert!(t.elapsed() < Duration::from_secs(5), "a notify from another thread wakes the wait");
    h.join().unwrap();
}

/// Only the stop behaviour: the loop runs until `stop` is set (no notify) and then returns promptly.
/// The wake itself is covered by `wake_is_remembered_consumed_and_times_out`; the loop re-checks
/// `stop` on a short poll, so this test does not claim to tell wake handling from polling.
#[test]
fn run_with_wake_runs_until_stop_is_set() {
    let root = std::env::temp_dir().join(format!("rsj-wake-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let store = Store::new(&root);
    let spawner = InProcessSpawner { store: store.clone(), sandbox: Sandbox::None };
    let mut runner = Runner::new(store, spawner, Vec::new(), Sandbox::None);
    let stop = Arc::new(AtomicBool::new(false));
    let wake = Arc::new(Wake::default());
    let s = Arc::clone(&stop);
    let h = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        s.store(true, Ordering::SeqCst);
    });
    let t = Instant::now();
    runner.run_with_wake(&stop, &wake);
    assert!(t.elapsed() >= Duration::from_millis(150), "the runner keeps running until stop is set");
    assert!(t.elapsed() < Duration::from_secs(5), "the runner honours stop without a notify");
    h.join().unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn new_job_flags_report_their_own_errors() {
    let root = temp("flags");
    jobs_with_record(&root);
    let dir = root.to_str().unwrap();
    let run = |extra: &[&str]| {
        let mut args = vec!["exec", "--jobs-dir", dir];
        args.extend_from_slice(extra);
        job(&args, &[], &[])
    };
    // A valid id, so a pass could only come from the flag's own diagnostic.
    let (code, _, err) = run(&["--job-uid", "root", JOB]);
    assert!(code == 2 && err.contains("--job-uid needs a number"), "{code} {err}");
    let (code, _, err) = run(&[JOB, "--socket"]);
    assert!(code == 2 && err.contains("--socket needs a value"), "{code} {err}");
    let (code, _, err) = run(&[JOB, "--xcode-select"]);
    assert!(code == 2 && err.contains("--xcode-select needs a value"), "{code} {err}");
    let (code, _, err) = run(&["--sandbox", "chroot", JOB]);
    assert!(code == 2 && err.contains("unknown sandbox \"chroot\" (none, unelevated or seatbelt)"), "{code} {err}");
    let _ = std::fs::remove_dir_all(&root);
}
