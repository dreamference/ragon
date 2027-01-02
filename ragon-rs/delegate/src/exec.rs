//! Process plumbing shared by the exact tools (`run_test`, `git_log`, `diff_stat`) and `task`
//! (`specs/DREAMFERENCE_RAGON_CLAUDE_PLUGIN.md` §4.2, §6.2).
//!
//! Everything that starts a process goes through the [`Runner`] trait, so the unit tests replace
//! `git`, the test runners, `ruff`, `systemctl` and `ragon exec` with a script and need no network,
//! no model and no toolchain. [`SystemRunner`] is the real one: a run ends with everything it
//! started ([`crate::contain`]), at its own end or at a hard timeout, an output tail bounded in
//! memory, and, for the heavy runs, the `ragon-batch.slice` scope at `nice 10` so the owner's browser and the
//! model server stay responsive.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::contain::{Contained, finish};
use crate::copy::plain;
pub use crate::lookup::check_relative;
use crate::paths::{Place, as_disk, inside, place, read_own};

/// Bytes of a run's output kept (the tail).
pub const TAIL_BYTES: usize = 128 * 1024;
/// Bytes of git's output kept. Its lists are read whole: [`git`] refuses a longer one.
const GIT_BYTES: usize = 16 * 1024 * 1024;
/// The systemd slice for background work on the model host.
pub const BATCH_SLICE: &str = "ragon-batch.slice";

/// One process to run.
#[derive(Debug, Clone)]
pub struct RunSpec {
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    /// What it reads; nothing when `None`.
    pub stdin: Option<Vec<u8>>,
    pub timeout_s: u64,
    /// Run in `ragon-batch.slice` at `nice 10`.
    pub batch: bool,
    /// `cwd` is a copy made for this run: no other process has business in it.
    pub disposable: bool,
}

impl RunSpec {
    pub fn new(argv: &[&str], cwd: &Path, timeout_s: u64) -> Self {
        Self {
            argv: argv.iter().map(|s| s.to_string()).collect(),
            cwd: cwd.to_path_buf(),
            env: Vec::new(),
            stdin: None,
            timeout_s,
            batch: false,
            disposable: false,
        }
    }
}

/// What a run left behind.
#[derive(Debug, Clone, Default)]
pub struct RunOutput {
    /// The exit code; `None` when the run was killed.
    pub exit: Option<i32>,
    /// The last [`TAIL_BYTES`] (of git, `GIT_BYTES`) of stdout and stderr, interleaved by arrival.
    pub output: String,
    pub timed_out: bool,
    pub elapsed_s: u64,
}

const PENDING: u8 = 0;
const CANCELLED: u8 = 1;
const COMMITTED: u8 = 2;

/// A request's cancellation and the commit point of its final worktree write.
#[derive(Default)]
pub struct Cancellation {
    state: AtomicU8,
}

impl Cancellation {
    pub fn requested(&self) -> bool {
        self.state.load(Ordering::Acquire) == CANCELLED
    }

    pub(crate) fn cancel(&self) {
        let _ = self.state.compare_exchange(PENDING, CANCELLED, Ordering::AcqRel, Ordering::Acquire);
    }

    pub(crate) fn commit_write(&self) -> Result<(), &'static str> {
        self.state.compare_exchange(PENDING, COMMITTED, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| "request cancelled")
    }
}

/// What the tools need from the machine, injectable for tests.
pub trait Runner {
    /// Runs one process to its end or its timeout.
    fn run(&self, spec: &RunSpec) -> Result<RunOutput, String>;

    fn cancellation(&self) -> Option<&Cancellation> {
        None
    }
}

/// The real runner.
pub struct SystemRunner;

pub(crate) struct RequestRunner(pub Arc<Cancellation>);

impl Runner for RequestRunner {
    fn run(&self, spec: &RunSpec) -> Result<RunOutput, String> {
        SystemRunner::run_with(spec, Some(&self.0))
    }

    fn cancellation(&self) -> Option<&Cancellation> {
        Some(&self.0)
    }
}

/// True when `systemd-run --user --scope` works here (probed once).
fn scope_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let Ok(nothing) = ragon_safegit::programs::find("true") else {
            return false;
        };
        let mut look = ragon_safegit::programs::start("systemd-run");
        look.args(["--user", "--scope", "--quiet"])
            .arg(format!("--slice={BATCH_SLICE}"))
            .arg(nothing)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        ragon_safegit::starting(|| look.spawn())
            .and_then(|mut look| look.wait())
            .is_ok_and(|s| s.success())
    })
}

/// The words that run `program` in the batch slice at `nice 10`. The wrappers look a name up again, in
/// the run's folder and environment, so all three are full paths. A script stays without them: only a
/// start of its own holds it open.
fn batch_wrap(program: &Path) -> Vec<OsString> {
    let mut words: Vec<OsString> = Vec::new();
    if !ragon_safegit::programs::is_script(program) {
        if scope_available()
            && let Ok(systemd_run) = ragon_safegit::programs::find("systemd-run")
        {
            words.push(systemd_run.into());
            words.extend(["--user", "--scope", "--quiet"].map(OsString::from));
            words.push(format!("--slice={BATCH_SLICE}").into());
        }
        if let Ok(nice) = ragon_safegit::programs::find("nice") {
            words.push(nice.into());
            words.extend(["-n", "10"].map(OsString::from));
        }
    }
    words.push(program.into());
    words
}

/// The search path a run's program gets: the run's own, else this process's.
fn search_path(spec: &RunSpec) -> Option<OsString> {
    let named = |name: &str| if cfg!(windows) { name.eq_ignore_ascii_case("PATH") } else { name == "PATH" };
    let own = spec.env.iter().rev().find(|(name, _)| named(name)).map(|(_, value)| value.into());
    own.or_else(|| std::env::var_os("PATH"))
}

pub(crate) fn drain(
    mut source: impl Read + Send + 'static,
    tail: Arc<Mutex<Vec<u8>>>,
    keep: usize,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        while let Ok(n) = source.read(&mut chunk) {
            if n == 0 {
                break;
            }
            if let Ok(mut buf) = tail.lock() {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > keep {
                    let excess = buf.len() - keep;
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
        if let Ok(meta) = std::fs::metadata("/proc/self")
            && let Some(dir) =
                user_runtime_dir(current.as_deref(), Path::new("/run/user"), meta.uid())
        {
            cmd.env("XDG_RUNTIME_DIR", dir);
        }
    }
    #[cfg(not(unix))]
    let _ = cmd;
}

impl Runner for SystemRunner {
    fn run(&self, spec: &RunSpec) -> Result<RunOutput, String> {
        Self::run_with(spec, None)
    }
}

impl SystemRunner {
    fn run_with(spec: &RunSpec, cancellation: Option<&Cancellation>) -> Result<RunOutput, String> {
        let cancelled = || cancellation.is_some_and(Cancellation::requested);
        if cancelled() {
            return Err("request cancelled".into());
        }
        let (program, args) = spec.argv.split_first().ok_or("empty command")?;
        let failed = |e: std::io::Error| format!("cannot run {program}: {e}");
        let path = search_path(spec);
        let found = ragon_safegit::programs::chosen_with(program.as_ref(), &spec.cwd, path.as_deref())
            .map_err(failed)?;
        let words = if spec.batch { batch_wrap(&found) } else { vec![found.into()] };
        let mut cmd = ragon_safegit::programs::given(&words[0]).map_err(failed)?;
        cmd.args(&words[1..])
            .args(args)
            .current_dir(&spec.cwd)
            .stdin(if spec.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if program == "systemctl" {
            cmd.configure(fix_user_bus);
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        let started = Instant::now();
        let mut contained = Contained::spawn(&mut cmd).map_err(failed)?;
        let child = contained.child();
        if let (Some(mut to), Some(bytes)) = (child.stdin.take(), spec.stdin.clone()) {
            // A command that ends before it has read all of it is no error.
            std::thread::spawn(move || to.write_all(&bytes));
        }
        let tail = Arc::new(Mutex::new(Vec::new()));
        let keep = if program == "git" {
            GIT_BYTES
        } else {
            TAIL_BYTES
        };
        let readers: Vec<_> = [
            child.stdout.take().map(|s| drain(s, tail.clone(), keep)),
            child.stderr.take().map(|s| drain(s, tail.clone(), keep)),
        ]
        .into_iter()
        .flatten()
        .collect();
        let deadline = started + Duration::from_secs(spec.timeout_s);
        let disposable = spec.disposable.then_some(spec.cwd.as_path());
        let status =
            finish(&mut contained, deadline, disposable, cancelled).map_err(|e| format!("{program}: {e}"))?;
        wait_for_readers(readers).map_err(|why| format!("{program}: {why}"))?;
        if cancelled() {
            return Err("request cancelled".into());
        }
        let bytes = tail.lock().map(|b| b.clone()).unwrap_or_default();
        Ok(RunOutput {
            exit: status.and_then(|status| status.code()),
            output: String::from_utf8_lossy(&bytes).into_owned(),
            timed_out: status.is_none(),
            elapsed_s: started.elapsed().as_secs(),
        })
    }
}

/// After containment has ended, both pipes should close. Keep a bound in case a pipe escaped.
pub(crate) fn wait_for_readers(readers: impl IntoIterator<Item = std::thread::JoinHandle<()>>) -> Result<(), &'static str> {
    let deadline = Instant::now() + Duration::from_secs(10);
    for reader in readers {
        while !reader.is_finished() {
            if Instant::now() >= deadline {
                return Err("a process it started still runs");
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let _ = reader.join();
    }
    Ok(())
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

/// Resolves a linked worktree: a folder whose `.git` is itself a file that names a git folder (a
/// linked worktree), never the main checkout. Returns the canonical path.
pub fn linked_worktree(path: &str) -> Result<PathBuf, String> {
    let root = repo_root(path)?;
    git_file(&root).map(|_| root)
}

/// The text of a linked worktree's `.git` file.
pub fn git_file(root: &Path) -> Result<String, String> {
    match read_own(&root.join(".git")) {
        Ok(Some(text)) if text.starts_with("gitdir:") => Ok(text),
        _ => Err(format!(
            "{} is not a linked git worktree (the main checkout is never used; create one with `git worktree add`)",
            root.display()
        )),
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

/// Where git keeps a linked worktree, as its files say and as the disk has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitFolders {
    /// The worktree's own folder, `worktrees/<name>` of the next. Canonical, as that is.
    pub own: PathBuf,
    /// The repository.
    pub common: PathBuf,
}

impl GitFolders {
    /// Those of the linked worktree `worktree` (canonical). An error when they do not name each
    /// other: a task writes in the repository only where it is known which one it is.
    pub fn of(worktree: &Path) -> Result<Self, String> {
        let said = |why: String| {
            format!(
                "the repository of {} is unknown: {why} (`git worktree repair` may help)",
                worktree.display()
            )
        };
        let text = git_file(worktree)?;
        let real = |base: &Path, to: &str| {
            let path = base.join(to.trim());
            path.canonicalize()
                .map_err(|e| said(format!("{}: {e}", path.display())))
        };
        let read = |path: PathBuf| match read_own(&path) {
            Ok(Some(text)) => Ok(text),
            Ok(None) => Err(said(format!("{} is not there", path.display()))),
            Err(e) => Err(said(format!("{}: {e}", path.display()))),
        };
        let own = real(worktree, text.trim_start_matches("gitdir:"))?;
        let common = real(&own, &read(own.join("commondir"))?)?;
        let back = own.join(read(own.join("gitdir"))?.trim());
        if back.file_name() != Some(".git".as_ref())
            || back
                .parent()
                .and_then(|dir| dir.canonicalize().ok())
                .as_deref()
                != Some(worktree)
        {
            return Err(said(format!("{} names another worktree", own.display())));
        }
        if own.parent() != Some(&common.join("worktrees")) || !common.join("objects").is_dir() {
            return Err(said(format!("{} is no worktree of it", own.display())));
        }
        Ok(Self { own, common })
    }

    /// The main checkout, if the repository has one.
    pub fn main(&self) -> Option<&Path> {
        self.common
            .parent()
            .filter(|_| self.common.file_name() == Some(".git".as_ref()))
    }
}

/// The main checkout a linked worktree belongs to.
pub fn main_checkout(worktree: &Path) -> Option<PathBuf> {
    let folders = GitFolders::of(&worktree.canonicalize().ok()?).ok()?;
    folders.main().map(Path::to_path_buf)
}

/// The tool `name` for a worktree: the main checkout's virtual environment, else the absolute path on
/// `PATH`. Never the worktree's own `.venv`: the model writes the worktree, so an interpreter
/// there is the model's program. A tool that is in neither stays a bare name, which [`sandboxed`]
/// refuses.
pub fn venv_tool(worktree: &Path, name: &str) -> String {
    venv_tool_for_platform(worktree, name, cfg!(windows))
}

pub(super) fn venv_tool_for_platform(worktree: &Path, name: &str, windows: bool) -> String {
    if let Some(main) = main_checkout(worktree) {
        let path = if windows {
            main.join(".venv/Scripts").join(format!("{name}.exe"))
        } else {
            main.join(".venv/bin").join(name)
        };
        if path.is_file() {
            return if windows { plain(&path) } else { path.display().to_string() };
        }
    }
    // The venv folder names its interpreter `python`; on PATH it is `python3`.
    let name = if name == "python" { "python3" } else { name };
    absolute_program(name).unwrap_or_else(|_| name.to_string())
}

/// `program` as an absolute path found on `PATH` (the sandbox's `PATH` is not the caller's), or
/// unchanged when it is a path already. `Err` names a program that is not found.
pub fn absolute_program(program: &str) -> Result<String, String> {
    if program.contains('/') || Path::new(program).is_absolute() {
        return Ok(program.to_string());
    }
    let found = ragon_safegit::programs::find(program).map_err(|error| error.to_string())?;
    Ok(found.display().to_string())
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

/// `argv` to run in [`sandbox_prefix`]'s sandbox, starting in the worktree.
pub fn in_sandbox(ragon_bin: &str, worktree: &Path, argv: &[String]) -> Vec<String> {
    let mut out = sandbox_prefix(ragon_bin, worktree);
    out.extend(argv.iter().cloned());
    out
}

/// `argv` wrapped to run in [`sandbox_prefix`]'s sandbox, starting in `dir` (the worktree or a
/// folder inside it). There is no host fallback: when the sandbox cannot start, the run fails.
/// `Err` when the program is not found: a bare name would be looked up again inside the sandbox.
pub fn sandboxed(ragon_bin: &str, worktree: &Path, dir: &Path, argv: &[String]) -> Result<Vec<String>, String> {
    sandboxed_on(cfg!(windows), ragon_bin, worktree, dir, argv)
}

fn sandboxed_on(windows: bool, ragon_bin: &str, worktree: &Path, dir: &Path, argv: &[String]) -> Result<Vec<String>, String> {
    let mut out = sandbox_prefix(ragon_bin, worktree);
    if windows {
        // `cmd.exe` would read a `&` or a `%` in a folder's name as its own.
        let mut script = "$ErrorActionPreference = 'Stop'; Set-Location -LiteralPath ".to_string();
        script.push_str(&powershell_word(&plain(dir)));
        script.push_str("; &");
        for (i, word) in argv.iter().enumerate() {
            let word = if i == 0 { absolute_program(word)? } else { word.clone() };
            script.push(' ');
            script.push_str(&powershell_word(&word));
        }
        script.push_str("; exit $LASTEXITCODE");
        out.push(ragon_safegit::programs::powershell().display().to_string());
        out.extend(["-NoProfile", "-NonInteractive", "-Command"].map(String::from));
        out.push(script);
        return Ok(out);
    }
    out.extend(["sh", "-c", "cd \"$1\" && shift && exec \"$@\"", "sh"].map(String::from));
    out.push(dir.display().to_string());
    if let Some((program, rest)) = argv.split_first() {
        out.push(absolute_program(program)?);
        out.extend(rest.iter().cloned());
    }
    Ok(out)
}

/// `word` as PowerShell takes it unread. It ends a quoted word at a typographic quote too.
fn powershell_word(word: &str) -> String {
    let mut out = String::from("'");
    for c in word.chars() {
        if matches!(c, '\'' | '\u{2018}'..='\u{201b}') {
            out.push(c);
        }
        out.push(c);
    }
    out.push('\'');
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

/// The words of a command that does nothing and succeeds.
fn nothing_on(windows: bool) -> Vec<String> {
    if !windows {
        return vec!["true".into()];
    }
    let cmd = ragon_safegit::programs::system("cmd.exe").display().to_string();
    [cmd.as_str(), "/d", "/c", "exit", "0"].map(String::from).to_vec()
}

/// Checks that the sandbox starts here ([`nothing_on`] inside it). `Err` means nothing may run: a test
/// that cannot be sandboxed is refused, never run on the host. `bwrap` needs the AppArmor
/// profile `ragon-admin host setup` installs.
pub fn sandbox_check(runner: &dyn Runner, ragon_bin: &str, worktree: &Path) -> Result<(), String> {
    let mut argv = sandbox_prefix(ragon_bin, worktree);
    argv.extend(nothing_on(cfg!(windows)));
    let mut spec = RunSpec::new(&[], worktree, 60);
    spec.argv = argv;
    let help = if cfg!(target_os = "linux") {
        " (`ragon-admin host setup` installs the AppArmor profile bwrap needs)"
    } else {
        ""
    };
    let refused = |why: String| {
        Err(format!(
            "the sandbox does not start here ({why}); tests and gates never run outside it{help}"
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

/// What git's index holds under one name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tracked {
    pub path: String,
    /// `100644`, `100755`, `120000` (a link) or `160000` (the commit of a submodule).
    pub mode: String,
}

impl Tracked {
    pub fn is_link(&self) -> bool {
        self.mode == "120000"
    }

    pub fn is_submodule(&self) -> bool {
        self.mode == "160000"
    }
}

/// What `git` in `dir` prints, without its messages. Outside of any [`Runner`]: it runs before a
/// request is known to be one that may start something.
pub fn git_alone(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = ragon_safegit::output(dir, args).map_err(|e| e.to_string())?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        return Err(tail_of(&said, 3, 300).0);
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The bytes of the file `path` at `HEAD`, whatever their number; `None` when there is no such file.
pub fn committed(worktree: &Path, path: &str) -> Result<Option<Vec<u8>>, String> {
    let git = |args: &[&str]| {
        let failed = |why: String| format!("{path} at HEAD cannot be read: {why}");
        let mut cmd = ragon_safegit::command(worktree, args).map_err(|e| failed(e.to_string()))?;
        // A path is that path, as in [`git`].
        cmd.env("GIT_LITERAL_PATHSPECS", "1");
        let out = ragon_safegit::run(cmd, ragon_safegit::DEFAULT_TIMEOUT).map_err(|e| failed(e.to_string()))?;
        if !out.status.success() {
            return Err(failed(tail_of(&String::from_utf8_lossy(&out.stderr), 3, 300).0));
        }
        Ok(out.stdout)
    };
    let listed = git(&["ls-tree", "-z", "HEAD", "--", path])?;
    let listed = String::from_utf8_lossy(&listed);
    // `<mode> blob <object>`, a tab and the path.
    let object = listed.split_once('\t').and_then(|(entry, _)| entry.split_once(" blob "));
    object.map(|(_, object)| git(&["cat-file", "blob", object])).transpose()
}

/// Everything git tracks in `worktree`.
pub fn tracked(worktree: &Path) -> Result<Vec<Tracked>, String> {
    let listed = git_alone(worktree, &["ls-files", "--stage", "-z"])?;
    let entry = |entry: &str| {
        let (head, path) = entry.split_once('\t')?;
        let mode = head.split(' ').next()?.to_string();
        Some(Tracked {
            path: path.to_string(),
            mode,
        })
    };
    listed
        .split('\0')
        .filter(|e| !e.is_empty())
        .map(|e| entry(e).ok_or_else(|| "an entry of git's index cannot be read".to_string()))
        .collect()
}

/// The submodules of a worktree. A task never edits one and cargo never runs in one: even
/// `cargo tree` rewrites a submodule's lockfile.
#[derive(Debug, Clone, Default)]
pub struct Submodules {
    /// Every name of each: as git's index or `.gitmodules` writes it, then those of its place.
    names: Vec<Vec<String>>,
}

impl Submodules {
    /// The folders git's index holds a submodule's commit for, and those `.gitmodules` names. An
    /// error when one of the two cannot be read or names no place in the worktree: which folders
    /// are submodules is then unknown.
    pub fn of(worktree: &Path) -> Result<Self, String> {
        let index = tracked(worktree).map_err(|e| format!("the submodules are unknown: {e}"))?;
        Self::among(worktree, &index)
    }

    /// [`Submodules::of`] with git's index read already.
    pub fn among(worktree: &Path, index: &[Tracked]) -> Result<Self, String> {
        let unread = |why: String| format!("the submodules are unknown: .gitmodules: {why}");
        let mut paths: Vec<String> = index
            .iter()
            .filter(|t| t.is_submodule())
            .map(|t| t.path.clone())
            .collect();
        if let Some(text) = read_own(&worktree.join(".gitmodules")).map_err(unread)? {
            for path in declared(text).map_err(unread)? {
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
        }
        let named = |path: String| {
            let place = place(worktree, &path, "submodule")
                .map_err(|e| format!("the submodules are unknown: {e}"))?;
            if place.path().is_empty() {
                return Err(unread("a submodule that is the worktree itself".into()));
            }
            let mut all = vec![path];
            all.extend(place.names().iter().cloned());
            Ok(all)
        };
        let names = paths.into_iter().map(named).collect::<Result<_, _>>()?;
        Ok(Self { names })
    }

    /// The submodule `path` is or lies inside, if any.
    pub fn holding(&self, path: &Place) -> Option<&str> {
        let sub = self.names.iter().find(|names| path.is_in(names))?;
        Some(&sub[0])
    }

    /// A submodule that lies inside `folder`, if any.
    pub fn below(&self, folder: &Place) -> Option<&str> {
        let below = |name: &String| {
            folder
                .names()
                .iter()
                .any(|f| inside(&as_disk(name), &as_disk(f)))
        };
        let sub = self.names.iter().find(|names| names.iter().any(below))?;
        Some(&sub[0])
    }
}

/// The paths the text of a `.gitmodules` declares, read by git itself.
fn declared(text: String) -> Result<Vec<String>, String> {
    let mut git = ragon_safegit::programs::start("git");
    git.current_dir(std::env::temp_dir())
        .args(["config", "--no-includes", "--file", "-"])
        .args(["--null", "--get-regexp", r"^submodule\..*\.path$"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    git.configure(ragon_safegit::apply_env);
    // The text alone is asked: no repository, so no config of one.
    git.env("GIT_DIR", ".gitmodules/none");
    let mut git = ragon_safegit::starting(|| git.spawn()).map_err(|e| e.to_string())?;
    let mut input = git.stdin.take().ok_or("git takes no input")?;
    let writer = std::thread::spawn(move || {
        use std::io::Write;
        let _ = input.write_all(text.as_bytes());
    });
    let out = git.wait_with_output().map_err(|e| e.to_string())?;
    let _ = writer.join();
    let text = String::from_utf8(out.stdout).map_err(|e| e.to_string())?;
    // git ends with 1 when no key matches.
    if !(out.status.success() || out.status.code() == Some(1) && text.is_empty()) {
        return Err(tail_of(&String::from_utf8_lossy(&out.stderr), 3, 300).0);
    }
    let path = |entry: &str| {
        let path = entry.split_once('\n').map_or("", |(_, path)| path);
        match path.trim_end_matches('/') {
            "" => Err("a submodule without a path".to_string()),
            path => Ok(path.to_string()),
        }
    };
    text.split('\0')
        .filter(|e| !e.is_empty())
        .map(path)
        .collect()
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
    // git's advice on line endings would stand among its output.
    let mut argv = vec!["git", "-c", "core.safecrlf=false"];
    argv.extend(hardened.iter().map(String::as_str));
    let mut spec = RunSpec::new(&argv, repo, 30);
    spec.env.extend(ragon_safegit::FIXED_ENV.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())));
    // A path is that path: `app/[id]` is a folder, not a pattern.
    spec.env.push(("GIT_LITERAL_PATHSPECS".into(), "1".into()));
    let out = runner.run(&spec)?;
    if out.timed_out || out.exit != Some(0) {
        let (tail, _) = tail_of(&out.output, 3, 300);
        return Err(format!("git {} failed: {tail}", args.first().copied().unwrap_or("")));
    }
    if out.output.len() >= GIT_BYTES {
        return Err(format!(
            "git {} printed more than is read",
            args.first().copied().unwrap_or("")
        ));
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
        let (Some(xy), Some(path)) = (rec.get(..2), rec.get(3..)) else {
            continue;
        };
        let path = path.to_string();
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
pub(crate) mod tests {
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
    fn killing_parent_runner_terminates_contained_child_tree() {
        ends_with_its_runner("exec::tests::killing_parent_runner_terminates_contained_child_tree", "waits");
    }

    /// Only macOS can lose it: elsewhere the system keeps the family together.
    #[test]
    fn killing_parent_runner_terminates_a_grandchild_whose_parent_has_ended() {
        const TEST: &str = "exec::tests::killing_parent_runner_terminates_a_grandchild_whose_parent_has_ended";
        ends_with_its_runner(TEST, "ends at once");
    }

    /// As above, and the grandchild has left the command's session too.
    #[test]
    fn killing_parent_runner_terminates_a_grandchild_of_another_session() {
        const TEST: &str = "exec::tests::killing_parent_runner_terminates_a_grandchild_of_another_session";
        ends_with_its_runner(TEST, "ends later");
    }

    /// Kills a runner whose command has started a middle process, and that one a leaf out of the
    /// command's process group. `middle`: whether it waits for the leaf, ends at once, or ends after
    /// some looks at what runs, with the leaf in a session of its own.
    fn ends_with_its_runner(test: &str, middle: &str) {
        use std::io::ErrorKind;
        use std::net::{TcpListener, TcpStream};

        const MIDDLE: &str = "RAGON_TEST_PARENT_DEATH_MIDDLE";
        const ADDRESS: &str = "RAGON_TEST_PARENT_DEATH_ADDRESS";
        const ROLE: &str = "RAGON_TEST_PARENT_DEATH_ROLE";
        let exe = std::env::current_exe().unwrap();
        let args = ["--include-ignored", "--exact", test];

        if let Ok(address) = std::env::var(ADDRESS) {
            match std::env::var(ROLE).as_deref() {
                Ok("runner") => {
                    let mut spec = RunSpec::new(&[], &std::env::temp_dir(), 60);
                    spec.argv = std::iter::once(exe.to_str().unwrap())
                        .chain(args)
                        .map(str::to_owned)
                        .collect();
                    spec.env.push((ROLE.into(), "command".into()));
                    SystemRunner.run(&spec).unwrap();
                }
                Ok("command") if std::env::var(MIDDLE).unwrap() != "waits" => {
                    let mut middle = Command::new(exe);
                    assert!(middle.args(args).env(ROLE, "middle").status().unwrap().success());
                    // It was waited for. Now the test may end the runner.
                    let mut peer = TcpStream::connect(address).unwrap();
                    peer.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
                    let _ = peer.read(&mut [0]);
                }
                Ok("middle") => {
                    let mut leaf = Command::new(exe);
                    leaf.args(args).env(ROLE, "leaf");
                    let later = std::env::var(MIDDLE).unwrap() == "ends later";
                    #[cfg(unix)]
                    {
                        use std::os::unix::process::CommandExt;
                        if later {
                            // SAFETY: one system call.
                            unsafe { leaf.pre_exec(|| if libc::setsid() < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }) };
                        } else {
                            leaf.process_group(0);
                        }
                    }
                    leaf.spawn().unwrap();
                    if later {
                        std::thread::sleep(Duration::from_millis(500));
                    }
                }
                Ok("command") => {
                    let mut leaf = Command::new(exe);
                    leaf.args(args).env(ROLE, "leaf");
                    // Out of the command's process group: ending that group alone is not enough.
                    #[cfg(unix)]
                    std::os::unix::process::CommandExt::process_group(&mut leaf, 0);
                    assert!(leaf.status().unwrap().success());
                }
                Ok("leaf") => {
                    let mut peer = TcpStream::connect(address).unwrap();
                    // Closing the test end also cleans up the fixture when the assertion fails.
                    peer.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
                    let _ = peer.read(&mut [0]);
                }
                _ => panic!("missing helper role"),
            }
            return;
        }

        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut runner = Command::new(exe)
            .args(args)
            .env(ADDRESS, listener.local_addr().unwrap().to_string())
            .env(ROLE, "runner")
            .env(MIDDLE, middle)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        // The leaf, and the command once it has waited for the middle process.
        let due = if middle == "waits" { 1 } else { 2 };
        let mut peers = Vec::new();
        while peers.len() < due && Instant::now() < deadline {
            match listener.accept() {
                Ok((peer, _)) => peers.push(peer),
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        runner.kill().unwrap();
        runner.wait().unwrap();
        assert_eq!(peers.len(), due, "the contained grandchild did not start");
        for mut peer in peers {
            peer.set_nonblocking(false).unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            // It never writes: its end closes the connection, on Windows with a reset.
            let gone = match peer.read(&mut [0]) {
                Ok(n) => n == 0,
                Err(e) => e.kind() == ErrorKind::ConnectionReset,
            };
            assert!(gone, "the grandchild survived the runner");
        }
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
    fn a_run_ends_with_what_left_its_session() {
        let dir = std::env::temp_dir().join(format!("ragon-exec-late-{}", std::process::id()));
        // A process of its own session, with none of the run's pipes, that writes a second later.
        let behind = r#"start /b cmd /d /c "echo x >started & ping -n 4 127.0.0.1 >nul & echo x >late" >nul 2>&1"#;
        // Once the command ends by itself, once its time is over.
        for (exit, waits) in [(Some(0), "0"), (None, "30")] {
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let then = if exit.is_some() {
                "ping -n 2"
            } else {
                "ping -n 31"
            };
            let windows = format!("{behind} & {then} 127.0.0.1 >nul & exit 0");
            let leaves: &[&str] = if cfg!(windows) {
                &["cmd", "/d", "/c", &windows]
            } else {
                &["perl", "-MPOSIX", "-e", LEAVES, waits]
            };
            // Over before it writes.
            let limit = if cfg!(windows) { 2 } else { 1 };
            let mut spec = RunSpec::new(leaves, &dir, if exit.is_some() { 20 } else { limit });
            spec.disposable = true;
            let out = SystemRunner.run(&spec).unwrap();
            assert_eq!(
                (out.exit, out.timed_out),
                (exit, exit.is_none()),
                "{}",
                out.output
            );
            assert!(dir.join("started").exists(), "it ran");
            std::thread::sleep(Duration::from_millis(3000));
            assert!(!dir.join("late").exists(), "it wrote after the run");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `run_test` alone runs in the worktree itself: no folder tells what belongs to the run.
    #[cfg(unix)]
    #[test]
    fn a_run_ends_with_what_left_its_folder_too_or_has_no_result() {
        // As `LEAVES`, but it goes elsewhere. `twice`: by a process that has ended itself.
        const LEAVES_AWAY: &str = r#"
            my ($twice, $wait, $dir) = @ARGV;
            my ($r, $w) = POSIX::pipe();
            my $one = fork;
            if (!$one) {
                POSIX::setsid();
                if ($twice) { exit 0 if fork; }
                chdir "/";
                for (0..63) { POSIX::close($_) if $_ != $w }
                open(my $s, ">", "$dir/started"); close $s;
                POSIX::write($w, "x", 1); POSIX::close($w);
                select(undef, undef, undef, 1.5);
                open(my $f, ">", "$dir/late"); print $f "x"; close $f;
                POSIX::_exit(0);
            }
            waitpid($one, 0) if $twice;
            POSIX::close($w); my $b; POSIX::read($r, $b, 1);
            sleep $wait;
            exit 0;
        "#;
        let run = |twice: &'static str, waits: &'static str| {
            let tag = format!("ragon-exec-away-{twice}{waits}-{}", std::process::id());
            let dir = std::env::temp_dir().join(tag);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let to = dir.display().to_string();
            let argv = ["perl", "-MPOSIX", "-e", LEAVES_AWAY, twice, waits, &to];
            let limit = if waits == "0" { 20 } else { 1 };
            let out = SystemRunner.run(&RunSpec::new(&argv, &dir, limit));
            assert!(dir.join("started").exists(), "it ran");
            // A writer that ended before the run was over is part of it.
            let before = dir.join("late").exists();
            std::thread::sleep(Duration::from_millis(3000));
            let late = dir.join("late").exists() && !before;
            let _ = std::fs::remove_dir_all(&dir);
            (twice, waits, out.map(|out| out.exit), late)
        };
        let cases = [("", "0"), ("", "30"), ("1", "0"), ("1", "30")];
        let runs: Vec<_> = std::thread::scope(|s| {
            let runs = cases.map(|(twice, waits)| s.spawn(move || run(twice, waits)));
            runs.into_iter().map(|run| run.join().unwrap()).collect()
        });
        for (twice, waits, exit, late) in runs {
            let what = format!("{twice:?} {waits}: {exit:?}");
            // macOS forgets who started a process when the one between them has ended unseen.
            let lost = cfg!(target_os = "macos") && twice == "1" && exit.is_err();
            assert!(lost || !late, "it wrote after a run with a result: {what}");
            let own = (waits == "0").then_some(0);
            assert!(lost || exit == Ok(own), "{what}");
        }
    }

    /// Leaves a daemon that writes `late` a second later, then waits as long as it is told.
    pub(crate) const LEAVES: &str = r#"
        my $wait = shift;
        my ($r, $w) = POSIX::pipe();
        if (!fork) {
            POSIX::setsid();
            exit 0 if fork;
            for (0..63) { POSIX::close($_) if $_ != $w }
            open(my $s, ">", "started"); close $s;
            POSIX::write($w, "x", 1); POSIX::close($w);
            select(undef, undef, undef, 1.5);
            open(my $f, ">", "late"); print $f "x"; close $f;
            POSIX::_exit(0);
        }
        POSIX::close($w); my $b; POSIX::read($r, $b, 1);
        sleep $wait;
        exit 0;
    "#;

    /// Bug #5273 on macOS. Goes to the background as every such program does: the two processes
    /// between have ended before anybody looks. Its number is in `to`; it goes on as `then`, or as it
    /// is.
    #[cfg(target_os = "macos")]
    const BACKGROUND: &str = r#"
        my ($wait, $to, @then) = @ARGV;
        if (!fork) {
            POSIX::setsid();
            if (!fork) {
                if (!fork) {
                    chdir "/";
                    open(STDOUT, ">", "/dev/null"); open(STDERR, ">", "/dev/null");
                    open(my $f, ">", "$to.new"); print $f $$; close $f; rename "$to.new", $to;
                    POSIX::close($_) for 3..63;
                    exec @then if @then;
                    sleep 60;
                }
                POSIX::_exit(0);
            }
            POSIX::_exit(0);
        }
        select(undef, undef, undef, 0.05) until -e $to;
        sleep $wait;
    "#;

    /// Runs a command that says `started` and waits for `go`, and two programs of a stranger
    /// meanwhile. Gives the answer, whether the stranger's still ran after it, and the folder.
    #[cfg(target_os = "macos")]
    fn with_a_strangers_program(
        name: &str,
        command: &[&str],
        limit: u64,
    ) -> (Result<RunOutput, String>, bool, PathBuf) {
        let dir = std::env::temp_dir().join(format!("ragon-exec-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let spec = RunSpec::new(command, &dir, limit);
        let ran = std::thread::spawn(move || SystemRunner.run(&spec));
        let until = Instant::now() + Duration::from_secs(20);
        while !dir.join("started").exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        // No start of the runner's: another program of this account, younger than the command.
        let strangers = [("stranger", &[][..]), ("stranger-2", &["/bin/sleep", "60"][..])];
        for (file, then) in strangers {
            let to = dir.join(file).display().to_string();
            let mut perl = Command::new("perl");
            perl.args(["-MPOSIX", "-e", BACKGROUND, "0", &to]).args(then);
            let made = crate::contain::mark::without(|| perl.spawn());
            assert!(made.unwrap().wait().unwrap().success());
        }
        std::fs::write(dir.join("go"), "").unwrap();
        let ran = ran.join().unwrap();
        let there = strangers.map(|(file, _)| ends(&dir.join(file)));
        (ran, there == [true; 2], dir)
    }

    /// Ends the program whose number is in `file`; true when it still ran.
    #[cfg(target_os = "macos")]
    fn ends(file: &Path) -> bool {
        let pid = std::fs::read_to_string(file).unwrap();
        // SAFETY: a signal to a program this test started.
        unsafe { libc::kill(pid.parse().unwrap(), libc::SIGKILL) == 0 }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_strangers_program_neither_stops_a_run_nor_is_ended_on_macos() {
        const WAITS: &str = "touch started; until [ -e go ]; do sleep 0.05; done; sleep $0";
        for (name, wait, limit, exit) in [
            ("stranger-end", "0", 30, Some(0)),
            ("stranger-limit", "60", 3, None),
        ] {
            let (ran, there, dir) =
                with_a_strangers_program(name, &["sh", "-c", WAITS, wait], limit);
            let ran = ran.map(|ran| (ran.exit, ran.timed_out));
            assert_eq!(ran, Ok((exit, exit.is_none())), "{name}");
            assert!(there, "{name}: a stranger's program was ended");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// The other side of it: beside a stranger's program, what a run itself left is no less seen.
    /// The run inside the run looks after its own. (`tests/other_rights.rs` is about `top`.)
    #[cfg(target_os = "macos")]
    #[test]
    fn what_a_run_left_beside_a_strangers_program_is_ended_or_named_on_macos() {
        const LEAVES: &str = r#"
            touch started; until [ -e go ]; do sleep 0.05; done
            script=$0; exec perl -MPOSIX -e "$script" 0 "$PWD/left" "$@"
        "#;
        let own = std::env::current_exe().unwrap().display().to_string();
        let helper = "exec::tests::helper_that_runs_what_leaves_a_program";
        let inside = format!(
            "touch started; until [ -e go ]; do sleep 0.05; done; \
             RAGON_DELEGATE_LEAVES=\"$PWD\" exec '{own}' --ignored --exact {helper}"
        );
        let alone = ["sh", "-c", LEAVES, BACKGROUND];
        let plain = ["sh", "-c", LEAVES, BACKGROUND, "/bin/sleep", "60"];
        let within = ["sh", "-c", &inside];
        std::thread::scope(|scope| {
            for (name, command) in [
                ("left-as-it-is", &alone[..]),
                ("left-plain", &plain[..]),
                ("left-within", &within[..]),
            ] {
                scope.spawn(move || {
                    let (ran, _, dir) = with_a_strangers_program(name, command, 40);
                    let there = ends(&dir.join("left"));
                    let _ = std::fs::remove_dir_all(&dir);
                    assert!(
                        ran.is_err() || !there,
                        "{name}: what it left still ran and nobody said so: {ran:?}"
                    );
                });
            }
        });
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "started by what_a_run_left_beside_a_strangers_program_is_ended_or_named_on_macos"]
    fn helper_that_runs_what_leaves_a_program() {
        let Some(dir) = std::env::var_os("RAGON_DELEGATE_LEAVES") else {
            return;
        };
        let to = Path::new(&dir).join("left").display().to_string();
        let argv = ["perl", "-MPOSIX", "-e", BACKGROUND, "0", &to, "/bin/sleep", "60"];
        // Its answer is not the question here: this process ends well, the program it left runs on.
        let _ = SystemRunner.run(&RunSpec::new(&argv, Path::new(&dir), 20));
    }

    /// What this process starts for itself beside a run (the index for `lookup`, `gh` and git for
    /// `watch`, git for a task, the look for a batch scope) is not the run's, also when it starts in the moment the run's command
    /// does: the run's answer never waits for it. Each start in a process of its own, as the mark and
    /// the search path are the whole process's.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_program_of_this_process_started_beside_a_run_is_not_the_runs_on_macos() {
        let helpers = ["lookup", "watch", "watch-git", "watch-git-config", "submodules", "batch-scope"].map(|start| {
            let name = format!("ragon-exec-beside-{start}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let mut helper = Command::new(std::env::current_exe().unwrap());
            helper
                .args(["--ignored", "--exact", "--nocapture"])
                .arg("exec::tests::helper_that_starts_a_program_beside_a_run")
                .envs([("RAGON_DELEGATE_BESIDE", dir.as_os_str()), ("RAGON_DELEGATE_START", start.as_ref())])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            (start, dir, crate::contain::mark::without(|| helper.spawn()).unwrap())
        });
        let mut wrong = Vec::new();
        for (start, dir, helper) in helpers {
            let out = helper.wait_with_output().unwrap();
            let said = [out.stdout, out.stderr].concat();
            let said = String::from_utf8_lossy(&said).into_owned();
            if !(out.status.success() && said.contains("1 passed")) {
                wrong.push(format!("{start}: {said}"));
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "started by a_program_of_this_process_started_beside_a_run_is_not_the_runs_on_macos"]
    fn helper_that_starts_a_program_beside_a_run() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::process::CommandExt;

        let Some(dir) = std::env::var_os("RAGON_DELEGATE_BESIDE").map(PathBuf::from) else {
            return;
        };
        let start = std::env::var("RAGON_DELEGATE_START").unwrap();
        let appears = |file: &str, seconds: u64| {
            let until = Instant::now() + Duration::from_secs(seconds);
            while !dir.join(file).exists() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            dir.join(file).exists()
        };

        // Programs that say their number and run until `go`. git's look at the checkout's config is a
        // start of its own, before the command that was asked for.
        let bin = dir.join("bin");
        std::fs::create_dir(&bin).unwrap();
        let waits = format!(
            "cd '{}' && echo $$ > started.new && mv started.new started\nuntil [ -e go ]; do sleep 0.05; done\n",
            dir.display()
        );
        let at_once = match start.as_str() {
            "watch-git" => "case \"$*\" in *--show-scope*) exit 0;; esac\n",
            "watch-git-config" => "case \"$*\" in *--show-scope*) ;; *) exit 0;; esac\n",
            _ => "",
        };
        for program in ["ragon-code", "gh", "git", "systemd-run"] {
            let file = bin.join(program);
            std::fs::write(&file, format!("#!/bin/sh\n{at_once}{waits}")).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        // SAFETY: nothing else in this process reads or sets a variable now.
        unsafe { std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.display())) };

        // The command's start lasts until `over`, and with it the time its mark is in place.
        let path = |file: &str| CString::new(dir.join(file).as_os_str().as_bytes()).unwrap();
        let (placed, over) = (path("placed"), path("over"));
        let mut cmd = ragon_safegit::programs::given("/bin/sh").unwrap();
        cmd.args(["-c", "until [ -e end ]; do sleep 0.05; done"])
            .current_dir(&dir)
            .stdin(Stdio::null());
        cmd.configure(|cmd| {
            // SAFETY: system calls alone, which is what a forked child may do.
            unsafe {
                cmd.pre_exec(move || {
                    libc::close(libc::open(placed.as_ptr(), libc::O_CREAT | libc::O_WRONLY, 0o600));
                    for _ in 0..6000 {
                        if libc::access(over.as_ptr(), libc::F_OK) == 0 {
                            break;
                        }
                        libc::usleep(5000);
                    }
                    Ok(())
                });
            }
        });
        let run = std::thread::spawn(move || Contained::spawn(&mut cmd));
        assert!(appears("placed", 20), "the command did not start");

        let call = |name: &str, arguments: serde_json::Value| {
            let params = serde_json::json!({ "name": name, "arguments": arguments });
            let line = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params });
            std::thread::spawn(move || {
                let mut probe = crate::watch::SystemProbe::new();
                let backends = crate::mcp::Backends::system();
                crate::mcp::handle_line(&line.to_string(), None, &mut probe, &backends).unwrap()
            })
        };
        let watch = |command: &str| call("watch", serde_json::json!({ "kind": "command", "command": command, "timeout_s": 60 }));
        let beside = match start.as_str() {
            "lookup" => call("lookup", serde_json::json!({ "op": "def", "name": "x", "repo": &dir })),
            "watch" => watch("gh run view 1"),
            "submodules" => std::thread::spawn(|| format!("{:?}", declared(String::new()))),
            "batch-scope" => {
                let mut spec = RunSpec::new(&["true"], &dir, 60);
                spec.batch = true;
                std::thread::spawn(move || format!("{:?}", SystemRunner.run(&spec)))
            }
            _ => watch("git status"),
        };
        // It starts now, or not before the command has: then this waits in vain.
        appears("started", 5);
        std::fs::write(dir.join("over"), "").unwrap();
        let mut run = run.join().unwrap().unwrap();
        if !appears("started", 20) {
            let _ = run.end(None);
            panic!("{start}: no program started: {}", beside.join().unwrap());
        }

        // A stranger's program, so that the mark alone can say whether anything is left.
        let to = dir.join("stranger").display().to_string();
        let mut perl = Command::new("perl");
        perl.args(["-MPOSIX", "-e", BACKGROUND, "0", &to]);
        let made = crate::contain::mark::without(|| perl.spawn());
        assert!(made.unwrap().wait().unwrap().success());

        std::fs::write(dir.join("end"), "").unwrap();
        let ran = finish(&mut run, Instant::now() + Duration::from_secs(20), None, || false);
        let number = std::fs::read_to_string(dir.join("started")).unwrap();
        // SAFETY: no signal, only the question whether it runs.
        let runs = unsafe { libc::kill(number.trim().parse().unwrap(), 0) == 0 };
        std::fs::write(dir.join("go"), "").unwrap();
        let strangers = ends(&dir.join("stranger"));
        let _ = beside.join();
        assert_eq!(ran.map(|status| status.map(|status| status.success())), Ok(Some(true)), "{start}");
        assert!(runs, "{start}: the run's answer waited for it, or ended it");
        assert!(strangers, "{start}: a stranger's program was ended");
    }

    #[test]
    fn sandboxed_commands_start_in_their_folder_inside_the_workspace_sandbox() {
        let words = ["/bin/cargo".into(), "test".into(), "x".into()];
        let argv = sandboxed_on(false, "ragon", Path::new("/w"), Path::new("/w/crate"), &words).unwrap();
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
    fn on_windows_the_sandbox_is_asked_for_windows_own_programs() {
        let words = ["C:/it's/cargo.exe".into(), "test".into(), "x y".into()];
        let (wt, dir) = (Path::new(r"\\?\C:\w"), Path::new("\\\\?\\C:\\w\\R&D it\u{2019}s"));
        let argv = sandboxed_on(true, "ragon", wt, dir, &words).unwrap();
        let (shell, script) = (&argv[8], argv.last().unwrap());
        assert!(shell.ends_with("powershell.exe"), "{argv:?}");
        let wanted = "Set-Location -LiteralPath 'C:\\w\\R&D it\u{2019}\u{2019}s'; & 'C:/it''s/cargo.exe' 'test' 'x y'; exit $LASTEXITCODE";
        assert!(script.ends_with(wanted), "{script}");
        assert!(nothing_on(true)[0].ends_with("cmd.exe"), "{:?}", nothing_on(true));
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_without_sh_and_true_runs_what_the_sandbox_is_asked_for() {
        /// Runs what the sandbox would run, with Windows' own programs alone on the search path.
        struct Inside;
        impl Runner for Inside {
            fn run(&self, spec: &RunSpec) -> Result<RunOutput, String> {
                let start = spec.argv.iter().position(|a| a == "--").unwrap() + 1;
                let mut inner = spec.clone();
                inner.argv.drain(..start);
                let system = ragon_safegit::programs::system("");
                inner.env.push(("PATH".into(), system.display().to_string()));
                SystemRunner.run(&inner)
            }
        }
        let wt = std::env::temp_dir().join(format!("ragon-exec-windows-{}", std::process::id()));
        let dir = wt.join("R&D it's 100%PATH% \u{2019}here");
        std::fs::create_dir_all(&dir).unwrap();
        let (wt, dir) = (wt.canonicalize().unwrap(), dir.canonicalize().unwrap());
        sandbox_check(&Inside, "ragon", &wt).unwrap();
        let run = |argv: &[&str]| {
            let argv: Vec<String> = argv.iter().map(|a| a.to_string()).collect();
            let mut spec = RunSpec::new(&[], &wt, 60);
            spec.argv = sandboxed("ragon", &wt, &dir, &argv).unwrap();
            Inside.run(&spec).unwrap()
        };
        let cmd = ragon_safegit::programs::system("cmd.exe").display().to_string();
        let ended = run(&[&cmd, "/d", "/c", "echo x>here & exit 7"]);
        assert_eq!(ended.exit, Some(7), "{}", ended.output);
        assert!(dir.join("here").is_file(), "it did not start in its folder");
        assert_ne!(run(&[r"C:\no\such\program.exe"]).exit, Some(0));
        let _ = std::fs::remove_dir_all(&wt);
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
}


#[cfg(test)]
mod cancellation_tests {
    use super::*;

    #[test]
    fn cancellation_does_not_wait_for_worktree_write() {
        let request = Arc::new(Cancellation::default());
        let other = request.clone();
        std::thread::spawn(move || other.cancel()).join().unwrap();
        assert!(request.requested());
        assert_eq!(request.commit_write(), Err("request cancelled"));
    }

    #[test]
    fn cancellation_after_worktree_commit_keeps_the_reply() {
        let request = Cancellation::default();
        request.commit_write().unwrap();
        request.cancel();
        assert!(!request.requested());
    }
}
