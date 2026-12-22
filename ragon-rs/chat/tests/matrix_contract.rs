//! The Matrix adapter against a stand-in that enforces the homeserver's request contract.
//!
//! `tests/matrix.rs` answers every body with success and compares a sent body with a copy of the
//! same literal, so a body a real homeserver (tuwunel) refuses passes there. This stand-in is
//! strict instead: it answers 400 `M_BAD_JSON` / 401 / 404 for what the Matrix client-server API
//! (v1.10, as tuwunel enforces it) rejects, and the tests need the adapter to get success from it.

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::Uri;
use ragon_chat::hub::Inbound;
use ragon_chat::hub::Outbound;
use ragon_chat::matrix::MatrixApi;
use ragon_chat::store::MatrixConfig;
use ragon_chat::store::MatrixState;
use ragon_chat::store::write_private;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

const BOT: &str = "@ragon:node.tail.ts.net";
const OWNER: &str = "@owner:node.tail.ts.net";

#[derive(Clone, Default)]
struct Strict {
    refused: Arc<Mutex<Vec<String>>>,
    ok: Arc<Mutex<Vec<String>>>,
    syncs: Arc<Mutex<std::collections::VecDeque<Value>>>,
}

fn user_id(value: &Value) -> bool {
    value.as_str().is_some_and(|s| s.starts_with('@') && s.split_once(':').is_some_and(|(l, r)| l.len() > 1 && !r.is_empty()))
}

fn bad(why: &str) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, json!({ "errcode": "M_BAD_JSON", "error": why }).to_string())
}

fn query(uri: &Uri, key: &str) -> Option<String> {
    let pairs = uri.query()?.split('&');
    pairs.filter_map(|p| p.split_once('=')).find(|(k, _)| *k == key).map(|(_, v)| v.to_string())
}

fn check(method: &Method, uri: &Uri, headers: &HeaderMap, body: &Bytes) -> Result<Value, (StatusCode, String)> {
    let path = uri.path();
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer bot-token") {
        return Err((StatusCode::UNAUTHORIZED, json!({ "errcode": "M_MISSING_TOKEN", "error": "no bearer" }).to_string()));
    }
    let json_body = || -> Result<Value, (StatusCode, String)> {
        let value: Value = serde_json::from_slice(body).map_err(|_| bad("body is not JSON"))?;
        value.is_object().then_some(value).ok_or_else(|| bad("body is not an object"))
    };
    let not_found = || (StatusCode::NOT_FOUND, json!({ "errcode": "M_UNRECOGNIZED", "error": "unknown route or method" }).to_string());
    if path == "/_matrix/client/v3/account/whoami" && method == Method::GET {
        return Ok(json!({ "user_id": BOT }));
    }
    if path == "/_matrix/client/v3/createRoom" && method == Method::POST {
        let body = json_body()?;
        let preset = match body.get("preset") {
            None => "private_chat",
            Some(value) => value.as_str().ok_or_else(|| bad("preset is a string"))?,
        };
        if !["private_chat", "public_chat", "trusted_private_chat"].contains(&preset) {
            return Err(bad("unknown preset"));
        }
        if body.get("is_direct").is_some_and(|v| !v.is_boolean()) || body.get("name").is_some_and(|v| !v.is_string()) {
            return Err(bad("is_direct is a boolean and name a string"));
        }
        if !body.get("invite").and_then(Value::as_array).is_some_and(|l| !l.is_empty() && l.iter().all(user_id)) {
            return Err(bad("invite is a list of user ids"));
        }
        return Ok(json!({ "room_id": "!dm:node.tail.ts.net" }));
    }
    if let Some(room) = path.strip_prefix("/_matrix/client/v3/join/") {
        let room = percent(room);
        let room = room.as_str();
        if method != Method::POST || !(room.starts_with('!') || room.starts_with('#')) {
            return Err(not_found());
        }
        json_body()?;
        return Ok(json!({ "room_id": room }));
    }
    if let Some(rest) = path.strip_prefix("/_matrix/client/v3/rooms/") {
        let (room, action) = rest.split_once('/').ok_or_else(not_found)?;
        let room = percent(room);
        let action = percent(action);
        let action = action.as_str();
        if !room.starts_with('!') {
            return Err(not_found());
        }
        if action == "leave" && method == Method::POST {
            json_body()?;
            return Ok(json!({}));
        }
        if let Some(user) = action.strip_prefix("typing/") {
            if method != Method::PUT || !user.starts_with('@') {
                return Err(not_found());
            }
            let body = json_body()?;
            let on = body["typing"].as_bool().ok_or_else(|| bad("typing is a boolean"))?;
            if on && !body["timeout"].is_u64() {
                return Err(bad("timeout is an integer"));
            }
            return Ok(json!({}));
        }
        if let Some(txn) = action.strip_prefix("send/m.room.message/") {
            if method != Method::PUT || txn.is_empty() {
                return Err(not_found());
            }
            let body = json_body()?;
            let kind = body["msgtype"].as_str().ok_or_else(|| bad("msgtype is required"))?;
            if !body["body"].is_string() {
                return Err(bad("body is required"));
            }
            if body.get("format").is_some() && !body["formatted_body"].is_string() {
                return Err(bad("format needs formatted_body"));
            }
            if kind == "m.file" && !body["url"].as_str().is_some_and(|u| u.starts_with("mxc://") && u[6..].contains('/')) {
                return Err(bad("a file message needs an mxc url"));
            }
            return Ok(json!({ "event_id": format!("${txn}") }));
        }
        return Err(not_found());
    }
    if path == "/_matrix/media/v3/upload" && method == Method::POST {
        if query(uri, "filename").is_none_or(|n| n.is_empty()) || headers.get("content-type").is_none() || body.is_empty() {
            return Err(bad("upload needs filename, content type and content"));
        }
        return Ok(json!({ "content_uri": "mxc://node.tail.ts.net/up1" }));
    }
    if path == "/_matrix/client/v3/sync" && method == Method::GET {
        if query(uri, "timeout").is_none_or(|t| t.parse::<u64>().is_err()) {
            return Err(bad("timeout is a number"));
        }
        let filter = query(uri, "filter").ok_or_else(|| bad("filter missing"))?;
        let filter: Value = serde_json::from_str(&percent(&filter)).map_err(|_| bad("filter is not JSON"))?;
        let room = &filter["room"];
        if !filter.is_object() || !room["timeline"]["limit"].is_u64() || !room["timeline"]["types"].is_array() {
            return Err(bad("filter shape"));
        }
        return Ok(Value::Null);
    }
    Err(not_found())
}

fn percent(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            out.push(u8::from_str_radix(&text[i + 1..i + 3], 16).unwrap_or(b'?'));
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn handle(State(strict): State<Strict>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> (StatusCode, String) {
    let line = format!("{method} {}", percent(uri.path()));
    match check(&method, &uri, &headers, &body) {
        Ok(value) => {
            strict.ok.lock().unwrap().push(line);
            let value = if value.is_null() {
                let next = strict.syncs.lock().unwrap().pop_front();
                match next {
                    Some(body) => body,
                    None => {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        json!({ "next_batch": "idle" })
                    }
                }
            } else {
                value
            };
            (StatusCode::OK, value.to_string())
        }
        Err((status, text)) => {
            strict.refused.lock().unwrap().push(format!("{line}: {text}"));
            (status, text)
        }
    }
}

async fn media(headers: HeaderMap) -> (StatusCode, Vec<u8>) {
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer bot-token") {
        return (StatusCode::UNAUTHORIZED, Vec::new());
    }
    (StatusCode::OK, b"PNG".to_vec())
}

async fn strict_server() -> (Strict, String) {
    let strict = Strict::default();
    let app = Router::new()
        .route("/_matrix/client/v1/media/download/{server}/{media}", axum::routing::get(media))
        .fallback(handle)
        .with_state(strict.clone());
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (strict, root)
}

fn setup(tag: &str, root: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-chat-mxc-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let config = json!({ "homeserver": root, "server_name": "node.tail.ts.net", "user_id": BOT, "access_token": "bot-token", "allowed": [OWNER] });
    write_private(&MatrixConfig::path(&dir), &config.to_string()).unwrap();
    dir
}

#[tokio::test]
async fn the_strict_server_really_refuses_a_malformed_create_room_body() {
    let (strict, root) = strict_server().await;
    let api = MatrixApi::new(&root, "bot-token");
    let bad = api.request(reqwest::Method::POST, "/_matrix/client/v3/createRoom", Some(json!({ "preset": "invalid_preset", "invite": [OWNER] })), Duration::from_secs(5)).await;
    assert_eq!(bad.unwrap_err().errcode, "M_BAD_JSON");
    for preset in [json!(5), json!(null), json!(["private_chat"])] {
        let body = json!({ "preset": preset, "invite": [OWNER] });
        let refused = api.request(reqwest::Method::POST, "/_matrix/client/v3/createRoom", Some(body), Duration::from_secs(5)).await;
        assert_eq!(refused.unwrap_err().errcode, "M_BAD_JSON", "a preset of the wrong type is refused");
    }
    let unauth = MatrixApi::new(&root, "other").request(reqwest::Method::GET, "/_matrix/client/v3/account/whoami", None, Duration::from_secs(5)).await;
    assert_eq!(unauth.unwrap_err().errcode, "M_MISSING_TOKEN");
    assert_eq!(strict.refused.lock().unwrap().len(), 5);
}

#[tokio::test]
async fn every_request_the_adapter_builds_is_accepted_by_the_strict_homeserver() {
    let (strict, root) = strict_server().await;
    let dir = setup("flow", &root);
    let api = MatrixApi::new(&root, "bot-token");
    assert_eq!(api.create_direct(OWNER).await.unwrap(), "!dm:node.tail.ts.net");
    assert!(api.join("!r:node.tail.ts.net").await.is_ok());
    api.leave("!r:node.tail.ts.net").await;
    assert!(api.sync(None).await.is_ok());
    assert!(api.sync(Some("s1")).await.is_ok());
    assert_eq!(api.upload("a report.md", b"# r".to_vec()).await.unwrap(), "mxc://node.tail.ts.net/up1");
    assert_eq!(api.download("mxc://node.tail.ts.net/abc").await.unwrap(), b"PNG");
    assert!(api.send("!r:node.tail.ts.net", json!({ "msgtype": "m.text", "body": "hi" })).await.is_ok());
    // The renderer's own bodies: typing on and off, formatted text, a file message.
    let (hub, _inbound) = mpsc::unbounded_channel::<Inbound>();
    let (_, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, hub);
    let chat = "matrix:!dm:node.tail.ts.net".to_string();
    renderer.render(Outbound::Draft { chat: chat.clone(), text: "x".into() }).await;
    renderer.render(Outbound::TurnEnded { chat: chat.clone() }).await;
    renderer.render(Outbound::Message { chat: chat.clone(), markdown: "**Yes**".into() }).await;
    renderer.render(Outbound::File { chat, name: "report.md".into(), bytes: b"# r".to_vec() }).await;
    let refused = strict.refused.lock().unwrap().clone();
    assert!(refused.is_empty(), "the homeserver refused: {refused:?}");
    let ok = strict.ok.lock().unwrap().join("\n");
    for needle in ["POST /_matrix/client/v3/createRoom", "POST /_matrix/media/v3/upload", "/typing/", "/send/m.room.message/", "GET /_matrix/client/v3/sync"] {
        assert!(ok.contains(needle), "no accepted request for {needle}: {ok}");
    }
}

/// The loop runs real sync answers (an invite, a text turn, a refused encrypted room, a stranger's
/// invite, an unpaired sender) against the strict homeserver and the adapter's outcomes are read.
#[tokio::test]
async fn the_bridge_loop_handles_sync_events_without_a_refusal() {
    const EVE: &str = "@eve:elsewhere";
    const NEW: &str = "!new:node.tail.ts.net";
    let (strict, root) = strict_server().await;
    let dir = setup("loop", &root);
    let mut bindings = ragon_chat::bindings::Bindings::default();
    bindings.bind("matrix", OWNER, ragon_chat::bindings::Binding { username: "ada".into(), key: "sk-ragon-test".into(), chat: "matrix:!dm:node.tail.ts.net".into() });
    bindings.save(&dir).unwrap();
    let member = |sender: &str| json!({ "type": "m.room.member", "state_key": BOT, "sender": sender, "content": { "membership": "invite" } });
    let invites = json!({ "next_batch": "s2", "rooms": { "invite": {
        NEW: { "invite_state": { "events": [member(OWNER)] } },
        "!eve:elsewhere": { "invite_state": { "events": [member(EVE)] } },
    } } });
    let text = |room: &str, sender: &str, body: &str, state: Value| json!({ "next_batch": "s3", "rooms": { "join": { room: {
        "summary": { "m.joined_member_count": 2 },
        "state": { "events": state },
        "timeline": { "events": [{ "type": "m.room.message", "sender": sender, "event_id": "$m", "content": { "msgtype": "m.text", "body": body } }] },
    } } } });
    {
        let mut queue = strict.syncs.lock().unwrap();
        queue.push_back(json!({ "next_batch": "s1" }));
        queue.push_back(invites);
        queue.push_back(text("!dm:node.tail.ts.net", OWNER, "a question", json!([])));
        queue.push_back(text("!enc:node.tail.ts.net", OWNER, "secret", json!([{ "type": "m.room.encryption", "state_key": "", "content": {} }])));
        queue.push_back(text("!dm:node.tail.ts.net", "@bob:node.tail.ts.net", "hello", json!([])));
    }
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, hub);
    let task = tokio::spawn(syncer.run());
    let seen = |needle: &str| strict.ok.lock().unwrap().iter().any(|line| line.contains(needle));
    for _ in 0..300 {
        if seen("!enc:node.tail.ts.net/leave") && seen("/leave") && MatrixState::load(&dir).rooms.contains_key(OWNER) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    std::fs::remove_file(MatrixConfig::path(&dir)).unwrap();
    tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap();
    assert!(strict.refused.lock().unwrap().is_empty(), "refused: {:?}", strict.refused.lock().unwrap());
    let state = MatrixState::load(&dir);
    assert_eq!(state.rooms.get(OWNER).map(String::as_str), Some("!dm:node.tail.ts.net"), "the room was not created");
    assert!(state.next_batch.is_some());
    // The allowed user's invite is joined, a stranger's refused, the encrypted room left with a notice.
    assert!(seen(&format!("POST /_matrix/client/v3/join/{NEW}")), "invite not joined");
    assert!(seen("POST /_matrix/client/v3/rooms/!eve:elsewhere/leave"), "stranger's invite not refused");
    assert!(seen("POST /_matrix/client/v3/rooms/!enc:node.tail.ts.net/leave"), "encrypted room not left");
    assert!(seen("PUT /_matrix/client/v3/rooms/!enc:node.tail.ts.net/send/m.room.message/"), "no notice in the encrypted room");
    // The text turn reaches the hub; the unpaired sender (not allowed) does not, and the encrypted one neither.
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "matrix:!dm:node.tail.ts.net".into(), text: "a question".into() });
    assert!(inbound.try_recv().is_err());
}

/// In-room `/pair` with a code-shaped text from an allowed but unbound sender reaches the accounts
/// redemption (unreachable here: no primary), answered by a well-formed notice the server accepts.
#[tokio::test]
async fn an_unbound_sender_gets_an_accepted_notice_for_a_pairing_code() {
    const BOB: &str = "@bob:node.tail.ts.net";
    let (strict, root) = strict_server().await;
    let dir = setup("pair", &root);
    let config = json!({ "homeserver": root, "server_name": "node.tail.ts.net", "user_id": BOT, "access_token": "bot-token", "allowed": [OWNER, BOB] });
    write_private(&MatrixConfig::path(&dir), &config.to_string()).unwrap();
    let config = MatrixConfig::load(&dir).unwrap();
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, hub);
    let body = json!({ "next_batch": "s3", "rooms": { "join": { "!bob:node.tail.ts.net": {
        "summary": { "m.joined_member_count": 2 },
        "timeline": { "events": [{ "type": "m.room.message", "sender": BOB, "event_id": "$m", "content": { "msgtype": "m.text", "body": "/pair K7Q2XM" } }] },
    } } } });
    syncer.handle(&config, &body, false).await;
    assert!(inbound.try_recv().is_err(), "an unpaired sender's text never reaches the hub");
    assert!(strict.refused.lock().unwrap().is_empty(), "refused: {:?}", strict.refused.lock().unwrap());
    let ok = strict.ok.lock().unwrap().join("\n");
    assert!(ok.contains("PUT /_matrix/client/v3/rooms/!bob:node.tail.ts.net/send/m.room.message/"), "no notice answered the code: {ok}");
}
