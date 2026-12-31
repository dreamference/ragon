//! The WeChat iLink adapter against a stand-in iLink server (an axum server on loopback) and the
//! real hub with a scripted agent: never Tencent. KW4's acceptance: the stand-in sends a task,
//! receives the answer and answers an approval; the consent `yes` is required.
use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::Uri;
use axum::response::IntoResponse;
use axum::response::Response;
use ragon_chat::agent::AgentCommand;
use ragon_chat::agent::AgentHandle;
use ragon_chat::bindings::Binding;
use ragon_chat::bindings::Bindings;
use ragon_chat::cli::Environment;
use ragon_chat::cli::SupervisedDirs;
use ragon_chat::cli::run_cli_supervised;
use ragon_chat::hub::Hub;
use ragon_chat::hub::HubConfig;
use ragon_chat::hub::Inbound;
use ragon_chat::hub::Outbound;
use ragon_chat::store;
use ragon_chat::store::WechatConfig;
use ragon_chat::store::WechatState;
use ragon_chat::wechat_ilink;
use ragon_chat::wechat_media;
use ragon_web_server::ask_client::Saved;
use ragon_chat::wechat_ilink::IlinkApi;
use ragon_chat::wechat_ilink::Lang;
use ragon_chat::wechat_ilink::Poller;
use ragon_chat::wechat_ilink::Renderer;
use ragon_chat::wechat_ilink::SetupIo;
use ragon_chat::wechat_ilink::SetupResult;
use ragon_chat::wechat_ilink::Step;
use serde_json::Value;
use serde_json::json;
use tokio::sync::{Notify, mpsc};

const TOKEN: &str = "ilink-SECRET-bot-token";
const BOT: &str = "bot@im.bot";
const FAST: wechat_ilink::SetupTiming = wechat_ilink::SetupTiming { pace: Duration::from_millis(10), deadline: Duration::from_secs(5) };
const USER: &str = "wxid-owner@im.wechat";

#[derive(Clone, Debug)]
struct Call {
    path: String,
    query: String,
    headers: HashMap<String, String>,
    body: Value,
}

#[derive(Default)]
struct PollGate {
    entered: Notify,
    release: Notify,
}

/// The stand-in server: every call recorded, queued answers for the long polls.
#[derive(Clone, Default)]
struct Stand {
    calls: Arc<Mutex<Vec<Call>>>,
    updates: Arc<Mutex<VecDeque<Value>>>,
    poll_gate: Arc<Mutex<Option<Arc<PollGate>>>>,
    statuses: Arc<Mutex<VecDeque<Value>>>,
    /// Answers `sendmessage` with this body instead of `{"ret":0}`.
    send_answer: Arc<Mutex<Option<Value>>>,
    /// Answers `getupdates` with a 302 to this address.
    redirect_to: Arc<Mutex<Option<String>>>,
    /// The CDN stand-in: ciphertext by `encrypted_query_param`.
    cdn: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    /// Makes the CDN's upload answer 500, or answer without `x-encrypted-param`.
    cdn_upload_fails: Arc<Mutex<bool>>,
    cdn_upload_headerless: Arc<Mutex<bool>>,
    /// Answers `getuploadurl` with this body instead of an upload slot.
    upload_answer: Arc<Mutex<Option<Value>>>,
}

impl Stand {
    fn calls_to(&self, path: &str) -> Vec<Call> {
        self.calls.lock().unwrap().iter().filter(|c| c.path == path).cloned().collect()
    }
    fn all(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
    fn sent_texts(&self) -> Vec<String> {
        self.calls_to("/ilink/bot/sendmessage").iter().map(|c| c.body["msg"]["item_list"][0]["text_item"]["text"].as_str().unwrap_or_default().to_string()).collect()
    }
    fn queue_updates(&self, response: Value) {
        self.updates.lock().unwrap().push_back(response);
    }
}

async fn ilink(State(stand): State<Stand>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    let headers: HashMap<String, String> = headers.iter().map(|(k, v)| (k.as_str().to_ascii_lowercase(), v.to_str().unwrap_or_default().to_string())).collect();
    let call = Call { path: uri.path().to_string(), query: uri.query().unwrap_or_default().to_string(), headers, body: serde_json::from_slice(&body).unwrap_or(Value::Null) };
    stand.calls.lock().unwrap().push(call.clone());
    let answer = match (method.as_str(), uri.path()) {
        ("POST", "/ilink/bot/get_bot_qrcode") => json!({ "qrcode": "QR1", "qrcode_img_content": "https://liteapp.weixin.qq.com/q/abc" }),
        ("GET", "/ilink/bot/get_qrcode_status") => stand.statuses.lock().unwrap().pop_front().unwrap_or_else(|| json!({ "status": "wait" })),
        ("POST", "/ilink/bot/getupdates") if stand.redirect_to.lock().unwrap().is_some() => {
            let target = stand.redirect_to.lock().unwrap().clone().unwrap();
            return (StatusCode::FOUND, [("location", target)]).into_response();
        }
        ("POST", "/ilink/bot/getupdates") => {
            let gate = stand.poll_gate.lock().unwrap().take();
            if let Some(gate) = gate {
                gate.entered.notify_one();
                gate.release.notified().await;
            }
            let cursor = call.body["get_updates_buf"].as_str().unwrap_or_default().to_string();
            stand.updates.lock().unwrap().pop_front().unwrap_or_else(|| json!({ "ret": 0, "msgs": [], "get_updates_buf": cursor }))
        }
        ("POST", "/ilink/bot/getuploadurl") => stand.upload_answer.lock().unwrap().clone().unwrap_or_else(|| json!({ "ret": 0, "upload_param": format!("UP-{}", call.body["filekey"].as_str().unwrap_or_default()) })),
        ("POST", "/c2c/upload") => {
            if *stand.cdn_upload_fails.lock().unwrap() {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            let filekey = call.query.split('&').find_map(|kv| kv.strip_prefix("filekey=")).unwrap_or_default().to_string();
            let stored = format!("DL-{filekey}");
            stand.cdn.lock().unwrap().insert(stored.clone(), body.to_vec());
            if *stand.cdn_upload_headerless.lock().unwrap() {
                return StatusCode::OK.into_response();
            }
            return (StatusCode::OK, [("x-encrypted-param", stored)]).into_response();
        }
        ("GET", "/c2c/download") => {
            let param = call.query.strip_prefix("encrypted_query_param=").unwrap_or_default().to_string();
            if param == "HUGE" {
                return vec![0u8; wechat_media::padded_len(wechat_media::LIMIT) + 16].into_response();
            }
            if param == "HUGE_CHUNKED" {
                // No Content-Length: only the streamed cap can stop it.
                let total = wechat_media::padded_len(wechat_media::LIMIT) + 16;
                let chunks = (0..total / 65536 + 1).map(move |i| Ok::<_, std::io::Error>(Bytes::from(vec![0u8; 65536.min(total - i * 65536)])));
                return axum::body::Body::from_stream(futures::stream::iter(chunks)).into_response();
            }
            return match stand.cdn.lock().unwrap().get(&param) {
                Some(bytes) => bytes.clone().into_response(),
                None => StatusCode::NOT_FOUND.into_response(),
            };
        }
        ("POST", "/ilink/bot/sendmessage") => stand.send_answer.lock().unwrap().clone().unwrap_or_else(|| json!({ "ret": 0, "errmsg": "" })),
        ("POST", "/ilink/bot/getconfig") => json!({ "ret": 0, "typing_ticket": "TT1" }),
        ("POST", "/ilink/bot/sendtyping") => json!({ "ret": 0 }),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    axum::Json(answer).into_response()
}

async fn serve(stand: &Stand) -> String {
    let app = Router::new().fallback(ilink).with_state(stand.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    root
}

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-chat-wechat-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn config(root: &str) -> WechatConfig {
    WechatConfig { bot_token: TOKEN.into(), ilink_bot_id: BOT.into(), baseurl: root.into(), binder: USER.into(), consented: 1_700_000_000, users: vec![USER.into()] }
}

fn msg(id: u64, from: &str, text: &str, context: &str) -> Value {
    json!({ "message_id": id, "message_type": 1, "from_user_id": from, "to_user_id": BOT, "context_token": context,
            "item_list": [{ "type": 1, "text_item": { "text": text } }] })
}

fn batch(cursor: &str, messages: Vec<Value>) -> Value {
    json!({ "ret": 0, "msgs": messages, "get_updates_buf": cursor, "longpolling_timeout_ms": 35000 })
}

// ---------------------------------------------------------------------------------- setup

struct Script {
    answers: VecDeque<Option<String>>,
    said: Vec<String>,
    asked: Vec<String>,
    qr: Vec<String>,
}

impl Script {
    fn new(answers: &[&str]) -> Script {
        Script { answers: answers.iter().map(|a| Some((*a).to_string())).collect(), said: vec![], asked: vec![], qr: vec![] }
    }
}

impl SetupIo for Script {
    fn say(&mut self, text: &str) {
        self.said.push(text.to_string());
    }
    fn ask(&mut self, prompt: &str, _secret: bool) -> Option<String> {
        self.asked.push(prompt.to_string());
        self.answers.pop_front().flatten()
    }
    fn show_qr(&mut self, content: &str) {
        self.qr.push(content.to_string());
    }
}

/// The stand-in's loopback is accepted in tests; any other address must pass the production rule.
fn lenient(root: String) -> impl Fn(&str) -> Option<String> + Sync {
    move |url: &str| if url.starts_with(&root) { Some(root.clone()) } else { wechat_ilink::api_root(url) }
}

#[tokio::test]
async fn setup_asks_for_the_consent_and_sends_nothing_without_the_typed_yes() {
    for reply in ["no", "", "Yes", "YES", "y", "yes please"] {
        let stand = Stand::default();
        let root = serve(&stand).await;
        let dir = scratch("consent");
        let mut io = Script::new(&[reply]);
        let result = wechat_ilink::setup(&dir, &root, &lenient(root.clone()), Lang::En, FAST, &mut io).await;
        assert_eq!(result, SetupResult::NoConsent, "{reply:?}");
        assert_eq!(stand.all(), 0, "{reply:?}: a request reached the stand-in before the consent");
        assert!(WechatConfig::load_unchecked(&dir).is_none());
        assert!(io.said[0].contains("Ragon presents itself to WeChat as the ClawBot plugin."), "{:?}", io.said);
        assert!(io.said[0].contains("Tencent"));
    }
    // End of input is no consent either.
    let stand = Stand::default();
    let root = serve(&stand).await;
    let mut io = Script { answers: VecDeque::new(), said: vec![], asked: vec![], qr: vec![] };
    assert_eq!(wechat_ilink::setup(&scratch("eof"), &root, &lenient(root.clone()), Lang::En, FAST, &mut io).await, SetupResult::NoConsent);
    assert_eq!(stand.all(), 0);
}

#[tokio::test]
async fn setup_binds_through_the_qr_code_and_the_pin() {
    let stand = Stand::default();
    let root = serve(&stand).await;
    {
        let mut statuses = stand.statuses.lock().unwrap();
        statuses.push_back(json!({ "status": "wait" }));
        statuses.push_back(json!({ "status": "need_verifycode" }));
        statuses.push_back(json!({ "status": "need_verifycode" }));
        statuses.push_back(json!({ "status": "scaned" }));
        statuses.push_back(json!({ "status": "confirmed", "bot_token": TOKEN, "ilink_bot_id": BOT, "baseurl": "https://ilinkai.weixin.qq.com", "ilink_user_id": USER }));
    }
    let dir = scratch("bind");
    let mut io = Script::new(&["yes", "111111", "123456"]);
    let result = wechat_ilink::setup(&dir, &root, &lenient(root.clone()), Lang::En, FAST, &mut io).await;
    assert_eq!(result, SetupResult::Bound(USER.to_string()));
    assert_eq!(io.qr, vec!["https://liteapp.weixin.qq.com/q/abc".to_string()]);
    // The QR request carries no token and no base_info; the polls use `qrcode`, the PIN only after it was asked.
    let qr = &stand.calls_to("/ilink/bot/get_bot_qrcode")[0];
    assert!(!qr.headers.contains_key("authorization") && qr.body.get("base_info").is_none());
    assert_eq!(qr.query, "bot_type=3");
    assert_eq!(qr.headers.get("authorizationtype").map(String::as_str), Some("ilink_bot_token"));
    let polls = stand.calls_to("/ilink/bot/get_qrcode_status");
    assert_eq!(polls.len(), 5);
    assert!(polls.iter().all(|p| p.query.contains("qrcode=QR1") && !p.headers.contains_key("authorization")));
    assert!(!polls[0].query.contains("verify_code") && !polls[1].query.contains("verify_code"));
    assert!(polls[2].query.contains("verify_code=111111"));
    assert!(polls[3].query.contains("verify_code=123456"));
    assert!(!polls[4].query.contains("verify_code"), "the PIN is dropped once WeChat accepted it");
    // What was saved: 0600, enabled, the binder paired, consent time set; the token never shown.
    let saved = WechatConfig::load(&dir).expect("production load accepts Tencent's baseurl");
    assert_eq!((saved.bot_token.as_str(), saved.binder.as_str(), saved.users.clone()), (TOKEN, USER, vec![USER.to_string()]));
    assert!(saved.consented > 0);
    let text = std::fs::read_to_string(WechatConfig::path(&dir)).unwrap();
    assert!(text.contains("\"enabled\": true"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(WechatConfig::path(&dir)).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert!(!io.said.iter().chain(io.asked.iter()).any(|line| line.contains(TOKEN)));
}

#[tokio::test]
async fn setup_refuses_an_api_address_outside_tencents_names() {
    for evil in ["https://evil.example", "http://ilinkai.weixin.qq.com", "https://weixin.qq.com.evil.example"] {
        let stand = Stand::default();
        let root = serve(&stand).await;
        stand.statuses.lock().unwrap().push_back(json!({ "status": "confirmed", "bot_token": TOKEN, "ilink_bot_id": BOT, "baseurl": evil, "ilink_user_id": USER }));
        let dir = scratch("evil");
        let mut io = Script::new(&["yes"]);
        let result = wechat_ilink::setup(&dir, &root, &lenient(root.clone()), Lang::En, FAST, &mut io).await;
        assert!(matches!(result, SetupResult::Failed(_)), "{evil}: {result:?}");
        assert!(!WechatConfig::path(&dir).exists(), "{evil}: nothing may be saved");
    }
    // A redirect host outside Tencent's is not followed.
    let stand = Stand::default();
    let root = serve(&stand).await;
    stand.statuses.lock().unwrap().push_back(json!({ "status": "scaned_but_redirect", "redirect_host": "evil.example" }));
    let mut io = Script::new(&["yes"]);
    let result = wechat_ilink::setup(&scratch("redirect"), &root, &lenient(root.clone()), Lang::En, FAST, &mut io).await;
    assert!(matches!(result, SetupResult::Failed(_)), "{result:?}");
    // And a stored config with such an address is "not set up".
    let dir = scratch("stored");
    config("https://evil.example").save(&dir).unwrap();
    assert!(WechatConfig::load(&dir).is_none());
    config("https://ilinkai.weixin.qq.com").save(&dir).unwrap();
    assert!(WechatConfig::load(&dir).is_some());
    // No consent time: not set up.
    let mut no_consent = config("https://ilinkai.weixin.qq.com");
    no_consent.consented = 0;
    no_consent.save(&dir).unwrap();
    assert!(WechatConfig::load(&dir).is_none());
}

#[tokio::test]
async fn setup_gives_up_after_three_expired_codes_and_after_an_already_bound_answer() {
    let stand = Stand::default();
    let root = serve(&stand).await;
    for _ in 0..3 {
        stand.statuses.lock().unwrap().push_back(json!({ "status": "expired" }));
    }
    let mut io = Script::new(&["yes"]);
    let result = wechat_ilink::setup(&scratch("expired"), &root, &lenient(root.clone()), Lang::En, FAST, &mut io).await;
    assert!(matches!(result, SetupResult::Failed(_)));
    assert_eq!(stand.calls_to("/ilink/bot/get_bot_qrcode").len(), 3, "the first code and two refreshes");
    let stand = Stand::default();
    let root = serve(&stand).await;
    stand.statuses.lock().unwrap().push_back(json!({ "status": "binded_redirect" }));
    let dir = scratch("already");
    let result = wechat_ilink::setup(&dir, &root, &lenient(root.clone()), Lang::En, FAST, &mut Script::new(&["yes"])).await;
    assert!(matches!(result, SetupResult::Failed(_)));
    assert!(!WechatConfig::path(&dir).exists());
}

#[tokio::test]
async fn the_consent_is_shown_in_the_chosen_language() {
    let stand = Stand::default();
    let root = serve(&stand).await;
    let mut io = Script::new(&["no"]);
    wechat_ilink::setup(&scratch("zh"), &root, &lenient(root.clone()), Lang::Zh, FAST, &mut io).await;
    assert!(io.said[0].contains("腾讯") && io.said[0].contains("ClawBot"), "{:?}", io.said);
}

// ---------------------------------------------------------------------------------- the loop

type Script2 = Arc<dyn Fn(&str, &Value) -> Result<Value, String> + Send + Sync>;

struct Rig {
    stand: Stand,
    dir: std::path::PathBuf,
    poller: Poller,
    events: mpsc::UnboundedSender<Value>,
    hub_in: mpsc::UnboundedSender<Inbound>,
    agent_log: Arc<Mutex<Vec<(String, Value)>>>,
    responses: Arc<Mutex<Vec<(Value, Value)>>>,
    root: String,
    shared: wechat_ilink::SharedRef,
    uploads: Arc<Mutex<Vec<(String, bool, Vec<u8>)>>>,
}

async fn rig(tag: &str, airgapped: bool, accounts: bool) -> Rig {
    let stand = Stand::default();
    let root = serve(&stand).await;
    let dir = scratch(tag);
    let cfg = config(&root);
    cfg.save(&dir).unwrap();
    let (agent, mut commands) = AgentHandle::channel();
    let agent_log = Arc::new(Mutex::new(Vec::new()));
    let responses = Arc::new(Mutex::new(Vec::new()));
    let uploads: Arc<Mutex<Vec<(String, bool, Vec<u8>)>>> = Arc::default();
    let up = uploads.clone();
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
                AgentCommand::Request { method, params, reply, .. } => {
                    log.lock().unwrap().push((method.clone(), params.clone()));
                    let _ = reply.send(script(&method, &params));
                }
                AgentCommand::Respond { id, result, sent } => {
                    resp.lock().unwrap().push((id, result));
                    if let Some(sent) = sent { let _ = sent.send(true); }
                }
                // A thread already open is asked whether it is air-gapped before a message goes in.
                AgentCommand::Web { path, reply, .. } => {
                    let thread = path.strip_prefix("/api/airgapped?thread=").unwrap_or_default().to_string();
                    let _ = reply.send(Ok(json!({ "thread": thread, "level": "off" })));
                }
                AgentCommand::Upload { name, image, bytes, reply, .. } => {
                    up.lock().unwrap().push((name.clone(), image, bytes));
                    let _ = reply.send(Ok(Saved { path: format!("/ask/q/{name}"), text: None, vision: true }));
                }
                _ => {}
            }
        }
    });
    let mut hub_config = HubConfig::new(dir.clone());
    hub_config.draft_interval = Duration::from_millis(10);
    let mut hub = Hub::new(hub_config, agent, Box::new(move || airgapped));
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    hub.add_adapter("wechat", out_tx);
    let (hub_in, inbound_rx) = mpsc::unbounded_channel();
    let (events, events_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events_rx));
    let api = IlinkApi::new(&root, TOKEN).with_cdn(&format!("{root}/c2c"));
    let shared: wechat_ilink::SharedRef = Arc::default();
    let shared_out = shared.clone();
    tokio::spawn(Renderer::new(api.clone(), dir.clone(), shared.clone()).with_accounts(accounts).with_typing_every(Duration::from_millis(30)).run(out_rx));
    let poller = Poller::new(api, &cfg, dir.clone(), hub_in.clone(), shared).with_accounts(accounts);
    Rig { stand, dir, poller, events, hub_in, agent_log, responses, root, shared: shared_out, uploads }
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(150)).await;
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

fn event(method: &str, params: Value) -> Value {
    json!({ "method": method, "params": params })
}

impl Rig {
    fn turn_starts(&self) -> Vec<Value> {
        self.agent_log.lock().unwrap().iter().filter(|(m, _)| m == "turn/start").map(|(_, p)| p.clone()).collect()
    }
    /// One poll round with these updates queued.
    async fn poll(&mut self, response: Value) -> Step {
        self.stand.queue_updates(response);
        self.poller.step().await
    }
}

#[tokio::test]
async fn started_wechat_adapter_routes_a_turn_through_the_hub() {
    let stand = Stand::default();
    let root = serve(&stand).await;
    let dir = tempfile::tempdir().unwrap();
    let config = config(&root);
    config.save(dir.path()).unwrap();

    let (agent, mut commands) = AgentHandle::channel();
    let (turn_tx, mut turn_started) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            // `ragon web` says the thread is not air-gapped: asked before an answer leaves the machine.
            if let AgentCommand::Web { path, reply, .. } = command {
                let thread = path.strip_prefix("/api/airgapped?thread=").unwrap_or_default();
                let _ = reply.send(Ok(json!({ "thread": thread, "level": "off" })));
            } else if let AgentCommand::Request { method, params, reply, .. } = command {
                let response = match method.as_str() {
                    "thread/start" => json!({ "thread": { "id": "thread-1" } }),
                    "turn/start" => {
                        turn_tx.send(params).unwrap();
                        json!({ "turn": { "id": "turn-1", "status": "inProgress", "items": [] } })
                    }
                    _ => json!({}),
                };
                reply.send(Ok(response)).unwrap();
            }
        }
    });
    let mut hub = Hub::new(HubConfig::new(dir.path().to_path_buf()), agent, Box::new(|| false));
    let (inbound_tx, inbound_rx) = mpsc::unbounded_channel();
    let (events_tx, events_rx) = mpsc::unbounded_channel();
    stand.queue_updates(batch("cursor-1", vec![msg(1, USER, "Check the status", "context-1")]));
    assert_eq!(
        wechat_ilink::start(&config, dir.path().to_path_buf(), &mut hub, inbound_tx, false, Some(Lang::En)),
        BOT
    );
    let hub_task = tokio::spawn(hub.run(inbound_rx, events_rx));

    let turn = tokio::time::timeout(Duration::from_secs(5), turn_started.recv())
        .await
        .expect("WeChat input did not reach the hub's agent")
        .unwrap();
    assert_eq!(turn["input"][0]["text"], "Check the status");
    events_tx.send(event("item/completed", json!({
        "threadId": "thread-1", "turnId": "turn-1",
        "item": { "type": "agentMessage", "id": "answer", "text": "Status is green.", "phase": "final_answer" }
    }))).unwrap();
    events_tx.send(event("turn/completed", json!({
        "threadId": "thread-1", "turn": { "id": "turn-1", "status": "completed" }
    }))).unwrap();

    until("the hub's reply reached the started WeChat adapter", || {
        stand.sent_texts().iter().any(|text| text == "Status is green.")
    }).await;
    let calls = stand.calls_to("/ilink/bot/sendmessage");
    let reply = calls.iter().find(|call| {
        call.body["msg"]["item_list"][0]["text_item"]["text"] == "Status is green."
    }).unwrap();
    assert_eq!(reply.body["msg"]["to_user_id"], USER);
    assert_eq!(reply.body["msg"]["context_token"], "context-1");
    assert_eq!(reply.body["msg"]["message_type"], 2);
    hub_task.abort();
    let _ = hub_task.await;
}

#[tokio::test]
async fn a_task_gets_its_answer_back_in_its_conversation() {
    let mut rig = rig("task", false, false).await;
    rig.poll(batch("c1", vec![msg(1, USER, "What is the weather in Paris today?", "ctx-1")])).await;
    until("the agent got the task", || !rig.turn_starts().is_empty()).await;
    assert_eq!(rig.turn_starts()[0]["input"][0]["text"], "What is the weather in Paris today?");
    // A turn running shows "typing" (ticket from getconfig, status 1).
    rig.events.send(event("item/agentMessage/delta", json!({ "threadId": "th1", "turnId": "tu1", "itemId": "a", "delta": "Looking" }))).unwrap();
    until("typing", || !rig.stand.calls_to("/ilink/bot/sendtyping").is_empty()).await;
    let typing = &rig.stand.calls_to("/ilink/bot/sendtyping")[0];
    assert_eq!((typing.body["ilink_user_id"].as_str(), typing.body["typing_ticket"].as_str(), typing.body["status"].as_i64()), (Some(USER), Some("TT1"), Some(1)));
    rig.events.send(event("item/completed", json!({ "threadId": "th1", "turnId": "tu1", "item": { "type": "agentMessage", "id": "b", "text": "**18 °C**, sunny.", "phase": "final_answer" } }))).unwrap();
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    until("the answer", || rig.stand.sent_texts().iter().any(|t| t.contains("18 °C"))).await;
    // The first message is the one "working…" line (KW-3), the second the answer.
    assert_eq!(rig.stand.sent_texts()[0], "working…");
    let sent = &rig.stand.calls_to("/ilink/bot/sendmessage")[1];
    assert_eq!(sent.body["msg"]["to_user_id"], USER);
    assert_eq!(sent.body["msg"]["context_token"], "ctx-1");
    assert_eq!((sent.body["msg"]["message_type"].as_i64(), sent.body["msg"]["message_state"].as_i64()), (Some(2), Some(2)));
    assert_eq!(sent.body["msg"]["from_user_id"], "");
    assert!(sent.body["msg"]["client_id"].as_str().is_some_and(|id| !id.is_empty()));
    // Every bot call carries the token, the plugin's version string, and Ragon's own agent name.
    for call in rig.stand.calls.lock().unwrap().iter() {
        assert_eq!(call.headers.get("authorization").map(String::as_str), Some(format!("Bearer {TOKEN}").as_str()), "{}", call.path);
        assert_eq!(call.headers.get("authorizationtype").map(String::as_str), Some("ilink_bot_token"));
        assert!(call.headers.contains_key("x-wechat-uin") && call.headers.get("ilink-app-id").map(String::as_str) == Some("bot"));
        assert_eq!(call.body["base_info"]["channel_version"], wechat_ilink::CHANNEL_VERSION);
        assert!(call.body["base_info"]["bot_agent"].as_str().is_some_and(|a| a.starts_with("Ragon/")));
    }
    // Typing stopped with the turn.
    settle().await;
    let count = rig.stand.calls_to("/ilink/bot/sendtyping").len();
    settle().await;
    assert_eq!(rig.stand.calls_to("/ilink/bot/sendtyping").len(), count);
}

#[tokio::test]
async fn the_cursor_is_kept_after_each_batch_and_sent_back() {
    let mut rig = rig("cursor", false, false).await;
    rig.poll(batch("cur-1", vec![])).await;
    assert_eq!(WechatState::load(&rig.dir).cursor, "cur-1");
    rig.poll(batch("cur-2", vec![])).await;
    let polls = rig.stand.calls_to("/ilink/bot/getupdates");
    assert_eq!(polls[0].body["get_updates_buf"], "");
    assert_eq!(polls[1].body["get_updates_buf"], "cur-1");
    assert_eq!(WechatState::load(&rig.dir).cursor, "cur-2");
    // A fresh poller (a restart) starts from the saved cursor.
    let api = IlinkApi::new(&rig.root, TOKEN);
    let mut again = Poller::new(api, &config(&rig.root), rig.dir.clone(), rig.hub_in.clone(), Arc::default());
    again.step().await;
    assert_eq!(rig.stand.calls_to("/ilink/bot/getupdates")[2].body["get_updates_buf"], "cur-2");
}

#[tokio::test]
async fn only_paired_users_are_answered_and_a_redelivery_is_dropped() {
    let mut rig = rig("paired", false, false).await;
    rig.poll(batch("c1", vec![msg(1, "stranger@im.wechat", "do things", "ctx-x"), msg(2, BOT, "echo", "ctx-b")])).await;
    settle().await;
    assert!(rig.turn_starts().is_empty());
    assert!(rig.stand.sent_texts().is_empty(), "a stranger gets no answer at all");
    rig.poll(batch("c2", vec![msg(3, USER, "hello", "ctx-1"), msg(3, USER, "hello", "ctx-1")])).await;
    until("one turn", || !rig.turn_starts().is_empty()).await;
    settle().await;
    assert_eq!(rig.turn_starts().len(), 1, "the same message id twice is one task");
    // `wechat remove`: the same user is no longer paired, at the next message.
    let mut cfg = WechatConfig::load_unchecked(&rig.dir).unwrap();
    cfg.users.clear();
    cfg.save(&rig.dir).unwrap();
    rig.poll(batch("c3", vec![msg(4, USER, "again", "ctx-2")])).await;
    settle().await;
    assert_eq!(rig.turn_starts().len(), 1);
}

#[tokio::test]
async fn on_a_node_with_accounts_only_a_bound_identity_talks() {
    let mut rig = rig("accounts", false, true).await;
    rig.poll(batch("c1", vec![msg(1, USER, "hello", "ctx-1"), msg(2, "stranger@im.wechat", "hello", "ctx-2")])).await;
    settle().await;
    assert!(rig.turn_starts().is_empty(), "nobody is bound, so nobody is served");
    // A binding of the binder (what `bindings::pair` writes) makes them paired; the stranger stays out.
    let mut bindings = ragon_chat::bindings::Bindings::load(&rig.dir);
    bindings.bind("wechat", USER, ragon_chat::bindings::Binding { username: "ada".into(), key: "sk-ragon-1".into(), chat: format!("wechat:{USER}") });
    bindings.save(&rig.dir).unwrap();
    let (tx, mut seen) = mpsc::unbounded_channel();
    let api = IlinkApi::new(&rig.root, TOKEN);
    let mut poller = Poller::new(api, &config(&rig.root), rig.dir.clone(), tx, Arc::default()).with_accounts(true);
    rig.stand.queue_updates(batch("c2", vec![msg(3, USER, "hello again", "ctx-3"), msg(4, "stranger@im.wechat", "hi", "ctx-4")]));
    poller.step().await;
    assert_eq!(seen.try_recv().unwrap(), Inbound::Text { chat: format!("wechat:{USER}"), text: "hello again".into() });
    assert!(seen.try_recv().is_err(), "the stranger's message never reached the hub");
    let stranger_replies = rig.stand.calls_to("/ilink/bot/sendmessage").iter().filter(|c| c.body["msg"]["to_user_id"] == "stranger@im.wechat").count();
    assert_eq!(stranger_replies, 0);
}

async fn open_approval(rig: &mut Rig, task_id: u64, request_id: u64) -> String {
    // Wait for a new turn: an earlier turn of the same test already satisfies "any turn started".
    let before = rig.turn_starts().len();
    rig.poll(batch(&format!("t{task_id}"), vec![msg(task_id, USER, "do something", &format!("ctx-{task_id}"))])).await;
    until("the thread", || rig.turn_starts().len() > before).await;
    rig.events.send(json!({ "id": request_id, "method": "item/commandExecution/requestApproval", "params": { "threadId": "th1", "command": "rm -rf build", "reason": "clean", "cwd": "/w" } })).unwrap();
    until("the approval text", || rig.stand.sent_texts().iter().any(|t| t.contains("Reply YES or NO (code "))).await;
    let text = rig.stand.sent_texts().into_iter().find(|t| t.contains("Reply YES or NO (code ")).unwrap();
    assert!(text.contains("rm -rf build"), "{text}");
    text.split("(code ").nth(1).unwrap().trim_end_matches(')').to_string()
}

#[tokio::test]
async fn an_approval_is_asked_in_text_and_answered_by_yes() {
    let mut rig = rig("yes", false, false).await;
    let code = open_approval(&mut rig, 1, 55).await;
    assert_eq!(code.len(), 4);
    rig.poll(batch("a1", vec![msg(2, USER, "YES", "ctx-2")])).await;
    until("the answer reached the agent", || !rig.responses.lock().unwrap().is_empty()).await;
    let (id, result) = rig.responses.lock().unwrap()[0].clone();
    assert_eq!(id, json!(55));
    assert_eq!(result["decision"], "accept", "{result}");
    until("the outcome", || rig.stand.sent_texts().iter().any(|t| t == "Approved.")).await;
    // The reply is a reply: the conversation token of the message that answered it.
    let last = rig.stand.calls_to("/ilink/bot/sendmessage").pop().unwrap();
    assert_eq!(last.body["msg"]["context_token"], "ctx-2");
}

#[tokio::test]
async fn the_acceptance_sequence_ping_pong_approve_then_decline() {
    let mut rig = rig("acceptance", false, false).await;
    rig.poll(batch("c1", vec![msg(1, USER, "ping", "ctx-1")])).await;
    until("the agent got ping", || !rig.turn_starts().is_empty()).await;
    assert_eq!(rig.turn_starts()[0]["input"][0]["text"], "ping");
    rig.events.send(event("item/completed", json!({ "threadId": "th1", "turnId": "tu1", "item": { "type": "agentMessage", "id": "b", "text": "pong", "phase": "final_answer" } }))).unwrap();
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    until("pong", || rig.stand.sent_texts().iter().any(|t| t == "pong")).await;

    let first = open_approval(&mut rig, 2, 61).await;
    assert_eq!(first.len(), 4);
    rig.poll(batch("a1", vec![msg(3, USER, "YES", "ctx-3")])).await;
    until("approved", || rig.responses.lock().unwrap().len() == 1).await;
    assert_eq!(rig.responses.lock().unwrap()[0].1["decision"], "accept");
    until("the phone reads Approved.", || rig.stand.sent_texts().iter().any(|t| t == "Approved.")).await;

    rig.events.send(json!({ "id": 62, "method": "item/commandExecution/requestApproval", "params": { "threadId": "th1", "command": "rm -rf build", "reason": "clean", "cwd": "/w" } })).unwrap();
    until("the second approval text", || rig.stand.sent_texts().iter().filter(|t| t.contains("Reply YES or NO (code ")).count() == 2).await;
    rig.poll(batch("a2", vec![msg(4, USER, "NO", "ctx-4")])).await;
    until("declined", || rig.responses.lock().unwrap().len() == 2).await;
    let responses = rig.responses.lock().unwrap().clone();
    assert_eq!((responses[0].0.clone(), responses[1].0.clone()), (json!(61), json!(62)));
    assert_eq!(responses[1].1["decision"], "decline");
    until("the phone reads Declined.", || rig.stand.sent_texts().iter().any(|t| t == "Declined.")).await;
}

#[tokio::test]
async fn an_approval_is_declined_by_the_chinese_no_and_by_no_with_its_code() {
    let mut rig = rig("no", false, false).await;
    open_approval(&mut rig, 1, 56).await;
    rig.poll(batch("a1", vec![msg(2, USER, "否", "ctx-2")])).await;
    until("declined", || !rig.responses.lock().unwrap().is_empty()).await;
    assert_eq!(rig.responses.lock().unwrap()[0].1["decision"], "decline");

    let mut rig = self::rig("no-code", false, false).await;
    let code = open_approval(&mut rig, 1, 57).await;
    rig.poll(batch("a1", vec![msg(2, USER, &format!("NO {code}"), "ctx-2")])).await;
    until("declined by code", || !rig.responses.lock().unwrap().is_empty()).await;
    assert_eq!(rig.responses.lock().unwrap()[0].1["decision"], "decline");
}

#[tokio::test]
async fn the_chinese_yes_and_the_bare_code_approve() {
    let mut rig = rig("zh-yes", false, false).await;
    open_approval(&mut rig, 1, 58).await;
    rig.poll(batch("a1", vec![msg(2, USER, "是", "ctx-2")])).await;
    until("approved by 是", || !rig.responses.lock().unwrap().is_empty()).await;
    assert_eq!(rig.responses.lock().unwrap()[0].1["decision"], "accept");

    let mut rig = self::rig("code-yes", false, false).await;
    let code = open_approval(&mut rig, 1, 59).await;
    rig.poll(batch("a1", vec![msg(2, USER, &code, "ctx-2")])).await;
    until("approved by the code", || !rig.responses.lock().unwrap().is_empty()).await;
    assert_eq!(rig.responses.lock().unwrap()[0].1["decision"], "accept");
}

#[tokio::test]
async fn a_wrong_or_stale_code_answers_nothing() {
    let mut rig = rig("wrong-code", false, false).await;
    let code = open_approval(&mut rig, 1, 60).await;
    let wrong = if code == "0000" { "1111" } else { "0000" };
    rig.poll(batch("a1", vec![msg(2, USER, &format!("yes {wrong}"), "ctx-2")])).await;
    until("the refusal line", || rig.stand.sent_texts().iter().any(|t| t == "Nothing is waiting for your answer.")).await;
    assert!(rig.responses.lock().unwrap().is_empty(), "a wrong code must not answer the open approval");
    // The right code still works, once; then it is stale and answers nothing.
    rig.poll(batch("a2", vec![msg(3, USER, &format!("yes {code}"), "ctx-3")])).await;
    until("approved", || !rig.responses.lock().unwrap().is_empty()).await;
    rig.poll(batch("a3", vec![msg(4, USER, &format!("yes {code}"), "ctx-4")])).await;
    settle().await;
    assert_eq!(rig.responses.lock().unwrap().len(), 1, "a stale code is not an answer");
}

#[tokio::test]
async fn an_approval_from_a_stranger_is_not_an_answer() {
    let mut rig = rig("stranger-yes", false, false).await;
    open_approval(&mut rig, 1, 61).await;
    rig.poll(batch("a1", vec![msg(2, "stranger@im.wechat", "YES", "ctx-s")])).await;
    settle().await;
    assert!(rig.responses.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_long_answer_is_split_under_the_limit() {
    let mut rig = rig("split", false, false).await;
    rig.poll(batch("c1", vec![msg(1, USER, "write a lot", "ctx-1")])).await;
    until("task", || !rig.turn_starts().is_empty()).await;
    let long = "word ".repeat(900);
    rig.events.send(event("item/completed", json!({ "threadId": "th1", "turnId": "tu1", "item": { "type": "agentMessage", "id": "b", "text": long, "phase": "final_answer" } }))).unwrap();
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    until("parts", || rig.stand.sent_texts().len() >= 3).await;
    let parts: Vec<String> = rig.stand.sent_texts().into_iter().filter(|t| t != "working…").collect();
    assert!(parts.iter().all(|p| p.chars().count() <= wechat_ilink::MESSAGE_LIMIT), "{:?}", parts.iter().map(|p| p.chars().count()).collect::<Vec<_>>());
    assert_eq!(parts.join(" ").split_whitespace().count(), 900, "no word is lost or cut in the split");
    assert!(parts.iter().all(|p| !p.trim().is_empty()));
}

#[tokio::test]
async fn nothing_is_pushed_into_a_conversation_the_user_has_not_opened() {
    let rig = rig("no-push", false, false).await;
    // The hub's morning push to a chat that never wrote since the bridge started: no token, no send.
    rig.hub_in.send(Inbound::Text { chat: format!("wechat:{USER}"), text: "/threads".into() }).unwrap();
    settle().await;
    assert!(rig.stand.calls_to("/ilink/bot/sendmessage").is_empty());
}

#[tokio::test]
async fn the_air_gap_pauses_the_adapter_and_names_wechat() {
    let mut rig = rig("airgap", true, false).await;
    rig.poll(batch("c1", vec![msg(1, USER, "hello", "ctx-1")])).await;
    until("the pause line", || rig.stand.sent_texts().iter().any(|t| t.contains("WeChat is paused"))).await;
    assert!(rig.turn_starts().is_empty());
}

#[tokio::test]
async fn errcode_minus_14_pauses_for_an_hour_and_status_says_when_it_ends() {
    let mut rig = rig("pause", false, false).await;
    let before = store::now_secs();
    let step = rig.poll(json!({ "ret": 0, "errcode": -14, "errmsg": "session paused" })).await;
    assert!(matches!(step, Step::Again(wait) if wait <= Duration::from_secs(60)));
    let state = WechatState::load(&rig.dir);
    assert!(state.paused_until >= before + wechat_ilink::PAUSE_SECS && state.paused_until <= store::now_secs() + wechat_ilink::PAUSE_SECS);
    let line = wechat_ilink::health_line(&rig.dir, Lang::En).expect("status shows the pause");
    assert!(line.contains(&wechat_ilink::until_text(state.paused_until)), "{line}");
    // While paused, no poll goes out.
    let polls = rig.stand.calls_to("/ilink/bot/getupdates").len();
    rig.poller.step().await;
    rig.poller.step().await;
    assert_eq!(rig.stand.calls_to("/ilink/bot/getupdates").len(), polls);
    // When the hour is over the poll resumes and the pause is cleared.
    let mut ended = WechatState::load(&rig.dir);
    ended.paused_until = store::now_secs() - 1;
    ended.save(&rig.dir);
    rig.poll(batch("after", vec![])).await;
    assert_eq!(rig.stand.calls_to("/ilink/bot/getupdates").len(), polls + 1);
    assert_eq!(WechatState::load(&rig.dir).paused_until, 0);
    assert!(wechat_ilink::health_line(&rig.dir, Lang::En).is_none());
}

#[tokio::test]
async fn a_pause_recorded_during_a_poll_survives_it() {
    let mut rig = rig("concurrent-pause", false, false).await;
    let gate = Arc::new(PollGate::default());
    *rig.stand.poll_gate.lock().unwrap() = Some(gate.clone());
    rig.stand.updates.lock().unwrap().push_back(batch("after", vec![]));

    let until = store::now_secs() + wechat_ilink::PAUSE_SECS;
    let record_pause = async {
        gate.entered.notified().await;
        WechatState::update(&rig.dir, |state| state.paused_until = until);
        gate.release.notify_one();
    };
    let (step, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(rig.poller.step(), record_pause)
    })
    .await
    .expect("the poll reached the server and got its reply");

    assert!(matches!(step, Step::Again(wait) if wait.is_zero()));
    let state = WechatState::load(&rig.dir);
    assert_eq!(state.cursor, "after");
    assert_eq!(state.paused_until, until);
}

#[tokio::test]
async fn a_refused_client_version_is_shown_in_status_until_it_works_again() {
    let mut rig = rig("version", false, false).await;
    let step = rig.poll(json!({ "ret": 1, "errmsg": "client version unsupported, please update" })).await;
    assert!(matches!(step, Step::Again(wait) if wait >= Duration::from_secs(1)));
    assert!(WechatState::load(&rig.dir).version_refused);
    let line = wechat_ilink::health_line(&rig.dir, Lang::En).unwrap();
    assert!(line.contains("WeChat") && line.contains("update Ragon"), "{line}");
    rig.poll(batch("ok", vec![])).await;
    assert!(!WechatState::load(&rig.dir).version_refused);
}

#[tokio::test]
async fn an_ordinary_error_backs_off_and_turning_wechat_off_stops_the_poller() {
    let mut rig = rig("backoff", false, false).await;
    let first = rig.poll(json!({ "ret": 7, "errmsg": "busy" })).await;
    let second = rig.poll(json!({ "ret": 7, "errmsg": "busy" })).await;
    assert_eq!(first, Step::Again(Duration::from_secs(1)));
    assert_eq!(second, Step::Again(Duration::from_secs(2)));
    assert!(!WechatState::load(&rig.dir).version_refused);
    std::fs::remove_file(WechatConfig::path(&rig.dir)).unwrap();
    assert_eq!(rig.poller.step().await, Step::Stop);
}

#[tokio::test]
async fn the_token_is_never_sent_after_a_redirect_and_errors_carry_no_url() {
    let elsewhere = Stand::default();
    let other = serve(&elsewhere).await;
    let stand = Stand::default();
    *stand.redirect_to.lock().unwrap() = Some(format!("{other}/ilink/bot/getupdates"));
    let root = serve(&stand).await;
    let api = IlinkApi::new(&root, TOKEN);
    let err = api.get_updates("").await.unwrap_err();
    let shown = err.to_string();
    assert!(shown.contains("302") && !shown.contains(TOKEN) && !shown.contains("127.0.0.1"), "{shown}");
    assert_eq!(elsewhere.all(), 0, "the redirect target was asked");
    // A refused connection reads without the address too.
    let dead = IlinkApi::new("http://127.0.0.1:1", TOKEN);
    let shown = dead.send_text(USER, "hi", "ctx").await.unwrap_err().to_string();
    assert!(!shown.contains("127.0.0.1") && !shown.contains(TOKEN), "{shown}");
}

#[tokio::test]
async fn a_send_that_ilink_refuses_is_not_retried_into_a_loop_and_a_pause_is_recorded() {
    let mut rig = rig("send-pause", false, false).await;
    *rig.stand.send_answer.lock().unwrap() = Some(json!({ "ret": 0, "errcode": -14, "errmsg": "paused" }));
    rig.poll(batch("c1", vec![msg(1, USER, "hello", "ctx-1")])).await;
    until("task", || !rig.turn_starts().is_empty()).await;
    rig.events.send(event("item/completed", json!({ "threadId": "th1", "turnId": "tu1", "item": { "type": "agentMessage", "id": "b", "text": "answer", "phase": "final_answer" } }))).unwrap();
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    until("the pause is recorded", || WechatState::load(&rig.dir).paused_until > store::now_secs()).await;
    settle().await;
    assert_eq!(rig.stand.calls_to("/ilink/bot/sendmessage").len(), 1);
}

#[tokio::test]
async fn setup_polls_at_a_floor_pace_and_gives_up_at_its_deadline() {
    let stand = Stand::default();
    let root = serve(&stand).await;
    let timing = wechat_ilink::SetupTiming { pace: Duration::from_millis(100), deadline: Duration::from_millis(550) };
    let mut io = Script::new(&["yes"]);
    let result = wechat_ilink::setup(&scratch("pace"), &root, &lenient(root.clone()), Lang::En, timing, &mut io).await;
    assert!(matches!(result, SetupResult::Failed(ref why) if why.contains("Timed out")), "{result:?}");
    let polls = stand.calls_to("/ilink/bot/get_qrcode_status").len();
    assert!((4..=7).contains(&polls), "an always-instant `wait` was polled {polls} times in 550 ms at a 100 ms floor");
    // A dead network reads as `wait` too, and is paced the same way.
    let dead = "http://127.0.0.1:1";
    let started = std::time::Instant::now();
    let mut io = Script::new(&["yes"]);
    let result = wechat_ilink::setup(&scratch("dead"), dead, &lenient(dead.to_string()), Lang::En, timing, &mut io).await;
    assert!(matches!(result, SetupResult::Failed(_)));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn setup_refuses_a_binder_id_that_is_not_a_plain_id() {
    let stand = Stand::default();
    let root = serve(&stand).await;
    stand.statuses.lock().unwrap().push_back(json!({ "status": "confirmed", "bot_token": TOKEN, "ilink_bot_id": BOT, "baseurl": "https://ilinkai.weixin.qq.com", "ilink_user_id": "a&b=c d" }));
    let dir = scratch("odd-id");
    let result = wechat_ilink::setup(&dir, &root, &lenient(root.clone()), Lang::En, FAST, &mut Script::new(&["yes"])).await;
    assert!(matches!(result, SetupResult::Failed(_)), "{result:?}");
    assert!(!WechatConfig::path(&dir).exists());
}

#[tokio::test]
async fn a_message_from_an_odd_user_id_is_ignored() {
    let mut rig = rig("odd-sender", false, false).await;
    let mut cfg = WechatConfig::load_unchecked(&rig.dir).unwrap();
    cfg.users.push("a&b=c d".into());
    cfg.save(&rig.dir).unwrap();
    rig.poll(batch("c1", vec![msg(1, "a&b=c d", "hello", "ctx-1")])).await;
    settle().await;
    assert!(rig.turn_starts().is_empty());
}

#[tokio::test]
async fn minus_14_in_ret_alone_or_next_to_another_errcode_is_the_pause() {
    for response in [json!({ "ret": -14 }), json!({ "ret": -14, "errcode": 5, "errmsg": "x" }), json!({ "errcode": 5, "ret": -14 })] {
        let mut rig = rig("ret14", false, false).await;
        rig.poll(response.clone()).await;
        assert!(WechatState::load(&rig.dir).paused_until > store::now_secs(), "{response}");
    }
}

#[tokio::test]
async fn nothing_is_sent_while_the_session_is_paused() {
    let mut rig = rig("paused-send", false, false).await;
    rig.poll(batch("c1", vec![msg(1, USER, "hello", "ctx-1")])).await;
    until("task", || !rig.turn_starts().is_empty()).await;
    WechatState::update(&rig.dir, |state| state.paused_until = store::now_secs() + 3000);
    settle().await;
    // Whatever typing began before the pause has stopped; count from here.
    let (typing, config) = (rig.stand.calls_to("/ilink/bot/sendtyping").len(), rig.stand.calls_to("/ilink/bot/getconfig").len());
    let sent = rig.stand.calls_to("/ilink/bot/sendmessage").len();
    rig.events.send(event("item/agentMessage/delta", json!({ "threadId": "th1", "turnId": "tu1", "itemId": "a", "delta": "x" }))).unwrap();
    rig.events.send(event("item/completed", json!({ "threadId": "th1", "turnId": "tu1", "item": { "type": "agentMessage", "id": "b", "text": "late answer", "phase": "final_answer" } }))).unwrap();
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    settle().await;
    settle().await;
    assert_eq!(rig.stand.calls_to("/ilink/bot/sendmessage").len(), sent, "not even the working line");
    assert_eq!((rig.stand.calls_to("/ilink/bot/sendtyping").len(), rig.stand.calls_to("/ilink/bot/getconfig").len()), (typing, config));
}

#[test]
fn state_updates_keep_what_another_writer_saved() {
    let dir = scratch("state-lock");
    let mut stale = WechatState::load(&dir);
    WechatState::update(&dir, |state| state.paused_until = 4_000_000_000);
    // The poller's snapshot predates the pause; its cursor update must not erase it.
    stale.cursor = "kept".into();
    WechatState::update(&dir, |state| state.cursor = stale.cursor.clone());
    let now = WechatState::load(&dir);
    assert_eq!((now.cursor.as_str(), now.paused_until), ("kept", 4_000_000_000));
    // Many writers at once lose nothing and leave valid JSON.
    let threads: Vec<_> = (0..8)
        .map(|n| {
            let dir = dir.clone();
            std::thread::spawn(move || {
                for i in 0..20 {
                    WechatState::update(&dir, |state| state.cursor = format!("t{n}-{i}"));
                }
            })
        })
        .collect();
    threads.into_iter().for_each(|t| t.join().unwrap());
    let end = WechatState::load(&dir);
    assert!(end.cursor.starts_with('t') && end.paused_until == 4_000_000_000);
}

/// A `requestUserInput` question with these options (none: a free-text question).
async fn open_question(rig: &mut Rig, options: &[&str], request_id: u64) {
    rig.poll(batch("q0", vec![msg(1, USER, "ask me", "ctx-1")])).await;
    until("the thread", || !rig.turn_starts().is_empty()).await;
    let options: Vec<Value> = options.iter().map(|label| json!({ "label": label, "description": "" })).collect();
    rig.events.send(json!({ "id": request_id, "method": "item/tool/requestUserInput", "params": { "threadId": "th1", "questions": [{ "id": "q1", "header": "Pick", "question": "Which one?", "options": options }] } })).unwrap();
    until("the question text", || rig.stand.sent_texts().iter().any(|t| t.contains("Which one?"))).await;
}

#[tokio::test]
async fn a_question_with_options_is_answered_by_its_number_and_a_yes_cannot_pick() {
    let mut rig = rig("pick", false, false).await;
    open_question(&mut rig, &["Red", "Blue"], 70).await;
    let text = rig.stand.sent_texts().into_iter().find(|t| t.contains("Which one?")).unwrap();
    assert!(text.contains("1. Red") && text.contains("2. Blue") && text.contains("3. Decline"), "{text}");
    assert!(text.contains("Reply with the number of your choice (code "), "{text}");
    rig.poll(batch("q1", vec![msg(2, USER, "yes", "ctx-2")])).await;
    rig.poll(batch("q2", vec![msg(3, USER, "是", "ctx-3")])).await;
    settle().await;
    assert!(rig.responses.lock().unwrap().is_empty(), "a yes must not choose among three");
    assert_eq!(rig.turn_starts().len(), 1, "and it is not a new task either");
    rig.poll(batch("q3", vec![msg(4, USER, "2", "ctx-4")])).await;
    until("answered", || !rig.responses.lock().unwrap().is_empty()).await;
    assert_eq!(rig.responses.lock().unwrap()[0].1, json!({ "answers": { "q1": { "answers": ["Blue"] } } }));
}

#[tokio::test]
async fn a_free_text_question_gets_the_users_own_words() {
    let mut rig = rig("free", false, false).await;
    open_question(&mut rig, &[], 71).await;
    rig.poll(batch("q1", vec![msg(2, USER, "是", "ctx-2")])).await;
    until("answered", || !rig.responses.lock().unwrap().is_empty()).await;
    assert_eq!(rig.responses.lock().unwrap()[0].1, json!({ "answers": { "q1": { "answers": ["是"] } } }));
}

#[tokio::test]
async fn the_morning_push_never_goes_to_wechat() {
    // The hub's push filters name the messengers a user chose; WeChat is never one of them.
    assert!(!ragon_chat::hub::pushable("wechat"));
    assert!(ragon_chat::hub::pushable("signal") && ragon_chat::hub::pushable("matrix") && ragon_chat::hub::pushable("telegram"));
}

// ------------------------------------------------------------------ KW-1 to KW-3: media and progress

const KEY: [u8; 16] = [0x42; 16];

fn png() -> Vec<u8> {
    let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    bytes.extend((0..300u32).map(|i| (i * 7 % 251) as u8));
    bytes
}

fn b64(bytes: &[u8]) -> String {
    // The key travels as base64 of its hex text, as the plugin sends it.
    let hex = wechat_media::hex(bytes);
    let table = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in hex.as_bytes().chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            out.push(if i <= chunk.len() { table[((n >> (18 - 6 * i)) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

impl Stand {
    /// Puts `plain` on the CDN under `param`, sealed with `key`.
    fn host(&self, param: &str, key: &[u8; 16], plain: &[u8]) {
        self.cdn.lock().unwrap().insert(param.to_string(), wechat_media::encrypt(key, plain));
    }
}

fn media_msg(id: u64, ctx: &str, items: Vec<Value>) -> Value {
    json!({ "message_id": id, "message_type": 1, "from_user_id": USER, "to_user_id": BOT, "context_token": ctx, "item_list": items })
}

fn image_item(param: &str) -> Value {
    json!({ "type": 2, "image_item": { "media": { "encrypt_query_param": param, "aes_key": b64(&KEY), "encrypt_type": 1 } } })
}

fn file_item(param: &str, name: &str) -> Value {
    json!({ "type": 4, "file_item": { "file_name": name, "media": { "encrypt_query_param": param, "aes_key": b64(&KEY), "encrypt_type": 1 } } })
}

fn text_item(text: &str) -> Value {
    json!({ "type": 1, "text_item": { "text": text } })
}

fn chat() -> String {
    format!("wechat:{USER}")
}

fn out_renderer(rig: &Rig) -> Renderer {
    let api = IlinkApi::new(&rig.root, TOKEN).with_cdn(&format!("{}/c2c", rig.root));
    Renderer::new(api, rig.dir.clone(), rig.shared.clone())
}

#[tokio::test]
async fn renderer_rechecks_revoked_wechat_recipients_before_sending() {
    let mut rig = rig("late-wechat-reply", false, false).await;
    rig.poll(batch("c1", vec![msg(1, USER, "/help", "reply-context")])).await;
    until("the help reply", || !rig.stand.sent_texts().is_empty()).await;
    let mut renderer = out_renderer(&rig);
    let send = |text: &str| Outbound::Message { chat: chat(), markdown: text.to_string() };
    renderer.render(send("initial reply")).await;
    assert!(rig.stand.sent_texts().iter().any(|text| text == "initial reply"));
    let mut current = config(&rig.root);
    current.users.clear();
    current.save(&rig.dir).unwrap();
    renderer.render(send("late reply")).await;
    assert!(!rig.stand.sent_texts().iter().any(|text| text == "late reply"));
}

#[tokio::test]
async fn an_image_and_a_file_reach_the_session_byte_identical_with_their_caption() {
    let mut rig = rig("media-in", false, false).await;
    let (image, pdf) = (png(), b"%PDF-1.4 a report".to_vec());
    rig.stand.host("IMG1", &KEY, &image);
    rig.stand.host("DOC1", &KEY, &pdf);
    rig.poll(batch("c1", vec![media_msg(1, "ctx-1", vec![text_item("what is this?"), image_item("IMG1"), file_item("DOC1", "../../r.pdf")])])).await;
    until("both uploaded", || rig.uploads.lock().unwrap().len() == 2).await;
    let uploads = rig.uploads.lock().unwrap().clone();
    assert_eq!(uploads[0], ("photo.png".to_string(), true, image));
    assert_eq!(uploads[1], ("r.pdf".to_string(), false, pdf), "the name is its last path part only");
    until("the turn", || !rig.turn_starts().is_empty()).await;
    assert!(rig.turn_starts()[0]["input"][0]["text"].as_str().unwrap().starts_with("what is this?"));
    // The CDN is not Tencent's API: no bearer token goes to it.
    let cdn = rig.stand.calls_to("/c2c/download");
    assert_eq!(cdn.len(), 2);
    assert!(cdn.iter().all(|c| !c.headers.contains_key("authorization")), "{cdn:?}");
}

#[tokio::test]
async fn what_the_agent_sends_out_comes_back_in_unchanged() {
    let mut rig = rig("roundtrip", false, false).await;
    rig.poll(batch("c1", vec![msg(1, USER, "hello", "ctx-1")])).await;
    until("the context", || !rig.turn_starts().is_empty()).await;
    let (image, doc) = (png(), b"col1,col2\n1,2\n".to_vec());
    let mut renderer = out_renderer(&rig);
    renderer.render(Outbound::File { chat: chat(), name: "chart.png".into(), bytes: image.clone() }).await;
    renderer.render(Outbound::File { chat: chat(), name: "../data.csv".into(), bytes: doc.clone() }).await;
    // The upload slot was asked for with the key, sizes and hash of the plain bytes.
    let slots = rig.stand.calls_to("/ilink/bot/getuploadurl");
    assert_eq!(slots.len(), 2);
    assert_eq!((slots[0].body["media_type"].as_i64(), slots[1].body["media_type"].as_i64()), (Some(1), Some(3)));
    assert_eq!(slots[0].body["rawsize"].as_u64(), Some(image.len() as u64));
    assert_eq!(slots[0].body["filesize"].as_u64(), Some(wechat_media::padded_len(image.len()) as u64));
    assert_eq!(slots[0].body["to_user_id"], USER);
    // The CDN holds ciphertext only, which opens to the same bytes under the key sent to iLink.
    let key = wechat_media::parse_key(slots[0].body["aeskey"].as_str().unwrap()).unwrap();
    let stored = rig.stand.cdn.lock().unwrap().values().cloned().collect::<Vec<_>>();
    assert!(stored.iter().all(|c| !c.windows(8).any(|w| w == &image[..8])), "plain bytes never reach the CDN");
    assert!(stored.iter().any(|c| wechat_media::decrypt(&key, c).as_deref() == Some(image.as_slice())));
    for call in rig.stand.calls_to("/c2c/upload") {
        assert!(!call.headers.contains_key("authorization"));
    }
    // The messages: an image item, then a file item with a clean name, in the user's conversation.
    let sent = rig.stand.calls_to("/ilink/bot/sendmessage");
    let items: Vec<Value> = sent.iter().skip(sent.len() - 2).map(|c| c.body["msg"]["item_list"][0].clone()).collect();
    assert_eq!((items[0]["type"].as_i64(), items[1]["type"].as_i64()), (Some(2), Some(4)));
    assert_eq!(items[1]["file_item"]["file_name"], "data.csv");
    assert!(sent.iter().skip(sent.len() - 2).all(|c| c.body["msg"]["context_token"] == "ctx-1" && c.body["msg"]["to_user_id"] == USER));
    // Feed both messages back in as the user's own: the same bytes arrive.
    let back = media_msg(2, "ctx-2", items.clone());
    rig.poll(batch("c2", vec![back])).await;
    until("both came back", || rig.uploads.lock().unwrap().len() == 2).await;
    let got = rig.uploads.lock().unwrap().clone();
    assert_eq!((got[0].2.clone(), got[0].1), (image, true));
    assert_eq!((got[1].2.clone(), got[1].1, got[1].0.as_str()), (doc, false, "data.csv"));
}

#[tokio::test]
async fn nothing_over_20_mb_is_taken_or_sent_and_one_line_says_so() {
    let mut rig = rig("limit", false, false).await;
    // Declared too big: never fetched.
    let big = json!({ "type": 4, "file_item": { "file_name": "x.bin", "len": (wechat_media::LIMIT as u64 + 1).to_string(), "media": { "encrypt_query_param": "NEVER", "aes_key": b64(&KEY) } } });
    rig.poll(batch("c1", vec![media_msg(1, "ctx-1", vec![big])])).await;
    until("the line", || rig.stand.sent_texts().iter().any(|t| t.contains("20 MB"))).await;
    assert!(rig.stand.calls_to("/c2c/download").is_empty());
    // Declared small, but more bytes arrive than the limit allows: cut off, not buffered.
    rig.poll(batch("c2", vec![media_msg(2, "ctx-2", vec![file_item("HUGE", "y.bin")])])).await;
    until("the second line", || rig.stand.sent_texts().iter().filter(|t| t.contains("20 MB")).count() == 2).await;
    settle().await;
    // The same without a declared length: the streamed cap cuts it off.
    rig.poll(batch("c3", vec![media_msg(3, "ctx-3", vec![file_item("HUGE_CHUNKED", "z.bin")])])).await;
    until("the chunked line", || rig.stand.sent_texts().iter().filter(|t| t.contains("20 MB")).count() == 3).await;
    settle().await;
    assert!(rig.uploads.lock().unwrap().is_empty() && rig.turn_starts().is_empty());
    // Outbound: over the limit sends the line and asks iLink for nothing.
    let mut renderer = out_renderer(&rig);
    renderer.render(Outbound::File { chat: chat(), name: "z.bin".into(), bytes: vec![0; wechat_media::LIMIT + 1] }).await;
    assert!(rig.stand.calls_to("/ilink/bot/getuploadurl").is_empty());
    assert_eq!(rig.stand.sent_texts().iter().filter(|t| t.contains("20 MB")).count(), 4);
}

#[tokio::test]
async fn a_broken_item_is_not_received_and_never_reaches_the_session() {
    let mut rig = rig("broken", false, false).await;
    rig.stand.host("GOOD", &[1u8; 16], b"sealed under another key");
    let mut garbled = wechat_media::encrypt(&KEY, b"abc");
    *garbled.last_mut().unwrap() ^= 0x55;
    rig.stand.cdn.lock().unwrap().insert("BAD".to_string(), garbled);
    let no_key = json!({ "type": 2, "image_item": { "media": { "encrypt_query_param": "GOOD" } } });
    rig.poll(batch("c1", vec![media_msg(1, "ctx-1", vec![image_item("GOOD"), image_item("BAD"), image_item("MISSING"), no_key])])).await;
    until("the line", || rig.stand.sent_texts().iter().any(|t| t == "I couldn't receive that attachment; send it again.")).await;
    settle().await;
    assert_eq!(rig.stand.sent_texts().len(), 1, "one line for all four");
    assert!(rig.uploads.lock().unwrap().is_empty() && rig.turn_starts().is_empty());
}

#[tokio::test]
async fn a_file_that_only_claims_to_be_an_image_is_saved_as_a_file() {
    let mut rig = rig("claims", false, false).await;
    rig.stand.host("SPOOF", &KEY, b"MZ not a picture");
    rig.stand.host("SPOOF2", &KEY, b"<html>");
    rig.poll(batch("c1", vec![media_msg(1, "ctx-1", vec![image_item("SPOOF"), file_item("SPOOF2", "photo.png")])])).await;
    until("saved", || rig.uploads.lock().unwrap().len() == 2).await;
    let got = rig.uploads.lock().unwrap().clone();
    assert!(got.iter().all(|(_, image, _)| !image), "{got:?}");
}

#[tokio::test]
async fn video_and_voice_are_named_in_one_line_and_a_caption_still_goes_through() {
    let mut rig = rig("dropped", false, false).await;
    let video = json!({ "type": 5, "video_item": {} });
    let voice = json!({ "type": 3, "voice_item": {} });
    rig.poll(batch("c1", vec![media_msg(1, "ctx-1", vec![video.clone(), voice])])).await;
    until("the line", || rig.stand.sent_texts().iter().any(|t| t.contains("video, voice or sticker"))).await;
    settle().await;
    assert!(rig.turn_starts().is_empty());
    // With a caption, the question is still asked.
    rig.poll(batch("c2", vec![media_msg(2, "ctx-2", vec![text_item("summarise my week"), video])])).await;
    until("the question", || !rig.turn_starts().is_empty()).await;
    assert_eq!(rig.turn_starts()[0]["input"][0]["text"], "summarise my week");
    assert_eq!(rig.stand.sent_texts().iter().filter(|t| t.contains("video, voice or sticker")).count(), 2);
}

#[tokio::test]
async fn an_attachment_never_answers_an_approval_by_its_caption() {
    let mut rig = rig("caption", false, false).await;
    open_approval(&mut rig, 1, 55).await;
    rig.stand.host("IMG", &KEY, &png());
    rig.poll(batch("a1", vec![media_msg(2, "ctx-2", vec![text_item("YES"), image_item("IMG")])])).await;
    until("saved", || rig.uploads.lock().unwrap().len() == 1).await;
    settle().await;
    assert!(rig.responses.lock().unwrap().is_empty(), "the approval stays open");
    // Not even when every item failed or was dropped.
    let video = json!({ "type": 5, "video_item": {} });
    rig.poll(batch("a2", vec![media_msg(3, "ctx-3", vec![text_item("YES"), image_item("MISSING"), video])])).await;
    settle().await;
    assert!(rig.responses.lock().unwrap().is_empty(), "the approval stays open");
}

#[tokio::test]
async fn no_more_than_nine_items_are_taken_from_one_message() {
    let mut rig = rig("nine", false, false).await;
    let mut items = Vec::new();
    for n in 0..11 {
        rig.stand.host(&format!("I{n}"), &KEY, &png());
        items.push(image_item(&format!("I{n}")));
    }
    rig.poll(batch("c1", vec![media_msg(1, "ctx-1", items)])).await;
    until("nine", || rig.uploads.lock().unwrap().len() == 9).await;
    until("the line", || rig.stand.sent_texts().iter().any(|t| t.contains("couldn't receive"))).await;
    assert_eq!(rig.stand.calls_to("/c2c/download").len(), 9);
}

#[tokio::test]
async fn a_failed_upload_says_so_once_and_sends_no_message_with_the_file() {
    let mut rig = rig("upfail", false, false).await;
    rig.poll(batch("c1", vec![msg(1, USER, "hello", "ctx-1")])).await;
    until("the context", || !rig.turn_starts().is_empty()).await;
    // The turn's own line comes from another task, on a slow machine later than the turn.
    until("the working line", || rig.stand.sent_texts() == ["working…"]).await;
    let before = rig.stand.calls_to("/ilink/bot/sendmessage").len();
    let mut renderer = out_renderer(&rig);
    let line = "I couldn't send that file here; open it in the app.";
    // The CDN refuses.
    *rig.stand.cdn_upload_fails.lock().unwrap() = true;
    renderer.render(Outbound::File { chat: chat(), name: "a.txt".into(), bytes: b"a".to_vec() }).await;
    *rig.stand.cdn_upload_fails.lock().unwrap() = false;
    // The CDN answers without the download parameter.
    *rig.stand.cdn_upload_headerless.lock().unwrap() = true;
    renderer.render(Outbound::File { chat: chat(), name: "b.txt".into(), bytes: b"b".to_vec() }).await;
    *rig.stand.cdn_upload_headerless.lock().unwrap() = false;
    // iLink gives no slot.
    *rig.stand.upload_answer.lock().unwrap() = Some(json!({ "ret": 0 }));
    renderer.render(Outbound::File { chat: chat(), name: "c.txt".into(), bytes: b"c".to_vec() }).await;
    let sent: Vec<String> = rig.stand.sent_texts().into_iter().skip(before).collect();
    assert_eq!(sent, vec![line.to_string(); 3]);
    assert!(rig.stand.calls_to("/ilink/bot/sendmessage").iter().skip(before).all(|c| c.body["msg"]["item_list"][0]["type"] == 1), "no file message went out");
}

#[tokio::test]
async fn a_pause_during_a_send_is_recorded_and_files_wait_for_it() {
    let mut rig = rig("filepause", false, false).await;
    rig.poll(batch("c1", vec![msg(1, USER, "hello", "ctx-1")])).await;
    until("the context", || !rig.turn_starts().is_empty()).await;
    let mut renderer = out_renderer(&rig);
    *rig.stand.upload_answer.lock().unwrap() = Some(json!({ "ret": -14, "errmsg": "session paused" }));
    renderer.render(Outbound::File { chat: chat(), name: "a.txt".into(), bytes: b"a".to_vec() }).await;
    assert!(WechatState::load(&rig.dir).paused_until > store::now_secs());
    let slots = rig.stand.calls_to("/ilink/bot/getuploadurl").len();
    renderer.render(Outbound::File { chat: chat(), name: "b.txt".into(), bytes: b"b".to_vec() }).await;
    assert_eq!(rig.stand.calls_to("/ilink/bot/getuploadurl").len(), slots, "nothing is asked of iLink while paused");
}

#[tokio::test]
async fn a_file_for_a_conversation_the_user_has_not_opened_is_not_sent() {
    let rig = rig("filecold", false, false).await;
    let mut renderer = out_renderer(&rig);
    renderer.render(Outbound::File { chat: chat(), name: "a.txt".into(), bytes: b"a".to_vec() }).await;
    assert_eq!(rig.stand.all(), 0);
}

#[tokio::test]
async fn a_long_turn_is_one_working_line_then_the_answer_and_never_an_edit() {
    let mut rig = rig("noedit", false, false).await;
    rig.poll(batch("c1", vec![msg(1, USER, "analyse the logs", "ctx-1")])).await;
    until("the turn", || !rig.turn_starts().is_empty()).await;
    for word in ["Look", "ing ", "at ", "the ", "logs"] {
        rig.events.send(event("item/agentMessage/delta", json!({ "threadId": "th1", "turnId": "tu1", "itemId": "a", "delta": word }))).unwrap();
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    until("the working line", || rig.stand.sent_texts().len() == 1).await;
    for _ in 0..3 {
        rig.events.send(event("item/agentMessage/delta", json!({ "threadId": "th1", "turnId": "tu1", "itemId": "a", "delta": " more" }))).unwrap();
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    rig.events.send(event("item/completed", json!({ "threadId": "th1", "turnId": "tu1", "item": { "type": "agentMessage", "id": "b", "text": "Done: no errors.", "phase": "final_answer" } }))).unwrap();
    rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
    until("the answer", || rig.stand.sent_texts().len() == 2).await;
    settle().await;
    assert_eq!(rig.stand.sent_texts(), vec!["working…".to_string(), "Done: no errors.".to_string()]);
    // Only sends and typing: there is no edit call to make.
    let paths: std::collections::BTreeSet<String> = rig.stand.calls.lock().unwrap().iter().map(|c| c.path.clone()).collect();
    assert!(paths.iter().all(|p| ["/ilink/bot/getupdates", "/ilink/bot/sendmessage", "/ilink/bot/getconfig", "/ilink/bot/sendtyping"].contains(&p.as_str())), "{paths:?}");
    // The next turn gets its own line.
    rig.poll(batch("c2", vec![msg(2, USER, "and again", "ctx-2")])).await;
    until("turn two", || rig.turn_starts().len() == 2).await;
    rig.events.send(event("item/agentMessage/delta", json!({ "threadId": "th1", "turnId": "tu2", "itemId": "a", "delta": "x" }))).unwrap();
    until("its working line", || rig.stand.sent_texts().iter().filter(|t| *t == "working…").count() == 2).await;
}

#[tokio::test]
async fn the_working_line_follows_the_users_language() {
    let mut rig = rig("noedit-ko", false, false).await;
    rig.poll(batch("c1", vec![msg(1, USER, "로그를 분석해 줘", "ctx-1")])).await;
    until("the turn", || !rig.turn_starts().is_empty()).await;
    rig.events.send(event("item/agentMessage/delta", json!({ "threadId": "th1", "turnId": "tu1", "itemId": "a", "delta": "x" }))).unwrap();
    until("the line", || rig.stand.sent_texts().iter().any(|t| t == "작업 중…")).await;
}

#[tokio::test]
async fn help_says_what_this_messenger_takes_in_the_users_language() {
    let mut rig = rig("help", false, false).await;
    rig.poll(batch("c1", vec![msg(1, USER, "/help", "ctx-1")])).await;
    until("the scope line", || rig.stand.sent_texts().iter().any(|t| t.contains("20 MB"))).await;
    rig.poll(batch("c2", vec![msg(2, USER, "/help 帮助", "ctx-2")])).await;
    until("the help in Chinese", || rig.stand.sent_texts().iter().any(|t| t.contains("20 MB 的图片"))).await;
}

// Red-team D4: another row appends a line (the groups line) to the hub's /help list; the scope line
// must still follow it.
#[tokio::test]
async fn the_scope_line_follows_a_help_that_has_a_line_appended() {
    let mut rig = rig("help-appended", false, false).await;
    rig.poll(batch("c1", vec![msg(1, USER, "hello", "ctx-1")])).await;
    until("the context", || !rig.turn_starts().is_empty()).await;
    let mut renderer = out_renderer(&rig);
    renderer.render(Outbound::Notice { chat: chat(), text: format!("{}\n\nGroups are not delivered here.", ragon_chat::hub::HELP) }).await;
    until("the scope line", || rig.stand.sent_texts().iter().any(|t| t.contains("20 MB"))).await;
}

// Red-team D6: a sign is not a hex digit.
#[test]
fn a_signed_pair_is_not_hex() {
    use ragon_chat::wechat_media::{hex, parse_key, unhex};
    assert!(unhex("+f").is_none() && unhex("-1").is_none());
    assert_eq!(unhex("0aFf"), Some(vec![0x0a, 0xff]));
    let raw = [0x11u8; 16];
    assert_eq!(parse_key(&hex(&raw)), Some(raw));
    for bad in ["", "zz", &"+1".repeat(16), &"g".repeat(32), &"1".repeat(31), &"1".repeat(33), "AAAA", "=", "\u{ff21}\u{ff21}", &"+1".repeat(32)] {
        assert_eq!(parse_key(bad), None, "{bad:?}");
    }
}

// Red-team D5: a vendor file name cannot spoof an extension with a bidirectional or zero-width
// character, and a kept name fits a file system's 255-byte limit.
#[test]
fn a_vendor_file_name_is_stripped_of_invisible_characters_and_fits_a_file_system() {
    use ragon_chat::wechat_media::clean_name;
    for raw in ["invoice\u{202e}fdp.exe", "a\u{2066}b.exe", "note\u{200b}.exe", "x\u{feff}y", "p\u{2069}q\u{200f}"] {
        let name = clean_name(raw, "fallback");
        assert!(!name.chars().any(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200b}'..='\u{200f}' | '\u{feff}')), "{raw:?} -> {name:?}");
    }
    assert_eq!(clean_name("invoice\u{202e}fdp.exe", "f"), "invoicefdp.exe");
    assert_eq!(clean_name("../../etc/passwd", "f"), "passwd");
    for raw in ["語".repeat(150), "😀".repeat(150), "a".repeat(400)] {
        let name = clean_name(&raw, "fallback");
        assert!(name.len() <= 200 && !name.is_empty(), "a {}-byte name: {} chars", name.len(), name.chars().count());
    }
    assert_eq!(clean_name("\u{200b}\u{202e}", "fallback"), "fallback");
}

// -- latency: message in, first visible output, answer out ---------------------------------------
//
// The poller, hub and renderer run for real against the iLink stand-in; the agent is the fake in
// `rig`, which answers `turn/start` at once and then says nothing until the test sends its events.
// The first two cases freeze Tokio time to check delivery despite a scheduler stall (#1627).

const BOUND: Duration = Duration::from_millis(500);

/// Waits (2 ms grain) until `check` holds and returns how long that took; panics after five seconds.
async fn took(what: &str, mut check: impl FnMut() -> bool) -> Duration {
    let started = std::time::Instant::now();
    while !check() {
        assert!(started.elapsed() < Duration::from_secs(5), "never happened: {what}");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    started.elapsed()
}

// A scheduler stall longer than the old latency budget, without loading the host.
fn stall_runtime() {
    std::thread::sleep(Duration::from_millis(650));
}

// Keep Tokio from auto-advancing while the loopback socket is waiting for I/O.
// Dropping the sender releases the blocking task before the test runtime shuts down.
fn stop_clock() -> std::sync::mpsc::Sender<()> {
    tokio::time::pause();
    let (hold, release) = std::sync::mpsc::channel();
    tokio::task::spawn_blocking(move || release.recv());
    hold
}

// A real-time watchdog only diagnoses a stuck stage. The paused Tokio clock
// prevents a sleep or delayed tick on the message path from satisfying it.
async fn without_timer(what: &str, action: impl std::future::Future) {
    let watchdog = async {
        let started = std::time::Instant::now();
        while started.elapsed() < Duration::from_secs(30) {
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        _ = action => {}
        _ = watchdog => panic!("waits on a timer or never happens: {what}"),
    }
}

async fn reached(what: &str, mut check: impl FnMut() -> bool) {
    without_timer(what, async {
        while !check() {
            tokio::task::yield_now().await;
        }
    })
    .await;
}

async fn poll_hello(rig: &mut Rig) {
    without_timer(
        "the poll round",
        rig.poll(batch("c1", vec![msg(1, USER, "hello", "ctx-1")])),
    )
    .await;
}

#[tokio::test]
async fn latency_a_polled_message_becomes_a_turn_after_a_scheduler_stall() {
    let mut rig = rig("lat-turn", false, false).await;
    let _clock = stop_clock();
    stall_runtime();
    poll_hello(&mut rig).await;
    reached("turn/start", || !rig.turn_starts().is_empty()).await;
}

#[tokio::test]
async fn latency_typing_and_the_working_line_appear_after_a_scheduler_stall() {
    let mut rig = rig("lat-first", false, false).await;
    let _clock = stop_clock();
    stall_runtime();
    poll_hello(&mut rig).await;
    // The agent has said nothing; the hub's own draft is what shows the turn is alive.
    reached("typing", || {
        !rig.stand.calls_to("/ilink/bot/sendtyping").is_empty()
    })
    .await;
    reached("the working line", || {
        rig.stand
            .sent_texts()
            .first()
            .is_some_and(|t| t == "working…")
    })
    .await;
    assert_eq!(
        rig.stand.sent_texts().len(),
        1,
        "one progress line per turn"
    );
}

#[tokio::test]
async fn latency_the_answer_is_sent_soon_after_the_turn_completes_and_typing_stops_with_it() {
    let mut best = Duration::MAX;
    for _ in 0..3 {
        let mut rig = rig("lat-answer", false, false).await;
        rig.poll(batch("c1", vec![msg(1, USER, "hello", "ctx-1")])).await;
        took("turn/start", || !rig.turn_starts().is_empty()).await;
        rig.events.send(event("item/agentMessage/delta", json!({ "threadId": "th1", "turnId": "tu1", "itemId": "a", "delta": "Looking" }))).unwrap();
        took("typing", || !rig.stand.calls_to("/ilink/bot/sendtyping").is_empty()).await;
        let started = std::time::Instant::now();
        rig.events.send(event("item/completed", json!({ "threadId": "th1", "turnId": "tu1", "item": { "type": "agentMessage", "id": "b", "text": "forty-two", "phase": "final_answer" } }))).unwrap();
        rig.events.send(event("turn/completed", json!({ "threadId": "th1", "turn": { "id": "tu1", "status": "completed" } }))).unwrap();
        took("the answer", || rig.stand.sent_texts().iter().any(|t| t.contains("forty-two"))).await;
        best = best.min(started.elapsed());
        // Typing ends with the answer: the count settles instead of growing every refresh.
        settle().await;
        let count = rig.stand.calls_to("/ilink/bot/sendtyping").len();
        settle().await;
        assert_eq!(rig.stand.calls_to("/ilink/bot/sendtyping").len(), count);
    }
    assert!(best < BOUND, "turn end -> answer sent took {best:?}, budget {BOUND:?}");
}

#[tokio::test]
async fn wechat_off_deletes_the_token_the_cursor_and_its_bindings_and_stops_the_bridge_for_good() {
    // The command reads a Windows node's service role under ProgramData, so the test runs again as a child
    // whose ProgramData is scratch: the machine's own role must not reach it.
    const ISOLATED: &str = "RAGON_TEST_WECHAT_OFF_ISOLATED";
    if std::env::var_os(ISOLATED).is_none() {
        let program_data = scratch("cli-off-program-data");
        let name = "wechat_off_deletes_the_token_the_cursor_and_its_bindings_and_stops_the_bridge_for_good";
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([name, "--exact", "--nocapture", "--test-threads=1"])
            .env(ISOLATED, "1")
            .env("ProgramData", &program_data)
            .output()
            .unwrap();
        let shown = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success() && shown.contains("1 passed"), "{shown}");
        let _ = std::fs::remove_dir_all(&program_data);
        return;
    }
    let mut rig = rig("cli-off", false, true).await;
    let mut bindings = Bindings::default();
    bindings.bind("wechat", USER, Binding { username: "ada".into(), key: "sk-ada".into(), chat: format!("wechat:{USER}") });
    bindings.bind("telegram", "42", Binding { username: "bob".into(), key: "sk-bob".into(), chat: "telegram:42".into() });
    bindings.save(&rig.dir).unwrap();
    rig.poll(batch("c1", vec![msg(1, USER, "hello", "ctx-1")])).await;
    until("task", || !rig.turn_starts().is_empty()).await;
    assert!(WechatState::path(&rig.dir).is_file(), "the poll left a cursor to delete");

    // The command the user types, on the running poller's own folder. Homes are scratch folders.
    let home = scratch("cli-off-home");
    let environment = Environment { codex_home: home.join(".ragon"), home: home.clone(), ragon: home.join("no-ragon"), accounts: Some(true) };
    let dirs = SupervisedDirs { chat_dir: Some(rig.dir.clone()), node_dir: None, state_dir: None };
    let args = ["wechat", "off"].map(str::to_owned);
    assert_eq!(run_cli_supervised(&args, environment.clone(), dirs.clone()).await, 0);

    assert!(!WechatConfig::path(&rig.dir).exists(), "the bot token is gone");
    assert!(!WechatState::path(&rig.dir).exists(), "the cursor is gone");
    let left = Bindings::load(&rig.dir);
    assert!(left.identities("wechat").is_empty(), "the WeChat pairing is gone");
    assert_eq!(left.identities("telegram"), vec!["42".to_string()], "another messenger's pairing stays");

    let polls = rig.stand.calls_to("/ilink/bot/getupdates").len();
    assert_eq!(rig.poller.step().await, Step::Stop);
    assert_eq!(rig.stand.calls_to("/ilink/bot/getupdates").len(), polls, "no request after off");
    // Started again, the bridge finds no WeChat: with nothing else set up it refuses to run.
    let restarted = tokio::time::timeout(Duration::from_secs(10), run_cli_supervised(&["serve".to_string()], environment, dirs)).await;
    assert_eq!(restarted.expect("the bridge started a WeChat that was turned off"), 1);
    let _ = std::fs::remove_dir_all(&home);
}

/// A primary that answers a redeem with `body` once the test lets it. Returns the home, the chat folder
/// and the two gates: the redeem arrived, and it may be answered.
async fn slow_primary(tag: &str, body: fn() -> axum::body::Body) -> (std::path::PathBuf, std::path::PathBuf, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
    let (entered, release) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
    let app = Router::new().route("/ragon/v1/bindings/redeem", axum::routing::post({
        let (entered, release) = (entered.clone(), release.clone());
        move || async move {
            entered.notify_one();
            release.notified().await;
            body()
        }
    }));
    let socket = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let gate = format!("http://{}", socket.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let home = scratch(tag);
    let settings = home.join(".config/dreamference");
    std::fs::create_dir_all(&settings).unwrap();
    std::fs::write(settings.join("service-key"), "test-key").unwrap();
    let dir = home.join("chat");
    ragon_chat::bindings::write_primary(&dir, &gate, "node", None).unwrap();
    config(&gate).save(&dir).unwrap();
    (home, dir, entered, release)
}

const REDEEMED: &str = r#"{"username":"member","key":"bound"}"#;

/// Pairs the WeChat user and, while the primary holds its answer, makes `change` to the setup. Whether
/// the pairing succeeded, and the chat folder.
async fn wechat_pair_while(tag: &str, body: fn() -> axum::body::Body, change: impl FnOnce(&std::path::Path)) -> (bool, std::path::PathBuf) {
    let (home, dir, entered, release) = slow_primary(tag, body).await;
    let user = chat();
    let (result, ()) = tokio::join!(
        ragon_chat::bindings::pair(&dir, &home, "wechat", "ABC234", USER, &user),
        async {
            tokio::time::timeout(Duration::from_secs(5), entered.notified()).await.unwrap();
            change(&dir);
            release.notify_one();
        }
    );
    (result.is_ok(), dir)
}

#[tokio::test]
async fn a_wechat_pairing_under_an_unchanged_setup_binds() {
    let (paired, dir) = wechat_pair_while("pair-same", || REDEEMED.into(), |_| {}).await;
    assert!(paired);
    assert_eq!(Bindings::load(&dir).get("wechat", USER).unwrap().username, "member");
}

/// The redeem reply is bounded: a chunked body past the cap is refused and nothing is bound.
#[tokio::test]
async fn oversized_chunked_wechat_pairing_reply_cannot_write_a_binding() {
    let body = || {
        let chunks = [Bytes::from_static(REDEEMED.as_bytes()), Bytes::from(vec![b' '; 65536])];
        axum::body::Body::from_stream(futures::stream::iter(chunks.map(Ok::<_, std::io::Error>)))
    };
    let (paired, dir) = wechat_pair_while("pair-big", body, |_| {}).await;
    assert!(!paired);
    assert!(!dir.join("bindings.json").exists());
}

/// A code redeemed under one setup never binds under another: `wechat off`, a new consent, or another bot.
#[tokio::test]
async fn a_late_wechat_pairing_reply_writes_nothing_after_the_setup_changed() {
    let changes: [(&str, fn(&mut WechatConfig)); 3] = [
        ("late-consent", |setup| setup.consented += 60),
        ("late-token", |setup| setup.bot_token.push('2')),
        ("late-root", |setup| setup.baseurl.push_str("/other")),
    ];
    for (tag, edit) in changes {
        let (paired, dir) = wechat_pair_while(tag, || REDEEMED.into(), |dir| {
            let mut setup = WechatConfig::load_unchecked(dir).unwrap();
            edit(&mut setup);
            setup.save(dir).unwrap();
        }).await;
        assert!(!paired, "{tag}");
        assert!(!dir.join("bindings.json").exists(), "{tag}");
    }
    let (paired, dir) = wechat_pair_while("late-off", || REDEEMED.into(), |dir| std::fs::remove_file(WechatConfig::path(dir)).unwrap()).await;
    assert!(!paired);
    assert!(!dir.join("bindings.json").exists());
}

/// An answer belongs to the pairing and the setup its question came under. Once the user is paired with
/// another account, or WeChat was set up again, it is not delivered, until the user writes again.
#[tokio::test]
async fn an_answer_from_an_earlier_pairing_or_setup_is_not_delivered() {
    for case in ["binding", "consent", "token", "root"] {
        let mut rig = rig(&format!("stale-{case}"), false, true).await;
        let bind = |username: &str, key: &str| {
            let mut bindings = Bindings::load(&rig.dir);
            bindings.bind("wechat", USER, Binding { username: username.into(), key: key.into(), chat: chat() });
            bindings.save(&rig.dir).unwrap();
        };
        bind("ada", "key-1");
        let mut renderer = out_renderer(&rig).with_accounts(true);
        let mut asked = Poller::new(IlinkApi::new(&rig.root, TOKEN), &config(&rig.root), rig.dir.clone(), mpsc::unbounded_channel().0, rig.shared.clone()).with_accounts(true);
        rig.stand.queue_updates(batch("c1", vec![msg(1, USER, "a private question", "ctx-1")]));
        asked.step().await;
        let answer = |text: &str| Outbound::Message { chat: chat(), markdown: text.to_string() };
        renderer.render(answer("the first answer")).await;
        assert_eq!(rig.stand.sent_texts(), ["the first answer"], "{case}");
        let mut setup = WechatConfig::load_unchecked(&rig.dir).unwrap();
        match case {
            "binding" => bind("bob", "key-2"),
            "consent" => setup.consented += 1,
            "token" => setup.bot_token.push('2'),
            _ => setup.baseurl.push_str("/other"),
        }
        setup.save(&rig.dir).unwrap();
        renderer.render(answer("ada's private answer")).await;
        assert_eq!(rig.stand.sent_texts(), ["the first answer"], "{case}");
        if case == "binding" {
            rig.poll(batch("c2", vec![msg(2, USER, "/help", "ctx-2")])).await;
            renderer.render(answer("bob's answer")).await;
            assert!(rig.stand.sent_texts().iter().any(|text| text == "bob's answer"), "the new pairing talks");
        }
    }
}

// ------------------------------------------------------------------ pairing and the primary (#2414, #2415)

/// A primary's redeem route that answers `status` (200 redeems, 400 is the gate's `invalid_code`),
/// the number of redeems it got, and its address.
async fn redeem_primary() -> (String, Arc<std::sync::atomic::AtomicU16>, Arc<std::sync::atomic::AtomicU32>) {
    use std::sync::atomic::Ordering;
    let (status, hits) = (Arc::new(std::sync::atomic::AtomicU16::new(200)), Arc::new(std::sync::atomic::AtomicU32::new(0)));
    let app = Router::new().route("/ragon/v1/bindings/redeem", axum::routing::post({
        let (status, hits) = (status.clone(), hits.clone());
        move || async move {
            hits.fetch_add(1, Ordering::SeqCst);
            let status = StatusCode::from_u16(status.load(Ordering::SeqCst)).unwrap();
            let body = match status.as_u16() {
                200 => json!({ "username": "ada", "key": "sk-ragon-1" }),
                400 => json!({ "error": { "message": "That code is not valid.", "type": "invalid_request_error", "param": null, "code": "invalid_code" } }),
                _ => json!({ "error": { "message": "No.", "type": "invalid_request_error", "param": null, "code": "forbidden" } }),
            };
            (status, axum::Json(body))
        }
        // Every key was revoked.
    })).route("/ragon/v1/bindings", axum::routing::get(|| async { StatusCode::UNAUTHORIZED }));
    let socket = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let gate = format!("http://{}", socket.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    (gate, status, hits)
}

/// The real poller of an unpaired binder on a node with accounts: its iLink stand-in, chat folder
/// (inside its own home, which holds the service key) and poller.
async fn unpaired_poller(tag: &str) -> (Stand, std::path::PathBuf, Poller) {
    let stand = Stand::default();
    let root = serve(&stand).await;
    let home = scratch(tag);
    let settings = home.join(".config/dreamference");
    std::fs::create_dir_all(&settings).unwrap();
    std::fs::write(settings.join("service-key"), "test-key").unwrap();
    let dir = home.join(".ragon/chat");
    std::fs::create_dir_all(&dir).unwrap();
    config(&root).save(&dir).unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let poller = Poller::new(IlinkApi::new(&root, TOKEN), &config(&root), dir.clone(), tx, Arc::default()).with_accounts(true);
    (stand, dir, poller)
}

/// The binder sends `count` well-formed codes, one poll round each.
async fn send_codes(stand: &Stand, poller: &mut Poller, first: u64, count: u64) {
    for id in first..first + count {
        stand.queue_updates(batch(&format!("c{id}"), vec![msg(id, USER, "ABC234", &format!("ctx-{id}"))]));
        poller.step().await;
    }
}

fn paired(dir: &std::path::Path) -> bool {
    !Bindings::load(dir).identities("wechat").is_empty()
}

#[tokio::test]
async fn an_unreachable_primary_does_not_lock_wechat_pairing() {
    let (stand, dir, mut poller) = unpaired_poller("unreachable").await;
    // A port nothing listens on.
    let dead = {
        let socket = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        format!("http://{}", socket.local_addr().unwrap())
    };
    ragon_chat::bindings::write_primary(&dir, &dead, "node", None).unwrap();
    send_codes(&stand, &mut poller, 1, 10).await;
    let replies = stand.sent_texts();
    let (gate, _status, hits) = redeem_primary().await;
    ragon_chat::bindings::write_primary(&dir, &gate, "node", None).unwrap();
    send_codes(&stand, &mut poller, 11, 1).await;
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1, "the code after ten outages reaches the primary");
    assert!(paired(&dir), "and pairs");
    assert_eq!(replies.len(), 10, "each try is answered: {replies:?}");
    assert!(replies.iter().all(|r| r.contains("accounts server")), "the reply says what is wrong: {replies:?}");
}

#[tokio::test]
async fn a_refused_service_key_is_not_a_wrong_wechat_code() {
    use std::sync::atomic::Ordering;
    let (stand, dir, mut poller) = unpaired_poller("refused-key").await;
    let (gate, status, hits) = redeem_primary().await;
    ragon_chat::bindings::write_primary(&dir, &gate, "node", None).unwrap();
    status.store(401, Ordering::SeqCst);
    send_codes(&stand, &mut poller, 1, 5).await;
    status.store(403, Ordering::SeqCst);
    send_codes(&stand, &mut poller, 6, 5).await;
    let replies = stand.sent_texts();
    assert_eq!(replies.len(), 10, "each try is answered: {replies:?}");
    assert!(replies.iter().all(|r| r.contains("refused this node")), "the reply says what is wrong: {replies:?}");
    status.store(200, Ordering::SeqCst);
    send_codes(&stand, &mut poller, 11, 1).await;
    assert_eq!(hits.load(Ordering::SeqCst), 11, "a refused key is not counted");
    assert!(paired(&dir));
}

#[tokio::test]
async fn ten_wrong_codes_still_lock_wechat_pairing() {
    use std::sync::atomic::Ordering;
    let (stand, dir, mut poller) = unpaired_poller("wrong-codes").await;
    let (gate, status, hits) = redeem_primary().await;
    ragon_chat::bindings::write_primary(&dir, &gate, "node", None).unwrap();
    status.store(400, Ordering::SeqCst);
    send_codes(&stand, &mut poller, 1, 10).await;
    status.store(200, Ordering::SeqCst);
    send_codes(&stand, &mut poller, 11, 1).await;
    assert_eq!(hits.load(Ordering::SeqCst), 10, "the eleventh code is not tried");
    assert!(!paired(&dir));
}

/// The binder unpaired on the Account page pairs again with `/pair <code>` inside the adapter's own
/// limit of ten wrong codes (#3860).
#[tokio::test]
async fn a_revoked_binder_pairs_again_inside_the_limit() {
    use std::sync::atomic::Ordering;
    for (tag, wrong, pairs) in [("again", 9u32, true), ("again-locked", 10, false)] {
        let (stand, dir, mut poller) = unpaired_poller(tag).await;
        let (gate, status, hits) = redeem_primary().await;
        ragon_chat::bindings::write_primary(&dir, &gate, "node", None).unwrap();
        let mut bindings = Bindings::default();
        bindings.bind("wechat", USER, Binding { username: "ada".into(), key: "sk-ragon-old".into(), chat: format!("wechat:{USER}") });
        bindings.save(&dir).unwrap();
        status.store(400, Ordering::SeqCst);
        for n in 0..=u64::from(wrong) {
            if n == u64::from(wrong) {
                status.store(200, Ordering::SeqCst);
            }
            stand.queue_updates(batch(&format!("c{n}"), vec![msg(n + 1, USER, "/pair ABC234", &format!("ctx-{n}"))]));
            poller.step().await;
            if n == 0 {
                assert!(!paired(&dir), "{tag}: the revoked pairing is gone");
            }
        }
        assert_eq!((hits.load(Ordering::SeqCst), paired(&dir)), (wrong + u32::from(pairs), pairs), "{tag}");
    }
}

#[tokio::test]
async fn bug_3729_every_answer_is_named_in_the_text_with_what_it_does() {
    let cases: [(&[&str], &str, &str); 5] = [
        (&["Approve once", "Decline"], "\nYES: Approve once\nNO: Decline", "Reply YES or NO (code "),
        (&["Queue it", "Cancel"], "\nYES: Queue it\nNO: Cancel", "Reply YES or NO (code "),
        // The answers say it themselves.
        (&["Yes", "No"], "", "Reply YES or NO (code "),
        (&["Delete it", "Keep it", "Decline"], "\n1. Delete it\n2. Keep it\n3. Decline", "Reply with the number of your choice (code "),
        // The answer is typed, and the question says how to decline.
        (&["Decline"], "", "(code "),
    ];
    let mut rig = rig("choices", false, false).await;
    rig.poll(batch("c0", vec![msg(1, USER, "hello", "ctx-1")])).await;
    let (out, seen) = mpsc::unbounded_channel();
    tokio::spawn(Renderer::new(IlinkApi::new(&rig.root, TOKEN), rig.dir.clone(), rig.shared.clone()).run(seen));
    for (n, (options, choices, how)) in cases.into_iter().enumerate() {
        let text = format!("Question {n}?");
        out.send(Outbound::Approval { chat: format!("wechat:{USER}"), id: format!("c{n}"), text: text.clone(), options: options.iter().map(|o| o.to_string()).collect() }).unwrap();
        until("the question", || rig.stand.sent_texts().iter().any(|sent| sent.starts_with(&text))).await;
        let sent = rig.stand.sent_texts().into_iter().find(|sent| sent.starts_with(&text)).unwrap();
        assert!(sent.starts_with(&format!("{text}{choices}\n")) && sent.lines().last().unwrap().starts_with(how), "{options:?}: {sent}");
    }
}

#[tokio::test]
async fn bug_3729_an_approval_that_wechat_does_not_take_is_reported_to_the_hub() {
    let rig = rig("not-shown", false, false).await;
    let (hub, mut inbound) = mpsc::unbounded_channel();
    // The user has not written since the bridge started, so nothing can be sent to them.
    let mut renderer = Renderer::new(IlinkApi::new(&rig.root, TOKEN), rig.dir.clone(), rig.shared.clone()).with_hub(&hub);
    let chat = format!("wechat:{USER}");
    renderer.render(Outbound::Approval { chat: chat.clone(), id: "ab".into(), text: "Run?".into(), options: vec!["Approve once".into(), "Decline".into()] }).await;
    assert!(rig.stand.sent_texts().is_empty());
    assert_eq!(inbound.try_recv().ok(), Some(Inbound::NotShown { chat, approval: "ab".into() }));
}

#[tokio::test]
async fn bug_3730_a_yes_written_under_a_question_that_is_gone_needs_the_code_of_the_next_one() {
    // The question is named by the code under it, or by the one in the line that asks again.
    for (tag, by_the_question) in [("late-yes-code", true), ("late-yes-name", false)] {
        let mut rig = rig(tag, false, false).await;
        let first = open_approval(&mut rig, 1, 71).await;
        rig.events.send(event("serverRequest/resolved", json!({ "threadId": "th1", "requestId": 71 }))).unwrap();
        rig.events.send(json!({ "id": 72, "method": "item/commandExecution/requestApproval", "params": { "threadId": "th1", "command": "rm x", "reason": "clean", "cwd": "/w" } })).unwrap();
        let codes = |rig: &Rig| rig.stand.sent_texts().iter().filter_map(|t| t.split("Reply YES or NO (code ").nth(1).map(|rest| rest[..4].to_string())).collect::<Vec<_>>();
        until("the next question", || codes(&rig).len() == 2).await;
        let next = codes(&rig).remove(1);
        assert_ne!(first, next);
        rig.poll(batch("a1", vec![msg(2, USER, "YES", "ctx-2")])).await;
        settle().await;
        assert!(rig.responses.lock().unwrap().is_empty(), "a delayed yes answered the next question");
        let asked_again = |rig: &Rig| rig.stand.sent_texts().into_iter().find(|t| t.contains("nothing was answered") && t.contains("rm x"));
        until("the question again", || asked_again(&rig).is_some()).await;
        let again = asked_again(&rig).unwrap();
        let name = again.split("Reply YES ").nth(1).unwrap()[..8].to_string();
        assert!(again.contains(&format!("or NO {name}.\nYES: Approve once\nNO: Decline")), "{again}");
        rig.poll(batch("a2", vec![msg(3, USER, &format!("YES {}", if by_the_question { &next } else { &name }), "ctx-3")])).await;
        until("the answer", || !rig.responses.lock().unwrap().is_empty()).await;
        let (id, result) = rig.responses.lock().unwrap()[0].clone();
        assert_eq!((id, result["decision"].as_str()), (json!(72), Some("accept")));
    }
}

/// The code under an earlier list of choices still picks that choice while a newer question takes any text.
#[tokio::test]
async fn a_number_with_the_shown_code_picks_that_choice_under_a_free_text_question() {
    let mut rig = rig("pick-earlier", false, false).await;
    open_question(&mut rig, &["Red", "Blue"], 70).await;
    rig.events.send(json!({ "id": 71, "method": "item/tool/requestUserInput", "params": { "threadId": "th1", "questions": [{ "id": "q2", "header": "Name", "question": "Which name?", "options": [] }] } })).unwrap();
    until("the newer question", || rig.stand.sent_texts().iter().any(|t| t.contains("Which name?"))).await;
    let text = rig.stand.sent_texts().into_iter().find(|t| t.contains("Which one?")).unwrap();
    let code: String = text.split("(code ").nth(1).unwrap().chars().take(4).collect();
    rig.poll(batch("q1", vec![msg(2, USER, &format!("2 {code}"), "ctx-2")])).await;
    until("answered", || !rig.responses.lock().unwrap().is_empty()).await;
    settle().await;
    {
        let responses = rig.responses.lock().unwrap();
        assert_eq!(responses.len(), 1, "the newer question is still open");
        assert_eq!((&responses[0].0, &responses[0].1), (&json!(70), &json!({ "answers": { "q1": { "answers": ["Blue"] } } })));
    }
    assert_eq!(rig.turn_starts().len(), 1);
}

/// The bare code `ragon pair` prints pairs a revoked binder again, as it does one never paired.
#[tokio::test]
async fn a_revoked_binder_pairs_again_with_the_bare_code() {
    use std::sync::atomic::Ordering;
    let (stand, dir, mut poller) = unpaired_poller("bare-again").await;
    let (gate, _status, hits) = redeem_primary().await;
    ragon_chat::bindings::write_primary(&dir, &gate, "node", None).unwrap();
    let mut bindings = Bindings::default();
    bindings.bind("wechat", USER, Binding { username: "ada".into(), key: "sk-ragon-old".into(), chat: format!("wechat:{USER}") });
    bindings.save(&dir).unwrap();
    stand.queue_updates(batch("c1", vec![msg(1, USER, "ABC234", "ctx-1")]));
    poller.step().await;
    assert_eq!(hits.load(Ordering::SeqCst), 1, "the code reaches the primary");
    assert_ne!(Bindings::load(&dir).get("wechat", USER).map(|b| b.key.clone()).as_deref(), Some("sk-ragon-old"));
    assert!(paired(&dir));
}

/// A stopped bridge says that it stopped, not that the chat was never paired.
#[tokio::test]
async fn a_stopped_bridge_says_so_to_a_message() {
    let (stand, dir, mut poller) = unpaired_poller("stopped-hint").await;
    std::fs::write(dir.join("primary.json"), json!({ "gate": "http://127.0.0.1:9", "node_id": "first-node" }).to_string()).unwrap();
    let record = json!({ "primary_id": "second-node", "primary_name": "Second", "authority_sha256": "ab".repeat(32), "kind": null });
    std::fs::write(dir.parent().unwrap().join("primary.json"), record.to_string()).unwrap();
    stand.queue_updates(batch("c1", vec![msg(1, USER, "hello", "ctx-1")]));
    poller.step().await;
    let sent = stand.sent_texts();
    assert!(sent.len() == 1 && sent[0].contains("has stopped") && sent[0].contains("ragon pair wechat"), "{sent:?}");
}

#[tokio::test]
async fn a_number_with_the_shown_code_picks_that_choice() {
    let mut rig = rig("pick-code", false, false).await;
    open_question(&mut rig, &["Red", "Blue"], 70).await;
    let text = rig.stand.sent_texts().into_iter().find(|t| t.contains("Which one?")).unwrap();
    let code: String = text.split("(code ").nth(1).unwrap().chars().take(4).collect();
    // A number outside the list answers nothing and never becomes a task.
    rig.poll(batch("q1", vec![msg(2, USER, &format!("7 {code}"), "ctx-2")])).await;
    settle().await;
    assert!(rig.responses.lock().unwrap().is_empty(), "there is no seventh choice");
    assert_eq!(rig.turn_starts().len(), 1, "a reply naming an open code never reaches the model");
    rig.poll(batch("q2", vec![msg(3, USER, &format!("2 {code}"), "ctx-3")])).await;
    until("answered", || !rig.responses.lock().unwrap().is_empty()).await;
    assert_eq!(rig.responses.lock().unwrap()[0].1, json!({ "answers": { "q1": { "answers": ["Blue"] } } }));
    assert_eq!(rig.turn_starts().len(), 1);
}
