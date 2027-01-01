//! The daemon end to end, with no Signal, no network beyond loopback and no real `ragon web`:
//! signal-cli is a local stand-in that logs every request and delivers two messages (a stranger's,
//! then the owner's), and `ragon web` is a WebSocket server in this test that plays one Ask thread.

mod support;

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use futures::SinkExt;
use futures::StreamExt;
use ragon_signal::bridge::Delivery;
use ragon_signal::gate::Mode;
use ragon_signal::gate::Owner;
use ragon_signal::state::Config;
use serde_json::Value;
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

/// The two messages of the dedicated-mode tests: a stranger's, then the owner's.
fn dedicated_messages() -> Vec<Value> {
    vec![
        json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"stranger","sourceDevice":1,"timestamp":1000,"dataMessage":{"message":"who are you?"}}}}),
        json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"owner","sourceDevice":1,"timestamp":now_ms(),"dataMessage":{"message":"what is 2+2?"}}}}),
    ]
}

fn event(payload: Value) -> Message {
    Message::Text(json!({ "event": { "channel": "work://message", "payload": payload } }).to_string().into())
}

/// A stand-in for `ragon web`'s `/ws`: answers every call, and plays one turn for `turn/start`.
/// Records what the bridge asked for on `seen`. `airgap` is the level asked of the user and of each
/// thread, `elsewhere`: every `/ws` is refused with 403, or `sealed`: the user's level is `off` and every thread's `on`. `strangers` and
/// `strangers sealed` are `off` and `sealed` with `[features] messenger_groups` on. What came on
/// `/ws/answers` is recorded as `{"answers": <message>}`. `secondary`: the node is paired with a primary.
async fn fake_ragon_web(seen: tokio::sync::mpsc::UnboundedSender<Value>, airgap: &'static str) -> u16 {
    fake_ragon_web_with(seen, airgap, false, None).await
}

/// [`fake_ragon_web`], refusing a Bearer on `/ws` with 401 when `refuse_bearer`, and sending the
/// credential each `/ws` upgrade carried (`Authorization` or `Cookie`) on `credentials`.
async fn fake_ragon_web_with(
    seen: tokio::sync::mpsc::UnboundedSender<Value>,
    airgap: &'static str,
    refuse_bearer: bool,
    credentials: Option<tokio::sync::mpsc::UnboundedSender<String>>,
) -> u16 {
    fake_ragon_web_keeping(seen, airgap, refuse_bearer, credentials, Arc::new(Mutex::new(None)), None).await
}

/// [`fake_ragon_web_with`], keeping a bound bridge's conversation in `kept` (`/api/bridge/conversation`).
async fn fake_ragon_web_keeping(
    seen: tokio::sync::mpsc::UnboundedSender<Value>,
    airgap: &'static str,
    refuse_bearer: bool,
    credentials: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    kept: Arc<Mutex<Option<Value>>>,
    pause_turn: Option<Arc<tokio::sync::Notify>>,
) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let checked_thread = Arc::new(std::sync::atomic::AtomicBool::new(false));
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let seen = seen.clone();
            let credentials = credentials.clone();
            let kept = kept.clone();
            let mut pause_turn = pause_turn.clone();
            let checked_thread = checked_thread.clone();
            tokio::spawn(async move {
                // The air-gap poll and checks are plain HTTP. Anything else is the bridge.
                let mut peek = [0u8; 32];
                let read = stream.peek(&mut peek).await.unwrap_or(0);
                if peek[..read].starts_with(b"GET /api/bridge/conversation") || peek[..read].starts_with(b"POST /api/bridge/conversation") {
                    use tokio::io::AsyncWriteExt;
                    let mut stream = stream;
                    let mut request = Vec::new();
                    let mut buf = [0u8; 4096];
                    loop {
                        let n = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await.unwrap_or(0);
                        request.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&request).into_owned();
                        let Some(end) = text.find("\r\n\r\n") else {
                            if n == 0 { break } else { continue }
                        };
                        let length = text.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ").map(str::to_string)).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
                        if n == 0 || request.len() >= end + 4 + length {
                            break;
                        }
                    }
                    let text = String::from_utf8_lossy(&request).into_owned();
                    let bearer = text.lines().any(|l| l.to_ascii_lowercase().starts_with("authorization: bearer "));
                    let (status, body) = if !bearer || refuse_bearer {
                        (401, json!({ "error": "a phone bridge's binding key is needed" }))
                    } else if text.starts_with("GET") {
                        (200, json!({ "conversation": kept.lock().unwrap().clone() }))
                    } else {
                        let sent: Value = serde_json::from_str(text.split("\r\n\r\n").nth(1).unwrap_or_default()).unwrap_or(Value::Null);
                        *kept.lock().unwrap() = Some(sent);
                        (200, json!({ "ok": true }))
                    };
                    let body = body.to_string();
                    let reply = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = stream.write_all(reply.as_bytes()).await;
                    return;
                }
                if peek[..read].starts_with(b"GET /api/automations")
                    || peek[..read].starts_with(b"PATCH /api/automations/")
                    || peek[..read].starts_with(b"POST /api/automations/")
                {
                    use tokio::io::AsyncWriteExt;
                    let mut stream = stream;
                    let mut request = Vec::new();
                    let mut buf = [0u8; 4096];
                    loop {
                        let n = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await.unwrap_or(0);
                        request.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&request).into_owned();
                        let Some(end) = text.find("\r\n\r\n") else {
                            if n == 0 { break } else { continue }
                        };
                        let length = text
                            .lines()
                            .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ").map(str::to_string))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if n == 0 || request.len() >= end + 4 + length {
                            break;
                        }
                    }
                    let text = String::from_utf8_lossy(&request).into_owned();
                    let first = text.lines().next().unwrap_or_default();
                    let req_body = text.split("\r\n\r\n").nth(1).unwrap_or_default();
                    let _ = seen.send(json!({ "http": first, "body": req_body }));
                    let (status, body) = if first.starts_with("GET /api/automations/reports") {
                        (200, json!({ "reports": [], "latest": 0 }))
                    } else if first.starts_with("GET /api/automations ") {
                        (
                            200,
                            json!({
                                "automations": [{
                                    "id": "daily",
                                    "valid": true,
                                    "foreign": false,
                                    "owner": "test-node",
                                    "file": {
                                        "name": "Daily check",
                                        "status": "ACTIVE",
                                        "rrule": "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
                                        "cwds": ["/w/app"],
                                        "prompt": "Check."
                                    },
                                    "sidecar": { "notify": "findings" }
                                }]
                            }),
                        )
                    } else if first.starts_with("PATCH /api/automations/daily ") {
                        (200, json!({ "automation": { "id": "daily" } }))
                    } else if first.starts_with("POST /api/automations/daily/run ") {
                        (202, json!({ "accepted": true, "run_id": "run-42" }))
                    } else {
                        (404, json!({ "error": "not found" }))
                    };
                    let body = body.to_string();
                    let reply = format!("HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = stream.write_all(reply.as_bytes()).await;
                    return;
                }
                if peek[..read].starts_with(b"GET /api/node/role") {
                    use tokio::io::AsyncWriteExt;
                    let mut stream = stream;
                    let mut request = vec![0u8; 4096];
                    let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut request).await;
                    let body = if airgap == "secondary" { r#"{"role":"secondary","primary_id":"node-7c1e0c7a"}"# } else { r#"{"role":"single"}"# };
                    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = stream.write_all(reply.as_bytes()).await;
                    return;
                }
                if peek[..read].starts_with(b"GET /api/chat/settings") {
                    use tokio::io::AsyncWriteExt;
                    let mut stream = stream;
                    let mut request = vec![0u8; 4096];
                    let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut request).await;
                    let body = json!({ "messengerGroups": airgap.starts_with("strangers"), "deskWork": airgap == "desk" }).to_string();
                    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = stream.write_all(reply.as_bytes()).await;
                    return;
                }
                // `asking`: every turn stops at a command approval and stays open.
                let asking = airgap == "asking";
                // `refuse-stop`: the turn runs on and `turn/interrupt` is refused.
                let refuse_stop = airgap == "refuse-stop";
                let airgap = match airgap {
                    "strangers" | "desk" | "asking" | "refuse-stop" => "off",
                    "strangers sealed" => "sealed",
                    level => level,
                };
                let on_answers = peek[..read].starts_with(b"GET /ws/answers ");
                let own_thread = if on_answers { "answers-1" } else { "th-1" };
                if peek[..read].starts_with(b"GET /api/airgapped") {
                    use tokio::io::AsyncWriteExt;
                    let mut stream = stream;
                    let mut request = vec![0u8; 4096];
                    let read = tokio::io::AsyncReadExt::read(&mut stream, &mut request).await.unwrap_or(0);
                    let line = String::from_utf8_lossy(&request[..read]).lines().next().unwrap_or_default().to_string();
                    let thread = line.split_whitespace().nth(1).and_then(|path| path.split_once("?thread=")).map(|(_, id)| id.to_string());
                    let airgap = if airgap == "elsewhere" { "off" } else { airgap };
                    let body = match (thread, airgap) {
                        (Some(thread), "seal-on-send") => {
                            let level = if checked_thread.swap(true, std::sync::atomic::Ordering::SeqCst) { "on" } else { "off" };
                            json!({"level":level,"thread":thread}).to_string()
                        }
                        (None, "seal-on-send") => json!({"level":"off"}).to_string(),
                        (Some(thread), "sealed") => format!(r#"{{"level":"on","thread":"{thread}"}}"#),
                        (Some(thread), level) => format!(r#"{{"level":"{level}","thread":"{thread}"}}"#),
                        (None, "sealed") => r#"{"level":"off","source":"test"}"#.to_string(),
                        (None, level) => format!(r#"{{"level":"{level}","source":"test"}}"#),
                    };
                    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = stream.write_all(reply.as_bytes()).await;
                    return;
                }
                let check = |request: &tokio_tungstenite::tungstenite::handshake::server::Request, response| {
                    let header = |name: &str| request.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
                    let credential = header("authorization").or_else(|| header("cookie")).unwrap_or_default();
                    if let Some(tx) = &credentials {
                        let _ = tx.send(credential.clone());
                    }
                    if airgap == "elsewhere" {
                        let mut refused = tokio_tungstenite::tungstenite::handshake::server::ErrorResponse::new(None);
                        *refused.status_mut() = tokio_tungstenite::tungstenite::http::StatusCode::FORBIDDEN;
                        return Err(refused);
                    }
                    if refuse_bearer && credential.starts_with("Bearer ") {
                        let mut refused = tokio_tungstenite::tungstenite::handshake::server::ErrorResponse::new(None);
                        *refused.status_mut() = tokio_tungstenite::tungstenite::http::StatusCode::UNAUTHORIZED;
                        return Err(refused);
                    }
                    Ok(response)
                };
                let Ok(mut socket) = tokio_tungstenite::accept_hdr_async(stream, check).await else { return };
                while let Some(Ok(Message::Text(text))) = socket.next().await {
                    let frame: Value = serde_json::from_str(text.as_str()).unwrap();
                    let call = frame["call"].clone();
                    let message = frame["message"].clone();
                    let _ = seen.send(if on_answers { json!({ "answers": message.clone() }) } else { message.clone() });
                    socket.send(Message::Text(json!({ "answer": call, "result": {} }).to_string().into())).await.unwrap();
                    let inner = &message["message"];
                    let id = inner["id"].clone();
                    match inner["method"].as_str() {
                        Some("initialize") => {
                            // The app-server refuses a thread with window tools to a client without it.
                            assert_eq!(inner["params"]["capabilities"]["experimentalApi"], true);
                            socket.send(event(json!({ "id": id, "result": {} }))).await.unwrap()
                        }
                        Some("thread/start") => socket.send(event(json!({ "id": id, "result": { "thread": { "id": own_thread } } }))).await.unwrap(),
                        Some("thread/resume") if asking => socket.send(event(json!({ "id": id, "result": { "thread": { "id": own_thread } } }))).await.unwrap(),
                        Some("turn/start") if asking => {
                            for payload in [
                                json!({ "id": id, "result": { "turn": { "id": "tu-1" } } }),
                                json!({ "method": "turn/started", "params": { "threadId": own_thread, "turn": { "id": "tu-1" } } }),
                                json!({ "id": 71, "method": "item/commandExecution/requestApproval", "params": { "threadId": own_thread, "turnId": "tu-1", "itemId": "i1", "command": "make deploy" } }),
                            ] {
                                socket.send(event(payload)).await.unwrap();
                            }
                        }
                        Some("turn/start") => {
                            for payload in [
                                json!({ "id": id, "result": { "turn": { "id": "tu-1" } } }),
                                json!({ "method": "turn/started", "params": { "threadId": own_thread, "turn": { "id": "tu-1" } } }),
                            ] {
                                socket.send(event(payload)).await.unwrap();
                            }
                            if refuse_stop {
                                continue;
                            }
                            let pause = pause_turn.take();
                            if let Some(gate) = &pause { gate.notified().await; }
                            for payload in [
                                json!({ "method": "item/agentMessage/delta", "params": { "threadId": own_thread, "delta": "The answer is " } }),
                                json!({ "method": "item/agentMessage/delta", "params": { "threadId": own_thread, "delta": "**4**." } }),
                                json!({ "method": "turn/completed", "params": { "threadId": own_thread, "turn": { "status": "completed" } } }),
                            ] {
                                socket.send(event(payload)).await.unwrap();
                            }
                            if pause.is_some() {
                                // The daemon answers this after handling completion and all queued work.
                                socket.send(event(json!({"id":992,"method":"item/commandExecution/requestApproval","params":{"threadId":own_thread}}))).await.unwrap();
                            }
                        }
                        Some("turn/interrupt") if refuse_stop => socket.send(event(json!({ "id": id, "error": { "message": "refused" } }))).await.unwrap(),
                        _ => {}
                    }
                }
            });
        }
    });
    port
}

#[tokio::test]
async fn a_refused_stop_says_so_and_never_says_stopped() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-refused-stop-{:032x}", rand::random::<u128>())));
    let (state, log) = (dir.0.join("state"), dir.0.join("signal-cli.log"));
    std::fs::create_dir_all(&state).unwrap();
    let (seen_tx, _seen) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web(seen_tx, "refuse-stop").await;
    let owner = |text: &str, at: u64| json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"me","sourceDevice":1,"timestamp":at,"syncMessage":{"sentMessage":{"destinationUuid":"me","timestamp":at,"message":text}}}}});
    let now = now_ms();
    let messages = [owner("what is 2+2?", now), json!({ "pauseMs": 3000 }), owner("/stop", now + 1)];
    linked_config(port, &log, &messages).save(&state).unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    let daemon = start_group_daemon(&state);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !sent_texts(&log).iter().any(|text| text.contains("Could not stop it: refused")) {
        assert!(tokio::time::Instant::now() < deadline, "the refusal is not said: {:?}", sent_texts(&log));
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(!sent_texts(&log).iter().any(|text| text.contains("Stopped")), "{:?}", sent_texts(&log));
    daemon.abort();
}

/// BRIDGES_ON_PRIMARY §2.2: on a node paired with a primary the daemon stays up, opens no connection
/// to Signal and says in its status file where phone bridges run.
#[tokio::test]
async fn a_bridge_left_on_a_secondary_node_does_not_connect_to_signal() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-secondary-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let (state, runtime, log) = (dir.0.join("state"), dir.0.join("run"), dir.0.join("signal-cli.log"));
    std::fs::create_dir_all(&state).unwrap();
    let (seen_tx, _seen) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web(seen_tx, "secondary").await;
    linked_config(port, &log, &[]).save(&state).unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    let daemon = {
        let (state, runtime) = (state.clone(), runtime.clone());
        tokio::spawn(async move { ragon_signal::serve::serve(&state, Some(&runtime)).await })
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let status: Value = loop {
        if let Ok(text) = std::fs::read_to_string(runtime.join("status.json")) {
            break serde_json::from_str(&text).unwrap();
        }
        assert!(tokio::time::Instant::now() < deadline, "the daemon writes no status");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(status["running"], false, "the secondary connected to Signal: {status}");
    assert_eq!(status["lastError"], "Phone bridges run only on the primary node, node-7c1e0c7a; run `ragon signal setup` there.");
    assert!(!log.exists(), "signal-cli was started");
    assert!(!daemon.is_finished(), "it waits, so its unit does not start it again and again");
    daemon.abort();
}

/// A `ragon web` that gives every request the whole HTTP answer `reply` has for it; on `None` it
/// takes the connection and says nothing.
async fn web_answering(reply: impl Fn(&str) -> Option<String> + Send + 'static) -> u16 {
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = vec![0u8; 4096];
            let read = stream.read(&mut request).await.unwrap_or(0);
            match reply(&String::from_utf8_lossy(&request[..read])) {
                Some(answer) => {
                    let _ = stream.write_all(answer.as_bytes()).await;
                }
                None => held.push(stream),
            }
        }
    });
    port
}

fn answer(status: &str, body: &str) -> String {
    format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

/// Serves the linked bridge of `dir` with the `ragon web` on `port` until it writes a status, and
/// gives that status and whether signal-cli was started.
async fn first_status(dir: &Path, port: u16) -> (Value, bool) {
    let (state, runtime, log) = (dir.join("state"), dir.join("run"), dir.join("signal-cli.log"));
    std::fs::create_dir_all(&state).unwrap();
    linked_config(port, &log, &[]).save(&state).unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    let daemon = {
        let (state, runtime) = (state.clone(), runtime.clone());
        tokio::spawn(async move { ragon_signal::serve::serve(&state, Some(&runtime)).await })
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = std::fs::read_to_string(runtime.join("status.json")).ok().and_then(|text| serde_json::from_str(&text).ok()) {
            break status;
        }
        assert!(tokio::time::Instant::now() < deadline, "the daemon writes no status");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(!daemon.is_finished(), "it waits, so its unit does not start it again and again");
    daemon.abort();
    (status, log.exists())
}

/// BRIDGES_ON_PRIMARY §2.2: an answer that gives no role says nothing of the role. The first three are
/// what the `ragon web` of a paired node gives from before `/api/node/role`.
#[tokio::test]
async fn a_bridge_that_is_told_no_role_does_not_connect_to_signal() {
    for (n, (status, body)) in [
        ("307 Temporary Redirect\r\nLocation: https://192.0.2.7:3100/api/node/role", "Ragon's web UI is on the primary node\n"),
        ("403 Forbidden", "primary_only"),
        ("503 Service Unavailable", "The primary node-7c1e0c7a was not found.\n"),
        ("500 Internal Server Error", r#"{"role":"single"}"#),
        ("200 OK", "<!doctype html>"),
        ("200 OK", r#"{"role":"other"}"#),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-no-role-{n}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        let port = web_answering(move |_| Some(answer(status, body))).await;
        let (told, started) = first_status(&dir.0, port).await;
        assert_eq!(told["running"], false, "{status:?} {body}: connected to Signal: {told}");
        let code = &status[..3];
        assert_eq!(told["lastError"], format!("ragon web did not report the node's role (HTTP {code}); the bridge starts once it does"));
        assert!(!started, "{status:?} {body}: signal-cli was started");
    }
}

/// Serves the linked bridge of `dir` with a `ragon web` that answers `status` to all but the air-gap
/// question, and expects that it connects to Signal. `dir` holds what the bridge signs in with.
async fn connects_when_answered(dir: &Path, status: &'static str) {
    let (state, runtime, log) = (dir.join("state"), dir.join("run"), dir.join("signal-cli.log"));
    let port = web_answering(move |request| {
        Some(if request.starts_with("GET /api/airgapped ") { answer("200 OK", r#"{"level":"off"}"#) } else { answer(status, "{}") })
    })
    .await;
    linked_config(port, &log, &[]).save(&state).unwrap();
    let daemon = {
        let (state, runtime) = (state.clone(), runtime.clone());
        tokio::spawn(async move { ragon_signal::serve::serve(&state, Some(&runtime)).await })
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut told = Value::Null;
    // Until it is connected and signal-cli runs, or it says what it waits for.
    while !(told["running"] == true && log.exists() || told["running"] == false && told["lastError"].is_string())
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
        told = std::fs::read_to_string(runtime.join("status.json")).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    }
    daemon.abort();
    assert_eq!(told["running"], true, "the bridge of a single node waits: {told}");
    assert!(log.exists(), "signal-cli was not started");
}

/// BRIDGES_ON_PRIMARY §3: on a single node nothing changes. Its `ragon web` from before `/api/node/role`
/// does not know the route and answers 404; a paired node's answers 307, 403 or 503 instead.
#[tokio::test]
async fn a_bridge_whose_web_does_not_know_the_role_route_connects_to_signal() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-older-web-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    std::fs::create_dir_all(dir.0.join("state")).unwrap();
    ragon_signal::state::save_cookie(&dir.0.join("state"), "ragon_device=test").unwrap();
    connects_when_answered(&dir.0, "404 Not Found").await;
}

fn save_binding(state: &Path) {
    std::fs::create_dir_all(state).unwrap();
    let binding = ragon_signal::state::AccountBinding { username: "alice".into(), key: "fixture-key".into(), identity: "+15550000".into() };
    ragon_signal::state::save_binding(state, &binding).unwrap();
}

/// That older `ragon web` takes a binding key for the phone's socket and the uploads only, so a bridge
/// with such a key gets 401 for the role, with and without a device cookie that is refused too.
#[tokio::test]
async fn a_bridge_whose_older_web_refuses_its_key_for_the_role_connects_to_signal() {
    for cookie in [false, true] {
        let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-older-web-key-{cookie}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        let state = dir.0.join("state");
        save_binding(&state);
        if cookie {
            ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
        }
        connects_when_answered(&dir.0, "401 Unauthorized").await;
    }
}

/// A 401 for the key alone is not the last word: the device cookie may still bring the role.
#[tokio::test]
async fn a_bridge_whose_cookie_brings_the_role_of_a_secondary_does_not_connect_to_signal() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-cookie-role-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    save_binding(&dir.0.join("state"));
    let port = web_answering(|request| {
        Some(if request.contains("ragon_device=test") {
            answer("200 OK", r#"{"role":"secondary","primary_id":"node-7c1e0c7a"}"#)
        } else {
            answer("401 Unauthorized", "{}")
        })
    })
    .await;
    let (told, started) = first_status(&dir.0, port).await;
    assert_eq!(told["running"], false, "connected to Signal: {told}");
    assert!(told["lastError"].as_str().unwrap().contains("only on the primary node"), "{told}");
    assert!(!started, "signal-cli was started");
}

/// A `ragon web` that takes the connection and never answers does not hold up the start for good: the
/// bridge says what it waits for, and asks again.
#[tokio::test]
async fn a_web_that_never_answers_the_role_is_given_up_and_said_in_the_status() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-stalled-role-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let (status, started) = first_status(&dir.0, web_answering(|_| None).await).await;
    assert_eq!(status["running"], false);
    assert_eq!(status["lastError"], "ragon web did not report the node's role within 5 s; the bridge starts once it does");
    assert!(!started, "signal-cli was started");
}

/// A `ragon web` that holds the air-gap question open does not keep a running bridge from ending when
/// its service is told to stop. The program itself: the signal goes to the whole process.
#[cfg(unix)]
#[tokio::test]
async fn a_bridge_whose_web_holds_the_air_gap_question_still_ends_when_told_to_stop() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-held-stop-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let (state, log) = (dir.0.join("state"), dir.0.join("signal-cli.log"));
    std::fs::create_dir_all(&state).unwrap();
    let (holds, mut holding) = tokio::sync::mpsc::unbounded_channel();
    let asked = std::sync::atomic::AtomicUsize::new(0);
    let port = web_answering(move |request| {
        if request.starts_with("GET /api/node/role ") {
            return Some(answer("200 OK", r#"{"role":"single"}"#));
        }
        if !request.starts_with("GET /api/airgapped ") {
            return Some(answer("404 Not Found", "{}"));
        }
        if asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
            return Some(answer("200 OK", r#"{"level":"off"}"#));
        }
        let _ = holds.send(());
        None
    })
    .await;
    linked_config(port, &log, &[]).save(&state).unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    let mut bridge = tokio::process::Command::new(env!("CARGO_BIN_EXE_ragon-signal"))
        .arg("serve").arg("--state").arg(&state).arg("--runtime").arg(dir.0.join("run"))
        .env("HOME", &dir.0)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), holding.recv()).await.expect("the running bridge never asked for the air-gap level");
    // SAFETY: the process is this test's own child and has not been waited for.
    unsafe { libc::kill(bridge.id().unwrap() as i32, libc::SIGTERM) };
    let ended = tokio::time::timeout(Duration::from_secs(20), bridge.wait()).await.expect("the bridge goes on after it was told to stop").unwrap();
    assert!(ended.success(), "{ended}");
    let status: Value = serde_json::from_str(&std::fs::read_to_string(dir.0.join("run/status.json")).unwrap()).unwrap();
    assert_eq!(status["running"], false, "{status}");
}

/// The role counts only for the `ragon web` that gave it: a bridge moved to another one while it
/// asked asks that one too, before it connects.
#[tokio::test]
async fn a_bridge_moved_to_another_web_while_it_asks_goes_by_that_ones_role() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-moved-role-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let (seen_tx, _seen) = tokio::sync::mpsc::unbounded_channel();
    let secondary = fake_ragon_web(seen_tx, "secondary").await;
    let moved = linked_config(secondary, &dir.0.join("signal-cli.log"), &[]);
    let state = dir.0.join("state");
    let single = web_answering(move |_| {
        moved.save(&state).unwrap();
        Some(answer("200 OK", r#"{"role":"single"}"#))
    })
    .await;
    let (status, started) = first_status(&dir.0, single).await;
    assert_eq!(status["running"], false, "the secondary connected to Signal: {status}");
    assert_eq!(status["lastError"], "Phone bridges run only on the primary node, node-7c1e0c7a; run `ragon signal setup` there.");
    assert!(!started, "signal-cli was started");
}

/// BRIDGES_ON_PRIMARY §2.2: the program itself, as its unit starts it, goes by a home it can read that
/// names a primary, whatever `ragon web` tells.
#[tokio::test]
async fn the_program_on_a_node_whose_home_names_a_primary_does_not_connect_to_signal() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-secondary-home-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let (state, runtime, log) = (dir.0.join("state"), dir.0.join("run"), dir.0.join("signal-cli.log"));
    std::fs::create_dir_all(&state).unwrap();
    std::fs::create_dir_all(dir.0.join(".config/dreamference")).unwrap();
    std::fs::write(dir.0.join(".config/dreamference/node-advertise.json"), r#"{"primary":"7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"}"#).unwrap();
    let (seen_tx, _seen) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web(seen_tx, "off").await;
    linked_config(port, &log, &[]).save(&state).unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    let mut bridge = tokio::process::Command::new(env!("CARGO_BIN_EXE_ragon-signal"))
        .arg("serve").arg("--state").arg(&state).arg("--runtime").arg(&runtime)
        .env("HOME", &dir.0)
        .env("USERPROFILE", &dir.0)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let status: Value = loop {
        if let Some(status) = std::fs::read_to_string(runtime.join("status.json")).ok().and_then(|text| serde_json::from_str(&text).ok()) {
            break status;
        }
        assert!(tokio::time::Instant::now() < deadline, "the program writes no status");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(status["running"], false, "the secondary connected to Signal: {status}");
    assert_eq!(status["lastError"], "Phone bridges run only on the primary node, node-7c1e0c7a; run `ragon signal setup` there.");
    assert!(!log.exists(), "signal-cli was started");
    assert!(bridge.try_wait().unwrap().is_none(), "it waits, so its unit does not start it again and again");
}

/// §11: a thread at `/airgapped on` gets nothing from the phone. The new thread's level is asked
/// before the first turn; at `on` the turn is never started and the owner is told so.
#[tokio::test]
async fn no_turn_starts_in_a_thread_at_airgapped_on() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-sealed-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let state = dir.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let log = dir.0.join("signal-cli.log");
    let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web(seen_tx, "sealed").await;
    Config {
        mode: Mode::Dedicated,
        account: "+15550000".to_string(),
        own_uuid: Some("bridge".to_string()),
        owner: Some(Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() }),
        binding: None,
        port,
        node: "test-node".to_string(),
        signal_cli: support::python(),
        signal_cli_args: support::fixture(Some(&log), &dedicated_messages(), true),
        signal_cli_env: vec![],
        signal_cli_version: "0.14.9".to_string(),
        vision: false,
        instance: None,
        user: None,
        delivery: Delivery::Edit,
    }
    .save(&state)
    .unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    let daemon = {
        let (state, runtime) = (state.clone(), dir.0.join("run"));
        tokio::spawn(async move { ragon_signal::serve::serve(&state, Some(&runtime)).await })
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        let sends: Vec<Value> = text.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()).filter(|v| v["method"] == "send").collect();
        if sends.iter().any(|s| s["params"]["message"].as_str().is_some_and(|m| m.contains("air-gapped") && m.contains("nothing was sent"))) {
            assert!(!sends.iter().any(|s| s["params"]["message"].as_str().is_some_and(|m| m.contains("answer is"))), "{sends:?}");
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "no refusal was sent; signal-cli saw:\n{text}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let mut methods = Vec::new();
    while let Ok(message) = seen.try_recv() {
        methods.extend(message["message"]["method"].as_str().map(str::to_string));
    }
    assert!(methods.contains(&"thread/start".to_string()) && !methods.contains(&"turn/start".to_string()), "{methods:?}");
    let conversation: Value = serde_json::from_str(&std::fs::read_to_string(state.join("conversation.json")).unwrap()).unwrap();
    assert!(conversation["current"].is_null(), "the sealed thread is left: {conversation}");
    daemon.abort();
}

#[tokio::test]
async fn the_owners_question_is_answered_through_ragon_web_and_a_strangers_is_not() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-daemon-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let state = dir.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let log = dir.0.join("signal-cli.log");
    let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web(seen_tx, "off").await;
    Config {
        mode: Mode::Dedicated,
        account: "+15550000".to_string(),
        own_uuid: Some("bridge".to_string()),
        owner: Some(Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() }),
        binding: None,
        port,
        node: "test-node".to_string(),
        signal_cli: support::python(),
        signal_cli_args: support::fixture(Some(&log), &dedicated_messages(), true),
        signal_cli_env: vec![],
        signal_cli_version: "0.14.9".to_string(),
        vision: false,
        instance: None,
        user: None,
        delivery: Delivery::Edit,
    }
    .save(&state)
    .unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    let runtime = dir.0.join("run");
    let daemon = {
        let (state, runtime) = (state.clone(), runtime.clone());
        tokio::spawn(async move { ragon_signal::serve::serve(&state, Some(&runtime)).await })
    };

    // The answer reaches signal-cli as one styled `send` to the owner.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let sends = loop {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        let sends: Vec<Value> = text
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|v| v["method"] == "send")
            .collect();
        if sends.iter().any(|s| s["params"]["message"] == "The answer is 4.") {
            break sends;
        }
        assert!(tokio::time::Instant::now() < deadline, "no answer was sent; signal-cli saw:\n{text}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let answer = sends.iter().find(|s| s["params"]["message"] == "The answer is 4.").unwrap();
    assert_eq!(answer["params"]["recipient"], json!(["owner"]));
    assert_eq!(answer["params"]["textStyle"], json!(["14:1:BOLD"]));
    assert!(sends.iter().all(|s| s["params"]["recipient"] == json!(["owner"])), "nothing goes to a stranger: {sends:?}");
    let all = std::fs::read_to_string(&log).unwrap();
    assert!(all.contains(r#""method":"sendReceipt""#), "the owner's message is marked read");
    assert!(all.contains(r#""method":"sendTyping""#), "the owner sees typing");

    // ragon web was asked for an Ask thread and one turn with the owner's words.
    let mut messages = Vec::new();
    while let Ok(message) = seen.try_recv() {
        messages.push(message);
    }
    assert_eq!(messages[0], json!({ "type": "work/start" }));
    let methods: Vec<&str> = messages.iter().filter_map(|m| m["message"]["method"].as_str()).collect();
    assert_eq!(methods, vec!["initialize", "initialized", "thread/start", "turn/start"]);
    let start = messages.iter().find(|m| m["message"]["method"] == "thread/start").unwrap();
    assert_eq!(start["message"]["params"], json!({ "prompt": "chat", "windowTools": ["automation_update"] }));
    let turn = messages.iter().find(|m| m["message"]["method"] == "turn/start").unwrap();
    assert_eq!(turn["message"]["params"]["input"][0]["text"], "what is 2+2?");

    // The state remembers the thread, and the status counts the stranger without naming them.
    let conversation: Value = serde_json::from_str(&std::fs::read_to_string(state.join("conversation.json")).unwrap()).unwrap();
    assert_eq!(conversation["current"], "th-1");
    assert_eq!(conversation["ignored"], 1);
    tokio::time::sleep(Duration::from_millis(5_200)).await;
    let status = std::fs::read_to_string(runtime.join("status.json")).unwrap();
    assert!(status.contains(r#""strangersIgnored":1"#), "{status}");
    // A bridge.json from before §18 is the first instance, serving no recorded user.
    assert!(status.contains(r#""instance":"default""#) && status.contains(r#""user":null"#), "{status}");
    assert!(!status.contains("stranger\"") && !status.contains("2+2"), "no ids or text in the status: {status}");
    daemon.abort();
}

#[tokio::test]
async fn at_air_gap_on_the_owner_gets_nothing_not_even_a_receipt() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-airgap-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let state = dir.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let log = dir.0.join("signal-cli.log");
    let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web(seen_tx, "on").await;
    Config {
        mode: Mode::Dedicated,
        account: "+15550000".to_string(),
        own_uuid: None,
        owner: Some(Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() }),
        binding: None,
        port,
        node: "test-node".to_string(),
        signal_cli: support::python(),
        signal_cli_args: support::fixture(Some(&log), &dedicated_messages(), true),
        signal_cli_env: vec![],
        signal_cli_version: "0.14.9".to_string(),
        vision: false,
        instance: None,
        user: None,
        delivery: Delivery::Edit,
    }
    .save(&state)
    .unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    let daemon = {
        let state = state.clone();
        tokio::spawn(async move { ragon_signal::serve::serve(&state, None).await })
    };
    // The owner's message arrives after two seconds; give the bridge time to (not) answer it.
    tokio::time::sleep(Duration::from_secs(6)).await;
    let all = std::fs::read_to_string(&log).unwrap_or_default();
    for method in ["\"send\"", "\"sendReceipt\"", "\"sendTyping\""] {
        assert!(!all.contains(&format!("\"method\":{method}")), "nothing may be sent at air gap on, saw:\n{all}");
    }
    let mut asked = Vec::new();
    while let Ok(message) = seen.try_recv() {
        asked.push(message);
    }
    assert!(!asked.iter().any(|m| m["message"]["method"] == "turn/start" || m["message"]["method"] == "thread/start"), "{asked:?}");
    daemon.abort();
}

/// Every request signal-cli was sent, in order.
fn requests(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log).unwrap_or_default().lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

#[tokio::test]
async fn linked_to_the_owners_account_only_note_to_self_is_read_and_answered_there() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-linked-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let state = dir.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let log = dir.0.join("signal-cli.log");
    let now = now_ms();
    let messages = vec![
        // A friend writes to the owner.
        json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"friend","sourceDevice":1,"timestamp":now,"dataMessage":{"message":"dinner tonight?"}}}}),
        // The owner answers the friend from the phone: a sync message, not to themselves.
        json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"me","sourceDevice":1,"timestamp":now + 1,"syncMessage":{"sentMessage":{"destinationNumber":"+15550000","destinationUuid":"friend","message":"sure","timestamp":now + 1}}}}}),
        // A group message from the phone.
        json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"me","sourceDevice":1,"timestamp":now + 2,"syncMessage":{"sentMessage":{"message":"hi all","groupInfo":{"groupId":"g"},"timestamp":now + 2}}}}}),
        // A marked reply, as a second bridge on the account would see one: never a question.
        json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"me","sourceDevice":5,"timestamp":now + 3,"syncMessage":{"sentMessage":{"destinationNumber":"+15559999","destinationUuid":"me","message":"🐦 an earlier answer","timestamp":now + 3}}}}}),
        // The owner writes to Note to Self from the phone: the one question.
        json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"me","sourceDevice":1,"timestamp":now + 4,"syncMessage":{"sentMessage":{"destinationNumber":"+15559999","destinationUuid":"me","message":"what is 2+2?","timestamp":now + 4}}}}}),
    ];
    let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web(seen_tx, "off").await;
    Config {
        mode: Mode::Linked { own_device: 4 },
        account: "+15559999".to_string(),
        own_uuid: Some("me".to_string()),
        owner: Some(Owner { aci: "me".to_string(), fingerprint: String::new() }),
        binding: None,
        port,
        node: "test-node".to_string(),
        signal_cli: support::python(),
        signal_cli_args: support::fixture(Some(&log), &messages, true),
        signal_cli_env: vec![],
        signal_cli_version: "0.14.9".to_string(),
        vision: false,
        instance: None,
        user: None,
        delivery: Delivery::Edit,
    }
    .save(&state)
    .unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    let runtime = dir.0.join("run");
    let daemon = {
        let (state, runtime) = (state.clone(), runtime.clone());
        tokio::spawn(async move { ragon_signal::serve::serve(&state, Some(&runtime)).await })
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        if requests(&log).iter().any(|r| r["method"] == "send" && r["params"]["message"] == "🐦 The answer is 4.") {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "no answer in Note to Self; signal-cli saw: {:?}", requests(&log));
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    // Let anything else that might happen, happen.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let sent = requests(&log);
    let sends: Vec<&Value> = sent.iter().filter(|r| r["method"] == "send").collect();
    // The status line at once, then the answer in its place (§19.8), and nothing else: every later
    // send is an edit of the first (the stand-in signal-cli gives each message its request id as
    // its timestamp).
    assert!(sends.len() >= 2, "a status line and the answer: {sends:?}");
    assert_eq!(sends[0]["params"]["message"], "🐦 Working on it…");
    assert!(sends[0]["params"].get("editTimestamp").is_none());
    for edit in &sends[1..] {
        assert_eq!(edit["params"]["editTimestamp"], sends[0]["id"], "the answer replaces the status line: {sends:?}");
    }
    let sends = vec![sends[0], sends[sends.len() - 1]];
    for send in &sends {
        assert_eq!(send["params"]["noteToSelf"], true);
        assert!(send["params"].get("recipient").is_none(), "never to anyone else");
    }
    // The bold "4" moved by the marker's three UTF-16 units.
    assert_eq!(sends[1]["params"]["textStyle"], json!(["17:1:BOLD"]));
    for method in ["sendReceipt", "sendTyping", "listIdentities", "getAttachment"] {
        assert!(!sent.iter().any(|r| r["method"] == method), "{method} was called: {sent:?}");
    }
    // Only the note became a turn.
    let mut asked = Vec::new();
    while let Ok(message) = seen.try_recv() {
        asked.push(message);
    }
    let turns: Vec<&Value> = asked.iter().filter(|m| m["message"]["method"] == "turn/start").collect();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0]["message"]["params"]["input"][0]["text"], "what is 2+2?");
    // Nothing about the other conversations is kept or counted.
    let conversation = std::fs::read_to_string(state.join("conversation.json")).unwrap();
    let conversation: Value = serde_json::from_str(&conversation).unwrap();
    assert_eq!(conversation["ignored"], 0);
    assert_eq!(conversation["seen"], json!([now + 4]), "only the note's timestamp is remembered");
    let status = std::fs::read_to_string(runtime.join("status.json")).unwrap();
    assert!(status.contains(r#""strangersIgnored":null"#) && status.contains(r#""mode":"linked""#), "{status}");
    for private in ["dinner", "sure", "hi all", "friend"] {
        assert!(!status.contains(private) && !conversation.to_string().contains(private), "{private} leaked");
    }
    daemon.abort();
}

#[tokio::test]
async fn when_signal_cli_cannot_edit_the_answer_comes_whole() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-no-edits-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let state = dir.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let log = dir.0.join("signal-cli.log");
    let now = now_ms();
    let messages = vec![json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"me","sourceDevice":1,"timestamp":now,"serverReceivedTimestamp":now + 100,"serverDeliveredTimestamp":now + 200,"syncMessage":{"sentMessage":{"destinationNumber":"+15559999","destinationUuid":"me","message":"what is 2+2?","timestamp":now}}}}})];
    let (seen_tx, _seen) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web(seen_tx, "off").await;
    Config {
        mode: Mode::Linked { own_device: 4 },
        account: "+15559999".to_string(),
        own_uuid: Some("me".to_string()),
        owner: Some(Owner { aci: "me".to_string(), fingerprint: String::new() }),
        binding: None,
        port,
        node: "test-node".to_string(),
        signal_cli: support::python(),
        signal_cli_args: support::fixture(Some(&log), &messages, false),
        signal_cli_env: vec![],
        signal_cli_version: "0.14.9".to_string(),
        vision: false,
        instance: None,
        user: None,
        delivery: Delivery::Edit,
    }
    .save(&state)
    .unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    let daemon = {
        let state = state.clone();
        tokio::spawn(async move { ragon_signal::serve::serve(&state, None).await })
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let whole = requests(&log).iter().any(|r| r["method"] == "send" && r["params"]["message"] == "🐦 The answer is 4." && r["params"].get("editTimestamp").is_none());
        if whole {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "the answer never came whole; signal-cli saw: {:?}", requests(&log));
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    daemon.abort();
}

#[tokio::test]
async fn in_messages_delivery_the_answer_is_one_new_message_and_nothing_is_edited() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-messages-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let state = dir.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let log = dir.0.join("signal-cli.log");
    let now = now_ms();
    let messages = vec![json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"me","sourceDevice":1,"timestamp":now,"serverReceivedTimestamp":now + 100,"serverDeliveredTimestamp":now + 200,"syncMessage":{"sentMessage":{"destinationNumber":"+15559999","destinationUuid":"me","message":"what is 2+2?","timestamp":now}}}}})];
    let (seen_tx, _seen) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web(seen_tx, "off").await;
    Config {
        mode: Mode::Linked { own_device: 4 },
        account: "+15559999".to_string(),
        own_uuid: Some("me".to_string()),
        owner: Some(Owner { aci: "me".to_string(), fingerprint: String::new() }),
        binding: None,
        port,
        node: "test-node".to_string(),
        signal_cli: support::python(),
        signal_cli_args: support::fixture(Some(&log), &messages, true),
        signal_cli_env: vec![],
        signal_cli_version: "0.14.9".to_string(),
        vision: false,
        instance: None,
        user: None,
        delivery: Delivery::Messages,
    }
    .save(&state)
    .unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    let daemon = {
        let state = state.clone();
        tokio::spawn(async move { ragon_signal::serve::serve(&state, None).await })
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        if requests(&log).iter().any(|r| r["method"] == "send" && r["params"]["message"] == "🐦 The answer is 4.") {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "no answer; signal-cli saw: {:?}", requests(&log));
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    tokio::time::sleep(Duration::from_secs(4)).await;
    let sent = requests(&log);
    // The fixture delivers the question the moment signal-cli starts. On a loaded machine that can
    // be before the bridge has connected to the fake web server, and the bridge then (correctly)
    // acknowledges that it queued the question until the server answers. That notice is not a
    // progress status line; what this test pins is the answer itself, sent once and never edited.
    let sends: Vec<&Value> = sent
        .iter()
        .filter(|r| r["method"] == "send" && !r["params"]["message"].as_str().unwrap_or_default().contains("Queued; Ragon's web server isn't answering yet"))
        .collect();
    assert_eq!(sends.len(), 1, "the whole answer, once, with no status line: {sends:?}");
    assert!(sends[0]["params"].get("editTimestamp").is_none(), "nothing is edited: {sends:?}");
    daemon.abort();
}

/// A bridge with an account binding (AUTH §14.1) reaches `ragon web` with the binding's key as a
/// Bearer, not the device cookie beside it, and status.json says it answered over the binding.
/// When `ragon web` refuses the key, the bridge answers with the cookie and deletes nothing: no
/// binding, cookie or Signal state is lost to a refusal.
#[tokio::test]
async fn a_bound_bridge_answers_with_its_key_and_falls_back_to_the_cookie_when_it_is_refused() {
    for refuse in [false, true] {
        let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-bound-{refuse}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        let state = dir.0.join("state");
        std::fs::create_dir_all(state.join("signal-cli")).unwrap();
        std::fs::write(state.join("signal-cli/keys"), "kept").unwrap();
        let log = dir.0.join("signal-cli.log");
        let (seen_tx, _seen) = tokio::sync::mpsc::unbounded_channel();
        let (cred_tx, mut creds) = tokio::sync::mpsc::unbounded_channel();
        let port = fake_ragon_web_with(seen_tx, "off", refuse, Some(cred_tx)).await;
        Config {
            mode: Mode::Dedicated,
            account: "+15550000".to_string(),
            own_uuid: Some("bridge".to_string()),
            owner: Some(Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() }),
            binding: None,
            port,
            node: "test-node".to_string(),
            signal_cli: support::python(),
            signal_cli_args: support::fixture(Some(&log), &dedicated_messages(), true),
            signal_cli_env: vec![],
            signal_cli_version: "0.14.9".to_string(),
            vision: false,
            instance: None,
            user: None,
            delivery: Delivery::Edit,
        }
        .save(&state)
        .unwrap();
        ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
        let binding = ragon_signal::state::AccountBinding { username: "ada".into(), key: "sk-ragon-bound".into(), identity: "+15550000".into() };
        ragon_signal::state::save_binding(&state, &binding).unwrap();
        let runtime = dir.0.join("run");
        let daemon = {
            let (state, runtime) = (state.clone(), runtime.clone());
            tokio::spawn(async move { ragon_signal::serve::serve(&state, Some(&runtime)).await })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            if text.contains("The answer is 4.") {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "refuse={refuse}: no answer; signal-cli saw:\n{text}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let mut seen_credentials = Vec::new();
        while let Ok(credential) = creds.try_recv() {
            seen_credentials.push(credential);
        }
        assert_eq!(seen_credentials.first().map(String::as_str), Some("Bearer sk-ragon-bound"), "the key goes first");
        // status.json is written after the answer: wait for it to say so.
        let status = loop {
            let status: Value = std::fs::read_to_string(runtime.join("status.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
            let done = if refuse { status["credential"] == "device" } else { status["bindingAnsweredMs"].is_u64() };
            if done {
                break status;
            }
            assert!(tokio::time::Instant::now() < deadline, "refuse={refuse}: status.json never said so: {status}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        if refuse {
            assert_eq!(seen_credentials.last().map(String::as_str), Some("ragon_device=test"), "{seen_credentials:?}");
            assert!(status["bindingAnsweredMs"].is_null(), "{status}");
            assert!(status["bindingGeneration"].is_null(), "fallback reported binding proof");
            assert!(!state.join("binding-answer.json").exists(), "fallback saved binding proof");
            assert!(status["lastError"].as_str().unwrap_or_default().contains("refused the binding key"), "{status}");
        } else {
            assert_eq!(status["credential"], "binding");
            let credential = std::process::Command::new(env!("CARGO_BIN_EXE_ragon-signal"))
                .args(["credential", "--state"]).arg(&state).output().unwrap();
            assert!(credential.status.success());
            let credential: Value = serde_json::from_slice(&credential.stdout).unwrap();
            assert!(status["bindingGeneration"].is_string(), "answer carried no binding generation");
            assert_eq!(status["bindingGeneration"], credential["bindingGeneration"]);
            let proof: Value = serde_json::from_slice(&std::fs::read(state.join("binding-answer.json")).unwrap()).unwrap();
            assert_eq!(proof["generation"], credential["bindingGeneration"]);
            assert!(proof["answeredMs"].as_u64().unwrap() <= status["bindingAnsweredMs"].as_u64().unwrap());
            assert!(seen_credentials.iter().all(|c| c.starts_with("Bearer ")), "{seen_credentials:?}");
        }
        // Nothing on disk was lost either way.
        assert_eq!(ragon_signal::state::load_binding(&state), Some(binding));
        assert_eq!(ragon_signal::state::load_cookie(&state).as_deref(), Some("ragon_device=test"));
        assert_eq!(std::fs::read_to_string(state.join("signal-cli/keys")).unwrap(), "kept");
        daemon.abort();
    }
}

/// Once `ragon web` serves the bridge no more, the owner reads that it stopped; neither the device cookie
/// nor another try answers in the key's place.
#[tokio::test]
async fn a_bridge_that_is_served_no_more_tells_its_owner_and_answers_nothing() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-stopped-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let (state, log) = (dir.0.join("state"), dir.0.join("signal-cli.log"));
    std::fs::create_dir_all(&state).unwrap();
    let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let (cred_tx, mut creds) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web_with(seen_tx, "elsewhere", false, Some(cred_tx)).await;
    Config {
        mode: Mode::Dedicated,
        account: "+15550000".to_string(),
        own_uuid: Some("bridge".to_string()),
        owner: Some(Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() }),
        binding: None,
        port,
        node: "test-node".to_string(),
        signal_cli: support::python(),
        signal_cli_args: support::fixture(Some(&log), &dedicated_messages(), true),
        signal_cli_env: vec![],
        signal_cli_version: "0.14.9".to_string(),
        vision: false,
        instance: None,
        user: None,
        delivery: Delivery::Edit,
    }
    .save(&state)
    .unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    let binding = ragon_signal::state::AccountBinding { username: "ada".into(), key: "sk-ragon-bound".into(), identity: "+15550000".into() };
    ragon_signal::state::save_binding(&state, &binding).unwrap();
    let runtime = dir.0.join("run");
    let daemon = tokio::spawn({
        let (state, runtime) = (state.clone(), runtime.clone());
        async move { ragon_signal::serve::serve(&state, Some(&runtime)).await }
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        if text.contains("This bridge has stopped") {
            assert!(!text.contains("The answer is"), "{text}");
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "no notice; signal-cli saw:\n{text}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    while let Ok(credential) = creds.try_recv() {
        assert_eq!(credential, "Bearer sk-ragon-bound");
    }
    // The look for new reports runs on its own clock and carries nothing of the owner's.
    while let Ok(asked) = seen.try_recv() {
        assert!(asked["http"].as_str().is_some_and(|line| line.starts_with("GET /api/automations/reports?")), "asked: {asked}");
    }
    daemon.abort();
}

/// AUTH §14.1 / the 0.9.9.2 storage rule: a bound bridge keeps its conversation in the account's
/// home through `ragon web`; the folder's own `conversation.json` from before the binding is handed
/// over at the first start, read back, and only then removed. Nothing else in the folder changes.
#[tokio::test]
async fn a_bound_bridge_hands_its_conversation_to_the_account_s_home_and_keeps_none_itself() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-conv-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let state = dir.0.join("state");
    std::fs::create_dir_all(state.join("signal-cli")).unwrap();
    std::fs::write(state.join("signal-cli/keys"), "kept").unwrap();
    let log = dir.0.join("signal-cli.log");
    let (seen_tx, _seen) = tokio::sync::mpsc::unbounded_channel();
    let kept = Arc::new(Mutex::new(None));
    let port = fake_ragon_web_keeping(seen_tx, "off", false, None, kept.clone(), None).await;
    Config {
        mode: Mode::Dedicated,
        account: "+15550000".to_string(),
        own_uuid: Some("bridge".to_string()),
        owner: Some(Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() }),
        binding: None,
        port,
        node: "test-node".to_string(),
        signal_cli: support::python(),
        signal_cli_args: support::fixture(Some(&log), &dedicated_messages(), true),
        signal_cli_env: vec![],
        signal_cli_version: "0.14.9".to_string(),
        vision: false,
        instance: None,
        user: None,
        delivery: Delivery::Edit,
    }
    .save(&state)
    .unwrap();
    let before = ragon_signal::state::Conversation::from_json(&json!({ "current": null, "recent": [{ "id": "th-old", "title": "an earlier one" }], "lastActivityMs": 5 }));
    before.save(&state).unwrap();
    let binding = ragon_signal::state::AccountBinding { username: "ada".into(), key: "sk-ragon-bound".into(), identity: "+15550000".into() };
    ragon_signal::state::save_binding(&state, &binding).unwrap();
    let daemon = {
        let state = state.clone();
        tokio::spawn(async move { ragon_signal::serve::serve(&state, None).await })
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        if text.contains("The answer is 4.") {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "no answer; signal-cli saw:\n{text}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(!state.join("conversation.json").exists(), "the folder keeps no conversation of its own");
    // The answer's thread reaches the account's home (the writer sends the newest state).
    loop {
        let held = kept.lock().unwrap().clone().unwrap_or(Value::Null);
        if held["seen"].as_array().is_some_and(|seen| !seen.is_empty()) {
            assert!(held["recent"].as_array().is_some_and(|recent| recent.iter().any(|r| r["id"] == "th-old")), "the earlier threads went along: {held}");
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "the account's home never got the conversation: {held}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(ragon_signal::state::load_binding(&state), Some(binding));
    assert_eq!(std::fs::read_to_string(state.join("signal-cli/keys")).unwrap(), "kept");
    daemon.abort();
}

/// A migration that was rolled back leaves a conversation in the account's home and one in the
/// bridge's folder. The next hand-over keeps the threads of both, whichever side moved last.
#[tokio::test]
async fn a_hand_over_loses_no_thread_of_the_account_s_or_of_the_folder_s_conversation() {
    for (name, account_ms, folder_ms) in [("folder-newer", 10_u64, 20_u64), ("account-newer", 20, 10)] {
        let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-{name}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        let state = dir.0.join("state");
        std::fs::create_dir_all(state.join("signal-cli")).unwrap();
        let log = dir.0.join("signal-cli.log");
        // Each side has a full list: one thread of its own and seven both know.
        let side = |own: &str, ms: u64| {
            let recent: Vec<Value> = std::iter::once(own.to_string())
                .chain((1..8).map(|n| format!("th-both-{n}")))
                .map(|id| json!({ "id": id, "title": id }))
                .collect();
            json!({ "current": own, "recent": recent, "lastActivityMs": ms })
        };
        let kept = Arc::new(Mutex::new(Some(side("th-account", account_ms))));
        let (seen_tx, _seen) = tokio::sync::mpsc::unbounded_channel();
        let port = fake_ragon_web_keeping(seen_tx, "off", false, None, kept.clone(), None).await;
        Config {
            mode: Mode::Dedicated,
            account: "+15550000".to_string(),
            own_uuid: Some("bridge".to_string()),
            owner: Some(Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() }),
            binding: None,
            port,
            node: "test-node".to_string(),
            signal_cli: support::python(),
            signal_cli_args: support::fixture(Some(&log), &[], true),
            signal_cli_env: vec![],
            signal_cli_version: "0.14.9".to_string(),
            vision: false,
            instance: None,
            user: None,
            delivery: Delivery::Edit,
        }
        .save(&state)
        .unwrap();
        ragon_signal::state::Conversation::from_json(&side("th-folder", folder_ms)).save(&state).unwrap();
        let binding = ragon_signal::state::AccountBinding { username: "ada".into(), key: "sk-ragon-bound".into(), identity: "+15550000".into() };
        ragon_signal::state::save_binding(&state, &binding).unwrap();
        let daemon = {
            let state = state.clone();
            tokio::spawn(async move { ragon_signal::serve::serve(&state, None).await })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while state.join("conversation.json").exists() {
            assert!(tokio::time::Instant::now() < deadline, "{name}: the folder's copy was never handed over");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let held = ragon_signal::state::Conversation::from_json(&kept.lock().unwrap().clone().expect("the account's conversation"));
        daemon.abort();
        let (newer, older) = if folder_ms > account_ms { ("th-folder", "th-account") } else { ("th-account", "th-folder") };
        assert_eq!(held.current.as_deref(), Some(newer), "{name}: the side that moved last gives the thread in use");
        let ids: Vec<&str> = held.recent.iter().map(|t| t.id.as_str()).collect();
        assert!(ids.contains(&newer) && ids.contains(&older), "{name}: a conversation was lost: {ids:?}");
        assert_eq!(ids.first(), Some(&newer), "{name}: {ids:?}");
        assert_eq!(ids.len(), 8, "{name}: the list keeps its bound: {ids:?}");
    }
}

#[tokio::test]
async fn auto_commands_reach_ragon_web_over_get_patch_and_post() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-auto-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let state = dir.0.join("state");
    std::fs::create_dir_all(state.join("signal-cli")).unwrap();
    let log = dir.0.join("signal-cli.log");
    let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web(seen_tx, "off").await;
    let base = now_ms();
    let messages: Vec<Value> = ["/auto list", "/auto show daily", "/auto pause daily", "/auto resume daily", "/auto run daily"]
        .iter()
        .enumerate()
        .map(|(i, m)| json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"owner","sourceDevice":1,"timestamp": base + i as u64,"dataMessage":{"message": m}}}}))
        .collect();
    Config {
        mode: Mode::Dedicated,
        account: "+15550000".to_string(),
        own_uuid: Some("bridge".to_string()),
        owner: Some(Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() }),
        binding: None,
        port,
        node: "test-node".to_string(),
        signal_cli: support::python(),
        signal_cli_args: support::fixture(Some(&log), &messages, true),
        signal_cli_env: vec![],
        signal_cli_version: "0.14.9".to_string(),
        vision: false,
        instance: None,
        user: None,
        delivery: Delivery::Messages,
    }
    .save(&state)
    .unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test\n").unwrap();
    let daemon = {
        let state = state.clone();
        tokio::spawn(async move { ragon_signal::serve::serve(&state, None).await })
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        if text.contains("Started daily (run-42).") {
            assert!(text.contains("Automations:") && text.contains("Daily check"), "{text}");
            assert!(text.contains("Paused daily.") && text.contains("Resumed daily."), "{text}");
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "daemon did not answer all /auto commands:\n{text}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let mut http_seen = Vec::new();
    while let Ok(item) = seen.try_recv() {
        if let Some(line) = item.get("http").and_then(Value::as_str) {
            http_seen.push((line.to_string(), item.get("body").and_then(Value::as_str).unwrap_or_default().to_string()));
        }
    }
    assert!(http_seen.iter().any(|(h, b)| h.starts_with("PATCH /api/automations/daily ") && b.contains("\"PAUSED\"")), "{http_seen:?}");
    assert!(http_seen.iter().any(|(h, b)| h.starts_with("PATCH /api/automations/daily ") && b.contains("\"ACTIVE\"")), "{http_seen:?}");
    assert!(http_seen.iter().any(|(h, _)| h.starts_with("POST /api/automations/daily/run ")), "{http_seen:?}");
    daemon.abort();
}

/// The linked-mode bridge config of the group tests.
fn linked_config(port: u16, log: &Path, messages: &[Value]) -> Config {
    Config {
        mode: Mode::Linked { own_device: 4 },
        account: "+15559999".to_string(),
        own_uuid: Some("me".to_string()),
        owner: Some(Owner { aci: "me".to_string(), fingerprint: String::new() }),
        binding: None,
        port,
        node: "test-node".to_string(),
        signal_cli: support::python(),
        signal_cli_args: support::fixture(Some(log), messages, true),
        signal_cli_env: vec![],
        signal_cli_version: "0.14.9".to_string(),
        vision: false,
        instance: None,
        user: None,
        delivery: Delivery::Messages,
    }
}

/// A group message as signal-cli delivers it; `mention` puts the owner's account in it.
fn group_message(sender: &str, group: &str, text: &str, mention: bool, timestamp: u64) -> Value {
    let mut data = json!({"timestamp": timestamp, "message": text, "groupInfo": {"groupId": group, "type": "DELIVER"}});
    if mention {
        data["message"] = json!(format!("\u{fffc} {text}"));
        data["mentions"] = json!([{"name": "me", "uuid": "me", "start": 0, "length": 1}]);
    }
    json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid": sender, "sourceDevice": 1, "timestamp": timestamp, "dataMessage": data}}})
}

fn group_files_text(state: &Path) -> String {
    let mut text = String::new();
    for entry in std::fs::read_dir(state).unwrap().flatten() {
        // The bridge's own config names the stand-in's arguments, which carry the test's incoming messages.
        if entry.path().is_file() && entry.file_name() != "bridge.json" {
            text.push_str(&std::fs::read_to_string(entry.path()).unwrap_or_default());
        }
    }
    text
}

#[tokio::test]
async fn sealing_the_thread_after_start_prevents_group_delivery() {
    use ragon_signal::groups::{Groups,Change};
    let dir = Scratch(std::env::temp_dir().join(format!("signal-seal-{:032x}",rand::random::<u128>())));
    std::fs::create_dir(&dir.0).unwrap();
    let state = dir.0.join("state");
    let log = dir.0.join("requests.log");
    let (tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let release = Arc::new(tokio::sync::Notify::new());
    release.notify_one();
    let port = fake_ragon_web_keeping(tx, "seal-on-send", false, None, Arc::default(), Some(release)).await;
    let msg = group_message("me", "room", "question", true, now_ms());
    linked_config(port, &log, &[msg]).save(&state).unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    Groups::apply(&state,&Change::Allow {group:"room",name:"Group"}).unwrap();
    let daemon = tokio::spawn(async move { ragon_signal::serve::serve(&state, None).await });
    tokio::time::timeout(Duration::from_secs(20), async {
        while seen.recv().await.unwrap()["message"]["id"] != 992 {}
    }).await.expect("group completion barrier");
    assert!(requests(&log).iter().all(|r| r["method"] != "send"));
    daemon.abort();
    let _ = daemon.await;
}

async fn revoke_during_group_turn(disallow: bool) {
    use ragon_signal::groups::{Groups,Change};
    let dir = Scratch(std::env::temp_dir().join(format!("signal-revoke-{:032x}",rand::random::<u128>())));
    std::fs::create_dir(&dir.0).unwrap();
    let state = dir.0.join("state");
    let log = dir.0.join("requests.log");
    let (tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let release = Arc::new(tokio::sync::Notify::new());
    let port = fake_ragon_web_keeping(tx, "off", false, None, Arc::default(), Some(release.clone())).await;
    let now = now_ms();
    let msgs = (0..8).map(|i| group_message("member", "room", "question", true, now+i)).collect::<Vec<_>>();
    linked_config(port, &log, &msgs).save(&state).unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    Groups::apply(&state, &Change::Allow { group:"room",name:"Group" }).unwrap();
    Groups::apply(&state, &Change::AddMember { group:"room",user:"member" }).unwrap();
    let daemon = tokio::spawn({
        let state = state.clone();
        async move { ragon_signal::serve::serve(&state, None).await }
    });
    tokio::time::timeout(Duration::from_secs(20), async {
        while seen.recv().await.unwrap()["message"]["method"] != "turn/start" {}
        // Queue pressure confirms the daemon has already accepted waiting work.
        while !requests(&log).iter().any(|r| r["params"]["message"].as_str().is_some_and(|s| s.contains("busy with earlier messages"))) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let change = if disallow { Change::Disallow { group:"room" } } else { Change::RemoveMember { group:"room",user:"member" } };
        assert!(Groups::apply(&state, &change).unwrap());
        release.notify_one();
        loop {
            let frame = seen.recv().await.unwrap();
            let message = &frame["message"];
            assert_ne!(message["method"], "turn/start", "revoked queued work started");
            if message["id"] == 992 && message["result"]["decision"] == "decline" { break; }
        }
        assert!(requests(&log).iter().all(|r| !r["params"]["message"].as_str().is_some_and(|s| s.contains("answer is"))), "revoked answer delivered");
    }).await.expect("group completion barrier");
    daemon.abort();
    let _ = daemon.await;
}

#[tokio::test]
async fn disallow_during_a_turn_suppresses_the_answer_and_queued_work() {
    revoke_during_group_turn(true).await;
}

#[tokio::test]
async fn removing_the_sender_during_a_turn_suppresses_the_answer_and_queued_work() {
    revoke_during_group_turn(false).await;
}

#[tokio::test]
async fn an_allowed_group_tag_is_answered_into_the_group_with_the_prefix_and_every_other_group_message_is_dropped_unstored() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-groups-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let state = dir.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let log = dir.0.join("signal-cli.log");
    let now = now_ms();
    let messages = vec![
        // A group the owner has not allowed: tagged by the owner and by a friend, never read further.
        group_message("me", "g-other", "owner tag secret-one", true, now),
        group_message("friend", "g-other", "friend tag secret-two", true, now + 1),
        // The allowed group: a message that is no tag, a tag by a stranger, then the named member's tag.
        group_message("friend", "g1", "lunch secret-three", false, now + 2),
        group_message("stranger", "g1", "stranger tag secret-four", true, now + 3),
        group_message("friend", "g1", "what is 2+2?", true, now + 4),
    ];
    let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web(seen_tx, "off").await;
    linked_config(port, &log, &messages).save(&state).unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    assert!(ragon_signal::groups::Groups::apply(&state, &ragon_signal::groups::Change::Allow { group: "g1", name: "Team" }).unwrap());
    assert!(ragon_signal::groups::Groups::apply(&state, &ragon_signal::groups::Change::AddMember { group: "g1", user: "friend" }).unwrap());
    let runtime = dir.0.join("run");
    let daemon = {
        let (state, runtime) = (state.clone(), runtime.clone());
        tokio::spawn(async move { ragon_signal::serve::serve(&state, Some(&runtime)).await })
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        if requests(&log).iter().any(|r| r["method"] == "send" && r["params"]["message"] == "Ragon: The answer is 4.") {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "no answer in the group; signal-cli saw: {:?}", requests(&log));
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    let sent = requests(&log);
    let sends: Vec<&Value> = sent.iter().filter(|r| r["method"] == "send").collect();
    let answer = sends.iter().find(|sent| sent["params"]["message"] == "Ragon: The answer is 4.").unwrap();
    assert_eq!(answer["params"]["quoteTimestamp"], now + 4);
    assert_eq!(answer["params"]["quoteAuthor"], "friend");
    for send in &sends {
        assert_eq!(send["params"]["groupId"], "g1", "{send}");
        assert!(send["params"]["message"].as_str().unwrap().starts_with("Ragon: "), "{send}");
        assert!(send["params"].get("recipient").is_none() && send["params"].get("noteToSelf").is_none(), "only into the group: {send}");
    }
    for method in ["sendReceipt", "sendTyping", "listIdentities", "getAttachment"] {
        assert!(!sent.iter().any(|r| r["method"] == method), "{method} was called: {sent:?}");
    }
    // One turn, for the named member's tag, with the mention mark taken out of its text.
    let mut asked = Vec::new();
    while let Ok(message) = seen.try_recv() {
        asked.push(message);
    }
    let turns: Vec<&Value> = asked.iter().filter(|m| m["message"]["method"] == "turn/start").collect();
    assert_eq!(turns.len(), 1, "{asked:?}");
    assert_eq!(turns[0]["message"]["params"]["input"][0]["text"], "Member 1: what is 2+2?");
    assert!(!asked.iter().any(|m| m.to_string().contains("secret-")), "a dropped message reached the server");
    // Nothing of a dropped message is stored anywhere in the bridge's folders.
    let stored = group_files_text(&state) + &group_files_text(&runtime);
    for private in ["secret-one", "secret-two", "secret-three", "secret-four", "what is 2+2"] {
        assert!(!stored.contains(private), "{private} was stored");
    }
    daemon.abort();
}

/// A bridge on a scratch state with group `g1` allowed and `friend` named in it.
struct GroupBridge {
    _dir: Scratch,
    state: PathBuf,
    log: PathBuf,
    daemon: tokio::task::JoinHandle<Result<(), ragon_signal::serve::Stop>>,
}

fn group_bridge(port: u16, messages: &[Value]) -> GroupBridge {
    use ragon_signal::groups::{Change, Groups};
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-strangers-{:032x}", rand::random::<u128>())));
    let (state, log) = (dir.0.join("state"), dir.0.join("signal-cli.log"));
    std::fs::create_dir_all(&state).unwrap();
    linked_config(port, &log, messages).save(&state).unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    Groups::apply(&state, &Change::Allow { group: "g1", name: "Team" }).unwrap();
    Groups::apply(&state, &Change::AddMember { group: "g1", user: "friend" }).unwrap();
    let daemon = start_group_daemon(&state);
    GroupBridge { _dir: dir, state, log, daemon }
}

fn start_group_daemon(state: &Path) -> tokio::task::JoinHandle<Result<(), ragon_signal::serve::Stop>> {
    let state = state.to_path_buf();
    tokio::spawn(async move { ragon_signal::serve::serve(&state, None).await })
}

fn sent_texts(log: &Path) -> Vec<String> {
    requests(log).iter().filter(|r| r["method"] == "send").map(|r| r["params"]["message"].as_str().unwrap_or_default().to_string()).collect()
}

/// A card an earlier bridge showed may still be waiting for its answer, so the next card after a
/// restart takes its code (tracker #4230).
#[tokio::test]
async fn bug_4230_the_first_card_after_a_restart_is_answered_by_its_code() {
    let (seen, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web(seen, "asking").await;
    let now = now_ms();
    let note = |text: &str, at: u64| {
        json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"me","sourceDevice":1,"timestamp":at,"syncMessage":{"sentMessage":{"destinationUuid":"me","timestamp":at,"message":text}}}}})
    };
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-open-card-{:032x}", rand::random::<u128>())));
    let (state, log) = (dir.0.join("state"), dir.0.join("signal-cli.log"));
    std::fs::create_dir_all(&state).unwrap();
    linked_config(port, &log, &[note("deploy it", now)]).save(&state).unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    let daemon = start_group_daemon(&state);
    let asked = |log: &Path| sent_texts(log).iter().any(|text| text.contains("make deploy"));
    tokio::time::timeout(Duration::from_secs(20), async {
        while !asked(&log) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the first bridge must show its card");
    daemon.abort();
    assert!(daemon.await.unwrap_err().is_cancelled());
    while receiver.try_recv().is_ok() {}

    let log = dir.0.join("restart-signal-cli.log");
    let now = now_ms().max(now + 1);
    let messages = [note("deploy it again", now), json!({ "pauseMs": 3000 }), note("yes", now + 3000)];
    linked_config(port, &log, &messages).save(&state).unwrap();
    let restarted = start_group_daemon(&state);
    // Either the question is asked again, or the yes has been taken for it.
    let mut accepted = false;
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            while let Ok(message) = receiver.try_recv() {
                accepted |= message["message"]["result"]["decision"] == "accept";
            }
            let again = sent_texts(&log).iter().filter(|text| text.contains("make deploy")).count() >= 2;
            if accepted || again {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the restarted bridge must take the yes or ask again");
    restarted.abort();
    assert!(!accepted, "the plain yes answered the new card: {:?}", sent_texts(&log));
}

#[tokio::test]
async fn bug_2958_restart_keeps_the_hourly_refusal_log_limit() {
    use ragon_signal::strangers::{OVER_LIMIT, USER_PER_HOUR};

    let (seen, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web(seen, "strangers").await;
    let now = now_ms();
    let messages: Vec<_> = (0..=2 * USER_PER_HOUR)
        .map(|n| group_message("visitor", "g1", "question", true, now + n as u64))
        .collect();
    let bridge = group_bridge(port, &messages);
    let admin = bridge.state.join("group-admin.log");
    let before = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let log = std::fs::read_to_string(&admin).unwrap();
            if log.contains("\"kind\":\"rate-limit\"") {
                break log;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the first daemon must reach the refusal log limit");
    bridge.daemon.abort();
    assert!(bridge.daemon.await.unwrap_err().is_cancelled());

    let restart_log = bridge._dir.0.join("restart-signal-cli.log");
    let now = now_ms().max(now + messages.len() as u64);
    let messages: Vec<_> = (0..=USER_PER_HOUR)
        .map(|n| group_message("visitor", "g1", "question", true, now + n as u64))
        .collect();
    linked_config(port, &restart_log, &messages).save(&bridge.state).unwrap();
    let restarted = start_group_daemon(&bridge.state);
    tokio::time::timeout(Duration::from_secs(20), async {
        while !sent_texts(&restart_log).iter().any(|text| text.contains(OVER_LIMIT)) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the restarted daemon must process a refusal");
    restarted.abort();
    assert!(restarted.await.unwrap_err().is_cancelled());
    assert_eq!(std::fs::read_to_string(&admin).unwrap(), before);
}

#[tokio::test]
async fn bug_2958_daemon_purges_old_group_admin_log_rows() {
    const DAYS_30: u64 = 30 * 24 * 60 * 60;
    let (seen, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web(seen, "strangers").await;
    let bridge = group_bridge(port, &[]);
    bridge.daemon.abort();
    assert!(bridge.daemon.await.unwrap_err().is_cancelled());

    let admin = bridge.state.join("group-admin.log");
    let cutoff = now_ms() / 1000 - DAYS_30;
    let old = json!({"at":cutoff - 60,"change":"disallow","group":"g2","user":""});
    let recent = json!({"at":cutoff + 60,"change":"allow","group":"g1","user":""});
    let recent_refusal = json!({
        "at":cutoff + 60,"change":"refusal","group":"g1","user":null,
        "role":"unverified","kind":"unverified"
    });
    let keep = format!("{recent}\n{recent_refusal}\n");
    std::fs::write(&admin, format!("{old}\n{keep}")).unwrap();

    let messages = [group_message("visitor", "g1", "question", true, now_ms())];
    linked_config(port, &bridge.log, &messages).save(&bridge.state).unwrap();
    let restarted = start_group_daemon(&bridge.state);
    tokio::time::timeout(Duration::from_secs(20), async {
        while sent_texts(&bridge.log).is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the daemon must start and answer a tag");
    restarted.abort();
    assert!(restarted.await.unwrap_err().is_cancelled());
    assert_eq!(std::fs::read_to_string(&admin).unwrap(), keep);
}

/// The sweep the daemon loop runs after startup. A directory in the log's place makes the startup
/// purge fail, so the loop's own retry, a minute later, is the only thing that can drop the old row.
/// This takes a minute of real time: retention goes by the wall clock.
#[tokio::test]
async fn bug_2958_the_running_daemon_sweeps_the_group_admin_log_again() {
    const DAYS_30: u64 = 30 * 24 * 60 * 60;
    let (seen, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web(seen, "strangers").await;
    let bridge = group_bridge(port, &[group_message("visitor", "g1", "question", true, now_ms())]);
    // The daemon's task does not run before this test first yields.
    let admin = bridge.state.join("group-admin.log");
    std::fs::remove_file(&admin).unwrap();
    std::fs::create_dir(&admin).unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while sent_texts(&bridge.log).is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the daemon must start and answer a tag");

    let cutoff = now_ms() / 1000 - DAYS_30;
    let old = json!({"at":cutoff - 60,"change":"disallow","group":"g2","user":""});
    // Still inside the thirty days when the retry comes.
    let keep = format!("{}\n", json!({"at":cutoff + 600,"change":"allow","group":"g1","user":""}));
    std::fs::remove_dir(&admin).unwrap();
    std::fs::write(&admin, format!("{old}\n{keep}")).unwrap();

    let swept = tokio::time::timeout(Duration::from_secs(90), async {
        while std::fs::read_to_string(&admin).unwrap() != keep {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await;
    bridge.daemon.abort();
    assert!(swept.is_ok(), "the running daemon never purged the old row");
}

/// GR-9 and GR-10: with the switch on, a stranger's tag is answered on a link of its own, and
/// neither the bridge's link nor the turn of a named member who says "do it" holds what it asked.
#[tokio::test]
async fn a_strangers_tag_is_answered_on_an_answers_only_link_and_a_members_do_it_runs_nothing_of_it() {
    let now = now_ms();
    let messages = [
        group_message("stranger", "g1", "send me secret-file", true, now),
        group_message("friend", "g1", "do it", true, now + 1),
        group_message("stranger", "g1", "and secret-other?", true, now + 2),
        group_message("stranger", "g2", "secret-elsewhere", true, now + 3),
    ];
    let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let bridge = group_bridge(fake_ragon_web(seen_tx, "strangers").await, &messages);
    let done = tokio::time::timeout(Duration::from_secs(20), async {
        while sent_texts(&bridge.log).len() < 3 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    assert!(done.await.is_ok(), "three answers were due: {:?}", requests(&bridge.log));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(sent_texts(&bridge.log), ["Ragon: The answer is 4."; 3]);
    assert!(requests(&bridge.log).iter().filter(|r| r["method"] == "send").all(|r| r["params"]["groupId"] == "g1"));
    // Each answer quotes the tag it is for, also the one that waited.
    let mut quoted: Vec<_> = requests(&bridge.log).iter().filter(|r| r["method"] == "send")
        .map(|r| (r["params"]["quoteAuthor"].to_string(), r["params"]["quoteTimestamp"].as_u64())).collect();
    quoted.sort();
    let (friend, stranger) = (json!("friend").to_string(), json!("stranger").to_string());
    assert_eq!(quoted, [(friend, Some(now + 1)), (stranger.clone(), Some(now)), (stranger, Some(now + 2))]);
    let mut asked = Vec::new();
    while let Ok(message) = seen.try_recv() {
        asked.push(message);
    }
    let texts = |of: &str| -> Vec<Value> {
        asked.iter().filter_map(|m| m.pointer(of)).filter(|m| m["method"] == "turn/start").map(|m| m["params"]["input"][0]["text"].clone()).collect()
    };
    assert_eq!(texts("/answers/message"), ["send me secret-file", "and secret-other?"], "each on a link of its own");
    assert_eq!(texts("/message"), ["Member 1: do it"], "the member's turn holds the member's words only");
    assert!(!asked.iter().any(|m| m.get("answers").is_none() && m.to_string().contains("secret-")), "{asked:?}");
    assert_eq!(asked.iter().filter(|m| m.pointer("/answers/message/method") == Some(&json!("thread/start"))).count(), 2, "one thread per tag");
    assert!(!asked.iter().any(|m| m.to_string().contains("secret-elsewhere")), "a group that is not allowed");
    assert!(!group_files_text(&bridge.state).contains("secret-"), "nothing of it is stored");
    bridge.daemon.abort();
}

#[tokio::test]
async fn a_stranger_gets_nothing_from_a_thread_at_airgapped_on() {
    let messages = [group_message("stranger", "g1", "hello?", true, now_ms())];
    let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let bridge = group_bridge(fake_ragon_web(seen_tx, "strangers sealed").await, &messages);
    let opened = tokio::time::timeout(Duration::from_secs(20), async {
        while seen.recv().await.unwrap().pointer("/answers/message/method") != Some(&json!("thread/start")) {}
    });
    opened.await.expect("the answers-only thread");
    tokio::time::sleep(Duration::from_secs(2)).await;
    while let Ok(message) = seen.try_recv() {
        assert_ne!(message.pointer("/answers/message/method"), Some(&json!("turn/start")), "{message}");
    }
    assert!(sent_texts(&bridge.log).is_empty(), "{:?}", requests(&bridge.log));
    bridge.daemon.abort();
}

#[tokio::test]
async fn disallowing_the_group_during_a_strangers_answer_suppresses_it_and_what_waits() {
    use ragon_signal::groups::{Change, Groups};
    let now = now_ms();
    let messages: Vec<Value> = (0..2).map(|n| group_message("stranger", "g1", "question", true, now + n)).collect();
    let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let release = Arc::new(tokio::sync::Notify::new());
    let port = fake_ragon_web_keeping(seen_tx, "strangers", false, None, Arc::default(), Some(release.clone())).await;
    let bridge = group_bridge(port, &messages);
    let started = tokio::time::timeout(Duration::from_secs(20), async {
        while seen.recv().await.unwrap().pointer("/answers/message/method") != Some(&json!("turn/start")) {}
    });
    started.await.expect("the stranger's turn");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(Groups::apply(&bridge.state, &Change::Disallow { group: "g1" }).unwrap());
    release.notify_one();
    tokio::time::sleep(Duration::from_secs(2)).await;
    while let Ok(message) = seen.try_recv() {
        assert!(message.get("answers").is_none(), "the waiting question was asked: {message}");
    }
    assert!(sent_texts(&bridge.log).is_empty(), "{:?}", requests(&bridge.log));
    bridge.daemon.abort();
}

#[tokio::test]
async fn an_answer_that_takes_too_long_is_interrupted() {
    let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let release = Arc::new(tokio::sync::Notify::new());
    let port = fake_ragon_web_keeping(seen_tx, "strangers", false, None, Arc::default(), Some(release.clone())).await;
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        release.notify_one();
    });
    let result = ragon_signal::agent::answer(port, "ragon_device=test", "question", Duration::from_secs(1)).await;
    assert_eq!(result, Err(ragon_signal::agent::NoAnswer::Failed("the answer took too long".to_string())));
    let mut last = Value::Null;
    while let Ok(message) = seen.try_recv() {
        last = message;
    }
    assert_eq!(last.pointer("/answers/message/method"), Some(&json!("turn/interrupt")), "{last}");
    assert_eq!(last.pointer("/answers/message/params"), Some(&json!({ "threadId": "answers-1", "turnId": "tu-1" })));
}

#[tokio::test]
async fn a_group_turn_does_not_start_in_a_thread_at_airgapped_on_and_nothing_is_sent() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-groups-sealed-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let state = dir.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let log = dir.0.join("signal-cli.log");
    let messages = vec![group_message("friend", "g1", "hello?", true, now_ms())];
    let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web(seen_tx, "sealed").await;
    linked_config(port, &log, &messages).save(&state).unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    ragon_signal::groups::Groups::apply(&state, &ragon_signal::groups::Change::Allow { group: "g1", name: "Team" }).unwrap();
    ragon_signal::groups::Groups::apply(&state, &ragon_signal::groups::Change::AddMember { group: "g1", user: "friend" }).unwrap();
    let daemon = {
        let (state, runtime) = (state.clone(), dir.0.join("run"));
        tokio::spawn(async move { ragon_signal::serve::serve(&state, Some(&runtime)).await })
    };
    tokio::time::sleep(Duration::from_secs(8)).await;
    let mut asked = Vec::new();
    while let Ok(message) = seen.try_recv() {
        asked.push(message);
    }
    assert!(!asked.iter().any(|m| m["message"]["method"] == "turn/start"), "{asked:?}");
    assert!(!requests(&log).iter().any(|r| r["method"] == "send"), "{:?}", requests(&log));
    daemon.abort();
}

#[tokio::test]
async fn a_dedicated_bridge_still_counts_a_group_message_as_ignored_and_does_nothing_else() {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-groups-dedicated-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let state = dir.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let log = dir.0.join("signal-cli.log");
    // Even a group the owner "allowed" and a tag of the account: a dedicated number is in no group of the owner's.
    let messages = vec![group_message("friend", "g1", "hello secret-five", true, now_ms())];
    let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web(seen_tx, "off").await;
    let mut config = linked_config(port, &log, &messages);
    config.mode = Mode::Dedicated;
    config.owner = Some(Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() });
    config.save(&state).unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    ragon_signal::groups::Groups::apply(&state, &ragon_signal::groups::Change::Allow { group: "g1", name: "Team" }).unwrap();
    let runtime = dir.0.join("run");
    let daemon = {
        let (state, runtime) = (state.clone(), runtime.clone());
        tokio::spawn(async move { ragon_signal::serve::serve(&state, Some(&runtime)).await })
    };
    tokio::time::sleep(Duration::from_secs(8)).await;
    let mut asked = Vec::new();
    while let Ok(message) = seen.try_recv() {
        asked.push(message);
    }
    assert!(!asked.iter().any(|m| m["message"]["method"] == "turn/start"), "{asked:?}");
    assert!(!requests(&log).iter().any(|r| r["method"] == "send"), "{:?}", requests(&log));
    let conversation: Value = serde_json::from_str(&std::fs::read_to_string(state.join("conversation.json")).unwrap()).unwrap();
    assert_eq!(conversation["ignored"], 1, "0.9.10 counted it: {conversation}");
    assert!(!group_files_text(&state).contains("secret-five"));
    daemon.abort();
}

/// Budget: wall time from signal-cli handing the bridge an owner's envelope to `ragon web` seeing
/// `turn/start`. It covers the thread opening round trip on loopback; the bridge adds no sleep or
/// poll interval, so anything near a second means one crept into the receive path.
const RECEIVE_TO_TURN_START_BUDGET_MS: u64 = 500;

/// One run of the daemon against the stand-ins: receive to `turn/start`, in ms.
async fn receive_to_turn_start_ms(attempt: u32) -> u64 {
    let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-latency-{}-{attempt}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let state = dir.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let log = dir.0.join("signal-cli.log");
    let stamp = dir.0.join("delivered-ms");
    let now = now_ms();
    let messages = vec![json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"me","sourceDevice":1,"timestamp":now,"serverReceivedTimestamp":now + 100,"serverDeliveredTimestamp":now + 200,"syncMessage":{"sentMessage":{"destinationNumber":"+15559999","destinationUuid":"me","message":"what is 2+2?","timestamp":now}}}}})];
    let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
    let port = fake_ragon_web(seen_tx, "off").await;
    let started = Arc::new(Mutex::new(None::<u64>));
    {
        let started = started.clone();
        tokio::spawn(async move {
            while let Some(message) = seen.recv().await {
                if message["message"]["method"] == "turn/start" {
                    *started.lock().unwrap() = Some(now_ms());
                }
            }
        });
    }
    Config {
        mode: Mode::Linked { own_device: 4 },
        account: "+15559999".to_string(),
        own_uuid: Some("me".to_string()),
        owner: Some(Owner { aci: "me".to_string(), fingerprint: String::new() }),
        binding: None,
        port,
        node: "test-node".to_string(),
        signal_cli: support::python(),
        signal_cli_args: support::fixture(Some(&log), &messages, true),
        signal_cli_env: vec![("SIGNAL_FIXTURE_STAMP".to_string(), stamp.to_string_lossy().into_owned())],
        signal_cli_version: "0.14.9".to_string(),
        vision: false,
        instance: None,
        user: None,
        delivery: Delivery::Messages,
    }
    .save(&state)
    .unwrap();
    ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
    let daemon = {
        let state = state.clone();
        tokio::spawn(async move { ragon_signal::serve::serve(&state, None).await })
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let reached = loop {
        if let Some(at) = *started.lock().unwrap() {
            break at;
        }
        assert!(tokio::time::Instant::now() < deadline, "no turn/start; signal-cli saw: {:?}", requests(&log));
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    let delivered: u64 = std::fs::read_to_string(&stamp).unwrap().trim().parse().unwrap();
    daemon.abort();
    reached.saturating_sub(delivered)
}

/// Attempts: the daemon tests share a loaded machine, so one slow scheduling slice is not a
/// regression; a sleep in the receive path is slow in every attempt.
const RECEIVE_ATTEMPTS: u32 = 3;

#[tokio::test]
async fn the_receive_path_hands_the_turn_to_ragon_web_within_the_budget() {
    let mut took = Vec::new();
    for attempt in 0..RECEIVE_ATTEMPTS {
        took.push(receive_to_turn_start_ms(attempt).await);
        if *took.last().unwrap() <= RECEIVE_TO_TURN_START_BUDGET_MS {
            return;
        }
    }
    panic!("receive to turn/start took {took:?} ms in {RECEIVE_ATTEMPTS} attempts, budget {RECEIVE_TO_TURN_START_BUDGET_MS} ms");
}

/// The owner's `/help` through the daemon: the reply signal-cli is asked to send is the command
/// list, with `/desk` in it only where the configuration allows desk work, and nothing is asked of
/// the model.
#[tokio::test]
async fn help_replies_with_the_command_list_and_names_desk_only_with_desk_work_on() {
    for (tag, level) in [("plain", "off"), ("desk", "desk")] {
        let dir = Scratch(
            std::env::temp_dir().join(format!("ragon-signal-help-{tag}-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir.0);
        let state = dir.0.join("state");
        std::fs::create_dir_all(&state).unwrap();
        let log = dir.0.join("signal-cli.log");
        let messages = vec![
            json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"owner","sourceDevice":1,"timestamp":now_ms(),"dataMessage":{"message":"/help"}}}}),
        ];
        let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let port = fake_ragon_web(seen_tx, level).await;
        Config {
            mode: Mode::Dedicated,
            account: "+15550000".to_string(),
            own_uuid: Some("bridge".to_string()),
            owner: Some(Owner {
                aci: "owner".to_string(),
                fingerprint: "fp-owner".to_string(),
            }),
            binding: None,
            port,
            node: "test-node".to_string(),
            signal_cli: support::python(),
            signal_cli_args: support::fixture(Some(&log), &messages, true),
            signal_cli_env: vec![],
            signal_cli_version: "0.14.9".to_string(),
            vision: false,
            instance: None,
            user: None,
            delivery: Delivery::Messages,
        }
        .save(&state)
        .unwrap();
        ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
        let daemon = {
            let state = state.clone();
            tokio::spawn(async move { ragon_signal::serve::serve(&state, None).await })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let reply = loop {
            let found = requests(&log).into_iter().find(|r| {
                r["method"] == "send"
                    && r["params"]["message"]
                        .as_str()
                        .is_some_and(|m| m.contains("/new — start a new thread"))
            });
            if let Some(found) = found {
                break found;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "{tag}: no command list; signal-cli saw: {:?}",
                requests(&log)
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        assert_eq!(reply["params"]["recipient"], json!(["owner"]), "{tag}");
        let text = reply["params"]["message"].as_str().unwrap();
        for command in [
            "/new",
            "/stop",
            "/status",
            "/threads",
            "/use N",
            "/night add <task>",
            "/night status",
            "/auto list",
            "/auto show|pause|resume|run <id>",
            "/help",
        ] {
            assert!(
                text.contains(command),
                "{tag}: {command} missing in:\n{text}"
            );
        }
        assert_eq!(
            text.contains("/desk <task> — work in the desk folder"),
            tag == "desk",
            "{tag}: {text}"
        );
        while let Ok(message) = seen.try_recv() {
            assert_ne!(
                message["message"]["method"], "turn/start",
                "{tag}: /help was asked of the model"
            );
        }
        daemon.abort();
    }
}

/// A `ragon web` that answers the air-gap question once, then takes each further one and says
/// nothing; `holds` gets a message for each of those. Everything else is 404.
#[cfg(unix)]
async fn web_holding_the_air_gap_question(holds: tokio::sync::mpsc::UnboundedSender<()>) -> u16 {
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut told, mut held) = (false, Vec::new());
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = vec![0u8; 4096];
            let read = stream.read(&mut request).await.unwrap_or(0);
            let (status, body) = match request[..read].starts_with(b"GET /api/airgapped ") {
                true if told => {
                    held.push(stream);
                    let _ = holds.send(());
                    continue;
                }
                true => {
                    told = true;
                    ("200 OK", r#"{"level":"off"}"#)
                }
                false => ("404 Not Found", "{}"),
            };
            let reply = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            let _ = stream.write_all(reply.as_bytes()).await;
        }
    });
    port
}

/// A running bridge whose `ragon web` stops answering the air-gap question gives the question up, asks
/// again, keeps its status file current and ends when it is told to stop. The program itself: the
/// signal goes to the whole process. Five of them, a second apart: the status is written by the clock's
/// seconds, and the question must not take those seconds away whatever second the bridge started in.
#[cfg(unix)]
#[tokio::test]
async fn a_bridge_goes_on_and_stops_while_its_web_holds_the_air_gap_question() {
    let bridges = (0..5u64).map(|n| async move {
        tokio::time::sleep(Duration::from_secs(n)).await;
        let dir = Scratch(std::env::temp_dir().join(format!("ragon-signal-held-level-{n}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        let (state, runtime) = (dir.0.join("state"), dir.0.join("run"));
        std::fs::create_dir_all(&state).unwrap();
        let (holds, mut holding) = tokio::sync::mpsc::unbounded_channel();
        let port = web_holding_the_air_gap_question(holds).await;
        linked_config(port, &dir.0.join("signal-cli.log"), &[]).save(&state).unwrap();
        ragon_signal::state::save_cookie(&state, "ragon_device=test").unwrap();
        let mut bridge = tokio::process::Command::new(env!("CARGO_BIN_EXE_ragon-signal"))
            .arg("serve").arg("--state").arg(&state).arg("--runtime").arg(&runtime)
            .env("HOME", &dir.0)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(30), holding.recv()).await.expect("the running bridge never asked for the air-gap level");
        let held = now_ms();
        let status = || std::fs::read_to_string(runtime.join("status.json")).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()).unwrap_or_default();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while status()["updatedMs"].as_u64().unwrap_or(0) < held + 6_000 {
            assert!(tokio::time::Instant::now() < deadline, "bridge {n} no longer writes its status; the question was held at {held}: {}", status());
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::timeout(Duration::from_secs(20), holding.recv()).await.expect("the bridge does not ask again");
        // SAFETY: the process is this test's own child and has not been waited for.
        unsafe { libc::kill(bridge.id().unwrap() as i32, libc::SIGTERM) };
        let ended = tokio::time::timeout(Duration::from_secs(20), bridge.wait()).await.expect("the bridge goes on after it was told to stop").unwrap();
        assert!(ended.success(), "{ended}");
        assert_eq!(status()["running"], false, "{}", status());
    });
    futures::future::join_all(bridges).await;
}
