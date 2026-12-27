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

/// Loaded before the C library: writes down each system call on a file below HELD_BELOW, and the one that
/// HELD_STEP names (`unlink app.sock#1`, the first of its kind) first waits at a named pipe, as on a disk
/// that does not answer.
const HELD_CALLS: &str = r##"
#define _GNU_SOURCE
#include <dirent.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/un.h>
#include <unistd.h>
static int seen;
static void step(const char *call, const char *path) {
    const char *below = getenv("HELD_BELOW"), *held = getenv("HELD_STEP");
    if (!below || strncmp(path, below, strlen(below))) return;
    int before = errno;
    const char *name = strrchr(path, '/') + 1;
    char said[300];
    int n = snprintf(said, sizeof said, "%s %s\n", call, strstr(name, ".jsonl") ? "segment" : name);
    int log = syscall(SYS_openat, AT_FDCWD, getenv("HELD_LOG"), O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
    if (syscall(SYS_write, log, said, n)) {}
    syscall(SYS_close, log);
    if (held && !strncmp(held, said, n - 1) && held[n - 1] == '#'
        && __atomic_add_fetch(&seen, 1, __ATOMIC_SEQ_CST) == atoi(held + n)) {
        int gate = syscall(SYS_openat, AT_FDCWD, getenv("HELD_GATE"), O_RDONLY | O_CLOEXEC, 0);
        if (syscall(SYS_read, gate, said, 1)) {}
        syscall(SYS_close, gate);
    }
    errno = before;
}
static void step_at(const char *call, int fd, const char *name) {
    char link[40], path[600];
    if (name[0] == '/') return step(call, name);
    int before = errno;
    snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
    ssize_t n = readlink(link, path, 300);
    if (n > 0) {
        snprintf(path + n, sizeof path - n, "%s%s", *name ? "/" : "", name);
        step(call, path);
    }
    errno = before;
}
#define REAL(name) __typeof__(&name) real = (__typeof__(&name))dlsym(RTLD_NEXT, #name)
int open64(const char *path, int flags, ...) {
    REAL(open64);
    va_list more;
    va_start(more, flags);
    mode_t mode = flags & O_CREAT ? va_arg(more, mode_t) : 0;
    va_end(more);
    step("open", path);
    return real(path, flags, mode);
}
int mkdir(const char *path, mode_t mode) { REAL(mkdir); step("mkdir", path); return real(path, mode); }
int chmod(const char *path, mode_t mode) { REAL(chmod); step("chmod", path); return real(path, mode); }
int unlink(const char *path) { REAL(unlink); step("unlink", path); return real(path); }
int rename(const char *from, const char *to) { REAL(rename); step("rename", to); return real(from, to); }
DIR *opendir(const char *path) { REAL(opendir); step("list", path); return real(path); }
int statx(int fd, const char *restrict name, int flags, unsigned mask, struct statx *restrict to) {
    REAL(statx);
    if (name && *name) step_at("stat", fd, name);
    return real(fd, name, flags, mask, to);
}
ssize_t read(int fd, void *to, size_t size) { REAL(read); step_at("read", fd, ""); return real(fd, to, size); }
ssize_t write(int fd, const void *from, size_t size) { REAL(write); step_at("write", fd, ""); return real(fd, from, size); }
int bind(int fd, const struct sockaddr *to, socklen_t size) {
    REAL(bind);
    if (to->sa_family == AF_UNIX) step("bind", ((const struct sockaddr_un *)to)->sun_path);
    return real(fd, to, size);
}
"##;

const ON: &str = "[features]\ntelemetry = true\n";
const OFF: &str = "[features]\ntelemetry = false\n";
/// The trace of [`SPAN`], and those of the spans sent while the switch is off and after it is on again.
const BEFORE: &str = "0af7651916cd43dd8448eb211c80319c";
const WHILE_OFF: &str = "0ff00000000000000000000000000000";
const ON_AGAIN: &str = "0a000000000000000000000000000000";
/// What the store of [`HeldRun::new`] has already counted as expired.
const EXPIRED: u64 = 5;

/// A monitor whose telemetry writer may be held at one step of its work on the disk.
struct HeldRun {
    home: tempfile::TempDir,
    telemetry: std::path::PathBuf,
    manager: ServiceManager,
    monitor: Monitor,
}

impl HeldRun {
    /// `used`: the folder of a writer that was killed, with its sockets, its counters and a record that
    /// is past its time. Otherwise there is no folder yet. The switch is on.
    fn new(library: &Path, used: bool, step: Option<&str>) -> HeldRun {
        let home = tempfile::tempdir_in("/tmp").unwrap();
        let state = home.path().join(".local/state");
        let telemetry = state.join("dreamference/logs/telemetry");
        if used {
            std::fs::create_dir_all(telemetry.join("traces")).unwrap();
            for component in components() {
                let socket = telemetry.join(format!("{component}.sock"));
                drop(std::os::unix::net::UnixListener::bind(socket).unwrap());
            }
            let counters = format!(r#"{{"written":9,"dropped":{{"expired":{EXPIRED}}}}}"#);
            std::fs::write(telemetry.join("counters.json"), counters).unwrap();
            let old = telemetry.join("traces/0000000001000-000001.jsonl");
            std::fs::write(old, "{}\n").unwrap();
        }
        let gate = home.path().join("gate");
        hang(&gate);
        let notify = home.path().join("notify");
        let manager = ServiceManager::listen(&notify);
        switch(home.path(), ON);
        let log = home.path().join("steps");
        let mut more = vec![
            ("LD_PRELOAD", library),
            ("HELD_BELOW", &state),
            ("HELD_LOG", &log),
            ("HELD_GATE", &gate),
        ];
        more.extend(step.map(|step| ("HELD_STEP", Path::new(step))));
        let monitor = start_with(home.path(), Some(&notify), &more);
        HeldRun {
            telemetry,
            manager,
            monitor,
            home,
        }
    }

    /// The steps so far, each with its number among its like.
    fn steps(&self) -> Vec<String> {
        let log = std::fs::read_to_string(self.home.path().join("steps")).unwrap_or_default();
        let mut seen = std::collections::HashMap::new();
        log.lines()
            .map(|step| {
                let n = seen.entry(step).or_insert(0);
                *n += 1;
                format!("{step}#{n}")
            })
            .collect()
    }

    /// The other end of the pipe, once the writer waits there.
    fn held(&self) -> Option<File> {
        OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(self.home.path().join("gate"))
            .ok()
    }

    fn is_held(&self) -> File {
        let start = Instant::now();
        loop {
            if let Some(held) = self.held() {
                return held;
            }
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "the disk holds nothing"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn saved(&self) -> serde_json::Value {
        let text = std::fs::read(self.telemetry.join("counters.json")).unwrap_or_default();
        serde_json::from_slice(&text).unwrap_or_default()
    }

    fn stores(&self, trace: &str) -> bool {
        stored(&self.telemetry).contains(trace)
    }

    /// Sends the engine's span, when somebody listens.
    fn span(&self, trace: &str) -> Option<UnixStream> {
        let mut engine = UnixStream::connect(self.telemetry.join("engine.sock")).ok()?;
        put(&mut engine, &SPAN.replace(BEFORE, trace));
        Some(engine)
    }
}

/// One frame; a writer that takes no more is no fault here.
fn put(wire: &mut UnixStream, json: &str) {
    let _ = wire.write_all(&(json.len() as u32).to_be_bytes());
    let _ = wire.write_all(json.as_bytes());
}

/// In the order in which the writer makes their endpoints.
fn components() -> Vec<&'static str> {
    let named = ragon_log::telemetry::OPERATIONS.iter();
    let mut components: Vec<_> = named.map(|(component, _)| *component).collect();
    components.dedup();
    components
}

/// The steps of a start, and those of a writer that stores one span and is switched off.
fn steps_of_a_run(library: &Path, used: bool) -> (Vec<String>, Vec<String>) {
    let run = HeldRun::new(library, used, None);
    wait_for("no writer runs", || run.span(BEFORE).is_some());
    wait_for("the span is not counted", || {
        run.saved()["written"].as_u64() == Some(if used { 10 } else { 1 })
    });
    switch(run.home.path(), OFF);
    wait_for("a thread stays", || threads(&run.monitor).is_empty());
    let mut start = run.steps();
    let last = format!("chmod {}.sock#1", components().last().unwrap());
    let served = start.iter().position(|step| *step == last).unwrap() + 1;
    let serving = start.split_off(served);
    (start, serving)
}

/// The disk holds `step`, telemetry goes off, producers send, telemetry goes `on_again` or not, and the
/// disk lets go.
fn a_switch_off_at(library: &Path, used: bool, step: &str, serving: bool, on_again: bool) {
    let run = HeldRun::new(library, used, Some(step));
    let mut producer = None;
    let mut held = None;
    if serving {
        let engine = run.telemetry.join("engine.sock");
        wait_for("no writer runs", || UnixStream::connect(&engine).is_ok());
        producer = run.span(BEFORE);
        let counted = || run.saved()["written"].as_u64() > Some(if used { 9 } else { 0 });
        let start = Instant::now();
        while held.is_none() && !counted() {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "neither stored nor held"
            );
            std::thread::sleep(Duration::from_millis(20));
            held = run.held();
        }
    } else {
        held = Some(run.is_held());
    }
    switch(run.home.path(), OFF);
    // Else it is a step of the writer's end.
    let held = held.unwrap_or_else(|| run.is_held());
    run.manager
        .hears_three_rounds("switched off while the disk holds a step");
    let done = run.steps();

    // To whoever listens still: a span, and a report that would be counted.
    let mut wires = Vec::from_iter(producer.take());
    wires.extend(run.span(WHILE_OFF));
    for component in components() {
        let socket = run.telemetry.join(format!("{component}.sock"));
        wires.extend(UnixStream::connect(socket));
    }
    for wire in &mut wires {
        put(wire, r#"{"dropped":{"unavailable":1}}"#);
        put(wire, &SPAN.replace(BEFORE, WHILE_OFF));
    }
    if on_again {
        switch(run.home.path(), ON);
        run.manager.hears_three_rounds("switched on again");
    }
    std::fs::remove_file(run.home.path().join("gate")).unwrap();
    drop(held);

    if on_again {
        // One sent to an endpoint that is just removed is lost: sent again.
        wait_for("no writer runs after the switch is on again", || {
            drop(run.span(ON_AGAIN));
            run.stores(ON_AGAIN)
        });
        switch(run.home.path(), OFF);
    }
    wait_for("a thread stays", || threads(&run.monitor).is_empty());
    run.manager.hears_three_rounds("off");
    assert!(threads(&run.monitor).is_empty());

    assert!(!run.stores(WHILE_OFF), "stored what was sent while off");
    let saved = run.saved();
    assert!(
        saved["dropped"]["unavailable"].is_null(),
        "counted what was sent while off: {saved}"
    );
    assert_eq!(
        run.stores(BEFORE),
        serving,
        "the span from before the switch-off"
    );
    for component in components() {
        let socket = run.telemetry.join(format!("{component}.sock"));
        let made = run.steps().contains(&format!("bind {component}.sock#1"));
        assert!(!(made && socket.exists()), "{component}.sock stays");
    }
    if !serving && !on_again {
        let said = std::fs::read_to_string(run.home.path().join("stderr")).unwrap();
        assert!(!said.contains("telemetry: on"), "{said}");
        let kind = |step: &str| step.split('#').next().unwrap().to_owned();
        let expired = done.iter().any(|step| kind(step) == "open segment");
        let steps = run.steps();
        for next in steps[done.len()..].iter().map(|step| kind(step)) {
            let (call, name) = next.split_once(' ').unwrap();
            let fine = match (call, name) {
                // The rest of a file that is being read.
                ("read", name) if name != "segment" => next == kind(&done[done.len() - 1]),
                ("stat" | "unlink", socket) if socket.ends_with(".sock") => {
                    done.contains(&format!("bind {socket}#1"))
                }
                ("read" | "unlink", "segment") => expired,
                (_, "counters.json.new") | ("rename", "counters.json") => expired,
                _ => false,
            };
            assert!(fine, "{next} after the switch-off");
        }
    }
    if used {
        let waits = run
            .telemetry
            .join("traces/0000000001000-000001.jsonl")
            .exists();
        let expired = saved["dropped"]["expired"].as_u64().unwrap();
        assert_eq!(
            expired + u64::from(waits),
            EXPIRED + 1,
            "the count of removed records"
        );
    }
}

/// Every step of the writer's work on the disk, as a run of its own names them: what is sent while the
/// switch is off is never stored, also when it is on again before the disk lets go; a start makes no
/// other step, except to remove its endpoints and to keep the count of the expired records.
#[test]
fn a_switch_off_at_any_step_that_the_disk_holds_is_for_good() {
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let (source, library) = (home.path().join("held.c"), home.path().join("held.so"));
    std::fs::write(&source, HELD_CALLS).unwrap();
    let built = Command::new("cc")
        .args(["-shared", "-fPIC", "-o"])
        .args([&library, &source])
        .arg("-ldl")
        .status()
        .unwrap();
    assert!(built.success());

    let mut cases = Vec::new();
    let (new, _) = steps_of_a_run(&library, false);
    let (start, serving) = steps_of_a_run(&library, true);
    let folder = new
        .iter()
        .position(|step| step == "open writer.lock#1")
        .unwrap();
    for on_again in [false, true] {
        cases.extend(new[..folder].iter().map(|s| (false, s, false, on_again)));
        cases.extend(start.iter().map(|s| (true, s, false, on_again)));
        cases.extend(serving.iter().map(|s| (true, s, true, on_again)));
    }
    println!(
        "{} steps of a start, {} of a writer",
        folder + start.len(),
        serving.len()
    );

    let (next, failed) = (
        std::sync::atomic::AtomicUsize::new(0),
        std::sync::Mutex::new(Vec::new()),
    );
    std::thread::scope(|scope| {
        for _ in 0..32 {
            scope.spawn(|| {
                while let Some(&(used, step, serving, on_again)) =
                    cases.get(next.fetch_add(1, std::sync::atomic::Ordering::SeqCst))
                {
                    let case = || a_switch_off_at(&library, used, step, serving, on_again);
                    if let Err(why) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(case)) {
                        let text = why.downcast_ref::<&str>().map(|why| (*why).to_owned());
                        let why = why.downcast_ref::<String>().cloned().or(text);
                        let when = match (serving, used) {
                            (true, _) => "serving",
                            (false, true) => "start",
                            (false, false) => "first start",
                        };
                        let again = if on_again { "off, on" } else { "off" };
                        let line = format!("{when}, {step}, {again}: {}", why.unwrap_or_default());
                        failed.lock().unwrap().push(line);
                    }
                }
            });
        }
    });
    let failed = failed.into_inner().unwrap();
    assert!(
        failed.is_empty(),
        "{} of {} failed:\n{}",
        failed.len(),
        cases.len(),
        failed.join("\n")
    );
}
