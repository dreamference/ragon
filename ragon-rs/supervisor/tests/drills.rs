//! The kill drills against the real binaries: the supervisor supervising the stand-in engine.
//! - the stand-in killed: restarted after 1 s, then (killed again) after 2 s;
//! - the supervisor killed (Windows: Job Object; macOS: the engine's process group and its guard):
//!   the engine dies with it;
//! - the supervisor sent SIGTERM (Unix, how launchd stops the daemon): it stops the engine and exits 0;
//! - `server start|status|stop` without a service: a detached supervisor, stable status output;
//! - `server start`, the engine killed twice: back each time, `server status` 0, then 3, then 0; on
//!   Windows also as the installed service and as a scheduled task (ignored: an administrator's);
//! - an engine that refuses (exit 3) is not restarted;
//! - the node's hooks (Unix, in process): each state reported once, a killed sidecar restarted
//!   without touching the engine, both stopped with the supervisor;
//! - the tool-call canary passes against the stand-in's streamed call;
//! - the engine is told the node's release at every start;
//! - what the engine prints is in no file while telemetry is on, and in engine.log while it is off;
//! - a panic in the loop of a node that runs jobs ends it (the job runner told to stop), the engine
//!   stopped and the panic's place written to supervisor.log.
//!
//! Ports come from the OS (port 0), never the node's.

mod support;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Child;
use std::process::{Command, Output};
use std::time::{Duration, Instant};
use support::Supervisor;

const SUPERVISOR: &str = env!("CARGO_BIN_EXE_ragon-supervisor");
const STANDIN: &str = env!("CARGO_BIN_EXE_ragon-standin-engine");

/// A free port that nobody else is given. The ports the kernel hands out by itself start at 32768
/// (Linux) or 49152 (macOS, Windows): one of those can go to any other program in the moment before
/// the drill listens there, and then answers for the drill's engine. So it is taken from below, and
/// two runs of the drills beside each other start at different places.
fn free_port() -> u16 {
    static GIVEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    loop {
        let next = std::process::id() % 200 * 64 + GIVEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let port = 20_000 + (next % 12_768) as u16;
        if is_free(port) {
            return port;
        }
    }
}

/// Whether nobody listens at `port`, found out without listening there. On Unix a process that
/// another drill starts at that moment inherits this one's sockets: until its exec, and on macOS,
/// where a new socket is marked close-on-exec in a second step, sometimes as long as it runs. A
/// listener opened here to try the port would then keep it from the drill's own engine (#1901).
#[cfg(unix)]
fn is_free(port: u16) -> bool {
    std::net::TcpStream::connect(("127.0.0.1", port)).is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused)
}

/// Windows makes a socket uninheritable as it opens it, and takes 2 s to refuse a connection.
#[cfg(windows)]
fn is_free(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// #1901: trying a port must not leave it held by a process started beside it. The ports are below
/// the ones [`free_port`] gives, so that no other drill listens there.
#[cfg(unix)]
#[test]
fn a_port_found_free_is_not_held_by_a_process_started_beside_it() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let tried_all = std::sync::Arc::new(AtomicBool::new(false));
    // Processes that stay, then short ones for as long as ports are tried.
    let spawners: Vec<_> = (0..4)
        .map(|_| {
            let tried_all = tried_all.clone();
            std::thread::spawn(move || {
                let mut children: Vec<Child> = Vec::new();
                while !tried_all.load(Ordering::SeqCst) {
                    if children.len() < 40 {
                        children.push(Command::new("sleep").arg("60").spawn().unwrap());
                    } else {
                        Command::new("true").status().unwrap();
                    }
                }
                children
            })
        })
        .collect();
    let (mut tried, mut held) = (Vec::new(), Vec::new());
    for port in (10_000..20_000).filter(|port| is_free(*port)).take(3_000) {
        tried.push(port);
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            held.push(port);
        }
    }
    tried_all.store(true, Ordering::SeqCst);
    let mut children: Vec<Child> = spawners.into_iter().flat_map(|s| s.join().unwrap()).collect();
    let kept: Vec<u16> = tried.iter().copied().filter(|port| std::net::TcpStream::connect(("127.0.0.1", *port)).is_ok()).collect();
    for child in &mut children {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert!(!tried.is_empty(), "no port was free");
    assert!(held.is_empty() && kept.is_empty(), "of {} ports, held at once: {held:?}, for as long as a process runs: {kept:?}", tried.len());
}

fn state_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-supervisor-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn status_fields(dir: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(dir.join("status.txt"))
        .map(|text| ragon_supervisor::core::parse_status(&text))
        .unwrap_or_default()
}

fn value<'a>(fields: &'a [(String, String)], key: &str) -> Option<&'a str> {
    fields.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn field(dir: &Path, key: &str) -> Option<String> {
    value(&status_fields(dir), key).map(str::to_owned)
}

fn wait_until(secs: u64, what: &str, done: impl FnMut() -> bool) {
    wait_until_or(secs, what, String::new, done);
}

/// `wait_until` that adds what `show` reads to its message when it gives up.
fn wait_until_or(secs: u64, what: &str, show: impl Fn() -> String, mut done: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(secs);
    while !done() {
        assert!(Instant::now() < until, "timed out after {secs} s waiting for {what}{}", show());
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn engine_args(port: u16, extra: &[&str]) -> Vec<String> {
    let mut args = vec!["--".to_string(), STANDIN.to_string(), "--port".to_string(), port.to_string()];
    args.extend(extra.iter().map(|s| s.to_string()));
    args
}

fn run_supervisor(dir: &Path, port: u16, extra: &[&str]) -> Supervisor {
    let mut command = Command::new(SUPERVISOR);
    command.args(["server", "run", "--state-dir"]).arg(dir).args(["--port", &port.to_string()]).args(engine_args(port, extra));
    Supervisor::spawn(&mut command, dir)
}

/// A service name of this test run's own, so a drill never opens, starts or stops an installed
/// `ragon-node` service on the box (letters, digits and '-' only, and no '-SC-').
fn drill_service_name(dir: &Path) -> String {
    let leaf: String = dir.file_name().unwrap().to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    format!("drill-{leaf}")
}

fn server_command(dir: &Path, port: u16, words: &[&str]) -> Command {
    let mut command = Command::new(SUPERVISOR);
    command.arg("server").args(words).args(["--name", &drill_service_name(dir)]).arg("--state-dir").arg(dir).args(["--port", &port.to_string()]);
    command
}

fn server(dir: &Path, port: u16, words: &[&str], engine: bool) -> Output {
    let mut command = server_command(dir, port, words);
    if engine {
        command.args(engine_args(port, &[]));
    }
    command.output().unwrap()
}

/// Windows refuses `taskkill` to an ordinary account over ssh; its own processes it may still end.
#[cfg(windows)]
fn kill_pid(pid: u32) {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};

    // SAFETY: plain Win32 calls on a pid we own; the handle is checked before use and closed once.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        assert_ne!(handle, 0, "could not open {pid}: error {}", GetLastError());
        let ended = TerminateProcess(handle, 1);
        let error = GetLastError();
        CloseHandle(handle);
        assert_ne!(ended, 0, "could not kill {pid}: error {error}");
    }
}

#[cfg(not(windows))]
fn kill_pid(pid: u32) {
    let status = Command::new("kill").args(["-9", &pid.to_string()]).output().unwrap().status;
    assert!(status.success(), "could not kill {pid}");
}

fn healthy_pid(dir: &Path) -> Option<u32> {
    let fields = status_fields(dir);
    (value(&fields, "state") == Some("healthy")).then(|| value(&fields, "engine_pid")?.parse().ok())?
}

struct HealthyEngine {
    pid: u32,
    restarts: u64,
    last_exit: Option<i32>,
}

fn wait_for_engine(dir: &Path, previous: Option<u32>) -> HealthyEngine {
    let mut engine = None;
    wait_until(30, "a healthy engine with a new pid", || {
        let fields = status_fields(dir);
        if value(&fields, "state") == Some("healthy")
            && let Some(pid) = value(&fields, "engine_pid").and_then(|v| v.parse().ok())
            && Some(pid) != previous
            && let Some(restarts) = value(&fields, "restarts").and_then(|v| v.parse().ok())
        {
            engine = Some(HealthyEngine {
                pid,
                restarts,
                last_exit: value(&fields, "last_exit").and_then(|v| v.parse().ok()),
            });
        }
        engine.is_some()
    });
    engine.unwrap()
}

// Dropped on a failure too: the supervisor and its engine must not outlive the drill.
struct Stop<'a>(&'a Path, u16);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        let _ = server(self.0, self.1, &["stop"], false);
        let _ = std::fs::remove_dir_all(self.0);
    }
}

#[test]
fn a_killed_stand_in_is_restarted_with_backoff() {
    check_restart_backoff(false, &[1, 2]);
}

#[test]
fn a_kill_after_a_failed_launch_adds_one_restart() {
    check_restart_backoff(true, &[2]);
}

fn check_restart_backoff(fail_first_launch: bool, backoffs: &[u64]) {
    let dir = state_dir(if fail_first_launch { "restart-after-failure" } else { "restart" });
    let port = free_port();
    let _stop = Stop(&dir, port);
    let fail_once = dir.join("fail-once");
    if fail_first_launch {
        std::fs::write(&fail_once, b"").unwrap();
    }
    let mut sup = run_supervisor(&dir, port, &["--fail-once", fail_once.to_str().unwrap()]);
    let mut engine = wait_for_engine(&dir, None);
    // Each launch that failed before the first kill doubles the wait after it: four make it 16 s.
    assert_eq!(
        engine.restarts,
        u64::from(fail_first_launch),
        "launches that failed before the first kill (last exit {:?}); the engine printed:\n{}",
        engine.last_exit,
        std::fs::read_to_string(dir.join("engine.log")).unwrap_or_default()
    );
    for (round, &backoff_s) in backoffs.iter().enumerate() {
        let killed_at = Instant::now();
        kill_pid(engine.pid);
        let restarted = wait_for_engine(&dir, Some(engine.pid));
        let took = killed_at.elapsed();
        // The supervisor sees the exit within one tick (at most 2 s), then waits the backoff.
        assert!(took >= Duration::from_millis(backoff_s * 1000 - 100), "round {round}: restarted after {took:?}");
        assert!(took < Duration::from_secs(backoff_s + 15), "round {round}: restarted after {took:?}");
        assert_eq!(restarted.restarts, engine.restarts + 1, "one restart for the kill");
        assert!(restarted.last_exit.is_some(), "the killed engine's exit was recorded");
        engine = restarted;
    }
    // What the user sees after the kills: the command answers for the running engine, not the dead ones.
    let text = check_recovered_status(&engine, || status_sample(server(&dir, port, &["status"], false)));
    assert!(text.contains(&format!("\nsupervisor_pid: {}\n", sup.id())), "{text}");
    std::fs::write(dir.join("stop"), "stop\n").unwrap();
    let status = sup.wait().unwrap();
    assert!(status.success());
    assert_eq!(field(&dir, "state").as_deref(), Some("stopped"));
    assert_eq!(field(&dir, "supervisor_pid").as_deref(), Some("none"));
}

#[test]
fn start_status_stop_without_a_service() {
    let dir = state_dir("startstop");
    let port = free_port();
    let out = server(&dir, port, &["start", "--wait", "20"], true);
    assert!(out.status.success(), "start: {}", String::from_utf8_lossy(&out.stderr));
    let out = server(&dir, port, &["status"], false);
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0), "{text}");
    let keys: Vec<String> = ragon_supervisor::core::parse_status(&text).into_iter().map(|(k, _)| k).collect();
    let mut expected = vec![
        "service", "service_state", "supervisor", "state", "supervisor_pid", "engine_pid", "url", "probe", "restarts",
        "last_exit", "next_start_s", "last_error", "updated",
    ];
    // macOS: the power source and the chip follow the shared keys.
    if cfg!(target_os = "macos") {
        expected.extend(["power", "chip"]);
        let brand = ragon_supervisor::mac_chip::brand();
        assert!(text.ends_with(&format!("\n{}\n", ragon_supervisor::mac_chip::status_line(brand.as_deref()))), "{text}");
        assert!(text.contains("\nservice_state: not installed\n"), "{text}");
    }
    assert_eq!(keys, expected);
    assert!(text.contains("\nsupervisor: running\nstate: healthy\n"), "{text}");
    assert!(text.contains(&format!("\nurl: http://127.0.0.1:{port}/v1/models\nprobe: ok\n")), "{text}");
    let engine: u32 = field(&dir, "engine_pid").unwrap().parse().unwrap();
    let out = server(&dir, port, &["stop"], false);
    assert!(out.status.success(), "stop: {}", String::from_utf8_lossy(&out.stderr));
    let out = server(&dir, port, &["status"], false);
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert!(text.contains("\nsupervisor: stopped\nstate: stopped\nsupervisor_pid: none\nengine_pid: none\n"), "{text}");
    assert!(text.contains("\nprobe: no answer\n"), "the engine still answers after stop: {text}");
    let _ = engine;
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_second_supervisor_cannot_open_an_owned_state_directory() {
    let dir = state_dir("exclusive-supervisor");
    let port = free_port();
    let mut first = run_supervisor(&dir, port, &[]);
    let _ = wait_for_engine(&dir, None);

    let second_port = free_port();
    let mut command = server_command(&dir, second_port, &["run"]);
    command.args(engine_args(second_port, &[])).stderr(std::process::Stdio::piped());
    let mut second = Supervisor::spawn(&mut command, &dir);
    wait_until(5, "the second supervisor to refuse the directory", || second.try_wait().unwrap().is_some());
    assert_eq!(second.wait().unwrap().code(), Some(1));
    let mut stderr = String::new();
    second.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
    assert!(stderr.contains("already running"), "{stderr}");
    assert!(first.try_wait().unwrap().is_none());

    std::fs::write(dir.join("stop"), "stop\n").unwrap();
    assert!(first.wait().unwrap().success());
    drop(second);
    drop(first);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn stop_waits_for_a_live_supervisor_during_model_adoption() {
    let state = state_dir("stop-with-stale-heartbeat");
    std::fs::File::create(state.join("supervisor-stop.lock")).unwrap();
    let owner = std::fs::File::create(state.join("supervisor.lock")).unwrap();
    owner.try_lock().unwrap();
    std::fs::write(
        state.join("status.txt"),
        format!("supervisor_pid: {}\nupdated_unix: 1\n", std::process::id()),
    )
    .unwrap();

    let mut stopper = server_command(&state, free_port(), &["stop"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !state.join("stop").is_file() && stopper.try_wait().unwrap().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let delivered = state.join("stop").is_file();
    owner.unlock().unwrap();
    drop(owner);
    let output = stopper.wait_with_output().unwrap();
    std::fs::remove_dir_all(&state).unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(delivered, "server stop did not deliver the request: {stdout}");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(!stdout.contains("not running"), "{stdout}");
}

/// Kills the engine twice and waits for the supervisor to bring it back each time. The detached
/// drill holds the replacement before it listens so it can observe exit 3 even when descheduled.
fn killed_engine_comes_back(dir: &Path, hold: Option<&Path>, status: impl Fn() -> Output) {
    let mut engine = wait_for_engine(dir, None);
    let status = || status_sample(status());
    check_recovered_status(&engine, status);
    for round in 1..=2 {
        let hold = hold.filter(|_| round == 2);
        if let Some(path) = hold {
            std::fs::write(path, b"").unwrap();
        }
        kill_pid(engine.pid);
        if round == 2 {
            // Registered Windows drills have no hold file. Their second backoff is long enough
            // for the closed-port probe, which may take 2 s on Windows.
            wait_until(if hold.is_some() { 30 } else { 5 }, "server status exit 3 after the kill", || {
                status().0 == Some(3)
            });
        }
        if let Some(path) = hold {
            std::fs::remove_file(path).unwrap();
        }
        let restarted = wait_for_engine(dir, Some(engine.pid));
        assert_eq!(restarted.restarts, engine.restarts + 1, "one restart for the kill");
        check_recovered_status(&restarted, status);
        engine = restarted;
    }
}

fn status_sample(out: Output) -> (Option<i32>, String) {
    (out.status.code(), String::from_utf8(out.stdout).unwrap())
}

fn check_recovered_status(engine: &HealthyEngine, mut status: impl FnMut() -> (Option<i32>, String)) -> String {
    let deadline = Instant::now() + Duration::from_secs(30);
    let pid = engine.pid.to_string();
    let restarts = engine.restarts.to_string();
    loop {
        let (code, text) = status();
        let fields = ragon_supervisor::core::parse_status(&text);
        if code == Some(0) && value(&fields, "engine_pid") == Some(pid.as_str()) {
            assert_eq!(value(&fields, "state"), Some("healthy"), "{text}");
            assert_eq!(value(&fields, "probe"), Some("ok"), "{text}");
            assert_eq!(value(&fields, "restarts"), Some(restarts.as_str()), "{text}");
            return text;
        }
        assert!(Instant::now() < deadline, "server status did not answer for pid {pid}: {code:?}\n{text}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_recovery_status_is_retried_after_a_transient_probe_failure() {
    let engine = HealthyEngine { pid: 42, restarts: 1, last_exit: Some(137) };
    let mut statuses = [
        (Some(3), "state: healthy\nengine_pid: 42\nprobe: no answer\nrestarts: 1\n".to_string()),
        (Some(0), "state: healthy\nengine_pid: 42\nprobe: ok\nrestarts: 1\n".to_string()),
    ].into_iter();
    check_recovered_status(&engine, || statuses.next().expect("the next status sample"));
    assert!(statuses.next().is_none());
}

/// Tracker #285: `server start`, not a supervisor the test spawned itself.
#[test]
fn a_started_server_comes_back_after_a_kill_and_answers() {
    let dir = state_dir("startkill");
    let port = free_port();
    let _stop = Stop(&dir, port);
    let hold = dir.join("hold-engine");
    let out = server_command(&dir, port, &["start", "--wait", "20"])
        .args(engine_args(port, &["--hold-file", hold.to_str().unwrap()]))
        .output()
        .unwrap();
    assert!(out.status.success(), "start: {}", String::from_utf8_lossy(&out.stderr));
    killed_engine_comes_back(&dir, Some(&hold), || server(&dir, port, &["status"], false));
    assert!(server(&dir, port, &["stop"], false).status.success());
    assert_eq!(server(&dir, port, &["status"], false).status.code(), Some(3));
}

/// The two ways Windows keeps the supervisor running, with the real binaries. They need an
/// administrator, so they are ignored here and run by job `supervisor-drills` of windows.yml.
#[cfg(windows)]
mod registered {
    use super::*;

    /// The binaries and the state in a folder of their own under ProgramData, which the service's
    /// account can read (a build folder in a user's profile it cannot), removed with what `undo` undoes.
    struct Setup {
        root: PathBuf,
        name: String,
        port: u16,
        undo: fn(&Setup),
    }

    impl Setup {
        fn new(kind: &str, undo: fn(&Setup)) -> Self {
            let base = PathBuf::from(std::env::var_os("ProgramData").expect("ProgramData"));
            let root = base.join(format!("ragon-drill-{kind}-{}", std::process::id()));
            let setup = Self { name: drill_service_name(&root), root, port: free_port(), undo };
            std::fs::create_dir_all(setup.state()).unwrap();
            // Only administrators may add to the folder that holds a node's state folder. Set by itself,
            // so that the state folder made before keeps what every user has in a new one.
            close_root(&setup.root);
            for (from, to) in [(SUPERVISOR, setup.supervisor()), (STANDIN, setup.engine())] {
                std::fs::copy(from, to).unwrap();
            }
            setup
        }
        fn state(&self) -> PathBuf {
            self.root.join("state")
        }
        fn supervisor(&self) -> PathBuf {
            self.root.join("ragon-supervisor.exe")
        }
        fn engine(&self) -> PathBuf {
            self.root.join("ragon-standin-engine.exe")
        }
        fn words(&self, command: &str, engine: bool) -> Vec<String> {
            let state = self.state().display().to_string();
            let port = self.port.to_string();
            let mut words: Vec<String> =
                ["server", command, "--name", &self.name, "--state-dir", &state, "--port", &port].map(String::from).to_vec();
            if command == "start" {
                words.extend(["--wait".into(), "30".into()]);
            }
            if engine {
                words.extend(["--".into(), self.engine().display().to_string(), "--port".into(), port]);
            }
            words
        }
        fn run(&self, command: &str, engine: bool) -> Output {
            Command::new(self.supervisor()).args(self.words(command, engine)).output().unwrap()
        }
        fn ok(&self, command: &str, engine: bool) -> String {
            let out = self.run(command, engine);
            let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success(), "server {command}: {text}");
            text
        }
        fn gone(&self) {
            wait_until(30, "nothing answering on the port", || {
                ragon_supervisor::probe::HttpProbe::models("127.0.0.1", self.port).status_code().is_none()
            });
            assert_eq!(self.run("status", false).status.code(), Some(3));
        }
    }

    impl Drop for Setup {
        fn drop(&mut self) {
            if std::thread::panicking() {
                for log in ["supervisor.log", "engine.log", "status.txt"] {
                    eprintln!("--- {log}\n{}", std::fs::read_to_string(self.state().join(log)).unwrap_or_default());
                }
            }
            (self.undo)(self);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// Leaves everybody but SYSTEM and the Administrators reading in `root`, without a change below it.
    fn close_root(root: &Path) {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, SetFileSecurityW};
        let list: Vec<u16> = "D:PARAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)".encode_utf16().chain(Some(0)).collect();
        let root: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut sd = std::ptr::null_mut();
        // SAFETY: NUL-terminated strings; the descriptor is freed after its one use.
        unsafe {
            assert_ne!(ConvertStringSecurityDescriptorToSecurityDescriptorW(list.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()), 0);
            let set = SetFileSecurityW(root.as_ptr(), DACL_SECURITY_INFORMATION, sd);
            LocalFree(sd as _);
            assert_ne!(set, 0, "{}", std::io::Error::last_os_error());
        }
    }

    /// PowerShell with the drill's names in the environment, so nothing is quoted twice.
    fn powershell(setup: &Setup, script: &str) -> Output {
        Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &format!("$ErrorActionPreference = 'Stop'; {script}")])
            .env("DRILL_NAME", &setup.name)
            .env("DRILL_EXE", setup.supervisor())
            .env("DRILL_ARGS", setup.words("run", true).iter().map(|w| ragon_supervisor::cli::quote_windows_arg(w)).collect::<Vec<_>>().join(" "))
            .output()
            .unwrap()
    }

    fn powershell_ok(setup: &Setup, script: &str) -> String {
        let out = powershell(setup, script);
        assert!(out.status.success(), "{script}: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// What `ragon server install` makes, and so what a Windows node runs as.
    #[test]
    #[ignore = "makes and removes a Windows service: needs an administrator"]
    fn a_service_brings_a_killed_engine_back_and_status_says_so() {
        let setup = Setup::new("service", |s| {
            let _ = s.run("uninstall", false);
        });
        setup.ok("install", true);
        let text = setup.ok("start", false);
        assert!(text.contains("\nservice_state: running\n"), "{text}");
        killed_engine_comes_back(&setup.state(), None, || setup.run("status", false));
        setup.ok("stop", false);
        setup.gone();
        setup.ok("uninstall", false);
        let query = Command::new("sc.exe").args(["query", &setup.name]).output().unwrap();
        assert_eq!(query.status.code(), Some(1060), "the service is still registered");
    }

    #[test]
    #[ignore = "makes and removes a Windows service: needs an administrator"]
    fn a_stop_request_is_bound_to_the_observed_service_process() {
        use std::cell::Cell;
        use std::num::NonZeroU32;
        use ragon_supervisor::beside::{Ended, Manager, Opened, Query, Registration, stop_process};
        use ragon_supervisor::job_service::Installed;
        use ragon_supervisor::windows_service::Sc;

        #[derive(Clone, Copy)]
        enum Reply {
            Native,
            Confirmed,
            Pending,
        }
        // Record the actual replacement independently of the status returned with the control.
        struct Exchange<'a> {
            service: Sc,
            setup: &'a Setup,
            exchange: bool,
            replacement: Cell<u32>,
            reply: Cell<Option<u32>>,
            mode: Reply,
            intended: NonZeroU32,
        }
        impl Opened for Exchange<'_> {
            fn registration(&self) -> std::io::Result<Registration> {
                self.service.registration()
            }
            fn query(&self) -> std::io::Result<Query> {
                self.service.query()
            }
            fn stop(&self) -> std::io::Result<Option<Query>> {
                if self.exchange {
                    self.setup.ok("stop", false);
                    self.setup.ok("start", false);
                }
                wait_until(30, "an identified worker before control", || {
                    self.service.query().unwrap().process().and_then(NonZeroU32::new).is_some()
                });
                let observed = self.service.query()?;
                self.replacement.set(observed.process().and_then(NonZeroU32::new).unwrap().get());
                let Some(native) = self.service.stop()? else { panic!("worker was running") };
                // Exercise both evidence cases even on a system where the real reply is always pending.
                // All cases dispatch the real stop and use the real service handle for recovery.
                let status = match self.mode {
                    Reply::Native => native,
                    Reply::Confirmed => observed,
                    Reply::Pending => Query { state: "stop_pending", pid: self.intended.get() },
                };
                // Independent oracle for the Windows status contract.
                let known = matches!(status.state, "running" | "paused" | "pause_pending" | "continue_pending") && status.pid != 0;
                self.reply.set(known.then_some(status.pid));
                Ok(Some(status))
            }
            fn start(&self) -> std::io::Result<()> {
                self.service.start()
            }
        }

        let setup = Setup::new("observed", |s| {
            let _ = s.run("uninstall", false);
        });
        setup.ok("install", true);
        let service = || Installed.open(&setup.name).unwrap().unwrap();
        let runs = || Installed.process(&setup.name).unwrap().and_then(NonZeroU32::new);
        for (exchange, mode) in [(true, Reply::Native), (true, Reply::Confirmed), (true, Reply::Pending), (false, Reply::Native)] {
            setup.ok("start", false);
            wait_until(30, "the intended worker running", || runs().is_some());
            let pid = runs().unwrap();
            let other = NonZeroU32::new(std::process::id()).unwrap();
            assert_ne!(pid, other);
            assert!(matches!(stop_process(&service(), other, &|| Ok(())).unwrap(), Ended::Meant));
            assert_eq!(runs(), Some(pid));

            let exchanged = Exchange {
                service: service(),
                setup: &setup,
                exchange,
                replacement: Cell::new(0),
                reply: Cell::new(None),
                mode,
                intended: pid,
            };
            let ended = stop_process(&exchanged, pid, &|| Ok(())).unwrap();
            let newer = exchanged.replacement.get();
            assert_ne!(newer, 0);
            assert_eq!(newer != pid.get(), exchange);
            if let Some(named) = exchanged.reply.get() {
                assert_eq!(named, newer);
                if exchange {
                    assert!(matches!(ended, Ended::Newer(n, Ok(())) if n == newer), "{ended:?}");
                    wait_until(30, "the newer worker running again", || runs().is_some());
                    let again = runs().unwrap();
                    assert!(again != pid && again.get() != newer);
                    setup.ok("stop", false);
                } else {
                    assert!(matches!(ended, Ended::Meant), "{ended:?}");
                    assert!(runs().is_none());
                }
            } else {
                assert!(matches!(ended, Ended::Unknown), "{ended:?}");
                assert!(runs().is_none());
            }
            setup.gone();
        }
    }

    /// Gives everyone all rights to what an open handle leads to.
    fn admit_everyone(held: &std::fs::File) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, SetKernelObjectSecurity};
        let everyone: Vec<u16> = "D:P(A;;FA;;;WD)".encode_utf16().chain(Some(0)).collect();
        let mut sd = std::ptr::null_mut();
        // SAFETY: a NUL-terminated string and an open handle; the descriptor is freed after use.
        unsafe {
            assert_ne!(ConvertStringSecurityDescriptorToSecurityDescriptorW(everyone.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()), 0);
            SetKernelObjectSecurity(held.as_raw_handle() as _, DACL_SECURITY_INFORMATION, sd);
            LocalFree(sd as _);
        }
    }

    /// Tracker #1520. The pin in the state folder says which primary the node follows. Below
    /// ProgramData, where these drills are, every user may add files to a new folder.
    #[test]
    #[ignore = "makes and removes a Windows service: needs an administrator"]
    fn an_install_closes_its_state_folder_and_refuses_what_another_account_put_there() {
        let setup = Setup::new("closed", |s| {
            let _ = s.run("uninstall", false);
        });
        let state = setup.state().display().to_string();
        let icacls = |args: &[&str]| -> String {
            let out = Command::new("icacls").args(args).output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            assert!(out.status.success(), "icacls {args:?}: {text}");
            text
        };
        let users = powershell_ok(&setup, "(New-Object Security.Principal.SecurityIdentifier 'S-1-5-32-545').Translate([Security.Principal.NTAccount]).Value");
        assert!(icacls(&[&state]).contains(&users), "users come in from ProgramData before");
        setup.ok("install", true);
        let after = icacls(&[&state]);
        assert!(!after.contains(&users) && !after.contains("(I)") && after.contains(&setup.name), "{after}");
        setup.ok("start", false);
        setup.ok("status", false);
        setup.ok("stop", false);

        // The service's own pin admits the service alone (src/private_file.rs): it stays.
        let settings = setup.state().join(".config").join("dreamference");
        std::fs::create_dir_all(&settings).unwrap();
        let pin = settings.join("primary-jwt.pub.pem").display().to_string();
        std::fs::write(&pin, "Primary-Node: drill").unwrap();
        // Tracker #2144: opened to change the access lists before the installs, and open after them.
        let held = [&pin, &state].map(|place| {
            std::os::windows::fs::OpenOptionsExt::custom_flags(std::os::windows::fs::OpenOptionsExt::access_mode(&mut std::fs::OpenOptions::new(), 0x0004_0000), 0x0200_0000)
                .open(place)
                .unwrap()
        });
        let service = format!("NT SERVICE\\{}", setup.name);
        icacls(&[&pin, "/setowner", &service]);
        icacls(&[&pin, "/inheritance:r", "/grant:r", &format!("{service}:F")]);
        setup.ok("uninstall", false);
        setup.ok("install", true);
        let of_the_state = icacls(&[&state]);
        held.iter().for_each(admit_everyone);
        let read = std::fs::read(&pin).map_err(|e| e.kind());
        assert_eq!(read, Err(std::io::ErrorKind::PermissionDenied), "the service's pin still admits the service alone");
        assert_eq!(icacls(&[&state]), of_the_state, "the state folder keeps its access list");
        drop(held);
        setup.ok("uninstall", false);
        let taken = Command::new("takeown").args(["/F", &pin, "/A"]).output().unwrap();
        assert!(taken.status.success(), "takeown: {taken:?}");
        assert!(icacls(&[&pin]).contains(&format!("{service}:(F)")), "the new pin admits the service");
        let refused = |by: &str, at: &str| {
            let out = setup.run("install", true);
            let said = String::from_utf8_lossy(&out.stderr).into_owned();
            assert!(!out.status.success() && said.contains(at) && said.contains(by), "{said}");
            let query = Command::new("sc.exe").args(["query", &setup.name]).output().unwrap();
            assert_eq!(query.status.code(), Some(1060), "no service is left of a refused install");
        };

        // A pin that a user may change, then one that a user owns: the built-in Guest stands for them.
        let guest = powershell_ok(&setup, "(Get-LocalUser | Where-Object { $_.SID.Value.EndsWith('-501') }).SID.Value");
        std::fs::remove_file(&pin).unwrap();
        std::fs::write(&pin, "Primary-Node: planted").unwrap();
        // Tracker #1804: opened for deletion before the folder is closed, and still open after it.
        let held = std::os::windows::fs::OpenOptionsExt::access_mode(&mut std::fs::OpenOptions::new(), 0x0001_0000).open(&pin).unwrap();
        refused("another program", &pin);
        drop(held);
        icacls(&[&pin, "/grant", &format!("*{guest}:M")]);
        refused(&guest, &pin);
        icacls(&[&pin, "/remove", &format!("*{guest}")]);
        // The same from the folder above: refused, though closing the folder would take it away.
        icacls(&[&state, "/grant", &format!("*{guest}:(OI)(CI)M")]);
        refused(&guest, &pin);
        icacls(&[&state, "/remove", &format!("*{guest}")]);
        icacls(&[&pin, "/setowner", &format!("*{guest}")]);
        refused(&guest, &pin);

        // A state folder that is a link: refused, and the list of the folder behind it stays.
        std::fs::remove_dir_all(setup.state()).unwrap();
        let behind = setup.root.join("behind");
        std::fs::create_dir_all(&behind).unwrap();
        let before = icacls(&[&behind.display().to_string()]);
        let made = Command::new("cmd").args(["/c", "mklink", "/J", &state, &behind.display().to_string()]).output().unwrap();
        assert!(made.status.success(), "mklink: {made:?}");
        refused("link", &state);
        assert_eq!(icacls(&[&behind.display().to_string()]), before);
    }

    /// Tracker #1390. The node's service keeps keys that only its own account may read; what a job
    /// starts is refused them, and still works in its folder and reaches the model. No sandbox here
    /// (the drill binary has none), so it is the account alone that Windows refuses.
    #[test]
    #[ignore = "makes and removes two Windows services: needs an administrator"]
    fn a_job_of_the_service_reads_none_of_its_keys() {
        use ragon_supervisor::jobs::{self, Store};
        use ragon_supervisor::json::Value;
        use ragon_supervisor::{job_service, named_pipe};

        fn tool(program: &str, args: &[&str]) -> Output {
            Command::new(program).args(args).output().unwrap()
        }
        fn ok(program: &str, args: &[&str]) -> String {
            let out = tool(program, args);
            assert!(out.status.success(), "{program} {args:?}: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        }

        let setup = Setup::new("jobkeys", |s| {
            let _ = s.run("uninstall", false);
        });
        let path = |name: &str| setup.root.join(name).display().to_string();
        let (standin, jobs_dir, key, web, web_key) = (path("standin.exe"), path("jobs"), path("node.key"), path("web"), path(r"web\server.key"));
        std::fs::copy(env!("CARGO_BIN_EXE_ragon-job-standin"), &standin).unwrap();
        for dir in ["web", "jobs", r"jobs\repos", "work"] {
            std::fs::create_dir_all(setup.root.join(dir)).unwrap();
        }
        for file in [&key, &web_key] {
            std::fs::write(file, "secret").unwrap();
        }
        let node_id = path("node-id");
        std::fs::write(&node_id, "node-1a2b3c4d").unwrap();
        ok("icacls", &[&node_id, "/inheritance:r", "/grant:r", "*S-1-5-32-544:(F)"]);
        let work = path("work");
        let git = |args: &[&str]| {
            let out = super::isolated("git").args(args).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&["init", "-q", &work]);
        git(&["-C", &work, "-c", "user.name=Drill", "-c", "user.email=drill@localhost", "commit", "-q", "--allow-empty", "-m", "init"]);
        let commit = git(&["-C", &work, "rev-parse", "HEAD"]);
        git(&["clone", "-q", "--bare", &work, &path(r"jobs\repos\demo.git")]);

        // As install.ps1 has them installed: the jobs folder named, the model server's words last.
        let mut words = setup.words("install", true);
        let engine_at = words.iter().position(|w| w == "--").unwrap();
        words.splice(engine_at..engine_at, ["--jobs-dir".to_string(), jobs_dir.clone()]);
        words.extend(["--read".into(), key.clone(), "--read".into(), web_key.clone()]);
        let install = Command::new(setup.supervisor()).args(&words).output().unwrap();
        assert!(install.status.success(), "{}{}", String::from_utf8_lossy(&install.stdout), String::from_utf8_lossy(&install.stderr));
        let node = ragon_supervisor::model_inbox::service_sid(&setup.name);
        ok("icacls", &[&jobs_dir, "/grant", &format!("*{node}:(OI)(CI)M")]);
        // The access lists of private_file.rs and of install.ps1's web folder.
        ok("icacls", &[&key, "/inheritance:r", "/grant:r", &format!("*{node}:(F)")]);
        ok("icacls", &[&web, "/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)(F)", "/grant:r", "*S-1-5-32-544:(OI)(CI)(F)", "/grant:r", &format!("*{node}:(OI)(CI)(F)")]);
        let pipe = named_pipe::name(&setup.name);
        let _listener = named_pipe::Listener::open(&pipe, &named_pipe::access_list(&[node]).unwrap()).unwrap();

        let store = Store::new(&jobs_dir);
        let mut next = 0;
        // One job at a time: its record, once it ended, and what it printed.
        let mut job = |command: &[&str]| -> (Value, String) {
            next += 1;
            let id = format!("20261223-2000-{next:03x}");
            let words = command.iter().map(|w| Value::str(*w)).collect();
            let request = Value::Object(vec![
                ("id".into(), Value::str(id.as_str())),
                ("repo".into(), Value::str("demo")),
                ("commit".into(), Value::str(commit.as_str())),
                ("command".into(), Value::Array(words)),
                ("memory".into(), Value::str("1G")),
            ]);
            store.submit(&request, &Default::default(), &ragon_supervisor::job_exec::now()).unwrap();
            wait_until(60, &format!("the end of the job {command:?}"), || store.read(&id).is_some_and(|r| jobs::is_final(jobs::status_of(&r))));
            let said = std::fs::read_to_string(store.job_dir(&id).unwrap().join(jobs::OUTPUT_LOG)).unwrap_or_default();
            (store.read(&id).unwrap(), said)
        };

        setup.ok("start", false);
        wait_until(30, "the service reading its own keys", || {
            let log = std::fs::read_to_string(setup.state().join("engine.log")).unwrap_or_default();
            log.contains(&format!("allowed: read {key}")) && log.contains(&format!("allowed: read {web_key}"))
        });
        for secret in [&key, &web_key, &pipe] {
            let (record, said) = job(&[&standin, "read", secret]);
            assert!(said.contains(&format!("denied: read {secret}")) && said.contains("os error 5"), "{said} {}", record.to_json());
        }
        let (_, said) = job(&[&standin, "read", &node_id]);
        assert!(said.contains("allowed: read"), "{said}");
        let (_, said) = job(&["whoami"]);
        assert!(said.to_lowercase().contains(&format!(r"nt service\{}", job_service::name(&setup.name)).to_lowercase()), "{said}");
        let (_, said) = job(&[&standin, "connect", &format!("127.0.0.1:{}", setup.port)]);
        assert!(said.contains("allowed: connect"), "{said}");
        let (record, said) = job(&["cmd.exe", "/d", "/c", "echo made> made.txt && type made.txt"]);
        assert!(said.contains("made"), "{said}");
        assert_eq!((jobs::status_of(&record), record.get("branch").and_then(Value::as_str).is_some()), ("done", true), "{}", record.to_json());

        // Tracker #3657: the level Admin sets counts for the very next job, before the node's service
        // looks again, though the job service may not read it.
        let policy = path(r"web\.config\dreamference\config.toml");
        std::fs::create_dir_all(Path::new(&policy).parent().unwrap()).unwrap();
        for (level, status) in [("on", "refused"), ("off", "done")] {
            std::fs::write(&policy, format!("ragon_airgapped = \"{level}\"\n")).unwrap();
            let (record, _) = job(&["whoami"]);
            assert_eq!(jobs::status_of(&record), status, "at {level}: {}", record.to_json());
        }
        // The process of a job asks the node's service itself. Its keeper does not know this second
        // folder, so what is refused here is refused by that question, also for a record that
        // already says `running`.
        let own = path("own");
        std::fs::create_dir_all(Path::new(&own).join("repos")).unwrap();
        ok("git", &["clone", "-q", "--bare", &work, &path(r"own\repos\demo.git")]);
        let by_hand = Store::new(&own);
        let service = job_service::name(&setup.name);
        ok("icacls", &[&own, "/grant", &format!("*{}:(OI)(CI)M", ragon_supervisor::model_inbox::service_sid(&service))]);
        // "off" lets a job begin, so only the job service and the processes it starts for its jobs, which
        // did the jobs above, are told it (trackers #4391, #4725): not one started by hand, by an
        // administrator or by a job's own command.
        let cases = [("on", "queued", false), ("on", "running", false), ("off", "queued", false), ("off", "running", false), ("off", "queued", true)];
        for (n, (level, from, by_job)) in cases.into_iter().enumerate() {
            std::fs::write(&policy, format!("ragon_airgapped = \"{level}\"\n")).unwrap();
            let id = format!("20261226-0600-{n:03x}");
            let request = Value::Object(vec![
                ("id".into(), Value::str(id.as_str())),
                ("repo".into(), Value::str("demo")),
                ("commit".into(), Value::str(commit.as_str())),
                ("command".into(), Value::Array(vec![Value::str("whoami")])),
                ("memory".into(), Value::str("1G")),
            ]);
            by_hand.submit(&request, &Default::default(), &ragon_supervisor::job_exec::now()).unwrap();
            by_hand.update(&id, |record| record.set("status", Value::str(from))).unwrap();
            let from_now = std::time::Instant::now();
            let program = setup.supervisor().display().to_string();
            let exec = [program.as_str(), "server", "job", "exec", "--jobs-dir", &own, "--service", &service, &id];
            let out = if by_job { job(&exec).1 } else { format!("{:?}", tool(exec[0], &exec[1..])) };
            println!("{from} at {level}: {:?}", from_now.elapsed());
            let record = by_hand.read(&id).unwrap();
            assert_eq!(jobs::status_of(&record), "refused", "{from} at {level}: {out} {}", record.to_json());
            let note = record.get("note").and_then(Value::as_str).unwrap_or_default();
            let said = if level == "on" { job_service::not_started() } else { job_service::level_unknown("it does not know the level, or not yet this worker") };
            assert_eq!(note, said, "{from} at {level}: {out}");
        }
        // The keeper starts the job service again, and a job that runs ends when the level changes.
        let (record, _) = job(&["whoami"]);
        assert_eq!(jobs::status_of(&record), "done", "{}", record.to_json());
        let set_on = policy.clone();
        let running = jobs_dir.clone();
        let switch = std::thread::spawn(move || {
            let begun = || {
                let folders = std::fs::read_dir(&running).unwrap().flatten();
                folders.filter_map(|folder| std::fs::read_to_string(folder.path().join(jobs::OUTPUT_LOG)).ok()).any(|said| said.contains("child "))
            };
            wait_until(60, "the long job", begun);
            std::fs::write(&set_on, "ragon_airgapped = \"on\"\n").unwrap();
        });
        let from_now = std::time::Instant::now();
        let (record, _) = job(&[&standin, "spawn", "300000"]);
        println!("a running job ended {:?} after it was sent", from_now.elapsed());
        switch.join().unwrap();
        assert_eq!(jobs::status_of(&record), "failed", "{}", record.to_json());
        std::fs::write(&policy, "ragon_airgapped = \"off\"\n").unwrap();

        // Tracker #4391: the registration becomes another program's while a job runs. The runner is ended
        // by its process and records nothing, so the node's service says how the job ended.
        let (record, _) = job(&["whoami"]);
        assert_eq!(jobs::status_of(&record), "done", "{}", record.to_json());
        let own_line = ragon_supervisor::windows_service::command_line(&service).unwrap().unwrap();
        let runner = ragon_supervisor::windows_service::query(&service).unwrap().unwrap().pid;
        let (running, taken) = (Store::new(&jobs_dir), service.clone());
        let take = std::thread::spawn(move || {
            let begun = |record: &Value| {
                let said = running.job_dir(jobs::id_of(record)).map(|dir| std::fs::read_to_string(dir.join(jobs::OUTPUT_LOG)).unwrap_or_default());
                jobs::status_of(record) == "running" && said.is_ok_and(|said| said.contains("child "))
            };
            wait_until(50, "the job of the runner that is taken away", || running.records().iter().any(begun));
            let out = Command::new("sc.exe").args(["config", &taken, "binPath=", r"C:\Windows\System32\cmd.exe /c exit"]).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
        });
        let (record, _) = job(&[&standin, "spawn", "300000"]);
        take.join().unwrap();
        assert_eq!(jobs::status_of(&record), "failed", "{}", record.to_json());
        assert!(record.get("note").and_then(Value::as_str).unwrap_or_default().contains("stopped without a result"), "{}", record.to_json());
        assert_ne!(ragon_supervisor::windows_service::query(&service).unwrap().unwrap().pid, runner, "the runner goes on");
        ok("sc.exe", &["config", &service, "binPath=", &own_line]);
        let (record, _) = job(&["whoami"]);
        assert_eq!(jobs::status_of(&record), "done", "{}", record.to_json());

        // A node from before the job service, started by the service manager: no job runs.
        let job_service = job_service::name(&setup.name);
        setup.ok("stop", false);
        assert!(ok("sc.exe", &["query", &job_service]).contains("STOPPED"), "the job service outlived the node's");
        ok("sc.exe", &["delete", &job_service]);
        ok("sc.exe", &["start", &setup.name]);
        let (record, _) = job(&["whoami"]);
        assert_eq!(jobs::status_of(&record), "refused", "{}", record.to_json());
        // The start that ends every update makes it.
        setup.ok("stop", false);
        setup.ok("start", false);
        let (_, said) = job(&[&standin, "read", &key]);
        assert!(said.contains(&format!("denied: read {key}")), "{said}");

        // Tracker #1480: Windows takes a service's name in any capitals, and both services go.
        let mut words = setup.words("uninstall", false);
        words.iter_mut().filter(|w| **w == setup.name).for_each(|w| *w = w.to_uppercase());
        let out = Command::new(setup.supervisor()).args(&words).output().unwrap();
        assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        for name in [&setup.name, &job_service] {
            assert_eq!(tool("sc.exe", &["query", name]).status.code(), Some(1060), "{name} is still registered");
        }
    }

    /// Tracker #1441. A Night Shift task's commands run as the account of a service of their own, which
    /// Windows refuses the keys of the node's service and lets work in the night's folders. The drill
    /// binary has no Night Shift, so the service is given a command that reads as its account.
    #[test]
    #[ignore = "makes and removes three Windows services: needs an administrator"]
    fn a_night_task_of_the_service_reads_none_of_its_keys() {
        let setup = Setup::new("nightkeys", |s| {
            let _ = s.run("uninstall", false);
            clear(s);
        });
        let path = |name: &str| setup.root.join(name).display().to_string();
        let night = format!("{}-night", setup.name);
        let account = format!("*{}", ragon_supervisor::model_inbox::service_sid(&setup.name));
        let icacls = |args: &[&str]| {
            let out = Command::new("icacls").args(args).output().unwrap();
            assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stdout));
        };
        let standin = path("standin.exe");
        std::fs::copy(env!("CARGO_BIN_EXE_ragon-job-standin"), &standin).unwrap();
        // A node of an earlier version: a task's files, closed to the account of the node's service.
        // icacls knows that account only while a service of the name is there.
        assert!(sc(&["create", &setup.name, "binPath=", r"C:\Windows\System32\cmd.exe /c exit", "start=", "demand"]).status.success());
        for dir in ["web", "jobs", r"night\homes"] {
            std::fs::create_dir_all(setup.root.join(dir)).unwrap();
        }
        for (dir, file) in [("web", r"web\server.key"), (r"night\homes", r"night\homes\session")] {
            icacls(&[&path(dir), "/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)(F)", "/grant:r", "*S-1-5-32-544:(OI)(CI)(F)", "/grant:r", &format!("{account}:(OI)(CI)(F)")]);
            std::fs::write(path(file), "secret").unwrap();
        }
        assert!(sc(&["delete", &setup.name]).status.success());
        let mut words = setup.words("install", true);
        let engine_at = words.iter().position(|w| w == "--").unwrap();
        words.splice(engine_at..engine_at, ["--jobs-dir".to_string(), path("jobs")]);
        let install = Command::new(setup.supervisor()).args(&words).output().unwrap();
        assert!(install.status.success(), "{}", String::from_utf8_lossy(&install.stderr));
        // Whether the service's account may read a file, asked under that account: the exit code of the
        // stand-in, as a service's cmd.exe hands its children no output.
        let asked = |file: &str| {
            let said = path(r"jobs\night-inbox\said.txt");
            let _ = std::fs::remove_file(&said);
            let line = String::from_utf8_lossy(&sc(&["qc", &night]).stdout).to_lowercase();
            assert!(line.contains(&format!(r"nt service\{night}").to_lowercase()), "the night's tasks have no account of their own: {line}");
            let command = format!(r#"C:\Windows\System32\cmd.exe /d /v /c ""{standin}" read "{file}" & echo exit !errorlevel! > "{said}"""#);
            assert!(sc(&["config", &night, "binPath=", &command]).status.success());
            // cmd.exe is no service, so the start fails; the command has run by then.
            let _ = sc(&["start", &night]);
            wait_until(30, "the answer of the night's account", || std::fs::read_to_string(&said).is_ok_and(|text| text.starts_with("exit ")));
            match std::fs::read_to_string(&said).unwrap().trim() {
                "exit 0" => true,
                "exit 1" => false,
                other => panic!("the stand-in did not run: {other}"),
            }
        };
        let made = String::from_utf8_lossy(&sc(&["qc", &night]).stdout).to_string();
        let key = path(r"web\server.key");
        assert!(std::path::Path::new(&key).is_file());
        assert!(!asked(&key), "a Night Shift task reads the key of the node's service");
        let session = path(r"night\homes\session");
        assert!(asked(&session), "a task's own files stayed closed to it");

        // The service of a node from before it: the start that ends every update makes it.
        assert!(sc(&["delete", &night]).status.success());
        setup.ok("start", false);
        assert_eq!(String::from_utf8_lossy(&sc(&["qc", &night]).stdout), made);

        // A node that an earlier version uninstalled leaves it behind; the installer then resets the folders.
        let _ = sc(&["stop", &setup.name]);
        let stopped = |service: &str| String::from_utf8_lossy(&sc(&["query", service]).stdout).contains("STOPPED");
        wait_until(60, "the end of the node's service", || stopped(&setup.name) && stopped(&night));
        assert!(sc(&["delete", &setup.name]).status.success());
        for dir in ["night", "jobs"] {
            icacls(&[&path(dir), "/reset", "/T", "/Q"]);
        }
        let install = Command::new(setup.supervisor()).args(&words).output().unwrap();
        assert!(install.status.success(), "{}", String::from_utf8_lossy(&install.stderr));
        assert!(asked(&session), "a service left behind has no right to its folders");

        // A link that a task left in the place of a folder leads the administrator's grant nowhere.
        assert!(sc(&["delete", &night]).status.success());
        let (logs, web) = (path(r"night\logs"), path("web"));
        std::fs::remove_dir_all(&logs).unwrap();
        assert!(Command::new("cmd").args(["/d", "/c", "mklink", "/J", &logs, &web]).output().unwrap().status.success());
        let rights = || String::from_utf8_lossy(&Command::new("icacls").arg(&web).output().unwrap().stdout).to_string();
        let before = rights();
        let out = setup.run("start", false);
        let said = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(said.contains("is a link"), "{said}");
        assert_eq!(rights(), before, "the grant followed the link");
        assert_eq!(sc(&["query", &night]).status.code(), Some(1060), "{night} was made without its folders");
        std::fs::remove_dir(&logs).unwrap();

        setup.ok("start", false);
        let said = setup.ok("uninstall", false);
        assert_eq!(sc(&["query", &night]).status.code(), Some(1060), "{night} is still registered");
        // Windows may hold the profile of a service that just ran; the uninstall then says how it goes.
        let told = said.lines().any(|line| line.contains("stays") && line.contains(&format!(r"\{night} ")));
        assert_ne!(profiles(&setup).contains(&own_profile(&night)), !told, "{said}");
    }

    /// Tracker #1463: a service that another program made under the job service's name is neither
    /// replaced by an install nor removed by an uninstall, also when it is started with our words.
    #[test]
    #[ignore = "makes and removes two Windows services: needs an administrator"]
    fn a_service_of_another_program_with_the_job_services_name_is_left_alone() {
        let setup = Setup::new("jobname", |s| {
            let _ = s.run("uninstall", false);
            let _ = Command::new("sc.exe").args(["delete", &ragon_supervisor::job_service::name(&s.name)]).output();
        });
        let other = ragon_supervisor::job_service::name(&setup.name);
        let sc = |args: &[&str]| Command::new("sc.exe").args(args).output().unwrap();
        assert!(sc(&["create", &other, "binPath=", &format!(r"C:\Windows\System32\cmd.exe server job runner --service {other} --jobs-dir other"), "start=", "demand"]).status.success());
        let there = || String::from_utf8_lossy(&sc(&["qc", &other]).stdout).contains("--jobs-dir other");

        // With jobs the install needs the name: it says so and is undone.
        let mut words = setup.words("install", true);
        let engine_at = words.iter().position(|w| w == "--").unwrap();
        words.splice(engine_at..engine_at, ["--jobs-dir".to_string(), setup.root.join("jobs").display().to_string()]);
        let install = Command::new(setup.supervisor()).args(&words).output().unwrap();
        let said = String::from_utf8_lossy(&install.stderr).to_string();
        assert!(!install.status.success() && said.contains(&format!("{other} was not made by this node")), "{said}");
        assert_eq!(sc(&["query", &setup.name]).status.code(), Some(1060), "the node's service stayed");
        assert!(there(), "the install took the other program's service");

        // A node without jobs beside it: its uninstall leaves the other service.
        setup.ok("install", true);
        let said = setup.ok("uninstall", false);
        assert!(said.contains(&format!("{other} was not made by this node")), "{said}");
        assert_eq!(sc(&["query", &setup.name]).status.code(), Some(1060), "the node's service stayed");
        assert!(there(), "the uninstall took the other program's service");
        assert!(sc(&["delete", &other]).status.success());
    }

    /// Every profile Windows lists: `SID path` in lower case.
    fn profiles(setup: &Setup) -> Vec<String> {
        let listed = powershell_ok(setup, "Get-CimInstance Win32_UserProfile | ForEach-Object { $_.SID + ' ' + $_.LocalPath }");
        listed.lines().map(|line| line.trim().to_lowercase()).collect()
    }

    /// The line of [`profiles`] for the virtual account of `service`.
    fn own_profile(service: &str) -> String {
        let root = std::env::var("SystemRoot").unwrap();
        format!(r"{} {root}\ServiceProfiles\{service}", ragon_supervisor::model_inbox::service_sid(service)).to_lowercase()
    }

    fn sc(args: &[&str]) -> Output {
        Command::new("sc.exe").args(args).output().unwrap()
    }

    /// Another program's service with a virtual account. Its start fails (cmd.exe is no service), but
    /// Windows has made the account's profile by then.
    fn foreign_service(setup: &Setup, service: &str) {
        let made = sc(&["create", service, "binPath=", r"C:\Windows\System32\cmd.exe /c exit", "obj=", &format!(r"NT SERVICE\{service}"), "start=", "demand"]);
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stdout));
        let _ = sc(&["start", service]);
        assert!(profiles(setup).contains(&own_profile(service)), "no profile to lose: {:?}", profiles(setup));
    }

    /// Takes the drill's services and profiles away.
    fn clear(setup: &Setup) {
        for service in [setup.name.clone(), format!("{}-jobs", setup.name), format!("{}-night", setup.name), format!("{}-other", setup.name)] {
            let _ = sc(&["stop", &service]);
            let _ = sc(&["delete", &service]);
            let _ = powershell(setup, &format!(r"Get-CimInstance Win32_UserProfile | Where-Object LocalPath -eq ($env:SystemRoot + '\ServiceProfiles\{service}') | Remove-CimInstance"));
        }
    }

    /// Tracker #2846: an uninstall that names another program's service changes nothing.
    #[test]
    #[ignore = "makes and removes a Windows service: needs an administrator"]
    fn an_uninstall_refuses_another_programs_service_and_leaves_its_profile() {
        let setup = Setup::new("foreign", clear);
        foreign_service(&setup, &setup.name);
        // What the uninstall takes from a node's service before it is stopped.
        ragon_supervisor::counters::grant(&setup.name).unwrap();
        let sid = ragon_supervisor::model_inbox::service_sid(&setup.name);
        let member = || {
            let script = "([ADSI]('WinNT://./' + (New-Object Security.Principal.SecurityIdentifier 'S-1-5-32-558').Translate([Security.Principal.NTAccount]).Value.Split('\\')[1] + ',group')).Invoke('Members') \
                | ForEach-Object { (New-Object Security.Principal.SecurityIdentifier ($_.GetType().InvokeMember('objectSid', 'GetProperty', $null, $_, $null)), 0).Value }";
            powershell_ok(&setup, script).contains(&sid)
        };
        assert!(member(), "the drill's own grant is not seen");
        let before = profiles(&setup);
        let out = setup.run("uninstall", false);
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        println!("foreign: exit {:?}: {said}", out.status.code());
        assert_eq!(sc(&["query", &setup.name]).status.code(), Some(0), "the uninstall took another program's service: {said}");
        assert_eq!(profiles(&setup), before, "{said}");
        assert!(member(), "the uninstall took another service out of its group: {said}");
        assert!(!out.status.success() && said.contains("was not made by"), "{said}");
        ragon_supervisor::counters::revoke(&setup.name).unwrap();
    }

    /// Tracker #2365: the uninstall takes the profiles of its own two accounts and no other.
    #[test]
    #[ignore = "makes and removes a Windows service: needs an administrator"]
    fn an_uninstall_takes_its_own_accounts_profiles_and_no_other() {
        let setup = Setup::new("profile", clear);
        let sibling = format!("{}-other", setup.name);
        foreign_service(&setup, &sibling);
        let jobs = ragon_supervisor::job_service::name(&setup.name);
        let mut words = setup.words("install", true);
        let engine_at = words.iter().position(|w| w == "--").unwrap();
        words.splice(engine_at..engine_at, ["--jobs-dir".to_string(), setup.root.join("jobs").display().to_string()]);
        let install = Command::new(setup.supervisor()).args(&words).output().unwrap();
        assert!(install.status.success(), "{}", String::from_utf8_lossy(&install.stderr));
        setup.ok("start", false);
        wait_until(30, "both accounts' profiles", || {
            let now = profiles(&setup);
            [&setup.name, &jobs].iter().all(|service| now.contains(&own_profile(service)))
        });
        let before = profiles(&setup);

        let said = setup.ok("uninstall", false);
        println!("own: {said}");
        let after = profiles(&setup);
        for service in [&setup.name, &jobs] {
            assert_eq!(sc(&["query", service]).status.code(), Some(1060), "{service} is still registered");
            let folder = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("ServiceProfiles").join(service);
            let line = own_profile(service);
            println!("own: {} {}", if service == &jobs { "job account" } else { "node account" }, if after.contains(&line) { "STAYS" } else { "GONE" });
            assert_eq!(folder.exists(), after.contains(&line), "the record and the folder disagree: {said}");
            assert!(said.contains(&format!("{}{}", if folder.exists() { "account stays: " } else { "service account: " }, folder.display())), "{said}");
        }
        let kept = |list: &[String]| -> Vec<String> {
            list.iter().filter(|line| **line != own_profile(&setup.name) && **line != own_profile(&jobs)).cloned().collect()
        };
        assert_eq!(kept(&after), kept(&before), "another account's profile changed: {said}");
        assert!(after.contains(&own_profile(&sibling)) && setup.state().exists(), "{said}");
    }

    /// Tracker #2846: without the service, or with one under another account, a profile at the
    /// service's folder is not known to be Ragon's.
    #[test]
    #[ignore = "makes and removes a Windows service: needs an administrator"]
    fn an_uninstall_leaves_a_profile_that_was_not_its_services_own() {
        let setup = Setup::new("keeps", clear);
        foreign_service(&setup, &setup.name);
        assert!(sc(&["delete", &setup.name]).status.success());
        let before = profiles(&setup);

        let said = setup.ok("uninstall", false);
        println!("absent: {said}");
        assert_eq!(profiles(&setup), before, "not installed: {said}");
        assert!(said.contains("stays") && !said.contains("removed the profile"), "{said}");

        let mut words = setup.words("install", true);
        words.splice(2..2, ["--account".to_string(), r"NT AUTHORITY\LocalService".to_string()]);
        let install = Command::new(setup.supervisor()).args(&words).output().unwrap();
        assert!(install.status.success(), "{}", String::from_utf8_lossy(&install.stderr));
        let said = setup.ok("uninstall", false);
        println!("other account: {said}");
        assert_eq!(sc(&["query", &setup.name]).status.code(), Some(1060), "the service is still registered");
        assert_eq!(profiles(&setup), before, "another account: {said}");
        assert!(said.contains("LocalService") && !said.contains("removed the profile"), "{said}");
    }

    /// The record and folder of a profile that no process holds, as after a restart of the machine.
    fn unheld_profile(setup: &Setup, sid: &str, service: &str) {
        let script = format!(
            r"$path = Join-Path $env:SystemRoot 'ServiceProfiles\{service}'; New-Item -ItemType Directory $path | Out-Null; Set-Content $path\file.txt x;
              $key = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\{sid}'; New-Item $key | Out-Null;
              $id = New-Object Security.Principal.SecurityIdentifier '{sid}'; $bytes = New-Object byte[] $id.BinaryLength; $id.GetBinaryForm($bytes, 0);
              New-ItemProperty $key ProfileImagePath -PropertyType ExpandString -Value $path | Out-Null;
              New-ItemProperty $key Sid -PropertyType Binary -Value $bytes | Out-Null;
              foreach ($zero in 'State', 'Flags') {{ New-ItemProperty $key $zero -PropertyType DWord -Value 0 | Out-Null }}"
        );
        powershell_ok(setup, &script);
        assert!(profiles(setup).iter().any(|line| line.starts_with(&format!("{} ", sid.to_lowercase()))), "Windows does not list it: {:?}", profiles(setup));
    }

    /// Trackers #2365 and #2846: at the service's folder, the profile of its own account goes and
    /// that of another account stays; one whose name only begins the same is not touched.
    #[test]
    #[ignore = "makes and removes a Windows service: needs an administrator"]
    fn an_uninstall_tells_its_own_profile_from_another_accounts_at_the_same_folder() {
        let setup = Setup::new("whose", clear);
        let folder = |service: &str| PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("ServiceProfiles").join(service);
        let other = format!("{}-other", setup.name);
        let sid = ragon_supervisor::model_inbox::service_sid;
        unheld_profile(&setup, &sid(&other), &other);
        unheld_profile(&setup, "S-1-5-21-1000-2000-3000-1001", &setup.name);
        let before = profiles(&setup);
        setup.ok("install", true);
        let said = setup.ok("uninstall", false);
        println!("another account's: {said}");
        assert_eq!(profiles(&setup), before, "{said}");
        assert!(folder(&setup.name).join("file.txt").exists() && said.contains("stays"), "{said}");

        powershell_ok(&setup, "Get-CimInstance Win32_UserProfile | Where-Object SID -eq 'S-1-5-21-1000-2000-3000-1001' | Remove-CimInstance");
        let without = profiles(&setup);
        unheld_profile(&setup, &sid(&setup.name), &setup.name);
        setup.ok("install", true);
        let said = setup.ok("uninstall", false);
        println!("its own: {said}");
        assert_eq!(profiles(&setup), without, "{said}");
        assert!(!folder(&setup.name).exists() && said.contains("removed the profile of the service account"), "{said}");
        assert!(folder(&other).join("file.txt").exists(), "{said}");

        // What the uninstall tells the user to type when Windows still holds a profile.
        let told = ragon_supervisor::service_profile::message("", &other, &Err("held".into())).unwrap();
        powershell_ok(&setup, told.split_once("PowerShell: ").unwrap().1);
        assert!(!folder(&other).exists() && !profiles(&setup).contains(&own_profile(&other)), "{told}");
    }

    /// Tracker #287: the supervisor started by the Task Scheduler.
    #[test]
    #[ignore = "makes and removes a scheduled task: needs an administrator"]
    fn a_scheduled_task_brings_a_killed_engine_back_and_status_says_so() {
        let setup = Setup::new("task", |s| {
            let _ = powershell(s, "Stop-ScheduledTask -TaskName $env:DRILL_NAME; Unregister-ScheduledTask -TaskName $env:DRILL_NAME -Confirm:$false");
        });
        powershell_ok(
            &setup,
            "$action = New-ScheduledTaskAction -Execute $env:DRILL_EXE -Argument $env:DRILL_ARGS; \
             Register-ScheduledTask -TaskName $env:DRILL_NAME -Action $action -User 'SYSTEM' | Out-Null; \
             Start-ScheduledTask -TaskName $env:DRILL_NAME",
        );
        killed_engine_comes_back(&setup.state(), None, || setup.run("status", false));
        let state = powershell_ok(&setup, "(Get-ScheduledTask -TaskName $env:DRILL_NAME).State");
        assert_eq!(state, "Running", "the supervisor did not run as the task");
        // Ending the task ends the supervisor, and the engine with it (its Job Object).
        powershell_ok(&setup, "Stop-ScheduledTask -TaskName $env:DRILL_NAME");
        setup.gone();
        powershell_ok(&setup, "Unregister-ScheduledTask -TaskName $env:DRILL_NAME -Confirm:$false");
        assert!(!powershell(&setup, "Get-ScheduledTask -TaskName $env:DRILL_NAME").status.success(), "the task is still registered");
    }
}

#[test]
fn a_refusing_engine_is_not_restarted() {
    let dir = state_dir("refuse");
    let port = free_port();
    let mut sup = run_supervisor(&dir, port, &["--refuse"]);
    wait_until(20, "refused", || field(&dir, "state").as_deref() == Some("refused"));
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(field(&dir, "state").as_deref(), Some("refused"));
    assert_eq!(field(&dir, "restarts").as_deref(), Some("0"));
    assert_eq!(field(&dir, "last_exit").as_deref(), Some("3"));
    std::fs::write(dir.join("stop"), "stop\n").unwrap();
    assert!(sup.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Windows: the supervisor is killed outright (TerminateProcess, no stop request) and the engine,
/// in the supervisor's Job Object, dies with it.
/// Tracker #181: an engine without a container that prints the prompt, the code and the file of the
/// shared vectors. With telemetry on no file of the node has a word of them, across a restart of the
/// engine, and engine.log has the size of each line; off, the default, engine.log is the text.
#[test]
fn what_the_engine_prints_is_kept_as_sizes_while_telemetry_is_on() {
    const TEXT: &str = "O-A1 synthetic prompt marigold O-A1 synthetic code maple O-A1 synthetic file sequoia";
    fn files(dir: &Path) -> Vec<(PathBuf, String)> {
        let entries = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path());
        entries
            .flat_map(|path| match path.is_dir() {
                true => files(&path),
                false => vec![(path.clone(), String::from_utf8_lossy(&std::fs::read(&path).unwrap_or_default()).into_owned())],
            })
            .collect()
    }
    for on in [true, false] {
        // Short: the writer's sockets are below it, and a socket's path has a limit.
        let root = std::env::temp_dir().join(format!("rse-{on}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("node");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(root.join("config.toml"), format!("[features]\ntelemetry = {on}\n")).unwrap();
        let port = free_port();
        // Tracker #2573: a busy machine can cost the drill one engine start more than its one kill
        // (an engine that ends by itself, or misses its probes, is started again). This file makes
        // that start on purpose: the engine after the kill prints its lines and then fails.
        let once = root.join("fail-once");
        let once_arg = once.to_string_lossy().into_owned();
        let mut command = Command::new(SUPERVISOR);
        command
            .args(["server", "run", "--state-dir"])
            .arg(&dir)
            .args(["--port", &port.to_string()])
            .args(engine_args(port, &["--print", TEXT, "--fail-once", &once_arg]))
            .env("CODEX_HOME", &root)
            .env("XDG_STATE_HOME", root.join("s"))
            .env("LOCALAPPDATA", root.join("s"));
        let mut sup = Supervisor::spawn(&mut command, &dir);
        let show = || {
            ["status.txt", "supervisor.log", "engine.log"]
                .map(|name| format!("\n--- {name}\n{}", std::fs::read_to_string(dir.join(name)).unwrap_or_default()))
                .concat()
        };
        wait_until_or(30, "healthy", show, || healthy_pid(&dir).is_some());
        let first = healthy_pid(&dir).unwrap();
        std::fs::write(&once, b"").unwrap();
        kill_pid(first);
        wait_until_or(30, "an engine after the kill", show, || healthy_pid(&dir).is_some_and(|pid| pid != first));
        assert!(!once.exists(), "no start failed on purpose");
        let log = || std::fs::read_to_string(dir.join("engine.log")).unwrap_or_default();
        let line = format!("child output bytes={}", "out ".len() + TEXT.len());
        let kept = if on { line.as_str() } else { TEXT };
        // One line on each of two streams for every engine start: the first, the one that failed,
        // and each one after it that the supervisor made.
        let starts = || field(&dir, "restarts").and_then(|n| n.parse::<usize>().ok()).map(|n| n + 1);
        wait_until_or(10, "a line per stream of every engine start", show, || {
            starts().is_some_and(|n| n >= 3 && log().matches(kept).count() == 2 * n)
        });
        std::fs::write(dir.join("stop"), b"").unwrap();
        wait_until_or(15, "the supervisor's end", show, || sup.try_wait().unwrap().is_some());
        for (path, text) in files(&root) {
            for word in ["marigold", "maple", "sequoia"] {
                let own = !on && path.ends_with("engine.log");
                assert_eq!(text.contains(word), own, "{word} in {}: {text}", path.display());
            }
        }
        assert_eq!(log().contains("child output bytes="), on, "{}", log());
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(windows)]
#[test]
fn a_killed_supervisor_takes_the_engine_with_it() {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

    let dir = state_dir("supkill");
    let port = free_port();
    let mut sup = run_supervisor(&dir, port, &[]);
    wait_until(30, "healthy engine", || healthy_pid(&dir).is_some());
    let engine = healthy_pid(&dir).unwrap();
    // SAFETY: plain Win32 calls on a pid we own; the handle is closed below.
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, engine) };
    assert_ne!(handle, 0, "engine {engine} not found");
    sup.kill().unwrap(); // TerminateProcess
    sup.wait().unwrap();
    let waited = unsafe { WaitForSingleObject(handle, 10_000) };
    unsafe { CloseHandle(handle) };
    assert_eq!(waited, WAIT_OBJECT_0, "the engine outlived the supervisor");
    let probe = ragon_supervisor::probe::HttpProbe::models("127.0.0.1", port);
    assert_eq!(probe.status_code(), None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A drill that fails half way drops the supervisor it started: it and its engine stop with it.
#[cfg(unix)]
#[test]
fn a_failed_drill_leaves_no_supervisor_or_engine_behind() {
    let dir = state_dir("failed");
    let port = free_port();
    let mut pids = Vec::new();
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let sup = run_supervisor(&dir, port, &[]);
        wait_until(30, "healthy engine", || healthy_pid(&dir).is_some());
        pids = vec![sup.id(), healthy_pid(&dir).unwrap()];
        panic!("the drill fails here");
    }));
    assert!(failed.is_err());
    let left: Vec<u32> = pids.iter().copied().filter(|&pid| alive(pid)).collect();
    for &pid in &left {
        kill_pid(pid);
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(pids.len(), 2, "the drill never got its engine");
    assert!(left.is_empty(), "left running after a failed drill (supervisor and engine were {pids:?}): {left:?}");
}

/// True while a process with this pid exists (Unix: `kill -0`).
#[cfg(unix)]
fn alive(pid: u32) -> bool {
    Command::new("kill").args(["-0", &pid.to_string()]).output().unwrap().status.success()
}

/// macOS: the supervisor is killed outright (SIGKILL, no stop request) and the engine, in a
/// process group of its own, is killed by its guard. Runs as a normal user.
#[cfg(target_os = "macos")]
#[test]
fn a_killed_supervisor_takes_the_engine_with_it() {
    let dir = state_dir("supkill");
    let port = free_port();
    let mut sup = run_supervisor(&dir, port, &[]);
    wait_until(30, "healthy engine", || healthy_pid(&dir).is_some());
    let engine = healthy_pid(&dir).unwrap();
    assert!(alive(engine));
    kill_pid(sup.id()); // SIGKILL
    sup.wait().unwrap();
    wait_until(10, "the engine to die with the supervisor", || !alive(engine));
    let probe = ragon_supervisor::probe::HttpProbe::models("127.0.0.1", port);
    assert_eq!(probe.status_code(), None);
    // The killed supervisor left a status file that says running; `status` calls it stale soon.
    let _ = std::fs::remove_dir_all(&dir);
}

/// Real launchd drill, opt-in on a Mac with a login session for the test user.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "registers a temporary job in the current user's launchd domain"]
fn user_launchagent_starts_and_removes_the_stand_in() {
    use ragon_supervisor::macos_launchd::{Daemon, Kind, domain, parse_print_pid, plist, service_target};

    fn launchctl(args: &[&str]) -> Output {
        Command::new("/bin/launchctl").args(args).output().unwrap()
    }

    struct Job {
        home: PathBuf,
        target: String,
        registered: bool,
    }

    impl Drop for Job {
        fn drop(&mut self) {
            if self.registered {
                let _ = launchctl(&["bootout", &self.target]);
            }
            if std::thread::panicking() {
                eprintln!("{}", std::fs::read_to_string(self.home.join("launchd.log")).unwrap_or_default());
            }
            let _ = std::fs::remove_dir_all(&self.home);
        }
    }

    let uid = Command::new("/usr/bin/id").arg("-u").output().unwrap();
    assert!(uid.status.success());
    let uid: u32 = String::from_utf8_lossy(&uid.stdout).trim().parse().unwrap();
    assert_ne!(uid, 0, "run the LaunchAgent drill as a regular user");
    let kind = Kind::Agent(uid);
    let domain = domain(kind);
    let session = launchctl(&["print", &domain]);
    assert!(session.status.success(), "the test user needs its own Aqua session: {session:?}");

    let temp = Command::new("/usr/bin/mktemp")
        .args(["-d", "/private/tmp/ragon-launchagent-XXXXXXXX"])
        .output()
        .unwrap();
    assert!(temp.status.success(), "mktemp: {}", String::from_utf8_lossy(&temp.stderr));
    let home = PathBuf::from(String::from_utf8_lossy(&temp.stdout).trim());
    let name = drill_service_name(&home);
    let launcher = std::env::var("RAGON_LAUNCHAGENT_TEST_LAUNCHER").expect("absolute path to the freshly built ragon launcher");
    assert!(Path::new(&launcher).is_absolute());
    let mut job = Job {
        home,
        target: service_target(kind, &name),
        registered: false,
    };
    assert_eq!(launchctl(&["print", &job.target]).status.code(), Some(113), "test label must be absent");
    let home = job.home.to_str().unwrap();
    let port = free_port();
    let port_text = port.to_string();
    let common = ["--name", &name, "--state-dir", home, "--host", "127.0.0.1", "--port", &port_text];
    let status = || Command::new(&launcher).env("HOME", home).args(["server", "status"]).args(common).output().unwrap();
    let mut args = vec![launcher.clone(), "server".into(), "run".into()];
    args.extend(common.map(String::from));
    args.extend(engine_args(port, &[]));

    let mut agent = Daemon::agent(&name, args, home);
    agent.home = Some(home.to_string());
    let path = job.home.join(format!("{}.plist", agent.label));
    std::fs::write(&path, plist(&agent)).unwrap();
    job.registered = true;
    eprintln!("LaunchAgent test target: {}", job.target);
    let loaded = launchctl(&["bootstrap", &domain, path.to_str().unwrap()]);
    assert!(loaded.status.success(), "{loaded:?}");

    wait_until(30, "stand-in health through server status", || status().status.code() == Some(0));
    let healthy = status();
    let healthy_text = String::from_utf8_lossy(&healthy.stdout);
    assert!(healthy_text.lines().any(|line| line == "probe: ok"), "{healthy_text}");
    let supervisor: u32 = field(&job.home, "supervisor_pid").unwrap().parse().unwrap();
    let registration = launchctl(&["print", &job.target]);
    assert!(registration.status.success(), "{registration:?}");
    assert_eq!(parse_print_pid(&String::from_utf8_lossy(&registration.stdout)), Some(supervisor));
    let first = healthy_pid(&job.home).expect("first healthy stand-in pid");
    kill_pid(first);
    wait_until(5, "server status exit 3 after killing the stand-in", || status().status.code() == Some(3));
    wait_until(30, "healthy replacement stand-in", || {
        healthy_pid(&job.home).is_some_and(|pid| pid != first) && status().status.code() == Some(0)
    });
    let replacement = healthy_pid(&job.home).unwrap();

    let removed = launchctl(&["bootout", &job.target]);
    assert!(removed.status.success(), "{removed:?}");
    wait_until(15, "registration, supervisor and replacement stand-in to disappear", || {
        launchctl(&["print", &job.target]).status.code() == Some(113)
            && !alive(supervisor)
            && !alive(first)
            && !alive(replacement)
    });
    job.registered = false;
    assert_eq!(status().status.code(), Some(3));
    eprintln!("LaunchAgent registered, status 0 -> 3 -> 0; bootout removed registration and child, status 3");
}

/// `--host`: the server is started on a second loopback address, and `status` probes that address,
/// not the default one.
#[cfg(not(target_os = "macos"))] // macOS has no 127.0.0.2 unless root adds it.
#[test]
fn server_start_and_status_use_the_host_that_was_typed() {
    let dir = state_dir("host");
    let port = free_port();
    let _stop = Stop(&dir, port);
    let mut command = server_command(&dir, port, &["start", "--wait", "20", "--host", "127.0.0.2"]);
    command.args(engine_args(port, &["--host", "127.0.0.2"]));
    let out = command.output().unwrap();
    assert!(out.status.success(), "start --host 127.0.0.2: {}", String::from_utf8_lossy(&out.stderr));
    let out = server(&dir, port, &["status", "--host", "127.0.0.2"], false);
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains(&format!("\nurl: http://127.0.0.2:{port}/v1/models\nprobe: ok\n")), "{text}");
}

/// `--start-timeout`: an engine that does not answer within it is killed and reported.
#[test]
fn an_engine_that_never_answers_is_given_up_after_the_start_timeout() {
    let dir = state_dir("starttimeout");
    let port = free_port();
    // The stand-in does not listen while this file is there.
    let hold = dir.join("hold");
    std::fs::write(&hold, "hold\n").unwrap();
    let _stop = Stop(&dir, port);
    let mut command = server_command(&dir, port, &["start", "--wait", "5", "--start-timeout", "1"]);
    command.args(engine_args(port, &["--hold-file", hold.to_str().unwrap()]));
    let out = command.output().unwrap();
    // `start` exits 0 while the supervisor runs; what it prints must not call the engine healthy.
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!text.contains("\nstate: healthy\n"), "{text}");
    wait_until_or(
        10,
        "the start timeout",
        || std::fs::read_to_string(dir.join("status.txt")).unwrap_or_default(),
        || field(&dir, "last_error").as_deref() == Some("start timeout: the engine never answered the probe"),
    );
}

/// `program` for a drill's own set-up: none of the account's Git settings or `GIT_*` variables
/// reach it or what it starts (tracker #4043). Its home is a folder that does not exist, so no
/// `git/ignore` or `git/attributes` is read either (tracker #4342).
fn isolated(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    let nowhere = std::env::temp_dir().join(format!("ragon-supervisor-no-home-{}", std::process::id()));
    command.env("HOME", &nowhere).env("USERPROFILE", &nowhere).env_remove("XDG_CONFIG_HOME");
    command.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1");
    command
}

/// Tracker #4342: what Git reads without being told, `git/ignore` in the account's settings folder,
/// reached the drills' own repositories, and `git add` then refused a file the drill needs.
#[test]
fn a_drills_git_reads_no_ignore_file_of_the_account() {
    const REPOSITORY: &str = "RAGON_DRILL_TEST_REPOSITORY";
    if let Some(repository) = std::env::var_os(REPOSITORY).map(PathBuf::from) {
        for words in [&["init", "-q"][..], &["add", "README"]] {
            let out = isolated("git").args(words).current_dir(&repository).output().unwrap();
            assert!(out.status.success(), "git {words:?}: {}", String::from_utf8_lossy(&out.stderr));
        }
        println!("README was added");
        return;
    }
    let mut wrong = Vec::new();
    for case in ["XDG_CONFIG_HOME", "HOME"] {
        let dir = state_dir(&format!("account-ignore-{case}"));
        let (account, repository) = (dir.join("account"), dir.join("repository"));
        let settings = if case == "HOME" { account.join(".config") } else { account.join("settings") };
        std::fs::create_dir_all(settings.join("git")).unwrap();
        std::fs::create_dir_all(&repository).unwrap();
        std::fs::write(settings.join("git/ignore"), "README\n").unwrap();
        std::fs::write(repository.join("README"), "demo\n").unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", "a_drills_git_reads_no_ignore_file_of_the_account", "--nocapture"]);
        child.env(REPOSITORY, &repository).env("HOME", &account).env_remove("XDG_CONFIG_HOME");
        if case == "XDG_CONFIG_HOME" {
            child.env("XDG_CONFIG_HOME", &settings);
        }
        let out = child.output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        if !out.status.success() || !said.contains("README was added") {
            wrong.push(format!("{case}: {said}{}", String::from_utf8_lossy(&out.stderr)));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The Mac job drill again, from an account whose Git would sign every commit with a program that
/// fails (tracker #4043).
#[cfg(target_os = "macos")]
#[test]
fn server_job_drill_ignores_the_account_git_configuration() {
    let dir = state_dir("macjob-account");
    let config = dir.join("account.gitconfig");
    std::fs::write(&config, "[commit]\n\tgpgsign = true\n[gpg]\n\tprogram = /usr/bin/false\n").unwrap();
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "server_job_submits_runs_reads_and_cancels_on_a_mac"])
        .env("GIT_CONFIG_GLOBAL", &config)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `server job` on a Mac: a job is submitted, run, read and another one cancelled (job_drills.rs
/// is compiled out there). `RAGON_JOB_TEST_LAUNCHER` names a built `ragon` to go through instead;
/// under `RAGON_RELEASE_GATE` it must, or the launcher's Mac dispatch would go unrun.
#[cfg(target_os = "macos")]
#[test]
fn server_job_submits_runs_reads_and_cancels_on_a_mac() {
    use std::io::Write as _;
    use std::process::Stdio;

    let ragon = std::env::var("RAGON_JOB_TEST_LAUNCHER").unwrap_or_else(|_| {
        let gated = std::env::var_os("RAGON_RELEASE_GATE").is_some();
        assert!(!gated, "the release gate runs this through the built ragon: set RAGON_JOB_TEST_LAUNCHER");
        SUPERVISOR.to_string()
    });
    let dir = state_dir("macjob");
    let git = |at: &Path, args: &[&str]| {
        let out = isolated("git")
            .args(["-c", "user.name=drill", "-c", "user.email=drill@example.invalid"])
            .args(args)
            .current_dir(at)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let work = dir.join("work");
    let jobs = dir.join("jobs");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(jobs.join("repos")).unwrap();
    git(&work, &["init", "-q"]);
    std::fs::write(work.join("README"), "demo\n").unwrap();
    git(&work, &["add", "README"]);
    git(&work, &["commit", "-q", "-m", "init"]);
    let commit = git(&work, &["rev-parse", "HEAD"]);
    git(&dir, &["clone", "-q", "--bare", "work", "jobs/repos/demo.git"]);

    let job = |words: &[&str], stdin: &str| {
        let mut child = isolated(&ragon)
            .args(["server", "job"])
            .args(words)
            .arg("--jobs-dir")
            .arg(&jobs)
            .env("HOME", &dir)
            .env("USERPROFILE", &dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "server job {words:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let submit = |id: &str| {
        let request = format!(
            r#"{{"id": "{id}", "repo": "demo", "commit": "{commit}", "command": ["/bin/echo", "drill-job-output"], "memory": "1G"}}"#
        );
        job(&["submit"], &request)
    };
    let status = |id: &str| {
        let text = job(&["status", id], "");
        ragon_supervisor::json::parse(&text).unwrap().get("status").and_then(|v| v.as_str().map(str::to_owned)).unwrap()
    };

    let (first, second) = ("20261125-2000-0a1", "20261125-2000-0a2");
    submit(first);
    assert_eq!(status(first), "queued");
    // Without the sandbox, which has its own drill (mac_sandbox.rs).
    job(&["runner", "--once", "--sandbox", "none"], "");
    assert_eq!(status(first), "done");
    let log = job(&["logs", first], "");
    assert!(log.contains("drill-job-output"), "the job's output is not in its log: {log:?}");

    submit(second);
    job(&["cancel", second], "");
    assert_eq!(status(second), "cancelled");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Real LaunchDaemon drill: `server stop` unloads an installed service and it stays stopped.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "installs a temporary LaunchDaemon: needs passwordless sudo"]
fn server_stop_unloads_an_installed_launchd_service() {
    use ragon_supervisor::macos_launchd::{Daemon, Kind, parse_print_pid, plist, plist_path, service_target};

    fn sudo(args: &[&str]) -> Output {
        Command::new("/usr/bin/sudo").arg("-n").args(args).output().unwrap()
    }

    struct Installed {
        dir: PathBuf,
        target: String,
        plist: String,
    }

    impl Drop for Installed {
        fn drop(&mut self) {
            let _ = sudo(&["/bin/launchctl", "bootout", &self.target]);
            let _ = sudo(&["/bin/rm", "-f", &self.plist]);
            let _ = sudo(&["/bin/rm", "-rf", self.dir.to_str().unwrap()]);
        }
    }

    let user = Command::new("/usr/bin/id").arg("-un").output().unwrap();
    let user = String::from_utf8_lossy(&user.stdout).trim().to_string();
    // Not under the per-user temporary folder, which a system daemon may not reach.
    let dir = PathBuf::from(format!("/private/tmp/ragon-daemon-stop-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let name = drill_service_name(&dir);
    let port = free_port();
    let port_text = port.to_string();
    let state = dir.to_str().unwrap();
    let common = ["--name", &name, "--state-dir", state, "--port", &port_text];
    let mut words = vec![SUPERVISOR.to_string(), "server".into(), "run".into()];
    words.extend(common.map(String::from));
    words.extend(engine_args(port, &[]));
    let daemon = Daemon { user_name: user, ..Daemon::new(&name, words, state) };
    let staged = dir.join("staged.plist");
    std::fs::write(&staged, plist(&daemon)).unwrap();
    let installed = Installed {
        dir: dir.clone(),
        target: service_target(Kind::Daemon, &name),
        plist: plist_path(Kind::Daemon, &name).display().to_string(),
    };
    let print = || Command::new("/bin/launchctl").args(["print", &installed.target]).output().unwrap();
    assert_eq!(print().status.code(), Some(113), "the drill's label must be absent");
    let put = sudo(&["/usr/bin/install", "-o", "root", "-g", "wheel", "-m", "644", staged.to_str().unwrap(), &installed.plist]);
    assert!(put.status.success(), "{put:?}");
    let loaded = sudo(&["/bin/launchctl", "bootstrap", "system", &installed.plist]);
    assert!(loaded.status.success(), "{loaded:?}");
    wait_until(30, "the installed service's healthy engine", || healthy_pid(&dir).is_some());
    let engine = healthy_pid(&dir).unwrap();
    let supervisor = parse_print_pid(&String::from_utf8_lossy(&print().stdout)).unwrap();

    let mut stop = vec![SUPERVISOR, "server", "stop"];
    stop.extend(common);
    let out = sudo(&stop);
    assert!(out.status.success(), "server stop: {}", String::from_utf8_lossy(&out.stderr));

    assert_eq!(print().status.code(), Some(113), "launchd still has the service after `server stop`");
    assert!(!alive(supervisor) && !alive(engine), "supervisor {supervisor} or engine {engine} still runs");
    let status = server_command(&dir, port, &["status"]).output().unwrap();
    assert_eq!(status.status.code(), Some(3), "{}", String::from_utf8_lossy(&status.stdout));
}

/// Unix: SIGTERM (launchd's stop) is a clean stop: the engine first, then exit 0.
#[cfg(unix)]
#[test]
fn a_terminated_supervisor_stops_the_engine_and_exits_cleanly() {
    let dir = state_dir("sigterm");
    let port = free_port();
    let mut sup = run_supervisor(&dir, port, &[]);
    wait_until(30, "healthy engine", || healthy_pid(&dir).is_some());
    let engine = healthy_pid(&dir).unwrap();
    let sent = Command::new("kill").args(["-TERM", &sup.id().to_string()]).status().unwrap();
    assert!(sent.success());
    let status = sup.wait().unwrap();
    assert!(status.success(), "the supervisor exited with {status:?}");
    assert!(!alive(engine), "the engine outlived a clean stop");
    assert_eq!(field(&dir, "state").as_deref(), Some("stopped"));
    assert_eq!(field(&dir, "supervisor_pid").as_deref(), Some("none"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The local telemetry store runs under the supervisor exactly while the switch is on: a producer's
/// record is stored, a clean stop takes the endpoints away, and off makes nothing.
#[cfg(unix)]
#[test]
fn the_supervisor_runs_the_telemetry_store_only_while_it_is_switched_on() {
    use ragon_log::telemetry::{Operation, Producer, Record, Severity};
    for on in [true, false] {
        // Not state_dir: a macOS temporary folder (/var/folders/...) makes the sockets' paths longer
        // than a Unix socket's name may be (104 bytes there), and the writer rightly does not start.
        let dir = PathBuf::from(format!("/tmp/ragon-tel-{on}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let port = free_port();
        std::fs::write(dir.join("config.toml"), format!("[features]\ntelemetry = {on}\n")).unwrap();
        let mut command = Command::new(SUPERVISOR);
        command
            .args(["server", "run", "--state-dir"])
            .arg(&dir)
            .args(["--port", &port.to_string()])
            .args(engine_args(port, &[]))
            .env("CODEX_HOME", &dir)
            .env("XDG_STATE_HOME", &dir);
        let mut sup = Supervisor::spawn(&mut command, &dir);
        wait_until(30, "healthy engine", || healthy_pid(&dir).is_some());
        let place = dir.join("dreamference/logs/telemetry");
        if on {
            wait_until(10, "the store's endpoint", || place.join("engine.sock").exists());
        }
        assert_eq!(place.exists(), on);
        // The stand-in runs without --telemetry, like the engines of the Mac and Windows nodes.
        let log = std::fs::read_to_string(dir.join("supervisor.log")).unwrap_or_default();
        let said = log.matches("telemetry: the engine runs without --telemetry").count();
        assert_eq!(said, usize::from(on), "{log}");
        let producer = Producer::start(on, "engine", &place).unwrap();
        let event = Record::event(Operation::registered("engine", "engine.request").unwrap(), Severity::Info, 1);
        assert_eq!(producer.emit(&event), on);
        assert!(producer.flush(Duration::from_secs(10)));
        assert!(Command::new("kill").args(["-TERM", &sup.id().to_string()]).status().unwrap().success());
        assert!(sup.wait().unwrap().success());
        if on {
            assert!(!place.join("engine.sock").exists());
            let counters = std::fs::read_to_string(place.join("counters.json")).unwrap();
            assert!(counters.contains("\"written\":1"), "{counters}");
        } else {
            assert!(!dir.join("dreamference").exists());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The node's hooks, recorded: one sidecar (a second stand-in, as `ragon web --lan` on a Mac) and
/// every state the supervisor reports.
#[cfg(unix)]
struct Recorder {
    sidecar: Vec<String>,
    states: std::sync::Arc<std::sync::Mutex<Vec<(String, bool)>>>,
}

#[cfg(unix)]
impl ragon_supervisor::cli::NodeHooks for Recorder {
    fn sidecars(&self) -> Vec<(String, Vec<String>)> {
        vec![("web".to_string(), self.sidecar.clone())]
    }
    fn on_state(&mut self, state: &str, admitting: bool) {
        self.states.lock().unwrap().push((state.to_string(), admitting));
    }
}

/// Hooks that ask for the engine at the port in `port` (0: where its command line says).
struct Moves {
    port: std::sync::Arc<std::sync::atomic::AtomicU16>,
    followed: std::sync::Arc<std::sync::Mutex<Vec<bool>>>,
}

impl ragon_supervisor::cli::NodeHooks for Moves {
    fn engine_port(&mut self) -> Option<u16> {
        Some(self.port.load(std::sync::atomic::Ordering::SeqCst)).filter(|port| *port != 0)
    }
    fn follow_ports(&mut self, moved: bool) {
        let mut followed = self.followed.lock().unwrap();
        if followed.last() != Some(&moved) {
            followed.push(moved);
        }
    }
}

/// A node that becomes a member of a cluster: its engine starts again on a port of this machine
/// alone, and goes back to its public one when the node leaves.
#[test]
fn the_engine_moves_to_the_port_its_hooks_name_and_back() {
    use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
    use std::sync::{Arc, Mutex};
    let dir = state_dir("moves");
    let (public, private) = (free_port(), free_port());
    let mut args: Vec<String> = ["run", "--state-dir", &dir.display().to_string(), "--port", &public.to_string()].map(String::from).to_vec();
    args.extend(engine_args(public, &["--host", "0.0.0.0"]));
    let opts = ragon_supervisor::cli::parse(&args).unwrap();
    let (port, followed, stop) = (Arc::new(AtomicU16::new(0)), Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicBool::new(false)));
    let mut hooks = Moves { port: port.clone(), followed: followed.clone() };
    let thread_stop = stop.clone();
    let runner = std::thread::spawn(move || ragon_supervisor::cli::supervise_with(&opts, &thread_stop, &mut hooks));
    let open = |port: u16| std::net::TcpStream::connect(("127.0.0.1", port)).is_ok();

    let told = |states: &[bool]| *followed.lock().unwrap() == states;
    wait_until(30, "the engine at its public port", || open(public) && told(&[false]));
    assert!(!open(private));
    port.store(private, Ordering::SeqCst);
    wait_until(30, "the engine at the private port", || open(private) && !open(public) && told(&[false, true]));
    port.store(0, Ordering::SeqCst);
    wait_until(30, "the engine back at its public port", || open(public) && !open(private) && told(&[false, true, false]));

    stop.store(true, Ordering::SeqCst);
    assert_eq!(runner.join().unwrap(), 0);
    assert_eq!(*followed.lock().unwrap(), [false, true, false]);
    let log = std::fs::read_to_string(dir.join("supervisor.log")).unwrap();
    assert!(log.contains("follows a primary now") && log.contains("follows no primary any more"), "{log}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Hooks that know their release, or do not.
struct Released(Option<&'static str>);

impl ragon_supervisor::cli::NodeHooks for Released {
    fn release(&self) -> Option<&str> {
        self.0
    }
}

/// What the engine answers at the version route of the model port, again after it was killed and
/// started a second time.
fn version_answers(release: Option<&'static str>) -> [String; 2] {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = state_dir(if release.is_some() { "release" } else { "no-release" });
    let port = free_port();
    let mut args = ["run", "--state-dir", &dir.display().to_string(), "--port", &port.to_string()].map(String::from).to_vec();
    args.extend(engine_args(port, &[]));
    let opts = ragon_supervisor::cli::parse(&args).unwrap();
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    let runner = std::thread::spawn(move || ragon_supervisor::cli::supervise_with(&opts, &thread_stop, &mut Released(release)));
    let ask = |path: &str| -> Option<String> {
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
        write!(stream, "GET {path} HTTP/1.1\r\nHost: node\r\n\r\n").ok()?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer).ok()?;
        answer.split_once("\r\n\r\n").map(|(_, body)| body.to_string())
    };
    let answers = [(); 2].map(|()| {
        let mut answer = None;
        wait_until(30, "the engine's version answer", || {
            answer = ask("/ragon/v1/version");
            answer.is_some()
        });
        // The engine that answered, as the status names it: under load (a parallel run on Windows)
        // the supervisor starts the next engine at the same port before this loop looks once, and
        // a closed port is then never seen (#3003). A new engine pid is as good a sign as that.
        let mut first = None;
        wait_until(30, "the answering engine's pid in the status", || {
            first = healthy_pid(&dir);
            first.is_some()
        });
        ask("/exit");
        wait_until(30, "the engine to exit", || {
            std::net::TcpStream::connect(("127.0.0.1", port)).is_err() || healthy_pid(&dir).is_some_and(|pid| Some(pid) != first)
        });
        answer.unwrap()
    });
    stop.store(true, Ordering::SeqCst);
    assert_eq!(runner.join().unwrap(), 0);
    let _ = std::fs::remove_dir_all(&dir);
    answers
}

#[test]
fn the_engine_is_told_the_release_at_every_start() {
    assert_eq!(version_answers(Some("0.9.12.1-rc.2")), [r#"{"version":"0.9.12.1-rc.2"}"#; 2]);
}

#[test]
fn the_engine_is_told_no_release_by_a_supervisor_without_one() {
    assert_eq!(version_answers(None), [r#"{"version":null}"#; 2]);
}

/// Hooks that panic once the engine is healthy: a panic in the supervision loop, as the W16 soak's
/// service hit after a sidecar's access violation (12-18).
struct PanicsWhenHealthy;

impl ragon_supervisor::cli::NodeHooks for PanicsWhenHealthy {
    fn on_state(&mut self, state: &str, _admitting: bool) {
        if state == "healthy" {
            panic!("drill: the loop panics with the engine healthy");
        }
    }
}

/// A panic in the loop of a node that runs jobs ends `supervise_with` with the engine stopped and
/// says where in supervisor.log. Before, the thread scope waited for the job runner, which nothing
/// told to stop: the process lived on with every child gone and no status written (W16).
#[test]
fn a_panic_in_the_loop_ends_it_with_the_job_runner_and_is_logged() {
    use std::sync::atomic::AtomicBool;
    let root = state_dir("loop-panic");
    let dir = root.join("node");
    let port = free_port();
    let mut args: Vec<String> = ["run", "--state-dir"].iter().map(|s| s.to_string()).collect();
    args.push(dir.display().to_string());
    args.extend(["--jobs-dir".to_string(), root.join("jobs").display().to_string(), "--port".to_string(), port.to_string()]);
    args.extend(engine_args(port, &[]));
    let opts = ragon_supervisor::cli::parse(&args).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let stop = AtomicBool::new(false);
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            ragon_supervisor::cli::supervise_with(&opts, &stop, &mut PanicsWhenHealthy)
        }));
        let _ = tx.send(ended.is_err());
    });
    let panicked = rx.recv_timeout(Duration::from_secs(60)).expect("supervise_with came back after the panic, not hung");
    assert!(panicked, "the panic reaches the caller (the service exits on it)");
    assert!(field(&dir, "engine_pid").is_some_and(|p| p != "none"), "the engine ran");
    let answers = || std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(500)).is_ok();
    wait_until(10, "the engine stopped with the loop", || !answers());
    let log = std::fs::read_to_string(dir.join("supervisor.log")).unwrap_or_default();
    assert!(
        log.lines().any(|l| l.starts_with("server run: panic in thread ")
            && l.contains("drill: the loop panics with the engine healthy")
            && l.contains("drills.rs:")),
        "{log}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
fn pid_in(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(unix)]
#[test]
fn the_hooks_see_each_state_and_a_killed_sidecar_is_restarted_without_touching_the_engine() {
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};
    let dir = state_dir("hooks");
    let port = free_port();
    let web_port = free_port();
    let web_pid = dir.join("web.pid");
    let mut args: Vec<String> = ["run", "--state-dir"].iter().map(|s| s.to_string()).collect();
    args.push(dir.display().to_string());
    args.extend(["--port".to_string(), port.to_string()]);
    args.extend(engine_args(port, &[]));
    let opts = ragon_supervisor::cli::parse(&args).unwrap();
    let states = Arc::new(Mutex::new(Vec::new()));
    let mut hooks = Recorder {
        sidecar: [STANDIN, "--port", &web_port.to_string(), "--pid-file", &web_pid.display().to_string()]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        states: states.clone(),
    };
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    let runner = std::thread::spawn(move || ragon_supervisor::cli::supervise_with(&opts, &thread_stop, &mut hooks));

    wait_until(30, "a healthy engine", || healthy_pid(&dir).is_some());
    let engine = healthy_pid(&dir).unwrap();
    wait_until(30, "the sidecar's pid file", || pid_in(&web_pid).is_some_and(alive));
    let first = pid_in(&web_pid).unwrap();
    wait_until(10, "the healthy state reported", || states.lock().unwrap().iter().any(|(s, _)| s == "healthy"));
    {
        let seen = states.lock().unwrap();
        assert_eq!(seen[0], ("starting".to_string(), true), "{seen:?}");
        assert!(seen.iter().all(|(_, admitting)| *admitting), "on mains admission stays open: {seen:?}");
    }

    let _ = std::fs::remove_file(&web_pid);
    kill_pid(first);
    wait_until(30, "the sidecar restarted", || pid_in(&web_pid).is_some_and(|p| p != first && alive(p)));
    let second = pid_in(&web_pid).unwrap();
    assert_eq!(healthy_pid(&dir), Some(engine), "a sidecar's restart never touches the engine");

    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(runner.join().unwrap(), 0);
    assert_eq!(states.lock().unwrap().last().cloned(), Some(("stopped".to_string(), false)));
    wait_until(10, "the sidecar stopped", || !alive(second));
    wait_until(10, "the engine stopped", || !alive(engine));
    assert_eq!(field(&dir, "state").as_deref(), Some("stopped"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_canary_passes_against_the_stand_in_and_fails_where_nothing_answers() {
    use ragon_supervisor::canary;
    let port = free_port();
    let mut standin = Command::new(STANDIN).args(["--port", &port.to_string()]).spawn().unwrap();
    wait_until(10, "the stand-in to listen", || std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
    let verdict = canary::run("127.0.0.1", port, Duration::from_secs(10));
    let _ = standin.kill();
    let _ = standin.wait();
    assert!(verdict.is_ok(), "{verdict:?}");
    // Port 1: no drill beside this one can be given it, so nothing answers.
    assert!(canary::run("127.0.0.1", 1, Duration::from_secs(5)).is_err());
}

/// A model copy received by the forced command's code is taken in by the supervising service:
/// copied into `models` beside the state directory while the engine serves, then swapped in with
/// the engine stopped, after which the engine serves again (src/model_inbox.rs).
// The model inbox rides the jobs folder, which the Mac node refuses until its job runner exists.
#[cfg(not(target_os = "macos"))]
#[test]
fn a_model_copy_goes_in_place_and_the_engine_serves_again() {
    use ragon_supervisor::model_inbox::{self, Wanted};
    use sha2::Digest;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let root = state_dir("model-copy");
    let dir = root.join("node");
    let jobs = root.join("jobs");
    let port = free_port();
    let mut args: Vec<String> = ["run", "--state-dir"].iter().map(|s| s.to_string()).collect();
    args.push(dir.display().to_string());
    args.extend(["--jobs-dir".to_string(), jobs.display().to_string(), "--port".to_string(), port.to_string()]);
    args.extend(engine_args(port, &[]));
    let opts = ragon_supervisor::cli::parse(&args).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    let runner = std::thread::spawn(move || ragon_supervisor::cli::supervise(&opts, &thread_stop));
    wait_until(30, "a healthy engine", || healthy_pid(&dir).is_some());
    let first = healthy_pid(&dir).unwrap();

    let weights = b"the weights of the copied model";
    let hash: String = sha2::Sha256::digest(weights).iter().map(|b| format!("{b:02x}")).collect();
    let mut tar = tar::Builder::new(Vec::new());
    let mut blob = tar::Header::new_gnu();
    blob.set_size(weights.len() as u64);
    blob.set_mode(0o644);
    tar.append_data(&mut blob, format!("models--Org--Copied/blobs/{hash}"), &weights[..]).unwrap();
    let mut link = tar::Header::new_gnu();
    link.set_entry_type(tar::EntryType::Symlink);
    link.set_size(0);
    tar.append_link(&mut link, "models--Org--Copied/snapshots/r1/model.safetensors", format!("../../blobs/{hash}")).unwrap();
    let stream = tar.into_inner().unwrap();
    let wanted = [Wanted { repo: "Org/Copied".to_string(), revision: "r1".to_string() }];
    let answer = model_inbox::serve_receive(
        &jobs,
        "copied",
        &weights.len().to_string(),
        Some(&wanted),
        None,
        &stream[..],
        &|p| std::fs::create_dir(p),
        Duration::from_secs(60),
    );
    assert_eq!(answer.code, 0, "{}", answer.line);
    assert!(answer.line.contains("\"folders\":[\"Copied\"]"), "{}", answer.line);
    assert_eq!(std::fs::read(root.join("models").join("Copied").join("model.safetensors")).unwrap(), weights);
    wait_until(30, "the engine serving again", || healthy_pid(&dir).is_some_and(|p| p != first));
    let log = std::fs::read_to_string(dir.join("supervisor.log")).unwrap_or_default();
    assert!(log.contains("1 files (31 bytes) in place"), "{log}");

    stop.store(true, Ordering::SeqCst);
    assert_eq!(runner.join().unwrap(), 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn server_start_refuses_a_half_even_before_it_finishes_loading() {
    let dir = std::env::temp_dir().join(format!("ragon-advisor-start-{}", std::process::id()));
    let advisor = dir.join(".local/share/dreamference/advisor");
    std::fs::create_dir_all(&advisor).unwrap();
    for half in [0, 1, 2] {
        std::fs::write(advisor.join("state.json"), format!(r#"{{"installed":false,"half":{half}}}"#)).unwrap();
        let reply = Command::new(SUPERVISOR)
            .args(["server", "start", "--name", "unused-advisor-test", "--state-dir"])
            .arg(dir.join("node")).env("HOME", &dir).env("USERPROFILE", &dir).output().unwrap();
        assert_eq!(reply.status.code(), Some(1), "{}", String::from_utf8_lossy(&reply.stderr));
        assert!(String::from_utf8_lossy(&reply.stderr).contains("ragon-admin advisor remove"));
        assert!(!dir.join("node").exists());
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn direct_server_commands_preserve_the_advisor_recovery_record() {
    let dir = state_dir("advisor-recovery");
    let advisor = dir.join(".local/share/dreamference/advisor");
    std::fs::create_dir_all(&advisor).unwrap();
    let record = advisor.join("state.json");
    let port = free_port();
    let invoke = |operation| {
        let mut command = server_command(&dir, port, &[operation, "--wait", "10"]);
        command.env("HOME", &dir).env("USERPROFILE", &dir);
        if operation == "start" {
            command.args(engine_args(port, &[]));
        }
        command.output().unwrap()
    };
    for (half, pending) in [("null", false), ("0", true), ("0", false)] {
        let stopping = if pending { r#"["native-model-server"]"# } else { "[]" };
        let text = format!(r#"{{"half":{half},"services_off":["native-model-server"],"stopping":{stopping}}}"#);
        std::fs::write(&record, &text).unwrap();
        let reply = invoke("start");
        if half == "null" {
            assert!(reply.status.success(), "{}", String::from_utf8_lossy(&reply.stderr));
            let again = invoke("start");
            assert!(again.status.success());
            assert!(String::from_utf8_lossy(&again.stdout).contains("already running"));
        } else {
            assert_eq!(reply.status.code(), Some(1));
            assert!(String::from_utf8_lossy(&reply.stderr).contains("advisor remove"));
        }
        assert_eq!(std::fs::read_to_string(&record).unwrap(), text);
        for _ in 0..2 {
            let stop = invoke("stop");
            assert!(stop.status.success(), "{}", String::from_utf8_lossy(&stop.stderr));
            assert!(String::from_utf8_lossy(&stop.stdout).contains("supervisor: stopped"));
            assert_eq!(std::fs::read_to_string(&record).unwrap(), text);
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
