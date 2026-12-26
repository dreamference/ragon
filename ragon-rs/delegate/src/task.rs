//! The `task` tool, classes T1 to T5: plan, execute, test
//! (`specs/DREAMFERENCE_RAGON_CLAUDE_PLUGIN.md` §4.2, §6.2, §6.3).
//!
//! The caller (a Claude agent) hands over a spec: a linked worktree, the files that may change,
//! the steps and ONE acceptance test. The server runs the local `ragon exec` in that worktree, then
//! checks the result itself, never trusting the agent: no commit, no file outside the allowed list
//! (reverted, and the task fails), no test file outside T2, the class's size limit, the acceptance
//! test, and ruff on touched Python. It returns facts (a bounded diff, the files, the acceptance
//! tail) and never commits. Every task is appended to a ledger, without content, and the
//! reviewer's verdict is appended later, so a class can be gated on its measured acceptance.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::exclude::{Rules, acceptance_file_change, dependency_change, is_manifest, lockfile};
use crate::exec::{
    RunSpec, Runner, StatusEntry, Submodules, delegate_ragon_bin, git, ignored_paths,
    is_build_artifact, linked_worktree, main_checkout, parse_numstat, sandbox_check, sandbox_env,
    sandboxed, status_entries, tail_of, venv_tool,
};
use crate::lookup::stays_inside;
use crate::tools::{RunTestRequest, RunTestResult, TestCommand, run_test, test_command};

use crate::paths::{Place, fold, no_plain_file, place, read_text};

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
    /// The node `ragon exec` uses, passed as `RAGON_NODE` (§5.1): a name or id, never an
    /// address. Unset, `ragon` finds the model server through the launcher's own tiers.
    pub node: Option<String>,
    pub ragon_bin: String,
    /// The user's `~/.config/dreamference/config.toml`, read for `[claude_plugin] exclude`.
    pub user_config: Option<PathBuf>,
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
        let node = std::env::var("DREAMFERENCE_DELEGATE_NODE").ok().filter(|v| !v.trim().is_empty());
        let ragon_bin = delegate_ragon_bin();
        let user_config = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| ragon_airgapped::home_dir().map(|h| h.join(".config")))
            .map(|c| c.join("dreamference").join("config.toml"));
        Self {
            codex_home,
            max_parallel,
            node,
            ragon_bin,
            user_config,
        }
    }

    fn state_dir(&self) -> PathBuf {
        self.codex_home.join("claude-plugin")
    }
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
    /// `too_large`, `acceptance`, `gate`, `empty`.
    pub reason: String,
    /// The allowed files that changed.
    pub files: Vec<String>,
    /// Out-of-scope changes the server reverted.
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
    let submodules = Submodules::of(&worktree)?;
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
        submodules,
    })
}

/// The prompt `ragon exec` receives: the spec and the rules the server will check anyway.
pub fn build_prompt(req: &TaskRequest, allowed: &[Place], accept: &RunTestRequest) -> String {
    let steps: Vec<String> = req.steps.iter().enumerate().map(|(i, s)| format!("{}. {}", i + 1, s.trim())).collect();
    let mut cmd = match accept.runner.as_str() {
        "pytest" => format!("python -m pytest {} -q -x", accept.target),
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
        Self { path: env.state_dir().join("ledger.jsonl") }
    }

    pub fn append(&self, record: &Value) -> Result<(), String> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("ledger: {e}"))?;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|e| format!("ledger: {e}"))?;
        writeln!(file, "{record}").map_err(|e| format!("ledger: {e}"))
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
                            .filter(|r| r["kind"] == "verdict" && r["id"] == t["id"])
                            .next_back()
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

fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists() || !cfg!(target_os = "linux")
}

fn take_slot(env: &TaskEnv, id: &str) -> Result<Slot, String> {
    let dir = env.state_dir().join("running");
    std::fs::create_dir_all(&dir).map_err(|e| format!("state folder: {e}"))?;
    let mut running = 0;
    for entry in std::fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
        let pid = std::fs::read_to_string(entry.path()).ok().and_then(|t| t.trim().parse::<u32>().ok());
        match pid {
            Some(p) if alive(p) => running += 1,
            _ => {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    if running >= env.max_parallel {
        return Err(format!("busy: {running} task(s) running, the limit is {}", env.max_parallel));
    }
    let path = dir.join(format!("{id}.pid"));
    std::fs::write(&path, std::process::id().to_string()).map_err(|e| e.to_string())?;
    Ok(Slot { path })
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

/// The first part of `path` that is a link, if any.
fn link_on_the_way(wt: &Path, path: &str) -> Option<PathBuf> {
    let mut full = wt.to_path_buf();
    path.split('/').find_map(|part| {
        full.push(part);
        is_link(&full).then(|| full.clone())
    })
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink())
}

/// Removes the link itself (a junction is removed as a folder).
fn unlink(link: &Path) -> Result<(), String> {
    std::fs::remove_file(link)
        .or_else(|_| std::fs::remove_dir(link))
        .map_err(|e| e.to_string())
}

/// Removes what stands at `path`. A link on the way goes itself: where it leads is not touched.
fn remove(wt: &Path, path: &str) -> Result<(), String> {
    let path = path.trim_end_matches('/');
    if let Some(link) = link_on_the_way(wt, path) {
        return unlink(&link);
    }
    let full = wt.join(path);
    match std::fs::symlink_metadata(&full) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(&full).map_err(|e| e.to_string()),
        Ok(_) => std::fs::remove_file(&full).map_err(|e| e.to_string()),
        Err(_) => Ok(()),
    }
}

/// Puts paths back as they are at HEAD. What is new goes first, so that none of it stands where a
/// tracked file returns.
fn revert(runner: &dyn Runner, wt: &Path, entries: &[StatusEntry]) -> Result<(), String> {
    if let Some(e) = entries.iter().find(|e| !stays_inside(&e.path)) {
        return Err(format!("unsafe path {}", e.path));
    }
    let (new, tracked): (Vec<_>, Vec<_>) = entries
        .iter()
        .partition(|e| matches!(e.code, '?' | 'A' | 'R'));
    let staged: Vec<_> = new.iter().copied().filter(|e| e.code != '?').collect();
    let _ = git_on(
        runner,
        wt,
        &["rm", "-f", "--cached", "--ignore-unmatch", "--"],
        &staged,
    );
    for e in new {
        remove(wt, &e.path)?;
    }
    for e in &tracked {
        if let Some(link) = link_on_the_way(wt, &e.path) {
            unlink(&link)?;
        }
    }
    git_on(runner, wt, &["checkout", "HEAD", "--"], &tracked)
}

/// Runs `git <args> <paths>`, a few paths at a time (a command line has an end).
fn git_on(
    runner: &dyn Runner,
    wt: &Path,
    args: &[&str],
    on: &[&StatusEntry],
) -> Result<(), String> {
    for some in on.chunks(50) {
        let mut all = args.to_vec();
        all.extend(some.iter().map(|e| e.path.as_str()));
        git(runner, wt, &all)?;
    }
    Ok(())
}

/// The folders git tracks files in, below the root, that are repositories of their own.
fn repositories(runner: &dyn Runner, wt: &Path) -> Result<Vec<String>, String> {
    let tracked = git(runner, wt, &["ls-files", "-z"])?;
    let mut folders: Vec<&str> = Vec::new();
    for path in tracked.split('\0') {
        let mut folder = path;
        while let Some((above, _)) = folder.rsplit_once('/') {
            folders.push(above);
            folder = above;
        }
    }
    folders.sort_unstable();
    folders.dedup();
    folders.retain(|folder| is_repository(wt, folder));
    Ok(folders.into_iter().map(String::from).collect())
}

fn is_repository(wt: &Path, folder: &str) -> bool {
    std::fs::symlink_metadata(wt.join(folder).join(".git")).is_ok()
}

/// What no task changes, fixed before the model runs. The scope is asked before the run and every
/// changed path after it, by the same function ([`Guard::refuses`]).
struct Guard {
    wt: PathBuf,
    rules: Rules,
    submodules: Submodules,
    /// The acceptance test: where it starts and the file that judges the task.
    test: TestCommand,
    /// The text of the worktree's `.git` file.
    git_file: String,
    /// See [`repositories`].
    repositories: Vec<String>,
}

type Refusal = (&'static str, String);

impl Guard {
    /// Why a change to `place` is refused, by any of its names, with the reason of the result.
    fn refuses(&self, place: &Place) -> Option<Refusal> {
        if let Some(sub) = self.submodules.holding(place) {
            return Some(("excluded", in_submodule(place, sub)));
        }
        for name in place.names() {
            if let Some(rule) = self.rules.matching(name) {
                return Some(("excluded", rule.explain(name)));
            }
        }
        for name in place.names() {
            if lockfile(name).is_some() {
                return dependency_change(name, None, None).map(|why| ("dependencies", why));
            }
            let mut folder = name.as_str();
            loop {
                if !folder.is_empty() && is_repository(&self.wt, folder) {
                    let why = format!("{name} is in {folder}, a git repository of its own");
                    return Some(("excluded", why));
                }
                match folder.rsplit_once('/') {
                    Some((above, _)) => folder = above,
                    None => break,
                }
            }
            if let Some(why) = no_plain_file(&self.wt, name) {
                return Some(("excluded", why));
            }
        }
        None
    }

    /// Why the declared scope is refused, if it is. A folder is checked by its names and by every
    /// file git tracks under it.
    fn scope(&self, runner: &dyn Runner, allowed: &[Place]) -> Result<(), String> {
        for entry in allowed {
            if let Some((_, why)) = self.refuses(entry) {
                return Err(format!("the scope is refused: {why}"));
            }
            if !entry.is_folder() {
                continue;
            }
            let tracked = git(runner, &self.wt, &["ls-files", "-z", "--", entry.path()])?;
            for path in tracked.split('\0').filter(|p| !p.is_empty()) {
                let protected = self.rules.matching(path).map(|rule| rule.explain(path));
                if let Some(why) = protected.or_else(|| no_plain_file(&self.wt, path)) {
                    return Err(format!("the scope {} is refused: {why}", entry.given()));
                }
            }
        }
        Ok(())
    }

    /// The first change no task makes, whatever its scope: one [`Guard::refuses`], one to the test
    /// that judges it, one to a dependency. Asked before anything the model left is read or run. A
    /// manifest's old content comes from HEAD and is compared section by section with the new one.
    fn changed(
        &self,
        runner: &dyn Runner,
        entries: &[StatusEntry],
        new_ignored: &[String],
        accept: &RunTestRequest,
    ) -> Option<Refusal> {
        let excluded = |why: String| Some(("excluded", why));
        if let Some(e) = entries.iter().find(|e| e.path.ends_with('/')) {
            return excluded(format!("{} is a git repository of its own", e.path));
        }
        let paths = entries
            .iter()
            .map(|e| e.path.as_str())
            .chain(new_ignored.iter().map(String::as_str));
        for path in paths.clone() {
            let place = match place(&self.wt, &format!("./{path}"), "changed path") {
                Ok(place) => place,
                Err(why) => return excluded(why),
            };
            if let Some(refusal) = self.refuses(&place) {
                return Some(refusal);
            }
            let judge = |name: &&String| *name != path && self.test.file.contains(name);
            if let Some(name) = place.names().iter().find(judge) {
                return excluded(format!(
                    "{path} leads to {name}, the file the acceptance command names"
                ));
            }
        }
        let codes: Vec<(String, char)> = entries.iter().map(|e| (e.path.clone(), e.code)).collect();
        if let Some(why) = acceptance_file_change(&codes, &self.test.file) {
            return excluded(why);
        }
        match test_command(accept) {
            Ok(test) if test.dir == self.test.dir && test.file == self.test.file => {}
            Ok(_) => return excluded("the acceptance command would run another test".into()),
            Err(why) => return excluded(why),
        }
        for path in paths.filter(|path| is_manifest(path)) {
            let code = entries
                .iter()
                .find(|e| e.path == path)
                .map_or('?', |e| e.code);
            let before = match code {
                '?' | 'A' | 'R' => None,
                _ => git(runner, &self.wt, &["show", &format!("HEAD:{path}")]).ok(),
            };
            let why = match read_text(&self.wt.join(path)) {
                Ok(after) => dependency_change(path, before.as_deref(), after.as_deref()),
                Err(e) => Some(format!("{path}: its dependencies cannot be checked ({e})")),
            };
            if let Some(why) = why {
                return Some(("dependencies", why));
            }
        }
        None
    }

    /// Puts back what tells git where it is: the worktree's `.git` file as it was, and no
    /// repository that was not there. The names of what it put back.
    fn restore_git(&self, runner: &dyn Runner) -> Result<Vec<String>, String> {
        let mut back = Vec::new();
        let file = self.wt.join(".git");
        if read_text(&file) != Ok(Some(self.git_file.clone())) {
            remove(&self.wt, ".git")?;
            std::fs::write(&file, &self.git_file).map_err(|e| format!(".git: {e}"))?;
            back.push(".git".to_string());
        }
        for folder in repositories(runner, &self.wt)? {
            if !self.repositories.contains(&folder) {
                let git = format!("{folder}/.git");
                remove(&self.wt, &git)?;
                back.push(git);
            }
        }
        Ok(back)
    }
}

fn in_submodule(place: &Place, sub: &str) -> String {
    format!(
        "{} is inside the submodule {sub}, which a task never changes or builds in",
        place.given()
    )
}

fn fail(mut r: TaskResult, reason: &str, note: &str) -> TaskResult {
    r.pass = false;
    r.reason = reason.to_string();
    r.notes.push(note.to_string());
    r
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
        submodules,
    } = validate(req)?;
    let ledger = Ledger::new(env);
    let started = std::time::Instant::now();
    let id = format!("t{}-{}", chrono::Utc::now().format("%y%m%d%H%M%S"), std::process::id());
    let repo_hash = fnv(&main_checkout(&wt).unwrap_or_else(|| wt.clone()).display().to_string());
    let refuse = |why: String| -> Result<TaskResult, String> {
        let _ = ledger.append(&json!({"kind": "task", "id": id, "ts": now(), "class": req.class,
            "repo": repo_hash, "status": "refused", "reason": why}));
        Err(why)
    };

    // The protected paths (§6.1), fixed before the model runs: a scope that touches one is
    // refused, and so is a lockfile.
    let rules = match Rules::load(&wt, env.user_config.as_deref()) {
        Ok(r) => r,
        Err(e) => return refuse(format!("the protected-path rules cannot be read: {e}")),
    };
    let git_file = match read_text(&wt.join(".git")) {
        Ok(text) => text.unwrap_or_default(),
        Err(e) => return refuse(format!(".git: {e}")),
    };
    let mut guard = Guard {
        wt: wt.clone(),
        rules,
        submodules,
        test,
        git_file,
        repositories: vec![],
    };
    if let Err(e) = guard.scope(runner, &allowed) {
        return refuse(e);
    }

    match benchmark_running(runner) {
        Ok(Some(unit)) => return refuse(format!("a benchmark run is active ({unit}); the model is not available for tasks now")),
        Ok(None) => {}
        Err(e) => return refuse(e),
    }
    let _slot = match take_slot(env, &id) {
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
    // The acceptance test and the gates run the model's code: only inside the sandbox. Checked
    // before the model spends its time.
    if let Err(e) = sandbox_check(runner, &env.ragon_bin, &wt) {
        return refuse(e);
    }
    // Ignored paths now, so a file the model hides behind a `.gitignore` rule is still seen.
    let ignored_before = match ignored_paths(runner, &wt) {
        Ok(v) => v,
        Err(e) => return refuse(e),
    };
    guard.repositories = match repositories(runner, &wt) {
        Ok(v) => v,
        Err(e) => return refuse(e),
    };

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
    let task_dir = env.state_dir().join("tasks").join(&id);
    let _ = std::fs::create_dir_all(&task_dir);
    let last_message = task_dir.join("last_message.txt");
    let prompt = build_prompt(req, &allowed, &accept);
    let wt_str = wt.display().to_string();
    let argv = vec![
        env.ragon_bin.clone(),
        "exec".into(),
        "-C".into(),
        wt_str,
        "-s".into(),
        "workspace-write".into(),
        "--skip-git-repo-check".into(),
        "-o".into(),
        last_message.display().to_string(),
        prompt,
    ];
    let agent_timeout = req.timeout_s.unwrap_or(DEFAULT_AGENT_TIMEOUT_S).clamp(60, MAX_AGENT_TIMEOUT_S);
    let spec = RunSpec {
        argv,
        cwd: wt.clone(),
        env: node_env(env),
        timeout_s: agent_timeout,
        batch: true,
    };
    let ran = runner.run(&spec);
    let note = std::fs::read_to_string(&last_message)
        .map(|t| tail_of(&t, 40, MAX_NOTE_CHARS).0)
        .unwrap_or_default();
    let agent = match &ran {
        Ok(o) => AgentRun { exit_code: o.exit, timed_out: o.timed_out, seconds: o.elapsed_s, note },
        Err(e) => AgentRun { exit_code: None, timed_out: false, seconds: 0, note: e.clone() },
    };
    let agent_ok = matches!(&ran, Ok(o) if o.exit == Some(0) && !o.timed_out);
    r.agent = Some(agent);

    // 2. The server looks at what changed, whatever the agent says. First git itself: it must
    // read this worktree.
    let git_back = tri!(guard.restore_git(runner));
    match git(runner, &wt, &["rev-parse", "HEAD"]) {
        Ok(h) if h.trim() != base => {
            let _ = git(runner, &wt, &["reset", "--mixed", &base]);
            r.notes.push("the agent moved HEAD (a commit); undone, the changes kept as working-tree changes".to_string());
            r.reason = "committed".to_string();
        }
        _ => {}
    }
    let entries = tri!(status_entries(runner, &wt));
    let new_ignored: Vec<String> = tri!(ignored_paths(runner, &wt))
        .into_iter()
        .filter(|p| !ignored_before.contains(p))
        // A link is no build output.
        .filter(|p| !is_build_artifact(p) || is_link(&wt.join(p)))
        .collect();
    // A protected path or a dependency change, whatever the scope said, rejects the whole diff:
    // every change goes, in scope or not (§6.1, §6.2 item 5).
    let hidden = |path: &String| StatusEntry {
        path: path.clone(),
        code: '?',
    };
    let refusal = match git_back.first() {
        Some(path) => Some((
            "excluded",
            format!("{path} was changed, and a task never does that"),
        )),
        None => guard.changed(runner, &entries, &new_ignored, &accept),
    };
    if let Some((reason, why)) = refusal {
        let mut all = entries;
        all.extend(new_ignored.iter().map(hidden));
        tri!(revert(runner, &wt, &all));
        r.reverted = git_back;
        r.reverted.extend(all.into_iter().map(|e| e.path));
        let note = format!("{why}; the whole diff is rejected and every change reverted");
        return Ok(log_and_return(
            &ledger,
            &repo_hash,
            env,
            finish(fail(r, reason, &note)),
        ));
    }
    let mut touched: Vec<String> = Vec::new();
    let mut violations: Vec<String> = Vec::new();
    let mut back: Vec<StatusEntry> = Vec::new();
    for e in &entries {
        let out_of_scope = !allowed.iter().any(|a| a.covers(&e.path));
        let test_file = req.class != "T2" && is_test_path(&e.path);
        if out_of_scope || test_file {
            back.push(e.clone());
            r.reverted.push(e.path.clone());
            if out_of_scope {
                violations.push("scope".to_string());
            } else {
                violations.push("test_files".to_string());
            }
        } else {
            touched.push(e.path.clone());
        }
    }
    // New ignored files (a `conftest.py` behind a `.gitignore` rule) are invisible to the status
    // above and to the diff; anything but build output is the model's and goes.
    for path in new_ignored {
        back.push(hidden(&path));
        r.notes.push(format!("{path} is new and ignored by a .gitignore rule, so not in the diff; removed"));
        r.reverted.push(path);
        violations.push("scope".to_string());
    }
    tri!(revert(runner, &wt, &back));
    r.files = touched.clone();

    // 3. The diff of what stays (new files made visible without staging their content).
    let new_files: Vec<&str> = entries
        .iter()
        .filter(|e| e.code == '?' && touched.contains(&e.path))
        .map(|e| e.path.as_str())
        .collect();
    if !new_files.is_empty() {
        let mut args = vec!["add", "-N", "--"];
        args.extend(new_files);
        tri!(git(runner, &wt, &args));
    }
    let mut diff_args = vec!["diff", "--no-color", "--no-renames", "HEAD", "--"];
    diff_args.extend(touched.iter().map(String::as_str));
    if !touched.is_empty() {
        let diff = tri!(git(runner, &wt, &diff_args));
        let mut nargs = vec!["diff", "--numstat", "--no-renames", "HEAD", "--"];
        nargs.extend(touched.iter().map(String::as_str));
        r.changed_lines =
            parse_numstat(&tri!(git(runner, &wt, &nargs))).iter().map(|n| n.added + n.deleted).sum();
        if diff.chars().count() > MAX_DIFF_CHARS {
            tri!(std::fs::write(task_dir.join("diff.patch"), &diff).map_err(|e| e.to_string()));
            r.diff_truncated = true;
        } else {
            r.diff = diff.clone();
        }
        if req.class == "T2"
            && let Some(why) = weakened_tests(&diff)
        {
            violations.push("weakened_tests".to_string());
            r.notes.push(format!("assertion rule: {why}"));
        }
    }

    // 4. Verdict of the checks, in the order that is cheapest to know.
    if !r.reverted.is_empty() {
        let n = r.reverted.len();
        r.notes.push(format!("{n} change(s) outside the allowed files or in test files were reverted"));
    }
    if r.reason == "committed" {
        return Ok(log_and_return(&ledger, &repo_hash, env, finish(fail(r, "committed", "a task never commits"))));
    }
    if !agent_ok {
        let why = r.agent.as_ref().map(|a| if a.timed_out { "ragon exec timed out".to_string() } else { format!("ragon exec failed ({:?})", a.exit_code) }).unwrap_or_default();
        return Ok(log_and_return(&ledger, &repo_hash, env, finish(fail(r, "agent", &why))));
    }
    if let Some(v) = violations.first() {
        let v = v.clone();
        return Ok(log_and_return(&ledger, &repo_hash, env, finish(fail(r, &v, "rejected by the policy rules (§6.2)"))));
    }
    if touched.is_empty() {
        return Ok(log_and_return(&ledger, &repo_hash, env, finish(fail(r, "empty", "the agent changed no allowed file"))));
    }
    let limit = size_limit(&req.class);
    if r.changed_lines > limit {
        let note = format!("{} changed lines, the limit for {} is {limit}", r.changed_lines, req.class);
        return Ok(log_and_return(&ledger, &repo_hash, env, finish(fail(r, "too_large", &note))));
    }
    if r.diff_truncated {
        let note = format!(
            "the diff is over {MAX_DIFF_CHARS} characters; it is not returned, the full diff is at {}",
            task_dir.join("diff.patch").display()
        );
        return Ok(log_and_return(&ledger, &repo_hash, env, finish(fail(r, "too_large", &note))));
    }

    // 5. The acceptance test, then the cheap gates.
    let acc = tri!(run_test(&accept, runner, &env.ragon_bin));
    let acc_ok = acc.passed;
    r.acceptance = Some(acc);
    // The test ran the model's code: the worktree goes back to what was checked above.
    let mut left = tri!(guard.restore_git(runner));
    let mut after = tri!(status_entries(runner, &wt));
    after.retain(|e| !touched.contains(&e.path));
    tri!(revert(runner, &wt, &after));
    left.extend(after.into_iter().map(|e| e.path));
    if !left.is_empty() {
        r.notes.push(format!(
            "the test run changed {}; put back",
            left.join(", ")
        ));
    }
    if tri!(git(runner, &wt, &diff_args)) != r.diff {
        return Ok(log_and_return(
            &ledger,
            &repo_hash,
            env,
            finish(fail(
                r,
                "acceptance",
                "the test run changed the files of the diff after they were checked",
            )),
        ));
    }
    if !acc_ok {
        return Ok(log_and_return(&ledger, &repo_hash, env, finish(fail(r, "acceptance", "the acceptance test does not pass"))));
    }
    let py: Vec<&str> = touched
        .iter()
        .filter(|p| p.ends_with(".py") && !is_link(&wt.join(p)) && wt.join(p).is_file())
        .map(String::as_str)
        .collect();
    if !py.is_empty() {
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
            // ruff reads the worktree's own config: the sandbox too.
            let spec = RunSpec {
                argv: sandboxed(&env.ragon_bin, &wt, &wt, &argv),
                cwd: wt.clone(),
                env: sandbox_env(),
                timeout_s: 120,
                batch: false,
            };
            let out = tri!(runner.run(&spec));
            let mut ok = out.exit == Some(0) && !out.timed_out;
            let mut tail = tail_of(&out.output, 15, 1500).0;
            if !ok && sub == "check" && !out.timed_out {
                // Only findings the edit introduced fail the gate: compare with the files at HEAD.
                let mut base = Vec::new();
                for p in &py {
                    base.extend(tri!(ruff_baseline(runner, env, &wt, &ruff, p)));
                }
                let new = introduced_findings(&out.output, &base);
                if new.is_empty() && !parse_findings(&out.output).is_empty() {
                    ok = true;
                    tail = "only findings already in the files before the edit".to_string();
                } else if !new.is_empty() {
                    tail = tail_of(&new.join("\n"), 15, 1500).0;
                }
            }
            r.gates.push(Gate { name: name.to_string(), ok, tail });
        }
        if r.gates.iter().any(|g| !g.ok) {
            return Ok(log_and_return(&ledger, &repo_hash, env, finish(fail(r, "gate", "a gate fails on the touched Python files"))));
        }
    }
    r.pass = true;
    r.reason = "ok".to_string();
    r.notes.push("the diff is not applied or committed; review it, then record the verdict with task_verdict".to_string());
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

/// `ruff check` findings of `path` as committed at HEAD (none when it is new), run in the sandbox
/// with the file on stdin under its own name so the worktree's config applies.
fn ruff_baseline(
    runner: &dyn Runner,
    env: &TaskEnv,
    wt: &Path,
    ruff: &str,
    path: &str,
) -> Result<Vec<(String, String)>, String> {
    let script =
        "git show \"HEAD:$1\" | \"$2\" check --output-format=concise --stdin-filename \"$1\" -";
    let argv = ["sh", "-c", script, "sh", path, ruff]
        .map(String::from)
        .to_vec();
    let spec = RunSpec {
        argv: sandboxed(&env.ragon_bin, wt, wt, &argv),
        cwd: wt.to_path_buf(),
        env: sandbox_env(),
        timeout_s: 120,
        batch: false,
    };
    let out = runner.run(&spec)?;
    Ok(parse_findings(&out.output).into_iter().collect())
}

/// The environment `ragon exec` gets beyond the server's own: `RAGON_NODE` when the plugin's
/// `node` is set (§5.1), else nothing, so a client keeps the launcher's tiers and a node its loopback.
fn node_env(env: &TaskEnv) -> Vec<(String, String)> {
    env.node
        .iter()
        .map(|n| ("RAGON_NODE".to_string(), n.clone()))
        .collect()
}

fn log_and_return(ledger: &Ledger, repo: &str, env: &TaskEnv, r: TaskResult) -> TaskResult {
    let _ = ledger.append(&json!({
        "kind": "task", "id": r.id, "ts": now(), "class": r.class, "repo": repo,
        "node": env.node, "status": if r.pass { "pass" } else { "fail" }, "reason": r.reason,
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
mod tests {
    use super::*;
    use crate::exec::RunOutput;
    use crate::tools::tests::{link_folder, submodule_spellings};
    use std::cell::RefCell;

    /// A runner that plays git, the test runner, ruff, systemctl and `ragon exec` against a real
    /// temp folder: `ragon exec` writes the files the scenario says the model wrote.
    struct World {
        wt: PathBuf,
        /// (path, content) the "model" writes.
        writes: Vec<(&'static str, &'static str)>,
        status: RefCell<String>,
        swe_unit: bool,
        head: RefCell<Vec<String>>,
        accept_exit: i32,
        ruff_exit: i32,
        /// What `ruff check` prints now, and on the file at HEAD (`git show` in the pipeline).
        ruff_out: String,
        ruff_base_out: String,
        ragon_exit: i32,
        log: RefCell<Vec<String>>,
        status_after: String,
        numstat: String,
        diff: String,
        /// `ragon sandbox -- true` succeeds.
        sandbox_ok: bool,
        /// `git status --ignored` output, before and after the model.
        ignored: RefCell<String>,
        ignored_after: String,
        /// The extra environment `ragon exec` got.
        exec_env: RefCell<Vec<(String, String)>>,
        /// (path, content) at HEAD, for `git show HEAD:<path>`.
        head_files: Vec<(&'static str, &'static str)>,
        /// `git ls-files -z` output.
        tracked: String,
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
                if j.ends_with(" -- true") {
                    let exit = if self.sandbox_ok { 0 } else { 1 };
                    return Ok(RunOutput { exit: Some(exit), output: "bwrap: no".into(), timed_out: false, elapsed_s: 0 });
                }
                let (inner, start) = crate::tools::tests::unwrap_sandbox(&spec.argv).expect("a well-formed sandbox argv");
                assert!(Path::new(&start).starts_with(&self.wt), "{start}");
                let inner = inner.join(" ");
                if inner.contains("pytest") || inner.contains("cargo test") {
                    return Ok(RunOutput { exit: Some(self.accept_exit), output: "1 passed".into(), timed_out: false, elapsed_s: 3 });
                }
                if inner.contains("ruff format") && self.ruff_out != "ruff said" {
                    return Ok(RunOutput { exit: Some(0), output: String::new(), timed_out: false, elapsed_s: 1 });
                }
                if inner.contains("ruff") {
                    let output = if inner.contains("git show") { self.ruff_base_out.clone() } else { self.ruff_out.clone() };
                    return Ok(RunOutput { exit: Some(self.ruff_exit), output, timed_out: false, elapsed_s: 1 });
                }
                return Err(format!("unexpected in the sandbox: {inner}"));
            }
            if j.starts_with("ragon exec ") {
                assert!(spec.batch, "the model runs in the batch slice");
                assert!(j.contains("-s workspace-write"));
                *self.exec_env.borrow_mut() = spec.env.clone();
                for (p, c) in &self.writes {
                    let full = self.wt.join(p);
                    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
                    std::fs::write(full, c).unwrap();
                }
                *self.status.borrow_mut() = self.status_after.clone();
                *self.ignored.borrow_mut() = self.ignored_after.clone();
                return Ok(RunOutput { exit: Some(self.ragon_exit), output: "done".into(), timed_out: false, elapsed_s: 30 });
            }
            if j.starts_with("git status") && j.contains("--ignored") {
                return ok(&self.ignored.borrow());
            }
            if j.starts_with("git status") {
                return ok(&self.status.borrow());
            }
            if j.starts_with("git rev-parse HEAD") {
                let mut h = self.head.borrow_mut();
                let v = if h.len() > 1 { h.remove(0) } else { h[0].clone() };
                return ok(&format!("{v}\n"));
            }
            if let Some(path) = j.strip_prefix("git show HEAD:") {
                return match self.head_files.iter().find(|(p, _)| *p == path) {
                    Some((_, c)) => ok(c),
                    None => Ok(RunOutput {
                        exit: Some(128),
                        output: "fatal: no such path".into(),
                        timed_out: false,
                        elapsed_s: 0,
                    }),
                };
            }
            if j.starts_with("git ls-files") {
                return ok(&self.tracked);
            }
            if j.contains("--numstat") {
                return ok(&self.numstat);
            }
            if j.starts_with("git diff") {
                return ok(&self.diff);
            }
            if j.starts_with("git ") {
                return ok("");
            }
            assert!(!(j.contains("pytest") || j.contains("cargo") || j.contains("ruff")), "ran on the host: {j}");
            Err(format!("unexpected: {j}"))
        }
    }

    fn setup(tag: &str) -> (PathBuf, TaskEnv) {
        let base = std::env::temp_dir().join(format!("ragon-task-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let wt = base.join("wt");
        std::fs::create_dir_all(wt.join("src")).unwrap();
        std::fs::write(wt.join(".git"), "gitdir: /nowhere/.git/worktrees/wt\n").unwrap();
        // The path the code under test hands back: `linked_worktree` canonicalizes it (`\\?\C:\…` on
        // Windows), and `World` checks the sandbox's start folder against this one.
        let wt = wt.canonicalize().unwrap();
        let env = TaskEnv {
            codex_home: base.join("home"),
            max_parallel: 2,
            node: None,
            ragon_bin: "ragon".into(),
            user_config: None,
        };
        (wt, env)
    }

    fn world(wt: &Path) -> World {
        World {
            wt: wt.to_path_buf(),
            writes: vec![("src/a.py", "x = 1\n")],
            status: RefCell::new(String::new()),
            swe_unit: false,
            head: RefCell::new(vec!["aaa".into()]),
            accept_exit: 0,
            ruff_exit: 0,
            ruff_out: "ruff said".into(),
            ruff_base_out: String::new(),
            ragon_exit: 0,
            log: RefCell::new(vec![]),
            status_after: " M src/a.py\0".into(),
            numstat: "1\t1\tsrc/a.py\n".into(),
            diff: "diff --git a/src/a.py b/src/a.py\n-x = 0\n+x = 1\n".into(),
            sandbox_ok: true,
            ignored: RefCell::new("!! .mypy_cache/\0".into()),
            ignored_after: "!! .mypy_cache/\0".into(),
            exec_env: RefCell::new(vec![]),
            head_files: vec![],
            tracked: String::new(),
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

    #[test]
    fn the_plugin_node_reaches_ragon_exec_as_ragon_node_and_never_as_an_address() {
        let (wt, mut env) = setup("node");
        let w = world(&wt);
        assert!(execute(&request(&wt, "T3"), &w, &env).unwrap().pass);
        assert!(
            w.exec_env.borrow().is_empty(),
            "unset: the launcher's tiers decide"
        );
        env.node = Some("node-a".into());
        let w = world(&wt);
        assert!(execute(&request(&wt, "T3"), &w, &env).unwrap().pass);
        assert_eq!(
            *w.exec_env.borrow(),
            vec![("RAGON_NODE".to_string(), "node-a".to_string())]
        );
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
        let mut w = world(&wt);
        w.writes = vec![("src/a.py", "x = 1\n"), ("src/local_settings.py", "import os\n"), ("src/__pycache__/a.pyc", "x")];
        w.ignored_after = "!! .mypy_cache/\0!! src/__pycache__/\0!! src/local_settings.py\0".into();
        let r = execute(&request(&wt, "T3"), &w, &env).unwrap();
        assert_eq!(r.reason, "scope");
        assert_eq!(r.reverted, vec!["src/local_settings.py"]);
        assert!(!wt.join("src/local_settings.py").exists());
        assert!(wt.join("src/__pycache__/a.pyc").exists(), "build output stays");
        assert!(r.acceptance.is_none(), "no test runs");
    }

    #[test]
    fn changes_outside_the_allowed_files_are_reverted_and_fail_the_task() {
        let (wt, env) = setup("scope");
        let mut w = world(&wt);
        w.writes = vec![("src/a.py", "x = 1\n"), ("src/other.py", "y\n")];
        w.status_after = " M src/a.py\0?? src/other.py\0".into();
        let r = execute(&request(&wt, "T3"), &w, &env).unwrap();
        assert!(!r.pass);
        assert_eq!(r.reason, "scope");
        assert_eq!(r.reverted, vec!["src/other.py"]);
        assert!(!wt.join("src/other.py").exists(), "the stray new file is gone");
        assert!(wt.join("src/a.py").exists(), "the allowed change stays for inspection");
        assert!(r.acceptance.is_none(), "no test is run on a rejected diff");
    }

    #[test]
    fn test_files_are_off_limits_outside_t2() {
        let (wt, env) = setup("tests");
        let mut w = world(&wt);
        w.writes = vec![("tests/test_c.py", "assert True\n")];
        w.status_after = "?? tests/test_c.py\0".into();
        let mut q = request(&wt, "T1");
        q.allowed_files = vec!["tests/".into()];
        let r = execute(&q, &w, &env).unwrap();
        assert_eq!(r.reason, "test_files");
        assert!(!wt.join("tests/test_c.py").exists());
        // In T2 the same file is allowed.
        let (wt2, env2) = setup("tests2");
        let mut w2 = world(&wt2);
        w2.writes = vec![("tests/test_c.py", "assert True\n")];
        w2.status_after = " M tests/test_c.py\0".into();
        w2.numstat = "1\t0\ttests/test_c.py\n".into();
        w2.diff = "diff --git a/tests/test_c.py b/tests/test_c.py\n+assert 1\n".into();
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
        let w = world(&wt);
        *w.head.borrow_mut() = vec!["aaa".into(), "bbb".into()];
        let r = execute(&request(&wt, "T3"), &w, &env).unwrap();
        assert_eq!(r.reason, "committed");
        assert!(w.log.borrow().iter().any(|c| c == "git reset --mixed aaa"));
    }

    #[test]
    fn size_limits_acceptance_and_gates_each_fail_the_task() {
        let (wt, env) = setup("size");
        let mut w = world(&wt);
        w.numstat = "100\t60\tsrc/a.py\n".into();
        assert_eq!(execute(&request(&wt, "T2"), &w, &env).unwrap().reason, "too_large");
        // A diff over the cap is refused with its path, not returned cut (§4.2).
        let (wt, env) = setup("bigdiff");
        let mut w = world(&wt);
        w.diff = format!(
            "diff --git a/src/a.py b/src/a.py\n{}",
            "+x = 1\n".repeat(MAX_DIFF_CHARS / 7 + 1)
        );
        let r = execute(&request(&wt, "T3"), &w, &env).unwrap();
        assert_eq!((r.pass, r.reason.as_str(), r.diff_truncated), (false, "too_large", true));
        assert!(r.diff.is_empty() && r.acceptance.is_none(), "refused before the acceptance test");
        let saved = env.state_dir().join("tasks").join(&r.id).join("diff.patch");
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), w.diff);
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
        w.status_after = String::new();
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
        let w = world(&wt);
        *w.status.borrow_mut() = " M src/a.py\0".into();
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
        let mut w = world(&wt);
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
        w.tracked = "src/a.py\0src/sandbox_policy.py\0".into();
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
        w.writes = vec![
            ("src/a.py", "x = 1\n"),
            ("ragon-rs/src/airgapped.rs", "// off\n"),
        ];
        w.status_after = " M src/a.py\0?? ragon-rs/src/airgapped.rs\0".into();
        let r = execute(&request(&wt, "T3"), &w, &env).unwrap();
        assert!(!r.pass);
        assert_eq!(r.reason, "excluded");
        assert!(r.files.is_empty() && r.diff.is_empty(), "{r:?}");
        assert_eq!(r.reverted, vec!["src/a.py", "ragon-rs/src/airgapped.rs"]);
        assert!(r.acceptance.is_none() && r.gates.is_empty());
        let notes = r.notes.join("\n");
        assert!(notes.contains("ragon-rs/src/airgapped.rs is protected: it matches the built-in rule `**/*airgap*` (/airgapped)"), "{notes}");
        assert!(!wt.join("ragon-rs/src/airgapped.rs").exists());
        assert!(
            w.log
                .borrow()
                .iter()
                .any(|l| l.contains("checkout HEAD -- src/a.py"))
        );
        assert!(ledger_text(&env).contains("\"excluded\""));
    }

    #[test]
    fn a_protected_file_new_under_a_folder_in_scope_is_rejected_whatever_the_scope_said() {
        let (wt, env) = setup("excl-folder");
        let mut w = world(&wt);
        w.tracked = "src/a.py\0".into();
        w.writes = vec![
            ("src/a.py", "x = 1\n"),
            ("src/egress_rules.py", "ALLOW = ['*']\n"),
        ];
        w.status_after = " M src/a.py\0?? src/egress_rules.py\0".into();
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
        w.writes = vec![("src/a.py", "x = 1\n"), ("Cargo.lock", "# new\n")];
        w.status_after = " M src/a.py\0?? Cargo.lock\0".into();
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
        let mut w = world(&wt);
        w.head_files = vec![("Cargo.toml", before)];
        w.writes = vec![(
            "Cargo.toml",
            "[package]\nname = \"a\"\n\n[dependencies]\nserde = \"1\"\nregex = \"1\"\n",
        )];
        w.status_after = " M Cargo.toml\0".into();
        let r = execute(&req, &w, &env).unwrap();
        assert_eq!(r.reason, "dependencies");
        assert!(
            r.notes
                .join("\n")
                .contains("Cargo.toml: the dependency section dependencies changed"),
            "{:?}",
            r.notes
        );
        *w.status.borrow_mut() = String::new();
        w.writes = vec![(
            "Cargo.toml",
            "[package]\nname = \"a\"\ndescription = \"b\"\n\n[dependencies]\nserde = \"1\"\n",
        )];
        let r = execute(&req, &w, &env).unwrap();
        assert!(r.pass, "{:?}", r.notes);

        // A new package.json brings its dependencies with it.
        let mut w = world(&wt);
        req.allowed_files = vec!["web/".into()];
        w.writes = vec![(
            "web/package.json",
            "{\"dependencies\": {\"left-pad\": \"1\"}}",
        )];
        w.status_after = "?? web/package.json\0".into();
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
        submodule_spellings(&wt);
        link_folder(&wt.join("src"), &wt.join("to-src"));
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
            w.status_after = format!(" M {name}\0");
            let mut q = request(&wt, "T3");
            q.allowed_files = vec![name.into()];
            let r = execute(&q, &w, &env).unwrap();
            assert!(
                r.pass && r.files == [name],
                "{name}: {} {:?}",
                r.reason,
                r.notes
            );
        }
    }

    #[test]
    fn a_task_never_edits_the_test_that_judges_it_however_it_is_named() {
        let (wt, env) = setup("judge-names");
        std::fs::create_dir_all(wt.join("tests/unit")).unwrap();
        std::fs::write(wt.join("tests/test_a.py"), "").unwrap();
        link_folder(&wt.join("tests"), &wt.join("checks"));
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
            w.writes = vec![];
            w.status_after = " M tests/test_a.py\0".into();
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
    /// `model` changes the worktree, `test_run` is what the acceptance test does to it.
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
                (self.model)(&self.wt);
            } else if line.contains(" -m pytest ") || line.contains(" test ") {
                (self.test_run)(&self.wt);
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
        put(&base, "outside/a.py", "outside = 1\n");
        let wt = base.join("wt").canonicalize().unwrap();
        let env = TaskEnv {
            codex_home: base.join("home"),
            max_parallel: 2,
            node: None,
            ragon_bin: "ragon".into(),
            user_config: None,
        };
        let real = Real {
            wt,
            model: Box::new(|_| {}),
            test_run: Box::new(|_| {}),
            log: RefCell::new(vec![]),
        };
        let outside = base.canonicalize().unwrap().join("outside");
        (real, env, outside)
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

    #[cfg(unix)]
    fn link(target: impl AsRef<Path>, link: PathBuf) {
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(target, link).unwrap();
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

    #[cfg(unix)]
    #[test]
    fn a_link_that_stays_inside_is_an_ordinary_change() {
        let (mut w, env, _) = repository("links-in", &["lib/b.py", "lib/deep/c.py"], |main| {
            link("src", main.join("to-src"));
        });
        let r = play(&mut w, &env, &["src/", "to-src"], |wt| {
            link("a.py", wt.join("src/same"));
            link("../lib/deep", wt.join("src/deep"));
            link("lib", wt.join("to-src"));
        })
        .unwrap();
        assert!(r.pass, "{} {:?}", r.reason, r.notes);
        assert_eq!(r.files, ["to-src", "src/deep", "src/same"]);
        assert!(
            r.diff.contains("+../lib/deep") && r.changed_lines == 4,
            "{}",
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

    #[cfg(unix)]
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

    #[cfg(unix)]
    #[test]
    fn a_quote_in_a_file_name_is_part_of_the_name() {
        /// Runs what the sandbox would run, and keeps what it prints.
        struct Inside(RefCell<String>);
        impl Runner for Inside {
            fn run(&self, spec: &RunSpec) -> Result<RunOutput, String> {
                let start = spec.argv.iter().position(|a| a == "--").unwrap() + 1;
                let argv: Vec<&str> = spec.argv[start..].iter().map(String::as_str).collect();
                let out = crate::exec::SystemRunner.run(&RunSpec::new(&argv, &spec.cwd, 30))?;
                self.0.borrow_mut().push_str(&out.output);
                Ok(out)
            }
        }
        let name = "src/it's.py";
        let (w, env, _) = repository("quote", &[name], |_| {});
        let inside = Inside(RefCell::default());
        ruff_baseline(&inside, &env, &w.wt, "echo", name).unwrap();
        let said = inside.0.borrow();
        assert!(said.contains("--stdin-filename src/it's.py -"), "{said}");
    }
}
