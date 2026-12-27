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
use ragon_web_server::tls::Peer;
use ragon_web_server::tls::peer_as_socket_addr;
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

const LAN: &str = "192.0.2.4:3100";

/// A node whose accounts service gives every request this answer.
async fn node(tag: &str, status: u16, head: &'static str, answer: Value) -> Node {
    node_with(tag, status, head, answer, &[]).await
}

/// The same, with the names of the HTTPS front set for it.
async fn node_with(tag: &str, status: u16, head: &'static str, answer: Value, fronts: &[&str]) -> Node {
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
    let config = Config { accounts_addr, lan_names: vec!["192.0.2.4".into()], public_names: fronts.iter().map(|name| name.to_string()).collect(), ..Config::for_test(&dir, dir.join("home"), 3100) };
    Node { server: Server::new(config).unwrap(), asked, dir }
}

impl Node {
    /// A request of a browser on another machine, over HTTPS.
    async fn send(&self, request: Request<Body>) -> (StatusCode, HeaderMap, String) {
        self.send_from(PEER, true, request).await
    }

    /// A request as the listener hands it over: who connected, and whether over TLS.
    async fn send_from(&self, peer: &str, tls: bool, mut request: Request<Body>) -> (StatusCode, HeaderMap, String) {
        request.extensions_mut().insert(ConnectInfo(Peer { address: SocketAddr::new(peer.parse().unwrap(), 50000), interface: None, tls }));
        let app = server::router(self.server.clone()).layer(axum::middleware::map_request(peer_as_socket_addr));
        let response = app.oneshot(request).await.unwrap();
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
    let node = node("relay", 200, "", json!({ "kind": "reset", "username": "bea", "user_id": "u-bea" })).await;
    let sent = json!({ "secret": " the-secret ", "username": "bea", "password": " pw ", "role": "admin" });
    let (status, _, opened) = node.post(OPEN, &own(), sent.clone()).await;
    assert_eq!(status, StatusCode::OK);
    // The kind only, whatever else the service said (#3906).
    assert_eq!(serde_json::from_str::<Value>(&opened).unwrap(), json!({ "kind": "reset" }));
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

#[tokio::test]
async fn an_answer_the_page_cannot_use_is_refused_and_not_passed_on() {
    let person = json!({ "username": "bea", "user_id": "u-bea" });
    let with = |kind: Value| {
        let mut said = person.clone();
        said["kind"] = kind;
        said
    };
    for (at, (status, answer)) in [
        (200, person.clone()),
        (200, Value::Null),
        (200, json!(["invite"])),
        (200, with(json!("admin"))),
        (200, with(json!("Invite"))),
        (200, with(json!(["invite"]))),
        (201, with(json!("invite"))),
        (302, with(json!("invite"))),
    ]
    .into_iter()
    .enumerate()
    {
        let node = node(&format!("open-{at}"), status, "", answer.clone()).await;
        let (code, _, said) = node.post(OPEN, &own(), json!({ "secret": "s" })).await;
        assert_eq!(code, StatusCode::BAD_GATEWAY, "{status} {answer}: {said}");
        assert!(!said.contains("bea") && !said.contains("kind"), "{status} {answer}: {said}");
    }
    for (at, answer) in [Value::Null, json!({}), json!({ "username": "bea" }), json!({ "username": 7, "user_id": "u-bea" })].into_iter().enumerate() {
        let node = node(&format!("redeem-{at}"), 200, "", answer.clone()).await;
        let (code, _, said) = node.post(REDEEM, &own(), json!({ "secret": "s", "password": "p" })).await;
        assert_eq!(code, StatusCode::BAD_GATEWAY, "{answer}: {said}");
    }
}

#[tokio::test]
async fn a_refusal_carries_its_reason_and_nobodys_name() {
    let node = node("refusal", 400, "", json!({ "error": { "code": "invalid_invite", "message": "This link is not valid.", "user": "bea" }, "user_id": "u-bea" })).await;
    for path in [OPEN, REDEEM] {
        let (status, _, said) = node.post(path, &own(), json!({ "secret": "s" })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(serde_json::from_str::<Value>(&said).unwrap(), json!({ "error": { "code": "invalid_invite", "message": "This link is not valid." } }));
    }
}

/// Tracker #3912: a proxy on this machine must say that the browser's side was HTTPS. Its name among
/// the configured ones says how it is meant to be reached, not how this request came.
#[tokio::test]
async fn a_request_through_a_proxy_needs_the_proxys_word_that_it_came_over_https() {
    const FRONT: &str = "front.example";
    let node = node_with("proxy", 200, "", json!({ "kind": "invite", "username": "bea", "user_id": "u-bea" }), &[FRONT]).await;
    let body = json!({ "secret": "the-secret", "username": "bea", "password": "pw" }).to_string();
    let ask = |method: &str, path: &str, host: &str, protocol: &[&[u8]]| {
        let mut request = Request::builder().method(method).uri(path).header(header::HOST, host).header(header::CONTENT_TYPE, "application/json").header("x-forwarded-for", PEER);
        if method == "POST" {
            request = request.header(header::ORIGIN, format!("{}://{host}", if host == FRONT { "https" } else { "http" }));
        }
        for value in protocol {
            request = request.header("x-forwarded-proto", axum::http::HeaderValue::from_bytes(value).unwrap());
        }
        request.body(if method == "POST" { Body::from(body.clone()) } else { Body::empty() }).unwrap()
    };
    let steps = [("GET", "/invite"), ("GET", "/invite.js"), ("POST", OPEN), ("POST", REDEEM)];
    let refused: [&[&[u8]]; 6] = [&[], &[b"http"], &[b""], &[b"\xff\xfe"], &[b"https, http"], &[b"https", b"\xff"]];
    for (host, tls) in [(FRONT, false), (HOST, false), (FRONT, true), (HOST, true)] {
        for protocol in refused {
            for (method, path) in steps {
                let (status, headers, said) = node.send_from("127.0.0.1", tls, ask(method, path, host, protocol)).await;
                assert_eq!((status, headers.get(header::LOCATION)), (StatusCode::FORBIDDEN, None), "{host} {path} {protocol:?}: {said}");
            }
        }
    }
    assert!(node.asked().is_empty(), "the accounts service got a secret that may have crossed the network in the clear");
    for (host, tls) in [(FRONT, false), (HOST, false), (FRONT, true), (HOST, true)] {
        for (method, path) in steps {
            let secure: [&[u8]; 1] = [b"https"];
            let (status, _, said) = node.send_from("127.0.0.1", tls, ask(method, path, host, &secure)).await;
            assert_eq!(status, StatusCode::OK, "{host} {path}: {said}");
        }
    }
    // An unreadable protocol alone is a proxy's too, whatever else it leaves out.
    let bare = Request::builder().uri("/invite").header(header::HOST, HOST).header("x-forwarded-proto", axum::http::HeaderValue::from_bytes(b"\xff").unwrap());
    assert_eq!(node.send_from("127.0.0.1", false, bare.body(Body::empty()).unwrap()).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn plain_http_from_another_machine_opens_no_page_and_takes_no_secret() {
    let node = node("plain", 200, "", json!({ "kind": "invite", "username": "bea", "user_id": "u-bea" })).await;
    let get = |path: &str| Request::builder().uri(path).header(header::HOST, LAN).header(header::ACCEPT_LANGUAGE, "en").body(Body::empty()).unwrap();
    let post = |path: &str, forwarded: Option<(&str, &str)>| {
        let mut request = Request::builder().method("POST").uri(path).header(header::HOST, LAN).header(header::ORIGIN, format!("http://{LAN}")).header(header::CONTENT_TYPE, "application/json");
        if let Some((name, value)) = forwarded {
            request = request.header("x-forwarded-for", PEER).header(name, value);
        }
        request.body(Body::from(json!({ "secret": "the-secret", "username": "bea", "password": "pw" }).to_string())).unwrap()
    };
    let (status, _, page) = node.send_from(PEER, false, get("/invite")).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{page}");
    assert!(page.contains("new link") && !page.contains("<form") && !page.contains("<script"), "{page}");
    assert_eq!(node.send_from(PEER, false, get("/invite.js")).await.0, StatusCode::FORBIDDEN);
    // A link of before the fragment: the secret leaves the address, then the same sentence.
    let (status, headers, _) = node.send_from(PEER, false, get("/invite?token=the-secret")).await;
    assert_eq!((status, headers[header::LOCATION].to_str().unwrap()), (StatusCode::SEE_OTHER, "/invite"));
    for path in [OPEN, REDEEM] {
        // A header that the other machine writes itself changes nothing.
        for forwarded in [None, Some(("x-forwarded-proto", "https"))] {
            let (status, _, said) = node.send_from(PEER, false, post(path, forwarded)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path} {forwarded:?}");
            assert!(said.contains("not_encrypted"), "{said}");
        }
        // A proxy on this machine that took the request over plain HTTP, or does not say.
        for forwarded in [("x-forwarded-proto", "http"), ("x-real-ip", PEER)] {
            assert_eq!(node.send_from("127.0.0.1", false, post(path, Some(forwarded))).await.0, StatusCode::FORBIDDEN, "{path} {forwarded:?}");
        }
    }
    assert!(node.asked().is_empty(), "the accounts service got a secret that crossed the network in the clear");
    // This machine itself, HTTPS from anywhere, and an HTTPS front on this machine.
    for (peer, tls, forwarded) in [("127.0.0.1", false, None), ("::1", false, None), (PEER, true, None), ("127.0.0.1", false, Some(("x-forwarded-proto", "https")))] {
        assert_eq!(node.send_from(peer, tls, post(OPEN, forwarded)).await.0, StatusCode::OK, "{peer} {tls} {forwarded:?}");
        if forwarded.is_none() {
            assert_eq!(node.send_from(peer, tls, get("/invite")).await.0, StatusCode::OK, "{peer} {tls}");
        }
    }
}
