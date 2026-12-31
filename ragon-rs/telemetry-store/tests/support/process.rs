//! Linux fixtures shared by the two shipped telemetry-store entry points.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const ENDPOINTS: [&str; 11] = [
    "app",
    "web",
    "app-server",
    "chat",
    "signal",
    "matrix",
    "launcher",
    "gate",
    "admin",
    "engine",
    "sglang",
];
pub const WAIT: Duration = Duration::from_secs(8);
pub const WATCHDOG_MAX: Duration = Duration::from_millis(1500);

pub fn until<T>(limit: Duration, what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(result) = check() {
            return result;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub fn private_dir(path: &Path) {
    fs::create_dir_all(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

pub fn switch(root: &Path, on: bool) {
    let temp = root.join("config.next");
    fs::write(&temp, format!("[features]\ntelemetry = {on}\n")).unwrap();
    fs::rename(temp, root.join("config.toml")).unwrap();
}

pub fn configure(cmd: &mut Command, root: &Path) -> PathBuf {
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root)
        .env("CODEX_HOME", root)
        .env("XDG_CONFIG_HOME", root.join("cfg"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_RUNTIME_DIR", root)
        .current_dir(root);
    root.join("state/dreamference/logs/telemetry")
}

/// Track children by pidfd so cleanup cannot signal a recycled pid.
pub struct Pid(OwnedFd);

impl Pid {
    pub fn open(pid: u32) -> Option<Self> {
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) as i32 };
        (fd >= 0).then(|| Self(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    pub fn signal(&self, signal: i32) -> io::Result<()> {
        let result = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                self.0.as_raw_fd(),
                signal,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub fn exited(&self) -> bool {
        let mut fd = libc::pollfd {
            fd: self.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        unsafe { libc::poll(&mut fd, 1, 0) == 1 }
    }
}

pub struct Process {
    pub child: Child,
    pub pid: Pid,
    descendants: BTreeMap<u32, Pid>,
    pub stdout: PathBuf,
    pub stderr: PathBuf,
}

impl Process {
    pub fn spawn(cmd: &mut Command, root: &Path, label: &str) -> Self {
        let stdout = File::create(root.join(format!("{label}.stdout"))).unwrap();
        Self::spawn_with_stdout(cmd, root, label, stdout.into())
    }

    pub fn spawn_with_stdout(cmd: &mut Command, root: &Path, label: &str, output: Stdio) -> Self {
        // Reap adopted test grandchildren ourselves if their real owner is killed.
        assert_eq!(
            unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) },
            0,
            "enable test orphan reaping: {}",
            io::Error::last_os_error(),
        );
        let stdout = root.join(format!("{label}.stdout"));
        let stderr = root.join(format!("{label}.stderr"));
        cmd.stdin(Stdio::piped())
            .stdout(output)
            .stderr(File::create(&stderr).unwrap());
        // Fault cases deliberately deliver SIGABRT. No test should write a core file.
        unsafe {
            cmd.pre_exec(|| {
                let limit = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                if libc::setrlimit(libc::RLIMIT_CORE, &limit) == 0 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                }
            });
        }
        let mut child = cmd.spawn().unwrap();
        let Some(pid) = Pid::open(child.id()) else {
            let error = io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.try_wait();
            panic!("cannot track test process: {error}");
        };
        Self {
            child,
            pid,
            descendants: BTreeMap::new(),
            stdout,
            stderr,
        }
    }

    pub fn telemetry_children(&mut self) -> Vec<u32> {
        self.collect();
        self.descendants
            .iter()
            .filter_map(|(&pid, handle)| {
                let args = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
                (!handle.exited()
                    && args.split(|&byte| byte == 0).nth(1) == Some(b"telemetry-store"))
                .then_some(pid)
            })
            .collect()
    }

    fn collect(&mut self) {
        if self.pid.exited() {
            return;
        }
        let mut pending = vec![self.child.id()];
        let mut seen = BTreeSet::new();
        while let Some(parent) = pending.pop() {
            let Ok(tasks) = fs::read_dir(format!("/proc/{parent}/task")) else {
                continue;
            };
            for task in tasks.flatten() {
                let children = fs::read_to_string(task.path().join("children")).unwrap_or_default();
                for pid in children
                    .split_whitespace()
                    .filter_map(|pid| pid.parse::<u32>().ok())
                {
                    if seen.insert(pid) {
                        pending.push(pid);
                        if !self.descendants.contains_key(&pid)
                            && let Some(handle) = Pid::open(pid)
                        {
                            self.descendants.insert(pid, handle);
                        }
                    }
                }
            }
        }
    }

    pub fn finish(&mut self, limit: Duration) -> ExitStatus {
        until(limit, "process to exit", || {
            self.collect();
            self.child.try_wait().unwrap()
        })
    }

    pub fn ready(&mut self) {
        until(WAIT, "telemetry-store to announce ready", || {
            let stdout = fs::read_to_string(&self.stdout).unwrap();
            let status = self.child.try_wait().unwrap();
            assert!(
                status.is_none(),
                "telemetry-store exited before ready: {status:?}; {}",
                self.errors()
            );
            stdout.lines().any(|line| line == "ready").then_some(())
        });
    }

    pub fn errors(&self) -> String {
        fs::read_to_string(&self.stderr).unwrap()
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // Freeze the owner before discovering any final children it launched.
        let _ = self.pid.signal(libc::SIGSTOP);
        let deadline = Instant::now() + Duration::from_millis(250);
        while !self.pid.exited() && Instant::now() < deadline {
            let stat =
                fs::read_to_string(format!("/proc/{}/stat", self.child.id())).unwrap_or_default();
            if stat
                .rsplit_once(") ")
                .is_some_and(|(_, fields)| fields.starts_with("T "))
            {
                self.collect();
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = self.pid.signal(libc::SIGKILL);
        for child in self.descendants.values() {
            let _ = child.signal(libc::SIGKILL);
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let owner_done = self.child.try_wait().ok().flatten().is_some();
            let children_done = self.descendants.iter().all(|(&pid, handle)| {
                if !handle.exited() {
                    return false;
                }
                // A pidfd poll guarantees termination but the adopted child still needs waitpid.
                let _ = unsafe {
                    libc::waitpid(pid as libc::pid_t, std::ptr::null_mut(), libc::WNOHANG)
                };
                true
            });
            if owner_done && children_done {
                break;
            }
            if Instant::now() >= deadline {
                eprintln!("test fixture processes did not exit after SIGKILL");
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

pub fn store(program: &str, root: &Path, dir: &Path) -> Process {
    let mut cmd = Command::new(program);
    configure(&mut cmd, root);
    cmd.arg("telemetry-store").arg("--dir").arg(dir);
    Process::spawn(&mut cmd, root, "store")
}

pub fn connect(dir: &Path, component: &str) -> io::Result<UnixStream> {
    let path = dir.join(format!("{component}.sock"));
    let name = path.as_os_str().as_bytes();
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    assert!(
        name.len() < address.sun_path.len(),
        "test endpoint path too long"
    );
    address.sun_family = libc::AF_UNIX as _;
    for (out, &byte) in address.sun_path.iter_mut().zip(name) {
        *out = byte as _;
    }
    let raw = unsafe {
        libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let length = std::mem::offset_of!(libc::sockaddr_un, sun_path) + name.len() + 1;
    let result = unsafe {
        libc::connect(
            fd.as_raw_fd(),
            (&raw const address).cast(),
            length as libc::socklen_t,
        )
    };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    let conn = UnixStream::from(fd);
    conn.set_nonblocking(false)?;
    conn.set_write_timeout(Some(Duration::from_millis(200)))?;
    Ok(conn)
}

pub fn assert_unbound(dir: &Path) {
    for component in ENDPOINTS {
        assert!(
            connect(dir, component).is_err(),
            "{component} endpoint is still listening"
        );
    }
}

pub fn legacy_span(id: u8, timestamp: u128) -> String {
    format!(
        r#"{{"schema_version":1,"ts":{timestamp},"component":"engine","operation":"engine.request","trace_id":"{id:032x}","span_id":"{id:016x}","duration_ns":1000,"outcome":"ok"}}"#
    )
}

/// Send identifiable OTLP spans using the public producer encoding.
pub fn send(conn: &mut UnixStream, ids: std::ops::Range<u8>) -> io::Result<()> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let mut frames = Vec::new();
    for id in ids {
        use ragon_log::telemetry::Record;
        use ragon_log::telemetry::otlp::{Message, encode};
        let record = Record::from_json(legacy_span(id, timestamp).as_bytes()).unwrap();
        let payload = encode(&Message::Record(record));
        frames.extend((payload.len() as u32).to_be_bytes());
        frames.extend(payload.bytes());
    }
    conn.write_all(&frames)
}

/// Waits until the store has ended this connection. At the sign to stop it takes what has arrived, so only a
/// record sent after this is surely too late. Shorter than the two seconds after which an owner ends it by
/// force, which hangs up too.
pub fn hung_up(conn: &mut UnixStream) {
    conn.set_read_timeout(Some(WATCHDOG_MAX)).unwrap();
    match std::io::Read::read(conn, &mut [0; 16]) {
        Ok(0) => {}
        Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
        other => panic!("the store kept a connection after the sign to stop: {other:?}"),
    }
}

pub fn span_ids(dir: &Path) -> Vec<u8> {
    let mut ids = Vec::new();
    if let Ok(files) = fs::read_dir(dir.join("otlp")) {
        for entry in files {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|ext| ext != "jsonl") {
                continue;
            }
            for line in fs::read_to_string(path).unwrap().lines() {
                let Ok(batch) = serde_json::from_str::<serde_json::Value>(line) else {
                    continue;
                };
                for resource in batch["resourceSpans"].as_array().into_iter().flatten() {
                    for scope in resource["scopeSpans"].as_array().into_iter().flatten() {
                        for span in scope["spans"].as_array().into_iter().flatten() {
                            if let Some(id) = span["spanId"]
                                .as_str()
                                .and_then(|id| u8::from_str_radix(id, 16).ok())
                            {
                                ids.push(id);
                            }
                        }
                    }
                }
            }
        }
    }
    ids.sort_unstable();
    ids
}

pub fn assert_drained(dir: &Path) {
    assert_eq!(
        span_ids(dir),
        (1..25).collect::<Vec<_>>(),
        "stop must persist exactly the 24 pre-stop spans"
    );
    let counters: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("counters.json")).unwrap()).unwrap();
    assert_eq!(
        counters["written"].as_u64(),
        Some(24),
        "clean stop did not save its final written count",
    );
    assert_unbound(dir);
}

pub fn check_direct_drain(program: &str, signal: bool) {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let dir = root.path().join("telemetry");
    switch(root.path(), false);
    let mut child = store(program, root.path(), &dir);
    child.ready();
    for component in ENDPOINTS {
        assert!(
            connect(&dir, component).is_ok(),
            "ready without {component} endpoint"
        );
    }
    let mut conn = connect(&dir, "engine").unwrap();
    send(&mut conn, 1..25).unwrap();
    if signal {
        child.pid.signal(libc::SIGTERM).unwrap();
    } else {
        drop(child.child.stdin.take());
    }
    until(
        Duration::from_secs(3),
        "store to close its receiver on stop",
        || connect(&dir, "engine").is_err().then_some(()),
    );
    hung_up(&mut conn);
    let _ = send(&mut conn, 25..26);
    let status = child.finish(Duration::from_secs(3));
    assert_eq!(
        status.code(),
        Some(0),
        "clean store stop: {status}; {}",
        child.errors()
    );
    assert_drained(&dir);
}

pub fn inode(path: &Path) -> (u64, u64) {
    let metadata = fs::symlink_metadata(path).unwrap();
    (metadata.dev(), metadata.ino())
}

pub struct Fifo(pub PathBuf);

impl Fifo {
    pub fn new(path: PathBuf) -> Self {
        let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        assert_eq!(
            unsafe { libc::mkfifo(name.as_ptr(), 0o600) },
            0,
            "mkfifo {path:?}"
        );
        Self(path)
    }

    pub fn writer(&self) -> Option<File> {
        match OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&self.0)
        {
            Ok(file) => Some(file),
            Err(error) if error.raw_os_error() == Some(libc::ENXIO) => None,
            Err(error) => panic!("open FIFO {:?}: {error}", self.0),
        }
    }

    pub fn entered(&self, what: &str) -> File {
        until(WAIT, what, || self.writer())
    }
}
