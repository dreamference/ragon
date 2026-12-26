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

/// Windows has no process groups to kill: a Job Object holds a command and all it starts. Closing it
/// ends nothing, so what a finished command left running stays, as on Linux and macOS.
#[cfg(windows)]
mod job {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> *mut c_void;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn TerminateJobObject(job: *mut c_void, exit_code: u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    pub struct Job(*mut c_void);

    impl Job {
        /// `None` when Windows refuses; the timeout then ends the command alone.
        pub fn around(child: &Child) -> Option<Self> {
            // SAFETY: an unnamed job with default attributes; the child's handle lives as long as `child`.
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    return None;
                }
                let job = Self(handle);
                (AssignProcessToJobObject(handle, child.as_raw_handle()) != 0).then_some(job)
            }
        }

        /// Ends every process in the job.
        pub fn end(&self) {
            // SAFETY: the handle is this job's own and still open.
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: the handle is this job's own, closed once.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// A command and every program it started, also one that left its process group and one whose parent
/// has ended.
///
/// Linux: the command is the parent of every program below it that loses its own
/// (`PR_SET_CHILD_SUBREAPER`), so while it runs all of them are its descendants.
///
/// macOS has nothing like it. The command leads a session, which also holds what made a group of its
/// own, and the programs are looked for every [`SAMPLE`]: one seen once stays known, by its number and
/// its start. One that began a session of its own and lost its parent between two looks is not found;
/// [`NOT_ALL`] says so.
#[cfg(unix)]
mod tree {
    use std::collections::BTreeMap;
    use std::os::unix::process::CommandExt;
    use std::process::Command;
    use std::time::{Duration, Instant};

    #[cfg(target_os = "linux")]
    const SIGSTOP: i32 = 19;
    #[cfg(not(target_os = "linux"))]
    const SIGSTOP: i32 = 17;
    const SIGKILL: i32 = 9;
    /// How often a Mac's programs are looked for while the command runs.
    const SAMPLE: Duration = Duration::from_millis(200);
    /// How long programs that keep starting others are followed at the end.
    const CHASE: Duration = Duration::from_secs(2);
    /// Said with a time limit where the system cannot name every program of the command.
    pub const NOT_ALL: &str = if cfg!(target_os = "linux") {
        ""
    } else {
        "\nragon: the time limit ended the command. A program that it had started in a session of its own may still run; macOS does not say whose it is.\n"
    };

    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
        #[cfg(target_os = "linux")]
        fn prctl(option: i32, ...) -> i32;
        #[cfg(not(target_os = "linux"))]
        fn setsid() -> i32;
        #[cfg(not(target_os = "linux"))]
        fn getsid(pid: i32) -> i32;
    }

    /// To be called before `command` is started.
    pub fn prepare(command: &mut Command) {
        #[cfg(target_os = "linux")]
        command.process_group(0);
        // SAFETY: between fork and exec; each makes one system call and allocates nothing.
        unsafe {
            command.pre_exec(|| {
                #[cfg(target_os = "linux")]
                let done = prctl(36 /* PR_SET_CHILD_SUBREAPER, kept over exec */, 1usize, 0usize, 0usize, 0usize) == 0;
                // The session's leader leads a process group of the same number.
                #[cfg(not(target_os = "linux"))]
                let done = setsid() != -1;
                if done { Ok(()) } else { Err(std::io::Error::last_os_error()) }
            });
        }
    }

    struct Process {
        pid: i32,
        parent: i32,
        started: u64,
    }

    pub struct Tree {
        leader: i32,
        /// Start by number, of every program found so far.
        seen: BTreeMap<i32, u64>,
        looked: Instant,
    }

    impl Tree {
        /// `leader` was started after [`prepare`].
        pub fn of(leader: &std::process::Child) -> Self {
            Self { leader: leader.id() as i32, seen: BTreeMap::new(), looked: Instant::now() }
        }

        /// To be called again and again while the command runs.
        pub fn watch(&mut self) {
            if !cfg!(target_os = "linux") && self.looked.elapsed() >= SAMPLE {
                self.look();
                self.looked = Instant::now();
            }
        }

        /// Adds the programs that run now; returns those that are new. The leader is not among them.
        fn look(&mut self) -> Vec<i32> {
            let table = table();
            let is_seen = |seen: &BTreeMap<i32, u64>, one: &Process| seen.get(&one.pid) == Some(&one.started);
            let mut own: Vec<i32> = table.iter().filter(|one| is_seen(&self.seen, one)).map(|one| one.pid).collect();
            own.push(self.leader);
            let mut new = Vec::new();
            let mut add = |one: &Process, seen: &mut BTreeMap<i32, u64>| {
                let is_new = one.pid != self.leader && !is_seen(seen, one);
                if is_new {
                    seen.insert(one.pid, one.started);
                    new.push(one.pid);
                }
                is_new
            };
            #[cfg(not(target_os = "linux"))]
            for one in &table {
                // SAFETY: a plain system call.
                if unsafe { getsid(one.pid) } == self.leader && add(one, &mut self.seen) {
                    own.push(one.pid);
                }
            }
            while let Some(parent) = own.pop() {
                for one in table.iter().filter(|one| one.parent == parent) {
                    if add(one, &mut self.seen) {
                        own.push(one.pid);
                    }
                }
            }
            new
        }

        /// Ends the command and its programs. The command has not been waited for, so its number is
        /// still its own.
        pub fn end(&mut self) {
            // Stopped first: none starts another, or loses its parent, while they are looked for.
            signal(-self.leader, SIGSTOP);
            let until = Instant::now() + CHASE;
            loop {
                let new = self.look();
                new.iter().for_each(|pid| signal(*pid, SIGSTOP));
                if new.is_empty() || Instant::now() >= until {
                    break;
                }
            }
            let running = table();
            for one in running.iter().filter(|one| self.seen.get(&one.pid) == Some(&one.started)) {
                signal(one.pid, SIGKILL);
            }
            signal(-self.leader, SIGKILL);
        }
    }

    fn signal(target: i32, signal: i32) {
        // SAFETY: a plain system call.
        unsafe {
            kill(target, signal);
        }
    }

    /// Every process but those that have ended and wait for their parent.
    #[cfg(target_os = "linux")]
    fn table() -> Vec<Process> {
        let Ok(entries) = std::fs::read_dir("/proc") else { return Vec::new() };
        entries
            .flatten()
            .filter_map(|entry| {
                let pid = entry.file_name().to_str()?.parse().ok()?;
                let stat = std::fs::read(entry.path().join("stat")).ok()?;
                let stat = String::from_utf8_lossy(&stat);
                // After the name, which may hold spaces and brackets: state, parent, ..., start.
                let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
                let (state, parent, started) = (fields.first()?, fields.get(1)?, fields.get(19)?);
                (!matches!(*state, "Z" | "X")).then_some(())?;
                Some(Process { pid, parent: parent.parse().ok()?, started: started.parse().ok()? })
            })
            .collect()
    }

    /// Every process of this user but those that have ended and wait for their parent.
    #[cfg(not(target_os = "linux"))]
    fn table() -> Vec<Process> {
        /// `struct proc_bsdinfo` of `<sys/proc_info.h>`.
        #[repr(C)]
        #[derive(Default)]
        struct BsdInfo {
            flags: u32,
            status: u32,
            exit_status: u32,
            pid: u32,
            parent: u32,
            ids: [u32; 7],
            names: [[u8; 16]; 3],
            files: u32,
            group: u32,
            job: u32,
            terminal: u32,
            terminal_group: u32,
            nice: i32,
            started_s: u64,
            started_us: u64,
        }
        const SIZE: i32 = size_of::<BsdInfo>() as i32;
        const _: () = assert!(SIZE == 136);
        const PROC_PIDTBSDINFO: i32 = 3;
        const SZOMB: u32 = 5;
        unsafe extern "C" {
            fn proc_listallpids(buffer: *mut std::ffi::c_void, bytes: i32) -> i32;
            fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut std::ffi::c_void, bytes: i32) -> i32;
        }
        // SAFETY: asked without a buffer it only counts.
        let count = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
        let mut pids = vec![0i32; usize::try_from(count).unwrap_or(0) + 256];
        // SAFETY: the buffer is as large as stated.
        let count = unsafe { proc_listallpids(pids.as_mut_ptr().cast(), (pids.len() * 4) as i32) };
        pids.truncate(usize::try_from(count).unwrap_or(0));
        pids.into_iter()
            .filter(|pid| *pid > 0)
            .filter_map(|pid| {
                let mut info = BsdInfo::default();
                // SAFETY: the buffer is as large as stated.
                let filled = unsafe { proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), SIZE) };
                (filled == SIZE && info.status != SZOMB).then(|| Process {
                    pid,
                    parent: info.parent as i32,
                    started: info.started_s * 1_000_000 + info.started_us,
                })
            })
            .collect()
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
        #[cfg(unix)]
        tree::prepare(&mut cmd);
        let started = Instant::now();
        let mut child = cmd.spawn().map_err(|e| format!("cannot run {program}: {e}"))?;
        #[cfg(unix)]
        let mut tree = tree::Tree::of(&child);
        #[cfg(windows)]
        let job = job::Job::around(&child);
        let tail = Arc::new(Mutex::new(Vec::new()));
        let readers: Vec<_> = [
            child.stdout.take().map(|s| drain(s, tail.clone())),
            child.stderr.take().map(|s| drain(s, tail.clone())),
        ]
        .into_iter()
        .flatten()
        .collect();
        let deadline = started + Duration::from_secs(spec.timeout_s);
        let (exit, timed_out) = loop {
            match child.try_wait() {
                Ok(Some(status)) => break (status.code(), false),
                Ok(None) if Instant::now() >= deadline => {
                    // Before the wait, which frees the number that names the group.
                    #[cfg(unix)]
                    tree.end();
                    #[cfg(windows)]
                    if let Some(job) = &job {
                        job.end();
                    }
                    let _ = child.kill();
                    match child.wait().ok().and_then(|status| status.code()) {
                        // It ended by itself at that very moment; what it left is no longer its own.
                        #[cfg(unix)]
                        Some(code) => break (Some(code), false),
                        _ => break (None, true),
                    }
                }
                Ok(None) => {
                    #[cfg(unix)]
                    tree.watch();
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => return Err(format!("{program}: {e}")),
            }
        };
        let closing = Instant::now() + PIPES_CLOSE;
        while readers.iter().any(|reader| !reader.is_finished()) && Instant::now() < closing {
            std::thread::sleep(Duration::from_millis(10));
        }
        let bytes = tail.lock().map(|b| b.clone()).unwrap_or_default();
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut output = String::from_utf8_lossy(&bytes).into_owned();
        #[cfg(unix)]
        if timed_out {
            output.push_str(tree::NOT_ALL);
        }
        Ok(RunOutput {
            exit,
            output,
            timed_out,
            elapsed_s: started.elapsed().as_secs(),
        })
    }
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
