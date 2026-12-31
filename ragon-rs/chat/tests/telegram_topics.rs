//! An answer in a Telegram group with topics appears in the topic of its question, whatever is
//! tagged afterwards (#1181). The whole way as the bridge runs it: a stand-in Bot API on loopback,
//! the started adapter (poller and renderer), the hub and a stand-in agent.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::routing::post;
use ragon_chat::agent::AgentCommand;
use ragon_chat::agent::AgentHandle;
use ragon_chat::agent::CONNECTED;
use ragon_chat::groups::Change;
use ragon_chat::groups::Folder;
use ragon_chat::groups::Groups;
use ragon_chat::hub::Hub;
use ragon_chat::hub::HubConfig;
use ragon_chat::hub::Inbound;
use ragon_chat::store::TelegramConfig;
use ragon_chat::telegram::Options;
use ragon_chat::telegram::TelegramApi;
use ragon_chat::telegram::start;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

const GROUP: i64 = -1001234;
const ADA: i64 = 222;
const BEN: i64 = 333;
/// Neither the owner nor a named member.
const STRANGER: i64 = 999;
const BOT: &str = "@my_ragon_bot";

#[derive(Clone, Default)]
struct BotApi {
    updates: Arc<Mutex<Vec<Value>>>,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
}

async fn bot_api(State(api): State<BotApi>, axum::extract::Path((_, method)): axum::extract::Path<(String, String)>, Json(body): Json<Value>) -> Json<Value> {
    let result = match method.as_str() {
        "getMe" => json!({ "id": 1, "is_bot": true, "username": "my_ragon_bot" }),
        "getUpdates" => {
            tokio::time::sleep(Duration::from_millis(5)).await;
            let from = body["offset"].as_i64().unwrap_or_default();
            json!(api.updates.lock().unwrap().iter().filter(|update| update["update_id"].as_i64().unwrap() >= from).cloned().collect::<Vec<_>>())
        }
        "sendMessage" => json!({ "message_id": 900 }),
        _ => json!(true),
    };
    if method != "getUpdates" {
        api.calls.lock().unwrap().push((method, body));
    }
    Json(json!({ "ok": true, "result": result }))
}

type Requests = Arc<Mutex<Vec<(String, Value)>>>;

/// An agent whose threads are `<name>1`, `<name>2` and whose turns are `<name>-turn1`, and so on.
/// `last` is what `thread/turns/list` reads as the thread's last turn.
fn agent(name: &'static str, last: Arc<Mutex<Value>>) -> (AgentHandle, Requests) {
    let (handle, mut commands) = AgentHandle::channel();
    let requests = Requests::default();
    let log = requests.clone();
    tokio::spawn(async move {
        let (mut threads, mut turns) = (0, 0);
        while let Some(command) = commands.recv().await {
            match command {
                AgentCommand::Request { method, params, reply, .. } => {
                    let result = match method.as_str() {
                        "thread/start" => {
                            threads += 1;
                            json!({ "thread": { "id": format!("{name}{threads}") } })
                        }
                        "turn/start" => {
                            turns += 1;
                            json!({ "turn": { "id": format!("{name}-turn{turns}"), "status": "inProgress", "items": [] } })
                        }
                        "thread/turns/list" => json!({ "data": [last.lock().unwrap().clone()] }),
                        _ => json!({}),
                    };
                    log.lock().unwrap().push((method, params));
                    let _ = reply.send(Ok(result));
                }
                AgentCommand::Web { path, reply, .. } => {
                    let thread = path.strip_prefix("/api/airgapped?thread=").unwrap_or_default();
                    let _ = reply.send(Ok(json!({ "thread": thread, "level": "off" })));
                }
                _ => {}
            }
        }
    });
    (handle, requests)
}

/// The bridge, with the group allowed and Ada and Ben its named members.
struct Bridge {
    api: BotApi,
    hub: Hub,
    inbound: mpsc::UnboundedReceiver<Inbound>,
    member: Requests,
    last_turn: Arc<Mutex<Value>>,
    dir: PathBuf,
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-chat-topics-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    TelegramConfig::new("123456:SECRET-token".to_string()).save(&dir).unwrap();
    let chat = format!("telegram:{GROUP}");
    assert!(Groups::apply(&dir, &Change::Allow { chat: &chat, name: "Project" }).unwrap());
    for user in [ADA, BEN] {
        assert!(Groups::apply(&dir, &Change::AddMember { chat: &chat, user: &user.to_string() }).unwrap());
    }
    dir
}

impl Bridge {
    /// Starts it on what an earlier one left in `dir`. With `strangers`, whoever is no member may
    /// ask too, on the answers-only link.
    async fn start(dir: &Path, strangers: bool) -> Bridge {
        let api = BotApi::default();
        let app = Router::new().route("/{bot}/{method}", post(bot_api)).with_state(api.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (to_hub, inbound) = mpsc::unbounded_channel();
        let (to_chat, shown) = mpsc::unbounded_channel();
        let options = Options { groups: true, ..Options::default() };
        start(TelegramApi::new(&root, "123456:SECRET-token"), dir.to_path_buf(), to_hub, shown, options, Arc::new(|| false)).await.unwrap();
        let last_turn = Arc::new(Mutex::new(Value::Null));
        let (link, member) = agent("member", last_turn.clone());
        let mut config = HubConfig::new(dir.to_path_buf());
        config.messenger_groups = true;
        let mut hub = Hub::new(config, link, Box::new(|| false));
        if strangers {
            hub = hub.with_answers_link(agent("stranger", Arc::default()).0);
        }
        hub.add_adapter("telegram", to_chat);
        Bridge { api, hub, inbound, member, last_turn, dir: dir.to_path_buf() }
    }

    async fn new(tag: &str) -> Bridge {
        Bridge::start(&scratch(tag), false).await
    }

    /// `user` writes `text` in `topic` (None: a group without topics, or its General topic), and
    /// the hub takes it.
    async fn write(&mut self, user: i64, text: &str, topic: Option<i64>) {
        let length = if text.starts_with(BOT) { BOT.len() } else { 0 };
        let mut message = json!({ "message_id": 5, "from": { "id": user, "is_bot": false }, "chat": { "id": GROUP, "type": "supergroup" }, "text": text,
            "entities": [{ "type": "mention", "offset": 0, "length": length }] });
        if let Some(topic) = topic {
            message["is_topic_message"] = json!(true);
            message["message_thread_id"] = json!(topic);
        }
        self.update(json!({ "message": message })).await;
    }

    async fn tag(&mut self, user: i64, question: &str, topic: Option<i64>) {
        self.write(user, &format!("{BOT} {question}"), topic).await;
    }

    async fn update(&mut self, mut update: Value) {
        {
            let mut updates = self.api.updates.lock().unwrap();
            update["update_id"] = json!(updates.len() + 1);
            updates.push(update);
        }
        let taken = tokio::time::timeout(Duration::from_secs(10), self.inbound.recv()).await.expect("the poller hands it on").unwrap();
        self.hub.on_inbound(taken).await;
    }

    /// The agent ends the running turn `turn` of `thread` with `answer`.
    async fn answer(&mut self, thread: &str, turn: &str, answer: &str) {
        self.hub.on_event(json!({ "method": "item/completed", "params": { "threadId": thread, "turnId": turn, "item": message(answer) } })).await;
        self.hub.on_event(json!({ "method": "turn/completed", "params": { "threadId": thread, "turn": { "id": turn, "status": "completed", "items": [] } } })).await;
    }

    /// The topic each message with `text` in it was sent to, once there is one.
    async fn topics_of(&self, text: &str) -> Vec<Option<i64>> {
        for _ in 0..500 {
            let sent: Vec<Option<i64>> = self.sent().iter().filter(|body| body["text"].as_str().unwrap_or_default().contains(text)).map(|body| body["message_thread_id"].as_i64()).collect();
            if !sent.is_empty() {
                return sent;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{text:?} was never sent: {:?}", self.sent());
    }

    fn sent(&self) -> Vec<Value> {
        self.api.calls.lock().unwrap().iter().filter(|(method, _)| method == "sendMessage").map(|(_, body)| body.clone()).collect()
    }

    /// What the members' agent was asked, in order.
    fn questions(&self) -> Vec<String> {
        self.member.lock().unwrap().iter().filter(|(method, _)| method == "turn/start").map(|(_, params)| params["input"][0]["text"].as_str().unwrap().to_string()).collect()
    }
}

fn message(text: &str) -> Value {
    json!({ "type": "agentMessage", "id": "a", "text": text, "phase": "final_answer" })
}

#[tokio::test]
async fn two_members_in_two_topics_are_each_answered_in_their_own() {
    let mut bridge = Bridge::new("two").await;
    bridge.tag(ADA, "what is rust", Some(41)).await;
    bridge.tag(BEN, "what is cargo", Some(42)).await;
    assert_eq!(bridge.topics_of("Noted: this goes in").await, [Some(42)]);
    bridge.answer("member1", "member-turn1", "A language.").await;
    assert_eq!(bridge.topics_of("A language.").await, [Some(41)]);
    assert_eq!(bridge.questions(), ["Member 1: what is rust", "Member 2: what is cargo"]);
    bridge.answer("member1", "member-turn2", "A build tool.").await;
    assert_eq!(bridge.topics_of("A build tool.").await, [Some(42)]);
}

#[tokio::test]
async fn a_queued_question_is_answered_in_its_own_topic_after_a_tag_in_a_third() {
    let mut bridge = Bridge::new("queued").await;
    bridge.tag(ADA, "what is rust", Some(41)).await;
    bridge.tag(BEN, "what is cargo", Some(42)).await;
    bridge.answer("member1", "member-turn1", "A language.").await;
    bridge.tag(ADA, "what is clippy", Some(43)).await;
    bridge.answer("member1", "member-turn2", "A build tool.").await;
    assert_eq!(bridge.topics_of("A build tool.").await, [Some(42)]);
    bridge.answer("member1", "member-turn3", "A linter.").await;
    assert_eq!(bridge.topics_of("A linter.").await, [Some(43)]);
}

#[tokio::test]
async fn a_tag_by_a_person_who_may_not_ask_moves_no_answer() {
    let mut bridge = Bridge::new("stranger").await;
    bridge.tag(ADA, "what is rust", Some(41)).await;
    bridge.tag(STRANGER, "me too", Some(42)).await;
    bridge.answer("member1", "member-turn1", "A language.").await;
    assert_eq!(bridge.topics_of("A language.").await, [Some(41)]);
}

#[tokio::test]
async fn strangers_and_a_member_asking_at_once_are_each_answered_in_their_own_topic() {
    let mut bridge = Bridge::start(&scratch("at-once"), true).await;
    bridge.tag(STRANGER, "who are you", Some(41)).await;
    bridge.tag(ADA, "what is rust", Some(42)).await;
    bridge.tag(STRANGER, "where are you", None).await;
    bridge.answer("stranger1", "stranger-turn1", "I am Ragon.").await;
    bridge.answer("member1", "member-turn1", "A language.").await;
    bridge.answer("stranger2", "stranger-turn2", "On a node.").await;
    assert_eq!(bridge.topics_of("I am Ragon.").await, [Some(41)]);
    assert_eq!(bridge.topics_of("A language.").await, [Some(42)]);
    assert_eq!(bridge.topics_of("On a node.").await, [None]);
}

#[tokio::test]
async fn a_question_in_the_general_topic_is_answered_there() {
    let mut bridge = Bridge::new("general").await;
    bridge.tag(ADA, "what is rust", None).await;
    bridge.tag(BEN, "what is cargo", Some(42)).await;
    bridge.answer("member1", "member-turn1", "A language.").await;
    assert_eq!(bridge.topics_of("A language.").await, [None]);
}

#[tokio::test]
async fn a_group_without_topics_is_answered_as_before() {
    let mut bridge = Bridge::new("none").await;
    bridge.tag(ADA, "what is rust", None).await;
    bridge.tag(BEN, "what is cargo", None).await;
    bridge.answer("member1", "member-turn1", "A language.").await;
    bridge.answer("member1", "member-turn2", "A build tool.").await;
    bridge.topics_of("A build tool.").await;
    assert!(bridge.sent().iter().all(|body| body["chat_id"] == GROUP && body.get("message_thread_id").is_none()), "{:?}", bridge.sent());
}

/// `ragon web` restarted: the answer ended while its connection was away.
#[tokio::test]
async fn an_answer_read_back_after_a_lost_connection_goes_to_its_topic() {
    let mut bridge = Bridge::new("connection").await;
    bridge.tag(ADA, "what is rust", Some(41)).await;
    bridge.tag(BEN, "what is cargo", Some(42)).await;
    *bridge.last_turn.lock().unwrap() = json!({ "id": "member-turn1", "status": "completed", "items": [message("A language.")] });
    bridge.hub.on_event(json!({ "method": CONNECTED })).await;
    assert_eq!(bridge.topics_of("A language.").await, [Some(41)]);
}

/// The bridge itself restarted while the agent worked on. A tag in another topic would steer that
/// turn, and take its answer with it.
#[tokio::test]
async fn an_answer_owed_when_the_bridge_restarts_goes_to_its_topic() {
    let mut before = Bridge::new("restart").await;
    before.tag(ADA, "what is rust", Some(41)).await;
    let dir = before.dir.clone();
    drop(before);
    let mut bridge = Bridge::start(&dir, false).await;
    *bridge.last_turn.lock().unwrap() = json!({ "id": "member-turn1", "status": "inProgress", "items": [] });
    bridge.hub.on_event(json!({ "method": CONNECTED })).await;
    bridge.tag(BEN, "what is cargo", Some(42)).await;
    assert!(bridge.questions().is_empty(), "it waits for the answer that is owed");
    bridge.answer("member1", "member-turn1", "A language.").await;
    assert_eq!(bridge.topics_of("A language.").await, [Some(41)]);
    assert_eq!(bridge.questions(), ["Member 2: what is cargo"]);
    // Nothing is owed twice.
    bridge.answer("member1", "member-turn1", "A build tool.").await;
    assert_eq!(bridge.topics_of("A build tool.").await, [Some(42)]);
    drop(bridge);
    let mut again = Bridge::start(&dir, false).await;
    *again.last_turn.lock().unwrap() = json!({ "id": "member-turn1", "status": "completed", "items": [message("A build tool.")] });
    again.hub.on_event(json!({ "method": CONNECTED })).await;
    again.tag(ADA, "/night add x", Some(43)).await;
    assert_eq!(again.topics_of("This group has no folder").await, [Some(43)]);
    assert_eq!(again.sent().len(), 1, "{:?}", again.sent());
}

#[tokio::test]
async fn an_owed_answer_that_cannot_be_read_back_is_said_in_its_topic_and_holds_nobody_up() {
    let mut before = Bridge::new("unread").await;
    before.tag(ADA, "what is rust", Some(41)).await;
    let dir = before.dir.clone();
    drop(before);
    let mut bridge = Bridge::start(&dir, false).await;
    // The thread's last turn is another one: its text is no answer to this question.
    *bridge.last_turn.lock().unwrap() = json!({ "id": "somebody-elses", "status": "completed", "items": [message("Something else.")] });
    bridge.hub.on_event(json!({ "method": CONNECTED })).await;
    assert_eq!(bridge.topics_of("That answer was cut off; ask again.").await, [Some(41)]);
    bridge.tag(BEN, "what is cargo", Some(42)).await;
    assert_eq!(bridge.questions(), ["Member 2: what is cargo"]);
    assert!(bridge.sent().iter().all(|body| !body["text"].as_str().unwrap().contains("Something else.")), "{:?}", bridge.sent());
}

/// What the bridge says about a message or a request goes where that was, and a request keeps its
/// topic: a button is pressed there, and its refusal is said there.
#[tokio::test]
async fn an_approval_is_asked_in_the_topic_of_its_task() {
    let mut bridge = Bridge::new("approval").await;
    let path = bridge.dir.join("work");
    std::fs::create_dir_all(&path).unwrap();
    let folder = Folder { repo: "fixture/work".to_string(), path: path.display().to_string() };
    assert!(Groups::apply(&bridge.dir, &Change::SetFolder { chat: &format!("telegram:{GROUP}"), folder: &folder }).unwrap());
    bridge.tag(ADA, "build it", Some(41)).await;
    bridge.tag(BEN, "and test it", Some(42)).await;
    let ask = json!({ "threadId": "member1", "turnId": "member-turn1", "itemId": "c", "command": "make", "cwd": folder.path });
    bridge.hub.on_event(json!({ "id": 7, "method": "item/commandExecution/requestApproval", "params": ask })).await;
    assert_eq!(bridge.topics_of("wants to run").await, [Some(41)]);
    let data = bridge.sent().into_iter().find_map(|body| body.pointer("/reply_markup/inline_keyboard/0/0/callback_data")?.as_str().map(str::to_string)).unwrap();
    let press = json!({ "id": "cb", "from": { "id": STRANGER, "is_bot": false }, "data": data,
        "message": { "message_id": 900, "chat": { "id": GROUP, "type": "supergroup" }, "is_topic_message": true, "message_thread_id": 41 } });
    bridge.update(json!({ "callback_query": press })).await;
    assert_eq!(bridge.topics_of("Only the owner or a named member of this group can approve").await, [Some(41)]);
    // `/stop` in a third topic stops the group's turn; what it wrote is kept where it was asked.
    bridge.write(ADA, "/stop", Some(43)).await;
    assert!(bridge.member.lock().unwrap().iter().any(|(method, _)| method == "turn/interrupt"));
}
