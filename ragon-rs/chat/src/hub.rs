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
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use ragon_log::shown::{FileChange, field, literal, marked, quoted, visible};
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
type AdapterReady = tokio::sync::oneshot::Sender<()>;
pub(crate) type StartedAdapter = (&'static str, mpsc::UnboundedSender<Outbound>, AdapterReady);

use unicode_segmentation::UnicodeSegmentation;

use crate::agent::Accepted;
use crate::agent::AgentHandle;
use crate::agent::CONNECTED;
use crate::agent::LinkId;
use crate::attachments;
use crate::attachments::Media;
use crate::attachments::Uploaded;
use crate::limits;
use crate::limits::Limits;
use crate::limits::Verdict;
use crate::limits::Watch;
use crate::msglog::Direction;
use crate::offer;
use ragon_web_server::chat_settings::ChatSettings;

use crate::repo_notice::BranchName;
use crate::repo_notice::RefusedAction;
use crate::repo_notice::RepoName;
use crate::repo_notice::RepoNotice;
use crate::repo_notice::RepoNoticeKind;
use crate::groups::Groups;
use crate::groups::Role;
use crate::store::Owed;
use crate::store::ThreadRef;
use crate::store::Threads;

/// The callback a WeCom reply answers and the member whose access it requires.
#[derive(Clone, Debug, PartialEq)]
pub struct WecomRequest {
    pub id: String,
    pub member: String,
}

/// A WeCom group callback stays on the group ingress path, including stops and approval answers.
#[derive(Clone, Debug, PartialEq)]
pub enum WecomGroupInput {
    Text(String),
    Stop,
    Answer { approval: String, choice: usize },
}

/// What an adapter hands the hub, from a paired user only.
#[derive(Clone, Debug, PartialEq)]
pub enum Inbound {
    WecomText { chat: String, request: WecomRequest, text: String },
    WecomAnswer { chat: String, request: WecomRequest, approval: String, choice: usize },
    WecomGroup { chat: String, request: WecomRequest, input: WecomGroupInput },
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
    /// hub decides what the group is allowed and what role the turn has, the owner included. In a
    /// Telegram group `chat` carries the topic it was written in, here and in the two below.
    Group { chat: String, sender: String, tagged: bool, text: String },
    /// The stop control in a group: only the owner and named members may stop its turn.
    GroupStop { chat: String, sender: String },
    /// A button pressed on an approval in a group: `sender` is who pressed it (GR-7).
    GroupAnswer { chat: String, sender: String, approval: String, choice: usize },
    /// The adapter could not show this approval, or not all of it: nobody may answer it here.
    NotShown { chat: String, approval: String },
    /// The adapter is done with the report `id`; `unsent`: what of it to send again.
    ReportDone { id: u64, unsent: Option<String> },
    /// A node-pairing approval includes the messenger's authenticated sender.
    NodePairAnswer { chat: String, identity: String, approval: String, choice: usize },
}

/// The reply where an answer needs the primary and it gave none.
const ACCOUNTS_SILENT: &str = "The accounts server did not answer; try again in a moment.";

// Existing app and agent approvals use shorter hex nonces. The distinct length and
// prefix let adapters retain their existing button protocol.
/// The messengers whose adapters show a node-pairing approval; Signal's bridge has its own.
const NODE_PAIR_KINDS: [&str; 3] = ["telegram", "discord", "matrix"];
const NODE_PAIR_NONCE_PREFIX: &str = "f041";

pub(crate) fn is_node_pair_nonce(nonce: &str) -> bool {
    nonce.len() == 20 && nonce.starts_with(NODE_PAIR_NONCE_PREFIX) && nonce.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Inbound {
    pub(crate) fn answer_from(chat: String, identity: String, approval: String, choice: usize) -> Self {
        if is_node_pair_nonce(&approval) {
            Self::NodePairAnswer { chat, identity, approval, choice }
        } else {
            Self::Answer { chat, approval, choice }
        }
    }
}

/// The way back to the hub for an approval that a renderer could not show: a typed yes would answer it
/// unseen. It does not keep the hub running.
#[derive(Clone, Default)]
pub struct Unshown(Option<tokio::sync::mpsc::WeakUnboundedSender<Inbound>>);

impl Unshown {
    pub fn to(hub: &tokio::sync::mpsc::UnboundedSender<Inbound>) -> Unshown {
        Unshown(Some(hub.downgrade()))
    }

    pub fn tell(&self, chat: &str, approval: &str) {
        eprintln!("ragon chat: a request could not be shown in full; it is declined");
        if let Some(hub) = self.0.as_ref().and_then(tokio::sync::mpsc::WeakUnboundedSender::upgrade) {
            let _ = hub.send(Inbound::NotShown { chat: chat.to_string(), approval: approval.to_string() });
        }
    }

    /// The messenger is done with the report `id`: `unsent` is what it refused for a reason that may
    /// pass, to send again.
    pub fn report_done(&self, id: u64, unsent: Option<String>) {
        if let Some(hub) = self.0.as_ref().and_then(tokio::sync::mpsc::WeakUnboundedSender::upgrade) {
            let _ = hub.send(Inbound::ReportDone { id, unsent });
        }
    }
}

/// What a retired card says at last: where it is shown, its id and the outcome.
type Settled = (String, String, String);

const NOT_TAKEN: &str = "Not sent: Ragon did not take the answer. Ask once more.";

/// `outcome` once `ragon web` took the answer, else why the card cannot say it.
async fn confirmed(sent: tokio::sync::oneshot::Receiver<bool>, outcome: String) -> String {
    match tokio::time::timeout(Duration::from_secs(30), sent).await {
        Ok(Ok(true)) => outcome,
        Ok(_) => NOT_TAKEN.to_string(),
        Err(_) => "Not confirmed: Ragon has not acknowledged the answer.".to_string(),
    }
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
    /// A scheduled report for a messenger that says when it is done with it ([`Inbound::ReportDone`]).
    Report { chat: String, id: u64, markdown: String, scope: ReportScope },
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
    /// A private message carrying a node's comparison code and one approval action.
    NodePairApproval { chat: String, identity: String, id: String, text: String },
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
    pub(crate) fn as_node_pair_button(self) -> Self {
        match self {
            Self::NodePairApproval { chat, id, text, .. } => Self::Approval {
                chat, id, text, options: vec!["Approve".to_string()],
            },
            other => other,
        }
    }

    pub fn chat(&self) -> &str {
        match self {
            Outbound::Draft { chat, .. }
            | Outbound::Message { chat, .. }
            | Outbound::Report { chat, .. }
            | Outbound::Notice { chat, .. }
            | Outbound::RepoNotice { chat, .. }
            | Outbound::RepoTypedRefusal { chat, .. }
            | Outbound::Approval { chat, .. }
            | Outbound::NodePairApproval { chat, .. }
            | Outbound::ApprovalClosed { chat, .. }
            | Outbound::ThreadNamed { chat, .. }
            | Outbound::File { chat, .. }
            | Outbound::WecomCallback { chat, .. }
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
    matches!(adapter, "telegram" | "discord" | "wechat" | "wecom" | "kakao")
}

/// Whether the bridge's own pushes (Night Shift's morning report, automation reports, sync notices)
/// may go to this messenger. WeChat's iLink only replies to a message (spec §6.2), and KakaoTalk answers only a request it is given: no push.
pub fn pushable(adapter: &str) -> bool {
    !matches!(adapter, "wechat" | "wecom" | "kakao")
}

/// An off-node messenger's name, as its user knows it.
fn messenger_name(adapter: &str) -> &'static str {
    match adapter {
        "discord" => "Discord",
        "wechat" => "WeChat",
        "kakao" => "KakaoTalk",
        "wecom" => "WeCom",
        _ => "Telegram",
    }
}

/// How each line about the user's air gap begins: the only text an off-node messenger gets while it is on.
pub(crate) const AIRGAP_LINE: &str = "The air gap ";

/// The one line an off-node messenger gets at `/airgapped on` instead of an answer.
pub fn airgap_pause(adapter: &str) -> String {
    let name = messenger_name(adapter);
    format!("The air gap is on, so {name} is paused: it would carry this conversation off your machine. Use Matrix, or turn the air gap off on the machine.")
}

/// The one line an off-node messenger gets when the air gap comes on while an answer is written.
pub fn airgap_withheld(adapter: &str) -> String {
    let name = messenger_name(adapter);
    format!("The air gap was turned on, so the rest of this answer is not sent to {name}. It stays in its thread in Ragon, on your machine.")
}

/// Looks at how a turn ended after a reconnection, beyond the first.
const RECHECKS: u8 = 3;

/// One thread's level as `ragon web` answers it: `on` is true. `None` without an answer naming it.
async fn level_on(agent: &AgentHandle, thread: &str) -> Option<bool> {
    let answer = agent.web(&format!("/api/airgapped?thread={thread}"), None).await.ok()?;
    if answer.get("thread").and_then(Value::as_str) != Some(thread) {
        return None;
    }
    match answer.get("level").and_then(Value::as_str)? {
        "off" => Some(false),
        "on" => Some(true),
        _ => None,
    }
}

/// A Telegram topic's id in a chat key (`telegram:<chat id>/<topic id>`, MOONSHOT §3.1): each topic
/// is its own conversation, with its own thread. Other keys have none.
pub fn topic_of(chat: &str) -> Option<&str> {
    let rest = chat.strip_prefix("telegram:")?;
    rest.split_once('/').map(|(_, topic)| topic).filter(|topic| !topic.is_empty())
}

/// The group a message or a press came from, and where to answer it. A Telegram group is one
/// conversation (GR-4) whatever its topics: every rule about it reads the group's own key, and only
/// what is sent carries the topic, which stays with the turn (#1181).
fn place(key: String) -> (String, String) {
    (base_of(&key).to_string(), key)
}

/// What a chat is told after an answer of which a part did not arrive.
pub(crate) const INCOMPLETE_REPORT: &str = "Part of a scheduled report could not be delivered.";
pub(crate) const INCOMPLETE_ANSWER: &str = "Part of the answer above could not be delivered. Ask for it again.";

/// The automation reports not yet said to be delivered, in the bridge's folder.
const UNSENT_REPORTS_FILE: &str = "automation-report-unsent.json";

#[derive(serde::Serialize, serde::Deserialize)]
struct WaitingReport {
    id: u64,
    chat: String,
    text: String,
    // No release wrote unmarked entries, and they have no pairing to check.
    #[serde(default)]
    under: String,
}

type OwnerReader = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// The pairing a queued report belongs to and the same live owner lookup the hub uses.
#[derive(Clone)]
pub struct ReportScope {
    mark: String,
    owner: Option<OwnerReader>,
}

impl std::fmt::Debug for ReportScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ReportScope").field(&self.mark).finish()
    }
}

impl PartialEq for ReportScope {
    fn eq(&self, other: &Self) -> bool {
        self.mark == other.mark
    }
}

impl ReportScope {
    pub(crate) fn still_due(&self, dir: &std::path::Path, id: u64, chat: &str) -> bool {
        let Some(setup) = ReportSetup::load(dir, self.owner.as_ref()) else { return false };
        let bindings = crate::bindings::Bindings::load(dir);
        setup.mark(bindings.for_chat(base_of(chat))) == self.mark
            && waiting_reports(dir).iter().any(|one| one.id == id && one.chat == chat && one.under == self.mark)
    }
}

fn waiting_reports(dir: &std::path::Path) -> Vec<WaitingReport> {
    std::fs::read_to_string(dir.join(UNSENT_REPORTS_FILE)).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

fn keep_waiting(dir: &std::path::Path, waiting: &[WaitingReport]) -> std::io::Result<()> {
    serde_json::to_string(waiting).map_err(std::io::Error::other).and_then(|text| crate::store::write_private(&dir.join(UNSENT_REPORTS_FILE), &text))
}

/// Whether a messenger says when it is done with a report, so the report is kept until then.
fn acknowledges(adapter: &str) -> bool {
    adapter == "matrix"
}

/// Where [`Hub::note_unfinished`] keeps its list, in the bridge's folder.
const UNFINISHED_FILE: &str = "unfinished.json";

/// An answer under way: where it goes, how that chat was let in, and what a restart would drop.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Unfinished {
    to: String,
    group: bool,
    /// Who the chat was paired to.
    user: Option<String>,
    lost: Lost,
}

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
enum Lost {
    Answer,
    Waiting,
    Both,
}

impl Lost {
    fn says(self) -> &'static str {
        match self {
            Lost::Answer => "The bridge restarted: the answer under way will not arrive here. Ask again.",
            Lost::Waiting => "The bridge restarted: the messages waiting for the current answer were dropped. Send them again.",
            Lost::Both => "The bridge restarted: the answer under way will not arrive here, and the messages waiting for it were dropped. Send them again.",
        }
    }
}

/// Matches Stop after the adapter removes its native bot mention.
pub(crate) fn is_group_stop(text: &str) -> bool {
    text.split_whitespace().next().is_some_and(|word| word.eq_ignore_ascii_case("/stop"))
}

/// A chat key without its topic.
pub fn base_of(chat: &str) -> &str {
    match topic_of(chat) {
        Some(topic) => &chat[..chat.len() - topic.len() - 1],
        None => chat,
    }
}

pub const HELP: &str = "By default, this conversation keeps its Ask thread after a pause. Use /new to start fresh.\n\
/new — the next message starts a new thread\n\
/stop — stop the running answer\n\
/threads — your recent threads\n\
/use <n> — continue thread n from /threads\n\
/status — what Ragon is doing\n\
/night add <task> — queue a task for Night Shift tonight, with this thread's last exchange; /night status — the queue\n\
/auto list — scheduled automations; /auto show|pause|resume|run <id>\n\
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
    /// Whether this bridge accepts group messages and stops.
    pub messenger_groups: bool,
    /// `[features] message_log`: private messages of the logged bridges are kept 30 days for the
    /// primary's admins (`msglog.rs`). Read again with `settings_file`, every minute.
    pub message_log: bool,
    /// How often the air-gap level is read (and the chat settings, when `reload_settings`).
    pub airgap_interval: Duration,
    /// How often a running answer's own thread is asked for its level (an off-node messenger only).
    pub thread_airgap_interval: Duration,
    /// How long after a reconnection a turn that reads as interrupted is looked at again.
    pub recheck_interval: Duration,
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
    /// How long a turn that waits in the queue runs before its chat is told its place, once.
    pub place_after: Duration,
    /// A shorter answer bound for one adapter (KakaoTalk's callback window, KAKAO_WECHAT §5.4);
    /// never longer than the shared one.
    pub adapter_answer: std::collections::BTreeMap<String, Duration>,
    /// KakaoTalk can offer images when enabled and the public hooks origin is known.
    pub kakao_image_delivery: bool,
    /// The Ragon home whose `[features] remote_browser_approvals` lets phone turns browse
    /// (BROWSER_USE §15.2 BR-8), read at each turn; None: never.
    pub browser_home: Option<PathBuf>,
    /// Where the marks of those turns are kept; None: where the browser looks for them.
    pub browser_marks: Option<PathBuf>,
}

impl HubConfig {
    pub fn new(dir: PathBuf) -> HubConfig {
        HubConfig {
            dir,
            approval_timeout: Duration::from_secs(600),
            draft_interval: Duration::from_millis(1000),
            draft_refresh: Duration::from_secs(20),
            max_threads: 10,
            messenger_groups: false,
            message_log: false,
            airgap_interval: Duration::from_secs(60),
            thread_airgap_interval: Duration::from_secs(2),
            recheck_interval: Duration::from_secs(1),
            settings: ChatSettings::default(),
            settings_file: None,
            report_interval: Duration::from_secs(300),
            pair_interval: Duration::from_secs(300),
            repo_notice_interval: Duration::from_secs(2),
            grace: Duration::from_millis(limits::GRACE_MS),
            final_budget: Duration::from_millis(limits::FINAL_BUDGET_MS),
            place_after: Duration::from_secs(20),
            adapter_answer: std::collections::BTreeMap::new(),
            kakao_image_delivery: false,
            browser_home: None,
            browser_marks: None,
        }
    }
}

/// Ends the thread's background terminals that `commands` (a turn's command items) started; those
/// left by earlier turns keep running.
async fn end_commands(agent: AgentHandle, thread: String, commands: HashSet<String>) {
    let mut ours = Vec::new();
    let mut cursor = Value::Null;
    loop {
        let params = json!({ "threadId": thread, "cursor": cursor });
        let page = match agent.request("thread/backgroundTerminals/list", params).await {
            Ok(page) => page,
            Err(err) => {
                eprintln!("ragon chat: the commands of a stopped turn could not be listed: {err}");
                break;
            }
        };
        for terminal in page["data"].as_array().into_iter().flatten() {
            if terminal["itemId"].as_str().is_some_and(|item| commands.contains(item))
                && let Some(process) = terminal["processId"].as_str()
            {
                ours.push(process.to_string());
            }
        }
        cursor = page["nextCursor"].clone();
        if cursor.as_str().is_none() {
            break;
        }
    }
    for process in ours {
        if let Err(err) = agent.request("thread/backgroundTerminals/terminate", json!({ "threadId": thread, "processId": process })).await {
            eprintln!("ragon chat: a command of a stopped turn could not be ended: {err}");
        }
    }
}

/// One turn the bridge started, until it completes.
struct Turn {
    chat: String,
    /// Where its output goes: `chat`, with the topic its question was asked in for a group (`place`).
    to: String,
    /// The link it runs on. The server's questions for it are answered there and nowhere else.
    link: LinkId,
    id: Option<String>,
    /// Agent messages in order: (item id, text, phase).
    items: Vec<(String, String, Option<String>)>,
    error: Option<String>,
    dirty: bool,
    last_draft: Instant,
    /// Its bounds (limits.rs).
    watch: Watch,
    /// Its place in the primary's queue, and whether its chat was told one.
    place: Option<u64>,
    place_told: bool,
    /// Why the bridge interrupted it, when it did.
    limit_reason: Option<String>,
    /// Set when a bound's interrupt could not be sent; `interrupted_at` is when it was last tried.
    interrupt_failed: Arc<AtomicBool>,
    interrupted_at: Instant,
    /// The chat stopped it, so an end that reads as interrupted is its end.
    stopped: bool,
    /// A group stop requested before this turn has an id.
    stop_pending: bool,
    /// When to look again at how it ended, and how often after that (`Hub::look_at_end`).
    recheck: Option<(Instant, u8)>,
    /// The air gap came on while it ran: nothing more of it goes to its messenger, also when the
    /// air gap goes off again before it ends.
    withheld: bool,
    /// Its thread's own level was read as `on`; `level_asked` is when it was last asked for.
    sealed: Arc<AtomicBool>,
    level_asked: Instant,
    /// When it started (milliseconds since the epoch): files changed since are the agent's.
    started_ms: u64,
    /// The role of the person who sent the message that started it; `None` in a one-to-one chat.
    role: Option<Role>,
    /// The group member whose message started it, for the group's history (GR-14).
    sender: Option<String>,
    /// A group task's file changes, for the group to see (GR-6).
    changes: Changes,
    /// It was running when an earlier bridge stopped: how it ended is only what is read back.
    taken_up: bool,
    /// The items of the commands it started: what Stop and a bound end with it.
    commands: HashSet<String>,
}

/// The file changes of a turn: those proposed, by item, so an approval names them (and a group's is
/// checked against its folder), and those a group's turn made, as (path, diff).
#[derive(Default)]
struct Changes {
    proposed: HashMap<String, Vec<FileChange>>,
    made: Vec<(String, String)>,
    /// Over the caps: nothing of the turn's changes is shown.
    overflow: bool,
}

/// Changes one turn shows, and the bytes of one change's diff.
const CHANGES_MAX: usize = 32;
const CHANGE_BYTES: usize = 16_384;
/// Characters of a turn's changes a group is shown.
const DIFF_CHARS: usize = 3_000;

impl Changes {
    /// Remembers what `item` is about to change, in place of what it said before. A list that cannot
    /// be read whole is not remembered, so its approval is declined. Whether the list is another one now.
    fn proposed(&mut self, item: &str, changes: &Value) -> bool {
        let files = FileChange::list(changes);
        if self.proposed.get(item) == files.as_ref() {
            return false;
        }
        match files {
            Some(files) => self.proposed.insert(item.to_string(), files),
            None => self.proposed.remove(item),
        };
        true
    }

    fn made(&mut self, item: &Value) {
        if item["type"] != "fileChange" || item["status"].as_str().is_some_and(|status| status != "completed") {
            return;
        }
        for change in item["changes"].as_array().into_iter().flatten() {
            let (path, diff) = (change["path"].as_str().unwrap_or_default(), change["diff"].as_str().unwrap_or_default());
            if self.made.len() >= CHANGES_MAX || path.is_empty() || path.len() > 4096 || diff.len() > CHANGE_BYTES {
                self.overflow = true;
                return;
            }
            self.made.push((path.to_string(), diff.to_string()));
        }
    }

    /// What the group is shown of the changes: paths relative to its folder, capped, fenced so a
    /// change cannot be taken for the bot's own words. None when nothing changed.
    fn shown(&self, folder: &str) -> Option<String> {
        if self.overflow {
            return Some("Ragon changed more files than fit here; see them in the group's folder at a computer.".to_string());
        }
        if self.made.is_empty() {
            return None;
        }
        let mut body = String::new();
        let mut outside = 0;
        for (path, diff) in &self.made {
            if inside_folder(folder, path) {
                let shown = std::path::Path::new(path).strip_prefix(folder).map_or_else(|_| path.clone(), |rest| rest.display().to_string());
                body.push_str(&format!("--- {}\n{}\n", crate::grouplog::plain(&shown), diff.trim_end()));
            } else {
                outside += 1;
            }
        }
        let total = body.chars().count();
        let body: String = body.chars().take(DIFF_CHARS).collect::<String>().replace("```", "` ` `");
        let mut text = format!("Ragon changed {} file(s):", self.made.len());
        if !body.is_empty() {
            text.push_str(&format!("\n```diff\n{}\n```", body.trim_end()));
        }
        if total > DIFF_CHARS {
            text.push_str(&format!("\n{} more characters are in the group's folder.", total - DIFF_CHARS));
        }
        if outside > 0 {
            text.push_str(&format!("\n{outside} of them outside the group's folder, not shown here."));
        }
        Some(text)
    }
}

/// Whether `path` is the group's folder or under it: compared by path components (`/srv/projectX` is
/// not inside `/srv/project`), with no `..` step, and again with every link followed, so a link in
/// the folder does not lead out of it. A relative path is one in the folder.
fn inside_folder(folder: &str, path: &str) -> bool {
    use std::path::{Component, Path, PathBuf};
    /// The real place of `path`, whose last parts need not exist yet; None at a link to nowhere.
    fn real(path: &Path) -> Option<PathBuf> {
        if let Ok(real) = path.canonicalize() {
            return Some(real);
        }
        if path.symlink_metadata().is_ok_and(|data| data.file_type().is_symlink()) {
            return None;
        }
        Some(real(path.parent()?)?.join(path.file_name()?))
    }
    let (folder, path) = (Path::new(folder), Path::new(folder).join(path));
    folder.is_absolute()
        && !path.components().any(|part| part == Component::ParentDir)
        && path.starts_with(folder)
        && real(folder).zip(real(&path)).is_some_and(|(folder, path)| path.starts_with(folder))
}

/// Whether every absolute path a permission request names is inside the group's folder. A named place
/// (the whole disk, the temporary folder) is not.
fn permissions_inside(folder: &str, asked: &Value) -> bool {
    match asked {
        Value::String(text) if text.starts_with('~') => false,
        Value::String(text) => !(text.starts_with(['/', '\\']) || text.contains("..") || text.get(1..3) == Some(":\\")) || inside_folder(folder, text),
        Value::Array(list) => list.iter().all(|asked| permissions_inside(folder, asked)),
        Value::Object(map) => map.get("type").and_then(Value::as_str) != Some("special") && map.iter().all(|(key, asked)| permissions_inside(folder, &Value::String(key.clone())) && permissions_inside(folder, asked)),
        _ => true,
    }
}

/// The one line a group gives anyone who answers an approval they may not (GR-7).
pub const WHO_MAY_APPROVE: &str = "Only the owner or a named member of this group can approve; your answer was ignored.";
const ONLY_THE_OWNER: &str = "Only the owner can approve this; your answer was ignored.";

/// What a typed word answers an approval of `replies` choices with, the last of which declines.
fn text_choice(text: &str, replies: usize) -> Option<usize> {
    match text.trim().to_ascii_lowercase().as_str() {
        "yes" | "y" | "approve" | "ok" | "✅" if replies == 2 => Some(0),
        "no" | "n" | "decline" | "❌" => replies.checked_sub(1),
        number => ragon_web_server::ascii_uint::<usize>(number).and_then(|n| n.checked_sub(1)).filter(|n| *n < replies),
    }
}

/// What a retried `error` says of the turn's place in the primary's queue (ragon-rs/queue): the place,
/// or `Some(None)` once it has a seat. None for Codex's own retries.
fn queue_place(error: &Value) -> Option<Option<u64>> {
    let message = error.get("message").and_then(Value::as_str)?;
    match error.get("codexErrorInfo").and_then(Value::as_str) {
        Some("serverOverloaded") => message.strip_prefix("You are number ")?.strip_suffix(" in the queue")?.parse().ok().map(Some),
        None if message == "Working" => Some(None),
        _ => None,
    }
}

impl Turn {
    fn new(chat: String, to: String, link: LinkId) -> Turn {
        Turn {
            chat,
            to,
            link,
            id: None,
            items: Vec::new(),
            error: None,
            dirty: false,
            last_draft: Instant::now(),
            watch: Watch::new(now_ms()),
            place: None,
            place_told: false,
            limit_reason: None,
            interrupt_failed: Arc::default(),
            interrupted_at: Instant::now(),
            stopped: false,
            stop_pending: false,
            recheck: None,
            withheld: false,
            sealed: Arc::default(),
            level_asked: Instant::now(),
            started_ms: now_ms(),
            role: None,
            sender: None,
            changes: Changes::default(),
            taken_up: false,
            commands: HashSet::new(),
        }
    }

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

/// How many messages may wait behind a group thread's running turn, and how many of them one sender's.
pub const GROUP_QUEUE_PER_THREAD: usize = 8;
/// Answers-only turns running at once on the node (GR-9); GR-11 adds the per-user and per-group rates.
pub const ANSWERS_RUNNING_MAX: usize = 4;
pub const GROUP_QUEUE_PER_SENDER: usize = 2;
/// How long the pushes leave a primary that did not answer alone: the hub's other work waits
/// behind each question.
const PRIMARY_SILENCE: Duration = Duration::from_secs(30);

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
        "kakao" => crate::kakao::MAX_IMAGE_OUT as u64,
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
    /// The browser's question: this one of its choices, by its wire name. A refusal is `Decline`.
    Choice(&'static str),
}

/// Every request in a Discord chat is answered with its buttons, and one whose text could not be shown
/// whole has none. So a typed yes never answers one there: it could approve what nobody has read.
const DISCORD_BUTTONS_ONLY: &str = "Answer with the buttons on the request, or at a computer: a typed answer does not count in Discord.";

/// The browser's questions waiting on the phone at once; more are refused.
const MAX_BROWSER_QUESTIONS: usize = 32;

/// What the browser asks (elicit.rs in ragon-browser), as a message with buttons and the reply of
/// each. None for a question of another shape, which is refused rather than guessed at. "Always"
/// is not offered: a lasting permission is given at the computer.
fn browser_question(params: &Value) -> Option<(String, Vec<String>, Vec<Reply>)> {
    let message = params.get("message")?.as_str()?.trim();
    if message.is_empty() || message.chars().count() > 1500 {
        return None;
    }
    let decision = params.pointer("/requestedSchema/properties/decision")?;
    let mut options = Vec::new();
    let mut replies = Vec::new();
    // "deny" first and the default. A hand-off ("cancel", "go", "done") needs somebody at the
    // browser's window, and here there is none.
    if decision.get("default")?.as_str()? != "deny" {
        return None;
    }
    for value in decision.get("enum")?.as_array()? {
        let (wire, label) = match value.as_str()? {
            "once" => ("once", "Allow once"),
            "turn" => ("turn", "Allow for this answer"),
            "thread" => ("thread", "Allow in this conversation"),
            "deny" | "always" => continue,
            _ => return None,
        };
        options.push(label.to_string());
        replies.push(Reply::Choice(wire));
    }
    if options.is_empty() {
        return None;
    }
    options.push("Deny".to_string());
    replies.push(Reply::Decline);
    Some((format!("Ragon's browser asks:\n{}", literal(message)), options, replies))
}

struct Pending {
    chat: String,
    /// Where it is shown and closed: `chat`, or the topic of its question in a group.
    to: String,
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
    /// The link that asked; `None` for the bridge's own questions.
    link: Option<LinkId>,
    /// The folder of the group task that asks: answered only by who may there (GR-7).
    group: Option<GroupAsk>,
}

#[derive(Clone, Debug)]
struct GroupAsk {
    folder: String,
    /// It widens what the task may do: only the owner answers.
    owner_only: bool,
}

/// What the bridge itself asks the user to confirm.
#[derive(Clone, Debug)]
enum Local {
    /// A file the agent made, to send into the chat (MOONSHOT §3.7).
    SendFile { thread: String, name: String },
    /// A Night Shift task to queue in the repository the user picks (MOONSHOT §3.5).
    NightAdd { task: String },
    /// `/auto pause|resume|run <id>` from a group (GR-8): there a member confirms it first.
    AutoOp { op: AutoOp },
    /// A Telegram Mini App first-launch device pairing request (CHAT_REPOS §12.1 G2).
    LaunchPair { id: String },
    /// `/push` or `/merge` (CHAT_REPOS §4.7): `confirm` is `ragon web`'s single-use nonce, bound
    /// to this bridge's session, the thread, the intent and the commit and target it was issued
    /// for; it is sent only when the user presses the button.
    RepoConfirm { action: RefusedAction, thread: String, confirm: String, repo: RepoName, notified: bool },
}

/// A request to the primary's pairing route, authenticated with a messenger binding.
pub type NodePairRequest = Box<dyn Fn(String, Value) -> futures::future::BoxFuture<'static, Result<Value, String>> + Send + Sync>;

struct NodePairPrompt {
    request: String,
    chat: String,
    identity: String,
    key: String,
    answered: bool,
}

/// Log one failure per outage and one recovery. Error text from the server is private.
fn report_fetch(result: Result<Value, String>, failed: &mut bool, kind: &str) -> Option<Value> {
    match result {
        Ok(value) => {
            if std::mem::take(failed) {
                eprintln!("ragon chat: fetching {kind} reports recovered");
            }
            Some(value)
        }
        Err(error) => {
            if !std::mem::replace(failed, true) {
                let reason = ragon_log::log_reason(&error);
                eprintln!("ragon chat: could not fetch {kind} reports: {reason}");
            }
            None
        }
    }
}

pub struct Hub {
    config: HubConfig,
    agent: AgentHandle,
    /// The link that `ragon web` holds to the answers-only profile (`policy.json` `answersOnly`):
    /// a stranger's tag in a group runs on it and nowhere else. `None` means no answers-only turn
    /// runs at all (fail closed, GR-9).
    answers: Option<AgentHandle>,
    /// The threads of running answers-only turns: each runs on `answers`, alone in its own thread.
    answers_threads: HashSet<String>,
    /// The hourly limits of answers-only turns in groups (GR-11).
    rate: crate::groups::RateLimits,
    /// One link to `ragon web` per bound user (their binding key), started on first use.
    agents: std::sync::Mutex<HashMap<String, AgentHandle>>,
    /// Starts a link that signs in with a binding key; `None` keeps every chat on `agent`.
    factory: Option<Box<dyn Fn(&str) -> AgentHandle + Send + Sync>>,
    /// The user name of the account that owns this home, read when asked (with accounts on, the
    /// hub's own link acts only for chats bound to it); `None` inside means unknown, which is no one.
    owner: Option<OwnerReader>,
    /// Binding keys `ragon web` refused with 403, when, and what its link said of it: their chats are told once a day.
    refused: HashMap<String, (Instant, Value)>,
    /// The computer is signed in to another primary than this bridge was set up with, and its chats were told.
    stopped: bool,
    /// Binding keys of the owner that the primary said still stand, at the last time it was asked:
    /// `bindings.json` alone does not learn of a binding revoked on the Account page.
    confirmed: HashSet<String>,
    /// When the primary last left a push's question about a binding unanswered.
    primary_silent: Option<Instant>,
    threads: Threads,
    adapters: HashMap<String, mpsc::UnboundedSender<Outbound>>,
    turns: HashMap<String, Turn>,
    /// Messages that arrived while a turn ran and could not steer it, as turn inputs.
    queued: HashMap<String, Vec<Value>>,
    /// The answers a bridge before this one left under way, each told once its adapter is here.
    unsaid: Vec<Unfinished>,
    /// What [`Self::note_unfinished`] last wrote.
    noted: Vec<Unfinished>,
    /// The waiting reports an adapter has now.
    reports_out: HashSet<u64>,
    /// A failed fetch remains one outage until this endpoint answers successfully.
    night_fetch_failed: bool,
    automation_fetch_failed: bool,
    /// Cards whose answer was delivered or refused, for [`Self::run`] to close.
    settled_tx: mpsc::UnboundedSender<Settled>,
    settled: Option<mpsc::UnboundedReceiver<Settled>>,
    /// A group thread's messages that arrived during a turn, as (chat, where it was asked, sender, input): they never
    /// steer the running turn nor merge with each other, and each takes its sender's role when it
    /// starts, not when it arrived (GR-10).
    group_queue: HashMap<String, std::collections::VecDeque<(String, String, String, Value)>>,
    /// Strangers' group messages of the last hour, so a flood cannot grow the records (GR-11).
    limiter: crate::grouplog::Limiter,
    retention: crate::grouplog::Retention,
    /// The 30-day log of private messages (KW-6), written while `message_log` is on.
    message_log: Arc<crate::msglog::Log>,
    /// Who was told they may not answer an approval, as (approval, sender): once each.
    refusal_told: HashSet<(String, String)>,
    /// Seconds since the epoch; a test replaces it (GR-14's 30 days).
    clock: Box<dyn Fn() -> u64 + Send>,
    /// Milliseconds since the epoch, for the silence rule (§16.2); a test replaces it.
    silence_clock: Box<dyn Fn() -> u64 + Send>,
    /// The names the user's own attachments were saved under, per thread: never offered back.
    uploaded: HashMap<String, HashSet<String>>,
    /// Pending approvals by their nonce.
    approvals: HashMap<String, Pending>,
    /// Approval nonces that overlapped with another prompt in the same chat, or came after one that
    /// closed without an answer: on the text path they require `YES <code>` / `NO <code>`.
    by_name: HashSet<String>,
    /// The chats where a question closed without an answer from there: one may be on its way, and the
    /// next question has to be named until somebody answers there.
    late: HashSet<String>,
    /// Chats whose card was open when an earlier bridge ended, until their next message; and what
    /// `open-cards.json` holds: those and the chats with a card open now.
    expired_cards: HashSet<String>,
    saved_cards: HashSet<String>,
    /// The text and the choices of each open question, to ask it again.
    cards: HashMap<String, (String, Vec<String>)>,
    /// The order approvals were asked in, for a typed "yes" (the newest open one).
    next_approval: u64,
    /// Nonces of approvals that were answered or closed, so a late press is told so; a nonce the
    /// hub never issued is ignored.
    closed: std::collections::VecDeque<String>,
    /// Pending Mini App launch-pair request ids already prompted to Telegram.
    seen_pairs: HashSet<String>,
    node_pair_prompts: HashMap<String, NodePairPrompt>,
    node_pair_request: Option<NodePairRequest>,
    /// 2-second cache of `/api/repos/current` per chat key, refreshed on Switched / RepoOff notices.
    current_repo_cache: HashMap<String, (Instant, Option<RepoName>)>,
    /// Threads started or resumed since their link's connection was made, each with that link.
    subscribed: HashMap<String, LinkId>,
    /// The turn that ended last on each thread: one read back after a reconnection still sends its
    /// own events, when the next question may be running (tracker #6933).
    ended: HashMap<String, String>,
    /// Threads that ask only what MCP servers ask, for the browser's sake (`phone_browser.rs`).
    asks_only_mcp: HashSet<String>,
    airgap: Box<dyn Fn() -> bool + Send>,
    airgapped: bool,
    airgap_read: Instant,
    /// When the message in hand was accepted, until a turn is started for it (telemetry).
    accepted: Option<Instant>,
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

pub(crate) fn now_ms() -> u64 {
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

fn cut(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}

/// What a chat is told about a request that its messenger cannot show whole.
pub(crate) const TOO_LONG_TO_APPROVE: &str = "A request is too long to approve here, so it was declined. Answer such a request in the app.";
/// What a chat is told about a question with more choices than its messenger offers.
const TOO_MANY_CHOICES: &str = "A question has choices that cannot all be shown here, so it was declined. Answer such a request in the app.";
/// What a chat is told about a request that its messenger did not take.
const NOT_SHOWN: &str = "A request could not be shown here, so it was declined. Answer such a request in the app.";
/// What a chat is told about a change of files that did not say what it changes.
const FILES_NOT_KNOWN: &str = "Ragon wants to change files, but it did not say which files, so it was declined. Answer such a request in the app.";
/// The most characters of a command that an approval shows, and the fewest that are worth showing.
const COMMAND_SHOWN: usize = 1000;
const COMMAND_SHOWN_MIN: usize = 100;

/// Whether an approval's text reaches the person whole on `adapter`'s messenger, with room for what
/// the adapter adds to it: the outcome on Telegram, a code or a list of numbers elsewhere.
fn fits(adapter: &str, text: &str) -> bool {
    let limit = match adapter {
        // UTF-16 units there, 4,096 of them.
        "telegram" => return text.encode_utf16().count() <= 3900,
        // Nothing is added: the answers are quick replies.
        "kakao" => crate::kakao::APPROVAL_TEXT,
        // One message, so that it arrives whole or not at all.
        "wechat" => crate::wechat_ilink::MESSAGE_LIMIT - 150,
        "wecom" => crate::wecom::MESSAGE_LIMIT - 150,
        // Sent in several messages before the card.
        "discord" => 6000,
        _ => 4000,
    };
    text.chars().count() <= limit
}

/// A name or a folder in a sentence of a card: one line, and in code marks where a messenger would
/// take a part of it for markup of its own (`__init__.py`).
pub(crate) fn named(text: &str) -> String {
    let shown = field(text);
    // An underscore after a letter or a digit is no markup (`my_file.py`).
    let underscore = shown.match_indices('_').any(|(at, _)| !shown[..at].ends_with(char::is_alphanumeric));
    if underscore || shown.contains(['*', '`', '[']) || shown.contains("~~") { format!("`{}`", shown.replace('`', "\\u{60}")) } else { shown }
}

/// Whether a question reaches the person whole, and every one of its choices with it: as buttons, or
/// listed below the text.
fn offered(adapter: &str, text: &str, options: &[String]) -> bool {
    offer::can_be_offered(adapter, options) && fits(adapter, &format!("{text}\n\n{}", offer::listed(options)))
}

/// The start of `text`, at most `limit` characters and whole as they are read, and how many are left.
fn start_of(text: &str, limit: usize) -> (&str, usize) {
    let mut taken = 0;
    let end = text.grapheme_indices(true).find(|(_, one)| {
        taken += one.chars().count();
        taken > limit
    });
    let end = end.map_or(text.len(), |(at, _)| at);
    (&text[..end], text[end..].graphemes(true).count())
}

/// The task a night takes, as the question for it shows it: marked, and above it how much is not shown.
fn night_task(task: &str) -> String {
    let (shown, left) = start_of(task, 400);
    let note = if left > 0 { format!("⚠️ The last {left} characters of the task are not shown.\n") } else { String::new() };
    format!("{note}```\n{}\n```", marked(shown))
}

/// Why the agent asks, in its own words: one line, so that it cannot look like another part of the
/// card, and below it how much is not shown.
fn prose(reason: &str, limit: usize) -> String {
    let (shown, left) = start_of(reason, limit);
    let note = if left > 0 { format!("\n⚠️ The last {left} characters of the reason are not shown.") } else { String::new() };
    format!("{}{note}", named(shown))
}

/// The permissions a request asks for, in a block: outside one, a messenger takes the asterisks of a
/// pattern for bold text and leaves them out.
fn permissions_block(permissions: &Value) -> String {
    format!("\n```\n{}\n```", literal(&permissions.to_string()))
}

/// The approval of a command: the command in a block of its own, as much of it as `adapter`'s
/// messenger has room for beside `below`, and above it how many characters are not shown. None when
/// the messenger has no room for a useful part.
fn command_card(adapter: &str, command: Option<&str>, below: &str) -> Option<String> {
    const HEAD: &str = "Ragon wants to run a command";
    let Some(command) = command else {
        return Some(format!("{HEAD}{below}")).filter(|text| fits(adapter, text));
    };
    // Counted and cut as they are read: a flag or a letter with its accent is one character.
    let ends: Vec<usize> = command.grapheme_indices(true).map(|(at, one)| at + one.len()).collect();
    let total = ends.len();
    let card = |shown: usize| {
        let part = &command[..shown.checked_sub(1).map_or(0, |last| ends[last])];
        let mut part = if adapter == "kakao" { marked(part) } else { literal(part) };
        let mut note = String::new();
        if shown < total {
            part.push('…');
            note = format!("⚠️ The last {} characters of the command are not shown.\n", total - shown);
        }
        let text = Some(format!("{HEAD}:\n{note}```\n{part}\n```{below}")).filter(|text| part.chars().count() <= COMMAND_SHOWN + 1 && fits(adapter, text));
        text.map(|text| (text, part.chars().count()))
    };
    if let Some((whole, _)) = card(total) {
        return Some(whole);
    }
    // What is written does not only grow with the cut: a letter of its own takes the escapes of the
    // look-alikes before it away, and so does text after a space or a line break that ended the cut.
    // So the cuts are tried from the longest down. None is written in fewer characters than it has,
    // which leaves at most `COMMAND_SHOWN + 1` of them, each about that short.
    let mut characters = 0;
    let longest = command
        .graphemes(true)
        .take(total.saturating_sub(1))
        .take_while(|one| {
            characters += one.chars().count();
            characters <= COMMAND_SHOWN + 1
        })
        .count();
    // In the unit it is shown in: a family of four is one character and takes the room of twenty-eight.
    (1..=longest).rev().find_map(card).filter(|(_, part)| *part > COMMAND_SHOWN_MIN).map(|(text, _)| text)
}

/// The approval of a change of files: each file in a block, as many as `adapter`'s messenger has room
/// for beside `below`, and above them how many are not shown. None when there is no room for one.
fn files_card(adapter: &str, files: &[String], below: &str) -> Option<String> {
    let card = |shown: usize| {
        let list = files[..shown].join("\n");
        // KakaoTalk has no code blocks: a mark on every line says what belongs to the list.
        let list = if adapter == "kakao" { quoted(&list) } else { list };
        let left = files.len() - shown;
        let note = if left > 0 { format!("⚠️ {left} more files are not shown.\n") } else { String::new() };
        Some(format!("Ragon wants to change files:\n{note}```\n{list}\n```{below}")).filter(|text| fits(adapter, text))
    };
    // Each file is written out already, so the text only grows with the number shown (a file adds at
    // least the line break that the count above it can lose) and the most that fits is found by halving.
    card(files.len()).or_else(|| {
        let shown = most(files.len(), |shown| card(shown).is_some());
        if shown == 0 { None } else { card(shown) }
    })
}

/// The largest number below `over` that `fits`, when every smaller one does too; 0 when none does.
fn most(mut over: usize, fits: impl Fn(usize) -> bool) -> usize {
    let mut under = 0;
    while over - under > 1 {
        let middle = under + (over - under) / 2;
        if fits(middle) { under = middle } else { over = middle }
    }
    under
}

/// The chats a card was open in, in the bridge's folder.
const OPEN_CARDS: &str = "open-cards.json";

fn saved_cards(dir: &std::path::Path) -> HashSet<String> {
    std::fs::read_to_string(dir.join(OPEN_CARDS)).ok().and_then(|listed| serde_json::from_str(&listed).ok()).unwrap_or_default()
}

/// Whether a whole message reads as the reply to a card: yes, no or a choice's number, alone or
/// with the code shown under the card. Such a reply names no task of its own.
fn card_reply(text: &str) -> bool {
    let words: Vec<&str> = text.trim_end_matches(['.', '!', '。', '！']).split_whitespace().collect();
    let choice = |word: &str| text_choice(word, 9).or_else(|| text_choice(word, 2)).is_some() || matches!(word, "是" | "否");
    match words.as_slice() {
        [word] => choice(word),
        [word, code] => choice(word) && (code.len() == 4 || code.len() >= 8) && code.bytes().all(|b| b.is_ascii_hexdigit()),
        _ => false,
    }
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
        let cards = saved_cards(&config.dir);
        let message_log = Arc::new(crate::msglog::Log::open(&config.dir));
        let settled = mpsc::unbounded_channel();
        let mut hub = Hub {
            config,
            agent,
            answers: None,
            answers_threads: HashSet::new(),
            rate: crate::groups::RateLimits::default(),
            agents: std::sync::Mutex::new(HashMap::new()),
            factory: None,
            owner: None,
            refused: HashMap::new(),
            stopped: false,
            confirmed: HashSet::new(),
            primary_silent: None,
            threads,
            adapters: HashMap::new(),
            turns: HashMap::new(),
            queued: HashMap::new(),
            settled_tx: settled.0,
            settled: Some(settled.1),
            reports_out: Default::default(),
            night_fetch_failed: false,
            automation_fetch_failed: false,
            unsaid: Vec::new(),
            noted: Vec::new(),
            group_queue: HashMap::new(),
            limiter: crate::grouplog::Limiter::default(),
            retention: crate::grouplog::Retention::default(),
            message_log,
            refusal_told: HashSet::new(),
            clock: Box::new(crate::store::now_secs),
            silence_clock: Box::new(now_ms),
            approvals: HashMap::new(),
            by_name: HashSet::new(),
            // A plain answer may be meant for a card from before the restart: the next card asks for its code.
            late: cards.clone(),
            expired_cards: cards.clone(),
            saved_cards: cards,
            cards: HashMap::new(),
            next_approval: 0,
            uploaded: HashMap::new(),
            closed: std::collections::VecDeque::new(),
            seen_pairs: HashSet::new(),
            node_pair_prompts: HashMap::new(),
            node_pair_request: None,
            current_repo_cache: HashMap::new(),
            subscribed: HashMap::new(),
            ended: HashMap::new(),
            asks_only_mcp: HashSet::new(),
            airgap,
            airgapped,
            airgap_read: Instant::now(),
            accepted: None,
        };
        hub.take_up_owed();
        hub.unsaid = std::fs::read_to_string(hub.config.dir.join(UNFINISHED_FILE))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        hub.noted = hub.unsaid.clone();
        hub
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
    pub fn with_owner_account(mut self, owner: Box<dyn Fn() -> Option<String> + Send + Sync>) -> Hub {
        self.owner = Some(owner.into());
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

    /// Asks the primary whether the binding of `key` still stands; `None` when it did not say.
    async fn binding_stands(&mut self, key: &str) -> Option<bool> {
        let dir = self.config.dir.clone();
        let home = dir.parent().and_then(std::path::Path::parent).map(std::path::Path::to_path_buf).unwrap_or_default();
        let stands = match crate::bindings::Primary::load(&dir, &home) {
            Some(primary) => primary.stands(key).await,
            None => None,
        };
        if stands == Some(true) {
            self.confirmed.insert(key.to_string());
        } else {
            self.confirmed.remove(key);
        }
        stands
    }

    /// Asks again whether the owner's binding of `sender` stands, before [`Hub::is_owner`] is read
    /// for what `sender` just did. Anyone else has nothing to ask about.
    async fn confirm_owner(&mut self, chat: &str, sender: &str) {
        if self.factory.is_none() {
            return;
        }
        let Some(binding) = crate::bindings::Bindings::load(&self.config.dir).get(adapter_of(chat), sender).cloned() else { return };
        if self.owner.as_ref().and_then(|owner| owner()).is_some_and(|owner| binding.username == owner) {
            self.binding_stands(&binding.key).await;
        }
    }

    /// The chats of `chats` the owner's link may push to: bound to the owner, by a binding that
    /// still stands. `None` when the primary did not say, so the push waits for a later look.
    async fn owner_chats(&mut self, chats: Vec<String>) -> Option<Vec<String>> {
        let mut kept = Vec::new();
        for chat in chats {
            if !self.owner_bound(&chat) {
                continue;
            }
            if self.factory.is_some() {
                if self.primary_silent.is_some_and(|at| at.elapsed() < PRIMARY_SILENCE) {
                    return None;
                }
                let key = crate::bindings::Bindings::load(&self.config.dir).for_chat(base_of(&chat)).map(|binding| binding.key.clone());
                let Some(key) = key else { continue };
                let stands = self.binding_stands(&key).await;
                self.primary_silent = stands.is_none().then(Instant::now);
                if !stands? {
                    continue;
                }
            }
            kept.push(chat);
        }
        Some(kept)
    }

    /// Enables account-bound pairing requests over the accounts proxy, independently of Ask.
    #[must_use]
    pub fn with_node_pairing(mut self, request: NodePairRequest) -> Self {
        self.node_pair_request = Some(request);
        self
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
        // An adapter pairs a revoked chat again on its own: the link of its old key goes here, once no
        // question it asked is open (that one is still declined on it).
        agents.retain(|key, agent| {
            !bindings.chats_of_key(key).is_empty() || self.approvals.values().any(|open| open.link.as_ref().is_some_and(|link| link.is(agent)))
        });
        agents.entry(binding.key.clone()).or_insert_with(|| factory(&binding.key)).clone()
    }

    /// The link of the chat that owns `thread`.
    fn agent_for_thread(&self, thread: &str) -> AgentHandle {
        // A stranger's thread belongs to no chat's account and its own link may only run it: what the
        // hub asks about it (its air-gap level) goes over the node's own link, which the group rides on.
        if self.answers_threads.contains(thread) {
            return self.agent.clone();
        }
        let chat = self.threads.chats.iter().find(|(_, c)| c.current.as_deref() == Some(thread) || c.recent.iter().any(|t| t.id == thread)).map(|(key, _)| key.clone());
        match chat {
            Some(chat) => self.agent_for(&chat),
            None if self.factory.is_some() => AgentHandle::channel().0,
            None => self.agent.clone(),
        }
    }

    /// Whether this bridge has stopped: it was set up under another primary than the one its home is signed in to
    /// now. Its links and turns end, and each of its chats is told, until `ragon pair` sets it up again.
    fn stops(&mut self) -> bool {
        let stopped = self.factory.is_some() && crate::bindings::set_up_elsewhere(&self.config.dir);
        if stopped && !self.stopped {
            self.agents.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
            self.turns.clear();
            self.queued.clear();
            self.approvals.clear();
            let mut chats = crate::bindings::Bindings::all_chats(&self.config.dir);
            chats.sort();
            chats.dedup();
            for chat in chats {
                self.tell_stopped(&chat);
            }
        }
        self.stopped = stopped;
        stopped
    }

    /// Once a day per chat.
    fn tell_stopped(&self, chat: &str) {
        if crate::bindings::hint_due(&self.config.dir, &format!("stopped:{}", base_of(chat)), crate::store::now_secs()) {
            self.notice(chat, crate::bindings::stopped_line(adapter_of(chat)));
        }
    }

    /// Whether `ragon web` refused this chat's binding key lately (it serves another account), and still
    /// does not serve the chat's: after its sign-in the message at hand goes to the link, which asks again.
    fn chat_refused(&self, chat: &str) -> bool {
        let Some(binding) = crate::bindings::Bindings::load(&self.config.dir).for_chat(base_of(chat)).cloned() else { return false };
        self.refused.get(&binding.key).is_some_and(|(at, refusal)| at.elapsed() < crate::agent::FORBIDDEN_RETRY && !crate::agent::refusal_outdated(refusal))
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
        self.tell_unfinished(prefix);
    }

    /// What the air gap held back at the start is said once it is off.
    fn tell_held_back(&mut self) {
        if !self.unsaid.is_empty() {
            for prefix in self.adapters.keys().cloned().collect::<Vec<_>>() {
                self.tell_unfinished(&prefix);
            }
        }
    }

    /// Whether `chat` is paired on a node without accounts, as its messenger's own files say.
    fn paired_here(&self, chat: &str) -> bool {
        let Some((adapter, id)) = chat.split_once(':') else { return false };
        let dir = &self.config.dir;
        match adapter {
            "telegram" => id.parse().is_ok_and(|id| crate::store::TelegramConfig::users_in(dir).contains(&id)),
            "discord" => crate::store::DiscordConfig::load(dir).is_some_and(|config| config.users.values().any(|channel| channel == id)),
            "matrix" => crate::store::MatrixConfig::load(dir).is_some_and(|config| {
                let state = crate::store::MatrixState::load(dir);
                config.allowed.iter().any(|user| state.rooms.get(user).is_some_and(|room| room == id) || state.peers.get(id) == Some(user))
            }),
            _ => false,
        }
    }

    /// Says what a restart cut off, to the chats of `prefix` that are still paired as they were.
    fn tell_unfinished(&mut self, prefix: &str) {
        // Not `stops()`: that tells each chat once, and the other adapters are not here yet.
        if (self.factory.is_some() && crate::bindings::set_up_elsewhere(&self.config.dir)) || (off_node(prefix) && (self.airgap)()) {
            return;
        }
        let (told, later): (Vec<Unfinished>, _) = std::mem::take(&mut self.unsaid).into_iter().partition(|one| adapter_of(&one.to) == prefix);
        self.unsaid = later;
        if told.is_empty() {
            return;
        }
        let bindings = crate::bindings::Bindings::load(&self.config.dir);
        let groups = Groups::load(&self.config.dir);
        for one in told {
            let chat = base_of(&one.to);
            let allowed = match one.group {
                true => self.config.messenger_groups && groups.is_allowed(chat),
                false if self.factory.is_none() => self.paired_here(chat),
                false => bindings.for_chat(chat).is_some_and(|binding| Some(&binding.username) == one.user.as_ref()),
            };
            // A messenger that takes no message nobody asked for gets none.
            if allowed && pushable(prefix) {
                self.notice(&one.to, one.lost.says());
            }
        }
        self.note_unfinished();
    }

    /// Writes down the answers under way and the messages waiting for them, so a bridge started after
    /// this one says what it dropped. A group's owed answer is read back instead ([`Self::take_up_owed`]).
    fn note_unfinished(&mut self) {
        let mut under_way: Vec<(String, String, Lost)> = Vec::new();
        for (thread, turn) in &self.turns {
            let owed = self.threads.owed.contains_key(thread);
            let waiting = self.queued.contains_key(thread) || self.group_queue.get(thread).is_some_and(|queue| !queue.is_empty());
            let lost = match (owed, waiting) {
                (false, false) => Lost::Answer,
                (false, true) => Lost::Both,
                (true, true) => Lost::Waiting,
                (true, false) => continue,
            };
            under_way.push((turn.to.clone(), turn.chat.clone(), lost));
        }
        under_way.sort_by(|one, other| one.0.cmp(&other.0));
        // Called at every event: the files below are read only when the list changed.
        let noted = self.noted.iter().skip(self.unsaid.len()).map(|one| (&one.to, one.lost));
        if self.noted.starts_with(&self.unsaid) && noted.eq(under_way.iter().map(|(to, _, lost)| (to, *lost))) {
            return;
        }
        let groups = Groups::load(&self.config.dir);
        let bindings = crate::bindings::Bindings::load(&self.config.dir);
        let mut now = self.unsaid.clone();
        for (to, chat, lost) in under_way {
            let chat = base_of(&chat);
            let user = bindings.for_chat(chat).map(|binding| binding.username.clone());
            now.push(Unfinished { to, group: groups.is_allowed(chat), user, lost });
        }
        if now == self.noted {
            return;
        }
        let file = self.config.dir.join(UNFINISHED_FILE);
        let written = if now.is_empty() {
            std::fs::remove_file(&file).or_else(|err| if err.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(err) })
        } else {
            serde_json::to_string(&now).map_err(std::io::Error::other).and_then(|text| crate::store::write_private(&file, &text))
        };
        match written {
            Ok(()) => self.noted = now,
            Err(err) => eprintln!("ragon chat: the answers under way could not be written down: {err}"),
        }
    }

    /// Keeps one private message of a logged bridge while `[features] message_log` is on (KW-6).
    /// What goes wrong is said without the message, which is delivered either way.
    fn log_message(&self, direction: Direction, chat: &str, text: &str) {
        if !self.config.message_log || !crate::msglog::is_logged(chat) {
            return;
        }
        let sender = match direction {
            Direction::In => chat.split_once(':').map_or(chat, |(_, rest)| rest.rsplit('/').next().unwrap_or(rest)),
            Direction::Out => "ragon",
        };
        if !self.message_log.record((self.clock)(), direction, chat, sender, text) {
            eprintln!("ragon chat: the message log could not be written ({} failures so far)", self.message_log.failures());
        }
    }

    fn log_inbound(&self, message: &Inbound) {
        match message {
            Inbound::Text { chat, text } | Inbound::WecomText { chat, text, .. } => self.log_message(Direction::In, chat, text),
            Inbound::Media { chat, text, attachments, dropped } => {
                let names: Vec<String> = attachments.iter().map(|m| format!("{} ({} bytes)", m.name, m.bytes.len())).collect();
                self.log_message(Direction::In, chat, &format!("{text}\n[attachments: {}; dropped: {}]", names.join(", "), dropped.join(", ")));
            }
            Inbound::Stop { chat } => self.log_message(Direction::In, chat, "[stop]"),
            Inbound::Answer { chat, choice, .. } | Inbound::WecomAnswer { chat, choice, .. } => {
                self.log_message(Direction::In, chat, &format!("[approval answer: option {}]", choice.saturating_add(1)));
            }
            // Groups keep their own log, and no logged bridge answers a node pairing.
            Inbound::WecomGroup { .. } | Inbound::Group { .. } | Inbound::GroupStop { .. } | Inbound::GroupAnswer { .. } | Inbound::NotShown { .. } | Inbound::ReportDone { .. } | Inbound::NodePairAnswer { .. } => {}
        }
    }

    fn log_outbound(&self, out: &Outbound) {
        let text = match out {
            Outbound::Message { markdown, .. } | Outbound::Report { markdown, .. } => markdown.clone(),
            Outbound::Notice { text, .. } => text.clone(),
            Outbound::Approval { text, options, .. } => format!("{text}\n[options: {}]", options.join(" | ")),
            Outbound::File { name, bytes, .. } => format!("[file: {name} ({} bytes)]", bytes.len()),
            Outbound::RepoTypedRefusal { .. } => "[refused: repository work happens in the app]".to_string(),
            // Not messages of their own: drafts, callback ids, closings, names and the end of a turn.
            Outbound::WecomCallback { .. } | Outbound::Draft { .. } | Outbound::RepoNotice { .. } | Outbound::NodePairApproval { .. }
            | Outbound::ApprovalClosed { .. } | Outbound::ThreadNamed { .. } | Outbound::TurnEnded { .. } => return,
        };
        self.log_message(Direction::Out, out.chat(), &text);
    }

    fn send(&self, out: Outbound) {
        self.log_outbound(&out);
        if let Some(adapter) = self.adapters.get(adapter_of(out.chat())) {
            let _ = adapter.send(out);
        }
    }

    /// An approval is over: the adapter shows the outcome, and its nonce is remembered as closed.
    fn close(&mut self, chat: String, to: String, id: String, outcome: &str) {
        self.retire(chat, &id);
        self.send(Outbound::ApprovalClosed { chat: to, id, outcome: outcome.to_string() });
    }

    /// Takes a question off the books; what its card says may follow ([`Self::close_when_sent`]).
    fn retire(&mut self, chat: String, id: &str) {
        self.refusal_told.retain(|(approval, _)| approval != id);
        self.closed.push_back(id.to_string());
        while self.closed.len() > 200 {
            self.closed.pop_front();
        }
        self.by_name.remove(id);
        self.cards.remove(id);
        self.late.insert(chat);
    }

    fn notice(&self, chat: &str, text: impl Into<String>) {
        self.send(Outbound::Notice { chat: chat.to_string(), text: text.into() });
    }

    /// Replaces the clock the group records read (seconds since the epoch).
    pub fn with_clock(mut self, clock: Box<dyn Fn() -> u64 + Send>) -> Hub {
        self.clock = clock;
        self
    }

    /// Replaces the clock the silence rule reads (milliseconds since the epoch).
    pub fn with_silence_clock(mut self, clock: Box<dyn Fn() -> u64 + Send>) -> Hub {
        self.silence_clock = clock;
        self
    }

    /// Runs until both channels close.
    pub async fn run(self, inbound: mpsc::UnboundedReceiver<Inbound>, events: mpsc::UnboundedReceiver<Value>) {
        self.run_with_kakao(inbound, events, None, None).await;
    }

    pub(crate) async fn run_with_kakao(mut self, mut inbound: mpsc::UnboundedReceiver<Inbound>, mut events: mpsc::UnboundedReceiver<Value>, mut kakao: Option<mpsc::Receiver<Inbound>>, mut started: Option<mpsc::UnboundedReceiver<StartedAdapter>>) {
        self.remove_old_marks();
        let mut legacy_open = true;
        let mut settled = self.settled.take();
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut reports = tokio::time::interval_at(tokio::time::Instant::now() + self.config.report_interval, self.config.report_interval);
        reports.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut pairs = tokio::time::interval_at(tokio::time::Instant::now() + self.config.pair_interval, self.config.pair_interval);
        pairs.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut node_pairs = tokio::time::interval(Duration::from_secs(30));
        node_pairs.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut repo_notices = tokio::time::interval_at(
            tokio::time::Instant::now() + self.config.repo_notice_interval,
            self.config.repo_notice_interval,
        );
        repo_notices.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                Some((to, id, outcome)) = async { settled.as_mut()?.recv().await }, if settled.is_some() => self.send(Outbound::ApprovalClosed { chat: to, id, outcome }),
                adapter = async { started.as_mut()?.recv().await }, if started.is_some() => match adapter {
                    Some((name, sender, ready)) => {
                        self.add_adapter(name, sender);
                        let _ = ready.send(());
                    }
                    None => started = None,
                },
                message = inbound.recv(), if legacy_open => match message {
                    Some(message) => self.accept(message).await,
                    None if kakao.is_none() => break,
                    None => legacy_open = false,
                },
                message = async { kakao.as_mut()?.recv().await }, if kakao.is_some() => match message {
                    Some(message) => self.accept(message).await,
                    None if !legacy_open => break,
                    None => kakao = None,
                },
                event = events.recv() => match event {
                    Some(event) => self.on_event(event).await,
                    None => break,
                },
                _ = tick.tick() => {
                    self.on_tick();
                    self.look_again().await;
                }
                _ = pairs.tick() => if !self.stops() { self.push_pending_pairs().await },
                _ = node_pairs.tick() => if !self.stops() { self.push_node_pairs().await },
                // A stopped bridge reaches nobody, so nothing is taken or marked as seen.
                _ = repo_notices.tick() => {
                    self.push_repo_notices().await;
                    self.push_sync_notices().await;
                },
                // A stopped bridge reaches nobody, so nothing is marked as seen.
                _ = reports.tick() => {
                    if !self.stops() { self.tell_held_back(); }
                    self.push_reports().await;
                    self.push_automation_reports().await;
                }
            }
            self.note_unfinished();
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

    async fn accept(&mut self, message: Inbound) {
        self.accepted = Some(Instant::now());
        self.on_inbound(message).await;
        self.accepted = None;
    }

    pub async fn on_inbound(&mut self, message: Inbound) {
        self.take_message(message).await;
        self.note_unfinished();
    }

    async fn take_message(&mut self, message: Inbound) {
        // CHAT §3: read every minute and at every message. `airgap_read` stays the tick's clock.
        self.airgapped = (self.airgap)();
        if self.stops() {
            match message {
                Inbound::Text { chat, .. } | Inbound::Media { chat, .. } | Inbound::Group { chat, .. } => self.tell_stopped(&chat),
                // WeCom's renderer holds a slot for each message until its callback comes back.
                Inbound::WecomText { chat, request, .. } | Inbound::WecomAnswer { chat, request, .. } | Inbound::WecomGroup { chat, request, .. } => {
                    self.send(Outbound::WecomCallback { chat: chat.clone(), request });
                    self.tell_stopped(&chat);
                }
                _ => {}
            }
            return;
        }
        // A group is only spoken to through `Inbound::Group`: any other message naming an allowed
        // group's key would get a turn with no sender role, so it is dropped here.
        let named = match &message {
            Inbound::WecomText { chat, .. } | Inbound::WecomAnswer { chat, .. } | Inbound::Text { chat, .. } | Inbound::Media { chat, .. } | Inbound::Stop { chat } | Inbound::Answer { chat, .. } | Inbound::NodePairAnswer { chat, .. } => Some(chat),
            Inbound::WecomGroup { .. } | Inbound::Group { .. } | Inbound::GroupStop { .. } | Inbound::GroupAnswer { .. } | Inbound::NotShown { .. } | Inbound::ReportDone { .. } => None,
        };
        if let Some(chat) = named
            && (crate::wecom::group_of(chat).is_some() || Groups::load(&self.config.dir).is_allowed(chat))
        {
            return;
        }
        self.log_inbound(&message);
        match message {
            Inbound::WecomText { chat, request, text } => {
                self.send(Outbound::WecomCallback { chat: chat.clone(), request });
                self.on_text(chat, text).await;
            }
            Inbound::WecomAnswer { chat, request, approval, choice } => {
                self.send(Outbound::WecomCallback { chat: chat.clone(), request });
                self.answer(&chat, &approval, choice);
            }
            Inbound::WecomGroup { chat, request, input } => {
                let sender = request.member.clone();
                self.send(Outbound::WecomCallback { chat: chat.clone(), request });
                if !crate::wecom::group_member(&self.config.dir, &chat, &sender) {
                    if Groups::load(&self.config.dir).is_allowed(&chat) {
                        self.refuse(&chat, &sender, "not-a-member");
                    }
                    return;
                }
                match input {
                    WecomGroupInput::Text(text) => self.group_message(&chat, &chat, &sender, true, &text).await,
                    WecomGroupInput::Stop => self.stop_group(&chat, &chat).await,
                    WecomGroupInput::Answer { .. } => {}
                }
            }
            Inbound::Text { chat, text } => self.on_text(chat, text).await,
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
            Inbound::Stop { chat } => self.stop(&chat, &chat).await,
            Inbound::Answer { chat, approval, choice } => self.answer(&chat, &approval, choice),
            Inbound::GroupStop { chat, sender } if self.config.messenger_groups => {
                let (chat, to) = place(chat);
                if !Groups::load(&self.config.dir).is_allowed(&chat) {
                    return;
                }
                self.confirm_owner(&chat, &sender).await;
                if self.group_role(&chat, &sender) == Role::Member {
                    self.stop_group(&chat, &to).await;
                } else {
                    self.refuse(&chat, &sender, "stop");
                }
            }
            Inbound::GroupAnswer { chat, sender, approval, choice } if self.config.messenger_groups => {
                let (chat, to) = place(chat);
                self.confirm_owner(&chat, &sender).await;
                self.group_answer(&chat, &to, &sender, &approval, choice);
            }
            Inbound::Group { chat, sender, tagged, text } if self.config.messenger_groups => {
                let (chat, to) = place(chat);
                self.group_message(&chat, &to, &sender, tagged, &text).await;
            }
            Inbound::Group { .. } | Inbound::GroupAnswer { .. } | Inbound::GroupStop { .. } => {}
            Inbound::ReportDone { id, unsent } => self.report_done(id, unsent),
            Inbound::NotShown { chat, approval } => {
                if self.approvals.get(&approval).is_some_and(|pending| pending.to == chat) {
                    self.resolve(&approval, Reply::Decline);
                    self.notice(&chat, NOT_SHOWN);
                }
            }
            Inbound::NodePairAnswer { chat, identity, approval, choice } => {
                self.answer_node_pair(&chat, &identity, &approval, choice).await;
            }
        }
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
        if self.expired_cards.remove(&chat) {
            self.save_cards();
            if card_reply(trimmed) {
                self.notice(&chat, "That question expired when the bridge restarted, so your reply answered nothing. Ask again.");
                return;
            }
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

    /// A group message (GR-1, GR-3, GR-4, GR-10). A group not allowed is told one line, once, and
    /// then ignored unstored; an untagged message is dropped; a tagged one becomes a turn in the
    /// group's one thread, with the role of its own sender read when the turn starts.
    async fn group_message(&mut self, chat: &str, to: &str, sender: &str, tagged: bool, text: &str) {
        let groups = Groups::load(&self.config.dir);
        let Some(group) = groups.group(chat).cloned() else {
            if Groups::tell_unknown(&self.config.dir, chat) {
                self.notice(to, crate::groups::unknown_group(chat));
            }
            return;
        };
        let text = text.trim();
        if !tagged || text.is_empty() {
            return;
        }
        self.confirm_owner(chat, sender).await;
        if is_group_stop(text) {
            if self.group_role(chat, sender) == Role::Member {
                self.stop_group(chat, to).await;
            } else {
                self.refuse(chat, sender, "stop");
            }
            return;
        }
        // A typed yes or no while the group's task asks (GR-7).
        if self.group_text_answer(chat, to, sender, text) {
            return;
        }
        // Size (GR-12): 8,000 characters reach the model.
        let text = crate::grouplog::cut_for_model(text);
        let role = self.group_role(chat, sender);
        // Fail closed (GR-9): without the answers-only link, an answers-only sender gets no turn,
        // no thread and no queue place.
        if role != Role::Member && self.answers.is_none() {
            if self.refuse(chat, sender, "not-a-member") {
                crate::grouplog::record(&self.config.dir, (self.clock)(), chat, sender, role.as_str(), crate::grouplog::Way::In, &text);
            }
            return;
        }
        if role != Role::Member {
            if off_node(adapter_of(chat)) && self.airgapped {
                self.notice(to, airgap_pause(adapter_of(chat)));
                return;
            }
            // GR-11: counted per user and per group, and only here: a member's task is not.
            let now = (self.clock)();
            let (line, kind) = match self.rate.check_answers(chat, sender, now) {
                crate::groups::RateVerdict::Allowed => (None, ""),
                crate::groups::RateVerdict::User { tell } => (tell.then_some(crate::groups::USER_OVER_LIMIT), "refused-rate-user"),
                crate::groups::RateVerdict::Group { tell } => (tell.then_some(crate::groups::GROUP_OVER_LIMIT), "refused-rate-group"),
            };
            if kind.is_empty() {
                // The count stays only when a turn started: a busy or unreachable backend costs nothing.
                if self.answers_turn(chat, to, sender, &text).await {
                    crate::grouplog::record(&self.config.dir, now, chat, sender, role.as_str(), crate::grouplog::Way::In, &text);
                } else {
                    self.rate.refund_answers(chat, sender, now);
                }
            } else {
                // A refusal is audited (GR-15), up to the hourly count of lines; the line to the
                // group is said once an hour.
                self.refuse(chat, sender, kind);
                if let Some(line) = line {
                    self.notice(to, line);
                }
            }
            return;
        }
        crate::grouplog::record(&self.config.dir, (self.clock)(), chat, sender, role.as_str(), crate::grouplog::Way::In, &text);
        // The air gap holds in a group as in a chat (CHAT §3).
        if off_node(adapter_of(chat)) && self.airgapped {
            self.notice(to, airgap_pause(adapter_of(chat)));
            return;
        }
        if !self.current_open_here(chat, to).await {
            return;
        }
        let folder = group.folder.as_ref().map(|folder| folder.path.as_str());
        if self.group_command(chat, to, &text, folder).await {
            return;
        }
        let thread = match self.ensure_group_thread(chat, &group.name, folder).await {
            Ok(thread) => thread,
            // `ragon web` starts work only in a checkout it made and still has.
            Err(err) if folder.is_some() && err.contains("chat-work") => {
                self.notice(to, "This group's folder is not there any more, so nothing was started. The owner sets it again on the primary with `ragon chat <messenger> group folder set <group> <organization>/<repository>`.");
                return;
            }
            Err(err) => {
                self.not_opened(to, "Ragon is not reachable right now", &err);
                return;
            }
        };
        let input = text_input(&text);
        if self.turns.contains_key(&thread) {
            let waiting = self.group_queue.entry(thread).or_default();
            if waiting.len() >= GROUP_QUEUE_PER_THREAD || waiting.iter().filter(|(_, _, from, _)| from == sender).count() >= GROUP_QUEUE_PER_SENDER {
                self.notice(to, "Too many messages are waiting here: ask again when the current answer is done.");
                return;
            }
            waiting.push_back((chat.to_string(), to.to_string(), sender.to_string(), input));
            self.note_unfinished();
            self.notice(to, "Noted: this goes in as soon as the current answer is done.");
            return;
        }
        self.start_group_turn(chat, to, &thread, role, sender, input).await;
    }

    /// `/night add` and `/auto pause|resume|run` of a member (GR-8), only for the group's own folder and
    /// only once a member confirmed. False when `text` is neither command.
    async fn group_command(&mut self, chat: &str, to: &str, text: &str, folder: Option<&str>) -> bool {
        let (word, rest) = text.split_once(char::is_whitespace).map_or((text, ""), |(word, rest)| (word, rest.trim()));
        // The word may carry the bot's name in a group (`/night@Bot`).
        let command = word.split('@').next().unwrap_or_default().to_ascii_lowercase();
        if !matches!(command.as_str(), "/night" | "/auto") {
            return false;
        }
        let Some(folder) = folder else {
            self.notice(to, "This group has no folder, so nothing can be queued or run from here. The owner sets one on the primary with `ragon chat <messenger> group folder set <group> <organization>/<repository>`.");
            return true;
        };
        if command == "/night" {
            match rest.split_once(char::is_whitespace) {
                Some(("add", task)) if !task.trim().is_empty() => self.group_night_add(chat, to, folder, task.trim()).await,
                _ => self.notice(to, "/night add <task> queues a task for Night Shift tonight, in this group's folder."),
            }
            return true;
        }
        match parse_auto_op(rest) {
            Ok(AutoOp::List | AutoOp::Show(_)) => self.notice(to, "Here you can pause, resume or run an automation of this group's folder. See the list in Ragon."),
            Ok(op) => self.group_auto(chat, to, folder, op).await,
            Err(help) => self.notice(to, help),
        }
        true
    }

    async fn group_night_add(&mut self, chat: &str, to: &str, folder: &str, task: &str) {
        let open = match self.agent_for(chat).web("/api/night/repos", None).await {
            Ok(value) => value.get("repos").and_then(Value::as_array).is_some_and(|repos| repos.iter().any(|repo| repo["path"].as_str() == Some(folder))),
            Err(err) => {
                self.notice(to, format!("Night Shift's repositories could not be read: {err}"));
                return;
            }
        };
        if !open {
            self.notice(to, "Night Shift does not work in this group's folder. The owner adds the folder to `night_repos` under `[chat]` in the node's configuration.");
            return;
        }
        let text = format!("Queue this for Night Shift tonight, in this group's folder?\n\n{}\n\nOnly the owner or a named member can answer this.", night_task(task));
        self.group_confirm((chat, to), folder, Local::NightAdd { task: task.to_string() }, text, "Queue it", Reply::Answer(folder.to_string()));
    }

    async fn group_auto(&mut self, chat: &str, to: &str, folder: &str, op: AutoOp) {
        let (verb, id) = match &op {
            AutoOp::Pause(id) => ("Pause", id),
            AutoOp::Resume(id) => ("Resume", id),
            AutoOp::Run(id) => ("Run", id),
            AutoOp::List | AutoOp::Show(_) => return,
        };
        match self.agent_for(chat).web("/api/automations", None).await {
            Ok(listed) if automation_in_folder(&listed, id, folder) => {
                let text = format!("{verb} the automation {}?\n\nOnly the owner or a named member can answer this.", named(id));
                self.group_confirm((chat, to), folder, Local::AutoOp { op }, text, "Yes", Reply::Approve);
            }
            Ok(_) => self.notice(to, format!("No automation \"{id}\" belongs to this group's folder.")),
            Err(err) => self.notice(to, format!("Scheduled automations could not be read: {err}")),
        }
    }

    /// The bridge's own question to a group, answered as its task's approvals are (GR-7).
    fn group_confirm(&mut self, (chat, to): (&str, &str), folder: &str, local: Local, text: String, yes: &str, reply: Reply) {
        if !fits(adapter_of(chat), &text) {
            self.notice(to, TOO_LONG_TO_APPROVE);
            return;
        }
        self.next_approval += 1;
        let id = ragon_web_server::auth::random_hex(8);
        let thread = self.current(chat).unwrap_or_default();
        self.offer(
            id,
            Pending {
                chat: chat.to_string(),
                to: to.to_string(),
                thread,
                request: Value::Null,
                method: "local/group".to_string(),
                params: Value::Null,
                replies: vec![reply, Reply::Decline],
                free_text: false,
                deadline: Instant::now() + self.config.approval_timeout,
                seq: self.next_approval,
                local: Some(local),
                link: None,
                group: Some(GroupAsk { folder: folder.to_string(), owner_only: false }),
            },
            text,
            vec![yes.to_string(), "Cancel".to_string()],
        );
    }

    /// Writes a refusal in the group's log (GR-15); false when `sender` or the group is over the
    /// hourly count, which is itself written once an hour.
    fn refuse(&mut self, chat: &str, sender: &str, kind: &str) -> bool {
        let now = (self.clock)();
        let (admitted, kind) = match self.limiter.admit(chat, sender, now) {
            crate::grouplog::Admit::Yes => (true, kind),
            crate::grouplog::Admit::No { first: true } => (false, "rate-limit"),
            crate::grouplog::Admit::No { first: false } => return false,
        };
        crate::grouplog::refusal(&self.config.dir, now, chat, sender, kind);
        admitted
    }

    /// Whether `sender` is the owner: the identity a pairing bound on this messenger, and, with
    /// accounts on, bound to the account that owns this home by a binding the primary said still
    /// stands ([`Hub::confirm_owner`], asked first): one revoked, or not confirmed, is no owner's.
    fn is_owner(&self, chat: &str, sender: &str) -> bool {
        let Some(binding) = crate::bindings::Bindings::load(&self.config.dir).get(adapter_of(chat), sender).cloned() else { return false };
        self.factory.is_none()
            || (self.confirmed.contains(&binding.key) && self.owner.as_ref().and_then(|owner| owner()).is_some_and(|owner| binding.username == owner))
    }

    /// The role of `sender` in `chat` now (GR-2, GR-10).
    fn group_role(&self, chat: &str, sender: &str) -> Role {
        Groups::load(&self.config.dir).role(chat, sender, self.is_owner(chat, sender))
    }

    async fn start_group_turn(&mut self, chat: &str, to: &str, thread: &str, role: Role, sender: &str, mut input: Value) {
        let groups = Groups::load(&self.config.dir);
        let Some(group) = groups.group(chat) else { return };
        let index = group.members.iter().position(|member| member == sender)
            .or_else(|| self.is_owner(chat, sender).then_some(group.members.len()));
        let Some(number) = index.map(|index| index + 1) else { return };
        if let Some(text) = input[0]["text"].as_str() {
            input[0]["text"] = json!(crate::grouplog::cut_for_model(&format!("Member {number}: {text}")));
        }
        self.start_turn(chat, to, thread, input).await;
        if let Some(turn) = self.turns.get_mut(thread) {
            turn.role = Some(role);
            turn.sender = Some(sender.to_string());
        }
        self.owe(thread);
    }

    /// Writes down that a Telegram group is owed the answer of the turn running on `thread`, so a
    /// bridge that restarts meanwhile gives it where it was asked. Not knowing of it, it would start
    /// the next question on the running turn, which the agent takes as more words for that one: both
    /// answers would go to the topic of the second (#1181).
    fn owe(&mut self, thread: &str) {
        let Some(turn) = self.turns.get(thread).filter(|turn| turn.role == Some(Role::Member) && adapter_of(&turn.chat) == "telegram") else { return };
        let (Some(id), Some(sender)) = (turn.id.clone(), turn.sender.clone()) else { return };
        self.threads.owed.insert(thread.to_string(), Owed { turn: id, to: turn.to.clone(), sender });
        self.save_threads(None);
    }

    /// The turns whose answers the bridge owed when it stopped, for groups still allowed. They are
    /// read back at the first connection, as after a lost one.
    fn take_up_owed(&mut self) {
        let groups = Groups::load(&self.config.dir);
        let link = self.agent.id();
        for (thread, owed) in self.threads.owed.clone() {
            let (chat, to) = place(owed.to);
            if !self.config.messenger_groups || !groups.is_allowed(&chat) {
                self.threads.owed.remove(&thread);
                continue;
            }
            let mut turn = Turn::new(chat, to, link.clone());
            (turn.id, turn.role, turn.sender, turn.taken_up) = (Some(owed.turn), Some(Role::Member), Some(owed.sender), true);
            self.turns.insert(thread, turn);
        }
    }

    /// A stranger's tag (GR-9): a thread of its own on the answers-only link, so it shares nothing
    /// with the group's thread, the owner's threads or another stranger's tag (GR-10), and a
    /// request of its own is never run with a member's tools. Capped, so a flood is told to wait.
    async fn answers_turn(&mut self, chat: &str, to: &str, sender: &str, text: &str) -> bool {
        let Some(link) = self.answers.clone() else { return false };
        if self.answers_threads.len() >= ANSWERS_RUNNING_MAX {
            // A refusal for capacity is a refusal too (GR-15): audited, though the allowance is refunded.
            self.refuse(chat, sender, "refused-capacity");
            self.notice(to, "Too many questions are being answered right now: ask again in a minute.");
            return false;
        }
        let started = match link.request("thread/start", json!({ "prompt": "ask" })).await {
            Ok(started) => started,
            Err(err) => {
                self.not_opened(to, "Ragon is not reachable right now", &err);
                return false;
            }
        };
        let Some(thread) = started.pointer("/thread/id").and_then(Value::as_str).map(str::to_string) else { return false };
        self.answers_threads.insert(thread.clone());
        self.start_turn(chat, to, &thread, text_input(text)).await;
        if let Some(turn) = self.turns.get_mut(&thread) {
            turn.sender = Some(sender.to_string());
            true
        } else {
            self.answers_threads.remove(&thread);
            false
        }
    }

    /// The link a turn on `thread` for `chat` runs on: the answers-only one for a stranger's.
    fn link_for_turn(&self, chat: &str, thread: &str) -> AgentHandle {
        match &self.answers {
            Some(answers) if self.answers_threads.contains(thread) => answers.clone(),
            _ => self.agent_for(chat),
        }
    }

    /// No thread was opened for a question from `to`, which is told why. The bridge's log has the reason
    /// too, with the messenger and nothing of the chat or the question.
    fn not_opened(&self, to: &str, said: &str, err: &str) {
        self.log_failure(to, "no thread was opened", err);
        self.notice(to, format!("{said}: {err}"));
    }

    /// Why a question from `to` got no answer, with its messenger and nothing of the chat or the question.
    fn log_failure(&self, to: &str, what: &str, err: &str) {
        eprintln!("ragon chat: {}: {what}: {}", adapter_of(to), ragon_log::log_reason(err));
    }

    /// The group's one thread, on the node's own link (a group has no binding), named for the group.
    /// With a folder it works there (GR-6); a thread started for another folder, or for none, is
    /// never continued.
    async fn ensure_group_thread(&mut self, chat: &str, name: &str, folder: Option<&str>) -> Result<String, String> {
        if let Some(thread) = self.current(chat).filter(|thread| self.thread_folder(chat, thread) == folder) {
            if self.is_subscribed(&thread, &self.agent) {
                return Ok(thread);
            }
            match self.agent.request("thread/resume", json!({ "threadId": thread })).await {
                Ok(opened) => {
                    self.follows(&thread, &self.agent.clone(), &opened);
                    return Ok(thread);
                }
                // Its checkout was removed: a new thread starts in the one the folder names now.
                Err(err) if folder.is_some() && err.contains("chat-work") => {}
                Err(err) => return Err(err),
            }
        }
        let start = match folder {
            Some(folder) => json!({ "prompt": "chat-work", "cwd": folder }),
            None => json!({ "prompt": "chat" }),
        };
        let started = match self.agent.request("thread/start", start).await {
            Err(err) if folder.is_none() && err.contains("no prompt named") => self.agent.request("thread/start", json!({ "prompt": "ask" })).await?,
            other => other?,
        };
        let thread = started.pointer("/thread/id").and_then(Value::as_str).ok_or("thread/start named no thread")?.to_string();
        self.follows(&thread, &self.agent.clone(), &started);
        let name = thread_name(name);
        let _ = self.agent.request("thread/name/set", json!({ "threadId": thread, "name": name })).await;
        self.threads.started(chat, ThreadRef { id: thread.clone(), name, folder: folder.map(str::to_string) }, self.config.max_threads);
        self.save_threads(Some(chat));
        Ok(thread)
    }

    /// The folder `thread` of `chat` was started in for a group's tasks, if it was.
    fn thread_folder(&self, chat: &str, thread: &str) -> Option<&str> {
        self.threads.chats.get(chat)?.recent.iter().find(|t| t.id == thread)?.folder.as_deref()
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
            "/stop" => self.stop(chat, chat).await,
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
                let chosen = words.next().and_then(ragon_web_server::ascii_uint::<usize>).and_then(|n| n.checked_sub(1)).and_then(|n| recent.get(n).cloned());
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
                        entry.last_ms = Some((self.silence_clock)());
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
            "/desk" => {
                // After the command word, which may carry the bot's name in a group (`/desk@Bot`).
                let rest = text.trim().split_once(char::is_whitespace).map_or("", |(_, rest)| rest).trim().to_string();
                self.desk(chat, &rest).await;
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
            "/help" | "/start" if self.config.settings.desk_work => self.notice(
                chat, format!("{HELP}\n/desk <task> — work in the desk folder on your machine."),
            ),
            "/help" | "/start" => self.notice(chat, HELP),
            "/pair" => self.pair_again(chat).await,
            "/whoami" | "/sessions" if self.factory.is_none() => self.notice(chat, crate::bindings::NO_ACCOUNTS.to_string()),
            "/whoami" => {
                let line = self.whoami(chat).await;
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

    /// A revoked session: its binding leaves `bindings.json`, unless the identity was paired again since
    /// `key` was read, and its link is dropped, so the open socket closes.
    fn forget_binding(&mut self, kind: &str, identity: &str, key: &str) {
        if crate::bindings::Bindings::replace_if(&self.config.dir, kind, identity, key, None).is_err() {
            eprintln!("ragon chat: could not remove the revoked binding from bindings.json");
        }
        self.agents.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(key);
        self.refused.remove(key);
        self.confirmed.remove(key);
    }

    /// The identity a private chat is bound to, and its binding.
    fn bound(&self, chat: &str) -> Option<(String, crate::bindings::Binding)> {
        let bindings = crate::bindings::Bindings::load(&self.config.dir);
        bindings.for_kind(adapter_of(chat)).find(|(_, binding)| binding.chat == base_of(chat)).map(|(identity, binding)| (identity.to_string(), binding.clone()))
    }

    /// `/whoami`: the account of a pairing the primary says stands. One it says was revoked is no
    /// account's any more, and without its answer nothing is said of whose it is.
    async fn whoami(&mut self, chat: &str) -> String {
        let kind = adapter_of(chat);
        let Some((identity, binding)) = self.bound(chat) else { return crate::bindings::instruction_in(&self.config.dir, kind) };
        match self.binding_stands(&binding.key).await {
            Some(true) => crate::bindings::whoami(&binding.username, &crate::bindings::node_name(&self.config.dir)),
            Some(false) => {
                self.forget_binding(kind, &identity, &binding.key);
                crate::bindings::instruction_in(&self.config.dir, kind)
            }
            None => ACCOUNTS_SILENT.to_string(),
        }
    }

    /// `/sessions`: the chats bound to this chat's user; `/sessions revoke <n>` unbinds one.
    async fn sessions(&mut self, chat: &str, args: &[&str]) -> String {
        let dir = self.config.dir.clone();
        let Some(binding) = crate::bindings::Bindings::load(&dir).for_chat(base_of(chat)).cloned() else {
            return crate::bindings::instruction_in(&self.config.dir, adapter_of(chat));
        };
        let home = dir.parent().and_then(std::path::Path::parent).map(std::path::Path::to_path_buf).unwrap_or_default();
        let Some(primary) = crate::bindings::Primary::load(&dir, &home) else { return "The accounts server is not known to this bridge.".to_string() };
        let Ok(listed) = primary.sessions(&binding.key).await else {
            // A revoked key is refused too: /whoami tells the two apart.
            return if self.binding_stands(&binding.key).await == Some(false) { self.whoami(chat).await } else { "The accounts server did not answer; try again.".to_string() };
        };
        match args {
            ["revoke", n] => {
                let Some((id, kind, identity)) = ragon_web_server::ascii_uint::<usize>(n).and_then(|n| n.checked_sub(1)).and_then(|n| listed.get(n)) else {
                    return "No such session: /sessions lists them.".to_string();
                };
                let held = crate::bindings::Bindings::load(&dir).get(kind, identity).map(|held| held.key.clone());
                match primary.revoke(&binding.key, id).await {
                    Ok(()) => {
                        if let Some(key) = held {
                            self.forget_binding(kind, identity, &key);
                        }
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

    /// `/pair` in a chat that has a binding. A code for one the primary says was revoked never comes
    /// this far: the adapter redeems it as it does a first one, inside its own limits. What comes is
    /// `/pair` alone, or a binding that stood (or could not be asked about) when the adapter looked.
    async fn pair_again(&mut self, chat: &str) {
        let bound = if self.factory.is_some() { self.bound(chat) } else { None };
        if let Some((identity, binding)) = bound
            && self.binding_stands(&binding.key).await == Some(false)
        {
            let kind = adapter_of(chat);
            self.forget_binding(kind, &identity, &binding.key);
            self.notice(chat, crate::bindings::instruction_in(&self.config.dir, kind));
            return;
        }
        self.notice(chat, "This chat is already paired.");
    }

    async fn stop_group(&mut self, chat: &str, to: &str) {
        if !self.config.messenger_groups || (crate::wecom::group_of(chat).is_some() && self.airgapped) {
            return;
        }
        let Some(thread) = self.current(chat) else { return };
        // A group has one thread. Topics are reply destinations, so its queue spans all of them.
        self.group_queue.remove(&thread);
        let Some(turn) = self.turns.get_mut(&thread).filter(|turn| turn.role != Some(Role::AnswersOnly)) else {
            return;
        };
        if turn.stopped {
            return;
        }
        if turn.id.is_none() {
            turn.stop_pending = true;
        } else {
            self.stop(chat, to).await;
        }
    }

    async fn stop(&mut self, chat: &str, to: &str) {
        // The current thread's turn; with none there (`/new` or `/use` while an answer runs), the newest turn
        // this chat still waits for.
        let current = self.current(chat);
        let thread = current.clone().filter(|thread| self.turns.contains_key(thread)).or_else(|| {
            let waiting = self.turns.iter().filter(|(_, turn)| turn.chat == chat && turn.id.is_some());
            waiting.max_by_key(|(_, turn)| turn.started_ms).map(|(thread, _)| thread.clone())
        });
        let Some((thread, turn)) = thread.and_then(|thread| self.turns.get(&thread).and_then(|t| t.id.clone()).map(|turn| (thread, turn))) else {
            if current.is_some() {
                self.notice(to, "Nothing is running.");
            }
            return;
        };
        self.queued.remove(&thread);
        if let Err(err) = self.agent_for(chat).request("turn/interrupt", json!({ "threadId": thread, "turnId": turn })).await {
            self.notice(to, format!("Could not stop it: {err}"));
        } else if let Some(turn) = self.turns.get_mut(&thread) {
            turn.stopped = true;
        }
    }

    /// A message after a long silence goes to a new thread, said in one line (§16.2). Then the
    /// conversation has moved now.
    fn fresh_after_silence(&mut self, chat: &str) {
        let now = (self.silence_clock)();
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

    /// Whether `link`, as it is connected now, sends this bridge `thread`'s events.
    fn is_subscribed(&self, thread: &str, link: &AgentHandle) -> bool {
        self.subscribed.get(thread).is_some_and(|on| on.is(link))
    }

    /// This bridge gets `thread`'s events over `link` from now on; `opened` is the answer that says so.
    fn follows(&mut self, thread: &str, link: &AgentHandle, opened: &Value) {
        self.subscribed.insert(thread.to_string(), link.id());
        if ragon_web_server::phone_browser::asks_only_mcp(opened) {
            self.asks_only_mcp.insert(thread.to_string());
        } else {
            self.asks_only_mcp.remove(thread);
        }
    }

    async fn ensure_thread(&mut self, chat: &str, first: &str) -> Result<String, String> {
        if let Some(thread) = self.current(chat) {
            let link = self.agent_for(chat);
            if !self.is_subscribed(&thread, &link) {
                let opened = link.request("thread/resume", json!({ "threadId": thread })).await?;
                self.follows(&thread, &link, &opened);
            }
            return Ok(thread);
        }
        // `chat`: Ask with the phone block (RAGON_CHAT §16.3); `ask` from a `ragon web` without it.
        let started = match self.agent_for(chat).request("thread/start", json!({ "prompt": "chat", "windowTools": ["automation_update"] })).await {
            Err(err) if err.contains("no prompt named") || err.contains("window tool") => self.agent_for(chat).request("thread/start", json!({ "prompt": "ask" })).await?,
            other => other?,
        };
        let thread = started.pointer("/thread/id").and_then(Value::as_str).ok_or("thread/start named no thread")?.to_string();
        self.follows(&thread, &self.agent_for(chat), &started);
        let name = thread_name(first);
        let _ = self.agent_for(chat).request("thread/name/set", json!({ "threadId": thread, "name": name })).await;
        if topic_of(chat).is_some() {
            self.send(Outbound::ThreadNamed { chat: chat.to_string(), name: name.clone() });
        }
        self.threads.started(chat, ThreadRef { id: thread.clone(), name, folder: None }, self.config.max_threads);
        self.save_threads(Some(chat));
        Ok(thread)
    }

    /// Whether `thread` is at `/airgapped on`: its own level, its folder's or the user's, the
    /// strictest as `ragon web` resolves them. `None` when `ragon web` gave no answer naming this
    /// thread, as an older one gives only the user's level.
    async fn thread_sealed(&mut self, thread: &str) -> Option<bool> {
        level_on(&self.agent_for_thread(thread), thread).await
    }

    /// Nothing more of `thread`'s running answer goes to its messenger, which is told so once.
    fn withhold(&mut self, thread: &str) {
        let Some(turn) = self.turns.get_mut(thread).filter(|turn| !turn.withheld) else { return };
        turn.withheld = true;
        let to = turn.to.clone();
        self.send(Outbound::TurnEnded { chat: to.clone() });
        self.notice(&to, airgap_withheld(adapter_of(&to)));
    }

    /// At every tick with an off-node answer running: the user's level, and every
    /// `thread_airgap_interval` its thread's own, asked beside the loop so that no answer waits.
    fn withhold_sealed(&mut self) {
        let running: Vec<String> = self.turns.iter().filter(|(_, turn)| !turn.withheld && off_node(adapter_of(&turn.chat))).map(|(thread, _)| thread.clone()).collect();
        if running.is_empty() {
            return;
        }
        self.airgapped = (self.airgap)();
        for thread in running {
            let Some(turn) = self.turns.get_mut(&thread) else { continue };
            if self.airgapped || turn.sealed.load(Ordering::SeqCst) {
                self.withhold(&thread);
                continue;
            }
            // The count says whether the last question is still open.
            if turn.level_asked.elapsed() < self.config.thread_airgap_interval || Arc::strong_count(&turn.sealed) > 1 {
                continue;
            }
            turn.level_asked = Instant::now();
            let sealed = turn.sealed.clone();
            let agent = self.agent_for_thread(&thread);
            tokio::spawn(async move {
                if level_on(&agent, &thread).await == Some(true) {
                    sealed.store(true, Ordering::SeqCst);
                }
            });
        }
    }

    /// Whether the end of `thread`'s turn stays on this machine: the levels are read now, not as they
    /// were when it began. Without an answer about the thread nothing is sent (SIGNAL §11, fail closed).
    async fn ends_withheld(&mut self, thread: &str) -> bool {
        let Some(turn) = self.turns.get(thread).filter(|turn| off_node(adapter_of(&turn.chat))) else { return false };
        if turn.withheld {
            return true;
        }
        let to = turn.to.clone();
        self.airgapped = (self.airgap)();
        let level = if self.airgapped { Some(true) } else { self.thread_sealed(thread).await };
        match level {
            Some(false) => return false,
            Some(true) => self.withhold(thread),
            None => {
                self.send(Outbound::TurnEnded { chat: to.clone() });
                let name = messenger_name(adapter_of(&to));
                self.notice(&to, format!("Ragon's web server did not say whether this thread is air-gapped, so its answer was not sent to {name}. It is in the thread in Ragon, on your machine."));
            }
        }
        true
    }

    /// Whether a message that waited for `thread` may start a turn now. The air gap and the thread's
    /// own level are read again, not as they were when it waited: an off-node messenger starts
    /// nothing at `/airgapped on`, and nothing when the web server does not say (SIGNAL §11, fail
    /// closed). The chat is told when it may not.
    async fn waiting_may_start(&mut self, chat: &str, to: &str, thread: &str) -> bool {
        let adapter = adapter_of(chat);
        if !off_node(adapter) {
            return true;
        }
        self.airgapped = (self.airgap)();
        if self.airgapped {
            self.notice(to, airgap_pause(adapter));
            return false;
        }
        match self.thread_sealed(thread).await {
            Some(false) => true,
            Some(true) => {
                if let Some(entry) = self.threads.chats.get_mut(chat).filter(|entry| entry.current.as_deref() == Some(thread)) {
                    entry.current = None;
                }
                self.save_threads(Some(chat));
                let name = messenger_name(adapter);
                self.notice(to, format!("This thread is air-gapped (/airgapped on in Ragon), so it isn't used from {name}; a waiting message was not sent. The next one starts a new thread."));
                false
            }
            None => {
                self.notice(to, "Ragon's web server did not say whether this thread is air-gapped, so a waiting message was not sent.");
                false
            }
        }
    }

    /// Whether the chat's current thread may take a message from here (SIGNAL §11): an off-node
    /// messenger does not use a thread at `/airgapped on`, and leaves it, so the next message
    /// starts a new one; without an answer nothing is sent and the thread is kept. Matrix stays
    /// on this machine and is not asked, as at the user's `/airgapped on`.
    async fn current_open_here(&mut self, chat: &str, to: &str) -> bool {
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
                    to,
                    format!("This thread is air-gapped (/airgapped on in Ragon), so it isn't used from {name}; nothing was sent. Your next message starts a new thread."),
                );
                false
            }
            None => {
                if self.factory.is_some()
                    && let Some((identity, binding)) = self.bound(chat)
                    && self.binding_stands(&binding.key).await == Some(false)
                {
                    self.forget_binding(adapter, &identity, &binding.key);
                    self.notice(to, crate::bindings::instruction_in(&self.config.dir, adapter));
                } else {
                    self.notice(to, "Ragon's web server did not say whether this thread is air-gapped, so nothing was sent. Try again in a moment.");
                }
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
        if !self.current_open_here(chat, chat).await {
            return;
        }
        let thread = match self.ensure_thread(chat, text).await {
            Ok(thread) => thread,
            Err(err) if err.contains(crate::agent::FORBIDDEN_ERROR) => {
                self.other_account(chat);
                return;
            }
            Err(err) => {
                self.not_opened(chat, "Ragon is not reachable right now", &err);
                return;
            }
        };
        self.deliver(chat, &thread, text_input(text)).await;
    }

    /// `/desk <task>` (DESK_WORK DK-7, row DW6): a new thread that works in the folder the user chose
    /// on the primary. The phone names no folder and no fallback exists: `ragon web` refuses the
    /// start when nothing usable is chosen, and the refusal is what the phone reads. Only the
    /// owner's chat, and not at `/airgapped on`, since the result is offered back through the
    /// messenger. What the task makes comes back through `offer_files` like any file: named in the
    /// answer, sent only after the user taps "Send it".
    async fn desk(&mut self, chat: &str, task: &str) {
        if !self.config.settings.desk_work {
            self.notice(chat, ragon_web_server::desk_phone::DISABLED);
            return;
        }
        if task.is_empty() {
            self.notice(chat, "Say the task after the command: /desk make a one-page summary of notes.docx");
            return;
        }
        // Asked here and now, not through `owner_chats`: a person is waiting, so the silence a
        // background push ran into does not answer for the primary.
        let owners = !self.chat_refused(chat) && self.owner_bound(chat);
        let stands = if owners && self.factory.is_some() {
            let key = crate::bindings::Bindings::load(&self.config.dir).for_chat(base_of(chat)).map(|binding| binding.key.clone());
            let stands = match key {
                Some(key) => self.binding_stands(&key).await,
                None => Some(false),
            };
            self.primary_silent = stands.is_none().then(Instant::now);
            stands
        } else {
            Some(owners)
        };
        match stands {
            Some(true) => {}
            Some(false) => {
                self.notice(chat, "Desk work from the phone is for the owner of this machine's account.");
                return;
            }
            None => {
                self.notice(chat, ACCOUNTS_SILENT);
                return;
            }
        }
        if self.airgapped {
            self.notice(chat, "The air gap is on, so desk work from the phone is off: its files could not be sent back.");
            return;
        }
        self.fresh_after_silence(chat);
        if !self.current_open_here(chat, chat).await {
            return;
        }
        let started = self.agent_for(chat).request("thread/start", json!({ "prompt": "desk-work" })).await;
        let thread = match started.as_ref().map(|result| result.pointer("/thread/id").and_then(Value::as_str)) {
            Ok(Some(id)) => id.to_string(),
            Ok(None) => {
                self.notice(chat, "Desk work did not start: Ragon named no thread.");
                return;
            }
            Err(err) if err.contains(crate::agent::FORBIDDEN_ERROR) => {
                self.other_account(chat);
                return;
            }
            Err(err) => {
                self.not_opened(chat, "Desk work did not start", &err);
                return;
            }
        };
        self.subscribed.insert(thread.clone(), self.agent_for(chat).id());
        let name = thread_name(task);
        let _ = self.agent_for(chat).request("thread/name/set", json!({ "threadId": thread, "name": name })).await;
        if topic_of(chat).is_some() {
            self.send(Outbound::ThreadNamed { chat: chat.to_string(), name: name.clone() });
        }
        self.threads.started(chat, ThreadRef { id: thread.clone(), name, folder: None }, self.config.max_threads);
        self.save_threads(Some(chat));
        self.deliver(chat, &thread, text_input(task)).await;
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
        if !self.current_open_here(chat, chat).await {
            return;
        }
        let thread = match self.ensure_thread(chat, first).await {
            Ok(thread) => thread,
            Err(err) => {
                self.not_opened(chat, "Ragon is not reachable right now", &err);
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
            // The final turn after a time-out is not added to, nor one whose answer is withheld: the
            // message waits for the next one.
            let expected = turn.id.clone().filter(|_| !turn.watch.final_turn && !turn.withheld);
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
                self.note_unfinished();
                self.notice(chat, "Noted: this goes in as soon as the current answer is done.");
            }
            return;
        }
        self.start_turn(chat, chat, thread, input).await;
    }

    /// The folder of the browser marks, when phone turns may browse.
    fn browser_marks(&self) -> Option<PathBuf> {
        let home = self.config.browser_home.as_deref().filter(|home| ragon_web_server::phone_browser::on(home))?;
        Some(self.config.browser_marks.clone().unwrap_or_else(|| ragon_airgapped::bridge_marks_dir(home)))
    }

    /// Marks the turn about to start as a phone's, so that the thread's browser works in it. A group
    /// gets no mark: nobody there may approve. Without a mark the answer goes on, without a browser.
    fn mark_browser(&self, chat: &str, thread: &str) {
        let Some(marks) = self.browser_marks() else { return };
        if Groups::load(&self.config.dir).is_allowed(chat) {
            return;
        }
        if let Err(err) = ragon_airgapped::mark_bridge_thread(&marks, thread, &ragon_web_server::auth::random_hex(32)) {
            eprintln!("ragon chat: this answer has no browser: {err}");
        }
    }

    /// The turn is over. Done with the switch off as well, for it may have been on when it began.
    fn unmark_browser(&self, thread: &str) {
        if let Some(home) = self.config.browser_home.as_deref() {
            let marks = self.config.browser_marks.clone().unwrap_or_else(|| ragon_airgapped::bridge_marks_dir(home));
            ragon_airgapped::unmark_bridge_thread(&marks, thread);
        }
    }

    /// A bridge that was killed during an answer left its mark, and a page's turn in that thread would
    /// be taken for a phone's. Only this bridge's own threads: another one may be answering now.
    fn remove_old_marks(&self) {
        for thread in self.threads.chats.values().flat_map(|chat| &chat.recent) {
            self.unmark_browser(&thread.id);
        }
    }

    async fn start_turn(&mut self, chat: &str, to: &str, thread: &str, input: Value) {
        let agent = self.link_for_turn(chat, thread);
        let strangers = self.answers_threads.contains(thread);
        self.mark_browser(chat, thread);
        let mut turn = Turn::new(chat.to_string(), to.to_string(), agent.id());
        turn.role = strangers.then_some(Role::AnswersOnly);
        self.turns.insert(thread.to_string(), turn);
        self.note_unfinished();
        self.send(Outbound::Draft { chat: to.to_string(), text: String::new() });
        // A message that waited for another answer is timed from here, where its turn starts.
        let component = if adapter_of(chat) == "matrix" { "matrix" } else { "chat" };
        let accepted = Accepted { component, at: self.accepted.take().unwrap_or_else(Instant::now) };
        match agent.start_turn(json!({ "threadId": thread, "input": input }), accepted).await {
            Ok(result) => {
                if let (Some(turn), Some(id)) = (self.turns.get_mut(thread), result.pointer("/turn/id").and_then(Value::as_str)) {
                    turn.id.get_or_insert_with(|| id.to_string());
                }
            }
            Err(err) => {
                self.turns.remove(thread);
                self.unmark_browser(thread);
                self.send(Outbound::TurnEnded { chat: to.to_string() });
                self.log_failure(to, "the answer did not start", &err);
                if err.contains(crate::agent::FORBIDDEN_ERROR) {
                    self.other_account(to);
                } else {
                    self.notice(to, format!("Could not start the answer: {err}"));
                }
            }
        }
    }

    pub async fn on_event(&mut self, event: Value) {
        self.take_event(event).await;
        self.note_unfinished();
    }

    async fn take_event(&mut self, event: Value) {
        let method = event.get("method").and_then(Value::as_str).unwrap_or_default().to_string();
        let params = event.get("params").cloned().unwrap_or(Value::Null);
        if method == CONNECTED {
            self.reconnected(&params).await;
            return;
        }
        if method == crate::agent::ANSWERS_LOST {
            self.answers_lost();
            return;
        }
        if method == crate::agent::FORBIDDEN_EVENT {
            // A binding's link was refused (403): its chats are told once a day, and no turn waits on it.
            let Some(key) = params.get("key").and_then(Value::as_str) else { return };
            self.refused.insert(key.to_string(), (Instant::now(), params.clone()));
            let chats: Vec<String> = crate::bindings::Bindings::load(&self.config.dir).chats_of_key(key);
            for chat in chats {
                self.other_account(&chat);
            }
            return;
        }
        if let Some(id) = event.get("id").cloned() {
            // A group's task asks only while its sender still may.
            let turn = params.get("threadId").and_then(Value::as_str).and_then(|thread| self.turns.get(thread));
            if let Some((chat, sender)) = turn.and_then(|turn| Some((turn.chat.clone(), turn.sender.clone()?))) {
                self.confirm_owner(&chat, &sender).await;
            }
            self.server_request(id, &method, params);
            return;
        }
        let thread = params.get("threadId").and_then(Value::as_str).unwrap_or_default().to_string();
        let of = params.get("turnId").or_else(|| params.pointer("/turn/id")).and_then(Value::as_str);
        if of.is_some()
            && of == self.ended.get(&thread).map(String::as_str)
            && self.turns.get(&thread).is_some_and(|turn| turn.id.as_deref() != of)
        {
            return;
        }
        match method.as_str() {
            "turn/started" => {
                if let (Some(turn), Some(id)) = (self.turns.get_mut(&thread), params.pointer("/turn/id").and_then(Value::as_str)) {
                    turn.id = Some(id.to_string());
                    if std::mem::take(&mut turn.stop_pending) {
                        let (chat, to) = (turn.chat.clone(), turn.to.clone());
                        self.stop(&chat, &to).await;
                    }
                }
            }
            "item/agentMessage/delta" => {
                if let Some(turn) = self.turns.get_mut(&thread) {
                    let item = params.get("itemId").and_then(Value::as_str).unwrap_or_default();
                    // Its first word shows the seat, also when that was not told.
                    turn.place = None;
                    turn.watch.queued(false, now_ms());
                    turn.delta(item, params.get("delta").and_then(Value::as_str).unwrap_or_default());
                }
            }
            "item/started" => {
                if params.pointer("/item/type").and_then(Value::as_str) == Some("fileChange") {
                    self.files_proposed(&thread, &params["item"]["id"], &params["item"]["changes"]);
                }
                if let Some(turn) = self.turns.get_mut(&thread)
                    && let Some(kind) = params.pointer("/item/type").and_then(Value::as_str)
                    && limits::is_tool(kind)
                {
                    let item = params.pointer("/item/id").and_then(Value::as_str).unwrap_or_default();
                    let command = (kind == "commandExecution").then(|| params.pointer("/item/command").and_then(Value::as_str).unwrap_or("a command"));
                    if command.is_some() {
                        turn.commands.insert(item.to_string());
                    }
                    turn.watch.tool_started(item, command, now_ms());
                }
            }
            "item/fileChange/patchUpdated" => self.files_proposed(&thread, &params["itemId"], &params["changes"]),
            "item/completed" => {
                if let Some(turn) = self.turns.get_mut(&thread) {
                    if params.pointer("/item/type").and_then(Value::as_str) == Some("agentMessage") {
                        turn.completed_item(&params["item"]);
                    }
                    if turn.role.is_some() {
                        turn.changes.made(&params["item"]);
                    }
                    turn.watch.tool_completed(params.pointer("/item/id").and_then(Value::as_str).unwrap_or_default());
                }
            }
            "error" => {
                // KakaoTalk's window runs on while a turn waits, and its callback says "Still working".
                let own_window = self.turns.get(&thread).is_some_and(|turn| self.config.adapter_answer.contains_key(adapter_of(&turn.chat)));
                if let Some(turn) = self.turns.get_mut(&thread) {
                    if params.get("willRetry") != Some(&Value::Bool(true)) {
                        turn.error = params.pointer("/error/message").and_then(Value::as_str).map(str::to_string);
                    } else if !own_window
                        && params.get("turnId").and_then(Value::as_str) == turn.id.as_deref()
                        && let Some(place) = queue_place(&params["error"])
                    {
                        turn.place = place;
                        turn.watch.queued(place.is_some(), now_ms());
                    }
                }
            }
            "turn/completed" => self.finish(&thread, &params["turn"]).await,
            "serverRequest/resolved" => {
                let request = params.get("requestId").cloned().unwrap_or(Value::Null);
                let resolved: Vec<String> = self.approvals.iter().filter(|(_, p)| p.local.is_none() && p.request == request && (thread.is_empty() || p.thread == thread)).map(|(id, _)| id.clone()).collect();
                for id in resolved {
                    if let Some(pending) = self.approvals.remove(&id) {
                        let outcome = if pending.method == "mcpServer/elicitation/request" && pending.deadline <= Instant::now() {
                            "Declined: no answer in time."
                        } else {
                            "Answered elsewhere."
                        };
                        self.close(pending.chat, pending.to, id, outcome);
                    }
                }
            }
            _ => {}
        }
    }

    async fn finish(&mut self, thread: &str, turn_value: &Value) {
        let withheld = self.ends_withheld(thread).await;
        let Some(mut turn) = self.turns.remove(thread) else { return };
        if let Some(id) = turn_value.get("id").and_then(Value::as_str) {
            self.ended.insert(thread.to_string(), id.to_string());
        }
        self.unmark_browser(thread);
        // Stopped by the chat or by a bound: the commands it started end too (the server's interrupt
        // leaves them running). Its items are all here by now.
        let cut_off = turn.limit_reason.is_some() && turn_value.get("status").and_then(Value::as_str) != Some("completed");
        if (turn.stopped || cut_off) && !turn.commands.is_empty() {
            tokio::spawn(end_commands(self.agent_for(&turn.chat), thread.to_string(), std::mem::take(&mut turn.commands)));
        }
        // A turn read back after a reconnection carries its items itself.
        if let Some(items) = turn_value.get("items").and_then(Value::as_array) {
            for item in items.iter().filter(|item| item.get("type").and_then(Value::as_str) == Some("agentMessage")) {
                turn.completed_item(item);
            }
        }
        let (chat, to) = (turn.chat.clone(), turn.to.clone());
        self.threads.owed.remove(thread);
        self.threads.chats.entry(chat.clone()).or_default().last_ms = Some((self.silence_clock)());
        self.save_threads(Some(&chat));
        if withheld {
            self.after_turn(&chat, thread).await;
            return;
        }
        let answer = turn.answer();
        // A group's answer goes in the history beside the message that asked (GR-14).
        if let (Some(role), Some(sender), false) = (turn.role, turn.sender.as_deref(), answer.is_empty()) {
            crate::grouplog::record(&self.config.dir, (self.clock)(), &chat, sender, role.as_str(), crate::grouplog::Way::Out, &answer);
        }
        let status = turn_value.get("status").and_then(Value::as_str).unwrap_or("completed");
        // Interrupted by its bounds (limits.rs): a final turn asks for the answer from what was found;
        // a final turn out of time too ends with what it wrote.
        if let Some(reason) = turn.limit_reason.clone().filter(|_| status != "completed") {
            if !turn.watch.final_turn {
                // What it wrote so far is kept as a message, not left in a draft that vanishes (D9).
                if !answer.is_empty() {
                    self.send(Outbound::TurnEnded { chat: to.clone() });
                    self.send(Outbound::Message { chat: to.clone(), markdown: format!("{answer}\n\n_(cut off: {reason})_") });
                }
                self.start_turn(&chat, &to, thread, text_input(&limits::final_text(&reason))).await;
                if let Some(next) = self.turns.get_mut(thread) {
                    next.watch = Watch::final_turn(now_ms());
                    (next.role, next.sender) = (turn.role, turn.sender.clone());
                    next.changes = turn.changes;
                    self.owe(thread);
                } else {
                    self.show_changes(&chat, &to, thread, &turn.changes);
                    // The final turn could not start: nothing will end, so what waited starts now.
                    self.after_turn(&chat, thread).await;
                }
                return;
            }
            self.send(Outbound::TurnEnded { chat: to.clone() });
            if !answer.is_empty() {
                self.send(Outbound::Message { chat: to.clone(), markdown: answer });
            }
            self.show_changes(&chat, &to, thread, &turn.changes);
            self.notice(&to, limits::GAVE_UP);
            self.after_turn(&chat, thread).await;
            return;
        }
        self.send(Outbound::TurnEnded { chat: to.clone() });
        let wrote = !answer.is_empty();
        match status {
            // Stopped (the stop button, /stop): what it wrote so far is kept, marked (MOONSHOT D9).
            "interrupted" if wrote => self.send(Outbound::Message { chat: to.clone(), markdown: format!("{answer}\n\n_(stopped)_") }),
            _ if wrote => self.send(Outbound::Message { chat: to.clone(), markdown: answer.clone() }),
            _ => {}
        }
        match status {
            "interrupted" if wrote => {}
            "interrupted" => self.notice(&to, "Stopped."),
            "failed" => {
                let error = turn
                    .error
                    .or_else(|| turn_value.pointer("/error/message").and_then(Value::as_str).map(str::to_string))
                    .unwrap_or_else(|| "no reason given".to_string());
                self.log_failure(&to, "the answer failed", &error);
                self.notice(&to, format!("The answer failed: {error}"));
            }
            _ => {}
        }
        self.show_changes(&chat, &to, thread, &turn.changes);
        // Everyone in a group reads it: a file is never offered there, its changes are shown instead.
        if status == "completed" && wrote && turn.role.is_none() {
            self.offer_files(&chat, thread, turn.started_ms, &answer).await;
        }
        self.after_turn(&chat, thread).await;
    }

    /// Shows a group what its task changed, while the group still has the folder it ran in (GR-6).
    fn show_changes(&self, chat: &str, to: &str, thread: &str, changes: &Changes) {
        let Some(folder) = self.thread_folder(chat, thread) else { return };
        if Groups::load(&self.config.dir).folder(chat) == Some(folder)
            && !(off_node(adapter_of(chat)) && self.airgapped)
            && let Some(markdown) = changes.shown(folder)
        {
            self.send(Outbound::Message { chat: to.to_string(), markdown });
        }
    }

    /// Files the agent made during the turn and named in its answer are offered, each sent only
    /// when the user says so (MOONSHOT §3.7). Never at `/airgapped on`; never the user's own
    /// uploads; one too large for the messenger is named and kept.
    async fn offer_files(&mut self, chat: &str, thread: &str, since_ms: u64, answer: &str) {
        // Files out of WeChat and WeCom are KW5: none is offered until then.
        let adapter = adapter_of(chat);
        if self.airgapped || matches!(adapter, "wechat" | "wecom") || (adapter == "kakao" && !self.config.kakao_image_delivery) {
            return;
        }
        let Ok(files) = self.agent_for(chat).made_files(thread, since_ms.saturating_sub(1_000)).await else { return };
        if (self.airgap)() {
            return;
        }
        let uploaded = self.uploaded.get(thread).cloned().unwrap_or_default();
        let limit = file_limit(adapter);
        let mut offered = 0;
        for file in files {
            let base = file.name.rsplit('/').next().unwrap_or(&file.name).to_string();
            if uploaded.contains(&file.name) || !answer.contains(&base) || offered >= MAX_OFFERS {
                continue;
            }
            offered += 1;
            if file.bytes > limit {
                self.notice(chat, format!("Ragon made {} ({}), larger than the {} this messenger takes, so it stays in the thread's folder.", named(&file.name), size(file.bytes), size(limit)));
                continue;
            }
            self.next_approval += 1;
            let id = ragon_web_server::auth::random_hex(8);
            let text = format!("Ragon made {} ({}). Send it here?", named(&file.name), size(file.bytes));
            if !fits(adapter, &text) {
                self.notice(chat, TOO_LONG_TO_APPROVE);
                continue;
            }
            self.offer(
                id,
                Pending {
                    local: Some(Local::SendFile { thread: thread.to_string(), name: file.name.clone() }),
                    chat: chat.to_string(),
                    to: chat.to_string(),
                    thread: thread.to_string(),
                    request: Value::Null,
                    method: "local/sendFile".to_string(),
                    params: Value::Null,
                    replies: vec![Reply::Approve, Reply::Decline],
                    free_text: false,
                    deadline: Instant::now() + self.config.approval_timeout,
                    seq: self.next_approval,
                    link: None,
                    group: None,
                },
                text,
                vec!["Send it".to_string(), "No".to_string()],
            );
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
        let agent = self.agent_for(chat);
        let answer = match op {
            AutoOp::List => match agent.web("/api/automations", None).await {
                Ok(value) => auto_list_text(&value),
                Err(err) => format!("Scheduled automations could not be read: {err}"),
            },
            AutoOp::Show(id) => match agent.web("/api/automations", None).await {
                Ok(value) => auto_show_text(&value, &id),
                Err(err) => format!("Scheduled automations could not be read: {err}"),
            },
            op => auto_write(&agent, &op).await,
        };
        self.notice(chat, answer);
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
        let preview = night_task(&task);
        let (text, options, replies) = if repos.len() == 1 {
            let (path, repo) = &repos[0];
            (
                format!("Queue this for Night Shift tonight, in {}?\n\n{preview}", named(repo)),
                vec!["Queue it".to_string(), "Cancel".to_string()],
                vec![Reply::Answer(path.clone()), Reply::Decline],
            )
        } else {
            let mut options = offer::told_apart(repos.iter().map(|(path, repo)| (path.as_str(), repo.as_str())));
            options.push("Cancel".to_string());
            let mut replies: Vec<Reply> = repos.iter().map(|(path, _)| Reply::Answer(path.clone())).collect();
            replies.push(Reply::Decline);
            (format!("Queue this for Night Shift tonight? Choose the repository.\n\n{preview}"), options, replies)
        };
        if !offered(adapter_of(chat), &text, &options) {
            self.notice(chat, TOO_LONG_TO_APPROVE);
            return;
        }
        self.next_approval += 1;
        let id = ragon_web_server::auth::random_hex(8);
        let thread = self.current(chat).unwrap_or_default();
        self.offer(
            id,
            Pending {
                local: Some(Local::NightAdd { task }),
                chat: chat.to_string(),
                to: chat.to_string(),
                thread,
                request: Value::Null,
                method: "local/nightAdd".to_string(),
                params: Value::Null,
                replies,
                free_text: false,
                deadline: Instant::now() + self.config.approval_timeout,
                seq: self.next_approval,
                link: None,
                group: None,
            },
            text,
            options,
        );
    }

}

/// `/auto pause|resume|run <id>` through `ragon web`, and what to tell the chat.
async fn auto_write(agent: &AgentHandle, op: &AutoOp) -> String {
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
        AutoOp::List | AutoOp::Show(_) => String::new(),
    }
}

/// Whether `/api/automations` lists `id` as this node's own automation that works in `folder` and
/// nowhere else.
fn automation_in_folder(listed: &Value, id: &str, folder: &str) -> bool {
    listed.get("automations").and_then(Value::as_array).is_some_and(|items| {
        items.iter().any(|item| {
            item["id"].as_str() == Some(id)
                && item["foreign"].as_bool() != Some(true)
                && item.pointer("/file/cwds").and_then(Value::as_array).is_some_and(|cwds| !cwds.is_empty() && cwds.iter().all(|cwd| cwd.as_str() == Some(folder)))
        })
    })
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

#[derive(PartialEq, Eq, serde::Serialize)]
struct ReportSetup {
    primary: Option<ragon_primary_store::Primary>,
    bridge: Option<crate::bindings::BridgePrimary>,
    owner: Option<String>,
}

impl ReportSetup {
    fn load(dir: &std::path::Path, owner: Option<&OwnerReader>) -> Option<Self> {
        let home = dir.parent()?;
        let primary = ragon_primary_store::primary(home).ok()?;
        if primary.is_none() && home.join("primary.json").symlink_metadata().is_ok() {
            return None;
        }
        let bridge = crate::bindings::BridgePrimary::read(dir).ok()?;
        let owner = owner.and_then(|read| read());
        Some(Self { primary, bridge, owner })
    }

    fn mark(&self, binding: Option<&crate::bindings::Binding>) -> String {
        use sha2::Digest;
        let binding = binding.map(|one| (&one.username, &one.chat));
        let identity = serde_json::to_vec(&(self, binding)).expect("report identity is serializable");
        format!("{:x}", sha2::Sha256::digest(identity))
    }
}

impl Hub {
    /// Does what a group confirmed, unless the automation works elsewhere by now.
    fn group_auto_confirmed(&self, chat: &str, to: &str, folder: &str, op: AutoOp) {
        let (AutoOp::Pause(id) | AutoOp::Resume(id) | AutoOp::Run(id)) = &op else { return };
        let Some(adapter) = self.adapters.get(adapter_of(chat)).cloned() else { return };
        let (agent, chat, id, folder) = (self.agent_for(chat).clone(), to.to_string(), id.clone(), folder.to_string());
        tokio::spawn(async move {
            let text = match agent.web("/api/automations", None).await {
                Ok(listed) if automation_in_folder(&listed, &id, &folder) => auto_write(&agent, &op).await,
                Ok(_) => format!("The automation {id} no longer belongs to this group's folder, so nothing was done."),
                Err(err) => format!("Scheduled automations could not be read, so nothing was done: {err}"),
            };
            let _ = adapter.send(Outbound::Notice { chat, text });
        });
    }

    /// Queues a confirmed task through `ragon web` and says what Night Shift said.
    fn night_queue(&self, chat: &str, to: &str, repo: &str, task: &str) {
        let Some(adapter) = self.adapters.get(adapter_of(chat)).cloned() else { return };
        let (agent, chat, body) = (self.agent_for(chat).clone(), to.to_string(), json!({ "repo": repo, "task": task }));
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

    /// Keep a poll tied to the setup it started under, even if a re-pair finishes during an await.
    fn report_setup(&mut self) -> Option<ReportSetup> {
        if self.stops() {
            return None;
        }
        ReportSetup::load(&self.config.dir, self.owner.as_ref())
    }

    fn report_setup_matches(&mut self, setup: &ReportSetup) -> bool {
        self.report_setup().as_ref() == Some(setup)
    }

    /// The morning reports since the last one pushed, to every chat of each messenger the user
    /// named (`[chat] night_report_to`; Signal and Matrix by default, MOONSHOT §3.5). The first
    /// look only notes the newest report, so a bridge started fresh repeats no old one.
    pub async fn push_reports(&mut self) {
        let Some(setup) = self.report_setup() else { return };
        let seen_file = self.config.dir.join("night-report-seen");
        let seen = std::fs::read_to_string(&seen_file).ok().map(|s| s.trim().to_string());
        let after = seen.clone().unwrap_or_default();
        let fetched = self.agent.web(&format!("/api/night/reports?after={after}"), None).await;
        let Some(value) = report_fetch(fetched, &mut self.night_fetch_failed, "Night Shift") else { return };
        if !self.report_setup_matches(&setup) { return; }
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
                .collect();
            keys.sort();
            keys.dedup();
            keys
        };
        let Some(targets) = self.owner_chats(if reports.is_empty() { Vec::new() } else { targets }).await else { return };
        if !self.report_setup_matches(&setup) { return; }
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
        let Some(setup) = self.report_setup() else { return };
        if self.airgapped {
            return;
        }
        let seen_file = self.config.dir.join("automation-report-seen");
        let seen = std::fs::read_to_string(&seen_file).ok().and_then(|s| s.trim().parse::<i64>().ok());
        let after = seen.unwrap_or(0);
        let fetched = self.agent.web(&format!("/api/automations/reports?after={after}"), None).await;
        let Some(value) = report_fetch(fetched, &mut self.automation_fetch_failed, "scheduled automation") else { return };
        if !self.report_setup_matches(&setup) { return; }
        if value.get("airgapped") == Some(&Value::Bool(true)) {
            return;
        }
        let Some(reports) = value.get("reports").and_then(Value::as_array).cloned() else { return };
        let latest = value.get("latest").and_then(Value::as_i64).unwrap_or(after);
        if seen.is_none() {
            // `latest` ends one page; what is older than now is not sent, however many pages it is.
            let latest = value.get("bootstrap_latest").and_then(Value::as_i64).unwrap_or(latest);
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
                .collect();
            keys.sort();
            keys.dedup();
            keys
        };
        let mut waiting = waiting_reports(&self.config.dir);
        let none = reports.is_empty() && waiting.is_empty();
        let targets = if none { Vec::new() } else { targets };
        let bindings = crate::bindings::Bindings::load(&self.config.dir);
        let Some(authorized) = self.owner_chats(targets.clone()).await else { return };
        let current = crate::bindings::Bindings::load(&self.config.dir);
        // A key can change during validation. Ask about the renewed key on the next poll.
        if !self.report_setup_matches(&setup) || targets.iter().any(|chat| bindings.for_chat(chat) != current.for_chat(chat)) {
            return;
        }
        let targets = authorized;
        let marks: HashMap<String, String> = targets.iter().map(|chat| (chat.clone(), setup.mark(bindings.for_chat(chat)))).collect();
        // Only to the chats that still get reports, paired as they were when the report was made.
        let kept = waiting.len();
        if !none {
            waiting.retain(|one| targets.iter().any(|target| target == base_of(&one.chat) && marks[target] == one.under));
        }
        let mut changed = waiting.len() != kept;
        let mut next_id = waiting.iter().map(|one| one.id).chain(self.reports_out.iter().copied()).max().unwrap_or(0);
        let mut next_seen = after;
        let mut at_once = Vec::new();
        for report in &reports {
            let Some(markdown) = auto_report_text(report) else { continue };
            for chat in &targets {
                if off_node(adapter_of(chat)) && self.airgapped {
                    continue;
                }
                if acknowledges(adapter_of(chat)) {
                    next_id += 1;
                    waiting.push(WaitingReport { id: next_id, chat: chat.clone(), text: markdown.clone(), under: marks[chat].clone() });
                    changed = true;
                } else {
                    at_once.push(Outbound::Message { chat: chat.clone(), markdown: markdown.clone() });
                }
            }
            if let Some(stamp) = report.get("cursor").or_else(|| report.get("stamp_ms")).or_else(|| report.get("ended_at_ms")).and_then(Value::as_i64) {
                next_seen = next_seen.max(stamp);
            }
        }
        // What waits is on disk before the cursor passes it.
        if changed && let Err(err) = keep_waiting(&self.config.dir, &waiting) {
            eprintln!("ragon chat: the reports to send could not be written down: {err}");
            return;
        }
        for out in at_once {
            self.send(out);
        }
        for one in waiting {
            let adapter = adapter_of(&one.chat);
            if self.adapters.contains_key(adapter) && !(off_node(adapter) && self.airgapped) && self.reports_out.insert(one.id) {
                let scope = ReportScope { mark: one.under, owner: self.owner.clone() };
                self.send(Outbound::Report { chat: one.chat, id: one.id, markdown: one.text, scope });
            }
        }
        if next_seen > after || latest > next_seen {
            let _ = crate::store::write_private(&seen_file, &latest.max(next_seen).to_string());
        }
    }

    /// An adapter is done with a waiting report: it is forgotten, or `unsent` of it waits for the next
    /// look.
    fn report_done(&mut self, id: u64, unsent: Option<String>) {
        self.reports_out.remove(&id);
        let mut waiting = waiting_reports(&self.config.dir);
        match unsent {
            Some(text) => waiting.iter_mut().filter(|one| one.id == id).for_each(|one| one.text = text.clone()),
            None => waiting.retain(|one| one.id != id),
        }
        if let Err(err) = keep_waiting(&self.config.dir, &waiting) {
            eprintln!("ragon chat: a report to send again could not be written down: {err}");
        }
    }

    /// Sync's notices since the last one passed on (specs/DREAMFERENCE_RAGON_SYNC.md §18.3): a
    /// turn on another device finished, or an approval waits there, to every chat of each
    /// messenger `[chat] sync_notices_to` names. Nothing while the hub is off (its route answers
    /// 404), never to Telegram at `/airgapped on`, and the first look only notes the newest.
    pub async fn push_sync_notices(&mut self) {
        let Some(setup) = self.report_setup() else { return };
        let seen_file = self.config.dir.join("sync-notice-seen");
        let saved = std::fs::read_to_string(&seen_file).unwrap_or_default();
        let saved = saved.trim();
        let (generation, number) = saved.split_once(' ').map_or((None, saved), |(generation, number)| (Some(generation), number));
        let seen = number.parse::<u64>().ok();
        let mut path = format!("/api/sync/notices?after={}", seen.unwrap_or(0));
        if let Some(generation) = generation.filter(|id| id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))) {
            path.push_str("&generation=");
            path.push_str(generation);
        }
        let Ok(value) = self.agent.web(&path, None).await else { return };
        if !self.report_setup_matches(&setup) { return; }
        let latest = value.get("seq").and_then(Value::as_u64).or_else(|| value.get("latest").and_then(Value::as_u64));
        let Some(latest) = latest else { return };
        let generation = value.get("generation").and_then(Value::as_str).filter(|id| !id.is_empty());
        let record = |seq: u64| {
            let cursor = generation.map_or_else(|| seq.to_string(), |id| format!("{id} {seq}"));
            let _ = crate::store::write_private(&seen_file, &cursor);
        };
        if seen.is_none() {
            record(latest);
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
                .collect();
            keys.sort();
            keys.dedup();
            keys
        };
        let notices = value.get("notices").and_then(Value::as_array).cloned().unwrap_or_default();
        let Some(targets) = self.owner_chats(if notices.is_empty() { Vec::new() } else { targets }).await else { return };
        if !self.report_setup_matches(&setup) { return; }
        for notice in notices {
            let Some(text) = notice.get("text").and_then(Value::as_str) else { continue };
            for chat in &targets {
                if off_node(adapter_of(chat)) && self.airgapped {
                    continue;
                }
                self.send(Outbound::Notice { chat: chat.clone(), text: format!("{text} (open Other devices in Ragon)") });
            }
        }
        record(latest);
    }

    /// Repository notices (`GET /api/repos/notices?after=<seq>`, CHAT_REPOS §5.3, §12.2 G14):
    /// last seq kept in `repo-notice-seen`, unparsable notices dropped, each parsed notice sent as
    /// `Outbound::RepoNotice` (never `Outbound::Notice`). Refreshes the 2 s current-repo cache on
    /// `Switched` and `RepoOff`.
    pub async fn push_repo_notices(&mut self) {
        let Some(setup) = self.report_setup() else { return };
        let seen_file = self.config.dir.join("repo-notice-seen");
        let seen = std::fs::read_to_string(&seen_file)
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let Ok(value) = self.agent.web(&format!("/api/repos/notices?after={seen}"), None).await else { return };
        if !self.report_setup_matches(&setup) { return; }
        let server_seq = value.get("seq").and_then(Value::as_u64);
        let (list, mut highest) = if let Some(s) = server_seq
            && seen > 0
            && s < seen
        {
            // `ragon web` restarted and its in-memory sequence reset: drain from 0.
            let Ok(reset_val) = self.agent.web("/api/repos/notices?after=0", None).await else { return };
            if !self.report_setup_matches(&setup) { return; }
            let s2 = reset_val.get("seq").and_then(Value::as_u64).unwrap_or(0);
            let items = reset_val.get("notices").and_then(Value::as_array).cloned().unwrap_or_default();
            (items, s2)
        } else {
            let items = value.get("notices").and_then(Value::as_array).cloned().unwrap_or_default();
            (items, server_seq.unwrap_or(seen))
        };

        let mut chats: Vec<String> = list.iter().filter_map(RepoNotice::parse).map(|notice| notice.chat_key).collect();
        chats.sort();
        chats.dedup();
        let Some(owners) = self.owner_chats(chats).await else { return };
        if !self.report_setup_matches(&setup) { return; }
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
            // The owner's link sees every chat's notices: only the owner's chats get theirs, and a
            // group is told of its checkout by its own task's answer.
            if !owners.contains(&notice.chat_key) || Groups::load(&self.config.dir).is_allowed(&notice.chat_key) {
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
        self.offer(
            nonce,
            Pending {
                local: Some(Local::RepoConfirm { action, thread: thread.to_string(), confirm: confirm.to_string(), repo, notified }),
                chat: chat.to_string(),
                to: chat.to_string(),
                thread: String::new(),
                request: Value::Null,
                method: "local/repoConfirm".to_string(),
                params: Value::Null,
                replies: vec![Reply::Approve, Reply::Decline],
                free_text: false,
                deadline: Instant::now() + self.config.approval_timeout.min(REPO_CONFIRM_TIMEOUT),
                seq: self.next_approval,
                link: None,
                group: None,
            },
            text,
            vec![option.to_string(), "Cancel".to_string()],
        );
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

    /// Polls the primary as each live messenger binding and forwards its pending requests.
    pub async fn push_node_pairs(&mut self) {
        let Some(request) = &self.node_pair_request else { return };
        if (self.airgap)() {
            return;
        }
        let bindings = crate::bindings::Bindings::load(&self.config.dir);
        self.node_pair_prompts.retain(|_, prompt| {
            let kind = adapter_of(&prompt.chat);
            self.adapters.contains_key(kind) && bindings.get(kind, &prompt.identity)
                .is_some_and(|binding| binding.chat == prompt.chat && binding.key == prompt.key)
        });
        for kind in NODE_PAIR_KINDS {
            let Some(adapter) = self.adapters.get(kind).cloned() else { continue };
            for (identity, binding) in bindings.for_kind(kind) {
                if binding.chat.is_empty() || adapter_of(&binding.chat) != kind {
                    continue;
                }
                // A shared room has no unambiguous recipient; a Telegram notification is a DM.
                if bindings.for_kind(kind).filter(|(_, other)| other.chat == binding.chat).count() != 1
                    || (kind == "telegram" && binding.chat != format!("telegram:{identity}"))
                {
                    continue;
                }
                let body = json!({ "kind": kind, "identity": identity });
                let result = request(binding.key.clone(), body).await;
                let requests = result.as_ref().ok().and_then(|value| value.get("requests")).and_then(Value::as_array);
                let Some(requests) = requests else { continue };
                self.node_pair_prompts.retain(|nonce, prompt| {
                    if prompt.chat != binding.chat || requests.iter().any(|entry| entry["id"] == prompt.request) {
                        return true;
                    }
                    if !prompt.answered {
                        self.late.insert(prompt.chat.clone());
                        let _ = adapter.send(Outbound::ApprovalClosed {
                            chat: prompt.chat.clone(), id: nonce.clone(),
                            outcome: "Node pairing request is no longer pending.".to_string(),
                        });
                    }
                    false
                });
                for entry in requests {
                    let (Some(id), Some(node), Some(code)) = (
                        entry["id"].as_str(), entry["node_id"].as_str(), entry["code"].as_str()
                    ) else { continue };
                    if self.node_pair_prompts.values().any(|prompt| prompt.request == id && prompt.chat == binding.chat) {
                        continue;
                    }
                    let nonce = format!("{NODE_PAIR_NONCE_PREFIX}{}", ragon_web_server::auth::random_hex(8));
                    let output = Outbound::NodePairApproval {
                        chat: binding.chat.clone(), identity: identity.to_string(), id: nonce.clone(),
                        text: format!("Node {} requests pairing. Compare {} with the code on the secondary before approving.", named(node), named(code)),
                    };
                    if adapter.send(output).is_ok() {
                        // A yes that is typed now may be meant for the pairing.
                        self.by_name.extend(self.approvals.iter().filter(|(_, p)| p.chat == binding.chat).map(|(id, _)| id.clone()));
                        self.node_pair_prompts.insert(nonce, NodePairPrompt {
                            request: id.to_string(), chat: binding.chat.clone(), identity: identity.to_string(),
                            key: binding.key.clone(), answered: false,
                        });
                    }
                }
            }
        }
    }

    async fn answer_node_pair(&mut self, chat: &str, identity: &str, nonce: &str, choice: usize) {
        if (self.airgap)() || choice != 0 {
            return;
        }
        let Some(prompt) = self.node_pair_prompts.get_mut(nonce) else { return };
        if prompt.answered || prompt.chat != chat || prompt.identity != identity {
            return;
        }
        let kind = adapter_of(chat);
        let bindings = crate::bindings::Bindings::load(&self.config.dir);
        if !bindings.get(kind, identity).is_some_and(|binding| binding.chat == chat && binding.key == prompt.key) {
            return;
        }
        let Some(request) = &self.node_pair_request else { return };
        let body = json!({ "kind": kind, "identity": identity, "id": prompt.request });
        let key = prompt.key.clone();
        prompt.answered = true;
        let result = request(key, body).await;
        let outcome = if result.is_ok_and(|value| value["status"] == "approved") {
            "Node pairing approved."
        } else {
            self.node_pair_prompts.remove(nonce);
            "Node pairing could not be approved. Check the pending requests on the primary."
        };
        self.close(chat.to_string(), chat.to_string(), nonce.to_string(), outcome);
        self.answered(chat);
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
                self.close(pending.chat, pending.to, nonce, "Declined.");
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
            if self.seen_pairs.contains(id) {
                continue;
            }
            if self.owner_chats(vec![chat.clone()]).await.is_none_or(|chats| chats.is_empty()) {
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
                    self.close(pending.chat, pending.to, nonce, "Declined.");
                }
            }
            self.next_approval += 1;
            let nonce = ragon_web_server::auth::random_hex(8);
            self.offer(
                nonce,
                Pending {
                    local: Some(Local::LaunchPair { id: id.to_string() }),
                    to: chat.clone(),
                    chat,
                    thread: String::new(),
                    request: Value::Null,
                    method: "local/launchPair".to_string(),
                    params: Value::Null,
                    replies: vec![Reply::Approve, Reply::Decline],
                    free_text: false,
                    deadline: Instant::now() + self.config.approval_timeout,
                    seq: self.next_approval,
                    link: None,
                    group: None,
                },
                format!("A Mini App on a new device asks to pair (code {}).", named(code)),
                vec!["Approve".to_string(), "Decline".to_string()],
            );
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
            // A link that was down then: the bound holds once the interrupt gets through.
            if turn.interrupted_at.elapsed() >= self.config.recheck_interval && turn.interrupt_failed.swap(false, Ordering::SeqCst) {
                turn.interrupted_at = Instant::now();
                actions.push((turn.chat.clone(), turn.to.clone(), thread.clone(), turn_id.clone(), None, None));
            }
            let limits = Limits { answer_ms: adapter_answer_ms(&self.config, adapter_of(&turn.chat), limits.answer_ms), ..limits };
            match turn.watch.check(now, &limits) {
                Some(Verdict::Steer(text)) => actions.push((turn.chat.clone(), turn.to.clone(), thread.clone(), turn_id, Some(text), None)),
                Some(Verdict::Interrupt(reason)) => {
                    turn.limit_reason = Some(reason.clone());
                    turn.interrupted_at = Instant::now();
                    let notice = (!turn.watch.final_turn && !turn.withheld).then(|| limits::interrupted_notice(&reason));
                    actions.push((turn.chat.clone(), turn.to.clone(), thread.clone(), turn_id, None, notice));
                }
                None => {}
            }
        }
        for (chat, to, thread, turn_id, steer, notice) in actions {
            let agent = self.agent_for(&chat);
            match steer {
                Some(text) => {
                    tokio::spawn(async move {
                        let _ = agent.request("turn/steer", json!({ "threadId": thread, "input": text_input(&text), "expectedTurnId": turn_id })).await;
                    });
                }
                None => {
                    if let Some(line) = notice {
                        self.notice(&to, line);
                    }
                    let Some(failed) = self.turns.get(&thread).map(|turn| turn.interrupt_failed.clone()) else { continue };
                    tokio::spawn(async move {
                        if agent.request("turn/interrupt", json!({ "threadId": thread, "turnId": turn_id })).await.is_err() {
                            failed.store(true, Ordering::SeqCst);
                        }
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
        let stale: Vec<String> = self.approvals.iter().filter(|(_, p)| p.local.is_none() && p.thread == thread).map(|(id, _)| id.clone()).collect();
        for id in stale {
            if let Some(pending) = self.approvals.remove(&id) {
                self.close(pending.chat, pending.to, id, "The turn ended.");
            }
        }
        // The next waiting group message starts its own turn, as its sender is now; one the group
        // no longer allows is dropped, and a turn that fails to start does not strand the rest.
        while let Some((group, to, sender, input)) = self.group_queue.get_mut(thread).and_then(std::collections::VecDeque::pop_front) {
            if !Groups::load(&self.config.dir).is_allowed(&group) {
                continue;
            }
            self.confirm_owner(&group, &sender).await;
            let role = self.group_role(&group, &sender);
            if role != Role::Member {
                continue;
            }
            // It waited for a task in a folder the group has no longer: it is not run there.
            if Groups::load(&self.config.dir).folder(&group) != self.thread_folder(&group, thread) {
                self.notice(&to, "This group's folder changed, so a waiting message was not sent. Send it again.");
                continue;
            }
            if !self.waiting_may_start(&group, &to, thread).await {
                continue;
            }
            self.start_group_turn(&group, &to, thread, role, &sender, input).await;
            if self.turns.contains_key(thread) {
                return;
            }
        }
        if let Some(queued) = self.queued.remove(thread)
            && !queued.is_empty()
            && self.waiting_may_start(&chat, &chat, thread).await
        {
            self.start_turn(&chat, &chat, thread, merged(queued)).await;
        }
    }

    /// A stranger's turn does not outlive its connection: its link cannot resume or read a thread back.
    fn answers_lost(&mut self) {
        for thread in std::mem::take(&mut self.answers_threads) {
            if let Some(turn) = self.turns.remove(&thread) {
                self.send(Outbound::TurnEnded { chat: turn.to.clone() });
                self.notice(&turn.to, "That answer was cut off; ask again.");
            }
        }
    }

    /// The link a connection event names; `None` for an event that names none (a scripted stand-in's),
    /// which stands for every link.
    fn connected_link(&self, params: &Value) -> Option<AgentHandle> {
        if let Some(key) = params.get("key").and_then(Value::as_str) {
            // A link that is closed or was never opened here holds nothing.
            let agents = self.agents.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            return Some(agents.get(key).cloned().unwrap_or_else(|| AgentHandle::channel().0));
        }
        params.get("link").map(|_| self.agent.clone())
    }

    /// A new connection of one link: its subscriptions are gone. Resubscribe to its running turns and
    /// deliver any that ended while the bridge was away. Other links' threads are left alone: another
    /// user's link connects at their first message.
    async fn reconnected(&mut self, params: &Value) {
        let link = self.connected_link(params);
        let touched = |on: &LinkId| link.as_ref().is_none_or(|link| on.is(link));
        self.subscribed.retain(|_, on| !touched(on));
        // `ragon web` takes no answer over this connection to what the old one asked, so those cards
        // close; a question that arrives again gets a new card.
        if let Some(link) = &link {
            let stale: Vec<String> = self.approvals.iter().filter(|(_, pending)| pending.link.as_ref().is_some_and(|on| on.is(link))).map(|(id, _)| id.clone()).collect();
            for approval in stale {
                let Some(pending) = self.approvals.remove(&approval) else { continue };
                self.close(pending.chat, pending.to, approval, "Not sent: the link to Ragon was lost. Ask once more.");
            }
            self.save_cards();
        }
        // Answers-only turns run on their own link, which says itself when it is lost.
        let running: Vec<(String, LinkId)> = self.turns.iter().filter(|(thread, _)| !self.answers_threads.contains(*thread)).map(|(thread, turn)| (thread.clone(), turn.link.clone())).collect();
        for (thread, on) in running {
            // Each thread on its chat's own link: the owner's link resumes only the owner's chats.
            let agent = self.agent_for_thread(&thread);
            // This link's turn, or one whose link is closed and whose chat is on this one now.
            let moved_here = on.handle().is_none() && link.as_ref().is_some_and(|link| link.id().is(&agent));
            if !touched(&on) && !moved_here {
                continue;
            }
            // What was told of its place while the link was down is lost; a place still held is told again.
            if let Some(turn) = self.turns.get_mut(&thread) {
                turn.place = None;
                turn.watch.queued(false, now_ms());
            }
            match agent.request("thread/resume", json!({ "threadId": thread })).await {
                Ok(opened) => {
                    self.follows(&thread, &agent, &opened);
                    // Its questions now come over this link.
                    if let Some(turn) = self.turns.get_mut(&thread) {
                        turn.link = agent.id();
                    }
                }
                Err(err) => {
                    let messenger = self.turns.get(&thread).map_or("", |turn| adapter_of(&turn.to));
                    eprintln!("ragon chat: {messenger}: the thread of a running answer was not resumed: {}", ragon_log::log_reason(&err));
                }
            }
            self.look_at_end(&thread, RECHECKS).await;
        }
    }

    /// Delivers `thread`'s turn if it ended while the bridge was away. The app-server reads a turn
    /// whose end is not written yet as interrupted, so one nobody here interrupted is looked at
    /// again, `again` times, before its chat is told that it was stopped.
    async fn look_at_end(&mut self, thread: &str, again: u8) {
        let agent = self.agent_for_thread(thread);
        let listed = agent.request("thread/turns/list", json!({ "threadId": thread, "limit": 1, "sortDirection": "desc" })).await;
        let Some(turn) = self.turns.get_mut(thread) else { return };
        turn.recheck = None;
        let last = listed.ok().and_then(|listed| listed.pointer("/data/0").cloned());
        // Taken up from an earlier bridge: another turn's text is no answer to this question, and
        // one that cannot be read must not keep the group waiting.
        if turn.taken_up && last.as_ref().and_then(|last| last.get("id")).and_then(Value::as_str) != turn.id.as_deref() {
            let (chat, to) = (turn.chat.clone(), turn.to.clone());
            self.turns.remove(thread);
            self.threads.owed.remove(thread);
            self.save_threads(None);
            self.notice(&to, "That answer was cut off; ask again.");
            self.after_turn(&chat, thread).await;
            return;
        }
        let Some(last) = last else { return };
        match last.get("status").and_then(Value::as_str) {
            None | Some("inProgress") => {}
            Some("interrupted") if again > 0 && !turn.stopped && turn.limit_reason.is_none() => {
                turn.recheck = Some((Instant::now() + self.config.recheck_interval, again - 1));
            }
            Some(_) => self.finish(thread, &last).await,
        }
    }

    async fn look_again(&mut self) {
        let now = Instant::now();
        let due: Vec<(String, u8)> = self.turns.iter().filter_map(|(thread, turn)| turn.recheck.filter(|(at, _)| *at <= now).map(|(_, again)| (thread.clone(), again))).collect();
        for (thread, again) in due {
            self.look_at_end(&thread, again).await;
        }
    }

    /// Asks `text` with `options` in the chat of `pending` and keeps it open. While another question is
    /// open there, or closed without an answer, a plain yes does not say which one it is for.
    fn offer(&mut self, id: String, pending: Pending, text: String, options: Vec<String>) {
        let (chat, to) = (pending.chat.clone(), pending.to.clone());
        let pairs = |p: &Pending| matches!(p.local, Some(Local::LaunchPair { .. }));
        let beside = |p: &Pending| p.chat == chat || ((pairs(p) || pairs(&pending)) && base_of(&p.chat) == base_of(&chat));
        let others: Vec<String> = self.approvals.iter().filter(|(_, p)| beside(p)).map(|(id, _)| id.clone()).collect();
        let node = self.node_pair_prompts.values().any(|prompt| prompt.chat == chat && !prompt.answered);
        if !others.is_empty() || node || self.late.contains(&chat) {
            self.by_name.insert(id.clone());
        }
        self.by_name.extend(others);
        self.cards.insert(id.clone(), (text.clone(), options.clone()));
        self.expired_cards.remove(&pending.chat);
        self.approvals.insert(id.clone(), pending);
        self.save_cards();
        self.send(Outbound::Approval { chat: to, id, text, options });
    }

    /// Writes down which chats show a card that takes a typed reply, when that changed.
    fn save_cards(&mut self) {
        let typed = |p: &&Pending| p.group.is_none() && !matches!(p.local, Some(Local::LaunchPair { .. }));
        let chats: HashSet<String> = self.expired_cards.iter().cloned().chain(self.approvals.values().filter(typed).map(|p| p.chat.clone())).collect();
        if chats != self.saved_cards {
            let listed = serde_json::to_string(&chats).unwrap_or_default();
            if crate::store::write_private(&self.config.dir.join(OPEN_CARDS), &listed).is_ok() {
                self.saved_cards = chats;
            }
        }
    }

    /// Somebody answered a question here, so they are up to date: with one question left, a plain
    /// answer can only be for that one. An automation keeps its code.
    fn answered(&mut self, chat: &str) {
        self.late.remove(chat);
        let open: Vec<&String> = self.approvals.iter().filter(|(_, p)| p.chat == chat).map(|(id, _)| id).collect();
        if let [left] = open[..]
            && self.approvals[left].method != "item/tool/call"
        {
            self.by_name.remove(left);
        }
    }

    /// The agent names the files of a change, or names others than before: a question that is open
    /// about the older list is declined, because a yes to it would allow what it does not show.
    fn files_proposed(&mut self, thread: &str, item: &Value, changes: &Value) {
        let (Some(turn), Some(item)) = (self.turns.get_mut(thread), item.as_str()) else { return };
        if !turn.changes.proposed(item, changes) {
            return;
        }
        let asked = |pending: &Pending| pending.method == "item/fileChange/requestApproval" && pending.thread == thread && pending.params["itemId"] == item;
        let older: Vec<String> = self.approvals.iter().filter(|(_, pending)| asked(pending)).map(|(id, _)| id.clone()).collect();
        for approval in older {
            self.resolve(&approval, Reply::Decline);
        }
    }

    fn server_request(&mut self, id: Value, method: &str, mut params: Value) {
        let thread = params.get("threadId").and_then(Value::as_str).unwrap_or_default().to_string();
        // Only the threads this bridge is answering on; another client answers the rest.
        let Some((chat, to)) = self.turns.get(&thread).map(|t| (t.chat.clone(), t.to.clone())) else { return };
        // A stranger's turn asks no one and answers nothing: its link refuses every answer, so the
        // turn is interrupted instead of left waiting.
        if self.answers_threads.contains(&thread) {
            if let (Some(link), Some(turn)) = (self.answers.clone(), self.turns.get(&thread).and_then(|t| t.id.clone())) {
                tokio::spawn(async move {
                    let _ = link.request("turn/interrupt", json!({ "threadId": thread, "turnId": turn })).await;
                });
            }
            return;
        }
        // A group's task asks the owner and the named members, and only about its own folder (GR-7);
        // every other request of a group's turn is declined.
        let in_group = self.turns.get(&thread).is_some_and(|t| t.role.is_some()) || Groups::load(&self.config.dir).is_allowed(&chat);
        let ask = if in_group { self.group_ask(&chat, &thread, method, &params) } else { None };
        if in_group && ask.is_none() {
            let payload = match method {
                "item/permissions/requestApproval" => json!({ "permissions": {}, "scope": "turn" }),
                "item/tool/requestUserInput" => json!({ "answers": {} }),
                // The automation tool answers in the dynamic-tool shape, never as a command decision.
                "item/tool/call" => ragon_web_server::automation_tool::tool_reply(false, "Automation changes are not available in a group chat."),
                "mcpServer/elicitation/request" => json!({ "action": "decline" }),
                _ => json!({ "decision": "decline" }),
            };
            self.agent.respond(id, payload);
            let sender = self.turns.get(&thread).and_then(|t| t.sender.clone()).unwrap_or_default();
            crate::grouplog::refusal(&self.config.dir, (self.clock)(), &chat, &sender, "approval-in-group");
            return;
        }
        // Request ids are counted per link, so the answer belongs on the link the turn runs on.
        let Some(agent) = self.turns.get(&thread).and_then(|turn| turn.link.handle()) else { return };
        // What it asks (a command, files, a question) is part of the answer: with the air gap on it is
        // not shown in the messenger, and nobody there could answer it.
        if off_node(adapter_of(&chat)) {
            self.airgapped = (self.airgap)();
            if self.airgapped {
                self.withhold(&thread);
            }
            if self.turns.get(&thread).is_some_and(|turn| turn.withheld) {
                let refusal = match method {
                    "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => json!({ "decision": "decline" }),
                    "item/permissions/requestApproval" => json!({ "permissions": {}, "scope": "turn" }),
                    "item/tool/requestUserInput" => json!({ "answers": {} }),
                    "item/tool/call" => ragon_web_server::automation_tool::tool_reply(false, "Ragon is air-gapped."),
                    "mcpServer/elicitation/request" if self.asks_only_mcp.contains(&thread) || ragon_web_server::phone_browser::is_question(method, &json!({ "params": &params })) => {
                        json!({ "action": "decline" })
                    }
                    _ => return,
                };
                agent.respond(id, refusal);
                return;
            }
        }
        // An unguessable id: a callback naming one the hub never issued is ignored (MOONSHOT §3.2).
        let approval = ragon_web_server::auth::random_hex(8);
        // A group is not shown where the folder is on the node.
        let place = |path: &str| match &ask {
            Some(ask) => match std::path::Path::new(path).strip_prefix(&ask.folder) {
                Ok(rest) if rest.as_os_str().is_empty() => "the group's folder".to_string(),
                Ok(rest) => rest.display().to_string(),
                Err(_) => path.to_string(),
            },
            None => path.to_string(),
        };
        let mut deadline = Instant::now() + self.config.approval_timeout;
        let mut files: Vec<String> = Vec::new();
        let (mut text, options, replies, free_text) = match method {
            // This chat's own policy is `never`, where a host that is not on the managed list is refused
            // unasked. The policy that lets the browser ask makes the app-server ask about the host too.
            "item/commandExecution/requestApproval" if self.asks_only_mcp.contains(&thread) => {
                agent.respond(id, json!({ "decision": "decline" }));
                return;
            }
            "item/commandExecution/requestApproval" => {
                // The command itself is added last, in the room that everything else leaves (`command_card`).
                let mut text = String::new();
                if let Some(reason) = params.get("reason").and_then(Value::as_str) {
                    text.push_str(&format!("\nWhy: {}", prose(reason, 300)));
                }
                if let Some(cwd) = params.get("cwd").and_then(Value::as_str) {
                    text.push_str(&format!("\nIn: {}", named(&place(cwd))));
                }
                // Both whole: the end of a host's name says whose it is.
                if let Some(host) = params.pointer("/networkApprovalContext/host").and_then(Value::as_str) {
                    text.push_str(&format!("\nTo reach: {}", named(host)));
                }
                if !params["additionalPermissions"].is_null() {
                    text.push_str(&format!("\nWith more permissions:{}", permissions_block(&params["additionalPermissions"])));
                }
                (text, vec!["Approve once".to_string(), "Decline".to_string()], vec![Reply::Approve, Reply::Decline], false)
            }
            "item/fileChange/requestApproval" => {
                let known = params["itemId"].as_str().and_then(|item| self.turns.get(&thread)?.changes.proposed.get(item));
                let Some(known) = known else {
                    agent.respond(id, json!({ "decision": "decline" }));
                    self.notice(&to, FILES_NOT_KNOWN);
                    return;
                };
                files = known.iter().map(|file| file.lines(place)).collect();
                // The files themselves are added last, in the room that everything else leaves (`files_card`).
                let mut text = String::new();
                if let Some(reason) = params.get("reason").and_then(Value::as_str) {
                    text.push_str(&format!("\nWhy: {}", prose(reason, 500)));
                }
                if let Some(root) = params.get("grantRoot").and_then(Value::as_str) {
                    text.push_str(&format!("\nUnder: {}", named(&place(root))));
                }
                (text, vec!["Approve once".to_string(), "Decline".to_string()], vec![Reply::Approve, Reply::Decline], false)
            }
            "item/permissions/requestApproval" => {
                let mut text = "Ragon asks for more permissions".to_string();
                if let Some(reason) = params.get("reason").and_then(Value::as_str) {
                    text.push_str(&format!(": {}", prose(reason, 500)));
                }
                text.push_str(&permissions_block(&params["permissions"]));
                (text, vec!["Approve for this answer".to_string(), "Decline".to_string()], vec![Reply::Approve, Reply::Decline], false)
            }
            "item/tool/requestUserInput" => {
                let questions = params.get("questions").and_then(Value::as_array).cloned().unwrap_or_default();
                let secret = questions.iter().any(|q| q.get("isSecret") == Some(&Value::Bool(true)));
                if questions.len() != 1 || secret {
                    agent.respond(id, json!({ "answers": {} }));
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
                let mut text = field(question.get("header").and_then(Value::as_str).unwrap_or_default());
                let body = question.get("question").and_then(Value::as_str).unwrap_or_default();
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&visible(body));
                let labels: Option<Vec<String>> = match &question["options"] {
                    Value::Null => Some(Vec::new()),
                    Value::Array(options) => options.iter().map(|option| option["label"].as_str().map(str::to_owned)).collect(),
                    _ => None,
                };
                let Some(labels) = labels else {
                    agent.respond(id, json!({ "answers": {} }));
                    self.notice(&to, TOO_MANY_CHOICES);
                    return;
                };
                if labels.is_empty() && adapter_of(&chat) == "discord" {
                    // Discord cannot collect a typed approval response.
                    agent.respond(id, json!({ "answers": {} }));
                    self.notice(&to, "Ragon asked a question that needs a typed answer; answer it at a computer.");
                    return;
                }
                if labels.is_empty() {
                    text.push_str("\n(Reply with your answer, or NO to decline.)");
                    (text, vec!["Decline".to_string()], vec![Reply::Decline], true)
                } else {
                    let mut options: Vec<String> = labels.iter().map(|label| field(label)).collect();
                    // The refusal has a name that no answer of the agent's has.
                    let refusal = ["Decline", "Give no answer"].into_iter().find(|refusal| !labels.iter().any(|label| label.trim().eq_ignore_ascii_case(refusal)));
                    options.extend(refusal.map(str::to_string));
                    if refusal.is_none() || options.len() > 50 || !offer::can_be_offered(adapter_of(&chat), &options) {
                        agent.respond(id, json!({ "answers": {} }));
                        self.notice(&to, TOO_MANY_CHOICES);
                        return;
                    }
                    let mut replies: Vec<Reply> = labels.into_iter().map(Reply::Answer).collect();
                    replies.push(Reply::Decline);
                    (text, options, replies, false)
                }
            }
            "item/tool/call" => {
                let ns = params.get("namespace").and_then(Value::as_str);
                let tool = params.get("tool").and_then(Value::as_str).unwrap_or_default();
                if !ragon_web_server::automation_tool::is_automation_tool(ns, tool) {
                    agent.respond(id, ragon_web_server::automation_tool::tool_reply(false, format!("Ragon does not offer `{tool}` on the phone.")));
                    return;
                }
                let args = params.get("arguments").unwrap_or(&Value::Null);
                let op = match ragon_web_server::automation_tool::parse_call(args, Some(&thread), None, None) {
                    Ok(op) => op,
                    Err(err) => {
                        agent.respond(id, ragon_web_server::automation_tool::tool_reply(false, err));
                        return;
                    }
                };
                if let ragon_web_server::automation_tool::AutomationOp::View { id: filter_id } = op {
                    tokio::spawn(async move {
                        let reply = match agent.web_request("GET", "/api/automations", None).await {
                            Ok(list) => match ragon_web_server::automation_tool::format_view_response(&list, filter_id.as_deref()) {
                                Ok(text) => ragon_web_server::automation_tool::tool_reply(true, text),
                                Err(err) => ragon_web_server::automation_tool::tool_reply(false, err),
                            },
                            Err(err) => ragon_web_server::automation_tool::tool_reply(false, err),
                        };
                        agent.respond(id, reply);
                    });
                    return;
                }
                // On Discord only the buttons answer, so its card asks for no typed answer.
                let discord = adapter_of(&chat) == "discord";
                let Some(mut text) = ragon_web_server::automation_tool::phone_question_with_code(&op, if discord { "" } else { &approval[..8] }) else { return };
                if discord && let Some(question) = text.strip_suffix("\n\nReply YES or NO.") {
                    text = question.to_string();
                }
                (text, vec!["Yes".to_string(), "No".to_string()], vec![Reply::Approve, Reply::Decline], false)
            }
            "mcpServer/elicitation/request" if ragon_web_server::phone_browser::is_question(method, &json!({ "params": &params })) => {
                let waiting = self.approvals.values().filter(|pending| pending.method == method).count();
                let proof = self.browser_marks().and_then(|marks| ragon_airgapped::bridge_proof(&marks, &thread));
                let now = Instant::now();
                let remaining = params
                    .pointer("/_meta/ragonApprovalExpiresAtMs")
                    .and_then(Value::as_u64)
                    .map(|expires_at| expires_at.saturating_sub(now_ms()));
                let Some(remaining) = remaining else {
                    agent.respond(id, json!({ "action": "decline" }));
                    self.notice(&to, "Ragon's browser did not provide an approval deadline, so the question was refused.");
                    return;
                };
                if remaining == 0 {
                    agent.respond(id, json!({ "action": "decline" }));
                    self.notice(&to, "Ragon's browser question expired before it could be shown.");
                    return;
                }
                deadline = deadline.min(now + Duration::from_millis(remaining).min(self.config.approval_timeout));
                match (browser_question(&params), proof) {
                    (Some((text, options, replies)), Some(proof)) if waiting < MAX_BROWSER_QUESTIONS => {
                        params = json!({ "proof": proof });
                        (text, options, replies, false)
                    }
                    _ => {
                        agent.respond(id, json!({ "action": "decline" }));
                        self.notice(&to, "Ragon's browser asked something that cannot be answered here, so it was refused.");
                        return;
                    }
                }
            }
            // At `never` the app-server would have refused it; nobody else is there to answer.
            "mcpServer/elicitation/request" if self.asks_only_mcp.contains(&thread) => {
                agent.respond(id, json!({ "action": "decline" }));
                return;
            }
            _ => return,
        };
        if let Some(ask) = &ask {
            text.push_str(if ask.owner_only { "\nOnly the owner can answer this." } else { "\nOnly the owner or a named member can answer this." });
        }
        let adapter = adapter_of(&chat);
        let card = if method == "item/commandExecution/requestApproval" {
            command_card(adapter, params.get("command").and_then(Value::as_str), &text)
        } else if method == "item/fileChange/requestApproval" {
            files_card(adapter, &files, &text)
        } else {
            offered(adapter, &text, &options).then_some(text)
        };
        self.next_approval += 1;
        let pending = Pending {
            local: None,
            chat: chat.clone(),
            to: to.clone(),
            thread,
            request: id,
            method: method.to_string(),
            params,
            replies,
            free_text,
            deadline,
            seq: self.next_approval,
            link: Some(agent.id()),
            group: ask,
        };
        // Nobody approves what they were not shown.
        let Some(text) = card else {
            Self::respond(&pending, Self::payload(&pending, &Reply::Decline));
            self.notice(&to, TOO_LONG_TO_APPROVE);
            return;
        };
        self.offer(approval, pending, text, options);
    }

    /// Answers the server's request on the link that asked, never on one the chat was paired to since.
    fn respond(pending: &Pending, result: Value) {
        if let Some(agent) = pending.link.as_ref().and_then(LinkId::handle) {
            let sent = agent.respond_confirmed(pending.request.clone(), result);
            // The link of an earlier pairing ends with its last handle: not before `ragon web` has the answer.
            tokio::spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(30), sent).await;
                drop(agent);
            });
        }
    }

    /// What a group's task may ask the group (GR-7): a named member's running task, in the folder the
    /// group still has, about nothing outside it. None: the request is declined.
    fn group_ask(&self, chat: &str, thread: &str, method: &str, params: &Value) -> Option<GroupAsk> {
        let turn = self.turns.get(thread)?;
        let folder = self.thread_folder(chat, thread)?;
        if turn.role != Some(Role::Member)
            || self.group_role(chat, turn.sender.as_deref()?) != Role::Member
            || Groups::load(&self.config.dir).folder(chat) != Some(folder)
            || (off_node(adapter_of(chat)) && (self.airgap)())
        {
            return None;
        }
        let inside = |field: &str| params[field].is_null() || params[field].as_str().is_some_and(|path| inside_folder(folder, path));
        if !inside("cwd") || !inside("grantRoot") || !permissions_inside(folder, &params["permissions"]) || !permissions_inside(folder, &params["additionalPermissions"]) {
            return None;
        }
        let widens = !params["additionalPermissions"].is_null() || !params["networkApprovalContext"].is_null();
        let owner_only = match method {
            "item/commandExecution/requestApproval" if params["command"].is_string() || widens => widens,
            // The request names only the item: what it changes came with the item itself.
            "item/fileChange/requestApproval" => {
                let files = turn.changes.proposed.get(params["itemId"].as_str()?)?;
                if !files.iter().flat_map(FileChange::paths).all(|path| inside_folder(folder, path)) {
                    return None;
                }
                false
            }
            "item/permissions/requestApproval" => true,
            _ => return None,
        };
        Some(GroupAsk { folder: folder.to_string(), owner_only })
    }

    /// Why `sender` may not answer `approval` in a group now (GR-7): the role and the folder are read
    /// at the answer, not when it was asked.
    fn may_answer(&self, chat: &str, sender: &str, approval: &str) -> Result<(), &'static str> {
        if self.group_role(chat, sender) != Role::Member {
            return Err(WHO_MAY_APPROVE);
        }
        let Some(ask) = self.approvals.get(approval).and_then(|pending| pending.group.as_ref()) else { return Err(WHO_MAY_APPROVE) };
        if Groups::load(&self.config.dir).folder(chat) != Some(ask.folder.as_str()) {
            return Err("This group's folder changed, so the request is not open any more.");
        }
        if ask.owner_only && !self.is_owner(chat, sender) {
            return Err(ONLY_THE_OWNER);
        }
        Ok(())
    }

    fn group_reply(&mut self, chat: &str, to: &str, sender: &str, approval: &str, reply: Reply) {
        let Err(line) = self.may_answer(chat, sender, approval) else {
            self.resolve(approval, reply);
            self.answered(chat);
            return;
        };
        // One line per approval and person, and none in a flood (GR-11).
        let told = (approval.to_string(), sender.to_string());
        if !self.refusal_told.contains(&told) && self.refuse(chat, sender, "approval") {
            self.refusal_told.insert(told);
            self.notice(to, line);
        }
    }

    /// A button pressed on an approval in a group.
    fn group_answer(&mut self, chat: &str, to: &str, sender: &str, approval: &str, choice: usize) {
        let Some(pending) = self.approvals.get(approval) else {
            if self.group_role(chat, sender) == Role::Member && self.closed.iter().any(|closed| closed == approval) {
                self.notice(to, "That request is no longer open.");
            }
            return;
        };
        if pending.chat != chat || pending.group.is_none() {
            return;
        }
        let Some(reply) = pending.replies.get(choice).cloned() else { return };
        self.group_reply(chat, to, sender, approval, reply);
    }

    /// A typed `yes`, `no` or number in a group while its task asks. True when it was an answer,
    /// counted or refused.
    fn group_text_answer(&mut self, chat: &str, to: &str, sender: &str, text: &str) -> bool {
        let mut open: Vec<(&String, &Pending)> = self.approvals.iter().filter(|(_, p)| p.chat == chat && p.group.is_some()).collect();
        open.sort_by_key(|(_, p)| p.seq);
        let several = open.len() > 1;
        let Some((approval, pending)) = open.pop() else { return false };
        let Some(choice) = text_choice(text, pending.replies.len()) else { return false };
        let (approval, reply) = (approval.clone(), pending.replies[choice].clone());
        if several && !matches!(reply, Reply::Decline) && self.may_answer(chat, sender, &approval).is_ok() {
            self.notice(to, "Several requests are open here: press the button of the one you mean.");
            return true;
        }
        if self.by_name.contains(&approval) && !several && self.may_answer(chat, sender, &approval).is_ok() {
            self.notice(to, "Another request was open here before this one, so nothing was answered: use the button, the reaction or the code of the one you mean.");
            return true;
        }
        self.group_reply(chat, to, sender, &approval, reply);
        true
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
            ("item/tool/call", _) => {
                ragon_web_server::automation_tool::tool_reply(false, "The user declined the scheduled automation change.")
            }
            // The proof shows the browser that this bridge answers (`mark_browser`).
            ("mcpServer/elicitation/request", Reply::Choice(decision)) => {
                json!({ "action": "accept", "content": { "decision": decision, "proof": pending.params["proof"] } })
            }
            ("mcpServer/elicitation/request", _) => json!({ "action": "decline" }),
            (_, Reply::Approve) => json!({ "decision": "accept" }),
            (_, _) => json!({ "decision": "decline" }),
        }
    }

    /// Closes a retired card with `outcome` only once `ragon web` took the answer (`sent`), and keeps the
    /// link that carries it (`agent`) until then.
    fn close_when_sent(&self, to: String, id: String, agent: AgentHandle, sent: tokio::sync::oneshot::Receiver<bool>, outcome: String) {
        let settled = self.settled_tx.clone();
        tokio::spawn(async move {
            let outcome = confirmed(sent, outcome).await;
            drop(agent);
            let _ = settled.send((to, id, outcome));
        });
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
                (Local::NightAdd { .. }, _) if off_node(adapter_of(&pending.chat)) && self.airgapped => {
                    "Not sent: the air gap is on."
                }
                (Local::NightAdd { task }, Reply::Answer(repo)) => {
                    self.night_queue(&pending.chat, &pending.to, repo, task);
                    "Queueing it."
                }
                (Local::NightAdd { .. }, _) => "Not queued.",
                (Local::AutoOp { .. }, Reply::Approve) if off_node(adapter_of(&pending.chat)) && self.airgapped => {
                    "Not sent: the air gap is on."
                }
                (Local::AutoOp { op }, Reply::Approve) => {
                    if let Some(ask) = &pending.group {
                        self.group_auto_confirmed(&pending.chat, &pending.to, &ask.folder, op.clone());
                    }
                    "Doing it."
                }
                (Local::AutoOp { .. }, _) => "Not done.",
                (Local::LaunchPair { id }, _) if off_node(adapter_of(&pending.chat)) && self.airgapped => {
                    self.launch_pair_decide(id, false);
                    "Not sent: the air gap is on."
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
            };
            self.close(pending.chat, pending.to, approval.to_string(), outcome);
            return;
        }
        // Looking up the chat's link drops one it no longer uses; the one that asked still gets its answer.
        let _asked = pending.link.as_ref().and_then(LinkId::handle);
        // A YES counts only while the chat still uses the link that asked, and only in time: a chat
        // paired again in between may belong to another account.
        let refused = if pending.deadline <= Instant::now() {
            Some("Declined: no answer in time.")
        } else if !pending.link.as_ref().is_some_and(|link| link.is(&self.agent_for(&pending.chat))) {
            Some("Not sent: this chat was paired again after the question. Ask once more.")
        } else {
            None
        };
        if let Some(outcome) = refused.filter(|_| !matches!(reply, Reply::Decline)) {
            Self::respond(&pending, Self::payload(&pending, &Reply::Decline));
            self.close(pending.chat, pending.to, approval.to_string(), outcome);
            return;
        }
        if off_node(adapter_of(&pending.chat)) && self.airgapped {
            let declined = if pending.method == "item/tool/call" {
                ragon_web_server::automation_tool::tool_reply(false, "Ragon is air-gapped.")
            } else {
                Self::payload(&pending, &Reply::Decline)
            };
            Self::respond(&pending, declined);
            self.close(pending.chat, pending.to, approval.to_string(), "Not sent: the air gap is on.");
            return;
        }
        if pending.method == "item/tool/call" {
            if matches!(reply, Reply::Approve)
                && let Ok(op) = ragon_web_server::automation_tool::parse_call(pending.params.get("arguments").unwrap_or(&Value::Null), Some(&pending.thread), None, None)
                && let Some((http_method, path, body)) = ragon_web_server::automation_tool::mutation_request(&op)
            {
                let Some(agent) = pending.link.as_ref().and_then(LinkId::handle) else { return };
                let req_id = pending.request.clone();
                self.retire(pending.chat.clone(), approval);
                let settled = self.settled_tx.clone();
                let (to, card) = (pending.to, approval.to_string());
                tokio::spawn(async move {
                    let (result, made) = match agent.web_request(http_method, &path, body).await {
                        Ok(res) => (ragon_web_server::automation_tool::tool_reply(
                            true,
                            serde_json::to_string_pretty(&res).unwrap_or_else(|_| res.to_string()),
                        ), true),
                        Err(err) => (ragon_web_server::automation_tool::tool_reply(false, err), false),
                    };
                    let sent = agent.respond_confirmed(req_id, result);
                    let outcome = match made {
                        true => match confirmed(sent, "Approved.".to_string()).await {
                            outcome if outcome == "Approved." => outcome,
                            _ => "Done, but Ragon did not get the answer.".to_string(),
                        },
                        false => "Not done: Ragon could not make the change.".to_string(),
                    };
                    let _ = settled.send((to, card, outcome));
                });
                return;
            }
            Self::respond(&pending, Self::payload(&pending, &Reply::Decline));
            self.close(pending.chat, pending.to, approval.to_string(), "Declined.");
            return;
        }
        let payload = Self::payload(&pending, &reply);
        let outcome = match &reply {
            Reply::Approve | Reply::Choice(_) => "Approved.".to_string(),
            Reply::Decline => "Declined.".to_string(),
            Reply::Answer(answer) => format!("Answered: {}", cut(&field(answer), 100)),
        };
        // The link that asked is gone altogether.
        let Some(agent) = pending.link.as_ref().and_then(LinkId::handle) else {
            self.close(pending.chat, pending.to, approval.to_string(), NOT_TAKEN);
            return;
        };
        let sent = agent.respond_confirmed(pending.request.clone(), payload);
        self.retire(pending.chat.clone(), approval);
        self.close_when_sent(pending.to, approval.to_string(), agent, sent, outcome);
    }

    fn answer(&mut self, chat: &str, approval: &str, choice: usize) {
        let Some(pending) = self.approvals.get(approval) else {
            if off_node(adapter_of(chat)) && self.airgapped {
                self.notice(chat, &airgap_pause(adapter_of(chat)));
            } else if self.closed.iter().any(|closed| closed == approval) {
                self.notice(chat, "That request is no longer open.");
            }
            return;
        };
        let same_chat = match pending.local {
            Some(Local::LaunchPair { .. }) => base_of(&pending.chat) == base_of(chat),
            _ => pending.chat == chat,
        };
        // A group's request is answered only with a sender, by `group_answer`.
        if !same_chat || pending.group.is_some() {
            return;
        }
        let Some(reply) = pending.replies.get(choice).cloned() else { return };
        let asked_in = pending.chat.clone();
        self.resolve(approval, reply);
        self.answered(&asked_in);
    }

    /// What the typed `words` answer the open question `approval` with.
    fn typed_reply(&self, approval: &str, words: &str) -> Option<Reply> {
        let pending = self.approvals.get(approval)?;
        if pending.free_text {
            let refused = matches!(words.trim().to_ascii_lowercase().as_str(), "no" | "decline");
            return Some(if refused { Reply::Decline } else { Reply::Answer(words.trim().to_string()) });
        }
        let choice = text_choice(words, pending.replies.len())?;
        pending.replies.get(choice).cloned()
    }

    /// An answer that names its question: the answer, and then the first eight digits of the nonce.
    /// True when it was one.
    fn answer_by_name(&mut self, chat: &str, text: &str) -> bool {
        let Some((words, code)) = text.trim().trim_end_matches(['.', '!']).rsplit_once(char::is_whitespace) else { return false };
        if words.starts_with('/') || code.len() < 8 || !code.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        let named = |id: &String| id.eq_ignore_ascii_case(code) || id.get(..8).is_some_and(|short| short.eq_ignore_ascii_case(code));
        let answers = |p: &Pending| p.chat == chat && p.group.is_none() && p.method != "item/tool/call" && !matches!(p.local, Some(Local::LaunchPair { .. }));
        let Some(approval) = self.approvals.iter().find(|(id, p)| named(id) && answers(p)).map(|(id, _)| id.clone()) else {
            let over = text_choice(words, 9).or_else(|| text_choice(words, 2)).is_some() && self.closed.iter().any(named);
            if over {
                self.notice(chat, "That request is no longer open.");
            }
            return over;
        };
        if adapter_of(chat) == "discord" {
            self.notice(chat, DISCORD_BUTTONS_ONLY);
            return true;
        }
        match self.typed_reply(&approval, words) {
            Some(reply) => {
                self.resolve(&approval, reply);
                self.answered(chat);
            }
            None => self.ask_again(chat, &approval),
        }
        true
    }

    /// A plain answer that may be meant for another question answers nothing: the open question is
    /// shown again, with the answer that names it.
    fn ask_again(&self, chat: &str, approval: &str) {
        let (Some((text, options)), Some(pending)) = (self.cards.get(approval), self.approvals.get(approval)) else { return };
        let code = &approval[..8.min(approval.len())];
        let how = match options.as_slice() {
            _ if pending.free_text => format!("Reply with your answer and then {code}, or NO {code}."),
            [yes, no] => format!("Reply YES {code} or NO {code}.\nYES: {yes}\nNO: {no}"),
            _ => format!("Reply with the number and the code, such as 1 {code}, or NO {code}.\n{}", offer::listed(options)),
        };
        self.notice(chat, format!("Another question was open before this one, so nothing was answered. This one is open:\n\n{text}\n\n{how}"));
    }

    /// `yes`/`no`/a number/free text, when the chat has an open approval. Returns true when the
    /// message was taken as the answer. `Local::LaunchPair` is answered only by the inline button's
    /// callback nonce, never by chat text (CHAT_REPOS §12.1 G2).
    fn answer_by_text(&mut self, chat: &str, text: &str) -> bool {
        if self.answer_by_name(chat, text) {
            return true;
        }
        if let Some((approve, Some(code))) = ragon_web_server::automation_tool::parse_automation_confirmation(text)
            && code.len() >= 8
        {
            let matched = self
                .approvals
                .iter()
                .find(|(id, p)| {
                    p.chat == chat
                        && p.method == "item/tool/call"
                        && (id.eq_ignore_ascii_case(code) || id.get(..8).is_some_and(|short| short.eq_ignore_ascii_case(code)))
                })
                .map(|(id, _)| id.clone());
            if let Some(approval) = matched {
                if adapter_of(chat) == "discord" {
                    self.notice(chat, DISCORD_BUTTONS_ONLY);
                    return true;
                }
                self.resolve(&approval, if approve { Reply::Approve } else { Reply::Decline });
                self.answered(chat);
                return true;
            }
            if self
                .closed
                .iter()
                .any(|c| c.eq_ignore_ascii_case(code) || c.get(..8).is_some_and(|short| short.eq_ignore_ascii_case(code)))
            {
                self.notice(chat, "That request is no longer open.");
                return true;
            }
            if self.approvals.values().any(|p| p.chat == chat && p.method == "item/tool/call") {
                self.notice(chat, "No open scheduled automation request matches that confirmation code.");
                return true;
            }
        }

        let open: Vec<(String, &Pending)> = self
            .approvals
            .iter()
            .filter(|(_, p)| p.chat == chat && p.group.is_none() && !matches!(p.local, Some(Local::LaunchPair { .. })))
            .map(|(id, p)| (id.clone(), p))
            .collect();
        if open.is_empty() {
            return false;
        }

        let word = text.trim().to_ascii_lowercase();
        let looks_like_generic_reply = ragon_web_server::automation_tool::parse_automation_confirmation(text).is_some()
            || matches!(word.as_str(), "yes" | "y" | "approve" | "ok" | "✅" | "no" | "n" | "decline" | "❌")
            || ragon_web_server::ascii_uint::<usize>(&word).is_some_and(|n| (1..=9).contains(&n));

        // Before any choice of a card, so a typed yes never reaches an older one either.
        if adapter_of(chat) == "discord" {
            if looks_like_generic_reply {
                self.notice(chat, DISCORD_BUTTONS_ONLY);
            }
            return looks_like_generic_reply;
        }

        if let Some((auto_id, _)) = open.iter().filter(|(_, p)| p.method == "item/tool/call").max_by_key(|(_, p)| p.seq) {
            let code = &auto_id[..8.min(auto_id.len())];
            if open.len() == 1 && !self.by_name.contains(auto_id) {
                if let Some((approve, None)) = ragon_web_server::automation_tool::parse_automation_confirmation(text) {
                    let target = auto_id.clone();
                    self.resolve(&target, if approve { Reply::Approve } else { Reply::Decline });
                    self.answered(chat);
                    return true;
                }
                if looks_like_generic_reply {
                    let msg = format!("Reply YES or NO (or YES {code} / NO {code}) to answer the scheduled automation request.");
                    self.notice(chat, &msg);
                    return true;
                }
                return false;
            }
            if looks_like_generic_reply {
                let msg = format!("Multiple requests were open; tap a button or reply YES {code} or NO {code} to answer the scheduled automation request.");
                self.notice(chat, &msg);
                return true;
            }
            return false;
        }

        let Some((approval, free_text)) = open.into_iter().max_by_key(|(_, p)| p.seq).map(|(id, p)| (id, p.free_text)) else { return false };
        if free_text && word.starts_with('/') {
            return false;
        }
        let reply = self.typed_reply(&approval, text);
        // An answer in words can not be meant for a question of yes or no.
        if self.by_name.contains(&approval) && (looks_like_generic_reply || (reply.is_some() && !free_text)) {
            self.ask_again(chat, &approval);
            return true;
        }
        let Some(reply) = reply else { return false };
        self.resolve(&approval, reply);
        self.answered(chat);
        true
    }

    pub fn on_tick(&mut self) {
        self.save_cards();
        let now = Instant::now();
        let at = (self.clock)();
        self.retention.tick(&self.config.dir, at);
        // Also while the log is off: what it holds still goes after 30 days.
        self.message_log.purge_in_background(at);
        self.limiter.sweep(at);
        self.check_limits();
        if now.duration_since(self.airgap_read) >= self.config.airgap_interval {
            self.airgapped = (self.airgap)();
            self.airgap_read = now;
            if let Some(file) = &self.config.settings_file {
                self.config.settings = ChatSettings::load_for(self.config.browser_home.as_deref(), Some(file));
                self.config.message_log = ragon_web_server::admin::messages::switch_on(file);
            }
        }
        self.withhold_sealed();
        let mut drafts = Vec::new();
        for turn in self.turns.values_mut().filter(|turn| !turn.withheld) {
            let since = now.duration_since(turn.last_draft);
            if (turn.dirty && since >= self.config.draft_interval) || since >= self.config.draft_refresh {
                turn.dirty = false;
                turn.last_draft = now;
                drafts.push(Outbound::Draft { chat: turn.to.clone(), text: turn.draft() });
            }
        }
        for draft in drafts {
            self.send(draft);
        }
        // A turn that waits in the queue says so once (the one-message rule), with its place.
        let after = self.config.place_after.as_millis() as u64;
        let mut places = Vec::new();
        for turn in self.turns.values_mut().filter(|turn| !turn.withheld && !turn.stopped && !turn.place_told) {
            let waited = now_ms().saturating_sub(turn.started_ms);
            if let Some(place) = turn.place.filter(|_| waited >= after && turn.items.is_empty()) {
                turn.place_told = true;
                let secs = waited / 1000;
                let time = if secs < 60 { format!("{secs}s") } else { format!("{}m{:02}s", secs / 60, secs % 60) };
                places.push((turn.to.clone(), format!("Still working ({time}): You are number {place} in the queue")));
            }
        }
        for (to, line) in places {
            self.notice(&to, line);
        }
        // A group whose folder was changed, cleared or no longer allowed answers nothing any more.
        let groups = self.approvals.values().any(|p| p.group.is_some()).then(|| Groups::load(&self.config.dir));
        let moved = |p: &Pending| p.group.as_ref().is_some_and(|ask| groups.as_ref().and_then(|groups| groups.folder(&p.chat)) != Some(ask.folder.as_str()));
        let expired: Vec<String> = self.approvals.iter().filter(|(_, p)| p.deadline <= now || moved(p)).map(|(id, _)| id.clone()).collect();
        for approval in expired {
            if let Some(pending) = self.approvals.remove(&approval) {
                if let Some(local) = &pending.local {
                    let outcome = match local {
                        Local::NightAdd { .. } | Local::AutoOp { .. } if pending.deadline > now => "Not done: this group's folder changed.",
                        Local::AutoOp { .. } => "No answer in time; not done.",
                        Local::SendFile { .. } => "No answer in time; the file stays in the thread's folder.",
                        Local::NightAdd { .. } => "No answer in time; not queued.",
                        Local::LaunchPair { id } => {
                            self.launch_pair_decide(id, false);
                            "Declined: no answer in time."
                        }
                        Local::RepoConfirm { .. } => "No answer in time; nothing was sent.",
                    };
                    self.close(pending.chat, pending.to, approval, outcome);
                    continue;
                }
                Self::respond(&pending, Self::payload(&pending, &Reply::Decline));
                let outcome = if pending.deadline <= now { "Declined: no answer in time." } else { "Declined: this group's folder changed." };
                self.close(pending.chat, pending.to, approval, outcome);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A link that starts threads named `{prefix}N` and takes every turn but one that says `boom`.
    fn scripted_link(prefix: &'static str) -> AgentHandle {
        let (link, mut commands) = AgentHandle::channel();
        tokio::spawn(async move {
            let mut threads = 0;
            while let Some(command) = commands.recv().await {
                match command {
                    crate::agent::AgentCommand::Request { method, params, reply, .. } => {
                        let _ = reply.send(match method.as_str() {
                            "thread/start" => {
                                threads += 1;
                                Ok(json!({ "thread": { "id": format!("{prefix}{threads}") } }))
                            }
                            "turn/start" if params["input"][0]["text"] == "boom" => Err("the model is down".to_string()),
                            "turn/start" => Ok(json!({ "turn": { "id": "tu1" } })),
                            _ => Ok(json!({})),
                        });
                    }
                    crate::agent::AgentCommand::Web { reply, .. } => {
                        let _ = reply.send(Ok(json!({ "level": "off" })));
                    }
                    _ => {}
                }
            }
        });
        link
    }

    /// A link that waits for the test to deliver turn/started, and records interrupts.
    fn pending_group_stop_link() -> (AgentHandle, tokio::sync::mpsc::UnboundedReceiver<Value>) {
        let (link, mut commands) = AgentHandle::channel();
        let (record, mut interrupts) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut threads = 0;
            while let Some(command) = commands.recv().await {
                match command {
                    crate::agent::AgentCommand::Request { method, params, reply, .. } => {
                        let result = match method.as_str() {
                            "thread/start" => {
                                threads += 1;
                                json!({ "thread": { "id": format!("thread{threads}") } })
                            }
                            "turn/interrupt" => {
                                record.send(params).unwrap();
                                json!({})
                            }
                            _ => json!({}),
                        };
                        let _ = reply.send(Ok(result));
                    }
                    crate::agent::AgentCommand::Web { path, reply, .. } => {
                        let thread = path.strip_prefix("/api/airgapped?thread=").unwrap_or_default();
                        let _ = reply.send(Ok(json!({ "thread": thread, "level": "off" })));
                    }
                    _ => {}
                }
            }
        });
        (link, interrupts)
    }

    #[tokio::test]
    async fn shared_group_turns_identify_distinct_members() {
        let dir = tempfile::tempdir().unwrap();
        let group = "telegram:-100";
        Groups::apply(dir.path(), &crate::groups::Change::Allow { chat: group, name: "Team" }).unwrap();
        for user in ["11", "22"] {
            Groups::apply(dir.path(), &crate::groups::Change::AddMember { chat: group, user }).unwrap();
        }
        let (link, mut commands) = AgentHandle::channel();
        let (record, mut forwarded) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(command) = commands.recv().await {
                match command {
                    crate::agent::AgentCommand::Request { method, params, reply, .. } => {
                        let outcome = match method.as_str() {
                            "thread/start" => json!({ "thread": { "id": "shared" } }),
                            "turn/start" => {
                                record.send(params).unwrap();
                                json!({})
                            }
                            _ => json!({}),
                        };
                        let _ = reply.send(Ok(outcome));
                    }
                    crate::agent::AgentCommand::Web { reply, .. } => {
                        let _ = reply.send(Ok(json!({ "thread": "shared", "level": "off" })));
                    }
                    _ => {}
                }
            }
        });
        let mut config = HubConfig::new(dir.path().into());
        config.messenger_groups = true;
        let mut hub = Hub::new(config, link, Box::new(|| false));
        for (sender, text) in [("11", "first question"), ("22", "second question")] {
            hub.on_inbound(Inbound::Group {
                chat: group.into(), sender: sender.into(), tagged: true, text: text.into(),
            }).await;
        }
        let first = forwarded.try_recv().unwrap();
        assert!(forwarded.try_recv().is_err(), "the second question waits");
        hub.on_event(json!({ "method": "turn/completed", "params": {
            "threadId": "shared", "turn": { "id": "first", "status": "completed", "items": [] }
        } })).await;
        let second = forwarded.try_recv().unwrap();
        assert_eq!(first["threadId"], second["threadId"]);
        assert_eq!(first["input"][0]["text"], "Member 1: first question");
        assert_eq!(second["input"][0]["text"], "Member 2: second question");
    }

    #[tokio::test]
    async fn group_stop_does_not_enqueue_a_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let group = "telegram:-100";
        Groups::apply(dir.path(), &crate::groups::Change::Allow { chat: group, name: "Project room" }).unwrap();
        Groups::apply(dir.path(), &crate::groups::Change::AddMember { chat: group, user: "42" }).unwrap();
        let other = "wecom:~team";
        Groups::apply(dir.path(), &crate::groups::Change::Allow { chat: other, name: "Other group" }).unwrap();
        Groups::apply(dir.path(), &crate::groups::Change::AddMember { chat: other, user: "42" }).unwrap();
        let (link, mut interrupts) = pending_group_stop_link();
        let mut config = HubConfig::new(dir.path().to_path_buf());
        config.messenger_groups = true;
        let mut hub = Hub::new(config, link, Box::new(|| false));
        let say = |topic: &str, sender: &str, text: &str| Inbound::Group {
            chat: format!("{group}/{topic}"), sender: sender.into(), tagged: true, text: text.into(),
        };

        let wecom = |input| Inbound::WecomGroup {
            chat: other.into(), request: WecomRequest { id: "request".into(), member: "42".into() }, input,
        };
        hub.on_inbound(say("1", "42", "first")).await;
        hub.on_inbound(wecom(WecomGroupInput::Text("other turn".into()))).await;
        hub.on_inbound(wecom(WecomGroupInput::Text("other follow-up".into()))).await;
        assert!(hub.turns.get("thread1").is_some_and(|turn| turn.id.is_none()));
        hub.on_inbound(say("1", "42", "queued here")).await;
        hub.on_inbound(say("2", "42", "queued elsewhere")).await;
        hub.on_inbound(say("1", "99", "/stop")).await;
        assert_eq!(hub.group_queue["thread1"].len(), 2);

        hub.on_inbound(say("3", "42", "/stop")).await;
        assert!(interrupts.try_recv().is_err(), "wait for the turn id");
        let started = json!({ "method": "turn/started", "params": { "threadId": "thread1", "turn": { "id": "turn" } } });
        hub.on_event(started.clone()).await;
        hub.on_event(started).await;
        assert_eq!(interrupts.try_recv().ok(), Some(json!({ "threadId": "thread1", "turnId": "turn" })));
        assert!(interrupts.try_recv().is_err());
        assert!(hub.group_queue.get("thread1").is_none_or(|waiting| waiting.is_empty()));
        assert_eq!(hub.group_queue["thread2"].len(), 1);
    }

    #[tokio::test]
    async fn group_stop_wecom_waits_for_the_turn_id_and_drops_follow_ups() {
        let dir = tempfile::tempdir().unwrap();
        let chat = "wecom:~team";
        Groups::apply(dir.path(), &crate::groups::Change::Allow { chat, name: "Team" }).unwrap();
        Groups::apply(dir.path(), &crate::groups::Change::AddMember { chat, user: "42" }).unwrap();
        let (link, mut interrupts) = pending_group_stop_link();
        let mut config = HubConfig::new(dir.path().to_path_buf());
        config.messenger_groups = true;
        let mut hub = Hub::new(config, link, Box::new(|| false));
        let inbound = |input| Inbound::WecomGroup {
            chat: chat.into(), request: WecomRequest { id: "request".into(), member: "42".into() }, input,
        };
        hub.on_inbound(inbound(WecomGroupInput::Text("first".into()))).await;
        hub.on_inbound(inbound(WecomGroupInput::Text("waiting".into()))).await;
        assert!(hub.turns["thread1"].id.is_none());
        assert_eq!(hub.group_queue["thread1"].len(), 1);

        hub.on_inbound(inbound(WecomGroupInput::Stop)).await;
        assert!(interrupts.try_recv().is_err(), "wait for the turn id");
        hub.on_event(json!({ "method": "turn/started", "params": { "threadId": "thread1", "turn": { "id": "turn" } } })).await;
        assert_eq!(interrupts.try_recv().ok(), Some(json!({ "threadId": "thread1", "turnId": "turn" })));
        assert!(hub.group_queue.get("thread1").is_none_or(|waiting| waiting.is_empty()));
    }

    #[tokio::test(start_paused = true)]
    async fn sync_notice_poll_delivers_approval_after_hub_generation_changes() {
        let dir = tempfile::tempdir().unwrap();
        let (agent, mut commands) = AgentHandle::channel();
        let mut config = HubConfig::new(dir.path().into());
        config.settings.sync_notices_to = vec!["matrix".into()];
        let mut hub = Hub::new(config, agent, Box::new(|| false));
        hub.threads.chats.insert("matrix:owner".into(), Default::default());
        let (out, mut notices) = mpsc::unbounded_channel();
        hub.add_adapter("matrix", out);
        std::fs::write(dir.path().join("sync-notice-seen"), "first 5").unwrap();
        let service = tokio::spawn(async move {
            while let Some(command) = commands.recv().await {
                if let crate::agent::AgentCommand::Web { path, reply, .. } = command {
                    let answer = match path.as_str() {
                        "/api/sync/notices?after=5&generation=first" => json!({
                            "generation": "second", "seq": 11, "latest": 1,
                            "notices": [{ "seq": 1, "text": "Approval needed: Build" }],
                        }),
                        "/api/sync/notices?after=11&generation=second" => json!({
                            "generation": "second", "seq": 11, "latest": 1, "notices": [],
                        }),
                        _ => json!({}),
                    };
                    let _ = reply.send(Ok(answer));
                }
            }
        });
        let (inbound, input) = mpsc::unbounded_channel();
        let (_events, event_input) = mpsc::unbounded_channel();
        let bridge = tokio::spawn(hub.run(input, event_input));
        let sent = tokio::time::timeout(Duration::from_secs(3), notices.recv()).await
            .expect("bug #5647: the short tick did not deliver the approval").unwrap();
        assert!(matches!(sent, Outbound::Notice { chat, text } if chat == "matrix:owner" && text.starts_with("Approval needed: Build")));
        assert!(tokio::time::timeout(Duration::from_secs(3), notices.recv()).await.is_err());
        assert_eq!(std::fs::read_to_string(dir.path().join("sync-notice-seen")).unwrap(), "second 11");
        drop(inbound);
        bridge.await.unwrap();
        service.await.unwrap();
    }

    #[tokio::test]
    async fn sync_notices_bootstrap_legacy_and_migrate_a_numeric_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let cursor = dir.path().join("sync-notice-seen");
        let (agent, mut commands) = AgentHandle::channel();
        let mut hub = Hub::new(HubConfig::new(dir.path().into()), agent, Box::new(|| false));
        hub.threads.chats.insert("matrix:owner".into(), Default::default());
        let (out, mut notices) = mpsc::unbounded_channel();
        hub.add_adapter("matrix", out);
        let service = tokio::spawn(async move {
            for (expected, answer) in [
                ("/api/sync/notices?after=0", json!({
                    "latest": 5, "notices": [{ "seq": 5, "text": "Earlier approval" }],
                })),
                ("/api/sync/notices?after=5", json!({
                    "latest": 5, "seq": 10, "generation": "new-hub", "notices": [],
                })),
            ] {
                let Some(crate::agent::AgentCommand::Web { path, reply, .. }) = commands.recv().await else {
                    panic!("expected a sync notice poll");
                };
                assert_eq!(path, expected);
                let _ = reply.send(Ok(answer));
            }
        });
        hub.push_sync_notices().await;
        assert_eq!(std::fs::read_to_string(&cursor).unwrap(), "5");
        assert!(notices.try_recv().is_err(), "first read suppresses the old notice");
        hub.push_sync_notices().await;
        assert_eq!(std::fs::read_to_string(&cursor).unwrap(), "new-hub 10");
        assert!(notices.try_recv().is_err(), "migration does not replay the old notice");
        service.await.unwrap();
    }

    /// Tracker #425: a one-shot answer to an unnamed group member leaves no subscription behind,
    /// whether it is answered, fails to start or is cut off; the group's own one stands.
    #[tokio::test]
    async fn bug_425_an_answers_only_turn_leaves_no_subscription() {
        let dir = std::env::temp_dir().join(format!("ragon-chat-hub-425-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let group = "telegram:-100";
        assert!(Groups::apply(&dir, &crate::groups::Change::Allow { chat: group, name: "Project room" }).unwrap());
        assert!(Groups::apply(&dir, &crate::groups::Change::AddMember { chat: group, user: "42" }).unwrap());
        let mut config = HubConfig::new(dir.clone());
        config.messenger_groups = true;
        let mut hub = Hub::new(config, scripted_link("th"), Box::new(|| false)).with_answers_link(scripted_link("an"));
        let say = |sender: &str, text: &str| Inbound::Group { chat: group.into(), sender: sender.into(), tagged: true, text: text.into() };
        let subscribed = |hub: &Hub| hub.subscribed.keys().cloned().collect::<Vec<_>>();
        let done = |thread: &str| json!({ "method": "turn/completed", "params": { "threadId": thread, "turn": { "id": "tu1", "status": "completed", "items": [] } } });

        hub.on_inbound(say("42", "build it")).await;
        hub.on_event(done("th1")).await;
        assert_eq!(subscribed(&hub), ["th1"], "a member's subscription is retained");

        hub.on_inbound(say("99", "what is this")).await;
        assert!(hub.answers_threads.contains("an1") && hub.turns.contains_key("an1"), "the answer is running");
        hub.on_event(done("an1")).await;
        assert!(hub.answers_threads.is_empty() && hub.turns.is_empty());
        assert_eq!(subscribed(&hub), ["th1"], "an answered question retains no subscription");

        hub.on_inbound(say("99", "boom")).await;
        assert_eq!(subscribed(&hub), ["th1"], "a question that failed to start retains no subscription");

        hub.on_inbound(say("99", "and this")).await;
        hub.on_event(json!({ "method": crate::agent::ANSWERS_LOST })).await;
        assert!(hub.answers_threads.is_empty() && hub.turns.is_empty());
        assert_eq!(subscribed(&hub), ["th1"], "a cut off answer retains no subscription");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bug_3729_the_browsers_question_shows_what_can_not_be_seen() {
        let ask = |message: &str| {
            let schema = json!({ "properties": { "decision": { "default": "deny", "enum": ["once", "deny"] } } });
            browser_question(&json!({ "message": message, "requestedSchema": schema })).unwrap().0
        };
        assert_eq!(ask("Open shop.example?\nFor this answer."), "Ragon's browser asks:\nOpen shop.example?\nFor this answer.");
        assert_eq!(ask("Open \u{202e}moc.live\u{2066}?"), "Ragon's browser asks:\nOpen \\u{202e}moc.live\\u{2066}?");
    }

    fn turn(items: &[(&str, &str, Option<&str>)]) -> Turn {
        Turn {
            chat: "telegram:1".to_string(),
            to: "telegram:1".to_string(),
            taken_up: false,
            commands: HashSet::new(),
            link: crate::agent::AgentHandle::channel().0.id(),
            id: None,
            items: items.iter().map(|(id, text, phase)| (id.to_string(), text.to_string(), phase.map(str::to_string))).collect(),
            error: None,
            dirty: false,
            last_draft: Instant::now(),
            watch: Watch::new(0),
            place: None,
            place_told: false,
            limit_reason: None,
            interrupt_failed: Arc::default(),
            interrupted_at: Instant::now(),
            stopped: false,
            stop_pending: false,
            recheck: None,
            withheld: false,
            sealed: Arc::default(),
            level_asked: Instant::now(),
            started_ms: 0,
            role: None,
            sender: None,
            changes: Changes::default(),
        }
    }

    fn pending(method: &str, params: Value) -> Pending {
        Pending {
            chat: "telegram:1".to_string(),
            to: "telegram:1".to_string(),
            thread: "t1".to_string(),
            request: Value::Null,
            method: method.to_string(),
            params,
            replies: Vec::new(),
            free_text: false,
            deadline: Instant::now(),
            seq: 0,
            local: None,
            link: None,
            group: None,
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
        assert!(off_node("telegram") && off_node("discord") && off_node("wechat") && off_node("wecom") && off_node("kakao"));
        assert!(pushable("telegram") && pushable("matrix") && !pushable("wechat") && !pushable("wecom") && !pushable("kakao"));
        assert!(!off_node("matrix") && !off_node("signal") && !off_node(""));
        assert!(airgap_pause("discord").contains("so Discord is paused"));
        assert!(airgap_pause("telegram").contains("so Telegram is paused"));
        assert!(airgap_pause("telegram").starts_with(AIRGAP_LINE) && airgap_withheld("telegram").starts_with(AIRGAP_LINE));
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
        assert_eq!(parse_auto_op("delete daily-1"), Err(AUTO_USAGE));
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

    #[test]
    fn command_card_does_not_cut_short_when_an_ordinary_cyrillic_letter_follows_lookalikes() {
        // 1,000 characters (`COMMAND_SHOWN`): the Cyrillic word ends in `\u{431}` (not a Latin
        // look-alike), so `literal(&prefix)` takes the earlier escapes away and fits whole.
        let prefix = format!("cat a/{}\u{431}/{}", "\u{430}".repeat(500), "x".repeat(492));
        assert_eq!(prefix.chars().count(), COMMAND_SHOWN);
        assert_eq!(literal(&prefix), prefix);
        assert!(command_card("telegram", Some(&prefix), "\nFolder: /w").is_some());

        // With 108 more characters, 1,000 of them still fit, leaving 108 unshown. A shorter cut,
        // before `\u{431}`, writes every look-alike out and does not fit.
        let command = format!("{prefix}{}", "y".repeat(108));
        let card = command_card("telegram", Some(&command), "\nFolder: /w").unwrap();
        assert!(fits("telegram", &card));
        assert!(
            card.contains("⚠️ The last 108 characters of the command are not shown.\n") && card.contains(&format!("```\n{prefix}…\n```")),
            "preview was cut wrongly:\n{card}"
        );
    }
}
