//! The bridge's one connection to the agent, through `ragon web` (RAGON_CHAT §2).
//!
//! The hub talks to the agent through an [`AgentHandle`] (requests with answers, responses to the
//! server's requests) and reads what the agent says from an event channel: every notification and
//! server request the app-server sends, plus `ragon/connected` each time a connection is
//! (re)made, so the hub knows its thread subscriptions are gone. [`run_link`] is the real
//! connection: it signs in to `ragon web` the way `ragon web ask` does (a one-time login code
//! written into its state folder, traded for a session cookie), opens `/ws`, and relays. A dropped
//! connection, a restarted `ragon web` (whose sessions live in memory) or a refused upgrade all lead
//! to the same place: sign in again and reconnect, with a backoff capped at a minute. The tests
//! drive the hub through a scripted stand-in on the same two channels.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::LazyLock;
use std::time::Duration;
use std::time::Instant;

use futures::SinkExt;
use futures::StreamExt;
use ragon_log::telemetry;
use ragon_log::telemetry::Channel;
use ragon_log::telemetry::TurnTraces;
use serde::Deserialize;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header;

use ragon_web_server::ask_client::MadeFile;
use ragon_web_server::ask_client::Saved;


/// The event the link sends after every successful (re)connection. Its `params` name the link:
/// `{"link": "own"}` or `{"key": <binding key>}`.
pub const CONNECTED: &str = "ragon/connected";
/// Sent to the hub when the answers-only link loses its connection: `{"method": ANSWERS_LOST}`. That
/// link sends no [`CONNECTED`]; its sign-in loses nothing, and a question may be waiting for it.
pub const ANSWERS_LOST: &str = "ragon/answers-lost";

/// The event a keyed link sends when `ragon web` refuses its binding key with 403 (the key's account
/// is not the one this home belongs to): `{"method": FORBIDDEN_EVENT, "params": {"key": <key>, "state":
/// <ragon web's state folder, an `OsString`>, "account": <the user id of the key's account, or null>}}`.
pub const FORBIDDEN_EVENT: &str = "ragon/forbidden";

/// The error every request of a refused keyed link gets, until its next attempt.
pub const FORBIDDEN_ERROR: &str = "ragon web on this machine does not serve this account (403)";

/// How long a refused keyed link waits before it asks `ragon web` again: the home's account can
/// change, so the link is not left dead, but it does not loop either. What is asked of it once the key's
/// account is served ends the wait.
pub const FORBIDDEN_RETRY: Duration = Duration::from_secs(600);

/// The user id `ragon web` with the state folder `state` serves, by its own reading; `None` when it serves
/// nobody or that cannot be read.
fn served_account(state: &Path) -> Option<String> {
    ragon_web_server::server::served_account_in(state, state.parent()?)
}

/// Whether `ragon web` serves the refused account now, by the `params` of a [`FORBIDDEN_EVENT`]: whatever was
/// served in between, it is worth asking again. Nobody, or a sign-in that cannot be read, is not that account.
pub(crate) fn refusal_outdated(params: &Value) -> bool {
    let Some(account) = params.get("account").and_then(Value::as_str) else { return false };
    OsString::deserialize(&params["state"]).is_ok_and(|state| served_account(Path::new(&state)).as_deref() == Some(account))
}

/// When the bridge accepted a messenger's message, and as which component of the telemetry schema
/// (specs/DREAMFERENCE_OBSERVABILITY.md §2.1): nothing of the message itself.
#[derive(Clone, Copy, Debug)]
pub struct Accepted {
    pub component: &'static str,
    pub at: Instant,
}

/// The ways to the telemetry writer for the components this bridge speaks for.
pub type Channels = Arc<[Channel; 2]>;

/// Channels that follow the switch in the `config.toml` at `config`.
pub fn channels(config: Option<PathBuf>) -> Channels {
    Arc::new([Channel::new("chat", config.clone()), Channel::new("matrix", config)])
}

static CHANNELS: LazyLock<Channels> = LazyLock::new(|| channels(telemetry::default_config()));

/// What the hub asks of the agent.
pub enum AgentCommand {
    /// `accepted`: for a turn, the message it answers.
    Request { method: String, params: Value, accepted: Option<Accepted>, reply: oneshot::Sender<Result<Value, String>> },
    /// `sent`, where given, is told whether `ragon web` took the answer.
    Respond { id: Value, result: Value, sent: Option<oneshot::Sender<bool>> },
    /// An attachment into a thread's Ask folder (`/api/upload`, with the link's cookie).
    Upload { thread: String, name: String, image: bool, bytes: Vec<u8>, reply: oneshot::Sender<Result<Saved, String>> },
    /// A voice message to text (`/api/transcribe`).
    Transcribe { media: String, bytes: Vec<u8>, reply: oneshot::Sender<Result<String, String>> },
    /// The files a thread's agent changed since a time (`/api/ask/files`).
    MadeFiles { thread: String, since_ms: u64, reply: oneshot::Sender<Result<Vec<MadeFile>, String>> },
    /// One of them (`/api/ask/file`).
    MadeFile { thread: String, name: String, reply: oneshot::Sender<Result<Vec<u8>, String>> },
    /// A JSON call to one of `ragon web`'s own routes (Night Shift's): GET, or POST with a body.
    Web { path: String, body: Option<Value>, reply: oneshot::Sender<Result<Value, String>> },
    /// An HTTP JSON call with an explicit method (`GET`, `POST`, `PATCH`, `DELETE`) to `ragon web`.
    WebRequest { method: String, path: String, body: Option<Value>, reply: oneshot::Sender<Result<Value, String>> },
}

/// The hub's side of the connection.
#[derive(Clone)]
pub struct AgentHandle {
    tx: mpsc::UnboundedSender<AgentCommand>,
}

/// Names one link without keeping it open, so a revoked link still closes.
#[derive(Clone)]
pub(crate) struct LinkId(mpsc::WeakUnboundedSender<AgentCommand>);

impl LinkId {
    /// The link itself, while it is open.
    pub(crate) fn handle(&self) -> Option<AgentHandle> {
        self.0.upgrade().map(|tx| AgentHandle { tx })
    }

    /// Whether `other` is this same link (not just one with the same account).
    pub(crate) fn is(&self, other: &AgentHandle) -> bool {
        self.0.upgrade().is_some_and(|tx| tx.same_channel(&other.tx))
    }
}

impl AgentHandle {
    pub(crate) fn id(&self) -> LinkId {
        LinkId(self.tx.downgrade())
    }

    /// A handle and the receiving end the link (or a test's stand-in) serves.
    pub fn channel() -> (AgentHandle, mpsc::UnboundedReceiver<AgentCommand>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (AgentHandle { tx }, rx)
    }

    /// Sends a request to the app-server and waits for its result.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        self.ask(method, params, None).await
    }

    /// Starts a turn for the message `accepted` tells of.
    pub async fn start_turn(&self, params: Value, accepted: Accepted) -> Result<Value, String> {
        self.ask("turn/start", params, Some(accepted)).await
    }

    async fn ask(&self, method: &str, params: Value, accepted: Option<Accepted>) -> Result<Value, String> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(AgentCommand::Request { method: method.to_string(), params, accepted, reply })
            .map_err(|_| "the bridge to ragon web has stopped".to_string())?;
        answer.await.map_err(|_| "the connection to ragon web was lost".to_string())?
    }

    /// Answers one of the server's requests (an approval).
    pub fn respond(&self, id: Value, result: Value) {
        let _ = self.tx.send(AgentCommand::Respond { id, result, sent: None });
    }

    /// [`Self::respond`], saying whether `ragon web` took the answer over the connection it has now.
    /// A receiver that ends without a word means it did not.
    pub fn respond_confirmed(&self, id: Value, result: Value) -> oneshot::Receiver<bool> {
        let (sent, confirmed) = oneshot::channel();
        let _ = self.tx.send(AgentCommand::Respond { id, result, sent: Some(sent) });
        confirmed
    }

    /// The files `thread`'s agent changed since `since_ms`.
    pub async fn made_files(&self, thread: &str, since_ms: u64) -> Result<Vec<MadeFile>, String> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(AgentCommand::MadeFiles { thread: thread.to_string(), since_ms, reply })
            .map_err(|_| "the bridge to ragon web has stopped".to_string())?;
        answer.await.map_err(|_| "the connection to ragon web was lost".to_string())?
    }

    /// A JSON call to `ragon web` itself (`/api/night/…`).
    pub async fn web(&self, path: &str, body: Option<Value>) -> Result<Value, String> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(AgentCommand::Web { path: path.to_string(), body, reply })
            .map_err(|_| "the bridge to ragon web has stopped".to_string())?;
        answer.await.map_err(|_| "the connection to ragon web was lost".to_string())?
    }

    /// An HTTP JSON call (`GET`, `POST`, `PATCH`, `DELETE`) to `ragon web` (`/api/automations`).
    pub async fn web_request(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(AgentCommand::WebRequest { method: method.to_string(), path: path.to_string(), body, reply })
            .map_err(|_| "the bridge to ragon web has stopped".to_string())?;
        answer.await.map_err(|_| "the connection to ragon web was lost".to_string())?
    }

    /// One file of `thread`'s folder.
    pub async fn made_file(&self, thread: &str, name: &str) -> Result<Vec<u8>, String> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(AgentCommand::MadeFile { thread: thread.to_string(), name: name.to_string(), reply })
            .map_err(|_| "the bridge to ragon web has stopped".to_string())?;
        answer.await.map_err(|_| "the connection to ragon web was lost".to_string())?
    }

    /// A voice message to text, by the speech-to-text service on this machine.
    pub async fn transcribe(&self, media: &str, bytes: Vec<u8>) -> Result<String, String> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(AgentCommand::Transcribe { media: media.to_string(), bytes, reply })
            .map_err(|_| "the bridge to ragon web has stopped".to_string())?;
        answer.await.map_err(|_| "the connection to ragon web was lost".to_string())?
    }

    /// Uploads an attachment into `thread`'s Ask folder; `ragon web` reads an image's text.
    pub async fn upload(&self, thread: &str, name: &str, image: bool, bytes: Vec<u8>) -> Result<Saved, String> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(AgentCommand::Upload { thread: thread.to_string(), name: name.to_string(), image, bytes, reply })
            .map_err(|_| "the bridge to ragon web has stopped".to_string())?;
        answer.await.map_err(|_| "the connection to ragon web was lost".to_string())?
    }
}

/// Where `ragon web` is: its state folder (for login codes and its port), and how to start it.
#[derive(Clone, Debug)]
pub struct WebTarget {
    pub state: PathBuf,
    /// `ragon`, to run `ragon web start` when nothing answers.
    pub ragon: Option<PathBuf>,
    /// A bound user's binding key (AUTH §14.1): sent as `Authorization: Bearer <key>`, so the
    /// agent runs as that user. `None` keeps the device cookie of the loopback sign-in.
    pub key: Option<String>,
}

type Socket = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

/// Why there is no connection to `ragon web`.
enum NoLink {
    /// It answered 403; for a binding key, with the user id of the key's account.
    Forbidden(Option<String>),
    Failed(String),
}

impl From<String> for NoLink {
    fn from(err: String) -> Self {
        NoLink::Failed(err)
    }
}

async fn open(target: &WebTarget, path: &str) -> Result<(Socket, u16, String), NoLink> {
    let port = ragon_web_server::cli::running_port(&target.state);
    if ragon_web_server::cli::probe(&target.state, port).is_none()
        && let Some(ragon) = &target.ragon
        && let Ok(mut command) = ragon_safegit::programs::given(ragon) {
            let _ = tokio::task::spawn_blocking(move || command.args(["web", "start"]).status()).await;
            for _ in 0..60 {
                if ragon_web_server::cli::probe(&target.state, ragon_web_server::cli::running_port(&target.state)).is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    let port = ragon_web_server::cli::running_port(&target.state);
    let cookie = match &target.key {
        Some(key) => format!("Bearer {key}"),
        None => ragon_web_server::ask_client::sign_in(&target.state, port).await?,
    };
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.map_err(|err| format!("ragon web is not answering on port {port}: {err}"))?;
    let mut request = format!("ws://127.0.0.1:{port}{path}").into_client_request().map_err(|err| err.to_string())?;
    let headers = request.headers_mut();
    headers.insert(header::ORIGIN, HeaderValue::from_str(&format!("http://127.0.0.1:{port}")).map_err(|err| err.to_string())?);
    let (name, value) = match cookie.strip_prefix("Bearer ") {
        Some(_) => (header::AUTHORIZATION, cookie.as_str()),
        None => (header::COOKIE, cookie.as_str()),
    };
    headers.insert(name, HeaderValue::from_str(value).map_err(|err| err.to_string())?);
    let (socket, _) = tokio_tungstenite::client_async(request, stream).await.map_err(|err| match err {
        tokio_tungstenite::tungstenite::Error::Http(response) if response.status().as_u16() == 403 => {
            NoLink::Forbidden(response.headers().get(ragon_web_server::server::REFUSED_ACCOUNT_HEADER).and_then(|id| id.to_str().ok()).map(str::to_string))
        }
        err => NoLink::Failed(format!("ragon web refused the bridge: {err}")),
    })?;
    Ok((socket, port, cookie))
}

/// One bridge connection: the frames `ragon web`'s relay speaks (`{"call", "message"}` out,
/// `{"answer", …}` and `{"event": {"channel", "payload"}}` in).
struct Session {
    socket: Socket,
    /// `ragon web`'s port and this connection's session cookie, for uploads.
    port: u16,
    cookie: String,
    next_call: u64,
    next_id: u64,
    calls: HashMap<u64, oneshot::Sender<Result<Value, String>>>,
    requests: HashMap<String, oneshot::Sender<Result<Value, String>>>,
    /// The call that carried each request: a refused `work/send` fails its request at once.
    acks: HashMap<u64, String>,
    /// The traces of the turns sent here, per component; empty while telemetry is off.
    traces: Vec<(&'static str, TurnTraces)>,
}

/// The log's line for a message that `ragon web` refused.
fn refused_message(error: &str) -> String {
    format!("ragon chat: ragon web refused a message: {}", ragon_log::log_reason(error))
}

enum Frame {
    Answer(u64, Result<Value, String>),
    Message(Value),
    Exit,
    Other,
}

fn parse(text: &str) -> Frame {
    let Ok(frame) = serde_json::from_str::<Value>(text) else { return Frame::Other };
    if let Some(call) = frame.get("answer").and_then(Value::as_u64) {
        let result = match frame.get("error") {
            Some(error) => Err(error.as_str().unwrap_or("refused").to_string()),
            None => Ok(frame.get("result").cloned().unwrap_or(Value::Null)),
        };
        return Frame::Answer(call, result);
    }
    match frame.pointer("/event/channel").and_then(Value::as_str) {
        Some("work://message") => Frame::Message(frame["event"]["payload"].clone()),
        Some("work://exit") => Frame::Exit,
        _ => Frame::Other,
    }
}

impl Session {
    async fn send_call(&mut self, message: Value) -> Result<u64, String> {
        self.next_call += 1;
        self.socket
            .send(Message::Text(json!({ "call": self.next_call, "message": message }).to_string().into()))
            .await
            .map_err(|err| err.to_string())?;
        Ok(self.next_call)
    }

    async fn call(&mut self, message: Value) -> Result<oneshot::Receiver<Result<Value, String>>, String> {
        let (tx, rx) = oneshot::channel();
        let call = self.send_call(message).await?;
        self.calls.insert(call, tx);
        Ok(rx)
    }

    /// Sends a JSON-RPC request; its response is matched by id when it arrives.
    async fn request(&mut self, method: &str, params: Value, accepted: Option<Accepted>, reply: oneshot::Sender<Result<Value, String>>) {
        self.next_id += 1;
        let id = self.next_id;
        let message = json!({ "id": id, "method": method, "params": params });
        let mut call = json!({ "type": "work/send", "message": message });
        if let Some(accepted) = accepted
            && let Some((_, traces)) = self.traces.iter_mut().find(|(component, _)| *component == accepted.component)
            && let Some(forward) = traces.begin(&call["message"], accepted.at.elapsed(), None)
        {
            call["traceparent"] = json!(forward.header());
        }
        match self.send_call(call).await {
            Ok(call) => {
                self.requests.insert(id.to_string(), reply);
                self.acks.insert(call, id.to_string());
            }
            Err(err) => {
                self.trace(|traces| traces.unsent(&json!(id)));
                let _ = reply.send(Err(err));
            }
        }
    }

    fn trace(&mut self, mut happened: impl FnMut(&mut TurnTraces)) {
        for (_, traces) in &mut self.traces {
            happened(traces);
        }
    }

    /// Reads frames until the call's answer arrives, keeping app-server messages for `events`.
    async fn handshake_call(&mut self, message: Value, events: &mpsc::UnboundedSender<Value>) -> Result<Value, String> {
        let rx = self.call(message).await?;
        self.wait(rx, events).await
    }

    async fn wait(&mut self, mut rx: oneshot::Receiver<Result<Value, String>>, events: &mpsc::UnboundedSender<Value>) -> Result<Value, String> {
        loop {
            if let Ok(result) = rx.try_recv() {
                return result;
            }
            let Some(frame) = self.socket.next().await else { return Err("ragon web closed the connection".to_string()) };
            let text = match frame.map_err(|err| err.to_string())? {
                Message::Text(text) => text.as_str().to_string(),
                Message::Close(_) => return Err("ragon web closed the connection".to_string()),
                _ => continue,
            };
            if !self.dispatch(&text, events) {
                return Err("the agent's server stopped".to_string());
            }
        }
    }

    /// Handles one frame. Returns false when the agent's server went away.
    fn dispatch(&mut self, text: &str, events: &mpsc::UnboundedSender<Value>) -> bool {
        match parse(text) {
            Frame::Answer(call, result) => {
                // A refused work/send means its request will get no response: fail it now.
                if let Some(id) = self.acks.remove(&call)
                    && let Err(error) = &result
                    && let Some(reply) = self.requests.remove(&id)
                {
                    self.trace(|traces| traces.refused(&json!(id.parse::<u64>().unwrap_or_default())));
                    let _ = reply.send(Err(error.clone()));
                }
                if let Some(tx) = self.calls.remove(&call) {
                    let _ = tx.send(result);
                } else if let Err(error) = result {
                    eprintln!("{}", refused_message(&error));
                }
                true
            }
            Frame::Message(message) => {
                self.trace(|traces| traces.message(&message));
                let is_response = message.get("method").is_none() && message.get("id").is_some();
                if is_response {
                    let key = message.get("id").map(|id| id.as_u64().map(|n| n.to_string()).unwrap_or_else(|| id.to_string())).unwrap_or_default();
                    if let Some(reply) = self.requests.remove(&key) {
                        let result = match message.get("error") {
                            Some(error) => Err(error.get("message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| error.to_string())),
                            None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                        };
                        let _ = reply.send(result);
                    }
                } else {
                    let _ = events.send(message);
                }
                true
            }
            Frame::Exit => false,
            Frame::Other => true,
        }
    }

    fn fail_all(&mut self, error: &str) {
        for (_, tx) in self.calls.drain() {
            let _ = tx.send(Err(error.to_string()));
        }
        for (_, tx) in self.requests.drain() {
            let _ = tx.send(Err(error.to_string()));
        }
        self.acks.clear();
    }
}

async fn connect(target: &WebTarget, path: &str, events: &mpsc::UnboundedSender<Value>, channels: &Channels) -> Result<Session, NoLink> {
    let (socket, port, cookie) = open(target, path).await?;
    let traces = channels.iter().filter_map(|c| Some((c.component(), c.turns("messenger.accept", "messenger.forward")?.without_sizes()))).collect();
    let mut session = Session { socket, port, cookie, next_call: 0, next_id: 0, calls: HashMap::new(), requests: HashMap::new(), acks: HashMap::new(), traces };
    session.handshake_call(json!({ "type": "work/start" }), events).await?;
    let (tx, rx) = oneshot::channel();
    // `thread/start` with a window tool (`dynamicTools`) is refused to a client that did not say this.
    let info = json!({ "clientInfo": { "name": "ragon-chat", "title": null, "version": env!("CARGO_PKG_VERSION") },
        "capabilities": { "experimentalApi": true } });
    session.request("initialize", info, None, tx).await;
    session.wait(rx, events).await?;
    session.handshake_call(json!({ "type": "work/send", "message": { "method": "initialized" } }), events).await?;
    Ok(session)
}

/// Serves `commands` over `ragon web` until the hub drops its handle, reconnecting as needed.
pub async fn run_link(target: WebTarget, commands: mpsc::UnboundedReceiver<AgentCommand>, events: mpsc::UnboundedSender<Value>) {
    run_link_traced(target, commands, events, CHANNELS.clone()).await;
}

/// Where `ragon web` holds a bridge's socket to the answers-only profile (GR-9). A `ragon web` without
/// it answers 404, so this link never becomes a wider one.
const ANSWERS_PATH: &str = "/ws/answers";

/// [`run_link`] for the link that answers someone who is not a named member of a group (GR-9).
pub async fn run_answers_link(target: WebTarget, commands: mpsc::UnboundedReceiver<AgentCommand>, events: mpsc::UnboundedSender<Value>) {
    serve_link(target, ANSWERS_PATH, commands, events, CHANNELS.clone()).await;
}

/// [`run_link`] with the telemetry of `channels`.
pub async fn run_link_traced(target: WebTarget, commands: mpsc::UnboundedReceiver<AgentCommand>, events: mpsc::UnboundedSender<Value>, channels: Channels) {
    serve_link(target, "/ws", commands, events, channels).await;
}

/// Fails `command`: there is no connection to `ragon web`, for the reason `err`.
fn refuse(command: AgentCommand, err: &str) {
    let error = format!("ragon web is not reachable: {err}");
    match command {
        AgentCommand::Request { reply, .. } | AgentCommand::Web { reply, .. } | AgentCommand::WebRequest { reply, .. } => { let _ = reply.send(Err(error)); }
        AgentCommand::Respond { sent, .. } => { if let Some(sent) = sent { let _ = sent.send(false); } }
        AgentCommand::Upload { reply, .. } => { let _ = reply.send(Err(error)); }
        AgentCommand::Transcribe { reply, .. } => { let _ = reply.send(Err(error)); }
        AgentCommand::MadeFiles { reply, .. } => { let _ = reply.send(Err(error)); }
        AgentCommand::MadeFile { reply, .. } => { let _ = reply.send(Err(error)); }
    }
}

async fn serve_link(target: WebTarget, path: &str, mut commands: mpsc::UnboundedReceiver<AgentCommand>, events: mpsc::UnboundedSender<Value>, channels: Channels) {
    let answers = path == ANSWERS_PATH;
    let mut backoff = Duration::from_secs(1);
    // What ended the wait of a refused link: the first thing asked over the next connection.
    let mut held: Option<AgentCommand> = None;
    loop {
        let mut session = match connect(&target, path, &events, &channels).await {
            Ok(session) => session,
            Err(err) => {
                // A keyed link that `ragon web` refuses with 403 serves another account: say so once to
                // the hub and ask again only after a long wait, not in a loop.
                let (err, account) = match err {
                    NoLink::Forbidden(account) => (FORBIDDEN_ERROR.to_string(), account),
                    NoLink::Failed(err) => (err, None),
                };
                let forbidden = target.key.is_some() && err == FORBIDDEN_ERROR;
                let refusal = json!({ "key": target.key, "state": target.state.clone().into_os_string(), "account": account });
                let wait = if forbidden { FORBIDDEN_RETRY } else { backoff };
                if forbidden {
                    eprintln!("ragon chat: ragon web refused a paired chat's link ({err}); retrying in {}s", wait.as_secs());
                    let _ = events.send(json!({ "method": FORBIDDEN_EVENT, "params": refusal }));
                } else {
                    eprintln!("ragon chat: could not reach ragon web ({err}); retrying in {}s", backoff.as_secs());
                }
                if let Some(command) = held.take() {
                    refuse(command, &err);
                }
                // Requests made meanwhile fail fast rather than wait for a connection.
                let deadline = tokio::time::sleep(wait);
                tokio::pin!(deadline);
                loop {
                    tokio::select! {
                        () = &mut deadline => break,
                        command = commands.recv() => match command {
                            None => return,
                            Some(command) if forbidden && refusal_outdated(&refusal) => {
                                held = Some(command);
                                break;
                            }
                            Some(command) => refuse(command, &err),
                        },
                    }
                }
                if !forbidden {
                    backoff = (backoff * 2).min(Duration::from_secs(60));
                }
                continue;
            }
        };
        backoff = Duration::from_secs(1);
        if !answers {
            let params = match &target.key {
                Some(key) => json!({ "key": key }),
                None => json!({ "link": "own" }),
            };
            let _ = events.send(json!({ "method": CONNECTED, "params": params }));
        }
        loop {
            tokio::select! {
                command = async { match held.take() { None => commands.recv().await, held => held } } => match command {
                    None => {
                        let _ = session.socket.close(None).await;
                        return;
                    }
                    Some(AgentCommand::Request { method, params, accepted, reply }) => session.request(&method, params, accepted, reply).await,
                    Some(AgentCommand::Respond { id, result, sent }) => {
                        let message = json!({ "type": "work/send", "message": { "id": id, "result": result } });
                        let outcome = match sent {
                            None => session.send_call(message).await.map(|_| ()),
                            // `ragon web` answers each `work/send`: an error when this connection never
                            // asked the question.
                            Some(sent) => session.call(message).await.map(|answer| {
                                tokio::spawn(async move {
                                    let _ = sent.send(matches!(answer.await, Ok(Ok(_))));
                                });
                            }),
                        };
                        if let Err(err) = outcome {
                            eprintln!("ragon chat: could not answer the agent: {err}");
                        }
                    }
                    Some(AgentCommand::MadeFiles { thread, since_ms, reply }) => {
                        let (port, cookie) = (session.port, session.cookie.clone());
                        tokio::spawn(async move {
                            let _ = reply.send(ragon_web_server::ask_client::made_files(port, &cookie, &thread, since_ms).await);
                        });
                    }
                    Some(AgentCommand::Web { path, body, reply }) => {
                        let (port, cookie) = (session.port, session.cookie.clone());
                        tokio::spawn(async move {
                            let _ = reply.send(ragon_web_server::ask_client::web_json(port, &cookie, &path, body.as_ref()).await);
                        });
                    }
                    Some(AgentCommand::WebRequest { method, path, body, reply }) => {
                        let (port, cookie) = (session.port, session.cookie.clone());
                        tokio::spawn(async move {
                            let _ = reply.send(ragon_web_server::ask_client::web_request(port, &cookie, &method, &path, body.as_ref()).await);
                        });
                    }
                    Some(AgentCommand::MadeFile { thread, name, reply }) => {
                        let (port, cookie) = (session.port, session.cookie.clone());
                        tokio::spawn(async move {
                            let _ = reply.send(ragon_web_server::ask_client::made_file(port, &cookie, &thread, &name).await);
                        });
                    }
                    Some(AgentCommand::Transcribe { media, bytes, reply }) => {
                        let (port, cookie) = (session.port, session.cookie.clone());
                        tokio::spawn(async move {
                            let _ = reply.send(ragon_web_server::ask_client::transcribe(port, &cookie, &media, &bytes).await);
                        });
                    }
                    Some(AgentCommand::Upload { thread, name, image, bytes, reply }) => {
                        // Over HTTP beside the socket, so a large file or a slow read holds nothing up.
                        let (port, cookie) = (session.port, session.cookie.clone());
                        tokio::spawn(async move {
                            let _ = reply.send(ragon_web_server::ask_client::upload(port, &cookie, &thread, &name, image, &bytes).await);
                        });
                    }
                },
                frame = session.socket.next() => {
                    let text = match frame {
                        Some(Ok(Message::Text(text))) => text.as_str().to_string(),
                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                        Some(Ok(_)) => continue,
                    };
                    if !session.dispatch(&text, &events) {
                        break;
                    }
                }
            }
        }
        session.fail_all("the connection to ragon web was lost");
        if answers {
            let _ = events.send(json!({ "method": ANSWERS_LOST }));
        }
        eprintln!("ragon chat: the connection to ragon web closed; signing in again");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_of_a_refused_message_is_short_and_holds_no_credential() {
        let error = format!("the thread is closed\nAuthorization: Bearer sk-ragon-hunter2hunter2hunter2\n{}", "and more ".repeat(200));
        let line = refused_message(&error);
        assert!(line.starts_with("ragon chat: ragon web refused a message: the thread is closed "), "{line}");
        assert!(!line.contains("hunter2") && !line.contains('\n') && line.len() < 450, "{line}");
    }

    #[test]
    fn frames_are_told_apart() {
        assert!(matches!(parse(r#"{"answer":3,"result":null}"#), Frame::Answer(3, Ok(Value::Null))));
        assert!(matches!(parse(r#"{"answer":4,"error":"no"}"#), Frame::Answer(4, Err(e)) if e == "no"));
        assert!(matches!(parse(r#"{"event":{"channel":"work://message","payload":{"method":"turn/started"}}}"#), Frame::Message(_)));
        assert!(matches!(parse(r#"{"event":{"channel":"work://exit","payload":null}}"#), Frame::Exit));
        assert!(matches!(parse(r#"{"event":{"channel":"work://stderr","payload":"waiting"}}"#), Frame::Other));
        assert!(matches!(parse("not json"), Frame::Other));
    }
}
