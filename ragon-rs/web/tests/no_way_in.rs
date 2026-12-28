//! A person's browser has one way into the web UI: the username and password of a Ragon account
//! (policy.json `browserSignIn`). These tests hold that from the outside: the conformance cases in
//! vectors/browser-signin.json, and a walk over every route of the router with each credential
//! that is not an account sign-in, none of which may open a page of the UI or come away with a
//! browser session.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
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
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tower::ServiceExt;

mod own_primary;
use own_primary::base64url;

const HOST: &str = "127.0.0.1:3100";
const ORIGIN: &str = "http://127.0.0.1:3100";
const BROWSER_COOKIE: &str = "ragon_browser_device";

/// The pages a caller without an account may be shown: the sign-in pages themselves.
const SIGN_IN_PAGES: &[&str] = &["/signin", "/device", "/codex/device", "/oauth/authorize", "/invite"];

struct Scratch {
    dir: PathBuf,
    /// The tokens the stand-in accounts service no longer takes.
    revoked: Arc<Mutex<Vec<String>>>,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn node(tag: &str) -> (Scratch, Arc<Server>) {
    node_with(tag, 3100, |_| {})
}

fn node_with(tag: &str, port: u16, change: impl FnOnce(&mut Config)) -> (Scratch, Arc<Server>) {
    let dir = std::env::temp_dir().join(format!("nwi-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let revoked = Arc::new(Mutex::new(Vec::new()));
    let mut config = Config::for_test(&dir, dir.join("home"), port);
    config.accounts_addr = accounts(revoked.clone());
    // Not there: accounts are on, as on a node nobody configured.
    config.user_config = Some(dir.join("config.toml"));
    change(&mut config);
    let server = Server::new(config).unwrap();
    own_primary::runs_on(&server, &dir);
    // A home served by an account, so the sign-in form is offered.
    std::fs::write(server.config.state_dir.join("served-account.json"), r#"{"user_id":"7","username":"ann"}"#).unwrap();
    (Scratch { dir, revoked }, server)
}

/// A stand-in accounts service that says whose a token of [`app_signed_in_as`] is.
fn accounts(revoked: Arc<Mutex<Vec<String>>>) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let me = move |headers: HeaderMap| async move {
        let token = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or_default().to_string();
        match token.rsplit_once(".user-") {
            Some((_, user)) if !revoked.lock().unwrap().contains(&token) => {
                (StatusCode::OK, serde_json::json!({ "user_id": user, "username": "u", "role": "user", "binding_verified": false }).to_string())
            }
            _ => (StatusCode::UNAUTHORIZED, "{}".to_string()),
        }
    };
    let app = axum::Router::new().route("/ragon/v1/users/me", axum::routing::get(me));
    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    addr
}

#[derive(Clone, Copy, Debug)]
enum Credential {
    None,
    Owner,
    Bridge,
    SignalBridge,
    StalePaired,
    NodeHop,
    App,
}

const NOT_AN_ACCOUNT: [Credential; 6] =
    [Credential::None, Credential::Bridge, Credential::SignalBridge, Credential::StalePaired, Credential::NodeHop, Credential::App];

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
        Credential::App => {
            app_signed_in_as(server, "7");
            let (status, headers, body) = app_opens(server).await;
            assert_eq!(status, StatusCode::OK);
            // The app is still running when the test ends.
            HELD.with_borrow_mut(|held| held.push(body));
            Some(set_cookies(&headers)[0].split(';').next().unwrap().to_string())
        }
    }
}

thread_local! {
    static HELD: std::cell::RefCell<Vec<Body>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The app's sign-in, whose answer's body it holds for as long as it runs.
async fn app_opens(server: &Arc<Server>) -> (StatusCode, HeaderMap, Body) {
    let response = server::router(server.clone()).oneshot(app_login(&app_code(server, 60), LOCAL)).await.unwrap();
    let (parts, body) = response.into_parts();
    (parts.status, parts.headers, body)
}

const LOCAL: &str = "127.0.0.1";

/// The home's `auth.json` as a new sign-in of the app leaves it; gives the access token.
fn app_signed_in_as(server: &Server, user_id: &str) -> String {
    static SIGN_INS: AtomicU32 = AtomicU32::new(1);
    let vector: Value = serde_json::from_str(include_str!("../vectors/access-token.json")).unwrap();
    let mut claims = vector["claims"].clone();
    claims["sub"] = user_id.into();
    claims["https://ragon.dev/auth"]["sid"] = SIGN_INS.fetch_add(1, Ordering::Relaxed).into();
    let token = format!("e30.{}.user-{user_id}", base64url(claims.to_string().as_bytes()));
    write_auth(server, user_id, &token);
    token
}

fn write_auth(server: &Server, user_id: &str, token: &str) {
    let codex_home = &server.config.codex_home;
    own_primary::sign_in(codex_home.parent().unwrap(), codex_home, user_id, token);
}

/// A code as the app's main process writes one (desktop/electron/src/automations.ts), good for `secs`.
fn app_code(server: &Server, secs: i64) -> String {
    let code = auth::random_hex(16);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let file = server.config.state_dir.join("app-logins").join(auth::sha256_hex(&code));
    auth::write_private(&file, &serde_json::json!({ "expires": now + secs }).to_string()).unwrap();
    code
}

fn from(mut request: Request<Body>, peer: &str) -> Request<Body> {
    request.extensions_mut().insert(ConnectInfo(SocketAddr::new(peer.parse().unwrap(), 50000)));
    request
}

/// The app's own redemption of `code`, from `peer`.
fn app_login(code: &str, peer: &str) -> Request<Body> {
    let request = Request::builder().uri(format!("/login?code={code}")).header(header::HOST, HOST).header(auth::APP_HEADER, "1");
    from(request.body(Body::empty()).unwrap(), peer)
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
                let (status, headers, body) = call(&server, from(request(method, &path, cookie.as_deref()), LOCAL)).await;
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
                        emptied || (!name.starts_with(BROWSER_COOKIE) && name != auth::SESSION_COOKIE && name != auth::DEVICE_COOKIE),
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

/// A code issued for the desktop app is worth nothing as a link, a second time, after it expires,
/// from another machine, through a front or from a browser; and no other code is the app's.
#[tokio::test]
async fn a_code_for_the_app_signs_in_the_app_once_and_nobody_else() {
    let (_scratch, server) = node("app-code");
    app_signed_in_as(&server, "7");

    // Opened as a link, or as a bridge's: nothing, and the app can still use it.
    for (suffix, expected) in [("", StatusCode::SEE_OTHER), ("&bridge=1", StatusCode::UNAUTHORIZED)] {
        let code = app_code(&server, 60);
        let link = from(request("GET", &format!("/login?code={code}{suffix}"), None), LOCAL);
        let (status, headers, _) = call(&server, link).await;
        assert_eq!(status, expected, "{suffix}");
        assert!(set_cookies(&headers).is_empty(), "{suffix}");
        let own = server::router(server.clone()).oneshot(app_login(&code, LOCAL)).await.unwrap();
        assert_eq!(own.status(), StatusCode::OK, "{suffix}: not spent");
    }
    // Nor does a server from before the app's session find it: that one reads `logins` alone.
    let legacy = server.config.state_dir.join("logins");
    assert!(std::fs::read_dir(&legacy).map_or(0, Iterator::count) == 0, "{legacy:?}");

    // The app's own redemption, once.
    let code = app_code(&server, 60);
    let response = server::router(server.clone()).oneshot(app_login(&code, LOCAL)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cookies = set_cookies(response.headers());
    assert_eq!(cookies.len(), 1, "{cookies:?}");
    assert!(cookies[0].starts_with(&format!("{}=", auth::APP_COOKIE)) && cookies[0].contains("HttpOnly"), "{cookies:?}");
    let refused = |(status, headers, body): (StatusCode, HeaderMap, String), what: &str| {
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{what}: {body}");
        assert!(set_cookies(&headers).is_empty(), "{what}");
    };
    refused(call(&server, app_login(&code, LOCAL)).await, "a second time");
    refused(call(&server, app_login(&app_code(&server, -1), LOCAL)).await, "expired");
    refused(call(&server, app_login(&app_code(&server, 60), "192.168.1.20")).await, "another machine");
    let mut unknown = app_login(&app_code(&server, 60), LOCAL);
    unknown.extensions_mut().clear();
    refused(call(&server, unknown).await, "an unknown peer");
    for (name, value) in [("x-forwarded-for", "192.168.1.20"), ("origin", ORIGIN), ("sec-fetch-site", "none")] {
        let mut sent = app_login(&app_code(&server, 60), LOCAL);
        sent.headers_mut().insert(name, value.parse().unwrap());
        refused(call(&server, sent).await, name);
    }
    refused(call(&server, app_login(&auth::issue_login_code(&server.config.state_dir).unwrap(), LOCAL)).await, "a code not issued for the app");
}

/// The app's session opens the calls the app makes and, on every other route, changes nothing.
#[tokio::test]
async fn the_apps_session_opens_the_apps_own_calls_only() {
    let routes = routes_in_the_source();
    let (_scratch, server) = node("walk-app-only");
    let app = cookie_for(&server, Credential::App).await;
    let own = [("GET", "/api/automations"), ("POST", "/api/automations"), ("PATCH", "/api/automations/a1"), ("DELETE", "/api/automations/a1"), ("GET", "/api/monitor/status")];
    for (method, path) in own {
        let (status, _, body) = call(&server, from(request(method, path, app.as_deref()), LOCAL)).await;
        assert_ne!(status, StatusCode::UNAUTHORIZED, "{method} {path}: {body}");
        // The same cookie from another machine, or through a front, is nobody's.
        let (status, _, _) = call(&server, from(request(method, path, app.as_deref()), "192.168.1.20")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path} from another machine");
        let mut proxied = from(request(method, path, app.as_deref()), LOCAL);
        proxied.headers_mut().insert("x-forwarded-for", "192.168.1.20".parse().unwrap());
        assert_eq!(call(&server, proxied).await.0, StatusCode::UNAUTHORIZED, "{method} {path} through a front");
    }
    let more = ["/api/automations/index", "/api/automations/reports", "/api/automations/runs/r1", "/api/automations/a1/run", "/api/admin/status", "/api/auth/session"];
    let mut compared = 0;
    for path in routes.iter().map(|route| concrete(route)).chain(more.map(str::to_string)) {
        for method in ["GET", "POST", "PATCH", "DELETE"] {
            // `x` and `index` are automation ids to an edit, which is the app's own call.
            let edit = matches!(method, "PATCH" | "DELETE") && matches!(path.as_str(), "/api/automations/x" | "/api/automations/index");
            if edit || own.contains(&(method, path.as_str())) {
                continue;
            }
            let (bare, _, _) = call(&server, from(request(method, &path, None), LOCAL)).await;
            let (with_app, _, body) = call(&server, from(request(method, &path, app.as_deref()), LOCAL)).await;
            assert_eq!(with_app, bare, "{method} {path}: the app's session changed the answer: {}", body.chars().take(200).collect::<String>());
            compared += 1;
        }
    }
    assert!(compared > 160, "compared only {compared} requests");
}

/// `[features] scheduled_view` opens the runs and their actions to the app's session on this machine,
/// and nothing beside them; off, missing or unreadable, every one of them stays closed.
#[tokio::test]
async fn the_apps_session_opens_runs_only_with_scheduled_view_on() {
    let (scratch, server) = node("app-runs");
    scheduler(&server);
    let app = cookie_for(&server, Credential::App).await;
    let runs = [
        ("GET", "/api/automations/runs"),
        ("GET", "/api/automations/runs?archived=false"),
        ("GET", "/api/automations/reports?after=0&desktop=1"),
        ("GET", "/api/automations/runs/r1/diff"),
        ("POST", "/api/automations/runs/r1/read"),
        ("POST", "/api/automations/runs/r1/archive"),
        ("POST", "/api/automations/runs/r1/pin"),
        ("POST", "/api/automations/runs/r1/apply"),
        ("POST", "/api/automations/runs/r1/discard"),
        ("POST", "/api/automations/a1/run"),
        ("POST", "/api/automations/owners/other/entries"),
        ("PATCH", "/api/automations/owners/other/entries/a1"),
        ("DELETE", "/api/automations/owners/other/entries/a1"),
        ("POST", "/api/automations/owners/other%20one/entries/a1/run"),
    ];
    // The switch is in the Codex home, where the app reads it; the node's own file does not carry it.
    std::fs::write(scratch.dir.join("config.toml"), "[features]\nscheduled_view = true\n").unwrap();
    std::fs::create_dir_all(&server.config.codex_home).unwrap();
    let config = server.config.codex_home.join("config.toml");
    for off in [None, Some(""), Some("[features]\nscheduled_view = false\n"), Some("[features]\nscheduled_view = \"true\"\n"), Some("[features]\nscheduled_view = 7\n"), Some("[features\nscheduled_view = true\n")] {
        if let Some(text) = off {
            std::fs::write(&config, text).unwrap();
        }
        for (method, path) in runs {
            let (status, _, body) = call(&server, from(request(method, path, app.as_deref()), LOCAL)).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{off:?} {method} {path}: {body}");
        }
    }

    std::fs::write(&config, "[features]\nscheduled_view = true\n").unwrap();
    for (method, path) in runs {
        let (status, _, body) = call(&server, from(request(method, path, app.as_deref()), LOCAL)).await;
        assert_ne!(status, StatusCode::UNAUTHORIZED, "{method} {path}: {body}");
        let (status, _, _) = call(&server, from(request(method, path, app.as_deref()), "192.168.1.20")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path} from another machine");
        let (status, _, _) = call(&server, from(request(method, path, None), LOCAL)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path} without the session");
    }
    for (method, path) in [
        ("GET", "/api/automations/index"),
        ("GET", "/api/automations/runs/r1"),
        ("DELETE", "/api/automations/runs/r1"),
        ("POST", "/api/automations/runs/r1/other"),
        ("POST", "/api/automations/runs/r1/apply/x"),
        ("POST", "/api/automations/runs/r.1/apply"),
        ("POST", "/api/automations/reports/run"),
        ("POST", "/api/automations/owners/run"),
        ("GET", "/api/automations/owners/other/entries"),
        ("POST", "/api/automations/owners/../entries"),
        ("POST", "/api/automations/owners/a%2Fb/entries/a1/run"),
        ("GET", "/api/admin/status"),
        ("GET", "/api/threads"),
    ] {
        let (bare, _, _) = call(&server, from(request(method, path, None), LOCAL)).await;
        let (with_app, _, body) = call(&server, from(request(method, path, app.as_deref()), LOCAL)).await;
        assert_eq!(with_app, bare, "{method} {path}: the app's session changed the answer: {body}");
        assert!(matches!(bare, StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND), "{method} {path}: {bare}");
    }
}

fn scheduler(server: &Server) {
    assert!(server.automations.install(Arc::new(|_, _, _, _| Some((200, serde_json::json!({}))))));
}

fn list(cookie: &str) -> Request<Body> {
    from(request("GET", "/api/automations", Some(cookie)), LOCAL)
}

fn cookie_of(headers: &HeaderMap) -> String {
    set_cookies(headers)[0].split(';').next().unwrap().to_string()
}

async fn status_of(server: &Arc<Server>, request: Request<Body>) -> StatusCode {
    call(server, request).await.0
}

/// With accounts on, missing or wrong files never stand for "no accounts": the app needs a sign-in
/// the accounts service confirms, to the account this server serves.
#[tokio::test]
async fn with_accounts_on_the_app_needs_a_live_sign_in_to_the_served_account() {
    let (scratch, server) = node("app-accounts-on");
    scheduler(&server);
    let refused = async |what: &str| {
        let (status, headers, body) = app_opens(&server).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{what}");
        assert!(set_cookies(&headers).is_empty(), "{what}");
        let body = axum::body::to_bytes(body, 1 << 16).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains(server::APP_OTHER_ACCOUNT), "{what}");
    };
    refused("signed out").await;
    app_signed_in_as(&server, "8");
    refused("another account").await;
    write_auth(&server, "7", "not-a-session");
    refused("an account id with no session").await;
    write_auth(&server, "7", "e30.e30.user-7");
    refused("a token that names no session").await;
    let token = app_signed_in_as(&server, "7");
    scratch.revoked.lock().unwrap().push(token);
    refused("a token the accounts service no longer takes").await;
    // A token of account 8 under the name of account 7.
    let token = app_signed_in_as(&server, "8");
    write_auth(&server, "7", &token);
    refused("another account's token").await;
    // The same account and token, of a home that is signed in to another primary, to one of the same
    // id with another authority, or that has no record of its primary.
    let token = app_signed_in_as(&server, "7");
    let home = &server.config.codex_home;
    let own = own_primary::authority(&scratch.dir);
    own_primary::sign_in_to(home, (own_primary::OTHER, &own), "7", &token);
    refused("another primary's sign-in").await;
    own_primary::sign_in_to(home, (own_primary::OWN, &"ab".repeat(32)), "7", &token);
    refused("a sign-in under another authority").await;
    write_auth(&server, "7", &token);
    std::fs::remove_file(home.join("primary.json")).unwrap();
    refused("no record of the primary").await;

    // A home that names no account at all, with accounts on by default or by a broken file.
    let served = server.config.state_dir.join(server::SERVED_ACCOUNT);
    std::fs::write(&served, "{}").unwrap();
    refused("a served account nobody can read").await;
    std::fs::remove_file(&served).unwrap();
    std::fs::remove_file(server.config.codex_home.join("auth.json")).unwrap();
    refused("no files").await;
    std::fs::write(scratch.dir.join("config.toml"), "[accounts\nenabled = false").unwrap();
    refused("a configuration nobody can read").await;
    // Accounts off, said by the configuration.
    std::fs::write(scratch.dir.join("config.toml"), "[accounts]\nenabled = false\n").unwrap();
    let (status, headers, _held) = app_opens(&server).await;
    assert_eq!(status, StatusCode::OK, "accounts off");
    let cookie = cookie_of(&headers);
    assert_eq!(status_of(&server, list(&cookie)).await, StatusCode::OK, "accounts off");
    // And on again: the session of no account is nobody's.
    std::fs::remove_file(scratch.dir.join("config.toml")).unwrap();
    assert_eq!(status_of(&server, list(&cookie)).await, StatusCode::UNAUTHORIZED, "accounts on again");
}

/// An accounts service that is not there confirms nobody; its "off" address is a back end that did
/// not start, not a node without accounts.
#[tokio::test]
async fn an_accounts_service_out_of_reach_signs_no_app_in() {
    for (tag, addr) in [("app-off-addr", ragon_web_server::web_login::ACCOUNTS_OFF), ("app-unreachable", "127.0.0.1:9")] {
        let (_scratch, server) = node_with(tag, 3100, |config| config.accounts_addr = addr.to_string());
        app_signed_in_as(&server, "7");
        // With no scheduler here the app keeps its own list, and is told only that.
        assert_eq!(app_opens(&server).await.0, StatusCode::SERVICE_UNAVAILABLE, "{tag}");
        scheduler(&server);
        assert_eq!(app_opens(&server).await.0, StatusCode::FORBIDDEN, "{tag}");
    }
}

/// A session is one sign-in's: a sign-out, a new sign-in or a change of account ends it for good.
#[tokio::test]
async fn the_apps_session_ends_with_its_sign_in_and_never_comes_back() {
    let (_scratch, server) = node("app-sign-in");
    scheduler(&server);
    let auth_json = server.config.codex_home.join("auth.json");
    // Signed out and in again with no call in between, on a home with and without a pinned account.
    for pinned in [true, false] {
        if !pinned {
            std::fs::remove_file(server.config.state_dir.join(server::SERVED_ACCOUNT)).unwrap();
        }
        app_signed_in_as(&server, "7");
        let (_, headers, _held) = app_opens(&server).await;
        let cookie = cookie_of(&headers);
        assert_eq!(status_of(&server, list(&cookie)).await, StatusCode::OK);
        std::fs::remove_file(&auth_json).unwrap();
        app_signed_in_as(&server, "7");
        assert_eq!(status_of(&server, list(&cookie)).await, StatusCode::UNAUTHORIZED, "a new sign-in (pinned: {pinned})");

        // To another account and back to the very same sign-in: a call in between ended it.
        let first = std::fs::read(&auth_json).unwrap();
        let (_, headers, _held) = app_opens(&server).await;
        let cookie = cookie_of(&headers);
        assert_eq!(status_of(&server, list(&cookie)).await, StatusCode::OK);
        app_signed_in_as(&server, "8");
        assert_eq!(status_of(&server, list(&cookie)).await, StatusCode::UNAUTHORIZED, "another account (pinned: {pinned})");
        std::fs::write(&auth_json, first).unwrap();
        assert_eq!(status_of(&server, list(&cookie)).await, StatusCode::UNAUTHORIZED, "switched back (pinned: {pinned})");
    }
}

/// A real connection, as the app holds one: its sign-in's answer up to the first line of the body.
async fn app_connects(server: &Arc<Server>, port: u16) -> (tokio::net::TcpStream, String) {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let code = app_code(server, 60);
    let head = format!("GET /login?code={code} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{}: 1\r\nConnection: close\r\n\r\n", auth::APP_HEADER);
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut seen = String::new();
    let mut buffer = [0u8; 2048];
    while !seen.contains("signed_in") {
        let read = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut buffer)).await.expect("an answer").unwrap();
        assert_ne!(read, 0, "{seen}");
        seen.push_str(&String::from_utf8_lossy(&buffer[..read]));
    }
    let line = seen.lines().find(|line| line.to_ascii_lowercase().starts_with("set-cookie:")).unwrap();
    let cookie = line.split_once(':').unwrap().1.split(';').next().unwrap().trim().to_string();
    (stream, cookie)
}

/// Over a real socket: the session ends with the connection it was given on, an app killed at once
/// included; the open connection notices a change of account by itself; and it never holds up a stop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_apps_session_lasts_as_long_as_its_connection() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (_scratch, server) = node_with("app-socket", port, |_| {});
    scheduler(&server);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));
    let list = |cookie: &str| {
        let request = Request::builder().uri("/api/automations").header(header::HOST, format!("127.0.0.1:{port}")).header(header::COOKIE, cookie);
        from(request.body(Body::empty()).unwrap(), LOCAL)
    };
    app_signed_in_as(&server, "7");
    let (stream, cookie) = app_connects(&server, port).await;
    // Alive past several looks at the sign-in.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(status_of(&server, list(&cookie)).await, StatusCode::OK);
    drop(stream);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(status_of(&server, list(&cookie)).await, StatusCode::UNAUTHORIZED, "the app is gone");

    // Away and back to the same sign-in, with no call in between: the server closed the connection.
    let first = std::fs::read(server.config.codex_home.join("auth.json")).unwrap();
    let (mut stream, cookie) = app_connects(&server, port).await;
    app_signed_in_as(&server, "8");
    let mut rest = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut rest)).await.expect("the server ends it").unwrap();
    std::fs::write(server.config.codex_home.join("auth.json"), first).unwrap();
    assert_eq!(status_of(&server, list(&cookie)).await, StatusCode::UNAUTHORIZED, "switched away and back");

    let (_stream, _) = app_connects(&server, port).await;
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), serving).await.expect("an open app does not hold up a stop").unwrap().unwrap();
}
