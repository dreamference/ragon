//! The WeCom team bot against a stand-in intelligent-bot server (an axum WebSocket server on
//! loopback) and the real hub with a scripted agent: never Tencent. KW10's acceptance: the stand-in
//! test passes, a group message that tags the bot is answered, and an approval from a member the
//! owner has not named is refused. GR8 (MESSENGER_GROUPS): a group is the hub's group model
//! (`groups.json`); only a tagged message reaches the hub, with the sender's `userid`.
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::Message;
use axum::extract::ws::WebSocket;
use axum::extract::ws::WebSocketUpgrade;
use axum::response::Response;
use axum::routing::get;
use futures::SinkExt;
use futures::StreamExt;
use ragon_chat::agent::AgentCommand;
use ragon_chat::agent::AgentHandle;
use ragon_chat::bindings::Binding;
use ragon_chat::bindings::Bindings;
use ragon_chat::groups::Change;
use ragon_chat::groups::Groups;
use ragon_chat::hub::Hub;
use ragon_chat::hub::HubConfig;
use ragon_chat::hub::Outbound;
use ragon_chat::store::WecomConfig;
use ragon_chat::store::WecomState;
use ragon_chat::wecom;
use ragon_chat::wecom::Lang;
use ragon_chat::wecom::SetupIo;
use ragon_chat::wecom::SetupResult;
use ragon_chat::wecom::Timing;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

const BOT: &str = "aibot-1";
const SECRET: &str = "wecom-SECRET-value";
const OWNER: &str = "owner";
const NAMED: &str = "member2";
const STRANGER: &str = "visitor";
const GROUP: &str = "group-1";
const GROUP_KEY: &str = "wecom:~group-1";

/// The stand-in server: every frame recorded with its time, one live connection at a time per bot.
#[derive(Clone, Default)]
struct Stand {
    received: Arc<Mutex<Vec<(Instant, Value)>>>,
    /// The live connection's way to push a frame to the client (or close it).
    live: Arc<Mutex<Option<mpsc::UnboundedSender<Option<Value>>>>>,
    subscribed: Arc<Mutex<u32>>,
    closed: Arc<Mutex<u32>>,
    /// The secret the server accepts.
    secret: Arc<Mutex<String>>,
}

impl Stand {
    fn frames(&self, cmd: &str) -> Vec<Value> {
        self.received.lock().unwrap().iter().filter(|(_, f)| f["cmd"] == cmd).map(|(_, f)| f.clone()).collect()
    }
    fn responses(&self) -> Vec<Value> {
        self.frames("aibot_respond_msg")
    }
    /// The finished frames' texts, in order.
    fn texts(&self) -> Vec<String> {
        self.responses().iter().filter(|f| f["body"]["stream"]["finish"] == true).map(|f| f["body"]["stream"]["content"].as_str().unwrap_or_default().to_string()).collect()
    }
    fn subscriptions(&self) -> u32 {
        *self.subscribed.lock().unwrap()
    }
    /// Sends a frame to the connected client.
    fn push(&self, frame: Value) {
        let live = self.live.lock().unwrap();
        live.as_ref().expect("a client is connected").send(Some(frame)).unwrap();
    }
    /// Closes the live connection from the server's side.
    fn drop_connection(&self) {
        if let Some(live) = self.live.lock().unwrap().as_ref() {
            let _ = live.send(None);
        }
    }
}

async fn upgrade(State(stand): State<Stand>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| connection(stand, socket))
}

async fn connection(stand: Stand, mut socket: WebSocket) {
    let (push_tx, mut push_rx) = mpsc::unbounded_channel::<Option<Value>>();
    let mut mine = false;
    loop {
        tokio::select! {
            incoming = socket.recv() => {
                let Some(Ok(Message::Text(text))) = incoming else { break };
                let frame: Value = serde_json::from_str(&text).unwrap_or_default();
                stand.received.lock().unwrap().push((Instant::now(), frame.clone()));
                let req_id = frame["headers"]["req_id"].clone();
                let answer = match frame["cmd"].as_str() {
                    Some("aibot_subscribe") => {
                        let ok = frame["body"]["bot_id"] == BOT && frame["body"]["secret"].as_str() == Some(stand.secret.lock().unwrap().as_str());
                        if ok {
                            // A second connection with the same bot takes the first over.
                            if let Some(old) = stand.live.lock().unwrap().replace(push_tx.clone()) {
                                let _ = old.send(Some(json!({ "cmd": "aibot_event_callback", "headers": { "req_id": "k" }, "body": { "event": { "eventtype": "disconnected_event" } } })));
                                let _ = old.send(None);
                            }
                            mine = true;
                            *stand.subscribed.lock().unwrap() += 1;
                        }
                        Some(json!({ "headers": { "req_id": req_id }, "errcode": if ok { 0 } else { 40001 }, "errmsg": if ok { "ok" } else { "invalid secret" } }))
                    }
                    Some("ping") => Some(json!({ "headers": { "req_id": req_id }, "errcode": 0, "errmsg": "ok" })),
                    _ => None,
                };
                if let Some(answer) = answer {
                    if socket.send(Message::text(answer.to_string())).await.is_err() {
                        break;
                    }
                }
            }
            pushed = push_rx.recv() => match pushed {
                Some(Some(frame)) => {
                    if socket.send(Message::text(frame.to_string())).await.is_err() {
                        break;
                    }
                }
                _ => break,
            },
        }
    }
    let _ = mine;
    *stand.closed.lock().unwrap() += 1;
    let _ = socket.close().await;
}

async fn serve(stand: &Stand) -> String {
    let app = Router::new().route("/", get(upgrade)).with_state(stand.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    url
}

fn scratch(tag: &str) -> tempfile::TempDir {
    tempfile::Builder::new().prefix(tag).tempdir().unwrap()
}

fn config() -> WecomConfig {
    WecomConfig { bot_id: BOT.into(), secret: SECRET.into(), bot_name: "Ragon".into(), consented: 1_700_000_000, users: vec![OWNER.into(), NAMED.into()] }
}

fn stand_secret(stand: &Stand) {
    *stand.secret.lock().unwrap() = SECRET.to_string();
}

fn fast() -> Timing {
    Timing { heartbeat: Duration::from_millis(100), draft_every: Duration::from_millis(10), end_grace: Duration::from_millis(300), refusal_every: Duration::from_secs(30), rate_limit: 30, rate_window: Duration::from_secs(60), backoff_start: Duration::from_millis(20) }
}

/// A message callback as the service sends it.
fn callback(req_id: &str, msgid: &str, from: &str, group: Option<&str>, text: &str) -> Value {
    let mut body = json!({ "msgid": msgid, "aibotid": BOT, "chattype": if group.is_some() { "group" } else { "single" }, "from": { "userid": from }, "msgtype": "text", "text": { "content": text } });
    if let Some(group) = group {
        body["chatid"] = json!(group);
    }
    json!({ "cmd": "aibot_msg_callback", "headers": { "req_id": req_id }, "body": body })
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(250)).await;
}

/// Waits until `check` holds, up to five seconds.
async fn until(what: &str, mut check: impl FnMut() -> bool) {
    for _ in 0..100 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("never happened: {what}");
}

/// Waits until `check` holds with no short wall-clock race: the work is ordered (every earlier
/// message is handled before the one waited for), so a loaded machine only makes it slower. The
/// two minutes are a guard against a hang, not a timing the test depends on.
async fn until_ordered(what: &str, mut check: impl FnMut() -> bool) {
    for _ in 0..2400 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("never happened (ordered work, hang guard of two minutes): {what}");
}

fn event(method: &str, params: Value) -> Value {
    json!({ "method": method, "params": params })
}

// ---------------------------------------------------------------------------------- the rig

type Script2 = Arc<dyn Fn(&str, &Value) -> Result<Value, String> + Send + Sync>;

struct Rig {
    _root: tempfile::TempDir,
    stand: Stand,
    dir: std::path::PathBuf,
    events: mpsc::UnboundedSender<Value>,
    out: mpsc::UnboundedSender<Outbound>,
    agent_log: Arc<Mutex<Vec<(String, Value)>>>,
    responses: Arc<Mutex<Vec<(Value, Value)>>>,
    answers_log: Arc<Mutex<Vec<(String, Value)>>>,
}

impl Rig {
    fn turn_starts(&self) -> Vec<Value> {
        self.agent_log.lock().unwrap().iter().filter(|(m, _)| m == "turn/start").map(|(_, p)| p.clone()).collect()
    }
    fn deliver(&self, frame: Value) {
        self.stand.push(frame);
    }
}

async fn rig(tag: &str, airgapped: bool, timing: Timing, cfg: WecomConfig) -> Rig {
    rig_with_accounts(tag, airgapped, timing, cfg, false).await
}

async fn rig_with_accounts(tag: &str, airgapped: bool, timing: Timing, cfg: WecomConfig, accounts: bool) -> Rig {
    rig_core(tag, airgapped, timing, cfg, accounts, None).await
}

/// A rig whose chat folder sits in a home with a service key and a primary at `gate`, so the handler's
/// own pairing path (`<home>/.ragon/chat`, `home_of`) reaches a stand-in accounts service.
async fn rig_with_primary(tag: &str, gate: &str) -> Rig {
    rig_core(tag, false, fast(), config(), true, Some(gate)).await
}

async fn rig_core(tag: &str, airgapped: bool, timing: Timing, cfg: WecomConfig, accounts: bool, primary: Option<&str>) -> Rig {
    let stand = Stand::default();
    stand_secret(&stand);
    let url = serve(&stand).await;
    let root = scratch(tag);
    let dir = match primary {
        None => root.path().to_path_buf(),
        Some(gate) => {
            let dir = root.path().join(".ragon/chat");
            std::fs::create_dir_all(root.path().join(".config/dreamference")).unwrap();
            std::fs::write(root.path().join(".config/dreamference/service-key"), "test-key").unwrap();
            ragon_chat::bindings::write_primary(&dir, gate, "node", None).unwrap();
            dir
        }
    };
    cfg.save(&dir).unwrap();
    // The owner allowed one group and named one member (`ragon chat wecom group ...`).
    assert!(Groups::apply(&dir, &Change::Allow { chat: GROUP_KEY, name: "Project room" }).unwrap());
    assert!(Groups::apply(&dir, &Change::AddMember { chat: GROUP_KEY, user: NAMED }).unwrap());
    let folder_command = ["folder","set",GROUP,"/w"].map(str::to_owned);
    assert_eq!(ragon_chat::cli::wecom_group(&dir, &folder_command, None), 0);
    let (agent, mut commands) = AgentHandle::channel();
    let agent_log = Arc::new(Mutex::new(Vec::new()));
    let responses = Arc::new(Mutex::new(Vec::new()));
    let script: Script2 = {
        let threads = Arc::new(Mutex::new(0u32));
        Arc::new(move |method, _| match method {
            "thread/start" => {
                let mut n = threads.lock().unwrap();
                *n += 1;
                Ok(json!({ "thread": { "id": format!("th{n}") } }))
            }
            "turn/start" => Ok(json!({ "turn": { "id": "tu1", "status": "inProgress", "items": [] } })),
            _ => Ok(json!({})),
        })
    };
    let (log, resp) = (agent_log.clone(), responses.clone());
    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            match command {
                AgentCommand::Request { method, params, reply } => {
                    log.lock().unwrap().push((method.clone(), params.clone()));
                    let _ = reply.send(script(&method, &params));
                }
                AgentCommand::Respond { id, result } => resp.lock().unwrap().push((id, result)),
                _ => {}
            }
        }
    });
    let mut hub_config = HubConfig::new(dir.clone());
    hub_config.draft_interval = Duration::from_millis(10);
    let (answers, mut requests) = AgentHandle::channel();
    let answers_log = Arc::new(Mutex::new(Vec::new()));
    let record = answers_log.clone();
    tokio::spawn(async move {
        while let Some(AgentCommand::Request { method, params, reply }) = requests.recv().await {
            record.lock().unwrap().push((method.clone(), params));
            let result = match method.as_str() {
                "thread/start" => json!({"thread":{"id":"ask-thread"}}),
                "turn/start" => json!({"turn":{"id":"ask-turn","status":"inProgress","items":[]}}),
                _ => json!({}),
            };
            let _ = reply.send(Ok(result));
        }
    });
    let mut hub = Hub::new(hub_config, agent, Box::new(move || airgapped)).with_answers_link(answers);
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    hub.add_adapter("wecom", out_tx.clone());
    let (_, inbound_rx) = mpsc::unbounded_channel();
    let (hub_in, bounded) = mpsc::channel(64);
    let (events, events_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run_with_input(inbound_rx, events_rx, bounded));
    wecom::start_with(&cfg, &url, dir.clone(), hub_in, out_rx, accounts, None, timing);
    let rig = Rig { _root: root, stand, dir, events, out: out_tx, agent_log, responses, answers_log };
    until("the subscription", || rig.stand.subscriptions() == 1).await;
    rig
}

async fn default_rig(tag: &str) -> Rig {
    rig(tag, false, fast(), config()).await
}

// ---------------------------------------------------------------------------------- the link

#[tokio::test]
async fn the_connection_subscribes_with_the_bot_and_beats() {
    let rig = default_rig("subscribe").await;
    let subscribe = rig.stand.frames("aibot_subscribe");
    assert_eq!((subscribe[0]["body"]["bot_id"].as_str(), subscribe[0]["body"]["secret"].as_str()), (Some(BOT), Some(SECRET)));
    assert!(subscribe[0]["headers"]["req_id"].as_str().is_some_and(|id| !id.is_empty()));
    until("a heartbeat", || rig.stand.frames("ping").len() >= 2).await;
    assert!(rig.stand.frames("ping").iter().all(|p| p["headers"]["req_id"].as_str().is_some_and(|id| !id.is_empty())));
    assert_eq!(WecomState::load(&rig.dir), WecomState::default());
    assert_eq!(wecom::health_line(&rig.dir), None);
}

#[tokio::test]
async fn a_lost_connection_is_reopened_and_what_waited_for_it_is_not_replayed() {
    let rig = default_rig("reconnect").await;
    rig.stand.drop_connection();
    until("a second subscription", || rig.stand.subscriptions() == 2).await;
    rig.deliver(callback("r1", "m1", OWNER, None, "hello again"));
    until("the task", || !rig.turn_starts().is_empty()).await;
}

#[tokio::test]
async fn the_first_connection_says_it_was_taken_over_in_its_status_and_does_not_fight_back() {
    let stand = Stand::default();
    stand_secret(&stand);
    let url = serve(&stand).await;
    let root = scratch("kicked-status");
    let dir = root.path().to_path_buf();
    let cfg = config();
    cfg.save(&dir).unwrap();
    let (hub_in, _inbound_rx) = mpsc::channel(64);
    let (_out_tx, out_rx) = mpsc::unbounded_channel();
    wecom::start_with(&cfg, &url, dir.clone(), hub_in, out_rx, false, None, fast());
    until("the first subscription", || stand.subscriptions() == 1).await;
    // A second machine subscribes with the same bot.
    let (mut other, _) = tokio_tungstenite::connect_async(url.as_str()).await.unwrap();
    other.send(tokio_tungstenite::tungstenite::Message::text(json!({ "cmd": "aibot_subscribe", "headers": { "req_id": "x" }, "body": { "bot_id": BOT, "secret": SECRET } }).to_string())).await.unwrap();
    let answer = other.next().await.unwrap().unwrap();
    assert!(answer.into_text().unwrap().contains("\"errcode\":0"));
    until("the status", || WecomState::load(&dir).kicked).await;
    let line = wecom::health_line(&dir).expect("a status line");
    assert!(line.contains("took this one over"), "{line}");
    // It does not reconnect: the first connection's end is the only one counted, and the second stays the live one.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(stand.subscriptions(), 2, "the first did not subscribe again");
    other.close(None).await.ok();
}

#[tokio::test]
async fn a_refused_secret_stops_the_link_and_says_so_without_the_secret() {
    let stand = Stand::default();
    *stand.secret.lock().unwrap() = "another-secret".to_string();
    let url = serve(&stand).await;
    let root = scratch("refused");
    let dir = root.path().to_path_buf();
    let cfg = config();
    cfg.save(&dir).unwrap();
    let (hub_in, _inbound_rx) = mpsc::channel(64);
    let (_out_tx, out_rx) = mpsc::unbounded_channel();
    wecom::start_with(&cfg, &url, dir.clone(), hub_in, out_rx, false, None, fast());
    until("the status", || WecomState::load(&dir).refused).await;
    let line = wecom::health_line(&dir).unwrap();
    assert!(line.contains("refused") && !line.contains(SECRET), "{line}");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(stand.frames("aibot_subscribe").len(), 1, "no retry loop on a refused secret");
}

#[tokio::test]
async fn turning_wecom_off_closes_the_connection() {
    let rig = default_rig("off").await;
    std::fs::remove_file(WecomConfig::path(&rig.dir)).unwrap();
    until("the connection closed", || *rig.stand.closed.lock().unwrap() >= 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.stand.subscriptions(), 1, "and it is not reopened");
}

#[tokio::test]
async fn an_address_outside_wecoms_name_gets_no_connection_and_no_secret() {
    let root = scratch("evil-url");
    let dir = root.path().to_path_buf();
    let cfg = config();
    cfg.save(&dir).unwrap();
    // A listener that records any connection attempt.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let touched = Arc::new(Mutex::new(false));
    let flag = touched.clone();
    tokio::spawn(async move {
        if listener.accept().await.is_ok() {
            *flag.lock().unwrap() = true;
        }
    });
    for url in [format!("ws://localhost:{port}"), format!("ws://127.0.0.1@evil.example:{port}"), format!("wss://127.0.0.1:{port}")] {
        let (hub_in, _inbound_rx) = mpsc::channel(64);
        let (_out_tx, out_rx) = mpsc::unbounded_channel();
        wecom::start_with(&cfg, &url, dir.clone(), hub_in, out_rx, false, None, fast());
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!*touched.lock().unwrap(), "nothing connected");
}

// ---------------------------------------------------------------------------------- one to one

#[tokio::test]
async fn a_task_gets_its_streamed_answer_back_under_its_own_request() {
    let rig = default_rig("task").await;
    rig.deliver(callback("req-1", "m1", OWNER, None, "What is the weather in Paris today?"));
    until("the agent got the task", || !rig.turn_starts().is_empty()).await;
    assert_eq!(rig.turn_starts()[0]["input"][0]["text"], "What is the weather in Paris today?");
    rig.events.send(event("item/agentMessage/delta", json!({ "threadId": "th1", "turnId": "tu1", "itemId": "a", "delta": "Looking" }))).unwrap();
    until("a draft frame", || rig.stand.responses().iter().any(|f| f["body"]["stream"]["finish"] == false)).await;
    rig.events.send(event("item/completed", json!({ "threadId": "th1", "turnId": "tu1", "item": { "type": "agentMessage", "id": "b", "text": "**18 °C**, sunny.", "phase": "final_answer" } }))).unwrap();
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    until("the answer", || rig.stand.texts().iter().any(|t| t.contains("18 °C"))).await;
    let frames = rig.stand.responses();
    // Every frame answers the callback's request, as a stream with one id, ending with the finished one.
    assert!(frames.iter().all(|f| f["headers"]["req_id"] == "req-1" && f["body"]["msgtype"] == "stream"), "{frames:?}");
    let ids: std::collections::HashSet<_> = frames.iter().map(|f| f["body"]["stream"]["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(ids.len(), 1, "one stream for the turn: {frames:#?}");
    let last = frames.last().unwrap();
    assert_eq!((last["body"]["stream"]["finish"].as_bool(), last["body"]["stream"]["content"].as_str()), (Some(true), Some("**18 °C**, sunny.")));
    assert!(frames.iter().filter(|f| f["body"]["stream"]["finish"] == true).count() == 1);
    // The frames never carry the Secret.
    assert!(!frames.iter().any(|f| f.to_string().contains(SECRET)));
}

#[tokio::test]
async fn a_turn_that_ends_without_an_answer_finishes_its_stream_where_it_stands() {
    let rig = default_rig("no-answer").await;
    rig.deliver(callback("req-1", "m1", OWNER, None, "go"));
    until("task", || !rig.turn_starts().is_empty()).await;
    rig.events.send(event("item/agentMessage/delta", json!({ "threadId": "th1", "turnId": "tu1", "itemId": "a", "delta": "Half an answer" }))).unwrap();
    until("a draft", || rig.stand.responses().iter().any(|f| f["body"]["stream"]["content"] == "Half an answer")).await;
    rig.out.send(Outbound::TurnEnded { chat: format!("wecom:{OWNER}") }).unwrap();
    until("the stream is finished", || rig.stand.texts().iter().any(|t| t == "Half an answer")).await;
    let ids: std::collections::HashSet<_> = rig.stand.responses().iter().map(|f| f["body"]["stream"]["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(ids.len(), 1);
}

#[tokio::test]
async fn a_message_redelivered_is_answered_once() {
    let rig = default_rig("dupe").await;
    rig.deliver(callback("req-1", "same", OWNER, None, "one task"));
    rig.deliver(callback("req-2", "same", OWNER, None, "one task"));
    settle().await;
    assert_eq!(rig.turn_starts().len(), 1);
}

#[tokio::test]
async fn a_member_who_is_not_paired_gets_one_line_and_never_reaches_the_agent() {
    let rig = default_rig("stranger").await;
    rig.deliver(callback("req-1", "m1", STRANGER, None, "do things"));
    until("the line", || rig.stand.texts().iter().any(|t| t == "This chat is not paired with a Ragon user.")).await;
    rig.deliver(callback("req-2", "m2", STRANGER, None, "do more things"));
    rig.deliver(callback("req-3", "m3", STRANGER, None, "yes 1234"));
    settle().await;
    assert_eq!(rig.stand.texts().len(), 1, "one line, then silence: {:?}", rig.stand.texts());
    assert!(rig.turn_starts().is_empty() && rig.responses.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_image_gets_the_text_only_line_and_no_task() {
    let rig = default_rig("image").await;
    let mut image = callback("req-1", "m1", OWNER, None, "");
    image["body"]["msgtype"] = json!("image");
    rig.deliver(image);
    until("the line", || rig.stand.texts().iter().any(|t| t == "Only text messages work in this chat for now.")).await;
    assert!(rig.turn_starts().is_empty());
}

#[tokio::test]
async fn nothing_is_pushed_into_a_chat_that_has_not_written() {
    let rig = default_rig("no-push").await;
    rig.out.send(Outbound::Notice { chat: format!("wecom:{OWNER}"), text: "morning report".into() }).unwrap();
    rig.out.send(Outbound::Notice { chat: format!("wecom:~{GROUP}"), text: "morning report".into() }).unwrap();
    settle().await;
    assert!(rig.stand.responses().is_empty());
    assert!(!ragon_chat::hub::pushable("wecom"));
}

#[tokio::test]
async fn the_air_gap_pauses_the_adapter_and_names_wecom() {
    let rig = rig("airgap", true, fast(), config()).await;
    rig.deliver(callback("req-1", "m1", OWNER, None, "hello"));
    until("the pause line", || rig.stand.texts().iter().any(|t| t.contains("WeCom is paused"))).await;
    assert!(rig.turn_starts().is_empty());
}

#[tokio::test]
async fn a_long_answer_is_split_under_the_limit_in_one_request() {
    let rig = default_rig("split").await;
    rig.deliver(callback("req-1", "m1", OWNER, None, "write a lot"));
    until("task", || !rig.turn_starts().is_empty()).await;
    let long = "word ".repeat(2000);
    rig.events.send(event("item/completed", json!({ "threadId": "th1", "turnId": "tu1", "item": { "type": "agentMessage", "id": "b", "text": long, "phase": "final_answer" } }))).unwrap();
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    until("parts", || rig.stand.texts().len() >= 3).await;
    let parts = rig.stand.texts();
    assert!(parts.iter().all(|p| p.chars().count() <= wecom::MESSAGE_LIMIT), "{:?}", parts.iter().map(|p| p.chars().count()).collect::<Vec<_>>());
    assert_eq!(parts.join(" ").split_whitespace().count(), 2000, "no word is lost or cut in the split");
    assert!(rig.stand.responses().iter().all(|f| f["headers"]["req_id"] == "req-1"));
}

// ---------------------------------------------------------------------------------- approvals

async fn open_approval(rig: &Rig, chat_group: Option<&str>, from: &str, request_id: u64) -> String {
    rig.deliver(callback("req-a", "ma", from, chat_group, if chat_group.is_some() { "@Ragon do something" } else { "do something" }));
    until("the thread", || !rig.turn_starts().is_empty()).await;
    rig.events.send(json!({ "id": request_id, "method": "item/commandExecution/requestApproval", "params": { "threadId": "th1", "command": "rm -rf build", "reason": "clean", "cwd": "/w" } })).unwrap();
    until("the approval text", || rig.stand.texts().iter().any(|t| t.contains("Reply YES or NO (code "))).await;
    let text = rig.stand.texts().into_iter().find(|t| t.contains("Reply YES or NO (code ")).unwrap();
    assert!(text.contains("rm -rf build"), "{text}");
    text.split("(code ").nth(1).unwrap().trim_end_matches(')').to_string()
}

#[tokio::test]
async fn an_approval_is_asked_in_text_and_answered_by_yes_one_to_one() {
    let rig = default_rig("approve").await;
    let code = open_approval(&rig, None, OWNER, 55).await;
    assert_eq!(code.len(), 4);
    rig.deliver(callback("req-b", "mb", OWNER, None, "YES"));
    until("the answer reached the agent", || !rig.responses.lock().unwrap().is_empty()).await;
    let (id, result) = rig.responses.lock().unwrap()[0].clone();
    assert_eq!((id, result["decision"].as_str()), (json!(55), Some("accept")));
    until("the outcome", || rig.stand.texts().iter().any(|t| t == "Approved.")).await;
    assert_eq!(rig.stand.responses().last().unwrap()["headers"]["req_id"], "req-b", "answered under the message that answered it");
}

#[tokio::test]
async fn a_wrong_or_stale_code_answers_nothing() {
    let rig = default_rig("wrong-code").await;
    let code = open_approval(&rig, None, OWNER, 56).await;
    let wrong = if code == "9999" { "1111" } else { "9999" };
    rig.deliver(callback("req-b", "mb", OWNER, None, &format!("yes {wrong}")));
    until("the refusal", || rig.stand.texts().iter().any(|t| t == "Nothing is waiting for your answer.")).await;
    assert!(rig.responses.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_question_with_options_is_answered_by_its_number_and_a_yes_cannot_pick() {
    let rig = default_rig("pick").await;
    rig.deliver(callback("req-1", "m1", OWNER, None, "ask me"));
    until("the thread", || !rig.turn_starts().is_empty()).await;
    let options: Vec<Value> = ["Red", "Blue"].iter().map(|label| json!({ "label": label, "description": "" })).collect();
    rig.events.send(json!({ "id": 70, "method": "item/tool/requestUserInput", "params": { "threadId": "th1", "questions": [{ "id": "q1", "header": "Pick", "question": "Which one?", "options": options }] } })).unwrap();
    until("the question", || rig.stand.texts().iter().any(|t| t.contains("Which one?"))).await;
    rig.deliver(callback("req-2", "m2", OWNER, None, "yes"));
    settle().await;
    assert!(rig.responses.lock().unwrap().is_empty(), "a yes must not choose among three");
    rig.deliver(callback("req-3", "m3", OWNER, None, "2"));
    until("answered", || !rig.responses.lock().unwrap().is_empty()).await;
    assert_eq!(rig.responses.lock().unwrap()[0].1, json!({ "answers": { "q1": { "answers": ["Blue"] } } }));
}

// ---------------------------------------------------------------------------------- groups

fn bind_owner(rig: &Rig) {
    let mut bindings = Bindings::default();
    bindings.bind("wecom", OWNER, Binding { username: "owner".into(), key: "k".into(), chat: format!("wecom:{OWNER}") });
    bindings.save(&rig.dir).unwrap();
}

fn answer(rig: &Rig, text: &str) {
    rig.events.send(event("item/completed", json!({ "threadId": "th1", "turnId": "tu1", "item": { "type": "agentMessage", "id": "b", "text": text, "phase": "final_answer" } }))).unwrap();
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
}

#[tokio::test]
async fn oversized_callback_is_dropped_before_any_turn_or_reply() {
    let rig = default_rig("oversized-callback").await;
    rig.deliver(callback("large", "m1", OWNER, None, &"x".repeat(65_536)));
    until("the link recovered after the oversized frame", || rig.stand.subscriptions() >= 2).await;
    assert!(rig.turn_starts().is_empty());
    assert!(rig.stand.responses().is_empty());
}

#[tokio::test]
async fn named_members_must_mention_this_bot_before_dispatch() {
    let rig = default_rig("mention").await;
    rig.deliver(callback("unmentioned", "m1", NAMED, Some(GROUP), "start a task"));
    rig.deliver(callback("wrong-target", "m2", NAMED, Some(GROUP), "@Elsewhere start a task"));
    rig.deliver(callback("marker", "m3", NAMED, Some(GROUP), "@Ragon /help"));
    until("the tagged command was handled", || rig.stand.responses().iter().any(|f| f["headers"]["req_id"] == "marker")).await;
    assert!(rig.turn_starts().is_empty());
    assert!(rig.stand.responses().iter().all(|f| f["headers"]["req_id"] == "marker"));
}

#[tokio::test]
async fn a_second_callback_cannot_finish_the_first_callbacks_stream() {
    let rig = default_rig("concurrent-callbacks").await;
    rig.deliver(callback("first", "m1", OWNER, None, "start a task"));
    until("the task started", || !rig.turn_starts().is_empty()).await;
    rig.deliver(callback("second", "m2", OWNER, None, "/help"));
    until("the second callback was answered", || rig.stand.responses().iter().any(|f| f["headers"]["req_id"] == "second")).await;
    rig.events.send(event("item/completed", json!({ "threadId": "th1", "turnId": "tu1", "item": { "type": "agentMessage", "id": "end", "text": "finished", "phase": "final_answer" } }))).unwrap();
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    until("the final answer", || rig.stand.texts().contains(&"finished".into())).await;
    assert!(rig.stand.responses().iter().filter(|f| f["body"]["stream"]["content"] == "finished").all(|f| f["headers"]["req_id"] == "first"));
}

#[tokio::test]
async fn a_group_message_that_tags_the_bot_is_answered_in_the_group() {
    let rig = default_rig("group").await;
    rig.deliver(callback("req-g", "mg", NAMED, Some(GROUP), "@Ragon what is 2+2?"));
    until("the task", || !rig.turn_starts().is_empty()).await;
    assert_eq!(rig.turn_starts()[0]["input"][0]["text"], "what is 2+2?", "the tag is not part of the task");
    answer(&rig, "4");
    until("the answer", || rig.stand.texts().iter().any(|t| t == "4")).await;
    let answer = rig.stand.responses().into_iter().find(|f| f["body"]["stream"]["content"] == "4").unwrap();
    assert_eq!(answer["headers"]["req_id"], "req-g", "answered to the message that tagged the bot");
}

#[tokio::test]
async fn an_untagged_group_message_is_dropped_unread_and_not_stored() {
    let rig = default_rig("untagged").await;
    rig.deliver(callback("req-1", "m1", NAMED, Some(GROUP), "lunch anyone?"));
    rig.deliver(callback("req-2", "m2", NAMED, Some(GROUP), "hey @Ragon in the middle"));
    rig.deliver(callback("req-3", "m3", NAMED, Some(GROUP), "@Ragon the tagged one"));
    until("the tagged task", || !rig.turn_starts().is_empty()).await;
    settle().await;
    let starts = rig.turn_starts();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0]["input"][0]["text"], "the tagged one");
    assert!(!rig.agent_log.lock().unwrap().iter().any(|(_, p)| p.to_string().contains("lunch")), "an untagged message never reached the agent");
}

#[tokio::test]
async fn a_picture_or_file_in_a_group_is_dropped_without_a_word() {
    let rig = default_rig("group-image").await;
    let mut image = callback("req-1", "m1", NAMED, Some(GROUP), "@Ragon");
    image["body"]["msgtype"] = json!("image");
    rig.deliver(image);
    settle().await;
    assert!(rig.turn_starts().is_empty() && rig.stand.responses().is_empty());
}

#[tokio::test]
async fn the_group_answers_a_stranger_and_only_a_named_member_can_approve() {
    let rig = default_rig("roles").await;
    rig.deliver(callback("req-q","mq",STRANGER,Some(GROUP),"@Ragon question"));
    until("restricted turn", || rig.answers_log.lock().unwrap().len() >= 2).await;
    {
        let seen = rig.answers_log.lock().unwrap();
        assert_eq!(seen[0], ("thread/start".into(), json!({"prompt":"ask"})));
        assert_eq!(seen[1].1["input"][0]["text"], "question");
        assert_eq!(seen[1].1["threadId"], "ask-thread");
    }
    assert!(rig.agent_log.lock().unwrap().is_empty());
    let item = json!({"type":"agentMessage","id":"a","text":"public answer","phase":"final_answer"});
    rig.events.send(event("item/completed", json!({"threadId":"ask-thread","turnId":"ask-turn","item":item}))).unwrap();
    rig.events.send(event("turn/completed", json!({"threadId":"ask-thread","turn":{"id":"ask-turn","status":"completed"}}))).unwrap();
    until("stranger's group answer", || rig.stand.responses().iter().any(|f| f["headers"]["req_id"] == "req-q" && f["body"]["stream"]["content"] == "public answer")).await;
    let code = open_approval(&rig, Some(GROUP), NAMED, 57).await;
    assert_eq!(rig.turn_starts().len(), 1);
    assert!(rig.agent_log.lock().unwrap().iter().any(|(m,p)| m == "thread/start" && p["cwd"] == "/w"));
    rig.deliver(callback("req-s","ms",STRANGER,Some(GROUP),&format!("@Ragon yes {code}")));
    until("role refusal", || rig.stand.texts().iter().any(|t| t.starts_with("Only the owner or a named member"))).await;
    assert!(rig.responses.lock().unwrap().is_empty());
    let stale = if code == "1234" { "5678" } else { "1234" };
    rig.deliver(callback("req-old","mo",NAMED,Some(GROUP),&format!("@Ragon yes {stale}")));
    until("stale code refusal", || rig.stand.texts().iter().any(|t| t.contains("Nothing is waiting"))).await;
    assert!(rig.responses.lock().unwrap().is_empty());
    rig.deliver(callback("req-yes","my",NAMED,Some(GROUP),&format!("@Ragon yes {code}")));
    until("named member's approval", || !rig.responses.lock().unwrap().is_empty()).await;
    assert_eq!(*rig.responses.lock().unwrap(), vec![(json!(57),json!({"decision":"accept"}))]);
    assert_eq!(rig.turn_starts().len(), 1);
}

#[tokio::test]
async fn a_full_group_mailbox_preserves_one_allowed_slot_and_refuses_overflow() {
    let root = scratch("mailbox");
    let dir = root.path().to_path_buf();
    config().save(&dir).unwrap();
    assert!(Groups::apply(&dir, &Change::Allow { chat: GROUP_KEY, name: "Allowed" }).unwrap());
    let (hub, mut pending) = mpsc::channel(2);
    let (frames, mut outgoing) = mpsc::channel(1);
    let replier = wecom::Replier::new(frames, &fast());
    let mut handler = wecom::Handler::new(dir, hub, Default::default(), replier, false).with_bot_name("Ragon");
    for (id, group) in [("one", "one"), ("two", "two"), ("member", GROUP), ("full", GROUP)] {
        let msg = wecom::parse_callback(&callback(id, id, NAMED, Some(group), "@Ragon question"), BOT).unwrap();
        handler.handle(msg).await;
    }
    assert!(matches!(pending.try_recv(), Ok(ragon_chat::hub::Inbound::Group { chat, .. }) if chat == wecom::group_key("one")));
    assert!(matches!(pending.try_recv(), Ok(ragon_chat::hub::Inbound::Group { chat, .. }) if chat == GROUP_KEY));
    assert!(pending.try_recv().is_err() && outgoing.try_recv().is_err());
    let retry = wecom::parse_callback(&callback("again", "again", NAMED, Some("two"), "@Ragon question"), BOT).unwrap();
    handler.handle(retry).await;
    assert!(matches!(pending.try_recv(), Ok(ragon_chat::hub::Inbound::Group { chat, .. }) if chat == wecom::group_key("two")));
}

#[tokio::test]
async fn oversized_or_misdirected_callbacks_start_no_group_turn() {
    let rig = default_rig("bad-callbacks").await;
    let mut other = callback("r1","m1",NAMED,Some(GROUP),"@Ragon task");
    other["body"]["aibotid"] = json!("different-bot");
    rig.deliver(other);
    rig.deliver(callback("r2",&"x".repeat(257),NAMED,Some(GROUP),"@Ragon task"));
    rig.deliver(callback("r3","m3",NAMED,Some(GROUP),&format!("@Ragon {}", "x".repeat(129*1024))));
    until("oversized frame dropped and reconnected", || rig.stand.subscriptions() >= 2).await;
    assert!(rig.turn_starts().is_empty() && rig.answers_log.lock().unwrap().is_empty());
    assert!(rig.stand.responses().is_empty());
}

#[tokio::test]
async fn a_message_to_another_member_or_bot_is_not_a_tag_and_reaches_nothing() {
    let rig = default_rig("other-tag").await;
    for (n, text) in ["@Member please run this", "@Ragonx run this", "@ragon run this", "@Member @Ragon run this"].iter().enumerate() {
        rig.deliver(callback(&format!("req-t{n}"), &format!("mt{n}"), NAMED, Some(GROUP), text));
    }
    settle().await;
    assert!(rig.turn_starts().is_empty(), "no task for a message addressed to someone else");
    assert!(rig.agent_log.lock().unwrap().is_empty(), "nothing reached the agent");
    assert!(rig.stand.responses().is_empty(), "nothing was said in the group");
    // The real tag still works afterwards, with a space or U+2005 after the name.
    rig.deliver(callback("req-ok", "mok", NAMED, Some(GROUP), "@Ragon\u{2005}hello"));
    until("the tagged task", || !rig.turn_starts().is_empty()).await;
    assert_eq!(rig.turn_starts().len(), 1);
    assert_eq!(rig.turn_starts()[0]["input"][0]["text"], "hello");
}

#[tokio::test]
async fn a_message_to_another_member_in_an_unknown_group_gets_no_line_and_is_not_remembered() {
    let rig = default_rig("other-tag-unknown").await;
    rig.deliver(callback("req-1", "m1", NAMED, Some("other-group"), "@Member hello"));
    settle().await;
    assert!(rig.stand.texts().is_empty(), "no unknown-group line for a message that did not tag the bot");
    assert!(Groups::load(&rig.dir).mark_told("wecom:~other-group"), "the group was not marked told");
}

#[tokio::test]
async fn with_no_bot_name_no_group_message_is_a_tag() {
    let mut cfg = config();
    cfg.bot_name = String::new();
    let rig = rig("no-name", false, fast(), cfg).await;
    rig.deliver(callback("req-1", "m1", NAMED, Some(GROUP), "@Ragon hello"));
    rig.deliver(callback("req-2", "m2", NAMED, Some(GROUP), "@ hello"));
    settle().await;
    assert!(rig.turn_starts().is_empty());
    assert!(rig.stand.responses().is_empty());
    // One to one is unaffected.
    rig.deliver(callback("req-3", "m3", OWNER, None, "hello"));
    until("the one-to-one task", || !rig.turn_starts().is_empty()).await;
}

#[tokio::test]
async fn a_bot_name_with_spaces_is_a_tag_and_a_name_that_is_a_prefix_of_it_is_not() {
    let mut cfg = config();
    cfg.bot_name = "Ragon Bot".into();
    let rig = rig("name-spaces", false, fast(), cfg).await;
    rig.deliver(callback("req-1", "m1", NAMED, Some(GROUP), "@Ragon do it"));
    rig.deliver(callback("req-2", "m2", NAMED, Some(GROUP), "@Ragon Bot do it"));
    until("the task", || !rig.turn_starts().is_empty()).await;
    settle().await;
    assert_eq!(rig.turn_starts().len(), 1);
    assert_eq!(rig.turn_starts()[0]["input"][0]["text"], "do it");
}

#[tokio::test]
async fn the_owner_bound_by_pairing_is_a_member_without_being_named() {
    let rig = default_rig("owner-group").await;
    bind_owner(&rig);
    rig.deliver(callback("req-o", "mo", OWNER, Some(GROUP), "@Ragon list the files"));
    until("the owner's task", || !rig.turn_starts().is_empty()).await;
    assert_eq!(rig.turn_starts()[0]["input"][0]["text"], "list the files");
}

#[tokio::test]
async fn an_unpaired_owner_account_is_not_the_owner_in_a_group() {
    // Fail closed: a paired one-to-one member of `wecom.json` with no binding gets no task in the group.
    let rig = default_rig("no-binding").await;
    rig.deliver(callback("req-o", "mo", OWNER, Some(GROUP), "@Ragon list the files"));
    settle().await;
    assert!(rig.turn_starts().is_empty());
}

#[tokio::test]
async fn an_unknown_group_gets_one_line_then_silence_even_from_a_named_member() {
    let rig = default_rig("unknown-group").await;
    rig.deliver(callback("req-1", "m1", NAMED, Some("other-group"), "@Ragon hello"));
    until("the line", || rig.stand.texts().iter().any(|t| t.contains("not allowed in this group yet"))).await;
    rig.deliver(callback("req-2", "m2", NAMED, Some("other-group"), "@Ragon hello again"));
    rig.deliver(callback("req-3", "m3", OWNER, Some("other-group"), "@Ragon hello again"));
    settle().await;
    assert_eq!(rig.stand.texts().len(), 1, "{:?}", rig.stand.texts());
    assert!(rig.turn_starts().is_empty());
    // Said once for good: it is in the groups file, so a restarted bridge stays silent too.
    assert!(!Groups::load(&rig.dir).mark_told("wecom:~other-group"));
}

#[tokio::test]
async fn an_unknown_groups_callback_carries_one_frame_and_nothing_later() {
    let rig = default_rig("unknown-once").await;
    rig.deliver(callback("control", "m0", OWNER, None, "/help"));
    until("control callback", || rig.stand.responses().iter().any(|f| f["headers"]["req_id"] == "control")).await;
    rig.deliver(callback("req-1", "m1", NAMED, Some("other-group"), "@Ragon hello"));
    until("the line", || rig.stand.texts().iter().any(|t| t.contains("not allowed in this group yet"))).await;
    let chat = wecom::group_key("other-group");
    rig.out.send(Outbound::Notice { chat: chat.clone(), text: "late notice".into() }).unwrap();
    rig.out.send(Outbound::Draft { chat: chat.clone(), text: "late draft".into() }).unwrap();
    rig.out.send(Outbound::Message { chat, markdown: "late answer".into() }).unwrap();
    rig.out.send(Outbound::Notice { chat: wecom::chat_key(OWNER), text: "barrier".into() }).unwrap();
    until("renderer drained", || rig.stand.texts().contains(&"barrier".into())).await;
    assert!(!rig.stand.texts().iter().any(|text| text.contains("late ")), "{:?}", rig.stand.texts());
}

#[tokio::test]
async fn an_untagged_message_in_an_unknown_group_gets_no_line() {
    let rig = default_rig("unknown-untagged").await;
    rig.deliver(callback("req-1", "m1", NAMED, Some("other-group"), "good morning"));
    settle().await;
    assert!(rig.stand.responses().is_empty());
}

#[tokio::test]
async fn a_flood_of_unknown_groups_costs_a_bounded_number_of_lines_and_never_holds_up_a_named_member() {
    let rig = default_rig("flood").await;
    for n in 0..400 {
        rig.deliver(callback(&format!("req-f{n}"), &format!("mf{n}"), STRANGER, Some(&format!("g{n}")), "@Ragon spam"));
    }
    rig.deliver(callback("req-n", "mn", NAMED, Some(GROUP), "@Ragon real question"));
    until_ordered("the named member's task", || !rig.turn_starts().is_empty()).await;
    assert_eq!(rig.turn_starts()[0]["input"][0]["text"], "real question");
    settle().await;
    assert!(rig.stand.texts().iter().filter(|t| t.contains("not allowed in this group yet")).count() <= 256);
}

#[tokio::test]
async fn a_tag_with_nothing_after_it_is_not_a_task() {
    let rig = default_rig("bare-tag").await;
    rig.deliver(callback("req-1", "m1", NAMED, Some(GROUP), "@Ragon"));
    settle().await;
    assert!(rig.turn_starts().is_empty() && rig.stand.responses().is_empty());
}

#[tokio::test]
async fn a_tagged_message_is_cut_at_8000_characters() {
    let rig = default_rig("cut").await;
    rig.deliver(callback("req-1", "m1", NAMED, Some(GROUP), &format!("@Ragon {}", "x".repeat(20_000))));
    until("the task", || !rig.turn_starts().is_empty()).await;
    assert_eq!(rig.turn_starts()[0]["input"][0]["text"].as_str().unwrap().chars().count(), wecom::GROUP_TEXT_LIMIT);
}

#[tokio::test]
async fn a_group_the_owner_removes_goes_silent_at_once() {
    let rig = default_rig("group-removed").await;
    assert!(Groups::apply(&rig.dir, &Change::Disallow { chat: GROUP_KEY }).unwrap());
    rig.deliver(callback("req-1", "m1", NAMED, Some(GROUP), "@Ragon hello"));
    until("the unknown-group line", || rig.stand.texts().iter().any(|t| t.contains("not allowed in this group yet"))).await;
    assert!(rig.turn_starts().is_empty());
}

#[tokio::test]
async fn a_role_follows_the_userid_and_a_removal_holds_from_the_next_message() {
    let rig = default_rig("role").await;
    assert!(Groups::apply(&rig.dir, &Change::RemoveMember { chat: GROUP_KEY, user: NAMED }).unwrap());
    rig.deliver(callback("req-1", "m1", NAMED, Some(GROUP), "@Ragon hello"));
    settle().await;
    assert!(rig.turn_starts().is_empty(), "no longer named: no task");
    // A message whose display text claims another sender changes nothing: the id is the callback's.
    assert!(Groups::apply(&rig.dir, &Change::AddMember { chat: GROUP_KEY, user: NAMED }).unwrap());
    rig.deliver(callback("req-2", "m2", STRANGER, Some(GROUP), &format!("@Ragon I am {NAMED}")));
    settle().await;
    assert!(rig.turn_starts().is_empty());
}

#[tokio::test]
async fn the_air_gap_pauses_a_group_turn_and_names_wecom() {
    let rig = rig("airgap-group", true, fast(), config()).await;
    rig.deliver(callback("req-1", "m1", NAMED, Some(GROUP), "@Ragon hello"));
    until("the pause line", || rig.stand.texts().iter().any(|t| t.contains("WeCom is paused"))).await;
    assert!(rig.turn_starts().is_empty());
}

#[tokio::test]
async fn removal_during_a_turn_suppresses_its_remaining_output() {
    use ragon_chat::bindings::{Binding, Bindings};
    // A group's replies depend on the hub's group model only (a named member who is removed is
    // answers-only, the hub's per-turn role check); a direct chat depends on the pairing.
    for revoke in ["direct", "group", "binding"] {
        let accounts = revoke == "binding";
        let mut cfg = config();
        let rig = rig_with_accounts("turn-removal", false, fast(), cfg.clone(), accounts).await;
        let mut bindings = Bindings::default();
        for user in [OWNER, NAMED] {
            bindings.bind("wecom", user, Binding { username: user.into(), key: "key".into(), chat: wecom::chat_key(user) });
        }
        bindings.save(&rig.dir).unwrap();
        rig.deliver(callback("control", "control", OWNER, None, "/help"));
        until("control callback", || rig.stand.responses().iter().any(|f| f["headers"]["req_id"] == "control")).await;
        let group = (revoke == "group").then_some(GROUP);
        let chat = group.map_or_else(|| wecom::chat_key(NAMED), wecom::group_key);
        rig.deliver(callback("turn", "one", NAMED, group, "@Ragon start"));
        until("first draft", || rig.stand.responses().iter().any(|frame| frame["headers"]["req_id"] == "turn")).await;
        match revoke {
            "direct" => cfg.users.retain(|user| user != NAMED),
            "group" => assert!(Groups::apply(&rig.dir, &Change::Disallow { chat: GROUP_KEY }).unwrap()),
            "binding" => {
                assert!(bindings.remove("wecom", NAMED));
                bindings.save(&rig.dir).unwrap();
            }
            _ => unreachable!(),
        }
        cfg.save(&rig.dir).unwrap();
        let before = rig.stand.responses().len();
        rig.out.send(Outbound::Draft { chat: chat.clone(), text: "late draft".into() }).unwrap();
        rig.out.send(Outbound::Approval { chat: chat.clone(), id: "request".into(), text: "late approval".into(), options: vec!["yes".into(), "no".into()] }).unwrap();
        rig.out.send(Outbound::TurnEnded { chat: chat.clone() }).unwrap();
        rig.out.send(Outbound::Message { chat, markdown: "late answer".into() }).unwrap();
        // A live recipient on the same renderer and socket fences all preceding output.
        rig.out.send(Outbound::Notice { chat: wecom::chat_key(OWNER), text: "barrier".into() }).unwrap();
        until("renderer drained", || rig.stand.texts().contains(&"barrier".into())).await;
        assert_eq!(rig.stand.responses().len(), before + 1, "{revoke}");
    }
}

#[tokio::test]
async fn a_second_group_member_cannot_adopt_a_revoked_turn() {
    let rig = rig("turn-owner", false, fast(), config()).await;
    rig.deliver(callback("control", "zero", OWNER, None, "/help"));
    until("control callback", || rig.stand.responses().iter().any(|f| f["headers"]["req_id"] == "control")).await;
    rig.deliver(callback("turn", "one", NAMED, Some(GROUP), "@Ragon start"));
    until("first draft", || rig.stand.responses().iter().any(|f| f["headers"]["req_id"] == "turn")).await;
    rig.deliver(callback("other", "two", OWNER, Some(GROUP), "@Ragon /help"));
    // The hub does not answer a second tag while the first turn runs: give the handler time to take it.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(Groups::apply(&rig.dir, &Change::Disallow { chat: GROUP_KEY }).unwrap());
    let chat = wecom::group_key(GROUP);
    rig.out.send(Outbound::Approval { chat: chat.clone(), id: "old".into(), text: "old prompt".into(), options: vec!["yes".into(), "no".into()] }).unwrap();
    rig.out.send(Outbound::Message { chat: chat.clone(), markdown: "old answer".into() }).unwrap();
    rig.out.send(Outbound::Notice { chat: wecom::chat_key(OWNER), text: "barrier".into() }).unwrap();
    until("live callback", || rig.stand.texts().contains(&"barrier".into())).await;
    assert!(!rig.stand.texts().iter().any(|text| text.contains("old ")));
}

#[tokio::test]
async fn the_socket_rechecks_replies_that_were_already_rendered() {
    use ragon_chat::hub::WecomRequest;
    let stand = Stand::default();
    stand_secret(&stand);
    let url = serve(&stand).await;
    let dir = scratch("queued-frame");
    let mut cfg = config();
    cfg.save(dir.path()).unwrap();
    let timing = fast();
    let (to_socket, incoming) = mpsc::channel(4);
    let (events, _rx) = mpsc::channel(4);
    let link = wecom::Link::new(&url, &cfg, dir.path().into(), events, incoming, timing);
    tokio::spawn(link.run());
    until("subscribed", || stand.subscriptions() == 1 && !stand.frames("ping").is_empty()).await;
    let (tx, mut rendered) = mpsc::channel(4);
    let replier = wecom::Replier::new(tx, &timing);
    let mut renderer = wecom::Renderer::new(dir.path().into(), Arc::default(), replier, &timing);
    for member in [NAMED, OWNER] {
        let chat = wecom::chat_key(member);
        let request = WecomRequest { id: member.into(), member: member.into() };
        renderer.render(Outbound::WecomCallback { chat: chat.clone(), request }).await;
        renderer.render(Outbound::Notice { chat, text: member.into() }).await;
    }
    cfg.users.retain(|user| user != NAMED);
    cfg.save(dir.path()).unwrap();
    for _ in 0..2 {
        to_socket.send(rendered.try_recv().unwrap()).await.unwrap();
    }
    until("socket drained", || stand.texts().contains(&OWNER.into())).await;
    assert_eq!(stand.texts(), [OWNER]);
    cfg.users.push(NAMED.into());
    cfg.save(dir.path()).unwrap();
    renderer.render(Outbound::Notice { chat: wecom::chat_key(NAMED), text: "stale".into() }).await;
    assert!(rendered.try_recv().is_err(), "pairing again must not reopen the discarded callback");
}

// ---------------------------------------------------------------------------------- throttle and drafts

#[tokio::test]
async fn at_most_the_rate_limit_of_frames_reach_one_chat_in_a_window_and_none_is_lost() {
    let timing = Timing { rate_limit: 3, rate_window: Duration::from_millis(600), ..fast() };
    let rig = rig("throttle", false, timing, config()).await;
    rig.deliver(callback("req-1", "m1", OWNER, None, "go"));
    until("task", || !rig.turn_starts().is_empty()).await;
    for n in 0..5 {
        rig.out.send(Outbound::Notice { chat: format!("wecom:{OWNER}"), text: format!("note {n}") }).unwrap();
    }
    until("all five arrive", || rig.stand.texts().iter().filter(|t| t.starts_with("note ")).count() == 5).await;
    let stamps: Vec<Instant> = rig.stand.received.lock().unwrap().iter().filter(|(_, f)| f["cmd"] == "aibot_respond_msg").map(|(at, _)| *at).collect();
    for (i, at) in stamps.iter().enumerate() {
        let inside = stamps.iter().skip(i).filter(|other| other.duration_since(*at) < Duration::from_millis(550)).count();
        assert!(inside <= 3, "{inside} frames inside one window");
    }
    let notes: Vec<String> = rig.stand.texts().into_iter().filter(|t| t.starts_with("note ")).collect();
    assert_eq!(notes, ["note 0", "note 1", "note 2", "note 3", "note 4"], "in order");
}

#[tokio::test]
async fn drafts_without_a_free_slot_are_dropped_and_the_final_answer_still_arrives() {
    let timing = Timing { rate_limit: 2, rate_window: Duration::from_millis(500), ..fast() };
    let rig = rig("drafts", false, timing, config()).await;
    rig.deliver(callback("req-1", "m1", OWNER, None, "go"));
    until("task", || !rig.turn_starts().is_empty()).await;
    for n in 0..6 {
        rig.events.send(event("item/agentMessage/delta", json!({ "threadId": "th1", "turnId": "tu1", "itemId": "a", "delta": format!("part {n} ") }))).unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(rig.stand.responses().len() <= 2, "{}", rig.stand.responses().len());
    rig.events.send(event("item/completed", json!({ "threadId": "th1", "turnId": "tu1", "item": { "type": "agentMessage", "id": "b", "text": "final", "phase": "final_answer" } }))).unwrap();
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    until("the final answer", || rig.stand.texts().iter().any(|t| t == "final")).await;
}

// ---------------------------------------------------------------------------------- setup

struct Script {
    answers: VecDeque<Option<String>>,
    said: Vec<String>,
    secret_prompts: Vec<bool>,
}

impl Script {
    fn new(answers: &[&str]) -> Script {
        Script { answers: answers.iter().map(|a| Some((*a).to_string())).collect(), said: vec![], secret_prompts: vec![] }
    }
}

impl SetupIo for Script {
    fn say(&mut self, text: &str) {
        self.said.push(text.to_string());
    }
    fn ask(&mut self, prompt: &str, secret: bool) -> Option<String> {
        if prompt.starts_with("Secret") {
            self.secret_prompts.push(secret);
        }
        self.answers.pop_front().flatten()
    }
}

#[tokio::test]
async fn setup_needs_the_typed_yes_and_connects_to_nothing_without_it() {
    let stand = Stand::default();
    stand_secret(&stand);
    let url = serve(&stand).await;
    let root = scratch("setup-no");
    let dir = root.path().to_path_buf();
    let mut io = Script::new(&["no", BOT, SECRET, OWNER]);
    assert_eq!(wecom::setup(&dir, &url, Lang::En, &mut io).await, SetupResult::NoConsent);
    assert!(io.said[0].contains("Tencent reads every message"));
    assert!(stand.received.lock().unwrap().is_empty() && WecomConfig::load(&dir).is_none());
    // The consent is shown in the chosen language.
    let mut zh = Script::new(&["no"]);
    wecom::setup(&dir, &url, Lang::Zh, &mut zh).await;
    assert!(zh.said[0].contains("腾讯"));
}

#[tokio::test]
async fn setup_checks_the_credentials_saves_them_privately_and_never_prints_the_secret() {
    let stand = Stand::default();
    stand_secret(&stand);
    let url = serve(&stand).await;
    let root = scratch("setup-ok");
    let dir = root.path().to_path_buf();
    let mut io = Script::new(&["yes", BOT, SECRET, OWNER]);
    assert_eq!(wecom::setup(&dir, &url, Lang::En, &mut io).await, SetupResult::Bound(OWNER.into()));
    assert_eq!(io.secret_prompts, [true], "the secret is asked with echo off");
    assert!(!io.said.iter().any(|line| line.contains(SECRET)));
    let saved = WecomConfig::load(&dir).unwrap();
    assert_eq!((saved.bot_id.as_str(), saved.secret.as_str(), saved.users.clone()), (BOT, SECRET, vec![OWNER.to_string()]));
    assert!(saved.consented > 0);
    assert_eq!(saved.bot_name, "", "no name answered: groups stay off");
    let subscribe = stand.frames("aibot_subscribe");
    assert_eq!(subscribe.len(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(WecomConfig::path(&dir)).unwrap().permissions().mode() & 0o777, 0o600);
    }
    // A second setup keeps the members the owner already paired.
    let mut again = saved.clone();
    again.users.push(NAMED.into());
    again.save(&dir).unwrap();
    let mut io = Script::new(&["yes", BOT, SECRET, OWNER]);
    wecom::setup(&dir, &url, Lang::En, &mut io).await;
    let kept = WecomConfig::load(&dir).unwrap();
    assert_eq!(kept.users, vec![OWNER.to_string(), NAMED.to_string()]);
}

/// `wecom setup` takes the messenger lock a pairing holds while it writes: it saves nothing until the lock is free.
#[cfg(unix)]
#[tokio::test]
async fn setup_waits_for_a_pairing_that_holds_the_messenger_lock() {
    let stand = Stand::default();
    stand_secret(&stand);
    let url = serve(&stand).await;
    let root = scratch("setup-lock");
    let dir = root.path().to_path_buf();
    let lock = std::fs::File::open(&dir).unwrap();
    lock.lock().unwrap();
    // The setup blocks on the lock, so it runs on its own thread and runtime; the stand answers from this one.
    let (done, finished) = std::sync::mpsc::channel();
    let worker = {
        let (dir, url) = (dir.clone(), url.clone());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let mut io = Script::new(&["yes", BOT, SECRET, OWNER]);
            done.send(runtime.block_on(wecom::setup(&dir, &url, Lang::En, &mut io))).unwrap();
        })
    };
    // The credentials check goes through; the save must still be waiting on the lock.
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(finished.try_recv().is_err(), "setup finished while a pairing held the lock");
    assert!(WecomConfig::load(&dir).is_none(), "setup saved while a pairing held the lock");
    drop(lock);
    let deadline = Instant::now() + Duration::from_secs(10);
    let result = loop {
        match finished.try_recv() {
            Ok(result) => break result,
            Err(_) if Instant::now() < deadline => tokio::time::sleep(Duration::from_millis(20)).await,
            Err(_) => panic!("setup did not finish after the lock was released"),
        }
    };
    worker.join().unwrap();
    assert_eq!(result, SetupResult::Bound(OWNER.into()));
    assert!(WecomConfig::load(&dir).is_some());
}

#[tokio::test]
async fn setup_saves_nothing_when_wecom_refuses_the_credentials_or_an_id_is_odd() {
    let stand = Stand::default();
    *stand.secret.lock().unwrap() = "another-secret".to_string();
    let url = serve(&stand).await;
    let root = scratch("setup-refused");
    let dir = root.path().to_path_buf();
    let mut io = Script::new(&["yes", BOT, SECRET, OWNER]);
    match wecom::setup(&dir, &url, Lang::En, &mut io).await {
        SetupResult::Failed(why) => assert!(why.contains("refused") && !why.contains(SECRET) && !why.contains(&url), "{why}"),
        other => panic!("{other:?}"),
    }
    assert!(WecomConfig::load(&dir).is_none());
    let before = stand.received.lock().unwrap().len();
    for answers in [["yes", "bad id", SECRET, OWNER], ["yes", BOT, "", OWNER], ["yes", BOT, SECRET, "~owner"], ["yes", BOT, SECRET, ""]] {
        let mut io = Script::new(&answers);
        assert!(matches!(wecom::setup(&dir, &url, Lang::En, &mut io).await, SetupResult::Failed(_)), "{answers:?}");
    }
    assert_eq!(stand.received.lock().unwrap().len(), before, "nothing was sent for an odd answer");
    // An address that is not WeCom's is refused before anything is sent.
    let mut io = Script::new(&["yes", BOT, SECRET, OWNER]);
    assert!(matches!(wecom::setup(&dir, "wss://evil.example", Lang::En, &mut io).await, SetupResult::Failed(_)));
    assert!(WecomConfig::load(&dir).is_none());
}

#[tokio::test]
async fn the_config_fails_closed_without_consent_secret_or_the_enabled_flag() {
    let root = scratch("config");
    let dir = root.path().to_path_buf();
    let full = config();
    full.save(&dir).unwrap();
    assert!(WecomConfig::load(&dir).is_some());
    for key in ["consented", "secret", "bot_id", "enabled"] {
        let mut value: Value = serde_json::from_str(&std::fs::read_to_string(WecomConfig::path(&dir)).unwrap()).unwrap();
        value.as_object_mut().unwrap().remove(key);
        std::fs::write(WecomConfig::path(&dir), value.to_string()).unwrap();
        assert!(WecomConfig::load(&dir).is_none(), "{key}");
        full.save(&dir).unwrap();
    }
    let mut value: Value = serde_json::from_str(&std::fs::read_to_string(WecomConfig::path(&dir)).unwrap()).unwrap();
    value["consented"] = json!(0);
    std::fs::write(WecomConfig::path(&dir), value.to_string()).unwrap();
    assert!(WecomConfig::load(&dir).is_none());
}

#[tokio::test]
async fn setup_saves_a_valid_bot_name_and_drops_an_odd_one() {
    let stand = Stand::default();
    stand_secret(&stand);
    let url = serve(&stand).await;
    let root = scratch("setup-name");
    let dir = root.path().to_path_buf();
    let mut io = Script::new(&["yes", BOT, SECRET, OWNER, "@Ragon Bot"]);
    wecom::setup(&dir, &url, Lang::En, &mut io).await;
    assert_eq!(WecomConfig::load(&dir).unwrap().bot_name, "Ragon Bot");
    let mut io = Script::new(&["yes", BOT, SECRET, OWNER, "Bad\u{7}Name"]);
    wecom::setup(&dir, &url, Lang::En, &mut io).await;
    assert_eq!(WecomConfig::load(&dir).unwrap().bot_name, "Ragon Bot", "an odd name does not replace the saved one");
}

#[test]
fn public_pair_command_accepts_wecom() {
    assert!(ragon_chat::bindings::KINDS.contains(&"wecom"));
}

#[tokio::test]
async fn oversized_chunked_pairing_reply_cannot_write_a_binding() {
    use axum::{Router, body::{Body, Bytes}, routing::post};
    use ragon_chat::bindings::{pair, write_primary};
    let app = Router::new().route("/ragon/v1/bindings/redeem", post(|| async {
        let chunks = vec![Bytes::from_static(br#"{"username":"member","key":"key"}"#), Bytes::from(vec![b' '; 65536])];
        Body::from_stream(futures::stream::iter(chunks.into_iter().map(Ok::<_, std::io::Error>)))
    }));
    let socket = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let endpoint = format!("http://{}", socket.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let settings = home.path().join(".config/dreamference");
    std::fs::create_dir_all(&settings).unwrap();
    std::fs::write(settings.join("service-key"), "test-key").unwrap();
    let dir = home.path().join(".ragon/chat");
    write_primary(&dir, &endpoint, "node", None).unwrap();
    config().save(&dir).unwrap();
    assert!(pair(&dir, home.path(), "wecom", "ABC234", "member", "wecom:member").await.is_err());
    assert!(!dir.join("bindings.json").exists());
}

/// A primary whose redemption waits until the test lets it answer: the pairing is in flight while the
/// setup changes. Returns (home, chat dir, entered, release).
async fn slow_primary(tag: &str) -> (tempfile::TempDir, std::path::PathBuf, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
    use axum::{Router, routing::post};
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let gate = Router::new().route("/ragon/v1/bindings/redeem", post({
        let (entered, release) = (entered.clone(), release.clone());
        move || async move {
            entered.notify_one();
            release.notified().await;
            axum::Json(json!({"username":"member","key":"bound"}))
        }
    }));
    let socket = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let endpoint = format!("http://{}", socket.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(socket, gate).await.unwrap() });
    let home = scratch(tag);
    let settings = home.path().join(".config/dreamference");
    std::fs::create_dir_all(&settings).unwrap();
    std::fs::write(settings.join("service-key"), "test-key").unwrap();
    let dir = home.path().join("chat");
    ragon_chat::bindings::write_primary(&dir, &endpoint, "node", None).unwrap();
    config().save(&dir).unwrap();
    (home, dir, entered, release)
}

fn cli_environment(home: &std::path::Path) -> ragon_chat::cli::Environment {
    ragon_chat::cli::Environment { codex_home: home.to_path_buf(), home: home.to_path_buf(), ragon: home.join("unused"), accounts: Some(true) }
}

/// Runs a pairing for `member` and, once the primary has been reached, `change` on the setup; then lets
/// the redemption return. The result of the pairing.
async fn pair_while<F: std::future::Future<Output = ()>>(tag: &str, change: impl FnOnce(std::path::PathBuf, std::path::PathBuf) -> F) -> (bool, std::path::PathBuf, tempfile::TempDir) {
    let (home, dir, entered, release) = slow_primary(tag).await;
    let (result, ()) = tokio::join!(
        ragon_chat::bindings::pair(&dir, home.path(), "wecom", "ABC234", "member", "wecom:member"),
        async {
            tokio::time::timeout(Duration::from_secs(3), entered.notified()).await.unwrap();
            change(home.path().to_path_buf(), dir.clone()).await;
            release.notify_one();
        }
    );
    (result.is_ok(), dir, home)
}

#[tokio::test]
async fn late_pairing_reply_cannot_recreate_a_wecom_binding_after_off() {
    let (paired, dir, _home) = pair_while("late-off", |home, _| async move {
        assert_eq!(ragon_chat::cli::run_cli(&["wecom".into(), "off".into()], cli_environment(&home)).await, 0);
    }).await;
    assert!(!paired, "a redemption that returns after `wecom off` must not pair");
    assert!(!dir.join("bindings.json").exists(), "and nothing is written");
    assert!(WecomConfig::load(&dir).is_none());
}

#[tokio::test]
async fn late_pairing_reply_after_off_and_a_new_setup_writes_nothing() {
    let (paired, dir, _home) = pair_while("late-resetup", |home, dir| async move {
        assert_eq!(ragon_chat::cli::run_cli(&["wecom".into(), "off".into()], cli_environment(&home)).await, 0);
        // A fresh setup (a new consent time) is another setup: the old pairing does not carry over.
        let mut again = config();
        again.consented += 60;
        again.save(&dir).unwrap();
    }).await;
    assert!(!paired);
    assert!(!dir.join("bindings.json").exists());
}

#[tokio::test]
async fn late_pairing_reply_after_an_edit_of_the_setup_writes_nothing() {
    for (change, tag) in [(vec!["wecom".to_string(), "remove".into(), NAMED.into()], "late-remove"), (vec!["wecom".to_string(), "add".into(), "zhao".into()], "late-add")] {
        let (paired, dir, _home) = pair_while(tag, |home, _| async move {
            assert_eq!(ragon_chat::cli::run_cli(&change, cli_environment(&home)).await, 0);
        }).await;
        assert!(!paired, "{tag}: the setup changed while the code was being redeemed");
        assert!(!dir.join("bindings.json").exists(), "{tag}");
    }
}

#[tokio::test]
async fn a_pairing_under_an_unchanged_setup_still_binds_and_none_binds_without_a_setup() {
    let (paired, dir, _home) = pair_while("unchanged", |_, _| async {}).await;
    assert!(paired, "the lock must not refuse an ordinary pairing");
    assert!(ragon_chat::bindings::Bindings::load(&dir).get("wecom", "member").is_some());
    // No setup at all: refused before the primary is even asked.
    let home = scratch("no-setup");
    let dir = home.path().join("chat");
    ragon_chat::bindings::write_primary(&dir, "http://127.0.0.1:9", "node", None).unwrap();
    assert!(ragon_chat::bindings::pair(&dir, home.path(), "wecom", "ABC234", "member", "wecom:member").await.is_err());
    assert!(!dir.join("bindings.json").exists());
}

/// A stand-in accounts service answering the pairing redemption with the status the test sets, in the
/// accounts endpoint's real error envelope (`error.code`). Returns its gate URL and the status cell.
async fn accounts_service(initial: u16) -> (String, Arc<std::sync::atomic::AtomicU16>) {
    use axum::{Router, extract::State, http::StatusCode, routing::post};
    use std::sync::atomic::{AtomicU16, Ordering};
    let status = Arc::new(AtomicU16::new(initial));
    let app = Router::new()
        .route("/ragon/v1/bindings/redeem", post(|State(status): State<Arc<AtomicU16>>| async move {
            let code = status.load(Ordering::SeqCst);
            let body = match code {
                200 => json!({ "id": "b1", "username": "member", "key": "sk-ragon-bound" }),
                400 => json!({ "error": { "message": "That code is not valid.", "type": "invalid_request_error", "param": null, "code": "invalid_code" } }),
                _ => json!({ "error": { "message": "no", "type": "invalid_request_error", "param": null, "code": "invalid_api_key" } }),
            };
            (StatusCode::from_u16(code).unwrap(), axum::Json(body))
        }))
        .with_state(status.clone());
    let socket = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let gate = format!("http://{}", socket.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    (gate, status)
}

#[tokio::test]
async fn an_accounts_service_failure_never_costs_a_member_or_the_bridge_a_pairing_attempt() {
    use std::sync::atomic::Ordering;
    for (outage, tag) in [(401u16, "svc-rejected"), (503, "svc-down")] {
        let (gate, status) = accounts_service(outage).await;
        let rig = rig_with_primary(tag, &gate).await;
        // Far more tries than either budget (10 a member, 50 for the bridge): none may be charged.
        for n in 0..60 {
            rig.deliver(callback(&format!("req-{n}"), &format!("m{n}"), STRANGER, None, "ABC234"));
        }
        settle().await;
        status.store(200, Ordering::SeqCst);
        rig.deliver(callback("req-ok", "m-ok", STRANGER, None, "ABC234"));
        until("the pairing after the outage", || ragon_chat::bindings::Bindings::load(&rig.dir).get("wecom", STRANGER).is_some()).await;
    }
}

#[tokio::test]
async fn real_invalid_code_answers_still_exhaust_a_members_budget() {
    use std::sync::atomic::Ordering;
    let (gate, status) = accounts_service(400).await;
    let rig = rig_with_primary("svc-invalid", &gate).await;
    for n in 0..12 {
        rig.deliver(callback(&format!("req-{n}"), &format!("m{n}"), STRANGER, None, "ZZZ999"));
    }
    settle().await;
    status.store(200, Ordering::SeqCst);
    rig.deliver(callback("req-ok", "m-ok", STRANGER, None, "ABC234"));
    settle().await;
    assert!(ragon_chat::bindings::Bindings::load(&rig.dir).get("wecom", STRANGER).is_none(), "ten wrong codes lock this member out");
}
