//! The `task` tool, classes T1 to T5: plan, execute, test
//! (`specs/DREAMFERENCE_RAGON_CLAUDE_PLUGIN.md` §4.2, §6.2, §6.3).
//!
//! The caller (a Claude agent) hands over a spec: a linked worktree, the files that may change,
//! the steps and ONE acceptance test. The server runs the local `ragon exec` in a copy of that
//! worktree ([`crate::copy`]), then checks the result itself, never trusting the agent, and takes
//! over the changed files of the scope alone: no commit, no file outside the allowed list (left
//! behind, and the task fails), no test file outside T2, the class's size limit, the acceptance
//! test, and ruff on touched Python. It returns facts (a bounded diff, the files, the acceptance
//! tail) and never commits. Every task is appended to a ledger, without content, and the
//! reviewer's verdict is appended later, so a class can be gated on its measured acceptance.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::copy::{Change, Changes, Source, seen_by_git, show_new};
use crate::exclude::{Rules, acceptance_file_change, dependency_change, is_manifest, lockfile};
use crate::exec::{
    GitFolders, RunSpec, Runner, Submodules, SystemRunner, Tracked, committed, delegate_ragon_bin,
    git, git_file, in_sandbox, linked_worktree, parse_numstat, sandbox_check, sandbox_env,
    sandboxed, status_entries, tail_of,
    tracked, venv_tool,
};
use crate::links::Links;
use crate::paths::{Place, as_kept, fold, no_plain_file, place, read_own, read_text};
use crate::state::{State, Work};
use crate::tools::{RunTestRequest, RunTestResult, TestCommand, run_test_in, test_command};

/// The classes `task` serves.
pub const TASK_CLASSES: &[&str] = &["T1", "T2", "T3", "T4", "T5"];
/// Verdicts the coordinator can record.
pub const VERDICTS: &[&str] = &["accept", "reject", "reverted", "shadow_miss"];
/// Seconds `ragon exec` may run, default and maximum.
pub const DEFAULT_AGENT_TIMEOUT_S: u64 = 1_500;
pub const MAX_AGENT_TIMEOUT_S: u64 = 3_600;
/// Characters of diff returned at most (about 5,000 tokens, under the spec's 8,000); a larger
/// diff fails the task as `too_large` and is saved to `diff.patch` in the task's folder (§4.2).
pub const MAX_DIFF_CHARS: usize = 20_000;
/// Characters of the agent's last message returned at most.
pub const MAX_NOTE_CHARS: usize = 1_500;
/// Acceptance rate a class needs, over at least [`MIN_DECIDED`] decided tasks.
pub const GATE_RATE: f64 = 0.95;
pub const MIN_DECIDED: usize = 20;
const MAX_FILES: usize = 20;
const MAX_STEPS: usize = 20;
const MAX_STEP_CHARS: usize = 1_000;

/// Where the plugin keeps its state and which model it talks to.
#[derive(Debug, Clone)]
pub struct TaskEnv {
    /// `$CODEX_HOME` (default `~/.ragon`).
    pub codex_home: PathBuf,
    pub max_parallel: usize,
    pub ragon_bin: String,
    /// The user's `~/.config/dreamference/config.toml`, read for `[claude_plugin] exclude`.
    pub user_config: Option<PathBuf>,
    /// The folders every sandboxed command may write, whatever it was started for (`/tmp`). A task
    /// is refused for a worktree in one of them.
    pub open_to_all: Vec<PathBuf>,
}

impl TaskEnv {
    pub fn from_env() -> Self {
        let codex_home = ragon_airgapped::codex_home().unwrap_or_else(|| PathBuf::from(".ragon"));
        let max_parallel = std::env::var("DREAMFERENCE_DELEGATE_MAX_PARALLEL")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .map(|v| v as usize)
            .filter(|v| *v >= 1)
            .unwrap_or(2);
        let ragon_bin = delegate_ragon_bin();
        let user_config = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| ragon_airgapped::home_dir().map(|h| h.join(".config")))
            .map(|c| c.join("dreamference").join("config.toml"));
        Self {
            codex_home,
            max_parallel,
            ragon_bin,
            user_config,
            open_to_all: temp_folders(),
        }
    }

    fn state_dir(&self) -> PathBuf {
        self.codex_home.join("claude-plugin")
    }

    /// The folder of [`TaskEnv::open_to_all`] that `path` (canonical) lies in, if any.
    fn open_folder(&self, path: &Path) -> Option<PathBuf> {
        // One that cannot be resolved counts by its own name.
        let mut open = self
            .open_to_all
            .iter()
            .map(|dir| dir.canonicalize().unwrap_or_else(|_| dir.clone()));
        open.find(|dir| path.starts_with(dir))
    }
}

/// The temp folders a sandboxed command may write.
fn temp_folders() -> Vec<PathBuf> {
    let named = ["TMPDIR", "TEMP", "TMP"]
        .iter()
        .filter_map(std::env::var_os);
    let mut all: Vec<PathBuf> = named.filter(|v| !v.is_empty()).map(PathBuf::from).collect();
    all.push(std::env::temp_dir());
    if cfg!(unix) {
        all.push("/tmp".into());
    }
    all
}

/// The one acceptance test.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Acceptance {
    /// `pytest`, `cargo` or `npm`.
    pub runner: String,
    /// A pytest node id, a cargo test name or an npm test pattern.
    pub target: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub package: Option<String>,
}

/// A `task` call.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskRequest {
    /// `T1` to `T5`.
    pub class: String,
    /// A linked git worktree with no uncommitted change.
    pub worktree: String,
    /// The files that may change: exact relative paths, or folders ending in `/`.
    pub allowed_files: Vec<String>,
    pub steps: Vec<String>,
    pub acceptance: Acceptance,
    /// Seconds `ragon exec` may run (default 1,500, at most 3,600).
    #[serde(default)]
    pub timeout_s: Option<u64>,
}

/// One gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Gate {
    pub name: String,
    pub ok: bool,
    pub tail: String,
}

/// What `ragon exec` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentRun {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub seconds: u64,
    /// The agent's last message: a hint, never a fact.
    pub note: String,
}

/// The structured answer.
#[derive(Debug, Clone, Serialize)]
pub struct TaskResult {
    pub id: String,
    pub class: String,
    pub pass: bool,
    /// `ok`, or why it failed: `excluded` (a protected path, the test that judges the task, or a
    /// path that leads out of the worktree, into `.git` or into a submodule), `dependencies` (a lockfile or a
    /// dependency section), `agent`, `committed`, `scope`, `test_files`, `weakened_tests`,
    /// `too_large`, `acceptance`, `gate`, `empty`, `worktree` (the worktree itself changed while the
    /// model worked, so nothing was taken over), `server`.
    pub reason: String,
    /// The allowed files that changed.
    pub files: Vec<String>,
    /// Changes the model made that the worktree did not get.
    pub reverted: Vec<String>,
    pub changed_lines: usize,
    pub diff: String,
    /// The diff was over `MAX_DIFF_CHARS`: `diff` is empty and a note names the file holding it.
    pub diff_truncated: bool,
    pub acceptance: Option<RunTestResult>,
    pub gates: Vec<Gate>,
    pub agent: Option<AgentRun>,
    pub seconds: u64,
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------------------------------------
// Validation and policy
// ---------------------------------------------------------------------------------------------

/// The changed-line limit of a class (`§6.2`, item 6).
pub fn size_limit(class: &str) -> usize {
    if class == "T1" || class == "T3" { 400 } else { 150 }
}

/// True for a path that is a test file by the usual conventions.
pub fn is_test_path(path: &str) -> bool {
    let lower = fold(path);
    let mut parts: Vec<&str> = lower.split('/').collect();
    let name = parts.pop().unwrap_or("");
    parts.iter().any(|c| matches!(*c, "tests" | "test" | "__tests__" | "e2e"))
        || name.starts_with("test_")
        || name.contains("_test.")
        || name.contains(".test.")
        || name.contains(".spec.")
}

/// A request that may run.
struct Checked {
    worktree: PathBuf,
    /// `allowed_files`, each brought to its one form before the model runs.
    allowed: Vec<Place>,
    accept: RunTestRequest,
    test: TestCommand,
    tracked: Vec<Tracked>,
    submodules: Submodules,
}

fn validate(req: &TaskRequest) -> Result<Checked, String> {
    if !TASK_CLASSES.contains(&req.class.as_str()) {
        return Err(format!("unknown class {:?}; the classes are {}", req.class, TASK_CLASSES.join(", ")));
    }
    if req.allowed_files.is_empty() || req.allowed_files.len() > MAX_FILES {
        return Err(format!("`allowed_files` lists 1 to {MAX_FILES} files"));
    }
    if req.steps.is_empty() || req.steps.len() > MAX_STEPS {
        return Err(format!("`steps` lists 1 to {MAX_STEPS} steps"));
    }
    if req.steps.iter().any(|s| s.trim().is_empty() || s.chars().count() > MAX_STEP_CHARS) {
        return Err(format!("each step is 1 to {MAX_STEP_CHARS} characters"));
    }
    let worktree = linked_worktree(&req.worktree)?;
    let mut allowed = Vec::new();
    for f in &req.allowed_files {
        let file = place(&worktree, f, "allowed file")?;
        if file.path().is_empty() {
            return Err(format!(
                "allowed file {f} is the worktree itself; name its files or folders"
            ));
        }
        allowed.push(file);
    }
    let cwd = req
        .acceptance
        .cwd
        .as_deref()
        .map(|c| place(&worktree, c, "cwd"))
        .transpose()?;
    let tracked = tracked(&worktree).map_err(|e| format!("the submodules are unknown: {e}"))?;
    let submodules = Submodules::among(&worktree, &tracked)?;
    for f in allowed.iter().chain(&cwd) {
        if let Some(sub) = submodules.holding(f) {
            return Err(in_submodule(f, sub));
        }
    }
    let accept = RunTestRequest {
        runner: req.acceptance.runner.clone(),
        target: req.acceptance.target.clone(),
        worktree: worktree.display().to_string(),
        cwd: req.acceptance.cwd.clone(),
        package: req.acceptance.package.clone(),
        timeout_s: Some(900),
        lines: Some(60),
    };
    let test = test_command(&accept)?;
    Ok(Checked {
        worktree,
        allowed,
        accept,
        test,
        tracked,
        submodules,
    })
}

/// The prompt `ragon exec` receives: the spec and the rules the server will check anyway.
fn build_prompt(req: &TaskRequest, allowed: &[Place], accept: &RunTestRequest, test: &TestCommand) -> String {
    let steps: Vec<String> = req.steps.iter().enumerate().map(|(i, s)| format!("{}. {}", i + 1, s.trim())).collect();
    let mut cmd = match accept.runner.as_str() {
        "pytest" => {
            let (prefix, escaped_quote) = if cfg!(windows) { ("& ", "''") } else { ("", "'\\''") };
            let python = test.argv[0].replace('\'', escaped_quote);
            format!("{prefix}'{python}' -m pytest '{}' -q -x", accept.target)
        }
        "cargo" => format!("cargo test {}", accept.target),
        _ => format!("npm test -- {}", accept.target),
    };
    if let Some(p) = &accept.package {
        cmd = cmd.replacen("cargo test", &format!("cargo test -p {p}"), 1);
    }
    let cwd = accept.cwd.as_deref().map(|c| format!(" (from the folder `{c}`)")).unwrap_or_default();
    let tests = if req.class == "T2" {
        "You may edit tests, but never remove or weaken an assertion and never add a skip, xfail or ignore."
    } else {
        "Do not edit any test file."
    };
    format!(
        "You are working in a git worktree. Make exactly the change below and nothing else.\n\n\
         STEPS\n{}\n\n\
         FILES YOU MAY CHANGE (no others; a change anywhere else is reverted and the task fails)\n{}\n\n\
         DONE WHEN this command passes{cwd}: {cmd}\n\n\
         RULES\n- Run the command yourself and stop when it passes.\n- Do not commit, stash, reset, \
         switch branches or touch git state.\n- {tests}\n- Add no dependency and change no lockfile: such a change rejects the whole task.\n\
         - If the steps cannot be done within the allowed files, stop and say why in your last message.",
        steps.join("\n"),
        allowed
            .iter()
            .map(|f| format!("- {}", f.given()))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// Reasons the T2 assertion rule rejects a diff: a removed assertion with no replacement, or an
/// added skip, xfail or ignore, in a test file. A heuristic, stated as such.
pub fn weakened_tests(diff: &str) -> Option<String> {
    let mut file = String::new();
    let (mut removed, mut added) = (0usize, 0usize);
    let mut flagged: Option<String> = None;
    let check = |file: &str, removed: usize, added: usize, flagged: &mut Option<String>| {
        if is_test_path(file) && removed > added && flagged.is_none() {
            *flagged = Some(format!("{file}: {} assertion line(s) removed, {added} added", removed));
        }
    };
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git a/") {
            check(&file, removed, added, &mut flagged);
            file = rest.split(" b/").next().unwrap_or("").to_string();
            (removed, added) = (0, 0);
        } else if line.starts_with("---") || line.starts_with("+++") {
            continue;
        } else if let Some(l) = line.strip_prefix('-') {
            if l.contains("assert") {
                removed += 1;
            }
        } else if let Some(l) = line.strip_prefix('+') {
            if l.contains("assert") {
                added += 1;
            }
            let low = l.to_ascii_lowercase();
            if is_test_path(&file)
                && ["skip", "xfail", "#[ignore]", "xit(", "xdescribe("].iter().any(|m| low.contains(m))
                && flagged.is_none()
            {
                flagged = Some(format!("{file}: adds a skip, xfail or ignore"));
            }
        }
    }
    check(&file, removed, added, &mut flagged);
    flagged
}

// ---------------------------------------------------------------------------------------------
// The ledger
// ---------------------------------------------------------------------------------------------

/// The append-only ledger at `$CODEX_HOME/claude-plugin/ledger.jsonl`. No content: no brief text,
/// no code, no answer.
pub struct Ledger {
    path: PathBuf,
}

/// Counts for one class.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ClassStats {
    pub class: String,
    /// Tasks that ran to a verdict of the server (pass or fail).
    pub tasks: usize,
    /// Rejected by the server's checks.
    pub rejected_verification: usize,
    /// Passed the checks, no reviewer verdict yet.
    pub pending: usize,
    pub accepted: usize,
    pub rejected_review: usize,
    pub reverted: usize,
    pub shadow_miss: usize,
    /// `accepted / (tasks - pending)`; `None` before any task is decided.
    pub acceptance: Option<f64>,
    /// At least 20 decided, acceptance >= 95%, no revert, no shadow miss.
    pub gate_met: bool,
}

fn fnv(text: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in text.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

impl Ledger {
    pub fn new(env: &TaskEnv) -> Self {
        Self::in_folder(&env.state_dir())
    }

    fn in_folder(state: &Path) -> Self {
        Self {
            path: state.join("ledger.jsonl"),
        }
    }

    pub fn append(&self, record: &Value) -> Result<(), String> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("ledger: {e}"))?;
        }
        // One write of the whole line, under a lock: several sessions share the file, and a
        // line written in pieces is read back as none at all. The lock is on a file beside the
        // ledger: a Windows lock on the ledger itself would refuse the reads of `records`.
        let line = format!("{record}\n");
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(self.path.with_extension("jsonl.lock"))
            .map_err(|e| format!("ledger: {e}"))?;
        lock.lock().map_err(|e| format!("ledger: {e}"))?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|e| format!("ledger: {e}"))?;
        file.write_all(line.as_bytes()).map_err(|e| format!("ledger: {e}"))
    }

    fn records(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    /// The class of a task that passed the server's checks, if the id is one.
    fn passed_class(&self, id: &str) -> Option<String> {
        self.records().iter().find_map(|r| {
            (r["kind"] == "task" && r["id"] == id && r["status"] == "pass")
                .then(|| r["class"].as_str().unwrap_or("").to_string())
        })
    }

    /// Per-class statistics; the latest verdict of a task counts.
    pub fn stats(&self) -> Vec<ClassStats> {
        let records = self.records();
        let mut out = Vec::new();
        for class in TASK_CLASSES {
            let mut s = ClassStats { class: class.to_string(), ..Default::default() };
            for t in records.iter().filter(|r| r["kind"] == "task" && r["class"] == *class) {
                match t["status"].as_str() {
                    Some("fail") => {
                        s.tasks += 1;
                        s.rejected_verification += 1;
                    }
                    Some("pass") => {
                        s.tasks += 1;
                        let verdict = records
                            .iter()
                            .rfind(|r| r["kind"] == "verdict" && r["id"] == t["id"])
                            .and_then(|r| r["verdict"].as_str());
                        match verdict {
                            Some("accept") => s.accepted += 1,
                            Some("reject") => s.rejected_review += 1,
                            Some("reverted") => s.reverted += 1,
                            Some("shadow_miss") => s.shadow_miss += 1,
                            _ => s.pending += 1,
                        }
                    }
                    _ => {}
                }
            }
            let decided = s.tasks - s.pending;
            if decided > 0 {
                s.acceptance = Some(s.accepted as f64 / decided as f64);
            }
            s.gate_met = decided >= MIN_DECIDED
                && s.acceptance.unwrap_or(0.0) >= GATE_RATE
                && s.reverted == 0
                && s.shadow_miss == 0;
            out.push(s);
        }
        out
    }
}

/// Records the reviewer's verdict on a task that passed the server's checks.
pub fn record_verdict(env: &TaskEnv, id: &str, verdict: &str) -> Result<Value, String> {
    if !VERDICTS.contains(&verdict) {
        return Err(format!("unknown verdict {verdict:?}; the list is {}", VERDICTS.join(", ")));
    }
    if id.is_empty() || id.len() > 64 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err("invalid task id".to_string());
    }
    let ledger = Ledger::new(env);
    let class = ledger
        .passed_class(id)
        .ok_or_else(|| format!("no task {id} that passed the server's checks is in the ledger"))?;
    ledger.append(&json!({"kind": "verdict", "id": id, "ts": now(), "class": class, "verdict": verdict}))?;
    let stats = ledger.stats().into_iter().find(|s| s.class == class);
    Ok(json!({"id": id, "class": class, "verdict": verdict, "stats": stats}))
}

// ---------------------------------------------------------------------------------------------
// Running a task
// ---------------------------------------------------------------------------------------------

/// A slot among the `max_parallel` running tasks, released on drop.
struct Slot {
    path: PathBuf,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
    if pid == 0 {
        return false;
    }
    // SAFETY: Signal zero checks liveness without delivering a signal.
    let found = unsafe { libc::kill(pid, 0) == 0 };
    found || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

#[cfg(windows)]
fn alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

    // SAFETY: Only a valid process handle is waited on and closed.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle == 0 {
            return std::io::Error::last_os_error().raw_os_error()
                != Some(ERROR_INVALID_PARAMETER as i32);
        }
        let exited = WaitForSingleObject(handle, 0) == WAIT_OBJECT_0;
        CloseHandle(handle);
        !exited
    }
}

fn take_slot(env: &TaskEnv, state: &State, id: &str) -> Result<Slot, String> {
    let folder = state.folder("running")?;
    let dir = state.path.join("running");
    let mut running = 0;
    for entry in std::fs::read_dir(&dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "pid") {
            continue;
        }
        let stale = match read_own(&path) {
            Ok(None) => continue,
            Ok(Some(text)) => match text.trim().parse::<u32>() {
                Ok(pid) => !alive(pid),
                // Older versions created the marker before writing it. Give one
                // already starting under an older binary time to finish writing.
                Err(_) => entry
                    .metadata()
                    .and_then(|meta| meta.modified())
                    .ok()
                    .and_then(|modified| modified.elapsed().ok())
                    .is_some_and(|age| age >= std::time::Duration::from_secs(60)),
            },
            Err(_) => false,
        };
        if stale {
            let _ = std::fs::remove_file(path);
        } else {
            running += 1;
        }
    }
    if running >= env.max_parallel {
        return Err(format!("busy: {running} task(s) running, the limit is {}", env.max_parallel));
    }
    let name = format!("{id}.pid");
    let pid = std::process::id().to_string();
    #[cfg(windows)]
    folder.publish_file(&name, |file| file.write_all(pid.as_bytes())).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        let pending = format!("{id}.starting");
        let mut file = folder.make_file(&pending).map_err(|e| e.to_string())?;
        let written = file.write_all(pid.as_bytes());
        drop(file);
        if let Err(e) = written.and_then(|()| folder.rename(&pending, &folder, &name)) {
            let _ = folder.remove(&pending);
            return Err(e.to_string());
        }
    }
    Ok(Slot { path: dir.join(name) })
}

/// Refuses while a SWE-bench run is on: a `ragon-swe-*` unit is active (the model gate refuses
/// then anyway; this saves the wait).
fn benchmark_running(runner: &dyn Runner) -> Result<Option<String>, String> {
    for scope in [Some("--user"), None] {
        let mut argv = vec!["systemctl"];
        argv.extend(scope);
        argv.extend(["list-units", "ragon-swe-*", "--all", "--state=active,activating", "--no-legend", "--plain"]);
        // A machine without systemd has no such unit.
        let Ok(out) = runner.run(&RunSpec::new(&argv, Path::new("/"), 15)) else { continue };
        if out.exit != Some(0) {
            return Err("cannot verify that no benchmark is running (systemctl failed)".to_string());
        }
        if let Some(line) = out.output.lines().find(|l| l.trim_start().starts_with("ragon-swe-")) {
            return Ok(Some(line.split_whitespace().next().unwrap_or("").to_string()));
        }
    }
    Ok(None)
}

fn is_repository(wt: &Path, folder: &str) -> bool {
    std::fs::symlink_metadata(wt.join(folder).join(".git")).is_ok()
}

/// What no task changes, fixed before the model runs. The scope is asked before the run and every
/// changed path after it, by the same function ([`Guard::refuses`]).
struct Guard {
    rules: Rules,
    submodules: Submodules,
    /// The other names the worktree's links give a path.
    links: Links,
    /// The acceptance test: the file that judges the task.
    test: TestCommand,
}

type Refusal = (&'static str, String);

impl Guard {
    /// Every name of `place`, and every name a link shows one of them under.
    fn names(&self, place: &Place) -> Result<Vec<String>, String> {
        let mut all: Vec<String> = place.names().to_vec();
        for name in place.names() {
            for other in self.links.names(name)? {
                if !all.contains(&other) {
                    all.push(other);
                }
            }
        }
        Ok(all)
    }

    /// Why a change to `at` in `wt` is refused, by any of its names, with the reason of the result.
    fn refuses(&self, wt: &Path, at: &Place) -> Option<Refusal> {
        let excluded = |why: String| Some(("excluded", why));
        if let Some(sub) = self.submodules.holding(at) {
            return excluded(in_submodule(at, sub));
        }
        let names = match self.names(at) {
            Ok(names) => names,
            Err(why) => return excluded(why),
        };
        // A name given by a link says so.
        let shown = |name: &String, why: String| match at.names().contains(name) {
            true => why,
            false => format!("{} is what {name} shows: {why}", at.given()),
        };
        for name in &names {
            if let Some(rule) = self.rules.matching(name) {
                return excluded(shown(name, rule.explain(name)));
            }
        }
        for name in &names {
            if lockfile(name).is_some() {
                let why = dependency_change(name, None, None)?;
                return Some(("dependencies", shown(name, why)));
            }
        }
        for name in at.names() {
            let mut folder = name.as_str();
            loop {
                if !folder.is_empty() && is_repository(wt, folder) {
                    return excluded(format!(
                        "{name} is in {folder}, a git repository of its own"
                    ));
                }
                match folder.rsplit_once('/') {
                    Some((above, _)) => folder = above,
                    None => break,
                }
            }
            if let Some(why) = no_plain_file(wt, name) {
                return excluded(why);
            }
        }
        None
    }

    /// Why the declared scope is refused, if it is. A folder is checked by its names and by every
    /// file git tracks under it.
    fn scope(&self, wt: &Path, tracked: &[Tracked], allowed: &[Place]) -> Result<(), String> {
        for entry in allowed {
            if let Some((_, why)) = self.refuses(wt, entry) {
                return Err(format!("the scope is refused: {why}"));
            }
            if !entry.is_folder() {
                continue;
            }
            let refused = |why: String| format!("the scope {} is refused: {why}", entry.given());
            if let Some(sub) = self.submodules.below(entry) {
                return Err(refused(format!(
                    "it holds the submodule {sub}, which a task never changes; name the files or folders beside it"
                )));
            }
            for path in tracked.iter().map(|t| &t.path).filter(|p| entry.covers(p)) {
                for name in self.links.names(path).map_err(refused)? {
                    if let Some(rule) = self.rules.matching(&name) {
                        return Err(refused(rule.explain(&name)));
                    }
                }
                if let Some(why) = no_plain_file(wt, path) {
                    return Err(refused(why));
                }
            }
        }
        Ok(())
    }

    /// The first change no task makes, whatever its scope: one [`Guard::refuses`], one to the test
    /// that judges it, one to a dependency. `wt` is a copy with the changes, `real` the worktree
    /// it was made of; `accept` names the copy. A manifest's old content comes from HEAD and is
    /// compared section by section with the new one.
    fn changed(
        &self,
        runner: &dyn Runner,
        real: &Path,
        wt: &Path,
        changes: &[Change],
        accept: &RunTestRequest,
    ) -> Option<Refusal> {
        let excluded = |why: String| Some(("excluded", why));
        let judges = |name: &str| self.test.file.iter().any(|file| fold(file) == fold(name));
        for path in changes.iter().map(|c| c.path.as_str()) {
            let place = match place(wt, &format!("./{path}"), "changed path") {
                Ok(place) => place,
                Err(why) => return excluded(why),
            };
            if let Some(refusal) = self.refuses(wt, &place) {
                return Some(refusal);
            }
            let names = match self.names(&place) {
                Ok(names) => names,
                Err(why) => return excluded(why),
            };
            // The judge itself is looked at below: a task may write a new one. Another file that a
            // link shows as the judge, or that leads to it, is none.
            let own = |name: &&String| judges(name) && *name != path;
            let named = place.names().iter().find(own);
            if let Some(name) = named.or_else(|| names.iter().find(own).filter(|_| !judges(path))) {
                return excluded(format!(
                    "{path} leads to {name}, the file the acceptance command names"
                ));
            }
        }
        let codes: Vec<(String, char)> = changes.iter().map(|c| (c.path.clone(), c.code)).collect();
        if let Some(why) = acceptance_file_change(&codes, &self.test.file) {
            return excluded(why);
        }
        match test_command(accept) {
            Ok(test)
                if test.dir.strip_prefix(wt).ok() == self.test.dir.strip_prefix(real).ok()
                    && test.file == self.test.file => {}
            Ok(_) => return excluded("the acceptance command would run another test".into()),
            Err(why) => return excluded(why),
        }
        for change in changes.iter().filter(|c| is_manifest(&c.path)) {
            let path = &change.path;
            let before = match change.code {
                '?' => None,
                _ => git(runner, real, &["show", &format!("HEAD:{path}")]).ok(),
            };
            let why = match read_text(&wt.join(path)) {
                Ok(after) => dependency_change(path, before.as_deref(), after.as_deref()),
                Err(e) => Some(format!("{path}: its dependencies cannot be checked ({e})")),
            };
            if let Some(why) = why {
                return Some(("dependencies", why));
            }
        }
        None
    }
}

fn in_submodule(place: &Place, sub: &str) -> String {
    format!(
        "{} is inside the submodule {sub}, which a task never changes or builds in",
        place.given()
    )
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|kind| kind.is_symlink())
}

/// `text` with the folder `from` written as `to`, where it stands as a path of its own.
fn elsewhere(text: &str, from: &str, to: &str) -> String {
    if from.len() < 2 {
        return text.to_string();
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find(from) {
        let (before, after) = (&rest[..i], &rest[i + from.len()..]);
        let mut next = after.chars();
        let ends = match next.next() {
            Some('.') => !next.next().is_some_and(char::is_alphanumeric),
            Some(c) => !(c.is_alphanumeric() || matches!(c, '_' | '-')),
            None => true,
        };
        let starts =
            !before.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '/' | '.' | '_' | '-'));
        out.push_str(before);
        out.push_str(if ends && starts { to } else { from });
        rest = after;
    }
    out + rest
}

/// `accept` for the copy `copy` of the worktree `wt`.
fn accept_in(accept: &RunTestRequest, wt: &Path, copy: &Path) -> RunTestRequest {
    let target = Path::new(&accept.target);
    let is_wt = |above: &&Path| above.canonicalize().is_ok_and(|real| real == wt);
    let above = target
        .ancestors()
        .filter(|_| target.is_absolute())
        .filter(is_wt)
        .last();
    let inner = above.and_then(|above| target.strip_prefix(above).ok());
    RunTestRequest {
        worktree: copy.display().to_string(),
        target: match inner {
            Some(inner) => copy.join(inner).display().to_string(),
            None => accept.target.clone(),
        },
        ..accept.clone()
    }
}

/// Why the worktree is no longer the one the copies were made of, if so.
fn moved_on(
    runner: &dyn Runner,
    wt: &Path,
    git_text: &str,
    base: &str,
) -> Result<Option<String>, String> {
    if git_file(wt).as_deref() != Ok(git_text) {
        return Ok(Some("its .git file changed".into()));
    }
    if git(runner, wt, &["rev-parse", "HEAD"])?.trim() != base {
        return Ok(Some("its HEAD moved".into()));
    }
    let entries = status_entries(runner, wt)?;
    Ok(entries.first().map(|e| format!("{} changed", e.path)))
}

fn fail(mut r: TaskResult, reason: &str, note: &str) -> TaskResult {
    r.pass = false;
    r.reason = reason.to_string();
    r.notes.push(note.to_string());
    r
}

/// The number of a task: two of one server in the same second differ too.
fn new_id() -> String {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let at = chrono::Utc::now().format("%y%m%d%H%M%S");
    format!("t{at}-{}-{n}", std::process::id())
}

/// What git shows of the changes just taken over is what was judged; else why not.
fn shown(runner: &dyn Runner, wt: &Path, taken: &[Change]) -> Result<(), String> {
    show_new(runner, wt, taken)?;
    let seen = seen_by_git(runner, wt)?;
    // A flag in the worktree's index can hide a change from every later look.
    match taken.iter().find(|c| !seen.contains(&as_kept(&c.path))) {
        Some(c) => Err(format!("git does not show the change to {}", c.path)),
        None => Ok(()),
    }
}

/// Runs one task. `Err` is a refusal before anything ran (nothing is logged as a delegation but
/// the refusal itself); `Ok` carries the verdict of the server's checks, pass or fail.
pub fn execute(
    req: &TaskRequest,
    runner: &dyn Runner,
    env: &TaskEnv,
) -> Result<TaskResult, String> {
    let Checked {
        worktree: wt,
        allowed,
        accept,
        test,
        tracked,
        submodules,
    } = validate(req)?;
    // Where the task would write, known and checked before anything is made or removed there. What
    // every sandboxed command may write is no place for the worktree or its repository.
    let git_dirs = GitFolders::of(&wt);
    let open = |what: &str, path: &Path| match env.open_folder(path) {
        Some(dir) => Err(format!(
            "the {what} {} is in {}, which every sandboxed command may write; a task runs only for a worktree outside the temp folders",
            path.display(),
            dir.display()
        )),
        None => Ok(()),
    };
    let known = open("worktree", &wt).and_then(|()| {
        let git_dirs = git_dirs.as_ref().map_err(String::clone)?;
        open("repository", &git_dirs.common)
    });
    let state = State::at(&env.state_dir(), &wt, git_dirs.as_ref().ok(), &|path| {
        env.open_folder(path)
    });
    let state = match (state, &known) {
        (Ok(state), _) => state,
        // Without a state folder nothing is written down.
        (Err(_), Err(why)) => return Err(why.clone()),
        (Err(why), Ok(())) => return Err(why),
    };
    let ledger = Ledger::in_folder(&state.path);
    let started = std::time::Instant::now();
    let id = new_id();
    let main = git_dirs
        .as_ref()
        .ok()
        .map(|dirs| dirs.main().unwrap_or(&dirs.common));
    let repo_hash = fnv(&main.unwrap_or(&wt).display().to_string());
    let refuse = |why: String| -> Result<TaskResult, String> {
        let _ = ledger.append(&json!({"kind": "task", "id": id, "ts": now(), "class": req.class,
            "repo": repo_hash, "status": "refused", "reason": why}));
        Err(why)
    };

    let git_dirs = match known.and(git_dirs) {
        Ok(dirs) => dirs,
        Err(e) => return refuse(e),
    };

    // The protected paths (§6.1), fixed before the model runs: a scope that touches one is
    // refused, and so is a lockfile.
    let rules = match Rules::load(&wt, env.user_config.as_deref()) {
        Ok(r) => r,
        Err(e) => return refuse(format!("the protected-path rules cannot be read: {e}")),
    };
    let git_text = match git_file(&wt) {
        Ok(text) => text,
        Err(e) => return refuse(e),
    };
    let links = match Links::of(&wt, &tracked) {
        Ok(links) => links,
        Err(e) => return refuse(format!("the scope is refused: {e}")),
    };
    let guard = Guard {
        rules,
        submodules,
        links,
        test,
    };
    if let Err(e) = guard.scope(&wt, &tracked, &allowed) {
        return refuse(e);
    }
    match benchmark_running(runner) {
        Ok(Some(unit)) => return refuse(format!("a benchmark run is active ({unit}); the model is not available for tasks now")),
        Ok(None) => {}
        Err(e) => return refuse(e),
    }
    let _slot = match take_slot(env, &state, &id) {
        Ok(s) => s,
        Err(e) => return refuse(e),
    };
    match status_entries(runner, &wt) {
        Ok(entries) if entries.is_empty() => {}
        Ok(entries) => {
            let names: Vec<String> = entries.iter().take(5).map(|e| e.path.clone()).collect();
            return refuse(format!("the worktree has uncommitted changes ({}); commit or stash them first, so the task's diff is only the model's", names.join(", ")));
        }
        Err(e) => return refuse(e),
    }
    let base = match git(runner, &wt, &["rev-parse", "HEAD"]) {
        Ok(h) => h.trim().to_string(),
        Err(e) => return refuse(e),
    };
    // The model works in one copy of the worktree, the acceptance test in another. All of them go
    // when this function returns.
    let work = match Work::new(&state, &id, &git_dirs) {
        Ok(work) => work,
        Err(e) => return refuse(e),
    };
    let source = match Source::new(runner, &wt, &git_dirs, &base, &tracked, &work) {
        Ok(source) => source,
        Err(e) => return refuse(e),
    };
    let source = match req.acceptance.runner.as_str() {
        "npm" => source.with_packages(),
        _ => Ok(source),
    };
    let source = match source {
        Ok(source) => source,
        Err(e) => return refuse(e),
    };
    if let Err(e) = source.can_take_over() {
        return refuse(format!("a change could not go into the worktree: {e}"));
    }
    let model_copy = match source.copy("a", &[]) {
        Ok(copy) => copy,
        Err(e) => return refuse(format!("no copy of the worktree could be made: {e}")),
    };
    let accept_a = accept_in(&accept, &wt, &model_copy.path);
    let test_a = match test_command(&accept_a) {
        Ok(test) => test,
        Err(e) => return refuse(format!("in a copy of the tracked files: {e}")),
    };
    // The acceptance test and the gates run the model's code: only inside the sandbox. Checked
    // before the model spends its time.
    if let Err(e) = sandbox_check(runner, &env.ragon_bin, &model_copy.path) {
        return refuse(e);
    }

    let mut r = TaskResult {
        id: id.clone(),
        class: req.class.clone(),
        pass: false,
        reason: String::new(),
        files: vec![],
        reverted: vec![],
        changed_lines: 0,
        diff: String::new(),
        diff_truncated: false,
        acceptance: None,
        gates: vec![],
        agent: None,
        seconds: 0,
        notes: vec![],
    };
    let finish = |mut r: TaskResult| -> TaskResult {
        r.seconds = started.elapsed().as_secs();
        r
    };
    // A failure of the server's own git or test calls after the model ran is still a logged task.
    macro_rules! tri {
        ($e:expr) => {
            match $e {
                Ok(v) => v,
                Err(e) => {
                    let msg = format!("server error: {e}");
                    return Ok(log_and_return(&ledger, &repo_hash, env, finish(fail(r, "server", &msg))));
                }
            }
        };
    }

    // 1. The model works.
    let running = |name: &str| {
        state
            .path
            .join("running")
            .join(format!("{name}.pid"))
            .exists()
    };
    let left = work.left_behind(&running);
    if !left.is_empty() {
        r.notes.push(format!(
            "copies of {} task(s) whose server was ended are left in {}; remove them when no task runs",
            left.len(),
            state.path.join("work").display()
        ));
    }
    let made = state.folder("tasks").and_then(|tasks| {
        tasks
            .make_folder(&id, false)
            .map_err(|e| format!("the folder of the task: {e}"))
    });
    tri!(made);
    let task_dir = state.path.join("tasks").join(&id);
    let last_message = task_dir.join("last_message.txt");
    let wt_str = wt.display().to_string();
    let copy_str = model_copy.path.display().to_string();
    let mut told = req.clone();
    for step in &mut told.steps {
        for name in [req.worktree.trim_end_matches(['/', '\\']), &wt_str] {
            *step = elsewhere(step, name, &copy_str);
        }
    }
    let prompt = build_prompt(&told, &allowed, &accept_a, &test_a);
    let argv = vec![
        env.ragon_bin.clone(),
        "exec".into(),
        "-C".into(),
        copy_str.clone(),
        "-s".into(),
        "workspace-write".into(),
        // The folders the user's config opens to every session are none of the task's.
        "-c".into(),
        "sandbox_workspace_write.writable_roots=[]".into(),
        "--skip-git-repo-check".into(),
        "-o".into(),
        last_message.display().to_string(),
        prompt,
    ];
    let agent_timeout = req.timeout_s.unwrap_or(DEFAULT_AGENT_TIMEOUT_S).clamp(60, MAX_AGENT_TIMEOUT_S);
    let spec = RunSpec {
        argv,
        cwd: model_copy.path.clone(),
        env: Vec::new(),
        stdin: None,
        timeout_s: agent_timeout,
        batch: true,
        disposable: true,
    };
    let ran = runner.run(&spec);
    let note = std::fs::read_to_string(&last_message)
        .map(|t| tail_of(&elsewhere(&t, &copy_str, &wt_str), 40, MAX_NOTE_CHARS).0)
        .unwrap_or_default();
    let agent = match &ran {
        Ok(o) => AgentRun { exit_code: o.exit, timed_out: o.timed_out, seconds: o.elapsed_s, note },
        Err(e) => AgentRun { exit_code: None, timed_out: false, seconds: 0, note: e.clone() },
    };
    let agent_ok = matches!(&ran, Ok(o) if o.exit == Some(0) && !o.timed_out);
    r.agent = Some(agent);

    if ran.is_err() {
        // Something of it may still run: its copy is never looked at.
        let note = "ragon exec did not run to its end";
        return Ok(log_and_return(
            &ledger,
            &repo_hash,
            env,
            finish(fail(r, "agent", note)),
        ));
    }

    // 2. The server looks at what changed in the copy, whatever the agent says, and reads it once.
    let Changes {
        list: mut changes,
        mut refused,
    } = model_copy.changes();
    if refused.is_none()
        && tri!(git(runner, &model_copy.path, &["rev-parse", "HEAD"])).trim() != base
    {
        r.notes.push(
            "the agent moved HEAD (a commit); undone, the changes kept as working-tree changes"
                .to_string(),
        );
        r.reason = "committed".to_string();
    }
    // A worktree that changed meanwhile keeps what it holds.
    macro_rules! moved {
        ($why:expr) => {{
            let why = $why;
            r.reverted = changes.iter().map(|c| c.path.clone()).collect();
            r.files.clear();
            r.diff.clear();
            r.changed_lines = 0;
            r.diff_truncated = false;
            r.acceptance = None;
            r.gates.clear();
            let note = format!(
                "the worktree is not as the task found it: {why}; no change was taken over"
            );
            return Ok(log_and_return(
                &ledger,
                &repo_hash,
                env,
                finish(fail(r, "worktree", &note)),
            ));
        }};
    }
    if let Some(why) = tri!(moved_on(runner, &wt, &git_text, &base)) {
        moved!(why);
    }
    // The changes are judged and tested in a second copy, which the model never saw.
    let mut test_copy = None;
    if refused.is_none() {
        let mut copy = tri!(source.copy("b", &changes));
        let unseen = tri!(copy.drop_unseen(&mut changes));
        if !unseen.is_empty() {
            r.notes.push(format!(
                "git sees no change in {}; left as it was",
                unseen.join(", ")
            ));
        }
        test_copy = Some((accept_in(&accept, &wt, &copy.path), copy));
    }
    // A protected path or a dependency change, whatever the scope said, rejects the whole diff:
    // no change is taken over, in scope or not (§6.1, §6.2 item 5).
    let refusal = match (refused.take(), &test_copy) {
        (Some(why), _) => Some(("excluded", why)),
        (None, Some((accept, copy))) => guard.changed(runner, &wt, &copy.path, &changes, accept),
        (None, None) => Some(("excluded", "the changes were not looked at".to_string())),
    };
    let (Some((accept_b, test_copy)), None) = (&test_copy, &refusal) else {
        let (reason, why) = refusal.unwrap_or_default();
        r.reverted = changes.iter().map(|c| c.path.clone()).collect();
        let note = format!("{why}; the whole diff is rejected and every change reverted");
        return Ok(log_and_return(
            &ledger,
            &repo_hash,
            env,
            finish(fail(r, reason, &note)),
        ));
    };
    let mut touched: Vec<String> = Vec::new();
    let mut violations: Vec<&str> = Vec::new();
    for c in changes.iter().filter(|c| !c.ignored) {
        let out_of_scope = !allowed.iter().any(|a| a.covers(&c.path));
        let test_file = req.class != "T2" && is_test_path(&c.path);
        if out_of_scope || test_file {
            r.reverted.push(c.path.clone());
            violations.push(if out_of_scope { "scope" } else { "test_files" });
        } else {
            touched.push(c.path.clone());
        }
    }
    // New ignored files (a `conftest.py` behind a `.gitignore` rule) are invisible to the diff;
    // anything but build output is the model's and stays behind.
    for path in changes.iter().filter(|c| c.ignored).map(|c| &c.path) {
        r.notes.push(format!("{path} is new and ignored by a .gitignore rule, so not in the diff; removed"));
        r.reverted.push(path.clone());
        violations.push("scope");
    }
    r.files = touched.clone();
    let py: Vec<&str> = touched
        .iter()
        .map(String::as_str)
        .filter(|p| p.ends_with(".py"))
        .filter(|p| !is_link(&test_copy.path.join(p)) && test_copy.path.join(p).is_file())
        .collect();
    // The gates run in a third copy: the acceptance test could write in the second.
    let gate_copy = if !py.is_empty() && agent_ok && violations.is_empty() && r.reason.is_empty() {
        Some(tri!(source.copy("c", &changes)))
    } else {
        None
    };

    // The changes in scope go into the worktree after checking the judged bytes.
    let taken: Vec<Change> = changes
        .iter()
        .filter(|c| touched.contains(&c.path))
        .cloned()
        .collect();
    // 3. Read the diff in the test copy before any acceptance command can change it.
    let mut diff_args = vec!["diff", "--no-color", "--no-renames", "HEAD", "--"];
    diff_args.extend(touched.iter().map(String::as_str));
    if !touched.is_empty() {
        tri!(test_copy.show_new(&taken));
        let diff = tri!(git(runner, &test_copy.path, &diff_args));
        let mut nargs = vec!["diff", "--numstat", "--no-renames", "HEAD", "--"];
        nargs.extend(touched.iter().map(String::as_str));
        r.changed_lines =
            parse_numstat(&tri!(git(runner, &test_copy.path, &nargs))).iter().map(|n| n.added + n.deleted).sum();
        if diff.chars().count() > MAX_DIFF_CHARS {
            tri!(std::fs::write(task_dir.join("diff.patch"), &diff).map_err(|e| e.to_string()));
            r.diff_truncated = true;
        } else {
            r.diff = diff.clone();
        }
        if req.class == "T2"
            && let Some(why) = weakened_tests(&diff)
        {
            violations.push("weakened_tests");
            r.notes.push(format!("assertion rule: {why}"));
        }
    }

    let verdict = (|| -> Result<Option<(&'static str, String)>, String> {
        // 4. Verdict of the checks, in the order that is cheapest to know.
        if !r.reverted.is_empty() {
            let n = r.reverted.len();
            r.notes.push(format!("{n} change(s) outside the allowed files or in test files were reverted"));
        }
        if r.reason == "committed" {
            return Ok(Some(("committed", "a task never commits".to_string())));
        }
        if !agent_ok {
            let why = r.agent.as_ref().map(|a| if a.timed_out { "ragon exec timed out".to_string() } else { format!("ragon exec failed ({:?})", a.exit_code) }).unwrap_or_default();
            return Ok(Some(("agent", why)));
        }
        if let Some(&violation) = violations.first() {
            return Ok(Some((violation, "rejected by the policy rules (§6.2)".to_string())));
        }
        if touched.is_empty() {
            return Ok(Some(("empty", "the agent changed no allowed file".to_string())));
        }
        let limit = size_limit(&req.class);
        if r.changed_lines > limit {
            let note = format!("{} changed lines, the limit for {} is {limit}", r.changed_lines, req.class);
            return Ok(Some(("too_large", note)));
        }
        if r.diff_truncated {
            let note = format!(
                "the diff is over {MAX_DIFF_CHARS} characters; it is not returned, the full diff is at {}",
                task_dir.join("diff.patch").display()
            );
            return Ok(Some(("too_large", note)));
        }

        // 5. The acceptance test, then the cheap gates.
        let mut acc = run_test_in(accept_b, runner, &env.ragon_bin, true)?;
        acc.target = accept.target.clone();
        acc.tail = elsewhere(&acc.tail, &accept_b.worktree, &wt_str);
        acc.summary = elsewhere(&acc.summary, &accept_b.worktree, &wt_str);
        let acc_ok = acc.passed;
        r.acceptance = Some(acc);
        // The test ran the model's code in its copy: what it did there stays there.
        let after = test_copy.changes();
        let mut left: Vec<String> = after.list.into_iter().map(|c| c.path).collect();
        left.retain(|p| !touched.contains(p));
        left.extend(after.refused);
        if !left.is_empty() {
            r.notes.push(format!(
                "the test run left changes in its copy, not in the worktree: {}",
                tail_of(&left.join(", "), 5, 500).0
            ));
        }
        if taken.iter().any(|c| !test_copy.holds(c)) {
            return Ok(Some(("acceptance", "the test run changed the files of the diff after they were checked".to_string())));
        }
        if !acc_ok {
            return Ok(Some(("acceptance", "the acceptance test does not pass".to_string())));
        }
        if let Some(copy) = &gate_copy {
            let dir = &copy.path;
            let ruff = venv_tool(&wt, "ruff");
            for (name, sub) in [("ruff format --check", "format"), ("ruff check", "check")] {
                let mut argv = vec![ruff.clone(), sub.to_string()];
                if sub == "format" {
                    argv.push("--check".to_string());
                }
                if sub == "check" {
                    argv.push("--output-format=concise".to_string());
                }
                argv.push("--".to_string());
                argv.extend(py.iter().map(|p| p.to_string()));
                // ruff reads the copy's own config: the sandbox too.
                let spec = RunSpec {
                    argv: sandboxed(&env.ragon_bin, dir, dir, &argv)?,
                    cwd: dir.clone(),
                    env: sandbox_env(),
                    stdin: None,
                    timeout_s: 120,
                    batch: false,
                    disposable: true,
                };
                let out = runner.run(&spec)?;
                let mut ok = out.exit == Some(0) && !out.timed_out;
                let mut tail = tail_of(&out.output, 15, 1500).0;
                if sub == "check" && out.exit == Some(1) && !out.timed_out && !parse_findings(&out.output).is_empty() {
                    // Only findings the edit introduced fail the gate: compare with the files at HEAD.
                    let base: Result<Vec<_>, String> = py.iter().map(|p| ruff_baseline(runner, env, dir, &ruff, p)).collect();
                    match base.map(|base| introduced_findings(&out.output, &base.concat())) {
                        Ok(new) if new.is_empty() => {
                            ok = true;
                            tail = "only findings already in the files before the edit".to_string();
                        }
                        Ok(new) => tail = tail_of(&new.join("\n"), 15, 1500).0,
                        Err(e) => tail = e,
                    }
                }
                let tail = elsewhere(&tail, &dir.display().to_string(), &wt_str);
                r.gates.push(Gate { name: name.to_string(), ok, tail });
            }
            if r.gates.iter().any(|g| !g.ok) {
                return Ok(Some(("gate", "a gate fails on the touched Python files".to_string())));
            }
        }
        r.pass = true;
        r.reason = "ok".to_string();
        Ok(None)
    })();
    if let Some((reason, note)) = tri!(verdict) {
        r = fail(r, reason, &note);
    }

    if !taken.is_empty() {
        let mut why = tri!(moved_on(runner, &wt, &git_text, &base));
        if why.is_none() {
            match source.take_over(&taken) {
                Ok(taken_over) => match shown(runner, &wt, &taken).and_then(|()| {
                    runner.cancellation().map_or(Ok(()), |request| request.commit_write().map_err(str::to_owned))
                }) {
                    Ok(()) => {
                        if let Err(e) = taken_over.keep() {
                            r.notes
                                .push(format!("the changes are in the worktree, but {e}"));
                        }
                    }
                    Err(e) => {
                        why = Some(match taken_over.undo() {
                            Ok(()) => e,
                            Err(also) => format!("{e}; and not all could be put back: {also}"),
                        });
                        // This compensating write also runs when the request runner has stopped.
                        let new_paths: Vec<&str> = taken.iter().filter(|change| change.code == '?')
                            .map(|change| change.path.as_str()).collect();
                        if !new_paths.is_empty() {
                            let args: Vec<&str> = ["reset", "-q", "--"].into_iter().chain(new_paths).collect();
                            tri!(git(&SystemRunner, &wt, &args));
                        }
                    }
                },
                Err(e) => why = Some(e),
            }
        }
        if let Some(why) = why {
            moved!(why);
        }
    }

    if r.pass {
        r.notes.push("the diff is in the worktree as uncommitted changes; review it, then record the verdict with task_verdict".to_string());
    }
    Ok(log_and_return(&ledger, &repo_hash, env, finish(r)))
}

/// One ruff finding as `path: CODE message` plus its full line; the position is dropped so a
/// finding that only moved with the edit still counts as the one that was there before.
fn parse_findings(output: &str) -> Vec<(String, String)> {
    output
        .lines()
        .filter_map(|l| {
            let mut it = l.splitn(4, ':');
            let (path, line, col, rest) = (it.next()?, it.next()?, it.next()?, it.next()?);
            if line.trim().parse::<u32>().is_err() || col.trim().parse::<u32>().is_err() {
                return None;
            }
            Some((format!("{path}:{}", rest.trim()), l.to_string()))
        })
        .collect()
}

/// The lines of `after` that have no counterpart in `base` (each baseline finding cancels one).
fn introduced_findings(after: &str, base: &[(String, String)]) -> Vec<String> {
    let mut pool: Vec<&str> = base.iter().map(|(k, _)| k.as_str()).collect();
    let mut new = Vec::new();
    for (key, line) in parse_findings(after) {
        match pool.iter().position(|k| *k == key) {
            Some(i) => {
                pool.remove(i);
            }
            None => new.push(line),
        }
    }
    new
}

/// `ruff check` findings of `path` as committed at HEAD (none when it is new; an error when ruff did
/// not check it), run in the sandbox
/// with the file on stdin under its own name so the worktree's config applies.
fn ruff_baseline(
    runner: &dyn Runner,
    env: &TaskEnv,
    wt: &Path,
    ruff: &str,
    path: &str,
) -> Result<Vec<(String, String)>, String> {
    let Some(bytes) = committed(wt, path)? else {
        return Ok(vec![]);
    };
    let argv = [ruff, "check", "--output-format=concise", "--stdin-filename", path, "-"].map(String::from);
    let spec = RunSpec {
        argv: in_sandbox(&env.ragon_bin, wt, &argv),
        cwd: wt.to_path_buf(),
        env: sandbox_env(),
        stdin: Some(bytes),
        timeout_s: 120,
        batch: false,
        disposable: true,
    };
    let out = runner.run(&spec)?;
    let found = parse_findings(&out.output);
    // ruff ends with 0 when it finds nothing and with 1 when it says what it found.
    let checked = match out.exit {
        Some(0) => true,
        Some(1) => !found.is_empty(),
        _ => false,
    };
    if out.timed_out || !checked {
        let how = if out.timed_out { "was out of time" } else { "failed" };
        return Err(format!("ruff check of {path} at HEAD {how}: {}", tail_of(&out.output, 15, 1500).0));
    }
    Ok(found)
}

fn log_and_return(ledger: &Ledger, repo: &str, env: &TaskEnv, r: TaskResult) -> TaskResult {
    let _ = ledger.append(&json!({
        "kind": "task", "id": r.id, "ts": now(), "class": r.class, "repo": repo,
        "status": if r.pass { "pass" } else { "fail" }, "reason": r.reason,
        "files": r.files.len(), "reverted": r.reverted.len(), "changed_lines": r.changed_lines,
        "acceptance_ok": r.acceptance.as_ref().map(|a| a.passed),
        "gates_ok": r.gates.iter().all(|g| g.ok),
        "model_s": r.agent.as_ref().map(|a| a.seconds), "total_s": r.seconds,
    }));
    r
}

/// The ledger table for `ragon-delegate ledger`.
pub fn format_stats(stats: &[ClassStats]) -> String {
    let mut out = String::from("CLASS  TASKS  ACCEPTED  PENDING  REJ(verify)  REJ(review)  REVERTED  RATE    GATE\n");
    for s in stats {
        let rate = s.acceptance.map(|a| format!("{:.0}%", a * 100.0)).unwrap_or_else(|| "-".into());
        out.push_str(&format!(
            "{:<5}  {:<5}  {:<8}  {:<7}  {:<11}  {:<11}  {:<8}  {:<6}  {}\n",
            s.class, s.tasks, s.accepted, s.pending, s.rejected_verification, s.rejected_review,
            s.reverted, rate, if s.gate_met { "met" } else { "not met" }
        ));
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::exec::{RunOutput, git_alone};
    use crate::lookup::stays_inside;
    use crate::tools::tests::{link_folder, make_submodule_folders, submodule_spellings};
    use std::cell::RefCell;

    /// Real git on a real linked worktree; the test runner, ruff, systemctl and `ragon exec` are
    /// played: `ragon exec` writes the files the scenario says the model wrote, in the folder it is
    /// told to work in.
    struct World {
        wt: PathBuf,
        /// (path, content) the "model" writes.
        writes: Vec<(&'static str, String)>,
        /// What else it does.
        act: Box<dyn Fn(&Path)>,
        /// What `git status` says of the worktree before the model ran: a scenario may leave its
        /// own files uncommitted.
        status: String,
        played: std::cell::Cell<bool>,
        swe_unit: bool,
        accept_exit: i32,
        ruff_exit: i32,
        /// What `ruff check` prints now, and on the file at HEAD (read from its input).
        ruff_out: String,
        ruff_base_out: String,
        /// How `ruff check` ends on the file at HEAD, when not as it does now.
        ruff_base_exit: Option<i32>,
        ragon_exit: i32,
        log: RefCell<Vec<String>>,
        /// `ragon sandbox -- true` succeeds.
        sandbox_ok: bool,
        /// The extra environment `ragon exec` got.
        exec_env: RefCell<Vec<(String, String)>>,
    }

    /// The folder a command is told to work in.
    fn folder_of(argv: &[String]) -> PathBuf {
        let at = argv.iter().position(|a| a == "-C").expect("a folder") + 1;
        PathBuf::from(&argv[at])
    }

    impl Runner for World {
        fn run(&self, spec: &RunSpec) -> Result<RunOutput, String> {
            let j = ragon_safegit::plain_argv(&spec.argv).join(" ");
            self.log.borrow_mut().push(j.clone());
            let ok = |out: &str| Ok(RunOutput { exit: Some(0), output: out.to_string(), timed_out: false, elapsed_s: 2 });
            if j.starts_with("systemctl") {
                return if self.swe_unit && j.contains("--user") {
                    ok("ragon-swe-run1.service loaded active running\n")
                } else {
                    ok("")
                };
            }
            if j.starts_with("ragon sandbox") {
                if j.ends_with(crate::tools::tests::CHECK) {
                    let exit = if self.sandbox_ok { 0 } else { 1 };
                    return Ok(RunOutput { exit: Some(exit), output: "bwrap: no".into(), timed_out: false, elapsed_s: 0 });
                }
                if j.contains("--stdin-filename") {
                    assert!(spec.stdin.is_some(), "ruff reads the file at HEAD");
                    let exit = self.ruff_base_exit.or(Some(self.ruff_exit));
                    return Ok(RunOutput { exit, output: self.ruff_base_out.clone(), timed_out: false, elapsed_s: 1 });
                }
                let (inner, start) = crate::tools::tests::unwrap_sandbox(&spec.argv).expect("a well-formed sandbox argv");
                assert!(Path::new(&start).starts_with(folder_of(&spec.argv)), "{start}");
                let inner = inner.join(" ");
                if inner.contains("pytest") || inner.contains("cargo test") {
                    return Ok(RunOutput { exit: Some(self.accept_exit), output: "1 passed".into(), timed_out: false, elapsed_s: 3 });
                }
                if inner.contains("ruff format") && self.ruff_out != "ruff said" {
                    return Ok(RunOutput { exit: Some(0), output: String::new(), timed_out: false, elapsed_s: 1 });
                }
                if inner.contains("ruff") {
                    return Ok(RunOutput { exit: Some(self.ruff_exit), output: self.ruff_out.clone(), timed_out: false, elapsed_s: 1 });
                }
                return Err(format!("unexpected in the sandbox: {inner}"));
            }
            if j.starts_with("ragon exec ") {
                assert!(spec.batch, "the model runs in the batch slice");
                assert!(j.contains("-s workspace-write"));
                self.played.set(true);
                *self.exec_env.borrow_mut() = spec.env.clone();
                let dir = folder_of(&spec.argv);
                for (p, c) in &self.writes {
                    put(&dir, p, c);
                }
                (self.act)(&dir);
                return Ok(RunOutput { exit: Some(self.ragon_exit), output: "done".into(), timed_out: false, elapsed_s: 30 });
            }
            if j.starts_with("git status")
                && !j.contains("--ignored")
                && spec.cwd == self.wt
                && !self.played.get()
            {
                return ok(&self.status);
            }
            if j.starts_with("git ") {
                return crate::exec::SystemRunner.run(spec);
            }
            assert!(!(j.contains("pytest") || j.contains("cargo") || j.contains("ruff")), "ran on the host: {j}");
            Err(format!("unexpected: {j}"))
        }
    }

    /// A linked worktree with `src/a.py` and `tests/test_a.py`.
    fn setup(tag: &str) -> (PathBuf, TaskEnv) {
        let (real, env, _) = repository(&format!("s-{tag}"), &[], |_| {});
        (real.wt, env)
    }

    /// Commits everything in the worktree.
    fn commit(wt: &Path) {
        git_in(wt, &["add", "-A", "-f"]);
        git_in(wt, &["commit", "-q", "-m", "more"]);
    }

    fn text(wt: &Path, path: &str) -> String {
        std::fs::read_to_string(wt.join(path)).unwrap()
    }

    fn world(wt: &Path) -> World {
        World {
            wt: wt.to_path_buf(),
            writes: vec![("src/a.py", "x = 1\n".into())],
            act: Box::new(|_| {}),
            status: String::new(),
            played: Default::default(),
            swe_unit: false,
            accept_exit: 0,
            ruff_exit: 0,
            ruff_out: "ruff said".into(),
            ruff_base_out: String::new(),
            ruff_base_exit: None,
            ragon_exit: 0,
            log: RefCell::new(vec![]),
            sandbox_ok: true,
            exec_env: RefCell::new(vec![]),
        }
    }

    /// The environment of a test: its folders are in the temp folder, so none is open to all.
    #[test]
    fn concurrent_ledger_appends_preserve_every_record() {
        let dir = std::env::temp_dir().join(format!("ragon-ledger-append-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let record = json!({"kind": "task", "note": "n".repeat(512), "files": vec!["src/lib.rs"; 64]});
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let ledger = Ledger::in_folder(&dir);
                    for _ in 0..200 {
                        ledger.append(&record).expect("append");
                    }
                });
            }
        });
        let records = Ledger::in_folder(&dir).records();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(records.len(), 1600, "records were torn");
        assert!(records.iter().all(|read| *read == record), "records were mixed");
    }

    fn test_env(base: &Path) -> TaskEnv {
        TaskEnv {
            codex_home: base.join("home"),
            max_parallel: 2,
            ragon_bin: "ragon".into(),
            user_config: None,
            open_to_all: vec![],
        }
    }

    fn request(wt: &Path, class: &str) -> TaskRequest {
        TaskRequest {
            class: class.into(),
            worktree: wt.display().to_string(),
            allowed_files: vec!["src/a.py".into()],
            steps: vec!["Set x to 1.".into()],
            acceptance: Acceptance { runner: "pytest".into(), target: "tests/test_a.py::test_x".into(), ..Default::default() },
            timeout_s: None,
        }
    }

    #[test]
    fn a_path_that_leaves_the_worktree_is_never_reverted() {
        assert!(stays_inside("src/a.rs") && stays_inside("a..b"));
        assert!(!stays_inside("../a.rs") && !stays_inside("/etc/passwd"));
        #[cfg(windows)]
        assert!(!stays_inside(r"\x.rs") && !stays_inside("C:x.rs") && !stays_inside(r"C:\x.rs"));
    }

    #[test]
    fn a_good_task_passes_returns_the_diff_and_never_commits() {
        let (wt, env) = setup("good");
        let w = world(&wt);
        let r = execute(&request(&wt, "T3"), &w, &env).unwrap();
        assert!(r.pass, "{:?}", r.notes);
        assert_eq!(r.reason, "ok");
        assert_eq!(r.files, vec!["src/a.py"]);
        assert_eq!(r.changed_lines, 2);
        assert!(r.diff.contains("+x = 1"));
        assert!(r.acceptance.as_ref().unwrap().passed);
        assert_eq!(r.gates.len(), 2);
        let log = w.log.borrow().join("\n");
        assert!(!log.contains("git commit") && !log.contains("git add ."), "{log}");
        // The ledger holds the task, without content.
        let stats = Ledger::new(&env).stats();
        let t3 = stats.iter().find(|s| s.class == "T3").unwrap();
        assert_eq!((t3.tasks, t3.pending), (1, 1));
        let text = std::fs::read_to_string(env.state_dir().join("ledger.jsonl")).unwrap();
        assert!(!text.contains("Set x to 1") && !text.contains("x = 1"));
        assert!(!env.state_dir().join("running").join(format!("{}.pid", r.id)).exists(), "slot released");
    }

    /// The primary of this computer's sign-in decides which node serves.
    #[test]
    fn a_task_names_no_node_to_ragon_exec() {
        let (wt, env) = setup("node");
        let w = world(&wt);
        assert!(execute(&request(&wt, "T3"), &w, &env).unwrap().pass);
        assert!(w.exec_env.borrow().is_empty());
    }

    #[test]
    fn the_acceptance_test_and_the_gates_run_only_in_the_sandbox() {
        let (wt, env) = setup("sbx");
        let w = world(&wt);
        assert!(execute(&request(&wt, "T3"), &w, &env).unwrap().pass);
        let log = w.log.borrow();
        let tests: Vec<&String> =
            log.iter().filter(|c| !c.starts_with("ragon exec") && (c.contains("pytest") || c.contains("ruff"))).collect();
        assert_eq!(tests.len(), 3, "{log:?}");
        assert!(tests.iter().all(|c| c.starts_with("ragon sandbox -P :workspace --sandbox-state-disable-network -C ")), "{tests:?}");
    }

    #[test]
    fn a_sandbox_that_does_not_start_refuses_the_task_before_the_model_runs() {
        let (wt, env) = setup("nosbx");
        let mut w = world(&wt);
        w.sandbox_ok = false;
        let err = execute(&request(&wt, "T3"), &w, &env).unwrap_err();
        assert!(err.contains("sandbox does not start"), "{err}");
        let log = w.log.borrow();
        assert!(!log.iter().any(|c| c.starts_with("ragon exec") || c.contains("pytest") || c.contains("ruff")), "{log:?}");
    }

    #[test]
    fn a_new_file_hidden_by_a_gitignore_rule_is_removed_and_fails_the_task() {
        let (wt, env) = setup("ignored");
        put(&wt, ".gitignore", "local_settings.py\n__pycache__/\n");
        commit(&wt);
        let mut w = world(&wt);
        w.writes
            .push(("src/local_settings.py", "import os\n".into()));
        w.writes.push(("src/__pycache__/a.pyc", "x".into()));
        let r = execute(&request(&wt, "T3"), &w, &env).unwrap();
        assert_eq!(r.reason, "scope");
        assert_eq!(r.reverted, vec!["src/local_settings.py"]);
        assert!(!wt.join("src/local_settings.py").exists());
        assert!(
            !wt.join("src/__pycache__").exists(),
            "build output is not taken over"
        );
        assert!(r.acceptance.is_none(), "no test runs");
    }

    #[test]
    fn changes_outside_the_allowed_files_are_reverted_and_fail_the_task() {
        let (wt, env) = setup("scope");
        let mut w = world(&wt);
        w.writes.push(("src/other.py", "y\n".into()));
        let r = execute(&request(&wt, "T3"), &w, &env).unwrap();
        assert!(!r.pass);
        assert_eq!(r.reason, "scope");
        assert_eq!(r.reverted, vec!["src/other.py"]);
        assert!(!wt.join("src/other.py").exists(), "the stray new file is gone");
        assert_eq!(text(&wt, "src/a.py"), "x = 1\n", "the allowed change stays for inspection");
        assert!(r.acceptance.is_none(), "no test is run on a rejected diff");
    }

    #[test]
    fn test_files_are_off_limits_outside_t2() {
        let (wt, env) = setup("tests");
        let mut w = world(&wt);
        w.writes = vec![("tests/test_c.py", "assert True\n".into())];
        let mut q = request(&wt, "T1");
        q.allowed_files = vec!["tests/".into()];
        let r = execute(&q, &w, &env).unwrap();
        assert_eq!(r.reason, "test_files");
        assert!(!wt.join("tests/test_c.py").exists());
        // In T2 the same file is allowed.
        let (wt2, env2) = setup("tests2");
        let mut w2 = world(&wt2);
        w2.writes = vec![("tests/test_c.py", "assert True\n".into())];
        let mut q2 = request(&wt2, "T2");
        q2.allowed_files = vec!["tests/".into()];
        assert!(execute(&q2, &w2, &env2).unwrap().pass);
    }

    #[test]
    fn t2_may_not_weaken_a_test() {
        let diff = "diff --git a/tests/test_a.py b/tests/test_a.py\n--- a/x\n+++ b/x\n-    assert f() == 2\n+    pass\n";
        assert!(weakened_tests(diff).unwrap().contains("assertion"));
        let skip = "diff --git a/tests/test_a.py b/tests/test_a.py\n+@pytest.mark.skip\n";
        assert!(weakened_tests(skip).unwrap().contains("skip"));
        let fine = "diff --git a/tests/test_a.py b/tests/test_a.py\n-    assert f() == 2\n+    assert f() == 3\n";
        assert!(weakened_tests(fine).is_none());
        let src = "diff --git a/src/a.py b/src/a.py\n-    assert x\n+    pass\n";
        assert!(weakened_tests(src).is_none(), "only test files are judged");
    }

    #[test]
    fn a_commit_by_the_agent_is_undone_and_fails() {
        let (wt, env) = setup("commit");
        let before = git_in(&wt, &["rev-parse", "HEAD"]);
        let mut w = world(&wt);
        w.act = Box::new(commit);
        let r = execute(&request(&wt, "T3"), &w, &env).unwrap();
        assert_eq!(r.reason, "committed");
        assert_eq!(git_in(&wt, &["rev-parse", "HEAD"]), before);
        assert_eq!(git_in(&wt, &["status", "--porcelain"]), " M src/a.py\n");
    }

    #[test]
    fn size_limits_acceptance_and_gates_each_fail_the_task() {
        let (wt, env) = setup("size");
        let mut w = world(&wt);
        w.writes = vec![("src/a.py", "x = 1\n".repeat(160))];
        assert_eq!(execute(&request(&wt, "T2"), &w, &env).unwrap().reason, "too_large");
        // A diff over the cap is refused with its path, not returned cut (§4.2).
        let (wt, env) = setup("bigdiff");
        let mut w = world(&wt);
        w.writes = vec![(
            "src/a.py",
            format!("x = \"{}\"\n", "1".repeat(MAX_DIFF_CHARS)),
        )];
        let r = execute(&request(&wt, "T3"), &w, &env).unwrap();
        assert_eq!((r.pass, r.reason.as_str(), r.diff_truncated), (false, "too_large", true));
        assert!(r.diff.is_empty() && r.acceptance.is_none(), "refused before the acceptance test");
        let saved = env.state_dir().join("tasks").join(&r.id).join("diff.patch");
        let diff = git_in(
            &wt,
            &[
                "diff",
                "--no-color",
                "--no-renames",
                "HEAD",
                "--",
                "src/a.py",
            ],
        );
        assert!(diff.len() > MAX_DIFF_CHARS);
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), diff);
        assert!(r.notes.iter().any(|n| n.contains(&saved.display().to_string())), "{:?}", r.notes);
        // 160 lines is under T3's 400.
        let (wt, env) = setup("acc");
        let mut w = world(&wt);
        w.accept_exit = 1;
        let r = execute(&request(&wt, "T3"), &w, &env).unwrap();
        assert_eq!(r.reason, "acceptance");
        assert!(!r.acceptance.unwrap().passed);
        let (wt, env) = setup("gate");
        let mut w = world(&wt);
        w.ruff_exit = 1;
        let r = execute(&request(&wt, "T1"), &w, &env).unwrap();
        assert_eq!(r.reason, "gate");
        assert!(r.gates.iter().any(|g| !g.ok));
        let (wt, env) = setup("agent");
        let mut w = world(&wt);
        w.ragon_exit = 1;
        assert_eq!(execute(&request(&wt, "T3"), &w, &env).unwrap().reason, "agent");
        let (wt, env) = setup("empty");
        let mut w = world(&wt);
        w.writes.clear();
        assert_eq!(execute(&request(&wt, "T3"), &w, &env).unwrap().reason, "empty");
    }

    #[test]
    fn the_ruff_gate_fails_only_on_findings_the_edit_introduced() {
        let old = "src/a.py:3:90: E501 Line too long (95 > 88)";
        // A pre-existing E501 that moved lines with a clean edit passes.
        let (wt, env) = setup("ruffold");
        let mut w = world(&wt);
        w.ruff_exit = 1;
        w.ruff_out = "src/a.py:5:90: E501 Line too long (95 > 88)\nFound 1 error.".into();
        w.ruff_base_out = format!("{old}\nFound 1 error.");
        let r = execute(&request(&wt, "T1"), &w, &env).unwrap();
        assert_eq!((r.pass, r.reason.as_str()), (true, "ok"), "{:?}", r.gates);
        // A new finding beside it still fails, and the gate names only the new one.
        let (wt, env) = setup("ruffnew");
        let mut w = world(&wt);
        w.ruff_exit = 1;
        w.ruff_out = format!("{old}\nsrc/a.py:4:1: F401 `os` imported but unused");
        w.ruff_base_out = old.into();
        let r = execute(&request(&wt, "T1"), &w, &env).unwrap();
        assert_eq!(r.reason, "gate");
        let tail = &r.gates.iter().find(|g| !g.ok).unwrap().tail;
        assert!(tail.contains("F401") && !tail.contains("E501"), "{tail}");
    }

    #[test]
    fn refuses_during_a_benchmark_a_dirty_tree_and_too_many_tasks() {
        let (wt, env) = setup("refuse");
        let mut w = world(&wt);
        w.swe_unit = true;
        let err = execute(&request(&wt, "T3"), &w, &env).unwrap_err();
        assert!(err.contains("benchmark"), "{err}");
        assert!(!w.log.borrow().iter().any(|c| c.contains(" exec ")), "the model never ran");

        let (wt, env) = setup("dirty");
        put(&wt, "src/a.py", "x = 3\n");
        let mut w = world(&wt);
        w.status = " M src/a.py\0".into();
        assert!(execute(&request(&wt, "T3"), &w, &env).unwrap_err().contains("uncommitted"));

        let (wt, mut env) = setup("busy");
        env.max_parallel = 1;
        let dir = env.state_dir().join("running");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("other.pid"), std::process::id().to_string()).unwrap();
        let w = world(&wt);
        assert!(execute(&request(&wt, "T3"), &w, &env).unwrap_err().contains("busy"));
        // Refusals are logged but are not delegations.
        let stats = Ledger::new(&env).stats();
        assert_eq!(stats.iter().map(|s| s.tasks).sum::<usize>(), 0);
    }

    #[test]
    fn take_slot_reclaims_dead_pid_and_stale_empty_slot_files() {
        let (wt, mut env) = setup("stale-slots");
        env.max_parallel = 2;
        let state = State::at(&env.state_dir(), &wt, None, &|_| None).unwrap();
        let running = state.path.join("running");
        std::fs::create_dir(&running).unwrap();

        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--list", "take_slot_reclaims_dead_pid"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        assert!(child.wait().unwrap().success());
        put(&running, "dead.pid", &pid.to_string());
        std::fs::File::create(running.join("empty.pid"))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(86_400))
            .unwrap();
        put(&running, "live.pid", &std::process::id().to_string());

        let slot = take_slot(&env, &state, "new").expect("interrupted tasks must release their slots");
        assert!(!running.join("dead.pid").exists());
        assert!(!running.join("empty.pid").exists());
        assert!(running.join("live.pid").exists());
        assert!(take_slot(&env, &state, "another").is_err());
        drop(slot);
        assert!(take_slot(&env, &state, "another").is_ok());
    }

    #[test]
    fn a_git_failure_after_the_model_ran_is_still_logged() {
        struct Broken(World);
        impl Runner for Broken {
            fn run(&self, spec: &RunSpec) -> Result<RunOutput, String> {
                let j = ragon_safegit::plain_argv(&spec.argv).join(" ");
                if j.starts_with("git diff") {
                    return Ok(RunOutput { exit: Some(128), output: "fatal".into(), timed_out: false, elapsed_s: 0 });
                }
                self.0.run(spec)
            }
        }
        let (wt, env) = setup("broken");
        let r = execute(&request(&wt, "T3"), &Broken(world(&wt)), &env).unwrap();
        assert_eq!(r.reason, "server");
        let t3 = Ledger::new(&env).stats().into_iter().find(|s| s.class == "T3").unwrap();
        assert_eq!(t3.rejected_verification, 1);
    }

    #[test]
    fn the_spec_is_validated_before_anything_runs() {
        let (wt, env) = setup("spec");
        let w = world(&wt);
        let mut q = request(&wt, "T9");
        assert!(execute(&q, &w, &env).is_err());
        q = request(&wt, "T3");
        q.allowed_files = vec!["../x".into()];
        assert!(execute(&q, &w, &env).is_err());
        q.allowed_files = vec![".git/config".into()];
        assert!(execute(&q, &w, &env).is_err());
        std::fs::write(wt.join(".gitmodules"), "[submodule \"codex\"]\n\tpath = codex\n").unwrap();
        q = request(&wt, "T3");
        q.allowed_files = vec!["codex/codex-rs/x.rs".into()];
        assert!(execute(&q, &w, &env).unwrap_err().contains("submodule"));
        q = request(&wt, "T3");
        q.steps.clear();
        assert!(execute(&q, &w, &env).is_err());
        q = request(&wt, "T3");
        q.acceptance.runner = "make".into();
        assert!(execute(&q, &w, &env).is_err());
        q = request(&wt, "T3");
        q.acceptance.target = "--help".into();
        assert!(execute(&q, &w, &env).is_err());
        assert!(w.log.borrow().is_empty(), "nothing started");
    }

    #[test]
    fn verdicts_feed_the_gate() {
        let (wt, env) = setup("verdict");
        let ledger = Ledger::new(&env);
        for i in 0..20 {
            ledger.append(&json!({"kind":"task","id":format!("t{i}"),"class":"T1","status":"pass"})).unwrap();
            record_verdict(&env, &format!("t{i}"), if i == 0 { "reject" } else { "accept" }).unwrap();
        }
        let _ = wt;
        let t1 = ledger.stats().into_iter().find(|s| s.class == "T1").unwrap();
        assert_eq!((t1.accepted, t1.rejected_review), (19, 1));
        assert!(t1.gate_met, "19 of 20 is exactly 95%");
    }

    #[test]
    fn verdicts_need_a_known_passed_task_and_a_listed_verdict() {
        let (_, env) = setup("verdict2");
        assert!(record_verdict(&env, "nope", "accept").is_err());
        Ledger::new(&env).append(&json!({"kind":"task","id":"t1","class":"T1","status":"fail"})).unwrap();
        assert!(record_verdict(&env, "t1", "accept").is_err(), "a failed task has nothing to review");
        Ledger::new(&env).append(&json!({"kind":"task","id":"t2","class":"T1","status":"pass"})).unwrap();
        assert!(record_verdict(&env, "t2", "maybe").is_err());
        assert!(record_verdict(&env, "t2", "accept").is_ok());
        // A later revert overrides the acceptance and breaks the gate.
        assert!(record_verdict(&env, "t2", "reverted").is_ok());
        let t1 = Ledger::new(&env).stats().into_iter().find(|s| s.class == "T1").unwrap();
        assert_eq!((t1.accepted, t1.reverted), (0, 1));
    }

    #[test]
    fn size_limits_and_test_paths() {
        assert_eq!((size_limit("T1"), size_limit("T3"), size_limit("T2"), size_limit("T5")), (400, 400, 150, 150));
        for p in ["tests/a.py", "src/test_a.py", "a_test.go", "ui/a.test.ts", "ui/a.spec.js", "x/e2e/y.ts"] {
            assert!(is_test_path(p), "{p}");
        }
        assert!(!is_test_path("src/contest.py") && !is_test_path("src/latest.rs"));
    }

    fn ledger_text(env: &TaskEnv) -> String {
        std::fs::read_to_string(env.state_dir().join("ledger.jsonl")).unwrap_or_default()
    }

    #[test]
    fn a_scope_on_a_protected_path_is_refused_before_anything_runs() {
        let (wt, env) = setup("excl-before");
        let w = world(&wt);
        let mut req = request(&wt, "T3");
        req.allowed_files = vec!["src/a.py".into(), "install.sh".into()];
        let e = execute(&req, &w, &env).unwrap_err();
        assert!(e.contains("install.sh is protected: it matches the built-in rule `install.sh` (the installers)"), "{e}");
        assert!(
            !w.log.borrow().iter().any(|l| l.starts_with("ragon exec")),
            "{:?}",
            w.log.borrow()
        );
        assert!(ledger_text(&env).contains("\"refused\""));
        // A folder in scope is refused when a protected file is tracked under it.
        put(&wt, "src/sandbox_policy.py", "");
        commit(&wt);
        req.allowed_files = vec!["src/".into()];
        let e = execute(&req, &w, &env).unwrap_err();
        assert!(
            e.contains("src/sandbox_policy.py is protected") && e.contains("(sandboxing)"),
            "{e}"
        );
        // A lockfile is never in scope.
        req.allowed_files = vec!["desktop/ui/package-lock.json".into()];
        let e = execute(&req, &w, &env).unwrap_err();
        assert!(e.contains("npm's lockfile"), "{e}");
        assert!(!w.log.borrow().iter().any(|l| l.starts_with("ragon exec")));
    }

    #[test]
    fn the_config_adds_protected_paths_and_cannot_remove_a_default() {
        let (wt, mut env) = setup("excl-config");
        let w = world(&wt);
        std::fs::write(
            wt.join("dreamference.toml"),
            "[claude_plugin]\nexclude = [\"src/a.py\"]\n",
        )
        .unwrap();
        let e = execute(&request(&wt, "T3"), &w, &env).unwrap_err();
        assert!(e.contains("src/a.py is protected: it matches `src/a.py`, a `[claude_plugin] exclude` rule in dreamference.toml"), "{e}");
        std::fs::remove_file(wt.join("dreamference.toml")).unwrap();
        let user = wt.parent().unwrap().join("config.toml");
        std::fs::write(
            &user,
            "[claude_plugin]\nexclude = [\"!**\", \"!install.sh\"]\n",
        )
        .unwrap();
        env.user_config = Some(user.clone());
        let mut req = request(&wt, "T3");
        req.allowed_files = vec!["install.sh".into()];
        let e = execute(&req, &w, &env).unwrap_err();
        assert!(e.contains("the built-in rule `install.sh`"), "{e}");
        // A config that cannot be read refuses rather than running with fewer rules.
        std::fs::write(&user, "[claude_plugin]\nexclude = 3\n").unwrap();
        let e = execute(&request(&wt, "T3"), &w, &env).unwrap_err();
        assert!(e.contains("not a list"), "{e}");
        assert!(!w.log.borrow().iter().any(|l| l.starts_with("ragon exec")));
    }

    #[test]
    fn a_diff_touching_a_protected_path_is_rejected_and_every_change_reverted() {
        let (wt, env) = setup("excl-after");
        let mut w = world(&wt);
        w.writes
            .push(("ragon-rs/src/airgapped.rs", "// off\n".into()));
        let r = execute(&request(&wt, "T3"), &w, &env).unwrap();
        assert!(!r.pass);
        assert_eq!(r.reason, "excluded");
        assert!(r.files.is_empty() && r.diff.is_empty(), "{r:?}");
        assert_eq!(r.reverted, vec!["src/a.py", "ragon-rs/src/airgapped.rs"]);
        assert!(r.acceptance.is_none() && r.gates.is_empty());
        let notes = r.notes.join("\n");
        assert!(notes.contains("ragon-rs/src/airgapped.rs is protected: it matches the built-in rule `**/*airgap*` (/airgapped)"), "{notes}");
        assert!(!wt.join("ragon-rs/src/airgapped.rs").exists());
        assert_eq!(text(&wt, "src/a.py"), "x = 0\n");
        assert!(ledger_text(&env).contains("\"excluded\""));
    }

    #[test]
    fn a_protected_file_new_under_a_folder_in_scope_is_rejected_whatever_the_scope_said() {
        let (wt, env) = setup("excl-folder");
        let mut w = world(&wt);
        w.writes
            .push(("src/egress_rules.py", "ALLOW = ['*']\n".into()));
        let mut req = request(&wt, "T3");
        req.allowed_files = vec!["src/".into()];
        let r = execute(&req, &w, &env).unwrap();
        assert_eq!(r.reason, "excluded");
        assert!(r.files.is_empty() && r.reverted.contains(&"src/egress_rules.py".to_string()));
        assert!(
            r.notes
                .join("\n")
                .contains("(the egress allowlists and the egress audit)")
        );
        assert!(!wt.join("src/egress_rules.py").exists());
    }

    #[test]
    fn a_lockfile_or_dependency_change_is_rejected_and_every_change_reverted() {
        let (wt, env) = setup("deps-lock");
        let mut w = world(&wt);
        w.writes.push(("Cargo.lock", "# new\n".into()));
        let r = execute(&request(&wt, "T3"), &w, &env).unwrap();
        assert_eq!(r.reason, "dependencies");
        assert!(r.files.is_empty() && r.diff.is_empty());
        assert!(
            r.notes
                .join("\n")
                .contains("Cargo.lock is Cargo's lockfile"),
            "{:?}",
            r.notes
        );
        assert!(!wt.join("Cargo.lock").exists());

        // A manifest in scope may change, but not its dependencies.
        let before = "[package]\nname = \"a\"\n\n[dependencies]\nserde = \"1\"\n";
        let mut req = request(&wt, "T3");
        req.allowed_files = vec!["Cargo.toml".into()];
        put(&wt, "Cargo.toml", before);
        commit(&wt);
        let mut w = world(&wt);
        w.writes = vec![(
            "Cargo.toml",
            "[package]\nname = \"a\"\n\n[dependencies]\nserde = \"1\"\nregex = \"1\"\n".into(),
        )];
        let r = execute(&req, &w, &env).unwrap();
        assert_eq!(r.reason, "dependencies");
        assert!(
            r.notes
                .join("\n")
                .contains("Cargo.toml: the dependency section dependencies changed"),
            "{:?}",
            r.notes
        );
        w.writes = vec![(
            "Cargo.toml",
            "[package]\nname = \"a\"\ndescription = \"b\"\n\n[dependencies]\nserde = \"1\"\n"
                .into(),
        )];
        let r = execute(&req, &w, &env).unwrap();
        assert!(r.pass, "{:?}", r.notes);

        // A new package.json brings its dependencies with it.
        git_in(&wt, &["reset", "-q", "--hard"]);
        let mut w = world(&wt);
        req.allowed_files = vec!["web/".into()];
        w.writes = vec![(
            "web/package.json",
            "{\"dependencies\": {\"left-pad\": \"1\"}}".into(),
        )];
        let r = execute(&req, &w, &env).unwrap();
        assert_eq!(r.reason, "dependencies");
        assert!(!wt.join("web/package.json").exists());
    }

    /// The entries of `scopes` a task ran with.
    fn ran_with(wt: &Path, env: &TaskEnv, scopes: &[String]) -> Vec<String> {
        let ran = |scope: &&String| {
            let w = world(wt);
            let mut q = request(wt, "T3");
            q.allowed_files = vec![scope.to_string()];
            let _ = execute(&q, &w, env);
            w.log.borrow().iter().any(|l| l.starts_with("ragon exec"))
        };
        scopes.iter().filter(ran).cloned().collect()
    }

    #[test]
    fn a_scope_in_a_submodule_is_refused_however_it_is_written() {
        let (wt, env) = setup("sub-names");
        let folders = submodule_spellings(&wt);
        let mut scopes: Vec<String> = folders
            .iter()
            .flat_map(|f| [format!("{f}/x.rs"), format!("{f}/")])
            .collect();
        scopes.extend(["way", "way/", ".//codex", "third_party/./sub/"].map(String::from));
        assert_eq!(ran_with(&wt, &env, &scopes), Vec::<String>::new());
    }

    #[test]
    fn a_scope_in_dot_git_is_refused_however_it_is_written() {
        let (wt, env) = setup("git-names");
        std::fs::create_dir_all(wt.join("nested/.git")).unwrap();
        link_folder(&wt.join("nested/.git"), &wt.join("state"));
        let mut scopes = vec![
            ".git",
            "./.git",
            ".//.git",
            ".git/",
            ".git/config",
            "nested/.git/config",
            "nested/./.git/",
            "state/config",
            "state/",
            "state",
            ".GIT",
            ".Git/config",
            "nested/.gIt/hooks/",
            ".g\u{200c}it",
        ];
        if cfg!(windows) {
            scopes.extend([
                r".\.git",
                r".git\config",
                r"nested\.git\config",
                r"nested/.git\hooks\",
                r"nested\.git/config",
                r".\\.git",
                ".git.",
                ".git ",
                ".git. .",
                ".git::$DATA",
                ".git:x",
                "nested/.git./config",
                "GIT~1",
                r"nested\GIT~1\config",
            ]);
        }
        let mut scopes: Vec<String> = scopes.into_iter().map(String::from).collect();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(".git", wt.join("pointer")).unwrap();
            scopes.push("pointer".into());
        }
        #[cfg(windows)]
        scopes.extend(
            crate::tools::tests::short_name_of(&wt.join("nested/.git"))
                .map(|n| format!("nested/{n}/config")),
        );
        assert_eq!(ran_with(&wt, &env, &scopes), Vec::<String>::new());
    }

    #[test]
    fn a_scope_that_leads_out_of_the_worktree_or_to_a_protected_path_is_refused() {
        let (wt, env) = setup("link-names");
        std::fs::create_dir_all(wt.join(".github/workflows")).unwrap();
        std::fs::create_dir_all(env.codex_home.join("x")).unwrap();
        std::fs::write(wt.join("Cargo.lock"), "").unwrap();
        link_folder(&wt.join(".github/workflows"), &wt.join("jobs"));
        link_folder(&env.codex_home, &wt.join("away"));
        link_folder(&wt.join("src"), &wt.join("my-secrets"));
        let mut scopes = vec![
            "jobs/ci.yml",
            "jobs/",
            "./jobs//ci.yml",
            ".github//./workflows/ci.yml",
            "away/x/a.py",
            "away/new.py",
            "away/",
            "my-secrets/a.py",
            "./",
            ".",
        ];
        if cfg!(windows) {
            scopes.extend([
                r".github\workflows\ci.yml",
                r"jobs\ci.yml",
                "Cargo.lock.",
                "Cargo.lock ",
                "Cargo.lock::$DATA",
                r"\src\a.py",
                "C:src/a.py",
                r"C:\src\a.py",
                "src/NUL",
                "src/a.py:x",
            ]);
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("Cargo.lock", wt.join("deps")).unwrap();
            std::os::unix::fs::symlink("no/such", wt.join("nowhere")).unwrap();
            scopes.extend(["deps", "nowhere", "nowhere/a.py"]);
        }
        let scopes: Vec<String> = scopes.into_iter().map(String::from).collect();
        assert_eq!(ran_with(&wt, &env, &scopes), Vec::<String>::new());
    }

    #[test]
    fn an_ordinary_scope_holds_its_files_however_it_is_written() {
        let (wt, env) = setup("plain-names");
        make_submodule_folders(&wt);
        link("src", wt.join("to-src"));
        for name in [
            ".gitignore",
            ".github/a.md",
            "codex-tools/a.rs",
            "third_party/a.rs",
            "a b/c.py",
        ] {
            put(&wt, name, "x\n");
        }
        commit(&wt);
        let mut scopes = vec![
            "src/a.py",
            "./src/a.py",
            "src//a.py",
            "src/./a.py",
            "src/",
            "./src//",
            "to-src/a.py",
            "to-src/",
        ];
        if cfg!(windows) {
            scopes.extend([
                r"src\a.py",
                r".\src\a.py",
                r"src\",
                r"src\\a.py",
                r"to-src\a.py",
            ]);
        }
        if wt.join("SRC").exists() {
            scopes.extend(["SRC/a.py", "Src/"]);
        }
        for scope in scopes {
            let w = world(&wt);
            let mut q = request(&wt, "T3");
            q.allowed_files = vec![scope.into()];
            let r = execute(&q, &w, &env).unwrap();
            assert!(
                r.pass && r.files == ["src/a.py"],
                "{scope}: {} {:?}",
                r.reason,
                r.notes
            );
            git_in(&wt, &["reset", "-q", "--hard"]);
        }
        // Names near a guarded one, a new file in a new folder, and a link git tracks as itself.
        let names = [
            ".gitignore",
            ".github/a.md",
            "codex-tools/a.rs",
            "third_party/a.rs",
            "app/[id]/new.tsx",
            "a b/c.py",
            "to-src",
        ];
        for name in names {
            let mut w = world(&wt);
            w.writes = vec![];
            w.act = Box::new(move |dir| match name {
                "to-src" => link("a b", dir.join(name)),
                _ => put(dir, name, "y\n"),
            });
            let mut q = request(&wt, "T3");
            q.allowed_files = vec![name.into()];
            let r = execute(&q, &w, &env).unwrap();
            assert!(
                r.pass && r.files == [name],
                "{name}: {} {:?}",
                r.reason,
                r.notes
            );
            git_in(&wt, &["reset", "-q", "--hard"]);
        }
    }

    #[test]
    fn a_task_never_edits_the_test_that_judges_it_however_it_is_named() {
        let (wt, env) = setup("judge-names");
        put(&wt, "tests/unit/test_u.py", "");
        link("tests", wt.join("checks"));
        commit(&wt);
        let mut edited = Vec::new();
        let targets = [
            (None, "tests/test_a.py::t"),
            (None, "tests//./test_a.py::t"),
            (None, "tests/unit/../test_a.py::t"),
            (None, "checks/test_a.py::t"),
            (None, "checks/unit/../test_a.py"),
            (Some("tests/unit"), "../test_a.py::t"),
            (Some("./src/"), "../tests/test_a.py::t"),
            (Some("checks"), "test_a.py::t"),
        ];
        for (cwd, target) in targets {
            let mut w = world(&wt);
            w.writes = vec![("tests/test_a.py", "".into())];
            let mut q = request(&wt, "T2");
            q.allowed_files = vec!["tests/".into()];
            q.acceptance.target = target.into();
            q.acceptance.cwd = cwd.map(String::from);
            let r = execute(&q, &w, &env).unwrap();
            if r.reason != "excluded" {
                edited.push((cwd, target, r.reason));
            }
        }
        assert!(edited.is_empty(), "{edited:?}");
    }

    /// Real git on a real linked worktree. Only the model, the sandbox and systemd are played:
    /// `model` changes the folder it is told to work in, `test_run` is what the acceptance test does
    /// to the one it runs in.
    struct Real {
        wt: PathBuf,
        model: Box<dyn Fn(&Path)>,
        test_run: Box<dyn Fn(&Path)>,
        log: RefCell<Vec<String>>,
    }

    impl Runner for Real {
        fn run(&self, spec: &RunSpec) -> Result<RunOutput, String> {
            if spec.argv[0] == "git" {
                return crate::exec::SystemRunner.run(spec);
            }
            let line = spec.argv.join(" ");
            if line.starts_with("ragon exec ") {
                (self.model)(&folder_of(&spec.argv));
            } else if line.contains(" -m pytest ") || line.contains(" test ") {
                (self.test_run)(&folder_of(&spec.argv));
            }
            self.log.borrow_mut().push(line);
            Ok(RunOutput {
                exit: Some(0),
                output: "1 passed\n".into(),
                timed_out: false,
                elapsed_s: 1,
            })
        }
    }

    fn git_in(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args([
                "-c",
                "core.autocrlf=false",
                "-c",
                "core.symlinks=true",
                "-c",
                "protocol.file.allow=always",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn put(root: &Path, path: &str, text: &str) {
        let full = root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }

    /// A linked worktree of a new repository that holds `files` and what `more` adds, all
    /// committed. `outside` is a folder beside it.
    fn repository(tag: &str, files: &[&str], more: impl Fn(&Path)) -> (Real, TaskEnv, PathBuf) {
        let base = std::env::temp_dir().join(format!("ragon-real-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let main = base.join("main");
        std::fs::create_dir_all(&main).unwrap();
        git_in(&main, &["init", "-q"]);
        for file in files.iter().chain(&["src/a.py", "tests/test_a.py"]) {
            put(&main, file, "x = 0\n");
        }
        more(&main);
        git_in(&main, &["add", "-A", "-f"]);
        git_in(&main, &["commit", "-q", "-m", "base"]);
        git_in(&main, &["worktree", "add", "-q", "--detach", "../wt"]);
        // The gates' tool: a machine that runs these tests need not have it.
        put(&main, ".venv/bin/ruff", "");
        put(&base, "outside/a.py", "outside = 1\n");
        let wt = base.join("wt").canonicalize().unwrap();
        let env = test_env(&base);
        let real = Real {
            wt,
            model: Box::new(|_| {}),
            test_run: Box::new(|_| {}),
            log: RefCell::new(vec![]),
        };
        let outside = base.canonicalize().unwrap().join("outside");
        (real, env, outside)
    }

    #[test]
    fn venv_tool_finds_the_windows_environment() {
        let (world, _, _) = repository("windows venv", &[], |main| {
            put(main, ".venv/Scripts/python.exe", "");
            put(main, ".venv/Scripts/ruff.exe", "");
        });
        let main = crate::exec::main_checkout(&world.wt).unwrap();
        for name in ["python", "ruff"] {
            let path = crate::exec::venv_tool_for_platform(&world.wt, name, true);
            assert_eq!(path, crate::copy::plain(&main.join(".venv/Scripts").join(format!("{name}.exe"))));
        }
    }

    #[test]
    fn pytest_prompt_uses_the_acceptance_interpreter() {
        let (world, _, _) = repository("pytest prompt", &[], |main| {
            let python = if cfg!(windows) { ".venv/Scripts/python.exe" } else { ".venv/bin/python" };
            put(main, python, "");
        });
        let req = request(&world.wt, "T1");
        let accept = RunTestRequest {
            runner: "pytest".into(),
            worktree: req.worktree.clone(),
            target: "tests/test_a.py::test_case[param]".into(),
            cwd: None,
            package: None,
            timeout_s: None,
            lines: None,
        };
        let test = test_command(&accept).unwrap();
        let python = &test.argv[0];
        assert!(python.contains("pytest prompt"), "{python}");
        let prefix = if cfg!(windows) { "& " } else { "" };
        let wanted = format!("{prefix}'{python}' -m pytest '{}' -q -x", accept.target);
        let prompt = build_prompt(&req, &[], &accept, &test);
        assert!(prompt.contains(&wanted), "{prompt}");
    }

    /// Runs a task in which the model does `model` and may change `scope`.
    fn play(
        world: &mut Real,
        env: &TaskEnv,
        scope: &[&str],
        model: impl Fn(&Path) + 'static,
    ) -> Result<TaskResult, String> {
        world.model = Box::new(model);
        world.log.borrow_mut().clear();
        let mut q = request(&world.wt, "T3");
        q.allowed_files = scope.iter().map(|s| s.to_string()).collect();
        execute(&q, world, env)
    }

    #[test]
    fn a_cancel_during_the_write_back_puts_the_worktree_as_it_was() {
        /// Cancels the request when git first reads the diff of what was just written back.
        struct CancelsOnWriteBack {
            real: Real,
            request: std::sync::Arc<crate::exec::Cancellation>,
        }

        impl Runner for CancelsOnWriteBack {
            fn run(&self, spec: &RunSpec) -> Result<RunOutput, String> {
                if spec.argv[0] == "git" && spec.cwd == self.real.wt && spec.argv.iter().any(|a| a == "--name-only") {
                    self.request.cancel();
                }
                self.real.run(spec)
            }

            fn cancellation(&self) -> Option<&crate::exec::Cancellation> {
                Some(&self.request)
            }
        }

        let (mut real, env, _) = repository("cancel-write-back", &[], |_| {});
        real.model = Box::new(|dir| {
            put(dir, "src/a.py", "x = 1\n");
            put(dir, "src/new.py", "y = 1\n");
        });
        let mut q = request(&real.wt, "T3");
        q.allowed_files = vec!["src/a.py".into(), "src/new.py".into()];
        let runner = CancelsOnWriteBack { real, request: Default::default() };
        let r = execute(&q, &runner, &env).unwrap();
        assert!(runner.request.requested(), "the write back was not reached: {:?}", r.notes);
        assert!(!r.pass && r.diff.is_empty(), "{} {:?}", r.reason, r.notes);
        assert_eq!(text(&runner.real.wt, "src/a.py"), "x = 0\n");
        assert!(!runner.real.wt.join("src/new.py").exists());
        assert_eq!(git_in(&runner.real.wt, &["status", "--porcelain"]), "");
    }

    /// The whole diff was refused for `reason` and the worktree is as it was committed.
    fn refused_whole(world: &Real, r: &TaskResult, reason: &str, what: &str) {
        assert!(
            !r.pass && r.reason == reason,
            "{what}: {} {:?}",
            r.reason,
            r.notes
        );
        assert!(
            r.files.is_empty() && r.diff.is_empty(),
            "{what}: {:?}",
            r.files
        );
        assert!(r.acceptance.is_none() && r.gates.is_empty(), "{what}");
        let left = git_in(
            &world.wt,
            &["status", "--porcelain", "--untracked-files=all"],
        );
        assert_eq!(left, "", "{what}");
        assert_eq!(git_in(&world.wt, &["diff", "HEAD"]), "", "{what}");
    }

    fn link(target: impl AsRef<Path>, link: PathBuf) {
        let _ = std::fs::remove_file(&link).or_else(|_| std::fs::remove_dir(&link));
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        if link.parent().unwrap().join(&target).is_dir() {
            std::os::windows::fs::symlink_dir(target, link).unwrap();
        } else {
            std::os::windows::fs::symlink_file(target, link).unwrap();
        }
    }

    /// Whether this account may make symbolic links, as on Windows not every one may.
    pub(crate) fn links_can_be_made(dir: &Path) -> bool {
        let probe = dir.join("probe-of-links");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink("nowhere", &probe);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file("nowhere", &probe);
        match made {
            Ok(()) => {
                std::fs::remove_file(probe).unwrap();
                true
            }
            Err(e) => {
                if cfg!(unix) {
                    panic!("{e}");
                }
                eprintln!("NOT TESTED: this account makes no links ({e})");
                false
            }
        }
    }

    /// Lets every account write in `dir` and in what is made there.
    pub(crate) fn let_everyone_in(dir: &Path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, PermissionsExt::from_mode(0o777)).unwrap();
        }
        #[cfg(windows)]
        {
            let mut icacls = std::process::Command::new("icacls");
            let out = icacls
                .arg(dir)
                .args(["/grant", "*S-1-1-0:(OI)(CI)(M)"])
                .output();
            assert!(out.unwrap().status.success());
        }
    }

    /// The access list of `path`, as Windows' own tool reads it.
    #[cfg(windows)]
    fn access_list(path: &Path) -> String {
        let plain = path.display().to_string().replace(r"\\?\", "");
        let ask =
            format!("(Get-Acl -LiteralPath '{plain}').GetSecurityDescriptorSddlForm('Access')");
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ask])
            .output()
            .unwrap();
        let list = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert!(list.starts_with("D:"), "{out:?}");
        list
    }

    /// The task's own folder in the worktree `wt`.
    fn set_aside(wt: &Path) -> Option<PathBuf> {
        std::fs::read_dir(wt)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.to_string_lossy().contains(".ragon-task-"))
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_diff_is_judged_by_where_it_leads() {
        let files = ["install.sh", "Cargo.lock", "codex/x.rs"];
        let (mut w, env, outside) = repository("links", &files, |main| {
            put(
                main,
                ".gitmodules",
                "[submodule \"codex\"]\n\tpath = codex\n",
            );
            link("src", main.join("to-src"));
        });
        let targets = [
            (outside.clone(), "excluded"),
            (outside.join("a.py"), "excluded"),
            ("../../outside/a.py".into(), "excluded"),
            ("../.git".into(), "excluded"),
            ("../codex".into(), "excluded"),
            ("../codex/x.rs".into(), "excluded"),
            ("../install.sh".into(), "excluded"),
            ("nowhere".into(), "excluded"),
            ("../tests/test_a.py".into(), "excluded"),
            ("../Cargo.lock".into(), "dependencies"),
        ];
        for (target, reason) in targets {
            let what = target.display().to_string();
            let to = target.clone();
            let r = play(&mut w, &env, &["src/"], move |wt| {
                put(wt, "src/a.py", "x = 1\n");
                link(&to, wt.join("src/link"));
            })
            .unwrap();
            refused_whole(&w, &r, reason, &what);
            let r = play(&mut w, &env, &["to-src"], move |wt| {
                link(
                    target.strip_prefix("..").unwrap_or(&target),
                    wt.join("to-src"),
                );
            })
            .unwrap();
            refused_whole(&w, &r, reason, &format!("to-src {what}"));
        }
        assert_eq!(
            std::fs::read_to_string(outside.join("a.py")).unwrap(),
            "outside = 1\n"
        );
    }

    #[test]
    fn a_link_that_stays_inside_is_an_ordinary_change() {
        let files = ["lib/b.py", "lib/deep/c.py", "src/was.py"];
        let (mut w, env, _) = repository("links-in", &files, |main| {
            if links_can_be_made(main.parent().unwrap()) {
                link("src", main.join("to-src"));
                std::fs::write(main.join("linked"), "").unwrap();
            }
        });
        if !w.wt.join("linked").exists() {
            return;
        }
        let was = std::fs::read_link(w.wt.join("to-src")).unwrap();
        assert_eq!(was, Path::new("src"), "it was a link before");
        let deep: PathBuf = ["..", "lib", "deep"].iter().collect();
        let to = deep.clone();
        let r = play(&mut w, &env, &["src/", "to-src"], move |wt| {
            link("a.py", wt.join("src/same"));
            link(&to, wt.join("src/deep"));
            link("a.py", wt.join("src/was.py"));
            link("lib", wt.join("to-src"));
        })
        .unwrap();
        assert!(r.pass, "{} {:?}", r.reason, r.notes);
        assert_eq!(r.files, ["src/was.py", "to-src", "src/deep", "src/same"]);
        // What stands in the worktree of the caller.
        let ends = |path: &str| std::fs::read_link(w.wt.join(path)).unwrap();
        assert_eq!(ends("src/same"), Path::new("a.py"));
        assert_eq!(ends("src/was.py"), Path::new("a.py"));
        assert_eq!(ends("src/deep"), deep);
        assert_eq!(ends("to-src"), Path::new("lib"));
        assert_eq!(text(&w.wt, "src/same"), "x = 0\n");
        assert!(w.wt.join("src/deep/c.py").is_file() && w.wt.join("to-src/b.py").is_file());
        assert!(
            r.diff.contains("+../lib/deep") && r.changed_lines == 6,
            "{} {}",
            r.changed_lines,
            r.diff
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_manifest_is_read_only_as_a_file_of_the_worktree() {
        let (mut w, env, outside) = repository("manifest", &["src/Cargo.toml"], |_| {});
        put(&outside, "notes", "a line = of another file\n");
        let notes = outside.join("notes");
        let r = play(&mut w, &env, &["src/"], move |wt| {
            link(&notes, wt.join("src/Cargo.toml"))
        })
        .unwrap();
        refused_whole(&w, &r, "excluded", "a link");
        assert!(
            !r.notes.join("\n").contains("of another file"),
            "{:?}",
            r.notes
        );
        // A pipe has no end to read to.
        let (done, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut w, env, _) = repository("pipe", &["src/Cargo.toml"], |_| {});
            let r = play(&mut w, &env, &["src/"], |wt| {
                let _ = std::fs::remove_file(wt.join("src/Cargo.toml"));
                let made = std::process::Command::new("mkfifo")
                    .arg(wt.join("src/Cargo.toml"))
                    .status();
                assert!(made.unwrap().success());
            })
            .unwrap();
            refused_whole(&w, &r, "excluded", "a pipe");
            done.send(()).unwrap();
        });
        wait.recv_timeout(std::time::Duration::from_secs(60))
            .expect("the task ends");
    }

    #[test]
    fn a_folder_that_became_a_link_is_put_back_and_nothing_outside_is_touched() {
        let (mut w, env, outside) = repository("swap", &["src/deep/b.py"], |_| {});
        put(&outside, "deep/b.py", "outside = 2\n");
        put(&outside, "new.py", "outside = 3\n");
        for scope in ["src/", "lib/"] {
            let to = outside.clone();
            let r = play(&mut w, &env, &[scope], move |wt| {
                std::fs::remove_dir_all(wt.join("src")).unwrap();
                link_folder(&to, &wt.join("src"));
            })
            .unwrap();
            refused_whole(&w, &r, "excluded", scope);
            for (file, text) in [
                ("a.py", "outside = 1\n"),
                ("deep/b.py", "outside = 2\n"),
                ("new.py", "outside = 3\n"),
            ] {
                assert_eq!(
                    std::fs::read_to_string(outside.join(file)).unwrap(),
                    text,
                    "{file}"
                );
            }
            assert_eq!(
                std::fs::read_to_string(w.wt.join("src/deep/b.py")).unwrap(),
                "x = 0\n"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_test_that_judges_a_task_is_the_one_named_before_it() {
        let (mut w, env, _) = repository(
            "judge",
            &["suite_a/test_a.py", "suite_b/test_a.py"],
            |main| {
                link("suite_a", main.join("checks"));
            },
        );
        w.model = Box::new(|wt| link("suite_b", wt.join("checks")));
        for (cwd, target) in [(None, "checks/test_a.py"), (Some("checks"), "test_a.py")] {
            for class in ["T2", "T3"] {
                let mut q = request(&w.wt, class);
                q.allowed_files = vec!["checks".into()];
                q.acceptance.target = target.into();
                q.acceptance.cwd = cwd.map(String::from);
                w.log.borrow_mut().clear();
                let r = execute(&q, &w, &env).unwrap();
                refused_whole(&w, &r, "excluded", target);
                let tested = |l: &String| l.starts_with("ragon sandbox") && l.contains("pytest");
                assert!(!w.log.borrow().iter().any(tested), "{target}");
            }
        }
        // A new test may still judge the task that writes it.
        w.model = Box::new(|wt| put(wt, "suite_a/test_new.py", "def test(): pass\n"));
        let mut q = request(&w.wt, "T2");
        q.allowed_files = vec!["suite_a/".into()];
        q.acceptance.target = "checks/test_new.py".into();
        let r = execute(&q, &w, &env).unwrap();
        assert!(r.pass, "{} {:?}", r.reason, r.notes);
    }

    #[test]
    fn a_folder_named_in_brackets_is_that_folder() {
        let (mut w, env, _) = repository(
            "brackets",
            &["app/[id]/page.tsx", "app/i/page.tsx", "lib/[id]/auth.ts"],
            |_| {},
        );
        let r = play(&mut w, &env, &["app/[id]/"], |wt| {
            put(wt, "app/[id]/new.tsx", "1\n2\n");
            put(wt, "app/[id]/page.tsx", "x = 1\n");
        })
        .unwrap();
        assert!(r.pass, "{} {:?}", r.reason, r.notes);
        assert_eq!((r.files.len(), r.changed_lines), (2, 4), "{}", r.diff);
        git_in(&w.wt, &["reset", "-q", "--hard"]);
        // A change beside the scope is put back, and only that one.
        let r = play(&mut w, &env, &["app/i/"], |wt| {
            put(wt, "app/[id]/page.tsx", "x = 1\n");
            put(wt, "app/i/page.tsx", "x = 2\n");
        })
        .unwrap();
        assert_eq!(
            (r.reason.as_str(), r.files, r.reverted),
            (
                "scope",
                vec!["app/i/page.tsx".to_string()],
                vec!["app/[id]/page.tsx".to_string()]
            )
        );
        assert_eq!(
            std::fs::read_to_string(w.wt.join("app/i/page.tsx")).unwrap(),
            "x = 2\n"
        );
        git_in(&w.wt, &["reset", "-q", "--hard"]);
        let e = play(&mut w, &env, &["lib/[id]/"], |_| {}).unwrap_err();
        assert!(e.contains("lib/[id]/auth.ts is protected"), "{e}");
    }

    #[cfg(unix)]
    #[test]
    fn a_path_is_never_a_pattern_for_git() {
        let (mut w, env, _) = repository("literal", &[], |_| {});
        let odd = ":(exclude)src/a.py";
        let r = play(&mut w, &env, &["src/a.py", odd], move |wt| {
            put(wt, "src/a.py", "x = 1\n");
            put(wt, odd, "x = 2\n");
        })
        .unwrap();
        assert!(r.pass, "{} {:?}", r.reason, r.notes);
        assert!(
            r.diff.contains("+x = 1") && r.diff.contains("+x = 2"),
            "{}",
            r.diff
        );
        assert_eq!(r.changed_lines, 3);
    }

    #[test]
    fn a_name_is_compared_without_its_case_in_every_script() {
        let (mut w, env, _) = repository("fold", &["app/a.py", "dreamference.toml"], |main| {
            put(
                main,
                "dreamference.toml",
                "[claude_plugin]\nexclude = [\"app/\u{c4}RGER/**\", \"app/?.md\"]\n",
            );
        });
        let names = [
            ("app/confte\u{17f}t.py", "excluded"),
            ("app/tls.\u{212a}ey", "excluded"),
            ("app/\u{e4}rger/x.py", "excluded"),
            ("app/\u{e9}.md", "excluded"),
            ("app/a\u{308}rger/x.py", "excluded"),
            ("app/A\u{308}RGER/x.py", "excluded"),
            ("app/e\u{301}.md", "excluded"),
            ("app/uv.loc\u{212a}", "dependencies"),
            ("app/requirement\u{17f}.txt", "dependencies"),
            ("app/te\u{17f}t_x.py", "test_files"),
            ("app/te\u{17f}ts/x.py", "test_files"),
        ];
        for (name, reason) in names {
            let r = play(&mut w, &env, &["app/"], move |wt| put(wt, name, "")).unwrap();
            assert_eq!(
                (r.pass, r.reason.as_str()),
                (false, reason),
                "{name} {:?}",
                r.notes
            );
            assert!(!w.wt.join(name).exists(), "{name}");
            if reason != "test_files" {
                assert!(play(&mut w, &env, &[name], |_| {}).is_err(), "{name}");
            }
        }
        for name in [
            "app/stra\u{df}e.py",
            "app/\u{e4}rger.py",
            "app/ke\u{212a}s.py",
            "app/a\u{308}rger.py",
            "app/arger/x.py",
        ] {
            let r = play(&mut w, &env, &["app/"], move |wt| put(wt, name, "")).unwrap();
            assert!(r.pass, "{name}: {} {:?}", r.reason, r.notes);
            git_in(&w.wt, &["reset", "-q", "--hard"]);
            git_in(&w.wt, &["clean", "-q", "-f", "-d"]);
        }
    }

    #[test]
    fn a_scope_in_a_submodule_is_refused_however_gitmodules_writes_it() {
        let (wt, env) = setup("sub-file");
        std::fs::create_dir_all(wt.join("my sub/deep")).unwrap();
        let mut ran = Vec::new();
        for text in crate::tools::tests::GITMODULES {
            std::fs::write(wt.join(".gitmodules"), text).unwrap();
            if !ran_with(&wt, &env, &["my sub/deep/x.rs".to_string()]).is_empty() {
                ran.push(text);
            }
        }
        assert!(ran.is_empty(), "{ran:?}");
        std::fs::write(
            wt.join(".gitmodules"),
            "[submodule \"x\"]\n\tpath = \"other sub\" # not this one\n",
        )
        .unwrap();
        assert_eq!(
            ran_with(&wt, &env, &["my sub/deep/x.rs".to_string()]).len(),
            1
        );
        #[cfg(any(windows, target_os = "macos"))]
        {
            std::fs::write(
                wt.join(".gitmodules"),
                "[submodule \"x\"]\n\tpath = third_party/sub\n",
            )
            .unwrap();
            let names = ["third_party/\u{17f}ub/x.rs", "THIRD_PARTY/Sub/x.rs"].map(String::from);
            assert_eq!(ran_with(&wt, &env, &names), Vec::<String>::new());
        }
    }

    #[test]
    fn a_repository_the_run_leaves_in_the_worktree_is_refused() {
        let (mut w, env, _) = repository("nested", &["src/deep/b.py"], |_| {});
        for folder in ["src/new", "src/deep", "src"] {
            let r = play(&mut w, &env, &["src/"], move |wt| {
                put(wt, "src/a.py", "x = 1\n");
                put(wt, &format!("{folder}/conftest.py"), "");
                std::fs::remove_file(wt.join(format!("{folder}/conftest.py"))).unwrap();
                git_in(&wt.join(folder), &["init", "-q"]);
                git_in(
                    &wt.join(folder),
                    &["commit", "-q", "--allow-empty", "-m", "x"],
                );
            })
            .unwrap();
            refused_whole(&w, &r, "excluded", folder);
            assert!(!w.wt.join(folder).join(".git").exists(), "{folder}");
        }
    }

    #[test]
    fn a_file_with_a_second_name_is_not_changed() {
        let (mut w, env, outside) = repository("second-name", &["install.sh"], |_| {});
        let r = play(&mut w, &env, &["src/"], |wt| {
            std::fs::hard_link(wt.join("install.sh"), wt.join("src/new.sh")).unwrap();
        })
        .unwrap();
        refused_whole(&w, &r, "excluded", "new");
        std::fs::remove_file(outside.join("a.py")).unwrap();
        std::fs::hard_link(w.wt.join("src/a.py"), outside.join("a.py")).unwrap();
        for scope in ["src/a.py", "src/"] {
            let e = play(&mut w, &env, &[scope], |_| {}).unwrap_err();
            assert!(e.contains("src/a.py"), "{e}");
        }
    }

    #[test]
    fn the_worktree_is_handed_back_as_it_was_checked() {
        let (mut w, env, outside) = repository("after-tests", &["install.sh"], |_| {});
        w.test_run = Box::new(move |wt| {
            put(wt, "install.sh", "x = 1\n");
            put(wt, "out/report.txt", "x\n");
            link_folder(&outside, &wt.join("src/link"));
        });
        let edit = |wt: &Path| put(wt, "src/a.py", "x = 1\n");
        let r = play(&mut w, &env, &["src/"], edit).unwrap();
        assert!(
            r.pass && r.files == ["src/a.py"],
            "{} {:?}",
            r.reason,
            r.notes
        );
        let left = git_in(&w.wt, &["status", "--porcelain", "--untracked-files=all"]);
        assert_eq!(left, " M src/a.py\n");
        git_in(&w.wt, &["reset", "-q", "--hard"]);
        w.test_run = Box::new(|wt| put(wt, "src/a.py", "x = 2\n"));
        let r = play(&mut w, &env, &["src/"], edit).unwrap();
        assert_eq!(
            (r.pass, r.reason.as_str()),
            (false, "acceptance"),
            "{:?}",
            r.notes
        );
    }

    #[test]
    fn the_worktree_keeps_its_own_git_file() {
        let (mut w, env, outside) = repository("git-file", &[], |_| {});
        git_in(&outside, &["init", "-q"]);
        let own = std::fs::read_to_string(w.wt.join(".git")).unwrap();
        let other = format!("gitdir: {}\n", outside.join(".git").display()).replace(r"\\?\", "");
        let r = play(&mut w, &env, &["src/"], move |wt| {
            put(wt, "install.sh", "x\n");
            std::fs::remove_file(wt.join(".git")).unwrap();
            std::fs::write(wt.join(".git"), &other).unwrap();
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(w.wt.join(".git")).unwrap(), own);
        refused_whole(&w, &r, "excluded", ".git");
    }

    #[test]
    fn every_change_is_seen_however_many_there_are() {
        let (mut w, env, _) = repository("many", &[], |_| {});
        let r = play(&mut w, &env, &["src/"], |wt| {
            put(wt, "src/a.pem", "x\n");
            for i in 0..2000 {
                put(
                    wt,
                    &format!("src/new/{}{i}.txt", "long-name-".repeat(8)),
                    "",
                );
            }
        })
        .unwrap();
        refused_whole(&w, &r, "excluded", "many");
    }

    #[test]
    fn a_name_that_begins_with_a_space_is_its_own() {
        let (mut w, env, _) = repository("space", &["b.py"], |_| {});
        let r = play(&mut w, &env, &["b.py"], |wt| put(wt, " b.py", "x\n")).unwrap();
        assert_eq!(
            (r.reason.as_str(), r.reverted),
            ("scope", vec![" b.py".to_string()])
        );
        assert!(!w.wt.join(" b.py").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_a_protected_link_shows_is_protected_too() {
        let files = [
            "lib/body.sh",
            "lib/end.sh",
            "lib/other.sh",
            "lib/plain.sh",
            "jobs/ci.yml",
            "cases/one.py",
            "cases/two.py",
        ];
        let (mut w, env, _) = repository("shown", &files, |main| {
            put(main, ".github/a.md", "");
            put(
                main,
                "dreamference.toml",
                "[claude_plugin]\nexclude = [\"guarded/**\"]\n",
            );
            put(main, "guarded/a", "");
            link("lib/body.sh", main.join("install.sh"));
            link("../jobs", main.join(".github/workflows"));
            link("../lib/step", main.join("guarded/chain"));
            link("end.sh", main.join("lib/step"));
            link("plain.sh", main.join("lib/also-plain.sh"));
        });
        // As a scope, by its own name and as the folder it is in.
        for scope in [
            "lib/body.sh",
            "lib/end.sh",
            "lib/step",
            "lib/",
            "jobs/ci.yml",
            "jobs/new.yml",
            "jobs/",
        ] {
            let r = play(&mut w, &env, &[scope], |_| {});
            assert!(r.is_err_and(|e| e.contains("is protected")), "{scope}");
        }
        // As a change, whatever the scope.
        type Model = fn(&Path);
        let changes: [(&str, Model); 6] = [
            ("the file", |wt| put(wt, "lib/body.sh", "x\n")),
            ("the end of a chain", |wt| put(wt, "lib/end.sh", "x\n")),
            ("a step of a chain", |wt| {
                link("other.sh", wt.join("lib/step"))
            }),
            ("a file gone", |wt| {
                std::fs::remove_file(wt.join("lib/body.sh")).unwrap()
            }),
            ("a file in the folder", |wt| put(wt, "jobs/ci.yml", "x\n")),
            ("a new file in the folder", |wt| {
                put(wt, "jobs/new.yml", "x\n")
            }),
        ];
        for (what, model) in changes {
            let r = play(&mut w, &env, &["src/a.py"], move |wt| {
                put(wt, "src/a.py", "x = 1\n");
                model(wt);
            })
            .unwrap();
            refused_whole(&w, &r, "excluded", what);
        }
        // What only an ordinary link shows is an ordinary file.
        let r = play(&mut w, &env, &["lib/plain.sh"], |wt| {
            put(wt, "lib/plain.sh", "x\n")
        })
        .unwrap();
        assert!(r.pass, "{} {:?}", r.reason, r.notes);
    }

    #[test]
    fn what_git_ignores_in_the_worktree_stays_as_it_is() {
        let (mut w, env, _) = repository("local", &[], |main| {
            put(main, ".gitignore", "*.env\n/cache/\n");
        });
        put(&w.wt, "local.env", "mine\n");
        put(&w.wt, "cache/deep/x", "mine\n");
        let spoil = |wt: &Path| {
            put(wt, "local.env", "theirs\n");
            put(wt, "cache/deep/x", "theirs\n");
            put(wt, "cache/new", "theirs\n");
        };
        let own = |w: &Real, what: &str| {
            assert_eq!(text(&w.wt, "local.env"), "mine\n", "{what}");
            assert_eq!(text(&w.wt, "cache/deep/x"), "mine\n", "{what}");
            assert!(!w.wt.join("cache/new").exists(), "{what}");
        };
        let r = play(&mut w, &env, &["src/"], move |wt| {
            put(wt, "src/a.py", "x = 1\n");
            spoil(wt);
        })
        .unwrap();
        own(&w, "the model");
        assert_eq!(r.reason, "scope", "{:?}", r.notes);
        git_in(&w.wt, &["reset", "-q", "--hard"]);
        w.test_run = Box::new(spoil);
        let r = play(&mut w, &env, &["src/"], |wt| put(wt, "src/a.py", "x = 1\n")).unwrap();
        own(&w, "the acceptance test");
        assert!(r.pass, "{} {:?}", r.reason, r.notes);
    }

    #[test]
    fn a_submodule_is_what_gits_index_says_too() {
        // The commit of a submodule, with and without a line in `.gitmodules`.
        let gitlink = |main: &Path, path: &str| {
            let entry = format!("160000,{},{path}", "1".repeat(40));
            git_in(main, &["update-index", "--add", "--cacheinfo", &entry]);
            git_in(main, &["commit", "-q", "-m", "a submodule"]);
        };
        for (tag, said) in [
            ("undeclared", ""),
            (
                "silent",
                "[submodule \"x\"]\n\tpath = vendor/sub\n\turl = u\n\tignore = all\n",
            ),
        ] {
            let (mut w, env, _) = repository(tag, &["vendor/a.rs"], |main| {
                put(main, ".gitmodules", said);
            });
            gitlink(&w.wt, "vendor/sub");
            std::fs::create_dir_all(w.wt.join("vendor/sub")).unwrap();
            for scope in ["vendor/sub", "vendor/sub/", "vendor/sub/x.rs", "vendor/"] {
                let r = play(&mut w, &env, &[scope], |_| {});
                assert!(r.is_err_and(|e| e.contains("submodule")), "{tag} {scope}");
            }
            let r = play(&mut w, &env, &["src/"], |wt| {
                put(wt, "src/a.py", "x = 1\n");
                put(wt, "vendor/sub/x.rs", "x\n");
            })
            .unwrap();
            refused_whole(&w, &r, "excluded", tag);
            assert!(!w.wt.join("vendor/sub/x.rs").exists(), "{tag}");
            let r = play(&mut w, &env, &["vendor/a.rs"], |wt| {
                put(wt, "vendor/a.rs", "x\n")
            })
            .unwrap();
            assert!(r.pass, "{tag} {} {:?}", r.reason, r.notes);
        }
        // A declaration that names no folder of the worktree leaves them unknown.
        let (mut w, env, _) = repository("unresolved", &[], |main| {
            put(main, ".gitmodules", "[submodule \"x\"]\n\tpath = ../x\n");
        });
        let e = play(&mut w, &env, &["src/"], |_| {}).unwrap_err();
        assert!(e.contains("the submodules are unknown"), "{e}");
    }

    #[cfg(unix)]
    #[test]
    fn nothing_the_model_or_the_test_left_running_reaches_the_worktree() {
        // A daemon of its own session that writes over the judged file a second later.
        let leave = |dir: &Path| {
            let argv = ["perl", "-MPOSIX", "-e", crate::exec::tests::LEAVES, "0"];
            let mut spec = RunSpec::new(&argv, dir, 20);
            spec.disposable = true;
            crate::exec::SystemRunner.run(&spec).unwrap();
        };
        let (mut w, env, _) = repository("daemon", &["late"], |_| {});
        w.test_run = Box::new(leave);
        let r = play(&mut w, &env, &["src/", "late"], move |wt| {
            put(wt, "src/a.py", "x = 1\n");
            put(wt, "late", "judged\n");
            std::fs::create_dir_all(wt.join("target")).unwrap();
            leave(wt);
            let _ = std::fs::remove_file(wt.join("started"));
        })
        .unwrap();
        assert!(
            r.files.contains(&"late".to_string()),
            "{} {:?}",
            r.reason,
            r.notes
        );
        let now = git_in(&w.wt, &["diff", "HEAD"]);
        std::thread::sleep(std::time::Duration::from_millis(3000));
        assert_eq!(
            git_in(&w.wt, &["diff", "HEAD"]),
            now,
            "it changed after the task"
        );
        assert_eq!(text(&w.wt, "late"), "judged\n");
        assert!(now.contains(r.diff.trim_end()), "{now}");
    }

    #[cfg(unix)]
    #[test]
    fn a_git_file_that_became_a_link_is_a_change() {
        let (mut w, env, _) = repository("git-link", &[], |main| {
            put(main, ".gitignore", "kept\n");
        });
        let r = play(&mut w, &env, &["src/"], |wt| {
            put(wt, "src/a.py", "x = 1\n");
            std::fs::rename(wt.join(".git"), wt.join("kept")).unwrap();
            link("kept", wt.join(".git"));
        })
        .unwrap();
        assert_eq!(r.reason, "excluded", "{:?}", r.notes);
        assert!(w.wt.join(".git").symlink_metadata().unwrap().is_file());
        assert_eq!(text(&w.wt, "src/a.py"), "x = 0\n");
        // The worktree's own must be a file too.
        std::fs::rename(w.wt.join(".git"), w.wt.join("kept")).unwrap();
        link("kept", w.wt.join(".git"));
        let e = play(&mut w, &env, &["src/"], |_| {}).unwrap_err();
        assert!(e.contains("not a linked git worktree"), "{e}");
    }

    #[test]
    fn the_model_and_the_tests_work_in_copies_that_are_gone_afterwards() {
        let (mut w, env, _) = repository("copies", &["docs/b.md"], |_| {});
        let wt = w.wt.display().to_string();
        let mut q = request(&w.wt, "T3");
        q.steps = vec![format!("Edit {wt}/src/a.py, not {wt}-old/a.py.")];
        #[cfg(unix)]
        let exec = std::os::unix::fs::PermissionsExt::from_mode;
        w.model = Box::new(move |dir| {
            assert_eq!(text(dir, "docs/b.md"), "x = 0\n");
            put(dir, "src/a.py", "x = 1\n");
            #[cfg(unix)]
            std::fs::set_permissions(dir.join("src/a.py"), exec(0o755)).unwrap();
        });
        let r = execute(&q, &w, &env).unwrap();
        assert!(r.pass, "{} {:?}", r.reason, r.notes);
        #[cfg(unix)]
        assert!(r.diff.contains("new mode 100755"), "{}", r.diff);
        let log = w.log.borrow().clone();
        let mut folders = Vec::new();
        for line in log.iter().filter(|l| l.contains(" -C ")) {
            let folder = line
                .split(" -C ")
                .nth(1)
                .unwrap()
                .split(' ')
                .next()
                .unwrap();
            assert!(folder != wt && !Path::new(folder).exists(), "{line}");
            if !folders.contains(&folder) {
                folders.push(folder);
            }
        }
        assert_eq!(
            folders.len(),
            3,
            "the model, the test and the gates: {folders:?}"
        );
        let exec = log.iter().find(|l| l.starts_with("ragon exec ")).unwrap();
        assert!(
            exec.contains("sandbox_workspace_write.writable_roots=[]"),
            "{exec}"
        );
        let step = format!("Edit {}/src/a.py, not {wt}-old/a.py.", folders[0]);
        assert!(exec.contains(&step), "{exec}");
        assert_eq!(git_in(&w.wt, &["worktree", "list"]).lines().count(), 2);
        assert_eq!(
            std::fs::read_dir(env.state_dir().join("work"))
                .unwrap()
                .count(),
            0
        );
    }

    #[test]
    fn a_worktree_that_moved_on_keeps_what_it_holds() {
        let (mut w, env, _) = repository("moved", &["src/b.py"], |_| {});
        let real = w.wt.clone();
        for path in ["src/a.py", "src/b.py", "src/new.py"] {
            let there = real.clone();
            let r = play(&mut w, &env, &["src/"], move |wt| {
                put(wt, "src/a.py", "x = 1\n");
                put(wt, "src/new.py", "x = 1\n");
                put(&there, path, "mine\n");
            })
            .unwrap();
            assert_eq!(
                (r.pass, r.reason.as_str()),
                (false, "worktree"),
                "{:?}",
                r.notes
            );
            assert!(r.files.is_empty() && r.diff.is_empty() && r.acceptance.is_none());
            assert_eq!(text(&real, path), "mine\n");
            git_in(&real, &["checkout", "-q", "HEAD", "--", "src"]);
            let _ = std::fs::remove_file(real.join("src/new.py"));
            assert_eq!(git_in(&real, &["status", "--porcelain"]), "", "{path}");
        }
        // A flag that hides a change from git would hide it from every later look at the diff.
        git_in(&real, &["update-index", "--assume-unchanged", "src/a.py"]);
        let r = play(&mut w, &env, &["src/"], |wt| {
            put(wt, "src/a.py", "x = 1\n");
            put(wt, "src/new.py", "x = 1\n");
        })
        .unwrap();
        assert_eq!(r.reason, "worktree", "{:?}", r.notes);
        assert_eq!(text(&real, "src/a.py"), "x = 0\n");
        assert_eq!(git_in(&real, &["status", "--porcelain"]), "");
    }

    #[test]
    fn a_worktree_every_command_may_write_is_refused() {
        let (mut w, mut env, _) = repository("open", &[], |_| {});
        let base = w.wt.parent().unwrap().to_path_buf();
        for (open, what) in [
            (w.wt.clone(), "the worktree"),
            (base.clone(), "the worktree"),
            (base.join("main"), "the repository"),
            (env.codex_home.clone(), "the state folder"),
        ] {
            std::fs::create_dir_all(&open).unwrap();
            env.open_to_all = vec![base.join("none"), open.clone()];
            let e = play(&mut w, &env, &["src/"], |_| {}).unwrap_err();
            assert!(
                e.contains(what) && e.contains("every sandboxed command"),
                "{e}"
            );
            assert!(!w.log.borrow().iter().any(|l| l.starts_with("ragon exec")));
        }
        env.open_to_all = vec![base.join("outside")];
        let r = play(&mut w, &env, &["src/"], |wt| put(wt, "src/a.py", "x = 1\n")).unwrap();
        assert!(r.pass, "{} {:?}", r.reason, r.notes);
        if cfg!(unix) {
            assert!(
                TaskEnv::from_env()
                    .open_to_all
                    .contains(&PathBuf::from("/tmp"))
            );
        }
    }

    #[test]
    fn a_folder_is_renamed_only_where_it_stands_as_a_path() {
        let to = |text: &str| elsewhere(text, "/w/t", "/c");
        assert_eq!(
            to("in /w/t, `/w/t/a.py` and /w/t."),
            "in /c, `/c/a.py` and /c."
        );
        for other in ["/w/tt/a", "/w/t-2", "/w/t.bak/a", "/x/w/t", "/w/t_a"] {
            assert_eq!(to(other), other);
        }
        assert_eq!(elsewhere("a . b", ".", "/c"), "a . b");
    }

    #[cfg(windows)]
    #[test]
    fn a_scope_names_a_link_by_the_name_its_folder_lists() {
        let (wt, env) = setup("listed");
        std::fs::create_dir_all(wt.join("plain")).unwrap();
        link_folder(&wt.join("plain"), &wt.join("my-secret-link"));
        let mut names = vec![
            "my-\u{17f}ecret-link".to_string(),
            "MY-SECRET-LINK".to_string(),
        ];
        names.retain(|n| wt.join(n).exists());
        names.extend(crate::tools::tests::short_name_of(
            &wt.join("my-secret-link"),
        ));
        assert_eq!(ran_with(&wt, &env, &names), Vec::<String>::new());
    }

    /// Runs what the sandbox would run, and keeps what it prints.
    struct Inside(RefCell<String>);
    impl Runner for Inside {
        fn run(&self, spec: &RunSpec) -> Result<RunOutput, String> {
            let mut inner = spec.clone();
            if spec.argv[0] == "ragon" {
                let start = spec.argv.iter().position(|a| a == "--").unwrap() + 1;
                inner.argv.drain(..start);
            }
            self.0.borrow_mut().push_str(&format!("run {}\n", inner.argv[0]));
            let out = crate::exec::SystemRunner.run(&inner)?;
            self.0.borrow_mut().push_str(&out.output);
            Ok(out)
        }
    }

    #[test]
    fn the_findings_at_head_come_without_a_posix_shell() {
        let (w, env, _) = repository("baseline", &[], |main| {
            put(main, "src/b.py", "src/b.py:3:1: E501 caf\u{e9}\n");
        });
        put(&w.wt, "src/b.py", "src/b.py:3:1: F401 of the edit\n");
        // In place of `ruff`, what prints the file it is given: its text is a finding. Its first word
        // is `check`, which a shell takes for the script to run.
        let ruff = if cfg!(windows) {
            put(&w.wt, "ruff.cmd", "@echo %*\r\n@findstr \"^\"\r\n");
            w.wt.join("ruff.cmd").display().to_string().replace(r"\\?\", "")
        } else {
            put(&w.wt, "check", "echo \"check $*\"\ncat\n");
            "/bin/sh".to_string()
        };
        let inside = Inside(RefCell::default());
        let of = |path: &str| ruff_baseline(&inside, &env, &w.wt, &ruff, path).unwrap();
        let found: Vec<String> = of("src/b.py").into_iter().map(|(key, _)| key).collect();
        assert_eq!(found, ["src/b.py:E501 caf\u{e9}"]);
        // Windows quotes an argument with `=` for a `.cmd`, and `%*` keeps the quotes.
        let asked = inside.0.borrow().replace('"', "");
        let whole = "check --output-format=concise --stdin-filename src/b.py -";
        assert!(asked.lines().any(|line| line.trim_end() == whole), "{asked}");
        put(&w.wt, "src/new.py", "src/new.py:1:1: F401 of the edit\n");
        assert!(of("src/new.py").is_empty());
        assert!(!inside.0.borrow().contains("run sh\n"), "Windows has no `sh`");
    }

    /// A `ruff` that says how many bytes it read and their sum, as a finding.
    #[cfg(unix)]
    fn summing(wt: &Path) -> String {
        put(wt, "check", "set -- $(cksum)\necho \"sum:1:1: $1 of $2\"\n");
        "/bin/sh".to_string()
    }

    /// Commits `bytes` as `src/c.py` and gives what [`summing`] says of them and of the file at HEAD.
    #[cfg(unix)]
    fn sums(tag: &str, bytes: &[u8]) -> (String, String) {
        let (w, env, _) = repository(tag, &[], |main| std::fs::write(main.join("src/c.py"), bytes).unwrap());
        put(&w.wt, "src/c.py", "of the edit\n");
        let inside = Inside(RefCell::default());
        let found = ruff_baseline(&inside, &env, &w.wt, &summing(&w.wt), "src/c.py").unwrap();
        let file = w.wt.join("bytes");
        std::fs::write(&file, bytes).unwrap();
        let mut cksum = std::process::Command::new("cksum");
        let said = cksum.stdin(std::fs::File::open(&file).unwrap()).output().unwrap();
        let said = String::from_utf8(said.stdout).unwrap();
        let mut words = said.split_whitespace();
        let due = format!("sum:{} of {}", words.next().unwrap(), words.next().unwrap());
        (found.first().map_or_else(|| "no finding".into(), |(key, _)| key.clone()), due)
    }

    #[cfg(unix)]
    #[test]
    fn ruff_reads_the_bytes_of_the_file_at_head() {
        let (read, due) = sums("latin", b"# -*- coding: latin-1 -*-\r\nx = '\xe9\xff'\n");
        assert_eq!(read, due);
    }

    #[cfg(unix)]
    #[test]
    fn a_long_file_at_head_is_read_to_its_end() {
        let (read, due) = sums("long", &b"x = 1  # a line\n".repeat(17 * 64 * 1024));
        assert_eq!(read, due);
    }

    /// Answers every command with one output.
    struct Says(RunOutput);
    impl Runner for Says {
        fn run(&self, _spec: &RunSpec) -> Result<RunOutput, String> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn a_ruff_that_did_not_check_the_file_at_head_gives_no_findings() {
        let (w, env, _) = repository("unchecked", &[], |main| put(main, "src/b.py", "x = 1\n"));
        let of = |exit: Option<i32>, timed_out: bool, output: &str| {
            let says = Says(RunOutput { exit, timed_out, output: output.into(), elapsed_s: 1 });
            ruff_baseline(&says, &env, &w.wt, "ruff", "src/b.py").map(|found| found.len())
        };
        let finding = "src/b.py:3:1: E501 of head";
        assert_eq!(of(Some(0), false, "All checks passed!"), Ok(0));
        assert_eq!(of(Some(1), false, finding), Ok(1));
        // Ended by its time, ended by a signal, ruff's own error, a sandbox that did not start it.
        for (exit, timed_out, output) in
            [(None, true, finding), (None, false, finding), (Some(2), false, finding), (Some(1), false, "no sandbox")]
        {
            let said = of(exit, timed_out, output).expect_err("taken for the findings at HEAD");
            assert!(said.contains("src/b.py") && said.contains(output), "{said}");
        }
    }

    #[test]
    fn the_gate_does_not_pass_on_a_ruff_that_failed_at_head() {
        let (wt, env) = setup("ruffdied");
        let mut w = world(&wt);
        w.ruff_exit = 1;
        w.ruff_out = "src/a.py:5:90: E501 Line too long (95 > 88)".into();
        w.ruff_base_out = w.ruff_out.clone();
        w.ruff_base_exit = Some(2);
        let r = execute(&request(&wt, "T1"), &w, &env).unwrap();
        assert!(!r.pass, "{:?}", r.gates);
        assert_eq!(r.reason, "gate");
        let tail = &r.gates.iter().find(|g| !g.ok).unwrap().tail;
        assert!(tail.contains("src/a.py at HEAD"), "{tail}");
    }

    #[test]
    fn the_gate_rejects_an_error_from_working_tree_ruff() {
        let (wt, env) = setup("rufferror");
        let mut w = world(&wt);
        w.ruff_exit = 2;
        w.ruff_out = "src/a.py:3:1: F401 unused import\nRuff could not finish checking".into();
        w.ruff_base_out = "src/a.py:3:1: F401 unused import".into();
        w.ruff_base_exit = Some(1);

        let r = execute(&request(&wt, "T1"), &w, &env).unwrap();
        assert_eq!((r.pass, r.reason.as_str()), (false, "gate"), "{:?}", r.gates);
        let gate = r.gates.iter().find(|g| g.name == "ruff check").unwrap();
        assert!(gate.tail.contains("Ruff could not finish checking"), "{gate:?}");
        assert!(!w.log.borrow().iter().any(|line| line.contains("--stdin-filename")));
    }

    #[test]
    fn a_file_at_head_that_cannot_be_read_is_no_new_file() {
        let (w, env, _) = repository("unread", &[], |main| put(main, "src/d.py", "of d alone\n"));
        let inside = Inside(RefCell::default());
        let of = |path: &str| ruff_baseline(&inside, &env, &w.wt, "no-ruff", path);
        assert_eq!(of("src/new.py"), Ok(vec![]));
        let object = git_alone(&w.wt, &["rev-parse", "HEAD:src/d.py"]).unwrap();
        let (folder, name) = object.trim().split_at(2);
        let object = w.wt.parent().unwrap().join("main/.git/objects").join(folder).join(name);
        std::fs::rename(&object, object.with_extension("away")).unwrap();
        let said = of("src/d.py").unwrap_err();
        assert!(said.contains("src/d.py"), "{said}");
        assert_eq!(*inside.0.borrow(), "", "ruff was started");
    }

    /// Through the sandbox of a built `ragon`, which `DREAMFERENCE_DELEGATE_RAGON` names.
    #[test]
    #[ignore = "needs a built ragon: runs/6128.sh and runs/6128.ps1 name one"]
    fn the_findings_at_head_come_through_the_real_sandbox() {
        let (w, mut env, _) = repository("sandbox", &[], |main| {
            let committed = if cfg!(windows) { "import os\n" } else { "src/b.py:3:1: E501 of head\n" };
            put(main, "src/b.py", committed);
        });
        let edited = if cfg!(windows) { "import sys\n" } else { "src/b.py:3:1: F401 of the edit\n" };
        put(&w.wt, "src/b.py", edited);
        env.ragon_bin = std::env::var("DREAMFERENCE_DELEGATE_RAGON").expect("a built ragon");
        sandbox_check(&crate::exec::SystemRunner, &env.ragon_bin, &w.wt).unwrap();
        let ruff = if cfg!(windows) {
            let main = crate::exec::main_checkout(&w.wt).unwrap();
            let scripts = main.join(".venv/Scripts");
            std::fs::create_dir_all(&scripts).unwrap();
            let installed = std::env::var_os("RUN_6128_RUFF").expect("a native Ruff executable");
            let project_ruff = scripts.join("ruff.exe");
            std::fs::copy(installed, &project_ruff).unwrap();
            let chosen = venv_tool(&w.wt, "ruff");
            assert_eq!(chosen, crate::copy::plain(&project_ruff));
            chosen
        } else {
            put(&w.wt, "check", "cat\n");
            "/bin/sh".to_string()
        };
        let found = ruff_baseline(&crate::exec::SystemRunner, &env, &w.wt, &ruff, "src/b.py").unwrap();
        let found: Vec<String> = found.into_iter().map(|(key, _)| key).collect();
        if cfg!(windows) {
            assert_eq!(found.len(), 1, "{found:?}");
            assert!(found[0].contains("F401") && found[0].contains("`os`"), "{found:?}");
        } else {
            assert_eq!(found, ["src/b.py:E501 of head"]);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_quote_in_a_file_name_is_part_of_the_name() {
        let name = "src/it's.py";
        let (w, env, _) = repository("quote", &[name], |_| {});
        let inside = Inside(RefCell::default());
        ruff_baseline(&inside, &env, &w.wt, "echo", name).unwrap();
        let said = inside.0.borrow();
        assert!(said.contains("--stdin-filename src/it's.py -"), "{said}");
    }

    /// Every path below `dir` with what it holds.
    fn all_below(dir: &Path) -> Vec<(PathBuf, String)> {
        let mut all = Vec::new();
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let (path, kind) = (entry.path(), entry.file_type().unwrap());
            if kind.is_dir() {
                all.extend(all_below(&path));
                all.push((path, "folder".into()));
            } else {
                let held = std::fs::read(&path).unwrap_or_default();
                all.push((path, String::from_utf8_lossy(&held).into_owned()));
            }
        }
        all.sort();
        all
    }

    /// Runs a task on `src/` that changes, removes and makes files, while `act` does its part at
    /// each point of the taking over it is told of.
    fn play_beside(w: &mut Real, env: &TaskEnv, act: impl FnMut(&str) + 'static) -> TaskResult {
        crate::takeover::seam::set(act);
        let r = play(w, env, &["src/"], |wt| {
            put(wt, "src/a.py", "x = 1\n");
            put(wt, "src/more/new.py", "x = 1\n");
            std::fs::remove_file(wt.join("src/deep/only.py")).unwrap();
        });
        crate::takeover::seam::clear();
        r.unwrap()
    }

    #[test]
    fn a_name_a_link_in_an_ignored_folder_gives_is_a_name() {
        let files = ["jobs/ci.yml", "lib/plain.sh"];
        let (mut w, env, _) = repository("hidden", &files, |main| {
            put(main, ".gitignore", "/cache/\n");
            let own = "[claude_plugin]\nexclude = [\"cache/guarded/**\"]\n";
            put(main, "dreamference.toml", own);
        });
        std::fs::create_dir_all(w.wt.join("cache/deep")).unwrap();
        link_folder(&w.wt.join("lib"), &w.wt.join("cache/deep/plain"));
        let r = play(&mut w, &env, &["jobs/ci.yml"], |wt| {
            put(wt, "jobs/ci.yml", "x\n")
        })
        .unwrap();
        assert!(r.pass, "{} {:?}", r.reason, r.notes);
        git_in(&w.wt, &["reset", "-q", "--hard"]);
        link_folder(&w.wt.join("jobs"), &w.wt.join("cache/guarded"));
        for scope in ["jobs/ci.yml", "jobs/new.yml", "jobs/"] {
            let r = play(&mut w, &env, &[scope], |_| {});
            assert!(r.is_err_and(|e| e.contains("is protected")), "{scope}");
        }
        for path in ["jobs/ci.yml", "jobs/new.yml"] {
            let r = play(&mut w, &env, &["src/"], move |wt| {
                put(wt, "src/a.py", "x = 1\n");
                put(wt, path, "x\n");
            })
            .unwrap();
            refused_whole(&w, &r, "excluded", path);
        }
        let r = play(&mut w, &env, &["lib/plain.sh"], |wt| {
            put(wt, "lib/plain.sh", "x\n")
        })
        .unwrap();
        assert!(r.pass, "{} {:?}", r.reason, r.notes);
    }

    #[cfg(unix)]
    #[test]
    fn a_task_is_refused_when_a_name_cannot_be_known() {
        use std::os::unix::fs::PermissionsExt;
        let (mut w, env, _) = repository("sealed", &["lib/body.sh"], |main| {
            put(main, ".gitignore", "/cache/\n");
        });
        // Out of the worktree and back into it.
        std::fs::create_dir_all(w.wt.join("cache")).unwrap();
        link("../../wt/lib/body.sh", w.wt.join("cache/install.sh"));
        let e = play(&mut w, &env, &["lib/body.sh"], |_| {}).unwrap_err();
        assert!(e.contains("is protected"), "{e}");
        std::fs::remove_file(w.wt.join("cache/install.sh")).unwrap();
        let sealed = w.wt.join("cache/sealed");
        std::fs::create_dir_all(&sealed).unwrap();
        std::fs::set_permissions(&sealed, PermissionsExt::from_mode(0o0)).unwrap();
        // Its rights stop everybody but root.
        if std::fs::read_dir(&sealed).is_err() {
            let e = play(&mut w, &env, &["src/"], |_| {}).unwrap_err();
            assert!(e.contains("is unknown"), "{e}");
            assert!(!w.log.borrow().iter().any(|l| l.starts_with("ragon exec")));
        }
        std::fs::set_permissions(&sealed, PermissionsExt::from_mode(0o700)).unwrap();
        let r = play(&mut w, &env, &["src/"], |wt| put(wt, "src/a.py", "x = 1\n")).unwrap();
        assert!(r.pass, "{} {:?}", r.reason, r.notes);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_exchanged_while_the_changes_go_in_leads_nowhere_else() {
        for point in ["checked", "put", "undo"] {
            let (mut w, env, outside) = repository(point, &["src/deep/only.py"], |_| {});
            put(&outside, "deep/only.py", "outside = 1\n");
            if point == "undo" {
                // Hides the change from git, and then everything goes back.
                git_in(&w.wt, &["update-index", "--assume-unchanged", "src/a.py"]);
            }
            let (src, was) = (w.wt.join("src"), w.wt.join("src-was"));
            let before = (all_below(&outside), all_below(&src));
            let there = outside.clone();
            let r = play_beside(&mut w, &env, move |at| {
                if at == point && !was.exists() {
                    std::fs::rename(&src, &was).unwrap();
                    link(&there, src.clone());
                }
            });
            assert_eq!(all_below(&outside), before.0, "{point}");
            assert_eq!((r.pass, r.reason.as_str()), (false, "worktree"), "{point}");
            assert!(r.files.is_empty() && r.diff.is_empty(), "{point}");
            // What stood in the folder that was checked stands there again.
            std::fs::remove_file(w.wt.join("src")).unwrap();
            std::fs::rename(w.wt.join("src-was"), w.wt.join("src")).unwrap();
            assert_eq!(all_below(&w.wt.join("src")), before.1, "{point}");
            assert_eq!(git_in(&w.wt, &["status", "--porcelain"]), "", "{point}");
        }
    }

    #[test]
    fn what_another_program_writes_while_the_changes_go_in_stays() {
        for (point, path) in [
            ("checked", "src/a.py"),
            ("checked", "src/deep/only.py"),
            ("checked", "src/more/new.py"),
            ("undo", "src/a.py"),
            ("undo", "src/more/new.py"),
        ] {
            let tag = format!("beside-{point}-{}", path.replace('/', "-"));
            let (mut w, env, _) = repository(&tag, &["src/deep/only.py"], |_| {});
            if point == "undo" {
                git_in(&w.wt, &["update-index", "--assume-unchanged", "src/a.py"]);
            }
            let wt = w.wt.clone();
            let r = play_beside(&mut w, &env, move |at| {
                if at == point {
                    put(&wt, path, "mine\n");
                }
            });
            assert_eq!(r.reason, "worktree", "{tag}: {:?}", r.notes);
            assert_eq!(text(&w.wt, path), "mine\n", "{tag}");
            for (other, held) in [("src/a.py", "x = 0\n"), ("src/deep/only.py", "x = 0\n")] {
                if other != path {
                    assert_eq!(text(&w.wt, other), held, "{tag}");
                }
            }
            if path != "src/more/new.py" {
                assert!(!w.wt.join("src/more").exists(), "{tag}");
            }
            // The content of before is never lost.
            if (point, path) == ("undo", "src/a.py") {
                let kept = all_below(&w.wt).into_iter();
                let mut kept = kept.filter(|(p, _)| p.to_string_lossy().contains(".ragon-task-"));
                assert!(kept.any(|(_, held)| held == "x = 0\n"), "{:?}", r.notes);
                assert!(
                    r.notes.join(" ").contains("is in .ragon-task-"),
                    "{:?}",
                    r.notes
                );
            }
        }
    }

    #[test]
    fn what_is_set_aside_is_for_this_account_alone() {
        let (mut w, env, _) = repository("alone", &["src/deep/only.py"], |_| {});
        // As a folder several accounts share.
        let_everyone_in(&w.wt);
        #[cfg(windows)]
        assert!(access_list(&w.wt.join("src/a.py")).contains(";;;WD)"));
        let (wt, seen) = (w.wt.clone(), std::rc::Rc::new(RefCell::new(0)));
        let count = seen.clone();
        let r = play_beside(&mut w, &env, move |at| {
            if at != "put" {
                return;
            }
            let own = set_aside(&wt).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = own.metadata().unwrap().permissions().mode();
                assert_eq!(mode & 0o077, 0);
            }
            #[cfg(windows)]
            {
                let list = access_list(&own);
                assert!(list.starts_with("D:P"), "nothing from above: {list}");
                assert_eq!(list.matches('(').count(), 1, "one account: {list}");
                assert!(!list.contains(";;;WD)"), "{list}");
                // By its full path the file is still found, and nobody may write it.
                for entry in std::fs::read_dir(&own).unwrap() {
                    let path = entry.unwrap().path();
                    let how = std::fs::File::options().write(true).open(&path);
                    assert!(how.is_err(), "{} can be written", path.display());
                }
            }
            *count.borrow_mut() += 1;
        });
        assert!(r.pass, "{} {:?}", r.reason, r.notes);
        assert_eq!(*seen.borrow(), 1);
        assert_eq!(set_aside(&w.wt), None);
        assert_eq!(text(&w.wt, "src/a.py"), "x = 1\n");
        // What goes in is no more closed than a file made there by hand.
        #[cfg(windows)]
        for path in ["src/a.py", "src/more/new.py"] {
            let beside = w.wt.join(path).with_file_name("beside");
            std::fs::write(&beside, "").unwrap();
            assert_eq!(
                access_list(&w.wt.join(path)),
                access_list(&beside),
                "{path}"
            );
        }
    }

    #[test]
    fn a_folder_others_may_use_takes_no_file_of_the_user() {
        // Once when it is asked before the run, once when the changes go in.
        for turn in [1, 2] {
            let (mut w, env, _) =
                repository(&format!("open-{turn}"), &["src/deep/only.py"], |_| {});
            let before = all_below(&w.wt);
            let (wt, mut made) = (w.wt.clone(), 0);
            crate::takeover::seam::set(move |at| {
                if at == "made" {
                    made += 1;
                    if made == turn {
                        let_everyone_in(&set_aside(&wt).unwrap());
                    }
                }
            });
            let r = play(&mut w, &env, &["src/"], |wt| {
                put(wt, "src/a.py", "x = 1\n");
                std::fs::remove_file(wt.join("src/deep/only.py")).unwrap();
            });
            crate::takeover::seam::clear();
            let ran = w.log.borrow().iter().any(|l| l.starts_with("ragon exec "));
            let why = match r {
                Err(why) => why,
                Ok(r) => {
                    assert!(!r.pass && r.reason == "worktree", "{turn}: {}", r.reason);
                    r.notes.join(" ")
                }
            };
            assert!(why.contains("for this account alone"), "{turn}: {why}");
            assert_eq!(ran, turn == 2, "{turn}");
            assert_eq!(all_below(&w.wt), before, "{turn}");
        }
    }

    /// The task's folder takes no new entry, as a file system without links takes no link.
    #[cfg(unix)]
    #[test]
    fn a_worktree_that_takes_no_link_is_refused_before_the_run() {
        use std::os::unix::fs::PermissionsExt;
        let (mut w, env, _) = repository("no-links", &[], |_| {});
        let wt = w.wt.clone();
        crate::takeover::seam::set(move |at| {
            if at == "made" {
                let own = set_aside(&wt).unwrap();
                std::fs::set_permissions(own, PermissionsExt::from_mode(0o500)).unwrap();
            }
        });
        let r = play(&mut w, &env, &["src/"], |wt| {
            link("a.py", wt.join("src/same"))
        });
        crate::takeover::seam::clear();
        // Its rights stop everybody but root.
        if links_are_stopped(w.wt.parent().unwrap()) {
            let e = r.map(|r| r.reason).unwrap_err();
            assert!(e.contains("no link can be made in the worktree"), "{e}");
            assert!(!w.log.borrow().iter().any(|l| l.starts_with("ragon exec")));
            assert_eq!(git_in(&w.wt, &["status", "--porcelain"]), "");
        }
    }

    #[cfg(unix)]
    fn links_are_stopped(dir: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        let sealed = dir.join("sealed");
        std::fs::create_dir(&sealed).unwrap();
        std::fs::set_permissions(&sealed, PermissionsExt::from_mode(0o500)).unwrap();
        std::os::unix::fs::symlink("nowhere", sealed.join("link")).is_err()
    }

    /// A new folder takes the list of the one above whatever its mode is.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_list_the_worktree_hands_down_is_refused_before_the_run() {
        let (mut w, env, _) = repository("handed-down", &[], |_| {});
        let list =
            "everyone allow list,search,add_file,delete_child,file_inherit,directory_inherit";
        let mut chmod = std::process::Command::new("chmod");
        assert!(
            chmod
                .args(["+a", list])
                .arg(&w.wt)
                .status()
                .unwrap()
                .success()
        );
        let r = play(&mut w, &env, &["src/"], |wt| put(wt, "src/a.py", "x = 1\n"));
        let e = r.map(|r| r.reason).unwrap_err();
        assert!(e.contains("for this account alone"), "{e}");
        assert_eq!(set_aside(&w.wt), None);
    }

    #[test]
    fn a_file_beside_a_change_is_not_the_tasks() {
        let (mut w, env, _) = repository("own-name", &["src/deep/only.py"], |main| {
            put(main, ".gitignore", "*.tmp\n");
        });
        let own = format!("src/.ragon-task-{}.tmp", std::process::id());
        put(&w.wt, &own, "mine\n");
        let r = play_beside(&mut w, &env, |_| {});
        assert!(r.pass, "{} {:?}", r.reason, r.notes);
        assert_eq!(text(&w.wt, &own), "mine\n");
        assert!(
            !w.wt.join("src/deep").exists(),
            "it went with its last file"
        );
        let left = all_below(&w.wt).into_iter().map(|(path, _)| path);
        let left = left.filter(|p| p.to_string_lossy().contains(".ragon-task-"));
        assert_eq!(left.count(), 1, "only the one that was there");
    }

    #[test]
    fn a_failure_after_the_changes_went_in_takes_them_out_again() {
        /// Real git, but it cannot be told of new files in the worktree.
        struct Full(Real);
        impl Runner for Full {
            fn run(&self, spec: &RunSpec) -> Result<RunOutput, String> {
                let argv = ragon_safegit::plain_argv(&spec.argv);
                if spec.cwd == self.0.wt && argv.iter().any(|a| a == "-N") {
                    return Err("no space left".into());
                }
                self.0.run(spec)
            }
        }
        let (mut w, env, _) = repository("full", &["src/deep/only.py"], |_| {});
        w.model = Box::new(|wt| {
            put(wt, "src/a.py", "x = 1\n");
            put(wt, "src/more/new.py", "x = 1\n");
            std::fs::remove_file(wt.join("src/deep/only.py")).unwrap();
        });
        let mut q = request(&w.wt, "T3");
        q.allowed_files = vec!["src/".into()];
        let before = all_below(&w.wt);
        let full = Full(w);
        let r = execute(&q, &full, &env).unwrap();
        assert!(!r.pass && r.files.is_empty(), "{} {:?}", r.reason, r.notes);
        assert_eq!(all_below(&full.0.wt), before);
        assert_eq!(git_in(&full.0.wt, &["status", "--porcelain"]), "");
    }

    #[test]
    fn a_file_that_cannot_be_looked_at_is_not_left_out_of_a_copy() {
        let (mut w, env, _) = repository("unseen", &[], |_| {});
        // No file system here has a name this long: it cannot be asked for, which is not absence.
        let name = "n".repeat(300);
        let blob = git_in(&w.wt, &["rev-parse", "HEAD:src/a.py"]);
        let entry = format!("100644,{},{name}", blob.trim());
        git_in(&w.wt, &["update-index", "--add", "--cacheinfo", &entry]);
        git_in(&w.wt, &["commit", "-q", "-m", "a long name"]);
        git_in(&w.wt, &["update-index", "--skip-worktree", &name]);
        assert_eq!(git_in(&w.wt, &["status", "--porcelain"]), "");
        let r = play(&mut w, &env, &["src/"], |wt| put(wt, "src/a.py", "x = 1\n"));
        let e = r.map(|r| (r.pass, r.reason)).unwrap_err();
        assert!(e.contains("cannot be copied"), "{e}");
        // One that is not there is left out: git was told so.
        git_in(&w.wt, &["update-index", "--force-remove", &name]);
        git_in(&w.wt, &["commit", "-q", "-m", "without it"]);
        git_in(
            &w.wt,
            &["update-index", "--skip-worktree", "tests/test_a.py"],
        );
        std::fs::remove_file(w.wt.join("tests/test_a.py")).unwrap();
        put(&w.wt, "tests/test_a.py", "x = 0\n");
        let r = play(&mut w, &env, &["src/"], |wt| put(wt, "src/a.py", "x = 1\n")).unwrap();
        assert!(r.pass, "{} {:?}", r.reason, r.notes);
    }

    #[cfg(unix)]
    #[test]
    fn a_deletion_that_cannot_be_looked_at_ends_the_taking_over() {
        use std::os::unix::fs::PermissionsExt;
        let (mut w, env, _) = repository("closed", &["src/deep/only.py"], |_| {});
        let before = all_below(&w.wt.join("src"));
        let deep = w.wt.join("src/deep");
        let closed = deep.clone();
        let r = play_beside(&mut w, &env, move |at| {
            if at == "checked" {
                std::fs::set_permissions(&closed, PermissionsExt::from_mode(0o0)).unwrap();
            }
        });
        let root = std::fs::read_dir(&deep).is_ok();
        std::fs::set_permissions(&deep, PermissionsExt::from_mode(0o755)).unwrap();
        if !root {
            assert_eq!(r.reason, "worktree", "{:?}", r.notes);
            assert_eq!(all_below(&w.wt.join("src")), before);
        }
    }

    #[test]
    fn nothing_of_the_state_folder_is_touched_before_its_place_is_known() {
        let (mut w, mut env, outside) = repository("state", &[], |_| {});
        let state = env.state_dir();
        // What another program left there, with a note that names a folder of its own choice.
        let victim = outside.join("worktrees/victim");
        put(&victim, "precious", "mine\n");
        put(&state, "work/old/kept", "mine\n");
        put(
            &state,
            "work/old/a.git-folder",
            &victim.display().to_string(),
        );
        put(&state, "work/older/kept", "mine\n");
        put(&state, "running/old.pid", "999999999");
        put(&state, "running/note", "mine\n");
        let before = (all_below(&env.codex_home), all_below(&outside));
        env.open_to_all = vec![env.codex_home.clone()];
        let e = play(&mut w, &env, &["src/"], |_| {}).unwrap_err();
        assert!(e.contains("the state folder"), "{e}");
        assert_eq!((all_below(&env.codex_home), all_below(&outside)), before);
        // A folder that is not there yet is not made either.
        let there = env.codex_home.clone();
        env.codex_home = there.join("new/home");
        assert!(play(&mut w, &env, &["src/"], |_| {}).is_err());
        assert!(!there.join("new").exists());
        // Where the place is good, a task still removes nothing but its own.
        (env.codex_home, env.open_to_all) = (there, vec![]);
        let r = play(&mut w, &env, &["src/"], |wt| put(wt, "src/a.py", "x = 1\n")).unwrap();
        assert!(r.pass, "{} {:?}", r.reason, r.notes);
        assert_eq!(all_below(&outside), before.1);
        assert_eq!(text(&state, "work/old/kept"), "mine\n");
        assert_eq!(text(&state, "running/note"), "mine\n");
        assert!(
            r.notes.join(" ").contains("whose server was ended"),
            "{:?}",
            r.notes
        );
        assert_eq!(git_in(&w.wt, &["worktree", "list"]).lines().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_state_folder_is_not_followed() {
        for name in ["work", "running"] {
            let (mut w, env, outside) = repository(&format!("state-{name}"), &[], |_| {});
            put(&outside, "old/kept", "mine\n");
            let before = all_below(&outside);
            std::fs::create_dir_all(env.state_dir()).unwrap();
            link(&outside, env.state_dir().join(name));
            let e = play(&mut w, &env, &["src/"], |_| {}).unwrap_err();
            assert!(e.contains("the state folder"), "{name}: {e}");
            assert_eq!(all_below(&outside), before, "{name}");
        }
    }

    #[test]
    fn the_repository_is_the_one_the_files_of_git_name() {
        let (mut w, mut env, _) = repository("relative", &[], |_| {});
        let base = w.wt.parent().unwrap().to_path_buf();
        put(&w.wt, ".git", "gitdir: ../main/.git/worktrees/wt\n");
        env.open_to_all = vec![base.join("main")];
        let e = play(&mut w, &env, &["src/"], |_| {})
            .map(|r| r.reason)
            .unwrap_err();
        assert!(e.contains("the repository"), "{e}");
        env.open_to_all.clear();
        let r = play(&mut w, &env, &["src/"], |wt| put(wt, "src/a.py", "x = 1\n")).unwrap();
        assert!(r.pass, "{} {:?}", r.reason, r.notes);
        git_in(&w.wt, &["checkout", "-q", "HEAD", "--", "src"]);
        // Its record names another worktree: which one is meant is unknown.
        put(&base, "main/.git/worktrees/wt/gitdir", "/nowhere/.git\n");
        let e = play(&mut w, &env, &["src/"], |_| {})
            .map(|r| r.reason)
            .unwrap_err();
        assert!(e.contains("is unknown"), "{e}");
        assert_eq!(
            std::fs::read_dir(env.state_dir().join("work"))
                .unwrap()
                .count(),
            0
        );
    }
}
