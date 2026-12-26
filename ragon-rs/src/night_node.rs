//! Night Shift tasks from other machines on the Windows node (specs/DREAMFERENCE_RAGON_NODE.md
//! §13.3-§13.7, specs/DREAMFERENCE_WINDOWS_NODE.md G11): the node half of `/night add --on <node>`,
//! which the Linux node does in Python (`NightShiftRemote.serve`, `accept`, `cancel`, `prune`).
//!
//! The sender is unchanged: it pushes the task's base to `jobs/<slug>.git` over the pairing, asks
//! `night-submit <request>`, then `night-status`, `night-cancel` and `night-fetched <id>`, and fetches
//! `night/<id>` from the same repository. Here two accounts share the work:
//!
//! - The forced command (`ragon node serve-job`, the job account) answers those requests. It never
//!   writes the queue: it checks a request, drops it in `jobs\night-inbox` and answers from the queue,
//!   which it may only read.
//! - The worker (`ragon night node`, a service of its own that the node's service starts and stops:
//!   ragon-rs/supervisor/src/night_service.rs) imports the drops, checking each again, and inside the
//!   node's window works the queue with `ragon night run`'s runner (night_run.rs) in its remote mode.
//!
//! Why the split: the queue (`%ProgramData%\Ragon\night`) holds each task's `CODEX_HOME`, which the
//! unsandboxed `ragon exec` reads, so nothing a task's sandboxed commands can write may reach it. The
//! jobs folder (repositories, the inbox, the attempts' worktrees) is the sandbox's to write, as it is
//! for jobs; whatever comes from there is checked again before it is used. A request is taken only
//! from a plain file that the job account owns, and a tick only from one of the account the scheduled
//! task runs as ([`Writers`], tracker #4139); any other file stays where it is, and the log says so once.
//!
//! The job account reads the queue's `tasks\` (for `night-status`), and nothing else in it: a task's
//! `homes\<id>` (its `CODEX_HOME`, with the session's transcript), its logs and its report are the
//! worker's alone (`PRIVATE`, closed by `close_private`), so the forced command's account reads
//! no task's files. Nor does a paired client's `node run` job: it runs under an account of its own
//! (ragon-rs/supervisor/src/job_service.rs). A task's own commands run as the worker's account in the
//! unelevated sandbox, which restricts writes only: they read what the worker reads, which is no key
//! of the node (tracker #1441).

use std::collections::BTreeSet;
use std::fs::OpenOptions;
use std::io::Read as _;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use base64::Engine as _;
use chrono::DateTime;
use chrono::Local;
use chrono::NaiveTime;
use ragon_node_locator::NodeRole;
use ragon_supervisor::night_inbox;
use ragon_supervisor::night_service::Handed;
use ragon_supervisor::night_service::refuse_link;
use serde_json::Value;
use serde_json::json;

use crate::night;
use crate::night_run;

/// The longest task text a node takes (`MAX_TASK_CHARS`).
pub const MAX_TASK_CHARS: usize = 20_000;
/// How long a finished task stays after the sender fetched it, and when it never did.
const KEEP_AFTER_FETCH: chrono::TimeDelta = chrono::TimeDelta::days(1);
const KEEP_UNFETCHED: chrono::TimeDelta = chrono::TimeDelta::days(14);
/// The statuses after which a task is worked no more (`FINAL_STATUSES`).
const FINAL: [&str; 5] = ["done", "no-change", "stalled", "failed", "cancelled"];
/// The window when the node's config names none: `ragon-admin night enable`'s default.
const DEFAULT_WINDOW: &str = "01:00-07:00";
/// How often the service looks at the inbox, and how long it waits between two runs.
const TICK: Duration = Duration::from_secs(5);
const BETWEEN_RUNS: Duration = Duration::from_secs(60);

/// `night-submit -`: the request comes on standard input (`STDIN_ARGUMENT`). A long or non-ASCII
/// task's request can be past the 131072 bytes Linux allows one argument, where the sender's `ssh`
/// cannot start; a node reads at most `MAX_REQUEST_CHARS` there.
pub const STDIN_ARGUMENT: &str = "-";
pub const MAX_REQUEST_CHARS: usize = 1_000_000;

/// Why an air-gapped task is refused: as for jobs, the node cannot cut a network yet.
pub const AIRGAP_REFUSAL: &str =
    "this node cannot cut a task's network yet, so it does not take air-gapped Night Shift tasks";
/// Why a node takes no task (`NODE_REFUSED` in night_shift_remote.py).
pub fn node_refused(primary: &str) -> String {
    format!("a Night Shift task cannot run on a node: nodes only compute the model, and every task runs on the primary; queue it on the primary, {primary}")
}
const NO_SUCH_TASK: &str = "no such task from another node";

/// The queue's folders that hold one task's own files: its `CODEX_HOME`, its logs (the judge's, the
/// attempts' diffs) and its report. On Windows they inherit nothing from the queue, which the job
/// account may read: SYSTEM, Administrators and the service's account alone have them.
pub const PRIVATE: [&str; 3] = ragon_supervisor::job_service::NIGHT_PRIVATE;

/// Makes the queue's `PRIVATE` folders and, on Windows, closes them (`close_args`): each stops
/// inheriting, and what is in it follows. `all` closes every one; otherwise only those made now,
/// as a closed folder stays closed. Elsewhere it only makes them (the queue is the user's own).
/// An error names the folder; the caller then runs no task rather than open a task's files.
pub fn close_private(queue: &Path, all: bool) -> Result<(), String> {
    for name in PRIVATE {
        let dir = queue.join(name);
        let made = !dir.is_dir();
        std::fs::create_dir_all(&dir).map_err(|error| format!("could not make {}: {error}", dir.display()))?;
        if all || made {
            close(&dir).map_err(|error| format!("could not close {} to other accounts: {error}", dir.display()))?;
        }
    }
    Ok(())
}

/// The icacls arguments that close `dir`: no inherited entries, full control for SYSTEM,
/// Administrators and the account `owner_sid` (the worker's: it must be able to close the folder
/// again), inherited by everything in it. By SID, never by a name a locale or a domain changes.
pub fn close_args(dir: &Path, owner_sid: &str) -> Vec<String> {
    let mut args = vec![dir.to_string_lossy().into_owned(), "/inheritance:r".to_string()];
    for sid in ["S-1-5-18", "S-1-5-32-544", owner_sid] {
        args.push("/grant:r".to_string());
        args.push(format!("*{sid}:(OI)(CI)(F)"));
    }
    args.push("/Q".to_string());
    args
}

#[cfg(windows)]
fn close(dir: &Path) -> std::io::Result<()> {
    let me = ragon_supervisor::windows_service::current_user_sid()?;
    let icacls = std::env::var_os("SystemRoot")
        .map_or_else(|| PathBuf::from("icacls"), |root| PathBuf::from(root).join("System32").join("icacls.exe"));
    let out = std::process::Command::new(icacls).args(close_args(dir, &me)).output()?;
    if out.status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("icacls: {}", String::from_utf8_lossy(&out.stdout).trim())))
    }
}

#[cfg(not(windows))]
fn close(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Whose files the two halves take from each other.
#[derive(Debug, Clone)]
pub enum Writers {
    /// The account this process runs as: the forced command, which asks for its own requests, and a
    /// worker that somebody started by hand.
    ThisAccount,
    /// The installed service: the job account's requests and the scheduled task's ticks. The function
    /// tells an account's SID; without an answer nothing is taken, and the next look asks again.
    Service(fn(&str) -> Option<String>),
    /// These accounts ([`take_requests`]).
    These(Vec<String>),
}

impl Writers {
    fn requests(&self) -> Vec<String> {
        self.of(night_inbox::JOB_ACCOUNT)
    }

    fn ticks(&self) -> Vec<String> {
        self.of(&format!(r"NT SERVICE\{}", night_timer::TICKS_AS))
    }

    fn of(&self, account: &str) -> Vec<String> {
        match self {
            Writers::ThisAccount => night_inbox::own().unwrap_or_default(),
            Writers::Service(sid) => sid(account).into_iter().collect(),
            Writers::These(sids) => sids.clone(),
        }
    }
}

/// What a request is called while it is written, after its task's id: no name with a dot, which
/// [`import`] takes for a request. One that nobody finished goes after `KEEP_PARTIAL`.
const PARTIAL: &str = "-partial-";
const KEEP_PARTIAL: Duration = Duration::from_secs(3600);

/// The folders the two halves share.
#[derive(Debug, Clone)]
pub struct Places {
    /// The queue (`tasks/`, `logs/`, `reports/`, `homes/`, `runner.lock`): the service writes it,
    /// the job account reads its `tasks/` (the other folders are `PRIVATE`).
    pub queue: PathBuf,
    /// The job account's requests for the service: `<id>.submit.json`, `<id>.cancel`, `<id>.fetched`.
    pub inbox: PathBuf,
    /// The attempts' worktrees, which the task's sandbox writes.
    pub worktrees: PathBuf,
    /// The job store: its `repos/<slug>.git` are what the senders push to.
    pub jobs: PathBuf,
    /// The node's config file (`[night] window`).
    pub config: PathBuf,
    /// The id of the primary this machine is a node of. Such a node finishes the tasks it holds and
    /// takes no new one.
    pub primary: Option<String>,
    pub writers: Writers,
}

impl Places {
    /// The places beside a job store, `<state>\jobs`: the queue in `<state>\night`, the config in
    /// `<state>\config.toml`.
    pub fn for_jobs(jobs: &Path) -> Places {
        let state = jobs.parent().map_or_else(|| jobs.to_path_buf(), Path::to_path_buf);
        Places {
            queue: state.join("night"),
            inbox: jobs.join("night-inbox"),
            worktrees: jobs.join("night-worktrees"),
            jobs: jobs.to_path_buf(),
            config: state.join("config.toml"),
            primary: None,
            writers: Writers::ThisAccount,
        }
    }

    /// This node's: beside `%ProgramData%\Ragon\jobs`.
    pub fn node() -> Places {
        let primary = ragon_node_locator::home_dir().and_then(|home| match ragon_node_locator::node_role(&home) {
            NodeRole::Secondary { primary_id } => Some(primary_id),
            _ => None,
        });
        Places { primary, ..Places::for_jobs(&ragon_supervisor::job_cli::default_jobs_dir()) }
    }

    fn task_path(&self, id: &str) -> PathBuf {
        self.queue.join("tasks").join(format!("{id}.json"))
    }

    fn drop_path(&self, id: &str, kind: &str) -> PathBuf {
        self.inbox.join(format!("{id}.{kind}"))
    }

    /// A request of the job account in the inbox.
    fn dropped(&self, id: &str, kind: &str) -> std::io::Result<std::fs::File> {
        refuse_link(&self.inbox)?;
        night_inbox::open(&self.drop_path(id, kind), &self.writers.requests())
    }

    /// A task from another machine in the queue.
    fn remote_task(&self, id: &str) -> Option<Value> {
        night::read_task(&self.task_path(id)).filter(|task| task["remote"].is_object())
    }
}

// -- the forced command ------------------------------------------------------------------------

/// Answers `night-submit <request>`, `night-status <id>`, `night-cancel <id>` or `night-fetched <id>`
/// as the Linux node does: the exit code and the one JSON line the sender reads (0; 1 for an unknown
/// task; 2 and `{"error": ...}` for a refused one). None for anything else: the caller refuses it.
pub fn serve(places: &Places, operation: &str, args: &[String], now: DateTime<Local>) -> Option<(i32, Value)> {
    let [argument] = args else { return None };
    if operation == "night-submit" {
        return Some(match decode(argument).and_then(|request| submit(places, &request, now)) {
            Ok(reply) => (0, reply),
            Err(error) => (2, json!({ "error": error })),
        });
    }
    if !matches!(operation, "night-status" | "night-cancel" | "night-fetched") {
        return None;
    }
    let id = argument.as_str();
    if !ragon_supervisor::jobs::is_job_id(id) {
        return Some((1, json!({ "error": NO_SUCH_TASK })));
    }
    // A task not imported yet is queued, as far as the sender is concerned.
    let task = places.remote_task(id).or_else(|| {
        places.dropped(id, "submit.json").is_ok().then(|| json!({"status": "queued", "result": null, "attempts": 0}))
    });
    let Some(task) = task else {
        return Some((1, json!({ "error": NO_SUCH_TASK })));
    };
    let status = night::text(&task, "status");
    match operation {
        "night-status" => Some((0, json!({"status": task["status"], "result": task["result"], "attempts": task["attempts"]}))),
        "night-cancel" => Some(match put_drop(places, id, "cancel") {
            Ok(()) => (0, json!({ "status": cancelled(&status) })),
            Err(error) => (2, json!({ "error": error })),
        }),
        _ => Some(match put_drop(places, id, "fetched") {
            Ok(()) => (0, json!({ "status": status })),
            Err(error) => (2, json!({ "error": error })),
        }),
    }
}

/// The request as the sender encodes it: JSON in URL-safe base64, padded or not.
/// The request's words, with `night-submit -`'s request read from `input` in place of the `-`.
pub fn with_input(words: &[String], input: &mut dyn std::io::Read) -> Result<Vec<String>, String> {
    match words {
        [operation, argument] if operation == "night-submit" && argument == STDIN_ARGUMENT => {
            let mut text = String::new();
            input
                .take(MAX_REQUEST_CHARS as u64 + 1)
                .read_to_string(&mut text)
                .map_err(|_| "the request on standard input is not text".to_string())?;
            if text.len() > MAX_REQUEST_CHARS {
                return Err(format!("a request is at most {MAX_REQUEST_CHARS} characters"));
            }
            Ok(vec![operation.clone(), text.trim().to_string()])
        }
        _ => Ok(words.to_vec()),
    }
}

fn decode(encoded: &str) -> Result<Value, String> {
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::URL_SAFE,
        base64::engine::GeneralPurposeConfig::new().with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
    );
    let bytes = engine.decode(encoded.trim()).map_err(|_| "the request is not base64".to_string())?;
    serde_json::from_slice(&bytes).map_err(|_| "the request is not JSON".to_string())
}

fn submit(places: &Places, request: &Value, now: DateTime<Local>) -> Result<Value, String> {
    let record = check(places, request)?;
    let id = night::text(&record, "id");
    if let Some(primary) = &places.primary
        && places.remote_task(&id).is_none()
        && places.dropped(&id, "submit.json").is_err()
    {
        return Err(node_refused(&night::primary_name(primary)));
    }
    if let Some(existing) = places.remote_task(&id) {
        return held(&existing, &record);
    }
    match put_request(places, &id, &request.to_string()) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let pending = places.dropped(&id, "submit.json").ok().and_then(read_request).and_then(|request| check(places, &request).ok());
            return match pending {
                Some(pending) => held(&json!({"status": "queued", "base": pending["base"], "task": pending["task"], "remote": pending["remote"]}), &record),
                None => Err(format!("a task {id} already exists on this node; queue it again for a new id")),
            };
        }
        Err(error) => return Err(format!("the node could not queue it: {error}")),
    }
    Ok(json!({ "status": "queued", "note": window_note(places, now.time()) }))
}

/// Leaves a request for the worker: whole under its name, or not at all (tracker #4254), and in a
/// folder that the worker reads. `AlreadyExists`: there is one of that name.
fn put_request(places: &Places, id: &str, text: &str) -> std::io::Result<()> {
    write_request(places, id, |file| file.write_all(text.as_bytes()))
}

fn write_request(places: &Places, id: &str, write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>) -> std::io::Result<()> {
    std::fs::create_dir_all(&places.inbox).and_then(|()| refuse_link(&places.inbox)).map_err(std::io::Error::other)?;
    let partial = places.inbox.join(format!("{id}{PARTIAL}{}", std::process::id()));
    // An earlier process of this number may have left one.
    match std::fs::remove_file(&partial) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let written = OpenOptions::new().write(true).create_new(true).open(&partial).and_then(|mut file| write(&mut file));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&partial);
        return Err(std::io::Error::other(error));
    }
    night::place_new(&partial, &places.drop_path(id, "submit.json"))?;
    // Asked as the worker will ask; it may have taken the request already.
    match places.dropped(id, "submit.json") {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(std::io::Error::other(error)),
        _ => Ok(()),
    }
}

/// The same task sent again after its answer was lost (ssh 255) is answered; another one under the
/// same id is refused (`NightShiftRemote._held`).
fn held(existing: &Value, new: &Value) -> Result<Value, String> {
    let key = |task: &Value| (night::text(task, "base"), night::text(task, "task"), night::text(&task["remote"], "sender"));
    if key(existing) != key(new) {
        return Err(format!("a task {} already exists on this node; queue it again for a new id", night::text(new, "id")));
    }
    let status = existing["status"].as_str().filter(|s| !s.is_empty()).unwrap_or("queued");
    Ok(json!({ "status": status, "note": "this node already holds it" }))
}

fn put_drop(places: &Places, id: &str, kind: &str) -> Result<(), String> {
    // One sent again is there already; a link or another account's file in its place is no request.
    let put = || match OpenOptions::new().write(true).create_new(true).open(places.drop_path(id, kind)) {
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => match places.dropped(id, kind) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            // The service has taken it meanwhile, or will.
            _ => Ok(()),
        },
        made => made.map(|_| ()),
    };
    std::fs::create_dir_all(&places.inbox)
        .and_then(|()| refuse_link(&places.inbox))
        .and_then(|()| put())
        .map_err(|error| format!("the node could not take the request: {error}"))
}

/// What a cancel leaves a task as (`NightShiftRemote.cancel`).
fn cancelled(status: &str) -> String {
    match status {
        "queued" | "interrupted" => "cancelled".into(),
        "running" => "cancel-requested".into(),
        other => other.into(),
    }
}

/// Checks a request from another machine and builds its queue record (`NightShiftRemote.accept`):
/// the id, the job repository it names, a base commit that was pushed there, the task text, the
/// test command, and an air-gap level this node can honour.
pub fn check(places: &Places, request: &Value) -> Result<Value, String> {
    accept(places, request, is_pushed)
}

/// Whether the repository `repo` holds the commit `base`.
fn is_pushed(repo: &Path, base: &str) -> bool {
    ragon_supervisor::job_exec::git_command()
        .arg("-C")
        .arg(repo)
        .args(["cat-file", "-e", &format!("{base}^{{commit}}")])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// [`check`] with `pushed` to say whether the base commit is there.
fn accept(places: &Places, request: &Value, pushed: fn(&Path, &str) -> bool) -> Result<Value, String> {
    if !request.is_object() {
        return Err("a task is a JSON object".into());
    }
    let id = night::text(request, "id");
    if !ragon_supervisor::jobs::is_job_id(&id) {
        return Err("not a task id".into());
    }
    let repo = ragon_supervisor::jobs::Store::new(&places.jobs).repo_path(&night::text(request, "repo"))?;
    let base = night::text(request, "base");
    if base.len() != 40 || !base.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err("a task names its base commit as a full hash".into());
    }
    let text = request["task"].as_str().unwrap_or_default();
    if text.trim().is_empty() || text.chars().count() > MAX_TASK_CHARS {
        return Err(format!("a task is text of at most {MAX_TASK_CHARS} characters"));
    }
    let test = &request["test"];
    if !(test.is_null() || test.is_string()) {
        return Err("the test command is a string".into());
    }
    if request["airgapped"].as_str().is_some_and(|level| level != "off") {
        return Err(AIRGAP_REFUSAL.into());
    }
    if !pushed(&repo, &base) {
        return Err("the base commit was not pushed to this node before the task was sent".into());
    }
    let clip = |value: &Value, limit: usize| value.as_str().unwrap_or_default().chars().take(limit).collect::<String>();
    let author = &request["author"];
    let name = Some(clip(&author["name"], 100)).filter(|s| !s.is_empty()).unwrap_or_else(|| "Ragon Night Shift".into());
    let email = Some(clip(&author["email"], 200)).filter(|s| !s.is_empty()).unwrap_or_else(|| "ragon-night@localhost".into());
    let test = test.as_str().filter(|s| !s.is_empty());
    Ok(json!({
        "id": id,
        "repo": repo.to_string_lossy(),
        "base": base,
        "branch": format!("night/{id}"),
        "task": text,
        "test": test,
        "model_at_add": null,
        "status": "queued",
        "history": [{"at": stamp(Local::now()), "status": "queued", "note": format!("from {}", Some(clip(&request["sender_name"], 80)).filter(|s| !s.is_empty()).unwrap_or_else(|| "?".into()))}],
        "attempts": 0,
        "nudges": 0,
        "session": null,
        "result": null,
        "airgapped": "off",
        "author": {"name": name, "email": email},
        "remote": {"sender": clip(&request["sender"], 100), "sender_name": clip(&request["sender_name"], 100)},
    }))
}

fn stamp(at: DateTime<Local>) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

// -- the window --------------------------------------------------------------------------------

/// The node's window: `[night] window` in its config file, or the default.
pub fn window(places: &Places) -> (NaiveTime, NaiveTime, String) {
    let configured = std::fs::read_to_string(&places.config)
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|doc| doc.get("night")?.get("window")?.as_str().map(str::to_string))
        .and_then(|text| parse_window(&text).map(|(start, end)| (start, end, text.trim().to_string())));
    configured.unwrap_or_else(|| {
        let (start, end) = parse_window(DEFAULT_WINDOW).unwrap_or_default();
        (start, end, DEFAULT_WINDOW.to_string())
    })
}

/// `HH:MM-HH:MM`.
pub fn parse_window(text: &str) -> Option<(NaiveTime, NaiveTime)> {
    let (start, end) = text.trim().split_once('-')?;
    let time = |t: &str| NaiveTime::parse_from_str(t.trim(), "%H:%M").ok();
    Some((time(start)?, time(end)?))
}

/// Whether `now` falls in the window, which may cross midnight.
pub fn inside(now: NaiveTime, start: NaiveTime, end: NaiveTime) -> bool {
    if start <= end { start <= now && now < end } else { now >= start || now < end }
}

fn window_note(places: &Places, now: NaiveTime) -> String {
    let (start, end, text) = window(places);
    if inside(now, start, end) {
        format!("this node's night run starts it within a minute (its window is {text})")
    } else {
        format!("outside this node's window ({text}); the task is worked in its next night run")
    }
}

// -- the service -------------------------------------------------------------------------------

/// Brings the job account's requests into the queue, each checked again: a submit becomes a queued
/// task (or a failed one that says why, which the sender then reads), a cancel and a fetched change
/// the task. Returns a line per request, for the log.
///
/// A file that is not the job account's own ([`Writers`]) is no request: it stays where it is, and one
/// line names those that `left`, the ones of the look before, did not hold yet.
pub fn import(places: &Places, left: &mut BTreeSet<String>) -> Vec<String> {
    take(places, left, is_pushed)
}

/// Marks in `left` a request of the job account that could not be put in the queue yet.
const NOT_YET: char = '!';

fn take(places: &Places, left: &mut BTreeSet<String>, pushed: fn(&Path, &str) -> bool) -> Vec<String> {
    let before = std::mem::take(left);
    let entries = match refuse_link(&places.inbox).and_then(|()| std::fs::read_dir(&places.inbox)) {
        Ok(entries) => entries,
        Err(error) => {
            if error.kind() == std::io::ErrorKind::NotFound {
                return Vec::new();
            }
            left.insert(String::new());
            return if before.contains("") { Vec::new() } else { vec![format!("the requests are not taken: {error}")] };
        }
    };
    let mut drops: Vec<(String, u8, PathBuf)> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter_map(|path| {
            let name = path.file_name()?.to_str()?.to_string();
            if let Some((id, _)) = name.split_once(PARTIAL) {
                return Some((id.to_string(), 4, path));
            }
            let (id, kind) = name.split_once('.')?;
            let order = match kind {
                "submit.json" => 0,
                "cancel" => 1,
                "fetched" => 2,
                _ => 3,
            };
            Some((id.to_string(), order, path))
        })
        .collect();
    drops.sort();
    let _ = std::fs::create_dir_all(places.queue.join("tasks"));
    let mut lines = Vec::new();
    let writers = if drops.is_empty() { Vec::new() } else { places.writers.requests() };
    for (id, order, path) in drops {
        let known = ragon_supervisor::jobs::is_job_id(&id);
        let file = match night_inbox::open(&path, &writers) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                left.insert(path.file_name().unwrap_or_default().to_string_lossy().into_owned());
                continue;
            }
        };
        if order == 4 {
            let written = file.metadata().and_then(|meta| meta.modified()).ok();
            if written.and_then(|at| at.elapsed().ok()).is_some_and(|age| age > KEEP_PARTIAL) {
                let _ = std::fs::remove_file(&path);
            }
            continue;
        }
        if !known || order == 3 {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        let line = match order {
            0 => match import_submit(places, &id, file, pushed) {
                Ok(line) => line,
                // It is the sender's only copy.
                Err(error) => {
                    let name = format!("{NOT_YET}{id}");
                    if !before.contains(&name) {
                        lines.push(format!("{id}: not in the queue yet: {error}"));
                    }
                    left.insert(name);
                    continue;
                }
            },
            1 => update(places, &id, |task| {
                let before = night::text(task, "status");
                let after = cancelled(&before);
                if after != before {
                    night::set_status(task, &after, Some("dropped by the sender"));
                }
                format!("{id}: {after} at the sender's request")
            }),
            _ => update(places, &id, |task| {
                if task["fetched"].is_null() {
                    task["fetched"] = json!(stamp(Local::now()));
                }
                format!("{id}: fetched by the sender")
            }),
        };
        let _ = std::fs::remove_file(&path);
        lines.extend(line);
    }
    let others = |name: &&String| !name.starts_with(NOT_YET);
    if left.difference(&before).any(|name| others(&name)) {
        lines.push(format!("not taken: {} in {}, not plain files of the job account", left.iter().filter(others).count(), places.inbox.display()));
    }
    lines
}

/// Puts what waits in the inbox in the queue, for a machine whose node is installed again: that gives
/// every file another owner and may make the job account anew, and then nothing tells a request of
/// `job`, the account's SID, from another file. The caller removes the folder afterwards, so whatever
/// is still in it is lost.
///
/// Runs as an administrator, so it starts no git in a repository that the jobs write: its
/// configuration can name commands. The forced command has looked for the base commit.
///
/// # Errors
/// A request may still wait there; the caller keeps the folder and every owner, and asks again.
pub fn take_requests(places: &Places, job: std::io::Result<Option<String>>) -> Result<Vec<String>, String> {
    // A link is none of ours.
    match refuse_link(&places.inbox) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Ok(vec![format!("not taken: {error}")]),
        Ok(()) => {}
    }
    let job = job.map_err(|error| format!("the job account could not be looked up: {error}"))?;
    let places = Places { writers: Writers::These(job.into_iter().collect()), ..places.clone() };
    std::fs::create_dir_all(places.queue.join("tasks")).map_err(|error| format!("the queue cannot be made: {error}"))?;
    let _owner = lock_worker(&places).map_err(|error| format!("the night worker still runs: {error}"))?;
    let mut left = BTreeSet::new();
    let lines = take(&places, &mut left, |_, _| true);
    // One another program has open for a moment, a virus scanner for one, was not looked at.
    if left.iter().any(|name| name.is_empty() || name.starts_with(NOT_YET) || is_held(&places.inbox.join(name))) {
        return Err(lines.join("; "));
    }
    Ok(lines)
}

/// Whether another program keeps the file from being opened.
fn is_held(path: &Path) -> bool {
    const SHARING_OR_LOCK: [i32; 2] = [32, 33];
    cfg!(windows) && std::fs::File::open(path).is_err_and(|error| error.raw_os_error().is_some_and(|code| SHARING_OR_LOCK.contains(&code)))
}

/// Recovery, imports and the active run share one owner, including a manual --once.
fn lock_worker(places: &Places) -> std::io::Result<std::fs::File> {
    let file = OpenOptions::new().create(true).truncate(false).write(true).open(places.queue.join("worker.lock"))?;
    file.try_lock()?;
    Ok(file)
}

/// What the opened request says; none when it is no JSON object.
fn read_request(mut file: std::fs::File) -> Option<Value> {
    let mut text = String::new();
    file.read_to_string(&mut text).ok()?;
    serde_json::from_str::<Value>(&text).ok().filter(Value::is_object)
}

fn import_submit(places: &Places, id: &str, file: std::fs::File, pushed: fn(&Path, &str) -> bool) -> std::io::Result<Option<String>> {
    if places.task_path(id).exists() {
        return Ok(None);
    }
    let request = read_request(file).unwrap_or(Value::Null);
    let (record, line) = match accept(places, &request, pushed) {
        Ok(record) if night::text(&record, "id") == id => (record, format!("{id}: queued")),
        outcome => {
            let reason = outcome.err().unwrap_or_else(|| "the request names another id".into());
            let note = format!("this node refused the task: {reason}");
            let record = json!({
                "id": id,
                "status": "failed",
                "history": [{"at": stamp(Local::now()), "status": "failed", "note": note}],
                "attempts": 0,
                "result": {"last_message": note},
                "remote": {"sender": "", "sender_name": ""},
            });
            (record, format!("{id}: refused ({reason})"))
        }
    };
    create(&places.task_path(id), &record).map(|()| Some(line))
}

/// Writes a new task's record, never over an existing one.
fn create(path: &Path, record: &Value) -> std::io::Result<()> {
    let staging = path.with_file_name(format!(".{}.{}.tmp", path.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    std::fs::write(&staging, serde_json::to_string_pretty(record).unwrap_or_default() + "\n")?;
    night::place_new(&staging, path)
}

fn update(places: &Places, id: &str, change: impl FnOnce(&mut Value) -> String) -> Option<String> {
    places.remote_task(id)?;
    night::update_task(&places.queue, id, |task| Ok(change(task))).ok()
}

/// Tasks a stopped service left running: interrupted, so the next run works them again (a
/// cancel-requested one is cancelled). Called before the first run, when nothing runs.
pub fn recover(places: &Places) -> Vec<String> {
    let mut lines = Vec::new();
    for task in remote_tasks(places) {
        let id = night::text(&task, "id");
        let (status, note) = match night::text(&task, "status").as_str() {
            "running" => ("interrupted", "the node's night run stopped while it ran"),
            "cancel-requested" => ("cancelled", "dropped by the sender"),
            _ => continue,
        };
        lines.extend(update(places, &id, |task| {
            night::set_status(task, status, Some(note));
            format!("{id}: {status} ({note})")
        }));
    }
    lines
}

fn remote_tasks(places: &Places) -> Vec<Value> {
    let Ok(entries) = std::fs::read_dir(places.queue.join("tasks")) else { return Vec::new() };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .filter_map(|path| night::read_task(&path))
        .filter(|task| task["remote"].is_object())
        .collect()
}

/// Removes finished tasks past their keep (`NightShiftRemote.prune`): the record, its logs, its
/// `CODEX_HOME`, the branch and the pushed ref. Returns the ids removed.
pub fn prune(places: &Places, now: DateTime<Local>) -> Vec<String> {
    let mut removed = Vec::new();
    for task in remote_tasks(places) {
        if !FINAL.contains(&night::text(&task, "status").as_str()) {
            continue;
        }
        let fetched = task["fetched"].as_str();
        let last = task["history"].as_array().and_then(|h| h.last()).map(|entry| night::text(entry, "at"));
        let Some(from) = fetched.map(str::to_string).or(last).and_then(|at| DateTime::parse_from_rfc3339(&at).ok()) else {
            continue;
        };
        if from + if fetched.is_some() { KEEP_AFTER_FETCH } else { KEEP_UNFETCHED } > now {
            continue;
        }
        let id = night::text(&task, "id");
        let repo = PathBuf::from(night::text(&task, "repo"));
        if repo.is_dir() {
            for reference in [format!("refs/heads/night/{id}"), format!("refs/night/{id}")] {
                let _ = ragon_supervisor::job_exec::git_command()
                    .arg("-C")
                    .arg(&repo)
                    .args(["update-ref", "-d", &reference])
                    .output();
            }
        }
        let tasks = places.queue.join("tasks");
        let _ = std::fs::remove_file(tasks.join(format!("{id}.json")));
        let _ = std::fs::remove_file(tasks.join(format!("{id}.lock")));
        if let Ok(entries) = std::fs::read_dir(places.queue.join("logs")) {
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy().starts_with(&format!("{id}.")) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        let _ = std::fs::remove_dir_all(night_run::task_home(&places.queue, &id));
        removed.push(id);
    }
    removed
}

/// Whether a run is due: tasks to work, inside the window.
pub fn due(places: &Places, now: NaiveTime) -> bool {
    let (start, end, _) = window(places);
    inside(now, start, end) && !night_run::runnable(&places.queue, None, Some(&remote(places, ""))).is_empty()
}

fn remote(places: &Places, host: &str) -> night_run::Remote {
    night_run::Remote { worktrees: places.worktrees.clone(), host: host.to_string(), airgapped: false }
}

/// One run of the queue's runnable tasks, with the node's model server as the judge; nothing when
/// the model server does not answer (the run waits for it rather than fail every attempt).
///
/// None on an air-gapped node: a plain command of a task, its test for one, would reach the network
/// (the unelevated sandbox cannot cut it), as with the jobs such a node refuses.
pub fn run_once(places: &Places, ragon: &Path, node: &Handed) -> Vec<String> {
    if node.airgapped {
        return vec![ragon_supervisor::night_service::AIRGAPPED.to_string()];
    }
    let host = node.host.as_str();
    let mut options = night_run::Options::new(ragon.to_path_buf());
    options.remote = Some(night_run::Remote { airgapped: node.airgapped, ..remote(places, host) });
    options.judge = night_run::server_judge(host, &places.queue.join("logs"));
    if options.judge.is_none() {
        return vec![format!("the model server at {host} does not answer; the tasks wait for it")];
    }
    night_run::run(&places.queue, &options).lines
}

// Only the installer creates this directory in the service-owned queue. Older installations
// keep the service timer until their scheduled task has been registered.
#[path = "night_timer.rs"]
mod night_timer;

const TIMER: &str = "scheduled-task";
const PULSE: &str = "tick";

fn scheduled_tick(places: &Places) -> std::io::Result<()> {
    let (start, end, _) = window(places);
    if inside(Local::now().time(), start, end) {
        let timer = places.queue.join(TIMER);
        refuse_link(&timer)?;
        // A file of its own each time, never written through what lies there.
        let pulse = timer.join(PULSE);
        match std::fs::remove_file(&pulse) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
        OpenOptions::new().write(true).create_new(true).open(pulse)?;
    }
    Ok(())
}

fn timer_due(places: &Places, now: DateTime<Local>) -> std::io::Result<bool> {
    let timer = places.queue.join(TIMER);
    if timer.try_exists()? {
        refuse_link(&timer)?;
        let pulse = timer.join(PULSE);
        let modified = match night_inbox::open(&pulse, &places.writers.ticks()) {
            Ok(file) => file.metadata()?.modified()?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(err),
        };
        std::fs::remove_file(pulse)?;
        // A sleeping or stopped service must not replay yesterday's trigger. The next
        // live tick will still start jobs if the machine resumed inside its window.
        let age = std::time::SystemTime::from(now).duration_since(modified);
        if !age.is_ok_and(|age| age <= Duration::from_secs(90)) {
            return Ok(false);
        }
    }
    Ok(due(places, now.time()))
}

const USAGE: &str = "Usage: ragon night node (--scheduled-tick | --install-timer | --remove-timer | --take-requests | --host <model server URL> [--once] | --service <name>) [--jobs-dir D]";

/// `ragon night node`: the Windows node's worker half, which the service manager starts with
/// `--service`. Imports the job account's requests every few seconds, and works the queue inside the
/// window. Returns only on a usage error, with `--once` or when the service is stopped.
pub fn run_cli(args: &[String]) -> i32 {
    let mut host = None;
    let mut service = None;
    let mut jobs = None;
    let mut once = false;
    let mut tick = false;
    let mut configure = None;
    let mut requests = false;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--host" => host = rest.next().cloned(),
            "--service" => service = rest.next().cloned(),
            "--jobs-dir" => jobs = rest.next().map(PathBuf::from),
            "--once" => once = true,
            "--scheduled-tick" => tick = true,
            "--take-requests" => requests = true,
            "--install-timer" | "--remove-timer" => configure = Some(arg == "--install-timer"),
            _ => {
                eprintln!("{USAGE}");
                return 2;
            }
        }
    }
    let places = jobs.map_or_else(Places::node, |jobs| Places::for_jobs(&jobs));
    if requests {
        if host.is_some() || service.is_some() || once || tick || configure.is_some() { eprintln!("{USAGE}"); return 2; }
        return take_requests_here(&places);
    }
    if let Some(install) = configure {
        if host.is_some() || service.is_some() || once || tick { eprintln!("{USAGE}"); return 2; }
        return night_timer::configure(&places.queue, &places.jobs, TIMER, install)
            .map_or_else(|e| { eprintln!("night node: {e}"); 1 }, |()| 0);
    }
    if let Some(name) = service {
        if host.is_some() || once || tick { eprintln!("{USAGE}"); return 2; }
        return run_service(&name, places);
    }
    if tick && host.is_none() && !once {
        return scheduled_tick(&places).map_or_else(|e| { eprintln!("night node: {e}"); 1 }, |()| 0);
    }
    let Some(host) = host.filter(|_| !tick) else {
        eprintln!("{USAGE}");
        return 2;
    };
    // By hand it runs as the user who typed it, at that user's level.
    let airgapped = crate::airgapped::resolve(None).level == ragon_airgapped::Level::On;
    work(&places, &Handed { host, airgapped }, once, &AtomicBool::new(false), &|line| eprintln!("night node: {line}"))
}

/// [`take_requests`] for install.ps1, which reads the exit code: 1 when it has to ask again.
#[cfg(windows)]
fn take_requests_here(places: &Places) -> i32 {
    match take_requests(places, night_inbox::account(night_inbox::JOB_ACCOUNT)) {
        Ok(lines) => {
            lines.iter().for_each(|line| println!("{line}"));
            0
        }
        Err(error) => {
            eprintln!("night node: {error}");
            1
        }
    }
}

#[cfg(not(windows))]
fn take_requests_here(_places: &Places) -> i32 {
    eprintln!("night node --take-requests is Windows only");
    2
}

/// The worker under the service manager: with what the node's service handed over, and a log in the
/// queue, as nobody reads a service's output.
#[cfg(windows)]
fn run_service(name: &str, places: Places) -> i32 {
    let body = Box::new(move |stop: std::sync::Arc<AtomicBool>| serve_queue(places, night_inbox::sid, &stop));
    // Before any thread or child: the end of the service ends the task that runs, whole.
    ragon_supervisor::windows_job::end_all_with_this_process()
        .and_then(|()| ragon_supervisor::windows_service::run_as_service(name, body))
        .unwrap_or_else(|error| {
            eprintln!("night node --service: {error}");
            1
        })
}

#[cfg(not(windows))]
fn run_service(name: &str, _places: Places) -> i32 {
    eprintln!("night node --service {name} is Windows only");
    2
}

/// [`work`] with what the node's service left in the queue's folder: its config, the model server
/// and the air-gap level. Without them no task runs.
#[cfg_attr(not(windows), allow(dead_code))]
fn serve_queue(mut places: Places, sid: fn(&str) -> Option<String>, stop: &AtomicBool) -> i32 {
    places.writers = Writers::Service(sid);
    let log = std::cell::RefCell::new(ragon_supervisor::sidecar_log::Log::new(&places.queue.join("logs"), "node"));
    let say = |line: &str| {
        let _ = log.borrow_mut().line(line.as_bytes());
    };
    places.config = places.queue.join(ragon_supervisor::night_service::CONFIG);
    match Handed::read(&places.queue) {
        Ok(node) => work(&places, &node, false, stop, &say),
        Err(error) => {
            say(&format!("{error}; no task runs"));
            1
        }
    }
}

/// Works the queue until `stop` is set, or with `once` until one run ended.
fn work(places: &Places, node: &Handed, once: bool, stop: &AtomicBool, say: &dyn Fn(&str)) -> i32 {
    let Ok(ragon) = std::env::current_exe() else {
        say("could not find this program's path");
        return 1;
    };
    let close_or_say = |all: bool| match close_private(&places.queue, all) {
        Ok(()) => true,
        Err(error) => {
            say(&format!("{error}; no task runs until it is closed"));
            false
        }
    };
    let mut closed = close_or_say(true);
    let _owner = match lock_worker(places) {
        Ok(lock) => lock,
        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => return 0,
        Err(err) => { say(&format!("cannot lock the night worker: {err}")); return 1; }
    };
    for line in recover(places) {
        say(&line);
    }
    let (_, _, text) = window(places);
    say(&format!("queue {}, window {text}, model server {}", places.queue.display(), node.host));
    let mut running: Option<std::thread::JoinHandle<Vec<String>>> = None;
    let mut next_run = Instant::now();
    let mut next_prune = Instant::now();
    let mut left = BTreeSet::new();
    let mut untimed = String::new();
    while !stop.load(Ordering::SeqCst) {
        for line in import(places, &mut left) {
            say(&line);
        }
        if running.as_ref().is_some_and(std::thread::JoinHandle::is_finished) {
            for line in running.take().and_then(|run| run.join().ok()).unwrap_or_default() {
                say(&line);
            }
            next_run = Instant::now() + BETWEEN_RUNS;
            if once {
                return 0;
            }
        }
        if running.is_none() && Instant::now() >= next_prune {
            for id in prune(places, Local::now()) {
                say(&format!("{id}: removed (past its keep)"));
            }
            next_prune = Instant::now() + Duration::from_secs(3600);
        }
        if running.is_none() && Instant::now() >= next_run {
            let due = match timer_due(places, Local::now()) {
                Ok(due) => due,
                Err(err) => {
                    let line = format!("cannot read the Night Shift trigger: {err}");
                    if line != untimed {
                        say(&line);
                        untimed = line;
                    }
                    false
                }
            };
            if due {
                // Again before each run: a folder made since is closed, and one that could not be
                // closed is tried again (an administrator may have fixed its owner meanwhile).
                closed = close_or_say(!closed);
                if closed {
                    let (places, ragon, node) = (places.clone(), ragon.clone(), node.clone());
                    running = Some(std::thread::spawn(move || run_once(&places, &ragon, &node)));
                } else if once {
                    return 1;
                } else {
                    next_run = Instant::now() + BETWEEN_RUNS;
                }
            } else if once {
                return 0;
            } else {
                next_run = Instant::now() + BETWEEN_RUNS;
            }
        }
        let next = Instant::now() + TICK;
        while Instant::now() < next && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    0
}

#[cfg(test)]
#[path = "night_node_tests.rs"]
mod tests;
