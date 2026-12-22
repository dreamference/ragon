//! `ragon chat` KakaoTalk on a node with accounts, against the real `ragon web` and the real accounts
//! service. The shipped adapter (`Poller` + `Renderer`) and the shipped hub run with the per-binding
//! links `ragon chat` wires (cli.rs), signing in with the binding key the shipped accounts service
//! minted. Only Kakao's callback receiver (a loopback stand-in that records what is posted) and the
//! model's app-server socket are stand-ins; the skill request goes into the shipped handler (the
//! hooks listener's TLS front is tests/kakao.rs). cli.rs gives the hub the adapter's inbound channel
//! through a crate-private entry, so here a task forwards that channel.
//!
//! Gated like `real_web.rs`: `RAGON_E2E_MESSENGERS=1`.

mod real;

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::routing::post;
use axum::extract::State;
use ragon_chat::agent::AgentHandle;
use ragon_chat::agent::WebTarget;
use ragon_chat::bindings::Binding;
use ragon_chat::bindings::Bindings;
use ragon_chat::hub::Hub;
use ragon_chat::hub::HubConfig;
use ragon_chat::kakao::Kakao;
use ragon_chat::kakao::KakaoConfig;
use ragon_chat::kakao::Options;
use real::enabled;
use real::fixture;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

const BOT: &str = "kakao-bot-1";
const USER: &str = "alice-botuserkey";
const STRANGER: &str = "stranger-botuserkey";

/// Kakao's callback receiver: records every POST.
type Posts = Arc<Mutex<Vec<Value>>>;

async fn callback(State(posts): State<Posts>, Json(body): Json<Value>) -> &'static str {
    posts.lock().unwrap().push(body);
    "ok"
}

fn skill(user: &str, utterance: &str, callback: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "bot": { "id": BOT, "name": "Ragon" },
        "intent": { "id": "i1", "name": "fallback" },
        "action": { "id": "a1", "name": "ragon", "params": {}, "detailParams": {}, "clientExtra": {} },
        "userRequest": { "block": { "id": "b1", "name": "fallback" }, "user": { "id": user, "type": "botUserKey", "properties": {} },
                         "utterance": utterance, "timezone": "Asia/Seoul", "lang": "ko", "callbackUrl": callback },
        "contexts": [],
    }))
    .unwrap()
}

fn posted(posts: &Posts) -> String {
    posts.lock().unwrap().iter().map(|b| b.to_string()).collect::<Vec<_>>().join("\n")
}

/// `alice`'s botUserKey is bound to her account's key; a stranger's is not. Returns the adapter's
/// handler and the callback receiver's port.
async fn start(fx: &real::Fixture, posts: &Posts) -> (ragon_chat::hooks::Handler, u16) {
    let app = Router::new().route("/cb/{n}", post(callback)).with_state(posts.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = fx.dir.join("chat");
    std::fs::create_dir_all(&home).unwrap();
    let mut config = KakaoConfig::new(BOT);
    config.consented = 1_700_000_000;
    config.users.insert(USER.to_string());
    config.save(&home).unwrap();
    let mut bindings = Bindings::default();
    bindings.bind("kakao", USER, Binding { username: "alice".into(), key: fx.key("alice"), chat: format!("kakao:{USER}") });
    bindings.save(&home).unwrap();
    let (owner, owner_commands) = AgentHandle::channel();
    let (owner_events, _keep) = mpsc::unbounded_channel();
    std::mem::forget(_keep);
    tokio::spawn(ragon_chat::agent::run_link(WebTarget { state: fx.state.clone(), ragon: None, key: None }, owner_commands, owner_events));
    let (events, events_rx) = mpsc::unbounded_channel::<Value>();
    let (user_events, state) = (events.clone(), fx.state.clone());
    let mut hub = Hub::new(HubConfig::new(home.clone()), owner, Box::new(|| false))
        .with_owner_account(Box::new(|| Some("alice".to_string())))
        .with_user_links(Box::new(move |key| {
            let (agent, commands) = AgentHandle::channel();
            tokio::spawn(ragon_chat::agent::run_link(WebTarget { state: state.clone(), ragon: None, key: Some(key.to_string()) }, commands, user_events.clone()));
            agent
        }));
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    hub.add_adapter("kakao", out_tx);
    let (inbound, inbound_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events_rx));
    std::mem::forget(events);
    let mut options = Options::new(&config);
    options.accounts = true;
    options.tick = Duration::from_millis(100);
    options.callback_ok = Arc::new(move |url| url.scheme() == "http" && url.host_str() == Some("127.0.0.1") && url.port() == Some(port));
    options.client = Some(ragon_chat::kakao::client_builder().no_proxy().build().unwrap());
    let (tx, mut rx) = mpsc::channel(ragon_chat::kakao::INBOUND_CAPACITY);
    let adapter = Kakao::new(home, &config, tx, options);
    let handler = adapter.handler();
    tokio::spawn(adapter.run(out_rx));
    tokio::spawn(async move {
        while let Some(message) = rx.recv().await {
            if inbound.send(message).is_err() {
                return;
            }
        }
    });
    // The links sign in first (see real_web.rs).
    tokio::time::sleep(Duration::from_secs(3)).await;
    (handler, port)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kakao_request_of_a_bound_user_becomes_a_turn_on_the_account_and_the_answer_comes_back_by_callback() {
    if !enabled() {
        return;
    }
    let mut fx = fixture("kakao", "alice").await;
    let posts: Posts = Arc::default();
    let (handler, port) = start(&fx, &posts).await;
    let url = format!("http://127.0.0.1:{port}/cb/1");
    // A stranger is turned away at the gate: nothing reaches the app-server.
    let stranger = handler(skill(STRANGER, "let me in", &format!("http://127.0.0.1:{port}/cb/0"))).await;
    assert!(!String::from_utf8_lossy(&stranger.unwrap_or_default()).contains("useCallback\":true"), "the stranger got a turn");
    let first = handler(skill(USER, "what is 2+2?", &url)).await.expect("the bound user's request is answered");
    let first: Value = serde_json::from_slice(&first).unwrap();
    assert_eq!(first["useCallback"], json!(true), "{first}");
    let (mut turned, mut played, mut plays) = (false, false, 0);
    // The hub also resumes the thread after the turn started: every frame is answered.
    for _ in 0..30 {
        let Ok((frame, reply)) = tokio::time::timeout(Duration::from_secs(8), fx.frames.recv()).await.map(|f| f.unwrap()) else {
            break;
        };
        let result = match frame["method"].as_str() {
            Some("thread/start") => json!({ "thread": { "id": "th-1" } }),
            Some("thread/turns/list") => json!({ "data": [] }),
            Some("turn/start") => {
                assert_eq!(frame["params"]["input"][0]["text"], "what is 2+2?", "{frame}");
                turned = true;
                json!({ "turn": { "id": "tu-1" } })
            }
            _ => json!({}),
        };
        reply.send(json!({ "id": frame["id"], "result": result })).unwrap();
        if turned && plays < 3 && frame["method"] != "turn/start" || turned && !played {
            played = true;
            plays += 1;
            for payload in [
                json!({ "method": "turn/started", "params": { "threadId": "th-1", "turn": { "id": "tu-1" } } }),
                json!({ "method": "item/agentMessage/delta", "params": { "threadId": "th-1", "delta": "The answer is 4." } }),
                json!({ "method": "turn/completed", "params": { "threadId": "th-1", "turn": { "status": "completed" } } }),
            ] {
                reply.send(payload).unwrap();
            }
        }
        if played && posted(&posts).contains("The answer is 4.") {
            break;
        }
    }
    assert!(turned, "no turn/start reached the app-server");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !posted(&posts).contains("The answer is 4.") {
        assert!(tokio::time::Instant::now() < deadline, "the answer never reached the Kakao callback: {}", posted(&posts));
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(!posted(&posts).contains("let me in"));
}
