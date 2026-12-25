//! The page behind an invite or reset link (tracker #3677): anyone who holds a link gets it, the
//! service learns the browser's address and the secret, and nobody else learns the secret.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::HeaderMap;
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
const PEER: &str = "198.51.100.7";
const OPEN: &str = "/api/auth/invite/open";
const REDEEM: &str = "/api/auth/invite/redeem";

struct Node {
    server: Arc<Server>,
    /// The requests the accounts service got, whole.
    asked: Arc<Mutex<Vec<String>>>,
    dir: PathBuf,
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A node whose accounts service gives every request this answer.
async fn node(tag: &str, status: u16, head: &'static str, answer: Value) -> Node {
    let dir = std::env::temp_dir().join(format!("inv-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let accounts_addr = listener.local_addr().unwrap().to_string();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let kept = asked.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut raw = Vec::new();
            let mut part = [0u8; 4096];
            loop {
                let length = stream.read(&mut part).await.unwrap_or(0);
                raw.extend_from_slice(&part[..length]);
                let text = String::from_utf8_lossy(&raw).into_owned();
                let body = text.to_ascii_lowercase().lines().find_map(|line| line.strip_prefix("content-length: ").and_then(|size| size.trim().parse::<usize>().ok())).unwrap_or(0);
                if length == 0 || text.find("\r\n\r\n").is_some_and(|end| raw.len() >= end + 4 + body) {
                    break;
                }
            }
            kept.lock().unwrap().push(String::from_utf8_lossy(&raw).into_owned());
            let body = answer.to_string();
            let reply = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{head}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            let _ = stream.write_all(reply.as_bytes()).await;
        }
    });
    let config = Config { accounts_addr, ..Config::for_test(&dir, dir.join("home"), 3100) };
    Node { server: Server::new(config).unwrap(), asked, dir }
}

impl Node {
    async fn send(&self, mut request: Request<Body>) -> (StatusCode, HeaderMap, String) {
        request.extensions_mut().insert(ConnectInfo(SocketAddr::new(PEER.parse().unwrap(), 50000)));
        let response = server::router(self.server.clone()).oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
        (parts.status, parts.headers, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn get(&self, path: &str, language: &str) -> (StatusCode, HeaderMap, String) {
        let request = Request::builder().uri(path).header(header::HOST, HOST).header(header::ACCEPT_LANGUAGE, language);
        self.send(request.body(Body::empty()).unwrap()).await
    }

    async fn post(&self, path: &str, origin: &str, body: Value) -> (StatusCode, HeaderMap, String) {
        let request = Request::builder().method("POST").uri(path).header(header::HOST, HOST).header(header::ORIGIN, origin);
        self.send(request.header(header::CONTENT_TYPE, "application/json").body(Body::from(body.to_string())).unwrap()).await
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    fn serves(&self, user_id: &str) {
        std::fs::create_dir_all(&self.server.config.state_dir).unwrap();
        std::fs::write(self.server.config.state_dir.join(server::SERVED_ACCOUNT), json!({ "user_id": user_id, "username": "x" }).to_string()).unwrap();
    }
}

fn own() -> String {
    format!("http://{HOST}")
}

#[tokio::test]
async fn a_person_without_an_account_gets_the_page_in_their_language_and_nothing_from_elsewhere() {
    let node = node("page", 200, "", json!({})).await;
    let (status, headers, english) = node.get("/invite", "en").await;
    assert_eq!(status, StatusCode::OK, "{english}");
    assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert!(headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap().contains("script-src 'self'"));
    assert!(!english.contains("://"), "an address elsewhere: {english}");
    for name in ["/pair.css", "/ragon-app-icon.png", "/invite.js"] {
        assert!(english.contains(name), "{name}");
        assert_eq!(node.get(name, "en").await.0, StatusCode::OK, "{name}");
    }
    let (_, _, arabic) = node.get("/invite", "ar").await;
    assert!(arabic.contains("<html dir=\"rtl\" lang=\"ar\"") && arabic.contains("ragon-i18n"), "{arabic}");
    assert!(node.asked().is_empty(), "the page alone asks the accounts service nothing");
}

#[tokio::test]
async fn the_service_gets_the_secret_in_the_body_and_the_address_of_the_browser() {
    let node = node("relay", 200, "", json!({ "username": "bea", "user_id": "u-bea" })).await;
    let sent = json!({ "secret": " the-secret ", "username": "bea", "password": " pw ", "role": "admin" });
    let (status, _, _) = node.post(OPEN, &own(), sent.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, answer) = node.post(REDEEM, &own(), sent).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(serde_json::from_str::<Value>(&answer).unwrap(), json!({ "username": "bea", "sign_in": true }));
    let asked = node.asked();
    assert!(asked[0].starts_with("POST /internal/invite/open HTTP/1.1\r\n"), "{}", asked[0]);
    assert!(asked[1].starts_with("POST /internal/invite/redeem HTTP/1.1\r\n"), "{}", asked[1]);
    for request in &asked {
        let (head, _) = request.split_once("\r\n\r\n").unwrap();
        assert!(head.to_ascii_lowercase().contains(&format!("\r\nx-ragon-peer: {PEER}\r\n")) && !head.contains("the-secret"), "{head}");
    }
    let body = |at: usize| serde_json::from_str::<Value>(asked[at].split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(body(0), json!({ "secret": "the-secret" }));
    assert_eq!(body(1), json!({ "secret": "the-secret", "username": "bea", "password": " pw " }));
}

#[tokio::test]
async fn the_page_offers_its_own_sign_in_only_to_the_account_it_serves() {
    let node = node("served", 200, "", json!({ "username": "bea", "user_id": "u-bea" })).await;
    for (served, offered) in [("u-bea", true), ("u-ann", false)] {
        node.serves(served);
        let (_, _, answer) = node.post(REDEEM, &own(), json!({ "secret": "s", "username": "bea", "password": "p" })).await;
        assert_eq!(serde_json::from_str::<Value>(&answer).unwrap()["sign_in"], offered, "{served}");
    }
}

#[tokio::test]
async fn a_limit_keeps_its_status_and_its_seconds_to_wait() {
    let node = node("limit", 429, "Retry-After: 900\r\n", json!({ "error": { "code": "rate_limited" } })).await;
    for path in [OPEN, REDEEM] {
        let (status, headers, _) = node.post(path, &own(), json!({ "secret": "s" })).await;
        assert_eq!((status, headers[header::RETRY_AFTER].to_str().unwrap()), (StatusCode::TOO_MANY_REQUESTS, "900"));
    }
}

#[tokio::test]
async fn another_site_cannot_send_a_secret() {
    let node = node("origin", 200, "", json!({})).await;
    for path in [OPEN, REDEEM] {
        assert_eq!(node.post(path, "https://elsewhere.example", json!({ "secret": "s" })).await.0, StatusCode::FORBIDDEN);
    }
    assert!(node.asked().is_empty());
}
