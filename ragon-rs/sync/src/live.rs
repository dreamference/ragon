//! The sync agent as a host (specs/DREAMFERENCE_RAGON_SYNC.md §18.1): one more client of every
//! app-server that listens on a Unix socket on this machine, so a turn running there is followed
//! live from other devices and answered from them.
//!
//! - **Which servers.** Codex's control socket (`$CODEX_HOME/app-server-control/app-server-control.sock`),
//!   which a TUI started while a server listens there runs on (Phase 0, §16.3), and `ragon web`'s
//!   socket. The agent never starts a server: with neither listening it hosts nothing, and the
//!   device is online only through another host (the desktop app).
//! - **Following.** Every few seconds it asks each server which threads are loaded and attaches to
//!   each with `thread/resume` and no history, which subscribes without a second writer. What the
//!   server says about them (`sync_live::FOLLOWED`, and the server requests that name a thread)
//!   goes to the hub, batched every 100 ms.
//! - **Answering.** A command from the hub becomes the request the user would have made here, and
//!   passes this machine's own copy of `policy.json` first (`Policy::vet_outgoing`, with the server
//!   requests still waiting): an approval only for one that waits, a new thread under the same
//!   rules as any other. How it went goes back to the hub.
//! - **Kept threads.** A thread under a folder in `[sync] exclude` or a throwaway (`ephemeral`, a
//!   subagent's) is neither followed nor driven: a message, a stop or an approval about it is
//!   refused, and an approval's thread is the one its request was asked in, never the hub's word.
//!   The desktop app's host (`desktop/electron/src/sync-host.ts`) refuses the same.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::fs::File;
use std::fs::OpenOptions;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use futures::SinkExt;
use futures::StreamExt;
use ragon_web_server::approvals::Asked;
use ragon_web_server::app_server::AppServer;
use ragon_web_server::app_server::Launch;
use ragon_web_server::ask;
use ragon_web_server::auth;
use ragon_web_server::policy::Policy;
use ragon_web_server::sync_live::ANSWER_THERE;
use ragon_web_server::sync_live::ANSWERABLE;
use ragon_web_server::sync_live::FOLLOWED;
use ragon_web_server::sync_live::Known;
use ragon_web_server::sync_live::cut;
use ragon_web_server::sync_live::may_answer;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;

use crate::client::HubClient;
use crate::config::Settings;
use crate::config::sync_dir;

/// How often the servers are asked which threads are loaded, and the sockets tried again.
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// How long a request to a server may take.
const ANSWER_WITHIN: Duration = Duration::from_secs(60);
/// The largest event passed on whole; of a bigger one the hub gets the stub it would keep.
const EVENT_CAP: usize = 256 << 10;
/// How the launcher's line begins when it stops a turn whose model node fell silent (`STOPPED` in
/// ../../src/node_silence.rs); the desktop app's host has the same words.
const STOPPED: &str = "The turn was stopped: ";

/// Whether a notification is passed on: a followed one, or the one warning another device needs,
/// why its turn was stopped.
fn followed(method: &str, message: &Value) -> bool {
    FOLLOWED.contains(&method) || (method == "warning" && message.pointer("/params/message").and_then(Value::as_str).is_some_and(|text| text.starts_with(STOPPED)))
}

/// One event as the hub takes it. A request says that it is whole: every connection of this agent
/// asks for `experimentalApi`, without which the app-server leaves permissions out.
fn posted(thread: &str, message: Value) -> Value {
    if message.get("id").is_some() {
        json!({ "thread": thread, "message": message, "whole": true })
    } else {
        json!({ "thread": thread, "message": message })
    }
}

/// The refusal of a command about a thread kept on this device; the desktop app's host says the same.
const KEPT: &str = "this thread is kept on this device";

/// Whether a thread the server described leaves this device: not a throwaway, and not under an
/// excluded folder (with folders excluded, a thread whose folder is unknown counts as excluded).
fn leaves(settings: &Settings, thread: &Value) -> bool {
    let throwaway = thread.get("ephemeral") == Some(&Value::Bool(true)) || thread.get("parentThreadId").is_some_and(Value::is_string);
    let cwd = thread.get("cwd").and_then(Value::as_str).filter(|cwd| !cwd.is_empty());
    !throwaway && cwd.map_or(settings.exclude.is_empty(), |cwd| !settings.excluded(cwd))
}

/// The sockets an app-server of this machine may listen on.
pub fn sockets(codex_home: &Path) -> Vec<PathBuf> {
    vec![
        codex_home.join("app-server-control").join("app-server-control.sock"),
        ragon_web_server::app_server::default_socket(&ragon_web_server::auth::state_dir(codex_home)),
    ]
}

struct Waiting {
    sender: oneshot::Sender<Value>,
    attach: Option<String>,
}

impl Waiting {
    fn new(sender: oneshot::Sender<Value>, method: &str, params: &Value) -> Self {
        let attach = if method == "thread/resume" {
            params.get("threadId").and_then(Value::as_str).map(str::to_string)
        } else {
            None
        };
        Self { sender, attach }
    }
}

/// What a server connection shares with its reader.
#[derive(Default)]
struct Shared {
    /// Server requests waiting for an answer, by id as JSON text (what the policy checks).
    pending: Mutex<HashSet<String>>,
    /// The same requests, whole, with their thread: what an approval is checked against.
    requests: Mutex<HashMap<String, (String, Value)>>,
    /// What each approval waiting asks for: held from the check of an answer until it is sent.
    asked: Mutex<Asked>,
    /// Answers awaited, by request id.
    waiting: Mutex<HashMap<String, Waiting>>,
    /// Threads attached, with their folder.
    attached: Mutex<BTreeMap<String, String>>,
    /// Loaded threads the server described and this connection deliberately did not attach.
    kept: Mutex<HashSet<String>>,
    /// The turn running in each thread.
    turns: Mutex<HashMap<String, String>>,
    /// The command items of each thread's latest turn that started one, with that turn: what a stop
    /// ends with it.
    commands: Mutex<HashMap<String, (String, Vec<String>)>>,
    /// Completions seen by the connection reader before a resume snapshot.
    completed: Mutex<HashMap<String, HashSet<String>>>,
    /// The `[sync]` settings of the last look: which threads are kept here.
    settings: Mutex<Settings>,
    closed: Mutex<bool>,
}

/// One connection to one app-server.
pub struct Connection {
    socket: PathBuf,
    out: mpsc::UnboundedSender<Message>,
    shared: Arc<Shared>,
    next: Mutex<u64>,
}

impl Connection {
    /// Connects and initializes; what the server says goes to `events` (thread, message).
    pub async fn open(socket: &Path, events: mpsc::UnboundedSender<(String, Value)>) -> Result<Arc<Connection>, String> {
        let server = AppServer::new(socket.to_path_buf(), Launch { ragon: PathBuf::new(), env: Vec::new(), log: PathBuf::new() });
        let upstream = server.connect_once().await.map_err(|err| err.to_string())?;
        let (mut sink, mut stream) = upstream.split();
        let (out, mut outgoing) = mpsc::unbounded_channel::<Message>();
        tokio::spawn(async move {
            while let Some(message) = outgoing.recv().await {
                if sink.send(message).await.is_err() {
                    break;
                }
            }
        });
        let shared = Arc::new(Shared::default());
        let reader = shared.clone();
        tokio::spawn(async move {
            while let Some(Ok(frame)) = stream.next().await {
                let Message::Text(text) = frame else { continue };
                let Ok(value) = serde_json::from_str::<Value>(&text) else { continue };
                Connection::incoming(&reader, value, &events);
            }
            *reader.closed.lock().unwrap_or_else(|p| p.into_inner()) = true;
            for (_, waiter) in reader.waiting.lock().unwrap_or_else(|p| p.into_inner()).drain() {
                let _ = waiter.sender.send(json!({ "error": { "message": "the server closed the connection" } }));
            }
        });
        let connection = Arc::new(Connection { socket: socket.to_path_buf(), out, shared, next: Mutex::new(0) });
        // Without `experimentalApi` the app-server leaves `additionalPermissions` out of what it asks.
        let info = json!({
            "clientInfo": { "name": "ragon-sync", "title": null, "version": env!("CARGO_PKG_VERSION") },
            "capabilities": { "experimentalApi": true },
        });
        connection.raw_request("initialize", info).await?;
        connection.send_raw(json!({ "method": "initialized" }))?;
        Ok(connection)
    }

    fn incoming(shared: &Shared, value: Value, events: &mpsc::UnboundedSender<(String, Value)>) {
        let method = value.get("method").and_then(Value::as_str).map(str::to_string);
        let id = value.get("id").cloned();
        let thread = value.pointer("/params/threadId").and_then(Value::as_str).map(str::to_string);
        // What a request ends is over for those who follow, too, whoever answers the newer one.
        for ended in shared.asked.lock().unwrap_or_else(|p| p.into_inner()).take(&value) {
            shared.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&ended.key);
            shared.requests.lock().unwrap_or_else(|p| p.into_inner()).remove(&ended.key);
            let _ = events.send((ended.thread.clone(), ended.notice()));
        }
        match (method, id) {
            (None, Some(id)) => {
                if let Some(waiter) = shared.waiting.lock().unwrap_or_else(|p| p.into_inner()).remove(&id.to_string()) {
                    if let Some(thread) = waiter.attach {
                        Self::attach_from_answer(shared, &thread, &value, events);
                    }
                    let _ = waiter.sender.send(value);
                }
            }
            (Some(method), Some(id)) => {
                shared.pending.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string());
                if let Some(thread) = thread {
                    shared.requests.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), (thread.clone(), value.clone()));
                    let _ = method;
                    let _ = events.send((thread, value));
                }
            }
            (Some(method), None) => {
                match method.as_str() {
                    "turn/started" => {
                        if let (Some(thread), Some(turn)) = (&thread, value.pointer("/params/turn/id").and_then(Value::as_str)) {
                            shared.turns.lock().unwrap_or_else(|p| p.into_inner()).insert(thread.clone(), turn.to_string());
                        }
                    }
                    "item/started" if value.pointer("/params/item/type").and_then(Value::as_str) == Some("commandExecution") => {
                        if let (Some(thread), Some(turn), Some(item)) = (&thread, value.pointer("/params/turnId").and_then(Value::as_str), value.pointer("/params/item/id").and_then(Value::as_str)) {
                            let mut commands = shared.commands.lock().unwrap_or_else(|p| p.into_inner());
                            let started = commands.entry(thread.clone()).or_default();
                            if started.0 != turn {
                                *started = (turn.to_string(), Vec::new());
                            }
                            started.1.push(item.to_string());
                        }
                    }
                    "turn/completed" => {
                        if let Some(thread) = &thread {
                            let ended = value.pointer("/params/turn/id").and_then(Value::as_str);
                            if let Some(ended) = ended {
                                shared.completed.lock().unwrap_or_else(|p| p.into_inner())
                                    .entry(thread.clone()).or_default().insert(ended.to_string());
                            }
                            let mut turns = shared.turns.lock().unwrap_or_else(|p| p.into_inner());
                            if ended.is_none() || turns.get(thread).map(String::as_str) == ended {
                                turns.remove(thread);
                            }
                        }
                    }
                    "thread/closed" => {
                        if let Some(thread) = &thread {
                            shared.kept.lock().unwrap_or_else(|p| p.into_inner()).remove(thread);
                        }
                    }
                    "serverRequest/resolved" => {
                        if let Some(id) = value.pointer("/params/requestId") {
                            shared.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id.to_string());
                            shared.requests.lock().unwrap_or_else(|p| p.into_inner()).remove(&id.to_string());
                        }
                    }
                    _ => {}
                }
                if followed(&method, &value)
                    && let Some(thread) = thread
                {
                    let length = value.to_string().len();
                    let value = if length > EVENT_CAP { cut(&thread, &value, length) } else { value };
                    let _ = events.send((thread, value));
                }
            }
            _ => {}
        }
    }

    /// Attach on the reader so the snapshot and the following notifications stay in socket order.
    fn attach_from_answer(shared: &Shared, id: &str, answer: &Value, events: &mpsc::UnboundedSender<(String, Value)>) {
        let Some(thread) = answer.pointer("/result/thread") else { return };
        let settings = shared.settings.lock().unwrap_or_else(|p| p.into_inner());
        if thread.get("id").and_then(Value::as_str) != Some(id) {
            return;
        }
        if !leaves(&settings, thread) {
            shared.kept.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string());
            return;
        }
        shared.kept.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
        let cwd = thread.get("cwd").and_then(Value::as_str).unwrap_or_default().to_string();
        shared.attached.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), cwd);
        let turn = thread.get("turns").and_then(Value::as_array).and_then(|turns| {
            turns.iter().rev().find(|turn| turn["status"] == "inProgress")
        }).and_then(|turn| turn.get("id").and_then(Value::as_str));
        if let Some(turn) = turn {
            let completed = shared.completed.lock().unwrap_or_else(|p| p.into_inner());
            if !completed.get(id).is_some_and(|ids| ids.contains(turn)) {
                shared.turns.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), turn.to_string());
                let _ = events.send((id.to_string(), json!({
                    "method": "turn/started", "params": { "threadId": id, "turn": { "id": turn } }
                })));
            }
        }
    }

    pub fn closed(&self) -> bool {
        *self.shared.closed.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn send_raw(&self, value: Value) -> Result<(), String> {
        self.out.send(Message::Text(value.to_string().into())).map_err(|_| "the server closed the connection".to_string())
    }

    fn next_id(&self) -> Value {
        let mut next = self.next.lock().unwrap_or_else(|p| p.into_inner());
        *next += 1;
        json!(format!("sync-{}", *next))
    }

    async fn await_answer(&self, id: &Value, receiver: oneshot::Receiver<Value>) -> Result<Value, String> {
        let answer = tokio::time::timeout(ANSWER_WITHIN, receiver)
            .await
            .map_err(|_| {
                self.shared.waiting.lock().unwrap_or_else(|p| p.into_inner()).remove(&id.to_string());
                "the server did not answer in time".to_string()
            })?
            .map_err(|_| "the server closed the connection".to_string())?;
        match answer.get("error") {
            Some(error) => Err(error.get("message").and_then(Value::as_str).unwrap_or("the server refused it").to_string()),
            None => Ok(answer.get("result").cloned().unwrap_or(Value::Null)),
        }
    }

    /// A request the agent makes for itself (initialize, listing and attaching): not a user's act.
    async fn raw_request(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id();
        let (sender, receiver) = oneshot::channel();
        self.shared.waiting.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), Waiting::new(sender, method, &params));
        self.send_raw(json!({ "id": id, "method": method, "params": params }))?;
        self.await_answer(&id, receiver).await
    }

    /// A request on behalf of a user on another device: through the policy first, as if typed here.
    async fn user_request(&self, policy: &Policy, codex_home: &Path, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id();
        let (sender, receiver) = oneshot::channel();
        let waiting = Waiting::new(sender, method, &params);
        let vetted = self.vet(policy, codex_home, json!({ "id": id, "method": method, "params": params }))?;
        self.shared.waiting.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), waiting);
        self.send_raw(vetted)?;
        self.await_answer(&id, receiver).await
    }

    /// Ends the thread's background terminals that the stopped `turn` started (the server's interrupt
    /// leaves them running); those of earlier turns keep running.
    async fn end_commands(&self, policy: &Policy, codex_home: &Path, thread: &str, turn: &str) -> Result<(), String> {
        let items = match self.shared.commands.lock().unwrap_or_else(|p| p.into_inner()).get(thread) {
            Some((of, items)) if of == turn => items.clone(),
            _ => return Ok(()),
        };
        let mut ours = Vec::new();
        let mut cursor = Value::Null;
        loop {
            let page = self.user_request(policy, codex_home, "thread/backgroundTerminals/list", json!({ "threadId": thread, "cursor": cursor })).await?;
            for terminal in page["data"].as_array().into_iter().flatten() {
                if terminal["itemId"].as_str().is_some_and(|item| items.iter().any(|ours| ours == item))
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
            self.user_request(policy, codex_home, "thread/backgroundTerminals/terminate", json!({ "threadId": thread, "processId": process })).await?;
        }
        Ok(())
    }

    fn vet(&self, policy: &Policy, codex_home: &Path, message: Value) -> Result<Value, String> {
        let root = ask::root(codex_home);
        let prompts = ask::MessagePrompts {
            root: &root,
            composed: None,
            created: Mutex::new(None),
            airgapped_on: ragon_web_server::server::user_airgap_level().level == ragon_airgapped::Level::On,
            thread_folder: None,
        };
        let mut pending = self.shared.pending.lock().unwrap_or_else(|p| p.into_inner());
        policy.vet_outgoing(&message, &mut pending, &prompts)
    }

    /// Asks which threads are loaded and attaches to those not attached yet. Returns them.
    pub async fn attach_loaded(&self, settings: &Settings) -> BTreeSet<String> {
        {
            let mut previous = self.shared.settings.lock().unwrap_or_else(|p| p.into_inner());
            if previous.exclude != settings.exclude {
                self.shared.kept.lock().unwrap_or_else(|p| p.into_inner()).clear();
            }
            *previous = settings.clone();
        }
        let loaded = self.raw_request("thread/loaded/list", json!({})).await.unwrap_or(Value::Null);
        let ids: Vec<String> = loaded.get("data").and_then(Value::as_array).map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
        let loaded: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
        self.shared.kept.lock().unwrap_or_else(|p| p.into_inner()).retain(|id| loaded.contains(id.as_str()));
        for id in &ids {
            if self.holds(id) || self.shared.kept.lock().unwrap_or_else(|p| p.into_inner()).contains(id) {
                continue;
            }
            let _ = self.raw_request("thread/resume", json!({ "threadId": id })).await;
        }
        let mut attached = self.shared.attached.lock().unwrap_or_else(|p| p.into_inner());
        // A folder excluded since it was attached lets its thread go too.
        attached.retain(|id, cwd| loaded.contains(id.as_str()) && leaves(settings, &json!({ "cwd": cwd })));
        attached.keys().cloned().collect()
    }

    pub fn holds(&self, thread: &str) -> bool {
        self.shared.attached.lock().unwrap_or_else(|p| p.into_inner()).contains_key(thread)
    }

    /// Whether a command may touch a thread: one attached, or one the server describes
    /// (`thread/read`, which loads nothing) as leaving this device. Its folder, or `None` if kept.
    async fn published(&self, thread: &str) -> Option<String> {
        if let Some(cwd) = self.shared.attached.lock().unwrap_or_else(|p| p.into_inner()).get(thread) {
            return Some(cwd.clone());
        }
        let read = self.raw_request("thread/read", json!({ "threadId": thread })).await.unwrap_or(Value::Null);
        let described = read.get("thread").filter(|described| described.get("id").and_then(Value::as_str) == Some(thread)).cloned().unwrap_or(json!({}));
        let settings = self.shared.settings.lock().unwrap_or_else(|p| p.into_inner()).clone();
        leaves(&settings, &described).then(|| described.get("cwd").and_then(Value::as_str).unwrap_or_default().to_string())
    }

    pub fn projects(&self) -> Vec<String> {
        let ask_marker = format!("{}ask{}", std::path::MAIN_SEPARATOR, std::path::MAIN_SEPARATOR);
        let mut folders: Vec<String> =
            self.shared.attached.lock().unwrap_or_else(|p| p.into_inner()).values().filter(|cwd| !cwd.is_empty() && !cwd.contains(&ask_marker)).cloned().collect();
        folders.sort();
        folders.dedup();
        folders
    }

    /// Carries out one command from the hub. Returns the thread it concerned (a new one for `start`).
    pub async fn carry_out(&self, policy: &Policy, codex_home: &Path, command: &Value) -> Result<Option<String>, String> {
        let kind = command.get("kind").and_then(Value::as_str).unwrap_or_default();
        let thread = command.get("thread").and_then(Value::as_str).map(str::to_string);
        let text = command.get("text").and_then(Value::as_str).unwrap_or_default();
        let model = command.get("model").and_then(Value::as_str).filter(|model| !model.is_empty());
        let input = json!([{ "type": "text", "text": text, "text_elements": [] }]);
        match kind {
            "send" => {
                let thread = thread.ok_or("a message names its thread")?;
                self.published(&thread).await.ok_or(KEPT)?;
                if !self.holds(&thread) {
                    self.user_request(policy, codex_home, "thread/resume", json!({ "threadId": thread })).await?;
                    if !self.holds(&thread) {
                        return Err(KEPT.to_string());
                    }
                }
                let running = self.shared.turns.lock().unwrap_or_else(|p| p.into_inner()).get(&thread).cloned();
                match running {
                    Some(turn) => self.user_request(policy, codex_home, "turn/steer", json!({ "threadId": thread, "input": input, "expectedTurnId": turn })).await?,
                    None => {
                        let mut params = json!({ "threadId": thread, "input": input });
                        if let Some(model) = model {
                            params["model"] = json!(model);
                        }
                        self.user_request(policy, codex_home, "turn/start", params).await?
                    }
                };
                Ok(Some(thread))
            }
            "approve" => {
                let request = command.get("request").cloned().ok_or("name the approval")?;
                let decision = command.get("decision").and_then(Value::as_str).filter(|d| matches!(*d, "accept" | "decline")).ok_or("an approval is accept or decline")?;
                let waiting = self.shared.requests.lock().unwrap_or_else(|p| p.into_inner()).get(&request.to_string()).cloned();
                let Some((of_thread, waiting_for)) = waiting else { return Err("that approval is not waiting any more".to_string()) };
                if !ANSWERABLE.contains(&waiting_for.get("method").and_then(Value::as_str).unwrap_or_default()) {
                    return Err("this question is answered on the device itself".to_string());
                }
                let of_method = &waiting_for["method"];
                // The thread is the one the request was asked in, whatever the hub named.
                if self.published(&of_thread).await.is_none() {
                    return Err(KEPT.to_string());
                }
                // Held until the answer is sent: news that came during that look counts, and none comes between.
                let asked = self.shared.asked.lock().unwrap_or_else(|p| p.into_inner());
                let Some((_, _, params)) = asked.request(&request).filter(|(thread, method, _)| *thread == of_thread && json!(method) == *of_method) else {
                    return Err("that approval is not waiting any more".to_string());
                };
                // This connection asks for `experimentalApi`, so the request came whole; whether the
                // user saw all of it is the sender's word, which an older page or hub leaves out.
                let seen = command.get("seen").filter(|seen| !seen.is_null());
                let known = Known { whole: true, shown: seen.is_some() && command.get("shown") == Some(&Value::Bool(true)) };
                if !may_answer(params, decision, known) {
                    return Err(ANSWER_THERE.to_string());
                }
                // It is given for what that page showed.
                let mut answer = json!({ "id": request, "result": { "decision": decision } });
                if let Some(refused) = asked.refusal(&json!({ "id": request, "result": answer["result"], "seen": seen })) {
                    return Err(refused.to_string());
                }
                answer = self.vet(policy, codex_home, answer)?;
                self.send_raw(answer)?;
                drop(asked);
                Ok(Some(of_thread))
            }
            "stop" => {
                let thread = thread.ok_or("name the thread")?;
                self.published(&thread).await.ok_or(KEPT)?;
                let turn = self.shared.turns.lock().unwrap_or_else(|p| p.into_inner()).get(&thread).cloned().ok_or("no turn is running")?;
                self.user_request(policy, codex_home, "turn/interrupt", json!({ "threadId": thread, "turnId": turn })).await?;
                self.end_commands(policy, codex_home, &thread, &turn).await?;
                Ok(Some(thread))
            }
            "start" => {
                let cwd = command.get("cwd").and_then(Value::as_str).ok_or("name the folder")?;
                if !self.projects().iter().any(|project| project == cwd) {
                    return Err("a new thread starts in one of the folders this device offers".to_string());
                }
                let started = self.user_request(policy, codex_home, "thread/start", json!({ "cwd": cwd })).await?;
                let thread = started.pointer("/thread/id").and_then(Value::as_str).ok_or("the server named no thread")?.to_string();
                self.shared.attached.lock().unwrap_or_else(|p| p.into_inner()).insert(thread.clone(), cwd.to_string());
                let mut params = json!({ "threadId": thread, "input": input });
                if let Some(model) = model {
                    params["model"] = json!(model);
                }
                self.user_request(policy, codex_home, "turn/start", params).await?;
                Ok(Some(thread))
            }
            _ => Err(format!("no such command: {kind}")),
        }
    }
}

/// The host: connections to the servers that listen, what they hold, and the loops that post to
/// the hub. Shared by three loops: one looks for servers and loaded threads, one posts events as
/// they come (batched every 100 ms), one waits for commands; a command handed to either posting
/// loop is carried out by it.
pub struct Host {
    codex_home: PathBuf,
    id: String,
    policy: Policy,
    connections: Mutex<Vec<Arc<Connection>>>,
    holding: Mutex<BTreeSet<String>>,
    events: mpsc::UnboundedSender<(String, Value)>,
}

impl Host {
    pub fn new(codex_home: &Path) -> (Arc<Host>, mpsc::UnboundedReceiver<(String, Value)>) {
        let (events, incoming) = mpsc::unbounded_channel();
        let host = Host {
            codex_home: codex_home.to_path_buf(),
            id: format!("agent-{}", ragon_web_server::auth::random_hex(6)),
            policy: Policy::embedded(),
            connections: Mutex::new(Vec::new()),
            holding: Mutex::new(BTreeSet::new()),
            events,
        };
        (Arc::new(host), incoming)
    }

    fn connections(&self) -> Vec<Arc<Connection>> {
        self.connections.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Connects to the sockets that answer and refreshes what is attached.
    pub async fn look(&self, sockets: &[PathBuf], settings: &Settings) {
        self.connections.lock().unwrap_or_else(|p| p.into_inner()).retain(|connection| !connection.closed());
        for socket in sockets {
            let known = self.connections().iter().any(|connection| connection.socket == *socket);
            if known || !socket.exists() {
                continue;
            }
            if let Ok(connection) = Connection::open(socket, self.events.clone()).await {
                self.connections.lock().unwrap_or_else(|p| p.into_inner()).push(connection);
            }
        }
        let mut holding = BTreeSet::new();
        for connection in self.connections() {
            holding.extend(connection.attach_loaded(settings).await);
        }
        *self.holding.lock().unwrap_or_else(|p| p.into_inner()) = holding;
    }

    pub fn attached(&self) -> bool {
        !self.connections().is_empty()
    }

    fn holds(&self, thread: &str) -> bool {
        self.connections().iter().any(|connection| connection.holds(thread))
    }

    fn body(&self, events: Vec<Value>, acks: Vec<Value>) -> Value {
        let holding: Vec<String> = self.holding.lock().unwrap_or_else(|p| p.into_inner()).iter().cloned().collect();
        let mut projects: Vec<String> = self.connections().iter().flat_map(|connection| connection.projects()).collect();
        projects.sort();
        projects.dedup();
        json!({ "host": self.id, "kind": "agent", "holding": holding, "projects": projects, "models": [], "events": events, "acks": acks })
    }

    async fn execute(&self, id: u64, command: &Value) -> Value {
        let thread = command.get("thread").and_then(Value::as_str);
        let cwd = command.get("cwd").and_then(Value::as_str);
        let connections = self.connections();
        // The server that holds the thread, or for a new one the server that offered its folder.
        let connection = connections
            .iter()
            .find(|connection| thread.is_some_and(|thread| connection.holds(thread)) || cwd.is_some_and(|cwd| connection.projects().iter().any(|project| project == cwd)))
            .or_else(|| connections.first())
            .cloned();
        let result = match connection {
            Some(connection) => connection.carry_out(&self.policy, &self.codex_home, command).await,
            None => Err("no app-server of this device is open".to_string()),
        };
        match result {
            Ok(thread) => json!({ "id": id, "ok": true, "thread": thread }),
            Err(error) => json!({ "id": id, "ok": false, "error": error }),
        }
    }

    /// Keep a receipt before acknowledging it, independently of this process and its address.
    async fn handle(&self, hub: &HubClient, answer: Value) -> Result<(), String> {
        let path = sync_dir(&self.codex_home).join(format!("receipts-{}.json", hub.pairing_key()));
        let _lock = lock_receipts(path.with_extension("lock")).await?;
        let mut receipts: BTreeMap<u64, Value> = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).map_err(|err| format!("could not read sync receipts: {err}"))?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(err) => return Err(format!("could not read sync receipts: {err}")),
        };
        let mut reply = answer;
        let mut accepted = Vec::new();
        loop {
            if let Some(commands) = reply.get("commands").and_then(Value::as_array) {
                for command in commands {
                    let Some(id) = command.get("id").and_then(Value::as_u64) else { continue };
                    if receipts.contains_key(&id) {
                        continue;
                    }
                    hub.check_pairing()?;
                    // If the process stops mid-command, the outcome is unknown. A second execution
                    // would be unsafe even if the app-server did not get as far as answering.
                    receipts.insert(id, json!({ "id": id, "ok": false, "error": "the host stopped before keeping the command outcome" }));
                    save_receipts(&path, &receipts)?;
                    receipts.insert(id, self.execute(id, command).await);
                    save_receipts(&path, &receipts)?;
                }
            }
            if !accepted.is_empty() {
                for id in accepted.drain(..) {
                    receipts.remove(&id);
                }
                save_receipts(&path, &receipts)?;
            }
            if receipts.is_empty() {
                return Ok(());
            }
            let acks = receipts.values().cloned().collect();
            // The hub accepts retries of the same receipt. A failed or truncated response leaves
            // every receipt in the journal so the next post can send them again.
            reply = hub.host(self.body(Vec::new(), acks), 0).await?;
            accepted.extend(receipts.keys().copied());
        }
    }

    /// Posts what the servers said, as it comes, a batch every 100 ms at most.
    pub async fn publish(&self, hub: &HubClient, incoming: &mut mpsc::UnboundedReceiver<(String, Value)>) -> Result<(), String> {
        let Some(first) = incoming.recv().await else { return Ok(()) };
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut batch = vec![first];
        while let Ok(more) = incoming.try_recv() {
            batch.push(more);
        }
        let events: Vec<Value> = batch.into_iter().filter(|(thread, _)| self.holds(thread)).map(|(thread, message)| posted(&thread, message)).collect();
        if events.is_empty() {
            return Ok(());
        }
        let answer = hub.host(self.body(events, Vec::new()), 0).await?;
        // Event batches without commands need not wait for an in-flight command or receipt.
        if answer.get("commands").and_then(Value::as_array).is_some_and(|commands| !commands.is_empty()) {
            self.handle(hub, answer).await?;
        }
        Ok(())
    }

    /// Waits for commands (at most `wait` seconds), saying meanwhile that this device is online.
    pub async fn wait_for_commands(&self, hub: &HubClient, wait: u64) -> Result<(), String> {
        self.handle(hub, Value::Null).await?;
        let answer = hub.host(self.body(Vec::new(), Vec::new()), wait).await?;
        self.handle(hub, answer).await
    }
}

fn save_receipts(path: &Path, receipts: &BTreeMap<u64, Value>) -> Result<(), String> {
    let json = serde_json::to_string(receipts).map_err(|err| err.to_string())?;
    auth::write_private(path, &json).map_err(|err| format!("could not keep sync receipts: {err}"))
}

async fn lock_receipts(path: PathBuf) -> Result<File, String> {
    tokio::task::spawn_blocking(move || {
        auth::private_dir(path.parent().expect("receipt lock lives in the sync directory"))?;
        let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        lock.lock()?;
        Ok::<File, std::io::Error>(lock)
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| format!("could not lock sync receipts: {err}"))
}

/// Runs the host until the process ends: looks for servers every few seconds and, while one is
/// open, posts and waits for commands.
pub async fn run(codex_home: PathBuf, hub: Arc<HubClient>) {
    let (host, mut incoming) = Host::new(&codex_home);
    let sockets = sockets(&codex_home);
    let looker = {
        let host = host.clone();
        async move {
            // The last `[sync]` that read: a broken file never means nothing is excluded.
            let mut settings = None;
            loop {
                if let Ok(read) = Settings::load_checked() {
                    settings = Some(read);
                }
                if let Some(settings) = &settings {
                    host.look(&sockets, settings).await;
                }
                tokio::time::sleep(LOOK_EVERY).await;
            }
        }
    };
    let publisher = {
        let (host, hub) = (host.clone(), hub.clone());
        async move {
            loop {
                if host.publish(&hub, &mut incoming).await.is_err() {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
    };
    let poller = async move {
        loop {
            if !host.attached() {
                tokio::time::sleep(LOOK_EVERY).await;
                continue;
            }
            if host.wait_for_commands(&hub, 25).await.is_err() {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    };
    tokio::join!(looker, publisher, poller);
}

#[cfg(test)]
mod tests {
    use super::*;

    type Events = mpsc::UnboundedReceiver<(String, Value)>;

    fn keeping(folder: &str) -> Settings {
        Settings { exclude: vec![PathBuf::from(folder)], ..Settings::default() }
    }

    fn routed() -> (Shared, mpsc::UnboundedSender<(String, Value)>, Events) {
        let (events, incoming) = mpsc::unbounded_channel();
        (Shared::default(), events, incoming)
    }

    fn connection() -> (Connection, mpsc::UnboundedReceiver<Message>) {
        let (out, outgoing) = mpsc::unbounded_channel();
        (Connection { socket: PathBuf::from("/nonexistent/socket"), out, shared: Arc::new(Shared::default()), next: Mutex::new(0) }, outgoing)
    }

    fn attach(connection: &Connection, thread: &str, cwd: &str) {
        connection.shared.attached.lock().unwrap().insert(thread.to_string(), cwd.to_string());
    }

    #[test]
    fn a_thread_leaves_this_machine_unless_it_is_kept() {
        let open = Settings::default();
        assert!(leaves(&open, &json!({ "cwd": "/work" })));
        assert!(leaves(&open, &json!({ "ephemeral": false, "parentThreadId": null })));
        assert!(!leaves(&open, &json!({ "cwd": "/work", "ephemeral": true })));
        assert!(!leaves(&open, &json!({ "cwd": "/work", "parentThreadId": "parent" })));

        let kept = keeping("/secret");
        assert!(leaves(&kept, &json!({ "cwd": "/work" })));
        assert!(!leaves(&kept, &json!({ "cwd": "/secret/inner" })));
        // With a folder kept, a thread whose folder is not known may be in it.
        assert!(!leaves(&kept, &json!({})));
        assert!(!leaves(&kept, &json!({ "cwd": "" })));
    }

    #[test]
    fn the_sockets_are_codex_control_socket_and_ragon_webs() {
        let home = if cfg!(windows) { Path::new("C:\\nonexistent\\home") } else { Path::new("/nonexistent/home") };
        let found = sockets(home);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0], home.join("app-server-control/app-server-control.sock"));
        assert_ne!(found[1], found[0]);
        // Unix: under `$XDG_RUNTIME_DIR` when the session sets one (a hosted runner does), else in the
        // state folder. Windows has no Unix sockets: the endpoint file in the state folder.
        let name = if cfg!(windows) { "app-server.endpoint" } else { "app-server.sock" };
        assert!(found[1].ends_with(name), "{}", found[1].display());
        if cfg!(windows) || !std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|dir| !dir.is_empty()) {
            assert!(found[1].starts_with(home), "{}", found[1].display());
        }
    }

    #[test]
    fn an_answer_goes_to_whoever_waits_for_it_and_no_further() {
        let (shared, events, mut incoming) = routed();
        let (waiter, answered) = oneshot::channel();
        shared.waiting.lock().unwrap().insert(json!("sync-1").to_string(), Waiting { sender: waiter, attach: None });

        let answer = json!({ "id": "sync-1", "result": { "ok": true } });
        Connection::incoming(&shared, answer.clone(), &events);
        Connection::incoming(&shared, json!({ "id": "nobody", "result": {} }), &events);

        assert_eq!(answered.blocking_recv().unwrap(), answer);
        assert!(shared.waiting.lock().unwrap().is_empty());
        assert!(shared.pending.lock().unwrap().is_empty());
        assert!(incoming.try_recv().is_err());
    }

    #[test]
    fn a_server_request_waits_until_it_is_resolved() {
        let (shared, events, mut incoming) = routed();
        let request = json!({ "id": 7, "method": "item/commandExecution/requestApproval", "params": { "threadId": "t1" } });
        Connection::incoming(&shared, request.clone(), &events);

        let key = json!(7).to_string();
        assert!(shared.pending.lock().unwrap().contains(&key));
        assert_eq!(shared.requests.lock().unwrap().get(&key), Some(&("t1".to_string(), request.clone())));
        assert_eq!(incoming.try_recv().unwrap(), ("t1".to_string(), request));

        let resolved = json!({ "method": "serverRequest/resolved", "params": { "threadId": "t1", "requestId": 7 } });
        Connection::incoming(&shared, resolved.clone(), &events);
        assert!(shared.pending.lock().unwrap().is_empty());
        assert!(shared.requests.lock().unwrap().is_empty());
        assert_eq!(incoming.try_recv().unwrap(), ("t1".to_string(), resolved));
    }

    #[test]
    fn a_request_that_names_no_thread_waits_but_goes_nowhere() {
        let (shared, events, mut incoming) = routed();
        Connection::incoming(&shared, json!({ "id": "q", "method": "account/refresh", "params": {} }), &events);
        assert!(shared.pending.lock().unwrap().contains(&json!("q").to_string()));
        assert!(shared.requests.lock().unwrap().is_empty());
        assert!(incoming.try_recv().is_err());
    }

    #[test]
    fn the_running_turn_is_tracked_by_its_thread() {
        let (shared, events, mut incoming) = routed();
        Connection::incoming(&shared, json!({ "method": "turn/started", "params": { "threadId": "t1", "turn": { "id": "turn-1" } } }), &events);
        Connection::incoming(&shared, json!({ "method": "turn/started", "params": { "threadId": "t2", "turn": { "id": "turn-2" } } }), &events);
        assert_eq!(shared.turns.lock().unwrap().get("t1").map(String::as_str), Some("turn-1"));

        Connection::incoming(&shared, json!({ "method": "turn/completed", "params": { "threadId": "t1" } }), &events);
        assert_eq!(shared.turns.lock().unwrap().keys().collect::<Vec<_>>(), ["t2"]);
        let threads: Vec<String> = std::iter::from_fn(|| incoming.try_recv().ok()).map(|(thread, _)| thread).collect();
        assert_eq!(threads, ["t1", "t2", "t1"]);
    }

    #[test]
    fn only_followed_news_of_a_thread_within_the_cap_is_forwarded() {
        let (shared, events, mut incoming) = routed();
        // Not followed, and no thread: nothing leaves.
        Connection::incoming(&shared, json!({ "method": "account/updated", "params": { "threadId": "t1" } }), &events);
        Connection::incoming(&shared, json!({ "method": "item/started", "params": {} }), &events);
        assert!(incoming.try_recv().is_err());
        // Over the cap only its stub leaves, which says whose news it was: the page may show what came before it.
        let huge = json!({ "method": "item/completed", "params": { "threadId": "t1", "item": { "id": "i1", "text": "x".repeat(EVENT_CAP) } } });
        let length = huge.to_string().len();
        Connection::incoming(&shared, huge, &events);
        let stub = json!({ "method": "item/completed", "params": { "threadId": "t1", "itemId": "i1", "truncated": length } });
        assert_eq!(incoming.try_recv().unwrap(), ("t1".to_string(), stub));
        let other = json!({ "method": "account/updated", "params": { "threadId": "t1", "text": "x".repeat(EVENT_CAP) } });
        Connection::incoming(&shared, other, &events);
        assert!(incoming.try_recv().is_err());

        let small = json!({ "method": "item/agentMessage/delta", "params": { "threadId": "t1", "delta": "hi" } });
        Connection::incoming(&shared, small.clone(), &events);
        assert_eq!(incoming.try_recv().unwrap(), ("t1".to_string(), small));

        // Of the warnings only why Ragon stopped the turn, and only with its thread.
        let warning = |thread: Value, message: Value| json!({ "method": "warning", "params": { "threadId": thread, "message": message } });
        let reason = json!("The turn was stopped: box sent nothing for 15 minutes. When it is back: ragon resume t1");
        for other in [
            warning(json!("t1"), json!("Waiting for box: nothing received for 30 seconds.")),
            warning(json!("t1"), json!("Skill descriptions were shortened")),
            warning(json!("t1"), Value::Null),
            warning(Value::Null, reason.clone()),
        ] {
            Connection::incoming(&shared, other, &events);
        }
        assert!(incoming.try_recv().is_err());
        let stopped = warning(json!("t1"), reason);
        Connection::incoming(&shared, stopped.clone(), &events);
        assert_eq!(incoming.try_recv().ok(), Some(("t1".to_string(), stopped)));

        // A message that is neither a request nor a notification changes nothing.
        Connection::incoming(&shared, json!({ "params": { "threadId": "t1" } }), &events);
        assert!(incoming.try_recv().is_err());
    }

    #[test]
    fn request_ids_count_up_and_a_closed_server_is_an_error() {
        let (connection, mut outgoing) = connection();
        assert_eq!(connection.next_id(), json!("sync-1"));
        assert_eq!(connection.next_id(), json!("sync-2"));
        assert!(!connection.closed());

        connection.send_raw(json!({ "method": "initialized" })).unwrap();
        let Ok(Message::Text(text)) = outgoing.try_recv() else { panic!("a text frame was sent") };
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), json!({ "method": "initialized" }));

        drop(outgoing);
        assert_eq!(connection.send_raw(json!({})), Err("the server closed the connection".to_string()));
    }

    #[test]
    fn the_projects_are_attached_folders_without_ask_threads() {
        // Folders as this platform writes them: the ask marker is `<separator>ask<separator>`.
        let folder = |parts: &[&str]| {
            let mut path = PathBuf::from(if cfg!(windows) { "C:\\" } else { "/" });
            path.extend(parts);
            path.to_string_lossy().into_owned()
        };
        let (a, b, ask) = (folder(&["work", "a"]), folder(&["work", "b"]), folder(&["state", "ask", "one"]));
        let (connection, _outgoing) = connection();
        assert!(!connection.holds("t1"));
        attach(&connection, "t1", &b);
        attach(&connection, "t2", &a);
        attach(&connection, "t3", &b);
        attach(&connection, "t4", "");
        attach(&connection, "t5", &ask);
        assert!(connection.holds("t1"));
        assert_eq!(connection.projects(), [a, b]);
    }

    #[test]
    fn a_host_with_no_server_says_so() {
        let (host, _incoming) = Host::new(Path::new("/nonexistent/home"));
        assert!(!host.attached());
        assert!(!host.holds("t1"));
        assert!(host.id.starts_with("agent-"));
        assert_eq!(
            host.body(Vec::new(), Vec::new()),
            json!({ "host": host.id, "kind": "agent", "holding": [], "projects": [], "models": [], "events": [], "acks": [] })
        );
    }

    #[test]
    fn a_host_posts_what_all_its_connections_hold() {
        let (host, _incoming) = Host::new(Path::new("/nonexistent/home"));
        let (first, _first_out) = connection();
        let (second, _second_out) = connection();
        attach(&first, "t1", "/work/b");
        attach(&second, "t2", "/work/a");
        attach(&second, "t3", "/work/b");
        host.connections.lock().unwrap().extend([Arc::new(first), Arc::new(second)]);
        host.holding.lock().unwrap().extend(["t2".to_string(), "t1".to_string()]);

        assert!(host.attached());
        assert!(host.holds("t3"));
        assert!(!host.holds("t4"));
        let body = host.body(vec![json!({ "event": 1 })], vec![json!({ "ack": 2 })]);
        assert_eq!(body["holding"], json!(["t1", "t2"]));
        assert_eq!(body["projects"], json!(["/work/a", "/work/b"]));
        assert_eq!(body["events"], json!([{ "event": 1 }]));
        assert_eq!(body["acks"], json!([{ "ack": 2 }]));
    }
}
