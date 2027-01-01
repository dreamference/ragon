//! The supervisor as the one service of a Linux machine (specs/DREAMFERENCE_RAGON_SERVICE.md §2.2):
//! what systemd hears from it. `runs/5439.sh` shows systemd itself ending a stopped one.
#![cfg(target_os = "linux")]

mod support;

use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use support::Supervisor;

/// Longer than one pass of the main loop, which waits 5 seconds at most.
const SEVERAL_PASSES: Duration = Duration::from_secs(12);

/// One of the tests puts `NOTIFY_SOCKET` into this process's own environment.
static ENVIRONMENT: Mutex<()> = Mutex::new(());

/// systemd's end: a folder of the test's own with the socket in it.
fn systemd(name: &str) -> (PathBuf, PathBuf, UnixDatagram) {
    let dir = std::env::temp_dir().join(format!("rs-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("notify");
    let socket = UnixDatagram::bind(&path).unwrap();
    (dir, path, socket)
}

/// The next message that came within `patience`.
fn hear(socket: &UnixDatagram, patience: Duration) -> Option<String> {
    socket.set_read_timeout(Some(patience)).unwrap();
    let mut message = [0; 256];
    let length = socket.recv(&mut message).ok()?;
    Some(String::from_utf8_lossy(&message[..length]).into_owned())
}

/// The arguments of `server run` with the stand-in engine at a port the system names.
fn run_args(dir: &Path) -> Vec<String> {
    let port = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port().to_string();
    let dir = dir.display().to_string();
    let engine = env!("CARGO_BIN_EXE_ragon-standin-engine");
    ["run", "--state-dir", &dir, "--port", &port, "--", engine, "--port", &port].map(String::from).to_vec()
}

#[test]
#[ignore = "bug #5439"]
fn the_supervisor_tells_systemd_that_it_is_ready_and_alive() {
    let _environment = ENVIRONMENT.lock().unwrap_or_else(|e| e.into_inner());
    let (dir, path, socket) = systemd("alive");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ragon-supervisor"));
    command.arg("server").args(run_args(&dir)).env("NOTIFY_SOCKET", &path);
    let supervisor = Supervisor::spawn(&mut command, &dir);

    let heard = [(); 4].map(|()| hear(&socket, SEVERAL_PASSES));
    drop(supervisor);
    let _ = std::fs::remove_dir_all(&dir);
    let heard = heard.each_ref().map(|message| message.as_deref().unwrap_or("nothing"));
    assert_eq!(heard, ["READY=1", "WATCHDOG=1", "WATCHDOG=1", "WATCHDOG=1"]);
}

/// Holds the main loop, once the engine is healthy, until the test lets it go.
struct Hangs {
    hung: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
    done: bool,
}

impl ragon_supervisor::cli::NodeHooks for Hangs {
    fn on_state(&mut self, state: &str, _admitting: bool) {
        if state == "healthy" && !self.done {
            self.done = true;
            let _ = self.hung.send(());
            let _ = self.release.recv_timeout(Duration::from_secs(120));
        }
    }
}

/// The sign of life is the main loop's own: systemd must not hear it from a supervisor that hangs.
#[test]
#[ignore = "bug #5439"]
fn a_main_loop_that_hangs_gives_no_sign_of_life() {
    let _environment = ENVIRONMENT.lock().unwrap_or_else(|e| e.into_inner());
    let (dir, path, socket) = systemd("hangs");
    let opts = ragon_supervisor::cli::parse(&run_args(&dir)).unwrap();
    // SAFETY: the tests of this file take turns, and nothing else here reads the environment now.
    unsafe { std::env::set_var("NOTIFY_SOCKET", &path) };
    let (hung, is_hung) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    let runner = std::thread::spawn(move || {
        let mut hooks = Hangs { hung, release: released, done: false };
        ragon_supervisor::cli::supervise_with(&opts, &thread_stop, &mut hooks)
    });

    let hangs = is_hung.recv_timeout(Duration::from_secs(30)).is_ok();
    let mut before = Vec::new();
    while let Some(message) = hear(&socket, Duration::from_millis(200)) {
        before.push(message);
    }
    let meanwhile = hear(&socket, SEVERAL_PASSES);
    let _ = release.send(());
    let after = hear(&socket, SEVERAL_PASSES);

    stop.store(true, Ordering::SeqCst);
    let until = Instant::now() + Duration::from_secs(30);
    while !runner.is_finished() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    let ended = runner.is_finished();
    // SAFETY: as above; the supervisor's thread has ended or the test fails below.
    unsafe { std::env::remove_var("NOTIFY_SOCKET") };
    let _ = std::fs::remove_dir_all(&dir);
    assert!(hangs && ended, "the engine became healthy: {hangs}, the supervisor ended: {ended}");
    assert!(before.iter().any(|message| message == "WATCHDOG=1"), "no sign of life before: {before:?}");
    assert_eq!(meanwhile, None, "a sign of life from a loop that hangs");
    assert_eq!(after.as_deref(), Some("WATCHDOG=1"), "no sign of life after");
}
