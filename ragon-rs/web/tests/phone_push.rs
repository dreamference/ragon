//! Notifications of the phone page for sessions on this node and on linked hosts, and the tap that
//! opens them (src/phone_push.rs, src/phone_hosts.rs). Nothing here leaves loopback: the accounts
//! service, the gate, the hosts' app-servers and the push service are stand-ins. The gate's stand-in
//! attaches to any host it is asked for, so what refuses a wrong one is this node's own check.
#![cfg(unix)]

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use aws_lc_rs::aead;
use aws_lc_rs::agreement;
use aws_lc_rs::hmac;
use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::extract::ws::Message as GateMessage;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::HeaderMap;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::any;
use axum::routing::get;
use futures::SinkExt;
use futures::StreamExt;
use ragon_web_server::auth;
use ragon_web_server::phone;
use ragon_web_server::phone_push::PushRequest;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use ragon_web_server::tls;
use serde_json::Value;
use serde_json::json;
use tokio::sync::broadcast;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt;

mod own_primary;

/// The node's own sign-in, and the sign-in cookie of the browser.
const NODE_TOKEN: &str = "h.eyJodHRwczovL3JhZ29uLmRldi9hdXRoIjp7InNpZCI6MX19.node";
const BROWSER: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// One app-server, this node's or a host's: what it was asked, and a way to say something.
#[derive(Clone)]
struct App {
    seen: Arc<Mutex<Vec<Value>>>,
    says: broadcast::Sender<Value>,
}

impl App {
    fn new() -> App {
        App { seen: Arc::default(), says: broadcast::channel(64).0 }
    }
    /// The answer to one message; the thread's name says what is special about it.
    fn hear(&self, message: Value) -> Option<Value> {
        let thread = message.pointer("/params/threadId").and_then(Value::as_str).unwrap_or_default().to_string();
        let result = match message["method"].as_str() {
            Some("thread/loaded/list") => json!({ "data": ["running"] }),
            Some("thread/read") => json!({ "thread": {
                "id": thread, "ephemeral": false, "preview": "SECRET TEXT", "cwd": "/SECRET/project", "parentThreadId": (thread == "child").then_some("t1"),
                "status": { "type": "active", "activeFlags": [] },
            } }),
            Some("thread/resume") if thread == "long" => long_session(&message["params"]),
            Some("thread/turns/list") if thread == "long" => {
                let said = |kind: &str| json!({ "type": kind, "id": kind, "text": "é".repeat(1 << 20), "content": [{ "type": "text", "text": "é".repeat(1 << 20) }] });
                json!({ "data": [{ "id": "u0", "items": [said("userMessage"), said("agentMessage")] }], "nextCursor": "c1" })
            }
            Some("thread/turns/list") => json!({ "data": [{
                "id": format!("turn-of-{thread}"),
                "status": match thread.as_str() { "stopped" => "interrupted", "again" => "inProgress", _ => "completed" },
            }] }),
            _ => json!({}),
        };
        let answer = message.get("id").filter(|_| message.get("method").is_some()).map(|id| json!({ "id": id, "result": result }));
        self.seen.lock().unwrap().push(message);
        answer
    }
    fn status(&self, thread: &str, kind: &str, flags: &[&str]) {
        let _ = self.says.send(json!({ "method": "thread/status/changed", "params": { "threadId": thread, "status": { "type": kind, "activeFlags": flags } } }));
    }
    fn asks_approval(&self, thread: &str) {
        self.status(thread, "active", &["waitingOnApproval"]);
    }
    fn methods(&self) -> Vec<String> {
        self.seen.lock().unwrap().iter().filter_map(|m| m["method"].as_str().map(str::to_string)).collect()
    }
    async fn heard(&self, method: &str, thread: Option<&str>) {
        until(&format!("{method} {thread:?}"), || {
            self.seen.lock().unwrap().iter().any(|m| m["method"] == method && thread.is_none_or(|thread| m["params"]["threadId"] == thread))
        }).await;
    }
}

/// A session as the app-server answers `thread/resume` for it: its newest turn alone is more than the
/// page takes in one message, and every older one is as large.
fn long_session(params: &Value) -> Value {
    let output = "x".repeat(2 << 20);
    let turn = |id: &str| json!({ "id": id, "status": "inProgress", "items": [
        { "type": "commandExecution", "id": "c1", "status": "completed", "command": "make", "aggregatedOutput": output },
        { "type": "fileChange", "id": "f1", "status": "inProgress", "changes": [{ "path": "a.ts", "kind": { "type": "add" }, "diff": output }] },
    ] });
    let page = params["initialTurnsPage"].is_object().then(|| json!({ "data": [turn("u1")], "nextCursor": "c1", "backwardsCursor": null }));
    let turns = if params["excludeTurns"] == true { vec![] } else { vec![turn("u0"), turn("u1")] };
    json!({ "thread": { "id": "long", "preview": output, "cwd": "/work", "turns": turns }, "initialTurnsPage": page })
}

async fn until(what: &str, met: impl Fn() -> bool) {
    for _ in 0..1000 {
        if met() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never: {what}");
}

/// What the stand-ins say now.
struct World {
    /// The hosts of the account the gate lists as linked, and those it was asked to attach to.
    linked: Mutex<Vec<&'static str>>,
    attached: Mutex<Vec<String>>,
    host: App,
    /// The browser sign-ins the accounts service knows; None: it does not answer.
    browsers: Mutex<Option<HashSet<String>>>,
    push_status: Mutex<Result<u16, &'static str>>,
    /// How often the gate was asked for the hosts, and the accounts service for a browser's sign-in.
    asked_hosts: AtomicUsize,
    asked_browsers: AtomicUsize,
    /// The next such question waits until the sender is used or gone; the gate's answer is then a 404.
    held_hosts: Mutex<Option<oneshot::Receiver<()>>>,
    held_browsers: Mutex<Option<oneshot::Receiver<()>>>,
    /// The gate lists its hosts and reaches none.
    unreachable: AtomicBool,
}

fn signed(headers: &HeaderMap, token: &str) -> bool {
    headers.get(header::AUTHORIZATION).is_some_and(|value| value.to_str().unwrap() == format!("Bearer {token}"))
}

async fn accounts(State(world): State<Arc<World>>, request: Request<Body>) -> Response {
    if request.uri().path() != "/oauth/browser/session" {
        return if signed(request.headers(), NODE_TOKEN) {
            Json(json!({ "username": "ada", "user_id": "u1", "role": "user" })).into_response()
        } else {
            StatusCode::UNAUTHORIZED.into_response()
        };
    }
    world.asked_browsers.fetch_add(1, Ordering::SeqCst);
    let held = world.held_browsers.lock().unwrap().take();
    if let Some(held) = held {
        let _ = held.await;
    }
    match &*world.browsers.lock().unwrap() {
        None => StatusCode::BAD_GATEWAY.into_response(),
        Some(known) if known.iter().any(|cookie| signed(request.headers(), cookie)) => Json(json!({ "user_id": "u1" })).into_response(),
        Some(_) => StatusCode::UNAUTHORIZED.into_response(),
    }
}

async fn hosts(State(world): State<Arc<World>>, headers: HeaderMap) -> Response {
    if !signed(&headers, NODE_TOKEN) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    world.asked_hosts.fetch_add(1, Ordering::SeqCst);
    let held = world.held_hosts.lock().unwrap().take();
    if let Some(held) = held {
        let _ = held.await;
        return (StatusCode::NOT_FOUND, Json(json!({ "detail": "Not Found" }))).into_response();
    }
    let hosts: Vec<Value> = world.linked.lock().unwrap().iter()
        .map(|id| json!({ "server_id": id, "name": "SECRET NAME", "linked": true, "paired": false, "device_only": false })).collect();
    Json(json!({ "hosts": hosts })).into_response()
}

/// An attach to a host: any host, as the gate does for an administrator.
async fn attach(State(world): State<Arc<World>>, headers: HeaderMap, upgrade: WebSocketUpgrade) -> Response {
    if !signed(&headers, NODE_TOKEN) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    world.attached.lock().unwrap().push(headers["ragon-watch"].to_str().unwrap().to_string());
    if world.unreachable.load(Ordering::SeqCst) {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let app = world.host.clone();
    let mut says = app.says.subscribe();
    upgrade.on_upgrade(async move |mut socket| {
        loop {
            let out = tokio::select! {
                // Nothing to say: the connection ends.
                said = says.recv() => match said {
                    Ok(Value::Null) => return,
                    said => said.ok(),
                },
                got = socket.recv() => match got {
                    Some(Ok(GateMessage::Text(text))) => app.hear(serde_json::from_str(text.as_str()).unwrap()),
                    _ => return,
                },
            };
            if let Some(out) = out && socket.send(GateMessage::Text(out.to_string().into())).await.is_err() {
                return;
            }
        }
    })
}

/// A listener on this machine whose connections carry packets as small as a network's. In a loopback
/// packet, up to 64 KiB, Linux at times waits 200 ms for room in the reader's window: 2 MiB then take 13 s.
async fn loopback() -> tokio::net::TcpListener {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let size: libc::c_int = 1460;
        // SAFETY: the descriptor is the listener's own, and `size` outlives the call that reads it.
        let set = unsafe { libc::setsockopt(listener.as_raw_fd(), libc::IPPROTO_TCP, libc::TCP_MAXSEG, (&raw const size).cast(), size_of::<libc::c_int>() as libc::socklen_t) };
        assert_eq!(set, 0, "{}", std::io::Error::last_os_error());
    }
    listener
}

async fn stand_in(router: Router) -> String {
    let listener = loopback().await;
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    address
}

/// [`stand_in`] with the certificate of the machine at `dir`, as the gate has it.
async fn stand_in_gate(dir: &std::path::Path, router: Router) -> String {
    let listener = loopback().await;
    let address = listener.local_addr().unwrap().to_string();
    let config = tls::load(&dir.join(tls::TLS_DIR)).unwrap().unwrap();
    let listener = tls::SniffingListener::new(listener, config).unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    address
}

/// This node, served, with its stand-ins; `sent` is what reached the push service.
struct Node {
    dir: PathBuf,
    port: u16,
    world: Arc<World>,
    local: App,
    server: Arc<Server>,
    sent: mpsc::UnboundedReceiver<PushRequest>,
    key: agreement::PrivateKey,
    _stop: tokio::sync::oneshot::Sender<()>,
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Node {
    async fn start() -> Node {
        let dir = std::env::temp_dir().join(format!("lw-push-{}", auth::random_hex(8)));
        std::fs::create_dir_all(dir.join("home")).unwrap();
        own_primary::sign_in(&dir, &dir.join("home"), "u1", NODE_TOKEN);
        let world = Arc::new(World {
            linked: Mutex::new(vec!["h1"]),
            attached: Mutex::default(),
            host: App::new(),
            browsers: Mutex::new(Some(HashSet::from([BROWSER.to_string()]))),
            push_status: Mutex::new(Ok(201)),
            asked_hosts: AtomicUsize::new(0),
            asked_browsers: AtomicUsize::new(0),
            held_hosts: Mutex::default(),
            held_browsers: Mutex::default(),
            unreachable: AtomicBool::new(false),
        });
        let accounts_addr = stand_in(Router::new().fallback(any(accounts)).with_state(world.clone())).await;
        let gate = stand_in_gate(&dir, Router::new().route("/ragon/v1/relay/hosts", get(hosts)).route("/", get(attach)).with_state(world.clone())).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let lan_names = vec!["home.example.org".to_string()];
        let config = Config { accounts_addr, accounts_url: Some(format!("http://{gate}")), lan_names, ..Config::for_test(&dir, dir.join("home"), port) };
        let local = App::new();
        let app_server = ragon_web_server::app_server::TestListener::bind(&config.socket).unwrap();
        let app = local.clone();
        tokio::spawn(async move {
            while let Ok(stream) = app_server.accept().await {
                let app = app.clone();
                let mut says = app.says.subscribe();
                tokio::spawn(async move {
                    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                    loop {
                        let out = tokio::select! {
                            said = says.recv() => said.ok(),
                            got = socket.next() => match got {
                                Some(Ok(Message::Text(text))) => app.hear(serde_json::from_str(text.as_str()).unwrap()),
                                _ => return,
                            },
                        };
                        if let Some(out) = out && socket.send(Message::text(out.to_string())).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        let server = Server::new(config).unwrap();
        own_primary::runs_on(&server, &dir);
        let (push, sent) = mpsc::unbounded_channel();
        let service = world.clone();
        server.push.set_transport(Arc::new(move |request| {
            // Read before the test hears of the message: it changes the status for the next one.
            let status = *service.push_status.lock().unwrap();
            let _ = push.send(request);
            Box::pin(async move { status.map_err(str::to_string) })
        }));
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(server::serve(server.clone(), vec![listener], async move {
            let _ = stopped.await;
        }));
        let node = Node { dir, port, world, local, server, sent, key: agreement::PrivateKey::generate(&agreement::ECDH_P256).unwrap(), _stop: stop };
        node.switch("true");
        phone::set_page(&node.server.config.state_dir, true).unwrap();
        node
    }

    /// A node a browser is subscribed on, listening to itself and to h1.
    async fn listening() -> Node {
        let node = Node::start().await;
        assert_eq!(node.call("POST", "", Some(node.subscription("https://fcm.googleapis.com/fcm/send/1"))).await.0, StatusCode::OK);
        node.world.host.heard("thread/read", Some("running")).await;
        node.local.heard("thread/read", Some("running")).await;
        node
    }

    /// [`Node::listening`], long after the switch: the listener looks every 30 s only. For a runtime of
    /// one thread, whose clock can be moved.
    async fn settled() -> Node {
        let node = Node::listening().await;
        node.pass(125).await;
        node
    }

    /// Moves the clock `seconds` on, and waits for the look at the hosts that is then due.
    async fn pass(&self, seconds: u64) {
        let before = self.world.asked_hosts.load(Ordering::SeqCst);
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(seconds)).await;
        tokio::time::resume();
        until("the gate is asked for the hosts", || self.world.asked_hosts.load(Ordering::SeqCst) > before).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    /// The next question for a browser's sign-in waits until the sender is gone.
    fn hold_sign_in_check(&self) -> oneshot::Sender<()> {
        let (release, held) = oneshot::channel();
        *self.world.held_browsers.lock().unwrap() = Some(held);
        release
    }

    /// Moves the clock to the next regular check of the sign-ins, and waits until it asks.
    async fn sign_in_check_falls_due(&self) {
        let before = self.world.asked_browsers.load(Ordering::SeqCst);
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(31)).await;
        tokio::time::resume();
        until("the sign-in is asked for", || self.world.asked_browsers.load(Ordering::SeqCst) > before).await;
    }

    /// A turn on h1 that starts `wait_s` from now and takes a second is told.
    async fn tells_a_turn_after(&mut self, wait_s: u64) {
        tokio::time::sleep(Duration::from_secs(wait_s)).await;
        let host = self.world.host.clone();
        host.status("t1", "active", &[]);
        tokio::time::sleep(Duration::from_secs(1)).await;
        host.status("t1", "idle", &[]);
        assert_eq!(self.pushed().await, json!({ "v": 1, "host": "h1", "thread": "t1", "kind": "turn", "turn": "turn-of-t1" }));
    }

    /// Ends the connection to h1.
    fn loses_h1(&self) {
        self.world.host.seen.lock().unwrap().clear();
        self.world.host.says.send(Value::Null).unwrap();
    }

    async fn listens_to_h1_again(&self) {
        tokio::time::timeout(Duration::from_secs(8), self.world.host.heard("thread/read", Some("running")))
            .await
            .expect("the linked host should be listening again while the lookup is held");
    }

    fn switch(&self, value: &str) {
        std::fs::write(self.server.config.codex_home.join("config.toml"), format!("[features]\nremote_sessions = {value}\n")).unwrap();
    }

    fn subscription(&self, endpoint: &str) -> Value {
        json!({ "endpoint": endpoint, "keys": { "p256dh": base64url(self.key.compute_public_key().unwrap().as_ref()), "auth": base64url(&[7; 16]) } })
    }

    async fn call(&self, method: &str, query: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.call_as(method, query, body, &format!("ragon_browser_device={BROWSER}"), false).await
    }

    async fn call_as(&self, method: &str, query: &str, body: Option<Value>, cookie: &str, internet: bool) -> (StatusCode, Value) {
        let host = format!("{}:{}", if internet { "home.example.org" } else { "127.0.0.1" }, self.port);
        let mut request = Request::builder().method(method).uri(format!("/api/phone/push{query}"))
            .header(header::HOST, &host).header(header::ORIGIN, format!("http://{host}")).header(header::COOKIE, cookie);
        if internet {
            request = request.header("x-forwarded-for", "203.0.113.9");
        }
        let request = request.body(body.map_or_else(Body::empty, |body| Body::from(body.to_string()))).unwrap();
        let response = server::router(self.server.clone()).oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap_or_default())
    }

    /// The next message at the push service, as the browser reads it.
    async fn pushed(&mut self) -> Value {
        let request = tokio::time::timeout(Duration::from_secs(10), self.sent.recv()).await.expect("no push").unwrap();
        let clear = open(&self.key, &request.body);
        assert!(!clear.contains("SECRET"), "ids only: {clear}");
        serde_json::from_str(&clear).unwrap()
    }

    /// That what was just said on `app` about `thread` reaches nobody.
    async fn silent(&mut self, app: &App, thread: &str, why: &str) {
        app.heard("thread/read", Some(thread)).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(self.sent.try_recv().is_err(), "{why}");
    }

    async fn page(&self) -> Page {
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        let mut upgrade = format!("ws://127.0.0.1:{}/ws", self.port).into_client_request().unwrap();
        upgrade.headers_mut().insert(header::ORIGIN, format!("http://127.0.0.1:{}", self.port).parse().unwrap());
        upgrade.headers_mut().insert(header::COOKIE, format!("ragon_browser_device={BROWSER}").parse().unwrap());
        Page { socket: tokio_tungstenite::client_async(upgrade, tcp).await.unwrap().0, calls: 0, early: Vec::new() }
    }
}

struct Page {
    socket: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    calls: u64,
    /// Frames that came while another one was waited for: a host may answer before `work/send` does.
    early: Vec<Value>,
}

impl Page {
    async fn call(&mut self, message: Value) -> Value {
        self.calls += 1;
        self.socket.send(Message::text(json!({ "call": self.calls, "message": message }).to_string())).await.unwrap();
        let call = self.calls;
        self.frame(|frame| frame["answer"] == call).await
    }
    async fn frame(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        if let Some(at) = self.early.iter().position(&wanted) {
            return self.early.remove(at);
        }
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(10), self.socket.next()).await.unwrap().unwrap().unwrap();
            if let Message::Text(text) = frame {
                let value = serde_json::from_str::<Value>(text.as_str()).unwrap();
                if wanted(&value) {
                    return value;
                }
                self.early.push(value);
            }
        }
    }
    async fn work(&mut self, message: Value) -> Value {
        self.call(json!({ "type": "work/send", "message": message })).await
    }
}

fn base64url(bytes: &[u8]) -> String {
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let bits: String = bytes.iter().map(|byte| format!("{byte:08b}")).collect();
    bits.as_bytes().chunks(6).map(|six| LETTERS[usize::from_str_radix(&format!("{:0<6}", std::str::from_utf8(six).unwrap()), 2).unwrap()] as char).collect()
}

/// Decrypts a message as the browser does (RFC 8291).
fn open(key: &agreement::PrivateKey, body: &[u8]) -> String {
    let mac = |key: &[u8], parts: &[&[u8]]| hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), &parts.concat()).as_ref().to_vec();
    let (salt, sender, sealed) = (&body[..16], &body[21..86], &body[86..]);
    let mine = key.compute_public_key().unwrap();
    let extracted = agreement::agree(key, agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, sender), (), |shared| Ok(mac(&[7; 16], &[shared]))).unwrap();
    let prk = mac(salt, &[&mac(&extracted, &[b"WebPush: info\0", mine.as_ref(), sender, &[1]])]);
    let nonce = mac(&prk, &[b"Content-Encoding: nonce\0\x01"]);
    let content = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_128_GCM, &mac(&prk, &[b"Content-Encoding: aes128gcm\0\x01"])[..16]).unwrap());
    let mut clear = sealed.to_vec();
    let clear = content.open_in_place(aead::Nonce::try_assume_unique_for_key(&nonce[..12]).unwrap(), aead::Aad::empty(), &mut clear).unwrap();
    String::from_utf8(clear.strip_suffix(&[2]).unwrap().to_vec()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_event_on_a_linked_host_is_pushed_with_its_host_and_its_thread() {
    let mut node = Node::listening().await;
    let (host, local) = (node.world.host.clone(), node.local.clone());
    host.asks_approval("t1");
    assert_eq!(node.pushed().await, json!({ "v": 1, "host": "h1", "thread": "t1", "kind": "approval" }));
    host.status("t1", "active", &[]);
    host.status("t1", "idle", &[]);
    assert_eq!(node.pushed().await, json!({ "v": 1, "host": "h1", "thread": "t1", "kind": "turn", "turn": "turn-of-t1" }), "the page tells two turns apart by the id");
    // A turn that ran before the node listened.
    host.status("running", "idle", &[]);
    assert_eq!(node.pushed().await, json!({ "v": 1, "host": "h1", "thread": "running", "kind": "turn", "turn": "turn-of-running" }));
    // The newest turn is already the next one: it is not the one that ended.
    host.status("again", "active", &[]);
    host.status("again", "idle", &[]);
    assert_eq!(node.pushed().await, json!({ "v": 1, "host": "h1", "thread": "again", "kind": "turn" }));
    local.asks_approval("t1");
    assert_eq!(node.pushed().await, json!({ "v": 1, "host": null, "thread": "t1", "kind": "approval" }));
    // A sub-agent's thread, and a turn the person stopped.
    host.asks_approval("child");
    node.silent(&host, "child", "a sub-agent's thread").await;
    host.status("stopped", "active", &[]);
    host.status("stopped", "idle", &[]);
    host.heard("thread/turns/list", Some("stopped")).await;
    node.silent(&host, "stopped", "an interrupted turn").await;
    assert_eq!(*node.world.attached.lock().unwrap(), ["h1"], "one connection, to the account's host");
    assert!(!host.methods().iter().any(|method| method == "thread/resume"), "the listener follows no thread");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_existing_subscription_can_receive_a_push_after_delivery_failure() {
    let mut node = Node::listening().await;
    let host = node.world.host.clone();
    for failed in [Ok(403), Ok(503), Err("fixture connection refused")] {
        *node.world.push_status.lock().unwrap() = failed;
        host.status("t1", "active", &["waitingOnApproval"]);
        assert_eq!(node.pushed().await["kind"], "approval");
        *node.world.push_status.lock().unwrap() = Ok(201);
        host.status("t1", "active", &[]);
        host.status("t1", "idle", &[]);
        assert_eq!(node.pushed().await["kind"], "turn");
    }
}

#[test]
// P05: refused or failed deliveries emit no diagnostic.
#[ignore = "bug #7146"]
fn refused_pushes_report_content_free_diagnostics() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "an_existing_subscription_can_receive_a_push_after_delivery_failure", "--nocapture"])
        .output().unwrap();
    assert!(output.status.success(), "delivery fixture failed: {}", String::from_utf8_lossy(&output.stdout));
    let diagnostics = String::from_utf8(output.stderr).unwrap();
    let push = diagnostics.lines().filter(|line| line.to_ascii_lowercase().contains("push")).collect::<Vec<_>>().join("\n");
    assert!(push.contains("403") && push.contains("503") && push.to_ascii_lowercase().contains("transport"),
        "bug #7146 P05: push failures should name status codes and transport failures");
    assert!(!push.contains("fcm/send/1"), "push diagnostics must omit the subscription path");
}

/// Each reason not to notify, taken alone after a message that did arrive.
#[tokio::test(flavor = "multi_thread")]
async fn every_refusal_stops_the_next_message() {
    type Change = fn(&Node);
    let changes: [(&str, Change); 5] = [
        ("remote_sessions is off", |node| node.switch("false")),
        ("the page is off", |node| phone::set_page(&node.server.config.state_dir, false).unwrap()),
        ("the browser was signed out", |node| node.world.browsers.lock().unwrap().as_mut().unwrap().clear()),
        ("the sign-in cannot be checked", |node| *node.world.browsers.lock().unwrap() = None),
        ("the host is not linked to the account any more", |node| node.world.linked.lock().unwrap().clear()),
    ];
    let runs = changes.into_iter().map(|(why, change)| async move {
        let mut node = Node::listening().await;
        let host = node.world.host.clone();
        host.asks_approval("before");
        assert_eq!(node.pushed().await["thread"], "before", "{why}");
        change(&node);
        host.asks_approval("after");
        node.silent(&host, "after", why).await;
    });
    futures::future::join_all(runs).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_that_did_not_ask_or_asked_to_stop_gets_nothing() {
    let mut node = Node::start().await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(node.world.attached.lock().unwrap().is_empty() && node.local.methods().is_empty(), "nobody asked: nothing is even listened to");
    assert_eq!(node.call("POST", "", Some(node.subscription("https://fcm.googleapis.com/fcm/send/1"))).await.0, StatusCode::OK);
    let host = node.world.host.clone();
    host.heard("thread/read", Some("running")).await;
    host.asks_approval("t1");
    node.pushed().await;
    // Its push service ended the subscription: the next message is the last one tried.
    *node.world.push_status.lock().unwrap() = Ok(410);
    host.asks_approval("t2");
    node.pushed().await;
    host.asks_approval("t3");
    node.silent(&host, "t3", "the push service ended the subscription").await;
    *node.world.push_status.lock().unwrap() = Ok(201);
    assert_eq!(node.call("POST", "", Some(node.subscription("https://fcm.googleapis.com/fcm/send/2"))).await.0, StatusCode::OK);
    host.asks_approval("t4");
    assert_eq!(node.pushed().await["thread"], "t4");
    assert_eq!(node.call("DELETE", "", None).await.0, StatusCode::OK);
    host.asks_approval("t5");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(node.sent.try_recv().is_err(), "switched off in the browser");
}

/// Remote sessions switched off and on again while a browser is subscribed: a turn that then starts and
/// ends is told, also when the gate names the linked hosts only some seconds after the switch.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_soon_after_switching_on_again_is_pushed() {
    let runs = [(3, 0), (12, 0), (12, 8)].map(|(turn_s, gate_s)| async move {
        let mut node = Node::listening().await;
        let host = node.world.host.clone();
        node.switch("false");
        for _ in 0..400 {
            if host.says.receiver_count() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(host.says.receiver_count(), 0, "switched off, it still listens");
        node.world.linked.lock().unwrap().clear();
        node.switch("true");
        tokio::time::sleep(Duration::from_secs(gate_s)).await;
        node.world.linked.lock().unwrap().push("h1");
        tokio::time::sleep(Duration::from_secs(turn_s - gate_s)).await;
        host.status("t1", "active", &[]);
        tokio::time::sleep(Duration::from_secs(1)).await;
        host.status("t1", "idle", &[]);
        println!("a turn {turn_s} s after the switch, the gate after {gate_s} s");
        assert_eq!(node.pushed().await, json!({ "v": 1, "host": "h1", "thread": "t1", "kind": "turn", "turn": "turn-of-t1" }));
    });
    futures::future::join_all(runs).await;
}

/// The gate was asked while the switch was on and answers from while it was off (a 404), after it is on
/// again. With no time between off and on, the listener cannot have seen the switch off.
async fn a_late_no_from_the_gate(off_s: u64) {
    let mut node = Node::settled().await;
    let (release, held) = oneshot::channel();
    *node.world.held_hosts.lock().unwrap() = Some(held);
    node.pass(31).await;
    node.switch("false");
    tokio::time::sleep(Duration::from_secs(off_s)).await;
    node.switch("true");
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(release);
    node.tells_a_turn_after(12).await;
}

#[tokio::test]
async fn a_late_no_from_the_gate_after_an_unseen_switch_off_loses_no_turn() {
    a_late_no_from_the_gate(0).await;
}

#[tokio::test]
async fn a_late_no_from_the_gate_after_a_seen_switch_off_loses_no_turn() {
    a_late_no_from_the_gate(3).await;
}

/// Switched off while the gate, or the accounts service, takes its time: the listening stops at once.
#[tokio::test]
async fn switching_off_is_seen_while_an_answer_is_awaited() {
    for which in ["gate", "accounts"] {
        let node = Node::settled().await;
        let (_release, held) = oneshot::channel();
        let (slot, asked) = match which {
            "gate" => (&node.world.held_hosts, &node.world.asked_hosts),
            _ => (&node.world.held_browsers, &node.world.asked_browsers),
        };
        *slot.lock().unwrap() = Some(held);
        let before = asked.load(Ordering::SeqCst);
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(31)).await;
        tokio::time::resume();
        until(which, || asked.load(Ordering::SeqCst) > before).await;
        node.switch("false");
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(node.world.host.says.receiver_count(), 0, "{which}: switched off, it still listens");
    }
}

/// A connection to a linked host that ends long after the switch is made again within seconds.
#[tokio::test]
async fn a_listener_that_ends_is_replaced_soon() {
    let mut node = Node::settled().await;
    node.world.host.says.send(Value::Null).unwrap();
    node.tells_a_turn_after(6).await;
    assert_eq!(node.world.attached.lock().unwrap().len(), 2);
}

/// A pending host lookup must not delay replacing a listener whose connection ended.
#[tokio::test]
async fn a_listener_that_ends_during_a_slow_host_lookup_is_replaced_soon() {
    let mut node = Node::settled().await;
    let (release, held) = oneshot::channel();
    *node.world.held_hosts.lock().unwrap() = Some(held);
    node.pass(31).await;

    let host = node.world.host.clone();
    host.seen.lock().unwrap().clear();
    host.says.send(Value::Null).unwrap();
    tokio::time::timeout(Duration::from_secs(5), host.heard("thread/read", Some("running")))
        .await
        .expect("the linked host should be listening again while the lookup is held");
    node.tells_a_turn_after(0).await;
    release.send(()).expect("the original lookup should still be held");
}

/// The connection ends during the quick looks, just before a look that is then slow.
#[tokio::test]
async fn a_listener_that_ends_before_a_slow_host_lookup_is_replaced_soon() {
    let node = Node::listening().await;
    let before = node.world.asked_hosts.load(Ordering::SeqCst);
    until("a look", || node.world.asked_hosts.load(Ordering::SeqCst) > before).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (release, held) = oneshot::channel();
    *node.world.held_hosts.lock().unwrap() = Some(held);
    node.loses_h1();
    node.listens_to_h1_again().await;
    release.send(()).expect("the lookup should still be held");
}

/// The connection ends between two regular looks, and a browser that subscribes brings on a slow one.
#[tokio::test]
async fn a_listener_that_ends_before_a_browser_subscribes_is_replaced_soon() {
    let node = Node::settled().await;
    let (release, held) = oneshot::channel();
    *node.world.held_hosts.lock().unwrap() = Some(held);
    node.loses_h1();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let before = node.world.asked_hosts.load(Ordering::SeqCst);
    assert_eq!(node.call("POST", "", Some(node.subscription("https://fcm.googleapis.com/fcm/send/1"))).await.0, StatusCode::OK);
    until("the look", || node.world.asked_hosts.load(Ordering::SeqCst) > before).await;
    node.listens_to_h1_again().await;
    release.send(()).expect("the lookup should still be held");
}

/// The connection ends early in the wait for the next regular look, and nothing but that loss brings on
/// a look, which is slow. The first question for the hosts is that look's; the new connection asks its own.
#[tokio::test]
async fn a_listener_that_ends_between_regular_looks_is_replaced_during_a_slow_one() {
    let mut node = Node::settled().await;
    let before = node.world.asked_hosts.load(Ordering::SeqCst);
    let (release, held) = oneshot::channel();
    *node.world.held_hosts.lock().unwrap() = Some(held);
    node.loses_h1();
    node.listens_to_h1_again().await;
    assert!(node.world.held_hosts.lock().unwrap().is_none(), "no lookup was held");
    assert_eq!(node.world.asked_hosts.load(Ordering::SeqCst), before + 2, "the lookup and the new connection's own check");
    node.tells_a_turn_after(0).await;
    release.send(()).expect("the lookup should still be held");
}

/// Switched off until the listener has stopped, and on again while the accounts service, asked for the
/// browser's sign-in, does not answer: a turn on the linked host is told meanwhile.
#[tokio::test]
async fn a_slow_sign_in_check_after_switching_on_loses_no_turn() {
    let mut node = Node::listening().await;
    node.switch("false");
    until("switched off, it stops listening", || node.world.host.says.receiver_count() == 0).await;
    let _release = node.hold_sign_in_check();
    let before = node.world.asked_browsers.load(Ordering::SeqCst);
    node.switch("true");
    until("the sign-in is asked for", || node.world.asked_browsers.load(Ordering::SeqCst) > before).await;
    node.tells_a_turn_after(12).await;
}

/// The connection to the linked host ends while the accounts service does not answer.
#[tokio::test]
async fn a_listener_that_ends_during_a_slow_sign_in_check_is_replaced_soon() {
    let mut node = Node::settled().await;
    let _release = node.hold_sign_in_check();
    node.sign_in_check_falls_due().await;
    node.world.host.says.send(Value::Null).unwrap();
    node.tells_a_turn_after(6).await;
}

/// A check that is still waited for when it is switched off and on is not joined by a second one; the
/// next one comes when it is over.
#[tokio::test]
async fn the_sign_ins_are_checked_once_at_a_time() {
    let node = Node::settled().await;
    let release = node.hold_sign_in_check();
    node.sign_in_check_falls_due().await;
    let asked = || node.world.asked_browsers.load(Ordering::SeqCst);
    let before = asked();
    node.switch("false");
    until("switched off, it stops listening", || node.world.host.says.receiver_count() == 0).await;
    node.switch("true");
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(asked(), before, "a second check beside the one that is waited for");
    drop(release);
    until("the check after the switch", || asked() > before).await;
}

/// A browser that was signed out is forgotten by the regular check alone, with no message to send: then
/// nobody asks, and the listening stops.
#[tokio::test]
async fn a_signed_out_browser_ends_the_listening() {
    let node = Node::settled().await;
    node.world.browsers.lock().unwrap().as_mut().unwrap().clear();
    node.sign_in_check_falls_due().await;
    until("it stops listening", || node.world.host.says.receiver_count() == 0).await;
    let attached = node.world.attached.lock().unwrap().len();
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(node.world.attached.lock().unwrap().len(), attached, "it listens again");
}

/// A host the gate lists and cannot reach is tried at the slow pace once the switch is long past.
#[tokio::test]
async fn a_host_that_cannot_be_reached_is_not_tried_over_and_over() {
    let node = Node::start().await;
    node.world.unreachable.store(true, Ordering::SeqCst);
    assert_eq!(node.call("POST", "", Some(node.subscription("https://fcm.googleapis.com/fcm/send/1"))).await.0, StatusCode::OK);
    until("the first try", || !node.world.attached.lock().unwrap().is_empty()).await;
    node.pass(125).await;
    let before = node.world.attached.lock().unwrap().len();
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert_eq!(node.world.attached.lock().unwrap().len(), before);
}

/// The quick looks after a switch ask the gate only; the browsers' sign-ins are asked for as before.
#[tokio::test]
async fn the_quick_looks_do_not_check_every_browser_again() {
    let node = Node::listening().await;
    let (hosts, browsers) = (node.world.asked_hosts.load(Ordering::SeqCst), node.world.asked_browsers.load(Ordering::SeqCst));
    tokio::time::sleep(Duration::from_secs(9)).await;
    let looks = node.world.asked_hosts.load(Ordering::SeqCst) - hosts;
    assert!((3..=5).contains(&looks), "{looks} looks in 9 s");
    assert_eq!(node.world.asked_browsers.load(Ordering::SeqCst), browsers, "in {looks} looks");
    node.pass(31).await;
    assert!(node.world.asked_browsers.load(Ordering::SeqCst) > browsers, "the sign-ins are still checked");
}

/// Run by the next test in a process of its own, where `/airgapped` is on.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "run by with_airgapped_on_nothing_leaves"]
async fn airgapped_child() {
    let mut node = Node::start().await;
    let refused = node.call("POST", "", Some(node.subscription("https://fcm.googleapis.com/fcm/send/1"))).await;
    println!("subscribed: {}", refused.0);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(node.world.attached.lock().unwrap().is_empty() && node.sent.try_recv().is_err());
}

#[test]
fn with_airgapped_on_nothing_leaves() {
    for (level, expected) in [("on", "subscribed: 403"), ("off", "subscribed: 200")] {
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "airgapped_child", "--ignored", "--nocapture"])
            .env(ragon_airgapped::ENV_VAR, level)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&run.stdout).into_owned();
        assert!(said.contains(expected), "{level}: {said}");
        assert_eq!(run.status.success(), level == "on", "{level}: {said}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_needs_the_persons_own_sign_in_near_the_node_and_a_known_push_service() {
    let node = Node::start().await;
    let good = || Some(node.subscription("https://fcm.googleapis.com/fcm/send/1"));
    let owner = format!("{}={}", auth::SESSION_COOKIE, node.server.mint_internal_session());
    assert_eq!(node.call_as("POST", "", good(), &owner, false).await.0, StatusCode::FORBIDDEN, "a program's session");
    assert_eq!(node.call_as("POST", "", good(), "", false).await.0, StatusCode::UNAUTHORIZED);
    let browser = format!("ragon_browser_device={BROWSER}");
    std::fs::write(node.server.config.state_dir.join(phone::INTERNET_MARKER), "").unwrap();
    assert_eq!(node.call_as("POST", "", good(), &browser, true).await.0, StatusCode::FORBIDDEN, "the internet route");
    for bad in ["https://127.0.0.1/x", "http://fcm.googleapis.com/x", "https://push.example.org/x"] {
        assert_eq!(node.call("POST", "", Some(node.subscription(bad))).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    let huge = json!({ "endpoint": "x".repeat(5000) });
    assert_eq!(node.call("POST", "", Some(huge)).await.0, StatusCode::PAYLOAD_TOO_LARGE);
    // What the page and the worker ask before they open or show a session.
    let (status, own) = node.call("GET", "", None).await;
    assert_eq!((status, &own["allowed"]), (StatusCode::OK, &json!(true)));
    assert_eq!(own["key"].as_str().unwrap().len(), 87, "a P-256 point");
    assert_eq!(node.call("GET", "?host=h1", None).await.1["allowed"], true);
    assert_eq!(node.call("GET", "?host=h2", None).await.1["allowed"], false);
    assert_eq!(node.call("GET", "", None).await.1["key"], own["key"], "one key");
    for off in ["false", "\"true\""] {
        node.switch(off);
        for (method, body) in [("GET", None), ("POST", good()), ("DELETE", None)] {
            assert_eq!(node.call(method, "", body).await.0, StatusCode::NOT_FOUND, "{method} {off}");
        }
    }
}

/// One case of the shared orders with request ids and items of its own.
fn order(index: usize, value: &Value) -> Value {
    let id = 100 + index * 2;
    let text = value.to_string().replace("\"f1\"", &format!("\"f-{index}\"")).replace("\"c1\"", &format!("\"c-{index}\""))
        .replace("\"id\":7,", &format!("\"id\":{id},")).replace("\"id\":8,", &format!("\"id\":{},", id + 1)).replace("\"requestId\":7,", &format!("\"requestId\":{id},")).replace("\"requestId\":7}", &format!("\"requestId\":{id}}}"));
    serde_json::from_str(&text).unwrap()
}

/// The page may not have heard the last messages yet; the connection to the linked computer has.
#[tokio::test(flavor = "multi_thread")]
async fn an_approval_reaches_a_linked_host_only_for_what_its_request_asks_now() {
    let node = Node::start().await;
    let host = node.world.host.clone();
    let mut page = node.page().await;
    assert!(page.call(json!({ "type": "work/start", "host": "h1" })).await.get("error").is_none());
    page.work(json!({ "id": 1, "method": "thread/resume", "params": { "threadId": "t1" } })).await;
    page.frame(|frame| frame["event"]["payload"]["id"] == 1).await;
    let vectors: Value = serde_json::from_str(include_str!("../vectors/approval-scope.json")).unwrap();
    let mut accepted = Vec::new();
    for (index, case) in vectors["orders"].as_array().unwrap().iter().enumerate() {
        let id = json!(100 + index * 2);
        let own = order(index, case);
        let accept = json!({ "id": id, "result": { "decision": "accept" }, "seen": own["seen"] });
        for part in ["before", "after"] {
            for message in own[part].as_array().unwrap() {
                host.says.send(message.clone()).unwrap();
            }
            let tag = format!("{part}-{index}");
            host.says.send(json!({ "method": "said", "params": { "tag": tag } })).unwrap();
            let over = std::cell::Cell::new(false);
            page.frame(|frame| {
                let payload = &frame["event"]["payload"];
                if payload["method"] == "serverRequest/resolved" && payload["params"]["requestId"] == id {
                    over.set(true);
                }
                payload["params"]["tag"] == tag.as_str()
            }).await;
            if part == "before" {
                assert!(page.work(json!({ "id": id, "result": { "decision": "accept" } })).await["error"].is_string(), "{}", case["name"]);
                if case["approve"] == false {
                    assert!(page.work(accept.clone()).await["error"].is_string(), "{}", case["name"]);
                }
            } else if case["waits"] == false {
                assert!(over.get(), "{}", case["name"]);
            }
        }
        assert!(page.work(json!({ "id": id, "result": { "decision": "accept" } })).await["error"].is_string(), "{}: afterwards, without what was shown", case["name"]);
        let answered = page.work(accept).await;
        assert_eq!(answered.get("error").is_none(), case["passes"] == true, "{}: {answered}", case["name"]);
        if case["passes"] == true {
            accepted.push(json!({ "id": id, "result": { "decision": "accept" } }));
        }
    }
    let answers = || host.seen.lock().unwrap().iter().filter(|m| m.get("result").is_some()).cloned().collect::<Vec<Value>>();
    until("the answers", || answers().len() >= accepted.len()).await;
    assert!(accepted.len() > 5);
    assert_eq!(answers(), accepted);
}

/// The tap: the page opened on the linked host reaches exactly that host's thread and answers there.
#[tokio::test(flavor = "multi_thread")]
async fn the_page_opens_the_thread_on_its_own_linked_host_and_on_no_other() {
    let node = Node::start().await;
    let host = node.world.host.clone();
    let mut page = node.page().await;
    let refused = page.call(json!({ "type": "work/start", "host": "h2" })).await;
    assert!(refused["error"].is_string(), "{refused}");
    assert!(node.world.attached.lock().unwrap().is_empty(), "the gate was never asked for another account's host");
    assert!(page.call(json!({ "type": "work/start", "host": "h1" })).await.get("error").is_none());
    assert_eq!(*node.world.attached.lock().unwrap(), ["h1"]);
    page.work(json!({ "id": 1, "method": "thread/resume", "params": { "threadId": "t1", "sandbox": "danger-full-access" } })).await;
    page.frame(|frame| frame["event"]["payload"]["id"] == 1).await;
    host.says.send(json!({ "id": 5, "method": "item/tool/call", "params": { "threadId": "t1" } })).unwrap();
    host.says.send(json!({ "id": "ap", "method": "item/commandExecution/requestApproval", "params": { "threadId": "t1", "command": "make" } })).unwrap();
    let shown = page.frame(|frame| frame["event"]["payload"]["method"].is_string()).await;
    assert_eq!(shown["event"]["payload"]["id"], "ap", "another client's request is not shown");
    assert!(page.work(json!({ "id": "other", "result": { "decision": "accept" } })).await["error"].is_string());
    assert!(page.work(json!({ "id": 2, "method": "config/read" })).await["error"].is_string());
    assert!(page.work(json!({ "id": "ap", "result": { "decision": "accept" } })).await["error"].is_string(), "it does not say what it showed");
    let seen = json!({ "method": "item/commandExecution/requestApproval", "params": { "threadId": "t1", "command": "make" }, "item": null });
    assert!(page.work(json!({ "id": "ap", "result": { "decision": "accept" }, "seen": seen })).await.get("error").is_none());
    until("the answer", || host.seen.lock().unwrap().iter().any(|m| m["result"]["decision"] == "accept")).await;
    assert_eq!(host.methods(), ["thread/resume"]);
    assert_eq!(host.seen.lock().unwrap()[0]["params"], json!({ "threadId": "t1", "excludeTurns": true, "initialTurnsPage": { "limit": 1, "sortDirection": "desc", "itemsView": "full" } }));
    assert!(node.local.methods().is_empty(), "nothing went to this node's own app-server");
    // A tab stays on its computer.
    assert!(page.call(json!({ "type": "work/start" })).await["error"].is_string());
    // Switched off while the page is open.
    node.switch("false");
    assert!(page.work(json!({ "id": 3, "method": "thread/list" })).await["error"].is_string());
    assert!(node.page().await.call(json!({ "type": "work/start", "host": "h1" })).await["error"].is_string());
}

/// A session with more history than the page takes in one message opens on this node and on a linked
/// host, with what the approval that waits is about; the relay itself still holds all of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_session_opens_with_what_its_approval_needs() {
    const PAGE_TAKES: usize = 1 << 20; // MAX_FRAME of phone.js
    let node = Node::start().await;
    for (start, app) in [(json!({ "type": "work/start" }), &node.local), (json!({ "type": "work/start", "host": "h1" }), &node.world.host)] {
        let mut page = node.page().await;
        assert!(page.call(start.clone()).await.get("error").is_none());
        let send = |id: u64, method: &str, params: Value| json!({ "type": "work/send", "bounded": true, "message": { "id": id, "method": method, "params": params } });
        let part = json!({ "threadId": "long", "excludeTurns": true, "initialTurnsPage": { "limit": 1, "sortDirection": "desc", "itemsView": "full" } });
        page.call(send(1, "thread/resume", part.clone())).await;
        let opened = page.frame(|frame| frame["event"]["payload"]["id"] == 1).await;
        assert!(opened.to_string().len() < PAGE_TAKES, "a long session opens");
        assert_eq!(app.seen.lock().unwrap().iter().find(|m| m["method"] == "thread/resume").unwrap()["params"], part, "{start}");
        let items = json!([
            { "type": "commandExecution", "id": "c1", "status": "completed", "command": "make" },
            { "type": "fileChange", "id": "f1", "status": "inProgress", "changes": [{ "path": "a.ts", "kind": { "type": "add" }, "diff": "" }] },
        ]);
        assert_eq!(opened["event"]["payload"]["result"], json!({ "thread": { "id": "long", "turns": [{ "id": "u1", "items": items }] } }), "{start}");
        // The change that waits can be approved for what the page shows of it; a step that is over cannot.
        for (id, method, item, shown, given) in [
            ("over", "item/commandExecution/requestApproval", "c1", json!({ "command": "make" }), false),
            ("asks", "item/fileChange/requestApproval", "f1", json!({ "changes": [{ "path": "a.ts", "kind": { "type": "add" } }] }), true),
        ] {
            let params = json!({ "threadId": "long", "turnId": "u1", "itemId": item });
            app.says.send(json!({ "id": id, "method": method, "params": params })).unwrap();
            page.frame(|frame| frame["event"]["payload"]["id"] == id).await;
            let answer = json!({ "id": id, "result": { "decision": "accept" }, "seen": { "method": method, "params": params, "item": shown } });
            assert_eq!(page.work(answer).await.get("error").is_none(), given, "{start} {id}");
        }
        // Older messages come cut to what the page takes.
        let list = json!({ "threadId": "long", "limit": 5, "sortDirection": "desc", "itemsView": "summary", "cursor": "c0" });
        page.call(send(2, "thread/turns/list", list.clone())).await;
        let older = page.frame(|frame| frame["event"]["payload"]["id"] == 2).await;
        assert!(older.to_string().len() < PAGE_TAKES);
        let result = &older["event"]["payload"]["result"];
        assert_eq!(result["nextCursor"], "c1");
        for (item, kind) in result["data"][0]["items"].as_array().unwrap().iter().zip(["userMessage", "agentMessage"]) {
            assert!(item["type"] == kind && item["cut"] == true && item["text"].as_str().unwrap().starts_with("éé"), "{start} {kind}");
        }
        assert_eq!(app.seen.lock().unwrap().iter().find(|m| m["method"] == "thread/turns/list").unwrap()["params"], list, "{start}");
    }
}

/// A live event of more than the page takes in one message reaches it cut, from this node and from a
/// linked host, and an approval about a large change can still be given.
#[tokio::test(flavor = "multi_thread")]
async fn a_large_live_event_reaches_the_phone_cut() {
    const PAGE_TAKES: usize = 1 << 20; // MAX_FRAME of phone.js
    let node = Node::start().await;
    let large = "x".repeat(2 << 20);
    let change = |diff: &str| json!([{ "path": "a.ts", "kind": { "type": "add" }, "diff": diff }]);
    let command = |output: Option<&str>| {
        let mut item = json!({ "type": "commandExecution", "id": "c1", "status": "completed", "command": "make" });
        output.into_iter().for_each(|output| item["aggregatedOutput"] = json!(output));
        item
    };
    let of = |fields: Value| {
        let mut params = json!({ "threadId": "t1", "turnId": "u1" });
        params.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        params
    };
    for (start, app) in [(json!({ "type": "work/start", "bounded": true }), &node.local), (json!({ "type": "work/start", "host": "h1" }), &node.world.host)] {
        let mut page = node.page().await;
        assert!(page.call(start.clone()).await.get("error").is_none());
        page.work(json!({ "id": 1, "method": "thread/resume", "params": { "threadId": "t1" } })).await;
        page.frame(|frame| frame["event"]["payload"]["id"] == 1).await;
        let file = |diff: &str| of(json!({ "item": { "type": "fileChange", "id": "f1", "status": "inProgress", "changes": change(diff) } }));
        let patched = |diff: &str| of(json!({ "itemId": "f1", "changes": change(diff) }));
        let turn = |output| json!({ "threadId": "t1", "turn": { "id": "u0", "status": "completed", "items": [command(output)] } });
        let mut cut = of(json!({}));
        for (method, said, heard) in [
            ("item/started", file(&large), file("")),
            ("item/fileChange/patchUpdated", patched(&large), patched("")),
            ("item/completed", of(json!({ "item": command(Some(&large)) })), of(json!({ "item": command(None) }))),
            ("turn/completed", turn(Some(&large)), turn(None)),
            ("turn/diff/updated", of(json!({ "diff": large })), Value::Null),
        ] {
            app.says.send(json!({ "method": method, "params": said })).unwrap();
            let frame = page.frame(|frame| frame["event"]["payload"]["method"] == method).await;
            assert!(frame.to_string().len() < PAGE_TAKES, "a large live event is cut: {start} {method}");
            let params = &frame["event"]["payload"]["params"];
            if heard.is_null() {
                cut["truncated"] = params["truncated"].clone();
                assert!(params["truncated"].is_number() && *params == cut, "{start} {method}");
            } else {
                assert_eq!(*params, heard, "{start} {method}");
            }
        }
        // The page shows the file that the change is about, as the relay read it.
        let method = "item/fileChange/requestApproval";
        let asks = of(json!({ "itemId": "f1" }));
        app.says.send(json!({ "id": "asks", "method": method, "params": asks })).unwrap();
        page.frame(|frame| frame["event"]["payload"]["id"] == "asks").await;
        let shown = json!({ "changes": [{ "path": "a.ts", "kind": { "type": "add" } }] });
        let answer = json!({ "id": "asks", "result": { "decision": "accept" }, "seen": { "method": method, "params": asks, "item": shown } });
        assert!(page.work(answer).await.get("error").is_none(), "{start}");
        // An approval that is itself too large says whose it is, and cannot be given for what was left out.
        let method = "item/commandExecution/requestApproval";
        app.says.send(json!({ "id": "huge", "method": method, "params": of(json!({ "itemId": "c2", "approvalId": "a2", "command": large })) })).unwrap();
        let asked = page.frame(|frame| frame["event"]["payload"]["id"] == "huge").await["event"]["payload"].take();
        let length = asked["params"]["truncated"].clone();
        assert!(length.is_number(), "{start}");
        assert_eq!(asked, json!({ "id": "huge", "method": method, "params": of(json!({ "itemId": "c2", "approvalId": "a2", "truncated": length })) }));
        let answer = json!({ "id": "huge", "result": { "decision": "accept" }, "seen": { "method": method, "params": asked["params"], "item": null } });
        assert!(page.work(answer).await["error"].is_string(), "{start}");
    }
    // A page that did not ask for it, the app in a browser, gets an event whole.
    let mut page = node.page().await;
    page.call(json!({ "type": "work/start" })).await;
    node.local.says.send(json!({ "method": "turn/diff/updated", "params": of(json!({ "diff": large })) })).unwrap();
    let frame = page.frame(|frame| frame["event"]["payload"]["method"] == "turn/diff/updated").await;
    assert_eq!(frame["event"]["payload"]["params"]["diff"], large);
}
