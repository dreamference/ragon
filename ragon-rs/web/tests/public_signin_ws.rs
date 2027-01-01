//! An internet session's WebSocket (PUBLIC_WEB PW-30, PW-31, §8; audit row 74, security round 3):
//! a `/ws` opened through the sign-in front (`public_signin::router` over `public::public_inner`
//! with `public_front::SessionAuth`, as the startup wiring serves it) is held to its session. It
//! closes when the session ends here (sign-out, an ended session in the list, the admin's end),
//! when a periodic check finds it barred (`deny`), ended at the primary or unconfirmed, and when
//! either lifetime passes, idle or not; a message after the end is never dispatched; a turn the tab
//! started is interrupted when the session ends; an account holds five sockets (the sixth closes
//! the oldest) and a message is at most 1 MiB. Stand-ins only: an accounts seam in memory, an
//! app-server on a Unix socket; no network, no certificate.

use std::net::IpAddr;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use axum::http::header;
use futures::SinkExt;
use futures::StreamExt;
use futures::future::BoxFuture;
use ragon_web_server::auth;
use ragon_web_server::public;
use ragon_web_server::public_front::SessionAuth;
use ragon_web_server::public_session;
use ragon_web_server::public_session::NewSession;
use ragon_web_server::public_session::Tokens;
use ragon_web_server::public_signin;
use ragon_web_server::public_signin::Accounts;
use ragon_web_server::public_signin::Grant;
use ragon_web_server::public_signin::PasswordChange;
use ragon_web_server::public_signin::Service;
use ragon_web_server::public_signin::Standing;
use ragon_web_server::public_signin::Upstream;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use serde_json::Value;
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt;

const NAME: &str = "node.example.org";
/// The id of the stand-in app-server's `thread/start` that starts a turn.
const TURN_OPENER: u64 = 70;
/// The id of its `thread/start` that starts the same turn beside two that the automation runner owns.
const HEARTBEAT_OPENER: u64 = 71;

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What the primary says, switched by the tests.
#[derive(Default)]
struct Primary {
    barred: bool,
    ended: bool,
    down: bool,
}

struct Stand(Mutex<Primary>);

impl Stand {
    fn set(&self, f: impl FnOnce(&mut Primary)) {
        f(&mut self.0.lock().unwrap());
    }
}

impl Accounts for Stand {
    fn standing(&self, _account: &str) -> Option<Standing> {
        Some(Standing { barred: self.0.lock().unwrap().barred, epoch: 0 })
    }
    fn grant<'a>(&'a self, _addr: IpAddr, _account: &'a str, _password: &'a str) -> BoxFuture<'a, Grant> {
        Box::pin(async { Grant::Denied })
    }
    fn dummy_grant<'a>(&'a self, _password: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
    fn change_password<'a>(&'a self, _addr: IpAddr, _account: &'a str, _old: &'a str, _new: &'a str) -> BoxFuture<'a, PasswordChange> {
        Box::pin(async { PasswordChange { changed: false, leftover: None } })
    }
    fn revoke<'a>(&'a self, _tokens: Tokens) -> BoxFuture<'a, bool> {
        Box::pin(async { true })
    }
    fn check<'a>(&'a self, _tokens: &'a Tokens) -> BoxFuture<'a, Upstream> {
        Box::pin(async move {
            let p = self.0.lock().unwrap();
            if p.down {
                Upstream::Unknown
            } else if p.ended {
                Upstream::Ended
            } else {
                Upstream::Alive
            }
        })
    }
}

struct Env {
    _dir: Scratch,
    svc: Arc<Service>,
    primary: Arc<Stand>,
    clock: Arc<AtomicU64>,
    codex_home: PathBuf,
    app: Router,
    port: u16,
    received: tokio::sync::mpsc::UnboundedReceiver<Value>,
    running: Running,
    gates: Arc<Gates>,
    next: AtomicU64,
}

/// Where the stand-in app-server waits, so that a test decides what comes first.
struct Gates {
    /// It tells what runs in `review-of-hang-pair` once two connections have asked.
    pair: tokio::sync::Barrier,
    /// It takes a turn of `slow` up once this is opened.
    turn: tokio::sync::Semaphore,
    /// What it saw in `slow` it tells once this is opened.
    look: tokio::sync::Semaphore,
    /// Holds the heartbeat opener's notifications until the test releases them.
    heartbeat: tokio::sync::Semaphore,
}

/// What the stand-in app-server works on, by thread.
type Running = Arc<Mutex<std::collections::HashMap<String, Work>>>;

struct Work {
    turn: String,
    /// The thread a review was forked from.
    source: Option<String>,
    queued: u32,
}

/// The front over a real `Server`, served on a loopback port; `check_ms`: how often an idle socket
/// is checked (production: `UPSTREAM_CHECK_SECS`).
async fn env(tag: &str, sessions: public_session::Config, check_ms: u64) -> Env {
    build_env(tag, sessions, check_ms, None).await
}

async fn build_env(tag: &str, sessions: public_session::Config, check_ms: u64, audit: Option<PathBuf>) -> Env {
    // A macOS per-user temp directory can leave too little room for the Unix socket path.
    let base = if cfg!(unix) && std::path::Path::new("/tmp").is_dir() {
        PathBuf::from("/tmp")
    } else {
        std::env::temp_dir()
    };
    let dir = base.join(format!("pw-ws-{tag}-{}", auth::random_hex(16)));
    std::fs::create_dir(&dir).unwrap();
    let dir = Scratch(dir);
    let config = Config {
        public_names: vec![NAME.to_string()],
        lan_names: vec!["192.168.1.2".to_string()],
        ..Config::for_test(&dir.0, dir.0.join("home"), 3100)
    };
    let server = Server::new(config).unwrap();
    // A stand-in app-server: every frame it gets goes to the test. A `thread/start` with id
    // [`TURN_OPENER`] starts a turn at once (`turn/started`, thread `th-70`, turn `turn-70`), and a
    // `turn/interrupt` is answered.
    let socket = server.config.socket.clone();
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let listener = ragon_web_server::app_server::TestListener::bind(&socket).unwrap();
    let (frames, received) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let running: Running = Arc::default();
    let turns = running.clone();
    let gates = Arc::new(Gates {
        pair: tokio::sync::Barrier::new(2),
        turn: tokio::sync::Semaphore::new(0),
        look: tokio::sync::Semaphore::new(0),
        heartbeat: tokio::sync::Semaphore::new(0),
    });
    let held = gates.clone();
    tokio::spawn(async move {
        while let Ok(stream) = listener.accept().await {
            let (frames, turns, held) = (frames.clone(), turns.clone(), held.clone());
            tokio::spawn(async move {
                let (mut to_tab, mut from_tab) = tokio_tungstenite::accept_async(stream).await.unwrap().split();
                while let Some(Ok(Message::Text(text))) = from_tab.next().await {
                    let frame: Value = serde_json::from_str(text.as_str()).unwrap();
                    let started = |thread: &str, turn: &str| json!({
                        "method": "turn/started", "params": { "threadId": thread, "turn": { "id": turn } },
                    });
                    let own = started(&format!("th-{TURN_OPENER}"), &format!("turn-{TURN_OPENER}"));
                    // A thread's name says what becomes of its turn: `done…` ends at once, `bad…` is
                    // refused, `lost…` ends unheard, `cut…` ends the connection before the answer and
                    // never runs, `hang…` does so and runs, `late…` also tells the end of an older turn,
                    // `mute…` gets no answer, `deaf…` does not obey an interrupt, `restart…` is the
                    // app-server's own end. What runs is the same for every connection.
                    let thread = frame["params"]["threadId"].as_str().unwrap_or_default().to_string();
                    let turn_id = format!("t-{}", frame["id"]);
                    let ended = |thread: &str, turn: &str| json!({
                        "method": "turn/completed", "params": { "threadId": thread, "turn": { "id": turn } },
                    });
                    if frame["method"] == "turn/start" && thread.starts_with("restart") {
                        turns.lock().unwrap().clear();
                        let _ = frames.send(frame);
                        return;
                    }
                    if matches!(frame["method"].as_str(), Some("turn/start" | "review/start")) && thread.starts_with("hang") {
                        let runs = if frame["params"]["delivery"] == "detached" { format!("review-of-{thread}") } else { thread.clone() };
                        turns.lock().unwrap().insert(runs, Work { turn: turn_id, source: Some(thread), queued: 0 });
                        let _ = frames.send(frame);
                        return;
                    }
                    if matches!(frame["method"].as_str(), Some("turn/start" | "review/start")) && thread.starts_with("cut") {
                        let _ = frames.send(frame);
                        return;
                    }
                    if thread == "slow" && frame["method"] == "turn/start" {
                        let _ = held.turn.acquire().await.unwrap();
                    }
                    let looked_at = (frame["method"] == "thread/read").then(|| thread.clone());
                    let replies = match frame["method"].as_str() {
                        Some("initialize") => vec![json!({ "id": frame["id"], "result": {} })],
                        Some("thread/loaded/list") => {
                            let loaded: Vec<String> = turns.lock().unwrap().keys().cloned().chain(["idle".to_string()]).collect();
                            vec![json!({ "id": frame["id"], "result": { "data": loaded, "nextCursor": null } })]
                        }
                        Some("thread/read") if thread == "idle" || thread.starts_with("lost") || thread.starts_with("mute") => {
                            vec![json!({ "id": frame["id"], "result": { "thread": { "id": thread, "status": { "type": "idle" } } } })]
                        }
                        Some("thread/read") => vec![match turns.lock().unwrap().get(&thread) {
                            Some(work) => json!({ "id": frame["id"], "result": { "thread": {
                                "id": thread, "forkedFromId": work.source, "status": { "type": "active", "activeFlags": [] },
                            } } }),
                            None => json!({ "id": frame["id"], "error": { "code": -32600, "message": format!("thread not loaded: {thread}") } }),
                        }],
                        Some("turn/start" | "review/start") if thread.starts_with("bad") => {
                            vec![json!({ "id": frame["id"], "error": { "message": "no" } })]
                        }
                        Some("turn/start") if thread.starts_with("mute") => Vec::new(),
                        Some("turn/start" | "review/start") => {
                            let detached = frame["params"]["delivery"] == "detached";
                            let runs = if detached { format!("review-of-{thread}") } else { thread.clone() };
                            let mut result = json!({ "turn": { "id": turn_id } });
                            if frame["method"] == "review/start" {
                                result["reviewThreadId"] = json!(runs);
                            }
                            let mut replies = vec![json!({ "id": frame["id"], "result": result }), started(&runs, &turn_id)];
                            if thread.starts_with("late") {
                                replies.push(ended(&runs, "t-older"));
                            }
                            if thread.starts_with("done") {
                                replies.push(ended(&runs, &turn_id));
                            } else {
                                turns.lock().unwrap().insert(runs, Work { turn: turn_id, source: detached.then_some(thread), queued: 0 });
                            }
                            replies
                        }
                        Some("thread/queue/add") => {
                            turns.lock().unwrap().get_mut(&thread).unwrap().queued += 1;
                            vec![json!({ "id": frame["id"], "result": { "queuedSubmission": { "id": "q" } } })]
                        }
                        Some("turn/interrupt") if thread.starts_with("deaf") => Vec::new(),
                        Some("turn/interrupt") => {
                            let mut turns = turns.lock().unwrap();
                            let mut replies = vec![json!({ "id": frame["id"], "result": {} })];
                            if let Some(work) = turns.remove(&thread) {
                                replies.push(ended(&thread, &work.turn));
                                if work.queued > 0 {
                                    replies.push(started(&thread, &turn_id));
                                    turns.insert(thread, Work { turn: turn_id, source: None, queued: work.queued - 1 });
                                }
                            }
                            replies
                        }
                        Some("thread/start") if frame["id"] == TURN_OPENER => vec![own],
                        Some("thread/start") if frame["id"] == HEARTBEAT_OPENER => vec![
                            started("th-seen", "turn-seen"),
                            json!({
                                "method": "item/started",
                                "params": { "threadId": "th-seen", "turnId": "turn-seen", "item": {
                                    "type": "userMessage", "id": "item-1", "clientId": "ragon-heartbeat:run-1", "content": [],
                                } },
                            }),
                            started("th-recorded", "turn-recorded"),
                            own,
                        ],
                        _ => Vec::new(),
                    };
                    let heartbeat = frame["method"] == "thread/start" && frame["id"] == HEARTBEAT_OPENER;
                    let _ = frames.send(frame);
                    if heartbeat {
                        let _ = held.heartbeat.acquire().await.unwrap();
                    }
                    if looked_at.as_deref() == Some("review-of-hang-pair") && replies[0].get("result").is_some() {
                        held.pair.wait().await;
                    }
                    if looked_at.as_deref() == Some("slow") {
                        let _ = held.look.acquire().await.unwrap();
                    }
                    for reply in replies {
                        let _ = to_tab.send(Message::Text(reply.to_string().into())).await;
                    }
                }
            });
        }
    });
    let primary = Arc::new(Stand(Mutex::new(Primary::default())));
    let clock = Arc::new(AtomicU64::new(1_000_000));
    let svc = {
        let clock = clock.clone();
        Service::new(
            primary.clone(),
            ragon_web_server::public_limits::Config::default(),
            sessions,
            public_signin::Config::default(),
            Arc::new(move || clock.load(Ordering::SeqCst)),
            Arc::new(public_signin::SystemTiming::new()),
        )
        .unwrap()
    };
    svc.set_socket_check_ms(check_ms);
    let app = public_signin::router(svc.clone(), public::public_inner(server.clone(), Arc::new(SessionAuth::new(svc.clone()))));
    let app = match audit {
        Some(folder) => ragon_web_server::public_log::logged(app, folder, None, Default::default()),
        None => app,
    };
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = tcp.local_addr().unwrap().port();
    let served = app.clone();
    tokio::spawn(async move { axum::serve(tcp, served.into_make_service_with_connect_info::<SocketAddr>()).await });
    Env { codex_home: dir.0.join("home"), _dir: dir, svc, primary, clock, app, port, received, running, gates, next: AtomicU64::new(0) }
}

impl Env {
    /// A session of `account` made as a sign-in makes it: (cookie id, handle, CSRF value).
    fn session(&self, account: &str) -> (String, String, String) {
        let n = self.next.fetch_add(1, Ordering::SeqCst);
        let new = NewSession {
            account: account.to_string(),
            role: "admin".to_string(),
            tokens: Tokens { access: format!("access-{n}"), refresh: format!("refresh-{n}") },
            epoch: 0,
            must_change: false,
        };
        let (id, view) = self.svc.sessions().create(new, self.clock.load(Ordering::SeqCst)).unwrap();
        (id, view.handle, view.csrf)
    }

    fn advance(&self, secs: u64) {
        self.clock.fetch_add(secs, Ordering::SeqCst);
    }

    /// An HTTP request of the session through the same front.
    async fn http(&self, method: &str, path: &str, id: &str, csrf: &str) -> u16 {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, NAME)
            .header(header::ORIGIN, format!("https://{NAME}"))
            .header(header::COOKIE, format!("{}={id}", public_signin::SESSION_COOKIE))
            .header(public_signin::CSRF_HEADER, csrf)
            .body(Body::empty())
            .unwrap();
        self.app.clone().oneshot(req).await.unwrap().status().as_u16()
    }

    /// The answer to a page's own upgrade: a browser lets a page set no header there, so the CSRF
    /// value comes as a subprotocol, beside one the server does not know.
    async fn page_socket(&self, id: &str, csrf: &str) -> Result<Option<String>, String> {
        let mut request = format!("ws://127.0.0.1:{}/ws", self.port).into_client_request().unwrap();
        let headers = request.headers_mut();
        headers.insert(header::HOST, NAME.parse().unwrap());
        headers.insert(header::ORIGIN, format!("https://{NAME}").parse().unwrap());
        headers.insert(header::COOKIE, format!("{}={id}", public_signin::SESSION_COOKIE).parse().unwrap());
        headers.insert(header::SEC_WEBSOCKET_PROTOCOL, format!("other, {}{csrf}", public_signin::CSRF_SUBPROTOCOL).parse().unwrap());
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        // This client refuses an answer that selects none of the offered, as a browser does.
        let (_, answer) = tokio_tungstenite::client_async(request, tcp).await.map_err(|err| err.to_string())?;
        Ok(answer.headers().get(header::SEC_WEBSOCKET_PROTOCOL).map(|value| value.to_str().unwrap().to_string()))
    }

    /// A browser tab on `/ws` of the session, its CSRF value in the header.
    async fn tab(&self, id: &str, csrf: &str) -> Result<Tab, String> {
        let mut request = format!("ws://127.0.0.1:{}/ws", self.port).into_client_request().unwrap();
        let headers = request.headers_mut();
        headers.insert(header::HOST, NAME.parse().unwrap());
        headers.insert(header::ORIGIN, format!("https://{NAME}").parse().unwrap());
        headers.insert(header::COOKIE, format!("{}={id}", public_signin::SESSION_COOKIE).parse().unwrap());
        headers.insert(public_signin::CSRF_HEADER, csrf.parse().unwrap());
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        let (socket, _) = tokio_tungstenite::client_async(request, tcp).await.map_err(|err| err.to_string())?;
        Ok(Tab { socket, calls: 0 })
    }
}

struct Tab {
    socket: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    calls: u64,
}

impl Tab {
    /// Sends one call and waits for its answer; None when the socket closed first.
    async fn call(&mut self, message: Value) -> Option<Value> {
        self.calls += 1;
        let id = self.calls;
        self.socket.send(Message::Text(json!({ "call": id, "message": message }).to_string().into())).await.ok()?;
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(10), self.socket.next()).await.expect("an answer or a close within 10 s");
            match frame {
                Some(Ok(Message::Text(text))) => {
                    let value: Value = serde_json::from_str(text.as_str()).unwrap();
                    if value.get("answer") == Some(&json!(id)) {
                        return Some(value);
                    }
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return None,
                Some(Ok(_)) => {}
            }
        }
    }

    /// Reads on until the page is told of `method` in `thread`.
    async fn hears(&mut self, method: &str, thread: &str) {
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(4), self.socket.next()).await.expect("told within 4 s");
            let Some(Ok(Message::Text(text))) = frame else { panic!("the socket stays open: {frame:?}") };
            let value: Value = serde_json::from_str(text.as_str()).unwrap();
            let told = &value["event"]["payload"];
            if told["method"] == method && told["params"]["threadId"] == thread {
                return;
            }
        }
    }

    /// Whether the tab answers a harmless call (the air-gap level).
    async fn answers(&mut self) -> bool {
        self.call(json!({ "type": "work/airgapped" })).await.is_some_and(|v| v.get("error").is_none())
    }

    /// Whether the server closes the socket within `secs`, the tab sending nothing; the close
    /// frame names the policy when one comes.
    async fn closed_within(&mut self, secs: u64) -> bool {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
        loop {
            match tokio::time::timeout_at(deadline, self.socket.next()).await {
                Err(_) => return false,
                Ok(Some(Ok(Message::Close(frame)))) => {
                    if let Some(frame) = frame {
                        assert_eq!(u16::from(frame.code), 1008, "{frame:?}");
                    }
                    return true;
                }
                Ok(Some(Err(_)) | None) => return true,
                Ok(Some(Ok(_))) => {}
            }
        }
    }
}

fn short_lived() -> public_session::Config {
    public_session::Config { idle_secs: 100, absolute_secs: 150, ..public_session::Config::default() }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_served_browser_bridge_opens_a_socket_and_signs_out() {
    let env = env("browser-bridge", public_session::Config::default(), 3_600_000).await;
    let (id, _, _) = env.session("member");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = tokio::process::Command::new("node")
        .arg(root.join("tests/bridge_page_driver.js")).arg(root.join("static/bridge.js"))
        .args([env.port.to_string(), NAME.into(), String::new(), String::new(),
            format!("{}={id}", public_signin::SESSION_COOKIE), "public".into()])
        .output().await.unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["upgraded"], 1);
    assert_eq!(report["sockets"], 1);
    assert_eq!(report["logout"], 200);
}

/// Bug #2878: a browser drops the socket when the answer selects none of the subprotocols it offered.
#[tokio::test(flavor = "multi_thread")]
async fn the_answer_selects_the_subprotocol_that_carries_the_csrf_value() {
    let env = env("subprotocol", public_session::Config::default(), 3_600_000).await;
    let (id, _, csrf) = env.session("ann");
    assert_eq!(env.page_socket(&id, &csrf).await, Ok(Some(format!("{}{csrf}", public_signin::CSRF_SUBPROTOCOL))));
    assert!(env.page_socket(&id, "wrong").await.unwrap_err().contains("403"), "another value opens nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deny_an_end_at_the_primary_or_an_unanswering_primary_closes_an_idle_socket() {
    // Round 2's blocking finding: the check ran only at the upgrade. An idle socket is now checked
    // every `UPSTREAM_CHECK_SECS` (here 100 ms) and closes on the first failure.
    let env = env("causes", public_session::Config::default(), 100).await;
    for cause in ["deny", "ended at the primary", "primary down"] {
        let (id, _, csrf) = env.session("ann");
        let mut tab = env.tab(&id, &csrf).await.unwrap();
        assert!(tab.answers().await, "{cause}: the tab works before");
        assert!(!tab.closed_within(1).await, "{cause}: a live session's socket stays open");
        env.primary.set(|p| match cause {
            "deny" => p.barred = true,
            "ended at the primary" => p.ended = true,
            _ => p.down = true,
        });
        assert!(tab.closed_within(3).await, "{cause}: the socket was not closed");
        env.primary.set(|p| *p = Primary::default());
    }
    // Every socket's place is given back.
    tokio::time::timeout(Duration::from_secs(5), async {
        while env.svc.open_sockets() != 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the open-socket table empties");
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_out_an_ended_list_entry_and_the_admins_end_close_the_sockets_at_once() {
    // The periodic check is an hour away: only the end itself can close these sockets.
    let env = env("ends", public_session::Config::default(), 3_600_000).await;
    let (a, _, a_csrf) = env.session("ann");
    let (b, b_handle, b_csrf) = env.session("ann");
    let mut tab_a = env.tab(&a, &a_csrf).await.unwrap();
    let mut tab_b = env.tab(&b, &b_csrf).await.unwrap();
    assert!(tab_a.answers().await && tab_b.answers().await);
    // Session A ends session B from the list (PW-31, Settings).
    assert_eq!(env.http("DELETE", &format!("/auth/sessions/{b_handle}"), &a, &a_csrf).await, 200);
    assert!(tab_b.closed_within(2).await, "the ended session's socket stayed open");
    assert!(tab_a.answers().await, "the other session's socket is untouched");
    // Sign-out.
    assert_eq!(env.http("POST", "/auth/logout", &a, &a_csrf).await, 200);
    assert!(tab_a.closed_within(2).await, "the signed-out session's socket stayed open");
    // The admin's end of every session of the account (`deny`, a reset in the node's process).
    let (c, _, c_csrf) = env.session("ann");
    let mut tab_c = env.tab(&c, &c_csrf).await.unwrap();
    assert!(tab_c.answers().await);
    assert_eq!(env.svc.end_account("ann").await, 1);
    assert!(tab_c.closed_within(2).await, "the admin's end left the socket open");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_socket_keeps_its_session_past_neither_lifetime() {
    let env = env("lifetimes", short_lived(), 100).await;
    // Idle: a socket alone is not activity; past the idle timeout it closes.
    let (id, _, csrf) = env.session("ann");
    let mut tab = env.tab(&id, &csrf).await.unwrap();
    assert!(tab.answers().await);
    env.advance(99);
    assert!(!tab.closed_within(1).await, "closed before the idle timeout");
    env.advance(1);
    assert!(tab.closed_within(3).await, "the socket outlived the idle timeout");
    // Absolute: kept busy by requests, the session still ends at 150 s, and its socket with it.
    let (id, _, csrf) = env.session("ann");
    let mut tab = env.tab(&id, &csrf).await.unwrap();
    env.advance(60);
    assert_eq!(env.http("GET", "/auth/csrf", &id, &csrf).await, 200);
    env.advance(60);
    assert_eq!(env.http("GET", "/auth/csrf", &id, &csrf).await, 200);
    assert!(tab.answers().await, "alive at 120 s with requests");
    env.advance(30);
    assert!(tab.closed_within(3).await, "the socket outlived the absolute lifetime");
    assert_eq!(env.http("GET", "/auth/csrf", &id, &csrf).await, 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_after_a_deny_is_never_dispatched() {
    // The idle check is an hour away: the check before each message is what stops this one.
    let mut env = env("dispatch", public_session::Config::default(), 3_600_000).await;
    let (id, _, csrf) = env.session("ann");
    let mut tab = env.tab(&id, &csrf).await.unwrap();
    assert!(tab.call(json!({ "type": "work/start" })).await.unwrap().get("error").is_none());
    let start = |n: u64| json!({ "type": "work/send", "message": { "id": n, "method": "thread/start", "params": { "cwd": "/work/repo" } } });
    tab.call(start(7)).await.expect("answered while signed in");
    let frame = tokio::time::timeout(Duration::from_secs(10), env.received.recv()).await.unwrap().unwrap();
    assert_eq!(frame["id"], 7, "{frame}");
    env.primary.set(|p| p.barred = true);
    assert!(tab.call(start(8)).await.is_none(), "the denied session's message was answered");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(env.received.try_recv().is_err(), "the denied session's message reached the app-server");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_holds_five_sockets_and_the_sixth_closes_the_oldest() {
    let env = env("five", public_session::Config::default(), 3_600_000).await;
    let mut tabs = Vec::new();
    for _ in 0..6 {
        let (id, _, csrf) = env.session("ann");
        let mut tab = env.tab(&id, &csrf).await.unwrap();
        assert!(tab.answers().await);
        tabs.push(tab);
    }
    assert!(tabs[0].closed_within(2).await, "the oldest socket stayed open past five");
    for (i, tab) in tabs.iter_mut().enumerate().skip(1) {
        assert!(tab.answers().await, "socket {i} was closed");
    }
    assert_eq!(env.svc.open_sockets(), 5);
    // Another account's sockets are counted apart.
    let (id, _, csrf) = env.session("bob");
    let mut other = env.tab(&id, &csrf).await.unwrap();
    assert!(other.answers().await);
    assert!(tabs[1].answers().await, "another account's socket closed one of ann's");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_over_one_mebibyte_closes_the_socket() {
    let env = env("size", public_session::Config::default(), 3_600_000).await;
    let (id, _, csrf) = env.session("ann");
    let mut tab = env.tab(&id, &csrf).await.unwrap();
    // Just under the limit: answered.
    let pad = "x".repeat((1 << 20) - 200);
    assert!(tab.call(json!({ "type": "work/airgapped", "pad": pad })).await.is_some(), "a message under 1 MiB was refused");
    // Over it: the socket closes, nothing answered.
    let pad = "x".repeat((1 << 20) + 1);
    assert!(tab.call(json!({ "type": "work/airgapped", "pad": pad })).await.is_none(), "a message over 1 MiB was taken");
}

/// Opens the tab's app-server connection and a thread whose turn the stand-in starts at once
/// (thread `th-70`, turn `turn-70`); returns when the tab has heard the turn start.
async fn start_turn(env: &mut Env, tab: &mut Tab) {
    open_thread(env, tab, TURN_OPENER).await;
}

async fn open_thread(env: &mut Env, tab: &mut Tab, opener_id: u64) {
    assert!(tab.call(json!({ "type": "work/start" })).await.unwrap().get("error").is_none());
    let opener = json!({ "type": "work/send", "message": { "id": opener_id, "method": "thread/start", "params": { "cwd": "/work/repo" } } });
    tab.call(opener).await.expect("answered while signed in");
    let frame = tokio::time::timeout(Duration::from_secs(10), env.received.recv()).await.unwrap().unwrap();
    assert_eq!(frame["id"], opener_id, "{frame}");
    if opener_id == HEARTBEAT_OPENER {
        env.gates.heartbeat.add_permits(1);
        tab.hears("turn/started", &format!("th-{TURN_OPENER}")).await;
    } else {
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_the_tab_started_is_interrupted_when_the_session_ends() {
    // The app-server keeps a turn running when a connection closes: closing the socket alone would
    // leave a denied session's turn at work. The tab interrupts what it heard start.
    let mut env = env("interrupt", public_session::Config::default(), 100).await;
    let (id, _, csrf) = env.session("ann");
    let mut tab = env.tab(&id, &csrf).await.unwrap();
    start_turn(&mut env, &mut tab).await;
    env.primary.set(|p| p.barred = true);
    assert!(tab.closed_within(3).await, "the denied session's socket stayed open");
    let frame = tokio::time::timeout(Duration::from_secs(5), env.received.recv())
        .await
        .expect("the running turn was not interrupted")
        .unwrap();
    assert_eq!(frame["method"], "turn/interrupt", "{frame}");
    assert_eq!(frame["params"]["threadId"], format!("th-{TURN_OPENER}"), "{frame}");
    assert_eq!(frame["params"]["turnId"], format!("turn-{TURN_OPENER}"), "{frame}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scheduled_turn_goes_on_when_a_session_that_followed_it_ends() {
    use ragon_automations_sched::ragon_automations::{
        AutomationCreate, AutomationFile, AutomationKind, AutomationStatus, AutomationStore, RunRecord,
    };

    let mut env = env("heartbeat", public_session::Config::default(), 100).await;
    // A scheduled turn is known by its run's record alone, whether or not the tab saw its first message:
    // a heartbeat's message can also land in a person's turn.
    let store = AutomationStore::new(&env.codex_home);
    for (beat, run, seen) in [("beat-seen", "run-1", "seen"), ("beat-recorded", "run-2", "recorded")] {
        let file = AutomationFile::new(AutomationCreate {
            id: Some(beat.into()),
            kind: AutomationKind::Heartbeat,
            name: "Beat".into(),
            prompt: "Check.".into(),
            status: AutomationStatus::Active,
            rrule: "FREQ=HOURLY".into(),
            cwds: Vec::new(),
            model: None,
            reasoning_effort: None,
            target_thread_id: Some(format!("th-{seen}")),
            destination: Some("thread".into()),
            extra: Default::default(),
        }, 1_700_000_000_000).unwrap();
        store.create(&file, None).unwrap();
        let record: RunRecord = serde_json::from_value(json!({
            "automation_id": beat, "run_id": run, "scheduled_at_ms": 1, "state": "running",
            "thread_id": format!("th-{seen}"), "turn_id": format!("turn-{seen}"),
        })).unwrap();
        store.save_run(&record).unwrap();
    }

    let (id, _, csrf) = env.session("ann");
    let mut tab = env.tab(&id, &csrf).await.unwrap();
    open_thread(&mut env, &mut tab, HEARTBEAT_OPENER).await;
    env.primary.set(|p| p.barred = true);
    assert!(tab.closed_within(3).await, "the denied session's socket stayed open");
    let mut interrupted = Vec::new();
    while let Ok(Some(frame)) = tokio::time::timeout(Duration::from_secs(3), env.received.recv()).await {
        assert_eq!(frame["method"], "turn/interrupt", "{frame}");
        interrupted.push(frame["params"]["turnId"].as_str().unwrap().to_string());
    }
    assert_eq!(interrupted, [format!("turn-{TURN_OPENER}")], "only the session's own turn is stopped");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_socket_closed_while_its_session_lives_leaves_the_turn_running() {
    // The account's sixth socket and a primary that cannot be asked close a socket, but the
    // session is not gone: its turns go on (the page opens a socket again and follows them).
    for cause in ["sixth socket", "primary down"] {
        let mut env = env("live", public_session::Config::default(), 100).await;
        let (id, _, csrf) = env.session("ann");
        let mut tab = env.tab(&id, &csrf).await.unwrap();
        start_turn(&mut env, &mut tab).await;
        let mut others = Vec::new();
        if cause == "sixth socket" {
            for _ in 0..5 {
                let (id, _, csrf) = env.session("ann");
                let mut other = env.tab(&id, &csrf).await.unwrap();
                assert!(other.answers().await, "{cause}: a newer socket does not answer");
                others.push(other);
            }
        } else {
            env.primary.set(|p| p.down = true);
        }
        assert!(tab.closed_within(3).await, "{cause}: the socket stayed open");
        tokio::time::sleep(Duration::from_millis(500)).await;
        while let Ok(frame) = env.received.try_recv() {
            assert_ne!(frame["method"], "turn/interrupt", "{cause}: the live session's turn was interrupted: {frame}");
        }
        assert!(env.svc.sessions().has(&public_session::key_of(&id)), "{cause}: the session was ended");
    }
}

/// Asks for a turn in `thread`; the error of the answer, if it has one. Waits for the app-server's
/// frames to be read.
async fn turn(tab: &mut Tab, thread: &str) -> Option<String> {
    asked(tab, "turn/start", json!({ "threadId": thread, "input": [] })).await
}

/// Asks for a review of `thread` that runs in a thread of its own; as [`turn`].
async fn detached_review(tab: &mut Tab, thread: &str) -> Option<String> {
    asked(tab, "review/start", json!({ "threadId": thread, "target": { "type": "uncommittedChanges" }, "delivery": "detached" })).await
}

async fn asked(tab: &mut Tab, method: &str, params: Value) -> Option<String> {
    let id = tab.calls + 100;
    let message = json!({ "id": id, "method": method, "params": params });
    let answer = tab.call(json!({ "type": "work/send", "message": message })).await.expect("the socket stays open");
    tokio::time::sleep(Duration::from_millis(300)).await;
    answer.get("error").map(Value::to_string)
}

async fn working_tab(env: &Env, account: &str) -> Tab {
    working_session(env, account).await.0
}

/// A working tab, and its session as [`Env::session`] tells it.
async fn working_session(env: &Env, account: &str) -> (Tab, String) {
    let (id, _, csrf) = env.session(account);
    let mut tab = env.tab(&id, &csrf).await.unwrap();
    let started = tab.call(json!({ "type": "work/start" })).await.unwrap();
    assert!(started.get("error").is_none(), "{started}");
    (tab, id)
}

/// Opens the tab's connection again after the app-server ended it.
async fn reconnect(tab: &mut Tab) {
    let started = tab.call(json!({ "type": "work/start" })).await.unwrap();
    assert!(started.get("error").is_none(), "{started}");
}

/// Interrupts whatever runs in `thread`, as the page's stop button does.
async fn stop(tab: &mut Tab, env: &Env, thread: &str) {
    let running = env.running.lock().unwrap()[thread].turn.clone();
    assert_eq!(asked(tab, "turn/interrupt", json!({ "threadId": thread, "turnId": running })).await, None);
}

async fn refused(tab: &mut Tab, thread: &str, why: &str) {
    assert!(turn(tab, thread).await.expect(why).contains("Too many turns"), "{why}");
}

#[tokio::test]
async fn the_public_socket_logs_permission_choices_and_refusals() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("audit");
    let env = build_env("audit", Default::default(), 60_000, Some(folder.clone())).await;
    let mut tab = working_tab(&env, "operator").await;
    let write = |key: &str, value: &str| json!({"keyPath": key, "value": value, "mergeStrategy": "replace"});
    let sandbox = write("sandbox_mode", "danger-full-access");
    let approval = write("approval_policy", "never");
    let choices = [
        ("config/value/write", sandbox.clone(), vec!["full-access"]),
        ("config/value/write", approval.clone(), vec!["never-ask"]),
        ("thread/start", json!({"permissions": ":danger-full-access"}), vec!["full-access"]),
        ("thread/start", json!({"sandbox": "danger-full-access", "approvalPolicy": "never"}), vec!["full-access", "never-ask"]),
        ("thread/resume", json!({"threadId":"audit-resume","sandbox":"danger-full-access","approvalPolicy":"never"}), vec!["full-access","never-ask"]),
        ("thread/fork", json!({"threadId":"audit-fork","permissions":":danger-full-access","approvalPolicy":"never"}), vec!["full-access","never-ask"]),
        ("turn/start", json!({"threadId":"audit-turn","input":[], "permissions":":danger-full-access"}), vec!["full-access"]),
        ("turn/start", json!({"threadId":"audit-policy","input":[], "sandboxPolicy":{"type":"dangerFullAccess"}, "approvalPolicy":"never"}), vec!["full-access", "never-ask"]),
        ("config/batchWrite", json!({"edits":[sandbox, approval]}), vec!["full-access","never-ask"]),
    ];
    let path = std::fs::read_dir(&folder).unwrap().next().unwrap().unwrap().path();
    let records = || std::fs::read_to_string(&path).unwrap().lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|row| row["route"] == "/ws" && row["reason"].is_string())
        .collect::<Vec<_>>();
    assert!(asked(&mut tab, "account/login/start", json!({})).await.is_some());
    let refused = records();
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0]["reason"], "RelayRefused");
    assert_eq!(refused[0]["status"], 403);
    assert_eq!(refused[0]["account"], "operator");
    for (method, params, expected) in choices {
        let before = records().len();
        assert_eq!(asked(&mut tab, method, params).await, None, "{method}");
        let after = records();
        let new = &after[before..];
        assert!(new.iter().all(|row| row["reason"] == "RelayAdmitted" && row["status"] == 200 && row["account"] == "operator"));
        assert_eq!(new.iter().map(|row| row["action"].as_str().unwrap()).collect::<Vec<_>>(), expected, "{method}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_runs_two_turns_at_once_and_a_third_is_refused() {
    let env = env("turns", public_session::Config::default(), 60_000).await;
    let mut tab = working_tab(&env, "ann").await;
    // A turn that ended and a request that was refused hold nothing.
    for thread in ["done-1", "done-2", "bad-1", "bad-2"] {
        let error = turn(&mut tab, thread).await;
        assert!(error.is_none_or(|error| !error.contains("Too many turns")), "{thread}");
    }
    assert_eq!(turn(&mut tab, "a").await, None);
    assert_eq!(turn(&mut tab, "b").await, None);
    assert!(turn(&mut tab, "c").await.expect("a third turn is refused").contains("Too many turns"));
    assert_eq!(turn(&mut tab, "a").await, None, "a thread has one place, however often it is asked");
    // The count is the account's, not the socket's.
    let mut second = working_tab(&env, "ann").await;
    assert!(turn(&mut second, "d").await.expect("refused on another socket").contains("Too many turns"));
    let mut bob = working_tab(&env, "bob").await;
    assert_eq!(turn(&mut bob, "e").await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_whose_end_no_tab_heard_gives_its_place_back() {
    let env = env("lost", public_session::Config::default(), 60_000).await;
    let mut first = working_tab(&env, "ann").await;
    assert_eq!(turn(&mut first, "lost-1").await, None);
    assert_eq!(turn(&mut first, "x").await, None);
    drop(first);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut second = working_tab(&env, "ann").await;
    assert_eq!(turn(&mut second, "y").await, None, "the lost turn's place is free");
    assert!(turn(&mut second, "z").await.expect("x still runs").contains("Too many turns"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_detached_review_takes_a_place_of_its_own() {
    let env = env("review", public_session::Config::default(), 60_000).await;
    let mut tab = working_tab(&env, "ann").await;
    assert_eq!(turn(&mut tab, "a").await, None);
    // A review that ended holds nothing, and its end leaves the turn of its source counted.
    assert_eq!(detached_review(&mut tab, "done-1").await, None);
    assert_eq!(detached_review(&mut tab, "a").await, None);
    assert!(turn(&mut tab, "b").await.expect("a and its review are two turns").contains("Too many turns"));
    let mut bob = working_tab(&env, "bob").await;
    assert_eq!(turn(&mut bob, "c").await, None);
    assert_eq!(turn(&mut bob, "d").await, None);
    assert!(detached_review(&mut bob, "c").await.expect("the review would be a third turn").contains("Too many turns"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_cut_off_by_the_app_server_gives_its_place_back() {
    let env = env("cut", public_session::Config::default(), 60_000).await;
    let mut tab = working_tab(&env, "ann").await;
    for thread in ["cut-1", "cut-2"] {
        assert_eq!(turn(&mut tab, thread).await, None);
        let started = tab.call(json!({ "type": "work/start" })).await.unwrap();
        assert!(started.get("error").is_none(), "{started}");
    }
    assert_eq!(turn(&mut tab, "a").await, None, "the turns the app-server never answered hold nothing");
    assert_eq!(turn(&mut tab, "b").await, None);
    assert!(turn(&mut tab, "c").await.expect("a and b run").contains("Too many turns"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_never_acknowledged_is_asked_about_after_a_while() {
    let env = env("mute", public_session::Config::default(), 60_000).await;
    let mut tab = working_tab(&env, "ann").await;
    assert_eq!(turn(&mut tab, "mute-1").await, None);
    assert_eq!(turn(&mut tab, "mute-2").await, None);
    assert!(turn(&mut tab, "a").await.expect("both may be about to start").contains("Too many turns"));
    env.advance(10);
    assert_eq!(turn(&mut tab, "a").await, None);
}

// ---- one test for each row of a place's life: who gives it back, and what if that never comes ----

#[tokio::test(flavor = "multi_thread")]
async fn a_place_is_its_turns_and_the_end_of_an_older_turn_leaves_it() {
    let env = env("older", public_session::Config::default(), 60_000).await;
    let mut tab = working_tab(&env, "ann").await;
    assert_eq!(turn(&mut tab, "late-1").await, None);
    let review = json!({ "threadId": "late-2", "target": { "type": "uncommittedChanges" }, "delivery": "inline" });
    assert_eq!(asked(&mut tab, "review/start", review).await, None);
    refused(&mut tab, "c", "a turn and an inline review run").await;
    stop(&mut tab, &env, "late-2").await;
    assert_eq!(turn(&mut tab, "c").await, None, "the review's own end gives its place back");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_ends_leaves_the_newer_turn_of_another_session() {
    let env = env("newer", public_session::Config::default(), 200).await;
    let (mut first, id) = working_session(&env, "ann").await;
    assert_eq!(turn(&mut first, "x").await, None);
    stop(&mut first, &env, "x").await;
    let mut second = working_tab(&env, "ann").await;
    assert_eq!(turn(&mut second, "x").await, None);
    assert_eq!(turn(&mut second, "y").await, None);
    assert!(env.svc.sessions().end(&public_session::key_of(&id)));
    assert!(first.closed_within(10).await);
    tokio::time::sleep(Duration::from_millis(500)).await;
    refused(&mut second, "z", "x and y of the second session run").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ended_sessions_turn_is_counted_until_it_stops() {
    let env = env("deaf", public_session::Config::default(), 200).await;
    let (mut first, id) = working_session(&env, "ann").await;
    assert_eq!(turn(&mut first, "deaf-1").await, None);
    assert_eq!(turn(&mut first, "b").await, None);
    assert!(env.svc.sessions().end(&public_session::key_of(&id)));
    assert!(first.closed_within(10).await);
    // The session's end first looks whose turns they are, then interrupts them.
    for _ in 0..200 {
        if !env.running.lock().unwrap().contains_key("b") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let mut second = working_tab(&env, "ann").await;
    assert_eq!(turn(&mut second, "c").await, None, "the interrupted turn's place is free");
    refused(&mut second, "d", "the turn that was not interrupted runs").await;
    env.running.lock().unwrap().remove("deaf-1");
    assert_eq!(turn(&mut second, "d").await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_turn_is_counted_after_the_one_before_it_ends() {
    let env = env("queue", public_session::Config::default(), 60_000).await;
    let mut tab = working_tab(&env, "ann").await;
    assert_eq!(turn(&mut tab, "a").await, None);
    let queued = json!({ "threadId": "a", "input": [], "clientUserMessageId": "m" });
    assert_eq!(asked(&mut tab, "thread/queue/add", queued).await, None);
    assert_eq!(turn(&mut tab, "b").await, None, "a queued turn takes no second place beside the running one");
    stop(&mut tab, &env, "a").await;
    env.advance(1);
    refused(&mut tab, "c", "the queued turn runs now").await;
    stop(&mut tab, &env, "a").await;
    env.advance(1);
    assert_eq!(turn(&mut tab, "c").await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_detached_review_whose_answer_was_lost_is_found_and_counted_until_it_ends() {
    let env = env("lostrev", public_session::Config::default(), 60_000).await;
    let mut tab = working_tab(&env, "ann").await;
    assert_eq!(detached_review(&mut tab, "hang-1").await, None);
    reconnect(&mut tab).await;
    assert_eq!(turn(&mut tab, "a").await, None);
    refused(&mut tab, "b", "the review may be about to start").await;
    env.advance(10);
    refused(&mut tab, "b", "the review runs").await;
    env.advance(3600);
    refused(&mut tab, "b", "the review runs, however long").await;
    env.running.lock().unwrap().remove("review-of-hang-1");
    assert_eq!(turn(&mut tab, "b").await, None, "the review ended");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_detached_review_that_never_ran_gives_its_place_back_after_a_while() {
    let env = env("cutrev", public_session::Config::default(), 60_000).await;
    let mut tab = working_tab(&env, "ann").await;
    // A thread that runs beside it is not taken for the review.
    assert_eq!(turn(&mut tab, "a").await, None);
    assert_eq!(detached_review(&mut tab, "cut-1").await, None);
    reconnect(&mut tab).await;
    refused(&mut tab, "b", "the review may be about to start").await;
    env.advance(10);
    assert_eq!(turn(&mut tab, "b").await, None);
    refused(&mut tab, "c", "a and b run").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_app_server_works_on_nothing_and_every_place_is_free() {
    let env = env("restart", public_session::Config::default(), 60_000).await;
    let mut tab = working_tab(&env, "ann").await;
    assert_eq!(turn(&mut tab, "a").await, None);
    assert_eq!(turn(&mut tab, "restart-1").await, None);
    reconnect(&mut tab).await;
    assert_eq!(turn(&mut tab, "b").await, None);
    assert_eq!(turn(&mut tab, "c").await, None);
    refused(&mut tab, "d", "b and c run").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_runs_on_after_its_connection_was_lost_stays_counted() {
    let env = env("hang", public_session::Config::default(), 60_000).await;
    let mut tab = working_tab(&env, "ann").await;
    assert_eq!(turn(&mut tab, "hang-1").await, None);
    reconnect(&mut tab).await;
    assert_eq!(turn(&mut tab, "a").await, None);
    env.advance(3600);
    refused(&mut tab, "b", "the turn of the lost connection runs").await;
    env.running.lock().unwrap().remove("hang-1");
    assert_eq!(turn(&mut tab, "b").await, None);
}

// ---- a place that another tab settles while the app-server is asked about it ----

#[tokio::test(flavor = "multi_thread")]
async fn two_sessions_that_find_the_same_lost_review_at_once_leave_it_its_place() {
    let env = env("pair", public_session::Config::default(), 60_000).await;
    let mut first = working_tab(&env, "ann").await;
    assert_eq!(detached_review(&mut first, "hang-pair").await, None);
    reconnect(&mut first).await;
    assert_eq!(turn(&mut first, "a").await, None);
    let mut second = working_tab(&env, "ann").await;
    env.advance(10);
    // Both have read the place as unsettled before either is told that the review runs.
    let answers = tokio::join!(turn(&mut first, "b"), turn(&mut second, "c"));
    for (answer, thread) in [(answers.0, "b"), (answers.1, "c")] {
        assert!(answer.unwrap_or_else(|| panic!("{thread} is a third turn")).contains("Too many turns"), "{thread}");
    }
    env.running.lock().unwrap().remove("review-of-hang-pair");
    assert_eq!(turn(&mut second, "c").await, None, "the review ended");
    refused(&mut first, "b", "a and c run").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_starts_while_another_session_looks_keeps_its_place() {
    let mut env = env("slow", public_session::Config::default(), 60_000).await;
    let mut first = working_tab(&env, "ann").await;
    assert_eq!(turn(&mut first, "a").await, None);
    assert_eq!(turn(&mut first, "slow").await, None);
    let mut second = working_tab(&env, "ann").await;
    env.advance(10);
    let (answer, ()) = tokio::join!(turn(&mut second, "b"), async {
        // The look saw nothing run; its answer comes after the turn's start.
        while env.received.recv().await.unwrap() != json!({
            "id": "ragon-web-turns-3", "method": "thread/read", "params": { "threadId": "slow" },
        }) {}
        env.gates.turn.add_permits(1);
        first.hears("turn/started", "slow").await;
        env.gates.look.add_permits(1);
    });
    assert!(answer.expect("a and slow run").contains("Too many turns"));
    refused(&mut second, "b", "a and slow run").await;
    stop(&mut first, &env, "slow").await;
    assert_eq!(turn(&mut second, "b").await, None);
}

/// The places of `ann` as one of the account's sockets has them.
fn places(env: &Env) -> Arc<dyn public::TurnSlots> {
    let (id, _, _) = env.session("ann");
    let view = env.svc.sessions().live(&public_session::key_of(&id), env.clock.load(Ordering::SeqCst)).unwrap();
    env.svc.open_socket(&view).unwrap().turns
}

fn look(places: &dyn public::TurnSlots, id: u64) -> public::Place {
    places.askable().into_iter().find(|place| place.id == id).expect("it can be asked about")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_review_taken_for_another_thread_moves_to_its_own_when_its_answer_comes() {
    let env = env("move", public_session::Config::default(), 60_000).await;
    let places = places(&env);
    let review = places.take("s", true).unwrap();
    env.advance(10);
    assert!(places.found(&look(&*places, review), "other"));
    places.named(review, "r", "t-1");
    places.ended("r", "t-1");
    // Its end gave the one place back. The same with a turn of the account's own in the other thread.
    let review = places.take("s", true).unwrap();
    env.advance(10);
    assert!(places.found(&look(&*places, review), "other"));
    assert!(places.take("other", false).is_some());
    places.named(review, "r", "t-2");
    assert!(places.take("z", false).is_none(), "the review and the turn in the other thread run");
    places.ended("r", "t-2");
    assert!(places.take("z", false).is_some());
    assert!(places.take("y", false).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_look_from_before_another_reviews_end_settles_nothing() {
    let env = env("stale", public_session::Config::default(), 60_000).await;
    let places = places(&env);
    let lost = places.take("s", true).unwrap();
    let other = places.take("s", true).unwrap();
    env.advance(10);
    let before = look(&*places, lost);
    places.named(other, "r", "t-1");
    places.ended("r", "t-1");
    // What it saw run in `r` was the other review.
    assert!(places.found(&before, "r"));
    assert!(look(&*places, lost).detached, "the lost review is still looked for");
    places.idle(&before);
    assert!(places.take("a", false).is_some());
    assert!(places.take("b", false).is_none(), "the lost review may run");
    places.idle(&look(&*places, lost));
    assert!(places.take("b", false).is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_look_from_between_two_queued_turns_gives_nothing_back() {
    let env = env("between", public_session::Config::default(), 60_000).await;
    let places = places(&env);
    let queued = places.take("a", false).unwrap();
    places.queued(queued);
    places.started("a", "t-1");
    let before = look(&*places, queued);
    places.ended("a", "t-1");
    places.idle(&before);
    assert!(places.take("b", false).is_some());
    assert!(places.take("c", false).is_none(), "the next queued turn is about to start");
    env.advance(1);
    places.idle(&look(&*places, queued));
    assert!(places.take("c", false).is_some());
}

#[tokio::test]
async fn full_access_and_never_ask_from_the_internet_are_written_to_the_access_log() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("log");
    let env = build_env("log", public_session::Config::default(), 60_000, Some(logs.clone())).await;
    let mut tab = working_tab(&env, "ann").await;
    let read = || {
        let files = std::fs::read_dir(&logs).into_iter().flatten().flatten();
        files.map(|file| std::fs::read_to_string(file.path()).unwrap_or_default()).collect::<String>()
    };
    assert_eq!(turn(&mut tab, "th-1").await, None);
    // A side chat's own request (read-only, never asks) is nobody's choice.
    let side = json!({ "threadId": "th-3", "input": [], "approvalPolicy": "never", "sandboxPolicy": { "type": "readOnly" } });
    asked(&mut tab, "turn/start", side).await;
    assert!(!read().contains(r#""action":""#), "{}", read());
    asked(&mut tab, "turn/start", json!({ "threadId": "th-2", "input": [], "approvalPolicy": "never", "sandboxPolicy": { "type": "dangerFullAccess" } })).await;
    let text = read();
    let rows: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    for choice in ["full-access", "never-ask"] {
        assert!(rows.iter().any(|row| row["route"] == "/ws" && row["account"] == "ann" && row["action"] == choice), "{choice}: {text}");
    }
}
