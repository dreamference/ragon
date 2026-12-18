//! Drills of the sidecar framework (src/fleet.rs, src/sidecar.rs) with the real binaries: the
//! supervisor runs the stand-in engine as its engine and, from a descriptors' folder, the stand-in
//! again as a sidecar (tests/sidecars/standin.json, the example a piece copies). They run on every
//! platform `cargo test` runs on; on Windows they are the bar rows W9 and W11 drills.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const SUPERVISOR: &str = env!("CARGO_BIN_EXE_ragon-supervisor");
const STANDIN: &str = env!("CARGO_BIN_EXE_ragon-standin-engine");
const DESCRIPTOR: &str = include_str!("sidecars/standin.json");
const POLICY: &str = include_str!("../sidecars/policy.json");

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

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

fn run(state: &Path, dir: &Path) -> Child {
    let engine_port = free_port();
    Command::new(SUPERVISOR)
        .args(["server", "run", "--state-dir"])
        .arg(state)
        .args(["--port", &engine_port.to_string(), "--sidecars-dir"])
        .arg(dir)
        .args(["--", STANDIN, "--port", &engine_port.to_string()])
        .spawn()
        .unwrap()
}

fn line(state: &Path, id: &str) -> String {
    let text = std::fs::read_to_string(state.join("sidecars.txt")).unwrap_or_default();
    text.lines().find(|l| l.contains(&format!("({id}):"))).unwrap_or_default().to_string()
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

fn stop(mut child: Child, state: &Path) {
    std::fs::write(state.join("stop"), b"").unwrap();
    let until = Instant::now() + Duration::from_secs(15);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < until, "the supervisor did not stop");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn kill_pid(pid: u32) {
    let status = if cfg!(windows) {
        Command::new("taskkill").args(["/F", "/PID", &pid.to_string()]).output().unwrap().status
    } else {
        Command::new("kill").args(["-9", &pid.to_string()]).output().unwrap().status
    };
    assert!(status.success(), "could not kill {pid}");
}

#[test]
fn a_described_sidecar_runs_on_the_set_port_is_restarted_after_a_kill_and_obeys_requests() {
    let port = free_port();
    let (state, dir) = layout("run", port, &[("standin", DESCRIPTOR.to_string())]);
    let sup = run(&state, &dir);
    let running = wait_for(&state, "standin", 30, "running");
    // Then its memory against its share (`, 3 MiB of 256 MiB`), read every 5 s.
    assert!(running.starts_with(&format!("Stand-in (standin): running, port {port}")), "{running}");
    // Its output goes to <data root>/logs/standin.log through the supervisor.
    assert!(state.parent().unwrap().join("logs").is_dir());
    let cards = std::fs::read_to_string(state.join("sidecars-state.json")).unwrap();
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
    let port = free_port();
    let holder = TcpListener::bind(("127.0.0.1", port)).unwrap();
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
    let port = free_port();
    let flaky = DESCRIPTOR
        .replace("\"standin\"", "\"flaky\"")
        .replace("\"--pid-file\", \"{data}/pid\"", "\"--exit-after-ms\", \"200\"");
    let (state, dir) = layout("loop", port, &[("flaky", flaky)]);
    let sup = run(&state, &dir);
    // Backoff 1, 2, 4, 8 s between the five failures.
    let stopped = wait_for(&state, "flaky", 40, "stopped after 5 failures in 10 min");
    assert!(stopped.ends_with("`ragon server sidecar start flaky` tries again"), "{stopped}");
    let status = std::fs::read_to_string(state.join("status.txt")).unwrap();
    assert!(status.contains("state: healthy"), "{status}");
    stop(sup, &state);
}
