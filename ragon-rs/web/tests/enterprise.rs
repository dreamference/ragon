//! Company sign-in's browser addresses against a stand-in accounts service: the cookie, the
//! `Origin` check, the callback's query passed on as a body, and the one-time session.

use std::sync::Arc;
use std::sync::Mutex;

use axum::body::Body;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use axum::response::Response;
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

/// An access token whose session number is 9, and the cookie secret the service gives with it.
const SESSION_NINE: &str = "h.eyJodHRwczovL3JhZ29uLmRldi9hdXRoIjogeyJzaWQiOiA5fX0.s";
const DEVICE: &str = "dddddddddddddddddddddddddddddddddddddddddd1";

/// Request line, peer header and body of every call the stand-in got.
type Seen = Arc<Mutex<Vec<(String, String, Value)>>>;

async fn accounts(seen: Seen) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            let (head, body) = loop {
                let n = stream.read(&mut buf).await.unwrap_or(0);
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw).into_owned();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let length = head.lines().find_map(|l| l.strip_prefix("Content-Length: ")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
                    if body.len() >= length || n == 0 {
                        break (head.to_string(), body.to_string());
                    }
                }
                if n == 0 {
                    break (text, String::new());
                }
            };
            let first = head.lines().next().unwrap_or_default().to_string();
            let peer = head.lines().find_map(|l| l.strip_prefix("X-Ragon-Peer: ")).unwrap_or_default().to_string();
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            seen.lock().unwrap().push((first.clone(), peer, body.clone()));
            let slow = json!({ "error": "rate-limited", "error_description": "Too many attempts.", "retry_after": 17 });
            // The service's own word on a page that asks to be opened: account 7 signed in.
            let asked = body["browser_home"].as_str();
            let (status, answer) = if asked.is_some_and(|home| home != "7") {
                (403, json!({ "error": "wrong-account" }))
            } else if asked.is_some() {
                (200, json!({ "access_token": SESSION_NINE, "refresh_token": "rt9", "browser_cookie": DEVICE }))
            } else if first.contains("/ragon/v1/users/me") {
                (200, json!({ "user_id": "7", "username": "ann", "role": "user" }))
            } else if body["purpose"] == "busy" || body["username"] == "busy" {
                (429, slow)
            } else if body["code"] == "busy" {
                (200, json!({ "ok": false, "purpose": "signin", "reason": "rate-limited", "message": "Too many attempts.", "retry_after": 17 }))
            } else if first.contains("/internal/enterprise/start") {
                (200, json!({ "authorization_url": "https://idp.test/auth?state=s1", "handle": "handle-1", "max_age": 300 }))
            } else if first.contains("/internal/enterprise/callback") {
                if body["code"] == "waited" {
                    // Its turn came after three others: 45 seconds, which pass at once.
                    tokio::time::pause();
                    tokio::time::sleep(std::time::Duration::from_secs(45)).await;
                    tokio::time::resume();
                }
                match body["code"].as_str() {
                    Some("queued") => (503, json!({ "error": { "code": "provider_busy", "message": "Company sign-in is busy. Try again in a moment." } })),
                    Some("signin" | "waited") => (200, json!({ "ok": true, "purpose": "signin", "return_to": "/signin?company=1" })),
                    Some("test") => (200, json!({ "ok": true, "purpose": "test", "message": "The test passed.", "identity": { "issuer": "https://idp.test", "subject": "ab\u{2026}yz" } })),
                    _ => (200, json!({ "ok": false, "purpose": "signin", "message": "<b>No</b> such sign-in." })),
                }
            } else if first.contains("/internal/enterprise/home/start") && body["origin"] == "localhost:3100" {
                (429, json!({ "error": "rate-limited", "retry_after": 17 }))
            } else if first.contains("/internal/enterprise/home/start") {
                (200, json!({ "user_code": "ABCD-EFGH", "verification_uri": "https://primary.test/device", "expires_in": 300 }))
            } else if first.contains("/internal/enterprise/home/take") {
                match body["handle"].as_str() {
                    Some(h) if h.starts_with("limited") => (429, json!({ "error": "rate-limited", "retry_after": 17 })),
                    Some(h) if h.len() >= 24 && body["origin"] == "127.0.0.1:3100" => (200, json!({ "access_token": "home-at", "refresh_token": "home-rt" })),
                    _ => (400, json!({ "error": "authorization_pending" })),
                }
            } else if first.contains("/internal/enterprise/mode") {
                (200, json!({ "enabled": true, "label": "must not pass through" }))
            } else if first.contains("/internal/enterprise/first") {
                match body["username"].as_str() {
                    Some("") => (200, json!({ "label": "Example", "suggested": "dana" })),
                    Some("taken") => (409, json!({ "error": "name-taken" })),
                    _ => (200, json!({ "access_token": "at1", "refresh_token": "rt1" })),
                }
            } else if body["handle"] == "handle-1" {
                (200, json!({ "access_token": "at1", "refresh_token": "rt1" }))
            } else {
                (400, json!({ "error": "invalid_grant" }))
            };
            let text = answer.to_string();
            let reply = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
            let _ = stream.write_all(reply.as_bytes()).await;
        }
    });
    addr
}

async fn web(seen: Seen) -> (Arc<Server>, std::path::PathBuf) {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("ragon-web-enterprise-{}-{next}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let config = Config { accounts_addr: accounts(seen).await, ..Config::for_test(&dir, dir.join("home"), 3100) };
    (Server::new(config).unwrap(), dir)
}

async fn send(server: &Arc<Server>, request: Request<Body>) -> Response {
    server::router(server.clone()).oneshot(request).await.unwrap()
}

fn post(path: &str, origin: &str, cookie: &str, body: Value) -> Request<Body> {
    Request::post(path)
        .header(header::HOST, HOST)
        .header(header::ORIGIN, origin)
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn get(path: &str, cookie: &str) -> Request<Body> {
    Request::get(path).header(header::HOST, HOST).header(header::COOKIE, cookie).body(Body::empty()).unwrap()
}

async fn text(response: Response) -> String {
    String::from_utf8(axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap()
}

fn cookie_of(response: &Response) -> String {
    response.headers().get(header::SET_COOKIE).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default()
}

#[tokio::test]
async fn start_is_same_origin_and_keeps_the_handle_in_a_cookie_only() {
    let seen = Seen::default();
    let (server, dir) = web(seen.clone()).await;

    let foreign = send(&server, post("/auth/enterprise/start", "https://evil.test", "", json!({}))).await;
    assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
    assert!(seen.lock().unwrap().is_empty());

    let started = send(&server, post("/auth/enterprise/start", "http://127.0.0.1:3100", "", json!({ "purpose": "test", "ticket": "t1", "other": 1 }))).await;
    assert_eq!(started.status(), StatusCode::OK);
    let cookie = cookie_of(&started);
    for part in ["ragon_enterprise=handle-1", "Secure", "HttpOnly", "SameSite=Lax", "Path=/auth/enterprise", "Max-Age=300"] {
        assert!(cookie.contains(part), "{cookie}");
    }
    let body = text(started).await;
    assert!(body.contains("https://idp.test/auth") && !body.contains("handle-1"), "{body}");
    assert_eq!(seen.lock().unwrap()[0].2, json!({ "purpose": "test", "ticket": "t1" }));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn the_callback_passes_the_query_as_a_body_and_answers_uncached_without_referrer() {
    let seen = Seen::default();
    let (server, dir) = web(seen.clone()).await;

    let signed = send(&server, get("/auth/enterprise/callback?state=s1&code=signin&extra=x", "ragon_enterprise=handle-1")).await;
    assert_eq!(signed.status(), StatusCode::SEE_OTHER);
    assert_eq!(signed.headers()[header::LOCATION], "/signin?company=1");
    assert_eq!(signed.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(signed.headers()[header::REFERRER_POLICY], "no-referrer");
    assert!(cookie_of(&signed).contains("ragon_enterprise=handle-1;"));
    let (line, _, body) = seen.lock().unwrap()[0].clone();
    assert!(!line.contains("code=") && !line.contains("s1"), "{line}");
    assert_eq!(body, json!({ "state": "s1", "code": "signin", "handle": "handle-1" }));

    let tested = send(&server, get("/auth/enterprise/callback?state=s1&code=test", "ragon_enterprise=handle-1")).await;
    assert_eq!(tested.status(), StatusCode::OK);
    assert!(cookie_of(&tested).contains("Max-Age=0"));
    assert!(text(tested).await.contains("Issuer https://idp.test"));

    let refused = send(&server, get("/auth/enterprise/callback?state=zz&code=bad", "")).await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let shown = text(refused).await;
    assert!(shown.contains("&lt;b&gt;No&lt;/b&gt;") && !shown.contains("zz"), "{shown}");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_callback_beyond_the_queue_says_so_and_can_be_sent_again() {
    let (server, dir) = web(Seen::default()).await;
    let busy = send(&server, get("/auth/enterprise/callback?state=s1&code=queued", "ragon_enterprise=handle-1")).await;
    assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
    // The sign-in was not used up: the browser keeps what it needs to send it again.
    assert_eq!(cookie_of(&busy), "");
    let shown = text(busy).await;
    assert!(shown.contains("Company sign-in is busy. Wait a moment and reload this page."), "{shown}");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_callback_that_waits_its_turn_behind_others_still_signs_in() {
    let (server, dir) = web(Seen::default()).await;
    let signed = send(&server, get("/auth/enterprise/callback?state=s1&code=waited", "ragon_enterprise=handle-1")).await;
    assert_eq!(signed.status(), StatusCode::SEE_OTHER);
    assert_eq!(signed.headers()[header::LOCATION], "/signin?company=1");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn the_session_is_fetched_with_the_cookie_and_the_cookie_is_cleared() {
    let seen = Seen::default();
    let (server, dir) = web(seen.clone()).await;
    let origin = "http://127.0.0.1:3100";

    let none = send(&server, post("/auth/enterprise/session", origin, "", json!({}))).await;
    assert_eq!(none.status(), StatusCode::BAD_REQUEST);
    let foreign = send(&server, post("/auth/enterprise/session", "https://evil.test", "ragon_enterprise=handle-1", json!({}))).await;
    assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
    let got = send(&server, post("/auth/enterprise/session", origin, "ragon_enterprise=handle-1", json!({}))).await;
    assert_eq!(got.status(), StatusCode::OK);
    assert!(cookie_of(&got).contains("Max-Age=0"));
    assert!(text(got).await.contains("at1"));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_first_sign_in_keeps_the_cookie_until_the_account_exists() {
    let seen = Seen::default();
    let (server, dir) = web(seen.clone()).await;
    let origin = "http://127.0.0.1:3100";
    let cookie = "ragon_enterprise=handle-1";

    let none = send(&server, post("/auth/enterprise/first", origin, "", json!({}))).await;
    assert_eq!(none.status(), StatusCode::BAD_REQUEST);
    let shown = send(&server, post("/auth/enterprise/first", origin, cookie, json!({}))).await;
    assert!(shown.headers().get(header::SET_COOKIE).is_none());
    assert!(text(shown).await.contains("dana"));
    let taken = send(&server, post("/auth/enterprise/first", origin, cookie, json!({ "username": "taken" }))).await;
    assert_eq!(taken.status(), StatusCode::CONFLICT);
    assert!(taken.headers().get(header::SET_COOKIE).is_none());
    let made = send(&server, post("/auth/enterprise/first", origin, cookie, json!({ "username": "dana" }))).await;
    assert!(cookie_of(&made).contains("Max-Age=0"));
    assert!(text(made).await.contains("at1"));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn the_test_page_reads_its_ticket_from_the_fragment() {
    let (server, dir) = web(Seen::default()).await;

    let page = send(&server, get("/auth/enterprise/test", "")).await;
    assert_eq!(page.status(), StatusCode::OK);
    let script = send(&server, get("/auth/enterprise/test.js", "")).await;
    assert!(text(script).await.contains("location.hash"));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn the_login_page_learns_only_whether_to_show_the_button() {
    let seen = Seen::default();
    let (server, dir) = web(seen.clone()).await;
    let answer = send(&server, get("/auth/enterprise/mode", "")).await;
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(answer.headers().get(header::CACHE_CONTROL).unwrap(), "no-store");
    assert_eq!(text(answer).await, json!({ "enabled": true, "home": false }).to_string());
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_home_gets_a_code_and_a_cookie_and_takes_its_session_once() {
    let seen = Seen::default();
    let (server, dir) = web(seen.clone()).await;
    let origin = "http://127.0.0.1:3100";
    let started = send(&server, post("/auth/enterprise/home/start", origin, "", json!({}))).await;
    assert_eq!(started.status(), StatusCode::OK);
    let cookie = cookie_of(&started);
    assert!(cookie.contains("ragon_home=") && cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict") && cookie.contains("Max-Age=300"), "{cookie}");
    let handle = cookie.split(';').next().unwrap().to_string();
    let body = text(started).await;
    assert!(body.contains("ABCD-EFGH") && !body.contains(handle.trim_start_matches("ragon_home=")), "{body}");
    // The accounts service got the handle and this origin, never a cookie of the browser's.
    let sent = seen.lock().unwrap().iter().find(|(line, _, _)| line.contains("home/start")).cloned().unwrap();
    assert_eq!(sent.2["origin"], "127.0.0.1:3100");
    let foreign = send(&server, post("/auth/enterprise/home/start", "https://evil.test", "", json!({}))).await;
    assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
    let none = send(&server, post("/auth/enterprise/home/session", origin, "", json!({}))).await;
    assert_eq!(none.status(), StatusCode::BAD_REQUEST);
    // A home that serves no account yet hands tokens only to a browser the machine trusts.
    let stranger = send(&server, post("/auth/enterprise/home/session", origin, &handle, json!({}))).await;
    assert_eq!(stranger.status(), StatusCode::FORBIDDEN);
    assert!(!text(stranger).await.contains("home-at"));
    // The browser the machine trusts: the node's own session (a paired browser opens nothing now).
    let trusted = format!("{handle}; {}={}", ragon_web_server::auth::SESSION_COOKIE, server.mint_internal_session());
    let got = send(&server, post("/auth/enterprise/home/session", origin, &trusted, json!({}))).await;
    assert_eq!(got.status(), StatusCode::OK);
    assert!(cookie_of(&got).contains("Max-Age=0"));
    assert!(text(got).await.contains("home-at"));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_rate_limit_or_a_wait_keeps_the_homes_cookie() {
    let seen = Seen::default();
    let (server, dir) = web(seen.clone()).await;
    let origin = "http://127.0.0.1:3100";
    for handle in ["ragon_home=limited-aaaaaaaaaaaaaaaaaaaaaaaaaa", "ragon_home=short"] {
        let got = send(&server, post("/auth/enterprise/home/session", origin, handle, json!({}))).await;
        assert!(!cookie_of(&got).contains("Max-Age=0"), "{handle}: {}", cookie_of(&got));
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_home_drops_the_tokens_of_an_account_it_does_not_serve() {
    let seen = Seen::default();
    let (server, dir) = web(seen.clone()).await;
    std::fs::create_dir_all(&server.config.state_dir).unwrap();
    std::fs::write(server.config.state_dir.join("served-account.json"), "{\"user_id\":\"someone-else\",\"username\":\"x\"}\n").unwrap();
    let origin = "http://127.0.0.1:3100";
    let handle = format!("ragon_home={}", "a".repeat(32));
    let got = send(&server, post("/auth/enterprise/home/session", origin, &handle, json!({}))).await;
    assert_eq!(got.status(), StatusCode::FORBIDDEN);
    let body = text(got).await;
    assert!(body.contains("wrong-account") && !body.contains("home-at"), "{body}");
    let _ = std::fs::remove_dir_all(dir);
}

fn serve_account(server: &Server, user: &str) {
    std::fs::create_dir_all(&server.config.state_dir).unwrap();
    std::fs::write(server.config.state_dir.join("served-account.json"), json!({ "user_id": user, "username": "x" }).to_string()).unwrap();
}

fn cookies_of(response: &Response) -> Vec<String> {
    response.headers().get_all(header::SET_COOKIE).iter().map(|v| v.to_str().unwrap().to_string()).collect()
}

/// tracker #1289: a company sign-in that asks to be remembered gets the cookie that opens the web page.
#[tokio::test]
async fn a_company_sign_in_of_the_served_account_sets_the_web_pages_cookie_and_never_shows_it() {
    let seen = Seen::default();
    let (server, dir) = web(seen.clone()).await;
    serve_account(&server, "7");
    let origin = "http://127.0.0.1:3100";
    let home = format!("ragon_home={}", "a".repeat(32));
    for (path, cookie, spent) in [
        ("/auth/enterprise/session", "ragon_enterprise=handle-1", "ragon_enterprise=;"),
        ("/auth/enterprise/home/session", home.as_str(), "ragon_home=;"),
    ] {
        // The account in the request is not believed: the server names the one it serves.
        let got = send(&server, post(path, origin, cookie, json!({ "remember_device": true, "browser_home": "8" }))).await;
        assert_eq!(got.status(), StatusCode::OK, "{path}");
        let cookies = cookies_of(&got);
        assert!(cookies.iter().any(|c| c.starts_with(spent) && c.contains("Max-Age=0")), "{path}: {cookies:?}");
        let device = cookies.iter().find(|c| c.starts_with("ragon_browser_device_9=")).unwrap_or_else(|| panic!("{path}: {cookies:?}"));
        assert!(device.contains(DEVICE) && device.contains("; HttpOnly; SameSite=Strict; Path=/;"), "{device}");
        let body = text(got).await;
        assert!(body.contains("rt9") && !body.contains(DEVICE) && !body.contains("browser_cookie"), "{body}");
        assert_eq!(seen.lock().unwrap().iter().rfind(|(line, _, _)| line.contains("enterprise")).unwrap().2["browser_home"], "7");
        // A page that does not ask gets no such cookie, and the service is not asked for one.
        let plain = send(&server, post(path, origin, cookie, json!({}))).await;
        assert!(!cookies_of(&plain).iter().any(|c| c.starts_with("ragon_browser_device")), "{path}");
        assert!(seen.lock().unwrap().iter().rfind(|(line, _, _)| line.contains("enterprise")).unwrap().2["browser_home"].is_null());
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_company_sign_in_of_another_account_or_on_a_server_with_none_sets_no_web_cookie() {
    let seen = Seen::default();
    let (server, dir) = web(seen.clone()).await;
    let origin = "http://127.0.0.1:3100";
    let ask = || post("/auth/enterprise/session", origin, "ragon_enterprise=handle-1", json!({ "remember_device": true }));
    // No account served yet: a new identity names none by itself, and its sign-in is not spent.
    let none = send(&server, ask()).await;
    assert_eq!(none.status(), StatusCode::FORBIDDEN);
    assert!(cookies_of(&none).is_empty() && seen.lock().unwrap().is_empty());
    serve_account(&server, "8");
    let other = send(&server, ask()).await;
    assert_eq!(other.status(), StatusCode::FORBIDDEN);
    assert!(!cookies_of(&other).iter().any(|c| c.starts_with("ragon_browser_device")));
    assert!(text(other).await.contains("wrong-account"));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn the_locked_front_page_has_the_company_button() {
    let (server, dir) = web(Seen::default()).await;
    serve_account(&server, "7");
    let page = send(&server, get("/", "")).await;
    assert_eq!(page.status(), StatusCode::UNAUTHORIZED);
    let page = text(page).await;
    assert!(page.contains("id=\"do-company\"") && page.contains("id=\"home-box\"") && page.contains("id=\"signin-form\""), "{page}");
    let _ = std::fs::remove_dir_all(dir);
}

/// The page's calls must match the routes: the mode answer is read with GET (the route has no POST),
/// a first sign-in from /device returns there, and a failed handoff never reuses an old session.
#[test]
fn the_login_script_calls_the_mode_route_with_get_and_keeps_its_return_and_no_stale_session() {
    let script = include_str!("../static/login.js");
    assert!(script.contains(r#"post("/auth/enterprise/mode", null, null, "GET")"#));
    assert!(!script.contains(r#"post("/auth/enterprise/mode")"#));
    assert!(script.contains(r#"firstReturn === "/device?company=1""#));
    assert!(script.contains("firstReturn = r.body.return_to"));
    assert!(!script.contains("r.ok ? store(r.body) : fresh()"));
    // The lookup is a decision of the v1 device approval, not a legacy route; a link needs a web address.
    assert!(script.contains(r#"decision: "check""#) && !script.contains("device-lookup"));
    assert!(script.contains(r#"/^https?:\/\//i.test(r.body.verification_uri"#));
}

#[tokio::test]
async fn a_limited_call_says_when_to_retry_and_keeps_the_browser_cookie() {
    let seen = Seen::default();
    let (server, dir) = web(seen.clone()).await;
    let origin = "http://127.0.0.1:3100";
    let cookie = "ragon_enterprise=handle-1";

    let start = send(&server, post("/auth/enterprise/start", origin, "", json!({ "purpose": "busy" }))).await;
    let first = send(&server, post("/auth/enterprise/first", origin, cookie, json!({ "username": "busy" }))).await;
    for limited in [start, first] {
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(limited.headers()[header::RETRY_AFTER], "17");
        assert!(limited.headers().get(header::SET_COOKIE).is_none());
    }
    let back = send(&server, get("/auth/enterprise/callback?state=s1&code=busy", cookie)).await;
    assert_eq!(back.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(back.headers()[header::RETRY_AFTER], "17");
    assert!(back.headers().get(header::SET_COOKIE).is_none(), "the sign-in can still be finished");
    assert!(text(back).await.contains("Too many attempts."));
    let _ = std::fs::remove_dir_all(dir);
}

/// Behind the node's own reverse proxy the browser is the last forwarded address, not the proxy.
#[tokio::test]
async fn every_enterprise_call_names_the_browser_behind_a_proxy() {
    let seen = Seen::default();
    let (server, dir) = web(seen.clone()).await;
    let origin = "http://127.0.0.1:3100";
    let cookie = "ragon_enterprise=handle-1";

    for request in [
        post("/auth/enterprise/start", origin, "", json!({})),
        get("/auth/enterprise/callback?state=s1&code=signin", cookie),
        post("/auth/enterprise/session", origin, cookie, json!({})),
        post("/auth/enterprise/first", origin, cookie, json!({})),
        get("/auth/enterprise/mode", ""),
    ] {
        let mut request = request;
        request.headers_mut().insert("x-forwarded-for", "198.51.100.1, 203.0.113.9".parse().unwrap());
        request.extensions_mut().insert(axum::extract::ConnectInfo(std::net::SocketAddr::from(([127, 0, 0, 1], 40000))));
        send(&server, request).await;
    }
    let peers: Vec<String> = seen.lock().unwrap().iter().map(|call| call.1.clone()).collect();
    assert_eq!(peers, vec!["203.0.113.9"; 5]);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_limited_home_call_says_when_to_retry() {
    let seen = Seen::default();
    let (server, dir) = web(seen.clone()).await;

    let mut start = post("/auth/enterprise/home/start", "http://localhost:3100", "", json!({}));
    start.headers_mut().insert(header::HOST, "localhost:3100".parse().unwrap());
    let take = post("/auth/enterprise/home/session", "http://127.0.0.1:3100", "ragon_home=limited-handle", json!({}));
    for request in [start, take] {
        let limited = send(&server, request).await;
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(limited.headers()[header::RETRY_AFTER], "17");
        assert!(limited.headers().get(header::SET_COOKIE).is_none());
    }
    let _ = std::fs::remove_dir_all(dir);
}
