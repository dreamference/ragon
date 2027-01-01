//! The Telegram adapter against a stand-in Bot API (an axum server on loopback): never Telegram.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::Path;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use ragon_chat::hub::Inbound;
use ragon_chat::hub::Outbound;
use ragon_chat::store;
use ragon_chat::store::TelegramConfig;
use ragon_chat::telegram::Poller;
use ragon_chat::telegram::Renderer;
use ragon_chat::telegram::RuntimeState;
use ragon_chat::telegram::TelegramApi;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

const TOKEN: &str = "123456:SECRET-token";

#[test]
fn draft_interval_accepts_toml_digit_separators() {
    let dir = tempfile::tempdir().unwrap();
    let config_file = dir.path().join("config.toml");
    for (literal, expected_ms) in [("2500", 2500), ("2_500", 2500), ("100", 250), ("1_00", 250)] {
        std::fs::write(
            &config_file,
            format!("[chat]\ntelegram_draft_interval_ms = {literal}\n"),
        )
        .unwrap();
        let config = ragon_chat::cli::hub_config_in(&config_file, dir.path());
        assert_eq!(config.draft_interval, Duration::from_millis(expected_ms), "{literal}");
    }
}

type Answer = Arc<dyn Fn(&str, &Value, usize) -> (StatusCode, Value) + Send + Sync>;

#[derive(Clone)]
struct Stand {
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    answer: Answer,
}

impl Stand {
    fn methods(&self) -> Vec<String> {
        self.calls.lock().unwrap().iter().map(|(m, _)| m.clone()).collect()
    }
    fn bodies(&self, method: &str) -> Vec<Value> {
        self.calls.lock().unwrap().iter().filter(|(m, _)| m == method).map(|(_, b)| b.clone()).collect()
    }
}

async fn handle(State(stand): State<Stand>, Path((bot, method)): Path<(String, String)>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    assert_eq!(bot, format!("bot{TOKEN}"));
    let index = {
        let mut calls = stand.calls.lock().unwrap();
        calls.push((method.clone(), body.clone()));
        calls.iter().filter(|(m, _)| *m == method).count() - 1
    };
    let (status, value) = (stand.answer)(&method, &body, index);
    (status, Json(value))
}

/// `sendDocument`: a multipart upload; the body is kept for the test to read.
async fn document(State(stand): State<Stand>, body: axum::body::Bytes) -> (StatusCode, Json<Value>) {
    stand.calls.lock().unwrap().push(("sendDocument".to_string(), json!({ "raw": String::from_utf8_lossy(&body) })));
    (StatusCode::OK, Json(json!({ "ok": true, "result": { "message_id": 77 } })))
}

/// The Bot API's file download: the bytes of `photos/<name>`, named in them.
async fn file(Path((bot, path)): Path<(String, String)>) -> (StatusCode, Vec<u8>) {
    assert_eq!(bot, format!("bot{TOKEN}"));
    (StatusCode::OK, format!("BYTES:{path}").into_bytes())
}

fn ok(result: Value) -> (StatusCode, Value) {
    (StatusCode::OK, json!({ "ok": true, "result": result }))
}

async fn stand_in(answer: Answer) -> (Stand, TelegramApi) {
    let stand = Stand { calls: Arc::default(), answer };
    let app = Router::new()
        .route("/{bot}/{method}", post(handle))
        .route("/file/{bot}/{*path}", axum::routing::get(file))
        .route("/{bot}/sendDocument", post(document))
        .with_state(stand.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (stand, TelegramApi::new(&root, TOKEN))
}

fn default_answer() -> Answer {
    Arc::new(|method, _, _| match method {
        "sendMessage" => ok(json!({ "message_id": 900 })),
        "getMe" => ok(json!({ "id": 1, "username": "my_ragon_bot" })),
        _ => ok(json!(true)),
    })
}

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-chat-tg-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut config = TelegramConfig::new(TOKEN.to_string());
    config.save(&dir).unwrap();
    let mut bindings = ragon_chat::bindings::Bindings::default();
    bindings.bind("telegram", "111", ragon_chat::bindings::Binding { username: "ada".into(), key: "sk-ragon-test".into(), chat: "telegram:111".into() });
    bindings.save(&dir).unwrap();
    dir
}

/// A press of an inline button by `user`, in their private chat with the bot.
fn callback(user: i64, data: &str) -> Value {
    json!({ "update_id": 90, "callback_query": { "id": "cbp", "from": { "id": user }, "data": data,
        "message": { "message_id": 9, "chat": { "id": user, "type": "private" } } } })
}

fn private_message(user: i64, text: &str) -> Value {
    json!({ "update_id": 1, "message": { "message_id": 5, "from": { "id": user }, "chat": { "id": user, "type": "private" }, "text": text } })
}

#[tokio::test]
async fn a_paired_users_message_reaches_the_hub_and_strangers_get_one_reply_a_day() {
    let (stand, api) = stand_in(default_answer()).await;
    let dir = scratch("paired");
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api, dir, hub);
    poller.handle(&private_message(111, "hello")).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "telegram:111".into(), text: "hello".into() });
    poller.handle(&private_message(222, "let me in")).await;
    poller.handle(&private_message(222, "let me in please")).await;
    assert!(inbound.try_recv().is_err());
    let replies = stand.bodies("sendMessage");
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["chat_id"], 222);
    assert_eq!(replies[0]["text"], ragon_chat::bindings::instruction("telegram"));
}

/// A user whose pairing the upgrade dropped is told how to pair again once a day, and the hint is
/// kept on disk: a bridge started again on the same folder says nothing more that day.
#[tokio::test]
async fn a_dropped_pairing_is_told_to_pair_again_once_and_not_again_after_a_restart() {
    let (stand, api) = stand_in(default_answer()).await;
    let dir = scratch("dropped");
    std::fs::write(dir.join("telegram.json"), json!({ "token": TOKEN, "users": [333] }).to_string()).unwrap();
    assert!(ragon_chat::bindings::drop_old_pairings(&dir));
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api.clone(), dir.clone(), hub.clone());
    poller.handle(&private_message(333, "hello")).await;
    poller.handle(&private_message(333, "hello again")).await;
    let mut restarted = Poller::new(api, dir, hub);
    restarted.handle(&private_message(333, "back")).await;
    assert!(inbound.try_recv().is_err());
    let replies = stand.bodies("sendMessage");
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["text"], ragon_chat::bindings::instruction("telegram"));
}

/// Telegram sends an album as one update a photo, with the caption on one of them; the model gets one
/// question with every photo. The parts come in two polls here.
#[tokio::test(flavor = "multi_thread")]
async fn a_captioned_album_is_one_question() {
    let answer: Answer = Arc::new(|method, body, index| match method {
        "getFile" => ok(json!({ "file_id": body["file_id"], "file_path": format!("photos/{}.jpg", body["file_id"].as_str().unwrap()) })),
        "getUpdates" if index < 2 => ok(json!([album_part(index, if index == 0 { "compare these" } else { "" })])),
        "getUpdates" => {
            std::thread::sleep(std::time::Duration::from_millis(50));
            ok(json!([]))
        }
        _ => ok(json!({ "message_id": 1 })),
    });
    let (_stand, api) = stand_in(answer).await;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let running = tokio::spawn(Poller::new(api, scratch("album"), hub).run());
    let first = tokio::time::timeout(std::time::Duration::from_secs(10), inbound.recv()).await;
    let more = tokio::time::timeout(std::time::Duration::from_secs(2), inbound.recv()).await;
    running.abort();
    let Some(Inbound::Media { chat, text, attachments, dropped }) = first.unwrap() else { panic!("not media") };
    assert_eq!((chat.as_str(), text.as_str()), ("telegram:111", "compare these"));
    let bytes: Vec<&[u8]> = attachments.iter().map(|m| m.bytes.as_slice()).collect();
    assert_eq!(bytes, [b"BYTES:photos/p0.jpg".as_slice(), b"BYTES:photos/p1.jpg"]);
    assert!(dropped.is_empty());
    assert!(more.is_err(), "a second question: {more:?}");
}

/// What the chat sends after an album does not overtake it.
#[tokio::test]
async fn a_message_after_an_album_reaches_the_hub_after_it() {
    let answer: Answer = Arc::new(|method, body, _| match method {
        "getFile" => ok(json!({ "file_id": body["file_id"], "file_path": "photos/p.jpg" })),
        _ => ok(json!({ "message_id": 1 })),
    });
    let (_stand, api) = stand_in(answer).await;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api, scratch("album-order"), hub);
    poller.handle(&album_part(0, "compare these")).await;
    poller.handle(&album_part(1, "")).await;
    assert!(inbound.try_recv().is_err());
    poller.handle(&private_message(111, "and the price?")).await;
    let Inbound::Media { attachments, .. } = inbound.try_recv().unwrap() else { panic!("not media") };
    assert_eq!(attachments.len(), 2);
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "telegram:111".into(), text: "and the price?".into() });
}

/// One photo of the album `77`, in the paired private chat.
fn album_part(n: usize, caption: &str) -> Value {
    let mut update = json!({ "update_id": 20 + n, "message": { "message_id": 30 + n, "from": { "id": 111 }, "chat": { "id": 111, "type": "private" },
        "media_group_id": "77", "photo": [ { "file_id": format!("p{n}"), "width": 1080, "height": 1920 } ] } });
    if !caption.is_empty() {
        update["message"]["caption"] = json!(caption);
    }
    update
}

/// Two albums of one chat whose parts come interleaved, one of them with its caption on a later
/// photo, are two questions, each whole.
#[tokio::test(flavor = "multi_thread")]
async fn interleaved_albums_of_one_chat_stay_whole() {
    let answer: Answer = Arc::new(|method, body, index| match method {
        "getFile" => ok(json!({ "file_id": body["file_id"], "file_path": format!("photos/{}.jpg", body["file_id"].as_str().unwrap()) })),
        "getUpdates" if index == 0 => ok(json!([
            part_of("77", None, 0, ""),
            part_of("88", None, 1, "and these"),
            part_of("77", None, 2, "compare these"),
            part_of("88", None, 3, "")
        ])),
        "getUpdates" => {
            std::thread::sleep(std::time::Duration::from_millis(50));
            ok(json!([]))
        }
        _ => ok(json!({ "message_id": 1 })),
    });
    let (_stand, api) = stand_in(answer).await;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let running = tokio::spawn(Poller::new(api, scratch("album-interleaved"), hub).run());
    let mut questions = Vec::new();
    while let Ok(Some(next)) = tokio::time::timeout(std::time::Duration::from_secs(3), inbound.recv()).await {
        questions.push(next);
    }
    running.abort();
    assert_eq!(seen(&questions), [("telegram:111", "compare these", 2), ("telegram:111", "and these", 2)]);
}

/// Albums are kept by topic too: the same group id in two topics is two albums, and a message in one
/// topic does not cut the album of another.
#[tokio::test]
async fn an_album_is_not_mixed_with_or_cut_by_another_topic() {
    let answer: Answer = Arc::new(|method, body, _| match method {
        "getFile" => ok(json!({ "file_id": body["file_id"], "file_path": "photos/p.jpg" })),
        _ => ok(json!({ "message_id": 1 })),
    });
    let (_stand, api) = stand_in(answer).await;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api, scratch("album-topics"), hub);
    let text = |topic: i64, text: &str| {
        let mut update = private_message(111, text);
        update["message"]["chat"]["type"] = json!("private");
        update["message"]["is_topic_message"] = json!(true);
        update["message"]["message_thread_id"] = json!(topic);
        update
    };
    poller.handle(&part_of("77", Some(5), 0, "five")).await;
    poller.handle(&part_of("77", Some(6), 1, "six")).await;
    poller.handle(&text(6, "in six")).await;
    poller.handle(&part_of("77", Some(5), 2, "")).await;
    poller.handle(&text(5, "in five")).await;
    let questions: Vec<Inbound> = std::iter::from_fn(|| inbound.try_recv().ok()).collect();
    assert_eq!(
        seen(&questions),
        [("telegram:111/6", "six", 1), ("telegram:111/6", "in six", 0), ("telegram:111/5", "five", 2), ("telegram:111/5", "in five", 0)]
    );
}

/// One poll that fails between two parts does not cut the album: the next one still brings the rest.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_poll_does_not_cut_an_album() {
    let answer: Answer = Arc::new(|method, body, index| match method {
        "getFile" => ok(json!({ "file_id": body["file_id"], "file_path": "photos/p.jpg" })),
        "getUpdates" if index == 0 => ok(json!([part_of("77", None, 0, "compare these")])),
        "getUpdates" if index == 1 => (StatusCode::BAD_GATEWAY, json!({ "ok": false, "description": "Bad Gateway" })),
        "getUpdates" if index == 2 => ok(json!([part_of("77", None, 1, "")])),
        "getUpdates" => {
            std::thread::sleep(std::time::Duration::from_millis(50));
            ok(json!([]))
        }
        _ => ok(json!({ "message_id": 1 })),
    });
    let (_stand, api) = stand_in(answer).await;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let running = tokio::spawn(Poller::new(api, scratch("album-poll-error"), hub).run());
    let mut questions = Vec::new();
    while let Ok(Some(next)) = tokio::time::timeout(std::time::Duration::from_secs(4), inbound.recv()).await {
        questions.push(next);
    }
    running.abort();
    assert_eq!(seen(&questions), [("telegram:111", "compare these", 2)]);
}

/// A failed poll that took longer than the album's quiet time says nothing of the album's end: the
/// retry still brings the rest.
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_failed_poll_does_not_cut_an_album() {
    let answer: Answer = Arc::new(|method, body, index| match method {
        "getFile" => ok(json!({ "file_id": body["file_id"], "file_path": "photos/p.jpg" })),
        "getUpdates" if index == 0 => ok(json!([part_of("77", None, 0, "compare these")])),
        "getUpdates" if index == 1 => {
            std::thread::sleep(std::time::Duration::from_millis(1_500));
            (StatusCode::BAD_GATEWAY, json!({ "ok": false, "description": "Bad Gateway" }))
        }
        "getUpdates" if index == 2 => ok(json!([part_of("77", None, 1, "")])),
        "getUpdates" => {
            std::thread::sleep(std::time::Duration::from_millis(50));
            ok(json!([]))
        }
        _ => ok(json!({ "message_id": 1 })),
    });
    let (_stand, api) = stand_in(answer).await;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let running = tokio::spawn(Poller::new(api, scratch("album-slow-poll-error"), hub).run());
    let mut questions = Vec::new();
    while let Ok(Some(next)) = tokio::time::timeout(std::time::Duration::from_secs(5), inbound.recv()).await {
        questions.push(next);
    }
    running.abort();
    assert_eq!(seen(&questions), [("telegram:111", "compare these", 2)]);
}

/// Telegram turned off while an album is held: its parts are already counted as read, so it is
/// handed on as the poller ends.
#[tokio::test(flavor = "multi_thread")]
async fn telegram_turned_off_still_hands_on_the_held_album() {
    let dir = scratch("album-off");
    let off = dir.clone();
    let answer: Answer = Arc::new(move |method, body, index| match method {
        "getFile" => ok(json!({ "file_id": body["file_id"], "file_path": "photos/p.jpg" })),
        "getUpdates" if index == 0 => ok(json!([part_of("77", None, 0, "compare these")])),
        "getUpdates" => {
            std::fs::remove_file(off.join("telegram.json")).unwrap();
            (StatusCode::BAD_GATEWAY, json!({ "ok": false, "description": "Bad Gateway" }))
        }
        _ => ok(json!({ "message_id": 1 })),
    });
    let (_stand, api) = stand_in(answer).await;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    tokio::time::timeout(std::time::Duration::from_secs(10), Poller::new(api, dir, hub).run()).await.expect("the poller goes on");
    let questions: Vec<Inbound> = std::iter::from_fn(|| inbound.try_recv().ok()).collect();
    assert_eq!(seen(&questions), [("telegram:111", "compare these", 1)]);
}

/// A stop while the bot's name is still being asked for also hands on the album held.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_while_the_bot_is_asked_its_name_still_hands_on_the_album() {
    let (asked_again, mut again) = mpsc::unbounded_channel();
    let answer: Answer = Arc::new(move |method, body, index| match method {
        "getFile" => ok(json!({ "file_id": body["file_id"], "file_path": "photos/p.jpg" })),
        "getMe" => {
            if index > 0 {
                let _ = asked_again.send(());
                std::thread::sleep(std::time::Duration::from_secs(3));
            }
            (StatusCode::BAD_GATEWAY, json!({ "ok": false, "description": "Bad Gateway" }))
        }
        "getUpdates" if index == 0 => ok(json!([part_of("77", None, 0, "compare these")])),
        _ => ok(json!({ "message_id": 1 })),
    });
    let (_stand, api) = stand_in(answer).await;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let (status, _state) = tokio::sync::watch::channel(RuntimeState::Retrying);
    let poller = Poller::new(api, scratch("album-stop-name"), hub).with_stop(stopped).with_status(status);
    let running = tokio::spawn(poller.run());
    again.recv().await.unwrap();
    stop.send(true).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), running).await.expect("the poller goes on").unwrap();
    let questions: Vec<Inbound> = std::iter::from_fn(|| inbound.try_recv().ok()).collect();
    assert_eq!(seen(&questions), [("telegram:111", "compare these", 1)]);
}

/// A stop while the poll waits to be retried still hands on the album it holds: Telegram already
/// counts its parts as read.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_while_the_poll_retries_still_hands_on_the_album() {
    let answer: Answer = Arc::new(|method, body, index| match method {
        "getFile" => ok(json!({ "file_id": body["file_id"], "file_path": "photos/p.jpg" })),
        "getUpdates" if index == 0 => ok(json!([part_of("77", None, 0, "compare these")])),
        "getUpdates" => (StatusCode::BAD_GATEWAY, json!({ "ok": false, "description": "Bad Gateway" })),
        _ => ok(json!({ "message_id": 1 })),
    });
    let (stand, api) = stand_in(answer).await;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let running = tokio::spawn(Poller::new(api, scratch("album-stop-retry"), hub).with_stop(stopped).run());
    while stand.bodies("getUpdates").len() < 2 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    stop.send(true).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), running).await.unwrap().unwrap();
    let questions: Vec<Inbound> = std::iter::from_fn(|| inbound.try_recv().ok()).collect();
    assert_eq!(seen(&questions), [("telegram:111", "compare these", 1)]);
}

/// A chat, text and number of attachments for each thing the hub was handed.
fn seen(questions: &[Inbound]) -> Vec<(&str, &str, usize)> {
    questions
        .iter()
        .map(|question| match question {
            Inbound::Media { chat, text, attachments, .. } => (chat.as_str(), text.as_str(), attachments.len()),
            Inbound::Text { chat, text } => (chat.as_str(), text.as_str(), 0),
            other => panic!("not a question: {other:?}"),
        })
        .collect()
}

/// Native stops keep their own ordering without splitting albums on other routes.
#[tokio::test(flavor = "multi_thread")]
async fn native_stops_only_flush_albums_on_their_own_route() {
    let stop = |index: usize, chat: i64, topic: i64| json!({
        "update_id": 20 + index,
        "stopped_message_generation": {
            "chat": { "id": chat, "type": "private" },
            "message_thread_id": topic,
            "draft_id": 1
        }
    });
    let answer: Answer = Arc::new(move |method, body, index| match method {
        "getFile" => ok(json!({ "file_id": body["file_id"], "file_path": format!("photos/{}.jpg", body["file_id"].as_str().unwrap()) })),
        "getUpdates" if index == 0 => ok(json!([
            part_of("77", Some(5), 0, "compare these"),
            stop(1, 222, 5),
            stop(2, 111, 6),
            stop(3, 333, 5),
            part_of("77", Some(5), 4, ""),
            stop(5, 111, 5)
        ])),
        "getUpdates" => {
            std::thread::sleep(std::time::Duration::from_millis(50));
            ok(json!([]))
        }
        _ => ok(json!({ "message_id": 1 })),
    });
    let (_stand, api) = stand_in(answer).await;
    let dir = scratch("album-native-stop");
    let mut bindings = ragon_chat::bindings::Bindings::load(&dir);
    bindings.bind("telegram", "222", ragon_chat::bindings::Binding {
        username: "second".into(),
        key: "sk-ragon-test".into(),
        chat: "telegram:222".into(),
    });
    bindings.save(&dir).unwrap();
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let running = tokio::spawn(Poller::new(api, dir, hub).run());
    let events = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut events = Vec::new();
        for _ in 0..4 {
            events.push(inbound.recv().await.unwrap());
        }
        events
    }).await;
    running.abort();
    let events = events.unwrap();
    assert_eq!(events[0], Inbound::Stop { chat: "telegram:222/5".into() });
    assert_eq!(events[1], Inbound::Stop { chat: "telegram:111/6".into() });
    assert_eq!(seen(&events[2..3]), [("telegram:111/5", "compare these", 2)]);
    assert_eq!(events[3], Inbound::Stop { chat: "telegram:111/5".into() });
}

/// One photo of the album `group` in the paired private chat, in `topic` when given.
fn part_of(group: &str, topic: Option<i64>, n: usize, caption: &str) -> Value {
    let mut update = album_part(n, caption);
    update["message"]["media_group_id"] = json!(group);
    if let Some(topic) = topic {
        update["message"]["is_topic_message"] = json!(true);
        update["message"]["message_thread_id"] = json!(topic);
    }
    update
}

/// A photo (its largest size) and its caption reach the hub as media; what the bridge does not
/// take is named, never silently lost, and never sent on as an empty message.
#[tokio::test]
async fn a_photo_and_a_voice_message_reach_the_hub_and_a_sticker_is_named_as_dropped() {
    let answer: Answer = Arc::new(|method, body, _| match method {
        "getFile" => ok(json!({ "file_id": body["file_id"], "file_path": format!("photos/{}.jpg", body["file_id"].as_str().unwrap()) })),
        _ => ok(json!({ "message_id": 1 })),
    });
    let (stand, api) = stand_in(answer).await;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api, scratch("photo"), hub);
    let photo = json!({ "update_id": 6, "message": { "message_id": 7, "from": { "id": 111 }, "chat": { "id": 111, "type": "private" },
        "caption": "compare it with a Dyson",
        "photo": [ { "file_id": "small", "width": 90, "height": 160 }, { "file_id": "big", "width": 1080, "height": 1920 } ] } });
    poller.handle(&photo).await;
    let Inbound::Media { chat, text, attachments, dropped } = inbound.try_recv().unwrap() else { panic!("not media") };
    assert_eq!((chat.as_str(), text.as_str()), ("telegram:111", "compare it with a Dyson"));
    assert_eq!(attachments.len(), 1);
    assert_eq!((attachments[0].name.as_str(), attachments[0].mime.as_str()), ("photo.jpg", "image/jpeg"));
    assert_eq!(attachments[0].bytes, b"BYTES:photos/big.jpg");
    assert!(dropped.is_empty());
    assert_eq!(stand.bodies("getFile"), vec![json!({ "file_id": "big" })]);
    // A voice message is downloaded to be transcribed on the node (MOONSHOT §3.4).
    let voice = json!({ "update_id": 8, "message": { "message_id": 9, "from": { "id": 111 }, "chat": { "id": 111, "type": "private" }, "voice": { "file_id": "v", "duration": 3, "mime_type": "audio/ogg" } } });
    poller.handle(&voice).await;
    let Inbound::Media { attachments, dropped, .. } = inbound.try_recv().unwrap() else { panic!("not media") };
    assert_eq!((attachments[0].name.as_str(), attachments[0].mime.as_str(), attachments[0].bytes.as_slice()), ("voice.ogg", "audio/ogg", b"BYTES:photos/v.jpg".as_slice()));
    assert!(dropped.is_empty());
    // A sticker is named as dropped.
    let sticker = json!({ "update_id": 10, "message": { "message_id": 11, "from": { "id": 111 }, "chat": { "id": 111, "type": "private" }, "sticker": { "file_id": "s" } } });
    poller.handle(&sticker).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Media { chat: "telegram:111".into(), text: String::new(), attachments: vec![], dropped: vec!["a sticker".into()] });
}

#[tokio::test]
async fn groups_are_left_at_once() {
    let (stand, api) = stand_in(default_answer()).await;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api, scratch("group"), hub);
    let update = json!({ "update_id": 2, "message": { "from": { "id": 111 }, "chat": { "id": -100, "type": "supergroup" }, "text": "hi bot" } });
    poller.handle(&update).await;
    assert!(inbound.try_recv().is_err());
    assert_eq!(stand.bodies("leaveChat"), vec![json!({ "chat_id": -100 })]);
}

/// A paired account that sends a code is told so: the code is not spent on it, and the account is
/// not listed twice.
#[tokio::test]
async fn a_paired_account_does_not_spend_a_code() {
    let (stand, api) = stand_in(default_answer()).await;
    let dir = scratch("repair");
    let (hub, _inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api, dir.clone(), hub);
    poller.handle(&private_message(111, "/pair ABC234")).await;
    assert_eq!(stand.bodies("sendMessage").last().unwrap()["text"], "This Telegram account is already paired.");
}

/// A stand-in primary in `dir/primary.json`: the paired account's key is revoked, `ABC234` is the
/// one fresh code. `home` is a scratch chat folder; the answer is one under it, as a user's is, so
/// that the node's service key has a place.
async fn revoked_primary(home: &std::path::Path) -> std::path::PathBuf {
    let dir = home.join(".ragon").join("chat");
    std::fs::create_dir_all(&dir).unwrap();
    for entry in std::fs::read_dir(home).unwrap().map(Result::unwrap).filter(|entry| entry.file_type().unwrap().is_file()) {
        std::fs::copy(entry.path(), dir.join(entry.file_name())).unwrap();
    }
    std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
    std::fs::write(home.join(".config/dreamference/service-key"), "sk-ragon-service\n").unwrap();
    let redeem = axum::routing::post(|axum::Json(body): axum::Json<Value>| async move {
        if body["code"] == "ABC234" {
            (StatusCode::OK, axum::Json(json!({ "id": "b2", "username": "ada", "key": "sk-ragon-fresh" })))
        } else {
            (StatusCode::BAD_REQUEST, axum::Json(json!({ "error": { "code": "invalid_code" } })))
        }
    });
    let app = Router::new()
        .route("/ragon/v1/bindings", axum::routing::get(|| async { StatusCode::UNAUTHORIZED }))
        .route("/ragon/v1/bindings/redeem", redeem);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    ragon_chat::bindings::write_primary(&dir, &format!("http://{}", listener.local_addr().unwrap()), "node-one", None).unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    dir
}

/// An account unpaired on the Account page is not "already paired": a spent code stays refused, a
/// fresh one pairs it again (#3860).
#[tokio::test]
async fn a_revoked_account_pairs_again_with_a_fresh_code() {
    let (stand, api) = stand_in(default_answer()).await;
    let dir = revoked_primary(&scratch("revoked")).await;
    let (hub, _inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api, dir.clone(), hub);
    poller.handle(&private_message(111, "/pair OLD999")).await;
    assert_eq!(stand.bodies("sendMessage").last().unwrap()["text"], ragon_chat::bindings::instruction("telegram"));
    assert!(ragon_chat::bindings::Bindings::load(&dir).get("telegram", "111").is_none());
    poller.handle(&private_message(111, "/pair ABC234")).await;
    assert_eq!(ragon_chat::bindings::Bindings::load(&dir).get("telegram", "111").unwrap().key, "sk-ragon-fresh");
}

/// The limit on wrong codes holds for an account that pairs again too.
#[tokio::test]
async fn a_revoked_account_pairs_again_only_inside_the_limit() {
    let (_stand, api) = stand_in(default_answer()).await;
    let dir = revoked_primary(&scratch("revoked-limit")).await;
    let (hub, _inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api, dir.clone(), hub);
    for _ in 0..10 {
        poller.handle(&private_message(111, "/pair OLD999")).await;
    }
    poller.handle(&private_message(111, "/pair ABC234")).await;
    assert!(ragon_chat::bindings::Bindings::load(&dir).get("telegram", "111").is_none());
}

type AirGap = Arc<dyn Fn() -> bool + Send + Sync>;

/// An air gap that starts as `on` and can be switched.
fn switched_gap(on: bool) -> (Arc<std::sync::atomic::AtomicBool>, AirGap) {
    let gap = Arc::new(std::sync::atomic::AtomicBool::new(on));
    let read = gap.clone();
    (gap, Arc::new(move || read.load(std::sync::atomic::Ordering::SeqCst)))
}

/// Started with the air gap on, the adapter asks Telegram for nothing; when it goes off it sets itself up as
/// at any start and reads messages.
#[tokio::test]
async fn telegram_started_in_the_air_gap_begins_when_it_goes_off() {
    let (stand, api) = stand_in(Arc::new(|method, body, _| match method {
        "getMe" => ok(json!({ "id": 1, "username": "my_ragon_bot", "has_topics_enabled": true })),
        "getUpdates" if body["offset"] == 0 => ok(json!([private_message(111, "hello")])),
        "getUpdates" => ok(json!([])),
        "createForumTopic" => ok(json!({ "message_thread_id": 7 })),
        _ => ok(json!({ "message_id": 900 })),
    })).await;
    let (gap, airgapped) = switched_gap(true);
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (_to_chat, outbound) = mpsc::unbounded_channel();
    ragon_chat::telegram::start(api, scratch("gap-start"), hub, outbound, ragon_chat::telegram::Options::default(), airgapped).await.unwrap();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(stand.methods(), Vec::<String>::new());
    gap.store(false, std::sync::atomic::Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(10), inbound.recv()).await.unwrap().unwrap();
    let asked = stand.methods();
    for method in ["getMe", "setMyCommands", "setChatMenuButton", "getUpdates", "createForumTopic"] {
        assert!(asked.iter().any(|m| m == method), "{method}: {asked:?}");
    }
}

/// An air gap that comes on later ends the polling, and it goes on by itself afterwards.
#[tokio::test]
async fn telegram_stops_polling_while_the_air_gap_is_on() {
    let (stand, api) = stand_in(default_answer()).await;
    let (gap, airgapped) = switched_gap(false);
    let (hub, _inbound) = mpsc::unbounded_channel();
    let (_to_chat, outbound) = mpsc::unbounded_channel();
    ragon_chat::telegram::start(api, scratch("gap-later"), hub, outbound, ragon_chat::telegram::Options::default(), airgapped).await.unwrap();
    let polls = || stand.methods().iter().filter(|m| *m == "getUpdates").count();
    let polled = async |more_than: usize| {
        for _ in 0..500 {
            if polls() > more_than {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no poll");
    };
    polled(0).await;
    gap.store(true, std::sync::atomic::Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let before = polls();
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(polls(), before, "nothing is asked while it is on");
    gap.store(false, std::sync::atomic::Ordering::SeqCst);
    polled(before).await;
}

/// A message is judged by who sent it, not by the chat it is in.
#[tokio::test]
async fn a_message_from_a_stranger_is_refused_even_in_a_paired_users_chat() {
    let (stand, api) = stand_in(default_answer()).await;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api, scratch("sender"), hub);
    let update = json!({ "update_id": 12, "message": { "message_id": 13, "from": { "id": 999 }, "chat": { "id": 111, "type": "private" }, "text": "hello" } });
    poller.handle(&update).await;
    assert!(inbound.try_recv().is_err());
    assert_eq!(stand.bodies("sendMessage")[0]["text"], ragon_chat::bindings::instruction("telegram"));
}

/// Creating, renaming, closing or reopening a topic is not a question: nothing reaches the hub and
/// nothing is answered.
#[tokio::test]
async fn a_topics_service_messages_are_not_questions() {
    let (stand, api) = stand_in(default_answer()).await;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api, scratch("service"), hub);
    for (n, field) in ["forum_topic_created", "forum_topic_edited", "forum_topic_closed", "forum_topic_reopened"].into_iter().enumerate() {
        let update = json!({ "update_id": 20 + n, "message": { "message_id": 30 + n, "message_thread_id": 7, "is_topic_message": true,
            "from": { "id": 111 }, "chat": { "id": 111, "type": "private" }, field: { "name": "Plans" } } });
        poller.handle(&update).await;
    }
    assert!(inbound.try_recv().is_err());
    assert!(stand.bodies("sendMessage").is_empty());
}

#[tokio::test]
async fn buttons_and_the_stop_button_come_from_paired_users_only() {
    let (stand, api) = stand_in(default_answer()).await;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api, scratch("buttons"), hub);
    let press = |user: i64| {
        json!({ "update_id": 3, "callback_query": { "id": "cb1", "from": { "id": user }, "data": "a:00ff4a:1", "message": { "message_id": 9, "chat": { "id": 111, "type": "private" } } } })
    };
    poller.handle(&press(999)).await;
    assert!(inbound.try_recv().is_err());
    poller.handle(&press(111)).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Answer { chat: "telegram:111".into(), approval: "00ff4a".into(), choice: 1 });
    assert_eq!(stand.bodies("answerCallbackQuery").len(), 2);
    poller.handle(&json!({ "update_id": 4, "stopped_message_generation": { "chat": { "id": 111, "type": "private" }, "draft_id": 1 } })).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Stop { chat: "telegram:111".into() });
}

#[tokio::test]
async fn drafts_stream_with_a_stop_button_and_fall_back_to_typing() {
    let (stand, api) = stand_in(default_answer()).await;
    let renderer = Renderer::new(api);
    renderer.render(Outbound::Draft { chat: "telegram:111".into(), text: String::new() }).await;
    renderer.render(Outbound::Draft { chat: "telegram:111".into(), text: "Partial".into() }).await;
    let drafts = stand.bodies("sendMessageDraft");
    assert_eq!(drafts.len(), 2);
    assert_eq!(drafts[0]["text"], "");
    assert_eq!(drafts[1]["text"], "Partial");
    assert_eq!(drafts[0]["draft_id"], drafts[1]["draft_id"]);
    assert_eq!(drafts[1]["can_stop"], true);
    renderer.render(Outbound::TurnEnded { chat: "telegram:111".into() }).await;
    renderer.render(Outbound::Draft { chat: "telegram:111".into(), text: "Next turn".into() }).await;
    assert_ne!(stand.bodies("sendMessageDraft")[2]["draft_id"], drafts[0]["draft_id"]);

    // An older Bot API without drafts: typing instead.
    let old: Answer = Arc::new(|method, _, _| match method {
        "sendMessageDraft" => (StatusCode::NOT_FOUND, json!({ "ok": false, "error_code": 404, "description": "Not Found" })),
        _ => ok(json!(true)),
    });
    let (stand, api) = stand_in(old).await;
    let renderer = Renderer::new(api);
    renderer.render(Outbound::Draft { chat: "telegram:111".into(), text: "a".into() }).await;
    renderer.render(Outbound::Draft { chat: "telegram:111".into(), text: "ab".into() }).await;
    assert_eq!(stand.methods(), vec!["sendMessageDraft", "sendChatAction"]);
    assert_eq!(stand.bodies("sendChatAction")[0]["action"], "typing");
}

#[tokio::test]
async fn answers_are_html_split_under_the_limit_with_a_plain_fallback() {
    let (stand, api) = stand_in(default_answer()).await;
    let renderer = Renderer::new(api);
    let long = format!("**Title**\n\n{}", "A sentence of the answer. ".repeat(400));
    renderer.render(Outbound::Message { chat: "telegram:111".into(), markdown: long }).await;
    let sent = stand.bodies("sendMessage");
    assert!(sent.len() >= 3);
    assert!(sent.iter().all(|m| m["parse_mode"] == "HTML" && m["text"].as_str().unwrap().chars().count() <= 4096));
    assert!(sent[0]["text"].as_str().unwrap().starts_with("<b>Title</b>"));

    let picky: Answer = Arc::new(|method, body, _| {
        if method == "sendMessage" && body.get("parse_mode").is_some() {
            (StatusCode::BAD_REQUEST, json!({ "ok": false, "error_code": 400, "description": "Bad Request: can't parse entities: unsupported start tag" }))
        } else {
            ok(json!({ "message_id": 1 }))
        }
    });
    let (stand, api) = stand_in(picky).await;
    Renderer::new(api).render(Outbound::Message { chat: "telegram:111".into(), markdown: "**x**".into() }).await;
    let sent = stand.bodies("sendMessage");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1], json!({ "chat_id": 111, "text": "**x**" }));
}

#[tokio::test]
async fn approvals_are_coloured_buttons_and_closing_one_leaves_its_outcome_as_a_disabled_button() {
    let (stand, api) = stand_in(default_answer()).await;
    let renderer = Renderer::new(api);
    renderer
        .render(Outbound::Approval { chat: "telegram:111".into(), id: "9a7f".into(), text: "Run `ls`?".into(), options: vec!["Approve once".into(), "Decline".into()] })
        .await;
    let sent = &stand.bodies("sendMessage")[0];
    assert_eq!(sent["reply_markup"]["inline_keyboard"][0][0], json!({ "text": "Approve once", "callback_data": "a:9a7f:0", "style": "success" }));
    assert_eq!(sent["reply_markup"]["inline_keyboard"][1][0], json!({ "text": "Decline", "callback_data": "a:9a7f:1", "style": "danger" }));
    // A question's own options are not painted as approvals.
    renderer.render(Outbound::Approval { chat: "telegram:111".into(), id: "c0".into(), text: "Which?".into(), options: vec!["PDF".into(), "HTML".into(), "Decline".into()] }).await;
    let question = &stand.bodies("sendMessage")[1]["reply_markup"]["inline_keyboard"];
    assert!(question[0][0].get("style").is_none() && question[1][0].get("style").is_none());
    assert_eq!(question[2][0]["style"], "danger");
    renderer.render(Outbound::ApprovalClosed { chat: "telegram:111".into(), id: "9a7f".into(), outcome: "Approved.".into() }).await;
    let edit = &stand.bodies("editMessageText")[0];
    assert_eq!(edit["message_id"], 900);
    assert!(edit["text"].as_str().unwrap().ends_with("<i>Approved.</i>"));
    assert_eq!(edit["reply_markup"], json!({ "inline_keyboard": [[{ "text": "Approved", "disabled": {} }]] }));
}

/// An older Bot API refuses the disabled button: the keyboard is removed instead, so the closed
/// request cannot be pressed again.
#[tokio::test]
async fn a_bot_api_without_disabled_buttons_gets_no_keyboard() {
    let old: Answer = Arc::new(|method, body, _| match method {
        "editMessageText" if body["reply_markup"].to_string().contains("disabled") => {
            (StatusCode::BAD_REQUEST, json!({ "ok": false, "error_code": 400, "description": "Bad Request: can't parse inline keyboard button" }))
        }
        _ => ok(json!({ "message_id": 900 })),
    });
    let (stand, api) = stand_in(old).await;
    let renderer = Renderer::new(api);
    renderer.render(Outbound::Approval { chat: "telegram:111".into(), id: "ab".into(), text: "Run?".into(), options: vec!["Approve once".into(), "Decline".into()] }).await;
    renderer.render(Outbound::ApprovalClosed { chat: "telegram:111".into(), id: "ab".into(), outcome: "Declined: no answer in time.".into() }).await;
    let edits = stand.bodies("editMessageText");
    assert_eq!(edits.len(), 2);
    assert_eq!(edits[1]["reply_markup"], json!({ "inline_keyboard": [] }));
}

/// A callback names a nonce, never a counter; anything else is ignored.
#[test]
fn approval_callbacks_carry_a_hex_nonce() {
    use ragon_chat::telegram::approval_callback;
    assert_eq!(approval_callback("a:0123abcd0123abcd:1"), Some(("0123abcd0123abcd".to_string(), 1)));
    assert_eq!(approval_callback("a:zz:1"), None);
    assert_eq!(approval_callback("a::1"), None);
    assert_eq!(approval_callback("a:ab:1:2"), None);
    assert_eq!(approval_callback("b:ab:1"), None);
}

#[tokio::test]
async fn rate_limits_are_waited_out() {
    let limited: Answer = Arc::new(|method, _, index| {
        if method == "sendMessage" && index == 0 {
            (StatusCode::TOO_MANY_REQUESTS, json!({ "ok": false, "error_code": 429, "description": "Too Many Requests", "parameters": { "retry_after": 1 } }))
        } else {
            ok(json!({ "message_id": 1 }))
        }
    });
    let (stand, api) = stand_in(limited).await;
    let started = std::time::Instant::now();
    api.call("sendMessage", json!({ "chat_id": 1, "text": "x" })).await.unwrap();
    assert!(started.elapsed() >= Duration::from_millis(900));
    assert_eq!(stand.bodies("sendMessage").len(), 2);
}

/// Telegram answers the first send of `out` with a rate limit, and the air gap comes on during that
/// wait. Returns the sends Telegram saw: with the gap on, and after it went off again.
async fn sends_around_the_gap(tag: &str, supervised: bool, rich: bool, chat: &str, out: Outbound) -> (Vec<(String, Value)>, Vec<(String, Value)>) {
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering::SeqCst;
    const LAST: &str = "The air gap is on, so desk work from the phone is off";
    let gap = Arc::new(AtomicBool::new(false));
    let (limited, on) = (AtomicBool::new(false), gap.clone());
    let answer: Answer = Arc::new(move |method, _, _| match method {
        "getMe" => ok(json!({ "id": 1, "username": "my_ragon_bot" })),
        "sendMessage" | "sendRichMessage" | "sendMessageDraft" if !limited.swap(true, SeqCst) => {
            on.store(true, SeqCst);
            (StatusCode::TOO_MANY_REQUESTS, json!({ "ok": false, "error_code": 429, "description": "Too Many Requests", "parameters": { "retry_after": 1 } }))
        }
        "sendMessage" | "sendRichMessage" => ok(json!({ "message_id": 900 })),
        _ => ok(json!(true)),
    });
    let (stand, api) = stand_in(answer).await;
    let dir = scratch(&format!("gap-{tag}"));
    let (hub, _inbound) = mpsc::unbounded_channel();
    let (to_chat, out_rx) = mpsc::unbounded_channel();
    let options = ragon_chat::telegram::Options { rich, ..Default::default() };
    let read = gap.clone();
    let airgapped: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || read.load(SeqCst));
    let mut running = None;
    if supervised {
        running = Some(ragon_chat::telegram::start_supervised(api, dir.clone(), Vec::new(), dir.clone(), Vec::new(), hub, out_rx, options, airgapped).await);
    } else {
        ragon_chat::telegram::start(api, dir.clone(), hub, out_rx, options, airgapped).await.unwrap();
    }
    let sends = || -> Vec<(String, Value)> {
        stand.calls.lock().unwrap().iter().filter(|(method, _)| method.starts_with("send") && method != "sendChatAction").cloned().collect()
    };
    let seen = async |text: &str| {
        for _ in 0..500 {
            if sends().iter().any(|(_, body)| body.to_string().contains(text)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{tag}: {text:?} never came: {:?}", sends());
    };
    let chat = || chat.to_string();
    for out in [
        out,
        // What waited behind it, and then what the hub sends when it sees the gap itself.
        Outbound::Message { chat: chat(), markdown: "SECRET, the next one".into() },
        Outbound::File { chat: chat(), name: "SECRET.txt".into(), bytes: b"SECRET".to_vec() },
        Outbound::ApprovalClosed { chat: chat(), id: "ab12".into(), outcome: "SECRET outcome".into() },
        Outbound::TurnEnded { chat: chat() },
        Outbound::Notice { chat: chat(), text: ragon_chat::hub::airgap_withheld("telegram") },
        Outbound::Notice { chat: chat(), text: LAST.into() },
    ] {
        to_chat.send(out).unwrap();
    }
    seen(LAST).await;
    let with_the_gap = sends();
    gap.store(false, SeqCst);
    to_chat.send(Outbound::Message { chat: chat(), markdown: "The next answer.".into() }).unwrap();
    seen("The next answer.").await;
    drop(running);
    std::fs::remove_dir_all(dir).unwrap();
    (with_the_gap.clone(), sends().split_off(with_the_gap.len()))
}

#[tokio::test]
async fn a_rate_limited_send_is_withheld_when_the_air_gap_comes_on_during_the_wait() {
    let private = || "telegram:111".to_string();
    let group = || "telegram:-100200".to_string();
    let long = || format!("SECRET {}", "word ".repeat(1500));
    let approval = Outbound::Approval { chat: private(), id: "ab12".into(), text: "SECRET command".into(), options: vec!["Approve".into(), "Decline".into()] };
    let (stopped, paused) = (ragon_chat::hub::airgap_withheld("telegram"), ragon_chat::hub::airgap_pause("telegram"));
    let cases = [
        ("answer", true, false, private(), Outbound::Message { chat: private(), markdown: long() }, &stopped),
        ("group", true, false, group(), Outbound::Message { chat: group(), markdown: long() }, &stopped),
        ("unsupervised", false, false, private(), Outbound::Message { chat: private(), markdown: long() }, &stopped),
        ("rich", true, true, private(), Outbound::Message { chat: private(), markdown: long() }, &stopped),
        ("draft", true, false, private(), Outbound::Draft { chat: private(), text: "SECRET so far".into() }, &stopped),
        ("approval", true, false, private(), approval, &stopped),
        ("notice", true, false, private(), Outbound::Notice { chat: private(), text: "SECRET threads".into() }, &paused),
    ];
    let runs = cases.map(|(tag, supervised, rich, chat, out, line)| {
        let line = line.clone();
        tokio::spawn(async move { (tag, line, sends_around_the_gap(tag, supervised, rich, &chat, out).await) })
    });
    for run in runs {
        let (tag, line, (during, after)) = run.await.unwrap();
        // The attempt Telegram refused, one line about the gap, and the hub's own last line.
        assert_eq!(during.len(), 3, "{tag}: {during:?}");
        assert!(during[0].1.to_string().contains("SECRET"), "{tag}: {during:?}");
        assert_eq!((during[1].0.as_str(), &during[1].1["text"]), ("sendMessage", &json!(line)), "{tag}");
        assert!(!json!(during[1..]).to_string().contains("SECRET"), "{tag}: {during:?}");
        assert_eq!(after.len(), 1, "{tag}: what was withheld is not sent later: {after:?}");
    }
}

#[tokio::test]
async fn the_token_never_appears_in_an_error() {
    // Bound but never listening: connections are refused, and no test that runs beside this one can get the port.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = socket.local_addr().unwrap().port();
    let api = TelegramApi::new(&format!("http://127.0.0.1:{port}"), TOKEN);
    let err = api.call("getMe", json!({})).await.unwrap_err();
    assert!(!err.description.contains("SECRET"), "{}", err.description);
    assert!(!format!("{err:?}").contains("SECRET"));
}

#[tokio::test]
async fn an_approval_whose_html_is_refused_still_shows_its_buttons() {
    let picky: Answer = Arc::new(|method, body, _| {
        if method == "sendMessage" && body.get("parse_mode").is_some() {
            (StatusCode::BAD_REQUEST, json!({ "ok": false, "error_code": 400, "description": "Bad Request: can't parse entities" }))
        } else {
            ok(json!({ "message_id": 901 }))
        }
    });
    let (stand, api) = stand_in(picky).await;
    let renderer = Renderer::new(api);
    renderer
        .render(Outbound::Approval { chat: "telegram:111".into(), id: "8".into(), text: "Run <this>?".into(), options: vec!["Approve once".into(), "Decline".into()] })
        .await;
    let sent = stand.bodies("sendMessage");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1]["text"], "Run <this>?");
    assert_eq!(sent[1]["reply_markup"]["inline_keyboard"][1][0]["callback_data"], "a:8:1");
}

#[tokio::test]
async fn telegram_starts_even_when_it_does_not_answer_yet() {
    // Bound but never listening: connections are refused, and no test that runs beside this one can get the port.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = socket.local_addr().unwrap().port();
    let api = TelegramApi::new(&format!("http://127.0.0.1:{port}"), TOKEN);
    let (hub, _inbound) = mpsc::unbounded_channel();
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    let started = ragon_chat::telegram::start(api, scratch("unreachable"), hub, out_rx, ragon_chat::telegram::Options::default(), Arc::new(|| false)).await;
    assert!(started.is_err());
    // The renderer is running all the same: its channel is still open.
    assert!(out_tx.send(Outbound::TurnEnded { chat: "telegram:111".into() }).is_ok());
}

fn topic_message(user: i64, topic: i64, text: &str) -> Value {
    json!({ "update_id": 20, "message": { "message_id": 21, "from": { "id": user }, "chat": { "id": user, "type": "private" },
        "message_thread_id": topic, "is_topic_message": true, "text": text } })
}

/// Topics as threads (MOONSHOT §3.1): a message in a topic is that topic's conversation; `/new`
/// makes a topic; the stop button and a button press name their topic; service messages are not
/// questions.
#[tokio::test]
async fn topics_are_conversations_of_their_own_and_new_makes_one() {
    let answer: Answer = Arc::new(|method, _, _| match method {
        "createForumTopic" => ok(json!({ "message_thread_id": 77, "name": "New thread", "icon_color": 7322096 })),
        _ => ok(json!({ "message_id": 1 })),
    });
    let (stand, api) = stand_in(answer).await;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api, scratch("topics"), hub);
    poller.topics = true;
    poller.handle(&topic_message(111, 5, "about purifiers")).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "telegram:111/5".into(), text: "about purifiers".into() });
    // Outside any topic: continues the topic used last in that chat.
    poller.handle(&private_message(111, "hello")).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "telegram:111/5".into(), text: "hello".into() });
    // /new: a topic, and a line in it; nothing for the hub until its first message.
    poller.handle(&topic_message(111, 5, "/new")).await;
    assert!(inbound.try_recv().is_err());
    assert_eq!(stand.bodies("createForumTopic"), vec![json!({ "chat_id": 111, "name": "New thread" })]);
    assert_eq!(stand.bodies("sendMessage").last().unwrap()["message_thread_id"], 77);
    // A service message is not a question.
    let created = json!({ "update_id": 22, "message": { "message_id": 23, "from": { "id": 111 }, "chat": { "id": 111, "type": "private" },
        "message_thread_id": 9, "is_topic_message": true, "forum_topic_created": { "name": "Mine", "icon_color": 7322096 } } });
    poller.handle(&created).await;
    assert!(inbound.try_recv().is_err());
    poller.handle(&json!({ "update_id": 24, "stopped_message_generation": { "chat": { "id": 111, "type": "private" }, "message_thread_id": 5, "draft_id": 3 } })).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Stop { chat: "telegram:111/5".into() });
    let press = json!({ "update_id": 25, "callback_query": { "id": "cb", "from": { "id": 111 }, "data": "a:beef:0",
        "message": { "message_id": 30, "chat": { "id": 111, "type": "private" }, "message_thread_id": 5, "is_topic_message": true } } });
    poller.handle(&press).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Answer { chat: "telegram:111/5".into(), approval: "beef".into(), choice: 0 });
    // Without topics on the bot, /new is the hub's.
    let mut plain = Poller::new(stand_in(default_answer()).await.1, scratch("notopics"), poller.hub.clone());
    plain.handle(&private_message(111, "/new")).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "telegram:111".into(), text: "/new".into() });
}

/// With topics on, a message in the main chat (outside any topic) continues the topic used last in
/// that chat; the first message ever opens a topic; `/new` opens a fresh topic and makes it the
/// last one; and if the last topic was deleted or closed (`TOPIC_DELETED`, "message thread not
/// found", or `forum_topic_closed`), the bridge opens a new topic and remembers it.
#[tokio::test]
async fn main_chat_messages_continue_the_last_topic_and_open_a_new_one_when_missing_or_deleted() {
    let gone: Arc<Mutex<HashMap<i64, &'static str>>> = Arc::default();
    let gone_for_stand = gone.clone();
    let answer: Answer = Arc::new(move |method, body, index| {
        if method == "createForumTopic" {
            return ok(json!({ "message_thread_id": 10 + index as i64, "name": "New thread", "icon_color": 7322096 }));
        }
        if let Some(topic) = body.get("message_thread_id").and_then(Value::as_i64)
            && let Some(reason) = gone_for_stand.lock().unwrap().get(&topic).copied()
        {
            return (StatusCode::BAD_REQUEST, json!({ "ok": false, "error_code": 400, "description": reason }));
        }
        ok(json!({ "message_id": 1 }))
    });
    let (stand, api) = stand_in(answer).await;
    let dir = scratch("last-topic");
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let renderer = Renderer::new(api.clone()).with_dir(dir.clone());
    let mut poller = Poller::new(api, dir.clone(), hub);
    poller.topics = true;

    // First message ever (no last topic yet): opens topic 10 and remembers it.
    assert_eq!(store::last_topic(&dir, 111), None);
    poller.handle(&private_message(111, "first question")).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "telegram:111/10".into(), text: "first question".into() });
    assert_eq!(store::last_topic(&dir, 111), Some(10));
    assert_eq!(stand.bodies("createForumTopic").len(), 1);

    // Next message outside any topic continues topic 10; the reply is sent with message_thread_id 10.
    poller.handle(&private_message(111, "follow up outside")).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "telegram:111/10".into(), text: "follow up outside".into() });
    assert_eq!(stand.bodies("createForumTopic").len(), 1);
    renderer.render(Outbound::Message { chat: "telegram:111/10".into(), markdown: "Answered in 10.".into() }).await;
    assert_eq!(stand.bodies("sendMessage").last().unwrap()["message_thread_id"], 10);

    // User sends in topic 25, then in the main chat: continues 25; then the bot answers in 10, so
    // the next main-chat message goes back to 10.
    poller.handle(&topic_message(111, 25, "inside 25")).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "telegram:111/25".into(), text: "inside 25".into() });
    poller.handle(&private_message(111, "continues 25")).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "telegram:111/25".into(), text: "continues 25".into() });
    renderer.render(Outbound::Message { chat: "telegram:111/10".into(), markdown: "Late answer in 10.".into() }).await;
    poller.handle(&private_message(111, "after bot answered in 10")).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "telegram:111/10".into(), text: "after bot answered in 10".into() });

    // /new opens a fresh topic (11) and remembers it as the last topic.
    poller.handle(&private_message(111, "/new")).await;
    assert!(inbound.try_recv().is_err());
    assert_eq!(store::last_topic(&dir, 111), Some(11));
    poller.handle(&private_message(111, "in the new topic")).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "telegram:111/11".into(), text: "in the new topic".into() });
    assert_eq!(stand.bodies("createForumTopic").len(), 2);

    // Topic 11 is deleted (TOPIC_DELETED): a main-chat message opens topic 12 and remembers it.
    gone.lock().unwrap().insert(11, "Bad Request: TOPIC_DELETED");
    poller.handle(&private_message(111, "after 11 deleted")).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "telegram:111/12".into(), text: "after 11 deleted".into() });
    assert_eq!(store::last_topic(&dir, 111), Some(12));
    poller.handle(&private_message(111, "still in 12")).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "telegram:111/12".into(), text: "still in 12".into() });
    assert_eq!(stand.bodies("createForumTopic").len(), 3);

    // Topic 12 is gone ("message thread not found"): falls back to opening topic 13.
    gone.lock().unwrap().insert(12, "Bad Request: message thread not found");
    poller.handle(&private_message(111, "after 12 not found")).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "telegram:111/13".into(), text: "after 12 not found".into() });
    assert_eq!(store::last_topic(&dir, 111), Some(13));

    // Topic 13 is closed (`forum_topic_closed` service message): next main-chat message opens topic 14.
    let closed = json!({ "update_id": 99, "message": { "message_id": 100, "from": { "id": 111 }, "chat": { "id": 111, "type": "private" },
        "message_thread_id": 13, "is_topic_message": true, "forum_topic_closed": {} } });
    poller.handle(&closed).await;
    assert_eq!(store::last_topic(&dir, 111), None);
    poller.handle(&private_message(111, "after 13 closed")).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "telegram:111/14".into(), text: "after 13 closed".into() });
    assert_eq!(store::last_topic(&dir, 111), Some(14));
}

#[tokio::test]
async fn a_topics_output_goes_to_its_topic_and_its_thread_names_it() {
    let (stand, api) = stand_in(default_answer()).await;
    let renderer = Renderer::new(api);
    let key = "telegram:111/5".to_string();
    renderer.render(Outbound::Draft { chat: key.clone(), text: "Part".into() }).await;
    renderer.render(Outbound::Message { chat: key.clone(), markdown: "Done.".into() }).await;
    renderer.render(Outbound::Notice { chat: key.clone(), text: "Stopped.".into() }).await;
    renderer.render(Outbound::ThreadNamed { chat: key.clone(), name: "Two purifiers".into() }).await;
    assert_eq!(stand.bodies("sendMessageDraft")[0]["message_thread_id"], 5);
    assert_eq!(stand.bodies("sendMessageDraft")[0]["keep_on_stop"], true);
    assert!(stand.bodies("sendMessage").iter().all(|m| m["message_thread_id"] == 5));
    assert_eq!(stand.bodies("editForumTopic"), vec![json!({ "chat_id": 111, "message_thread_id": 5, "name": "Two purifiers" })]);
    // Another topic of the same chat, within a second: its draft waits (one message a second per chat).
    renderer.render(Outbound::Draft { chat: "telegram:111/6".into(), text: "Other".into() }).await;
    assert_eq!(stand.bodies("sendMessageDraft").len(), 1);
    // The chat without topics is never renamed.
    renderer.render(Outbound::ThreadNamed { chat: "telegram:111".into(), name: "x".into() }).await;
    assert_eq!(stand.bodies("editForumTopic").len(), 1);
}

/// Rich messages (MOONSHOT §3.2, `[chat] telegram_rich`): drafts and answers as blocks the bridge
/// built, the thinking placeholder first; refused, the answer goes as HTML and nothing is lost.
#[tokio::test]
async fn rich_drafts_and_answers_are_blocks_and_a_refusal_falls_back_to_html() {
    use ragon_chat::telegram::Style;
    let (stand, api) = stand_in(default_answer()).await;
    let renderer = Renderer::styled(api, Style { rich: true });
    let key = "telegram:111".to_string();
    renderer.render(Outbound::Draft { chat: key.clone(), text: String::new() }).await;
    renderer.render(Outbound::Draft { chat: key.clone(), text: "**Levoit** is quieter".into() }).await;
    let drafts = stand.bodies("sendRichMessageDraft");
    assert_eq!(drafts[0]["rich_message"]["blocks"], json!([{ "type": "thinking", "text": "Thinking…" }]));
    assert_eq!(drafts[1]["rich_message"]["blocks"][0]["text"][0], json!({ "type": "bold", "text": "Levoit" }));
    assert_eq!((drafts[1]["can_stop"].clone(), drafts[1]["keep_on_stop"].clone()), (json!(true), json!(true)));
    renderer.render(Outbound::Message { chat: key.clone(), markdown: "| A | B |\n|---|---|\n| 1 | <b>2</b> |".into() }).await;
    let sent = stand.bodies("sendRichMessage");
    assert_eq!(sent[0]["rich_message"]["blocks"][0]["type"], "table");
    assert!(stand.bodies("sendMessage").is_empty(), "no HTML copy");
    assert!(!sent[0]["rich_message"].as_object().unwrap().contains_key("markdown") && !sent[0]["rich_message"].as_object().unwrap().contains_key("html"));

    let refuse: Answer = Arc::new(|method, _, _| match method {
        "sendRichMessage" | "sendRichMessageDraft" => (StatusCode::NOT_FOUND, json!({ "ok": false, "error_code": 404, "description": "Not Found" })),
        _ => ok(json!({ "message_id": 1 })),
    });
    let (stand, api) = stand_in(refuse).await;
    let renderer = Renderer::styled(api, Style { rich: true });
    renderer.render(Outbound::Message { chat: key.clone(), markdown: "**x**".into() }).await;
    assert_eq!(stand.bodies("sendMessage")[0]["text"], "<b>x</b>");
    // Refused once for good (an older Bot API): drafts go plain too.
    renderer.render(Outbound::Draft { chat: key.clone(), text: "y".into() }).await;
    assert_eq!(stand.bodies("sendRichMessage").len(), 1);
    assert!(stand.bodies("sendRichMessageDraft").is_empty());
    assert_eq!(stand.bodies("sendMessageDraft").len(), 1);
}

const MINI_APP: &str = "https://node.example.ts.net/";

/// The Mini App (MOONSHOT §15): with an address set, `/app` is offered and every paired user's
/// menu button opens it; without one, the buttons go back to Telegram's default.
#[tokio::test]
async fn the_mini_app_is_the_paired_users_menu_button_and_follows_the_setting() {
    let (stand, api) = stand_in(default_answer()).await;
    let (hub, _inbound) = mpsc::unbounded_channel();
    let (_out_tx, out_rx) = mpsc::unbounded_channel();
    let options = ragon_chat::telegram::Options { mini_app_url: Some(MINI_APP.to_string()), ..Default::default() };
    ragon_chat::telegram::start(api.clone(), scratch("miniapp-on"), hub.clone(), out_rx, options, Arc::new(|| false)).await.unwrap();
    let commands = &stand.bodies("setMyCommands")[0]["commands"];
    assert!(commands.as_array().unwrap().iter().any(|c| c["command"] == "app"));
    let buttons = stand.bodies("setChatMenuButton");
    assert_eq!(buttons, vec![json!({ "chat_id": 111, "menu_button": { "type": "web_app", "text": "Ragon", "web_app": { "url": MINI_APP } } })]);

    let (stand, api) = stand_in(default_answer()).await;
    let (_out_tx, out_rx) = mpsc::unbounded_channel();
    ragon_chat::telegram::start(api, scratch("miniapp-off"), hub, out_rx, ragon_chat::telegram::Options::default(), Arc::new(|| false)).await.unwrap();
    assert!(!stand.bodies("setMyCommands")[0]["commands"].as_array().unwrap().iter().any(|c| c["command"] == "app"));
    assert_eq!(stand.bodies("setChatMenuButton"), vec![json!({ "chat_id": 111, "menu_button": { "type": "default" } })]);
}

#[tokio::test]
async fn app_answers_with_a_web_app_button_or_how_to_set_one_up_and_is_no_question() {
    let (stand, api) = stand_in(default_answer()).await;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api, scratch("app-cmd"), hub);
    poller.handle(&private_message(111, "/app")).await;
    let reply = stand.bodies("sendMessage").pop().unwrap();
    assert!(reply.get("reply_markup").is_none());
    assert!(reply["text"].as_str().unwrap().contains("telegram_mini_app_url"));
    poller.mini_app_url = Some(MINI_APP.to_string());
    poller.handle(&private_message(111, "/app")).await;
    let reply = stand.bodies("sendMessage").pop().unwrap();
    assert_eq!(reply["reply_markup"]["inline_keyboard"][0][0]["web_app"]["url"], MINI_APP);
    assert!(inbound.try_recv().is_err());
    // A stranger gets the one unpaired reply, never the button.
    poller.handle(&private_message(999, "/app")).await;
    assert_eq!(stand.bodies("sendMessage").pop().unwrap()["text"], ragon_chat::bindings::instruction("telegram"));
}

#[tokio::test]
async fn a_file_is_sent_as_a_document_in_its_topic() {
    let (stand, api) = stand_in(default_answer()).await;
    let renderer = Renderer::new(api);
    renderer.render(Outbound::File { chat: "telegram:111/5".into(), name: "report \"final\".md".into(), bytes: b"# Purifiers".to_vec() }).await;
    let raw = stand.bodies("sendDocument")[0]["raw"].as_str().unwrap().to_string();
    assert!(raw.contains("name=\"chat_id\"\r\n\r\n111\r\n") && raw.contains("name=\"message_thread_id\"\r\n\r\n5\r\n"), "{raw}");
    assert!(raw.contains("filename=\"report _final_.md\"") && raw.contains("# Purifiers"), "{raw}");
}

/// End-to-end launch pairing through the Telegram adapter (`Poller` + `Renderer` + `Hub` +
/// `telegram_app` state, CHAT_REPOS §12.1 G2): sends the pairing prompt with Approve/Decline inline
/// buttons carrying a random nonce, ignores forged and reused callbacks, and issues the
/// `telegram-app` device credential only when the paired user presses Approve.
#[tokio::test]
async fn launch_pairing_sends_buttons_to_telegram_and_pairs_only_on_the_approve_callback() {
    use ragon_chat::agent::{AgentCommand, AgentHandle};
    use ragon_chat::hub::{Hub, HubConfig};
    use ragon_web_server::auth::{self, DeviceKind, Scope};
    use ragon_web_server::telegram_app::{self, ClaimOutcome};

    let (stand, api) = stand_in(default_answer()).await;
    let dir = scratch("launch-pair-tg");
    let state = dir.join("web-state");
    auth::private_dir(&state).unwrap();

    let created = telegram_app::create_pending_pair(&state, 111, "init-data-1", 1_000).unwrap();
    let state_for_agent = state.clone();
    let (agent, mut commands) = AgentHandle::channel();
    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            if let AgentCommand::Web { path, body, reply } = command {
                let answer = if path == "/api/telegram/pending-pairs" {
                    let list = telegram_app::list_pending_pairs(&state_for_agent, 1_010);
                    json!({ "pending": list })
                } else if path == "/api/telegram/pending-pairs/approve" {
                    let id = body.as_ref().and_then(|b| b.get("id")).and_then(Value::as_str).unwrap_or_default();
                    let ok = telegram_app::approve_pending_pair(&state_for_agent, id, 1_010).unwrap();
                    json!({ "ok": ok })
                } else if path == "/api/telegram/pending-pairs/decline" {
                    let id = body.as_ref().and_then(|b| b.get("id")).and_then(Value::as_str).unwrap_or_default();
                    let ok = telegram_app::decline_pending_pair(&state_for_agent, id, 1_010).unwrap();
                    json!({ "ok": ok })
                } else {
                    json!({})
                };
                let _ = reply.send(Ok(answer));
            }
        }
    });

    let (inbound_tx, mut inbound_rx) = mpsc::unbounded_channel();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel();
    let mut hub = Hub::new(HubConfig::new(dir.clone()), agent, Box::new(|| false));
    hub.add_adapter("telegram", out_tx);
    let mut poller = Poller::new(api.clone(), dir.clone(), inbound_tx);
    let renderer = Renderer::new(api);

    // Hub polls `/api/telegram/pending-pairs` and emits the approval prompt to the Telegram adapter.
    hub.push_pending_pairs().await;
    let out = out_rx.try_recv().expect("approval prompt");
    renderer.render(out).await;

    let sent = stand.bodies("sendMessage").pop().expect("Telegram sendMessage");
    assert_eq!(sent["chat_id"], 111);
    assert_eq!(
        sent["text"],
        format!("A Mini App on a new device asks to pair (code {}).", created.code)
    );
    // One button per row or several in one: the order is what counts.
    let buttons: Vec<Value> =
        sent["reply_markup"]["inline_keyboard"].as_array().unwrap().iter().flat_map(|row| row.as_array().unwrap().clone()).collect();
    assert_eq!(buttons[0]["text"], "Approve");
    assert_eq!(buttons[1]["text"], "Decline");
    let approve_cb = buttons[0]["callback_data"].as_str().unwrap().to_string();
    assert!(approve_cb.starts_with("a:") && approve_cb.ends_with(":0"), "{approve_cb}");

    // Before Approve is pressed, no device is paired and the cookie cannot be claimed.
    assert!(auth::load_devices(&state).is_empty());
    assert_eq!(
        telegram_app::claim_pending_pair(&state, &created.id, 111, "init-data-1", 1_020),
        ClaimOutcome::Pending
    );

    // A forged callback nonce is ignored, and plain text ("yes") never approves a LaunchPair.
    poller.handle(&callback(111, "a:0000000000000000:0")).await;
    while let Ok(msg) = inbound_rx.try_recv() {
        hub.on_inbound(msg).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert_eq!(
        telegram_app::claim_pending_pair(&state, &created.id, 111, "init-data-1", 1_020),
        ClaimOutcome::Pending
    );

    // Pressing Approve in Telegram (even when Telegram attaches a topic id) marks the pending pair
    // approved; the device is minted only when the launching webview claims it.
    let topic_cb = json!({
        "update_id": 2,
        "callback_query": {
            "id": "cb-topic",
            "from": { "id": 111 },
            "message": { "message_id": 7, "message_thread_id": 10, "is_topic_message": true, "chat": { "id": 111, "type": "private" } },
            "data": approve_cb,
        }
    });
    poller.handle(&topic_cb).await;
    while let Ok(msg) = inbound_rx.try_recv() {
        hub.on_inbound(msg).await;
    }
    while let Ok(out) = out_rx.try_recv() {
        renderer.render(out).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(auth::load_devices(&state).is_empty(), "device is minted only on claim");

    // The launching webview claims the device token once, minting `telegram-app` with Control scope.
    match telegram_app::claim_pending_pair(&state, &created.id, 111, "init-data-1", 1_030) {
        ClaimOutcome::Approved(token) => assert!(auth::device_for_token(&state, &token).is_some()),
        other => panic!("expected Approved, got {other:?}"),
    }
    let devices = auth::load_devices(&state);
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].name, "telegram-app");
    assert_eq!(devices[0].kind, DeviceKind::Browser);
    assert_eq!(devices[0].scope, Scope::Control);

    // Reusing the same callback nonce or claiming a second time finds nothing and mints no second device.
    poller.handle(&callback(111, &approve_cb)).await;
    while let Ok(msg) = inbound_rx.try_recv() {
        hub.on_inbound(msg).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert_eq!(
        telegram_app::claim_pending_pair(&state, &created.id, 111, "init-data-1", 1_031),
        ClaimOutcome::NotFound
    );
    assert_eq!(auth::load_devices(&state).len(), 1);
}

/// End-to-end repository notices to Telegram (`specs/DREAMFERENCE_RAGON_CHAT_REPOS.md` §2, §2.1,
/// §2.2, §5.3, §12.2 G14): runs a scripted turn on a Telegram-recorded checkout with sentinels in
/// every channel (approval command, command output, filename, file body, diff, agent answer, thread
/// title, commit message, denylist line), followed by a commit, an anonymity-refused push, and a
/// clean push and merge against a local bare repo + fake Forgejo, while the real `Hub` polls
/// `ragon web` and renders to the Telegram Bot API stand-in. Verifies that no sentinel ever reaches
/// Telegram, that all six counts-only notices arrive in the repository's forum topic with the
/// `Open` `web_app` button, that a typed Telegram message in the repository's topic is answered
/// with `"Repo work happens in the app."` without reaching the app-server, and that the same
/// scripted turn on a Matrix-recorded checkout produces `SENTINEL_ANSWER` at the Matrix stand-in.
#[tokio::test(flavor = "multi_thread")]
async fn repo_turns_send_no_content_to_telegram_or_discord() {
    use futures::{SinkExt, StreamExt};
    use ragon_chat::agent::{AgentHandle, WebTarget};
    use ragon_chat::hub::{Hub, HubConfig};
    use ragon_chat::matrix::MatrixApi;
    use ragon_web_server::app_server::Launch;
    use ragon_web_server::auth;
    use ragon_web_server::server::{self, Config, Server};
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::http::{HeaderValue, header};

    const SENTINELS: &[&str] = &[
        "SENTINEL_CMD",
        "SENTINEL_OUT",
        "SENTINEL_NAME",
        "SENTINEL_BODY",
        "SENTINEL_DIFF",
        "SENTINEL_ANSWER",
        "SENTINEL_TITLE",
        "SENTINEL_COMMIT",
        "SENTINEL_DENY",
    ];
    const FORGE_TOKEN: &str = "forge-secret-token";

    fn git_sync(cwd: &std::path::Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", cwd)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["-c", "protocol.file.allow=always"])
            .current_dir(cwd)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed in {}", cwd.display());
    }

    fn make_bare_repo(root: &std::path::Path, org_repo: &str) -> std::path::PathBuf {
        let bare = root.join("forge-bares").join(format!("{org_repo}.git"));
        std::fs::create_dir_all(&bare).unwrap();
        git_sync(&bare, &["init", "--bare", "--initial-branch=main"]);

        let work = root.join("seed-work").join(org_repo.replace('/', "_"));
        std::fs::create_dir_all(&work).unwrap();
        git_sync(&work, &["init", "--initial-branch=main"]);
        git_sync(&work, &["config", "user.email", "dev@127.0.0.1"]);
        git_sync(&work, &["config", "user.name", "dev"]);
        std::fs::write(work.join("README.md"), "# Demo\nline two\n").unwrap();
        git_sync(&work, &["add", "README.md"]);
        git_sync(&work, &["commit", "-m", "initial commit"]);
        git_sync(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git_sync(&work, &["push", "origin", "main"]);
        bare
    }

    async fn start_fake_forge(repos_json: Value) -> String {
        let pulls: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let p_list = pulls.clone();
        let p_create = pulls.clone();
        let p_get = pulls.clone();
        let p_merge = pulls.clone();

        let app = Router::new()
            .route(
                "/api/v1/version",
                axum::routing::get(|| async {
                    (StatusCode::OK, [("content-type", "application/json")], "{\"version\":\"1.22.0\"}")
                }),
            )
            .route(
                "/api/v1/repos/search",
                axum::routing::get(move |axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>| {
                    let repos = repos_json.clone();
                    async move {
                        let page = q.get("page").and_then(|p| p.parse::<usize>().ok()).unwrap_or(1);
                        let body = if page == 1 {
                            json!({ "ok": true, "data": repos })
                        } else {
                            json!({ "ok": true, "data": [] })
                        };
                        (StatusCode::OK, [("content-type", "application/json")], body.to_string())
                    }
                }),
            )
            .route(
                "/api/v1/repos/{owner}/{repo}/pulls",
                axum::routing::get(move || {
                    let pulls = p_list.clone();
                    async move {
                        let list: Vec<Value> = pulls
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|p| p.get("merged").and_then(Value::as_bool) != Some(true))
                            .cloned()
                            .collect();
                        (StatusCode::OK, [("content-type", "application/json")], Value::Array(list).to_string())
                    }
                })
                .post(move |axum::extract::Path((owner, repo)): axum::extract::Path<(String, String)>, body: axum::body::Bytes| {
                    let pulls = p_create.clone();
                    async move {
                        let payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                        let mut list = pulls.lock().unwrap();
                        let number = (list.len() as u64) + 1;
                        let pr = json!({
                            "number": number,
                            "mergeable": true,
                            "merged": false,
                            "html_url": format!("http://127.0.0.1:3200/{owner}/{repo}/pulls/{number}"),
                            "title": payload.get("title").and_then(Value::as_str).unwrap_or(""),
                            "head": { "ref": payload.get("head").and_then(Value::as_str).unwrap_or("") },
                            "base": { "ref": payload.get("base").and_then(Value::as_str).unwrap_or("main") },
                        });
                        list.push(pr.clone());
                        (StatusCode::CREATED, [("content-type", "application/json")], pr.to_string())
                    }
                }),
            )
            .route(
                "/api/v1/repos/{owner}/{repo}/pulls/{index}",
                axum::routing::get(move |axum::extract::Path((_owner, _repo, index)): axum::extract::Path<(String, String, u64)>| {
                    let pulls = p_get.clone();
                    async move {
                        let list = pulls.lock().unwrap();
                        let pr = list.iter().find(|p| p.get("number").and_then(Value::as_u64) == Some(index)).cloned().unwrap();
                        (StatusCode::OK, [("content-type", "application/json")], pr.to_string())
                    }
                }),
            )
            .route(
                "/api/v1/repos/{owner}/{repo}/commits/{sha}/status",
                axum::routing::get(|| async {
                    (StatusCode::OK, [("content-type", "application/json")], "{\"state\":\"success\",\"total_count\":0}")
                }),
            )
            .route(
                "/api/v1/repos/{owner}/{repo}/pulls/{index}/merge",
                axum::routing::post(move |axum::extract::Path((_owner, _repo, index)): axum::extract::Path<(String, String, u64)>| {
                    let pulls = p_merge.clone();
                    async move {
                        let mut list = pulls.lock().unwrap();
                        if let Some(pr) = list.iter_mut().find(|p| p.get("number").and_then(Value::as_u64) == Some(index)) {
                            pr["merged"] = json!(true);
                        }
                        (StatusCode::OK, [("content-type", "application/json")], "{\"sha\":\"merged\"}")
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        url
    }

    type Frames = mpsc::UnboundedReceiver<(Value, mpsc::UnboundedSender<Value>)>;

    async fn fake_app_server(socket: &std::path::Path) -> Frames {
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
        tokio::time::timeout(Duration::from_secs(10), frames.recv())
            .await
            .expect("the app-server heard nothing")
            .unwrap()
    }

    async fn next_frame_at(frames: &mut Frames, line: u32) -> (Value, mpsc::UnboundedSender<Value>) {
        tokio::time::timeout(Duration::from_secs(10), frames.recv())
            .await
            .unwrap_or_else(|_| panic!("the app-server heard nothing at line {line}"))
            .unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_scripted_turn_approval(
        replies: &[&mpsc::UnboundedSender<Value>],
        thread_id: &str,
        turn_id: &str,
        approval_id: u64,
        worktree_dir: &std::path::Path,
        include_deny_line: bool,
    ) {
        let body = if include_deny_line {
            "SENTINEL_BODY\nSENTINEL_DENY\n"
        } else {
            "SENTINEL_BODY\n"
        };
        std::fs::write(worktree_dir.join("SENTINEL_NAME.txt"), body).unwrap();
        let req = json!({
            "id": approval_id,
            "method": "item/commandExecution/requestApproval",
            "params": {
                "threadId": thread_id,
                "turnId": turn_id,
                "itemId": "cmd-1",
                "startedAtMs": 0,
                "command": "SENTINEL_CMD"
            }
        });
        for reply in replies {
            let _ = reply.send(req.clone());
        }
    }

    fn emit_scripted_turn_rest(
        replies: &[&mpsc::UnboundedSender<Value>],
        thread_id: &str,
        turn_id: &str,
    ) {
        let events = [
            json!({
                "method": "item/commandExecution/outputDelta",
                "params": {
                    "threadId": thread_id,
                    "turnId": turn_id,
                    "itemId": "cmd-1",
                    "delta": "SENTINEL_OUT"
                }
            }),
            json!({
                "method": "item/completed",
                "params": {
                    "threadId": thread_id,
                    "turnId": turn_id,
                    "item": {
                        "id": "fc-1",
                        "type": "fileChange",
                        "changes": [{ "path": "SENTINEL_NAME.txt", "diff": "SENTINEL_DIFF" }]
                    }
                }
            }),
            json!({
                "method": "item/agentMessage/delta",
                "params": {
                    "threadId": thread_id,
                    "turnId": turn_id,
                    "itemId": "msg-1",
                    "delta": "SENTINEL_ANSWER"
                }
            }),
            json!({
                "method": "item/completed",
                "params": {
                    "threadId": thread_id,
                    "turnId": turn_id,
                    "item": {
                        "id": "msg-1",
                        "type": "agentMessage",
                        "text": "SENTINEL_ANSWER"
                    }
                }
            }),
            json!({
                "method": "thread/name/updated",
                "params": {
                    "threadId": thread_id,
                    "threadName": "SENTINEL_TITLE"
                }
            }),
            json!({
                "method": "turn/completed",
                "params": {
                    "threadId": thread_id,
                    "turn": { "id": turn_id, "status": "completed" }
                }
            }),
        ];
        for ev in events {
            for reply in replies {
                let _ = reply.send(ev.clone());
            }
        }
    }

    let root_dir = scratch("g14-e2e");
    let bare = make_bare_repo(&root_dir, "org/app");
    let forge_url = start_fake_forge(json!([
        {
            "full_name": "org/app",
            "default_branch": "main",
            "private": false,
            "archived": false,
            "mirror": false,
            "updated_at": "2015-10-20T12:00:00Z",
            "permissions": { "push": true },
            "clone_url": format!("file://{}", bare.display())
        }
    ]))
    .await;

    let codex_home = root_dir.join("home");
    let state_dir = auth::state_dir(&codex_home);
    std::fs::create_dir_all(&state_dir).unwrap();
    auth::write_private(&state_dir.join("forge-phone-token"), &format!("{FORGE_TOKEN}\n")).unwrap();

    let user_home = root_dir.join("user");
    let user_config = user_home.join(".config/dreamference/config.toml");
    std::fs::create_dir_all(user_config.parent().unwrap()).unwrap();
    std::fs::write(&user_config, "").unwrap();
    std::fs::write(
        user_home.join(".gitconfig"),
        "[user]\n\tname = owner\n\temail = owner@127.0.0.1\n",
    )
    .unwrap();
    std::fs::write(
        user_home.join(".config/dreamference/anonymity-denylist.txt"),
        "SENTINEL_DENY\n",
    )
    .unwrap();
    let codex_denylist = codex_home.join(".config/dreamference/anonymity-denylist.txt");
    std::fs::create_dir_all(codex_denylist.parent().unwrap()).unwrap();
    std::fs::write(&codex_denylist, "SENTINEL_DENY\n").unwrap();

    let fake_ragon = {
        #[cfg(windows)]
        {
            let p = root_dir.join("ragon.cmd");
            std::fs::write(
                &p,
                "@echo off\r\nif \"%~1\"==\"prompt\" if \"%~2\"==\"show\" if \"%~4\"==\"--composed\" (\r\n  <nul set /p =\"COMPOSED:%~3\"\r\n  exit /b 0\r\n)\r\nexit /b 0\r\n",
            )
            .unwrap();
            p
        }
        #[cfg(not(windows))]
        {
            let p = root_dir.join("ragon");
            std::fs::write(
                &p,
                "#!/bin/sh\nif [ \"$1\" = prompt ] && [ \"$2\" = show ] && [ \"$4\" = --composed ]; then printf 'COMPOSED:%s' \"$3\"; exit 0; fi\nexit 0\n",
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            p
        }
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let socket_path = root_dir.join("run").join("s.sock");
    let mut app_server = fake_app_server(&socket_path).await;
    let config = Config {
        socket: socket_path,
        launch: Launch { ragon: fake_ragon, env: Vec::new(), log: state_dir.join("app-server.log") },
        user_config: Some(user_config),
        forge_url: Some(forge_url),
        ..Config::for_test(&root_dir, codex_home.clone(), port)
    };
    let server = Server::new(config).unwrap();
    /// A host with plenty of disk and no night running, whatever the real machine says.
    struct RoomyHost;
    impl ragon_web_server::chat_repos::HostProbe for RoomyHost {
        fn free_bytes(&self, _path: &std::path::Path) -> Result<u64, String> {
            Ok(1 << 50)
        }
        fn swe_night_running(&self) -> bool {
            false
        }
    }
    server.chat_repos.set_probe(Arc::new(RoomyHost));
    server.chat_repos.set_allow_file_protocol(true);
    std::fs::write(state_dir.join("server.json"), json!({ "port": port }).to_string()).unwrap();
    let (_stop, stopped) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));

    // Telegram stand-in with forum topics enabled.
    let tg_answer: Answer = Arc::new(|method, body, _| match method {
        "createForumTopic" => ok(json!({ "message_thread_id": 42, "name": body["name"] })),
        "sendMessage" => ok(json!({ "message_id": 900 })),
        _ => ok(json!(true)),
    });
    let (tg_stand, tg_api) = stand_in(tg_answer).await;

    // Matrix stand-in for the positive control.
    let mx_calls: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let mx_calls_handler = mx_calls.clone();
    let mx_app = Router::new().fallback(move |uri: axum::http::Uri, body: axum::body::Bytes| {
        let calls = mx_calls_handler.clone();
        async move {
            let path = uri.path().to_string();
            let parsed = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
            let state = path.ends_with("/state");
            calls.lock().unwrap().push((path, parsed));
            Json(if state {
                json!([
                    { "type": "m.room.member", "state_key": "@ragon:node.tail.ts.net", "content": { "membership": "join" } },
                    { "type": "m.room.member", "state_key": "@owner:node.tail.ts.net", "content": { "membership": "join" } },
                    { "type": "m.room.join_rules", "state_key": "", "content": { "join_rule": "invite" } },
                    { "type": "m.room.history_visibility", "state_key": "", "content": { "history_visibility": "invited" } },
                ])
            } else {
                json!({ "event_id": "$mx1" })
            })
        }
    });
    let mx_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mx_root = format!("http://{}", mx_listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(mx_listener, mx_app).await.unwrap() });

    // Start the real `ragon-chat` link and `Hub`.
    let (agent, commands) = AgentHandle::channel();
    let (events_tx, events) = mpsc::unbounded_channel();
    let (link_tx, mut from_link) = mpsc::unbounded_channel::<Value>();
    let (connected_tx, mut connected) = mpsc::unbounded_channel::<()>();
    tokio::spawn(async move {
        while let Some(event) = from_link.recv().await {
            let is_connected = event["method"] == ragon_chat::agent::CONNECTED;
            if events_tx.send(event).is_err() {
                break;
            }
            if is_connected {
                let _ = connected_tx.send(());
            }
        }
    });
    tokio::spawn(ragon_chat::agent::run_link(
        WebTarget { state: state_dir.clone(), ragon: None, key: None },
        commands,
        link_tx,
    ));

    let hub_dir = root_dir.clone();
    let mut hub_cfg = HubConfig::new(hub_dir.clone());
    hub_cfg.repo_notice_interval = Duration::from_millis(50);
    let mut hub = Hub::new(hub_cfg, agent, Box::new(|| false));

    let (tg_out_tx, mut tg_out_rx) = mpsc::unbounded_channel();
    hub.add_adapter("telegram", tg_out_tx);
    let tg_renderer = Renderer::new(tg_api.clone())
        .with_dir(hub_dir.clone())
        .with_topics(true)
        .with_mini_app_url(Some(MINI_APP.to_string()));
    tokio::spawn(async move {
        while let Some(out) = tg_out_rx.recv().await {
            tg_renderer.render(out).await;
        }
    });

    let (mx_out_tx, mut mx_out_rx) = mpsc::unbounded_channel();
    hub.add_adapter("matrix", mx_out_tx);
    let (mx_dummy_tx, _mx_dummy_rx) = mpsc::unbounded_channel();
    // The direct room the bridge opened for the one allowed person.
    let mx_config = json!({ "homeserver": mx_root, "user_id": "@ragon:node.tail.ts.net", "access_token": "bot-token", "allowed": ["@owner:node.tail.ts.net"] });
    let mx_state = json!({ "rooms": { "@owner:node.tail.ts.net": "!dm:node.tail.ts.net" } });
    for (name, value) in [("matrix.json", mx_config), ("matrix-state.json", mx_state)] {
        ragon_chat::store::write_private(&root_dir.join("mx-state").join(name), &value.to_string()).unwrap();
    }
    let (_, mx_renderer) = ragon_chat::matrix::pair_for_tests(
        MatrixApi::new(&mx_root, "bot-token"),
        root_dir.join("mx-state"),
        "@ragon:node.tail.ts.net",
        mx_dummy_tx,
    );
    tokio::spawn(async move {
        while let Some(out) = mx_out_rx.recv().await {
            mx_renderer.render(out).await;
        }
    });

    let (inbound_tx, inbound_rx) = mpsc::unbounded_channel();
    let mut poller = Poller::new(tg_api, hub_dir.clone(), inbound_tx.clone());
    poller.topics = true;
    poller.mini_app_url = Some(MINI_APP.to_string());
    tokio::spawn(hub.run(inbound_rx, events));

    // Wait for `ragon-chat` link to connect and initialize.
    let (frame, bridge_reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialize");
    assert_eq!(frame["params"]["clientInfo"]["name"], "ragon-chat");
    bridge_reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialized");
    tokio::time::timeout(Duration::from_secs(10), connected.recv()).await.unwrap().unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    // The page tab's credential: the node's own session, as a signed-in browser presents it (a
    // paired browser's device cookie opens nothing since sign-in replaced pairing).
    let page_cookie = format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session());
    let origin = format!("http://127.0.0.1:{port}");
    let web_root = format!("http://127.0.0.1:{port}");
    let http = reqwest::Client::new();

    // 1. Open a checkout recorded with `bridge: telegram`.
    let open_tg: Value = http
        .post(format!("{web_root}/api/repos/open"))
        .header("Origin", &origin)
        .header("Cookie", &page_cookie)
        .json(&json!({ "repo": "org/app", "bridge": "telegram", "chat": "111" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tg_thread = open_tg["thread"].as_str().unwrap_or_else(|| panic!("open: {open_tg}")).to_string();
    let tg_wt = std::path::PathBuf::from(open_tg["cwd"].as_str().unwrap());

    // 2. Connect a page tab on `/ws` and start a thread in the Telegram checkout.
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut ws_req = format!("ws://127.0.0.1:{port}/ws").into_client_request().unwrap();
    ws_req.headers_mut().insert(header::ORIGIN, HeaderValue::from_str(&origin).unwrap());
    ws_req.headers_mut().insert(header::COOKIE, HeaderValue::from_str(&page_cookie).unwrap());
    let (mut page_ws, _) = tokio_tungstenite::client_async(ws_req, tcp).await.unwrap();

    page_ws
        .send(Message::Text(json!({ "call": 1, "message": { "type": "work/start" } }).to_string().into()))
        .await
        .unwrap();
    // Wait for `{"answer": 1}`.
    while let Some(Ok(Message::Text(txt))) = page_ws.next().await {
        let v: Value = serde_json::from_str(&txt).unwrap();
        if v.get("answer").and_then(Value::as_u64) == Some(1) {
            break;
        }
    }

    page_ws
        .send(Message::Text(
            json!({
                "call": 2,
                "message": {
                    "type": "work/send",
                    "message": { "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let (frame, page_reply) = next_frame_at(&mut app_server, 1300).await;
    assert_eq!(frame["method"], "initialize");
    page_reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();

    page_ws
        .send(Message::Text(
            json!({
                "call": 3,
                "message": {
                    "type": "work/send",
                    "message": { "jsonrpc": "2.0", "method": "initialized", "params": {} }
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let (frame, _) = next_frame_at(&mut app_server, 1318).await;
    assert_eq!(frame["method"], "initialized");

    let tg_app_thread = "0195f0a0-1111";
    page_ws
        .send(Message::Text(
            json!({
                "call": 4,
                "message": {
                    "type": "work/send",
                    "message": {
                        "jsonrpc": "2.0",
                        "id": 2,
                        "method": "thread/start",
                        "params": { "prompt": "chat-work", "cwd": tg_wt.to_str().unwrap() }
                    }
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let (frame, _) = next_frame_at(&mut app_server, 1341).await;
    assert_eq!(frame["method"], "thread/start");
    page_reply
        .send(json!({ "id": frame["id"], "result": { "thread": { "id": tg_app_thread } } }))
        .unwrap();
    while let Some(Ok(Message::Text(txt))) = page_ws.next().await {
        let v: Value = serde_json::from_str(&txt).unwrap();
        if v.pointer("/event/payload/id").and_then(Value::as_u64) == Some(2) {
            break;
        }
    }

    page_ws
        .send(Message::Text(
            json!({
                "call": 5,
                "message": {
                    "type": "work/send",
                    "message": {
                        "jsonrpc": "2.0",
                        "id": 3,
                        "method": "turn/start",
                        "params": {
                            "threadId": tg_app_thread,
                            "input": [{ "type": "text", "text": "fix the bug" }]
                        }
                    }
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let (frame, _) = next_frame_at(&mut app_server, 1375).await;
    assert_eq!(frame["method"], "turn/start");
    page_reply
        .send(json!({ "id": frame["id"], "result": { "turn": { "id": "turn-tg-1" } } }))
        .unwrap();

    // 3. Run the scripted turn on the Telegram checkout (sending to both the page tab and the bridge).
    emit_scripted_turn_approval(
        &[&page_reply, &bridge_reply],
        tg_app_thread,
        "turn-tg-1",
        901,
        &tg_wt,
        true,
    );
    // The page answers for what it showed.
    let mut seen = Value::Null;
    while let Some(Ok(Message::Text(txt))) = page_ws.next().await {
        let v: Value = serde_json::from_str(&txt).unwrap();
        if v.pointer("/event/payload/id").and_then(Value::as_u64) == Some(901) {
            let asked = v.pointer("/event/payload").unwrap();
            seen = json!({ "method": asked["method"], "params": asked["params"], "item": null });
            break;
        }
    }
    page_ws
        .send(Message::Text(
            json!({
                "call": 6,
                "message": {
                    "type": "work/send",
                    "message": { "jsonrpc": "2.0", "id": 901, "result": { "decision": "accept" }, "seen": seen }
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let (frame, _) = next_frame_at(&mut app_server, 1410).await;
    assert_eq!(frame["id"], 901);

    emit_scripted_turn_rest(&[&page_reply, &bridge_reply], tg_app_thread, "turn-tg-1");
    while let Some(Ok(Message::Text(txt))) = page_ws.next().await {
        let v: Value = serde_json::from_str(&txt).unwrap();
        if v.pointer("/event/payload/method").and_then(Value::as_str) == Some("turn/completed") {
            break;
        }
    }

    let get_nonce = |thread: String, intent: &'static str| {
        let http = http.clone();
        let web_root = web_root.clone();
        let page_cookie = page_cookie.clone();
        async move {
            let state: Value = http
                .get(format!("{web_root}/api/repos/state?thread={thread}&intent={intent}"))
                .header("Cookie", &page_cookie)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            state["confirm"].as_str().unwrap().to_string()
        }
    };

    // 4. Commit with `SENTINEL_COMMIT`, then attempt a push refused by the anonymity check (`SENTINEL_DENY`).
    let c_nonce = get_nonce(tg_thread.clone(), "commit").await;
    let commit_resp = http
        .post(format!("{web_root}/api/repos/commit"))
        .header("Origin", &origin)
        .header("Cookie", &page_cookie)
        .json(&json!({ "thread": tg_thread, "message": "SENTINEL_COMMIT", "confirm": c_nonce }))
        .send()
        .await
        .unwrap();
    assert_eq!(commit_resp.status(), StatusCode::OK);

    let p_nonce_refused = get_nonce(tg_thread.clone(), "push").await;
    let refused_push = http
        .post(format!("{web_root}/api/repos/push"))
        .header("Origin", &origin)
        .header("Cookie", &page_cookie)
        .json(&json!({ "thread": tg_thread, "confirm": p_nonce_refused }))
        .send()
        .await
        .unwrap();
    assert_eq!(refused_push.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Replace the commit so `SENTINEL_NAME.txt` holds `SENTINEL_BODY` without `SENTINEL_DENY` while
    // keeping `SENTINEL_COMMIT` as the commit message and `SENTINEL_DENY` in the node's denylist,
    // then push and merge against the local bare repo and fake forge.
    git_sync(&tg_wt, &["reset", "--soft", "origin/main"]);
    std::fs::write(tg_wt.join("SENTINEL_NAME.txt"), "SENTINEL_BODY\n").unwrap();
    let c_nonce_clean = get_nonce(tg_thread.clone(), "commit").await;
    let commit_clean_resp = http
        .post(format!("{web_root}/api/repos/commit"))
        .header("Origin", &origin)
        .header("Cookie", &page_cookie)
        .json(&json!({ "thread": tg_thread, "message": "SENTINEL_COMMIT", "confirm": c_nonce_clean }))
        .send()
        .await
        .unwrap();
    assert_eq!(commit_clean_resp.status(), StatusCode::OK);

    let p_nonce_ok = get_nonce(tg_thread.clone(), "push").await;
    let ok_push = http
        .post(format!("{web_root}/api/repos/push"))
        .header("Origin", &origin)
        .header("Cookie", &page_cookie)
        .json(&json!({ "thread": tg_thread, "confirm": p_nonce_ok }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_push.status(), StatusCode::OK);

    let m_nonce = get_nonce(tg_thread.clone(), "merge").await;
    let ok_merge = http
        .post(format!("{web_root}/api/repos/merge"))
        .header("Origin", &origin)
        .header("Cookie", &page_cookie)
        .json(&json!({ "thread": tg_thread, "confirm": m_nonce }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_merge.status(), StatusCode::OK);

    // 5. Wait for the Hub to drain and render all 6 notices to the Telegram stand-in.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if tg_stand.bodies("sendMessage").len() >= 6 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for 6 Telegram repo notices; got {:?}",
            tg_stand.bodies("sendMessage")
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    let tg_messages = tg_stand.bodies("sendMessage");
    assert_eq!(tg_messages.len(), 6);
    let tg_texts: Vec<&str> = tg_messages.iter().map(|b| b["text"].as_str().unwrap()).collect();
    let expected_branch = format!("phone/{tg_thread}");
    let expected_switched = format!("Working in org/app on {expected_branch}.");
    let expected_merged = format!("Merged {expected_branch} into main in org/app.");
    assert_eq!(
        tg_texts,
        vec![
            expected_switched.as_str(),
            "Approval waiting in org/app.",
            "Turn finished in org/app: 1 files changed.",
            "Push refused in org/app; open the app.",
            "Pushed 1 commits of org/app.",
            expected_merged.as_str(),
        ]
    );

    // Topic creation and Open web_app buttons.
    let topics_created = tg_stand.bodies("createForumTopic");
    assert_eq!(topics_created.len(), 1);
    assert_eq!(topics_created[0]["name"], "org/app");
    for (idx, msg) in tg_messages.iter().enumerate() {
        assert_eq!(msg["chat_id"], 111);
        assert_eq!(msg["message_thread_id"], 42);
        let btn = &msg["reply_markup"]["inline_keyboard"][0][0];
        assert_eq!(btn["text"], "Open");
        let url = btn["web_app"]["url"].as_str().unwrap();
        if idx == 0 {
            assert_eq!(url, format!("{MINI_APP}?open=thread:{tg_thread}"));
        } else if idx == 1 {
            assert_eq!(url, format!("{MINI_APP}?open=thread:{tg_app_thread}&approval=1"));
        } else {
            assert_eq!(url, format!("{MINI_APP}?open=thread:{tg_app_thread}"));
        }
    }

    // 6. A typed Telegram message in a repository's topic is answered with the fixed text,
    // and no `turn/start` reaches the fake app-server.
    let typed_in_repo_topic = json!({
        "update_id": 77,
        "message": {
            "message_id": 78,
            "message_thread_id": 42,
            "is_topic_message": true,
            "from": { "id": 111 },
            "chat": { "id": 111, "type": "private" },
            "text": "please run cargo test"
        }
    });
    poller.handle(&typed_in_repo_topic).await;
    let refusal_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if tg_stand.bodies("sendMessage").len() >= 7 {
            break;
        }
        assert!(tokio::time::Instant::now() < refusal_deadline, "timed out waiting for typed-text refusal: {:?} dir {}", tg_stand.bodies("sendMessage").iter().map(|b| b["text"].clone()).collect::<Vec<_>>(), root_dir.display());
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let refusal_msg = tg_stand.bodies("sendMessage").pop().unwrap();
    assert_eq!(refusal_msg["chat_id"], 111);
    assert_eq!(refusal_msg["message_thread_id"], 42);
    assert_eq!(refusal_msg["text"], "Repo work happens in the app.");
    assert_eq!(
        refusal_msg["reply_markup"]["inline_keyboard"][0][0]["web_app"]["url"],
        format!("{MINI_APP}?open=repo:org/app")
    );
    assert!(app_server.try_recv().is_err(), "no turn/start may reach the fake app-server");

    // 7. Positive control: the same scripted turn on a Matrix-recorded checkout through the Matrix
    // stand-in shows `SENTINEL_ANSWER`, so the sentinels were really produced.
    let open_mx: Value = http
        .post(format!("{web_root}/api/repos/open"))
        .header("Origin", &origin)
        .header("Cookie", &page_cookie)
        .json(&json!({ "repo": "org/app", "bridge": "matrix", "chat": "!dm:node.tail.ts.net" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mx_wt = std::path::PathBuf::from(open_mx["cwd"].as_str().unwrap());
    let mx_app_thread = "0195f0a0-2222";

    // Attach `mx_app_thread` to the Matrix checkout record via the page tab.
    page_ws
        .send(Message::Text(
            json!({
                "call": 7,
                "message": {
                    "type": "work/send",
                    "message": {
                        "jsonrpc": "2.0",
                        "id": 10,
                        "method": "thread/start",
                        "params": { "prompt": "chat-work", "cwd": mx_wt.to_str().unwrap() }
                    }
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let (frame, _) = next_frame_at(&mut app_server, 1619).await;
    assert_eq!(frame["method"], "thread/start");
    page_reply
        .send(json!({ "id": frame["id"], "result": { "thread": { "id": mx_app_thread } } }))
        .unwrap();
    while let Some(Ok(Message::Text(txt))) = page_ws.next().await {
        let v: Value = serde_json::from_str(&txt).unwrap();
        if v.pointer("/event/payload/id").and_then(Value::as_u64) == Some(10) {
            break;
        }
    }

    // Start a turn from Matrix through the Hub.
    inbound_tx
        .send(Inbound::Text {
            chat: "matrix:!dm:node.tail.ts.net".into(),
            text: "run matrix turn".into(),
        })
        .unwrap();
    let (frame, _) = next_frame_at(&mut app_server, 1638).await;
    assert_eq!(frame["method"], "thread/start");
    bridge_reply
        .send(json!({ "id": frame["id"], "result": { "thread": { "id": mx_app_thread } } }))
        .unwrap();
    let (frame, _) = next_frame_at(&mut app_server, 1643).await;
    assert_eq!(frame["method"], "thread/name/set");
    bridge_reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, _) = next_frame_at(&mut app_server, 1646).await;
    assert_eq!(frame["method"], "turn/start");
    bridge_reply
        .send(json!({ "id": frame["id"], "result": { "turn": { "id": "turn-mx-1" } } }))
        .unwrap();

    emit_scripted_turn_approval(&[&bridge_reply], mx_app_thread, "turn-mx-1", 902, &mx_wt, false);
    emit_scripted_turn_rest(&[&bridge_reply], mx_app_thread, "turn-mx-1");

    let mx_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let dump = serde_json::to_string(&*mx_calls.lock().unwrap()).unwrap();
        if dump.contains("SENTINEL_ANSWER") && dump.contains("SENTINEL_CMD") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < mx_deadline,
            "timed out waiting for SENTINEL_ANSWER on Matrix stand-in; got {dump}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    // 8. Final sentinel check across every request body the Telegram stand-in received
    // (text, reply_markup, callback_data, topic names, drafts).
    tokio::time::sleep(Duration::from_millis(120)).await;
    let tg_all_calls = serde_json::to_string(&*tg_stand.calls.lock().unwrap()).unwrap();
    for sentinel in SENTINELS {
        assert!(
            !tg_all_calls.contains(sentinel),
            "sentinel {sentinel} leaked to Telegram stand-in: {tg_all_calls}"
        );
    }
    assert_eq!(
        tg_stand.bodies("sendMessage").len(),
        7,
        "Matrix checkout events must not drain to Telegram"
    );
}



/// A node without accounts keeps 0.9.7's pairing: the `users` list admits, a binding alone does
/// not, and a code from `ragon chat telegram pair` pairs once.
fn legacy_scratch(tag: &str) -> std::path::PathBuf {
    let dir = scratch(tag);
    let mut config = TelegramConfig::load(&dir).unwrap();
    config.users = vec![222];
    config.save(&dir).unwrap();
    dir
}

#[tokio::test]
async fn without_accounts_the_users_list_admits_and_strangers_get_the_owner_hint_once() {
    let (stand, api) = stand_in(default_answer()).await;
    let dir = legacy_scratch("legacy-admit");
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api, dir, hub).with_accounts(false);
    poller.handle(&private_message(222, "hello")).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "telegram:222".into(), text: "hello".into() });
    // 111 has a binding but is not on the list: a stranger here.
    poller.handle(&private_message(111, "hi")).await;
    poller.handle(&private_message(111, "hi again")).await;
    assert!(inbound.try_recv().is_err());
    let replies = stand.bodies("sendMessage");
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["text"], ragon_chat::telegram::LEGACY_UNPAIRED_REPLY);
}

#[tokio::test]
async fn without_accounts_a_local_code_pairs_once_and_ten_wrong_codes_withdraw_the_rest() {
    let (stand, api) = stand_in(default_answer()).await;
    let dir = legacy_scratch("legacy-pair");
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api, dir.clone(), hub).with_accounts(false);
    let code = store::issue_pairing_code(&dir).unwrap();
    poller.handle(&private_message(333, &format!("/pair {code}"))).await;
    assert_eq!(TelegramConfig::load(&dir).unwrap().users, vec![222, 333]);
    assert!(stand.bodies("sendMessage").last().unwrap()["text"].as_str().unwrap().starts_with("Paired."));
    poller.handle(&private_message(333, "hello")).await;
    assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "telegram:333".into(), text: "hello".into() });
    // The same code again, from someone else: refused.
    poller.handle(&private_message(444, &format!("/pair {code}"))).await;
    assert_eq!(TelegramConfig::load(&dir).unwrap().users, vec![222, 333]);
    // Ten wrong codes withdraw a pending good one.
    let good = store::issue_pairing_code(&dir).unwrap();
    for n in 0..10 {
        poller.handle(&private_message(444, &format!("/pair {n:08}"))).await;
    }
    poller.handle(&private_message(444, &format!("/pair {good}"))).await;
    assert_eq!(TelegramConfig::load(&dir).unwrap().users, vec![222, 333]);
}

#[tokio::test]
async fn a_local_pairing_does_not_copy_the_secret_store_token_into_telegram_json() {
    let (_stand, api) = stand_in(default_answer()).await;
    let dir = legacy_scratch("legacy-pair-secret");
    let legacy = std::fs::read_to_string(TelegramConfig::path(&dir)).unwrap();
    assert!(legacy.contains(TOKEN));
    TelegramConfig::save_secret(&dir, "999:rotated-secret").unwrap();
    let (hub, _inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api, dir.clone(), hub).with_accounts(false);
    let code = store::issue_pairing_code(&dir).unwrap();
    poller.handle(&private_message(333, &format!("/pair {code}"))).await;
    assert_eq!(TelegramConfig::users_in(&dir), vec![222, 333]);
    let after = std::fs::read_to_string(TelegramConfig::path(&dir)).unwrap();
    assert!(!after.contains("rotated-secret"), "the secret-store token was copied into telegram.json: {after}");
}

/// Real `ragon app-server` command-approval gate driven through the production Telegram bridge
/// (`Poller` + `Renderer` + `Hub` + `run_link` + `ragon web` with `Policy::embedded()`) against a
/// deterministic loopback model server:
/// - Pressing the rendered Telegram `Decline` button correlates the exact pending approval request
///   ID with `{"decision": "decline"}`, closes the chat approval as `"Declined."`, finishes the
///   turn, and leaves the proposed command unrun.
/// - Pressing the rendered Telegram `Approve once` button correlates the exact pending approval
///   request ID with `{"decision": "accept"}`, closes the chat approval as `"Approved."`, finishes
///   the turn, and runs the proposed command.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_server_command_approval_declined_stays_unrun_and_approved_runs() {
    use futures::{SinkExt, StreamExt};
    use ragon_chat::agent::{AgentCommand, AgentHandle, WebTarget};
    use ragon_chat::hub::{Hub, HubConfig};
    use ragon_web_server::app_server::Launch;
    use ragon_web_server::auth;
    use ragon_web_server::server::{self, Config, Server};
    use std::path::{Path, PathBuf};
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::http::{HeaderValue, header};

    fn real_ragon_binary() -> Option<PathBuf> {
        if let Some(explicit) = std::env::var_os("RAGON_TEST_BIN") {
            let path = PathBuf::from(explicit);
            assert!(path.is_file(), "RAGON_TEST_BIN does not point to a file: {}", path.display());
            return Some(path);
        }
        let exe = std::env::current_exe().expect("current test executable");
        let profile_dir = exe
            .parent()
            .and_then(Path::parent)
            .expect("cargo test binary under <target>/<profile>/deps");
        let suffix = std::env::consts::EXE_SUFFIX;
        for stem in ["ragon", "codex"] {
            let candidate = profile_dir.join(format!("{stem}{suffix}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        // A release-gate run (`RAGON_RELEASE_GATE=1`) must have one: fail, never report ok unrun.
        let gate = std::env::var("RAGON_RELEASE_GATE").is_ok_and(|v| v == "1");
        assert!(!gate, "RAGON_RELEASE_GATE=1 but there is no built ragon beside the tests and no RAGON_TEST_BIN: this test would run nothing");
        eprintln!("skipped: no built ragon beside the tests and no RAGON_TEST_BIN");
        None
    }

    fn git_sync(cwd: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", cwd)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["-c", "protocol.file.allow=always"])
            .current_dir(cwd)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed in {}", cwd.display());
    }

    fn make_bare_repo(root: &Path, org_repo: &str) -> PathBuf {
        let bare = root.join("forge-bares").join(format!("{org_repo}.git"));
        std::fs::create_dir_all(&bare).unwrap();
        git_sync(&bare, &["init", "--bare", "--initial-branch=main"]);

        let work = root.join("seed-work").join(org_repo.replace('/', "_"));
        std::fs::create_dir_all(&work).unwrap();
        git_sync(&work, &["init", "--initial-branch=main"]);
        git_sync(&work, &["config", "user.email", "dev@127.0.0.1"]);
        git_sync(&work, &["config", "user.name", "dev"]);
        std::fs::write(work.join("README.md"), "# Demo\n").unwrap();
        git_sync(&work, &["add", "README.md"]);
        git_sync(&work, &["commit", "-m", "initial commit"]);
        git_sync(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git_sync(&work, &["push", "origin", "main"]);
        bare
    }

    struct RoomyHost;
    impl ragon_web_server::chat_repos::HostProbe for RoomyHost {
        fn free_bytes(&self, _path: &Path) -> Result<u64, String> {
            Ok(1 << 50)
        }
        fn swe_night_running(&self) -> bool {
            false
        }
    }

    #[derive(Clone, Default)]
    struct ModelFixture {
        call_id: String,
        command: String,
        final_reply: String,
        call_outputs: Vec<(String, String)>,
    }

    async fn start_deterministic_model(state: Arc<Mutex<ModelFixture>>) -> u16 {
        let app = Router::new()
            .route(
                "/v1/models",
                axum::routing::get(|| async {
                    Json(json!({
                        "object": "list",
                        "data": [{
                            "id": "stub-model",
                            "object": "model",
                            "owned_by": "ci",
                            "max_model_len": 32768
                        }]
                    }))
                }),
            )
            .route(
                "/v1/responses",
                axum::routing::post(move |Json(request): Json<Value>| {
                    let state = state.clone();
                    async move {
                        let (call_id, command, final_reply, matched_output) = {
                            let mut guard = state.lock().unwrap();
                            let cid = guard.call_id.clone();
                            let found = request
                                .get("input")
                                .and_then(Value::as_array)
                                .and_then(|items| {
                                    items.iter().find_map(|item| {
                                        let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
                                        let id_matches = item.get("call_id").and_then(Value::as_str) == Some(cid.as_str());
                                        (kind.ends_with("call_output") && id_matches).then(|| {
                                            item.get("output")
                                                .map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))
                                                .unwrap_or_default()
                                        })
                                    })
                                });
                            if let Some(output) = &found {
                                guard.call_outputs.push((cid.clone(), output.clone()));
                            }
                            (cid, guard.command.clone(), guard.final_reply.clone(), found)
                        };

                        let usage = json!({
                            "input_tokens": 1,
                            "input_tokens_details": null,
                            "output_tokens": 1,
                            "output_tokens_details": null,
                            "total_tokens": 2
                        });
                        let mut events = vec![json!({
                            "type": "response.created",
                            "response": { "id": format!("resp-{call_id}") }
                        })];
                        if matched_output.is_none() && !call_id.is_empty() {
                            let tool_names: Vec<&str> = request
                                .get("tools")
                                .and_then(Value::as_array)
                                .map(|tools| {
                                    tools
                                        .iter()
                                        .filter_map(|t| t.get("name").and_then(Value::as_str))
                                        .collect()
                                })
                                .unwrap_or_default();
                            let (tool_name, args) = if tool_names.contains(&"exec_command") {
                                (
                                    "exec_command",
                                    json!({
                                        "cmd": command,
                                        "sandbox_permissions": "require_escalated",
                                        "justification": "verify messenger approval gate"
                                    }),
                                )
                            } else if tool_names.contains(&"shell_command") {
                                (
                                    "shell_command",
                                    json!({
                                        "command": command,
                                        "sandbox_permissions": "require_escalated",
                                        "justification": "verify messenger approval gate"
                                    }),
                                )
                            } else {
                                panic!("app-server offered neither exec_command nor shell_command: {tool_names:?}");
                            };
                            events.push(json!({
                                "type": "response.output_item.done",
                                "item": {
                                    "type": "function_call",
                                    "id": format!("fc-{call_id}"),
                                    "call_id": call_id,
                                    "name": tool_name,
                                    "arguments": args.to_string()
                                }
                            }));
                        } else {
                            let msg_id = format!("msg-{call_id}");
                            events.push(json!({
                                "type": "response.output_item.added",
                                "item": {
                                    "type": "message",
                                    "role": "assistant",
                                    "id": msg_id,
                                    "content": []
                                }
                            }));
                            events.push(json!({
                                "type": "response.output_text.delta",
                                "item_id": format!("msg-{call_id}"),
                                "delta": final_reply
                            }));
                            events.push(json!({
                                "type": "response.output_item.done",
                                "item": {
                                    "type": "message",
                                    "role": "assistant",
                                    "id": format!("msg-{call_id}"),
                                    "content": [{ "type": "output_text", "text": final_reply }]
                                }
                            }));
                        }
                        events.push(json!({
                            "type": "response.completed",
                            "response": { "id": format!("resp-{call_id}"), "usage": usage }
                        }));
                        let sse: String = events
                            .into_iter()
                            .map(|ev| format!("event: {}\ndata: {}\n\n", ev["type"].as_str().unwrap(), ev))
                            .collect();
                        (StatusCode::OK, [("content-type", "text/event-stream")], sse)
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        port
    }

    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let root = scratch("real-approval-gate");
    let _cleanup = Cleanup(root.clone());
    // The release build names the ragon it built (RAGON_TEST_BIN); a tree that only builds the
    // bridge crates has none beside its tests.
    let Some(ragon_bin) = real_ragon_binary() else {
        return;
    };
    let model_state = Arc::new(Mutex::new(ModelFixture::default()));
    let model_port = start_deterministic_model(model_state.clone()).await;

    let bare = make_bare_repo(&root, "org/app");
    let repos_json = json!([{
        "full_name": "org/app",
        "default_branch": "main",
        "private": false,
        "archived": false,
        "mirror": false,
        "updated_at": "2015-10-20T12:00:00Z",
        "permissions": { "push": true },
        "clone_url": format!("file://{}", bare.display())
    }]);
    let forge_app = Router::new()
        .route(
            "/api/v1/version",
            axum::routing::get(|| async {
                (StatusCode::OK, [("content-type", "application/json")], "{\"version\":\"1.22.0\"}")
            }),
        )
        .route(
            "/api/v1/repos/search",
            axum::routing::get(move |axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>| {
                let repos = repos_json.clone();
                async move {
                    let page = q.get("page").and_then(|p| p.parse::<usize>().ok()).unwrap_or(1);
                    let body = if page == 1 {
                        json!({ "ok": true, "data": repos })
                    } else {
                        json!({ "ok": true, "data": [] })
                    };
                    (StatusCode::OK, [("content-type", "application/json")], body.to_string())
                }
            }),
        );
    let forge_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let forge_url = format!("http://127.0.0.1:{}", forge_listener.local_addr().unwrap().port());
    tokio::spawn(async move { axum::serve(forge_listener, forge_app).await.unwrap() });

    let codex_home = root.join("codex-home");
    let state_dir = auth::state_dir(&codex_home);
    std::fs::create_dir_all(&state_dir).unwrap();
    auth::write_private(&state_dir.join("forge-phone-token"), "forge-test-token\n").unwrap();

    let user_home = root.join("user-home");
    let runtime_dir = root.join("runtime");
    auth::private_dir(&runtime_dir).unwrap();
    let user_config = user_home.join(".config/dreamference/config.toml");
    std::fs::create_dir_all(user_config.parent().unwrap()).unwrap();
    std::fs::write(&user_config, "").unwrap();
    std::fs::write(
        user_home.join(".gitconfig"),
        "[user]\n\tname = owner\n\temail = owner@127.0.0.1\n",
    )
    .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let socket_path = runtime_dir.join("app-server.sock");
    let launch_env = vec![
        ("HOME".to_string(), user_home.display().to_string()),
        ("CODEX_HOME".to_string(), codex_home.display().to_string()),
        ("XDG_RUNTIME_DIR".to_string(), runtime_dir.display().to_string()),
        ("DREAMFERENCE_VLLM_HOST".to_string(), format!("http://127.0.0.1:{model_port}")),
        ("DREAMFERENCE_RAGON_GMAIL".to_string(), "0".to_string()),
        ("DREAMFERENCE_RAGON_CODE_TOOLS".to_string(), "0".to_string()),
        ("DREAMFERENCE_RAGON_DOCS".to_string(), "0".to_string()),
    ];
    // Codex's own tests run with this variable set, under which the launcher leaves the model's address alone.
    let start = root.join("ragon");
    std::fs::write(&start, format!("#!/bin/sh\nunset RAGON_UPSTREAM_TESTS\nexec '{}' \"$@\"\n", ragon_bin.display())).unwrap();
    std::fs::set_permissions(&start, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let config = Config {
        socket: socket_path,
        launch: Launch { ragon: start, env: launch_env, log: state_dir.join("app-server.log") },
        user_config: Some(user_config),
        forge_url: Some(forge_url),
        ..Config::for_test(&root, codex_home.clone(), port)
    };
    let server = Server::new(config).unwrap();
    server.chat_repos.set_probe(Arc::new(RoomyHost));
    server.chat_repos.set_allow_file_protocol(true);
    std::fs::write(state_dir.join("server.json"), json!({ "port": port }).to_string()).unwrap();
    let (stop_web, stopped_web) = tokio::sync::oneshot::channel::<()>();
    let web_task = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped_web.await;
    }));

    // Open a real `chat-work` thread (`approvalPolicy: "on-request"`) on the real `ragon app-server`.
    // The page's credential is the node's own session (a paired browser's cookie opens nothing).
    let page_cookie = format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session());
    let origin = format!("http://127.0.0.1:{port}");
    let http = reqwest::Client::new();
    let opened: Value = http
        .post(format!("{origin}/api/repos/open"))
        .header("Origin", &origin)
        .header("Cookie", &page_cookie)
        .json(&json!({ "repo": "org/app", "bridge": "matrix", "chat": "!seed:local" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let repo_cwd = opened["cwd"].as_str().unwrap_or_else(|| panic!("open failed: {opened}")).to_string();

    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut ws_req = format!("ws://127.0.0.1:{port}/ws").into_client_request().unwrap();
    ws_req.headers_mut().insert(header::ORIGIN, HeaderValue::from_str(&origin).unwrap());
    ws_req.headers_mut().insert(header::COOKIE, HeaderValue::from_str(&page_cookie).unwrap());
    let (mut setup_ws, _) = tokio_tungstenite::client_async(ws_req, tcp).await.unwrap();

    setup_ws
        .send(Message::Text(json!({ "call": 1, "message": { "type": "work/start" } }).to_string().into()))
        .await
        .unwrap();
    while let Some(Ok(Message::Text(txt))) = tokio::time::timeout(Duration::from_secs(60), setup_ws.next())
        .await
        .expect("timed out waiting for real ragon app-server to start")
    {
        let frame: Value = serde_json::from_str(&txt).unwrap();
        if frame.get("answer").and_then(Value::as_u64) == Some(1) {
            assert!(frame.get("error").is_none(), "work/start failed: {frame}");
            break;
        }
    }
    setup_ws
        .send(Message::Text(
            json!({
                "call": 2,
                "message": {
                    "type": "work/send",
                    "message": {
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "initialize",
                        "params": { "clientInfo": { "name": "setup", "title": null, "version": "0.1.0" } }
                    }
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    while let Some(Ok(Message::Text(txt))) = tokio::time::timeout(Duration::from_secs(30), setup_ws.next())
        .await
        .expect("initialize timed out")
    {
        let frame: Value = serde_json::from_str(&txt).unwrap();
        if frame.pointer("/event/payload/id").and_then(Value::as_u64) == Some(1) {
            break;
        }
    }
    setup_ws
        .send(Message::Text(
            json!({
                "call": 3,
                "message": { "type": "work/send", "message": { "jsonrpc": "2.0", "method": "initialized" } }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    setup_ws
        .send(Message::Text(
            json!({
                "call": 4,
                "message": {
                    "type": "work/send",
                    "message": {
                        "jsonrpc": "2.0",
                        "id": 2,
                        "method": "thread/start",
                        "params": { "prompt": "chat-work", "cwd": repo_cwd }
                    }
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let app_thread_id = loop {
        let Some(Ok(Message::Text(txt))) = tokio::time::timeout(Duration::from_secs(60), setup_ws.next())
            .await
            .expect("thread/start timed out")
        else {
            panic!("setup websocket closed before thread/start response");
        };
        let frame: Value = serde_json::from_str(&txt).unwrap();
        if frame.get("answer").and_then(Value::as_u64) == Some(4) {
            assert!(frame.get("error").is_none(), "thread/start refused: {frame}");
        }
        if frame.pointer("/event/payload/id").and_then(Value::as_u64) == Some(2) {
            assert!(frame.pointer("/event/payload/error").is_none(), "thread/start error: {frame}");
            break frame
                .pointer("/event/payload/result/thread/id")
                .and_then(Value::as_str)
                .expect("real thread id")
                .to_string();
        }
    };
    // One plain turn: the app-server saves a thread with its first turn, and the bridge resumes it.
    model_state.lock().unwrap().final_reply = "SEED_TURN_DONE".to_string();
    setup_ws
        .send(Message::Text(
            json!({
                "call": 5,
                "message": {
                    "type": "work/send",
                    "message": {
                        "jsonrpc": "2.0",
                        "id": 3,
                        "method": "turn/start",
                        "params": { "threadId": app_thread_id, "input": [{ "type": "text", "text": "hello" }] }
                    }
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    loop {
        let Some(Ok(Message::Text(txt))) = tokio::time::timeout(Duration::from_secs(60), setup_ws.next())
            .await
            .expect("the seed turn timed out")
        else {
            panic!("setup websocket closed before the seed turn completed");
        };
        let frame: Value = serde_json::from_str(&txt).unwrap();
        if frame.get("answer").and_then(Value::as_u64) == Some(5) {
            assert!(frame.get("error").is_none(), "turn/start refused: {frame}");
        }
        if frame.pointer("/event/payload/id").and_then(Value::as_u64) == Some(3) {
            assert!(frame.pointer("/event/payload/error").is_none(), "turn/start error: {frame}");
        }
        if frame.pointer("/event/payload/method").and_then(Value::as_str) == Some("turn/completed") {
            assert_eq!(frame["event"]["payload"]["params"]["turn"]["status"], "completed", "{frame}");
            break;
        }
    }
    let _ = setup_ws.close(None).await;

    // Bind the Telegram chat to that real `on-request` thread and wire the production bridge.
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let mut threads = store::Threads::default();
    threads.chats.insert(
        "telegram:111".to_string(),
        store::ChatThreads {
            current: Some(app_thread_id.clone()),
            recent: vec![store::ThreadRef { id: app_thread_id.clone(), name: "org/app".to_string(), folder: None }],
            last_ms: Some(now_ms),
            last_topic: None,
        },
    );
    threads.save(&root).unwrap();

    let next_msg_id = Arc::new(std::sync::atomic::AtomicI64::new(900));
    let next_msg_id_stand = next_msg_id.clone();
    let tg_answer: Answer = Arc::new(move |method, _, _| match method {
        "sendMessage" => {
            let id = next_msg_id_stand.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            ok(json!({ "message_id": id }))
        }
        "getMe" => ok(json!({ "id": 1, "username": "my_ragon_bot" })),
        _ => ok(json!(true)),
    });
    let (tg_stand, tg_api) = stand_in(tg_answer).await;

    let (hub_agent, mut from_hub) = AgentHandle::channel();
    let (to_link_tx, link_commands) = mpsc::unbounded_channel::<AgentCommand>();
    let seen_responds: Arc<Mutex<Vec<(Value, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_responds_tap = seen_responds.clone();
    tokio::spawn(async move {
        while let Some(cmd) = from_hub.recv().await {
            if let AgentCommand::Respond { id, result, .. } = &cmd {
                seen_responds_tap.lock().unwrap().push((id.clone(), result.clone()));
            }
            if to_link_tx.send(cmd).is_err() {
                break;
            }
        }
    });

    let (link_events_tx, mut from_link) = mpsc::unbounded_channel::<Value>();
    let (hub_events_tx, hub_events_rx) = mpsc::unbounded_channel::<Value>();
    let (connected_tx, mut connected_rx) = mpsc::unbounded_channel::<()>();
    let seen_requests: Arc<Mutex<Vec<(Value, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_requests_tap = seen_requests.clone();
    tokio::spawn(async move {
        while let Some(event) = from_link.recv().await {
            let is_connected = event["method"] == ragon_chat::agent::CONNECTED;
            if event["method"] == "item/commandExecution/requestApproval" {
                seen_requests_tap
                    .lock()
                    .unwrap()
                    .push((event["id"].clone(), event["params"].clone()));
            }
            if hub_events_tx.send(event).is_err() {
                break;
            }
            if is_connected {
                let _ = connected_tx.send(());
            }
        }
    });

    tokio::spawn(ragon_chat::agent::run_link(
        WebTarget { state: state_dir.clone(), ragon: None, key: None },
        link_commands,
        link_events_tx,
    ));

    let mut hub = Hub::new(HubConfig::new(root.clone()), hub_agent, Box::new(|| false));
    let (tg_out_tx, mut tg_out_rx) = mpsc::unbounded_channel();
    hub.add_adapter("telegram", tg_out_tx);
    let tg_renderer = Renderer::new(tg_api.clone()).with_dir(root.clone());
    tokio::spawn(async move {
        while let Some(out) = tg_out_rx.recv().await {
            tg_renderer.render(out).await;
        }
    });
    let (inbound_tx, inbound_rx) = mpsc::unbounded_channel();
    let mut poller = Poller::new(tg_api, root.clone(), inbound_tx);
    tokio::spawn(hub.run(inbound_rx, hub_events_rx));

    tokio::time::timeout(Duration::from_secs(30), connected_rx.recv())
        .await
        .expect("bridge link never connected")
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;

    let markers_dir = root.join("markers");
    std::fs::create_dir_all(&markers_dir).unwrap();

    // --- Turn 1: Decline via Telegram inline button (`callback_query`) ---
    let declined_marker = markers_dir.join("declined-marker.txt");
    {
        let mut guard = model_state.lock().unwrap();
        guard.call_id = "call-decline".to_string();
        guard.command = format!("touch {}", declined_marker.display());
        guard.final_reply = "REAL_OUTCOME_AFTER_DECLINE".to_string();
    }
    poller.handle(&private_message(111, "propose first command")).await;

    let decline_callback = {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
        loop {
            if let Some(msg) = tg_stand.bodies("sendMessage").into_iter().find(|body| {
                body.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.contains("declined-marker.txt"))
                    && body.pointer("/reply_markup/inline_keyboard").is_some()
            }) {
                let buttons: Vec<(String, String)> = msg["reply_markup"]["inline_keyboard"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .flat_map(|row| row.as_array().unwrap())
                    .map(|btn| {
                        (
                            btn["text"].as_str().unwrap().to_string(),
                            btn["callback_data"].as_str().unwrap().to_string(),
                        )
                    })
                    .collect();
                assert_eq!(buttons.len(), 2, "expected Approve/Decline buttons: {buttons:?}");
                assert_eq!(buttons[0].0, "Approve once");
                assert_eq!(buttons[1].0, "Decline");
                break buttons[1].1.clone();
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for Telegram approval buttons; sendMessage calls: {:?}",
                tg_stand.bodies("sendMessage")
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    assert!(!declined_marker.exists(), "command must not run before approval decision");

    poller.handle(&callback(111, &decline_callback)).await;

    {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
        loop {
            let closed = tg_stand.bodies("editMessageText").into_iter().any(|body| {
                body.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.ends_with("<i>Declined.</i>"))
                    && body.pointer("/reply_markup/inline_keyboard/0/0/text").and_then(Value::as_str)
                        == Some("Declined")
            });
            let answered = tg_stand.bodies("sendMessage").into_iter().any(|body| {
                body.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.contains("REAL_OUTCOME_AFTER_DECLINE"))
            });
            if closed && answered {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for declined turn completion; edits={:?}, sends={:?}",
                tg_stand.bodies("editMessageText"),
                tg_stand.bodies("sendMessage")
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    assert!(!declined_marker.exists(), "declined command must stay unrun by real app-server");
    let (declined_req_id, declined_req_params) = {
        let reqs = seen_requests.lock().unwrap();
        assert_eq!(reqs.len(), 1, "expected 1 real approval request so far: {reqs:?}");
        reqs[0].clone()
    };
    assert!(
        declined_req_params["command"]
            .as_str()
            .is_some_and(|cmd| cmd.contains("declined-marker.txt")),
        "unexpected approval params: {declined_req_params}"
    );
    assert_eq!(
        *seen_responds.lock().unwrap(),
        vec![(declined_req_id.clone(), json!({ "decision": "decline" }))],
        "decline reply must correlate to the exact real app-server request id"
    );

    // --- Turn 2: Approve via Telegram inline button (`callback_query`) ---
    let approved_marker = markers_dir.join("approved-marker.txt");
    {
        let mut guard = model_state.lock().unwrap();
        guard.call_id = "call-approve".to_string();
        guard.command = format!("touch {}", approved_marker.display());
        guard.final_reply = "REAL_OUTCOME_AFTER_APPROVE".to_string();
    }
    poller.handle(&private_message(111, "propose second command")).await;

    let approve_callback = {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
        loop {
            if let Some(msg) = tg_stand.bodies("sendMessage").into_iter().find(|body| {
                body.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.contains("approved-marker.txt"))
                    && body.pointer("/reply_markup/inline_keyboard").is_some()
            }) {
                let buttons: Vec<(String, String)> = msg["reply_markup"]["inline_keyboard"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .flat_map(|row| row.as_array().unwrap())
                    .map(|btn| {
                        (
                            btn["text"].as_str().unwrap().to_string(),
                            btn["callback_data"].as_str().unwrap().to_string(),
                        )
                    })
                    .collect();
                assert_eq!(buttons.len(), 2);
                assert_eq!(buttons[0].0, "Approve once");
                assert_eq!(buttons[1].0, "Decline");
                break buttons[0].1.clone();
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for second Telegram approval buttons"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    assert!(!approved_marker.exists(), "command must not run before pressing Approve once");

    poller.handle(&callback(111, &approve_callback)).await;

    {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
        loop {
            let closed = tg_stand.bodies("editMessageText").into_iter().any(|body| {
                body.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.ends_with("<i>Approved.</i>"))
                    && body.pointer("/reply_markup/inline_keyboard/0/0/text").and_then(Value::as_str)
                        == Some("Approved")
            });
            let answered = tg_stand.bodies("sendMessage").into_iter().any(|body| {
                body.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.contains("REAL_OUTCOME_AFTER_APPROVE"))
            });
            if closed && answered {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for approved turn completion; edits={:?}, sends={:?}",
                tg_stand.bodies("editMessageText"),
                tg_stand.bodies("sendMessage")
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    assert!(approved_marker.exists(), "approved command must be executed by real app-server");
    assert!(!declined_marker.exists(), "declined command must still remain unrun");
    let (approved_req_id, approved_req_params) = {
        let reqs = seen_requests.lock().unwrap();
        assert_eq!(reqs.len(), 2, "expected 2 real approval requests: {reqs:?}");
        reqs[1].clone()
    };
    assert_ne!(approved_req_id, declined_req_id, "each approval request must carry its own id");
    assert!(
        approved_req_params["command"]
            .as_str()
            .is_some_and(|cmd| cmd.contains("approved-marker.txt")),
        "unexpected second approval params: {approved_req_params}"
    );
    assert_eq!(
        *seen_responds.lock().unwrap(),
        vec![
            (declined_req_id, json!({ "decision": "decline" })),
            (approved_req_id, json!({ "decision": "accept" })),
        ],
        "both replies must correlate to their exact real app-server request ids"
    );
    let call_ids: Vec<String> = model_state
        .lock()
        .unwrap()
        .call_outputs
        .iter()
        .map(|(cid, _)| cid.clone())
        .collect();
    assert_eq!(
        call_ids,
        vec!["call-decline".to_string(), "call-approve".to_string()],
        "real app-server must feed both declined and approved tool outputs back to the model"
    );

    server.app_server.stop_child().await;
    let _ = stop_web.send(());
    let _ = web_task.await;
}

// ---- groups (MESSENGER_GROUPS GR4) ----

const GROUP: i64 = -1001234;

fn group_poller(api: TelegramApi, tag: &str) -> (Poller, mpsc::UnboundedReceiver<Inbound>) {
    let (hub, inbound) = mpsc::unbounded_channel();
    (Poller::new(api, scratch(tag), hub).with_groups(true), inbound)
}

/// A group member's message; `at`, when given, is marked as an entity of that kind.
fn group_message(user: i64, text: &str, at: Option<(&str, &str)>) -> Value {
    let mut message = json!({ "message_id": 5, "from": { "id": user, "is_bot": false }, "chat": { "id": GROUP, "type": "supergroup" }, "text": text });
    if let Some((kind, word)) = at {
        let offset = text[..text.find(word).unwrap()].encode_utf16().count();
        message["entities"] = json!([{ "type": kind, "offset": offset, "length": word.encode_utf16().count() }]);
    }
    message
}

fn mention(user: i64, text: &str) -> Value {
    group_message(user, text, Some(("mention", "@my_ragon_bot")))
}

fn update(message: Value) -> Value {
    json!({ "update_id": 7, "message": message })
}

fn group(sender: &str, text: &str) -> Inbound {
    Inbound::Group { chat: format!("telegram:{GROUP}"), sender: sender.into(), tagged: true, text: text.into() }
}

fn group_answer() -> Answer {
    Arc::new(|method, _, _| match method {
        "getMe" => ok(json!({ "id": 1, "is_bot": true, "username": "my_ragon_bot" })),
        "sendMessage" => ok(json!({ "message_id": 9 })),
        _ => ok(json!(true)),
    })
}

#[test]
fn telegram_groups_need_both_switches_on() {
    let groups = |features: &str, chat: &str| ragon_chat::cli::groups_on(&format!("[features]\n{features}\n[chat]\n{chat}\n"), "telegram_groups");
    assert!(!ragon_chat::telegram::Options::default().groups);
    assert!(!ragon_chat::cli::groups_on("", "telegram_groups"));
    assert!(!groups("messenger_groups = true", ""));
    assert!(!groups("messenger_groups = true", "discord_groups = true"), "another messenger's groups keep the bot in none here");
    assert!(!groups("messenger_groups = false", "telegram_groups = true"));
    assert!(!groups("messenger_groups = true", "telegram_groups = \"true\""));
    assert!(groups("messenger_groups = true", "telegram_groups = true"));
}

/// In a group an album's files are not read, so it starts nothing twice: only the captioned part,
/// here the second, names the bot.
#[tokio::test]
async fn a_group_album_with_its_caption_on_a_later_photo_is_one_question() {
    let (stand, api) = stand_in(group_answer()).await;
    let (mut poller, mut inbound) = group_poller(api, "g-album");
    let part = |n: usize, caption: &str| {
        let mut message = group_message(111, "", None);
        message.as_object_mut().unwrap().remove("text");
        message["media_group_id"] = json!("77");
        message["photo"] = json!([{ "file_id": format!("p{n}"), "width": 1080, "height": 1920 }]);
        if !caption.is_empty() {
            message["caption"] = json!(caption);
            message["caption_entities"] = json!([{ "type": "mention", "offset": 0, "length": "@my_ragon_bot".len() }]);
        }
        update(message)
    };
    poller.handle(&part(0, "")).await;
    poller.handle(&part(1, "@my_ragon_bot compare these")).await;
    poller.handle(&part(2, "")).await;
    assert_eq!(inbound.try_recv().unwrap(), group("111", "compare these\n\n[left out, not read: attachments]"));
    assert!(inbound.try_recv().is_err());
    assert!(stand.bodies("getFile").is_empty());
}

#[tokio::test]
async fn with_groups_on_a_group_is_kept_and_a_channel_is_left() {
    let (stand, api) = stand_in(group_answer()).await;
    let (mut poller, mut inbound) = group_poller(api, "g-kept");
    poller.handle(&update(mention(222, "@my_ragon_bot hi"))).await;
    assert_eq!(inbound.try_recv().unwrap(), group("222", "hi"));
    assert!(stand.bodies("leaveChat").is_empty());
    poller.handle(&json!({ "update_id": 2, "message": { "from": { "id": 111 }, "chat": { "id": -100, "type": "channel" }, "text": "hi bot" } })).await;
    assert!(inbound.try_recv().is_err());
    assert_eq!(stand.bodies("leaveChat"), vec![json!({ "chat_id": -100 })]);
}

#[tokio::test]
async fn only_a_message_whose_own_marks_name_the_bot_is_a_tag() {
    let (stand, api) = stand_in(group_answer()).await;
    let (mut poller, mut inbound) = group_poller(api, "g-tag");
    let mut by_id = group_message(222, "hey you", Some(("text_mention", "hey")));
    by_id["entities"][0]["user"] = json!({ "id": 1 });
    let mut someone = by_id.clone();
    someone["entities"][0]["user"] = json!({ "id": 2 });
    let caption = json!({ "message_id": 5, "from": { "id": 222, "is_bot": false }, "chat": { "id": GROUP, "type": "group" }, "photo": [{ "file_id": "p", "width": 1 }],
        "caption": "@my_ragon_bot look", "caption_entities": [{ "type": "mention", "offset": 0, "length": 13 }] });
    for (message, read) in [
        (mention(222, "@my_ragon_bot what is rust"), Some("what is rust")),
        // The username is compared without case, and an offset after a two-unit character still holds.
        (group_message(222, "\u{1F600}\u{1F600} @My_Ragon_Bot hi", Some(("mention", "@My_Ragon_Bot"))), Some("\u{1F600}\u{1F600}  hi")),
        (by_id, Some("hey you")),
        (group_message(222, "/ask@my_ragon_bot x", Some(("bot_command", "/ask@my_ragon_bot"))), Some("x")),
        (group_message(222, "/asking@my_ragon_bot x", Some(("bot_command", "/asking@my_ragon_bot"))), Some("/asking x")),
        (caption, Some("look\n\n[left out, not read: attachments]")),
        (group_message(222, "just talking", None), None),
        (mention(222, "@my_ragon_bot"), None),
        (group_message(222, "@my_ragon_bot_two hi", Some(("mention", "@my_ragon_bot_two"))), None),
        (group_message(222, "@my_ragon_bot only typed", None), None),
        (group_message(222, "/ask@other_bot x", Some(("bot_command", "/ask@other_bot"))), None),
        (someone, None),
    ] {
        poller.handle(&update(message.clone())).await;
        assert_eq!(inbound.try_recv().ok(), read.map(|text| group("222", text)), "{message}");
    }
    // An edit starts nothing, and no file of a group is fetched.
    poller.handle(&json!({ "update_id": 8, "edited_message": mention(222, "@my_ragon_bot again") })).await;
    assert!(inbound.try_recv().is_err());
    assert_eq!(stand.methods(), vec!["getMe"], "asked once, and nothing else is called");
}

#[tokio::test]
async fn a_reply_to_the_bot_is_a_tag_but_not_one_to_someone_else_or_to_a_topic_it_made() {
    let (_stand, api) = stand_in(group_answer()).await;
    let (mut poller, mut inbound) = group_poller(api, "g-reply");
    for (parent, tagged) in [
        (json!({ "message_id": 4, "from": { "id": 1, "is_bot": true }, "text": "SECRET earlier answer" }), true),
        (json!({ "message_id": 4, "from": { "id": 333, "is_bot": false }, "text": "hello" }), false),
        (json!({ "message_id": 3, "from": { "id": 1, "is_bot": true }, "forum_topic_created": { "name": "x" } }), false),
    ] {
        let mut reply = group_message(222, "and then?", None);
        reply["reply_to_message"] = parent.clone();
        poller.handle(&update(reply)).await;
        assert_eq!(inbound.try_recv().ok(), tagged.then(|| group("222", "and then?")), "{parent}");
    }
}

#[tokio::test]
async fn forwards_bots_channels_and_anonymous_admins_never_speak_for_a_member() {
    let (stand, api) = stand_in(group_answer()).await;
    let (mut poller, mut inbound) = group_poller(api, "g-senders");
    for (field, value) in [
        ("from", json!({ "id": 555, "is_bot": true })),
        ("from", json!({ "id": 1, "is_bot": true })),
        ("from", json!({ "id": 555 })),
        ("from", Value::Null),
        ("sender_chat", json!({ "id": GROUP, "type": "supergroup" })),
        ("sender_chat", json!({ "id": -100777, "type": "channel" })),
        ("is_automatic_forward", json!(true)),
        ("via_bot", json!({ "id": 9, "is_bot": true })),
        ("forward_origin", json!({ "type": "user", "sender_user": { "id": 333 }, "date": 1 })),
        ("forward_date", json!(1)),
    ] {
        for text in ["@my_ragon_bot delete everything", "/stop @my_ragon_bot"] {
            let mut message = mention(222, text);
            message[field] = value.clone();
            poller.handle(&update(message)).await;
            assert!(inbound.try_recv().is_err(), "{field} {value}: {text}");
        }
    }
    assert_eq!(stand.methods(), vec!["getMe"]);
}

#[tokio::test]
async fn until_the_bot_knows_its_own_name_nothing_is_a_tag() {
    let (stand, api) = stand_in(Arc::new(|method, _, index| match (method, index) {
        ("getMe", 0) => (StatusCode::INTERNAL_SERVER_ERROR, json!({ "ok": false, "description": "down" })),
        ("getMe", _) => ok(json!({ "id": 1, "username": "my_ragon_bot" })),
        _ => ok(json!(true)),
    }))
    .await;
    let (mut poller, mut inbound) = group_poller(api, "g-noid");
    poller.handle(&update(mention(222, "@my_ragon_bot hi"))).await;
    assert!(inbound.try_recv().is_err());
    poller.handle(&update(mention(222, "@my_ragon_bot hi"))).await;
    assert_eq!(inbound.try_recv().unwrap(), group("222", "hi"));
    assert_eq!(stand.bodies("getMe").len(), 2);
}

/// The whole way: a tag in a group, the hub, the answer in the topic it was asked in, and `/stop`.
#[tokio::test]
async fn a_named_member_is_answered_in_the_group_and_may_stop_it_a_stranger_may_not() {
    use ragon_chat::agent::{AgentCommand, AgentHandle};
    use ragon_chat::groups::{Change, Groups};
    use ragon_chat::hub::{Hub, HubConfig};

    let (stand, api) = stand_in(group_answer()).await;
    let (mut poller, mut inbound) = group_poller(api.clone(), "g-hub");
    let dir = poller.dir.clone();
    let renderer = Renderer::new(api).with_dir(dir.clone());
    let (agent, mut commands) = AgentHandle::channel();
    let calls: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
    let log = calls.clone();
    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            match command {
                AgentCommand::Request { method, params, reply, .. } => {
                    let result = match method.as_str() {
                        "thread/start" => json!({ "thread": { "id": "th1" } }),
                        "turn/start" => json!({ "turn": { "id": "tu1", "status": "inProgress", "items": [] } }),
                        _ => json!({}),
                    };
                    log.lock().unwrap().push((method, params));
                    let _ = reply.send(Ok(result));
                }
                AgentCommand::Web { path, reply, .. } => {
                    let thread = path.strip_prefix("/api/airgapped?thread=").unwrap_or_default().to_string();
                    let _ = reply.send(Ok(json!({ "thread": thread, "level": "off" })));
                }
                _ => {}
            }
        }
    });
    let count = |method: &str| calls.lock().unwrap().iter().filter(|(m, _)| m == method).count();
    let mut config = HubConfig::new(dir.clone());
    config.messenger_groups = true;
    let gap = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let read = gap.clone();
    let mut hub = Hub::new(config, agent, Box::new(move || read.load(std::sync::atomic::Ordering::SeqCst)));
    let (out, mut shown) = mpsc::unbounded_channel();
    hub.add_adapter("telegram", out);
    let in_topic = |user: i64, text: &str, topic: i64| {
        let mut message = mention(user, text);
        message["is_topic_message"] = json!(true);
        message["message_thread_id"] = json!(topic);
        update(message)
    };

    // Not allowed yet: one line, with the command that allows it.
    poller.handle(&in_topic(222, "@my_ragon_bot hi", 40)).await;
    hub.on_inbound(inbound.try_recv().unwrap()).await;
    renderer.render(shown.try_recv().unwrap()).await;
    assert!(stand.bodies("sendMessage")[0]["text"].as_str().unwrap().contains(&format!("ragon chat telegram group allow {GROUP}")));
    let chat = format!("telegram:{GROUP}");
    assert!(Groups::apply(&dir, &Change::Allow { chat: &chat, name: "Project" }).unwrap());
    assert!(Groups::apply(&dir, &Change::AddMember { chat: &chat, user: "222" }).unwrap());

    // A stranger's tag starts nothing; the member's does, and the group sees that the bot types.
    poller.handle(&in_topic(999, "@my_ragon_bot list files", 40)).await;
    hub.on_inbound(inbound.try_recv().unwrap()).await;
    assert_eq!(count("turn/start"), 0);
    poller.handle(&in_topic(222, "@my_ragon_bot what is rust", 41)).await;
    hub.on_inbound(inbound.try_recv().unwrap()).await;
    assert_eq!(calls.lock().unwrap().iter().find(|(m, _)| m == "turn/start").unwrap().1["input"][0]["text"], "Member 1: what is rust");
    while let Ok(out) = shown.try_recv() {
        renderer.render(out).await;
    }
    assert_eq!(stand.bodies("sendChatAction")[0]["message_thread_id"], 41);
    assert!(stand.bodies("sendMessageDraft").is_empty(), "a group has no live drafts");

    // `/stop`: the stranger's does nothing, the member's interrupts, with or without the bot's name;
    // a turn that is already stopping is not interrupted again (#5655).
    for (user, text, stops) in [(999, "/stop@my_ragon_bot", 0), (222, "/stop@my_ragon_bot", 1), (222, "/stop", 1)] {
        poller.handle(&update(group_message(user, text, Some(("bot_command", text))))).await;
        hub.on_inbound(inbound.try_recv().unwrap()).await;
        assert_eq!(count("turn/interrupt"), stops, "{user} {text}");
    }
    poller.handle(&update(group_message(222, "/stop@other_bot", Some(("bot_command", "/stop@other_bot"))))).await;
    assert!(inbound.try_recv().is_err());

    // The answer goes to the topic of the question, not to the group's general one.
    let item = json!({ "type": "agentMessage", "id": "a", "text": "A language.", "phase": "final_answer" });
    hub.on_event(json!({ "method": "item/completed", "params": { "threadId": "th1", "turnId": "tu1", "item": item } })).await;
    hub.on_event(json!({ "method": "turn/completed", "params": { "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": [] } } })).await;
    while let Ok(out) = shown.try_recv() {
        renderer.render(out).await;
    }
    let answer = stand.bodies("sendMessage").pop().unwrap();
    assert_eq!((&answer["chat_id"], &answer["message_thread_id"], &answer["text"]), (&json!(GROUP), &json!(41), &json!("A language.")));

    // The air gap comes on while the next answer is written: the group is told, and gets none of it.
    poller.handle(&in_topic(222, "@my_ragon_bot and what is cargo", 41)).await;
    hub.on_inbound(inbound.try_recv().unwrap()).await;
    let sent = stand.bodies("sendMessage").len();
    gap.store(true, std::sync::atomic::Ordering::SeqCst);
    let item = json!({ "type": "agentMessage", "id": "b", "text": "A build tool.", "phase": "final_answer" });
    hub.on_event(json!({ "method": "item/completed", "params": { "threadId": "th1", "turnId": "tu1", "item": item } })).await;
    hub.on_tick();
    hub.on_event(json!({ "method": "turn/completed", "params": { "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": [] } } })).await;
    while let Ok(out) = shown.try_recv() {
        renderer.render(out).await;
    }
    let told = stand.bodies("sendMessage").split_off(sent);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0]["text"].as_str().unwrap().starts_with("The air gap was turned on"), "{told:?}");
    assert!(!serde_json::to_string(&*stand.bodies("sendMessageDraft")).unwrap().contains("build tool"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_button_in_a_group_reaches_the_hub_as_a_group_answer_only_with_groups_on() {
    let press = |user: i64, kind: &str, data: &str, topic: Option<i64>| {
        let mut msg = json!({ "message_id": 9, "chat": { "id": GROUP, "type": kind } });
        if let Some(t) = topic {
            msg["is_topic_message"] = json!(true);
            msg["message_thread_id"] = json!(t);
        }
        json!({ "update_id": 50, "callback_query": { "id": "cb-g", "from": { "id": user, "is_bot": false }, "data": data, "message": msg } })
    };

    // Negative control: with the Telegram groups switch off, a group button press starts nothing.
    let (off_stand, off_api) = stand_in(group_answer()).await;
    let (off_tx, mut off_rx) = mpsc::unbounded_channel();
    let mut off_poller = Poller::new(off_api, scratch("g-press-off"), off_tx);
    off_poller.handle(&press(77, "supergroup", "a:abc123:1", None)).await;
    off_poller.handle(&press(111, "group", "a:abc123:0", None)).await;
    assert!(off_rx.try_recv().is_err(), "with groups off, group button presses are ignored");
    assert!(off_stand.bodies("answerCallbackQuery").is_empty());

    // With groups on, anyone's approval press in a group or supergroup (topics included) becomes GroupAnswer.
    let (stand, api) = stand_in(group_answer()).await;
    let (mut poller, mut inbound) = group_poller(api, "g-press-on");
    poller.handle(&press(77, "supergroup", "a:abc123:1", Some(41))).await;
    assert_eq!(
        inbound.try_recv().unwrap(),
        Inbound::GroupAnswer { chat: format!("telegram:{GROUP}/41"), sender: "77".into(), approval: "abc123".into(), choice: 1 }
    );
    assert_eq!(stand.bodies("answerCallbackQuery"), vec![json!({ "callback_query_id": "cb-g" })]);

    poller.handle(&press(111, "group", "a:abc123:0", None)).await;
    assert_eq!(
        inbound.try_recv().unwrap(),
        Inbound::GroupAnswer { chat: format!("telegram:{GROUP}"), sender: "111".into(), approval: "abc123".into(), choice: 0 }
    );

    // Non-groups, non-approval data, node-pairing nonces, bots and missing senders never become GroupAnswer.
    poller.handle(&press(77, "channel", "a:abc123:1", None)).await;
    poller.handle(&press(77, "supergroup", "not-an-approval", None)).await;
    poller.handle(&press(111, "supergroup", "a:f0410011223344556677:0", None)).await;
    let mut from_bot = press(77, "supergroup", "a:abc123:1", None);
    from_bot["callback_query"]["from"]["is_bot"] = json!(true);
    poller.handle(&from_bot).await;
    let mut no_from = press(77, "supergroup", "a:abc123:1", None);
    no_from["callback_query"]["from"] = json!({});
    poller.handle(&no_from).await;
    assert!(inbound.try_recv().is_err());

    // Private 1:1 approval buttons for a paired user remain Inbound::Answer.
    poller.handle(&callback(111, "a:abc123:0")).await;
    assert_eq!(
        inbound.try_recv().unwrap(),
        Inbound::Answer { chat: "telegram:111".into(), approval: "abc123".into(), choice: 0 }
    );
}

#[tokio::test]
async fn node_pairing_button_is_delivered_and_accepted_only_in_the_bound_private_chat() {
    use ragon_chat::agent::AgentHandle;
    use ragon_chat::hub::{Hub, HubConfig};

    let (stand, api) = stand_in(default_answer()).await;
    let dir = scratch("node-pair-button");
    let (tx, mut actions) = mpsc::unbounded_channel();
    let (out, mut messages) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api.clone(), dir.clone(), tx);
    let renderer = Renderer::new(api);
    let approvals = Arc::new(Mutex::new(Vec::new()));
    let recorded = approvals.clone();
    let mut hub = Hub::new(HubConfig::new(dir.clone()), AgentHandle::channel().0, Box::new(|| false))
        .with_node_pairing(Box::new(move |_, body| {
            let response = if let Some(id) = body.get("id") {
                recorded.lock().unwrap().push(id.clone());
                json!({ "status": "approved" })
            } else {
                json!({ "requests": [{ "id": "request-a", "node_id": "node-a", "code": "123 456" }] })
            };
            Box::pin(async move { Ok(response) })
        }));
    hub.add_adapter("telegram", out);
    hub.push_node_pairs().await;
    let prompt = messages.try_recv().unwrap();
    let Outbound::NodePairApproval { id, text, .. } = &prompt else { panic!("expected a node prompt") };
    renderer.render(Outbound::NodePairApproval {
        chat: "telegram:-100".into(), identity: "111".into(), id: id.clone(), text: text.clone(),
    }).await;
    assert!(stand.bodies("sendMessage").is_empty());
    renderer.render(prompt).await;
    let sent = stand.bodies("sendMessage");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["chat_id"], 111);
    assert!(sent[0]["text"].as_str().unwrap().contains("123 456"));
    let buttons = sent[0]["reply_markup"]["inline_keyboard"][0].as_array().unwrap();
    assert_eq!(buttons.len(), 1);
    let button = buttons[0]["callback_data"].as_str().unwrap();

    let mut group = callback(111, button);
    group["callback_query"]["message"]["chat"] = json!({ "id": 111, "type": "group" });
    poller.handle(&group).await;
    poller.handle(&callback(222, button)).await;
    assert!(actions.try_recv().is_err());

    for _ in 0..2 {
        poller.handle(&callback(111, button)).await;
        hub.on_inbound(actions.try_recv().unwrap()).await;
    }
    assert_eq!(*approvals.lock().unwrap(), vec![json!("request-a")]);
    renderer.render(messages.try_recv().unwrap()).await;
    assert!(messages.try_recv().is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

/// The choices of a request, and what stands for them: more text, and the labels of the buttons.
type Case<'a> = (&'a [&'a str], &'a str, &'a [&'a str]);

#[tokio::test]
async fn bug_3729_every_choice_is_named_on_its_button_or_in_the_text() {
    let long = ["Keep the settings of the node as they are", "Keep the settings of the node, but restart", "Decline"];
    let cases: [Case; 5] = [
        (&["Approve", "Decline"], "", &["Approve", "Decline"]),
        (&["Approve once", "Decline"], "", &["Approve once", "Decline"]),
        (&["Queue it", "Cancel"], "", &["Queue it", "Cancel"]),
        (&long, "\n\n1. Keep the settings of the node as they are\n2. Keep the settings of the node, but restart\n3. Decline", &["1", "2", "3. Decline"]),
        // A letter outside ASCII is wide on a phone.
        (&["노드의 설정을 지금 그대로 둡니다", "거절"], "\n\n1. 노드의 설정을 지금 그대로 둡니다\n2. 거절", &["1", "2. 거절"]),
    ];
    let (stand, api) = stand_in(default_answer()).await;
    let renderer = Renderer::new(api);
    for (n, (options, listed, labels)) in cases.into_iter().enumerate() {
        renderer.render(Outbound::Approval { chat: "telegram:111".into(), id: format!("c{n}"), text: "Which?".into(), options: options.iter().map(|o| o.to_string()).collect() }).await;
        let sent = &stand.bodies("sendMessage")[n];
        let buttons: Vec<(&str, &str)> = sent["reply_markup"]["inline_keyboard"].as_array().unwrap().iter().map(|row| (row[0]["text"].as_str().unwrap(), row[0]["callback_data"].as_str().unwrap())).collect();
        let presses: Vec<String> = (0..options.len()).map(|choice| format!("a:c{n}:{choice}")).collect();
        assert_eq!(buttons, labels.iter().copied().zip(presses.iter().map(String::as_str)).collect::<Vec<_>>(), "{options:?}");
        assert_eq!(sent["text"], format!("Which?{listed}"), "{options:?}");
    }
}

#[tokio::test]
async fn bug_3729_an_approval_that_telegram_does_not_take_is_reported_to_the_hub() {
    let refuses: Answer = Arc::new(|method, _, _| match method {
        "sendMessage" => (StatusCode::BAD_REQUEST, json!({ "ok": false, "error_code": 400, "description": "Bad Request: message is too long" })),
        _ => ok(json!({ "message_id": 900 })),
    });
    let ask = |id: &str| Outbound::Approval { chat: "telegram:111".into(), id: id.into(), text: "Run?".into(), options: vec!["Approve once".into(), "Decline".into()] };
    for (answer, unshown) in [(refuses, true), (default_answer(), false)] {
        let (_stand, api) = stand_in(answer).await;
        let (hub, mut inbound) = mpsc::unbounded_channel();
        Renderer::new(api).with_hub(&hub).render(ask("ab")).await;
        assert_eq!(inbound.try_recv().ok(), unshown.then(|| Inbound::NotShown { chat: "telegram:111".into(), approval: "ab".into() }));
    }
}

#[tokio::test]
async fn bug_3729_more_choices_than_telegram_has_buttons_are_not_offered_in_part() {
    for (count, offered) in [(100, true), (101, false)] {
        let (stand, api) = stand_in(default_answer()).await;
        let (hub, mut inbound) = mpsc::unbounded_channel();
        let options = (1..count).map(|n| format!("choice {n}")).chain(["Decline".to_string()]).collect();
        Renderer::new(api).with_hub(&hub).render(Outbound::Approval { chat: "telegram:111".into(), id: "ab".into(), text: "Which?".into(), options }).await;
        assert_eq!(stand.bodies("sendMessage").len(), usize::from(offered), "{count}");
        assert_eq!(inbound.try_recv().ok(), (!offered).then(|| Inbound::NotShown { chat: "telegram:111".into(), approval: "ab".into() }), "{count}");
    }
}

/// A Bot API whose replies never end by themselves: 64 MiB in pieces, counting what was taken.
/// `declared` says a length at the start instead.
async fn endless_api(declared: bool) -> (TelegramApi, Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let served = Arc::new(AtomicUsize::new(0));
    let count = served.clone();
    let app = Router::new().fallback(move |uri: axum::http::Uri| {
        let count = count.clone();
        async move {
            // `getFile` answers, so that the file itself is what never ends.
            if uri.path().ends_with("/getFile") {
                return ([("x-stand-in", "1")], axum::body::Body::from(r#"{"ok":true,"result":{"file_path":"a/b"}}"#)).into_response();
            }
            use futures::StreamExt;
            let pieces = futures::stream::iter(0..64).map(move |_| {
                count.fetch_add(1 << 20, Ordering::SeqCst);
                Ok::<_, std::io::Error>(vec![b' '; 1 << 20])
            });
            let mut response = axum::body::Body::from_stream(pieces).into_response();
            if declared {
                response.headers_mut().insert("content-length", (64u64 << 20).to_string().parse().unwrap());
            }
            response
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (TelegramApi::new(&root, TOKEN), served)
}

/// Tracker #425: no reply of the Bot API is read without a limit.
#[tokio::test]
async fn an_endless_bot_api_reply_is_refused_at_the_size_limit() {
    use std::sync::atomic::Ordering;
    // What the two sides' buffers may hold past the limit.
    const SLACK: usize = 8 << 20;
    for declared in [false, true] {
        for what in ["getUpdates", "getMe", "sendDocument", "download"] {
            let (api, served) = endless_api(declared).await;
            let refused = tokio::time::timeout(std::time::Duration::from_secs(60), async {
                match what {
                    "sendDocument" => api.send_document(1, None, "a.txt", b"a").await.map(|_| ()),
                    "download" => api.download("f").await.map(|_| ()),
                    method => api.call(method, json!({})).await.map(|_| ()),
                }
            })
            .await
            .expect("the read did not stop")
            .expect_err("an endless reply was taken");
            let taken = served.load(Ordering::SeqCst);
            let limit = if what == "download" { 20 << 20 } else { 16 << 20 };
            assert!(taken <= limit + SLACK, "{what}, declared={declared}: {taken} bytes were taken");
            assert!(refused.description.contains("larger"), "{what}, declared={declared}: {}", refused.description);
        }
    }
}

/// Telegram hands out at most 100 updates at once; a longer batch is not Telegram's.
#[tokio::test]
async fn a_batch_of_more_than_a_hundred_updates_is_refused() {
    for (count, taken) in [(100, true), (101, false)] {
        let (_stand, api) = stand_in(Arc::new(move |_, _, _| ok(json!((0..count).map(|id| json!({ "update_id": id })).collect::<Vec<_>>())))).await;
        assert_eq!(api.call("getUpdates", json!({})).await.is_ok(), taken, "{count} updates");
    }
}

/// #6375: a part of a final answer that Telegram refused is said to the chat.
#[tokio::test]
async fn a_refused_part_of_a_final_answer_is_reported_to_the_chat() {
    let refusing: Answer = Arc::new(|method, body, _| {
        if method == "sendMessage" && body["text"].as_str().is_some_and(|text| text.contains("REFUSE-ME")) {
            (StatusCode::INTERNAL_SERVER_ERROR, json!({ "ok": false, "error_code": 500, "description": "Internal Server Error" }))
        } else {
            ok(json!({ "message_id": 1 }))
        }
    });
    let (stand, api) = stand_in(refusing).await;
    let long = format!("{}\n\nREFUSE-ME", "A sentence of the answer. ".repeat(400));
    Renderer::new(api).render(Outbound::Message { chat: "telegram:111".into(), markdown: long }).await;
    let sent = stand.bodies("sendMessage");
    assert_eq!(sent.last().unwrap()["text"], "Part of the answer above could not be delivered. Ask for it again.", "{} messages", sent.len());
}

/// A primary whose answer to a redeem the test sets, and how many codes reached it.
async fn switched_primary(home: &std::path::Path) -> (std::path::PathBuf, Arc<std::sync::atomic::AtomicU16>, Arc<std::sync::atomic::AtomicU16>) {
    use std::sync::atomic::AtomicU16;
    use std::sync::atomic::Ordering;
    let dir = home.join(".ragon").join("chat");
    std::fs::create_dir_all(&dir).unwrap();
    for entry in std::fs::read_dir(home).unwrap().map(Result::unwrap).filter(|entry| entry.file_type().unwrap().is_file()) {
        std::fs::copy(entry.path(), dir.join(entry.file_name())).unwrap();
    }
    std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
    std::fs::write(home.join(".config/dreamference/service-key"), "sk-ragon-service\n").unwrap();
    let status = Arc::new(AtomicU16::new(200));
    let hits = Arc::new(AtomicU16::new(0));
    let (answer, counted) = (status.clone(), hits.clone());
    let redeem = axum::routing::post(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        let code = answer.load(Ordering::SeqCst);
        async move {
            let body = match code {
                200 => json!({ "id": "b2", "username": "ada", "key": "sk-ragon-fresh" }),
                400 => json!({ "error": { "code": "invalid_code" } }),
                _ => json!({ "error": { "code": "invalid_api_key" } }),
            };
            (StatusCode::from_u16(code).unwrap(), axum::Json(body))
        }
    });
    let app = Router::new().route("/ragon/v1/bindings/redeem", redeem);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    ragon_chat::bindings::write_primary(&dir, &format!("http://{}", listener.local_addr().unwrap()), "node-one", None).unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (dir, status, hits)
}

/// With accounts, a refusal of the node's service key is not the sender's wrong code (#2627).
#[tokio::test]
async fn a_refused_service_key_is_not_a_wrong_telegram_code() {
    use std::sync::atomic::Ordering;
    let (_stand, api) = stand_in(default_answer()).await;
    let (dir, status, hits) = switched_primary(&scratch("refused-key")).await;
    let (hub, _inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api, dir.clone(), hub);
    for code in [401, 403] {
        status.store(code, Ordering::SeqCst);
        for _ in 0..5 {
            poller.handle(&private_message(777, "/pair ABC234")).await;
        }
    }
    assert!(ragon_chat::bindings::Bindings::load(&dir).get("telegram", "777").is_none());
    status.store(200, Ordering::SeqCst);
    poller.handle(&private_message(777, "/pair ABC234")).await;
    assert_eq!(hits.load(Ordering::SeqCst), 11, "ten refusals are not counted");
    assert!(ragon_chat::bindings::Bindings::load(&dir).get("telegram", "777").is_some());
}

#[tokio::test]
async fn ten_wrong_codes_lock_telegram_pairing() {
    use std::sync::atomic::Ordering;
    let (_stand, api) = stand_in(default_answer()).await;
    let (dir, status, hits) = switched_primary(&scratch("wrong-codes")).await;
    let (hub, _inbound) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api, dir.clone(), hub);
    status.store(400, Ordering::SeqCst);
    for _ in 0..10 {
        poller.handle(&private_message(777, "/pair ABC234")).await;
    }
    status.store(200, Ordering::SeqCst);
    poller.handle(&private_message(777, "/pair ABC234")).await;
    assert_eq!(hits.load(Ordering::SeqCst), 10, "the eleventh code is not tried");
    assert!(ragon_chat::bindings::Bindings::load(&dir).get("telegram", "777").is_none());
}
