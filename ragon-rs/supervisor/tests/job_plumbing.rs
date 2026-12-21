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

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// The only test of this binary that touches the environment.
#[test]
fn jobs_dir_env_overrides_and_empty_is_ignored() {
    // SAFETY: no other test in this binary reads or writes these variables.
    unsafe {
        std::env::set_var(job_cli::JOBS_DIR_ENV, "/srv/ragon-jobs-test");
        assert_eq!(job_cli::default_jobs_dir(), std::path::PathBuf::from("/srv/ragon-jobs-test"));
        std::env::set_var(job_cli::JOBS_DIR_ENV, "");
        std::env::set_var("CODEX_HOME", "/srv/codex-home-test");
    }
    let dir = job_cli::default_jobs_dir();
    if cfg!(target_os = "macos") {
        assert_eq!(dir, std::path::PathBuf::from(job_cli::MAC_JOBS_DIR));
    } else {
        assert_eq!(dir, std::path::PathBuf::from("/srv/codex-home-test/jobs"), "an empty override falls through");
    }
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
    // pid and group 0 and 1 are never signalled (kill(-1) or kill(1) would hit everything).
    signal_job(1, &[0, 1].into_iter().collect(), SIGKILL);
    signal_job(0, &BTreeSet::new(), SIGKILL);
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

#[test]
fn run_with_wake_stops_when_asked_and_shuts_down() {
    let root = std::env::temp_dir().join(format!("rsj-wake-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let store = Store::new(&root);
    let spawner = InProcessSpawner { store: store.clone(), sandbox: Sandbox::None };
    let mut runner = Runner::new(store, spawner, Vec::new(), Sandbox::None);
    let stop = Arc::new(AtomicBool::new(false));
    let wake = Arc::new(Wake::default());
    let (s, w) = (Arc::clone(&stop), Arc::clone(&wake));
    let h = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        s.store(true, Ordering::SeqCst);
        w.notify();
    });
    let t = Instant::now();
    runner.run_with_wake(&stop, &wake);
    assert!(t.elapsed() < Duration::from_secs(10), "the runner honours stop");
    h.join().unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn new_job_flags_reject_bad_values() {
    let dir = "/nonexistent-ragon-jobs";
    // A flag without its value, a non-numeric uid and an unknown sandbox are usage errors.
    assert_eq!(job_cli::run(&args(&["status", "--jobs-dir", dir, "--job-uid"])), 2);
    assert_eq!(job_cli::run(&args(&["status", "--jobs-dir", dir, "--job-uid", "root", "id"])), 2);
    assert_eq!(job_cli::run(&args(&["status", "--jobs-dir", dir, "--socket"])), 2);
    assert_eq!(job_cli::run(&args(&["status", "--jobs-dir", dir, "--xcode-select"])), 2);
    assert_eq!(job_cli::run(&args(&["status", "--jobs-dir", dir, "--sandbox", "chroot", "id"])), 2);
    assert_eq!(job_cli::run(&args(&["status", "--help"])), 2);
}
