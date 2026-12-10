//! `ragon-signal serve`: the daemon (specs/DREAMFERENCE_RAGON_SIGNAL.md §2, §8). It runs
//! signal-cli as a child, keeps one connection to `ragon web`, and carries out what the conversation
//! (`bridge.rs`) decides. Nothing here decides anything: every rule is in `gate.rs` and `bridge.rs`.

use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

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
use crate::bridge::StatusLine;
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
use crate::rpc;
use crate::rpc::Launch;
use crate::rpc::SignalCli;
use crate::state;
use crate::state::Config;
use crate::state::Conversation;
use crate::bridge::Delivery;
use crate::timing;
use crate::timing::Timing;

/// Waits between attempts to reach `ragon web`.
const BACKOFF_S: [u64; 5] = [1, 2, 5, 10, 30];
/// The conversation's disappearing-message timer, set once the owner pairs: one week.
const DISAPPEARING_S: u64 = 7 * 24 * 3600;
/// How often the air-gap level is asked for.
const AIRGAP_EVERY: Duration = Duration::from_secs(5);
/// Edits of one status line, the answer's included: Signal's clients keep at most ten versions of
/// a message (§19.8).
const STATUS_EDITS: u32 = 8;

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// What a failed write of a refusal or decline ends: the link it was meant for, and no other.
#[derive(Debug, PartialEq, Eq)]
enum OnFailedReply {
    DropAnswers,
    Disconnect,
}

fn on_failed_reply(answers: bool) -> OnFailedReply {
    if answers { OnFailedReply::DropAnswers } else { OnFailedReply::Disconnect }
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

struct Daemon {
    state_dir: PathBuf,
    runtime_dir: Option<PathBuf>,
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
    signal: SignalCli,
    gate: Gate,
    bridge: Bridge,
    translator: Translator,
    agent: Option<Agent>,
    /// The answers-only link (GR-9), when this bridge holds a session for it: a stranger's tag runs
    /// on it and nowhere else. `None` means a stranger's tag starts nothing (fail closed).
    answers: Option<Agent>,
    answers_translator: Translator,
    next_answers_ms: u64,
    attempts: usize,
    next_attempt_ms: u64,
    last_owner_message_ms: Option<u64>,
    last_error: Option<String>,
    /// Whether `ragon web` has told the bridge the air-gap level yet. Until it has, messages are
    /// held, not acted on: at a user-level `on` the bridge must send nothing, not even a receipt,
    /// and it cannot know the level any other way (§11).
    airgap_known: bool,
    held: Vec<Value>,
    /// The owner's attachments waiting for their turn's upload; every other downloaded one is
    /// deleted on arrival (§19.1).
    held_attachments: HashSet<String>,
    /// The last Night Shift report sent (§19.7), and whether reports come here at all.
    night_seen: Option<String>,
    night_reports: bool,
    /// The last scheduled automation report stamp sent (AUTOMATIONS §4.7), and whether they come here.
    automation_seen: Option<i64>,
    automation_reports: bool,
    /// The last sync notice passed on (RAGON_SYNC §18.3), and whether they come here at all;
    /// the first look after a start only notes the newest.
    sync_seen: Option<u64>,
    sync_notices: bool,
    status: Option<OpenStatus>,
    /// The allowed Signal groups' threads and turns (GR7); never the owner's conversation.
    group_turns: GroupTurns,
    /// What the bridge sent into groups, and the group messages already handled.
    group_memory: groups::Memory,
    /// The question in hand's timing, for the journal (§19.8).
    timing: Option<Timing>,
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
    // one that moved last wins.
    let keep = match held {
        Some(held) if held.last_activity_ms >= local.last_activity_ms => held,
        _ => local,
    };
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

/// Runs until signal-cli exits or the process is stopped. An error makes systemd restart it,
/// except [`Stop::Unlinked`].
pub async fn serve(state_dir: &Path, runtime_dir: Option<&Path>) -> Result<(), Stop> {
    let config = Config::load(state_dir)?;
    // The account binding wins (AUTH §14.1); the device cookie stays as the fallback until the
    // migration has seen the binding answer and revoked the old device.
    let (cookie, fallback_cookie) = match state::load_binding(state_dir) {
        Some(binding) => (binding.credential(), state::load_cookie(state_dir)),
        None => (state::load_cookie(state_dir).ok_or_else(|| "the bridge is not paired with `ragon web` (run `ragon signal setup`)".to_string())?, None),
    };
    let conversation = open_conversation(state_dir, config.port, &cookie).await?;
    let conversation_out = conversation_writer(config.port, &cookie);
    let launch = Launch::json_rpc(
        config.signal_cli.clone(),
        &state_dir.join("signal-cli"),
        &config.account,
        config.signal_cli_env.clone(),
    );
    let (signal, mut messages) = SignalCli::spawn(&launch).map_err(|err| Stop::Failed(format!("could not start signal-cli ({}): {err}", config.signal_cli.display())))?;
    let mut gate = Gate::new(config.owner.clone());
    gate.binding = config.binding.clone();
    gate.restore_seen(&conversation.seen);
    gate.ignored = conversation.ignored;
    gate.identity_refusals = conversation.identity_refusals;
    let info = Info { node: config.node.clone(), bridge_version: env!("CARGO_PKG_VERSION").to_string(), signal_cli_version: config.signal_cli_version.clone() };
    let mut bridge = Bridge::new(conversation.current.clone(), conversation.recent.clone(), info);
    bridge.last_activity_ms = conversation.last_activity_ms;
    // Note to Self shows no typing: a status line shows the work instead (§19.8).
    bridge.status_line = matches!(config.mode, Mode::Linked { .. });
    bridge.delivery = config.delivery;
    let mut daemon = Daemon {
        state_dir: state_dir.to_path_buf(),
        runtime_dir: runtime_dir.map(Path::to_path_buf),
        config,
        cookie,
        fallback_cookie,
        conversation_out,
        binding_answered_ms: None,
        signal,
        gate,
        bridge,
        translator: Translator::default(),
        agent: None,
        answers: None,
        answers_translator: Translator::default(),
        next_answers_ms: 0,
        attempts: 0,
        next_attempt_ms: 0,
        last_owner_message_ms: None,
        last_error: None,
        airgap_known: false,
        group_turns: GroupTurns::default(),
        group_memory: groups::Memory::default(),
        held: Vec::new(),
        held_attachments: HashSet::new(),
        night_seen: conversation.night_seen.clone(),
        night_reports: true,
        automation_seen: conversation.automation_seen,
        automation_reports: true,
        sync_seen: None,
        sync_notices: true,
        status: None,
        timing: None,
    };
    daemon.sweep_attachments(SystemTime::now());
    daemon.poll_airgap().await;
    daemon.poll_settings().await;
    eprintln!("ragon-signal {}: started ({} mode)", env!("CARGO_PKG_VERSION"), match daemon.config.mode { Mode::Dedicated => "dedicated", Mode::Linked { .. } => "linked" });
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut airgap = tokio::time::interval(AIRGAP_EVERY);
    let mut stop = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).map_err(|err| Stop::Failed(err.to_string()))?;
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
                } else if daemon.unallowed_group(&params) {
                    // Read and dropped: a group the owner has not allowed is not even held.
                    let downloaded = envelope::attachment_ids(&params);
                    daemon.forget(&downloaded);
                } else {
                    daemon.held.push(params);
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
            incoming = async {
                match daemon.answers.as_mut() {
                    Some(agent) => agent.incoming.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                daemon.on_answers_incoming(incoming.unwrap_or(Incoming::Closed)).await;
            }
            _ = tick.tick() => {
                if daemon.unlinked() {
                    daemon.signal.kill().await;
                    return Err(Stop::Unlinked);
                }
                let now = now_ms();
                if daemon.agent.is_none() && now >= daemon.next_attempt_ms {
                    daemon.connect().await;
                }
                if daemon.agent.is_some() && daemon.answers.is_none() && now >= daemon.next_answers_ms {
                    daemon.connect_answers().await;
                }
                let actions = daemon.bridge.on_tick(now);
                daemon.carry_out(actions).await;
                if now / 1000 % 5 == 0 {
                    daemon.write_status(true);
                }
                if now / 1000 % 60 == 0 {
                    daemon.sweep_attachments(SystemTime::now());
                    daemon.poll_settings().await;
                }
                if now / 1000 % 300 == 150 {
                    daemon.push_reports().await;
                    daemon.push_automation_reports().await;
                }
                if now / 1000 % 30 == 20 {
                    daemon.push_sync_notices().await;
                }
            }
            _ = airgap.tick() => daemon.poll_airgap().await,
            _ = stop.recv() => {
                daemon.save_conversation();
                daemon.flush_conversation().await;
                daemon.write_status(false);
                daemon.signal.kill().await;
                return Ok(());
            }
        }
    }
}

impl Daemon {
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
            self.bridge.new_thread_after_ms = settings.new_thread_after_ms;
            self.bridge.limits = crate::limits::Limits::from_settings(&settings);
            self.night_reports = settings.night_reports;
            self.automation_reports = settings.automation_reports;
            self.sync_notices = settings.sync_notices;
        }
    }

    /// Night Shift's morning reports since the last one sent, into the conversation (§19.7); the
    /// first look after a fresh start only notes the newest, so nothing old is repeated. Not at
    /// `/airgapped on`, and not when `[chat] night_report_to` leaves Signal out.
    async fn push_reports(&mut self) {
        if !self.night_reports || self.bridge.airgapped() || self.config.owner.is_none() {
            return;
        }
        let after = self.night_seen.clone().unwrap_or_default();
        let Ok(value) = agent::web_json(self.config.port, &self.cookie, &format!("/api/night/reports?after={after}"), None).await else { return };
        if self.night_seen.is_none() {
            self.night_seen = value.get("latest").and_then(Value::as_str).map(str::to_string).or_else(|| Some(String::new()));
            self.save_conversation();
            return;
        }
        for report in value.get("reports").and_then(Value::as_array).cloned().unwrap_or_default() {
            let (Some(name), Some(text)) = (report.get("name").and_then(Value::as_str), report.get("text").and_then(Value::as_str)) else { continue };
            let reply = crate::format::reply(&format!("**Night Shift's report** ({})\n\n{text}", name.trim_end_matches(".md")));
            self.carry_out(vec![Action::Reply(reply)]).await;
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
        let Ok(value) = agent::web_json(self.config.port, &self.cookie, &format!("/api/automations/reports?after={after}"), None).await else { return };
        if value.get("airgapped") == Some(&Value::Bool(true)) {
            return;
        }
        let latest = value.get("latest").and_then(Value::as_i64).unwrap_or(after);
        if self.automation_seen.is_none() {
            self.automation_seen = Some(latest);
            self.save_conversation();
            return;
        }
        let mut next_seen = after;
        for report in value.get("reports").and_then(Value::as_array).cloned().unwrap_or_default() {
            let Some(text) = crate::bridge::auto_report_text(&report) else { continue };
            let reply = crate::format::reply(&text);
            self.carry_out(vec![Action::Reply(reply)]).await;
            if let Some(stamp) = report.get("stamp_ms").or_else(|| report.get("ended_at_ms")).and_then(Value::as_i64) {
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
        let after = self.sync_seen.unwrap_or(0);
        let Ok(value) = agent::web_json(self.config.port, &self.cookie, &format!("/api/sync/notices?after={after}"), None).await else { return };
        if self.sync_seen.is_none() {
            self.sync_seen = Some(value.get("latest").and_then(Value::as_u64).unwrap_or(0));
            return;
        }
        for notice in value.get("notices").and_then(Value::as_array).cloned().unwrap_or_default() {
            let (Some(seq), Some(text)) = (notice.get("seq").and_then(Value::as_u64), notice.get("text").and_then(Value::as_str)) else { continue };
            let reply = crate::format::reply(&format!("{text} (open Other devices in Ragon)"));
            self.carry_out(vec![Action::Reply(reply)]).await;
            self.sync_seen = Some(seq);
        }
    }

    /// Asks `ragon web` for the air-gap level; the first answer also releases held messages.
    async fn poll_airgap(&mut self) {
        let Ok(on) = agent::airgap_level(self.config.port, &self.cookie).await else { return };
        let actions = self.bridge.on_airgap(on, now_ms());
        self.carry_out(actions).await;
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
            for params in std::mem::take(&mut self.held) {
                self.on_signal(params).await;
            }
        }
    }

    async fn connect(&mut self) {
        match Connection::open(self.config.port, &self.cookie).await {
            Ok((mut connection, incoming)) => {
                let starting = connection.call(json!({ "type": "work/start" })).await.ok();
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
                    self.note_error("ragon web refused the binding key; answering with the device cookie until the binding is fixed".to_string());
                    return;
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

    /// Opens the answers-only link with its own session. Failing leaves it closed, and a stranger's tag
    /// is dropped until it opens.
    async fn connect_answers(&mut self) {
        self.next_answers_ms = now_ms() + 10_000;
        // The session is minted by `ragon web` for this bridge's verified credential, never read from a file.
        let cookie = match agent::answers_session(self.config.port, &self.cookie).await {
            Ok(cookie) => cookie,
            Err(err) => return self.note_error(format!("the answers-only link is not open: {err}")),
        };
        match Connection::open(self.config.port, &cookie).await {
            Ok((mut connection, incoming)) => {
                let starting = connection.call(json!({ "type": "work/start" })).await.ok();
                self.answers_translator = Translator::default();
                self.answers = Some(Agent { connection, incoming, starting });
            }
            Err(err) => self.note_error(format!("the answers-only link is not open: {err}")),
        }
    }

    /// The answers-only link ended: its threads are forgotten, the owner's and the members' are not.
    fn drop_answers(&mut self) {
        self.answers = None;
        self.group_turns.reset_answers();
    }

    async fn on_answers_incoming(&mut self, incoming: Incoming) {
        match incoming {
            Incoming::Closed => self.drop_answers(),
            Incoming::Answer { call, error } => {
                let Some(agent) = self.answers.as_mut() else { return };
                if agent.starting != Some(call) {
                    return;
                }
                agent.starting = None;
                let mut sent = error.is_none();
                if sent {
                    for message in agent::handshake().into_iter().skip(1) {
                        sent &= agent.connection.call(message).await.is_ok();
                    }
                }
                if !sent {
                    self.drop_answers();
                }
            }
            Incoming::Message(message) => {
                for translated in self.answers_translator.read(&message) {
                    match translated {
                        Translated::GroupThread { group, result } => {
                            let todo = self.group_turns.opened(&group, true, result);
                            self.carry_out_groups(todo).await;
                        }
                        // Only a stranger's lane hears this link; any other event is dropped, never the owner's bridge's.
                        Translated::Event(event) if self.group_turns.owns_event(&event, true) => {
                            let todo = self.group_turns.event(true, &event);
                            self.carry_out_groups(todo).await;
                        }
                        Translated::Event(_) => {}
                        Translated::Respond(response) => {
                            if let Some(agent) = self.answers.as_mut() {
                                let _ = agent.connection.send(response).await;
                            }
                        }
                    }
                }
            }
        }
    }

    async fn disconnect(&mut self) {
        self.group_turns.reset();
        self.answers = None;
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
                let starting = self.agent.as_ref().and_then(|a| a.starting);
                if starting == Some(call) {
                    if let Some(error) = error {
                        self.note_error(format!("ragon web could not reach the agent's server: {error}"));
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
                    self.note_error(format!("ragon web refused a message: {error}"));
                }
            }
            Incoming::Message(message) => {
                for translated in self.translator.read(&message) {
                    match translated {
                        Translated::GroupThread { group, result } => {
                            let todo = self.group_turns.opened(&group, false, result);
                            self.carry_out_groups(todo).await;
                        }
                        // A group thread's event is the group's, never the owner conversation's.
                        Translated::Event(event) if self.group_turns.owns_event(&event, false) => {
                            let todo = self.group_turns.event(false, &event);
                            self.carry_out_groups(todo).await;
                        }
                        Translated::Event(event) => {
                            self.time_event(&event);
                            let actions = self.bridge.on_agent(event, now_ms());
                            self.carry_out(actions).await;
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

    /// Whether this notification is a message of a group the owner has not allowed (or one the
    /// bridge cannot read as a tag): such a message is dropped on arrival, before anything holds it.
    fn unallowed_group(&self, params: &Value) -> bool {
        let own = envelope::OwnAccount { uuid: self.config.own_uuid.as_deref(), number: Some(self.config.account.as_str()) };
        // A bridge with a number of its own keeps 0.9.10's path: the gate counts the group message.
        if !self.linked() {
            return false;
        }
        match envelope::parse(params, own) {
            Some(envelope::Envelope { body: envelope::Body::Group(message), .. }) => !groups::Groups::load(&self.state_dir).is_allowed(&message.group_id),
            _ => false,
        }
    }

    /// One message of a group (GR7, §6.1). The bridge has read it; `groups::decide` says whether it
    /// is a tag of an allowed group by someone who may ask. Everything else leaves no trace.
    async fn on_group(&mut self, envelope: &envelope::Envelope, message: &envelope::GroupMessage) {
        // A bridge with a number of its own is in none of the owner's groups: the message is only
        // counted, as the gate always did (`strangersIgnored`), and nothing else is done with it.
        if !self.linked() {
            self.gate.ignored += 1;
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
        let decision = groups::decide(&allowed, &mut self.group_memory, linked, own, envelope.source_uuid.as_deref(), envelope.timestamp, now_ms(), message);
        if let groups::Decision::Turn { group, text, role, .. } = decision {
            // A stranger's tag runs on the answers-only link or not at all (GR-9, fail closed).
            let answers = role == groups::Role::AnswersOnly;
            if answers && !self.answers.as_ref().is_some_and(|a| a.starting.is_none()) {
                return;
            }
            let todo = self.group_turns.message(&group, answers, &text);
            self.carry_out_groups(todo).await;
        }
    }

    /// Carries out what the group turns decided.
    async fn carry_out_groups(&mut self, todo: Vec<Do>) {
        for item in todo {
            match item {
                Do::OpenThread { group, answers } => self.group_request(answers, &group, "thread/start", json!({ "prompt": "ask" }), Pending::OpenGroupThread { group: group.clone() }).await,
                Do::StartTurn { group, answers, thread, text } => {
                    // A thread at `/airgapped on`, or whose level cannot be read, gets nothing.
                    if self.bridge.airgapped() || agent::thread_airgap(self.config.port, &self.cookie, &thread).await != Ok(false) {
                        self.group_turns.give_up(&group, answers);
                        continue;
                    }
                    let input = agent::turn_input(&text, &[]);
                    self.group_request(answers, &group, "turn/start", json!({ "threadId": thread, "input": input }), Pending::StartTurn { thread: thread.clone() }).await;
                }
                Do::Send { group, parts } => {
                    if self.bridge.airgapped() {
                        continue;
                    }
                    for part in parts {
                        match self.signal.call("send", rpc::group_send_params(&group, &part)).await {
                            Ok(result) => self.group_memory.note_sent(&group, rpc::sent_timestamp(&result).unwrap_or_else(now_ms)),
                            Err(err) => {
                                self.note_error(format!("could not send to a Signal group: {err}"));
                                break;
                            }
                        }
                    }
                }
                Do::RefuseTool { id, answers } => {
                    let result = crate::bridge::tool_result(false, "That tool is not available in a group.");
                    self.reply_group(answers, json!({ "id": id, "result": result })).await;
                }
                Do::Decline { id, answers } => {
                    self.reply_group(answers, json!({ "id": id, "result": { "decision": "decline" } })).await;
                }
            }
        }
    }

    /// Answers a tool call or approval on the link it came from. A failed write on the answers-only
    /// link drops that link alone; the owner's link and the members' turns are not torn down for it.
    async fn reply_group(&mut self, answers: bool, message: Value) {
        let Some(agent) = (if answers { self.answers.as_mut() } else { self.agent.as_mut() }) else { return };
        if agent.connection.send(message).await.is_err() {
            match on_failed_reply(answers) {
                OnFailedReply::DropAnswers => self.drop_answers(),
                OnFailedReply::Disconnect => self.disconnect().await,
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
        let Some(envelope) = envelope::parse(&params, own) else {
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
                self.last_owner_message_ms = Some(now);
                let (server_received, server_delivered) = envelope::server_times(&params);
                eprintln!("{}", timing::received_line(message.timestamp, server_received, server_delivered, now));
                let was_busy = self.bridge.is_busy();
                self.held_attachments.extend(message.attachments.iter().map(|a| a.id.clone()));
                let id = message.timestamp;
                let actions = self.bridge.on_message(message, now);
                // Timed from here when it starts work now; one that joins or waits is timed with
                // the question it joins, or from when it is taken from the queue.
                if !was_busy && self.bridge.is_busy() {
                    self.timing = Some(Timing::new(id, now));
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
                    self.note_error(format!("could not set disappearing messages: {err}"));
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
                Err(err) => self.note_error(format!("could not replace the status line, sending the message instead: {err}")),
            }
        }
        match self.signal.call("send", params).await {
            Ok(result) => Some(rpc::sent_timestamp(&result).unwrap_or_else(now_ms)),
            Err(err) => {
                self.note_error(format!("could not send to Signal: {err}"));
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
            self.note_error(format!("could not edit the answer's message; the answer will come whole: {err}"));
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
    }

    async fn carry_out_one(&mut self, action: Action) {
        let owner = self.owner();
        match action {
            Action::Reply(reply) => {
                let mut acked = None;
                for part in &reply.parts {
                    let sent = self.send_with(part, &[]).await;
                    acked = acked.or(sent);
                }
                if acked.is_some() && self.cookie.starts_with(agent::BEARER) && self.last_owner_message_ms.is_some() {
                    self.binding_answered_ms = Some(now_ms());
                }
                self.timed_send(acked);
                if let Some(markdown) = reply.attachment {
                    let path = self.state_dir.join("outbox").join("answer.md");
                    if state::write_private(&path, markdown.as_bytes()).is_ok() {
                        self.send_with(&Styled::plain("answer.md"), &[path.to_string_lossy().into_owned()]).await;
                        let _ = std::fs::remove_file(path);
                    }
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
            Action::StartThread => self.request("thread/start", json!({ "prompt": "chat", "windowTools": [crate::bridge::AUTOMATION_TOOL] }), Pending::OpenThread).await,
            Action::StartAskThread => self.request("thread/start", json!({ "prompt": "ask", "windowTools": [crate::bridge::AUTOMATION_TOOL] }), Pending::OpenThread).await,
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
            Action::AutoWrite { method, path, body, done, call } => {
                let (ok, text) = match agent::web_request_confirmed(self.config.port, &self.cookie, method, &path, body.as_ref(), true).await {
                    Ok(_) => (true, done),
                    Err(err) => (false, format!("Not changed: {err}")),
                };
                if !call.is_null() {
                    self.answer_tool(call, ok, &text).await;
                }
                self.send_text(&Styled::plain(&text)).await;
            }
            Action::ToolView { call, which } => {
                let (ok, text) = match agent::web_json(self.config.port, &self.cookie, "/api/automations", None).await {
                    Ok(value) => {
                        let text = match &which {
                            Some(which) => crate::bridge::auto_show_text(&value, which),
                            None => crate::bridge::auto_list_text(&value),
                        };
                        (true, text.chars().take(crate::bridge::AUTO_REPORT_CHARS).collect::<String>())
                    }
                    Err(err) => (false, format!("Scheduled automations could not be read: {err}")),
                };
                self.answer_tool(call, ok, &text).await;
            }
            Action::Auto(op) => {
                use crate::bridge::AutoOp;
                let text = match op {
                    // Writes are asked first and arrive as `Action::AutoWrite`.
                    AutoOp::Add { .. } | AutoOp::Edit { .. } | AutoOp::Delete(_) => return,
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
                    let base = name.rsplit('/').next().unwrap_or(&name).to_string();
                    let path = self.state_dir.join("outbox").join(&base);
                    if state::write_private(&path, &bytes).is_ok() {
                        self.send_with(&Styled::plain(&base), &[path.to_string_lossy().into_owned()]).await;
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
            Action::ResumeThread(thread) => self.request("thread/resume", json!({ "threadId": thread }), Pending::OpenThread).await,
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
                self.request("turn/start", json!({ "threadId": thread, "input": input }), Pending::StartTurn { thread: thread.clone() }).await;
            }
            Action::Interrupt { thread, turn } => self.request("turn/interrupt", json!({ "threadId": thread, "turnId": turn }), Pending::Other).await,
            Action::AnswerApproval { id, result } => {
                if let Some(agent) = self.agent.as_mut()
                    && agent.connection.send(json!({ "id": id, "result": result })).await.is_err()
                {
                    self.disconnect().await;
                }
            }
            Action::Save => self.save_conversation(),
            Action::CheckUse { thread, title } => {
                let on = agent::thread_airgap(self.config.port, &self.cookie, &thread).await.ok();
                let actions = self.bridge.on_agent(AgentEvent::UseChecked { thread, title, on }, now_ms());
                Box::pin(self.carry_out(actions)).await;
            }
        }
    }

    /// Answers the model's `automation_update` call.
    async fn answer_tool(&mut self, call: Value, success: bool, text: &str) {
        if let Some(agent) = self.agent.as_mut()
            && agent.connection.send(json!({ "id": call, "result": crate::bridge::tool_result(success, text) })).await.is_err()
        {
            self.disconnect().await;
        }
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

    /// A request of a group's lane: a stranger's goes to the answers-only link, and with no such link the
    /// lane is given up and nothing is sent anywhere.
    async fn group_request(&mut self, answers: bool, group: &str, method: &str, params: Value, pending: Pending) {
        if !answers {
            self.request(method, params, pending).await;
            return;
        }
        let Some(agent) = self.answers.as_mut() else {
            self.group_turns.give_up(group, true);
            return;
        };
        match agent.connection.request(method, params).await {
            Ok(id) => self.answers_translator.expect(&id, pending),
            Err(_) => {
                self.drop_answers();
            }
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
            self.held_attachments.remove(&attachment.id);
            let _ = std::fs::remove_file(&local);
            let bytes = match fetched {
                Ok(bytes) => bytes,
                Err(err) => {
                    self.note_error(format!("an attachment could not be read ({}): {err}", attachment.id));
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
                Err(err) => self.note_error(format!("could not save {name} in the thread's folder: {err}")),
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
            let held = self.held_attachments.contains(&name);
            if swept(age, held) {
                let _ = std::fs::remove_file(entry.path());
                self.held_attachments.remove(&name);
            }
        }
    }

    /// Deletes the downloaded attachments of a message the bridge does not act on.
    fn forget(&self, ids: &[String]) {
        for id in ids.iter().filter(|id| !self.held_attachments.contains(*id)) {
            if !id.contains('/') && !id.starts_with('.') {
                let _ = std::fs::remove_file(self.attachments_dir().join(id));
            }
        }
    }

    fn save_conversation(&mut self) {
        let conversation = self.conversation();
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
            // How the bridge reaches `ragon web`: `binding` (the account's key) or `device` (the
            // 0.9.8 device cookie), and when it last answered the owner over the binding.
            "credential": if self.cookie.starts_with(agent::BEARER) { "binding" } else { "device" },
            "bindingAnsweredMs": self.binding_answered_ms,
            "bridgeVersion": env!("CARGO_PKG_VERSION"),
            "signalCliVersion": self.config.signal_cli_version,
            "updatedMs": now_ms(),
        });
        let _ = state::write_status(runtime, &status);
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

    #[test]
    fn a_failed_reply_on_the_answers_only_link_ends_that_link_and_not_the_owners() {
        assert_eq!(on_failed_reply(true), OnFailedReply::DropAnswers);
        assert_eq!(on_failed_reply(false), OnFailedReply::Disconnect);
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

    #[tokio::test]
    async fn automation_reports_push_once_and_respect_airgap_and_setting() {
        use std::os::unix::fs::PermissionsExt;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = std::env::temp_dir().join(format!("ragon-signal-autorep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = dir.join("state");
        std::fs::create_dir_all(state.join("signal-cli")).unwrap();
        let log = dir.join("sent.log");
        let cli = dir.join("fake-signal-cli");
        let script = format!(
            "#!/bin/sh\nwhile IFS= read -r line; do\n  printf '%s\\n' \"$line\" >> '{}'\n  id=$(printf '%s' \"$line\" | sed -n 's/.*\"id\":\\([0-9]*\\).*/\\1/p')\n  [ -n \"$id\" ] && printf '{{\"jsonrpc\":\"2.0\",\"result\":{{}},\"id\":%s}}\\n' \"$id\"\ndone\n",
            log.display()
        );
        std::fs::write(&cli, script).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();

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
                        "latest": 500
                    })
                } else if first.starts_with("GET /api/automations/reports?after=500 ") {
                    json!({
                        "reports": [{ "run_id": "run-2", "stamp_ms": 900, "text": "**Audit** (app)\nTwo issues\nragon://automations/run-2" }],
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

        let config = Config {
            mode: Mode::Dedicated,
            account: "+15550000".to_string(),
            own_uuid: Some("bridge".to_string()),
            owner: Some(crate::gate::Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() }),
            binding: None,
            port,
            node: "test-node".to_string(),
            signal_cli: cli.clone(),
            signal_cli_env: vec![],
            signal_cli_version: "0.14.9".to_string(),
            vision: false,
            instance: None,
            user: None,
            delivery: crate::bridge::Delivery::Messages,
        };
        let launch = Launch::json_rpc(cli, &state.join("signal-cli"), &config.account, vec![]);
        let (signal, _rx) = SignalCli::spawn(&launch).unwrap();
        let info = Info { node: "test-node".to_string(), bridge_version: "0.1.0".to_string(), signal_cli_version: "0.14.9".to_string() };
        let mut bridge = Bridge::new(None, vec![], info);
        bridge.on_airgap(false, 0);
        let (conversation_out, _conversation_rx) = tokio::sync::watch::channel(None);
        let mut daemon = Daemon {
            state_dir: state.clone(),
            runtime_dir: None,
            config: config.clone(),
            cookie: "ragon_device=test".to_string(),
            fallback_cookie: None,
            conversation_out,
            binding_answered_ms: None,
            signal,
            gate: Gate::new(config.owner),
            bridge,
            translator: Translator::default(),
            agent: None,
            answers: None,
            answers_translator: Translator::default(),
            next_answers_ms: 0,
            attempts: 0,
            next_attempt_ms: 0,
            last_owner_message_ms: None,
            last_error: None,
            airgap_known: true,
            group_turns: GroupTurns::default(),
            group_memory: groups::Memory::default(),
            held: Vec::new(),
            held_attachments: HashSet::new(),
            night_seen: None,
            night_reports: true,
            automation_seen: None,
            automation_reports: true,
            sync_seen: None,
            sync_notices: true,
            status: None,
            timing: None,
        };

        // First look notes `latest` (500) without sending old reports.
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

    /// A websocket peer that accepts one connection, then (when `hold` is false) drops it at once.
    async fn ws_connection(hold: bool) -> Agent {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await
                && let Ok(mut socket) = tokio_tungstenite::accept_async(stream).await
            {
                if hold {
                    while futures::StreamExt::next(&mut socket).await.is_some() {}
                } else {
                    drop(socket);
                }
            }
        });
        let (connection, incoming) = Connection::open(port, "ragon_device=test").await.unwrap();
        Agent { connection, incoming, starting: None }
    }

    /// A failed write of a refusal on the answers-only link, during an owner's turn, drops that link
    /// and its lanes only: the owner's link and the owner's turn survive (`reply_group` itself).
    #[tokio::test]
    async fn reply_group_failing_on_the_answers_link_keeps_the_owner_link_and_turn() {
        let dir = std::env::temp_dir().join(format!("ragon-signal-replygroup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("state")).unwrap();
        let cli = dir.join("fake-signal-cli");
        std::fs::write(&cli, "#!/bin/sh\ncat >/dev/null\n").unwrap();
        std::fs::set_permissions(&cli, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let config = Config {
            mode: Mode::Dedicated,
            account: "+15550000".to_string(),
            own_uuid: Some("bridge".to_string()),
            owner: Some(crate::gate::Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() }),
            binding: None,
            port: 1,
            node: "test-node".to_string(),
            signal_cli: cli.clone(),
            signal_cli_env: vec![],
            signal_cli_version: "0.14.9".to_string(),
            vision: false,
            instance: None,
            user: None,
            delivery: crate::bridge::Delivery::Messages,
        };
        let launch = Launch::json_rpc(cli, &dir.join("state").join("signal-cli"), &config.account, vec![]);
        let (signal, _rx) = SignalCli::spawn(&launch).unwrap();
        let info = Info { node: "test-node".to_string(), bridge_version: "0.1.0".to_string(), signal_cli_version: "0.14.9".to_string() };
        let mut bridge = Bridge::new(None, vec![], info);
        bridge.on_airgap(false, 0);
        let (conversation_out, _conversation_rx) = tokio::sync::watch::channel(None);
        let mut daemon = Daemon {
            state_dir: dir.join("state"),
            runtime_dir: None,
            config: config.clone(),
            cookie: "ragon_device=test".to_string(),
            fallback_cookie: None,
            conversation_out,
            binding_answered_ms: None,
            signal,
            gate: Gate::new(config.owner),
            bridge,
            translator: Translator::default(),
            agent: Some(ws_connection(true).await),
            answers: Some(ws_connection(false).await),
            answers_translator: Translator::default(),
            next_answers_ms: 0,
            attempts: 0,
            next_attempt_ms: 0,
            last_owner_message_ms: None,
            last_error: None,
            airgap_known: true,
            group_turns: GroupTurns::default(),
            group_memory: groups::Memory::default(),
            held: Vec::new(),
            held_attachments: HashSet::new(),
            night_seen: None,
            night_reports: true,
            automation_seen: None,
            automation_reports: true,
            sync_seen: None,
            sync_notices: true,
            status: None,
            timing: None,
        };
        let _ = daemon.group_turns.message("owner-group", false, "owner turn");
        let _ = daemon.group_turns.message("stranger-group", true, "stranger turn");
        assert!(daemon.group_turns.has_lane("owner-group", false) && daemon.group_turns.has_lane("stranger-group", true));
        // The peer is gone; a write may succeed into the buffer once or twice before it fails.
        for _ in 0..50 {
            daemon.reply_group(true, json!({ "id": 1, "result": { "decision": "decline" } })).await;
            if daemon.answers.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(daemon.answers.is_none(), "the failed write drops the answers-only link");
        assert!(daemon.agent.is_some(), "the owner's link survives it");
        assert!(daemon.group_turns.has_lane("owner-group", false), "the owner's turn survives it");
        assert!(!daemon.group_turns.has_lane("stranger-group", true), "the strangers' lanes go with their link");
        // Bypass guard: a failed write on the OWNER's link does disconnect it.
        daemon.agent = Some(ws_connection(false).await);
        for _ in 0..50 {
            daemon.reply_group(false, json!({ "id": 2, "result": { "decision": "decline" } })).await;
            if daemon.agent.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(daemon.agent.is_none(), "the owner's own failed write still disconnects it");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
