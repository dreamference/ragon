//! `ragon-signal serve`: the daemon (specs/DREAMFERENCE_RAGON_SIGNAL.md §2, §8). It runs
//! signal-cli as a child, keeps one connection to `ragon web`, and carries out what the conversation
//! (`bridge.rs`) decides. Nothing here decides anything: every rule is in `gate.rs` and `bridge.rs`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use ragon_log::telemetry;
use ragon_log::telemetry::Channel;
use ragon_log::telemetry::TurnTraces;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::agent;
use crate::agent::Connection;
use crate::agent::Incoming;
use crate::agent::Pending;
use crate::agent::Translated;
use crate::agent::Translator;
use crate::bridge::Action;
use crate::bridge::AgentEvent;
use crate::bridge::Bridge;
use crate::bridge::Info;
use crate::bridge::RECENT_LIMIT;
use crate::bridge::StatusLine;
use crate::bridge::ThreadRef;
use crate::bridge::Uploaded;
use crate::envelope;
use crate::envelope::Attachment;
use crate::format::Styled;
use crate::gate::Gate;
use crate::gate::Mode;
use crate::gate::Verdict;
use crate::group_turns::Do;
use crate::group_turns::GroupTurns;
use crate::groups;
use crate::strangers;
use crate::strangers::Strangers;
use crate::rpc;
use crate::rpc::Launch;
use crate::rpc::SignalCli;
use crate::state;
use crate::state::Config;
use crate::state::Conversation;
use crate::bridge::Delivery;
use crate::timing;
use crate::timing::Timing;

const PAIRING_MESSENGER_PATH: &str = "/ragon/v1/nodes/pairing/messenger";

struct NodePairPrompt {
    request: String,
    binding_key: String,
    answered: bool,
}

/// Waits between attempts to reach `ragon web`.
const BACKOFF_S: [u64; 5] = [1, 2, 5, 10, 30];
/// The conversation's disappearing-message timer, set once the owner pairs: one week.
const DISAPPEARING_S: u64 = 7 * 24 * 3600;
/// How often the air-gap level is asked for.
const AIRGAP_EVERY: Duration = Duration::from_secs(5);
/// How often the node's role is read (BRIDGES_ON_PRIMARY §2.2).
const ROLE_EVERY: Duration = Duration::from_secs(60);
/// How often it is asked for again while `ragon web` does not answer and the bridge has not started.
const ROLE_AGAIN: Duration = Duration::from_secs(2);
/// What a bridge that is to end still gives the work in hand, as an answer being sent. After it that work
/// is dropped: a `ragon web` that never answers keeps no bridge connected to Signal (tracker #6932).
const END_GRACE: Duration = Duration::from_secs(5);
/// Edits of one status line, the answer's included: Signal's clients keep at most ten versions of
/// a message (§19.8).
const STATUS_EDITS: u32 = 8;

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// How long an answer for someone who is not a named member may take.
const ANSWER_LIMIT: Duration = Duration::from_secs(180);
const HELD_MESSAGES: usize = 64;
const HELD_ENVELOPE_BYTES: usize = 64 * 1024;

#[derive(Debug)]
enum Held {
    Other(Value),
    Tagged { group: String, sender: String, role: groups::Role, text: String, timestamp: u64 },
}

// Keep only the authorized question while waiting for the air-gap level.
// Malformed group envelopes must not fall through to the raw one-to-one queue.
fn hold_message(params: Value, count: usize, config: &Config, dir: &Path, memory: &mut groups::Memory, strangers: bool, now: u64) -> Option<Held> {
    if count >= HELD_MESSAGES { return None; }
    let own = envelope::OwnAccount { uuid: config.own_uuid.as_deref(), number: Some(config.account.as_str()) };
    let linked_group = matches!(config.mode, Mode::Linked { .. }) &&
        ["/envelope/dataMessage", "/envelope/syncMessage/sentMessage"].iter().any(|path| params.pointer(path).is_some_and(envelope::is_group));
    if linked_group {
        let envelope = envelope::parse(&params, own)?;
        let envelope::Body::Group(message) = envelope.body else { return None };
        let own = groups::Own { uuid: config.own_uuid.as_deref(), number: Some(config.account.as_str()) };
        let decision = groups::decide(&groups::Groups::load(dir), memory, true, strangers, own, envelope.source_uuid.as_deref(), envelope.timestamp, now, &message);
        return match decision {
            groups::Decision::Turn { group, sender, role, text, .. } => Some(Held::Tagged { group, sender, role, text, timestamp: envelope.timestamp }),
            _ => None,
        };
    }
    // A fixed writer stops traversing oversized envelopes at the queue's byte limit.
    let mut budget = vec![0u8; HELD_ENVELOPE_BYTES];
    serde_json::to_writer(&mut budget[..], &params).ok()?;
    Some(Held::Other(params))
}

struct Agent {
    connection: Connection,
    incoming: UnboundedReceiver<Incoming>,
    /// The `work/start` call, until its answer arrives; then the protocol handshake is sent.
    starting: Option<u64>,
}

/// The answer's message on the phone (§19.8): its timestamp, which an edit names.
struct OpenStatus {
    timestamp: u64,
    edits: u32,
    /// The question is done: the next message replaces it.
    closing: bool,
    /// An edit failed: no more are tried, and the answer comes whole, as a message of its own.
    broken: bool,
}

/// The ids of the owner's attachments waiting for their upload (§19.1). Shared with the reader's
/// discard, so a dropped notification that names a held file never deletes it.
#[derive(Clone, Default)]
struct HeldSet(std::sync::Arc<std::sync::Mutex<HashSet<String>>>);

impl HeldSet {
    fn set(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
    fn hold(&self, ids: impl IntoIterator<Item = String>) {
        self.set().extend(ids);
    }
    fn release(&self, id: &str) {
        self.set().remove(id);
    }
    fn holds(&self, id: &str) -> bool {
        self.set().contains(id)
    }
}

/// The reader's discard: deletes the attachments of a notification it drops, except the held ones.
fn discarder(dir: PathBuf, held: HeldSet) -> crate::rpc::Discard {
    std::sync::Arc::new(move |ids: &[String]| {
        let unheld: Vec<String> = ids.iter().filter(|id| !held.holds(id)).cloned().collect();
        crate::rpc::remove_attachments(&dir, &unheld);
    })
}

/// The held set and the reader's discard, built together from the state directory, so the set the
/// daemon holds attachments in is by construction the one the reader's discard checks.
fn reader_discard(state_dir: &Path) -> (HeldSet, crate::rpc::Discard) {
    let held = HeldSet::default();
    let discard = discarder(state_dir.join("signal-cli").join("attachments"), held.clone());
    (held, discard)
}

/// How a question of someone who may only get answers ended.
struct Answered {
    group: String,
    question: strangers::Question,
    /// The thread and its answer.
    result: Result<(String, String), agent::NoAnswer>,
}

struct ReplyDelivery {
    /// The contiguous text prefix signal-cli has taken, including earlier attempts.
    gone: usize,
    /// Whether all text and any attachment have been sent.
    whole: bool,
    /// Whether signal-cli took any part on this attempt.
    taken: bool,
}

/// Log one failure per outage and one recovery. Error text from the server is private.
fn report_fetch(result: Result<Value, String>, failed: &mut bool, kind: &str) -> Option<Value> {
    match result {
        Ok(value) => {
            if std::mem::take(failed) {
                eprintln!("ragon-signal: fetching {kind} reports recovered");
            }
            Some(value)
        }
        Err(error) => {
            if !std::mem::replace(failed, true) {
                let reason = if error.starts_with("ragon web is not answering on port ") {
                    "ragon web is not reachable"
                } else if error.starts_with("ragon web did not answer within ") {
                    "ragon web timed out"
                } else {
                    ragon_log::log_reason(&error)
                };
                eprintln!("ragon-signal: could not fetch {kind} reports: {reason}");
            }
            None
        }
    }
}

struct Daemon {
    state_dir: PathBuf,
    runtime_dir: Option<PathBuf>,
    /// The last try to write the status failed, which the log has.
    status_unwritten: std::sync::atomic::AtomicBool,
    config: Config,
    /// The credential sent to `ragon web`: the binding's `Bearer …`, or the device cookie.
    cookie: String,
    /// The device cookie kept while a binding is new: used only when `ragon web` refuses the key.
    /// A refused key never unlinks the device or deletes Signal state (AUTH §14.1's unlink on a
    /// revoked binding is not built: a refusal must never lose the owner's Signal link).
    fallback_cookie: Option<String>,
    /// A bound bridge's conversation on its way to the account's home (the newest one wins).
    conversation_out: tokio::sync::watch::Sender<Option<Value>>,
    /// When the bridge last delivered an answer to the owner over the binding (status.json, for
    /// `ragon signal migrate`, which revokes the old device only after that).
    binding_answered_ms: Option<u64>,
    binding_generation: Option<String>,
    signal: SignalCli,
    gate: Gate,
    bridge: Bridge,
    translator: Translator,
    agent: Option<Agent>,
    attempts: usize,
    next_attempt_ms: u64,
    last_owner_message_ms: Option<u64>,
    last_error: Option<String>,
    /// The owner was told once that notifications were dropped.
    drops_told: bool,
    /// Whether `ragon web` has told the bridge the air-gap level yet. Until it has, messages are
    /// held, not acted on: at a user-level `on` the bridge must send nothing, not even a receipt,
    /// and it cannot know the level any other way (§11).
    airgap_known: bool,
    held: Vec<Held>,
    /// The owner's attachments waiting for their turn's upload; every other downloaded one is
    /// deleted on arrival (§19.1).
    held_attachments: HeldSet,
    /// The last Night Shift report sent (§19.7), and whether reports come here at all.
    night_seen: Option<String>,
    night_reports: bool,
    /// The last scheduled automation report stamp sent (AUTOMATIONS §4.7), and whether they come here.
    automation_seen: Option<i64>,
    automation_reports: bool,
    /// A failed fetch remains one outage until this endpoint answers successfully.
    night_fetch_failed: bool,
    automation_fetch_failed: bool,
    /// A report signal-cli took only the start of: its text and how many messages of it went, so
    /// the next look sends the rest.
    report_part_way: Option<(String, usize)>,
    /// Questions taken before a restart that the owner has not been told about yet, and what
    /// `conversation.json` last said about unanswered ones.
    lost_questions: bool,
    kept_unanswered: bool,
    /// What `conversation.json` last said about a card that may still get an answer.
    kept_open_card: bool,
    /// The last sync notice passed on (RAGON_SYNC §18.3), and whether they come here at all;
    /// the first look after a start only notes the newest.
    sync_seen: Option<(Option<String>, u64)>,
    sync_notices: bool,
    node_pair_prompts: HashMap<u64, NodePairPrompt>,
    status: Option<OpenStatus>,
    /// The allowed Signal groups' threads and turns (GR7); never the owner's conversation.
    group_turns: GroupTurns,
    /// What the bridge sent into groups, and the group messages already handled.
    group_memory: groups::Memory,
    /// Whether others than the owner and the named members get answers in an allowed group; off
    /// until `ragon web` says that it is on.
    strangers_on: bool,
    /// Their questions, and the links that answer them, each apart from the bridge's own.
    strangers: Strangers,
    answering: tokio::task::JoinSet<Answered>,
    /// The question in hand's timing, for the journal (§19.8).
    timing: Option<Timing>,
    /// The way to the telemetry writer, while `[features] telemetry` is on.
    telemetry: Channel,
    /// When the message a turn is about to start for was accepted, by its group (`None`: the owner's).
    accepted: HashMap<Option<String>, Instant>,
}

/// Why the daemon stopped.
#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    /// Something went wrong that a restart may fix.
    Failed(String),
    /// Signal no longer accepts this device: unlinked from the phone, or the account registered
    /// again. A restart cannot fix it (exit 78, `RestartPreventExitStatus`).
    Unlinked,
}

impl From<String> for Stop {
    fn from(error: String) -> Stop {
        Stop::Failed(error)
    }
}

pub const UNLINKED_TEXT: &str = "Signal refused this device's credentials: it was probably unlinked from the phone (or the account was registered again). \
Its keys are still in the bridge's state: `ragon signal remove` deletes them; `ragon signal setup` links again.";

/// The conversation the bridge continues. A bound bridge's lives in its account's home, reached
/// through `ragon web` (specs/DREAMFERENCE_AUTH.md §14.1: nothing of the person's stays in the
/// bridge's folder); the folder's own copy, from before the binding, is handed over once, read
/// back, and only then removed. An unbound bridge (or one whose key `ragon web` refuses, or a
/// `ragon web` from before this route) keeps using its folder's copy.
async fn open_conversation(state_dir: &Path, port: u16, credential: &str) -> Result<Conversation, Stop> {
    if !credential.starts_with(agent::BEARER) {
        return Ok(Conversation::load(state_dir));
    }
    let stored = match agent::stored_conversation(port, credential).await {
        Ok(stored) => stored,
        Err((401 | 403 | 404, _)) => return Ok(Conversation::load(state_dir)),
        Err((_, why)) => return Err(Stop::Failed(format!("{why}; the bridge's conversation is kept there, so it starts once ragon web answers"))),
    };
    if !Conversation::on_disk(state_dir) {
        return Ok(stored.map(|value| Conversation::from_json(&value)).unwrap_or_default());
    }
    let local = Conversation::load(state_dir);
    let held = stored.as_ref().map(Conversation::from_json);
    // Both: a stop between the hand-over and the removal, or a spell on the device cookie; the
    // one that moved last wins, and keeps the other's threads in its recent list.
    let (mut keep, other) = match held {
        Some(held) if held.last_activity_ms >= local.last_activity_ms => (held, Some(local)),
        other => (local, other),
    };
    if let Some(other) = other {
        keep_recent(&mut keep, &other);
    }
    let value = keep.to_json();
    agent::store_conversation(port, credential, &value).await.map_err(Stop::Failed)?;
    match agent::stored_conversation(port, credential).await {
        Ok(Some(back)) if back == value => {
            Conversation::remove_from_disk(state_dir).map_err(|err| Stop::Failed(format!("could not remove the folder's conversation.json: {err}")))?;
            eprintln!("ragon-signal: the conversation moved from the bridge's folder into the account's home");
            Ok(keep)
        }
        _ => Err(Stop::Failed("ragon web did not keep the conversation as sent; the folder's copy stays".to_string())),
    }
}

/// Merges the other side's recent threads into `keep`'s, in turns from the top, so that neither
/// side's newest ones give way to the other's oldest. The thread in use stays listed.
fn keep_recent(keep: &mut Conversation, other: &Conversation) {
    let mut recent = Vec::new();
    for n in 0..keep.recent.len().max(other.recent.len()) {
        for thread in [keep.recent.get(n), other.recent.get(n)].into_iter().flatten() {
            if recent.iter().all(|t: &ThreadRef| t.id != thread.id) {
                recent.push(thread.clone());
            }
        }
    }
    let in_use = keep.recent.iter().find(|t| keep.current.as_ref() == Some(&t.id));
    if let Some(in_use) = in_use {
        if recent.iter().position(|t| t.id == in_use.id).is_some_and(|at| at >= RECENT_LIMIT) {
            recent.insert(RECENT_LIMIT - 1, in_use.clone());
        }
    }
    recent.truncate(RECENT_LIMIT);
    keep.recent = recent;
}

/// Sends a bound bridge's conversation to its account's home whenever it changes: the newest one
/// only, again every 2 s while `ragon web` does not take it.
fn conversation_writer(port: u16, credential: &str) -> tokio::sync::watch::Sender<Option<Value>> {
    let (out, mut pending) = tokio::sync::watch::channel(None::<Value>);
    if credential.starts_with(agent::BEARER) {
        let credential = credential.to_string();
        tokio::spawn(async move {
            while pending.changed().await.is_ok() {
                let mut told = false;
                loop {
                    let Some(value) = pending.borrow_and_update().clone() else { break };
                    match agent::store_conversation(port, &credential, &value).await {
                        Ok(()) => break,
                        Err(err) => {
                            if !told {
                                eprintln!("ragon-signal: {err}; trying again");
                                told = true;
                            }
                            tokio::time::sleep(Duration::from_secs(2)).await;
                        }
                    }
                }
            }
        });
    }
    out
}

/// What [`start_daemon`] builds the daemon and its reader from.
struct DaemonStart<'a> {
    state_dir: &'a Path,
    runtime_dir: Option<&'a Path>,
    config: Config,
    cookie: String,
    fallback_cookie: Option<String>,
    binding_generation: Option<String>,
    conversation_out: tokio::sync::watch::Sender<Option<Value>>,
    launch: &'a Launch,
    group_filter: Option<crate::rpc::GroupFilter>,
    conversation: &'a Conversation,
}

/// The reader spawn and the daemon's held attachments, built in one place: serve() cannot give the
/// reader's discard one held set and the daemon another, so a file the owner is waiting to upload is
/// never deleted by a dropped notification (§19.1). The test runs this very function.
fn start_daemon(start: DaemonStart<'_>) -> Result<(Daemon, crate::rpc::Notifications), Stop> {
    // Whatever the reader drops leaves no file behind: the bridge acts on none of it (§19.1).
    // The owner's held Note to Self files are not the reader's to delete: they stay until uploaded.
    let (held_attachments, discard) = reader_discard(start.state_dir);
    let (signal, messages) = SignalCli::spawn_filtered(start.launch, start.group_filter, crate::rpc::QUEUE_ITEMS, crate::rpc::QUEUE_BYTES, Some(discard)).map_err(|err| Stop::Failed(format!("could not start signal-cli ({}): {err}", start.config.signal_cli.display())))?;
    let mut gate = Gate::new(start.config.owner.clone());
    gate.binding = start.config.binding.clone();
    gate.restore_seen(&start.conversation.seen);
    gate.ignored = start.conversation.ignored;
    gate.identity_refusals = start.conversation.identity_refusals;
    let info = Info { node: start.config.node.clone(), bridge_version: env!("CARGO_PKG_VERSION").to_string(), signal_cli_version: start.config.signal_cli_version.clone() };
    let mut bridge = Bridge::new(start.conversation.current.clone(), start.conversation.recent.clone(), info);
    bridge.last_activity_ms = start.conversation.last_activity_ms;
    if start.conversation.open_card {
        bridge.earlier_card_open();
    }
    // Note to Self shows no typing: a status line shows the work instead (§19.8).
    bridge.status_line = matches!(start.config.mode, Mode::Linked { .. });
    bridge.delivery = start.config.delivery;
    let binding_answered_ms = start.binding_generation.as_deref()
        .and_then(|generation| state::load_binding_answer(start.state_dir, generation));
    let daemon = Daemon {
        state_dir: start.state_dir.to_path_buf(),
        runtime_dir: start.runtime_dir.map(Path::to_path_buf),
        status_unwritten: Default::default(),
        config: start.config,
        cookie: start.cookie,
        fallback_cookie: start.fallback_cookie,
        conversation_out: start.conversation_out,
        binding_answered_ms,
        binding_generation: start.binding_generation,
        signal,
        gate,
        bridge,
        translator: Translator::default(),
        agent: None,
        attempts: 0,
        next_attempt_ms: 0,
        last_owner_message_ms: None,
        last_error: None,
        drops_told: false,
        airgap_known: false,
        group_turns: GroupTurns::default(),
        group_memory: groups::Memory::default(),
        strangers_on: false,
        strangers: Strangers::default(),
        answering: tokio::task::JoinSet::new(),
        held: Vec::new(),
        held_attachments,
        night_seen: start.conversation.night_seen.clone(),
        night_reports: true,
        automation_seen: start.conversation.automation_seen,
        automation_reports: true,
        night_fetch_failed: false,
        automation_fetch_failed: false,
        report_part_way: None,
        lost_questions: start.conversation.unanswered,
        kept_unanswered: start.conversation.unanswered,
        kept_open_card: start.conversation.open_card,
        sync_seen: None,
        sync_notices: true,
        node_pair_prompts: HashMap::new(),
        status: None,
        timing: None,
        telemetry: Channel::new("signal", telemetry::default_config()),
        accepted: HashMap::new(),
    };
    Ok((daemon, messages))
}

/// Runs until signal-cli exits or the process is stopped. An error makes systemd restart it,
/// except [`Stop::Unlinked`].
pub async fn serve(state_dir: &Path, runtime_dir: Option<&Path>) -> Result<(), Stop> {
    serve_inner(state_dir, runtime_dir, None, RoleCheck::of(&[])).await
}

/// How the daemon learns whether phone bridges run on this node.
pub(crate) struct RoleCheck<'a> {
    /// The homes that may hold the role, when this account can read them. `ragon web` is asked besides.
    homes: &'a [PathBuf],
    every: Duration,
}

impl RoleCheck<'_> {
    pub(crate) fn of(homes: &[PathBuf]) -> RoleCheck<'_> {
        RoleCheck { homes, every: ROLE_EVERY }
    }

    /// On a secondary the sentence that names the primary, else `None`; an error while it is not known.
    async fn refusal(&self, config: &Config, credentials: &[String]) -> Result<Option<String>, String> {
        let name = config.instance.as_deref().filter(|name| *name != crate::unit::DEFAULT_INSTANCE);
        let command = format!("ragon signal setup{}", name.map(|name| format!(" --name {name}")).unwrap_or_default());
        let told = told_role(config.port, credentials).await;
        // Only `ragon web` looks for the primary's advertised name, also for a role read from a home.
        let name = |primary: &str| match &told {
            Ok(agent::NodeRole::Secondary { id, name }) if ragon_node_locator::short_node_id(id) == ragon_node_locator::short_node_id(primary) => name.clone(),
            _ => None,
        };
        if let Some(refusal) = self.homes.iter().find_map(|home| ragon_node_locator::bridge_refusal(Some(home), None, &command, &name)) {
            return Ok(Some(refusal));
        }
        Ok(match told? {
            agent::NodeRole::Here => None,
            agent::NodeRole::Secondary { id, name } => {
                let name = name.as_deref().and_then(ragon_node_locator::clean_display_node_name).unwrap_or_else(|| ragon_node_locator::short_node_id(&id));
                Some(format!("Phone bridges run only on the primary node, {name}; run `{command}` there."))
            }
        })
    }

    /// Returns once the node of a running bridge is a secondary. No answer says nothing of the role.
    async fn paired(&self, state_dir: &Path, config: &Config) {
        loop {
            tokio::time::sleep(self.every).await;
            if let Ok(Some(_)) = self.refusal(config, &role_credentials(state_dir)).await {
                return;
            }
        }
    }

    /// Returns once phone bridges run on this node, with the port of the `ragon web` that was asked.
    /// Until then it stays up, without a connection to Signal, and says why in the status: an exit
    /// would only have the unit start it again.
    async fn wait(&self, state_dir: &Path, runtime_dir: Option<&Path>, readiness: Option<&tokio::sync::watch::Sender<crate::sidecar::Phase>>) -> Result<u16, Stop> {
        let mut told = String::new();
        loop {
            let config = Config::load(state_dir)?;
            let credentials = role_credentials(state_dir);
            let (line, again) = match self.refusal(&config, &credentials).await {
                Ok(None) => return Ok(config.port),
                Ok(Some(refusal)) => (refusal, self.every),
                Err(_) if credentials.is_empty() => return Err(NOT_PAIRED.to_string().into()),
                Err(why) => (format!("{why}; the bridge starts once it does"), ROLE_AGAIN),
            };
            if line != told {
                eprintln!("ragon-signal: {line}");
            }
            if let Some(runtime) = runtime_dir {
                let status = json!({
                    "running": false,
                    "instance": config.instance.as_deref().unwrap_or(crate::unit::DEFAULT_INSTANCE),
                    "user": config.user,
                    "mode": match config.mode { Mode::Dedicated => "dedicated", Mode::Linked { .. } => "linked" },
                    "ownerPaired": config.owner.is_some(),
                    "lastError": line,
                    "bridgeVersion": env!("CARGO_PKG_VERSION"),
                    "signalCliVersion": config.signal_cli_version,
                    "updatedMs": now_ms(),
                });
                let _ = state::write_status(runtime, &status);
            }
            if let Some(readiness) = readiness {
                readiness.send_replace(crate::sidecar::Phase::Waiting(line.clone()));
            }
            told = line;
            tokio::time::sleep(again).await;
        }
    }
}

/// What `ragon web` may be asked the role with: the binding key, and the device cookie that
/// [`Daemon::connect`] falls back to when that key is refused.
fn role_credentials(state_dir: &Path) -> Vec<String> {
    state::load_binding(state_dir).map(|binding| binding.credential()).into_iter().chain(state::load_cookie(state_dir)).collect()
}

/// The role as `ragon web` tells it, asked without a credential too: a secondary needs none. A 401 to
/// all of them is, as a 404, the answer of a single node or a primary whose `ragon web` is from before
/// the role route: it takes a binding key for the phone's socket and the uploads only, and a paired
/// node's answers a bridge before it looks at the credential.
async fn told_role(port: u16, credentials: &[String]) -> Result<agent::NodeRole, String> {
    let refused = |told: &Result<agent::NodeRole, String>| told.as_ref().is_err_and(|why| why.ends_with("(HTTP 401)"));
    let mut told = agent::node_role(port, credentials.first().map_or("", String::as_str)).await;
    if refused(&told)
        && let Some(cookie) = credentials.get(1)
    {
        told = agent::node_role(port, cookie).await;
    }
    if refused(&told) { Ok(agent::NodeRole::Here) } else { told }
}

/// Why [`run_bridge`] ended without an error.
#[derive(Clone, Copy)]
enum Ended {
    Stopped,
    /// The role is to be asked again: the node was paired with a primary while the bridge ran, or
    /// another `ragon web` was set than the one that told the role.
    AskRole,
}

const NOT_PAIRED: &str = "the bridge is not paired with `ragon web` (run `ragon signal setup`)";

pub(crate) async fn serve_inner(
    state_dir: &Path,
    runtime_dir: Option<&Path>,
    readiness: Option<&tokio::sync::watch::Sender<crate::sidecar::Phase>>,
    role: RoleCheck<'_>,
) -> Result<(), Stop> {
    let mut asked = role.wait(state_dir, runtime_dir, readiness).await?;
    while let Ended::AskRole = run_bridge(state_dir, runtime_dir, readiness, &role, asked).await? {
        let stopping = stop_request()?;
        tokio::select! {
            waited = role.wait(state_dir, runtime_dir, readiness) => asked = waited?,
            () = stopping => return Ok(()),
        }
    }
    Ok(())
}

/// Ends when the service is told to stop.
fn stop_request() -> Result<impl Future<Output = ()>, Stop> {
    #[cfg(unix)]
    let mut stop = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).map_err(|err| Stop::Failed(err.to_string()))?;
    #[cfg(windows)]
    let mut stop = match tokio::signal::windows::ctrl_break() {
        Ok(signal) => Some(signal),
        // A service may have no console. Its supervisor then stops the process tree.
        Err(err) if err.raw_os_error() == Some(6) => None,
        Err(err) => return Err(Stop::Failed(err.to_string())),
    };
    Ok(async move {
        #[cfg(unix)]
        stop.recv().await;
        #[cfg(windows)]
        match stop.as_mut() {
            Some(signal) => {
                signal.recv().await;
            }
            None => std::future::pending().await,
        };
    })
}

async fn run_bridge(
    state_dir: &Path,
    runtime_dir: Option<&Path>,
    readiness: Option<&tokio::sync::watch::Sender<crate::sidecar::Phase>>,
    role: &RoleCheck<'_>,
    asked: u16,
) -> Result<Ended, Stop> {
    let (config, port_revision) = Config::load_with_port_revision(state_dir)?;
    if config.port != asked {
        return Ok(Ended::AskRole);
    }
    // The account binding wins (AUTH §14.1); the device cookie stays as the fallback until the
    // migration has seen the binding answer and revoked the old device.
    let (cookie, fallback_cookie, binding_generation) = match state::load_binding_with_revision(state_dir) {
        Some((binding, revision)) => {
            let generation = state::binding_generation(&config, port_revision.as_deref(), &binding, revision.as_deref());
            (binding.credential(), state::load_cookie(state_dir), Some(generation))
        }
        None => (state::load_cookie(state_dir).ok_or_else(|| NOT_PAIRED.to_string())?, None, None),
    };
    let conversation = open_conversation(state_dir, config.port, &cookie).await?;
    let conversation_out = conversation_writer(config.port, &cookie);
    let launch = Launch::for_config(&config, state_dir);
    let role_config = config.clone();
    // Linked: a message of a group the owner has not allowed is discarded in the reader, so a busy
    // account's chatter cannot fill the queue ahead of the owner's own messages. A dedicated
    // bridge keeps counting group messages as ignored (the 0.9.10 path), so it filters none.
    let group_filter: Option<crate::rpc::GroupFilter> = matches!(config.mode, Mode::Linked { .. }).then(|| {
        let dir = state_dir.to_path_buf();
        std::sync::Arc::new(move |id: &str| groups::Groups::load(&dir).is_allowed(id)) as crate::rpc::GroupFilter
    });
    let (mut daemon, mut messages) = start_daemon(DaemonStart { state_dir, runtime_dir, config, cookie, fallback_cookie, binding_generation, conversation_out, launch: &launch, group_filter, conversation: &conversation })?;
    daemon.strangers = Strangers::from_admin_log(state_dir, now_ms()).unwrap_or_else(|err| {
        eprintln!("ragon signal: could not restore group refusal counts: {err}");
        Strangers::default()
    });
    // Beside the work, whose every step may wait for an answer: the first questions to `ragon web` too.
    let (paired, stopping) = (role.paired(state_dir, &role_config), stop_request()?);
    let (tell, told) = tokio::sync::oneshot::channel();
    let ending = async {
        tokio::pin!(stopping);
        let ended = tokio::select! {
            () = paired => Ended::AskRole,
            () = &mut stopping => Ended::Stopped,
        };
        let _ = tell.send(ended);
        tokio::select! {
            () = tokio::time::sleep(END_GRACE) => ended,
            () = &mut stopping, if matches!(ended, Ended::AskRole) => Ended::Stopped,
        }
    };
    let ended = tokio::select! {
        ended = work(&mut daemon, &mut messages, state_dir, readiness, told) => ended?,
        ended = ending => ended,
    };
    daemon.end().await;
    Ok(ended)
}

/// The bridge's work, until signal-cli ends or `ending` tells why the bridge is to end.
async fn work(
    daemon: &mut Daemon,
    messages: &mut crate::rpc::Notifications,
    state_dir: &Path,
    readiness: Option<&tokio::sync::watch::Sender<crate::sidecar::Phase>>,
    mut ending: tokio::sync::oneshot::Receiver<Ended>,
) -> Result<Ended, Stop> {
    let mut group_admin_retention = groups::AdminRetention::default();
    group_admin_retention.tick(state_dir, now_ms() / 1000);
    daemon.sweep_attachments(SystemTime::now());
    daemon.poll_airgap().await;
    daemon.poll_settings().await;
    eprintln!("ragon-signal {}: started ({} mode)", env!("CARGO_PKG_VERSION"), match daemon.config.mode { Mode::Dedicated => "dedicated", Mode::Linked { .. } => "linked" });
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut ticked_s = (now_ms() / 1000).saturating_sub(1);
    let mut airgap = tokio::time::interval(AIRGAP_EVERY);
    let mut node_pairs = tokio::time::interval(Duration::from_secs(30));
    node_pairs.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    if let Some(readiness) = readiness {
        readiness.send_replace(crate::sidecar::Phase::Running);
    }
    loop {
        tokio::select! {
            message = messages.recv() => {
                let Some(params) = message else {
                    if daemon.unlinked() {
                        return Err(Stop::Unlinked);
                    }
                    daemon.write_status(false);
                    return Err(Stop::Failed("signal-cli exited".to_string()));
                };
                if daemon.airgap_known {
                    daemon.on_signal(params).await;
                } else {
                    let downloaded = envelope::attachment_ids(&params);
                    let pending = hold_message(params, daemon.held.len(), &daemon.config, &daemon.state_dir, &mut daemon.group_memory, daemon.strangers_on, now_ms());
                    if !matches!(pending, Some(Held::Other(_))) { daemon.forget(&downloaded); }
                    if let Some(message) = pending { daemon.held.push(message); }
                }
            }
            incoming = async {
                match daemon.agent.as_mut() {
                    Some(agent) => agent.incoming.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                daemon.on_incoming(incoming.unwrap_or(Incoming::Closed)).await;
            }
            Some(answered) = daemon.answering.join_next() => daemon.on_answered(answered).await,
            _ = tick.tick() => {
                if daemon.unlinked() {
                    daemon.signal.kill().await;
                    return Err(Stop::Unlinked);
                }
                let now = now_ms();
                // Whether a second that is `at` into each `every` has come since the last tick: a tick may
                // come late, after the seconds it was for.
                let before = std::mem::replace(&mut ticked_s, now / 1000);
                let due = |every: u64, at: u64| (now / 1000 + every - at) / every != (before + every - at) / every;
                group_admin_retention.tick(state_dir, now / 1000);
                if daemon.agent.is_none() && now >= daemon.next_attempt_ms {
                    daemon.connect().await;
                }
                let actions = daemon.bridge.on_tick(now);
                daemon.carry_out(actions).await;
                daemon.tell_drops().await;
                if due(5, 0) {
                    daemon.write_status(true);
                }
                if due(60, 0) {
                    daemon.sweep_attachments(SystemTime::now());
                    daemon.poll_settings().await;
                }
                if due(300, 150) {
                    daemon.push_reports().await;
                    daemon.push_automation_reports().await;
                }
                if due(30, 20) {
                    daemon.push_sync_notices().await;
                }
            }
            _ = airgap.tick() => daemon.poll_airgap().await,
            _ = node_pairs.tick() => daemon.push_node_pairs().await,
            Ok(ended) = &mut ending => return Ok(ended),
        }
    }
}

impl Daemon {
    /// Ends the connection to Signal; what is kept of the conversation is written first.
    async fn end(&mut self) {
        self.save_conversation();
        self.flush_conversation().await;
        self.write_status(false);
        self.signal.kill().await;
    }

    fn linked(&self) -> bool {
        matches!(self.config.mode, Mode::Linked { .. })
    }

    /// Whether signal-cli has logged that Signal refuses this device; if so, says so in the status.
    fn unlinked(&mut self) -> bool {
        if !self.signal.deauthorized.load(std::sync::atomic::Ordering::Relaxed) {
            return false;
        }
        eprintln!("ragon-signal: {UNLINKED_TEXT}");
        self.last_error = Some(UNLINKED_TEXT.to_string());
        self.save_conversation();
        self.write_status(false);
        true
    }

    /// Asks `ragon web` for the chat settings of the user's configuration (§19.2); an older `ragon
    /// web` without them leaves the defaults.
    async fn poll_settings(&mut self) {
        if let Ok(settings) = agent::chat_settings(self.config.port, &self.cookie).await {
            self.bridge.desk_work = settings.desk_work;
            self.bridge.new_thread_after_ms = settings.new_thread_after_ms;
            self.bridge.limits = crate::limits::Limits::from_settings(&settings);
            self.night_reports = settings.night_reports;
            self.automation_reports = settings.automation_reports;
            self.sync_notices = settings.sync_notices;
            self.strangers_on = settings.strangers;
        }
    }

    /// Tell the owner, once, that signal-cli's queue overflowed and notifications were lost (never
    /// at `/airgapped on`, where the bridge sends nothing; status.json carries the count always).
    async fn tell_drops(&mut self) {
        let dropped = self.signal.dropped.load(std::sync::atomic::Ordering::Relaxed);
        if dropped == 0 || self.drops_told || self.bridge.airgapped() || self.config.owner.is_none() {
            return;
        }
        self.drops_told = true;
        self.note_error(format!("{dropped} incoming notification(s) were dropped: the queue was full"));
        let reply = crate::format::reply("Some incoming messages were dropped because too many arrived at once. If one of yours got no answer, send it again.");
        self.send_reply(&reply, 0).await;
    }

    /// Night Shift's morning reports since the last one sent, into the conversation (§19.7); the
    /// first look after a fresh start only notes the newest, so nothing old is repeated. Not at
    /// `/airgapped on`, and not when `[chat] night_report_to` leaves Signal out.
    async fn push_reports(&mut self) {
        if !self.night_reports || self.bridge.airgapped() || self.config.owner.is_none() {
            return;
        }
        let after = self.night_seen.clone().unwrap_or_default();
        let fetched = agent::short(agent::web_json(self.config.port, &self.cookie, &format!("/api/night/reports?after={after}"), None)).await;
        let Some(value) = report_fetch(fetched, &mut self.night_fetch_failed, "Night Shift") else { return };
        if self.night_seen.is_none() {
            self.night_seen = value.get("latest").and_then(Value::as_str).map(str::to_string).or_else(|| Some(String::new()));
            self.save_conversation();
            return;
        }
        for report in value.get("reports").and_then(Value::as_array).cloned().unwrap_or_default() {
            let (Some(name), Some(text)) = (report.get("name").and_then(Value::as_str), report.get("text").and_then(Value::as_str)) else { continue };
            if !self.send_report(&format!("**Night Shift's report** ({})\n\n{text}", name.trim_end_matches(".md"))).await {
                return;
            }
            self.night_seen = Some(name.to_string());
            self.save_conversation();
        }
    }

    /// Scheduled automation reports since the last stamp sent, into the conversation (AUTOMATIONS
    /// §4.7); the first look after a fresh start only notes `latest`, so nothing old is repeated.
    /// Not at `/airgapped on`, and not when `[chat] automation_report_to` leaves Signal out.
    async fn push_automation_reports(&mut self) {
        if !self.automation_reports || self.bridge.airgapped() || self.config.owner.is_none() {
            return;
        }
        let after = self.automation_seen.unwrap_or(0);
        let fetched = agent::short(agent::web_json(self.config.port, &self.cookie, &format!("/api/automations/reports?after={after}"), None)).await;
        let Some(value) = report_fetch(fetched, &mut self.automation_fetch_failed, "scheduled automation") else { return };
        if value.get("airgapped") == Some(&Value::Bool(true)) {
            return;
        }
        let latest = value.get("latest").and_then(Value::as_i64).unwrap_or(after);
        if self.automation_seen.is_none() {
            // `latest` ends one page; what is older than now is not sent, however many pages it is.
            let latest = value.get("bootstrap_latest").and_then(Value::as_i64).unwrap_or(latest);
            self.automation_seen = Some(latest);
            self.save_conversation();
            return;
        }
        let mut next_seen = after;
        for report in value.get("reports").and_then(Value::as_array).cloned().unwrap_or_default() {
            let Some(text) = crate::bridge::auto_report_text(&report) else { continue };
            // The cursor stays before a report that did not go, so the next look asks for it again.
            if !self.send_report(&text).await {
                return;
            }
            if let Some(stamp) = report.get("cursor").or_else(|| report.get("stamp_ms")).or_else(|| report.get("ended_at_ms")).and_then(Value::as_i64) {
                next_seen = next_seen.max(stamp);
                self.automation_seen = Some(next_seen);
                self.save_conversation();
            }
        }
        if latest > next_seen {
            self.automation_seen = Some(latest);
            self.save_conversation();
        }
    }

    /// Sync's notices since the last one sent (a turn on another device finished, an approval
    /// waits there), into the conversation. Nothing while the hub is off (its route answers 404),
    /// not at `/airgapped on`, and not when `[chat] sync_notices_to` leaves Signal out.
    async fn push_sync_notices(&mut self) {
        if !self.sync_notices || self.bridge.airgapped() || self.config.owner.is_none() {
            return;
        }
        let after = self.sync_seen.as_ref().map_or(0, |(_, seq)| *seq);
        let mut path = format!("/api/sync/notices?after={after}");
        if let Some(generation) = self.sync_seen.as_ref().and_then(|(generation, _)| generation.as_deref()) {
            path.push_str("&generation=");
            path.push_str(generation);
        }
        let Ok(value) = agent::short(agent::web_json(self.config.port, &self.cookie, &path, None)).await else { return };
        let latest = value.get("seq").and_then(Value::as_u64).or_else(|| value.get("latest").and_then(Value::as_u64));
        let Some(latest) = latest else { return };
        let generation = value.get("generation").and_then(Value::as_str).filter(|id| {
            !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        });
        if self.sync_seen.is_some() {
            for notice in value.get("notices").and_then(Value::as_array).into_iter().flatten() {
                let Some(text) = notice.get("text").and_then(Value::as_str) else { continue };
                let reply = crate::format::reply(&format!("{text} (open Other devices in Ragon)"));
                self.send_reply(&reply, 0).await;
            }
        }
        self.sync_seen = Some((generation.map(str::to_owned), latest));
    }

    fn node_pair_binding(&self) -> Option<state::AccountBinding> {
        if !self.airgap_known || self.bridge.airgapped() || self.config.owner.is_none() {
            return None;
        }
        state::load_binding(&self.state_dir).filter(|binding| binding.identity == self.config.account)
    }

    async fn push_node_pairs(&mut self) {
        let Some(binding) = self.node_pair_binding() else { return };
        let body = json!({ "kind": "signal", "identity": binding.identity });
        let Ok(value) = agent::short(agent::web_json(self.config.port, &binding.credential(), PAIRING_MESSENGER_PATH, Some(&body))).await else { return };
        let Some(requests) = value["requests"].as_array() else { return };
        self.node_pair_prompts.retain(|_, prompt| {
            prompt.binding_key == binding.key && requests.iter().any(|entry| entry["id"] == prompt.request)
        });
        if !self.linked() {
            let Some(owner) = &self.config.owner else { return };
            if self.fingerprint(&owner.aci).await.as_deref() != Some(owner.fingerprint.as_str()) {
                return;
            }
            // Dedicated installations may have only the bridge's phone number in their config.
            // Resolve the bridge's own ACI so UUID-only reactions still name the prompt's author.
            if self.config.own_uuid.is_none() && !requests.is_empty() {
                let number = self.config.account.as_str();
                if let Ok(status) = self.signal.call("getUserStatus", json!({ "recipients": [number] })).await {
                    self.config.own_uuid = status.as_array().and_then(|entries| {
                        entries.iter().find(|entry| entry["number"] == number && entry["isRegistered"] == true)
                    }).and_then(|entry| entry["uuid"].as_str())
                        .filter(|aci| !aci.is_empty() && *aci != owner.aci)
                        .map(str::to_string);
                }
            }
        }
        for entry in requests {
            let (Some(id), Some(node), Some(code)) = (entry["id"].as_str(), entry["node_id"].as_str(), entry["code"].as_str()) else { continue };
            if self.node_pair_prompts.values().any(|prompt| prompt.request == id) {
                continue;
            }
            let message = Styled::plain(&format!("Node {node} requests pairing. Compare {code} with the code on the secondary, then react ✅ to approve."));
            let Some(params) = self.send_params(&message, &[]) else { continue };
            if let Ok(result) = self.signal.call("send", params).await
                && let Some(timestamp) = rpc::sent_timestamp(&result)
            {
                self.node_pair_prompts.insert(timestamp, NodePairPrompt {
                    request: id.to_string(), binding_key: binding.key.clone(), answered: false,
                });
            }
        }
    }

    async fn approve_node_pair(&mut self, timestamp: u64) {
        let Some(binding) = self.node_pair_binding() else { return };
        let Some(prompt) = self.node_pair_prompts.get_mut(&timestamp) else { return };
        if prompt.answered || prompt.binding_key != binding.key {
            return;
        }
        prompt.answered = true;
        let body = json!({ "kind": "signal", "identity": binding.identity, "id": prompt.request });
        let result = agent::web_json(self.config.port, &binding.credential(), PAIRING_MESSENGER_PATH, Some(&body)).await;
        let outcome = if result.is_ok_and(|value| value["status"] == "approved") {
            "Node pairing approved."
        } else {
            self.node_pair_prompts.remove(&timestamp);
            "Node pairing could not be approved. Check the pending requests on the primary."
        };
        if let Some(params) = self.send_params(&Styled::plain(outcome), &[]) {
            let _ = self.signal.call("send", params).await;
        }
    }

    /// Asks `ragon web` for the air-gap level; the first answer also releases held messages.
    async fn poll_airgap(&mut self) {
        let Ok(on) = agent::airgap_level(self.config.port, &self.cookie).await else { return };
        let actions = self.bridge.on_airgap(on, now_ms());
        self.carry_out(actions).await;
        self.tell_lost_questions().await;
        // A turn's thread put at `on` while it runs (§11): only a plain `on` stops it, as a missed
        // poll does not; the next message to the thread asks again and fails closed.
        if let Some(thread) = self.bridge.running_thread().map(str::to_string)
            && agent::thread_airgap(self.config.port, &self.cookie, &thread).await == Ok(true)
        {
            let actions = self.bridge.on_agent(AgentEvent::ThreadSealed { thread, known: true }, now_ms());
            self.carry_out(actions).await;
        }
        if !self.airgap_known {
            self.airgap_known = true;
            for held in std::mem::take(&mut self.held) {
                match held {
                    Held::Other(params) => self.on_signal(params).await,
                    Held::Tagged { timestamp, .. } if now_ms().saturating_sub(timestamp) > crate::gate::STALE_MS => {}
                    Held::Tagged { group, sender, role: groups::Role::AnswersOnly, text, timestamp } => self.on_stranger(&group, &sender, &text, timestamp).await,
                    // Who is no longer named gets nothing for a tag that was held as a member's.
                    Held::Tagged { group, sender, role: groups::Role::Member, text, timestamp } => {
                        if self.group_authorized(&group, &sender) {
                            let todo = self.group_turns.message(&group, &sender, &text, timestamp);
                            self.carry_out_groups(todo).await;
                        }
                    }
                }
            }
        }
    }

    async fn connect(&mut self) {
        match Connection::open(self.config.port, &self.cookie).await {
            Ok((mut connection, incoming)) => {
                let starting = connection.call(json!({ "type": "work/start" })).await.ok();
                connection.traces = self.telemetry.turns("messenger.accept", "messenger.forward").map(TurnTraces::without_sizes);
                self.translator = Translator::default();
                self.agent = Some(Agent { connection, incoming, starting });
                self.attempts = 0;
            }
            Err(err) => {
                if self.cookie.starts_with(agent::BEARER)
                    && err.contains("401")
                    && let Some(cookie) = self.fallback_cookie.take()
                {
                    // The binding key was refused: answer with the old device cookie, change nothing
                    // on disk, and say so in status.json; the next connection try is at once.
                    self.cookie = cookie;
                    self.binding_answered_ms = None;
                    self.binding_generation = None;
                    self.note_error("ragon web refused the binding key; answering with the device cookie until the binding is fixed".to_string());
                    return;
                }
                if err == agent::NOT_SERVED {
                    let actions = self.bridge.on_agent(AgentEvent::NotServed, now_ms());
                    Box::pin(self.carry_out(actions)).await;
                }
                self.note_error(err);
                let wait = BACKOFF_S[self.attempts.min(BACKOFF_S.len() - 1)];
                self.attempts += 1;
                self.next_attempt_ms = now_ms() + wait * 1000;
            }
        }
    }

    fn note_error(&mut self, error: String) {
        if self.last_error.as_deref() != Some(error.as_str()) {
            eprintln!("ragon-signal: {error}");
        }
        self.last_error = Some(error);
    }

    async fn disconnect(&mut self) {
        self.group_turns.reset();
        if self.agent.take().is_some() {
            self.next_attempt_ms = now_ms() + 1000;
            let actions = self.bridge.on_agent(AgentEvent::Disconnected, now_ms());
            Box::pin(self.carry_out(actions)).await;
        }
    }

    async fn on_incoming(&mut self, incoming: Incoming) {
        match incoming {
            Incoming::Closed => self.disconnect().await,
            Incoming::Answer { call, error } => {
                if let Some(agent) = self.agent.as_mut() {
                    agent.connection.answered(call, error.is_some());
                }
                let starting = self.agent.as_ref().and_then(|a| a.starting);
                if starting == Some(call) {
                    if let Some(error) = error {
                        self.note_error(format!("ragon web could not reach the agent's server: {}", ragon_log::log_reason(&error)));
                        self.disconnect().await;
                        return;
                    }
                    let Some(agent) = self.agent.as_mut() else { return };
                    agent.starting = None;
                    let mut sent = true;
                    for message in agent::handshake().into_iter().skip(1) {
                        sent &= agent.connection.call(message).await.is_ok();
                    }
                    if !sent {
                        self.disconnect().await;
                        return;
                    }
                    let actions = self.bridge.on_agent(AgentEvent::Connected, now_ms());
                    self.carry_out(actions).await;
                } else if let Some(error) = error {
                    // A message the policy refused: say so in the journal; the conversation goes on.
                    self.note_error(format!("ragon web refused a message: {}", ragon_log::log_reason(&error)));
                }
            }
            Incoming::Message(message) => {
                if let Some(traces) = self.agent.as_mut().and_then(|a| a.connection.traces.as_mut()) {
                    traces.message(&message);
                }
                for translated in self.translator.read(&message) {
                    match translated {
                        Translated::GroupThread { group, result } => {
                            if let Err(error) = &result {
                                self.note_error(format!("no thread was opened for a Signal group: {}", ragon_log::log_reason(error)));
                            }
                            let todo = self.group_turns.opened(&group, result);
                            self.carry_out_groups(todo).await;
                        }
                        // A group thread's event is the group's, never the owner conversation's.
                        Translated::Event(event) if self.group_turns.owns_event(&event) => {
                            let todo = self.group_turns.event(&event);
                            self.carry_out_groups(todo).await;
                        }
                        Translated::Event(event) => {
                            self.time_event(&event);
                            let refused = match &event {
                                AgentEvent::ThreadFailed { error } => Some(format!("no thread was opened: {}", ragon_log::log_reason(error))),
                                AgentEvent::TurnCompleted { outcome: crate::bridge::TurnOutcome::Failed(error), .. } => Some(format!("the answer failed: {}", ragon_log::log_reason(error))),
                                _ => None,
                            };
                            let actions = self.bridge.on_agent(event, now_ms());
                            // An older `ragon web` without the phone prompt is asked again, which is no error.
                            if let Some(reason) = refused.filter(|_| !actions.contains(&Action::StartAskThread)) {
                                self.note_error(reason);
                            }
                            self.carry_out(actions).await;
                        }
                        Translated::EndTerminals { thread, items, processes, cursor } => {
                            if let Some(cursor) = cursor {
                                self.list_terminals(thread.clone(), items, Some(cursor)).await;
                            }
                            for process in processes {
                                self.request("thread/backgroundTerminals/terminate", json!({ "threadId": thread, "processId": process }), Pending::Other).await;
                            }
                        }
                        Translated::Respond(response) => {
                            if let Some(agent) = self.agent.as_mut() {
                                let _ = agent.connection.send(response).await;
                            }
                        }
                    }
                }
            }
        }
    }

    fn group_authorized(&self, group: &str, sender: &str) -> bool {
        self.group_member_number(group, sender).is_some()
    }

    /// The position in this group's named roster. The owner has the next number if unlisted.
    fn group_member_number(&self, group: &str, sender: &str) -> Option<usize> {
        if !self.linked() || self.bridge.airgapped() {
            return None;
        }
        let owner = self.config.own_uuid.as_deref()?;
        let groups = groups::Groups::load(&self.state_dir);
        let members = &groups.group(group)?.members;
        members.iter().position(|member| member == sender)
            .or_else(|| (sender == owner).then_some(members.len()))
            .map(|index| index + 1)
    }

    /// One message of a group (GR7, §6.1). The bridge has read it; `groups::decide` says whether it
    /// is a tag of an allowed group by someone who may ask. Everything else leaves no trace.
    async fn on_group(&mut self, envelope: &envelope::Envelope, message: &envelope::GroupMessage) {
        // A bridge with a number of its own is in none of the owner's groups: the message is only
        // counted, as the gate always did (`strangersIgnored`), and nothing else is done with it.
        if !self.linked() {
            self.gate.ignored = self.gate.ignored.saturating_add(1);
            self.save_conversation();
            return;
        }
        // At `/airgapped on` the bridge sends nothing at all (§11), and a group is no exception.
        if self.bridge.airgapped() {
            return;
        }
        let own = groups::Own { uuid: self.config.own_uuid.as_deref(), number: Some(self.config.account.as_str()) };
        let allowed = groups::Groups::load(&self.state_dir);
        let linked = self.linked();
        let decision = groups::decide(&allowed, &mut self.group_memory, linked, self.strangers_on, own, envelope.source_uuid.as_deref(), envelope.timestamp, now_ms(), message);
        if let groups::Decision::Turn { group, sender, role, text, .. } = decision {
            if role == groups::Role::AnswersOnly {
                self.on_stranger(&group, &sender, &text, envelope.timestamp).await;
                return;
            }
            let todo = self.group_turns.message(&group, &sender, &text, envelope.timestamp);
            if todo.iter().any(|action| matches!(action, Do::OpenThread { .. } | Do::StartTurn { .. })) {
                self.accepted.insert(Some(group), Instant::now());
            }
            self.carry_out_groups(todo).await;
        }
    }

    /// Whether someone who is not a named member may get an answer in this group now.
    fn answers_allowed(&self, group: &str) -> bool {
        self.strangers_on && self.linked() && !self.bridge.airgapped() && groups::Groups::load(&self.state_dir).is_allowed(group)
    }

    /// A tag of someone who may only get answers (GR-9). It never reaches `group_turns` or the
    /// bridge's own link: neither the group's thread nor a named member's later turn holds it (GR-10).
    async fn on_stranger(&mut self, group: &str, sender: &str, text: &str, stamp: u64) {
        if !self.answers_allowed(group) {
            return;
        }
        let now = now_ms();
        if crate::group_turns::is_group_stop(text) {
            if let Some(kind) = self.strangers.limit_refusal_line("refused-stop", group, sender, now) {
                groups::log_refusal(&self.state_dir, kind, group, Some(sender), "answers-only");
            }
            return;
        }
        let next = self.strangers.message(group, sender, text, stamp, now);
        if let Some(kind) = self.strangers.refusal_line(group, sender, now) {
            groups::log_refusal(&self.state_dir, kind, group, Some(sender), "answers-only");
        }
        self.next_answer(group, next).await;
    }

    async fn next_answer(&mut self, group: &str, next: strangers::Next) {
        match next {
            strangers::Next::Nothing => {}
            strangers::Next::Say(line) => self.say_in_group(group, None, line, None).await,
            strangers::Next::Ask { group, question } => {
                let (port, cookie) = (self.config.port, self.cookie.clone());
                self.answering.spawn(async move {
                    let result = agent::answer(port, &cookie, &question.text, ANSWER_LIMIT).await;
                    Answered { group, question, result }
                });
            }
        }
    }

    /// A stranger's question ended: its answer goes into the group, if the group still may have one.
    async fn on_answered(&mut self, answered: Result<Answered, tokio::task::JoinError>) {
        let Ok(Answered { group, question, result }) = answered else {
            self.strangers.forget();
            return;
        };
        let tag = Some((question.sender.as_str(), question.stamp));
        match result {
            Ok((thread, answer)) => self.say_in_group(&group, Some(&thread), answer.trim(), tag).await,
            Err(agent::NoAnswer::Sealed) => {}
            Err(agent::NoAnswer::Failed(error)) => {
                self.note_error(format!("a question in a Signal group got no answer: {}", ragon_log::log_reason(&error)));
                self.say_in_group(&group, None, "I could not answer that.", tag).await;
            }
        }
        // What waited is dropped with the group or the switch; else the next one is asked.
        loop {
            let next = self.strangers.done(&group);
            if next == strangers::Next::Nothing || self.answers_allowed(&group) {
                return self.next_answer(&group, next).await;
            }
        }
    }

    /// Text for someone who is not a named member, with the prefix on every part; `thread` is where
    /// it came from, and the first part quotes `tag`. Each part asks again whether it may go.
    async fn say_in_group(&mut self, group: &str, thread: Option<&str>, text: &str, mut tag: Option<(&str, u64)>) {
        for part in crate::group_turns::answer_parts(text) {
            if let Some(thread) = thread
                && agent::thread_airgap(self.config.port, &self.cookie, thread).await != Ok(false)
            {
                return;
            }
            if !self.answers_allowed(group) || !self.send_group_part(group, &part, tag.take()).await {
                return;
            }
        }
    }

    /// Sends one part into a group and remembers it as the bridge's; whether it went.
    async fn send_group_part(&mut self, group: &str, part: &Styled, reply_to: Option<(&str, u64)>) -> bool {
        match self.signal.call("send", rpc::group_send_params(group, part, reply_to)).await {
            Ok(result) => {
                self.group_memory.note_sent(group, rpc::sent_timestamp(&result).unwrap_or_else(now_ms));
                true
            }
            Err(err) => {
                self.note_error(format!("could not send to a Signal group: {}", ragon_log::log_reason(&err)));
                false
            }
        }
    }

    /// Carries out what the group turns decided.
    async fn carry_out_groups(&mut self, todo: Vec<Do>) {
        let mut todo = std::collections::VecDeque::from(todo);
        while let Some(item) = todo.pop_front() {
            match item {
                Do::OpenThread { group, sender } => {
                    if self.group_authorized(&group, &sender) {
                        self.request("thread/start", json!({ "prompt": "ask" }), Pending::OpenGroupThread { group }).await;
                    } else {
                        self.group_turns.give_up(&group);
                    }
                }
                Do::StartTurn { group, sender, thread, text } => {
                    // A thread at `/airgapped on`, or whose level cannot be read, gets nothing.
                    if self.bridge.airgapped() || agent::thread_airgap(self.config.port, &self.cookie, &thread).await != Ok(false) {
                        self.group_turns.give_up(&group);
                        continue;
                    }
                    let Some(member) = self.group_member_number(&group, &sender) else {
                        todo.extend(self.group_turns.next(&group));
                        continue;
                    };
                    let label = format!("Member {member}: ");
                    let limit = crate::group_turns::INPUT_KEEP.saturating_sub(label.len());
                    let attributed: String = label.chars().chain(text.chars().take(limit)).collect();
                    let input = agent::turn_input(&attributed, &[]);
                    self.start_turn(Some(group), thread, input).await;
                }
                Do::Interrupt { thread, turn } => {
                    self.request("turn/interrupt", json!({ "threadId": thread, "turnId": turn }), Pending::Other).await;
                }
                Do::EndCommands { thread, items } => self.list_terminals(thread, items, None).await,
                Do::Send { group, sender, parts, mut reply_to } => {
                    for part in parts {
                        if let Some(thread) = self.group_turns.thread(&group)
                            && agent::thread_airgap(self.config.port, &self.cookie, thread).await != Ok(false) {
                            break;
                        }
                        if !self.group_authorized(&group, &sender) { break; }
                        let quote = reply_to.take().map(|timestamp| (sender.as_str(), timestamp));
                        if !self.send_group_part(&group, &part, quote).await { break; }
                    }
                }
                Do::Refused { group, user, kind } => {
                    let role = if user.is_some() { "member" } else { "unverified" };
                    groups::log_refusal(&self.state_dir, kind, &group, user.as_deref(), role);
                }
                Do::Respond { id, result } => {
                    if let Some(agent) = self.agent.as_mut()
                        && agent.connection.send(json!({ "id": id, "result": result })).await.is_err()
                    {
                        self.disconnect().await;
                    }
                }
            }
        }
    }

    /// The owner's current identity fingerprint, if signal-cli trusts it.
    async fn fingerprint(&self, aci: &str) -> Option<String> {
        let identities = self.signal.call("listIdentities", json!({})).await.ok()?;
        rpc::trusted_fingerprint(&identities, aci)
    }

    async fn on_signal(&mut self, params: Value) {
        let own = envelope::OwnAccount { uuid: self.config.own_uuid.as_deref(), number: Some(self.config.account.as_str()) };
        // Every attachment signal-cli downloaded for this message; only the owner's are kept.
        let downloaded = envelope::attachment_ids(&params);
        let Some((envelope, approval_target)) = envelope::parse_with_approval(&params, own) else {
            self.forget(&downloaded);
            return;
        };
        // A group message never reaches the owner's gate or conversation. Its attachments are
        // never kept: group files are not read.
        if let envelope::Body::Group(message) = &envelope.body {
            self.on_group(&envelope, message).await;
            self.forget(&downloaded);
            return;
        }
        let sender = envelope.source_uuid.clone().unwrap_or_default();
        // Linked mode needs no identity key (gate.rs, `check_linked`), and asking for one for every
        // message of every conversation on the owner's account would be work done on their mail.
        let fingerprint = if sender.is_empty() || self.linked() { None } else { self.fingerprint(&sender).await };
        let now = now_ms();
        match self.gate.check(&envelope, &self.config.mode, fingerprint.as_deref(), now) {
            Verdict::Accept(message) => {
                if let Some(target) = approval_target {
                    self.approve_node_pair(target).await;
                    self.forget(&downloaded);
                    return;
                }
                self.last_owner_message_ms = Some(now);
                let (server_received, server_delivered) = envelope::server_times(&params);
                eprintln!("{}", timing::received_line(message.timestamp, server_received, server_delivered, now));
                let was_busy = self.bridge.is_busy();
                self.held_attachments.hold(message.attachments.iter().map(|a| a.id.clone()));
                let id = message.timestamp;
                let actions = self.bridge.on_message(message, now);
                // Timed from here when it starts work now; one that joins or waits is timed with
                // the question it joins, or from when it is taken from the queue.
                if !was_busy && self.bridge.is_busy() {
                    self.timing = Some(Timing::new(id, now));
                    self.accepted.insert(None, Instant::now());
                }
                self.carry_out(actions).await;
                self.save_conversation();
            }
            Verdict::Bound(owner) => {
                eprintln!("ragon-signal: the owner is paired");
                self.config.owner = Some(owner);
                self.config.binding = None;
                if let Err(err) = self.config.save(&self.state_dir) {
                    self.note_error(format!("could not save bridge.json: {err}"));
                }
                // Messages here disappear after a week, so code and mail shown on the phone do not
                // stay there for good (§4.1 step 5).
                if let Some(aci) = self.owner()
                    && let Err(err) = self.signal.call("updateContact", json!({ "recipient": aci, "expiration": DISAPPEARING_S })).await
                {
                    self.note_error(format!("could not set disappearing messages: {}", ragon_log::log_reason(&err)));
                }
                self.send_text(&Styled::plain("Paired. Ask me anything; /help lists what else I understand.")).await;
                self.save_conversation();
            }
            Verdict::Late { hours } => {
                if !self.bridge.airgapped() {
                    self.send_text(&Styled::plain(&format!("Your message arrived {hours} hours late, so I didn't act on it; send it again if you still want it."))).await;
                }
            }
            Verdict::IdentityChanged => {
                if self.gate.identity_refusals == 1 || self.gate.identity_refusals % 50 == 0 {
                    eprintln!("ragon-signal: the owner's safety number changed; messages are refused until `ragon signal trust` on the node");
                }
                self.last_error = Some("the owner's safety number changed; run `ragon signal trust` on the node".to_string());
                self.save_conversation();
            }
            Verdict::Ignored => {}
        }
        self.forget(&downloaded);
    }

    fn owner(&self) -> Option<String> {
        self.config.owner.as_ref().map(|o| o.aci.clone())
    }

    async fn send_text(&mut self, message: &Styled) {
        self.send_with(message, &[]).await;
    }

    /// Sends one message, and returns its timestamp once signal-cli has sent it. The first message
    /// after a question's status line closed is sent as an edit of the line, so the line becomes the
    /// answer; should the edit fail, it is sent as a message of its own (§19.8).
    /// `send`'s parameters. Linked: into the owner's Note to Self, marked as the bridge's (§4.2).
    /// Dedicated: to the owner.
    fn send_params(&self, message: &Styled, attachments: &[String]) -> Option<Value> {
        let owner = self.owner()?;
        Some(if self.linked() {
            rpc::note_to_self_params(&crate::format::prefixed(message, crate::format::LINKED_MARKER), attachments)
        } else {
            rpc::send_params(&owner, message, attachments)
        })
    }

    async fn send_with(&mut self, message: &Styled, attachments: &[String]) -> Option<u64> {
        let params = self.send_params(message, attachments)?;
        let replaces = self.status.take_if(|line| line.closing);
        // `messages` delivery never edits; a line left over from `edit` is not replaced.
        if let Some(line) = replaces.filter(|line| self.config.delivery == Delivery::Edit && attachments.is_empty() && !line.broken && line.edits <= STATUS_EDITS) {
            match self.signal.call("send", rpc::as_edit(params.clone(), line.timestamp)).await {
                Ok(result) => return rpc::sent_timestamp(&result).or(Some(line.timestamp)),
                Err(err) => self.note_error(format!("could not replace the status line, sending the message instead: {}", ragon_log::log_reason(&err))),
            }
        }
        match self.signal.call("send", params).await {
            Ok(result) => Some(rpc::sent_timestamp(&result).unwrap_or_else(now_ms)),
            Err(err) => {
                self.note_error(format!("could not send to Signal: {}", ragon_log::log_reason(&err)));
                None
            }
        }
    }

    /// The answer's message (§19.8): opened as a message (the status line, or the answer's first
    /// words), changed by edits while there are edits to spare and they work.
    async fn status_line(&mut self, line: StatusLine) {
        if self.config.delivery != Delivery::Edit {
            return;
        }
        let message = match &line {
            StatusLine::Open(text) | StatusLine::Update(text) => Styled::plain(text),
            StatusLine::Stream(markdown) => {
                // The first part of the answer so far, marked as unfinished; the rest comes with
                // the whole answer.
                let mut part = crate::format::reply(markdown).parts.into_iter().next().unwrap_or_default();
                part.text.push_str(" …");
                part
            }
            StatusLine::Close => {
                if let Some(line) = self.status.as_mut() {
                    line.closing = true;
                }
                return;
            }
        };
        let open = matches!(line, StatusLine::Open(_)) || (matches!(line, StatusLine::Stream(_)) && self.status.as_ref().is_none_or(|line| line.closing));
        if open {
            self.status = None;
            let sent = self.send_with(&message, &[]).await;
            if let Some(timestamp) = sent {
                self.status = Some(OpenStatus { timestamp, edits: 0, closing: false, broken: false });
                if let Some(timing) = self.timing.as_mut().filter(|t| t.status_ms.is_none()) {
                    timing.status_ms = Some(now_ms());
                }
            }
            return;
        }
        let Some(params) = self.send_params(&message, &[]) else { return };
        let Some(line) = self.status.as_mut().filter(|line| !line.closing && !line.broken && line.edits < STATUS_EDITS) else { return };
        line.edits += 1;
        let timestamp = line.timestamp;
        if let Err(err) = self.signal.call("send", rpc::as_edit(params, timestamp)).await {
            self.note_error(format!("could not edit the answer's message; the answer will come whole: {}", ragon_log::log_reason(&err)));
            if let Some(line) = self.status.as_mut() {
                line.broken = true;
            }
        }
    }

    /// Marks the agent's side of the question in hand's timing.
    fn time_event(&mut self, event: &AgentEvent) {
        let Some(timing) = self.timing.as_mut() else { return };
        let now = now_ms();
        match event {
            AgentEvent::Delta { .. } | AgentEvent::ToolStarted { .. } if timing.first_output_ms.is_none() => timing.first_output_ms = Some(now),
            AgentEvent::TurnCompleted { .. } => timing.answered_ms = Some(now),
            _ => {}
        }
    }

    /// After the question in hand's answer (or why there is none) was sent: its timing line.
    fn timed_send(&mut self, acked: Option<u64>) {
        if self.timing.as_ref().is_some_and(|t| t.answered_ms.is_some())
            && acked.is_some()
            && let Some(timing) = self.timing.take()
        {
            eprintln!("{}", timing::answered_line(&timing, now_ms()));
        }
    }

    /// Carries out the bridge's actions. One that reaches a thread goes only if `ragon web` says,
    /// just before, that the thread is not air-gapped (§11): its level may have changed since
    /// `/use`, and no answer counts as `on`. The rest of the batch for a sealed thread is skipped.
    async fn carry_out(&mut self, actions: Vec<Action>) {
        // A question just taken is stored before the owner is told so.
        // So is a card, before it is sent.
        if (self.unanswered() && !self.kept_unanswered) || (self.bridge.answer_may_be_coming() && !self.kept_open_card) {
            self.save_conversation();
        }
        let mut sealed: Option<String> = None;
        for action in actions {
            if let Some(thread) = action.relays_to() {
                if sealed.as_deref() == Some(thread) {
                    continue;
                }
                let level = agent::thread_airgap(self.config.port, &self.cookie, thread).await;
                if level != Ok(false) {
                    let thread = thread.to_string();
                    sealed = Some(thread.clone());
                    let actions = self.bridge.on_agent(AgentEvent::ThreadSealed { thread, known: level.is_ok() }, now_ms());
                    Box::pin(self.carry_out(actions)).await;
                    continue;
                }
            }
            self.carry_out_one(action).await;
        }
        // An answer counts as given once it has been sent.
        if self.unanswered() != self.kept_unanswered || self.bridge.answer_may_be_coming() != self.kept_open_card {
            self.save_conversation();
        }
    }

    /// Says, once, that a restart left a question without its answer (never at `/airgapped on`).
    async fn tell_lost_questions(&mut self) {
        if !self.lost_questions || self.bridge.airgapped() || self.config.owner.is_none() {
            return;
        }
        let note = "Ragon's Signal bridge restarted before your last question was answered. Look for the answer in Ragon, or send the question again.";
        if self.send_with(&Styled::plain(note), &[]).await.is_some() {
            self.lost_questions = false;
            self.save_conversation();
        }
    }

    /// Sends a reply's messages from number `from` on, then any attachment.
    async fn send_reply(&mut self, reply: &crate::format::Reply, from: usize) -> ReplyDelivery {
        let mut acked = None;
        let mut gone = from;
        for (number, part) in reply.parts.iter().enumerate().skip(from) {
            let sent = self.send_with(part, &[]).await;
            acked = acked.or(sent);
            if sent.is_some() && gone == number {
                gone += 1;
            }
        }
        self.timed_send(acked);
        let mut whole = gone >= reply.parts.len();
        if let Some(markdown) = &reply.attachment {
            let path = self.state_dir.join("outbox").join("answer.md");
            let mut attached = None;
            if state::write_private(&path, markdown.as_bytes()).is_ok() {
                attached = self.send_with(&Styled::plain("answer.md"), &[path.to_string_lossy().into_owned()]).await;
                let _ = std::fs::remove_file(path);
            }
            whole &= attached.is_some();
            acked = acked.or(attached);
        }
        ReplyDelivery { gone, whole, taken: acked.is_some() }
    }

    /// Notes that the owner was answered over the current binding: the proof `ragon signal migrate`
    /// waits for before it retires the old device. Only for an answer signal-cli took; a report
    /// nobody asked for is no answer.
    fn record_binding_answer(&mut self) {
        if !self.cookie.starts_with(agent::BEARER) || self.last_owner_message_ms.is_none() {
            return;
        }
        let Some(generation) = self.binding_generation.as_deref() else { return };
        let answered = now_ms();
        if self.binding_answered_ms.is_none()
            && let Err(err) = state::save_binding_answer(&self.state_dir, generation, answered)
        {
            eprintln!("ragon signal: could not record the binding answer: {err}");
        } else {
            self.binding_answered_ms = Some(answered);
        }
    }

    /// Sends one report. False when not all of it went: it is to be sent again.
    async fn send_report(&mut self, markdown: &str) -> bool {
        let from = self.report_part_way.take_if(|(text, _)| text == markdown).map_or(0, |(_, gone)| gone);
        let ReplyDelivery { gone, whole, .. } = self.send_reply(&crate::format::reply(markdown), from).await;
        if !whole {
            self.report_part_way = Some((markdown.to_string(), gone));
        }
        whole
    }

    async fn carry_out_one(&mut self, action: Action) {
        let owner = self.owner();
        match action {
            Action::Reply(reply) => {
                let ReplyDelivery { taken, whole, .. } = self.send_reply(&reply, 0).await;
                if taken {
                    self.record_binding_answer();
                }
                if !whole {
                    self.send_with(&Styled::plain("Part of the answer above could not be delivered. Ask for it again."), &[]).await;
                }
            }
            Action::Notice(text) => {
                let acked = self.send_with(&Styled::plain(&text), &[]).await;
                self.timed_send(acked);
            }
            Action::Status(line) => self.status_line(line).await,
            // Note to Self shows neither typing nor receipts, and a receipt there would mark the
            // owner's note read on every device; linked mode sends neither.
            Action::Typing(_) | Action::Receipt(_) if self.linked() => {}
            Action::Typing(on) => {
                if let Some(owner) = owner {
                    let _ = self.signal.call("sendTyping", rpc::typing_params(&owner, on)).await;
                }
            }
            Action::Receipt(timestamp) => {
                if let Some(owner) = owner {
                    let _ = self.signal.call("sendReceipt", rpc::receipt_params(&owner, timestamp)).await;
                }
            }
            Action::StartThread => self.request("thread/start", json!({ "prompt": "chat", "windowTools": ["automation_update"] }), Pending::OpenThread).await,
            Action::StartDeskThread => self.request("thread/start", json!({ "prompt": "desk-work" }), Pending::OpenThread).await,
            Action::StartAskThread => self.request("thread/start", json!({ "prompt": "ask" }), Pending::OpenThread).await,
            Action::NightRepos { task } => {
                let repos = match agent::web_json(self.config.port, &self.cookie, "/api/night/repos", None).await {
                    Ok(value) => value
                        .get("repos")
                        .and_then(Value::as_array)
                        .map(|repos| repos.iter().filter_map(|r| Some((r.get("path")?.as_str()?.to_string(), r.get("name")?.as_str()?.to_string()))).take(9).collect())
                        .unwrap_or_default(),
                    Err(err) => {
                        self.send_text(&Styled::plain(&format!("Night Shift's repositories could not be read: {err}"))).await;
                        return;
                    }
                };
                let actions = self.bridge.on_agent(AgentEvent::NightRepos { task, repos }, now_ms());
                Box::pin(self.carry_out(actions)).await;
            }
            Action::NightAdd { repo, task } => {
                let text = match agent::web_json(self.config.port, &self.cookie, "/api/night/add", Some(&json!({ "repo": repo, "task": task }))).await {
                    Ok(value) => {
                        let lines: Vec<String> = value.get("lines").and_then(Value::as_array).map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
                        if value.get("queued") == Some(&Value::Bool(true)) { lines.join("\n") } else { format!("Night Shift did not queue it: {}", lines.join(" ")) }
                    }
                    Err(err) => format!("Night Shift did not queue it: {err}"),
                };
                self.send_text(&Styled::plain(&text)).await;
            }
            Action::NightStatus => {
                let text = match agent::web_json(self.config.port, &self.cookie, "/api/night/status", None).await {
                    Ok(value) => crate::bridge::night_status_text(&value),
                    Err(err) => format!("Night Shift's queue could not be read: {err}"),
                };
                self.send_text(&Styled::plain(&text)).await;
            }
            Action::Auto(op) => {
                use crate::bridge::AutoOp;
                let text = match op {
                    AutoOp::List => match agent::web_json(self.config.port, &self.cookie, "/api/automations", None).await {
                        Ok(value) => crate::bridge::auto_list_text(&value),
                        Err(err) => format!("Scheduled automations could not be read: {err}"),
                    },
                    AutoOp::Show(id) => match agent::web_json(self.config.port, &self.cookie, "/api/automations", None).await {
                        Ok(value) => crate::bridge::auto_show_text(&value, &id),
                        Err(err) => format!("Scheduled automations could not be read: {err}"),
                    },
                    AutoOp::Pause(id) => {
                        match agent::web_request(self.config.port, &self.cookie, "PATCH", &format!("/api/automations/{id}"), Some(&json!({ "status": "PAUSED" }))).await {
                            Ok(_) => format!("Paused {id}."),
                            Err(err) => format!("Could not pause {id}: {err}"),
                        }
                    }
                    AutoOp::Resume(id) => {
                        match agent::web_request(self.config.port, &self.cookie, "PATCH", &format!("/api/automations/{id}"), Some(&json!({ "status": "ACTIVE" }))).await {
                            Ok(_) => format!("Resumed {id}."),
                            Err(err) => format!("Could not resume {id}: {err}"),
                        }
                    }
                    AutoOp::Run(id) => match agent::web_json(self.config.port, &self.cookie, &format!("/api/automations/{id}/run"), Some(&json!({}))).await {
                        Ok(value) => match value.get("run_id").and_then(Value::as_str).filter(|r| !r.is_empty()) {
                            Some(run) => format!("Started {id} ({run})."),
                            None => format!("Started {id}."),
                        },
                        Err(err) => format!("Could not run {id}: {err}"),
                    },
                };
                self.send_text(&Styled::plain(&text)).await;
            }
            Action::FindFiles { thread, since_ms, answer } => {
                if let Ok(files) = agent::made_files(self.config.port, &self.cookie, &thread, since_ms.saturating_sub(1_000)).await
                    && !files.is_empty()
                {
                    let actions = self.bridge.on_agent(AgentEvent::Made { thread, files, answer }, now_ms());
                    Box::pin(self.carry_out(actions)).await;
                }
            }
            Action::SendFile { thread, name } => match agent::made_file(self.config.port, &self.cookie, &thread, &name).await {
                Ok(bytes) => {
                    let base = name.rsplit(['/', '\\']).next().unwrap_or(&name);
                    if !envelope::file_leaf(base) {
                        self.send_text(&Styled::plain("This filename cannot be sent.")).await;
                        return;
                    }
                    let path = self.state_dir.join("outbox").join(base);
                    if state::write_private(&path, &bytes).is_ok()
                        && self.send_with(&Styled::plain(base), &[path.to_string_lossy().into_owned()]).await.is_some()
                    {
                        self.record_binding_answer();
                    }
                    let _ = std::fs::remove_file(path);
                }
                Err(err) => self.send_text(&Styled::plain(&format!("I couldn't send {name}: {err}"))).await,
            },
            Action::AddToTurn { thread, turn, text } => {
                let input = agent::turn_input(&text, &[]);
                let pending = Pending::Steer { thread: thread.clone(), text };
                self.request("turn/steer", json!({ "threadId": thread, "input": input, "expectedTurnId": turn }), pending).await;
            }
            Action::Steer { thread, turn, text } => {
                let input = agent::turn_input(&text, &[]);
                self.request("turn/steer", json!({ "threadId": thread, "input": input, "expectedTurnId": turn }), Pending::Other).await;
            }
            // Signal needs the thread ID to continue, and does not render its saved turns.
            Action::ResumeThread(thread) => self.request("thread/resume", json!({ "threadId": thread, "excludeTurns": true }), Pending::OpenThread).await,
            Action::Upload { thread, attachments } => {
                let uploads = self.upload(&thread, &attachments).await;
                let actions = self.bridge.on_agent(AgentEvent::Uploaded { thread, uploads }, now_ms());
                Box::pin(self.carry_out(actions)).await;
            }
            Action::StartTurn { thread, text, images } => {
                let timing = self.timing.get_or_insert_with(|| Timing::new(0, now_ms()));
                if timing.handed_ms.is_none() {
                    timing.handed_ms = Some(now_ms());
                }
                let input = agent::turn_input(&text, &images);
                self.start_turn(None, thread, input).await;
            }
            Action::Interrupt { thread, turn, owner_stop } => self.request("turn/interrupt", json!({ "threadId": thread, "turnId": turn }), Pending::Interrupt { thread, turn, owner_stop }).await,
            Action::EndCommands { thread, items } => self.list_terminals(thread, items, None).await,
            Action::AnswerApproval { id, result } => {
                if let Some(agent) = self.agent.as_mut()
                    && agent.connection.send(json!({ "id": id, "result": result })).await.is_err()
                {
                    self.disconnect().await;
                }
            }
            Action::AutomationView { id, filter_id } => {
                let result = match agent::web_request(self.config.port, &self.cookie, "GET", "/api/automations", None).await {
                    Ok(list) => match crate::automation_tool::format_view_response(&list, filter_id.as_deref()) {
                        Ok(text) => crate::automation_tool::tool_reply(true, text),
                        Err(err) => crate::automation_tool::tool_reply(false, err),
                    },
                    Err(err) => crate::automation_tool::tool_reply(false, err),
                };
                if let Some(agent) = self.agent.as_mut()
                    && agent.connection.send(json!({ "id": id, "result": result })).await.is_err()
                {
                    self.disconnect().await;
                }
            }
            Action::AutomationMutate { id, method, path, body } => {
                let (result, notice) = match agent::web_request(self.config.port, &self.cookie, method, &path, body.as_ref()).await {
                    Ok(res) => (
                        crate::automation_tool::tool_reply(true, serde_json::to_string_pretty(&res).unwrap_or_else(|_| res.to_string())),
                        "Approved.".to_string(),
                    ),
                    Err(err) => (
                        crate::automation_tool::tool_reply(false, err.clone()),
                        format!("Scheduled automation failed: {err}"),
                    ),
                };
                if let Some(agent) = self.agent.as_mut()
                    && agent.connection.send(json!({ "id": id, "result": result })).await.is_err()
                {
                    self.disconnect().await;
                }
                self.send_text(&Styled::plain(&notice)).await;
            }
            Action::Save => self.save_conversation(),
            Action::CheckUse { thread, title } => {
                let on = agent::thread_airgap(self.config.port, &self.cookie, &thread).await.ok();
                let actions = self.bridge.on_agent(AgentEvent::UseChecked { thread, title, on }, now_ms());
                Box::pin(self.carry_out(actions)).await;
            }
        }
    }

    /// Asks for the thread's background terminals; the answer ends those `items` started.
    async fn list_terminals(&mut self, thread: String, items: Vec<String>, cursor: Option<String>) {
        let params = json!({ "threadId": thread, "cursor": cursor });
        self.request("thread/backgroundTerminals/list", params, Pending::Terminals { thread, items }).await;
    }

    async fn request(&mut self, method: &str, params: Value, pending: Pending) {
        let Some(agent) = self.agent.as_mut() else {
            // Lost between the decision and now: the conversation hears it as a disconnection.
            self.disconnect_now().await;
            return;
        };
        match agent.connection.request(method, params).await {
            Ok(id) => self.translator.expect(&id, pending),
            Err(_) => self.disconnect().await,
        }
    }

    /// Starts a turn in the owner's conversation, or in that of `group`. A message that waited for
    /// another answer is traced from here, where its turn starts.
    async fn start_turn(&mut self, group: Option<String>, thread: String, input: Value) {
        let waited = self.accepted.remove(&group).map(|at| at.elapsed()).unwrap_or_default();
        let Some(agent) = self.agent.as_mut() else {
            self.disconnect_now().await;
            return;
        };
        match agent.connection.start_turn(json!({ "threadId": thread, "input": input }), waited).await {
            Ok(id) => self.translator.expect(&id, Pending::StartTurn { thread }),
            Err(_) => self.disconnect().await,
        }
    }

    async fn disconnect_now(&mut self) {
        self.group_turns.reset();
        let actions = self.bridge.on_agent(AgentEvent::Disconnected, now_ms());
        Box::pin(self.carry_out(actions)).await;
    }

    /// Hands the owner's attachments to `ragon web`, which writes them into the thread's Ask folder
    /// and reads an image's text; reports each one, received or not, for the conversation to
    /// decide what the model gets (`bridge::compose`).
    async fn upload(&mut self, thread: &str, attachments: &[Attachment]) -> Vec<Uploaded> {
        let mut uploads = Vec::new();
        for attachment in attachments {
            let local = self.attachments_dir().join(&attachment.id);
            let name = attachment.filename.clone().unwrap_or_else(|| attachment.id.clone());
            let mut uploaded = Uploaded { name: name.clone(), image: attachment.is_image(), path: None, text: None, vision: false, heard: None };
            // signal-cli has downloaded it into its folder (it is started without
            // --ignore-attachments, §19.1); `getAttachment` reads that same folder, base64.
            let fetched = match std::fs::read(&local) {
                Ok(bytes) => Ok(bytes),
                Err(_) => match self.signal.call("getAttachment", rpc::get_attachment_params(&attachment.id, &self.config.account)).await {
                    Ok(value) => value.get("data").and_then(Value::as_str).and_then(rpc::base64_decode).ok_or_else(|| "signal-cli sent no data".to_string()),
                    Err(err) => Err(err),
                },
            };
            self.held_attachments.release(&attachment.id);
            let _ = std::fs::remove_file(&local);
            let bytes = match fetched {
                Ok(bytes) => bytes,
                Err(err) => {
                    self.note_error(format!("an attachment could not be read: {}", ragon_log::log_reason(&err)));
                    uploads.push(uploaded);
                    continue;
                }
            };
            // A voice note is transcribed on this machine through `ragon web`, not uploaded (§19.5).
            if attachment.content_type.starts_with("audio/") {
                uploaded.heard = Some(agent::transcribe(self.config.port, &self.cookie, &attachment.content_type, &bytes).await);
                uploads.push(uploaded);
                continue;
            }
            match agent::upload(self.config.port, &self.cookie, thread, &name, attachment.is_image(), &bytes).await {
                Ok(saved) => {
                    uploaded.vision = saved.vision || self.config.vision;
                    uploaded.text = saved.text;
                    uploaded.path = Some(saved.path);
                }
                Err(err) => self.note_error(format!("could not save an attachment in the thread's folder: {}", ragon_log::log_reason(&err))),
            }
            uploads.push(uploaded);
        }
        uploads
    }

    fn attachments_dir(&self) -> PathBuf {
        self.state_dir.join("signal-cli").join("attachments")
    }

    /// signal-cli downloads the attachments of every message the account receives, and in linked
    /// mode that is all of the owner's conversations. Only the owner's Note to Self attachments
    /// are kept, until they are uploaded; the rest are deleted as they arrive (`forget`), and this
    /// sweep removes whatever is left: anything not held after two minutes, anything held after
    /// an hour (§19.1).
    fn sweep_attachments(&mut self, now: SystemTime) {
        let Ok(entries) = std::fs::read_dir(self.attachments_dir()) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let age = entry.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| now.duration_since(t).ok()).unwrap_or_default();
            let held = self.held_attachments.holds(&name);
            if swept(age, held) {
                let _ = std::fs::remove_file(entry.path());
                self.held_attachments.release(&name);
            }
        }
    }

    /// Deletes the downloaded attachments of a message the bridge does not act on.
    fn forget(&self, ids: &[String]) {
        for id in ids.iter().filter(|id| !self.held_attachments.holds(id)) {
            if envelope::file_leaf(id) && !id.starts_with('.') {
                let _ = std::fs::remove_file(self.attachments_dir().join(id));
            }
        }
    }

    fn unanswered(&self) -> bool {
        self.lost_questions || self.bridge.has_questions()
    }

    fn save_conversation(&mut self) {
        let conversation = self.conversation();
        self.kept_unanswered = conversation.unanswered;
        self.kept_open_card = conversation.open_card;
        if self.cookie.starts_with(agent::BEARER) {
            // Bound: the account's home keeps it, through `ragon web` (conversation_writer).
            self.conversation_out.send_replace(Some(conversation.to_json()));
            return;
        }
        if let Err(err) = conversation.save(&self.state_dir) {
            self.note_error(format!("could not save conversation.json: {err}"));
        }
    }

    /// Stores a bound bridge's conversation before the bridge stops (the writer may be mid-try).
    async fn flush_conversation(&mut self) {
        if !self.cookie.starts_with(agent::BEARER) {
            return;
        }
        let value = self.conversation().to_json();
        let store = agent::store_conversation(self.config.port, &self.cookie, &value);
        if let Ok(Err(err)) | Err(err) = tokio::time::timeout(Duration::from_secs(5), store).await.map_err(|_| "ragon web did not answer in 5 s".to_string()) {
            self.note_error(format!("could not store the conversation on stopping: {err}"));
        }
    }

    fn conversation(&self) -> Conversation {
        Conversation {
            current: self.bridge.current.clone(),
            recent: self.bridge.recent.clone(),
            seen: self.gate.seen(),
            ignored: self.gate.ignored,
            identity_refusals: self.gate.identity_refusals,
            last_activity_ms: self.bridge.last_activity_ms,
            night_seen: self.night_seen.clone(),
            automation_seen: self.automation_seen,
            unanswered: self.unanswered(),
            open_card: self.bridge.answer_may_be_coming(),
        }
    }

    fn write_status(&self, running: bool) {
        let Some(runtime) = &self.runtime_dir else { return };
        let status = json!({
            "running": running,
            // Which bridge this is and whose agent it answers with (§18.3), for `ragon signal status`.
            "instance": self.config.instance.as_deref().unwrap_or(crate::unit::DEFAULT_INSTANCE),
            "user": self.config.user,
            "mode": match self.config.mode { Mode::Dedicated => "dedicated", Mode::Linked { .. } => "linked" },
            "ownerPaired": self.config.owner.is_some(),
            "webConnected": self.agent.as_ref().is_some_and(|a| a.starting.is_none()),
            "airgapped": self.bridge.airgapped(),
            "busy": self.bridge.is_busy(),
            "lastOwnerMessageMs": self.last_owner_message_ms,
            // Linked: not counted at all (other conversations are the owner's, not the bridge's).
            "strangersIgnored": if self.linked() { Value::Null } else { json!(self.gate.ignored) },
            "identityRefusals": self.gate.identity_refusals,
            "lastError": self.last_error,
            "notificationsDropped": self.signal.dropped.load(std::sync::atomic::Ordering::Relaxed),
            // How the bridge reaches `ragon web`: `binding` (the account's key) or `device` (the
            // 0.9.8 device cookie), and when it last answered the owner over the binding.
            "credential": if self.cookie.starts_with(agent::BEARER) { "binding" } else { "device" },
            "bindingAnsweredMs": self.binding_answered_ms,
            "bindingGeneration": self.binding_generation,
            "bridgeVersion": env!("CARGO_PKG_VERSION"),
            "signalCliVersion": self.config.signal_cli_version,
            "updatedMs": now_ms(),
        });
        // Said once until it can be written again: this runs every few seconds.
        match state::write_status(runtime, &status) {
            Ok(()) => self.status_unwritten.store(false, std::sync::atomic::Ordering::Relaxed),
            Err(err) => {
                if !self.status_unwritten.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    eprintln!("ragon-signal: could not write its status, so `ragon signal status` shows an old one: {}", err.kind());
                }
            }
        }
    }
}

/// Whether the sweep deletes a downloaded attachment of this age: after two minutes unless it is
/// held for an upload, and after an hour in any case (§19.1).
fn swept(age: Duration, held: bool) -> bool {
    (!held && age >= Duration::from_secs(120)) || age >= Duration::from_secs(3600)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn every_refusal_and_rate_limit_of_a_group_is_a_line_with_sender_and_role_and_no_text() {
        let dir = std::env::temp_dir().join(format!("signal-refusals-{:032x}", rand::random::<u128>()));
        let mut daemon = fake_daemon(&dir, 9);
        daemon.config.mode = Mode::Linked { own_device: 2 };
        daemon.config.own_uuid = Some("own".to_string());
        let state = daemon.state_dir.clone();
        groups::Groups::apply(&state, &groups::Change::Allow { group: "room", name: "Group" }).unwrap();
        let tag = envelope::GroupMessage { group_id: "room".into(), text: "secret words".into(), mentions: vec!["own".into()], quote_author: None, quote_timestamp: None, quote_text: None };
        let from = envelope::Envelope { source_uuid: Some("stranger".into()), source_number: None, source_device: None, timestamp: now_ms(), body: envelope::Body::Group(tag.clone()) };
        let lines = |kind: &str| {
            let log = std::fs::read_to_string(state.join("group-admin.log")).unwrap_or_default();
            assert!(!log.contains("secret"), "no message text: {log}");
            let rows: Vec<Value> = log.lines().map(|l| serde_json::from_str(l).unwrap()).filter(|r: &Value| r["kind"] == kind).collect();
            for row in &rows {
                assert_eq!((row["change"].as_str(), row["group"].as_str(), row["user"].as_str(), row["role"].as_str()), (Some("refusal"), Some("room"), Some("stranger"), Some("answers-only")), "{row}");
                assert!(row["at"].as_u64().is_some(), "{row}");
            }
            rows.len()
        };

        // One question runs, a few wait, the next is turned away for room.
        daemon.strangers_on = true;
        for _ in 0..=crate::group_turns::WAITING + 1 {
            daemon.on_stranger("room", "stranger", "secret words", 1).await;
        }
        assert_eq!(lines("refused-capacity"), 1);

        // Past the hourly limit a try is a line too, though the group is told once. These are the
        // sender's ten lines of this hour; what comes after them is in the bug_2955 test.
        for _ in 1..crate::strangers::USER_PER_HOUR {
            daemon.on_stranger("room", "stranger", "secret words", 1).await;
        }
        assert_eq!(lines("refused-rate-user"), crate::group_turns::WAITING + 1);
        assert_eq!(lines("rate-limit"), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A linked daemon with one allowed group, and a tag in it by somebody not named.
    fn tagged_by_a_stranger(dir: &std::path::Path) -> (Daemon, envelope::Envelope, envelope::GroupMessage) {
        let mut daemon = fake_daemon(dir, 9);
        daemon.config.mode = Mode::Linked { own_device: 2 };
        daemon.config.own_uuid = Some("own".to_string());
        groups::Groups::apply(&daemon.state_dir, &groups::Change::Allow { group: "room", name: "Group" }).unwrap();
        let tag = envelope::GroupMessage { group_id: "room".into(), text: "hello".into(), mentions: vec!["own".into()], quote_author: None, quote_timestamp: None, quote_text: None };
        let from = envelope::Envelope { source_uuid: Some("stranger".into()), source_number: None, source_device: None, timestamp: now_ms(), body: envelope::Body::Group(tag.clone()) };
        (daemon, from, tag)
    }

    /// The refusals in the group log, as (kind, sender).
    fn refusals(state: &std::path::Path) -> Vec<(String, String)> {
        let log = std::fs::read_to_string(state.join("group-admin.log")).unwrap_or_default();
        let field = |row: &Value, name: &str| row[name].as_str().unwrap_or_default().to_string();
        log.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).filter(|r| r["change"] == "refusal").map(|r| (field(&r, "kind"), field(&r, "user"))).collect()
    }

    #[tokio::test]
    async fn group_stop_from_an_answers_only_sender_is_audited_and_rate_limited() {
        let dir = std::env::temp_dir().join(format!("signal-refused-stop-{:032x}", rand::random::<u128>()));
        let (mut daemon, mut from, mut tag) = tagged_by_a_stranger(&dir);
        daemon.strangers_on = true;
        tag.text = "/STOP private words".into();
        for _ in 0..crate::strangers::USER_PER_HOUR + 2 {
            from.timestamp += 1;
            daemon.on_group(&from, &tag).await;
        }
        let rows = refusals(&daemon.state_dir);
        let log = std::fs::read_to_string(daemon.state_dir.join("group-admin.log")).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let refused = ("refused-stop".to_owned(), "stranger".to_owned());
        assert_eq!(rows.iter().filter(|row| **row == refused).count(), crate::strangers::USER_PER_HOUR);
        assert_eq!(rows.last().unwrap().0, "rate-limit");
        assert!(!log.contains("private words"));
        assert!(daemon.answering.is_empty());
    }

    #[tokio::test]
    async fn bug_2955_a_flood_of_refused_questions_has_an_hourly_limit_of_lines_per_sender_and_per_group() {
        let dir = std::env::temp_dir().join(format!("signal-refusal-flood-{:032x}", rand::random::<u128>()));
        let (mut daemon, _, _) = tagged_by_a_stranger(&dir);
        daemon.strangers_on = true;
        let state = daemon.state_dir.clone();
        for _ in 0..200 {
            daemon.on_stranger("room", "stranger", "hello", 1).await;
        }
        let lines = refusals(&state);
        assert_eq!(lines.iter().filter(|(kind, _)| kind != "rate-limit").count(), strangers::USER_PER_HOUR, "one sender: {} lines", lines.len());
        assert_eq!(lines.iter().filter(|(kind, _)| kind == "rate-limit").count(), 1, "one line stands for the rest");
        // Many senders: the group's own limit holds.
        for n in 0..300 {
            daemon.on_stranger("room", &format!("other-{n}"), "hello", 1).await;
        }
        let lines = refusals(&state);
        assert_eq!(lines.iter().filter(|(kind, _)| kind != "rate-limit").count(), strangers::GROUP_PER_HOUR, "one group: {} lines", lines.len());
        assert_eq!(lines.iter().filter(|(kind, _)| kind == "rate-limit").count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn bug_2958_a_declined_approval_and_a_full_queue_of_a_member_are_lines_with_the_role_member() {
        let dir = std::env::temp_dir().join(format!("signal-member-refusals-{:032x}", rand::random::<u128>()));
        let (mut daemon, _, _) = tagged_by_a_stranger(&dir);
        let state = daemon.state_dir.clone();
        let mut todo = Vec::new();
        for n in 0..=crate::group_turns::WAITING + 1 {
            todo = daemon.group_turns.message("room", "member", &format!("m{n}"), 1 + n as u64);
        }
        daemon.carry_out_groups(todo).await;
        let log = std::fs::read_to_string(state.join("group-admin.log")).unwrap_or_default();
        let rows: Vec<Value> = log.lines().map(|l| serde_json::from_str(l).unwrap()).filter(|r: &Value| r["change"] == "refusal").collect();
        assert_eq!(rows.len(), 1, "{log}");
        assert_eq!((rows[0]["kind"].as_str(), rows[0]["user"].as_str(), rows[0]["role"].as_str()), (Some("refused-queue-full"), Some("member"), Some("member")), "{log}");
        assert!(!log.contains("m0"), "no message text: {log}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn bug_2958_a_request_on_a_thread_with_no_running_question_names_no_member() {
        let dir = std::env::temp_dir().join(format!("signal-idle-refusals-{:032x}", rand::random::<u128>()));
        let (mut daemon, _, _) = tagged_by_a_stranger(&dir);
        let state = daemon.state_dir.clone();
        daemon.group_turns.message("room", "member", "question", 1);
        daemon.group_turns.opened("room", Ok("t-room".into()));
        // The turn ends with nothing waiting; the thread stays the group's.
        let done = AgentEvent::TurnCompleted { thread: "t-room".into(), outcome: crate::bridge::TurnOutcome::Completed };
        daemon.group_turns.event(&done);
        for event in [
            AgentEvent::Approval { id: json!(7), thread: "t-room".into(), turn: "u".into(), kind: crate::bridge::ApprovalKind::Command, command: None, cwd: None, host: None, reason: None, item: "i".into(), files: Vec::new() },
            AgentEvent::AutomationToolCall { id: json!(8), thread: "t-room".into(), arguments: json!({}) },
        ] {
            assert!(daemon.group_turns.owns_event(&event));
            let todo = daemon.group_turns.event(&event);
            assert!(todo.iter().any(|d| matches!(d, crate::group_turns::Do::Respond { .. })), "still declined: {todo:?}");
            daemon.carry_out_groups(todo).await;
        }
        let log = std::fs::read_to_string(state.join("group-admin.log")).unwrap_or_default();
        let rows: Vec<Value> = log.lines().map(|l| serde_json::from_str(l).unwrap()).filter(|r: &Value| r["change"] == "refusal").collect();
        assert_eq!(rows.len(), 2, "{log}");
        for (row, kind) in rows.iter().zip(["refused-approval", "refused-automation"]) {
            assert_eq!((row["kind"].as_str(), row["group"].as_str(), row["role"].as_str()), (Some(kind), Some("room"), Some("unverified")), "{log}");
            assert!(row.as_object().unwrap().contains_key("user") && row["user"].is_null(), "no sender is verified: {log}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn bug_2956_a_strangers_tag_leaves_no_line_while_messenger_groups_is_off() {
        let dir = std::env::temp_dir().join(format!("signal-strangers-off-{:032x}", rand::random::<u128>()));
        let (mut daemon, from, tag) = tagged_by_a_stranger(&dir);
        daemon.strangers_on = false;
        let state = daemon.state_dir.clone();
        for n in 0..3 {
            let again = envelope::Envelope { timestamp: from.timestamp + n, ..from.clone() };
            daemon.on_group(&again, &tag).await;
        }
        assert_eq!(refusals(&state), Vec::new());
        assert!(!std::fs::read_to_string(state.join("group-admin.log")).unwrap().contains("stranger"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_airgap_holds_only_a_verified_group_question_and_its_sender() {
        let config = Config::from_json(&json!({"account":"bridge","ownUuid":"own","signalCli":"stand-in","mode":{"kind":"linked","ownDevice":2}})).unwrap();
        let dir = std::env::temp_dir().join(format!("signal-hold-{:032x}", rand::random::<u128>()));
        std::fs::create_dir(&dir).unwrap();
        groups::Groups::apply(&dir, &groups::Change::Allow { group:"room",name:"Group" }).unwrap();
        let mut memory = groups::Memory::default();
        let mut msg = json!({"envelope":{"timestamp":10,"sourceUuid":"own","dataMessage":{"groupInfo":{"groupId":"room"},
            "message":"chatter","attachments":[{"id":"private-file","contentType":"image/png"}]}}});
        assert!(hold_message(msg.clone(), 0, &config, &dir, &mut memory, false, 11).is_none());
        msg["envelope"]["dataMessage"]["mentions"] = json!([{"uuid":"own"}]);
        msg["envelope"]["dataMessage"]["message"] = json!("question");
        assert!(hold_message(msg.clone(), HELD_MESSAGES, &config, &dir, &mut memory, false, 11).is_none());
        let Some(Held::Tagged { group, sender, role: groups::Role::Member, text, timestamp }) = hold_message(msg.clone(), 0, &config, &dir, &mut memory, false, 11) else { panic!("no tagged question") };
        assert_eq!((group.as_str(), sender.as_str(), text.as_str(), timestamp), ("room","own","question",10));
        // Someone who is not named is held with that role, and only while such tags get answers.
        msg["envelope"]["sourceUuid"] = json!("someone");
        assert!(hold_message(msg.clone(), 0, &config, &dir, &mut memory, false, 11).is_none());
        let held = hold_message(msg.clone(), 0, &config, &dir, &mut memory, true, 11);
        assert!(matches!(held, Some(Held::Tagged { role: groups::Role::AnswersOnly, .. })), "{held:?}");
        msg["envelope"]["sourceUuid"] = json!("own");
        msg["envelope"].as_object_mut().unwrap().remove("timestamp");
        assert!(hold_message(msg, 0, &config, &dir, &mut memory, false, 11).is_none());
        assert!(hold_message(json!({"text":"x".repeat(HELD_ENVELOPE_BYTES)}), 0, &config, &dir, &mut memory, false, 11).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_attachment_goes_after_two_minutes_or_an_hour_if_held() {
        assert!(!swept(Duration::from_secs(119), false));
        assert!(swept(Duration::from_secs(120), false));
        assert!(!swept(Duration::from_secs(3599), true));
        assert!(swept(Duration::from_secs(3600), true));
    }

    #[test]
    fn the_retries_the_air_gap_poll_and_the_timer_keep_their_spec_values() {
        assert_eq!(BACKOFF_S, [1, 2, 5, 10, 30], "§8: 1, 2, 5, 10, then every 30 s");
        assert_eq!(AIRGAP_EVERY, Duration::from_secs(5), "§11: asked every 5 s");
        assert_eq!(DISAPPEARING_S, 604_800, "§4.2: one week");
        assert_eq!(STATUS_EDITS, 8, "§19.8: at most 8 edits");
    }

    /// A fresh, private (0700) directory made exclusively under a random name: the stand-in signal-cli
    /// script written into it is run, so it is never a name another user could have made first.
    fn exclusive_dir() -> PathBuf {
        use rand::Rng;
        // Short: a socket below it has to fit macOS's 104 bytes, its temporary folder included (#3755).
        let dir = std::env::temp_dir().join(format!("rs-{:016x}", rand::rng().random::<u64>()));
        make_private_dir(&dir);
        dir
    }

    /// Unix: mode 0700. Windows has no mode bits; the per-user temp directory it is created under is the privacy it gets.
    #[cfg(unix)]
    fn make_private_dir(dir: &std::path::Path) {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(dir).unwrap();
    }

    #[cfg(not(unix))]
    fn make_private_dir(dir: &std::path::Path) {
        std::fs::create_dir(dir).unwrap();
    }

    #[tokio::test]
    async fn a_refused_part_of_a_final_answer_is_reported_to_the_chat() {
        let dir = std::env::temp_dir().join(format!("signal-refused-part-{:032x}", rand::random::<u128>()));
        let mut daemon = fake_daemon(&dir, 9);
        let parts = ["one", "REFUSE-ME two", "three"].map(crate::format::Styled::plain).to_vec();
        daemon.carry_out(vec![Action::Reply(crate::format::Reply { parts, attachment: None })]).await;
        let sent = std::fs::read_to_string(dir.join("sent.log")).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        let last: Value = serde_json::from_str(sent.lines().last().unwrap()).unwrap();
        assert_eq!(last["params"]["message"], "Part of the answer above could not be delivered. Ask for it again.", "{sent}");
    }

    fn mark_bound_owner_message(daemon: &mut Daemon) {
        daemon.cookie = format!("{}sk-test", agent::BEARER);
        daemon.binding_generation = Some("gen".into());
        daemon.last_owner_message_ms = Some(now_ms());
    }

    #[tokio::test]
    async fn a_later_text_part_proves_the_binding_when_the_first_is_refused() {
        let reply = crate::format::Reply {
            parts: ["REFUSE-ME", "later part"].map(Styled::plain).to_vec(),
            attachment: None,
        };
        check_partial_binding_answer(reply, "later part").await;
    }

    #[tokio::test]
    async fn an_answer_attachment_proves_the_binding_when_the_preview_is_refused() {
        let markdown = format!("REFUSE-ME {}", "a".repeat(crate::format::PART_LIMIT * crate::format::MAX_PARTS));
        let reply = crate::format::reply(&markdown);
        assert!(reply.attachment.is_some(), "expected an answer with a file");
        check_partial_binding_answer(reply, "answer.md").await;
    }

    async fn check_partial_binding_answer(reply: crate::format::Reply, accepted_text: &str) {
        let dir = exclusive_dir();
        let mut daemon = fake_daemon(&dir, 9);
        mark_bound_owner_message(&mut daemon);

        daemon.carry_out(vec![Action::Reply(reply)]).await;
        let sent = std::fs::read_to_string(dir.join("sent.log")).unwrap();
        let proof = state::load_binding_answer(&daemon.state_dir, "gen");
        let answered = daemon.binding_answered_ms;
        daemon.signal.kill().await;
        let _ = std::fs::remove_dir_all(&dir);

        assert!(sent.contains(accepted_text), "the accepted part was never sent: {sent}");
        assert!(sent.contains("Part of the answer above could not be delivered"));
        assert!(proof.is_some(), "the accepted part left no proof");
        assert_eq!(answered, proof);
    }

    #[tokio::test]
    async fn an_approved_answer_file_proves_the_binding_only_when_taken() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = exclusive_dir();
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let mut daemon = fake_daemon(&dir, listener.local_addr().unwrap().port());
        mark_bound_owner_message(&mut daemon);
        let server = tokio::spawn(async move {
            for name in ["REFUSE-ME.md", "report.md"] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(stream.read_u8().await.unwrap());
                }
                let request = String::from_utf8(request).unwrap();
                assert!(request.starts_with(&format!("GET /api/ask/file?thread=t1&name={name} ")));
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nanswer").await.unwrap();
            }
        });

        let send_file = |name: &str| Action::SendFile { thread: "t1".into(), name: name.into() };
        daemon.carry_out_one(send_file("REFUSE-ME.md")).await;
        let refused = state::load_binding_answer(&daemon.state_dir, "gen");
        daemon.carry_out_one(send_file("report.md")).await;
        let proof = state::load_binding_answer(&daemon.state_dir, "gen");
        let sent = std::fs::read_to_string(dir.join("sent.log")).unwrap();
        server.await.unwrap();
        daemon.signal.kill().await;
        let _ = std::fs::remove_dir_all(&dir);

        assert!(sent.contains("REFUSE-ME.md") && sent.contains("report.md"), "{sent}");
        assert_eq!(refused, None);
        assert!(proof.is_some(), "the approved answer file left no proof");
    }

    /// A daemon over a stand-in signal-cli that logs every request it gets (`sent.log` in `dir`), talking to a web stand-in on `port`.
    fn fake_daemon(dir: &std::path::Path, port: u16) -> Daemon {
        let state = dir.join("state");
        std::fs::create_dir_all(state.join("signal-cli")).unwrap();
        let log = dir.join("sent.log");

        let config = Config {
            mode: Mode::Dedicated,
            account: "+15550000".to_string(),
            own_uuid: Some("bridge".to_string()),
            owner: Some(crate::gate::Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() }),
            binding: None,
            port,
            node: "test-node".to_string(),
            signal_cli: crate::test_support::python(),
            signal_cli_args: crate::test_support::fixture(Some(&log), &[], true),
            signal_cli_env: vec![],
            signal_cli_version: "0.14.9".to_string(),
            vision: false,
            instance: None,
            user: None,
            delivery: crate::bridge::Delivery::Messages,
        };
        daemon_of(&state, config)
    }

    fn daemon_of(state: &std::path::Path, config: Config) -> Daemon {
        let launch = Launch::for_config(&config, state);
        let (signal, _rx) = SignalCli::spawn(&launch).unwrap();
        let info = Info { node: "test-node".to_string(), bridge_version: "0.1.0".to_string(), signal_cli_version: "0.14.9".to_string() };
        let mut bridge = Bridge::new(None, vec![], info);
        bridge.on_airgap(false, 0);
        let (conversation_out, _conversation_rx) = tokio::sync::watch::channel(None);
        Daemon {
            state_dir: state.to_path_buf(),
            runtime_dir: None,
            status_unwritten: Default::default(),
            config: config.clone(),
            cookie: "ragon_device=test".to_string(),
            fallback_cookie: None,
            conversation_out,
            binding_answered_ms: None,
            binding_generation: None,
            signal,
            gate: Gate::new(config.owner),
            bridge,
            translator: Translator::default(),
            agent: None,
            attempts: 0,
            next_attempt_ms: 0,
            last_owner_message_ms: None,
            last_error: None,
            drops_told: false,
            airgap_known: true,
            group_turns: GroupTurns::default(),
            group_memory: groups::Memory::default(),
            strangers_on: false,
            strangers: Strangers::default(),
            answering: tokio::task::JoinSet::new(),
            held: Vec::new(),
            held_attachments: HeldSet::default(),
            night_seen: None,
            night_reports: true,
            automation_seen: None,
            automation_reports: true,
            night_fetch_failed: false,
            automation_fetch_failed: false,
            report_part_way: None,
            lost_questions: false,
            kept_unanswered: false,
            kept_open_card: false,
            sync_seen: None,
            sync_notices: true,
            node_pair_prompts: HashMap::new(),
            status: None,
            timing: None,
            telemetry: Channel::new("signal", telemetry::default_config()),
            accepted: HashMap::new(),
        }
    }

    /// Each read the daemon's loop waits for ends by itself when `ragon web` takes the connection and
    /// says nothing, and a thread whose level was not told is not taken for `off`.
    #[tokio::test]
    async fn the_loops_questions_to_a_web_that_never_answers_are_given_up() {
        use tokio::io::AsyncReadExt;
        let dir = exclusive_dir();
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = vec![0u8; 4096];
                let read = stream.read(&mut request).await.unwrap_or(0);
                let line = String::from_utf8_lossy(&request[..read]).split_whitespace().nth(1).unwrap_or_default().to_string();
                seen.lock().unwrap().push(line);
                held.push(stream);
            }
        });
        let mut daemon = fake_daemon(&dir, port);
        state::save_binding(&daemon.state_dir, &state::AccountBinding {
            username: "alice".to_string(),
            key: "sk-ragon-test".to_string(),
            identity: daemon.config.account.clone(),
        })
        .unwrap();

        let wait = Duration::from_secs(8);
        let thread = tokio::time::timeout(wait, agent::thread_airgap(port, "ragon_device=test", "th-1")).await;
        let given_up = [
            ("the thread's air-gap level", thread.is_ok()),
            ("the air-gap level", tokio::time::timeout(wait, daemon.poll_airgap()).await.is_ok()),
            ("the chat settings", tokio::time::timeout(wait, daemon.poll_settings()).await.is_ok()),
            ("the night reports", tokio::time::timeout(wait, daemon.push_reports()).await.is_ok()),
            ("the automation reports", tokio::time::timeout(wait, daemon.push_automation_reports()).await.is_ok()),
            ("the sync notices", tokio::time::timeout(wait, daemon.push_sync_notices()).await.is_ok()),
            ("the node pairing requests", tokio::time::timeout(wait, daemon.push_node_pairs()).await.is_ok()),
        ];
        daemon.signal.kill().await;
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            *asked.lock().unwrap(),
            [
                "/api/airgapped?thread=th-1",
                "/api/airgapped",
                "/api/chat/settings",
                "/api/night/reports?after=",
                "/api/automations/reports?after=0",
                "/api/sync/notices?after=0",
                PAIRING_MESSENGER_PATH,
            ]
        );
        let stuck: Vec<&str> = given_up.iter().filter(|(_, ended)| !ended).map(|(what, _)| *what).collect();
        assert!(stuck.is_empty(), "the bridge waits for good for: {stuck:?}");
        assert!(thread.unwrap().is_err(), "a level that was not told is not `off`");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn node_pairing_uses_the_dedicated_bridges_aci_and_reprompts_on_failure() {
        check_node_pairing(Mode::Dedicated).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn node_pairing_uses_a_linked_note_to_self_and_reprompts_on_failure() {
        check_node_pairing(Mode::Linked { own_device: 4 }).await;
    }

    #[cfg(unix)]
    async fn check_node_pairing(mode: Mode) {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

        let linked = matches!(mode, Mode::Linked { .. });
        let name = if linked { "linked" } else { "dedicated" };
        let dir = std::env::temp_dir().join(format!("ragon-signal-node-pair-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("sent.log");
        let cli = dir.join("fake-signal-cli");
        std::fs::write(&cli, format!(r#"#!/bin/sh
while IFS= read -r line; do
    id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
    case "$line" in
      *'"method":"listIdentities"'*) result='[{{"uuid":"owner","fingerprint":"fp-owner","trustLevel":"TRUSTED_VERIFIED"}}]' ;;
      *'"method":"getUserStatus"'*) result='[{{"number":"+15550001","uuid":"unrelated","isRegistered":true}},{{"number":"+15550000","uuid":"bridge","isRegistered":true}}]' ;;
      *'"method":"send"'*) printf '%s\n' "$line" >> '{}'; result='{{"timestamp":'"$id"'}}' ;;
      *) exit 1 ;;
    esac
    printf '{{"jsonrpc":"2.0","result":%s,"id":%s}}\n' "$result" "$id"
done
"#, log.display())).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();

        let enabled = Arc::new(AtomicBool::new(false));
        let attempts = Arc::new(AtomicUsize::new(0));
        let polls = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = {
            let enabled = enabled.clone();
            let attempts = attempts.clone();
            let polls = polls.clone();
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let mut stream = BufReader::new(stream);
                    let mut line = String::new();
                    stream.read_line(&mut line).await.unwrap();
                    assert_eq!(line.trim_end(), format!("POST {PAIRING_MESSENGER_PATH} HTTP/1.1"));
                    let mut length: usize = 0;
                    let mut authorized = false;
                    loop {
                        line.clear();
                        assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                        if line == "\r\n" {
                            break;
                        }
                        if let Some(value) = line.strip_prefix("Content-Length: ") {
                            length = value.trim().parse().unwrap();
                        }
                        authorized |= line.trim_end().eq_ignore_ascii_case("Authorization: Bearer fixture-binding");
                    }
                    assert!(authorized);
                    let mut bytes = vec![0; length];
                    stream.read_exact(&mut bytes).await.unwrap();
                    let body: Value = serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(body["kind"], "signal");
                    assert_eq!(body["identity"], "+15550000");
                    let decision = body.get("id").is_some();
                    if !decision {
                        polls.fetch_add(1, Ordering::SeqCst);
                    }
                    let (status, reply) = if !enabled.load(Ordering::SeqCst) {
                        (404, json!({ "error": "switch off" }))
                    } else if decision {
                        assert_eq!(body["id"], "request-a");
                        if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                            (502, json!({ "error": "transient" }))
                        } else {
                            (200, json!({ "status": "approved" }))
                        }
                    } else if attempts.load(Ordering::SeqCst) >= 2 {
                        (200, json!({ "requests": [] }))
                    } else {
                        (200, json!({ "requests": [{ "id": "request-a", "node_id": "node-a", "code": "123 456" }] }))
                    };
                    let reply = reply.to_string();
                    let response = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
                    stream.get_mut().write_all(response.as_bytes()).await.unwrap();
                }
            })
        };

        state::save_binding(&dir, &state::AccountBinding {
            username: "fixture-admin".into(), key: "fixture-binding".into(), identity: "+15550000".into(),
        }).unwrap();
        let config = Config {
            mode,
            account: "+15550000".into(),
            own_uuid: linked.then(|| "owner".into()),
            owner: Some(crate::gate::Owner { aci: "owner".into(), fingerprint: "fp-owner".into() }),
            binding: None,
            port,
            node: "fixture-node".into(),
            signal_cli: cli,
            signal_cli_args: vec![],
            signal_cli_env: vec![],
            signal_cli_version: "0.14.9".into(),
            vision: false,
            instance: None,
            user: None,
            delivery: Delivery::Messages,
        };
        let mut daemon = daemon_of(&dir, config);
        daemon.push_node_pairs().await;
        assert_eq!(polls.load(Ordering::SeqCst), 1);
        assert!(daemon.node_pair_prompts.is_empty());
        assert!(!log.exists());

        enabled.store(true, Ordering::SeqCst);
        if !linked {
            // Another device answers for the owner's account: the code is not sent to it.
            let changed = "fp-changed".to_string();
            let known = std::mem::replace(&mut daemon.config.owner.as_mut().unwrap().fingerprint, changed);
            daemon.push_node_pairs().await;
            assert!(daemon.node_pair_prompts.is_empty());
            assert!(!log.exists());
            daemon.config.owner.as_mut().unwrap().fingerprint = known;
        }
        daemon.push_node_pairs().await;
        daemon.push_node_pairs().await;
        let first = *daemon.node_pair_prompts.keys().next().unwrap();
        let messages = std::fs::read_to_string(&log).unwrap();
        assert_eq!(messages.lines().count(), 1);
        let sent: Value = serde_json::from_str(messages.lines().next().unwrap()).unwrap();
        assert!(sent["params"]["message"].as_str().unwrap().contains("123 456"));
        if linked {
            assert_eq!(sent["params"]["noteToSelf"], true);
        } else {
            assert_eq!(sent["params"]["recipient"], json!(["owner"]));
        }

        let own_author = if linked { "owner" } else { "bridge" };
        let now = now_ms();
        let react = |sender: &str, author: &str, target: u64| {
            let reaction = json!({ "emoji": "✅", "isRemove": false, "targetAuthorUuid": author, "targetSentTimestamp": target });
            let data = if linked {
                json!({ "syncMessage": { "sentMessage": { "destinationUuid": "owner", "reaction": reaction } } })
            } else {
                json!({ "dataMessage": { "reaction": reaction } })
            };
            let mut envelope = json!({ "sourceUuid": sender, "sourceDevice": 1, "timestamp": now });
            envelope.as_object_mut().unwrap().extend(data.as_object().unwrap().clone());
            json!({ "envelope": envelope })
        };
        daemon.on_signal(react("stranger", own_author, first)).await;
        daemon.on_signal(react("owner", "unrelated", first)).await;
        let mut wrong_conversation = react("owner", own_author, first);
        if linked {
            wrong_conversation["envelope"]["syncMessage"]["sentMessage"]["destinationUuid"] = json!("unrelated");
        } else {
            wrong_conversation["envelope"]["dataMessage"]["groupInfo"] = json!({});
        }
        daemon.on_signal(wrong_conversation).await;
        // A separate receipt timestamp for each event admitted by the owner gate.
        let mut unrelated = react("owner", own_author, first + 100);
        unrelated["envelope"]["timestamp"] = json!(now + 1);
        daemon.on_signal(unrelated).await;
        assert_eq!(attempts.load(Ordering::SeqCst), 0);
        let mut approve = react("owner", own_author, first);
        approve["envelope"]["timestamp"] = json!(now + 2);
        daemon.on_signal(approve).await;
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        daemon.push_node_pairs().await;
        let retry = *daemon.node_pair_prompts.keys().next().unwrap();
        assert_ne!(first, retry);
        assert_eq!(daemon.node_pair_prompts.len(), 1);

        for (index, target) in [first, retry, retry].into_iter().enumerate() {
            let mut event = react("owner", own_author, target);
            event["envelope"]["timestamp"] = json!(now + 3 + index as u64);
            daemon.on_signal(event).await;
        }
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        daemon.push_node_pairs().await;
        assert!(daemon.node_pair_prompts.is_empty());
        let messages = std::fs::read_to_string(&log).unwrap();
        assert_eq!(messages.matches("123 456").count(), 2);
        assert_eq!(messages.matches("Node pairing approved.").count(), 1);
        assert_eq!(messages.matches("Node pairing could not be approved.").count(), 1);
        daemon.signal.kill().await;
        server.abort();
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Budget: the stamps the journal's answer line needs are set by the call that sees the event
    /// (first Delta or tool call, turn end), so a stage is never later than its event.
    const STAMP_LAG_MS: u64 = 50;

    #[tokio::test]
    async fn the_timing_line_gets_first_output_and_turn_ended_from_the_events() {
        let dir = exclusive_dir();
        let mut daemon = fake_daemon(&dir, 1);
        let thread = || "t1".to_string();
        for first in [AgentEvent::Delta { thread: thread(), text: "hi".into() }, AgentEvent::ToolStarted { thread: thread(), item: "i".into(), command: None }] {
            let before = now_ms();
            daemon.timing = Some(Timing::new(5, before));
            daemon.time_event(&first);
            let first_at = daemon.timing.as_ref().unwrap().first_output_ms.expect("first output is stamped on the first event");
            assert!(first_at >= before && first_at - before <= STAMP_LAG_MS);
            daemon.time_event(&AgentEvent::Delta { thread: thread(), text: "more".into() });
            assert_eq!(daemon.timing.as_ref().unwrap().first_output_ms, Some(first_at), "later output does not move it");
            assert!(daemon.timing.as_ref().unwrap().answered_ms.is_none());
            daemon.time_event(&AgentEvent::TurnCompleted { thread: thread(), outcome: crate::bridge::TurnOutcome::Completed });
            let t = daemon.timing.clone().unwrap();
            assert!(t.answered_ms.unwrap() >= first_at);
            let line = timing::answered_line(&t, now_ms());
            assert!(line.contains("first output ") && line.contains("turn ended "), "{line}");
            daemon.timed_send(Some(1));
            assert!(daemon.timing.is_none(), "the line is written once the answer was acked");
        }
    }

    #[tokio::test]
    async fn automation_reports_push_once_and_respect_airgap_and_setting() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = exclusive_dir();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let first = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or_default().to_string();
                let body = if first.starts_with("GET /api/automations/reports?after=0 ") {
                    json!({
                        "reports": [{ "run_id": "run-old", "stamp_ms": 500, "text": "**Old**\nOld\nragon://automations/run-old" }],
                        "latest": 450,
                        "bootstrap_latest": 500
                    })
                } else if first.starts_with("GET /api/automations/reports?after=500 ") {
                    json!({
                        "reports": [{ "run_id": "run-2", "stamp_ms": 480, "cursor": 900, "text": "**Audit** (app)\nTwo issues\nragon://automations/run-2" }],
                        "latest": 900
                    })
                } else {
                    json!({ "reports": [], "latest": 900 })
                }
                .to_string();
                let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = stream.write_all(reply.as_bytes()).await;
            }
        });

        let mut daemon = fake_daemon(&dir, port);
        let state = dir.join("state");
        let log = dir.join("sent.log");

        // First look notes the newest place (500) without sending old reports.
        daemon.push_automation_reports().await;
        assert_eq!(daemon.automation_seen, Some(500));
        assert_eq!(Conversation::load(&state).automation_seen, Some(500));
        assert!(std::fs::read_to_string(&log).unwrap_or_default().is_empty());

        // Nothing leaves at `/airgapped on` or when `[chat] automation_report_to` excludes Signal.
        daemon.bridge.on_airgap(true, 1);
        daemon.push_automation_reports().await;
        assert_eq!(daemon.automation_seen, Some(500));
        daemon.bridge.on_airgap(false, 2);
        daemon.automation_reports = false;
        daemon.push_automation_reports().await;
        assert_eq!(daemon.automation_seen, Some(500));

        // Re-enabled at `/airgapped off`: sends `run-2` once and persists 900.
        daemon.automation_reports = true;
        daemon.push_automation_reports().await;
        daemon.push_automation_reports().await;
        assert_eq!(daemon.automation_seen, Some(900));
        assert_eq!(Conversation::load(&state).automation_seen, Some(900));
        let sent = std::fs::read_to_string(&log).unwrap_or_default();
        assert_eq!(sent.matches("ragon://automations/run-2").count(), 1, "{sent}");
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[tokio::test]
    async fn sync_notices_use_an_in_memory_generation_and_wait_while_airgapped() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = exclusive_dir();
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            for (path, body) in [
                ("/api/sync/notices?after=0", json!({
                    "latest": 5, "seq": 8, "generation": "first",
                    "notices": [{ "seq": 5, "text": "Earlier approval" }],
                })),
                ("/api/sync/notices?after=8&generation=first", json!({
                    "latest": 1, "seq": 10, "generation": "second",
                    "notices": [{ "seq": 1, "text": "Approval needed: Build" }],
                })),
                ("/api/sync/notices?after=10&generation=second", json!({
                    "latest": 1, "seq": 10, "generation": "second", "notices": [],
                })),
            ] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(stream.read_u8().await.unwrap());
                }
                let request = String::from_utf8(request).unwrap();
                assert!(request.starts_with(&format!("GET {path} ")));
                let body = body.to_string();
                let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                stream.write_all(reply.as_bytes()).await.unwrap();
            }
        });

        let mut daemon = fake_daemon(&dir, port);
        let log = dir.join("sent.log");
        daemon.push_sync_notices().await;
        assert_eq!(daemon.sync_seen, Some((Some("first".into()), 8)));
        assert!(std::fs::read_to_string(&log).unwrap_or_default().is_empty());

        mark_bound_owner_message(&mut daemon);
        daemon.bridge.on_airgap(true, 1);
        daemon.push_sync_notices().await;
        assert_eq!(daemon.sync_seen, Some((Some("first".into()), 8)));
        daemon.bridge.on_airgap(false, 2);
        daemon.push_sync_notices().await;
        daemon.push_sync_notices().await;
        assert_eq!(daemon.sync_seen, Some((Some("second".into()), 10)));
        assert_eq!(std::fs::read_to_string(&log).unwrap().matches("Approval needed: Build").count(), 1);
        server.await.unwrap();
        let proof = state::load_binding_answer(&daemon.state_dir, "gen");
        daemon.signal.kill().await;
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(proof, None, "a sync notice became the proof");
        assert_eq!(daemon.binding_answered_ms, None);
    }

    /// A stand-in for `ragon web`: every thread is off the air gap; `/ws` answers each request and
    /// hands turn and resume envelopes to the test. The second turn is refused, the third
    /// has no answer: the connection closes.
    async fn turn_envelopes() -> (u16, UnboundedReceiver<Value>) {
        use futures::{SinkExt, StreamExt};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_tungstenite::tungstenite::Message;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (turns, seen) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let turns = turns.clone();
                tokio::spawn(async move {
                    let mut peek = [0u8; 9];
                    let n = stream.peek(&mut peek).await.unwrap_or(0);
                    if peek[..n].starts_with(b"GET /api/") {
                        let mut buf = [0u8; 4096];
                        let n = stream.read(&mut buf).await.unwrap_or(0);
                        let line = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or_default().to_string();
                        let thread = line.split_whitespace().nth(1).and_then(|path| path.split_once("?thread=")).map(|(_, id)| id.to_string());
                        let body = json!({ "level": "off", "thread": thread, "files": [] }).to_string();
                        let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        let _ = stream.write_all(reply.as_bytes()).await;
                        return;
                    }
                    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                    let mut count = 0;
                    while let Some(Ok(Message::Text(text))) = socket.next().await {
                        let frame: Value = serde_json::from_str(text.as_str()).unwrap();
                        let (id, method) = (&frame["message"]["message"]["id"], frame["message"]["message"]["method"].as_str().unwrap_or_default());
                        count += u32::from(method == "turn/start");
                        let mut out = Vec::new();
                        let event = |payload: Value| json!({ "event": { "channel": "work://message", "payload": payload } });
                        match method {
                            "turn/start" if count == 2 => out.push(json!({ "answer": frame["call"], "error": "no" })),
                            _ => out.push(json!({ "answer": frame["call"], "result": {} })),
                        }
                        match (method, count) {
                            ("thread/start", _) => out.push(event(json!({ "id": id, "result": { "thread": { "id": "th-1" } } }))),
                            ("turn/start", 1) => {
                                out.push(event(json!({ "id": id, "result": { "turn": { "id": "tu-1" } } })));
                                out.push(event(json!({ "method": "turn/completed", "params": { "threadId": "th-1", "turn": { "id": "tu-1", "status": "completed" } } })));
                            }
                            ("turn/start", _) => {}
                            (_, _) if id.is_u64() => out.push(event(json!({ "id": id, "result": {} }))),
                            _ => {}
                        }
                        if matches!(method, "turn/start" | "thread/resume") {
                            let _ = turns.send(frame["message"].clone());
                        }
                        for value in out {
                            if socket.send(Message::Text(value.to_string().into())).await.is_err() {
                                return;
                            }
                        }
                        if count == 3 {
                            // The end of the connection reaches the daemon late, as on a loaded machine.
                            tokio::time::sleep(Duration::from_millis(600)).await;
                            return;
                        }
                    }
                });
            }
        });
        (port, seen)
    }

    /// Runs the daemon on what `ragon web` sends until a turn's envelope came, and a little longer.
    async fn next_turn(daemon: &mut Daemon, turns: &mut UnboundedReceiver<Value>) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let mut envelope = None;
        loop {
            assert!(tokio::time::Instant::now() < deadline, "no turn reached ragon web");
            let Some(agent) = daemon.agent.as_mut() else { return envelope.expect("a turn before the end") };
            match tokio::time::timeout(Duration::from_millis(300), agent.incoming.recv()).await {
                Ok(Some(incoming)) => daemon.on_incoming(incoming).await,
                Ok(None) => panic!("the reader ended without saying so"),
                Err(_) if envelope.is_some() => return envelope.unwrap(),
                Err(_) => {}
            }
            envelope = envelope.or_else(|| turns.try_recv().ok());
        }
    }

    async fn owners_turn(daemon: &mut Daemon, turns: &mut UnboundedReceiver<Value>, n: u64) -> Value {
        let message = json!({ "envelope": { "sourceUuid": "owner", "sourceDevice": 1, "timestamp": now_ms() + n, "dataMessage": { "message": "Sentinel words" } } });
        daemon.on_signal(message).await;
        next_turn(daemon, turns).await
    }

    #[tokio::test]
    async fn signal_resumes_a_saved_thread_without_requesting_its_history() {
        let dir = exclusive_dir();
        let (port, mut requests) = turn_envelopes().await;
        let mut daemon = fake_daemon(&dir, port);
        daemon.connect().await;
        daemon.carry_out_one(Action::ResumeThread("saved-thread".into())).await;
        let request = tokio::time::timeout(Duration::from_secs(5), requests.recv())
            .await
            .expect("resume request reached the web socket")
            .expect("web socket recorded the resume request");
        drop(daemon);
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(request["message"]["method"], "thread/resume");
        assert_eq!(request["message"]["params"], json!({ "threadId": "saved-thread", "excludeTurns": true }));
    }

    #[tokio::test]
    #[should_panic(expected = "the third turn received no WebSocket close frame")] // bug #7259
    async fn the_trace_fixture_closes_the_websocket_after_the_third_turn() {
        use futures::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        let (port, _turns) = turn_envelopes().await;
        let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (mut socket, _) = tokio_tungstenite::client_async(format!("ws://127.0.0.1:{port}/ws"), stream).await.unwrap();
        for call in 1..=3 {
            let frame = json!({ "call": call, "message": { "message": { "id": call, "method": "turn/start" } } });
            socket.send(Message::Text(frame.to_string().into())).await.unwrap();
        }
        let closed = tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(Ok(frame)) = socket.next().await {
                if matches!(frame, Message::Close(_)) {
                    return true;
                }
            }
            false
        }).await.expect("the trace fixture did not end after three turns");
        assert!(closed, "the third turn received no WebSocket close frame");
    }

    #[tokio::test]
    async fn an_accepted_message_is_one_trace_named_beside_the_turn_and_nothing_with_telemetry_off() {
        for on in [true, false] {
            let dir = exclusive_dir();
            let records = dir.join("t");
            let _writer = on.then(|| crate::telemetry_store::Store::start(&records));
            let (port, mut turns) = turn_envelopes().await;
            let mut daemon = fake_daemon(&dir, port);
            std::fs::write(dir.join("config.toml"), format!("[features]\ntelemetry = {on}\n")).unwrap();
            daemon.telemetry = Channel::new("signal", Some(dir.join("config.toml")));
            daemon.telemetry.set_dir(records.clone());
            daemon.connect().await;
            while daemon.agent.as_ref().is_some_and(|a| a.starting.is_some()) {
                let incoming = daemon.agent.as_mut().unwrap().incoming.recv().await.unwrap();
                daemon.on_incoming(incoming).await;
            }
            // Answered; refused by `ragon web`; the connection lost.
            let first = owners_turn(&mut daemon, &mut turns, 0).await;
            let mut envelopes = vec![first];
            for n in [1, 2] {
                // The next one starts a turn of its own: what the conversation makes of the refusal is
                // not this test's subject.
                daemon.bridge.on_agent(AgentEvent::TurnCompleted { thread: "th-1".to_string(), outcome: crate::bridge::TurnOutcome::Completed }, now_ms());
                envelopes.push(owners_turn(&mut daemon, &mut turns, n).await);
            }
            // The third turn ends with its connection, which may be later than its envelope.
            while let Some(agent) = daemon.agent.as_mut() {
                let incoming = tokio::time::timeout(Duration::from_secs(20), agent.incoming.recv()).await;
                let incoming = incoming.expect("the end of the connection").expect("the reader says that it ends");
                daemon.on_incoming(incoming).await;
            }
            for envelope in &envelopes {
                // The protocol's message is the same, on or off.
                let mut keys: Vec<&String> = envelope["message"].as_object().unwrap().keys().collect();
                keys.sort();
                assert_eq!(keys, ["id", "method", "params"]);
                assert_eq!(envelope["message"]["params"]["input"][0]["text"], "Sentinel words");
                assert_eq!(envelope.get("traceparent").is_some(), on);
            }
            if on {
                let mut spans: Vec<Value> = Vec::new();
                for _ in 0..250 {
                    spans = crate::telemetry_store::records(&records);
                    if spans.len() >= 6 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                assert_eq!(spans.len(), 6, "{spans:?}");
                for (envelope, outcome) in envelopes.iter().zip(["ok", "refused", "disconnected"]) {
                    let named = telemetry::TraceContext::parse(envelope["traceparent"].as_str().unwrap()).unwrap();
                    let of = |operation: &str| spans.iter().find(|s| s["trace_id"] == named.trace_id() && s["operation"] == operation).unwrap();
                    let (accept, forward) = (of("messenger.accept"), of("messenger.forward"));
                    assert_eq!((accept["component"].as_str(), forward["span_id"].as_str()), (Some("signal"), Some(named.span_id().as_str())));
                    assert_eq!((forward["parent_span_id"].clone(), accept.get("parent_span_id")), (accept["span_id"].clone(), None));
                    assert_eq!((accept["outcome"].as_str(), forward["outcome"].as_str()), (Some(outcome), Some(outcome)), "{spans:?}");
                    assert!(accept["duration_ns"].as_u64() > forward["duration_ns"].as_u64(), "{spans:?}");
                    assert!(accept.get("bytes").is_none() && accept.get("count").is_none());
                }
                assert!(!format!("{spans:?}").contains("Sentinel"));
            } else {
                assert!(!records.exists());
            }
            drop(daemon);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Bug #5397: a thread the agent's server refuses to open left its reason in the chat alone. It is
    /// in the bridge's log and status too, for the owner's thread and a group's, without anything that
    /// looks like a credential; the fallback for an older `ragon web` is no error.
    #[tokio::test]
    async fn a_refused_thread_leaves_its_reason_in_the_log() {
        let dir = std::env::temp_dir().join(format!("signal-refused-thread-{:032x}", rand::random::<u128>()));
        let mut daemon = fake_daemon(&dir, 1);
        let refusal = |id: u64, message: &str| Incoming::Message(json!({ "id": id, "error": { "code": -32600, "message": message } }));
        daemon.translator.expect(&json!(1), Pending::OpenThread);
        daemon.on_incoming(refusal(1, "thread/start.dynamicTools requires experimentalApi capability\nAuthorization: Bearer sk-ragon-hunter2hunter2hunter2")).await;
        let owners = daemon.last_error.take().expect("the owner's refused thread is not in the log");
        assert!(owners.starts_with("no thread was opened: thread/start.dynamicTools requires experimentalApi capability"), "{owners}");
        assert!(!owners.contains("hunter2") && !owners.contains('\n'), "{owners}");
        daemon.translator.expect(&json!(2), Pending::OpenGroupThread { group: "g1".to_string() });
        daemon.on_incoming(refusal(2, "the server is draining")).await;
        assert_eq!(daemon.last_error.take().as_deref(), Some("no thread was opened for a Signal group: the server is draining"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Bug #5397: the text of a refusal is the app-server's own and may name a private file or hold
    /// control characters. Log and status have a fixed sentence instead, for the owner and a group.
    #[tokio::test]
    async fn a_refusals_own_words_never_reach_the_log_or_the_status() {
        let dir = std::env::temp_dir().join(format!("signal-free-text-{:032x}", rand::random::<u128>()));
        let mut daemon = fake_daemon(&dir, 1);
        daemon.runtime_dir = Some(dir.join("run"));
        let refusal = |id: u64| Incoming::Message(json!({ "id": id, "error": { "code": -32600, "message": "cannot read \"divorce papers.pdf\"\u{1b}[2J\u{202e}\u{7}" } }));
        for (id, pending, said) in [(1, Pending::OpenThread, "no thread was opened"), (2, Pending::OpenGroupThread { group: "g1".to_string() }, "no thread was opened for a Signal group")] {
            daemon.translator.expect(&json!(id), pending);
            daemon.on_incoming(refusal(id)).await;
            assert_eq!(daemon.last_error.as_deref(), Some(format!("{said}: another reason, which this log leaves out").as_str()));
        }
        daemon.write_status(true);
        let status = std::fs::read_to_string(dir.join("run/status.json")).unwrap();
        assert!(status.contains("which this log leaves out") && !status.contains("divorce"), "{status}");
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// For [`web_with_role`]: takes the question and never answers it.
    const STALLED: &str = "stalled";
    /// For [`web_with_role`]: a single node that refuses a binding key and takes the device cookie.
    const COOKIE_ONLY: &str = "cookie only";

    /// A `ragon web` that answers `/api/node/role` with `role` and nothing else.
    async fn web_with_role(role: std::sync::Arc<std::sync::Mutex<&'static str>>) -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let role = *role.lock().unwrap();
                tokio::spawn(async move {
                    let mut request = vec![0u8; 4096];
                    let read = stream.read(&mut request).await.unwrap_or(0);
                    let asked = String::from_utf8_lossy(&request[..read]);
                    let (status, body) = match role {
                        _ if !asked.starts_with("GET /api/node/role ") => (404, "{}"),
                        STALLED => std::future::pending().await,
                        COOKIE_ONLY if !asked.contains("ragon_device=test") => (401, "{}"),
                        COOKIE_ONLY => (200, r#"{"role":"single"}"#),
                        role => (200, role),
                    };
                    let _ = stream.write_all(format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
                });
            }
        });
        port
    }

    /// The daemon of `dir` on `port`, reading the role from `homes` and `ragon web` twice a second.
    fn serve_with_role(dir: &std::path::Path, port: u16, homes: Vec<PathBuf>) -> tokio::task::JoinHandle<Result<(), Stop>> {
        let state = dir.join("state");
        std::fs::create_dir_all(&state).unwrap();
        let config = json!({
            "mode": "dedicated", "account": "+15550000", "ownUuid": "bridge", "port": port, "node": "test-node", "instance": "work",
            "signalCli": crate::test_support::python(), "signalCliArgs": crate::test_support::fixture(None, &[], true), "signalCliVersion": "0.14.9",
        });
        Config::from_json(&config).unwrap().save(&state).unwrap();
        state::save_cookie(&state, "ragon_device=test").unwrap();
        let runtime = dir.join("run");
        tokio::spawn(async move {
            serve_inner(&state, Some(&runtime), None, RoleCheck { homes: &homes, every: Duration::from_millis(500) }).await
        })
    }

    async fn until_status(dir: &std::path::Path, wanted: impl Fn(&Value) -> bool) {
        let mut status = Value::Null;
        for _ in 0..300 {
            if let Ok(text) = std::fs::read_to_string(dir.join("run/status.json")) {
                status = serde_json::from_str(&text).unwrap();
                if wanted(&status) {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the status stays {status}");
    }

    const ELSEWHERE: &str = "Phone bridges run only on the primary node, node-7c1e0c7a; run `ragon signal setup --name work` there.";

    fn refused(status: &Value) -> bool {
        status["running"] == false && status["lastError"] == ELSEWHERE
    }

    /// BRIDGES_ON_PRIMARY §2.2 and T6: the role is read again while the bridge waits and while it runs.
    #[tokio::test]
    async fn the_bridge_starts_once_its_node_is_no_secondary_and_ends_once_it_is() {
        const SECONDARY: &str = r#"{"role":"secondary","primary_id":"node-7c1e0c7a"}"#;
        let dir = exclusive_dir();
        let role = std::sync::Arc::new(std::sync::Mutex::new(SECONDARY));
        let daemon = serve_with_role(&dir, web_with_role(role.clone()).await, vec![]);
        until_status(&dir, refused).await;
        *role.lock().unwrap() = r#"{"role":"primary"}"#;
        until_status(&dir, |status| status["running"] == true).await;
        *role.lock().unwrap() = SECONDARY;
        until_status(&dir, refused).await;
        assert!(!daemon.is_finished());
        daemon.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_home_that_names_a_primary_is_enough_and_no_answer_is_waited_for() {
        let dir = exclusive_dir();
        let home = dir.join("home");
        std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
        std::fs::write(home.join(".config/dreamference/node-advertise.json"), r#"{"primary":"7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"}"#).unwrap();
        let single = std::sync::Arc::new(std::sync::Mutex::new(r#"{"role":"single"}"#));
        let daemon = serve_with_role(&dir, web_with_role(single).await, vec![home]);
        until_status(&dir, refused).await;
        daemon.abort();
        let _ = std::fs::remove_dir_all(dir.join("run"));

        // `ragon web` is not up yet: that is no secondary, and no reason to connect either.
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
        let daemon = serve_with_role(&dir, closed, vec![]);
        until_status(&dir, |status| status["running"] == false && status["lastError"].as_str().is_some_and(|why| why.contains("ragon web is not answering"))).await;
        assert!(!daemon.is_finished());
        daemon.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The sentence names the primary as it advertises itself, which `ragon web` finds, also when the
    /// role itself was read from a home; anything that is no plain name gives the short id.
    #[tokio::test]
    async fn the_waiting_bridge_names_the_primary_by_its_advertised_name() {
        let named = r#"{"role":"secondary","primary_id":"node-7c1e0c7a","primary_name":"Kitchen box"}"#;
        let other = r#"{"role":"secondary","primary_id":"node-11111111","primary_name":"Kitchen box"}"#;
        let address = r#"{"role":"secondary","primary_id":"node-7c1e0c7a","primary_name":"box.example`\n"}"#;
        for (role, from_home, name) in [(named, false, "Kitchen box"), (named, true, "Kitchen box"), (other, true, "node-7c1e0c7a"), (address, false, "node-7c1e0c7a"), (address, true, "node-7c1e0c7a")] {
            let dir = exclusive_dir();
            let home = dir.join("home");
            std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
            std::fs::write(home.join(".config/dreamference/node-advertise.json"), r#"{"primary":"7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"}"#).unwrap();
            let port = web_with_role(std::sync::Arc::new(std::sync::Mutex::new(role))).await;
            let daemon = serve_with_role(&dir, port, if from_home { vec![home] } else { vec![] });
            let line = format!("Phone bridges run only on the primary node, {name}; run `ragon signal setup --name work` there.");
            until_status(&dir, |status| status["running"] == false && status["lastError"] == line.as_str()).await;
            daemon.abort();
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A `ragon web` that takes the question for the role and never answers holds up nothing of a
    /// bridge that runs: its status goes on.
    #[tokio::test]
    async fn a_running_bridge_goes_on_while_the_question_for_the_role_is_not_answered() {
        let dir = exclusive_dir();
        let role = std::sync::Arc::new(std::sync::Mutex::new(r#"{"role":"single"}"#));
        let daemon = serve_with_role(&dir, web_with_role(role.clone()).await, vec![]);
        until_status(&dir, |status| status["running"] == true).await;
        *role.lock().unwrap() = STALLED;
        let stalled = now_ms();
        // The status is written every 5 s, and the role asked twice a second.
        until_status(&dir, |status| status["running"] == true && status["updatedMs"].as_u64() > Some(stalled + 1_500)).await;
        daemon.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stand-in signal-cli that lives as long as its connection to the returned listener.
    async fn signal_cli_on_a_line(state: &std::path::Path) -> tokio::net::TcpListener {
        let line = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let code = "import socket, sys\nsocket.create_connection(('127.0.0.1', int(sys.argv[1]))).recv(1)";
        let mut config = Config::load(state).unwrap();
        config.signal_cli_args = vec!["-c".into(), code.into(), line.local_addr().unwrap().port().to_string()];
        config.save(state).unwrap();
        line
    }

    /// BRIDGES_ON_PRIMARY §2.2: a running bridge ends its connection to Signal once its node is a
    /// secondary, also while `ragon web` holds another of its questions open: the first ones after
    /// signal-cli has started, or a later one.
    #[tokio::test]
    async fn a_bridge_whose_web_holds_a_question_still_ends_once_its_node_is_a_secondary() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        const AIRGAP: &str = "GET /api/airgapped ";
        const SETTINGS: &str = "GET /api/chat/settings ";
        for (held, answered_before) in [(AIRGAP, 0), (SETTINGS, 0), (AIRGAP, 2)] {
            let dir = exclusive_dir();
            let secondary = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let (holds, mut holding) = tokio::sync::mpsc::unbounded_channel();
            let paired = secondary.clone();
            let web = tokio::spawn(async move {
                let (mut asked, mut open) = (0, Vec::new());
                while let Ok((mut stream, _)) = listener.accept().await {
                    let mut request = vec![0u8; 4096];
                    let read = stream.read(&mut request).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&request[..read]);
                    if request.starts_with(held) {
                        asked += 1;
                        if asked > answered_before {
                            open.push(stream);
                            let _ = holds.send(());
                            continue;
                        }
                    }
                    let (status, body) = match paired.load(std::sync::atomic::Ordering::Relaxed) {
                        true if request.starts_with("GET /api/node/role ") => (200, r#"{"role":"secondary","primary_id":"node-7c1e0c7a"}"#),
                        false if request.starts_with("GET /api/node/role ") => (200, r#"{"role":"single"}"#),
                        _ if request.starts_with(AIRGAP) => (200, r#"{"level":"off"}"#),
                        _ => (404, "{}"),
                    };
                    let _ = stream.write_all(format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
                }
            });
            let case = format!("{held}held after {answered_before}");
            // Only its folder's configuration is wanted of this one: it is replaced before it starts.
            serve_with_role(&dir, port, vec![]).abort();
            let line = signal_cli_on_a_line(&dir.join("state")).await;
            let (state, runtime) = (dir.join("state"), dir.join("run"));
            let daemon = tokio::spawn(async move {
                serve_inner(&state, Some(&runtime), None, RoleCheck { homes: &[], every: Duration::from_millis(500) }).await
            });
            let bounded = Duration::from_secs(20);
            let (mut signal_cli, _) = tokio::time::timeout(bounded, line.accept()).await.unwrap_or_else(|_| panic!("{case}: signal-cli never started")).unwrap();
            tokio::time::timeout(bounded, holding.recv()).await.unwrap_or_else(|_| panic!("{case}: never asked"));

            secondary.store(true, std::sync::atomic::Ordering::Relaxed);
            // The end of its process closes the line, with or without an error.
            let ended = tokio::time::timeout(bounded, signal_cli.read(&mut [0u8; 1])).await;
            assert!(ended.is_ok(), "{case}: the secondary stays connected to Signal");
            until_status(&dir, refused).await;
            assert!(!daemon.is_finished(), "{case}: it waits, so its unit does not start it again and again");
            daemon.abort();
            web.abort();
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A node whose binding key is refused answers with its old device cookie (`Daemon::connect`), so
    /// the role is asked with that cookie too.
    #[tokio::test]
    async fn the_role_is_asked_with_the_device_cookie_when_the_binding_key_is_refused() {
        let dir = exclusive_dir();
        let role = std::sync::Arc::new(std::sync::Mutex::new(COOKIE_ONLY));
        std::fs::create_dir_all(dir.join("state")).unwrap();
        let binding = state::AccountBinding { username: "alice".into(), key: "sk-ragon-old".into(), identity: "+15550000".into() };
        state::save_binding(&dir.join("state"), &binding).unwrap();
        let daemon = serve_with_role(&dir, web_with_role(role).await, vec![]);
        until_status(&dir, |status| status["running"] == true).await;
        daemon.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Bug #6864: an answer that fails, or never starts, left its reason in the chat alone. An answer
    /// the owner stopped is no failure.
    #[tokio::test]
    async fn a_failed_answer_leaves_its_reason_in_the_log() {
        let dir = std::env::temp_dir().join(format!("signal-failed-answer-{:032x}", rand::random::<u128>()));
        let mut daemon = fake_daemon(&dir, 1);
        let ended = |turn: Value| Incoming::Message(json!({ "method": "turn/completed", "params": { "threadId": "t1", "turn": turn } }));
        daemon.on_incoming(ended(json!({ "status": "interrupted" }))).await;
        daemon.on_incoming(ended(json!({ "status": "completed" }))).await;
        assert_eq!(daemon.last_error, None);
        daemon.on_incoming(ended(json!({ "status": "failed", "error": { "message": "the model server is down\nAuthorization: Bearer sk-ragon-hunter2hunter2hunter2" } }))).await;
        let failed = daemon.last_error.take().expect("the failed answer is not in the log");
        assert_eq!(failed, "the answer failed: another reason, which this log leaves out");
        daemon.translator.expect(&json!(1), Pending::StartTurn { thread: "t1".to_string() });
        daemon.on_incoming(Incoming::Message(json!({ "id": 1, "error": { "code": -32600, "message": "the server is draining" } }))).await;
        assert_eq!(daemon.last_error.take().as_deref(), Some("the answer failed: the server is draining"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What `ragon web`, a server behind it and signal-cli say when they refuse may quote the message:
    /// neither the log nor the status has it, for the owner's chat and a group's (tracker #6864).
    #[tokio::test]
    async fn no_service_writes_its_own_words_into_the_log_or_the_status() {
        let dir = std::env::temp_dir().join(format!("signal-echo-{:032x}", rand::random::<u128>()));
        let mut config = fake_daemon(&dir, 1).config.clone();
        // A signal-cli that refuses every message and quotes it.
        let refuses = "import json, sys\nfor line in sys.stdin:\n    call = json.loads(line)\n    print(json.dumps({'jsonrpc': '2.0', 'id': call['id'], 'error': {'code': -1, 'message': 'refused: ' + json.dumps(call['params'])}}), flush=True)\n";
        config.signal_cli_args = vec!["-c".into(), refuses.into()];
        let mut daemon = daemon_of(&dir.join("state"), config);
        daemon.runtime_dir = Some(dir.join("run"));
        let words = "my divorce papers";
        let mut said = vec![];
        daemon.on_incoming(Incoming::Answer { call: 7, error: Some(format!("not allowed: {words}")) }).await;
        said.push(daemon.last_error.clone().unwrap());
        daemon.send_text(&Styled::plain(words)).await;
        said.push(daemon.last_error.clone().unwrap());
        daemon.write_status(true);
        let status = std::fs::read_to_string(dir.join("run/status.json")).unwrap();
        daemon.send_group_part("g1", &Styled::plain(words), None).await;
        said.push(daemon.last_error.clone().unwrap());
        let question = strangers::Question { text: "a question".to_string(), sender: "stranger".to_string(), stamp: 1 };
        daemon.on_answered(Ok(Answered { group: "g1".to_string(), question, result: Err(agent::NoAnswer::Failed(words.to_string())) })).await;
        said.push(daemon.last_error.clone().unwrap());
        daemon.signal.kill().await;
        let _ = std::fs::remove_dir_all(&dir);
        for (line, what) in said.iter().zip(["ragon web refused a message", "could not send to Signal", "could not send to a Signal group", "a question in a Signal group got no answer"]) {
            assert!(line.starts_with(&format!("{what}: ")), "{line}");
            assert!(!line.contains("divorce"), "{line}");
        }
        assert!(status.contains("could not send to Signal") && !status.contains("divorce"), "{status}");
    }

    #[tokio::test]
    async fn dropped_notifications_are_told_to_the_owner_once_and_counted_in_the_status() {
        let dir = exclusive_dir();
        let log = dir.join("sent.log");
        let sent = || std::fs::read_to_string(&log).unwrap_or_default().matches("Some incoming messages were dropped").count();
        let mut daemon = fake_daemon(&dir, 1);
        daemon.runtime_dir = Some(dir.join("run"));
        let status = || -> Value { serde_json::from_str(&std::fs::read_to_string(dir.join("run/status.json")).unwrap()).unwrap() };

        // Nothing dropped: no notice, and the status says 0.
        daemon.tell_drops().await;
        daemon.write_status(true);
        assert_eq!((sent(), status()["notificationsDropped"].clone()), (0, json!(0)));

        // Drops: told once however often the tick runs, and the count is in the status.
        mark_bound_owner_message(&mut daemon);
        daemon.signal.dropped.store(5, std::sync::atomic::Ordering::Relaxed);
        daemon.tell_drops().await;
        daemon.tell_drops().await;
        daemon.write_status(true);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(sent(), 1, "told exactly once");
        assert_eq!(status()["notificationsDropped"], json!(5));
        assert!(daemon.last_error.as_deref().is_some_and(|e| e.contains("5 incoming")));

        // At /airgapped on the bridge sends nothing (the status still carries the count).
        let mut sealed = fake_daemon(&dir.join("sealed"), 1);
        sealed.bridge.on_airgap(true, 1);
        sealed.signal.dropped.store(3, std::sync::atomic::Ordering::Relaxed);
        sealed.tell_drops().await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!sealed.drops_told, "not marked as told");
        assert_eq!(std::fs::read_to_string(dir.join("sealed/sent.log")).unwrap_or_default().matches("Some incoming messages were dropped").count(), 0);
        let proof = state::load_binding_answer(&daemon.state_dir, "gen");
        daemon.signal.kill().await;
        sealed.signal.kill().await;
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(proof, None, "a dropped-message warning became the proof");
        assert_eq!(daemon.binding_answered_ms, None);
    }

    /// The first air-gap answer releases the held group tags, and each is checked again then
    /// (GR7): a sender who is no longer named, a group no longer allowed and a tag older than a day
    /// start nothing; a named sender's fresh tag asks `ragon web` for the group's thread.
    #[tokio::test]
    async fn a_held_group_tag_is_replayed_only_for_a_sender_still_authorized_and_fresh() {
        use futures::StreamExt;
        use tokio::io::AsyncWriteExt;

        let dir = exclusive_dir();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let recorded = asked.clone();
        // `ragon web` stand-in: the air-gap level over HTTP, and the bridge's socket, whose requests it records.
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut peek = [0u8; 24];
                let read = stream.peek(&mut peek).await.unwrap_or(0);
                if peek[..read].starts_with(b"GET /api/airgapped") {
                    let mut buf = [0u8; 2048];
                    let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
                    let body = json!({ "level": "off" }).to_string();
                    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = stream.write_all(reply.as_bytes()).await;
                    continue;
                }
                let recorded = recorded.clone();
                tokio::spawn(async move {
                    let Ok(mut socket) = tokio_tungstenite::accept_async(stream).await else { return };
                    while let Some(Ok(frame)) = socket.next().await {
                        if let Ok(text) = frame.to_text()
                            && let Ok(value) = serde_json::from_str::<Value>(text)
                            && let Some(method) = value.pointer("/message/message/method").and_then(Value::as_str)
                        {
                            recorded.lock().unwrap().push(method.to_string());
                        }
                    }
                });
            }
        });
        let mut daemon = fake_daemon(&dir, port);
        daemon.config.mode = Mode::Linked { own_device: 2 };
        daemon.config.own_uuid = Some("own".to_string());
        let state = daemon.state_dir.clone();
        for room in ["named", "removed", "stale"] {
            groups::Groups::apply(&state, &groups::Change::Allow { group: room, name: "Group" }).unwrap();
        }
        groups::Groups::apply(&state, &groups::Change::AddMember { group: "named", user: "friend" }).unwrap();
        groups::Groups::apply(&state, &groups::Change::AddMember { group: "stale", user: "friend" }).unwrap();
        let (now, held) = (now_ms(), |group: &str, sender: &str, timestamp: u64| Held::Tagged { group: group.into(), sender: sender.into(), role: groups::Role::Member, text: "question".into(), timestamp });
        // One tag per round, so each effect shows alone. "removed": the sender was named when the tag
        // was held and is not now; "gone": the group is no longer allowed.
        let cases = [
            ("removed", "ex-member", now, 0),
            ("stale", "friend", now - crate::gate::STALE_MS - 1, 0),
            ("gone", "own", now, 0),
            ("named", "friend", now, 1),
        ];
        for (room, sender, timestamp, requests) in cases {
            let (connection, incoming) = Connection::open(port, "ragon_device=test").await.unwrap();
            daemon.agent = Some(Agent { connection, incoming, starting: None });
            daemon.airgap_known = false;
            daemon.held = vec![held(room, sender, timestamp)];
            asked.lock().unwrap().clear();
            daemon.poll_airgap().await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(daemon.airgap_known && daemon.held.is_empty(), "{room}: the held message was released once");
            let methods = asked.lock().unwrap().clone();
            assert_eq!(methods.iter().filter(|m| *m == "thread/start").count(), requests, "{room}: {methods:?}");
            assert!(methods.iter().all(|m| m == "thread/start"), "{room}: nothing else went to the app-server: {methods:?}");
            daemon.group_turns.reset();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_reader_discard_keeps_the_owners_held_attachments_and_deletes_the_rest() {
        let dir = exclusive_dir();
        let held = HeldSet::default();
        held.hold(["held.png".to_string()]);
        for name in ["held.png", "other.png"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        // serve()'s own discard, driven by the reader on a stand-in signal-cli: an edit of a Note to Self
        // photo's caption is noise and names the held file and a file nobody holds.
        let line = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"x","timestamp":5,"editMessage":{"dataMessage":{"message":"e"},"attachments":[{"id":"held.png","contentType":"image/png"},{"id":"other.png","contentType":"image/png"}]}}}}"#;
        let launch = Launch { program: "sh".into(), args: vec!["-c".to_string(), format!("echo '{line}'\nsleep 5")], env: vec![] };
        let (cli, _rx) = SignalCli::spawn_filtered(&launch, None, 8, crate::rpc::QUEUE_BYTES, Some(discarder(dir.clone(), held.clone()))).unwrap();
        for _ in 0..60 {
            if !dir.join("other.png").exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!dir.join("other.png").exists(), "the reader dropped the notification and its file went");
        assert!(dir.join("held.png").exists(), "the owner's held file survives a reader discard");
        // Once uploaded it is no longer held, and the same discard takes it.
        held.release("held.png");
        discarder(dir.clone(), held)(&["held.png".to_string()]);
        assert!(!dir.join("held.png").exists());
        cli.kill().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_held_id_survives_the_discard_reader_discard_builds() {
        let dir = exclusive_dir();
        let att = dir.join("signal-cli").join("attachments");
        std::fs::create_dir_all(&att).unwrap();
        for name in ["held.png", "other.png"] {
            std::fs::write(att.join(name), b"x").unwrap();
        }
        let (held, discard) = reader_discard(&dir);
        held.hold(["held.png".to_string()]);
        discard(&["held.png".to_string(), "other.png".to_string()]);
        assert!(att.join("held.png").exists(), "the held id survives the helper's own discard");
        assert!(!att.join("other.png").exists(), "an unheld id is deleted by it");
        held.release("held.png");
        discard(&["held.png".to_string()]);
        assert!(!att.join("held.png").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_daemons_held_set_is_the_one_the_readers_discard_checks() {
        // serve() builds the discard from the same set the daemon holds attachments in.
        let dir = exclusive_dir();
        let daemon = fake_daemon(&dir, 1);
        std::fs::create_dir_all(daemon.attachments_dir()).unwrap();
        std::fs::write(daemon.attachments_dir().join("held.png"), b"x").unwrap();
        daemon.held_attachments.hold(["held.png".to_string()]);
        discarder(daemon.attachments_dir(), daemon.held_attachments.clone())(&["held.png".to_string()]);
        assert!(daemon.attachments_dir().join("held.png").exists());
        daemon.forget(&["held.png".to_string()]);
        assert!(daemon.attachments_dir().join("held.png").exists(), "forget() skips a held file too");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn start_daemon_gives_the_daemon_the_set_the_readers_discard_checks() {
        // The function serve() calls: its reader drops an edit's notification naming a file the
        // daemon holds and one nobody holds; only the unheld file goes.
        let dir = exclusive_dir();
        let att = dir.join("signal-cli").join("attachments");
        std::fs::create_dir_all(&att).unwrap();
        for name in ["held.png", "other.png"] {
            std::fs::write(att.join(name), b"x").unwrap();
        }
        let line = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"x","timestamp":5,"editMessage":{"dataMessage":{"message":"e"},"attachments":[{"id":"held.png","contentType":"image/png"},{"id":"other.png","contentType":"image/png"}]}}}}"#;
        let launch = Launch { program: "sh".into(), args: vec!["-c".to_string(), format!("sleep 1; echo '{line}'\nsleep 5")], env: vec![] };
        let config = Config {
            mode: Mode::Dedicated,
            account: "+15550000".to_string(),
            own_uuid: Some("bridge".to_string()),
            owner: Some(crate::gate::Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() }),
            binding: None,
            port: 1,
            node: "test-node".to_string(),
            signal_cli: "sh".into(),
            signal_cli_args: Vec::new(),
            signal_cli_env: vec![],
            signal_cli_version: "0.14.9".to_string(),
            vision: false,
            instance: None,
            user: None,
            delivery: crate::bridge::Delivery::Messages,
        };
        let (conversation_out, _rx) = tokio::sync::watch::channel(None);
        let conversation = Conversation::load(&dir);
        let (daemon, _messages) = start_daemon(DaemonStart { state_dir: &dir, runtime_dir: None, config, cookie: "ragon_device=test".to_string(), fallback_cookie: None, binding_generation: None, conversation_out, launch: &launch, group_filter: None, conversation: &conversation }).unwrap_or_else(|_| panic!("start_daemon"));
        // Held before the reader's line arrives (the stand-in waits a second first).
        daemon.held_attachments.hold(["held.png".to_string()]);
        for _ in 0..100 {
            if !att.join("other.png").exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!att.join("other.png").exists(), "the reader discarded the unheld file (a reader with no discard fails here)");
        assert!(att.join("held.png").exists(), "the daemon's held file survives the reader's discard");
        daemon.signal.kill().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn group_reply_during_pending_command_approval_is_ignored_and_expires_declined() {
        use futures::{SinkExt, StreamExt};
        use std::os::unix::fs::PermissionsExt;
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_tungstenite::tungstenite::Message;

        fn real_ragon_binary() -> Option<PathBuf> {
            if let Some(explicit) = std::env::var_os("RAGON_TEST_BIN") {
                let path = PathBuf::from(explicit);
                assert!(path.is_file(), "RAGON_TEST_BIN is not a file: {}", path.display());
                return Some(path);
            }
            let exe = std::env::current_exe().expect("current test executable");
            let profile_dir = exe
                .parent()
                .and_then(Path::parent)
                .expect("cargo test binary under <target>/<profile>/deps");
            let suffix = std::env::consts::EXE_SUFFIX;
            for stem in ["ragon", "codex"] {
                let candidate = profile_dir.join(format!("{stem}{suffix}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            // A release-gate run (`RAGON_RELEASE_GATE=1`) must have one: fail, never report ok unrun.
            let gate = std::env::var("RAGON_RELEASE_GATE").is_ok_and(|v| v == "1");
            assert!(!gate, "RAGON_RELEASE_GATE=1 but there is no built ragon beside the tests and no RAGON_TEST_BIN: this test would run nothing");
            eprintln!("skipped: no built ragon beside the tests and no RAGON_TEST_BIN");
            None
        }

        async fn read_http_request(stream: &mut tokio::net::TcpStream) -> (String, Vec<u8>) {
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = stream.read(&mut buf).await.unwrap_or(0);
                raw.extend_from_slice(&buf[..n]);
                if let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&raw[..end]).into_owned();
                    let len = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    if n == 0 || raw.len() >= end + 4 + len {
                        let body_end = (end + 4 + len).min(raw.len());
                        return (head, raw[end + 4..body_end].to_vec());
                    }
                } else if n == 0 {
                    return (String::from_utf8_lossy(&raw).into_owned(), Vec::new());
                }
            }
        }

        async fn start_model_fixture(command: String, reply_text: &'static str) -> u16 {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let command = command.clone();
                    tokio::spawn(async move {
                        let (head, body) = read_http_request(&mut stream).await;
                        let first = head.lines().next().unwrap_or_default();
                        if first.starts_with("GET /v1/models ") {
                            let payload = json!({
                                "object": "list",
                                "data": [{
                                    "id": "stub-model",
                                    "object": "model",
                                    "owned_by": "ci",
                                    "max_model_len": 32768
                                }]
                            })
                            .to_string();
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                                payload.len()
                            );
                            let _ = stream.write_all(resp.as_bytes()).await;
                            return;
                        }
                        if !first.starts_with("POST /v1/responses ") {
                            let _ = stream
                                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                                .await;
                            return;
                        }
                        let req: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                        let has_output = req
                            .get("input")
                            .and_then(Value::as_array)
                            .is_some_and(|items| {
                                items.iter().any(|item| {
                                    item.get("type")
                                        .and_then(Value::as_str)
                                        .is_some_and(|t| t.ends_with("call_output"))
                                        && item.get("call_id").and_then(Value::as_str) == Some("call-sig-group")
                                })
                            });
                        let usage = json!({
                            "input_tokens": 1,
                            "input_tokens_details": null,
                            "output_tokens": 1,
                            "output_tokens_details": null,
                            "total_tokens": 2
                        });
                        let mut events = vec![json!({
                            "type": "response.created",
                            "response": { "id": "resp-sig-1" }
                        })];
                        if !has_output {
                            let tool_names: Vec<&str> = req
                                .get("tools")
                                .and_then(Value::as_array)
                                .map(|tools| {
                                    tools
                                        .iter()
                                        .filter_map(|t| t.get("name").and_then(Value::as_str))
                                        .collect()
                                })
                                .unwrap_or_default();
                            let (tool_name, args) = if tool_names.contains(&"exec_command") {
                                (
                                    "exec_command",
                                    json!({
                                        "cmd": command,
                                        "sandbox_permissions": "require_escalated",
                                        "justification": "verify Signal group approval refusal"
                                    }),
                                )
                            } else {
                                (
                                    "shell_command",
                                    json!({
                                        "command": command,
                                        "sandbox_permissions": "require_escalated",
                                        "justification": "verify Signal group approval refusal"
                                    }),
                                )
                            };
                            events.push(json!({
                                "type": "response.output_item.done",
                                "item": {
                                    "type": "function_call",
                                    "id": "fc-sig-1",
                                    "call_id": "call-sig-group",
                                    "name": tool_name,
                                    "arguments": args.to_string()
                                }
                            }));
                        } else {
                            events.push(json!({
                                "type": "response.output_item.added",
                                "item": {
                                    "type": "message",
                                    "role": "assistant",
                                    "id": "msg-sig-1",
                                    "content": []
                                }
                            }));
                            events.push(json!({
                                "type": "response.output_text.delta",
                                "item_id": "msg-sig-1",
                                "delta": reply_text
                            }));
                            events.push(json!({
                                "type": "response.output_item.done",
                                "item": {
                                    "type": "message",
                                    "role": "assistant",
                                    "id": "msg-sig-1",
                                    "content": [{ "type": "output_text", "text": reply_text }]
                                }
                            }));
                        }
                        events.push(json!({
                            "type": "response.completed",
                            "response": { "id": "resp-sig-1", "usage": usage }
                        }));
                        let sse: String = events
                            .into_iter()
                            .map(|ev| format!("event: {}\ndata: {}\n\n", ev["type"].as_str().unwrap(), ev))
                            .collect();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                            sse.len()
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                    });
                }
            });
            port
        }

        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let dir = std::env::temp_dir().join(format!("ragon-signal-group-approval-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _cleanup = Cleanup(dir.clone());
        let state = dir.join("state");
        std::fs::create_dir_all(state.join("signal-cli")).unwrap();
        let work_dir = dir.join("work");
        std::fs::create_dir_all(&work_dir).unwrap();
        let user_home = dir.join("user-home");
        let codex_home = dir.join("codex-home");
        let runtime_dir = dir.join("runtime");
        std::fs::create_dir_all(&user_home).unwrap();
        std::fs::create_dir_all(&codex_home).unwrap();
        std::fs::create_dir_all(&runtime_dir).unwrap();
        std::fs::set_permissions(&runtime_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

        let group_marker = dir.join("group-approved-marker.txt");
        let model_port = start_model_fixture(
            format!("touch {}", group_marker.display()),
            "SIGNAL_TURN_AFTER_EXPIRY_DECLINE",
        )
        .await;

        let socket_path = runtime_dir.join("app-server.sock");
        // The release build names the ragon it built (RAGON_TEST_BIN); a tree that only builds the
        // bridge crates has none beside its tests.
        let Some(ragon_bin) = real_ragon_binary() else {
            return;
        };
        let mut app_child = tokio::process::Command::new(&ragon_bin)
            .args([
                "-c",
                "features.code_mode_host=true",
                "-c",
                "feedback.enabled=false",
                "-c",
                "features.realtime_conversation=false",
                "app-server",
                "--listen",
                &format!("unix://{}", socket_path.display()),
            ])
            .env("HOME", &user_home)
            .env("CODEX_HOME", &codex_home)
            .env("XDG_RUNTIME_DIR", &runtime_dir)
            .env("DREAMFERENCE_VLLM_HOST", format!("http://127.0.0.1:{model_port}"))
            .env("DREAMFERENCE_RAGON_GMAIL", "0")
            .env("DREAMFERENCE_RAGON_CODE_TOOLS", "0")
            .env("DREAMFERENCE_RAGON_DOCS", "0")
            .env("RUST_LOG", "warn")
            // Set for Codex's own tests; under it the launcher leaves the model's address alone.
            .env_remove("RAGON_UPSTREAM_TESTS")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn real ragon app-server");

        let start_deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            if tokio::net::UnixStream::connect(&socket_path).await.is_ok() {
                break;
            }
            if let Ok(Some(status)) = app_child.try_wait() {
                panic!("ragon app-server exited early: {status}");
            }
            assert!(tokio::time::Instant::now() < start_deadline, "ragon app-server did not listen in time");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        let requests_seen: Arc<Mutex<Vec<(Value, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let responses_seen: Arc<Mutex<Vec<(Value, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let requests_tap = requests_seen.clone();
        let responses_tap = responses_seen.clone();
        let relay_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = relay_listener.local_addr().unwrap().port();
        let socket_for_relay = socket_path.clone();
        let work_for_relay = work_dir.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = relay_listener.accept().await {
                let socket_path = socket_for_relay.clone();
                let work_dir = work_for_relay.clone();
                let requests_tap = requests_tap.clone();
                let responses_tap = responses_tap.clone();
                tokio::spawn(async move {
                    let mut peek = [0u8; 32];
                    let n = stream.peek(&mut peek).await.unwrap_or(0);
                    if peek[..n].starts_with(b"GET /api/") {
                        let mut stream = stream;
                        let (head, _) = read_http_request(&mut stream).await;
                        let first = head.lines().next().unwrap_or_default();
                        let path = first.split_whitespace().nth(1).unwrap_or_default();
                        let body = if let Some((_, thread)) = path.split_once("/api/airgapped?thread=") {
                            json!({ "level": "off", "thread": thread }).to_string()
                        } else if path.starts_with("/api/airgapped") {
                            json!({ "level": "off", "source": "test" }).to_string()
                        } else if path.starts_with("/api/ask/files") {
                            json!({ "files": [] }).to_string()
                        } else if path.starts_with("/api/chat/settings") {
                            json!({}).to_string()
                        } else {
                            json!({ "reports": [], "notices": [], "latest": 0 }).to_string()
                        };
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        return;
                    }
                    let Ok(ws) = tokio_tungstenite::accept_async(stream).await else { return };
                    let (mut bridge_sink, mut bridge_stream) = ws.split();
                    let unix = tokio::net::UnixStream::connect(&socket_path).await.unwrap();
                    let (upstream, _) = tokio_tungstenite::client_async("ws://localhost/", unix).await.unwrap();
                    let (mut up_sink, mut up_stream) = upstream.split();

                    let (to_bridge_tx, mut to_bridge_rx) = tokio::sync::mpsc::unbounded_channel::<Message>();
                    tokio::spawn(async move {
                        while let Some(msg) = to_bridge_rx.recv().await {
                            if bridge_sink.send(msg).await.is_err() {
                                break;
                            }
                        }
                    });
                    let to_bridge_events = to_bridge_tx.clone();
                    tokio::spawn(async move {
                        while let Some(Ok(Message::Text(text))) = up_stream.next().await {
                            if let Ok(payload) = serde_json::from_str::<Value>(text.as_str()) {
                                if payload.get("method").and_then(Value::as_str)
                                    == Some("item/commandExecution/requestApproval")
                                {
                                    requests_tap
                                        .lock()
                                        .unwrap()
                                        .push((payload["id"].clone(), payload["params"].clone()));
                                }
                                let wrapped = json!({
                                    "event": { "channel": "work://message", "payload": payload }
                                });
                                if to_bridge_events
                                    .send(Message::Text(wrapped.to_string().into()))
                                    .is_err()
                                {
                                    break;
                                }
                            }
                        }
                    });

                    while let Some(Ok(Message::Text(text))) = bridge_stream.next().await {
                        let Ok(frame) = serde_json::from_str::<Value>(text.as_str()) else { continue };
                        let call = frame["call"].clone();
                        let msg = &frame["message"];
                        let _ = to_bridge_tx.send(Message::Text(
                            json!({ "answer": call, "result": {} }).to_string().into(),
                        ));
                        if msg.get("type").and_then(Value::as_str) == Some("work/send") {
                            let mut rpc_msg = msg["message"].clone();
                            if rpc_msg.get("method").and_then(Value::as_str) == Some("thread/start") {
                                rpc_msg["params"] = json!({
                                    "cwd": work_dir.to_str().unwrap(),
                                    "sandbox": "workspace-write",
                                    "approvalPolicy": "on-request",
                                    "approvalsReviewer": "user"
                                });
                            }
                            if rpc_msg.get("method").is_none()
                                && rpc_msg.get("id").is_some()
                                && rpc_msg.get("result").is_some()
                            {
                                responses_tap
                                    .lock()
                                    .unwrap()
                                    .push((rpc_msg["id"].clone(), rpc_msg["result"].clone()));
                            }
                            if up_sink
                                .send(Message::Text(rpc_msg.to_string().into()))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                });
            }
        });

        // The scripted signal-cli logs every call; its `listIdentities` trusts the owner's key.
        let mut daemon = fake_daemon(&dir, port);
        daemon.config.own_uuid = Some("owner".to_string());
        let log = dir.join("sent.log");

        let signal_sends = |log_path: &Path| -> Vec<String> {
            std::fs::read_to_string(log_path)
                .unwrap_or_default()
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .filter(|v| v["method"] == "send")
                .filter_map(|v| v["params"]["message"].as_str().map(str::to_string))
                .collect()
        };

        daemon.connect().await;
        let hs_deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while daemon.agent.as_ref().is_none_or(|a| a.starting.is_some()) {
            assert!(tokio::time::Instant::now() < hs_deadline, "signal bridge handshake timed out");
            let incoming = daemon.agent.as_mut().unwrap().incoming.recv().await.unwrap();
            daemon.on_incoming(incoming).await;
        }

        // Start a real turn that triggers a real command approval on `ragon app-server`.
        let base_ts = now_ms();
        daemon
            .on_signal(json!({
                "envelope": {
                    "sourceUuid": "owner",
                    "sourceDevice": 1,
                    "timestamp": base_ts,
                    "dataMessage": { "message": "propose guarded command" }
                }
            }))
            .await;

        let approval_deadline = tokio::time::Instant::now() + Duration::from_secs(45);
        loop {
            if !requests_seen.lock().unwrap().is_empty()
                && signal_sends(&log)
                    .iter()
                    .any(|m| m.contains("group-approved-marker.txt") && m.contains("Reply YES or NO."))
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < approval_deadline,
                "timed out waiting for real Signal approval prompt; sends={:?}",
                signal_sends(&log)
            );
            if let Ok(Some(incoming)) = tokio::time::timeout(
                Duration::from_millis(100),
                daemon.agent.as_mut().unwrap().incoming.recv(),
            )
            .await
            {
                daemon.on_incoming(incoming).await;
            }
        }

        assert!(!group_marker.exists(), "pending command must not run before approval");
        assert!(responses_seen.lock().unwrap().is_empty(), "no approval reply sent yet");
        let sends_before_group = signal_sends(&log);
        let ignored_before = daemon.gate.ignored;

        // Owner replies "yes"/"YES" inside Signal groups (v1 groupInfo, groupV2, sync group, and
        // linked-mode sync group): `serve.rs::on_signal` + `gate.rs` must silently ignore all of them.
        for group_reply in [
            json!({
                "envelope": {
                    "sourceUuid": "owner",
                    "sourceDevice": 1,
                    "timestamp": base_ts + 10,
                    "dataMessage": {
                        "message": "yes",
                        "groupInfo": { "groupId": "grp-v1" }
                    }
                }
            }),
            json!({
                "envelope": {
                    "sourceUuid": "owner",
                    "sourceDevice": 1,
                    "timestamp": base_ts + 11,
                    "dataMessage": {
                        "message": "YES",
                        "groupV2": { "id": "grp-v2" }
                    }
                }
            }),
            json!({
                "envelope": {
                    "sourceUuid": "owner",
                    "sourceDevice": 1,
                    "timestamp": base_ts + 12,
                    "syncMessage": {
                        "sentMessage": {
                            "message": "yes",
                            "groupInfo": { "groupId": "grp-sync" },
                            "timestamp": base_ts + 12
                        }
                    }
                }
            }),
        ]
        {
            daemon.on_signal(group_reply).await;
        }

        // Also exercise linked-mode group sync message during the same pending approval.
        daemon.config.mode = Mode::Linked { own_device: 2 };
        daemon
            .on_signal(json!({
                "envelope": {
                    "sourceUuid": "owner",
                    "sourceDevice": 1,
                    "timestamp": base_ts + 13,
                    "syncMessage": {
                        "sentMessage": {
                            "destinationUuid": "owner",
                            "message": "yes",
                            "groupInfo": { "groupId": "grp-linked" },
                            "timestamp": base_ts + 13
                        }
                    }
                }
            }))
            .await;
        daemon.config.mode = Mode::Dedicated;

        while let Ok(Some(incoming)) = tokio::time::timeout(
            Duration::from_millis(150),
            daemon.agent.as_mut().unwrap().incoming.recv(),
        )
        .await
        {
            daemon.on_incoming(incoming).await;
        }
        assert!(
            responses_seen.lock().unwrap().is_empty(),
            "group replies must never accept or answer a pending approval"
        );
        assert!(
            !group_marker.exists(),
            "group approval reply must never execute the pending command"
        );
        assert_eq!(
            signal_sends(&log),
            sends_before_group,
            "Signal must silently ignore group messages without replying"
        );
        assert_eq!(daemon.gate.ignored, ignored_before + 3, "each group reply of the dedicated account is only counted");

        // Advance past the 10-minute approval window via the production expiry tick (`bridge.rs:1468-1478`).
        let expired_actions = daemon.bridge.on_tick(now_ms() + crate::bridge::APPROVAL_MS + 1);
        daemon.carry_out(expired_actions).await;

        let completion_deadline = tokio::time::Instant::now() + Duration::from_secs(45);
        loop {
            let sends = signal_sends(&log);
            if sends.iter().any(|m| m.contains("No reply in 10 minutes, so I declined it."))
                && sends.iter().any(|m| m.contains("SIGNAL_TURN_AFTER_EXPIRY_DECLINE"))
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < completion_deadline,
                "timed out waiting for expiry decline and turn completion; sends={sends:?}"
            );
            if let Ok(Some(incoming)) = tokio::time::timeout(
                Duration::from_millis(100),
                daemon.agent.as_mut().unwrap().incoming.recv(),
            )
            .await
            {
                daemon.on_incoming(incoming).await;
            }
        }

        let (real_req_id, real_req_params) = {
            let reqs = requests_seen.lock().unwrap();
            assert_eq!(reqs.len(), 1, "expected 1 real approval request: {reqs:?}");
            reqs[0].clone()
        };
        assert!(
            real_req_params["command"]
                .as_str()
                .is_some_and(|cmd| cmd.contains("group-approved-marker.txt")),
            "unexpected real approval params: {real_req_params}"
        );
        assert_eq!(
            *responses_seen.lock().unwrap(),
            vec![(real_req_id, json!({ "decision": "decline" }))],
            "pending approval must decline via expiry with the exact real request id"
        );
        assert!(
            !group_marker.exists(),
            "command must remain unrun after group reply and expiry decline"
        );

        daemon.signal.kill().await;
        let _ = app_child.kill().await;
    }

    #[test]
    fn report_fetch_outages_are_logged_once_in_signal() {
        const CHILD: &str = "RAGON_REPORT_FETCH_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
                .block_on(exercise_signal_report_polls(true));
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["serve::tests::report_fetch_outages_are_logged_once_in_signal", "--exact", "--include-ignored", "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{log}");
        for report in ["scheduled automation", "Night Shift"] {
            let failure = format!("ragon-signal: could not fetch {report} reports: ragon web is not reachable");
            let recovery = format!("ragon-signal: fetching {report} reports recovered");
            assert_eq!(log.lines().filter(|line| *line == failure).count(), 1, "{log}");
            assert_eq!(log.lines().filter(|line| *line == recovery).count(), 1, "{log}");
        }
    }

    #[tokio::test]
    async fn automation_report_cursor_waits_for_successful_signal_send() {
        exercise_signal_report_polls(false).await;
    }

    async fn exercise_signal_report_polls(refuse_fetches: bool) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let temp = TempDir(exclusive_dir());
        let dir = &temp.0;
        let state = dir.join("state");
        std::fs::create_dir_all(state.join("signal-cli")).unwrap();
        let log = dir.join("delivered.log");
        let fail_once = dir.join("fail_once");

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut automation_refusals = if refuse_fetches { 2 } else { 0 };
            let mut night_refusals = automation_refusals;
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let first = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or_default().to_string();
                let remaining = if first.starts_with("GET /api/automations/reports?after=100 ") {
                    Some(&mut automation_refusals)
                } else if first.starts_with("GET /api/night/reports?after=2026-12-28.md ") {
                    Some(&mut night_refusals)
                } else {
                    None
                };
                if let Some(remaining) = remaining && *remaining > 0 {
                    *remaining -= 1;
                    let body = r#"{"error":"ragon web is not reachable"}"#;
                    let reply = format!("HTTP/1.1 503 Service Unavailable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = stream.write_all(reply.as_bytes()).await;
                    continue;
                }
                let run1 = json!({
                    "run_id": "run-1",
                    "stamp_ms": 200,
                    "cursor": 200,
                    "text": "**First** (app)\nOne\nragon://automations/run-1"
                });
                let run2 = json!({
                    "run_id": "run-2",
                    "stamp_ms": 300,
                    "cursor": 300,
                    "text": "**Second** (app)\nTwo\nragon://automations/run-2"
                });
                let night1 = json!({ "name": "2026-12-29.md", "text": "Night report one" });
                let night2 = json!({ "name": "2026-12-30.md", "text": "Night report two" });
                let body = if first.starts_with("GET /api/automations/reports?after=0 ") {
                    json!({ "reports": [], "latest": 100, "bootstrap_latest": 100 })
                } else if first.starts_with("GET /api/automations/reports?after=100 ") {
                    json!({ "reports": [run1, run2], "latest": 350 })
                } else if first.starts_with("GET /api/automations/reports?after=200 ") {
                    json!({ "reports": [run2], "latest": 350 })
                } else if first.starts_with("GET /api/automations/reports?") {
                    json!({ "reports": [], "latest": 350 })
                } else if first.starts_with("GET /api/night/reports?after= ") {
                    json!({ "reports": [], "latest": "2026-12-28.md" })
                } else if first.starts_with("GET /api/night/reports?after=2026-12-28.md ") {
                    json!({ "reports": [night1, night2], "latest": "2026-12-30.md" })
                } else if first.starts_with("GET /api/night/reports?after=2026-12-29.md ") {
                    json!({ "reports": [night2], "latest": "2026-12-30.md" })
                } else {
                    json!({ "reports": [], "latest": "2026-12-30.md" })
                }
                .to_string();
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes()).await;
            }
        });

        let cli_script = r#"
import json, sys
from pathlib import Path

log_path, fail_path = Path(sys.argv[1]), Path(sys.argv[2])
for line in sys.stdin:
    call = json.loads(line)
    reply = {"jsonrpc": "2.0", "id": call["id"]}
    if call.get("method") == "send" and fail_path.exists():
        fail_path.unlink()
        reply["error"] = {"code": -1, "message": "transient Signal send error"}
    else:
        if call.get("method") == "send":
            with log_path.open("a", encoding="utf-8") as fh:
                fh.write(json.dumps(call["params"].get("message", "")) + "\n")
        reply["result"] = {"timestamp": call["id"]}
    sys.stdout.write(json.dumps(reply) + "\n")
    sys.stdout.flush()
"#;

        let config = Config {
            mode: Mode::Dedicated,
            account: "+15550000".to_string(),
            own_uuid: Some("bridge".to_string()),
            owner: Some(crate::gate::Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() }),
            binding: None,
            port,
            node: "test-node".to_string(),
            signal_cli: crate::test_support::python(),
            signal_cli_args: vec![
                "-X".into(),
                "utf8".into(),
                "-u".into(),
                "-c".into(),
                cli_script.into(),
                log.to_string_lossy().into_owned(),
                fail_once.to_string_lossy().into_owned(),
            ],
            signal_cli_env: vec![],
            signal_cli_version: "0.14.9".to_string(),
            vision: false,
            instance: None,
            user: None,
            delivery: crate::bridge::Delivery::Messages,
        };
        let mut daemon = daemon_of(&state, config);
        let delivered = |path: &Path| -> Vec<String> {
            std::fs::read_to_string(path)
                .unwrap_or_default()
                .lines()
                .filter_map(|line| serde_json::from_str::<String>(line).ok())
                .collect()
        };

        // Scheduled automation reports: bootstrap, fail first send of two-report page, retry, then steady.
        daemon.push_automation_reports().await;
        assert_eq!(Conversation::load(&state).automation_seen, Some(100));
        if refuse_fetches {
            let sent = delivered(&log);
            for _ in 0..2 {
                daemon.push_automation_reports().await;
                assert_eq!(Conversation::load(&state).automation_seen, Some(100));
                assert_eq!(delivered(&log), sent);
            }
        }

        std::fs::write(&fail_once, b"1").unwrap();
        daemon.push_automation_reports().await;
        assert!(
            daemon.last_error.as_deref().unwrap_or_default().contains("could not send to Signal"),
            "expected send error in status: {:?}",
            daemon.last_error
        );
        let auto_after_fail = Conversation::load(&state).automation_seen;
        assert!(
            auto_after_fail.unwrap_or(0) < 200,
            "persisted automation cursor passed failed report (200): {auto_after_fail:?}"
        );

        daemon.push_automation_reports().await;
        let auto_sent = delivered(&log);
        let idx1 = auto_sent.iter().position(|m| m.contains("ragon://automations/run-1"));
        let idx2 = auto_sent.iter().position(|m| m.contains("ragon://automations/run-2"));
        assert!(idx1.is_some() && idx2.is_some() && idx1 < idx2, "expected both automation reports in order: {auto_sent:?}");
        assert_eq!(auto_sent.iter().filter(|m| m.contains("ragon://automations/run-1")).count(), 1);
        assert_eq!(auto_sent.iter().filter(|m| m.contains("ragon://automations/run-2")).count(), 1);

        daemon.push_automation_reports().await;
        assert_eq!(delivered(&log).len(), auto_sent.len(), "third automation poll repeated a report");

        // Morning reports: bootstrap, fail first send of two-report page, retry, then steady.
        daemon.push_reports().await;
        assert_eq!(Conversation::load(&state).night_seen.as_deref(), Some("2026-12-28.md"));
        if refuse_fetches {
            let sent = delivered(&log);
            for _ in 0..2 {
                daemon.push_reports().await;
                assert_eq!(Conversation::load(&state).night_seen.as_deref(), Some("2026-12-28.md"));
                assert_eq!(delivered(&log), sent);
            }
        }

        std::fs::write(&fail_once, b"1").unwrap();
        daemon.push_reports().await;
        let night_after_fail = Conversation::load(&state).night_seen;
        assert_eq!(
            night_after_fail.as_deref(),
            Some("2026-12-28.md"),
            "persisted morning report cursor passed failed report: {night_after_fail:?}"
        );

        daemon.push_reports().await;
        let all_sent = delivered(&log);
        let n1 = all_sent.iter().position(|m| m.contains("Night report one"));
        let n2 = all_sent.iter().position(|m| m.contains("Night report two"));
        assert!(n1.is_some() && n2.is_some() && n1 < n2, "expected both morning reports in order: {all_sent:?}");
        assert_eq!(all_sent.iter().filter(|m| m.contains("Night report one")).count(), 1);
        assert_eq!(all_sent.iter().filter(|m| m.contains("Night report two")).count(), 1);

        daemon.push_reports().await;
        let final_count = delivered(&log).len();
        daemon.signal.kill().await;
        assert_eq!(final_count, all_sent.len(), "third morning-report poll repeated a report");
    }

    /// `ragon signal migrate` retires the old device on this proof: only an answer to the owner that
    /// signal-cli took may write it, never a report nobody asked for (tracker #4828, #6382).
    #[tokio::test]
    async fn a_report_is_no_binding_proof_but_an_owner_answer_is() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let temp = TempDir(exclusive_dir());
        let dir = &temp.0;
        let state = dir.join("state");
        std::fs::create_dir_all(state.join("signal-cli")).unwrap();
        let log = dir.join("delivered.log");
        let fail_once = dir.join("fail_once");

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let first = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or_default().to_string();
                let body = if first.starts_with("GET /api/automations/reports?after=0 ") {
                    json!({ "reports": [], "latest": 100, "bootstrap_latest": 100 })
                } else if first.starts_with("GET /api/automations/reports?after=100 ") {
                    let run = json!({
                        "run_id": "run-1",
                        "stamp_ms": 200,
                        "cursor": 200,
                        "text": "**First** (app)\nOne\nragon://automations/run-1"
                    });
                    json!({ "reports": [run], "latest": 200 })
                } else {
                    json!({ "reports": [], "latest": 200 })
                }
                .to_string();
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes()).await;
            }
        });

        let cli_script = r#"
import json, sys
from pathlib import Path

log_path, fail_path = Path(sys.argv[1]), Path(sys.argv[2])
for line in sys.stdin:
    call = json.loads(line)
    reply = {"jsonrpc": "2.0", "id": call["id"]}
    if call.get("method") == "send" and fail_path.exists():
        fail_path.unlink()
        reply["error"] = {"code": -1, "message": "transient Signal send error"}
    else:
        if call.get("method") == "send":
            with log_path.open("a", encoding="utf-8") as fh:
                fh.write(json.dumps(call["params"].get("message", "")) + "\n")
        reply["result"] = {"timestamp": call["id"]}
    sys.stdout.write(json.dumps(reply) + "\n")
    sys.stdout.flush()
"#;

        let config = Config {
            mode: Mode::Dedicated,
            account: "+15550000".to_string(),
            own_uuid: Some("bridge".to_string()),
            owner: Some(crate::gate::Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() }),
            binding: None,
            port,
            node: "test-node".to_string(),
            signal_cli: crate::test_support::python(),
            signal_cli_args: vec![
                "-X".into(),
                "utf8".into(),
                "-u".into(),
                "-c".into(),
                cli_script.into(),
                log.to_string_lossy().into_owned(),
                fail_once.to_string_lossy().into_owned(),
            ],
            signal_cli_env: vec![],
            signal_cli_version: "0.14.9".to_string(),
            vision: false,
            instance: None,
            user: None,
            delivery: crate::bridge::Delivery::Messages,
        };
        let mut daemon = daemon_of(&state, config);
        daemon.cookie = format!("{}sk-test", agent::BEARER);
        daemon.binding_generation = Some("gen".to_string());
        daemon.last_owner_message_ms = Some(now_ms());
        // A bound bridge keeps its cursor in the account, so it is read from the bridge itself.
        daemon.push_automation_reports().await;
        assert_eq!(daemon.automation_seen, Some(100));

        // An answer signal-cli refused proves nothing.
        std::fs::write(&fail_once, b"1").unwrap();
        daemon.carry_out(vec![Action::Reply(crate::format::reply("lost answer"))]).await;
        assert!(!fail_once.exists(), "the answer never reached signal-cli");
        assert_eq!(state::load_binding_answer(&state, "gen"), None, "a failed answer became the proof");
        assert_eq!(daemon.binding_answered_ms, None);

        // A report that went moves its own cursor and nothing else.
        daemon.push_automation_reports().await;
        let sent = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(sent.contains("ragon://automations/run-1"), "the report was not sent: {sent}");
        assert_eq!(daemon.automation_seen, Some(200));
        assert!(!state.join(state::BINDING_ANSWER_FILE).exists(), "a report became the proof");
        assert_eq!(daemon.binding_answered_ms, None);

        // The owner's answer that went is the proof, for this binding only.
        daemon.carry_out(vec![Action::Reply(crate::format::reply("good answer"))]).await;
        let sent = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(sent.contains("good answer"), "the answer was not sent: {sent}");
        assert!(state::load_binding_answer(&state, "gen").is_some(), "the owner's answer left no proof");
        assert_eq!(state::load_binding_answer(&state, "other"), None);
        assert!(daemon.binding_answered_ms.is_some());
        daemon.signal.kill().await;
    }

    /// A report of several messages whose second one fails: the retry sends the rest, not the start again.
    #[tokio::test]
    async fn a_report_sent_part_way_goes_on_from_the_part_that_failed() {
        let dir = exclusive_dir();
        let state = dir.join("state");
        std::fs::create_dir_all(state.join("signal-cli")).unwrap();
        let log = dir.join("delivered.log");
        let cli_script = r#"
import json, sys
sends = 0
for line in sys.stdin:
    call = json.loads(line)
    reply = {"jsonrpc": "2.0", "id": call["id"]}
    if call.get("method") == "send":
        sends += 1
    if call.get("method") == "send" and sends == 2:
        reply["error"] = {"code": -1, "message": "transient Signal send error"}
    else:
        if call.get("method") == "send":
            with open(sys.argv[1], "a", encoding="utf-8") as fh:
                fh.write(json.dumps(call["params"].get("message", "")) + "\n")
        reply["result"] = {"timestamp": call["id"]}
    sys.stdout.write(json.dumps(reply) + "\n")
    sys.stdout.flush()
"#;
        let config = Config {
            mode: Mode::Dedicated,
            account: "+15550000".to_string(),
            own_uuid: Some("bridge".to_string()),
            owner: Some(crate::gate::Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() }),
            binding: None,
            port: 9,
            node: "test-node".to_string(),
            signal_cli: crate::test_support::python(),
            signal_cli_args: vec!["-X".into(), "utf8".into(), "-u".into(), "-c".into(), cli_script.into(), log.to_string_lossy().into_owned()],
            signal_cli_env: vec![],
            signal_cli_version: "0.14.9".to_string(),
            vision: false,
            instance: None,
            user: None,
            delivery: crate::bridge::Delivery::Messages,
        };
        let mut daemon = daemon_of(&state, config);
        let report = format!("first {}\n\nsecond {}", "a".repeat(1900), "b".repeat(1900));

        assert!(!daemon.send_report(&report).await, "the second message failed");
        assert!(daemon.send_report(&report).await);
        daemon.signal.kill().await;

        let sent: Vec<String> = std::fs::read_to_string(&log).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        let parts: Vec<String> = crate::format::reply(&report).parts.into_iter().map(|part| part.text).collect();
        assert!(parts.len() > 1);
        assert_eq!(sent, parts, "every message once, in order");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_restart_recovers_or_reports_accepted_questions() {
        use futures::{SinkExt, StreamExt};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_tungstenite::tungstenite::Message;

        let dir = exclusive_dir();
        let state = dir.join("state");
        std::fs::create_dir_all(state.join("signal-cli")).unwrap();
        let log = dir.join("sent.log");

        let restarted = Arc::new(AtomicBool::new(false));
        let turns_seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let restarted_srv = restarted.clone();
        let turns_srv = turns_seen.clone();

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let restarted = restarted_srv.clone();
                let turns = turns_srv.clone();
                tokio::spawn(async move {
                    let mut peek = [0u8; 16];
                    let n = stream.peek(&mut peek).await.unwrap_or(0);
                    if peek[..n].starts_with(b"GET /api/") || peek[..n].starts_with(b"PUT /api/") {
                        let mut buf = [0u8; 4096];
                        let n = stream.read(&mut buf).await.unwrap_or(0);
                        let line = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or_default().to_string();
                        let thread = line
                            .split_whitespace()
                            .nth(1)
                            .and_then(|path| path.split_once("?thread="))
                            .map(|(_, id)| id.to_string());
                        let body = json!({ "level": "off", "thread": thread, "files": [] }).to_string();
                        let reply = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(reply.as_bytes()).await;
                        return;
                    }
                    let Ok(mut socket) = tokio_tungstenite::accept_async(stream).await else { return };
                    let mut seq = 0u32;
                    while let Some(Ok(Message::Text(text))) = socket.next().await {
                        let frame: Value = serde_json::from_str(text.as_str()).unwrap();
                        let id = &frame["message"]["message"]["id"];
                        let method = frame["message"]["message"]["method"].as_str().unwrap_or_default();
                        let mut out = vec![json!({ "answer": frame["call"], "result": {} })];
                        let event = |payload: Value| json!({ "event": { "channel": "work://message", "payload": payload } });
                        match method {
                            "thread/start" | "thread/resume" => {
                                out.push(event(json!({ "id": id, "result": { "thread": { "id": "th-1", "turns": [] } } })));
                            }
                            "thread/read" | "thread/turns/list" => {
                                out.push(event(json!({ "id": id, "result": { "thread": { "id": "th-1", "turns": [] }, "data": [] } })));
                            }
                            "turn/start" => {
                                seq += 1;
                                let turn_id = format!("tu-{seq}");
                                let asked = frame
                                    .pointer("/message/message/params/input/0/text")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_string();
                                turns.lock().unwrap().push(asked.clone());
                                out.push(event(json!({ "id": id, "result": { "turn": { "id": turn_id } } })));
                                out.push(event(json!({ "method": "turn/started", "params": { "threadId": "th-1", "turn": { "id": turn_id } } })));
                                if !restarted.load(Ordering::SeqCst) {
                                    // Hold the first turn open behind an approval so the follow-up is queued.
                                    out.push(event(json!({
                                        "id": 77,
                                        "method": "item/commandExecution/requestApproval",
                                        "params": { "threadId": "th-1", "turnId": turn_id, "itemId": "cmd-1", "command": "echo first" }
                                    })));
                                } else {
                                    out.push(event(json!({
                                        "method": "item/completed",
                                        "params": {
                                            "threadId": "th-1",
                                            "turnId": turn_id,
                                            "item": { "type": "agentMessage", "id": format!("m-{seq}"), "text": format!("Answered: {asked}"), "phase": "final_answer" }
                                        }
                                    })));
                                    out.push(event(json!({
                                        "method": "turn/completed",
                                        "params": { "threadId": "th-1", "turn": { "id": turn_id, "status": "completed" } }
                                    })));
                                }
                            }
                            _ if id.is_u64() => out.push(event(json!({ "id": id, "result": {} }))),
                            _ => {}
                        }
                        for value in out {
                            if socket.send(Message::Text(value.to_string().into())).await.is_err() {
                                return;
                            }
                        }
                    }
                });
            }
        });

        let make_config = || Config {
            mode: Mode::Dedicated,
            account: "+15550000".to_string(),
            own_uuid: Some("bridge".to_string()),
            owner: Some(crate::gate::Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() }),
            binding: None,
            port,
            node: "test-node".to_string(),
            signal_cli: crate::test_support::python(),
            signal_cli_args: crate::test_support::fixture(Some(&log), &[], true),
            signal_cli_env: vec![],
            signal_cli_version: "0.14.9".to_string(),
            vision: false,
            instance: None,
            user: None,
            delivery: crate::bridge::Delivery::Messages,
        };

        let sent_messages = |path: &Path| -> Vec<String> {
            std::fs::read_to_string(path)
                .unwrap_or_default()
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .filter(|call| call["method"] == "send")
                .filter_map(|call| call["params"]["message"].as_str().map(str::to_string))
                .collect()
        };

        let config1 = make_config();
        let launch1 = Launch::for_config(&config1, &state);
        let conv1 = open_conversation(&state, port, "ragon_device=test").await.unwrap();
        let (out1, _rx1) = tokio::sync::watch::channel(None);
        let (mut daemon1, _msgs1) = start_daemon(DaemonStart {
            state_dir: &state,
            runtime_dir: None,
            config: config1,
            cookie: "ragon_device=test".to_string(),
            fallback_cookie: None,
            binding_generation: None,
            conversation_out: out1,
            launch: &launch1,
            group_filter: None,
            conversation: &conv1,
        })
        .unwrap_or_else(|_| panic!("start_daemon 1"));

        daemon1.poll_airgap().await;
        daemon1.connect().await;
        while daemon1.agent.as_ref().is_some_and(|a| a.starting.is_some()) {
            let incoming = daemon1.agent.as_mut().unwrap().incoming.recv().await.unwrap();
            daemon1.on_incoming(incoming).await;
        }

        let t0 = now_ms();
        let first_env = json!({
            "envelope": {
                "sourceUuid": "owner",
                "sourceDevice": 1,
                "timestamp": t0,
                "dataMessage": { "message": "First question" }
            }
        });
        daemon1.on_signal(first_env).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !sent_messages(&log).iter().any(|m| m.contains("echo first")) {
            assert!(tokio::time::Instant::now() < deadline, "first turn approval never arrived");
            if let Ok(Some(inc)) = tokio::time::timeout(Duration::from_millis(100), daemon1.agent.as_mut().unwrap().incoming.recv()).await {
                daemon1.on_incoming(inc).await;
            }
        }

        let second_env = json!({
            "envelope": {
                "sourceUuid": "owner",
                "sourceDevice": 1,
                "timestamp": t0 + 1,
                "dataMessage": { "message": "Second question" }
            }
        });
        daemon1.on_signal(second_env.clone()).await;
        let before = sent_messages(&log);
        assert!(
            before.iter().any(|m| m.contains("Queued; I'll take it next.")),
            "expected queue acknowledgement before restart, got: {before:?}"
        );

        // Stop and restart the Signal bridge before the first answer arrives.
        daemon1.save_conversation();
        daemon1.flush_conversation().await;
        daemon1.write_status(false);
        daemon1.signal.kill().await;
        drop(daemon1);

        let before_count = sent_messages(&log).len();
        restarted.store(true, Ordering::SeqCst);

        let config2 = make_config();
        let launch2 = Launch::for_config(&config2, &state);
        let conv2 = open_conversation(&state, port, "ragon_device=test").await.unwrap();
        let (out2, _rx2) = tokio::sync::watch::channel(None);
        let (mut daemon2, _msgs2) = start_daemon(DaemonStart {
            state_dir: &state,
            runtime_dir: None,
            config: config2,
            cookie: "ragon_device=test".to_string(),
            fallback_cookie: None,
            binding_generation: None,
            conversation_out: out2,
            launch: &launch2,
            group_filter: None,
            conversation: &conv2,
        })
        .unwrap_or_else(|_| panic!("start_daemon 2"));

        daemon2.poll_airgap().await;
        daemon2.connect().await;
        while daemon2.agent.as_ref().is_some_and(|a| a.starting.is_some()) {
            let incoming = daemon2.agent.as_mut().unwrap().incoming.recv().await.unwrap();
            daemon2.on_incoming(incoming).await;
        }
        // Seen-message deduplication keeps a duplicate envelope from starting a duplicate turn.
        daemon2.on_signal(second_env).await;

        for _ in 0..20 {
            let actions = daemon2.bridge.on_tick(now_ms());
            daemon2.carry_out(actions).await;
            if let Some(agent) = daemon2.agent.as_mut()
                && let Ok(Some(inc)) = tokio::time::timeout(Duration::from_millis(25), agent.incoming.recv()).await
            {
                daemon2.on_incoming(inc).await;
            }
            let after = &sent_messages(&log)[before_count..];
            if after.iter().any(|m| m.contains("Second question") || m.to_ascii_lowercase().contains("restart") || m.to_ascii_lowercase().contains("interrupt") || m.to_ascii_lowercase().contains("lost")) {
                break;
            }
        }

        let after_restart = sent_messages(&log)[before_count..].to_vec();
        daemon2.signal.kill().await;
        let _ = std::fs::remove_dir_all(&dir);

        assert!(
            after_restart.iter().any(|m| {
                m.contains("Second question") || m.contains("restarted before your last question was answered")
            }),
            "accepted follow-up acknowledged with 'Queued; I'll take it next.' received neither a resumed answer nor an interruption notice after bridge restart: {after_restart:?}"
        );
    }

    /// `/stop` ends the command of the turn it stops, and not one an earlier turn left running.
    #[tokio::test]
    async fn stop_ends_the_command_of_the_stopped_turn_only() {
        use futures::{SinkExt, StreamExt};
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_tungstenite::tungstenite::Message;

        let dir = exclusive_dir();
        let state = dir.join("state");
        std::fs::create_dir_all(state.join("signal-cli")).unwrap();
        let log = dir.join("sent.log");
        let ended: Arc<Mutex<Vec<String>>> = Arc::default();
        let turns: Arc<Mutex<u32>> = Arc::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (ended_srv, turns_srv) = (ended.clone(), turns.clone());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (ended, turns) = (ended_srv.clone(), turns_srv.clone());
                tokio::spawn(async move {
                    let mut peek = [0u8; 16];
                    let n = stream.peek(&mut peek).await.unwrap_or(0);
                    if peek[..n].starts_with(b"GET /api/") || peek[..n].starts_with(b"PUT /api/") {
                        let mut buf = [0u8; 4096];
                        let _ = stream.read(&mut buf).await;
                        let body = json!({ "level": "off", "thread": "th-1", "files": [] }).to_string();
                        let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        let _ = stream.write_all(reply.as_bytes()).await;
                        return;
                    }
                    let Ok(mut socket) = tokio_tungstenite::accept_async(stream).await else { return };
                    while let Some(Ok(Message::Text(text))) = socket.next().await {
                        let frame: Value = serde_json::from_str(text.as_str()).unwrap();
                        let request = &frame["message"]["message"];
                        let (id, method) = (&request["id"], request["method"].as_str().unwrap_or_default());
                        let mut out = vec![json!({ "answer": frame["call"], "result": {} })];
                        let event = |payload: Value| json!({ "event": { "channel": "work://message", "payload": payload } });
                        match method {
                            "thread/start" | "thread/resume" => out.push(event(json!({ "id": id, "result": { "thread": { "id": "th-1", "turns": [] } } }))),
                            "turn/start" => {
                                let turn = {
                                    let mut turns = turns.lock().unwrap();
                                    *turns += 1;
                                    *turns
                                };
                                let turn_id = format!("tu-{turn}");
                                out.push(event(json!({ "id": id, "result": { "turn": { "id": turn_id } } })));
                                out.push(event(json!({ "method": "turn/started", "params": { "threadId": "th-1", "turn": { "id": turn_id } } })));
                                out.push(event(json!({ "method": "item/started", "params": { "threadId": "th-1", "turnId": turn_id,
                                    "item": { "type": "commandExecution", "id": format!("item-{turn}"), "command": "sleep 600" } } })));
                                if turn == 1 {
                                    out.push(event(json!({ "method": "turn/completed", "params": { "threadId": "th-1", "turn": { "id": turn_id, "status": "completed" } } })));
                                }
                            }
                            "turn/interrupt" => {
                                out.push(event(json!({ "id": id, "result": {} })));
                                out.push(event(json!({ "method": "turn/completed", "params": { "threadId": "th-1", "turn": { "id": request["params"]["turnId"], "status": "interrupted" } } })));
                            }
                            "thread/backgroundTerminals/list" => out.push(event(json!({ "id": id, "result": { "data": [
                                { "itemId": "item-1", "processId": "101" }, { "itemId": "item-2", "processId": "102" }
                            ], "nextCursor": null } }))),
                            "thread/backgroundTerminals/terminate" => {
                                ended.lock().unwrap().push(request["params"]["processId"].as_str().unwrap_or_default().to_string());
                                out.push(event(json!({ "id": id, "result": { "terminated": true } })));
                            }
                            _ if id.is_u64() => out.push(event(json!({ "id": id, "result": {} }))),
                            _ => {}
                        }
                        for value in out {
                            if socket.send(Message::Text(value.to_string().into())).await.is_err() {
                                return;
                            }
                        }
                    }
                });
            }
        });

        let config = Config {
            mode: Mode::Dedicated,
            account: "+15550000".to_string(),
            own_uuid: Some("bridge".to_string()),
            owner: Some(crate::gate::Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() }),
            binding: None,
            port,
            node: "test-node".to_string(),
            signal_cli: crate::test_support::python(),
            signal_cli_args: crate::test_support::fixture(Some(&log), &[], true),
            signal_cli_env: vec![],
            signal_cli_version: "0.14.9".to_string(),
            vision: false,
            instance: None,
            user: None,
            delivery: crate::bridge::Delivery::Messages,
        };
        let launch = Launch::for_config(&config, &state);
        let conversation = open_conversation(&state, port, "ragon_device=test").await.unwrap();
        let (out, _rx) = tokio::sync::watch::channel(None);
        let (mut daemon, _msgs) = start_daemon(DaemonStart {
            state_dir: &state,
            runtime_dir: None,
            config,
            cookie: "ragon_device=test".to_string(),
            fallback_cookie: None,
            binding_generation: None,
            conversation_out: out,
            launch: &launch,
            group_filter: None,
            conversation: &conversation,
        })
        .unwrap_or_else(|_| panic!("start_daemon"));
        daemon.poll_airgap().await;
        daemon.connect().await;
        while daemon.agent.as_ref().is_some_and(|a| a.starting.is_some()) {
            let incoming = daemon.agent.as_mut().unwrap().incoming.recv().await.unwrap();
            daemon.on_incoming(incoming).await;
        }

        let start = now_ms();
        for (number, text) in ["start the server", "sleep 600", "/stop"].into_iter().enumerate() {
            let envelope = json!({ "envelope": { "sourceUuid": "owner", "sourceDevice": 1, "timestamp": start + number as u64, "dataMessage": { "message": text } } });
            daemon.on_signal(envelope).await;
            // Read until the server has been quiet for a while.
            while let Ok(Some(incoming)) = tokio::time::timeout(Duration::from_millis(500), daemon.agent.as_mut().unwrap().incoming.recv()).await {
                daemon.on_incoming(incoming).await;
            }
        }

        let ended = ended.lock().unwrap().clone();
        daemon.signal.kill().await;
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(ended, ["102"], "/stop ends the stopped turn's command and no other");
    }
}
