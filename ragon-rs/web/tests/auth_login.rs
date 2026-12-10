//! The browser sign-in of `ragon web` (specs/DREAMFERENCE_AUTH.md §5.8, §14.4) against a stand-in
//! for the accounts service on an ephemeral loopback port: the login page and its calls, the
//! Bearer check on `/ws` and `/api/transcribe`, the device approval, and the hand-over of the
//! session's tokens to the app-server with their refresh.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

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

const HOST: &str = "127.0.0.1:3100";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The accounts service: `at1` and `at2` are valid access tokens of `ann`, a refresh gives `at2`.
const FIRST_ELSEWHERE: &str = "box has no accounts yet. Its first account is made on box itself.";

async fn accounts(group_binding: Arc<AtomicBool>, group_checks: Arc<AtomicUsize>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        let binding_active = Arc::new(AtomicBool::new(true));
        loop {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            let binding_active = binding_active.clone();
            let group_binding = group_binding.clone();
            let group_checks = group_checks.clone();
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
                let bearer_ok = text.contains("Authorization: Bearer at1") || text.contains("Authorization: Bearer at2");
                let (status, answer) = if first.starts_with("POST /oauth/token") {
                    if body.contains("create=true") {
                        // What a node with no account yet answers a caller that is not on it (AUTH §8.6).
                        (403, json!({ "error": "first_account_on_node", "error_description": FIRST_ELSEWHERE }))
                    } else if body.contains("grant_type=password") && body.contains("password=pw") {
                        (200, json!({ "access_token": "at1", "refresh_token": "rt1" }))
                    } else if body.contains("grant_type=refresh_token") && body.contains("refresh_token=rt1") {
                        (200, json!({ "access_token": "at2", "refresh_token": "rt2" }))
                    } else {
                        (400, json!({ "error": "invalid_grant", "error_description": "Wrong name or password." }))
                    }
                } else if first.starts_with("GET /ragon/v1/users/me") && bearer_ok {
                    // A session JWT, as accounts_oauth.py answers it: never a binding's key.
                    (200, json!({ "username": "ann", "user_id": 7, "role": "admin", "must_change": false, "has_password": true, "binding_verified": false }))
                } else if first.starts_with("GET /ragon/v1/users/me") && text.contains("Authorization: Bearer group-fixture") {
                    group_checks.fetch_add(1, Ordering::SeqCst);
                    (200, json!({ "username": "fixture", "user_id": "7", "key_name": "bridge-group", "binding_verified": group_binding.load(Ordering::SeqCst) }))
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
                } else if first.starts_with("POST /oauth/device/approve") && bearer_ok {
                    (200, json!({ "approved": body.contains("ABCD1234") }))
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
    let (server, dir) = server_without_account(tag).await;
    std::fs::create_dir_all(&server.config.state_dir).unwrap();
    std::fs::write(server.config.state_dir.join("served-account.json"), r#"{"user_id": "7", "username": "ann"}"#).unwrap();
    (server, dir)
}

/// A new, empty, owner-only folder under a name nobody can predict, made with `create_dir` (which
/// fails on an existing path or a planted link): nothing is ever removed that this test did not make.
fn fresh_root(tag: &str) -> PathBuf {
    use rand::Rng;
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    for _ in 0..16 {
        let path = std::env::temp_dir().join(format!("al-{tag}-{}-{:016x}", std::process::id(), rand::rng().random::<u64>()));
        if builder.create(&path).is_ok() {
            return path;
        }
    }
    panic!("no fresh scratch folder could be created");
}

/// A `ragon web` whose home names no account yet.
async fn server_without_account(tag: &str) -> (Arc<Server>, Scratch) {
    let dir = fresh_root(tag);
    let config = Config { accounts_addr: accounts(Arc::new(AtomicBool::new(true)), Arc::default()).await, ..Config::for_test(&dir, dir.join("home"), 3100) };
    (Server::new(config).unwrap(), Scratch(dir))
}

fn req(method: &str, uri: &str) -> axum::http::request::Builder {
    Request::builder().method(method).uri(uri).header(header::HOST, HOST).header(header::ORIGIN, format!("http://{HOST}"))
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
    for path in ["/ws", "/api/transcribe"] {
        let method = if path == "/ws" { "GET" } else { "POST" };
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
    // A second request uses the rotated refresh token, which the stand-in no longer knows.
    let answer = server.login.refresh_answer(json!(42)).await;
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
        ("GET", "/api/night/status"),
        ("GET", "/api/automations"),
        ("GET", "/api/automations/reports"),
        ("PATCH", "/api/automations/daily"),
        ("POST", "/api/automations/daily/run"),
        // Writes pass the route gate for a binding key; the caller check wants the owner's YES.
        ("POST", "/api/automations"),
        ("DELETE", "/api/automations/daily"),
    ] {
        let (status, _) = call(&server, req(method, path).header(header::AUTHORIZATION, "Bearer sk-ragon-bk1").body(Body::empty()).unwrap()).await;
        assert_ne!(status, StatusCode::UNAUTHORIZED, "{method} {path} with the binding key");
        for other in ["Bearer at1", "Bearer sk-ragon-own"] {
            let (status, _) = call(&server, req(method, path).header(header::AUTHORIZATION, other).body(Body::empty()).unwrap()).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path} with {other}");
        }
    }
    let overlong_path = format!("/api/automations/{}", "a".repeat(129));
    for (method, path) in [
        ("GET", "/api/automations/runs"),
        ("POST", "/api/automations/runs/run-1/read"),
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
        let (status, _) = call(&server, req(method, path).header(header::AUTHORIZATION, "Bearer sk-ragon-bk1").body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path} stays closed to a binding key");
    }
    // The binding key still opens the voice upload, as the JWT does.
    let (status, _) = call(&server, req("POST", "/api/transcribe").header(header::AUTHORIZATION, "Bearer sk-ragon-bk1").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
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
            ("POST", "/api/transcribe"),
            ("GET", "/api/ask/files"),
            ("GET", "/api/airgapped"),
            ("GET", "/api/chat/settings"),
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

#[tokio::test]
async fn a_server_that_serves_one_account_refuses_every_other_account() {
    let (server, _dir) = server_for("served").await;
    for path in ["/ws", "/api/transcribe"] {
        let method = if path == "/ws" { "GET" } else { "POST" };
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
    let code = ragon_web_server::auth::issue_login_code(&server.config.state_dir).unwrap();
    let response = server::router(server.clone())
        .oneshot(Request::builder().uri(format!("/login?code={code}")).header(header::HOST, HOST).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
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
    let (server, _dir) = server_for("pairbridge").await;
    let code = ragon_web_server::auth::issue_pairing_code(&server.config.state_dir).unwrap();
    for name in ["signal-bridge", "signal-work"] {
        let (status, body) = call(&server, pair_form(&code, name)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{name}: {body}");
        assert_eq!(body, ragon_web_server::server::BRIDGE_PAIRS_THROUGH_ITS_ACCOUNT);
    }
    // The code was not used up: a browser still pairs with it.
    let (status, _) = call(&server, pair_form(&code, "phone")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    // A home with no account (accounts off) pairs a bridge as before.
    let (server, _dir) = server_without_account("pairbridge-off").await;
    let code = ragon_web_server::auth::issue_pairing_code(&server.config.state_dir).unwrap();
    let (status, _) = call(&server, pair_form(&code, "signal-bridge")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
}

#[test]
fn the_served_account_is_the_file_s_else_the_signed_in_entry_s() {
    let dir = PathBuf::from("/tmp").join(format!("al-served-in-{}", std::process::id()));
    let (state, home) = (dir.join("state"), dir.join("home"));
    std::fs::create_dir_all(&state).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let _scratch = Scratch(dir);
    assert_eq!(server::served_account_in(&state, &home), None);
    std::fs::write(home.join("auth.json"), r#"{"version":1,"active":"n1","entries":{"n1":{"tokens":{"account_id":"u-1"}}}}"#).unwrap();
    assert_eq!(server::served_account_in(&state, &home).as_deref(), Some("u-1"));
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

/// POST `/api/bridge/answers-session` with the given headers; the `Set-Cookie` pair it issued, if any.
async fn answers_session_for(server: &Arc<Server>, header_name: header::HeaderName, value: Option<String>) -> (StatusCode, Option<String>) {
    let mut builder = req("POST", "/api/bridge/answers-session");
    if let Some(value) = value {
        builder = builder.header(header_name, value);
    }
    let response = server::router(server.clone()).oneshot(builder.body(Body::empty()).unwrap()).await.unwrap();
    let cookie = response.headers().get(header::SET_COOKIE).and_then(|v| v.to_str().ok()).map(|v| v.split(';').next().unwrap_or_default().to_string());
    (response.status(), cookie)
}

#[tokio::test]
async fn the_server_mints_an_answers_only_session_for_a_verified_bridge_and_nobody_else() {
    let (server, _dir) = server_for("answerssession").await;
    // A binding key gets a session the server itself marks answers-only (never a bridge or owner session).
    let (status, cookie) = answers_session_for(&server, header::AUTHORIZATION, Some("Bearer sk-ragon-bk1".to_string())).await;
    assert_eq!(status, StatusCode::OK);
    let cookie = cookie.expect("a session cookie");
    assert!(cookie.starts_with("ragon_session="), "{cookie}");
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(header::COOKIE, cookie.parse().unwrap());
    assert!(server.answers_session(&headers) && !server.bridge_session(&headers) && !server.owner_session(&headers));
    // That session opens no ordinary route and cannot mint another.
    let (status, again) = answers_session_for(&server, header::COOKIE, Some(cookie.clone())).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(again.is_none());
    let (status, _) = call(&server, req("GET", "/api/chat/settings").header(header::COOKIE, &cookie).body(Body::empty()).unwrap()).await;
    assert!(status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN || status == StatusCode::SEE_OTHER, "{status}");
    // An ordinary credential (a person's token or own key, another account's key), an arbitrary cookie and no credential: refused, nothing issued.
    for other in ["at1", "sk-ragon-own", "bt1"] {
        let (status, cookie) = answers_session_for(&server, header::AUTHORIZATION, Some(format!("Bearer {other}"))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{other}");
        assert!(cookie.is_none(), "{other}");
    }
    for value in [Some("ragon_device=guess".to_string()), Some("ragon_session=guess".to_string()), None] {
        let (status, cookie) = answers_session_for(&server, header::COOKIE, value.clone()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{value:?}");
        assert!(cookie.is_none());
    }
}

#[tokio::test]
async fn a_paired_signal_bridge_device_gets_an_answers_only_session_and_a_browser_device_does_not() {
    let (server, _dir) = server_without_account("answersdevice").await;
    let paired = |name: &'static str| {
        let server = server.clone();
        async move {
            let code = ragon_web_server::auth::issue_pairing_code(&server.config.state_dir).unwrap();
            let response = server::router(server.clone()).oneshot(pair_form(&code, name)).await.unwrap();
            assert_eq!(response.status(), StatusCode::SEE_OTHER, "{name}");
            response.headers().get_all(header::SET_COOKIE).iter().filter_map(|v| v.to_str().ok()).map(|v| v.split(';').next().unwrap_or_default().to_string()).find(|c| c.starts_with("ragon_device=")).expect("a device cookie")
        }
    };
    let bridge = paired("signal-bridge").await;
    let (status, cookie) = answers_session_for(&server, header::COOKIE, Some(bridge)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(cookie.is_some_and(|c| c.starts_with("ragon_session=")));
    let phone = paired("phone").await;
    let (status, cookie) = answers_session_for(&server, header::COOKIE, Some(phone)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "an ordinary paired device is no bridge");
    assert!(cookie.is_none());
}

#[test]
fn a_fresh_root_is_never_a_path_that_already_exists() {
    let first = fresh_root("fresh");
    std::fs::write(first.join("keep"), "x").unwrap();
    let second = fresh_root("fresh");
    assert_ne!(first, second);
    assert!(first.join("keep").exists(), "a second root did not clear the first");
    let _ = std::fs::remove_dir_all(&first);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&second).unwrap().permissions().mode() & 0o777, 0o700);
    }
    let _ = std::fs::remove_dir_all(&second);
}

/// The answers-only session is bound to the credential that issued it (GR-9): revoking or narrowing
/// that device ends the live link and refuses reuse, and a reconnect replaces the session.
type Socket = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

async fn connect_socket(port: u16, cookie: &str) -> Result<Socket, tokio_tungstenite::tungstenite::Error> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut request = format!("ws://{HOST}/ws").into_client_request()?;
    request.headers_mut().insert(header::COOKIE, cookie.parse().unwrap());
    request.headers_mut().insert(header::ORIGIN, format!("http://{HOST}").parse().unwrap());
    let stream = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    tokio_tungstenite::client_async(request, stream).await.map(|(socket, _)| socket)
}

async fn assert_idle_socket_ended(socket: Socket) {
    assert_socket_ended_by(socket, tokio::time::Instant::now() + std::time::Duration::from_secs(5)).await;
}

async fn assert_socket_ended_by(mut socket: Socket, deadline: tokio::time::Instant) {
    use futures::StreamExt;
    use tokio_tungstenite::tungstenite::{Error, Message, error::ProtocolError};
    let frame = tokio::time::timeout_at(deadline, socket.next()).await.expect("idle tab stayed open");
    assert!(matches!(frame, None | Some(Ok(Message::Close(_))) | Some(Err(Error::Protocol(ProtocolError::ResetWithoutClosingHandshake)))));
}

async fn assert_cookie_refused(port: u16, cookie: &str) {
    let Err(tokio_tungstenite::tungstenite::Error::Http(response)) = connect_socket(port, cookie).await else { panic!("expected handshake refusal") };
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn replacement_revocation_and_narrowing_end_idle_tabs_and_refuse_cookie_reuse() {
    use ragon_web_server::auth;
    let (server, _dir) = server_without_account("answersparent").await;
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = server::router(server.clone());
    let serving = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (id, token) = auth::add_device(&server.config.state_dir, "signal-bridge").unwrap();
    let device = format!("ragon_device={token}");
    let mint = || answers_session_for(&server, header::COOKIE, Some(device.clone()));
    let first = mint().await.1.unwrap();
    let old = connect_socket(port, &first).await.unwrap();
    let second = mint().await.1.unwrap();
    assert_idle_socket_ended(old).await;
    assert_cookie_refused(port, &first).await;

    let old = connect_socket(port, &second).await.unwrap();
    auth::set_scope(&server.config.state_dir, &id, auth::Scope::Watch).unwrap();
    // Even an idle socket that misses both changes loses its original grant.
    auth::set_scope(&server.config.state_dir, &id, auth::Scope::Control).unwrap();
    assert_idle_socket_ended(old).await;
    assert_cookie_refused(port, &second).await;

    let third = mint().await.1.unwrap();
    let old = connect_socket(port, &third).await.unwrap();
    auth::revoke_device_by_id(&server.config.state_dir, &id).unwrap();
    assert_idle_socket_ended(old).await;
    assert_cookie_refused(port, &third).await;
    serving.abort();
}

#[tokio::test]
async fn withdrawing_binding_attestation_ends_an_idle_tab_and_refuses_a_cached_binding() {
    use futures::{SinkExt, StreamExt};
    use std::time::Duration;
    use tokio_tungstenite::tungstenite::Message;
    let dir = Scratch(fresh_root("group-binding"));
    let checks = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicBool::new(true));
    let server = Server::new(Config {
        accounts_addr: accounts(active.clone(), checks.clone()).await,
        ..Config::for_test(&dir.0, dir.0.join("home"), 3100)
    }).unwrap();
    std::fs::write(server.config.state_dir.join(server::SERVED_ACCOUNT), r#"{"user_id":"7"}"#).unwrap();
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = server::router(server.clone());
    let serving = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mint = || answers_session_for(&server, header::AUTHORIZATION, Some("Bearer group-fixture".into()));
    let cookie = mint().await.1.unwrap();
    let issued = tokio::time::Instant::now();
    let mint_checks = checks.load(Ordering::SeqCst);
    assert_eq!(mint_checks, 1, "one fresh attestation at issuance");
    let mut socket = connect_socket(port, &cookie).await.unwrap();
    let idle = connect_socket(port, &cookie).await.unwrap();
    let app_server = ragon_web_server::app_server::TestListener::bind(&server.config.socket).unwrap();
    let producer = tokio::spawn(async move {
        let stream = app_server.accept().await.unwrap();
        let mut upstream = tokio_tungstenite::accept_async(stream).await.unwrap();
        for n in 0..100 {
            let frame = json!({"method": "item/agentMessage/delta", "params": {"delta": n.to_string()}});
            upstream.send(Message::text(frame.to_string())).await.unwrap();
        }
        // Keep the upstream open until the test ends.
        while upstream.next().await.is_some() {}
    });
    let start = json!({"call": 1, "message": {"type": "work/start"}});
    socket.send(Message::text(start.to_string())).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut received = 0;
        let mut started = false;
        while received < 100 || !started {
            let frame = socket.next().await.unwrap().unwrap().into_text().unwrap();
            let value: Value = serde_json::from_str(&frame).unwrap();
            if value["answer"] == 1 {
                assert!(value.get("result").is_some(), "{value}");
                started = true;
            } else if let Some(delta) = value.pointer("/event/payload/params/delta") {
                assert_eq!(delta, &json!(received.to_string()));
                received += 1;
            }
        }
    }).await.expect("did not receive the streamed turn");
    assert_eq!(checks.load(Ordering::SeqCst), mint_checks, "admission and frames reused the issuing attestation");

    // Two tabs, one shared renewal after a full idle TTL. Withdrawal ends both by the next one.
    tokio::time::sleep_until(issued + Duration::from_secs(31)).await;
    assert_eq!(checks.load(Ordering::SeqCst), mint_checks + 1);
    active.store(false, Ordering::SeqCst);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    tokio::join!(assert_socket_ended_by(socket, deadline), assert_socket_ended_by(idle, deadline));
    assert_eq!(checks.load(Ordering::SeqCst), mint_checks + 2);
    producer.abort();
    assert_cookie_refused(port, &cookie).await;
    assert_eq!(mint().await.0, StatusCode::UNAUTHORIZED);
    serving.abort();
}
