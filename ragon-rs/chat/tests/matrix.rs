//! The Matrix adapter against a stand-in homeserver (an axum server on loopback): never tuwunel.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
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
struct Stand {
    calls: Arc<Mutex<Vec<(String, String, Value)>>>,
    syncs: Arc<Mutex<VecDeque<Value>>>,
    events: Arc<Mutex<u32>>,
    pairing_members: Arc<Mutex<Value>>,
    /// Set: the next message is refused with a rate limit, and this flag is raised with it.
    limit: Arc<Mutex<Option<Arc<AtomicBool>>>>,
}

impl Stand {
    /// How many people `/joined_members` names; 0: the homeserver gives no answer to it.
    fn people(&self, count: usize) {
        let joined: serde_json::Map<_, _> = (0..count).map(|n| (format!("@u{n}:x"), json!({}))).collect();
        *self.pairing_members.lock().unwrap() = if count == 0 { Value::Null } else { json!({ "joined": joined }) };
    }
    fn calls(&self, method: &str, path_part: &str) -> Vec<(String, Value)> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, p, _)| m == method && p.contains(path_part))
            .map(|(_, p, b)| (p.clone(), b.clone()))
            .collect()
    }
}

fn decode(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            out.push(u8::from_str_radix(&path[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

async fn handle(State(stand): State<Stand>, method: Method, uri: Uri, body: Bytes) -> (StatusCode, Json<Value>) {
    let path = decode(uri.path());
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    stand.calls.lock().unwrap().push((method.to_string(), path.clone(), body));
    if path.contains("/send/")
        && let Some(raised) = stand.limit.lock().unwrap().take()
    {
        raised.store(true, Ordering::SeqCst);
        return (StatusCode::TOO_MANY_REQUESTS, Json(json!({ "errcode": "M_LIMIT_EXCEEDED", "error": "Too Many Requests", "retry_after_ms": 300 })));
    }
    let answer = if path.ends_with("/sync") {
        let next = stand.syncs.lock().unwrap().pop_front();
        match next {
            Some(body) => body,
            None => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                json!({ "next_batch": "idle" })
            }
        }
    } else if path.ends_with("/joined_members") {
        stand.pairing_members.lock().unwrap().clone()
    } else if path.ends_with("/createRoom") {
        json!({ "room_id": "!dm:node.tail.ts.net" })
    } else if path.contains("/send/") {
        let mut n = stand.events.lock().unwrap();
        *n += 1;
        json!({ "event_id": format!("$e{n}") })
    } else if path.starts_with("/_matrix/media/v3/upload") {
        json!({ "content_uri": "mxc://node.tail.ts.net/up1" })
    } else if path.ends_with("/whoami") {
        json!({ "user_id": BOT })
    } else {
        json!({})
    };
    (StatusCode::OK, Json(answer))
}

/// Authenticated media: the bytes name the file, for the bot's token only.
async fn media(axum::extract::Path((server, media)): axum::extract::Path<(String, String)>, headers: axum::http::HeaderMap) -> (axum::http::StatusCode, Vec<u8>) {
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer bot-token") {
        return (axum::http::StatusCode::UNAUTHORIZED, Vec::new());
    }
    (axum::http::StatusCode::OK, format!("MEDIA:{server}/{media}").into_bytes())
}

async fn stand_in() -> (Stand, String) {
    let stand = Stand::default();
    let app = Router::new()
        .route("/_matrix/client/v1/media/download/{server}/{media}", axum::routing::get(media))
        .fallback(handle)
        .with_state(stand.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (stand, root)
}

fn setup(tag: &str, root: &str) -> (std::path::PathBuf, MatrixConfig) {
    let dir = std::env::temp_dir().join(format!("ragon-chat-mx-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let config = json!({ "homeserver": root, "server_name": "node.tail.ts.net", "user_id": BOT, "access_token": "bot-token", "allowed": [OWNER] });
    write_private(&MatrixConfig::path(&dir), &config.to_string()).unwrap();
    let mut bindings = ragon_chat::bindings::Bindings::default();
    bindings.bind("matrix", OWNER, ragon_chat::bindings::Binding { username: "ada".into(), key: "sk-ragon-test".into(), chat: "matrix:!dm:x".into() });
    bindings.save(&dir).unwrap();
    (dir.clone(), MatrixConfig::load(&dir).unwrap())
}

fn invite(room: &str, sender: &str, encrypted: bool) -> Value {
    let mut events = vec![json!({ "type": "m.room.member", "state_key": BOT, "sender": sender, "content": { "membership": "invite" } })];
    if encrypted {
        events.push(json!({ "type": "m.room.encryption", "state_key": "", "sender": sender, "content": { "algorithm": "m.megolm.v1.aes-sha2" } }));
    }
    json!({ "next_batch": "s2", "rooms": { "invite": { room: { "invite_state": { "events": events } } } } })
}

fn message(room: &str, sender: &str, body: &str) -> Value {
    json!({ "next_batch": "s3", "rooms": { "join": { room: {
        "summary": { "m.joined_member_count": 2 },
        "timeline": { "events": [{ "type": "m.room.message", "sender": sender, "event_id": "$m", "content": { "msgtype": "m.text", "body": body } }] },
    } } } })
}

#[tokio::test]
async fn invites_are_accepted_from_allowed_users_only_and_encrypted_rooms_refused() {
    let (stand, root) = stand_in().await;
    let (dir, config) = setup("invites", &root);
    let (hub, _inbound) = mpsc::unbounded_channel();
    let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, hub);
    syncer.handle(&config, &invite("!ok:x", OWNER, false), false).await;
    syncer.handle(&config, &invite("!stranger:x", "@eve:elsewhere", false), false).await;
    syncer.handle(&config, &invite("!secret:x", OWNER, true), false).await;
    let joins: Vec<String> = stand.calls("POST", "/join/").into_iter().map(|(p, _)| p).collect();
    assert_eq!(joins, vec!["/_matrix/client/v3/join/!ok:x", "/_matrix/client/v3/join/!secret:x"]);
    let leaves: Vec<String> = stand.calls("POST", "/leave").into_iter().map(|(p, _)| p).collect();
    assert_eq!(leaves, vec!["/_matrix/client/v3/rooms/!stranger:x/leave", "/_matrix/client/v3/rooms/!secret:x/leave"]);
    let notices = stand.calls("PUT", "/send/");
    assert_eq!(notices.len(), 1);
    assert!(notices[0].0.contains("!secret:x"));
    assert!(notices[0].1["body"].as_str().unwrap().contains("encrypted"));
}

/// Who invited the bot is read from the bot's own invite only: an allowed user's name on another
/// member event, on the bot's earlier leave, or on a state event of another type, never lets a
/// stranger's invite in.
#[tokio::test]
async fn only_the_bots_own_invite_names_the_inviter() {
    let (stand, root) = stand_in().await;
    let (dir, config) = setup("inviter", &root);
    let (hub, _inbound) = mpsc::unbounded_channel();
    let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, hub);
    let from_eve = json!({ "type": "m.room.member", "state_key": BOT, "sender": "@eve:elsewhere", "content": { "membership": "invite" } });
    let rooms = [
        ("!other-member:x", json!({ "type": "m.room.member", "state_key": "@friend:x", "sender": OWNER, "content": { "membership": "invite" } })),
        ("!old-leave:x", json!({ "type": "m.room.member", "state_key": BOT, "sender": OWNER, "content": { "membership": "leave" } })),
        ("!other-type:x", json!({ "type": "org.example.note", "state_key": BOT, "sender": OWNER, "content": { "membership": "invite" } })),
    ];
    for (room, decoy) in rooms {
        let body = json!({ "next_batch": "s2", "rooms": { "invite": { room: { "invite_state": { "events": [decoy, from_eve.clone()] } } } } });
        syncer.handle(&config, &body, false).await;
    }
    assert!(stand.calls("POST", "/join/").is_empty());
    let leaves: Vec<String> = stand.calls("POST", "/leave").into_iter().map(|(p, _)| p).collect();
    assert_eq!(leaves, vec!["/_matrix/client/v3/rooms/!other-member:x/leave", "/_matrix/client/v3/rooms/!old-leave:x/leave", "/_matrix/client/v3/rooms/!other-type:x/leave"]);
}

#[tokio::test]
async fn messages_from_allowed_users_reach_the_hub_after_the_first_sync() {
    let (stand, root) = stand_in().await;
    let (dir, config) = setup("messages", &root);
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, hub);
    // The first sync is history: not answered.
    syncer.handle(&config, &message("!dm:x", OWNER, "old question"), true).await;
    assert!(inbound.try_recv().is_err());
    syncer.handle(&config, &message("!dm:x", OWNER, "new question"), false).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "matrix:!dm:x".into(), text: "new question".into() });
    // The bot's own messages and other senders are ignored.
    syncer.handle(&config, &message("!dm:x", BOT, "an answer"), false).await;
    syncer.handle(&config, &message("!dm:x", "@eve:x", "hi"), false).await;
    assert!(inbound.try_recv().is_err());
    let _ = stand;
}

/// A sender whose pairing the upgrade dropped is told how to pair again once, and not again after
/// the bridge restarts: the hint is kept on disk.
#[tokio::test]
async fn an_unbound_sender_is_told_to_pair_once_even_across_a_restart() {
    let (stand, root) = stand_in().await;
    let (dir, config) = setup("unbound-hint", &root);
    std::fs::remove_file(dir.join("bindings.json")).unwrap();
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, hub.clone());
    syncer.handle(&config, &message("!dm:x", OWNER, "hello"), false).await;
    syncer.handle(&config, &message("!dm:x", OWNER, "hello again"), false).await;
    let (again, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, hub);
    again.handle(&config, &message("!dm:x", OWNER, "back"), false).await;
    assert!(inbound.try_recv().is_err());
    let notices = stand.calls("PUT", "/send/");
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].1["body"], ragon_chat::bindings::instruction("matrix"));
}

/// The bot never answers itself, even when its own account is on the allowed list by mistake: its
/// answers would come back as questions and it would talk to itself without end.
#[tokio::test]
async fn the_bots_own_messages_are_ignored_even_when_it_is_on_the_allowed_list() {
    let (stand, root) = stand_in().await;
    let (dir, mut config) = setup("own-echo", &root);
    config.allowed.push(BOT.to_string());
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, hub);
    syncer.handle(&config, &message("!dm:x", BOT, "an answer"), false).await;
    assert!(inbound.try_recv().is_err());
    syncer.handle(&config, &message("!dm:x", OWNER, "a question"), false).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "matrix:!dm:x".into(), text: "a question".into() });
    let _ = stand;
}

/// An image (with a caption, Matrix 1.10 style) is downloaded and reaches the hub as media; a
/// voice message is named as dropped.
#[tokio::test]
async fn images_and_audio_reach_the_hub_downloaded_and_video_is_named_as_dropped() {
    let (stand, root) = stand_in().await;
    let (dir, config) = setup("media", &root);
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, hub);
    let mut image = message("!dm:x", OWNER, "");
    image["rooms"]["join"]["!dm:x"]["timeline"]["events"][0]["content"] =
        json!({ "msgtype": "m.image", "body": "is this one quiet?", "filename": "shot.png", "url": "mxc://node.tail.ts.net/abc123", "info": { "mimetype": "image/png" } });
    syncer.handle(&config, &image, false).await;
    let Inbound::Media { chat, text, attachments, dropped } = inbound.try_recv().unwrap() else { panic!("not media") };
    assert_eq!((chat.as_str(), text.as_str()), ("matrix:!dm:x", "is this one quiet?"));
    assert_eq!((attachments[0].name.as_str(), attachments[0].mime.as_str()), ("shot.png", "image/png"));
    assert_eq!(attachments[0].bytes, b"MEDIA:node.tail.ts.net/abc123");
    assert!(dropped.is_empty());
    let mut audio = message("!dm:x", OWNER, "");
    audio["rooms"]["join"]["!dm:x"]["timeline"]["events"][0]["content"] = json!({ "msgtype": "m.audio", "body": "voice.ogg", "url": "mxc://node.tail.ts.net/v1" });
    syncer.handle(&config, &audio, false).await;
    let Inbound::Media { attachments, dropped, .. } = inbound.try_recv().unwrap() else { panic!("not media") };
    assert_eq!((attachments[0].name.as_str(), attachments[0].mime.as_str()), ("voice.ogg", "audio/ogg"));
    assert!(dropped.is_empty());
    let mut video = message("!dm:x", OWNER, "");
    video["rooms"]["join"]["!dm:x"]["timeline"]["events"][0]["content"] = json!({ "msgtype": "m.video", "body": "clip.mp4", "url": "mxc://node.tail.ts.net/c1" });
    syncer.handle(&config, &video, false).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Media { chat: "matrix:!dm:x".into(), text: String::new(), attachments: vec![], dropped: vec!["a video".into()] });
    let _ = stand;
}

#[tokio::test]
async fn a_room_with_a_third_member_or_encryption_is_left() {
    let (stand, root) = stand_in().await;
    let (dir, config) = setup("crowd", &root);
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, hub);
    let mut crowded = message("!crowd:x", OWNER, "hello all");
    crowded["rooms"]["join"]["!crowd:x"]["summary"]["m.joined_member_count"] = json!(3);
    syncer.handle(&config, &crowded, false).await;
    let mut encrypted = message("!enc:x", OWNER, "secret");
    encrypted["rooms"]["join"]["!enc:x"]["state"] = json!({ "events": [{ "type": "m.room.encryption", "state_key": "", "content": {} }] });
    syncer.handle(&config, &encrypted, false).await;
    assert!(inbound.try_recv().is_err());
    let leaves: Vec<String> = stand.calls("POST", "/leave").into_iter().map(|(p, _)| p).collect();
    assert_eq!(leaves, vec!["/_matrix/client/v3/rooms/!crowd:x/leave", "/_matrix/client/v3/rooms/!enc:x/leave"]);
}

#[tokio::test]
async fn answers_are_formatted_typing_is_renewed_and_reactions_answer_approvals() {
    let (stand, root) = stand_in().await;
    let (dir, config) = setup("render", &root);
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, hub);
    let chat = "matrix:!dm:x".to_string();
    renderer.render(Outbound::Draft { chat: chat.clone(), text: String::new() }).await;
    renderer.render(Outbound::Draft { chat: chat.clone(), text: "more".into() }).await;
    let typing = stand.calls("PUT", "/typing/");
    assert_eq!(typing.len(), 1, "typing is renewed every 20 s, not on every draft");
    assert_eq!(typing[0].0, format!("/_matrix/client/v3/rooms/!dm:x/typing/{BOT}"));
    assert_eq!(typing[0].1["typing"], true);
    renderer.render(Outbound::TurnEnded { chat: chat.clone() }).await;
    assert_eq!(stand.calls("PUT", "/typing/")[1].1, json!({ "typing": false }));

    renderer.render(Outbound::Message { chat: chat.clone(), markdown: "**Yes**: `ls`".into() }).await;
    let sent = stand.calls("PUT", "/send/m.room.message/");
    assert_eq!(sent[0].1["msgtype"], "m.text");
    assert_eq!(sent[0].1["body"], "**Yes**: `ls`");
    assert_eq!(sent[0].1["format"], "org.matrix.custom.html");
    assert_eq!(sent[0].1["formatted_body"], "<b>Yes</b>: <code>ls</code>");

    renderer
        .render(Outbound::Approval { chat: chat.clone(), id: "3".into(), text: "Run `make`?".into(), options: vec!["Approve once".into(), "Decline".into()] })
        .await;
    let approval_event = format!("$e{}", stand.calls("PUT", "/send/").len());
    let reaction = |key: &str| {
        json!({ "next_batch": "s9", "rooms": { "join": { "!dm:x": {
            "summary": { "m.joined_member_count": 2 },
            "timeline": { "events": [{ "type": "m.reaction", "sender": OWNER, "content": { "m.relates_to": { "rel_type": "m.annotation", "event_id": approval_event, "key": key } } }] },
        } } } })
    };
    syncer.handle(&config, &reaction("🎉"), false).await;
    assert!(inbound.try_recv().is_err());
    syncer.handle(&config, &reaction("❌"), false).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Answer { chat: chat.clone(), approval: "3".into(), choice: 1 });
    renderer.render(Outbound::ApprovalClosed { chat: chat.clone(), id: "3".into(), outcome: "Declined.".into() }).await;
    // Closed: a late reaction finds nothing.
    syncer.handle(&config, &reaction("✅"), false).await;
    assert!(inbound.try_recv().is_err());
}

#[tokio::test]
async fn the_bridge_opens_a_room_per_allowed_user_and_keeps_its_place() {
    let (stand, root) = stand_in().await;
    let (dir, _config) = setup("run", &root);
    // A room left over from a user who is no longer allowed.
    let mut stale = MatrixState::load(&dir);
    stale.rooms.insert("@gone:node.tail.ts.net".to_string(), "!old:node.tail.ts.net".to_string());
    stale.save(&dir).unwrap();
    stand.syncs.lock().unwrap().push_back(json!({ "next_batch": "s1" }));
    let (hub, _inbound) = mpsc::unbounded_channel();
    let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, hub);
    let task = tokio::spawn(syncer.run());
    for _ in 0..100 {
        if MatrixState::load(&dir).next_batch.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Turning Matrix off ends the loop.
    std::fs::remove_file(MatrixConfig::path(&dir)).unwrap();
    tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap();
    let state = MatrixState::load(&dir);
    assert_eq!(state.rooms.get(OWNER).map(String::as_str), Some("!dm:node.tail.ts.net"));
    assert!(!state.rooms.contains_key("@gone:node.tail.ts.net"), "a user no longer allowed loses their room");
    assert!(state.next_batch.is_some());
    let created = stand.calls("POST", "/createRoom");
    assert_eq!(created.len(), 1, "one room per user, not one per sync");
    assert_eq!(created[0].1, json!({ "is_direct": true, "preset": "private_chat", "invite": [OWNER], "name": "Ragon" }));
    // The second sync continues from where the first ended.
    let syncs = stand.calls("GET", "/sync");
    assert!(syncs.len() >= 2);
    let auth_ok = stand.calls.lock().unwrap().iter().all(|(_, p, _)| !p.contains("bot-token"));
    assert!(auth_ok, "the token goes in a header, never in a path");
}

#[tokio::test]
async fn a_file_is_uploaded_and_sent_as_a_file_message() {
    let (stand, root) = stand_in().await;
    let (dir, _config) = setup("file", &root);
    let (hub, _inbound) = mpsc::unbounded_channel();
    let (_, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, hub);
    renderer.render(Outbound::File { chat: "matrix:!dm:x".into(), name: "report.md".into(), bytes: b"# r".to_vec() }).await;
    assert_eq!(stand.calls("POST", "/_matrix/media/v3/upload").len(), 1);
    let sent = stand.calls("PUT", "/send/m.room.message/");
    assert_eq!(sent[0].1, json!({ "msgtype": "m.file", "body": "report.md", "filename": "report.md", "url": "mxc://node.tail.ts.net/up1", "info": { "size": 3 } }));
}


/// Without accounts the `allowed` list alone admits a sender, as in 0.9.7; with accounts an
/// allowed sender also needs a binding.
#[tokio::test]
async fn without_accounts_the_allowed_list_alone_admits_a_sender() {
    const BOB: &str = "@bob:node.tail.ts.net";
    let (stand, root) = stand_in().await;
    let (dir, _) = setup("legacy", &root);
    let config = json!({ "homeserver": root, "server_name": "node.tail.ts.net", "user_id": BOT, "access_token": "bot-token", "allowed": [OWNER, BOB] });
    write_private(&MatrixConfig::path(&dir), &config.to_string()).unwrap();
    let config = MatrixConfig::load(&dir).unwrap();
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, hub.clone());
    syncer.handle(&config, &message("!bob:x", BOB, "with accounts"), false).await;
    assert!(inbound.try_recv().is_err());
    let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, hub);
    let syncer = syncer.with_accounts(false);
    syncer.handle(&config, &message("!bob:x", BOB, "without accounts"), false).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "matrix:!bob:x".into(), text: "without accounts".into() });
    let _ = stand;
}

#[tokio::test]
async fn node_pairing_requires_the_bound_private_room_and_accepts_a_check_mark_with_selector() {
    let (stand, root) = stand_in().await;
    let (dir, config) = setup("node-pair-reaction", &root);
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, hub);
    let chat = "matrix:!dm:x".to_string();
    let id = "f0410123456789abcdef".to_string();
    let crowded = json!({ "joined": { (BOT): {}, (OWNER): {}, "@guest:x": {} } });
    *stand.pairing_members.lock().unwrap() = crowded.clone();
    let prompt = Outbound::NodePairApproval {
        chat: chat.clone(), identity: OWNER.into(), id: id.clone(), text: "Compare 123 456".into(),
    };
    renderer.render(prompt.clone()).await;
    assert!(stand.calls("PUT", "/send/").is_empty());

    let private = json!({ "joined": { (BOT): {}, (OWNER): {} } });
    *stand.pairing_members.lock().unwrap() = private.clone();
    renderer.render(prompt).await;
    let sent = stand.calls("PUT", "/send/m.room.message/");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1["body"], "Compare 123 456\n\nReact ✅ to approve.");

    let reaction = |sender: &str, key: &str| json!({
        "rooms": { "join": { "!dm:x": { "timeline": { "events": [{
            "type": "m.reaction", "sender": sender,
            "content": { "m.relates_to": { "rel_type": "m.annotation", "event_id": "$e1", "key": key } }
        }] } } } }
    });
    syncer.handle(&config, &reaction("@guest:x", "✅"), false).await;
    syncer.handle(&config, &reaction(OWNER, "👍"), false).await;
    *stand.pairing_members.lock().unwrap() = crowded;
    syncer.handle(&config, &reaction(OWNER, "✅"), false).await;
    assert!(inbound.try_recv().is_err());

    *stand.pairing_members.lock().unwrap() = private;
    let check = reaction(OWNER, "✅\u{fe0f}");
    syncer.handle(&config, &check, false).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::NodePairAnswer {
        chat: chat.clone(), identity: OWNER.into(), approval: id.clone(), choice: 0,
    });
    renderer.render(Outbound::ApprovalClosed { chat, id, outcome: "Approved.".into() }).await;
    syncer.handle(&config, &check, false).await;
    assert!(inbound.try_recv().is_err());
}

// ---- rooms with more than one person (MESSENGER_GROUPS) ----

const ROOM: &str = "!room:x";
const MEMBER: &str = "@bo:node.tail.ts.net";

/// New events of a room as `/sync` gives them later on: with no member count.
fn news(room: &str, events: Value) -> Value {
    json!({ "next_batch": "s4", "rooms": { "join": { room: { "timeline": { "events": events } } } } })
}

fn said(sender: &str, content: Value) -> Value {
    json!([{ "type": "m.room.message", "sender": sender, "event_id": "$m", "content": content }])
}

/// A message that mentions the bot the way Element writes it.
fn tag(text: &str) -> Value {
    json!({ "msgtype": "m.text", "body": format!("Ragon: {text}"), "format": "org.matrix.custom.html",
        "formatted_body": format!("<a href=\"https://matrix.to/#/{BOT}\">Ragon</a>: {text}"), "m.mentions": { "user_ids": [BOT] } })
}

fn group(sender: &str, text: &str) -> Inbound {
    Inbound::Group { chat: format!("matrix:{ROOM}"), sender: sender.into(), tagged: true, text: text.into() }
}

#[test]
fn matrix_groups_need_both_switches_on() {
    let on = |text: &str| ragon_chat::cli::groups_on(text, "matrix_groups");
    assert!(!on(""));
    assert!(!on("[features]\nmessenger_groups = true\n"));
    assert!(!on("[chat]\nmatrix_groups = true\n"));
    assert!(!on("[features]\nmessenger_groups = true\n[chat]\ntelegram_groups = true\n"));
    assert!(on("[features]\nmessenger_groups = true\n[chat]\nmatrix_groups = true\n"));
}

#[tokio::test]
async fn with_groups_on_a_room_is_kept_and_only_words_to_the_bot_are_read() {
    let (stand, root) = stand_in().await;
    stand.people(3);
    let (dir, config) = setup("group-tags", &root);
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, hub);
    let syncer = syncer.with_groups(true);
    let encoded = format!("<a href=\"https://matrix.to/#/{}\">Ragon</a> hi", ragon_chat::matrix::encode(BOT));
    let mut edit = tag("again");
    edit["m.relates_to"] = json!({ "rel_type": "m.replace", "event_id": "$m" });
    for (content, read) in [
        (tag("what is rust"), Some("what is rust")),
        (json!({ "msgtype": "m.text", "body": "Ragon hi", "formatted_body": encoded, "m.mentions": { "user_ids": [BOT] } }), Some("hi")),
        (json!({ "msgtype": "m.text", "body": format!("hey [Ragon](https://matrix.to/#/{BOT}), help"), "formatted_body": format!("hey <a href=\"https://matrix.to/#/{BOT}\">Ragon</a>, help"), "m.mentions": { "user_ids": [BOT] } }), Some("hey help")),
        // A reply to the bot: clients name it in the mentions, and older ones quote it above.
        (json!({ "msgtype": "m.text", "body": "> <@ragon> earlier\n\nand then?", "m.mentions": { "user_ids": [BOT] } }), Some("and then?")),
        // A client that sends no mentions at all: the bot's whole id counts, its name does not.
        (json!({ "msgtype": "m.text", "body": format!("{BOT}: hello") }), Some("hello")),
        (json!({ "msgtype": "m.text", "body": "Ragon: hello" }), None),
        (json!({ "msgtype": "m.text", "body": format!("I asked {BOT} before"), "m.mentions": {} }), None),
        (json!({ "msgtype": "m.text", "body": "just talking", "m.mentions": { "user_ids": [OWNER] } }), None),
        (json!({ "msgtype": "m.text", "body": "all of you", "m.mentions": { "room": true } }), None),
        (json!({ "msgtype": "m.notice", "body": "Ragon: from another bot", "m.mentions": { "user_ids": [BOT] } }), None),
        (json!({ "msgtype": "m.file", "body": "x.pdf", "url": "mxc://x/y", "m.mentions": { "user_ids": [BOT] } }), None),
        (edit, None),
    ] {
        syncer.handle(&config, &news(ROOM, said(MEMBER, content.clone())), false).await;
        assert_eq!(inbound.try_recv().ok(), read.map(|text| group(MEMBER, text)), "{content}");
    }
    syncer.handle(&config, &news(ROOM, said(MEMBER, tag("/stop"))), false).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::GroupStop { chat: format!("matrix:{ROOM}"), sender: MEMBER.into() });
    // The bot's own words, and everything before the first sync, are nobody's.
    syncer.handle(&config, &news(ROOM, said(BOT, tag("hi"))), false).await;
    syncer.handle(&config, &news(ROOM, said(MEMBER, tag("old"))), true).await;
    assert!(inbound.try_recv().is_err());
    assert!(stand.calls("POST", "/leave").is_empty());
    assert!(stand.calls("PUT", "/send/").is_empty());
    // The owner's words in the room did not move their direct chat's pairing there.
    syncer.handle(&config, &news(ROOM, said(OWNER, tag("hi"))), false).await;
    assert_eq!(inbound.try_recv().unwrap(), group(OWNER, "hi"));
    assert_eq!(ragon_chat::bindings::Bindings::load(&dir).get("matrix", OWNER).unwrap().chat, "matrix:!dm:x");
}

/// The homeserver counts a room's members in `/sync` only when that changes, so after a restart a
/// group looks like a direct chat: the bot asks, and reads nothing when it gets no answer.
#[tokio::test]
async fn a_room_is_not_taken_for_a_direct_chat_when_its_member_count_is_missing() {
    let (stand, root) = stand_in().await;
    let (dir, config) = setup("group-count", &root);
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, hub);
    let syncer = syncer.with_groups(true);
    let words = || news(ROOM, said(OWNER, json!({ "msgtype": "m.text", "body": "salary is 100" })));
    for people in [0, 3] {
        stand.people(people);
        syncer.handle(&config, &words(), false).await;
        assert!(inbound.try_recv().is_err(), "{people} people");
    }
    stand.people(2);
    syncer.handle(&config, &words(), false).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: format!("matrix:{ROOM}"), text: "salary is 100".into() });
}

/// The direct chat's thread, approvals and notices are one person's: with others in it, it is left
/// even when the owner allowed it as a group, and nothing said there is read.
#[tokio::test]
async fn a_direct_chat_never_becomes_a_group() {
    use ragon_chat::groups::{Change, Groups};
    let (stand, root) = stand_in().await;
    let (dir, config) = setup("group-direct", &root);
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, hub);
    let syncer = syncer.with_groups(true);
    assert!(Groups::apply(&dir, &Change::Allow { chat: "matrix:!dm:x", name: "Mine" }).unwrap());
    // Two people: still the direct chat.
    stand.people(2);
    syncer.handle(&config, &news("!dm:x", said(OWNER, json!({ "msgtype": "m.text", "body": "hi" }))), false).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "matrix:!dm:x".into(), text: "hi".into() });
    // A third joins: on the join itself, on the first sync, and when only the homeserver knows it.
    let joined = json!({ "next_batch": "s5", "rooms": { "join": { "!dm:x": { "summary": { "m.joined_member_count": 3 }, "timeline": { "events": [] } } } } });
    syncer.handle(&config, &joined, false).await;
    syncer.handle(&config, &joined, true).await;
    stand.people(3);
    syncer.handle(&config, &news("!dm:x", said(MEMBER, tag("what did they ask you?"))), false).await;
    assert!(inbound.try_recv().is_err());
    assert_eq!(stand.calls("POST", "/leave").iter().filter(|(path, _)| path.contains("!dm:x")).count(), 3);
    let notice = stand.calls("PUT", "/send/")[0].1["body"].as_str().unwrap().to_string();
    assert!(notice.contains("direct chat") && notice.contains("another room"), "{notice}");
}

/// The whole way: a tag, the hub, an approval in the room, and who may answer it with a reaction.
#[tokio::test]
async fn a_named_member_gives_the_room_a_task_and_approves_it_with_a_reaction() {
    use ragon_chat::agent::{AgentCommand, AgentHandle};
    use ragon_chat::groups::{Change, Folder, Groups};
    use ragon_chat::hub::{Hub, HubConfig};

    let (stand, root) = stand_in().await;
    stand.people(3);
    let (dir, config) = setup("group-hub", &root);
    let (to_hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, to_hub);
    let syncer = syncer.with_groups(true);
    let (agent, mut commands) = AgentHandle::channel();
    let (asked, mut requests) = mpsc::unbounded_channel();
    let (answered, mut responses) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            match command {
                AgentCommand::Request { method, params, reply, .. } => {
                    let result = match method.as_str() {
                        "thread/start" => json!({ "thread": { "id": "th1" } }),
                        "turn/start" => json!({ "turn": { "id": "tu1", "status": "inProgress", "items": [] } }),
                        _ => json!({}),
                    };
                    asked.send((method, params)).unwrap();
                    let _ = reply.send(Ok(result));
                }
                AgentCommand::Web { path, reply, .. } => {
                    let thread = path.strip_prefix("/api/airgapped?thread=").unwrap_or_default().to_string();
                    let _ = reply.send(Ok(json!({ "thread": thread, "level": "off" })));
                }
                AgentCommand::Respond { id, result } => answered.send((id, result)).unwrap(),
                _ => {}
            }
        }
    });
    let mut hub_config = HubConfig::new(dir.clone());
    hub_config.messenger_groups = true;
    let mut hub = Hub::new(hub_config, agent, Box::new(|| false));
    let (out, mut shown) = mpsc::unbounded_channel();
    hub.add_adapter("matrix", out);
    let notices = || stand.calls("PUT", "/send/").into_iter().map(|(_, body)| body["body"].as_str().unwrap_or_default().to_string()).collect::<Vec<_>>();

    // A room the owner has not allowed: one line with the command that allows it.
    syncer.handle(&config, &news(ROOM, said(MEMBER, tag("hi"))), false).await;
    hub.on_inbound(inbound.try_recv().unwrap()).await;
    renderer.render(shown.try_recv().unwrap()).await;
    assert!(notices()[0].contains(&format!("ragon chat matrix group allow '{ROOM}'`")), "{:?}", notices());

    let chat = format!("matrix:{ROOM}");
    let checkout = dir.join("checkout");
    std::fs::create_dir_all(&checkout).unwrap();
    let folder = Folder { repo: "team/site".into(), path: checkout.display().to_string() };
    for change in [Change::Allow { chat: &chat, name: "Team" }, Change::AddMember { chat: &chat, user: MEMBER }, Change::SetFolder { chat: &chat, folder: &folder }] {
        assert!(Groups::apply(&dir, &change).unwrap());
    }
    syncer.handle(&config, &news(ROOM, said(MEMBER, tag("run the tests"))), false).await;
    hub.on_inbound(inbound.try_recv().unwrap()).await;
    let started: Vec<(String, Value)> = std::iter::from_fn(|| requests.try_recv().ok()).collect();
    assert_eq!(started.iter().find(|(method, _)| method == "turn/start").unwrap().1["input"][0]["text"], "run the tests");
    assert_eq!(started.iter().find(|(method, _)| method == "thread/start").unwrap().1["cwd"], folder.path);

    hub.on_event(json!({ "id": 61, "method": "item/commandExecution/requestApproval", "params": { "threadId": "th1", "turnId": "tu1", "command": "make test", "cwd": folder.path } })).await;
    while let Ok(out) = shown.try_recv() {
        renderer.render(out).await;
    }
    assert!(notices().last().unwrap().contains("make test"), "{:?}", notices());
    let event = format!("$e{}", stand.calls("PUT", "/send/").len());
    let reaction = |sender: &str| news(ROOM, json!([{ "type": "m.reaction", "sender": sender, "content": { "m.relates_to": { "rel_type": "m.annotation", "event_id": event, "key": "✅" } } }]));
    syncer.handle(&config, &reaction("@eve:elsewhere"), false).await;
    hub.on_inbound(inbound.try_recv().unwrap()).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(responses.try_recv().is_err(), "a stranger's reaction approves nothing");
    syncer.handle(&config, &reaction(MEMBER), false).await;
    hub.on_inbound(inbound.try_recv().unwrap()).await;
    let (id, result) = tokio::time::timeout(Duration::from_secs(5), responses.recv()).await.unwrap().unwrap();
    assert_eq!((id, &result["decision"]), (json!(61), &json!("accept")));
    // The owner, paired in their direct chat, needs no naming to give orders in the room.
    syncer.handle(&config, &news(ROOM, said(OWNER, tag("/stop"))), false).await;
    hub.on_inbound(inbound.try_recv().unwrap()).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(std::iter::from_fn(|| requests.try_recv().ok()).any(|(method, _)| method == "turn/interrupt"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Matrix stays on this machine, so the air gap that comes on while its rate limit is waited out
/// withholds nothing: the answer is sent after the wait, and the next question is answered too.
#[tokio::test]
async fn a_rate_limited_answer_is_still_sent_when_the_air_gap_comes_on_during_the_wait() {
    use ragon_chat::agent::{AgentCommand, AgentHandle};
    use ragon_chat::hub::{Hub, HubConfig};

    let (stand, root) = stand_in().await;
    let (dir, _config) = setup("gap", &root);
    let (to_hub, _inbound) = mpsc::unbounded_channel();
    let (_syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, to_hub);
    let (agent, mut commands) = AgentHandle::channel();
    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            if let AgentCommand::Request { method, reply, .. } = command {
                let _ = reply.send(Ok(match method.as_str() {
                    "thread/start" => json!({ "thread": { "id": "th1" } }),
                    "turn/start" => json!({ "turn": { "id": "tu1", "status": "inProgress", "items": [] } }),
                    _ => json!({}),
                }));
            }
        }
    });
    let gap = Arc::new(AtomicBool::new(false));
    let read = gap.clone();
    let mut hub = Hub::new(HubConfig::new(dir.clone()), agent, Box::new(move || read.load(Ordering::SeqCst)));
    let (out, mut shown) = mpsc::unbounded_channel();
    hub.add_adapter("matrix", out);
    *stand.limit.lock().unwrap() = Some(gap.clone());
    for text in ["The first answer.", "The second answer."] {
        hub.on_inbound(Inbound::Text { chat: "matrix:!dm:x".into(), text: "a question".into() }).await;
        let item = json!({ "type": "agentMessage", "id": "a", "text": text, "phase": "final_answer" });
        hub.on_event(json!({ "method": "item/completed", "params": { "threadId": "th1", "turnId": "tu1", "item": item } })).await;
        hub.on_tick();
        hub.on_event(json!({ "method": "turn/completed", "params": { "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": [] } } })).await;
        while let Ok(out) = shown.try_recv() {
            renderer.render(out).await;
        }
    }
    assert!(gap.load(Ordering::SeqCst), "the air gap came on with the rate limit");
    let sent: Vec<String> = stand.calls("PUT", "/send/").into_iter().map(|(_, body)| body["body"].as_str().unwrap_or_default().to_string()).collect();
    assert_eq!(sent, ["The first answer.", "The first answer.", "The second answer."], "refused once, sent after the wait, and the next one");
    std::fs::remove_dir_all(dir).unwrap();
}
