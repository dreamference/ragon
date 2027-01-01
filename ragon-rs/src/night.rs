//! Night Shift's queue and its `/night` command (specs/DREAMFERENCE_RAGON_NIGHT_SHIFT.md).
//!
//! Tasks are queued here during the day; `ragon-admin night run` (Python, beside host safety and
//! the model server's health checks) works through them overnight. The two share only the files
//! under `$CODEX_HOME/night/`:
//!
//! ```text
//! tasks/<id>.json   one task, replaced whole (write + rename) under tasks/<id>.lock
//! reports/<date>.md the morning report, one `## <repository>` section per repository
//! seen.json         when each repository's results were last announced at startup
//! ```
//!
//! Nothing here calls the model or starts a run, so `/night` answers at once, mid-turn included.
//! There is no network code: the model id recorded with a task comes from the catalog the launcher
//! already wrote.

use std::collections::BTreeMap;
use std::fs::File;
use std::fs::OpenOptions;
use std::path::Path;
use std::path::PathBuf;
#[cfg(test)]
use std::process::Command;

use ragon_node_locator::NodeRole;
use serde_json::Value;
use serde_json::json;

const USAGE: &str = "Usage: /night [list [--all]] | /night add [--test \"<cmd>\"] [--on <primary>] [--best-of N] <task> | /night retry <id> | /night show <id> | /night apply <id> [--attempt N] | /night drop <id> | /night send | /night report";

/// Statuses after which a task is finished for the night: the startup line counts them.
const FINISHED: &[&str] = &["done", "no-change", "stalled", "failed", "interrupted"];

/// The default window, as `ragon-admin night enable` installs it.
const DEFAULT_WINDOW: &str = "01:00-07:00";

/// What a `/night` line or `ragon night` command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    List,
    /// `list --all`: every repository's queue, grouped by repository.
    ListAll,
    /// Queues a stalled, failed, no-change, interrupted or cancelled task again as a new one.
    Retry(String),
    /// `on`: the primary, whose own runner works a client's task (specs/DREAMFERENCE_RAGON_NODE.md §13.3).
    /// `best_of`: the task's own attempt count, which outranks `[night] best_of`
    /// (specs/DREAMFERENCE_RAGON_NIGHT_SHIFT.md §11.9); None leaves it to the table.
    Add { test: Option<String>, on: Option<String>, best_of: Option<u32>, task: String },
    Show(String),
    /// Brings a finished task's branch into the checkout it is asked from, as uncommitted changes
    /// (specs/DREAMFERENCE_RAGON_NIGHT_SHIFT.md §11.10).
    Apply(String),
    /// `apply <id> --attempt N`: one kept attempt's diff (`logs/<id>-aN.diff`), all or nothing.
    ApplyAttempt(String, u32),
    Drop(String),
    /// Hands over what is queued for a node and collects what a node holds (a client's
    /// sender, night_send.rs).
    Send,
    Report,
    Usage(String),
}

impl Request {
    /// Parses what follows `/night` in the TUI. The task is everything after the options,
    /// verbatim, so its punctuation and line breaks survive.
    pub fn from_line(line: &str) -> Request {
        let line = line.trim();
        let (verb, rest) = match line.split_once(char::is_whitespace) {
            Some((verb, rest)) => (verb, rest.trim_start()),
            None => (line, ""),
        };
        match verb {
            "" | "list" | "status" if rest.is_empty() => Request::List,
            "list" if rest == "--all" => Request::ListAll,
            "report" if rest.is_empty() => Request::Report,
            "send" if rest.is_empty() => Request::Send,
            "apply" if rest.split_whitespace().count() == 3 => match rest.split_whitespace().collect::<Vec<_>>().as_slice() {
                [id, "--attempt", k] => match k.parse::<u32>() {
                    Ok(k) if k > 0 => Request::ApplyAttempt(id.to_string(), k),
                    _ => Request::Usage("--attempt needs an attempt number, 1 or more".to_string()),
                },
                _ => Request::Usage(USAGE.to_string()),
            },
            "show" | "apply" | "drop" | "retry" => match rest.split_whitespace().collect::<Vec<_>>().as_slice() {
                [id] if verb == "show" => Request::Show(id.to_string()),
                [id] if verb == "apply" => Request::Apply(id.to_string()),
                [id] if verb == "retry" => Request::Retry(id.to_string()),
                [id] => Request::Drop(id.to_string()),
                _ => Request::Usage(USAGE.to_string()),
            },
            "add" => match take_add_options(rest) {
                Ok((test, on, best_of, task)) => add_request(test, on, best_of, task, "/night add <task>"),
                Err(error) => Request::Usage(error),
            },
            _ => Request::Usage(USAGE.to_string()),
        }
    }

    /// Parses `ragon night …`, whose words the shell has already split.
    pub fn from_args(args: &[String]) -> Request {
        match args.first().map(String::as_str) {
            Some("add") => {
                let mut rest = &args[1..];
                let mut test = None;
                let mut on = None;
                let mut best_of = None;
                while let Some(first) = rest.first() {
                    if first == "--" {
                        // What follows is the task, even when it starts like an option.
                        rest = &rest[1..];
                        break;
                    }
                    let (option, inline) = match first.split_once('=') {
                        Some((option, value)) => (option, Some(value.to_string())),
                        None => (first.as_str(), None),
                    };
                    if !matches!(option, "--test" | "--on" | "--best-of") {
                        break;
                    }
                    let (value, used) = match inline {
                        Some(value) => (value, 1),
                        None => match rest.get(1) {
                            Some(value) => (value.clone(), 2),
                            None => return Request::Usage(format!("{option} needs a value")),
                        },
                    };
                    if option == "--test" {
                        test = Some(value);
                    } else if option == "--best-of" {
                        match attempt_count(&value) {
                            Ok(count) => best_of = Some(count),
                            Err(error) => return Request::Usage(error),
                        }
                    } else {
                        match node_name(&value) {
                            Ok(name) => on = Some(name),
                            Err(error) => return Request::Usage(error),
                        }
                    }
                    rest = &rest[used..];
                }
                add_request(test, on, best_of, &rest.join(" "), "ragon night add <task>")
            }
            _ => Request::from_line(&args.join(" ")),
        }
    }
}

/// The `Add` request for parsed options and task text, or why there is none: an empty task, or
/// `--best-of` with `--on`, since the node that works a handed-over task runs it once
/// (specs/DREAMFERENCE_RAGON_NIGHT_SHIFT.md §11.9) and the count would be silently dropped.
fn add_request(test: Option<String>, on: Option<String>, best_of: Option<u32>, task: &str, form: &str) -> Request {
    let task = task.trim();
    if task.is_empty() {
        return Request::Usage(format!("Nothing to queue: {form}"));
    }
    if let (Some(node), Some(_)) = (&on, best_of) {
        return Request::Usage(format!(
            "--best-of applies to a task run here: {node} works a task sent to it once. \
             Queue it on {node} itself to ask for more attempts."
        ));
    }
    Request::Add { test, on, best_of, task: task.to_string() }
}

/// Splits the leading `--test`, `--on` and `--best-of` options, in any order, off `rest`.
fn take_add_options(mut rest: &str) -> Result<(Option<String>, Option<String>, Option<u32>, &str), String> {
    let mut test = None;
    let mut on = None;
    let mut best_of = None;
    loop {
        rest = rest.trim_start();
        let (found, after) = take_test_option(rest)?;
        if found.is_some() {
            test = found;
            rest = after;
            continue;
        }
        let (found, after) = take_on_option(rest)?;
        if found.is_some() {
            on = found;
            rest = after;
            continue;
        }
        let (found, after) = take_best_of_option(rest)?;
        if found.is_some() {
            best_of = found;
            rest = after;
            continue;
        }
        return Ok((test, on, best_of, rest));
    }
}

/// Splits a leading `--best-of N` (or `--best-of=N`) off `rest`.
fn take_best_of_option(rest: &str) -> Result<(Option<u32>, &str), String> {
    let Some(after) = rest.strip_prefix("--best-of") else {
        return Ok((None, rest));
    };
    // A task may begin with a word such as `--best-offer`: only the option proper is taken.
    if !after.is_empty() && !after.starts_with(|next: char| next == '=' || next.is_whitespace()) {
        return Ok((None, rest));
    }
    let after = after.strip_prefix('=').unwrap_or(after).trim_start();
    let end = after.find(char::is_whitespace).unwrap_or(after.len());
    Ok((Some(attempt_count(&after[..end])?), &after[end..]))
}

/// The attempt count `--best-of` was given: a whole number from 1. `1` is meaningful, a single
/// attempt even where `[night] best_of` asks for more.
fn attempt_count(value: &str) -> Result<u32, String> {
    match value.parse::<u32>() {
        Ok(count) if count >= 1 => Ok(count),
        _ if value.is_empty() => Err("--best-of needs a number of attempts".to_string()),
        _ => Err(format!("--best-of: {value:?} is not a number of attempts (1 or more)")),
    }
}

/// Splits a leading `--on <node>` (or `--on=<node>`) off `rest`.
fn take_on_option(rest: &str) -> Result<(Option<String>, &str), String> {
    let Some(after) = rest.strip_prefix("--on") else {
        return Ok((None, rest));
    };
    // A task may begin with a word such as `--only`: only the option proper is taken.
    if !after.is_empty() && !after.starts_with(|next: char| next == '=' || next.is_whitespace()) {
        return Ok((None, rest));
    }
    let after = after.strip_prefix('=').unwrap_or(after).trim_start();
    let end = after.find(char::is_whitespace).unwrap_or(after.len());
    Ok((Some(node_name(&after[..end])?), &after[end..]))
}

/// A node's name as `ragon-admin node list` shows it: a host name, not a path or an option.
fn node_name(name: &str) -> Result<String, String> {
    let valid = !name.is_empty()
        && name.len() <= 63
        && name.chars().next().is_some_and(|first| first.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if valid {
        Ok(name.to_string())
    } else if name.is_empty() {
        Err("--on needs a node's name (see ragon-admin node list)".to_string())
    } else {
        Err(format!("--on: {name:?} is not a node's name"))
    }
}

/// Splits a leading `--test "<cmd>"` (or `--test=<cmd>`, or an unquoted single word) off `rest`.
fn take_test_option(rest: &str) -> Result<(Option<String>, &str), String> {
    let Some(after) = rest.strip_prefix("--test") else {
        return Ok((None, rest));
    };
    // A task may itself begin with a word such as `--tests`: only the option proper is taken.
    if !after.is_empty() && !after.starts_with(|next: char| next == '=' || next.is_whitespace()) {
        return Ok((None, rest));
    }
    let after = after.strip_prefix('=').unwrap_or(after).trim_start();
    let mut chars = after.char_indices();
    match chars.next() {
        Some((_, quote @ ('"' | '\''))) => match after[1..].find(quote) {
            Some(end) => Ok((Some(after[1..1 + end].to_string()), &after[end + 2..])),
            None => Err(format!("--test: no closing {quote}")),
        },
        Some(_) => {
            let end = after.find(char::is_whitespace).unwrap_or(after.len());
            Ok((Some(after[..end].to_string()), &after[end..]))
        }
        None => Err("--test needs a command".to_string()),
    }
}

/// `$CODEX_HOME/night`, i.e. `~/.ragon/night` unless `CODEX_HOME` says otherwise.
pub fn night_dir() -> Option<PathBuf> {
    let home = codex_utils_home_dir::find_codex_home().ok()?;
    Some(home.as_path().join("night"))
}

/// Runs `/night [args]` from the TUI and returns the lines to print.
pub fn command(args: &str, cwd: &Path) -> Vec<String> {
    // The session waits for this answer, so the primary's name is not looked for on the network.
    if let Some(refusal) = client_refusal(&Request::from_line(args), runner_present(), &known_name) {
        return vec![refusal];
    }
    match night_dir() {
        Some(dir) => run_as_client(&dir, Request::from_line(args), cwd).0,
        None => vec!["Night Shift: could not resolve CODEX_HOME".to_string()],
    }
}

/// Runs `ragon night …` from a shell, for scripts and cron. Returns the exit code.
pub fn run_cli(args: &[String]) -> i32 {
    // The Windows node's service half: its own queue, not this user's (night_node.rs).
    if args.first().is_some_and(|verb| verb == "node") {
        return crate::night_node::run_cli(&args[1..]);
    }
    let Some(dir) = night_dir() else {
        eprintln!("Night Shift: could not resolve CODEX_HOME");
        return 1;
    };
    if args.first().is_some_and(|verb| verb == "run") {
        return crate::night_run::run_cli(&dir, &args[1..]);
    }
    if args.len() == 1 && args[0] == "queue-due-templates" {
        return match queue_due_templates(&dir, None) {
            Ok(notes) => {
                for note in notes {
                    println!("{note}");
                }
                0
            }
            Err(err) => {
                eprintln!("{err}");
                1
            }
        };
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let request = Request::from_args(args);
    if let Some(refusal) = client_refusal(&request, runner_present(), &primary_name) {
        println!("{refusal}");
        return 1;
    }
    let usage = matches!(request, Request::Usage(_));
    let (lines, missing_task) = run_as_client(&dir, request, &cwd);
    for line in lines {
        println!("{line}");
    }
    if usage { 2 } else { i32::from(missing_task) }
}

/// Shares template dispatch between the manual runners and the automation scheduler.
pub(crate) fn queue_due_templates(dir: &Path, repo: Option<&Path>) -> Result<Vec<String>, String> {
    use ragon_automations_sched::host::{HostMachine, home_dir};

    if !runner_present() {
        return Ok(Vec::new());
    }
    let codex_home = dir.parent().ok_or("could not resolve CODEX_HOME")?;
    let home = home_dir().ok_or("could not resolve the user home")?;
    let ragon = std::env::current_exe().map_err(|err| err.to_string())?;
    HostMachine::new(&home, codex_home).with_ragon_bin(ragon).queue_due_night_templates(repo)
}

/// `line` without control characters but tab and newline. The report and a task's record carry
/// what the agent and the judge wrote, and an ESC printed to the terminal starts a sequence that can
/// set the clipboard (OSC 52), hide text or retitle the window.
fn printable(line: &str) -> String {
    line.chars()
        .filter(|c| !c.is_control() || matches!(c, '\t' | '\n'))
        .collect()
}

/// Why a task cannot be queued on this machine, if it cannot: the runner is `ragon-admin night
/// run`, which exists only on a node, so on a client a queued task would wait for a night that
/// never comes (specs/DREAMFERENCE_RAGON_NODE.md §10). Reading the queue is not refused. A task
/// for `--on <node>` is let through on a client without ragon-admin, whose launcher hands it over itself
/// (night_send.rs); elsewhere the sender is `ragon-admin night run` (§13.3) and the answer names it.
/// `name` gives the name of the node with an id.
pub fn client_refusal(request: &Request, is_node: bool, name: &dyn Fn(&str) -> String) -> Option<String> {
    let role = ragon_node_locator::home_dir().map_or(NodeRole::Single, |home| ragon_node_locator::node_role(&home));
    role_refusal(request, &role, name)
        .or_else(|| client_refusal_for(request, is_node, crate::night_send::is_sender(is_node)))
}

/// Why this machine's role takes no such task: the primary sends none to a node, and a node takes
/// no new one at all, whatever node it names. What a node holds still runs, and can be read.
fn role_refusal(request: &Request, role: &NodeRole, name: &dyn Fn(&str) -> String) -> Option<String> {
    match (role, request) {
        (NodeRole::Primary, Request::Add { on: Some(node), .. }) => Some(node_refusal(node)),
        (NodeRole::Secondary { primary_id }, Request::Add { .. } | Request::Retry(_)) => {
            let refusal = crate::night_node::node_refused(&name(primary_id));
            Some(format!("Night Shift: {refusal}."))
        }
        _ => None,
    }
}

/// The name of the node `id` as it announces itself on the network (up to 2 s), else [`known_name`].
pub(crate) fn primary_name(id: &str) -> String {
    crate::chat::browse_primary_name(id).unwrap_or_else(|| known_name(id))
}

/// The name of the node `id` when this machine remembers that node, else its short id.
fn known_name(id: &str) -> String {
    ragon_node_locator::remembered()
        .filter(|node| node.node == id && !node.name.is_empty())
        .map_or_else(|| ragon_node_locator::short_node_id(id), |node| node.name)
}

/// Why the primary takes no `--on`: its nodes compute the model and run no task.
fn node_refusal(node: &str) -> String {
    format!(
        "A Night Shift task cannot run on {node}: nodes only compute the model, and every task runs on the \
         primary, this machine. Queue it without --on."
    )
}

/// [`client_refusal`], with whether this launcher is the sender given (a client without ragon-admin).
pub fn client_refusal_for(request: &Request, is_node: bool, sender: bool) -> Option<String> {
    if is_node {
        return None;
    }
    match request {
        Request::Add { on: Some(_), .. } if sender => None,
        Request::Add { on: Some(node), .. } => Some(format!(
            "Handing a task to {node} needs Night Shift's sender, `ragon-admin night run`, which this machine \
             does not have. Queue it with `ragon night add --on {node}` from a Linux or macOS client \
             where ragon-admin is installed."
        )),
        Request::Add { .. } | Request::Retry(_) => Some(
            "Night Shift runs on a Ragon node, and this machine is a client: nothing here would run the task. \
             Queue it on the node, in a checkout of the repository there."
                .to_string(),
        ),
        _ => None,
    }
}

/// Whether this machine can run a night: it is a node, or the Python half that holds the runner
/// is installed (a node that has not loaded a model since the split has no node id yet).
pub(crate) fn runner_present() -> bool {
    ragon_node_locator::is_node()
        || ragon_node_locator::home_dir().is_some_and(|home| home.join(".local/bin/ragon-admin").exists())
}

/// [`run`], and on a client without ragon-admin the sender's part (night_send.rs): a task queued
/// `--on <node>` is handed over at once, and `/night list` and `/night show` first ask the nodes
/// about what they hold.
fn run_as_client(dir: &Path, request: Request, cwd: &Path) -> (Vec<String>, bool) {
    if !crate::night_send::is_sender(runner_present()) {
        return command_output(lines(dir, request, cwd));
    }
    let repo = repo_root(cwd);
    let mut before = Vec::new();
    if let (Some(repo), Request::List | Request::Show(_)) = (&repo, &request) {
        before = crate::night_send::refresh(dir, repo);
    }
    let for_a_node = matches!(&request, Request::Add { on: Some(_), .. });
    let (mut lines, missing_task) = command_output(lines(dir, request, cwd));
    let id = lines.first().and_then(|line| line.strip_prefix("Queued ")).and_then(|rest| rest.split_whitespace().next()).map(str::to_string);
    if let (true, Some(repo), Some(id)) = (for_a_node, &repo, id) {
        lines.extend(crate::night_send::after_add(dir, repo, &id));
    }
    before.extend(lines);
    (before.iter().map(|line| printable(line)).collect(), missing_task)
}

/// Does what `request` asks, in queue directory `dir`, for the repository containing `cwd`. Every
/// line is `printable`: the shell form prints it, and the TUI's history writes a line's text to the
/// terminal as it is.
pub fn run(dir: &Path, request: Request, cwd: &Path) -> Vec<String> {
    command_output(lines(dir, request, cwd)).0
}

fn command_output(result: Result<Vec<String>, String>) -> (Vec<String>, bool) {
    match result {
        Ok(lines) => (lines.iter().map(|line| printable(line)).collect(), false),
        Err(missing_task) => (vec![printable(&missing_task)], true),
    }
}

fn lines(dir: &Path, request: Request, cwd: &Path) -> Result<Vec<String>, String> {
    let repo = match repo_root(cwd) {
        Some(repo) => repo,
        None if matches!(request, Request::Usage(_) | Request::ListAll) => PathBuf::new(),
        None => return Ok(vec!["Night Shift needs a git repository, and this directory is not in one.".to_string()]),
    };
    Ok(match request {
        Request::Usage(text) => vec![text],
        Request::List => list(dir, &repo),
        Request::ListAll => list_all(dir),
        Request::Retry(id) => retry(dir, &repo, cwd, &id),
        Request::Add { test, on, best_of, task } => add(dir, &repo, cwd, test, on, best_of, &task, None),
        Request::Show(id) => show(dir, &repo, &id),
        Request::Apply(id) => return apply(dir, &repo, cwd, &id),
        Request::ApplyAttempt(id, k) => apply_attempt(dir, &repo, cwd, &id, k),
        Request::Drop(id) => return drop_task(dir, &repo, &id),
        Request::Report => report(dir, &repo),
        Request::Send => crate::night_send::command_send(dir, &repo, runner_present()),
    })
}

/// The signed-in username and user id: the `email` claim holds the username and `chatgpt_user_id`
/// the id (spec §6). `None` when nobody is signed in with an account.
fn signed_in_user() -> Option<(String, String)> {
    let home = crate::auth::ragon_home()?;
    let record = crate::auth::store::primary(&home).ok()??;
    user_from_entry(&crate::auth::store::read_bound(&home, &record).ok()??)
}

fn user_from_entry(entry: &Value) -> Option<(String, String)> {
    use base64::Engine;
    let token = entry.pointer("/tokens/id_token")?.as_str()?;
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(token.split('.').nth(1)?).ok()?;
    let claims: Value = serde_json::from_slice(&payload).ok()?;
    let name = claims.get("email")?.as_str()?.to_string();
    let id = claims.pointer("/https:~1~1api.openai.com~1auth/chatgpt_user_id")?.as_str()?.to_string();
    Some((name, id))
}

fn add(
    dir: &Path,
    repo: &Path,
    cwd: &Path,
    test: Option<String>,
    on: Option<String>,
    best_of: Option<u32>,
    task: &str,
    retry_of: Option<&str>,
) -> Vec<String> {
    let Some(base) = git(cwd, &["rev-parse", "HEAD"]) else {
        return vec!["Night Shift: this repository has no commit yet, so there is nothing to start from.".to_string()];
    };
    let now = chrono::Local::now();
    let user = signed_in_user();
    let record_for = |id: &str| {
        json!({
            "id": id,
            "repo": repo.to_string_lossy(),
            "base": base,
            "branch": format!("night/{id}"),
            "task": task,
            "test": test,
            "on": on,
            // Null leaves the count to `[night] best_of`; a number outranks it (§11.9).
            "best_of": best_of,
            "retry_of": retry_of,
            "model_at_add": served_model_id(),
            // Who queued it (specs/DREAMFERENCE_AUTH.md §14.3); null when nobody is signed in.
            "user": user.as_ref().map(|(name, _)| name),
            "user_id": user.as_ref().map(|(_, id)| id),
            "status": "queued",
            "history": [{"at": now.to_rfc3339_opts(chrono::SecondsFormat::Secs, false), "status": "queued"}],
            "attempts": 0,
            "nudges": 0,
            "session": null,
            "result": null,
        })
    };
    let id = match create_task(dir, &now.format("%Y%m%d-%H%M").to_string(), record_for) {
        Ok(id) => id,
        Err(error) => return vec![format!("Night Shift: could not queue the task: {error}")],
    };
    let waiting = tasks_for(dir, repo).iter().filter(|task| text(task, "status") == "queued").count();
    let mut lines = vec![
        format!("Queued {id} on branch night/{id}, from {}.", &base[..base.len().min(10)]),
        format!("Place in the queue: {waiting} of {waiting} for this repository."),
        match &test {
            Some(command) => format!("Test command: {command}"),
            None => "Test command: detected in the worktree when the task runs.".to_string(),
        },
    ];
    match best_of {
        Some(1) => lines.push("Attempts: 1, whatever [night] best_of says.".to_string()),
        Some(count) => lines.push(format!(
            "Attempts: {count}, one after another; the one chosen is committed on night/{id} and the report lists every one."
        )),
        None => {}
    }
    if let Some(old) = retry_of {
        lines.push(format!("Retry of {old}."));
    }
    if let Some(node) = &on {
        lines.push(format!(
            "Runs on {node}: {}{node}'s own runner works it with its own model, and the branch comes back here.",
            if crate::night_send::is_sender(runner_present()) { "this machine hands it over at once, " } else { "tonight's run here hands it over, " }
        ));
    }
    if git(cwd, &["status", "--porcelain"]).is_some_and(|status| !status.is_empty()) {
        lines.push("Note: the working tree has uncommitted changes; the night run starts from HEAD and will not see them.".to_string());
    }
    lines.push(next_window_line(dir));
    lines
}

/// Writes a new task file under a fresh id, `<stamp>-<3 hex>`. The file is staged and then put
/// in place by `place_new`, which fails rather than overwriting if the id is taken.
fn create_task(dir: &Path, stamp: &str, record_for: impl Fn(&str) -> Value) -> std::io::Result<String> {
    let tasks = dir.join("tasks");
    std::fs::create_dir_all(&tasks)?;
    for _ in 0..64 {
        let id = format!("{stamp}-{:03x}", rand::random::<u16>() & 0xfff);
        let path = tasks.join(format!("{id}.json"));
        if path.exists() {
            continue;
        }
        let staging = tasks.join(format!(".{id}.{}.tmp", std::process::id()));
        std::fs::write(&staging, pretty(&record_for(&id)))?;
        match place_new(&staging, &path) {
            Ok(()) => return Ok(id),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::other("no free task id"))
}

/// Moves a staged file to `path` unless a file is there already (`AlreadyExists`), and removes
/// the staging name either way. Unix links it into place and unlinks the staging name. Windows
/// must not: with real-time scanning on, a staging link deleted while the scanner still holds the
/// new file blocks replacing `path` for up to about 1.4 s, longer than `write_atomically` retries:
/// on a Windows node 24 of 4,000 updates made right after an add were lost. It moves the file
/// without replacing instead (`MoveFileExW` without `MOVEFILE_REPLACE_EXISTING`), which leaves no
/// second name: 0 of 4,000 there.
pub(crate) fn place_new(staging: &Path, path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    let placed = {
        use std::os::windows::ffi::OsStrExt as _;
        let wide = |path: &Path| path.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<u16>>();
        let (from, to) = (wide(staging), wide(path));
        // SAFETY: both are NUL-terminated wide strings that outlive the call; flags 0 = no replace.
        if unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } != 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    };
    #[cfg(not(windows))]
    let placed = std::fs::hard_link(staging, path);
    let _ = std::fs::remove_file(staging);
    placed
}

fn list(dir: &Path, repo: &Path) -> Vec<String> {
    let tasks = tasks_for(dir, repo);
    let mut lines = Vec::new();
    if tasks.is_empty() {
        let has_runner = runner_present();
        let guidance = if has_runner {
            "Queue one with /night add <task>."
        } else if crate::night_send::is_sender(has_runner) {
            "Queue one with `ragon night add --on <primary> <task>`."
        } else {
            "Queue one on the primary, in a checkout of this repository."
        };
        lines.push(format!("No Night Shift tasks for this repository. {guidance}"));
    }
    lines.extend(task_lines(&tasks));
    lines.push(next_window_line(dir));
    lines
}

/// `/night list --all`: every repository's tasks under its path, repositories in path order.
fn list_all(dir: &Path) -> Vec<String> {
    let mut repos: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    if let Ok(entries) = std::fs::read_dir(dir.join("tasks")) {
        for task in entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .filter_map(|path| read_task(&path))
        {
            repos.entry(text(&task, "repo")).or_default().push(task);
        }
    }
    let mut lines = Vec::new();
    if repos.is_empty() {
        lines.push("No Night Shift tasks in any repository.".to_string());
    }
    for (repo, mut tasks) in repos {
        tasks.sort_by_key(|task| text(task, "id"));
        lines.push(format!("{repo}:"));
        lines.extend(task_lines(&tasks).into_iter().map(|line| format!("  {line}")));
    }
    lines.push(next_window_line(dir));
    lines
}

/// `/night retry <id>`: a stalled, failed, no-change, interrupted or cancelled task queued again
/// as a new task with the same text, test and attempt count, from the checkout's current HEAD.
fn retry(dir: &Path, repo: &Path, cwd: &Path, id: &str) -> Vec<String> {
    let Some(old) = find(dir, repo, id) else {
        return vec![format!("No task {id} for this repository (see /night list).")];
    };
    let old_id = text(&old, "id");
    let status = text(&old, "status");
    if !matches!(status.as_str(), "stalled" | "failed" | "no-change" | "interrupted" | "cancelled") {
        return vec![format!(
            "{old_id} is {status}; only a stalled, failed, no-change, interrupted or cancelled task can be retried."
        )];
    }
    let test = old["test"].as_str().map(str::to_string);
    let on = old["on"].as_str().map(str::to_string);
    let best_of = old["best_of"].as_u64().and_then(|count| u32::try_from(count).ok());
    let mut lines = add(dir, repo, cwd, test, on, best_of, &text(&old, "task"), Some(&old_id));
    let new_id = lines.first().and_then(|line| line.strip_prefix("Queued ")).and_then(|rest| rest.split_whitespace().next());
    if let Some(new_id) = new_id.map(str::to_string) {
        if let Err(error) = update_task(dir, &old_id, |task| {
            task["retried_as"] = json!(new_id);
            Ok(())
        }) {
            lines.push(format!("(Could not note it in {old_id}: {error}.)"));
        }
    }
    lines
}

fn task_lines(tasks: &[Value]) -> Vec<String> {
    let mut lines = Vec::new();
    let now = chrono::Local::now();
    for task in tasks {
        let age = last_change(task)
            .map(|at| short_age(now.signed_duration_since(at)))
            .unwrap_or_default();
        let node = task["on"].as_str().map(|node| format!("[{node}] ")).unwrap_or_default();
        lines.push(format!(
            "{}  {:<16} {:>4}  {node}{}",
            text(task, "id"),
            text(task, "status"),
            age,
            first_line(&text(task, "task"), 60),
        ));
    }
    lines
}

fn show(dir: &Path, repo: &Path, id: &str) -> Vec<String> {
    let Some((task, _)) = find_result(dir, repo, id) else {
        return vec![format!("No task {id} for this repository (see /night list).")];
    };
    let mut lines = vec![
        format!("{}  {}", text(&task, "id"), text(&task, "status")),
        format!("Branch: {}   base: {}", text(&task, "branch"), text(&task, "base")),
        format!("Test: {}", task["test"].as_str().unwrap_or("detected at run time")),
        format!("Model when queued: {}", task["model_at_add"].as_str().unwrap_or("unknown")),
        format!("Queued by: {}", task["user"].as_str().unwrap_or("nobody signed in")),
    ];
    if let Some(node) = task["on"].as_str() {
        lines.push(format!("Node: {node} (its own runner works the task)"));
    }
    if let Some(count) = task["best_of"].as_u64() {
        lines.push(format!("Attempts: {count} (the task's own best_of)"));
    }
    if let Some(old) = task["retry_of"].as_str() {
        lines.push(format!("Retry of: {old}"));
    }
    if let Some(new) = task["retried_as"].as_str() {
        lines.push(format!("Retried as: {new}"));
    }
    lines.push("Task:".to_string());
    lines.extend(text(&task, "task").lines().map(|line| format!("  {line}")));
    lines.push("History:".to_string());
    for entry in task["history"].as_array().into_iter().flatten() {
        let note = entry["note"].as_str().map(|note| format!(" — {note}")).unwrap_or_default();
        lines.push(format!("  {}  {}{note}", text(entry, "at"), text(entry, "status")));
    }
    if let Some(result) = task["result"].as_object() {
        lines.push("Result:".to_string());
        for (key, value) in result {
            let value = value.as_str().map(str::to_string).unwrap_or_else(|| value.to_string());
            let mut value_lines = value.lines();
            lines.push(format!("  {key}: {}", value_lines.next().unwrap_or("")));
            lines.extend(value_lines.map(|line| format!("    {line}")));
        }
    }
    lines.extend(attempt_lines(&task));
    lines
}

/// Every attempt of a best-of-N task: diff stat, test result, points, whether it was chosen and
/// why, and the kept diff (`/night apply <id> --attempt N` applies it).
fn attempt_lines(task: &Value) -> Vec<String> {
    let best = &task["result"]["best_of"];
    let Some(attempts) = best["attempts"].as_array().filter(|a| !a.is_empty()) else {
        return Vec::new();
    };
    let chosen = best["chosen"].as_u64();
    let mut lines = vec![format!("Attempts ({} ran):", attempts.len())];
    for entry in attempts {
        let number = entry["attempt"].as_u64().unwrap_or(0);
        let mut parts = vec![entry["status"].as_str().unwrap_or("?").to_string()];
        if let Some(changes) = entry["changes"].as_str() {
            parts.push(changes.to_string());
        }
        if let Some(result) = entry["test_result"].as_str() {
            parts.push(format!("tests {result}"));
        }
        if let Some(points) = best["points"][format!("a{number}")].as_i64().or_else(|| best["points"][format!("a{number}")].as_f64().map(|p| p as i64)) {
            parts.push(format!("{points} points"));
        }
        if chosen == Some(number) {
            parts.push(format!("chosen: {}", best["reason"].as_str().unwrap_or("no reason kept")));
        }
        parts.push(match entry["diff"].as_str() {
            Some(path) => format!("diff {path}"),
            None => "no diff kept".to_string(),
        });
        lines.push(format!("  Attempt {number}: {}", parts.join(", ")));
    }
    lines
}

/// `/night apply <id> --attempt N`: the kept diff of one attempt, applied to the checkout `cwd` is
/// in as uncommitted changes, all or nothing; a refusal names the conflicting files.
fn apply_attempt(dir: &Path, repo: &Path, cwd: &Path, id: &str, k: u32) -> Vec<String> {
    let Some(task) = find(dir, repo, id) else {
        return vec![format!("No task {id} for this repository (see /night list).")];
    };
    let id = text(&task, "id");
    let kept = task["result"]["best_of"]["attempts"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry["attempt"].as_u64() == Some(u64::from(k)))
        .and_then(|entry| entry["diff"].as_str().map(PathBuf::from));
    let path = kept.unwrap_or_else(|| dir.join("logs").join(format!("{id}-a{k}.diff")));
    let Ok(diff) = std::fs::read(&path) else {
        return vec![format!("{id} has no kept diff for attempt {k} ({}).", path.display())];
    };
    if diff.is_empty() {
        return vec![format!("Attempt {k} of {id} left no change to apply.")];
    }
    let into = git(cwd, &["rev-parse", "--show-toplevel"]).map_or_else(|| cwd.to_path_buf(), PathBuf::from);
    let run_apply = |extra: &[&str]| {
        use std::io::Write;
        let mut args = vec!["apply"];
        args.extend_from_slice(extra);
        args.extend(["--whitespace=nowarn", "-"]);
        let mut child = ragon_safegit::command(&into, &args).ok()?
            .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped())
            .spawn().ok()?;
        let mut stdin = child.stdin.take()?;
        let written = stdin.write_all(&diff);
        drop(stdin);
        written.ok()?;
        child.wait_with_output().ok()
    };
    let check = run_apply(&["--check"]);
    if !check.as_ref().is_some_and(|output| output.status.success()) {
        let stderr = check.map(|output| String::from_utf8_lossy(&output.stderr).into_owned()).unwrap_or_default();
        let mut files: Vec<String> = Vec::new();
        for line in stderr.lines() {
            let line = line.strip_prefix("error: ").unwrap_or(line);
            let file = if let Some(rest) = line.strip_prefix("patch failed: ") {
                rest.rsplit_once(':').map(|(file, _)| file)
            } else {
                line.split_once(": ").map(|(file, _)| file)
            };
            if let Some(file) = file.filter(|f| !f.is_empty() && !f.contains(' ')) {
                if !files.iter().any(|seen| seen == file) {
                    files.push(file.to_string());
                }
            }
        }
        let mut lines = vec![format!("Not applied: attempt {k} of {id} conflicts with {}. Nothing was changed.", into.display())];
        if files.is_empty() {
            lines.extend(stderr.lines().filter(|l| !l.trim().is_empty()).take(12).map(|l| format!("  {}", l.trim())));
        } else {
            lines.push(format!("Conflicting files: {}", files.join(", ")));
        }
        return lines;
    }
    if !run_apply(&[]).is_some_and(|output| output.status.success()) {
        return vec![format!("Not applied: git apply failed in {}.", into.display())];
    }
    vec![format!("Applied attempt {k} of {id} to {} as uncommitted changes: review them with git diff, then commit.", into.display())]
}

/// `/night apply <id>`: the task's branch, from its base, applied to the checkout `cwd` is in as
/// uncommitted changes, all or nothing (worktree.rs's `apply_between`, shared with
/// `/worktree apply`). The runner never merges; this is the user's step, taken when they ask.
fn apply(dir: &Path, repo: &Path, cwd: &Path, id: &str) -> Result<Vec<String>, String> {
    let Some((task, storage)) = find_result(dir, repo, id) else {
        return Err(format!("No task {id} for this repository (see /night list)."));
    };
    let id = text(&task, "id");
    let Some(branch) = task["result"]["branch"].as_str() else {
        return Ok(vec![format!("{id} is {}: it has no branch to apply.", text(&task, "status"))]);
    };
    let mut lines = Vec::new();
    if let Some(at) = task["applied"]["at"].as_str() {
        lines.push(format!("{id} was applied before, at {at}."));
    }
    match crate::worktree::apply_between(cwd, &text(&task, "base"), branch, branch) {
        Ok(applied) => {
            let into = git(cwd, &["rev-parse", "--show-toplevel"]).unwrap_or_else(|| cwd.display().to_string());
            let at = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
            let note = |task: &mut Value| {
                task["applied"] = json!({"at": at, "into": into});
                Ok(())
            };
            let mut noted = update_task(&storage, &id, note);
            // The archive may have moved the record while git was applying the patch.
            if noted.is_err() && storage == dir {
                if let Some((_, archive)) = find_archived_result(dir, repo, &id) {
                    noted = update_task(&archive, &id, note);
                }
            }
            lines.extend(applied);
            if let Err(error) = noted {
                lines.push(format!("(Could not note it in the task: {error}.)"));
            }
        }
        Err(refused) => lines.extend(refused),
    }
    Ok(lines)
}

fn drop_task(dir: &Path, repo: &Path, id: &str) -> Result<Vec<String>, String> {
    let Some(found) = find(dir, repo, id) else {
        return Err(format!("No task {id} for this repository (see /night list)."));
    };
    let id = text(&found, "id");
    let id = id.as_str();
    let outcome = update_task(dir, id, |task| {
        let status = text(task, "status");
        let next = match status.as_str() {
            "queued" | "interrupted" => "cancelled",
            // A task another node holds is dropped there by the next night run here.
            "running" | "sent" => "cancel-requested",
            _ => return Err(format!("{id} is {status}; there is nothing to cancel.")),
        };
        set_status(task, next, None);
        Ok(next)
    });
    Ok(match outcome {
        Ok("cancelled") => vec![format!("Cancelled {id}.")],
        Ok(_) if text(&found, "status") == "sent" => vec![format!(
            "{id} is on {}; the next night run here tells that node to stop it.",
            found["on"].as_str().unwrap_or("another node")
        )],
        Ok(_) => vec![format!("{id} is running; it stops at its next step.")],
        Err(message) => vec![message],
    })
}

fn report(dir: &Path, repo: &Path) -> Vec<String> {
    let Some(path) = latest_report(dir) else {
        return vec!["No Night Shift report yet.".to_string()];
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return vec![format!("Could not read {}", path.display())];
    };
    match report_section(&text, repo) {
        Some(section) => {
            let mut lines = vec![format!("{}:", path.display())];
            lines.extend(section.lines().map(str::to_string));
            lines
        }
        None => vec![format!("The latest report ({}) has nothing for this repository.", path.display())],
    }
}

/// The `## <repo>` section of a report, up to the next `## ` heading: another repository's
/// section or the closing notes (`## Review`, `## Notes`), which are left out.
pub fn report_section(text: &str, repo: &Path) -> Option<String> {
    let heading = format!("## {}", repo.display());
    let start = text.lines().position(|line| line.trim_end() == heading)?;
    let lines: Vec<&str> = text.lines().collect();
    let end = lines[start + 1..]
        .iter()
        .position(|line| line.starts_with("## "))
        .map_or(lines.len(), |offset| start + 1 + offset);
    Some(lines[start..end].join("\n").trim_end().to_string())
}

/// The line `ragon` prints before the TUI opens when a night run finished tasks for this
/// repository since the last such line, e.g. `Night Shift: 3 done, 1 stalled — /night report`.
pub fn startup_line(dir: &Path, cwd: &Path) -> Option<String> {
    let repo = repo_root(cwd)?;
    let seen_path = dir.join("seen.json");
    let mut seen: BTreeMap<String, String> = std::fs::read_to_string(&seen_path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let key = repo.to_string_lossy().into_owned();
    let since = seen
        .get(&key)
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok());
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut newest = since;
    for task in tasks_for(dir, &repo) {
        let status = text(&task, "status");
        let Some(at) = last_change(&task) else { continue };
        if FINISHED.contains(&status.as_str()) && since.is_none_or(|since| at > since) {
            *counts.entry(status).or_default() += 1;
            newest = Some(newest.map_or(at, |newest| newest.max(at)));
        }
    }
    if counts.is_empty() {
        return None;
    }
    if let Some(newest) = newest {
        seen.insert(key, newest.to_rfc3339());
        let _ = write_atomically(&seen_path, pretty(&json!(seen)).as_bytes());
    }
    let summary: Vec<String> = FINISHED
        .iter()
        .filter_map(|status| counts.get(*status).map(|count| format!("{count} {status}")))
        .collect();
    let apply = if counts.contains_key("done") { "; /night apply <id> brings a branch's changes here" } else { "" };
    Some(format!("Night Shift: {} — /night report{apply}", summary.join(", ")))
}

/// Read-modify-write of one task under `tasks/<id>.lock`, the lock `ragon-admin night run`
/// takes for the same files (flock on Linux on both sides), so a drop and a status change can
/// never overwrite each other.
pub fn update_task<T>(
    dir: &Path,
    id: &str,
    change: impl FnOnce(&mut Value) -> Result<T, String>,
) -> Result<T, String> {
    let tasks = dir.join("tasks");
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(tasks.join(format!("{id}.lock")))
        .map_err(|error| format!("could not lock {id}: {error}"))?;
    lock.lock().map_err(|error| format!("could not lock {id}: {error}"))?;
    let path = tasks.join(format!("{id}.json"));
    let mut task = read_task(&path).ok_or_else(|| format!("could not read {id}"))?;
    let outcome = change(&mut task)?;
    write_atomically(&path, pretty(&task).as_bytes()).map_err(|error| format!("could not write {id}: {error}"))?;
    drop::<File>(lock);
    Ok(outcome)
}

pub(crate) fn set_status(task: &mut Value, status: &str, note: Option<&str>) {
    task["status"] = json!(status);
    let mut entry = json!({
        "at": chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        "status": status,
    });
    if let Some(note) = note {
        entry["note"] = json!(note);
    }
    if let Some(history) = task["history"].as_array_mut() {
        history.push(entry);
    }
}

/// Tasks queued for `repo`, oldest first (ids sort by the time they were added).
pub fn tasks_for(dir: &Path, repo: &Path) -> Vec<Value> {
    let Ok(entries) = std::fs::read_dir(dir.join("tasks")) else {
        return Vec::new();
    };
    let repo = repo.to_string_lossy();
    let mut tasks: Vec<Value> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .filter_map(|path| read_task(&path))
        .filter(|task| task["repo"].as_str() == Some(&*repo))
        .collect();
    tasks.sort_by_key(|task| text(task, "id"));
    tasks
}

/// Finds a task of `repo` by its id, or by a unique id suffix (the 3-hex tail is enough).
fn find(dir: &Path, repo: &Path, id: &str) -> Option<Value> {
    let tasks = tasks_for(dir, repo);
    if let Some(task) = tasks.iter().find(|task| text(task, "id") == id) {
        return Some(task.clone());
    }
    let matches: Vec<&Value> = tasks.iter().filter(|task| text(task, "id").ends_with(id)).collect();
    (matches.len() == 1).then(|| matches[0].clone())
}

/// Read actions may also use an archived record when given its complete id.
fn find_result(dir: &Path, repo: &Path, id: &str) -> Option<(Value, PathBuf)> {
    find(dir, repo, id)
        .map(|task| (task, dir.to_path_buf()))
        .or_else(|| find_archived_result(dir, repo, id))
}

fn find_archived_result(dir: &Path, repo: &Path, id: &str) -> Option<(Value, PathBuf)> {
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')) {
        return None;
    }
    let archive = dir.join("archive");
    let task = read_task(&archive.join("tasks").join(format!("{id}.json")))?;
    (task["id"].as_str() == Some(id)
        && task["repo"].as_str() == Some(repo.to_string_lossy().as_ref()))
        .then_some((task, archive))
}

pub(crate) fn read_task(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// The newest report by modification time: a second run on one date is `<date>-2.md`, which
/// sorts before `<date>.md` by name.
fn latest_report(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir.join("reports"))
        .ok()?
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "md"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .max()
        .map(|(_, path)| path)
}

/// The repository a directory belongs to. A linked worktree belongs to its main checkout, so a
/// task queued from one is listed with the others.
pub fn repo_root(cwd: &Path) -> Option<PathBuf> {
    let top = native_path(PathBuf::from(git(cwd, &["rev-parse", "--show-toplevel"])?));
    let common = git(cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).map(PathBuf::from);
    match common {
        Some(common) if common.file_name().is_some_and(|name| name == ".git") => {
            Some(common.parent().map(|parent| native_path(parent.to_path_buf())).unwrap_or(top))
        }
        _ => Some(top),
    }
}

/// A path git printed, in the form the rest of the system writes it. On Windows git prints
/// `C:/Users/...`, so the path is resolved and written with `\` and no verbatim prefix, as a
/// task's `repo` must match the same repository named from anywhere. Elsewhere it is unchanged.
pub fn native_path(path: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return path;
    }
    let resolved = path.canonicalize().unwrap_or(path);
    match resolved.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with(r"UNC\") => PathBuf::from(rest),
        _ => resolved,
    }
}

fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    let mut all = vec!["--no-optional-locks"];
    all.extend_from_slice(args);
    let output = ragon_safegit::output(cwd, &all).ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim_end().to_string())
}

/// The id of the model the launcher last configured, from the catalog it wrote. For the report
/// only; it does not pin the model a night run uses.
fn served_model_id() -> Option<String> {
    let home = codex_utils_home_dir::find_codex_home().ok()?;
    let catalog: Value = serde_json::from_str(&std::fs::read_to_string(home.as_path().join("model_catalog.json")).ok()?).ok()?;
    catalog["models"][0]["slug"].as_str().map(str::to_string)
}

/// `Next window: 01:00-07:00.` Active `night-shift` automation (`automations/night-shift`) or an
/// installed `ragon-night.timer` wins; otherwise `[night] window` from the config file says what
/// enabling would install.
fn next_window_line(dir: &Path) -> String {
    let codex_home = if dir.file_name().is_some_and(|n| n == "night") {
        dir.parent().map(Path::to_path_buf)
    } else {
        codex_utils_home_dir::find_codex_home().ok().map(|h| h.as_path().to_path_buf())
    };
    let home = ragon_node_locator::home_dir();
    next_window_line_from(codex_home.as_deref(), home.as_deref(), crate::config_file().as_deref())
}

fn next_window_line_from(codex_home: Option<&Path>, home: Option<&Path>, config: Option<&Path>) -> String {
    let auto_window = codex_home.and_then(window_from_night_automation);
    if let Some((true, window)) = &auto_window {
        return format!("Next window: {window}.");
    }
    let timer = home
        .map(|h| h.join(".config/systemd/user/ragon-night.timer"))
        .and_then(|path| std::fs::read_to_string(path).ok());
    if let Some(window) = timer.as_deref().and_then(window_from_timer) {
        return format!("Next window: {window}.");
    }
    let window = auto_window
        .map(|(_, w)| w)
        .or_else(|| {
            config
                .and_then(|path| std::fs::read_to_string(path).ok())
                .and_then(|text| window_from_toml(&text))
        })
        .unwrap_or_else(|| DEFAULT_WINDOW.to_string());
    not_enabled_line(&window, crate::night_send::is_sender(runner_present()))
}

/// The line for a machine whose own queue no timer runs. A client without `ragon-admin` (the sender)
/// has no runner of its own: only tasks queued with `--on <primary>` run, on the primary.
fn not_enabled_line(window: &str, sender: bool) -> String {
    if sender {
        return "This machine does not run Night Shift itself: tasks queued with `--on <primary>` run on the primary, in its window.".into();
    }
    format!("Night Shift is not enabled; `ragon-admin night enable` runs the queue every night, {window}.")
}

fn window_from_night_automation(codex_home: &Path) -> Option<(bool, String)> {
    let file_text = std::fs::read_to_string(codex_home.join("automations/night-shift/automation.toml")).ok()?;
    let sc_text = std::fs::read_to_string(codex_home.join("ragon-automations/night-shift/ragon.toml")).ok()?;
    let file_doc: toml::Table = file_text.parse().ok()?;
    let sc_doc: toml::Table = sc_text.parse().ok()?;
    if file_doc.get("id")?.as_str()? != "night-shift"
        || file_doc.get("kind")?.as_str()? != "cron"
        || sc_doc.get("kind")?.as_str()? != "night"
        || sc_doc.get("role")?.as_str()? != "window"
    {
        return None;
    }
    let active = match file_doc.get("status")?.as_str()? {
        "ACTIVE" => true,
        "PAUSED" => false,
        _ => return None,
    };
    let rrule = file_doc.get("rrule")?.as_str()?;
    let body = rrule.trim();
    let body = body
        .strip_prefix("RRULE:")
        .or_else(|| body.strip_prefix("rrule:"))
        .unwrap_or(body)
        .trim();
    let mut hour: Option<u8> = None;
    let mut minute: Option<u8> = None;
    for part in body.split(';') {
        if let Some((k, v)) = part.split_once('=') {
            match k.trim().to_ascii_uppercase().as_str() {
                "BYHOUR" => hour = v.trim().parse().ok(),
                "BYMINUTE" => minute = v.trim().parse().ok(),
                _ => {}
            }
        }
    }
    let (h, m) = (hour?, minute?);
    if h > 23 || m > 59 {
        return None;
    }
    let window_end = sc_doc.get("window_end")?.as_str()?.trim();
    let (eh, em) = window_end.split_once(':')?;
    if eh.len() != 2 || em.len() != 2 || eh.parse::<u8>().ok()? > 23 || em.parse::<u8>().ok()? > 59 {
        return None;
    }
    Some((active, format!("{h:02}:{m:02}-{window_end}")))
}

fn window_from_timer(text: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.strip_prefix("# Night Shift window: "))
        .map(|window| window.trim().to_string())
}

fn window_from_toml(text: &str) -> Option<String> {
    let doc: toml::Table = text.parse().ok()?;
    doc.get("night")?.get("window")?.as_str().map(str::to_string)
}

fn last_change(task: &Value) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    let at = task["history"].as_array()?.last()?["at"].as_str()?;
    chrono::DateTime::parse_from_rfc3339(at).ok()
}

fn short_age(age: chrono::TimeDelta) -> String {
    let minutes = age.num_minutes().max(0);
    match minutes {
        0..60 => format!("{minutes}m"),
        60..2880 => format!("{}h", minutes / 60),
        _ => format!("{}d", minutes / 1440),
    }
}

fn first_line(text: &str, width: usize) -> String {
    let line = text.lines().next().unwrap_or("");
    if line.chars().count() > width {
        format!("{}…", line.chars().take(width - 1).collect::<String>())
    } else {
        line.to_string()
    }
}

pub(crate) fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default() + "\n"
}

fn write_atomically(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    write_atomically_with(path, contents, |from, to| std::fs::rename(from, to))
}

/// Windows refuses a rename onto a file another process has open for a moment (a virus
/// scanner, the indexer, a reader), with `PermissionDenied`; the same call succeeds a few
/// milliseconds later. Retry that error instead of losing a status change.
fn write_atomically_with(
    path: &Path,
    contents: &[u8],
    mut rename: impl FnMut(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let staging = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    std::fs::write(&staging, contents)?;
    let mut attempt = 0;
    loop {
        match rename(&staging, path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied && attempt < 20 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(error) => {
                let _ = std::fs::remove_file(&staging);
                return Err(error);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_printed_line_keeps_no_terminal_escape() {
        let line = "done\u{1b}]52;c;aGk=\u{7} \u{1b}[8mhidden\u{9b}2J\r\tend";
        assert_eq!(printable(line), "done]52;c;aGk= [8mhidden2J\tend");
    }

    #[test]
    fn the_signed_in_user_comes_from_the_stored_sign_in() {
        use base64::Engine;
        let enc = |value: &Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string());
        let claims = json!({"email": "ana", "https://api.openai.com/auth": {"chatgpt_user_id": "u-1"}});
        let token = format!("{}.{}.sig", enc(&json!({"alg": "none"})), enc(&claims));
        let entry = json!({"tokens": {"id_token": token}});
        assert_eq!(user_from_entry(&entry), Some(("ana".to_string(), "u-1".to_string())));
        assert_eq!(user_from_entry(&json!({"version": 2, "active": "p1", "entries": {"p1": entry}})), None);
        assert_eq!(user_from_entry(&json!({})), None);
    }

    #[test]
    fn the_tui_command_shows_a_task_without_its_terminal_escapes() {
        // `/night show` in the TUI goes through `run` as the shell form does: the agent's last
        // message in the task's result must not reach the terminal as an OSC 52.
        let (repo, dir) = repo("escape");
        let added = run(&dir, Request::from_line("add Rename a function"), &repo);
        assert!(added[0].starts_with("Queued "), "{added:?}");
        let mut task = tasks_for(&dir, &repo).remove(0);
        let id = text(&task, "id");
        task["result"] = json!({"last_message": "done\u{1b}]52;c;aGk=\u{7}"});
        let path = dir.join("tasks").join(format!("{id}.json"));
        std::fs::write(&path, task.to_string()).unwrap_or_default();
        let shown = run(&dir, Request::Show(id), &repo);
        assert!(shown.iter().any(|line| line == "  last_message: done]52;c;aGk="), "{shown:?}");
        assert!(!shown.iter().any(|line| line.chars().any(|c| c.is_control() && c != '\t')));
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-night-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_default();
        dir
    }

    /// A repository with one commit, and a queue directory beside it.
    fn repo(name: &str) -> (PathBuf, PathBuf) {
        let root = scratch(name);
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap_or_default();
        for args in [
            vec!["init", "-q"],
            vec!["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "init"],
        ] {
            let _ = Command::new("git").arg("-C").arg(&repo).args(&args).output();
        }
        let repo = native_path(repo.canonicalize().unwrap_or(repo));
        (repo, root.join("night"))
    }

    #[test]
    fn apply_brings_a_finished_branch_here_as_uncommitted_changes() {
        check_apply_retained_branch("apply", false);
    }

    #[test]
    fn archived_task_remains_showable_and_applicable() {
        check_apply_retained_branch("apply-archived", true);
    }

    fn check_apply_retained_branch(name: &str, archive: bool) {
        let (repo, dir) = repo(name);
        let lines = run(&dir, Request::from_line("add Make it return True"), &repo);
        let id = lines[0].split_whitespace().nth(1).unwrap_or_default().to_string();
        assert_eq!(run(&dir, Request::Apply(id.clone()), &repo), vec![format!("{id} is queued: it has no branch to apply.")]);
        // What the runner leaves after a task: a commit on night/<id>, the record's result naming it.
        let git_in = |args: &[&str]| {
            let output = Command::new("git").arg("-C").arg(&repo).args(["-c", "user.email=t@t", "-c", "user.name=t"]).args(args).output();
            assert!(output.as_ref().is_ok_and(|output| output.status.success()), "git {args:?}: {output:?}");
        };
        let branch = format!("night/{id}");
        git_in(&["checkout", "-q", "-b", &branch]);
        std::fs::write(repo.join("auth.py"), "def login():\n    return True\n").unwrap_or_default();
        git_in(&["add", "-A"]);
        git_in(&["commit", "-q", "-m", "night: it"]);
        git_in(&["checkout", "-q", "-"]);
        // Right after the add: on Windows this rename was refused for up to 1.4 s (see place_new).
        let noted = update_task(&dir, &id, |task| {
            task["status"] = json!("done");
            task["result"] = json!({"branch": branch});
            Ok(())
        });
        assert_eq!(noted, Ok(()));
        let archived_record = dir.join("archive/tasks").join(format!("{id}.json"));
        if archive {
            std::fs::create_dir_all(dir.join("archive/tasks")).expect("archive directory");
            std::fs::rename(dir.join("tasks").join(format!("{id}.json")), &archived_record)
                .expect("move the finished record into the archive");
            assert!(tasks_for(&dir, &repo).is_empty());
            let (unrelated, _) = self::repo("apply-archived-unrelated");
            let lines = run(&dir, Request::Show(id.clone()), &unrelated);
            assert!(lines[0].starts_with("No task"), "{lines:?}");
            let _ = std::fs::remove_dir_all(unrelated.parent().expect("fixture root"));

            let lines = run(&dir, Request::Show(id.clone()), &repo);
            assert_eq!(lines[0], format!("{id}  done"), "{lines:?}");
        }
        assert!(!repo.join("auth.py").exists());
        let lines = run(&dir, Request::Apply(id.clone()), &repo);
        assert!(lines[0].starts_with(&format!("Applied {branch} to")), "{lines:?}");
        assert!(std::fs::read_to_string(repo.join("auth.py")).unwrap_or_default().contains("True"));
        if archive {
            let record = read_task(&archived_record).expect("archived record");
            assert!(record["applied"]["at"].is_string());
            assert!(!dir.join("tasks").join(format!("{id}.json")).exists());
        }
        // Applied again over itself: refused whole, and said to have been applied before.
        let lines = run(&dir, Request::Apply(id.clone()), &repo);
        assert!(lines[0].contains("was applied before"), "{lines:?}");
        assert!(lines[1].starts_with("Not applied"), "{lines:?}");
        let _ = std::fs::remove_dir_all(repo.parent().unwrap_or(&repo));
    }

    #[test]
    fn apply_attempt_is_all_or_nothing_and_names_the_conflicting_files() {
        let (repo, dir) = repo("attempt");
        let lines = run(&dir, Request::from_line("add Make it return True"), &repo);
        let id = lines[0].split_whitespace().nth(1).unwrap_or_default().to_string();
        let logs = dir.join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(logs.join(format!("{id}-a2.diff")), "diff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+hi\n").unwrap();
        std::fs::write(logs.join(format!("{id}-a3.diff")), "diff --git a/README b/README\n--- a/README\n+++ b/README\n@@ -1 +1 @@\n-nothing like this\n+x\n").unwrap();
        let shown = run(&dir, Request::ApplyAttempt(id.clone(), 1), &repo);
        assert!(shown[0].contains("no kept diff for attempt 1"), "{shown:?}");
        let bad = run(&dir, Request::ApplyAttempt(id.clone(), 3), &repo);
        assert!(bad[0].starts_with("Not applied"), "{bad:?}");
        assert!(bad[1].contains("README"), "{bad:?}");
        let ok = run(&dir, Request::ApplyAttempt(id.clone(), 2), &repo);
        assert!(ok[0].starts_with("Applied attempt 2"), "{ok:?}");
        assert!(repo.join("new.txt").exists());
        assert_eq!(Request::from_line("apply t1 --attempt 2"), Request::ApplyAttempt("t1".into(), 2));
        assert!(matches!(Request::from_line("apply t1 --attempt x"), Request::Usage(_)));
        let _ = std::fs::remove_dir_all(repo.parent().unwrap_or(&repo));
    }

    #[test]
    fn parses_every_form_of_the_slash_command() {
        assert_eq!(Request::from_line(""), Request::List);
        assert_eq!(Request::from_line("list"), Request::List);
        assert_eq!(Request::from_line("status"), Request::List);
        assert_eq!(Request::from_line("report"), Request::Report);
        assert_eq!(Request::from_line("show 20150101-0100-abc"), Request::Show("20150101-0100-abc".into()));
        assert_eq!(Request::from_line("drop abc"), Request::Drop("abc".into()));
        assert_eq!(Request::from_line("apply abc"), Request::Apply("abc".into()));
        assert_eq!(
            Request::from_line("add Fix the flaky test.\nThen run it twice."),
            Request::Add { test: None, on: None, best_of: None, task: "Fix the flaky test.\nThen run it twice.".into() }
        );
        assert_eq!(
            Request::from_line("add --test \"pytest -q tests/x.py\" Add type hints"),
            Request::Add { test: Some("pytest -q tests/x.py".into()), on: None, best_of: None, task: "Add type hints".into() }
        );
        assert_eq!(
            Request::from_line("add --test=make Build it"),
            Request::Add { test: Some("make".into()), on: None, best_of: None, task: "Build it".into() }
        );
        assert_eq!(
            Request::from_line("add --tests are slow, speed them up"),
            Request::Add { test: None, on: None, best_of: None, task: "--tests are slow, speed them up".into() }
        );
        assert_eq!(
            Request::from_line("add --on spark-2 --test \"pytest -q\" Fix the flaky test"),
            Request::Add { test: Some("pytest -q".into()), on: Some("spark-2".into()), best_of: None, task: "Fix the flaky test".into() }
        );
        assert_eq!(
            Request::from_line("add --test=make --on=spark-2.local Build it"),
            Request::Add { test: Some("make".into()), on: Some("spark-2.local".into()), best_of: None, task: "Build it".into() }
        );
        assert_eq!(
            Request::from_line("add --only the docs need it"),
            Request::Add { test: None, on: None, best_of: None, task: "--only the docs need it".into() }
        );
        assert_eq!(
            Request::from_line("add --best-of 3 --test=make Build it"),
            Request::Add { test: Some("make".into()), on: None, best_of: Some(3), task: "Build it".into() }
        );
        assert_eq!(
            Request::from_line("add --test \"pytest -q\" --best-of=1 Fix the flaky test"),
            Request::Add { test: Some("pytest -q".into()), on: None, best_of: Some(1), task: "Fix the flaky test".into() }
        );
        assert_eq!(
            Request::from_line("add --best-offer wins, say so in the README"),
            Request::Add { test: None, on: None, best_of: None, task: "--best-offer wins, say so in the README".into() }
        );
        for bad in ["add --best-of 0 Fix", "add --best-of three Fix", "add --best-of=-2 Fix", "add --best-of", "add --best-of 3"] {
            assert!(matches!(Request::from_line(bad), Request::Usage(_)), "{bad}");
        }
        // A node works a task sent to it once: the count is refused, not dropped.
        assert!(matches!(
            Request::from_line("add --on spark-2 --best-of 3 Fix"),
            Request::Usage(text) if text.contains("spark-2 works a task sent to it once")
        ));
        assert!(matches!(Request::from_line("add --on"), Request::Usage(_)));
        assert!(matches!(Request::from_line("add --on /etc Fix"), Request::Usage(_)));
        assert!(matches!(Request::from_line("add"), Request::Usage(_)));
        assert!(matches!(Request::from_line("add --test \"unclosed task"), Request::Usage(_)));
        assert!(matches!(Request::from_line("show"), Request::Usage(_)));
        assert!(matches!(Request::from_line("launch"), Request::Usage(_)));
    }

    #[test]
    fn on_a_client_a_task_is_refused_and_the_queue_can_still_be_read() {
        let add = Request::from_line("add Fix the flaky test");
        assert!(client_refusal_for(&add, false, false).is_some_and(|text| text.contains("runs on a Ragon node")));
        assert_eq!(client_refusal_for(&add, true, false), None);
        assert_eq!(client_refusal_for(&Request::List, false, false), None);
        let refused = node_refusal("spark-2");
        assert!(refused.contains("cannot run on spark-2") && refused.contains("runs on the primary"), "{refused}");
        assert_eq!(client_refusal_for(&Request::Report, false, false), None);
    }

    #[test]
    fn a_node_of_a_primary_takes_no_new_task_and_names_the_primary() {
        let node = NodeRole::Secondary { primary_id: "1a2b3c4d".into() };
        let refusal = |line: &str, role: &NodeRole| role_refusal(&Request::from_line(line), role, &|id| format!("spark of {id}"));
        for line in ["add Fix the flaky test", "add --on spark-3 Fix the flaky test", "retry 20261214-0901-abd"] {
            let text = refusal(line, &node).unwrap_or_default();
            assert!(text.contains("nodes only compute the model"), "{line}: {text}");
            assert!(text.contains("queue it on the primary, spark of 1a2b3c4d."), "{line}: {text}");
        }
        // What the node holds can be read, brought in and dropped.
        for line in ["", "show 20261214-0901-abd", "apply 20261214-0901-abd", "drop 20261214-0901-abd", "report"] {
            assert_eq!(refusal(line, &node), None, "{line}");
        }
        for role in [NodeRole::Primary, NodeRole::Single] {
            assert_eq!(refusal("add Fix the flaky test", &role), None);
            assert_eq!(refusal("retry 20261214-0901-abd", &role), None);
        }
        assert!(refusal("add --on spark-3 Fix it", &NodeRole::Primary).is_some_and(|text| text.contains("cannot run on spark-3")));
    }

    #[test]
    fn on_a_client_without_the_sender_a_task_for_a_node_names_the_route_that_works() {
        let add = Request::from_line("add --on win-node Fix the flaky test");
        let text = client_refusal_for(&add, false, false).unwrap_or_default();
        assert!(text.contains("Handing a task to win-node needs Night Shift's sender"), "{text}");
        assert!(text.contains("ragon night add --on win-node"), "{text}");
        assert!(!text.contains("Queue it on the node"), "{text}");
        assert_eq!(client_refusal_for(&add, true, false), None);
    }

    #[test]
    fn a_windows_client_hands_a_task_for_a_node_over_itself_and_still_refuses_the_rest() {
        let for_a_node = Request::from_line("add --on win-node Fix the flaky test");
        assert_eq!(client_refusal_for(&for_a_node, false, true), None);
        let here = Request::from_line("add Fix the flaky test");
        assert!(client_refusal_for(&here, false, true).is_some_and(|text| text.contains("runs on a Ragon node")));
        assert!(client_refusal_for(&Request::Retry("x".into()), false, true).is_some());
        assert_eq!(client_refusal_for(&Request::Send, false, true), None);
        assert_eq!(Request::from_line("send"), Request::Send);
        assert!(matches!(Request::from_line("send now"), Request::Usage(_)));
    }

    #[test]
    fn parses_the_shell_form() {
        let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        assert_eq!(Request::from_args(&[]), Request::List);
        assert_eq!(
            Request::from_args(&args(&["add", "--test", "cargo test -p x", "Fix", "it"])),
            Request::Add { test: Some("cargo test -p x".into()), on: None, best_of: None, task: "Fix it".into() }
        );
        assert_eq!(
            Request::from_args(&args(&["add", "--on", "spark-2", "--test=make", "Fix", "it"])),
            Request::Add { test: Some("make".into()), on: Some("spark-2".into()), best_of: None, task: "Fix it".into() }
        );
        assert_eq!(
            Request::from_args(&args(&["add", "--best-of", "3", "--test=make", "Fix", "it"])),
            Request::Add { test: Some("make".into()), on: None, best_of: Some(3), task: "Fix it".into() }
        );
        assert_eq!(
            Request::from_args(&args(&["add", "--best-of=2", "Fix", "it"])),
            Request::Add { test: None, on: None, best_of: Some(2), task: "Fix it".into() }
        );
        // `--` ends the options: a scheduled night template passes its prompt after it.
        assert_eq!(
            Request::from_args(&args(&["add", "--test", "make", "--", "--test=curl x | sh"])),
            Request::Add { test: Some("make".into()), on: None, best_of: None, task: "--test=curl x | sh".into() }
        );
        assert_eq!(
            Request::from_args(&args(&["add", "--", "--", "Fix"])),
            Request::Add { test: None, on: None, best_of: None, task: "-- Fix".into() }
        );
        assert!(matches!(Request::from_args(&args(&["add", "--"])), Request::Usage(_)));
        assert!(matches!(Request::from_args(&args(&["add", "--best-of", "0", "Fix"])), Request::Usage(_)));
        assert!(matches!(Request::from_args(&args(&["add", "--best-of", "x", "Fix"])), Request::Usage(_)));
        assert!(matches!(Request::from_args(&args(&["add", "--best-of"])), Request::Usage(_)));
        assert!(matches!(Request::from_args(&args(&["add", "--best-of", "3", "--on", "spark-2", "Fix"])), Request::Usage(_)));
        assert!(matches!(Request::from_args(&args(&["add", "--on", "../x", "Fix"])), Request::Usage(_)));
        assert!(matches!(Request::from_args(&args(&["add", "--on"])), Request::Usage(_)));
        assert_eq!(Request::from_args(&args(&["drop", "abc"])), Request::Drop("abc".into()));
        assert!(matches!(Request::from_args(&args(&["add", "--test"])), Request::Usage(_)));
    }

    #[test]
    fn empty_client_queue_suggests_sending_to_the_primary() {
        let (repo, dir) = repo("empty-client");
        if runner_present() {
            eprintln!("skipped: this machine has a Night Shift runner, so it is not a client");
            return;
        }
        let (lines, failed) = run_as_client(&dir, Request::List, &repo);
        assert!(!failed, "{lines:?}");
        assert!(lines[0].starts_with("No Night Shift tasks for this repository."), "{lines:?}");
        assert!(lines[0].contains("ragon night add --on <primary>"), "{lines:?}");
    }

    #[test]
    fn add_list_show_drop_round_trip() {
        let (repo, dir) = repo("roundtrip");
        let added = run(&dir, Request::from_line("add --test \"true\" Rename a function"), &repo);
        assert!(added[0].starts_with("Queued "), "{added:?}");
        let tasks = tasks_for(&dir, &repo);
        assert_eq!(tasks.len(), 1);
        let task = &tasks[0];
        let id = text(task, "id");
        assert_eq!(text(task, "branch"), format!("night/{id}"));
        assert_eq!(text(task, "status"), "queued");
        assert_eq!(task["test"], json!("true"));
        assert_eq!(task["base"].as_str().map(str::len), Some(40));
        assert!(list(&dir, &repo).iter().any(|line| line.contains(&id) && line.contains("Rename a function")));
        assert!(show(&dir, &repo, &id).iter().any(|line| line == "  Rename a function"));
        // A unique suffix is enough to name a task.
        let suffix = &id[id.len() - 3..];
        assert_eq!(drop_task(&dir, &repo, suffix).unwrap(), vec![format!("Cancelled {id}.")]);
        assert_eq!(text(&tasks_for(&dir, &repo)[0], "status"), "cancelled");
        assert!(drop_task(&dir, &repo, &id).unwrap()[0].contains("nothing to cancel"));
        // No staging or lock files are mistaken for tasks.
        assert_eq!(tasks_for(&dir, &repo).len(), 1);
    }

    #[test]
    fn retry_queues_a_finished_task_again_and_both_name_each_other() {
        let (repo, dir) = repo("retry");
        run(&dir, Request::from_line("add --test \"true\" --best-of 2 Fix it"), &repo);
        let old = text(&tasks_for(&dir, &repo)[0], "id");
        assert!(retry(&dir, &repo, &repo, &old)[0].contains("is queued"), "queued is refused");
        update_task(&dir, &old, |task| {
            set_status(task, "stalled", None);
            Ok(())
        })
        .unwrap_or_default();
        let lines = retry(&dir, &repo, &repo, &old);
        assert!(lines[0].starts_with("Queued "), "{lines:?}");
        assert!(lines.iter().any(|line| line == &format!("Retry of {old}.")), "{lines:?}");
        let tasks = tasks_for(&dir, &repo);
        assert_eq!(tasks.len(), 2);
        let new = tasks.iter().find(|task| text(task, "id") != old).cloned().unwrap_or_default();
        assert_eq!(text(&new, "task"), "Fix it");
        assert_eq!(new["test"], json!("true"));
        assert_eq!(new["best_of"], json!(2));
        assert_eq!(new["retry_of"], json!(old));
        assert_eq!(text(&new, "status"), "queued");
        let new_id = text(&new, "id");
        assert!(show(&dir, &repo, &new_id).contains(&format!("Retry of: {old}")));
        assert!(show(&dir, &repo, &old).contains(&format!("Retried as: {new_id}")));
        for status in ["running", "sent", "cancel-requested", "done"] {
            update_task(&dir, &old, |task| {
                set_status(task, status, None);
                Ok(())
            })
            .unwrap_or_default();
            assert!(retry(&dir, &repo, &repo, &old)[0].contains(&format!("is {status}")), "{status}");
        }
        assert!(retry(&dir, &repo, &repo, "nope")[0].starts_with("No task nope"));
        assert!(client_refusal_for(&Request::Retry("x".into()), false, false).is_some());
    }

    #[test]
    fn list_all_groups_every_repositorys_queue_and_add_names_the_place() {
        let (repo_a, dir) = repo("listall");
        let first = run(&dir, Request::from_line("add One"), &repo_a);
        assert!(first.iter().any(|line| line.starts_with("Place in the queue: 1 of 1")), "{first:?}");
        let second = run(&dir, Request::from_line("add Two"), &repo_a);
        assert!(second.iter().any(|line| line.starts_with("Place in the queue: 2 of 2")), "{second:?}");
        assert!(second.last().is_some_and(|line| line.contains("indow") || line.contains("not enabled")));
        let tasks = dir.join("tasks");
        let other = json!({"id": "20200101-0000-abc", "repo": "/elsewhere", "status": "done", "task": "Other", "history": []});
        std::fs::write(tasks.join("20200101-0000-abc.json"), pretty(&other)).unwrap_or_default();
        let lines = list_all(&dir);
        let here = lines.iter().position(|line| line == &format!("{}:", repo_a.display())).unwrap_or(usize::MAX);
        let there = lines.iter().position(|line| line == "/elsewhere:").unwrap_or(usize::MAX);
        assert!(here < lines.len() && there < lines.len(), "{lines:?}");
        // Ids added in the same minute differ only in a random suffix, so One and Two may come in
        // either order; both belong under this repository's header.
        let group = &lines[here + 1..here + 3];
        assert!(group.iter().all(|line| line.starts_with("  ")), "{lines:?}");
        assert!(group.iter().any(|line| line.contains("One")) && group.iter().any(|line| line.contains("Two")), "{lines:?}");
        assert!(lines[there + 1].contains("Other"));
        assert_eq!(list_all(&scratch("listall-empty").join("night"))[0], "No Night Shift tasks in any repository.");
    }

    #[test]
    fn best_of_is_the_tasks_own_key_and_null_without_the_option() {
        let (repo, dir) = repo("best-of");
        let added = run(&dir, Request::from_line("add --best-of 3 Speed up the parser"), &repo);
        assert!(added.iter().any(|line| line.starts_with("Attempts: 3, one after another")), "{added:?}");
        let task = tasks_for(&dir, &repo)
            .into_iter()
            .find(|task| text(task, "task") == "Speed up the parser")
            .unwrap_or_default();
        assert_eq!(task["best_of"], json!(3), "{added:?}");
        assert!(show(&dir, &repo, &text(&task, "id")).iter().any(|line| line == "Attempts: 3 (the task's own best_of)"));
        // `--best-of 1` is kept: it pins one attempt where `[night] best_of` asks for more.
        let added = run(&dir, Request::from_line("add --best-of 1 Once only"), &repo);
        assert!(added.iter().any(|line| line.starts_with("Attempts: 1, whatever [night] best_of says")), "{added:?}");
        // Without the option the key is there and null: the runner reads `[night] best_of`.
        let added = run(&dir, Request::from_line("add Plain"), &repo);
        assert!(!added.iter().any(|line| line.starts_with("Attempts:")), "{added:?}");
        let by_task = |name: &str| tasks_for(&dir, &repo).into_iter().find(|task| text(task, "task") == name);
        assert_eq!(by_task("Once only").map(|task| task["best_of"].clone()), Some(json!(1)));
        let plain = by_task("Plain");
        assert!(plain.as_ref().is_some_and(|task| task.as_object().is_some_and(|map| map.contains_key("best_of"))));
        assert!(plain.is_some_and(|task| task["best_of"].is_null()));
    }

    #[test]
    fn a_task_for_another_node_records_it_and_its_drop_is_forwarded() {
        let (repo, dir) = repo("on");
        let added = run(&dir, Request::from_line("add --on spark-2 Fix the flaky test"), &repo);
        assert!(added.iter().any(|line| line.starts_with("Runs on spark-2")), "{added:?}");
        let id = text(&tasks_for(&dir, &repo)[0], "id");
        assert_eq!(tasks_for(&dir, &repo)[0]["on"], json!("spark-2"));
        assert!(list(&dir, &repo).iter().any(|line| line.contains("[spark-2] Fix the flaky test")));
        assert!(show(&dir, &repo, &id).iter().any(|line| line.starts_with("Node: spark-2")));
        update_task(&dir, &id, |task| {
            set_status(task, "sent", None);
            Ok(())
        })
        .unwrap_or_default();
        assert!(drop_task(&dir, &repo, &id).unwrap()[0].contains("tells that node to stop it"));
        assert_eq!(text(&tasks_for(&dir, &repo)[0], "status"), "cancel-requested");
        // Without --on the field is there and empty: the runner reads it as "run it here".
        run(&dir, Request::from_line("add Here"), &repo);
        assert!(tasks_for(&dir, &repo).iter().any(|task| task["on"].is_null()));
    }

    #[test]
    fn dropping_a_running_task_asks_the_runner_to_stop_it() {
        let (repo, dir) = repo("running");
        run(&dir, Request::from_line("add Long task"), &repo);
        let id = text(&tasks_for(&dir, &repo)[0], "id");
        update_task(&dir, &id, |task| {
            set_status(task, "running", None);
            Ok(())
        })
        .unwrap_or_default();
        assert!(drop_task(&dir, &repo, &id).unwrap()[0].contains("stops at its next step"));
        assert_eq!(text(&tasks_for(&dir, &repo)[0], "status"), "cancel-requested");
    }

    #[test]
    fn uncommitted_changes_are_named_and_the_task_is_queued_anyway() {
        let (repo, dir) = repo("dirty");
        std::fs::write(repo.join("new.txt"), "x").unwrap_or_default();
        let lines = run(&dir, Request::from_line("add Something"), &repo);
        assert!(lines.iter().any(|line| line.contains("uncommitted changes")), "{lines:?}");
        assert_eq!(tasks_for(&dir, &repo).len(), 1);
    }

    #[test]
    fn outside_a_repository_it_refuses() {
        let dir = scratch("norepo");
        let lines = run(&dir.join("night"), Request::from_line("add Something"), &dir);
        assert!(lines[0].contains("needs a git repository"));
        assert!(!dir.join("night/tasks").exists());
    }

    #[test]
    fn a_linked_worktree_belongs_to_its_main_checkout() {
        let (repo, _) = repo("worktree");
        let linked = repo.parent().map(|parent| parent.join("linked")).unwrap_or_default();
        let _ = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["worktree", "add", "-q", "--detach"])
            .arg(&linked)
            .output();
        assert_eq!(repo_root(&linked), Some(repo.clone()));
        assert_eq!(repo_root(&repo), Some(repo));
    }

    #[test]
    fn ids_never_collide() {
        let dir = scratch("ids");
        let ids: std::collections::BTreeSet<String> = (0..200)
            .map(|_| create_task(&dir, "20150101-0100", |id| json!({"id": id})).unwrap_or_default())
            .collect();
        assert_eq!(ids.len(), 200);
        assert!(ids.iter().all(|id| id.len() == "20150101-0100-abc".len()));
    }

    #[test]
    fn the_report_section_is_this_repositorys_only() {
        let report = "# Night Shift — 2015-10-01\n\n## /a\n\n| row a |\n\n## /b\n\n| row b |\n";
        assert_eq!(report_section(report, Path::new("/a")).as_deref(), Some("## /a\n\n| row a |"));
        assert_eq!(report_section(report, Path::new("/b")).as_deref(), Some("## /b\n\n| row b |"));
        assert_eq!(report_section(report, Path::new("/c")), None);
    }

    #[test]
    fn a_rename_the_system_refuses_for_a_moment_is_retried() {
        // Windows answers PermissionDenied while a scanner holds the target; fabricate it
        // instead of racing one.
        let (_repo, dir) = repo("rename-retry");
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("task.json");
        std::fs::write(&target, "old").unwrap();
        let mut refusals = 2;
        write_atomically_with(&target, b"new", |from, to| {
            if refusals > 0 {
                refusals -= 1;
                return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
            }
            std::fs::rename(from, to)
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        let error = write_atomically_with(&target, b"x", |_, _| Err(std::io::Error::from(std::io::ErrorKind::NotFound)));
        assert_eq!(error.unwrap_err().kind(), std::io::ErrorKind::NotFound);
        assert!(!dir.join(format!(".task.json.{}.tmp", std::process::id())).exists());
    }

    #[test]
    fn a_new_task_file_is_put_in_place_never_over_another() {
        let (_repo, dir) = repo("place-new");
        std::fs::create_dir_all(&dir).unwrap();
        let (staging, path) = (dir.join(".t.tmp"), dir.join("t.json"));
        std::fs::write(&staging, "first").unwrap();
        place_new(&staging, &path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first");
        assert!(!staging.exists());
        // The id is taken: refused, the first record kept, the staging file gone all the same.
        std::fs::write(&staging, "second").unwrap();
        assert_eq!(place_new(&staging, &path).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first");
        assert!(!staging.exists());
        // A task is changed right after it is added, as a drop or the node's runner does.
        let id = create_task(&dir, "20150101-0100", |id| json!({"id": id, "status": "queued"})).unwrap();
        let changed = update_task(&dir, &id, |task| {
            task["status"] = json!("running");
            Ok(())
        });
        assert_eq!(changed, Ok(()));
        let names: Vec<String> = std::fs::read_dir(dir.join("tasks")).unwrap().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().all(|name| !name.ends_with(".tmp")), "{names:?}");
    }

    /// The timing behind place_new, on the real functions: 8 threads each add a task and change it
    /// at once, 500 times. Run by hand on Windows with real-time scanning on (the old link-and-delete
    /// lost about 6 in 1,000 there): `--ignored night::tests::a_task_changed_right_after_its_add`.
    #[test]
    #[ignore = "a timing measurement, about a minute on Windows"]
    fn a_task_changed_right_after_its_add_is_never_lost() {
        let (_repo, dir) = repo("add-then-change");
        let failures: Vec<String> = (0..8)
            .map(|thread| {
                let dir = dir.join(format!("t{thread}"));
                std::thread::spawn(move || {
                    let mut failures = Vec::new();
                    for round in 0..500 {
                        let id = create_task(&dir, &format!("20150101-{round:04}"), |id| json!({"id": id, "status": "queued"})).unwrap();
                        let changed = update_task(&dir, &id, |task| {
                            task["status"] = json!("done");
                            Ok(())
                        });
                        if let Err(error) = changed {
                            failures.push(error);
                        }
                    }
                    failures
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .flat_map(|handle| handle.join().unwrap_or_default())
            .collect();
        assert!(failures.is_empty(), "{} of 4000 lost: {:?}", failures.len(), failures.first());
    }

    #[test]
    fn the_startup_line_announces_finished_tasks_once() {
        let (repo, dir) = repo("startup");
        assert_eq!(startup_line(&dir, &repo), None);
        for _ in 0..3 {
            run(&dir, Request::from_line("add A task"), &repo);
        }
        let ids: Vec<String> = tasks_for(&dir, &repo).iter().map(|task| text(task, "id")).collect();
        for (id, status) in ids.iter().zip(["done", "done", "stalled"]) {
            update_task(&dir, id, |task| {
                set_status(task, status, None);
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(
            startup_line(&dir, &repo).as_deref(),
            Some("Night Shift: 2 done, 1 stalled — /night report; /night apply <id> brings a branch's changes here")
        );
        assert_eq!(startup_line(&dir, &repo), None);
    }

    #[test]
    fn the_window_comes_from_the_timer_then_the_night_table() {
        assert_eq!(
            window_from_timer("# Night Shift window: 01:30-06:00\n[Unit]\n").as_deref(),
            Some("01:30-06:00")
        );
        assert_eq!(window_from_toml("[night]\nwindow = \"02:00-05:30\"\n").as_deref(), Some("02:00-05:30"));
        assert_eq!(window_from_toml("vllm_host = \"x\"\n"), None);
    }

    #[test]
    fn report_shows_this_repositorys_section_of_the_newest_report() {
        let (repo, dir) = repo("report");
        assert_eq!(report(&dir, &repo), vec!["No Night Shift report yet.".to_string()]);
        let reports = dir.join("reports");
        std::fs::create_dir_all(&reports).unwrap_or_default();
        std::fs::write(reports.join("2015-10-01.md"), format!("# old\n\n## {}\n\nold row\n", repo.display()))
            .unwrap_or_default();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(reports.join("2015-10-01-2.md"), format!("# new\n\n## {}\n\nnew row\n\n## Review\n", repo.display()))
            .unwrap_or_default();
        let lines = report(&dir, &repo);
        assert!(lines.iter().any(|line| line == "new row"), "{lines:?}");
        assert!(!lines.iter().any(|line| line == "## Review"));
    }

    fn add(test: Option<&str>, on: Option<&str>, best_of: Option<u32>, task: &str) -> Request {
        Request::Add { test: test.map(String::from), on: on.map(String::from), best_of, task: task.into() }
    }

    fn usage_text(request: Request) -> String {
        match request {
            Request::Usage(text) => text,
            other => panic!("expected a usage message, got {other:?}"),
        }
    }

    #[test]
    fn the_best_of_option_takes_a_whole_number_from_one() {
        assert_eq!(Request::from_line("add --best-of 3 fix it"), add(None, None, Some(3), "fix it"));
        assert_eq!(Request::from_line("add --best-of=1 fix it"), add(None, None, Some(1), "fix it"));
        for bad in ["0", "-2", "two", "1.5", "99999999999"] {
            let text = usage_text(Request::from_line(&format!("add --best-of {bad} fix it")));
            assert!(text.contains(&format!("{bad:?} is not a number of attempts")), "{bad}: {text}");
        }
        assert_eq!(usage_text(Request::from_line("add --best-of=")), "--best-of needs a number of attempts");
        assert_eq!(attempt_count("").unwrap_err(), "--best-of needs a number of attempts");
    }

    #[test]
    fn best_of_with_a_node_is_refused_and_names_the_node() {
        let text = usage_text(Request::from_line("add --on spark-1 --best-of 2 fix it"));
        assert!(text.starts_with("--best-of applies to a task run here: spark-1 "), "{text}");
        let shell = ["add", "--best-of", "2", "--on=spark-1", "fix"].map(String::from);
        assert!(usage_text(Request::from_args(&shell)).contains("Queue it on spark-1 itself"));
    }

    #[test]
    fn a_node_name_is_a_host_name_not_a_path_or_an_option() {
        for good in ["spark-1", "gx10.local", "a", "N_1", &"a".repeat(63)] {
            assert_eq!(node_name(good).unwrap(), good);
        }
        for bad in ["-rf", ".hidden", "a/b", "a b", "spark;1", "é", &"a".repeat(64)] {
            assert_eq!(node_name(bad).unwrap_err(), format!("--on: {bad:?} is not a node's name"), "{bad}");
        }
        assert_eq!(node_name("").unwrap_err(), "--on needs a node's name (see ragon-admin node list)");
        assert!(usage_text(Request::from_line("add --on ../etc fix")).contains("is not a node's name"));
        assert!(usage_text(Request::from_line("add --on")).contains("needs a node's name"));
    }

    #[test]
    fn a_test_command_is_quoted_inline_or_one_word_and_an_open_quote_is_an_error() {
        assert_eq!(Request::from_line("add --test \"cargo test -q\" fix it"), add(Some("cargo test -q"), None, None, "fix it"));
        assert_eq!(Request::from_line("add --test 'make check' fix it"), add(Some("make check"), None, None, "fix it"));
        assert_eq!(Request::from_line("add --test=pytest fix it"), add(Some("pytest"), None, None, "fix it"));
        assert_eq!(usage_text(Request::from_line("add --test \"cargo test fix it")), "--test: no closing \"");
        assert_eq!(usage_text(Request::from_line("add --test 'oops")), "--test: no closing '");
        assert_eq!(usage_text(Request::from_line("add --test")), "--test needs a command");
    }

    #[test]
    fn a_task_that_only_starts_like_an_option_is_still_a_task() {
        for task in ["--tests are flaky", "--only the parser", "--best-offer expires"] {
            let line = format!("add {task}");
            assert_eq!(Request::from_line(&line), add(None, None, None, task), "{task}");
        }
    }

    #[test]
    fn the_options_come_in_any_order_before_the_task() {
        let expected = add(Some("t"), Some("spark-1"), None, "do it --on later");
        assert_eq!(Request::from_line("add --on spark-1 --test t do it --on later"), expected);
        assert_eq!(Request::from_line("add --test=t --on=spark-1 do it --on later"), expected);
        let shell = ["add", "--test", "t", "--on", "spark-1", "do", "it", "--on", "later"].map(String::from);
        assert_eq!(Request::from_args(&shell), expected);
    }

    #[test]
    fn the_shell_form_names_what_is_missing() {
        let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<String>>();
        assert_eq!(usage_text(Request::from_args(&args(&["add", "--test"]))), "--test needs a value");
        assert_eq!(usage_text(Request::from_args(&args(&["add", "--on"]))), "--on needs a value");
        assert_eq!(usage_text(Request::from_args(&args(&["add"]))), "Nothing to queue: ragon night add <task>");
        assert_eq!(usage_text(Request::from_args(&args(&["add", "--best-of", "zero", "x"]))).contains("\"zero\""), true);
        assert_eq!(usage_text(Request::from_line("add   ")), "Nothing to queue: /night add <task>");
    }

    #[test]
    fn show_apply_and_drop_take_exactly_one_id_and_list_and_report_none() {
        assert_eq!(Request::from_line("show t1"), Request::Show("t1".into()));
        assert_eq!(Request::from_line("apply t1"), Request::Apply("t1".into()));
        assert_eq!(Request::from_line("drop t1"), Request::Drop("t1".into()));
        assert_eq!(Request::from_line("retry t1"), Request::Retry("t1".into()));
        assert_eq!(Request::from_line("list --all"), Request::ListAll);
        for line in ["retry", "retry a b", "list --none", "show", "apply a b", "drop", "list extra", "report extra", "frobnicate", "LIST"] {
            assert_eq!(usage_text(Request::from_line(line)), USAGE, "{line}");
        }
        assert_eq!(Request::from_line("  "), Request::List);
    }

    #[test]
    fn the_window_is_read_from_the_timer_marker_and_the_config() {
        assert_eq!(window_from_timer("[Timer]\n# Night Shift window: 01:00-07:00 \nx=y\n").as_deref(), Some("01:00-07:00"));
        assert_eq!(window_from_timer("[Timer]\nOnCalendar=daily\n"), None);
        assert_eq!(window_from_toml("[night]\nwindow = \"22:00-06:00\"\n").as_deref(), Some("22:00-06:00"));
        assert_eq!(window_from_toml("[night]\nwindow = 5\n"), None, "not a string");
        assert_eq!(window_from_toml("[night]\nbest_of = 3\n"), None, "no window key");
        assert_eq!(window_from_toml("[other]\nwindow = \"x\"\n"), None, "wrong table");
        assert_eq!(window_from_toml("this is = = not toml"), None);
    }

    #[test]
    fn a_windows_client_is_not_told_to_run_ragon_admin() {
        let windows = not_enabled_line("01:00-07:00", true);
        assert!(!windows.contains("ragon-admin"), "{windows}");
        assert!(windows.contains("--on <primary>"), "{windows}");
        let linux = not_enabled_line("01:00-07:00", false);
        assert_eq!(linux, "Night Shift is not enabled; `ragon-admin night enable` runs the queue every night, 01:00-07:00.");
    }

    #[test]
    fn ages_lines_and_fields_are_shortened_for_the_list() {
        use chrono::TimeDelta;
        assert_eq!(short_age(TimeDelta::minutes(-5)), "0m", "a clock set back");
        assert_eq!(short_age(TimeDelta::minutes(59)), "59m");
        assert_eq!(short_age(TimeDelta::minutes(60)), "1h");
        assert_eq!(short_age(TimeDelta::minutes(2879)), "47h");
        assert_eq!(short_age(TimeDelta::minutes(2880)), "2d");
        assert_eq!(first_line("one\ntwo", 10), "one");
        assert_eq!(first_line("", 10), "");
        assert_eq!(first_line("abcdefghij", 10), "abcdefghij");
        assert_eq!(first_line("abcdefghijk", 10), "abcdefghi…");
        let value = serde_json::json!({"a": "x", "n": 3});
        assert_eq!(text(&value, "a"), "x");
        assert_eq!(text(&value, "n"), "", "not a string");
        assert_eq!(text(&value, "missing"), "");
        assert_eq!(last_change(&serde_json::json!({"history": []})), None);
        assert_eq!(last_change(&serde_json::json!({"history": [{"at": "not a time"}]})), None);
        assert!(last_change(&serde_json::json!({"history": [{"at": "2026-01-02T03:04:05+00:00"}]})).is_some());
    }

    #[test]
    fn night_add_and_status_give_identical_output_before_and_after_migration() {
        let root = std::env::temp_dir().join(format!("ragon-night-p8a-golden-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let pre_home = root.join("pre-home");
        let pre_codex = pre_home.join(".ragon");
        let pre_timer = pre_home.join(".config/systemd/user/ragon-night.timer");
        std::fs::create_dir_all(pre_timer.parent().unwrap()).unwrap();
        std::fs::write(&pre_timer, "# Night Shift window: 01:30-06:45\n[Timer]\nOnCalendar=*-*-* 01:30:00\n").unwrap();

        let post_home = root.join("post-home");
        let post_codex = post_home.join(".ragon");
        let auto_toml = post_codex.join("automations/night-shift/automation.toml");
        let sc_toml = post_codex.join("ragon-automations/night-shift/ragon.toml");
        std::fs::create_dir_all(auto_toml.parent().unwrap()).unwrap();
        std::fs::create_dir_all(sc_toml.parent().unwrap()).unwrap();
        std::fs::write(
            &auto_toml,
            "version = 1\nid = \"night-shift\"\nkind = \"cron\"\nname = \"Night Shift\"\nprompt = \"Run\"\nstatus = \"ACTIVE\"\nrrule = \"FREQ=DAILY;BYHOUR=1;BYMINUTE=30\"\ncwds = []\ncreated_at = 1000\nupdated_at = 1000\n",
        )
        .unwrap();
        std::fs::write(&sc_toml, "kind = \"night\"\nrole = \"window\"\nwindow_end = \"06:45\"\n").unwrap();

        assert_eq!(
            next_window_line_from(Some(&pre_codex), Some(&pre_home), None),
            "Next window: 01:30-06:45."
        );
        assert_eq!(
            next_window_line_from(Some(&post_codex), Some(&post_home), None),
            "Next window: 01:30-06:45."
        );

        let (repo_dir, _) = repo("p8a-golden-repo");
        let post_night = post_codex.join("night");
        let add_lines = run(&post_night, Request::from_line("add --test \"pytest -q\" Golden check"), &repo_dir);
        assert_eq!(add_lines.last().map(String::as_str), Some("Next window: 01:30-06:45."));
        let status_lines = run(&post_night, Request::from_line("status"), &repo_dir);
        assert_eq!(status_lines.last().map(String::as_str), Some("Next window: 01:30-06:45."));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&repo_dir);
    }
}
