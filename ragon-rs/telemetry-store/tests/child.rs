#![cfg(target_os = "linux")]

#[path = "support/process.rs"]
mod process;

use process::{Fifo, Pid, Process, WAIT, WATCHDOG_MAX, until};
use std::fs::{self, OpenOptions};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use ragon_telemetry_store::{Child, State};

/// A peer at the documented command-line boundary, with stdin and stdout connected to the
/// actual owner-side Child. Its FIFO controls when it can announce readiness.
struct Peer {
    _home: tempfile::TempDir,
    executable: PathBuf,
    dir: PathBuf,
}

impl Peer {
    fn new() -> Self {
        let home = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let executable = home.path().join("peer");
        let dir = home.path().join("store");
        fs::create_dir(&dir).unwrap();
        Fifo::new(dir.join("ready"));
        fs::write(
            &executable,
            b"#!/bin/sh\nset -eu\n[ \"$#\" = 3 ] && [ \"$1\" = telemetry-store ] && [ \"$2\" = --dir ] || exit 91\nprintf '%s\\n' \"$$\" > \"$3/pid\"\nread -r _ < \"$3/ready\"\nprintf 'ready\\n'\nwhile read -r _; do :; done\nprintf 'drained\\n' > \"$3/stopped\"\n",
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            _home: home,
            executable,
            dir,
        }
    }

    fn spawn(&self) -> Child {
        Child::spawn(&self.executable, &self.dir).expect("spawn the telemetry-store peer")
    }

    fn release_ready(&self) {
        use std::io::Write;
        Fifo(self.dir.join("ready"))
            .entered("peer to reach the readiness gate")
            .write_all(b"ready\n")
            .unwrap();
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        // The script writes its PID before it can enter any hold. Recover it even if a test panics.
        let path = self.dir.join("pid");
        if let Some(pid) = fs::read_to_string(path)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
            && fs::read_link(format!("/proc/{pid}/cwd")).is_ok()
            && let Ok(args) = fs::read(format!("/proc/{pid}/cmdline"))
            && args
                .split(|&byte| byte == 0)
                .any(|arg| arg == self.executable.as_os_str().as_encoded_bytes())
            && let Some(handle) = Pid::open(pid)
        {
            let _ = handle.signal(libc::SIGKILL);
        }
    }
}

fn ended(child: &mut Child, limit: Duration) -> std::process::ExitStatus {
    until(
        limit,
        "owner to report and reap the ended child",
        || match child.poll() {
            State::Ended(status) => Some(status),
            _ => None,
        },
    )
}

/// A stuck call in Child itself must not hang the test runner or strand its peer.
fn isolated(name: &str, check: fn()) {
    const CASE: &str = "RAGON_TEST_CHILD_CASE";
    if std::env::var(CASE).as_deref() == Ok(name) {
        check();
        return;
    }
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .current_dir(root.path())
        .env(CASE, name)
        .args(["--exact", name, "--nocapture"]);
    let mut test = Process::spawn(&mut command, root.path(), "child-test");
    let status = test.finish(Duration::from_secs(14));
    assert!(
        status.success(),
        "isolated Child contract failed: {}
{}",
        fs::read_to_string(&test.stdout).unwrap(),
        test.errors(),
    );
}

#[test]
fn starting_child_can_be_cancelled_without_waiting_for_ready() {
    isolated(
        stringify!(starting_child_can_be_cancelled_without_waiting_for_ready),
        check_starting_child_can_be_cancelled_without_waiting_for_ready,
    );
}

fn check_starting_child_can_be_cancelled_without_waiting_for_ready() {
    let peer = Peer::new();
    let mut child = peer.spawn();
    let _hold = Fifo(peer.dir.join("ready")).entered("peer to reach the readiness gate");
    assert!(
        matches!(child.poll(), State::Starting),
        "unready peer must report Starting"
    );
    let start = Instant::now();
    child.stop(Duration::from_secs(2));
    assert!(
        start.elapsed() < WATCHDOG_MAX,
        "stop blocked the owner watchdog"
    );
    assert!(
        !ended(&mut child, WATCHDOG_MAX).success(),
        "starting child was not cancelled"
    );
}

#[test]
fn ready_child_stop_drops_its_leash_and_reaps_it() {
    isolated(
        stringify!(ready_child_stop_drops_its_leash_and_reaps_it),
        check_ready_child_stop_drops_its_leash_and_reaps_it,
    );
}

fn check_ready_child_stop_drops_its_leash_and_reaps_it() {
    let peer = Peer::new();
    let mut child = peer.spawn();
    peer.release_ready();
    until(WAIT, "ready line to be consumed by the owner", || {
        matches!(child.poll(), State::Ready).then_some(())
    });
    let start = Instant::now();
    child.stop(Duration::from_secs(2));
    assert!(
        start.elapsed() < WATCHDOG_MAX,
        "stop blocked the owner watchdog"
    );
    assert!(ended(&mut child, Duration::from_secs(2)).success());
    assert_eq!(
        fs::read_to_string(peer.dir.join("stopped")).as_deref().ok(),
        Some("drained\n")
    );
}

#[test]
fn ready_child_that_cannot_drain_is_killed_after_two_seconds() {
    isolated(
        stringify!(ready_child_that_cannot_drain_is_killed_after_two_seconds),
        check_ready_child_that_cannot_drain_is_killed_after_two_seconds,
    );
}

fn check_ready_child_that_cannot_drain_is_killed_after_two_seconds() {
    let peer = Peer::new();
    let hold = Fifo::new(peer.dir.join("drain"));
    let _hold_open = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&hold.0)
        .unwrap();
    let mut script = OpenOptions::new()
        .append(true)
        .open(&peer.executable)
        .unwrap();
    use std::io::Write;
    script.write_all(b"read -r _ < \"$3/drain\"\n").unwrap();
    drop(script);
    let mut child = peer.spawn();
    peer.release_ready();
    until(WAIT, "ready line to be consumed by the owner", || {
        matches!(child.poll(), State::Ready).then_some(())
    });
    let start = Instant::now();
    child.stop(Duration::from_secs(2));
    assert!(
        start.elapsed() < WATCHDOG_MAX,
        "stop waited synchronously for the hung peer"
    );
    assert!(
        matches!(child.poll(), State::Stopping),
        "unresponsive child did not enter Stopping"
    );
    let status = ended(&mut child, Duration::from_millis(2750));
    assert!(
        start.elapsed() >= Duration::from_secs(2),
        "owner killed the peer before grace elapsed"
    );
    assert!(
        !status.success(),
        "unresponsive peer must be ended forcibly"
    );
}
