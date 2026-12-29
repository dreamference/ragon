//! `ragon chat wechat` on a node with accounts, against the real `ragon web` and the real accounts
//! service. The shipped adapter (`Poller` + `Renderer`) and the shipped hub run with the per-binding
//! links `ragon chat` wires (cli.rs), signing in with the binding key the shipped accounts service
//! minted. Only Tencent's iLink server (a loopback stand-in that records what is sent) and the
//! model's app-server socket are stand-ins.
//!
//! Gated like `real_web.rs`: `RAGON_E2E_MESSENGERS=1`.

mod real;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::Uri;
use axum::response::IntoResponse;
use ragon_chat::agent::AgentHandle;
use ragon_chat::agent::WebTarget;
use ragon_chat::bindings::Binding;
use ragon_chat::bindings::Bindings;
use ragon_chat::hub::Hub;
use ragon_chat::hub::HubConfig;
use ragon_chat::store::WechatConfig;
use ragon_chat::wechat_ilink::IlinkApi;
use ragon_chat::wechat_ilink::Poller;
use ragon_chat::wechat_ilink::Renderer;
use ragon_chat::wechat_ilink::SharedRef;
use real::enabled;
use real::fixture;
use real::next_frame;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

const TOKEN: &str = "ilink-test-bot-token";
const BOT: &str = "bot@im.bot";
const USER: &str = "wxid-alice@im.wechat";

#[derive(Clone, Default)]
struct Ilink {
    /// `getupdates` answers once, then empty batches.
    inbox: Arc<Mutex<Option<Value>>>,
    sent: Arc<Mutex<Vec<Value>>>,
    polled: Arc<AtomicBool>,
}

async fn ilink(State(stand): State<Ilink>, uri: Uri, body: Bytes) -> impl IntoResponse {
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    match uri.path() {
        "/ilink/bot/getupdates" => {
            stand.polled.store(true, Ordering::SeqCst);
            let cursor = body["get_updates_buf"].as_str().unwrap_or_default().to_string();
            let answer = stand.inbox.lock().unwrap().take();
            match answer {
                Some(batch) => axum::Json(batch),
                None => {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    axum::Json(json!({ "ret": 0, "msgs": [], "get_updates_buf": cursor }))
                }
            }
        }
        "/ilink/bot/sendmessage" => {
            stand.sent.lock().unwrap().push(body);
            axum::Json(json!({ "ret": 0 }))
        }
        _ => axum::Json(json!({ "ret": 0 })),
    }
}

fn message(id: u64, from: &str, text: &str) -> Value {
    json!({ "message_id": id, "message_type": 1, "from_user_id": from, "to_user_id": BOT, "context_token": format!("ctx-{id}"),
            "item_list": [{ "type": 1, "text_item": { "text": text } }] })
}

fn texts(stand: &Ilink) -> Vec<(String, String)> {
    stand.sent.lock().unwrap().iter().map(|b| (b["msg"]["to_user_id"].as_str().unwrap_or_default().to_string(), b["msg"]["item_list"][0]["text_item"]["text"].as_str().unwrap_or_default().to_string())).collect()
}

/// WeChat on an accounts node: `alice`'s WeChat id is bound to her account's key; a stranger is not.
async fn start(fx: &real::Fixture, stand: &Ilink) -> mpsc::UnboundedSender<ragon_chat::hub::Inbound> {
    let app = Router::new().fallback(ilink).with_state(stand.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = fx.dir.join("chat");
    std::fs::create_dir_all(&home).unwrap();
    let config = WechatConfig { bot_token: TOKEN.into(), ilink_bot_id: BOT.into(), baseurl: root.clone(), binder: USER.into(), consented: 1_700_000_000, users: vec![USER.into()] };
    config.save(&home).unwrap();
    let mut bindings = Bindings::default();
    bindings.bind("wechat", USER, Binding { username: "alice".into(), key: fx.key("alice"), chat: format!("wechat:{USER}") });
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
    hub.add_adapter("wechat", out_tx);
    let (inbound, inbound_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events_rx));
    std::mem::forget(events);
    let api = IlinkApi::new(&root, TOKEN);
    let shared: SharedRef = Arc::default();
    // Both know that the node has accounts, as in `ragon chat wechat`: an answer goes only to whom the poller admitted.
    tokio::spawn(Renderer::new(api.clone(), home.clone(), shared.clone()).with_accounts(true).run(out_rx));
    let poller = Poller::new(api, &config, home, inbound.clone(), shared).with_accounts(true);
    tokio::spawn(poller.run());
    // The links sign in first (see real_web.rs).
    tokio::time::sleep(Duration::from_secs(3)).await;
    inbound
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wechat_message_of_a_bound_user_becomes_a_turn_on_the_account_and_the_answer_goes_back_to_wechat() {
    if !enabled() {
        return;
    }
    let mut fx = fixture("wechat", "alice").await;
    let stand = Ilink::default();
    let _inbound = start(&fx, &stand).await;
    *stand.inbox.lock().unwrap() = Some(json!({ "ret": 0, "msgs": [message(1, "stranger@im.wechat", "let me in"), message(2, USER, "what is 2+2?")], "get_updates_buf": "c1", "longpolling_timeout_ms": 1000 }));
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
        // The events are played again after each later frame: the hub resumes the thread (which
        // subscribes it) only when the link's `connected` reaches it, possibly after the turn began.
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
        if played && texts(&stand).iter().any(|(to, text)| to == USER && text.contains("The answer is 4.")) {
            break;
        }
    }
    assert!(turned, "no turn/start reached the app-server");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !texts(&stand).iter().any(|(to, text)| to == USER && text.contains("The answer is 4.")) {
        assert!(tokio::time::Instant::now() < deadline, "the answer never reached WeChat: {:?}", texts(&stand));
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(texts(&stand).iter().all(|(to, _)| to != "stranger@im.wechat"), "the stranger was answered: {:?}", texts(&stand));
}
