//! The telemetry writer of a Linux node (#1800): the real monitor, and a stand-in for the engine that
//! sends what `ragon-serve --telemetry` sends, byte for byte, over the real socket.
#![cfg(target_os = "linux")]

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::{UnixDatagram, UnixStream};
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
    let _engine = send(&socket, &[DROPPED, SPAN]);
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
fn a_store_that_hangs_at_the_writers_start_does_not_hold_the_monitor() {
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let telemetry = home.path().join(".local/state/dreamference/logs/telemetry");
    std::fs::create_dir_all(&telemetry).unwrap();
    let counters = telemetry.join("counters.json");
    hang(&counters);
    let notify = home.path().join("notify");
    let manager = ServiceManager::listen(&notify);
    switch(home.path(), "[features]\ntelemetry = true\n");
    let _monitor = start(home.path(), Some(&notify));

    let held = writer_waits_at(&counters);
    manager.hears_three_rounds("the store hangs at the writer's start");
    let socket = telemetry.join("engine.sock");
    assert!(!socket.exists(), "the store did not hang");

    std::fs::remove_file(&counters).unwrap();
    drop(held);
    wait_for("the writer did not start afterwards", || {
        UnixStream::connect(&socket).is_ok()
    });
}

#[test]
fn a_store_that_hangs_at_the_switch_off_does_not_hold_the_monitor() {
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let telemetry = home.path().join(".local/state/dreamference/logs/telemetry");
    let socket = telemetry.join("engine.sock");
    let notify = home.path().join("notify");
    let manager = ServiceManager::listen(&notify);
    switch(home.path(), "[features]\ntelemetry = true\n");
    let _monitor = start(home.path(), Some(&notify));
    wait_for("no writer runs", || UnixStream::connect(&socket).is_ok());

    // The counters of this span must be saved before the writer may end.
    let save = telemetry.join("counters.json.new");
    hang(&save);
    let _engine = send(&socket, &[SPAN]);
    wait_for("the span is not stored", || {
        stored(&telemetry).contains("engine.request")
    });
    switch(home.path(), "[features]\ntelemetry = false\n");
    manager.hears_three_rounds("the store hangs at the switch-off");
    assert!(socket.exists(), "the store did not hang");

    let mut saved = String::new();
    File::open(&save)
        .unwrap()
        .read_to_string(&mut saved)
        .unwrap();
    assert!(saved.contains("\"written\":1"), "{saved}");
    wait_for("the writer still runs", || !socket.exists());
}

/// The monitor's threads that belong to telemetry.
fn threads(monitor: &Monitor) -> Vec<String> {
    let tasks = std::fs::read_dir(format!("/proc/{}/task", monitor.0.id())).unwrap();
    // One that ends just now has no name any more.
    let names = tasks.filter_map(|t| std::fs::read_to_string(t.ok()?.path().join("comm")).ok());
    let mut found: Vec<String> = names
        .map(|name| name.trim().to_owned())
        .filter(|name| name.starts_with("telemetry"))
        .collect();
    found.sort();
    found
}

#[test]
fn a_switch_that_goes_on_and_off_quickly_leaves_one_writer_and_off_leaves_no_thread() {
    const ON: &str = "[features]\ntelemetry = true\n";
    const OFF: &str = "[features]\ntelemetry = false\n";
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let telemetry = home.path().join(".local/state/dreamference/logs/telemetry");
    let socket = telemetry.join("engine.sock");
    let notify = home.path().join("notify");
    let manager = ServiceManager::listen(&notify);
    switch(home.path(), OFF);
    let monitor = start(home.path(), Some(&notify));
    manager.hears_three_rounds("off");
    assert!(threads(&monitor).is_empty());

    // While the store hangs at the start.
    std::fs::create_dir_all(&telemetry).unwrap();
    let counters = telemetry.join("counters.json");
    hang(&counters);
    switch(home.path(), ON);
    let held = writer_waits_at(&counters);
    for text in [OFF, ON] {
        switch(home.path(), text);
        manager.hears_three_rounds("switched while the writer starts");
        assert_eq!(threads(&monitor), ["telemetry"]);
    }
    std::fs::remove_file(&counters).unwrap();
    drop(held);
    wait_for("the writer did not start afterwards", || {
        UnixStream::connect(&socket).is_ok()
    });

    // While the store hangs at the end.
    let first = std::fs::metadata(&socket).unwrap().modified().unwrap();
    let (save, aside) = (
        telemetry.join("counters.json.new"),
        home.path().join("aside"),
    );
    hang(&save);
    let _engine = send(&socket, &[SPAN]);
    wait_for("the span is not stored", || {
        stored(&telemetry).contains("engine.request")
    });
    for text in [OFF, ON] {
        switch(home.path(), text);
        manager.hears_three_rounds("switched while the writer ends");
        assert_eq!(threads(&monitor), ["telemetry", "telemetry-write"]);
    }
    // Out of the way of the next writer, then the other end of the pipe.
    std::fs::rename(&save, &aside).unwrap();
    let _reader = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&aside)
        .unwrap();
    wait_for("no second writer after the first", || {
        let bound = std::fs::metadata(&socket).and_then(|m| m.modified());
        bound.is_ok_and(|at| at > first) && UnixStream::connect(&socket).is_ok()
    });

    switch(home.path(), OFF);
    wait_for("a thread stays", || threads(&monitor).is_empty());
    assert!(!socket.exists());
}

/// Notes every name that appears in a folder from now on, also one that is gone again at once.
struct Appearing(File);

impl Appearing {
    fn watch(folder: &Path) -> Appearing {
        let name = std::ffi::CString::new(folder.as_os_str().as_bytes()).unwrap();
        // SAFETY: no pointers; the descriptor is checked and then owned here alone.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        assert!(fd >= 0);
        // SAFETY: as above.
        let events = unsafe { File::from_raw_fd(fd) };
        // SAFETY: an open descriptor and a NUL-terminated path.
        let added = unsafe {
            libc::inotify_add_watch(fd, name.as_ptr(), libc::IN_CREATE | libc::IN_MOVED_TO)
        };
        assert!(added >= 0);
        Appearing(events)
    }

    fn names(mut self) -> Vec<String> {
        const HEAD: usize = size_of::<libc::inotify_event>();
        let (mut names, mut buffer) = (Vec::new(), [0; 4096]);
        loop {
            let mut events = match self.0.read(&mut buffer) {
                Ok(n) => &buffer[..n],
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return names,
                Err(e) => panic!("{e}"),
            };
            while !events.is_empty() {
                // The head's last field is the length of the name, which zeros fill up.
                let length = u32::from_ne_bytes(events[HEAD - 4..HEAD].try_into().unwrap());
                let (event, rest) = events.split_at(HEAD + length as usize);
                let name = String::from_utf8_lossy(&event[HEAD..]);
                names.push(name.trim_end_matches('\0').to_owned());
                events = rest;
            }
        }
    }
}

/// `retry`: the start that the store holds is not the first one, which another writer's lock refused.
fn a_start_that_the_switch_overtakes_makes_no_endpoint(retry: bool) {
    const ON: &str = "[features]\ntelemetry = true\n";
    const OFF: &str = "[features]\ntelemetry = false\n";
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let telemetry = home.path().join(".local/state/dreamference/logs/telemetry");
    std::fs::create_dir_all(&telemetry).unwrap();
    let counters = telemetry.join("counters.json");
    let notify = home.path().join("notify");
    let manager = ServiceManager::listen(&notify);
    let other = File::create(telemetry.join("writer.lock")).unwrap();
    if retry {
        other.lock().unwrap();
    }
    hang(&counters);
    switch(home.path(), ON);
    let monitor = start(home.path(), Some(&notify));
    if retry {
        manager.hears_three_rounds("another writer runs");
        assert_eq!(threads(&monitor), ["telemetry"]);
        other.unlock().unwrap();
    }

    let held = writer_waits_at(&counters);
    switch(home.path(), OFF);
    manager.hears_three_rounds("switched off while the writer starts");
    assert_eq!(threads(&monitor), ["telemetry"]);
    let appearing = Appearing::watch(&telemetry);
    std::fs::remove_file(&counters).unwrap();
    drop(held);
    wait_for("a thread stays", || threads(&monitor).is_empty());
    manager.hears_three_rounds("off");
    assert!(threads(&monitor).is_empty());
    assert_eq!(appearing.names(), [""; 0], "made with telemetry off");

    switch(home.path(), ON);
    wait_for("the writer did not start when switched on again", || {
        UnixStream::connect(telemetry.join("engine.sock")).is_ok()
    });
}

#[test]
fn a_store_that_lets_go_of_the_first_start_after_the_switch_off_gets_no_endpoint() {
    a_start_that_the_switch_overtakes_makes_no_endpoint(false);
}

#[test]
fn a_store_that_lets_go_of_a_later_start_after_the_switch_off_gets_no_endpoint() {
    a_start_that_the_switch_overtakes_makes_no_endpoint(true);
}

/// Loaded before the C library: the named system call on the named path first waits at a named pipe,
/// as on a disk that does not answer.
const HELD_CALLS: &str = r#"
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>
static void hold(const char *call, const char *path) {
    const char *held = getenv("HELD_CALL"), *held_path = getenv("HELD_PATH");
    if (!held || !held_path || strcmp(held, call) || strcmp(held_path, path)) return;
    int fd = open(getenv("HELD_GATE"), O_RDONLY | O_CLOEXEC);
    char c;
    if (fd >= 0) { if (read(fd, &c, 1)) {} close(fd); }
}
int unlink(const char *path) {
    int (*real)(const char *) = dlsym(RTLD_NEXT, "unlink");
    hold("unlink", path);
    return real(path);
}
int bind(int fd, const struct sockaddr *to, socklen_t size) {
    int (*real)(int, const struct sockaddr *, socklen_t) = dlsym(RTLD_NEXT, "bind");
    if (to->sa_family == AF_UNIX) hold("bind", ((const struct sockaddr_un *)to)->sun_path);
    return real(fd, to, size);
}
"#;

/// The switch goes off while the system call `call` of the start waits for the disk at the endpoint
/// `name`; what appears in the folder from then on.
fn appears_after_a_switch_off_during(call: &str, name: &str) -> Vec<String> {
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let telemetry = home.path().join(".local/state/dreamference/logs/telemetry");
    std::fs::create_dir_all(&telemetry).unwrap();
    // Of a writer that was killed.
    drop(std::os::unix::net::UnixListener::bind(telemetry.join(name)).unwrap());
    let (source, library) = (home.path().join("held.c"), home.path().join("held.so"));
    std::fs::write(&source, HELD_CALLS).unwrap();
    let built = Command::new("cc")
        .args(["-shared", "-fPIC", "-o"])
        .args([&library, &source])
        .arg("-ldl")
        .status()
        .unwrap();
    assert!(built.success());
    let gate = home.path().join("gate");
    hang(&gate);
    let notify = home.path().join("notify");
    let manager = ServiceManager::listen(&notify);
    switch(home.path(), "[features]\ntelemetry = true\n");
    let monitor = start_with(
        home.path(),
        Some(&notify),
        &[
            ("LD_PRELOAD", &library),
            ("HELD_CALL", Path::new(call)),
            ("HELD_PATH", &telemetry.join(name)),
            ("HELD_GATE", &gate),
        ],
    );

    let held = writer_waits_at(&gate);
    switch(home.path(), "[features]\ntelemetry = false\n");
    manager.hears_three_rounds("switched off while the writer starts");
    assert_eq!(threads(&monitor), ["telemetry"]);
    let appearing = Appearing::watch(&telemetry);
    std::fs::remove_file(&gate).unwrap();
    drop(held);
    wait_for("a thread stays", || threads(&monitor).is_empty());
    manager.hears_three_rounds("off");
    assert!(threads(&monitor).is_empty());
    let left = std::fs::read_dir(&telemetry).unwrap();
    let mut left: Vec<_> = left.map(|file| file.unwrap().file_name()).collect();
    left.sort();
    assert_eq!(left, ["traces", "writer.lock"]);
    assert_eq!(stored(&telemetry), "");
    let said = std::fs::read_to_string(home.path().join("stderr")).unwrap();
    assert!(!said.contains("telemetry: on"), "{said}");
    let appeared = appearing.names();

    switch(home.path(), "[features]\ntelemetry = true\n");
    wait_for("the writer did not start when switched on again", || {
        UnixStream::connect(telemetry.join("engine.sock")).is_ok()
    });
    appeared
}

#[test]
fn a_switch_off_while_the_first_dead_socket_is_removed_makes_no_endpoint() {
    let appeared = appears_after_a_switch_off_during("unlink", "app.sock");
    assert_eq!(appeared, [""; 0]);
}

#[test]
fn a_switch_off_while_the_last_dead_socket_is_removed_makes_no_endpoint() {
    let appeared = appears_after_a_switch_off_during("unlink", "sglang.sock");
    assert_eq!(appeared, [""; 0]);
}

/// The kernel makes the one it was asked for; the next step removes it.
#[test]
fn a_switch_off_while_the_first_endpoint_is_made_leaves_none_and_makes_no_other() {
    let appeared = appears_after_a_switch_off_during("bind", "app.sock");
    assert_eq!(appeared, ["app.sock"]);
}

#[test]
fn a_switch_off_while_the_last_endpoint_is_made_leaves_none_and_serves_none() {
    let appeared = appears_after_a_switch_off_during("bind", "sglang.sock");
    assert_eq!(appeared, ["sglang.sock"]);
}
