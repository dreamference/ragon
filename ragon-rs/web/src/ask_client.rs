//! `ragon web ask "<question>"`: one Ask thread through a running `ragon web`, the way a browser tab
//! goes: it writes a one-time login code, as `ragon web open` does, trades it for a session cookie,
//! and opens the bridge with that. It prints the answer as it streams. It exists
//! for scripts and for `ragon-admin audit egress --web`, which traces the server while this asks it
//! something; it is not a second chat interface.

use std::path::Path;
use std::time::Duration;

use futures::SinkExt;
use futures::StreamExt;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header;

type Socket = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

struct Client {
    socket: Socket,
    next_call: u64,
    thread: Option<String>,
    turn: Option<String>,
    /// Protocol messages that arrived while waiting for something else.
    backlog: Vec<Value>,
}

impl Client {
    async fn frame(&mut self) -> Result<Value, String> {
        loop {
            match self.socket.next().await {
                Some(Ok(Message::Text(text))) => return serde_json::from_str(text.as_str()).map_err(|err| err.to_string()),
                Some(Ok(Message::Close(_))) | None => return Err("ragon web closed the connection".to_string()),
                Some(Ok(_)) => continue,
                Some(Err(err)) => return Err(err.to_string()),
            }
        }
    }

    /// Sends one bridge message and waits for its answer, keeping what the server says meanwhile.
    async fn call(&mut self, message: Value) -> Result<Value, String> {
        self.next_call += 1;
        let call = self.next_call;
        self.socket
            .send(Message::Text(json!({ "call": call, "message": message }).to_string().into()))
            .await
            .map_err(|err| err.to_string())?;
        loop {
            let frame = self.frame().await?;
            if frame.get("answer") == Some(&json!(call)) {
                return match frame.get("error") {
                    Some(error) => Err(error.as_str().unwrap_or("refused").to_string()),
                    None => Ok(frame.get("result").cloned().unwrap_or(Value::Null)),
                };
            }
            self.keep(frame)?;
        }
    }

    fn keep(&mut self, frame: Value) -> Result<(), String> {
        match frame.pointer("/event/channel").and_then(Value::as_str) {
            Some("work://message") => self.backlog.push(frame["event"]["payload"].clone()),
            Some("work://exit") => return Err("the agent's server stopped".to_string()),
            Some("work://stderr") => eprintln!("{}", frame["event"]["payload"].as_str().unwrap_or_default()),
            _ => {}
        }
        Ok(())
    }

    /// The next protocol message from the app-server.
    async fn message(&mut self) -> Result<Value, String> {
        loop {
            if !self.backlog.is_empty() {
                let message = self.backlog.remove(0);
                if let Some(thread) = self.thread.as_deref()
                    && message.get("id").is_some_and(|id| !id.is_null())
                    && message.get("method").and_then(Value::as_str) == Some("item/commandExecution/requestApproval")
                    && message.pointer("/params/threadId").and_then(Value::as_str) == Some(thread)
                {
                    return Err("Ask stopped because a command is waiting for approval.".to_string());
                }
                return Ok(message);
            }
            let frame = self.frame().await?;
            self.keep(frame)?;
        }
    }

    /// Sends a request and waits for its response.
    async fn request(&mut self, id: u64, method: &str, params: Value) -> Result<Value, String> {
        self.call(json!({ "type": "work/send", "message": { "id": id, "method": method, "params": params } })).await?;
        self.response(id, method).await
    }

    async fn response(&mut self, id: u64, method: &str) -> Result<Value, String> {
        loop {
            let message = self.message().await?;
            if message.get("id") == Some(&json!(id)) && message.get("method").is_none() {
                if let Some(error) = message.get("error") {
                    return Err(format!("{method}: {error}"));
                }
                return Ok(message.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }
}

/// Signs in as a phone bridge (`bridge=1`), without a browser: returns the session cookie (`name=value`).
pub async fn sign_in(state: &Path, port: u16) -> Result<String, String> {
    sign_in_with(state, port, true).await
}

/// Signs in with a one-time login code, optionally marking the session as a phone bridge (`bridge=1`).
pub async fn sign_in_with(state: &Path, port: u16, bridge: bool) -> Result<String, String> {
    sign_in_profile(state, port, if bridge { "&bridge=1" } else { "" }).await
}

/// Signs in as a messenger group's answers-only link (`profile=answers`): the websocket, held to
/// the policy's `answersOnly` profile, and no other route.
pub async fn sign_in_answers(state: &Path, port: u16) -> Result<String, String> {
    sign_in_profile(state, port, "&bridge=1&profile=answers").await
}

async fn sign_in_profile(state: &Path, port: u16, suffix: &str) -> Result<String, String> {
    let code = crate::auth::issue_login_code(state).map_err(|err| format!("could not write a sign-in code: {err}"))?;
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|err| format!("ragon web is not answering on port {port}: {err}"))?;
    let request = format!("GET /login?code={code}{suffix} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.map_err(|err| err.to_string())?;
    let mut response = String::new();
    stream.read_to_string(&mut response).await.map_err(|err| err.to_string())?;
    response
        .split("\r\n\r\n")
        .next()
        .unwrap_or_default()
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim().eq_ignore_ascii_case("set-cookie").then(|| value.split(';').next().unwrap_or_default().trim().to_string())
        })
        .ok_or_else(|| "ragon web did not sign this client in".to_string())
}

/// What `/api/upload` answered a phone bridge (`read=1`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    /// Where it was written in the thread's folder.
    pub path: String,
    /// An image's text, read by the offline reader (ocr.rs).
    pub text: Option<String>,
    /// Whether the served model takes images.
    pub vision: bool,
}

/// Reads `/api/upload`'s answer.
pub fn saved_from(body: &str) -> Result<Saved, String> {
    let value: Value = serde_json::from_str(body).map_err(|err| format!("ragon web answered the upload with {body:?}: {err}"))?;
    Ok(Saved {
        path: value.get("path").and_then(Value::as_str).ok_or("ragon web named no path for the upload")?.to_string(),
        text: value.get("text").and_then(Value::as_str).map(str::to_string),
        vision: value.get("vision").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn form_escape(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Puts a phone bridge's attachment into an Ask thread's folder, as a signed-in client
/// (`cookie` from [`sign_in`]): the image's text is read and the model's image support reported.
pub async fn upload(port: u16, cookie: &str, thread: &str, name: &str, image: bool, bytes: &[u8]) -> Result<Saved, String> {
    let kind = if image { "image" } else { "file" };
    let auth = auth_line(cookie);
    let mut request = format!(
        "POST /api/upload?thread={}&kind={kind}&name={}&read=1 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n{auth}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        form_escape(thread),
        form_escape(name),
        bytes.len()
    )
    .into_bytes();
    request.extend_from_slice(bytes);
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|err| format!("ragon web is not answering on port {port}: {err}"))?;
    stream.write_all(&request).await.map_err(|err| err.to_string())?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.map_err(|err| err.to_string())?;
    let split = response.windows(4).position(|w| w == b"\r\n\r\n").ok_or("ragon web sent no HTTP response")?;
    let head = String::from_utf8_lossy(&response[..split]).into_owned();
    let body = String::from_utf8_lossy(&response[split + 4..]).trim().to_string();
    let status = head.split_whitespace().nth(1).unwrap_or_default();
    if status != "200" {
        return Err(format!("the upload was refused (HTTP {status}): {body}"));
    }
    saved_from(&body)
}

/// The request header that carries a client's credential: a `Bearer <key>` credential (a bridge's
/// binding key, AUTH §14.1) goes as `Authorization`, anything else is a session cookie.
pub fn auth_line(credential: &str) -> String {
    if credential.starts_with("Bearer ") {
        format!("Authorization: {credential}")
    } else {
        format!("Cookie: {credential}")
    }
}

/// A GET to `ragon web` as a signed-in client: (status, body).
pub async fn get(port: u16, cookie: &str, path_and_query: &str) -> Result<(u16, Vec<u8>), String> {
    let auth = auth_line(cookie);
    let request = format!("GET {path_and_query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{auth}\r\nConnection: close\r\n\r\n");
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|err| format!("ragon web is not answering on port {port}: {err}"))?;
    stream.write_all(request.as_bytes()).await.map_err(|err| err.to_string())?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.map_err(|err| err.to_string())?;
    let split = response.windows(4).position(|w| w == b"\r\n\r\n").ok_or("ragon web sent no HTTP response")?;
    let head = String::from_utf8_lossy(&response[..split]).into_owned();
    let status = head.split_whitespace().nth(1).and_then(|code| code.parse().ok()).ok_or("ragon web sent no status")?;
    Ok((status, response[split + 4..].to_vec()))
}

/// A JSON request to `ragon web` as a signed-in client (`GET` without a body, `POST` with one):
/// the answer's JSON, or its `error`.
pub async fn web_json(port: u16, cookie: &str, path_and_query: &str, body: Option<&Value>) -> Result<Value, String> {
    web_request(port, cookie, if body.is_some() { "POST" } else { "GET" }, path_and_query, body).await
}

/// An HTTP JSON request (`GET`, `POST`, `PATCH`, `DELETE`) to `ragon web` as a signed-in client:
/// 2xx answers return their JSON, and any other status returns its `error`.
pub async fn web_request(port: u16, cookie: &str, method: &str, path_and_query: &str, body: Option<&Value>) -> Result<Value, String> {
    let (status, raw) = if method == "GET" && body.is_none() {
        get(port, cookie, path_and_query).await?
    } else {
        let serialized = body.map(Value::to_string).unwrap_or_default();
        let auth = auth_line(cookie);
        let content_type = if body.is_some() { "Content-Type: application/json\r\n" } else { "" };
        let request = format!(
            "{method} {path_and_query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n{auth}\r\n{content_type}Content-Length: {}\r\nConnection: close\r\n\r\n{serialized}",
            serialized.len()
        );
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .map_err(|err| format!("ragon web is not answering on port {port}: {err}"))?;
        stream.write_all(request.as_bytes()).await.map_err(|err| err.to_string())?;
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.map_err(|err| err.to_string())?;
        let split = response.windows(4).position(|w| w == b"\r\n\r\n").ok_or("ragon web sent no HTTP response")?;
        let head = String::from_utf8_lossy(&response[..split]).into_owned();
        let status: u16 = head.split_whitespace().nth(1).and_then(|code| code.parse().ok()).ok_or("ragon web sent no status")?;
        (status, response[split + 4..].to_vec())
    };
    let value: Value = serde_json::from_slice(&raw).map_err(|_| format!("ragon web answered HTTP {status} without JSON"))?;
    if (200..300).contains(&status) {
        Ok(value)
    } else {
        Err(value.get("error").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("ragon web refused (HTTP {status})")))
    }
}

/// A file an Ask thread's agent made (`/api/ask/files`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MadeFile {
    pub name: String,
    pub bytes: u64,
}

/// The files `thread`'s agent changed since `since_ms` (ask_files.rs).
pub async fn made_files(port: u16, cookie: &str, thread: &str, since_ms: u64) -> Result<Vec<MadeFile>, String> {
    let (status, body) = get(port, cookie, &format!("/api/ask/files?thread={}&since={since_ms}", form_escape(thread))).await?;
    let value: Value = serde_json::from_slice(&body).map_err(|err| err.to_string())?;
    if status != 200 {
        return Err(value.get("error").and_then(Value::as_str).unwrap_or("ragon web refused").to_string());
    }
    Ok(value
        .get("files")
        .and_then(Value::as_array)
        .map(|files| {
            files
                .iter()
                .filter_map(|f| Some(MadeFile { name: f.get("name")?.as_str()?.to_string(), bytes: f.get("bytes")?.as_u64()? }))
                .collect()
        })
        .unwrap_or_default())
}

/// One file of `thread`'s folder (`/api/ask/file`), refused at a user-level `/airgapped on`.
pub async fn made_file(port: u16, cookie: &str, thread: &str, name: &str) -> Result<Vec<u8>, String> {
    let (status, body) = get(port, cookie, &format!("/api/ask/file?thread={}&name={}", form_escape(thread), form_escape(name))).await?;
    if status == 200 {
        return Ok(body);
    }
    let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    Err(value.get("error").and_then(Value::as_str).unwrap_or("ragon web refused").to_string())
}

/// A voice message as text, through `ragon web`'s `/api/transcribe` (the speech-to-text service on
/// this machine; MOONSHOT §3.4): the text, or what `ragon web` said went wrong.
pub async fn transcribe(port: u16, cookie: &str, media: &str, bytes: &[u8]) -> Result<String, String> {
    let auth = auth_line(cookie);
    let mut request = format!(
        "POST /api/transcribe HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n{auth}\r\nContent-Type: {media}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    )
    .into_bytes();
    request.extend_from_slice(bytes);
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|err| format!("ragon web is not answering on port {port}: {err}"))?;
    stream.write_all(&request).await.map_err(|err| err.to_string())?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.map_err(|err| err.to_string())?;
    let split = response.windows(4).position(|w| w == b"\r\n\r\n").ok_or("ragon web sent no HTTP response")?;
    let body: Value = serde_json::from_slice(&response[split + 4..]).unwrap_or(Value::Null);
    match body.get("text").and_then(Value::as_str) {
        Some(text) if !text.trim().is_empty() => Ok(text.trim().to_string()),
        Some(_) => Err("nothing was heard in it".to_string()),
        None => Err(body.get("error").and_then(Value::as_str).unwrap_or("ragon web did not transcribe it").to_string()),
    }
}

/// Asks one question in a new Ask thread; returns the answer, streaming it to stdout.
pub async fn ask(state: &Path, port: u16, question: &str, limit: Duration) -> Result<String, String> {
    let deadline = tokio::time::Instant::now() + limit;
    let (socket, _) = tokio::time::timeout_at(deadline, async {
        let cookie = sign_in(state, port).await?;
        let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.map_err(|err| format!("ragon web is not answering on port {port}: {err}"))?;
        let mut request = format!("ws://127.0.0.1:{port}/ws").into_client_request().map_err(|err| err.to_string())?;
        let headers = request.headers_mut();
        let origin = HeaderValue::from_str(&format!("http://127.0.0.1:{port}")).map_err(|err| err.to_string())?;
        headers.insert(header::ORIGIN, origin);
        headers.insert(header::COOKIE, HeaderValue::from_str(&cookie).map_err(|err| err.to_string())?);
        tokio_tungstenite::client_async(request, stream).await.map_err(|err| format!("ragon web refused the bridge: {err}"))
    }).await.map_err(|_| "no answer in time".to_string())??;
    let mut client = Client { socket, next_call: 0, thread: None, turn: None, backlog: Vec::new() };
    match tokio::time::timeout_at(deadline, conversation(&mut client, question)).await {
        Ok(result) => result,
        Err(_) => {
            if let Some(thread) = client.thread.clone() {
                // A deadline during turn/start can precede its reply. Give the bridge
                // a bounded chance to name the turn and forward the interrupt.
                let _ = tokio::time::timeout(Duration::from_secs(1), async {
                    let turn = match client.turn.take() {
                        Some(turn) => turn,
                        None => {
                            let started = client.response(3, "turn/start").await?;
                            started.pointer("/turn/id").and_then(Value::as_str).ok_or("turn/start named no turn")?.to_string()
                        }
                    };
                    client.call(json!({
                        "type": "work/send",
                        "message": { "id": 4, "method": "turn/interrupt", "params": { "threadId": thread, "turnId": turn } }
                    })).await
                }).await;
            }
            Err("no answer in time".into())
        }
    }
}

async fn conversation(client: &mut Client, question: &str) -> Result<String, String> {
    client.call(json!({ "type": "work/start" })).await?;
    let info = json!({ "clientInfo": { "name": "ragon-web-ask", "title": null, "version": env!("CARGO_PKG_VERSION") } });
    client.request(1, "initialize", info).await?;
    client.call(json!({ "type": "work/send", "message": { "method": "initialized" } })).await?;
    let started = client.request(2, "thread/start", json!({ "prompt": "ask" })).await?;
    let thread = started.pointer("/thread/id").and_then(Value::as_str).ok_or("thread/start named no thread")?.to_string();
    client.thread = Some(thread.clone());
    let input = json!([{ "type": "text", "text": question, "text_elements": [] }]);
    let started = client.request(3, "turn/start", json!({ "threadId": thread, "input": input })).await?;
    client.turn = started.pointer("/turn/id").and_then(Value::as_str).map(str::to_string);
    let mut answer = String::new();
    loop {
        let message = client.message().await?;
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let of_thread = params.get("threadId").and_then(Value::as_str) == Some(thread.as_str());
        match message.get("method").and_then(Value::as_str) {
            Some("item/agentMessage/delta") if of_thread => {
                let delta = params.get("delta").and_then(Value::as_str).unwrap_or_default();
                print!("{delta}");
                use std::io::Write;
                let _ = std::io::stdout().flush();
                answer.push_str(delta);
            }
            Some("turn/completed") if of_thread => {
                // The text so far stays on its own line, apart from what is said about the turn.
                println!();
                let why = params.pointer("/turn/error/message").and_then(Value::as_str);
                return match params.pointer("/turn/status").and_then(Value::as_str) {
                    Some("completed") => Ok(answer),
                    Some("interrupted") => Err("The turn was stopped before its answer was complete.".to_string()),
                    _ => Err(format!("The turn failed: {}", why.unwrap_or("no reason was given"))),
                };
            }
            Some("error") if of_thread && params.get("willRetry") != Some(&Value::Bool(true)) => {
                return Err(format!("the turn failed: {params}"));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unattended_ask_reports_a_waiting_command_approval() {
        for approval_before_turn_reply in [false, true] {
            let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let addr = listener.local_addr().unwrap();
            let bridge = async {
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                let event = |payload| json!({"event": {"channel": "work://message", "payload": payload}});
                for (call, method, result) in [
                    (1, "work/start", Value::Null),
                    (2, "initialize", json!({})),
                    (3, "initialized", Value::Null),
                    (4, "thread/start", json!({"thread": {"id": "test-thread"}})),
                    (5, "turn/start", json!({"turn": {"id": "test-turn"}})),
                ] {
                    let frame = ws.next().await.unwrap().unwrap();
                    let sent: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                    let actual_method = if method == "work/start" {
                        &sent["message"]["type"]
                    } else {
                        &sent["message"]["message"]["method"]
                    };
                    assert_eq!(actual_method, method);
                    ws.send(Message::Text(json!({"answer": call}).to_string().into())).await.unwrap();
                    let id = &sent["message"]["message"]["id"];
                    if id.is_null() {
                        continue;
                    }
                    let reply = event(json!({"id": id, "result": result}));
                    let mut frames = vec![reply];
                    if method == "turn/start" {
                        let approval = event(json!({
                            "id": "awaiting-approval",
                            "method": "item/commandExecution/requestApproval",
                            "params": {"threadId": "test-thread", "turnId": "test-turn", "itemId": "test-command"}
                        }));
                        let position = usize::from(!approval_before_turn_reply);
                        frames.insert(position, approval);
                    }
                    for frame in frames {
                        ws.send(Message::Text(frame.to_string().into())).await.unwrap();
                    }
                }
                // The bridge stays connected while it waits for an approval response.
                assert!(!matches!(ws.next().await, Some(Ok(Message::Text(_)))));
            };
            let ask = async {
                let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
                let (socket, _) = tokio_tungstenite::client_async(format!("ws://{addr}/ws"), stream).await.unwrap();
                let mut client = Client { socket, next_call: 0, thread: None, turn: None, backlog: Vec::new() };
                tokio::time::timeout(Duration::from_secs(2), conversation(&mut client, "A question"))
                    .await
                    .map_err(|_| "Ask waited until its deadline".to_string())
                    .and_then(|result| result)
            };
            let (_, result) = tokio::join!(bridge, ask);
            assert_eq!(result, Err("Ask stopped because a command is waiting for approval.".into()));
        }
    }

    #[tokio::test]
    async fn ask_deadline_interrupts_its_turn() {
        let state = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let bridge = async {
            let (mut login, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(login.read_u8().await.unwrap());
            }
            assert!(request.starts_with(b"GET /login?code="));
            login.write_all(b"HTTP/1.1 200 OK\r\nSet-Cookie: fixture=ok\r\nContent-Length: 0\r\n\r\n").await.unwrap();
            drop(login);
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            for (method, result) in [
                ("work/start", Value::Null),
                ("initialize", json!({})),
                ("initialized", Value::Null),
                ("thread/start", json!({"thread": {"id": "test-thread"}})),
                ("turn/start", json!({"turn": {"id": "test-turn"}})),
            ] {
                let frame = ws.next().await.unwrap().unwrap();
                let sent: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                let payload = &sent["message"]["message"];
                let actual = if method == "work/start" { &sent["message"]["type"] } else { &payload["method"] };
                assert_eq!(actual, method);
                let ack = json!({"answer": sent["call"]});
                ws.send(Message::Text(ack.to_string().into())).await.unwrap();
                if !payload["id"].is_null() {
                    let reply = json!({"event": {"channel": "work://message", "payload": {"id": payload["id"], "result": result}}});
                    ws.send(Message::Text(reply.to_string().into())).await.unwrap();
                }
            }
            // Leave this turn pending. The client must send the interrupt before closing.
            if let Some(Ok(Message::Text(frame))) = ws.next().await {
                let sent: Value = serde_json::from_str(frame.as_str()).unwrap();
                let ack = json!({"answer": sent["call"]});
                ws.send(Message::Text(ack.to_string().into())).await.unwrap();
                Some(sent["message"]["message"].clone())
            } else {
                None
            }
        };
        let (interrupt, result) = tokio::time::timeout(
            Duration::from_secs(8),
            async { tokio::join!(bridge, ask(state.path(), port, "A question", Duration::from_secs(2))) },
        ).await.expect("the fixture must finish");
        assert_eq!(result, Err("no answer in time".into()));
        let interrupt = interrupt.expect("deadline must send turn/interrupt");
        assert_eq!(interrupt["method"], "turn/interrupt");
        assert_eq!(interrupt["params"], json!({"threadId": "test-thread", "turnId": "test-turn"}));
    }

    /// Serves one `ragon web ask`: its sign-in, then a thread whose only turn says "Half an" and ends as `turn`.
    async fn serve_one_ask(listener: &tokio::net::TcpListener, turn: &Value) {
        let (mut login, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(login.read_u8().await.unwrap());
        }
        login.write_all(b"HTTP/1.1 200 OK\r\nSet-Cookie: fixture=ok\r\nContent-Length: 0\r\n\r\n").await.unwrap();
        drop(login);
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        while let Some(Ok(Message::Text(frame))) = ws.next().await {
            let sent: Value = serde_json::from_str(frame.as_str()).unwrap();
            let mut frames = vec![json!({"answer": sent["call"]})];
            let mut say = |payload: Value| frames.push(json!({"event": {"channel": "work://message", "payload": payload}}));
            let asked = &sent["message"]["message"];
            match asked["method"].as_str() {
                Some("initialize") => say(json!({"id": asked["id"], "result": {}})),
                Some("thread/start") => say(json!({"id": asked["id"], "result": {"thread": {"id": "test-thread"}}})),
                Some("turn/start") => {
                    say(json!({"id": asked["id"], "result": {"turn": {"id": "test-turn"}}}));
                    say(json!({"method": "item/agentMessage/delta", "params": {"threadId": "test-thread", "delta": "Half an"}}));
                    say(json!({"method": "turn/completed", "params": {"threadId": "test-thread", "turn": turn}}));
                }
                _ => {}
            }
            for frame in frames {
                // The client may leave as soon as it has read the turn's end.
                if ws.send(Message::Text(frame.to_string().into())).await.is_err() {
                    return;
                }
            }
        }
    }

    #[tokio::test]
    async fn an_ask_whose_turn_did_not_complete_fails() {
        let state = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let args = ["--port".to_string(), port.to_string(), "A question".to_string()];
        for (turn, said, code) in [
            (json!({"id": "test-turn", "status": "completed"}), Ok("Half an"), 0),
            (json!({"id": "test-turn", "status": "interrupted"}), Err("stopped"), 1),
            (json!({"id": "test-turn", "status": "failed", "error": {"message": "the model is out of reach"}}), Err("the model is out of reach"), 1),
            (json!({"id": "test-turn", "status": "failed"}), Err("failed"), 1),
        ] {
            let both = async {
                let (_, answer) = tokio::join!(serve_one_ask(&listener, &turn), ask(state.path(), port, "A question", Duration::from_secs(5)));
                let (_, ended) = tokio::join!(serve_one_ask(&listener, &turn), crate::cli::ask_command(&args, state.path()));
                (answer, ended)
            };
            let (answer, ended) = tokio::time::timeout(Duration::from_secs(20), both).await.expect("the fixture must finish");
            match said {
                Ok(text) => assert_eq!(answer.as_deref(), Ok(text), "{turn}"),
                Err(why) => assert!(answer.as_ref().is_err_and(|err| err.contains(why)), "{turn}: {answer:?}"),
            }
            assert_eq!(ended, code, "{turn}");
        }
    }

    #[test]
    fn saved_from_reads_every_field() {
        let saved = saved_from(r#"{"path":"a/b.png","text":"hello","vision":true}"#).unwrap();
        assert_eq!(saved, Saved { path: "a/b.png".into(), text: Some("hello".into()), vision: true });
    }

    #[test]
    fn saved_from_defaults_text_and_vision() {
        let saved = saved_from(r#"{"path":"x"}"#).unwrap();
        assert_eq!(saved, Saved { path: "x".into(), text: None, vision: false });
    }

    #[test]
    fn saved_from_without_a_path_is_refused() {
        let err = saved_from(r#"{"text":"t"}"#).unwrap_err();
        assert!(err.contains("no path"), "{err}");
    }

    #[test]
    fn saved_from_a_non_string_path_is_refused() {
        assert!(saved_from(r#"{"path":3}"#).is_err());
    }

    #[test]
    fn saved_from_not_json_names_the_body() {
        let err = saved_from("<html>").unwrap_err();
        assert!(err.contains("<html>"), "{err}");
    }

    #[test]
    fn form_escape_keeps_unreserved_bytes() {
        assert_eq!(form_escape("aZ09-_.~"), "aZ09-_.~");
    }

    #[test]
    fn form_escape_percent_encodes_the_rest() {
        assert_eq!(form_escape("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
        assert_eq!(form_escape(""), "");
    }

    #[test]
    fn made_file_is_a_plain_value_type() {
        let file = MadeFile { name: "n".into(), bytes: 2 };
        assert_eq!(file.clone(), file);
    }
}
