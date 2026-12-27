//! The telemetry writer of a Linux node (#1800): the real monitor, and a stand-in for the engine that
//! sends what `ragon-serve --telemetry` sends, byte for byte, over the real socket.
#![cfg(target_os = "linux")]

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A span as the engine writes it.
const SPAN: &str = r#"{"schema_version":1,"ts":1798300000000000000,"component":"engine","operation":"engine.request","trace_id":"0af7651916cd43dd8448eb211c80319c","span_id":"b7ad6b7169203331","parent_span_id":"00f067aa0ba902b7","outcome":"ok","duration_ns":1500000,"count":7}"#;
const DROPPED: &str = r#"{"dropped":{"queue_full":2,"unavailable":3}}"#;

struct Monitor(Child);

impl Drop for Monitor {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The monitor in a home of its own, looking at an empty root, so that it asks nothing of this machine.
fn monitor(home: &Path) -> Monitor {
    let root = home.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_ragon-node-monitor"))
        .args(["run", "--port", "1", "--engine-port", "2", "--root"])
        .arg(&root)
        .env("HOME", home)
        .env_remove("CODEX_HOME")
        .env_remove("XDG_STATE_HOME")
        .env_remove("NOTIFY_SOCKET")
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    Monitor(child)
}

fn wait_for(what: &str, ready: impl Fn() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(30), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn switch(home: &Path, text: &str) {
    std::fs::create_dir_all(home.join(".ragon")).unwrap();
    std::fs::write(home.join(".ragon/config.toml"), text).unwrap();
}

fn stored(telemetry: &Path) -> String {
    let Ok(files) = std::fs::read_dir(telemetry.join("traces")) else {
        return String::new();
    };
    files
        .map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap())
        .collect()
}

#[test]
fn an_engines_spans_reach_the_file_exactly_while_telemetry_is_on() {
    // Not below $TMPDIR, which may be long: the path of a Unix socket has at most 107 bytes.
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let telemetry = home.path().join(".local/state/dreamference/logs/telemetry");
    let socket = telemetry.join("engine.sock");
    let _monitor = monitor(home.path());
    let database = home.path().join(ragon_node_monitor::store::DB_PATH);
    wait_for("the monitor did not start", || database.exists());

    // Without the switch, and with it off: nothing is made in several rounds of the monitor.
    std::thread::sleep(Duration::from_secs(3));
    assert!(!home.path().join(".local/state").exists());
    switch(home.path(), "[features]\ntelemetry = false\n");
    std::thread::sleep(Duration::from_secs(3));
    assert!(!home.path().join(".local/state").exists());

    switch(home.path(), "[features]\ntelemetry = true\n");
    wait_for("no writer runs", || UnixStream::connect(&socket).is_ok());
    let mut engine = UnixStream::connect(&socket).unwrap();
    for json in [DROPPED, SPAN] {
        engine
            .write_all(&(json.len() as u32).to_be_bytes())
            .unwrap();
        engine.write_all(json.as_bytes()).unwrap();
    }
    wait_for("the engine's span is not in the writer's file", || {
        let stored = stored(&telemetry);
        stored.contains("0af7651916cd43dd8448eb211c80319c") && stored.contains("engine.request")
    });
    wait_for("the engine's drops are not counted", || {
        std::fs::read_to_string(telemetry.join("counters.json"))
            .is_ok_and(|text| text.contains("\"queue_full\":2"))
    });

    switch(home.path(), "[features]\ntelemetry = false\n");
    wait_for("the writer still runs", || !socket.exists());
}
