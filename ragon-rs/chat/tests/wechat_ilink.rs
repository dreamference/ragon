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
use ragon_chat::bindings::{Binding, Bindings};
use ragon_chat::agent::AgentCommand;
use ragon_chat::agent::AgentHandle;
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
use tokio::sync::mpsc;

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

/// The stand-in server: every call recorded, queued answers for the long polls.
#[derive(Clone, Default)]
struct Stand {
    calls: Arc<Mutex<Vec<Call>>>,
    hold_media: Arc<Mutex<Option<(&'static str, Arc<tokio::sync::Notify>)>>>,
    revoke_after_send: Arc<Mutex<Option<std::path::PathBuf>>>,
    hold_poll: Arc<Mutex<Option<Arc<tokio::sync::Notify>>>>,
    hold_ticket: Arc<Mutex<Option<Arc<tokio::sync::Notify>>>>,
    typing_error: Arc<Mutex<Option<String>>>,
    oversized: Arc<Mutex<bool>>,
    updates: Arc<Mutex<VecDeque<Value>>>,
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
    let media_gate = {
        let mut gate = stand.hold_media.lock().unwrap();
        if gate.as_ref().is_some_and(|(path, _)| *path == uri.path()) { gate.take() } else { None }
    };
    if let Some((_, release)) = media_gate { release.notified().await; }
    if uri.path() == "/ilink/bot/sendmessage" {
        if let Some(dir) = stand.revoke_after_send.lock().unwrap().take() {
            let mut cfg = WechatConfig::load_unchecked(&dir).unwrap();
            cfg.users.clear();
            cfg.save(&dir).unwrap();
        }
    }
    if uri.path() == "/ilink/bot/getupdates" {
        let hold = stand.hold_poll.lock().unwrap().take();
        if let Some(hold) = hold { hold.notified().await; }
        if *stand.oversized.lock().unwrap() {
            let chunks = vec![Bytes::from_static(br#"{"ret":0,"get_updates_buf":"bad","msgs":[]}"#), Bytes::from(vec![b' '; 1024 * 1024])];
            return axum::body::Body::from_stream(futures::stream::iter(chunks.into_iter().map(Ok::<_, std::io::Error>))).into_response();
        }
    }
    if uri.path() == "/ilink/bot/getconfig" {
        let hold = stand.hold_ticket.lock().unwrap().take();
        if let Some(hold) = hold { hold.notified().await; }
    }
    if stand.typing_error.lock().unwrap().as_deref() == Some(uri.path()) {
        return axum::Json(json!({"errcode":-14})).into_response();
    }
    let answer = match (method.as_str(), uri.path()) {
        ("POST", "/ilink/bot/get_bot_qrcode") => json!({ "qrcode": "QR1", "qrcode_img_content": "https://liteapp.weixin.qq.com/q/abc" }),
        ("GET", "/ilink/bot/get_qrcode_status") => stand.statuses.lock().unwrap().pop_front().unwrap_or_else(|| json!({ "status": "wait" })),
        ("POST", "/ilink/bot/getupdates") if stand.redirect_to.lock().unwrap().is_some() => {
            let target = stand.redirect_to.lock().unwrap().clone().unwrap();
            return (StatusCode::FOUND, [("location", target)]).into_response();
        }
        ("POST", "/ilink/bot/getupdates") => {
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
            if param == "OPEN" {
                use futures::StreamExt;
                let block = Bytes::from(vec![0; 64 * 1024]);
                let count = wechat_media::padded_len(wechat_media::LIMIT) / block.len() + 1;
                // Cross the cap with chunked data, then leave the response open without sending more.
                let chunks = futures::stream::iter((0..count).map(move |_| Ok::<_, std::io::Error>(block.clone())));
                return axum::body::Body::from_stream(chunks.chain(futures::stream::pending())).into_response();
            }
            if param == "HUGE" {
                return vec![0u8; wechat_media::padded_len(wechat_media::LIMIT) + 16].into_response();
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
    let app = Router::new().fallback(ilink).layer(axum::extract::DefaultBodyLimit::max(wechat_media::LIMIT + 1024)).with_state(stand.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    root
}

struct Scratch(tempfile::TempDir);

impl std::ops::Deref for Scratch {
    type Target = std::path::Path;
    fn deref(&self) -> &Self::Target { self.0.path() }
}

impl AsRef<std::path::Path> for Scratch {
    fn as_ref(&self) -> &std::path::Path { self.0.path() }
}

fn scratch(tag: &str) -> Scratch {
    Scratch(tempfile::Builder::new().prefix(tag).tempdir().unwrap())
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
    _storage: Scratch,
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
    let storage = scratch(tag);
    let dir = storage.join("chat");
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
                AgentCommand::Request { method, params, reply } => {
                    log.lock().unwrap().push((method.clone(), params.clone()));
                    let _ = reply.send(script(&method, &params));
                }
                AgentCommand::Respond { id, result } => resp.lock().unwrap().push((id, result)),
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
    let mut hub_config = HubConfig::new(dir.to_path_buf());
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
    Rig { _storage: storage, stand, dir, poller, events, hub_in, agent_log, responses, root, shared: shared_out, uploads }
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
    let mut again = Poller::new(api, &config(&rig.root), rig.dir.to_path_buf(), rig.hub_in.clone(), Arc::default());
    again.step().await;
    assert_eq!(rig.stand.calls_to("/ilink/bot/getupdates")[2].body["get_updates_buf"], "cur-2");
}

#[tokio::test]
async fn only_paired_users_are_answered_and_a_redelivery_is_dropped() {
    let mut rig = rig("paired", false, false).await;
    rig.poll(batch("c1", vec![msg(1, "stranger@im.wechat", "do things", "ctx-x"), msg(2, BOT, "echo", "ctx-b")])).await;
    settle().await;
    assert!(rig.turn_starts().is_empty());
    assert!(rig.stand.calls_to("/ilink/bot/sendmessage").is_empty(), "a stranger gets no answer at all");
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
    let mut poller = Poller::new(api, &config(&rig.root), rig.dir.to_path_buf(), tx, Arc::default()).with_accounts(true);
    rig.stand.queue_updates(batch("c2", vec![msg(3, USER, "hello again", "ctx-3"), msg(4, "stranger@im.wechat", "hi", "ctx-4")]));
    poller.step().await;
    assert_eq!(seen.try_recv().unwrap(), Inbound::Text { chat: format!("wechat:{USER}"), text: "hello again".into() });
    assert!(seen.try_recv().is_err(), "the stranger's message never reached the hub");
    let stranger_replies = rig.stand.calls_to("/ilink/bot/sendmessage").iter().filter(|c| c.body["msg"]["to_user_id"] == "stranger@im.wechat").count();
    assert_eq!(stranger_replies, 0);
}

async fn open_approval(rig: &mut Rig, task_id: u64, request_id: u64) -> String {
    // Wait for a NEW turn: an earlier turn of the same test already satisfies "any turn started".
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

// The acceptance script's sequence (scripts/messenger_acceptance.py, spec §11.2): "ping" is answered
// "pong", one approval is approved, the next is declined, in one conversation.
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

    rig.events.send(json!({ "id": 62, "method": "item/commandExecution/requestApproval", "params": { "threadId": "th1", "command": "rm -rf build", "reason": "clean", "cwd": "/w" } })).unwrap();
    until("the second approval text", || rig.stand.sent_texts().iter().filter(|t| t.contains("Reply YES or NO (code ")).count() == 2).await;
    rig.poll(batch("a2", vec![msg(4, USER, "NO", "ctx-4")])).await;
    until("declined", || rig.responses.lock().unwrap().len() == 2).await;
    let responses = rig.responses.lock().unwrap().clone();
    assert_eq!((responses[0].0.clone(), responses[1].0.clone()), (json!(61), json!(62)));
    assert_eq!(responses[1].1["decision"], "decline");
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
async fn removal_after_the_first_part_stops_a_split_answer() {
    let stand = Stand::default();
    let root = serve(&stand).await;
    let dir = scratch("split-removal");
    let cfg = config(&root);
    cfg.save(&dir).unwrap();
    let shared: wechat_ilink::SharedRef = Arc::default();
    let api = IlinkApi::new(&root, TOKEN);
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut poller = Poller::new(api.clone(), &cfg, dir.to_path_buf(), tx, shared.clone());
    stand.queue_updates(batch("c", vec![msg(1, USER, "start", "ctx")]));
    poller.step().await;
    *stand.revoke_after_send.lock().unwrap() = Some(dir.to_path_buf());
    let mut renderer = Renderer::new(api, dir.to_path_buf(), shared);
    renderer.render(ragon_chat::hub::Outbound::Message {
        chat: wechat_ilink::chat_key(USER),
        markdown: "word ".repeat(900),
    }).await;
    assert!(WechatConfig::load_unchecked(&dir).unwrap().users.is_empty());
    assert_eq!(stand.sent_texts().len(), 1);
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
            let dir = dir.to_path_buf();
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

#[test]
fn kw5_a_message_that_names_a_group_is_dropped_before_anything_reads_it() {
    let response = json!({ "msgs": [
        { "message_id": 1, "message_type": 1, "from_user_id": "u1", "group_id": "g9", "item_list": [{ "type": 1, "text_item": { "text": "@bot do it" } }] },
        { "message_id": 2, "message_type": 1, "from_user_id": "u1", "chat_type": "group", "item_list": [{ "type": 1, "text_item": { "text": "x" } }] },
        { "message_id": 3, "message_type": 1, "from_user_id": "u1", "item_list": [{ "type": 1, "text_item": { "text": "direct" } }] },
    ] });
    let kept = wechat_ilink::parse_updates(&response, "bot");
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].text, "direct");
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
    assert!(rig.uploads.lock().unwrap().is_empty() && rig.turn_starts().is_empty());
    // Outbound: over the limit sends the line and asks iLink for nothing.
    let mut renderer = out_renderer(&rig);
    renderer.render(Outbound::File { chat: chat(), name: "z.bin".into(), bytes: vec![0; wechat_media::LIMIT + 1] }).await;
    assert!(rig.stand.calls_to("/ilink/bot/getuploadurl").is_empty());
    assert_eq!(rig.stand.sent_texts().iter().filter(|t| t.contains("20 MB")).count(), 3);
}

#[tokio::test]
async fn chunked_media_is_rejected_as_soon_as_it_crosses_the_limit() {
    let stand = Stand::default();
    let root = serve(&stand).await;
    let api = IlinkApi::new(&root, TOKEN).with_cdn(&format!("{root}/c2c"));
    let item = wechat_media::MediaRef {
        kind: wechat_media::Kind::File, param: "OPEN".into(), key: KEY,
        name: "sample.bin".into(), declared: None,
    };
    let result = tokio::time::timeout(Duration::from_secs(5), api.download_media(&item)).await
        .expect("reject an oversized transfer before EOF");
    assert!(matches!(result, Err(wechat_ilink::MediaError::TooBig)));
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

#[tokio::test]
async fn an_image_of_exactly_20_mb_makes_the_round_trip_and_one_more_block_is_refused() {
    let mut rig = rig("image-limit", false, false).await;
    rig.poll(batch("c1", vec![msg(1, USER, "hello", "ctx-1")])).await;
    until("the context", || !rig.turn_starts().is_empty()).await;
    let mut image = png();
    image.resize(wechat_media::LIMIT, 0x5A);
    let mut renderer = out_renderer(&rig);
    renderer.render(Outbound::File { chat: chat(), name: "big.png".into(), bytes: image.clone() }).await;
    let sent = rig.stand.calls_to("/ilink/bot/sendmessage");
    let item = sent.last().unwrap().body["msg"]["item_list"][0].clone();
    assert_eq!(item["type"].as_i64(), Some(2));
    // `mid_size` is the sealed length, which is over the plaintext limit by the padding.
    let mid = item["image_item"]["mid_size"].as_u64().unwrap();
    assert_eq!(mid, wechat_media::padded_len(wechat_media::LIMIT) as u64);
    assert!(mid > wechat_media::LIMIT as u64);
    rig.poll(batch("c2", vec![media_msg(2, "ctx-2", vec![item.clone()])])).await;
    until("it came back", || rig.uploads.lock().unwrap().len() == 1).await;
    assert!(rig.uploads.lock().unwrap()[0].2 == image, "the same bytes");
    // An image declaring more than the padded limit is refused unfetched; a file still by plain length.
    let mut over = item;
    over["image_item"]["mid_size"] = json!(mid + 16);
    let before = rig.stand.calls_to("/c2c/download").len();
    rig.poll(batch("c3", vec![media_msg(3, "ctx-3", vec![over])])).await;
    until("the line", || rig.stand.sent_texts().iter().any(|t| t.contains("20 MB"))).await;
    assert_eq!(rig.stand.calls_to("/c2c/download").len(), before);
    assert_eq!(rig.uploads.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn stale_poll_success_cannot_clear_a_concurrent_send_suspension() {
    let mut rig = rig("stale-poll", false, false).await;
    rig.poll(batch("before", vec![msg(1, USER, "start", "ctx")])).await;
    until("turn started", || !rig.turn_starts().is_empty()).await;
    *rig.stand.send_answer.lock().unwrap() = Some(json!({"ret":-14}));
    let release = Arc::new(tokio::sync::Notify::new());
    *rig.stand.hold_poll.lock().unwrap() = Some(release.clone());
    rig.stand.queue_updates(batch("stale", vec![msg(2, USER, "queued", "ctx")]));
    let stand = rig.stand.clone();
    let dir = rig.dir.to_path_buf();
    let events = rig.events.clone();
    let (_, until_time) = tokio::join!(rig.poller.step(), async {
        until("second poll blocked", || stand.calls_to("/ilink/bot/getupdates").len() == 2).await;
        events.send(event("item/completed", json!({"threadId":"th1","turnId":"tu1","item":{"type":"agentMessage","id":"a","text":"answer","phase":"final_answer"}}))).unwrap();
        events.send(event("turn/completed", json!({"threadId":"th1","turn":{"id":"tu1","status":"completed"}}))).unwrap();
        until("send suspended", || WechatState::load(&dir).paused_until > store::now_secs()).await;
        let until_time = WechatState::load(&dir).paused_until;
        release.notify_one();
        until_time
    });
    let after = WechatState::load(&rig.dir);
    assert_eq!(after.paused_until, until_time);
    assert_eq!(after.cursor, "before");
}

#[tokio::test]
async fn a_direct_refusal_records_vendor_suspension() {
    let mut direct = rig("direct-pause", false, false).await;
    *direct.stand.send_answer.lock().unwrap() = Some(json!({"errcode":-14}));
    let mut image = msg(1, USER, "", "ctx");
    image["item_list"] = json!([{"type":2,"image_item":{}}]);
    direct.poll(batch("c", vec![image])).await;
    assert!(WechatState::load(&direct.dir).paused_until > store::now_secs());
}

async fn check_typing_suspension(path: &str) {
    let mut typing = rig("typing-pause", false, false).await;
    *typing.stand.typing_error.lock().unwrap() = Some(path.to_string());
    typing.poll(batch("c", vec![msg(1, USER, "start", "ctx")])).await;
    until("typing suspended", || WechatState::load(&typing.dir).paused_until > store::now_secs()).await;
    assert_eq!(typing.stand.calls_to(path).len(), 1);
}

#[tokio::test]
async fn ticket_refusal_suspends_the_session() { check_typing_suspension("/ilink/bot/getconfig").await; }

#[tokio::test]
async fn typing_refusal_suspends_the_session() { check_typing_suspension("/ilink/bot/sendtyping").await; }

#[tokio::test]
async fn account_removal_and_off_revoke_queued_answers_and_typing() {
    for off in [false, true] {
        let mut rig = rig("revoked", false, true).await;
        let mut bindings = Bindings::default();
        bindings.bind("wechat", USER, Binding { username: "member".into(), key: "key".into(), chat: format!("wechat:{USER}") });
        bindings.save(&rig.dir).unwrap();
        rig.poll(batch("c", vec![msg(1, USER, "start", "ctx")])).await;
        until("typing started", || !rig.stand.calls_to("/ilink/bot/sendtyping").is_empty()).await;
        let args = if off { vec!["wechat".into(), "off".into()] } else { vec!["wechat".into(), "remove".into(), USER.into()] };
        let home = rig.dir.parent().unwrap().to_path_buf();
        let env = ragon_chat::cli::Environment { codex_home: home.clone(), ragon: home.join("unused"), home, accounts: Some(true) };
        assert_eq!(ragon_chat::cli::run_cli(&args, env).await, 0);
        assert!(Bindings::load(&rig.dir).get("wechat", USER).is_none());
        let typing = rig.stand.calls_to("/ilink/bot/sendtyping").len();
        let sent = rig.stand.calls_to("/ilink/bot/sendmessage").len();
        rig.events.send(event("item/completed", json!({"threadId":"th1","turnId":"tu1","item":{"type":"agentMessage","id":"a","text":"private answer","phase":"final_answer"}}))).unwrap();
        rig.events.send(event("turn/completed", json!({"threadId":"th1","turn":{"id":"tu1","status":"completed"}}))).unwrap();
        rig.poll(batch("later", vec![msg(2, USER, "another task", "new-ctx")])).await;
        settle().await;
        assert_eq!(rig.stand.calls_to("/ilink/bot/sendtyping").len(), typing);
        assert_eq!(rig.stand.calls_to("/ilink/bot/sendmessage").len(), sent);
        assert_eq!(rig.turn_starts().len(), 1);
    }
}

#[tokio::test]
async fn oversized_chunked_poll_cannot_advance_the_cursor_or_dispatch() {
    let mut rig = rig("large-poll", false, false).await;
    *rig.stand.oversized.lock().unwrap() = true;
    assert_ne!(rig.poller.step().await, Step::Again(Duration::ZERO));
    assert!(WechatState::load(&rig.dir).cursor.is_empty());
    assert!(rig.turn_starts().is_empty() && rig.stand.calls_to("/ilink/bot/sendmessage").is_empty());
}

#[tokio::test]
async fn withdrawn_recipient_cannot_use_an_inflight_typing_ticket() {
    let mut rig = rig("stale-ticket", false, false).await;
    let release = Arc::new(tokio::sync::Notify::new());
    *rig.stand.hold_ticket.lock().unwrap() = Some(release.clone());
    rig.poll(batch("c", vec![msg(1, USER, "start", "ctx")])).await;
    until("ticket requested", || !rig.stand.calls_to("/ilink/bot/getconfig").is_empty()).await;
    let mut cfg = config(&rig.root);
    cfg.users.clear();
    cfg.save(&rig.dir).unwrap();
    release.notify_one();
    settle().await;
    assert!(rig.stand.calls_to("/ilink/bot/sendtyping").is_empty());
}

#[tokio::test]
async fn queued_answer_requires_current_recipient_and_setup() {
    for disable in [false, true] {
        let mut rig = rig("stale-answer", false, false).await;
        rig.poll(batch("c", vec![msg(1, USER, "start", "ctx")])).await;
        until("turn started", || !rig.turn_starts().is_empty()).await;
        if disable {
            std::fs::remove_file(WechatConfig::path(&rig.dir)).unwrap();
        } else {
            let mut cfg = config(&rig.root);
            cfg.users.clear();
            cfg.save(&rig.dir).unwrap();
        }
        let count = rig.stand.calls_to("/ilink/bot/sendmessage").len();
        rig.events.send(event("item/completed", json!({"threadId":"th1","turnId":"tu1","item":{"type":"agentMessage","id":"a","text":"late answer","phase":"final_answer"}}))).unwrap();
        rig.events.send(event("turn/completed", json!({"threadId":"th1","turn":{"id":"tu1","status":"completed"}}))).unwrap();
        settle().await;
        assert_eq!(rig.stand.calls_to("/ilink/bot/sendmessage").len(), count);
    }
}

#[tokio::test]
async fn late_pairing_reply_cannot_recreate_a_binding_after_off() {
    use axum::{Router, routing::post};
    use ragon_chat::bindings::{pair, write_primary};
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let gate = Router::new().route("/ragon/v1/bindings/redeem", post({
        let entered = entered.clone();
        let release = release.clone();
        move || async move {
            entered.notify_one();
            release.notified().await;
            axum::Json(json!({"username":"member","key":"bound"}))
        }
    }));
    let socket = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let endpoint = format!("http://{}", socket.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(socket, gate).await.unwrap() });
    let home = scratch("pair-off");
    let dir = home.join("chat");
    let settings = home.join(".config/dreamference");
    std::fs::create_dir_all(&settings).unwrap();
    std::fs::write(settings.join("service-key"), "test-key").unwrap();
    write_primary(&dir, &endpoint, "node", None).unwrap();
    config(&endpoint).save(&dir).unwrap();
    let (result, ()) = tokio::join!(pair(&dir, &home, "wechat", "ABC234", USER, "wechat:member"), async {
        tokio::time::timeout(Duration::from_secs(3), entered.notified()).await.unwrap();
        let env = ragon_chat::cli::Environment { codex_home: home.to_path_buf(), home: home.to_path_buf(), ragon: home.join("unused"), accounts: Some(true) };
        assert_eq!(ragon_chat::cli::run_cli(&["wechat".into(), "off".into()], env).await, 0);
        release.notify_one();
    });
    assert!(result.is_err());
    assert!(!dir.join("bindings.json").exists());
}

/// The WeChat redeem reply is bounded like WeCom's: a chunked body past the cap is refused and nothing is bound.
#[tokio::test]
async fn oversized_chunked_wechat_pairing_reply_cannot_write_a_binding() {
    use axum::{Router, body::{Body, Bytes}, routing::post};
    use ragon_chat::bindings::{pair, write_primary};
    let app = Router::new().route("/ragon/v1/bindings/redeem", post(|| async {
        let chunks = vec![Bytes::from_static(br#"{"username":"member","key":"key"}"#), Bytes::from(vec![b' '; 65536])];
        Body::from_stream(futures::stream::iter(chunks.into_iter().map(Ok::<_, std::io::Error>)))
    }));
    let socket = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let endpoint = format!("http://{}", socket.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let home = scratch("pair-big");
    let dir = home.join("chat");
    let settings = home.join(".config/dreamference");
    std::fs::create_dir_all(&settings).unwrap();
    std::fs::write(settings.join("service-key"), "test-key").unwrap();
    write_primary(&dir, &endpoint, "node", None).unwrap();
    config(&endpoint).save(&dir).unwrap();
    assert!(pair(&dir, &home, "wechat", "ABC234", USER, "wechat:member").await.is_err());
    assert!(!dir.join("bindings.json").exists());
}

#[test]
fn same_tag_fixtures_own_distinct_roots_and_cleanup_only_their_own_files() {
    let first = scratch("same-tag");
    let marker = first.join("marker");
    std::fs::write(&marker, b"keep").unwrap();
    let second = scratch("same-tag");
    assert_ne!(first.as_ref(), second.as_ref());
    let second_root = second.to_path_buf();
    drop(second);
    assert!(!second_root.exists());
    assert_eq!(std::fs::read(marker).unwrap(), b"keep");
}

async fn revoke_during_upload(path: &'static str, next: &str) {
    let mut rig = rig("revoke-upload", false, false).await;
    rig.poll(batch("first", vec![msg(1, USER, "hello", "ctx")])).await;
    until("turn", || !rig.turn_starts().is_empty()).await;
    let mut renderer = out_renderer(&rig);
    let send = renderer.render(Outbound::File { chat: chat(), name: "message.txt".into(), bytes: b"data".to_vec() });
    let release = Arc::new(tokio::sync::Notify::new());
    *rig.stand.hold_media.lock().unwrap() = Some((path, release.clone()));
    let before = rig.stand.calls_to(next).len();
    tokio::join!(send, async {
        until("request in progress", || !rig.stand.calls_to(path).is_empty()).await;
        std::fs::remove_file(rig.dir.join("wechat.json")).unwrap();
        release.notify_one();
    });
    assert_eq!(rig.stand.calls_to(next).len(), before);
}

#[tokio::test]
async fn revocation_after_slot_prevents_upload() {
    revoke_during_upload("/ilink/bot/getuploadurl", "/c2c/upload").await;
}

#[tokio::test]
async fn revocation_after_upload_prevents_vendor_message() {
    revoke_during_upload("/c2c/upload", "/ilink/bot/sendmessage").await;
}

#[tokio::test]
async fn revocation_during_download_prevents_delivery_and_further_downloads() {
    let mut rig = rig("revoke-download", false, false).await;
    rig.stand.host("IMG", &KEY, &png());
    let stand = rig.stand.clone();
    let dir = rig.dir.clone();
    let release = Arc::new(tokio::sync::Notify::new());
    *stand.hold_media.lock().unwrap() = Some(("/c2c/download", release.clone()));
    let poll = rig.poll(batch("c1", vec![media_msg(1, "ctx", vec![image_item("IMG"), image_item("IMG")])]));
    tokio::join!(poll, async {
        until("download started", || !stand.calls_to("/c2c/download").is_empty()).await;
        std::fs::remove_file(dir.join("wechat.json")).unwrap();
        release.notify_one();
    });
    settle().await;
    assert_eq!(stand.calls_to("/c2c/download").len(), 1);
    assert!(rig.uploads.lock().unwrap().is_empty());
    assert!(rig.turn_starts().is_empty());
}
