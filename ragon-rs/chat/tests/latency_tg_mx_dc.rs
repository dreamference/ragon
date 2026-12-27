//! Latency guards for the Telegram, Matrix and Discord bridges: from an incoming message to the
//! turn's start, to the first visible output and to the final answer.
//!
//! Two layers. The hub, which turns a message into a turn, runs against an agent that answers on a
//! schedule (0.4 s to the first words, 0.8 s to the end); the hub keeps its drafts on std time, so
//! paused tokio time cannot be used and the bounds are generous wall-clock ones, an attempt passing
//! when all hold, best of three. Each adapter's own part (message in, first output, answer out)
//! runs against its stand-in server on loopback and is checked structurally (the work is done in
//! the call that was handed the event) with one generous wall-clock bound, best of three.

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::extract::ws::Message;
use axum::extract::ws::WebSocket;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::Method;
use axum::http::Uri;
use axum::response::IntoResponse;
use ragon_chat::agent::AgentCommand;
use ragon_chat::agent::AgentHandle;
use ragon_chat::hub::Hub;
use ragon_chat::hub::HubConfig;
use ragon_chat::hub::Inbound;
use ragon_chat::hub::Outbound;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::time::Instant;

/// Budget: what the hub adds between a message and the agent's `turn/start` (no tick in between).
const HUB_TURN_START_MS: u64 = 1_000;
/// Budget: from the message to the first visible output (the empty draft).
const HUB_FIRST_OUTPUT_MS: u64 = 1_000;
/// Budget: from the first model words to a draft that shows them (the hub ticks every 250 ms,
/// the draft interval is 10 ms here).
const HUB_FIRST_WORDS_MS: u64 = 1_500;
/// Budget: from the turn's end to the answer message.
const HUB_ANSWER_MS: u64 = 1_000;
/// Budget: a bridge call that only talks to a loopback stand-in (wall clock, best of three).
const ADAPTER_CALL_MS: u128 = 1_500;

// ---- the hub, on paused time ----

struct Rig {
    starts: Arc<Mutex<Vec<(String, Instant)>>>,
    inbound: mpsc::UnboundedSender<Inbound>,
    events: mpsc::UnboundedSender<Value>,
    out: mpsc::UnboundedReceiver<Outbound>,
}

fn rig(tag: &str, adapter: &str) -> Rig {
    let dir = std::env::temp_dir().join(format!("ragon-chat-latency-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (agent, mut commands) = AgentHandle::channel();
    let starts: Arc<Mutex<Vec<(String, Instant)>>> = Arc::default();
    let seen = starts.clone();
    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            // `ragon web` says the thread is not air-gapped: asked before an answer leaves the machine.
            if let AgentCommand::Web { path, reply, .. } = command {
                let thread = path.strip_prefix("/api/airgapped?thread=").unwrap_or_default();
                let _ = reply.send(Ok(json!({ "thread": thread, "level": "off" })));
            } else if let AgentCommand::Request { method, reply, .. } = command {
                seen.lock().unwrap().push((method.clone(), Instant::now()));
                let _ = reply.send(Ok(match method.as_str() {
                    "thread/start" => json!({ "thread": { "id": "th1" } }),
                    "turn/start" => json!({ "turn": { "id": "tu1", "status": "inProgress", "items": [] } }),
                    _ => json!({}),
                }));
            }
        }
    });
    let mut config = HubConfig::new(dir);
    config.draft_interval = Duration::from_millis(10);
    let mut hub = Hub::new(config, agent, Box::new(|| false));
    let (tx, out) = mpsc::unbounded_channel();
    hub.add_adapter(adapter, tx);
    let (inbound, inbound_rx) = mpsc::unbounded_channel();
    let (events, events_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events_rx));
    Rig { starts, inbound, events, out }
}

fn event(method: &str, params: Value) -> Value {
    json!({ "method": method, "params": params })
}

async fn next(rx: &mut mpsc::UnboundedReceiver<Outbound>) -> Outbound {
    tokio::time::timeout(Duration::from_secs(60), rx.recv()).await.expect("no output in time").expect("channel closed")
}

/// One question to `chat`; the fake model starts answering after 0.4 s and finishes at 0.8 s.
async fn one_turn_once(tag: &str, adapter: &str, chat: &str) -> Result<(), String> {
    let mut rig = rig(tag, adapter);
    let sent = Instant::now();
    rig.inbound.send(Inbound::Text { chat: chat.to_string(), text: "what is 2+2?".to_string() }).unwrap();

    // First visible output: the empty draft (typing / working) is out before the model says a word.
    let first = next(&mut rig.out).await;
    if first != (Outbound::Draft { chat: chat.to_string(), text: String::new() }) {
        return Err(format!("first output was {first:?}"));
    }
    let shown = sent.elapsed();
    if shown > Duration::from_millis(HUB_FIRST_OUTPUT_MS) {
        return Err(format!("first output after {shown:?}"));
    }

    // The turn started in the same instant, not a tick later.
    let turn_start = rig.starts.lock().unwrap().iter().find(|(m, _)| m == "turn/start").map(|(_, at)| *at).expect("turn/start was sent");
    let started = turn_start.duration_since(sent);
    if started > Duration::from_millis(HUB_TURN_START_MS) {
        return Err(format!("turn/start after {started:?}"));
    }

    // The model's schedule: first words at 0.4 s.
    tokio::time::sleep(Duration::from_millis(400)).await;
    let delta_at = Instant::now();
    rig.events.send(event("item/agentMessage/delta", json!({ "threadId": "th1", "turnId": "tu1", "itemId": "a", "delta": "Four" }))).unwrap();
    let words = loop {
        if let Outbound::Draft { text, .. } = next(&mut rig.out).await
            && !text.is_empty()
        {
            break text;
        }
    };
    if words != "Four" {
        return Err(format!("words were {words:?}"));
    }
    let seen = delta_at.elapsed();
    if seen > Duration::from_millis(HUB_FIRST_WORDS_MS) {
        return Err(format!("the first words showed {seen:?} after the Delta"));
    }

    // The answer at 0.8 s: it leaves with the turn's end, no tick between.
    tokio::time::sleep(Duration::from_millis(400)).await;
    let end_at = Instant::now();
    rig.events
        .send(event("item/completed", json!({ "threadId": "th1", "turnId": "tu1", "item": { "type": "agentMessage", "id": "b", "text": "Four.", "phase": "final_answer" } })))
        .unwrap();
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed", "items": [] } }))).unwrap();
    let answer = loop {
        match next(&mut rig.out).await {
            Outbound::Message { markdown, .. } => break markdown,
            _ => continue,
        }
    };
    if answer != "Four." {
        return Err(format!("answer was {answer:?}"));
    }
    let answered = end_at.elapsed();
    if answered > Duration::from_millis(HUB_ANSWER_MS) {
        return Err(format!("the answer left {answered:?} after the turn's end"));
    }
    Ok(())
}

/// Best of three whole attempts: a slow slice of a loaded machine is not a regression.
async fn one_turn(tag: &str, adapter: &str, chat: &str) {
    let mut errors = Vec::new();
    for _ in 0..3 {
        match one_turn_once(tag, adapter, chat).await {
            Ok(()) => return,
            Err(e) => errors.push(e),
        }
    }
    panic!("{adapter}: {errors:?}");
}

#[tokio::test]
async fn telegram_a_message_starts_the_turn_shows_typing_and_answers_without_delay() {
    one_turn("tg", "telegram", "telegram:7").await;
}

#[tokio::test]
async fn matrix_a_message_starts_the_turn_shows_typing_and_answers_without_delay() {
    one_turn("mx", "matrix", "matrix:!dm:x").await;
}

#[tokio::test]
async fn discord_a_message_starts_the_turn_shows_status_and_answers_without_delay() {
    one_turn("dc", "discord", "discord:222").await;
}

// ---- the adapters, against their stand-ins ----

/// Runs `attempt` up to three times; the first one within the budget passes (a slow slice of a
/// loaded machine is not a regression, a sleep in the path is slow every time).
async fn within_budget<F, Fut>(what: &str, mut attempt: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let mut took = Vec::new();
    for _ in 0..3 {
        let t = std::time::Instant::now();
        attempt().await;
        let ms = t.elapsed().as_millis();
        if ms <= ADAPTER_CALL_MS {
            return;
        }
        took.push(ms);
    }
    panic!("{what} took {took:?} ms, budget {ADAPTER_CALL_MS} ms");
}

mod telegram {
    use super::*;
    use axum::extract::Path;
    use axum::http::StatusCode;
    use axum::routing::post;
    use ragon_chat::store::TelegramConfig;
    use ragon_chat::telegram::Poller;
    use ragon_chat::telegram::Renderer;
    use ragon_chat::telegram::TelegramApi;

    const TOKEN: &str = "123456:SECRET-token";

    #[derive(Clone, Default)]
    struct Stand {
        calls: Arc<Mutex<Vec<String>>>,
    }

    async fn handle(State(stand): State<Stand>, Path((_bot, method)): Path<(String, String)>, Json(_): Json<Value>) -> (StatusCode, Json<Value>) {
        stand.calls.lock().unwrap().push(method.clone());
        let result = if method == "sendMessage" { json!({ "message_id": 900 }) } else { json!(true) };
        (StatusCode::OK, Json(json!({ "ok": true, "result": result })))
    }

    async fn stand_in() -> (Stand, TelegramApi) {
        let stand = Stand::default();
        let app = Router::new().route("/{bot}/{method}", post(handle)).with_state(stand.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (stand, TelegramApi::new(&root, TOKEN))
    }

    fn scratch() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-chat-latency-tg-adapter-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        TelegramConfig::new(TOKEN.to_string()).save(&dir).unwrap();
        let mut bindings = ragon_chat::bindings::Bindings::default();
        bindings.bind("telegram", "111", ragon_chat::bindings::Binding { username: "ada".into(), key: "sk-ragon-test".into(), chat: "telegram:111".into() });
        bindings.save(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn a_message_is_in_the_hubs_queue_when_the_poller_returns() {
        let (_stand, api) = stand_in().await;
        let (hub, mut inbound) = mpsc::unbounded_channel();
        let mut poller = Poller::new(api, scratch(), hub);
        let mut took = Vec::new();
        for _ in 0..3 {
    let update = json!({ "update_id": 1, "message": { "message_id": 5, "from": { "id": 111 }, "chat": { "id": 111, "type": "private" }, "text": "hi" } });
            let t = std::time::Instant::now();
                poller.handle(&update).await;
                assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "telegram:111".into(), text: "hi".into() }, "queued before handle returns, no later tick");
            let ms = t.elapsed().as_millis();
            if ms <= ADAPTER_CALL_MS {
                return;
            }
            took.push(ms);
        }
        panic!("telegram message to hub took {took:?} ms, budget {ADAPTER_CALL_MS} ms");
    }

    #[tokio::test]
    async fn the_first_output_and_the_answer_are_sent_in_the_call_that_renders_them() {
        let (stand, api) = stand_in().await;
        let renderer = Renderer::new(api);
        let chat = "telegram:111".to_string();
        within_budget("telegram first output", || {
            let renderer = &renderer;
            let stand = stand.clone();
            let chat = chat.clone();
            async move {
                let before = stand.calls.lock().unwrap().len();
                renderer.render(Outbound::Draft { chat, text: String::new() }).await;
                assert_eq!(stand.calls.lock().unwrap().len(), before + 1, "the draft/typing call is made inside render");
            }
        })
        .await;
        renderer.render(Outbound::TurnEnded { chat: chat.clone() }).await;
        within_budget("telegram answer", || {
            let renderer = &renderer;
            let stand = stand.clone();
            let chat = chat.clone();
            async move {
                let before = stand.calls.lock().unwrap().iter().filter(|m| *m == "sendMessage").count();
                renderer.render(Outbound::Message { chat, markdown: "Four.".into() }).await;
                assert_eq!(stand.calls.lock().unwrap().iter().filter(|m| *m == "sendMessage").count(), before + 1, "the answer is sent inside render");
            }
        })
        .await;
    }
}

mod matrix {
    use super::*;
    use ragon_chat::matrix::MatrixApi;
    use ragon_chat::store::MatrixConfig;
    use ragon_chat::store::write_private;

    const BOT: &str = "@ragon:node.tail.ts.net";
    const OWNER: &str = "@owner:node.tail.ts.net";

    #[derive(Clone, Default)]
    struct Stand {
        calls: Arc<Mutex<Vec<(String, String)>>>,
    }

    async fn handle(State(stand): State<Stand>, method: Method, uri: Uri, _body: Bytes) -> Json<Value> {
        let path = uri.path().to_string();
        stand.calls.lock().unwrap().push((method.to_string(), path.clone()));
        Json(if path.contains("/send/") {
            json!({ "event_id": "$e1" })
        } else if path.ends_with("/state") {
            json!([
                { "type": "m.room.member", "state_key": BOT, "content": { "membership": "join" } },
                { "type": "m.room.member", "state_key": OWNER, "content": { "membership": "join" } },
                { "type": "m.room.join_rules", "state_key": "", "content": { "join_rule": "invite" } },
                { "type": "m.room.history_visibility", "state_key": "", "content": { "history_visibility": "invited" } },
            ])
        } else {
            json!({})
        })
    }

    async fn stand_in() -> (Stand, String) {
        let stand = Stand::default();
        let app = Router::new().fallback(handle).with_state(stand.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (stand, root)
    }

    fn setup(tag: &str, root: &str) -> (std::path::PathBuf, MatrixConfig) {
        let dir = std::env::temp_dir().join(format!("ragon-chat-latency-mx-adapter-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config = json!({ "homeserver": root, "server_name": "node.tail.ts.net", "user_id": BOT, "access_token": "bot-token", "allowed": [OWNER] });
        write_private(&MatrixConfig::path(&dir), &config.to_string()).unwrap();
        let mut bindings = ragon_chat::bindings::Bindings::default();
        bindings.bind("matrix", OWNER, ragon_chat::bindings::Binding { username: "ada".into(), key: "sk-ragon-test".into(), chat: "matrix:!dm:x".into() });
        bindings.save(&dir).unwrap();
        (dir.clone(), MatrixConfig::load(&dir).unwrap())
    }

    fn message(body: &str) -> Value {
        json!({ "next_batch": "s3", "rooms": { "join": { "!dm:x": {
            "summary": { "m.joined_member_count": 2 },
            "timeline": { "events": [{ "type": "m.room.message", "sender": OWNER, "event_id": "$m", "content": { "msgtype": "m.text", "body": body } }] },
        } } } })
    }

    #[tokio::test]
    async fn a_message_is_in_the_hubs_queue_when_the_sync_is_handled() {
        let (_stand, root) = stand_in().await;
        let (dir, config) = setup("in", &root);
        let (hub, mut inbound) = mpsc::unbounded_channel();
        let (syncer, _) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, hub);
        let mut took = Vec::new();
        for _ in 0..3 {
            let t = std::time::Instant::now();
                syncer.handle(&config, &message("hi"), false).await;
                assert_eq!(inbound.try_recv().unwrap(), Inbound::Text { chat: "matrix:!dm:x".into(), text: "hi".into() }, "queued before handle returns");
            let ms = t.elapsed().as_millis();
            if ms <= ADAPTER_CALL_MS {
                return;
            }
            took.push(ms);
        }
        panic!("matrix message to hub took {took:?} ms, budget {ADAPTER_CALL_MS} ms");
    }

    #[tokio::test]
    async fn typing_and_the_answer_are_sent_in_the_call_that_renders_them() {
        let (stand, root) = stand_in().await;
        let (dir, _config) = setup("out", &root);
        let (hub, _inbound) = mpsc::unbounded_channel();
        let (_syncer, renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "bot-token"), dir, BOT, hub);
        let chat = "matrix:!dm:x".to_string();
        let count = |stand: &Stand, part: &str| stand.calls.lock().unwrap().iter().filter(|(_, p)| p.contains(part)).count();
        // Typing is renewed every 20 s, not per draft: only the first attempt can show it.
        let t = std::time::Instant::now();
        renderer.render(Outbound::Draft { chat: chat.clone(), text: String::new() }).await;
        assert_eq!(count(&stand, "/typing/"), 1, "the typing indicator is on inside the first render");
        assert!(t.elapsed().as_millis() <= ADAPTER_CALL_MS * 2, "typing took {:?}", t.elapsed());
        renderer.render(Outbound::TurnEnded { chat: chat.clone() }).await;
        within_budget("matrix answer", || {
            let (renderer, stand, chat) = (&renderer, stand.clone(), chat.clone());
            async move {
                let before = count(&stand, "/send/m.room.message/");
                renderer.render(Outbound::Message { chat, markdown: "Four.".into() }).await;
                assert_eq!(count(&stand, "/send/m.room.message/"), before + 1, "the answer is sent inside render");
            }
        })
        .await;
    }
}

mod discord {
    use super::*;
    use axum::http::StatusCode;
    use ragon_chat::discord::DiscordApi;
    use ragon_chat::discord::Events;
    use ragon_chat::discord::Renderer;
    use ragon_chat::discord_gateway;
    use ragon_chat::discord_gateway::Ended;
    use ragon_chat::store::DiscordConfig;

    const TOKEN: &str = "MTIz.discord-SECRET.token";

    #[derive(Clone, Default)]
    struct Stand {
        calls: Arc<Mutex<Vec<String>>>,
        gateway_url: Arc<Mutex<String>>,
    }

    async fn rest(State(stand): State<Stand>, method: Method, uri: Uri) -> (StatusCode, Json<Value>) {
        let call = format!("{method} {}", uri.path());
        stand.calls.lock().unwrap().push(call.clone());
        let body = if call == "GET /gateway/bot" {
            json!({ "url": stand.gateway_url.lock().unwrap().clone() })
        } else if call.starts_with("POST /channels/") {
            json!({ "id": "900" })
        } else {
            json!({})
        };
        (StatusCode::OK, Json(body))
    }

    async fn stand_in() -> (Stand, DiscordApi) {
        let stand = Stand::default();
        let app = Router::new().fallback(rest).with_state(stand.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (stand.clone(), DiscordApi::new(&root, TOKEN))
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-chat-latency-dc-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        DiscordConfig::new(TOKEN.to_string(), "123".to_string()).save(&dir).unwrap();
        let mut bindings = ragon_chat::bindings::Bindings::default();
        bindings.bind("discord", "111", ragon_chat::bindings::Binding { username: "ada".into(), key: "sk-ragon-test".into(), chat: "discord:222".into() });
        bindings.save(&dir).unwrap();
        dir
    }

    fn dm(content: &str) -> Value {
        json!({ "id": "1", "type": 0, "channel_id": "222", "author": { "id": "111" }, "content": content, "attachments": [] })
    }

    #[tokio::test]
    async fn a_message_is_in_the_hubs_queue_when_the_event_is_handled() {
        let (_stand, api) = stand_in().await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut events = Events::new(api, scratch("events"), tx, None);
        let mut took = Vec::new();
        for _ in 0..3 {
            let t = std::time::Instant::now();
                events.handle("MESSAGE_CREATE", &dm("hi")).await;
                assert_eq!(rx.try_recv().unwrap(), Inbound::Text { chat: "discord:222".into(), text: "hi".into() }, "queued before handle returns");
            let ms = t.elapsed().as_millis();
            if ms <= ADAPTER_CALL_MS {
                return;
            }
            took.push(ms);
        }
        panic!("discord message to hub took {took:?} ms, budget {ADAPTER_CALL_MS} ms");
    }

    #[tokio::test]
    async fn the_status_line_and_the_answer_are_sent_in_the_call_that_renders_them() {
        let (stand, api) = stand_in().await;
        let mut renderer = Renderer::new(api, "123").with_status_interval(Duration::ZERO);
        let chat = "discord:222".to_string();
        let posts = |stand: &Stand| stand.calls.lock().unwrap().iter().filter(|c| *c == "POST /channels/222/messages").count();
        let t = std::time::Instant::now();
        renderer.render(Outbound::Draft { chat: chat.clone(), text: String::new() }).await;
        assert_eq!(posts(&stand), 1, "the working status line is posted inside the first render");
        assert!(t.elapsed().as_millis() <= ADAPTER_CALL_MS * 2, "status line took {:?}", t.elapsed());
        let t = std::time::Instant::now();
        renderer.render(Outbound::Message { chat, markdown: "Four.".into() }).await;
        assert_eq!(posts(&stand), 2, "the answer is posted inside render");
        assert!(t.elapsed().as_millis() <= ADAPTER_CALL_MS * 2, "answer took {:?}", t.elapsed());
    }

    /// The Gateway: a MESSAGE_CREATE frame reaches the channel the events are handled from as soon
    /// as the socket reads it (no poll interval); the stand-in stamps the frame's send time.
    #[derive(Clone)]
    struct Gateway {
        sent_at: Arc<Mutex<Option<std::time::Instant>>>,
    }

    async fn gateway(State(gateway): State<Gateway>, upgrade: WebSocketUpgrade) -> impl IntoResponse {
        upgrade.on_upgrade(move |socket| play(gateway, socket))
    }

    async fn play(gateway: Gateway, mut socket: WebSocket) {
        let send = |frame: Value| Message::Text(frame.to_string().into());
        let _ = socket.send(send(json!({ "op": 10, "d": { "heartbeat_interval": 45000 } }))).await;
        let _ = socket.recv().await;
        let _ = socket.send(send(json!({ "op": 0, "s": 1, "t": "READY", "d": { "session_id": "s", "resume_gateway_url": "ws://unused" } }))).await;
        // Let the client settle into its read loop, then send the message and stamp it.
        tokio::time::sleep(Duration::from_millis(100)).await;
        *gateway.sent_at.lock().unwrap() = Some(std::time::Instant::now());
        let _ = socket.send(send(json!({ "op": 0, "s": 2, "t": "MESSAGE_CREATE", "d": dm("hi") }))).await;
        let _ = socket.send(send(json!({ "op": 7, "d": null }))).await;
        while let Some(Ok(_)) = socket.recv().await {}
    }

    #[tokio::test]
    async fn a_gateway_message_reaches_the_event_channel_as_soon_as_it_is_read() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let gw = Gateway { sent_at: Arc::default() };
        let app = Router::new().route("/", axum::routing::get(gateway)).with_state(gw.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (stand, api) = stand_in().await;
        *stand.gateway_url.lock().unwrap() = url;
        let dir = scratch("gateway");
        let (tx, mut rx) = mpsc::unbounded_channel();
        let ended = tokio::time::timeout(Duration::from_secs(20), discord_gateway::connect_once(&api, &dir, &tx, 100)).await.unwrap();
        assert_eq!(ended, Ended::Resume);
        let received = std::time::Instant::now();
        let (name, data) = rx.try_recv().unwrap();
        assert_eq!((name.as_str(), data["content"].as_str()), ("MESSAGE_CREATE", Some("hi")));
        let sent = gw.sent_at.lock().unwrap().expect("the stand-in sent the message");
        // The whole read loop (frame, op 7, resume decision) ran within the budget of the frame.
        let took = received.duration_since(sent).as_millis();
        assert!(took <= ADAPTER_CALL_MS, "the frame took {took} ms to the channel, budget {ADAPTER_CALL_MS} ms");
    }
}
