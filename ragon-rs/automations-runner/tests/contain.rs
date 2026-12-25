//! The limits a run has where systemd does not hold them, on real processes (src/contain.rs). The
//! code is the Mac's; Linux measures and kills the same way, so the tests run on both.
#![cfg(unix)]

use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, Instant};

use ragon_automations_runner::appserver::{ChildTransport, Recv, Transport};
use ragon_automations_runner::contain::Caps;
use ragon_automations_runner::limits::Limits;
use ragon_supervisor::footprint::{Footprint, SystemFootprint};
use tempfile::TempDir;

const ROOMY: Caps = Caps { memory_bytes: 8 << 30, processes: 4096, lifetime: Duration::from_secs(600) };

fn start(script: &str, folder: &Path, caps: Caps) -> ChildTransport {
    let argv: Vec<OsString> = ["/bin/sh", "-c", script].map(OsString::from).into();
    ChildTransport::spawn_contained(&argv, &[], folder, caps).unwrap()
}

fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn pid_in(file: &Path) -> i32 {
    until("the script wrote its pid", || std::fs::read_to_string(file).is_ok_and(|text| text.ends_with('\n')));
    std::fs::read_to_string(file).unwrap().trim().parse().unwrap()
}

/// Gone, or dead and not reaped by whoever its parent is now.
fn dead(pid: i32) -> bool {
    let state = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
    let state = String::from_utf8(state.stdout).unwrap();
    state.trim().is_empty() || state.trim().starts_with('Z')
}

fn closed_by(transport: &mut ChildTransport) -> Option<String> {
    assert!(matches!(transport.recv(Duration::from_secs(20)), Recv::Closed), "the limit did not end the run");
    transport.ended_by()
}

#[test]
fn a_run_over_its_memory_is_killed_with_what_it_started() {
    let folder = TempDir::new().unwrap();
    // A child of the app-server holds the memory, not the app-server itself.
    let script = "python3 -c 'import time; held = bytearray(200 << 20); time.sleep(60)' & echo $! > child; wait";
    let mut run = start(script, folder.path(), Caps { memory_bytes: 64 << 20, ..ROOMY });
    assert_eq!(closed_by(&mut run).as_deref(), Some("memory limit reached (64 MiB)"));
    let child = pid_in(&folder.path().join("child"));
    until("the child is dead", || dead(child));
}

#[test]
fn a_run_with_too_many_processes_and_one_past_its_lifetime_are_killed() {
    let folder = TempDir::new().unwrap();
    let mut many = start("for i in 1 2 3 4 5 6 7 8; do sleep 60 & done; wait", folder.path(), Caps { processes: 4, ..ROOMY });
    assert_eq!(closed_by(&mut many).as_deref(), Some("process limit reached (4)"));
    let mut long = start("sleep 60", folder.path(), Caps { lifetime: Duration::from_secs(1), ..ROOMY });
    assert_eq!(closed_by(&mut long).as_deref(), Some("time limit reached"));
}

/// The scope of a Linux run stops what the model left behind; so does the end of the watch, also for
/// a process that has left the group and whose parent has ended.
#[test]
fn what_a_run_left_behind_ends_with_it() {
    let folder = TempDir::new().unwrap();
    let script = r#"python3 -c '
import os, time
if os.fork() == 0:
    os.setsid()
    open("detached", "w").write(f"{os.getpid()}\n")
    time.sleep(60)
time.sleep(3)
' & wait; echo $$ > orphaned; sleep 60"#;
    let run = start(script, folder.path(), ROOMY);
    let detached = pid_in(&folder.path().join("detached"));
    let leader = pid_in(&folder.path().join("orphaned"));
    assert!(!SystemFootprint.pids(leader, leader).contains(&detached), "the process is still the run's by group or parentage");
    assert!(!dead(detached));
    drop(run);
    until("the detached process is dead", || dead(detached));
}

#[test]
fn a_run_inside_its_limits_is_left_alone() {
    let folder = TempDir::new().unwrap();
    let mut run = start("sleep 3; echo '{\"id\":1}'; sleep 60", folder.path(), ROOMY);
    assert!(matches!(run.recv(Duration::from_secs(20)), Recv::Msg(_)));
    assert_eq!(run.ended_by(), None);
}

#[test]
fn the_caps_are_the_values_of_the_linux_scope() {
    let limits = Limits::new(Some(5), Some("512M"));
    let caps = limits.caps();
    assert_eq!((caps.memory_bytes, caps.processes), (512 << 20, 4096));
    let scope = limits.scope_prefix("unit").join(" ");
    assert!(scope.contains("MemoryMax=512M") && scope.contains("TasksMax=4096"));
    assert!(scope.contains(&format!("RuntimeMaxSec={}", caps.lifetime.as_secs())));
    assert_eq!(Limits::new(None, None).memory_bytes(), 8 << 30);
    assert_eq!(Limits::new(None, Some("1000")).memory_bytes(), 1000);
}
