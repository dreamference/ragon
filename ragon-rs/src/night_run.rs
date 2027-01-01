//! `ragon night run`: Night Shift's runner in Rust, for the Windows node (specs/DREAMFERENCE_WINDOWS_NODE.md,
//! decision WN1; specs/DREAMFERENCE_RAGON_WINDOWS_ARM.md §13).
//!
//! On Linux the runner is `ragon-admin night run` (Python), beside host safety and the model
//! server's health checks. This is the same run for a node without the Python half: it reads and
//! writes the same files under `$CODEX_HOME/night/` (night.rs), holds the same `runner.lock`, and
//! records a task's attempts the way `NightShiftBestOfN` does, so `ragon night show`, `apply`,
//! `apply --attempt N` and `report` read what it left exactly as they read the Python runner's.
//!
//! A task runs `best_of` attempts, one after another, each in its own worktree on its own branch
//! (`night/<id>-a<k>`); each attempt is one `ragon exec` in a Job Object that caps its memory and
//! takes its whole process tree down with it. Chooser v1 (`night_shift_chooser.py`) picks one:
//! the regression filter, then the pairwise judge on the model server. The chosen attempt is
//! committed and its branch renamed `night/<id>`; the others are discarded, their diffs kept under
//! `logs/`. Nothing is merged or pushed.
//!
//! Left to the Python runner: tasks for another node (`on`), resumed sessions and kept worktrees,
//! refine, the commit inside the sandbox with the repository's hooks (here the commit runs with no
//! hook, through `ragon_safegit`), and the scheduling of parallel tasks.
//!
//! Tasks from other machines (`remote`) are worked by the Windows node's `ragon night node`
//! (night_node.rs), with [`Remote`] set: only those tasks, each attempt's worktree in a folder the
//! sandbox may write, its `ragon exec` in the unelevated sandbox (a service's account has no elevated
//! one) with a `CODEX_HOME` of its own under the queue, and the commit made as the sender's author.

use std::fs::File;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use rand::Rng as _;
use rand::SeedableRng as _;
use rand::rngs::StdRng;
use serde_json::Value;
use serde_json::json;
use sha2::Digest as _;
use sha2::Sha256;

use crate::night;

/// Statuses a run picks up: new tasks, and tasks a previous window cut off.
const RUNNABLE: &[&str] = &["queued", "interrupted"];
/// Statuses of a task a `/night drop` cancelled or asked to cancel.
const CANCELLING: &[&str] = &["cancel-requested", "cancelled"];
/// What the lock file says while a run holds it (`NightShiftQueue.runner_lock`).
const HOLDER: &str = "a Night Shift run";
const HELD: &str = "Another night run holds the runner lock.";

const NUDGE: &str = "Go ahead and make the change now.";
/// The lines of a test run's output kept in the record.
const TEST_TAIL_LINES: usize = 200;
/// `[night]` defaults (night_shift_settings.py).
const DEFAULT_BEST_OF: u32 = 3;
const DEFAULT_NUDGES: u32 = 2;
const DEFAULT_TASK_TIMEOUT: Duration = Duration::from_secs(90 * 60);
const DEFAULT_TEST_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const DEFAULT_TASK_MEMORY: u64 = 8 << 30;
/// How often a running child is looked at for its time limit.
const POLL: Duration = Duration::from_millis(100);

/// Chooser v1's constants (night_shift_chooser.py).
const MIN_COMPARISONS: u32 = 2;
const SWISS_WINDOW: usize = 8;
const SWISS_ROUNDS: u32 = 1;
const WEIGHT_FLOOR: f64 = 0.1;
const MAX_PATCH_CHARS: usize = 40_000;
const MAX_ISSUE_CHARS: usize = 20_000;
const JUDGE_MAX_TOKENS: u32 = 16_384;
// Includes the JSON envelope and any reasoning sent separately by the server.
const MAX_JUDGE_REPLY_BYTES: usize = 1024 * 1024;
const JUDGE_TEMPERATURE: f64 = 0.6;
const JUDGE_TOP_P: f64 = 0.95;
const JUDGE_TIMEOUT: Duration = Duration::from_secs(900);
const SYSTEM_PROMPT: &str = "You are an expert code reviewer. Compare two solutions to a programming problem and rate their correctness. The problem is a GitHub issue in a Python repository; each solution is a patch (a diff) written to fix it. Neither patch has been run. A correct patch fixes the behaviour the issue describes and breaks no existing behaviour. If both look correct, prefer the more robust and fault-tolerant one. Ignore style, comments and the tests a patch adds.";
const NO_JUDGE: &str = "judge skipped: no model server";

const PREAMBLE: &str = "This is a Night Shift task. It runs unattended overnight, in a git worktree of {repo} on branch {branch}, and\nnobody will answer questions: where something is unclear, make the reasonable choice and say which you made.\n\n- Work only inside this worktree.\n- Make the change itself; do not stop at describing or planning it.\n- Do not commit, push, merge or switch branches. The night run commits your changes.\n{test_line}- End by listing the files you changed.\n\nTask:\n{task}";

const USAGE: &str = "Usage: ragon night run [--all] [--best-of N]";

/// One judge call: (issue, patch A, patch B) -> (rating of A, rating of B), or None when the
/// answer could not be read.
pub type Judge = dyn Fn(&str, &str, &str) -> Option<(f64, f64)>;

/// What a run is given. Tests build it by hand; `run_cli` from the config and the environment.
pub struct Options {
    /// The `ragon` that runs each attempt (`ragon exec`) and its tests (`ragon sandbox`).
    pub ragon: PathBuf,
    /// Only this repository's tasks; None runs every repository's.
    pub repo: Option<PathBuf>,
    pub best_of: u32,
    pub nudges: u32,
    pub task_timeout: Duration,
    pub test_timeout: Duration,
    /// The Job Object's memory cap per attempt, in bytes (Windows only).
    pub task_memory: u64,
    /// The judge; None when no model server answers, and the tie-break decides.
    pub judge: Option<Box<Judge>>,
    /// The model server of the user's own tasks: the primary's address, so that no attempt browses
    /// for it. None leaves it to each `ragon exec`.
    pub host: Option<String>,
    /// Set for a run of the tasks other machines handed over (`ragon night node`); None works this
    /// user's own tasks.
    pub remote: Option<Remote>,
    /// End of the current unattended window. Explicit runs have no window deadline.
    pub(crate) window_deadline: Option<Instant>,
    #[cfg(test)]
    pub(crate) exec_fixture: Option<Box<dyn Fn(&Path) -> Command>>,
}

/// How a run of tasks from other machines differs from a run of the user's own.
#[derive(Debug, Clone)]
pub struct Remote {
    /// Where each attempt's worktree goes: a folder the task's sandbox may write (the queue itself,
    /// with each task's `CODEX_HOME`, is out of its reach).
    pub worktrees: PathBuf,
    /// The model server each `ragon exec` uses (`DREAMFERENCE_VLLM_HOST`): the node's own.
    pub host: String,
    /// The node is air-gapped. The account that works the tasks reads no setting of the node's
    /// service, so each task is told; false leaves the level to what the task itself reads.
    pub airgapped: bool,
}

impl Options {
    pub fn new(ragon: PathBuf) -> Options {
        Options {
            ragon,
            repo: None,
            best_of: DEFAULT_BEST_OF,
            nudges: DEFAULT_NUDGES,
            task_timeout: DEFAULT_TASK_TIMEOUT,
            test_timeout: DEFAULT_TEST_TIMEOUT,
            task_memory: DEFAULT_TASK_MEMORY,
            judge: None,
            host: None,
            remote: None,
            window_deadline: None,
            #[cfg(test)]
            exec_fixture: None,
        }
    }

    fn window_closed(&self) -> bool {
        self.window_deadline.is_some_and(|end| Instant::now() >= end)
    }

    fn limit(&self, deadline: Instant) -> Instant {
        self.window_deadline.map_or(deadline, |end| end.min(deadline))
    }
}

/// `ragon night run [--all] [--best-of N]`. Returns the exit code.
pub fn run_cli(dir: &Path, args: &[String]) -> i32 {
    if cfg!(target_os = "macos") {
        println!(
            "Night Shift does not run locally on macOS in this release. \
             To queue a task on a Linux or Windows primary, use `ragon night add --on <primary> <task>`."
        );
        return 2;
    }
    if !cfg!(windows) {
        println!("On Linux use `ragon-admin night run`, beside host safety.");
        return 2;
    }
    let Ok(ragon) = std::env::current_exe() else {
        println!("Night Shift: could not find this program's path");
        return 1;
    };
    let mut options = Options::new(ragon);
    apply_config(&mut options);
    let mut all = false;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--all" => all = true,
            "--best-of" => match rest.next().and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=9).contains(n)) {
                Some(n) => options.best_of = n,
                None => {
                    println!("--best-of needs a number from 1 to 9");
                    return 2;
                }
            },
            _ => {
                println!("{USAGE}");
                return 2;
            }
        }
    }
    if !all {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        match night::repo_root(&cwd) {
            Some(repo) => options.repo = Some(repo),
            None => {
                println!("Not in a git repository; `ragon night run --all` runs every repository's tasks.");
                return 2;
            }
        }
    }
    let host = match primary_host() {
        Ok(host) => host,
        Err(why) => {
            println!("Night Shift: {why}. The tasks stay queued.");
            return 1;
        }
    };
    options.judge = server_judge(&host, &dir.join("logs"), None);
    options.host = Some(host);
    let outcome = run(dir, &options);
    for line in &outcome.lines {
        println!("{line}");
    }
    outcome.code
}

/// `[night] best_of`, `nudges`, `task_timeout`, `test_timeout` and `task_memory` from the config file.
fn apply_config(options: &mut Options) {
    let Some(text) = crate::config_file().and_then(|path| std::fs::read_to_string(path).ok()) else {
        return;
    };
    let Ok(doc) = text.parse::<toml::Table>() else {
        return;
    };
    let Some(table) = doc.get("night").and_then(toml::Value::as_table) else {
        return;
    };
    let int = |key: &str| table.get(key).and_then(toml::Value::as_integer).and_then(|n| u32::try_from(n).ok());
    if let Some(n) = int("best_of").filter(|n| *n >= 1) {
        options.best_of = n;
    }
    if let Some(n) = int("nudges") {
        options.nudges = n;
    }
    let text = |key: &str| table.get(key).and_then(toml::Value::as_str).map(str::to_string);
    // Numbers are minutes, as `NightShiftSettings.parse_duration` reads them.
    let timeout = |key: &str| {
        let value = table.get(key)?;
        let parsed = match value {
            toml::Value::Integer(minutes) => whole_seconds(*minutes as f64 * 60.0),
            toml::Value::Float(minutes) => whole_seconds(minutes * 60.0),
            toml::Value::String(text) => duration(text),
            _ => None,
        };
        if parsed.is_none() {
            eprintln!("Night Shift: [night] {key} = {value} is not a duration (use e.g. 90m, 2h, 45s); the default stands.");
        }
        parsed
    };
    if let Some(timeout) = timeout("task_timeout") {
        options.task_timeout = timeout;
    }
    if let Some(timeout) = timeout("test_timeout") {
        options.test_timeout = timeout;
    }
    if let Some(bytes) = text("task_memory").as_deref().and_then(bytes) {
        options.task_memory = bytes;
    }
}

/// `90m`, `1.5h`, `45s` or a bare number of minutes.
fn duration(text: &str) -> Option<Duration> {
    let text = text.trim();
    let (number, unit) = text.split_at(text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len()));
    if number.starts_with('.') || number.ends_with('.') {
        return None;
    }
    let amount: f64 = number.parse().ok()?;
    let seconds = match unit.trim() {
        "s" => 1.0,
        "" | "m" => 60.0,
        "h" => 3600.0,
        _ => return None,
    };
    whole_seconds(amount * seconds)
}

/// The whole seconds of a setting; None for a negative, infinite or not-a-number one.
fn whole_seconds(seconds: f64) -> Option<Duration> {
    Duration::try_from_secs_f64(seconds.trunc()).ok()
}

/// `8G`, `512M` or plain bytes.
fn bytes(text: &str) -> Option<u64> {
    let text = text.trim();
    let (number, unit) = text.split_at(text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len()));
    let n: u64 = number.parse().ok()?;
    let shift = match unit.trim().to_ascii_uppercase().as_str() {
        "" => 0,
        "K" => 10,
        "M" => 20,
        "G" => 30,
        _ => return None,
    };
    Some(n << shift)
}

/// What a run printed, and its exit code.
pub struct Outcome {
    pub lines: Vec<String>,
    pub code: i32,
    pub report: Option<PathBuf>,
}

/// Runs every runnable task (of `options.repo`, or of every repository) under `runner.lock`, and
/// writes the morning report.
pub fn run(dir: &Path, options: &Options) -> Outcome {
    run_with_level(dir, options, &|| Ok(false))
}

pub(crate) fn run_with_level(dir: &Path, options: &Options, level: &dyn Fn() -> Result<bool, String>) -> Outcome {
    if options.remote.is_some() {
        ANY_OWNER.store(true, Ordering::Relaxed);
    }
    let lock = match runner_lock(dir) {
        Ok(Some(lock)) => lock,
        Ok(None) => return Outcome { lines: vec![HELD.to_string()], code: 1, report: None },
        Err(error) => return Outcome { lines: vec![format!("Night Shift: {error}")], code: 1, report: None },
    };
    let started = chrono::Local::now();
    let mut lines = Vec::new();
    if cfg!(windows)
        && options.remote.is_none()
        && std::env::var_os("RAGON_AUTOMATION_RUN_ID").is_none()
    {
        match night::queue_due_templates(dir, options.repo.as_deref()) {
            Ok(notes) => lines.extend(notes),
            Err(err) => lines.push(format!("Could not queue repeating tasks: {err}")),
        }
    }
    let tasks = runnable(dir, options.repo.as_deref(), options.remote.as_ref());
    if tasks.is_empty() {
        release(lock);
        lines.push("Nothing queued.".to_string());
        return Outcome { lines, code: 0, report: None };
    }
    let mut ended = Vec::new();
    for task in tasks {
        if options.window_closed() {
            break;
        }
        let id = night::text(&task, "id");
        match level() {
            Ok(false) => {}
            Ok(true) => {
                lines.push(ragon_supervisor::night_service::AIRGAPPED.to_string());
                break;
            }
            Err(why) => {
                lines.push(ragon_supervisor::job_service::level_unknown(&why));
                break;
            }
        }
        if options.window_closed() {
            break;
        }
        let record = run_task(dir, &task, options);
        match record["unrecorded"].as_str() {
            Some(problem) => lines.push(format!("{id}: {problem}")),
            None => lines.push(format!("{id}: {}", night::text(&record, "status"))),
        }
        ended.push(record);
    }
    if ended.is_empty() {
        release(lock);
        return Outcome { lines, code: 0, report: None };
    }
    let report = write_report(dir, started, &ended);
    match &report {
        Ok(path) => lines.push(format!("Report: {}", path.display())),
        Err(error) => lines.push(format!("The report could not be written: {error}")),
    }
    release(lock);
    Outcome { lines, code: 0, report: report.ok() }
}

/// Lets go of `runner.lock`: unlocked first, so a child still holding a copy of the descriptor
/// (between its fork and its exec) cannot keep it.
fn release(lock: File) {
    let _ = lock.unlock();
}

/// Takes `runner.lock` without waiting and names the holder in it; None when another run holds it.
fn runner_lock(dir: &Path) -> Result<Option<File>, String> {
    std::fs::create_dir_all(dir).map_err(|error| format!("could not create {}: {error}", dir.display()))?;
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("runner.lock"))
        .map_err(|error| format!("could not open the runner lock: {error}"))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
        Err(std::fs::TryLockError::Error(error)) => return Err(format!("could not take the runner lock: {error}")),
    }
    let _ = file.set_len(0);
    let _ = file.write_all(HOLDER.as_bytes());
    Ok(Some(file))
}

/// The tasks this run can work, oldest first: runnable, here (no `on`), with no session to resume
/// and no kept worktree, which the Python runner resumes; with `remote`, only the tasks other
/// machines handed over, and without it never one of those.
pub fn runnable(dir: &Path, repo: Option<&Path>, remote: Option<&Remote>) -> Vec<Value> {
    let Ok(entries) = std::fs::read_dir(dir.join("tasks")) else {
        return Vec::new();
    };
    let repo = repo.map(|repo| repo.to_string_lossy().into_owned());
    let mut tasks: Vec<Value> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .filter_map(|path| night::read_task(&path))
        .filter(|task| RUNNABLE.contains(&task["status"].as_str().unwrap_or_default()))
        .filter(|task| repo.as_deref().is_none_or(|repo| task["repo"].as_str() == Some(repo)))
        .filter(|task| ["on", "session"].iter().all(|key| !truthy(&task[*key])))
        .filter(|task| truthy(&task["remote"]) == remote.is_some())
        .filter(|task| !worktrees(dir, remote).join(night::text(task, "id")).exists())
        .collect();
    // A rank set on the Admin page puts a task ahead of the unranked ones (the Python runner's rule).
    tasks.sort_by_key(|task| {
        let rank = task["rank"].as_i64();
        (rank.is_none(), rank.unwrap_or(0), night::text(task, "id"))
    });
    tasks
}

/// Where the attempts' worktrees go.
fn worktrees(dir: &Path, remote: Option<&Remote>) -> PathBuf {
    remote.map_or_else(|| dir.join("worktrees"), |remote| remote.worktrees.clone())
}

/// A task's own `CODEX_HOME` on the node, `homes/<id>` beside the queue: its `ragon exec` sessions
/// (the nudges resume them) and nothing of the service's.
pub fn task_home(dir: &Path, id: &str) -> PathBuf {
    dir.join("homes").join(id)
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Object(map) => !map.is_empty(),
        _ => true,
    }
}

/// Moves a task to `status` unless it was cancelled meanwhile, then it becomes `cancelled`.
/// When that cannot be written, the record given back is the one that was meant, marked
/// `not recorded` with the reason under `unrecorded`; the queue still holds the old status.
fn transition(dir: &Path, id: &str, status: &str, change: impl FnOnce(&mut Value)) -> Value {
    let mut change = Some(change);
    let mut apply = |task: &mut Value| {
        let cancelling = CANCELLING.contains(&task["status"].as_str().unwrap_or_default());
        if cancelling && status != "cancelled" {
            night::set_status(task, "cancelled", None);
        } else {
            if let Some(change) = change.take() {
                change(task);
            }
            night::set_status(task, status, None);
        }
    };
    let mut meant = None;
    let updated = night::update_task(dir, id, |task| {
        apply(task);
        meant = Some(task.clone());
        Ok(task.clone())
    });
    updated.unwrap_or_else(|error| {
        let mut task = meant.unwrap_or_else(|| {
            let path = dir.join("tasks").join(format!("{id}.json"));
            let mut task = night::read_task(&path).unwrap_or_else(|| json!({"id": id}));
            apply(&mut task);
            task
        });
        task["unrecorded"] = json!(format!("could not record {}: {error}", night::text(&task, "status")));
        task["status"] = json!(UNRECORDED);
        task
    })
}

fn cancel_requested(dir: &Path, id: &str) -> bool {
    night::read_task(&dir.join("tasks").join(format!("{id}.json")))
        .is_none_or(|task| CANCELLING.contains(&task["status"].as_str().unwrap_or_default()))
}

/// One task: its attempts, the chooser, the commit. Returns the record as it ended.
fn run_task(dir: &Path, task: &Value, options: &Options) -> Value {
    let id = night::text(task, "id");
    let started = night::update_task(dir, &id, |task| {
        if CANCELLING.contains(&task["status"].as_str().unwrap_or_default()) {
            night::set_status(task, "cancelled", None);
            return Ok(false);
        }
        task["attempts"] = json!(task["attempts"].as_u64().unwrap_or(0) + 1);
        night::set_status(task, "running", None);
        Ok(true)
    });
    if started != Ok(true) {
        return night::read_task(&dir.join("tasks").join(format!("{id}.json"))).unwrap_or_else(|| task.clone());
    }
    let n = task["best_of"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n >= 1)
        .unwrap_or(options.best_of);
    // Asked before the attempts, not after them: a remote task is committed as its sender.
    if options.remote.is_none()
        && let Some(problem) = identity_problem(&PathBuf::from(night::text(task, "repo")))
    {
        return transition(dir, &id, "failed", |task| task["result"] = json!({"last_message": problem}));
    }
    let _ = std::fs::create_dir_all(dir.join("logs"));
    let _ = std::fs::create_dir_all(worktrees(dir, options.remote.as_ref()));
    let mut attempts = Vec::new();
    for k in 1..=n {
        if cancel_requested(dir, &id) || options.window_closed() {
            break;
        }
        attempts.push(run_attempt(dir, task, k, options));
    }
    if cancel_requested(dir, &id) {
        for attempt in &attempts {
            discard(dir, task, attempt);
        }
        return transition(dir, &id, "cancelled", |_| {});
    }
    let candidates: Vec<&Attempt> = attempts.iter().filter(|a| a.status == "candidate").collect();
    let cut_short = attempts.iter().any(|attempt| attempt.status == "interrupted")
        || ((attempts.len() as u32) < n && options.window_closed());
    if candidates.is_empty() {
        return no_candidate(dir, task, n, &attempts, cut_short);
    }
    let choice = choose(task, &candidates, options);
    let chosen = candidates
        .iter()
        .find(|a| a.k == choice.chosen)
        .copied()
        .unwrap_or(candidates[0]);
    for attempt in attempts.iter().filter(|a| a.k != chosen.k) {
        discard(dir, task, attempt);
    }
    match commit(task, chosen, options.remote.is_some()) {
        Ok(branch) => {
            let repo = PathBuf::from(night::text(task, "repo"));
            let range = format!("{}..{branch}", night::text(task, "base"));
            let diff_stat = git(&repo, &["diff", "--stat", &range]).unwrap_or_default();
            let best = best_of_record(dir, task, n, &attempts, Some(&choice), cut_short);
            let mut result = attempt_result(chosen);
            result["branch"] = json!(branch);
            result["diff_stat"] = json!(diff_stat);
            result["attempts"] = json!(attempts.len());
            result["nudges"] = json!(attempts.iter().map(|a| a.nudges).sum::<u32>());
            result["best_of"] = best;
            if let Some(object) = result.as_object_mut() {
                object.remove("worktree");
            }
            transition(dir, &id, "done", |task| task["result"] = result)
        }
        Err(error) => {
            let best = best_of_record(dir, task, n, &attempts, Some(&choice), cut_short);
            let result = json!({"last_message": format!("the chosen attempt could not be committed: {error}"), "best_of": best});
            transition(dir, &id, "failed", |task| task["result"] = result)
        }
    }
}

/// Why git could not make the task's commit in `repo` for want of an identity, or None.
fn identity_problem(repo: &Path) -> Option<String> {
    let error = ["GIT_AUTHOR_IDENT", "GIT_COMMITTER_IDENT"].into_iter().find_map(|ident| git_checked(repo, &["var", ident]).err())?;
    Some(format!(
        "Git has no identity for this repository, so the result could not be committed; set user.name and user.email \
         (git config), then retry the task. Git says: {}",
        error.lines().last().unwrap_or_default()
    ))
}

/// One attempt's end.
#[derive(Debug, Clone)]
struct Attempt {
    k: u32,
    /// `candidate`, `no-change`, `stalled`, `timed-out` or `failed`.
    status: String,
    worktree: PathBuf,
    branch: String,
    wall_s: u64,
    nudges: u32,
    timed_out: bool,
    last_message: String,
    log: PathBuf,
    diff: Option<PathBuf>,
    diff_stat: String,
    test_command: String,
    test_result: Option<String>,
    test_tail: String,
    test_log: Option<PathBuf>,
    hint: Option<String>,
}

impl Attempt {
    /// The regression filter's verdict: Some(true) when its tests failed or ran out of time (or the
    /// attempt itself did), Some(false) when they passed, None when there were none.
    fn breaks(&self) -> Option<bool> {
        if self.timed_out {
            return Some(true);
        }
        match self.test_result.as_deref() {
            Some(result) if result.starts_with("failed") || result.starts_with("timed out") => Some(true),
            Some("passed") => Some(false),
            _ => None,
        }
    }
}

fn run_attempt(dir: &Path, task: &Value, k: u32, options: &Options) -> Attempt {
    let id = night::text(task, "id");
    let repo = PathBuf::from(night::text(task, "repo"));
    let base = night::text(task, "base");
    let tag = format!("{id}-a{k}");
    let worktree = worktrees(dir, options.remote.as_ref()).join(&tag);
    let branch = format!("night/{tag}");
    let logs = dir.join("logs");
    let started = Instant::now();
    let mut attempt = Attempt {
        k,
        status: "failed".to_string(),
        worktree: worktree.clone(),
        branch: branch.clone(),
        wall_s: 0,
        nudges: 0,
        timed_out: false,
        last_message: String::new(),
        log: logs.join(format!("{tag}.jsonl")),
        diff: None,
        diff_stat: String::new(),
        test_command: night::text(task, "test"),
        test_result: None,
        test_tail: String::new(),
        test_log: None,
        hint: None,
    };
    remove_worktree(dir, &id, &repo, &worktree, &branch);
    let worktree_text = worktree.to_string_lossy().into_owned();
    if let Err(error) = git_checked(&repo, &["worktree", "add", "-q", &worktree_text, "-b", &branch, &base]) {
        attempt.hint = Some(format!("the worktree could not be made: {error}"));
        return attempt;
    }
    let last = logs.join(format!("{tag}.last.txt"));
    let test_line = if attempt.test_command.is_empty() {
        String::new()
    } else {
        format!("- When the change is made, run `{}` and fix what it reports.\n", attempt.test_command)
    };
    let prompt = PREAMBLE
        .replace("{repo}", &repo.to_string_lossy())
        .replace("{branch}", &format!("night/{id}"))
        .replace("{test_line}", &test_line)
        .replace("{task}", &night::text(task, "task"));
    let deadline = options.limit(started + options.task_timeout);
    let env = task_env(dir, &id, options);
    let mut end = exec(options, &env, &worktree, &last, &attempt.log, &prompt, None, deadline);
    let mut session = thread_id(&attempt.log);
    while end == End::Exited(0)
        && attempt.nudges < options.nudges
        && !has_changes(&worktree)
        && announces_work(&read(&last))
        && let Some(thread) = session.clone()
    {
        attempt.nudges += 1;
        end = exec(options, &env, &worktree, &last, &attempt.log, NUDGE, Some(&thread), deadline);
        session = thread_id(&attempt.log).or(session);
    }
    attempt.last_message = read(&last);
    if options.window_closed() {
        interrupt_attempt(dir, &id, &repo, &mut attempt, started);
        return attempt;
    }
    attempt.timed_out = end == End::TimedOut;
    let changed = has_changes(&worktree);
    if !changed {
        attempt.status = match end {
            End::TimedOut => "timed-out",
            End::Exited(0) if announces_work(&attempt.last_message) => "stalled",
            End::Exited(0) => "no-change",
            _ => "failed",
        }
        .to_string();
        if attempt.status == "failed" {
            attempt.hint = Some(match end {
                End::Spawn(error) => format!("ragon exec could not start: {error}"),
                _ => "ragon exec exited with an error; see the log".to_string(),
            });
        }
        attempt.wall_s = started.elapsed().as_secs();
        remove_worktree(dir, &id, &repo, &worktree, &branch);
        return attempt;
    }
    if let Err(error) = git_checked(&worktree, &["add", "-A"]) {
        attempt.hint = Some(format!("git add failed: {error}"));
        attempt.wall_s = started.elapsed().as_secs();
        return attempt;
    }
    if !attempt.test_command.is_empty() {
        let test_log = logs.join(format!("{tag}.test.log"));
        let (result, tail) = run_tests(options, &env, &worktree, &attempt.test_command, &test_log, session.as_deref());
        attempt.test_result = Some(result);
        attempt.test_tail = tail;
        attempt.test_log = Some(test_log);
        // A test run may leave files behind; what is staged is the agent's change.
    }
    if options.window_closed() {
        interrupt_attempt(dir, &id, &repo, &mut attempt, started);
        return attempt;
    }
    let diff_path = logs.join(format!("{tag}.diff"));
    let diff = git_bytes(&worktree, &["diff", "--cached", "--binary"]).unwrap_or_default();
    let _ = std::fs::write(&diff_path, diff);
    attempt.diff = Some(diff_path);
    attempt.diff_stat = git(&worktree, &["diff", "--cached", "--stat"]).unwrap_or_default();
    attempt.status = "candidate".to_string();
    attempt.wall_s = started.elapsed().as_secs();
    attempt
}

fn interrupt_attempt(dir: &Path, id: &str, repo: &Path, attempt: &mut Attempt, started: Instant) {
    attempt.status = "interrupted".to_string();
    attempt.wall_s = started.elapsed().as_secs();
    remove_worktree(dir, id, repo, &attempt.worktree, &attempt.branch);
}

/// How a child ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum End {
    Exited(i32),
    TimedOut,
    Spawn(String),
}

/// The environment of a task's `ragon exec` and tests: the background class, since nobody waits for
/// its answers, and the model server. A remote task also has a `CODEX_HOME` of its own.
fn task_env(dir: &Path, id: &str, options: &Options) -> Vec<(&'static str, String)> {
    let mut env = vec![(crate::request_class::CLASS_ENV, crate::request_class::BACKGROUND.to_string())];
    if let Some(remote) = &options.remote {
        let home = task_home(dir, id);
        let _ = std::fs::create_dir_all(&home);
        env.push(("CODEX_HOME", home.to_string_lossy().into_owned()));
        env.push(("DREAMFERENCE_VLLM_HOST", remote.host.clone()));
        if remote.airgapped {
            env.push((ragon_airgapped::ENV_VAR, ragon_airgapped::Level::On.name().to_string()));
        }
    } else if let Some(host) = &options.host {
        env.push(("DREAMFERENCE_VLLM_HOST", host.clone()));
    }
    env
}

/// The primary's address, proved and secured as a session's is ([`crate::node::known_host`]).
fn primary_host() -> Result<String, String> {
    on_runtime(async { Some(crate::node::known_host().await.map_err(|error| format!("{error:#}"))) })
        .unwrap_or_else(|| Err("could not look for the primary".to_string()))
}

/// The sandbox a remote task's commands get: the unelevated one, which a service account can set
/// up (the elevated one needs an administrator's first run).
const UNELEVATED: [&str; 2] = ["-c", "windows.sandbox=\"unelevated\""];

/// One `ragon exec` (or its resume, for a nudge) in the worktree, its events appended to `log`.
#[allow(clippy::too_many_arguments)]
fn exec(
    options: &Options,
    env: &[(&str, String)],
    worktree: &Path,
    last: &Path,
    log: &Path,
    prompt: &str,
    resume: Option<&str>,
    deadline: Instant,
) -> End {
    let mut command = Command::new(&options.ragon);
    command.arg("exec");
    if options.remote.is_some() {
        command.args(UNELEVATED);
    }
    command
        // Unattended: no memories in, none out (memories.rs).
        .args(["-c", "features.memories=false"])
        .arg("--json")
        .arg("-o")
        .arg(last)
        .arg("-C")
        .arg(worktree)
        .args(["-s", "workspace-write", "--skip-git-repo-check", "-c", "sandbox_workspace_write.writable_roots=[]"]);
    match resume {
        Some(thread) => command.args(["resume", thread, prompt]),
        None => command.arg(prompt),
    };
    #[cfg(test)]
    if let Some(fixture) = &options.exec_fixture {
        command = fixture(last);
    }
    command.current_dir(worktree).envs(env.iter().map(|(key, value)| (*key, value)));
    let Ok(out) = OpenOptions::new().create(true).append(true).open(log) else {
        return End::Spawn(format!("could not open {}", log.display()));
    };
    let err = log.with_extension("stderr.txt");
    let Ok(err) = OpenOptions::new().create(true).append(true).open(err) else {
        return End::Spawn("could not open the stderr log".to_string());
    };
    command.stdin(Stdio::null()).stdout(out).stderr(err);
    capped_run(command, options.task_memory, deadline)
}

/// Runs `command` in a Job Object (memory cap, the tree killed with it) until it exits or the
/// deadline passes.
fn capped_run(mut command: Command, memory: u64, deadline: Instant) -> End {
    if Instant::now() >= deadline {
        return End::TimedOut;
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return End::Spawn(error.to_string()),
    };
    let job = job::Job::cap(&child, memory);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return End::Exited(status.code().unwrap_or(-1)),
            Ok(None) if Instant::now() >= deadline => {
                drop(job);
                let _ = child.kill();
                let _ = child.wait();
                return End::TimedOut;
            }
            Ok(None) => std::thread::sleep(POLL.min(deadline.saturating_duration_since(Instant::now()))),
            Err(error) => return End::Spawn(error.to_string()),
        }
    }
}

/// The task's tests in the worktree, in `ragon sandbox` (the agent wrote the code they run).
/// Returns the result word and the output's last lines.
fn run_tests(options: &Options, env: &[(&str, String)], worktree: &Path, test: &str, log: &Path, session: Option<&str>) -> (String, String) {
    let mut command = Command::new(&options.ragon);
    if options.remote.is_some() {
        command.args(UNELEVATED);
    }
    command.args([
        "sandbox",
        "-c",
        "sandbox_mode=\"workspace-write\"",
        "-c",
        "sandbox_workspace_write.writable_roots=[]",
        "-c",
        "sandbox_workspace_write.network_access=true",
        "--",
    ]);
    if cfg!(windows) {
        command.arg(ragon_safegit::programs::system("cmd.exe")).args(["/C", test]);
    } else {
        command.arg(ragon_safegit::programs::find("bash").unwrap_or_else(|_| "/bin/bash".into())).args(["-c", test]);
    }
    if let Some(session) = session {
        // The sandbox helper resolves the air-gap level again by itself from this (patch 0019).
        command.env("CODEX_THREAD_ID", session);
    }
    command.current_dir(worktree).envs(env.iter().map(|(key, value)| (*key, value))).stdin(Stdio::null());
    let Ok(out) = File::create(log) else {
        return ("untested".to_string(), String::new());
    };
    let Ok(err) = out.try_clone() else {
        return ("untested".to_string(), String::new());
    };
    command.stdout(out).stderr(err);
    let end = capped_run(command, options.task_memory, options.limit(Instant::now() + options.test_timeout));
    let output = read(log);
    let lines: Vec<&str> = output.lines().collect();
    let tail = lines[lines.len().saturating_sub(TEST_TAIL_LINES)..].join("\n");
    let result = match end {
        End::Exited(0) => "passed".to_string(),
        End::Exited(code) => format!("failed (exit {code})"),
        End::TimedOut => format!("timed out after {} min", options.test_timeout.as_secs() / 60),
        End::Spawn(_) => "untested".to_string(),
    };
    (result, tail)
}

/// The session id `ragon exec --json` announced, the last one in the log.
fn thread_id(log: &Path) -> Option<String> {
    read(log)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["type"] == "thread.started")
        .filter_map(|event| event["thread_id"].as_str().map(str::to_string))
        .last()
}

/// Whether the last message promises work it did not do (`ANNOUNCES_WORK` in the Python runner).
fn announces_work(message: &str) -> bool {
    const PHRASES: &[&str] = &[
        "i'll", "i will", "i'm going to", "i am going to", "let me", "next, i", "next i", "i can now", "i'm about to",
        "i shall", "now i'll", "i'll now",
    ];
    const VERBS: &[&str] = &["make", "add", "update", "implement", "write", "create", "fix"];
    let lower = message.to_lowercase().replace('\u{2019}', "'");
    let at_word = |phrase: &str| {
        lower.match_indices(phrase).any(|(at, _)| {
            let before = lower[..at].chars().next_back();
            let after = lower[at + phrase.len()..].chars().next();
            !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
        })
    };
    PHRASES.iter().any(|phrase| at_word(phrase)) || VERBS.iter().any(|verb| at_word(&format!("going to {verb}")))
}

fn has_changes(worktree: &Path) -> bool {
    git(worktree, &["status", "--porcelain", "--untracked-files=all"]).is_some_and(|out| !out.trim().is_empty())
}

/// What the chooser decided.
#[derive(Debug, Clone)]
struct Choice {
    stage: String,
    survivors: Vec<u32>,
    points: Vec<(u32, f64)>,
    /// The ids at the top, before the tie-break.
    top: Vec<u32>,
    chosen: u32,
    judge_calls: u32,
    judge_errors: u32,
}

/// Chooser v1: the regression filter, then the pairwise judge over the survivors; a tie goes to
/// an attempt that did not break, then to the earliest.
fn choose(task: &Value, candidates: &[&Attempt], options: &Options) -> Choice {
    let mut choice = Choice {
        stage: String::new(),
        survivors: Vec::new(),
        points: Vec::new(),
        top: Vec::new(),
        chosen: candidates[0].k,
        judge_calls: 0,
        judge_errors: 0,
    };
    if candidates.len() == 1 {
        choice.stage = "only candidate".to_string();
        choice.survivors = vec![candidates[0].k];
        choice.top = choice.survivors.clone();
        return choice;
    }
    let survivors: Vec<&Attempt> = candidates.iter().filter(|a| a.breaks() != Some(true)).copied().collect();
    choice.survivors = survivors.iter().map(|a| a.k).collect();
    if survivors.len() == 1 {
        choice.stage = "regression filter".to_string();
        choice.top = choice.survivors.clone();
        choice.chosen = survivors[0].k;
        return choice;
    }
    let pool: Vec<&Attempt> = if survivors.is_empty() { candidates.to_vec() } else { survivors };
    match &options.judge {
        None => {
            choice.stage = NO_JUDGE.to_string();
            choice.top = pool.iter().map(|a| a.k).collect();
        }
        Some(judge) => {
            choice.stage = if choice.survivors.is_empty() { "judge, all broke" } else { "judge" }.to_string();
            let issue = clip(&night::text(task, "task"), MAX_ISSUE_CHARS);
            let patches: Vec<String> = pool
                .iter()
                .map(|a| clip(&a.diff.as_deref().map(read).unwrap_or_default(), MAX_PATCH_CHARS))
                .collect();
            let mut rng = StdRng::seed_from_u64(seed(&night::text(task, "id")));
            let (mut calls, mut errors) = (0, 0);
            let points = tournament(pool.len(), &mut rng, |a, b| {
                calls += 1;
                let rated = judge(&issue, &patches[a], &patches[b]);
                errors += u32::from(rated.is_none());
                rated
            });
            choice.judge_calls = calls;
            choice.judge_errors = errors;
            choice.points = pool.iter().map(|a| a.k).zip(points.iter().copied()).collect();
            let best = points.iter().copied().fold(f64::MIN, f64::max);
            choice.top = choice.points.iter().filter(|(_, p)| *p == best).map(|(k, _)| *k).collect();
        }
    }
    choice.chosen = pool
        .iter()
        .filter(|a| choice.top.contains(&a.k))
        .min_by_key(|a| (a.breaks() == Some(true), a.k))
        .map_or(pool[0].k, |a| a.k);
    choice
}

/// The seed of a task's pairing: the first eight bytes of its id's SHA-256.
fn seed(id: &str) -> u64 {
    let digest = Sha256::digest(id.as_bytes());
    u64::from_be_bytes(digest[..8].try_into().unwrap_or([0; 8]))
}

/// V1's tournament over `n` candidates (indices): random disjoint pairs until each has two
/// comparisons, then one Swiss round (neighbours in points, within a window of 8); a pair is never
/// played twice. Per comparison 1 / 0.5 / 0 for a win, tie or loss, times max(|gap| / 9, 0.1); an
/// unreadable answer scores 0.5 each at the floor.
fn tournament(n: usize, rng: &mut StdRng, mut compare: impl FnMut(usize, usize) -> Option<(f64, f64)>) -> Vec<f64> {
    let mut scores = vec![0.0; n];
    let mut counts = vec![0u32; n];
    let mut played = std::collections::BTreeSet::new();
    let mut swiss = 0;
    while n > 1 {
        let before_swiss = counts.iter().any(|c| *c < MIN_COMPARISONS);
        if !before_swiss {
            if swiss >= SWISS_ROUNDS {
                break;
            }
            swiss += 1;
        }
        let pairs = pairings(&scores, &counts, &played, rng);
        if pairs.is_empty() {
            break;
        }
        for (a, b) in pairs {
            played.insert((a.min(b), a.max(b)));
            counts[a] += 1;
            counts[b] += 1;
            match compare(a, b) {
                None => {
                    scores[a] += 0.5 * WEIGHT_FLOOR;
                    scores[b] += 0.5 * WEIGHT_FLOOR;
                }
                Some((ra, rb)) => {
                    let weight = ((ra - rb).abs() / 9.0).max(WEIGHT_FLOOR);
                    let outcome = if ra > rb {
                        1.0
                    } else if ra < rb {
                        0.0
                    } else {
                        0.5
                    };
                    scores[a] += weight * outcome;
                    scores[b] += weight * (1.0 - outcome);
                }
            }
        }
    }
    scores
}

fn pairings(
    scores: &[f64],
    counts: &[u32],
    played: &std::collections::BTreeSet<(usize, usize)>,
    rng: &mut StdRng,
) -> Vec<(usize, usize)> {
    let unplayed = |a: usize, b: usize| !played.contains(&(a.min(b), a.max(b)));
    let n = scores.len();
    let mut pairs = Vec::new();
    let mut used = vec![false; n];
    if counts.iter().any(|c| *c < MIN_COMPARISONS) {
        let mut order: Vec<(u32, f64, usize)> = (0..n).map(|i| (counts[i], rng.random::<f64>(), i)).collect();
        order.sort_by(|x, y| x.0.cmp(&y.0).then(x.1.total_cmp(&y.1)));
        let order: Vec<usize> = order.into_iter().map(|(_, _, i)| i).collect();
        for &a in &order {
            if used[a] || counts[a] >= MIN_COMPARISONS {
                continue;
            }
            if let Some(&b) = order.iter().find(|&&b| b != a && !used[b] && unplayed(a, b)) {
                pairs.push((a, b));
                used[a] = true;
                used[b] = true;
            }
        }
        if !pairs.is_empty() {
            return pairs;
        }
    }
    let mut ranked: Vec<usize> = (0..n).collect();
    ranked.sort_by(|x, y| scores[*y].total_cmp(&scores[*x]));
    for (position, &a) in ranked.iter().enumerate() {
        if used[a] {
            continue;
        }
        let window = &ranked[position + 1..(position + 1 + SWISS_WINDOW).min(n)];
        if let Some(&b) = window.iter().find(|&&b| !used[b] && unplayed(a, b)) {
            pairs.push((a, b));
            used[a] = true;
            used[b] = true;
        }
    }
    pairs
}

fn clip(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        return text.to_string();
    }
    let kept: String = text.chars().take(limit).collect();
    format!("{kept}\n[... cut: {} more characters]", count - limit)
}

/// The ratings at the end of a judge's answer (`RATING_A: 7`), each clamped to 1..10.
fn ratings(answer: &str) -> Option<(f64, f64)> {
    let mut a = None;
    let mut b = None;
    for line in answer.lines() {
        for (side, slot) in [("RATING_A:", &mut a), ("RATING_B:", &mut b)] {
            if let Some(at) = line.find(side) {
                let rest = line[at + side.len()..].trim_start().trim_start_matches('*').trim_start();
                let number: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
                if let Ok(value) = number.parse::<f64>() {
                    *slot = Some(value.clamp(1.0, 10.0));
                }
            }
        }
    }
    Some((a?, b?))
}

/// Whether a sign-in or a key binds this process to a primary, and if so the server of `url` proven
/// as it. None when neither can be told.
async fn judge_peer(home: &Path, url: &str) -> Option<(bool, Option<crate::auth::prove::Proven>)> {
    let at = reqwest::Url::parse(url).ok()?.origin().ascii_serialization();
    let bound = crate::auth::store::primary(home).ok()?.is_some() || crate::auth::prove::environment_key().ok()?.is_some();
    let peer = if bound { crate::auth::prove::prove(home, &at).await.ok() } else { None };
    Some((bound, peer))
}

/// The judge on the model server at `host`, its answers appended to `logs/<id>.judge.jsonl`'s
/// sibling `logs/judge.jsonl`; None when the server names no model.
pub(crate) fn server_judge(host: &str, logs: &Path, deadline: Option<Instant>) -> Option<Box<Judge>> {
    let host = host.trim_end_matches('/').to_string();
    let model = on_runtime(until_window(deadline, {
        let host = host.clone();
        async move {
            // A fresh process does not trust a primary's own CA yet: the bound primary is proven first.
            let home = crate::auth::ragon_home();
            let peer = match &home {
                Some(home) => judge_peer(home, &format!("{host}/v1/models")).await.and_then(|(_, peer)| peer.map(|peer| (home, peer))),
                None => None,
            };
            let response = match peer {
                Some((home, peer)) => {
                    let mut request = peer.request(reqwest::Method::GET, "/v1/models").ok()?.timeout(Duration::from_secs(10));
                    if peer.info().accounts {
                        request = request.bearer_auth(peer.bearer(home)?);
                    }
                    request.send().await.ok()?
                }
                // No binding, or a server that is not the bound primary: asked plainly, with no credential.
                None => {
                    let client = crate::proxy::direct_client(Duration::from_secs(10)).ok()?;
                    client.get(format!("{host}/v1/models")).send().await.ok()?
                }
            };
            let reply = judge_reply(response).await?;
            crate::served_card(&reply)?.get("id")?.as_str().map(str::to_string)
        }
    }))?;
    let log = logs.join("judge.jsonl");
    Some(Box::new(move |issue: &str, a: &str, b: &str| {
        if deadline.is_some_and(|end| Instant::now() >= end) {
            return None;
        }
        let user = format!(
            "<issue>\n{issue}\n</issue>\n\n<solution_A>\n{a}\n</solution_A>\n\n<solution_B>\n{b}\n</solution_B>\n\nRate the correctness of each solution from 1 (wrong) to 10 (certainly correct). End your answer with exactly these two lines:\nRATING_A: <1-10>\nRATING_B: <1-10>"
        );
        let body = json!({
            "model": model,
            "messages": [{"role": "system", "content": SYSTEM_PROMPT}, {"role": "user", "content": user}],
            "max_tokens": JUDGE_MAX_TOKENS,
            "temperature": JUDGE_TEMPERATURE,
            "top_p": JUDGE_TOP_P,
            "seed": seed(issue) % (1 << 31),
        });
        let url = format!("{host}/v1/chat/completions");
        // A node with accounts refuses a model request without its bearer, and serves HTTPS signed
        // by its own CA: the client trusts that CA and carries the service key (AUTH §6, §13).
        let answer = on_runtime(until_window(deadline, async move {
            let home = crate::auth::ragon_home()?;
            // With a sign-in or a key only the proven primary is asked. A plain server binds nothing.
            let (bound, peer) = judge_peer(&home, &url).await?;
            let response = match peer {
                Some(peer) => {
                    let mut request = peer.request(reqwest::Method::POST, "/v1/chat/completions").ok()?
                        .timeout(JUDGE_TIMEOUT)
                        .header(crate::request_class::HEADER, crate::request_class::BACKGROUND);
                    if peer.info().accounts {
                        request = request.bearer_auth(peer.bearer(&home)?);
                    }
                    request.json(&body).send().await.ok()?
                }
                None if bound => return None,
                None => {
                    let (client, request) = judge_request(&url, None, &body).ok()?;
                    client.execute(request).await.ok()?
                }
            };
            judge_reply(response).await?["choices"][0]["message"]["content"].as_str().map(str::to_owned)
        }));
        let rated = answer.as_deref().and_then(ratings);
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&log) {
            let entry = json!({"answer": answer, "ratings": rated.map(|(a, b)| [a, b])});
            let _ = writeln!(file, "{entry}");
        }
        rated
    }))
}

/// One judge request: `body` to `url` with `bearer` when there is one; the reply's text, None on
/// any fault (a refusal included: the comparison then counts as a tie).
#[cfg(test)]
pub(crate) fn ask_judge(url: String, bearer: Option<String>, body: Value) -> Option<String> {
    on_runtime(async move {
        let (client, request) = judge_request(&url, bearer, &body).ok()?;
        let reply = judge_reply(client.execute(request).await.ok()?).await?;
        reply["choices"][0]["message"]["content"].as_str().map(str::to_string)
    })
}

fn judge_request(
    url: &str,
    bearer: Option<String>,
    body: &Value,
) -> reqwest::Result<(reqwest::Client, reqwest::Request)> {
    let bearer = bearer.filter(|_| {
        reqwest::Url::parse(url).is_ok_and(|url| {
            url.scheme() == "https"
                || (url.scheme() == "http"
                    && url.host_str().is_some_and(|host| {
                        host.eq_ignore_ascii_case("localhost")
                            || host.trim_matches(['[', ']']).parse::<std::net::IpAddr>()
                                .is_ok_and(|ip| ip.is_loopback())
                    }))
        })
    });
    let mut builder = crate::proxy::direct_client_builder(JUDGE_TIMEOUT);
    // Keep an authenticated request on the original endpoint, including on redirects.
    if bearer.is_some() {
        builder = builder.redirect(reqwest::redirect::Policy::none());
    }
    let client = builder.build()?;
    // Part of the night: after the requests of people, as the attempts' are.
    let mut request =
        client.post(url).header(crate::request_class::HEADER, crate::request_class::BACKGROUND).json(body);
    if let Some(bearer) = bearer {
        request = request.bearer_auth(bearer);
    }
    Ok((client, request.build()?))
}

/// Reads at most one judge reply's byte budget before parsing the JSON envelope.
async fn judge_reply(response: reqwest::Response) -> Option<Value> {
    let mut response = response.error_for_status().ok()?;
    if response.content_length().is_some_and(|length| length > MAX_JUDGE_REPLY_BYTES as u64) {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > MAX_JUDGE_REPLY_BYTES - body.len() {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).ok()
}

async fn until_window<T>(deadline: Option<Instant>, future: impl std::future::Future<Output = Option<T>>) -> Option<T> {
    match deadline {
        Some(end) => tokio::time::timeout_at(end.into(), future).await.ok().flatten(),
        None => future.await,
    }
}

/// Runs a future to its end on a runtime of its own, in a thread of its own: `ragon` itself
/// already runs on one, which cannot be blocked on from inside.
fn on_runtime<T: Send + 'static>(future: impl std::future::Future<Output = Option<T>> + Send + 'static) -> Option<T> {
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?
            .block_on(future)
    })
    .join()
    .ok()
    .flatten()
}

/// Commits the chosen attempt in its worktree as `night: <first line>`, removes the worktree and
/// renames its branch `night/<id>`. Returns the branch. A remote task is committed as the author
/// its sender named (`NightShiftRemote.accept` records it): the node's service has no identity.
fn commit(task: &Value, attempt: &Attempt, remote: bool) -> Result<String, String> {
    let repo = PathBuf::from(night::text(task, "repo"));
    let first: String = night::text(task, "task").trim().lines().next().unwrap_or("task").chars().take(72).collect();
    let message = format!("night: {first}");
    let mut args = Vec::new();
    let (name, email);
    if remote {
        let author = &task["author"];
        name = format!("user.name={}", author["name"].as_str().filter(|s| !s.is_empty()).unwrap_or("Ragon Night Shift"));
        email = format!("user.email={}", author["email"].as_str().filter(|s| !s.is_empty()).unwrap_or("ragon-night@localhost"));
        args.extend(["-c", name.as_str(), "-c", email.as_str()]);
    }
    args.extend(["commit", "-q", "--no-verify", "-m", message.as_str()]);
    git_checked(&attempt.worktree, &args)?;
    let branch = format!("night/{}", night::text(task, "id"));
    remove_checkout(&repo, &attempt.worktree);
    git_checked(&repo, &["branch", "-M", &attempt.branch, &branch])?;
    Ok(branch)
}

fn discard(dir: &Path, task: &Value, attempt: &Attempt) {
    remove_worktree(dir, &night::text(task, "id"), &PathBuf::from(night::text(task, "repo")), &attempt.worktree, &attempt.branch);
}

/// Keeps the commits that would go with an attempt's branch and checkout, those the agent made
/// itself: under `refs/ragon/snapshots/night-<attempt>`, or `…-2` and so on, and notes the ref in the
/// task's history. False when a commit could not be kept: then nothing is to be removed.
fn keep_commits(dir: &Path, id: &str, repo: &Path, worktree: &Path, branch: &str) -> bool {
    let base = night::read_task(&dir.join("tasks").join(format!("{id}.json"))).map(|task| night::text(&task, "base")).unwrap_or_default();
    let tip = git(repo, &["for-each-ref", "--format=%(objectname)", &format!("refs/heads/{branch}")]).unwrap_or_default();
    // Only of this checkout: in a folder that is no checkout, Git would answer for one around it.
    let head = worktree.join(".git").exists().then(|| git(worktree, &["rev-parse", "--verify", "--quiet", "HEAD"])).flatten();
    let mut commits: Vec<String> = Vec::new();
    for commit in [tip, head.unwrap_or_default()] {
        if !commit.is_empty() && !commits.contains(&commit) {
            commits.push(commit);
        }
    }
    let mut kept = true;
    for commit in commits {
        // Empty: the base, a tag or a branch that is not a night run's or a session's has it too.
        let mut args = vec!["rev-list", "--ignore-missing", "-n1", commit.as_str(), "--not"];
        args.extend((!base.is_empty()).then_some(base.as_str()));
        args.extend(["--exclude=night/*", "--exclude=ragon/*", "--branches", "--tags", "--remotes"]);
        if git(repo, &args).is_some_and(|own| own.is_empty()) {
            continue;
        }
        let first = format!("refs/ragon/snapshots/night-{}", branch.trim_start_matches("night/"));
        let (mut reference, mut number) = (first.clone(), 1);
        while git(repo, &["rev-parse", "--verify", "--quiet", &reference]).is_some_and(|earlier| earlier != commit) {
            number += 1;
            reference = format!("{first}-{number}");
        }
        let held = git(repo, &["rev-parse", "--verify", "--quiet", &reference]).is_some()
            || git(repo, &["update-ref", &reference, &commit, ""]).is_some();
        kept &= held;
        let note = if held {
            format!("the agent's own commits are kept as {reference} (git log {reference})")
        } else {
            format!("{branch} is not removed: its commit {commit} could not be kept as {reference}")
        };
        let _ = night::update_task(dir, id, |task| {
            let status = night::text(task, "status");
            night::set_status(task, &status, Some(&note));
            Ok(())
        });
    }
    kept
}

fn remove_worktree(dir: &Path, id: &str, repo: &Path, worktree: &Path, branch: &str) {
    if !keep_commits(dir, id, repo, worktree, branch) {
        return;
    }
    remove_checkout(repo, worktree);
    let _ = git(repo, &["branch", "-D", branch]);
}

/// Removes one worktree and git's entry for it. Not with `git worktree prune`, which drops the git data of
/// every worktree of the repository whose folder is elsewhere. The second call clears the entry of a
/// checkout that git refused to remove, one with a broken `.git` for one.
fn remove_checkout(repo: &Path, worktree: &Path) {
    let text = worktree.to_string_lossy().into_owned();
    let _ = git(repo, &["worktree", "remove", "--force", &text]);
    let _ = std::fs::remove_dir_all(worktree);
    let _ = git(repo, &["worktree", "remove", "--force", &text]);
}

/// A task none of whose attempts left a change: stalled, then no-change (a time-out counts as
/// one), then failed.
fn no_candidate(dir: &Path, task: &Value, n: u32, attempts: &[Attempt], cut_short: bool) -> Value {
    let has = |status: &str| attempts.iter().any(|a| a.status == status);
    let status = if cut_short {
        "interrupted"
    } else if has("stalled") {
        "stalled"
    } else if has("no-change") || has("timed-out") {
        "no-change"
    } else {
        "failed"
    };
    let last = attempts.iter().rev().find(|a| !a.last_message.is_empty());
    let best = best_of_record(dir, task, n, attempts, None, cut_short);
    let result = json!({
        "attempts": attempts.len(),
        "nudges": attempts.iter().map(|a| a.nudges).sum::<u32>(),
        "wall_s": attempts.iter().map(|a| a.wall_s).sum::<u64>(),
        "last_message": last.map(|a| a.last_message.clone()).unwrap_or_default(),
        "best_of": best,
    });
    transition(dir, &night::text(task, "id"), status, |task| task["result"] = result)
}

fn attempt_result(attempt: &Attempt) -> Value {
    let mut result = json!({
        "worktree": attempt.worktree.to_string_lossy(),
        "wall_s": attempt.wall_s,
        "nudges": attempt.nudges,
        "last_message": attempt.last_message,
    });
    if !attempt.test_command.is_empty() {
        result["test_command"] = json!(attempt.test_command);
        result["test_source"] = json!("task");
        result["test_result"] = json!(attempt.test_result.clone().unwrap_or_else(|| "untested".to_string()));
        result["test_tail"] = json!(attempt.test_tail);
    }
    if attempt.timed_out {
        result["timed_out"] = json!(true);
    }
    result
}

/// `result.best_of`, as `NightShiftBestOfN._record` writes it.
fn best_of_record(dir: &Path, task: &Value, n: u32, attempts: &[Attempt], choice: Option<&Choice>, cut_short: bool) -> Value {
    let entries: Vec<Value> = attempts
        .iter()
        .map(|a| {
            let mut entry = json!({"attempt": a.k, "status": a.status, "wall_s": a.wall_s, "log": a.log.to_string_lossy()});
            if let Some(result) = &a.test_result {
                entry["test_result"] = json!(result);
            }
            if let Some(diff) = &a.diff {
                entry["diff"] = json!(diff.to_string_lossy());
            }
            // The chosen attempt that could not be committed keeps its checkout on purpose.
            if a.worktree.exists() && choice.is_none_or(|c| c.chosen != a.k) {
                entry["cleanup_pending"] = json!(a.worktree.to_string_lossy());
            }
            if let Some(log) = &a.test_log {
                entry["test_log"] = json!(log.to_string_lossy());
            }
            if a.timed_out {
                entry["timed_out"] = json!(true);
            }
            if let Some(hint) = &a.hint {
                entry["hint"] = json!(hint);
            }
            if let Some(changes) = a.diff_stat.lines().last() {
                entry["changes"] = json!(changes.trim());
            }
            entry
        })
        .collect();
    let mut record = json!({
        "n": n,
        "ran": attempts.len(),
        "chosen": choice.map(|c| c.chosen),
        "stage": choice.map_or("none".to_string(), |c| c.stage.clone()),
        "points": choice.map_or_else(|| json!({}), |c| {
            c.points.iter().map(|(k, p)| (format!("a{k}"), json!(p))).collect::<serde_json::Map<_, _>>().into()
        }),
        "survivors": choice.map_or_else(Vec::new, |c| c.survivors.iter().map(|k| format!("a{k}")).collect()),
        "judge_calls": choice.map_or(0, |c| c.judge_calls),
        "judge_errors": choice.map_or(0, |c| c.judge_errors),
        "test_command": night::text(task, "test"),
        "attempts": entries,
    });
    if choice.is_some_and(|c| c.judge_calls > 0) {
        record["judge_log"] = json!(dir.join("logs").join("judge.jsonl").to_string_lossy());
    }
    if cut_short {
        record["why"] = json!("the node's Night Shift window closed");
    } else if (attempts.len() as u32) < n {
        record["why"] = json!("the task was cancelled");
    }
    if let Some(choice) = choice {
        record["reason"] = json!(reason(choice, attempts.len(), !night::text(task, "test").is_empty()));
    }
    record
}

/// One sentence on why the chosen attempt won (`NightShiftBestOfN.reason`).
fn reason(choice: &Choice, ran: usize, tested: bool) -> String {
    let c = choice.chosen;
    let list = |ks: &[u32]| ks.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
    let mut sentence = match choice.stage.as_str() {
        "only candidate" => format!("attempt {c} was the only one that left a change"),
        "regression filter" => format!(
            "attempt {c} was the only one the regression filter kept: the other attempts' tests failed or ran out of time"
        ),
        "judge, all broke" => {
            format!("every attempt's tests failed, so the judge compared all {ran} in pairs and gave attempt {c} the most points")
        }
        "judge" if !tested => format!(
            "no test command, so the judge alone decided: it compared all {ran} attempts in pairs and gave attempt {c} the most points"
        ),
        "judge" => format!(
            "the judge compared the attempts the regression filter kept ({}) in pairs and gave attempt {c} the most points",
            list(&choice.survivors)
        ),
        _ => format!("no model server answered to judge the attempts, so the tie-break chose attempt {c}"),
    };
    if choice.top.len() > 1 && choice.stage != NO_JUDGE {
        sentence += &format!("; attempts {} tied at the top, and the tie went to {c}", list(&choice.top));
    }
    sentence
}

/// Writes `reports/<date>.md` (numbered `-2`, `-3`… when one exists), in the Python runner's format.
fn write_report(dir: &Path, started: chrono::DateTime<chrono::Local>, tasks: &[Value]) -> Result<PathBuf, String> {
    let reports = dir.join("reports");
    std::fs::create_dir_all(&reports).map_err(|error| error.to_string())?;
    let date = started.format("%Y-%m-%d").to_string();
    let mut path = reports.join(format!("{date}.md"));
    let mut counter = 2;
    while path.exists() {
        path = reports.join(format!("{date}-{counter}.md"));
        counter += 1;
    }
    std::fs::write(&path, render(started, tasks)).map_err(|error| error.to_string())?;
    Ok(path)
}

/// The report's status for a task whose last status write failed. Never written to the queue.
const UNRECORDED: &str = "not recorded";

const VERDICTS: &[(&str, &str)] = &[
    ("done", "finished, its changes are on a branch"),
    ("no-change", "ran and changed nothing"),
    ("stalled", "stopped before it finished"),
    ("failed", "failed"),
    ("interrupted", "cut off by the end of the window"),
    ("cancelled", "cancelled"),
    (UNRECORDED, "its last status could not be written to the queue"),
];

const STAGE_WORDS: &[(&str, &str)] = &[
    ("only candidate", "only one attempt left a change, so there was nothing to compare"),
    ("regression filter", "the tests removed every other attempt"),
    ("judge", "the judge compared the attempts that passed the tests"),
    ("judge, all broke", "every attempt failed the tests, so the judge compared them all"),
];

fn render(started: chrono::DateTime<chrono::Local>, tasks: &[Value]) -> String {
    let mut lines = vec![
        format!("# Night Shift — {}", started.format("%Y-%m-%d")),
        String::new(),
        format!("Run started {}, finished {}.", started.format("%H:%M"), chrono::Local::now().format("%H:%M")),
        String::new(),
    ];
    let status = |task: &Value| night::text(task, "status");
    let mut counts = Vec::new();
    for (name, _) in VERDICTS {
        let n = tasks.iter().filter(|task| status(task) == *name).count();
        if n > 0 {
            counts.push(format!("{n} {name}"));
        }
    }
    lines.extend(["## Summary".to_string(), String::new(), counts.join(", "), String::new()]);
    let group = |task: &Value| {
        if status(task) == "done" && !task["result"]["branch"].is_null() {
            "ready to apply"
        } else if ["no-change", "cancelled"].contains(&status(task).as_str()) {
            "nothing to do"
        } else {
            "needs a look"
        }
    };
    for wanted in ["ready to apply", "needs a look", "nothing to do"] {
        for task in tasks.iter().filter(|task| group(task) == wanted) {
            let first: String = first_line(task).chars().take(100).collect();
            let verb = if wanted == "ready to apply" { "apply" } else { "show" };
            let id = night::text(task, "id");
            lines.push(format!("- {id} ({wanted}): {first} — {}; `ragon night {verb} {id}`", verdict(&status(task))));
        }
    }
    lines.push(String::new());
    let mut repos: Vec<String> = Vec::new();
    for task in tasks {
        let repo = night::text(task, "repo");
        if !repos.contains(&repo) {
            repos.push(repo);
        }
    }
    for repo in &repos {
        lines.extend([format!("## {repo}"), String::new()]);
        for task in tasks.iter().filter(|task| night::text(task, "repo") == *repo) {
            lines.extend(task_block(task));
            lines.push(String::new());
        }
    }
    lines.extend(["## Review".to_string(), String::new()]);
    let branches: Vec<&Value> = tasks.iter().filter(|task| task["result"]["branch"].is_string()).collect();
    for task in &branches {
        let base: String = night::text(task, "base").chars().take(12).collect();
        lines.push(format!(
            "- `git -C {} diff {base}..{}`",
            night::text(task, "repo"),
            task["result"]["branch"].as_str().unwrap_or_default()
        ));
    }
    if branches.is_empty() {
        lines.push("- No branch to review.".to_string());
    } else {
        lines.push(
            "- Nothing was merged into your checkout. `ragon night apply <id>` (or `/night apply <id>`), run in the repository, \
             brings a task's changes there as uncommitted changes; it refuses, changing nothing, if they conflict with yours."
                .to_string(),
        );
    }
    lines.push("- `git worktree list` shows the worktrees kept for interrupted tasks.".to_string());
    let text: String = lines.join("\n").chars().filter(|c| !c.is_control() || matches!(c, '\t' | '\n')).collect();
    text.trim_end().to_string() + "\n"
}

fn first_line(task: &Value) -> String {
    night::text(task, "task").trim().lines().next().unwrap_or_default().to_string()
}

fn verdict(status: &str) -> String {
    VERDICTS
        .iter()
        .find(|(name, _)| *name == status)
        .map_or_else(|| format!("status {status}"), |(_, words)| words.to_string())
}

fn minutes(seconds: Option<u64>) -> String {
    match seconds {
        None => "—".to_string(),
        Some(s) if s >= 60 => format!("{} min {} s", s / 60, s % 60),
        Some(s) => format!("{s} s"),
    }
}

fn task_block(task: &Value) -> Vec<String> {
    let result = &task["result"];
    let id = night::text(task, "id");
    let status = night::text(task, "status");
    let mut lines = vec![format!("### {id} — {status}"), String::new(), format!("- Task: {}", first_line(task))];
    let problem = task["unrecorded"].as_str();
    if let Some(problem) = problem {
        lines.push(format!("- Not recorded: {problem}"));
    }
    if let Some(branch) = result["branch"].as_str() {
        // `apply` reads the branch from the queue, which does not have it then.
        let apply = if problem.is_some() { String::new() } else { format!("; `ragon night apply {id}` brings it into your checkout") };
        lines.push(format!("- Branch: `{branch}`, not merged{apply}"));
    }
    if let Some(stat) = result["diff_stat"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!("- Changes: {}", stat.lines().last().unwrap_or_default().trim()));
    }
    if let Some(test) = result["test_command"].as_str() {
        lines.push(format!(
            "- Tests: `{test}` ({}): {}",
            result["test_source"].as_str().unwrap_or("?"),
            result["test_result"].as_str().unwrap_or("?")
        ));
    }
    lines.push(format!(
        "- Attempts: {}, nudges: {}, wall time: {}",
        result["attempts"].as_u64().or(task["attempts"].as_u64()).unwrap_or(0),
        result["nudges"].as_u64().unwrap_or(0),
        minutes(result["wall_s"].as_u64())
    ));
    if result["best_of"].is_object() {
        lines.extend(best_of_lines(&result["best_of"]));
    }
    if ["stalled", "failed", "interrupted"].contains(&status.as_str())
        && let Some(message) = result["last_message"].as_str().filter(|m| !m.is_empty())
    {
        let message: String = message.trim().replace('\n', " ").chars().take(400).collect();
        lines.push(format!("- Last message: {message}"));
    }
    lines
}

fn best_of_lines(best: &Value) -> Vec<String> {
    let n = best["n"].as_u64().map_or("?".to_string(), |n| n.to_string());
    let mut ran = format!("{} of {n} attempts ran", best["ran"].as_u64().unwrap_or(0));
    if let Some(why) = best["why"].as_str() {
        ran += &format!(" ({why})");
    }
    let chosen = best["chosen"].as_u64();
    let mut lines = vec![match chosen {
        None => format!("- Best of {n}: {ran}; none chosen"),
        Some(chosen) => {
            let points = best["points"].as_object().filter(|p| !p.is_empty()).map_or(String::new(), |points| {
                let parts: Vec<String> =
                    points.iter().map(|(key, value)| format!("{key} {:.2}", value.as_f64().unwrap_or(0.0))).collect();
                format!("; points {}", parts.join(", "))
            });
            format!("- Best of {n}: {ran}; chose attempt {chosen} by {}{points}", best["stage"].as_str().unwrap_or("?"))
        }
    }];
    if let Some(reason) = best["reason"].as_str() {
        let stage = best["stage"].as_str().unwrap_or_default();
        let tail = STAGE_WORDS
            .iter()
            .find(|(name, _)| *name == stage)
            .map_or(String::new(), |(_, words)| format!(" (deciding stage: {words})"));
        lines.push(format!("  - Why: {reason}{tail}"));
    }
    if let Some(calls) = best["judge_calls"].as_u64().filter(|c| *c > 0) {
        let errors = best["judge_errors"]
            .as_u64()
            .filter(|e| *e > 0)
            .map_or(String::new(), |e| format!(", {e} unreadable or failed"));
        let log = best["judge_log"].as_str().map_or(String::new(), |log| format!("; answers in `{log}`"));
        lines.push(format!("  - Judge: {calls} call(s){errors}{log}"));
    }
    for entry in best["attempts"].as_array().into_iter().flatten() {
        let mut parts = vec![entry["status"].as_str().unwrap_or("?").to_string()];
        if let Some(changes) = entry["changes"].as_str().filter(|c| !c.is_empty()) {
            parts.push(changes.to_string());
        }
        if let Some(result) = entry["test_result"].as_str() {
            parts.push(format!("tests {result}"));
        }
        parts.push(minutes(entry["wall_s"].as_u64()));
        if entry["attempt"].as_u64() == chosen {
            parts.push("chosen: the branch".to_string());
        } else if let Some(diff) = entry["diff"].as_str() {
            parts.push(format!("diff `{diff}`"));
        }
        for (key, label) in [("log", "log"), ("test_log", "test log")] {
            if let Some(path) = entry[key].as_str() {
                parts.push(format!("{label} `{path}`"));
            }
        }
        if let Some(hint) = entry["hint"].as_str() {
            parts.push(format!("hint: {hint}"));
        }
        if let Some(path) = entry["cleanup_pending"].as_str() {
            parts.push(format!("its checkout `{path}` could not be removed (close what holds it, then delete the folder)"));
        }
        lines.push(format!("  - Attempt {}: {}", entry["attempt"], parts.join(", ")));
    }
    lines
}

/// Set for the whole process by a remote run (the Windows node's night runner, which runs nothing
/// else): its repositories are the job account's (it pushed them) and the node's service works them,
/// so git's ownership check is lifted there (`safe.directory=*`; safegit already keeps a repository's
/// config from running anything). A local run keeps the check.
static ANY_OWNER: AtomicBool = AtomicBool::new(false);

fn owner_args() -> Vec<&'static str> {
    if ANY_OWNER.load(Ordering::Relaxed) { vec!["-c", "safe.directory=*"] } else { Vec::new() }
}

/// `git` through `ragon_safegit`: the worktree's config and attributes cannot make it run the
/// agent's programs, and no hook runs.
fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    git_checked(cwd, args).ok()
}

fn git_checked(cwd: &Path, args: &[&str]) -> Result<String, String> {
    // As the Python runner's NO_HOOKS: the hooks are the agent's to write, and none runs on the host.
    let mut all = vec!["-c", "core.hooksPath=/dev/null", "-c", "commit.gpgSign=false"];
    all.extend(owner_args());
    all.extend_from_slice(args);
    let output = ragon_safegit::output(cwd, &all).map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim_end().to_string())
    } else {
        let error = String::from_utf8_lossy(&output.stderr);
        let detail = error.trim();
        if detail.is_empty() {
            Err(String::from_utf8_lossy(&output.stdout).trim().to_string())
        } else {
            Err(detail.to_string())
        }
    }
}

fn git_bytes(cwd: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut all = owner_args();
    all.extend_from_slice(args);
    let output = ragon_safegit::output(cwd, &all).ok()?;
    output.status.success().then_some(output.stdout)
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// The Job Object around an attempt (Windows): a memory cap on the whole tree, and the tree killed
/// when the handle closes, so a timed-out attempt leaves no process behind. Elsewhere a no-op: the
/// Python runner caps a task with a systemd scope.
mod job {
    use std::process::Child;

    #[cfg_attr(not(windows), allow(dead_code))]
    pub struct Job {
        #[cfg(windows)]
        handle: windows_sys::Win32::Foundation::HANDLE,
    }

    impl Job {
        #[cfg(not(windows))]
        pub fn cap(_child: &Child, _memory: u64) -> Option<Job> {
            None
        }

        /// Puts `child` in a new Job Object limited to `memory` bytes. None when Windows refuses;
        /// the attempt then runs uncapped, as it would on a host without the call.
        #[cfg(windows)]
        pub fn cap(child: &Child, memory: u64) -> Option<Job> {
            use std::os::windows::io::AsRawHandle as _;
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
            use windows_sys::Win32::System::JobObjects::CreateJobObjectW;
            use windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_JOB_MEMORY;
            use windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            use windows_sys::Win32::System::JobObjects::JOBOBJECT_EXTENDED_LIMIT_INFORMATION;
            use windows_sys::Win32::System::JobObjects::JobObjectExtendedLimitInformation;
            use windows_sys::Win32::System::JobObjects::SetInformationJobObject;
            // SAFETY: plain Win32 calls on handles this function owns, with a zeroed and fully
            // sized information block.
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle == 0 {
                    return None;
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                info.JobMemoryLimit = usize::try_from(memory).unwrap_or(usize::MAX);
                let set = SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&info).cast(),
                    u32::try_from(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).unwrap_or(0),
                );
                if set == 0 || AssignProcessToJobObject(handle, child.as_raw_handle() as isize) == 0 {
                    CloseHandle(handle);
                    return None;
                }
                Some(Job { handle })
            }
        }
    }

    #[cfg(windows)]
    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: the handle is this Job's own, closed once.
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(test)]
#[path = "night_run_tests.rs"]
mod tests;
