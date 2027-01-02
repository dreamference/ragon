//! The browser sign-in of `ragon web` (specs/DREAMFERENCE_AUTH.md §5.8, §14.4) against a stand-in
//! for the accounts service on an ephemeral loopback port: the login page and its calls, the
//! Bearer check on `/ws` and `/api/transcribe`, the device approval, and the hand-over of the
//! session's tokens to the app-server with their refresh.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use axum::body::Body;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use ragon_web_server::web_login::Login;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tower::ServiceExt;

mod own_primary;

const HOST: &str = "127.0.0.1:3100";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The accounts service: `at1` and `at2` are valid access tokens of `ann`, a refresh gives `at2`.
const FIRST_ELSEWHERE: &str = "box has no accounts yet. Its first account is made on box itself.";

async fn accounts() -> String {
    accounts_with(None).await
}

/// The service's reuse rule (`refresh_rotation.py`) for the tokens rt1, rt2, ... of one session, on
/// a clock the test sets: a spent token answers its successor for 30 seconds, while that one is
/// still the current token. Any other use of it ends the session.
struct Rotation {
    now: AtomicU64,
    /// The current token's number, None once the session ended, and when the one before was spent.
    chain: Mutex<(Option<u64>, u64)>,
    /// The status and the user id `users/me` answers for this session's tokens.
    profile: Mutex<(u16, u64)>,
    /// The refresh tokens the service was sent, in order.
    sent: Mutex<Vec<String>>,
}

impl Rotation {
    fn new() -> Arc<Rotation> {
        Arc::new(Rotation { now: AtomicU64::new(1000), chain: Mutex::new((Some(1), 0)), profile: Mutex::new((200, 7)), sent: Mutex::default() })
    }

    fn sent(&self) -> Vec<String> {
        self.sent.lock().unwrap().clone()
    }

    fn redeem(&self, body: &str) -> (u16, Value) {
        self.sent.lock().unwrap().extend(body.split('&').find_map(|f| f.strip_prefix("refresh_token=")).map(str::to_string));
        let token = body.split('&').find_map(|f| f.strip_prefix("refresh_token=rt")).and_then(|n| n.parse::<u64>().ok());
        let now = self.now.load(Ordering::Relaxed);
        let mut chain = self.chain.lock().unwrap();
        let next = match (token, chain.0) {
            (Some(token), Some(current)) if token == current => {
                *chain = (Some(current + 1), now);
                Some(current + 1)
            }
            (Some(token), Some(current)) if token + 1 == current && now - chain.1 <= 30 => Some(current),
            (Some(token), Some(current)) if (1..current).contains(&token) => {
                chain.0 = None;
                None
            }
            _ => None,
        };
        match next {
            Some(n) => (200, json!({ "access_token": format!("at{n}"), "refresh_token": format!("rt{n}") })),
            None => (400, json!({ "error": "invalid_grant", "error_description": "The refresh token is not valid." })),
        }
    }
}

async fn accounts_with(rotation: Option<Arc<Rotation>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        let binding_active = Arc::new(AtomicBool::new(true));
        loop {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            let binding_active = binding_active.clone();
            let rotation = rotation.clone();
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&raw).into_owned();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length = text.lines().find_map(|l| l.strip_prefix("Content-Length: ")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
                        if raw.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&raw).into_owned();
                let first = text.lines().next().unwrap_or_default().to_string();
                let body = text.split("\r\n\r\n").nth(1).unwrap_or_default();
                let bearer_ok = (1..=9).any(|n| text.contains(&format!("Authorization: Bearer at{n}")));
                let profile = rotation.as_ref().map_or((200, 7), |rotation| *rotation.profile.lock().unwrap());
                let (status, answer) = if let Some(rotation) = rotation.filter(|_| body.contains("grant_type=refresh_token")) {
                    rotation.redeem(body)
                } else if first.starts_with("POST /oauth/token") {
                    if body.contains("create=true") {
                        // What a node with no account yet answers a caller that is not on it (AUTH §8.6).
                        (403, json!({ "error": "first_account_on_node", "error_description": FIRST_ELSEWHERE }))
                    } else if body.contains("grant_type=password") && body.contains("password=pw") {
                        (200, json!({ "access_token": "at1", "refresh_token": "rt1" }))
                    } else if body.contains("grant_type=refresh_token") && body.contains("refresh_token=rt1") {
                        (200, json!({ "access_token": "at2", "refresh_token": "rt2" }))
                    } else if body.contains("grant_type=refresh_token") && body.contains("refresh_token=rt2") {
                        (200, json!({ "access_token": "at3", "refresh_token": "rt3" }))
                    } else if body.contains("grant_type=refresh_token") && body.contains("refresh_token=rt3") {
                        (200, json!({ "access_token": "at4", "refresh_token": "rt4" }))
                    } else {
                        (400, json!({ "error": "invalid_grant", "error_description": "Wrong name or password." }))
                    }
                } else if first.starts_with("GET /ragon/v1/users/me") && bearer_ok && profile != (200, 7) {
                    (profile.0, json!({ "username": "bea", "user_id": profile.1, "role": "user", "binding_verified": false }))
                } else if first.starts_with("GET /ragon/v1/users/me") && bearer_ok {
                    // A session JWT, as accounts_oauth.py answers it: never a binding's key.
                    (200, json!({ "username": "ann", "user_id": 7, "role": "admin", "must_change": false, "has_password": true, "binding_verified": false }))
                } else if first.starts_with("GET /ragon/v1/users/me") && text.contains("Authorization: Bearer sk-ragon-bk1") {
                    (200, json!({ "username": "ann", "user_id": "7", "role": "admin", "key_name": "bridge-0123456789abcdef", "binding_verified": true }))
                } else if first.starts_with("GET /ragon/v1/users/me") && text.contains("Authorization: Bearer sk-ragon-reserved-name") {
                    (200, json!({ "username": "ann", "user_id": "7", "role": "admin", "key_name": "bridge-0123456789abcdef" }))
                } else if first.starts_with("GET /ragon/v1/users/me") && text.contains("Authorization: Bearer sk-ragon-unbound") {
                    (200, json!({ "username": "ann", "user_id": "7", "role": "admin", "key_name": "bridge-0123456789abcdef", "binding_verified": false }))
                } else if first.starts_with("GET /ragon/v1/users/me") && text.contains("Authorization: Bearer sk-ragon-revocable") {
                    let verified = binding_active.swap(false, Ordering::Relaxed);
                    (200, json!({ "username": "ann", "user_id": "7", "role": "admin", "binding_verified": verified }))
                } else if first.starts_with("GET /ragon/v1/users/me") && text.contains("Authorization: Bearer sk-ragon-bk-user") {
                    (200, json!({ "username": "fixture-user", "user_id": "7", "role": "user", "key_name": "bridge-0123456789abcdef", "binding_verified": true }))
                } else if first.starts_with("GET /ragon/v1/users/me") && text.contains("Authorization: Bearer sk-ragon-bk-other") {
                    (200, json!({ "username": "fixture-admin", "user_id": "8", "role": "admin", "key_name": "bridge-fedcba9876543210", "binding_verified": true }))
                } else if first.starts_with("GET /ragon/v1/users/me") && text.contains("Authorization: Bearer sk-ragon-own") {
                    // ann's own API key: not a binding.
                    (200, json!({ "username": "ann", "user_id": 7, "role": "admin", "key_name": "laptop", "binding_verified": false }))
                } else if first.starts_with("GET /ragon/v1/users/me") && text.contains("Authorization: Bearer bt1") {
                    // Another account's JWT.
                    (200, json!({ "username": "bea", "user_id": 8, "role": "user", "binding_verified": false }))
                } else if first.starts_with("POST /oauth/device/lookup") && bearer_ok {
                    // The browser's address must reach the accounts service for its per-source limits.
                    let named = text.to_ascii_lowercase().contains("x-ragon-peer: ");
                    (200, json!({ "client": "Codex", "machine": if named { "peer-named" } else { "" }, "requested_at": 1, "expires_in": 60 }))
                } else if first.starts_with("POST /oauth/device/approve") && bearer_ok {
                    if body.contains("\"deny\"") {
                        (200, json!({ "approved": false, "denied": true }))
                    } else {
                        (200, json!({ "approved": body.contains("ABCD1234") }))
                    }
                } else if first.starts_with("GET /oauth/authorize/info?") {
                    if first.contains("client_id=forgejo-node1") && first.contains("node-alpha.local") {
                        (200, json!({ "verified": true, "application": "Forgejo", "host": "node-alpha.local" }))
                    } else {
                        (200, json!({ "verified": false }))
                    }
                } else {
                    (401, json!({ "error": "invalid_token" }))
                };
                let payload = answer.to_string();
                let reply = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}", payload.len());
                let _ = stream.write_all(reply.as_bytes()).await;
            });
        }
    });
    addr
}

/// A `ragon web` that serves `ann` (user 7).
async fn server_for(tag: &str) -> (Arc<Server>, Scratch) {
    server_for_at(tag, accounts().await).await
}

async fn server_for_at(tag: &str, accounts_addr: String) -> (Arc<Server>, Scratch) {
    let (server, dir) = server_at(tag, accounts_addr).await;
    std::fs::create_dir_all(&server.config.state_dir).unwrap();
    std::fs::write(server.config.state_dir.join("served-account.json"), r#"{"user_id": "7", "username": "ann"}"#).unwrap();
    (server, dir)
}

/// A `ragon web` whose home names no account yet.
async fn server_without_account(tag: &str) -> (Arc<Server>, Scratch) {
    server_at(tag, accounts().await).await
}

/// A folder made new: nothing this test did not make is removed.
fn fresh_dir(tag: &str) -> PathBuf {
    let root = std::path::Path::new("/tmp");
    std::fs::create_dir_all(root).unwrap();
    let dir = root.join(format!("al-{tag}-{}", ragon_web_server::auth::random_hex(4)));
    std::fs::create_dir(&dir).expect("a new scratch folder");
    dir
}

#[test]
fn two_folders_of_one_tag_are_apart() {
    let (first, second) = (Scratch(fresh_dir("same")), Scratch(fresh_dir("same")));
    std::fs::write(first.0.join("keep"), "first").unwrap();
    drop(second);
    assert_eq!(std::fs::read_to_string(first.0.join("keep")).unwrap(), "first");
}

async fn server_at(tag: &str, accounts_addr: String) -> (Arc<Server>, Scratch) {
    let dir = fresh_dir(tag);
    let config = Config { accounts_addr, ..Config::for_test(&dir, dir.join("home"), 3100) };
    (Server::new(config).unwrap(), Scratch(dir))
}

fn req(method: &str, uri: &str) -> axum::http::request::Builder {
    Request::builder().extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 0)))).method(method).uri(uri).header(header::HOST, HOST).header(header::ORIGIN, format!("http://{HOST}"))
}

async fn call(server: &Arc<Server>, request: Request<Body>) -> (StatusCode, String) {
    let response = server::router(server.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

fn post_json(uri: &str, token: Option<&str>, body: Value) -> Request<Body> {
    let mut builder = req("POST", uri).header(header::CONTENT_TYPE, "application/json");
    if let Some(token) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    builder.body(Body::from(body.to_string())).unwrap()
}

#[tokio::test]
async fn the_login_pages_open_without_a_credential() {
    let (server, _dir) = server_for("pages").await;
    for path in ["/signin", "/device", "/oauth/authorize?client_id=forgejo"] {
        let (status, body) = call(&server, req("GET", path).body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(body.contains("/signin.js"), "{path}");
    }
    let (status, _) = call(&server, req("GET", "/signin.js").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    let response = server::router(server.clone()).oneshot(req("GET", "/codex/device").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/device");
}

#[tokio::test]
async fn a_create_the_node_refuses_comes_back_as_its_plain_sentence() {
    let (server, _dir) = server_for("first").await;
    let (status, body) = call(&server, post_json("/api/auth/login", None, json!({ "username": "ann", "password": "pw", "create": true }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["error_description"], FIRST_ELSEWHERE);
    let (_, script) = call(&server, req("GET", "/signin.js").body(Body::empty()).unwrap()).await;
    assert!(script.contains("say(r.body.error_description"), "the page shows the node's sentence as it is");
}

#[tokio::test]
async fn a_sign_in_with_no_accounts_service_says_why_in_the_relays_shape() {
    let (_, dir) = server_for("down").await;
    // Nothing listens on the discard port.
    let config = Config { accounts_addr: "127.0.0.1:9".to_string(), ..Config::for_test(&dir.0, dir.0.join("home"), 3100) };
    let server = Server::new(config).unwrap();
    let (status, body) = call(&server, post_json("/api/auth/login", None, json!({ "username": "ann", "password": "pw" }))).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    let error = serde_json::from_str::<Value>(&body).unwrap()["error"].clone();
    assert_eq!(error["code"], "accounts_unavailable");
    assert_eq!(error["reason"], "unreachable");
}

#[tokio::test]
async fn the_page_signs_in_with_the_password_grant() {
    let (server, _dir) = server_for("login").await;
    let (status, body) = call(&server, post_json("/api/auth/login", None, json!({ "username": "ann", "password": "pw" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["access_token"], "at1");
    let (status, body) = call(&server, post_json("/api/auth/login", None, json!({ "username": "ann", "password": "no" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("Wrong name or password."), "{body}");
    let (status, body) = call(&server, post_json("/api/auth/refresh", None, json!({ "refresh_token": "rt1" }))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("at2"), "{body}");
}

#[tokio::test]
async fn the_socket_and_the_voice_upload_take_the_jwt_as_bearer() {
    let (server, _dir) = server_for("bearer").await;
    for path in ["/ws", "/ws/answers", "/api/transcribe"] {
        let method = if path.starts_with("/ws") { "GET" } else { "POST" };
        let (status, _) = call(&server, req(method, path).body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path} without a credential");
        let (status, _) = call(&server, req(method, path).header(header::AUTHORIZATION, "Bearer nope").body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path} with a bad token");
    }
    // Past the check, the voice route refuses the missing audio type: not a 401.
    let (status, _) = call(&server, req("POST", "/api/transcribe").header(header::AUTHORIZATION, "Bearer at1").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    // The JWT opens nothing else.
    let (status, _) = call(&server, req("GET", "/api/airgapped").header(header::AUTHORIZATION, "Bearer at1").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_device_code_is_approved_only_for_a_signed_in_user() {
    let (server, _dir) = server_for("device").await;
    let (status, _) = call(&server, post_json("/api/auth/device", None, json!({ "user_code": "ABCD1234" }))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = call(&server, post_json("/api/auth/device", Some("at1"), json!({ "user_code": "ABCD1234" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("true"), "{body}");
}

#[tokio::test]
async fn the_session_is_handed_to_the_app_server_and_refreshed_for_it() {
    let (server, _dir) = server_for("session").await;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    server.login.register(1, tx);
    let (status, body) = call(&server, post_json("/api/auth/session", Some("at1"), json!({ "refresh_token": "rt1" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sent: Value = serde_json::from_str(rx.recv().await.unwrap().to_text().unwrap()).unwrap();
    assert_eq!(sent["method"], "account/login/start");
    assert_eq!(sent["params"]["type"], "chatgptAuthTokens");
    assert_eq!(sent["params"]["accessToken"], "at1");
    assert_eq!(sent["params"]["chatgptAccountId"], "7");
    assert_eq!(sent["params"]["chatgptPlanType"], "admin");
    // The app-server asks for new tokens: the answer comes from a refresh at the primary.
    let answer = server.login.refresh_answer(json!(41)).await;
    assert_eq!(answer["id"], 41);
    assert_eq!(answer["result"]["accessToken"], "at2");
    // A second request uses the rotated refresh token the first answer brought.
    let answer = server.login.refresh_answer(json!(42)).await;
    assert_eq!(answer["result"]["accessToken"], "at3", "{answer}");
    let answer = server.login.refresh_answer(json!(43)).await;
    assert_eq!(answer["result"]["accessToken"], "at4", "{answer}");
    // The successor of that one is rt4, which the stand-in does not know.
    let answer = server.login.refresh_answer(json!(44)).await;
    assert!(answer["error"].is_object(), "{answer}");
    // Logout forgets the session; a later refresh has nothing to refresh.
    let (status, _) = call(&server, req("DELETE", "/api/auth/session").header(header::AUTHORIZATION, "Bearer at1").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!server.login.has_session());
}

#[tokio::test]
async fn a_token_the_service_does_not_know_is_not_handed_over() {
    let (server, _dir) = server_for("forged").await;
    let (status, _) = call(&server, post_json("/api/auth/session", Some("forged"), json!({ "refresh_token": "x" }))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(!server.login.has_session());
    let login = Login::new("127.0.0.1:9");
    assert!(login.verify("at1").await.is_none(), "an unreachable service opens nothing");
}

#[tokio::test]
async fn monitor_notices_are_absent_without_a_supported_store() {
    let (server, _dir) = server_without_account("monitor-notices-unavailable").await;
    #[cfg(not(target_os = "linux"))]
    let server = {
        let mut server = server;
        Arc::get_mut(&mut server).unwrap().config.monitor_store = Some(_dir.0.join("fixture.sqlite"));
        server
    };
    let request = Request::builder()
        .uri("/api/monitor/notices")
        .header(header::HOST, HOST)
        .header(header::AUTHORIZATION, "Bearer sk-ragon-bk1")
        .body(Body::empty())
        .unwrap();
    assert_eq!(call(&server, request).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn monitor_notices_rechecks_binding_on_each_poll() {
    let (server, _dir) = server_without_account("monitor-notices-unbound").await;
    let poll = || {
        Request::builder()
            .uri("/api/monitor/notices")
            .header(header::HOST, HOST)
            .header(header::AUTHORIZATION, "Bearer sk-ragon-revocable")
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(call(&server, poll()).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&server, poll()).await.0, StatusCode::UNAUTHORIZED);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn monitor_notices_reports_heartbeat_age_without_new_notices() {
    use ragon_node_monitor::{Item, State, Weight, store::Store};
    use std::time::{SystemTime, UNIX_EPOCH};

    let (mut server, dir) = server_without_account("monitor-notices-heartbeat").await;
    let db = dir.0.join("fixture.sqlite");
    Arc::get_mut(&mut server).unwrap().config.monitor_store = Some(db.clone());
    let mut store = Store::open(&db).unwrap();
    let sample = Item::new("memory", State::Ok, Weight::Node, "fixture");
    let now = || SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    for age in [900, 2] {
        let before = now();
        store.record((before - age) as i64, std::slice::from_ref(&sample)).unwrap();
        let request = Request::builder()
            .uri("/api/monitor/notices?after=0")
            .header(header::HOST, HOST)
            .header(header::AUTHORIZATION, "Bearer sk-ragon-bk1")
            .body(Body::empty())
            .unwrap();
        let (status, body) = call(&server, request).await;
        assert_eq!(status, StatusCode::OK);
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["notices"], json!([]));
        assert_eq!(value["latest"], Value::Null);
        let reported = value["heartbeat_age_secs"].as_u64().unwrap();
        assert!((age..=age + now().saturating_sub(before)).contains(&reported), "{value}");
    }
}

/// Tracker #190: the notices of a service repair meet the admins' alert settings.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn repair_notices_keep_to_the_mute_and_the_quiet_hours() {
    use ragon_node_monitor::fleet_alerts::{BROADCAST, Event, Notice, Urgency};
    use ragon_node_monitor::store::Store;
    use std::time::{SystemTime, UNIX_EPOCH};

    let (mut server, dir) = server_without_account("monitor-notices-repair").await;
    let db = dir.0.join("fixture.sqlite");
    let home = dir.0.join("alert-home");
    let config = &mut Arc::get_mut(&mut server).unwrap().config;
    config.monitor_store = Some(db.clone());
    config.user_config = Some(home.join(".config/dreamference/config.toml"));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let mut store = Store::open(&db).unwrap();
    for (component, urgency) in [("web", Urgency::Waits), ("chat", Urgency::Now)] {
        let mut event = Event::notice("node-a", component, "fixture");
        event.repair = Some(urgency);
        store
            .enqueue_notice(
                now - 600,
                &Notice {
                    recipient: BROADCAST,
                    events: vec![event],
                },
            )
            .unwrap();
    }
    drop(store);
    let clock = |at: i64| format!("{:02}:{:02}", at / 3600 % 24, at / 60 % 60);
    let quiet = (clock(now - 7200), clock(now + 7200));
    let awake = (clock(now + 7200), clock(now + 10_800));
    let folder = home.join(".local/state/dreamference");
    std::fs::create_dir_all(&folder).unwrap();
    for (channel, (from, to), told) in [
        ("dashboardAndPhone", &awake, json!(["web", "chat"])),
        ("dashboardAndPhone", &quiet, json!(["chat"])),
        ("dashboard", &awake, json!([])),
        ("dashboard", &quiet, json!([])),
    ] {
        let settings =
            json!({"channels": {"node-down": channel}, "quietFrom": from, "quietTo": to});
        std::fs::write(folder.join("admin-alerts.json"), settings.to_string()).unwrap();
        let request = Request::builder()
            .uri("/api/monitor/notices")
            .header(header::HOST, HOST)
            .header(header::AUTHORIZATION, "Bearer sk-ragon-bk1")
            .body(Body::empty())
            .unwrap();
        let (status, body) = call(&server, request).await;
        assert_eq!(status, StatusCode::OK);
        let value: Value = serde_json::from_str(&body).unwrap();
        let nodes: Vec<&Value> = value["notices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| &n["events"][0]["component"])
            .collect();
        assert_eq!(json!(nodes), told, "{settings}");
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn monitor_notices_follow_the_http_policy_and_read_only_the_bound_admins_outbox() {
    use ragon_node_monitor::fleet_alerts::{Alerts, Event, Kind, Notice};
    use ragon_node_monitor::store::Store;

    let (mut server, dir) = server_for("monitor-notices").await;
    let db = dir.0.join("fixture.sqlite");
    Arc::get_mut(&mut server).unwrap().config.monitor_store = Some(db.clone());
    let (_, device_token) = ragon_web_server::auth::add_device(&server.config.state_dir, "fixture").unwrap();
    let device_cookie = format!("{}={device_token}", ragon_web_server::auth::DEVICE_COOKIE);
    let response = |method: &str, path: &str, credential: &str| {
        let request = Request::builder().method(method).uri(path).header(header::HOST, HOST);
        match credential {
            "none" => request,
            "device" => request.header(header::COOKIE, &device_cookie),
            token => request.header(header::AUTHORIZATION, format!("Bearer {token}")),
        }
        .body(Body::empty())
        .unwrap()
    };

    let (status, body) = call(&server, response("GET", "/api/monitor/notices", "sk-ragon-bk1")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), json!({ "notices": [], "latest": null, "heartbeat_age_secs": null }));
    assert!(!db.exists(), "a poll does not create the outbox");

    let event = Event {
        kind: Kind::Red,
        node: "fixture-node".into(),
        component: "backup".into(),
        day: 1,
        reason: String::new(),
        more: 0,
        children: 0,
        ring: true,
        acked: false,
        fresh: false,
        red_secs: 0,
        repair: None,
    };
    let mut store = Store::open(&db).unwrap();
    let alerts = Alerts::new(Default::default());
    for (time, recipient) in [(100, "7"), (200, "8"), (300, "7"), (400, "8")] {
        store.save_fleet_alerts_with_notices(&alerts, time, &[Notice { recipient, events: vec![event.clone()] }]).unwrap();
    }
    drop(store);

    let vectors: Value = serde_json::from_str(include_str!("../vectors/monitor-notices.json")).unwrap();
    for served_account in [Some("7"), None] {
        if served_account.is_none() {
            std::fs::remove_file(server.config.state_dir.join("served-account.json")).unwrap();
        }
        assert_eq!(server.served_account().as_deref(), served_account);
        for case in vectors["cases"].as_array().unwrap() {
            let request = response(
                case["method"].as_str().unwrap(),
                case["uri"].as_str().unwrap(),
                case["credential"].as_str().unwrap(),
            );
            let (status, body) = call(&server, request).await;
            assert_eq!(status.as_u16(), case["status"].as_u64().unwrap() as u16, "{}", case["name"]);
            if case["method"] == "HEAD" {
                assert!(body.is_empty());
            }
            if let Some(ids) = case.get("ids") {
                let value: Value = serde_json::from_str(&body).unwrap();
                let notices = value["notices"].as_array().unwrap();
                assert_eq!(value["latest"], case["latest"]);
                let delivered: Vec<&Value> = notices.iter().map(|notice| &notice["id"]).collect();
                assert_eq!(json!(delivered), *ids);
                for notice in notices {
                    assert_eq!(notice["recipient"], case["recipient"]);
                    assert_eq!(notice["node"], "fixture-node");
                    assert_eq!(notice["severity"], "critical");
                    assert_eq!(notice["link"], "/status");
                    assert_eq!(notice["ring"], true);
                    assert!(notice["text"].as_str().unwrap().contains("backup"));
                }
            }
        }
    }

    let polls = ["sk-ragon-bk1", "sk-ragon-bk-other"].into_iter().cycle().take(8);
    let replies = futures::future::join_all(
        polls.map(|token| call(&server, response("GET", "/api/monitor/notices", token))),
    )
    .await;
    for (status, _) in replies {
        assert_eq!(status, StatusCode::OK);
    }

    std::fs::write(&db, "not a database").unwrap();
    let (status, body) = call(&server, response("GET", "/api/monitor/notices", "sk-ragon-bk1")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!body.contains("fixture.sqlite"));
}

#[tokio::test]
async fn a_binding_key_opens_the_bridges_own_calls_and_a_person_s_credential_does_not() {
    let (server, _dir) = server_for("binding").await;
    for (method, path) in [
        ("GET", "/api/airgapped"),
        ("GET", "/api/chat/settings"),
        ("GET", "/api/node/role"),
        ("GET", "/api/night/status"),
        ("GET", "/api/automations"),
        ("POST", "/api/automations"),
        ("GET", "/api/automations/reports"),
        ("PATCH", "/api/automations/daily"),
        ("DELETE", "/api/automations/daily"),
        ("POST", "/api/automations/daily/run"),
    ] {
        let mut builder = req(method, path).header(header::AUTHORIZATION, "Bearer sk-ragon-bk1");
        if method != "GET" {
            builder = builder.header(header::ORIGIN, "http://127.0.0.1:3100");
        }
        let (status, _) = call(&server, builder.body(Body::empty()).unwrap()).await;
        assert_ne!(status, StatusCode::UNAUTHORIZED, "{method} {path} with the binding key");
        for other in ["Bearer at1", "Bearer sk-ragon-own"] {
            let mut builder = req(method, path).header(header::AUTHORIZATION, other);
            if method != "GET" {
                builder = builder.header(header::ORIGIN, "http://127.0.0.1:3100");
            }
            let (status, _) = call(&server, builder.body(Body::empty()).unwrap()).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path} with {other}");
        }
    }
    let overlong_path = format!("/api/automations/{}", "a".repeat(129));
    for (method, path) in [
        ("GET", "/api/automations/runs"),
        ("POST", "/api/automations/runs/run-1/read"),
        ("POST", "/api/automations/runs/run-1/apply"),
        ("DELETE", "/api/automations/reports"),
        ("PATCH", "/api/automations/reports"),
        ("POST", "/api/automations/reports"),
        ("PATCH", "/api/automations/runs"),
        ("POST", "/api/automations/reports/run"),
        ("POST", "/api/automations/runs/run"),
        ("GET", "/api/automations/"),
        ("GET", "/api/automations/reports/"),
        ("PATCH", "/api/automations//daily"),
        ("PATCH", "/api/automations/daily/"),
        ("PATCH", "/api/automations/bad%20id"),
        ("POST", "/api/automations/daily//run"),
        ("PATCH", overlong_path.as_str()),
    ] {
        let mut builder = req(method, path).header(header::AUTHORIZATION, "Bearer sk-ragon-bk1");
        if method != "GET" {
            builder = builder.header(header::ORIGIN, "http://127.0.0.1:3100");
        }
        let (status, _) = call(&server, builder.body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path} stays closed to a binding key");
    }
    // The binding key still opens the voice upload, as the JWT does.
    let (status, _) = call(&server, req("POST", "/api/transcribe").header(header::AUTHORIZATION, "Bearer sk-ragon-bk1").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

/// A phone's `/push` and `/merge` (hub.rs `repo_confirm`, `repo_confirmed`) reach the checkout
/// routes with the binding key as a Bearer and no cookie: those four routes open to it, no other
/// `/api/repos/` route does, a person's credential never does, and a client cannot set the guard's
/// own marker header.
#[tokio::test]
async fn a_binding_key_opens_the_four_checkout_routes_of_push_and_merge_and_no_other() {
    let (server, _dir) = server_for("binding-repos").await;
    // Keep the forge service ready so these requests reach checkout lookup.
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let forge_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let forge = axum::Router::new().route("/api/v1/version", axum::routing::get(|| async { StatusCode::OK }));
        axum::serve(listener, forge).await.unwrap();
    });
    let config = Config { forge_url: Some(forge_url), ..server.config.clone() };
    ragon_web_server::auth::write_private(&config.state_dir.join(ragon_web_server::chat_repos::TOKEN_FILE), "fixture\n").unwrap();
    let server = Server::new(config).unwrap();
    let send = |method: &str, path: &str, auth: &str, forged: bool| {
        let mut builder = req(method, path).header(header::AUTHORIZATION, auth);
        if method != "GET" {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
        }
        if forged {
            builder = builder.header("x-ragon-binding-caller", "guess");
        }
        let body = if method == "GET" { Body::empty() } else { Body::from(json!({ "thread": "01234567", "confirm": "x" }).to_string()) };
        builder.body(body).unwrap()
    };
    // Each route answers its own status to the binding key: the handler ran (no checkout is open on
    // this node, so the checkout is null or the thread unknown), not just "not 401/403".
    for (method, path, expected) in [
        ("GET", "/api/repos/current?bridge=telegram&chat=1", StatusCode::OK),
        ("GET", "/api/repos/state?thread=01234567&intent=push", StatusCode::NOT_FOUND),
        ("POST", "/api/repos/push", StatusCode::NOT_FOUND),
        ("POST", "/api/repos/merge", StatusCode::NOT_FOUND),
    ] {
        let (status, body) = call(&server, send(method, path, "Bearer sk-ragon-bk1", false)).await;
        assert_eq!(status, expected, "{method} {path} with the binding key: {body}");
        let response: Value = serde_json::from_str(&body).unwrap();
        let expected_body = if expected == StatusCode::NOT_FOUND {
            json!({ "error": "no such checkout thread" })
        } else {
            json!({ "repo": null, "topic_repo_names": [], "checkout": null })
        };
        assert_eq!(response, expected_body, "{method} {path}");
        for other in ["Bearer at1", "Bearer sk-ragon-own"] {
            let (status, _) = call(&server, send(method, path, other, true)).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path} with {other}");
        }
    }
    for (method, path) in [
        ("GET", "/api/repos"),
        ("POST", "/api/repos/open"),
        ("POST", "/api/repos/off"),
        ("GET", "/api/repos/diff"),
        ("POST", "/api/repos/commit"),
        ("POST", "/api/repos/update"),
        ("POST", "/api/repos/pr"),
        ("POST", "/api/repos/main"),
        ("POST", "/api/repos/budget"),
        ("POST", "/api/repos/access"),
    ] {
        let (status, _) = call(&server, send(method, path, "Bearer sk-ragon-bk1", false)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path} stays closed to a binding key");
    }
}

/// The 0.9.10 regression: the accounts service says `binding_verified: false` for every session JWT
/// and every person's own key, and that is no refusal. A key in the binding namespace that no live
/// binding holds (`sk-ragon-unbound`: false; `sk-ragon-reserved-name`: no attestation) still opens
/// nothing: not the socket, not the bridge's calls, not a browser session.
#[tokio::test]
async fn a_session_jwt_is_not_refused_for_not_being_a_binding_and_an_unattested_binding_key_is() {
    let (server, _dir) = server_for("attest").await;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    server.login.register(1, tx);
    let (status, body) = call(&server, post_json("/api/auth/session", Some("at1"), json!({ "refresh_token": "rt1" }))).await;
    assert_eq!(status, StatusCode::OK, "the browser session: {body}");
    assert_eq!(serde_json::from_str::<Value>(rx.recv().await.unwrap().to_text().unwrap()).unwrap()["params"]["accessToken"], "at1");
    for token in ["at1", "sk-ragon-own"] {
        let (status, _) = call(&server, req("POST", "/api/transcribe").header(header::AUTHORIZATION, format!("Bearer {token}")).body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{token} opens the voice upload");
    }
    for token in ["sk-ragon-unbound", "sk-ragon-reserved-name"] {
        let bearer = format!("Bearer {token}");
        for (method, path) in [
            ("GET", "/ws"),
            ("GET", "/ws/answers"),
            ("POST", "/api/transcribe"),
            ("GET", "/api/ask/files"),
            ("GET", "/api/airgapped"),
            ("GET", "/api/chat/settings"),
            ("GET", "/api/node/role"),
            ("GET", "/api/night/status"),
            ("GET", "/api/automations"),
            ("GET", "/api/automations/reports"),
            ("PATCH", "/api/automations/daily"),
            ("POST", "/api/automations/daily/run"),
        ] {
            let (status, _) = call(&server, req(method, path).header(header::AUTHORIZATION, bearer.as_str()).body(Body::empty()).unwrap()).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path} with {token}");
        }
        let (status, _) = call(&server, post_json("/api/auth/session", Some(token), json!({ "refresh_token": "rt1" }))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "a browser session for {token}");
        assert!(server.login.verify(token).await.is_none(), "{token}");
    }
}

/// Once the home is signed in to another primary, the bridges set up at this one stop: a binding key, a
/// Signal bridge's device cookie and a socket that is open. The person's own sign-in here stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_bridge_set_up_at_this_primary_stops_once_the_home_belongs_to_another() {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

    let (server, dir) = server_for("replaced").await;
    own_primary::runs_on(&server, &dir.0);
    let home = server.config.codex_home.clone();
    let (_, device) = ragon_web_server::auth::add_device(&server.config.state_dir, "signal-bridge").unwrap();
    let ask = async |path: &str, name: header::HeaderName, value: &str| call(&server, req("GET", path).header(name, value).body(Body::empty()).unwrap()).await;
    let cookie = format!("{}={device}", ragon_web_server::auth::DEVICE_COOKIE);
    let bridges = [(header::AUTHORIZATION, "Bearer sk-ragon-bk1"), (header::COOKIE, cookie.as_str())];
    let open = async || {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = server::router(server.clone()).into_make_service_with_connect_info::<std::net::SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, app).await });
        let mut upgrade = format!("ws://{HOST}/ws").into_client_request().unwrap();
        upgrade.headers_mut().insert(header::ORIGIN, format!("http://{HOST}").parse().unwrap());
        upgrade.headers_mut().insert(header::AUTHORIZATION, "Bearer sk-ragon-bk1".parse().unwrap());
        tokio_tungstenite::client_async(upgrade, tokio::net::TcpStream::connect(addr).await.unwrap()).await
    };

    own_primary::sign_in(&dir.0, &home, "7", "at1");
    let mut live = open().await.expect("a bridge of this primary").0;
    let own = std::fs::read_to_string(home.join("primary.json")).unwrap();
    let served = async |why: &str, expected: bool| {
        for (name, value) in &bridges {
            for path in ["/ws", "/api/chat/settings"] {
                let (status, body) = ask(path, name.clone(), value).await;
                assert_eq!(status != StatusCode::FORBIDDEN, expected, "{why}: {path} {name}: {status} {body}");
                assert_eq!(body.contains("set_up_elsewhere"), !expected, "{why}: {path} {name}: {body}");
            }
            assert_eq!(ask("/api/airgapped", name.clone(), value).await.0, StatusCode::OK, "{why}: whether it may speak");
            let (status, role) = ask("/api/node/role", name.clone(), value).await;
            assert!(status == StatusCode::OK && role.contains(r#""role""#), "{why}: whether it may connect to say so, {name}: {status} {role}");
        }
        assert_ne!(ask("/ws", header::AUTHORIZATION, "Bearer at1").await.0, StatusCode::FORBIDDEN, "{why}: the person");
    };
    served("signed in here", true).await;
    for (why, record) in [
        ("another primary", own.replace(own_primary::OWN, own_primary::OTHER)),
        ("another authority under this name", own.replace(&own_primary::authority(&dir.0), &"ab".repeat(32))),
        ("a record that names nobody", "{".to_string()),
    ] {
        assert_ne!(record, own);
        std::fs::write(home.join("primary.json"), record).unwrap();
        served(why, false).await;
        assert!(open().await.is_err(), "{why}: no new socket");
    }
    let _ = live.send(Message::text(json!({ "call": 1, "message": { "type": "work/airgapped" } }).to_string())).await;
    if let Some(Ok(Message::Text(told))) = tokio::time::timeout(std::time::Duration::from_secs(10), live.next()).await.unwrap() {
        assert!(told.contains("error"), "{told}");
    }
    std::fs::write(home.join("primary.json"), own).unwrap();
    served("signed in here again", true).await;
    // A node that cannot say whose it is cannot say that the home is still its own.
    let id = dir.0.join(".config/dreamference/node-id");
    let known = std::fs::read_to_string(&id).unwrap();
    std::fs::write(&id, "").unwrap();
    served("a node without a readable id", false).await;
    std::fs::write(&id, known).unwrap();
    served("a node with its id again", true).await;
    std::fs::remove_file(home.join("primary.json")).unwrap();
    served("no record", true).await;
}

/// A phone bridge's binding key opens `/ws/answers` as it opens `/ws`, held to the answers-only
/// profile there (GR-9). A person's credential has only `/ws`, and a bridge of another account is told
/// so on both.
#[tokio::test(flavor = "multi_thread")]
async fn a_binding_key_opens_the_answers_only_socket_and_a_persons_credential_does_not() {
    use futures::SinkExt;
    use futures::StreamExt;
    use tokio_tungstenite::tungstenite::{Error, Message, client::IntoClientRequest};

    let (server, _dir) = server_for("answers-binding").await;
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = server::router(server.clone()).into_make_service_with_connect_info::<std::net::SocketAddr>();
    let serving = tokio::spawn(async move { axum::serve(listener, app).await });
    let open = async |path: &str, token: &str| {
        let mut upgrade = format!("ws://{HOST}{path}").into_client_request().unwrap();
        upgrade.headers_mut().insert(header::ORIGIN, format!("http://{HOST}").parse().unwrap());
        upgrade.headers_mut().insert(header::AUTHORIZATION, format!("Bearer {token}").parse().unwrap());
        let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        match tokio_tungstenite::client_async(upgrade, tcp).await {
            Ok((socket, _)) => Ok(socket),
            Err(Error::Http(response)) => Err((response.status().as_u16(), String::from_utf8_lossy(response.body().as_deref().unwrap_or_default()).into_owned())),
            Err(err) => panic!("{path} {token}: {err}"),
        }
    };
    assert!(open("/ws", "sk-ragon-bk1").await.is_ok());
    let mut answers = open("/ws/answers", "sk-ragon-bk1").await.expect("the binding key opens the answers-only socket");
    // The profile refuses what goes to the app-server, so one must be there; this one says nothing.
    std::fs::create_dir_all(server.config.socket.parent().unwrap()).unwrap();
    let app_server = ragon_web_server::app_server::TestListener::bind(&server.config.socket).unwrap();
    let silent = tokio::spawn(async move {
        let stream = app_server.accept().await.unwrap();
        let mut link = tokio_tungstenite::accept_async(stream).await.unwrap();
        while let Some(Ok(_)) = link.next().await {}
    });
    let mut say = async |call: u32, message: Value| {
        answers.send(Message::text(json!({ "call": call, "message": message }).to_string())).await.unwrap();
        loop {
            let frame = tokio::time::timeout(std::time::Duration::from_secs(10), answers.next()).await.unwrap().unwrap().unwrap();
            if let Message::Text(text) = frame
                && let Ok(answer) = serde_json::from_str::<Value>(&text)
                && answer["answer"] == call
            {
                break answer;
            }
        }
    };
    let started = say(1, json!({ "type": "work/start" })).await;
    assert!(started.get("error").is_none(), "{started}");
    let refused = say(2, json!({ "type": "work/send", "message": { "id": 1, "method": "thread/turns/list", "params": { "threadId": "t" } } })).await;
    assert!(refused["error"].as_str().is_some_and(|error| error.contains("answers-only")), "{refused}");
    for person in ["at1", "sk-ragon-own"] {
        assert!(open("/ws", person).await.is_ok(), "{person} has /ws");
        assert_eq!(open("/ws/answers", person).await.err().map(|(status, _)| status), Some(403), "{person}");
    }
    for path in ["/ws", "/ws/answers"] {
        let (status, body) = open(path, "sk-ragon-bk-other").await.err().expect("a bridge of another account");
        assert_eq!(status, 403, "{path}: {body}");
        assert!(body.contains("wrong_account"), "{path}: {body}");
    }
    // Both open sockets end with the key: on their next message, or while idle.
    let mut idle = open("/ws/answers", "sk-ragon-bk1").await.unwrap();
    let mut own = open("/ws", "sk-ragon-bk1").await.unwrap();
    std::fs::write(server.config.state_dir.join("served-account.json"), r#"{"user_id": "8", "username": "other"}"#).unwrap();
    let ended = say(3, json!({ "type": "work/start" })).await;
    assert!(ended.get("error").is_some(), "{ended}");
    let _ = own.send(Message::text(json!({ "call": 4, "message": { "type": "work/airgapped" } }).to_string())).await;
    // The look at an idle socket may close it before the message is read.
    if let Some(Ok(Message::Text(told))) = tokio::time::timeout(std::time::Duration::from_secs(10), own.next()).await.unwrap() {
        assert!(told.contains("error"), "{told}");
    }
    let closed = tokio::time::timeout(std::time::Duration::from_secs(40), async { while let Some(Ok(_)) = idle.next().await {} }).await;
    assert!(closed.is_ok(), "an idle socket ends too");
    serving.abort();
    silent.abort();
}

/// A paired device's scope holds for a socket that a person's Bearer opened beside its cookie.
#[tokio::test(flavor = "multi_thread")]
async fn a_bearer_beside_a_device_cookie_keeps_the_devices_scope() {
    use futures::SinkExt;
    use futures::StreamExt;
    use ragon_web_server::auth;
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

    let (server, _dir) = server_for("beside").await;
    let state = &server.config.state_dir;
    std::fs::create_dir_all(server.config.socket.parent().unwrap()).unwrap();
    let app_server = ragon_web_server::app_server::TestListener::bind(&server.config.socket).unwrap();
    let silent = tokio::spawn(async move {
        let mut link = tokio_tungstenite::accept_async(app_server.accept().await.unwrap()).await.unwrap();
        while let Some(Ok(_)) = link.next().await {}
    });
    let (id, token) = auth::add_device(state, "signal-bridge").unwrap();
    auth::set_scope(state, &id, auth::Scope::Watch).unwrap();
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = server::router(server.clone()).into_make_service_with_connect_info::<std::net::SocketAddr>();
    let serving = tokio::spawn(async move { axum::serve(listener, app).await });
    // The cookie is no use to `guard` as a browser device's, so the Bearer opens the socket.
    let devices = std::fs::read_to_string(state.join("devices.json")).unwrap();
    let as_browser = devices.replace(r#""bridge""#, r#""browser""#);
    assert_ne!(devices, as_browser);
    std::fs::write(state.join("devices.json"), as_browser).unwrap();
    let mut upgrade = format!("ws://{HOST}/ws").into_client_request().unwrap();
    upgrade.headers_mut().insert(header::ORIGIN, format!("http://{HOST}").parse().unwrap());
    upgrade.headers_mut().insert(header::AUTHORIZATION, "Bearer at1".parse().unwrap());
    upgrade.headers_mut().insert(header::COOKIE, format!("{}={token}", auth::DEVICE_COOKIE).parse().unwrap());
    let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let (mut socket, _) = tokio_tungstenite::client_async(upgrade, tcp).await.unwrap();
    let mut say = async |call: u32, message: Value| {
        socket.send(Message::text(json!({ "call": call, "message": message }).to_string())).await.unwrap();
        loop {
            let frame = tokio::time::timeout(std::time::Duration::from_secs(10), socket.next()).await.unwrap().unwrap().unwrap();
            if let Message::Text(text) = frame
                && let Ok(answer) = serde_json::from_str::<Value>(&text)
                && answer["answer"] == call
            {
                break answer;
            }
        }
    };
    let started = say(1, json!({ "type": "work/start" })).await;
    assert!(started.get("error").is_none(), "{started}");
    let refused = say(2, json!({ "type": "work/send", "message": { "id": 1, "method": "thread/start", "params": { "prompt": "ask" } } })).await;
    assert!(refused["error"].as_str().is_some_and(|error| error.contains("watch threads only")), "{refused}");
    auth::revoke_device(state, &id).unwrap();
    // The server may meet the revocation in its own periodic look at the device before it reads this
    // message, and then it ends the socket: a close with the message unread resets the connection, so the
    // peer sees an end and no answer (bug #4285). Either end is right; an answer that allows the request is not.
    let sent = socket.send(Message::text(json!({ "call": 3, "message": { "type": "work/airgapped" } }).to_string())).await;
    let mut answered = None;
    if sent.is_ok() {
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(10), socket.next()).await.expect("the socket neither answers nor ends") {
                Some(Ok(Message::Text(text))) => {
                    if let Ok(answer) = serde_json::from_str::<Value>(&text)
                        && answer["answer"] == 3
                    {
                        answered = Some(answer);
                        break;
                    }
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                Some(Ok(_)) => {}
            }
        }
    }
    if let Some(answer) = answered {
        assert!(answer.get("result").is_none(), "a request after the revocation is allowed: {answer}");
        assert!(answer["error"].as_str().is_some_and(|error| error.contains("revoked")), "{answer}");
    }
    serving.abort();
    silent.abort();
}

#[tokio::test]
async fn a_server_that_serves_one_account_refuses_every_other_account() {
    let (server, _dir) = server_for("served").await;
    for path in ["/ws", "/ws/answers", "/api/transcribe"] {
        let method = if path.starts_with("/ws") { "GET" } else { "POST" };
        let (status, _) = call(&server, req(method, path).header(header::AUTHORIZATION, "Bearer bt1").body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}: another account");
    }
    let (status, _) = call(&server, req("POST", "/api/transcribe").header(header::AUTHORIZATION, "Bearer at1").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "the served account");
    // Another account's session is never handed to this server's app-server.
    let (status, _) = call(&server, post_json("/api/auth/session", Some("bt1"), json!({ "refresh_token": "x" }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(&server, post_json("/api/auth/session", Some("at1"), json!({ "refresh_token": "rt1" }))).await;
    assert_eq!(status, StatusCode::OK);
    // Nor can another account sign this server's tabs out.
    let (status, _) = call(&server, req("DELETE", "/api/auth/session").header(header::AUTHORIZATION, "Bearer bt1").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(server.login.has_session());
}

/// The refusal of a binding key names the key's own account, so its bridge can tell when that one is served. It
/// never names the account that is served, and nobody but a binding key's bridge is told anything (bug #6912).
#[tokio::test]
async fn a_refused_binding_key_is_told_its_own_account_and_no_other() {
    let (server, dir) = server_without_account("refused-name").await;
    own_primary::runs_on(&server, &dir.0);
    let answer = async |path: &str, token: &str| {
        let request = req("GET", path).header(header::AUTHORIZATION, format!("Bearer {token}")).body(Body::empty()).unwrap();
        let response = server::router(server.clone()).oneshot(request).await.unwrap();
        let account = response.headers().get("x-ragon-refused-account").map(|value| value.to_str().unwrap().to_string());
        (response.status(), account)
    };
    for path in ["/ws", "/ws/answers"] {
        assert_eq!(answer(path, "sk-ragon-bk1").await, (StatusCode::FORBIDDEN, Some("7".into())), "{path}: nobody is served");
    }
    own_primary::sign_in(&dir.0, &server.config.codex_home, "7", "at1");
    for path in ["/ws", "/ws/answers"] {
        assert_eq!(answer(path, "sk-ragon-bk-other").await, (StatusCode::FORBIDDEN, Some("8".into())), "{path}: user 7 is served");
        for token in ["bt1", "sk-ragon-nobody"] {
            assert_eq!(answer(path, token).await, (StatusCode::UNAUTHORIZED, None), "{path}: {token}");
        }
    }
}

/// A phone bridge's binding key of an account this server does not serve is told so on every call of
/// a bridge, whoever is served: another person, a service key, nobody. It may still read the user level that
/// says whether it may speak. A server that cannot tell, because its own store or the accounts service
/// does not answer, says 401: that ends no bridge. A person's sign-in keeps the 401.
#[tokio::test]
async fn a_bridge_of_an_account_that_is_not_served_is_told_so_whoever_is_served() {
    let (server, dir) = server_without_account("unserved").await;
    own_primary::runs_on(&server, &dir.0);
    let home = server.config.codex_home.clone();
    let named = server.config.state_dir.join("served-account.json");
    std::fs::create_dir_all(&server.config.state_dir).unwrap();
    let ask = async |server: &Arc<Server>, method: &str, path: &str, token: &str| {
        call(server, req(method, path).header(header::AUTHORIZATION, format!("Bearer {token}")).body(Body::empty()).unwrap()).await
    };
    let calls = [("GET", "/ws"), ("GET", "/ws/answers"), ("GET", "/api/chat/settings"), ("GET", "/api/bridge/conversation"), ("GET", "/api/airgapped?thread=t"), ("POST", "/api/transcribe")];
    let told = async |why: &str, token: &str| {
        for (method, path) in calls {
            let (status, body) = ask(&server, method, path, token).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{why}: {path} {token}: {body}");
            assert!(body.contains("wrong_account"), "{why}: {path} {token}: {body}");
        }
        assert_eq!(ask(&server, "GET", "/api/airgapped", token).await.0, StatusCode::OK, "{why}: whether it may speak");
        assert_eq!(ask(&server, "GET", "/api/node/role", token).await.0, StatusCode::OK, "{why}: whether it may connect to say so");
        assert_eq!(ask(&server, "GET", "/ws", "sk-ragon-nobody").await.0, StatusCode::UNAUTHORIZED, "{why}: an unknown key");
    };
    let refused = async |server: &Arc<Server>, why: &str, token: &str| {
        for (method, path) in calls {
            let (status, body) = ask(server, method, path, token).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{why}: {path} {token}: {body}");
        }
    };

    own_primary::sign_in(&dir.0, &home, "7", "at1");
    assert_ne!(ask(&server, "GET", "/ws", "sk-ragon-bk1").await.0, StatusCode::FORBIDDEN, "its own account");
    told("another account", "sk-ragon-bk-other").await;

    // The home changes to a service key of the same primary.
    let key = "sk-ragon-service";
    let mark: String = <sha2::Sha256 as sha2::Digest>::digest(format!("ragon api key\0{key}"))[..16].iter().map(|byte| format!("{byte:02x}")).collect();
    let mut record: Value = serde_json::from_slice(&std::fs::read(home.join("primary.json")).unwrap()).unwrap();
    record["kind"] = json!("key");
    record["key_mark"] = json!(mark);
    std::fs::write(home.join("primary.json"), record.to_string()).unwrap();
    std::fs::write(home.join("auth.json"), json!({ "auth_mode": "apikey", "OPENAI_API_KEY": key }).to_string()).unwrap();
    told("a service key", "sk-ragon-bk1").await;
    assert_eq!(ask(&server, "GET", "/ws", "at1").await.0, StatusCode::UNAUTHORIZED, "the person");

    // The home is signed out.
    std::fs::remove_file(home.join("primary.json")).unwrap();
    std::fs::remove_file(home.join("auth.json")).unwrap();
    told("nobody", "sk-ragon-bk1").await;
    assert_eq!(ask(&server, "GET", "/ws", "at1").await.0, StatusCode::UNAUTHORIZED, "the person");

    // What names the account cannot be read, or says nothing that can be read.
    std::fs::create_dir(&named).unwrap();
    refused(&server, "a store that does not answer", "sk-ragon-bk1").await;
    std::fs::remove_dir(&named).unwrap();
    std::fs::write(&named, "{").unwrap();
    refused(&server, "a file cut short", "sk-ragon-bk1").await;
    std::fs::remove_file(&named).unwrap();
    std::fs::create_dir(home.join("primary.json")).unwrap();
    refused(&server, "a record that does not open", "sk-ragon-bk1").await;

    // The accounts service does not answer.
    let (alone, _alone) = server_at("unserved-alone", "127.0.0.1:1".to_string()).await;
    refused(&alone, "no accounts service", "sk-ragon-bk1").await;
}

#[tokio::test]
async fn a_home_with_no_account_takes_the_first_sign_in_from_this_machine_only() {
    let (server, _dir) = server_without_account("claim").await;
    // A valid token opens nothing while the home names no account.
    let (status, _) = call(&server, req("POST", "/api/transcribe").header(header::AUTHORIZATION, "Bearer at1").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // A sign-in from elsewhere (no session of this machine, no paired device) does not claim it.
    let (status, _) = call(&server, post_json("/api/auth/session", Some("bt1"), json!({ "refresh_token": "x" }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(server.served_account(), None);
    // From this machine's own session (`ragon web open`), the first sign-in names the account.
    let cookie = format!("{}={}", ragon_web_server::auth::SESSION_COOKIE, server.mint_internal_session());
    let request = req("POST", "/api/auth/session")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer at1")
        .header(header::COOKIE, cookie)
        .body(Body::from(json!({ "refresh_token": "rt1" }).to_string()))
        .unwrap();
    let (status, body) = call(&server, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(server.served_account().as_deref(), Some("7"));
    let (status, _) = call(&server, req("POST", "/api/transcribe").header(header::AUTHORIZATION, "Bearer at1").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "the named account opens it");
    let (status, _) = call(&server, req("POST", "/api/transcribe").header(header::AUTHORIZATION, "Bearer bt1").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "the next account is refused");
}

fn pair_form(code: &str, name: &str) -> Request<Body> {
    req("POST", "/pair")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(format!("code={code}&name={name}")))
        .unwrap()
}

#[tokio::test]
async fn a_signal_bridge_does_not_pair_as_a_device_on_a_home_with_an_account() {
    // Stale under web sign-in ruling A1 (no pairing of any kind): `POST /pair` is gone, so neither a
    // bridge nor a browser pairs with a valid code, on a home with an account or without one.
    for (server, _dir) in [server_for("pairbridge").await, server_without_account("pairbridge-off").await] {
        let code = ragon_web_server::auth::issue_pairing_code(&server.config.state_dir).unwrap();
        for name in ["signal-bridge", "signal-work", "phone"] {
            let response = server::router(server.clone()).oneshot(pair_form(&code, name)).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{name}");
            assert!(response.headers().get(header::SET_COOKIE).is_none(), "{name}: no cookie");
        }
        assert!(ragon_web_server::auth::load_devices(&server.config.state_dir).is_empty(), "no device paired");
    }
}

#[test]
fn the_served_account_is_the_file_s_else_the_bound_sign_in_s() {
    let dir = fresh_dir("served-in");
    let (state, home) = (dir.join("state"), dir.join("home"));
    std::fs::create_dir_all(&state).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let _scratch = Scratch(dir);
    assert_eq!(server::served_account_in(&state, &home), None);
    // An older file, or a sign-in without the record of its primary, names nobody.
    std::fs::write(home.join("auth.json"), r#"{"version":2,"active":"n1","entries":{"n1":{"tokens":{"account_id":"u-0"}}}}"#).unwrap();
    assert_eq!(server::served_account_in(&state, &home), None);
    own_primary::sign_in_to(&home, (own_primary::OTHER, &"ab".repeat(32)), "u-1", "t");
    assert_eq!(server::served_account_in(&state, &home).as_deref(), Some("u-1"));
    let record = std::fs::read(home.join("primary.json")).unwrap();
    std::fs::remove_file(home.join("primary.json")).unwrap();
    assert_eq!(server::served_account_in(&state, &home), None);
    std::fs::write(home.join("primary.json"), record).unwrap();
    std::fs::write(state.join("served-account.json"), r#"{"user_id":"u-2","username":"x"}"#).unwrap();
    assert_eq!(server::served_account_in(&state, &home).as_deref(), Some("u-2"));
}

#[tokio::test]
async fn a_bound_bridge_keeps_its_conversation_in_the_account_s_home() {
    let (server, _dir) = server_for("bridgeconv").await;
    let get = |token: &str| req("GET", "/api/bridge/conversation").header(header::AUTHORIZATION, format!("Bearer {token}")).body(Body::empty()).unwrap();
    let (status, body) = call(&server, get("sk-ragon-bk1")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["conversation"], Value::Null, "nothing stored yet");
    let stored = json!({ "current": "t-1", "recent": [{ "id": "t-0" }], "seen": [5, 6] });
    let (status, body) = call(&server, post_json("/api/bridge/conversation", Some("sk-ragon-bk1"), stored.clone())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, body) = call(&server, get("sk-ragon-bk1")).await;
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["conversation"], stored);
    let file = server.config.codex_home.join("chat").join("bridges").join("bridge-0123456789abcdef.json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    // A person's credential (JWT or own key) and another account's open nothing of it.
    for other in ["at1", "sk-ragon-own", "bt1"] {
        let (status, _) = call(&server, get(other)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{other}");
        let (status, _) = call(&server, post_json("/api/bridge/conversation", Some(other), json!({}))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{other}");
    }
    let (status, _) = call(&server, post_json("/api/bridge/conversation", Some("sk-ragon-bk1"), json!([1, 2]))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "only an object");
}

#[tokio::test]
async fn signin_script_and_v1_access_routes_sign_in_refresh_attach_and_approve_device() {
    let (server, _dir) = server_for("v1-access").await;
    let (_, script) = call(&server, req("GET", "/signin.js").body(Body::empty()).unwrap()).await;
    assert!(script.contains("/api/admin/v1/access"), "signin.js uses /api/admin/v1/access");
    assert!(!script.contains("/api/auth/"), "signin.js must not call legacy /api/auth/*");

    let (st_create, body_create) = call(
        &server,
        post_json(
            "/api/admin/v1/access/logins",
            None,
            json!({ "username": "ann", "password": "pw", "create": true }),
        ),
    )
    .await;
    assert_eq!(st_create, StatusCode::FORBIDDEN, "{body_create}");
    let create_json: Value = serde_json::from_str(&body_create).unwrap();
    assert_eq!(create_json["error_description"], FIRST_ELSEWHERE);
    assert_eq!(create_json["error"]["message"], FIRST_ELSEWHERE);

    let (st_login, body_login) = call(
        &server,
        post_json(
            "/api/admin/v1/access/logins",
            None,
            json!({ "username": "ann", "password": "pw" }),
        ),
    )
    .await;
    assert_eq!(st_login, StatusCode::OK, "{body_login}");
    let creds: Value = serde_json::from_str(&body_login).unwrap();
    assert_eq!(creds["access_token"], "at1");
    assert_eq!(creds["refresh_token"], "rt1");
    assert_eq!(creds["token_type"], "Bearer");

    let (st_ref, body_ref) = call(
        &server,
        post_json(
            "/api/admin/v1/access/refresh",
            None,
            json!({ "refresh_token": "rt1" }),
        ),
    )
    .await;
    assert_eq!(st_ref, StatusCode::OK, "{body_ref}");
    assert_eq!(serde_json::from_str::<Value>(&body_ref).unwrap()["access_token"], "at2");

    let (st_sess, body_sess) = call(
        &server,
        post_json(
            "/api/admin/v1/access/session",
            Some("at1"),
            json!({ "refresh_token": "rt1" }),
        ),
    )
    .await;
    assert_eq!(st_sess, StatusCode::OK, "{body_sess}");
    assert_eq!(serde_json::from_str::<Value>(&body_sess).unwrap()["state"], "attached");

    let (st_dev, body_dev) = call(
        &server,
        post_json(
            "/api/admin/v1/access/device-approvals",
            Some("at1"),
            json!({ "user_code": "ABCD1234" }),
        ),
    )
    .await;
    assert_eq!(st_dev, StatusCode::OK, "{body_dev}");
    assert_eq!(serde_json::from_str::<Value>(&body_dev).unwrap()["state"], "approved");

    // The page's Deny posts the same route with a decision; it is passed on, not rejected.
    let (st_deny, body_deny) = call(
        &server,
        post_json(
            "/api/admin/v1/access/device-approvals",
            Some("at1"),
            json!({ "user_code": "ABCD1234", "decision": "deny" }),
        ),
    )
    .await;
    assert_eq!(st_deny, StatusCode::OK, "{body_deny}");
    let denied: Value = serde_json::from_str(&body_deny).unwrap();
    assert_eq!((denied["state"].as_str(), denied["approved"].as_bool()), (Some("denied"), Some(false)));
    let (st_check, body_check) = call(
        &server,
        post_json(
            "/api/admin/v1/access/device-approvals",
            Some("at1"),
            json!({ "user_code": "ABCD1234", "decision": "check" }),
        ),
    )
    .await;
    assert_eq!(st_check, StatusCode::OK, "{body_check}");
    let checked: Value = serde_json::from_str(&body_check).unwrap();
    assert_eq!((checked["state"].as_str(), checked["client"].as_str(), checked["machine"].as_str()), (Some("checked"), Some("Codex"), Some("peer-named")));
    let (st_bad, _) = call(
        &server,
        post_json(
            "/api/admin/v1/access/device-approvals",
            Some("at1"),
            json!({ "user_code": "ABCD1234", "decision": "maybe" }),
        ),
    )
    .await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);

    let del_req = req("DELETE", "/api/admin/v1/access/session")
        .header(header::AUTHORIZATION, "Bearer at1")
        .body(Body::empty())
        .unwrap();
    let (st_out, body_out) = call(&server, del_req).await;
    assert_eq!(st_out, StatusCode::OK, "{body_out}");
    assert_eq!(serde_json::from_str::<Value>(&body_out).unwrap()["state"], "signed_out");
}

/// The browser's three refresh routes, each asked to renew with `token`.
fn refresh_routes(token: &str) -> [(&'static str, &'static str, Value); 3] {
    [
        ("page", "/api/auth/refresh", json!({ "refresh_token": token })),
        ("access", "/api/admin/v1/access/refresh", json!({ "refresh_token": token })),
        ("account", "/api/admin/v1/account/token", json!({ "grant_type": "refresh_token", "refresh_token": token })),
    ]
}

/// A session handed over with rt1 that the app-server renewed `times`, against the reuse rule.
async fn handed_over_and_refreshed(tag: &str, times: u64) -> (Arc<Server>, Arc<Rotation>, Scratch) {
    let rotation = Rotation::new();
    let (server, dir) = server_for_at(tag, accounts_with(Some(rotation.clone())).await).await;
    let (status, _) = call(&server, post_json("/api/auth/session", Some("at1"), json!({ "refresh_token": "rt1" }))).await;
    assert_eq!(status, StatusCode::OK);
    for n in 0..times {
        assert_eq!(server.login.refresh_answer(json!(n)).await["result"]["accessToken"], format!("at{}", n + 2));
    }
    (server, rotation, dir)
}

/// `post_json` from a browser that sends `cookie`.
fn from_browser(uri: &str, cookie: &str, body: Value) -> Request<Body> {
    let mut request = post_json(uri, None, body);
    request.headers_mut().insert(header::COOKIE, cookie.parse().unwrap());
    request
}

/// Signs a browser in with rt1 over `uri` and returns the cookie the hand-over gave it.
async fn handed_over_with_cookie(tag: &str, uri: &str) -> (Arc<Server>, Arc<Rotation>, String, Scratch) {
    let rotation = Rotation::new();
    let (server, dir) = server_for_at(tag, accounts_with(Some(rotation.clone())).await).await;
    let answer = server::router(server.clone()).oneshot(post_json(uri, Some("at1"), json!({ "refresh_token": "rt1" }))).await.unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    let set = answer.headers()[header::SET_COOKIE].to_str().unwrap().to_string();
    for attribute in ["HttpOnly", "SameSite=Strict", "Path=/"] {
        assert!(set.split("; ").any(|part| part == attribute), "the cookie lacks {attribute}");
    }
    let cookie = set.split(';').next().unwrap().to_string();
    assert!(cookie.starts_with(&format!("{}=", server::HANDOFF_COOKIE)));
    (server, rotation, cookie, dir)
}

/// The refresh token of a token set in `body`.
fn refresh_token(body: &str) -> String {
    serde_json::from_str::<Value>(body).unwrap()["refresh_token"].as_str().unwrap().to_string()
}

/// The browser that gave the session and the app-server refresh in turn for as long as they like,
/// however far apart: the browser always asks with the token it was last given, and the app-server
/// may have renewed it many times and long ago.
#[tokio::test]
async fn a_browser_and_the_app_server_that_refresh_in_turn_stay_signed_in() {
    for hand_over in ["/api/auth/session", "/api/admin/v1/access/session"] {
        for (at, (tag, uri, _)) in refresh_routes("").into_iter().enumerate() {
            let said = format!("{hand_over} {uri}");
            let (server, rotation, cookie, _dir) = handed_over_with_cookie(&format!("turn-{}-{tag}", hand_over.len()), hand_over).await;
            let mut held = "rt1".to_string();
            let mut current = 1;
            for renewals in [1, 2, 0, 3] {
                for _ in 0..renewals {
                    current += 1;
                    assert_eq!(server.login.refresh_answer(json!(1)).await["result"]["accessToken"], format!("at{current}"), "{said}");
                    rotation.now.fetch_add(31, Ordering::Relaxed);
                }
                let (status, body) = call(&server, from_browser(uri, &cookie, refresh_routes(&held)[at].2.clone())).await;
                assert_eq!(status, StatusCode::OK, "{said}: {body}");
                current += 1;
                held = refresh_token(&body);
                assert_eq!(held, format!("rt{current}"), "{said}");
                rotation.now.fetch_add(31, Ordering::Relaxed);
            }
            assert!(server.login.has_session(), "{said}");
        }
    }
}

/// `ragon web` started anew on the same home, with the same accounts service.
async fn started_anew(server: Arc<Server>, dir: &Scratch) -> Arc<Server> {
    let accounts_addr = server.config.accounts_addr.clone();
    drop(server);
    Server::new(Config { accounts_addr, ..Config::for_test(&dir.0, dir.0.join("home"), 3100) }).unwrap()
}

/// The app-server renews the session twice, the second time long after the first.
async fn renewed_twice(server: &Arc<Server>, rotation: &Rotation) {
    for n in [2, 3] {
        assert_eq!(server.login.refresh_answer(json!(n)).await["result"]["accessToken"], format!("at{n}"));
        rotation.now.fetch_add(31, Ordering::Relaxed);
    }
}

/// The app-server renewed the session past the token the browser holds, then `ragon web` was started
/// anew: the browser still renews, and its session works.
#[tokio::test]
async fn handed_over_browser_can_renew_after_web_restart() {
    for (tag, uri, request) in refresh_routes("rt1") {
        let (server, rotation, cookie, dir) = handed_over_with_cookie(&format!("anew-{tag}"), "/api/auth/session").await;
        renewed_twice(&server, &rotation).await;
        let server = started_anew(server, &dir).await;
        let (status, body) = call(&server, from_browser(uri, &cookie, request)).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        assert_eq!(refresh_token(&body), "rt4", "{uri}");
        assert_eq!(rotation.sent(), ["rt1", "rt2", "rt3"], "{uri}");
        assert_eq!(hand_over(&server, "/api/auth/session", "at4", &cookie).await.0, StatusCode::OK, "{uri}");
        assert!(server.login.has_session(), "{uri}");
    }
}

/// The same account signs in from another browser: the first one still renews, and the app-server stays
/// with the later sign-in.
#[tokio::test]
async fn handed_over_browser_can_renew_after_another_browsers_sign_in() {
    for (tag, uri, request) in refresh_routes("rt1") {
        let (server, rotation, cookie, _dir) = handed_over_with_cookie(&format!("second-{tag}"), "/api/auth/session").await;
        renewed_twice(&server, &rotation).await;
        let second = post_json("/api/auth/session", Some("at9"), json!({ "refresh_token": "second" }));
        assert_eq!(call(&server, second).await.0, StatusCode::OK, "{uri}");
        let (status, body) = call(&server, from_browser(uri, &cookie, request)).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        assert_eq!(refresh_token(&body), "rt4", "{uri}");
        let (tx, mut told) = tokio::sync::mpsc::unbounded_channel();
        server.login.register(1, tx);
        let told: Value = serde_json::from_str(told.try_recv().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(told["params"]["accessToken"], "at9", "{uri}");
    }
}

fn sign_ins_file(dir: &Scratch) -> PathBuf {
    dir.0.join("home/web/sign-ins/browsers.json")
}

/// A sandboxed command can read the state folder: the file has no token and no cookie in it.
#[tokio::test]
async fn the_kept_sign_ins_hold_no_credential_and_are_the_owners_alone() {
    let (server, rotation, cookie, dir) = handed_over_with_cookie("sealed", "/api/auth/session").await;
    renewed_twice(&server, &rotation).await;
    let file = sign_ins_file(&dir);
    let kept: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!((kept.as_array().unwrap().len(), &kept[0]["account"]), (1, &json!("7")));
    let secret = cookie.split('=').nth(1).unwrap();
    let sealed: Vec<u8> = serde_json::from_value(kept[0]["sealed"].clone()).unwrap();
    for text in [kept.to_string(), String::from_utf8_lossy(&sealed).into_owned()] {
        assert!(!["rt1", "rt2", "rt3", secret].iter().any(|held| text.contains(held)), "a credential is on disk");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

/// After a restart the cookie and the token are asked for as before: whoever has only one of them gets
/// nothing of the session. A changed or damaged file opens nothing.
#[tokio::test]
async fn a_restart_gives_the_session_to_no_other_browser() {
    let other = format!("{}={}", server::HANDOFF_COOKIE, "0".repeat(64));
    for (tag, own, token, change) in [("none", false, "rt1", None), ("spent", true, "rt2", None), ("moved", true, "rt1", Some("account")), ("damaged", true, "rt1", Some("all"))] {
        let (server, rotation, cookie, dir) = handed_over_with_cookie(&format!("bound-{tag}"), "/api/auth/session").await;
        renewed_twice(&server, &rotation).await;
        let file = sign_ins_file(&dir);
        match change {
            Some("account") => {
                let mut kept: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
                kept[0]["account"] = json!("8");
                std::fs::write(&file, kept.to_string()).unwrap();
            }
            Some(_) => std::fs::write(&file, "[{").unwrap(),
            None => {}
        }
        let server = started_anew(server, &dir).await;
        let cookie = if own { &cookie } else { &other };
        let (status, body) = call(&server, from_browser("/api/auth/refresh", cookie, json!({ "refresh_token": token }))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{tag}: {body}");
        assert_eq!(rotation.sent().last().unwrap(), token, "{tag}: the session's newer token went out");
        assert!(!server.login.has_session(), "{tag}");
    }
}

/// Lost answers count over a restart too: the browser asks again with the token it asked with last.
#[tokio::test]
async fn a_lost_answer_before_the_restart_is_asked_for_again() {
    let (server, rotation, cookie, dir) = handed_over_with_cookie("lost-anew", "/api/auth/session").await;
    let ask = || from_browser("/api/auth/refresh", &cookie, json!({ "refresh_token": "rt1" }));
    assert_eq!(call(&server, ask()).await.0, StatusCode::OK);
    rotation.now.fetch_add(31, Ordering::Relaxed);
    let server = started_anew(server, &dir).await;
    for n in [3, 4] {
        let (status, body) = call(&server, ask()).await;
        assert_eq!((status, refresh_token(&body)), (StatusCode::OK, format!("rt{n}")));
        rotation.now.fetch_add(31, Ordering::Relaxed);
    }
}

/// A sign-out, before or after a restart, and a refusal by the accounts service leave nothing on disk;
/// another browser's sign-in stays.
#[tokio::test]
async fn a_kept_sign_in_goes_with_its_session() {
    for (n, uri) in SESSION_ROUTES.into_iter().enumerate() {
        for anew in [false, true] {
            let (mut server, dir) = server_for(&format!("kept-out-{n}-{anew}")).await;
            let (_, first) = hand_over(&server, uri, &at(1, 5), "").await;
            let (_, second) = hand_over(&server, uri, &at(1, 6), "").await;
            let kept = || std::fs::read(sign_ins_file(&dir)).map_or(0, |text| serde_json::from_slice::<Value>(&text).unwrap().as_array().unwrap().len());
            assert_eq!(kept(), 2, "{uri}");
            if anew {
                server = started_anew(server, &dir).await;
            }
            sign_out(&server, uri, &at(1, 5), &first).await;
            assert_eq!(kept(), 1, "{uri}, restarted: {anew}");
            assert_eq!(server.login.has_session(), !anew, "{uri}: the other sign-in stands");
            sign_out(&server, uri, &at(1, 6), &second).await;
            assert!(!sign_ins_file(&dir).exists(), "{uri}, restarted: {anew}");
        }
    }
    let (server, rotation, cookie, dir) = handed_over_with_cookie("kept-refused", "/api/auth/session").await;
    rotation.chain.lock().unwrap().0 = None;
    let server = started_anew(server, &dir).await;
    let (status, body) = call(&server, from_browser("/api/auth/refresh", &cookie, json!({ "refresh_token": "rt1" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(!sign_ins_file(&dir).exists());
}

/// Sixteen browsers are kept; the one unused the longest makes room.
#[tokio::test]
async fn the_seventeenth_browser_takes_the_place_of_the_longest_unused() {
    let (server, rotation, first, dir) = handed_over_with_cookie("many", "/api/auth/session").await;
    let (_, second) = hand_over(&server, "/api/auth/session", "at8", "").await;
    for _ in 0..14 {
        assert_eq!(hand_over(&server, "/api/auth/session", "at9", "").await.0, StatusCode::OK);
    }
    // The first one renews, so the second is now the longest unused.
    assert_eq!(call(&server, from_browser("/api/auth/refresh", &first, json!({ "refresh_token": "rt1" }))).await.0, StatusCode::OK);
    assert_eq!(hand_over(&server, "/api/auth/session", "at9", "").await.0, StatusCode::OK);
    let kept: Value = serde_json::from_slice(&std::fs::read(sign_ins_file(&dir)).unwrap()).unwrap();
    let hash = |cookie: &str| ragon_web_server::auth::sha256_hex(cookie.split('=').nth(1).unwrap());
    let has = |cookie: &str| kept.as_array().unwrap().iter().any(|kept| kept["cookie"] == hash(cookie));
    assert_eq!((kept.as_array().unwrap().len(), has(&first), has(&second)), (16, true, false));
    rotation.now.fetch_add(31, Ordering::Relaxed);
    let server = started_anew(server, &dir).await;
    let (status, body) = call(&server, from_browser("/api/auth/refresh", &first, json!({ "refresh_token": "rt2" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// The answer to a browser's refresh is lost on its way: it asks again with the token it has, also
/// long after, and more than once.
#[tokio::test]
async fn a_browser_that_never_got_its_answer_asks_again_with_the_token_it_has() {
    for (tag, uri, request) in refresh_routes("rt1") {
        let (server, rotation, cookie, _dir) = handed_over_with_cookie(&format!("lost-{tag}"), "/api/auth/session").await;
        for n in 2..5 {
            let (status, body) = call(&server, from_browser(uri, &cookie, request.clone())).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            assert_eq!(refresh_token(&body), format!("rt{n}"), "{uri}");
            rotation.now.fetch_add(31, Ordering::Relaxed);
        }
        assert_eq!(server.login.refresh_answer(json!(1)).await["result"]["accessToken"], "at5", "{uri}");
    }
}

/// The app-server's refresh came back while the account could not be asked, so its new token waits
/// in the session. The browser goes on with that one when the check works again, however late, and
/// not with the token that refresh spent.
#[tokio::test]
async fn a_browser_goes_on_after_an_outage_of_the_check_however_long() {
    for by_app_server in [true, false] {
        for (tag, uri, request) in refresh_routes("rt1") {
            let said = format!("{uri}, first asked by the app-server: {by_app_server}");
            let (server, rotation, cookie, _dir) = handed_over_with_cookie(&format!("late-{by_app_server}-{tag}"), "/api/auth/session").await;
            *rotation.profile.lock().unwrap() = (503, 7);
            if by_app_server {
                assert!(server.login.refresh_answer(json!(1)).await["error"].is_object(), "{said}");
            } else {
                let (status, body) = call(&server, from_browser(uri, &cookie, request.clone())).await;
                assert_eq!(status, StatusCode::BAD_GATEWAY, "{said}: {body}");
                assert!(!body.contains("rt2") && !body.contains("at2"), "{said}: {body}");
            }
            rotation.now.fetch_add(3600, Ordering::Relaxed);
            *rotation.profile.lock().unwrap() = (200, 7);
            let (status, body) = call(&server, from_browser(uri, &cookie, request)).await;
            assert_eq!(status, StatusCode::OK, "{said}: {body}");
            assert_eq!(refresh_token(&body), "rt3", "{said}");
            assert_eq!(rotation.sent(), ["rt1", "rt2"], "{said}");
        }
    }
}

/// The cookie alone, and a copied token with another browser's cookie, get nothing of the session:
/// such a token goes to the service as it is and meets its reuse rule.
#[tokio::test]
async fn only_the_token_and_the_cookie_together_reach_the_sessions_newer_token() {
    for (at, (tag, uri, _)) in refresh_routes("").into_iter().enumerate() {
        let (server, rotation, cookie, _dir) = handed_over_with_cookie(&format!("both-{tag}"), "/api/auth/session").await;
        for n in 2..4 {
            assert_eq!(server.login.refresh_answer(json!(1)).await["result"]["accessToken"], format!("at{n}"));
        }
        let other = format!("{}={}", server::HANDOFF_COOKIE, "0".repeat(64));
        let empty = format!("{}=", server::HANDOFF_COOKIE);
        for (sent, with) in [("rt0", cookie.as_str()), ("rt1", other.as_str()), ("rt1", empty.as_str())] {
            let (status, body) = call(&server, from_browser(uri, with, refresh_routes(sent)[at].2.clone())).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri} {sent}: {body}");
            assert!(!body.contains("access_token"), "{uri} {sent}: {body}");
        }
        assert_eq!(rotation.sent(), ["rt1", "rt2", "rt0", "rt1", "rt1"], "{uri}: a newer token went out");
    }
}

/// Without the cookie of its hand-over a browser is not told apart from the holder of a copy: the
/// accounts service owns the reuse rule, so every refresh route sends it the token that was
/// presented, never the newer one the app-server's refreshes left in the session. Within the 30
/// seconds the spent token passes.
#[tokio::test]
async fn a_browsers_spent_token_passes_within_the_grace() {
    for (tag, uri, request) in refresh_routes("rt1") {
        let (server, rotation, _dir) = handed_over_and_refreshed(&format!("grace-{tag}"), 1).await;
        rotation.now.fetch_add(30, Ordering::Relaxed);
        let (status, body) = call(&server, post_json(uri, None, request)).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        assert!(body.contains("rt2") && !body.contains("rt3"), "{uri}: the session's token went out for the browser's: {body}");
        assert_eq!(server.login.refresh_answer(json!(9)).await["result"]["accessToken"], "at3", "{uri}: the session goes on");
    }
}

/// After the grace, or once the app-server renewed twice, the service's refusal reaches the browser
/// on every route. The service ended the session, so the app-server's next refresh ends it here.
#[tokio::test]
async fn a_browsers_spent_token_is_refused_to_the_browser_after_the_grace() {
    for (late, times, seconds) in [("after", 1, 31), ("twice", 2, 0)] {
        for (tag, uri, request) in refresh_routes("rt1") {
            let (server, rotation, _dir) = handed_over_and_refreshed(&format!("{late}-{tag}"), times).await;
            rotation.now.fetch_add(seconds, Ordering::Relaxed);
            let (status, body) = call(&server, post_json(uri, None, request)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{late} {uri}: {body}");
            assert!(body.contains("invalid_grant") && !body.contains("access_token"), "{late} {uri}: {body}");
            assert!(server.login.refresh_answer(json!(9)).await["error"].is_object(), "{late} {uri}");
            assert!(!server.login.has_session(), "{late} {uri}");
        }
    }
}

/// A token the browser never held goes to the service as it is and is refused there; the session
/// is not touched.
#[tokio::test]
async fn a_token_the_browser_does_not_hold_is_refused_on_every_route() {
    for (tag, uri, request) in refresh_routes("rt0") {
        let (server, _rotation, _dir) = handed_over_and_refreshed(&format!("unheld-{tag}"), 1).await;
        let (status, body) = call(&server, post_json(uri, None, request)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {body}");
        assert!(body.contains("invalid_grant") && !body.contains("access_token"), "{uri}: {body}");
        assert_eq!(server.login.refresh_answer(json!(9)).await["result"]["accessToken"], "at3", "{uri}");
    }
}

/// Once the browser advanced to rt2, the rt1 it held before is not the session's any more: it goes to
/// the service as it is and, after the grace, is refused there.
#[tokio::test]
async fn a_token_the_browser_held_before_is_refused_on_every_route() {
    for (tag, uri, request) in refresh_routes("rt1") {
        let (server, rotation, _dir) = handed_over_and_refreshed(&format!("before-{tag}"), 0).await;
        let (status, body) = call(&server, post_json(uri, None, request.clone())).await;
        assert!(status == StatusCode::OK && body.contains("rt2"), "{uri}: {body}");
        rotation.now.fetch_add(31, Ordering::Relaxed);
        let (status, body) = call(&server, post_json(uri, None, request)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {body}");
        assert!(body.contains("invalid_grant") && !body.contains("access_token"), "{uri}: {body}");
        assert_eq!(rotation.sent(), ["rt1", "rt1"], "{uri}: a newer token went out for the browser's");
    }
}

/// While the account of a new token cannot be asked, no route tells the browser that token, and the
/// session keeps it. The browser asks again with the token it has: within the service's 30 seconds it
/// gets on as soon as the check works. Later the token goes out as it is and the service refuses it.
#[tokio::test]
async fn an_outage_of_the_account_check_withholds_the_token_from_the_browser() {
    for (seconds, passes) in [(15, true), (16, false)] {
        for (tag, uri, request) in refresh_routes("rt1") {
            let said = format!("{uri}, {seconds} s between the tries");
            let (server, rotation, _dir) = handed_over_and_refreshed(&format!("outage-{seconds}-{tag}"), 0).await;
            *rotation.profile.lock().unwrap() = (503, 7);
            for _ in 0..2 {
                let (status, body) = call(&server, post_json(uri, None, request.clone())).await;
                assert_eq!(status, StatusCode::BAD_GATEWAY, "{said}: {body}");
                assert!(body.contains("accounts_unavailable"), "{said}: {body}");
                assert!(!["access_token", "refresh_token", "at2", "rt2"].iter().any(|t| body.contains(t)), "{said}: {body}");
                assert!(server.login.has_session(), "{said}");
                rotation.now.fetch_add(seconds, Ordering::Relaxed);
            }
            *rotation.profile.lock().unwrap() = (200, 7);
            let (status, body) = call(&server, post_json(uri, None, request)).await;
            assert_eq!(rotation.sent(), ["rt1", "rt1", "rt1"], "{said}: the session's token went out for the browser's");
            if passes {
                assert_eq!(status, StatusCode::OK, "{said}: {body}");
                let set: Value = serde_json::from_str(&body).unwrap();
                assert_eq!((set["access_token"].as_str(), set["refresh_token"].as_str()), (Some("at2"), Some("rt2")), "{said}");
                assert_eq!(server.login.refresh_answer(json!(1)).await["result"]["accessToken"], "at3", "{said}: the session goes on");
            } else {
                assert_eq!(status, StatusCode::BAD_REQUEST, "{said}: {body}");
                assert!(!body.contains("access_token"), "{said}: {body}");
            }
        }
    }
}

/// A hand-over whose token could not be checked now is no refusal of it: nothing opens, the page is told the
/// service is unavailable (it drops its session on 401 and 403 only), and the same hand-over passes later.
#[tokio::test]
async fn a_hand_over_during_an_outage_of_the_account_check_is_refused_as_unavailable() {
    for (n, uri) in ["/api/auth/session", "/api/admin/v1/access/session"].into_iter().enumerate() {
        let hand_over = || post_json(uri, Some("at1"), json!({ "refresh_token": "rt1" }));
        for down in [429, 500, 503] {
            let rotation = Rotation::new();
            let (server, _dir) = server_for_at(&format!("hand-outage-{n}-{down}"), accounts_with(Some(rotation.clone())).await).await;
            *rotation.profile.lock().unwrap() = (down, 7);
            let (status, body) = call(&server, hand_over()).await;
            assert_eq!(status, StatusCode::BAD_GATEWAY, "{uri}, {down}: {body}");
            assert!(body.contains("accounts_unavailable"), "{uri}, {down}: {body}");
            assert!(!server.login.has_session(), "{uri}, {down}: an unchecked token opened the session");
            *rotation.profile.lock().unwrap() = (200, 7);
            assert_eq!(call(&server, hand_over()).await.0, StatusCode::OK, "{uri}, {down}: after the outage");
            assert!(server.login.has_session(), "{uri}, {down}");
        }
        // Nobody answers at all; and a refusal by the service stays one.
        let (server, _dir) = server_for_at(&format!("hand-gone-{n}"), "127.0.0.1:1".to_string()).await;
        assert_eq!(call(&server, hand_over()).await.0, StatusCode::BAD_GATEWAY, "{uri}");
        let rotation = Rotation::new();
        *rotation.profile.lock().unwrap() = (401, 7);
        let (server, _dir) = server_for_at(&format!("hand-refused-{n}"), accounts_with(Some(rotation)).await).await;
        assert_eq!(call(&server, hand_over()).await.0, StatusCode::UNAUTHORIZED, "{uri}");
    }
}

/// `at{n}` as the accounts service names it: an access token of the session 4 to 9.
fn at(n: u64, session: u64) -> String {
    let last = ["NH19", "NX19", "Nn19", "N319", "OH19", "OX19"][session as usize - 4];
    format!("at{n}.eyJodHRwczovL3JhZ29uLmRldi9hdXRoIjp7InNpZCI6{last}.s")
}

const SESSION_ROUTES: [&str; 2] = ["/api/auth/session", "/api/admin/v1/access/session"];

/// Hands `token` over from a browser with `cookie`: the status, and the cookie it holds afterwards.
async fn hand_over(server: &Arc<Server>, uri: &str, token: &str, cookie: &str) -> (StatusCode, String) {
    let mut request = post_json(uri, Some(token), json!({ "refresh_token": "rt1" }));
    request.headers_mut().insert(header::COOKIE, cookie.parse().unwrap());
    let answer = server::router(server.clone()).oneshot(request).await.unwrap();
    let set = answer.headers().get(header::SET_COOKIE).map_or(cookie, |set| set.to_str().unwrap().split(';').next().unwrap());
    (answer.status(), set.to_string())
}

async fn sign_out(server: &Arc<Server>, uri: &str, token: &str, cookie: &str) {
    let request = req("DELETE", uri).header(header::COOKIE, cookie).header(header::AUTHORIZATION, format!("Bearer {token}")).body(Body::empty()).unwrap();
    let (status, body) = call(server, request).await;
    assert_eq!(status, StatusCode::OK, "{uri}: {body}");
}

/// A hand-over of a renewed session that first arrives after its sign-out opens nothing by itself: the
/// browser that would have to take it back may be offline. The next sign-in is another session.
#[tokio::test]
async fn a_hand_over_that_arrives_after_its_sign_out_attaches_nothing() {
    for (n, uri) in SESSION_ROUTES.into_iter().enumerate() {
        for held in [true, false] {
            let (server, _dir) = server_for(&format!("late-out-{n}-{held}")).await;
            if held {
                assert_eq!(hand_over(&server, uri, &at(1, 5), "").await.0, StatusCode::OK, "{uri}");
            }
            sign_out(&server, uri, &at(1, 5), "").await;
            assert!(!server.login.has_session(), "{uri}");
            assert_eq!(hand_over(&server, uri, &at(2, 5), "").await.0, StatusCode::CONFLICT, "{uri}, held: {held}");
            assert!(!server.login.has_session(), "{uri}: the signed-out session is back");
            assert_eq!(hand_over(&server, uri, &at(3, 6), "").await.0, StatusCode::OK, "{uri}");
            assert!(server.login.has_session(), "{uri}");
        }
    }
}

/// The same browser signed in anew: the late hand-over and the late sign-out of its earlier sign-in
/// leave the new one alone. Another browser's sign-in still takes over, and a sign-out ends whatever the
/// same browser had here before.
#[tokio::test]
async fn a_replaced_sign_in_changes_nothing_any_more() {
    for (n, uri) in SESSION_ROUTES.into_iter().enumerate() {
        let (server, _dir) = server_for(&format!("late-new-{n}")).await;
        let (_, old) = hand_over(&server, uri, &at(1, 5), "").await;
        let (status, new) = hand_over(&server, uri, &at(3, 6), &old).await;
        assert!(status == StatusCode::OK && new != old, "{uri}: {status}");
        for cookie in [&old, &new, ""] {
            assert_eq!(hand_over(&server, uri, &at(2, 5), cookie).await.0, StatusCode::CONFLICT, "{uri}");
            sign_out(&server, uri, &at(1, 5), cookie).await;
            assert!(server.login.has_session(), "{uri}: the earlier sign-in's sign-out ended the new one");
        }
        sign_out(&server, uri, &at(3, 6), &new).await;
        assert!(!server.login.has_session(), "{uri}");

        // Two browsers: the last hand-over counts, as before, also when its session is the older one.
        let (server, _dir) = server_for(&format!("two-browsers-{n}")).await;
        let (_, first) = hand_over(&server, uri, &at(1, 5), "").await;
        assert_eq!(hand_over(&server, uri, &at(3, 6), "").await.0, StatusCode::OK, "{uri}");
        assert_eq!(hand_over(&server, uri, &at(1, 5), &first).await.0, StatusCode::OK, "{uri}");
        // The hand-over of a new sign-in never came: its sign-out ends what its browser left here.
        let (_, only) = hand_over(&server, uri, &at(1, 5), &first).await;
        sign_out(&server, uri, &at(3, 6), &only).await;
        assert!(!server.login.has_session(), "{uri}: the browser's earlier session stays attached");
    }
}

/// The accounts service for the browser's own sign-ins: each gets the next number of `numbers`; `alive`
/// are the numbers whose cookie it still takes, and `down` answers every question about one with 503.
struct Browsers {
    numbers: Mutex<Vec<u64>>,
    alive: Mutex<Vec<u64>>,
    over: Mutex<Vec<u64>>,
    /// Sign-ins the service cannot end now.
    stuck: Mutex<Vec<u64>>,
    down: std::sync::atomic::AtomicBool,
}

fn device_secret(n: u64) -> String {
    n.to_string().repeat(43)
}

async fn browsers(tag: &str, numbers: &[u64], alive: &[u64]) -> (Arc<Browsers>, Arc<Server>, Scratch) {
    use axum::http::HeaderMap;
    use axum::routing::post;
    let service = Arc::new(Browsers { numbers: Mutex::new(numbers.to_vec()), alive: Mutex::new(alive.to_vec()), over: Mutex::default(), stuck: Mutex::default(), down: false.into() });
    let (tokens, asked, profile) = (service.clone(), service.clone(), service.clone());
    let ask = move |end: bool, headers: HeaderMap| {
        let secret = headers[header::AUTHORIZATION].to_str().unwrap().trim_start_matches("Bearer ").to_string();
        let mut alive = asked.alive.lock().unwrap();
        if asked.down.load(Ordering::SeqCst) || (end && asked.stuck.lock().unwrap().iter().any(|n| device_secret(*n) == secret)) {
            return (StatusCode::SERVICE_UNAVAILABLE, "{}".to_string());
        }
        if !alive.iter().any(|n| device_secret(*n) == secret) {
            return (StatusCode::UNAUTHORIZED, "{}".to_string());
        }
        if end {
            asked.over.lock().unwrap().extend(alive.iter().filter(|n| device_secret(**n) == secret));
            alive.retain(|n| device_secret(*n) != secret);
        }
        (StatusCode::OK, json!({"user_id": "7"}).to_string())
    };
    let end = ask.clone();
    let routes = axum::Router::new()
        .route("/oauth/token", post(move |form: String| async move {
            // The refresh token of session n is "rt<n>" here.
            if let Some(n) = form.split('&').find_map(|pair| pair.strip_prefix("refresh_token=rt")) {
                return json!({"access_token": at(2, n.parse().unwrap()), "refresh_token": format!("rt{n}"), "expires_in": 600}).to_string();
            }
            let n = tokens.numbers.lock().unwrap().remove(0);
            tokens.alive.lock().unwrap().push(n);
            json!({"access_token": at(1, n), "refresh_token": "rt1", "browser_cookie": device_secret(n)}).to_string()
        }))
        .route("/ragon/v1/users/me", axum::routing::get(move |headers: HeaderMap| async move {
            let token = headers[header::AUTHORIZATION].to_str().unwrap().trim_start_matches("Bearer ").to_string();
            if profile.down.load(Ordering::SeqCst) { (StatusCode::SERVICE_UNAVAILABLE, "{}".to_string()) }
            else if token.starts_with("at3.") || profile.over.lock().unwrap().iter().any(|n| [at(1, *n), at(2, *n)].contains(&token)) { (StatusCode::UNAUTHORIZED, "{}".to_string()) }
            else { (StatusCode::OK, json!({"user_id": "7", "username": "ann", "role": "user"}).to_string()) }
        }))
        .route("/oauth/browser/session", post(move |headers: HeaderMap| async move { ask(false, headers) }).delete(move |headers: HeaderMap| async move { end(true, headers) }));
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(socket, routes).await.unwrap() });
    let (server, dir) = server_for_at(tag, addr).await;
    (service, server, dir)
}

/// A browser's cookies: what an answer sets or deletes takes effect when the answer arrives.
#[derive(Clone, Default)]
struct Jar(std::collections::BTreeMap<String, String>);

impl Jar {
    fn with(sessions: &[u64]) -> Self {
        Jar(sessions.iter().map(|n| (if *n == 0 { "ragon_browser_device".into() } else { format!("ragon_browser_device_{n}") }, device_secret(*n))).collect())
    }

    fn arrives(&mut self, answer: &axum::response::Response) {
        for set in answer.headers().get_all(header::SET_COOKIE) {
            let set = set.to_str().unwrap();
            let (name, value) = set.split(';').next().unwrap().split_once('=').unwrap();
            if set.contains("Max-Age=0") { self.0.remove(name); } else { self.0.insert(name.into(), value.into()); }
        }
    }

    async fn send(&self, server: &Arc<Server>, mut request: axum::http::Request<Body>) -> axum::response::Response {
        let cookies = self.0.iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join("; ");
        request.headers_mut().insert(header::COOKIE, cookies.parse().unwrap());
        server::router(server.clone()).oneshot(request).await.unwrap()
    }

    async fn opens(&self, server: &Arc<Server>) -> StatusCode {
        self.send(server, req("GET", "/healthz").body(Body::empty()).unwrap()).await.status()
    }
}

fn device_login() -> axum::http::Request<Body> {
    post_json("/api/admin/v1/access/logins", None, json!({"username": "ann", "password": "pw", "remember_device": true}))
}

fn leave_as(uri: &str, token: &str) -> axum::http::Request<Body> {
    req("DELETE", uri).header(header::AUTHORIZATION, format!("Bearer {token}")).body(Body::empty()).unwrap()
}

fn leave(uri: &str, session: u64) -> axum::http::Request<Body> {
    leave_as(uri, &at(1, session))
}

fn overtaken(session: u64) -> axum::http::Request<Body> {
    req("DELETE", SESSION_ROUTES[1]).header(header::AUTHORIZATION, format!("Bearer {}", at(1, session)))
        .header("Admin-Overtaken-Sessions", session.to_string()).body(Body::empty()).unwrap()
}

/// The finished answers to a sign-out and to a newer sign-in of one browser arrive in either order: the
/// new sign-in opens the UI afterwards, on both sign-out routes, also when the old cookie has no number.
#[tokio::test]
async fn a_sign_out_answer_leaves_the_cookie_of_a_newer_sign_in_whenever_it_arrives() {
    for (n, uri) in SESSION_ROUTES.into_iter().enumerate() {
        for old in [0, 5] {
            for out_first in [true, false] {
                let (service, server, _dir) = browsers(&format!("jar-{n}-{old}-{out_first}"), &[6], &[old]).await;
                let mut jar = Jar::with(&[old]);
                assert_eq!(jar.opens(&server).await, StatusCode::OK);
                let out = jar.send(&server, leave(uri, 5)).await;
                let new = jar.send(&server, device_login()).await;
                assert_eq!((out.status(), new.status()), (StatusCode::OK, StatusCode::OK));
                for answer in if out_first { [&out, &new] } else { [&new, &out] } {
                    jar.arrives(answer);
                }
                assert_eq!(jar.0, Jar::with(&[6]).0, "{uri}, old {old}, sign-out first: {out_first}");
                assert_eq!(jar.opens(&server).await, StatusCode::OK);
                assert_eq!(*service.alive.lock().unwrap(), [6]);
            }
        }
    }
}

/// Two sign-ins of one browser at once: whichever the page did not keep ends alone, by its own number,
/// be it the higher or the lower one, and in either order of the answers.
#[tokio::test]
async fn an_overtaken_sign_in_ends_without_the_one_the_browser_kept() {
    for (kept, lost) in [(6, 7), (7, 6)] {
        for lost_first in [true, false] {
            let (service, server, _dir) = browsers(&format!("two-{kept}-{lost_first}"), &[6, 7], &[]).await;
            let mut jar = Jar::default();
            let answers = [jar.send(&server, device_login()).await, jar.send(&server, device_login()).await];
            for answer in &answers { jar.arrives(answer); }
            let (gone, again) = (jar.send(&server, overtaken(lost)).await, Jar::with(&[kept]));
            assert_eq!(gone.status(), StatusCode::OK);
            let mut late = Jar::default();
            for answer in if lost_first { [&answers[(lost - 6) as usize], &gone, &answers[(kept - 6) as usize]] } else { [&answers[(kept - 6) as usize], &answers[(lost - 6) as usize], &gone] } {
                late.arrives(answer);
            }
            assert_eq!((late.0, service.alive.lock().unwrap().clone()), (again.0.clone(), vec![kept]));
            assert_eq!(again.opens(&server).await, StatusCode::OK, "kept {kept}");
        }
    }
}

/// The newest sign-in counts alone: a browser removed under the account stays out, although the cookie of
/// the sign-in it had before is still alive. A new sign-in opens the UI again.
#[tokio::test]
async fn a_refused_browser_is_not_let_in_by_an_older_sign_in() {
    let (service, server, _dir) = browsers("removed", &[8], &[0, 5, 6]).await;
    let mut jar = Jar::with(&[0, 5, 6]);
    assert_eq!(Jar::with(&[5]).opens(&server).await, StatusCode::OK, "the older one was confirmed just now");
    assert_eq!(jar.opens(&server).await, StatusCode::OK);
    service.alive.lock().unwrap().retain(|n| *n != 6);
    assert_eq!(jar.opens(&server).await, StatusCode::UNAUTHORIZED);
    let new = jar.send(&server, device_login()).await;
    jar.arrives(&new);
    assert_eq!(jar.0, Jar::with(&[0, 5, 6, 8]).0);
    assert_eq!(jar.opens(&server).await, StatusCode::OK);
}

fn renewal(session: u64) -> axum::http::Request<Body> {
    post_json("/api/admin/v1/access/refresh", None, json!({"refresh_token": format!("rt{session}")}))
}

/// Three tabs sign in at once and the page keeps any one of them, the lowest number too: no answer to a
/// sign-in deletes a cookie. The older ones go when the page renews the sign-in it stored.
#[tokio::test]
async fn an_older_cookie_goes_only_when_the_page_renews_the_sign_in_it_stored() {
    for kept in [6, 7, 8] {
        let (_service, server, _dir) = browsers(&format!("three-{kept}"), &[6, 7, 8], &[4, 5]).await;
        let mut jar = Jar::with(&[4, 5]);
        for _ in 0..3 {
            let answer = jar.send(&server, device_login()).await;
            jar.arrives(&answer);
        }
        assert_eq!(jar.0, Jar::with(&[4, 5, 6, 7, 8]).0, "which one the page keeps is not known yet");
        for lost in [6, 7, 8].into_iter().filter(|n| *n != kept) {
            let gone = jar.send(&server, overtaken(lost)).await;
            jar.arrives(&gone);
        }
        assert_eq!(jar.opens(&server).await, StatusCode::OK, "kept {kept}");
        let renewed = jar.send(&server, renewal(kept)).await;
        assert_eq!(renewed.status(), StatusCode::OK);
        jar.arrives(&renewed);
        assert_eq!(jar.0, Jar::with(&[kept]).0);
        assert_eq!(jar.opens(&server).await, StatusCode::OK, "kept {kept}");
    }
    // A plain sign-in brings no cookie of its own: its renewal leaves the one that opens the UI.
    let (_service, server, _dir) = browsers("plain-renewal", &[], &[5]).await;
    let mut jar = Jar::with(&[5]);
    let renewed = jar.send(&server, renewal(9)).await;
    assert_eq!(renewed.status(), StatusCode::OK);
    jar.arrives(&renewed);
    assert_eq!(jar.0, Jar::with(&[5]).0);
}

/// A sign-out that brings an older cookie and the token of the plain session the node holds ends both
/// before it says so; while the service does not answer, neither.
#[tokio::test]
async fn a_sign_out_with_a_cookie_and_a_plain_session_ends_both() {
    for (n, uri) in SESSION_ROUTES.into_iter().enumerate() {
        let (service, server, _dir) = browsers(&format!("both-{n}"), &[], &[4]).await;
        assert_eq!(hand_over(&server, uri, &at(1, 5), "").await.0, StatusCode::OK);
        let mut jar = Jar::with(&[4]);
        service.down.store(true, Ordering::SeqCst);
        // Another token of the session, so that no recent check answers for it.
        let out = jar.send(&server, leave_as(uri, &at(2, 5))).await;
        assert_eq!((out.status(), server.login.has_session()), (StatusCode::BAD_GATEWAY, true), "{uri}");
        service.down.store(false, Ordering::SeqCst);
        let out = jar.send(&server, leave(uri, 5)).await;
        jar.arrives(&out);
        assert_eq!((out.status(), jar.0.len(), server.login.has_session()), (StatusCode::OK, 0, false), "{uri}");
        assert_eq!(*service.alive.lock().unwrap(), [0; 0]);

        // A cookie the service does not know proves nothing: another browser's session stays.
        let (_service, server, _dir) = browsers(&format!("forged-{n}"), &[], &[]).await;
        assert_eq!(hand_over(&server, uri, &at(1, 5), "").await.0, StatusCode::OK);
        // `at3` is a token the service refuses.
        Jar::with(&[5]).send(&server, leave_as(uri, &at(3, 5))).await;
        assert!(server.login.has_session(), "{uri}");

        // The browser that handed it over signs out of its device sign-in, whose token ran out.
        for (session, stays) in [(5, false), (6, true)] {
            let (_service, server, _dir) = browsers(&format!("ran-out-{n}-{session}"), &[], &[6]).await;
            let mut jar = Jar::with(&[6]);
            let attached = post_json(uri, Some(&at(1, session)), json!({ "refresh_token": "rt1" }));
            jar.arrives(&Jar::default().send(&server, attached).await);
            let mut other = jar.clone();
            other.0.remove("ragon_handoff");
            let by = if stays { other } else { jar };
            assert_eq!(by.send(&server, leave_as(uri, &at(3, 6))).await.status(), StatusCode::OK, "{uri}");
            assert_eq!(server.login.has_session(), stays, "{uri}, session {session}");
        }
    }
}

/// The service ends the sign-in but not an older one of the browser. The answer is an error and takes the
/// cookie of the ended one, so the node lets its session go now: the next try could not name it.
#[tokio::test]
async fn a_sign_out_that_fails_on_an_older_cookie_leaves_no_session_at_the_node() {
    for (n, uri) in SESSION_ROUTES.into_iter().enumerate() {
        // A good token, and one that ran out.
        for token in [at(1, 6), at(3, 6)] {
            let (service, server, _dir) = browsers(&format!("partly-{n}-{token}"), &[], &[4, 6]).await;
            let mut jar = Jar::with(&[4, 6]);
            let attached = post_json(uri, Some(&at(1, 5)), json!({ "refresh_token": "rt1" }));
            jar.arrives(&Jar::default().send(&server, attached).await);
            assert!(server.login.has_session());
            service.stuck.lock().unwrap().push(4);
            let out = jar.send(&server, leave_as(uri, &token)).await;
            jar.arrives(&out);
            assert_eq!(out.status(), StatusCode::BAD_GATEWAY, "{uri}");
            service.stuck.lock().unwrap().clear();
            let out = jar.send(&server, leave_as(uri, &at(2, 6))).await;
            jar.arrives(&out);
            // The error of the second route carries no cookie, so that browser still brings the ended one.
            let told = [StatusCode::UNAUTHORIZED, StatusCode::OK][n];
            assert_eq!(out.status(), told, "{uri}: the token is over, nothing else is left");
            assert!(!server.login.has_session(), "{uri}, {token}");
            assert!(!jar.0.keys().any(|name| name.starts_with("ragon_browser_device")), "{uri}");
            assert_eq!(*service.alive.lock().unwrap(), [0; 0]);
        }
        // The service ended none of it: the sign-in stands, at the node too.
        let (service, server, _dir) = browsers(&format!("none-{n}"), &[], &[4]).await;
        assert_eq!(hand_over(&server, uri, &at(1, 5), "").await.0, StatusCode::OK);
        service.stuck.lock().unwrap().push(4);
        assert_eq!(Jar::with(&[4]).send(&server, leave(uri, 5)).await.status(), StatusCode::BAD_GATEWAY, "{uri}");
        assert!(server.login.has_session(), "{uri}");
    }
}

/// The sign-out was carried out and its answer lost, or what it named could not be ended: the next try
/// brings a token that is over. The refusal names the newer sign-ins too, so the page can end them.
#[tokio::test]
async fn a_refused_sign_out_names_the_newer_sign_ins_too() {
    for (n, uri) in SESSION_ROUTES.into_iter().enumerate() {
        let (_service, server, _dir) = browsers(&format!("retry-{n}"), &[], &[6, 7]).await;
        let mut jar = Jar::with(&[6, 7]);
        let out = jar.send(&server, leave(uri, 6)).await;
        jar.arrives(&out);
        let out = jar.send(&server, leave_as(uri, &at(2, 6))).await;
        assert_eq!(out.status(), StatusCode::UNAUTHORIZED, "{uri}");
        let body = axum::body::to_bytes(out.into_body(), 4096).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["newer"], json!([7]), "{uri}");
    }
}

/// A sign-out ends its own sign-in and the older ones of this browser, and names the newer ones. While the
/// service does not answer, nothing is deleted and nothing is called signed out.
#[tokio::test]
async fn a_sign_out_names_what_it_left_and_reports_an_outage() {
    for (n, uri) in SESSION_ROUTES.into_iter().enumerate() {
        let (service, server, _dir) = browsers(&format!("newer-{n}"), &[], &[5, 6, 7]).await;
        let mut jar = Jar::with(&[5, 6, 7]);
        service.down.store(true, Ordering::SeqCst);
        let out = jar.send(&server, leave(uri, 6)).await;
        assert_eq!((out.status(), out.headers().contains_key(header::SET_COOKIE)), (StatusCode::BAD_GATEWAY, false), "{uri}");
        service.down.store(false, Ordering::SeqCst);
        let out = jar.send(&server, leave(uri, 6)).await;
        jar.arrives(&out);
        assert_eq!((out.status(), jar.0.clone()), (StatusCode::OK, Jar::with(&[7]).0), "{uri}");
        assert_eq!(*service.alive.lock().unwrap(), [7]);
        let body = axum::body::to_bytes(out.into_body(), 4096).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["newer"], json!([7]), "{uri}");

        // A plain session: the node still holds it while its token cannot be checked.
        let (service, server, _dir) = browsers(&format!("plain-out-{n}"), &[], &[]).await;
        assert_eq!(hand_over(&server, uri, &at(1, 5), "").await.0, StatusCode::OK);
        service.down.store(true, Ordering::SeqCst);
        let another = req("DELETE", uri).header(header::AUTHORIZATION, format!("Bearer {}", at(2, 5))).body(Body::empty()).unwrap();
        assert_eq!(call(&server, another).await.0, StatusCode::BAD_GATEWAY, "{uri}");
        assert!(server.login.has_session(), "{uri}");
        service.down.store(false, Ordering::SeqCst);
        assert_eq!(call(&server, leave(uri, 5)).await.0, StatusCode::OK);
        assert!(!server.login.has_session(), "{uri}");
    }
}

/// The node had taken a sign-in over that its browser then did not keep: the one it had replaced is handed
/// over again. One that was signed out, or that another browser brought, is not touched.
#[tokio::test]
async fn a_discarded_hand_over_gives_way_to_the_sign_in_it_had_replaced() {
    let (_service, server, _dir) = browsers("discard", &[], &[]).await;
    let uri = SESSION_ROUTES[0];
    let (_, cookie) = hand_over(&server, uri, &at(1, 5), "").await;
    let (status, newer) = hand_over(&server, uri, &at(1, 6), &cookie).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(hand_over(&server, uri, &at(1, 5), &newer).await.0, StatusCode::CONFLICT);
    assert_eq!(call(&server, overtaken(6)).await.0, StatusCode::OK);
    assert!(!server.login.has_session());
    assert_eq!(hand_over(&server, uri, &at(1, 6), &newer).await.0, StatusCode::CONFLICT, "it is over");
    let (status, cookie) = hand_over(&server, uri, &at(1, 5), &newer).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(call(&server, overtaken(7)).await.0, StatusCode::OK);
    assert!(server.login.has_session(), "another sign-in stands");
    sign_out(&server, uri, &at(1, 5), &cookie).await;
    assert_eq!(call(&server, overtaken(7)).await.0, StatusCode::OK);
    assert_eq!(hand_over(&server, uri, &at(1, 5), "").await.0, StatusCode::CONFLICT, "signed out stays signed out");
}

/// A new token of another account reaches no browser, and the session ends.
#[tokio::test]
async fn a_token_of_another_account_is_not_told_to_the_browser() {
    for (tag, uri, request) in refresh_routes("rt1") {
        let (server, rotation, _dir) = handed_over_and_refreshed(&format!("another-{tag}"), 0).await;
        *rotation.profile.lock().unwrap() = (200, 8);
        let (status, body) = call(&server, post_json(uri, None, request)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {body}");
        assert!(body.contains("invalid_grant"), "{uri}: {body}");
        assert!(!["access_token", "refresh_token", "at2", "rt2"].iter().any(|t| body.contains(t)), "{uri}: {body}");
        assert!(!server.login.has_session(), "{uri}");
    }
}

/// The service ended the session: its refusal of the token still held reaches the browser as it came
/// and ends the session here, without waiting for the app-server's next refresh.
#[tokio::test]
async fn a_refusal_of_the_browsers_current_token_ends_the_session_with_the_services_words() {
    for (tag, uri, request) in refresh_routes("rt1") {
        let (server, rotation, _dir) = handed_over_and_refreshed(&format!("ended-{tag}"), 0).await;
        rotation.chain.lock().unwrap().0 = None;
        let (status, body) = call(&server, post_json(uri, None, request)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {body}");
        assert!(body.contains("invalid_grant") && body.contains("The refresh token is not valid."), "{uri}: {body}");
        assert!(!server.login.has_session(), "{uri}");
    }
}

#[tokio::test]
async fn signin_routes_have_task_headings_session_gate_and_verified_authorize_info() {
    // Unpaired ragon web with NO served account: omits data-app-session="1" on /signin and /device.
    let (unpaired, _unpaired_dir) = server_without_account("task-headings-unpaired").await;
    for (path, heading) in [("/signin", "Sign in"), ("/device", "Approve a device")] {
        let (status, body) = call(&unpaired, req("GET", path).body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains(&format!(">{heading}</h1>")), "{body}");
        assert!(!body.contains("data-app-session=\"1\""), "no cookie and no served account must omit flag on {path}: {body}");
    }

    // Home WITH a served account, even with NO browser cookie: carries data-app-session="1" so sign-in hands tokens to the app-server.
    let (served, _served_dir) = server_for("task-headings-served").await;
    let (status, body) = call(&served, req("GET", "/signin").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(">Sign in</h1>") && body.contains("data-app-session=\"1\""), "{body}");

    // Paired/owner cookie without served account also carries data-app-session="1".
    let cookie = format!("{}={}", ragon_web_server::auth::SESSION_COOKIE, unpaired.mint_internal_session());

    let (status, body) = call(&unpaired, req("GET", "/signin").header(header::COOKIE, &cookie).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(">Sign in</h1>") && body.contains("data-app-session=\"1\""), "{body}");

    let (status, body) = call(&served, req("GET", "/device").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(">Approve a device</h1>") && body.contains("data-app-session=\"1\""), "{body}");

    // Unverified /oauth/authorize fails closed: task heading, no data-authorize-app, never echoes untrusted client_id.
    let (status, body) = call(
        &served,
        req("GET", "/oauth/authorize?client_id=UntrustedApp&redirect_uri=https://evil.invalid/cb")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(">Allow an application</h1>"), "{body}");
    assert!(!body.contains("data-authorize-app=") && !body.contains("UntrustedApp"), "{body}");

    // Verified registered Forgejo client injects server-verified data-authorize-app and data-authorize-host.
    let (status, body) = call(
        &served,
        req("GET", "/oauth/authorize?client_id=forgejo-node1&redirect_uri=https://node-alpha.local:3100/forge/cb")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data-authorize-app=\"Forgejo\"") && body.contains("data-authorize-host=\"node-alpha.local\""), "{body}");

    // Stale under ruling A1: /pair is no page any more (the locked page answers it, no pairing form).
    let (status, pair_body) = call(&served, req("GET", "/pair").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(!pair_body.contains(">Pair this device</h1>"), "{pair_body}");

    // Stale: an old `ragon web open` link (no `bridge=1`) now lands on the sign-in page (A2).
    let response = server::router(served.clone()).oneshot(req("GET", "/login?code=used").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/");
    // A phone bridge's used link: task heading "Link expired", single-use copy, and the way back
    // is the sign-in page, never the retired pairing page.
    let (status, expired_body) = call(&served, req("GET", "/login?code=used&bridge=1").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(expired_body.contains(">Link expired</h1>") && expired_body.contains("two minutes") && expired_body.contains("href=\"/\""), "{expired_body}");
    assert!(!expired_body.contains("href=\"/pair\"") && !expired_body.contains("Pair this device"), "{expired_body}");
}

#[tokio::test]
async fn the_device_and_authorize_routes_say_why_when_the_accounts_service_is_down() {
    let (_, dir) = server_for("down-v1").await;
    let config = Config { accounts_addr: "127.0.0.1:9".to_string(), ..Config::for_test(&dir.0, dir.0.join("home"), 3100) };
    let server = Server::new(config).unwrap();
    for (uri, body) in [
        ("/api/admin/v1/access/device-approvals", json!({ "user_code": "ABCD1234" })),
        ("/api/admin/v1/access/authorizations", json!({ "client_id": "c", "redirect_uri": "http://127.0.0.1:1/cb" })),
    ] {
        let (status, text) = call(&server, post_json(uri, Some("at1"), body)).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{uri}: {text}");
        let error = serde_json::from_str::<Value>(&text).unwrap()["error"].clone();
        assert_eq!(error["code"], "accounts_unavailable", "{uri}: {text}");
        assert_eq!(error["reason"], "unreachable", "{uri}: {text}");
    }
}

async fn machine_cookie(server: &Arc<Server>) -> String {
    format!("{}={}", ragon_web_server::auth::SESSION_COOKIE, server.mint_internal_session())
}

#[tokio::test]
async fn no_route_hands_a_browser_the_account_session_the_server_holds() {
    let (server, _dir) = server_for("no-browser-session").await;
    let cookie = machine_cookie(&server).await;
    let (status, _) = call(&server, post_json("/api/auth/session", Some("at1"), json!({ "refresh_token": "rt1" }))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(server.login.has_session());
    let request = req("GET", "/api/auth/browser-session").header(header::COOKIE, &cookie).header("sec-fetch-site", "same-origin");
    let (status, body) = call(&server, request.body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(!body.contains("access_token") && !body.contains("no_account_session"), "{body}");
}

#[tokio::test]
async fn password_device_opens_only_its_home_until_the_account_revokes_it() {
    use axum::extract::Form;
    use axum::http::HeaderMap;
    use axum::routing::post;
    use std::collections::HashMap;
    use std::net::{Ipv4Addr, SocketAddr};
    use ragon_web_server::auth;

    let password = auth::random_hex(16);
    let ticket = auth::random_hex(22)[..43].to_owned();
    let access = at(1, 5);
    let refresh = auth::random_hex(24);
    let lookup_status = Arc::new(std::sync::atomic::AtomicU16::new(200));
    let local_accounts = axum::Router::new()
        .route("/oauth/token", post({
            let password = password.clone();
            let ticket = ticket.clone();
            move |Form(fields): Form<HashMap<String, String>>| async move {
                assert!(fields.get("password") == Some(&password));
                assert_eq!(fields["browser_home"], "7");
                json!({"access_token": access, "refresh_token": refresh, "browser_cookie": ticket}).to_string()
            }
        }))
        .route("/oauth/browser/session", post({
            let authorization = format!("Bearer {ticket}");
            let lookup_status = lookup_status.clone();
            move |headers: HeaderMap| async move {
                let status = lookup_status.load(Ordering::SeqCst);
                if headers[header::AUTHORIZATION] != authorization {
                    return (StatusCode::UNAUTHORIZED, Value::Null.to_string());
                }
                let body = if status == 200 { json!({"user_id":"7"}) } else { Value::Null };
                (StatusCode::from_u16(status).unwrap(), body.to_string())
            }
        }));
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = socket.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(socket, local_accounts).await.unwrap() });
    let (_, scratch) = server_for("remembered").await;
    let config = Config { accounts_addr: addr.to_string(), ..Config::for_test(&scratch.0, scratch.0.join("home"), 3100) };
    let server = Server::new(config).unwrap();
    let app = server::router(server.clone());
    let peer = |ip| axum::extract::ConnectInfo(SocketAddr::from((ip, 12345)));
    let endpoint = "/api/admin/v1/access/logins";
    let login = |ip| req("POST", endpoint).extension(peer(ip)).header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"username": "member", "password": password, "remember_device": true}).to_string())).unwrap();
    // Ruling B1: password sign-in is offered and allowed wherever the page is reachable, a public
    // address included (stale: it was refused there); no page offers pairing any more (ruling A1).
    let public = Ipv4Addr::new(203, 0, 113, 9);
    assert_eq!(app.clone().oneshot(login(public)).await.unwrap().status(), StatusCode::OK);
    for ip in [Ipv4Addr::LOCALHOST, Ipv4Addr::new(192,168,1,2), Ipv4Addr::new(100,64,1,2), public] {
        let request = req("GET", "/").extension(peer(ip)).body(Body::empty()).unwrap();
        let (_, html) = call(&server, request).await;
        assert!(html.contains("autocomplete=\"current-password\""), "{ip}: {html}");
        assert!(!html.contains("ragon web pair") && !html.contains("href=\"/pair\""), "{ip}: {html}");
    }
    let response = app.clone().oneshot(login(Ipv4Addr::LOCALHOST)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let set = response.headers()[header::SET_COOKIE].to_str().unwrap().to_owned();
    assert!(set.contains("HttpOnly") && set.contains("SameSite=Strict") && set.contains("Max-Age="));
    let body = axum::body::to_bytes(response.into_body(), 8192).await.unwrap();
    assert!(!String::from_utf8_lossy(&body).contains(&ticket));
    let cookie = set.split(';').next().unwrap();
    let read = |credential: &str| req("GET", "/healthz").header(header::COOKIE, credential).body(Body::empty()).unwrap();
    assert_eq!(call(&server, read(cookie)).await.0, StatusCode::OK);
    let (_, paired) = auth::add_device(&server.config.state_dir, "paired").unwrap();
    let profile = || req("GET", "/ragon/v1/users/me").header(header::COOKIE, cookie)
        .header(header::AUTHORIZATION, "Bearer sample.token.value").body(Body::empty()).unwrap();
    // An outage still denies the request, even if this cookie just passed, but does not accuse the Bearer.
    lookup_status.store(503, Ordering::SeqCst);
    let (status, body) = call(&server, profile()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["error"]["code"], "accounts_unavailable");
    assert_eq!(call(&server, read(cookie)).await.0, StatusCode::UNAUTHORIZED);
    lookup_status.store(401, Ordering::SeqCst);
    let (status, body) = call(&server, profile()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body, server::SIGN_IN_FIRST);
    assert_eq!(call(&server, read(cookie)).await.0, StatusCode::UNAUTHORIZED);
    // A browser paired before sign-in replaced pairing is no credential (stale: it opened the home).
    assert_eq!(call(&server, read(&format!("{}={paired}", auth::DEVICE_COOKIE))).await.0, StatusCode::UNAUTHORIZED);
    task.abort();
}

/// `GET /access/status` of the Admin web API is admitted as the `/status` page is: the served account's
/// sign-in, never another account's, and it answers what the node's monitor says.
#[cfg(unix)]
#[tokio::test]
async fn the_access_status_route_answers_the_monitors_status_to_the_served_account_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Scratch(fresh_dir("access-status"));
    // The node's monitor, a program of its own: it notes what it was asked.
    let monitor = dir.0.join("ragon-node-monitor");
    let asked = dir.0.join("asked");
    std::fs::write(
        &monitor,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\ncase \"$1\" in\nstatus) echo '{{\"node\":{{\"state\":\"degraded\"}},\"items\":[{{\"name\":\"disk\",\"state\":\"degraded\",\"detail\":\"93% full\"}}]}}' ;;\n*) echo '{{\"series\":[{{\"at\":1}},{{\"at\":2}}]}}' ;;\nesac\n",
            asked.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&monitor, std::fs::Permissions::from_mode(0o755)).unwrap();
    let config = Config { accounts_addr: accounts().await, monitor: Some(monitor), ..Config::for_test(&dir.0, dir.0.join("home"), 3100) };
    let server = Server::new(config).unwrap();
    std::fs::create_dir_all(&server.config.state_dir).unwrap();
    std::fs::write(server.config.state_dir.join("served-account.json"), r#"{"user_id": "7", "username": "ann"}"#).unwrap();
    let get = |token: Option<&str>| {
        let mut builder = req("GET", "/api/admin/v1/access/status");
        if let Some(token) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        builder.body(Body::empty()).unwrap()
    };

    // Nobody, and another account's sign-in, get a 401 and the monitor is not run.
    for token in [None, Some("bt1"), Some("made-up")] {
        let (status, body) = call(&server, get(token)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{token:?}: {body}");
        assert!(!body.contains("93% full"), "{body}");
    }
    assert!(!asked.exists());

    let (status, body) = call(&server, get(Some("at1"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["status"], json!({ "node": { "state": "degraded" }, "items": [{ "name": "disk", "state": "degraded", "detail": "93% full" }], "history": [{ "at": 1 }, { "at": 2 }] }), "{body}");
    assert_eq!(body["items"][0]["id"], "monitor", "{body}");
    assert_eq!(std::fs::read_to_string(&asked).unwrap(), "status --json\nhistory\n");
}

#[test]
fn the_update_keeps_the_legacy_homes_served_account() {
    use ragon_primary_store::{AdoptionOutcome, AdoptionProof, adopt_sign_in_update};

    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../primary-store/tests/fixtures");
    let recorded = fixtures.join("0.9.12-account");
    let primary: ragon_primary_store::Primary = serde_json::from_slice(&std::fs::read(recorded.join("primary.json")).unwrap()).unwrap();
    for (name, expected) in [
        ("0.9.12-account", AdoptionOutcome::AlreadyBound),
        ("0.9.11.1-single", AdoptionOutcome::Adopted),
        ("0.9.11.1-two", AdoptionOutcome::Adopted),
    ] {
        let home = fresh_dir("updated-home");
        let _scratch = Scratch(home.clone());
        for entry in std::fs::read_dir(fixtures.join(name)).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(entry.path(), home.join(entry.file_name())).unwrap();
        }
        let result = adopt_sign_in_update(&home, "0.9.13", None, |_| {
            Ok(AdoptionProof::Local(primary.clone()))
        }).unwrap();
        assert_eq!(result, expected, "{name}");
        assert_eq!(
            server::served_account_in(&home.join("web-state"), &home).as_deref(),
            Some("fixture-account"),
        );
    }
}

#[test]
fn a_web_only_sign_in_from_the_memory_only_store_needs_the_browser_after_restart() {
    use ragon_web_server::web_login::Identity;

    let login = Login::new(HOST);
    let account = Identity {
        user_id: "fixture-account".into(),
        username: "fixture-account".into(),
        role: "user".into(),
        key_name: None,
        binding_verified: false,
    };
    login.set_session_since(login.mark(), "fixture-bearer", "fixture-refresh", account, "fixture-cookie", None).unwrap();
    assert!(login.browser_presents("fixture-refresh", Some("fixture-cookie")).is_some());
    drop(login);
    let state = fresh_dir("memory-only-sign-in");
    let _scratch = Scratch(state.clone());
    let restarted = Login::kept_in(HOST, &state);
    assert!(restarted.browser_presents("fixture-refresh", Some("fixture-cookie")).is_none());
}
