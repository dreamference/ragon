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
use axum::routing::{get, post};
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

/// The chat folder (`.0`) inside a fake home (`.1`); `.2` owns the home and removes it on drop.
struct Scratch(PathBuf, PathBuf, #[allow(dead_code)] tempfile::TempDir);


fn scratch() -> Scratch {
    let guard = tempfile::Builder::new().prefix("ragon-chat-kakao-").tempdir().unwrap();
    let home = guard.path().to_path_buf();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let dir = home.join(".ragon").join("chat");
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(dir, home, guard)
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

// -- the stand-in image host --------------------------------------------------------------------

#[derive(Default)]
struct Cdn {
    /// Every path asked for.
    hits: Mutex<Vec<String>>,
    release: tokio::sync::Notify,
    trap: AtomicUsize,
}

fn png(size: usize) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend((0..size).map(|n| (n * 7 % 251) as u8));
    bytes
}

async fn image(State(stand): State<Arc<Cdn>>, AxumPath(name): AxumPath<String>) -> axum::response::Response {
    stand.hits.lock().unwrap().push(name.clone());
    let with = |kind: &'static str, body: Vec<u8>| ([(header::CONTENT_TYPE, kind)], body).into_response();
    match name.as_str() {
        "png" => with("image/png", png(100_000)),
        "html-as-png" => with("image/png", b"<html><script>1</script></html>".to_vec()),
        "png-as-html" => with("text/html", png(100)),
        "svg" => with("image/svg+xml", b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec()),
        "held" => {
            stand.release.notified().await;
            with("image/png", png(10))
        }
        "slow" => {
            tokio::time::sleep(Duration::from_millis(700)).await;
            with("image/png", png(10))
        }
        "missing" => StatusCode::NOT_FOUND.into_response(),
        "redirect" => (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, "/trap")]).into_response(),
        "big" => {
            // Without a Content-Length: 21 MiB in 1 MiB pieces.
            let pieces = futures::stream::iter((0..21).map(|_| Ok::<_, std::io::Error>(axum::body::Bytes::from(vec![0x89u8; 1024 * 1024]))));
            ([(header::CONTENT_TYPE, "image/png")], axum::body::Body::from_stream(pieces)).into_response()
        }
        "big-declared" => with("image/png", vec![0u8; 21 * 1024 * 1024]),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn cdn_trap(State(stand): State<Arc<Cdn>>) -> StatusCode {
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
    let (status, _, body) = tls_exchange(address, "POST", path, body).await;
    (status, body)
}

/// GET through the stand-in relay: status, head and body.
async fn tls_get(address: std::net::SocketAddr, path: &str) -> (u16, String, Vec<u8>) {
    tls_exchange(address, "GET", path, b"").await
}

async fn tls_exchange(address: std::net::SocketAddr, method: &str, path: &str, body: &[u8]) -> (u16, String, Vec<u8>) {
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
    let mut raw = if method == "POST" {
        format!("POST {path} HTTP/1.1\r\nHost: hooks.test\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes()
    } else {
        format!("{method} {path} HTTP/1.1\r\nHost: hooks.test\r\n\r\n").into_bytes()
    };
    raw.extend_from_slice(body);
    let _ = tls.write_all(&raw).await;
    let mut reply = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(8), tls.read_to_end(&mut reply)).await;
    let text = String::from_utf8_lossy(&reply).to_string();
    let status = text.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let split = reply.windows(4).position(|w| w == b"\r\n\r\n").map_or(reply.len(), |at| at + 4);
    (status, String::from_utf8_lossy(&reply[..split]).to_string(), reply[split..].to_vec())
}

struct World {
    cdn: Arc<Cdn>,
    cdn_port: u16,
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
}

fn write_cert(dir: &Path) {
    let made = rcgen::generate_simple_self_signed(vec!["hooks.test".to_string()]).unwrap();
    std::fs::write(dir.join(hooks::CERT_FILE), made.cert.pem()).unwrap();
    std::fs::write(dir.join(hooks::KEY_FILE), made.signing_key.serialize_pem()).unwrap();
}

/// Short windows so a test takes a second, not five minutes.
fn quick_options(config: &KakaoConfig, callback_port: u16, cdn_port: u16) -> Options {
    let mut options = Options::new(config);
    options.media_ok = Arc::new(move |url| url.scheme() == "http" && url.host_str() == Some("127.0.0.1") && url.port() == Some(cdn_port) && url.path().starts_with("/img/"));
    options.media_client = Some(kakao::media_client_builder().no_proxy().build().unwrap());
    options.media_base = Some("https://hooks.test".to_string());
    options.media_window = Duration::from_millis(1500);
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
    let scratch = scratch();
    let dir = scratch.0.clone();
    let callbacks = Arc::new(Callbacks::default());
    let app = Router::new().route("/cb/{n}", post(callback)).route("/redir/{n}", post(redirect)).route("/trap", post(trap)).with_state(callbacks.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let callback_port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let mut config = KakaoConfig::new(BOT);
    config.users.insert("user1".to_string());
    let cdn = Arc::new(Cdn::default());
    let cdn_app = Router::new().route("/img/{name}", get(image)).route("/trap", get(cdn_trap)).with_state(cdn.clone());
    let cdn_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cdn_port = cdn_listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(cdn_listener, cdn_app).await.unwrap() });
    let mut options = quick_options(&config, callback_port, cdn_port);
    tweak(&mut options, &mut config);
    config.save(&dir).unwrap();
    let (inbound_tx, inbound) = mpsc::channel(kakao::INBOUND_CAPACITY);
    let (hub, out_rx) = mpsc::unbounded_channel();
    let adapter = Kakao::new(dir.clone(), &config, inbound_tx, options);
    let handler = adapter.handler();
    let media = adapter.media();
    tokio::spawn(adapter.run(out_rx));

    write_cert(&dir);
    let hooks_config = HooksConfig::new(0, dir.join(hooks::CERT_FILE), dir.join(hooks::KEY_FILE), SECRET).unwrap();
    let listener = hooks::start_with_media(hooks_config, handler, Some(media)).await.unwrap();
    let relay = relay(listener.address).await;
    World { cdn, cdn_port, _dir: scratch, dir, _hooks: listener, relay, callbacks, callback_port, inbound, hub, next: 0 }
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
    Outbound::Message { chat: "kakao:user1".into(), markdown: text.into() }
}

fn approval(id: &str) -> Outbound {
    Outbound::Approval { chat: "kakao:user1".into(), id: id.into(), text: "Ragon wants to run a command:\n```\nls\n```".into(), options: vec!["Approve once".into(), "Decline".into()] }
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
    let answer = w.say("user1", "hello", Some(&url)).await;
    assert_eq!(answer.status, 200);
    assert!(answer.uses_callback(), "{:?}", answer.body);
    assert_eq!(answer.body["version"], "2.0");
    assert!(answer.elapsed < Duration::from_secs(4), "inside Kakao's five seconds");
    assert_eq!(w.forwarded(), Some(Inbound::Text { chat: "kakao:user1".into(), text: "hello".into() }));
    assert_eq!(w.callbacks.total(), 0, "nothing is posted before the answer exists");

    w.hub_says(message("# Done\n\nIt is **ready**: [docs](https://x.test/a)."));
    w.hub_says(Outbound::TurnEnded { chat: "kakao:user1".into() });
    until("the callback", || w.callbacks.count(&path) == 1).await;
    let body = w.callbacks.body(&path).unwrap();
    assert_eq!(body["version"], "2.0");
    assert_eq!(body["template"]["outputs"][0]["simpleText"]["text"], "Done\n\nIt is ready: docs (https://x.test/a).");

    // The URL is spent: a second message from the hub is stored, not posted again.
    w.hub_says(Outbound::Notice { chat: "kakao:user1".into(), text: "second".into() });
    w.settle().await;
    assert_eq!(w.callbacks.count(&path), 1);
    assert_eq!(w.callbacks.total(), 1);
    let fetched = w.say("user1", "/answer", None).await;
    assert_eq!(fetched.texts(), ["second"]);
    assert!(!fetched.uses_callback());
    let again = w.say("user1", "/answer", None).await;
    assert_eq!(again.texts(), ["Nothing is waiting for your answer."], "an answer is delivered once");
}

#[tokio::test]
async fn without_a_callback_url_the_answer_waits_for_the_answer_reply() {
    let mut w = world().await;
    let answer = w.say("user1", "hello", None).await;
    assert!(!answer.uses_callback());
    assert_eq!(answer.texts(), ["Working on it. Tap Answer in a minute."]);
    assert_eq!(answer.quick(), [("Answer".to_string(), "/answer".to_string())]);
    assert!(w.forwarded().is_some());
    let waiting = w.say("user1", "/answer", None).await;
    assert_eq!(waiting.texts(), ["Still working. Tap Answer in a while."]);
    assert_eq!(waiting.quick(), [("Answer".to_string(), "/answer".to_string())]);

    w.hub_says(message("the answer"));
    w.hub_says(Outbound::TurnEnded { chat: "kakao:user1".into() });
    w.settle().await;
    assert_eq!(w.callbacks.total(), 0);
    assert_eq!(w.say("user1", "/answer", None).await.texts(), ["the answer"]);
    assert_eq!(w.say("user1", "/answer", None).await.texts(), ["Nothing is waiting for your answer."]);
}

#[tokio::test]
async fn a_turn_still_running_near_the_window_says_so_and_the_late_answer_waits() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    assert!(w.say("user1", "slow one", Some(&url)).await.uses_callback());
    until("the still-working callback", || w.callbacks.count(&path) == 1).await;
    let body = w.callbacks.body(&path).unwrap();
    assert_eq!(body["template"]["outputs"][0]["simpleText"]["text"], "Still working. Tap Answer in a while.");
    assert_eq!(body["template"]["quickReplies"][0]["messageText"], "/answer");
    assert_eq!(body["template"]["quickReplies"][0]["action"], "message");

    // The answer arrives after the callback was used: it is stored, never posted.
    w.hub_says(message("late answer"));
    w.settle().await;
    assert_eq!(w.callbacks.total(), 1);
    assert_eq!(w.say("user1", "/answer", None).await.texts(), ["late answer"]);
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
    assert!(w.say("user1", "hello", Some(&url)).await.uses_callback());
    tokio::time::sleep(Duration::from_millis(600)).await;
    w.hub_says(message("too late"));
    w.settle().await;
    assert_eq!(w.callbacks.total(), 0, "past the window nothing is posted");
    assert_eq!(w.say("user1", "/answer", None).await.texts(), ["too late"]);
    let _ = w.forwarded();
}

#[tokio::test]
async fn a_failed_callback_loses_nothing() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    w.callbacks.broken.lock().unwrap().insert(path.clone());
    assert!(w.say("user1", "hello", Some(&url)).await.uses_callback());
    w.hub_says(message("the answer"));
    until("the failed post", || w.callbacks.count(&path) == 1).await;
    w.settle().await;
    assert_eq!(w.callbacks.count(&path), 1, "one try, no retry on a spent url");
    assert_eq!(w.say("user1", "/answer", None).await.texts(), ["the answer"]);
    let _ = w.forwarded();
}

#[tokio::test]
async fn a_callback_that_redirects_is_not_followed() {
    let mut w = world().await;
    w.next += 1;
    let url = format!("http://127.0.0.1:{}/redir/{}", w.callback_port, w.next);
    assert!(w.say("user1", "hello", Some(&url)).await.uses_callback());
    w.hub_says(message("the answer"));
    w.settle().await;
    assert_eq!(w.callbacks.trap.load(Ordering::SeqCst), 0, "no redirect is followed");
    assert_eq!(w.say("user1", "/answer", None).await.texts(), ["the answer"]);
    let _ = w.forwarded();
}

#[tokio::test]
async fn a_callback_url_off_the_list_is_never_used() {
    let mut w = world().await;
    let bad_urls = ["https://evil.example/cb/1".to_string(), "http://127.0.0.1:9/cb/1".to_string(), "file:///etc/passwd".to_string(), "not a url".to_string(), format!("http://127.0.0.1:{}/other", w.callback_port)];
    for bad in bad_urls.iter().map(String::as_str) {
        let answer = w.say("user1", &format!("hi {bad}"), Some(bad)).await;
        assert!(!answer.uses_callback(), "{bad}");
        assert_eq!(answer.texts(), ["Working on it. Tap Answer in a minute."], "{bad}");
        let _ = w.forwarded();
        w.hub_says(message("answer"));
        w.settle().await;
        assert_eq!(w.say("user1", "/answer", None).await.texts(), ["answer"], "{bad}");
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
    assert!(w.say("user1", "tell me", Some(&url)).await.uses_callback());
    let text = long_text();
    w.hub_says(message(&text));
    w.hub_says(Outbound::TurnEnded { chat: "kakao:user1".into() });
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
        let page = w.say("user1", "/more", None).await;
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
    assert_eq!(w.say("user1", "/more", None).await.texts(), ["Nothing is waiting for your answer."]);
    let _ = w.forwarded();
}

#[tokio::test]
async fn any_message_finds_a_stored_answer_and_is_not_forwarded() {
    let mut w = world().await;
    assert!(!w.say("user1", "first", None).await.uses_callback());
    let _ = w.forwarded();
    w.hub_says(message("stored"));
    w.settle().await;
    let answer = w.say("user1", "ok?", None).await;
    assert_eq!(answer.texts(), ["stored"]);
    assert_eq!(w.forwarded(), None, "the message that fetched it did not start a turn");
    // Now nothing is stored: the next message starts a turn.
    w.say("user1", "and now?", None).await;
    assert_eq!(w.forwarded(), Some(Inbound::Text { chat: "kakao:user1".into(), text: "and now?".into() }));
}

// -- approvals ----------------------------------------------------------------------------------

#[tokio::test]
async fn an_approval_is_a_callback_with_two_quick_replies_and_the_tap_carries_the_rest_of_the_turn() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    assert!(w.say("user1", "run ls", Some(&url)).await.uses_callback());
    let _ = w.forwarded();
    w.hub_says(approval("n1-abc"));
    until("the approval callback", || w.callbacks.count(&path) == 1).await;
    let body = w.callbacks.body(&path).unwrap();
    assert_eq!(body["template"]["outputs"][0]["simpleText"]["text"], "Ragon wants to run a command:\nls");
    let quick = body["template"]["quickReplies"].as_array().unwrap();
    assert_eq!((quick[0]["label"].as_str(), quick[0]["messageText"].as_str()), (Some("Approve"), Some("/approve n1-abc")));
    assert_eq!((quick[1]["label"].as_str(), quick[1]["messageText"].as_str()), (Some("Decline"), Some("/decline n1-abc")));

    // The tap is a new skill request with a new callback URL.
    let (next_url, next_path) = w.callback_url();
    let tap = w.say("user1", "/approve n1-abc", Some(&next_url)).await;
    assert!(tap.uses_callback());
    assert_eq!(w.forwarded(), Some(Inbound::Answer { chat: "kakao:user1".into(), approval: "n1-abc".into(), choice: 0 }));
    w.hub_says(Outbound::ApprovalClosed { chat: "kakao:user1".into(), id: "n1-abc".into(), outcome: "Approved.".into() });
    w.hub_says(message("it ran"));
    until("the rest of the turn", || w.callbacks.count(&next_path) == 1).await;
    assert_eq!(w.callbacks.body(&next_path).unwrap()["template"]["outputs"][0]["simpleText"]["text"], "it ran");

    // A replayed tap does nothing.
    let replay = w.say("user1", "/approve n1-abc", None).await;
    assert_eq!(replay.texts(), ["Nothing is waiting for your answer."]);
    assert_eq!(w.forwarded(), None);
}

// The acceptance script's sequence (scripts/messenger_acceptance.py, spec §11.2): "ping" is answered
// "pong", one approval is approved, the next is declined, in one conversation.
#[tokio::test]
async fn the_acceptance_sequence_ping_pong_approve_then_decline() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    assert!(w.say("user1", "ping", Some(&url)).await.uses_callback());
    assert_eq!(w.forwarded(), Some(Inbound::Text { chat: "kakao:user1".into(), text: "ping".into() }));
    w.hub_says(message("pong"));
    w.hub_says(Outbound::TurnEnded { chat: "kakao:user1".into() });
    until("pong", || w.callbacks.count(&path) == 1).await;
    assert_eq!(w.callbacks.body(&path).unwrap()["template"]["outputs"][0]["simpleText"]["text"], "pong");

    for (id, tap, choice) in [("acc-1", "/approve acc-1", 0), ("acc-2", "/decline acc-2", 1)] {
        let (url, path) = w.callback_url();
        assert!(w.say("user1", "run ls", Some(&url)).await.uses_callback());
        let _ = w.forwarded();
        w.hub_says(approval(id));
        until("the approval callback", || w.callbacks.count(&path) == 1).await;
        let (next, _) = w.callback_url();
        w.say("user1", tap, Some(&next)).await;
        assert_eq!(w.forwarded(), Some(Inbound::Answer { chat: "kakao:user1".into(), approval: id.into(), choice }));
    }
}

#[tokio::test]
async fn decline_is_the_last_option() {
    let mut w = world().await;
    let (url, _) = w.callback_url();
    w.say("user1", "run ls", Some(&url)).await;
    let _ = w.forwarded();
    w.hub_says(approval("n2"));
    w.settle().await;
    let (next, _) = w.callback_url();
    w.say("user1", "/decline n2", Some(&next)).await;
    assert_eq!(w.forwarded(), Some(Inbound::Answer { chat: "kakao:user1".into(), approval: "n2".into(), choice: 1 }));
}

#[tokio::test]
async fn only_a_nonce_this_adapter_showed_for_this_chat_is_acted_on() {
    let mut w = world().await;
    w.say("user1", "hi", None).await;
    let _ = w.forwarded();
    w.hub_says(Outbound::TurnEnded { chat: "kakao:user1".into() });
    // Nothing was asked: an invented nonce reaches nobody.
    for text in ["/approve n9", "/approve", "/decline ../../x", "/pick n9 0", "/approve n9 extra words"] {
        let answer = w.say("user1", text, None).await;
        assert_eq!(answer.texts(), ["Nothing is waiting for your answer."], "{text}");
    }
    assert_eq!(w.forwarded(), None);
    // A nonce shown to user1 is not valid from another paired user.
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
    w.hub_says(Outbound::ApprovalClosed { chat: "kakao:user1".into(), id: "n3".into(), outcome: "Declined.".into() });
    w.settle().await;
    assert_eq!(w.say("user1", "/answer", None).await.texts(), ["Nothing is waiting for your answer."], "the closed approval is not shown");
}

#[tokio::test]
async fn an_approval_nobody_has_read_is_shown_first_and_a_stray_yes_cannot_answer_it() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    w.say("user1", "run ls", Some(&url)).await;
    let _ = w.forwarded();
    w.hub_says(message("part one"));
    until("the callback", || w.callbacks.count(&path) == 1).await;
    // The callback is spent; the approval has nowhere to go and waits on the node.
    w.hub_says(approval("n4"));
    w.settle().await;
    assert_eq!(w.callbacks.total(), 1);

    let shown = w.say("user1", "yes", None).await;
    assert_eq!(shown.texts(), ["Ragon wants to run a command:\nls"]);
    assert_eq!(shown.quick(), [("Approve".to_string(), "/approve n4".to_string()), ("Decline".to_string(), "/decline n4".to_string())]);
    assert_eq!(w.forwarded(), None, "the yes that found the approval waiting is not its answer");

    // Now it has been read: a typed yes goes to the hub, which answers it (as for Signal).
    w.say("user1", "yes", None).await;
    assert_eq!(w.forwarded(), Some(Inbound::Text { chat: "kakao:user1".into(), text: "yes".into() }));
}

#[tokio::test]
async fn the_answer_reply_shows_a_waiting_approval_first() {
    let mut w = world().await;
    w.say("user1", "run ls", None).await;
    let _ = w.forwarded();
    w.hub_says(approval("n5"));
    w.hub_says(message("after"));
    w.settle().await;
    let first = w.say("user1", "/answer", None).await;
    assert_eq!(first.quick()[0].1, "/approve n5");
    let tap = w.say("user1", "/approve n5", None).await;
    assert_eq!(tap.texts(), ["Working on it. Tap Answer in a minute."]);
    assert_eq!(w.say("user1", "/answer", None).await.texts(), ["after"]);
}

#[tokio::test]
async fn the_approval_text_is_cut_and_a_multi_option_request_gets_a_pick_per_option() {
    let mut w = world().await;
    w.say("user1", "q", None).await;
    let _ = w.forwarded();
    w.hub_says(Outbound::Approval { chat: "kakao:user1".into(), id: "n6".into(), text: "x".repeat(3000), options: vec!["Approve for this answer".into(), "A second choice".into(), "Decline".into()] });
    w.settle().await;
    let shown = w.say("user1", "/answer", None).await;
    assert_eq!(shown.texts()[0].chars().count(), 900);
    let quick: Vec<String> = shown.quick().into_iter().map(|(_, text)| text).collect();
    assert_eq!(quick, ["/approve n6", "/pick n6 1", "/decline n6"]);
    w.say("user1", "/pick n6 1", None).await;
    assert_eq!(w.forwarded(), Some(Inbound::Answer { chat: "kakao:user1".into(), approval: "n6".into(), choice: 1 }));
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
    let wrong_bot = w.send(&skill("bot-2", "user1", "hi", None)).await;
    assert_eq!(wrong_bot.status, 404);
    let wrong_bot_stranger = w.send(&skill("bot-2", "mallory", "hi", None)).await;
    assert_eq!(wrong_bot_stranger.status, 404, "not even the fixed line");
    for key in ["a:b", "a/b", "", "../x", &"k".repeat(71)] {
        let bad = w.say(key, "hi", None).await;
        assert_eq!(bad.status, 404, "{key:?}");
    }
    let no_user = w.send(&json!({ "bot": { "id": BOT }, "userRequest": { "utterance": "hi" } })).await;
    assert_eq!(no_user.status, 404);
    let wrong_secret = w.send_raw("/kakao/not-the-secret", &skill(BOT, "user1", "hi", None)).await;
    assert_eq!(wrong_secret.status, 404);
    assert_eq!(w.forwarded(), None);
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
                    (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_code" })))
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

#[tokio::test]
async fn an_unreachable_or_slow_primary_binds_nothing_and_the_reply_stays_inside_the_deadline() {
    // No primary known to this bridge at all.
    let w = world_with(|options, _| options.accounts = true).await;
    let none = w.say("carol", "/pair ABC234", None).await;
    assert_eq!(none.texts(), ["Something went wrong; please try again."]);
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
    assert_eq!(done.texts(), ["Paired. Send a message to start.", "KakaoTalk takes and sends images only; I can't handle this file."], "the image-only limit is said at pairing");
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
    let request = skill(BOT, "user1", "hello", Some(&url));
    let first = w.send(&request).await;
    let again = w.send(&request).await;
    assert_eq!(first.body, again.body);
    assert!(first.uses_callback());
    assert!(w.forwarded().is_some());
    assert_eq!(w.forwarded(), None, "forwarded once");

    // Another user's identical text and callback is not a duplicate of user1's.
    let mut config = KakaoConfig::load(&w.dir).unwrap();
    config.users.insert("bob".to_string());
    config.save(&w.dir).unwrap();
    let (other_url, _) = w.callback_url();
    w.send(&skill(BOT, "bob", "hello", Some(&other_url))).await;
    assert_eq!(w.forwarded(), Some(Inbound::Text { chat: "kakao:bob".into(), text: "hello".into() }));

    // With no callback url a repeat is a retry only inside the window.
    w.say("user1", "plain", None).await;
    let _ = w.forwarded();
    w.say("user1", "plain", None).await;
    assert_eq!(w.forwarded(), None, "inside the window");
    tokio::time::sleep(Duration::from_millis(600)).await;
    w.say("user1", "plain", None).await;
    assert_eq!(w.forwarded(), Some(Inbound::Text { chat: "kakao:user1".into(), text: "plain".into() }));
}

#[tokio::test]
async fn fixed_lines_follow_the_script_of_the_message() {
    let mut w = world().await;
    let ko = w.say("user1", "안녕하세요", None).await;
    assert_eq!(ko.texts(), ["작업 중입니다. 1분 뒤에 '답변'을 눌러 주세요."]);
    assert_eq!(ko.quick(), [("답변".to_string(), "/answer".to_string())]);
    let zh = w.say("user1", "你好", None).await;
    assert!(zh.texts()[0].contains("正在处理"), "{:?}", zh.texts());
    let _ = w.forwarded();
}

#[tokio::test]
async fn a_hub_that_is_gone_is_answered_with_a_line_inside_the_deadline() {
    let mut w = world().await;
    w.inbound.close();
    let answer = w.say("user1", "hello", None).await;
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
    // And a draft and a repo notice are not rendered (no edit call).
    w.say("user1", "hi", None).await;
    let _ = w.forwarded();
    w.hub_says(Outbound::Draft { chat: "kakao:user1".into(), text: "partial".into() });
    w.settle().await;
    assert_eq!(w.say("user1", "/answer", None).await.texts(), ["Still working. Tap Answer in a while."]);
}

#[tokio::test]
async fn a_turn_running_when_the_window_closes_spends_its_callback_on_what_is_stored() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    // A tap promises a callback while text is already stored (an answer nobody has fetched).
    w.say("user1", "first", None).await;
    let _ = w.forwarded();
    w.hub_says(message("stored one"));
    w.settle().await;
    w.say("user1", "/slash-command", Some(&url)).await;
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

// -- images in (KW-1) ---------------------------------------------------------------------------

fn skill_media(user: &str, kind: &str, url: &str, callback: Option<&str>) -> Value {
    let mut request = skill(BOT, user, url, callback);
    request["userRequest"]["params"] = json!({ "surface": "Kakaotalk.plusfriend", "media": { "type": kind, "url": url } });
    request
}

impl World {
    fn cdn_url(&self, name: &str) -> String {
        format!("http://127.0.0.1:{}/img/{name}", self.cdn_port)
    }

    async fn send_image(&self, user: &str, kind: &str, url: &str, callback: Option<&str>) -> Answer {
        self.send(&skill_media(user, kind, url, callback)).await
    }

    fn fetched(&self) -> Vec<String> {
        self.cdn.hits.lock().unwrap().clone()
    }

    /// The `simpleImage` URLs of a callback body.
    fn image_urls(body: &Value) -> Vec<String> {
        body.pointer("/template/outputs").and_then(Value::as_array).map(|a| a.iter().filter_map(|o| o.pointer("/simpleImage/imageUrl").and_then(Value::as_str).map(str::to_string)).collect()).unwrap_or_default()
    }
}

async fn forwarded_media(w: &mut World) -> (String, Vec<ragon_chat::attachments::Media>, Vec<String>) {
    let mut seen = None;
    until("the image reaches the hub", || {
        seen = w.inbound.try_recv().ok();
        seen.is_some()
    })
    .await;
    match seen.unwrap() {
        Inbound::Media { text, attachments, dropped, .. } => (text, attachments, dropped),
        other => panic!("not a media message: {other:?}"),
    }
}

#[tokio::test]
async fn kw5_a_group_shaped_request_gets_one_fixed_line_and_reaches_nothing() {
    let mut w = world().await;
    let mut request = skill(BOT, "user1", "@Ragon do it", None);
    request["userRequest"]["chat"] = json!({ "id": "c1", "group_id": "g1" });
    let paired = w.send(&request).await;
    assert_eq!(paired.status, 200);
    assert_eq!(paired.texts(), ["Group chats do not work with this messenger: Ragon answers in one-to-one chats only."]);
    assert_eq!(w.forwarded(), None, "nothing from a group reaches the hub");
    // Not paired: the same fixed line, no pairing, no hub; a /pair from a group does not pair.
    let mut stranger = skill(BOT, "mallory", "/pair 123456", None);
    stranger["userRequest"]["chatType"] = json!("group");
    let line = w.send(&stranger).await;
    assert_eq!(line.texts().len(), 1);
    assert_eq!(w.forwarded(), None);
    // The wrong bot gets nothing at all, group or not.
    let mut wrong = skill("bot-2", "user1", "hi", None);
    wrong["userRequest"]["chat"] = json!({ "group_id": "g" });
    assert_eq!(w.send(&wrong).await.status, 404);
    // Korean in, Korean line out.
    let mut korean = skill(BOT, "user1", "안녕하세요", None);
    korean["userRequest"]["room_id"] = json!("r1");
    assert_eq!(w.send(&korean).await.texts(), ["이 메신저에서는 단체 채팅을 사용할 수 없습니다. Ragon은 1:1 대화에서만 답합니다."]);
    // A direct message still works afterwards.
    let direct = w.say("user1", "hello", None).await;
    assert_eq!(direct.status, 200);
    assert_eq!(w.forwarded(), Some(Inbound::Text { chat: "kakao:user1".into(), text: "hello".into() }));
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
async fn an_image_the_user_sends_reaches_the_hub_byte_identical_and_the_request_is_answered_at_once() {
    let mut w = world().await;
    let (url, _) = w.callback_url();
    let answer = w.send_image("user1", "image", &w.cdn_url("png"), Some(&url)).await;
    assert!(answer.uses_callback() && answer.elapsed < Duration::from_secs(4), "{:?}", answer.body);
    let (text, attachments, dropped) = forwarded_media(&mut w).await;
    assert_eq!(text, "");
    assert!(dropped.is_empty());
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0].bytes, png(100_000), "byte-identical");
    assert_eq!(attachments[0].mime, "image/png");
    assert!(attachments[0].is_image() && attachments[0].name == "image.png");
    assert_eq!(w.fetched(), ["png"]);
    assert_eq!(w.cdn.trap.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_retried_image_request_is_fetched_and_forwarded_once() {
    let mut w = world().await;
    let (url, _) = w.callback_url();
    let first = w.send_image("user1", "image", &w.cdn_url("png"), Some(&url)).await;
    let again = w.send_image("user1", "image", &w.cdn_url("png"), Some(&url)).await;
    assert_eq!(first.body, again.body);
    let _ = forwarded_media(&mut w).await;
    w.settle().await;
    assert!(w.forwarded().is_none());
    assert_eq!(w.fetched(), ["png"]);
}

#[tokio::test]
async fn correcting_only_the_media_kind_delivers_one_image() {
    let mut w = world().await;
    let (callback, _) = w.callback_url();
    let url = w.cdn_url("png");
    let refused = w.send_image("user1", "file", &url, Some(&callback)).await;
    assert!(!refused.uses_callback());
    assert!(w.fetched().is_empty() && w.forwarded().is_none());

    let corrected = w.send_image("user1", "image", &url, Some(&callback)).await;
    assert!(corrected.uses_callback());
    assert_eq!(w.send_image("user1", "image", &url, Some(&callback)).await.body, corrected.body);
    let _ = forwarded_media(&mut w).await;
    w.settle().await;
    assert_eq!(w.fetched(), ["png"]);
    assert!(w.forwarded().is_none());
}

#[tokio::test]
async fn an_image_off_the_list_is_never_contacted_and_nothing_reaches_the_hub() {
    let mut w = world().await;
    let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = other.local_addr().unwrap().port();
    let touched = Arc::new(AtomicUsize::new(0));
    let t = touched.clone();
    tokio::spawn(async move {
        loop {
            if other.accept().await.is_ok() {
                t.fetch_add(1, Ordering::SeqCst);
            }
        }
    });
    for bad in [
        format!("http://127.0.0.1:{port}/img/png"),
        format!("http://127.0.0.1:{}/other/png", w.cdn_port),
        "https://evil.example/img/png".to_string(),
        "file:///etc/passwd".to_string(),
        "not a url".to_string(),
    ] {
        let answer = w.send_image("user1", "image", &bad, None).await;
        assert_eq!(answer.texts(), ["I couldn't receive that image; send it again."], "{bad}");
    }
    w.settle().await;
    assert_eq!(touched.load(Ordering::SeqCst), 0);
    assert!(w.fetched().is_empty());
    assert!(w.forwarded().is_none());
}

#[tokio::test]
async fn an_unpaired_sender_or_the_wrong_bot_never_makes_the_node_fetch() {
    let mut w = world().await;
    let stranger = w.send_image("mallory", "image", &w.cdn_url("png"), None).await;
    assert!(stranger.texts().iter().all(|t| !t.contains("image")), "{:?}", stranger.body);
    let wrong_bot = w.send(&{
        let mut r = skill_media("user1", "image", &w.cdn_url("png"), None);
        r["bot"]["id"] = json!("other-bot");
        r
    })
    .await;
    assert!(wrong_bot.texts().is_empty());
    let wrong_path = w.send_raw("/kakao/wrong", &skill_media("user1", "image", &w.cdn_url("png"), None)).await;
    assert_eq!(wrong_path.status, 404);
    w.settle().await;
    assert!(w.fetched().is_empty() && w.forwarded().is_none());
}

#[tokio::test]
async fn a_file_that_is_not_an_image_gets_one_line_and_is_never_fetched() {
    let mut w = world().await;
    for kind in ["video", "file", "audio", ""] {
        let answer = w.send_image("user1", kind, &w.cdn_url("png"), None).await;
        assert_eq!(answer.texts(), ["KakaoTalk takes and sends images only; I can't handle this file."], "{kind}");
    }
    let korean = w.send(&{
        let mut r = skill_media("user1", "file", &w.cdn_url("png"), None);
        r["userRequest"]["utterance"] = json!("파일");
        r
    })
    .await;
    assert_eq!(korean.texts(), ["카카오톡에서는 이미지만 주고받을 수 있어 이 파일은 처리할 수 없습니다."]);
    assert!(w.fetched().is_empty() && w.forwarded().is_none());
}

#[tokio::test]
async fn what_the_host_sends_must_be_an_image_by_its_bytes_and_its_status() {
    for name in ["html-as-png", "png-as-html", "svg", "missing"] {
        let mut w = world().await;
        let (url, path) = w.callback_url();
        let answer = w.send_image("user1", "image", &w.cdn_url(name), Some(&url)).await;
        assert!(answer.uses_callback());
        until("the failure line", || w.callbacks.count(&path) == 1).await;
        let body = w.callbacks.body(&path).unwrap();
        assert_eq!(body["template"]["outputs"][0]["simpleText"]["text"], "I couldn't receive that image; send it again.", "{name}");
        assert!(w.forwarded().is_none(), "{name}: nothing reaches the hub");
    }
}

#[tokio::test]
async fn an_image_over_twenty_megabytes_is_refused_by_the_bytes_read_not_the_header() {
    for name in ["big", "big-declared"] {
        let mut w = world().await;
        let (url, path) = w.callback_url();
        w.send_image("user1", "image", &w.cdn_url(name), Some(&url)).await;
        until("the limit line", || w.callbacks.count(&path) == 1).await;
        assert_eq!(w.callbacks.body(&path).unwrap()["template"]["outputs"][0]["simpleText"]["text"], "That image is over the 20 MB limit.", "{name}");
        assert!(w.forwarded().is_none());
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
async fn a_failed_download_without_a_callback_waits_for_the_answer_reply_and_a_redirect_is_not_followed() {
    let mut w = world().await;
    let answer = w.send_image("user1", "image", &w.cdn_url("redirect"), None).await;
    assert_eq!(answer.texts(), ["Working on it. Tap Answer in a minute."]);
    w.settle().await;
    assert_eq!(w.cdn.trap.load(Ordering::SeqCst), 0);
    assert_eq!(w.say("user1", "/answer", None).await.texts(), ["I couldn't receive that image; send it again."]);
    assert!(w.forwarded().is_none());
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
async fn an_image_while_an_answer_waits_fetches_the_answer_and_is_not_taken() {
    let mut w = world().await;
    w.say("user1", "hi", None).await;
    let _ = w.forwarded();
    w.hub_says(message("stored"));
    w.settle().await;
    let answer = w.send_image("user1", "image", &w.cdn_url("png"), None).await;
    assert_eq!(answer.texts(), ["stored"]);
    w.settle().await;
    assert!(w.fetched().is_empty() && w.forwarded().is_none());
}

#[tokio::test]
async fn downloads_in_flight_for_one_chat_are_bounded() {
    let mut w = world().await;
    let mut lines = Vec::new();
    for n in 0..3 {
        // Distinct urls (a duplicate is a retry); the stand-in holds each for a moment.
        lines.push(w.send_image("user1", "image", &format!("{}?n={n}", w.cdn_url("slow")), None).await.texts());
    }
    assert_eq!(lines[0], ["Working on it. Tap Answer in a minute."]);
    assert_eq!(lines[1], ["Working on it. Tap Answer in a minute."]);
    assert_eq!(lines[2], ["I couldn't receive that image; send it again."], "a third at once is refused");
    until("both downloads to land", || w.fetched().len() == 2).await;
    let _ = forwarded_media(&mut w).await;
    let _ = forwarded_media(&mut w).await;
    let after = w.send_image("user1", "image", &format!("{}?n=9", w.cdn_url("png")), None).await;
    assert_eq!(after.texts(), ["Working on it. Tap Answer in a minute."], "the bound frees up");
}

// -- images out (KW-2) --------------------------------------------------------------------------

fn image_message(bytes: Vec<u8>) -> Outbound {
    Outbound::File { chat: "kakao:user1".into(), name: "chart.png".into(), bytes }
}

#[tokio::test]
async fn an_image_the_agent_makes_is_served_once_byte_identical_and_the_url_expires() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    w.say("user1", "draw", Some(&url)).await;
    let _ = w.forwarded();
    let picture = png(300_000);
    w.hub_says(image_message(picture.clone()));
    w.hub_says(Outbound::TurnEnded { chat: "kakao:user1".into() });
    until("the callback", || w.callbacks.count(&path) == 1).await;
    let body = w.callbacks.body(&path).unwrap();
    let urls = World::image_urls(&body);
    assert_eq!(urls.len(), 1, "{body}");
    assert!(urls[0].starts_with("https://hooks.test/kakao-media/"), "{}", urls[0]);
    assert!(!urls[0].contains(SECRET), "the path secret is never in an image url");
    let token_path = urls[0].strip_prefix("https://hooks.test").unwrap().to_string();
    let (status, head, got) = tls_get(w.relay, &token_path).await;
    assert_eq!(status, 200);
    assert_eq!(got, picture, "byte-identical");
    for header in ["Content-Type: image/png", "X-Content-Type-Options: nosniff", "Cache-Control: no-store"] {
        assert!(head.contains(header), "{head}");
    }
    let (second, _, empty) = tls_get(w.relay, &token_path).await;
    assert_eq!((second, empty.len()), (404, 0), "served once");
}

#[tokio::test]
async fn an_image_url_expires_with_the_window_and_a_wrong_token_is_the_same_404() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    w.say("user1", "draw", Some(&url)).await;
    w.hub_says(image_message(png(2_000)));
    until("the callback", || w.callbacks.count(&path) == 1).await;
    let urls = World::image_urls(&w.callbacks.body(&path).unwrap());
    let token_path = urls[0].strip_prefix("https://hooks.test").unwrap().to_string();
    tokio::time::sleep(Duration::from_millis(1700)).await;
    let (late, head_late, _) = tls_get(w.relay, &token_path).await;
    let (wrong, head_wrong, _) = tls_get(w.relay, &format!("/kakao-media/{}", "0".repeat(64))).await;
    assert_eq!((late, wrong), (404, 404));
    assert_eq!(head_late, head_wrong, "an expired token and an unknown one look alike");
    let others = [
        tls_get(w.relay, "/kakao-media/short").await.0,
        tls_get(w.relay, &format!("{token_path}?x=1")).await.0,
        tls_get(w.relay, &format!("/kakao-media/{}", "G".repeat(64))).await.0,
        tls_get(w.relay, "/").await.0,
        tls_post(w.relay, &token_path, b"{}").await.0,
    ];
    assert_eq!(others, [404; 5]);
    // The media route does not open the skill path to GET, nor the other way round.
    assert_eq!(tls_exchange(w.relay, "GET", &format!("/kakao/{SECRET}"), b"").await.0, 404);
    assert_eq!(tls_exchange(w.relay, "HEAD", &token_path, b"").await.0, 404);
}

#[tokio::test]
async fn a_failed_callback_revokes_the_url_and_the_answer_reply_makes_a_new_one() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    w.callbacks.broken.lock().unwrap().insert(path.clone());
    w.say("user1", "draw", Some(&url)).await;
    w.hub_says(image_message(png(500)));
    until("the failed post", || w.callbacks.count(&path) == 1).await;
    let dead = World::image_urls(&w.callbacks.body(&path).unwrap())[0].strip_prefix("https://hooks.test").unwrap().to_string();
    w.settle().await;
    assert_eq!(tls_get(w.relay, &dead).await.0, 404, "the url of a page Kakao did not take is revoked");
    let fetched = w.say("user1", "/answer", None).await;
    let fresh = World::image_urls(&fetched.body);
    assert_eq!(fresh.len(), 1);
    let (status, _, got) = tls_get(w.relay, fresh[0].strip_prefix("https://hooks.test").unwrap()).await;
    assert_eq!((status, got), (200, png(500)));
}

#[tokio::test]
async fn text_and_an_image_share_a_page_and_the_last_text_carries_the_more_ending() {
    let w = world().await;
    w.say("user1", "draw", None).await;
    w.hub_says(message("Here it is"));
    w.hub_says(image_message(png(100)));
    w.hub_says(message("and more words"));
    w.hub_says(message("last"));
    w.settle().await;
    let page = w.say("user1", "/answer", None).await;
    let outputs = page.body.pointer("/template/outputs").and_then(Value::as_array).unwrap().clone();
    assert_eq!(outputs.len(), 3);
    assert_eq!(outputs[0]["simpleText"]["text"], "Here it is");
    assert!(outputs[1]["simpleImage"]["imageUrl"].as_str().unwrap().contains("/kakao-media/"));
    assert!(outputs[2]["simpleText"]["text"].as_str().unwrap().ends_with("… (more)"));
    assert_eq!(page.quick().last().unwrap().1, "/more");
    assert_eq!(w.say("user1", "/more", None).await.texts(), ["last"]);
}

#[tokio::test]
async fn a_file_that_is_not_an_image_is_not_sent_whatever_it_is_called() {
    let mut w = world().await;
    w.say("user1", "hi", None).await;
    let _ = w.forwarded();
    w.hub_says(Outbound::File { chat: "kakao:user1".into(), name: "chart.png".into(), bytes: b"<svg onload=alert(1)/>".to_vec() });
    w.hub_says(Outbound::File { chat: "kakao:user1".into(), name: "notes.txt".into(), bytes: b"hello".to_vec() });
    w.settle().await;
    let page = w.say("user1", "/answer", None).await;
    assert_eq!(page.texts(), ["KakaoTalk takes and sends images only; I can't handle this file.", "KakaoTalk takes and sends images only; I can't handle this file."]);
    assert!(World::image_urls(&page.body).is_empty());
}

#[tokio::test]
async fn an_image_over_the_out_limit_or_without_a_hooks_name_is_one_line_not_an_image() {
    let mut w = world().await;
    w.say("user1", "hi", None).await;
    let _ = w.forwarded();
    w.hub_says(image_message(png(10 * 1024 * 1024 + 1)));
    w.settle().await;
    assert_eq!(w.say("user1", "/answer", None).await.texts(), ["I couldn't send that image."]);
    let mut none = world_with(|options, _| options.media_base = None).await;
    none.say("user1", "hi", None).await;
    none.hub_says(image_message(png(100)));
    none.settle().await;
    let page = none.say("user1", "/answer", None).await;
    assert_eq!(page.texts(), ["I couldn't send that image."]);
    assert!(World::image_urls(&page.body).is_empty());
    let _ = &mut none;
}

#[tokio::test]
async fn too_many_queued_images_are_refused_with_a_line_and_the_store_is_bounded() {
    let mut w = world().await;
    w.say("user1", "hi", None).await;
    let _ = w.forwarded();
    for _ in 0..6 {
        w.hub_says(image_message(png(50)));
    }
    w.settle().await;
    let first = w.say("user1", "/answer", None).await;
    let more = w.say("user1", "/more", None).await;
    let total = World::image_urls(&first.body).len() + World::image_urls(&more.body).len();
    let lines = first.texts().len() + more.texts().len();
    assert_eq!(total, 4, "four images are kept");
    assert_eq!(lines, 2, "and the other two each get the one line");
    let _ = &mut w;
}

// -- the no-edit progress (KW-3) ----------------------------------------------------------------

#[tokio::test]
async fn a_long_turn_is_one_working_message_then_the_answer_whatever_the_drafts() {
    let mut w = world().await;
    let (url, path) = w.callback_url();
    let working = w.say("user1", "think hard", Some(&url)).await;
    assert!(working.uses_callback(), "the one waiting message");
    let _ = w.forwarded();
    for n in 0..40 {
        w.hub_says(Outbound::Draft { chat: "kakao:user1".into(), text: format!("so far {n}") });
        if n % 10 == 0 {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }
    w.settle().await;
    assert_eq!(w.callbacks.total(), 0, "a draft never spends the callback");
    w.hub_says(message("the answer"));
    w.hub_says(Outbound::TurnEnded { chat: "kakao:user1".into() });
    until("the answer", || w.callbacks.count(&path) == 1).await;
    assert_eq!(w.callbacks.total(), 1, "one answer after one working message: two messages in all");
    assert_eq!(w.callbacks.body(&path).unwrap()["template"]["outputs"][0]["simpleText"]["text"], "the answer");
    assert_eq!(w.say("user1", "/answer", None).await.texts(), ["Nothing is waiting for your answer."], "drafts left nothing stored");
}

#[tokio::test]
async fn without_a_callback_drafts_store_nothing_and_the_answer_is_the_second_message() {
    let mut w = world().await;
    let working = w.say("user1", "think hard", None).await;
    assert_eq!(working.texts(), ["Working on it. Tap Answer in a minute."]);
    let _ = w.forwarded();
    for n in 0..40 {
        w.hub_says(Outbound::Draft { chat: "kakao:user1".into(), text: format!("so far {n}") });
    }
    w.settle().await;
    assert_eq!(w.say("user1", "/answer", None).await.texts(), ["Still working. Tap Answer in a while."], "drafts are not answers");
    w.hub_says(message("the answer"));
    w.settle().await;
    assert_eq!(w.say("user1", "/answer", None).await.texts(), ["the answer"]);
}

#[test]
fn a_config_keeps_its_image_settings_and_a_bad_hooks_name_is_dropped() {
    let scratch = scratch();
    let mut config = KakaoConfig::new(BOT);
    config.media_hosts = vec!["img.example".into()];
    config.public_host = Some("hooks.example.org".into());
    config.save(&scratch.0).unwrap();
    let loaded = KakaoConfig::load(&scratch.0).unwrap();
    assert_eq!((loaded.media_hosts, loaded.public_host), (vec!["img.example".to_string()], Some("hooks.example.org".to_string())));
    for bad in ["https://x.test", "x.test/path", "x.test:8443", "nodot", "a b.test", "-x.test", "x..test", ""] {
        assert!(!kakao::valid_public_host(bad), "{bad}");
    }
    assert!(kakao::valid_public_host("hooks.example.org"));
    config.public_host = Some("evil.test/x".into());
    config.save(&scratch.0).unwrap();
    assert_eq!(KakaoConfig::load(&scratch.0).unwrap().public_host, None);
    // Without a list the production policy is Kakao's two image hosts, https, no port.
    let policy = kakao::media_policy(&[]);
    assert!(policy(&"https://talk.kakaocdn.net/a.png".parse().unwrap()));
    assert!(!policy(&"http://talk.kakaocdn.net/a.png".parse().unwrap()));
    assert!(!policy(&"https://talk.kakaocdn.net:8443/a.png".parse().unwrap()));
    assert!(!policy(&"https://evil.test/a.png".parse().unwrap()));
    assert!(!policy(&"https://user:pw@talk.kakaocdn.net/a.png".parse().unwrap()));
    assert!(!policy(&"https://talk.kakaocdn.net.evil.test/a.png".parse().unwrap()));
}

#[test]
fn only_four_kinds_of_bytes_are_images() {
    assert_eq!(kakao::sniff_image(&png(1)), Some("image/png"));
    assert_eq!(kakao::sniff_image(&[0xFF, 0xD8, 0xFF, 0xE0, 0]), Some("image/jpeg"));
    assert_eq!(kakao::sniff_image(b"GIF89a\x01"), Some("image/gif"));
    assert_eq!(kakao::sniff_image(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
    assert_eq!(kakao::sniff_image(b"RIFF\0\0\0\0WAVEfmt "), None);
    assert_eq!(kakao::sniff_image(b"<svg/>"), None);
    assert_eq!(kakao::sniff_image(b""), None);
}

#[tokio::test]
async fn a_distinct_caption_travels_with_the_image() {
    let mut w = world().await;
    let (cb, _) = w.callback_url();
    let mut request = skill_media("user1", "image", &w.cdn_url("png"), Some(&cb));
    request["userRequest"]["utterance"] = json!("  what is in this picture?  ");
    w.send(&request).await;
    let (text, attachments, _) = forwarded_media(&mut w).await;
    assert_eq!(text, "what is in this picture?");
    assert_eq!(attachments.len(), 1);
}

#[tokio::test]
async fn a_long_caption_is_bounded() {
    let mut w = world().await;
    let (cb, _) = w.callback_url();
    let mut long = skill_media("user1", "image", &w.cdn_url("png"), Some(&cb));
    long["userRequest"]["utterance"] = json!("x".repeat(10_000));
    w.send(&long).await;
    let (text, _, _) = forwarded_media(&mut w).await;
    assert!(!text.is_empty() && text.chars().count() <= 4_000, "bounded: {}", text.len());
}

#[tokio::test]
async fn an_utterance_that_only_repeats_the_media_url_is_no_caption() {
    let mut w = world().await;
    let (cb, _) = w.callback_url();
    let repeat = skill_media("user1", "image", &w.cdn_url("png"), Some(&cb));
    w.send(&repeat).await;
    let (text, _, _) = forwarded_media(&mut w).await;
    assert_eq!(text, "");
}

#[tokio::test]
async fn a_malformed_media_object_is_refused_and_never_read_as_text_or_a_command() {
    let mut w = world().await;
    for (n, media) in [json!({ "type": "image" }), json!({ "url": w.cdn_url("png") }), json!({ "type": 5, "url": w.cdn_url("png") }), json!({ "type": "image", "url": 7 }), json!({ "type": "image", "url": "" }), json!("image"), json!([])].into_iter().enumerate() {
        let mut request = skill(BOT, "user1", &format!("/stop {n}"), None);
        request["userRequest"]["params"] = json!({ "media": media.clone() });
        let answer = w.send(&request).await;
        assert_eq!(answer.texts(), ["I couldn't receive that image; send it again."], "{media}");
    }
    w.settle().await;
    assert!(w.forwarded().is_none() && w.fetched().is_empty(), "no hub event");
    // A request with no media object at all is still text.
    let mut plain = skill(BOT, "user1", "hello", None);
    plain["userRequest"]["params"] = json!({ "surface": "x" });
    w.send(&plain).await;
    assert!(matches!(w.forwarded(), Some(Inbound::Text { .. })));
}

#[tokio::test]
async fn a_wrongly_typed_params_container_never_dispatches_the_utterance() {
    let mut w = world().await;
    for params in [Value::Null, json!("invalid"), json!([])] {
        let mut request = skill(BOT, "user1", "/stop", None);
        request["userRequest"]["params"] = params;
        assert_eq!(w.send(&request).await.texts(), ["I couldn't receive that image; send it again."]);
        assert!(w.forwarded().is_none() && w.fetched().is_empty());
    }
}

#[tokio::test]
async fn an_explicit_null_media_field_is_refused_not_read_as_absent() {
    let mut w = world().await;
    let mut request = skill(BOT, "user1", "/stop", None);
    request["userRequest"]["params"] = json!({ "media": null });
    let answer = w.send(&request).await;
    assert_eq!(answer.texts(), ["I couldn't receive that image; send it again."]);
    w.settle().await;
    assert!(w.forwarded().is_none() && w.fetched().is_empty(), "nothing was forwarded or fetched");
}

#[tokio::test]
async fn a_malformed_media_object_leaves_a_queued_reply_for_its_user() {
    let mut w = world().await;
    w.say("user1", "hello", None).await;
    assert!(w.forwarded().is_some());
    w.hub_says(message("the answer"));
    w.hub_says(Outbound::TurnEnded { chat: "kakao:user1".into() });
    w.settle().await;
    for media in [json!(null), json!({ "type": "image" }), json!({ "url": w.cdn_url("png") }), json!("image")] {
        let mut request = skill(BOT, "user1", "x", None);
        request["userRequest"]["params"] = json!({ "media": media.clone() });
        let answer = w.send(&request).await;
        assert_eq!(answer.texts(), ["I couldn't receive that image; send it again."], "{media}");
    }
    assert!(w.fetched().is_empty());
    assert_eq!(w.say("user1", "/answer", None).await.texts(), ["the answer"], "the queued reply was not consumed");
}

#[test]
fn the_setup_notice_says_the_image_only_limit_in_all_three_languages() {
    let notice = kakao::setup_notice();
    for line in ["KakaoTalk takes and sends images only; I can't handle this file.", "카카오톡에서는 이미지만 주고받을 수 있어 이 파일은 처리할 수 없습니다.", "KakaoTalk 只能收发图片,无法处理此文件。"] {
        assert!(notice.contains(line), "{line}");
    }
}

#[tokio::test]
async fn invalid_media_neither_pairs_a_user_nor_consumes_the_code() {
    let mut w = world().await;
    let code = kakao::issue_pairing_code(&w.dir).unwrap();
    let mut request = skill(BOT, "new-key", &format!("/pair {code}"), None);
    request["userRequest"]["params"] = json!({"media": null});
    let result = w.send(&request).await;
    assert_eq!(result.texts(), ["I couldn't receive that image; send it again."]);
    assert!(!KakaoConfig::load(&w.dir).unwrap().users.contains("new-key"));
    assert!(w.fetched().is_empty() && w.forwarded().is_none());
    w.say("new-key", &format!("/pair {code}"), None).await;
    assert!(KakaoConfig::load(&w.dir).unwrap().users.contains("new-key"));
}

#[tokio::test]
async fn an_unsupported_kind_or_url_leaves_the_stored_answer_queued() {
    let mut w = world().await;
    w.say("user1", "question", None).await;
    assert!(w.forwarded().is_some());
    w.hub_says(message("stored answer"));
    w.hub_says(Outbound::TurnEnded { chat: "kakao:user1".into() });
    w.settle().await;
    for (kind, url, expected) in [
        ("file", w.cdn_url("png"), "KakaoTalk takes and sends images only; I can't handle this file."),
        ("image", "https://unlisted.test/image".into(), "I couldn't receive that image; send it again."),
    ] {
        let response = w.send_image("user1", kind, &url, None).await;
        assert_eq!(response.texts(), [expected]);
        assert!(w.forwarded().is_none() && w.fetched().is_empty());
    }
    assert_eq!(w.say("user1", "/answer", None).await.texts(), ["stored answer"]);
}

#[tokio::test]
async fn revoking_pairing_during_download_drops_the_image() {
    let mut w = world().await;
    w.send_image("user1", "image", &w.cdn_url("held"), None).await;
    until("stand-in receives image request", || w.fetched() == ["held"]).await;
    KakaoConfig::new(BOT).save(&w.dir).unwrap();
    w.cdn.release.notify_one();
    assert!(tokio::time::timeout(Duration::from_secs(1), w.inbound.recv()).await.is_err());
    assert_eq!(w.callbacks.total(), 0);
}

#[tokio::test]
async fn revoking_pairing_before_the_image_answer_drops_the_callback() {
    let mut w = world().await;
    let (url, _) = w.callback_url();
    assert!(w.say("user1", "question", Some(&url)).await.uses_callback());
    assert!(w.forwarded().is_some());
    KakaoConfig::new(BOT).save(&w.dir).unwrap();
    w.hub_says(image_message(png(12)));
    w.settle().await;
    assert_eq!(w.callbacks.total(), 0);
}

#[cfg(unix)]
mod setup_command {
    use super::*;
    use std::fs::File;
    use std::io::Write;
    use std::os::fd::FromRawFd;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::process::Command;

    // Run the public CLI dispatcher in a child so locale and terminal input are isolated.
    #[tokio::test]
    async fn dispatch() {
        let Some(home) = std::env::var_os("KAKAO_TEST_SETUP_HOME").map(PathBuf::from) else { return };
        let environment = ragon_chat::Environment {
            codex_home: home.join("state"), home, ragon: "ragon".into(), accounts: Some(false),
        };
        std::process::exit(ragon_chat::run_cli(&["kakao".into(), "setup".into()], environment).await);
    }

    fn run(home: &Path, locale: &str, input: Option<&str>) -> (i32, String) {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "setup_command::dispatch", "--nocapture"])
            .env("KAKAO_TEST_SETUP_HOME", home).env("LC_ALL", locale);
        // Keep the master open while the child consumes the two setup prompts.
        let _terminal = input.map(|input| {
            let (mut master, mut slave) = (-1, -1);
            // openpty initializes both descriptors on success and transfers ownership to us.
            assert_eq!(unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null(), std::ptr::null()) }, 0);
            let mut master = unsafe { File::from_raw_fd(master) };
            command.stdin(unsafe { File::from_raw_fd(slave) });
            master.write_all(input.as_bytes()).unwrap();
            master
        });
        let result = command.output().unwrap();
        let mut output = String::from_utf8(result.stdout).unwrap();
        output.push_str(&String::from_utf8(result.stderr).unwrap());
        (result.status.code().unwrap(), output)
    }

    fn relay(home: &Path) -> PathBuf {
        let dir = hooks::folder(home);
        std::fs::create_dir_all(&dir).unwrap();
        write_cert(&dir);
        std::fs::write(dir.join(hooks::SETTINGS_FILE), r#"{"enabled":true,"port":3110,"name":"hooks.test"}"#).unwrap();
        std::fs::write(dir.join(hooks::SECRET_FILE), SECRET).unwrap();
        std::fs::set_permissions(dir.join(hooks::SECRET_FILE), std::fs::Permissions::from_mode(0o600)).unwrap();
        dir
    }

    #[test]
    fn setup_displays_the_image_limit_before_consent_and_installs_only_on_yes() {
        for (locale, warning) in [("en", "Kakao can read"), ("ko", "카카오는 약관"), ("zh", "Kakao 可以")] {
            let home = scratch();
            relay(&home.0);
            let dir = home.0.join("state/chat");
            for input in [None, Some("no\n"), Some("YES\n"), Some("yes\ninvalid id\n")] {
                let (status, output) = run(&home.0, locale, input);
                assert_eq!(status, 1);
                assert!(!dir.exists() && !output.contains(SECRET));
                if input.is_some() {
                    let before_consent = output.split_once("Type yes").unwrap().0;
                    assert!(before_consent.contains(warning));
                    for line in kakao::setup_notice().lines() {
                        assert!(before_consent.contains(line));
                    }
                }
            }
            let (status, output) = run(&home.0, locale, Some("yes\ntest-bot\n"));
            assert_eq!(status, 0);
            assert!(output.contains(&format!("https://hooks.test/kakao/{SECRET}")));
            assert_eq!(KakaoConfig::load(&dir).unwrap().bot_id, "test-bot");
            assert_eq!(run(&home.0, locale, Some("yes\ntest-bot\n")).0, 0);
            let saved = std::fs::read(KakaoConfig::path(&dir)).unwrap();
            // A different bot is a new setup: it replaces the old bot's settings (a bot's pairings
            // are its own), and a refused one (`YES`) leaves the saved file as it was.
            assert_eq!(run(&home.0, locale, Some("YES\nother-bot\n")).0, 1);
            assert_eq!(std::fs::read(KakaoConfig::path(&dir)).unwrap(), saved);
            assert_eq!(run(&home.0, locale, Some("yes\nother-bot\n")).0, 0);
            assert_eq!(KakaoConfig::load(&dir).unwrap().bot_id, "other-bot");
        }
    }

    #[test]
    fn setup_never_adopts_an_orphaned_pairing_code() {
        let home = scratch();
        relay(&home.0);
        let dir = home.0.join("state/chat");
        // A code left by an earlier bot's setup is withdrawn by the new bot's setup, never adopted.
        std::fs::create_dir_all(&dir).unwrap();
        KakaoConfig::new("old-bot").save(&dir).unwrap();
        let code = kakao::issue_pairing_code(&dir).unwrap();
        let (status, _) = run(&home.0, "en", Some("yes\ntest-bot\n"));
        assert_eq!(status, 0);
        assert_eq!(KakaoConfig::load(&dir).unwrap().bot_id, "test-bot");
        assert!(KakaoConfig::load(&dir).unwrap().users.is_empty());
        assert!(!code.is_empty());
        let left = std::fs::read_dir(kakao::pairing_dir(&dir)).map(|entries| entries.count()).unwrap_or(0);
        assert_eq!(left, 0, "the old bot's pairing code is gone");
    }

    #[test]
    fn setup_refuses_missing_or_oversized_input_and_linked_state() {
        let home = scratch();
        let input = Some("yes\ntest-bot\n");
        let dir = home.0.join("state/chat");
        assert_eq!(run(&home.0, "en", input).0, 1);
        assert!(!dir.exists());
        let relay = relay(&home.0);
        let long = format!("yes\n{}\n", "x".repeat(200));
        assert_eq!(run(&home.0, "en", Some(&long)).0, 1);
        assert!(!dir.exists());
        let settings = relay.join(hooks::SETTINGS_FILE);
        let good = std::fs::read(&settings).unwrap();
        let mut oversized = good.clone();
        oversized.resize(5000, b' ');
        std::fs::write(&settings, oversized).unwrap();
        assert_eq!(run(&home.0, "en", input).0, 1);
        assert!(!dir.exists());
        std::fs::write(&settings, good).unwrap();
        let secret = relay.join(hooks::SECRET_FILE);
        std::fs::rename(&secret, relay.join("other")).unwrap();
        symlink("other", &secret).unwrap();
        assert_eq!(run(&home.0, "en", input).0, 1);
        assert!(!dir.exists());
        std::fs::remove_file(&secret).unwrap();
        std::fs::rename(relay.join("other"), &secret).unwrap();

        let elsewhere = home.0.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::create_dir(dir.parent().unwrap()).unwrap();
        symlink(&elsewhere, &dir).unwrap();
        assert_eq!(run(&home.0, "en", input).0, 1);
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
        std::fs::remove_file(&dir).unwrap();
        std::fs::create_dir(&dir).unwrap();
        let target = elsewhere.join("saved");
        KakaoConfig::new("test-bot").save(&elsewhere).unwrap();
        std::fs::rename(KakaoConfig::path(&elsewhere), &target).unwrap();
        let original = std::fs::read(&target).unwrap();
        symlink(&target, KakaoConfig::path(&dir)).unwrap();
        assert_eq!(run(&home.0, "en", input).0, 1);
        assert_eq!(std::fs::read(&target).unwrap(), original);
    }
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
    assert_eq!(answer.texts(), ["Something went wrong; please try again."]);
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
        assert_eq!(w.say("pending-user", "/pair ABC234", None).await.texts(), ["Something went wrong; please try again."]);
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

#[test]
fn scratch_folders_are_exclusive_private_and_never_predictable() {
    let planted = std::env::temp_dir().join(format!("ragon-chat-kakao-{}-0", std::process::id()));
    let _ = std::fs::remove_dir_all(&planted);
    std::fs::create_dir(&planted).unwrap();
    std::fs::write(planted.join("keep"), "x").unwrap();
    let (a, b) = (scratch(), scratch());
    assert_ne!(a.1, b.1, "two scratch folders never share a path");
    assert_ne!(a.1, planted, "the folder is not the old predictable name");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&a.1).unwrap().permissions().mode() & 0o777, 0o700);
    }
    drop((a, b));
    assert!(planted.join("keep").exists(), "a planted folder is never deleted");
    std::fs::remove_dir_all(&planted).unwrap();
}

#[tokio::test]
async fn a_full_hub_queue_refuses_a_downloaded_image_and_queues_nothing() {
    let mut w = world().await;
    let user = KakaoConfig::load(&w.dir).unwrap().users.into_iter().next().unwrap();
    // The stand-in hub deliberately does not read: the queue fills to its bound.
    for n in 0..kakao::INBOUND_CAPACITY {
        w.say(&user, &format!("turn {n}"), None).await;
    }
    let (url, path) = w.callback_url();
    w.send_image(&user, "image", &w.cdn_url("png"), Some(&url)).await;
    until("the refusal line", || w.callbacks.count(&path) == 1).await;
    let text = w.callbacks.body(&path).unwrap()["template"]["outputs"][0]["simpleText"]["text"].as_str().unwrap().to_string();
    assert_eq!(text, "Something went wrong; please try again.", "one fixed failure line");
    assert_eq!(w.fetched(), ["png"], "the image was downloaded, so the refusal came from the full queue");
    let mut forwarded = 0;
    while let Some(item) = w.forwarded() {
        assert!(!matches!(item, Inbound::Media { .. }), "no image reached a full hub");
        forwarded += 1;
    }
    assert_eq!(forwarded, kakao::INBOUND_CAPACITY, "the queue never grew past its bound");
}
