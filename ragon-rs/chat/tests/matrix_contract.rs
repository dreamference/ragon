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
use axum::extract::Path;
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
    /// Sync answers in order, each with the `since` cursor the adapter must present for it.
    syncs: Arc<Mutex<std::collections::VecDeque<(Option<String>, Value)>>>,
    /// Every accepted request: method, decoded path, decoded query and JSON body (null when none).
    reqs: Arc<Mutex<Vec<Req>>>,
}

#[derive(Clone, Debug)]
struct Req {
    method: String,
    path: String,
    query: String,
    body: Value,
}

impl Strict {
    /// The accepted requests of one method whose path contains `needle`.
    fn find(&self, method: &str, needle: &str) -> Vec<Req> {
        self.reqs.lock().unwrap().iter().filter(|r| r.method == method && r.path.contains(needle)).cloned().collect()
    }
}

/// What the strict homeserver does with a sync filter: events whose type the filter does not list
/// never reach the client.
fn apply_filter(mut batch: Value, filter: &Value) -> Value {
    let types = |section: &str| -> Vec<String> {
        filter["room"][section]["types"].as_array().map(|l| l.iter().filter_map(|t| t.as_str().map(str::to_string)).collect()).unwrap_or_default()
    };
    let (timeline, state) = (types("timeline"), types("state"));
    if let Some(rooms) = batch.pointer_mut("/rooms/join").and_then(Value::as_object_mut) {
        for room in rooms.values_mut() {
            for (section, allowed) in [("timeline", &timeline), ("state", &state)] {
                if let Some(events) = room[section]["events"].as_array_mut() {
                    events.retain(|e| e["type"].as_str().is_some_and(|t| allowed.iter().any(|a| a == t)));
                }
            }
        }
    }
    batch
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
        if action == "state" && method == Method::GET {
            // `!bob` is Bob's room, every other one the owner's.
            let user = if room.starts_with("!bob") { "@bob:node.tail.ts.net" } else { OWNER };
            let event = |kind: &str, key: &str, content: Value| json!({ "type": kind, "state_key": key, "event_id": "$s", "sender": BOT, "content": content });
            return Ok(json!([
                event("m.room.member", BOT, json!({ "membership": "join" })),
                event("m.room.member", user, json!({ "membership": "join" })),
                event("m.room.join_rules", "", json!({ "join_rule": "invite" })),
            ]));
        }
        if action.trim_end_matches('/') == "state/m.room.history_visibility" && method == Method::PUT {
            if !["invited", "joined", "shared", "world_readable"].contains(&json_body()?["history_visibility"].as_str().unwrap_or_default()) {
                return Err(bad("unknown history visibility"));
            }
            return Ok(json!({ "event_id": "$h" }));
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
            strict.ok.lock().unwrap().push(line.clone());
            let query_text = percent(uri.query().unwrap_or_default());
            strict.reqs.lock().unwrap().push(Req {
                method: method.to_string(),
                path: percent(uri.path()),
                query: query_text,
                body: serde_json::from_slice(&body).unwrap_or(Value::Null),
            });
            let value = if value.is_null() {
                // A sync: the next queued batch is served only for the cursor it follows and
                // only through the filter the adapter sent; anything else is a contract breach.
                let since = query(&uri, "since").map(|s| percent(&s));
                let filter: Value = serde_json::from_str(&percent(&query(&uri, "filter").unwrap_or_default())).unwrap_or(Value::Null);
                let front = strict.syncs.lock().unwrap().front().map(|(s, _)| s.clone());
                match front {
                    Some(expected) if expected == since => {
                        let (_, batch) = strict.syncs.lock().unwrap().pop_front().unwrap();
                        apply_filter(batch, &filter)
                    }
                    Some(expected) => {
                        strict.refused.lock().unwrap().push(format!("{line}: sync since {since:?}, expected {expected:?}"));
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        json!({ "next_batch": "idle" })
                    }
                    None => {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        json!({ "next_batch": since.as_deref().unwrap_or("idle") })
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

async fn media(Path((server, media)): Path<(String, String)>, headers: HeaderMap) -> (StatusCode, Vec<u8>) {
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer bot-token") {
        return (StatusCode::UNAUTHORIZED, Vec::new());
    }
    match (server.as_str(), media.as_str()) {
        ("node.tail.ts.net", "abc") => (StatusCode::OK, b"PNG".to_vec()),
        _ => (StatusCode::NOT_FOUND, Vec::new()),
    }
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
async fn authenticated_media_rejects_an_unknown_server_or_media_id() {
    let (_, root) = strict_server().await;
    let client = reqwest::Client::new();
    for pair in ["elsewhere/abc", "node.tail.ts.net/missing", "abc/node.tail.ts.net"] {
        let response = client
            .get(format!("{root}/_matrix/client/v1/media/download/{pair}"))
            .bearer_auth("bot-token")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{pair}");
    }
}

#[tokio::test]
async fn empty_sync_keeps_the_last_served_cursor() {
    let (strict, root) = strict_server().await;
    strict.syncs.lock().unwrap().push_back((None, json!({ "next_batch": "s5" })));
    let api = MatrixApi::new(&root, "bot-token");
    assert_eq!(api.sync(None).await.unwrap()["next_batch"], "s5");
    assert_eq!(api.sync(Some("s5")).await.unwrap()["next_batch"], "s5");
    assert_eq!(api.sync(Some("s5")).await.unwrap()["next_batch"], "s5");
}

#[tokio::test]
async fn every_request_the_adapter_builds_is_accepted_by_the_strict_homeserver() {
    let (strict, root) = strict_server().await;
    let dir = setup("flow", &root);
    MatrixState { rooms: [(OWNER.to_string(), "!dm:node.tail.ts.net".to_string())].into(), ..Default::default() }.save(&dir).unwrap();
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

    // Each expected request, by room, method and body.
    let create = strict.find("POST", "/createRoom");
    assert_eq!(create.len(), 1);
    assert_eq!(create[0].body["invite"], json!([OWNER]));
    let join = strict.find("POST", "/join/!r:node.tail.ts.net");
    assert_eq!(join.len(), 1, "one join of the room");
    let leave = strict.find("POST", "/rooms/!r:node.tail.ts.net/leave");
    assert_eq!(leave.len(), 1, "one leave of the room");
    let syncs = strict.find("GET", "/sync");
    assert_eq!(syncs.len(), 2);
    assert!(!syncs[0].query.contains("since="), "the first sync has no cursor: {}", syncs[0].query);
    assert!(syncs[1].query.contains("since=s1"), "the second sync follows s1: {}", syncs[1].query);
    let typing = strict.find("PUT", &format!("/rooms/!dm:node.tail.ts.net/typing/{BOT}"));
    let typing: Vec<Value> = typing.into_iter().map(|r| r.body).collect();
    assert_eq!(typing, [json!({ "typing": true, "timeout": 30_000 }), json!({ "typing": false })], "typing on, then off");
    let sends = strict.find("PUT", "/rooms/!dm:node.tail.ts.net/send/m.room.message/");
    assert_eq!(sends.len(), 2, "the formatted text and the file message: {sends:?}");
    let formatted = &sends[0].body;
    assert_eq!(formatted["msgtype"], "m.text");
    assert_eq!(formatted["body"], "**Yes**");
    assert_eq!(formatted["format"], "org.matrix.custom.html");
    assert!(formatted["formatted_body"].as_str().is_some_and(|h| h.contains("<b>Yes</b>")), "{formatted}");
    let file = &sends[1].body;
    assert_eq!(file["msgtype"], "m.file");
    assert_eq!(file["url"], "mxc://node.tail.ts.net/up1", "the file message carries the uploaded URI");
    assert_eq!(file["body"], "report.md");
    let plain = strict.find("PUT", "/rooms/!r:node.tail.ts.net/send/m.room.message/");
    assert_eq!(plain.len(), 1);
    assert_eq!(plain[0].body, json!({ "msgtype": "m.text", "body": "hi" }));
    let uploads = strict.find("POST", "/_matrix/media/v3/upload");
    assert_eq!(uploads.len(), 2, "the direct upload and the renderer's");
    assert!(uploads[0].query.contains("filename=a report.md") || uploads[0].query.contains("filename=a%20report.md"), "{}", uploads[0].query);
    assert!(uploads[1].query.contains("filename=report.md"), "{}", uploads[1].query);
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
        let chain = |since: Option<&str>, mut batch: Value, next: &str| {
            batch["next_batch"] = json!(next);
            (since.map(str::to_string), batch)
        };
        queue.push_back(chain(None, json!({}), "s1"));
        queue.push_back(chain(Some("s1"), invites, "s2"));
        queue.push_back(chain(Some("s2"), text("!dm:node.tail.ts.net", OWNER, "a question", json!([])), "s3"));
        queue.push_back(chain(Some("s3"), text("!enc:node.tail.ts.net", OWNER, "secret", json!([{ "type": "m.room.encryption", "state_key": "", "content": {} }])), "s4"));
        queue.push_back(chain(Some("s4"), text("!dm:node.tail.ts.net", "@bob:node.tail.ts.net", "hello", json!([])), "s5"));
    }
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, hub);
    let task = tokio::spawn(syncer.run());
    let seen = |needle: &str| strict.ok.lock().unwrap().iter().any(|line| line.contains(needle));
    // Wait until the last batch (the unallowed sender's) was served and its cursor persisted.
    let mut finished = false;
    for _ in 0..500 {
        if MatrixState::load(&dir).next_batch.as_deref() == Some("s5") && MatrixState::load(&dir).rooms.contains_key(OWNER) {
            finished = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    std::fs::remove_file(MatrixConfig::path(&dir)).unwrap();
    tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap();
    assert!(finished, "the last sync batch was never processed: {:?}", MatrixState::load(&dir).next_batch);
    assert!(strict.syncs.lock().unwrap().is_empty(), "every queued batch was served");
    assert!(strict.refused.lock().unwrap().is_empty(), "refused: {:?}", strict.refused.lock().unwrap());
    let state = MatrixState::load(&dir);
    assert_eq!(state.rooms.get(OWNER).map(String::as_str), Some("!dm:node.tail.ts.net"), "the room was not created");
    // The allowed user's invite is joined, a stranger's refused, the encrypted room left with a notice.
    assert!(seen(&format!("POST /_matrix/client/v3/join/{NEW}")), "invite not joined");
    assert!(seen("POST /_matrix/client/v3/rooms/!eve:elsewhere/leave"), "stranger's invite not refused");
    assert!(seen("POST /_matrix/client/v3/rooms/!enc:node.tail.ts.net/leave"), "encrypted room not left");
    assert!(seen("PUT /_matrix/client/v3/rooms/!enc:node.tail.ts.net/send/m.room.message/"), "no notice in the encrypted room");
    // The text turn reaches the hub; the unpaired sender (not allowed) does not, and the encrypted one neither.
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "matrix:!dm:node.tail.ts.net".into(), text: "a question".into() });
    assert!(inbound.try_recv().is_err());
}

/// In-room `/pair` from an allowed but unbound sender arrives through `/sync`, is redeemed at a
/// loopback accounts primary, saved as a Matrix binding and answered by a notice.
#[tokio::test]
async fn an_unbound_sender_pairs_through_the_primary_and_gets_a_notice() {
    pairs_through_the_primary("pair", false).await;
}

/// The same for a sender whose pairing was revoked on the Account page (#3860).
#[tokio::test]
async fn a_revoked_sender_pairs_again_through_the_primary_and_gets_a_notice() {
    pairs_through_the_primary("pair-again", true).await;
}

async fn pairs_through_the_primary(tag: &str, revoked: bool) {
    use axum::Json;
    use axum::routing::post;
    const BOB: &str = "@bob:node.tail.ts.net";
    const ROOM: &str = "!bob:node.tail.ts.net";
    let (strict, root) = strict_server().await;
    // The chat folder sits in `<home>/.ragon/chat`; the service key lives under `<home>/.config`.
    let home = setup(tag, &root);
    let dir = home.join(".ragon/chat");
    std::fs::create_dir_all(&dir).unwrap();
    let config = json!({ "homeserver": root, "server_name": "node.tail.ts.net", "user_id": BOT, "access_token": "bot-token", "allowed": [OWNER, BOB] });
    write_private(&MatrixConfig::path(&dir), &config.to_string()).unwrap();
    // The loopback primary: K7Q2XM redeems to "ada" once; the service key is the bearer.
    let redeemed: Arc<Mutex<Vec<(Option<String>, Value)>>> = Arc::default();
    let log = redeemed.clone();
    let app = Router::new().route(
        "/ragon/v1/bindings/redeem",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let log = log.clone();
            async move {
                let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).map(str::to_string);
                let good = body["code"] == "K7Q2XM";
                log.lock().unwrap().push((auth, body));
                if good {
                    (StatusCode::OK, Json(json!({ "id": "b1", "username": "ada", "key": "sk-ragon-matrix" })))
                } else {
                    (StatusCode::BAD_REQUEST, Json(json!({ "error": { "code": "invalid_code" } })))
                }
            }
        }),
    )
    .route("/ragon/v1/bindings", axum::routing::get(|| async { StatusCode::UNAUTHORIZED }));
    if revoked {
        let mut bindings = ragon_chat::bindings::Bindings::default();
        bindings.bind("matrix", BOB, ragon_chat::bindings::Binding { username: "ada".into(), key: "sk-ragon-old".into(), chat: format!("matrix:{ROOM}") });
        bindings.save(&dir).unwrap();
    }
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let gate = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    ragon_chat::bindings::write_primary(&dir, &gate, "node-one", None).unwrap();
    std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
    write_private(&home.join(".config/dreamference/service-key"), "sk-ragon-service\n").unwrap();
    let body = json!({ "rooms": { "join": { ROOM: {
        "summary": { "m.joined_member_count": 2 },
        "timeline": { "events": [{ "type": "m.room.message", "sender": BOB, "event_id": "$m", "content": { "msgtype": "m.text", "body": "/pair K7Q2XM" } }] },
    } } } });
    {
        let mut queue = strict.syncs.lock().unwrap();
        queue.push_back((None, json!({ "next_batch": "s1" })));
        queue.push_back((Some("s1".into()), { let mut b = body; b["next_batch"] = json!("s2"); b }));
    }
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, hub);
    let task = tokio::spawn(syncer.run());
    let mut done = false;
    for _ in 0..500 {
        if ragon_chat::bindings::Bindings::load(&dir).get("matrix", BOB).is_some_and(|b| b.key == "sk-ragon-matrix") && !strict.find("PUT", &format!("/rooms/{ROOM}/send/m.room.message/")).is_empty() {
            done = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    std::fs::remove_file(MatrixConfig::path(&dir)).unwrap();
    tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap();
    assert!(done, "the pairing never completed: ok={:?} refused={:?} redeemed={:?}", strict.ok.lock().unwrap(), strict.refused.lock().unwrap(), redeemed.lock().unwrap());
    assert!(inbound.try_recv().is_err(), "the pairing text never reaches the hub");
    assert!(strict.refused.lock().unwrap().is_empty(), "refused: {:?}", strict.refused.lock().unwrap());
    // The redeem request: bearer, code, kind and the sender's identity.
    let redeemed = redeemed.lock().unwrap().clone();
    assert_eq!(redeemed.len(), 1, "one redemption: {redeemed:?}");
    assert_eq!(redeemed[0].0.as_deref(), Some("Bearer sk-ragon-service"));
    assert_eq!(redeemed[0].1, json!({ "code": "K7Q2XM", "chat_kind": "matrix", "chat_identity": BOB }));
    // The saved binding.
    let bindings = ragon_chat::bindings::Bindings::load(&dir);
    let binding = bindings.get("matrix", BOB).expect("a Matrix binding for the sender");
    assert_eq!((binding.username.as_str(), binding.key.as_str(), binding.chat.as_str()), ("ada", "sk-ragon-matrix", "matrix:!bob:node.tail.ts.net"));
    // The success notice, in the sender's room.
    let notices = strict.find("PUT", &format!("/rooms/{ROOM}/send/m.room.message/"));
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].body, json!({ "msgtype": "m.notice", "body": "Paired to ada on node-one. Send a message to start." }));
}
