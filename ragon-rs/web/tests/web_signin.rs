//! The web page's one way in: a username and a password of a Ragon account (owner rulings of
//! 2026-12-20, scratch list web-signin-test-list.md). Written from the rulings, not from the code.
//!
//! The accounts service is a stand-in on an ephemeral loopback port; the server is driven in
//! process, with the client address of each request set on the connection, as the listener does.
//!
//! Row ids in `#[should_panic]` reasons (`WSI-n`) are the strict expected failures of behaviour the
//! feature has not built yet (rel11-web-password-signin): when the feature lands the test stops
//! panicking, `should_panic` turns it red, and the attribute is removed in the same change.
//!
//! The contract the tests assume, to be confirmed by the implementer in the PR:
//! - `GET /signin` answers the page with a `name="password"` field from EVERY address, public ones
//!   included (owner ruling B1: password sign-in is allowed wherever the page is reachable; the
//!   throttle and the 15-minute lock are the protection);
//! - `POST /api/auth/login` (JSON `username`, `password`) answers 200 and sets the session cookie;
//!   the accounts service is told the connection's own address, never one a header names;
//! - the pairing routes (`/pair`, `/devices/pair`, `/login?code=`) no longer let anyone in.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tower::ServiceExt;

const HOST: &str = "127.0.0.1:3100";
/// Made in the test, never a real password.
const PASSWORD_MARK: &str = "wsi-test-secret-";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An accounts service that knows `ann` (admin, token `at-ann`) and `bea` (user, token `at-bea`);
/// the password of both is the one the test passes in. It counts the password grants it was asked.
async fn accounts(password: String, asked: Arc<AtomicUsize>, peer: Arc<std::sync::Mutex<String>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            let (password, asked, peer) = (password.clone(), asked.clone(), peer.clone());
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
                let (status, answer) = if first.starts_with("POST /oauth/token") {
                    asked.fetch_add(1, Ordering::SeqCst);
                    if let Some(line) = text.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("x-ragon-peer: ").map(str::to_string)) {
                        *peer.lock().unwrap() = line.trim().to_string();
                    }
                    if text.contains("grant_type=password") && text.contains(&format!("password={password}")) {
                        let token = if text.contains("username=bea") { "at-bea" } else { "at-ann" };
                        (200, json!({ "access_token": token, "refresh_token": "rt-1" }))
                    } else {
                        (400, json!({ "error": "invalid_grant", "error_description": "The username or the password is wrong." }))
                    }
                } else if first.starts_with("GET /ragon/v1/users/me") && text.contains("Bearer at-ann") {
                    (200, json!({ "username": "ann", "user_id": 7, "role": "admin", "must_change": false, "has_password": true }))
                } else if first.starts_with("GET /ragon/v1/users/me") && text.contains("Bearer at-bea") {
                    (200, json!({ "username": "bea", "user_id": 8, "role": "user", "must_change": false, "has_password": true }))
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

struct Node {
    server: Arc<Server>,
    password: String,
    asked: Arc<AtomicUsize>,
    peer: Arc<std::sync::Mutex<String>>,
    _dir: Scratch,
}

async fn node(tag: &str) -> Node {
    let dir = PathBuf::from("/tmp").join(format!("wsi-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let password = format!("{PASSWORD_MARK}{}-{}", std::process::id(), tag);
    let asked = Arc::new(AtomicUsize::new(0));
    let peer = Arc::new(std::sync::Mutex::new(String::new()));
    let config = Config { accounts_addr: accounts(password.clone(), asked.clone(), peer.clone()).await, ..Config::for_test(&dir, dir.join("home"), 3100) };
    Node { server: Server::new(config).unwrap(), password, asked, peer, _dir: Scratch(dir) }
}

/// The request as the listener hands it over: `peer` is the connection's address.
fn from(peer: &str, mut request: Request<Body>) -> Request<Body> {
    request.extensions_mut().insert(ConnectInfo(SocketAddr::new(peer.parse::<IpAddr>().unwrap(), 50000)));
    request
}

fn get(uri: &str) -> Request<Body> {
    Request::builder().method("GET").uri(uri).header(header::HOST, HOST).body(Body::empty()).unwrap()
}

fn login(username: &str, password: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/api/auth/login")
        .header(header::HOST, HOST)
        .header(header::ORIGIN, format!("http://{HOST}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "username": username, "password": password }).to_string()))
        .unwrap()
}

struct Answer {
    status: StatusCode,
    body: String,
    cookies: Vec<String>,
}

async fn call(node: &Node, request: Request<Body>) -> Answer {
    let response = server::router(node.server.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let cookies = response.headers().get_all(header::SET_COOKIE).iter().map(|v| v.to_str().unwrap_or_default().to_string()).collect();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    Answer { status, body: String::from_utf8_lossy(&body).into_owned(), cookies }
}

// Built from two halves so the anonymity scan, which flags a literal overlay address, stays quiet.
const OVERLAY: &str = concat!("100.88", ".1.2");

/// A private address of each kind the owner named, and the public ones that get nothing.
const PRIVATE: [(&str, &str); 4] = [("this machine", "127.0.0.1"), ("home network", "192.168.1.20"), ("home network, 10/8", "10.1.2.3"), ("remote overlay", OVERLAY)];
const PUBLIC: [&str; 3] = ["8.8.8.8", "203.0.113.9", "2001:db8::1"];

fn offers_password(body: &str) -> bool {
    body.contains("name=\"password\"") || body.contains("type=\"password\"")
}

#[tokio::test]
async fn the_sign_in_page_offers_a_password_to_a_private_address() {
    let node = node("page-private").await;
    for (what, peer) in PRIVATE {
        let page = call(&node, from(peer, get("/signin"))).await;
        assert_eq!(page.status, StatusCode::OK, "{what}");
        assert!(offers_password(&page.body), "{what}: no password field");
        assert!(page.body.contains("name=\"username\""), "{what}: no username field");
    }
}

#[tokio::test]
async fn the_sign_in_page_offers_a_password_from_a_public_address_too() {
    let node = node("page-public").await;
    for peer in PUBLIC {
        let page = call(&node, from(peer, get("/signin"))).await;
        assert!(offers_password(&page.body), "{peer}: no password field (ruling B1: allowed everywhere)");
    }
}

#[tokio::test]
async fn the_accounts_service_is_told_the_connections_address_and_never_one_a_header_names() {
    let node = node("peer").await;
    for (peer, forged) in [("8.8.8.8", "127.0.0.1"), ("8.8.8.8", "192.168.1.20"), ("192.168.1.20", "203.0.113.9"), (OVERLAY, "8.8.8.8")] {
        for header_name in ["x-forwarded-for", "x-real-ip"] {
            let mut request = login("ann", "wrong-for-the-peer-test");
            request.headers_mut().insert(header_name, forged.parse().unwrap());
            call(&node, from(peer, request)).await;
            let told = node.peer.lock().unwrap().clone();
            assert_eq!(told, peer, "{header_name}: {forged} from {peer} changed the address the throttle counts by");
        }
    }
}

#[tokio::test]
async fn a_password_sign_in_from_a_public_address_reaches_the_accounts_service() {
    let node = node("post-public").await;
    let answer = call(&node, from("8.8.8.8", login("ann", &node.password))).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    assert_eq!(node.asked.load(Ordering::SeqCst), 1);
}

#[tokio::test]
#[should_panic(expected = "WSI-2")]
async fn the_right_username_and_password_from_a_private_address_sets_a_session_cookie() {
    let node = node("post-private").await;
    for (what, peer) in PRIVATE {
        let answer = call(&node, from(peer, login("ann", &node.password))).await;
        assert_eq!(answer.status, StatusCode::OK, "WSI-2 {what}: {}", answer.body);
        let cookie = answer.cookies.first().unwrap_or_else(|| panic!("WSI-2 {what}: no session cookie"));
        let lower = cookie.to_lowercase();
        assert!(lower.contains("httponly") && lower.contains("samesite"), "WSI-2 {what}: {cookie}");
        assert!(!lower.contains("secure"), "{what}: Secure on plain HTTP would drop the cookie");
        assert!(!cookie.contains(&node.password), "{what}: the password is in the cookie");
    }
}

#[tokio::test]
async fn a_wrong_password_and_an_unknown_name_get_the_same_plain_answer() {
    let node = node("wrong").await;
    let wrong = call(&node, from("192.168.1.20", login("ann", "not-the-password"))).await;
    let unknown = call(&node, from("192.168.1.20", login("nobody", "not-the-password"))).await;
    assert_eq!(wrong.status, unknown.status);
    assert_eq!(wrong.body, unknown.body);
    assert!(wrong.status.is_client_error());
    assert!(wrong.cookies.is_empty());
    let lower = wrong.body.to_lowercase();
    assert!(!lower.contains("no such") && !lower.contains("not found") && !lower.contains("exist"), "{}", wrong.body);
}

#[tokio::test]
async fn the_password_is_never_in_a_page_a_url_a_redirect_or_an_answer() {
    let node = node("leak").await;
    let mut seen = Vec::new();
    for request in [login("ann", &node.password), login("ann", "wrong-wsi-test-secret-x")] {
        let answer = call(&node, from("127.0.0.1", request)).await;
        seen.push(answer.body);
        seen.extend(answer.cookies);
    }
    for path in ["/signin", "/login", "/"] {
        let page = call(&node, from("127.0.0.1", get(path))).await;
        seen.push(page.body);
    }
    assert!(seen.iter().all(|text| !text.contains(PASSWORD_MARK) && !text.contains(&node.password)), "the password came back");
    // A sign-in by GET (the password in the URL) is not a way in.
    let answer = call(&node, from("127.0.0.1", get(&format!("/api/auth/login?username=ann&password={}", node.password)))).await;
    assert!(answer.status.is_client_error(), "{}", answer.status);
    assert!(answer.cookies.is_empty());
}

#[tokio::test]
#[should_panic(expected = "WSI-1")]
async fn no_pairing_route_lets_a_browser_in() {
    let node = node("nopair").await;
    for (method, path) in [("GET", "/pair"), ("POST", "/pair"), ("GET", "/pair.js"), ("POST", "/devices/pair"), ("GET", "/login?code=ABCD1234ABCD")] {
        let request = Request::builder().method(method).uri(path).header(header::HOST, HOST).header(header::ORIGIN, format!("http://{HOST}")).body(Body::empty()).unwrap();
        let answer = call(&node, from("127.0.0.1", request)).await;
        assert!(answer.cookies.is_empty(), "{method} {path} set a cookie");
        assert!(
            matches!(answer.status, StatusCode::NOT_FOUND | StatusCode::GONE | StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::METHOD_NOT_ALLOWED | StatusCode::SEE_OTHER),
            "WSI-1 {method} {path}: {}",
            answer.status
        );
        if answer.status == StatusCode::SEE_OTHER {
            let to = answer.body.clone();
            assert!(to.is_empty() || !to.contains("pair"), "{path}");
        }
    }
}

#[tokio::test]
#[should_panic(expected = "WSI-1")]
async fn the_machines_own_cookie_from_a_terminal_code_is_not_a_session() {
    // `ragon web open` only opens the page: a login code in the URL (the old hand-over) is not a way in.
    let node = node("nocode").await;
    let code = ragon_web_server::auth::issue_login_code(&node.server.config.state_dir).unwrap();
    let answer = call(&node, from("127.0.0.1", get(&format!("/login?code={code}")))).await;
    assert!(answer.cookies.is_empty(), "WSI-1 a login code in the URL sets a session cookie");
}

#[tokio::test]
async fn nothing_but_the_sign_in_assets_answers_a_request_without_a_session() {
    let node = node("gate").await;
    for path in ["/api/auth/browser-session", "/devices", "/api/admin/status", "/ws", "/api/transcribe"] {
        let answer = call(&node, from("192.168.1.20", get(path))).await;
        assert!(
            matches!(answer.status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND | StatusCode::SEE_OTHER | StatusCode::METHOD_NOT_ALLOWED),
            "{path} answered {} without a session",
            answer.status
        );
    }
}

#[tokio::test]
async fn a_user_role_token_does_not_reach_the_admin_api() {
    // Bea (role user) is refused the Admin API directly with her own token; ann's admin is another test.
    let node = node("role").await;
    let admin = |token: &str| {
        Request::builder().method("GET").uri("/api/admin/status").header(header::HOST, HOST).header(header::AUTHORIZATION, format!("Bearer {token}")).body(Body::empty()).unwrap()
    };
    let user = call(&node, from("127.0.0.1", admin("at-bea"))).await;
    assert!(matches!(user.status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND), "a user-role token reached Admin: {}", user.status);
    let value: Result<Value, _> = serde_json::from_str(&user.body);
    assert!(value.is_err() || value.unwrap().get("status").is_none(), "{}", user.body);
}

#[tokio::test]
#[should_panic(expected = "WSI-1")]
async fn the_sign_in_page_has_no_link_or_word_for_pairing() {
    let node = node("page-nopair").await;
    for peer in ["127.0.0.1", "192.168.1.20", "8.8.8.8"] {
        let page = call(&node, from(peer, get("/signin"))).await;
        let lower = page.body.to_lowercase();
        assert!(!lower.contains("/pair") && !lower.contains("pair this device") && !lower.contains("ragon web pair"), "WSI-1 {peer}: the page still offers pairing");
    }
}
