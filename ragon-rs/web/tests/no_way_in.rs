//! A person's browser has one way into the web UI: the username and password of a Ragon account
//! (policy.json `browserSignIn`). These tests hold that from the outside: the conformance cases in
//! vectors/browser-signin.json, and a walk over every route of the router with each credential
//! that is not an account sign-in, none of which may open a page of the UI or come away with a
//! browser session.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::HeaderMap;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use ragon_web_server::auth;
use ragon_web_server::policy::Policy;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use serde_json::Value;
use tower::ServiceExt;

const HOST: &str = "127.0.0.1:3100";
const ORIGIN: &str = "http://127.0.0.1:3100";
const BROWSER_COOKIE: &str = "ragon_browser_device";

/// The pages a caller without an account may be shown: the sign-in pages themselves.
const SIGN_IN_PAGES: &[&str] = &["/signin", "/device", "/codex/device", "/oauth/authorize"];

struct Scratch {
    dir: PathBuf,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn node(tag: &str) -> (Scratch, Arc<Server>) {
    let dir = std::env::temp_dir().join(format!("nwi-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let server = Server::new(Config::for_test(&dir, dir.join("home"), 3100)).unwrap();
    // A home served by an account, so the sign-in form is offered.
    std::fs::write(server.config.state_dir.join("served-account.json"), r#"{"user_id":"7","username":"ann"}"#).unwrap();
    (Scratch { dir }, server)
}

#[derive(Clone, Copy, Debug)]
enum Credential {
    None,
    Owner,
    Bridge,
    SignalBridge,
    StalePaired,
    NodeHop,
}

const NOT_AN_ACCOUNT: [Credential; 5] =
    [Credential::None, Credential::Bridge, Credential::SignalBridge, Credential::StalePaired, Credential::NodeHop];

async fn call(server: &Arc<Server>, request: Request<Body>) -> (StatusCode, HeaderMap, String) {
    let response = tokio::time::timeout(Duration::from_secs(10), server::router(server.clone()).oneshot(request))
        .await
        .expect("the router answers within 10 s")
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = tokio::time::timeout(Duration::from_secs(10), axum::body::to_bytes(response.into_body(), 1 << 22))
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    (status, headers, String::from_utf8_lossy(&body).into_owned())
}

/// The cookie header a request with `credential` carries.
async fn cookie_for(server: &Arc<Server>, credential: Credential) -> Option<String> {
    let state = &server.config.state_dir;
    match credential {
        Credential::None => None,
        Credential::Owner => Some(format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session())),
        Credential::Bridge => {
            let code = auth::issue_login_code(state).unwrap();
            let login = Request::builder().uri(format!("/login?code={code}&bridge=1")).header(header::HOST, HOST);
            let (status, headers, _) = call(server, login.body(Body::empty()).unwrap()).await;
            assert_eq!(status, StatusCode::SEE_OTHER, "a phone bridge still signs in with a code");
            let set = headers.get(header::SET_COOKIE).expect("a bridge session").to_str().unwrap();
            Some(set.split(';').next().unwrap().to_string())
        }
        Credential::SignalBridge => {
            let (_, token) = auth::add_device(state, "signal-bridge").unwrap();
            Some(format!("{}={token}", auth::DEVICE_COOKIE))
        }
        Credential::StalePaired => {
            let (_, token) = auth::add_device(state, "laptop").unwrap();
            Some(format!("{}={token}", auth::DEVICE_COOKIE))
        }
        Credential::NodeHop => {
            let (_, token) = auth::add_device_of(state, "primary-hop", auth::DeviceKind::Node).unwrap();
            Some(format!("{}={token}", auth::DEVICE_COOKIE))
        }
    }
}

fn request(method: &str, uri: &str, cookie: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, HOST)
        .header(header::ORIGIN, ORIGIN)
        .header(header::ACCEPT, "text/html,application/xhtml+xml");
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    if method == "POST" {
        builder = builder.header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    }
    builder.body(Body::empty()).unwrap()
}

fn set_cookies(headers: &HeaderMap) -> Vec<String> {
    headers.get_all(header::SET_COOKIE).iter().filter_map(|v| v.to_str().ok()).map(str::to_string).collect()
}

fn clears(cookies: &[String], name: &str) -> bool {
    cookies.iter().any(|c| c.starts_with(&format!("{name}=;")) && c.contains("Max-Age=0"))
}

#[tokio::test]
async fn every_browser_signin_vector_holds() {
    let vectors: Value = serde_json::from_str(include_str!("../vectors/browser-signin.json")).unwrap();
    let cases = vectors["cases"].as_array().unwrap();
    assert!(cases.len() >= 10);
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let (_scratch, server) = node("vector");
        let credential = match case["credential"].as_str().unwrap() {
            "none" | "loginCode" => Credential::None,
            "owner" => Credential::Owner,
            "bridge" => Credential::Bridge,
            "signalBridge" => Credential::SignalBridge,
            "stalePaired" => Credential::StalePaired,
            "nodeHop" => Credential::NodeHop,
            other => panic!("{name}: unknown credential {other}"),
        };
        let cookie = cookie_for(&server, credential).await;
        let mut path = case["path"].as_str().unwrap().to_string();
        if case["credential"] == "loginCode" {
            path = format!("{path}?code={}", auth::issue_login_code(&server.config.state_dir).unwrap());
        }
        let (status, headers, body) = call(&server, request(case["method"].as_str().unwrap(), &path, cookie.as_deref())).await;
        let expect = &case["expect"];
        assert_eq!(status.as_u16() as u64, expect["status"].as_u64().unwrap(), "{name}: {body}");
        for text in expect["bodyHas"].as_array().into_iter().flatten() {
            assert!(body.contains(text.as_str().unwrap()), "{name}: body lacks {text}: {body}");
        }
        for text in expect["bodyLacks"].as_array().into_iter().flatten() {
            assert!(!body.contains(text.as_str().unwrap()), "{name}: body has {text}: {body}");
        }
        let cookies = set_cookies(&headers);
        if expect["setsCookie"] == false {
            assert!(cookies.is_empty(), "{name}: {cookies:?}");
        }
        if expect["clearsPairedCookie"] == true {
            assert!(clears(&cookies, auth::DEVICE_COOKIE), "{name}: {cookies:?}");
        }
        if let Some(location) = expect["location"].as_str() {
            assert_eq!(headers.get(header::LOCATION).and_then(|v| v.to_str().ok()), Some(location), "{name}");
        }
    }
}

/// The policy's removed paths are gone from the router's source, and every one of them is a case.
#[test]
fn the_removed_pairing_paths_are_gone_from_the_router_and_each_has_a_case() {
    let policy = Policy::embedded();
    let removed = &policy.browser_sign_in.removed_paths;
    assert!(removed.iter().any(|p| p == "/pair"));
    let routes = routes_in_the_source();
    for path in removed {
        assert!(!routes.contains(path), "{path} is still routed");
    }
    let vectors = include_str!("../vectors/browser-signin.json");
    for path in ["/pair", "/devices", "/devices/pair", "/devices/phone"] {
        assert!(vectors.contains(&format!("\"path\": \"{path}\"")), "{path} has no case");
    }
}

/// Every path `.route("…")` names in src/server.rs.
fn routes_in_the_source() -> Vec<String> {
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/server.rs")).unwrap();
    source
        .match_indices(".route(\"")
        .filter_map(|(at, word)| source[at + word.len()..].split('"').next().map(str::to_string))
        .collect()
}

/// A concrete request path for a route pattern: each `{name}` or `{*rest}` becomes a plain word.
fn concrete(route: &str) -> String {
    route
        .split('/')
        .map(|part| if part.starts_with('{') { "x" } else { part })
        .collect::<Vec<_>>()
        .join("/")
}

/// No route, with no credential or with any credential that is not an account's sign-in, opens a
/// page of the UI, answers a browser with an HTML page other than a sign-in page, or hands out a
/// browser's session.
#[tokio::test]
async fn no_route_lets_a_browser_in_without_an_account() {
    let routes = routes_in_the_source();
    assert!(routes.len() > 40, "the router's source was not read: {routes:?}");
    let mut walked = 0;
    for credential in NOT_AN_ACCOUNT {
        let (_scratch, server) = node(&format!("walk-{credential:?}").to_lowercase());
        let cookie = cookie_for(&server, credential).await;
        for route in &routes {
            let path = concrete(route);
            for method in ["GET", "POST"] {
                let (status, headers, body) = call(&server, request(method, &path, cookie.as_deref())).await;
                walked += 1;
                let what = format!("{method} {path} with {credential:?}");
                assert!(
                    !(server::ui_page(&path) && status.is_success()),
                    "{what} opened a page of the UI: {status} {}",
                    body.chars().take(200).collect::<String>()
                );
                let html = headers
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.starts_with("text/html"));
                assert!(
                    !(status.is_success() && html) || SIGN_IN_PAGES.contains(&path.as_str()),
                    "{what} answered {status} with an HTML page"
                );
                for cookie in set_cookies(&headers) {
                    let name = cookie.split('=').next().unwrap_or_default();
                    let emptied = cookie.contains("Max-Age=0");
                    assert!(
                        emptied || (name != BROWSER_COOKIE && name != auth::SESSION_COOKIE && name != auth::DEVICE_COOKIE),
                        "{what} handed out {name}"
                    );
                }
            }
        }
    }
    assert!(walked > 300, "walked only {walked} requests");
}

/// The update path: a browser paired before keeps no access, on any page, and is told why once.
#[tokio::test]
async fn a_browser_paired_before_is_signed_out_everywhere_and_told_why_on_the_page() {
    let (_scratch, server) = node("stale");
    let cookie = cookie_for(&server, Credential::StalePaired).await.unwrap();
    for path in ["/", "/index.html", "/account", "/status", "/forge", "/api/apps", "/healthz"] {
        let (status, headers, body) = call(&server, request("GET", path, Some(&cookie))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}: {body}");
        assert!(clears(&set_cookies(&headers), auth::DEVICE_COOKIE), "{path}");
        if path == "/" || path == "/index.html" {
            assert!(body.contains(server::PAIRING_REPLACED), "{path}: {body}");
            assert!(body.contains("type=\"password\""), "{path}: the sign-in form is shown");
        }
    }
}

/// A primary node's automations hop (`ragon web owner-pairing issue`) is a machine credential for
/// `/api/automations` alone: on every other route it is answered exactly as no credential is.
#[tokio::test]
async fn a_node_hop_opens_only_the_automations_api() {
    let routes = routes_in_the_source();
    let (_scratch, server) = node("walk-node-hop-only");
    let hop = cookie_for(&server, Credential::NodeHop).await;
    let mut compared = 0;
    for route in &routes {
        let path = concrete(route);
        if path == "/api/automations" || path.starts_with("/api/automations/") {
            continue;
        }
        for method in ["GET", "POST"] {
            let (bare, _, _) = call(&server, request(method, &path, None)).await;
            let (with_hop, _, body) = call(&server, request(method, &path, hop.as_deref())).await;
            assert_eq!(with_hop, bare, "{method} {path}: the hop changed the answer: {}", body.chars().take(200).collect::<String>());
            compared += 1;
        }
    }
    assert!(compared > 80, "compared only {compared} requests");
    // And on its own route it is a caller.
    let (status, _, body) = call(&server, request("GET", "/api/automations", hop.as_deref())).await;
    assert_ne!(status, StatusCode::UNAUTHORIZED, "{body}");
}
