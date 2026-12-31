//! The Discord adapter against a stand-in REST API and Gateway (axum servers on loopback): never
//! Discord.
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::extract::ws::CloseFrame;
use axum::extract::ws::Message;
use axum::extract::ws::WebSocket;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::HeaderMap;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::Uri;
use axum::response::IntoResponse;
use ragon_chat::discord::DiscordApi;
use ragon_chat::discord::Events;
use ragon_chat::discord::Renderer;
use ragon_chat::discord_gateway;
use ragon_chat::discord_gateway::Ended;
use ragon_chat::hub::Inbound;
use ragon_chat::hub::Outbound;
use ragon_chat::repo_notice::AppThreadId;
use ragon_chat::repo_notice::RepoName;
use ragon_chat::repo_notice::RepoNotice;
use ragon_chat::repo_notice::RepoNoticeKind;
use ragon_chat::store;
use ragon_chat::store::DiscordConfig;
use ragon_chat::store::DiscordState;
use ragon_chat::store::GatewayStatus;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

const TOKEN: &str = "MTIz.discord-SECRET.token";
const FRONT: &str = "https://dc.example.ts.net/";

type Answer = Arc<dyn Fn(&str, usize) -> (StatusCode, Value) + Send + Sync>;

/// The REST stand-in: every call recorded as `"METHOD /path"` and its JSON body.
#[derive(Clone)]
struct Stand {
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    answer: Answer,
}

impl Stand {
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().iter().map(|(call, _)| call.clone()).collect()
    }
    fn bodies(&self, call: &str) -> Vec<Value> {
        self.calls.lock().unwrap().iter().filter(|(c, _)| c == call).map(|(_, body)| body.clone()).collect()
    }
}

async fn rest(State(stand): State<Stand>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> (StatusCode, Json<Value>) {
    assert_eq!(headers.get("authorization").and_then(|value| value.to_str().ok()), Some(format!("Bot {TOKEN}").as_str()));
    let call = format!("{method} {}", uri.path());
    let index = {
        let mut calls = stand.calls.lock().unwrap();
        calls.push((call.clone(), serde_json::from_slice(&body).unwrap_or(Value::Null)));
        calls.iter().filter(|(c, _)| *c == call).count() - 1
    };
    let (status, value) = (stand.answer)(&call, index);
    (status, Json(value))
}

fn default_answer() -> Answer {
    Arc::new(|call, _| {
        if call.starts_with("POST /channels/") && call.ends_with("/messages") {
            (StatusCode::OK, json!({ "id": "900" }))
        } else {
            (StatusCode::OK, json!({}))
        }
    })
}

async fn stand_in(answer: Answer) -> (Stand, DiscordApi) {
    let stand = Stand { calls: Arc::default(), answer };
    let app = Router::new().fallback(rest).with_state(stand.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (stand, DiscordApi::new(&root, TOKEN))
}

/// A bridge set up with user 111 paired, whose DM is channel 222.
fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-chat-dc-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut config = DiscordConfig::new(TOKEN.to_string(), "123".to_string());
    config.save(&dir).unwrap();
    let mut bindings = ragon_chat::bindings::Bindings::default();
    bindings.bind("discord", "111", ragon_chat::bindings::Binding { username: "ada".into(), key: "sk-ragon-test".into(), chat: "discord:222".into() });
    bindings.save(&dir).unwrap();
    dir
}

/// Discord gives every message an id of its own; the bridge takes each id once.
fn message_id() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(5000);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed).to_string()
}

fn dm(user: &str, channel: &str, content: &str) -> Value {
    json!({ "id": message_id(), "type": 0, "channel_id": channel, "author": { "id": user }, "content": content, "attachments": [] })
}

fn interaction(user: &str, channel: &str, kind: u64, data: Value) -> Value {
    json!({ "id": "31", "token": "tok-en.1", "type": kind, "context": 1, "user": { "id": user }, "channel_id": channel, "data": data })
}

fn drained(rx: &mut mpsc::UnboundedReceiver<Inbound>) -> Vec<Inbound> {
    std::iter::from_fn(|| rx.try_recv().ok()).collect()
}

#[tokio::test]
async fn a_stranger_is_told_once_and_reaches_nothing() {
    let (stand, api) = stand_in(default_answer()).await;
    let dir = scratch("stranger");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut events = Events::new(api, dir, tx, None);
    events.handle("MESSAGE_CREATE", &dm("555", "666", "hi")).await;
    events.handle("MESSAGE_CREATE", &dm("555", "666", "hello?")).await;
    // A paired user writing from another DM channel is a stranger there too.
    events.handle("MESSAGE_CREATE", &dm("111", "777", "hi")).await;
    let replies = stand.bodies("POST /channels/666/messages");
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["content"], ragon_chat::bindings::instruction("discord"));
    assert_eq!(stand.bodies("POST /channels/777/messages").len(), 1);
    assert!(drained(&mut rx).is_empty());
}

#[tokio::test]
async fn server_messages_bots_and_odd_ids_are_never_read() {
    let (stand, api) = stand_in(default_answer()).await;
    let dir = scratch("ignored");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut events = Events::new(api, dir, tx, None);
    let mut in_server = dm("111", "222", "in a server");
    in_server["guild_id"] = json!("9");
    events.handle("MESSAGE_CREATE", &in_server).await;
    let mut from_bot = dm("111", "222", "a bot");
    from_bot["author"]["bot"] = json!(true);
    events.handle("MESSAGE_CREATE", &from_bot).await;
    let mut system = dm("111", "222", "joined");
    system["type"] = json!(7);
    events.handle("MESSAGE_CREATE", &system).await;
    events.handle("MESSAGE_CREATE", &dm("111", "../222", "path")).await;
    assert!(drained(&mut rx).is_empty());
    assert!(stand.calls().is_empty(), "{:?}", stand.calls());
}

#[tokio::test]
async fn every_server_is_left_but_the_owners_home_server() {
    let (stand, api) = stand_in(default_answer()).await;
    let dir = scratch("guilds");
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut events = Events::new(api, dir, tx, None).with_home_server(Some("78".to_string()));
    events.handle("GUILD_CREATE", &json!({ "id": "77" })).await;
    events.handle("GUILD_CREATE", &json!({ "id": "78" })).await;
    events.handle("GUILD_CREATE", &json!({ "id": "7/8" })).await;
    assert_eq!(stand.calls(), vec!["DELETE /users/@me/guilds/77"]);
}

#[tokio::test]
async fn an_interaction_outside_the_bots_dm_is_refused_privately() {
    let (stand, api) = stand_in(default_answer()).await;
    let dir = scratch("outside");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut events = Events::new(api, dir, tx, None);
    let mut in_server = interaction("111", "222", 2, json!({ "name": "help" }));
    in_server["context"] = json!(0);
    in_server["guild_id"] = json!("9");
    events.handle("INTERACTION_CREATE", &in_server).await;
    let answer = &stand.bodies("POST /interactions/31/tok-en.1/callback")[0];
    assert_eq!(answer["type"], 4);
    assert_eq!(answer["data"]["flags"], 64);
    // A stranger's command in its own DM with the bot: refused the same way.
    events.handle("INTERACTION_CREATE", &interaction("555", "666", 2, json!({ "name": "help" }))).await;
    assert_eq!(stand.bodies("POST /interactions/31/tok-en.1/callback").len(), 2);
    // A token that could leave the callback path is not used at all.
    let mut odd = interaction("111", "222", 2, json!({ "name": "help" }));
    odd["token"] = json!("../../x");
    events.handle("INTERACTION_CREATE", &odd).await;
    assert_eq!(stand.calls().len(), 2, "{:?}", stand.calls());
    assert!(drained(&mut rx).is_empty());
}

#[tokio::test]
async fn a_paired_command_is_deferred_and_reaches_the_hub_as_text() {
    let (stand, api) = stand_in(default_answer()).await;
    let dir = scratch("command");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut events = Events::new(api, dir, tx, Some(FRONT.to_string()));
    events.handle("INTERACTION_CREATE", &interaction("111", "222", 2, json!({ "name": "model", "options": [{ "value": " fast " }] }))).await;
    assert_eq!(stand.bodies("POST /interactions/31/tok-en.1/callback"), vec![json!({ "type": 5 })]);
    assert_eq!(drained(&mut rx), vec![Inbound::Text { chat: "discord:222".to_string(), text: "/model fast".to_string() }]);
    // `/app` is answered by the bridge with the front's link button, and reaches no agent.
    events.handle("INTERACTION_CREATE", &interaction("111", "222", 2, json!({ "name": "app" }))).await;
    let app = &stand.bodies("POST /interactions/31/tok-en.1/callback")[1];
    assert_eq!(app["data"]["components"][0]["components"][0]["url"], FRONT);
    assert!(drained(&mut rx).is_empty());
}

#[tokio::test]
async fn the_stop_and_answer_buttons_disable_their_buttons_and_reach_the_hub() {
    let (stand, api) = stand_in(default_answer()).await;
    let dir = scratch("buttons");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut events = Events::new(api, dir, tx, None);
    let mut stop = interaction("111", "222", 3, json!({ "custom_id": "stop" }));
    stop["message"] = json!({ "components": [{ "type": 1, "components": [
        { "type": 2, "style": 4, "label": "Stop", "custom_id": "stop" },
        { "type": 2, "style": 5, "label": "Open Ragon", "url": FRONT },
    ] }] });
    events.handle("INTERACTION_CREATE", &stop).await;
    events.handle("INTERACTION_CREATE", &interaction("111", "222", 3, json!({ "custom_id": "a:a1b2:1" }))).await;
    let answers = stand.bodies("POST /interactions/31/tok-en.1/callback");
    assert_eq!(answers[0]["type"], 7);
    let buttons = &answers[0]["data"]["components"][0]["components"];
    assert_eq!(buttons[0]["disabled"], true);
    assert!(buttons[1].get("disabled").is_none(), "a link button stays usable: {buttons}");
    assert_eq!(
        drained(&mut rx),
        vec![
            Inbound::Stop { chat: "discord:222".to_string() },
            Inbound::Answer { chat: "discord:222".to_string(), approval: "a1b2".to_string(), choice: 1 },
        ]
    );
}

/// The release gate's test peer: bot 111 in channel 222 of home server 78, read like a DM.
fn peer_message(author: &str, channel: &str, guild: &str, content: &str) -> Value {
    let mut message = dm(author, channel, content);
    message["guild_id"] = json!(guild);
    message["author"]["bot"] = json!(true);
    message
}

#[tokio::test]
async fn the_test_peer_is_read_like_a_dm_in_its_channel_only() {
    let (stand, api) = stand_in(default_answer()).await;
    let dir = scratch("test-peer");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let peer = ragon_chat::discord::TestPeer { bot: "111".to_string(), channel: "222".to_string() };
    let mut events = Events::new(api, dir, tx, None).with_home_server(Some("78".to_string())).with_test_peer(Some(peer));
    // Its mention of the bridge is dropped; a button's id presses the button.
    events.handle("MESSAGE_CREATE", &peer_message("111", "222", "78", "<@999> what is 2+2?")).await;
    events.handle("MESSAGE_CREATE", &peer_message("111", "222", "78", "<@!999> a:a1b2:1")).await;
    events.handle("MESSAGE_CREATE", &peer_message("111", "222", "78", "<@999> stop")).await;
    // Another bot, another channel, another server, or a person in the channel: never read.
    events.handle("MESSAGE_CREATE", &peer_message("333", "222", "78", "<@999> hi")).await;
    events.handle("MESSAGE_CREATE", &peer_message("111", "444", "78", "<@999> hi")).await;
    events.handle("MESSAGE_CREATE", &peer_message("111", "222", "79", "<@999> hi")).await;
    let mut person = peer_message("111", "222", "78", "<@999> hi");
    person["author"]["bot"] = json!(false);
    events.handle("MESSAGE_CREATE", &person).await;
    assert_eq!(
        drained(&mut rx),
        vec![
            Inbound::Text { chat: "discord:222".to_string(), text: "what is 2+2?".to_string() },
            Inbound::Answer { chat: "discord:222".to_string(), approval: "a1b2".to_string(), choice: 1 },
            Inbound::Stop { chat: "discord:222".to_string() },
        ]
    );
    assert!(stand.calls().is_empty(), "{:?}", stand.calls());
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
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut events = Events::new(api, dir.clone(), tx, None);
    events.handle("MESSAGE_CREATE", &dm("111", "222", "/pair OLD999")).await;
    assert_eq!(stand.bodies("POST /channels/222/messages")[0]["content"], ragon_chat::discord::escape(&ragon_chat::bindings::instruction("discord")));
    assert!(ragon_chat::bindings::Bindings::load(&dir).get("discord", "111").is_none());
    events.handle("MESSAGE_CREATE", &dm("111", "222", "/pair ABC234")).await;
    assert_eq!(ragon_chat::bindings::Bindings::load(&dir).get("discord", "111").unwrap().key, "sk-ragon-fresh");
}

/// The limit on wrong codes holds for an account that pairs again too.
#[tokio::test]
async fn a_revoked_account_pairs_again_only_inside_the_limit() {
    let (_stand, api) = stand_in(default_answer()).await;
    let dir = revoked_primary(&scratch("revoked-limit")).await;
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut events = Events::new(api, dir.clone(), tx, None);
    for _ in 0..10 {
        events.handle("MESSAGE_CREATE", &dm("111", "222", "/pair OLD999")).await;
    }
    events.handle("MESSAGE_CREATE", &dm("111", "222", "/pair ABC234")).await;
    assert!(ragon_chat::bindings::Bindings::load(&dir).get("discord", "111").is_none());
}

#[tokio::test]
async fn the_test_peers_pair_drops_its_last_pairing() {
    let (stand, api) = stand_in(default_answer()).await;
    let dir = scratch("test-peer-pair");
    let (tx, _rx) = mpsc::unbounded_channel();
    let peer = ragon_chat::discord::TestPeer { bot: "111".to_string(), channel: "222".to_string() };
    let mut events = Events::new(api, dir.clone(), tx, None).with_home_server(Some("78".to_string())).with_test_peer(Some(peer));
    events.handle("MESSAGE_CREATE", &peer_message("111", "222", "78", "<@999> /pair")).await;
    // The last run's binding is gone, so it is not "already paired": an empty code asks for one.
    assert!(ragon_chat::bindings::Bindings::load(&dir).get("discord", "111").is_none());
    let replies = stand.bodies("POST /channels/222/messages");
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["content"], ragon_chat::discord::escape(&ragon_chat::bindings::instruction("discord")));
}

#[tokio::test]
async fn without_a_home_server_the_test_peer_is_never_read() {
    let (stand, api) = stand_in(default_answer()).await;
    let dir = scratch("test-peer-off");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let peer = ragon_chat::discord::TestPeer { bot: "111".to_string(), channel: "222".to_string() };
    let mut events = Events::new(api, dir, tx, None).with_test_peer(Some(peer));
    events.handle("MESSAGE_CREATE", &peer_message("111", "222", "78", "<@999> hi")).await;
    // In a DM the test bot is a bot like any other: a button's id is plain text there.
    let mut in_dm = dm("111", "222", "a:a1b2:1");
    in_dm["author"]["bot"] = json!(true);
    events.handle("MESSAGE_CREATE", &in_dm).await;
    assert!(drained(&mut rx).is_empty());
    assert!(stand.calls().is_empty(), "{:?}", stand.calls());
}

fn notice(kind: RepoNoticeKind) -> RepoNotice {
    RepoNotice {
        seq: 1,
        chat_key: "discord:222".to_string(),
        repo: RepoName::parse("org/ragon").unwrap(),
        app_thread: Some(AppThreadId::parse("0195f0a0-1234").unwrap()),
        kind,
    }
}

#[tokio::test]
async fn repo_notices_and_the_typed_refusal_carry_an_open_button_and_no_content() {
    let (stand, api) = stand_in(default_answer()).await;
    let mut renderer = Renderer::new(api, "123").with_front_url(Some(FRONT.to_string()));
    let chat = "discord:222".to_string();
    renderer.render(Outbound::RepoNotice { chat: chat.clone(), notice: notice(RepoNoticeKind::TurnFinished { files: 3 }) }).await;
    renderer.render(Outbound::RepoNotice { chat: chat.clone(), notice: notice(RepoNoticeKind::ApprovalWaiting) }).await;
    renderer.render(Outbound::RepoTypedRefusal { chat: chat.clone(), repo: RepoName::parse("org/ragon").unwrap() }).await;
    let sent = stand.bodies("POST /channels/222/messages");
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[0]["content"], "Turn finished in org/ragon: 3 files changed.");
    let open = |n: usize| sent[n]["components"][0]["components"][0].clone();
    assert_eq!(open(0)["style"], 5);
    assert_eq!(open(0)["url"], format!("{FRONT}?open=thread:0195f0a0-1234"));
    assert_eq!(open(1)["url"], format!("{FRONT}?open=thread:0195f0a0-1234&approval=1"));
    assert_eq!(sent[2]["content"], "Repo work happens in the app.");
    assert!(open(2)["url"].as_str().unwrap().starts_with(&format!("{FRONT}?open=repo:")), "{}", sent[2]);
    for body in &sent {
        assert_eq!(body["allowed_mentions"], json!({ "parse": [] }));
    }
}

#[tokio::test]
async fn without_a_front_a_repo_notice_has_no_button() {
    let (stand, api) = stand_in(default_answer()).await;
    let mut renderer = Renderer::new(api, "123");
    renderer.render(Outbound::RepoNotice { chat: "discord:222".to_string(), notice: notice(RepoNoticeKind::TurnStopped) }).await;
    let sent = stand.bodies("POST /channels/222/messages");
    assert_eq!(sent[0]["content"], "Turn stopped in org/ragon.");
    assert!(sent[0].get("components").is_none(), "{}", sent[0]);
}

#[tokio::test]
async fn an_approval_pings_no_one_and_its_buttons_close_with_the_outcome() {
    let (stand, api) = stand_in(default_answer()).await;
    let mut renderer = Renderer::new(api, "123");
    let chat = "discord:222".to_string();
    let options = vec!["Yes".to_string(), "Always".to_string(), "No".to_string()];
    renderer.render(Outbound::Approval { chat: chat.clone(), id: "a1b2".to_string(), text: "Run it? @everyone".to_string(), options }).await;
    let approval = &stand.bodies("POST /channels/222/messages")[0];
    assert_eq!(approval["allowed_mentions"], json!({ "parse": [] }));
    assert!(!approval["content"].as_str().unwrap().contains("@everyone"), "{approval}");
    let buttons = approval["components"][0]["components"].as_array().unwrap();
    let ids: Vec<&str> = buttons.iter().filter_map(|button| button["custom_id"].as_str()).collect();
    assert_eq!(ids, vec!["a:a1b2:0", "a:a1b2:1", "a:a1b2:2"]);
    assert_eq!((buttons[0]["style"].as_u64(), buttons[2]["style"].as_u64()), (Some(3), Some(4)));
    renderer.render(Outbound::ApprovalClosed { chat: chat.clone(), id: "a1b2".to_string(), outcome: "Declined".to_string() }).await;
    let closed = &stand.bodies("PATCH /channels/222/messages/900")[0];
    let done = &closed["components"][0]["components"][0];
    assert_eq!((done["label"].as_str(), done["disabled"].as_bool()), (Some("Declined"), Some(true)));
    // Closed once: a second close changes nothing.
    renderer.render(Outbound::ApprovalClosed { chat, id: "a1b2".to_string(), outcome: "Declined".to_string() }).await;
    assert_eq!(stand.bodies("PATCH /channels/222/messages/900").len(), 1);
}

#[tokio::test]
async fn a_turn_shows_one_status_line_with_stop_and_the_answer_replaces_it() {
    let (stand, api) = stand_in(default_answer()).await;
    let mut renderer = Renderer::new(api, "123").with_front_url(Some(FRONT.to_string())).with_status_interval(Duration::ZERO);
    let chat = "discord:222".to_string();
    renderer.render(Outbound::Draft { chat: chat.clone(), text: "draft one".to_string() }).await;
    renderer.render(Outbound::Draft { chat: chat.clone(), text: "draft two".to_string() }).await;
    let status = stand.bodies("POST /channels/222/messages");
    assert_eq!(status.len(), 1, "a draft's text never reaches Discord: {status:?}");
    assert_eq!(status[0]["content"], "Working on it…");
    let buttons = &status[0]["components"][0]["components"];
    assert_eq!((buttons[0]["custom_id"].as_str(), buttons[0]["style"].as_u64()), (Some("stop"), Some(4)));
    assert_eq!(buttons[1]["url"], FRONT);
    renderer.tick().await;
    let edited = stand.bodies("PATCH /channels/222/messages/900");
    assert!(edited[0]["content"].as_str().unwrap().starts_with("Working on it… "), "{edited:?}");
    renderer.render(Outbound::Message { chat: chat.clone(), markdown: "**done**".to_string() }).await;
    let calls = stand.calls();
    let deleted = calls.iter().position(|call| call == "DELETE /channels/222/messages/900").expect("the status line is deleted");
    assert_eq!(calls.last().map(String::as_str), Some("POST /channels/222/messages"));
    assert!(deleted < calls.len() - 1);
    assert_eq!(stand.bodies("POST /channels/222/messages")[1]["content"], "**done**");
}

#[tokio::test]
async fn output_for_another_messenger_or_an_odd_channel_is_dropped() {
    let (stand, api) = stand_in(default_answer()).await;
    let mut renderer = Renderer::new(api, "123");
    renderer.render(Outbound::Notice { chat: "telegram:222".to_string(), text: "x".to_string() }).await;
    renderer.render(Outbound::Notice { chat: "discord:22/2".to_string(), text: "x".to_string() }).await;
    assert!(stand.calls().is_empty(), "{:?}", stand.calls());
}

#[tokio::test]
async fn a_rate_limit_is_waited_out_and_retried() {
    let answer: Answer = Arc::new(|_, index| {
        if index == 0 { (StatusCode::TOO_MANY_REQUESTS, json!({ "retry_after": 0.01 })) } else { (StatusCode::OK, json!({ "id": "900" })) }
    });
    let (stand, api) = stand_in(answer).await;
    let sent = api.send("222", json!({ "content": "x" })).await.unwrap();
    assert_eq!(sent["id"], "900");
    assert_eq!(stand.calls().len(), 2);
}

/// Discord answers the first message of `out` with a rate limit, and the air gap comes on during
/// that wait. Returns the calls Discord saw: with the gap on, and after it went off again.
async fn calls_around_the_gap(tag: &str, command: bool, out: Outbound) -> (Vec<(String, Value)>, Vec<(String, Value)>) {
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering::SeqCst;
    const LAST: &str = "The air gap is on, so desk work from the phone is off";
    let gap = Arc::new(AtomicBool::new(false));
    let (limited, on) = (AtomicBool::new(false), gap.clone());
    fn sends(call: &str) -> bool {
        (call.starts_with("POST /channels/") && call.ends_with("/messages")) || call.starts_with("PATCH /webhooks/")
    }
    // The Gateway brings one slash command, whose "thinking…" answer then waits for the hub.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway_url = format!("ws://{}", listener.local_addr().unwrap());
    let events = async |mut socket: WebSocket| {
        let slash = interaction("111", "222", 2, json!({ "name": "status" }));
        let ready = json!({ "session_id": "sess-1", "resume_gateway_url": "ws://127.0.0.1:9" });
        let _ = socket.send(Message::Text(json!({ "op": 10, "d": { "heartbeat_interval": 45000 } }).to_string().into())).await;
        let _ = socket.recv().await;
        let _ = socket.send(Message::Text(json!({ "op": 0, "s": 1, "t": "READY", "d": ready }).to_string().into())).await;
        let _ = socket.send(Message::Text(json!({ "op": 0, "s": 2, "t": "INTERACTION_CREATE", "d": slash }).to_string().into())).await;
        while let Some(Ok(_)) = socket.recv().await {}
    };
    let app = Router::new().route("/", axum::routing::get(async move |upgrade: WebSocketUpgrade| upgrade.on_upgrade(events)));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let answer: Answer = Arc::new(move |call, _| match call {
        "GET /users/@me" => (StatusCode::OK, json!({ "id": "123", "username": "fixture-bot" })),
        "GET /applications/@me" => (StatusCode::OK, json!({ "id": "123" })),
        "GET /channels/222" => (StatusCode::OK, json!({ "type": 1, "recipients": [{ "id": "111" }] })),
        "GET /gateway/bot" if command => (StatusCode::OK, json!({ "url": gateway_url })),
        "GET /gateway/bot" => (StatusCode::UNAUTHORIZED, json!({})),
        call if sends(call) && !limited.swap(true, SeqCst) => {
            on.store(true, SeqCst);
            (StatusCode::TOO_MANY_REQUESTS, json!({ "retry_after": 0.2 }))
        }
        _ => (StatusCode::OK, json!({ "id": "900" })),
    });
    let (stand, api) = stand_in(answer).await;
    let dir = scratch(&format!("gap-{tag}"));
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (to_chat, outbound) = mpsc::unbounded_channel();
    let read = gap.clone();
    let airgapped: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || read.load(SeqCst));
    ragon_chat::discord::start(api, dir.clone(), hub, outbound, ragon_chat::discord::Options::default(), airgapped).await.unwrap();
    if command {
        tokio::time::timeout(Duration::from_secs(10), inbound.recv()).await.unwrap().unwrap();
    }
    let sent = || -> Vec<(String, Value)> { stand.calls.lock().unwrap().iter().filter(|(call, _)| sends(call)).cloned().collect() };
    let seen = async |text: &str| {
        for _ in 0..500 {
            if sent().iter().any(|(_, body)| body.to_string().contains(text)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{tag}: {text:?} never came: {:?}", sent());
    };
    let chat = || "discord:222".to_string();
    for out in [
        out,
        // What waited behind it, and then what the hub sends when it sees the gap itself.
        Outbound::Message { chat: chat(), markdown: "SECRET, the next one".into() },
        Outbound::File { chat: chat(), name: "SECRET.txt".into(), bytes: b"SECRET".to_vec() },
        Outbound::Approval { chat: chat(), id: "cd34".into(), text: "SECRET command".into(), options: vec!["Approve".into(), "Decline".into()] },
        Outbound::TurnEnded { chat: chat() },
        Outbound::Notice { chat: chat(), text: ragon_chat::hub::airgap_withheld("discord") },
        Outbound::Notice { chat: chat(), text: LAST.into() },
    ] {
        to_chat.send(out).unwrap();
    }
    seen(LAST).await;
    let with_the_gap = sent();
    gap.store(false, SeqCst);
    to_chat.send(Outbound::Message { chat: chat(), markdown: "The next answer.".into() }).unwrap();
    seen("The next answer.").await;
    std::fs::remove_dir_all(dir).unwrap();
    (with_the_gap.clone(), sent().split_off(with_the_gap.len()))
}

#[tokio::test]
async fn a_rate_limited_send_is_withheld_when_the_air_gap_comes_on_during_the_wait() {
    const MESSAGES: &str = "POST /channels/222/messages";
    const ANSWER: &str = "PATCH /webhooks/123/tok-en.1/messages/@original";
    let chat = || "discord:222".to_string();
    let long = || format!("SECRET {}", "word ".repeat(1500));
    let answer = || Outbound::Message { chat: chat(), markdown: long() };
    let approval = |text: String| Outbound::Approval { chat: chat(), id: "ab12".into(), text, options: vec!["Approve".into(), "Decline".into()] };
    let pairing = Outbound::NodePairApproval { chat: chat(), id: "ab12".into(), identity: "111".into(), text: "SECRET node".into() };
    let (stopped, paused) = (ragon_chat::hub::airgap_withheld("discord"), ragon_chat::hub::airgap_pause("discord"));
    let cases = [
        ("answer", None, answer(), &stopped),
        ("command", Some(ANSWER), answer(), &stopped),
        ("status", None, Outbound::Draft { chat: chat(), text: "SECRET so far".into() }, &stopped),
        ("approval", None, approval("SECRET command".into()), &stopped),
        ("long-approval", None, approval(long()), &stopped),
        ("node-pairing", None, pairing, &stopped),
        ("notice", None, Outbound::Notice { chat: chat(), text: "SECRET threads".into() }, &paused),
    ];
    let runs = cases.map(|(tag, command, out, line)| {
        let line = line.clone();
        tokio::spawn(async move { (tag, command, line, calls_around_the_gap(tag, command.is_some(), out).await) })
    });
    for run in runs {
        let (tag, command, line, (during, after)) = run.await.unwrap();
        // The attempt Discord refused, one line about the gap, and the hub's own last line. A slash
        // command's "thinking…" answer gets the line, so it does not think for ever.
        assert_eq!(during.len(), 3, "{tag}: {during:?}");
        assert_eq!(during.iter().map(|(call, _)| call.as_str()).collect::<Vec<_>>(), [command.unwrap_or(MESSAGES), command.unwrap_or(MESSAGES), MESSAGES], "{tag}");
        assert!(tag == "status" || during[0].1.to_string().contains("SECRET"), "{tag}: {during:?}");
        assert_eq!(during[1].1["content"], json!(line), "{tag}");
        assert!(!json!(during[1..]).to_string().contains("SECRET"), "{tag}: {during:?}");
        assert_eq!(after.len(), 1, "{tag}: what was withheld is not sent later: {after:?}");
    }
}

/// The Gateway stand-in: each connection plays its script and records the frames it is sent.
#[derive(Clone)]
struct Gateway {
    url: String,
    frames: Arc<Mutex<Vec<Value>>>,
    connections: Arc<Mutex<usize>>,
    /// The first connection drops after its events, with no op 7 to ask for a resume.
    drops: bool,
}

async fn gateway(State(gateway): State<Gateway>, upgrade: WebSocketUpgrade) -> impl IntoResponse {
    upgrade.on_upgrade(move |socket| play(gateway, socket))
}

async fn play(gateway: Gateway, mut socket: WebSocket) {
    let connection = {
        let mut connections = gateway.connections.lock().unwrap();
        *connections += 1;
        *connections - 1
    };
    let send = |frame: Value| Message::Text(frame.to_string().into());
    let _ = socket.send(send(json!({ "op": 10, "d": { "heartbeat_interval": 45000 } }))).await;
    if let Some(Ok(Message::Text(text))) = socket.recv().await {
        gateway.frames.lock().unwrap().push(serde_json::from_str(&text).unwrap());
    }
    if connection == 0 {
        let ready = json!({ "session_id": "sess-1", "resume_gateway_url": gateway.url });
        let _ = socket.send(send(json!({ "op": 0, "s": 1, "t": "READY", "d": ready }))).await;
        let _ = socket.send(send(json!({ "op": 0, "s": 2, "t": "MESSAGE_CREATE", "d": dm("111", "222", "hi") }))).await;
        if gateway.drops {
            // Long enough for a test to see the connected state before the drop.
            tokio::time::sleep(Duration::from_millis(400)).await;
            return;
        }
        let _ = socket.send(send(json!({ "op": 7, "d": null }))).await;
    } else {
        let _ = socket.send(Message::Close(Some(CloseFrame { code: 4004, reason: "Authentication failed.".into() }))).await;
    }
    while let Some(Ok(_)) = socket.recv().await {}
}

#[tokio::test]
async fn the_gateway_identifies_resumes_after_a_reconnect_and_stops_on_a_bad_token() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let stand = Gateway { url: url.clone(), frames: Arc::default(), connections: Arc::default(), drops: false };
    let app = Router::new().route("/", axum::routing::get(gateway)).with_state(stand.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let gateway_url = url.clone();
    let (rest, api) = stand_in(Arc::new(move |call, _| match call {
        "GET /gateway/bot" => (StatusCode::OK, json!({ "url": gateway_url })),
        _ => (StatusCode::OK, json!({})),
    }))
    .await;
    let dir = scratch("gateway");
    let (tx, mut rx) = mpsc::unbounded_channel();

    let first = tokio::time::timeout(Duration::from_secs(20), discord_gateway::connect_once(&api, &dir, &tx, 100)).await.unwrap();
    assert_eq!(first, Ended::Resume, "op 7 asks for a resume");
    let identify = stand.frames.lock().unwrap()[0].clone();
    assert_eq!(identify["op"], 2);
    assert_eq!(identify["d"]["intents"], 4097);
    assert_eq!(identify["d"]["token"], TOKEN);
    let (name, data) = rx.try_recv().unwrap();
    assert_eq!((name.as_str(), data["content"].as_str()), ("MESSAGE_CREATE", Some("hi")));
    assert!(rx.try_recv().is_err(), "READY stays in the Gateway");
    let state = DiscordState::load(&dir);
    assert_eq!((state.session_id.as_deref(), state.seq, state.resume_url.as_deref()), (Some("sess-1"), Some(2), Some(url.as_str())));
    assert_eq!(state.identifies.len(), 1);

    let second = tokio::time::timeout(Duration::from_secs(20), discord_gateway::connect_once(&api, &dir, &tx, 100)).await.unwrap();
    assert!(matches!(second, Ended::Fatal(_)), "4004 is fatal: {second:?}");
    let resume = stand.frames.lock().unwrap()[1].clone();
    assert_eq!(resume, json!({ "op": 6, "d": { "token": TOKEN, "session_id": "sess-1", "seq": 2 } }));
    assert_eq!(DiscordState::load(&dir).identifies.len(), 1, "a resume is not an identify");
    // The resume went to the session's own address: the Gateway address was asked for once.
    assert_eq!(rest.calls(), vec!["GET /gateway/bot"]);
}

#[cfg(unix)]
mod v10 {
    use super::*;
    use axum::extract::Query;
    use futures::SinkExt;
    use futures::StreamExt;
    use ragon_chat::agent::{AgentHandle, WebTarget};
    use ragon_chat::hub::{Hub, HubConfig};
    use ragon_web_server::{app_server, auth, server};
    use std::collections::{HashMap, VecDeque};
    use std::net::Ipv4Addr;
    use std::path::PathBuf;
    use tokio_tungstenite::tungstenite::Message as AppMessage;

    const WAIT: Duration = Duration::from_secs(15);

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct Fixture {
        route: &'static str,
        accepts: Box<dyn Fn(&Value) -> bool + Send>,
        status: StatusCode,
        response: Value,
    }

    impl Fixture {
        fn exact(route: &'static str, request: Value, status: StatusCode, response: Value) -> Self {
            Self { route, accepts: Box::new(move |body| *body == request), status, response }
        }
    }

    #[derive(Clone)]
    struct Discord {
        fixtures: Arc<Mutex<VecDeque<Fixture>>>,
        observed: mpsc::UnboundedSender<(String, StatusCode, Value)>,
        sockets: mpsc::UnboundedSender<WebSocket>,
    }

    async fn rest(State(discord): State<Discord>, method: Method, uri: Uri, headers: HeaderMap, bytes: Bytes) -> (StatusCode, Json<Value>) {
        let route = format!("{method} {}", uri.path());
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        let fixture = discord.fixtures.lock().unwrap().pop_front();
        let json = headers.get("content-type").and_then(|value| value.to_str().ok()) == Some("application/json") && (body.is_object() || body.is_array());
        let authorized = headers.get("authorization").and_then(|value| value.to_str().ok()) == Some(format!("Bot {TOKEN}").as_str());
        let (status, response) = match fixture {
            Some(fixture) if route == fixture.route && authorized && (bytes.is_empty() || json) && (fixture.accepts)(&body) => {
                (fixture.status, fixture.response)
            }
            _ => (StatusCode::BAD_REQUEST, json!({ "code": 50035, "message": "Invalid Form Body" })),
        };
        discord.observed.send((route, status, body)).unwrap();
        (status, Json(response))
    }

    async fn upgrade(State(discord): State<Discord>, Query(query): Query<HashMap<String, String>>, ws: WebSocketUpgrade) -> impl IntoResponse {
        if query.get("v").map(String::as_str) != Some("10") || query.get("encoding").map(String::as_str) != Some("json") {
            return StatusCode::BAD_REQUEST.into_response();
        }
        ws.on_upgrade(move |socket| async move {
            let _ = discord.sockets.send(socket);
        })
    }

    async fn receive<T>(rx: &mut mpsc::UnboundedReceiver<T>, expected: &str) -> T {
        tokio::time::timeout(WAIT, rx.recv()).await.unwrap_or_else(|_| panic!("timed out waiting for {expected}")).unwrap()
    }

    async fn accepted(rx: &mut mpsc::UnboundedReceiver<(String, StatusCode, Value)>, route: &str, status: StatusCode) {
        let (actual_route, actual_status, body) = receive(rx, route).await;
        assert_eq!((actual_route.as_str(), actual_status), (route, status), "Discord v10 request body: {body}");
    }

    async fn send(socket: &mut WebSocket, frame: Value) {
        socket.send(Message::Text(frame.to_string().into())).await.unwrap();
    }

    async fn opening(socket: &mut WebSocket) -> Value {
        send(socket, json!({ "op": 10, "d": { "heartbeat_interval": 120000 } })).await;
        let frame = tokio::time::timeout(WAIT, socket.recv()).await.unwrap().unwrap().unwrap();
        serde_json::from_str(frame.to_text().unwrap()).unwrap()
    }

    type AppSocket = tokio_tungstenite::WebSocketStream<tokio::net::UnixStream>;

    async fn app_read(socket: &mut AppSocket, method: &str) -> Value {
        let frame = tokio::time::timeout(WAIT, socket.next()).await.unwrap_or_else(|_| panic!("app-server did not receive {method}")).unwrap().unwrap();
        let frame: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        assert_eq!(frame["method"], method, "{frame}");
        frame
    }

    async fn app_send(socket: &mut AppSocket, frame: Value) {
        socket.send(AppMessage::Text(frame.to_string().into())).await.unwrap();
    }

    // Request fixtures for the exercised Discord v10 routes, following the documented callback,
    // message and component shapes. The live bridge and its local web policy run in this test.
    #[tokio::test]
    async fn discord_v10_command_and_resumed_button_reach_the_real_web_bridge() {
        let scratch = Scratch(scratch("v10-contract"));
        let dir = &scratch.0;
        let discord_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let discord_addr = discord_listener.local_addr().unwrap();
        let gateway_url = format!("ws://{discord_addr}");
        let (observed, mut requests) = mpsc::unbounded_channel();
        let (sockets, mut connections) = mpsc::unbounded_channel();

        let buttons = json!([{ "type": 1, "components": [{ "type": 2, "style": 4, "label": "Stop", "custom_id": "stop" }] }]);
        let mut disabled = buttons.clone();
        disabled[0]["components"][0]["disabled"] = json!(true);
        let message = |content: &str| json!({ "content": content, "flags": 4, "allowed_mentions": { "parse": [] } });
        let mut working = message("Working on it…");
        working["components"] = buttons.clone();
        let ok = StatusCode::OK;
        let no_content = StatusCode::NO_CONTENT;
        let null = Value::Null;
        let fixtures = Arc::new(Mutex::new(VecDeque::from([
            Fixture::exact("GET /api/v10/users/@me", null.clone(), ok, json!({ "id": "123", "username": "fixture-bot", "bot": true })),
            Fixture::exact("GET /api/v10/applications/@me", null.clone(), ok, json!({ "id": "123", "bot_public": false })),
            Fixture {
                route: "PUT /api/v10/applications/123/commands",
                accepts: Box::new(|body| {
                    body.as_array().is_some_and(|commands| {
                        commands.iter().any(|command| {
                            *command
                                == json!({ "name": "new", "description": "Start a new conversation", "type": 1, "integration_types": [0, 1], "contexts": [1] })
                        })
                    })
                }),
                status: ok,
                response: json!([]),
            },
            Fixture::exact("GET /api/v10/gateway/bot", null.clone(), ok, json!({ "url": gateway_url, "shards": 1 })),
            Fixture::exact("POST /api/v10/channels/222/typing", null.clone(), no_content, null.clone()),
            Fixture::exact("POST /api/v10/channels/222/messages", working, ok, json!({ "id": "900", "channel_id": "222" })),
            Fixture::exact(
                "POST /api/v10/interactions/31/tok-en.1/callback",
                json!({ "type": 7, "data": { "components": disabled } }),
                no_content,
                null.clone(),
            ),
            Fixture::exact("DELETE /api/v10/channels/222/messages/900", null.clone(), no_content, null.clone()),
            Fixture::exact("POST /api/v10/channels/222/messages", message("Stopped."), ok, json!({ "id": "901", "channel_id": "222" })),
            Fixture::exact("POST /api/v10/interactions/32/tok-en.2/callback", json!({ "type": 5 }), no_content, null),
            // The answer to a command edits the reply its callback deferred.
            Fixture::exact(
                "PATCH /api/v10/webhooks/123/tok-en.2/messages/@original",
                message("The next message starts a new thread."),
                ok,
                json!({ "id": "902", "channel_id": "222" }),
            ),
        ])));
        let discord =
            Router::new().route("/", axum::routing::get(upgrade)).fallback(rest).with_state(Discord { fixtures: fixtures.clone(), observed, sockets });
        tokio::spawn(async move { axum::serve(discord_listener, discord).await.unwrap() });

        // Use the real local web server, with only the agent process replaced by a scripted
        // app-server socket. The launcher fixture only supplies the bridge policy's chat prompt.
        let web_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = web_listener.local_addr().unwrap().port();
        let home = dir.join("home");
        let state = auth::state_dir(&home);
        let mut config = server::Config::for_test(dir, home, port);
        std::fs::write(&config.launch.ragon, "#!/bin/sh\nprintf 'fixture chat prompt'\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&config.launch.ragon, std::fs::Permissions::from_mode(0o700)).unwrap();
        app_server::prepare_socket_dir(&config.socket).unwrap();
        let app_listener = tokio::net::UnixListener::bind(&config.socket).unwrap();
        let web = server::Server::new(config).unwrap();
        std::fs::write(state.join("server.json"), json!({ "port": port }).to_string()).unwrap();
        tokio::spawn(server::serve(web, vec![web_listener], std::future::pending()));

        let (agent, commands) = AgentHandle::channel();
        let (link, mut events) = mpsc::unbounded_channel();
        tokio::spawn(ragon_chat::agent::run_link(WebTarget { state, ragon: None, key: None }, commands, link));
        let (inbound, received) = mpsc::unbounded_channel();
        let (outbound, rendered) = mpsc::unbounded_channel();
        let mut hub = Hub::new(HubConfig::new(dir.clone()), agent, Box::new(|| false));
        hub.add_adapter("discord", outbound);
        let stream = tokio::time::timeout(WAIT, app_listener.accept()).await.unwrap().unwrap().0;
        let mut app = tokio::time::timeout(WAIT, tokio_tungstenite::accept_async(stream)).await.unwrap().unwrap();
        let frame = app_read(&mut app, "initialize").await;
        app_send(&mut app, json!({ "id": frame["id"], "result": {} })).await;
        app_read(&mut app, "initialized").await;
        // Apply the initial connection event before a Discord dispatch can create a turn.
        let connected = receive(&mut events, "web bridge connected").await;
        assert_eq!(connected["method"], ragon_chat::agent::CONNECTED);
        hub.on_event(connected).await;
        tokio::spawn(hub.run(received, events));

        let production_root = reqwest::Url::parse(ragon_chat::discord::API_ROOT).unwrap();
        let api = DiscordApi::new(&format!("http://{discord_addr}{}", production_root.path()), TOKEN);
        let bot = ragon_chat::discord::start(api, dir.clone(), inbound, rendered, ragon_chat::discord::Options::default(), Arc::new(|| false)).await.unwrap();
        assert_eq!(bot, "fixture-bot");
        accepted(&mut requests, "GET /api/v10/users/@me", ok).await;
        accepted(&mut requests, "GET /api/v10/applications/@me", ok).await;
        accepted(&mut requests, "PUT /api/v10/applications/123/commands", ok).await;
        accepted(&mut requests, "GET /api/v10/gateway/bot", ok).await;
        let mut gateway = receive(&mut connections, "Gateway v10 upgrade").await;
        let identify = opening(&mut gateway).await;
        assert_eq!(identify["op"], 2);
        assert!(identify["d"]["token"] == TOKEN);
        assert_eq!(identify["d"]["intents"], 4097);
        send(&mut gateway, json!({ "op": 0, "s": 1, "t": "READY", "d": { "session_id": "v10-session", "resume_gateway_url": gateway_url } })).await;
        send(&mut gateway, json!({ "op": 0, "s": 2, "t": "MESSAGE_CREATE", "d": dm("111", "222", "Check the build output") })).await;

        let frame = app_read(&mut app, "thread/start").await;
        assert_eq!(frame["params"]["baseInstructions"], "fixture chat prompt");
        app_send(&mut app, json!({ "id": frame["id"], "result": { "thread": { "id": "thread-1" } } })).await;
        let frame = app_read(&mut app, "thread/name/set").await;
        app_send(&mut app, json!({ "id": frame["id"], "result": {} })).await;
        let frame = app_read(&mut app, "turn/start").await;
        assert_eq!(frame["params"]["input"][0]["text"], "Check the build output");
        app_send(&mut app, json!({ "id": frame["id"], "result": { "turn": { "id": "turn-1" } } })).await;
        accepted(&mut requests, "POST /api/v10/channels/222/typing", no_content).await;
        accepted(&mut requests, "POST /api/v10/channels/222/messages", ok).await;

        send(&mut gateway, json!({ "op": 7, "d": null })).await;
        drop(gateway);
        let mut gateway = receive(&mut connections, "resumed Gateway v10 upgrade").await;
        let resume = opening(&mut gateway).await;
        assert_eq!(resume["op"], 6);
        assert!(resume["d"]["token"] == TOKEN);
        assert_eq!(resume["d"]["session_id"], "v10-session");
        assert_eq!(resume["d"]["seq"], 2);
        send(&mut gateway, json!({ "op": 0, "s": 3, "t": "RESUMED", "d": {} })).await;

        let mut stop = interaction("111", "222", 3, json!({ "custom_id": "stop", "component_type": 2 }));
        stop["message"] = json!({ "id": "900", "components": buttons });
        send(&mut gateway, json!({ "op": 0, "s": 4, "t": "INTERACTION_CREATE", "d": stop })).await;
        accepted(&mut requests, "POST /api/v10/interactions/31/tok-en.1/callback", no_content).await;
        let frame = app_read(&mut app, "turn/interrupt").await;
        assert_eq!(frame["params"], json!({ "threadId": "thread-1", "turnId": "turn-1" }));
        app_send(&mut app, json!({ "id": frame["id"], "result": {} })).await;
        app_send(&mut app, json!({ "method": "turn/completed", "params": { "threadId": "thread-1", "turn": { "id": "turn-1", "status": "interrupted" } } }))
            .await;
        accepted(&mut requests, "DELETE /api/v10/channels/222/messages/900", no_content).await;
        accepted(&mut requests, "POST /api/v10/channels/222/messages", ok).await;

        let mut command = interaction("111", "222", 2, json!({ "name": "new", "type": 1 }));
        command["id"] = json!("32");
        command["token"] = json!("tok-en.2");
        send(&mut gateway, json!({ "op": 0, "s": 5, "t": "INTERACTION_CREATE", "d": command })).await;
        accepted(&mut requests, "POST /api/v10/interactions/32/tok-en.2/callback", no_content).await;
        accepted(&mut requests, "PATCH /api/v10/webhooks/123/tok-en.2/messages/@original", ok).await;
        assert!(fixtures.lock().unwrap().is_empty());
        assert!(requests.try_recv().is_err());
    }
}

/// A connection that drops resumes from the last event it passed on, not from the last one saved,
/// or Discord replays the events between and the hub runs them twice.
#[tokio::test]
async fn a_dropped_connection_resumes_from_the_last_event() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let stand = Gateway { url: url.clone(), frames: Arc::default(), connections: Arc::default(), drops: true };
    let app = Router::new().route("/", axum::routing::get(gateway)).with_state(stand.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let gateway_url = url.clone();
    let (_rest, api) = stand_in(Arc::new(move |call, _| match call {
        "GET /gateway/bot" => (StatusCode::OK, json!({ "url": gateway_url })),
        _ => (StatusCode::OK, json!({})),
    }))
    .await;
    let dir = scratch("gateway-drop");
    let (tx, _rx) = mpsc::unbounded_channel();
    let first = tokio::time::timeout(Duration::from_secs(20), discord_gateway::connect_once(&api, &dir, &tx, 100)).await.unwrap();
    assert_eq!(first, Ended::Resume);
    assert_eq!(DiscordState::load(&dir).seq, Some(2));
    let _ = tokio::time::timeout(Duration::from_secs(20), discord_gateway::connect_once(&api, &dir, &tx, 100)).await.unwrap();
    assert_eq!(stand.frames.lock().unwrap()[1]["d"]["seq"], 2);
}

async fn connect_with_exhausted_identify_limit(tag: &str) -> Ended {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let stand = Gateway { url: url.clone(), frames: Arc::default(), connections: Arc::default(), drops: false };
    let app = Router::new().route("/", axum::routing::get(gateway)).with_state(stand.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_rest, api) = stand_in(Arc::new(move |_, _| (StatusCode::OK, json!({ "url": url })))).await;
    let dir = scratch(tag);
    let mut state = DiscordState::load(&dir);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    state.identifies = vec![now; 3];
    state.save(&dir).unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let ended = tokio::time::timeout(Duration::from_secs(20), discord_gateway::connect_once(&api, &dir, &tx, 3)).await.unwrap();
    assert!(stand.frames.lock().unwrap().is_empty(), "no identify was sent");
    ended
}

#[tokio::test]
async fn the_identify_limit_stops_the_gateway_before_it_identifies() {
    let ended = connect_with_exhausted_identify_limit("identify-limit").await;
    assert!(matches!(ended, Ended::Fatal(_)), "{ended:?}");
}

#[tokio::test]
async fn identify_limit_reports_supported_recovery() {
    let Ended::Fatal(reason) = connect_with_exhausted_identify_limit("identify-recovery").await else {
        panic!("an exhausted identify limit must stop the gateway");
    };
    assert!(reason.contains("24-hour limit"), "{reason}");
    assert!(reason.contains("`ragon chat stop`"), "{reason}");
    assert!(reason.contains("`ragon chat start`"), "{reason}");
    assert!(!reason.contains("`ragon chat restart`"), "{reason}");
}

#[tokio::test]
async fn a_gateway_address_that_is_not_wss_is_refused() {
    let (_rest, api) = stand_in(Arc::new(|_, _| (StatusCode::OK, json!({ "url": "ws://gateway.example.org" })))).await;
    let dir = scratch("not-wss");
    let (tx, _rx) = mpsc::unbounded_channel();
    let ended = discord_gateway::connect_once(&api, &dir, &tx, 100).await;
    assert!(matches!(ended, Ended::Fatal(_)), "{ended:?}");
}

async fn seen(dir: &std::path::Path, wanted: fn(&GatewayStatus) -> bool) -> GatewayStatus {
    for _ in 0..500 {
        if let Some(status) = GatewayStatus::load(dir).filter(wanted) {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the status never came: {:?}", GatewayStatus::load(dir));
}

#[tokio::test]
async fn the_status_follows_the_gateway_connected_reconnecting_then_stopped() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let stand = Gateway { url: url.clone(), frames: Arc::default(), connections: Arc::default(), drops: true };
    let app = Router::new().route("/", axum::routing::get(gateway)).with_state(stand.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_rest, api) = stand_in(Arc::new(move |_, _| (StatusCode::OK, json!({ "url": url })))).await;
    let dir = scratch("status-follows");
    DiscordConfig::new("token".to_string(), "123456789012345678".to_string()).save(&dir).unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let running = tokio::spawn(discord_gateway::run(api, dir.clone(), tx, 100));
    seen(&dir, |s| *s == GatewayStatus::Connected).await;
    seen(&dir, |s| *s == GatewayStatus::Reconnecting).await;
    // The second connection is closed with 4004, which no retry can cure.
    let stopped = seen(&dir, |s| matches!(s, GatewayStatus::Stopped(_))).await;
    running.await.unwrap();
    assert_eq!(GatewayStatus::describe(Some(&stopped), true).split(':').next(), Some("stopped"));
}

#[tokio::test]
async fn the_identify_limit_is_its_own_status() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let stand = Gateway { url: url.clone(), frames: Arc::default(), connections: Arc::default(), drops: false };
    let app = Router::new().route("/", axum::routing::get(gateway)).with_state(stand);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_rest, api) = stand_in(Arc::new(move |_, _| (StatusCode::OK, json!({ "url": url })))).await;
    let dir = scratch("status-limit");
    DiscordConfig::new("token".to_string(), "123456789012345678".to_string()).save(&dir).unwrap();
    let mut state = DiscordState::load(&dir);
    state.identifies = vec![std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs(); 3];
    state.save(&dir).unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    tokio::time::timeout(Duration::from_secs(20), discord_gateway::run(api, dir.clone(), tx, 3)).await.unwrap();
    let status = GatewayStatus::load(&dir).unwrap();
    assert!(matches!(status, GatewayStatus::IdentifyLimit(_)), "{status:?}");
    assert!(GatewayStatus::describe(Some(&status), true).starts_with("stopped by the identify limit"));
    assert_eq!(GatewayStatus::describe(Some(&GatewayStatus::Connected), false), "stopped (the bridge is not running)");
    assert_eq!(GatewayStatus::describe(Some(&GatewayStatus::Connected), true), "connected");
}

/// The once-a-day hint is kept on disk: a stranger is told once, and a bridge started again on the
/// same folder (a restart) does not tell them again. This is also the "pair again" line of a chat
/// whose pairing the upgrade dropped.
#[tokio::test]
async fn a_strangers_hint_survives_a_restart() {
    let (stand, api) = stand_in(default_answer()).await;
    let dir = scratch("hint-restart");
    std::fs::write(dir.join("discord.json"), json!({ "token": "d", "owner": "9", "users": { "555": "666" } }).to_string()).unwrap();
    assert!(ragon_chat::bindings::drop_old_pairings(&dir));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut events = Events::new(api.clone(), dir.clone(), tx.clone(), None);
    events.handle("MESSAGE_CREATE", &dm("555", "666", "hi")).await;
    events.handle("MESSAGE_CREATE", &dm("555", "666", "hello?")).await;
    assert_eq!(stand.bodies("POST /channels/666/messages").len(), 1);
    assert_eq!(stand.bodies("POST /channels/666/messages")[0]["content"], ragon_chat::bindings::instruction("discord"));
    let mut restarted = Events::new(api, dir, tx, None);
    restarted.handle("MESSAGE_CREATE", &dm("555", "666", "still me")).await;
    assert_eq!(stand.bodies("POST /channels/666/messages").len(), 1, "silence after a restart");
    assert!(drained(&mut rx).is_empty());
}

/// A node without accounts keeps 0.9.7's pairing: `users` admits by DM channel, a binding alone
/// does not, and a code from `ragon chat discord pair` pairs once.
#[tokio::test]
async fn without_accounts_the_users_map_admits_and_a_local_code_pairs_once() {
    let (stand, api) = stand_in(default_answer()).await;
    let dir = scratch("legacy");
    let mut config = DiscordConfig::load(&dir).unwrap();
    config.users.insert("555".to_string(), "666".to_string());
    config.save(&dir).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut events = Events::new(api, dir.clone(), tx, None).with_accounts(false);
    events.handle("MESSAGE_CREATE", &dm("555", "666", "hello")).await;
    assert_eq!(drained(&mut rx), vec![Inbound::Text { chat: "discord:666".to_string(), text: "hello".to_string() }]);
    // 111 has a binding but is not in `users`: a stranger here, told once.
    events.handle("MESSAGE_CREATE", &dm("111", "222", "hi")).await;
    events.handle("MESSAGE_CREATE", &dm("111", "222", "hi again")).await;
    assert!(drained(&mut rx).is_empty());
    let replies = stand.bodies("POST /channels/222/messages");
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["content"], ragon_chat::telegram::LEGACY_UNPAIRED_REPLY);
    // A local code pairs, once.
    let code = store::issue_discord_pairing_code(&dir).unwrap();
    events.handle("MESSAGE_CREATE", &dm("333", "444", &format!("/pair {code}"))).await;
    assert_eq!(DiscordConfig::load(&dir).unwrap().users.get("333").map(String::as_str), Some("444"));
    assert!(stand.bodies("POST /channels/444/messages")[0]["content"].as_str().unwrap().starts_with("Paired."));
    assert!(!store::take_discord_pairing_code(&dir, &code));
    events.handle("MESSAGE_CREATE", &dm("333", "444", "hello")).await;
    assert_eq!(drained(&mut rx), vec![Inbound::Text { chat: "discord:444".to_string(), text: "hello".to_string() }]);
}

/// The owner is shown the whole question before any button: a long prompt's tail is in a message
/// sent ahead of the card, and a refused or oversized part leaves no buttons at all.
#[tokio::test]
async fn a_long_approval_is_shown_in_full_before_its_buttons() {
    let tail = "END-OF-PROMPT-7f3a";
    let text = format!("Create this scheduled automation?\n\nPrompt: {} {tail}", "word ".repeat(300));
    assert!(text.chars().count() > 1000);
    let options = vec!["Yes".to_string(), "No".to_string()];
    let (stand, api) = stand_in(default_answer()).await;
    let mut renderer = Renderer::new(api, "123");
    renderer.render(Outbound::Approval { chat: "discord:222".into(), id: "a1b2".into(), text: text.clone(), options: options.clone() }).await;
    let posts = stand.bodies("POST /channels/222/messages");
    let shown: Vec<&str> = posts.iter().filter(|body| body.get("components").is_none()).filter_map(|body| body["content"].as_str()).collect();
    assert!(shown.concat().contains(tail), "the tail of the prompt was never shown: {posts:?}");
    let card = posts.last().unwrap();
    assert!(card["components"][0]["components"].as_array().is_some_and(|buttons| buttons.len() == 2), "{card}");
    assert!(posts.iter().take(posts.len() - 1).all(|body| body.get("components").is_none()), "buttons came before the text");

    // A refused part: nothing carries buttons.
    let refuse = Arc::new(|call: &str, _: usize| {
        if call.ends_with("/messages") { (StatusCode::BAD_REQUEST, json!({ "message": "no" })) } else { (StatusCode::OK, json!({})) }
    });
    let (stand, api) = stand_in(refuse).await;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let mut renderer = Renderer::new(api, "123").with_hub(&hub);
    renderer.render(Outbound::Approval { chat: "discord:222".into(), id: "a1b2".into(), text: text.clone(), options: options.clone() }).await;
    assert!(stand.bodies("POST /channels/222/messages").iter().all(|body| body.get("components").is_none()));
    assert_eq!(drained(&mut inbound), [Inbound::NotShown { chat: "discord:222".into(), approval: "a1b2".into() }]);

    // Too long for any sane number of parts: no part of it is sent, and the hub, which hears of it,
    // declines it and says so.
    let (stand, api) = stand_in(default_answer()).await;
    let mut renderer = Renderer::new(api, "123").with_hub(&hub);
    let huge = "word ".repeat(5000);
    renderer.render(Outbound::Approval { chat: "discord:222".into(), id: "a1b3".into(), text: huge, options }).await;
    let posts = stand.bodies("POST /channels/222/messages");
    assert!(posts.is_empty(), "{posts:?}");
    assert_eq!(drained(&mut inbound), [Inbound::NotShown { chat: "discord:222".into(), approval: "a1b3".into() }]);
}

#[tokio::test]
async fn node_pairing_button_is_delivered_and_accepted_only_in_the_bound_bot_dm() {
    use ragon_chat::agent::AgentHandle;
    use ragon_chat::hub::{Hub, HubConfig};

    let default = default_answer();
    let (stand, api) = stand_in(Arc::new(move |call, index| match call {
        "GET /channels/222" => (StatusCode::OK, json!({ "type": 1, "recipients": [{ "id": "111" }] })),
        "GET /channels/333" => (StatusCode::OK, json!({ "type": 3, "recipients": [{ "id": "111" }, { "id": "222" }] })),
        _ => default(call, index),
    })).await;
    let dir = scratch("node-pair-button");
    let (tx, mut actions) = mpsc::unbounded_channel();
    let (out, mut messages) = mpsc::unbounded_channel();
    let mut events = Events::new(api.clone(), dir.clone(), tx, None);
    let mut renderer = Renderer::new(api, "123");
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
    hub.add_adapter("discord", out);
    hub.push_node_pairs().await;
    let prompt = messages.try_recv().unwrap();
    let Outbound::NodePairApproval { id, text, .. } = &prompt else { panic!("expected a node prompt") };
    renderer.render(Outbound::NodePairApproval {
        chat: "discord:333".into(), identity: "111".into(), id: id.clone(), text: text.clone(),
    }).await;
    assert!(stand.bodies("POST /channels/333/messages").is_empty());
    renderer.render(prompt).await;
    let sent = stand.bodies("POST /channels/222/messages");
    assert_eq!(sent.len(), 1);
    assert!(sent[0]["content"].as_str().unwrap().contains("123 456"));
    let buttons = sent[0]["components"][0]["components"].as_array().unwrap();
    assert_eq!(buttons.len(), 1);
    let choice = json!({ "custom_id": buttons[0]["custom_id"] });

    let mut group = interaction("111", "222", 3, choice.clone());
    group["context"] = json!(0);
    group["guild_id"] = json!("555");
    events.handle("INTERACTION_CREATE", &group).await;
    events.handle("INTERACTION_CREATE", &interaction("222", "222", 3, choice.clone())).await;
    assert!(actions.try_recv().is_err());

    for _ in 0..2 {
        let mut press = interaction("111", "222", 3, choice.clone());
        press["message"]["components"] = sent[0]["components"].clone();
        events.handle("INTERACTION_CREATE", &press).await;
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
    let shared = "Keep the settings of the node as they are, with every folder and every permission, ";
    let (stay, restart) = (format!("{shared}and stay"), format!("{shared}and restart"));
    let listed = format!("\n\n1. {stay}\n2. {restart}\n3. Decline");
    let cases: [Case; 4] = [
        (&["Approve", "Decline"], "", &["Approve", "Decline"]),
        (&["Approve once", "Decline"], "", &["Approve once", "Decline"]),
        (&["Queue it", "Cancel"], "", &["Queue it", "Cancel"]),
        (&[&stay, &restart, "Decline"], &listed, &["1", "2", "3. Decline"]),
    ];
    let (stand, api) = stand_in(default_answer()).await;
    let mut renderer = Renderer::new(api, "123");
    for (n, (options, listed, labels)) in cases.into_iter().enumerate() {
        renderer.render(Outbound::Approval { chat: "discord:222".into(), id: format!("c{n}"), text: "Which?".into(), options: options.iter().map(|o| o.to_string()).collect() }).await;
        let sent = &stand.bodies("POST /channels/222/messages")[n];
        let buttons: Vec<(String, String)> = sent["components"].as_array().unwrap().iter().flat_map(|row| row["components"].as_array().unwrap()).map(|button| (button["label"].as_str().unwrap().to_string(), button["custom_id"].as_str().unwrap().to_string())).collect();
        assert_eq!(buttons, labels.iter().enumerate().map(|(choice, label)| (label.to_string(), format!("a:c{n}:{choice}"))).collect::<Vec<_>>(), "{options:?}");
        // Discord shows no backslash before a mark.
        assert_eq!(sent["content"].as_str().unwrap().replace('\\', ""), format!("Which?{listed}"), "{options:?}");
    }
    // Discord holds twenty-five buttons: with more, the refusal would be lost.
    let many: Vec<String> = (0..25).map(|n| format!("n{n}")).chain(["Decline".to_string()]).collect();
    let before = stand.bodies("POST /channels/222/messages").len();
    renderer.render(Outbound::Approval { chat: "discord:222".into(), id: "many".into(), text: "Which?".into(), options: many }).await;
    assert!(stand.bodies("POST /channels/222/messages")[before..].iter().all(|body| body.get("components").is_none()), "offered without a refusal");
}

/// The text that stays above the buttons of a long question does not say that they approve.
#[tokio::test]
async fn bug_3729_a_long_question_does_not_call_its_buttons_an_approval() {
    let (stand, api) = stand_in(default_answer()).await;
    let options = vec!["Delete the older one".to_string(), "Delete the newer one".to_string(), "Decline".to_string()];
    Renderer::new(api, "123").render(Outbound::Approval { chat: "discord:222".into(), id: "a1b2".into(), text: "word ".repeat(400), options }).await;
    let posts = stand.bodies("POST /channels/222/messages");
    let card = posts.last().unwrap();
    assert!(card["components"].is_array() && !card["content"].as_str().unwrap().contains("Approve"), "{card}");
}

#[tokio::test]
async fn bug_3729_more_choices_than_discord_has_buttons_are_not_offered_in_part() {
    for (count, offered) in [(25, true), (26, false)] {
        let (stand, api) = stand_in(default_answer()).await;
        let (hub, mut inbound) = mpsc::unbounded_channel();
        let options = (1..count).map(|n| format!("choice {n}")).chain(["Decline".to_string()]).collect();
        Renderer::new(api, "123").with_hub(&hub).render(Outbound::Approval { chat: "discord:222".into(), id: "a1".into(), text: "Which?".into(), options }).await;
        assert_eq!(!stand.bodies("POST /channels/222/messages").is_empty(), offered, "{count}");
        let unshown = if offered { vec![] } else { vec![Inbound::NotShown { chat: "discord:222".into(), approval: "a1".into() }] };
        assert_eq!(drained(&mut inbound), unshown, "{count}");
    }
}

#[tokio::test]
async fn a_resumed_gateway_does_not_run_an_already_accepted_message_after_restart() {
    use ragon_chat::agent::{AgentCommand, AgentHandle, CONNECTED};
    use ragon_chat::hub::{Hub, HubConfig};

    fn dm_with_id(id: &str, user: &str, channel: &str, content: &str) -> Value {
        let mut msg = dm(user, channel, content);
        msg["id"] = json!(id);
        msg
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let openings: Arc<Mutex<Vec<Value>>> = Arc::default();
    let openings_seen = openings.clone();
    let gateway_url_for_ws = url.clone();
    let conn_count = Arc::new(Mutex::new(0usize));

    let app = Router::new().route(
        "/",
        axum::routing::get(move |ws: WebSocketUpgrade| {
            let openings_seen = openings_seen.clone();
            let gateway_url = gateway_url_for_ws.clone();
            let conn_count = conn_count.clone();
            async move {
                ws.on_upgrade(move |mut socket| async move {
                    let index = {
                        let mut c = conn_count.lock().unwrap();
                        let cur = *c;
                        *c += 1;
                        cur
                    };
                    let frame = |v: Value| Message::Text(v.to_string().into());
                    let _ = socket.send(frame(json!({ "op": 10, "d": { "heartbeat_interval": 45000 } }))).await;
                    if let Some(Ok(Message::Text(text))) = socket.recv().await {
                        openings_seen.lock().unwrap().push(serde_json::from_str(&text).unwrap());
                    }
                    if index == 0 {
                        let ready = json!({ "session_id": "sess-replay-1", "resume_gateway_url": gateway_url });
                        let _ = socket.send(frame(json!({ "op": 0, "s": 1, "t": "READY", "d": ready }))).await;
                        let first = dm_with_id("1001", "111", "222", "already handled before restart");
                        let _ = socket.send(frame(json!({ "op": 0, "s": 2, "t": "MESSAGE_CREATE", "d": first }))).await;
                    } else {
                        let replayed = dm_with_id("1001", "111", "222", "already handled before restart");
                        let unseen = dm_with_id("1002", "111", "222", "new after restart");
                        let _ = socket.send(frame(json!({ "op": 0, "s": 2, "t": "MESSAGE_CREATE", "d": replayed }))).await;
                        tokio::time::sleep(Duration::from_millis(150)).await;
                        let _ = socket.send(frame(json!({ "op": 0, "s": 3, "t": "MESSAGE_CREATE", "d": unseen }))).await;
                        let _ = socket.send(frame(json!({ "op": 0, "s": 4, "t": "RESUMED", "d": {} }))).await;
                    }
                    while let Some(Ok(_)) = socket.recv().await {}
                })
            }
        }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let gateway_url = url.clone();
    let (_rest, api) = stand_in(Arc::new(move |call, _| match call {
        "GET /gateway/bot" => (StatusCode::OK, json!({ "url": gateway_url })),
        "POST /channels/222/messages" => (StatusCode::OK, json!({ "id": "900" })),
        _ => (StatusCode::OK, json!({})),
    }))
    .await;

    let dir = scratch("gateway-restart-replay");
    let turns_started: Arc<Mutex<Vec<String>>> = Arc::default();

    let spawn_instance = |api: DiscordApi, dir: std::path::PathBuf, turns: Arc<Mutex<Vec<String>>>| {
        let (agent, mut commands) = AgentHandle::channel();
        let (agent_events_tx, agent_events_rx) = mpsc::unbounded_channel();
        let _ = agent_events_tx.send(json!({ "method": CONNECTED, "params": { "link": "own" } }));
        let agent_task = tokio::spawn(async move {
            let mut turn_id = 0u32;
            while let Some(cmd) = commands.recv().await {
                match cmd {
                    AgentCommand::Request { method, params, reply, .. } => {
                        let out = match method.as_str() {
                            "thread/start" | "thread/resume" => Ok(json!({ "thread": { "id": "thread-1" } })),
                            "thread/name/set" => Ok(json!({})),
                            "turn/start" => {
                                turn_id += 1;
                                let id = format!("turn-{turn_id}");
                                let text = params
                                    .pointer("/input/0/text")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_string();
                                turns.lock().unwrap().push(text);
                                let _ = agent_events_tx.send(json!({
                                    "method": "turn/started",
                                    "params": { "threadId": "thread-1", "turn": { "id": id } }
                                }));
                                let _ = agent_events_tx.send(json!({
                                    "method": "turn/completed",
                                    "params": { "threadId": "thread-1", "turn": { "id": id, "status": "completed" } }
                                }));
                                Ok(json!({ "turn": { "id": format!("turn-{turn_id}") } }))
                            }
                            _ => Ok(json!({})),
                        };
                        let _ = reply.send(out);
                    }
                    AgentCommand::Web { path, reply, .. } => {
                        let answer = match path.strip_prefix("/api/airgapped?thread=") {
                            Some(thread) => json!({ "thread": thread, "level": "off" }),
                            None => json!({}),
                        };
                        let _ = reply.send(Ok(answer));
                    }
                    AgentCommand::WebRequest { reply, .. } => {
                        let _ = reply.send(Ok(json!({})));
                    }
                    AgentCommand::MadeFiles { reply, .. } => {
                        let _ = reply.send(Ok(Vec::new()));
                    }
                    _ => {}
                }
            }
        });

        let (gw_tx, mut gw_rx) = mpsc::unbounded_channel();
        let (inbound_tx, inbound_rx) = mpsc::unbounded_channel();
        let (outbound_tx, _outbound_rx) = mpsc::unbounded_channel();
        let mut events = Events::new(api.clone(), dir.clone(), inbound_tx, None);
        let mut hub = Hub::new(HubConfig::new(dir.clone()), agent, Box::new(|| false));
        hub.add_adapter("discord", outbound_tx);

        let gw_dir = dir;
        let gw_task = tokio::spawn(async move {
            let _ = discord_gateway::connect_once(&api, &gw_dir, &gw_tx, 100).await;
        });
        let ev_task = tokio::spawn(async move {
            while let Some((name, data)) = gw_rx.recv().await {
                events.handle(&name, &data).await;
            }
        });
        let hub_task = tokio::spawn(hub.run(inbound_rx, agent_events_rx));
        (gw_task, ev_task, hub_task, agent_task)
    };

    let (gw1, ev1, hub1, ag1) = spawn_instance(api.clone(), dir.clone(), turns_started.clone());
    for _ in 0..500 {
        if turns_started.lock().unwrap().len() >= 1 && GatewayStatus::load(&dir) == Some(GatewayStatus::Connected) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(*turns_started.lock().unwrap(), vec!["already handled before restart".to_string()]);

    // Simulate a bridge process restart while the Gateway session is still resumable.
    gw1.abort();
    ev1.abort();
    hub1.abort();
    ag1.abort();
    let _ = (gw1.await, ev1.await, hub1.await, ag1.await);

    let (gw2, ev2, hub2, ag2) = spawn_instance(api, dir.clone(), turns_started.clone());
    for _ in 0..500 {
        if turns_started.lock().unwrap().iter().any(|t| t == "new after restart") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    gw2.abort();
    ev2.abort();
    hub2.abort();
    ag2.abort();
    let _ = (gw2.await, ev2.await, hub2.await, ag2.await);
    let _ = std::fs::remove_dir_all(&dir);

    let frames = openings.lock().unwrap().clone();
    assert_eq!(frames.len(), 2, "expected IDENTIFY then RESUME: {frames:?}");
    assert_eq!((frames[0]["op"].as_u64(), frames[1]["op"].as_u64()), (Some(2), Some(6)), "{frames:?}");

    let recorded = turns_started.lock().unwrap().clone();
    assert_eq!(
        recorded,
        vec![
            "already handled before restart".to_string(),
            "new after restart".to_string(),
        ],
        "replayed Discord message 1001 started a second turn after bridge restart"
    );
}

#[tokio::test]
async fn stop_ends_the_command_of_the_stopped_turn_only() {
    use ragon_chat::agent::{AgentCommand, AgentHandle, CONNECTED};
    use ragon_chat::hub::{Hub, HubConfig};
    use ragon_web_server::policy::{POLICY_JSON, Policy, PromptSource};
    use std::collections::HashSet;

    struct BridgePrompts(std::path::PathBuf);
    impl PromptSource for BridgePrompts {
        fn composed(&self, _name: &str) -> Result<String, String> {
            Ok("fixture chat prompt".to_string())
        }
        fn new_scratch_folder(&self, _prompt: &str) -> Result<String, String> {
            std::fs::create_dir_all(&self.0).unwrap();
            Ok(self.0.to_string_lossy().into_owned())
        }
        fn scratch_folder_of(&self, _thread_id: &str) -> Option<String> {
            Some(self.0.to_string_lossy().into_owned())
        }
        fn airgapped_on(&self, _thread_id: Option<&str>) -> bool {
            false
        }
        fn is_bridge(&self) -> bool {
            true
        }
    }

    let (_stand, api) = stand_in(default_answer()).await;
    let dir = scratch("stop-turn-terminals");
    let cwd = dir.join("ask");
    std::fs::create_dir_all(&cwd).unwrap();
    let cwd_str = cwd.to_string_lossy().into_owned();

    let live_terminals: Arc<Mutex<Vec<(String, String, String)>>> = Arc::default();
    let terminals = live_terminals.clone();
    let (agent, mut commands) = AgentHandle::channel();
    let (events_tx, mut events_rx) = mpsc::unbounded_channel();
    let prompts = BridgePrompts(cwd);
    let policy = Policy::parse(POLICY_JSON).unwrap();

    tokio::spawn(async move {
        let mut pending = HashSet::new();
        let mut next_id = 1u64;
        let mut turn_num = 0u32;
        while let Some(command) = commands.recv().await {
            match command {
                AgentCommand::Request { method, params, reply, .. } => {
                    let id = next_id;
                    next_id += 1;
                    if let Err(err) = policy.vet_outgoing(&json!({ "id": id, "method": &method, "params": &params }), &mut pending, &prompts) {
                        let _ = reply.send(Err(err));
                        continue;
                    }
                    let answer = match method.as_str() {
                        "thread/start" => Ok(json!({ "thread": { "id": "thread-1" } })),
                        "thread/name/set" => Ok(json!({})),
                        "turn/start" => {
                            turn_num += 1;
                            let turn_id = format!("turn-{turn_num}");
                            let item_id = format!("item-{turn_num}");
                            let proc_id = format!("{}", 100 + turn_num);
                            let cmd = if turn_num == 1 { "sleep 300 &" } else { "sleep 600" };
                            terminals.lock().unwrap().push((item_id.clone(), proc_id.clone(), cmd.to_string()));
                            let _ = events_tx.send(json!({
                                "method": "turn/started",
                                "params": { "threadId": "thread-1", "turn": { "id": turn_id } }
                            }));
                            let _ = events_tx.send(json!({
                                "method": "item/started",
                                "params": {
                                    "threadId": "thread-1",
                                    "turnId": turn_id,
                                    "startedAtMs": 1000 * u64::from(turn_num),
                                    "item": {
                                        "type": "commandExecution",
                                        "id": item_id,
                                        "command": cmd,
                                        "cwd": cwd_str,
                                        "processId": proc_id,
                                        "status": "inProgress",
                                        "commandActions": []
                                    }
                                }
                            }));
                            if turn_num == 1 {
                                let _ = events_tx.send(json!({
                                    "method": "turn/completed",
                                    "params": { "threadId": "thread-1", "turn": { "id": "turn-1", "status": "completed" } }
                                }));
                            }
                            Ok(json!({ "turn": { "id": format!("turn-{turn_num}") } }))
                        }
                        "turn/interrupt" => {
                            let turn_id = params.get("turnId").and_then(Value::as_str).unwrap_or("turn-2").to_string();
                            let _ = events_tx.send(json!({
                                "method": "turn/completed",
                                "params": { "threadId": "thread-1", "turn": { "id": turn_id, "status": "interrupted" } }
                            }));
                            Ok(json!({}))
                        }
                        "thread/backgroundTerminals/list" => {
                            let data: Vec<Value> = terminals
                                .lock()
                                .unwrap()
                                .iter()
                                .map(|(item_id, process_id, command)| {
                                    json!({
                                        "itemId": item_id,
                                        "processId": process_id,
                                        "command": command,
                                        "cwd": cwd_str,
                                        "osPid": null,
                                        "cpuPercent": null,
                                        "rssKb": null
                                    })
                                })
                                .collect();
                            Ok(json!({ "data": data, "nextCursor": null }))
                        }
                        "thread/backgroundTerminals/terminate" | "command/exec/terminate" => {
                            let target = params.get("processId").and_then(Value::as_str).unwrap_or_default();
                            let mut guard = terminals.lock().unwrap();
                            let before = guard.len();
                            guard.retain(|(_, pid, _)| pid != target);
                            Ok(json!({ "terminated": guard.len() != before }))
                        }
                        "thread/backgroundTerminals/clean" => {
                            terminals.lock().unwrap().clear();
                            Ok(json!({}))
                        }
                        _ => Ok(json!({})),
                    };
                    let _ = reply.send(answer);
                }
                AgentCommand::Web { path, reply, .. } => {
                    let answer = match path.strip_prefix("/api/airgapped?thread=") {
                        Some(thread) => json!({ "thread": thread, "level": "off" }),
                        None => json!({}),
                    };
                    let _ = reply.send(Ok(answer));
                }
                AgentCommand::WebRequest { reply, .. } => {
                    let _ = reply.send(Ok(json!({})));
                }
                AgentCommand::MadeFiles { reply, .. } => {
                    let _ = reply.send(Ok(Vec::new()));
                }
                _ => {}
            }
        }
    });

    let (inbound_tx, mut inbound_rx) = mpsc::unbounded_channel();
    let (outbound_tx, _outbound_rx) = mpsc::unbounded_channel();
    let mut events = Events::new(api, dir.clone(), inbound_tx, None);
    let mut hub = Hub::new(HubConfig::new(dir.clone()), agent, Box::new(|| false));
    hub.add_adapter("discord", outbound_tx);
    hub.on_event(json!({ "method": CONNECTED, "params": { "link": "own" } })).await;

    // Turn 1 starts a background terminal ("101") and completes with it still running.
    let mut first = dm("111", "222", "start background server");
    first["id"] = json!("101");
    events.handle("MESSAGE_CREATE", &first).await;
    while let Ok(msg) = inbound_rx.try_recv() {
        hub.on_inbound(msg).await;
    }
    while let Ok(ev) = events_rx.try_recv() {
        hub.on_event(ev).await;
    }

    // Turn 2 starts a long shell command ("102") that is still running when /stop arrives.
    let mut second = dm("111", "222", "sleep 600");
    second["id"] = json!("102");
    events.handle("MESSAGE_CREATE", &second).await;
    while let Ok(msg) = inbound_rx.try_recv() {
        hub.on_inbound(msg).await;
    }
    while let Ok(ev) = events_rx.try_recv() {
        hub.on_event(ev).await;
    }
    assert_eq!(
        live_terminals.lock().unwrap().iter().map(|(_, pid, _)| pid.as_str()).collect::<Vec<_>>(),
        vec!["101", "102"]
    );

    let mut stop = dm("111", "222", "/stop");
    stop["id"] = json!("103");
    events.handle("MESSAGE_CREATE", &stop).await;
    while let Ok(msg) = inbound_rx.try_recv() {
        hub.on_inbound(msg).await;
    }
    for _ in 0..20 {
        while let Ok(ev) = events_rx.try_recv() {
            hub.on_event(ev).await;
        }
        if live_terminals.lock().unwrap().iter().map(|(_, pid, _)| pid.as_str()).collect::<Vec<_>>() == ["101"] {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let remaining: Vec<String> = live_terminals.lock().unwrap().iter().map(|(_, pid, _)| pid.clone()).collect();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        remaining,
        vec!["101".to_string()],
        "expected /stop to terminate turn-2's command (102) while leaving turn-1's terminal (101) alive"
    );
}

/// #6375: a part of a final answer that Discord refused is said to the chat.
#[tokio::test]
async fn a_refused_part_of_a_final_answer_is_reported_to_the_chat() {
    let refusing: Answer = Arc::new(|call, index| {
        if call == "POST /channels/222/messages" && index == 0 {
            (StatusCode::INTERNAL_SERVER_ERROR, json!({ "message": "500: Internal Server Error" }))
        } else {
            (StatusCode::OK, json!({ "id": "900" }))
        }
    });
    let (stand, api) = stand_in(refusing).await;
    let long = "A sentence of the answer. ".repeat(200);
    Renderer::new(api, "123").render(Outbound::Message { chat: "discord:222".into(), markdown: long }).await;
    let sent = stand.bodies("POST /channels/222/messages");
    assert_eq!(sent.last().unwrap()["content"], "Part of the answer above could not be delivered. Ask for it again.", "{} messages", sent.len());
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
async fn a_refused_service_key_is_not_a_wrong_discord_code() {
    use std::sync::atomic::Ordering;
    let (_stand, api) = stand_in(default_answer()).await;
    let (dir, status, hits) = switched_primary(&scratch("refused-key")).await;
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut events = Events::new(api, dir.clone(), tx, None);
    for code in [401, 403] {
        status.store(code, Ordering::SeqCst);
        for _ in 0..5 {
            events.handle("MESSAGE_CREATE", &dm("777", "888", "/pair ABC234")).await;
        }
    }
    assert!(ragon_chat::bindings::Bindings::load(&dir).get("discord", "777").is_none());
    status.store(200, Ordering::SeqCst);
    events.handle("MESSAGE_CREATE", &dm("777", "888", "/pair ABC234")).await;
    assert_eq!(hits.load(Ordering::SeqCst), 11, "ten refusals are not counted");
    assert!(ragon_chat::bindings::Bindings::load(&dir).get("discord", "777").is_some());
}

#[tokio::test]
async fn ten_wrong_codes_lock_discord_pairing() {
    use std::sync::atomic::Ordering;
    let (_stand, api) = stand_in(default_answer()).await;
    let (dir, status, hits) = switched_primary(&scratch("wrong-codes")).await;
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut events = Events::new(api, dir.clone(), tx, None);
    status.store(400, Ordering::SeqCst);
    for _ in 0..10 {
        events.handle("MESSAGE_CREATE", &dm("777", "888", "/pair ABC234")).await;
    }
    status.store(200, Ordering::SeqCst);
    events.handle("MESSAGE_CREATE", &dm("777", "888", "/pair ABC234")).await;
    assert_eq!(hits.load(Ordering::SeqCst), 10, "the eleventh code is not tried");
    assert!(ragon_chat::bindings::Bindings::load(&dir).get("discord", "777").is_none());
}
