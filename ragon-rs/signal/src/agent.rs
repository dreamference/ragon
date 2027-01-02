//! The agent side (specs/DREAMFERENCE_RAGON_SIGNAL.md §6, §8): `ragon web`, reached the way a
//! paired phone reaches it, with a device cookie on loopback.
//!
//! - [`Connection`] is one WebSocket on `/ws` with the bridge envelope `ragon web ask` uses
//!   (`{call, message}` out; `{answer, …}` and `{event: {channel, payload}}` in).
//! - [`Translator`] turns the app-server's messages into the conversation's [`AgentEvent`]s; it is
//!   pure, so the protocol mapping is tested without a server.
//! - [`upload`] and [`airgap_level`] are the two plain HTTP calls.

use ragon_log::shown::FileChange;
use std::collections::HashMap;

use futures::SinkExt;
use futures::StreamExt;
use ragon_log::telemetry::TurnTraces;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header;

use crate::bridge::AgentEvent;
use crate::bridge::ApprovalKind;
use crate::bridge::TurnOutcome;

/// How a binding key travels in the credential string the bridge passes around: the whole
/// `Authorization` value. Anything else is the device cookie (`ragon_device=…`).
pub const BEARER: &str = "Bearer ";

/// Why a connection failed when `ragon web` knows the bridge and serves it no more: its account is not
/// the one served, or the computer was signed in to another primary.
pub const NOT_SERVED: &str = "ragon web on this machine does not serve this bridge (403)";

/// The header line that carries the bridge's credential to `ragon web`: the binding key the primary
/// minted for this Signal account (AUTH §14.1) as a Bearer, or the 0.9.8 device cookie.
pub fn credential_line(credential: &str) -> String {
    if credential.starts_with(BEARER) { format!("Authorization: {credential}") } else { format!("Cookie: {credential}") }
}

/// The name the first bridge's device gets in `ragon web devices`.
pub const DEVICE_NAME: &str = "signal-bridge";

/// The device name of the bridge instance `instance` (§18.2): `signal-bridge` for `default`, as it
/// always was, `signal-<name>` for the others. Each must differ, because `ragon web revoke` removes
/// every device whose id or name matches.
pub fn device_name(instance: &str) -> String {
    if instance == crate::unit::DEFAULT_INSTANCE { DEVICE_NAME.to_string() } else { format!("signal-{instance}") }
}

/// What a request the bridge sent was for, so its response can be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pending {
    OpenThread,
    /// A thread opened for a Signal group (`group_turns`), never the owner's conversation.
    OpenGroupThread { group: String },
    StartTurn { thread: String },
    /// The owner's follow-up steered into a turn: refused, it is asked next (§19.4).
    Steer { thread: String, text: String },
    /// A page of the thread's background terminals, asked for to end those `items` started.
    Terminals { thread: String, items: Vec<String> },
    /// The owner's or the bounds' `turn/interrupt`: whether it was taken.
    Interrupt { thread: String, turn: String, owner_stop: Option<u64> },
    Other,
}

/// Something to do after reading one message.
#[derive(Clone, Debug, PartialEq)]
pub enum Translated {
    Event(AgentEvent),
    /// Terminals of a stopped turn to end, and the page to ask for next.
    EndTerminals { thread: String, items: Vec<String>, processes: Vec<String>, cursor: Option<String> },
    /// The answer to a group's `thread/start`: the thread, or why there is none.
    GroupThread { group: String, result: Result<String, String> },
    /// A response to send at once: a server request the bridge never serves.
    Respond(Value),
}

/// Reads the app-server's messages for the conversation.
#[derive(Default)]
pub struct Translator {
    pending: HashMap<String, Pending>,
    /// The last error notification per thread, used if its turn ends failed without one.
    errors: HashMap<String, String>,
    /// The files each running change of a thread is about, by item: its approval names only the item.
    files: HashMap<String, HashMap<String, Vec<FileChange>>>,
}

fn thread_of(params: &Value) -> Option<String> {
    params.get("threadId").and_then(Value::as_str).map(str::to_string)
}

impl Translator {
    /// Remembers the files `item` is about to change, in place of what it said before: the event for
    /// the conversation when they are others now. A list that can not be read whole leaves none.
    fn files_proposed(&mut self, thread: &str, item: &str, changes: &Value) -> Option<Translated> {
        let known = self.files.entry(thread.to_string()).or_default();
        let files = FileChange::list(changes);
        if known.get(item) == files.as_ref() {
            return None;
        }
        match files {
            Some(files) => known.insert(item.to_string(), files),
            None => known.remove(item),
        };
        Some(Translated::Event(AgentEvent::FilesProposed { thread: thread.to_string(), item: item.to_string() }))
    }

    pub fn expect(&mut self, id: &Value, what: Pending) {
        self.pending.insert(id.to_string(), what);
    }

    pub fn read(&mut self, message: &Value) -> Vec<Translated> {
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id");
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match (method, id) {
            // A response to one of the bridge's requests.
            (None, Some(id)) => {
                let Some(what) = self.pending.remove(&id.to_string()) else { return Vec::new() };
                let error = message.get("error").filter(|e| !e.is_null()).map(|e| e.get("message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| e.to_string()));
                match (what, error) {
                    (Pending::OpenThread, None) => match message.pointer("/result/thread/id").and_then(Value::as_str) {
                        Some(thread) => vec![Translated::Event(AgentEvent::ThreadReady { thread: thread.to_string() })],
                        None => vec![Translated::Event(AgentEvent::ThreadFailed { error: "the server named no thread".to_string() })],
                    },
                    (Pending::OpenThread, Some(error)) => vec![Translated::Event(AgentEvent::ThreadFailed { error })],
                    (Pending::OpenGroupThread { group }, error) => {
                        let thread = message.pointer("/result/thread/id").and_then(Value::as_str).map(str::to_string);
                        let result = match (error, thread) {
                            (None, Some(thread)) => Ok(thread),
                            (Some(error), _) => Err(error),
                            (None, None) => Err("the server named no thread".to_string()),
                        };
                        vec![Translated::GroupThread { group, result }]
                    }
                    (Pending::StartTurn { thread }, Some(error)) => vec![Translated::Event(AgentEvent::TurnCompleted { thread, outcome: TurnOutcome::Failed(error) })],
                    (Pending::Steer { thread, text }, Some(_)) => vec![Translated::Event(AgentEvent::SteerFailed { thread, text })],
                    (Pending::Terminals { thread, items }, None) => {
                        let processes = message
                            .pointer("/result/data")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter(|terminal| terminal["itemId"].as_str().is_some_and(|item| items.iter().any(|ours| ours == item)))
                            .filter_map(|terminal| terminal["processId"].as_str().map(str::to_string))
                            .collect();
                        let cursor = message.pointer("/result/nextCursor").and_then(Value::as_str).map(str::to_string);
                        vec![Translated::EndTerminals { thread, items, processes, cursor }]
                    }
                    (Pending::Interrupt { thread, turn, owner_stop }, None) => vec![Translated::Event(AgentEvent::Interrupted { thread, turn, owner_stop })],
                    (Pending::Interrupt { thread, turn, owner_stop }, Some(error)) => vec![Translated::Event(AgentEvent::InterruptFailed { thread, turn, owner_stop, error })],
                    _ => Vec::new(),
                }
            }
            // A server request: approvals and `automation_update` are the owner's to answer; anything else is declined here.
            (Some(method), Some(id)) => {
                if method == "item/tool/call" {
                    let ns = params.get("namespace").and_then(Value::as_str);
                    let tool = params.get("tool").and_then(Value::as_str).unwrap_or_default();
                    if crate::automation_tool::is_automation_tool(ns, tool) {
                        return vec![Translated::Event(AgentEvent::AutomationToolCall {
                            id: id.clone(),
                            thread: thread_of(&params).unwrap_or_default(),
                            arguments: params.get("arguments").cloned().unwrap_or(Value::Null),
                        })];
                    }
                    return vec![Translated::Respond(json!({
                        "id": id,
                        "result": crate::automation_tool::tool_reply(false, format!("Ragon does not offer `{tool}` on Signal."))
                    }))];
                }
                let kind = match method {
                    // A command that brings permissions of its own asks for wider permissions.
                    "item/commandExecution/requestApproval" if params.get("additionalPermissions").is_some_and(|asked| !asked.is_null()) => Some(ApprovalKind::WiderCommand),
                    "item/commandExecution/requestApproval" => Some(ApprovalKind::Command),
                    "item/fileChange/requestApproval" => Some(ApprovalKind::FileChange),
                    "item/permissions/requestApproval" => Some(ApprovalKind::Permissions),
                    _ => None,
                };
                match kind {
                    Some(kind) => vec![Translated::Event(AgentEvent::Approval {
                        id: id.clone(),
                        item: params.get("itemId").and_then(Value::as_str).unwrap_or_default().to_string(),
                        files: thread_of(&params).and_then(|thread| self.files.get(&thread)?.get(params["itemId"].as_str()?).cloned()).unwrap_or_default(),
                        thread: thread_of(&params).unwrap_or_default(),
                        turn: params.get("turnId").and_then(Value::as_str).unwrap_or_default().to_string(),
                        kind,
                        command: params.get("command").and_then(Value::as_str).map(str::to_string),
                        // A change of files names the folder it wants to write under instead.
                        cwd: params.get("cwd").or_else(|| params.get("grantRoot")).and_then(Value::as_str).map(str::to_string),
                        host: params.pointer("/networkApprovalContext/host").and_then(Value::as_str).map(str::to_string),
                        reason: params.get("reason").and_then(Value::as_str).map(str::to_string),
                    })],
                    None => vec![Translated::Respond(json!({
                        "id": id,
                        "error": { "code": -32601, "message": format!("{method} is not answered from Signal") }
                    }))],
                }
            }
            (Some(method), None) => {
                // Someone else answered a request the bridge was asked too (a window on the same
                // thread, say): its question must not stay open for a later YES to apply again.
                if method == "serverRequest/resolved" {
                    return params
                        .get("requestId")
                        .filter(|id| !id.is_null())
                        .map(|id| vec![Translated::Event(AgentEvent::RequestResolved { id: id.clone() })])
                        .unwrap_or_default();
                }
                let Some(thread) = thread_of(&params) else { return Vec::new() };
                match method {
                    "turn/started" => params
                        .pointer("/turn/id")
                        .and_then(Value::as_str)
                        .map(|turn| vec![Translated::Event(AgentEvent::TurnStarted { thread, turn: turn.to_string() })])
                        .unwrap_or_default(),
                    "item/agentMessage/delta" => {
                        let text = params.get("delta").and_then(Value::as_str).unwrap_or_default();
                        if text.is_empty() { Vec::new() } else { vec![Translated::Event(AgentEvent::Delta { thread, text: text.to_string() })] }
                    }
                    "item/started" => {
                        let mut events: Vec<Translated> = activity(&params).map(|text| Translated::Event(AgentEvent::Activity { thread: thread.clone(), text })).into_iter().collect();
                        if let Some(kind) = params.pointer("/item/type").and_then(Value::as_str)
                            && crate::limits::is_tool(kind)
                        {
                            let item = params.pointer("/item/id").and_then(Value::as_str).unwrap_or_default().to_string();
                            let command = (kind == "commandExecution").then(|| params.pointer("/item/command").and_then(Value::as_str).unwrap_or("a command").to_string());
                            if kind == "fileChange" {
                                events.extend(self.files_proposed(&thread, &item, &params["item"]["changes"]));
                            }
                            events.push(Translated::Event(AgentEvent::ToolStarted { thread, item, command }));
                        }
                        events
                    }
                    "item/fileChange/patchUpdated" => {
                        let item = params.get("itemId").and_then(Value::as_str).unwrap_or_default();
                        self.files_proposed(&thread, item, &params["changes"]).into_iter().collect()
                    }
                    "item/completed" => {
                        let item = params.pointer("/item/id").and_then(Value::as_str).unwrap_or_default().to_string();
                        vec![Translated::Event(AgentEvent::ToolCompleted { thread, item })]
                    }
                    "error" => {
                        let message = params.pointer("/error/message").and_then(Value::as_str);
                        if params.get("willRetry") != Some(&Value::Bool(true)) {
                            self.errors.insert(thread, message.map(str::to_string).unwrap_or_else(|| params.to_string()));
                            return Vec::new();
                        }
                        let Some(turn) = params.get("turnId").and_then(Value::as_str) else { return Vec::new() };
                        let position = match (params.pointer("/error/codexErrorInfo").and_then(Value::as_str), message) {
                            (Some("serverOverloaded"), Some(message)) => {
                                let Some(position) = message.strip_prefix("You are number ")
                                    .and_then(|line| line.strip_suffix(" in the queue"))
                                    .and_then(|number| number.parse::<u64>().ok()) else { return Vec::new() };
                                Some(position)
                            }
                            // The FrontDoor watcher emits this when the request gets a seat.
                            (None, Some("Working")) => None,
                            _ => return Vec::new(),
                        };
                        vec![Translated::Event(AgentEvent::QueuePosition { thread, turn: turn.to_string(), position })]
                    }
                    "turn/completed" => {
                        let status = params.pointer("/turn/status").and_then(Value::as_str).unwrap_or("completed");
                        let stashed = self.errors.remove(&thread);
                        self.files.remove(&thread);
                        let outcome = match status {
                            "failed" => TurnOutcome::Failed(params.pointer("/turn/error/message").and_then(Value::as_str).map(str::to_string).or(stashed).unwrap_or_else(|| "the turn failed".to_string())),
                            "interrupted" => TurnOutcome::Interrupted,
                            _ => TurnOutcome::Completed,
                        };
                        vec![Translated::Event(AgentEvent::TurnCompleted { thread, outcome })]
                    }
                    _ => Vec::new(),
                }
            }
            (None, None) => Vec::new(),
        }
    }
}

/// What a started item says the agent is doing, for `/status` and progress notes.
fn activity(params: &Value) -> Option<String> {
    let item = params.get("item")?;
    match item.get("type").and_then(Value::as_str)? {
        "commandExecution" => {
            let command = item.get("command").and_then(Value::as_str).unwrap_or("a command");
            // The phone prompt's two web commands say what they do; anything else is shown.
            let words: Vec<&str> = command.split(|c: char| c.is_whitespace() || c == '\'' || c == '"').collect();
            if words.iter().any(|word| word.ends_with("ragon-search")) {
                return Some("searching the web".to_string());
            }
            if words.iter().any(|word| word.ends_with("ragon-fetch")) {
                return Some("reading a page".to_string());
            }
            let short: String = command.chars().take(80).collect();
            Some(format!("running `{short}`"))
        }
        "fileChange" => Some("editing files".to_string()),
        "webSearch" => Some("searching the web".to_string()),
        "mcpToolCall" => {
            let tool = item.get("tool").and_then(Value::as_str).unwrap_or("a tool");
            Some(format!("using {tool}"))
        }
        "reasoning" => Some("thinking".to_string()),
        _ => None,
    }
}

/// How long the daemon's loop waits for one short read. Below the air-gap poll's 5 s, so that the loop has
/// time for its other work while every poll is held.
const SHORT_READ: std::time::Duration = std::time::Duration::from_secs(3);

/// `read`, given up as an error when `ragon web` took the connection and does not answer. Not for an
/// upload or a transcription: those may take long.
pub(crate) async fn short<T>(read: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::time::timeout(SHORT_READ, read).await.unwrap_or_else(|_| Err(format!("ragon web did not answer within {} s", SHORT_READ.as_secs())))
}

/// A raw HTTP/1.1 exchange on loopback; returns (status, headers, body).
async fn http(port: u16, request: &[u8]) -> Result<(u16, String, Vec<u8>), String> {
    http_limited(port, request, 32 * 1024 * 1024).await
}

async fn http_limited(port: u16, request: &[u8], limit: usize) -> Result<(u16, String, Vec<u8>), String> {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.map_err(|err| format!("ragon web is not answering on port {port}: {err}"))?;
    stream.write_all(request).await.map_err(|err| err.to_string())?;
    let mut response = Vec::new();
    stream.take(limit as u64 + 1).read_to_end(&mut response).await.map_err(|err| err.to_string())?;
    if response.len() > limit { return Err("bridge HTTP response too large".into()); }
    let split = response.windows(4).position(|w| w == b"\r\n\r\n").ok_or("ragon web sent no HTTP response")?;
    let head = String::from_utf8_lossy(&response[..split]).into_owned();
    let status = head.split_whitespace().nth(1).and_then(|code| code.parse().ok()).ok_or("ragon web sent no status")?;
    Ok((status, head, response[split + 4..].to_vec()))
}

fn form_escape(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// What `ragon web` answered for one upload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    /// Where it was written in the thread's folder.
    pub path: String,
    /// An image's text, read by `ragon web`'s offline reader.
    pub text: Option<String>,
    /// Whether the served model takes images.
    pub vision: bool,
}

/// Reads `/api/upload`'s answer. A `ragon web` from before `read=1` answers the path alone: then no
/// text was read, and the model is not taken to take images.
pub fn saved_from(body: &str) -> Saved {
    let value: Value = serde_json::from_str(body).unwrap_or(Value::String(body.to_string()));
    Saved {
        path: value.get("path").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| body.to_string()),
        text: value.get("text").and_then(Value::as_str).map(str::to_string),
        vision: value.get("vision").and_then(Value::as_bool).unwrap_or(false),
    }
}

/// Puts one attachment into an Ask thread's folder (`/api/upload`, with `read=1` so an image's text
/// is read and the model's image support reported; specs/DREAMFERENCE_RAGON_SIGNAL.md §19.1).
pub async fn upload(port: u16, cookie: &str, thread: &str, name: &str, image: bool, bytes: &[u8]) -> Result<Saved, String> {
    let auth = credential_line(cookie);
    let kind = if image { "image" } else { "file" };
    let mut request = format!(
        "POST /api/upload?thread={}&kind={kind}&name={}&read=1 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n{auth}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        form_escape(thread),
        form_escape(name),
        bytes.len()
    )
    .into_bytes();
    request.extend_from_slice(bytes);
    let (status, _, body) = http(port, &request).await?;
    let body = String::from_utf8_lossy(&body).trim().to_string();
    if status != 200 {
        return Err(format!("the upload was refused (HTTP {status}): {body}"));
    }
    Ok(saved_from(&body))
}

/// A voice note as text, through `ragon web`'s `/api/transcribe` (the speech-to-text service on
/// the node): the text, or what went wrong (specs/DREAMFERENCE_RAGON_SIGNAL.md §19.5).
pub async fn transcribe(port: u16, cookie: &str, media: &str, bytes: &[u8]) -> Result<String, String> {
    let auth = credential_line(cookie);
    let media: String = media.split(';').next().unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric() || "/-.+".contains(*c)).collect();
    let mut request = format!(
        "POST /api/transcribe HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n{auth}\r\nContent-Type: {media}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    )
    .into_bytes();
    request.extend_from_slice(bytes);
    let (_, _, body) = http(port, &request).await?;
    heard_from(&body)
}

/// Reads `/api/transcribe`'s answer: `{text}` or `{error}`.
pub fn heard_from(body: &[u8]) -> Result<String, String> {
    let value: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    match value.get("text").and_then(Value::as_str) {
        Some(text) if !text.trim().is_empty() => Ok(text.trim().to_string()),
        Some(_) => Err("nothing was heard in it".to_string()),
        None => Err(value.get("error").and_then(Value::as_str).unwrap_or("ragon web did not transcribe it").to_string()),
    }
}

/// The files `thread`'s agent changed since `since_ms` (`/api/ask/files`): (name, bytes).
pub async fn made_files(port: u16, cookie: &str, thread: &str, since_ms: u64) -> Result<Vec<(String, u64)>, String> {
    let auth = credential_line(cookie);
    let request = format!("GET /api/ask/files?thread={}&since={since_ms} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{auth}\r\nConnection: close\r\n\r\n", form_escape(thread));
    let (status, _, body) = http(port, request.as_bytes()).await?;
    if status != 200 {
        return Err(format!("ragon web did not list the thread's files (HTTP {status})"));
    }
    let value: Value = serde_json::from_slice(&body).map_err(|err| err.to_string())?;
    Ok(made_from(&value))
}

/// Reads `/api/ask/files`' answer.
pub fn made_from(value: &Value) -> Vec<(String, u64)> {
    value
        .get("files")
        .and_then(Value::as_array)
        .map(|files| files.iter().filter_map(|f| Some((f.get("name")?.as_str()?.to_string(), f.get("bytes")?.as_u64()?))).collect())
        .unwrap_or_default()
}

/// One file of `thread`'s folder (`/api/ask/file`), which `ragon web` refuses at `/airgapped on`.
pub async fn made_file(port: u16, cookie: &str, thread: &str, name: &str) -> Result<Vec<u8>, String> {
    let auth = credential_line(cookie);
    let request = format!(
        "GET /api/ask/file?thread={}&name={} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{auth}\r\nConnection: close\r\n\r\n",
        form_escape(thread),
        form_escape(name)
    );
    let (status, _, body) = http(port, request.as_bytes()).await?;
    if status == 200 {
        return Ok(body);
    }
    let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    Err(value.get("error").and_then(Value::as_str).unwrap_or("ragon web refused it").to_string())
}

/// A JSON request to one of `ragon web`'s routes (Night Shift's, §19.7): GET, or POST with a body.
pub async fn web_json(port: u16, cookie: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
    web_request(port, cookie, if body.is_some() { "POST" } else { "GET" }, path, body).await
}

/// An HTTP JSON request (`GET`, `POST`, `PATCH`, `DELETE`) to `ragon web`, returning the JSON on 2xx.
pub async fn web_request(port: u16, cookie: &str, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
    let auth = credential_line(cookie);
    let request = if method == "GET" && body.is_none() {
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{auth}\r\nConnection: close\r\n\r\n")
    } else {
        let serialized = body.map(Value::to_string).unwrap_or_default();
        let content_type = if body.is_some() { "Content-Type: application/json\r\n" } else { "" };
        format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n{auth}\r\n{content_type}Content-Length: {}\r\nConnection: close\r\n\r\n{serialized}",
            serialized.len()
        )
    };
    let (status, _, raw) = http(port, request.as_bytes()).await?;
    let value: Value = serde_json::from_slice(&raw).map_err(|_| format!("ragon web answered HTTP {status} without JSON"))?;
    if (200..300).contains(&status) {
        Ok(value)
    } else {
        Err(value.get("error").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("ragon web refused (HTTP {status})")))
    }
}

/// Where a bound bridge's conversation lives: the account's own home, through `ragon web`
/// (`chat/bridges/<key>.json` there), never this bridge's folder.
pub const CONVERSATION_PATH: &str = "/api/bridge/conversation";

/// What `ragon web` holds of this bridge's conversation: `Ok(None)` when it holds nothing yet,
/// `Err((status, why))` when it did not answer (status 0) or refused.
pub async fn stored_conversation(port: u16, credential: &str) -> Result<Option<Value>, (u16, String)> {
    let auth = credential_line(credential);
    let request = format!("GET {CONVERSATION_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{auth}\r\nConnection: close\r\n\r\n");
    let (status, _, raw) = http(port, request.as_bytes()).await.map_err(|err| (0, err))?;
    if status != 200 {
        return Err((status, format!("ragon web refused the conversation (HTTP {status})")));
    }
    let value: Value = serde_json::from_slice(&raw).map_err(|_| (status, "ragon web answered without JSON".to_string()))?;
    Ok(value.get("conversation").filter(|stored| stored.is_object()).cloned())
}

/// Stores this bridge's conversation in the account's home, replacing it whole.
pub async fn store_conversation(port: u16, credential: &str, conversation: &Value) -> Result<(), String> {
    let auth = credential_line(credential);
    let body = conversation.to_string();
    let request = format!(
        "POST {CONVERSATION_PATH} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n{auth}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    match http(port, request.as_bytes()).await? {
        (200, _, _) => Ok(()),
        (status, _, _) => Err(format!("ragon web did not store the conversation (HTTP {status})")),
    }
}

/// The chat settings of the user's configuration (`[chat]`), as `ragon web` reads them for the
/// bridge, which cannot (`/api/chat/settings`; specs/DREAMFERENCE_RAGON_SIGNAL.md §19).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatSettings {
    /// A question after this long a silence starts a new thread; None: never.
    pub new_thread_after_ms: Option<u64>,
    /// An answer's time, tool calls and one command's time (limits.rs); None: no limit.
    pub answer_ms: Option<u64>,
    pub tool_calls: Option<u32>,
    pub command_ms: Option<u64>,
    /// Whether the primary opts into the desk features.
    pub desk_work: bool,
    /// Whether Night Shift's morning report comes here (`[chat] night_report_to`; §19.7).
    pub night_reports: bool,
    /// Whether scheduled automation reports come here (`[chat] automation_report_to`; AUTOMATIONS §4.7).
    pub automation_reports: bool,
    /// Whether sync's notices come here (`[chat] sync_notices_to`; RAGON_SYNC §18.3).
    pub sync_notices: bool,
    /// Whether a tag of someone who is not a named member gets an answer in an allowed group
    /// (`[features] messenger_groups`; MESSENGER_GROUPS GR-9). Off when `ragon web` does not say.
    pub strangers: bool,
}

impl Default for ChatSettings {
    fn default() -> ChatSettings {
        ChatSettings::from_json(&Value::Null)
    }
}

impl ChatSettings {
    /// `/api/chat/settings`' answer; a missing field keeps the bridge's default (`ragon web`'s
    /// `chat_settings.rs` has the same defaults).
    pub fn from_json(value: &Value) -> ChatSettings {
        let millis = |key: &str, default_s: u64| match value.get(key).and_then(Value::as_u64).unwrap_or(default_s) {
            0 => None,
            seconds => Some(seconds * 1000),
        };
        let night_reports = value.get("nightReportTo").and_then(Value::as_array).map_or(true, |to| to.iter().any(|m| m.as_str() == Some("signal")));
        let automation_reports = value
            .get("automationReportTo")
            .and_then(Value::as_array)
            .map_or(night_reports, |to| to.iter().any(|m| m.as_str() == Some("signal")));
        ChatSettings {
            desk_work: value["deskWork"].as_bool().unwrap_or(false),
            new_thread_after_ms: millis("newThreadAfterSeconds", 0),
            answer_ms: millis("answerSeconds", 180),
            command_ms: millis("commandSeconds", 60),
            tool_calls: match value.get("toolCalls").and_then(Value::as_u64) {
                Some(0) => None,
                Some(n) => Some(n.min(10_000) as u32),
                None => Some(25),
            },
            night_reports,
            automation_reports,
            sync_notices: value.get("syncNoticesTo").and_then(Value::as_array).map_or(true, |to| to.iter().any(|m| m.as_str() == Some("signal"))),
            strangers: value["messengerGroups"].as_bool().unwrap_or(false),
        }
    }
}

pub async fn chat_settings(port: u16, cookie: &str) -> Result<ChatSettings, String> {
    let auth = credential_line(cookie);
    let request = format!("GET /api/chat/settings HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{auth}\r\nConnection: close\r\n\r\n");
    let (status, _, body) = short(http(port, request.as_bytes())).await?;
    if status != 200 {
        return Err(format!("ragon web did not report the chat settings (HTTP {status})"));
    }
    let value: Value = serde_json::from_slice(&body).map_err(|err| err.to_string())?;
    Ok(ChatSettings::from_json(&value))
}

/// This node's place in the installation, as `ragon web` reads it (`/api/node/role`).
#[derive(Debug, PartialEq, Eq)]
pub enum NodeRole {
    /// A single node or the primary: phone bridges run here.
    Here,
    /// Paired with this primary: its short id, and its advertised name when it was found.
    Secondary { id: String, name: Option<String> },
}

/// How long `ragon web` may take to tell the role; it looks up to 3 s for the primary's name.
const ROLE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);

/// Asks for [`NodeRole`]. A 404 is the answer of a single node or a primary whose `ragon web` is from
/// before this route: a paired node's sends its bridge to the primary (307) or refuses it (403, 503)
/// before it looks for a route. Every other answer without a role is an error; what a 401 to every
/// credential says is for the caller, who knows them all.
pub async fn node_role(port: u16, cookie: &str) -> Result<NodeRole, String> {
    let auth = credential_line(cookie);
    let request = format!("GET /api/node/role HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{auth}\r\nConnection: close\r\n\r\n");
    let (status, _, body) = tokio::time::timeout(ROLE_DEADLINE, http_limited(port, request.as_bytes(), 64 * 1024))
        .await
        .map_err(|_| format!("ragon web did not report the node's role within {} s", ROLE_DEADLINE.as_secs()))??;
    if status == 404 {
        return Ok(NodeRole::Here);
    }
    let value: Value = if status == 200 { serde_json::from_slice(&body).unwrap_or_default() } else { Value::Null };
    match value["role"].as_str() {
        Some("single" | "primary") => Ok(NodeRole::Here),
        Some("secondary") => Ok(NodeRole::Secondary {
            id: value["primary_id"].as_str().unwrap_or_default().to_string(),
            name: value["primary_name"].as_str().map(str::to_string),
        }),
        _ => Err(format!("ragon web did not report the node's role (HTTP {status})")),
    }
}

/// The user-level air-gap level, as `ragon web` resolves it (`/api/airgapped`): true for `on`.
pub async fn airgap_level(port: u16, cookie: &str) -> Result<bool, String> {
    level_of(&airgapped(port, cookie, "/api/airgapped").await?)
}

/// One thread's air-gap level (`/api/airgapped?thread=<id>`), the strictest of its own, its
/// folder's and the user's: Ok(true) at `on` (§11). An answer that does not name the thread, as the
/// user-level one an older `ragon web` gives, is an error, so the caller refuses.
pub async fn thread_airgap(port: u16, cookie: &str, thread: &str) -> Result<bool, String> {
    if thread.is_empty() || !thread.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(format!("not a thread id: {thread:?}"));
    }
    let value = airgapped(port, cookie, &format!("/api/airgapped?thread={thread}")).await?;
    if value.get("thread").and_then(Value::as_str) != Some(thread) {
        return Err("ragon web did not report this thread's air-gap level".to_string());
    }
    level_of(&value)
}

async fn airgapped(port: u16, cookie: &str, path: &str) -> Result<Value, String> {
    let auth = credential_line(cookie);
    let request = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{auth}\r\nConnection: close\r\n\r\n");
    let (status, _, body) = short(http_limited(port, request.as_bytes(), 64 * 1024)).await?;
    if status != 200 {
        return Err(format!("ragon web did not report the air-gap level (HTTP {status})"));
    }
    serde_json::from_slice(&body).map_err(|err| err.to_string())
}

fn level_of(value: &Value) -> Result<bool, String> {
    match value.get("level").and_then(Value::as_str) {
        Some("on") => Ok(true),
        Some("off") => Ok(false),
        other => Err(format!("unknown air-gap level {other:?}")),
    }
}

// Leave room for the web server's 30-second app-server sign-in renewal.
const OPEN_DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);

type Socket = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;
type Sink = futures::stream::SplitSink<Socket, Message>;

/// One bridge connection to `ragon web`.
pub struct Connection {
    sink: Sink,
    next_call: u64,
    next_request: u64,
    /// The traces of the turns sent here (specs/DREAMFERENCE_OBSERVABILITY.md §2.1); `None` while
    /// telemetry is off.
    pub traces: Option<TurnTraces>,
    /// The turns' requests by the call that carried each, until `ragon web` answered the call.
    turn_calls: HashMap<u64, Value>,
}

/// What the reader task delivers.
#[derive(Debug)]
pub enum Incoming {
    /// A protocol message from the app-server.
    Message(Value),
    /// The answer to one of the envelope's calls.
    Answer { call: u64, error: Option<String> },
    Closed,
}

impl Connection {
    /// Opens `/ws` with the device cookie; the reader's frames arrive on the returned channel.
    pub async fn open(port: u16, cookie: &str) -> Result<(Connection, tokio::sync::mpsc::UnboundedReceiver<Incoming>), String> {
        Connection::open_at(port, cookie, "/ws").await
    }

    async fn open_at(port: u16, cookie: &str, path: &str) -> Result<(Connection, tokio::sync::mpsc::UnboundedReceiver<Incoming>), String> {
        let (socket, _) = tokio::time::timeout(OPEN_DEADLINE, async {
            let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.map_err(|err| format!("ragon web is not answering on port {port}: {err}"))?;
            let mut request = format!("ws://127.0.0.1:{port}{path}").into_client_request().map_err(|err| err.to_string())?;
            let headers = request.headers_mut();
            headers.insert(header::ORIGIN, HeaderValue::from_str(&format!("http://127.0.0.1:{port}")).map_err(|err| err.to_string())?);
            match cookie.strip_prefix(BEARER) {
                Some(_) => headers.insert(header::AUTHORIZATION, HeaderValue::from_str(cookie).map_err(|err| err.to_string())?),
                None => headers.insert(header::COOKIE, HeaderValue::from_str(cookie).map_err(|err| err.to_string())?),
            };
            tokio_tungstenite::client_async(request, stream).await.map_err(|err| match err {
                tokio_tungstenite::tungstenite::Error::Http(response) if response.status().as_u16() == 403 => NOT_SERVED.to_string(),
                err => format!("ragon web refused the bridge: {err}"),
            })
        }).await.map_err(|_| format!("opening the Signal bridge WebSocket on port {port} timed out"))??;
        let (sink, mut stream) = socket.split();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(frame)) = stream.next().await {
                let Message::Text(text) = frame else {
                    if matches!(frame, Message::Close(_)) {
                        break;
                    }
                    continue;
                };
                let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else { continue };
                if let Some(call) = value.get("answer").and_then(Value::as_u64) {
                    let error = value.get("error").map(|e| e.as_str().map(str::to_string).unwrap_or_else(|| e.to_string()));
                    let _ = tx.send(Incoming::Answer { call, error });
                    continue;
                }
                match value.pointer("/event/channel").and_then(Value::as_str) {
                    Some("work://message") => {
                        let _ = tx.send(Incoming::Message(value["event"]["payload"].clone()));
                    }
                    Some("work://exit") => break,
                    _ => {}
                }
            }
            let _ = tx.send(Incoming::Closed);
        });
        Ok((Connection { sink, next_call: 0, next_request: 100, traces: None, turn_calls: HashMap::new() }, rx))
    }

    /// Sends one envelope call; returns its number (the answer arrives as [`Incoming::Answer`]).
    pub async fn call(&mut self, message: Value) -> Result<u64, String> {
        self.next_call += 1;
        let call = self.next_call;
        self.sink.send(Message::Text(json!({ "call": call, "message": message }).to_string().into())).await.map_err(|err| err.to_string())?;
        Ok(call)
    }

    /// Sends one protocol message through `work/send`.
    pub async fn send(&mut self, message: Value) -> Result<u64, String> {
        self.call(json!({ "type": "work/send", "message": message })).await
    }

    /// Sends a request; returns its id, for the translator.
    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_request += 1;
        let id = json!(self.next_request);
        self.send(json!({ "id": id, "method": method, "params": params })).await?;
        Ok(id)
    }

    /// [`Self::request`] for `turn/start`: `waited` ago the bridge accepted the message it answers. With
    /// telemetry on, the envelope names the turn's trace beside the message, which stays as it is.
    pub async fn start_turn(&mut self, params: Value, waited: std::time::Duration) -> Result<Value, String> {
        self.next_request += 1;
        let id = json!(self.next_request);
        let mut envelope = json!({ "type": "work/send", "message": { "id": id, "method": "turn/start", "params": params } });
        let forward = self.traces.as_mut().and_then(|traces| traces.begin(&envelope["message"], waited, None));
        if let Some(forward) = forward {
            envelope["traceparent"] = json!(forward.header());
        }
        let call = self.call(envelope).await?;
        if forward.is_some() {
            self.turn_calls.insert(call, id.clone());
        }
        Ok(id)
    }

    /// `ragon web` answered a call: a turn it refused gets no other answer.
    pub fn answered(&mut self, call: u64, refused: bool) {
        if let (Some(id), true, Some(traces)) = (self.turn_calls.remove(&call), refused, &mut self.traces) {
            traces.refused(&id);
        }
    }
}

/// What `ragon signal migrate` checks before it switches a bridge (`ragon-signal probe`): `ragon web`
/// takes `credential` on `/ws` as a phone bridge, the tab connects and initializes, and, when the
/// conversation has a thread, that thread's latest turn is listed (`thread/turns/list`, read only:
/// nothing is written to the thread). Answers `{"thread", "turns"}` or why it failed.
///
/// # Errors
/// `ragon web` refused the credential, the app-server failed, or nothing answered within `wait`.
pub async fn probe(port: u16, credential: &str, thread: Option<&str>, wait: std::time::Duration) -> Result<Value, String> {
    let (mut connection, mut incoming) = Connection::open(port, credential).await?;
    let mut calls = Vec::new();
    for message in handshake() {
        calls.push(connection.call(message).await?);
    }
    let asked = match thread {
        Some(thread) => Some(connection.request("thread/turns/list", json!({ "threadId": thread, "limit": 1 })).await?),
        None => None,
    };
    let reading = async {
        loop {
            match incoming.recv().await {
                Some(Incoming::Answer { error: Some(error), .. }) => return Err(format!("ragon web refused a call: {error}")),
                Some(Incoming::Answer { call, error: None }) => {
                    calls.retain(|c| *c != call);
                    if asked.is_none() && calls.is_empty() {
                        return Ok(json!({ "thread": Value::Null, "turns": 0 }));
                    }
                }
                Some(Incoming::Message(message)) if asked.as_ref().is_some_and(|id| message.get("id") == Some(id)) => {
                    if let Some(error) = message.get("error") {
                        return Err(format!("the thread could not be read: {error}"));
                    }
                    let turns = message.pointer("/result/data").and_then(Value::as_array).map_or(0, Vec::len);
                    return Ok(json!({ "thread": thread, "turns": turns }));
                }
                Some(Incoming::Message(_)) => {}
                Some(Incoming::Closed) | None => return Err("ragon web closed the connection".to_string()),
            }
        }
    };
    tokio::time::timeout(wait, reading).await.map_err(|_| "ragon web did not answer in time".to_string())?
}

/// Where `ragon web` holds a bridge's socket to the answers-only profile (GR-9). An older `ragon web`
/// has no such route, so a stranger's question never reaches a link with the owner's tools.
pub const ANSWERS_PATH: &str = "/ws/answers";
/// The most characters of one answer that are kept.
const ANSWER_KEEP: usize = 16_000;
/// How long a turn that ran out of time has to be stopped.
const INTERRUPT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Why a question got no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoAnswer {
    /// The thread is at `/airgapped on`, or its level cannot be read: nothing at all is sent (§11).
    Sealed,
    Failed(String),
}

impl From<String> for NoAnswer {
    fn from(error: String) -> NoAnswer {
        NoAnswer::Failed(error)
    }
}

/// Answers one question of someone who may only get answers (GR-9): a link, a thread and a turn of
/// its own, on [`ANSWERS_PATH`]. Returns the thread and the answer's text.
///
/// # Errors
/// `ragon web` refused the link or a message, the thread may send nothing, the turn failed, or it
/// did not end within `wait` (it is then interrupted).
pub async fn answer(port: u16, credential: &str, text: &str, wait: std::time::Duration) -> Result<(String, String), NoAnswer> {
    let (mut connection, mut incoming) = Connection::open_at(port, credential, ANSWERS_PATH).await?;
    let mut running = None;
    let asked = tokio::time::timeout(wait, answer_on(&mut connection, &mut incoming, port, credential, text, &mut running)).await;
    let answered = asked.unwrap_or_else(|_| Err(NoAnswer::Failed("the answer took too long".to_string())));
    if let Some((thread, turn)) = running {
        // The turn still runs: stop it before the link closes.
        let stop = async {
            let Ok(id) = connection.request("turn/interrupt", json!({ "threadId": thread, "turnId": turn })).await else { return };
            while let Some(message) = incoming.recv().await {
                if matches!(&message, Incoming::Closed) || matches!(&message, Incoming::Message(message) if message.get("id") == Some(&id)) {
                    return;
                }
            }
        };
        let _ = tokio::time::timeout(INTERRUPT_WAIT, stop).await;
    }
    answered
}

/// [`answer`] on its open link; `running` is the turn while it runs.
async fn answer_on(
    connection: &mut Connection,
    incoming: &mut tokio::sync::mpsc::UnboundedReceiver<Incoming>,
    port: u16,
    credential: &str,
    text: &str,
    running: &mut Option<(String, String)>,
) -> Result<(String, String), NoAnswer> {
    for message in handshake() {
        connection.call(message).await?;
    }
    let mut translator = Translator::default();
    let id = connection.request("thread/start", json!({ "prompt": "ask" })).await?;
    translator.expect(&id, Pending::OpenGroupThread { group: String::new() });
    let mut thread = String::new();
    let mut answer = String::new();
    while let Some(message) = incoming.recv().await {
        let message = match message {
            Incoming::Message(message) => message,
            Incoming::Answer { error: Some(error), .. } => return Err(NoAnswer::Failed(format!("ragon web refused a call: {error}"))),
            Incoming::Answer { .. } => continue,
            Incoming::Closed => break,
        };
        for translated in translator.read(&message) {
            match translated {
                Translated::GroupThread { result, .. } => {
                    thread = result?;
                    if thread_airgap(port, credential, &thread).await != Ok(false) {
                        return Err(NoAnswer::Sealed);
                    }
                    let id = connection.request("turn/start", json!({ "threadId": thread, "input": turn_input(text, &[]) })).await?;
                    translator.expect(&id, Pending::StartTurn { thread: thread.clone() });
                }
                Translated::Event(AgentEvent::TurnStarted { thread: of, turn }) if of == thread => *running = Some((of, turn)),
                Translated::Event(AgentEvent::Delta { thread: of, text }) if of == thread => {
                    let room = ANSWER_KEEP.saturating_sub(answer.chars().count());
                    answer.extend(text.chars().take(room));
                }
                Translated::Event(AgentEvent::TurnCompleted { thread: of, outcome }) if of == thread => {
                    *running = None;
                    return match outcome {
                        TurnOutcome::Completed => Ok((thread, answer)),
                        TurnOutcome::Interrupted => Err(NoAnswer::Failed("interrupted".to_string())),
                        TurnOutcome::Failed(error) => Err(NoAnswer::Failed(error)),
                    };
                }
                // The link approves nothing and answers no request: `ragon web` would refuse it.
                _ => {}
            }
        }
    }
    Err(NoAnswer::Failed("ragon web closed the link".to_string()))
}

/// The opening of every connection: connect the tab to the app-server, `initialize`, `initialized`.
/// The capability is what lets `thread/start` offer a window tool (`dynamicTools`).
pub fn handshake() -> Vec<Value> {
    vec![
        json!({ "type": "work/start" }),
        json!({ "type": "work/send", "message": { "id": 1, "method": "initialize", "params": { "clientInfo": { "name": "ragon-signal", "title": "Ragon over Signal", "version": env!("CARGO_PKG_VERSION") },
            "capabilities": { "experimentalApi": true } } } }),
        json!({ "type": "work/send", "message": { "method": "initialized" } }),
    ]
}

/// A turn's input: the text, and each image uploaded into the thread's folder.
pub fn turn_input(text: &str, images: &[String]) -> Value {
    let mut input = Vec::new();
    if !text.trim().is_empty() {
        input.push(json!({ "type": "text", "text": text.trim(), "text_elements": [] }));
    }
    for image in images {
        input.push(json!({ "type": "localImage", "path": image }));
    }
    Value::Array(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(t: &mut Translator, message: Value) -> Vec<AgentEvent> {
        t.read(&message).into_iter().filter_map(|x| if let Translated::Event(e) = x { Some(e) } else { None }).collect()
    }

    #[tokio::test]
    async fn websocket_open_times_out_when_the_upgrade_does_not_answer() {
        use std::time::Duration;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (request_seen, seen) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut client, _) = listener.accept().await.unwrap();
            let mut first_byte = [0];
            client.read_exact(&mut first_byte).await.unwrap();
            assert_eq!(first_byte, [b'G']);
            request_seen.send(()).unwrap();
            std::future::pending::<()>().await;
        });
        let result = tokio::time::timeout(Duration::from_secs(65), Connection::open(port, "test")).await;
        server.abort();
        seen.await.expect("the local fixture received the upgrade request");
        let result = result.expect("opening the WebSocket exceeded its deadline");
        assert!(matches!(result, Err(error) if error.contains("timed out")));
    }

    #[tokio::test]
    async fn oversized_airgap_replies_never_authorize_a_turn() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut client, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            let _ = client.read(&mut request).await;
            let response = format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{}{}", r#"{"thread":"t","level":"off"}"#, " ".repeat(64 * 1024));
            let _ = client.write_all(response.as_bytes()).await;
        });
        assert!(thread_airgap(port, "test", "t").await.is_err());
    }

    #[test]
    fn sync_notices_come_here_unless_the_settings_leave_signal_out() {
        assert!(ChatSettings::default().sync_notices);
        assert!(ChatSettings::default().automation_reports);
        assert!(!ChatSettings::from_json(&json!({ "nightReportTo": ["matrix"] })).automation_reports, "inherits nightReportTo when absent");
        assert!(ChatSettings::from_json(&json!({ "nightReportTo": ["matrix"], "automationReportTo": ["signal"] })).automation_reports);
        assert!(!ChatSettings::from_json(&json!({ "automationReportTo": [] })).automation_reports);
        assert!(ChatSettings::from_json(&json!({ "syncNoticesTo": ["signal", "matrix"] })).sync_notices);
        assert!(!ChatSettings::from_json(&json!({ "syncNoticesTo": ["matrix"] })).sync_notices);
        assert!(!ChatSettings::from_json(&json!({ "syncNoticesTo": [] })).sync_notices);
    }

    #[test]
    fn strangers_get_answers_only_when_ragon_web_says_so() {
        assert!(ChatSettings::from_json(&json!({ "messengerGroups": true })).strangers);
        for value in [json!({}), json!({ "messengerGroups": false }), json!({ "messengerGroups": "true" }), Value::Null] {
            assert!(!ChatSettings::from_json(&value).strangers, "{value}");
        }
    }

    #[test]
    fn thread_responses_name_the_thread_or_the_failure() {
        let mut t = Translator::default();
        t.expect(&json!(101), Pending::OpenThread);
        assert_eq!(events(&mut t, json!({"id": 101, "result": {"thread": {"id": "th-1"}}})), vec![AgentEvent::ThreadReady { thread: "th-1".to_string() }]);
        t.expect(&json!(102), Pending::OpenThread);
        assert_eq!(events(&mut t, json!({"id": 102, "error": {"message": "no rollout"}})), vec![AgentEvent::ThreadFailed { error: "no rollout".to_string() }]);
        // A response nobody waits for is nothing.
        assert!(events(&mut t, json!({"id": 999, "result": {}})).is_empty());
        t.expect(&json!(104), Pending::Steer { thread: "th-1".to_string(), text: "more".to_string() });
        assert_eq!(
            events(&mut t, json!({"id": 104, "error": {"message": "no active turn"}})),
            vec![AgentEvent::SteerFailed { thread: "th-1".to_string(), text: "more".to_string() }]
        );
        t.expect(&json!(105), Pending::Steer { thread: "th-1".to_string(), text: "ok".to_string() });
        assert!(events(&mut t, json!({"id": 105, "result": {}})).is_empty());
        t.expect(&json!(103), Pending::StartTurn { thread: "th-1".to_string() });
        assert_eq!(
            events(&mut t, json!({"id": 103, "error": {"message": "busy"}})),
            vec![AgentEvent::TurnCompleted { thread: "th-1".to_string(), outcome: TurnOutcome::Failed("busy".to_string()) }]
        );
    }

    #[test]
    fn a_turn_streams_and_completes() {
        let mut t = Translator::default();
        assert_eq!(events(&mut t, json!({"method": "turn/started", "params": {"threadId": "a", "turn": {"id": "u"}}})), vec![AgentEvent::TurnStarted { thread: "a".to_string(), turn: "u".to_string() }]);
        assert_eq!(
            events(&mut t, json!({"method": "item/started", "params": {"threadId": "a", "item": {"type": "commandExecution", "id": "c1", "command": "ls -la"}}})),
            vec![
                AgentEvent::Activity { thread: "a".to_string(), text: "running `ls -la`".to_string() },
                AgentEvent::ToolStarted { thread: "a".to_string(), item: "c1".to_string(), command: Some("ls -la".to_string()) },
            ]
        );
        assert_eq!(
            events(&mut t, json!({"method": "item/completed", "params": {"threadId": "a", "item": {"type": "commandExecution", "id": "c1"}}})),
            vec![AgentEvent::ToolCompleted { thread: "a".to_string(), item: "c1".to_string() }]
        );
        assert_eq!(events(&mut t, json!({"method": "item/agentMessage/delta", "params": {"threadId": "a", "delta": "Hi"}})), vec![AgentEvent::Delta { thread: "a".to_string(), text: "Hi".to_string() }]);
        assert_eq!(events(&mut t, json!({"method": "turn/completed", "params": {"threadId": "a", "turn": {"status": "completed"}}})), vec![AgentEvent::TurnCompleted { thread: "a".to_string(), outcome: TurnOutcome::Completed }]);
    }

    #[test]
    fn the_web_commands_say_what_they_do() {
        let started = |command: &str| json!({"threadId": "a", "item": {"type": "commandExecution", "id": "c", "command": command}});
        assert_eq!(activity(&started("ragon-search --read \"birthplace of portugal\" -n 6")).as_deref(), Some("searching the web"));
        assert_eq!(activity(&started("timeout 30 ragon-fetch 'https://example.org'")).as_deref(), Some("reading a page"));
        assert_eq!(activity(&started("/bin/bash -lc \"ragon-search x\"")).as_deref(), Some("searching the web"));
        assert_eq!(activity(&started("python3 calc.py")).as_deref(), Some("running `python3 calc.py`"));
    }

    #[test]
    fn a_resolved_server_request_is_reported_by_its_id() {
        let mut t = Translator::default();
        assert_eq!(
            events(&mut t, json!({"method": "serverRequest/resolved", "params": {"threadId": "a", "requestId": 14}})),
            vec![AgentEvent::RequestResolved { id: json!(14) }]
        );
        assert!(events(&mut t, json!({"method": "serverRequest/resolved", "params": {"threadId": "a"}})).is_empty());
    }

    #[test]
    fn a_failed_turn_carries_its_error() {
        let mut t = Translator::default();
        events(&mut t, json!({"method": "error", "params": {"threadId": "a", "willRetry": true, "error": {"message": "retrying"}}}));
        events(&mut t, json!({"method": "error", "params": {"threadId": "a", "willRetry": false, "error": {"message": "connection refused"}}}));
        assert_eq!(
            events(&mut t, json!({"method": "turn/completed", "params": {"threadId": "a", "turn": {"status": "failed"}}})),
            vec![AgentEvent::TurnCompleted { thread: "a".to_string(), outcome: TurnOutcome::Failed("connection refused".to_string()) }]
        );
        assert_eq!(
            events(&mut t, json!({"method": "turn/completed", "params": {"threadId": "a", "turn": {"status": "interrupted"}}})),
            vec![AgentEvent::TurnCompleted { thread: "a".to_string(), outcome: TurnOutcome::Interrupted }]
        );
    }

    /// Only the status says that a turn was interrupted, not the words of a failure.
    #[test]
    fn a_failure_that_reads_interrupted_is_not_an_interrupted_turn() {
        let mut t = Translator::default();
        let done = events(&mut t, json!({"method": "turn/completed", "params": {"threadId": "a", "turn": {"status": "failed", "error": {"message": "interrupted"}}}}));
        assert_eq!(done, vec![AgentEvent::TurnCompleted { thread: "a".to_string(), outcome: TurnOutcome::Failed("interrupted".to_string()) }]);
    }

    #[test]
    fn approvals_are_the_owners_and_other_requests_are_declined() {
        let mut t = Translator::default();
        let approval = json!({"id": 7, "method": "item/commandExecution/requestApproval", "params": {"threadId": "a", "turnId": "u", "itemId": "i", "command": "rm -rf build", "cwd": "/x", "reason": "cleanup"}});
        assert_eq!(
            events(&mut t, approval),
            vec![AgentEvent::Approval { id: json!(7), thread: "a".to_string(), turn: "u".to_string(), kind: ApprovalKind::Command, command: Some("rm -rf build".to_string()), cwd: Some("/x".to_string()), host: None, item: "i".to_string(), files: Vec::new(), reason: Some("cleanup".to_string()) }]
        );
        let other = t.read(&json!({"id": "e1", "method": "mcpServer/elicitation/request", "params": {"threadId": "a"}}));
        assert!(matches!(&other[0], Translated::Respond(v) if v["id"] == json!("e1") && v["error"]["code"] == json!(-32601)));
    }

    #[test]
    fn turn_input_adds_images_and_never_sends_empty_text() {
        let input = turn_input("look", &["/a/x.jpg".to_string()]);
        assert_eq!(input[0]["text"], json!("look"));
        assert_eq!(input[1], json!({"type": "localImage", "path": "/a/x.jpg"}));
        assert_eq!(turn_input("plain", &[]).as_array().unwrap().len(), 1);
        // An image alone: no empty text item beside it.
        assert_eq!(turn_input("  ", &["/a/x.jpg".to_string()]), json!([{"type": "localImage", "path": "/a/x.jpg"}]));
    }

    #[test]
    fn default_silence_is_disabled_when_signal_settings_omit_it() {
        assert_eq!(ChatSettings::from_json(&json!({})).new_thread_after_ms, None);
    }

    #[test]
    fn chat_settings_come_from_ragon_web_with_the_bridges_defaults() {
        assert_eq!(ChatSettings::from_json(&json!({"newThreadAfterSeconds": 7200})).new_thread_after_ms, Some(7_200_000));
        assert_eq!(ChatSettings::from_json(&json!({"newThreadAfterSeconds": 0})).new_thread_after_ms, None);
        let defaults = ChatSettings::default();
        assert_eq!((defaults.answer_ms, defaults.tool_calls, defaults.command_ms), (Some(180_000), Some(25), Some(60_000)));
        let set = ChatSettings::from_json(&json!({"answerSeconds": 60, "toolCalls": 0, "commandSeconds": 30}));
        assert_eq!((set.answer_ms, set.tool_calls, set.command_ms), (Some(60_000), None, Some(30_000)));
    }

    #[test]
    fn transcriptions_are_read_with_their_failures() {
        assert_eq!(heard_from(br#"{"text":" hello there "}"#), Ok("hello there".to_string()));
        assert_eq!(heard_from(br#"{"text":"  "}"#), Err("nothing was heard in it".to_string()));
        assert_eq!(heard_from(br#"{"error":"Speech-to-text is not running on this machine: start it with `ragon-admin voice start`."}"#).unwrap_err(), "Speech-to-text is not running on this machine: start it with `ragon-admin voice start`.");
        assert!(heard_from(b"<html>").is_err());
    }

    #[test]
    fn upload_answers_are_read_old_and_new() {
        assert_eq!(saved_from(r#"{"path":"/a/x.jpg","bytes":3}"#), Saved { path: "/a/x.jpg".to_string(), text: None, vision: false });
        assert_eq!(
            saved_from(r#"{"path":"/a/x.jpg","bytes":3,"text":"HEPA","vision":true}"#),
            Saved { path: "/a/x.jpg".to_string(), text: Some("HEPA".to_string()), vision: true }
        );
    }

    #[test]
    fn form_values_are_escaped() {
        assert_eq!(form_escape("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
    }

    #[test]
    fn a_group_thread_answer_names_the_group_and_the_thread_or_why_not() {
        let mut t = Translator::default();
        let group = || "g1".to_string();
        t.expect(&json!(1), Pending::OpenGroupThread { group: group() });
        assert_eq!(t.read(&json!({"id": 1, "result": {"thread": {"id": "th-g"}}})), vec![Translated::GroupThread { group: group(), result: Ok("th-g".to_string()) }]);
        t.expect(&json!(2), Pending::OpenGroupThread { group: group() });
        assert_eq!(t.read(&json!({"id": 2, "error": {"message": "no rollout"}})), vec![Translated::GroupThread { group: group(), result: Err("no rollout".to_string()) }]);
        t.expect(&json!(3), Pending::OpenGroupThread { group: group() });
        assert_eq!(t.read(&json!({"id": 3, "result": {}})), vec![Translated::GroupThread { group: group(), result: Err("the server named no thread".to_string()) }]);
    }

    #[test]
    fn tool_calls_reach_the_owner_only_for_automation_update_and_are_declined_otherwise() {
        let mut t = Translator::default();
        let call = |tool: &str, ns: Option<&str>| {
            let mut params = json!({"threadId": "th", "tool": tool, "arguments": {"a": 1}});
            if let Some(ns) = ns { params["namespace"] = json!(ns); }
            json!({"id": 7, "method": "item/tool/call", "params": params})
        };
        for ns in [None, Some("codex_app")] {
            let read = t.read(&call("automation_update", ns));
            assert!(matches!(read.as_slice(), [Translated::Event(_)]), "routed to the owner: {read:?}");
        }
        for (tool, ns) in [("automation_update", Some("other")), ("shell", None)] {
            let read = t.read(&call(tool, ns));
            match read.as_slice() {
                [Translated::Respond(reply)] => {
                    assert_eq!(reply["id"], json!(7));
                    assert_eq!(reply["result"]["success"], json!(false));
                    assert!(reply["result"]["contentItems"][0]["text"].as_str().unwrap().contains(tool));
                }
                other => panic!("expected a decline, got {other:?}"),
            }
        }
    }
}
