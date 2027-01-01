//! The phone page (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §8, RS-3; tests for RS7). No real
//! network beyond loopback, no real `ragon`, no real app-server, no relay box and no overlay: the
//! three routes are made by the request's `Host` and forwarding headers, the app-server is a
//! stand-in on a scratch Unix socket, and the primary is a stand-in on an ephemeral loopback port.

use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use futures::SinkExt;
use futures::StreamExt;
use ragon_web_server::app_server::Launch;
use ragon_web_server::auth;
use ragon_web_server::phone;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

mod own_primary;

const LAN: &str = "lan-box.test:3100";
const OVERLAY: &str = "ragon-0001.netbird.selfhosted:3100";
const INTERNET: &str = "home.example.org:3100";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Scratch {
    let dir = std::env::temp_dir().join(format!("lw-phone-{tag}-{}", auth::random_hex(8)));
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&dir).expect("create a fresh private test directory");
    Scratch(dir)
}

#[test]
fn same_tag_scratch_directories_have_independent_lifetimes() {
    let first = scratch("same");
    let marker = first.0.join("keep");
    std::fs::write(&marker, b"first").unwrap();
    let second = scratch("same");
    assert_ne!(first.0, second.0);
    drop(second);
    assert_eq!(std::fs::read(marker).unwrap(), b"first");
}

fn config(dir: &Path, port: u16) -> Config {
    let codex_home = dir.join("home");
    let state_dir = auth::state_dir(&codex_home);
    Config {
        codex_home,
        socket: dir.join("run").join("s.sock"),
        launch: Launch { ragon: PathBuf::from("/bin/true"), env: Vec::new(), log: state_dir.join("app-server.log") },
        images_dir: dir.join("images"),
        speech_addr: "127.0.0.1:9".to_string(),
        accounts_addr: "127.0.0.1:9".to_string(),
        user_config: Some(dir.join("user/config.toml")),
        forge_url: None,
        phone_admin: None,
        monitor: None,
        monitor_store: None,
        // Not on this machine, so no test asks a gate it did not start.
        accounts_url: Some("http://primary.example.org:8000".to_string()),
        state_dir,
        port,
        // The names this node answers to: the LAN address, the overlay name and the relay box's name.
        lan_names: vec!["lan-box.test".to_string(), "ragon-0001.netbird.selfhosted".to_string(), "home.example.org".to_string()],
        public_names: Vec::new(),
    }
}

/// A request by one of the three routes: the relay box adds forwarding headers, the others do not.
fn by(route: &str, method: &str, uri: &str, cookie: Option<&str>, body: Body) -> Request<Body> {
    let (host, port) = match route {
        "lan" => (LAN.to_string(), 3100),
        "overlay" => (OVERLAY.to_string(), 3100),
        _ => (INTERNET.to_string(), 3100),
    };
    let mut builder = Request::builder().method(method).uri(uri).header(header::HOST, host);
    if route == "internet" {
        builder = builder.header("x-forwarded-for", "203.0.113.9");
    }
    if method != "GET" {
        builder = builder.header(header::ORIGIN, format!("http://{}", if route == "lan" { LAN } else if route == "overlay" { OVERLAY } else { INTERNET }));
        let _ = port;
    }
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    builder.header(header::CONTENT_TYPE, "application/json").body(body).unwrap()
}

async fn call(server: &Arc<Server>, request: Request<Body>) -> (StatusCode, String) {
    let response = server::router(server.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

/// A person's credential for the router: the node's own internal session, as the public listener
/// presents for a visitor it signed in. A one-time code signs in no browser, and the accounts
/// service a real sign-in needs does not run here (auth_account.rs covers it with a stand-in).
async fn sign_in(server: &Arc<Server>) -> String {
    format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session())
}

fn enable_phone_page(server: &Server) {
    std::fs::write(server.config.state_dir.join(phone::PAGE_MARKER), "").unwrap();
}

/// The node's own sign-in: `{"https://ragon.dev/auth":{"sid":1}}` as a token's claims.
const NODE_TOKEN: &str = "h.eyJodHRwczovL3JhZ29uLmRldi9hdXRoIjp7InNpZCI6MX19.node";

/// A stand-in accounts service: `NODE_TOKEN` is ada's session, every other Bearer is refused.
async fn fake_accounts() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 8192];
            let n = stream.read(&mut buffer).await.unwrap();
            let seen = String::from_utf8_lossy(&buffer[..n]).to_ascii_lowercase();
            let known = seen.contains(&format!("authorization: bearer {}\r\n", NODE_TOKEN.to_ascii_lowercase()));
            let (status, answer) = if known { ("200 OK", r#"{"username":"ada","user_id":"u1","role":"user"}"#) } else { ("401 Unauthorized", "{}") };
            let _ = stream
                .write_all(format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len()).as_bytes())
                .await;
        }
    });
    address
}

fn record_sign_in(dir: &Path, token: &str) {
    own_primary::sign_in(dir, &dir.join("home"), "u1", token);
}

/// A server on the machine at `dir`, which is its own primary.
fn node_server(dir: &Path, change: impl FnOnce(&mut Config)) -> Arc<Server> {
    let mut config = config(dir, 3100);
    change(&mut config);
    let server = Server::new(config).unwrap();
    own_primary::runs_on(&server, dir);
    server
}

/// A server whose node is signed in as the account it serves.
async fn signed_in_node(dir: &Path) -> Arc<Server> {
    record_sign_in(dir, NODE_TOKEN);
    let accounts_addr = fake_accounts().await;
    node_server(dir, |config| config.accounts_addr = accounts_addr)
}

fn write_ragon_config(server: &Server, contents: &str) {
    std::fs::create_dir_all(&server.config.codex_home).unwrap();
    std::fs::write(server.config.codex_home.join("config.toml"), contents).unwrap();
}

const PHONE_ENDPOINTS: [(&str, &str, StatusCode); 5] = [
    ("GET", "/phone", StatusCode::OK),
    ("GET", "/phone.js", StatusCode::OK),
    ("GET", "/phone-sw.js", StatusCode::OK),
    ("GET", "/api/phone/route", StatusCode::OK),
    ("POST", "/api/phone/cloud-task", StatusCode::SERVICE_UNAVAILABLE),
];

#[tokio::test]
async fn phone_page_off_hides_every_endpoint_even_with_internet_enabled() {
    let scratch = scratch("page-off");
    let server = Server::new(config(&scratch.0, 3100)).unwrap();
    std::fs::write(server.config.state_dir.join(phone::INTERNET_MARKER), "").unwrap();
    let cookie = sign_in(&server).await;
    for (method, path, _) in PHONE_ENDPOINTS {
        let (status, _) = call(&server, by("lan", method, path, Some(&cookie), Body::empty())).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
    }
}

#[tokio::test]
async fn phone_page_on_exposes_every_local_endpoint_to_a_signed_in_browser() {
    let scratch = scratch("page-on");
    let server = Server::new(config(&scratch.0, 3100)).unwrap();
    enable_phone_page(&server);
    write_ragon_config(&server, "[features]\nremote_sessions = true\n");
    let cookie = sign_in(&server).await;
    for (method, path, expected) in PHONE_ENDPOINTS {
        let (status, _) = call(&server, by("lan", method, path, Some(&cookie), Body::empty())).await;
        assert_eq!(status, expected, "{method} {path}");
    }
}

#[tokio::test]
async fn remote_sessions_switch_gates_notifications_without_disabling_the_phone_page() {
    let scratch = scratch("notification-switch");
    let server = Server::new(config(&scratch.0, 3100)).unwrap();
    enable_phone_page(&server);
    let cookie = sign_in(&server).await;
    for (config, enabled) in [
        (None, false),
        (Some("[features]\nremote_sessions = true\n"), true),
        (Some("[features]\nremote_sessions = false\n"), false),
        (Some("[features]\nremote_sessions = \"true\"\n"), false),
        (Some("[features\nremote_sessions = true\n"), false),
    ] {
        if let Some(config) = config {
            write_ragon_config(&server, config);
        }
        let get = |path| by("lan", "GET", path, Some(&cookie), Body::empty());
        assert_eq!(call(&server, get("/phone")).await.0, StatusCode::OK);
        let (status, body) = call(&server, get("/api/phone/route")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["notifications"], json!(enabled), "{config:?}");
        let worker_status = if enabled { StatusCode::OK } else { StatusCode::NOT_FOUND };
        assert_eq!(call(&server, get("/phone-sw.js")).await.0, worker_status, "{config:?}");
    }
}

const ROUTES: [&str; 3] = ["lan", "overlay", "internet"];

#[tokio::test]
#[ignore = "bug #5285: a phone opened cross-site never retries its Strict session cookie"]
async fn a_cross_site_phone_document_retries_once_under_the_same_sign_in_guard() {
    let scratch = scratch("same-site-retry");
    let server = Server::new(config(&scratch.0, 3100)).unwrap();
    enable_phone_page(&server);
    let navigate = |path, site, destination, cookie| {
        let mut request = by("lan", "GET", path, cookie, Body::empty());
        let headers = request.headers_mut();
        headers.insert(header::ACCEPT, header::HeaderValue::from_static("text/html"));
        headers.insert("sec-fetch-site", header::HeaderValue::from_static(site));
        headers.insert("sec-fetch-mode", header::HeaderValue::from_static("navigate"));
        headers.insert("sec-fetch-dest", header::HeaderValue::from_static(destination));
        request
    };

    for site in ["cross-site", "none"] {
        let (status, document) =
            call(&server, navigate("/phone", site, "document", None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(document.contains("location.replace"), "{document}");
        assert!(!document.contains("id=\"sessions\""), "{document}");
    }
    for (path, site, destination) in [
        ("/phone?phone_retry=1", "none", "document"),
        ("/phone", "same-origin", "document"),
        ("/phone", "cross-site", "iframe"),
        ("/api/phone/route", "cross-site", "document"),
    ] {
        let (status, refusal) = call(&server, navigate(path, site, destination, None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        assert!(!refusal.contains("location.replace"), "{path}: {refusal}");
    }
    let cookie = sign_in(&server).await;
    let (status, phone) = call(
        &server,
        navigate("/phone?phone_retry=1", "same-origin", "document", Some(&cookie)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(phone.contains("id=\"sessions\""), "{phone}");
}

#[tokio::test]
async fn a_request_without_sign_in_is_refused_on_each_route_and_nothing_is_served() {
    let scratch = scratch("unauth");
    let server = Server::new(config(&scratch.0, 3100)).unwrap();
    enable_phone_page(&server);
    // Even with the internet route switched on, and a forged credential.
    std::fs::write(server.config.state_dir.join(phone::INTERNET_MARKER), "").unwrap();
    for route in ROUTES {
        for (method, uri) in [("GET", "/phone"), ("GET", "/phone.js"), ("GET", "/phone-sw.js"), ("GET", "/api/phone/route"), ("POST", "/api/phone/cloud-task"), ("GET", "/ws")] {
            for cookie in [None, Some("ragon_session=forged"), Some("ragon_device=forged")] {
                let (status, body) = call(&server, by(route, method, uri, cookie, Body::from("{}"))).await;
                assert_eq!(status, StatusCode::UNAUTHORIZED, "{route} {method} {uri} {cookie:?}");
                assert!(!body.contains("Cloud task") && !body.contains("sessions()"), "{route} {uri} leaked the page");
            }
        }
    }
}

#[tokio::test]
async fn the_page_is_served_on_the_lan_and_the_overlay_and_the_internet_only_when_switched_on() {
    let scratch = scratch("routes");
    let server = Server::new(config(&scratch.0, 3100)).unwrap();
    enable_phone_page(&server);
    let cookie = sign_in(&server).await;
    for (route, want) in [("lan", "lan"), ("overlay", "overlay")] {
        let (status, page) = call(&server, by(route, "GET", "/phone", Some(&cookie), Body::empty())).await;
        assert_eq!(status, StatusCode::OK, "{route}");
        assert!(page.contains("/phone.js") && page.contains("Cloud task"));
        let (status, body) = call(&server, by(route, "GET", "/api/phone/route", Some(&cookie), Body::empty())).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["route"], want);
        let (status, script) = call(&server, by(route, "GET", "/phone.js", Some(&cookie), Body::empty())).await;
        assert_eq!(status, StatusCode::OK);
        assert!(script.contains("thread/resume") && script.contains("requestApproval") && script.contains("/api/phone/cloud-task"));
    }
    // Signed in but the internet route is off: refused, the page is not sent.
    for uri in ["/phone", "/phone.js", "/api/phone/route"] {
        let (status, body) = call(&server, by("internet", "GET", uri, Some(&cookie), Body::empty())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
        assert!(!body.contains("<script"));
    }
    let (status, _) = call(&server, by("internet", "POST", "/api/phone/cloud-task", Some(&cookie), Body::from("{}"))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Switched on, a signed-in request is served and told its route; an unsigned one still is not.
    std::fs::write(server.config.state_dir.join(phone::INTERNET_MARKER), "").unwrap();
    let (status, body) = call(&server, by("internet", "GET", "/api/phone/route", Some(&cookie), Body::empty())).await;
    assert_eq!(status, StatusCode::OK);
    let told: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(told["route"], "internet");
    assert_eq!(told["risk"], phone::RISK_SENTENCE, "the internet route carries the risk sentence");
    let (_, lan) = call(&server, by("lan", "GET", "/api/phone/route", Some(&cookie), Body::empty())).await;
    assert_eq!(serde_json::from_str::<Value>(&lan).unwrap()["risk"], "", "no risk sentence off the internet route");
    let (_, script) = call(&server, by("internet", "GET", "/phone.js", Some(&cookie), Body::empty())).await;
    assert!(script.contains("no risk notice"), "the page must refuse to open without the sentence");
    let (status, _) = call(&server, by("internet", "GET", "/phone", None, Body::empty())).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // A client on the LAN cannot pose as the overlay or the LAN by a header: forwarded is internet.
    let (status, _) = call(&server, {
        let mut request = by("lan", "GET", "/phone", Some(&cookie), Body::empty());
        request.headers_mut().insert("x-forwarded-for", "203.0.113.9".parse().unwrap());
        std::fs::remove_file(server.config.state_dir.join(phone::INTERNET_MARKER)).unwrap();
        request
    })
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// A stand-in primary on loopback: answers one create call, keeping what it received. Like the
/// gate, it answers 401 to a create without the node's credential.
async fn fake_primary(dir: &Path) -> (String, tokio::sync::oneshot::Receiver<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let (kept, received) = tokio::sync::oneshot::channel();
    let tls = own_primary::acceptor(dir);
    tokio::spawn(async move {
        // A client that does not like the certificate says nothing.
        let Ok(mut stream) = tls.accept(listener.accept().await.unwrap().0).await else { return };
        let mut seen = Vec::new();
        let mut buffer = [0u8; 4096];
        loop {
            let n = stream.read(&mut buffer).await.unwrap();
            seen.extend_from_slice(&buffer[..n]);
            let text = String::from_utf8_lossy(&seen).into_owned();
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let length = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                if body.len() >= length {
                    break;
                }
            }
            if n == 0 {
                break;
            }
        }
        let signed = String::from_utf8_lossy(&seen).to_ascii_lowercase().contains(&format!("\r\nauthorization: bearer {}\r\n", NODE_TOKEN.to_ascii_lowercase()));
        let (line, answer) = if signed { ("200 OK", r#"{"task":{"id":"task_1"},"id":"task_1"}"#) } else { ("401 Unauthorized", r#"{"error":{"message":"Sign in with ragon login."}}"#) };
        stream
            .write_all(format!("HTTP/1.1 {line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len()).as_bytes())
            .await
            .unwrap();
        let _ = kept.send(String::from_utf8_lossy(&seen).into_owned());
    });
    (address, received)
}

#[tokio::test]
async fn a_cloud_task_goes_to_the_primary_with_checked_fields_and_the_nodes_credential() {
    let scratch = scratch("cloud");
    let server = signed_in_node(&scratch.0).await;
    enable_phone_page(&server);
    let cookie = sign_in(&server).await;
    let task = |body: Value| Body::from(body.to_string());
    let good = json!({ "environment_id": "env-1", "prompt": "fix the build", "branch": "main", "extra": "dropped" });
    // No gate on this machine: a sentence, nothing sent.
    let (status, _) = call(&server, by("lan", "POST", "/api/phone/cloud-task", Some(&cookie), task(good.clone()))).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    // A primary that is not on loopback is not used.
    std::fs::write(server.config.state_dir.join(phone::PRIMARY_MARKER), "primary.example.org:8000").unwrap();
    let (status, _) = call(&server, by("lan", "POST", "/api/phone/cloud-task", Some(&cookie), task(good.clone()))).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (address, received) = fake_primary(&scratch.0).await;
    std::fs::write(server.config.state_dir.join(phone::PRIMARY_MARKER), &address).unwrap();
    let chunks = futures::stream::iter([
        Ok::<_, std::io::Error>(vec![b' '; phone::PROMPT_MAX]),
        Ok(vec![b' '; 1025]),
    ]);
    let (status, _) = call(&server, by("lan", "POST", "/api/phone/cloud-task", Some(&cookie), Body::from_stream(chunks))).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    for bad in [json!({ "environment_id": "e", "prompt": "" }), json!({ "environment_id": "a b", "prompt": "p" }), json!({ "environment_id": "a.b", "prompt": "p" }), json!({ "environment_id": "e", "prompt": "p", "branch": ".x" }), json!({ "environment_id": "e", "prompt": "p", "branch": 7 }), json!({ "environment_id": "e", "prompt": "p", "branch": true }), json!({ "environment_id": "e", "prompt": "p", "branch": ["main"] }), json!({ "environment_id": "e", "prompt": "p", "branch": null })] {
        let (status, _) = call(&server, by("lan", "POST", "/api/phone/cloud-task", Some(&cookie), task(bad))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let (status, answer) = call(&server, by("overlay", "POST", "/api/phone/cloud-task", Some(&cookie), task(good))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(serde_json::from_str::<Value>(&answer).unwrap()["task"]["id"], "task_1");
    let seen = received.await.unwrap();
    assert!(seen.starts_with("POST /backend-api/wham/tasks "), "{seen}");
    assert!(!seen.to_ascii_lowercase().contains("cookie") && !seen.contains(&cookie), "the page's credential was passed on");
    let body: Value = serde_json::from_str(seen.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(body["new_task"]["environment_id"], "env-1");
    assert_eq!(body["input_items"][0]["content"][0]["text"], "fix the build");
    assert!(!seen.contains("dropped"));
    assert_eq!(body["new_task"]["branch"], "main");
    // The primary's own refusal reaches the page with its status and its error shape (RS4: 429).
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    std::fs::write(server.config.state_dir.join(phone::PRIMARY_MARKER), listener.local_addr().unwrap().to_string()).unwrap();
    let tls = own_primary::acceptor(&scratch.0);
    tokio::spawn(async move {
        let mut stream = tls.accept(listener.accept().await.unwrap().0).await.unwrap();
        let mut buffer = [0u8; 8192];
        let _ = stream.read(&mut buffer).await;
        let answer = r#"{"error":{"message":"Too many tasks.","code":"too_many_tasks"}}"#;
        let _ = stream
            .write_all(format!("HTTP/1.1 429 Too Many Requests\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len()).as_bytes())
            .await;
    });
    let (status, answer) = call(&server, by("lan", "POST", "/api/phone/cloud-task", Some(&cookie), task(json!({ "environment_id": "env-1", "prompt": "p" })))).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{answer}");
    assert_eq!(serde_json::from_str::<Value>(&answer).unwrap()["error"]["code"], "too_many_tasks");
}

#[tokio::test]
async fn with_only_the_page_switched_on_a_cloud_task_goes_to_this_machines_own_gate() {
    let scratch = scratch("owngate");
    record_sign_in(&scratch.0, NODE_TOKEN);
    let accounts_addr = fake_accounts().await;
    let (address, received) = fake_primary(&scratch.0).await;
    let accounts_url = Some(format!("http://{address}"));
    let server = node_server(&scratch.0, |config| {
        config.accounts_addr = accounts_addr;
        config.accounts_url = accounts_url;
    });
    enable_phone_page(&server);
    let cookie = sign_in(&server).await;
    let start = || by("lan", "POST", "/api/phone/cloud-task", Some(&cookie), Body::from(json!({ "environment_id": "env-1", "prompt": "p" }).to_string()));
    // A file that names another machine is refused; it is not passed over for the default.
    let marker = server.config.state_dir.join(phone::PRIMARY_MARKER);
    std::fs::write(&marker, "primary.example.org:8000").unwrap();
    assert_eq!(call(&server, start()).await.0, StatusCode::SERVICE_UNAVAILABLE);
    std::fs::remove_file(&marker).unwrap();
    let (status, answer) = call(&server, start()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(received.await.unwrap().starts_with("POST /backend-api/wham/tasks "));
}

#[tokio::test]
async fn a_node_with_no_usable_sign_in_for_the_served_account_sends_nothing() {
    let scratch = scratch("nocred");
    let accounts_addr = fake_accounts().await;
    let server = node_server(&scratch.0, |config| config.accounts_addr = accounts_addr);
    enable_phone_page(&server);
    let cookie = sign_in(&server).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    std::fs::write(server.config.state_dir.join(phone::PRIMARY_MARKER), listener.local_addr().unwrap().to_string()).unwrap();
    let start = || by("lan", "POST", "/api/phone/cloud-task", Some(&cookie), Body::from(json!({ "environment_id": "env-1", "prompt": "p" }).to_string()));
    // No sign-in at all, one the accounts service refuses, and a good one of another account.
    let refused = |step: &'static str, (status, answer): (StatusCode, String)| {
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{step}: {answer}");
        assert!(answer.contains("ragon login"), "{step}: {answer}");
    };
    refused("none", call(&server, start()).await);
    record_sign_in(&scratch.0, "h.eyJodHRwczovL3JhZ29uLmRldi9hdXRoIjp7InNpZCI6MX19.revoked");
    refused("revoked", call(&server, start()).await);
    record_sign_in(&scratch.0, NODE_TOKEN);
    std::fs::write(server.config.state_dir.join(server::SERVED_ACCOUNT), r#"{"user_id":"u2"}"#).unwrap();
    refused("other account", call(&server, start()).await);
    assert!(tokio::time::timeout(Duration::from_millis(200), listener.accept()).await.is_err(), "the primary was called");
}

/// The sign-in of another primary, or of this one under another authority, is sent to nobody here:
/// not to this machine's accounts service to be checked, and not to its gate.
#[tokio::test]
async fn a_sign_in_of_another_primary_leaves_the_machine_by_no_road() {
    let scratch = scratch("elsewhere");
    own_primary::machine(&scratch.0);
    let accounts = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gate = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = node_server(&scratch.0, |config| config.accounts_addr = accounts.local_addr().unwrap().to_string());
    enable_phone_page(&server);
    std::fs::write(server.config.state_dir.join(server::SERVED_ACCOUNT), r#"{"user_id":"u1"}"#).unwrap();
    std::fs::write(server.config.state_dir.join(phone::PRIMARY_MARKER), gate.local_addr().unwrap().to_string()).unwrap();
    let cookie = sign_in(&server).await;
    let (home, own) = (server.config.codex_home.clone(), own_primary::authority(&scratch.0));
    for (primary, authority) in [(own_primary::OTHER, own), (own_primary::OWN, "ab".repeat(32))] {
        own_primary::sign_in_to(&home, (primary, &authority), "u1", NODE_TOKEN);
        let asked = async {
            tokio::select! { _ = accounts.accept() => "the accounts service", _ = gate.accept() => "the gate" }
        };
        tokio::select! {
            who = asked => panic!("{who} was asked with a sign-in of {primary} under {authority}"),
            (status, answer) = call(&server, start_task(&cookie)) => {
                assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
                assert!(answer.contains("ragon login"), "{answer}");
            }
        }
    }
}

/// Another program on the gate's port, with a certificate of its own or with none, gets no credential.
#[tokio::test]
async fn a_gate_that_does_not_prove_itself_gets_no_credential() {
    let scratch = scratch("unproven");
    let server = signed_in_node(&scratch.0).await;
    enable_phone_page(&server);
    let cookie = sign_in(&server).await;
    let marker = server.config.state_dir.join(phone::PRIMARY_MARKER);

    let stranger = scratch.0.join("stranger");
    own_primary::machine(&stranger);
    let (address, received) = fake_primary(&stranger).await;
    std::fs::write(&marker, &address).unwrap();
    assert_eq!(call(&server, start_task(&cookie)).await.0, StatusCode::BAD_GATEWAY);
    assert!(received.await.is_err(), "a request reached a gate with another certificate");

    let plain = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    std::fs::write(&marker, plain.local_addr().unwrap().to_string()).unwrap();
    let heard = tokio::spawn(async move {
        let (mut stream, _) = plain.accept().await.unwrap();
        let mut buffer = [0u8; 8192];
        let read = stream.read(&mut buffer).await.unwrap();
        let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\n\r\n").await;
        String::from_utf8_lossy(&buffer[..read]).to_ascii_lowercase()
    });
    assert_eq!(call(&server, start_task(&cookie)).await.0, StatusCode::BAD_GATEWAY);
    let heard = heard.await.unwrap();
    assert!(!heard.contains("authorization") && !heard.contains(&NODE_TOKEN.to_ascii_lowercase()), "{heard}");
}

/// A device cookie is no person's sign-in: a browser paired before sign-in and a Signal bridge,
/// each allowed to control or only to watch, get neither the page nor a task. (A watch-only caller
/// that is signed in is refused a task by `phone::decide`, tested there.)
#[tokio::test]
async fn a_paired_device_opens_no_page_and_starts_no_task() {
    let scratch = scratch("device");
    let server = Server::new(config(&scratch.0, 3100)).unwrap();
    enable_phone_page(&server);
    let state = &server.config.state_dir;
    for (name, scope) in [
        ("viewer", auth::Scope::Watch),
        ("browser", auth::Scope::Control),
        ("signal-viewer", auth::Scope::Watch),
        ("signal-bridge", auth::Scope::Control),
    ] {
        let (_, secret) = auth::add_device(state, name).unwrap();
        auth::set_scope(state, name, scope).unwrap();
        let cookie = format!("{}={secret}", auth::DEVICE_COOKIE);
        for (method, uri) in [("GET", "/phone"), ("GET", "/phone.js"), ("GET", "/api/phone/route"), ("POST", "/api/phone/cloud-task")] {
            let (status, _) = call(&server, by("lan", method, uri, Some(&cookie), Body::from("{}"))).await;
            // `guard` answers a watch-only device's change before it asks for a sign-in.
            let want = if method == "POST" && scope == auth::Scope::Watch { StatusCode::FORBIDDEN } else { StatusCode::UNAUTHORIZED };
            assert_eq!(status, want, "{name} {method} {uri}");
        }
    }
}

trait OriginRequest {
    fn with_origin(self, port: u16) -> tokio_tungstenite::tungstenite::handshake::client::Request;
}

impl OriginRequest for String {
    fn with_origin(self, port: u16) -> tokio_tungstenite::tungstenite::handshake::client::Request {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut request = self.into_client_request().unwrap();
        request.headers_mut().insert(header::ORIGIN, format!("http://127.0.0.1:{port}").parse().unwrap());
        request
    }
}

type Frames = tokio::sync::mpsc::UnboundedReceiver<(Value, tokio::sync::mpsc::UnboundedSender<Value>)>;

async fn fake_app_server(socket: &Path) -> Frames {
    let listener = ragon_web_server::app_server::TestListener::bind(socket).unwrap();
    let (frames, received) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok(stream) = listener.accept().await {
            let frames = frames.clone();
            tokio::spawn(async move {
                let websocket = tokio_tungstenite::accept_async(stream).await.unwrap();
                let (mut sink, mut stream) = websocket.split();
                let (reply, mut replies) = tokio::sync::mpsc::unbounded_channel::<Value>();
                tokio::spawn(async move {
                    while let Some(value) = replies.recv().await {
                        if sink.send(Message::Text(value.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                });
                while let Some(Ok(Message::Text(text))) = stream.next().await {
                    let _ = frames.send((serde_json::from_str::<Value>(text.as_str()).unwrap(), reply.clone()));
                }
            });
        }
    });
    received
}

async fn next(frames: &mut Frames) -> (Value, tokio::sync::mpsc::UnboundedSender<Value>) {
    tokio::time::timeout(Duration::from_secs(10), frames.recv()).await.unwrap().unwrap()
}

/// The page's own frames, over the relay every tab uses, against a stand-in app-server: it lists
/// sessions, attaches to one and answers an approval. The messages are the ones `phone.js` sends.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(not(unix), ignore = "the stand-in app-server is on a Unix socket")]
async fn the_page_lists_attaches_and_answers_an_approval_through_the_relay() {
    let scratch = scratch("ws");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = config(&scratch.0, port);
    let mut app = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));
    // The page's script names exactly the messages this test sends.
    let script = phone::PHONE_JS;
    for needle in ["work/start", "work/send", "thread/list", "thread/resume", "work://message", "item/commandExecution/requestApproval"] {
        assert!(script.contains(needle), "{needle}");
    }
    // No credential: the upgrade is refused.
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    assert!(tokio_tungstenite::client_async(format!("ws://127.0.0.1:{port}/ws").with_origin(port), tcp).await.is_err());

    let cookie = sign_in(&server).await;
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut upgrade = format!("ws://127.0.0.1:{port}/ws").with_origin(port);
    upgrade.headers_mut().insert(header::COOKIE, cookie.parse().unwrap());
    let (websocket, _) = tokio_tungstenite::client_async(upgrade, tcp).await.unwrap();
    let (mut sink, mut stream) = websocket.split();
    let mut calls = 0u64;
    let mut frame_call = |message: Value| {
        calls += 1;
        (calls, Message::Text(json!({ "call": calls, "message": message }).to_string().into()))
    };
    async fn answer(stream: &mut futures::stream::SplitStream<tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>>, call: u64) -> Value {
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(10), stream.next()).await.unwrap().unwrap().unwrap();
            let value: Value = serde_json::from_str(frame.into_text().unwrap().as_str()).unwrap();
            if value.get("answer") == Some(&json!(call)) {
                return value;
            }
        }
    }
    let (n, frame) = frame_call(json!({ "type": "work/start" }));
    sink.send(frame).await.unwrap();
    assert!(answer(&mut stream, n).await.get("error").is_none());
    let (n, frame) = frame_call(json!({ "type": "work/send", "message": { "id": 1, "method": "thread/list", "params": { "limit": 30 } } }));
    sink.send(frame).await.unwrap();
    assert!(answer(&mut stream, n).await.get("error").is_none());
    let (listed, _) = next(&mut app).await;
    assert_eq!(listed["method"], "thread/list");
    let (n, frame) = frame_call(json!({ "type": "work/send", "message": { "id": 2, "method": "thread/resume", "params": { "threadId": "t1" } } }));
    sink.send(frame).await.unwrap();
    assert!(answer(&mut stream, n).await.get("error").is_none());
    let (resumed, reply) = next(&mut app).await;
    assert_eq!(resumed["method"], "thread/resume");
    // The host asks for an approval; the page gets it and answers it.
    reply.send(json!({ "id": "ap-1", "method": "item/commandExecution/requestApproval", "params": { "command": "rm -rf build" } })).unwrap();
    // So does a newer list of a change, whole: the page shows what the newest one says.
    let replaced = json!({ "method": "item/fileChange/patchUpdated", "params": { "threadId": "t1", "turnId": "u1", "itemId": "i1", "changes": [{ "path": "a.ts", "kind": { "type": "delete" }, "diff": "" }] } });
    reply.send(replaced.clone()).unwrap();
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(10), stream.next()).await.unwrap().unwrap().unwrap();
        let value: Value = serde_json::from_str(frame.into_text().unwrap().as_str()).unwrap();
        if value.pointer("/event/payload/method") == Some(&json!("item/commandExecution/requestApproval")) {
            assert_eq!(value["event"]["payload"]["id"], "ap-1");
            break;
        }
    }
    let frame = tokio::time::timeout(Duration::from_secs(10), stream.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(serde_json::from_str::<Value>(frame.into_text().unwrap().as_str()).unwrap()["event"]["payload"], replaced);
    let (n, frame) = frame_call(json!({ "type": "work/send", "message": { "id": "ap-1", "result": { "decision": "accept" },
        "seen": { "method": "item/commandExecution/requestApproval", "params": { "command": "rm -rf build" }, "item": null } } }));
    sink.send(frame).await.unwrap();
    assert!(answer(&mut stream, n).await.get("error").is_none());
    let (decided, _) = next(&mut app).await;
    assert_eq!(decided["id"], "ap-1");
    assert_eq!(decided["result"]["decision"], "accept");
    assert!(decided.get("seen").is_none(), "what the card showed is for this node alone");
    let _ = stop.send(());
    let _ = serving.await;
}

/// A declared runtime is a file path (including a relative path). Otherwise let the OS
/// search for an executable node on PATH when the child starts.
fn node_command(declared: Option<PathBuf>) -> Command {
    match declared {
        Some(path) => Command::new(Path::new(".").join(path)),
        None => Command::new("node"),
    }
}

#[cfg(unix)]
#[test]
fn node_search_skips_a_non_executable_but_a_declared_runtime_must_run() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let dir = scratch("runtime");
    let first = dir.0.join("first");
    let second = dir.0.join("second");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let shadow = first.join("node");
    std::fs::write(&shadow, b"").unwrap();
    symlink("/bin/sh", second.join("node")).unwrap();
    let both = std::env::join_paths([&first, &second]).unwrap();
    let run = |declared, path: &std::ffi::OsStr| {
        node_command(declared).env("PATH", path).args(["-c", "echo found"]).output()
    };
    // Root can execute any regular file with an execute bit. For an ordinary owner on Linux,
    // group execute permission alone cannot make its own file executable; macOS lets it run,
    // so there only the mode without any execute bit is checked.
    // SAFETY: geteuid has no preconditions or side effects.
    let modes: &[u32] = if cfg!(target_os = "macos") || unsafe { libc::geteuid() } == 0 { &[0o644] } else { &[0o644, 0o654] };
    for &mode in modes {
        std::fs::set_permissions(&shadow, std::fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(run(Some(shadow.clone()), &both).unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(run(None, first.as_os_str()).unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
        let output = run(None, &both).unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"found\n");
    }
}

const DRIVER: &str = r#"
const fs = require("fs");
const [, , script, scenario] = process.argv;
const cfg = JSON.parse(scenario);
const els = {};
const element = () => ({ textContent: "", hidden: false, value: "", children: [], append(...items) { this.children.push(...items); }, remove() {} });
const el = (id) => (els[id] ||= element());
global.document = { getElementById: el, createElement: element };
global.location = { protocol: "https:", host: "phone.example" };
let sockets = 0, resumed = null, approval = null, posted = null;
global.WebSocket = function () {
  sockets++;
  if (!cfg.session) throw new Error("no socket in the stand-in");
  const frame = value => queueMicrotask(() => this.onmessage({ data: JSON.stringify(value) }));
  const event = payload => frame({ event: { channel: "work://message", payload } });
  this.send = data => {
    const { call, message } = JSON.parse(data);
    frame({ answer: call, result: {} });
    if (message.type !== "work/send") return;
    const rpc = message.message;
    if (rpc.method === "initialize") event({ id: rpc.id, result: {} });
    if (rpc.method === "thread/list") event({ id: rpc.id, result: { data: [{ id: "thread-1", preview: "Session" }] } });
    if (rpc.method === "thread/resume") {
      resumed = rpc.params.threadId;
      event({ id: rpc.id, result: {} });
      event({ id: "approval-1", method: "item/commandExecution/requestApproval", params: { threadId: "thread-1", command: "pwd" } });
    }
    if (!rpc.method && rpc.result) approval = rpc;
  };
  queueMicrotask(() => this.onopen());
};
global.fetch = async (url, init) => {
  const create = url === "/api/phone/cloud-task";
  if (create) posted = { method: init.method, body: JSON.parse(init.body) };
  const reply = create ? cfg.task : cfg.route;
  const bytes = new TextEncoder().encode(reply.raw ? "not json" : JSON.stringify(reply.body));
  const reader = () => { let sent = false; return { read: async () => sent ? { done: true } : (sent = true, { done: false, value: bytes }), cancel: async () => {}, releaseLock() {} }; };
  return { ok: reply.status < 300, status: reply.status, body: { getReader: reader } };
};
(async () => {
  new Function(fs.readFileSync(script, "utf8"))();
  await new Promise(setImmediate);
  if (cfg.session) {
    el("sessions").children[0].onclick();
    await new Promise(setImmediate);
    el("approvals").children[0].children.find(button => button.textContent === "Approve").onclick();
    await new Promise(setImmediate);
  }
  el("env").value = "env-1"; el("prompt").value = "p";
  let taskout = null;
  if (el("task").onclick) { el("task").onclick(); await new Promise(setImmediate); taskout = el("taskout").textContent; }
  console.log(JSON.stringify({ refresh: !!el("refresh").onclick, send: !!el("send").onclick, task: !!el("task").onclick, sockets, route: el("route").textContent, risk: el("risk").hidden, taskout, resumed, approval, posted }));
})();
"#;

fn run_page(scenario: Value) -> Value {
    let mut node = node_command(std::env::var_os("RAGON_TEST_NODE").map(PathBuf::from));
    let dir = scratch("node");
    let driver = dir.0.join("driver.js");
    std::fs::write(&driver, DRIVER).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("static/phone.js");
    let out = node.arg(&driver).arg(script).arg(scenario.to_string()).output()
        .expect("phone page tests need an executable RAGON_TEST_NODE or node on PATH");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn the_page_offers_no_action_on_the_internet_route_without_the_risk_notice() {
    let lan = json!({ "status": 200, "body": { "route": "lan", "risk": "" } });
    let control = run_page(json!({ "route": lan, "task": { "status": 200, "body": {} } }));
    assert!(control["refresh"] == true && control["send"] == true && control["task"] == true, "{control}");
    for risk in [json!(""), Value::Null, json!("   "), json!(true), json!({})] {
        let internet = json!({ "status": 200, "body": { "route": "internet", "risk": risk } });
        let seen = run_page(json!({ "route": internet, "task": { "status": 200, "body": { "task": { "id": "t1" } } } }));
        assert!(seen["refresh"] == false && seen["send"] == false && seen["task"] == false, "{seen}");
        assert_eq!(seen["sockets"], 0, "{seen}");
        assert!(seen["route"].as_str().unwrap().contains("no risk notice"), "{seen}");
    }
    // With the sentence the same page is usable.
    let internet = json!({ "status": 200, "body": { "route": "internet", "risk": phone::RISK_SENTENCE } });
    let seen = run_page(json!({ "route": internet, "task": { "status": 200, "body": {} } }));
    assert!(seen["task"] == true && seen["risk"] == false, "{seen}");
}

#[test]
fn an_unrecognized_route_leaves_the_page_closed() {
    for body in [json!({}), json!({ "route": "other" }), Value::Null] {
        let seen = run_page(json!({ "route": { "status": 200, "body": body } }));
        assert!(seen["refresh"] == false && seen["send"] == false && seen["task"] == false, "{seen}");
        assert_eq!(seen["sockets"], 0, "{seen}");
    }
}

#[test]
fn the_page_announces_a_started_task_only_with_a_task_id() {
    let lan = json!({ "status": 200, "body": { "route": "lan", "risk": "" } });
    let started = |task: Value| run_page(json!({ "route": lan, "task": task }))["taskout"].as_str().unwrap().to_string();
    assert_eq!(started(json!({ "status": 200, "body": { "task": { "id": "task_1" } } })), "Started: task_1");
    assert_eq!(started(json!({ "status": 201, "body": { "id": "task_2" } })), "Started: task_2");
    assert_eq!(started(json!({ "status": 429, "body": { "error": { "message": "try later" } } })), "Too many tasks. try later");
    for answer in [
        json!({ "status": 200, "body": {} }),
        json!({ "status": 200, "body": { "error": "the primary's answer was not JSON" } }),
        json!({ "status": 200, "body": { "task": { "id": 5 } } }),
        json!({ "status": 200, "body": { "id": "" } }),
        json!({ "status": 200, "body": { "id": "bad id" } }),
        json!({ "status": 403, "body": { "id": "request-1" } }),
        json!({ "status": 200, "body": { "id": "request-1", "error": { "message": "refused" } } }),
        json!({ "status": 200, "body": null }),
        json!({ "status": 200, "raw": true }),
    ] {
        let said = started(answer.clone());
        assert!(!said.starts_with("Started"), "{answer}: {said}");
    }
}

#[tokio::test]
async fn a_success_from_the_primary_that_is_not_json_is_a_bad_gateway() {
    let scratch = scratch("notjson");
    let server = signed_in_node(&scratch.0).await;
    enable_phone_page(&server);
    let cookie = sign_in(&server).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    std::fs::write(server.config.state_dir.join(phone::PRIMARY_MARKER), listener.local_addr().unwrap().to_string()).unwrap();
    let tls = own_primary::acceptor(&scratch.0);
    tokio::spawn(async move {
        let mut stream = tls.accept(listener.accept().await.unwrap().0).await.unwrap();
        let mut buffer = [0u8; 8192];
        let _ = stream.read(&mut buffer).await;
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\nconnection: close\r\n\r\nhello").await;
    });
    let body = Body::from(json!({ "environment_id": "env-1", "prompt": "p" }).to_string());
    let (status, _) = call(&server, by("lan", "POST", "/api/phone/cloud-task", Some(&cookie), body)).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
}

#[test]
fn only_an_omitted_branch_defaults_to_main() {
    let body = phone::cloud_task_body(&json!({ "environment_id": "e", "prompt": "p" })).unwrap();
    assert_eq!(body["new_task"]["branch"], "main");
    assert!(phone::cloud_task_body(&json!({ "environment_id": "e", "prompt": "p", "branch": null })).is_err());
}

#[test]
fn the_page_drives_attach_approval_and_a_task_on_each_route() {
    for route in ROUTES {
        let seen = run_page(json!({
            "route": { "status": 200, "body": { "route": route, "risk": phone::RISK_SENTENCE } },
            "task": { "status": 201, "body": { "task": { "id": "task-1" } } },
            "session": true,
        }));
        assert_eq!(seen["sockets"], 1, "{route}");
        assert_eq!(seen["resumed"], "thread-1", "{route}");
        assert_eq!(seen["approval"], json!({ "id": "approval-1", "result": { "decision": "accept" },
            "seen": { "method": "item/commandExecution/requestApproval", "params": { "threadId": "thread-1", "command": "pwd" }, "item": null } }), "{route}");
        assert_eq!(seen["posted"], json!({ "method": "POST", "body": { "environment_id": "env-1", "branch": "main", "prompt": "p" } }), "{route}");
        assert_eq!(seen["taskout"], "Started: task-1", "{route}");
    }
}

/// An access token of the same session as `NODE_TOKEN`, past its hour.
const EXPIRED_TOKEN: &str = "h.eyJodHRwczovL3JhZ29uLmRldi9hdXRoIjp7InNpZCI6MX19.expired";

/// `fake_accounts` that also renews: the refresh token `handed-1` brings `NODE_TOKEN`. Returns the
/// refresh grants it was asked for.
async fn renewing_accounts() -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let grants = Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = grants.clone();
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let kept = kept.clone();
            tokio::spawn(async move {
                let mut seen = Vec::new();
                let mut buffer = [0u8; 8192];
                // The head, then the body its length names: they may come in two reads.
                let text = loop {
                    let n = stream.read(&mut buffer).await.unwrap();
                    seen.extend_from_slice(&buffer[..n]);
                    let text = String::from_utf8_lossy(&seen).into_owned();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else {
                        assert!(n > 0, "a request with no head");
                        continue;
                    };
                    let length = head.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()));
                    if n == 0 || body.len() >= length.unwrap_or(0) {
                        break text;
                    }
                };
                let (status, answer) = if text.starts_with("POST /oauth/token") {
                    let body = text.split_once("\r\n\r\n").unwrap().1.to_string();
                    let good = body.contains("refresh_token=handed-1");
                    kept.lock().unwrap().push(body);
                    if good { ("200 OK", json!({ "access_token": NODE_TOKEN, "refresh_token": "handed-2" })) } else { ("400 Bad Request", json!({ "error": "invalid_grant" })) }
                } else if text.contains(&format!("Bearer {NODE_TOKEN}\r\n")) {
                    ("200 OK", json!({ "username": "ada", "user_id": "u1", "role": "user" }))
                } else {
                    ("401 Unauthorized", json!({}))
                };
                let answer = answer.to_string();
                let sent = stream
                    .write_all(format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len()).as_bytes())
                    .await;
                // Shown when the test fails: whether a 503 (tracker #4351) came before, in or after this answer.
                eprintln!("accounts stand-in: {} -> {status}, sent: {sent:?}", text.lines().next().unwrap_or_default());
            });
        }
    });
    (address, grants)
}

fn start_task(cookie: &str) -> Request<Body> {
    by("lan", "POST", "/api/phone/cloud-task", Some(cookie), Body::from(json!({ "environment_id": "env-1", "prompt": "p" }).to_string()))
}

/// The home's sign-in is past its hour. Its refresh token is Codex's, so the app-server renews it
/// (`account/read` with `refreshToken`) and this server never presents it.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(not(unix), ignore = "the stand-in app-server is on a Unix socket")]
async fn an_expired_sign_in_of_the_home_is_renewed_by_the_app_server_and_its_refresh_token_is_not_spent() {
    let scratch = scratch("expired");
    let home = scratch.0.clone();
    record_sign_in(&home, EXPIRED_TOKEN);
    let (accounts_addr, grants) = renewing_accounts().await;
    let server = node_server(&home, |config| config.accounts_addr = accounts_addr);
    enable_phone_page(&server);
    let mut app = fake_app_server(&server.config.socket).await;
    let renewals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = renewals.clone();
    tokio::spawn(async move {
        while let Some((message, reply)) = app.recv().await {
            if message["method"] == "account/read" {
                assert_eq!(message["params"]["refreshToken"], true, "{message}");
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                record_sign_in(&home, NODE_TOKEN);
            }
            if let Some(id) = message.get("id") {
                let _ = reply.send(json!({ "method": "account/updated", "params": {} }));
                let _ = reply.send(json!({ "id": id, "result": {} }));
            }
        }
    });
    let cookie = sign_in(&server).await;
    let (address, received) = fake_primary(&scratch.0).await;
    std::fs::write(server.config.state_dir.join(phone::PRIMARY_MARKER), &address).unwrap();
    let (status, answer) = call(&server, start_task(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(serde_json::from_str::<Value>(&answer).unwrap()["task"]["id"], "task_1");
    drop(received);
    // The renewed sign-in serves the next task: nothing is renewed again.
    let (address, _received) = fake_primary(&scratch.0).await;
    std::fs::write(server.config.state_dir.join(phone::PRIMARY_MARKER), &address).unwrap();
    let (status, answer) = call(&server, start_task(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(renewals.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(grants.lock().unwrap().is_empty(), "this server spent a refresh token: {:?}", grants.lock().unwrap());
}

/// The sign-in a browser handed over is this server's to renew, with its own refresh token.
#[tokio::test]
async fn an_expired_sign_in_handed_over_by_a_browser_is_renewed_for_a_cloud_task() {
    let scratch = scratch("handed");
    record_sign_in(&scratch.0, EXPIRED_TOKEN);
    let (accounts_addr, grants) = renewing_accounts().await;
    let server = node_server(&scratch.0, |config| config.accounts_addr = accounts_addr);
    enable_phone_page(&server);
    let ada = ragon_web_server::web_login::Identity { user_id: "u1".into(), username: "ada".into(), role: "user".into(), key_name: None, binding_verified: false };
    server.login.set_session(EXPIRED_TOKEN, "handed-1", ada);
    let cookie = sign_in(&server).await;
    let (address, _received) = fake_primary(&scratch.0).await;
    std::fs::write(server.config.state_dir.join(phone::PRIMARY_MARKER), &address).unwrap();
    let (status, answer) = call(&server, start_task(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let grants = grants.lock().unwrap();
    assert!(grants.len() == 1 && grants[0].contains("refresh_token=handed-1"), "{grants:?}");
}

/// An accounts service that does not answer says nothing about the sign-in: no renewal, and no
/// advice to sign in again.
#[tokio::test]
async fn a_sign_in_that_cannot_be_checked_is_not_called_signed_out() {
    let scratch = scratch("unchecked");
    record_sign_in(&scratch.0, NODE_TOKEN);
    let gone = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().to_string();
    let server = node_server(&scratch.0, |config| config.accounts_addr = gone);
    enable_phone_page(&server);
    let cookie = sign_in(&server).await;
    std::fs::write(server.config.state_dir.join(phone::PRIMARY_MARKER), "127.0.0.1:9").unwrap();
    let (status, answer) = call(&server, start_task(&cookie)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
    assert!(answer.contains("could not be checked") && !answer.contains("ragon login"), "{answer}");
}

/// `ragon web phone`: the switch and the gate's address, as the running server reads them.
#[tokio::test]
async fn the_command_switches_the_page_and_names_the_gate() {
    let scratch = scratch("command");
    let server = Server::new(config(&scratch.0, 3100)).unwrap();
    let state = server.config.state_dir.clone();
    let environment = ragon_web_server::cli::Environment {
        codex_home: server.config.codex_home.clone(),
        home: scratch.0.join("user"),
        ragon: PathBuf::from("/bin/true"),
        child_env: Vec::new(),
    };
    let run = async |words: &[&str]| {
        let words: Vec<String> = words.iter().map(ToString::to_string).collect();
        ragon_web_server::cli::run_cli(&words, environment.clone()).await
    };
    let cookie = sign_in(&server).await;
    let page = async || call(&server, by("lan", "GET", "/phone", Some(&cookie), Body::empty())).await.0;
    assert_ne!(page().await, StatusCode::OK);
    // A wrong address changes nothing, the switch included.
    for wrong in ["primary.example.org:8000", "127.0.0.1", ""] {
        assert_eq!(run(&["phone", "on", "--primary", wrong]).await, 2, "{wrong}");
    }
    for wrong in [&["phone", "maybe"][..], &["phone", "on", "--primary"], &["phone", "off", "--primary", "127.0.0.1:1"]] {
        assert_eq!(run(wrong).await, 2, "{wrong:?}");
    }
    assert!(!phone::page_on(&state) && !state.join(phone::PRIMARY_MARKER).exists());
    assert_eq!(run(&["phone", "on", "--primary", "127.0.0.1:8100"]).await, 0);
    assert_eq!(page().await, StatusCode::OK);
    assert_eq!(phone::cloud_primary(&state, None).as_deref(), Some("127.0.0.1:8100"));
    assert_eq!(run(&["phone", "--primary", "default"]).await, 0);
    assert_eq!(phone::cloud_primary(&state, None).as_deref(), Some("127.0.0.1:8000"));
    assert_eq!(run(&["phone"]).await, 0);
    assert_eq!(page().await, StatusCode::OK, "asking changes nothing");
    assert_eq!(run(&["phone", "off"]).await, 0);
    assert_eq!(run(&["phone", "off"]).await, 0, "off twice");
    assert_ne!(page().await, StatusCode::OK);
    assert!(!phone::internet_on(&state), "the internet route has no command");
    // On a secondary the page is the primary's.
    let advertise = scratch.0.join("user/.config/dreamference");
    std::fs::create_dir_all(&advertise).unwrap();
    std::fs::write(advertise.join("node-advertise.json"), r#"{"primary":"0123456789abcdef"}"#).unwrap();
    assert_eq!(run(&["phone", "on"]).await, 1);
    assert!(!phone::page_on(&state));
}
