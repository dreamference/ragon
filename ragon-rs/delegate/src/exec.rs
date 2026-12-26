//! Process plumbing shared by the exact tools (`run_test`, `git_log`, `diff_stat`) and `task`
//! (`specs/DREAMFERENCE_RAGON_CLAUDE_PLUGIN.md` §4.2, §6.2).
//!
//! Everything that starts a process goes through the [`Runner`] trait, so the unit tests replace
//! `git`, the test runners, `ruff`, `systemctl` and `ragon exec` with a script and need no network,
//! no model and no toolchain. [`SystemRunner`] is the real one: a process group per run (a Job
//! Object on Windows), a hard timeout that kills the group, an output tail bounded in memory, and,
//! for the heavy runs, the `ragon-batch.slice` scope at `nice 10` so the owner's browser and the
//! model server stay responsive.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub use crate::lookup::check_relative;

/// How long a run's pipes may stay open once its command has ended. Only a program the command left
/// behind can hold one longer, and that one is not waited for.
const PIPES_CLOSE: Duration = Duration::from_secs(1);
/// Bytes of a run's output kept (the tail).
pub const TAIL_BYTES: usize = 128 * 1024;
/// The systemd slice for background work on the model host.
pub const BATCH_SLICE: &str = "ragon-batch.slice";

/// One process to run.
#[derive(Debug, Clone)]
pub struct RunSpec {
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub timeout_s: u64,
    /// Run in `ragon-batch.slice` at `nice 10`.
    pub batch: bool,
}

impl RunSpec {
    pub fn new(argv: &[&str], cwd: &Path, timeout_s: u64) -> Self {
        Self {
            argv: argv.iter().map(|s| s.to_string()).collect(),
            cwd: cwd.to_path_buf(),
            env: Vec::new(),
            timeout_s,
            batch: false,
        }
    }
}

/// What a run left behind.
#[derive(Debug, Clone, Default)]
pub struct RunOutput {
    /// The exit code; `None` when the run was killed.
    pub exit: Option<i32>,
    /// The last [`TAIL_BYTES`] of stdout and stderr, interleaved by arrival.
    pub output: String,
    pub timed_out: bool,
    pub elapsed_s: u64,
}

/// What the tools need from the machine, injectable for tests.
pub trait Runner {
    /// Runs one process to its end or its timeout.
    fn run(&self, spec: &RunSpec) -> Result<RunOutput, String>;
}

/// The real runner.
pub struct SystemRunner;

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|d| d.join(program).is_file()))
        .unwrap_or(false)
}

/// True when `systemd-run --user --scope` works here (probed once).
fn scope_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        on_path("systemd-run")
            && Command::new("systemd-run")
                .args(["--user", "--scope", "--quiet", &format!("--slice={BATCH_SLICE}"), "true"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
    })
}

fn batch_wrap(argv: Vec<String>) -> Vec<String> {
    let mut wrapped: Vec<String> = Vec::new();
    if scope_available() {
        wrapped.extend(
            ["systemd-run", "--user", "--scope", "--quiet", &format!("--slice={BATCH_SLICE}")]
                .map(String::from),
        );
    }
    if on_path("nice") {
        wrapped.extend(["nice", "-n", "10"].map(String::from));
    }
    wrapped.extend(argv);
    wrapped
}

fn drain(mut source: impl Read + Send + 'static, tail: Arc<Mutex<Vec<u8>>>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        while let Ok(n) = source.read(&mut chunk) {
            if n == 0 {
                break;
            }
            if let Ok(mut buf) = tail.lock() {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > TAIL_BYTES {
                    let excess = buf.len() - TAIL_BYTES;
                    buf.drain(..excess);
                }
            }
        }
    })
}

/// The user bus directory for `systemctl --user` when `XDG_RUNTIME_DIR` is unset: `/run/user/<uid>`
/// if it exists (an SSH job or a unit often runs without the variable).
pub fn user_runtime_dir(current: Option<&str>, root: &Path, uid: u32) -> Option<PathBuf> {
    if current.is_some_and(|v| !v.is_empty()) {
        return None;
    }
    let dir = root.join(uid.to_string());
    dir.is_dir().then_some(dir)
}

/// Points a `systemctl` command at the user bus when the environment lacks `XDG_RUNTIME_DIR`.
pub fn fix_user_bus(cmd: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let current = std::env::var("XDG_RUNTIME_DIR").ok();
        if let Ok(meta) = std::fs::metadata("/proc/self") {
            if let Some(dir) = user_runtime_dir(current.as_deref(), Path::new("/run/user"), meta.uid()) {
                cmd.env("XDG_RUNTIME_DIR", dir);
            }
        }
    }
    #[cfg(not(unix))]
    let _ = cmd;
}

/// Windows has no process groups to kill: a Job Object holds a command and all it starts, whatever
/// becomes of their parents. The command is started suspended and runs only once the job holds it.
/// Closing the job ends nothing, so what a finished command left running stays, as on Linux and macOS.
#[cfg(windows)]
mod job {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> *mut c_void;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn TerminateJobObject(job: *mut c_void, exit_code: u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtResumeProcess(process: *mut c_void) -> i32;
    }

    pub struct Job {
        handle: *mut c_void,
        leader: i32,
    }

    /// To be called before `command` is started.
    pub fn prepare(command: &mut Command) {
        command.creation_flags(0x4 /* CREATE_SUSPENDED */);
    }

    impl Job {
        /// `child` was started after [`prepare`] and runs from here on. After an error it has not run.
        pub fn around(child: &Child) -> Result<Self, String> {
            let refused = |what: &str| format!("Windows does not {what} ({}), so a time limit could not end every program of the command", std::io::Error::last_os_error());
            // SAFETY: an unnamed job with default attributes; the child's handle lives as long as `child`.
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    return Err(refused("make a job for the command"));
                }
                let job = Self { handle, leader: child.id() as i32 };
                if AssignProcessToJobObject(handle, child.as_raw_handle()) == 0 {
                    return Err(refused("put the command in its job"));
                }
                match NtResumeProcess(child.as_raw_handle()) {
                    0.. => Ok(job),
                    status => Err(format!("Windows does not start the command in its job (status {status:#x})")),
                }
            }
        }

        /// Ends every process in the job; returns the command's number when Windows refuses.
        pub fn end(&mut self) -> Vec<i32> {
            // SAFETY: the handle is this job's own and still open.
            let ended = unsafe { TerminateJobObject(self.handle, 1) } != 0;
            if ended { Vec::new() } else { vec![self.leader] }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: the handle is this job's own, closed once.
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

/// A command and every program it started, also one that left its process group or its session and
/// one whose parent has ended.
///
/// Linux: the command is the parent of every program below it that loses its own
/// (`PR_SET_CHILD_SUBREAPER`), so while it runs all of them are its descendants.
///
/// macOS: the command answers for itself, and every program it starts, at any remove, names it as the
/// process that answers for it, whatever happens to its parent, group or session. A command for which
/// macOS does not say so is refused: it is stopped until that is known, so nothing of it has run.
#[cfg(unix)]
mod tree {
    use std::collections::BTreeMap;
    use std::process::Child;
    #[cfg(target_os = "linux")]
    use std::process::Command;
    use std::time::{Duration, Instant};

    #[cfg(target_os = "linux")]
    const SIGSTOP: i32 = 19;
    #[cfg(not(target_os = "linux"))]
    const SIGSTOP: i32 = 17;
    const SIGKILL: i32 = 9;
    /// How long programs that keep starting others are followed at the end.
    const CHASE: Duration = Duration::from_secs(2);

    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
        #[cfg(target_os = "linux")]
        fn prctl(option: i32, ...) -> i32;
        #[cfg(not(target_os = "linux"))]
        fn getsid(pid: i32) -> i32;
    }

    /// To be called last before `command` is started.
    #[cfg(target_os = "linux")]
    pub fn prepare(command: &mut Command) -> Result<(), String> {
        use std::os::unix::process::CommandExt;
        if let Some(error) = table().error {
            return Err(format!("cannot inspect processes before starting the command: {error}"));
        }
        command.process_group(0);
        // SAFETY: between fork and exec; one system call that allocates nothing.
        unsafe {
            command.pre_exec(|| match prctl(36 /* PR_SET_CHILD_SUBREAPER, kept over exec */, 1usize, 0usize, 0usize, 0usize) {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            });
        }
        Ok(())
    }

    #[cfg(not(target_os = "linux"))]
    pub use mac::prepare;

    struct Process {
        pid: i32,
        parent: i32,
        /// With the number, what names one process and no later one.
        started: u64,
    }

    #[derive(Default)]
    struct Snapshot {
        processes: Vec<Process>,
        error: Option<std::io::Error>,
    }

    impl Snapshot {
        /// Keep usable records for cleanup even when another read fails.
        fn read<T>(&mut self, value: std::io::Result<T>) -> Option<T> {
            match value {
                Ok(value) => Some(value),
                Err(error) => {
                    self.error.get_or_insert(error);
                    None
                }
            }
        }
    }

    #[derive(Debug)]
    pub struct Tree {
        leader: i32,
        /// Start by number, of every program found so far.
        seen: BTreeMap<i32, u64>,
        #[cfg(not(target_os = "linux"))]
        answers: mac::Answers,
        #[cfg(not(target_os = "linux"))]
        started: u64,
    }

    impl Tree {
        /// `leader` was started after [`prepare`]. An error means that it has been ended before it ran.
        #[cfg(target_os = "linux")]
        pub fn of(leader: &Child) -> Result<Self, String> {
            Ok(Self { leader: leader.id() as i32, seen: BTreeMap::new() })
        }

        /// `leader` was started after [`prepare`]. An error means that it has been ended before it ran.
        #[cfg(not(target_os = "linux"))]
        pub fn of(leader: &Child) -> Result<Self, String> {
            const SIGCONT: i32 = 19;
            let leader = leader.id() as i32;
            let answers = mac::answers()?;
            let snapshot = table();
            if let Some(error) = snapshot.error {
                return Err(format!("cannot inspect processes before starting the command: {error}"));
            }
            let own = snapshot.processes.into_iter().find(|one| one.pid == leader);
            match own {
                // SAFETY: a plain question about a number.
                Some(own) if unsafe { answers(leader) } == leader => {
                    signal(leader, SIGCONT);
                    Ok(Self { leader, seen: BTreeMap::new(), answers, started: own.started })
                }
                _ => {
                    signal(leader, SIGKILL);
                    Err("macOS does not say which programs are the command's, so a time limit could not end them all".to_string())
                }
            }
        }

        #[cfg(target_os = "linux")]
        fn is_marked(&self, _: &Process) -> std::io::Result<bool> {
            Ok(false)
        }

        /// Whether macOS names the command as the one that answers for `one`, or `one` is in its
        /// session. What an earlier command of the same number left had started before this one.
        #[cfg(not(target_os = "linux"))]
        fn is_marked(&self, one: &Process) -> std::io::Result<bool> {
            if one.started <= self.started {
                return Ok(false);
            }
            // SAFETY: plain questions about a number.
            let responsible = unsafe { (self.answers)(one.pid) };
            let session = unsafe { getsid(one.pid) };
            if responsible == self.leader || session == self.leader {
                return Ok(true);
            }
            if responsible < 0 || session < 0 {
                if mac::vanished(one.pid) {
                    return Ok(false);
                }
                return Err(std::io::Error::other("cannot determine process ownership"));
            }
            Ok(false)
        }

        fn is_seen(&self, one: &Process) -> bool {
            self.seen.get(&one.pid) == Some(&one.started)
        }

        /// The command's programs that run now, without the command itself.
        fn look(&mut self) -> Snapshot {
            let mut snapshot = table();
            let processes = std::mem::take(&mut snapshot.processes);
            let (mut own, mut rest): (Vec<Process>, Vec<Process>) = processes
                .into_iter()
                .filter(|one| one.pid != self.leader)
                .partition(|one| self.is_seen(one) || snapshot.read(self.is_marked(one)).unwrap_or(false));
            let mut parents: Vec<i32> = own.iter().map(|one| one.pid).collect();
            parents.push(self.leader);
            while let Some(parent) = parents.pop() {
                let (children, others) = rest.into_iter().partition(|one| one.parent == parent);
                rest = others;
                parents.extend(children.iter().map(|one: &Process| one.pid));
                own.extend(children);
            }
            snapshot.processes = own;
            snapshot
        }

        /// Ends the command and its programs; returns those that still run. The command has not been
        /// waited for, so its number is still its own.
        pub fn end(&mut self) -> Result<Vec<i32>, String> {
            // Stopped first: none starts another, or loses its parent, while they are looked for.
            signal(self.leader, SIGSTOP);
            signal(-self.leader, SIGSTOP);
            // A look at a moment when a program loses its parent can miss it: the next one finds it.
            let (until, mut quiet) = (Instant::now() + CHASE, 0);
            while quiet < 2 && Instant::now() < until {
                quiet += 1;
                for one in self.look().processes {
                    if !self.is_seen(&one) {
                        self.seen.insert(one.pid, one.started);
                        signal(one.pid, SIGSTOP);
                        quiet = 0;
                    }
                }
            }
            // The command last: as long as it is there, its programs can be told from others.
            let until = Instant::now() + CHASE;
            let left = loop {
                let left = self.look();
                for one in &left.processes {
                    self.seen.insert(one.pid, one.started);
                    signal(one.pid, SIGKILL);
                }
                if (left.error.is_none() && left.processes.is_empty()) || Instant::now() >= until {
                    break left;
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            signal(-self.leader, SIGKILL);
            signal(self.leader, SIGKILL);
            if let Some(error) = left.error {
                return Err(format!("cannot verify timeout cleanup: {error}"));
            }
            Ok(left.processes.iter().map(|one| one.pid).collect())
        }
    }

    fn signal(target: i32, signal: i32) {
        // SAFETY: a plain system call.
        unsafe {
            kill(target, signal);
        }
    }

    #[cfg(test)]
    std::thread_local! {
        static FAIL_READ_AFTER: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) };
    }

    #[cfg(test)]
    fn read_fault_active() -> bool {
        FAIL_READ_AFTER.with_borrow(|marker| marker.as_ref().is_some_and(|path| path.exists()))
    }

    #[test]
    fn unreadable_process_information_is_a_cleanup_error() {
        use super::{RunSpec, Runner, SystemRunner};
        let dir = std::env::temp_dir().join(format!("ragon-cleanup-read-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("started");
        let _ = std::fs::remove_file(&marker);
        FAIL_READ_AFTER.replace(Some(marker.clone()));
        let result = SystemRunner.run(&RunSpec::new(&["sh", "-c", ": > started; exec sleep 30"], &dir, 1));
        FAIL_READ_AFTER.replace(None);
        assert!(marker.exists(), "the command must have passed its startup checks");
        std::fs::remove_dir_all(dir).unwrap();
        assert!(result.unwrap_err().contains("cannot verify timeout cleanup"));
    }

    /// Every process but those that have ended and wait for their parent.
    #[cfg(target_os = "linux")]
    fn table() -> Snapshot {
        let root = "/proc";
        #[cfg(test)]
        let root = if read_fault_active() { "/dev/null" } else { root };
        let mut snapshot = Snapshot::default();
        let Some(entries) = snapshot.read(std::fs::read_dir(root)) else { return snapshot };
        for entry in entries {
            let Some(entry) = snapshot.read(entry) else { continue };
            let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse().ok()) else { continue };
            let stat = match std::fs::read(entry.path().join("stat")) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(3) => continue,
                value => snapshot.read(value),
            };
            let Some(stat) = stat else { continue };
            let stat = String::from_utf8_lossy(&stat);
            // After the name, which may hold spaces and brackets: state, parent, ..., start.
            let parsed = stat.rsplit_once(')').and_then(|(_, rest)| {
                let mut fields = rest.split_whitespace();
                let state = fields.next()?;
                let parent = fields.next()?.parse().ok()?;
                let started = fields.nth(17)?.parse().ok()?;
                Some((state, Process { pid, parent, started }))
            });
            match parsed {
                Some(("Z" | "X", _)) => (),
                Some((_, process)) => snapshot.processes.push(process),
                None => { snapshot.error.get_or_insert(std::io::ErrorKind::InvalidData.into()); }
            }
        }
        if !snapshot.processes.iter().any(|process| process.pid == std::process::id() as i32) {
            snapshot.error.get_or_insert_with(|| std::io::Error::other("process table does not include this runner"));
        }
        snapshot
    }

    #[cfg(not(target_os = "linux"))]
    use mac::table;

    #[cfg(not(target_os = "linux"))]
    mod mac {
        use std::ffi::{CStr, CString, c_char, c_void};
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        use std::os::unix::process::CommandExt;
        use std::process::Command;

        use super::{Process, Snapshot};
        use std::io;

        /// Which process answers for this one: itself, or the one it has that from.
        pub type Answers = unsafe extern "C" fn(i32) -> i32;
        type SetDisclaim = unsafe extern "C" fn(*mut *mut c_void, i32) -> i32;

        unsafe extern "C" {
            fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
            fn setsid() -> i32;
            fn posix_spawnattr_init(attributes: *mut *mut c_void) -> i32;
            fn posix_spawnattr_destroy(attributes: *mut *mut c_void) -> i32;
            fn posix_spawnattr_setflags(attributes: *mut *mut c_void, flags: i16) -> i32;
            fn posix_spawnp(
                pid: *mut i32,
                file: *const c_char,
                actions: *const c_void,
                attributes: *const *mut c_void,
                argv: *const *const c_char,
                envp: *const *const c_char,
            ) -> i32;
            fn getuid() -> u32;
            fn proc_listpids(kind: u32, uid: u32, buffer: *mut c_void, bytes: i32) -> i32;
            fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut c_void, bytes: i32) -> i32;
        }

        /// Not in a header of the system, so looked for: a macOS without it refuses the command.
        fn find(name: &CStr) -> Result<*mut c_void, String> {
            const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;
            // SAFETY: a lookup by name.
            let found = unsafe { dlsym(RTLD_DEFAULT, name.as_ptr()) };
            if found.is_null() {
                return Err(format!("this macOS has no {}, so a time limit could not end every program of the command", name.to_string_lossy()));
            }
            Ok(found)
        }

        pub fn answers() -> Result<Answers, String> {
            let found = find(c"responsibility_get_pid_responsible_for_pid")?;
            // SAFETY: that function's own signature.
            Ok(unsafe { std::mem::transmute::<*mut c_void, Answers>(found) })
        }

        /// The program that takes the place of the forked child. The lists point into the strings.
        struct Image {
            _strings: Vec<CString>,
            argv: Vec<*const c_char>,
            envp: Vec<*const c_char>,
            attributes: *mut c_void,
        }

        // SAFETY: nothing changes it once it is made.
        unsafe impl Send for Image {}
        // SAFETY: as above.
        unsafe impl Sync for Image {}

        impl Image {
            /// Returns only when the program could not be started.
            fn start(&self) -> std::io::Error {
                // SAFETY: both lists end with a null and outlive the call, which replaces this process.
                let error = unsafe {
                    posix_spawnp(std::ptr::null_mut(), self.argv[0], std::ptr::null(), &self.attributes, self.argv.as_ptr(), self.envp.as_ptr())
                };
                std::io::Error::from_raw_os_error(error)
            }
        }

        impl Drop for Image {
            fn drop(&mut self) {
                // SAFETY: made by `prepare`, and nothing else holds them.
                unsafe {
                    posix_spawnattr_destroy(&mut self.attributes);
                }
            }
        }

        /// To be called last before `command` is started: the command then leads a session, answers for
        /// itself and is stopped before its first instruction, until [`super::Tree::of`].
        pub fn prepare(command: &mut Command) -> Result<(), String> {
            const SETEXEC: i16 = 0x40;
            const START_SUSPENDED: i16 = 0x80;
            answers()?;
            let found = find(c"responsibility_spawnattrs_setdisclaim")?;
            // SAFETY: that function's own signature.
            let set_disclaim = unsafe { std::mem::transmute::<*mut c_void, SetDisclaim>(found) };
            let mut attributes = std::ptr::null_mut();
            // SAFETY: the attributes are made by the first call and used by the next ones.
            let failed = unsafe {
                posix_spawnattr_init(&mut attributes) != 0
                    || posix_spawnattr_setflags(&mut attributes, SETEXEC | START_SUSPENDED) != 0
                    || set_disclaim(&mut attributes, 1) != 0
            };
            if failed {
                return Err("macOS does not let the command answer for its programs, so a time limit could not end them all".to_string());
            }
            let mut env: std::collections::BTreeMap<_, _> = std::env::vars_os().collect();
            for (name, value) in command.get_envs() {
                match value {
                    Some(value) => env.insert(name.to_owned(), value.to_owned()),
                    None => env.remove(name),
                };
            }
            let words = std::iter::once(command.get_program()).chain(command.get_args()).map(|word| word.as_bytes().to_vec());
            let count = 1 + command.get_args().count();
            let pairs = env.into_iter().map(|(name, value)| [name.into_vec(), value.into_vec()].join(&b'='));
            let strings: Vec<CString> =
                words.chain(pairs).map(CString::new).collect::<Result<_, _>>().map_err(|_| "a word of the command holds a null byte".to_string())?;
            let list = |strings: &[CString]| strings.iter().map(|one| one.as_ptr()).chain([std::ptr::null()]).collect::<Vec<_>>();
            let image = Image { argv: list(&strings[..count]), envp: list(&strings[count..]), _strings: strings, attributes };
            // SAFETY: between fork and exec; everything it needs was made before the fork.
            unsafe {
                command.pre_exec(move || {
                    // The session's leader leads a process group of the same number.
                    if setsid() == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Err(image.start())
                });
            }
            Ok(())
        }

        /// Query a live record. Only a vanished process may be omitted.
        fn ask<T: Default>(pid: i32, flavor: i32) -> io::Result<Option<T>> {
            let mut info = T::default();
            let size = size_of::<T>() as i32;
            // SAFETY: the buffer is as large as stated, and `T` is made of plain numbers.
            #[cfg(test)]
            let flavor = if super::read_fault_active() { -1 } else { flavor };
            let filled = unsafe { proc_pidinfo(pid, flavor, 0, (&raw mut info).cast(), size) };
            if filled == size {
                return Ok(Some(info));
            }
            let error = if filled <= 0 { io::Error::last_os_error() } else { io::ErrorKind::InvalidData.into() };
            if vanished(pid) {
                Ok(None)
            } else {
                Err(error)
            }
        }

        pub(super) fn vanished(pid: i32) -> bool {
            // SAFETY: signal zero tests for existence without delivering a signal.
            unsafe { super::kill(pid, 0) == -1 && io::Error::last_os_error().raw_os_error() == Some(3) }
        }

        pub(super) fn table() -> Snapshot {
            /// `struct proc_bsdinfo` of `<sys/proc_info.h>`.
            #[repr(C)]
            #[derive(Default)]
            struct BsdInfo {
                flags: u32,
                status: u32,
                exit_status: u32,
                pid: u32,
                parent: u32,
                rest: [u32; 29],
            }
            const _: () = assert!(size_of::<BsdInfo>() == 136);
            const PROC_PIDTBSDINFO: i32 = 3;
            const SZOMB: u32 = 5;
            /// `struct proc_uniqidentifierinfo` of XNU: the number counts every process since the start.
            #[repr(C)]
            #[derive(Default)]
            struct Unique {
                image: [u64; 2],
                number: u64,
                parent: u64,
                rest: [u64; 3],
            }
            const _: () = assert!(size_of::<Unique>() == 56);
            const PROC_PIDUNIQIDENTIFIERINFO: i32 = 17;
            const PROC_UID_ONLY: u32 = 4;
            let mut snapshot = Snapshot::default();
            // SAFETY: a null buffer asks for the size in bytes.
            let uid = unsafe { getuid() };
            let bytes = unsafe { proc_listpids(PROC_UID_ONLY, uid, std::ptr::null_mut(), 0) };
            let Some(capacity) = bytes.checked_add(1024).filter(|_| bytes > 0) else {
                snapshot.error = Some(io::Error::last_os_error());
                return snapshot;
            };
            let mut pids = vec![0i32; capacity as usize / size_of::<i32>()];
            let capacity = (pids.len() * size_of::<i32>()) as i32;
            // SAFETY: the buffer is as large as stated.
            let filled = unsafe { proc_listpids(PROC_UID_ONLY, uid, pids.as_mut_ptr().cast(), capacity) };
            if filled <= 0 || filled >= capacity || filled % 4 != 0 {
                snapshot.error = Some(if filled <= 0 { io::Error::last_os_error() } else { io::ErrorKind::InvalidData.into() });
            }
            pids.truncate(filled.max(0) as usize / size_of::<i32>());
            for pid in pids.into_iter().filter(|pid| *pid > 0) {
                let Some(info) = snapshot.read(ask::<BsdInfo>(pid, PROC_PIDTBSDINFO)).flatten() else { continue };
                if info.status == SZOMB { continue }
                if let Some(unique) = snapshot.read(ask::<Unique>(pid, PROC_PIDUNIQIDENTIFIERINFO)).flatten() {
                    snapshot.processes.push(Process { pid, parent: info.parent as i32, started: unique.number });
                }
            }
            snapshot
        }
    }
}

impl Runner for SystemRunner {
    fn run(&self, spec: &RunSpec) -> Result<RunOutput, String> {
        let argv = if spec.batch { batch_wrap(spec.argv.clone()) } else { spec.argv.clone() };
        let (program, args) = argv.split_first().ok_or("empty command")?;
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(&spec.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if program == "systemctl" {
            fix_user_bus(&mut cmd);
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        // What a time limit could not end is not started.
        let refused = |why: String| format!("{program} was not started: {why}");
        #[cfg(unix)]
        tree::prepare(&mut cmd).map_err(refused)?;
        #[cfg(windows)]
        job::prepare(&mut cmd);
        let started = Instant::now();
        let mut child = cmd.spawn().map_err(|e| format!("cannot run {program}: {e}"))?;
        #[cfg(unix)]
        let held = tree::Tree::of(&child);
        #[cfg(windows)]
        let held = job::Job::around(&child);
        let mut held = held.map_err(|why| {
            let _ = child.kill();
            let _ = child.wait();
            refused(why)
        })?;
        let tail = Arc::new(Mutex::new(Vec::new()));
        let readers: Vec<_> = [
            child.stdout.take().map(|s| drain(s, tail.clone())),
            child.stderr.take().map(|s| drain(s, tail.clone())),
        ]
        .into_iter()
        .flatten()
        .collect();
        let deadline = started + Duration::from_secs(spec.timeout_s);
        let mut left = Vec::new();
        let (exit, timed_out) = loop {
            match child.try_wait() {
                Ok(Some(status)) => break (status.code(), false),
                Ok(None) if Instant::now() >= deadline => {
                    // Before the wait, which frees the number that names the group.
                    #[cfg(unix)]
                    let cleanup = held.end();
                    #[cfg(windows)]
                    { left = held.end(); }
                    let _ = child.kill();
                    let status = child.wait();
                    #[cfg(unix)]
                    { left = cleanup?; }
                    match status.ok().and_then(|status| status.code()) {
                        // It ended by itself at that very moment; what it left is no longer its own.
                        #[cfg(unix)]
                        Some(code) => break (Some(code), false),
                        _ => break (None, true),
                    }
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(e) => return Err(format!("{program}: {e}")),
            }
        };
        let closing = Instant::now() + PIPES_CLOSE;
        while readers.iter().any(|reader| !reader.is_finished()) && Instant::now() < closing {
            std::thread::sleep(Duration::from_millis(10));
        }
        let bytes = tail.lock().map(|b| b.clone()).unwrap_or_default();
        let mut output = String::from_utf8_lossy(&bytes).into_owned();
        if timed_out && !left.is_empty() {
            output.push_str(&format!("\nragon: the time limit could not end these programs of the command; they still run: {left:?}\n"));
        }
        if cfg!(target_os = "macos") && exit != Some(0) && !timed_out && asks_for_folder(&spec.cwd, &output) {
            output.push_str(&format!(
                "\nragon: macOS keeps {} from {program} until you allow it (System Settings, Privacy & Security, Files and Folders)\n",
                spec.cwd.display()
            ));
        }
        Ok(RunOutput {
            exit,
            output,
            timed_out,
            elapsed_s: started.elapsed().as_secs(),
        })
    }
}

/// Whether a command failed for want of the permission macOS gives by folder: a delegated command
/// answers for itself, so what the user allowed the terminal does not count for it.
fn asks_for_folder(cwd: &Path, output: &str) -> bool {
    let guarded = ["Documents", "Desktop", "Downloads", "Library"];
    let in_home = ragon_airgapped::home_dir().and_then(|home| cwd.strip_prefix(home).ok().map(Path::to_path_buf));
    let is_guarded = cwd.starts_with("/Volumes") || in_home.is_some_and(|rest| guarded.iter().any(|folder| rest.starts_with(folder)));
    is_guarded && output.contains("Operation not permitted")
}

/// The last `lines` lines of `text`, at most `max_chars` characters; the flag says it was cut.
pub fn tail_of(text: &str, lines: usize, max_chars: usize) -> (String, bool) {
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(lines);
    let mut out = all[start..].join("\n");
    let mut cut = start > 0;
    if out.chars().count() > max_chars {
        let skip = out.chars().count() - max_chars;
        out = out.chars().skip(skip).collect();
        cut = true;
    }
    (out, cut)
}

/// Resolves a linked worktree: a folder whose `.git` is a file (a linked worktree), never the
/// main checkout. Returns the canonical path.
pub fn linked_worktree(path: &str) -> Result<PathBuf, String> {
    let root = repo_root(path)?;
    if root.join(".git").is_file() {
        Ok(root)
    } else {
        Err(format!(
            "{} is not a linked git worktree (the main checkout is never used; create one with `git worktree add`)",
            root.display()
        ))
    }
}

/// Resolves a repository or worktree root: a folder with `.git` directly inside it.
pub fn repo_root(path: &str) -> Result<PathBuf, String> {
    if path.trim().is_empty() || path.contains('\0') || path.contains('\n') {
        return Err("`worktree` or `repo` must be a folder path".to_string());
    }
    let root = PathBuf::from(path)
        .canonicalize()
        .map_err(|e| format!("{path} is not readable: {e}"))?;
    if !root.is_dir() || !root.join(".git").exists() {
        return Err(format!("{} is not the root of a git repository or worktree", root.display()));
    }
    Ok(root)
}

/// The main checkout a linked worktree belongs to (its `.git` file names
/// `<main>/.git/worktrees/<name>`).
pub fn main_checkout(worktree: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(worktree.join(".git")).ok()?;
    let mut p = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
    for _ in 0..3 {
        p.pop();
    }
    Some(p)
}

/// The tool `name` for a worktree: the main checkout's `.venv/bin`, else the absolute path on
/// `PATH`. Never the worktree's own `.venv`: the model writes the worktree, so an interpreter
/// there is the model's program.
pub fn venv_tool(worktree: &Path, name: &str) -> String {
    if let Some(main) = main_checkout(worktree) {
        let path = main.join(".venv/bin").join(name);
        if path.is_file() {
            return path.display().to_string();
        }
    }
    // The venv folder names its interpreter `python`; on PATH it is `python3`.
    absolute_program(if name == "python" { "python3" } else { name })
}

/// `program` as an absolute path found on `PATH` (the sandbox's `PATH` is not the caller's), or
/// unchanged when it already has a `/` or is not found.
pub fn absolute_program(program: &str) -> String {
    if program.contains('/') {
        return program.to_string();
    }
    std::env::var_os("PATH")
        .and_then(|paths| std::env::split_paths(&paths).map(|d| d.join(program)).find(|p| p.is_file()))
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| program.to_string())
}

/// The `ragon` that provides `ragon sandbox` (`DREAMFERENCE_DELEGATE_RAGON`, default `ragon`).
pub fn delegate_ragon_bin() -> String {
    std::env::var("DREAMFERENCE_DELEGATE_RAGON")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "ragon".to_string())
}

/// The sandbox every command that runs worktree code goes through: Ragon's `:workspace`
/// profile with the network off, so the worktree and the temp folder are writable, the rest of
/// the disk is read-only and no connection leaves. The worktree is the model's to write (a
/// `conftest.py`, a `build.rs`, a test), so its tests and gates never run on the host.
fn sandbox_prefix(ragon_bin: &str, worktree: &Path) -> Vec<String> {
    vec![
        ragon_bin.to_string(),
        "sandbox".into(),
        "-P".into(),
        ":workspace".into(),
        "--sandbox-state-disable-network".into(),
        "-C".into(),
        worktree.display().to_string(),
        "--".into(),
    ]
}

/// `argv` wrapped to run in [`sandbox_prefix`]'s sandbox, starting in `dir` (the worktree or a
/// folder inside it). There is no host fallback: when the sandbox cannot start, the run fails.
pub fn sandboxed(ragon_bin: &str, worktree: &Path, dir: &Path, argv: &[String]) -> Vec<String> {
    let mut out = sandbox_prefix(ragon_bin, worktree);
    out.extend(["sh", "-c", "cd \"$1\" && shift && exec \"$@\"", "sh"].map(String::from));
    out.push(dir.display().to_string());
    if let Some((program, rest)) = argv.split_first() {
        out.push(absolute_program(program));
        out.extend(rest.iter().cloned());
    }
    out
}

/// The environment of a sandboxed run: offline cargo (its home is read-only and the network is
/// off) and npm's cache in the temp folder.
pub fn sandbox_env() -> Vec<(String, String)> {
    vec![
        ("CI".into(), "1".into()),
        ("CARGO_NET_OFFLINE".into(), "true".into()),
        ("npm_config_cache".into(), std::env::temp_dir().join("ragon-delegate-npm").display().to_string()),
        ("npm_config_update_notifier".into(), "false".into()),
    ]
}

/// Checks that the sandbox starts here (`true` inside it). `Err` means nothing may run: a test
/// that cannot be sandboxed is refused, never run on the host. `bwrap` needs the AppArmor
/// profile `ragon-admin host setup` installs.
pub fn sandbox_check(runner: &dyn Runner, ragon_bin: &str, worktree: &Path) -> Result<(), String> {
    let mut argv = sandbox_prefix(ragon_bin, worktree);
    argv.push("true".into());
    let mut spec = RunSpec::new(&[], worktree, 60);
    spec.argv = argv;
    let refused = |why: String| {
        Err(format!(
            "the sandbox does not start here ({why}); tests and gates never run outside it (`ragon-admin host setup` installs the AppArmor profile bwrap needs)"
        ))
    };
    match runner.run(&spec) {
        Ok(out) if out.exit == Some(0) && !out.timed_out => Ok(()),
        Ok(out) => refused(tail_of(&out.output, 3, 300).0),
        Err(e) => refused(e),
    }
}

/// Build output a test run leaves in the worktree; a new ignored path elsewhere is the model's.
pub fn is_build_artifact(path: &str) -> bool {
    let path = path.trim_end_matches('/');
    path.ends_with(".pyc")
        || path.split('/').any(|c| {
            matches!(
                c,
                "__pycache__" | ".pytest_cache" | ".ruff_cache" | ".mypy_cache" | ".hypothesis" | "target" | "node_modules"
            ) || c.ends_with(".egg-info")
        })
}

/// The worktree's ignored paths (`git status --ignored=matching`; an ignored folder is one entry).
pub fn ignored_paths(runner: &dyn Runner, repo: &Path) -> Result<Vec<String>, String> {
    let raw = git(runner, repo, &["status", "--porcelain=v1", "-z", "--ignored=matching", "--untracked-files=all"])?;
    Ok(parse_status(&raw).into_iter().filter(|e| e.code == '!').map(|e| e.path).collect())
}

/// The submodule `rel` lies inside, if any (`.gitmodules` of the worktree). A task never edits
/// one and cargo never runs in one: even `cargo tree` rewrites a submodule's lockfile.
pub fn under_submodule(worktree: &Path, rel: &str) -> Option<String> {
    let text = std::fs::read_to_string(worktree.join(".gitmodules")).ok()?;
    let rel = rel.trim_start_matches("./").trim_end_matches('/');
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("path"))
        .filter_map(|l| l.trim_start().strip_prefix('='))
        .map(|p| p.trim().trim_end_matches('/').to_string())
        .find(|p| !p.is_empty() && (rel == p || rel.starts_with(&format!("{p}/"))))
}

/// One entry of `git status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusEntry {
    pub path: String,
    /// `?` untracked, `M` modified, `A` added, `D` deleted, `R` renamed, `T` type change.
    pub code: char,
}

/// Runs `git` in `repo` and returns stdout, or the failure.
pub fn git(runner: &dyn Runner, repo: &Path, args: &[&str]) -> Result<String, String> {
    // The checkout's config is the agent's to write: no program it names may run (ragon_safegit).
    let hardened: Vec<String> = ragon_safegit::hardened_args(Some(repo), args).iter().map(|a| a.to_string_lossy().into_owned()).collect();
    let mut argv = vec!["git"];
    argv.extend(hardened.iter().map(String::as_str));
    let mut spec = RunSpec::new(&argv, repo, 30);
    spec.env.extend(ragon_safegit::FIXED_ENV.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())));
    let out = runner.run(&spec)?;
    if out.timed_out || out.exit != Some(0) {
        let (tail, _) = tail_of(&out.output, 3, 300);
        return Err(format!("git {} failed: {tail}", args.first().copied().unwrap_or("")));
    }
    Ok(out.output)
}

/// Parses `git status --porcelain=v1 -z --untracked-files=all`.
pub fn parse_status(raw: &str) -> Vec<StatusEntry> {
    let mut entries = Vec::new();
    let mut parts = raw.split('\0').filter(|s| !s.is_empty());
    while let Some(rec) = parts.next() {
        if rec.len() < 4 {
            continue;
        }
        let (xy, path) = rec.split_at(2);
        let path = path.trim_start().to_string();
        let mut chars = xy.chars();
        let (x, y) = (chars.next().unwrap_or(' '), chars.next().unwrap_or(' '));
        if x == 'R' || x == 'C' || y == 'R' || y == 'C' {
            // The next record is the rename's source; both paths changed.
            if let Some(from) = parts.next() {
                entries.push(StatusEntry { path: from.to_string(), code: 'D' });
            }
            entries.push(StatusEntry { path, code: 'R' });
            continue;
        }
        let code = if x == '?' { '?' } else if y != ' ' { y } else { x };
        entries.push(StatusEntry { path, code });
    }
    entries
}

/// The worktree's changed paths (tracked and untracked).
pub fn status_entries(runner: &dyn Runner, repo: &Path) -> Result<Vec<StatusEntry>, String> {
    let raw = git(runner, repo, &["status", "--porcelain=v1", "-z", "--untracked-files=all"])?;
    Ok(parse_status(&raw))
}

/// One `git diff --numstat` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumStat {
    pub path: String,
    pub added: usize,
    pub deleted: usize,
    pub binary: bool,
}

/// Parses `git diff --numstat --no-renames`.
pub fn parse_numstat(raw: &str) -> Vec<NumStat> {
    raw.lines()
        .filter_map(|line| {
            let mut it = line.splitn(3, '\t');
            let (a, d, path) = (it.next()?, it.next()?, it.next()?);
            let binary = a == "-" || d == "-";
            Some(NumStat {
                path: path.to_string(),
                added: a.parse().unwrap_or(0),
                deleted: d.parse().unwrap_or(0),
                binary,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn user_bus_dir_is_used_only_when_the_variable_is_unset_and_the_dir_exists() {
        let root = std::env::temp_dir().join(format!("ragon-ub-{}", std::process::id()));
        std::fs::create_dir_all(root.join("1234")).unwrap();
        assert_eq!(super::user_runtime_dir(None, &root, 1234), Some(root.join("1234")));
        assert_eq!(super::user_runtime_dir(Some(""), &root, 1234), Some(root.join("1234")));
        assert_eq!(super::user_runtime_dir(Some("/x"), &root, 1234), None);
        assert_eq!(super::user_runtime_dir(None, &root, 99), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    use super::*;

    #[test]
    fn status_parsing_handles_untracked_modified_and_renames() {
        let raw = " M src/a.rs\0?? new.txt\0R  b.rs\0a.rs\0D  gone.rs\0";
        let got = parse_status(raw);
        assert_eq!(
            got,
            vec![
                StatusEntry { path: "src/a.rs".into(), code: 'M' },
                StatusEntry { path: "new.txt".into(), code: '?' },
                StatusEntry { path: "a.rs".into(), code: 'D' },
                StatusEntry { path: "b.rs".into(), code: 'R' },
                StatusEntry { path: "gone.rs".into(), code: 'D' },
            ]
        );
    }

    #[test]
    fn numstat_parsing_marks_binary_files() {
        let got = parse_numstat("3\t1\tsrc/a.rs\n-\t-\timg.png\n");
        assert_eq!(got[0], NumStat { path: "src/a.rs".into(), added: 3, deleted: 1, binary: false });
        assert!(got[1].binary);
    }

    #[test]
    fn tail_is_bounded_by_lines_and_characters() {
        let text = (1..=100).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let (t, cut) = tail_of(&text, 3, 1000);
        assert_eq!(t, "line 98\nline 99\nline 100");
        assert!(cut);
        let (t, cut) = tail_of("abcdefghij", 5, 4);
        assert_eq!(t, "ghij");
        assert!(cut);
    }

    #[test]
    fn the_system_runner_times_out_and_keeps_a_bounded_tail() {
        let dir = std::env::temp_dir();
        // Windows has neither `sh` nor `sleep`: `cmd` prints and exits the same way, and `ping` on the
        // loopback is the sleeper.
        let prints_and_exits: &[&str] = if cfg!(windows) {
            &["cmd", "/d", "/c", "echo out&echo err>&2&exit 3"]
        } else {
            &["sh", "-c", "echo out; echo err >&2; exit 3"]
        };
        let waits: &[&str] = if cfg!(windows) {
            &["ping", "-n", "31", "127.0.0.1"]
        } else {
            &["sh", "-c", "sleep 30"]
        };
        let ok = SystemRunner.run(&RunSpec::new(prints_and_exits, &dir, 10)).unwrap();
        assert_eq!(ok.exit, Some(3));
        assert!(ok.output.contains("out") && ok.output.contains("err"));
        let slow = SystemRunner.run(&RunSpec::new(waits, &dir, 1)).unwrap();
        assert!(slow.timed_out);
        assert_eq!(slow.exit, None);
        assert!(SystemRunner.run(&RunSpec::new(&["/no/such/program"], &dir, 1)).is_err());
    }

    #[test]
    fn the_timeout_ends_what_the_command_started_too() {
        // The shell waits for a program of its own, which holds the pipes (tracker #2874).
        let waits: &[&str] = if cfg!(windows) {
            &["cmd", "/d", "/c", "ping -n 31 127.0.0.1 & exit 0"]
        } else {
            &["sh", "-c", "sleep 30; exit 0"]
        };
        let started = Instant::now();
        let slow = SystemRunner
            .run(&RunSpec::new(waits, &std::env::temp_dir(), 1))
            .unwrap();
        assert!(slow.timed_out);
        assert_eq!(slow.exit, None);
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "came back after {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn sandboxed_commands_start_in_their_folder_inside_the_workspace_sandbox() {
        let argv = sandboxed("ragon", Path::new("/w"), Path::new("/w/crate"), &["/bin/cargo".into(), "test".into(), "x".into()]);
        assert_eq!(
            argv,
            [
                "ragon", "sandbox", "-P", ":workspace", "--sandbox-state-disable-network", "-C", "/w", "--",
                "sh", "-c", "cd \"$1\" && shift && exec \"$@\"", "sh", "/w/crate", "/bin/cargo", "test", "x",
            ]
        );
        assert!(sandbox_env().iter().any(|(k, v)| k == "CARGO_NET_OFFLINE" && v == "true"));
    }

    #[test]
    fn build_output_is_told_apart_from_the_models_files() {
        for p in ["src/__pycache__/", "a/b.pyc", "target/", "ui/node_modules/", ".pytest_cache/", "x.egg-info/"] {
            assert!(is_build_artifact(p), "{p}");
        }
        for p in ["tests/conftest.py", ".venv/", "src/pytest.py", "tests/.gitignore"] {
            assert!(!is_build_artifact(p), "{p}");
        }
    }

    #[test]
    fn worktree_checks_refuse_a_main_checkout_and_a_plain_folder() {
        let base = std::env::temp_dir().join(format!("ragon-exec-wt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("main/.git")).unwrap();
        std::fs::create_dir_all(base.join("linked")).unwrap();
        std::fs::write(base.join("linked/.git"), "gitdir: /x/.git/worktrees/linked\n").unwrap();
        std::fs::create_dir_all(base.join("plain")).unwrap();
        assert!(linked_worktree(base.join("main").to_str().unwrap()).is_err());
        assert!(linked_worktree(base.join("plain").to_str().unwrap()).is_err());
        assert!(linked_worktree(base.join("linked").to_str().unwrap()).is_ok());
        assert!(repo_root(base.join("main").to_str().unwrap()).is_ok());
    }

    /// A shell line whose program leaves the command's process group, writes its number to
    /// `left.pid` and sleeps, holding the command's pipes.
    #[cfg(unix)]
    const LEAVES_THE_GROUP: &str =
        r#"perl -e 'setpgrp(0, 0); open F, ">", "left.tmp"; print F $$; close F; rename "left.tmp", "left.pid"; sleep 30' &"#;

    #[cfg(unix)]
    fn run_leaving(name: &str, rest: &str) -> (RunOutput, String) {
        let dir = std::env::temp_dir().join(format!("ragon-exec-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let line = format!("{LEAVES_THE_GROUP} while [ ! -f left.pid ]; do sleep 0.05; done; {rest}");
        let ran = SystemRunner.run(&RunSpec::new(&["sh", "-c", &line], &dir, 2)).unwrap();
        let pid = std::fs::read_to_string(dir.join("left.pid")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        (ran, pid)
    }

    #[cfg(unix)]
    fn alive(pid: &str) -> bool {
        let state = Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
        let state = String::from_utf8_lossy(&state.stdout).trim().to_string();
        !state.is_empty() && !state.starts_with('Z')
    }

    #[cfg(unix)]
    #[test]
    fn the_timeout_ends_a_child_that_left_the_process_group() {
        let started = Instant::now();
        let (ran, pid) = run_leaving("left-timeout", "sleep 30");
        assert!(ran.timed_out);
        assert!(started.elapsed() < Duration::from_secs(15), "waited {:?}", started.elapsed());
        let gone_by = Instant::now() + Duration::from_secs(5);
        while alive(&pid) && Instant::now() < gone_by {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!alive(&pid), "the child that left the group still runs");
    }

    #[cfg(unix)]
    #[test]
    fn a_program_left_behind_does_not_hold_up_a_command_that_ended() {
        let started = Instant::now();
        let (ran, pid) = run_leaving("left-ended", "echo done");
        let waited = started.elapsed();
        let _ = Command::new("kill").args(["-KILL", &pid]).status();
        assert_eq!((ran.exit, ran.timed_out), (Some(0), false));
        assert!(ran.output.contains("done"), "{}", ran.output);
        assert!(waited < Duration::from_secs(15), "waited {waited:?}");
    }

    /// Runs a command whose program starts another and ends at once; the other one first leaves with
    /// `leave` and, once it has another parent, closes the command's pipes and writes its number to
    /// `left.pid`. The command itself then does `rest`.
    #[cfg(unix)]
    fn run_orphaning(name: &str, leave: &str, rest: &str) -> (RunOutput, String) {
        let dir = std::env::temp_dir().join(format!("ragon-exec-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let program = format!(
            r#"use POSIX; my $middle = $$; _exit(0) if fork; {leave};
            select undef, undef, undef, 0.01 while getppid == $middle;
            open STDOUT, ">", "/dev/null"; open STDERR, ">", "/dev/null";
            open F, ">", "left.tmp"; print F $$; close F; rename "left.tmp", "left.pid"; sleep 60"#
        );
        let line = format!("perl -e '{program}'; while [ ! -f left.pid ]; do sleep 0.05; done; {rest}");
        let ran = SystemRunner.run(&RunSpec::new(&["sh", "-c", &line], &dir, 5)).unwrap();
        let pid = std::fs::read_to_string(dir.join("left.pid")).expect("the program lost its parent before the limit");
        let _ = std::fs::remove_dir_all(&dir);
        (ran, pid)
    }

    #[cfg(unix)]
    fn ends_soon(pid: &str) -> bool {
        let until = Instant::now() + Duration::from_secs(5);
        while alive(pid) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        let ended = !alive(pid);
        let _ = Command::new("kill").args(["-KILL", pid]).stderr(Stdio::null()).status();
        ended
    }

    #[cfg(unix)]
    #[test]
    fn the_timeout_ends_a_program_that_left_the_group_and_lost_its_parent_before() {
        let (ran, pid) = run_orphaning("orphan-group", "setpgrp(0, 0)", "sleep 60");
        let ended = ends_soon(&pid);
        assert!(ran.timed_out);
        assert!(ended, "the program with another parent and a group of its own still runs");
    }

    #[cfg(unix)]
    #[test]
    fn the_timeout_ends_a_program_that_left_the_session_and_lost_its_parent_before() {
        let (ran, pid) = run_orphaning("orphan-session", "setsid()", "sleep 60");
        let ended = ends_soon(&pid);
        assert!(ran.timed_out);
        assert!(ended, "the program with another parent and a session of its own still runs");
        assert!(!ran.output.contains("still run"), "{}", ran.output);
    }

    #[cfg(unix)]
    #[test]
    fn the_timeout_of_one_command_leaves_what_another_left_running() {
        let (ended, left) = run_orphaning("other-ended", "setsid()", "echo done");
        assert_eq!((ended.exit, ended.timed_out), (Some(0), false));
        let (late, pid) = run_orphaning("other-late", "setpgrp(0, 0)", "sleep 60");
        let left_runs = alive(&left);
        let _ = Command::new("kill").args(["-KILL", &left]).status();
        assert!(late.timed_out);
        assert!(ends_soon(&pid));
        assert!(left_runs, "the limit of one command ended what another had left");
    }

    /// The first one starts a second in a session of its own, which starts the third in another; the
    /// first two end at once.
    #[cfg(unix)]
    #[test]
    fn the_timeout_ends_a_program_that_left_two_sessions() {
        let leave = r#"setsid(); _exit(0) if fork; setsid()"#;
        let (ran, pid) = run_orphaning("orphan-twice", leave, "sleep 60");
        let ended = ends_soon(&pid);
        assert!(ran.timed_out);
        assert!(ended, "the program two sessions away still runs");
    }

    /// Programs that start until the very end, each in a session of its own and without its parent.
    #[cfg(unix)]
    #[test]
    fn the_timeout_ends_programs_that_start_while_they_are_looked_for() {
        let dir = std::env::temp_dir().join(format!("ragon-exec-breeds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let breeds = r#"use POSIX; open STDOUT, ">", "/dev/null"; open STDERR, ">", "/dev/null"; $SIG{CHLD} = "IGNORE";
            for (1 .. 400) { if (!fork) { setsid(); _exit(0) if fork; open F, ">>", "pids"; syswrite F, "$$\n"; close F; sleep 60; _exit(0) }
            select undef, undef, undef, 0.01 } sleep 60"#;
        let ran = SystemRunner.run(&RunSpec::new(&["perl", "-e", breeds], &dir, 2)).unwrap();
        let pids = std::fs::read_to_string(dir.join("pids")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(ran.timed_out);
        assert!(pids.lines().count() > 20, "{pids}");
        let until = Instant::now() + Duration::from_secs(5);
        while pids.lines().any(alive) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        let left: Vec<&str> = pids.lines().filter(|pid| alive(pid)).collect();
        for pid in &left {
            let _ = Command::new("kill").args(["-KILL", pid]).status();
        }
        assert!(left.is_empty(), "still running: {left:?}");
    }

    /// A Mac says whose a program is only for a command that answers for itself: one that does not is
    /// refused, and has not run.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_command_that_does_not_answer_for_its_programs_is_refused() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let refused = tree::Tree::of(&child).err();
        let ended = child.wait().unwrap();
        assert!(!ended.success(), "it was ended, not waited for");
        assert!(refused.is_some_and(|why| why.contains("macOS does not say")));
    }

    /// The middle program ends at once; what it started writes a line every second.
    #[cfg(windows)]
    #[test]
    fn the_timeout_ends_a_program_whose_parent_has_ended_on_windows() {
        let dir = std::env::temp_dir().join(format!("ragon-exec-orphan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("late.cmd"), "@ping -n 61 127.0.0.1 > beats.txt\r\n").unwrap();
        std::fs::write(dir.join("middle.cmd"), "@start \"\" /b cmd /d /c late.cmd\r\n@exit\r\n").unwrap();
        let line = "start \"\" /b cmd /d /c middle.cmd & ping -n 61 127.0.0.1 > nul";
        std::fs::write(dir.join("all.cmd"), format!("@{line}\r\n")).unwrap();
        let ran = SystemRunner.run(&RunSpec::new(&["cmd", "/d", "/c", "all.cmd"], &dir, 5)).unwrap();
        assert!(ran.timed_out);
        // An open file cannot be removed on Windows, so this also says that its writer has ended.
        let until = Instant::now() + Duration::from_secs(5);
        let beats = dir.join("beats.txt");
        assert!(beats.exists(), "the late program never ran");
        while std::fs::remove_file(&beats).is_err() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!beats.exists(), "the program whose parent had ended still runs");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
