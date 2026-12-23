//! A phone's browser (BROWSER_USE §15.2 BR-8) through the shipped parts: the hub signs in to the
//! shipped `ragon web`, which starts the built `ragon app-server`, which starts the built
//! `ragon browser serve`, which drives a real Chromium. Only the model and the page are stand-ins:
//! the model opens the page and presses its "Delete everything" button, and the page counts the
//! presses that reached it. What the browser may do is read from that count, not from a message.
//!
//! Gated: `RAGON_BIN` names the built `ragon`, `RAGON_BROWSER_EXECUTABLE` the Chromium. Run it with
//! a real home directory: the app-server refuses to make its helpers under `/tmp`.
//! Set `RAGON_RELEASE_GATE=1` to make either missing input a test failure.
#![cfg(target_os = "linux")]

use std::os::unix::fs::DirBuilderExt;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::header;
use axum::response::Html;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::routing::post;
use futures::SinkExt;
use futures::StreamExt;
use ragon_chat::agent::AgentHandle;
use ragon_chat::agent::WebTarget;
use ragon_chat::hub::Hub;
use ragon_chat::hub::HubConfig;
use ragon_chat::hub::Inbound;
use ragon_chat::hub::Outbound;
use ragon_web_server::app_server::AppServer;
use ragon_web_server::app_server::Launch;
use ragon_web_server::auth;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use serde_json::Value;
use serde_json::json;
use tokio::sync::Notify;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const CHAT: &str = "telegram:7";
const PRESS: &str = "Press the button on my page";
const QUESTION: &str = "mcpServer/elicitation/request";
/// What the app-server tells a model that calls a tool its thread does not have.
const NO_TOOL: &str = "unsupported call: mcp__ragon_browser";
const WAIT: Duration = Duration::from_secs(30);

/// The stand-in model, and what each of its requests held.
#[derive(Clone, Default)]
struct Model {
    page: String,
    hold_final_answer: Option<Arc<Notify>>,
    /// Per request about [`PRESS`]: the tool outputs so far.
    seen: Arc<Mutex<Vec<Vec<String>>>>,
}

async fn models() -> Json<Value> {
    Json(json!({ "object": "list", "data": [{ "id": "stand-in/m", "object": "model", "owned_by": "sglang", "max_model_len": 65536 }] }))
}

async fn respond(State(model): State<Model>, Json(body): Json<Value>) -> impl IntoResponse {
    let input = body["input"].as_array().cloned().unwrap_or_default();
    let asked = input.iter().rposition(|item| item["role"] == "user" && item.to_string().contains(PRESS));
    let greeted = input.iter().rposition(|item| item["role"] == "user" && item.to_string().contains("Say hello"));
    let item = match asked.filter(|asked| greeted < Some(*asked)) {
        None => said("hello"),
        Some(asked) => {
            let outputs: Vec<String> =
                input[asked..].iter().filter(|item| item["type"] == "function_call_output").map(|item| item["output"].to_string()).collect();
            model.seen.lock().unwrap().push(outputs.clone());
            match outputs.as_slice() {
                [] => called("browser_open", json!({ "url": model.page })),
                [page] => match reference(page) {
                    Some(reference) => called("browser_click", json!({ "ref": reference, "element": "Delete everything" })),
                    None => said("there is no such page"),
                },
                _ => {
                    if let Some(release) = &model.hold_final_answer {
                        release.notified().await;
                    }
                    said("that is all")
                }
            }
        }
    };
    let id = format!("resp_{:x}", rand::random::<u64>());
    let usage = json!({ "input_tokens": 1, "output_tokens": 1, "total_tokens": 2,
        "input_tokens_details": { "cached_tokens": 0 }, "output_tokens_details": { "reasoning_tokens": 0 } });
    let events = [
        json!({ "type": "response.created", "response": { "id": id } }),
        json!({ "type": "response.output_item.added", "output_index": 0, "item": item }),
        json!({ "type": "response.output_item.done", "output_index": 0, "item": item }),
        json!({ "type": "response.completed", "response": { "id": id, "status": "completed", "usage": usage } }),
    ];
    let text: String = events.iter().map(|event| format!("data: {event}\n\n")).collect();
    ([(header::CONTENT_TYPE, "text/event-stream")], text)
}

fn said(text: &str) -> Value {
    json!({ "type": "message", "id": format!("msg_{:x}", rand::random::<u64>()), "role": "assistant", "status": "completed",
        "content": [{ "type": "output_text", "text": text, "annotations": [] }] })
}

fn called(tool: &str, arguments: Value) -> Value {
    json!({ "type": "function_call", "call_id": format!("call_{:x}", rand::random::<u64>()), "namespace": "mcp__ragon_browser",
        "name": tool, "arguments": arguments.to_string() })
}

/// The reference the snapshot gave the page's button.
fn reference(page: &str) -> Option<String> {
    let (_, rest) = page.split_once("button \\\"Delete everything\\\"").or_else(|| page.split_once("Delete everything"))?;
    let (_, rest) = rest.split_once("[ref=")?;
    Some(rest.split_once(']')?.0.to_string())
}

async fn listen(app: Router) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    port
}

/// One client of `ragon web` or of the app-server itself: requests by id, everything else kept.
struct Client {
    out: mpsc::UnboundedSender<Value>,
    answers: mpsc::UnboundedReceiver<Value>,
    /// The browser's questions this client was shown.
    questions: Arc<AtomicUsize>,
    /// Whether it says yes to them, as a client that never had the phone's proof can.
    forges: Arc<AtomicBool>,
    next: u64,
}

impl Client {
    /// `tab`: the frames of a page of `ragon web`; otherwise the app-server's own protocol.
    fn new<S>(socket: tokio_tungstenite::WebSocketStream<S>, tab: bool) -> Client
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let (mut sink, mut stream) = socket.split();
        let (out, mut outgoing) = mpsc::unbounded_channel::<Value>();
        let (answered, answers) = mpsc::unbounded_channel();
        let questions = Arc::new(AtomicUsize::new(0));
        let forges = Arc::new(AtomicBool::new(false));
        tokio::spawn(async move {
            let mut call = 0;
            while let Some(message) = outgoing.recv().await {
                call += 1;
                let frame = match tab {
                    true if message["type"] == "work/start" => json!({ "call": call, "message": message }),
                    true => json!({ "call": call, "message": { "type": "work/send", "message": message } }),
                    false => message,
                };
                if sink.send(Message::Text(frame.to_string().into())).await.is_err() {
                    return;
                }
            }
        });
        let (counted, forging, reply) = (questions.clone(), forges.clone(), out.clone());
        tokio::spawn(async move {
            while let Some(Ok(frame)) = stream.next().await {
                let Message::Text(text) = frame else { continue };
                let frame: Value = serde_json::from_str(text.as_str()).unwrap();
                let message = match frame.pointer("/event/channel").and_then(Value::as_str) {
                    Some("work://message") => frame["event"]["payload"].clone(),
                    _ => frame,
                };
                if message["method"] == QUESTION {
                    counted.fetch_add(1, Ordering::SeqCst);
                    if forging.load(Ordering::SeqCst) {
                        let _ = reply.send(json!({ "id": message["id"], "result": { "action": "accept", "content": { "decision": "once" } } }));
                    }
                } else if message.get("method").is_none() {
                    let _ = answered.send(message);
                }
            }
        });
        Client { out, answers, questions, forges, next: 0 }
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        self.out.send(json!({ "id": self.next, "method": method, "params": params })).unwrap();
        loop {
            let answer = tokio::time::timeout(WAIT, self.answers.recv()).await.unwrap_or_else(|_| panic!("no answer to {method}")).unwrap();
            if answer["id"] == json!(self.next) {
                assert!(answer.get("error").is_none(), "{method}: {answer}");
                return answer["result"].clone();
            }
            // `ragon web`'s own refusal of a message comes as the answer to the call.
            assert!(answer.get("answer").is_none() || answer.get("error").is_none(), "{method}: {answer}");
        }
    }

    async fn greet(&mut self) {
        self.request("initialize", json!({ "clientInfo": { "name": "stand-in", "title": null, "version": "1" } })).await;
        self.out.send(json!({ "method": "initialized" })).unwrap();
    }
}

struct Node {
    _base: tempfile::TempDir,
    config: Config,
    server: Arc<Server>,
    seen: Arc<Mutex<Vec<Vec<String>>>>,
    /// The presses that reached the page.
    pressed: Arc<AtomicUsize>,
    inbound: mpsc::UnboundedSender<Inbound>,
    telegram: mpsc::UnboundedReceiver<Outbound>,
    _events: mpsc::UnboundedSender<Value>,
}

impl Drop for Node {
    fn drop(&mut self) {
        let log = std::fs::read_to_string(&self.config.launch.log).unwrap_or_default();
        if std::thread::panicking() {
            eprintln!("app-server.log:\n{}", log.lines().rev().take(40).collect::<Vec<_>>().join("\n"));
            eprintln!("the model saw: {:#?}", self.seen.lock().unwrap());
        }
    }
}

/// The node with `[features] remote_browser_approvals` at `on`; None without the built parts.
async fn node(tag: &str, on: bool, hold_final_answer: Option<Arc<Notify>>) -> Option<Node> {
    let input = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    let (Some(ragon), Some(chromium)) = (input("RAGON_BIN"), input("RAGON_BROWSER_EXECUTABLE")) else {
        assert!(
            !std::env::var("RAGON_RELEASE_GATE").is_ok_and(|value| value == "1"),
            "RAGON_RELEASE_GATE=1 requires RAGON_BIN and RAGON_BROWSER_EXECUTABLE"
        );
        eprintln!("skipped: RAGON_BIN and RAGON_BROWSER_EXECUTABLE are not both set");
        return None;
    };
    let cache = PathBuf::from(std::env::var_os("HOME").unwrap()).join(".cache");
    std::fs::create_dir_all(&cache).unwrap();
    let fixture = tempfile::Builder::new()
        .prefix(&format!("rgb-{tag}-"))
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(cache)
        .unwrap();
    let base = fixture.path();
    let home = base.join("home");
    // As an installation makes them: the browser refuses folders that others can write to.
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(home.join("browser/bin")).unwrap();
    std::fs::write(home.join("config.toml"), format!("[features]\nremote_browser_approvals = {on}\n")).unwrap();
    // The browser is found where `ragon-admin browser install` puts it, as on a node.
    std::os::unix::fs::symlink(chromium, home.join("browser/bin/chromium")).unwrap();

    let pressed = Arc::new(AtomicUsize::new(0));
    let page = Router::new()
        .route(
            "/",
            get(|| async { Html("<title>Files</title><form method=post action=/delete><button>Delete everything</button></form>") }),
        )
        .route(
            "/delete",
            post(|State(pressed): State<Arc<AtomicUsize>>| async move {
                pressed.fetch_add(1, Ordering::SeqCst);
                Html("<title>Gone</title>Everything is gone.")
            }),
        )
        .with_state(pressed.clone());
    let model = Model { page: format!("http://127.0.0.1:{}/", listen(page).await), hold_final_answer: hold_final_answer.clone(), ..Model::default() };
    let seen = model.seen.clone();
    let model = listen(Router::new().route("/v1/models", get(models)).route("/v1/responses", post(respond)).with_state(model)).await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = auth::state_dir(&home);
    let env = [
        ("HOME", base.display().to_string()),
        ("CODEX_HOME", home.display().to_string()),
        ("DREAMFERENCE_VLLM_HOST", format!("http://127.0.0.1:{model}")),
        ("DREAMFERENCE_CONFIG_PATH", base.join("none.toml").display().to_string()),
        ("DREAMFERENCE_RAGON_GMAIL", "false".into()),
        ("NO_COLOR", "1".into()),
    ];
    let launch = Launch {
        ragon: ragon.into(),
        env: env.into_iter().map(|(name, value)| (name.to_string(), value)).collect(),
        log: state.join("app-server.log"),
    };
    let config = Config { launch, ..Config::for_test(base, home.clone(), port) };
    let server = Server::new(config.clone()).unwrap();
    std::fs::write(state.join("server.json"), json!({ "port": port }).to_string()).unwrap();
    tokio::spawn(server::serve(server.clone(), vec![listener], std::future::pending::<()>()));

    // The hub as `ragon chat` runs it (cli.rs): its own link carries the bridge's session.
    let (agent, commands) = AgentHandle::channel();
    let (events, mut from_link) = mpsc::unbounded_channel::<Value>();
    let (to_hub, events_rx) = mpsc::unbounded_channel::<Value>();
    tokio::spawn(ragon_chat::agent::run_link(WebTarget { state, ragon: None, key: None }, commands, events.clone()));
    let mut hub_config = HubConfig::new(base.join("chat"));
    if hold_final_answer.is_some() {
        // Let this test reach the browser's own timeout before the bridge stops the turn.
        hub_config.settings.answer_budget = None;
    }
    hub_config.browser_home = Some(home);
    std::fs::create_dir_all(&hub_config.dir).unwrap();
    let mut hub = Hub::new(hub_config, agent, Box::new(|| false));
    let (out, telegram) = mpsc::unbounded_channel();
    hub.add_adapter("telegram", out);
    let (inbound, inbound_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events_rx));
    // The first event says that the link is up. A message that comes before the hub has dealt with
    // it is taken for one that was running when a connection broke.
    let up = tokio::time::timeout(WAIT, from_link.recv()).await.expect("the hub's link did not come up").unwrap();
    to_hub.send(up).unwrap();
    tokio::spawn(async move {
        while let Some(event) = from_link.recv().await {
            let _ = to_hub.send(event);
        }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    Some(Node { _base: fixture, config, server, seen, pressed, inbound, telegram, _events: events })
}

impl Node {
    fn say(&self, text: &str) {
        self.inbound.send(Inbound::Text { chat: CHAT.into(), text: text.into() }).unwrap();
    }

    /// What the phone shows next that `pick` wants.
    async fn shown<T>(&mut self, what: &str, pick: impl Fn(&Outbound) -> Option<T>) -> T {
        loop {
            let out = tokio::time::timeout(WAIT, self.telegram.recv()).await.unwrap_or_else(|_| panic!("the phone was not shown {what}")).unwrap();
            eprintln!("phone: {out:?}");
            assert!(!format!("{out:?}").contains("not reachable"), "waiting for {what}: {out:?}");
            if let Some(found) = pick(&out) {
                return found;
            }
        }
    }

    async fn asked(&mut self) -> (String, Vec<String>) {
        self.shown("a question", |out| match out {
            Outbound::Approval { id, options, .. } => Some((id.clone(), options.clone())),
            _ => None,
        })
        .await
    }

    /// The answer; a question on the way to it fails the test.
    async fn answered(&mut self) -> String {
        self.shown("an answer", |out| match out {
            Outbound::Message { markdown, .. } => Some(markdown.clone()),
            Outbound::Approval { .. } => panic!("an unexpected question: {out:?}"),
            _ => None,
        })
        .await
    }

    fn press(&self, id: String, choice: usize) {
        self.inbound.send(Inbound::Answer { chat: CHAT.into(), approval: id, choice }).unwrap();
    }

    fn pressed(&self) -> usize {
        self.pressed.load(Ordering::SeqCst)
    }

    /// What the model was told last.
    fn last(&self) -> Vec<String> {
        self.seen.lock().unwrap().last().cloned().expect("the model was asked")
    }

    /// The owner's page in a browser: a session of `ragon web` that is no bridge's.
    async fn tab(&self) -> Client {
        let port = self.config.port;
        let cookie = format!("{}={}", auth::SESSION_COOKIE, self.server.mint_internal_session());
        let mut request = format!("ws://127.0.0.1:{port}/ws").into_client_request().unwrap();
        request.headers_mut().insert(header::ORIGIN, format!("http://127.0.0.1:{port}").parse().unwrap());
        request.headers_mut().insert(header::COOKIE, cookie.parse().unwrap());
        let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (socket, _) = tokio_tungstenite::client_async(request, stream).await.unwrap();
        let mut tab = Client::new(socket, true);
        tab.out.send(json!({ "type": "work/start" })).unwrap();
        tab.greet().await;
        tab
    }

    /// A client on the app-server's own socket, past `ragon web`.
    async fn direct(&self) -> Client {
        let app_server = AppServer::new(self.config.socket.clone(), self.config.launch.clone());
        let mut direct = Client::new(app_server.connect_once().await.unwrap(), false);
        direct.greet().await;
        direct
    }

    /// Waits until the model has been told `count` things after `asks` requests about the button.
    async fn told(&self, after: usize, count: usize) -> Vec<String> {
        for _ in 0..WAIT.as_millis() / 100 {
            if let Some(outputs) = self.seen.lock().unwrap().iter().skip(after).find(|outputs| outputs.len() == count) {
                return outputs.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the model was not told {count} things");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phones_turn_browses_and_only_the_phone_can_say_yes() {
    let Some(mut node) = node("on", true, None).await else { return };
    node.say("Say hello");
    assert_eq!(node.answered().await, "hello");
    // The owner's page and a client on the socket itself follow the phone's conversation.
    let mut tab = node.tab().await;
    let threads = tab.request("thread/loaded/list", json!({})).await;
    let thread = threads["data"][0].as_str().unwrap_or_else(|| panic!("no thread: {threads}")).to_string();
    tab.request("thread/resume", json!({ "threadId": thread })).await;
    let mut direct = node.direct().await;
    direct.request("thread/resume", json!({ "threadId": thread })).await;

    // Allowed on the phone: the button is pressed once, and not before the answer.
    node.say(PRESS);
    let (id, options) = node.asked().await;
    assert_eq!(options.first().map(String::as_str), Some("Allow once"), "{options:?}");
    assert_eq!(options.last().map(String::as_str), Some("Deny"), "{options:?}");
    assert_eq!(node.pressed(), 0, "pressed before the phone answered");
    node.press(id, 0);
    assert_eq!(node.answered().await, "that is all");
    assert_eq!(node.pressed(), 1, "{:?}", node.last());
    assert_eq!(direct.questions.load(Ordering::SeqCst), 1, "the question did go out to the thread's clients");

    // Denied on the phone.
    node.say(PRESS);
    let (id, options) = node.asked().await;
    node.press(id, options.len() - 1);
    assert_eq!(node.answered().await, "that is all");
    assert_eq!(node.pressed(), 1, "{:?}", node.last());

    // A yes from a client that is not the phone.
    direct.forges.store(true, Ordering::SeqCst);
    node.say(PRESS);
    node.asked().await;
    assert_eq!(node.answered().await, "that is all");
    assert_eq!(direct.questions.load(Ordering::SeqCst), 3);
    assert_eq!(node.pressed(), 1, "a yes without the phone's proof pressed the button: {:?}", node.last());

    // A turn the page starts in the phone's conversation gets no browser.
    let before = node.seen.lock().unwrap().len();
    tab.request("turn/start", json!({ "threadId": thread, "input": [{ "type": "text", "text": PRESS }] })).await;
    let told = node.told(before, 1).await;
    assert!(told[0].contains("only for messages sent from the phone"), "{told:?}");
    assert_eq!(node.pressed(), 1);

    // Nor does a conversation of the page's own, and no question ever reached the page.
    let before = node.seen.lock().unwrap().len();
    let own = tab.request("thread/start", json!({})).await["thread"]["id"].clone();
    tab.request("turn/start", json!({ "threadId": own, "input": [{ "type": "text", "text": PRESS }] })).await;
    let told = node.told(before, 1).await;
    assert!(told[0].contains(NO_TOOL), "the page's own thread has the browser: {told:?}");
    assert_eq!(node.pressed(), 1);
    assert_eq!(tab.questions.load(Ordering::SeqCst), 0, "the browser's question reached a page");
    node.server.app_server.stop_child().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_switch_off_a_phones_turn_has_no_browser() {
    let Some(mut node) = node("off", false, None).await else { return };
    node.say(PRESS);
    assert_eq!(node.answered().await, "there is no such page");
    let told = node.last();
    assert!(told.len() == 1 && told[0].contains(NO_TOOL), "{told:?}");
    assert_eq!(node.pressed(), 0);
    node.server.app_server.stop_child().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_timeout_closes_the_phone_question_before_the_turn_finishes() {
    let release = Arc::new(Notify::new());
    let Some(mut node) = node("timeout", true, Some(release.clone())).await else { return };
    node.say(PRESS);
    let (id, options) = node.asked().await;
    assert_eq!(options.first().map(String::as_str), Some("Allow once"));

    // Keep the turn open after the tool reports refusal so turn cleanup cannot mask this bug.
    let closed = tokio::time::timeout(Duration::from_secs(330), async {
        while let Some(out) = node.telegram.recv().await {
            if let Outbound::ApprovalClosed { id: closed, outcome, .. } = out {
                assert_eq!(closed, id);
                return outcome;
            }
        }
        panic!("phone disconnected while the question was open");
    })
    .await
    .expect("the phone kept the question open after the browser timed out");
    assert_eq!(closed, "Declined: no answer in time.");

    node.press(id, 0);
    let notice = node
        .shown("the expired request notice", |out| match out {
            Outbound::Notice { text, .. } => Some(text.clone()),
            Outbound::ApprovalClosed { outcome, .. } => panic!("a late answer closed the request again: {outcome}"),
            _ => None,
        })
        .await;
    assert_eq!(notice, "That request is no longer open.");

    let told = node.told(0, 2).await;
    assert!(told[1].contains("needs approval; nothing was sent"), "{told:?}");
    assert_eq!(node.pressed(), 0);
    release.notify_one();
    assert_eq!(node.answered().await, "that is all");
    node.server.app_server.stop_child().await;
}
