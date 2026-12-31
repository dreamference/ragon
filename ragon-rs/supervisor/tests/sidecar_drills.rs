//! Drills of the sidecar framework (src/fleet.rs, src/sidecar.rs) with the real binaries: the
//! supervisor runs the stand-in engine as its engine and, from a descriptors' folder, the stand-in
//! again as a sidecar (tests/sidecars/standin.json, the example a piece copies). They run on every
//! platform `cargo test` runs on; on Windows they are the bar rows W9 and W11 drills, and the W16
//! access-violation restart on a node that runs jobs.

use ragon_supervisor::fleet::{MEMORY_SAMPLE, SHED_BELOW_BYTES, mib};
use ragon_supervisor::sidecar_run::available_memory;
use std::collections::HashSet;
use std::net::TcpListener;
mod support;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use support::Supervisor;

const SUPERVISOR: &str = env!("CARGO_BIN_EXE_ragon-supervisor");
const STANDIN: &str = env!("CARGO_BIN_EXE_ragon-standin-engine");
const DESCRIPTOR: &str = include_str!("sidecars/standin.json");
const POLICY: &str = include_str!("../sidecars/policy.json");
const PROOF_MEMORY: &str = "RAGON_SUPERVISOR_PROOF_AVAILABLE_BYTES";

static USED_PORTS: LazyLock<Mutex<HashSet<u16>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

fn free_port() -> u16 {
    let mut held = Vec::new();
    let mut used = USED_PORTS.lock().unwrap();
    loop {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        if used.insert(port) {
            return port;
        }
        held.push(listener);
    }
}

struct PortTaken;

/// `<root>/node` (the state directory), `<root>/sidecars` (the descriptors) and the stand-in's data
/// folder; the settings file at `<root>/sidecars.json` moves the stand-in to `port`.
fn layout(name: &str, port: u16, descriptors: &[(&str, String)]) -> (PathBuf, PathBuf) {
    let root = std::env::temp_dir().join(format!("ragon-sidecars-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (state, dir) = (root.join("node"), root.join("sidecars"));
    for d in [&state, &dir] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(dir.join("policy.json"), POLICY).unwrap();
    let mut settings = Vec::new();
    for (id, text) in descriptors {
        std::fs::create_dir_all(root.join(id)).unwrap();
        std::fs::write(dir.join(format!("{id}.json")), text).unwrap();
        settings.push(format!("\"{id}\": {{\"ports\": {{\"http\": {port}}}}}"));
    }
    std::fs::write(root.join("sidecars.json"), format!("{{{}}}", settings.join(", "))).unwrap();
    (state, dir)
}

/// A supervisor whose sidecars write their pids below `<root>`, beside its state folder.
fn spawn(command: &mut Command, state: &Path) -> Supervisor {
    let mut sup = Supervisor::spawn(command, state);
    sup.sidecar_root = state.parent().map(Path::to_path_buf);
    sup
}

fn run(state: &Path, dir: &Path) -> Supervisor {
    run_with(state, dir, &[], None)
}

fn run_with(state: &Path, dir: &Path, extra: &[&str], memory: Option<u64>) -> Supervisor {
    let engine_port = free_port();
    let mut command = Command::new(SUPERVISOR);
    if let Some(bytes) = memory {
        command.env(PROOF_MEMORY, bytes.to_string());
    } else {
        command.env_remove(PROOF_MEMORY);
    }
    command
        .args(["server", "run", "--state-dir"])
        .arg(state)
        .args(["--port", &engine_port.to_string(), "--sidecars-dir"])
        .arg(dir)
        .args(extra)
        .args(["--", STANDIN, "--port", &engine_port.to_string()]);
    spawn(&mut command, state)
}

fn line(state: &Path, id: &str) -> String {
    let text = std::fs::read_to_string(state.join("sidecars.txt")).unwrap_or_default();
    text.lines().find(|l| l.contains(&format!("({id}):"))).unwrap_or_default().to_string()
}

fn port_was_taken(line: &str, want: &str) -> bool {
    !want.contains("refused") && line.contains("refused: port ") && line.contains(" is taken by ")
}

fn wait_ready(state: &Path, id: &str, secs: u64, want: &str) -> Result<String, PortTaken> {
    let until = Instant::now() + Duration::from_secs(secs);
    loop {
        let l = line(state, id);
        if l.contains(want) {
            return Ok(l);
        }
        if port_was_taken(&l, want) {
            return Err(PortTaken);
        }
        assert!(Instant::now() < until, "after {secs} s the line is {l:?}, not {want:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// `sidecars-state.json` once it holds `want`.
fn wait_for_cards(state: &Path, secs: u64, want: &str) -> String {
    let until = Instant::now() + Duration::from_secs(secs);
    loop {
        let cards = std::fs::read_to_string(state.join("sidecars-state.json")).unwrap_or_default();
        if cards.contains(want) {
            return cards;
        }
        assert!(Instant::now() < until, "no {want} within {secs} s: {cards}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wait_for(state: &Path, id: &str, secs: u64, want: &str) -> String {
    let until = Instant::now() + Duration::from_secs(secs);
    loop {
        let l = line(state, id);
        if l.contains(want) {
            return l;
        }
        assert!(Instant::now() < until, "after {secs} s the line is {l:?}, not {want:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn with_free_ports<const N: usize, R>(drill: impl FnMut([u16; N]) -> Result<R, PortTaken>) -> R {
    with_ports(|| std::array::from_fn(|_| free_port()), drill)
}

fn with_ports<const N: usize, R>(
    mut next_ports: impl FnMut() -> [u16; N],
    mut drill: impl FnMut([u16; N]) -> Result<R, PortTaken>,
) -> R {
    for _ in 0..8 {
        if let Ok(done) = drill(next_ports()) {
            return done;
        }
    }
    panic!("could not start sidecar drill without another program taking its port after 8 attempts");
}

fn stop(mut child: Supervisor, state: &Path) {
    std::fs::write(state.join("stop"), b"").unwrap();
    let until = Instant::now() + Duration::from_secs(15);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < until, "the supervisor did not stop");
        std::thread::sleep(Duration::from_millis(100));
    }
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

#[test]
fn proof_memory_below_the_floor_sheds_a_running_sidecar() {
    let bytes = 4 << 30;
    let (sup, state) = with_free_ports(|[port]| {
        let (state, dir) = layout("proof-memory-low", port, &[("standin", DESCRIPTOR.to_string())]);
        let sup = run_with(&state, &dir, &[], Some(bytes));
        wait_ready(&state, "standin", 30, "running")?;
        Ok((sup, state))
    });
    wait_for(&state, "standin", 15, &format!("shed: memory short ({} available)", mib(bytes)));
    stop(sup, &state);
}

#[test]
fn proof_memory_with_headroom_keeps_the_sidecar_running() {
    let (sup, state) = with_free_ports(|[port]| {
        let (state, dir) = layout("proof-memory-high", port, &[("standin", DESCRIPTOR.to_string())]);
        let sup = run_with(&state, &dir, &[], Some(32 << 30));
        wait_ready(&state, "standin", 30, "running")?;
        Ok((sup, state))
    });
    let until = Instant::now() + MEMORY_SAMPLE * 2 + Duration::from_secs(2);
    while Instant::now() < until {
        let status = line(&state, "standin");
        assert!(status.contains("): running"), "{status}");
        std::thread::sleep(Duration::from_millis(100));
    }
    stop(sup, &state);
}

#[test]
fn proof_memory_unset_uses_the_host_reading() {
    let (sup, state) = with_free_ports(|[port]| {
        let (state, dir) = layout("proof-memory-unset", port, &[("standin", DESCRIPTOR.to_string())]);
        let sup = run(&state, &dir);
        wait_ready(&state, "standin", 30, "running")?;
        Ok((sup, state))
    });
    // Observe the host over two fleet samples. A crossing of the threshold can legitimately
    // produce either outcome, depending on when the fleet sampled.
    let mut all_short = true;
    let mut all_plenty_or_unavailable = true;
    let until = Instant::now() + MEMORY_SAMPLE * 2 + Duration::from_secs(2);
    while Instant::now() < until {
        let short = available_memory().is_some_and(|bytes| bytes < SHED_BELOW_BYTES);
        all_short &= short;
        all_plenty_or_unavailable &= !short;
        std::thread::sleep(Duration::from_millis(100));
    }
    let status = line(&state, "standin");
    if all_short {
        assert!(status.contains("shed: memory short"), "{status}");
    }
    if all_plenty_or_unavailable {
        assert!(status.contains("): running"), "{status}");
    }
    stop(sup, &state);
}

/// A stderr that refuses writes (here a pipe nobody reads; on Windows a service's stderr once the
/// console of a sidecar it stopped is gone, the W16 soak) never ends the loop: the sidecar's lines
/// still reach supervisor.log and a killed sidecar comes back, where `eprintln!` used to panic.
#[test]
fn a_stderr_that_refuses_writes_does_not_end_the_loop() {
    let (mut sup, state) = with_free_ports(|[port]| {
        let (state, dir) = layout("deadstderr", port, &[("standin", DESCRIPTOR.to_string())]);
        let engine_port = free_port();
        let mut command = Command::new(SUPERVISOR);
        command
            .args(["server", "run", "--state-dir"])
            .arg(&state)
            .args(["--port", &engine_port.to_string(), "--sidecars-dir"])
            .arg(&dir)
            .args(["--", STANDIN, "--port", &engine_port.to_string()])
            .stderr(std::process::Stdio::piped());
        let mut sup = spawn(&mut command, &state);
        drop(sup.stderr.take());
        wait_ready(&state, "standin", 30, "): running")?;
        Ok((sup, state))
    });
    let pid_file = state.parent().unwrap().join("standin").join("pid");
    let pid: u32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    kill_pid(pid);
    wait_for(&state, "standin", 20, "restarting");
    wait_for(&state, "standin", 30, "): running");
    assert!(sup.try_wait().unwrap().is_none(), "the supervisor ended with its stderr closed");
    let log = std::fs::read_to_string(state.join("supervisor.log")).unwrap();
    assert!(log.contains("server run: sidecar: Stand-in (standin): restarting in 1 s"), "{log}");
    assert!(!log.contains("panic"), "{log}");
    stop(sup, &state);
}

#[test]
fn a_described_sidecar_runs_on_the_set_port_is_restarted_after_a_kill_and_obeys_requests() {
    let (sup, state, port, running) = with_free_ports(|[port]| {
        let (state, dir) = layout("run", port, &[("standin", DESCRIPTOR.to_string())]);
        let sup = run(&state, &dir);
        let running = wait_ready(&state, "standin", 30, "running")?;
        Ok((sup, state, port, running))
    });
    // Then its memory against its share (`, 3 MiB of 256 MiB`), read every 5 s.
    assert!(running.starts_with(&format!("Stand-in (standin): running, port {port}")), "{running}");
    // Its output goes to <data root>/logs/standin.log through the supervisor.
    assert!(state.parent().unwrap().join("logs").is_dir());
    // The supervisor replaces sidecars.txt first: the cards may still be the older snapshot.
    let cards = wait_for_cards(&state, 10, "\"state\": \"running\"");
    assert!(cards.contains("\"id\": \"standin\"") && cards.contains(&format!("\"port\": {port}")), "{cards}");
    assert!(cards.contains("\"state\": \"running\"") && cards.contains("\"pid\": "), "{cards}");
    // `server status` prints it after the engine's lines.
    let out = Command::new(SUPERVISOR).args(["server", "status", "--name", &format!("drill-sidecar-{}", std::process::id()), "--state-dir"]).arg(&state).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("sidecar: Stand-in (standin): running"));
    // Killed, it comes back.
    let pid_file = state.parent().unwrap().join("standin").join("pid");
    let pid: u32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    kill_pid(pid);
    wait_for(&state, "standin", 20, "restarting");
    wait_for(&state, "standin", 30, "running");
    // A stop request holds it; a start request brings it back.
    let request = |verb: &str| {
        let out = Command::new(SUPERVISOR).args(["server", "sidecar", verb, "standin", "--state-dir"]).arg(&state).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    };
    request("stop");
    wait_for(&state, "standin", 10, "stopped (stop request)");
    request("start");
    wait_for(&state, "standin", 30, "running");
    let log = std::fs::read_to_string(state.join("supervisor.log")).unwrap();
    assert!(log.contains("server run: sidecar: Stand-in (standin): stopped (stop request)"), "{log}");
    stop(sup, &state);
    assert!(line(&state, "standin").contains("stopped"));
}

#[test]
fn a_sidecar_whose_port_is_taken_is_refused_with_the_port_and_the_setting() {
    // The listener that takes the port is the one that chose it: no moment where the port is free
    // and another program can bind it first (tracker #4467).
    let holder = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = holder.local_addr().unwrap().port();
    let (state, dir) = layout("taken", port, &[("standin", DESCRIPTOR.to_string())]);
    let sup = run(&state, &dir);
    let refused = wait_for(&state, "standin", 30, "refused");
    assert!(refused.starts_with(&format!("Stand-in (standin): refused: port {port} is taken by ")), "{refused}");
    assert!(refused.ends_with("set sidecars.json: \"standin\".ports.\"http\" to another port"), "{refused}");
    stop(sup, &state);
    drop(holder);
}

#[test]
fn a_sidecar_that_keeps_failing_is_stopped_after_five_and_the_engine_keeps_running() {
    let flaky = DESCRIPTOR
        .replace("\"standin\"", "\"flaky\"")
        .replace("\"--pid-file\", \"{data}/pid\"", "\"--exit-after-ms\", \"200\"");
    let (sup, state, stopped) = with_free_ports(|[port]| {
        let (state, dir) = layout("loop", port, &[("flaky", flaky.clone())]);
        let sup = run(&state, &dir);
        // Backoff 1, 2, 4, 8 s between the five failures.
        let stopped = wait_ready(&state, "flaky", 40, "stopped after 5 failures in 10 min")?;
        Ok((sup, state, stopped))
    });
    assert!(stopped.ends_with("`ragon server sidecar start flaky` tries again"), "{stopped}");
    let status = std::fs::read_to_string(state.join("status.txt")).unwrap();
    assert!(status.contains("state: healthy"), "{status}");
    stop(sup, &state);
}

/// W16 (12-18): on a node that runs jobs, image search yielded to voice, which died of an access
/// violation (0xC0000005) during its first request; the service's loop stopped there with every
/// child gone. Voice is restarted after 1 s, its line says the exit, and status.txt stays fresh.
#[test]
fn an_access_violation_after_an_on_demand_switch_is_restarted_and_the_status_stays_fresh() {
    const ACCESS_VIOLATION: i32 = 0xC000_0005_u32 as i32;
    let on_demand = |id: &str, extra: &str| {
        DESCRIPTOR.replace("\"standin\"", &format!("\"{id}\"")).replace("\"{data}/pid\"", &format!("\"{{data}}/pid\"{extra}"))
    };
    let (sup, state, root, voice_port) = with_free_ports(|[images_port, voice_port]| {
        let (state, dir) = layout(
            "access-violation",
            images_port,
            &[("images", on_demand("images", "")), ("speech", on_demand("speech", &format!(", \"--exit-code\", \"{ACCESS_VIOLATION}\"")))],
        );
        let root = state.parent().unwrap().to_path_buf();
        // Both on demand on every tier, each on its own port.
        let policy = POLICY.replacen("\"sidecars\": {", "\"sidecars\": {\"images\": {\"share_mb\": 512, \"shed_rank\": 1, \"start\": {\"64\": \"on_demand\", \"128\": \"on_demand\"}}, \"speech\": {\"share_mb\": 512, \"shed_rank\": 2, \"start\": {\"64\": \"on_demand\", \"128\": \"on_demand\"}}, ", 1);
        std::fs::write(dir.join("policy.json"), policy).unwrap();
        std::fs::write(root.join("sidecars.json"), format!("{{\"images\": {{\"ports\": {{\"http\": {images_port}}}}}, \"speech\": {{\"ports\": {{\"http\": {voice_port}}}}}}}")).unwrap();
        let jobs = root.join("jobs");
        let sup = run_with(&state, &dir, &["--jobs-dir", &jobs.display().to_string()], None);
        let request = |id: &str| {
            let out = Command::new(SUPERVISOR).args(["server", "sidecar", "start", id, "--state-dir"]).arg(&state).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        wait_ready(&state, "speech", 30, "on demand: not running")?;
        request("images");
        wait_ready(&state, "images", 30, "): running")?;
        request("speech");
        wait_ready(&state, "speech", 30, "): running")?;
        wait_for(&state, "images", 10, "on demand: not running");
        Ok((sup, state, root, voice_port))
    });
    let pid_file = root.join("speech").join("pid");
    let first: u32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    // Its first request ends it with the access violation's code.
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", voice_port)).unwrap();
    use std::io::{Read, Write};
    stream.write_all(b"GET /exit HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    let _ = stream.read_to_end(&mut Vec::new());
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        let again = std::fs::read_to_string(&pid_file).ok().and_then(|p| p.trim().parse::<u32>().ok()).is_some_and(|p| p != first);
        if again && line(&state, "speech").contains("): running") {
            break;
        }
        assert!(Instant::now() < until, "speech not back: {}", line(&state, "speech"));
        std::thread::sleep(Duration::from_millis(100));
    }
    let code = if cfg!(windows) { ACCESS_VIOLATION } else { ACCESS_VIOLATION & 0xff };
    let log = std::fs::read_to_string(state.join("supervisor.log")).unwrap();
    assert!(log.contains(&format!("Stand-in (speech): restarting in 1 s (exit {code})")), "{log}");
    // The loop goes on: status.txt is written again with the supervisor's pid.
    let updated = |key: &str| {
        let text = std::fs::read_to_string(state.join("status.txt")).unwrap_or_default();
        text.lines().find_map(|l| l.strip_prefix(&format!("{key}: ")).map(str::to_string)).unwrap_or_default()
    };
    let before = updated("updated");
    let until = Instant::now() + Duration::from_secs(10);
    while updated("updated") == before {
        assert!(Instant::now() < until, "status.txt not written since {before}");
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(updated("supervisor_pid"), sup.id().to_string());
    assert_eq!(updated("state"), "healthy");
    stop(sup, &state);
}

/// The node update's health wait (`ragon-node-package`'s `NodeProbe`) against the real supervisor:
/// it reads the `sidecars-state.json` the supervisor wrote and sends `server sidecar start <id>
/// --state-dir <dir>` through the supervisor binary itself. If the request's arguments or the
/// state file's schema drift from this crate, the wait never sees the on-demand sidecar run.
#[test]
fn the_node_updates_health_wait_brings_an_on_demand_sidecar_up_through_the_real_supervisor() {
    use ragon_node_package::health::{NodeProbe, wait_healthy};
    let (sup, state, healthy, line) = with_free_ports(|[port]| {
        let (state, dir) = layout("node-probe", port, &[("images", DESCRIPTOR.replace("\"standin\"", "\"images\""))]);
        let policy = POLICY.replacen(
            "\"sidecars\": {",
            "\"sidecars\": {\"images\": {\"share_mb\": 512, \"shed_rank\": 1, \"start\": {\"64\": \"on_demand\", \"128\": \"on_demand\"}}, ",
            1,
        );
        std::fs::write(dir.join("policy.json"), policy).unwrap();
        let since = std::time::SystemTime::now();
        let sup = run(&state, &dir);
        wait_ready(&state, "images", 30, "on demand: not running")?;
        let mut probe = NodeProbe::new(&state, Path::new(SUPERVISOR));
        probe.interval = Duration::from_millis(200);
        let healthy = wait_healthy(&probe, &["images".to_string()], since, Duration::from_secs(60));
        let current = line(&state, "images");
        if healthy.is_err() && port_was_taken(&current, "running") {
            return Err(PortTaken);
        }
        Ok((sup, state, healthy, current))
    });
    stop(sup, &state);
    healthy.unwrap();
    assert!(line.contains("): running"), "{line}");
}

fn process_alive(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        Command::new("kill").args(["-0", &pid.to_string()]).status().is_ok_and(|s| s.success())
    }
    #[cfg(windows)]
    {
        ragon_supervisor::process::is_running(pid)
    }
}

/// Tracker #1897: another program can bind the chosen port after `free_port()` releases it and
/// before the supervisor starts the sidecar; the drill stops that attempt (leaving no supervisor
/// or stand-in behind) and moves `sidecars.json` to a fresh port.
#[test]
fn a_drill_whose_chosen_port_is_taken_before_start_moves_to_a_new_port_and_cleans_up() {
    let stolen = free_port();
    let _interloper = TcpListener::bind(("127.0.0.1", stolen)).unwrap();
    let mut attempts = Vec::new();
    let mut first = Some(stolen);
    let (sup, state, chosen) = with_ports(
        || [first.take().unwrap_or_else(free_port)],
        |[port]| {
            let (state, dir) = layout("stolen-port", port, &[("standin", DESCRIPTOR.to_string())]);
            let sup = run(&state, &dir);
            attempts.push((port, sup.id()));
            wait_ready(&state, "standin", 30, "): running")?;
            Ok((sup, state, port))
        },
    );
    assert_eq!(attempts.len(), 2, "{attempts:?}");
    assert_eq!(attempts[0].0, stolen);
    assert_ne!(chosen, stolen);
    assert!(!process_alive(attempts[0].1), "the failed attempt's supervisor was stopped");
    assert!(line(&state, "standin").contains(&format!("running, port {chosen}")));
    stop(sup, &state);
}

/// Three sidecars of a service `server sidecar firewall` reads: `door` with a `lan` port, `boxed`
/// confined, `plain` on loopback. Returns the state folder, the sidecars folder and `door`'s port.
fn firewall_layout(name: &str) -> (PathBuf, PathBuf, u16) {
    let port = free_port();
    let lan = DESCRIPTOR.replace("\"standin\"", "\"door\"").replace("\"loopback\"", "\"lan\"");
    let boxed = DESCRIPTOR.replace("\"standin\"", "\"boxed\"").replace("\"local\"", "\"confined\"");
    let plain = DESCRIPTOR.replace("\"standin\"", "\"plain\"");
    let (state, dir) = layout(name, port, &[("door", lan), ("boxed", boxed), ("plain", plain)]);
    // Two sidecars cannot share a port: each gets its own.
    let (boxed_port, plain_port) = (free_port(), free_port());
    let settings = format!(
        r#"{{"door": {{"ports": {{"http": {port}}}}}, "boxed": {{"ports": {{"http": {boxed_port}}}}}, "plain": {{"ports": {{"http": {plain_port}}}}}}}"#
    );
    std::fs::write(state.parent().unwrap().join("sidecars.json"), settings).unwrap();
    (state, dir, port)
}

fn firewall_command(service: &str, state: &Path, dir: &Path) -> std::process::Output {
    Command::new(SUPERVISOR)
        .args(["server", "sidecar", "firewall", "--name", service, "--state-dir"])
        .arg(state)
        .arg("--sidecars-dir")
        .arg(dir)
        .output()
        .unwrap()
}

/// `server sidecar firewall` reads the descriptors and settings and names the rules of this service:
/// one inbound rule for a `lan` port, two blocks for a confined sidecar, none for a loopback port.
/// On Windows the command makes the rules: see the drill below.
#[cfg(not(windows))]
#[test]
fn the_firewall_command_names_the_rules_of_each_sidecar() {
    let (state, dir, port) = firewall_layout("firewall");
    let out = firewall_command("nightnode", &state, &dir);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(out.status.code(), Some(0), "{text}{}", String::from_utf8_lossy(&out.stderr));
    let mut lines: Vec<&str> = text.lines().collect();
    lines.sort_unstable();
    assert_eq!(lines.len(), 3, "{text}");
    for (line, start, end) in [
        (lines[0], "would make Ragon-Node-nightnode-SC-boxed-", "blocked, all profiles"),
        (lines[1], "would make Ragon-Node-nightnode-SC-boxed-", "blocked, all profiles"),
        (lines[2], "would make Ragon-Node-nightnode-SC-door-http.* (TCP ", "Private and Domain only"),
    ] {
        assert!(line.starts_with(start) && line.contains(end), "{text}");
    }
    assert!(lines[2].contains(&format!("(TCP {port}, ")), "{text}");
    assert!(text.contains("every inbound connection to") && text.contains("every outbound connection of"), "{text}");
}

#[cfg(windows)]
fn powershell(script: &str) -> String {
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command"])
        .arg(format!("$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'; {script}"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The firewall's rules whose names start with `prefix`.
#[cfg(windows)]
fn under(prefix: &str) -> String {
    format!("@(Get-NetFirewallRule -PolicyStore PersistentStore | Where-Object {{ $_.Name.StartsWith('{prefix}') }})")
}

/// Removes the drill's rules however the test ends.
#[cfg(windows)]
struct RemoveRules(String);

#[cfg(windows)]
impl Drop for RemoveRules {
    fn drop(&mut self) {
        // Not `powershell`: a panic here, while the test unwinds, would end the run.
        let script = format!("$r = {}; if ($r.Count -gt 0) {{ $r | Remove-NetFirewallRule }}", under(&self.0));
        let _ = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &script]).status();
    }
}

/// The Windows side of the test above: the rules `server sidecar firewall` makes, read back from the
/// firewall itself. It changes the machine's firewall, so it runs only where RAGON_FIREWALL_DRILL=1
/// says the machine is thrown away (job `supervisor-drills` of windows.yml).
#[cfg(windows)]
#[test]
#[ignore = "changes the firewall: needs an administrator on a disposable machine and RAGON_FIREWALL_DRILL=1"]
fn the_firewall_command_makes_the_rules_of_each_sidecar() {
    assert_eq!(std::env::var("RAGON_FIREWALL_DRILL").as_deref(), Ok("1"), "set RAGON_FIREWALL_DRILL=1 on a disposable machine only");
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let service = format!("drill3263-{}-{nanos}", std::process::id());
    let prefix = format!("Ragon-Node-{service}-");
    let (state, dir, port) = firewall_layout("firewall-real");
    let _remove = RemoveRules(prefix.clone());
    let out = firewall_command(&service, &state, &dir);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(out.status.code(), Some(0), "{text}{}", String::from_utf8_lossy(&out.stderr));

    let read = powershell(&format!(
        "{} | ForEach-Object {{ $p = $_ | Get-NetFirewallPortFilter; $a = $_ | Get-NetFirewallApplicationFilter; \
         @($_.Name, $_.Direction, $_.Action, $_.Enabled, $_.Profile, $p.Protocol, $p.LocalPort, $a.Program) -join '|' }}",
        under(&prefix)
    ));
    println!("{text}{read}");
    let mut rules: Vec<Vec<&str>> = read.lines().map(|l| l.trim().split('|').collect()).collect();
    rules.sort();
    assert_eq!(rules.len(), 3, "{read}");
    let port = port.to_string();
    for (rule, name, rest) in [
        (&rules[0], "SC-boxed-block-inbound.", ["Inbound", "Block", "True", "Any", "Any", "Any"]),
        (&rules[1], "SC-boxed-block-outbound.", ["Outbound", "Block", "True", "Any", "Any", "Any"]),
        (&rules[2], "SC-door-http.", ["Inbound", "Allow", "True", "Domain, Private", "TCP", port.as_str()]),
    ] {
        assert!(rule[0].starts_with(&format!("{prefix}{name}")), "{read}");
        assert_eq!(rule[1..7], rest, "{read}");
        assert!(rule[7].contains("ragon-standin-engine"), "{read}");
    }
}
