#![cfg(target_os = "linux")]

#[path = "../../telemetry-store/tests/support/process.rs"]
mod process;

use process::*;
use std::collections::BTreeMap;
use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{UnixDatagram, UnixListener};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use tempfile::TempDir;

const MONITOR: &str = env!("CARGO_BIN_EXE_ragon-node-monitor");

struct Monitor {
    owner: Process,
    notify: UnixDatagram,
    dir: PathBuf,
    root: TempDir,
}

impl Monitor {
    fn new(on: bool, prepare: impl FnOnce(&Path, &Path, &mut Command)) -> Self {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let host = root.path().join("host");
        fs::create_dir(&host).unwrap();
        let notify_path = root.path().join("notify");
        let notify = UnixDatagram::bind(&notify_path).unwrap();
        notify.set_read_timeout(Some(WATCHDOG_MAX)).unwrap();
        switch(root.path(), on);
        let mut cmd = Command::new(MONITOR);
        let dir = configure(&mut cmd, root.path());
        cmd.args(["run", "--port", "1", "--engine-port", "2", "--root"])
            .arg(host)
            .arg("--db")
            .arg(root.path().join("monitor.db"))
            .env("NOTIFY_SOCKET", notify_path);
        prepare(root.path(), &dir, &mut cmd);
        let owner = Process::spawn(&mut cmd, root.path(), "owner");
        Self {
            owner,
            notify,
            dir,
            root,
        }
    }

    fn set(&self, on: bool) {
        switch(self.root.path(), on);
    }

    fn beat(&self) {
        let mut packet = [0; 128];
        let start = Instant::now();
        loop {
            let count = self.notify.recv(&mut packet).unwrap_or_else(|error| {
                panic!(
                    "owner watchdog interval exceeded 1.5 s: {error}; {}",
                    self.owner.errors()
                )
            });
            assert!(
                start.elapsed() <= WATCHDOG_MAX,
                "owner watchdog interval exceeded 1.5 s"
            );
            if &packet[..count] == b"WATCHDOG=1" {
                return;
            }
        }
    }

    fn fresh_beat(&self) {
        self.notify.set_nonblocking(true).unwrap();
        let mut packet = [0; 128];
        // The socket has bounded capacity. Consume queued notifications from fixture setup.
        for _ in 0..128 {
            if self.notify.recv(&mut packet).is_err() {
                break;
            }
        }
        self.notify.set_nonblocking(false).unwrap();
        self.beat();
    }

    fn beats(&self, count: usize) {
        for _ in 0..count {
            self.beat();
        }
    }

    fn children(&mut self) -> Vec<u32> {
        let children = self.owner.telemetry_children();
        assert!(
            children.len() <= 1,
            "overlapping telemetry-store children: {children:?}"
        );
        children
    }

    /// Its endpoints are there before it says so, and one that the owner has not heard is still starting: off
    /// ends it at once.
    fn ready(&mut self) -> u32 {
        let child = until(
            WAIT,
            "running monitor to launch a ready telemetry-store child",
            || {
                let child = self.children().first().copied()?;
                ENDPOINTS
                    .iter()
                    .all(|name| connect(&self.dir, name).is_ok())
                    .then_some(child)
            },
        );
        until(WAIT, "the owner to hear that the store is ready", || {
            let said = self.owner.errors();
            let last = said
                .lines()
                .rfind(|line| line.starts_with("telemetry: o"))?;
            last.starts_with("telemetry: on").then_some(child)
        })
    }

    fn off(&mut self) {
        self.set(false);
        self.fresh_beat();
        self.beats(2);
        assert!(
            self.children().is_empty(),
            "monitor retained a child after three OFF ticks"
        );
        assert_unbound(&self.dir);
    }
}

type Snapshot = BTreeMap<PathBuf, (u64, u64, u32, u64, i64, i64)>;

fn snapshot(path: &Path) -> Snapshot {
    fn read(path: &Path, entries: &mut Snapshot) {
        let Ok(meta) = path.symlink_metadata() else {
            return;
        };
        entries.insert(
            path.to_owned(),
            (
                meta.dev(),
                meta.ino(),
                meta.mode(),
                meta.size(),
                meta.mtime(),
                meta.mtime_nsec(),
            ),
        );
        if meta.is_dir() {
            for entry in path.read_dir().unwrap() {
                read(&entry.unwrap().path(), entries);
            }
        }
    }
    let mut entries = BTreeMap::new();
    read(path, &mut entries);
    entries
}

fn expired(dir: &Path) -> PathBuf {
    let path = dir.join("traces/0000000000001-000001.jsonl");
    private_dir(dir);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, format!("{}\n", legacy_span(42, 1))).unwrap();
    path
}

fn gate(root: &Path, operation: &str, path: &Path, cmd: &mut Command) {
    let fifo = Fifo::new(root.join("hold"));
    let so = root.join("hold.so");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/telemetry_hold.c");
    let mut cc = Command::new("cc");
    cc.args(["-shared", "-fPIC", "-Wall", "-Wextra", "-o"])
        .arg(&so)
        .arg(source)
        .arg("-ldl");
    let mut build = Process::spawn(&mut cc, root, "fixture-cc");
    assert!(
        build.finish(WAIT).success(),
        "build disk hold: {}",
        build.errors()
    );
    cmd.env("LD_PRELOAD", so)
        .env("TELEMETRY_TEST_GATE", fifo.0)
        .env("TELEMETRY_TEST_OPERATION", operation)
        .env("TELEMETRY_TEST_PATH", path);
}

fn release_hold(monitor: &Monitor, writer: File) {
    fs::remove_file(monitor.root.path().join("hold")).unwrap();
    drop(writer);
}

/// Watch for transient publication that would be missed by checking only the final directory.
struct Watch(File);

impl Watch {
    fn new(path: &Path) -> Self {
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        assert!(fd >= 0, "create inotify: {}", io::Error::last_os_error());
        let file = unsafe { File::from_raw_fd(fd) };
        let path = CString::new(path.as_os_str().as_bytes()).unwrap();
        let mask = libc::IN_CREATE | libc::IN_MOVED_TO;
        assert!(unsafe { libc::inotify_add_watch(file.as_raw_fd(), path.as_ptr(), mask) } >= 0);
        Self(file)
    }

    fn assert_no_socket_publication(&mut self) {
        let mut buffer = [0_u8; 8192];
        loop {
            let count = match self.0.read(&mut buffer) {
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return,
                Err(error) => panic!("read endpoint notifications: {error}"),
            };
            let mut events = &buffer[..count];
            while !events.is_empty() {
                let mask = u32::from_ne_bytes(events[4..8].try_into().unwrap());
                let length = u32::from_ne_bytes(events[12..16].try_into().unwrap()) as usize;
                assert_eq!(mask & libc::IN_Q_OVERFLOW, 0, "lost endpoint notifications");
                let name = &events[16..16 + length];
                let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
                assert!(
                    !name[..end].ends_with(b".sock"),
                    "endpoint published after OFF: {name:?}"
                );
                events = &events[16 + length..];
            }
        }
    }
}

#[test]
fn off_at_start_does_not_create_diagnostics() {
    let mut monitor = Monitor::new(false, |_, _, _| {});
    monitor.fresh_beat();
    for _ in 0..3 {
        monitor.beat();
        assert!(monitor.children().is_empty(), "started a store while OFF");
    }
    assert_unbound(&monitor.dir);
    assert!(
        !monitor.dir.parent().unwrap().exists(),
        "OFF created a diagnostics folder"
    );
}

#[test]
fn off_at_start_leaves_expired_segments_untouched() {
    let mut before = Snapshot::new();
    let mut monitor = Monitor::new(false, |_, dir, _| {
        expired(dir);
        fs::write(dir.join("counters.json"), r#"{"written":8}"#).unwrap();
        before = snapshot(dir);
    });
    let mut events = Watch::new(&monitor.dir);
    monitor.fresh_beat();
    for _ in 0..3 {
        monitor.beat();
        assert!(monitor.children().is_empty(), "started a store while OFF");
    }
    events.assert_no_socket_publication();
    assert_unbound(&monitor.dir);
    assert_eq!(
        snapshot(&monitor.dir),
        before,
        "OFF changed existing diagnostics"
    );
}

#[test]
fn off_during_held_start_keeps_watchdog_and_publishes_nothing() {
    let mut monitor = Monitor::new(true, |_, dir, _| {
        private_dir(dir);
        Fifo::new(dir.join("counters.json"));
    });
    let fifo = Fifo(monitor.dir.join("counters.json"));
    let writer = fifo.entered("start to block reading counters");
    monitor.fresh_beat();
    let child = monitor.children().first().copied();
    monitor.set(false);
    monitor.beats(3);
    let mut events = Watch::new(&monitor.dir);
    let before = snapshot(&monitor.dir);
    drop(writer);
    monitor.beats(3);
    events.assert_no_socket_publication();
    assert_eq!(
        snapshot(&monitor.dir),
        before,
        "cancelled start changed diagnostics after release"
    );
    assert_unbound(&monitor.dir);
    assert!(
        child.is_some(),
        "store start ran inside the owner instead of a child"
    );
    assert!(
        monitor.children().is_empty(),
        "cancelled starting child was not stopped"
    );
}

#[test]
fn expiry_does_not_run_on_cancelled_start() {
    let mut monitor = Monitor::new(true, |_, dir, _| {
        expired(dir);
        Fifo::new(dir.join("counters.json"));
    });
    let writer =
        Fifo(monitor.dir.join("counters.json")).entered("held counters read before expiry");
    monitor.fresh_beat();
    monitor.set(false);
    monitor.beats(3);
    drop(writer);
    monitor.beats(3);
    assert!(
        monitor
            .dir
            .join("traces/0000000000001-000001.jsonl")
            .exists(),
        "cancelled start expired an existing segment"
    );
    assert_unbound(&monitor.dir);
    assert!(
        monitor.children().is_empty(),
        "cancelled starting child was not stopped"
    );
}

#[test]
fn off_on_cancels_the_held_start_and_reaps_before_restart() {
    let mut monitor = Monitor::new(true, |root, dir, cmd| {
        private_dir(dir);
        gate(root, "bind", &dir.join("sglang.sock"), cmd);
    });
    let writer = Fifo(monitor.root.path().join("hold")).entered("start to block at last bind");
    monitor.fresh_beat();
    let old = monitor.children().first().copied();
    let mut early = connect(&monitor.dir, "engine").ok();
    monitor.set(false);
    monitor.beats(2);
    let mut events = Watch::new(&monitor.dir);
    assert_unbound(&monitor.dir);
    assert!(monitor.children().is_empty(), "OFF kept the starting child");
    if let Some(conn) = &mut early {
        let _ = send(conn, 99..100);
    }
    assert!(
        span_ids(&monitor.dir).is_empty(),
        "held start stored a record while OFF"
    );
    events.assert_no_socket_publication();
    monitor.set(true);
    monitor.beat();
    release_hold(&monitor, writer);
    let new = monitor.ready();
    assert!(old.is_some(), "held start did not have a child");
    assert_ne!(old, Some(new), "ON reused a cancelled child");
    let mut conn = connect(&monitor.dir, "engine").unwrap();
    send(&mut conn, 1..2).unwrap();
    monitor.off();
    assert_eq!(
        span_ids(&monitor.dir),
        vec![1],
        "the restarted child stored an OFF-time record or lost an ON-time record"
    );
}

fn stale_unlink(component: &str) {
    let mut monitor = Monitor::new(true, |root, dir, cmd| {
        private_dir(dir);
        let path = dir.join(format!("{component}.sock"));
        drop(UnixListener::bind(&path).unwrap());
        gate(root, "unlink", &path, cmd);
    });
    let writer = Fifo(monitor.root.path().join("hold")).entered("stale-socket unlink to block");
    monitor.fresh_beat();
    monitor.set(false);
    monitor.beats(3);
    let before = snapshot(&monitor.dir);
    let mut events = Watch::new(&monitor.dir);
    release_hold(&monitor, writer);
    monitor.beats(3);
    events.assert_no_socket_publication();
    assert_eq!(
        snapshot(&monitor.dir),
        before,
        "cancelled start resumed the stale-socket removal after OFF"
    );
    assert_unbound(&monitor.dir);
    assert!(
        monitor.children().is_empty(),
        "cancelled starting child was not stopped"
    );
}

#[test]
fn off_during_first_stale_socket_removal() {
    stale_unlink("app");
}

#[test]
fn off_during_last_stale_socket_removal() {
    stale_unlink("sglang");
}

fn blocked_save(operation: &str) {
    let mut monitor = Monitor::new(false, |root, dir, cmd| {
        private_dir(dir);
        let path = if operation == "write" {
            dir.to_owned()
        } else {
            dir.join("counters.json")
        };
        gate(root, operation, &path, cmd);
    });
    monitor.set(true);
    let child = monitor.ready();
    let mut conn = connect(&monitor.dir, "engine").unwrap();
    send(&mut conn, 1..25).unwrap();
    let gate = Fifo(monitor.root.path().join("hold"));
    let writer = if operation == "write" {
        let writer = gate.entered("record write to block before OFF");
        monitor.fresh_beat();
        monitor.set(false);
        writer
    } else {
        monitor.fresh_beat();
        monitor.set(false);
        // A store may only save counters on shutdown. Catch either the periodic or the final save.
        let writer = gate.entered("counter save to block during OFF");
        monitor.fresh_beat();
        writer
    };
    monitor.beats(4);
    let mut events = Watch::new(&monitor.dir);
    let before = snapshot(&monitor.dir);
    release_hold(&monitor, writer);
    monitor.beats(3);
    events.assert_no_socket_publication();
    assert_eq!(
        snapshot(&monitor.dir),
        before,
        "cancelled save changed diagnostics after the grace period"
    );
    assert_unbound(&monitor.dir);
    assert!(
        monitor.children().is_empty(),
        "owner did not stop the child with a held save: {child}"
    );
}

#[test]
fn held_segment_write_does_not_block_off_or_resume_after_grace() {
    blocked_save("write");
}

#[test]
fn held_counter_save_does_not_block_off_or_resume_after_grace() {
    blocked_save("rename");
}

#[test]
fn off_on_during_a_counters_fifo_read_starts_a_fresh_child() {
    let mut monitor = Monitor::new(true, |_, dir, _| {
        private_dir(dir);
        Fifo::new(dir.join("counters.json"));
    });
    let fifo = Fifo(monitor.dir.join("counters.json"));
    let writer = fifo.entered("start to block reading counters");
    let old = monitor.children().first().copied();
    monitor.fresh_beat();
    monitor.set(false);
    monitor.beats(2);
    assert_unbound(&monitor.dir);
    assert!(monitor.children().is_empty(), "held child survived OFF");
    fs::remove_file(&fifo.0).unwrap();
    fs::write(&fifo.0, "{}\n").unwrap();
    monitor.set(true);
    let new = monitor.ready();
    // The old reader still has no EOF from the fixture. The new child cannot depend on it.
    drop(writer);
    assert!(old.is_some(), "held counters read was not in a child");
    assert_ne!(old, Some(new), "ON reused the cancelled counters reader");
    monitor.off();
}

#[test]
fn fifty_switch_flips_never_overlap_children() {
    let mut monitor = Monitor::new(true, |_, _, _| {});
    monitor.ready();
    monitor.fresh_beat();
    monitor.notify.set_nonblocking(true).unwrap();
    for flip in 0..50 {
        monitor.set(flip % 2 == 1);
        // Observe through the next real switch tick, sampling the child set between ticks.
        until(
            WATCHDOG_MAX,
            "watchdog tick during rapid switch flips",
            || {
                monitor.children();
                let mut packet = [0; 128];
                match monitor.notify.recv(&mut packet) {
                    Ok(count) if &packet[..count] == b"WATCHDOG=1" => Some(()),
                    Ok(_) => None,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => None,
                    Err(error) => panic!("read watchdog: {error}"),
                }
            },
        );
    }
    monitor.notify.set_nonblocking(false).unwrap();
    let child = monitor.ready();
    assert_eq!(
        monitor.children(),
        vec![child],
        "final ON did not settle on one child"
    );
    monitor.off();
}

#[test]
fn switching_off_drains_the_exact_accepted_records() {
    let mut monitor = Monitor::new(true, |_, _, _| {});
    monitor.ready();
    let mut conn = connect(&monitor.dir, "engine").unwrap();
    send(&mut conn, 1..25).unwrap();
    monitor.set(false);
    monitor.fresh_beat();
    hung_up(&mut conn);
    let _ = send(&mut conn, 25..26);
    monitor.beats(3);
    assert!(
        monitor.children().is_empty(),
        "monitor retained the store after OFF"
    );
    assert_drained(&monitor.dir);
}

#[test]
fn sigterm_drains_the_exact_accepted_records() {
    check_direct_drain(MONITOR, true);
}

#[test]
fn service_sigterm_passes_a_clean_stop_to_the_child() {
    let mut monitor = Monitor::new(true, |_, _, _| {});
    let child = Pid::open(monitor.ready()).unwrap();
    let mut conn = connect(&monitor.dir, "engine").unwrap();
    send(&mut conn, 1..25).unwrap();
    monitor.owner.pid.signal(libc::SIGTERM).unwrap();
    monitor.owner.finish(WAIT);
    until(
        Duration::from_secs(3),
        "store to finish draining after service SIGTERM",
        || child.exited().then_some(()),
    );
    let _ = send(&mut conn, 25..26);
    assert_drained(&monitor.dir);
}

#[test]
fn stdin_eof_drains_the_exact_accepted_records() {
    check_direct_drain(MONITOR, false);
}

#[test]
fn a_store_kill_and_crash_get_one_replacement_each_with_backoff() {
    let mut monitor = Monitor::new(true, |_, _, _| {});
    let mut child = monitor.ready();
    let mut delays = Vec::new();
    for signal in [libc::SIGKILL, libc::SIGABRT] {
        let handle = Pid::open(child).unwrap();
        let killed_at = Instant::now();
        handle.signal(signal).unwrap();
        child = until(
            Duration::from_secs(63),
            "one replacement telemetry-store child after a crash",
            || {
                monitor
                    .children()
                    .first()
                    .copied()
                    .filter(|&pid| pid != child)
            },
        );
        delays.push(killed_at.elapsed());
        assert!(
            handle.exited(),
            "replacement started while crashed child was alive"
        );
        assert_eq!(
            monitor.ready(),
            child,
            "a second replacement started for the same failure"
        );
    }
    assert!(
        delays[0] >= Duration::from_secs(5),
        "first restart ignored the 5 s delay: {:?}",
        delays[0]
    );
    assert!(
        delays[1] > delays[0],
        "successive failures did not increase the delay: {delays:?}"
    );
    monitor.off();
    let log = monitor.owner.errors();
    for (name, number) in [("SIGKILL", 9), ("SIGABRT", 6)] {
        let reasons = log
            .lines()
            .filter(|line| {
                let lower = line.to_ascii_lowercase();
                lower.contains("telemetry")
                    && (lower.contains(&name.to_ascii_lowercase())
                        || lower.contains(&format!("signal {number}"))
                        || lower.contains(&format!("signal: {number}")))
            })
            .count();
        assert_eq!(
            reasons, 1,
            "expected exactly one telemetry exit reason for {name}: {log}"
        );
    }
}

#[test]
fn killing_the_owner_closes_the_leash_within_three_seconds() {
    let mut monitor = Monitor::new(true, |_, _, _| {});
    let child = Pid::open(monitor.ready()).unwrap();
    monitor.owner.pid.signal(libc::SIGKILL).unwrap();
    until(
        Duration::from_secs(3),
        "telemetry store to exit after owner death",
        || child.exited().then_some(()),
    );
    monitor.owner.finish(WAIT);
    assert_unbound(&monitor.dir);
}

#[test]
fn unresponsive_child_is_killed_after_grace_and_reaped_before_new_child() {
    let mut monitor = Monitor::new(true, |_, _, _| {});
    let pid = monitor.ready();
    let child = Pid::open(pid).unwrap();
    child.signal(libc::SIGSTOP).unwrap();
    monitor.fresh_beat();
    let off = Instant::now();
    monitor.set(false);
    monitor.beat();
    monitor.set(true);
    let died = until(
        Duration::from_millis(3550).saturating_sub(off.elapsed()),
        "forced stop after the 2 s grace",
        || {
            monitor.children();
            child.exited().then_some(off.elapsed())
        },
    );
    assert!(
        died >= Duration::from_secs(2),
        "owner skipped the 2 s graceful stop window: {died:?}"
    );
    let new = until(
        Duration::from_secs(5),
        "replacement after stopping an unresponsive child",
        || {
            let next = monitor.children().first().copied()?;
            if next == pid {
                return None;
            }
            assert!(child.exited(), "replacement preceded the forced stop");
            assert!(
                !Path::new(&format!("/proc/{pid}")).exists(),
                "old child was not reaped before replacement"
            );
            Some(next)
        },
    );
    assert_eq!(monitor.ready(), new);
    monitor.off();
}

#[test]
fn the_stop_deadline_survives_a_held_monitor_loop() {
    let mut monitor = Monitor::new(true, |root, dir, cmd| {
        gate(root, "write", dir, cmd);
        cmd.env("TELEMETRY_TEST_WATCHDOG_GATE", root.join("hold-watchdog"));
    });
    let pid = monitor.ready();
    let child = Pid::open(pid).unwrap();
    // An actual store stays alive in an interruptible disk write after its leash is closed.
    let mut peer = connect(&monitor.dir, "engine").unwrap();
    send(&mut peer, 1..25).unwrap();
    let _disk = Fifo(monitor.root.path().join("hold")).entered("store to block in a segment write");

    // A second read end observes the last writer closing without reading anything from the store.
    let leash = File::open(format!("/proc/{pid}/fd/0")).unwrap();
    let mut was_open = Instant::now();
    monitor.set(false);
    let closed = until(WAIT, "owner to close the store leash", || {
        let checked = Instant::now();
        let mut fd = libc::pollfd {
            fd: leash.as_raw_fd(),
            events: 0,
            revents: 0,
        };
        assert!(unsafe { libc::poll(&mut fd, 1, 0) } >= 0);
        if fd.revents & libc::POLLHUP != 0 {
            return Some(Instant::now());
        }
        was_open = checked;
        None
    });

    // Hold the real watchdog send on the main loop, leaving all other threads runnable.
    let watchdog = Fifo::new(monitor.root.path().join("hold-watchdog"));
    let latest = closed + Duration::from_millis(2500);
    let hold = until(
        latest.saturating_duration_since(Instant::now()),
        "monitor to enter its held watchdog send",
        || {
            assert!(
                !child.exited(),
                "store exited before the held watchdog send"
            );
            watchdog.writer()
        },
    );
    let exited = until(
        latest.saturating_duration_since(Instant::now()),
        "store to exit within 2.5 s of leash close while the monitor loop is held",
        || child.exited().then(Instant::now),
    );
    assert!(exited <= latest, "store missed the 2.5 s deadline");
    assert!(
        exited.duration_since(was_open) >= Duration::from_secs(2),
        "store was killed before the 2 s graceful-stop window"
    );
    assert!(!monitor.owner.pid.exited());
    fs::remove_file(watchdog.0).unwrap();
    drop(hold);
    monitor.fresh_beat();
}

#[test]
fn a_held_switch_read_leaves_the_watchdog_running() {
    let monitor = Monitor::new(false, |_, _, _| {});
    monitor.fresh_beat();
    let path = monitor.root.path().join("config.toml");
    fs::remove_file(&path).unwrap();
    let switch_read = Fifo::new(path);
    let hold = switch_read.entered("owner to open the telemetry switch FIFO");
    // Open succeeded on both ends. With a writer still connected and no bytes or EOF, read stays held.
    monitor.fresh_beat();
    monitor.beats(2);
    monitor.set(false);
    drop(hold);
}

#[test]
fn a_store_with_full_stdout_waits_for_ready_before_doing_disk_work() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let mut cmd = Command::new(MONITOR);
    let dir = configure(&mut cmd, root.path());
    cmd.arg("telemetry-store").arg("--dir").arg(&dir);
    let old = expired(&dir);

    let (mut output, mut child_stdout) = io::pipe().unwrap();
    let size = unsafe { libc::fcntl(child_stdout.as_raw_fd(), libc::F_GETPIPE_SZ) };
    assert!(size > 0);
    let filler = vec![b'.'; size as usize];
    child_stdout.write_all(&filler).unwrap();
    assert_eq!(
        unsafe { libc::fcntl(output.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
        0
    );
    let mut child = Process::spawn_with_stdout(&mut cmd, root.path(), "store", child_stdout.into());
    // Command retains its copy of the write end until dropped.
    drop(cmd);
    let mut peer = until(
        WAIT,
        "all endpoints to listen with stdout still full",
        || {
            if ENDPOINTS.iter().all(|name| connect(&dir, name).is_ok()) {
                return connect(&dir, "engine").ok();
            }
            None
        },
    );
    send(&mut peer, 1..2).unwrap();

    // Keep the full pipe across a batch period and check the socket and filesystem throughout.
    let held_until = Instant::now() + WATCHDOG_MAX;
    until(WAIT, "ready to remain held across a batch period", || {
        assert!(
            !child.pid.exited(),
            "store exited while ready was held: {}",
            child.errors()
        );
        assert!(
            old.exists(),
            "expired segment removed before ready could be written"
        );
        assert!(
            span_ids(&dir).is_empty(),
            "peer record stored before ready could be written"
        );
        assert!(
            !dir.join("counters.json").exists(),
            "counters saved before ready could be written"
        );
        // A Unix stream charges the sender for the frame until the receiver consumes it.
        let mut queued: libc::c_int = 0;
        if unsafe { libc::ioctl(peer.as_raw_fd(), libc::TIOCOUTQ, &mut queued) } == -1 {
            panic!("inspect peer send queue: {}", io::Error::last_os_error());
        }
        assert!(
            queued > 0,
            "peer frame consumed before ready could be written"
        );
        (Instant::now() >= held_until).then_some(())
    });

    // The full pipe contains exactly the filler followed by the child's first protocol line.
    let mut bytes = vec![0; filler.len() + b"ready\n".len()];
    let mut read = 0;
    until(WAIT, "first line on the store stdout", || {
        match output.read(&mut bytes[read..]) {
            Ok(0) => panic!("store stdout closed before ready"),
            Ok(n) => read += n,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return None,
            Err(error) => panic!("read store stdout: {error}"),
        }
        (read == bytes.len()).then_some(())
    });
    assert_eq!(&bytes[..filler.len()], filler);
    assert_eq!(&bytes[filler.len()..], b"ready\n");
    until(
        WAIT,
        "record stored and expired segment removed after ready",
        || (span_ids(&dir) == [1] && !old.exists()).then_some(()),
    );
    drop(peer);
    drop(child.child.stdin.take());
    assert!(child.finish(WAIT).success(), "{}", child.errors());
    assert!(dir.join("counters.json").exists());
}

#[test]
fn an_unread_socket_costs_producer_records_that_are_reported_after_recovery() {
    use ragon_log::telemetry::{Operation, Outcome, Producer, Record, TraceContext, view};

    let root = tempfile::tempdir_in("/tmp").unwrap();
    let dir = root.path().join("telemetry");
    private_dir(&dir);
    let path = dir.join("web.sock");
    let listener = UnixListener::bind(&path).unwrap();
    listener.set_nonblocking(true).unwrap();

    let producer = Producer::start(true, "web", &dir).unwrap();
    let operation = Operation::registered("web", "web.submit").unwrap();
    let span = |trace: &TraceContext| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        Record::span(
            operation,
            trace,
            None,
            now.as_nanos() as u64,
            5,
            Outcome::Ok,
        )
    };
    let flood = span(&TraceContext::root().unwrap());
    assert!(producer.emit(&flood));
    let unread_peer = until(
        WAIT,
        "producer to connect to the live listener",
        || match listener.accept() {
            Ok((peer, _)) => Some(peer),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => None,
            Err(error) => panic!("accept producer: {error}"),
        },
    );
    let (progress, result) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for _ in 0..4096 {
            producer.emit(&flood);
        }
        let stalled = !producer.flush(Duration::from_millis(100));
        let before = producer.dropped().get("queue_full").copied().unwrap_or(0);
        let refused = (0..4096).filter(|_| !producer.emit(&flood)).count();
        let after = producer.dropped().get("queue_full").copied().unwrap_or(0);
        let _ = progress.send((producer, stalled, refused, after - before));
    });
    let (producer, stalled, refused, lost) = result
        .recv_timeout(Duration::from_secs(2))
        .expect("producer stopped making progress on a live unread socket");
    assert!(
        stalled,
        "the connected but unread socket did not stall the sender"
    );
    assert!(
        refused > 0,
        "producer never refused a record while its own queue was full"
    );
    assert_eq!(
        lost, refused as u64,
        "producer did not count its own queue losses"
    );

    drop(unread_peer);
    drop(listener);
    fs::remove_file(path).unwrap();
    assert!(producer.flush(WAIT));
    let mut store = store(MONITOR, root.path(), &dir);
    store.ready();

    let fresh = TraceContext::root().unwrap();
    let record = span(&fresh);
    until(WAIT, "the recovered producer's new trace in Admin", || {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        if view::trace(&dir, now.as_millis() as u64, &fresh.trace_id()).is_some() {
            return Some(());
        }
        producer.emit(&record);
        assert!(producer.flush(Duration::from_millis(250)));
        None
    });
    let expected = producer.dropped()["queue_full"];
    drop(store.child.stdin.take());
    assert!(store.finish(WAIT).success(), "{}", store.errors());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    assert_eq!(
        view::overview(&dir, now.as_millis() as u64, 1)["dropped"]["queue_full"].as_u64(),
        Some(expected),
        "Admin did not see the producer's queue losses after recovery"
    );
}

#[test]
fn startup_reads_counters_only_once() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let dir = root.path().join("store");
    private_dir(&dir);
    let fifo = Fifo::new(dir.join("counters.json"));
    let mut child = store(MONITOR, root.path(), &dir);
    let mut writer = fifo.entered("telemetry-store startup to read counters.json");
    // EOF on the first reader. Leave the pathname a FIFO so a second open blocks forever.
    use std::io::Write;
    writer.write_all(b"{}\n").unwrap();
    drop(writer);
    child.ready();
    // Restore the ordinary target for the final atomic save.
    fs::remove_file(&fifo.0).unwrap();
    drop(child.child.stdin.take());
    assert_eq!(child.finish(WAIT).code(), Some(0));
}

#[test]
fn cleanup_does_not_unlink_a_replacement_endpoint() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let dir = root.path().join("store");
    let mut child = store(MONITOR, root.path(), &dir);
    child.ready();
    let path = dir.join("app.sock");
    fs::remove_file(&path).unwrap();
    // A real listener with a different inode takes the pathname while the old socket is still open.
    let replacement = UnixListener::bind(&path).unwrap();
    let identity = inode(&path);
    drop(child.child.stdin.take());
    assert_eq!(child.finish(WAIT).code(), Some(0));
    assert_eq!(
        inode(&path),
        identity,
        "store unlinked another listener's socket"
    );
    assert!(connect(&dir, "app").is_ok());
    drop(replacement);
}

#[test]
fn an_unavailable_endpoint_fails_atomically_and_names_the_cause() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    for link in [false, true] {
        let dir = root.path().join(if link { "link" } else { "file" });
        private_dir(&dir);
        let path = dir.join("sglang.sock");
        if link {
            let target = root.path().join("untouched");
            fs::write(&target, b"sentinel").unwrap();
            std::os::unix::fs::symlink(target, &path).unwrap();
        } else {
            fs::write(&path, b"sentinel").unwrap();
        }
        let identity = inode(&path);
        let mut child = store(MONITOR, root.path(), &dir);
        assert_eq!(
            child.finish(WAIT).code(),
            Some(4),
            "unavailable endpoint must exit 4; {}",
            child.errors()
        );
        assert_eq!(
            inode(&path),
            identity,
            "the conflicting file or link was changed"
        );
        assert_eq!(fs::read(path).unwrap(), b"sentinel");
        assert_unbound(&dir);
        assert!(
            !fs::read_to_string(&child.stdout)
                .unwrap()
                .lines()
                .any(|line| line == "ready")
        );
        let errors = child.errors();
        assert_eq!(
            errors.lines().count(),
            1,
            "expected one endpoint failure diagnostic: {errors}"
        );
        assert!(
            errors.contains("sglang") && errors.split_whitespace().count() > 1,
            "missing endpoint or reason: {errors}"
        );
    }
}
