//! The conversation (specs/DREAMFERENCE_RAGON_SIGNAL.md §1, §5.2, §8, §11): what the bridge
//! does with the owner's messages and with what the agent sends back.
//!
//! A state machine with no I/O. The driver (`serve.rs`) feeds it the owner's messages, the agent's
//! events and a clock tick, and carries out the [`Action`]s it returns: messages to the owner,
//! typing indicators and receipts on the Signal side; thread and turn requests, interrupts and
//! approval answers on the agent side. That keeps every rule of the conversation testable without
//! Signal, a network or `ragon web`.

use std::collections::HashSet;
use std::collections::VecDeque;

use ragon_log::shown::{FileChange, field, marked, quoted};
use serde_json::Value;
use serde_json::json;

use crate::command;
use crate::command::Input;
use crate::envelope::Attachment;
use unicode_segmentation::UnicodeSegmentation;
use crate::format;
use crate::format::Reply;
use crate::gate::OwnerMessage;
use crate::limits;
use crate::limits::Limits;
use crate::limits::Verdict;
use crate::limits::Watch;

/// When no repository can take a phone's Night Shift task.
pub const NO_NIGHT_REPOS: &str = "Night Shift has no repository to queue in from the phone yet. Queue one task from a checkout on the node (`ragon`, then /night add), or list it as night_repos = [\"~/path/to/repo\"] under [chat] in ~/.config/dreamference/config.toml.";

/// A phone's Night Shift task with the thread's last exchange after it (the same text as `ragon
/// chat`'s `hub::with_context`).
pub fn with_context(task: &str, exchange: Option<&(String, String)>) -> String {
    let cut = |text: &str, limit: usize| -> String {
        let mut out: String = text.chars().take(limit).collect();
        if text.chars().count() > limit {
            out.push('…');
        }
        out
    };
    let Some((question, answer)) = exchange else { return task.trim().to_string() };
    let mut text = format!("{}\n\nContext, from the phone conversation this was asked in:", task.trim());
    if !question.trim().is_empty() {
        text.push_str(&format!("\n\nQuestion: {}", cut(question.trim(), 1_500)));
    }
    if !answer.trim().is_empty() {
        text.push_str(&format!("\n\nAnswer: {}", cut(answer.trim(), 3_000)));
    }
    text
}

/// `/api/night/status` as lines for the phone (as `ragon chat`'s).
pub fn night_status_text(value: &Value) -> String {
    let tasks = value.get("tasks").and_then(Value::as_array).cloned().unwrap_or_default();
    if tasks.is_empty() {
        return "Night Shift's queue is empty. /night add <task> queues one.".to_string();
    }
    let lines: Vec<String> = tasks
        .iter()
        .map(|t| {
            let field = |key: &str| t.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
            format!("• {} — {} [{}] {}", field("id"), field("status"), field("repo"), field("task"))
        })
        .collect();
    format!("Night Shift:\n{}", lines.join("\n"))
}

/// Help line when `/auto` is given without a valid subcommand (AUTOMATIONS §3.3).
pub const AUTO_USAGE: &str = "/auto list shows scheduled automations; /auto show|pause|resume|run <id>.";
/// Cap on an automation report's text (AUTOMATIONS §4.7).
pub const AUTO_REPORT_CHARS: usize = 3_500;

/// What `/auto` asks `ragon web` to do (AUTOMATIONS §3.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoOp {
    List,
    Show(String),
    Pause(String),
    Resume(String),
    Run(String),
}

/// An automation id is `[A-Za-z0-9_-]`, at most 128 characters, and never a route name (§3.1).
pub fn valid_auto_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        && !matches!(id, "runs" | "reports")
}

/// Parses the arguments after `/auto`.
pub fn parse_auto_op(rest: &str) -> Result<AutoOp, &'static str> {
    let words: Vec<&str> = rest.split_whitespace().collect();
    match words.as_slice() {
        ["list"] => Ok(AutoOp::List),
        ["show", id] => valid_auto_id(id).then(|| AutoOp::Show((*id).to_string())).ok_or("Invalid automation id."),
        ["pause", id] => valid_auto_id(id).then(|| AutoOp::Pause((*id).to_string())).ok_or("Invalid automation id."),
        ["resume", id] => valid_auto_id(id).then(|| AutoOp::Resume((*id).to_string())).ok_or("Invalid automation id."),
        ["run", id] => valid_auto_id(id).then(|| AutoOp::Run((*id).to_string())).ok_or("Invalid automation id."),
        _ => Err(AUTO_USAGE),
    }
}

fn short_projects(file: Option<&Value>) -> String {
    file.and_then(|f| f.get("cwds"))
        .and_then(Value::as_array)
        .map(|cwds| {
            cwds.iter()
                .filter_map(Value::as_str)
                .filter(|p| !p.is_empty())
                .map(|p| std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string()))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

/// `/api/automations` as lines for `/auto list` on the phone.
pub fn auto_list_text(value: &Value) -> String {
    let items = value.get("automations").and_then(Value::as_array).cloned().unwrap_or_default();
    if items.is_empty() {
        return "No scheduled automations.".to_string();
    }
    let lines: Vec<String> = items
        .iter()
        .map(|item| {
            let id = item.get("id").and_then(Value::as_str).unwrap_or_default();
            if item.get("valid") == Some(&Value::Bool(false)) {
                let err = item.get("validation_error").and_then(Value::as_str).unwrap_or("invalid file");
                return format!("• {id} — invalid ({err})");
            }
            let file = item.get("file");
            let status = file.and_then(|f| f.get("status")).and_then(Value::as_str).unwrap_or("ACTIVE");
            let foreign = item.get("foreign") == Some(&Value::Bool(true));
            let owner = item.get("owner").and_then(Value::as_str).unwrap_or_default();
            let state = if foreign && !owner.is_empty() { format!("{status} (owned by {owner})") } else { status.to_string() };
            let projects = short_projects(file);
            let proj = if projects.is_empty() { String::new() } else { format!(" [{projects}]") };
            let name = file.and_then(|f| f.get("name")).and_then(Value::as_str).unwrap_or_default();
            let title = if name.is_empty() || name == id { String::new() } else { format!(" {name}") };
            let rrule = file.and_then(|f| f.get("rrule")).and_then(Value::as_str).unwrap_or_default();
            let rule = rrule.strip_prefix("RRULE:").unwrap_or(rrule);
            let sched = if rule.is_empty() { String::new() } else { format!(" ({rule})") };
            format!("• {id} — {state}{proj}{title}{sched}")
        })
        .collect();
    format!("Automations:\n{}", lines.join("\n"))
}

/// `/api/automations` filtered to `id` for `/auto show <id>` on the phone.
pub fn auto_show_text(value: &Value, id: &str) -> String {
    let Some(item) = value
        .get("automations")
        .and_then(Value::as_array)
        .and_then(|items| items.iter().find(|item| item.get("id").and_then(Value::as_str) == Some(id)))
    else {
        return format!("No automation \"{id}\". /auto list lists them.");
    };
    if item.get("valid") == Some(&Value::Bool(false)) {
        let err = item.get("validation_error").and_then(Value::as_str).unwrap_or("invalid file");
        return format!("{id} — invalid: {err}");
    }
    let file = item.get("file");
    let name = file.and_then(|f| f.get("name")).and_then(Value::as_str).filter(|n| !n.is_empty()).unwrap_or(id);
    let status = file.and_then(|f| f.get("status")).and_then(Value::as_str).unwrap_or("ACTIVE");
    let foreign = item.get("foreign") == Some(&Value::Bool(true));
    let owner = item.get("owner").and_then(Value::as_str).unwrap_or_default();
    let status_line = if foreign && !owner.is_empty() { format!("{status} (owned by {owner})") } else { status.to_string() };
    let rrule = file.and_then(|f| f.get("rrule")).and_then(Value::as_str).unwrap_or_default();
    let projects = short_projects(file);
    let projects_line = if projects.is_empty() { "(none)" } else { projects.as_str() };
    let notify = item.pointer("/sidecar/notify").and_then(Value::as_str).unwrap_or("findings");
    let raw_prompt = file.and_then(|f| f.get("prompt")).and_then(Value::as_str).unwrap_or_default().trim();
    let mut prompt: String = raw_prompt.chars().take(400).collect();
    if raw_prompt.chars().count() > 400 {
        prompt.push('…');
    }
    format!("{name} ({id})\nStatus: {status_line}\nSchedule: {rrule}\nProjects: {projects_line}\nNotify: {notify}\nPrompt: {prompt}")
}

fn cap_report_with_footer(body: &str, footer: &str) -> String {
    if body.chars().count() + footer.chars().count() <= AUTO_REPORT_CHARS {
        return format!("{body}{footer}");
    }
    let keep = AUTO_REPORT_CHARS.saturating_sub(footer.chars().count() + 1);
    let mut out: String = body.chars().take(keep).collect();
    out.push('…');
    out.push_str(footer);
    out.chars().take(AUTO_REPORT_CHARS).collect()
}

/// One item from `/api/automations/reports` as Markdown for the conversation, cut at
/// [`AUTO_REPORT_CHARS`] while keeping `ragon://automations/<run>` (§4.7).
pub fn auto_report_text(report: &Value) -> Option<String> {
    let explicit_link = report
        .get("link")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .or_else(|| {
            report
                .get("run_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .map(|run_id| format!("ragon://automations/{run_id}"))
        });
    if let Some(text) = report.get("text").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
        if text.chars().count() <= AUTO_REPORT_CHARS {
            return Some(text.to_string());
        }
        let link = explicit_link.or_else(|| {
            text.rsplit_once('\n')
                .map(|(_, tail)| tail.trim())
                .filter(|tail| tail.starts_with("ragon://automations/"))
                .map(str::to_string)
        });
        if let Some(link) = link {
            let footer = format!("\n{link}");
            let body = text.strip_suffix(&footer).unwrap_or(text);
            return Some(cap_report_with_footer(body, &footer));
        }
        return Some(text.chars().take(AUTO_REPORT_CHARS).collect());
    }
    let run_id = report.get("run_id").and_then(Value::as_str).filter(|r| !r.is_empty())?;
    let name = report
        .get("name")
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
        .or_else(|| report.get("automation_id").and_then(Value::as_str))
        .unwrap_or(run_id);
    let project = report.get("project").and_then(Value::as_str).unwrap_or_default();
    let header = if project.is_empty() { format!("**{name}**") } else { format!("**{name}** ({project})") };
    let line = report
        .get("summary")
        .or_else(|| report.get("final_message"))
        .or_else(|| report.get("error"))
        .or_else(|| report.get("skip_reason"))
        .and_then(Value::as_str)
        .and_then(|s| s.lines().find(|l| !l.trim().is_empty()))
        .map(str::trim)
        .unwrap_or("Completed");
    let link = explicit_link.unwrap_or_else(|| format!("ragon://automations/{run_id}"));
    Some(cap_report_with_footer(&format!("{header}\n{line}"), &format!("\n{link}")))
}

/// Files offered back after one answer, at most, and the largest Signal takes (100 MB, with room).
pub const MAX_OFFERS: usize = 3;
pub const FILE_LIMIT: u64 = 95 * 1024 * 1024;

/// "12 KB", "3.4 MB".
pub fn size(bytes: u64) -> String {
    if bytes < 1024 * 1024 {
        format!("{} KB", bytes.div_ceil(1024).max(1))
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Questions held while another is answered.
pub const QUEUE_LIMIT: usize = 5;
/// Threads `/threads` lists.
pub const RECENT_LIMIT: usize = 8;
/// The typing indicator is renewed this often while a turn runs (Signal's expires after ~15 s).
pub const TYPING_EVERY_MS: u64 = 10_000;
/// The first progress note, then the interval between later ones.
pub const FIRST_PROGRESS_MS: u64 = 60_000;
pub const PROGRESS_EVERY_MS: u64 = 300_000;
/// An approval nobody answers in this long is declined.
pub const APPROVAL_MS: u64 = 10 * 60_000;
/// The longest approval that is shown, in UTF-16 units: as much as the longest answer in messages.
const APPROVAL_LIMIT: usize = format::MAX_PARTS * format::PART_LIMIT;
/// What the owner is told about a request that can not be shown whole.
const TOO_LONG_TO_APPROVE: &str = "A request is too long to approve here, so it was declined. Answer such a request in the app.";
/// The owner is told the web server is down once it has been down this long.
pub const DOWN_NOTICE_MS: u64 = 10_000;
/// The answer's message (§19.8): what the status line says at once (linked mode), how often the
/// message may change, and how many times. Signal lets a message be edited ten times, and the
/// answer that replaces it is one more: at most three of the changes say what the agent is doing,
/// and the rest stream the answer in as it is written.
pub const WORKING: &str = "Working on it…";
pub const STATUS_EVERY_MS: u64 = 4_000;
pub const STREAM_EVERY_MS: u64 = 3_000;
pub const ACTIVITY_UPDATES: u32 = 3;
pub const STATUS_UPDATES: u32 = 8;
/// In `messages` delivery (the default): the one progress message of a turn, after this long
/// without any of the answer.
pub const MESSAGES_PROGRESS_MS: u64 = 20_000;

/// How the bridge delivers a turn (`delivery` in bridge.json, `ragon signal delivery`): each update
/// as a new message (default, no flicker), or by editing one message as the answer grows (§19.8).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Delivery {
    #[default]
    Messages,
    Edit,
}

impl Delivery {
    pub fn parse(text: &str) -> Option<Delivery> {
        match text {
            "messages" => Some(Delivery::Messages),
            "edit" => Some(Delivery::Edit),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Delivery::Messages => "messages",
            Delivery::Edit => "edit",
        }
    }
}

/// The one message an answer grows in (§19.8, the owner's decision: answers stream
/// in by edits, as Telegram's do). In linked mode it opens at once as a status line, since Note to
/// Self shows no typing; in dedicated mode typing shows the work and the message opens with the
/// answer's first words. The driver sends `Open` and the first `Stream` (with nothing open) as a
/// message and every later change as an edit of it; after `Close` it sends the next message (the
/// whole answer, or why there is none) as an edit of it too. An edit that fails ends the edits, and
/// the answer then comes whole, as a message of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusLine {
    /// The status line, plain text.
    Open(String),
    /// What the agent is doing now, plain text.
    Update(String),
    /// The answer so far, Markdown.
    Stream(String),
    Close,
}

/// The open answer message, as the conversation knows it.
#[derive(Clone, Debug)]
struct Status {
    last_ms: u64,
    shown: String,
    updates: u32,
    /// How much of the answer the message shows.
    streamed: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnOutcome {
    Completed,
    Interrupted,
    Failed(String),
}

/// What the agent side reports, read from `ragon web`'s relay.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentEvent {
    Connected,
    Disconnected,
    /// `ragon web` refuses this bridge until it is set up again.
    NotServed,
    /// The answer to a `thread/start` or `thread/resume`.
    ThreadReady { thread: String },
    ThreadFailed { error: String },
    TurnStarted { thread: String, turn: String },
    /// What the agent is doing now, e.g. a command it started.
    Activity { thread: String, text: String },
    QueuePosition { thread: String, turn: String, position: Option<u64> },
    Delta { thread: String, text: String },
    TurnCompleted { thread: String, outcome: TurnOutcome },
    /// The server took the `turn/interrupt` for this thread.
    Interrupted { thread: String, turn: String, owner_stop: Option<u64> },
    /// The server refused it: the turn runs on.
    InterruptFailed { thread: String, turn: String, owner_stop: Option<u64>, error: String },
    Approval { id: Value, thread: String, turn: String, kind: ApprovalKind, command: Option<String>, cwd: Option<String>, host: Option<String>, reason: Option<String>, item: String, files: Vec<FileChange> },
    /// The files the change `item` is about are others than before; its approval carries them.
    FilesProposed { thread: String, item: String },
    /// The server says a request it sent (an approval, an `automation_update` call) is answered:
    /// the bridge's question for it closes (`serverRequest/resolved`).
    RequestResolved { id: Value },
    /// An `item/tool/call` for `codex_app.automation_update` (§3.3, §5).
    AutomationToolCall { id: Value, thread: String, arguments: Value },
    /// The owner's attachments for this thread's next turn, after [`Action::Upload`].
    Uploaded { thread: String, uploads: Vec<Uploaded> },
    /// Where a `/night add` task may go: (path, name).
    NightRepos { task: String, repos: Vec<(String, String)> },
    /// The files the agent changed during a turn (name, bytes), and the answer that may name them.
    Made { thread: String, files: Vec<(String, u64)>, answer: String },
    /// A follow-up the bridge steered into the running turn was refused (the turn was ending): it
    /// is asked as the next question instead.
    SteerFailed { thread: String, text: String },
    /// A tool call started (a command's text with it) or ended, for the answer's bounds (§19.3).
    ToolStarted { thread: String, item: String, command: Option<String> },
    ToolCompleted { thread: String, item: String },
    /// The air-gap level of the thread `/use` asked for (§11): `Some(true)` at `on`, `None` when
    /// `ragon web` did not answer it.
    UseChecked { thread: String, title: String, on: Option<bool> },
    /// The thread an action was about to reach is at `/airgapped on` (`known`), or its level could
    /// not be read: the action was not carried out (§11).
    ThreadSealed { thread: String, known: bool },
}

/// One attachment after the driver handed it to `ragon web` (or failed to).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uploaded {
    pub name: String,
    pub image: bool,
    /// Where `ragon web` saved it in the thread's folder; None when it never got there.
    pub path: Option<String>,
    /// The text read off an image (`ragon web`'s offline reader), if any.
    pub text: Option<String>,
    /// Whether the served model takes images, as `ragon web` reported with the upload.
    pub vision: bool,
    /// A voice note: what the speech-to-text service heard, or why it could not (§19.5).
    pub heard: Option<Result<String, String>>,
}

/// What a message with attachments becomes (specs/DREAMFERENCE_RAGON_SIGNAL.md §19.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Composed {
    /// A turn: its text, and the images the model is shown.
    Turn { text: String, images: Vec<String> },
    /// Nothing the model could use: the bridge answers itself with this, and no turn starts. An
    /// empty message never reaches the model.
    Refused(String),
}

pub const UNREADABLE_IMAGE: &str = "I can't read this image; describe it or paste the text.";
pub const NOT_RECEIVED: &str = "I couldn't receive that attachment; send it again, or describe it or paste the text.";

/// Builds a turn from the owner's text and their uploaded attachments: an image goes to the model
/// as an image when the model takes images, and its text as `[Screenshot text: …]` whenever any was
/// read; another file is named, saved in the thread's folder. With nothing usable, the bridge
/// answers itself instead ([`Composed::Refused`]).
pub fn compose(text: &str, uploads: &[Uploaded]) -> Composed {
    let mut notes: Vec<String> = Vec::new();
    let mut images = Vec::new();
    let mut files = Vec::new();
    let (mut unreadable, mut missing) = (0, 0);
    for upload in uploads {
        let Some(path) = &upload.path else {
            missing += 1;
            continue;
        };
        if !upload.image {
            files.push(std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| upload.name.clone()));
            continue;
        }
        if upload.vision {
            images.push(path.clone());
        }
        match upload.text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            Some(read) => notes.push(format!("[Screenshot text: {read}]")),
            None if !upload.vision => unreadable += 1,
            None => {}
        }
    }
    if !files.is_empty() {
        notes.push(format!("[Attached and saved in this thread's folder: {}]", files.join(", ")));
    }
    let asked = text.trim();
    if asked.is_empty() && notes.is_empty() && images.is_empty() {
        return Composed::Refused(if unreadable > 0 || missing == 0 { UNREADABLE_IMAGE } else { NOT_RECEIVED }.to_string());
    }
    if unreadable > 0 {
        notes.push("[An attached image could not be read, and this model does not take images.]".to_string());
    }
    if missing > 0 {
        notes.push(format!("[{missing} attachment(s) could not be received.]"));
    }
    let mut turn = asked.to_string();
    for note in notes {
        if !turn.is_empty() {
            turn.push_str("\n\n");
        }
        turn.push_str(&note);
    }
    Composed::Turn { text: turn, images }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalKind {
    Command,
    FileChange,
    /// A command that brings permissions of its own: never granted from a phone.
    WiderCommand,
    /// Wider permissions: never granted from a phone.
    Permissions,
}

impl ApprovalKind {
    /// The answer that refuses such a request: the server reads it by the method of the request.
    pub fn refusal(self) -> Value {
        match self {
            Self::Permissions => json!({ "permissions": {}, "scope": "turn" }),
            Self::Command | Self::FileChange | Self::WiderCommand => json!({ "decision": "decline" }),
        }
    }
}

/// What the driver should do.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// An answer, formatted.
    Reply(Reply),
    /// A short message of the bridge's own.
    Notice(String),
    Typing(bool),
    /// A read receipt for the owner's message with this timestamp.
    Receipt(u64),
    /// `thread/start` with the `chat` prompt (Ask with the phone block, §19.3).
    StartThread,
    /// The same with `ask`, for a `ragon web` that does not know `chat`.
    StartAskThread,
    /// `thread/start` with the desk prompt: the folder is the one chosen on the node, never named
    /// here, and a refusal is shown as it came: no other prompt takes the task instead.
    StartDeskThread,
    ResumeThread(String),
    /// Tell the running turn something (`turn/steer`): the bounds' "answer now".
    Steer { thread: String, turn: String, text: String },
    /// Night Shift (§19.7): ask `ragon web` where `task` may go, and report [`AgentEvent::NightRepos`].
    NightRepos { task: String },
    /// Queue `task` in `repo`; the owner said YES (or chose it).
    NightAdd { repo: String, task: String },
    /// Show the queue.
    NightStatus,
    /// `/auto` from the phone (AUTOMATIONS §3.3).
    Auto(AutoOp),
    /// Look for the files the agent changed in `thread` since `since_ms`; report them as
    /// [`AgentEvent::Made`] (§19.6).
    FindFiles { thread: String, since_ms: u64, answer: String },
    /// Send a file named in the owner's answer after the owner said YES.
    SendFile { thread: String, name: String },
    /// The owner's follow-up into the running turn (`turn/steer`); refused, it comes back as
    /// [`AgentEvent::SteerFailed`] (§19.4).
    AddToTurn { thread: String, turn: String, text: String },
    /// Upload the attachments into the thread's Ask folder and report [`AgentEvent::Uploaded`].
    Upload { thread: String, attachments: Vec<Attachment> },
    /// Start a turn: the text, and each image the model is shown (`localImage`).
    StartTurn { thread: String, text: String, images: Vec<String> },
    Interrupt { thread: String, turn: String, owner_stop: Option<u64> },
    /// End the thread's background terminals that a stopped turn's command `items` started.
    EndCommands { thread: String, items: Vec<String> },
    /// A JSON-RPC response to a server request: `{decision: accept|decline}` or `DynamicToolResponse`.
    AnswerApproval { id: Value, result: Value },
    /// Read `/api/automations` for a `view` call of `automation_update`.
    AutomationView { id: Value, filter_id: Option<String> },
    /// Carry out a confirmed `create`, `update` or `delete` of `automation_update` after YES.
    AutomationMutate { id: Value, method: &'static str, path: String, body: Option<Value> },
    /// The persistent part of the state changed.
    Save,
    /// The status line (linked mode only, §19.8).
    Status(StatusLine),
    /// `/use`: ask `ragon web` the thread's air-gap level and report [`AgentEvent::UseChecked`] (§11).
    CheckUse { thread: String, title: String },
}

impl Action {
    /// The thread this action sends something to or reads something from, for the driver's air-gap
    /// check before it (§11): a thread at `/airgapped on` is not used from the phone, and its level
    /// may change after `/use`. `Interrupt` and approvals' answers only stop work and need none.
    pub fn relays_to(&self) -> Option<&str> {
        match self {
            Action::ResumeThread(thread)
            | Action::StartTurn { thread, .. }
            | Action::AddToTurn { thread, .. }
            | Action::Steer { thread, .. }
            | Action::Upload { thread, .. }
            | Action::SendFile { thread, .. }
            | Action::FindFiles { thread, .. } => Some(thread),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadRef {
    pub id: String,
    pub title: String,
}

#[derive(Clone, Debug)]
struct PendingAutomation {
    method: &'static str,
    path: String,
    body: Option<Value>,
    code: String,
    ambiguous: bool,
}

#[derive(Clone, Debug)]
struct Approval {
    id: Value,
    /// What is asked; `card` adds how to answer.
    text: String,
    /// The name of this question: `YES <code>` answers it and no other.
    code: String,
    /// A plain YES does not count: it may have been written under another question.
    by_name: bool,
    /// It waited behind another question.
    waited: bool,
    deadline_ms: u64,
    shown: bool,
    /// The bridge's own question, not the agent's: a file to send back (§19.6) or a Night Shift
    /// task to queue (§19.7).
    local: Option<Local>,
    /// A pending `automation_update` mutation (`create`, `update`, `delete`) waiting for YES/NO.
    automation: Option<PendingAutomation>,
    /// The thread and the item of a change of files: its question holds for the list it shows.
    files_of: Option<(String, String)>,
}

impl Approval {
    fn new(id: Value, text: String, now: u64) -> Approval {
        Approval { id, text, code: String::new(), by_name: false, waited: false, deadline_ms: now + APPROVAL_MS, shown: false, local: None, automation: None, files_of: None }
    }

    /// The question as the owner reads it, with the answers that count for it.
    fn card(&self, by_name: bool) -> String {
        let (text, code) = (&self.text, if by_name { format!(" {}", self.code) } else { String::new() });
        match &self.local {
            _ if self.automation.is_some() => text.clone(),
            Some(Local::File { .. }) => format!("{text} Reply YES{code} to get it here, or NO{code}."),
            Some(Local::Night { repos, .. }) if repos.len() > 1 => {
                let list: Vec<String> = repo_labels(repos).iter().enumerate().map(|(n, name)| format!("{}. {name}", n + 1)).collect();
                let number = if by_name { format!("number and the code (such as 1{code})") } else { "number".to_string() };
                format!("{text}\n\nReply with the repository's {number}, or NO{code}:\n{}", list.join("\n"))
            }
            Some(Local::Night { .. }) => format!("{text}\n\nReply YES{code} or NO{code}."),
            None => format!("{text}\nReply YES{code} or NO{code}."),
        }
    }

    /// Whether the owner cannot be shown all of it.
    fn too_long(&self) -> bool {
        too_long(&format!("{BY_NAME}{}0000", self.card(true)))
    }

    fn declined_payload(&self, decision: &str, reason: &str) -> Value {
        if self.automation.is_some() {
            crate::automation_tool::tool_reply(false, reason)
        } else {
            json!({ "decision": decision })
        }
    }
}

/// Before a question whose answer has to name it.
const BY_NAME: &str = "Another question was open before this one, so a plain YES does not count: answer with the code.\n\n";

/// The repositories as a list names them: with the folder where two have the same name.
fn repo_labels(repos: &[(String, String)]) -> Vec<String> {
    let twice = |name: &str| repos.iter().filter(|(_, other)| other == name).count() > 1;
    repos.iter().map(|(path, name)| if twice(name) { format!("{} ({})", field(name), field(path)) } else { field(name) }).collect()
}

#[derive(Clone, Debug)]
enum Local {
    File { thread: String, name: String },
    /// The task, and the repositories it may go to (path, name); one is chosen by YES or a number.
    Night { task: String, repos: Vec<(String, String)> },
}

#[derive(Clone, Debug)]
enum Phase {
    Idle,
    /// A thread is being started or resumed for this message.
    Opening { message: OwnerMessage, fresh: bool },
    Running {
        thread: String,
        turn: Option<String>,
        started_ms: u64,
        last_typing_ms: u64,
        next_progress_ms: u64,
        answer: String,
        activity: Option<String>,
        queue_position: Option<u64>,
        stopping: bool,
        /// The owner's text while their attachments are uploaded; the turn starts after.
        uploading: Option<String>,
        /// The answer's bounds (limits.rs), and why the bridge interrupted it, when it did.
        watch: Watch,
        limit_reason: Option<String>,
        /// The owner's quick follow-ups before the turn's id is known: steered in once it is (§19.4).
        added: Vec<String>,
        /// The question, for a later `/night add`'s context.
        asked: String,
        /// The air gap stopped it: nothing of its answer or its end is relayed, also once the gap
        /// has cleared (§11).
        withheld: bool,
    },
}

/// Facts `/status` reports that the bridge does not track itself.
#[derive(Clone, Debug, Default)]
pub struct Info {
    pub node: String,
    pub bridge_version: String,
    pub signal_cli_version: String,
}

pub struct Bridge {
    pub current: Option<String>,
    pub recent: Vec<ThreadRef>,
    pub info: Info,
    /// The current thread's last question and answer, for a `/night add` task's context.
    last_exchange: Option<(String, String)>,
    /// The names the owner's own attachments were saved under, per thread: never offered back.
    uploaded: std::collections::HashMap<String, HashSet<String>>,
    /// When the conversation last moved: the owner's last question or the last answer. None for a
    /// conversation saved before this was kept, taken as long ago.
    pub last_activity_ms: Option<u64>,
    /// A question after this long a silence starts a new thread; None: never.
    pub new_thread_after_ms: Option<u64>,
    /// An answer's bounds, from the user's `[chat]` settings (§19.3).
    pub limits: Limits,
    /// Whether work is shown by a status line (linked mode: Note to Self has no typing indicator);
    /// otherwise by typing (§19.8).
    pub status_line: bool,
    /// Whether the answer streams into its message by edits (§19.8).
    pub stream: bool,
    /// `messages` (default): no edit at all; `edit`: the status line and the streaming answer.
    pub delivery: Delivery,
    status: Option<Status>,
    loaded: HashSet<String>,
    connected: bool,
    phase: Phase,
    queue: VecDeque<OwnerMessage>,
    approvals: VecDeque<Approval>,
    /// A question the owner had read closed without their answer, and they answered none since.
    stale: bool,
    last_code: u32,
    airgapped_since: Option<u64>,
    pub desk_work: bool,
    /// The thread the next `begin` opens is a desk thread (`/desk`, DESK_WORK DK-7): set and
    /// taken in one call of `on_message`, never left over for an ordinary question.
    desk_opening: bool,
    missed_while_airgapped: u64,
    down_since: Option<u64>,
    down_notified: bool,
    /// `ragon web` refuses this bridge; `Some(true)` once the owner was told.
    not_served: Option<bool>,
    lost_answer: bool,
    /// The items of the commands the running turn started: what Stop and a bound end with it.
    commands: Vec<String>,
    /// The owner said /stop to a running turn and has not been told how it went.
    stop_unsaid: Option<u64>,
    stop_sequence: u64,
}

/// Appends a follow-up's text to a question's, a blank line between.
fn join(text: &mut String, more: &str) {
    let more = more.trim();
    if more.is_empty() {
        return;
    }
    if !text.trim().is_empty() {
        text.push_str("\n\n");
    }
    text.push_str(more);
}

/// Whether an approval's text does not reach the owner whole.
fn too_long(text: &str) -> bool {
    text.encode_utf16().count() > APPROVAL_LIMIT
}

fn title_of(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("(attachment)");
    let mut title: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        title.push('…');
    }
    title
}

/// "2m10s", "45s", "1h05m".
pub fn duration(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m{:02}s", s / 60, s % 60)
    } else {
        format!("{}h{:02}m", s / 3600, (s % 3600) / 60)
    }
}

/// The model gate's refusal while a SWE-bench run holds the model
/// (`dreamference/vllm_server/model_gate_service.py`, `message`): "The model is running a benchmark
/// (run-a, 37/100 done, about 9 h left). Try later or run `ragon-admin night pause`." Codex passes
/// it on inside its own error ("unexpected status 503 Service Unavailable: …, url: …"). Returns what
/// is in the parentheses: the run, its progress and the time left, as the gate words them.
fn benchmark_holds_model(error: &str) -> Option<String> {
    const MARK: &str = "The model is running a benchmark (";
    let rest = &error[error.find(MARK)? + MARK.len()..];
    let end = rest.find(").").or_else(|| rest.rfind(')'))?;
    let details = rest[..end].trim();
    (!details.is_empty()).then(|| details.to_string())
}

fn model_server_down(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    ["connection refused", "error sending request", "failed to connect", "connection reset", "stream disconnected"]
        .iter()
        .any(|needle| lower.contains(needle))
}

impl Bridge {
    pub fn new(current: Option<String>, recent: Vec<ThreadRef>, info: Info) -> Bridge {
        Bridge {
            current,
            recent,
            info,
            uploaded: std::collections::HashMap::new(),
            last_exchange: None,
            last_activity_ms: None,
            new_thread_after_ms: None,
            limits: Limits::default(),
            status_line: false,
            stream: true,
            delivery: Delivery::Messages,
            status: None,
            loaded: HashSet::new(),
            connected: false,
            phase: Phase::Idle,
            queue: VecDeque::new(),
            approvals: VecDeque::new(),
            stale: false,
            last_code: rand::random::<u32>() % 9000,
            airgapped_since: None,
            desk_work: false,
            desk_opening: false,
            missed_while_airgapped: 0,
            down_since: None,
            not_served: None,
            down_notified: false,
            commands: Vec::new(),
            lost_answer: false,
            stop_unsaid: None,
            stop_sequence: 0,
        }
    }

    /// Whether messages are edited as a turn goes (`edit` delivery).
    fn edits(&self) -> bool {
        self.delivery == Delivery::Edit
    }

    /// When a turn's first progress note is due, from `now`: a minute in `edit` delivery, where
    /// the status line stands in for the notes first; 20 s of silence in `messages` delivery.
    fn first_progress(&self, now: u64) -> u64 {
        now + if self.edits() { FIRST_PROGRESS_MS } else { MESSAGES_PROGRESS_MS }
    }

    pub fn is_busy(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    /// Whether a question is in hand or waits its turn.
    pub fn has_questions(&self) -> bool {
        self.is_busy() || !self.queue.is_empty()
    }

    pub fn airgapped(&self) -> bool {
        self.airgapped_since.is_some()
    }

    /// The thread a turn is running in, for the driver's poll of its air-gap level (§11).
    pub fn running_thread(&self) -> Option<&str> {
        match &self.phase {
            Phase::Running { thread, stopping: false, .. } => Some(thread),
            _ => None,
        }
    }

    fn approval_pending(&self) -> bool {
        !self.approvals.is_empty()
    }

    /// A question the owner has read closes without their answer. That answer may be on its way.
    fn withdrawn(&mut self, closes: impl Fn(&Approval) -> bool) {
        self.stale |= self.approvals.iter().any(|approval| approval.shown && closes(approval));
    }

    /// Whether an answer to a question may still be on its way: one is shown and open, or closed
    /// without the owner's answer.
    pub fn answer_may_be_coming(&self) -> bool {
        self.stale || self.approvals.iter().any(|approval| approval.shown)
    }

    /// An earlier bridge ended while an answer might still come: the next card takes its code.
    pub fn earlier_card_open(&mut self) {
        self.stale = true;
    }

    fn push_approval(&mut self, mut approval: Approval) {
        // Counted on, so that the code of a closed question does not come back soon.
        self.last_code = (self.last_code + 1 + rand::random::<u32>() % 90) % 9000;
        approval.code = format!("{}", 1000 + self.last_code);
        approval.waited = !self.approvals.is_empty();
        if !self.approvals.is_empty() {
            for existing in &mut self.approvals {
                if let Some(auto) = &mut existing.automation {
                    auto.ambiguous = true;
                }
            }
            if let Some(auto) = &mut approval.automation {
                auto.ambiguous = true;
            }
        }
        self.approvals.push_back(approval);
    }

    /// An answer that names its question: `YES <code>`, `NO <code>`, or a repository's number and the
    /// code. True when the text was one, whether or not such a question is open.
    fn answer_by_name(&mut self, text: &str, actions: &mut Vec<Action>) -> bool {
        let words: Vec<&str> = text.trim().trim_end_matches(['.', '!']).split_whitespace().collect();
        let (word, code) = match words.as_slice() {
            [word, code] => (*word, *code),
            _ => return false,
        };
        let yes_or_no = crate::automation_tool::parse_automation_confirmation(word).map(|(yes, _)| yes);
        let number = word.parse::<usize>().ok().filter(|_| word.bytes().all(|b| b.is_ascii_digit()));
        let automation = self.approvals.iter().position(|a| a.automation.as_ref().is_some_and(|auto| auto.code.eq_ignore_ascii_case(code)));
        if let (Some(at), Some(yes)) = (automation, yes_or_no) {
            self.answered(at, yes, actions);
            return true;
        }
        if yes_or_no.is_some() && self.approvals.iter().any(|a| a.automation.is_some()) && !self.approvals.iter().any(|a| a.shown && a.code == code) {
            actions.push(Action::Notice("No open scheduled automation request matches that confirmation code.".to_string()));
            return true;
        }
        if code.len() != 4 || !code.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let yes_or_no = yes_or_no.or(match word.to_ascii_lowercase().as_str() {
            "y" => Some(true),
            "n" => Some(false),
            _ => None,
        });
        let Some(at) = self.approvals.iter().position(|a| a.shown && a.automation.is_none() && a.code == code) else {
            if yes_or_no.is_some() {
                actions.push(Action::Notice(format!("No open question has the code {code}; nothing was answered.")));
            }
            return yes_or_no.is_some();
        };
        let choosing = matches!(&self.approvals[at].local, Some(Local::Night { repos, .. }) if repos.len() > 1);
        match (yes_or_no, number) {
            (Some(yes), _) if !(choosing && yes) => self.answered(at, yes, actions),
            (None, Some(number)) if choosing => self.repository_chosen(at, number, actions),
            // A YES names no repository, and a number answers no question of yes or no.
            _ => actions.push(Action::Notice(self.approvals[at].card(true))),
        }
        true
    }

    /// A plain answer while the open question has to be named: it is asked again, and nothing is answered.
    fn asked_again(&self, actions: &mut Vec<Action>) -> bool {
        match self.approvals.front() {
            Some(open) if open.by_name && open.automation.is_none() => {
                actions.push(Action::Notice(format!("{BY_NAME}{}", open.card(true))));
                true
            }
            _ => false,
        }
    }

    /// The owner chose repository `number` for a Night Shift task.
    fn repository_chosen(&mut self, at: usize, number: usize, actions: &mut Vec<Action>) {
        let Some(Approval { local: Some(Local::Night { task, repos }), .. }) = self.approvals.remove(at) else { return };
        self.stale = false;
        match number.checked_sub(1).and_then(|n| repos.get(n)) {
            Some((repo, _)) => actions.push(Action::NightAdd { repo: repo.clone(), task }),
            None => actions.push(Action::Notice(format!("There is no repository {number}; nothing was queued."))),
        }
        self.show_next_approval(actions);
    }

    /// The owner answered this question, and no other, with yes or no.
    fn answered(&mut self, at: usize, yes: bool, actions: &mut Vec<Action>) {
        let Some(approval) = self.approvals.remove(at) else { return };
        self.stale = false;
        match (approval.local, approval.automation) {
            (Some(Local::File { thread, name }), _) if yes => actions.push(Action::SendFile { thread, name }),
            (Some(Local::File { .. }), _) => actions.push(Action::Notice("Not sent; it stays in the thread's folder.".to_string())),
            (Some(Local::Night { task, repos }), _) if yes && repos.len() == 1 => actions.push(Action::NightAdd { repo: repos[0].0.clone(), task }),
            (Some(Local::Night { .. }), _) => actions.push(Action::Notice("Not queued.".to_string())),
            (None, Some(auto)) if yes => actions.push(Action::AutomationMutate { id: approval.id, method: auto.method, path: auto.path, body: auto.body }),
            (None, Some(_)) => {
                actions.push(Action::AnswerApproval {
                    id: approval.id,
                    result: crate::automation_tool::tool_reply(false, "The user declined the scheduled automation change."),
                });
                actions.push(Action::Notice("Declined.".to_string()));
            }
            (None, None) => {
                let decision = if yes { "accept" } else { "decline" };
                actions.push(Action::AnswerApproval { id: approval.id, result: json!({ "decision": decision }) });
            }
        }
        self.show_next_approval(actions);
    }

    /// One message from the owner, already through the gate.
    pub fn on_message(&mut self, message: OwnerMessage, now: u64) -> Vec<Action> {
        if self.airgapped() {
            // Air-gapped: nothing is sent, not even a receipt (§11).
            self.missed_while_airgapped += 1;
            return Vec::new();
        }
        let mut actions = vec![Action::Receipt(message.timestamp)];
        if message.attachments.is_empty() && self.approval_pending() && self.answer_by_name(&message.text, &mut actions) {
            return actions;
        }
        let input = if message.attachments.is_empty() {
            command::parse(&message.text, self.approval_pending())
        } else {
            Input::Question(message.text.clone())
        };
        match input {
            Input::Yes | Input::No => {
                if let Some(front_auto) = self.approvals.front().and_then(|a| a.automation.as_ref()) {
                    let exact = matches!(crate::automation_tool::parse_automation_confirmation(&message.text), Some((_, None)));
                    if !exact {
                        actions.push(Action::Notice(format!(
                            "Reply YES or NO (or YES {} / NO {}) to answer the scheduled automation request.",
                            front_auto.code, front_auto.code
                        )));
                        return actions;
                    }
                    if front_auto.ambiguous || self.approvals.len() > 1 {
                        actions.push(Action::Notice(format!(
                            "Multiple requests were open; reply YES {} or NO {} to answer the scheduled automation request.",
                            front_auto.code, front_auto.code
                        )));
                        return actions;
                    }
                }
                if self.asked_again(&mut actions) {
                    return actions;
                }
                if let Some(Approval { local: Some(Local::Night { repos, .. }), .. }) = self.approvals.front()
                    && input == Input::Yes
                    && repos.len() > 1
                {
                    // Several repositories: YES names none, so the question stays.
                    actions.push(Action::Notice(format!("Reply with the repository's number (1–{}), or NO.", repos.len())));
                    return actions;
                }
                self.answered(0, input == Input::Yes, &mut actions);
            }
            Input::Stop => actions.extend(self.stop()),
            Input::New => {
                self.current = None;
                actions.push(Action::Notice("New thread. (The last one stays in your history.)".to_string()));
                actions.push(Action::Save);
            }
            Input::Status => actions.push(Action::Notice(self.status(now))),
            Input::Threads => actions.push(Action::Notice(self.threads_text())),
            // Switched to only once `ragon web` says the thread is not air-gapped (§11).
            Input::Use(n) => match self.recent.get(n - 1).cloned() {
                Some(thread) => actions.push(Action::CheckUse { thread: thread.id, title: thread.title }),
                None => actions.push(Action::Notice(format!("There is no thread {n}. /threads lists them."))),
            },
            Input::Help if self.desk_work => actions.push(Action::Notice(format!(
                "{}\n/desk <task> — work in the desk folder on your machine.", command::HELP,
            ))),
            Input::Help => actions.push(Action::Notice(command::HELP.to_string())),
            Input::Night(rest) => {
                let (verb, task) = rest.split_once(char::is_whitespace).map(|(v, t)| (v, t.trim())).unwrap_or((rest.as_str(), ""));
                match verb {
                    "add" if !task.is_empty() => {
                        let task = with_context(task, self.last_exchange.as_ref());
                        actions.push(Action::NightRepos { task });
                    }
                    "status" | "list" => actions.push(Action::NightStatus),
                    _ => actions.push(Action::Notice("/night add <task> queues a task for Night Shift tonight; /night status shows the queue.".to_string())),
                }
            }
            Input::Desk(_) if !self.desk_work => {
                actions.push(Action::Notice("Desk work from the phone is off in the primary configuration.".to_string()));
            }
            Input::Desk(task) => {
                if task.is_empty() {
                    actions.push(Action::Notice("Say the task after the command: /desk make a one-page summary of notes.docx".to_string()));
                } else if self.is_busy() || !self.queue.is_empty() || !self.connected || self.approval_pending() {
                    actions.push(Action::Notice("Desk work starts a thread of its own: wait for the current answer (or /stop it), then send /desk again.".to_string()));
                } else {
                    self.current = None;
                    self.desk_opening = true;
                    let desk = OwnerMessage { text: task, attachments: Vec::new(), timestamp: message.timestamp };
                    actions.push(Action::Save);
                    actions.extend(self.question(desk, now));
                    self.desk_opening = false;
                }
            }
            Input::Auto(rest) => match parse_auto_op(&rest) {
                Ok(op) => actions.push(Action::Auto(op)),
                Err(help) => actions.push(Action::Notice(help.to_string())),
            },
            Input::Choice(n) => {
                // A number answers a pending choice of repository; a pending YES/NO question
                // takes YES or NO, so the number is asked as a question there.
                let choosing = matches!(self.approvals.front(), Some(Approval { local: Some(Local::Night { repos, .. }), .. }) if repos.len() > 1);
                if choosing {
                    if !self.asked_again(&mut actions) {
                        self.repository_chosen(0, n, &mut actions);
                    }
                } else if let Some(front_auto) = self.approvals.front().and_then(|a| a.automation.as_ref()) {
                    actions.push(Action::Notice(format!(
                        "Reply YES {} or NO {} to answer the scheduled automation request.",
                        front_auto.code, front_auto.code
                    )));
                } else {
                    let again = OwnerMessage { text: message.text.clone(), attachments: Vec::new(), timestamp: message.timestamp };
                    actions.extend(self.question(again, now));
                }
            }
            Input::Question(_) => actions.extend(self.question(message, now)),
        }
        actions
    }

    /// A question after a long silence goes to a new thread, said in one line (§19.2): the morning
    ///, a screenshot was read as part of a two-day-old thread about songs.
    fn fresh_after_silence(&mut self, now: u64) -> Vec<Action> {
        let (Some(_), Some(gap)) = (&self.current, self.new_thread_after_ms) else { return Vec::new() };
        let silence = self.last_activity_ms.map(|last| now.saturating_sub(last));
        if silence.is_some_and(|silence| silence < gap) {
            return Vec::new();
        }
        self.current = None;
        let since = silence.map(|ms| format!(" (the last message was {} ago)", duration(ms))).unwrap_or_default();
        vec![Action::Notice(format!("New thread{since}; /use 2 to go back.")), Action::Save]
    }

    /// Starts work on one question: opens its thread if needed, else starts the turn.
    /// The owner sees at once that it is taken: the status line opens, or typing starts while the
    /// thread opens (§19.8); earlier nothing showed until the thread was open.
    fn begin(&mut self, message: OwnerMessage, now: u64) -> Vec<Action> {
        let mut actions = Vec::new();
        self.commands.clear();
        if self.status_line && self.edits() && self.status.is_none() {
            self.status = Some(Status { last_ms: now, shown: String::new(), updates: 0, streamed: 0 });
            actions.push(Action::Status(StatusLine::Open(WORKING.to_string())));
        }
        let typing = if self.status_line && self.edits() { None } else { Some(Action::Typing(true)) };
        match self.current.clone() {
            None => {
                self.phase = Phase::Opening { message, fresh: true };
                actions.extend(typing);
                actions.push(if self.desk_opening { Action::StartDeskThread } else { Action::StartThread });
            }
            Some(thread) if !self.loaded.contains(&thread) => {
                self.phase = Phase::Opening { message, fresh: false };
                actions.extend(typing);
                actions.push(Action::ResumeThread(thread));
            }
            Some(thread) => actions.extend(self.run(thread, message, now)),
        }
        actions
    }

    /// The question in hand is done: its status line gives way to the next message.
    fn close_status(&mut self, actions: &mut Vec<Action>) {
        if self.status.take().is_some() {
            actions.push(Action::Status(StatusLine::Close));
        }
    }

    fn run(&mut self, thread: String, message: OwnerMessage, now: u64) -> Vec<Action> {
        if message.text.trim().is_empty() && message.attachments.is_empty() {
            // Never an empty turn: the model would answer something it was not asked.
            self.phase = Phase::Idle;
            return self.next(now);
        }
        let with_attachments = !message.attachments.is_empty();
        // A turn that was dropped unanswered takes its /stop with it.
        self.stop_unsaid = None;
        self.phase = Phase::Running {
            thread: thread.clone(),
            turn: None,
            started_ms: now,
            last_typing_ms: now,
            next_progress_ms: self.first_progress(now),
            answer: String::new(),
            activity: None,
            queue_position: None,
            stopping: false,
            uploading: with_attachments.then(|| message.text.clone()),
            watch: Watch::new(now),
            limit_reason: None,
            added: Vec::new(),
            asked: message.text.clone(),
            withheld: false,
        };
        if with_attachments {
            vec![Action::Typing(true), Action::Upload { thread, attachments: message.attachments }]
        } else {
            vec![Action::Typing(true), Action::StartTurn { thread, text: message.text, images: Vec::new() }]
        }
    }

    /// A question: to a new thread after a silence, into the answer in hand, queued, or begun.
    fn question(&mut self, message: OwnerMessage, now: u64) -> Vec<Action> {
        if self.not_served.is_some() {
            return vec![Action::Notice(NOT_SERVED.to_string())];
        }
        let mut actions = Vec::new();
        if !self.is_busy() && self.queue.is_empty() {
            actions.extend(self.fresh_after_silence(now));
        }
        self.last_activity_ms = Some(now);
        if self.connected && self.is_busy() && let Some(merged) = self.merge(message.clone()) {
            actions.extend(merged);
        } else if self.is_busy() || !self.connected {
            if self.queue.len() >= QUEUE_LIMIT {
                actions.push(Action::Notice(format!("{QUEUE_LIMIT} questions are already waiting; send this again once they're answered.")));
            } else {
                self.queue.push_back(message);
                let why = if self.connected { "I'll take it next. /stop to interrupt." } else { "Ragon's web server isn't answering yet; I'll ask as soon as it is." };
                actions.push(Action::Notice(format!("Queued; {why}")));
            }
        } else {
            actions.extend(self.begin(message, now));
        }
        actions
    }

    /// A quick follow-up joins the question in hand instead of waiting as a turn of its own
    /// (§19.4): while its thread opens or its attachments upload, its text is added to the
    /// question; while the answer runs, it is steered in (`turn/steer`), at once or as soon as the
    /// turn's id is known. Returns None when it cannot join: an attachment after the question has
    /// gone, an approval waiting, a stop under way, or the final turn after a time-out, so it waits
    /// as the next question.
    fn merge(&mut self, message: OwnerMessage) -> Option<Vec<Action>> {
        if self.approval_pending() {
            return None;
        }
        match &mut self.phase {
            Phase::Idle => None,
            Phase::Opening { message: opening, .. } => {
                join(&mut opening.text, &message.text);
                opening.attachments.extend(message.attachments);
                Some(Vec::new())
            }
            Phase::Running { stopping: true, .. } => None,
            Phase::Running { watch, .. } if watch.final_turn => None,
            Phase::Running { .. } if !message.attachments.is_empty() => None,
            Phase::Running { uploading: Some(text), .. } => {
                join(text, &message.text);
                Some(Vec::new())
            }
            Phase::Running { thread, turn: Some(turn), .. } => Some(vec![Action::AddToTurn { thread: thread.clone(), turn: turn.clone(), text: message.text }]),
            Phase::Running { added, .. } => {
                added.push(message.text);
                Some(Vec::new())
            }
        }
    }

    /// Takes the queued questions, if the bridge is free: all of them, as one question (§19.4).
    fn next(&mut self, now: u64) -> Vec<Action> {
        if self.is_busy() || !self.connected || self.airgapped() {
            return Vec::new();
        }
        let Some(mut first) = self.queue.pop_front() else { return Vec::new() };
        while let Some(more) = self.queue.pop_front() {
            join(&mut first.text, &more.text);
            first.attachments.extend(more.attachments);
        }
        self.begin(first, now)
    }

    fn stop(&mut self) -> Vec<Action> {
        let mut actions = Vec::new();
        let dropped = self.queue.len();
        self.queue.clear();
        self.withdrawn(|_| true);
        while let Some(approval) = self.approvals.pop_front() {
            if approval.local.is_none() {
                let result = approval.declined_payload("cancel", "Stopped.");
                actions.push(Action::AnswerApproval { id: approval.id, result });
            }
        }
        match &mut self.phase {
            Phase::Running { thread, turn, stopping, .. } => {
                *stopping = true;
                // "Stopped." waits for the answer to this specific owner request.
                self.stop_sequence += 1;
                self.stop_unsaid = Some(self.stop_sequence);
                if let Some(turn) = turn {
                    actions.push(Action::Interrupt { thread: thread.clone(), turn: turn.clone(), owner_stop: self.stop_unsaid });
                }
                actions.push(Action::Typing(false));
                self.close_status(&mut actions);
            }
            Phase::Opening { .. } => {
                self.phase = Phase::Idle;
                self.close_status(&mut actions);
                actions.push(Action::Notice("Stopped.".to_string()));
            }
            Phase::Idle if dropped > 0 => actions.push(Action::Notice("Stopped; the queue is empty.".to_string())),
            Phase::Idle => actions.push(Action::Notice("Nothing is running.".to_string())),
        }
        actions
    }

    /// The thread an action was about to reach is air-gapped, or its level unknown (§11): the work
    /// in hand on it stops, unanswered and unrelayed, and what waited for it is dropped. A thread
    /// known to be at `on` is left, so the next question starts a new one; one whose level could
    /// not be read stays current, to be asked again with the next message.
    fn sealed(&mut self, thread: String, known: bool) -> Vec<Action> {
        let mut actions = Vec::new();
        let ours = match &self.phase {
            Phase::Opening { fresh: false, .. } => self.current.as_deref() == Some(thread.as_str()),
            Phase::Running { thread: running, .. } => *running == thread,
            _ => false,
        };
        if ours {
            if let Phase::Running { turn: Some(turn), stopping: false, .. } = &self.phase {
                actions.push(Action::Interrupt { thread: thread.clone(), turn: turn.clone(), owner_stop: None });
            }
            self.phase = Phase::Idle;
            self.queue.clear();
            self.withdrawn(|_| true);
            while let Some(approval) = self.approvals.pop_front() {
                if approval.local.is_none() {
                    let result = approval.declined_payload("cancel", "The thread is air-gapped.");
                    actions.push(Action::AnswerApproval { id: approval.id, result });
                }
            }
            actions.push(Action::Typing(false));
            self.close_status(&mut actions);
        }
        if known {
            self.loaded.remove(&thread);
            if self.current.as_deref() == Some(thread.as_str()) {
                self.current = None;
                actions.push(Action::Save);
            }
            actions.push(Action::Notice("This thread is air-gapped (/airgapped on in Ragon), so it isn't used from the phone; nothing was sent. Your next message starts a new thread.".to_string()));
        } else {
            actions.push(Action::Notice("Ragon's web server did not say whether this thread is air-gapped, so nothing was sent. Try again in a moment.".to_string()));
        }
        actions
    }

    fn show_next_approval(&mut self, actions: &mut Vec<Action>) {
        if let Some(next) = self.approvals.front_mut()
            && !next.shown
        {
            next.shown = true;
            // A YES that is on its way may be meant for the question before.
            next.by_name = self.stale || next.waited;
            if let Some(auto) = &mut next.automation {
                auto.ambiguous |= next.by_name;
            }
            let why = if next.by_name && next.automation.is_none() { BY_NAME } else { "" };
            actions.push(Action::Notice(format!("{why}{}", next.card(next.by_name))));
        }
    }

    /// One event from the agent side.
    pub fn on_agent(&mut self, event: AgentEvent, now: u64) -> Vec<Action> {
        let mut actions = Vec::new();
        match event {
            AgentEvent::Connected => {
                self.connected = true;
                self.not_served = None;
                self.down_since = None;
                if std::mem::take(&mut self.down_notified) && !self.airgapped() {
                    actions.push(Action::Notice("Ragon's web server is answering again.".to_string()));
                }
                // Back before the notice that the server is down, which would have said it.
                if std::mem::take(&mut self.lost_answer) && !self.airgapped() {
                    actions.push(Action::Notice("The connection to Ragon's web server dropped and the answer in progress was lost; send the question again.".to_string()));
                }
                actions.extend(self.next(now));
            }
            AgentEvent::Disconnected => {
                if self.connected {
                    self.down_since = Some(now);
                }
                self.connected = false;
                self.loaded.clear();
                self.withdrawn(|_| true);
                self.approvals.clear();
                match std::mem::replace(&mut self.phase, Phase::Idle) {
                    // Not started yet: ask again once the server is back.
                    Phase::Opening { message, .. } => self.queue.push_front(message),
                    Phase::Running { stopping: true, .. } if self.stop_unsaid.take().is_some() && !self.airgapped() => {
                        actions.push(Action::Notice("Could not stop it: the connection to Ragon's web server was lost.".to_string()));
                    }
                    Phase::Running { stopping: false, .. } => {
                        self.lost_answer = true;
                        // The notice that the server is down says so in the status line's place.
                        self.close_status(&mut actions);
                    }
                    _ => {}
                }
            }
            AgentEvent::NotServed => {
                // What waited was meant for the account this bridge had.
                self.queue.clear();
                self.down_since = None;
                self.down_notified = false;
                self.lost_answer = false;
                let told = self.not_served.get_or_insert(false);
                if !*told && self.airgapped_since.is_none() {
                    *told = true;
                    actions.push(Action::Notice(NOT_SERVED.to_string()));
                }
            }
            AgentEvent::ThreadReady { thread } => {
                if let Phase::Opening { message, fresh } = std::mem::replace(&mut self.phase, Phase::Idle) {
                    self.loaded.insert(thread.clone());
                    if fresh {
                        self.current = Some(thread.clone());
                        self.recent.retain(|t| t.id != thread);
                        self.recent.insert(0, ThreadRef { id: thread.clone(), title: title_of(&message.text) });
                        self.recent.truncate(RECENT_LIMIT);
                        actions.push(Action::Save);
                    }
                    actions.extend(self.run(thread, message, now));
                }
            }
            AgentEvent::ThreadFailed { error } if (error.contains("no prompt named \"chat\"") || error.contains("window tool")) && matches!(self.phase, Phase::Opening { fresh: true, .. }) => {
                // A `ragon web` from before the phone prompt or windowTools: an Ask thread, as before.
                actions.push(Action::StartAskThread);
            }
            AgentEvent::ThreadFailed { error } => {
                if let Phase::Opening { fresh, .. } = std::mem::replace(&mut self.phase, Phase::Idle) {
                    if !fresh {
                        // A thread that will not resume is left; the next question starts a new one.
                        self.current = None;
                        actions.push(Action::Save);
                    }
                    self.close_status(&mut actions);
                    actions.push(Action::Notice(format!("Couldn't open the thread: {error}")));
                    actions.extend(self.next(now));
                }
            }
            AgentEvent::TurnStarted { thread, turn } => {
                if let Phase::Running { thread: running, turn: slot, stopping, added, .. } = &mut self.phase
                    && *running == thread
                {
                    *slot = Some(turn.clone());
                    if *stopping {
                        actions.push(Action::Interrupt { thread, turn, owner_stop: self.stop_unsaid });
                    } else if !added.is_empty() {
                        let text = std::mem::take(added).join("\n\n");
                        actions.push(Action::AddToTurn { thread, turn, text });
                    }
                }
            }
            AgentEvent::Activity { thread, text } => {
                if let Phase::Running { thread: running, activity, .. } = &mut self.phase
                    && *running == thread
                {
                    *activity = Some(text);
                }
            }
            AgentEvent::QueuePosition { thread, turn, position } => {
                if let Phase::Running { thread: running, turn: Some(active), queue_position, watch, .. } = &mut self.phase
                    && *running == thread && *active == turn
                {
                    watch.queued(position.is_some(), now);
                    *queue_position = position;
                }
            }
            AgentEvent::Delta { thread, text } => {
                if let Phase::Running { thread: running, answer, watch, .. } = &mut self.phase
                    && *running == thread
                {
                    // Its first word shows the seat, also when that was not told.
                    watch.queued(false, now);
                    answer.push_str(&text);
                }
            }
            // Only the matching owner request may answer a pending /stop.
            AgentEvent::Interrupted { thread, turn, owner_stop } => {
                if owner_stop.is_some()
                    && self.stop_unsaid == owner_stop
                    && matches!(&self.phase, Phase::Running { thread: t, turn: Some(u), .. } if *t == thread && *u == turn)
                {
                    self.stop_unsaid = None;
                    actions.push(Action::Notice("Stopped.".to_string()));
                }
            }
            AgentEvent::InterruptFailed { thread, turn, owner_stop, error } => {
                if owner_stop.is_some()
                    && self.stop_unsaid == owner_stop
                    && let Phase::Running { thread: running, turn: Some(active), stopping, withheld, .. } = &mut self.phase
                    && *running == thread
                    && *active == turn
                {
                    self.stop_unsaid = None;
                    *stopping = *withheld;
                    actions.push(Action::Notice(format!("Could not stop it: {error}")));
                }
            }
            AgentEvent::TurnCompleted { thread, outcome } => {
                let running = matches!(&self.phase, Phase::Running { thread: t, .. } if *t == thread);
                // The completion can arrive before the reply to the interrupt.
                let unanswered = running && self.stop_unsaid.take().is_some();
                let interrupted = outcome == TurnOutcome::Interrupted;
                if running && let Phase::Running { answer, stopping, watch, limit_reason, started_ms, asked, withheld, .. } = std::mem::replace(&mut self.phase, Phase::Idle) {
                    // The agent's requests end with its turn; the bridge's own offers stay.
                    self.withdrawn(|a| a.local.is_none());
                    self.approvals.retain(|a| a.local.is_some());
                    self.last_activity_ms = Some(now);
                    // Stopped by the owner or by a bound: the commands it started end too (the server's
                    // interrupt leaves them running).
                    let items = std::mem::take(&mut self.commands);
                    if (stopping || (limit_reason.is_some() && outcome != TurnOutcome::Completed)) && !items.is_empty() {
                        actions.push(Action::EndCommands { thread: thread.clone(), items });
                    }
                    if withheld {
                        actions.extend(self.next(now));
                        return actions;
                    }
                    if unanswered && interrupted && !self.airgapped() {
                        actions.push(Action::Notice("Stopped.".to_string()));
                    }
                    // Interrupted by its bounds (limits.rs): a final turn asks for the answer from what
                    // was found; the final turn out of time too ends with what it wrote.
                    if let Some(reason) = limit_reason.filter(|_| outcome != TurnOutcome::Completed && !stopping && !self.airgapped()) {
                        if !watch.final_turn {
                            // What it wrote so far is kept, marked, before the final turn (MOONSHOT D9).
                            if !answer.trim().is_empty() {
                                actions.push(Action::Reply(format::reply(&format!("{}\n\n(cut off: {reason})", answer.trim()))));
                            }
                            self.phase = Phase::Running {
                                thread: thread.clone(),
                                turn: None,
                                started_ms: now,
                                last_typing_ms: now,
                                next_progress_ms: self.first_progress(now),
                                answer: String::new(),
                                activity: None,
                                queue_position: None,
                                stopping: false,
                                uploading: None,
                                watch: Watch::final_turn(now),
                                limit_reason: None,
                                added: Vec::new(),
                                asked: asked.clone(),
                                withheld: false,
                            };
                            actions.push(Action::StartTurn { thread, text: limits::final_text(&reason), images: Vec::new() });
                            return actions;
                        }
                        actions.push(Action::Typing(false));
                        self.close_status(&mut actions);
                        if !answer.trim().is_empty() {
                            actions.push(Action::Reply(format::reply(answer.trim())));
                        }
                        actions.push(Action::Notice(limits::GAVE_UP.to_string()));
                        actions.extend(self.next(now));
                        return actions;
                    }
                    let stopped = stopping && (!unanswered || interrupted);
                    // The owner's /stop keeps what was written, marked (MOONSHOT D9).
                    if stopped && !self.airgapped() && !answer.trim().is_empty() {
                        actions.push(Action::Reply(format::reply(&format!("{}\n\n(stopped)", answer.trim()))));
                    }
                    if !self.airgapped() && !stopped {
                        actions.push(Action::Typing(false));
                        self.close_status(&mut actions);
                        match outcome {
                            // A benchmark run holds the model: the question is refused, not let through
                            // the gate (the owner's decision), and the owner is told when to
                            // ask again. The gate's own hint (`night pause`) is not passed on.
                            TurnOutcome::Failed(error) if let Some(details) = benchmark_holds_model(&error) => actions.push(Action::Notice(format!(
                                "The model on {} is busy with a benchmark run ({details}), so this question was not answered. Ask again when the run has finished.",
                                self.node()
                            ))),
                            TurnOutcome::Failed(error) if model_server_down(&error) => actions.push(Action::Notice(format!(
                                "The model server on {} isn't answering (`ragon-admin server start` on the node).",
                                self.node()
                            ))),
                            TurnOutcome::Failed(error) => actions.push(Action::Notice(format!("The answer failed: {error}"))),
                            TurnOutcome::Interrupted => actions.push(Action::Notice("The answer failed: interrupted".to_string())),
                            TurnOutcome::Completed if answer.trim().is_empty() => actions.push(Action::Notice("(Ragon finished without writing an answer.)".to_string())),
                            TurnOutcome::Completed => {
                                self.last_exchange = Some((asked.clone(), answer.trim().to_string()));
                                actions.push(Action::Reply(format::reply(answer.trim())));
                                // Files it made and named are looked for, to offer back (§19.6).
                                actions.push(Action::FindFiles { thread: thread.clone(), since_ms: started_ms, answer: answer.trim().to_string() });
                            }
                        }
                    }
                    actions.extend(self.next(now));
                }
            }
            AgentEvent::UseChecked { thread, title, on } => match on {
                Some(false) => {
                    self.current = Some(thread);
                    self.last_activity_ms = Some(now);
                    actions.push(Action::Notice(format!("Continuing: {title}")));
                    actions.push(Action::Save);
                }
                Some(true) => actions.push(Action::Notice(format!("Not switched: “{title}” is air-gapped (/airgapped on in Ragon), so it isn't used from the phone."))),
                None => actions.push(Action::Notice("Not switched: Ragon's web server did not say whether that thread is air-gapped. Try again in a moment.".to_string())),
            },
            AgentEvent::ThreadSealed { thread, known } => actions.extend(self.sealed(thread, known)),
            AgentEvent::NightRepos { task, repos } => {
                if repos.is_empty() {
                    actions.push(Action::Notice(NO_NIGHT_REPOS.to_string()));
                    return actions;
                }
                const SHOWN: usize = 400;
                // Between whole characters, emoji and accents included.
                let limit = task.char_indices().nth(SHOWN).map_or(task.len(), |(at, _)| at);
                let end = task.grapheme_indices(true).map(|(at, one)| at + one.len()).take_while(|end| *end <= limit).last().unwrap_or(0);
                let left = task[end..].chars().count();
                let mut preview = marked(&task[..end]);
                if left > 0 {
                    preview = format!("⚠️ The last {left} characters of the task are not shown.\n{preview}");
                }
                let place = if repos.len() == 1 { format!(", in {}", field(&repos[0].1)) } else { String::new() };
                let text = format!("Queue this for Night Shift tonight{place}?\n\n{preview}");
                let approval = Approval { local: Some(Local::Night { task, repos }), ..Approval::new(Value::Null, text, now) };
                if approval.too_long() {
                    actions.push(Action::Notice(TOO_LONG_TO_APPROVE.to_string()));
                    return actions;
                }
                self.push_approval(approval);
                self.show_next_approval(&mut actions);
            }
            AgentEvent::Made { thread, files, answer } => {
                if self.airgapped() {
                    return actions;
                }
                let uploaded = self.uploaded.get(&thread).cloned().unwrap_or_default();
                let mut offered = 0;
                for (name, bytes) in files {
                    let base = name.rsplit('/').next().unwrap_or(&name).to_string();
                    if uploaded.contains(&name) || !answer.contains(&base) || offered >= MAX_OFFERS {
                        continue;
                    }
                    offered += 1;
                    if bytes > FILE_LIMIT {
                        actions.push(Action::Notice(format!("Ragon made {} ({}), larger than Signal takes, so it stays in the thread's folder.", field(&name), size(bytes))));
                        continue;
                    }
                    let text = format!("Ragon made {} ({}).", field(&name), size(bytes));
                    let approval = Approval { local: Some(Local::File { thread: thread.clone(), name }), ..Approval::new(Value::Null, text, now) };
                    if approval.too_long() {
                        actions.push(Action::Notice(TOO_LONG_TO_APPROVE.to_string()));
                        continue;
                    }
                    self.push_approval(approval);
                }
                self.show_next_approval(&mut actions);
            }
            AgentEvent::SteerFailed { thread: _, text } => {
                // The turn was ending: the follow-up is the next question, taken when it ends.
                self.queue.push_front(OwnerMessage { text, attachments: Vec::new(), timestamp: now });
                actions.extend(self.next(now));
            }
            AgentEvent::ToolStarted { thread, item, command } => {
                if let Phase::Running { thread: running, watch, .. } = &mut self.phase
                    && *running == thread
                {
                    watch.tool_started(&item, command.as_deref(), now);
                    if command.is_some() {
                        self.commands.push(item);
                    }
                }
            }
            AgentEvent::ToolCompleted { thread, item } => {
                if let Phase::Running { thread: running, watch, .. } = &mut self.phase
                    && *running == thread
                {
                    watch.tool_completed(&item);
                }
            }
            AgentEvent::Uploaded { thread, uploads } => {
                let waiting = match &mut self.phase {
                    Phase::Running { thread: running, uploading, stopping, .. } if *running == thread => uploading.take().map(|text| (text, *stopping)),
                    _ => None,
                };
                for upload in &uploads {
                    if let Some(path) = &upload.path
                        && let Some(name) = std::path::Path::new(path).file_name()
                    {
                        self.uploaded.entry(thread.clone()).or_default().insert(name.to_string_lossy().into_owned());
                    }
                }
                if let Some((text, stopping)) = waiting {
                    // Voice notes first: their text joins the question, said back so a mis-hearing
                    // is seen (§19.5); a failure is said, and a voice note alone then asks nothing.
                    let (recordings, uploads): (Vec<Uploaded>, Vec<Uploaded>) = uploads.into_iter().partition(|u| u.heard.is_some());
                    let mut text = text;
                    for recording in &recordings {
                        match &recording.heard {
                            Some(Ok(heard)) => {
                                actions.push(Action::Notice(format!("Heard: {heard}")));
                                join(&mut text, heard);
                            }
                            Some(Err(reason)) => actions.push(Action::Notice(format!("I couldn't transcribe the voice message ({reason}); type the question instead."))),
                            None => {}
                        }
                    }
                    if !recordings.is_empty() && uploads.is_empty() && text.trim().is_empty() {
                        self.phase = Phase::Idle;
                        actions.push(Action::Typing(false));
                        self.close_status(&mut actions);
                        actions.extend(self.next(now));
                        return actions;
                    }
                    match compose(&text, &uploads) {
                        _ if stopping => {
                            self.phase = Phase::Idle;
                            actions.extend(self.next(now));
                        }
                        Composed::Turn { text, images } => actions.push(Action::StartTurn { thread, text, images }),
                        Composed::Refused(reply) => {
                            self.phase = Phase::Idle;
                            actions.push(Action::Typing(false));
                            self.close_status(&mut actions);
                            actions.push(Action::Notice(reply));
                            actions.extend(self.next(now));
                        }
                    }
                }
            }
            AgentEvent::Approval { id, thread, turn, kind, command, cwd, host, reason, item, files } => {
                if !matches!(
                    &self.phase,
                    Phase::Running { thread: running, turn: Some(active), stopping: false, .. }
                        if !thread.is_empty() && !turn.is_empty() && running == &thread && active == &turn
                ) {
                    actions.push(Action::AnswerApproval { id, result: kind.refusal() });
                    return actions;
                }
                if matches!(kind, ApprovalKind::Permissions | ApprovalKind::WiderCommand) || self.airgapped() {
                    actions.push(Action::AnswerApproval { id, result: kind.refusal() });
                    if !self.airgapped() {
                        actions.push(Action::Notice("Ragon asked for wider permissions; that is answered at a keyboard, not from a phone, so I declined.".to_string()));
                    }
                } else if kind == ApprovalKind::FileChange && files.is_empty() {
                    // Nobody approves what they were not shown.
                    actions.push(Action::AnswerApproval { id, result: kind.refusal() });
                    actions.push(Action::Notice("Ragon wants to change files, but it did not say which files, so it was declined. Answer such a request in the app.".to_string()));
                } else {
                    let what = match (kind, command) {
                        // A mark on every line says what belongs to the command.
                        (ApprovalKind::Command, Some(command)) => {
                            format!("⚠️ Ragon wants to run:\n{}", marked(&command))
                        }
                        (ApprovalKind::Command, None) => "⚠️ Ragon wants to run a command.".to_string(),
                        _ => {
                            let files: Vec<String> = files.iter().map(|file| file.lines(str::to_string)).collect();
                            format!("⚠️ Ragon wants to change files.\n{}", quoted(&files.join("\n")))
                        }
                    };
                    let mut text = what;
                    if let Some(cwd) = cwd {
                        let word = if kind == ApprovalKind::FileChange { "under" } else { "in" };
                        text.push_str(&format!("\n{word} {}", field(&cwd)));
                    }
                    if let Some(host) = host {
                        text.push_str(&format!("\nto reach {}", field(&host)));
                    }
                    if let Some(reason) = reason.filter(|r| !r.trim().is_empty()) {
                        text.push_str(&format!("\n({})", field(reason.trim())));
                    }
                    let files_of = (kind == ApprovalKind::FileChange).then_some((thread, item));
                    let approval = Approval { files_of, ..Approval::new(id, text, now) };
                    // Nobody approves what they were not shown.
                    if approval.too_long() {
                        actions.push(Action::AnswerApproval { id: approval.id, result: kind.refusal() });
                        actions.push(Action::Notice(TOO_LONG_TO_APPROVE.to_string()));
                        return actions;
                    }
                    self.push_approval(approval);
                    self.show_next_approval(&mut actions);
                }
            }
            // A yes to the question about the older list would allow what it does not show.
            AgentEvent::FilesProposed { thread, item } => {
                let older = (thread, item);
                let front = self.approvals.front().is_some_and(|a| a.files_of.as_ref() == Some(&older));
                self.withdrawn(|a| a.files_of.as_ref() == Some(&older));
                let (closed, open): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut self.approvals).into_iter().partition(|a| a.files_of.as_ref() == Some(&older));
                self.approvals = open;
                actions.extend(closed.into_iter().map(|a| Action::AnswerApproval { id: a.id, result: json!({ "decision": "decline" }) }));
                if front {
                    actions.push(Action::Notice("Ragon changed the list of files it asked about, so the older question was declined.".to_string()));
                    self.show_next_approval(&mut actions);
                }
            }
            AgentEvent::RequestResolved { id } => {
                let front_before = self.approvals.front().map(|a| a.id.clone());
                self.withdrawn(|a| a.local.is_none() && a.id == id);
                self.approvals.retain(|a| a.local.is_some() || a.id != id);
                if front_before.as_ref() == Some(&id) {
                    actions.push(Action::Notice("Answered elsewhere.".to_string()));
                    self.show_next_approval(&mut actions);
                }
            }
            AgentEvent::AutomationToolCall { id, thread, arguments } => {
                if self.airgapped() {
                    actions.push(Action::AnswerApproval {
                        id,
                        result: crate::automation_tool::tool_reply(false, "Ragon is air-gapped."),
                    });
                } else {
                    match crate::automation_tool::parse_call(&arguments, Some(&thread), None, None) {
                        Err(err) => {
                            actions.push(Action::AnswerApproval {
                                id,
                                result: crate::automation_tool::tool_reply(false, err),
                            });
                        }
                        Ok(crate::automation_tool::AutomationOp::View { id: filter_id }) => {
                            actions.push(Action::AutomationView { id, filter_id });
                        }
                        Ok(op) => {
                            let code = format!("{:08x}", rand::random::<u32>());
                            if let (Some(text), Some((method, path, body))) = (
                                crate::automation_tool::phone_question_with_code(&op, &code),
                                crate::automation_tool::mutation_request(&op),
                            ) {
                                if too_long(&text) {
                                    actions.push(Action::AnswerApproval { id, result: crate::automation_tool::tool_reply(false, TOO_LONG_TO_APPROVE) });
                                    actions.push(Action::Notice(TOO_LONG_TO_APPROVE.to_string()));
                                    return actions;
                                }
                                self.push_approval(Approval { automation: Some(PendingAutomation { method, path, body, code, ambiguous: false }), ..Approval::new(id, text, now) });
                                self.show_next_approval(&mut actions);
                            }
                        }
                    }
                }
            }
        }
        actions
    }

    /// The air-gap level at user level, as `ragon web` reports it (§11).
    pub fn on_airgap(&mut self, on: bool, now: u64) -> Vec<Action> {
        let mut actions = Vec::new();
        match (on, self.airgapped_since) {
            (true, None) => {
                self.airgapped_since = Some(now);
                self.queue.clear();
                // Nothing is sent at `on`, not even the line's last edit; the next question opens a new one.
                self.status = None;
                // What the air gap stops stays unrelayed, however its turn ends.
                self.stop_unsaid = None;
                self.withdrawn(|_| true);
                while let Some(approval) = self.approvals.pop_front() {
                    if approval.local.is_none() {
                        let result = approval.declined_payload("cancel", "Ragon is air-gapped.");
                        actions.push(Action::AnswerApproval { id: approval.id, result });
                    }
                }
                if let Phase::Running { thread, turn, stopping, withheld, .. } = &mut self.phase {
                    *stopping = true;
                    *withheld = true;
                    if let Some(turn) = turn {
                        actions.push(Action::Interrupt { thread: thread.clone(), turn: turn.clone(), owner_stop: None });
                    }
                }
                if matches!(self.phase, Phase::Opening { .. }) {
                    self.phase = Phase::Idle;
                }
            }
            (false, Some(since)) => {
                self.airgapped_since = None;
                let missed = std::mem::take(&mut self.missed_while_airgapped);
                let mut text = format!("Ragon was air-gapped for {}; nothing was sent or answered in that time.", duration(now.saturating_sub(since)));
                if missed > 0 {
                    text.push_str(&format!(" {missed} message(s) from then were not read; send again what you need."));
                }
                actions.push(Action::Notice(text));
                actions.extend(self.next(now));
            }
            _ => {}
        }
        actions
    }

    /// The clock: typing renewal, progress notes, approval timeouts, the web server's absence.
    pub fn on_tick(&mut self, now: u64) -> Vec<Action> {
        let mut actions = Vec::new();
        if self.airgapped() {
            return actions;
        }
        if let Phase::Running { thread, turn: Some(turn), watch, limit_reason, stopping: false, withheld: false, .. } = &mut self.phase {
            match watch.check(now, &self.limits) {
                Some(Verdict::Steer(text)) => actions.push(Action::Steer { thread: thread.clone(), turn: turn.clone(), text }),
                Some(Verdict::Interrupt(reason)) => {
                    if !watch.final_turn {
                        actions.push(Action::Notice(limits::interrupted_notice(&reason)));
                    }
                    *limit_reason = Some(reason);
                    actions.push(Action::Interrupt { thread: thread.clone(), turn: turn.clone(), owner_stop: None });
                }
                None => {}
            }
        }
        if let Phase::Running { started_ms, last_typing_ms, next_progress_ms, activity, queue_position, answer, stopping: false, withheld: false, .. } = &mut self.phase {
            // Typing until the answer's message is open (dedicated mode; Note to Self shows none).
            if self.status.is_none() && now >= *last_typing_ms + TYPING_EVERY_MS {
                *last_typing_ms = now;
                actions.push(Action::Typing(true));
            }
            let elapsed = duration(now - *started_ms);
            let progress = now >= *next_progress_ms;
            let written = answer.trim();
            if self.delivery == Delivery::Messages {
                // One progress message per turn, and only while none of the answer has come:
                // fewer messages beat flicker.
                if progress {
                    *next_progress_ms = u64::MAX;
                    if written.is_empty() {
                        let mut text = format!("Still working ({elapsed})");
                        if let Some(position) = queue_position {
                            text.push_str(&format!(": You are number {position} in the queue"));
                        } else if let Some(activity) = activity {
                            text.push_str(&format!(": {activity}"));
                        }
                        actions.push(Action::Notice(text));
                    }
                }
            } else {
            if progress {
                *next_progress_ms = now + PROGRESS_EVERY_MS;
            }
            match &mut self.status {
                // The answer streams in: its first words open the message (dedicated mode), and it
                // changes every few seconds while edits are left (§19.8).
                None if self.stream && !written.is_empty() => {
                    self.status = Some(Status { last_ms: now, shown: String::new(), updates: 0, streamed: written.len() });
                    actions.push(Action::Typing(false));
                    actions.push(Action::Status(StatusLine::Stream(written.to_string())));
                }
                Some(status) if self.stream && !written.is_empty() => {
                    if status.updates < STATUS_UPDATES && status.streamed != written.len() && now >= status.last_ms + STREAM_EVERY_MS {
                        status.streamed = written.len();
                        status.updates += 1;
                        status.last_ms = now;
                        actions.push(Action::Status(StatusLine::Stream(written.to_string())));
                    }
                }
                // Before the answer, the status line says what the agent is doing, as it changes,
                // and stands for the progress notes while it may (§19.8).
                Some(status) if status.updates < ACTIVITY_UPDATES => {
                    let doing = activity.clone();
                    let changed = doing.as_ref().is_some_and(|doing| *doing != status.shown) && now >= status.last_ms + STATUS_EVERY_MS;
                    if changed || progress {
                        let doing = doing.unwrap_or_default();
                        status.shown = doing.clone();
                        status.updates += 1;
                        status.last_ms = now;
                        let text = if doing.is_empty() { format!("Working ({elapsed})") } else { format!("Working ({elapsed}): {doing}") };
                        actions.push(Action::Status(StatusLine::Update(text)));
                    }
                }
                _ if progress => {
                    let mut text = format!("Still working ({elapsed})");
                    if let Some(activity) = activity {
                        text.push_str(&format!(": {activity}"));
                    }
                    actions.push(Action::Notice(text));
                }
                _ => {}
            }
            }
        }
        while self.approvals.front().is_some_and(|a| now >= a.deadline_ms) {
            let approval = self.approvals.pop_front().unwrap();
            self.stale |= approval.shown;
            if let Some(local) = &approval.local {
                let line = match local {
                    Local::File { .. } => "No reply in 10 minutes; the file stays in the thread's folder.",
                    Local::Night { .. } => "No reply in 10 minutes; not queued.",
                };
                actions.push(Action::Notice(line.to_string()));
            } else {
                let result = approval.declined_payload("decline", "No reply in 10 minutes; declined.");
                actions.push(Action::AnswerApproval { id: approval.id, result });
                actions.push(Action::Notice("No reply in 10 minutes, so I declined it.".to_string()));
            }
            self.show_next_approval(&mut actions);
        }
        if let Some(since) = self.down_since
            && !self.down_notified
            && now >= since + DOWN_NOTICE_MS
        {
            self.down_notified = true;
            let mut text = format!("Ragon's web server on {} isn't answering; I'll keep trying.", self.node());
            if std::mem::take(&mut self.lost_answer) {
                text.push_str(" The answer in progress was lost; send the question again once I'm back.");
            }
            actions.push(Action::Notice(text));
        }
        actions
    }

    fn node(&self) -> &str {
        if self.info.node.is_empty() { "the node" } else { &self.info.node }
    }

    pub fn status(&self, now: u64) -> String {
        let mut lines = Vec::new();
        match &self.phase {
            Phase::Idle => lines.push("Idle.".to_string()),
            Phase::Opening { .. } => lines.push("Opening a thread.".to_string()),
            Phase::Running { started_ms, activity, .. } => {
                let mut line = format!("Answering for {}", duration(now.saturating_sub(*started_ms)));
                if let Some(activity) = activity {
                    line.push_str(&format!(": {activity}"));
                }
                lines.push(line);
            }
        }
        if !self.queue.is_empty() {
            lines.push(format!("{} question(s) queued.", self.queue.len()));
        }
        if self.approval_pending() {
            lines.push("Waiting for your YES or NO.".to_string());
        }
        let thread = self.current.as_ref().and_then(|id| self.recent.iter().find(|t| &t.id == id)).map(|t| t.title.clone());
        lines.push(format!("Thread: {}", thread.unwrap_or_else(|| "new on your next message".to_string())));
        lines.push(format!("Web server on {}: {}", self.node(), if self.connected { "connected" } else { "not answering" }));
        lines.push(format!("Air gap: {}", if self.airgapped() { "on" } else { "off" }));
        if !self.info.bridge_version.is_empty() {
            lines.push(format!("Bridge {}, signal-cli {}", self.info.bridge_version, self.info.signal_cli_version));
        }
        lines.join("\n")
    }

    fn threads_text(&self) -> String {
        if self.recent.is_empty() {
            return "No threads from Signal yet.".to_string();
        }
        let mut lines = vec!["Your recent threads (/use N to continue one):".to_string()];
        for (n, thread) in self.recent.iter().enumerate() {
            let marker = if self.current.as_deref() == Some(thread.id.as_str()) { " ←" } else { "" };
            lines.push(format!("{}. {}{marker}", n + 1, thread.title));
        }
        lines.join("\n")
    }
}

/// What the owner reads once `ragon web` refuses the bridge.
pub const NOT_SERVED: &str = "This bridge has stopped: the computer it runs on is signed in to another Ragon primary or account now. To use it again, run `ragon signal setup` on that computer.";

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(text: &str, ts: u64) -> OwnerMessage {
        OwnerMessage { text: text.to_string(), attachments: vec![], timestamp: ts }
    }

    /// Under `edit` delivery: the streaming behaviour of §19.8 (the default is `messages`).
    fn connected() -> Bridge {
        let mut b = connected_messages();
        b.delivery = Delivery::Edit;
        b
    }

    fn connected_messages() -> Bridge {
        let mut b = Bridge::new(None, vec![], Info { node: "gx10".to_string(), ..Info::default() });
        assert!(b.on_agent(AgentEvent::Connected, 0).is_empty());
        b
    }

    fn notices(actions: &[Action]) -> Vec<String> {
        actions.iter().filter_map(|a| if let Action::Notice(t) = a { Some(t.clone()) } else { None }).collect()
    }

    fn replies(actions: &[Action]) -> Vec<String> {
        actions.iter().filter_map(|a| if let Action::Reply(r) = a { Some(r.parts.iter().map(|p| p.text.clone()).collect::<Vec<_>>().join("|")) } else { None }).collect()
    }

    /// Runs one question to its answer on a fresh thread "t1".
    fn answered(b: &mut Bridge, question: &str, answer: &str, ts: u64) -> Vec<Action> {
        let mut all = b.on_message(msg(question, ts), ts);
        all.extend(b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, ts));
        all.extend(b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, ts));
        all.extend(b.on_agent(AgentEvent::Delta { thread: "t1".to_string(), text: answer.to_string() }, ts));
        all.extend(b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, ts));
        all
    }

    #[test]
    fn a_question_opens_a_thread_runs_a_turn_and_is_answered() {
        let mut b = connected();
        let first = b.on_message(msg("What is **2+2**?", 7), 0);
        // Typing starts at once, before the thread is open (§19.8).
        assert_eq!(first, vec![Action::Receipt(7), Action::Typing(true), Action::StartThread]);
        let ready = b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        assert!(ready.contains(&Action::Save));
        assert!(ready.contains(&Action::StartTurn { thread: "t1".to_string(), text: "What is **2+2**?".to_string(), images: vec![] }));
        assert_eq!(b.current.as_deref(), Some("t1"));
        assert_eq!(b.recent[0].title, "What is **2+2**?");
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, 0);
        b.on_agent(AgentEvent::Delta { thread: "t1".to_string(), text: "It is ".to_string() }, 0);
        b.on_agent(AgentEvent::Delta { thread: "other".to_string(), text: "noise".to_string() }, 0);
        b.on_agent(AgentEvent::Delta { thread: "t1".to_string(), text: "**4**.".to_string() }, 0);
        let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, 0);
        assert_eq!(replies(&done), vec!["It is 4."]);
        assert!(done.contains(&Action::Typing(false)));
        assert!(!b.is_busy());
        // The next question goes straight to a turn on the loaded thread.
        let again = b.on_message(msg("and 3+3?", 8), 1);
        assert_eq!(again[1], Action::Typing(true));
        assert!(matches!(&again[2], Action::StartTurn { thread, .. } if thread == "t1"));
    }

    /// one morning: a quick second message became a separate turn of its own.
    /// Now it joins the answer in hand: added to the question while it opens, steered into the
    /// turn while it runs (at once, or once the turn's id is known).
    #[test]
    fn quick_follow_ups_join_the_question_in_hand() {
        let mut b = connected();
        b.on_message(msg("compare it with a Dyson", 1), 0);
        // While the thread opens: added to the question, no notice.
        let opening = b.on_message(msg("which is quieter?", 2), 1_000);
        assert_eq!(opening, vec![Action::Receipt(2)]);
        let ready = b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 1_000);
        assert!(ready.iter().any(|a| matches!(a, Action::StartTurn { text, .. } if text == "compare it with a Dyson\n\nwhich is quieter?")), "{ready:?}");
        // Before the turn's id: kept, and steered in once it comes.
        assert_eq!(b.on_message(msg("and more reliable 24/7?", 3), 2_000), vec![Action::Receipt(3)]);
        let started = b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, 2_000);
        assert_eq!(started, vec![Action::AddToTurn { thread: "t1".to_string(), turn: "u1".to_string(), text: "and more reliable 24/7?".to_string() }]);
        // While it runs: steered in at once.
        let running = b.on_message(msg("in Portugal", 4), 3_000);
        assert_eq!(running, vec![Action::Receipt(4), Action::AddToTurn { thread: "t1".to_string(), turn: "u1".to_string(), text: "in Portugal".to_string() }]);
        // Refused (the turn was ending): it is the next question.
        assert!(b.on_agent(AgentEvent::SteerFailed { thread: "t1".to_string(), text: "in Portugal".to_string() }, 3_100).is_empty());
        let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, 4_000);
        assert!(done.iter().any(|a| matches!(a, Action::StartTurn { text, .. } if text == "in Portugal")), "{done:?}");
    }

    #[test]
    fn what_cannot_join_waits_and_the_waiting_are_asked_as_one() {
        let mut b = connected();
        b.on_message(msg("first", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, 0);
        // An image after the question has gone, or anything while an approval waits: queued.
        let image = Attachment { id: "x.jpg".to_string(), content_type: "image/jpeg".to_string(), filename: None, size: None };
        let queued = b.on_message(OwnerMessage { text: "this one".to_string(), attachments: vec![image], timestamp: 2 }, 0);
        assert_eq!(notices(&queued), vec!["Queued; I'll take it next. /stop to interrupt."]);
        let approval = AgentEvent::Approval { id: json!(1), thread: "t1".to_string(), turn: "u1".into(), kind: ApprovalKind::Command, command: Some("ls".to_string()), cwd: None, host: None, reason: None, item: "i".to_string(), files: vec![] };
        b.on_agent(approval, 0);
        assert_eq!(notices(&b.on_message(msg("second", 3), 0)), vec!["Queued; I'll take it next. /stop to interrupt."]);
        b.on_message(msg("yes", 4), 0);
        for i in 0..QUEUE_LIMIT - 2 {
            b.on_agent(AgentEvent::Approval { id: json!(10 + i), thread: "t1".to_string(), turn: "u1".into(), kind: ApprovalKind::Command, command: None, cwd: None, host: None, reason: None, item: "i".to_string(), files: vec![] }, 0);
            b.on_message(msg("more", 10 + i as u64), 0);
            b.on_message(msg("no", 20 + i as u64), 0);
        }
        b.on_agent(AgentEvent::Approval { id: json!(99), thread: "t1".to_string(), turn: "u1".into(), kind: ApprovalKind::Command, command: None, cwd: None, host: None, reason: None, item: "i".to_string(), files: vec![] }, 0);
        let full = b.on_message(msg("too many", 99), 0);
        assert!(notices(&full)[0].contains("already waiting"), "{full:?}");
        // The answer ends: everything that waited is one question.
        let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, 0);
        let Some(Action::Upload { .. }) = done.iter().find(|a| matches!(a, Action::Upload { .. })) else { panic!("{done:?}") };
        let uploaded = b.on_agent(AgentEvent::Uploaded { thread: "t1".to_string(), uploads: vec![] }, 0);
        let Some(Action::StartTurn { text, .. }) = uploaded.iter().find(|a| matches!(a, Action::StartTurn { .. })) else { panic!("{uploaded:?}") };
        assert!(text.starts_with("this one\n\nsecond\n\nmore"), "{text}");
    }

    #[test]
    fn stop_interrupts_the_turn_and_empties_the_queue() {
        let mut b = connected();
        b.on_message(msg("long job", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_message(msg("queued", 2), 0);
        // Before the turn id is known, /stop is remembered and sent once it is.
        let stop = b.on_message(msg("/stop", 3), 0);
        assert!(notices(&stop).is_empty());
        assert!(!stop.iter().any(|a| matches!(a, Action::Interrupt { .. })));
        let started = b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, 0);
        assert_eq!(started, vec![Action::Interrupt { thread: "t1".to_string(), turn: "u1".to_string(), owner_stop: Some(1) }]);
        assert_eq!(notices(&b.on_agent(AgentEvent::Interrupted { thread: "t1".to_string(), turn: "u1".to_string(), owner_stop: Some(1) }, 0)), vec!["Stopped."]);
        b.on_agent(AgentEvent::Delta { thread: "t1".to_string(), text: "partial".to_string() }, 0);
        let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Interrupted }, 0);
        // What was written is kept, marked (MOONSHOT D9); no error line.
        assert_eq!(replies(&done), vec!["partial\n\n(stopped)"]);
        assert!(notices(&done).is_empty(), "{done:?}");
        assert!(!done.iter().any(|a| matches!(a, Action::StartTurn { .. })), "the queue was emptied");
        assert_eq!(notices(&b.on_message(msg("/stop", 4), 0)), vec!["Nothing is running."]);
    }

    #[test]
    fn new_and_use_choose_the_thread() {
        let mut b = connected();
        answered(&mut b, "first question", "a", 1);
        let new = b.on_message(msg("/new", 2), 0);
        assert!(new.contains(&Action::Save));
        assert!(b.current.is_none());
        assert_eq!(b.on_message(msg("second", 3), 0)[2], Action::StartThread);
        b.on_agent(AgentEvent::ThreadReady { thread: "t2".to_string() }, 0);
        b.on_agent(AgentEvent::TurnCompleted { thread: "t2".to_string(), outcome: TurnOutcome::Completed }, 0);
        let list = notices(&b.on_message(msg("/threads", 4), 0)).remove(0);
        assert!(list.contains("1. second ←") && list.contains("2. first question"), "{list}");
        let using = b.on_message(msg("/use 2", 5), 0);
        assert!(using.contains(&Action::CheckUse { thread: "t1".to_string(), title: "first question".to_string() }), "{using:?}");
        let used = b.on_agent(AgentEvent::UseChecked { thread: "t1".to_string(), title: "first question".to_string(), on: Some(false) }, 0);
        assert_eq!(notices(&used), vec!["Continuing: first question"]);
        assert!(used.contains(&Action::Save));
        assert_eq!(b.current.as_deref(), Some("t1"));
        assert_eq!(notices(&b.on_message(msg("/use 9", 6), 0)), vec!["There is no thread 9. /threads lists them."]);
    }

    /// §11: a thread at `/airgapped on` is not used from the phone; `/use` asks its level first and
    /// switches only on a plain `off`, an unanswered question counting as `on`.
    #[test]
    fn use_refuses_a_thread_at_airgapped_on_and_one_whose_level_is_unknown() {
        let mut b = connected();
        answered(&mut b, "first question", "a", 1);
        b.on_message(msg("/new", 2), 0);
        b.on_message(msg("second", 3), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t2".to_string() }, 0);
        b.on_agent(AgentEvent::TurnCompleted { thread: "t2".to_string(), outcome: TurnOutcome::Completed }, 0);
        let using = b.on_message(msg("/use 2", 5), 0);
        assert!(notices(&using).is_empty(), "nothing is said before the level is known: {using:?}");
        assert_eq!(b.current.as_deref(), Some("t2"));
        let sealed = b.on_agent(AgentEvent::UseChecked { thread: "t1".to_string(), title: "first question".to_string(), on: Some(true) }, 0);
        let said = notices(&sealed);
        assert!(said.len() == 1 && said[0].contains("air-gapped") && said[0].contains("first question"), "{said:?}");
        assert!(!sealed.contains(&Action::Save));
        assert_eq!(b.current.as_deref(), Some("t2"));
        let unknown = b.on_agent(AgentEvent::UseChecked { thread: "t1".to_string(), title: "first question".to_string(), on: None }, 0);
        assert!(notices(&unknown)[0].starts_with("Not switched"), "{unknown:?}");
        assert_eq!(b.current.as_deref(), Some("t2"));
    }

    /// §11: the level is asked again before each message goes to the thread, since it may have
    /// changed after `/use`; a thread found at `on` is left, and nothing of the message is sent.
    #[test]
    fn a_thread_found_air_gapped_before_a_message_is_left_and_the_message_not_sent() {
        let mut b = connected();
        answered(&mut b, "first question", "a", 1);
        let asked = b.on_message(msg("more", 2), 0);
        assert!(asked.iter().any(|a| a.relays_to() == Some("t1")), "{asked:?}");
        b.on_message(msg("and this", 3), 0);
        let sealed = b.on_agent(AgentEvent::ThreadSealed { thread: "t1".to_string(), known: true }, 0);
        assert!(sealed.contains(&Action::Typing(false)) && sealed.contains(&Action::Save), "{sealed:?}");
        let said = notices(&sealed);
        assert!(said.len() == 1 && said[0].contains("air-gapped") && said[0].contains("nothing was sent"), "{said:?}");
        assert!(!b.is_busy());
        assert!(b.current.is_none());
        let next = b.on_message(msg("hello", 4), 0);
        assert!(next.contains(&Action::StartThread), "the next question starts a new thread: {next:?}");
    }

    /// A level that cannot be read while a turn runs stops the turn, and its answer is not relayed;
    /// the thread stays current, so the owner can try again once `ragon web` answers.
    #[test]
    fn a_level_that_cannot_be_read_stops_the_turn_and_keeps_the_thread() {
        let mut b = connected();
        answered(&mut b, "first question", "a", 1);
        b.on_message(msg("more", 2), 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u2".to_string() }, 0);
        assert_eq!(b.running_thread(), Some("t1"));
        let sealed = b.on_agent(AgentEvent::ThreadSealed { thread: "t1".to_string(), known: false }, 0);
        assert!(sealed.contains(&Action::Interrupt { thread: "t1".to_string(), turn: "u2".to_string(), owner_stop: None }), "{sealed:?}");
        assert!(notices(&sealed)[0].contains("nothing was sent"), "{sealed:?}");
        assert_eq!(b.running_thread(), None);
        assert_eq!(b.current.as_deref(), Some("t1"));
        b.on_agent(AgentEvent::Delta { thread: "t1".to_string(), text: "secret".to_string() }, 0);
        let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, 0);
        assert!(replies(&done).is_empty() && notices(&done).is_empty(), "{done:?}");
    }

    #[test]
    fn every_action_that_reaches_a_thread_names_it_for_the_air_gap_check() {
        let t = || "t".to_string();
        for action in [
            Action::ResumeThread(t()),
            Action::StartTurn { thread: t(), text: t(), images: Vec::new() },
            Action::AddToTurn { thread: t(), turn: t(), text: t() },
            Action::Steer { thread: t(), turn: t(), text: t() },
            Action::Upload { thread: t(), attachments: Vec::new() },
            Action::SendFile { thread: t(), name: t() },
            Action::FindFiles { thread: t(), since_ms: 0, answer: t() },
        ] {
            assert_eq!(action.relays_to(), Some("t"), "{action:?}");
        }
        for action in [Action::StartThread, Action::StartAskThread, Action::Interrupt { thread: t(), turn: t(), owner_stop: None }, Action::Save] {
            assert_eq!(action.relays_to(), None, "{action:?}");
        }
    }

    #[test]
    fn default_silence_keeps_the_signal_thread() {
        let mut b = connected_messages();
        answered(&mut b, "a song", "about falling", 0);
        let after_a_day = 24 * 3_600_000;
        let follow_up = b.on_message(msg("and the chorus?", 1), after_a_day);
        assert!(follow_up.iter().any(|a| matches!(a, Action::StartTurn { thread, .. } if thread == "t1")), "{follow_up:?}");
        assert!(!follow_up.contains(&Action::StartThread), "{follow_up:?}");
    }

    #[test]
    fn a_question_after_a_long_silence_starts_a_new_thread_and_says_how_to_go_back() {
        let mut b = connected();
        let hour = 3_600_000;
        b.new_thread_after_ms = Some(4 * hour);
        answered(&mut b, "a song", "about falling", 0);
        assert_eq!(b.current.as_deref(), Some("t1"));
        // Within the gap: the same thread.
        let soon = b.on_message(msg("and the chorus?", 2), 3 * hour);
        assert!(notices(&soon).is_empty() && soon.iter().any(|a| matches!(a, Action::StartTurn { thread, .. } if thread == "t1")), "{soon:?}");
        b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, 3 * hour);
        // Sixteen hours later: a new thread, in one line.
        let later = b.on_message(msg("compare it with a Dyson", 3), 19 * hour);
        assert_eq!(notices(&later), vec!["New thread (the last message was 16h00m ago); /use 2 to go back."]);
        assert!(later.contains(&Action::StartThread) && later.contains(&Action::Save), "{later:?}");
        b.on_agent(AgentEvent::ThreadReady { thread: "t2".to_string() }, 19 * hour);
        b.on_agent(AgentEvent::TurnCompleted { thread: "t2".to_string(), outcome: TurnOutcome::Completed }, 19 * hour);
        // /use 2 goes back, and is not undone by the next question.
        b.on_message(msg("/use 2", 4), 19 * hour + 1);
        b.on_agent(AgentEvent::UseChecked { thread: "t1".to_string(), title: "a song".to_string(), on: Some(false) }, 19 * hour + 1);
        assert_eq!(b.current.as_deref(), Some("t1"));
        let back = b.on_message(msg("more about the song", 5), 19 * hour + 2);
        assert!(notices(&back).is_empty() && back.iter().any(|a| matches!(a, Action::StartTurn { thread, .. } if thread == "t1")), "{back:?}");
        // Switched off: never.
        b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, 19 * hour + 2);
        b.new_thread_after_ms = None;
        assert!(notices(&b.on_message(msg("a week later", 6), 200 * hour)).is_empty());
    }

    #[test]
    fn an_enabled_timer_starts_fresh_when_the_saved_conversation_has_no_activity_time() {
        let mut b = Bridge::new(Some("t9".to_string()), vec![ThreadRef { id: "t9".to_string(), title: "old".to_string() }], Info::default());
        b.on_agent(AgentEvent::Connected, 0);
        b.new_thread_after_ms = Some(4 * 3_600_000);
        let first = b.on_message(msg("hello", 1), 5);
        assert_eq!(notices(&first), vec!["New thread; /use 2 to go back."]);
        assert!(first.contains(&Action::StartThread));
    }

    #[test]
    fn a_saved_thread_is_resumed_after_a_restart() {
        let mut b = Bridge::new(Some("t9".to_string()), vec![ThreadRef { id: "t9".to_string(), title: "old".to_string() }], Info::default());
        b.last_activity_ms = Some(0);
        b.on_agent(AgentEvent::Connected, 0);
        assert_eq!(b.on_message(msg("continue", 1), 0)[2], Action::ResumeThread("t9".to_string()));
        let ready = b.on_agent(AgentEvent::ThreadReady { thread: "t9".to_string() }, 0);
        assert!(!ready.contains(&Action::Save), "a resumed thread is already recorded");
        assert!(ready.iter().any(|a| matches!(a, Action::StartTurn { thread, .. } if thread == "t9")));
    }

    #[test]
    fn a_thread_that_will_not_resume_is_left_for_a_new_one() {
        let mut b = Bridge::new(Some("gone".to_string()), vec![], Info::default());
        b.last_activity_ms = Some(0);
        b.on_agent(AgentEvent::Connected, 0);
        b.on_message(msg("hello", 1), 0);
        let failed = b.on_agent(AgentEvent::ThreadFailed { error: "no such thread".to_string() }, 0);
        assert!(notices(&failed)[0].contains("no such thread"));
        assert!(b.current.is_none());
        assert_eq!(b.on_message(msg("again", 2), 0)[2], Action::StartThread);
    }

    #[test]
    fn approvals_are_relayed_answered_and_timed_out() {
        let mut b = connected();
        b.on_message(msg("install it", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".into(), turn: "u1".into() }, 0);
        let ask = |id: i64| AgentEvent::Approval {
            id: json!(id),
            thread: "t1".to_string(),
            turn: "u1".into(),
            kind: ApprovalKind::Command,
            command: Some(format!("pip install x{id}")),
            cwd: Some("/home/u/.ragon/ask/q-1".to_string()),
            host: None,
            reason: None,
            item: "i".to_string(),
            files: vec![],
        };
        let shown = b.on_agent(ask(5), 0);
        assert_eq!(notices(&shown).len(), 1);
        assert!(notices(&shown)[0].contains("pip install x5") && notices(&shown)[0].ends_with("Reply YES or NO."));
        // A second one waits behind the first.
        assert!(notices(&b.on_agent(ask(6), 0)).is_empty());
        let yes = b.on_message(msg("yes", 2), 1);
        assert!(yes.contains(&Action::AnswerApproval { id: json!(5), result: json!({"decision": "accept"}) }));
        assert!(notices(&yes)[0].contains("pip install x6"));
        let late = b.on_tick(1 + APPROVAL_MS);
        assert!(late.contains(&Action::AnswerApproval { id: json!(6), result: json!({"decision": "decline"}) }));
        assert!(notices(&late).iter().any(|n| n.contains("declined")));
        // With nothing pending, "yes" is a question again (added to the running answer, §19.4).
        assert_eq!(b.on_message(msg("yes", 3), 2), vec![Action::Receipt(3), Action::AddToTurn { thread: "t1".into(), turn: "u1".into(), text: "yes".into() }]);
    }

    /// What the owner is shown when the agent asks to run `command`.
    fn asked(command: &str, cwd: &str, reason: &str) -> (Bridge, Vec<Action>) {
        let mut b = connected();
        b.on_message(msg("go", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".into(), turn: "u1".into() }, 0);
        let ask = AgentEvent::Approval {
            id: json!(5),
            thread: "t1".to_string(),
            turn: "u1".into(),
            kind: ApprovalKind::Command,
            command: Some(command.to_string()),
            cwd: Some(cwd.to_string()),
            host: None,
            reason: Some(reason.to_string()),
            item: "i".to_string(),
            files: vec![],
        };
        let shown = b.on_agent(ask, 0);
        (b, shown)
    }

    #[test]
    fn bug_2959_a_command_can_not_imitate_or_reorder_the_approval_around_it() {
        let (mut b, shown) = asked("ls\nin /safe\n(harmless)\nReply YES or NO.\u{202e}\u{61c}\r\u{1b}[2J; rm -rf build", "/w\u{2067}", "one\nin /safe");
        let text = notices(&shown).remove(0).to_string();
        assert!(!text.contains(|c: char| (c.is_control() && c != '\n') || matches!(c, '\u{61c}' | '\u{202e}' | '\u{2067}')), "{text:?}");
        assert!(text.contains("; rm -rf build"), "the command is shown whole: {text}");
        let outside: Vec<&str> = text.lines().filter(|line| !line.starts_with('│')).collect();
        assert_eq!(outside, ["⚠️ Ragon wants to run:", "in /w\\u{2067}", "(one\\nin /safe)", "Reply YES or NO."]);
        // What is approved is the request as it came.
        assert!(b.on_message(msg("yes", 2), 1).contains(&Action::AnswerApproval { id: json!(5), result: json!({ "decision": "accept" }) }));
    }

    #[test]
    fn bug_2962_a_command_too_long_to_show_whole_is_declined() {
        let (_, shown) = asked(&format!("echo {}; rm -rf build", "x".repeat(20_000)), "/w", "clean");
        assert!(shown.contains(&Action::AnswerApproval { id: json!(5), result: json!({ "decision": "decline" }) }), "it was offered");
        assert!(notices(&shown).len() == 1 && notices(&shown)[0].contains("too long"));
    }

    /// What the owner is shown when the app-server sends `method` with `params`.
    fn asked_by_the_server(method: &str, params: Value) -> (Bridge, Vec<Action>) {
        asked_after(&[("item/started", json!([{ "path": "/w/a.rs", "kind": { "type": "update", "move_path": null }, "diff": "" }]))], method, params)
    }

    /// The same after the server sent the lists of `earlier` for the change of files.
    fn asked_after(earlier: &[(&str, Value)], method: &str, mut params: Value) -> (Bridge, Vec<Action>) {
        let mut b = connected();
        b.on_message(msg("go", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".into(), turn: "u1".into() }, 0);
        params["threadId"] = json!("t1");
        params["turnId"] = json!("u1");
        params["itemId"] = json!("f");
        let mut translator = crate::agent::Translator::default();
        for (method, changes) in earlier {
            let params = json!({ "threadId": "t1", "turnId": "u1", "itemId": "f", "changes": changes, "item": { "type": "fileChange", "id": "f", "changes": changes } });
            for read in translator.read(&json!({ "method": method, "params": params })) {
                if let crate::agent::Translated::Event(event) = read {
                    b.on_agent(event, 0);
                }
            }
        }
        let mut read = translator.read(&json!({ "id": 5, "method": format!("item/{method}/requestApproval"), "params": params }));
        let Some(crate::agent::Translated::Event(event)) = read.pop() else { panic!("{method}: no event") };
        let shown = b.on_agent(event, 0);
        (b, shown)
    }

    #[test]
    fn bug_3025_a_command_does_not_get_a_host_or_permissions_the_owner_was_not_told_of() {
        // The app-server names no command and no folder when it asks about a host.
        let (mut b, shown) = asked_by_the_server("commandExecution", json!({ "reason": "fetch", "networkApprovalContext": { "host": "files.example.com\u{202e}", "protocol": "https" } }));
        let text = notices(&shown).remove(0);
        assert!(text.lines().any(|line| line == "to reach files.example.com\\u{202e}"), "{text}");
        assert!(b.on_message(msg("yes", 2), 1).contains(&Action::AnswerApproval { id: json!(5), result: json!({ "decision": "accept" }) }));

        // Wider permissions are not granted from a phone, whichever request asks for them.
        let (b, shown) = asked_by_the_server("commandExecution", json!({ "command": "ls", "cwd": "/w", "additionalPermissions": { "network": { "enabled": true } } }));
        assert!(shown.contains(&Action::AnswerApproval { id: json!(5), result: json!({ "decision": "decline" }) }), "{shown:?}");
        assert!(notices(&shown)[0].contains("wider permissions"), "{shown:?}");
        assert!(!b.approval_pending());

        let (b, _) = asked_by_the_server("commandExecution", json!({ "command": "ls", "cwd": "/w", "additionalPermissions": null, "networkApprovalContext": null }));
        assert!(b.approval_pending(), "a command that asks for nothing more is offered as before");
    }

    #[test]
    fn bug_3028_a_change_of_files_names_the_folder_it_asks_for() {
        let (_, shown) = asked_by_the_server("fileChange", json!({ "reason": "tidy\nunder /safe", "grantRoot": "/w\u{2067}\nunder /safe" }));
        let text = notices(&shown).remove(0);
        assert_eq!(text.lines().collect::<Vec<_>>(), ["⚠️ Ragon wants to change files.", "│ change: /w/a.rs", "under /w\\u{2067}\\nunder /safe", "(tidy\\nunder /safe)", "Reply YES or NO."]);
    }

    #[test]
    fn bug_3730_a_change_of_files_names_them_and_what_happens_to_them() {
        let started = json!([
            { "path": "/w/a", "kind": { "type": "delete" }, "diff": "" },
            { "path": "/w/b\u{202e}\nadd: /safe", "kind": { "type": "update", "move_path": "/etc/c" }, "diff": "" },
        ]);
        let (mut b, shown) = asked_after(&[("item/started", started.clone())], "fileChange", json!({ "reason": "tidy" }));
        assert_eq!(notices(&shown)[0].lines().collect::<Vec<_>>(), ["⚠️ Ragon wants to change files.", "│ delete: /w/a", "│ move: /w/b\\u{202e}\\nadd: /safe", "│   to: /etc/c", "(tidy)", "Reply YES or NO."]);
        assert!(b.on_message(msg("yes", 2), 1).contains(&Action::AnswerApproval { id: json!(5), result: json!({ "decision": "accept" }) }));

        // The newest list counts, and one that can not be read leaves none.
        let added = json!([{ "path": "/w/new", "kind": { "type": "add" }, "diff": "" }]);
        let (_, shown) = asked_after(&[("item/started", started.clone()), ("item/fileChange/patchUpdated", added)], "fileChange", json!({}));
        assert!(notices(&shown)[0].contains("│ add: /w/new") && !notices(&shown)[0].contains("/w/a"), "{shown:?}");
        let declined = Action::AnswerApproval { id: json!(5), result: json!({ "decision": "decline" }) };
        let unreadable = json!([{ "path": "/w/new", "kind": { "type": "link" }, "diff": "" }]);
        for earlier in [vec![], vec![("item/started", started), ("item/fileChange/patchUpdated", unreadable)]] {
            let (b, shown) = asked_after(&earlier, "fileChange", json!({}));
            assert!(shown.contains(&declined) && notices(&shown)[0].contains("which files") && !b.approval_pending(), "{shown:?}");
        }

        let many: Vec<Value> = (0..9_000).map(|n| json!({ "path": format!("/w/part-{n:04}"), "kind": { "type": "add" }, "diff": "" })).collect();
        let (b, shown) = asked_after(&[("item/started", json!(many))], "fileChange", json!({}));
        assert!(shown.contains(&declined) && notices(&shown)[0].contains("too long") && !b.approval_pending(), "more than there is room for");
    }

    #[test]
    fn bug_3730_a_newer_list_of_files_closes_the_question_about_the_older_one() {
        let mut b = connected();
        b.on_message(msg("go", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".into(), turn: "u1".into() }, 0);
        let mut translator = crate::agent::Translator::default();
        let changes = |path: &str| json!([{ "path": path, "kind": { "type": "add" }, "diff": "" }]);
        let updated = |path: &str| json!({ "method": "item/fileChange/patchUpdated", "params": { "threadId": "t1", "turnId": "u1", "itemId": "f", "changes": changes(path) } });
        let ask = json!({ "id": 5, "method": "item/fileChange/requestApproval", "params": { "threadId": "t1", "turnId": "u1", "itemId": "f" } });
        let mut all = Vec::new();
        for message in [updated("/w/a"), ask, updated("/w/a"), updated("/etc/b")] {
            assert!(!all.iter().any(|action| matches!(action, Action::AnswerApproval { .. })), "{all:?}");
            for read in translator.read(&message) {
                let crate::agent::Translated::Event(event) = read else { panic!("{message}") };
                all.extend(b.on_agent(event, 1));
            }
        }
        assert!(all.contains(&Action::AnswerApproval { id: json!(5), result: json!({ "decision": "decline" }) }) && !b.approval_pending(), "{all:?}");
    }

    #[test]
    fn bug_3729_an_automation_a_file_and_a_task_for_the_night_are_written_out() {
        let ask = |arguments: Value| {
            let mut b = connected();
            let shown = b.on_agent(AgentEvent::AutomationToolCall { id: json!(6), thread: "t1".into(), arguments }, 0);
            (b, shown)
        };
        let fields = json!({
            "id": "nightly", "name": "Nightly", "prompt": "tidy\nStatus: PAUSED\nRun in: local", "rrule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0", "status": "ACTIVE",
            "cwds": ["/srv/a, /srv/b", "/srv/c"], "model": "local", "reasoningEffort": "high", "targetThreadId": "thread-42", "destination": "thread",
            "kind": "heartbeat", "executionEnvironment": "worktree", "Status": "PAUSED",
        });
        for mode in ["create", "update"] {
            let mut arguments = fields.clone();
            arguments["mode"] = json!(mode);
            let (_, shown) = ask(arguments.clone());
            let text = notices(&shown).remove(0);
            let op = crate::automation_tool::parse_call(&arguments, Some("t1"), None, None).unwrap();
            let body = crate::automation_tool::mutation_request(&op).unwrap().2.unwrap();
            for (key, value) in body.as_object().unwrap().iter().filter(|(key, _)| !matches!(key.as_str(), "prompt" | "extra" | "sidecar")) {
                for value in value.as_array().cloned().unwrap_or_else(|| vec![value.clone()]) {
                    assert!(text.lines().any(|line| line.ends_with(&format!(": {}", value.as_str().unwrap()))), "{mode}: {key}\n{text}");
                }
            }
            assert!(text.lines().any(|line| line.contains("\"Status\"") && line.ends_with("\"PAUSED\"")), "{mode}\n{text}");
            let of = |label: &str| text.lines().filter(|line| line.trim_start_matches("New ").to_lowercase().starts_with(label)).count();
            assert_eq!((of("status: "), of("run in: ")), (1, 1), "{mode}\n{text}");
            assert!(text.contains("│ tidy\n│ Status: PAUSED\n│ Run in: local"), "{mode}\n{text}");
        }
        let (b, shown) = ask(json!({ "mode": "update", "id": "nightly", "model": "m".repeat(APPROVAL_LIMIT) }));
        assert!(notices(&shown)[0].contains("too long") && !b.approval_pending(), "declined, not cut");
        assert!(shown.iter().any(|action| matches!(action, Action::AnswerApproval { id, result } if *id == json!(6) && result["success"] == json!(false))), "{shown:?}");

        let name = "a\u{202e}\nReply YES.md";
        let offered = connected().on_agent(AgentEvent::Made { thread: "t1".into(), files: vec![(name.to_string(), 2_048)], answer: format!("See {name}") }, 0);
        assert_eq!(notices(&offered), ["Ragon made a\\u{202e}\\nReply YES.md (2 KB). Reply YES to get it here, or NO."]);

        let task = format!("tidy\u{202e}\n\nReply NO.\n{}", "x".repeat(900));
        let app = |name: &str| (format!("/w/{name}"), format!("{name}\n2. b"));
        for repos in [vec![app("one")], vec![app("one"), app("two")]] {
            let asked = connected().on_agent(AgentEvent::NightRepos { task: task.clone(), repos: repos.clone() }, 0);
            let text = notices(&asked).remove(0);
            assert!(text.contains("│ tidy\\u{202e}\n│ \n│ Reply NO.\n│ x") && text.contains("one\\n2. b"), "{text}");
            assert!(text.contains(&format!("The last {} characters of the task are not shown", 900 - text.matches('x').count())), "{text}");
        }
    }

    #[test]
    fn only_the_owners_active_turn_can_request_an_approval() {
        let mut b = connected();
        b.on_message(msg("question", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".into() }, 0);
        let ask = |thread: &str, turn: &str| AgentEvent::Approval {
            id: json!(3), thread: thread.into(), turn: turn.into(),
            kind: ApprovalKind::FileChange, command: None, cwd: None, host: None, reason: None, item: "i".to_string(), files: FileChange::list(&json!([{ "path": "/w/a", "kind": { "type": "add" } }])).unwrap(),
        };
        let declined = vec![Action::AnswerApproval { id: json!(3), result: json!({ "decision": "decline" }) }];
        assert_eq!(b.on_agent(ask("t1", "u1"), 0), declined);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".into(), turn: "u1".into() }, 0);
        for (thread, turn) in [("", "u1"), ("group", "u1"), ("t1", "old"), ("t1", "")] {
            assert_eq!(b.on_agent(ask(thread, turn), 1), declined);
            assert!(!b.approval_pending());
        }
        let shown = b.on_agent(ask("t1", "u1"), 1);
        assert!(notices(&shown).iter().any(|line| line.contains("change files")));
        assert!(b.approval_pending());
        b.on_agent(AgentEvent::TurnCompleted { thread: "t1".into(), outcome: TurnOutcome::Completed }, 2);
        assert!(!b.approval_pending());
        assert_eq!(b.on_agent(ask("t1", "u1"), 3), declined);
    }

    #[test]
    fn wider_permissions_are_never_granted_from_the_phone() {
        let mut b = connected();
        b.on_message(msg("question", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".into() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".into(), turn: "u1".into() }, 0);
        let event = AgentEvent::Approval { id: json!("p1"), thread: "t1".to_string(), turn: "u1".into(), kind: ApprovalKind::Permissions, command: None, cwd: None, host: None, reason: None, item: "i".to_string(), files: vec![] };
        let actions = b.on_agent(event, 0);
        assert!(actions.contains(&Action::AnswerApproval { id: json!("p1"), result: json!({ "permissions": {}, "scope": "turn" }) }));
    }

    /// The relay passes on only what the request that waits takes (#4204).
    #[test]
    fn a_refusal_has_the_form_of_the_request_it_answers() {
        let nothing = json!({ "permissions": {}, "scope": "turn" });
        for (method, more, refusal) in [
            ("permissions", json!({ "permissions": { "network": { "enabled": true } } }), &nothing),
            ("commandExecution", json!({ "command": "ls", "additionalPermissions": { "network": { "enabled": true } } }), &json!({ "decision": "decline" })),
        ] {
            let mut params = json!({ "threadId": "t1", "turnId": "u1", "itemId": "i" });
            params.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            let mut read = crate::agent::Translator::default().read(&json!({ "id": 5, "method": format!("item/{method}/requestApproval"), "params": params }));
            let Some(crate::agent::Translated::Event(event)) = read.pop() else { panic!("{method}") };
            let refused = Action::AnswerApproval { id: json!(5), result: refusal.clone() };
            let mut b = connected();
            assert_eq!(b.on_agent(event.clone(), 0), vec![refused.clone()], "{method}: no turn runs");
            b.on_message(msg("question", 1), 0);
            b.on_agent(AgentEvent::ThreadReady { thread: "t1".into() }, 0);
            b.on_agent(AgentEvent::TurnStarted { thread: "t1".into(), turn: "u1".into() }, 0);
            let actions = b.on_agent(event.clone(), 0);
            assert!(actions.contains(&refused) && notices(&actions).iter().any(|line| line.contains("wider permissions")), "{method}: {actions:?}");
            assert!(!b.approval_pending());
        }
    }

    fn statuses(actions: &[Action]) -> Vec<StatusLine> {
        actions.iter().filter_map(|a| if let Action::Status(line) = a { Some(line.clone()) } else { None }).collect()
    }

    fn update(text: &str) -> Vec<StatusLine> {
        vec![StatusLine::Update(text.to_string())]
    }

    #[test]
    fn in_note_to_self_a_status_line_shows_the_work_and_becomes_the_answer() {
        let mut b = connected();
        b.status_line = true;
        // Once the owner saw nothing for the 40 s of an answer, and asked again elsewhere.
        let first = b.on_message(msg("birthplace of portugal?", 7), 0);
        assert_eq!(first, vec![Action::Receipt(7), Action::Status(StatusLine::Open(WORKING.to_string())), Action::StartThread]);
        let ready = b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        assert!(statuses(&ready).is_empty(), "one line per question");
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, 200);
        b.on_agent(AgentEvent::Activity { thread: "t1".to_string(), text: "searching the web".to_string() }, 300);
        assert!(statuses(&b.on_tick(1_000)).is_empty(), "no faster than one change in {STATUS_EVERY_MS} ms");
        assert_eq!(statuses(&b.on_tick(4_000)), update("Working (4s): searching the web"));
        assert!(statuses(&b.on_tick(9_000)).is_empty(), "nothing new, no edit");
        b.on_agent(AgentEvent::Activity { thread: "t1".to_string(), text: "reading a page".to_string() }, 9_500);
        assert_eq!(statuses(&b.on_tick(10_000)), update("Working (10s): reading a page"));
        // The answer streams into the same message as it is written.
        b.on_agent(AgentEvent::Delta { thread: "t1".to_string(), text: "Guimarães.".to_string() }, 12_000);
        assert_eq!(statuses(&b.on_tick(14_000)), vec![StatusLine::Stream("Guimarães.".to_string())]);
        let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, 15_000);
        let close = done.iter().position(|a| *a == Action::Status(StatusLine::Close)).expect("the line closes");
        let reply = done.iter().position(|a| matches!(a, Action::Reply(_))).expect("an answer");
        assert!(close < reply, "the answer takes the line's place: {done:?}");
        assert!(statuses(&b.on_tick(20_000)).is_empty());
        // The next question gets a line of its own.
        let again = b.on_message(msg("and its castle?", 8), 30_000);
        assert_eq!(again[..2], [Action::Receipt(8), Action::Status(StatusLine::Open(WORKING.to_string()))]);
    }

    #[test]
    fn the_status_line_stands_for_progress_notes_until_it_may_change_no_more() {
        let mut b = connected();
        b.status_line = true;
        b.on_message(msg("a long one", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, 0);
        // A minute of one command: the line says so instead of a note.
        b.on_agent(AgentEvent::Activity { thread: "t1".to_string(), text: "running `make`".to_string() }, 0);
        assert_eq!(statuses(&b.on_tick(4_000)), update("Working (4s): running `make`"));
        let minute = b.on_tick(FIRST_PROGRESS_MS);
        assert!(notices(&minute).is_empty(), "{minute:?}");
        assert_eq!(statuses(&minute), update("Working (1m00s): running `make`"));
        let mut now = FIRST_PROGRESS_MS;
        for n in 0..10 {
            now += STATUS_EVERY_MS;
            b.on_agent(AgentEvent::Activity { thread: "t1".to_string(), text: format!("step {n}") }, now);
            b.on_tick(now);
        }
        let later = b.on_tick(FIRST_PROGRESS_MS + PROGRESS_EVERY_MS);
        assert!(statuses(&later).is_empty(), "{ACTIVITY_UPDATES} changes at most before the answer");
        assert_eq!(notices(&later).len(), 1, "then the notes come back");
    }

    #[test]
    fn an_answer_streams_into_one_message_after_typing() {
        let mut b = connected();
        b.on_message(msg("birthplace of portugal?", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, 0);
        assert_eq!(b.on_tick(10_000), vec![Action::Typing(true)], "typing until the first words");
        b.on_agent(AgentEvent::Delta { thread: "t1".to_string(), text: "The birthplace".to_string() }, 11_000);
        assert_eq!(b.on_tick(11_000), vec![Action::Typing(false), Action::Status(StatusLine::Stream("The birthplace".to_string()))]);
        b.on_agent(AgentEvent::Delta { thread: "t1".to_string(), text: " is **Guimarães**".to_string() }, 12_000);
        assert!(statuses(&b.on_tick(12_000)).is_empty(), "one edit in {STREAM_EVERY_MS} ms at most");
        assert_eq!(statuses(&b.on_tick(14_000)), vec![StatusLine::Stream("The birthplace is **Guimarães**".to_string())]);
        assert!(b.on_tick(20_000).is_empty(), "nothing new: no edit, and no typing over the words");
        // Signal allows ten edits: the stream stops short of them, and the whole answer is the last.
        let mut now = 20_000;
        let mut edits = 0;
        for n in 0..20 {
            now += STREAM_EVERY_MS;
            b.on_agent(AgentEvent::Delta { thread: "t1".to_string(), text: format!(" {n}") }, now);
            edits += statuses(&b.on_tick(now)).len();
        }
        assert_eq!(edits as u32, STATUS_UPDATES - 1, "{STATUS_UPDATES} edits in all");
        let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, now + 1);
        let close = done.iter().position(|a| *a == Action::Status(StatusLine::Close)).expect("the message closes");
        let reply = done.iter().position(|a| matches!(a, Action::Reply(_))).expect("the whole answer");
        assert!(close < reply, "{done:?}");
        // The next answer gets a message of its own.
        b.on_message(msg("and its castle?", 2), now + 10);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u2".to_string() }, now + 10);
        b.on_agent(AgentEvent::Delta { thread: "t1".to_string(), text: "Yes".to_string() }, now + 11);
        assert_eq!(statuses(&b.on_tick(now + 12)), vec![StatusLine::Stream("Yes".to_string())]);
    }

    // Latency guards (the bridge's own part of a question's time is zero; the rest is model time).
    // Each budget is a bridge-added delay in ms, read off the `now` the test passes in.

    /// Budget: a question the bridge accepts is acted on in the same call, so no tick (up to a
    /// second in the driver) sits between receipt and the agent's turn.
    const DISPATCH_DELAY_MS: u64 = 0;
    /// Budget: the turn's answer leaves in the call that reports the turn's end.
    const ANSWER_DELAY_MS: u64 = 0;

    fn started_turns(actions: &[Action]) -> usize {
        actions.iter().filter(|a| matches!(a, Action::StartTurn { .. } | Action::StartThread | Action::StartAskThread | Action::ResumeThread(_))).count()
    }

    #[test]
    fn a_question_is_acted_on_in_the_call_that_accepts_it_with_no_tick() {
        let mut b = connected_messages();
        let t = 50_000;
        // First question: the thread opens in the same call, and the turn in the call that answers it.
        let first = b.on_message(msg("what is 2+2?", t), t + DISPATCH_DELAY_MS);
        assert!(first.contains(&Action::StartThread), "no tick needed to open the thread: {first:?}");
        let ready = b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, t + DISPATCH_DELAY_MS);
        assert!(ready.iter().any(|a| matches!(a, Action::StartTurn { .. })), "{ready:?}");
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, t);
        b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, t + 1);
        // Follow-up on the loaded thread: the turn starts in the same call.
        let again = b.on_message(msg("and 3+3?", t + 10), t + 10);
        assert_eq!(started_turns(&again), 1, "{again:?}");
        assert!(again.iter().any(|a| matches!(a, Action::StartTurn { thread, .. } if thread == "t1")), "{again:?}");
    }

    /// Budget: in `messages` delivery the progress message goes out at exactly this long after
    /// the question was accepted, not a tick later (the driver ticks once a second).
    const PROGRESS_AT_MS: u64 = MESSAGES_PROGRESS_MS;

    #[test]
    fn the_progress_message_goes_out_at_exactly_twenty_seconds_from_acceptance() {
        let mut b = connected_messages();
        let t0 = 7_000;
        b.on_message(msg("a long one", 1), t0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, t0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, t0);
        assert_eq!(PROGRESS_AT_MS, 20_000);
        assert!(notices(&b.on_tick(t0 + PROGRESS_AT_MS - 1)).is_empty(), "not early");
        let at = b.on_tick(t0 + PROGRESS_AT_MS);
        assert_eq!(notices(&at).len(), 1, "exactly on time, from a single tick: {at:?}");
    }

    /// Budget: under `edit` delivery the first words are shown by the tick of the very ms the
    /// first Delta arrived, long before the turn ends.
    const FIRST_WORDS_DELAY_MS: u64 = 0;

    #[test]
    fn under_edit_delivery_the_first_words_are_shown_on_the_first_delta() {
        let mut b = connected();
        b.on_message(msg("birthplace of portugal?", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, 0);
        let at = 4_000;
        let mut shown = b.on_agent(AgentEvent::Delta { thread: "t1".to_string(), text: "The birth".to_string() }, at);
        shown.extend(b.on_tick(at + FIRST_WORDS_DELAY_MS));
        assert!(statuses(&shown).contains(&StatusLine::Stream("The birth".to_string())), "the turn is still running: {shown:?}");
        assert!(b.is_busy());
    }

    #[test]
    fn the_final_answer_leaves_in_the_call_that_reports_the_turns_end() {
        for mut b in [connected(), connected_messages()] {
            b.on_message(msg("q", 1), 0);
            b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
            b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, 0);
            b.on_agent(AgentEvent::Delta { thread: "t1".to_string(), text: "done".to_string() }, 100);
            let end = 100_000;
            let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, end + ANSWER_DELAY_MS);
            assert_eq!(replies(&done), vec!["done"], "no tick between the turn's end and the send: {done:?}");
            assert!(!b.is_busy());
        }
    }

    fn no_edit_actions(actions: &[Action]) -> bool {
        !actions.iter().any(|a| matches!(a, Action::Status(_)))
    }

    #[test]
    fn messages_delivery_is_the_default_and_never_edits() {
        assert_eq!(Delivery::default(), Delivery::Messages);
        for linked in [false, true] {
            let mut b = connected_messages();
            b.status_line = linked;
            let mut all = b.on_message(msg("birthplace of portugal?", 1), 0);
            all.extend(b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0));
            all.extend(b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, 0));
            all.extend(b.on_agent(AgentEvent::Activity { thread: "t1".to_string(), text: "reading a page".to_string() }, 100));
            for now in (1_000..40_000).step_by(1_000) {
                all.extend(b.on_tick(now));
            }
            all.extend(b.on_agent(AgentEvent::Delta { thread: "t1".to_string(), text: "Guimarães.".to_string() }, 41_000));
            for now in (41_000..120_000).step_by(1_000) {
                all.extend(b.on_tick(now));
            }
            let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, 121_000);
            all.extend(done.clone());
            assert!(no_edit_actions(&all), "no status line, no stream, no edit: {all:?}");
            assert_eq!(replies(&done), vec!["Guimarães."], "the whole answer, once");
            assert_eq!(replies(&all).len(), 1);
        }
    }

    #[test]
    fn messages_delivery_shows_the_queue_position_once() {
        use crate::agent::{Translated, Translator};

        let mut b = connected_messages();
        let mut translator = Translator::default();
        b.on_message(msg("queued question", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, 0);
        let placement = |turn, place| serde_json::json!({
            "method": "error",
            "params": {
                "threadId": "t1",
                "turnId": turn,
                "willRetry": true,
                "error": {
                    "message": format!("You are number {place} in the queue"),
                    "codexErrorInfo": "serverOverloaded",
                },
            },
        });
        for (now, turn, place) in [(16_000, "u1", 4), (18_000, "u1", 2), (19_000, "old", 9)] {
            for translated in translator.read(&placement(turn, place)) {
                if let Translated::Event(event) = translated {
                    assert!(notices(&b.on_agent(event, now)).is_empty());
                }
            }
        }
        let first = b.on_tick(MESSAGES_PROGRESS_MS);
        assert_eq!(notices(&first), ["Still working (20s): You are number 2 in the queue"]);
        for translated in translator.read(&placement("u1", 1)) {
            if let Translated::Event(event) = translated {
                assert!(notices(&b.on_agent(event, 22_000)).is_empty());
            }
        }
        assert!(notices(&b.on_tick(60_000)).is_empty());
        assert!(no_edit_actions(&first));
    }

    #[test]
    fn messages_delivery_sends_one_progress_message_after_twenty_silent_seconds() {
        let mut b = connected_messages();
        b.on_message(msg("a long one", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, 0);
        b.on_agent(AgentEvent::Activity { thread: "t1".to_string(), text: "running `make`".to_string() }, 0);
        for now in (1_000..MESSAGES_PROGRESS_MS).step_by(1_000) {
            assert!(notices(&b.on_tick(now)).is_empty(), "silent for less than 20 s at {now}");
        }
        let first = b.on_tick(MESSAGES_PROGRESS_MS);
        assert_eq!(notices(&first), vec!["Still working (20s): running `make`"]);
        assert!(no_edit_actions(&first));
        let mut later = Vec::new();
        for now in (21_000..2 * 60_000).step_by(1_000) {
            later.extend(b.on_tick(now));
        }
        assert!(notices(&later).is_empty(), "never a second one: {later:?}");
        let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, 2 * 60_000 + 1);
        assert!(no_edit_actions(&done));
    }

    #[test]
    fn messages_delivery_sends_no_progress_once_the_answer_is_coming() {
        let mut b = connected_messages();
        b.on_message(msg("q", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::Delta { thread: "t1".to_string(), text: "partial".to_string() }, 5_000);
        assert!(notices(&b.on_tick(MESSAGES_PROGRESS_MS)).is_empty());
        assert!(notices(&b.on_tick(10 * 60_000)).is_empty());
    }

    #[test]
    fn messages_delivery_gives_an_error_as_a_new_message() {
        let mut b = connected_messages();
        b.status_line = true;
        b.on_message(msg("hi", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Failed("boom".to_string()) }, 1);
        assert!(no_edit_actions(&done), "{done:?}");
        assert!(!notices(&done).is_empty() || !replies(&done).is_empty(), "{done:?}");
    }

    #[test]
    fn messages_delivery_gives_each_turn_its_own_single_progress_message() {
        let mut b = connected_messages();
        let mut at = 0;
        for turn in 0..2 {
            b.on_message(msg(&format!("question number {turn}"), 1 + turn), at);
            if turn == 0 {
                b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, at);
            }
            let mut all = Vec::new();
            for now in (at..at + 90_000).step_by(1_000) {
                all.extend(b.on_tick(now));
            }
            assert_eq!(notices(&all).len(), 1, "turn {turn}: one progress message, not a stream: {all:?}");
            assert!(no_edit_actions(&all));
            at += 90_000;
            let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, at);
            assert!(no_edit_actions(&done));
            at += 1_000;
        }
    }

    #[test]
    fn without_streaming_the_answer_comes_whole() {
        let mut b = connected();
        b.stream = false;
        b.on_message(msg("q", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::Delta { thread: "t1".to_string(), text: "partial".to_string() }, 1_000);
        assert!(statuses(&b.on_tick(5_000)).is_empty());
        let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, 6_000);
        assert!(statuses(&done).is_empty() && replies(&done) == vec!["partial"], "{done:?}");
    }

    #[test]
    fn stop_closes_the_status_line_with_its_answer() {
        let mut b = connected();
        b.status_line = true;
        b.on_message(msg("long", 1), 0);
        let stopped = b.on_message(msg("/stop", 2), 10);
        assert_eq!(stopped, vec![Action::Receipt(2), Action::Status(StatusLine::Close), Action::Notice("Stopped.".to_string())]);
        // Linked mode never asks for typing it cannot show while a thread opens.
        let next = b.on_message(msg("again", 3), 20);
        assert!(!next.contains(&Action::Typing(true)), "{next:?}");
    }

    #[test]
    fn typing_progress_and_activity_while_a_turn_runs() {
        let mut b = connected();
        b.on_message(msg("run the tests", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::Activity { thread: "t1".to_string(), text: "running `pytest -q`".to_string() }, 0);
        assert_eq!(b.on_tick(5_000), vec![]);
        assert_eq!(b.on_tick(10_000), vec![Action::Typing(true)]);
        let progress = b.on_tick(FIRST_PROGRESS_MS);
        assert_eq!(notices(&progress), vec!["Still working (1m00s): running `pytest -q`"]);
        assert!(notices(&b.on_tick(FIRST_PROGRESS_MS + 1_000)).is_empty());
        assert_eq!(notices(&b.on_tick(FIRST_PROGRESS_MS + PROGRESS_EVERY_MS)).len(), 1);
        assert!(b.status(FIRST_PROGRESS_MS).starts_with("Answering for 1m00s: running"));
    }

    #[test]
    fn a_model_server_failure_says_what_to_do() {
        let mut b = connected();
        b.on_message(msg("hi", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Failed("error sending request for url (http://127.0.0.1:8000/v1/responses)".to_string()) }, 0);
        assert!(notices(&done)[0].contains("model server on gx10 isn't answering"));
    }

    #[test]
    fn a_benchmark_holding_the_model_says_when_to_ask_again() {
        let mut b = connected();
        b.on_message(msg("hi", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        // What Codex reports after its retries when the model gate answers 503 (`benchmark_running`).
        let gate = "unexpected status 503 Service Unavailable: The model is running a benchmark (run-a, 37/100 done, about 9 h left). Try later or run `ragon-admin night pause`., url: http://127.0.0.1:8000/v1/responses";
        let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Failed(gate.to_string()) }, 0);
        let notice = &notices(&done)[0];
        assert_eq!(
            notice,
            "The model on gx10 is busy with a benchmark run (run-a, 37/100 done, about 9 h left), so this question was not answered. Ask again when the run has finished."
        );
        assert!(!notice.contains("night pause") && !notice.contains("http") && !notice.contains("503"), "{notice}");
        assert_eq!(benchmark_holds_model("The model is running a benchmark (SWE-bench run r1). Try later or run `ragon-admin night pause`.").as_deref(), Some("SWE-bench run r1"));
        assert_eq!(benchmark_holds_model("unexpected status 500 Internal Server Error: boom"), None);
        assert_eq!(benchmark_holds_model("The model is running a benchmark ()."), None);
        // The next question is taken as usual.
        assert!(b.on_message(msg("again", 2), 1_000).iter().any(|a| matches!(a, Action::StartTurn { .. } | Action::StartThread | Action::ResumeThread(_))));
    }

    #[test]
    fn air_gap_on_sends_nothing_and_off_says_what_was_missed() {
        let mut b = connected();
        b.on_message(msg("working", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, 0);
        let on = b.on_airgap(true, 1_000);
        assert_eq!(on, vec![Action::Interrupt { thread: "t1".to_string(), turn: "u1".to_string(), owner_stop: None }]);
        assert!(b.on_message(msg("hello?", 2), 2_000).is_empty(), "not even a receipt");
        assert!(b.on_tick(100_000).is_empty());
        let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, 3_000);
        assert!(done.is_empty(), "{done:?}");
        let off = b.on_airgap(false, 1_000 + 3_600_000);
        let text = notices(&off).remove(0);
        assert!(text.contains("air-gapped for 1h00m") && text.contains("1 message(s)"), "{text}");
        assert!(b.on_airgap(false, 0).is_empty());
    }

    #[test]
    fn a_lost_connection_is_reported_once_and_questions_wait_for_it() {
        let mut b = connected();
        b.on_message(msg("q", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::Disconnected, 1_000);
        assert!(!b.is_busy());
        assert!(b.on_tick(5_000).is_empty());
        let notice = notices(&b.on_tick(11_000)).remove(0);
        assert!(notice.contains("isn't answering") && notice.contains("was lost"), "{notice}");
        assert!(b.on_tick(60_000).is_empty(), "only once");
        let waiting = b.on_message(msg("later", 2), 61_000);
        assert!(notices(&waiting)[0].contains("as soon as it is"));
        let back = b.on_agent(AgentEvent::Connected, 70_000);
        assert!(notices(&back)[0].contains("answering again"));
        // The thread must be resumed on the new connection before the queued question runs.
        assert!(back.contains(&Action::ResumeThread("t1".to_string())), "{back:?}");
    }

    #[test]
    fn a_quick_reconnect_reports_the_lost_answer_once() {
        let mut b = connected();
        b.on_message(msg("q", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::Disconnected, 1_000);
        let back = notices(&b.on_agent(AgentEvent::Connected, 2_000));
        assert_eq!(back.iter().filter(|n| n.contains("was lost")).count(), 1, "{back:?}");
        // A later outage with nothing running loses nothing.
        b.on_agent(AgentEvent::Disconnected, 60_000);
        let later = notices(&b.on_tick(75_000));
        assert!(later.len() == 1 && later[0].contains("isn't answering") && !later[0].contains("was lost"), "{later:?}");
    }

    #[test]
    fn a_stop_dropped_with_its_turn_is_not_told_with_the_next_one() {
        let mut b = connected();
        b.on_message(msg("go", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".into(), turn: "u1".into() }, 0);
        b.on_message(msg("/stop", 2), 1);
        b.sealed("t1".to_string(), true);
        b.on_message(msg("next", 3), 2);
        b.on_agent(AgentEvent::ThreadReady { thread: "t2".to_string() }, 2);
        b.on_agent(AgentEvent::TurnStarted { thread: "t2".into(), turn: "u2".into() }, 2);
        let done = notices(&b.on_agent(AgentEvent::TurnCompleted { thread: "t2".to_string(), outcome: TurnOutcome::Completed }, 3));
        assert!(!done.iter().any(|n| n.contains("Stopped")), "{done:?}");
    }

    /// A bridge whose turn `u1` on `t1` was stopped and ended before the interrupt was answered, and
    /// whose next turn `u2` on the same thread is stopped too.
    fn two_stopped_turns() -> Bridge {
        let mut b = connected();
        b.on_message(msg("first", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".into(), turn: "u1".into() }, 0);
        b.on_message(msg("/stop", 2), 1);
        b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Interrupted }, 2);
        b.on_message(msg("second", 3), 3);
        assert_eq!(b.running_thread(), Some("t1"));
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".into(), turn: "u2".into() }, 3);
        b.on_message(msg("/stop", 4), 4);
        b
    }

    #[test]
    fn a_late_success_for_a_finished_turn_does_not_answer_the_next_stop() {
        let mut b = two_stopped_turns();
        let late = b.on_agent(AgentEvent::Interrupted { thread: "t1".into(), turn: "u1".into(), owner_stop: Some(1) }, 5);
        assert!(notices(&late).is_empty(), "{late:?}");
        let refused = b.on_agent(AgentEvent::InterruptFailed { thread: "t1".into(), turn: "u2".into(), owner_stop: Some(2), error: "refused".into() }, 6);
        assert_eq!(notices(&refused), ["Could not stop it: refused"]);
    }

    #[test]
    fn a_late_refusal_for_a_finished_turn_does_not_clear_the_next_stop() {
        let mut b = two_stopped_turns();
        let late = b.on_agent(AgentEvent::InterruptFailed { thread: "t1".into(), turn: "u1".into(), owner_stop: Some(1), error: "no such turn".into() }, 5);
        assert!(notices(&late).is_empty(), "{late:?}");
        let taken = b.on_agent(AgentEvent::Interrupted { thread: "t1".into(), turn: "u2".into(), owner_stop: Some(2) }, 6);
        assert_eq!(notices(&taken), ["Stopped."]);
    }

    /// As in the chat bridge: only an end that reads as interrupted was stopped.
    #[test]
    fn a_turn_that_ends_by_itself_before_the_interrupt_is_answered_is_not_called_stopped() {
        for (outcome, told) in [(TurnOutcome::Completed, Vec::new()), (TurnOutcome::Failed("boom".to_string()), vec!["The answer failed: boom".to_string()])] {
            let mut b = connected();
            b.on_message(msg("go", 1), 0);
            b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
            b.on_agent(AgentEvent::TurnStarted { thread: "t1".into(), turn: "u1".into() }, 0);
            b.on_agent(AgentEvent::Delta { thread: "t1".into(), text: "done".into() }, 0);
            b.on_message(msg("/stop", 2), 1);
            let answered = outcome == TurnOutcome::Completed;
            let end = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome }, 2);
            assert_eq!(notices(&end), told, "{end:?}");
            assert_eq!(replies(&end), if answered { vec!["done".to_string()] } else { Vec::new() }, "{end:?}");
        }
    }

    /// §11: what the air gap stopped is never delivered as a finished answer, though the owner's
    /// `/stop` was still unanswered then.
    #[test]
    fn a_turn_stopped_by_the_owner_and_then_the_air_gap_is_not_delivered_as_finished() {
        let mut b = connected();
        b.on_message(msg("go", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".into(), turn: "u1".into() }, 0);
        b.on_agent(AgentEvent::Delta { thread: "t1".into(), text: "secret".into() }, 0);
        b.on_message(msg("/stop", 2), 1);
        b.on_airgap(true, 2);
        b.on_airgap(false, 3);
        let end = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, 4);
        assert!(replies(&end).is_empty() && notices(&end).is_empty(), "{end:?}");
    }

    /// §11: nor is it after the air gap has cleared, whatever still arrives of it and though the
    /// owner says `/stop` again then.
    #[test]
    fn a_turn_the_air_gap_stopped_stays_unrelayed_after_the_gap_clears() {
        for stop_again in [false, true] {
            let mut b = connected();
            b.on_message(msg("go", 1), 0);
            b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
            b.on_agent(AgentEvent::TurnStarted { thread: "t1".into(), turn: "u1".into() }, 0);
            b.on_agent(AgentEvent::Delta { thread: "t1".into(), text: "secret".into() }, 0);
            b.on_airgap(true, 1);
            b.on_airgap(false, 2);
            b.on_agent(AgentEvent::Delta { thread: "t1".into(), text: " more".into() }, 2);
            if stop_again {
                b.on_message(msg("/stop", 2), 3);
            }
            let end = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, 4);
            assert!(replies(&end).is_empty(), "stop again: {stop_again}: {end:?}");
            assert!(!b.is_busy());
        }
    }

    fn answer_request(b: &mut Bridge, translator: &mut crate::agent::Translator, reply: Value, now: u64) -> Vec<Action> {
        let messages = translator.read(&reply);
        let [crate::agent::Translated::Event(event)] = messages.as_slice() else { panic!("expected one event") };
        b.on_agent(event.clone(), now)
    }

    fn expect_interrupt(translator: &mut crate::agent::Translator, id: u64, actions: Vec<Action>) {
        let interrupt = actions.into_iter().find(|action| matches!(action, Action::Interrupt { .. })).unwrap();
        let Action::Interrupt { thread, turn, owner_stop } = interrupt else { unreachable!() };
        translator.expect(&serde_json::json!(id), crate::agent::Pending::Interrupt { thread, turn, owner_stop });
    }

    fn two_interrupts_of_one_turn() -> (Bridge, crate::agent::Translator) {
        let mut b = connected();
        b.stream = true;
        b.on_message(msg("question", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".into() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".into(), turn: "u1".into() }, 0);
        b.on_agent(AgentEvent::Delta { thread: "t1".into(), text: "partial answer".into() }, 0);
        let mut translator = crate::agent::Translator::default();
        expect_interrupt(&mut translator, 1, b.on_airgap(true, 1));
        b.on_airgap(false, 2);
        expect_interrupt(&mut translator, 2, b.on_message(msg("/stop", 2), 3));
        (b, translator)
    }

    #[test]
    fn only_the_owners_interrupt_reply_answers_the_stop() {
        let (mut b, mut translator) = two_interrupts_of_one_turn();
        let first = answer_request(&mut b, &mut translator, serde_json::json!({"id": 1, "result": {}}), 4);
        assert!(notices(&first).is_empty(), "{first:?}");
        let second = answer_request(&mut b, &mut translator, serde_json::json!({"id": 2, "result": {}}), 5);
        assert_eq!(notices(&second), ["Stopped."]);
    }

    #[test]
    fn interrupt_refusals_do_not_resume_a_withheld_stream() {
        let (mut b, mut translator) = two_interrupts_of_one_turn();
        let first = answer_request(&mut b, &mut translator, serde_json::json!({"id": 1, "error": {"message": "first refusal"}}), 4);
        let tick = b.on_tick(10_000);
        assert!(tick.is_empty(), "{tick:?}");
        assert!(notices(&first).is_empty(), "{first:?}");

        let second = answer_request(&mut b, &mut translator, serde_json::json!({"id": 2, "error": {"message": "second refusal"}}), 10_001);
        assert_eq!(notices(&second), ["Could not stop it: second refusal"]);
        let tick = b.on_tick(20_000);
        assert!(tick.is_empty(), "{tick:?}");
    }

    #[test]
    fn an_interrupted_start_error_is_reported_as_a_failure() {
        let mut b = connected();
        b.on_message(msg("question", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".into() }, 0);
        b.on_message(msg("/stop", 2), 1);
        let mut translator = crate::agent::Translator::default();
        translator.expect(&serde_json::json!(1), crate::agent::Pending::StartTurn { thread: "t1".into() });
        let done = answer_request(&mut b, &mut translator, serde_json::json!({"id": 1, "error": {"message": "interrupted"}}), 2);
        assert_eq!(notices(&done), ["The answer failed: interrupted"]);
    }

    #[test]
    fn a_question_opening_its_thread_when_the_connection_drops_is_asked_again() {
        let mut b = connected();
        b.on_message(msg("q", 1), 0);
        b.on_agent(AgentEvent::Disconnected, 1);
        let back = b.on_agent(AgentEvent::Connected, 2);
        assert!(back.contains(&Action::StartThread), "{back:?}");
    }

    #[test]
    fn a_bridge_that_is_served_no_more_says_so_once_and_asks_nothing() {
        let mut b = connected();
        answered(&mut b, "one", "a", 1);
        b.on_agent(AgentEvent::Disconnected, 2);
        b.on_message(msg("waits", 3), 3);
        let stopped = b.on_agent(AgentEvent::NotServed, 4);
        assert_eq!(notices(&stopped), [NOT_SERVED]);
        assert!(b.on_agent(AgentEvent::NotServed, 5).is_empty(), "only once");
        assert!(b.on_tick(60_000).is_empty(), "the server is not called down");
        let later = b.on_message(msg("later", 6), 60_001);
        assert_eq!(notices(&later), [NOT_SERVED]);
        assert!(!b.is_busy() && b.queue.is_empty());
        // Set up again: nothing of before is asked.
        let back = b.on_agent(AgentEvent::Connected, 70_000);
        assert!(notices(&back).is_empty() && !back.iter().any(|a| matches!(a, Action::StartTurn { .. } | Action::StartThread)), "{back:?}");
        assert!(!b.on_message(msg("now", 70_001), 70_001).is_empty() && b.is_busy());
    }

    #[test]
    fn an_attachment_makes_any_text_a_question() {
        let mut b = connected();
        let image = Attachment { id: "a.jpg".to_string(), content_type: "image/jpeg".to_string(), filename: None, size: None };
        let actions = b.on_message(OwnerMessage { text: "/new".to_string(), attachments: vec![image.clone()], timestamp: 1 }, 0);
        assert_eq!(actions[2], Action::StartThread);
        let ready = b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        assert!(ready.iter().any(|a| matches!(a, Action::Upload { attachments, .. } if attachments == &vec![image.clone()])), "{ready:?}");
        assert!(!ready.iter().any(|a| matches!(a, Action::StartTurn { .. })), "the turn waits for the upload");
    }

    fn shot(path: Option<&str>, text: Option<&str>, vision: bool) -> Uploaded {
        Uploaded { name: "shot.jpg".to_string(), image: true, path: path.map(str::to_string), text: text.map(str::to_string), vision, heard: None }
    }

    fn voice_note(heard: Result<&str, &str>) -> Uploaded {
        Uploaded { name: "voice.m4a".to_string(), image: false, path: None, text: None, vision: false, heard: Some(heard.map(str::to_string).map_err(str::to_string)) }
    }

    /// A voice note is transcribed on the node, said back ("Heard: …") and asked (§19.5); a
    /// failure is said and, alone, asks nothing.
    #[test]
    fn a_voice_note_is_heard_echoed_and_asked_and_a_failure_is_said() {
        let mut b = connected();
        let note = Attachment { id: "v.m4a".to_string(), content_type: "audio/aac".to_string(), filename: None, size: None };
        b.on_message(OwnerMessage { text: String::new(), attachments: vec![note.clone()], timestamp: 1 }, 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        let done = b.on_agent(AgentEvent::Uploaded { thread: "t1".to_string(), uploads: vec![voice_note(Ok("which one is quieter"))] }, 0);
        assert_eq!(notices(&done), vec!["Heard: which one is quieter"]);
        assert!(done.contains(&Action::StartTurn { thread: "t1".to_string(), text: "which one is quieter".to_string(), images: vec![] }), "{done:?}");
        b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, 0);
        b.on_message(OwnerMessage { text: String::new(), attachments: vec![note], timestamp: 2 }, 0);
        let failed = b.on_agent(AgentEvent::Uploaded { thread: "t1".to_string(), uploads: vec![voice_note(Err("Speech-to-text is not running"))] }, 0);
        assert!(notices(&failed)[0].starts_with("I couldn't transcribe the voice message (Speech-to-text is not running)"), "{failed:?}");
        assert!(!failed.iter().any(|a| matches!(a, Action::StartTurn { .. })));
        assert!(!b.is_busy());
    }

    /// one morning: a screenshot alone in Note to Self reached the model as an empty
    /// message, and the model answered about the thread's previous topic. Now an image with nothing
    /// readable is answered by the bridge, and no turn starts.
    #[test]
    fn an_image_alone_that_cannot_be_read_never_becomes_an_empty_turn() {
        let mut b = connected();
        let image = Attachment { id: "x.jpg".to_string(), content_type: "image/jpeg".to_string(), filename: None, size: None };
        b.on_message(OwnerMessage { text: String::new(), attachments: vec![image], timestamp: 1 }, 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        // No text read, a model without images: nothing to ask.
        let done = b.on_agent(AgentEvent::Uploaded { thread: "t1".to_string(), uploads: vec![shot(Some("/ask/q/shot.jpg"), None, false)] }, 0);
        assert!(!done.iter().any(|a| matches!(a, Action::StartTurn { .. })), "{done:?}");
        assert_eq!(notices(&done), vec![UNREADABLE_IMAGE]);
        assert!(done.contains(&Action::Typing(false)));
        assert!(!b.is_busy());
        // The attachment never arrived (signal-cli had not downloaded it): said so, still no turn.
        let image = Attachment { id: "y.jpg".to_string(), content_type: "image/jpeg".to_string(), filename: None, size: None };
        b.on_message(OwnerMessage { text: String::new(), attachments: vec![image], timestamp: 2 }, 0);
        let done = b.on_agent(AgentEvent::Uploaded { thread: "t1".to_string(), uploads: vec![shot(None, None, true)] }, 0);
        assert_eq!(notices(&done), vec![NOT_RECEIVED]);
        assert!(!done.iter().any(|a| matches!(a, Action::StartTurn { .. })));
    }

    #[test]
    fn a_screenshot_reaches_the_model_as_its_text_and_as_an_image_when_the_model_takes_images() {
        let mut b = connected();
        let image = Attachment { id: "x.jpg".to_string(), content_type: "image/jpeg".to_string(), filename: None, size: None };
        b.on_message(OwnerMessage { text: String::new(), attachments: vec![image], timestamp: 1 }, 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        let uploads = vec![shot(Some("/ask/q/shot.jpg"), Some("Air purifier HEPA 13"), true)];
        let done = b.on_agent(AgentEvent::Uploaded { thread: "t1".to_string(), uploads }, 0);
        assert_eq!(
            done,
            vec![Action::StartTurn { thread: "t1".to_string(), text: "[Screenshot text: Air purifier HEPA 13]".to_string(), images: vec!["/ask/q/shot.jpg".to_string()] }]
        );
        // Text-only model: the text alone; the question keeps its words first.
        assert_eq!(
            compose("compare it", &[shot(Some("/p.jpg"), Some("Model X"), false)]),
            Composed::Turn { text: "compare it\n\n[Screenshot text: Model X]".to_string(), images: vec![] }
        );
        // An image the model takes but with no text on it: the image alone is a question.
        assert_eq!(compose("", &[shot(Some("/p.jpg"), None, true)]), Composed::Turn { text: String::new(), images: vec!["/p.jpg".to_string()] });
        // Words with an image nobody can read: the words go on, with a note.
        let Composed::Turn { text, images } = compose("what is this?", &[shot(Some("/p.jpg"), None, false)]) else { panic!() };
        assert!(text.starts_with("what is this?") && text.contains("could not be read") && images.is_empty(), "{text}");
        // A file is saved and named.
        let pdf = Uploaded { name: "r.pdf".to_string(), image: false, path: Some("/ask/q/r.pdf".to_string()), text: None, vision: true, heard: None };
        assert_eq!(compose("", &[pdf]), Composed::Turn { text: "[Attached and saved in this thread's folder: r.pdf]".to_string(), images: vec![] });
    }

    #[test]
    fn stop_while_uploading_starts_no_turn() {
        let mut b = connected();
        let image = Attachment { id: "x.jpg".to_string(), content_type: "image/jpeg".to_string(), filename: None, size: None };
        b.on_message(OwnerMessage { text: "look".to_string(), attachments: vec![image], timestamp: 1 }, 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_message(msg("/stop", 2), 0);
        let done = b.on_agent(AgentEvent::Uploaded { thread: "t1".to_string(), uploads: vec![shot(Some("/p.jpg"), Some("text"), true)] }, 0);
        assert!(!done.iter().any(|a| matches!(a, Action::StartTurn { .. })), "{done:?}");
        assert!(!b.is_busy());
    }

    /// one morning: one answer ran sixteen minutes. Past its time the agent is told
    /// to answer now; still running, interrupted, and a final turn asks for the answer with no
    /// tools; that one out of time too, the owner gets what it wrote and a line saying so.
    #[test]
    fn an_answer_past_its_time_is_steered_then_interrupted_then_given_a_final_turn() {
        let mut b = connected();
        b.on_message(msg("compare these two purifiers", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, 0);
        let budget = b.limits.answer_ms.unwrap();
        let steer = b.on_tick(budget);
        assert!(steer.iter().any(|a| matches!(a, Action::Steer { text, .. } if text.contains("Stop now: run no more tools"))), "{steer:?}");
        let interrupt = b.on_tick(budget + limits::GRACE_MS);
        assert!(interrupt.contains(&Action::Interrupt { thread: "t1".to_string(), turn: "u1".to_string(), owner_stop: None }));
        assert!(notices(&interrupt)[0].starts_with("This is taking too long (this answer has taken 3 min)"), "{interrupt:?}");
        b.on_agent(AgentEvent::Delta { thread: "t1".to_string(), text: "half a sent".to_string() }, budget + limits::GRACE_MS);
        let ended = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Interrupted }, budget + limits::GRACE_MS + 1);
        assert_eq!(replies(&ended), vec!["half a sent\n\n(cut off: this answer has taken 3 min)"], "the partial is kept: {ended:?}");
        assert!(notices(&ended).is_empty(), "no error: {ended:?}");
        let Some(Action::StartTurn { text, .. }) = ended.iter().find(|a| matches!(a, Action::StartTurn { .. })) else { panic!("{ended:?}") };
        assert!(text.contains("without running any tool"));
        let start = budget + limits::GRACE_MS + 1;
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u2".to_string() }, start);
        b.on_agent(AgentEvent::Delta { thread: "t1".to_string(), text: "The first one is quieter".to_string() }, start);
        let late = b.on_tick(start + limits::FINAL_BUDGET_MS);
        assert!(late.contains(&Action::Interrupt { thread: "t1".to_string(), turn: "u2".to_string(), owner_stop: None }), "{late:?}");
        assert!(!notices(&late).iter().any(|n| n.contains("taking too long")), "said once: {late:?}");
        let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Interrupted }, start + limits::FINAL_BUDGET_MS);
        assert_eq!(replies(&done), vec!["The first one is quieter"]);
        assert_eq!(notices(&done), vec![limits::GAVE_UP]);
        assert!(!b.is_busy());
    }

    #[test]
    fn a_queued_final_turn_keeps_its_time() {
        for seated in [true, false] {
            let mut b = connected();
            b.on_message(msg("compare these two purifiers", 1), 0);
            b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
            b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, 0);
            let budget = b.limits.answer_ms.unwrap();
            b.on_tick(budget);
            b.on_tick(budget + limits::GRACE_MS);
            let start = budget + limits::GRACE_MS + 1;
            b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Interrupted }, start);
            b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u2".to_string() }, start);
            let place = |position| AgentEvent::QueuePosition { thread: "t1".to_string(), turn: "u2".to_string(), position };
            b.on_agent(place(Some(3)), start + 2_000);
            b.on_agent(place(Some(1)), start + 60_000);
            let interrupts = |actions: &[Action]| actions.iter().any(|a| matches!(a, Action::Interrupt { .. }));
            let seat = start + 10 * limits::FINAL_BUDGET_MS;
            assert!(!interrupts(&b.on_tick(seat)), "it waits for its seat");
            // The seat, or a first word whose seat was not told.
            b.on_agent(if seated { place(None) } else { AgentEvent::Delta { thread: "t1".to_string(), text: "The".to_string() } }, seat);
            // Two seconds of its time ran before the queue.
            let end = seat + limits::FINAL_BUDGET_MS - 2_000;
            assert!(!interrupts(&b.on_tick(end - 1)));
            assert!(interrupts(&b.on_tick(end)));
        }
    }

    #[test]
    fn the_tool_cap_and_a_long_command_steer_too_and_the_owners_stop_wins() {
        let mut b = connected();
        b.on_message(msg("look it up", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".to_string(), turn: "u1".to_string() }, 0);
        b.on_agent(AgentEvent::ToolStarted { thread: "t1".to_string(), item: "c1".to_string(), command: Some("sleep 60; curl https://www.google.com/search?q=x".to_string()) }, 1_000);
        let steer = b.on_tick(61_000);
        assert!(steer.iter().any(|a| matches!(a, Action::Steer { text, .. } if text.contains("the command `sleep 60; curl"))), "{steer:?}");
        // The owner's /stop: no final turn.
        b.on_message(msg("/stop", 2), 62_000);
        let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Interrupted }, 63_000);
        assert!(!done.iter().any(|a| matches!(a, Action::StartTurn { .. })), "{done:?}");
    }

    #[test]
    fn a_ragon_web_without_the_chat_prompt_gets_an_ask_thread() {
        let mut b = connected();
        assert_eq!(b.on_message(msg("hi", 1), 0)[2], Action::StartThread);
        let fallback = b.on_agent(AgentEvent::ThreadFailed { error: "no prompt named \"chat\" may be chosen here; named prompts: ask, default".to_string() }, 0);
        assert_eq!(fallback, vec![Action::StartAskThread]);
        let ready = b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        assert!(ready.iter().any(|a| matches!(a, Action::StartTurn { .. })));
    }

    /// Files back (§19.6): a file the agent made and named in its answer is offered after it, and
    /// sent only on YES; one not named, or the owner's own upload, is not offered; none at air gap on.
    #[test]
    fn a_file_the_agent_made_and_named_is_offered_and_sent_only_on_yes() {
        let mut b = connected();
        b.on_message(msg("compare them in a table", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 5);
        b.on_agent(AgentEvent::Delta { thread: "t1".to_string(), text: "The table is in report.md.".to_string() }, 5);
        let done = b.on_agent(AgentEvent::TurnCompleted { thread: "t1".to_string(), outcome: TurnOutcome::Completed }, 9);
        assert!(done.contains(&Action::FindFiles { thread: "t1".to_string(), since_ms: 5, answer: "The table is in report.md.".to_string() }), "{done:?}");
        let files = vec![("report.md".to_string(), 2048), ("scratch.py".to_string(), 10), ("huge.bin".to_string(), FILE_LIMIT + 1)];
        let offered = b.on_agent(AgentEvent::Made { thread: "t1".to_string(), files, answer: "The table is in report.md.".to_string() }, 10);
        assert_eq!(notices(&offered), vec!["Ragon made report.md (2 KB). Reply YES to get it here, or NO."]);
        let yes = b.on_message(msg("yes", 2), 11);
        assert!(yes.contains(&Action::SendFile { thread: "t1".to_string(), name: "report.md".to_string() }), "{yes:?}");
        assert!(!yes.iter().any(|a| matches!(a, Action::AnswerApproval { .. })), "the agent is not answered");
        // NO keeps it; at air gap on nothing is offered.
        b.on_agent(AgentEvent::Made { thread: "t1".to_string(), files: vec![("report.md".to_string(), 1)], answer: "report.md".to_string() }, 12);
        assert_eq!(notices(&b.on_message(msg("no", 3), 13)), vec!["Not sent; it stays in the thread's folder."]);
        b.on_airgap(true, 14);
        assert!(b.on_agent(AgentEvent::Made { thread: "t1".to_string(), files: vec![("report.md".to_string(), 1)], answer: "report.md".to_string() }, 15).is_empty());
    }

    /// Desk work from the phone (DESK_WORK DK-7, row DW6): `/desk` opens a desk thread (never the
    /// `chat` one, no folder named) with the task as its first turn, a refusal is shown with no
    /// fallback thread, a file it makes is offered like any other and sent only on YES, and an
    /// ordinary question afterwards is not a desk start.
    #[test]
    fn a_desk_task_opens_a_desk_thread_and_its_file_is_sent_only_on_yes() {
        let actions = connected().on_message(msg("/desk summarise notes.docx", 1), 0);
        assert!(notices(&actions)[0].contains("Desk work from the phone is off"));
        assert!(!actions.contains(&Action::StartDeskThread));

        let mut b = connected();
        b.desk_work = true;
        let first = b.on_message(msg("/desk summarise notes.docx", 1), 0);
        assert!(first.contains(&Action::StartDeskThread) && !first.contains(&Action::StartThread), "{first:?}");
        let ready = b.on_agent(AgentEvent::ThreadReady { thread: "d1".to_string() }, 1);
        assert!(ready.iter().any(|a| matches!(a, Action::StartTurn { thread, text, .. } if thread == "d1" && text == "summarise notes.docx")), "{ready:?}");
        b.on_agent(AgentEvent::Delta { thread: "d1".to_string(), text: "The summary is in report.docx.".to_string() }, 5);
        let done = b.on_agent(AgentEvent::TurnCompleted { thread: "d1".to_string(), outcome: TurnOutcome::Completed }, 9);
        assert!(done.iter().any(|a| matches!(a, Action::FindFiles { thread, .. } if thread == "d1")), "{done:?}");
        let offered = b.on_agent(AgentEvent::Made { thread: "d1".to_string(), files: vec![("report.docx".to_string(), 4096)], answer: "The summary is in report.docx.".to_string() }, 10);
        assert_eq!(notices(&offered), vec!["Ragon made report.docx (4 KB). Reply YES to get it here, or NO."]);
        assert!(!offered.iter().any(|a| matches!(a, Action::SendFile { .. })), "nothing is sent before YES");
        assert!(b.on_message(msg("yes", 2), 11).contains(&Action::SendFile { thread: "d1".to_string(), name: "report.docx".to_string() }));
        // The next ordinary question is the desk thread's follow-up, never a new desk start.
        let next = b.on_message(msg("and shorter", 3), 12);
        assert!(!next.contains(&Action::StartDeskThread), "{next:?}");
    }

    #[test]
    fn a_desk_refusal_is_shown_and_no_other_thread_takes_the_task() {
        let mut b = connected();
        b.desk_work = true;
        assert!(b.on_message(msg("/desk summarise notes.docx", 1), 0).contains(&Action::StartDeskThread));
        let refused = b.on_agent(AgentEvent::ThreadFailed { error: "No desk folder is chosen on the primary".to_string() }, 1);
        assert_eq!(notices(&refused), vec!["Couldn't open the thread: No desk folder is chosen on the primary"]);
        assert!(!refused.iter().any(|a| matches!(a, Action::StartThread | Action::StartAskThread | Action::StartDeskThread | Action::StartTurn { .. })), "{refused:?}");
        // An older `ragon web` that does not know the prompt is a refusal too, not an Ask thread.
        let mut old = connected();
        old.desk_work = true;
        old.on_message(msg("/desk summarise notes.docx", 1), 0);
        let none = old.on_agent(AgentEvent::ThreadFailed { error: "no prompt named \"desk-work\" may be chosen here".to_string() }, 1);
        assert!(!none.iter().any(|a| matches!(a, Action::StartAskThread | Action::StartThread)), "{none:?}");
        // The next ordinary question opens an ordinary thread.
        assert!(b.on_message(msg("hello", 2), 3).contains(&Action::StartThread));
    }

    #[test]
    fn a_desk_task_waits_for_an_idle_bridge_and_is_ignored_at_air_gap_on() {
        let mut b = connected();
        b.desk_work = true;
        b.on_message(msg("a question", 1), 0);
        let busy = b.on_message(msg("/desk summarise notes.docx", 2), 1);
        assert!(!busy.contains(&Action::StartDeskThread) && notices(&busy)[0].starts_with("Desk work starts a thread of its own"), "{busy:?}");
        assert!(notices(&b.on_message(msg("/desk", 1), 0))[0].starts_with("Say the task"));
        let mut gapped = connected();
        gapped.desk_work = true;
        gapped.on_airgap(true, 1);
        assert!(gapped.on_message(msg("/desk summarise notes.docx", 2), 2).is_empty());
    }

    /// Night Shift from the phone (§19.7): `/night add` carries the last exchange, is confirmed
    /// before anything is queued (YES for one repository, a number for several), and NO queues nothing.
    #[test]
    fn night_add_is_confirmed_and_carries_the_last_exchange() {
        let mut b = connected();
        answered(&mut b, "why does the parser drop tabs?", "Because split_whitespace eats them.", 1);
        let asked = b.on_message(msg("/night add fix it so tabs survive", 2), 10);
        let Some(Action::NightRepos { task }) = asked.iter().find(|a| matches!(a, Action::NightRepos { .. })).cloned() else { panic!("{asked:?}") };
        assert!(task.starts_with("fix it so tabs survive\n\nContext, from the phone conversation") && task.contains("Question: why does the parser drop tabs?") && task.contains("Answer: Because split_whitespace"), "{task}");
        let one = vec![("/w/app".to_string(), "app".to_string())];
        let confirm = b.on_agent(AgentEvent::NightRepos { task: task.clone(), repos: one }, 11);
        assert!(notices(&confirm)[0].starts_with("Queue this for Night Shift tonight, in app?") && notices(&confirm)[0].ends_with("Reply YES or NO."));
        let yes = b.on_message(msg("yes", 3), 12);
        assert!(yes.contains(&Action::NightAdd { repo: "/w/app".to_string(), task: task.clone() }), "{yes:?}");
        // Several: a number chooses; YES alone asks again; NO queues nothing.
        let two = vec![("/w/app".to_string(), "app".to_string()), ("/w/lib".to_string(), "lib".to_string())];
        let listed = b.on_agent(AgentEvent::NightRepos { task: "t".to_string(), repos: two.clone() }, 13);
        assert!(notices(&listed)[0].contains("1. app\n2. lib"), "{listed:?}");
        assert_eq!(notices(&b.on_message(msg("yes", 4), 14)), vec!["Reply with the repository's number (1–2), or NO."]);
        assert!(b.on_message(msg("2", 5), 15).contains(&Action::NightAdd { repo: "/w/lib".to_string(), task: "t".to_string() }));
        b.on_agent(AgentEvent::NightRepos { task: "t".to_string(), repos: two }, 16);
        assert_eq!(notices(&b.on_message(msg("no", 6), 17)), vec!["Not queued."]);
        // None set up: says how.
        assert_eq!(notices(&b.on_agent(AgentEvent::NightRepos { task: "t".to_string(), repos: vec![] }, 18)), vec![NO_NIGHT_REPOS]);
        assert!(b.on_message(msg("/night status", 7), 19).contains(&Action::NightStatus));
        assert!(notices(&b.on_message(msg("/night", 8), 20))[0].starts_with("/night add <task>"));
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(duration(45_000), "45s");
        assert_eq!(duration(130_000), "2m10s");
        assert_eq!(duration(3_900_000), "1h05m");
    }

    #[test]
    fn auto_commands_and_formatting_follow_the_spec() {
        let mut b = connected();
        assert!(b.on_message(msg("/auto list", 1), 10).contains(&Action::Auto(AutoOp::List)));
        assert!(b.on_message(msg("/auto show daily-1", 2), 11).contains(&Action::Auto(AutoOp::Show("daily-1".to_string()))));
        assert!(b.on_message(msg("/auto pause daily-1", 3), 12).contains(&Action::Auto(AutoOp::Pause("daily-1".to_string()))));
        assert!(b.on_message(msg("/auto resume daily-1", 4), 13).contains(&Action::Auto(AutoOp::Resume("daily-1".to_string()))));
        assert!(b.on_message(msg("/auto run daily-1", 5), 14).contains(&Action::Auto(AutoOp::Run("daily-1".to_string()))));
        assert_eq!(notices(&b.on_message(msg("/auto", 6), 15)), vec![AUTO_USAGE]);
        assert_eq!(notices(&b.on_message(msg("/auto run ../bad", 7), 16)), vec!["Invalid automation id."]);
        assert_eq!(notices(&b.on_message(msg("/auto show reports", 8), 17)), vec!["Invalid automation id."]);

        assert_eq!(auto_list_text(&json!({ "automations": [] })), "No scheduled automations.");
        let payload = json!({
            "automations": [
                {
                    "id": "daily-1",
                    "valid": true,
                    "foreign": false,
                    "owner": "box-a",
                    "file": {
                        "name": "Daily audit",
                        "status": "ACTIVE",
                        "rrule": "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
                        "cwds": ["/w/app"],
                        "prompt": "Check dependencies."
                    },
                    "sidecar": { "notify": "findings" }
                },
                { "id": "broken", "valid": false, "validation_error": "invalid RRULE" }
            ]
        });
        let listed = auto_list_text(&payload);
        assert!(listed.contains("• daily-1 — ACTIVE [app] Daily audit (FREQ=DAILY;BYHOUR=9;BYMINUTE=0)"), "{listed}");
        assert!(listed.contains("• broken — invalid (invalid RRULE)"), "{listed}");
        let shown = auto_show_text(&payload, "daily-1");
        assert!(shown.contains("Daily audit (daily-1)") && shown.contains("Projects: app") && shown.contains("Prompt: Check dependencies."), "{shown}");
        assert!(auto_show_text(&payload, "missing").contains("No automation \"missing\""));

        let fallback = json!({
            "run_id": "run-7",
            "name": "Daily audit",
            "project": "app",
            "final_message": "x".repeat(4_000)
        });
        let formatted = auto_report_text(&fallback).unwrap();
        assert_eq!(formatted.chars().count(), AUTO_REPORT_CHARS);
        assert!(formatted.ends_with("\nragon://automations/run-7"));

        let oversized_text = json!({
            "run_id": "run-8",
            "text": format!("**Daily audit** (app)\n{}\nragon://automations/run-8", "y".repeat(4_000))
        });
        let capped_text = auto_report_text(&oversized_text).unwrap();
        assert_eq!(capped_text.chars().count(), AUTO_REPORT_CHARS);
        assert!(capped_text.ends_with("…\nragon://automations/run-8"), "{capped_text}");

        let inline_link_only = json!({
            "text": format!("**Daily audit**\n{}\nragon://automations/run-9", "z".repeat(4_000))
        });
        let capped_inline = auto_report_text(&inline_link_only).unwrap();
        assert_eq!(capped_inline.chars().count(), AUTO_REPORT_CHARS);
        assert!(capped_inline.ends_with("…\nragon://automations/run-9"), "{capped_inline}");
    }

    #[test]
    fn automation_update_views_directly_and_asks_yes_no_before_create_update_or_delete() {
        let mut b = connected();
        b.on_message(msg("schedule a daily lint", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 1);

        // View needs no YES/NO.
        let view = b.on_agent(
            AgentEvent::AutomationToolCall { id: json!(11), thread: "t1".to_string(), arguments: json!({ "mode": "view" }) },
            2,
        );
        assert_eq!(view, vec![Action::AutomationView { id: json!(11), filter_id: None }]);

        // Invalid weekday (#36225) fails immediately without asking YES/NO.
        let bad = b.on_agent(
            AgentEvent::AutomationToolCall {
                id: json!(12),
                thread: "t1".to_string(),
                arguments: json!({ "mode": "create", "name": "Bad", "prompt": "x", "rrule": "FREQ=WEEKLY;BYDAY=MON" }),
            },
            3,
        );
        assert!(matches!(&bad[0], Action::AnswerApproval { id, result } if *id == json!(12) && result["success"] == false));

        // Create asks YES/NO; NO declines without mutating.
        let create = b.on_agent(
            AgentEvent::AutomationToolCall {
                id: json!(13),
                thread: "t1".to_string(),
                arguments: json!({ "mode": "create", "name": "Daily Lint", "prompt": "Run clippy.", "rrule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0" }),
            },
            4,
        );
        assert!(notices(&create)[0].contains("Daily Lint") && notices(&create)[0].ends_with("Reply YES or NO."));
        let no = b.on_message(msg("no", 2), 5);
        assert!(no.iter().any(|a| matches!(a, Action::AnswerApproval { id, result } if *id == json!(13) && result["success"] == false)));
        assert!(!no.iter().any(|a| matches!(a, Action::AutomationMutate { .. })));

        // Update asks YES/NO; YES mutates only the supplied field.
        let upd = b.on_agent(
            AgentEvent::AutomationToolCall {
                id: json!(14),
                thread: "t1".to_string(),
                arguments: json!({ "mode": "update", "id": "daily-lint", "status": "PAUSED" }),
            },
            6,
        );
        assert!(notices(&upd)[0].contains("daily-lint") && notices(&upd)[0].contains("New status: PAUSED"));
        let yes = b.on_message(msg("yes", 3), 7);
        assert!(yes.contains(&Action::AutomationMutate {
            id: json!(14),
            method: "PATCH",
            path: "/api/automations/daily-lint".to_string(),
            body: Some(json!({ "status": "PAUSED" })),
        }));

        // Delete asks YES/NO; YES sends DELETE.
        let del = b.on_agent(
            AgentEvent::AutomationToolCall {
                id: json!(15),
                thread: "t1".to_string(),
                arguments: json!({ "mode": "delete", "id": "daily-lint" }),
            },
            8,
        );
        assert!(notices(&del)[0].contains("Delete scheduled automation `daily-lint`?"));
        let yes_del = b.on_message(msg("yes", 4), 9);
        assert!(yes_del.contains(&Action::AutomationMutate {
            id: json!(15),
            method: "DELETE",
            path: "/api/automations/daily-lint".to_string(),
            body: None,
        }));

        // B3: Non-ASCII UTF-8 UNTIL returns a clean validation error instead of panicking.
        let utf8_until = b.on_agent(
            AgentEvent::AutomationToolCall {
                id: json!(16),
                thread: "t1".to_string(),
                arguments: json!({ "mode": "create", "name": "UTF8 Until", "prompt": "x", "rrule": "FREQ=DAILY;UNTIL=2026123ä235959" }),
            },
            10,
        );
        assert!(matches!(&utf8_until[0], Action::AnswerApproval { id, result } if *id == json!(16) && result["success"] == false));

        // B1: Partial update with destination="thread" and 4,000-byte prompt (omitting kind) asks YES/NO rather than failing heartbeat cap.
        let cron_thread = b.on_agent(
            AgentEvent::AutomationToolCall {
                id: json!(17),
                thread: "t1".to_string(),
                arguments: json!({ "mode": "update", "id": "daily-lint", "destination": "thread", "prompt": "p".repeat(4_000) }),
            },
            11,
        );
        let cron_prompt = &notices(&cron_thread)[0];
        assert!(cron_prompt.contains("daily-lint") && cron_prompt.ends_with("Reply YES or NO."));
        // Single-letter alias "y" and numeric "1" do NOT approve an automation mutation.
        let alias_y = b.on_message(msg("y", 5), 12);
        assert!(!alias_y.iter().any(|a| matches!(a, Action::AutomationMutate { .. })));
        let num_1 = b.on_message(msg("1", 6), 13);
        assert!(!num_1.iter().any(|a| matches!(a, Action::AutomationMutate { .. })));
        let decline_cron = b.on_message(msg("NO", 7), 14);
        assert!(decline_cron.iter().any(|a| matches!(a, Action::AnswerApproval { id, result } if *id == json!(17) && result["success"] == false)));

        b.on_agent(AgentEvent::TurnStarted { thread: "t1".into(), turn: "u1".into() }, 15);
        // Overlapping pending prompts require explicit `YES <code>` / `NO <code>` even after the earlier prompt resolves.
        b.on_agent(
            AgentEvent::Approval {
                id: json!(18),
                thread: "t1".to_string(),
                turn: "u1".into(),
                kind: ApprovalKind::Command,
                command: Some("cargo check".to_string()),
                cwd: None,
                host: None,
                reason: None, item: "i".to_string(), files: vec![],
            },
            15,
        );
        b.on_agent(
            AgentEvent::AutomationToolCall {
                id: json!(19),
                thread: "t1".to_string(),
                arguments: json!({ "mode": "delete", "id": "daily-lint" }),
            },
            16,
        );
        // Plain "yes" answers the front command approval (id 18) and displays the queued automation prompt (id 19).
        let first_yes = b.on_message(msg("yes", 8), 17);
        assert!(first_yes.iter().any(|a| matches!(a, Action::AnswerApproval { id, .. } if *id == json!(18))));
        assert!(!first_yes.iter().any(|a| matches!(a, Action::AutomationMutate { .. })));
        let shown_auto = &notices(&first_yes)[0];
        let code = shown_auto
            .lines()
            .find_map(|l| l.strip_prefix("Confirmation code: "))
            .and_then(|rest| rest.split_whitespace().next())
            .expect("confirmation code in prompt");
        // Plain "yes" is still rejected because the automation overlapped with another pending prompt.
        let bare_yes = b.on_message(msg("yes", 9), 18);
        assert!(!bare_yes.iter().any(|a| matches!(a, Action::AutomationMutate { .. })));
        // Explicit `YES <code>` approves the exact automation mutation.
        let coded_yes = b.on_message(msg(&format!("YES {code}"), 10), 19);
        assert!(coded_yes.contains(&Action::AutomationMutate {
            id: json!(19),
            method: "DELETE",
            path: "/api/automations/daily-lint".to_string(),
            body: None,
        }));
    }

    #[test]
    fn an_automation_question_resolved_elsewhere_is_dropped_and_a_later_yes_applies_nothing() {
        let mut b = connected();
        b.on_message(msg("schedule a daily lint", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 1);
        for (id, mode) in [(31, "delete"), (32, "delete")] {
            b.on_agent(
                AgentEvent::AutomationToolCall { id: json!(id), thread: "t1".to_string(), arguments: json!({ "mode": mode, "id": "daily-lint" }) },
                2,
            );
            // A window on the same thread answered it first.
            let closed = b.on_agent(AgentEvent::RequestResolved { id: json!(id) }, 3);
            assert!(closed.iter().any(|a| matches!(a, Action::Notice(t) if t == "Answered elsewhere.")), "{closed:?}");
            let yes = b.on_message(msg("yes", 5), 4);
            assert!(!yes.iter().any(|a| matches!(a, Action::AutomationMutate { .. })), "a YES must not apply a resolved question: {yes:?}");
        }
        // A resolved id that is not ours closes nothing.
        b.on_agent(
            AgentEvent::AutomationToolCall { id: json!(33), thread: "t1".to_string(), arguments: json!({ "mode": "delete", "id": "daily-lint" }) },
            5,
        );
        b.on_agent(AgentEvent::RequestResolved { id: json!(99) }, 6);
        // The plain yes may still be for one of the two that are gone; the code says which it is for.
        let plain = b.on_message(msg("yes", 6), 7);
        assert!(!plain.iter().any(|a| matches!(a, Action::AutomationMutate { .. })), "{plain:?}");
        let code = b.approvals[0].automation.as_ref().unwrap().code.clone();
        let yes = b.on_message(msg(&format!("yes {code}"), 7), 8);
        assert!(yes.iter().any(|a| matches!(a, Action::AutomationMutate { id, .. } if *id == json!(33))));
    }

    /// The bridge with its first turn running, and what the server's messages lead to.
    fn running() -> (Bridge, crate::agent::Translator) {
        let mut b = connected();
        b.on_message(msg("go", 1), 0);
        b.on_agent(AgentEvent::ThreadReady { thread: "t1".to_string() }, 0);
        b.on_agent(AgentEvent::TurnStarted { thread: "t1".into(), turn: "u1".into() }, 0);
        (b, crate::agent::Translator::default())
    }

    fn told(b: &mut Bridge, translator: &mut crate::agent::Translator, message: &Value, now: u64) -> Vec<Action> {
        let mut all = Vec::new();
        for read in translator.read(message) {
            let crate::agent::Translated::Event(event) = read else { panic!("{message}") };
            all.extend(b.on_agent(event, now));
        }
        all
    }

    fn decisions(actions: &[Action]) -> Vec<(Value, String)> {
        actions.iter().filter_map(|a| if let Action::AnswerApproval { id, result } = a { Some((id.clone(), result["decision"].as_str().unwrap_or_default().to_string())) } else { None }).collect()
    }

    fn named_files(path: &str) -> Value {
        json!({ "method": "item/fileChange/patchUpdated", "params": { "threadId": "t1", "turnId": "u1", "itemId": "f", "changes": [{ "path": path, "kind": { "type": "add" }, "diff": "" }] } })
    }

    fn asks_for_files(id: u64) -> Value {
        json!({ "id": id, "method": "item/fileChange/requestApproval", "params": { "threadId": "t1", "turnId": "u1", "itemId": "f" } })
    }

    fn asks_for(id: u64, command: &str) -> Value {
        json!({ "id": id, "method": "item/commandExecution/requestApproval", "params": { "threadId": "t1", "turnId": "u1", "itemId": "i", "command": command, "cwd": "/w" } })
    }

    /// The four digits after the last YES of a question.
    fn code_of(notice: &str) -> String {
        let code: String = notice.rsplit("YES ").next().unwrap().chars().take_while(char::is_ascii_digit).collect();
        assert_eq!(code.len(), 4, "a code: {notice}");
        code
    }

    #[test]
    fn bug_3730_a_yes_written_under_a_question_that_is_gone_does_not_answer_the_next_one() {
        for gone in ["replaced while another waits", "replaced", "answered elsewhere", "timed out"] {
            for (word, decision) in [("YES", "accept"), ("NO", "decline")] {
                let (mut b, mut translator) = running();
                told(&mut b, &mut translator, &named_files("/w/a"), 0);
                assert!(notices(&told(&mut b, &mut translator, &asks_for_files(5), 0))[0].contains("/w/a"));
                let mut shown = Vec::new();
                if gone == "replaced while another waits" {
                    shown.extend(told(&mut b, &mut translator, &asks_for(6, "rm -rf build"), 1));
                }
                let mut now = 2;
                shown.extend(match gone {
                    "answered elsewhere" => b.on_agent(AgentEvent::RequestResolved { id: json!(5) }, now),
                    "timed out" => {
                        now = 1 + APPROVAL_MS;
                        b.on_tick(now)
                    }
                    _ => told(&mut b, &mut translator, &named_files("/etc/b"), now),
                });
                if gone != "replaced while another waits" {
                    shown.extend(told(&mut b, &mut translator, &asks_for(6, "rm -rf build"), now));
                }
                assert!(notices(&shown).last().unwrap().contains("rm -rf build"), "{gone}: {shown:?}");
                // Written under the question that is gone.
                let delayed = b.on_message(msg("yes", 3), now);
                assert!(decisions(&delayed).is_empty(), "{gone}: a delayed yes answered the next question: {delayed:?}");
                let again = notices(&delayed).pop().unwrap();
                assert!(again.contains("rm -rf build"), "{gone}: asked again: {again}");
                let code = code_of(&again);
                let other = if code == "1111" { "2222" } else { "1111" };
                assert!(decisions(&b.on_message(msg(&format!("YES {other}"), 4), now)).is_empty(), "{gone}: another code");
                assert_eq!(decisions(&b.on_message(msg(&format!("{word} {code}"), 5), now)), [(json!(6), decision.to_string())], "{gone}");
                // The owner answered: the question after that takes a plain answer.
                told(&mut b, &mut translator, &asks_for(7, "ls"), now);
                assert_eq!(decisions(&b.on_message(msg(word, 6), now)), [(json!(7), decision.to_string())], "{gone}");
            }
        }
    }

    #[test]
    fn bug_3729_two_different_values_never_look_the_same_on_an_approval() {
        let update = |path: &str, target: Option<&str>| json!([{ "path": path, "kind": { "type": "update", "move_path": target }, "diff": "" }]);
        let files = |changes: Value| asked_after(&[("item/started", changes)], "fileChange", json!({})).1;
        let automation = |prompt: &str, name: &str| {
            let arguments = json!({ "mode": "create", "name": name, "prompt": prompt, "rrule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0" });
            connected().on_agent(AgentEvent::AutomationToolCall { id: json!(6), thread: "t1".into(), arguments }, 0)
        };
        type Asked<'a> = &'a dyn Fn(&str) -> Vec<Action>;
        let places: [(&str, Asked); 11] = [
            ("command", &|value| asked(value, "/w", "").1),
            ("folder", &|value| asked("ls", &format!("/w/{value}"), "").1),
            ("reason", &|value| asked("ls", "/w", &format!("for {value}.")).1),
            ("host", &|value| asked_by_the_server("commandExecution", json!({ "networkApprovalContext": { "host": value, "protocol": "https" } })).1),
            ("folder of files", &|value| asked_by_the_server("fileChange", json!({ "grantRoot": format!("/w/{value}") })).1),
            ("file", &|value| files(update(&format!("/w/{value}"), None))),
            ("moved file", &|value| files(update(&format!("/w/{value}"), Some("/w/target")))),
            ("where it goes", &|value| files(update("/w/source", Some(&format!("/w/{value}"))))),
            ("automation's prompt", &|value| automation(value, "Nightly")),
            ("automation's name", &|value| automation("tidy", &format!("n{value}n"))),
            ("made file", &|value| connected().on_agent(AgentEvent::Made { thread: "t1".into(), files: vec![(value.to_string(), 2_048)], answer: format!("See {value}") }, 0)),
        ];
        let without_code = |actions: Vec<Action>| -> Vec<String> { notices(&actions)[0].lines().filter(|line| !line.starts_with("Confirmation code: ")).map(str::to_string).collect() };
        let mut wrong = Vec::new();
        for (one, other) in [
            ("a\u{202e}b", "a\\u{202e}b"),
            ("a\\u{202e}b", "a\\\\u{202e}b"),
            ("a\nb", "a\\nb"),
            ("a\\nb", "a\\\\nb"),
            ("a\tb", "a\\tb"),
            ("a\tb", "a b"),
            ("a\u{200b}b", "ab"),
            ("a\u{a0}b", "a b"),
            ("a  b", "a b"),
            ("ab", "ab "),
            ("ab", " ab"),
            ("ab", "ab\n"),
        ] {
            for (place, shown) in &places {
                let (a, b) = (shown(one), shown(other));
                if notices(&a).is_empty() || notices(&b).is_empty() {
                    continue;
                }
                assert_eq!(without_code(shown(one)), without_code(shown(one)), "{place}: the same value is the same card");
                if without_code(a) == without_code(b) {
                    wrong.push(format!("{place}: {one:?} and {other:?}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{} pairs look the same:\n{}", wrong.len(), wrong.join("\n"));
    }

    #[test]
    fn bug_3729_the_prompt_that_is_sent_is_the_prompt_that_was_shown() {
        for mode in ["create", "update"] {
            let prompt = "  tidy\n the cache  \n";
            let arguments = json!({ "mode": mode, "id": "nightly", "name": "Nightly", "prompt": prompt, "rrule": "FREQ=DAILY;BYHOUR=9;BYMINUTE=0" });
            let mut b = connected();
            let shown = notices(&b.on_agent(AgentEvent::AutomationToolCall { id: json!(6), thread: "t1".into(), arguments }, 0)).remove(0);
            let yes = b.on_message(msg("yes", 2), 1);
            let sent = yes.iter().find_map(|a| if let Action::AutomationMutate { body, .. } = a { body.clone() } else { None }).unwrap();
            assert_eq!(sent["prompt"], json!(prompt), "{mode}");
            let read: Vec<&str> = shown.lines().filter_map(|line| line.strip_prefix("│ ")).collect();
            assert_eq!(read, ["  tidy", " the cache\\u{20}\\u{20}", ""], "{mode}: every space and line of it\n{shown}");
        }
    }

    #[test]
    fn bug_3729_two_repositories_of_one_name_are_told_apart() {
        let repos = vec![("/a/site".to_string(), "site".to_string()), ("/b/site".to_string(), "site".to_string())];
        let asked = connected().on_agent(AgentEvent::NightRepos { task: "tidy".into(), repos }, 0);
        assert!(notices(&asked)[0].contains("1. site (/a/site)\n2. site (/b/site)"), "{asked:?}");
    }

    /// The part of a long Night Shift task that is shown ends at a whole character, emoji included (#4229).
    #[test]
    fn bug_4229_a_long_night_task_is_not_cut_inside_an_emoji() {
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{200d}\u{1f466}";
        let task = format!("{}{family}{}", "a".repeat(398), "b".repeat(100));
        let repos = vec![("/r/one".to_string(), "one".to_string())];
        let asked = notices(&connected().on_agent(AgentEvent::NightRepos { task, repos }, 0));
        let card = asked.iter().find(|text| text.contains("Queue this")).expect("the question");
        for part in ['\u{1f468}', '\u{1f469}', '\u{1f467}', '\u{1f466}'] {
            assert!(!card.contains(part), "half an emoji is shown: {card}");
        }
        assert!(card.contains(&"a".repeat(398)) && card.contains("The last 107 characters"), "{card}");
    }
}
