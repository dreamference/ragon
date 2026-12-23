//! The Account page and its proxy to the primary's accounts service (AUTH §12, §14.4): the page and
//! its script are served behind the device sign-in, and `/ragon/v1/*` and `/oauth/*` reach a stand-in
//! accounts service unchanged (method, path, query, body, `Authorization`), whose status and body
//! come back. No real network: the stand-in listens on an ephemeral loopback port.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use axum::body::Body;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use ragon_web_server::auth;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tower::ServiceExt;

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Scratch {
    let dir = PathBuf::from("/tmp").join(format!("lw-acct-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(dir)
}

fn config(dir: &Path, accounts_url: Option<String>) -> Config {
    Config { accounts_url, ..Config::for_test(dir, dir.join("home"), 3100) }
}

const HOST: &str = "127.0.0.1:3100";
const ORIGIN: &str = "http://127.0.0.1:3100";

async fn call(server: &Arc<Server>, request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, String) {
    let response = server::router(server.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, headers, String::from_utf8_lossy(&body).into_owned())
}

async fn cookie(server: &Arc<Server>) -> String {
    format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session())
}

fn get(path: &str, cookie: &str) -> Request<Body> {
    Request::builder().uri(path).header(header::HOST, HOST).header(header::COOKIE, cookie).body(Body::empty()).unwrap()
}

/// A stand-in accounts service: answers every request with 201 and a fixed body, and records each
/// request's head and body.
async fn stand_in() -> (String, Arc<Mutex<Vec<String>>>) {
    stand_in_answering("201 Created", "", r#"{"key":"sk-ragon-test"}"#).await
}

async fn stand_in_answering(status: &'static str, extra: &'static str, body: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            let log = log.clone();
            tokio::spawn(async move {
                let mut buffer = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let Ok(n) = stream.read(&mut chunk).await else { return };
                    if n == 0 {
                        return;
                    }
                    buffer.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buffer).to_string();
                    if let Some(split) = text.find("\r\n\r\n") {
                        let length = text
                            .lines()
                            .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                            .unwrap_or(0);
                        if buffer.len() >= split + 4 + length {
                            log.lock().unwrap().push(text);
                            break;
                        }
                    }
                }
                let answer = format!("HTTP/1.1 {status}\r\n{extra}content-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                let _ = stream.write_all(answer.as_bytes()).await;
            });
        }
    });
    (url, seen)
}

#[tokio::test]
async fn the_account_page_and_its_script_need_the_device_sign_in_and_carry_every_section() {
    let scratch = scratch("page");
    let server = Arc::new(Server::new(config(&scratch.0, None)).unwrap());
    let anonymous = Request::builder().uri("/account").header(header::HOST, HOST).body(Body::empty()).unwrap();
    assert_eq!(call(&server, anonymous).await.0, StatusCode::UNAUTHORIZED);
    let cookie = cookie(&server).await;
    let (status, headers, body) = call(&server, get("/account", &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/html"));
    for needed in ["id=\"identity-rows\"", "id=\"sessions\"", "id=\"revoke-all\"", "id=\"keys\"", "id=\"bindings\"", "id=\"pair-phone\"", "id=\"usage\"", "id=\"users\"", "id=\"snippet-config\""] {
        assert!(body.contains(needed), "missing {needed}");
    }
    assert!(body.contains(r#"<a href="/" data-admin-control="account-open-admin">"#), "people management links to the app home");
    assert!(!body.contains("<script>"), "scripts are external: the page's policy allows 'self' only");
    let (status, headers, script) = call(&server, get("/account.js", &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/javascript"));
    for path in ["/account/sessions", "/account/keys", "/account/bindings", "/account/usage", "/accounts"] {
        assert!(script.contains(path), "the script never calls {path}");
    }
    for action in [":reset", ":promote", ":demote"] {
        assert!(!script.contains(action), "the Account script still offers {action}");
    }
    assert!(!script.contains("/ragon/v1/") && !script.contains("/oauth/"), "account.js calls only /api/admin/v1/*");
    assert!(!script.contains("optional(V1 + \"/account/keys\""), "a 404 on the keys must show");
    assert!(!script.contains("innerHTML"));
}

#[tokio::test]
async fn the_proxy_passes_the_request_on_unchanged_and_returns_the_answer() {
    let scratch = scratch("proxy");
    let (url, seen) = stand_in().await;
    let server = Arc::new(Server::new(config(&scratch.0, Some(url))).unwrap());
    let cookie = cookie(&server).await;
    let request = Request::builder()
        .method("POST")
        .uri("/ragon/v1/users/me/keys?x=1")
        .header(header::HOST, HOST)
        .header(header::ORIGIN, ORIGIN)
        .header(header::COOKIE, &cookie)
        .header(header::AUTHORIZATION, "Bearer abc")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"name":"laptop"}"#))
        .unwrap();
    let (status, headers, body) = call(&server, request).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(body, r#"{"key":"sk-ragon-test"}"#);
    let sent = seen.lock().unwrap().join("\n").to_ascii_lowercase();
    assert!(sent.starts_with("post /ragon/v1/users/me/keys?x=1 http/1.1"), "{sent}");
    assert!(sent.contains("authorization: bearer abc") && sent.ends_with(r#"{"name":"laptop"}"#), "{sent}");
    assert!(!sent.contains("cookie"), "the device cookie never leaves this server: {sent}");
}

#[tokio::test]
async fn the_proxy_names_the_browser_for_the_gate_and_never_passes_a_mark_the_browser_sent() {
    let scratch = scratch("peer");
    let (url, seen) = stand_in().await;
    let server = Arc::new(Server::new(config(&scratch.0, Some(url))).unwrap());
    let cookie = cookie(&server).await;
    let phone: std::net::SocketAddr = "192.168.1.30:50000".parse().unwrap();
    for (peer, named) in [(Some(phone), "x-ragon-peer: 192.168.1.30"), (None, "x-ragon-peer: unknown")] {
        let mut request = Request::builder()
            .method("POST")
            .uri("/oauth/token")
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, &cookie)
            .header("x-ragon-local", "1")
            .header("x-ragon-peer", "127.0.0.1")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .unwrap();
        if let Some(address) = peer {
            request.extensions_mut().insert(axum::extract::ConnectInfo(address));
        }
        assert_eq!(call(&server, request).await.0, StatusCode::CREATED);
        let sent = seen.lock().unwrap().pop().unwrap().to_ascii_lowercase();
        assert!(sent.contains(named), "{sent}");
        assert_eq!(sent.matches("x-ragon-peer").count(), 1, "{sent}");
        assert!(!sent.contains("x-ragon-local"), "{sent}");
    }
}

#[tokio::test]
async fn a_password_sign_in_names_the_browser_or_the_proxys_client() {
    let scratch = scratch("signin-peer");
    let (url, seen) = stand_in().await;
    let mut built = config(&scratch.0, Some(url.clone()));
    built.accounts_addr = url.trim_start_matches("http://").to_string();
    let server = Arc::new(Server::new(built).unwrap());
    let cookie = cookie(&server).await;
    let phone: std::net::SocketAddr = "192.168.1.30:50000".parse().unwrap();
    let front: std::net::SocketAddr = "127.0.0.1:50000".parse().unwrap();
    for (peer, forwarded, named) in [
        (Some(phone), Some("203.0.113.9"), "x-ragon-peer: 192.168.1.30"),
        (Some(front), None, "x-ragon-peer: 127.0.0.1"),
        (Some(front), Some("198.51.100.1, 203.0.113.9"), "x-ragon-peer: 203.0.113.9"),
        (Some(front), Some("nonsense"), ""),
        (None, None, ""),
    ] {
        let mut request = Request::builder()
            .method("POST")
            .uri("/api/auth/login")
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, &cookie)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(value) = forwarded {
            request = request.header("x-forwarded-for", value);
        }
        let mut request = request.body(Body::from(r#"{"username":"t-alice","password":""}"#)).unwrap();
        if let Some(address) = peer {
            request.extensions_mut().insert(axum::extract::ConnectInfo(address));
        }
        let (status, _, _) = call(&server, request).await;
        if named.is_empty() {
            // A client the node cannot name is passed on as `unknown` for the accounts service to
            // count and refuse.
            assert_eq!(status, StatusCode::CREATED);
            let sent = seen.lock().unwrap().pop().unwrap().to_ascii_lowercase();
            assert!(sent.contains("x-ragon-peer: unknown"), "{sent}");
            continue;
        }
        let sent = seen.lock().unwrap().pop().unwrap().to_ascii_lowercase();
        assert!(sent.starts_with("post /oauth/token") && sent.contains(named), "{sent}");
    }
}

/// Every route that reaches a limited entry point of the accounts service, through a local
/// reverse proxy: the service must be told the proxy's client, and the browser how long to wait.
#[tokio::test]
async fn every_password_and_device_code_route_names_the_browser_and_keeps_retry_after() {
    let scratch = scratch("limited");
    let (url, seen) = stand_in_answering("400 Bad Request", "retry-after: 900\r\n", r#"{"error":"invalid_grant"}"#).await;
    let mut built = config(&scratch.0, Some(url.clone()));
    built.public_names = vec!["overlay.test".into()];
    built.accounts_addr = url.trim_start_matches("http://").to_string();
    let server = Arc::new(Server::new(built).unwrap());
    let cookie = cookie(&server).await;
    let front: std::net::SocketAddr = "127.0.0.1:50000".parse().unwrap();
    let sign_in = r#"{"username":"t-alice","password":"x"}"#;
    let code = r#"{"user_code":"AAAA-AAAA"}"#;
    let grant = r#"{"grant_type":"password","username":"t-alice","password":"x"}"#;
    let mut wrong = Vec::new();
    for (uri, body) in [
        ("/api/auth/login", sign_in),
        ("/api/auth/device", code),
        ("/api/admin/v1/access/logins", sign_in),
        ("/api/admin/v1/access/device-approvals", code),
        ("/api/admin/v1/account/token", grant),
        ("/oauth/token", grant),
    ] {
        let mut request = Request::builder()
            .method("POST")
            .uri(uri)
            .header(header::HOST, "overlay.test")
            .header(header::ORIGIN, "https://overlay.test")
            .header(header::COOKIE, &cookie)
            .header(header::AUTHORIZATION, "Bearer abc")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-forwarded-for", "100.101.102.103")
            .body(Body::from(body))
            .unwrap();
        request.extensions_mut().insert(axum::extract::ConnectInfo(front));
        let (status, headers, _) = call(&server, request).await;
        let sent = seen.lock().unwrap().pop().unwrap_or_default().to_ascii_lowercase();
        if !sent.contains("x-ragon-peer: 100.101.102.103") || headers.get(header::RETRY_AFTER).map(|value| value.as_bytes()) != Some(b"900") {
            wrong.push(format!("{uri} {status} peer={} retry={:?}", sent.lines().find(|line| line.starts_with("x-ragon-peer")).unwrap_or("none"), headers.get(header::RETRY_AFTER)));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Audit row 8: a reset account's sign-in from the Account page carries its replacement password
/// through the adapter to the accounts service, which refuses the grant without it.
#[tokio::test]
async fn the_account_token_route_forwards_the_replacement_password_of_a_reset_account() {
    let scratch = scratch("replacement");
    let (url, seen) = stand_in_answering("200 OK", "", r#"{"access_token":"at"}"#).await;
    let mut built = config(&scratch.0, Some(url.clone()));
    built.accounts_addr = url.trim_start_matches("http://").to_string();
    let server = Arc::new(Server::new(built).unwrap());
    let cookie = cookie(&server).await;
    let grant = r#"{"grant_type":"password","username":"t-alice","password":"one-time","new_password":"brand-new-pw-3"}"#;
    let request = Request::builder()
        .method("POST")
        .uri("/api/admin/v1/account/token")
        .header(header::HOST, HOST)
        .header(header::ORIGIN, ORIGIN)
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(grant))
        .unwrap();
    let (status, _, _) = call(&server, request).await;
    assert_eq!(status, StatusCode::OK);
    let sent = seen.lock().unwrap().pop().unwrap();
    assert!(sent.starts_with("POST /oauth/token"), "{sent}");
    assert!(sent.contains("new_password=brand-new-pw-3") && sent.contains("password=one-time"), "{sent}");
}

#[tokio::test]
async fn a_proxied_browser_is_the_last_forwarded_address_and_never_the_node_itself() {
    let scratch = scratch("forwarded");
    let server = Arc::new(Server::new(config(&scratch.0, None)).unwrap());
    let front = Some("127.0.0.1".parse().unwrap());
    let named = |values: &[&str]| {
        let mut headers = axum::http::HeaderMap::new();
        for value in values {
            headers.append("x-forwarded-for", value.parse().unwrap());
        }
        server.sign_in_peer(front, &headers)
    };
    assert_eq!(named(&["127.0.0.1", "203.0.113.9"]), "203.0.113.9", "the proxy's own line is the last");
    assert_eq!(named(&["198.51.100.1, 203.0.113.9"]), "203.0.113.9");
    for claimed in ["127.0.0.1", "::1", "::ffff:127.0.0.1"] {
        assert_eq!(named(&[claimed]), "unknown", "{claimed}");
    }
}

#[tokio::test]
async fn the_proxy_refuses_without_the_sign_in_and_reports_an_unreachable_service() {
    let scratch = scratch("down");
    // Nothing listens on the discard port.
    let server = Arc::new(Server::new(config(&scratch.0, Some("http://127.0.0.1:9".to_string()))).unwrap());
    let anonymous = Request::builder().uri("/ragon/v1/users/me").header(header::HOST, HOST).body(Body::empty()).unwrap();
    assert_eq!(call(&server, anonymous).await.0, StatusCode::UNAUTHORIZED);
    let cookie = cookie(&server).await;
    let (status, _, body) = call(&server, get("/ragon/v1/users/me", &cookie)).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(body.contains("accounts_unavailable"), "{body}");
    assert!(body.contains(r#""reason":"unreachable""#), "{body}");
    let https = Arc::new(Server::new(config(&scratch.0, Some("https://node:8000".to_string()))).unwrap());
    let cookie = self::cookie(&https).await;
    let (status, _, _) = call(&https, get("/oauth/token", &cookie)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn the_pair_a_phone_route_forwards_the_chosen_chat_kind_as_chat_kind() {
    let scratch = scratch("pair-kind");
    let (url, seen) = stand_in_answering("200 OK", "", r#"{"code":"ABC123","chat_kind":"telegram","expires_in":600}"#).await;
    let mut built = config(&scratch.0, Some(url.clone()));
    built.accounts_addr = url.trim_start_matches("http://").to_string();
    let server = Arc::new(Server::new(built).unwrap());
    let cookie = cookie(&server).await;
    let request = Request::builder()
        .method("POST")
        .uri("/api/admin/v1/account/bindings")
        .header(header::HOST, HOST)
        .header(header::ORIGIN, ORIGIN)
        .header(header::COOKIE, &cookie)
        .header(header::AUTHORIZATION, "Bearer abc")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"kind":"telegram"}"#))
        .unwrap();
    let (status, _, body) = call(&server, request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<serde_json::Value>(&body).unwrap()["once"]["code"], "ABC123");
    let sent = seen.lock().unwrap().pop().unwrap_or_default();
    // The accounts service refuses a pairing request without `chat_kind` (accounts_bindings.py).
    assert!(sent.contains(r#""chat_kind":"telegram""#), "upstream got: {sent}; answer {status} {body:?}");
}
