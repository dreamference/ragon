//! The conversation model both adapters share (RAGON_CHAT §3): which thread a chat is on,
//! commands, turns and their streamed answers, steering, approvals, and the air gap.
//!
//! Adapters turn what their messenger delivers into [`Inbound`] and render [`Outbound`]; they
//! never talk to the agent. A chat is named by a key, `telegram:<chat id>` or `matrix:<room id>`,
//! whose prefix picks the adapter that renders it. The hub talks to the agent only through an
//! [`AgentHandle`], so the tests drive it with a scripted stand-in.

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;

use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

use crate::agent::AgentHandle;
use crate::agent::CONNECTED;
use crate::attachments;
use crate::attachments::Media;
use crate::attachments::Uploaded;
use crate::limits;
use crate::limits::Limits;
use crate::limits::Verdict;
use crate::limits::Watch;
use ragon_web_server::chat_settings::ChatSettings;

use crate::repo_notice::BranchName;
use crate::repo_notice::RefusedAction;
use crate::repo_notice::RepoName;
use crate::repo_notice::RepoNotice;
use crate::repo_notice::RepoNoticeKind;
use crate::groups::Groups;
use crate::groups::Role;
use crate::store::ThreadRef;
use crate::store::Threads;

/// The callback a WeCom reply answers and the member whose access it requires.
#[derive(Clone, Debug, PartialEq)]
pub struct WecomRequest {
    pub id: String,
    pub member: String,
}

/// What an adapter hands the hub, from a paired user only (the `Group*` kinds come from anyone in
/// a group: the hub reads the sender's role itself).
#[derive(Clone, Debug, PartialEq)]
pub enum Inbound {
    WecomText { chat: String, request: WecomRequest, text: String },
    WecomAnswer { chat: String, request: WecomRequest, approval: String, choice: usize },
    /// A message, or a command (`/new`, …).
    Text { chat: String, text: String },
    /// A message with attachments (its caption as `text`), and what the adapter could not take,
    /// named for the user ("a sticker").
    Media { chat: String, text: String, attachments: Vec<Media>, dropped: Vec<String> },
    /// The messenger's own stop control (Telegram's button on a streaming answer).
    Stop { chat: String },
    /// A button pressed or a reaction on an approval: `choice` indexes its options.
    /// `approval` is the nonce the hub gave the request (never a counter, MOONSHOT §3.2).
    Answer { chat: String, approval: String, choice: usize },
    /// A message in a group (MESSENGER_GROUPS): `sender` is the messenger's stable user id (the
    /// identity a pairing binds), `tagged` whether it mentions the bot or replies to it (GR-3). The
    /// hub decides what the group is allowed and what role the turn has, the owner included.
    Group { chat: String, sender: String, tagged: bool, text: String },
    /// The stop control in a group: only the owner and named members may stop its turn.
    GroupStop { chat: String, sender: String },
    /// A button pressed or a reaction on an approval in a group (GR-7): only the owner or a named
    /// member's counts; anyone else's is ignored and answered with one line.
    GroupAnswer { chat: String, sender: String, approval: String, choice: usize },
}

/// What the hub asks an adapter to show.
#[derive(Clone, Debug, PartialEq)]
pub enum Outbound {
    /// Orders the callback ID with the output produced while processing it.
    WecomCallback { chat: String, request: WecomRequest },
    /// A turn is running; the answer so far (empty before the first word).
    Draft { chat: String, text: String },
    /// The final answer, in Markdown.
    Message { chat: String, markdown: String },
    /// One line from the bridge itself, plain text.
    Notice { chat: String, text: String },
    /// A fixed-template repository notice for Telegram or Discord (CHAT_REPOS §5.3, §12.2): never
    /// free text.
    RepoNotice { chat: String, notice: RepoNotice },
    /// Fixed refusal when typed text arrives in a repository's topic or while a repository is
    /// current for the chat (`Repo work happens in the app.` with the Open button, CHAT_REPOS §2).
    RepoTypedRefusal { chat: String, repo: RepoName },
    /// A request from the agent, with its options; the last option always declines.
    Approval { chat: String, id: String, text: String, options: Vec<String> },
    /// An approval was answered, declined for lack of an answer, or resolved elsewhere.
    ApprovalClosed { chat: String, id: String, outcome: String },
    /// A topic's thread got its name (from the first message): the topic is renamed after it.
    ThreadNamed { chat: String, name: String },
    /// A file the agent made, sent because the user said so (MOONSHOT §3.7).
    File { chat: String, name: String, bytes: Vec<u8> },
    /// The turn is over: drop the draft, stop "typing".
    TurnEnded { chat: String },
}

impl Outbound {
    pub fn chat(&self) -> &str {
        match self {
            Outbound::Draft { chat, .. }
            | Outbound::Message { chat, .. }
            | Outbound::Notice { chat, .. }
            | Outbound::RepoNotice { chat, .. }
            | Outbound::RepoTypedRefusal { chat, .. }
            | Outbound::Approval { chat, .. }
            | Outbound::ApprovalClosed { chat, .. }
            | Outbound::WecomCallback { chat, .. }
            | Outbound::ThreadNamed { chat, .. }
            | Outbound::File { chat, .. }
            | Outbound::TurnEnded { chat } => chat,
        }
    }
}

/// What a chat bound to another account is told, once a day, when `ragon web` here refuses its account.
pub const OTHER_ACCOUNT: &str = "Your account's sessions do not run on this machine.";

/// The adapter a chat key belongs to: the part before the first `:`.
pub fn adapter_of(chat: &str) -> &str {
    chat.split(':').next().unwrap_or_default()
}

/// Whether `adapter`'s messenger carries the conversation off this machine (Telegram, Discord, WeChat): it
/// is paused at `/airgapped on`, and typed text there is refused while a repository is current.
pub fn off_node(adapter: &str) -> bool {
    matches!(adapter, "telegram" | "discord" | "kakao" | "wechat" | "wecom")
}

/// Whether the bridge's own pushes (Night Shift's morning report, automation reports, sync notices)
/// may go to this messenger. WeChat's iLink and WeCom's bot only reply to a message (spec §6.2, §7): no push.
pub fn pushable(adapter: &str) -> bool {
    !matches!(adapter, "wechat" | "wecom")
}

/// An off-node messenger's name, as its user knows it.
fn messenger_name(adapter: &str) -> &'static str {
    match adapter {
        "discord" => "Discord",
        "kakao" => "KakaoTalk",
        "wechat" => "WeChat",
        "wecom" => "WeCom",
        _ => "Telegram",
    }
}

/// The one line an off-node messenger gets at `/airgapped on` instead of an answer.
pub fn airgap_pause(adapter: &str) -> String {
    let name = messenger_name(adapter);
    format!("The air gap is on, so {name} is paused: it would carry this conversation off your machine. Use Matrix, or turn the air gap off on the machine.")
}

/// A Telegram topic's id in a chat key (`telegram:<chat id>/<topic id>`, MOONSHOT §3.1): each topic
/// is its own conversation, with its own thread. Other keys have none.
pub fn topic_of(chat: &str) -> Option<&str> {
    let rest = chat.strip_prefix("telegram:")?;
    rest.split_once('/').map(|(_, topic)| topic).filter(|topic| !topic.is_empty())
}

/// A chat key without its topic.
pub fn base_of(chat: &str) -> &str {
    match topic_of(chat) {
        Some(topic) => &chat[..chat.len() - topic.len() - 1],
        None => chat,
    }
}

pub const HELP: &str = "Ragon, from your phone. Each conversation is an Ask thread on your machine.\n\
/new — the next message starts a new thread\n\
/stop — stop the running answer\n\
/threads — your recent threads\n\
/use <n> — continue thread n from /threads\n\
/status — what Ragon is doing\n\
/night add <task> — queue a task for Night Shift tonight, with this thread's last exchange; /night status — the queue\n\
/auto list — scheduled automations; /auto show|pause|resume|run <id>; /auto add <name> | <RRULE> | <prompt> [| <dir>], /auto edit <id> name|schedule|prompt|dir <text>, /auto delete <id> (each asks YES/NO first)\n\
/push — push this chat's repository branch to the forge, after you confirm\n\
/merge — merge its branch into the default branch, after you confirm\n\
/whoami — the account this chat is paired to; /sessions — chats paired to it\n\
/help — this list";

/// How long a `/push` or `/merge` confirmation stays open in the chat: inside the ten minutes
/// `ragon web`'s confirmation nonce lives (CHAT_REPOS §4.7).
pub const REPO_CONFIRM_TIMEOUT: Duration = Duration::from_secs(300);

/// A query parameter, percent-encoded (chat keys carry `:`, `!`, `/` and `-`).
fn query_escape(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// A checkout's thread id as `ragon web` names it: short, and only letters, digits, `-` and `_`.
fn valid_thread(thread: &str) -> bool {
    !thread.is_empty() && thread.len() <= 64 && thread.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Settings (RAGON_CHAT §10).
#[derive(Clone, Debug)]
pub struct HubConfig {
    /// `~/.ragon/chat`.
    pub dir: PathBuf,
    pub approval_timeout: Duration,
    pub draft_interval: Duration,
    /// A draft is resent at least this often while a turn runs (Telegram keeps one 30 s).
    pub draft_refresh: Duration,
    pub max_threads: usize,
    /// How often the air-gap level is read (and the chat settings, when `reload_settings`).
    pub airgap_interval: Duration,
    /// The `[chat]` settings of the user's configuration (`ragon_web_server::chat_settings`).
    pub settings: ChatSettings,
    /// The user's configuration, read again for the settings with the air gap; None in tests.
    pub settings_file: Option<PathBuf>,
    /// How often Night Shift's reports are looked for.
    pub report_interval: Duration,
    /// How often pending Mini App launch-pair requests are looked for.
    pub pair_interval: Duration,
    /// How often repository notices (`GET /api/repos/notices`) are looked for (default 2 s).
    pub repo_notice_interval: Duration,
    /// After "answer now", how long before the interrupt; the final turn's time (limits.rs).
    pub grace: Duration,
    pub final_budget: Duration,
    /// A shorter answer bound for one adapter (KakaoTalk's callback window, KAKAO_WECHAT §5.4);
    /// never longer than the shared one.
    pub adapter_answer: std::collections::BTreeMap<String, Duration>,
}

impl HubConfig {
    pub fn new(dir: PathBuf) -> HubConfig {
        HubConfig {
            dir,
            approval_timeout: Duration::from_secs(600),
            draft_interval: Duration::from_millis(1000),
            draft_refresh: Duration::from_secs(20),
            max_threads: 10,
            airgap_interval: Duration::from_secs(60),
            settings: ChatSettings::default(),
            settings_file: None,
            report_interval: Duration::from_secs(300),
            pair_interval: Duration::from_secs(300),
            repo_notice_interval: Duration::from_secs(2),
            grace: Duration::from_millis(limits::GRACE_MS),
            final_budget: Duration::from_millis(limits::FINAL_BUDGET_MS),
            adapter_answer: std::collections::BTreeMap::new(),
        }
    }
}

/// One turn the bridge started, until it completes.
struct Turn {
    chat: String,
    id: Option<String>,
    /// Agent messages in order: (item id, text, phase).
    items: Vec<(String, String, Option<String>)>,
    error: Option<String>,
    dirty: bool,
    last_draft: Instant,
    /// Its bounds (limits.rs).
    watch: Watch,
    /// Why the bridge interrupted it, when it did.
    limit_reason: Option<String>,
    /// When it started (milliseconds since the epoch): files changed since are the agent's.
    started_ms: u64,
    /// The role of the person who sent the message that started it; `None` in a one-to-one chat.
    role: Option<Role>,
    /// The file changes the agent made, as (path, diff), for the group to see (GR-6).
    changes: Vec<(String, String)>,
    changes_overflow: bool,
    /// The id of the group member whose message started it (GR-14's log line for the answer).
    sender: Option<String>,
}

impl Turn {
    fn draft(&self) -> String {
        self.items.iter().map(|(_, text, _)| text.trim()).filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n\n")
    }

    /// The answer: the items marked final, or else the last message. A short last word after a
    /// longer earlier message ("The answer above stands.") brings that message with it: the phone
    /// shows only this, and in 2 of 56 Ask turns the model gave its answer before a
    /// tool call and then only referred to it.
    fn answer(&self) -> String {
        let finals: Vec<&str> = self
            .items
            .iter()
            .filter(|(_, _, phase)| phase.as_deref() == Some("final_answer"))
            .map(|(_, text, _)| text.trim())
            .filter(|text| !text.is_empty())
            .collect();
        let last = if finals.is_empty() {
            self.items.iter().rev().map(|(_, text, _)| text.trim()).find(|text| !text.is_empty()).unwrap_or_default().to_string()
        } else {
            finals.join("\n\n")
        };
        if last.chars().count() >= SUBSTANTIVE {
            return last;
        }
        // Never the model's commentary between tool calls, and only a message long enough to be an
        // answer: a short "I'll check two pages" before a tool call is not one.
        let earlier = self
            .items
            .iter()
            .filter(|(_, _, phase)| phase.as_deref() != Some("commentary"))
            .map(|(_, text, _)| text.trim())
            .filter(|text| !text.is_empty() && *text != last && !last.contains(*text))
            .max_by_key(|text| text.chars().count());
        match earlier {
            Some(earlier) if earlier.chars().count() >= EARLIER_ANSWER => format!("{earlier}\n\n{last}"),
            _ => last,
        }
    }

    /// The paths and diffs of a `fileChange` item.
    fn add_changes(&mut self, item: &Value) {
        let Some(changes) = item.get("changes").and_then(Value::as_array) else { return };
        if self.changes_overflow { return; }
        if self.changes.len().saturating_add(changes.len()) > 32 {
            self.changes_overflow = true;
            self.changes.clear();
            return;
        }
        for change in changes {
            let path = change["path"].as_str().unwrap_or_default();
            let diff = change["diff"].as_str().unwrap_or_default();
            if path.is_empty() || path.len() > 4096 || diff.len() > 16_384 {
                self.changes_overflow = true;
                self.changes.clear();
                return;
            }
            self.changes.push((path.to_owned(), diff.to_owned()));
        }
    }

    fn delta(&mut self, item: &str, delta: &str) {
        match self.items.iter_mut().find(|(id, _, _)| id == item) {
            Some((_, text, _)) => text.push_str(delta),
            None => self.items.push((item.to_string(), delta.to_string(), None)),
        }
        self.dirty = true;
    }

    fn completed_item(&mut self, item: &Value) {
        let Some(id) = item.get("id").and_then(Value::as_str) else { return };
        let text = item.get("text").and_then(Value::as_str).unwrap_or_default().to_string();
        let phase = item.get("phase").and_then(Value::as_str).map(str::to_string);
        match self.items.iter_mut().find(|(existing, _, _)| existing == id) {
            Some(entry) => {
                entry.1 = text;
                entry.2 = phase;
            }
            None => self.items.push((id.to_string(), text, phase)),
        }
        self.dirty = true;
    }
}

/// The one line a group gives anyone who answers an approval they may not (GR-7).
pub const WHO_MAY_APPROVE: &str = "Only the owner or a named member of this group can approve; your answer was ignored.";

/// What a typed word answers an approval with: `yes` (when there are two choices), `no`, or a
/// choice's number; the same words as in a one-to-one chat.
fn text_choice(text: &str, replies: usize) -> Option<usize> {
    if replies == 0 {
        return None;
    }
    match text.trim().to_ascii_lowercase().as_str() {
        "yes" | "y" | "approve" | "ok" | "✅" if replies == 2 => Some(0),
        "no" | "n" | "decline" | "❌" => Some(replies - 1),
        number => number.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).filter(|n| *n < replies),
    }
}

/// The diff of a group task's file changes, as the group sees it (GR-6): paths relative to the
/// group's folder, capped, fenced so it cannot be taken for the bot's own words.
/// Whether `path` is the group's folder or under it: absolute, no `..` step, compared by path
/// components (so `/srv/projectX` is not inside `/srv/project`).
fn inside_folder(folder: &str, path: &str) -> bool {
    let path = std::path::Path::new(path);
    !folder.is_empty() && path.is_absolute() && !path.components().any(|part| matches!(part, std::path::Component::ParentDir)) && path.starts_with(folder)
}

fn diff_text(changes: &[(String, String)], folder: &str) -> String {
    const CAP: usize = 3_000;
    let mut body = String::new();
    for (path, diff) in changes {
        let shown = if inside_folder(folder, path) {
            std::path::Path::new(path).strip_prefix(folder).map_or_else(|_| path.clone(), |rest| rest.display().to_string())
        } else {
            body.push_str("A change outside the group's folder was withheld.\n");
            continue
        };
        body.push_str(&format!("--- {shown}\n{}\n", diff.trim_end().replace("```", "` ` `")));
    }
    let total = body.chars().count();
    let body: String = body.chars().take(CAP).collect();
    let more = if total > CAP { format!("\n… {} more characters; the rest is in the group's folder.", total - CAP) } else { String::new() };
    format!("Ragon changed {} file(s) in the group's folder:\n```diff\n{}\n```{more}", changes.len(), body.trim_end())
}

/// How many messages may wait behind a group thread's running turn, and how many of them one sender's.
pub const GROUP_QUEUE_PER_THREAD: usize = 8;
/// Answers-only turns running at once on the node (GR-9); GR11 adds the per-user and per-group rates.
pub const ANSWERS_RUNNING_MAX: usize = 4;
pub const GROUP_QUEUE_PER_SENDER: usize = 2;

/// When no repository can take a phone's Night Shift task.
pub const NO_NIGHT_REPOS: &str = "Night Shift has no repository to queue in from the phone yet. Queue one task from a checkout on the node (`ragon`, then /night add), or list it as night_repos = [\"~/path/to/repo\"] under [chat] in ~/.config/dreamference/config.toml.";

/// A phone's Night Shift task with the thread's last exchange after it, so the night knows what
/// "this" was.
pub fn with_context(task: &str, exchange: Option<&(String, String)>) -> String {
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

/// `/api/night/status` as lines for a phone.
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
pub const AUTO_USAGE: &str = "/auto list shows scheduled automations; /auto show|pause|resume|run <id>; /auto add <name> | <RRULE> | <prompt> [| <dir>]; /auto edit <id> name|schedule|prompt|dir <text>; /auto delete <id>.";
/// Longest prompt a phone may write: the whole text is shown in the question the owner answers.
pub const AUTO_PHONE_PROMPT_CHARS: usize = 1_500;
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
    /// Create, edit and delete (AUTOMATIONS §3.3): the bridge asks YES/NO before it sends any.
    Add { name: String, rrule: String, prompt: String, dir: Option<String> },
    Edit { id: String, field: String, value: String },
    Delete(String),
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
        ["delete", id] => valid_auto_id(id).then(|| AutoOp::Delete((*id).to_string())).ok_or("Invalid automation id."),
        ["add", ..] => parse_auto_add(rest.trim_start()["add".len()..].trim()),
        ["edit", id, field, ..] => {
            if !valid_auto_id(id) {
                return Err("Invalid automation id.");
            }
            let field = match *field {
                "name" => "name",
                "schedule" | "rrule" => "rrule",
                "prompt" => "prompt",
                "dir" | "project" => "cwds",
                _ => return Err(AUTO_USAGE),
            };
            let value = rest.trim_start()["edit".len()..].trim_start()[id.len()..].trim_start()[words[2].len()..].trim();
            if value.is_empty() {
                return Err(AUTO_USAGE);
            }
            if field == "prompt" && value.chars().count() > AUTO_PHONE_PROMPT_CHARS {
                return Err("That prompt is too long for the phone; edit it in Work.");
            }
            Ok(AutoOp::Edit { id: (*id).to_string(), field: field.to_string(), value: value.to_string() })
        }
        _ => Err(AUTO_USAGE),
    }
}

/// `<name> | <RRULE> | <prompt> [| <dir>]`.
fn parse_auto_add(rest: &str) -> Result<AutoOp, &'static str> {
    let parts: Vec<&str> = rest.splitn(4, '|').map(str::trim).collect();
    let [name, rrule, prompt, ..] = parts.as_slice() else { return Err(AUTO_USAGE) };
    if name.is_empty() || name.chars().count() > 80 || prompt.is_empty() || !rrule.to_ascii_uppercase().contains("FREQ=") {
        return Err(AUTO_USAGE);
    }
    if prompt.chars().count() > AUTO_PHONE_PROMPT_CHARS {
        return Err("That prompt is too long for the phone; create it in Work.");
    }
    let dir = parts.get(3).copied().filter(|d| !d.is_empty()).map(str::to_string);
    Ok(AutoOp::Add { name: (*name).to_string(), rrule: (*rrule).to_string(), prompt: (*prompt).to_string(), dir })
}

/// The dynamic tool a phone thread is offered (AUTOMATIONS §5): the name `ragon web`'s policy
/// defines under `windowTools`.
pub const AUTOMATION_TOOL: &str = "automation_update";

/// What a call of [`AUTOMATION_TOOL`] from a phone thread asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolCall {
    /// `view`: the list, or one automation.
    View(Option<String>),
    /// `create`, `update`, `delete`: each is asked as YES/NO before it is sent.
    Write(AutoOp),
}

fn plain_line(text: &str, limit: usize) -> bool {
    !text.trim().is_empty() && text.chars().count() <= limit && !text.chars().any(char::is_control)
}

/// Reads the tool's arguments. Strict on purpose: a key the phone may not set (model, effort,
/// destination, target thread, extra settings), a second field in one update, a second project or
/// a text the owner could not read whole in the question is refused, so the model sees why and the
/// owner is never asked about something the question does not show.
pub fn parse_tool_call(args: &Value) -> Result<ToolCall, String> {
    let object = args.as_object().ok_or_else(|| "The arguments must be an object.".to_string())?;
    let mode = object.get("mode").and_then(Value::as_str).ok_or_else(|| "mode must be view, create, update or delete.".to_string())?;
    let allowed: &[&str] = match mode {
        "view" | "delete" => &["mode", "id"],
        "create" => &["mode", "kind", "name", "rrule", "prompt", "cwds"],
        "update" => &["mode", "id", "name", "rrule", "prompt", "status", "cwds"],
        _ => return Err("mode must be view, create, update or delete.".to_string()),
    };
    if let Some(key) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(format!("`{key}` cannot be set from the phone; use Work for it."));
    }
    let text = |key: &str| -> Result<Option<&str>, String> {
        match object.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(value)) => Ok(Some(value.as_str())),
            Some(_) => Err(format!("`{key}` must be text.")),
        }
    };
    let id = || -> Result<String, String> {
        text("id")?.filter(|id| valid_auto_id(id)).map(str::to_string).ok_or_else(|| "id must name one automation.".to_string())
    };
    let cwds = || -> Result<Option<String>, String> {
        match object.get("cwds") {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Array(list)) if list.len() <= 1 => match list.first() {
                None => Ok(None),
                Some(Value::String(dir)) if plain_line(dir, 500) => Ok(Some(dir.trim().to_string())),
                Some(_) => Err("cwds must hold one plain folder path.".to_string()),
            },
            Some(_) => Err("cwds may hold one folder from the phone.".to_string()),
        }
    };
    let name = |value: &str| -> Result<String, String> {
        if plain_line(value, 80) { Ok(value.trim().to_string()) } else { Err("name must be one plain line of at most 80 characters.".to_string()) }
    };
    let rrule = |value: &str| -> Result<String, String> {
        if plain_line(value, 500) && value.to_ascii_uppercase().contains("FREQ=") { Ok(value.trim().to_string()) } else { Err("rrule must be an RFC 5545 rule with FREQ=.".to_string()) }
    };
    let prompt = |value: &str| -> Result<String, String> {
        if value.trim().is_empty() || value.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
            return Err("prompt must be text.".to_string());
        }
        if value.chars().count() > AUTO_PHONE_PROMPT_CHARS {
            return Err("That prompt is too long for the phone; create it in Work.".to_string());
        }
        Ok(value.trim().to_string())
    };
    match mode {
        "view" => Ok(ToolCall::View(match text("id")? {
            None => None,
            Some(_) => Some(id()?),
        })),
        "delete" => Ok(ToolCall::Write(AutoOp::Delete(id()?))),
        "create" => {
            if text("kind")?.is_some_and(|kind| kind != "cron") {
                return Err("Only scheduled (cron) automations can be created from the phone.".to_string());
            }
            Ok(ToolCall::Write(AutoOp::Add {
                name: name(text("name")?.unwrap_or_default())?,
                rrule: rrule(text("rrule")?.unwrap_or_default())?,
                prompt: prompt(text("prompt")?.unwrap_or_default())?,
                dir: cwds()?,
            }))
        }
        _ => {
            let id = id()?;
            let mut edits = Vec::new();
            if let Some(value) = text("name")? {
                edits.push(("name", name(value)?));
            }
            if let Some(value) = text("rrule")? {
                edits.push(("rrule", rrule(value)?));
            }
            if let Some(value) = text("prompt")? {
                edits.push(("prompt", prompt(value)?));
            }
            if let Some(value) = text("status")? {
                match value.to_ascii_uppercase().as_str() {
                    status @ ("ACTIVE" | "PAUSED") => edits.push(("status", status.to_string())),
                    _ => return Err("status must be ACTIVE or PAUSED.".to_string()),
                }
            }
            if object.get("cwds").is_some_and(|v| !v.is_null()) {
                edits.push(("cwds", cwds()?.ok_or_else(|| "cwds must hold one folder path.".to_string())?));
            }
            match <[(&str, String); 1]>::try_from(edits) {
                Ok([(field, value)]) => Ok(ToolCall::Write(AutoOp::Edit { id, field: field.to_string(), value })),
                Err(_) => Err("An update changes one thing at a time: name, rrule, prompt, status or cwds.".to_string()),
            }
        }
    }
}

/// The answer to a tool call.
pub fn tool_result(success: bool, text: &str) -> Value {
    json!({ "success": success, "contentItems": [{ "type": "inputText", "text": text }] })
}

/// The JSON a confirmed phone write sends, and the question's text: the whole name, schedule and
/// prompt, never a cut preview (AUTOMATIONS §5). `None` for the ops that need no question.
pub fn auto_write_request(op: &AutoOp) -> Option<(&'static str, String, Option<Value>, String)> {
    match op {
        AutoOp::Add { name, rrule, prompt, dir } => {
            let cwds: Vec<&str> = dir.iter().map(String::as_str).collect();
            let text = format!("Create this scheduled automation?\n\nName: {name}\nSchedule: {rrule}\nProject: {}\nPrompt: {prompt}", dir.as_deref().unwrap_or("none"));
            Some(("POST", "/api/automations".to_string(), Some(json!({ "kind": "cron", "name": name, "prompt": prompt, "status": "ACTIVE", "rrule": rrule, "cwds": cwds })), text))
        }
        AutoOp::Edit { id, field, value } => {
            let body = if field == "cwds" { json!({ "cwds": [value] }) } else { json!({ field.as_str(): value }) };
            let label = if field == "rrule" { "schedule" } else if field == "cwds" { "project" } else { field.as_str() };
            Some(("PATCH", format!("/api/automations/{id}"), Some(body), format!("Change the {label} of {id} to:\n\n{value}")))
        }
        AutoOp::Delete(id) => Some(("DELETE", format!("/api/automations/{id}"), None, format!("Delete the scheduled automation {id}?"))),
        _ => None,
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
    let mut prompt = cut(raw_prompt, 400);
    if prompt.is_empty() {
        prompt = "(empty)".to_string();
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

/// One item from `/api/automations/reports` as Markdown for the chat, cut at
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

/// Files offered back after one answer, at most.
const MAX_OFFERS: usize = 3;

/// The largest file each messenger takes from the bridge: Telegram's 50 MB for a bot, and the
/// homeserver's usual 20 MB for Matrix.
pub fn file_limit(adapter: &str) -> u64 {
    match adapter {
        "telegram" => 50 * 1024 * 1024,
        _ => 20 * 1024 * 1024,
    }
}

/// The answer bound of a turn in `adapter`'s chat: the shared bound, or the adapter's own when that
/// is shorter (an adapter can only tighten it).
pub fn adapter_answer_ms(config: &HubConfig, adapter: &str, shared: Option<u64>) -> Option<u64> {
    match config.adapter_answer.get(adapter).map(|bound| bound.as_millis() as u64) {
        Some(own) => Some(shared.map_or(own, |shared| shared.min(own))),
        None => shared,
    }
}

/// "12 KB", "3.4 MB".
pub fn size(bytes: u64) -> String {
    if bytes < 1024 * 1024 {
        format!("{} KB", bytes.div_ceil(1024).max(1))
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// A final answer shorter than this is taken as a pointer to an earlier, longer message.
const SUBSTANTIVE: usize = 200;
/// An earlier message at least this long is taken as the answer such a last word points at.
const EARLIER_ANSWER: usize = 400;

/// What a pending approval answers with.
#[derive(Clone, Debug)]
enum Reply {
    /// Approve: the method's approve payload.
    Approve,
    /// Decline: the method's decline payload.
    Decline,
    /// `requestUserInput`: this answer to its one question.
    Answer(String),
}

struct Pending {
    group_folder: Option<String>,
    chat: String,
    thread: String,
    request: Value,
    method: String,
    params: Value,
    replies: Vec<Reply>,
    /// A question with no options takes the next message as its answer.
    free_text: bool,
    deadline: Instant,
    /// When it was asked, in order.
    seq: u64,
    /// The bridge's own question, answered here rather than by the agent: a file to send back.
    local: Option<Local>,
}

/// What the bridge itself asks the user to confirm.
#[derive(Clone, Debug)]
enum Local {
    /// A file the agent made, to send into the chat (MOONSHOT §3.7).
    SendFile { thread: String, name: String },
    /// A Night Shift task to queue in the repository the user picks (MOONSHOT §3.5).
    NightAdd { task: String },
    /// An automation create, edit or delete the owner must answer YES to before it is sent
    /// (AUTOMATIONS §3.3, §5).
    AutoWrite { method: &'static str, path: String, body: Option<Value>, done: String },
    /// A Telegram Mini App first-launch device pairing request (CHAT_REPOS §12.1 G2).
    LaunchPair { id: String },
    /// `/push` or `/merge` (CHAT_REPOS §4.7): `confirm` is `ragon web`'s single-use nonce, bound
    /// to this bridge's session, the thread, the intent and the commit and target it was issued
    /// for; it is sent only when the user presses the button.
    RepoConfirm { action: RefusedAction, thread: String, confirm: String, repo: RepoName, notified: bool },
    /// `/auto pause|resume|run <id>` from a group (GR-8): done only after a member confirms.
    AutoOp { op: AutoOp },
}

pub struct Hub {
    group_inbox: Option<mpsc::Receiver<Inbound>>,
    config: HubConfig,
    agent: AgentHandle,
    /// The link that `ragon web` holds to the answers-only profile (`policy.json` `answersOnly`):
    /// a stranger's tag in a group runs on it and nowhere else. `None` means no answers-only turn
    /// runs at all (fail closed, GR-9).
    answers: Option<AgentHandle>,
    /// The threads of running answers-only turns: each runs on `answers`, alone in its own thread.
    answers_threads: HashSet<String>,
    /// Who was already told, for an approval, that they may not answer it (one line each).
    refusal_told: HashSet<(String, String)>,
    /// One link to `ragon web` per bound user (their binding key), started on first use.
    agents: std::sync::Mutex<HashMap<String, AgentHandle>>,
    /// Starts a link that signs in with a binding key; `None` keeps every chat on `agent`.
    factory: Option<Box<dyn Fn(&str) -> AgentHandle + Send + Sync>>,
    /// The user name of the account that owns this home, read when asked (with accounts on, the
    /// hub's own link acts only for chats bound to it); `None` inside means unknown, which is no one.
    owner: Option<Box<dyn Fn() -> Option<String> + Send + Sync>>,
    /// Binding keys `ragon web` refused with 403, and when: their chats are told once a day.
    refused: HashMap<String, Instant>,
    threads: Threads,
    adapters: HashMap<String, mpsc::UnboundedSender<Outbound>>,
    /// The 30-day message log of the logged bridges (KW-6), when switched on.
    message_log: Option<std::sync::Arc<crate::msglog::Log>>,
    /// When the log was last purged (seconds); 0 until the first tick.
    turns: HashMap<String, Turn>,
    /// Messages that arrived while a turn ran and could not steer it, as turn inputs.
    queued: HashMap<String, Vec<Value>>,
    /// A group thread's messages that arrived during a turn, as (chat, sender, input): they never
    /// steer the running turn nor merge with each other, and each takes its sender's role when it
    /// starts, not when it arrived (GR-10).
    group_queue: HashMap<String, std::collections::VecDeque<(String, String, Value)>>,
    /// Answers-only turn counts per user and group (GR-11), on this primary only.
    limiter: crate::grouplog::Limiter,
    /// Seconds since the epoch; a test replaces it (GR-14's 30 days).
    clock: Box<dyn Fn() -> u64 + Send>,
    retention: crate::grouplog::Retention,
    /// The names the user's own attachments were saved under, per thread: never offered back.
    uploaded: HashMap<String, HashSet<String>>,
    /// Pending approvals by their nonce.
    approvals: HashMap<String, Pending>,
    /// The order approvals were asked in, for a typed "yes" (the newest open one).
    next_approval: u64,
    /// Nonces of approvals that were answered or closed, so a late press is told so; a nonce the
    /// hub never issued is ignored.
    closed: std::collections::VecDeque<String>,
    /// Pending Mini App launch-pair request ids already prompted to Telegram.
    seen_pairs: HashSet<String>,
    /// 2-second cache of `/api/repos/current` per chat key, refreshed on Switched / RepoOff notices.
    current_repo_cache: HashMap<String, (Instant, Option<RepoName>)>,
    /// Threads this connection is subscribed to (started or resumed since it was made).
    subscribed: HashSet<String>,
    airgap: Box<dyn Fn() -> bool + Send>,
    airgapped: bool,
    airgap_read: Instant,
}

fn text_input(text: &str) -> Value {
    json!([{ "type": "text", "text": text, "text_elements": [] }])
}

/// Several queued inputs as one turn's: their texts joined by blank lines, then every image.
fn merged(inputs: Vec<Value>) -> Value {
    let mut texts = Vec::new();
    let mut rest = Vec::new();
    for item in inputs.into_iter().flat_map(|input| input.as_array().cloned().unwrap_or_default()) {
        match item.get("type").and_then(Value::as_str) {
            Some("text") => texts.push(item.get("text").and_then(Value::as_str).unwrap_or_default().to_string()),
            _ => rest.push(item),
        }
    }
    let mut input = Vec::new();
    let text = texts.into_iter().filter(|t| !t.trim().is_empty()).collect::<Vec<_>>().join("\n\n");
    if !text.is_empty() {
        input.push(json!({ "type": "text", "text": text, "text_elements": [] }));
    }
    input.extend(rest);
    Value::Array(input)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// "45s", "2m10s", "16h00m".
fn duration(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m{:02}s", s / 60, s % 60)
    } else {
        format!("{}h{:02}m", s / 3600, (s % 3600) / 60)
    }
}

/// An automation write the model's `automation_update` call is waiting on.
fn is_tool_question(pending: &Pending) -> bool {
    matches!(pending.local, Some(Local::AutoWrite { .. })) && !pending.request.is_null()
}

fn cut(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}

fn thread_name(text: &str) -> String {
    let line = text.lines().find(|line| !line.trim().is_empty()).unwrap_or_default().trim();
    cut(line, 60)
}

impl Hub {
    /// `airgap` answers whether the user-level air gap is `on` (RAGON_CHAT §3).
    pub fn new(config: HubConfig, agent: AgentHandle, airgap: Box<dyn Fn() -> bool + Send>) -> Hub {
        let threads = Threads::load(&config.dir);
        let airgapped = airgap();
        Hub {
            config,
            agent,
            answers: None,
            answers_threads: HashSet::new(),
            agents: std::sync::Mutex::new(HashMap::new()),
            factory: None,
            owner: None,
            refused: HashMap::new(),
            threads,
            adapters: HashMap::new(),
            message_log: None,
            turns: HashMap::new(),
            queued: HashMap::new(),
            group_inbox: None,
            group_queue: HashMap::new(),
            limiter: crate::grouplog::Limiter::default(),
            clock: Box::new(crate::store::now_secs),
            retention: crate::grouplog::Retention::default(),
            approvals: HashMap::new(),
            refusal_told: HashSet::new(),
            next_approval: 0,
            uploaded: HashMap::new(),
            closed: std::collections::VecDeque::new(),
            seen_pairs: HashSet::new(),
            current_repo_cache: HashMap::new(),
            subscribed: HashSet::new(),
            airgap,
            airgapped,
            airgap_read: Instant::now(),
        }
    }

    /// The answers-only link (GR-9): without it a stranger's tag starts nothing.
    pub fn with_answers_link(mut self, answers: AgentHandle) -> Hub {
        self.answers = Some(answers);
        self
    }

    /// Makes every chat with a binding reach the model as its user: `factory` opens a link that
    /// signs in with the binding key (specs/DREAMFERENCE_AUTH.md §14.1).
    pub fn with_user_links(mut self, factory: Box<dyn Fn(&str) -> AgentHandle + Send + Sync>) -> Hub {
        self.factory = Some(factory);
        self
    }

    /// How the hub learns which account owns this home (the signed-in user name); asked at every
    /// use, so a new sign-in counts at once. Without it no chat is the owner's.
    /// Replaces the clock the group limits and the 30-day log read (seconds since the epoch).
    pub fn with_clock(mut self, clock: Box<dyn Fn() -> u64 + Send>) -> Hub {
        self.clock = clock;
        self
    }

    pub fn with_owner_account(mut self, owner: Box<dyn Fn() -> Option<String> + Send + Sync>) -> Hub {
        self.owner = Some(owner);
        self
    }

    /// Whether the hub's own link (the owner's, with the bridge cookie) may act for `chat`: always on
    /// a node without accounts; with accounts only for a chat bound to the account that owns this home.
    /// An unknown owner is no owner: `ragon web` refuses every other account's key (403).
    fn owner_bound(&self, chat: &str) -> bool {
        if self.factory.is_none() {
            return true;
        }
        let Some(owner) = self.owner.as_ref().and_then(|owner| owner()) else { return false };
        crate::bindings::Bindings::load(&self.config.dir).for_chat(base_of(chat)).is_some_and(|binding| binding.username == owner)
    }

    /// The link a chat's messages go through: its user's, when the chat is bound, else (without
    /// accounts) the node's. With accounts an unbound chat gets a link that is already closed: its
    /// requests fail, and it never rides on the owner's.
    fn agent_for(&self, chat: &str) -> AgentHandle {
        let Some(factory) = &self.factory else { return self.agent.clone() };
        let bindings = crate::bindings::Bindings::load(&self.config.dir);
        let Some(binding) = bindings.for_chat(base_of(chat)) else {
            // An allowed group has no binding: it rides on the node's own link, as the owner's.
            if Groups::load(&self.config.dir).is_allowed(chat) {
                return self.agent.clone();
            }
            return AgentHandle::channel().0;
        };
        let mut agents = self.agents.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        agents.entry(binding.key.clone()).or_insert_with(|| factory(&binding.key)).clone()
    }

    /// The link of the chat that owns `thread`.
    fn agent_for_thread(&self, thread: &str) -> AgentHandle {
        let chat = self.threads.chats.iter().find(|(_, c)| c.current.as_deref() == Some(thread) || c.recent.iter().any(|t| t.id == thread)).map(|(key, _)| key.clone());
        match chat {
            Some(chat) => self.agent_for(&chat),
            None if self.factory.is_some() => AgentHandle::channel().0,
            None => self.agent.clone(),
        }
    }

    /// Whether `ragon web` refused this chat's binding key lately (it serves another account).
    fn chat_refused(&self, chat: &str) -> bool {
        let Some(binding) = crate::bindings::Bindings::load(&self.config.dir).for_chat(base_of(chat)).cloned() else { return false };
        self.refused.get(&binding.key).is_some_and(|at| at.elapsed() < crate::agent::FORBIDDEN_RETRY)
    }

    /// The reply of a chat whose account does not run on this machine: once a day per chat.
    fn other_account(&self, chat: &str) {
        let key = format!("other-account:{}", base_of(chat));
        if crate::bindings::hint_due(&self.config.dir, &key, crate::store::now_secs()) {
            self.notice(chat, OTHER_ACCOUNT);
        }
    }

    /// Routes chats whose key starts with `<prefix>:` to `sender`.
    pub fn add_adapter(&mut self, prefix: &str, sender: mpsc::UnboundedSender<Outbound>) {
        self.adapters.insert(prefix.to_string(), sender);
    }

    /// Switches the 30-day message log (KW-6) on for the logged bridges (`msglog::LOGGED`).
    pub fn enable_message_log(&mut self) {
        self.message_log = Some(std::sync::Arc::new(crate::msglog::Log::open(&self.config.dir)));
    }

    fn log_message(&self, direction: crate::msglog::Direction, chat: &str, text: &str) {
        let Some(log) = &self.message_log else { return };
        if !crate::msglog::is_logged(chat) {
            return;
        }
        let sender = match direction {
            crate::msglog::Direction::In => chat.split_once(':').map_or(chat, |(_, rest)| rest.rsplit('/').next().unwrap_or(rest)),
            crate::msglog::Direction::Out => "ragon",
        };
        let before = log.failures();
        log.record(crate::store::now_secs(), direction, chat, sender, text);
        // One line per failure, without the content.
        if log.failures() > before {
            eprintln!("ragon chat: the message log could not be written ({} failures so far)", log.failures());
        }
    }

    fn log_inbound(&self, message: &Inbound) {
        match message {
            Inbound::Text { chat, text } => self.log_message(crate::msglog::Direction::In, chat, text),
            Inbound::Media { chat, text, attachments, dropped } => {
                let names: Vec<String> = attachments.iter().map(|m| format!("{} ({} bytes)", m.name, m.bytes.len())).collect();
                let line = format!("{text}\n[attachments: {}; dropped: {}]", names.join(", "), dropped.join(", "));
                self.log_message(crate::msglog::Direction::In, chat, &line);
            }
            Inbound::Stop { chat } => self.log_message(crate::msglog::Direction::In, chat, "[stop]"),
            Inbound::WecomText { chat, text, .. } => self.log_message(crate::msglog::Direction::In, chat, text),
            Inbound::WecomAnswer { chat, choice, .. } => self.log_message(crate::msglog::Direction::In, chat, &format!("[approval answer: option {}]", choice + 1)),
            Inbound::Answer { chat, choice, .. } => self.log_message(crate::msglog::Direction::In, chat, &format!("[approval answer: option {}]", choice + 1)),
            // A group's words belong to the group's members, not to the owner's message log: never stored there.
            Inbound::Group { .. } | Inbound::GroupStop { .. } | Inbound::GroupAnswer { .. } => {}
        }
    }

    fn log_outbound(&self, out: &Outbound) {
        let text = match out {
            Outbound::Message { markdown, .. } => markdown.clone(),
            Outbound::Notice { text, .. } => text.clone(),
            Outbound::Approval { text, options, .. } => format!("{text}\n[options: {}]", options.join(" | ")),
            Outbound::File { name, bytes, .. } => format!("[file: {name} ({} bytes)]", bytes.len()),
            _ => return,
        };
        self.log_message(crate::msglog::Direction::Out, out.chat(), &text);
    }

    fn send(&self, out: Outbound) {
        self.log_outbound(&out);
        if let Some(adapter) = self.adapters.get(adapter_of(out.chat())) {
            let _ = adapter.send(out);
        }
    }

    /// An approval is over: the adapter shows the outcome, and its nonce is remembered as closed.
    fn close(&mut self, chat: String, id: String, outcome: &str) {
        self.closed.push_back(id.clone());
        while self.closed.len() > 200 {
            self.closed.pop_front();
        }
        self.send(Outbound::ApprovalClosed { chat, id, outcome: outcome.to_string() });
    }

    fn notice(&self, chat: &str, text: impl Into<String>) {
        self.send(Outbound::Notice { chat: chat.to_string(), text: text.into() });
    }

    /// Opens the bounded queue that carries Telegram group updates to the hub.
    pub fn telegram_group_sender(&mut self) -> mpsc::Sender<Inbound> {
        let (sender, receiver) = mpsc::channel(128);
        self.group_inbox = Some(receiver);
        sender
    }

    /// Runs until both channels close.
    pub async fn run(self, inbound: mpsc::UnboundedReceiver<Inbound>, events: mpsc::UnboundedReceiver<Value>) {
        let (_, bounded) = mpsc::channel(1);
        self.run_with_inputs(inbound, events, bounded, None).await;
    }

    /// Reads bounded adapter input directly, without copying it into the legacy queue.
    pub async fn run_with_input(self, inbound: mpsc::UnboundedReceiver<Inbound>, events: mpsc::UnboundedReceiver<Value>, bounded: mpsc::Receiver<Inbound>) {
        self.run_with_inputs(inbound, events, bounded, None).await;
    }

    /// The legacy queue, the bounded adapter queue (WeCom) and KakaoTalk's bounded queue; ends when
    /// all three are closed or the event stream ends.
    pub(crate) async fn run_with_inputs(mut self, mut inbound: mpsc::UnboundedReceiver<Inbound>, mut events: mpsc::UnboundedReceiver<Value>, mut bounded: mpsc::Receiver<Inbound>, mut kakao: Option<mpsc::Receiver<Inbound>>) {
        let mut group_inbox = self.group_inbox.take();
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut reports = tokio::time::interval_at(tokio::time::Instant::now() + self.config.report_interval, self.config.report_interval);
        reports.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut pairs = tokio::time::interval_at(tokio::time::Instant::now() + self.config.pair_interval, self.config.pair_interval);
        pairs.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut repo_notices = tokio::time::interval_at(
            tokio::time::Instant::now() + self.config.repo_notice_interval,
            self.config.repo_notice_interval,
        );
        repo_notices.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut legacy_open = true;
        let mut bounded_open = true;
        while legacy_open || bounded_open || kakao.is_some() {
            tokio::select! {
                group = async {
                    match group_inbox.as_mut() {
                        Some(receiver) => receiver.recv().await,
                        None => std::future::pending().await,
                    }
                } => match group {
                    Some(message) => self.on_inbound(message).await,
                    None => group_inbox = None,
                },
                message = bounded.recv(), if bounded_open => match message {
                    Some(message) => self.on_inbound(message).await,
                    None => bounded_open = false,
                },
                message = inbound.recv(), if legacy_open => match message {
                    Some(message) => self.on_inbound(message).await,
                    None => legacy_open = false,
                },
                message = async { kakao.as_mut()?.recv().await }, if kakao.is_some() => match message {
                    Some(message) => self.on_inbound(message).await,
                    None => kakao = None,
                },
                event = events.recv() => match event {
                    Some(event) => self.on_event(event).await,
                    None => break,
                },
                _ = tick.tick() => self.on_tick(),
                _ = pairs.tick() => self.push_pending_pairs().await,
                _ = repo_notices.tick() => self.push_repo_notices().await,
                _ = reports.tick() => {
                    self.push_reports().await;
                    self.push_automation_reports().await;
                    self.push_sync_notices().await;
                }
            }
        }
    }

    fn thread_running(&self, thread: &str) -> bool {
        self.turns.contains_key(thread)
    }

    fn current(&self, chat: &str) -> Option<String> {
        self.threads.chats.get(chat).and_then(|c| c.current.clone())
    }

    /// Saves `threads.json`, keeping any `last_topic` the Telegram adapter wrote and making
    /// `touched_chat` the last topic when it is a Telegram topic (`Threads::save_keeping_topics`).
    fn save_threads(&mut self, touched_chat: Option<&str>) {
        let _ = self.threads.save_keeping_topics(&self.config.dir, touched_chat);
    }

    async fn on_text(&mut self, chat: String, text: String) {
        if off_node(adapter_of(&chat)) && self.airgapped {
            self.notice(&chat, &airgap_pause(adapter_of(&chat)));
            return;
        }
        let trimmed = text.trim();
        if off_node(adapter_of(&chat))
            && !trimmed.is_empty()
            && !trimmed.starts_with('/')
            && let Some(repo) = self.active_repo_for_chat(&chat).await
        {
            self.send(Outbound::RepoTypedRefusal { chat, repo });
            return;
        }
        if self.answer_by_text(&chat, &text) {
            return;
        }
        if trimmed.starts_with('/') {
            self.command(&chat, trimmed).await;
        } else if !trimmed.is_empty() {
            self.message(&chat, trimmed).await;
        }
    }

    pub async fn on_inbound(&mut self, message: Inbound) {
        // CHAT §3: read every minute and at every message. `airgap_read` stays the tick's clock.
        self.airgapped = (self.airgap)();
        // A group is only spoken to through `Inbound::Group`: any other message naming an allowed
        // group's key would get a turn with no sender role, so it is dropped here.
        let named = match &message {
            Inbound::Text { chat, .. } | Inbound::WecomText { chat, .. } | Inbound::WecomAnswer { chat, .. } | Inbound::Media { chat, .. } | Inbound::Stop { chat } | Inbound::Answer { chat, .. } => Some(chat),
            Inbound::Group { .. } | Inbound::GroupStop { .. } | Inbound::GroupAnswer { .. } => None,
        };
        if let Some(chat) = named
            && Groups::load(&self.config.dir).is_allowed(chat)
        {
            return;
        }
        self.log_inbound(&message);
        match message {
            Inbound::Text { chat, text } => self.on_text(chat, text).await,
            Inbound::WecomText { chat, request, text } => {
                self.send(Outbound::WecomCallback { chat: chat.clone(), request });
                self.on_text(chat, text).await;
            }
            Inbound::WecomAnswer { chat, request, approval, choice } => {
                self.send(Outbound::WecomCallback { chat: chat.clone(), request });
                self.answer(&chat, &approval, choice);
            }
            Inbound::Media { chat, text, attachments, dropped } => {
                if off_node(adapter_of(&chat)) && self.airgapped {
                    self.notice(&chat, &airgap_pause(adapter_of(&chat)));
                    return;
                }
                if off_node(adapter_of(&chat))
                    && let Some(repo) = self.active_repo_for_chat(&chat).await
                {
                    self.send(Outbound::RepoTypedRefusal { chat, repo });
                    return;
                }
                if let Some(line) = attachments::dropped_notice(&dropped) {
                    self.notice(&chat, line);
                }
                if !attachments.is_empty() {
                    self.media(&chat, &text, attachments).await;
                } else if !text.trim().is_empty() {
                    self.message(&chat, text.trim()).await;
                }
            }
            Inbound::Stop { chat } => self.stop(&chat).await,
            Inbound::Answer { chat, approval, choice } => self.answer(&chat, &approval, choice),
            Inbound::GroupStop { chat, sender } => {
                if Groups::load(&self.config.dir).is_allowed(&chat) && self.group_role(&chat, &sender) == Role::Member {
                    self.stop(&chat).await;
                }
            }
            Inbound::Group { chat, sender, tagged, text } => self.group_message(&chat, &sender, tagged, &text).await,
            Inbound::GroupAnswer { chat, sender, approval, choice } => self.group_answer(&chat, &sender, &approval, choice),
        }
    }

    /// A group message (GR-1, GR-3, GR-4, GR-10). A group not allowed is told one line, once, and
    /// then ignored unstored; an untagged message is dropped; a tagged one becomes a turn in the
    /// group's one thread, with the role of its own sender read when the turn starts.
    async fn group_message(&mut self, chat: &str, sender: &str, tagged: bool, text: &str) {
        let groups = Groups::load(&self.config.dir);
        let Some(group) = groups.group(chat).cloned() else {
            if Groups::tell_unknown(&self.config.dir, chat) {
                self.notice(chat, crate::groups::UNKNOWN_GROUP);
            }
            return;
        };
        let text = text.trim();
        if !tagged || text.is_empty() {
            return;
        }
        // Size (GR-12): the messenger's limit and 8,000 characters reach the model.
        let text = crate::grouplog::cut_for_model(adapter_of(chat), text);
        let text = text.as_str();
        let now = (self.clock)();
        self.retention.tick(&self.config.dir, now);
        // A reply to an open approval is the group's own business, whoever sends it (GR-7).
        if self.group_text_answer(chat, sender, text) {
            return;
        }
        // A task needs a member and the group's folder (GR-6): without one, everyone gets answers only.
        let role = self.task_role(chat, sender);
        // Only tagged messages are logged (GR-14), with the sender's id and role. An answers-only
        // sender's tagged messages count against the rate limits (GR-11); a burst over them gets
        // one line an hour, and a message over the limit is not stored or answered.
        if role != Role::Member {
            if let crate::grouplog::Admit::No { tell } = self.limiter.admit(chat, sender, now) {
                crate::grouplog::refusal(&self.config.dir, now, chat, sender, "rate-limit");
                if tell {
                    self.notice(chat, crate::grouplog::RATE_LIMITED);
                }
                return;
            }
        }
        crate::grouplog::record(&self.config.dir, now, chat, sender, role.as_str(), crate::grouplog::Way::In, text);
        // The air gap holds in a group as in a chat (CHAT §3).
        if role != Role::Member && !self.answers_ready() {
            // Fail closed (GR-9): without the answers-only link a stranger gets no turn, no thread and no queue place.
            return;
        }
        if off_node(adapter_of(chat)) && self.airgapped {
            self.notice(chat, airgap_pause(adapter_of(chat)));
            return;
        }
        if role != Role::Member {
            self.answers_turn(chat, text).await;
            return;
        }
        if text.starts_with('/') {
            self.group_command(chat, text, group.folder.as_deref().unwrap_or_default()).await;
            return;
        }
        if !self.current_open_here(chat).await {
            return;
        }
        let thread = match self.ensure_group_thread(chat, &group.name, group.folder.as_deref().unwrap_or_default()).await {
            Ok(thread) => thread,
            Err(err) => {
                self.notice(chat, format!("Ragon is not reachable right now: {err}"));
                return;
            }
        };
        let input = text_input(text);
        if self.turns.contains_key(&thread) {
            let waiting = self.group_queue.entry(thread).or_default();
            if waiting.len() >= GROUP_QUEUE_PER_THREAD || waiting.iter().filter(|(_, from, _)| from == sender).count() >= GROUP_QUEUE_PER_SENDER {
                self.notice(chat, "Too many messages are waiting here: ask again when the current answer is done.");
                return;
            }
            waiting.push_back((chat.to_string(), sender.to_string(), input));
            self.notice(chat, "Noted: this goes in as soon as the current answer is done.");
            return;
        }
        self.start_group_turn(chat, &thread, role, sender, input).await;
    }

    fn answers_ready(&self) -> bool {
        self.answers.is_some()
    }

    /// A stranger's tag (GR-9): a thread of its own on the answers-only link, so it shares nothing
    /// with the group's thread, the owner's threads or another stranger's tag (GR-10), and a
    /// request of its own is never run with a member's tools. Capped, so a flood is told to wait.
    async fn answers_turn(&mut self, chat: &str, text: &str) {
        let Some(link) = self.answers.clone() else { return };
        if self.answers_threads.len() >= ANSWERS_RUNNING_MAX {
            self.notice(chat, "Too many questions are being answered right now: ask again in a minute.");
            return;
        }
        let started = match link.request("thread/start", json!({ "prompt": "ask" })).await {
            Ok(started) => started,
            Err(err) => {
                self.notice(chat, format!("Ragon is not reachable right now: {err}"));
                return;
            }
        };
        let Some(thread) = started.pointer("/thread/id").and_then(Value::as_str).map(str::to_string) else { return };
        self.subscribed.insert(thread.clone());
        self.answers_threads.insert(thread.clone());
        self.start_turn(chat, &thread, text_input(text)).await;
        if !self.turns.contains_key(&thread) {
            self.answers_threads.remove(&thread);
        }
    }

    /// The link a turn on `thread` for `chat` runs on: the answers-only one for a stranger's.
    fn link_for_turn(&self, chat: &str, thread: &str) -> AgentHandle {
        match &self.answers {
            Some(answers) if self.answers_threads.contains(thread) => answers.clone(),
            _ => self.agent_for(chat),
        }
    }

    /// Whether `sender` is the owner: the identity a pairing bound on this messenger, and, with
    /// accounts on, bound to the account that owns this home.
    fn is_owner(&self, chat: &str, sender: &str) -> bool {
        let Some(binding) = crate::bindings::Bindings::load(&self.config.dir).get(adapter_of(chat), sender).cloned() else { return false };
        self.factory.is_none() || self.owner.as_ref().and_then(|owner| owner()).is_some_and(|owner| binding.username == owner)
    }

    /// The role of `sender` in `chat` for a task now: a member's, in a group with a folder (GR-6).
    fn task_role(&self, chat: &str, sender: &str) -> Role {
        Groups::load(&self.config.dir).task_role(chat, sender, self.is_owner(chat, sender))
    }

    /// The role of `sender` in `chat` now (GR-2, GR-10).
    fn group_role(&self, chat: &str, sender: &str) -> Role {
        Groups::load(&self.config.dir).role(chat, sender, self.is_owner(chat, sender))
    }

    async fn start_group_turn(&mut self, chat: &str, thread: &str, role: Role, sender: &str, input: Value) {
        self.start_turn(chat, thread, input).await;
        if let Some(turn) = self.turns.get_mut(thread) {
            turn.role = Some(role);
            turn.sender = Some(sender.to_string());
        }
    }


    /// The group's one thread, on the node's own link (a group has no binding), named for the group.
    async fn ensure_group_thread(&mut self, chat: &str, name: &str, folder: &str) -> Result<String, String> {
        // A thread runs where it began: a group whose folder changed (or whose thread's folder is
        // unknown) starts a new one rather than keep the old folder's reach (GR-6).
        if let Some(thread) = self.current(chat).filter(|id| crate::groups::bound_thread(&self.config.dir, chat, folder, id)) {
            if !self.subscribed.contains(&thread) {
                self.agent.request("thread/resume", json!({ "threadId": thread })).await?;
                self.subscribed.insert(thread.clone());
            }
            return Ok(thread);
        }
        // A Work thread in the group's folder, placed by the primary like any task (GR-6); no
        // fallback to a prompt without the folder.
        let started = self.agent.request("thread/start", json!({ "prompt": "chat-work", "cwd": folder })).await?;
        let thread = started.pointer("/thread/id").and_then(Value::as_str).ok_or("thread/start named no thread")?.to_string();
        self.subscribed.insert(thread.clone());
        crate::groups::bind_thread(&self.config.dir, chat, folder, &thread).map_err(|e| e.to_string())?;
        let name = thread_name(name);
        let _ = self.agent.request("thread/name/set", json!({ "threadId": thread, "name": name })).await;
        self.threads.started(chat, ThreadRef { id: thread.clone(), name }, self.config.max_threads);
        self.save_threads(Some(chat));
        Ok(thread)
    }

    /// The role the thread's running turn has (None in a one-to-one chat or when none runs).
    pub fn turn_role(&self, thread: &str) -> Option<Role> {
        self.turns.get(thread).and_then(|turn| turn.role)
    }

    async fn command(&mut self, chat: &str, text: &str) {
        let mut words = text.split_whitespace();
        let name = words.next().unwrap_or_default().split('@').next().unwrap_or_default().to_ascii_lowercase();
        match name.as_str() {
            "/new" => {
                self.threads.chats.entry(chat.to_string()).or_default().current = None;
                self.save_threads(Some(chat));
                self.notice(chat, "The next message starts a new thread.");
            }
            "/stop" => self.stop(chat).await,
            "/threads" | "/use" if topic_of(chat).is_some() => {
                // Each topic is one thread: the list is the topics, and switching is tapping one.
                let base = base_of(chat);
                let mut names: Vec<String> = self
                    .threads
                    .chats
                    .iter()
                    .filter(|(key, _)| base_of(key) == base && topic_of(key).is_some())
                    .filter_map(|(key, c)| {
                        let id = c.current.as_ref()?;
                        let name = c.recent.iter().find(|t| &t.id == id).map(|t| t.name.clone()).unwrap_or_default();
                        let marker = if key == chat { " (this topic)" } else { "" };
                        Some(format!("• {}{marker}", if name.is_empty() { "(unnamed)" } else { name.as_str() }))
                    })
                    .collect();
                names.sort();
                let list = if names.is_empty() { String::new() } else { format!("{}\n", names.join("\n")) };
                self.notice(chat, format!("{list}Each topic is one thread: open a topic to continue it, /new for another."));
            }
            "/threads" => {
                let recent = self.threads.chats.get(chat).map(|c| c.recent.clone()).unwrap_or_default();
                if recent.is_empty() {
                    self.notice(chat, "No threads yet: send a message to start one.");
                    return;
                }
                let current = self.current(chat);
                let lines: Vec<String> = recent
                    .iter()
                    .enumerate()
                    .map(|(n, t)| {
                        let marker = if current.as_deref() == Some(t.id.as_str()) { " (current)" } else { "" };
                        format!("{}. {}{marker}", n + 1, if t.name.is_empty() { "(unnamed)" } else { t.name.as_str() })
                    })
                    .collect();
                self.notice(chat, format!("{}\nContinue one with /use <n>.", lines.join("\n")));
            }
            "/use" => {
                let recent = self.threads.chats.get(chat).map(|c| c.recent.clone()).unwrap_or_default();
                let chosen = words.next().and_then(|n| n.parse::<usize>().ok()).and_then(|n| n.checked_sub(1)).and_then(|n| recent.get(n).cloned());
                // SIGNAL §11: an off-node messenger does not switch to a thread at `/airgapped on`,
                // nor to one whose level `ragon web` did not give.
                let sealed = match &chosen {
                    Some(thread) if off_node(adapter_of(chat)) => self.thread_sealed(&thread.id).await,
                    _ => Some(false),
                };
                match chosen {
                    Some(thread) if sealed != Some(false) => {
                        let why = match sealed {
                            Some(_) => format!(
                                "\"{}\" is air-gapped (/airgapped on in Ragon), so it isn't used from {}.",
                                thread.name,
                                messenger_name(adapter_of(chat))
                            ),
                            None => "Ragon's web server did not say whether that thread is air-gapped. Try again in a moment.".to_string(),
                        };
                        self.notice(chat, format!("Not switched: {why}"));
                    }
                    Some(thread) => {
                        let entry = self.threads.chats.entry(chat.to_string()).or_default();
                        entry.current = Some(thread.id.clone());
                        entry.last_ms = Some(now_ms());
                        self.save_threads(Some(chat));
                        self.notice(chat, format!("Continuing \"{}\".", thread.name));
                    }
                    None => self.notice(chat, "No such thread: /threads lists them."),
                }
            }
            "/status" => {
                let current = self.current(chat);
                let name = current
                    .as_ref()
                    .and_then(|id| self.threads.chats.get(chat)?.recent.iter().find(|t| &t.id == id).map(|t| t.name.clone()))
                    .unwrap_or_else(|| "none (the next message starts one)".to_string());
                let running = current.as_deref().is_some_and(|id| self.thread_running(id));
                self.notice(
                    chat,
                    format!(
                        "Thread: {name}\nAnswering: {}\nAir gap: {}",
                        if running { "yes" } else { "no" },
                        if self.airgapped { "on" } else { "off" }
                    ),
                );
            }
            "/push" => self.repo_confirm(chat, RefusedAction::Push).await,
            "/merge" => self.repo_confirm(chat, RefusedAction::Merge).await,
            "/night" => {
                // After the command word, which may carry the bot's name in a group (`/night@Bot`).
                let rest = text.trim().split_once(char::is_whitespace).map_or("", |(_, rest)| rest).trim().to_string();
                self.night(chat, &rest).await;
            }
            "/auto" => {
                // After the command word, which may carry the bot's name in a group (`/auto@Bot`).
                let rest = text.trim().split_once(char::is_whitespace).map_or("", |(_, rest)| rest).trim().to_string();
                self.auto_command(chat, &rest).await;
            }
            "/help" | "/start" => {
                // KW-5: where the vendor delivers no group chats, /help says so.
                if matches!(adapter_of(chat), "kakao" | "wechat") {
                    let line = crate::lines::render(&crate::lines::Line::GroupsUnsupported, crate::lines::pick(&text, None));
                    self.notice(chat, format!("{HELP}\n\n{line}"));
                } else {
                    self.notice(chat, HELP);
                }
            }
            "/pair" => self.notice(chat, "This chat is already paired."),
            "/whoami" | "/sessions" if self.factory.is_none() => self.notice(chat, crate::bindings::NO_ACCOUNTS.to_string()),
            "/whoami" => {
                let line = match crate::bindings::Bindings::load(&self.config.dir).for_chat(base_of(chat)) {
                    Some(b) => crate::bindings::whoami(&b.username, &crate::bindings::node_name(&self.config.dir)),
                    None => crate::bindings::instruction(adapter_of(chat)),
                };
                self.notice(chat, line);
            }
            "/sessions" => {
                let rest: Vec<&str> = words.collect();
                let line = self.sessions(chat, &rest).await;
                self.notice(chat, line);
            }
            other if crate::bindings::REFUSED_COMMANDS.contains(&other) => self.notice(chat, crate::bindings::REFUSAL),
            _ => self.notice(chat, format!("Unknown command {name}. /help lists them.")),
        }
    }

    /// A revoked session: its binding leaves `bindings.json` and its link is dropped, so the open
    /// socket closes and the chat is unbound from now on.
    fn forget_binding(&mut self, kind: &str, identity: &str) {
        let mut bindings = crate::bindings::Bindings::load(&self.config.dir);
        let Some(binding) = bindings.get(kind, identity).cloned() else { return };
        bindings.remove(kind, identity);
        if bindings.save(&self.config.dir).is_err() {
            eprintln!("ragon chat: could not remove the revoked binding from bindings.json");
        }
        self.agents.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&binding.key);
        self.refused.remove(&binding.key);
    }

    /// `/sessions`: the chats bound to this chat's user; `/sessions revoke <n>` unbinds one.
    async fn sessions(&mut self, chat: &str, args: &[&str]) -> String {
        let dir = self.config.dir.clone();
        let Some(binding) = crate::bindings::Bindings::load(&dir).for_chat(base_of(chat)).cloned() else {
            return crate::bindings::instruction(adapter_of(chat));
        };
        let home = dir.parent().and_then(std::path::Path::parent).map(std::path::Path::to_path_buf).unwrap_or_default();
        let Some(primary) = crate::bindings::Primary::load(&dir, &home) else { return "The accounts server is not known to this bridge.".to_string() };
        let Ok(listed) = primary.sessions(&binding.key).await else { return "The accounts server did not answer; try again.".to_string() };
        match args {
            ["revoke", n] => {
                let Some((id, kind, identity)) = n.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|n| listed.get(n)) else {
                    return "No such session: /sessions lists them.".to_string();
                };
                match primary.revoke(&binding.key, id).await {
                    Ok(()) => {
                        self.forget_binding(kind, identity);
                        format!("Revoked the {kind} session.")
                    }
                    Err(_) => "The accounts server refused that.".to_string(),
                }
            }
            [] => {
                let lines: Vec<String> = listed.iter().enumerate().map(|(n, (_, kind, identity))| format!("{}. {kind} {identity}", n + 1)).collect();
                format!("Chats paired to {}:\n{}\n/sessions revoke <n> unpairs one.", binding.username, lines.join("\n"))
            }
            _ => "Usage: /sessions, or /sessions revoke <n>.".to_string(),
        }
    }

    async fn stop(&mut self, chat: &str) {
        let Some(thread) = self.current(chat) else { return };
        self.drop_tool_questions(&thread, "The conversation was stopped; nothing was changed.");
        let Some(turn) = self.turns.get(&thread).and_then(|t| t.id.clone()) else {
            self.notice(chat, "Nothing is running.");
            return;
        };
        self.queued.remove(&thread);
        if let Err(err) = self.agent_for(chat).request("turn/interrupt", json!({ "threadId": thread, "turnId": turn })).await {
            self.notice(chat, format!("Could not stop it: {err}"));
        }
    }

    /// A message after a long silence goes to a new thread, said in one line (§16.2). Then the
    /// conversation has moved now.
    fn fresh_after_silence(&mut self, chat: &str) {
        let now = now_ms();
        // A topic is the user saying which thread a message belongs to: no gap rule (MOONSHOT D2).
        if topic_of(chat).is_some() {
            self.threads.chats.entry(chat.to_string()).or_default().last_ms = Some(now);
            self.save_threads(Some(chat));
            return;
        }
        let gap = self.config.settings.new_thread_after.map(|gap| gap.as_millis() as u64);
        let running = self.current(chat).is_some_and(|thread| self.thread_running(&thread) || self.queued.contains_key(&thread));
        let entry = self.threads.chats.entry(chat.to_string()).or_default();
        let silence = entry.last_ms.map(|last| now.saturating_sub(last));
        entry.last_ms = Some(now);
        let Some(gap) = gap else { return };
        if entry.current.is_none() || running || silence.is_some_and(|silence| silence < gap) {
            return;
        }
        entry.current = None;
        self.save_threads(None);
        let since = silence.map(|ms| format!(" (the last message was {} ago)", duration(ms))).unwrap_or_default();
        self.notice(chat, format!("New thread{since}; /use 2 to go back."));
    }

    async fn ensure_thread(&mut self, chat: &str, first: &str) -> Result<String, String> {
        if let Some(thread) = self.current(chat) {
            if !self.subscribed.contains(&thread) {
                self.agent_for(chat).request("thread/resume", json!({ "threadId": thread })).await?;
                self.subscribed.insert(thread.clone());
            }
            return Ok(thread);
        }
        // `chat`: Ask with the phone block (RAGON_CHAT §16.3); `ask` from a `ragon web` without it.
        let started = match self.agent_for(chat).request("thread/start", json!({ "prompt": "chat", "windowTools": [AUTOMATION_TOOL] })).await {
            Err(err) if err.contains("no prompt named") => self.agent_for(chat).request("thread/start", json!({ "prompt": "ask", "windowTools": [AUTOMATION_TOOL] })).await?,
            other => other?,
        };
        let thread = started.pointer("/thread/id").and_then(Value::as_str).ok_or("thread/start named no thread")?.to_string();
        self.subscribed.insert(thread.clone());
        let name = thread_name(first);
        let _ = self.agent_for(chat).request("thread/name/set", json!({ "threadId": thread, "name": name })).await;
        if topic_of(chat).is_some() {
            self.send(Outbound::ThreadNamed { chat: chat.to_string(), name: name.clone() });
        }
        self.threads.started(chat, ThreadRef { id: thread.clone(), name }, self.config.max_threads);
        self.save_threads(Some(chat));
        Ok(thread)
    }

    /// Whether `thread` is at `/airgapped on`: its own level, its folder's or the user's, the
    /// strictest as `ragon web` resolves them. `None` when `ragon web` gave no answer naming this
    /// thread, as an older one gives only the user's level.
    async fn thread_sealed(&mut self, thread: &str) -> Option<bool> {
        let answer = self.agent_for_thread(thread).web(&format!("/api/airgapped?thread={thread}"), None).await.ok()?;
        if answer.get("thread").and_then(Value::as_str) != Some(thread) {
            return None;
        }
        match answer.get("level").and_then(Value::as_str)? {
            "off" => Some(false),
            "on" => Some(true),
            _ => None,
        }
    }

    /// Whether the chat's current thread may take a message from here (SIGNAL §11): an off-node
    /// messenger does not use a thread at `/airgapped on`, and leaves it, so the next message
    /// starts a new one; without an answer nothing is sent and the thread is kept. Matrix stays
    /// on this machine and is not asked, as at the user's `/airgapped on`.
    async fn current_open_here(&mut self, chat: &str) -> bool {
        let adapter = adapter_of(chat);
        let Some(thread) = self.current(chat).filter(|_| off_node(adapter)) else { return true };
        match self.thread_sealed(&thread).await {
            Some(false) => true,
            Some(true) => {
                if let Some(entry) = self.threads.chats.get_mut(chat) {
                    entry.current = None;
                }
                self.save_threads(Some(chat));
                let name = messenger_name(adapter);
                self.notice(
                    chat,
                    format!("This thread is air-gapped (/airgapped on in Ragon), so it isn't used from {name}; nothing was sent. Your next message starts a new thread."),
                );
                false
            }
            None => {
                self.notice(chat, "Ragon's web server did not say whether this thread is air-gapped, so nothing was sent. Try again in a moment.");
                false
            }
        }
    }

    async fn message(&mut self, chat: &str, text: &str) {
        if self.chat_refused(chat) {
            self.other_account(chat);
            return;
        }
        self.fresh_after_silence(chat);
        if !self.current_open_here(chat).await {
            return;
        }
        let thread = match self.ensure_thread(chat, text).await {
            Ok(thread) => thread,
            Err(err) if err.contains(crate::agent::FORBIDDEN_ERROR) => {
                self.other_account(chat);
                return;
            }
            Err(err) => {
                self.notice(chat, format!("Ragon is not reachable right now: {err}"));
                return;
            }
        };
        self.deliver(chat, &thread, text_input(text)).await;
    }

    /// A message with attachments: each goes into the thread's folder through `ragon web`, then the
    /// turn is built from what came back (attachments.rs). Nothing usable: the bridge says so.
    async fn media(&mut self, chat: &str, text: &str, files: Vec<Media>) {
        if self.chat_refused(chat) {
            self.other_account(chat);
            return;
        }
        // Recordings first: each is transcribed on this machine and its text joins the question,
        // with a line saying what was heard (MOONSHOT §3.4).
        let (recordings, files): (Vec<Media>, Vec<Media>) = files.into_iter().partition(Media::is_audio);
        let mut text = text.trim().to_string();
        for recording in recordings {
            match self.agent_for(chat).transcribe(&recording.mime, recording.bytes).await {
                Ok(heard) => {
                    self.notice(chat, attachments::heard_notice(&heard));
                    if !text.is_empty() {
                        text.push_str("\n\n");
                    }
                    text.push_str(&heard);
                }
                Err(reason) => self.notice(chat, attachments::not_heard_notice(&reason)),
            }
        }
        if files.is_empty() {
            if !text.is_empty() {
                self.message(chat, &text).await;
            }
            return;
        }
        let text = text.as_str();
        let first = if text.trim().is_empty() { "(image)" } else { text.trim() };
        self.fresh_after_silence(chat);
        if !self.current_open_here(chat).await {
            return;
        }
        let thread = match self.ensure_thread(chat, first).await {
            Ok(thread) => thread,
            Err(err) => {
                self.notice(chat, format!("Ragon is not reachable right now: {err}"));
                return;
            }
        };
        let mut uploads = Vec::new();
        for file in files {
            let image = file.is_image();
            let saved = self.agent_for(chat).upload(&thread, &file.name, image, file.bytes).await;
            match &saved {
                Ok(saved) => {
                    let name = std::path::Path::new(&saved.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    self.uploaded.entry(thread.clone()).or_default().insert(name);
                }
                Err(err) => eprintln!("ragon chat: could not save {} in the thread's folder: {err}", file.name),
            }
            uploads.push(Uploaded { name: file.name, image, saved });
        }
        match attachments::compose(text, &uploads) {
            Ok(input) => self.deliver(chat, &thread, input).await,
            Err(reply) => self.notice(chat, reply),
        }
    }

    /// Steers the running turn with `input`, queues it if it cannot, or starts a turn with it.
    async fn deliver(&mut self, chat: &str, thread: &str, input: Value) {
        if let Some(turn) = self.turns.get(thread) {
            // The final turn after a time-out is not added to: the message waits for the next one.
            let expected = turn.id.clone().filter(|_| !turn.watch.final_turn);
            let steered = match expected {
                Some(turn_id) => self
                    .agent_for(chat)
                    .request("turn/steer", json!({ "threadId": thread, "input": input, "expectedTurnId": turn_id }))
                    .await
                    .is_ok(),
                None => false,
            };
            if !steered {
                self.queued.entry(thread.to_string()).or_default().push(input);
                self.notice(chat, "Noted: this goes in as soon as the current answer is done.");
            }
            return;
        }
        self.start_turn(chat, thread, input).await;
    }

    async fn start_turn(&mut self, chat: &str, thread: &str, input: Value) {
        self.turns.insert(
            thread.to_string(),
            Turn {
                chat: chat.to_string(),
                id: None,
                items: Vec::new(),
                error: None,
                dirty: false,
                last_draft: Instant::now(),
                watch: Watch::new(now_ms()),
                limit_reason: None,
                started_ms: now_ms(),
                role: None,
                changes: Vec::new(),
                changes_overflow: false,
                sender: None,
            },
        );
        self.send(Outbound::Draft { chat: chat.to_string(), text: String::new() });
        let strangers = self.answers_threads.contains(thread);
        if let Some(turn) = self.turns.get_mut(thread).filter(|_| strangers) {
            turn.role = Some(Role::AnswersOnly);
        }
        match self.link_for_turn(chat, thread).request("turn/start", json!({ "threadId": thread, "input": input })).await {
            Ok(result) => {
                if let (Some(turn), Some(id)) = (self.turns.get_mut(thread), result.pointer("/turn/id").and_then(Value::as_str)) {
                    turn.id.get_or_insert_with(|| id.to_string());
                }
            }
            Err(err) => {
                self.turns.remove(thread);
                self.send(Outbound::TurnEnded { chat: chat.to_string() });
                if err.contains(crate::agent::FORBIDDEN_ERROR) {
                    self.other_account(chat);
                } else {
                    self.notice(chat, format!("Could not start the answer: {err}"));
                }
            }
        }
    }

    pub async fn on_event(&mut self, event: Value) {
        let method = event.get("method").and_then(Value::as_str).unwrap_or_default().to_string();
        let params = event.get("params").cloned().unwrap_or(Value::Null);
        if method == CONNECTED {
            self.reconnected().await;
            return;
        }
        if method == crate::agent::FORBIDDEN_EVENT {
            // A binding's link was refused (403): its chats are told once a day, and no turn waits on it.
            let Some(key) = params.get("key").and_then(Value::as_str) else { return };
            self.refused.insert(key.to_string(), Instant::now());
            let chats: Vec<String> = crate::bindings::Bindings::load(&self.config.dir).chats_of_key(key);
            for chat in chats {
                self.other_account(&chat);
            }
            return;
        }
        if let Some(id) = event.get("id").cloned() {
            self.server_request(id, &method, params);
            return;
        }
        let thread = params.get("threadId").and_then(Value::as_str).unwrap_or_default().to_string();
        match method.as_str() {
            "turn/started" => {
                if let (Some(turn), Some(id)) = (self.turns.get_mut(&thread), params.pointer("/turn/id").and_then(Value::as_str)) {
                    turn.id = Some(id.to_string());
                }
            }
            "item/agentMessage/delta" => {
                if let Some(turn) = self.turns.get_mut(&thread) {
                    let item = params.get("itemId").and_then(Value::as_str).unwrap_or_default();
                    turn.delta(item, params.get("delta").and_then(Value::as_str).unwrap_or_default());
                }
            }
            "item/started" => {
                if let Some(turn) = self.turns.get_mut(&thread)
                    && let Some(kind) = params.pointer("/item/type").and_then(Value::as_str)
                    && limits::is_tool(kind)
                {
                    let item = params.pointer("/item/id").and_then(Value::as_str).unwrap_or_default();
                    let command = (kind == "commandExecution").then(|| params.pointer("/item/command").and_then(Value::as_str).unwrap_or("a command"));
                    turn.watch.tool_started(item, command, now_ms());
                }
            }
            "item/completed" => {
                if let Some(turn) = self.turns.get_mut(&thread) {
                    if params.pointer("/item/type").and_then(Value::as_str) == Some("agentMessage") {
                        turn.completed_item(&params["item"]);
                    }
                    if params.pointer("/item/type").and_then(Value::as_str) == Some("fileChange") {
                        turn.add_changes(&params["item"]);
                    }
                    turn.watch.tool_completed(params.pointer("/item/id").and_then(Value::as_str).unwrap_or_default());
                }
            }
            "error" => {
                if params.get("willRetry") != Some(&Value::Bool(true))
                    && let Some(turn) = self.turns.get_mut(&thread)
                {
                    turn.error = params.pointer("/error/message").and_then(Value::as_str).map(str::to_string);
                }
            }
            "turn/completed" => self.finish(&thread, &params["turn"]).await,
            "serverRequest/resolved" => {
                let request = params.get("requestId").cloned().unwrap_or(Value::Null);
                let resolved: Vec<String> = self.approvals.iter().filter(|(_, p)| (p.local.is_none() || is_tool_question(p)) && p.request == request).map(|(id, _)| id.clone()).collect();
                for id in resolved {
                    if let Some(pending) = self.approvals.remove(&id) {
                        self.close(pending.chat, id, "Answered elsewhere.");
                    }
                }
            }
            _ => {}
        }
    }

    async fn finish(&mut self, thread: &str, turn_value: &Value) {
        let Some(mut turn) = self.turns.remove(thread) else { return };
        // A turn read back after a reconnection carries its items itself.
        if let Some(items) = turn_value.get("items").and_then(Value::as_array) {
            for item in items.iter().filter(|item| item.get("type").and_then(Value::as_str) == Some("agentMessage")) {
                turn.completed_item(item);
            }
            if turn.changes.is_empty() {
                for item in items.iter().filter(|item| item.get("type").and_then(Value::as_str) == Some("fileChange")) {
                    turn.add_changes(item);
                }
            }
        }
        let chat = turn.chat.clone();
        self.threads.chats.entry(chat.clone()).or_default().last_ms = Some(now_ms());
        self.save_threads(Some(&chat));
        let answer = turn.answer();
        // A group's answer goes in the admin log beside the message that asked (GR-14).
        if let (Some(role), Some(sender)) = (turn.role, turn.sender.as_deref()) {
            if !answer.is_empty() {
                crate::grouplog::record(&self.config.dir, (self.clock)(), &chat, sender, role.as_str(), crate::grouplog::Way::Out, &answer);
            }
        }
        let status = turn_value.get("status").and_then(Value::as_str).unwrap_or("completed");
        // Interrupted by its bounds (limits.rs): a final turn asks for the answer from what was found;
        // a final turn out of time too ends with what it wrote.
        if let Some(reason) = turn.limit_reason.clone().filter(|_| status != "completed") {
            if !turn.watch.final_turn {
                // What it wrote so far is kept as a message, not left in a draft that vanishes (D9).
                if !answer.is_empty() {
                    self.send(Outbound::TurnEnded { chat: chat.clone() });
                    self.send(Outbound::Message { chat: chat.clone(), markdown: format!("{answer}\n\n_(cut off: {reason})_") });
                }
                self.start_turn(&chat, thread, text_input(&limits::final_text(&reason))).await;
                if let Some(next) = self.turns.get_mut(thread) {
                    next.watch = Watch::final_turn(now_ms());
                }
                return;
            }
            self.send(Outbound::TurnEnded { chat: chat.clone() });
            if !answer.is_empty() {
                self.send(Outbound::Message { chat: chat.clone(), markdown: answer });
            }
            self.notice(&chat, limits::GAVE_UP);
            self.after_turn(&chat, thread).await;
            return;
        }
        self.send(Outbound::TurnEnded { chat: chat.clone() });
        let wrote = !answer.is_empty();
        match status {
            // Stopped (the stop button, /stop): what it wrote so far is kept, marked (MOONSHOT D9).
            "interrupted" if wrote => self.send(Outbound::Message { chat: chat.clone(), markdown: format!("{answer}\n\n_(stopped)_") }),
            _ if wrote => self.send(Outbound::Message { chat: chat.clone(), markdown: answer.clone() }),
            _ => {}
        }
        match status {
            "interrupted" if wrote => {}
            "interrupted" => self.notice(&chat, "Stopped."),
            "failed" => {
                let error = turn
                    .error
                    .or_else(|| turn_value.pointer("/error/message").and_then(Value::as_str).map(str::to_string))
                    .unwrap_or_else(|| "no reason given".to_string());
                self.notice(&chat, format!("The answer failed: {error}"));
            }
            _ => {}
        }
        // A group is read by everyone in it: a file is never offered there (GR-5), the diff is shown instead.
        let in_group = Groups::load(&self.config.dir).is_allowed(&chat);
        if turn.role == Some(Role::Member) && in_group && turn.changes_overflow {
            self.notice(&chat, "The file-change report exceeded its limit and was withheld.");
        } else if turn.role == Some(Role::Member) && in_group && !turn.changes.is_empty() {
            let folder = Groups::load(&self.config.dir).folder(&chat).unwrap_or_default().to_string();
            self.send(Outbound::Message { chat: chat.clone(), markdown: if crate::groups::bound_thread(&self.config.dir, &chat, &folder, thread) { diff_text(&turn.changes, &folder) } else { "The group folder changed. File changes were withheld.".to_owned() } });
        }
        if status == "completed" && wrote && !in_group && !self.answers_threads.contains(thread) {
            self.offer_files(&chat, thread, turn.started_ms, &answer).await;
        }
        self.after_turn(&chat, thread).await;
    }

    /// Files the agent made during the turn and named in its answer are offered, each sent only
    /// when the user says so (MOONSHOT §3.7). Never at `/airgapped on`; never the user's own
    /// uploads; one too large for the messenger is named and kept.
    async fn offer_files(&mut self, chat: &str, thread: &str, since_ms: u64, answer: &str) {
        // Files out of WeChat and WeCom are KW5: none is offered until then.
        if self.airgapped || matches!(adapter_of(chat), "wechat" | "wecom") {
            return;
        }
        let Ok(files) = self.agent_for(chat).made_files(thread, since_ms.saturating_sub(1_000)).await else { return };
        let uploaded = self.uploaded.get(thread).cloned().unwrap_or_default();
        let limit = file_limit(adapter_of(chat));
        let mut offered = 0;
        for file in files {
            let base = file.name.rsplit('/').next().unwrap_or(&file.name).to_string();
            if uploaded.contains(&file.name) || !answer.contains(&base) || offered >= MAX_OFFERS {
                continue;
            }
            offered += 1;
            if file.bytes > limit {
                self.notice(chat, format!("Ragon made {} ({}), larger than the {} this messenger takes, so it stays in the thread's folder.", file.name, size(file.bytes), size(limit)));
                continue;
            }
            self.next_approval += 1;
            let id = ragon_web_server::auth::random_hex(8);
            let text = format!("Ragon made {} ({}). Send it here?", file.name, size(file.bytes));
            self.approvals.insert(
                id.clone(),
                Pending {
                    group_folder: None,
                    local: Some(Local::SendFile { thread: thread.to_string(), name: file.name.clone() }),
                    chat: chat.to_string(),
                    thread: thread.to_string(),
                    request: Value::Null,
                    method: "local/sendFile".to_string(),
                    params: Value::Null,
                    replies: vec![Reply::Approve, Reply::Decline],
                    free_text: false,
                    deadline: Instant::now() + self.config.approval_timeout,
                    seq: self.next_approval,
                },
            );
            self.send(Outbound::Approval { chat: chat.to_string(), id, text, options: vec!["Send it".to_string(), "No".to_string()] });
        }
    }

    /// `/night add <task>`, `/night status` (MOONSHOT §3.5, CHAT §16.8).
    async fn night(&mut self, chat: &str, rest: &str) {
        let (verb, task) = rest.split_once(char::is_whitespace).map(|(v, t)| (v, t.trim())).unwrap_or((rest, ""));
        match verb {
            "add" if !task.is_empty() => self.night_add(chat, task).await,
            "status" | "list" => {
                let answer = match self.agent_for(chat).web("/api/night/status", None).await {
                    Ok(value) => night_status_text(&value),
                    Err(err) => format!("Night Shift's queue could not be read: {err}"),
                };
                self.notice(chat, answer);
            }
            _ => self.notice(chat, "/night add <task> queues a task for Night Shift tonight; /night status shows the queue."),
        }
    }

    /// `/auto list|show|pause|resume|run <id>` (AUTOMATIONS §3.3).
    async fn auto_command(&mut self, chat: &str, rest: &str) {
        let op = match parse_auto_op(rest) {
            Ok(op) => op,
            Err(help) => {
                self.notice(chat, help);
                return;
            }
        };
        if self.chat_refused(chat) {
            self.other_account(chat);
            return;
        }
        if let Some((method, path, body, text)) = auto_write_request(&op) {
            self.auto_ask(chat, method, path, body, text, &op, Value::Null);
            return;
        }
        let agent = self.agent_for(chat);
        let answer = match op {
            AutoOp::Add { .. } | AutoOp::Edit { .. } | AutoOp::Delete(_) => return,
            AutoOp::List => match agent.web("/api/automations", None).await {
                Ok(value) => auto_list_text(&value),
                Err(err) => format!("Scheduled automations could not be read: {err}"),
            },
            AutoOp::Show(id) => match agent.web("/api/automations", None).await {
                Ok(value) => auto_show_text(&value, &id),
                Err(err) => format!("Scheduled automations could not be read: {err}"),
            },
            write @ (AutoOp::Pause(_) | AutoOp::Resume(_) | AutoOp::Run(_)) => run_auto_write(agent, write).await,
        };
        self.notice(chat, answer);
    }

    /// Asks the owner YES/NO before an automation is created, edited or deleted from the phone.
    /// The write is sent only on the answer, with the owner's YES on it; a chat that is not the
    /// owner's never gets here (`chat_refused`).
    #[allow(clippy::too_many_arguments)]
    fn auto_ask(&mut self, chat: &str, method: &'static str, path: String, body: Option<Value>, text: String, op: &AutoOp, call: Value) {
        let done = match op {
            AutoOp::Add { name, .. } => format!("Created {name}."),
            AutoOp::Edit { id, .. } => format!("Updated {id}."),
            AutoOp::Delete(id) => format!("Deleted {id}."),
            _ => return,
        };
        self.next_approval += 1;
        let id = ragon_web_server::auth::random_hex(8);
        let thread = self.current(chat).unwrap_or_default();
        self.approvals.insert(
            id.clone(),
            Pending {
                local: Some(Local::AutoWrite { method, path, body, done }),
                chat: chat.to_string(),
                thread,
                request: call,
                method: "local/autoWrite".to_string(),
                params: Value::Null,
                replies: vec![Reply::Approve, Reply::Decline],
                free_text: false,
                deadline: Instant::now() + self.config.approval_timeout,
                group_folder: None,
                seq: self.next_approval,
            },
        );
        self.send(Outbound::Approval { chat: chat.to_string(), id, text, options: vec!["Yes".to_string(), "No".to_string()] });
    }

    /// Closes the automation questions a tool call of `thread` is waiting on and refuses the call:
    /// after a Stop or the turn's end a late YES must not write anything.
    fn drop_tool_questions(&mut self, thread: &str, why: &str) {
        let open: Vec<String> = self.approvals.iter().filter(|(_, p)| p.thread == thread && is_tool_question(p)).map(|(id, _)| id.clone()).collect();
        for id in open {
            if let Some(pending) = self.approvals.remove(&id) {
                self.tool_answer(&pending, false, why);
                self.close(pending.chat, id, "Not changed.");
            }
        }
    }

    /// Answers the model's tool call a question was asked for, when there was one.
    fn tool_answer(&self, pending: &Pending, success: bool, text: &str) {
        if !pending.request.is_null() {
            self.agent_for(&pending.chat).respond(pending.request.clone(), tool_result(success, text));
        }
    }

    /// A call of `automation_update` in a phone thread (AUTOMATIONS §5). Only the owner's chat
    /// reaches it; every create, update and delete is asked YES/NO first, exactly as `/auto` does,
    /// and the model gets the answer after it. Anything unreadable is refused with the reason.
    /// True when this chat is an allowed group or the thread's turn carries a group role.
    fn group_thread(&self, chat: &str, thread: &str) -> bool {
        self.turns.get(thread).is_some_and(|t| t.role.is_some()) || Groups::load(&self.config.dir).is_allowed(chat)
    }

    fn tool_call(&mut self, id: Value, chat: &str, params: &Value) {
        let agent = self.agent_for(chat).clone();
        // Second line of defence (F13): never ask the owner's question in a group's thread, whatever
        // order the callers are in.
        if self.group_thread(chat, params.get("threadId").and_then(Value::as_str).unwrap_or_default()) {
            agent.respond(id, tool_result(false, "That tool is not available in a group."));
            return;
        }
        if params.get("tool").and_then(Value::as_str) != Some(AUTOMATION_TOOL) {
            agent.respond(id, tool_result(false, "That tool is not available here."));
            return;
        }
        if self.chat_refused(chat) {
            agent.respond(id, tool_result(false, "Scheduled automations are managed from the owner's own account."));
            return;
        }
        match parse_tool_call(params.get("arguments").unwrap_or(&Value::Null)) {
            Err(why) => agent.respond(id, tool_result(false, &why)),
            Ok(ToolCall::Write(op)) => match auto_write_request(&op) {
                Some((method, path, body, text)) => self.auto_ask(chat, method, path, body, text, &op, id),
                None => agent.respond(id, tool_result(false, "Nothing to ask.")),
            },
            Ok(ToolCall::View(which)) => {
                tokio::spawn(async move {
                    let answer = match agent.web("/api/automations", None).await {
                        Ok(value) => match &which {
                            Some(which) => tool_result(true, &cut(&auto_show_text(&value, which), AUTO_REPORT_CHARS)),
                            None => tool_result(true, &cut(&auto_list_text(&value), AUTO_REPORT_CHARS)),
                        },
                        Err(err) => tool_result(false, &format!("Scheduled automations could not be read: {err}")),
                    };
                    agent.respond(id, answer);
                });
            }
        }
    }

    fn auto_write(&self, chat: &str, method: &'static str, path: &str, body: Option<Value>, done: &str, call: Value) {
        let Some(adapter) = self.adapters.get(adapter_of(chat)).cloned() else { return };
        let (agent, chat, path, done) = (self.agent_for(chat).clone(), chat.to_string(), path.to_string(), done.to_string());
        tokio::spawn(async move {
            let (ok, text) = match agent.web_request_confirmed(method, &path, body, true).await {
                Ok(_) => (true, done),
                Err(err) => (false, format!("Not changed: {err}")),
            };
            if !call.is_null() {
                agent.respond(call, tool_result(ok, &text));
            }
            let _ = adapter.send(Outbound::Notice { chat, text });
        });
    }

    /// Asks which repository and confirms before anything is queued: the bridge's own question,
    /// answered by a press or a reply. The task carries the thread's last exchange.
    async fn night_add(&mut self, chat: &str, task: &str) {
        let repos = match self.agent_for(chat).web("/api/night/repos", None).await {
            Ok(value) => value.get("repos").and_then(Value::as_array).cloned().unwrap_or_default(),
            Err(err) => {
                self.notice(chat, format!("Night Shift's repositories could not be read: {err}"));
                return;
            }
        };
        let repos: Vec<(String, String)> = repos
            .iter()
            .filter_map(|r| Some((r.get("path")?.as_str()?.to_string(), r.get("name")?.as_str()?.to_string())))
            .take(8)
            .collect();
        if repos.is_empty() {
            self.notice(chat, NO_NIGHT_REPOS);
            return;
        }
        let task = with_context(task, last_exchange(self.agent_for(chat).clone(), self.current(chat)).await.as_ref());
        let preview = cut(&task, 400);
        let (text, options, replies) = if repos.len() == 1 {
            let (path, name) = &repos[0];
            (
                format!("Queue this for Night Shift tonight, in {name}?\n\n{preview}"),
                vec!["Queue it".to_string(), "Cancel".to_string()],
                vec![Reply::Answer(path.clone()), Reply::Decline],
            )
        } else {
            let mut options: Vec<String> = repos.iter().map(|(_, name)| name.clone()).collect();
            options.push("Cancel".to_string());
            let mut replies: Vec<Reply> = repos.iter().map(|(path, _)| Reply::Answer(path.clone())).collect();
            replies.push(Reply::Decline);
            (format!("Queue this for Night Shift tonight? Choose the repository.\n\n{preview}"), options, replies)
        };
        self.next_approval += 1;
        let id = ragon_web_server::auth::random_hex(8);
        let thread = self.current(chat).unwrap_or_default();
        self.approvals.insert(
            id.clone(),
            Pending {
                group_folder: None,
                local: Some(Local::NightAdd { task }),
                chat: chat.to_string(),
                thread,
                request: Value::Null,
                method: "local/nightAdd".to_string(),
                params: Value::Null,
                replies,
                free_text: false,
                deadline: Instant::now() + self.config.approval_timeout,
                seq: self.next_approval,
            },
        );
        self.send(Outbound::Approval { chat: chat.to_string(), id, text, options });
    }

}

fn automation_in_folder(listed: &Value, id: &str, folder: &str) -> bool {
    let Some(items) = listed.get("automations").and_then(Value::as_array) else { return false };
    if items.len() > 4096 { return false; }
    let mut matched = items.iter().filter(|item| item.get("id").and_then(Value::as_str) == Some(id));
    let Some(item) = matched.next() else { return false };
    matched.next().is_none()
        && matches!(item.get("foreign"), None | Some(Value::Bool(false)))
        && item.pointer("/file/cwds").and_then(Value::as_array).is_some_and(|targets| {
            !targets.is_empty() && targets.len() <= 256 && targets.iter().all(|cwd| cwd.as_str() == Some(folder))
        })
}

/// `/auto pause|resume|run <id>` through `ragon web`, and what to tell the chat.
async fn run_auto_write(agent: AgentHandle, op: AutoOp) -> String {
    match op {
        AutoOp::Pause(id) => match agent.web_request("PATCH", &format!("/api/automations/{id}"), Some(json!({ "status": "PAUSED" }))).await {
            Ok(_) => format!("Paused {id}."),
            Err(err) => format!("Could not pause {id}: {err}"),
        },
        AutoOp::Resume(id) => match agent.web_request("PATCH", &format!("/api/automations/{id}"), Some(json!({ "status": "ACTIVE" }))).await {
            Ok(_) => format!("Resumed {id}."),
            Err(err) => format!("Could not resume {id}: {err}"),
        },
        AutoOp::Run(id) => match agent.web(&format!("/api/automations/{id}/run"), Some(json!({}))).await {
            Ok(value) => match value.get("run_id").and_then(Value::as_str).filter(|r| !r.is_empty()) {
                Some(run) => format!("Started {id} ({run})."),
                None => format!("Started {id}."),
            },
            Err(err) => format!("Could not run {id}: {err}"),
        },
        // A create, edit or delete is the owner's YES (AX5) and never goes through here: a group
        // never reaches them (`group_command` refuses them), so this fails closed.
        AutoOp::List | AutoOp::Show(_) | AutoOp::Add { .. } | AutoOp::Edit { .. } | AutoOp::Delete(_) => String::new(),
    }
}

/// A thread's last question and answer, for a Night Shift task's context.
async fn last_exchange(agent: AgentHandle, thread: Option<String>) -> Option<(String, String)> {
    {
        let thread = thread?;
        let listed = agent.request("thread/turns/list", json!({ "threadId": thread, "limit": 1, "sortDirection": "desc" })).await.ok()?;
        let items = listed.pointer("/data/0/items")?.as_array()?.clone();
        let question = items
            .iter()
            .find(|i| i.get("type").and_then(Value::as_str) == Some("userMessage"))
            .and_then(|i| i.get("content")?.as_array().cloned())
            .map(|parts| parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default();
        let answer = items.iter().rev().filter(|i| i.get("type").and_then(Value::as_str) == Some("agentMessage")).find_map(|i| i.get("text").and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
        (!question.trim().is_empty() || !answer.trim().is_empty()).then_some((question, answer))
    }
}

impl Hub {
    /// Does a confirmed automation operation of a group and says what came of it (GR-8).
    fn auto_confirmed(&self, chat: &str, op: AutoOp, folder: String) {
        let Some(adapter) = self.adapters.get(adapter_of(chat)).cloned() else { return };
        let (agent, chat) = (self.agent_for(chat), chat.to_string());
        tokio::spawn(async move {
            let (AutoOp::Pause(id) | AutoOp::Resume(id) | AutoOp::Run(id)) = &op else { return };
            let allowed = agent.web("/api/automations", None).await.is_ok_and(|list| automation_in_folder(&list, id, &folder));
            let text = if allowed { run_auto_write(agent, op).await } else { "The automation targets changed. Nothing was dispatched.".to_owned() };
            let _ = adapter.send(Outbound::Notice { chat, text });
        });
    }

    /// Queues a confirmed task through `ragon web` and says what Night Shift said.
    fn night_queue(&self, chat: &str, repo: &str, task: &str) {
        let Some(adapter) = self.adapters.get(adapter_of(chat)).cloned() else { return };
        let (agent, chat, body) = (self.agent_for(chat).clone(), chat.to_string(), json!({ "repo": repo, "task": task }));
        tokio::spawn(async move {
            let text = match agent.web("/api/night/add", Some(body)).await {
                Ok(value) => {
                    let lines: Vec<String> = value.get("lines").and_then(Value::as_array).map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
                    if value.get("queued") == Some(&Value::Bool(true)) { lines.join("\n") } else { format!("Night Shift did not queue it: {}", lines.join(" ")) }
                }
                Err(err) => format!("Night Shift did not queue it: {err}"),
            };
            let _ = adapter.send(Outbound::Notice { chat, text });
        });
    }

    /// The morning reports since the last one pushed, to every chat of each messenger the user
    /// named (`[chat] night_report_to`; Signal and Matrix by default, MOONSHOT §3.5). The first
    /// look only notes the newest report, so a bridge started fresh repeats no old one.
    pub async fn push_reports(&mut self) {
        let seen_file = self.config.dir.join("night-report-seen");
        let seen = std::fs::read_to_string(&seen_file).ok().map(|s| s.trim().to_string());
        let after = seen.clone().unwrap_or_default();
        let Ok(value) = self.agent.web(&format!("/api/night/reports?after={after}"), None).await else { return };
        let latest = value.get("latest").and_then(Value::as_str).map(str::to_string);
        if seen.is_none() {
            // No report yet is noted too ("" is before any), or the first one would only be noted.
            let _ = crate::store::write_private(&seen_file, latest.as_deref().unwrap_or_default());
            return;
        }
        let reports = value.get("reports").and_then(Value::as_array).cloned().unwrap_or_default();
        let targets: Vec<String> = {
            let mut keys: Vec<String> = self
                .threads
                .chats
                .keys()
                .map(|key| base_of(key).to_string())
                .filter(|key| self.config.settings.night_report_to.iter().any(|m| m == adapter_of(key)))
                .filter(|key| pushable(adapter_of(key)))
                .filter(|key| self.owner_bound(key))
                .collect();
            keys.sort();
            keys.dedup();
            keys
        };
        for report in &reports {
            let (Some(name), Some(text)) = (report.get("name").and_then(Value::as_str), report.get("text").and_then(Value::as_str)) else { continue };
            for chat in &targets {
                if off_node(adapter_of(chat)) && self.airgapped {
                    continue;
                }
                self.send(Outbound::Message { chat: chat.clone(), markdown: format!("**Night Shift's report** ({})\n\n{text}", name.trim_end_matches(".md")) });
            }
            let _ = crate::store::write_private(&seen_file, name);
        }
    }

    /// Scheduled automation reports since the last stamp pushed (`GET /api/automations/reports?after=<ms>`,
    /// AUTOMATIONS §4.7), to every owner-bound chat of each messenger `[chat] automation_report_to`
    /// names (defaults to `night_report_to`: Signal and Matrix; Telegram only when named). Nothing
    /// at `/airgapped on`, and the first look after a fresh start only notes `latest`.
    pub async fn push_automation_reports(&mut self) {
        if self.airgapped {
            return;
        }
        let seen_file = self.config.dir.join("automation-report-seen");
        let seen = std::fs::read_to_string(&seen_file).ok().and_then(|s| s.trim().parse::<i64>().ok());
        let after = seen.unwrap_or(0);
        let Ok(value) = self.agent.web(&format!("/api/automations/reports?after={after}"), None).await else { return };
        if value.get("airgapped") == Some(&Value::Bool(true)) {
            return;
        }
        let Some(reports) = value.get("reports").and_then(Value::as_array).cloned() else { return };
        let latest = value.get("latest").and_then(Value::as_i64).unwrap_or(after);
        if seen.is_none() {
            let _ = crate::store::write_private(&seen_file, &latest.to_string());
            return;
        }
        let targets: Vec<String> = {
            let mut keys: Vec<String> = self
                .threads
                .chats
                .keys()
                .map(|key| base_of(key).to_string())
                .filter(|key| self.config.settings.automation_report_to.iter().any(|m| m == adapter_of(key)))
                .filter(|key| pushable(adapter_of(key)))
                .filter(|key| self.owner_bound(key))
                .collect();
            keys.sort();
            keys.dedup();
            keys
        };
        let mut next_seen = after;
        for report in &reports {
            let Some(markdown) = auto_report_text(report) else { continue };
            for chat in &targets {
                if off_node(adapter_of(chat)) && self.airgapped {
                    continue;
                }
                self.send(Outbound::Message { chat: chat.clone(), markdown: markdown.clone() });
            }
            if let Some(stamp) = report.get("stamp_ms").or_else(|| report.get("ended_at_ms")).and_then(Value::as_i64) {
                next_seen = next_seen.max(stamp);
                let _ = crate::store::write_private(&seen_file, &next_seen.to_string());
            }
        }
        if latest > next_seen {
            let _ = crate::store::write_private(&seen_file, &latest.to_string());
        }
    }

    /// Sync's notices since the last one passed on (specs/DREAMFERENCE_RAGON_SYNC.md §18.3): a
    /// turn on another device finished, or an approval waits there, to every chat of each
    /// messenger `[chat] sync_notices_to` names. Nothing while the hub is off (its route answers
    /// 404), never to Telegram at `/airgapped on`, and the first look only notes the newest.
    pub async fn push_sync_notices(&mut self) {
        let seen_file = self.config.dir.join("sync-notice-seen");
        let seen = std::fs::read_to_string(&seen_file).ok().and_then(|s| s.trim().parse::<u64>().ok());
        let Ok(value) = self.agent.web(&format!("/api/sync/notices?after={}", seen.unwrap_or(0)), None).await else { return };
        let latest = value.get("latest").and_then(Value::as_u64).unwrap_or(0);
        if seen.is_none() {
            let _ = crate::store::write_private(&seen_file, &latest.to_string());
            return;
        }
        let targets: Vec<String> = {
            let mut keys: Vec<String> = self
                .threads
                .chats
                .keys()
                .map(|key| base_of(key).to_string())
                .filter(|key| self.config.settings.sync_notices_to.iter().any(|m| m == adapter_of(key)))
                .filter(|key| pushable(adapter_of(key)))
                .filter(|key| self.owner_bound(key))
                .collect();
            keys.sort();
            keys.dedup();
            keys
        };
        for notice in value.get("notices").and_then(Value::as_array).cloned().unwrap_or_default() {
            let (Some(seq), Some(text)) = (notice.get("seq").and_then(Value::as_u64), notice.get("text").and_then(Value::as_str)) else { continue };
            for chat in &targets {
                if off_node(adapter_of(chat)) && self.airgapped {
                    continue;
                }
                self.send(Outbound::Notice { chat: chat.clone(), text: format!("{text} (open Other devices in Ragon)") });
            }
            let _ = crate::store::write_private(&seen_file, &seq.to_string());
        }
    }

    /// Repository notices (`GET /api/repos/notices?after=<seq>`, CHAT_REPOS §5.3, §12.2 G14):
    /// last seq kept in `repo-notice-seen`, unparsable notices dropped, each parsed notice sent as
    /// `Outbound::RepoNotice` (never `Outbound::Notice`). Refreshes the 2 s current-repo cache on
    /// `Switched` and `RepoOff`.
    pub async fn push_repo_notices(&mut self) {
        let seen_file = self.config.dir.join("repo-notice-seen");
        let seen = std::fs::read_to_string(&seen_file)
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let Ok(value) = self.agent.web(&format!("/api/repos/notices?after={seen}"), None).await else { return };
        let server_seq = value.get("seq").and_then(Value::as_u64);
        let (list, mut highest) = if let Some(s) = server_seq
            && seen > 0
            && s < seen
        {
            // `ragon web` restarted and its in-memory sequence reset: drain from 0.
            let Ok(reset_val) = self.agent.web("/api/repos/notices?after=0", None).await else { return };
            let s2 = reset_val.get("seq").and_then(Value::as_u64).unwrap_or(0);
            let items = reset_val.get("notices").and_then(Value::as_array).cloned().unwrap_or_default();
            (items, s2)
        } else {
            let items = value.get("notices").and_then(Value::as_array).cloned().unwrap_or_default();
            (items, server_seq.unwrap_or(seen))
        };

        for raw in &list {
            if let Some(item_seq) = raw.get("seq").and_then(Value::as_u64) {
                highest = highest.max(item_seq);
            }
            let Some(notice) = RepoNotice::parse(raw) else { continue };
            highest = highest.max(notice.seq);
            match &notice.kind {
                RepoNoticeKind::Switched { .. } => {
                    self.current_repo_cache
                        .insert(notice.chat_key.clone(), (Instant::now(), Some(notice.repo.clone())));
                }
                RepoNoticeKind::RepoOff { .. } => {
                    self.current_repo_cache
                        .insert(notice.chat_key.clone(), (Instant::now(), None));
                }
                _ => {}
            }
            if off_node(adapter_of(&notice.chat_key)) && self.airgapped {
                continue;
            }
            // The owner's link sees every chat's notices: only the owner's chats get theirs.
            if !self.owner_bound(&notice.chat_key) {
                continue;
            }
            let chat = notice.chat_key.clone();
            self.send(Outbound::RepoNotice { chat, notice });
        }

        if highest != seen || !list.is_empty() {
            let _ = crate::store::write_private(&seen_file, &highest.to_string());
        }
    }

    /// Returns the active `RepoName` for `chat` when typed text in Telegram or Discord must be refused
    /// (`Repo work happens in the app.`):
    /// - when the message is in a repository's topic (`repo-topics.json`), or
    /// - when `/api/repos/current` names a repository for `chat` (cached for 2 s and refreshed on
    ///   `Switched` / `RepoOff`). Ask in a non-repository topic works as before.
    async fn active_repo_for_chat(&mut self, chat: &str) -> Option<RepoName> {
        if adapter_of(chat) == "discord" {
            return self.cached_current_repo(chat).await;
        }
        let (chat_id, topic) = crate::telegram::target(chat)?;
        if let Some(topic_id) = topic {
            if let Some(repo_str) = crate::store::repo_for_topic(&self.config.dir, chat_id, topic_id)
                && let Some(repo) = RepoName::parse(&repo_str)
            {
                return Some(repo);
            }
            return self.cached_current_repo(chat).await;
        }
        self.cached_current_repo(chat).await
    }

    async fn cached_current_repo(&mut self, chat_key: &str) -> Option<RepoName> {
        if let Some((at, cached)) = self.current_repo_cache.get(chat_key)
            && at.elapsed() < Duration::from_secs(2)
        {
            return cached.clone();
        }
        let (bridge, chat_param) = chat_key.split_once(':').filter(|(bridge, _)| off_node(bridge))?;
        let path = format!("/api/repos/current?bridge={bridge}&chat={chat_param}");
        let repo = self
            .agent
            .web(&path, None)
            .await
            .ok()
            .and_then(|v| v.get("repo").and_then(Value::as_str).and_then(RepoName::parse));
        self.current_repo_cache.insert(chat_key.to_string(), (Instant::now(), repo.clone()));
        repo
    }

    /// `/push` and `/merge` (CHAT_REPOS §4.7): finds the checkout this chat works in, asks
    /// `ragon web` for a confirmation bound to its current commit and target, and asks the user with
    /// counts and validated names only. Nothing is pushed or merged until the button is pressed.
    async fn repo_confirm(&mut self, chat: &str, action: RefusedAction) {
        let no_repo = "No repository is open in this chat; open the app.";
        let Some((adapter, rest)) = chat.split_once(':') else { return };
        let mut path = format!("/api/repos/current?bridge={}&chat={}", query_escape(adapter), query_escape(rest));
        if adapter == "telegram"
            && let Some(repo) = self.active_repo_for_chat(chat).await
        {
            path.push_str(&format!("&repo={}", query_escape(&repo.to_string())));
        }
        let checkout = self.agent_for(chat).web(&path, None).await.ok().and_then(|v| v.get("checkout").cloned()).unwrap_or(Value::Null);
        let (Some(thread), Some(repo), Some(branch), Some(base)) = (
            checkout.get("thread").and_then(Value::as_str).filter(|t| valid_thread(t)),
            checkout.get("repo").and_then(Value::as_str).and_then(RepoName::parse),
            checkout.get("branch").and_then(Value::as_str).and_then(BranchName::parse),
            checkout.get("base").and_then(Value::as_str).and_then(BranchName::parse),
        ) else {
            self.notice(chat, no_repo);
            return;
        };
        let notified = checkout.get("notified").and_then(Value::as_bool) == Some(true);
        let intent = if action == RefusedAction::Merge { "merge" } else { "push" };
        let state = self.agent_for(chat).web(&format!("/api/repos/state?thread={}&intent={intent}", query_escape(thread)), None).await;
        let state = state.unwrap_or(Value::Null);
        let confirm = state
            .get("confirm")
            .and_then(Value::as_str)
            .filter(|c| c.len() == 32 && c.bytes().all(|b| b.is_ascii_hexdigit()));
        let count = state.get(if action == RefusedAction::Merge { "ahead" } else { "unpushed" }).and_then(Value::as_u64);
        let (Some(confirm), Some(count)) = (confirm, count) else {
            self.notice(chat, format!("{action} refused in {repo}; open the app."));
            return;
        };
        if count == 0 {
            let line = if action == RefusedAction::Merge { format!("Nothing to merge in {repo}.") } else { format!("Nothing to push in {repo}.") };
            self.notice(chat, line);
            return;
        }
        let (text, option) = if action == RefusedAction::Merge {
            (format!("Merge {count} commits of {repo} ({branch}) into {base}?"), "Merge")
        } else {
            (format!("Push {count} commits of {repo} ({branch}) to the forge?"), "Push")
        };
        self.next_approval += 1;
        let nonce = ragon_web_server::auth::random_hex(8);
        self.approvals.insert(
            nonce.clone(),
            Pending {
                group_folder: None,
                local: Some(Local::RepoConfirm { action, thread: thread.to_string(), confirm: confirm.to_string(), repo, notified }),
                chat: chat.to_string(),
                thread: String::new(),
                request: Value::Null,
                method: "local/repoConfirm".to_string(),
                params: Value::Null,
                replies: vec![Reply::Approve, Reply::Decline],
                free_text: false,
                deadline: Instant::now() + self.config.approval_timeout.min(REPO_CONFIRM_TIMEOUT),
                seq: self.next_approval,
            },
        );
        self.send(Outbound::Approval { chat: chat.to_string(), id: nonce, text, options: vec![option.to_string(), "Cancel".to_string()] });
    }

    /// Sends a confirmed `/push` or `/merge` to `ragon web` with its nonce, off the hub's loop, and
    /// says how it went in fixed words: the server's own error text never reaches the chat. A
    /// success is said only when the checkout's own notice does not reach this chat.
    fn repo_confirmed(&self, chat: &str, action: RefusedAction, thread: &str, confirm: &str, repo: &RepoName, notified: bool) {
        let Some(adapter) = self.adapters.get(adapter_of(chat)).cloned() else { return };
        let path = if action == RefusedAction::Merge { "/api/repos/merge" } else { "/api/repos/push" };
        let body = json!({ "thread": thread, "confirm": confirm });
        let (agent, chat, repo) = (self.agent_for(chat).clone(), chat.to_string(), repo.clone());
        let command = if action == RefusedAction::Merge { "/merge" } else { "/push" };
        tokio::spawn(async move {
            let text = match agent.web(path, Some(body)).await {
                Ok(_) if notified => return,
                Ok(value) if action == RefusedAction::Merge => {
                    match (
                        value.get("branch").and_then(Value::as_str).and_then(BranchName::parse),
                        value.get("into").and_then(Value::as_str).and_then(BranchName::parse),
                    ) {
                        (Some(branch), Some(into)) => format!("Merged {branch} into {into} in {repo}."),
                        _ => format!("Merged in {repo}."),
                    }
                }
                Ok(value) => match value.get("pushed").and_then(Value::as_u64) {
                    Some(commits) => format!("Pushed {commits} commits of {repo}."),
                    None => format!("Pushed {repo}."),
                },
                Err(err) if err.starts_with("the branch moved since you confirmed") => {
                    format!("The branch moved since you confirmed; send {command} again.")
                }
                Err(err) if err == "confirmation missing or expired" => {
                    format!("That confirmation expired; send {command} again.")
                }
                Err(_) => format!("{action} refused in {repo}; open the app."),
            };
            let _ = adapter.send(Outbound::Notice { chat, text });
        });
    }

    /// Pending Telegram Mini App first-launch device pairing requests (`GET /api/telegram/pending-pairs`,
    /// specs/DREAMFERENCE_RAGON_CHAT_REPOS.md §12.1 G2): prompts the paired Telegram user once per
    /// request id with a fresh random approval nonce and `Approve` / `Decline` buttons.
    pub async fn push_pending_pairs(&mut self) {
        if self.airgapped || !self.adapters.contains_key("telegram") {
            return;
        }
        let Ok(value) = self.agent.web("/api/telegram/pending-pairs", None).await else { return };
        let list = value.get("pending").and_then(Value::as_array).cloned().unwrap_or_default();
        let active: HashSet<String> = list
            .iter()
            .filter_map(|entry| entry.get("id").and_then(Value::as_str).map(str::to_string))
            .collect();
        self.seen_pairs.retain(|id| active.contains(id));
        let stale: Vec<String> = self
            .approvals
            .iter()
            .filter_map(|(nonce, pending)| match &pending.local {
                Some(Local::LaunchPair { id }) if !active.contains(id) => Some(nonce.clone()),
                _ => None,
            })
            .collect();
        for nonce in stale {
            if let Some(pending) = self.approvals.remove(&nonce) {
                self.close(pending.chat, nonce, "Declined.");
            }
        }
        for entry in list {
            let (Some(id), Some(code), Some(user)) = (
                entry.get("id").and_then(Value::as_str),
                entry.get("code").and_then(Value::as_str),
                entry.get("user").and_then(Value::as_i64),
            ) else {
                continue;
            };
            let chat = format!("telegram:{user}");
            if !self.owner_bound(&chat) {
                continue;
            }
            if !self.seen_pairs.insert(id.to_string()) {
                continue;
            }
            let prior: Vec<String> = self
                .approvals
                .iter()
                .filter_map(|(nonce, pending)| match &pending.local {
                    Some(Local::LaunchPair { .. }) if base_of(&pending.chat) == chat => Some(nonce.clone()),
                    _ => None,
                })
                .collect();
            for nonce in prior {
                if let Some(pending) = self.approvals.remove(&nonce) {
                    self.close(pending.chat, nonce, "Declined.");
                }
            }
            self.next_approval += 1;
            let nonce = ragon_web_server::auth::random_hex(8);
            self.approvals.insert(
                nonce.clone(),
                Pending {
                    group_folder: None,
                    local: Some(Local::LaunchPair { id: id.to_string() }),
                    chat: chat.clone(),
                    thread: String::new(),
                    request: Value::Null,
                    method: "local/launchPair".to_string(),
                    params: Value::Null,
                    replies: vec![Reply::Approve, Reply::Decline],
                    free_text: false,
                    deadline: Instant::now() + self.config.approval_timeout,
                    seq: self.next_approval,
                },
            );
            self.send(Outbound::Approval {
                chat,
                id: nonce,
                text: format!("A Mini App on a new device asks to pair (code {code})."),
                options: vec!["Approve".to_string(), "Decline".to_string()],
            });
        }
    }

    /// Tells `ragon web` whether the paired Telegram user approved or declined a pending Mini App
    /// launch-pair request (`/api/telegram/pending-pairs/approve` or `/decline`).
    fn launch_pair_decide(&self, id: &str, approve: bool) {
        let agent = self.agent.clone();
        let path = if approve {
            "/api/telegram/pending-pairs/approve"
        } else {
            "/api/telegram/pending-pairs/decline"
        };
        let body = json!({ "id": id });
        tokio::spawn(async move {
            let _ = agent.web(path, Some(body)).await;
        });
    }

    /// Fetches a file from the thread's folder and hands it to the chat's adapter, off the hub's
    /// loop (a large file must not hold the conversation up).
    fn send_file(&self, chat: &str, thread: &str, name: &str) {
        let Some(adapter) = self.adapters.get(adapter_of(chat)).cloned() else { return };
        let (agent, chat, thread, name) = (self.agent_for(chat).clone(), chat.to_string(), thread.to_string(), name.to_string());
        tokio::spawn(async move {
            match agent.made_file(&thread, &name).await {
                Ok(bytes) => {
                    let _ = adapter.send(Outbound::File { chat, name, bytes });
                }
                Err(err) => {
                    let _ = adapter.send(Outbound::Notice { chat, text: format!("I couldn't send {name}: {err}") });
                }
            }
        });
    }

    /// Each running turn against its bounds: told to answer now, then interrupted (limits.rs).
    fn check_limits(&mut self) {
        let limits = Limits {
            grace_ms: self.config.grace.as_millis() as u64,
            final_ms: self.config.final_budget.as_millis() as u64,
            ..Limits::from_settings(&self.config.settings)
        };
        let now = now_ms();
        let mut actions = Vec::new();
        for (thread, turn) in self.turns.iter_mut() {
            let Some(turn_id) = turn.id.clone() else { continue };
            let limits = Limits { answer_ms: adapter_answer_ms(&self.config, adapter_of(&turn.chat), limits.answer_ms), ..limits };
            match turn.watch.check(now, &limits) {
                Some(Verdict::Steer(text)) => actions.push((turn.chat.clone(), thread.clone(), turn_id, Some(text), None)),
                Some(Verdict::Interrupt(reason)) => {
                    turn.limit_reason = Some(reason.clone());
                    let notice = (!turn.watch.final_turn).then(|| limits::interrupted_notice(&reason));
                    actions.push((turn.chat.clone(), thread.clone(), turn_id, None, notice));
                }
                None => {}
            }
        }
        for (chat, thread, turn_id, steer, notice) in actions {
            let agent = self.agent_for(&chat);
            match steer {
                Some(text) => {
                    tokio::spawn(async move {
                        let _ = agent.request("turn/steer", json!({ "threadId": thread, "input": text_input(&text), "expectedTurnId": turn_id })).await;
                    });
                }
                None => {
                    if let Some(line) = notice {
                        self.notice(&chat, line);
                    }
                    tokio::spawn(async move {
                        let _ = agent.request("turn/interrupt", json!({ "threadId": thread, "turnId": turn_id })).await;
                    });
                }
            }
        }
    }

    /// After a turn's answer: its approvals close, and messages that waited start the next turn.
    async fn after_turn(&mut self, chat: &str, thread: &str) {
        let chat = chat.to_string();
        self.answers_threads.remove(thread);
        // Approvals of a finished turn can no longer be answered.
        self.drop_tool_questions(thread, "The turn ended; nothing was changed.");
        let stale: Vec<String> = self.approvals.iter().filter(|(_, p)| p.local.is_none() && p.thread == thread).map(|(id, _)| id.clone()).collect();
        for id in stale {
            if let Some(pending) = self.approvals.remove(&id) {
                self.close(pending.chat, id, "The turn ended.");
            }
        }
        // The next waiting group message starts its own turn, as its sender is now; one the group
        // no longer allows is dropped, and a turn that fails to start does not strand the rest.
        while let Some((group, sender, input)) = self.group_queue.get_mut(thread).and_then(std::collections::VecDeque::pop_front) {
            let groups = Groups::load(&self.config.dir);
            if !groups.folder(&group).is_some_and(|folder| crate::groups::bound_thread(&self.config.dir, &group, folder, thread)) {
                continue;
            }
            let role = self.task_role(&group, &sender);
            if role != Role::Member {
                continue;
            }
            // The air gap and the thread's own level are read again now, not when the message
            // waited: an off-node messenger starts nothing at `/airgapped on`, and nothing
            // when the web server does not say (SIGNAL §11, fail closed).
            if off_node(adapter_of(&group)) {
                if (self.airgap)() {
                    self.airgapped = true;
                    self.notice(&group, airgap_pause(adapter_of(&group)));
                    continue;
                }
                self.airgapped = false;
                match self.thread_sealed(thread).await {
                    Some(false) => {}
                    Some(true) => {
                        if let Some(entry) = self.threads.chats.get_mut(&group) {
                            entry.current = None;
                        }
                        self.save_threads(Some(&group));
                        let name = messenger_name(adapter_of(&group));
                        self.notice(&group, format!("This thread is air-gapped (/airgapped on in Ragon), so it isn't used from {name}; a waiting message was not sent. The next one starts a new thread."));
                        continue;
                    }
                    None => {
                        self.notice(&group, "Ragon's web server did not say whether this thread is air-gapped, so a waiting message was not sent.");
                        continue;
                    }
                }
            }
            self.start_group_turn(&group, thread, role, &sender, input).await;
            if self.turns.contains_key(thread) {
                return;
            }
        }
        if let Some(queued) = self.queued.remove(thread)
            && !queued.is_empty()
        {
            self.start_turn(&chat, thread, merged(queued)).await;
        }
    }

    /// A new connection: subscriptions are gone. Resubscribe to running turns and deliver any
    /// that ended while the bridge was away.
    async fn reconnected(&mut self) {
        self.subscribed.clear();
        // A stranger's turn does not outlive its connection: its link cannot resume or read a thread back.
        for thread in std::mem::take(&mut self.answers_threads) {
            if let Some(turn) = self.turns.remove(&thread) {
                self.send(Outbound::TurnEnded { chat: turn.chat.clone() });
                self.notice(&turn.chat, "That answer was cut off; ask again.");
            }
        }
        let running: Vec<String> = self.turns.keys().cloned().collect();
        for thread in running {
            // Each thread on its chat's own link: the owner's link resumes only the owner's chats.
            let agent = self.agent_for_thread(&thread);
            if agent.request("thread/resume", json!({ "threadId": thread })).await.is_ok() {
                self.subscribed.insert(thread.clone());
            }
            let listed = agent.request("thread/turns/list", json!({ "threadId": thread, "limit": 1, "sortDirection": "desc" })).await;
            if let Ok(listed) = listed
                && let Some(last) = listed.pointer("/data/0")
                && last.get("status").and_then(Value::as_str).is_some_and(|status| status != "inProgress")
            {
                let last = last.clone();
                self.finish(&thread, &last).await;
            }
        }
    }

    fn server_request(&mut self, id: Value, method: &str, params: Value) {
        let thread = params.get("threadId").and_then(Value::as_str).unwrap_or_default().to_string();
        // Only the threads this bridge is answering on; another client answers the rest.
        let Some(chat) = self.turns.get(&thread).map(|t| t.chat.clone()) else { return };
        // A stranger's turn asks no one and answers nothing: its link refuses every answer, so the
        // turn is interrupted instead of left waiting (approvalPolicy `never` should not ask).
        if self.answers_threads.contains(&thread) {
            if let (Some(link), Some(turn)) = (self.answers.clone(), self.turns.get(&thread).and_then(|t| t.id.clone())) {
                tokio::spawn(async move {
                    let _ = link.request("turn/interrupt", json!({ "threadId": thread, "turnId": turn })).await;
                });
            }
            return;
        }
        // A group's turn asks only for what a member of the group may answer (GR-7): a command or a
        // file change, and more permissions for the owner alone. Anything else, a turn that is not a
        // member's, or a group with no folder, is declined, so nothing runs for a stranger. This guard
        // stays BEFORE the phone tool call below: `item/tool/call` is never askable here, so a tool call
        // on a group's thread gets a tool result and never reaches the owner's YES question.
        let groups = Groups::load(&self.config.dir);
        let in_group = groups.is_allowed(&chat);
        let askable = matches!(method, "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" | "item/permissions/requestApproval");
        let member_turn = self.turns.get(&thread).is_some_and(|t| t.role == Some(Role::Member)) && groups.folder(&chat).is_some_and(|folder| crate::groups::bound_thread(&self.config.dir, &chat, folder, &thread));
        // A request that names a place outside the group's folder is declined, never shown (GR-6).
        let strays = in_group
            && ["cwd", "grantRoot"].iter().any(|key| params.get(*key).is_some_and(|v| v.as_str().is_none_or(|path| !inside_folder(groups.folder(&chat).unwrap_or_default(), path))));
        if strays || (in_group && !(askable && member_turn)) || (!in_group && self.turns.get(&thread).is_some_and(|t| t.role.is_some())) {
            let who = self.turns.get(&thread).and_then(|t| t.sender.clone()).unwrap_or_default();
            crate::grouplog::refusal(&self.config.dir, (self.clock)(), &chat, &who, "capability-refused");
            let payload = match method {
                "item/permissions/requestApproval" => json!({ "permissions": {}, "scope": "turn" }),
                "item/tool/requestUserInput" => json!({ "answers": {} }),
                // A tool call wants a tool result, not an approval decision.
                "item/tool/call" => tool_result(false, "That tool is not available in a group."),
                _ => json!({ "decision": "decline" }),
            };
            self.agent.respond(id, payload);
            return;
        }
        if method == "item/tool/call" {
            self.tool_call(id, &chat, &params);
            return;
        }
        let (text, options, replies, free_text) = match method {
            "item/commandExecution/requestApproval" => {
                let mut text = "Ragon wants to run a command".to_string();
                if let Some(command) = params.get("command").and_then(Value::as_str) {
                    text.push_str(&format!(":\n```\n{}\n```", cut(command, 1000)));
                }
                if let Some(reason) = params.get("reason").and_then(Value::as_str) {
                    text.push_str(&format!("\nWhy: {}", cut(reason, 300)));
                }
                if let Some(cwd) = params.get("cwd").and_then(Value::as_str) {
                    text.push_str(&format!("\nIn: {cwd}"));
                }
                (text, vec!["Approve once".to_string(), "Decline".to_string()], vec![Reply::Approve, Reply::Decline], false)
            }
            "item/fileChange/requestApproval" => {
                let mut text = "Ragon wants to change files".to_string();
                if let Some(reason) = params.get("reason").and_then(Value::as_str) {
                    text.push_str(&format!(": {}", cut(reason, 500)));
                }
                if let Some(root) = params.get("grantRoot").and_then(Value::as_str) {
                    text.push_str(&format!("\nUnder: {root}"));
                }
                (text, vec!["Approve once".to_string(), "Decline".to_string()], vec![Reply::Approve, Reply::Decline], false)
            }
            "item/permissions/requestApproval" => {
                let mut text = "Ragon asks for more permissions".to_string();
                if let Some(reason) = params.get("reason").and_then(Value::as_str) {
                    text.push_str(&format!(": {}", cut(reason, 500)));
                }
                text.push_str(&format!("\n{}", cut(&params.get("permissions").cloned().unwrap_or(Value::Null).to_string(), 600)));
                (text, vec!["Approve for this answer".to_string(), "Decline".to_string()], vec![Reply::Approve, Reply::Decline], false)
            }
            "item/tool/requestUserInput" => {
                let questions = params.get("questions").and_then(Value::as_array).cloned().unwrap_or_default();
                let secret = questions.iter().any(|q| q.get("isSecret") == Some(&Value::Bool(true)));
                if questions.len() != 1 || secret {
                    self.agent_for(&chat).respond(id, json!({ "answers": {} }));
                    self.notice(
                        &chat,
                        if secret {
                            "Ragon asked for something secret. A secret typed here stays in the chat's history, so answer it at a computer."
                        } else {
                            "Ragon asked several questions at once; answer them at a computer."
                        },
                    );
                    return;
                }
                let question = &questions[0];
                let mut text = question.get("header").and_then(Value::as_str).unwrap_or_default().to_string();
                let body = question.get("question").and_then(Value::as_str).unwrap_or_default();
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(body);
                let labels: Vec<String> = question
                    .get("options")
                    .and_then(Value::as_array)
                    .map(|options| options.iter().filter_map(|o| o.get("label").and_then(Value::as_str).map(str::to_string)).collect())
                    .unwrap_or_default();
                if labels.is_empty() {
                    text.push_str("\n(Reply with your answer.)");
                    (text, vec!["Decline".to_string()], vec![Reply::Decline], true)
                } else {
                    let mut options = labels.clone();
                    options.push("Decline".to_string());
                    let mut replies: Vec<Reply> = labels.into_iter().map(Reply::Answer).collect();
                    replies.push(Reply::Decline);
                    (text, options, replies, false)
                }
            }
            _ => return,
        };
        let mut text = text;
        if in_group {
            text.push_str(if method == "item/permissions/requestApproval" { "\nOnly the owner can answer this." } else { "\nOnly the owner or a named member can answer this." });
        }
        self.next_approval += 1;
        // An unguessable id: a callback naming one the hub never issued is ignored (MOONSHOT §3.2).
        let approval = ragon_web_server::auth::random_hex(8);
        self.approvals.insert(
            approval.clone(),
            Pending {
                group_folder: groups.folder(&chat).map(str::to_owned),
                local: None,
                chat: chat.clone(),
                thread,
                request: id,
                method: method.to_string(),
                params,
                replies,
                free_text,
                deadline: Instant::now() + self.config.approval_timeout,
                seq: self.next_approval,
            },
        );
        self.send(Outbound::Approval { chat, id: approval, text, options });
    }

    fn payload(pending: &Pending, reply: &Reply) -> Value {
        match (pending.method.as_str(), reply) {
            ("item/permissions/requestApproval", Reply::Approve) => {
                json!({ "permissions": pending.params.get("permissions").cloned().unwrap_or_else(|| json!({})), "scope": "turn" })
            }
            ("item/permissions/requestApproval", _) => json!({ "permissions": {}, "scope": "turn" }),
            ("item/tool/requestUserInput", Reply::Answer(answer)) => {
                let question = pending.params.pointer("/questions/0/id").and_then(Value::as_str).unwrap_or_default();
                json!({ "answers": { question: { "answers": [answer] } } })
            }
            ("item/tool/requestUserInput", _) => {
                let question = pending.params.pointer("/questions/0/id").and_then(Value::as_str).unwrap_or_default();
                json!({ "answers": { question: { "answers": [] } } })
            }
            (_, Reply::Approve) => json!({ "decision": "accept" }),
            (_, _) => json!({ "decision": "decline" }),
        }
    }

    fn resolve(&mut self, approval: &str, reply: Reply) {
        let Some(pending) = self.approvals.remove(approval) else { return };
        if let Some(local) = pending.local.clone() {
            let outcome = match (&local, &reply) {
                (Local::SendFile { .. }, Reply::Approve) if off_node(adapter_of(&pending.chat)) && self.airgapped => {
                    "Not sent: the air gap is on."
                }
                (Local::SendFile { thread, name }, Reply::Approve) => {
                    self.send_file(&pending.chat, thread, name);
                    "Sending it."
                }
                (Local::SendFile { .. }, _) => "Not sent; it stays in the thread's folder.",
                (Local::NightAdd { task }, Reply::Answer(repo)) => {
                    self.night_queue(&pending.chat, repo, task);
                    "Queueing it."
                }
                (Local::NightAdd { .. }, _) => "Not queued.",
                (Local::AutoWrite { method, path, body, done }, Reply::Approve) => {
                    self.auto_write(&pending.chat, method, path, body.clone(), done, pending.request.clone());
                    "Sending it."
                }
                (Local::AutoWrite { .. }, _) => {
                    self.tool_answer(&pending, false, "The owner said no; nothing was changed.");
                    "Not changed."
                }
                (Local::LaunchPair { id }, Reply::Approve) => {
                    self.launch_pair_decide(id, true);
                    "Approved."
                }
                (Local::LaunchPair { id }, _) => {
                    self.launch_pair_decide(id, false);
                    "Declined."
                }
                (Local::RepoConfirm { .. }, Reply::Approve) if off_node(adapter_of(&pending.chat)) && self.airgapped => {
                    "Not sent: the air gap is on."
                }
                (Local::RepoConfirm { action, thread, confirm, repo, notified }, Reply::Approve) => {
                    self.repo_confirmed(&pending.chat, *action, thread, confirm, repo, *notified);
                    if *action == RefusedAction::Merge { "Merging." } else { "Pushing." }
                }
                (Local::RepoConfirm { .. }, _) => "Cancelled.",
                (Local::AutoOp { op }, Reply::Approve) => {
                    if let Some(folder) = pending.group_folder.clone() { self.auto_confirmed(&pending.chat, op.clone(), folder); }
                    "Doing it."
                }
                (Local::AutoOp { .. }, _) => "Not done.",
            };
            self.close(pending.chat, approval.to_string(), outcome);
            return;
        }
        let payload = Self::payload(&pending, &reply);
        self.agent_for(&pending.chat).respond(pending.request.clone(), payload);
        let outcome = match &reply {
            Reply::Approve => "Approved.".to_string(),
            Reply::Decline => "Declined.".to_string(),
            Reply::Answer(answer) => format!("Answered: {}", cut(answer, 100)),
        };
        self.close(pending.chat, approval.to_string(), &outcome);
    }

    /// Whether `sender` may answer `approval` in a group (GR-7, GR-8): the owner or a named member of
    /// a group that still has its folder, and only the owner for more permissions. Else the one line
    /// saying who may.
    fn may_answer(&self, chat: &str, sender: &str, approval: &str) -> Result<(), &'static str> {
        if self.task_role(chat, sender) != Role::Member {
            return Err(WHO_MAY_APPROVE);
        }
        let current = Groups::load(&self.config.dir);
        let requested = self.approvals.get(approval).and_then(|pending| pending.group_folder.as_deref());
        if requested.is_none() || requested != current.folder(chat) {
            return Err("The group's folder changed. Request a new confirmation.");
        }
        let owner_only = self.approvals.get(approval).is_some_and(|p| p.method == "item/permissions/requestApproval");
        if owner_only && !self.is_owner(chat, sender) {
            return Err("Only the owner can approve more permissions.");
        }
        Ok(())
    }

    /// Tells a refused answerer the one line, once per approval.
    fn refuse_answer(&mut self, chat: &str, sender: &str, approval: &str, line: &str) {
        if self.refusal_told.len() >= 512 {
            self.refusal_told.clear();
        }
        if self.refusal_told.insert((approval.to_string(), sender.to_string())) {
            self.notice(chat, line);
        }
    }

    /// A tap on an approval in a group (GR-7): the nonce must be one asked in this group, and the
    /// sender's role is read now.
    fn group_answer(&mut self, chat: &str, sender: &str, approval: &str, choice: usize) {
        if !Groups::load(&self.config.dir).is_allowed(chat) {
            return;
        }
        let Some(pending) = self.approvals.get(approval) else {
            if self.closed.iter().any(|closed| closed == approval) {
                self.notice(chat, "That request is no longer open.");
            }
            return;
        };
        if pending.chat != chat {
            return;
        }
        let Some(reply) = pending.replies.get(choice).cloned() else { return };
        match self.may_answer(chat, sender, approval) {
            Ok(()) => self.resolve(approval, reply),
            Err(line) => self.refuse_answer(chat, sender, approval, line),
        }
    }

    /// A typed `yes`/`no` in a group while an approval is open there (GR-7). True when the message
    /// was an answer to it, counted for a member and refused with one line for anyone else.
    fn group_text_answer(&mut self, chat: &str, sender: &str, text: &str) -> bool {
        let Some((approval, replies)) = self
            .approvals
            .iter()
            .filter(|(_, p)| p.chat == chat && !p.free_text)
            .max_by_key(|(_, p)| p.seq)
            .map(|(id, p)| (id.clone(), p.replies.clone()))
        else {
            return false;
        };
        let Some(choice) = text_choice(text, replies.len()) else { return false };
        match self.may_answer(chat, sender, &approval) {
            Ok(()) => self.resolve(&approval, replies[choice].clone()),
            Err(line) => self.refuse_answer(chat, sender, &approval, line),
        }
        true
    }

    /// A command from a named member or the owner in a group (GR-8): `/night add` and the
    /// automations of the group's folder, each after a confirmation reply; `/stop`; nothing else.
    async fn group_command(&mut self, chat: &str, text: &str, folder: &str) {
        let mut words = text.split_whitespace();
        let name = words.next().unwrap_or_default().split('@').next().unwrap_or_default().to_ascii_lowercase();
        let rest = text.split_once(char::is_whitespace).map_or("", |(_, rest)| rest).trim().to_string();
        match name.as_str() {
            "/stop" => self.stop(chat).await,
            "/night" => match rest.split_once(char::is_whitespace).map(|(verb, task)| (verb, task.trim())) {
                Some(("add", task)) if !task.is_empty() => {
                    let preview = cut(task, 400);
                    let base = std::path::Path::new(folder).file_name().map_or_else(|| "the group's folder".to_string(), |n| n.to_string_lossy().into_owned());
                    let text = format!("Queue this for Night Shift tonight, in {base}? Only the owner or a named member can confirm.\n\n{preview}");
                    let replies = vec![Reply::Answer(folder.to_string()), Reply::Decline];
                    self.group_confirm(chat, folder, Local::NightAdd { task: task.to_string() }, "local/nightAdd", text, vec!["Queue it".to_string(), "Cancel".to_string()], replies);
                }
                _ => self.notice(chat, "/night add <task> queues a task for Night Shift tonight, in this group's folder."),
            },
            "/auto" => match parse_auto_op(&rest) {
                Ok(op @ (AutoOp::Pause(_) | AutoOp::Resume(_) | AutoOp::Run(_))) => self.group_auto(chat, op, folder).await,
                Ok(_) => self.notice(chat, "A group can pause, resume or run an automation of its folder; the list is shown at a computer."),
                Err(help) => self.notice(chat, help),
            },
            _ => self.notice(chat, "That command is not available in a group."),
        }
    }

    /// An automation of the group's folder (its `cwds` name it), after a confirmation (GR-8).
    async fn group_auto(&mut self, chat: &str, op: AutoOp, folder: &str) {
        let (AutoOp::Pause(id) | AutoOp::Resume(id) | AutoOp::Run(id)) = &op else { return };
        let listed = match self.agent_for(chat).web("/api/automations", None).await {
            Ok(value) => value,
            Err(err) => {
                self.notice(chat, format!("Scheduled automations could not be read: {err}"));
                return;
            }
        };
        let in_folder = automation_in_folder(&listed, id, folder);
        if !in_folder {
            self.notice(chat, format!("No automation \"{id}\" belongs to this group's folder."));
            return;
        }
        let text = format!("{} automation {id}? Only the owner or a named member can confirm.", match &op {
            AutoOp::Pause(_) => "Pause",
            AutoOp::Resume(_) => "Resume",
            _ => "Run",
        });
        self.group_confirm(chat, folder, Local::AutoOp { op }, "local/autoOp", text, vec!["Yes".to_string(), "Cancel".to_string()], vec![Reply::Approve, Reply::Decline]);
    }

    /// The confirmation reply a group's queued task or automation waits for (GR-8, owner answer
    /// Q38): the bridge's own question, answered by a press or a reply of a member only.
    fn group_confirm(&mut self, chat: &str, folder: &str, local: Local, method: &str, text: String, options: Vec<String>, replies: Vec<Reply>) {
        self.next_approval += 1;
        let id = ragon_web_server::auth::random_hex(8);
        let thread = self.current(chat).unwrap_or_default();
        self.approvals.insert(
            id.clone(),
            Pending {
                group_folder: Some(folder.to_owned()),
                local: Some(local),
                chat: chat.to_string(),
                thread,
                request: Value::Null,
                method: method.to_string(),
                params: Value::Null,
                replies,
                free_text: false,
                deadline: Instant::now() + self.config.approval_timeout,
                seq: self.next_approval,
            },
        );
        self.send(Outbound::Approval { chat: chat.to_string(), id, text, options });
    }

    fn answer(&mut self, chat: &str, approval: &str, choice: usize) {
        let Some(pending) = self.approvals.get(approval) else {
            if self.closed.iter().any(|closed| closed == approval) {
                self.notice(chat, "That request is no longer open.");
            }
            return;
        };
        let same_chat = match pending.local {
            Some(Local::LaunchPair { .. }) => base_of(&pending.chat) == base_of(chat),
            _ => pending.chat == chat,
        };
        if !same_chat {
            return;
        }
        let Some(reply) = pending.replies.get(choice).cloned() else { return };
        self.resolve(approval, reply);
    }

    /// `yes`/`no`/a number/free text, when the chat has an open approval. Returns true when the
    /// message was taken as the answer. `Local::LaunchPair` is answered only by the inline button's
    /// callback nonce, never by chat text (CHAT_REPOS §12.1 G2).
    fn answer_by_text(&mut self, chat: &str, text: &str) -> bool {
        let Some((approval, pending)) = self
            .approvals
            .iter()
            .filter(|(_, p)| p.chat == chat && !matches!(p.local, Some(Local::LaunchPair { .. })))
            .max_by_key(|(_, p)| p.seq)
        else {
            return false;
        };
        let approval = approval.clone();
        let word = text.trim().to_ascii_lowercase();
        if pending.free_text && !word.starts_with('/') {
            let reply = if matches!(word.as_str(), "no" | "decline") { Reply::Decline } else { Reply::Answer(text.trim().to_string()) };
            self.resolve(&approval, reply);
            return true;
        }
        let decline = pending.replies.len() - 1;
        let choice = match word.as_str() {
            "yes" | "y" | "approve" | "ok" | "✅" if pending.replies.len() == 2 => Some(0),
            "no" | "n" | "decline" | "❌" => Some(decline),
            number => number.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).filter(|n| *n < pending.replies.len()),
        };
        match choice {
            Some(choice) => {
                let reply = pending.replies[choice].clone();
                self.resolve(&approval, reply);
                true
            }
            None => false,
        }
    }

    pub fn on_tick(&mut self) {
        let now = Instant::now();
        let at = (self.clock)();
        self.retention.tick(&self.config.dir, at);
        self.limiter.sweep(at);
        if let Some(log) = &self.message_log {
            let seconds = crate::store::now_secs();
            log.purge_in_background(seconds);
        }
        self.check_limits();
        if now.duration_since(self.airgap_read) >= self.config.airgap_interval {
            self.airgapped = (self.airgap)();
            self.airgap_read = now;
            if let Some(file) = &self.config.settings_file {
                self.config.settings = ChatSettings::load_from(Some(file));
            }
        }
        let mut drafts = Vec::new();
        for turn in self.turns.values_mut() {
            let since = now.duration_since(turn.last_draft);
            if (turn.dirty && since >= self.config.draft_interval) || since >= self.config.draft_refresh {
                turn.dirty = false;
                turn.last_draft = now;
                drafts.push(Outbound::Draft { chat: turn.chat.clone(), text: turn.draft() });
            }
        }
        for draft in drafts {
            self.send(draft);
        }
        let expired: Vec<String> = self.approvals.iter().filter(|(_, p)| p.deadline <= now).map(|(id, _)| id.clone()).collect();
        for approval in expired {
            if let Some(pending) = self.approvals.remove(&approval) {
                if let Some(local) = &pending.local {
                    let outcome = match local {
                        Local::SendFile { .. } => "No answer in time; the file stays in the thread's folder.",
                        Local::NightAdd { .. } => "No answer in time; not queued.",
                        Local::AutoWrite { .. } => {
                            self.tool_answer(&pending, false, "The owner did not answer in time; nothing was changed.");
                            "No answer in time; the automation is unchanged."
                        }
                        Local::LaunchPair { id } => {
                            self.launch_pair_decide(id, false);
                            "Declined: no answer in time."
                        }
                        Local::RepoConfirm { .. } => "No answer in time; nothing was sent.",
                        Local::AutoOp { .. } => "No answer in time; not done.",
                    };
                    self.close(pending.chat, approval, outcome);
                    continue;
                }
                self.agent_for(&pending.chat).respond(pending.request.clone(), Self::payload(&pending, &Reply::Decline));
                self.close(pending.chat, approval, "Declined: no answer in time.");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(items: &[(&str, &str, Option<&str>)]) -> Turn {
        Turn {
            chat: "telegram:1".to_string(),
            id: None,
            items: items.iter().map(|(id, text, phase)| (id.to_string(), text.to_string(), phase.map(str::to_string))).collect(),
            error: None,
            dirty: false,
            last_draft: Instant::now(),
            watch: Watch::new(0),
            limit_reason: None,
            started_ms: 0,
            role: None,
            changes: Vec::new(),
                changes_overflow: false,
            sender: None,
        }
    }

    fn pending(method: &str, params: Value) -> Pending {
        Pending {
            group_folder: None,
            chat: "telegram:1".to_string(),
            thread: "t1".to_string(),
            request: Value::Null,
            method: method.to_string(),
            params,
            replies: Vec::new(),
            free_text: false,
            deadline: Instant::now(),
            seq: 0,
            local: None,
        }
    }

    #[test]
    fn every_outbound_message_names_its_chat() {
        let chat = || "matrix:!room".to_string();
        let messages = [
            Outbound::Draft { chat: chat(), text: String::new() },
            Outbound::Message { chat: chat(), markdown: String::new() },
            Outbound::Notice { chat: chat(), text: String::new() },
            Outbound::RepoTypedRefusal { chat: chat(), repo: RepoName::parse("owner/repo").unwrap() },
            Outbound::Approval { chat: chat(), id: String::new(), text: String::new(), options: Vec::new() },
            Outbound::ApprovalClosed { chat: chat(), id: String::new(), outcome: String::new() },
            Outbound::ThreadNamed { chat: chat(), name: String::new() },
            Outbound::File { chat: chat(), name: String::new(), bytes: Vec::new() },
            Outbound::TurnEnded { chat: chat() },
        ];
        for message in &messages {
            assert_eq!(message.chat(), "matrix:!room");
        }
    }

    #[test]
    fn a_chat_key_says_its_adapter_and_whether_it_leaves_the_machine() {
        assert_eq!(adapter_of("telegram:5/7"), "telegram");
        assert_eq!(adapter_of("matrix:!room:server"), "matrix");
        assert_eq!(adapter_of("bare"), "bare");
        assert!(off_node("telegram") && off_node("discord") && off_node("kakao"));
        assert!(off_node("telegram") && off_node("discord") && off_node("wechat") && off_node("wecom"));
        assert!(pushable("telegram") && pushable("matrix") && !pushable("wechat") && !pushable("wecom"));
        assert!(!off_node("matrix") && !off_node("signal") && !off_node(""));
        assert!(airgap_pause("discord").contains("so Discord is paused"));
        assert!(airgap_pause("telegram").contains("so Telegram is paused"));
        assert!(airgap_pause("kakao").contains("so KakaoTalk is paused"));
    }

    #[test]
    fn an_adapter_can_tighten_the_answer_bound_never_loosen_it() {
        let mut config = HubConfig::new(PathBuf::from("/nonexistent"));
        assert_eq!(adapter_answer_ms(&config, "kakao", Some(180_000)), Some(180_000));
        config.adapter_answer.insert("kakao".to_string(), Duration::from_secs(150));
        assert_eq!(adapter_answer_ms(&config, "kakao", Some(180_000)), Some(150_000));
        assert_eq!(adapter_answer_ms(&config, "kakao", Some(60_000)), Some(60_000), "a shorter shared bound stays");
        assert_eq!(adapter_answer_ms(&config, "kakao", None), Some(150_000));
        assert_eq!(adapter_answer_ms(&config, "telegram", Some(180_000)), Some(180_000));
    }

    #[test]
    fn only_a_telegram_key_has_a_topic() {
        assert_eq!(topic_of("telegram:5/7"), Some("7"));
        assert_eq!(topic_of("telegram:5"), None);
        assert_eq!(topic_of("telegram:5/"), None);
        assert_eq!(topic_of("discord:5/7"), None);
        assert_eq!(topic_of("matrix:!a/b"), None);
        assert_eq!(base_of("telegram:5/7"), "telegram:5");
        assert_eq!(base_of("telegram:5"), "telegram:5");
        // A slash in another adapter's key is part of its id.
        assert_eq!(base_of("matrix:!a/b"), "matrix:!a/b");
    }

    #[test]
    fn a_query_parameter_keeps_only_unreserved_bytes() {
        assert_eq!(query_escape("Az09-_.~"), "Az09-_.~");
        assert_eq!(query_escape("telegram:-5/7"), "telegram%3A-5%2F7");
        assert_eq!(query_escape("a b&c=d"), "a%20b%26c%3Dd");
        assert_eq!(query_escape("é"), "%C3%A9");
        assert_eq!(query_escape(""), "");
    }

    #[test]
    fn a_thread_id_is_short_and_plain() {
        assert!(valid_thread("abc-DEF_123"));
        assert!(valid_thread(&"a".repeat(64)));
        assert!(!valid_thread(""));
        assert!(!valid_thread(&"a".repeat(65)));
        for thread in ["a/b", "../a", "a b", "a.b", "é"] {
            assert!(!valid_thread(thread), "{thread}");
        }
    }

    #[test]
    fn a_night_task_carries_the_exchange_it_was_asked_after() {
        assert_eq!(with_context("  fix it \n", None), "fix it");
        let both = with_context("fix it", Some(&(" why? ".to_string(), " because ".to_string())));
        assert_eq!(both, "fix it\n\nContext, from the phone conversation this was asked in:\n\nQuestion: why?\n\nAnswer: because");
        let blank = with_context("fix it", Some(&("  ".to_string(), "because".to_string())));
        assert!(!blank.contains("Question:") && blank.ends_with("Answer: because"));

        let long = with_context("t", Some(&("q".repeat(1_501), "a".repeat(3_001))));
        assert!(long.contains(&format!("Question: {}…\n", "q".repeat(1_500))));
        assert!(long.ends_with(&format!("Answer: {}…", "a".repeat(3_000))));
    }

    #[test]
    fn the_night_queue_is_lines_for_a_phone() {
        assert!(night_status_text(&json!({ "tasks": [] })).contains("queue is empty"));
        assert!(night_status_text(&json!({})).contains("queue is empty"));
        let tasks = json!({ "tasks": [
            { "id": "n1", "status": "queued", "repo": "ragon", "task": "fix it" },
            { "id": "n2", "status": "done" },
        ] });
        assert_eq!(night_status_text(&tasks), "Night Shift:\n• n1 — queued [ragon] fix it\n• n2 — done [] ");
    }

    #[test]
    fn a_file_size_rounds_up_to_a_whole_kilobyte() {
        assert_eq!(file_limit("telegram"), 50 * 1024 * 1024);
        assert_eq!(file_limit("matrix"), 20 * 1024 * 1024);
        assert_eq!(file_limit("discord"), 20 * 1024 * 1024);
        assert_eq!(size(0), "1 KB");
        assert_eq!(size(1024), "1 KB");
        assert_eq!(size(1025), "2 KB");
        assert_eq!(size(1024 * 1024 - 1), "1024 KB");
        assert_eq!(size(1024 * 1024), "1.0 MB");
        assert_eq!(size(3 * 1024 * 1024 + 512 * 1024), "3.5 MB");
    }

    #[test]
    fn queued_inputs_become_one_turn_with_the_images_last() {
        assert_eq!(text_input("hi"), json!([{ "type": "text", "text": "hi", "text_elements": [] }]));
        let image = json!({ "type": "localImage", "path": "/tmp/a.png" });
        let input = merged(vec![text_input("one"), json!([image.clone()]), text_input("  "), text_input("two"), json!("not a list")]);
        assert_eq!(input, json!([{ "type": "text", "text": "one\n\ntwo", "text_elements": [] }, image]));
        assert_eq!(merged(vec![text_input(" ")]), json!([]));
        assert_eq!(merged(Vec::new()), json!([]));
    }

    #[test]
    fn durations_and_names_stay_short() {
        for (ms, text) in [(0, "0s"), (45_000, "45s"), (59_999, "59s"), (60_000, "1m00s"), (130_000, "2m10s"), (3_600_000, "1h00m"), (57_660_000, "16h01m")] {
            assert_eq!(duration(ms), text);
        }
        assert_eq!(cut("héllo", 5), "héllo");
        assert_eq!(cut("héllo", 2), "hé…");
        assert_eq!(thread_name("\n  \n  First line  \nsecond"), "First line");
        assert_eq!(thread_name(""), "");
        assert_eq!(thread_name(&"n".repeat(61)), format!("{}…", "n".repeat(60)));
    }

    #[test]
    fn a_draft_is_every_message_so_far() {
        let mut turn = turn(&[]);
        assert_eq!(turn.draft(), "");
        turn.delta("i1", " Hello");
        assert!(turn.dirty);
        turn.delta("i1", " world ");
        turn.delta("i2", "  ");
        turn.delta("i3", "More");
        assert_eq!(turn.draft(), "Hello world\n\nMore");
    }

    #[test]
    fn a_completed_item_replaces_what_its_deltas_said() {
        let mut turn = turn(&[]);
        turn.completed_item(&json!({ "text": "no id" }));
        assert!(turn.items.is_empty() && !turn.dirty);

        turn.delta("i1", "partial");
        turn.dirty = false;
        turn.completed_item(&json!({ "id": "i1", "text": "whole", "phase": "commentary" }));
        turn.completed_item(&json!({ "id": "i2", "text": "next" }));
        assert!(turn.dirty);
        assert_eq!(turn.items, [("i1".to_string(), "whole".to_string(), Some("commentary".to_string())), ("i2".to_string(), "next".to_string(), None)]);
    }

    #[test]
    fn the_answer_is_the_final_items_or_the_last_message() {
        assert_eq!(turn(&[]).answer(), "");
        assert_eq!(turn(&[("1", "first", None), ("2", "last", None), ("3", "  ", None)]).answer(), "last");
        assert_eq!(turn(&[("1", "one", Some("final_answer")), ("2", "between", None), ("3", "two", Some("final_answer"))]).answer(), "one\n\ntwo");
    }

    #[test]
    fn a_short_last_word_brings_the_answer_it_points_at() {
        let long = "a".repeat(EARLIER_ANSWER);
        let longer = "b".repeat(EARLIER_ANSWER + 1);
        let pointer = "The answer above stands.";
        assert_eq!(turn(&[("1", &long, None), ("2", &longer, None), ("3", pointer, None)]).answer(), format!("{longer}\n\n{pointer}"));

        // Never commentary, and never a message too short to be an answer.
        assert_eq!(turn(&[("1", &long, Some("commentary")), ("2", pointer, None)]).answer(), pointer);
        let short = "a".repeat(EARLIER_ANSWER - 1);
        assert_eq!(turn(&[("1", &short, None), ("2", pointer, None)]).answer(), pointer);

        // A last word that is an answer in itself stands alone.
        let substantive = "c".repeat(SUBSTANTIVE);
        assert_eq!(turn(&[("1", &long, None), ("2", &substantive, None)]).answer(), substantive);
    }

    #[test]
    fn an_approval_is_answered_in_the_shape_its_method_asks() {
        let command = pending("item/commandExecution/requestApproval", json!({}));
        assert_eq!(Hub::payload(&command, &Reply::Approve), json!({ "decision": "accept" }));
        assert_eq!(Hub::payload(&command, &Reply::Decline), json!({ "decision": "decline" }));
    }

    #[test]
    fn a_permission_is_granted_as_asked_or_not_at_all() {
        let asked = json!({ "network": { "enabled": true } });
        let request = pending("item/permissions/requestApproval", json!({ "permissions": asked }));
        assert_eq!(Hub::payload(&request, &Reply::Approve), json!({ "permissions": asked, "scope": "turn" }));
        assert_eq!(Hub::payload(&request, &Reply::Decline), json!({ "permissions": {}, "scope": "turn" }));
        let unnamed = pending("item/permissions/requestApproval", json!({}));
        assert_eq!(Hub::payload(&unnamed, &Reply::Approve), json!({ "permissions": {}, "scope": "turn" }));
    }

    #[test]
    fn a_question_is_answered_under_its_own_id() {
        let question = pending("item/tool/requestUserInput", json!({ "questions": [{ "id": "q1" }, { "id": "q2" }] }));
        assert_eq!(Hub::payload(&question, &Reply::Answer("yes".to_string())), json!({ "answers": { "q1": { "answers": ["yes"] } } }));
        assert_eq!(Hub::payload(&question, &Reply::Decline), json!({ "answers": { "q1": { "answers": [] } } }));
    }

    #[test]
    fn auto_commands_and_report_text_follow_the_spec() {
        assert_eq!(parse_auto_op("list"), Ok(AutoOp::List));
        assert_eq!(parse_auto_op("show daily-1"), Ok(AutoOp::Show("daily-1".to_string())));
        assert_eq!(parse_auto_op("pause daily-1"), Ok(AutoOp::Pause("daily-1".to_string())));
        assert_eq!(parse_auto_op("resume daily-1"), Ok(AutoOp::Resume("daily-1".to_string())));
        assert_eq!(parse_auto_op("run daily-1"), Ok(AutoOp::Run("daily-1".to_string())));
        assert_eq!(parse_auto_op(""), Err(AUTO_USAGE));
        assert_eq!(parse_auto_op("delete daily-1"), Ok(AutoOp::Delete("daily-1".to_string())));
        assert_eq!(parse_auto_op("delete"), Err(AUTO_USAGE));
        assert_eq!(parse_auto_op("remove daily-1"), Err(AUTO_USAGE));
        assert_eq!(
            parse_auto_op("add Morning | FREQ=DAILY;BYHOUR=9 | check the build | /w/app"),
            Ok(AutoOp::Add { name: "Morning".into(), rrule: "FREQ=DAILY;BYHOUR=9".into(), prompt: "check the build".into(), dir: Some("/w/app".into()) })
        );
        assert_eq!(parse_auto_op("add Morning | daily | x"), Err(AUTO_USAGE));
        assert_eq!(parse_auto_op("add Morning | FREQ=DAILY"), Err(AUTO_USAGE));
        assert_eq!(
            parse_auto_op("edit daily-1 prompt look at the logs"),
            Ok(AutoOp::Edit { id: "daily-1".into(), field: "prompt".into(), value: "look at the logs".into() })
        );
        assert_eq!(parse_auto_op("edit daily-1 model gpt"), Err(AUTO_USAGE));
        assert_eq!(parse_auto_op("edit daily-1 prompt"), Err(AUTO_USAGE));
        assert_eq!(parse_auto_op("edit ../x name y"), Err("Invalid automation id."));
        let (method, path, body, text) = auto_write_request(&parse_auto_op("add Morning | FREQ=DAILY | check | /w/app").unwrap()).unwrap();
        assert_eq!((method, path.as_str()), ("POST", "/api/automations"));
        let body = body.unwrap();
        assert_eq!(body["kind"], "cron");
        assert!(body.get("model").is_none() && body.get("sidecar").is_none());
        assert!(text.contains("Morning") && text.contains("FREQ=DAILY") && text.contains("check") && text.contains("/w/app"));
        assert!(auto_write_request(&AutoOp::List).is_none());
        assert_eq!(parse_auto_op("run ../bad"), Err("Invalid automation id."));
        assert_eq!(parse_auto_op("show reports"), Err("Invalid automation id."));
        assert_eq!(parse_auto_op("pause runs"), Err("Invalid automation id."));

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
}
