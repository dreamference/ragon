//! The telemetry writer of a Linux node (#1800): the real monitor, and a stand-in for the engine that
//! sends what `ragon-serve --telemetry` sends, byte for byte, over the real socket.
#![cfg(target_os = "linux")]

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::path::Path;
use std::process::{Child, Command};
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
    start(home, None)
}

fn start(home: &Path, notify: Option<&Path>) -> Monitor {
    start_with(home, notify, &[])
}

fn start_with(home: &Path, notify: Option<&Path>, more: &[(&str, &Path)]) -> Monitor {
    let root = home.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_ragon-node-monitor"));
    if let Some(socket) = notify {
        command.env("NOTIFY_SOCKET", socket);
    } else {
        command.env_remove("NOTIFY_SOCKET");
    }
    let child = command
        .args(["run", "--port", "1", "--engine-port", "2", "--root"])
        .arg(&root)
        .env("HOME", home)
        .envs(more.iter().copied())
        .env_remove("CODEX_HOME")
        .env_remove("XDG_STATE_HOME")
        .stderr(File::create(home.join("stderr")).unwrap())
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

fn send(socket: &Path, frames: &[&str]) -> UnixStream {
    let mut engine = UnixStream::connect(socket).unwrap();
    for json in frames {
        engine
            .write_all(&(json.len() as u32).to_be_bytes())
            .unwrap();
        engine.write_all(json.as_bytes()).unwrap();
    }
    engine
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
    let mut engine = send(&socket, &[DROPPED, SPAN]);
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
    let off_id = "dddddddddddddddddddddddddddddddd";
    let off = SPAN.replace("0af7651916cd43dd8448eb211c80319c", off_id);
    assert!(UnixStream::connect(&socket).is_err());
    let _ = engine.write_all(&[&(off.len() as u32).to_be_bytes()[..], off.as_bytes()].concat());
    switch(home.path(), "[features]\ntelemetry = true\n");
    wait_for("no fresh writer", || UnixStream::connect(&socket).is_ok());
    let on_id = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    send(
        &socket,
        &[&SPAN.replace("0af7651916cd43dd8448eb211c80319c", on_id)],
    );
    wait_for("fresh writer did not persist its control", || {
        stored(&telemetry).contains(on_id)
    });
    switch(home.path(), "[features]\ntelemetry = false\n");
    wait_for("fresh writer did not stop", || !socket.exists());
    assert!(!stored(&telemetry).contains(off_id));
}

/// What the service manager hears of a monitor. The 30 s only end a failed test: nothing here is
/// measured against a clock.
struct ServiceManager(UnixDatagram);

impl ServiceManager {
    fn listen(path: &Path) -> ServiceManager {
        let socket = UnixDatagram::bind(path).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        ServiceManager(socket)
    }

    /// Three heartbeats sent after this call, each at the end of a round that has sampled. A monitor
    /// that waits for the store sends at most one more, that of the round it was in.
    fn hears_three_rounds(&self, when: &str) {
        self.0.set_nonblocking(true).unwrap();
        while self.0.recv(&mut [0; 64]).is_ok() {}
        self.0.set_nonblocking(false).unwrap();
        let mut rounds = 0;
        while rounds < 3 {
            let mut said = [0; 64];
            let n = self
                .0
                .recv(&mut said)
                .unwrap_or_else(|e| panic!("{when}: {rounds} heartbeats, then {e}"));
            // The programs that a round runs may speak here too: systemctl says EXIT_STATUS=0.
            rounds += u8::from(&said[..n] == b"WATCHDOG=1");
        }
    }
}

/// A named pipe in a file's place: who opens or reads it waits for the other end, as for a disk that
/// does not answer.
fn hang(file: &Path) {
    let name = std::ffi::CString::new(file.as_os_str().as_bytes()).unwrap();
    // SAFETY: a NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
}

/// The other end of a [`hang`] that the writer is reading: it goes on waiting until this is dropped.
fn writer_waits_at(file: &Path) -> File {
    let start = Instant::now();
    loop {
        // Refused while nobody reads it.
        let end = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(file);
        if let Ok(end) = end {
            return end;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "the writer does not read the store"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn off_stops_a_blocked_counter_read_before_expiry_or_a_second_read() {
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let dir = home.path().join(".local/state/dreamference/logs/telemetry");
    std::fs::create_dir_all(dir.join("traces")).unwrap();
    let expired = dir.join("traces/0000000000001-000001.jsonl");
    std::fs::write(&expired, format!("{SPAN}\n")).unwrap();
    let counters = dir.join("counters.json");
    hang(&counters);
    let notify = home.path().join("notify");
    let manager = ServiceManager::listen(&notify);
    switch(home.path(), "[features]\ntelemetry = false\n");
    let _monitor = start(home.path(), Some(&notify));
    manager.hears_three_rounds("off at start");
    assert!(expired.exists());
    assert!(!dir.join("writer.lock").exists());
    switch(home.path(), "[features]\ntelemetry = true\n");
    let held = writer_waits_at(&counters);
    switch(home.path(), "[features]\ntelemetry = false\n");
    manager.hears_three_rounds("off during first read");
    let mut polled = libc::pollfd {
        fd: std::os::fd::AsRawFd::as_raw_fd(&held),
        events: 0,
        revents: 0,
    };
    // SAFETY: polled refers to one live descriptor for the whole call.
    assert_eq!(unsafe { libc::poll(&mut polled, 1, 0) }, 1);
    assert_ne!(
        polled.revents & libc::POLLERR,
        0,
        "old reader is still live"
    );
    drop(held);
    std::fs::remove_file(&counters).unwrap();
    manager.hears_three_rounds("old start ended");
    assert!(expired.exists());
    assert!(!dir.join("engine.sock").exists());
}

#[test]
fn a_busy_listener_refuses_the_whole_start_and_keeps_its_owner() {
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let dir = home.path().join(".local/state/dreamference/logs/telemetry");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sglang.sock");
    let busy = std::os::unix::net::UnixListener::bind(&path).unwrap();
    switch(home.path(), "[features]\ntelemetry = true\n");
    let _monitor = monitor(home.path());
    wait_for("no diagnostic for the occupied listener", || {
        std::fs::read_to_string(home.path().join("stderr"))
            .is_ok_and(|msg| msg.contains("sglang") && msg.contains("in use"))
    });
    assert!(!dir.join("engine.sock").exists());
    drop(UnixStream::connect(&path).unwrap());
    busy.set_nonblocking(true).unwrap();
    assert!(busy.accept().is_ok());
}

/// Hold the publication of the final listener, after engine.sock can already queue peers.
#[test]
fn an_off_record_queued_at_a_held_start_never_reaches_the_fresh_writer() {
    const HOLD: &str = r#"
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
static void gate(const char *path) {
    if (path && !strcmp(path, getenv("LAST_ENDPOINT"))) {
        int fd = open(getenv("PUBLISH_GATE"), O_RDONLY);
        if (fd >= 0) { char ch; (void)read(fd, &ch, 1); close(fd); }
    }
}
int link(const char *src, const char *dst) {
    int (*next)(const char *,const char *) = dlsym(RTLD_NEXT,"link");
    gate(dst); return next(src,dst);
}
int linkat(int sd,const char *src,int dd,const char *dst,int flags) {
    int (*next)(int,const char *,int,const char *,int) = dlsym(RTLD_NEXT,"linkat");
    gate(dst); return next(sd,src,dd,dst,flags);
}
"#;
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let dir = home.path().join(".local/state/dreamference/logs/telemetry");
    let source = home.path().join("hold.c");
    let library = home.path().join("hold.so");
    std::fs::write(&source, HOLD).unwrap();
    assert!(
        Command::new("cc")
            .args(["-shared", "-fPIC", "-o"])
            .args([&library, &source])
            .arg("-ldl")
            .status()
            .unwrap()
            .success()
    );
    let gate = home.path().join("gate");
    hang(&gate);
    let notify = home.path().join("notify");
    let manager = ServiceManager::listen(&notify);
    switch(home.path(), "[features]\ntelemetry = true\n");
    let _monitor = start_with(
        home.path(),
        Some(&notify),
        &[
            ("LD_PRELOAD", &library),
            ("PUBLISH_GATE", &gate),
            ("LAST_ENDPOINT", &dir.join("sglang.sock")),
        ],
    );
    let held = writer_waits_at(&gate);
    let engine = dir.join("engine.sock");
    let mut previous = UnixStream::connect(&engine).unwrap();
    switch(home.path(), "[features]\ntelemetry = false\n");
    manager.hears_three_rounds("off while publishing");
    let frame = [&(SPAN.len() as u32).to_be_bytes()[..], SPAN.as_bytes()].concat();
    let _ = previous.write_all(&frame);
    if let Ok(mut late) = UnixStream::connect(&engine) {
        let _ = late.write_all(&frame);
    }
    assert!(!engine.exists(), "old listener remains published");
    // A fresh start may pass the pathname while the old FIFO's open descriptor stays held.
    std::fs::remove_file(&gate).unwrap();
    switch(home.path(), "[features]\ntelemetry = true\n");
    wait_for("fresh endpoints", || dir.join("sglang.sock").exists());
    drop(held);
    let on_id = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    send(
        &engine,
        &[&SPAN.replace("0af7651916cd43dd8448eb211c80319c", on_id)],
    );
    wait_for("post-ON control was not stored", || {
        stored(&dir).contains(on_id)
    });
    switch(home.path(), "[features]\ntelemetry = false\n");
    manager.hears_three_rounds("fresh writer stopped");
    assert!(!stored(&dir).contains("0af7651916cd43dd8448eb211c80319c"));
}
