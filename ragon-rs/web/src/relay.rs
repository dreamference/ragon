//! One browser tab: the desktop app's message interface over a WebSocket
//! (specs/DREAMFERENCE_RAGON_ASK.md §2.2).
//!
//! The page runs unchanged in both hosts. In the desktop app the preload exposes
//! `window.electronBridge.sendMessageFromView(message)` and re-dispatches what the main process
//! sends as window `MessageEvent`s; in a browser `/bridge.js` defines the same object over this
//! socket. Frames, as JSON:
//!
//! - page → server: `{"call": n, "message": <FromView>}`, one per `sendMessageFromView`;
//! - server → page: `{"answer": n, "result": …}` or `{"answer": n, "error": "…"}`, and
//!   `{"event": <ForView>}` for what the desktop app delivers on its for-view channel
//!   (`work://message`, `work://stderr`, `work://protocol-error`, `work://exit`).
//!
//! `work/start` opens this tab's own connection to the app-server; `work/send` vets one protocol
//! message through the policy and forwards it. The window commands are no-ops in a browser.

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::extract::ws::Message;
use axum::extract::ws::WebSocket;
use futures::SinkExt;
use futures::StreamExt;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message as UpstreamMessage;

use crate::ask;
use crate::chat_repos::ChatReposSettings;
use crate::policy::Incoming;
use crate::policy::classify;
use crate::policy::thread_place;
use crate::repo_limits::RepoLimits;
use crate::repo_limits::RepoVerdict;
use crate::repo_limits::RepoWatch;
use crate::server::Server;

/// Base of request ID range reserved for ragon web internal requests (steer, interrupt).
pub const INTERNAL_REQUEST_ID_BASE: i64 = 9_000_000_000;

static NEXT_INTERNAL_ID: AtomicI64 = AtomicI64::new(INTERNAL_REQUEST_ID_BASE);
static NEXT_SHARED_TAB_ID: AtomicU64 = AtomicU64::new(1_000_000);

/// Generates a unique request ID in ragon web's internal range.
pub fn next_internal_id() -> i64 {
    NEXT_INTERNAL_ID.fetch_add(1, Ordering::Relaxed)
}

/// Checks whether `value` is a response to an internal request issued on `shared`, removing the
/// request ID from `shared.internal_ids` on match.
pub fn take_internal_id(shared: &Shared, value: &Value) -> bool {
    if value.get("method").is_some() {
        return false;
    }
    let Some(id) = value.get("id").and_then(Value::as_i64) else {
        return false;
    };
    shared
        .internal_ids
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&id)
}

/// An active turn watch on a `chat-work` thread.
#[derive(Debug)]
pub struct ActiveTurnWatch {
    pub turn_id: String,
    pub thread_id: String,
    pub chat_key: String,
    pub repo: String,
    pub owner_tab: u64,
    pub watch: RepoWatch,
}

/// What a tab's connection shares with the task reading the app-server.
pub struct Shared {
    /// Identifier of this relay tab, used to own and hand over turn watches in `ChatRepos`.
    pub tab_id: u64,
    /// Server requests waiting for this tab's answer.
    pub pending: Mutex<HashSet<String>>,
    /// Internal request IDs (`turn/steer`, `turn/interrupt`) issued by this tab and awaiting a response.
    pub internal_ids: Mutex<HashSet<i64>>,
    /// Thread openers whose new thread works in an Ask folder, by request id: answered, the folder
    /// is named after the thread.
    pub openers: Mutex<HashMap<String, PathBuf>>,
    /// Thread openers for `chat-work` threads (and forks of `chat-work` threads) in a repository
    /// checkout, by request id: answered, the checkout's `app_threads` list is updated in
    /// `$CODEX_HOME/chat-repos/index.json`.
    pub repo_openers: Mutex<HashMap<String, PathBuf>>,
    /// The folder each thread works in, as the server named it (`thread_place`).
    pub places: Mutex<HashMap<String, PathBuf>>,
    /// Turn starters by request id, so failed turn/start responses can record a busy notice.
    pub turn_start_threads: Mutex<HashMap<String, String>>,
    /// The verified public account this tab is bound to (PW-60); None on every other listener.
    pub public: Option<crate::public_relay::Binding>,
    /// One reply disposition per outstanding client request on an account-aware connection.
    requests: Mutex<HashMap<String, (Value, Request)>>,
    track_lan: std::sync::atomic::AtomicBool,
    stop: Option<Arc<tokio::sync::Notify>>,
}

enum Request {
    Ordinary,
    Claim(String),
    List,
    LatestTurns(String, u64),
    Start(String),
}

const MAX_IN_FLIGHT: usize = 4096;

impl Shared {
    fn request_id(&self, message: &Value) -> Result<Option<Value>, String> {
        if (self.public.is_none() && !self.track_lan.load(Ordering::Relaxed)) || message.get("method").is_none() {
            return Ok(None);
        }
        let Some(id) = message.get("id") else { return Ok(None) };
        let mut pending = self.requests.lock().unwrap_or_else(|p| p.into_inner());
        // Keep internal numeric RPCs disjoint from client timestamps without restricting the
        // client's integer range. Escape strings in that namespace too; replies restore the id.
        let wire = if self.public.is_some()
            && (id.as_i64().is_some_and(|n| n >= INTERNAL_REQUEST_ID_BASE)
                || id.as_str().is_some_and(|s| s.starts_with("client:") && s.len() <= 256))
        {
            Value::String(format!("client:{id}"))
        } else {
            id.clone()
        };
        let refusal = if !id.is_i64() && !id.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 256) {
            Some("Invalid client request id.")
        } else if pending.contains_key(&wire.to_string()) {
            Some("That request id is already waiting for an answer.")
        } else if pending.len() >= MAX_IN_FLIGHT {
            Some("Too many requests are waiting for an answer.")
        } else {
            None
        };
        if let Some(reason) = refusal {
            if self.public.is_some() {
                return Err(reason.into());
            }
            // LAN ownership observation is passive. Once replies would be ambiguous, discard
            // all claims until this connection ends; the local protocol still goes through.
            pending.clear();
            self.track_lan.store(false, Ordering::Relaxed);
            return Ok(None);
        }
        Ok(Some(wire))
    }

    /// One pending server question authorizes one reply on this connection. A reused ID
    /// invalidates the first question too, even when the new question is never shown.
    fn note_server_request(&self, key: &str, owned: bool) -> bool {
        let mut pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(stop) = &self.stop {
            if pending.contains(key) || (owned && (key.len() > 258 || pending.len() >= MAX_IN_FLIGHT)) {
                pending.clear();
                stop.notify_one();
                return false;
            }
        }
        if owned {
            pending.insert(key.to_string());
        }
        owned
    }

    fn clear_connection(&self, server: &Server) {
        let mut requests = self.requests.lock().unwrap_or_else(|p| p.into_inner());
        for (_, (_, request)) in requests.drain() {
            if let (Some(b), Request::Start(thread)) = (&self.public, request) {
                server.public_relay.start_answered(&thread, &b.account, None);
            }
        }
        self.openers.lock().unwrap_or_else(|p| p.into_inner()).clear();
        self.repo_openers.lock().unwrap_or_else(|p| p.into_inner()).clear();
        self.turn_start_threads.lock().unwrap_or_else(|p| p.into_inner()).clear();
        self.pending.lock().unwrap_or_else(|p| p.into_inner()).clear();
        self.internal_ids.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }
}

impl Default for Shared {
    fn default() -> Self {
        Self::for_tab(NEXT_SHARED_TAB_ID.fetch_add(1, Ordering::Relaxed))
    }
}

impl Shared {
    pub fn for_tab(tab_id: u64) -> Self {
        Self {
            tab_id,
            pending: Mutex::new(HashSet::new()),
            internal_ids: Mutex::new(HashSet::new()),
            openers: Mutex::new(HashMap::new()),
            repo_openers: Mutex::new(HashMap::new()),
            places: Mutex::new(HashMap::new()),
            turn_start_threads: Mutex::new(HashMap::new()),
            public: None,
            requests: Mutex::default(),
            track_lan: false.into(),
            stop: None,
        }
    }
}

/// Relay traffic on the public listener has bounded queues in both directions. Overflow
/// invalidates the connection: silently dropping one RPC could mislead either endpoint.
#[derive(Clone)]
pub enum RelaySender<T> {
    Local(mpsc::UnboundedSender<T>),
    Public(mpsc::Sender<T>, Arc<tokio::sync::Notify>),
}

pub trait SendFrame<T>: Clone + Send + Sync + 'static {
    fn send_frame(&self, frame: T) -> Result<(), ()>;
}

impl<T: Send + 'static> SendFrame<T> for mpsc::UnboundedSender<T> {
    fn send_frame(&self, frame: T) -> Result<(), ()> { self.send(frame).map_err(|_| ()) }
}

impl<T: Clone + Send + 'static> SendFrame<T> for RelaySender<T> {
    fn send_frame(&self, frame: T) -> Result<(), ()> {
        match self {
            Self::Local(tx) => tx.send_frame(frame),
            Self::Public(tx, stop) => tx.try_send(frame).map_err(|_| stop.notify_one()),
        }
    }
}

impl<T> From<mpsc::UnboundedSender<T>> for RelaySender<T> {
    fn from(tx: mpsc::UnboundedSender<T>) -> Self { Self::Local(tx) }
}

const PUBLIC_QUEUE: usize = 32;

fn relay_queue<T: Send + 'static>(
    stop: Option<&Arc<tokio::sync::Notify>>,
) -> (RelaySender<T>, std::pin::Pin<Box<dyn futures::Stream<Item = T> + Send>>) {
    if let Some(stop) = stop {
        let (tx, rx) = mpsc::channel(PUBLIC_QUEUE);
        let stream = futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|frame| (frame, rx)) });
        (RelaySender::Public(tx, stop.clone()), Box::pin(stream))
    } else {
        let (tx, rx) = mpsc::unbounded_channel();
        let stream = futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|frame| (frame, rx)) });
        (RelaySender::Local(tx), Box::pin(stream))
    }
}

/// A failed upstream write terminates the public tab even if its read half remains open.
/// Teardown retires all of that connection's request IDs while preserving uncertain turns.
async fn write_upstream(
    mut sink: impl futures::Sink<UpstreamMessage> + Unpin,
    mut frames: impl futures::Stream<Item = UpstreamMessage> + Unpin,
    stop: Option<Arc<tokio::sync::Notify>>,
) {
    while let Some(frame) = frames.next().await {
        if sink.send(frame).await.is_err() {
            if let Some(stop) = stop { stop.notify_one(); }
            break;
        }
    }
}

struct Tab {
    id: u64,
    server: Arc<Server>,
    out: RelaySender<Value>,
    stop: Option<Arc<tokio::sync::Notify>>,
    upstream_tx: Option<RelaySender<UpstreamMessage>>,
    upstream_writer: Option<JoinHandle<()>>,
    timer_task: Option<JoinHandle<()>>,
    reader: Option<JoinHandle<()>>,
    shared: Arc<Shared>,
    bridge: bool,
    watch: bool,
}

fn event(channel: &str, payload: Value) -> Value {
    json!({ "event": { "channel": channel, "payload": payload } })
}

pub async fn run_tab(socket: WebSocket, server: Arc<Server>) {
    run_tab_with_bridge(socket, server, None, false, false, None).await;
}

pub async fn run_tab_for_device(socket: WebSocket, server: Arc<Server>, device_name: Option<String>) {
    let bridge = device_name.as_deref().is_some_and(ask::is_bridge_device);
    run_tab_with_bridge(socket, server, None, bridge, false, None).await;
}

/// `device_token`: the cookie of the paired device the tab was opened with, looked up again for
/// every message, so a device revoked or narrowed to `watch` while its tab is open is held to it
/// at once, as its next HTTP request is.
pub async fn run_tab_with_bridge(
    socket: WebSocket,
    server: Arc<Server>,
    device_token: Option<String>,
    bridge: bool,
    watch: bool,
    public: Option<crate::public::PublicAccount>,
) {
    let tab_id = server.new_tab_id();
    let binding = public.map(|p| crate::public_relay::Binding { account: p.name, caps: p.caps, tab: tab_id });
    let stop = match &binding {
        Some(b) => match b.open(&server.public_relay) {
            Some(stop) => Some(stop),
            None => return,
        },
        None => None,
    };
    let (mut to_browser, mut from_browser) = socket.split();
    let (out, mut outgoing) = relay_queue::<Value>(stop.as_ref());
    let writer = tokio::spawn(async move {
        while let Some(value) = outgoing.next().await {
            if to_browser.send(Message::Text(value.to_string().into())).await.is_err() {
                break;
            }
        }
    });
    // The launcher's lines while a server this process started gets going.
    let mut stderr = server.app_server.stderr();
    let stderr_out = out.clone();
    let local = binding.is_none();
    let stderr_task = tokio::spawn(async move {
        // Process-wide diagnostics are shared by all accounts.
        if !local { return }
        loop {
            match stderr.recv().await {
                Ok(line) => {
                    let _ = stderr_out.send_frame(event("work://stderr", Value::String(line)));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    });
    let mut shared = Shared::for_tab(tab_id);
    shared.track_lan.store(binding.is_none(), Ordering::Relaxed);
    shared.public = binding.clone();
    shared.stop = stop.clone();
    let mut tab = Tab {
        id: tab_id,
        server,
        out: out.clone(),
        stop: stop.clone(),
        upstream_tx: None,
        upstream_writer: None,
        timer_task: None,
        reader: None,
        shared: Arc::new(shared),
        bridge,
        watch,
    };
    loop {
        let next = tokio::select! {
            frame = from_browser.next() => frame,
            () = async { match &stop { Some(stop) => stop.notified().await, None => std::future::pending().await } } => None,
        };
        let Some(Ok(frame)) = next else { break };
        let text = match frame {
            Message::Text(text) => text,
            Message::Close(_) => break,
            _ => continue,
        };
        let Ok(call) = serde_json::from_str::<Value>(text.as_str()) else { continue };
        let id = call.get("call").cloned().unwrap_or(Value::Null);
        if let Some(token) = device_token.as_deref() {
            let Some(device) = crate::auth::device_for_token(&tab.server.config.state_dir, token) else {
                let _ = out.send_frame(json!({ "answer": id, "error": "This device's pairing was revoked." }));
                break;
            };
            tab.watch = device.scope == crate::auth::Scope::Watch;
        }
        let answer = match tab.handle(call.get("message").cloned().unwrap_or(Value::Null)).await {
            Ok(result) => json!({ "answer": id, "result": result }),
            Err(error) => json!({ "answer": id, "error": error }),
        };
        let _ = out.send_frame(answer);
    }
    tab.close(false).await;
    if let Some(b) = &binding {
        b.close(&tab.server.public_relay);
    }
    stderr_task.abort();
    // The writer ends when the last sender is gone, and the tab holds one.
    drop(tab);
    drop(out);
    if stop.is_some() { writer.abort(); }
    let _ = writer.await;
}

impl Tab {
    async fn handle(&mut self, message: Value) -> Result<Value, String> {
        let kind = message.get("type").and_then(Value::as_str).unwrap_or_default().to_string();
        match kind.as_str() {
            "work/start" => self.start().await,
            "work/send" => self.send(message.get("message").cloned().unwrap_or(Value::Null)).await.map(|()| Value::Null),
            "work/stop" => {
                self.close(true).await;
                Ok(Value::Null)
            }
            "work/airgapped" => {
                let thread = message.get("thread").and_then(Value::as_str).filter(|id| ask::valid_thread_id(id));
                let resolved = ragon_airgapped::resolve(&[thread.unwrap_or_default()]);
                Ok(json!({ "level": resolved.level.name(), "source": resolved.source.label() }))
            }
            // A browser has no chat window to open, no launch target, and its own window controls.
            "work/open-chat" | "work/target" | "context-menu" | "window/minimize" | "window/maximize" | "window/close" => {
                Ok(Value::Null)
            }
            other => Err(format!("the Ragon UI does not send {other}")),
        }
    }

    /// Forgets a connection the server closed, so the next `work/start` opens a new one.
    fn drop_finished(&mut self) {
        if self.reader.as_ref().is_some_and(JoinHandle::is_finished) {
            if let Some(task) = self.timer_task.take() {
                task.abort();
            }
            if let Some(task) = self.upstream_writer.take() {
                task.abort();
            }
            self.upstream_tx = None;
            self.reader = None;
            self.shared.clear_connection(&self.server);
        }
    }

    async fn start(&mut self) -> Result<Value, String> {
        self.drop_finished();
        if self.upstream_tx.is_some() {
            return Ok(json!({ "served_model": self.server.served_model(), "started": false, "ask_root": self.ask_root() }));
        }
        let (upstream, started) = self.server.app_server.connect().await?;
        let (sink, mut stream) = upstream.split();
        let (upstream_tx, upstream_rx) = relay_queue::<UpstreamMessage>(self.stop.as_ref());
        let upstream_writer = tokio::spawn(write_upstream(sink, upstream_rx, self.stop.clone()));
        self.upstream_tx = Some(upstream_tx.clone());
        self.server.login.register(self.id, upstream_tx.clone());
        self.upstream_writer = Some(upstream_writer);

        let (server_timer, shared_timer, tx_timer) = (self.server.clone(), self.shared.clone(), upstream_tx.clone());
        let timer_task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            loop {
                interval.tick().await;
                check_repo_watches(&server_timer, &shared_timer, &tx_timer);
            }
        });
        self.timer_task = Some(timer_task);

        let (server, shared, out, tab, tx_deliver) = (self.server.clone(), self.shared.clone(), self.out.clone(), self.id, upstream_tx);
        let stop_reader = self.stop.clone();
        self.reader = Some(tokio::spawn(async move {
            while let Some(Ok(frame)) = stream.next().await {
                let text = match frame {
                    UpstreamMessage::Text(text) => {
                        if let (Some(stop), Some(b)) = (&stop_reader, &shared.public) && text.len() > b.caps.frame_limit() {
                            stop.notify_one();
                            break;
                        }
                        text
                    }
                    UpstreamMessage::Close(_) => break,
                    _ => continue,
                };
                deliver(&server, &shared, &out, tab, text.as_str(), &tx_deliver);
            }
            shared.clear_connection(&server);
            server.forget_tab(tab);
            let _ = out.send_frame(event("work://exit", Value::Null));
        }));
        Ok(json!({ "served_model": self.server.served_model(), "started": started, "ask_root": self.ask_root() }))
    }

    /// Where Ask threads' folders are, as the server will name their `cwd` (canonical), so the UI
    /// can tell Ask threads from Work's projects.
    fn ask_root(&self) -> String {
        let root = self.server.ask_root();
        let _ = crate::auth::private_dir(&root);
        root.canonicalize().unwrap_or(root).to_string_lossy().into_owned()
    }

    async fn send(&mut self, message: Value) -> Result<(), String> {
        self.drop_finished();
        let Some(upstream_tx) = self.upstream_tx.as_ref() else {
            return Err("the agent's server is not running".to_string());
        };
        let message = watch_message(self.watch, message)?;
        // There is one sending task per connection. Between this check and insertion only the
        // reader can change the table, and it can only remove an answered request.
        let wire_id = self.shared.request_id(&message)?;
        if let Some(b) = &self.shared.public
            && let Some(reason) = crate::public_relay::refuse(&self.server.public_relay, &b.account, &message)
        {
            return Err(reason.into());
        }
        let policy = &self.server.policy;
        // A named prompt's text is read before vetting: composing it may take a moment.
        let named = message
            .get("method")
            .and_then(Value::as_str)
            .filter(|method| policy.prompt_openers.contains(*method))
            .and_then(|_| message.get("params")?.get(&policy.prompt_field)?.as_str())
            .filter(|name| *name != "default" && policy.named_prompts.contains(*name))
            .map(str::to_string);
        let ask_root = self.server.ask_root();
        let compose_cwd = message
            .pointer("/params/cwd")
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .filter(|cwd| crate::chat_repos::repo_checkout(&self.server.config.codex_home, cwd).is_some())
            .unwrap_or_else(|| ask_root.clone());
        let is_repo_prompt = named.as_ref().is_some_and(|name| policy.repo_prompts.contains(name));
        let composed = match named {
            Some(name) => {
                let text = crate::prompts::composed(&self.server.config.launch, &name, &compose_cwd).await?;
                Some((name, text))
            }
            None => None,
        };
        // The configured level, as `ragon airgapped` prints it: installs and plugins follow it.
        let airgapped_on = ragon_airgapped::resolve(&[]).level == ragon_airgapped::Level::On;
        let thread_folder = message
            .pointer("/params/threadId")
            .and_then(Value::as_str)
            .and_then(|thread| self.shared.places.lock().unwrap_or_else(|p| p.into_inner()).get(thread).cloned());
        let prompts = ask::MessagePrompts {
            root: &ask_root,
            composed,
            created: Mutex::new(None),
            airgapped_on,
            thread_folder,
        }
        .with_bridge(self.bridge)
        .with_server(&self.server);
        let mut vetted = {
            let mut pending = self.shared.pending.lock().unwrap_or_else(|p| p.into_inner());
            policy.vet_outgoing(&message, &mut pending, &prompts)?
        };
        if vetted.get("method").is_none()
            && let Some(id) = vetted.get("id")
        {
            self.server.chat_repos.resolve_pending_approval(&id.to_string());
        }
        check_bridge_repo_turn(&self.server, self.bridge, &vetted)?;
        if let Some(b) = &self.shared.public {
            if let Some(why) = crate::public_relay::refuse(&self.server.public_relay, &b.account, &vetted)
            {
                return Err(why.to_string());
            }
        }
        let method = vetted.get("method").and_then(Value::as_str);
        if method == Some("turn/start") {
            if let Some(thread_id) = vetted.pointer("/params/threadId").and_then(Value::as_str) {
                if let Some(record) = self.server.chat_repos.find_by_app_thread(&self.server.config.codex_home, thread_id) {
                    let settings = ChatReposSettings::load_from(self.server.config.user_config.as_deref());
                    if let Err(err) = self.server.chat_repos.check_budget_before_turn(&record, settings.tokens_per_day) {
                        return Err(err);
                    }
                }
            }
        }
        if let Some(wire) = &wire_id {
            let b = self.shared.public.as_ref();
            let thread = crate::public_relay::thread_of(&vetted);
            let request = match (method, b) {
                (Some("thread/start" | "thread/fork"), Some(b)) => {
                    if !self.server.public_relay.has_room() {
                        return Err("The node cannot take another session now.".into());
                    }
                    Request::Claim(b.account.clone())
                }
                (Some("thread/start" | "thread/fork"), None) => {
                    let owner = crate::public_relay::lan_account(&self.server).await;
                    owner.filter(|name| method == Some("thread/start") || thread.is_some_and(|id| self.server.public_relay.owns(id, name)))
                        .map_or(Request::Ordinary, Request::Claim)
                }
                (Some("thread/list" | "thread/loaded/list"), Some(_)) => Request::List,
                (Some("thread/turns/list"), Some(_)) if crate::public_relay::latest_page(&vetted) => {
                    Request::LatestTurns(thread.ok_or("A session id is required.")?.into(), self.server.public_relay.stamp())
                }
                (Some("turn/start"), Some(b)) => {
                    let thread = thread.ok_or("A session id is required.")?;
                    self.server.public_relay.turn_begin(thread, &b.account, &b.caps)?;
                    Request::Start(thread.into())
                }
                _ => Request::Ordinary,
            };
            self.shared.requests.lock().unwrap_or_else(|p| p.into_inner()).insert(wire.to_string(), (vetted["id"].clone(), request));
        }
        if let Some(thread_id) = vetted.pointer("/params/threadId").and_then(Value::as_str) {
            self.server.chat_repos.note_tab_thread(self.shared.tab_id, thread_id);
        }
        // A thread that will work in an Ask folder: once the server names it, so is the folder.
        let opener = method.is_some_and(|m| policy.thread_openers.contains(m));
        let is_repo_fork = method == Some("thread/fork")
            && vetted
                .pointer("/params/threadId")
                .and_then(Value::as_str)
                .is_some_and(|id| crate::chat_repos::repo_thread_cwd(&self.server.config.codex_home, id).is_some());
        if opener
            && let (Some(id), Some(cwd)) = (vetted.get("id"), vetted.get("params").and_then(|p| p.get("cwd")).and_then(Value::as_str))
        {
            if ask::is_folder(&ask_root, std::path::Path::new(cwd)) {
                self.shared.openers.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), PathBuf::from(cwd));
            } else if is_repo_prompt || is_repo_fork {
                self.shared.repo_openers.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), PathBuf::from(cwd));
            }
        }
        if method == Some("turn/start")
            && let Some(thread_id) = crate::public_relay::thread_of(&vetted)
            && let Some(id) = vetted.get("id")
        {
            self.shared.turn_start_threads.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), thread_id.to_string());
        }
        let original_key = vetted.get("id").map(Value::to_string);
        if let Some(wire) = &wire_id { vetted["id"] = wire.clone(); }
        let sent = upstream_tx.send_frame(UpstreamMessage::Text(vetted.to_string().into()))
            .map_err(|_| "Could not reach the agent's server.".to_string());
        if sent.is_err() && let (Some(wire), Some(key)) = (wire_id, original_key) {
            let request = self.shared.requests.lock().unwrap_or_else(|p| p.into_inner()).remove(&wire.to_string());
            if let (Some(b), Some((_, Request::Start(thread)))) = (&self.shared.public, request) {
                self.server.public_relay.start_failed(&thread, &b.account);
            }
            self.shared.openers.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
            self.shared.repo_openers.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
            self.shared.turn_start_threads.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
        }
        sent
    }

    /// Closes this tab's connection; the server itself goes on for other tabs and other clients.
    async fn close(&mut self, announce: bool) {
        if let Some(tx) = self.upstream_tx.take() {
            let _ = tx.send_frame(UpstreamMessage::Close(None));
        }
        if let Some(task) = self.timer_task.take() {
            task.abort();
        }
        if let Some(task) = self.upstream_writer.take() {
            task.abort();
        }
        if let Some(reader) = self.reader.take() {
            reader.abort();
            let _ = reader.await;
            self.shared.clear_connection(&self.server);
            self.server.forget_tab(self.id);
            if announce {
                let _ = self.out.send_frame(event("work://exit", Value::Null));
            }
        }
    }
}

/// The requests that put input into an existing thread, each naming it in `params.threadId`.
const BRIDGE_REPO_INPUT_REQUESTS: [&str; 8] = [
    "turn/start",
    "turn/steer",
    "thread/queue/add",
    "thread/queue/update",
    "thread/queue/start",
    "thread/goal/set",
    "thread/shellCommand",
    "review/start",
];

/// What a device with the `watch` scope may send: reading and following threads, nothing that
/// starts, steers, answers or changes anything (SYNC §5.1, O4). Files, git and search outside a
/// thread are not reading a thread either.
const WATCH_REQUESTS: &[&str] = &[
    "initialize",
    "account/read",
    "config/read",
    "configRequirements/read",
    "model/list",
    "permissionProfile/list",
    "collaborationMode/list",
    "project/list",
    "project/read",
    "thread/resume",
    "thread/list",
    "thread/read",
    "thread/loaded/list",
    "thread/turns/list",
    "thread/items/list",
    "thread/search",
    "thread/unsubscribe",
    "thread/queue/list",
    "thread/goal/get",
    "memory/status",
    "skills/list",
    "plugin/list",
    "plugin/read",
    "plugin/installed",
    "hooks/list",
    "mcpServerStatus/list",
    "app/list",
];

/// A `watch` device's message, refused unless it only reads or follows: an answer to the
/// server's request (an approval) is refused, and `thread/resume` keeps only the thread it
/// follows, so it cannot change the thread's model, folder or sandbox on the way.
pub fn watch_message(watch: bool, message: Value) -> Result<Value, String> {
    if !watch {
        return Ok(message);
    }
    let refused = || "This device may watch threads only; ask for control in Settings › Devices on the Ragon machine.".to_string();
    let method = message.get("method").and_then(Value::as_str);
    let request = message.get("id").is_some();
    match method {
        Some("initialized") if !request => Ok(message),
        Some("thread/resume") if request => {
            let thread = message.pointer("/params/threadId").cloned().ok_or_else(refused)?;
            Ok(json!({ "id": message["id"], "method": "thread/resume", "params": { "threadId": thread } }))
        }
        Some(method) if request && WATCH_REQUESTS.contains(&method) => Ok(message),
        _ => Err(refused()),
    }
}

/// Defense in depth: refuses a `bridge=1` session's request that puts input into a repository
/// thread (a turn, a steer, a queued message, a goal, a shell command or a review) when the
/// thread's record's `bridge` is `telegram` or `discord` (CHAT_REPOS §2, §5.3).
pub fn check_bridge_repo_turn(server: &Server, bridge: bool, vetted: &Value) -> Result<(), String> {
    if !bridge {
        return Ok(());
    }
    let method = vetted.get("method").and_then(Value::as_str);
    if !method.is_some_and(|m| BRIDGE_REPO_INPUT_REQUESTS.contains(&m)) {
        return Ok(());
    }
    let Some(thread_id) = vetted.pointer("/params/threadId").and_then(Value::as_str) else {
        return Ok(());
    };
    if let Some(record) = server
        .chat_repos
        .find_by_app_thread(&server.config.codex_home, thread_id)
        && matches!(record.bridge.as_str(), "telegram" | "discord")
    {
        return Err("Repo work happens in the app.".to_string());
    }
    Ok(())
}

fn send_steer(
    shared: &Shared,
    upstream_tx: &impl SendFrame<UpstreamMessage>,
    thread_id: &str,
    turn_id: &str,
    text: &str,
) {
    let id = next_internal_id();
    shared.internal_ids.lock().unwrap_or_else(|p| p.into_inner()).insert(id);
    let msg = json!({
        "id": id,
        "method": "turn/steer",
        "params": {
            "threadId": thread_id,
            "expectedTurnId": turn_id,
            "input": [
                {
                    "type": "text",
                    "text": text,
                    "text_elements": []
                }
            ]
        }
    });
    let _ = upstream_tx.send_frame(UpstreamMessage::Text(msg.to_string().into()));
}

fn send_interrupt(
    shared: &Shared,
    upstream_tx: &impl SendFrame<UpstreamMessage>,
    thread_id: &str,
    turn_id: &str,
) {
    let id = next_internal_id();
    shared.internal_ids.lock().unwrap_or_else(|p| p.into_inner()).insert(id);
    let msg = json!({
        "id": id,
        "method": "turn/interrupt",
        "params": {
            "threadId": thread_id,
            "turnId": turn_id
        }
    });
    let _ = upstream_tx.send_frame(UpstreamMessage::Text(msg.to_string().into()));
}

/// Evaluates live turn watches owned by `shared.tab_id` and issues `turn/steer` or `turn/interrupt`
/// to the app-server as needed.
pub fn check_repo_watches(
    server: &Server,
    shared: &Shared,
    upstream_tx: &impl SendFrame<UpstreamMessage>,
) {
    let actions = server.chat_repos.check_watches_for_tab(shared.tab_id);
    for (thread_id, turn_id, verdict) in actions {
        match verdict {
            RepoVerdict::Steer(text) => {
                send_steer(shared, upstream_tx, &thread_id, &turn_id, &text);
            }
            RepoVerdict::Interrupt(_) => {
                send_interrupt(shared, upstream_tx, &thread_id, &turn_id);
            }
        }
    }
}

/// Handles item, turn, and token-usage notifications for repository bounds and daily budgets.
pub fn handle_notification_repo_limits(
    server: &Server,
    shared: &Shared,
    method: &str,
    params: Option<&Value>,
    upstream_tx: &impl SendFrame<UpstreamMessage>,
) {
    let Some(params) = params else { return };
    if let Some(thread_id) = params.get("threadId").and_then(Value::as_str) {
        server.chat_repos.note_tab_thread(shared.tab_id, thread_id);
    }
    match method {
        "turn/started" => {
            if let (Some(thread_id), Some(turn_id)) = (
                params.get("threadId").and_then(Value::as_str),
                params.pointer("/turn/id").and_then(Value::as_str),
            ) {
                if let Some(record) = server.chat_repos.find_by_app_thread(&server.config.codex_home, thread_id) {
                    let settings = ChatReposSettings::load_from(server.config.user_config.as_deref());
                    let limits = RepoLimits::from_settings(&settings);
                    let now_ms = server.chat_repos.now_ms();
                    let watch = RepoWatch::new(now_ms, limits);
                    if server.chat_repos.register_turn_watch(
                        &server.config.codex_home,
                        &record,
                        turn_id,
                        thread_id,
                        shared.tab_id,
                        watch,
                    ) {
                        check_repo_watches(server, shared, upstream_tx);
                    }
                }
            }
        }
        "item/started" => {
            let thread_id = params.get("threadId").and_then(Value::as_str);
            let turn_id = params.get("turnId").and_then(Value::as_str);
            let kind = params.pointer("/item/type").and_then(Value::as_str).unwrap_or_default();
            let item_id = params.pointer("/item/id").and_then(Value::as_str).unwrap_or_default();
            if server.chat_repos.on_item_started_for_tab(shared.tab_id, thread_id, turn_id, kind, item_id) {
                check_repo_watches(server, shared, upstream_tx);
            }
        }
        "item/completed" => {
            let thread_id = params.get("threadId").and_then(Value::as_str);
            let turn_id = params.get("turnId").and_then(Value::as_str);
            let item_id = params.pointer("/item/id").and_then(Value::as_str).unwrap_or_default();
            if server.chat_repos.on_item_completed_for_tab(shared.tab_id, thread_id, turn_id, item_id) {
                check_repo_watches(server, shared, upstream_tx);
            }
        }
        "thread/tokenUsage/updated" => {
            let thread_id = params.get("threadId").and_then(Value::as_str).unwrap_or_default();
            if let Some(record) = server.chat_repos.find_by_app_thread(&server.config.codex_home, thread_id) {
                let cumulative = params
                    .pointer("/tokenUsage/total/totalTokens")
                    .or_else(|| params.pointer("/total/totalTokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let settings = ChatReposSettings::load_from(server.config.user_config.as_deref());
                if let Some((t_id, turn_id, text)) = server.chat_repos.on_token_usage_for_tab(
                    shared.tab_id,
                    &record,
                    thread_id,
                    settings.tokens_per_day,
                    cumulative,
                ) {
                    send_steer(shared, upstream_tx, &t_id, &turn_id, &text);
                }
                check_repo_watches(server, shared, upstream_tx);
            }
        }
        "turn/completed" => {
            let thread_id = params.get("threadId").and_then(Value::as_str).unwrap_or_default();
            let turn_id = params.pointer("/turn/id").and_then(Value::as_str);
            server.chat_repos.remove_turn_watch(turn_id, thread_id);
            server.chat_repos.clear_pending_approvals_for_thread(thread_id);
            let err_msg = params.pointer("/turn/error/message").and_then(Value::as_str).unwrap_or("");
            let details = params.pointer("/turn/error/additionalDetails").and_then(Value::as_str).unwrap_or("");
            let err_str = params.pointer("/turn/error").and_then(Value::as_str).unwrap_or("");
            let is_busy = err_msg.contains(crate::repo_limits::BENCHMARK_REFUSAL_MARK)
                || details.contains(crate::repo_limits::BENCHMARK_REFUSAL_MARK)
                || err_str.contains(crate::repo_limits::BENCHMARK_REFUSAL_MARK);
            if let Some(record) = server.chat_repos.find_by_app_thread(&server.config.codex_home, thread_id) {
                let dedup_key = turn_id.unwrap_or("turn");
                if is_busy {
                    server.chat_repos.record_event_for_record(
                        &record,
                        Some(thread_id),
                        Some(dedup_key),
                        crate::chat_repos::RepoEventKind::Busy,
                    );
                } else {
                    let status = params
                        .pointer("/turn/status")
                        .and_then(Value::as_str)
                        .unwrap_or("completed");
                    match status {
                        "interrupted" => {
                            server.chat_repos.record_event_for_record(
                                &record,
                                Some(thread_id),
                                Some(dedup_key),
                                crate::chat_repos::RepoEventKind::TurnStopped,
                            );
                        }
                        "failed" => {
                            server.chat_repos.record_event_for_record(
                                &record,
                                Some(thread_id),
                                Some(dedup_key),
                                crate::chat_repos::RepoEventKind::TurnFailed,
                            );
                        }
                        "completed" => {
                            if !server
                                .chat_repos
                                .has_event_dedup(thread_id, dedup_key, "turn_finished")
                            {
                                let files = crate::chat_repos::count_porcelain_lines_sync(
                                    server,
                                    std::path::Path::new(&record.dir),
                                );
                                server.chat_repos.record_event_for_record(
                                    &record,
                                    Some(thread_id),
                                    Some(dedup_key),
                                    crate::chat_repos::RepoEventKind::TurnFinished { files },
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        "error" => {
            let err_msg = params
                .pointer("/error/message")
                .and_then(Value::as_str)
                .or_else(|| params.get("message").and_then(Value::as_str))
                .unwrap_or("");
            if err_msg.contains(crate::repo_limits::BENCHMARK_REFUSAL_MARK) {
                let thread_id = params.get("threadId").and_then(Value::as_str).unwrap_or_default();
                if let Some(record) = server.chat_repos.find_by_app_thread(&server.config.codex_home, thread_id) {
                    let turn_id = params.get("turnId").and_then(Value::as_str).unwrap_or("error");
                    server.chat_repos.record_event_for_record(
                        &record,
                        Some(thread_id),
                        Some(turn_id),
                        crate::chat_repos::RepoEventKind::Busy,
                    );
                }
            }
        }
        "thread/closed" => {
            let thread_id = params.get("threadId").and_then(Value::as_str).unwrap_or_default();
            server.chat_repos.remove_thread_watches(thread_id);
            server.chat_repos.clear_pending_approvals_for_thread(thread_id);
        }
        _ => {}
    }
}

/// One message from the app-server, on its way to the page.
pub fn deliver(
    server: &Server,
    shared: &Shared,
    out: &impl SendFrame<Value>,
    tab: u64,
    text: &str,
    upstream_tx: &impl SendFrame<UpstreamMessage>,
) {
    if text.trim().is_empty() {
        return;
    }
    let (kind, value) = classify(text);
    let Some(mut value) = value.filter(|_| kind != Incoming::NotProtocol) else {
        if shared.public.is_none() { let _ = out.send_frame(event("work://protocol-error", Value::String(text.to_string()))); }
        return;
    };
    if take_internal_id(shared, &value) || server.login.take_login_answer(&value) {
        return;
    }
    if let Some(b) = &shared.public {
        // A public tab is told nothing of a thread its account does not own (PW-60).
        // Whatever shape the event names its thread in (`threadId`, the older `conversationId`, a
        // nested `thread.id`, a turn's or item's own `threadId`); a malformed name is not owned.
        let needs_thread = matches!(&kind, Incoming::ServerRequest { method, .. } if method != "account/chatgptAuthTokens/refresh");
        if matches!(kind, Incoming::Notification { .. } | Incoming::ServerRequest { .. })
            && !crate::public_relay::event_threads(&value).is_some_and(|ids| {
                (!needs_thread || !ids.is_empty()) && server.public_relay.owns_all(&ids, &b.account)
            })
        {
            if let Incoming::ServerRequest { key, .. } = &kind {
                shared.note_server_request(key, false);
            }
            return;
        }
        if value["method"] == "serverRequest/resolved" && let Some(id) = value.pointer("/params/requestId") {
            shared.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id.to_string());
        }
        if let Incoming::Notification { method } = &kind
            && method == "turn/completed"
            && let Some(thread) = value.pointer("/params/threadId").and_then(Value::as_str)
        {
            server.public_relay.turn_completed(thread, &b.account, value.pointer("/params/turn/id").and_then(Value::as_str));
        }
    }
    let request = if kind == Incoming::Response && (shared.public.is_some() || shared.track_lan.load(Ordering::Relaxed)) {
        let key = value["id"].to_string();
        let request = shared.requests.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
        if request.is_none() && shared.public.is_some() {
            return;
        }
        request.map(|(id, request)| { value["id"] = id; request })
    } else {
        None
    };
    if let Some((thread, cwd)) = thread_place(&value) {
        shared.places.lock().unwrap_or_else(|p| p.into_inner()).insert(thread.clone(), PathBuf::from(&cwd));
        server.chat_repos.record_thread_place(&thread, PathBuf::from(cwd));
        server.chat_repos.note_tab_thread(shared.tab_id, &thread);
    }
    // The app-server asks for fresh tokens of the browser session; the answer comes from the
    // primary, never from the page (AUTH §5.8).
    if let Incoming::ServerRequest { method, .. } = &kind
        && method == "account/chatgptAuthTokens/refresh"
    {
        let id = value.get("id").cloned().unwrap_or(Value::Null);
        let (server, tx) = (server.login.clone(), upstream_tx.clone());
        tokio::spawn(async move {
            let answer = server.refresh_answer(id).await;
            let _ = tx.send_frame(UpstreamMessage::text(answer.to_string()));
        });
        return;
    }
    match kind {
        Incoming::ServerRequest { key, method } => {
            if !shared.note_server_request(&key, true) { return }
            if matches!(
                method.as_str(),
                "item/commandExecution/requestApproval"
                    | "item/fileChange/requestApproval"
                    | "item/permissions/requestApproval"
            ) && let Some(thread_id) = value.pointer("/params/threadId").and_then(Value::as_str)
                && let Some(record) = server
                    .chat_repos
                    .find_by_app_thread(&server.config.codex_home, thread_id)
            {
                server
                    .chat_repos
                    .record_approval_waiting(&record, thread_id, &key);
            }
        }
        Incoming::Notification { method } => {
            server.observe_busy(tab, &method, value.get("params"));
            handle_notification_repo_limits(server, shared, &method, value.get("params"), upstream_tx);
        }
        Incoming::Response => {
            let key = value.get("id").map(Value::to_string).unwrap_or_default();
            match (&request, &shared.public) {
                (Some(Request::Claim(account)), public) if value.get("error").is_none() => {
                    let claimed = value.pointer("/result/thread/id").and_then(Value::as_str)
                        .is_some_and(|thread| server.public_relay.claim(thread, account));
                    if !claimed && public.is_some() {
                        value = json!({ "id": value["id"], "error": { "code": -32000, "message": "The node cannot keep this session for your account now." } });
                    }
                }
                (Some(Request::List), Some(b)) => crate::public_relay::filter_list(&server.public_relay, &b.account, &mut value),
                (Some(Request::LatestTurns(thread, stamp)), Some(b)) => {
                    server.public_relay.reconcile(thread, *stamp, &b.account, &b.caps, &value);
                }
                _ => {}
            }
            let folder = shared.openers.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
            if let Some(folder) = folder
                && let Some(thread) = value.pointer("/result/thread/id").and_then(Value::as_str)
            {
                let _ = ask::link_thread(&server.ask_root(), thread, &folder);
            }
            let repo_folder = shared
                .repo_openers
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&key)
                .or_else(|| {
                    value
                        .pointer("/result/thread/parentThreadId")
                        .and_then(Value::as_str)
                        .and_then(|parent| crate::chat_repos::repo_thread_cwd(&server.config.codex_home, parent))
                        .map(PathBuf::from)
                });
            if let Some(folder) = repo_folder {
                if let Some((thread, _)) = thread_place(&value) {
                    let _ = server.chat_repos.record_app_thread(&server.config.codex_home, &folder, &thread);
                } else if let Some(thread) = value.pointer("/result/thread/id").and_then(Value::as_str) {
                    let _ = server.chat_repos.record_app_thread(&server.config.codex_home, &folder, thread);
                }
            }
            let turn_thread = shared.turn_start_threads.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
            // The answer to a counted start settles it: an error leaves the count to what else runs
            // on the thread, a success names the turn the count now waits on.
            if let (Some(b), Some(Request::Start(thread))) = (&shared.public, request) {
                if value.get("error").is_some() {
                    server.public_relay.start_failed(&thread, &b.account);
                } else {
                    server.public_relay.start_answered(&thread, &b.account, value.pointer("/result/turn/id").and_then(Value::as_str));
                }
            }
            if let Some(err_msg) = value.pointer("/error/message").and_then(Value::as_str) {
                if err_msg.contains(crate::repo_limits::BENCHMARK_REFUSAL_MARK) {
                    if let Some(thread_id) = turn_thread {
                        if let Some(record) = server.chat_repos.find_by_app_thread(&server.config.codex_home, &thread_id) {
                            server.chat_repos.record_event_for_record(
                                &record,
                                Some(&thread_id),
                                Some(&key),
                                crate::chat_repos::RepoEventKind::Busy,
                            );
                        }
                    }
                }
            }
        }
        Incoming::NotProtocol => {}
    }
    let _ = out.send_frame(event("work://message", value));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_full_public_queue_closes_the_socket_without_delivering_an_extra_frame() {
        let stop = Arc::new(tokio::sync::Notify::new());
        let (tx, mut rx) = relay_queue(Some(&stop));
        for n in 0..PUBLIC_QUEUE {
            tx.send_frame(n).unwrap();
        }
        assert!(tx.send_frame(PUBLIC_QUEUE).is_err());
        tokio::time::timeout(Duration::from_secs(1), stop.notified()).await.unwrap();
        drop(tx);
        for n in 0..PUBLIC_QUEUE {
            assert_eq!(rx.next().await, Some(n));
        }
        assert!(rx.next().await.is_none());
    }

    #[tokio::test]
    async fn a_failed_upstream_write_signals_public_teardown_without_a_read_event() {
        let stop = Arc::new(tokio::sync::Notify::new());
        let sink = Box::pin(futures::sink::unfold((), |(), _| async { Err::<(), ()>(()) }));
        let frames = futures::stream::iter([UpstreamMessage::text("frame")]);
        write_upstream(sink, frames, Some(stop.clone())).await;
        tokio::time::timeout(Duration::from_secs(1), stop.notified()).await.unwrap();
    }

    #[test]
    fn ambiguous_or_oversized_server_questions_leave_no_reply_authorized() {
        let mut shared = Shared::default();
        shared.stop = Some(Arc::new(tokio::sync::Notify::new()));
        for owned in [true, false] {
            assert!(shared.note_server_request("question", true));
            assert!(!shared.note_server_request("question", owned));
            assert!(shared.pending.lock().unwrap().is_empty());
        }
        assert!(!shared.note_server_request(&"x".repeat(259), true));
        for n in 0..MAX_IN_FLIGHT { assert!(shared.note_server_request(&n.to_string(), true)); }
        assert!(!shared.note_server_request("extra", true));
        assert!(shared.pending.lock().unwrap().is_empty());
    }

    #[test]
    fn public_requests_share_one_bounded_table_and_a_distinct_internal_namespace() {
        use crate::public::PublicAuth;
        let mut shared = Shared::default();
        shared.public = Some(crate::public_relay::Binding { account: "account-a".into(), caps: std::sync::Arc::new(crate::public::NoSignIn).caps(), tab: 1 });
        let rpc = |id: Value| json!({"method":"initialize","id":id});
        let numeric = shared.request_id(&rpc(json!(INTERNAL_REQUEST_ID_BASE))).unwrap().unwrap();
        assert_ne!(numeric, json!(INTERNAL_REQUEST_ID_BASE));
        assert_ne!(Some(numeric.clone()), shared.request_id(&rpc(numeric.clone())).unwrap());
        for id in [Value::Null, json!([]), json!("x".repeat(257))] {
            assert!(shared.request_id(&rpc(id)).is_err());
        }
        for n in 0..MAX_IN_FLIGHT {
            shared.requests.lock().unwrap().insert(n.to_string(), (json!(n), Request::Ordinary));
        }
        assert!(shared.request_id(&rpc(json!(MAX_IN_FLIGHT))).is_err());
        assert_eq!(shared.requests.lock().unwrap().len(), MAX_IN_FLIGHT);
    }

    #[test]
    fn internal_ids_match_only_issued_set_and_do_not_drop_client_timestamps() {
        let shared = Shared::default();
        // A client response with a timestamp ID >= 9e9 or "lw-internal-..." that was NOT issued by
        // this relay must not be dropped.
        assert!(!take_internal_id(&shared, &json!({ "id": 9_500_000_000i64, "result": {} })));
        assert!(!take_internal_id(&shared, &json!({ "id": "9500000000", "result": {} })));
        assert!(!take_internal_id(&shared, &json!({ "id": "lw-internal-1", "result": {} })));

        // An ID issued via send_steer is recorded in `shared.internal_ids`, matched once, and removed.
        let (tx, mut rx) = mpsc::unbounded_channel();
        send_steer(&shared, &tx, "t1", "turn-1", "stop");
        let sent = rx.try_recv().unwrap();
        let UpstreamMessage::Text(text) = sent else { panic!("expected text") };
        let parsed: Value = serde_json::from_str(text.as_str()).unwrap();
        let issued = parsed["id"].as_i64().unwrap();
        assert!(issued >= INTERNAL_REQUEST_ID_BASE);
        assert!(take_internal_id(&shared, &json!({ "id": issued, "result": {} })));
        // Once removed, a second response with the same ID is no longer in the set.
        assert!(!take_internal_id(&shared, &json!({ "id": issued, "result": {} })));
    }

    #[test]
    fn watch_message_passes_everything_when_not_watching() {
        let m = json!({ "id": 1, "method": "turn/start", "params": {} });
        assert_eq!(watch_message(false, m.clone()).unwrap(), m);
    }

    #[test]
    fn watch_message_allows_initialized_notification_only_without_id() {
        let note = json!({ "method": "initialized" });
        assert_eq!(watch_message(true, note.clone()).unwrap(), note);
        assert!(watch_message(true, json!({ "id": 2, "method": "initialized" })).is_err());
    }

    #[test]
    fn watch_message_trims_thread_resume_to_the_thread_id() {
        let m = json!({ "id": 3, "method": "thread/resume", "params": { "threadId": "t9", "cwd": "/x" } });
        let out = watch_message(true, m).unwrap();
        assert_eq!(out, json!({ "id": 3, "method": "thread/resume", "params": { "threadId": "t9" } }));
    }

    #[test]
    fn watch_message_refuses_resume_without_thread_id_and_unknown_methods() {
        assert!(watch_message(true, json!({ "id": 4, "method": "thread/resume", "params": {} })).is_err());
        let err = watch_message(true, json!({ "id": 5, "method": "turn/start", "params": {} })).unwrap_err();
        assert!(err.contains("watch threads only"));
        assert!(watch_message(true, json!({ "params": {} })).is_err());
    }

    #[test]
    fn send_interrupt_issues_an_internal_turn_interrupt() {
        let shared = Shared::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        send_interrupt(&shared, &tx, "t1", "turn-7");
        let UpstreamMessage::Text(text) = rx.try_recv().unwrap() else { panic!("expected text") };
        let parsed: Value = serde_json::from_str(text.as_str()).unwrap();
        assert_eq!(parsed["method"], "turn/interrupt");
        assert_eq!(parsed["params"]["threadId"], "t1");
        assert_eq!(parsed["params"]["turnId"], "turn-7");
        assert!(take_internal_id(&shared, &json!({ "id": parsed["id"].clone(), "result": {} })));
    }

    #[test]
    fn take_internal_id_ignores_requests_carrying_a_method() {
        let shared = Shared::default();
        let id = next_internal_id();
        shared.internal_ids.lock().unwrap().insert(id);
        assert!(!take_internal_id(&shared, &json!({ "id": id, "method": "x" })));
        assert!(take_internal_id(&shared, &json!({ "id": id, "result": {} })));
    }

    #[test]
    fn next_internal_id_is_strictly_increasing() {
        let a = next_internal_id();
        let b = next_internal_id();
        assert!(b > a && a >= INTERNAL_REQUEST_ID_BASE);
    }
}
