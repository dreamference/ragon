//! `git` that cannot be talked into running the agent's programs.
//!
//! A checkout's `.git/config` (and `.gitattributes`, and `.git/info/attributes`) is writable by the
//! agent, while the commands built here run outside the sandbox. Several config keys make git
//! execute a program during a plain read: `core.fsmonitor` (status, diff), `core.pager`,
//! `diff.external` and `diff.<driver>.textconv` (diff, show, log), `filter.<driver>.clean` and
//! `.smudge` and `.process` (status, diff, add, checkout), `merge.<driver>.driver`, `core.sshCommand`
//! and `core.gitProxy` (fetch, push), `remote.<name>.uploadpack` and `.receivepack`,
//! `credential.helper`, `gpg.program` (signatures),
//! `protocol.ext.allow` (the `ext::` transport), and `submodule.<name>.update`.
//!
//! The command-line `-c` scope outranks every file, so this crate pins the fixed keys there and, for
//! the three driver families whose names are the agent's to choose, reads the names from the
//! effective config and blanks each program. `--no-ext-diff` and `--no-textconv` go after
//! `diff`, `show` and `log`. The environment drops `GIT_EXTERNAL_DIFF` and the variables that add
//! config or move a config file, and sets `GIT_PAGER=cat`; the system config is read (see `FIXED_ENV`).
//! One window stays: a name added between the read and the run. Callers that have a sandbox use it
//! too; this is the layer for the ones that do not.

pub mod nested;
pub mod programs;

use std::ffi::OsString;
use std::io::{self, Read};
use std::path::Path;
use std::process::{ChildStdout, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Keys pinned on the command line. Every value is either inert or what git does by default.
pub const FIXED_CONFIG: &[&str] = &[
    "core.fsmonitor=false",
    "core.pager=cat",
    "core.sshCommand=ssh",
    "core.gitProxy=",
    "core.askPass=",
    "core.editor=true",
    "sequence.editor=true",
    "diff.external=",
    "diff.submodule=short",
    "credential.helper=",
    "gpg.program=gpg",
    "gpg.ssh.program=ssh-keygen",
    "gpg.x509.program=gpgsm",
    "gpg.openpgp.program=gpg",
    "gpg.ssh.defaultKeyCommand=",
    "log.showSignature=false",
    "protocol.ext.allow=never",
    "uploadpack.packObjectsHook=",
    "submodule.recurse=false",
    "status.submoduleSummary=false",
    "gc.auto=0",
    "maintenance.auto=false",
    "core.quotepath=off",
];

/// The longest a host-side git command may run unless the caller says otherwise.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Environment variables the command must not inherit: `GIT_EXTERNAL_DIFF` names a program for
/// diff, and the others add config or move the system or global file to another path.
pub const REMOVED_ENV: &[&str] =
    &["GIT_EXTERNAL_DIFF", "GIT_CONFIG_PARAMETERS", "GIT_CONFIG_SYSTEM", "GIT_CONFIG_GLOBAL", "GIT_CONFIG_COUNT"];

/// Prefixes of the numbered config variables (`GIT_CONFIG_KEY_0`, `GIT_CONFIG_VALUE_0`…), also removed.
pub const REMOVED_ENV_PREFIXES: &[&str] = &["GIT_CONFIG_KEY_", "GIT_CONFIG_VALUE_"];

/// Variables with which git takes another repository, index or object store than the one `-C <dir>`
/// names (tracker #6328). An inherited one is removed; one the caller set on the command stays.
pub const REPOSITORY_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
];

/// Environment variables the command sets. `GIT_PROXY_COMMAND` is set empty rather than removed:
/// `core.gitProxy` is first-value-wins, so a `-c` pair cannot replace the checkout's own value,
/// but git reads no `core.gitProxy` at all once the variable is set, and an empty one means none.
///
/// `GIT_CONFIG_NOSYSTEM` is not set: the system config is trusted like the global one, since only
/// an administrator can write it (a per-user Git for Windows install keeps it in the user's own
/// install folder: the user's, not the checkout's), and `REMOVED_ENV` keeps a variable from moving
/// it elsewhere. It holds settings the host's git must keep: Git for Windows sets
/// `core.autocrlf=true` there (without it a file `git stash pop` wrote with CRLF diffs whole
/// against `HEAD`), and its git-lfs filter. A program it names loses to the `-c` pairs as well.
pub const FIXED_ENV: &[(&str, &str)] = &[
    ("GIT_PAGER", "cat"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_OPTIONAL_LOCKS", "0"),
    ("GIT_PROXY_COMMAND", ""),
];

/// The config entries the checkout itself supplies (its own `.git/config`, a linked worktree's, and
/// anything the command line adds), as (key, value): section and variable lowercased by git, the
/// driver name as written. The user's global and the system config are trusted and left alone, so a
/// user's own git-lfs filter keeps working. Empty when git cannot say.
fn checkout_config(dir: &Path) -> Vec<(String, String)> {
    config_command(dir).and_then(|cmd| run(cmd, Duration::from_secs(10))).ok().filter(|o| o.status.success()).map(|o| checkout_entries(&o.stdout)).unwrap_or_default()
}

fn config_command(dir: &Path) -> io::Result<Command> {
    let mut cmd = crate::programs::start("git").into_program()?;
    // `safe.directory=*` only so that git reads the config of a checkout another user owns (it
    // runs nothing); the command the caller then runs decides for itself.
    cmd.args(["-c", "safe.directory=*", "-C"]).arg(dir).args(["config", "--list", "--null", "--show-scope"]);
    apply_env(&mut cmd);
    Ok(cmd)
}

fn checkout_entries(listed: &[u8]) -> Vec<(String, String)> {
    let text = String::from_utf8_lossy(listed);
    let mut fields = text.split('\0');
    let mut entries = Vec::new();
    while let (Some(scope), Some(entry)) = (fields.next(), fields.next()) {
        if matches!(scope, "local" | "worktree" | "command") {
            let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
            entries.push((key.to_string(), value.to_string()));
        }
    }
    entries
}

/// The `-c key=` pairs that blank every driver program the agent's config names in `dir`.
pub fn driver_overrides(dir: &Path) -> Vec<String> {
    blanked(checkout_config(dir))
}

fn blanked(entries: Vec<(String, String)>) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for (key, _) in entries {
        let Some((family, rest)) = key.split_once('.') else { continue };
        let Some((name, variable)) = rest.rsplit_once('.') else { continue };
        let blank = match (family, variable.to_ascii_lowercase().as_str()) {
            ("filter", "clean" | "smudge" | "process") => "",
            ("filter", "required") => "false",
            ("diff", "textconv" | "command") => "",
            ("merge", "driver") => "false",
            ("submodule", "update") => "none",
            _ => continue,
        };
        // A name with an equals sign cannot be written as a -c pair; git refuses it too.
        if name.contains('=') || name.contains('\n') {
            continue;
        }
        found.push(format!("{key}={blank}"));
    }
    found.sort();
    found.dedup();
    found
}

/// Everything that goes after `git` and before the caller's own arguments: `--no-pager` and the
/// `-c` pairs, the fixed ones and (when `dir` is a repository) the driver overrides.
pub fn config_args(dir: Option<&Path>) -> Vec<String> {
    pinned(dir.map(driver_overrides).unwrap_or_default())
}

fn pinned(overrides: Vec<String>) -> Vec<String> {
    let mut out = vec!["--no-pager".to_string()];
    for pair in FIXED_CONFIG {
        out.push("-c".to_string());
        out.push((*pair).to_string());
    }
    for pair in overrides {
        out.push("-c".to_string());
        out.push(pair);
    }
    out
}

/// The index of the subcommand in `args`, skipping git's global options.
fn subcommand_index(args: &[&str]) -> Option<usize> {
    let mut i = 0;
    while i < args.len() {
        match args[i] {
            "-c" | "-C" | "--git-dir" | "--work-tree" | "--namespace" | "--super-prefix" | "--config-env" => i += 2,
            arg if arg.starts_with('-') => i += 1,
            _ => return Some(i),
        }
    }
    None
}

/// `args` with the flags that config cannot override placed after the subcommand: `--no-ext-diff
/// --no-textconv` for `diff`, `show` and `log`, and the stock `--upload-pack` for `fetch`, `pull`
/// and `ls-remote` and `--receive-pack` for `push`. The last pair is a flag because
/// `remote.<name>.uploadpack` and `.receivepack` are first-value-wins in git: a `-c` pair cannot
/// replace what the repository's config says, but a flag outranks it.
pub fn safe_flags(args: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
    if let Some(i) = subcommand_index(args) {
        let extra: &[&str] = match args[i] {
            "diff" | "show" | "log" => &["--no-ext-diff", "--no-textconv"],
            "fetch" | "pull" | "ls-remote" => &["--upload-pack=git-upload-pack"],
            "push" => &["--receive-pack=git-receive-pack"],
            _ => &[],
        };
        out.splice(i + 1..i + 1, extra.iter().map(|a| (*a).to_string()));
    }
    out
}

/// `argv` (a `git` command line built by `hardened_args`) without what this crate added, so a test
/// double can match on the command the caller meant. Anything not starting with `git` is returned as is.
pub fn plain_argv(argv: &[String]) -> Vec<String> {
    if argv.first().map(String::as_str) != Some("git") {
        return argv.to_vec();
    }
    let injected = ["--no-ext-diff", "--no-textconv", "--upload-pack=git-upload-pack", "--receive-pack=git-receive-pack"];
    let mut out = vec!["git".to_string()];
    let mut i = 1;
    while i < argv.len() && (argv[i] == "--no-pager" || argv[i] == "-c") {
        i += if argv[i] == "-c" { 2 } else { 1 };
    }
    if let Some(sub) = argv.get(i) {
        out.push(sub.clone());
        i += 1;
    }
    while i < argv.len() && injected.contains(&argv[i].as_str()) {
        i += 1;
    }
    out.extend(argv[i..].iter().cloned());
    out
}

/// The complete argument list after `git`: safe config, then `args` with the diff flags.
pub fn hardened_args(dir: Option<&Path>, args: &[&str]) -> Vec<OsString> {
    config_args(dir).into_iter().chain(safe_flags(args)).map(OsString::from).collect()
}

/// Sets the fixed variables and removes the program-naming ones.
pub fn apply_env(cmd: &mut Command) {
    for name in REMOVED_ENV {
        cmd.env_remove(name);
    }
    for name in REPOSITORY_ENV {
        if !cmd.get_envs().any(|(set, value)| value.is_some() && set.eq_ignore_ascii_case(name)) {
            cmd.env_remove(name);
        }
    }
    let numbered: Vec<OsString> = std::env::vars_os()
        .map(|(name, _)| name)
        .chain(cmd.get_envs().map(|(name, _)| name.to_os_string()))
        .filter(|name| name.to_str().is_some_and(|n| REMOVED_ENV_PREFIXES.iter().any(|p| n.starts_with(p))))
        .collect();
    for name in numbered {
        cmd.env_remove(name);
    }
    for (name, value) in FIXED_ENV {
        cmd.env(name, value);
    }
}

/// A `git -C <dir> …` command with everything above applied. The caller sets stdio and may add
/// environment of its own; it must not add `-c` pairs that name programs. An error where there is no git.
pub fn command(dir: &Path, args: &[&str]) -> io::Result<Command> {
    let mut cmd = crate::programs::start("git").into_program()?;
    cmd.arg("-C").arg(dir).args(hardened_args(Some(dir), args));
    apply_env(&mut cmd);
    Ok(cmd)
}

/// Runs `start`, which starts one process and does not wait for its end. On macOS a new process takes
/// over settings of this one that another thread may have in place for the start of its own alone (the
/// mark of a delegated run), so there one start happens at a time. Not for a start within a start.
pub fn starting<T>(start: impl FnOnce() -> T) -> T {
    #[cfg(target_os = "macos")]
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    #[cfg(target_os = "macos")]
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    start()
}

/// Runs `cmd` to completion, killing it when `timeout` passes. stdin is closed unless the caller
/// piped it (then the caller should use `spawn`); stdout and stderr are collected.
pub fn run(mut cmd: Command, timeout: Duration) -> std::io::Result<Output> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = starting(|| cmd.spawn())?;
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let status = child.wait()?;
            let _ = (out.join(), err.join());
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, format!("git timed out after {}s ({status})", timeout.as_secs())));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    Ok(Output { status, stdout: out.join().unwrap_or_default(), stderr: err.join().unwrap_or_default() })
}

/// `git -C dir args…`, hardened, with the default timeout.
pub fn output(dir: &Path, args: &[&str]) -> std::io::Result<Output> {
    run(command(dir, args)?, DEFAULT_TIMEOUT)
}

/// `git -C dir args…`, hardened, with its standard output handed to `keep` as it comes; `None` when git
/// failed. At `deadline` git ends with every program it started, and the error is `TimedOut`; the look at
/// the checkout's config counts too, and a checkout whose config was not read in time gets no git.
pub fn read_by<T: Send + 'static>(
    dir: &Path,
    args: &[&str],
    deadline: Instant,
    keep: impl FnOnce(ChildStdout) -> io::Result<T> + Send + 'static,
) -> io::Result<Option<T>> {
    let listed = collect(config_command(dir)?, deadline, |mut output| {
        let mut bytes = Vec::new();
        output.read_to_end(&mut bytes).map(|_| bytes)
    })?;
    let mut cmd = crate::programs::start("git").into_program()?;
    cmd.arg("-C").arg(dir).args(pinned(blanked(checkout_entries(&listed.unwrap_or_default())))).args(safe_flags(args));
    apply_env(&mut cmd);
    collect(cmd, deadline, keep)
}

/// How long the reader of an ended git may take to see the end of the pipe.
const PIPE_CLOSES: Duration = Duration::from_secs(1);

fn collect<T: Send + 'static>(
    mut cmd: Command,
    deadline: Instant,
    keep: impl FnOnce(ChildStdout) -> io::Result<T> + Send + 'static,
) -> io::Result<Option<T>> {
    let left = || deadline.saturating_duration_since(Instant::now());
    let late = || io::Error::new(io::ErrorKind::TimedOut, "git did not end by its time limit");
    if left().is_zero() {
        return Err(late());
    }
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = starting(|| cmd.spawn())?;
    let tree = tree::Tree::of(&child);
    let output = child.stdout.take().expect("piped git stdout");
    let (send, receive) = mpsc::channel();
    // A read of git's output cannot be given a time limit, so it has its own thread.
    let reader = std::thread::spawn(move || {
        let _ = send.send(keep(output));
    });
    let mut read = receive.recv_timeout(left());
    let mut status = None;
    if matches!(read, Ok(Ok(_))) {
        // The output has ended; git itself may still be waiting for a program it started.
        loop {
            status = child.try_wait().ok().flatten();
            if status.is_some() || left().is_zero() {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let timed_out = status.is_none() && !matches!(read, Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected));
    if status.is_none() {
        // Before the wait, which frees the number that names the group.
        tree.kill();
        let _ = child.kill();
        let _ = child.wait();
        if matches!(read, Err(mpsc::RecvTimeoutError::Timeout)) {
            read = receive.recv_timeout(PIPE_CLOSES);
        }
    }
    // Only a program that left git's process group can still hold the pipe. It is not waited for.
    if !matches!(read, Err(mpsc::RecvTimeoutError::Timeout)) {
        let _ = reader.join();
    }
    if timed_out {
        return Err(late());
    }
    Ok(read.ok().and_then(Result::ok).filter(|_| status.is_some_and(|status| status.success())))
}

/// Owns the termination handle for a Git child and its descendants.
pub use tree::Tree as ProcessTree;
#[cfg(windows)]
pub use tree::resume;

/// A child and every program it started.
#[cfg(unix)]
mod tree {
    pub struct Tree(i32);

    impl Tree {
        /// `child` leads a process group of its own.
        pub fn of(child: &std::process::Child) -> Self {
            Self(child.id() as i32)
        }

        /// Start `cmd`, which the caller has put in a process group of its own.
        pub fn spawn(
            cmd: &mut std::process::Command,
        ) -> std::io::Result<(std::process::Child, Self)> {
            let child = cmd.spawn()?;
            let tree = Self::of(&child);
            Ok((child, tree))
        }

        /// Only while the child has not been waited for.
        pub fn kill(&self) {
            unsafe extern "C" {
                fn killpg(group: i32, signal: i32) -> i32;
            }
            const SIGKILL: i32 = 9;
            // SAFETY: a plain system call.
            unsafe { killpg(self.0, SIGKILL) };
        }
    }
}

/// A child and every program it started, in a Job Object: as `git_job` in `web/src/chat_repos.rs`.
#[cfg(windows)]
mod tree {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attrs: *const c_void, name: *const u16) -> *mut c_void;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn TerminateJobObject(job: *mut c_void, exit_code: u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> *mut c_void;
        fn Thread32First(snapshot: *mut c_void, entry: *mut ThreadEntry) -> i32;
        fn Thread32Next(snapshot: *mut c_void, entry: *mut ThreadEntry) -> i32;
        fn OpenThread(access: u32, inherit: i32, thread_id: u32) -> *mut c_void;
        fn ResumeThread(thread: *mut c_void) -> u32;
    }

    const CREATE_SUSPENDED: u32 = 0x4;
    const TH32CS_SNAPTHREAD: u32 = 0x4;
    const THREAD_SUSPEND_RESUME: u32 = 0x2;

    #[repr(C)]
    struct ThreadEntry {
        size: u32,
        usage: u32,
        thread_id: u32,
        owner_process_id: u32,
        base_priority: i32,
        delta_priority: i32,
        flags: u32,
    }

    /// Let a process that was created with `CREATE_SUSPENDED` run: it has one thread.
    pub fn resume(process_id: u32) -> std::io::Result<()> {
        // SAFETY: the snapshot and each thread handle are closed here; `entry` has its own size.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snapshot as isize == -1 {
                return Err(std::io::Error::last_os_error());
            }
            let mut entry: ThreadEntry = std::mem::zeroed();
            entry.size = std::mem::size_of::<ThreadEntry>() as u32;
            let mut resumed = false;
            let mut more = Thread32First(snapshot, &mut entry);
            while more != 0 {
                if entry.owner_process_id == process_id {
                    let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.thread_id);
                    if !thread.is_null() {
                        resumed |= ResumeThread(thread) != u32::MAX;
                        CloseHandle(thread);
                    }
                }
                more = Thread32Next(snapshot, &mut entry);
            }
            CloseHandle(snapshot);
            if resumed {
                Ok(())
            } else {
                Err(std::io::Error::other(
                    "the started program could not be resumed",
                ))
            }
        }
    }

    /// Null when Windows refuses: the caller then ends the child alone.
    pub struct Tree(*mut c_void);

    impl Tree {
        pub fn of(child: &std::process::Child) -> Self {
            // SAFETY: no attributes and no name; the child's handle is valid while `child` lives.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if !job.is_null() && AssignProcessToJobObject(job, child.as_raw_handle()) == 0 {
                    CloseHandle(job);
                    return Self(std::ptr::null_mut());
                }
                Self(job)
            }
        }

        /// Start `cmd` suspended, put it in the job and only then let it run, so that nothing it
        /// starts is outside. Fails, and ends the program before it ran, when Windows refuses.
        pub fn spawn(
            cmd: &mut std::process::Command,
        ) -> std::io::Result<(std::process::Child, Self)> {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_SUSPENDED);
            let mut child = cmd.spawn()?;
            let tree = Self::of(&child);
            let started = if tree.0.is_null() {
                Err(std::io::Error::other(
                    "the program could not be put in a job",
                ))
            } else {
                resume(child.id())
            };
            if let Err(error) = started {
                tree.kill();
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
            Ok((child, tree))
        }

        pub fn kill(&self) {
            if !self.0.is_null() {
                // SAFETY: the job handle is this value's own.
                unsafe { TerminateJobObject(self.0, 1) };
            }
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: closed once, here.
                unsafe { CloseHandle(self.0) };
            }
        }
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Bug #2969: the pipe closes only when the program that the child started has ended too.
    #[test]
    fn at_the_limit_the_pipe_and_its_reader_end_with_the_whole_tree() {
        #[cfg(unix)]
        let (shell, args) = ("sh", ["-c", "echo started; sleep 600 & wait"]);
        #[cfg(windows)]
        let (shell, args) = ("cmd", ["/C", "echo started& ping -n 600 127.0.0.1"]);
        let mut cmd = Command::new(shell);
        cmd.args(args);
        let ended = Arc::new(AtomicBool::new(false));
        let seen = ended.clone();
        let error = collect(cmd, Instant::now() + Duration::from_secs(3), move |mut output| {
            let mut bytes = Vec::new();
            let read = output.read_to_end(&mut bytes);
            seen.store(true, Ordering::SeqCst);
            read
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(ended.load(Ordering::SeqCst), "the reader still waits at the pipe");
    }

    #[test]
    fn past_the_limit_nothing_starts() {
        let error = collect(Command::new("no-such-program"), Instant::now(), |_| Ok(())).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-safegit-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn plain(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    fn script(dir: &Path, name: &str, marker: &Path) -> String {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\necho ran-{name} >> '{}'\ncat\n", marker.display())).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path.display().to_string()
    }

    /// A repository whose config names a program for every key the module neutralizes (not hooks: see `hooks_run_by_the_owners_choice`).
    fn hostile(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let root = scratch(name);
        let repo = root.join("repo");
        let tools = root.join("tools");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&tools).unwrap();
        let marker = root.join("marker");
        plain(&repo, &["init", "-q"]);
        fs::write(repo.join("a.txt"), "one\n").unwrap();
        fs::write(repo.join(".gitattributes"), "*.txt filter=evil diff=evil\n").unwrap();
        plain(&repo, &["add", "-A"]);
        plain(&repo, &["commit", "-q", "-m", "init"]);
        let fsmon = script(&tools, "fsmonitor", &marker);
        let pager = script(&tools, "pager", &marker);
        let ext = script(&tools, "external", &marker);
        let textconv = script(&tools, "textconv", &marker);
        let clean = script(&tools, "clean", &marker);
        let smudge = script(&tools, "smudge", &marker);
        let ssh = script(&tools, "ssh", &marker);
        let cred = script(&tools, "cred", &marker);
        let up = script(&tools, "uploadpack", &marker);
        let cfg = format!(
            "[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n\tfsmonitor = {fsmon}\n\tpager = {pager}\n\tsshCommand = {ssh}\n\
             [diff]\n\texternal = {ext}\n[diff \"evil\"]\n\ttextconv = {textconv}\n\tcommand = {ext}\n\
             [filter \"evil\"]\n\tclean = {clean}\n\tsmudge = {smudge}\n\
             [credential]\n\thelper = {cred}\n[remote \"origin\"]\n\turl = {repo}\n\tuploadpack = {up}\n\treceivepack = {up}\n",
            repo = repo.display(),
        );
        fs::write(repo.join(".git/config"), cfg).unwrap();
        // Make the working file differ in size and time so status must re-read (and clean-filter) it.
        fs::write(repo.join("a.txt"), "one\ntwo changed\n").unwrap();
        (repo, marker)
    }

    #[test]
    fn the_hostile_config_does_run_programs_without_the_hardening() {
        // Guards the test below: if plain git ran nothing here, the proof would prove nothing.
        let (repo, marker) = hostile("control");
        let _ = Command::new("git").arg("-C").arg(&repo).args(["status", "--porcelain"]).env("GIT_CONFIG_NOSYSTEM", "1").output();
        let _ = Command::new("git").arg("-C").arg(&repo).args(["diff"]).env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_PAGER", "").output();
        assert!(marker.exists(), "the control run should have executed a configured program");
    }

    #[test]
    fn the_system_config_is_read_so_line_endings_follow_it() {
        // Git for Windows keeps core.autocrlf=true in its system config; a hardened diff that
        // skipped it saw every CRLF file `git stash pop` wrote as changed in full.
        let root = scratch("system");
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        plain(&repo, &["init", "-q"]);
        let system = root.join("gitconfig");
        fs::write(&system, "[core]\n\tautocrlf = true\n").unwrap();
        let mut cmd = command(&repo, &["config", "--get", "core.autocrlf"]).unwrap();
        cmd.env("GIT_CONFIG_SYSTEM", &system).env_remove("GIT_CONFIG_NOSYSTEM");
        let out = run(cmd, DEFAULT_TIMEOUT).unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "true");
        assert!(FIXED_ENV.iter().all(|(name, _)| *name != "GIT_CONFIG_NOSYSTEM"));
    }

    /// A repository with a changed file, and a system-config file naming a program for fsmonitor,
    /// sshCommand, the credential helper, the pager and diff.external.
    fn hostile_system(name: &str) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let root = scratch(name);
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let marker = root.join("marker");
        plain(&repo, &["init", "-q"]);
        fs::write(repo.join("a.txt"), "one\n").unwrap();
        plain(&repo, &["add", "-A"]);
        plain(&repo, &["commit", "-q", "-m", "init"]);
        fs::write(repo.join("a.txt"), "one\ntwo changed\n").unwrap();
        let fsmon = script(&root, "fsmonitor", &marker);
        let ssh = script(&root, "ssh", &marker);
        let cred = script(&root, "cred", &marker);
        let pager = script(&root, "pager", &marker);
        let ext = script(&root, "external", &marker);
        let system = root.join("system-gitconfig");
        fs::write(
            &system,
            format!(
                "[core]\n\tfsmonitor = {fsmon}\n\tsshCommand = {ssh}\n\tpager = {pager}\n[credential]\n\thelper = {cred}\n[diff]\n\texternal = {ext}\n"
            ),
        )
        .unwrap();
        (repo, system, marker)
    }

    const SYSTEM_PINS: &[(&str, &str)] = &[
        ("core.fsmonitor", "false"),
        ("core.sshCommand", "ssh"),
        ("core.pager", "cat"),
        ("credential.helper", ""),
        ("diff.external", ""),
    ];

    #[test]
    fn a_system_config_that_names_programs_loses_to_the_pins() {
        // Control: plain git runs the system file's fsmonitor.
        let (repo, system, marker) = hostile_system("system-control");
        let _ = Command::new("git").arg("-C").arg(&repo).args(["status", "--porcelain"]).env("GIT_CONFIG_SYSTEM", &system).env_remove("GIT_CONFIG_NOSYSTEM").output();
        assert!(marker.exists(), "the control run should have executed the system config's fsmonitor");

        // The file read as the system config (the caller sets the variable after `command`).
        let (repo, system, marker) = hostile_system("system-proof");
        for args in [vec!["status", "--porcelain"], vec!["diff"], vec!["log", "-p", "-1"]] {
            let mut cmd = command(&repo, &args).unwrap();
            cmd.env("GIT_CONFIG_SYSTEM", &system).env_remove("GIT_CONFIG_NOSYSTEM");
            let out = run(cmd, DEFAULT_TIMEOUT).unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        }
        for (key, pin) in SYSTEM_PINS {
            let mut cmd = command(&repo, &["config", "--get", key]).unwrap();
            cmd.env("GIT_CONFIG_SYSTEM", &system).env_remove("GIT_CONFIG_NOSYSTEM");
            let out = run(cmd, DEFAULT_TIMEOUT).unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end_matches('\n'), *pin, "{key}");
        }
        let ran = fs::read_to_string(&marker).unwrap_or_default();
        assert!(ran.is_empty(), "a program the system config names ran: {ran}");
    }

    #[test]
    fn an_inherited_variable_cannot_move_or_add_config() {
        let (repo, system, marker) = hostile_system("system-env");
        let fsmon = script(repo.parent().unwrap(), "numbered", &marker);
        // Set on the command before the hardening, as an inherited environment would be.
        let mut cmd = Command::new("git");
        cmd.env("GIT_CONFIG_SYSTEM", &system)
            .env("GIT_CONFIG_GLOBAL", &system)
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "core.fsmonitor")
            .env("GIT_CONFIG_VALUE_0", &fsmon)
            .env("GIT_CONFIG_PARAMETERS", format!("'core.fsmonitor'='{fsmon}'"))
            .env_remove("GIT_CONFIG_NOSYSTEM");
        cmd.arg("-C").arg(&repo).args(hardened_args(Some(&repo), &["status", "--porcelain"]));
        apply_env(&mut cmd);
        for (name, value) in cmd.get_envs() {
            let name = name.to_string_lossy();
            assert!(!name.starts_with("GIT_CONFIG_") || value.is_none(), "{name} reaches git");
        }
        let out = run(cmd, DEFAULT_TIMEOUT).unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let ran = fs::read_to_string(&marker).unwrap_or_default();
        assert!(ran.is_empty(), "a program an inherited variable named ran: {ran}");
    }

    #[test]
    fn no_configured_program_runs_for_the_read_only_commands() {
        let (repo, marker) = hostile("proof");
        for args in [
            vec!["status", "--porcelain", "--untracked-files=all"],
            vec!["diff"],
            vec!["diff", "--cached"],
            vec!["show", "HEAD"],
            vec!["log", "-p", "-1"],
            vec!["rev-parse", "--verify", "HEAD"],
            vec!["ls-files", "-m"],
            vec!["add", "-A"],
            vec!["write-tree"],
        ] {
            let out = output(&repo, &args).unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        }
        let ran = fs::read_to_string(&marker).unwrap_or_default();
        assert!(ran.is_empty(), "a configured program ran: {ran}");
    }

    #[test]
    fn a_fetch_does_not_run_the_remote_or_ssh_programs() {
        let (repo, marker) = hostile("fetch");
        for args in [vec!["fetch", "origin"], vec!["ls-remote", "origin"]] {
            let out = output(&repo, &args).unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
        let out = output(&repo, &["push", "origin", "HEAD:refs/heads/probe"]).unwrap();
        let _ = out;
        let ran = fs::read_to_string(&marker).unwrap_or_default();
        assert!(ran.is_empty(), "a configured program ran: {ran}");
    }

    /// A repository whose own config names a `git://` proxy and an SSH signing-key command, both
    /// of which git reads only from the first value it meets (so a `-c` pair alone does not win).
    fn proxy_and_key_command(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let root = scratch(name);
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let marker = root.join("marker");
        plain(&repo, &["init", "-q"]);
        let proxy = script(&root, "proxy", &marker);
        let key = script(&root, "keycommand", &marker);
        for (k, v) in [
            ("core.gitProxy", proxy.as_str()),
            ("gpg.format", "ssh"),
            ("commit.gpgSign", "true"),
            ("gpg.ssh.defaultKeyCommand", key.as_str()),
            ("user.name", "t"),
            ("user.email", "t@t"),
        ] {
            plain(&repo, &["config", k, v]);
        }
        (repo, marker)
    }

    /// `gpg.ssh.defaultKeyCommand` arrived with SSH signing in git 2.34 (Apple Git 2.32.1 lacks it).
    fn git_runs_key_command() -> bool {
        let out = Command::new("git").arg("version").output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let number = text.split_whitespace().nth(2).unwrap_or_default();
        let mut parts = number.split('.').map(|part| part.parse::<u32>().unwrap());
        (parts.next().unwrap(), parts.next().unwrap()) >= (2, 34)
    }

    #[test]
    fn a_git_proxy_and_a_signing_key_command_in_the_checkout_never_run() {
        // Control: plain git runs both programs from this config.
        let (repo, marker) = proxy_and_key_command("proxy-control");
        let plain_git = |args: &[&str]| {
            let _ = Command::new("git").arg("-C").arg(&repo).args(args).env("GIT_CONFIG_NOSYSTEM", "1").env_remove("GIT_PROXY_COMMAND").output();
        };
        plain_git(&["-c", "core.gitProxy=", "ls-remote", "git://127.0.0.1:1/x"]);
        plain_git(&["commit", "-q", "--allow-empty", "-m", "m"]);
        let ran = fs::read_to_string(&marker).unwrap_or_default();
        assert!(ran.contains("ran-proxy"), "control ran: {ran:?}");
        if git_runs_key_command() {
            assert!(ran.contains("ran-keycommand"), "control ran: {ran:?}");
        }

        let (repo, marker) = proxy_and_key_command("proxy");
        let _ = output(&repo, &["ls-remote", "git://127.0.0.1:1/x"]);
        let _ = output(&repo, &["commit", "-q", "--allow-empty", "-m", "m"]);
        let ran = fs::read_to_string(&marker).unwrap_or_default();
        assert!(ran.is_empty(), "a configured program ran: {ran}");
    }

    #[test]
    fn hooks_run_by_the_owners_choice() {
        // Owner decision ("allow all for now"): repository hooks run from host-side git.
        // The known risk (an agent-written hook runs on the host) is in docs/dev/host-safety.md.
        let root = scratch("hooks");
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        plain(&repo, &["init", "-q"]);
        let marker = root.join("marker");
        let hooks = repo.join(".git/hooks");
        fs::create_dir_all(&hooks).unwrap();
        script(&hooks, "pre-commit", &marker);
        fs::write(repo.join("a.txt"), "x\n").unwrap();
        output(&repo, &["add", "-A"]).unwrap();
        let out = output(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "m"]).unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(fs::read_to_string(&marker).unwrap_or_default().contains("ran-pre-commit"));
    }

    #[test]
    fn a_hung_command_is_killed() {
        let mut cmd = Command::new("sleep");
        cmd.arg("30");
        let started = Instant::now();
        let err = run(cmd, Duration::from_millis(200)).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn flags_follow_the_subcommand_only() {
        assert_eq!(safe_flags(&["push", "origin"]), ["push", "--receive-pack=git-receive-pack", "origin"]);
        assert_eq!(safe_flags(&["-C", "x", "fetch"]), ["-C", "x", "fetch", "--upload-pack=git-upload-pack"]);
        assert_eq!(safe_flags(&["--no-optional-locks", "diff", "HEAD"]), ["--no-optional-locks", "diff", "--no-ext-diff", "--no-textconv", "HEAD"]);
        assert_eq!(safe_flags(&["-c", "a=b", "log", "-1"]), ["-c", "a=b", "log", "--no-ext-diff", "--no-textconv", "-1"]);
        assert_eq!(safe_flags(&["status", "--porcelain"]), ["status", "--porcelain"]);
        assert_eq!(safe_flags(&["rev-parse", "diff"]), ["rev-parse", "diff"]);
    }

    #[test]
    fn driver_names_come_from_the_config() {
        let (repo, _) = hostile("names");
        let pairs = driver_overrides(&repo);
        for want in ["filter.evil.clean=", "filter.evil.smudge=", "diff.evil.textconv=", "diff.evil.command="] {
            assert!(pairs.iter().any(|p| p == want), "{want} missing from {pairs:?}");
        }
    }
}

#[cfg(test)]
mod inherited_env_tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn git_init_with_commit(repo: &Path, file_name: &str, body: &str) {
        fs::create_dir_all(repo).unwrap();
        let run_plain = |args: &[&str]| {
            let mut cmd = Command::new("git");
            cmd.arg("-C")
                .arg(repo)
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .env("GIT_CONFIG_NOSYSTEM", "1");
            for key in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR"] {
                cmd.env_remove(key);
            }
            let out = cmd.output().unwrap();
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run_plain(&["init", "-q"]);
        fs::write(repo.join(file_name), body).unwrap();
        run_plain(&["add", file_name]);
        run_plain(&["commit", "-q", "-m", "seed"]);
    }

    #[test]
    fn command_uses_requested_repo_with_inherited_git_location() {
        const CHILD_ROOT: &str = "RAGON_SAFEGIT_INHERITED_LOCATION_ROOT";
        if let Some(root_os) = std::env::var_os(CHILD_ROOT) {
            let root = PathBuf::from(root_os);
            let second = root.join("second");

            let expected_top = {
                let mut cmd = Command::new("git");
                cmd.arg("-C").arg(&second).args(["rev-parse", "--show-toplevel"]);
                for key in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR"] {
                    cmd.env_remove(key);
                }
                let out = cmd.output().unwrap();
                assert!(out.status.success());
                String::from_utf8_lossy(&out.stdout).trim().to_string()
            };

            let top_out = output(&second, &["rev-parse", "--show-toplevel"]).unwrap();
            assert!(
                top_out.status.success(),
                "{}",
                String::from_utf8_lossy(&top_out.stderr)
            );
            let actual_top = String::from_utf8_lossy(&top_out.stdout).trim().to_string();
            assert_eq!(
                actual_top, expected_top,
                "safegit resolved inherited GIT_DIR/GIT_WORK_TREE instead of requested checkout"
            );

            // Deliberate temporary index supplied by the caller after `command(...)` must still work.
            let custom_index = root.join("caller.index");
            fs::write(second.join("extra.txt"), "staged
").unwrap();
            let mut add_cmd = command(&second, &["add", "extra.txt"]).unwrap();
            add_cmd.env("GIT_INDEX_FILE", &custom_index);
            let add_out = run(add_cmd, DEFAULT_TIMEOUT).unwrap();
            assert!(
                add_out.status.success(),
                "{}",
                String::from_utf8_lossy(&add_out.stderr)
            );
            assert!(custom_index.is_file(), "caller-supplied GIT_INDEX_FILE was ignored");
            return;
        }

        let root = std::env::temp_dir().join(format!(
            "ragon-safegit-inherited-location-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let first = root.join("first");
        let second = root.join("second");
        git_init_with_commit(&first, "first.txt", "one
");
        git_init_with_commit(&second, "second.txt", "two
");

        let child = Command::new(std::env::current_exe().unwrap())
            .env(CHILD_ROOT, &root)
            .env("GIT_DIR", first.join(".git"))
            .env("GIT_WORK_TREE", &first)
            .env("GIT_INDEX_FILE", first.join(".git/index"))
            .args([
                "--exact",
                "inherited_env_tests::command_uses_requested_repo_with_inherited_git_location",
                "--include-ignored",
                "--nocapture",
            ])
            .output()
            .unwrap();
        let _ = fs::remove_dir_all(&root);
        assert!(
            child.status.success(),
            "dedicated subprocess failed:\n{}{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
    }
}
