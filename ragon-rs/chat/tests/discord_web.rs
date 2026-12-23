//! Discord through the whole bridge (audit row 135): a DM event into the real `Events`, the real
//! `Hub`, a real `ragon web` (the `ragon-web-server` crate on loopback) with a stand-in app-server
//! on its socket, and the answer out through the real `Renderer`. The REST stand-in is not a stand-in
//! that always answers: it checks every call against Discord's documented v10 rules (bot
//! authorization, snowflake channel ids, message `content` of at most 2000 characters, component
//! rows of at most five buttons, a link button with a url and no custom id, an interaction callback
//! with a known type) and answers 400 (code 50035) to a call Discord would refuse.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use futures::{SinkExt, StreamExt};
use ragon_chat::agent::{AgentHandle, WebTarget};
use ragon_chat::discord::{DiscordApi, Events, Renderer};
use ragon_chat::hub::{Hub, HubConfig};
use ragon_chat::store::DiscordConfig;
use ragon_web_server::app_server::Launch;
use ragon_web_server::auth;
use ragon_web_server::server::{self, Config, Server};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

const TOKEN: &str = "MTIz.discord-SECRET.token";
const USER: &str = "555";
const CHANNEL: &str = "666";



struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `ragon prompt show <name> --composed` prints a marker; anything else fails.
#[cfg(windows)]
fn fake_ragon(dir: &Path) -> PathBuf {
    let path = dir.join("ragon.cmd");
    std::fs::write(&path, "@echo off\r\nif \"%~1\"==\"prompt\" if \"%~2\"==\"show\" if \"%~4\"==\"--composed\" (\r\n  <nul set /p =\"COMPOSED:%~3\"\r\n  exit /b 0\r\n)\r\necho unexpected: %* 1>&2\r\nexit /b 7\r\n").unwrap();
    path
}

/// `ragon prompt show <name> --composed` prints a marker; anything else fails.
#[cfg(unix)]
fn fake_ragon(dir: &Path) -> PathBuf {
    let path = dir.join("ragon");
    std::fs::write(&path, "#!/bin/sh\nif [ \"$1\" = prompt ] && [ \"$2\" = show ] && [ \"$4\" = --composed ]; then printf 'COMPOSED:%s' \"$3\"; exit 0; fi\necho \"unexpected: $*\" >&2\nexit 7\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

type Frames = mpsc::UnboundedReceiver<(Value, mpsc::UnboundedSender<Value>)>;

async fn fake_app_server(socket: &Path) -> Frames {
    let listener = ragon_web_server::app_server::TestListener::bind(socket).unwrap();
    let (frames, received) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok(stream) = listener.accept().await {
            let frames = frames.clone();
            tokio::spawn(async move {
                let websocket = tokio_tungstenite::accept_async(stream).await.unwrap();
                let (mut sink, mut stream) = websocket.split();
                let (reply, mut replies) = mpsc::unbounded_channel::<Value>();
                tokio::spawn(async move {
                    while let Some(value) = replies.recv().await {
                        if sink.send(Message::Text(value.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                });
                while let Some(Ok(Message::Text(text))) = stream.next().await {
                    let _ = frames.send((serde_json::from_str::<Value>(text.as_str()).unwrap(), reply.clone()));
                }
            });
        }
    });
    received
}

async fn next_frame(frames: &mut Frames) -> (Value, mpsc::UnboundedSender<Value>) {
    tokio::time::timeout(Duration::from_secs(20), frames.recv()).await.expect("the app-server heard nothing").unwrap()
}

/// Discord's refusal of a malformed call.
fn refuse(why: String) -> (StatusCode, Json<Value>) {
    (StatusCode::BAD_REQUEST, Json(json!({ "code": 50035, "message": format!("Invalid Form Body: {why}") })))
}

/// The v10 rules for a message body (create and edit alike).
fn check_message(body: &Value) -> Result<(), String> {
    if let Some(content) = body.get("content") {
        let content = content.as_str().ok_or("content is not a string")?;
        if content.chars().count() > 2000 {
            return Err("content is longer than 2000 characters".into());
        }
    }
    for row in body.get("components").and_then(Value::as_array).into_iter().flatten() {
        if row["type"] != 1 {
            return Err("a top level component is not an action row".into());
        }
        let buttons = row["components"].as_array().ok_or("an action row has no components")?;
        if buttons.is_empty() || buttons.len() > 5 {
            return Err("an action row holds one to five components".into());
        }
        for button in buttons {
            if button["type"] != 2 {
                return Err("a component is not a button".into());
            }
            let style = button["style"].as_u64().ok_or("a button has no style")?;
            if !(1..=5).contains(&style) {
                return Err("a button style is not 1..5".into());
            }
            let (url, id) = (button.get("url").and_then(Value::as_str), button.get("custom_id").and_then(Value::as_str));
            match (style, url, id) {
                (5, Some(_), None) => {}
                (5, _, _) => return Err("a link button has a url and no custom_id".into()),
                (_, None, Some(id)) if !id.is_empty() && id.len() <= 100 => {}
                _ => return Err("a button has a custom_id of 1..100 characters and no url".into()),
            }
        }
    }
    Ok(())
}

#[derive(Clone, Default)]
struct Stand {
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    refused: Arc<Mutex<Vec<String>>>,
}

fn snowflake(text: &str) -> bool {
    !text.is_empty() && text.len() <= 20 && text.bytes().all(|b| b.is_ascii_digit())
}

async fn rest(State(stand): State<Stand>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> (StatusCode, Json<Value>) {
    let call = format!("{method} {}", uri.path());
    let answer = answer(&stand, method, uri, headers, body);
    if answer.0.as_u16() >= 400 {
        stand.refused.lock().unwrap().push(format!("{call}: {} {}", answer.0, answer.1.0));
    }
    answer
}

fn answer(stand: &Stand, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> (StatusCode, Json<Value>) {
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some(format!("Bot {TOKEN}").as_str()) {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "code": 0, "message": "401: Unauthorized" })));
    }
    let path = uri.path().to_string();
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    let body_json: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    stand.calls.lock().unwrap().push((format!("{method} {path}"), body_json.clone()));
    match (method.as_str(), parts.as_slice()) {
        ("POST", ["channels", channel, "messages"]) if snowflake(channel) => match check_message(&body_json) {
            Ok(()) => (StatusCode::OK, Json(json!({ "id": "900", "channel_id": channel }))),
            Err(why) => refuse(why),
        },
        ("PATCH", ["channels", channel, "messages", message]) if snowflake(channel) && snowflake(message) => match check_message(&body_json) {
            Ok(()) => (StatusCode::OK, Json(json!({ "id": message, "channel_id": channel }))),
            Err(why) => refuse(why),
        },
        ("DELETE", ["channels", channel, "messages", message]) if snowflake(channel) && snowflake(message) => (StatusCode::NO_CONTENT, Json(Value::Null)),
        ("POST", ["channels", channel, "typing"]) if snowflake(channel) => (StatusCode::NO_CONTENT, Json(Value::Null)),
        ("POST", ["interactions", id, token, "callback"]) if snowflake(id) && !token.is_empty() => {
            let kind = body_json["type"].as_u64().unwrap_or(0);
            if !matches!(kind, 1 | 4 | 5 | 6 | 7 | 8 | 9) {
                return refuse("interaction callback type".into());
            }
            if matches!(kind, 4 | 7) {
                if let Err(why) = check_message(&body_json["data"]) {
                    return refuse(why);
                }
            }
            (StatusCode::NO_CONTENT, Json(Value::Null))
        }
        _ => (StatusCode::NOT_FOUND, Json(json!({ "code": 0, "message": "404: Not Found" }))),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_discord_dm_reaches_the_agent_through_ragon_web_and_the_answer_passes_discords_rules() {
    let scratch = Scratch(std::env::temp_dir().join(format!("dw-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&scratch.0);
    std::fs::create_dir_all(&scratch.0).unwrap();
    let dir = scratch.0.clone();

    // `ragon web` on loopback with a stand-in app-server behind it.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let codex_home = dir.join("home");
    let state_dir = auth::state_dir(&codex_home);
    let config = Config { launch: Launch { ragon: fake_ragon(&dir), env: Vec::new(), log: state_dir.join("app-server.log") }, ..Config::for_test(&dir, codex_home.clone(), port) };
    let mut app_server = fake_app_server(&config.socket).await;
    let web = Server::new(config).unwrap();
    std::fs::write(state_dir.join("server.json"), json!({ "port": port }).to_string()).unwrap();
    tokio::spawn(server::serve(web.clone(), vec![listener], std::future::pending::<()>()));

    // The hub, linked to it, with the Discord adapter's two halves.
    let (agent, commands) = AgentHandle::channel();
    let (events_tx, events) = mpsc::unbounded_channel();
    tokio::spawn(ragon_chat::agent::run_link(WebTarget { state: state_dir.clone(), ragon: None, key: None }, commands, events_tx));
    let chat_dir = dir.join("chat");
    std::fs::create_dir_all(&chat_dir).unwrap();
    let mut discord_config = DiscordConfig::new(TOKEN.to_string(), "123".to_string());
    discord_config.users.insert(USER.to_string(), CHANNEL.to_string());
    discord_config.save(&chat_dir).unwrap();
    let mut hub = Hub::new(HubConfig::new(chat_dir.clone()), agent, Box::new(|| false));
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    hub.add_adapter("discord", out_tx);
    let (inbound_tx, inbound_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events));

    let stand = Stand::default();
    let app = Router::new().fallback(rest).with_state(stand.clone());
    let rest_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", rest_listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(rest_listener, app).await.unwrap() });
    let mut discord = Events::new(DiscordApi::new(&root, TOKEN), chat_dir.clone(), inbound_tx, Some("https://dc.example.ts.net/".to_string())).with_accounts(false);
    let renderer = Renderer::new(DiscordApi::new(&root, TOKEN), "123").with_front_url(Some("https://dc.example.ts.net/".to_string())).with_status_interval(Duration::ZERO);
    tokio::spawn(renderer.run(out_rx));

    // The app-server initializes with the link before the first message.
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialize");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialized");
    tokio::time::sleep(Duration::from_millis(500)).await;

    // A slash command answered by the bridge itself: Discord's rules hold for its callback.
    discord.handle("INTERACTION_CREATE", &json!({ "id": "31", "token": "tok-en.1", "type": 2, "context": 1, "user": { "id": USER }, "channel_id": CHANNEL, "data": { "name": "app" } })).await;
    let callbacks: Vec<_> = stand.calls.lock().unwrap().iter().filter(|(c, _)| c.starts_with("POST /interactions/")).cloned().collect();
    assert_eq!(callbacks.len(), 1);
    assert_eq!(callbacks[0].1["type"], 4, "{callbacks:?}");

    // The DM, through the hub to the agent.
    discord.handle("MESSAGE_CREATE", &json!({ "id": "1", "type": 0, "channel_id": CHANNEL, "author": { "id": USER }, "content": "Clean the build folder", "attachments": [] })).await;
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "thread/start");
    reply.send(json!({ "id": frame["id"], "result": { "thread": { "id": "thr-1" } } })).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "thread/name/set");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "turn/start");
    assert_eq!(frame["params"]["input"][0]["text"], "Clean the build folder");
    reply.send(json!({ "id": frame["id"], "result": { "turn": { "id": "turn-1" } } })).unwrap();
    for delta in ["Done", "."] {
        reply.send(json!({ "method": "item/agentMessage/delta", "params": { "threadId": "thr-1", "turnId": "turn-1", "itemId": "m", "delta": delta } })).unwrap();
    }
    reply.send(json!({ "method": "turn/completed", "params": { "threadId": "thr-1", "turn": { "id": "turn-1", "status": "completed" } } })).unwrap();

    // The answer reaches Discord as an accepted message in the DM channel; nothing was refused.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let sent: Vec<Value> = stand.calls.lock().unwrap().iter().filter(|(c, b)| *c == format!("POST /channels/{CHANNEL}/messages") && b["content"].as_str().is_some_and(|t| t.contains("Done."))).map(|(_, b)| b.clone()).collect();
        if !sent.is_empty() {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "no answer reached Discord: {:?}", stand.calls.lock().unwrap());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(stand.refused.lock().unwrap().is_empty(), "Discord would have refused: {:?}", stand.refused.lock().unwrap());
}
