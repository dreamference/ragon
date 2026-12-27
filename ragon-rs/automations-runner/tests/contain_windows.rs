//! The limits of a run on Windows, on real processes (src/contain_windows.rs). The Mac's are in
//! tests/contain.rs.
#![cfg(windows)]

use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, Instant};

use ragon_automations_runner::appserver::{ChildTransport, Recv, Transport};
use ragon_automations_runner::contain::Caps;
use tempfile::TempDir;

const ROOMY: Caps = Caps { memory_bytes: 8 << 30, processes: 4096, lifetime: Duration::from_secs(600) };

fn start(script: &str, folder: &Path, caps: Caps) -> ChildTransport {
    std::fs::write(folder.join("run.py"), script).unwrap();
    let argv: Vec<OsString> = ["python", "run.py"].map(OsString::from).into();
    ChildTransport::spawn_contained(&argv, &[], folder, caps).unwrap()
}

fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn written(file: &Path) -> String {
    until("the script wrote its line", || std::fs::read_to_string(file).is_ok_and(|text| text.ends_with('\n')));
    std::fs::read_to_string(file).unwrap().trim().to_owned()
}

// Liveness from the process itself: `tasklist` prints "Access denied" and no row for a plain
// user's token over ssh (`runas /trustlevel:0x20000`), which read as "gone" (#2735).
#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
    fn WaitForSingleObject(handle: *mut core::ffi::c_void, millis: u32) -> u32;
    fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
}

fn alive(pid: &str) -> bool {
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const ERROR_ACCESS_DENIED: i32 = 5;
    let pid: u32 = pid.trim().parse().unwrap();
    // SAFETY: plain Win32 calls on a handle this function opens and closes itself.
    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            // Refused is not gone: only "no such process" (invalid parameter) means it ended.
            return std::io::Error::last_os_error().raw_os_error() == Some(ERROR_ACCESS_DENIED);
        }
        let running = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
        CloseHandle(handle);
        running
    }
}

fn closed_by(transport: &mut ChildTransport) -> Option<String> {
    assert!(matches!(transport.recv(Duration::from_secs(30)), Recv::Closed), "the limit did not end the run");
    transport.ended_by()
}

/// Starts `child.py` with no console and no handle of the run, and goes on.
const DETACH: &str = r#"
import subprocess, sys
def detach(code):
    open("child.py", "w").write(code)
    subprocess.Popen([sys.executable, "child.py"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                     stderr=subprocess.DEVNULL, creationflags=subprocess.DETACHED_PROCESS | subprocess.CREATE_NEW_PROCESS_GROUP)
"#;

#[test]
fn a_run_over_its_memory_is_ended_with_what_it_started() {
    let folder = TempDir::new().unwrap();
    // A child of the app-server asks for the memory; it catches the refusal and stays.
    let script = format!(
        r#"{DETACH}
detach("""
import os, time
open("child", "w").write(f"{{os.getpid()}}\\n")
try:
    held = bytearray(600 << 20)
except MemoryError:
    pass
time.sleep(60)
""")
import time
time.sleep(60)
"#
    );
    let mut run = start(&script, folder.path(), Caps { memory_bytes: 256 << 20, ..ROOMY });
    assert_eq!(closed_by(&mut run).as_deref(), Some("memory limit reached (256 MiB)"));
    let child = written(&folder.path().join("child"));
    until("the child is dead", || !alive(&child));
}

/// As under `TasksMax`, the process over the limit does not start and the run goes on.
#[test]
fn a_run_cannot_start_more_processes_than_its_limit() {
    let folder = TempDir::new().unwrap();
    let script = r#"
import subprocess, sys, time
started = 0
for _ in range(12):
    try:
        subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
        started += 1
    except OSError:
        break
open("started", "w").write(f"{started}\n")
time.sleep(60)
"#;
    let run = start(script, folder.path(), Caps { processes: 6, ..ROOMY });
    let started: u32 = written(&folder.path().join("started")).parse().unwrap();
    assert!((1..6).contains(&started), "{started} processes beside the first one under a limit of 6");
    assert_eq!(run.ended_by(), None);
}

#[test]
fn a_run_past_its_lifetime_is_ended() {
    let folder = TempDir::new().unwrap();
    let mut long = start("import time; time.sleep(60)", folder.path(), Caps { lifetime: Duration::from_secs(1), ..ROOMY });
    assert_eq!(closed_by(&mut long).as_deref(), Some("time limit reached"));
}

#[test]
fn what_a_run_left_behind_ends_with_it() {
    let folder = TempDir::new().unwrap();
    let script = format!(
        r#"{DETACH}
detach("""
import os, time
open("detached", "w").write(f"{{os.getpid()}}\\n")
time.sleep(60)
""")
"#
    );
    let mut run = start(&script, folder.path(), ROOMY);
    let detached = written(&folder.path().join("detached"));
    assert!(matches!(run.recv(Duration::from_secs(20)), Recv::Closed), "the first process has ended");
    assert!(alive(&detached), "the detached process outlived the one that started it");
    drop(run);
    until("the detached process is dead", || !alive(&detached));
}

#[test]
fn a_run_inside_its_limits_is_left_alone() {
    let folder = TempDir::new().unwrap();
    let script = "import time; time.sleep(3); print('{\"id\":1}', flush=True); time.sleep(60)";
    let mut run = start(script, folder.path(), ROOMY);
    assert!(matches!(run.recv(Duration::from_secs(20)), Recv::Msg(_)));
    assert_eq!(run.ended_by(), None);
}
