//! The KakaoTalk adapter (KW7, spec §5 and §11) against stand-ins, with no account and no network:
//! a skill-request client that POSTs through a stand-in relay (a plain TCP pass-through, as the
//! relay box's haproxy is, §4) to the real hooks listener with a test certificate, a stand-in hub
//! that reads what the adapter forwards and answers with the hub's `Outbound` messages, and a
//! callback receiver that accepts each callback URL once and records every POST.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use ragon_chat::hooks::{self, HooksConfig};
use ragon_chat::hub::{Inbound, Outbound};
use ragon_chat::kakao::{self, Kakao, KakaoConfig, Options};
use rustls::pki_types::{CertificateDer, ServerName};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::TlsConnector;

const SECRET: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-abcde";
const BOT: &str = "bot-1";

/// The chat folder (`.0`) inside a fake home (`.1`), which goes with it.
struct Scratch(PathBuf, PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// The stand-ins that are up at once. Each holds sockets, and macOS lets a process open 256 files by default (#3754).
static WORLDS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

fn scratch() -> Scratch {
    let home = std::env::temp_dir().join(format!("ragon-chat-kakao-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&home);
    let dir = home.join(".ragon").join("chat");
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(dir, home)
}

// -- the stand-in callback receiver -----------------------------------------------------------

#[derive(Default)]
struct Callbacks {
    /// Every POST: (path, body).
    posts: Mutex<Vec<(String, Value)>>,
    /// Paths already used once: the second POST gets 410, as Kakao's one-use URL does.
    used: Mutex<HashSet<String>>,
    /// Paths that answer 500.
    broken: Mutex<HashSet<String>>,
    /// Paths whose answer takes a while.
    slow: Mutex<HashSet<String>>,
    trap: AtomicUsize,
}

impl Callbacks {
    fn count(&self, path: &str) -> usize {
        self.posts.lock().unwrap().iter().filter(|(p, _)| p == path).count()
    }
    fn body(&self, path: &str) -> Option<Value> {
        self.posts.lock().unwrap().iter().find(|(p, _)| p == path).map(|(_, b)| b.clone())
    }
    fn total(&self) -> usize {
        self.posts.lock().unwrap().len()
    }
}

async fn callback(State(stand): State<Arc<Callbacks>>, AxumPath(n): AxumPath<String>, headers: HeaderMap, Json(body): Json<Value>) -> impl IntoResponse {
    let path = format!("/cb/{n}");
    assert!(headers.get(header::CONTENT_TYPE).is_some_and(|v| v.to_str().unwrap().starts_with("application/json")));
    stand.posts.lock().unwrap().push((path.clone(), body));
    let slow = stand.slow.lock().unwrap().contains(&path);
    if slow {
        tokio::time::sleep(Duration::from_millis(800)).await;
    }
    if stand.broken.lock().unwrap().contains(&path) {
        return StatusCode::INTERNAL_SERVER_ERROR;
    }
    if stand.used.lock().unwrap().insert(path) { StatusCode::OK } else { StatusCode::GONE }
}

async fn redirect(AxumPath(_n): AxumPath<String>) -> impl IntoResponse {
    (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, "/trap")])
}

async fn trap(State(stand): State<Arc<Callbacks>>) -> StatusCode {
    stand.trap.fetch_add(1, Ordering::SeqCst);
    StatusCode::OK
}

// -- the stand-in relay -----------------------------------------------------------------------

/// A TCP pass-through: the relay box's haproxy in TCP mode, which never sees the plaintext.
async fn relay(target: std::net::SocketAddr) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut client, _)) = listener.accept().await else { return };
            tokio::spawn(async move {
                if let Ok(mut upstream) = TcpStream::connect(target).await {
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
                }
            });
        }
    });
    address
}

// -- the stand-in Kakao -----------------------------------------------------------------------

/// What the stand-in got back for one skill request.
struct Answer {
    status: u16,
    body: Value,
    elapsed: Duration,
}

impl Answer {
    fn texts(&self) -> Vec<String> {
        self.body.pointer("/template/outputs").and_then(Value::as_array).map(|a| a.iter().filter_map(|o| o.pointer("/simpleText/text").and_then(Value::as_str).map(str::to_string)).collect()).unwrap_or_default()
    }
    fn quick(&self) -> Vec<(String, String)> {
        let replies = self.body.pointer("/template/quickReplies").and_then(Value::as_array).cloned().unwrap_or_default();
        replies.iter().map(|q| (q["label"].as_str().unwrap().to_string(), q["messageText"].as_str().unwrap().to_string())).collect()
    }
    fn uses_callback(&self) -> bool {
        self.body.get("useCallback") == Some(&Value::Bool(true))
    }
}

fn skill(bot: &str, user: &str, utterance: &str, callback: Option<&str>) -> Value {
    let mut request = json!({
        "bot": { "id": bot, "name": "Ragon" },
        "intent": { "id": "i1", "name": "fallback" },
        "action": { "id": "a1", "name": "ragon", "params": {}, "detailParams": {}, "clientExtra": {} },
        "userRequest": {
            "block": { "id": "b1", "name": "fallback" },
            "user": { "id": user, "type": "botUserKey", "properties": {} },
            "utterance": utterance, "timezone": "Asia/Seoul", "lang": "ko",
        },
        "contexts": [],
    });
    if let Some(url) = callback {
        request["userRequest"]["callbackUrl"] = json!(url);
    }
    request
}

async fn tls_post(address: std::net::SocketAddr, path: &str, body: &[u8]) -> (u16, Vec<u8>) {
    #[derive(Debug)]
    struct Any;
    impl rustls::client::danger::ServerCertVerifier for Any {
        fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: rustls::pki_types::UnixTime) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn verify_tls13_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms.supported_schemes()
        }
    }
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let config = rustls::ClientConfig::builder().dangerous().with_custom_certificate_verifier(Arc::new(Any)).with_no_client_auth();
    let tcp = TcpStream::connect(address).await.unwrap();
    let mut tls = TlsConnector::from(Arc::new(config)).connect(ServerName::try_from("hooks.test").unwrap(), tcp).await.unwrap();
    let mut raw = format!("POST {path} HTTP/1.1\r\nHost: hooks.test\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
    raw.extend_from_slice(body);
    let _ = tls.write_all(&raw).await;
    let mut reply = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(8), tls.read_to_end(&mut reply)).await;
    let text = String::from_utf8_lossy(&reply).to_string();
    let status = text.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let split = reply.windows(4).position(|w| w == b"\r\n\r\n").map_or(reply.len(), |at| at + 4);
    (status, reply[split..].to_vec())
}

struct World {
    _dir: Scratch,
    dir: PathBuf,
    _hooks: hooks::Hooks,
    relay: std::net::SocketAddr,
    callbacks: Arc<Callbacks>,
    callback_port: u16,
    /// What the adapter forwarded to the hub.
    inbound: mpsc::Receiver<Inbound>,
    /// What the hub says back.
    hub: mpsc::UnboundedSender<Outbound>,
    next: usize,
    _room: tokio::sync::SemaphorePermit<'static>,
}

fn write_cert(dir: &Path) {
    let made = rcgen::generate_simple_self_signed(vec!["hooks.test".to_string()]).unwrap();
    std::fs::write(dir.join(hooks::CERT_FILE), made.cert.pem()).unwrap();
    std::fs::write(dir.join(hooks::KEY_FILE), made.signing_key.serialize_pem()).unwrap();
}

/// Short windows so a test takes a second, not five minutes.
fn quick_options(config: &KakaoConfig, callback_port: u16) -> Options {
    let mut options = Options::new(config);
    options.still_working_after = Duration::from_millis(900);
    options.callback_window = Duration::from_millis(1500);
    options.unpaired_every = Duration::from_millis(600);
    options.duplicate_window = Duration::ZERO;
    options.tick = Duration::from_millis(40);
    options.pairing_attempts = 3;
    // The stand-in's own address only: never a real host, and nothing else on loopback.
    options.callback_ok = Arc::new(move |url| url.scheme() == "http" && url.host_str() == Some("127.0.0.1") && url.port() == Some(callback_port) && (url.path().starts_with("/cb/") || url.path().starts_with("/redir/")));
    options.client = Some(kakao::client_builder().no_proxy().build().unwrap());
    options
}

async fn world() -> World {
    world_with(|_, _| {}).await
}

async fn world_with(tweak: impl FnOnce(&mut Options, &mut KakaoConfig)) -> World {
    let room = WORLDS.acquire().await.unwrap();
    let scratch = scratch();
    let dir = scratch.0.clone();
    let callbacks = Arc::new(Callbacks::default());
    let app = Router::new().route("/cb/{n}", post(callback)).route("/redir/{n}", post(redirect)).route("/trap", post(trap)).with_state(callbacks.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let callback_port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let mut config = KakaoConfig::new(BOT);
    config.users.insert("alice".to_string());
    let mut options = quick_options(&config, callback_port);
    tweak(&mut options, &mut config);
    config.save(&dir).unwrap();
    let (inbound_tx, inbound) = mpsc::channel(kakao::INBOUND_CAPACITY);
    let (hub, out_rx) = mpsc::unbounded_channel();
    let adapter = Kakao::new(dir.clone(), &config, inbound_tx, options);
    let handler = adapter.handler();
    tokio::spawn(adapter.run(out_rx));

    write_cert(&dir);
    let hooks_config = HooksConfig::new(0, dir.join(hooks::CERT_FILE), dir.join(hooks::KEY_FILE), SECRET).unwrap();
    let listener = hooks::start(hooks_config, handler).await.unwrap();
    let relay = relay(listener.address).await;
    World { _room: room, _dir: scratch, dir, _hooks: listener, relay, callbacks, callback_port, inbound, hub, next: 0 }
}

impl World {
    fn callback_url(&mut self) -> (String, String) {
        self.next += 1;
        (format!("http://127.0.0.1:{}/cb/{}", self.callback_port, self.next), format!("/cb/{}", self.next))
    }

    async fn send_raw(&self, path: &str, body: &Value) -> Answer {
        let started = Instant::now();
        let (status, reply) = tls_post(self.relay, path, &serde_json::to_vec(body).unwrap()).await;
        Answer { status, body: serde_json::from_slice(&reply).unwrap_or(Value::Null), elapsed: started.elapsed() }
    }

    async fn send(&self, body: &Value) -> Answer {
        self.send_raw(&format!("/kakao/{SECRET}"), body).await
    }

    async fn say(&self, user: &str, text: &str, callback: Option<&str>) -> Answer {
        self.send(&skill(BOT, user, text, callback)).await
    }

    fn forwarded(&mut self) -> Option<Inbound> {
        self.inbound.try_recv().ok()
    }

    fn hub_says(&self, out: Outbound) {
        self.hub.send(out).unwrap();
    }

    async fn settle(&self) {
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

fn message(text: &str) -> Outbound {
    Outbound::Message { chat: "kakao:alice".into(), markdown: text.into() }
}

fn approval(id: &str) -> Outbound {
    Outbound::Approval { chat: "kakao:alice".into(), id: id.into(), text: "Ragon wants to run a command:\n```\nls\n```".into(), options: vec!["Approve once".into(), "Decline".into()] }
}

async fn until(what: &str, mut condition: impl FnMut() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(started.elapsed() < Duration::from_secs(6), "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

// -- the 5-second answer, the callback ----------------------------------------------------------

#[tokio::test]
async fn a_message_is_answered_at_once_and_the_answer_comes_through_the_callback_exactly_once() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    let answer = w.say("alice", "hello", Some(&url)).await;
    assert_eq!(answer.status, 200);
    assert!(answer.uses_callback(), "{:?}", answer.body);
    assert_eq!(answer.body["version"], "2.0");
    assert!(answer.elapsed < Duration::from_secs(4), "inside Kakao's five seconds");
    assert_eq!(w.forwarded(), Some(Inbound::Text { chat: "kakao:alice".into(), text: "hello".into() }));
    assert_eq!(w.callbacks.total(), 0, "nothing is posted before the answer exists");

    w.hub_says(message("# Done\n\nIt is **ready**: [docs](https://x.test/a)."));
    w.hub_says(Outbound::TurnEnded { chat: "kakao:alice".into() });
    until("the callback", || w.callbacks.count(&path) == 1).await;
    let body = w.callbacks.body(&path).unwrap();
    assert_eq!(body["version"], "2.0");
    assert_eq!(body["template"]["outputs"][0]["simpleText"]["text"], "Done\n\nIt is ready: docs (https://x.test/a).");

    // The URL is spent: a second message from the hub is stored, not posted again.
    w.hub_says(Outbound::Notice { chat: "kakao:alice".into(), text: "second".into() });
    w.settle().await;
    assert_eq!(w.callbacks.count(&path), 1);
    assert_eq!(w.callbacks.total(), 1);
    let fetched = w.say("alice", "/answer", None).await;
    assert_eq!(fetched.texts(), ["second"]);
    assert!(!fetched.uses_callback());
    let again = w.say("alice", "/answer", None).await;
    assert_eq!(again.texts(), ["Nothing is waiting for your answer."], "an answer is delivered once");
}

#[tokio::test]
async fn without_a_callback_url_the_answer_waits_for_the_answer_reply() {
    let mut w = world().await;
    let answer = w.say("alice", "hello", None).await;
    assert!(!answer.uses_callback());
    assert_eq!(answer.texts(), ["Working on it. Tap Answer in a minute."]);
    assert_eq!(answer.quick(), [("Answer".to_string(), "/answer".to_string())]);
    assert!(w.forwarded().is_some());
    let waiting = w.say("alice", "/answer", None).await;
    assert_eq!(waiting.texts(), ["Still working. Tap Answer in a while."]);
    assert_eq!(waiting.quick(), [("Answer".to_string(), "/answer".to_string())]);

    w.hub_says(message("the answer"));
    w.hub_says(Outbound::TurnEnded { chat: "kakao:alice".into() });
    w.settle().await;
    assert_eq!(w.callbacks.total(), 0);
    assert_eq!(w.say("alice", "/answer", None).await.texts(), ["the answer"]);
    assert_eq!(w.say("alice", "/answer", None).await.texts(), ["Nothing is waiting for your answer."]);
}

#[tokio::test]
async fn a_turn_still_running_near_the_window_says_so_and_the_late_answer_waits() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    assert!(w.say("alice", "slow one", Some(&url)).await.uses_callback());
    until("the still-working callback", || w.callbacks.count(&path) == 1).await;
    let body = w.callbacks.body(&path).unwrap();
    assert_eq!(body["template"]["outputs"][0]["simpleText"]["text"], "Still working. Tap Answer in a while.");
    assert_eq!(body["template"]["quickReplies"][0]["messageText"], "/answer");
    assert_eq!(body["template"]["quickReplies"][0]["action"], "message");

    // The answer arrives after the callback was used: it is stored, never posted.
    w.hub_says(message("late answer"));
    w.settle().await;
    assert_eq!(w.callbacks.total(), 1);
    assert_eq!(w.say("alice", "/answer", None).await.texts(), ["late answer"]);
    assert!(w.forwarded().is_some());
}

#[tokio::test]
async fn a_callback_is_never_posted_after_its_window() {
    let mut w = world_with(|options, _| {
        options.still_working_after = Duration::from_secs(60);
        options.callback_window = Duration::from_millis(300);
    })
    .await;
    let (url, _) = w.callback_url();
    assert!(w.say("alice", "hello", Some(&url)).await.uses_callback());
    tokio::time::sleep(Duration::from_millis(600)).await;
    w.hub_says(message("too late"));
    w.settle().await;
    assert_eq!(w.callbacks.total(), 0, "past the window nothing is posted");
    assert_eq!(w.say("alice", "/answer", None).await.texts(), ["too late"]);
    let _ = w.forwarded();
}

#[tokio::test]
async fn a_failed_callback_loses_nothing() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    w.callbacks.broken.lock().unwrap().insert(path.clone());
    assert!(w.say("alice", "hello", Some(&url)).await.uses_callback());
    w.hub_says(message("the answer"));
    until("the failed post", || w.callbacks.count(&path) == 1).await;
    w.settle().await;
    assert_eq!(w.callbacks.count(&path), 1, "one try, no retry on a spent url");
    assert_eq!(w.say("alice", "/answer", None).await.texts(), ["the answer"]);
    let _ = w.forwarded();
}

#[tokio::test]
async fn a_callback_that_redirects_is_not_followed() {
    let mut w = world().await;
    w.next += 1;
    let url = format!("http://127.0.0.1:{}/redir/{}", w.callback_port, w.next);
    assert!(w.say("alice", "hello", Some(&url)).await.uses_callback());
    w.hub_says(message("the answer"));
    w.settle().await;
    assert_eq!(w.callbacks.trap.load(Ordering::SeqCst), 0, "no redirect is followed");
    assert_eq!(w.say("alice", "/answer", None).await.texts(), ["the answer"]);
    let _ = w.forwarded();
}

#[tokio::test]
async fn a_callback_url_off_the_list_is_never_used() {
    let mut w = world().await;
    let bad_urls = ["https://evil.example/cb/1".to_string(), "http://127.0.0.1:9/cb/1".to_string(), "file:///etc/passwd".to_string(), "not a url".to_string(), format!("http://127.0.0.1:{}/other", w.callback_port)];
    for bad in bad_urls.iter().map(String::as_str) {
        let answer = w.say("alice", &format!("hi {bad}"), Some(bad)).await;
        assert!(!answer.uses_callback(), "{bad}");
        assert_eq!(answer.texts(), ["Working on it. Tap Answer in a minute."], "{bad}");
        let _ = w.forwarded();
        w.hub_says(message("answer"));
        w.settle().await;
        assert_eq!(w.say("alice", "/answer", None).await.texts(), ["answer"], "{bad}");
    }
    assert_eq!(w.callbacks.total(), 0);
    // The default list is Kakao's one host.
    let default = kakao::callback_policy(&[]);
    assert!(default(&reqwest::Url::parse("https://bot-api.kakao.com/x").unwrap()));
    assert!(!default(&reqwest::Url::parse(&format!("http://127.0.0.1:{}/cb/1", w.callback_port)).unwrap()));
}

// -- More and Answer ------------------------------------------------------------------------------

fn long_text() -> String {
    (0..9).map(|n| format!("paragraph {n} {}", "word ".repeat(150))).collect::<Vec<_>>().join("\n\n")
}

#[tokio::test]
async fn a_long_answer_is_three_outputs_then_more_and_loses_nothing() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    assert!(w.say("alice", "tell me", Some(&url)).await.uses_callback());
    let text = long_text();
    w.hub_says(message(&text));
    w.hub_says(Outbound::TurnEnded { chat: "kakao:alice".into() });
    until("the first page", || w.callbacks.count(&path) == 1).await;
    let first = w.callbacks.body(&path).unwrap();
    let outputs: Vec<String> = first["template"]["outputs"].as_array().unwrap().iter().map(|o| o["simpleText"]["text"].as_str().unwrap().to_string()).collect();
    assert_eq!(outputs.len(), 3);
    assert!(outputs.iter().all(|o| o.chars().count() <= 1000));
    assert!(outputs[2].ends_with("… (more)"), "{}", outputs[2]);
    assert_eq!(first["template"]["quickReplies"][0]["label"], "More");
    assert_eq!(first["template"]["quickReplies"][0]["messageText"], "/more");

    let mut pieces: Vec<String> = outputs;
    let mut taps = 0;
    loop {
        let page = w.say("alice", "/more", None).await;
        assert!(!page.uses_callback(), "More needs no callback");
        taps += 1;
        let texts = page.texts();
        assert!(texts.len() <= 3 && texts.iter().all(|t| t.chars().count() <= 1000));
        pieces.extend(texts);
        if page.quick().is_empty() {
            break;
        }
        assert!(taps < 10);
    }
    let joined: String = pieces.join(" ").replace("… (more)", "");
    let squeeze = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(squeeze(&joined), squeeze(&text));
    assert_eq!(w.say("alice", "/more", None).await.texts(), ["Nothing is waiting for your answer."]);
    let _ = w.forwarded();
}

#[tokio::test]
async fn any_message_finds_a_stored_answer_and_is_not_forwarded() {
    let mut w = world().await;
    assert!(!w.say("alice", "first", None).await.uses_callback());
    let _ = w.forwarded();
    w.hub_says(message("stored"));
    w.settle().await;
    let answer = w.say("alice", "ok?", None).await;
    assert_eq!(answer.texts(), ["stored"]);
    assert_eq!(w.forwarded(), None, "the message that fetched it did not start a turn");
    // Now nothing is stored: the next message starts a turn.
    w.say("alice", "and now?", None).await;
    assert_eq!(w.forwarded(), Some(Inbound::Text { chat: "kakao:alice".into(), text: "and now?".into() }));
}

// -- approvals ----------------------------------------------------------------------------------

#[tokio::test]
async fn an_approval_is_a_callback_with_two_quick_replies_and_the_tap_carries_the_rest_of_the_turn() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    assert!(w.say("alice", "run ls", Some(&url)).await.uses_callback());
    let _ = w.forwarded();
    w.hub_says(approval("n1-abc"));
    until("the approval callback", || w.callbacks.count(&path) == 1).await;
    let body = w.callbacks.body(&path).unwrap();
    assert_eq!(body["template"]["outputs"][0]["simpleText"]["text"], "Ragon wants to run a command:\nls");
    let quick = body["template"]["quickReplies"].as_array().unwrap();
    assert_eq!((quick[0]["label"].as_str(), quick[0]["messageText"].as_str()), (Some("Approve once"), Some("/approve n1-abc")));
    assert_eq!((quick[1]["label"].as_str(), quick[1]["messageText"].as_str()), (Some("Decline"), Some("/decline n1-abc")));

    // The tap is a new skill request with a new callback URL.
    let (next_url, next_path) = w.callback_url();
    let tap = w.say("alice", "/approve n1-abc", Some(&next_url)).await;
    assert!(tap.uses_callback());
    assert_eq!(w.forwarded(), Some(Inbound::Answer { chat: "kakao:alice".into(), approval: "n1-abc".into(), choice: 0 }));
    w.hub_says(Outbound::ApprovalClosed { chat: "kakao:alice".into(), id: "n1-abc".into(), outcome: "Approved.".into() });
    w.hub_says(message("it ran"));
    until("the rest of the turn", || w.callbacks.count(&next_path) == 1).await;
    assert_eq!(w.callbacks.body(&next_path).unwrap()["template"]["outputs"][0]["simpleText"]["text"], "it ran");

    // A replayed tap does nothing.
    let replay = w.say("alice", "/approve n1-abc", None).await;
    assert_eq!(replay.texts(), ["Nothing is waiting for your answer."]);
    assert_eq!(w.forwarded(), None);
}

#[tokio::test]
async fn the_acceptance_sequence_ping_pong_approve_then_decline() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    assert!(w.say("alice", "ping", Some(&url)).await.uses_callback());
    assert_eq!(w.forwarded(), Some(Inbound::Text { chat: "kakao:alice".into(), text: "ping".into() }));
    w.hub_says(message("pong"));
    w.hub_says(Outbound::TurnEnded { chat: "kakao:alice".into() });
    until("pong", || w.callbacks.count(&path) == 1).await;
    assert_eq!(w.callbacks.body(&path).unwrap()["template"]["outputs"][0]["simpleText"]["text"], "pong");

    // KakaoTalk shows the turn's own words after a tap, never the bare outcome: that is why the script asks the tester to confirm.
    for (id, tap, choice, outcome, shown) in [("acc-1", "/approve acc-1", 0, "Approved.", "it ran"), ("acc-2", "/decline acc-2", 1, "Declined.", "I did not run it.")] {
        let (url, path) = w.callback_url();
        assert!(w.say("alice", "run ls", Some(&url)).await.uses_callback());
        let _ = w.forwarded();
        w.hub_says(approval(id));
        until("the approval callback", || w.callbacks.count(&path) == 1).await;
        let (next, next_path) = w.callback_url();
        w.say("alice", tap, Some(&next)).await;
        assert_eq!(w.forwarded(), Some(Inbound::Answer { chat: "kakao:alice".into(), approval: id.into(), choice }));
        w.hub_says(Outbound::ApprovalClosed { chat: "kakao:alice".into(), id: id.into(), outcome: outcome.into() });
        w.hub_says(message(shown));
        w.hub_says(Outbound::TurnEnded { chat: "kakao:alice".into() });
        until("the rest of the turn", || w.callbacks.count(&next_path) == 1).await;
        let outputs = w.callbacks.body(&next_path).unwrap()["template"]["outputs"].clone();
        assert_eq!(outputs, json!([{ "simpleText": { "text": shown } }]));
    }
}

#[tokio::test]
async fn decline_is_the_last_option() {
    let mut w = world().await;
    let (url, _) = w.callback_url();
    w.say("alice", "run ls", Some(&url)).await;
    let _ = w.forwarded();
    w.hub_says(approval("n2"));
    w.settle().await;
    let (next, _) = w.callback_url();
    w.say("alice", "/decline n2", Some(&next)).await;
    assert_eq!(w.forwarded(), Some(Inbound::Answer { chat: "kakao:alice".into(), approval: "n2".into(), choice: 1 }));
}

#[tokio::test]
async fn only_a_nonce_this_adapter_showed_for_this_chat_is_acted_on() {
    let mut w = world().await;
    w.say("alice", "hi", None).await;
    let _ = w.forwarded();
    w.hub_says(Outbound::TurnEnded { chat: "kakao:alice".into() });
    // Nothing was asked: an invented nonce reaches nobody.
    for text in ["/approve n9", "/approve", "/decline ../../x", "/pick n9 0", "/approve n9 extra words"] {
        let answer = w.say("alice", text, None).await;
        assert_eq!(answer.texts(), ["Nothing is waiting for your answer."], "{text}");
    }
    assert_eq!(w.forwarded(), None);
    // A nonce shown to alice is not valid from another paired user.
    let mut config = KakaoConfig::load(&w.dir).unwrap();
    config.users.insert("bob".to_string());
    config.save(&w.dir).unwrap();
    w.say("bob", "hi", None).await;
    let _ = w.forwarded();
    w.hub_says(approval("n3"));
    w.settle().await;
    let theirs = w.say("bob", "/approve n3", None).await;
    assert_eq!(theirs.texts(), ["Nothing is waiting for your answer."]);
    assert_eq!(w.forwarded(), None);
    // And a closed approval cannot be tapped.
    w.hub_says(Outbound::ApprovalClosed { chat: "kakao:alice".into(), id: "n3".into(), outcome: "Declined.".into() });
    w.settle().await;
    assert_eq!(w.say("alice", "/answer", None).await.texts(), ["Nothing is waiting for your answer."], "the closed approval is not shown");
}

#[tokio::test]
async fn an_approval_nobody_has_read_is_shown_first_and_a_stray_yes_cannot_answer_it() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    w.say("alice", "run ls", Some(&url)).await;
    let _ = w.forwarded();
    w.hub_says(message("part one"));
    until("the callback", || w.callbacks.count(&path) == 1).await;
    // The callback is spent; the approval has nowhere to go and waits on the node.
    w.hub_says(approval("n4"));
    w.settle().await;
    assert_eq!(w.callbacks.total(), 1);

    let shown = w.say("alice", "yes", None).await;
    assert_eq!(shown.texts(), ["Ragon wants to run a command:\nls"]);
    assert_eq!(shown.quick(), [("Approve once".to_string(), "/approve n4".to_string()), ("Decline".to_string(), "/decline n4".to_string())]);
    assert_eq!(w.forwarded(), None, "the yes that found the approval waiting is not its answer");

    // Now it has been read: a typed yes goes to the hub, which answers it (as for Signal).
    w.say("alice", "yes", None).await;
    assert_eq!(w.forwarded(), Some(Inbound::Text { chat: "kakao:alice".into(), text: "yes".into() }));
}

#[tokio::test]
async fn the_answer_reply_shows_a_waiting_approval_first() {
    let mut w = world().await;
    w.say("alice", "run ls", None).await;
    let _ = w.forwarded();
    w.hub_says(approval("n5"));
    w.hub_says(message("after"));
    w.settle().await;
    let first = w.say("alice", "/answer", None).await;
    assert_eq!(first.quick()[0].1, "/approve n5");
    let tap = w.say("alice", "/approve n5", None).await;
    assert_eq!(tap.texts(), ["Working on it. Tap Answer in a minute."]);
    assert_eq!(w.say("alice", "/answer", None).await.texts(), ["after"]);
}

#[tokio::test]
async fn a_multi_option_request_gets_a_pick_per_option() {
    let mut w = world().await;
    w.say("alice", "q", None).await;
    let _ = w.forwarded();
    w.hub_says(Outbound::Approval { chat: "kakao:alice".into(), id: "n6".into(), text: "x".repeat(900), options: vec!["Approve all".into(), "A second one".into(), "Decline".into()] });
    w.settle().await;
    let shown = w.say("alice", "/answer", None).await;
    assert_eq!(shown.texts()[0].chars().count(), 900);
    let quick: Vec<String> = shown.quick().into_iter().map(|(_, text)| text).collect();
    assert_eq!(quick, ["/approve n6", "/pick n6 1", "/decline n6"]);
    w.say("alice", "/pick n6 1", None).await;
    assert_eq!(w.forwarded(), Some(Inbound::Answer { chat: "kakao:alice".into(), approval: "n6".into(), choice: 1 }));
}

#[tokio::test]
async fn bug_2962_an_approval_longer_than_kakao_shows_is_not_offered() {
    let mut w = world().await;
    w.say("alice", "q", None).await;
    let _ = w.forwarded();
    w.hub_says(Outbound::Approval { chat: "kakao:alice".into(), id: "n7".into(), text: "x".repeat(901), options: vec!["Approve once".into(), "Decline".into()] });
    w.settle().await;
    // The hub declines it and says so; the chat is offered nothing.
    assert_eq!(w.forwarded(), Some(Inbound::NotShown { chat: "kakao:alice".into(), approval: "n7".into() }));
    let shown = w.say("alice", "/answer", None).await;
    assert!(shown.quick().iter().all(|(_, press)| !press.contains("n7")) && !shown.texts().concat().contains("xxx"), "{:?}", shown.quick());
    w.say("alice", "/approve n7", None).await;
    assert!(!matches!(w.forwarded(), Some(Inbound::Answer { .. })));
}

// -- who may speak ------------------------------------------------------------------------------

#[tokio::test]
async fn an_unpaired_key_gets_one_fixed_line_a_day_and_acts_on_nothing() {
    let mut w = world().await;
    let first = w.say("mallory", "run rm -rf", None).await;
    assert_eq!(first.status, 200);
    assert_eq!(first.texts(), ["This chat is not paired with a Ragon user."]);
    let second = w.say("mallory", "again", None).await;
    assert_eq!(second.status, 404, "no second line inside the period");
    let korean = w.say("other", "안녕하세요", None).await;
    assert_eq!(korean.texts(), ["이 대화는 Ragon 사용자와 연결되어 있지 않습니다."]);
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(w.say("mallory", "later", None).await.status, 200, "the period (shortened here) is over");
    assert_eq!(w.forwarded(), None);
    w.hub_says(Outbound::Message { chat: "kakao:mallory".into(), markdown: "leak".into() });
    w.settle().await;
    assert_eq!(w.callbacks.total(), 0);
}

#[tokio::test]
async fn the_wrong_bot_the_wrong_secret_and_a_bad_key_get_nothing_at_all() {
    let mut w = world().await;
    let wrong_bot = w.send(&skill("bot-2", "alice", "hi", None)).await;
    assert_eq!(wrong_bot.status, 404);
    let wrong_bot_stranger = w.send(&skill("bot-2", "mallory", "hi", None)).await;
    assert_eq!(wrong_bot_stranger.status, 404, "not even the fixed line");
    for key in ["a:b", "a/b", "", "../x", &"k".repeat(71)] {
        let bad = w.say(key, "hi", None).await;
        assert_eq!(bad.status, 404, "{key:?}");
    }
    let no_user = w.send(&json!({ "bot": { "id": BOT }, "userRequest": { "utterance": "hi" } })).await;
    assert_eq!(no_user.status, 404);
    let wrong_secret = w.send_raw("/kakao/not-the-secret", &skill(BOT, "alice", "hi", None)).await;
    assert_eq!(wrong_secret.status, 404);
    assert_eq!(w.forwarded(), None);
}

#[tokio::test]
async fn a_group_request_is_dropped_for_a_paired_and_an_unpaired_key() {
    let mut w = world().await;
    for (place, field) in [
        ("/userRequest", json!({ "chat": { "id": "g1", "type": "botGroupKey" } })),
        ("/userRequest", json!({ "chat": { "id": "g1", "properties": { "botGroupKey": "g1" } } })),
        ("/userRequest", json!({ "groupId": "g1" })),
        ("/userRequest/user", json!({ "chat_type": "multi" })),
        ("/userRequest/user/properties", json!({ "botGroupKey": "g1" })),
        ("", json!({ "room_id": 7 })),
    ] {
        for user in ["alice", "mallory"] {
            let mut body = skill(BOT, user, "hi", None);
            let object = body.pointer_mut(place).unwrap().as_object_mut().unwrap();
            object.extend(field.as_object().unwrap().clone());
            assert_eq!(w.send(&body).await.status, 404, "{user} {place} {field}");
        }
    }
    assert_eq!(w.forwarded(), None);

    // The words themselves decide nothing, and a chat object that names no group is a direct chat.
    let mut direct = skill(BOT, "alice", "botGroupKey group_id chat_type group", None);
    direct["userRequest"]["chat"] = json!({ "id": "c1", "type": "botUserKey", "chatType": "1:1", "group_id": "", "room_id": null });
    assert_eq!(w.send(&direct).await.status, 200);
    assert!(w.forwarded().is_some(), "a direct message still reaches the hub");
}

// -- pairing to an account (the `kakao` binding kind) -----------------------------------------------

/// A stand-in primary: `ABC234` redeems to "ada" once; anything else is a 400. `slow` delays the answer.
async fn stand_in_primary(w: &World, slow: Duration) -> Arc<Mutex<Vec<Value>>> {
    let seen: Arc<Mutex<Vec<Value>>> = Arc::default();
    let state = seen.clone();
    let app = Router::new().route(
        "/ragon/v1/bindings/redeem",
        post(move |Json(body): Json<Value>| {
            let state = state.clone();
            async move {
                tokio::time::sleep(slow).await;
                let fresh = body["code"] == "ABC234" && state.lock().unwrap().iter().all(|b| b["code"] != "ABC234");
                state.lock().unwrap().push(body);
                if fresh {
                    (StatusCode::OK, Json(json!({ "id": "b1", "username": "ada", "key": "sk-ragon-kakao" })))
                } else {
                    (StatusCode::BAD_REQUEST, Json(json!({ "error": { "code": "invalid_code" } })))
                }
            }
        }),
    );
    serve_primary(w, app).await;
    seen
}

async fn serve_primary(w: &World, app: Router) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gate = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = w.dir.parent().unwrap().parent().unwrap();
    std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
    std::fs::write(home.join(".config/dreamference/service-key"), "sk-ragon-service\n").unwrap();
    ragon_chat::bindings::write_primary(&w.dir, &gate, "node-one", None).unwrap();
}

#[tokio::test]
async fn a_node_on_accounts_treats_a_key_as_paired_only_through_a_binding() {
    let mut w = world_with(|options, _| options.accounts = true).await;
    // `alice` is in kakao.json's list (a 0.9.7-style pairing): with accounts that counts for nothing.
    let answer = w.say("alice", "hi", None).await;
    assert_eq!(answer.texts(), ["This chat is not paired with a Ragon user."]);
    assert_eq!(w.say("alice", "/pairing", None).await.status, 404, "the once-a-day line");
    assert_eq!(w.forwarded(), None);
    // A binding makes a key paired, and only for this adapter's kind.
    let mut bindings = ragon_chat::bindings::Bindings::default();
    bindings.bind("kakao", "bob", ragon_chat::bindings::Binding { username: "ada".into(), key: "sk-ragon-1".into(), chat: "kakao:bob".into() });
    bindings.bind("telegram", "carol", ragon_chat::bindings::Binding { username: "ada".into(), key: "sk-ragon-2".into(), chat: "telegram:carol".into() });
    bindings.save(&w.dir).unwrap();
    w.say("bob", "from bob", None).await;
    assert_eq!(w.forwarded(), Some(Inbound::Text { chat: "kakao:bob".into(), text: "from bob".into() }));
    assert_eq!(w.say("carol", "from a telegram id", None).await.texts(), ["This chat is not paired with a Ragon user."]);
    assert_eq!(w.forwarded(), None);
}

#[tokio::test]
async fn an_account_code_binds_the_key_through_the_primary_and_a_local_code_does_not() {
    let mut w = world_with(|options, _| options.accounts = true).await;
    let seen = stand_in_primary(&w, Duration::ZERO).await;
    let local = kakao::issue_pairing_code(&w.dir).unwrap();
    let refused = w.say("dave", &format!("/pair {local}"), None).await;
    assert_eq!(refused.texts(), ["That pairing code is not valid."], "a 0.9.7 local code pairs nobody on a node with accounts");
    assert!(seen.lock().unwrap().is_empty(), "a code of the wrong shape never reaches the primary");
    assert_eq!(w.say("dave", "hello", None).await.texts(), ["This chat is not paired with a Ragon user."]);

    let done = w.say("carol", "/pair abc234", None).await;
    assert_eq!(done.texts(), ["Paired. Send a message to start."]);
    assert_eq!(seen.lock().unwrap()[0], json!({ "code": "ABC234", "chat_kind": "kakao", "chat_identity": "carol" }));
    let bindings = ragon_chat::bindings::Bindings::load(&w.dir);
    let binding = bindings.get("kakao", "carol").unwrap();
    assert_eq!((binding.username.as_str(), binding.key.as_str(), binding.chat.as_str()), ("ada", "sk-ragon-kakao", "kakao:carol"));
    assert!(!KakaoConfig::load(&w.dir).unwrap().users.contains("carol"), "kakao.json's own list is not how an account pairing is kept");
    w.say("carol", "now I can write", None).await;
    assert_eq!(w.forwarded(), Some(Inbound::Text { chat: "kakao:carol".into(), text: "now I can write".into() }));
    // The code was used: the primary refuses it a second time, for another key.
    assert_eq!(w.say("erin", "/pair ABC234", None).await.texts(), ["That pairing code is not valid."]);
    assert!(ragon_chat::bindings::Bindings::load(&w.dir).get("kakao", "erin").is_none());
}

#[tokio::test]
async fn wrong_account_codes_are_limited_and_a_bad_key_or_bot_never_binds() {
    let mut w = world_with(|options, _| options.accounts = true).await;
    let seen = stand_in_primary(&w, Duration::ZERO).await;
    for n in 0..3 {
        let wrong = w.say("mallory", &format!("/pair ZZZ99{}", n + 2), None).await;
        assert_eq!(wrong.texts(), ["That pairing code is not valid."]);
    }
    assert_eq!(w.say("mallory", "/pair ABC234", None).await.status, 404, "locked: even the right code gets nothing");
    assert_eq!(seen.lock().unwrap().len(), 3, "the locked try never reached the primary");
    assert!(ragon_chat::bindings::Bindings::load(&w.dir).is_empty());
    assert_eq!(w.forwarded(), None);
    // A key that cannot be part of a chat key never gets as far as the primary.
    let bad = w.send(&skill(BOT, "a:b", "/pair ABC234", None)).await;
    assert_eq!(bad.status, 404);
    assert_eq!(seen.lock().unwrap().len(), 3);
}

/// A key unpaired on the Account page pairs again inside the adapter's own limits: wrong codes
/// count, and once pairing is locked no code reaches the primary, whoever sends it (#3860).
#[tokio::test]
async fn a_revoked_key_pairs_again_inside_the_pairing_limits() {
    for locked in [false, true] {
        let mut w = world_with(|options, _| options.accounts = true).await;
        let seen: Arc<Mutex<Vec<Value>>> = Arc::default();
        let log = seen.clone();
        let app = Router::new().route("/ragon/v1/bindings", axum::routing::get(|| async { StatusCode::UNAUTHORIZED })).route(
            "/ragon/v1/bindings/redeem",
            post(move |Json(body): Json<Value>| async move {
                let fresh = body["code"] == "ABC234";
                log.lock().unwrap().push(body);
                if fresh {
                    (StatusCode::OK, Json(json!({ "id": "b1", "username": "ada", "key": "sk-ragon-new" })))
                } else {
                    (StatusCode::BAD_REQUEST, Json(json!({ "error": { "code": "invalid_code" } })))
                }
            }),
        );
        serve_primary(&w, app).await;
        let mut bindings = ragon_chat::bindings::Bindings::default();
        bindings.bind("kakao", "bob", ragon_chat::bindings::Binding { username: "ada".into(), key: "sk-ragon-old".into(), chat: "kakao:bob".into() });
        bindings.save(&w.dir).unwrap();
        let key = || ragon_chat::bindings::Bindings::load(&w.dir).get("kakao", "bob").map(|b| b.key.clone());
        // Two of the three tries; the third is bob's own spent code.
        for n in 0..2 {
            w.say("mallory", &format!("/pair ZZZ99{}", n + 2), None).await;
        }
        if locked {
            assert_eq!(w.say("bob", "/pair XYZ999", None).await.texts(), ["That pairing code is not valid."]);
            assert_eq!(key(), None);
            assert_eq!(w.say("bob", "/pair ABC234", None).await.status, 404, "locked: even the right code gets nothing");
            assert_eq!(seen.lock().unwrap().len(), 3);
            assert_eq!(key(), None);
        } else {
            assert_eq!(w.say("bob", "/pair ABC234", None).await.texts(), ["Paired. Send a message to start."]);
            assert_eq!(key().as_deref(), Some("sk-ragon-new"));
        }
        assert_eq!(w.forwarded(), None, "no code reaches the hub");
    }
}

/// Pairing locked by others: a revoked key's code goes nowhere either.
#[tokio::test]
async fn a_revoked_keys_code_is_not_redeemed_while_pairing_is_locked() {
    let mut w = world_with(|options, _| options.accounts = true).await;
    let seen = stand_in_primary(&w, Duration::ZERO).await;
    let mut bindings = ragon_chat::bindings::Bindings::default();
    bindings.bind("kakao", "bob", ragon_chat::bindings::Binding { username: "ada".into(), key: "sk-ragon-old".into(), chat: "kakao:bob".into() });
    bindings.save(&w.dir).unwrap();
    for n in 0..3 {
        w.say("mallory", &format!("/pair ZZZ99{}", n + 2), None).await;
    }
    w.say("bob", "/pair ABC234", None).await;
    assert_eq!(seen.lock().unwrap().len(), 3, "the code did not reach the primary");
    assert_eq!(w.forwarded(), Some(Inbound::Text { chat: "kakao:bob".into(), text: "/pair ABC234".into() }), "the hub answers, and redeems nothing");
}

#[tokio::test]
async fn an_unreachable_or_slow_primary_binds_nothing_and_the_reply_stays_inside_the_deadline() {
    // No primary known to this bridge at all.
    let w = world_with(|options, _| options.accounts = true).await;
    let none = w.say("carol", "/pair ABC234", None).await;
    assert_eq!(none.texts(), [ragon_chat::bindings::CODE_NOT_CHECKED]);
    assert!(ragon_chat::bindings::Bindings::load(&w.dir).is_empty());
    // A primary slower than the reply may wait.
    let w = world_with(|options, _| {
        options.accounts = true;
        options.pair_wait = Duration::from_millis(200);
    })
    .await;
    stand_in_primary(&w, Duration::from_millis(1500)).await;
    let slow = w.say("carol", "/pair ABC234", None).await;
    assert_eq!(slow.texts(), ["Something went wrong; please try again."]);
    assert!(slow.elapsed < Duration::from_secs(2), "answered in {:?}", slow.elapsed);
    assert_eq!(w.say("carol", "hi", None).await.texts(), ["This chat is not paired with a Ragon user."], "not paired before the redeem finished");
}

#[tokio::test]
async fn pairing_takes_a_code_once_and_gives_up_after_a_few_wrong_ones() {
    let mut w = world().await;
    let code = kakao::issue_pairing_code(&w.dir).unwrap();
    let wrong = w.say("carol", "/pair 00000000", None).await;
    assert_eq!(wrong.texts(), ["That pairing code is not valid."]);
    assert_eq!(w.say("carol", "hello", None).await.status, 200, "still a stranger: the fixed line");
    assert_eq!(w.forwarded(), None);
    let done = w.say("carol", &format!("/pair {code}"), None).await;
    assert_eq!(done.texts(), ["Paired. Send a message to start."]);
    assert!(KakaoConfig::load(&w.dir).unwrap().users.contains("carol"));
    let reuse = w.say("dave", &format!("/pair {code}"), None).await;
    assert_eq!(reuse.texts(), ["That pairing code is not valid."], "a code is used once");
    w.say("carol", "now I can write", None).await;
    assert_eq!(w.forwarded(), Some(Inbound::Text { chat: "kakao:carol".into(), text: "now I can write".into() }));
    // "/pairing" is not "/pair".
    assert_eq!(w.say("eve", "/pairing", None).await.texts(), ["This chat is not paired with a Ragon user."]);
    assert_eq!(w.say("eve", "/pairing", None).await.status, 404, "the once-a-day table covers it");

    // Three wrong codes (the test's limit): the fourth try gets nothing, even with a right code.
    let fresh = kakao::issue_pairing_code(&w.dir).unwrap();
    for n in 0..1 {
        w.say("mallory", &format!("/pair 1111111{n}"), None).await;
    }
    let last = w.say("mallory", "/pair 22222222", None).await;
    assert_eq!(last.status, 200);
    let locked = w.say("mallory", &format!("/pair {fresh}"), None).await;
    assert_eq!(locked.status, 404);
    assert!(!KakaoConfig::load(&w.dir).unwrap().users.contains("mallory"));
}

// -- retries, language, the hub gone -------------------------------------------------------------

#[tokio::test]
async fn a_retried_request_gets_the_same_reply_and_reaches_the_hub_once() {
    let mut w = world_with(|options, _| options.duplicate_window = Duration::from_millis(400)).await;
    let (url, _) = w.callback_url();
    let request = skill(BOT, "alice", "hello", Some(&url));
    let first = w.send(&request).await;
    let again = w.send(&request).await;
    assert_eq!(first.body, again.body);
    assert!(first.uses_callback());
    assert!(w.forwarded().is_some());
    assert_eq!(w.forwarded(), None, "forwarded once");

    // Another user's identical text and callback is not a duplicate of alice's.
    let mut config = KakaoConfig::load(&w.dir).unwrap();
    config.users.insert("bob".to_string());
    config.save(&w.dir).unwrap();
    let (other_url, _) = w.callback_url();
    w.send(&skill(BOT, "bob", "hello", Some(&other_url))).await;
    assert_eq!(w.forwarded(), Some(Inbound::Text { chat: "kakao:bob".into(), text: "hello".into() }));

    // With no callback url a repeat is a retry only inside the window.
    w.say("alice", "plain", None).await;
    let _ = w.forwarded();
    w.say("alice", "plain", None).await;
    assert_eq!(w.forwarded(), None, "inside the window");
    tokio::time::sleep(Duration::from_millis(600)).await;
    w.say("alice", "plain", None).await;
    assert_eq!(w.forwarded(), Some(Inbound::Text { chat: "kakao:alice".into(), text: "plain".into() }));
}

#[tokio::test]
async fn fixed_lines_follow_the_script_of_the_message() {
    let mut w = world().await;
    let ko = w.say("alice", "안녕하세요", None).await;
    assert_eq!(ko.texts(), ["작업 중입니다. 1분 뒤에 '답변'을 눌러 주세요."]);
    assert_eq!(ko.quick(), [("답변".to_string(), "/answer".to_string())]);
    let zh = w.say("alice", "你好", None).await;
    assert!(zh.texts()[0].contains("正在处理"), "{:?}", zh.texts());
    let _ = w.forwarded();
}

#[tokio::test]
async fn a_hub_that_is_gone_is_answered_with_a_line_inside_the_deadline() {
    let mut w = world().await;
    w.inbound.close();
    let answer = w.say("alice", "hello", None).await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.texts(), ["Something went wrong; please try again."]);
    assert!(answer.elapsed < Duration::from_secs(4));
}

#[tokio::test]
async fn messages_for_chats_that_never_wrote_or_with_odd_keys_are_dropped() {
    let mut w = world().await;
    for chat in ["kakao:nobody", "kakao:a/b", "kakao:", "kakao:a:b", "telegram:5"] {
        w.hub_says(Outbound::Message { chat: chat.into(), markdown: "x".into() });
    }
    w.settle().await;
    assert_eq!(w.callbacks.total(), 0);
    // And a draft, a file and a repo notice are not rendered (no edit call; files are KW8).
    w.say("alice", "hi", None).await;
    let _ = w.forwarded();
    w.hub_says(Outbound::Draft { chat: "kakao:alice".into(), text: "partial".into() });
    w.hub_says(Outbound::File { chat: "kakao:alice".into(), name: "a.txt".into(), bytes: b"x".to_vec() });
    w.settle().await;
    assert_eq!(w.say("alice", "/answer", None).await.texts(), ["Still working. Tap Answer in a while."]);
}

#[tokio::test]
async fn a_turn_running_when_the_window_closes_spends_its_callback_on_what_is_stored() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    // A tap promises a callback while text is already stored (an answer nobody has fetched).
    w.say("alice", "first", None).await;
    let _ = w.forwarded();
    w.hub_says(message("stored one"));
    w.settle().await;
    w.say("alice", "/slash-command", Some(&url)).await;
    assert!(w.forwarded().is_some(), "a slash word is a command for the hub even while something is stored");
    until("the callback is spent", || w.callbacks.count(&path) == 1).await;
    let body = w.callbacks.body(&path).unwrap();
    assert_eq!(body["template"]["outputs"][0]["simpleText"]["text"], "stored one", "no promised callback is left unspent");
}

#[test]
fn the_production_client_builds_from_the_one_function() {
    // The production client is built by one function: no redirects and a deadline.
    assert!(kakao::client_builder().build().is_ok());
}

#[tokio::test]
async fn request_identity_distinguishes_more_taps_and_replays_each_page() {
    for identity in ["requestId", "timestamp"] {
        let w = world_with(|options, _| options.duplicate_window = Duration::from_secs(30)).await;
        let user = KakaoConfig::load(&w.dir).unwrap().users.into_iter().next().unwrap();
        let mut tap = skill(BOT, &user, "/more", None);
        w.say(&user, "start", None).await;
        w.hub_says(message(&long_text().repeat(3)));
        w.settle().await;
        tap["userRequest"][identity] = json!("one");
        let first = w.send(&tap).await;
        assert!(first.texts().len() == 3);
        if identity == "requestId" { tap["userRequest"]["timestamp"] = json!("redelivered"); }
        assert_eq!(w.send(&tap).await.body, first.body, "retry changed the page");
        tap["userRequest"][identity] = json!("two");
        let second = w.send(&tap).await;
        assert_ne!(second.body, first.body, "distinct {identity} reused a page");
        assert_eq!(w.send(&tap).await.body, second.body);
    }
}

#[tokio::test]
async fn removed_recipient_loses_callback_and_pending_pages() {
    let mut w = world().await;
    let mut config = KakaoConfig::load(&w.dir).unwrap();
    let user = config.users.iter().next().unwrap().clone();
    let (url, path) = w.callback_url();
    assert!(w.say(&user, "start", Some(&url)).await.uses_callback());
    assert!(w.forwarded().is_some());
    config.users.remove(&user);
    config.save(&w.dir).unwrap();
    w.hub_says(message(&long_text()));
    w.settle().await;
    assert_eq!(w.callbacks.count(&path), 0);
    config.users.insert(user.clone());
    config.save(&w.dir).unwrap();
    assert_eq!(w.say(&user, "/answer", None).await.texts(), ["Nothing is waiting for your answer."]);
}

#[tokio::test]
async fn stale_bot_or_withdrawn_consent_cannot_dispatch_or_post() {
    for change_bot in [false, true] {
        let mut w = world().await;
        let mut config = KakaoConfig::load(&w.dir).unwrap();
        let user = config.users.iter().next().unwrap().clone();
        let (url, path) = w.callback_url();
        assert!(w.say(&user, "start", Some(&url)).await.uses_callback());
        assert!(w.forwarded().is_some());
        if change_bot { config.bot_id.push('2'); } else { config.consented = 0; }
        config.save(&w.dir).unwrap();
        assert_eq!(w.say(&user, "new turn", None).await.status, 404);
        w.hub_says(message("private answer"));
        w.settle().await;
        assert_eq!(w.callbacks.count(&path), 0);
        assert!(w.forwarded().is_none());
    }
}

#[tokio::test]
async fn a_full_inbound_queue_refuses_the_next_turn() {
    let mut w = world().await;
    let user = KakaoConfig::load(&w.dir).unwrap().users.into_iter().next().unwrap();
    // The stand-in hub deliberately does not read until the bridge refuses.
    for n in 0..kakao::INBOUND_CAPACITY {
        w.say(&user, &format!("turn {n}"), None).await;
    }
    let (url, _) = w.callback_url();
    assert!(!w.say(&user, "overflow", Some(&url)).await.uses_callback());
    for _ in 0..kakao::INBOUND_CAPACITY { assert!(w.forwarded().is_some()); }
    assert!(w.forwarded().is_none());
}

#[tokio::test]
async fn oversized_utterance_cannot_start_a_partial_turn() {
    let mut w = world().await;
    let user = KakaoConfig::load(&w.dir).unwrap().users.into_iter().next().unwrap();
    let (url, _) = w.callback_url();
    assert!(!w.say(&user, &"x".repeat(4001), Some(&url)).await.uses_callback());
    assert!(w.forwarded().is_none());
}

#[test]
fn oversized_config_is_unavailable_and_cannot_replace_the_last_setup() {
    let dir = scratch();
    let mut config = KakaoConfig::new(BOT);
    config.save(&dir.0).unwrap();
    let path = KakaoConfig::path(&dir.0);
    let valid = std::fs::read(&path).unwrap();
    config.callback_hosts.push("x".repeat(256 * 1024));
    assert!(config.save(&dir.0).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), valid);
    let mut padded = vec![b' '; 256 * 1024];
    padded.extend(valid);
    std::fs::write(path, padded).unwrap();
    assert!(KakaoConfig::load(&dir.0).is_none());
}

#[tokio::test]
async fn undisplayed_approval_cannot_be_answered_by_nonce() {
    let mut w = world().await;
    let user = KakaoConfig::load(&w.dir).unwrap().users.into_iter().next().unwrap();
    w.say(&user, "start", None).await;
    assert!(w.forwarded().is_some());
    w.hub_says(approval("queued"));
    w.settle().await;
    w.say(&user, "/approve queued", None).await;
    assert!(w.forwarded().is_none());
    assert!(!w.say(&user, "/answer", None).await.quick().is_empty());
    w.say(&user, "/approve queued", None).await;
    assert!(matches!(w.forwarded(), Some(Inbound::Answer { .. })));
}

#[tokio::test]
async fn delayed_redemption_cannot_bind_after_a_bot_change() {
    pending_redemption_after("replace").await;
}

#[tokio::test]
async fn withdrawing_or_recreating_the_same_setup_cancels_pending_redemptions() {
    for change in ["off", "off-and-setup", "remove"] {
        pending_redemption_after(change).await;
    }
}

async fn pending_redemption_after(change: &str) {
    let w = world_with(|options, _| options.accounts = true).await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let signals = (entered.clone(), release.clone());
    let app = Router::new().route("/ragon/v1/bindings/redeem", post(move || {
        let (entered, release) = signals.clone();
        async move {
            entered.notify_one();
            release.notified().await;
            Json(json!({"username": "member", "key": "test-key"}))
        }
    }));
    serve_primary(&w, app).await;
    let change_setup = async {
        tokio::time::timeout(Duration::from_secs(2), entered.notified()).await.unwrap();
        let admin = |words: &[&str]| {
            let args = words.iter().map(|word| word.to_string()).collect::<Vec<_>>();
            let environment = ragon_chat::Environment {
                home: w.dir.parent().unwrap().parent().unwrap().into(), codex_home: w.dir.parent().unwrap().into(),
                ragon: w.dir.join("absent"), accounts: Some(true),
            };
            async move { ragon_chat::run_cli(&args, environment).await }
        };
        if change == "off" || change == "off-and-setup" {
            assert_eq!(admin(&["kakao", "off"]).await, 0);
        }
        if change == "replace" || change == "off-and-setup" {
            let hooks = HooksConfig::new(3110, w.dir.join("cert"), w.dir.join("key"), SECRET).unwrap();
            let bot = if change == "replace" { "other-bot" } else { BOT };
            let mut answers = ["yes", bot].into_iter();
            assert_eq!(ragon_chat::cli::kakao_setup_with(
                &w.dir, Some(&hooks), None, ragon_chat::lines::Lang::En,
                &mut |_| answers.next().map(str::to_string), &mut |_| {}, &mut |_| {}
            ), 0);
        }
        if change == "remove" {
            assert_eq!(admin(&["kakao", "remove", "pending-user"]).await, 1, "no binding exists yet");
        }
        release.notify_one();
    };
    let (answer, ()) = tokio::join!(w.say("pending-user", "/pair ABC234", None), change_setup);
    assert_eq!(answer.texts(), [ragon_chat::bindings::CODE_NOT_CHECKED]);
    assert!(ragon_chat::bindings::Bindings::load(&w.dir).get("kakao", "pending-user").is_none());
}

#[tokio::test]
async fn oversized_primary_reply_never_creates_a_binding() {
    use axum::body::{Body, Bytes};
    use std::convert::Infallible;
    for chunked in [false, true] {
        let w = world_with(|options, _| options.accounts = true).await;
        let app = Router::new().route("/ragon/v1/bindings/redeem", post(move || async move {
            let prefix = Bytes::from(vec![b' '; 64 * 1024]);
            let record = Bytes::from_static(br#"{"username":"member","key":"test-key"}"#);
            if chunked {
                Body::from_stream(futures::stream::iter([Ok::<_, Infallible>(prefix), Ok(record)]))
            } else {
                Body::from([prefix.as_ref(), record.as_ref()].concat())
            }
        }));
        serve_primary(&w, app).await;
        assert_eq!(w.say("pending-user", "/pair ABC234", None).await.texts(), [ragon_chat::bindings::CODE_NOT_CHECKED]);
        assert!(!w.dir.join("bindings.json").exists(), "no partial binding for overflow");
    }
}

#[test]
fn an_unrelated_writer_cannot_restore_an_old_kakao_binding() {
    use ragon_chat::bindings::{Binding, Bindings};
    let dir = scratch();
    let binding = Binding { username: "member".into(), key: "key".into(), chat: "kakao:old".into() };
    let mut setup = Bindings::default();
    setup.bind("kakao", "old", binding.clone());
    setup.save(&dir.0).unwrap();
    let mut other = Bindings::load(&dir.0);
    ragon_chat::bindings::drop_kind(&dir.0, "kakao").unwrap();
    other.bind("matrix", "room", Binding { chat: "matrix:room".into(), ..binding });
    other.save(&dir.0).unwrap();
    let current = Bindings::load(&dir.0);
    assert!(current.get("matrix", "room").is_some());
    assert!(current.get("kakao", "old").is_none());
}

#[cfg(unix)]
#[test]
fn linked_pairing_directory_cannot_receive_codes_or_be_cleared() {
    let dir = scratch();
    let other = scratch();
    KakaoConfig::new(BOT).save(&dir.0).unwrap();
    std::fs::create_dir(other.0.join("pairing")).unwrap();
    let marker = other.0.join("pairing").join("keep");
    std::fs::write(&marker, "keep").unwrap();
    std::os::unix::fs::symlink(&other.0, kakao::pairing_dir(&dir.0)).unwrap();
    assert!(kakao::issue_pairing_code(&dir.0).is_err());
    assert!(kakao::withdraw_pairing_codes(&dir.0).is_err());
    assert_eq!(std::fs::read_dir(marker.parent().unwrap()).unwrap().count(), 1);
    assert_eq!(std::fs::read(marker).unwrap(), b"keep");
}

// -- latency: message in, first output, answer out -----------------------------------------------
//
// Kakao has no edit and no typing call: the first thing the user sees is the skill reply itself
// (`useCallback`), the second is the "still working" callback near the window's end, the third the
// answer through the callback. Each is timed against the stand-ins above; the hub is a fake that
// answers when the test says so. Wall-clock bounds are 500 ms or more and best of three, because
// the stack is real loopback TLS and HTTP.

const BOUND: Duration = Duration::from_millis(500);

/// Runs `one` three times and keeps the fastest: a loaded box slows a run, never speeds it up.
async fn best_of_three<F, Fut>(mut one: F) -> Duration
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Duration>,
{
    let mut best = Duration::MAX;
    for _ in 0..3 {
        best = best.min(one().await);
    }
    best
}

#[tokio::test]
async fn latency_a_message_is_acknowledged_and_reaches_the_hub_inside_the_bound() {
    let took = best_of_three(|| async {
        let mut w = world().await;
        let (url, _) = w.callback_url();
        let started = Instant::now();
        let answer = w.say("alice", "hello", Some(&url)).await;
        assert!(answer.uses_callback(), "{:?}", answer.body);
        // The turn starts when the hub has the text: it is forwarded before the reply is built.
        let inbound = w.forwarded().expect("forwarded to the hub by the time the reply is out");
        assert_eq!(inbound, Inbound::Text { chat: "kakao:alice".into(), text: "hello".into() });
        started.elapsed()
    })
    .await;
    assert!(took < BOUND, "message -> hub + first reply took {took:?}, budget {BOUND:?}");
}

#[tokio::test]
async fn latency_the_answer_is_posted_soon_after_the_hub_gives_it() {
    let took = best_of_three(|| async {
        let mut w = world().await;
        let (url, path) = w.callback_url();
        assert!(w.say("alice", "hello", Some(&url)).await.uses_callback());
        assert!(w.forwarded().is_some());
        let started = Instant::now();
        w.hub_says(message("the answer"));
        w.hub_says(Outbound::TurnEnded { chat: "kakao:alice".into() });
        until("the callback", || w.callbacks.count(&path) == 1).await;
        let took = started.elapsed();
        assert_eq!(w.callbacks.body(&path).unwrap()["template"]["outputs"][0]["simpleText"]["text"], "the answer");
        took
    })
    .await;
    assert!(took < BOUND, "hub answer -> callback took {took:?}, budget {BOUND:?}");
}

#[tokio::test]
async fn latency_a_turn_still_running_says_so_at_the_configured_time_and_not_before() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    let started = Instant::now();
    assert!(w.say("alice", "slow one", Some(&url)).await.uses_callback());
    until("the still-working callback", || w.callbacks.count(&path) == 1).await;
    let after = started.elapsed();
    let (due, tick) = (Duration::from_millis(900), Duration::from_millis(40));
    assert!(after >= due - tick, "the notice came at {after:?}, before its time ({due:?})");
    assert!(after < due + Duration::from_millis(1500), "the notice came at {after:?}, far past its time ({due:?})");
}

#[test]
fn latency_the_default_windows_leave_the_notice_before_the_callback_url_dies() {
    let options = Options::new(&KakaoConfig::new(BOT));
    assert!(options.still_working_after < options.callback_window, "the notice must come first");
    assert!(options.callback_window < Duration::from_secs(300), "the callback is spent before Kakao's five minutes");
    assert!(options.still_working_after >= Duration::from_secs(60), "not a nag: the notice is for long turns");
}

/// Wrong account codes sent at once hold their place in the limit before the primary is asked, so a burst
/// cannot outrun it (`pairing_attempts` is 3 in the rig).
#[tokio::test]
async fn parallel_wrong_account_codes_cannot_outrun_the_attempt_limit() {
    let w = world_with(|options, _| options.accounts = true).await;
    let seen = stand_in_primary(&w, Duration::from_millis(400)).await;
    let users: Vec<String> = (0..24).map(|n| format!("k{n}")).collect();
    futures::future::join_all(users.iter().map(|user| w.say(user, "/pair ZZZ992", None))).await;
    assert_eq!(seen.lock().unwrap().len(), 3, "exactly the allowed tries reach the primary");
}

/// An outage of the primary says nothing about a code: tries while it is down never lock out the right
/// code once it is back.
#[tokio::test]
async fn an_unreachable_primary_does_not_count_as_wrong_codes() {
    let w = world_with(|options, _| options.accounts = true).await;
    for n in 0..4 {
        let down = w.say(&format!("k{n}"), "/pair ABC234", None).await;
        assert_eq!(down.texts(), [ragon_chat::bindings::CODE_NOT_CHECKED]);
    }
    stand_in_primary(&w, Duration::ZERO).await;
    let back = w.say("carol", "/pair ABC234", None).await;
    assert_eq!(back.texts(), ["Paired. Send a message to start."], "not locked out after the outage");
}

/// A redeem that succeeds after the reply gave up is settled by its own task: the binding is saved and
/// no wrong code is charged for it.
#[tokio::test]
async fn a_slow_successful_redeem_is_settled_in_its_task_and_charges_no_wrong_code() {
    let w = world_with(|options, _| {
        options.accounts = true;
        options.pair_wait = Duration::from_millis(100);
    })
    .await;
    let seen = stand_in_primary(&w, Duration::from_millis(400)).await;
    let slow = w.say("carol", "/pair ABC234", None).await;
    assert_eq!(slow.texts(), ["Something went wrong; please try again."]);
    until("the late binding", || ragon_chat::bindings::Bindings::load(&w.dir).get("kakao", "carol").is_some()).await;
    // The binding is on disk a moment before the task settles its try.
    w.settle().await;
    for n in 0..4 {
        w.say(&format!("m{n}"), "/pair ZZZ992", None).await;
    }
    until("the wrong codes", || seen.lock().unwrap().len() >= 4).await;
    w.settle().await;
    assert_eq!(seen.lock().unwrap().len(), 4, "one success, then all three allowed wrong codes and no fourth");
}

/// A tap is exactly `/approve n`, `/decline n` or `/pick n i`: trailing words are not one.
#[tokio::test]
async fn an_approval_tap_with_trailing_words_is_not_a_tap() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    w.say("alice", "run ls", Some(&url)).await;
    let _ = w.forwarded();
    w.hub_says(approval("n7"));
    until("the approval", || w.callbacks.count(&path) == 1).await;
    for text in ["/approve n7 extra words", "/approve n7 /approve n7", "/approve n7\n/decline n7", "/decline n7 now", "/pick n7 0 1"] {
        assert_eq!(w.say("alice", text, None).await.texts(), ["Nothing is waiting for your answer."], "{text:?}");
        assert_eq!(w.forwarded(), None, "acted on {text:?}");
    }
    w.say("alice", "/approve n7", None).await;
    assert_eq!(w.forwarded(), Some(Inbound::Answer { chat: "kakao:alice".into(), approval: "n7".into(), choice: 0 }), "the plain tap still answers");
}

// -- KW7 review findings ----------------------------------------------------------------------

#[tokio::test]
async fn the_wrong_code_lock_lapses_a_window_after_the_last_wrong_try() {
    let mut w = world_with(|options, _| options.pairing_window = Duration::from_millis(700)).await;
    let code = kakao::issue_pairing_code(&w.dir).unwrap();
    for n in 0..3 {
        assert_eq!(w.say("mallory", &format!("/pair 1111111{n}"), None).await.status, 200);
    }
    assert_eq!(w.say("mallory", &format!("/pair {code}"), None).await.status, 404, "locked: even the right code gets nothing");
    assert_eq!(w.say("mallory", "/pair 33333333", None).await.status, 404, "a locked try does not extend the lock");
    tokio::time::sleep(Duration::from_millis(900)).await;
    let done = w.say("carol", &format!("/pair {code}"), None).await;
    assert_eq!(done.texts(), ["Paired. Send a message to start."], "the lock lapsed on its own");
    assert!(KakaoConfig::load(&w.dir).unwrap().users.contains("carol"));
    assert_eq!(w.forwarded(), None);
}

#[tokio::test]
async fn an_approval_pushed_out_of_the_outbox_cannot_be_answered_any_more() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    w.callbacks.broken.lock().unwrap().insert(path.clone());
    assert!(w.say("alice", "run ls", Some(&url)).await.uses_callback());
    let _ = w.forwarded();
    w.hub_says(approval("old1"));
    until("the failed approval post", || w.callbacks.count(&path) == 1).await;
    w.settle().await;
    for n in 0..250 {
        w.hub_says(message(&format!("line {n}")));
    }
    w.settle().await;
    assert_eq!(w.forwarded(), Some(Inbound::NotShown { chat: "kakao:alice".into(), approval: "old1".into() }));
    let tap = w.say("alice", "/approve old1", None).await;
    assert_eq!(tap.texts(), ["Nothing is waiting for your answer."]);
    assert_eq!(w.forwarded(), None, "the evicted request's nonce answers nothing");
}

#[tokio::test]
async fn registered_approvals_are_bounded_and_the_overflow_is_never_answerable() {
    let mut w = world().await;
    w.say("alice", "run ls", None).await;
    let _ = w.forwarded();
    for n in 0..33 {
        w.hub_says(approval(&format!("b{n:02}")));
    }
    w.settle().await;
    assert_eq!(w.forwarded(), Some(Inbound::NotShown { chat: "kakao:alice".into(), approval: "b32".into() }), "the 33rd is declined");
    for n in 0..32 {
        let shown = w.say("alice", "/answer", None).await;
        assert_eq!(shown.quick()[0].1, format!("/approve b{n:02}"));
    }
    assert_eq!(w.say("alice", "/answer", None).await.texts(), ["Still working. Tap Answer in a while."], "the 33rd was not queued");
    assert_eq!(w.say("alice", "/approve b32", None).await.texts(), ["Nothing is waiting for your answer."], "the 33rd is not registered");
    assert!(w.forwarded().is_none());
    w.say("alice", "/approve b00", None).await;
    assert_eq!(w.forwarded(), Some(Inbound::Answer { chat: "kakao:alice".into(), approval: "b00".into(), choice: 0 }));

    // Shown nonces no longer in the outbox make room for new approvals once 32 are registered.
    w.hub_says(approval("b33"));
    w.hub_says(approval("b34"));
    w.settle().await;
    assert_eq!(w.say("alice", "/answer", None).await.quick()[0].1, "/approve b33");
    assert_eq!(w.say("alice", "/answer", None).await.quick()[0].1, "/approve b34");
    assert_eq!(w.say("alice", "/approve b01", None).await.texts(), ["Nothing is waiting for your answer."], "oldest shown nonce made room");
}

#[tokio::test]
async fn an_approval_stays_waiting_when_the_hub_was_gone_for_the_tap() {
    let mut w = world().await;
    w.say("alice", "run ls", None).await;
    let _ = w.forwarded();
    w.hub_says(approval("n9"));
    w.settle().await;
    let shown = w.say("alice", "/answer", None).await;
    assert_eq!(shown.quick()[0].1, "/approve n9");
    w.inbound.close();
    let tap = w.say("alice", "/approve n9", None).await;
    assert_eq!(tap.texts(), ["Something went wrong; please try again."]);
    let again = w.say("alice", "/approve n9", None).await;
    assert_eq!(again.texts(), ["Something went wrong; please try again."], "the nonce was not spent while the hub was gone");
}

/// The choices of a request, and what stands for them: more text, and the labels of the buttons.
type Case<'a> = (&'a [&'a str], &'a str, &'a [&'a str]);

#[tokio::test]
async fn bug_3729_every_choice_is_named_on_its_button_or_in_the_text() {
    let long = ["Keep the settings as they are", "Keep the settings and restart", "Decline"];
    let cases: [Case; 5] = [
        (&["Approve", "Decline"], "", &["Approve", "Decline"]),
        (&["Approve once", "Decline"], "", &["Approve once", "Decline"]),
        (&["Queue it", "Cancel"], "", &["Queue it", "Cancel"]),
        (&["Delete it", "Keep it", "Decline"], "", &["Delete it", "Keep it", "Decline"]),
        (&long, "\n\n1. Keep the settings as they are\n2. Keep the settings and restart\n3. Decline", &["1", "2", "3. Decline"]),
    ];
    let mut w = world().await;
    w.say("alice", "q", None).await;
    let _ = w.forwarded();
    for (n, (options, listed, labels)) in cases.into_iter().enumerate() {
        w.hub_says(Outbound::Approval { chat: "kakao:alice".into(), id: format!("c{n}"), text: "Which?".into(), options: options.iter().map(|o| o.to_string()).collect() });
        w.settle().await;
        let shown = w.say("alice", "/answer", None).await;
        let presses = (0..options.len()).map(|choice| match choice {
            _ if choice + 1 == options.len() => format!("/decline c{n}"),
            0 => format!("/approve c{n}"),
            _ => format!("/pick c{n} {choice}"),
        });
        assert_eq!(shown.quick(), labels.iter().map(|label| label.to_string()).zip(presses).collect::<Vec<_>>(), "{options:?}");
        assert_eq!(shown.texts(), [format!("Which?{listed}")], "{options:?}");
    }
    // KakaoTalk holds ten buttons: with more, the refusal would be lost.
    let many: Vec<String> = (0..10).map(|n| format!("n{n}")).chain(["Decline".to_string()]).collect();
    w.hub_says(Outbound::Approval { chat: "kakao:alice".into(), id: "many".into(), text: "Which?".into(), options: many });
    w.settle().await;
    assert!(w.say("alice", "/answer", None).await.quick().iter().all(|(_, press)| !press.contains("many")), "offered without a refusal");
}

#[tokio::test]
async fn bug_3730_a_yes_written_while_the_question_is_on_its_way_is_not_its_answer() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    w.callbacks.slow.lock().unwrap().insert(path.clone());
    w.say("alice", "run ls", Some(&url)).await;
    let _ = w.forwarded();
    w.hub_says(approval("n9"));
    until("the callback", || w.callbacks.count(&path) == 1).await;
    // Kakao has not taken the question yet, so nobody has read it.
    w.say("alice", "yes", None).await;
    assert_eq!(w.forwarded(), None, "the yes was written before the question could be read");
    // Once it is on the phone a yes is its answer.
    tokio::time::sleep(Duration::from_millis(1000)).await;
    w.say("alice", "yes", None).await;
    assert_eq!(w.forwarded(), Some(Inbound::Text { chat: "kakao:alice".into(), text: "yes".into() }));
}

/// A stopped bridge says that it stopped, not that the chat was never paired.
#[tokio::test]
async fn a_stopped_bridge_says_so_to_a_message() {
    let w = world_with(|options, _| options.accounts = true).await;
    std::fs::write(w.dir.join("primary.json"), json!({ "node_id": "first-node" }).to_string()).unwrap();
    let record = json!({ "primary_id": "second-node", "primary_name": "Second", "authority_sha256": "ab".repeat(32), "kind": null });
    std::fs::write(w.dir.parent().unwrap().join("primary.json"), record.to_string()).unwrap();
    let texts = w.say("carol", "hello", None).await.texts();
    assert!(texts.len() == 1 && texts[0].contains("has stopped") && texts[0].contains("ragon pair kakao"), "{texts:?}");
}
