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
const EVE: &str = "@eve:elsewhere";

/// Who can read the stand-in's rooms, all of them alike: what `/state` and `/joined_members` say.
struct Who {
    people: Vec<(String, &'static str)>,
    join_rule: &'static str,
    history: String,
    /// Whether the bot may change the history setting.
    bot_may_set: bool,
    /// The homeserver gives no answer to who is in a room.
    silent: bool,
    /// Once a request whose path has this in it arrived, Eve is invited.
    eve_after: Option<&'static str>,
}

impl Default for Who {
    fn default() -> Who {
        Who { people: vec![(BOT.into(), "join"), (OWNER.into(), "join")], join_rule: "invite", history: "shared".into(), bot_may_set: true, silent: false, eve_after: None }
    }
}

type RequestHook = Box<dyn FnMut(&str) + Send>;

#[derive(Clone, Default)]
struct Stand {
    calls: Arc<Mutex<Vec<(String, String, Value)>>>,
    syncs: Arc<Mutex<VecDeque<Value>>>,
    events: Arc<Mutex<u32>>,
    who: Arc<Mutex<Who>>,
    /// Set: the next message is refused with a rate limit, and this flag is raised with it.
    limit: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    /// How many of the next messages the homeserver refuses with a 503.
    unavailable: Arc<Mutex<u32>>,
    /// The errcode of those 503s, when not the server's timeout.
    unavailable_as: Arc<Mutex<Option<&'static str>>>,
    before_reply: Arc<Mutex<Option<RequestHook>>>,
}

impl Stand {
    /// How many people are in the room, the bot and the owner first; 0: the homeserver does not say.
    fn people(&self, count: usize) {
        let mut who = self.who.lock().unwrap();
        who.silent = count == 0;
        who.people = [BOT.to_string(), OWNER.to_string()].into_iter().chain((2..count).map(|n| format!("@u{n}:x"))).map(|user| (user, "join")).collect();
    }
    fn set(&self, people: &[(&str, &'static str)]) {
        self.who.lock().unwrap().people = people.iter().map(|(user, is)| (user.to_string(), *is)).collect();
    }
    fn state(&self) -> Value {
        let who = self.who.lock().unwrap();
        if who.silent {
            return Value::Null;
        }
        let mut state: Vec<Value> = who.people.iter().map(|(user, is)| json!({ "type": "m.room.member", "state_key": user, "content": { "membership": is } })).collect();
        state.push(json!({ "type": "m.room.join_rules", "state_key": "", "content": { "join_rule": who.join_rule } }));
        state.push(json!({ "type": "m.room.history_visibility", "state_key": "", "content": { "history_visibility": who.history } }));
        json!(state)
    }
    fn joined(&self) -> Value {
        let who = self.who.lock().unwrap();
        let joined: serde_json::Map<_, _> = who.people.iter().filter(|(_, is)| *is == "join").map(|(user, _)| (user.clone(), json!({}))).collect();
        if who.silent { Value::Null } else { json!({ "joined": joined }) }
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
    stand.calls.lock().unwrap().push((method.to_string(), path.clone(), body.clone()));
    if let Some(hook) = stand.before_reply.lock().unwrap().as_mut() {
        hook(&path);
    }
    {
        let mut who = stand.who.lock().unwrap();
        if who.eve_after.is_some_and(|part| path.contains(part)) {
            who.eve_after = None;
            who.people.push((EVE.into(), "invite"));
        }
        if path.contains("/state/m.room.history_visibility") && method == Method::PUT {
            if !who.bot_may_set {
                return (StatusCode::FORBIDDEN, Json(json!({ "errcode": "M_FORBIDDEN", "error": "not allowed" })));
            }
            who.history = body["history_visibility"].as_str().unwrap_or_default().to_string();
        }
    }
    if path.contains("/send/")
        && let Some(raised) = stand.limit.lock().unwrap().take()
    {
        raised.store(true, Ordering::SeqCst);
        return (StatusCode::TOO_MANY_REQUESTS, Json(json!({ "errcode": "M_LIMIT_EXCEEDED", "error": "Too Many Requests", "retry_after_ms": 300 })));
    }
    // A part the homeserver refuses for good.
    if path.contains("/send/") && body["body"].as_str().is_some_and(|text| text.contains("TOOBIG")) {
        return (StatusCode::BAD_REQUEST, Json(json!({ "errcode": "M_TOO_LARGE" })));
    }
    if path.contains("/send/") {
        let mut unavailable = stand.unavailable.lock().unwrap();
        if *unavailable > 0 {
            *unavailable -= 1;
            return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "errcode": stand.unavailable_as.lock().unwrap().unwrap_or("M_SERVER_TIMEOUT") })));
        }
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
        stand.joined()
    } else if path.ends_with("/state") {
        stand.state()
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

#[tokio::test]
async fn resumed_sync_skips_messages_from_before_bridge_start() {
    let (stand, root) = stand_in().await;
    let (dir, config) = setup("resumed-sync", &root);
    let before_start = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        - 3_600_000;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, _) =
        ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, hub);
    let after_start = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 1_000;

    let mut batch = message("!dm:x", OWNER, "question sent while the bridge was off");
    let events = batch["rooms"]["join"]["!dm:x"]["timeline"]["events"]
        .as_array_mut()
        .unwrap();
    events[0]["origin_server_ts"] = json!(before_start);
    events.push(json!({
        "type": "m.room.message",
        "sender": OWNER,
        "event_id": "$live",
        "origin_server_ts": after_start,
        "content": { "msgtype": "m.text", "body": "question sent after startup" },
    }));

    // A restart with a saved sync position reaches handle with first=false.
    syncer.handle(&config, &batch, false).await;
    drop(stand);
    let received: Vec<_> = std::iter::from_fn(|| inbound.try_recv().ok()).collect();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        received,
        vec![Inbound::Text {
            chat: "matrix:!dm:x".into(),
            text: "question sent after startup".into(),
        }],
    );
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

/// A pairing code the accounts server could not check (no primary reachable) is answered with the
/// shared CODE_NOT_CHECKED wording, which says the try was not counted (bug #2627).
#[tokio::test]
async fn an_unreachable_accounts_server_answers_with_the_code_not_checked_wording() {
    let (stand, root) = stand_in().await;
    let (dir, config) = setup("code-not-checked", &root);
    std::fs::remove_file(dir.join("bindings.json")).unwrap();
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, hub);
    syncer.handle(&config, &message("!dm:x", OWNER, "ABC234"), false).await;
    assert!(inbound.try_recv().is_err());
    let notices = stand.calls("PUT", "/send/");
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].1["body"], ragon_chat::bindings::CODE_NOT_CHECKED);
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
    let closed = json!([{ "type": "m.room.history_visibility", "state_key": "", "content": { "history_visibility": "invited" } }]);
    assert_eq!(created[0].1, json!({ "is_direct": true, "preset": "private_chat", "invite": [OWNER], "name": "Ragon", "initial_state": closed }));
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
    stand.set(&[(BOT, "join"), (BOB, "join")]);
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
    let crowded = [(BOT, "join"), (OWNER, "join"), ("@guest:x", "join")];
    let invited = [(BOT, "join"), (OWNER, "join"), ("@guest:x", "invite")];
    stand.set(&crowded);
    let prompt = Outbound::NodePairApproval {
        chat: chat.clone(), identity: OWNER.into(), id: id.clone(), text: "Compare 123 456".into(),
    };
    renderer.render(prompt.clone()).await;
    stand.set(&invited);
    renderer.render(prompt.clone()).await;
    assert!(stand.calls("PUT", "/send/").is_empty());

    let private = [(BOT, "join"), (OWNER, "join")];
    stand.set(&private);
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
    for people in [invited, crowded] {
        stand.set(&people);
        syncer.handle(&config, &reaction(OWNER, "✅"), false).await;
    }
    assert!(inbound.try_recv().is_err());

    stand.set(&private);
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
    stand.people(0);
    syncer.handle(&config, &words(), false).await;
    assert!(inbound.try_recv().is_err(), "nobody knows who reads it");
    stand.people(2);
    syncer.handle(&config, &words(), false).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: format!("matrix:{ROOM}"), text: "salary is 100".into() });
    stand.people(3);
    for room in [ROOM, "!team:x"] {
        syncer.handle(&config, &news(room, said(OWNER, json!({ "msgtype": "m.text", "body": "salary is 100" }))), false).await;
        assert!(inbound.try_recv().is_err(), "three people in {room}");
    }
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
                AgentCommand::Respond { id, result, sent } => {
                    answered.send((id, result)).unwrap();
                    if let Some(sent) = sent { let _ = sent.send(true); }
                }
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
    assert_eq!(started.iter().find(|(method, _)| method == "turn/start").unwrap().1["input"][0]["text"], "Member 1: run the tests");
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
    syncer.handle(&config, &news(ROOM, said(OWNER, tag("/STOP now"))), false).await;
    let stop = inbound.try_recv().unwrap();
    assert!(matches!(stop, Inbound::GroupStop { .. }));
    hub.on_inbound(stop).await;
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

// ---- who can read a room (tracker #1285) ----

const DM: &str = "!dm:x";
const BOTH: [(&str, &str); 2] = [(BOT, "join"), (OWNER, "join")];

struct Rig {
    stand: Stand,
    dir: std::path::PathBuf,
    config: MatrixConfig,
    syncer: ragon_chat::matrix::Syncer,
    renderer: ragon_chat::matrix::Renderer,
    inbound: mpsc::UnboundedReceiver<Inbound>,
}

async fn rig(tag: &str, groups: bool) -> Rig {
    let (stand, root) = stand_in().await;
    let (dir, config) = setup(tag, &root);
    let (hub, inbound) = mpsc::unbounded_channel();
    let (syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, hub);
    Rig { stand, dir, config, syncer: syncer.with_groups(groups), renderer, inbound }
}

impl Rig {
    async fn says(&self, room: &str, sender: &str, body: &str) {
        self.syncer.handle(&self.config, &news(room, said(sender, json!({ "msgtype": "m.text", "body": body }))), false).await;
    }
    fn heard(&mut self) -> Vec<Inbound> {
        std::iter::from_fn(|| self.inbound.try_recv().ok()).collect()
    }
    fn left(&self, room: &str) -> usize {
        self.stand.calls("POST", "/leave").iter().filter(|(path, _)| path.contains(room)).count()
    }
    fn sent(&self) -> Vec<String> {
        self.stand.calls("PUT", "/send/").into_iter().map(|(_, body)| body["body"].as_str().unwrap_or_default().to_string()).collect()
    }
    fn paired_in(&self) -> String {
        ragon_chat::bindings::Bindings::load(&self.dir).get("matrix", OWNER).unwrap().chat.clone()
    }
}

fn member(who: &str, sender: &str, is: &str) -> Value {
    json!({ "type": "m.room.member", "state_key": who, "sender": sender, "content": { "membership": is } })
}

fn text(room: &str, text: &str) -> Inbound {
    Inbound::Text { chat: format!("matrix:{room}"), text: text.into() }
}

/// The joined count stays two while a third person is only invited, with groups off and on.
#[tokio::test]
async fn a_private_message_is_not_read_while_somebody_else_is_invited() {
    for groups in [false, true] {
        let mut rig = rig(&format!("invited-{groups}"), groups).await;
        rig.stand.set(&[(BOT, "join"), (OWNER, "join"), (EVE, "invite")]);
        rig.syncer.handle(&rig.config, &message(DM, OWNER, "something private"), false).await;
        assert!(rig.heard().is_empty(), "groups {groups}");
        assert_eq!(rig.left(DM), 1, "groups {groups}");
        rig.syncer.handle(&rig.config, &news(DM, json!([member(EVE, OWNER, "invite")])), false).await;
        assert_eq!(rig.left(DM), 2, "the invitation alone is enough");
    }
}

/// In a new room the owner writes before the others accept: they will read the answer.
#[tokio::test]
async fn a_new_room_with_invited_people_is_a_group_and_the_pairing_stays() {
    let mut rig = rig("invited-room", true).await;
    rig.stand.set(&[(BOT, "join"), (OWNER, "join"), (MEMBER, "invite")]);
    rig.says(ROOM, OWNER, "hello all").await;
    rig.syncer.handle(&rig.config, &news(ROOM, said(OWNER, tag("hello"))), false).await;
    assert_eq!(rig.heard(), [group(OWNER, "hello")]);
    assert_eq!((rig.paired_in().as_str(), rig.left(ROOM)), ("matrix:!dm:x", 0));
    // It stays a group when the others are gone again.
    rig.stand.set(&BOTH);
    rig.says(ROOM, OWNER, "alone again").await;
    assert!(rig.heard().is_empty());
}

/// The owner left a room and comes back: it is still their direct chat, and what they wrote before
/// they left is not answered into the empty room.
#[tokio::test]
async fn a_room_the_owner_left_is_theirs_when_they_return() {
    let mut rig = rig("returned", true).await;
    rig.stand.set(&[(BOT, "join"), (OWNER, "leave")]);
    rig.says(DM, OWNER, "bye").await;
    assert_eq!((rig.heard(), rig.sent(), rig.left(DM)), (vec![], vec![], 0));
    rig.stand.set(&BOTH);
    rig.says(DM, OWNER, "back").await;
    assert_eq!(rig.heard(), [text(DM, "back")]);
}

/// Joining a room, or inviting somebody to it, is not a conversation yet.
#[tokio::test]
async fn joining_and_inviting_do_not_move_the_pairing() {
    let mut rig = rig("members-only", true).await;
    rig.syncer.handle(&rig.config, &news(ROOM, json!([member(OWNER, OWNER, "join")])), false).await;
    assert_eq!((rig.paired_in().as_str(), rig.heard()), ("matrix:!dm:x", vec![]));
    rig.says(ROOM, OWNER, "over here").await;
    assert_eq!((rig.paired_in(), rig.heard()), (format!("matrix:{ROOM}"), vec![text(ROOM, "over here")]));
}

/// The one a direct room is with can leave after somebody else came: two people are not proof.
#[tokio::test]
async fn whoever_takes_the_owners_place_reads_and_asks_nothing() {
    let mut rig = rig("replaced", false).await;
    rig.config.allowed.push(EVE.into());
    write_private(&MatrixConfig::path(&rig.dir), &json!({ "homeserver": rig.config.homeserver, "user_id": BOT, "access_token": "bot-token", "allowed": [OWNER, EVE] }).to_string()).unwrap();
    rig.syncer = rig.syncer.with_accounts(false);
    rig.stand.set(&[(BOT, "join"), (OWNER, "leave"), (EVE, "join")]);
    rig.renderer.render(Outbound::Message { chat: "matrix:!dm:x".into(), markdown: "private".into() }).await;
    assert_eq!(rig.sent(), Vec::<String>::new());
    rig.says(DM, EVE, "what was it?").await;
    assert_eq!((rig.heard(), rig.left(DM)), (vec![], 1));
}

/// Every way a private room can have, or come to have, another reader.
fn others() -> Vec<(&'static str, Who)> {
    let who = Who::default;
    let with = |user: &str, is: &'static str| [(BOT.to_string(), "join"), (OWNER.to_string(), "join"), (user.to_string(), is)].to_vec();
    vec![
        ("a third person", Who { people: with(EVE, "join"), ..who() }),
        ("an invited person", Who { people: with(EVE, "invite"), ..who() }),
        ("the owner's place taken", Who { people: vec![(BOT.into(), "join"), (EVE.into(), "join")], ..who() }),
        ("a room anybody may join", Who { join_rule: "public", ..who() }),
        ("a room the members of another may join", Who { join_rule: "restricted", ..who() }),
        ("history for people who join later", Who { bot_may_set: false, ..who() }),
        ("history for the whole world", Who { history: "world_readable".into(), bot_may_set: false, ..who() }),
        ("no answer from the homeserver", Who { silent: true, ..who() }),
    ]
}

#[tokio::test]
async fn nothing_private_is_sent_where_somebody_else_can_read_it() {
    let chat = || "matrix:!dm:x".to_string();
    let private = || {
        vec![
            Outbound::Message { chat: chat(), markdown: "private".into() },
            Outbound::Notice { chat: chat(), text: "private".into() },
            Outbound::Approval { chat: chat(), id: "3".into(), text: "private".into(), options: vec!["Approve once".into(), "Decline".into()] },
            Outbound::ApprovalClosed { chat: chat(), id: "3".into(), outcome: "private".into() },
            Outbound::File { chat: chat(), name: "private".into(), bytes: b"private".to_vec() },
        ]
    };
    for (n, (why, who)) in others().into_iter().enumerate() {
        let rig = rig(&format!("out-{n}"), false).await;
        *rig.stand.who.lock().unwrap() = who;
        for out in private() {
            rig.renderer.render(out).await;
        }
        assert_eq!(rig.sent(), Vec::<String>::new(), "{why}");
    }
    let rig = rig("out-private", false).await;
    for out in private() {
        rig.renderer.render(out).await;
    }
    assert_eq!(rig.sent().len(), 5, "the owner alone gets all of it");
}

#[tokio::test]
async fn nothing_private_is_read_where_somebody_else_can_read_it() {
    for (n, (why, who)) in others().into_iter().enumerate() {
        for room in [DM, "!new:x"] {
            let mut rig = rig(&format!("in-{n}-{}", room.len()), false).await;
            let silent = who.silent;
            *rig.stand.who.lock().unwrap() = Who { people: who.people.clone(), join_rule: who.join_rule, history: who.history.clone(), ..who };
            rig.says(room, OWNER, "something private").await;
            assert!(rig.heard().is_empty(), "{why} in {room}");
            assert_eq!(rig.paired_in(), "matrix:!dm:x", "{why} in {room}");
            // In a room of a stranger alone it stays silent, as before.
            let stranger = why.contains("place taken") && room != DM;
            assert_eq!(rig.left(room), usize::from(!silent && !stranger), "{why} in {room}");
            // Else it says why, and nothing of what was written.
            let sent = rig.sent();
            assert!(sent.len() == usize::from(!stranger) && sent.iter().all(|line| !line.contains("something private")), "{why} in {room}: {sent:?}");
        }
    }
}

/// People who join later read a room's earlier messages unless it says otherwise: the bot sees to
/// that before it reads or sends anything private, once.
#[tokio::test]
async fn a_rooms_history_is_closed_to_later_joiners_before_it_is_used() {
    for history in ["shared", "world_readable"] {
        let mut rig = rig(&format!("history-{history}"), false).await;
        rig.stand.who.lock().unwrap().history = history.into();
        rig.says(DM, OWNER, "one").await;
        rig.renderer.render(Outbound::Message { chat: "matrix:!dm:x".into(), markdown: "two".into() }).await;
        assert_eq!((rig.heard(), rig.sent()), (vec![text(DM, "one")], vec!["two".to_string()]));
        let set: Vec<Value> = rig.stand.calls("PUT", "/rooms/!dm:x/state/m.room.history_visibility").into_iter().map(|(_, body)| body).collect();
        assert_eq!(set, [json!({ "history_visibility": "invited" })]);
    }
    for history in ["joined", "invited"] {
        let mut rig = rig(&format!("history-{history}"), false).await;
        *rig.stand.who.lock().unwrap() = Who { history: history.into(), bot_may_set: false, ..Who::default() };
        rig.says(DM, OWNER, "one").await;
        assert_eq!(rig.heard(), [text(DM, "one")], "{history} is closed already");
    }
}

/// Somebody is invited while a file is uploaded, or after the first part of a long answer.
#[tokio::test]
async fn who_reads_a_room_is_checked_before_every_message() {
    let long = rig("late-part", false).await;
    long.stand.who.lock().unwrap().eve_after = Some("/send/");
    long.renderer.render(Outbound::Message { chat: "matrix:!dm:x".into(), markdown: "word ".repeat(ragon_chat::matrix::MESSAGE_LIMIT / 2) }).await;
    assert_eq!(long.sent().len(), 1, "the parts after the invitation stay here");
    let file = rig("late-file", false).await;
    file.stand.who.lock().unwrap().eve_after = Some("/upload");
    file.renderer.render(Outbound::File { chat: "matrix:!dm:x".into(), name: "a.txt".into(), bytes: b"private".to_vec() }).await;
    assert_eq!(file.sent(), Vec::<String>::new(), "neither the file nor a line about it");
    assert_eq!(file.stand.calls("POST", "/_matrix/media/v3/upload").len(), 1, "the invitation came during the upload");
}

/// The bytes of a file are on the homeserver once they are uploaded, whether or not a message follows.
#[tokio::test]
async fn a_file_is_not_uploaded_where_somebody_else_can_read_the_room() {
    for (n, (why, who)) in others().into_iter().enumerate() {
        let rig = rig(&format!("upload-{n}"), false).await;
        *rig.stand.who.lock().unwrap() = who;
        rig.renderer.render(Outbound::File { chat: "matrix:!dm:x".into(), name: "a.txt".into(), bytes: b"private".to_vec() }).await;
        assert_eq!(rig.stand.calls("POST", "/_matrix/media/v3/upload"), [], "{why}");
        assert_eq!(rig.sent(), Vec::<String>::new(), "{why}");
    }
}

/// The homeserver does not repeat the member count when groups are turned off.
#[tokio::test]
async fn turning_groups_off_leaves_a_group_instead_of_reading_it_as_a_direct_chat() {
    let mut rig = rig("turned-off", true).await;
    rig.stand.people(3);
    rig.syncer.handle(&rig.config, &news(ROOM, said(OWNER, tag("hi"))), false).await;
    assert_eq!((rig.heard(), rig.left(ROOM)), (vec![group(OWNER, "hi")], 0));
    rig.syncer = rig.syncer.with_groups(false);
    // Even when only the two are left, it was a group.
    rig.stand.set(&BOTH);
    rig.says(ROOM, OWNER, "a private question").await;
    assert_eq!((rig.heard(), rig.left(ROOM)), (vec![], 1));
    assert_eq!(rig.paired_in(), "matrix:!dm:x");
}

/// A room used directly before the pairing moved keeps its private thread, so it is never a group.
#[tokio::test]
async fn an_earlier_direct_room_cannot_become_a_group() {
    use ragon_chat::groups::{Change, Groups, run_command};
    let mut rig = rig("earlier", true).await;
    for room in ["!first:x", "!second:x"] {
        rig.says(room, OWNER, "private").await;
    }
    assert_eq!((rig.heard().len(), rig.paired_in().as_str()), (2, "matrix:!second:x"));
    // One from before the bridge kept such a record: its thread tells.
    let thread = json!({ "chats": { "matrix:!older:x": { "current": "t1", "recent": [{ "id": "t1", "name": "private" }] } } });
    write_private(&rig.dir.join("threads.json"), &thread.to_string()).unwrap();
    rig.stand.people(3);
    for room in ["!first:x", "!older:x", "!second:x"] {
        let (code, line) = run_command(&rig.dir, "matrix", &["allow".to_string(), room.to_string()]);
        assert!(code == 1 && line.contains("direct chat"), "{room}: {line}");
        // Allowed before this check existed.
        assert!(Groups::apply(&rig.dir, &Change::Allow { chat: &format!("matrix:{room}"), name: "Team" }).unwrap());
        rig.syncer.handle(&rig.config, &news(room, said(OWNER, tag("hello"))), false).await;
        assert_eq!((rig.heard(), rig.left(room)), (vec![], 1), "{room}");
    }
    assert_eq!(run_command(&rig.dir, "matrix", &["allow".to_string(), ROOM.to_string()]).0, 0);
}

/// With two people allowed, an older direct chat that names nobody is not given to whoever is there.
#[tokio::test]
async fn an_older_direct_room_is_not_taken_over_by_another_allowed_person() {
    let mut rig = rig("older-other", false).await;
    let thread = json!({ "chats": { "matrix:!older:x": { "current": "t1", "recent": [{ "id": "t1", "name": "private" }] } } });
    write_private(&rig.dir.join("threads.json"), &thread.to_string()).unwrap();
    rig.syncer = rig.syncer.with_accounts(false);
    rig.says("!older:x", OWNER, "mine").await;
    assert_eq!(rig.heard(), [text("!older:x", "mine")], "one person is allowed: it is theirs");
    std::fs::remove_file(MatrixState::path(&rig.dir)).unwrap();
    rig.config.allowed.push(EVE.into());
    // The homeserver keeps saying that the owner was here.
    rig.stand.set(&[(BOT, "join"), (OWNER, "leave"), (EVE, "join")]);
    rig.says("!older:x", EVE, "what was it?").await;
    assert_eq!((rig.heard(), rig.left("!older:x")), (vec![], 1));
}

/// A direct chat from before an update: it has a thread, and nothing says whose it is.
async fn older_chat(tag: &str, allowed: &[&str]) -> Rig {
    let mut rig = rig(tag, false).await;
    let thread = json!({ "chats": { "matrix:!older:x": { "current": "t1", "recent": [{ "id": "t1", "name": "private" }] } } });
    write_private(&rig.dir.join("threads.json"), &thread.to_string()).unwrap();
    rig.config.allowed = allowed.iter().map(|user| user.to_string()).collect();
    write_private(&MatrixConfig::path(&rig.dir), &json!({ "homeserver": rig.config.homeserver, "user_id": BOT, "access_token": "bot-token", "allowed": allowed }).to_string()).unwrap();
    rig.stand.set(&BOTH);
    rig
}

fn answer() -> Outbound {
    Outbound::Message { chat: "matrix:!older:x".into(), markdown: "private".into() }
}

fn whose(rig: &Rig) -> Option<String> {
    MatrixState::load(&rig.dir).peers.get("!older:x").cloned()
}

#[tokio::test]
async fn an_older_direct_chat_with_one_allowed_person_is_answered_before_they_write() {
    for (tag, allowed) in [("older-one", vec![OWNER]), ("older-two", vec![OWNER, EVE])] {
        let rig = older_chat(tag, &allowed).await;
        rig.renderer.render(answer()).await;
        assert_eq!((rig.sent(), whose(&rig)), (vec!["private".to_string()], Some(OWNER.to_string())), "{tag}");
    }
}

#[tokio::test]
async fn an_older_direct_chat_of_two_is_kept_when_two_people_are_allowed() {
    let mut rig = older_chat("older-kept", &[OWNER, EVE]).await;
    rig.says("!older:x", OWNER, "mine").await;
    assert_eq!((rig.heard(), rig.left("!older:x")), (vec![text("!older:x", "mine")], 0));
    assert_eq!(whose(&rig), Some(OWNER.to_string()));
}

/// Somebody else was in it and left: who it was with is not shown, so it stays closed.
#[tokio::test]
async fn an_older_direct_chat_that_somebody_else_left_is_not_given_to_who_stays() {
    let mut rig = older_chat("older-unsure", &[OWNER, EVE]).await;
    rig.stand.set(&[(BOT, "join"), (OWNER, "leave"), (EVE, "join")]);
    rig.renderer.render(answer()).await;
    assert_eq!(rig.sent(), Vec::<String>::new());
    rig.says("!older:x", EVE, "what was it?").await;
    assert_eq!((rig.heard(), rig.left("!older:x"), whose(&rig)), (vec![], 1, None));
    let sent = rig.sent();
    assert!(sent.len() == 1 && sent[0].contains("cannot tell") && sent[0].contains("new direct chat"), "{sent:?}");
}

/// One person is allowed, but somebody else was in the room and left: whose it was is not shown (#2676).
#[tokio::test]
#[ignore = "bug #2676"]
async fn bug_2676_an_older_direct_chat_that_somebody_left_is_not_given_to_the_one_allowed_person() {
    let mut rig = older_chat("older-one-left", &[EVE]).await;
    rig.stand.set(&[(BOT, "join"), (OWNER, "leave"), (EVE, "join")]);
    rig.renderer.render(answer()).await;
    assert_eq!(rig.sent(), Vec::<String>::new());
    rig.says("!older:x", EVE, "what was it?").await;
    assert_eq!((rig.heard(), rig.left("!older:x"), whose(&rig)), (vec![], 1, None));
}

/// With groups on, a room whose history the bot cannot close is a group, and the bot says so once.
#[tokio::test]
async fn a_room_later_joiners_can_read_is_a_group_from_the_start() {
    let mut rig = rig("later", true).await;
    rig.stand.who.lock().unwrap().bot_may_set = false;
    for _ in 0..2 {
        rig.says(ROOM, OWNER, "something private").await;
    }
    rig.syncer.handle(&rig.config, &news(ROOM, said(OWNER, tag("hi"))), false).await;
    assert_eq!((rig.heard(), rig.left(ROOM)), (vec![group(OWNER, "hi")], 0));
    let sent = rig.sent();
    assert!(sent.len() == 1 && sent[0].contains("treats it as a group"), "{sent:?}");
    assert_eq!(rig.paired_in(), "matrix:!dm:x");
}

/// The first batch of a room can hold what people wrote before the bot was there.
#[tokio::test]
async fn a_mention_from_before_the_bot_joined_is_not_answered() {
    let mut rig = rig("before", true).await;
    rig.stand.people(3);
    let renamed = json!({ "type": "m.room.member", "state_key": BOT, "sender": BOT, "content": { "membership": "join", "displayname": "R" }, "unsigned": { "prev_content": { "membership": "join" } } });
    let events = [said(MEMBER, tag("old"))[0].clone(), member(BOT, BOT, "join"), said(MEMBER, tag("new"))[0].clone(), renamed];
    rig.syncer.handle(&rig.config, &news(ROOM, json!(events)), false).await;
    assert_eq!(rig.heard(), [group(MEMBER, "new")]);
}

#[tokio::test]
async fn bug_3729_every_answer_is_named_in_the_text_with_what_it_does() {
    let cases: [(&[&str], &str); 4] = [
        (&["Approve once", "Decline"], "\n\nReact ✅ or reply yes: Approve once\nReact ❌ or reply no: Decline"),
        (&["Queue it", "Cancel"], "\n\nReact ✅ or reply yes: Queue it\nReact ❌ or reply no: Cancel"),
        (&["Delete it", "Keep **it**", "Decline"], "\n\nReply with a number:\n1. Delete it\n2. `Keep **it**`\n3. Decline"),
        // The answer is typed, and the question says how to decline.
        (&["Decline"], ""),
    ];
    let (stand, root) = stand_in().await;
    let (dir, config) = setup("choices", &root);
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, hub);
    let _ = inbound.try_recv();
    for (n, (options, listed)) in cases.into_iter().enumerate() {
        let chat = "matrix:!dm:x".to_string();
        renderer.render(Outbound::Approval { chat: chat.clone(), id: format!("c{n}"), text: "Which?".into(), options: options.iter().map(|o| o.to_string()).collect() }).await;
        let sent = stand.calls("PUT", "/send/m.room.message/");
        assert_eq!(sent[n].1["body"], format!("Which?{listed}"), "{options:?}");
        // ✅ is an answer only where the text says what it does.
        let approve = json!({ "next_batch": "s9", "rooms": { "join": { "!dm:x": {
            "summary": { "m.joined_member_count": 2 },
            "timeline": { "events": [{ "type": "m.reaction", "sender": OWNER, "content": { "m.relates_to": { "rel_type": "m.annotation", "event_id": format!("$e{}", stand.calls("PUT", "/send/").len()), "key": "✅" } } }] },
        } } } });
        syncer.handle(&config, &approve, false).await;
        let answer = Inbound::Answer { chat, approval: format!("c{n}"), choice: 0 };
        assert_eq!(inbound.try_recv().ok(), (options.len() == 2).then_some(answer), "{options:?}");
    }
}

#[tokio::test]
async fn bug_3729_an_approval_that_matrix_does_not_take_is_reported_to_the_hub() {
    let (dir, _) = setup("not-shown", "http://127.0.0.1:1");
    let (hub, mut inbound) = mpsc::unbounded_channel();
    // Nothing answers at the homeserver's address.
    let (_syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new("http://127.0.0.1:1", "bot-token"), dir, BOT, hub);
    let chat = "matrix:!dm:x".to_string();
    renderer.render(Outbound::Approval { chat: chat.clone(), id: "ab".into(), text: "Run?".into(), options: vec!["Approve once".into(), "Decline".into()] }).await;
    assert_eq!(inbound.try_recv().ok(), Some(Inbound::NotShown { chat, approval: "ab".into() }));
}

/// #4826: the adapter's start is tried again after a failure; what was sent since the first try is
/// still read.
#[tokio::test]
async fn a_retried_start_still_reads_what_was_sent_since_the_bridge_started() {
    let (stand, root) = stand_in().await;
    let (dir, config) = setup("retried-start", &root);
    ragon_chat::store::MatrixState::update(&dir, |state| {
        state.next_batch = Some("s1".into());
        true
    })
    .unwrap();
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let down = MatrixConfig { homeserver: format!("http://{}:9", std::net::Ipv4Addr::LOCALHOST), ..config.clone() };
    let (_first, outbound) = mpsc::unbounded_channel();
    assert!(ragon_chat::matrix::start(&down, dir.clone(), hub.clone(), outbound, false, false).await.is_err());

    tokio::time::sleep(Duration::from_millis(20)).await;
    let sent = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    tokio::time::sleep(Duration::from_millis(20)).await;
    let mut batch = message("!dm:x", OWNER, "sent between the two tries");
    batch["rooms"]["join"]["!dm:x"]["timeline"]["events"][0]["origin_server_ts"] = json!(sent);
    stand.syncs.lock().unwrap().push_back(batch);

    let (_second, outbound) = mpsc::unbounded_channel();
    ragon_chat::matrix::start(&config, dir.clone(), hub, outbound, false, false).await.unwrap();
    let received = tokio::time::timeout(Duration::from_secs(5), inbound.recv()).await;
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(received.unwrap().unwrap(), Inbound::Text { chat: "matrix:!dm:x".into(), text: "sent between the two tries".into() });
}

/// A hub with one Matrix chat that gets the automation reports, and one report after the first look.
async fn report_hub(tag: &str) -> (Stand, String, std::path::PathBuf, ragon_chat::hub::Hub, mpsc::UnboundedReceiver<Outbound>) {
    let (stand, root) = stand_in().await;
    let (dir, _) = setup(tag, &root);
    let (agent, mut commands) = ragon_chat::agent::AgentHandle::channel();
    tokio::spawn(async move {
        use ragon_chat::agent::AgentCommand;
        while let Some(command) = commands.recv().await {
            match command {
                AgentCommand::Request { method, reply, .. } => {
                    let _ = reply.send(Ok(match method.as_str() {
                        "thread/start" => json!({ "thread": { "id": "th1" } }),
                        _ => json!({ "turn": { "id": "tu1" } }),
                    }));
                }
                AgentCommand::Web { path, reply, .. } => {
                    let _ = reply.send(Ok(match path.as_str() {
                        "/api/automations/reports?after=0" => json!({ "reports": [], "latest": 5 }),
                        "/api/automations/reports?after=5" => json!({ "reports": [{ "cursor": 10, "text": REPORT }], "latest": 10 }),
                        _ => json!({ "reports": [], "latest": 10 }),
                    }));
                }
                _ => {}
            }
        }
    });
    let mut config = ragon_chat::hub::HubConfig::new(dir.clone());
    config.settings.automation_report_to = vec!["matrix".to_string()];
    let mut hub = ragon_chat::hub::Hub::new(config, agent, Box::new(|| false));
    let (to_matrix, outbound) = mpsc::unbounded_channel();
    hub.add_adapter("matrix", to_matrix);
    hub.on_inbound(Inbound::Text { chat: "matrix:!dm:x".into(), text: "hello".into() }).await;
    (stand, root, dir, hub, outbound)
}

fn report_hub_again(dir: &std::path::Path) -> (ragon_chat::hub::Hub, mpsc::UnboundedReceiver<Outbound>) {
    let (agent, mut commands) = ragon_chat::agent::AgentHandle::channel();
    tokio::spawn(async move {
        use ragon_chat::agent::AgentCommand;
        while let Some(command) = commands.recv().await {
            if let AgentCommand::Web { reply, .. } = command {
                let _ = reply.send(Ok(json!({ "reports": [], "latest": 10 })));
            }
        }
    });
    let mut config = ragon_chat::hub::HubConfig::new(dir.to_path_buf());
    config.settings.automation_report_to = vec!["matrix".to_string()];
    let mut hub = ragon_chat::hub::Hub::new(config, agent, Box::new(|| false));
    let (to_matrix, outbound) = mpsc::unbounded_channel();
    hub.add_adapter("matrix", to_matrix);
    (hub, outbound)
}

/// Renders what the hub has queued and gives the hub what the renderer says back.
async fn deliver_queued(hub: &mut ragon_chat::hub::Hub, renderer: &ragon_chat::matrix::Renderer, outbound: &mut mpsc::UnboundedReceiver<Outbound>, back: &mut mpsc::UnboundedReceiver<Inbound>) {
    while let Ok(out) = outbound.try_recv() {
        renderer.render(out).await;
    }
    while let Ok(message) = back.try_recv() {
        hub.on_inbound(message).await;
    }
}

fn warnings(stand: &Stand) -> usize {
    stand.calls("PUT", "/send/").iter().filter(|(_, body)| body["body"].as_str().is_some_and(|text| text.contains("could not be delivered"))).count()
}

/// #6388: a report queued but not yet sent when the bridge stops is sent by the next bridge.
#[tokio::test]
async fn matrix_report_queued_when_the_bridge_stops_is_sent_after_a_restart() {
    let (stand, root, dir, mut hub, outbound) = report_hub("report-stopped").await;
    hub.push_automation_reports().await;
    hub.push_automation_reports().await;
    // The bridge stops with the report still on its way to the homeserver.
    drop(outbound);
    drop(hub);
    let (mut hub, mut outbound) = report_hub_again(&dir);
    hub.on_inbound(Inbound::Text { chat: "matrix:!dm:x".into(), text: "hello".into() }).await;
    let (to_hub, mut back) = mpsc::unbounded_channel();
    let (_syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, to_hub);
    for _ in 0..2 {
        hub.push_automation_reports().await;
        deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
    }
    let sent = stand.calls("PUT", "/send/").iter().filter(|(_, body)| body["body"] == "The nightly check found one failure.").count();
    assert_eq!(sent, 1, "sent by the bridge that started again, once");
}

const REPORT: &str = "The nightly check found one failure.";

/// How often each room was sent the report, refused tries included.
fn report_tries(stand: &Stand, room: &str) -> usize {
    stand.calls("PUT", "/send/").iter().filter(|(path, body)| path.contains(room) && body["body"] == REPORT).count()
}

/// The ways a bridge comes to be set up for somebody else while the chat stays the same.
fn change_setup(dir: &std::path::Path, how: &str) {
    match how {
        "chat paired again" => {
            let mut bindings = ragon_chat::bindings::Bindings::load(dir);
            bindings.bind("matrix", OWNER, ragon_chat::bindings::Binding { username: "bob".into(), key: "sk-ragon-other".into(), chat: "matrix:!dm:x".into() });
            bindings.save(dir).unwrap();
        }
        "bridge paired with another node" => write_private(&dir.join("primary.json"), &json!({ "gate": "https://other.example", "node": "other" }).to_string()).unwrap(),
        _ => unreachable!("{how}"),
    }
}

/// #6388: a report that waits to be sent again is dropped, not sent, once the chat or the bridge was
/// paired again between two polls.
#[tokio::test]
async fn matrix_waiting_report_is_dropped_when_paired_again_between_polls() {
    for (n, how) in ["chat paired again", "bridge paired with another node"].into_iter().enumerate() {
        let (stand, root, dir, mut hub, mut outbound) = report_hub(&format!("report-again-{n}")).await;
        let (to_hub, mut back) = mpsc::unbounded_channel();
        let (_syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, to_hub);
        hub.push_automation_reports().await;
        deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
        hub.push_automation_reports().await;
        *stand.unavailable.lock().unwrap() = 1;
        deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
        assert_eq!(report_tries(&stand, "!dm:x"), 1, "{how}: refused once, so it waits");
        change_setup(&dir, how);
        for _ in 0..2 {
            hub.push_automation_reports().await;
            deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
        }
        assert_eq!(report_tries(&stand, "!dm:x"), 1, "{how}: the old report is not sent");
        assert_eq!(std::fs::read_to_string(dir.join("automation-report-unsent.json")).unwrap(), "[]", "{how}: and no longer waits");
    }
}

/// #6388: the same for a report the hub handed over before the change and the messenger sends after it.
#[tokio::test]
async fn matrix_report_handed_over_before_a_new_pairing_is_not_sent_after_it() {
    for (n, how) in ["chat paired again", "bridge paired with another node"].into_iter().enumerate() {
        let (stand, root, dir, mut hub, mut outbound) = report_hub(&format!("report-handed-{n}")).await;
        let (to_hub, mut back) = mpsc::unbounded_channel();
        let (_syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, to_hub);
        hub.push_automation_reports().await;
        hub.push_automation_reports().await;
        change_setup(&dir, how);
        for _ in 0..2 {
            deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
            hub.push_automation_reports().await;
        }
        assert_eq!(report_tries(&stand, "!dm:x"), 0, "{how}");
        assert_eq!(std::fs::read_to_string(dir.join("automation-report-unsent.json")).unwrap(), "[]", "{how}: and no longer waits");
    }
}

async fn report_during_room_check(part: usize) {
    let report = format!("{}\n\n{}\n\nfinal part", "first ".repeat(2000), "second ".repeat(1600));
    let (stand, root, dir, mut hub, mut outbound) = report_hub(&format!("report-state-{part}")).await;
    let (to_hub, mut back) = mpsc::unbounded_channel();
    let (_syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, to_hub);
    hub.push_automation_reports().await;
    deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
    hub.push_automation_reports().await;

    let mut checks = 0;
    let change_dir = dir.clone();
    *stand.before_reply.lock().unwrap() = Some(Box::new(move |path| {
        if path.ends_with("/state") {
            checks += 1;
            if checks == part {
                change_setup(&change_dir, "bridge paired with another node");
            }
        }
    }));
    // The hub currently caps reports below Matrix's part limit. Exercise the renderer's limit.
    let mut queued = outbound.try_recv().unwrap();
    let Outbound::Report { markdown, .. } = &mut queued else { panic!("expected a report") };
    *markdown = report;
    renderer.render(queued).await;
    hub.on_inbound(back.try_recv().unwrap()).await;
    assert!(stand.calls("GET", "/state").len() >= part, "the homeserver checked the room for the affected part");
    assert_eq!(stand.calls("PUT", "/send/").len(), part - 1, "only the parts preceding the pairing change are sent");
    assert_eq!(std::fs::read_to_string(dir.join("automation-report-unsent.json")).unwrap(), "[]");
}

#[tokio::test]
async fn matrix_report_pairing_change_during_first_room_check_stops_delivery() {
    report_during_room_check(1).await;
}

#[tokio::test]
async fn matrix_report_pairing_change_during_later_room_check_stops_delivery() {
    report_during_room_check(2).await;
}

#[tokio::test]
async fn matrix_report_pairing_change_during_rate_limit_stops_retry() {
    let (stand, root, dir, mut hub, mut outbound) = report_hub("report-rate-limit-pairing").await;
    let (to_hub, mut back) = mpsc::unbounded_channel();
    let (_syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, to_hub);
    hub.push_automation_reports().await;
    deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
    hub.push_automation_reports().await;
    let raised = Arc::new(AtomicBool::new(false));
    *stand.limit.lock().unwrap() = Some(raised.clone());
    let change_dir = dir.clone();
    *stand.before_reply.lock().unwrap() = Some(Box::new(move |path| {
        if path.contains("/send/") {
            change_setup(&change_dir, "bridge paired with another node");
        }
    }));
    deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
    assert!(raised.load(Ordering::SeqCst));
    assert_eq!(report_tries(&stand, "!dm:x"), 1);
    assert_eq!(std::fs::read_to_string(dir.join("automation-report-unsent.json")).unwrap(), "[]");
}

async fn waiting_report_after_change(tag: &str, change: impl FnOnce(&std::path::Path, &Mutex<String>), expected_tries: usize) {
    let (stand, root, dir, hub, mut outbound) = report_hub(tag).await;
    let owner = Arc::new(Mutex::new("ada".to_string()));
    let read_owner = owner.clone();
    let mut hub = hub.with_owner_account(Box::new(move || Some(read_owner.lock().unwrap().clone())));
    let primary = dir.join("primary.json");
    write_private(&primary, &json!({"gate": "https://node.example", "node": "test"}).to_string()).unwrap();
    let (to_hub, mut back) = mpsc::unbounded_channel();
    let (_syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, to_hub);
    hub.push_automation_reports().await;
    deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
    hub.push_automation_reports().await;
    *stand.unavailable.lock().unwrap() = 1;
    deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
    assert_eq!(report_tries(&stand, "!dm:x"), 1, "the first send was refused");
    assert_ne!(std::fs::read_to_string(dir.join("automation-report-unsent.json")).unwrap(), "[]");
    change(&dir, &owner);
    for _ in 0..2 {
        hub.push_automation_reports().await;
        deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
    }
    assert_eq!(report_tries(&stand, "!dm:x"), expected_tries);
    assert_eq!(std::fs::read_to_string(dir.join("automation-report-unsent.json")).unwrap(), "[]");
}

#[tokio::test]
async fn matrix_waiting_report_survives_equal_primary_rewrite() {
    waiting_report_after_change("report-readable-primary", |dir, _| {
        let path = dir.join("primary.json");
        let primary: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        write_private(&path, &serde_json::to_string_pretty(&primary).unwrap()).unwrap();
    }, 2).await;
}

fn change_binding(dir: &std::path::Path, change: impl FnOnce(&mut ragon_chat::bindings::Binding)) {
    let mut bindings = ragon_chat::bindings::Bindings::load(dir);
    let mut binding = bindings.get("matrix", OWNER).unwrap().clone();
    change(&mut binding);
    bindings.bind("matrix", OWNER, binding);
    bindings.save(dir).unwrap();
}

#[tokio::test]
async fn matrix_waiting_report_survives_binding_key_renewal() {
    waiting_report_after_change("report-renewed-key", |dir, _| {
        change_binding(dir, |binding| binding.key = "sk-ragon-renewed".into());
    }, 2).await;
}

#[tokio::test]
async fn matrix_waiting_report_is_dropped_when_owner_changes_with_same_key() {
    waiting_report_after_change("report-new-owner", |_, owner| *owner.lock().unwrap() = "new-owner".into(), 1).await;
}

#[tokio::test]
async fn matrix_waiting_report_is_dropped_when_binding_account_changes_with_same_key() {
    waiting_report_after_change("report-new-account", |dir, _| {
        change_binding(dir, |binding| binding.username = "new-account".into());
    }, 1).await;
}

/// #6388: a waiting report that does not say which pairing it was made under is dropped.
#[tokio::test]
async fn matrix_waiting_report_without_its_pairing_is_dropped() {
    let (stand, root, dir, mut hub, mut outbound) = report_hub("report-unnamed").await;
    let (to_hub, mut back) = mpsc::unbounded_channel();
    let (_syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir.clone(), BOT, to_hub);
    hub.push_automation_reports().await;
    write_private(&dir.join("automation-report-seen"), "10").unwrap();
    write_private(&dir.join("automation-report-unsent.json"), &json!([{ "id": 1, "chat": "matrix:!dm:x", "text": REPORT }]).to_string()).unwrap();
    for _ in 0..2 {
        hub.push_automation_reports().await;
        deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
    }
    assert_eq!(report_tries(&stand, "!dm:x"), 0);
    assert_eq!(std::fs::read_to_string(dir.join("automation-report-unsent.json")).unwrap(), "[]");
}

/// #6388: with two rooms, the one whose send was refused gets the report again and the other does not.
#[tokio::test]
async fn matrix_report_refused_in_one_room_is_not_repeated_in_the_other() {
    let (stand, root, dir, mut hub, mut outbound) = report_hub("report-two-rooms").await;
    let mut bindings = ragon_chat::bindings::Bindings::load(&dir);
    bindings.bind("matrix", "@second:x", ragon_chat::bindings::Binding { username: "ada".into(), key: "sk-ragon-second".into(), chat: "matrix:!two:x".into() });
    bindings.save(&dir).unwrap();
    // The stand-in has the owner in every room, so the second is a direct chat with the owner too.
    MatrixState::update(&dir, |state| {
        state.peers.insert("!two:x".into(), OWNER.into());
        true
    })
    .unwrap();
    hub.on_inbound(Inbound::Text { chat: "matrix:!two:x".into(), text: "hello".into() }).await;
    let (to_hub, mut back) = mpsc::unbounded_channel();
    let (_syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, to_hub);
    let mut tries = Vec::new();
    for poll in 0..4 {
        hub.push_automation_reports().await;
        // The first room's first try is refused.
        if poll == 1 {
            *stand.unavailable.lock().unwrap() = 1;
        }
        deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
        tries.push((report_tries(&stand, "!dm:x"), report_tries(&stand, "!two:x")));
    }
    assert_eq!(tries, [(0, 0), (1, 1), (2, 1), (2, 1)], "tries after each poll in the refused room and in the other");
}

/// #6375: an answer with one part refused for a while and one for good is warned about once.
#[tokio::test]
async fn matrix_answer_with_two_refused_parts_is_warned_about_once() {
    let (stand, root, dir, mut hub, mut outbound) = report_hub("two-refusals").await;
    let (to_hub, mut back) = mpsc::unbounded_channel();
    let (_syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, to_hub);
    deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
    *stand.unavailable.lock().unwrap() = 1;
    *stand.unavailable_as.lock().unwrap() = Some("M_UNKNOWN");
    let markdown = format!("{}\n\n{} TOOBIG", "a".repeat(15_000), "b".repeat(15_000));
    renderer.render(Outbound::Message { chat: "matrix:!dm:x".into(), markdown }).await;
    // Twice: what the hub says on hearing of a refusal is rendered by the second round.
    deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
    deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
    assert_eq!(warnings(&stand), 1);
}

/// #6375: an answer that says what a report said is still an answer: its refusal is warned about.
#[tokio::test]
async fn matrix_answer_worded_like_a_report_is_still_warned_about() {
    let (stand, root, dir, mut hub, mut outbound) = report_hub("answer-like-report").await;
    let (to_hub, mut back) = mpsc::unbounded_channel();
    let (_syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, to_hub);
    hub.push_automation_reports().await;
    hub.push_automation_reports().await;
    deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
    *stand.unavailable.lock().unwrap() = 1;
    *stand.unavailable_as.lock().unwrap() = Some("M_UNKNOWN");
    renderer.render(Outbound::Message { chat: "matrix:!dm:x".into(), markdown: "The nightly check found one failure.".into() }).await;
    // Twice: what the hub says on hearing of a refusal is rendered by the second round.
    deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
    deliver_queued(&mut hub, &renderer, &mut outbound, &mut back).await;
    assert_eq!(warnings(&stand), 1);
}

/// #6388: a report the homeserver refused once is sent on the next poll, and not again after that.
#[tokio::test]
async fn matrix_automation_report_retries_after_homeserver_send_error() {
    let (stand, root) = stand_in().await;
    let (dir, _) = setup("report-retry", &root);
    let (agent, mut commands) = ragon_chat::agent::AgentHandle::channel();
    tokio::spawn(async move {
        use ragon_chat::agent::AgentCommand;
        while let Some(command) = commands.recv().await {
            match command {
                AgentCommand::Request { method, reply, .. } => {
                    let _ = reply.send(Ok(match method.as_str() {
                        "thread/start" => json!({ "thread": { "id": "th1" } }),
                        _ => json!({ "turn": { "id": "tu1" } }),
                    }));
                }
                AgentCommand::Web { path, reply, .. } => {
                    let _ = reply.send(Ok(match path.as_str() {
                        "/api/automations/reports?after=0" => json!({ "reports": [], "latest": 5 }),
                        "/api/automations/reports?after=5" => json!({ "reports": [{ "cursor": 10, "text": "The nightly check found one failure." }], "latest": 10 }),
                        _ => json!({ "reports": [], "latest": 10 }),
                    }));
                }
                _ => {}
            }
        }
    });
    let mut config = ragon_chat::hub::HubConfig::new(dir.clone());
    config.settings.automation_report_to = vec!["matrix".to_string()];
    let mut hub = ragon_chat::hub::Hub::new(config, agent, Box::new(|| false));
    let (to_matrix, mut outbound) = mpsc::unbounded_channel();
    hub.add_adapter("matrix", to_matrix);
    let (to_hub, mut from_matrix) = mpsc::unbounded_channel();
    let (_syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, to_hub);
    hub.on_inbound(Inbound::Text { chat: "matrix:!dm:x".into(), text: "hello".into() }).await;
    let sent = || stand.calls("PUT", "/send/").iter().filter(|(_, body)| body["body"] == "The nightly check found one failure.").count();

    let mut polls = Vec::new();
    for poll in 0..4 {
        hub.push_automation_reports().await;
        // The homeserver is away for exactly the first try of the report.
        if poll == 1 {
            *stand.unavailable.lock().unwrap() = 1;
        }
        while let Ok(out) = outbound.try_recv() {
            renderer.render(out).await;
        }
        while let Ok(message) = from_matrix.try_recv() {
            hub.on_inbound(message).await;
        }
        polls.push(sent());
    }
    assert_eq!(polls, [0, 1, 2, 2], "attempts after each poll: the first look, the refused send, the retry, nothing more");
}

/// #6375: an answer the homeserver refused is said to the chat.
#[tokio::test]
async fn a_refused_part_of_a_final_answer_is_reported_to_the_chat() {
    let (stand, root) = stand_in().await;
    let (dir, _) = setup("answer-refused", &root);
    let (agent, _commands) = ragon_chat::agent::AgentHandle::channel();
    let mut hub = ragon_chat::hub::Hub::new(ragon_chat::hub::HubConfig::new(dir.clone()), agent, Box::new(|| false));
    let (to_matrix, mut outbound) = mpsc::unbounded_channel();
    hub.add_adapter("matrix", to_matrix);
    let (to_hub, mut from_matrix) = mpsc::unbounded_channel();
    let (_syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, to_hub);
    *stand.unavailable.lock().unwrap() = 1;
    renderer.render(Outbound::Message { chat: "matrix:!dm:x".into(), markdown: "The answer.".into() }).await;
    while let Ok(message) = from_matrix.try_recv() {
        hub.on_inbound(message).await;
    }
    while let Ok(out) = outbound.try_recv() {
        renderer.render(out).await;
    }
    let sent = stand.calls("PUT", "/send/");
    assert_eq!(sent.last().unwrap().1["body"], "Part of the answer above could not be delivered. Ask for it again.", "{sent:?}");
}
