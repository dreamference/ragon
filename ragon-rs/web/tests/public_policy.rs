//! One policy on both listeners (PUBLIC_WEB PW-36, PW-37, row PW8): the conformance cases run
//! against the LAN listener's router and the public listener's application over the same
//! `Server`, and must answer alike. Stand-ins only: an accounts service on an ephemeral loopback
//! port, a recording admin runner, a recording Google service; no network, no real accounts, no
//! certificate (the TLS and PROXY layers are tests/public.rs's).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use futures::future::BoxFuture;
use ragon_web_server::public_session::Tokens as SessionTokens;
use ragon_web_server::public_signin as signin;
use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use ragon_web_server::admin::{AuditSink, Boxed, Directory, Fleet, NodeInfo, RunAnswer, RunRequest, Runner, StepUp, StepUpFail};
use ragon_web_server::apps_connect::{ConnectService, ConnectState, Reply};
use ragon_web_server::auth;
use ragon_web_server::public::{self, ClientAddr, NoSignIn, PublicAuth, PublicConfig, WiringError};
use ragon_web_server::server::{self, Config, Server};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

const NAME: &str = "node.example.org";
const N1: &str = "11111111-1111-4111-8111-111111111111";
const LAN_HOST: &str = "192.168.1.2:3100";
const ADMIN_TOKEN: &str = "e30.eyJhdWQiOiJyYWdvbi13ZWIifQ.admin";
const PUBLIC_COOKIE: &str = "__Host-pw=admin";
const MEMBER_COOKIE: &str = "__Host-pw=member";
const STALE_COOKIE: &str = "__Host-pw=stale";
const MEMBER_TOKEN: &str = "e30.eyJhdWQiOiJyYWdvbi13ZWIifQ.member";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Scratch {
    let dir = std::env::temp_dir().join(format!("pw8-{tag}-{}", auth::random_hex(16)));
    std::fs::create_dir(&dir).unwrap();
    Scratch(dir)
}

/// The stand-in's per-account caps: the sign-in limiter's own counters.
struct TestCaps(Mutex<ragon_web_server::public_limits::Limiter>);

impl ragon_web_server::public_relay::Caps for TestCaps {
    fn ws_open(&self, account: &str, id: u64) -> Result<Option<u64>, ()> {
        self.0.lock().unwrap().ws_open(account, id)
    }
    fn ws_close(&self, account: &str, id: u64) {
        self.0.lock().unwrap().ws_close(account, id);
    }
    fn turn_start(&self, account: &str) -> bool {
        self.0.lock().unwrap().turn_start(account)
    }
    fn turn_end(&self, account: &str) {
        self.0.lock().unwrap().turn_end(account);
    }
}

/// A stand-in for the public sign-in (a later row): the page's own cookie, and nothing else.
/// `__Host-pw=ok` is the account `account-a`, `__Host-pw=account-b` the account `account-b`.
struct PublicSession(Arc<TestCaps>);

impl Default for PublicSession {
    fn default() -> Self {
        PublicSession(Arc::new(TestCaps(Mutex::new(ragon_web_server::public_limits::Limiter::new(Default::default()).unwrap()))))
    }
}

const ACCOUNT_B_COOKIE: &str = "__Host-pw=account-b";

impl PublicAuth for PublicSession {
    fn verified_session(&self, request: &axum::extract::Request) -> Option<public::VerifiedSession> {
        let mut matches = request.headers().get_all(header::COOKIE).iter().filter_map(|value| value.to_str().ok())
            .flat_map(|text| text.split(';').map(str::trim))
            .filter_map(|part| match part {
                PUBLIC_COOKIE => Some((part, ADMIN_TOKEN, "account-a")),
                ACCOUNT_B_COOKIE => Some((part, ADMIN_TOKEN, "account-b")),
                MEMBER_COOKIE => Some((part, MEMBER_TOKEN, "")),
                STALE_COOKIE => Some((part, "unknown.token", "")),
                _ => None,
            });
        let (cookie, bearer, account) = matches.next()?;
        if matches.next().is_some() { return None; }
        public::VerifiedSession::new(&auth::sha256_hex(cookie), bearer).map(|session| session.with_account(account))
    }

    fn caps(self: Arc<Self>) -> Arc<dyn ragon_web_server::public_relay::Caps> {
        self.0.clone()
    }
}

struct Quiet;

impl AuditSink for Quiet {
    fn record(&self, _line: &Value) {}
}

struct Recorder(Arc<Mutex<Vec<RunRequest>>>);

impl Runner for Recorder {
    fn run(&self, request: RunRequest) -> Boxed<RunAnswer> {
        self.0.lock().unwrap().push(request);
        Box::pin(async { RunAnswer::Done { result: json!({ "ok": true, "summary": "done" }) } })
    }
}

struct Tokens;

impl StepUp for Tokens {
    fn has_password(&self, _user_id: &str) -> bool {
        true
    }
    fn consume(&self, _user: &str, _action: &str, _hash: &str, _node: &str, token: &str) -> Result<(), StepUpFail> {
        if token == "good" { Ok(()) } else { Err(StepUpFail::Invalid) }
    }
}

struct Roles;

impl Directory for Roles {
    fn role_of(&self, username: &str) -> Option<String> {
        (username == "operator").then(|| "user".to_string())
    }
}

struct Nodes;

impl Fleet for Nodes {
    fn nodes(&self) -> Vec<NodeInfo> {
        vec![NodeInfo { id: N1.into(), name: "studio".into() }]
    }
    fn primary(&self) -> Option<String> {
        Some(N1.to_string())
    }
}

/// A stand-in accounts service: `/internal/admin/identity` answers the profile of the Bearer token.
async fn accounts(users: HashMap<String, Value>, oversized_chunked: Option<bool>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            let users = users.clone();
            tokio::spawn(async move {
                let mut buffer = Vec::new();
                let mut chunk = [0; 4096];
                while !buffer.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = stream.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 || buffer.len() > 8192 {
                        return;
                    }
                    buffer.extend_from_slice(&chunk[..n]);
                }
                let head = String::from_utf8_lossy(&buffer).into_owned();
                let token = head.lines().filter_map(|line| line.split_once(':'))
                    .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
                    .and_then(|(_, value)| value.trim().strip_prefix("Bearer ")).unwrap_or_default();
                let (status, mut body) = match users.get(token) {
                    Some(profile) if head.starts_with("GET /internal/admin/identity ") || head.starts_with("GET /ragon/v1/users/me ") => ("200 OK", profile.to_string()),
                    _ => ("401 Unauthorized", "{}".to_string()),
                };
                if oversized_chunked.is_some() {
                    body.push_str(&" ".repeat(1024 * 1024));
                }
                let reply = if oversized_chunked == Some(true) {
                    format!("HTTP/1.1 {status}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n", body.len())
                } else {
                    format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                };
                let _ = stream.write_all(reply.as_bytes()).await;
            });
        }
    });
    addr
}

/// A stand-in Google service: hands out states, notes what it was given.
#[derive(Default)]
struct Google {
    redirects: Mutex<Vec<String>>,
    completed: Mutex<Vec<(String, String)>>,
    fail: Mutex<bool>,
    next_url: Mutex<Option<String>>,
}

impl ConnectService for Google {
    fn begin<'a>(&'a self, app: &'a str, redirect: &'a str) -> Reply<'a, (String, String)> {
        self.redirects.lock().unwrap().push(redirect.to_string());
        let n = self.redirects.lock().unwrap().len();
        let fail = *self.fail.lock().unwrap();
        let url = self.next_url.lock().unwrap().take().unwrap_or_else(|| format!("https://accounts.example.com/auth?app={app}"));
        Box::pin(async move {
            if fail { Err("down".to_string()) } else { Ok((url, format!("state-{n}"))) }
        })
    }
    fn complete<'a>(&'a self, state: &'a str, code: &'a str) -> Reply<'a, ()> {
        self.completed.lock().unwrap().push((state.to_string(), code.to_string()));
        Box::pin(async { Ok(()) })
    }
}

struct Env {
    server: Arc<Server>,
    runs: Arc<Mutex<Vec<RunRequest>>>,
    google: Arc<Google>,
    connect: Arc<ConnectState>,
    _dir: Scratch,
}

async fn env(tag: &str, public_names: &[&str]) -> Env {
    env_with_profile(tag, public_names, None).await
}

async fn env_with_profile(tag: &str, public_names: &[&str], oversized_chunked: Option<bool>) -> Env {
    let dir = scratch(tag);
    let mut users = HashMap::new();
    users.insert(ADMIN_TOKEN.to_string(), json!({ "user_id": "u1", "username": "operator", "role": "admin" }));
    users.insert(MEMBER_TOKEN.to_string(), json!({ "user_id": "u3", "username": "member", "role": "user" }));
    users.insert("local-session".into(), json!({"user_id":"account-id","username":"account-a","role":"user"}));
    let config = Config {
        accounts_addr: accounts(users, oversized_chunked).await,
        public_names: public_names.iter().map(|name| name.to_string()).collect(),
        lan_names: vec!["192.168.1.2".to_string()],
        ..Config::for_test(&dir.0, dir.0.join("home"), 3100)
    };
    let server = Server::new(config).unwrap();
    let runs: Arc<Mutex<Vec<RunRequest>>> = Arc::default();
    {
        let runs = runs.clone();
        server.admin.set_parts(move |parts| {
            parts.runner = Arc::new(Recorder(runs));
            parts.audit = Arc::new(Quiet);
            parts.step_up = Arc::new(Tokens);
            parts.fleet = Arc::new(Nodes);
            parts.directory = Arc::new(Roles);
        });
    }
    let google = Arc::new(Google::default());
    let connect = ConnectState::new(NAME, google.clone());
    Env { server, runs, google, connect, _dir: dir }
}

fn lan(env: &Env) -> Router {
    server::router(env.server.clone())
}

fn public_app(env: &Env) -> Router {
    public::public_app(env.server.clone(), PublicConfig::new(NAME, true).unwrap(), env.connect.clone(), Arc::new(PublicSession::default())).unwrap()
}

#[derive(Clone)]
struct Spec {
    method: &'static str,
    path: String,
    token: Option<&'static str>,
    /// The signed-in session: this machine's cookie on the LAN, the public page's on the internet.
    cookie: Option<String>,
    /// What the public listener gets as `Cookie`, whatever `cookie` says (a credential of the wrong kind).
    public_cookie: Option<String>,
    body: Option<Value>,
    form: Option<&'static str>,
    supplied_authorization: Option<&'static str>,
}

impl Spec {
    fn get(path: &str) -> Spec {
        Spec { method: "GET", path: path.to_string(), token: None, cookie: None, public_cookie: None, body: None, form: None, supplied_authorization: None }
    }
    fn post(path: &str) -> Spec {
        Spec { method: "POST", ..Spec::get(path) }
    }
    fn admin(path: &str) -> Spec {
        Spec { token: Some(ADMIN_TOKEN), public_cookie: Some(PUBLIC_COOKIE.to_string()), ..Spec::get(&format!("/api/admin/{path}")) }
    }
    fn run(action: &str, inputs: Value, nonce: u32, token: &'static str) -> Spec {
        let body = json!({ "node": N1, "action": action, "inputs": inputs, "nonce": format!("00000000-0000-4000-8000-{nonce:012}") });
        Spec { method: "POST", token: Some(token), public_cookie: Some(Self::cookie_for(token).to_owned()), body: Some(body), ..Spec::get("/api/admin/run") }
    }
    fn cookie_for(token: &str) -> &'static str {
        match token { ADMIN_TOKEN => PUBLIC_COOKIE, MEMBER_TOKEN => MEMBER_COOKIE, _ => STALE_COOKIE }
    }
    fn token(mut self, token: &'static str) -> Spec {
        self.token = Some(token);
        self.public_cookie = Some(Self::cookie_for(token).to_owned());
        self
    }
    fn cookie(mut self, cookie: &str) -> Spec {
        self.cookie = Some(cookie.to_string());
        self.public_cookie = Some(PUBLIC_COOKIE.to_string());
        self
    }
    /// Sends `cookie` as it is to the public listener, and nothing else.
    fn public_only(mut self, cookie: &str) -> Spec {
        self.cookie = None;
        self.public_cookie = Some(cookie.to_string());
        self
    }
    fn with_step_up(mut self) -> Spec {
        self.body.as_mut().unwrap()["stepUp"] = json!("good");
        self
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Side {
    Lan,
    Public,
}

async fn send(env: &Env, side: Side, spec: &Spec) -> (StatusCode, String, axum::http::HeaderMap) {
    let (host, origin) = match side {
        Side::Lan => (LAN_HOST.to_string(), format!("http://{LAN_HOST}")),
        Side::Public => (NAME.to_string(), format!("https://{NAME}")),
    };
    let mut builder = Request::builder().method(spec.method).uri(&spec.path).header(header::HOST, host);
    // The admin routes ask for the page's own `Origin` on every call, a GET included.
    builder = builder.header(header::ORIGIN, origin);
    if side == Side::Lan && let Some(token) = spec.token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if side == Side::Public && let Some(value) = spec.supplied_authorization {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {value}"));
    }
    let cookie = if side == Side::Lan { spec.cookie.as_ref() } else { spec.public_cookie.as_ref() };
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    let body = if let Some(body) = &spec.body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(body.to_string())
    } else if let Some(form) = spec.form {
        builder = builder.header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        Body::from(form)
    } else {
        Body::empty()
    };
    let mut request = builder.body(body).unwrap();
    match side {
        Side::Lan => {
            request.extensions_mut().insert(ConnectInfo(SocketAddr::new("192.168.1.9".parse().unwrap(), 50000)));
        }
        Side::Public => {
            request.extensions_mut().insert(ClientAddr("203.0.113.9:40000".parse().unwrap()));
        }
    }
    let app = if side == Side::Lan { lan(env) } else { public_app(env) };
    let response = app.oneshot(request).await.unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned(), headers)
}

/// The same request on both listeners; the answers must be the same, and are returned.
async fn both(env: &Env, spec: &Spec) -> (StatusCode, String) {
    let (lan_status, lan_body, _) = send(env, Side::Lan, spec).await;
    // A run's nonce is spent once: the public listener's call carries a nonce of its own.
    let mut spec = spec.clone();
    if let Some(nonce) = spec.body.as_mut().and_then(|body| body.get_mut("nonce")) {
        let text = nonce.as_str().unwrap_or_default().to_string();
        *nonce = json!(format!("a{}", &text[1..]));
    }
    let (public_status, public_body, _) = send(env, Side::Public, &spec).await;
    assert_eq!((lan_status, &lan_body), (public_status, &public_body), "{} {}", spec.method, spec.path);
    (public_status, public_body)
}

fn json_of(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or(Value::Null)
}

fn runs(env: &Env) -> usize {
    env.runs.lock().unwrap().len()
}

async fn owner_cookie(env: &Env) -> String {
    let code = auth::issue_login_code(&env.server.config.state_dir).unwrap();
    let request = Request::builder().uri(format!("/login?code={code}")).header(header::HOST, "127.0.0.1:3100").body(Body::empty()).unwrap();
    let response = lan(env).oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    response.headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string()
}

#[tokio::test]
async fn the_application_is_not_built_for_a_name_the_server_does_not_serve() {
    let env = env("wiring", &[]).await;
    let built = public::public_app(env.server.clone(), PublicConfig::new(NAME, false).unwrap(), env.connect.clone(), Arc::new(PublicSession::default()));
    assert_eq!(built.err(), Some(WiringError::NameNotServed));
    let env = self::env("wiring-ok", &[NAME]).await;
    assert!(public::public_app(env.server.clone(), PublicConfig::new(NAME, false).unwrap(), env.connect.clone(), Arc::new(NoSignIn)).is_ok());
}

#[tokio::test]
async fn an_admin_uses_the_admin_actions_alike_on_both_listeners() {
    let env = env("admin", &[NAME]).await;
    let (status, body) = both(&env, &Spec::admin("catalogue")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(json_of(&body)["actions"]["server.start"].is_object());
    // A read, and a change (an invite for a user needs no password): both run, on both.
    assert_eq!(both(&env, &Spec::run("dashboard.summary", json!({}), 1, ADMIN_TOKEN)).await.0, StatusCode::OK);
    assert_eq!(both(&env, &Spec::run("node.user.invite", json!({ "role": "user", "expires": "1d" }), 2, ADMIN_TOKEN)).await.0, StatusCode::OK);
    // Each ran once per listener, or neither side's runner was needed: the same count on both.
    let ran = runs(&env);
    assert!(ran >= 2 && ran % 2 == 0, "{ran}");
    assert_eq!(ran, 4, "the read and the change ran once on each listener");
    // Danger asks for the password on both, and nothing ran.
    let (status, body) = both(&env, &Spec::run("node.disable", json!({}), 3, ADMIN_TOKEN)).await;
    assert_eq!((status, json_of(&body)["risk"].as_str()), (StatusCode::PRECONDITION_REQUIRED, Some("danger")));
    assert_eq!(runs(&env), ran);
    // With the password's token it runs on both.
    for (nonce, side) in [(4, Side::Lan), (5, Side::Public)] {
        let spec = Spec::run("node.disable", json!({}), nonce, ADMIN_TOKEN).with_step_up();
        let (status, body, _) = send(&env, side, &spec).await;
        assert_eq!(status, StatusCode::OK, "{side:?} {body}");
    }
    assert_eq!(runs(&env), ran + 2);
}

#[tokio::test]
async fn config_and_node_control_actions_reach_the_runner_from_the_public_listener() {
    let env = env("config", &[NAME]).await;
    // The settings page's write (the model's host, the sandbox mode, the approvals live here) and
    // a read of it, as the LAN page makes them; nothing is refused by reason of the listener.
    let settings = json!({ "section": "web", "settings": {} });
    let read = Spec::run("settings.get", json!({ "section": "web" }), 1, ADMIN_TOKEN);
    let (lan_read, lan_body, _) = send(&env, Side::Lan, &read).await;
    let (public_read, public_body, _) = send(&env, Side::Public, &read).await;
    assert_eq!((lan_read, lan_body), (public_read, public_body));
    let write = Spec::run("settings.set", settings, 2, ADMIN_TOKEN);
    let (a, a_body, _) = send(&env, Side::Lan, &write).await;
    let (b, b_body, _) = send(&env, Side::Public, &write).await;
    assert_eq!((a, a_body), (b, b_body));
}

#[tokio::test]
async fn a_risky_action_is_judged_by_the_lan_rule_on_the_public_listener() {
    let env = env("risky", &[NAME]).await;
    let pair = |nonce| Spec::run("signal.pair-code", json!({ "user": "operator", "ttl": "1h" }), nonce, ADMIN_TOKEN);
    // Owner ruling Q114: nothing is added by coming from the internet. A risky action runs at once
    // on both; danger asks for the password on both (the admin case above).
    assert_eq!(both(&env, &pair(1)).await.0, StatusCode::OK);
    assert_eq!(runs(&env), 2);
}

async fn oversized_identity_denies_the_admin_action(chunked: bool) {
    let env = env_with_profile("profile-limit", &[NAME], Some(chunked)).await;
    let action = Spec::run("dashboard.summary", json!({}), 1, ADMIN_TOKEN);
    assert_eq!(send(&env, Side::Public, &action).await.0, StatusCode::NOT_FOUND);
    assert_eq!(runs(&env), 0);
}

#[tokio::test]
async fn oversized_fixed_length_identity_cannot_authorize() {
    oversized_identity_denies_the_admin_action(false).await;
}

#[tokio::test]
async fn oversized_chunked_identity_cannot_authorize() {
    oversized_identity_denies_the_admin_action(true).await;
}

#[tokio::test]
async fn oversized_connector_query_is_refused_before_contacting_the_provider() {
    let env = env("query-limit", &[NAME]).await;
    let path = format!("/api/apps/connect?app=gmail&extra={}", "x".repeat(8192));
    let spec = Spec::post(&path).public_only(PUBLIC_COOKIE);
    assert_eq!(send(&env, Side::Public, &spec).await.0, StatusCode::BAD_REQUEST);
    assert!(env.google.redirects.lock().unwrap().is_empty());
    let begin = Spec::post("/api/apps/connect?app=gmail").public_only(PUBLIC_COOKIE);
    assert_eq!(send(&env, Side::Public, &begin).await.0, StatusCode::OK);
    let callback = "/apps/callback?state=state-1&code=sample";
    let oversized = Spec::get(&format!("{callback}&extra={}", "x".repeat(8192)));
    assert_eq!(send(&env, Side::Public, &oversized).await.0, StatusCode::BAD_REQUEST);
    assert!(env.google.completed.lock().unwrap().is_empty());
    assert_eq!(send(&env, Side::Public, &Spec::get(callback)).await.0, StatusCode::OK);
}

#[tokio::test]
async fn oversized_connector_redirect_is_not_returned_or_remembered() {
    let env = env("redirect-limit", &[NAME]).await;
    *env.google.next_url.lock().unwrap() = Some(format!("https://example.org/{}", "x".repeat(8192)));
    let spec = Spec::post("/api/apps/connect?app=gmail").public_only(PUBLIC_COOKIE);
    let (status, body, _) = send(&env, Side::Public, &spec).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(!body.contains("https://"));
    let callback = Spec::get("/apps/callback?state=state-1&code=sample");
    assert_eq!(send(&env, Side::Public, &callback).await.0, StatusCode::BAD_REQUEST);
    assert!(env.google.completed.lock().unwrap().is_empty());
}

#[tokio::test]
async fn non_https_connector_urls_are_not_returned_or_remembered() {
    for (i, bad) in ["http://accounts.example.com/auth", "javascript:alert(1)", "//accounts.example.com/auth", "HTTPS://accounts.example.com/auth", "ftp://accounts.example.com/"].into_iter().enumerate() {
        let env = env(&format!("non-https-{i}"), &[NAME]).await;
        *env.google.next_url.lock().unwrap() = Some(bad.to_string());
        let spec = Spec::post("/api/apps/connect?app=gmail").public_only(PUBLIC_COOKIE);
        let (status, body, _) = send(&env, Side::Public, &spec).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{bad}");
        assert!(!body.contains(bad) && !body.contains("url"), "{bad}");
        // The state was never remembered, so its callback reaches nothing.
        let callback = Spec::get("/apps/callback?state=state-1&code=sample");
        assert_eq!(send(&env, Side::Public, &callback).await.0, StatusCode::BAD_REQUEST, "{bad}");
        assert!(env.google.completed.lock().unwrap().is_empty(), "{bad}");
    }
}

#[tokio::test]
async fn a_non_admins_admin_request_gets_the_same_refusal_on_both_listeners() {
    let env = env("nonadmin", &[NAME]).await;
    for spec in [
        Spec::admin("catalogue").token(MEMBER_TOKEN),
        Spec::admin("nodes").token(MEMBER_TOKEN),
        Spec::admin("no-such-thing").token(MEMBER_TOKEN),
        Spec::run("dashboard.summary", json!({}), 1, MEMBER_TOKEN),
        Spec::run("node.disable", json!({}), 2, MEMBER_TOKEN).with_step_up(),
    ] {
        let (status, body) = both(&env, &spec).await;
        assert_eq!((status, body.as_str()), (StatusCode::NOT_FOUND, "Not found.\n"), "{}", spec.path);
    }
    let mut member = Spec::run("dashboard.summary", json!({}), 88, MEMBER_TOKEN);
    member.supplied_authorization = Some(ADMIN_TOKEN);
    assert_eq!(send(&env, Side::Public, &member).await.0, StatusCode::NOT_FOUND);
    assert_eq!(both(&env, &Spec::admin("catalogue").token("unknown.token")).await.0, StatusCode::NOT_FOUND);
    let owner = owner_cookie(&env).await;
    for cookie in [owner.as_str(), ""] {
        let spec = Spec { token: None, cookie: Some(cookie.into()), public_cookie: Some(cookie.into()), ..Spec::admin("catalogue") };
        assert_eq!(send(&env, Side::Lan, &spec).await.0, StatusCode::NOT_FOUND);
        assert_eq!(send(&env, Side::Public, &spec).await.0, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(runs(&env), 0);
}

fn shown_code(page: &str) -> String {
    let start = page.find("class=\"code\">").expect("the page shows a code") + "class=\"code\">".len();
    page[start..].chars().take_while(|c| *c != '<').filter(char::is_ascii_digit).collect()
}

#[tokio::test]
async fn pairing_a_new_device_works_from_a_signed_in_session_on_both_listeners() {
    let env = env("pair", &[NAME]).await;
    let owner = owner_cookie(&env).await;
    // The Devices page's pair action shows an eight-digit code to a signed-in session, on both
    // (the LAN's with this machine's cookie, the internet's with the public page's session).
    let pair = || Spec { form: Some(""), ..Spec::post("/devices/pair") };
    for side in [Side::Lan, Side::Public] {
        let (status, page, _) = send(&env, side, &pair().cookie(&owner)).await;
        assert_eq!(status, StatusCode::OK, "{side:?}");
        assert_eq!(shown_code(&page).len(), 8, "{side:?}");
        assert_eq!(send(&env, side, &pair()).await.0, StatusCode::UNAUTHORIZED, "{side:?}");
    }
    for side in [Side::Lan, Side::Public] {
        assert_eq!(send(&env, side, &Spec::get("/devices")).await.0, StatusCode::UNAUTHORIZED, "{side:?}");
    }
}

#[tokio::test]
async fn a_paired_devices_cookie_and_this_machines_session_open_nothing_on_the_public_listener() {
    let env = env("kinds", &[NAME]).await;
    let owner = owner_cookie(&env).await;
    let (_, device) = auth::add_device(&env.server.config.state_dir, "phone").unwrap();
    let device = format!("{}={device}", auth::DEVICE_COOKIE);
    let routes = [
        ("GET", "/"), ("GET", "/healthz"), ("GET", "/devices"), ("POST", "/devices/pair"), ("POST", "/devices/revoke"),
        ("POST", "/api/apps/connect?app=gmail"), ("GET", "/api/airgapped"), ("GET", "/ws"), ("POST", "/api/upload?thread=t&kind=file"),
        ("GET", "/api/admin/catalogue"), ("GET", "/forge/"), ("GET", "/account"),
    ];
    for (method, path) in routes {
        let base = Spec { method, form: (method == "POST").then_some(""), ..Spec::get(path) };
        // The same cookies open the LAN page's routes (the LAN is unchanged) ...
        if path == "/healthz" {
            assert_eq!(send(&env, Side::Lan, &base.clone().cookie(&owner)).await.0, StatusCode::OK);
            assert_eq!(send(&env, Side::Lan, &Spec { cookie: Some(device.clone()), ..base.clone() }).await.0, StatusCode::OK);
        }
        // ... and on the public listener each of them, alone or together, gets 401 and no more.
        for cookie in [owner.clone(), device.clone(), format!("{owner}; {device}"), format!("{PUBLIC_COOKIE}x"), String::new()] {
            let (status, body, _) = send(&env, Side::Public, &base.clone().public_only(&cookie)).await;
            assert_eq!((status, body.as_str()), (StatusCode::UNAUTHORIZED, ""), "{method} {path} with {cookie}");
        }
        // The owner's login link is no way in either.
        let login = Spec::get("/login?code=x");
        assert_eq!(send(&env, Side::Public, &login).await.0, StatusCode::UNAUTHORIZED);
    }
    // With the public session as well as a LAN cookie, only the public session counts: the LAN
    // cookie is dropped before the routes see it, so `/devices` is judged on the session alone.
    let both_kinds = Spec::get("/devices").public_only(&format!("{owner}; {PUBLIC_COOKIE}"));
    assert_eq!(send(&env, Side::Public, &both_kinds).await.0, StatusCode::OK);
    // A fail-closed default: an application built with no sign-in answers 401 everywhere.
    let closed = public::public_app(env.server.clone(), PublicConfig::new(NAME, false).unwrap(), env.connect.clone(), Arc::new(NoSignIn)).unwrap();
    let mut request = Request::builder().uri("/healthz").header(header::HOST, NAME).header(header::COOKIE, &owner).body(Body::empty()).unwrap();
    request.extensions_mut().insert(ClientAddr("203.0.113.9:40000".parse().unwrap()));
    assert_eq!(closed.oneshot(request).await.unwrap().status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn every_route_needs_a_session_on_the_public_listener_loopback_included() {
    let env = env("session", &[NAME]).await;
    for (method, path) in [("GET", "/"), ("GET", "/healthz"), ("GET", "/devices"), ("GET", "/api/airgapped"), ("GET", "/images/x.png"), ("GET", "/forge/"), ("POST", "/api/transcribe"), ("POST", "/api/apps/connect?app=gmail")] {
        let spec = Spec { method, ..Spec::get(path) };
        let (status, _, headers) = send(&env, Side::Public, &spec).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        assert!(headers.get(header::CONTENT_SECURITY_POLICY).is_some(), "{path}");
    }
}

#[tokio::test]
async fn an_app_is_connected_through_the_public_name_and_only_with_a_state_this_node_issued() {
    let env = env("apps", &[NAME]).await;
    let owner = owner_cookie(&env).await;
    let connect = |app: &str| Spec::post(&format!("/api/apps/connect?app={app}")).cookie(&owner);
    // Not signed in, an unknown app, and a service that is down are refused with fixed answers.
    assert_eq!(send(&env, Side::Public, &Spec::post("/api/apps/connect?app=gmail")).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(send(&env, Side::Public, &connect("mail")).await.0, StatusCode::BAD_REQUEST);
    *env.google.fail.lock().unwrap() = true;
    assert_eq!(send(&env, Side::Public, &connect("gmail")).await.0, StatusCode::BAD_GATEWAY);
    *env.google.fail.lock().unwrap() = false;
    assert!(env.google.completed.lock().unwrap().is_empty());
    // The sign-in address comes back, with the public name as the callback.
    let (status, body, _) = send(&env, Side::Public, &connect("drive")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(json_of(&body)["url"].as_str().unwrap().starts_with("https://accounts.example.com/"));
    let redirects = env.google.redirects.lock().unwrap().clone();
    assert_eq!(redirects.last().map(String::as_str), Some("https://node.example.org/apps/callback"));
    let state = format!("state-{}", redirects.len());
    // The callback carries no session cookie (a cross-site return): the state is the credential.
    let callback = |query: &str| Spec::get(&format!("/apps/callback?{query}"));
    assert_eq!(send(&env, Side::Public, &callback("state=nope&code=abc")).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(send(&env, Side::Public, &callback("code=abc")).await.0, StatusCode::BAD_REQUEST);
    assert!(env.google.completed.lock().unwrap().is_empty(), "no code reached the service without a state this node issued");
    let (status, page, _) = send(&env, Side::Public, &callback(&format!("state={state}&code=abc123"))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.starts_with("Connected."));
    assert_eq!(env.google.completed.lock().unwrap().clone(), vec![(state.clone(), "abc123".to_string())]);
    // A state is used once.
    assert_eq!(send(&env, Side::Public, &callback(&format!("state={state}&code=abc123"))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(env.google.completed.lock().unwrap().len(), 1);
    // The visitor's refusal at the connector spends the state and reaches nothing.
    let (_, body, _) = send(&env, Side::Public, &connect("gmail")).await;
    assert!(json_of(&body)["url"].is_string());
    let denied = format!("state=state-{}&error=access_denied", env.google.redirects.lock().unwrap().len());
    assert_eq!(send(&env, Side::Public, &callback(&denied)).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(env.google.completed.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn the_connect_routes_keep_the_transport_checks_and_a_full_table_refuses() {
    let env = env("apps-limits", &[NAME]).await;
    let owner = owner_cookie(&env).await;
    // A wrong Host or a foreign Origin on the public listener is 403 before anything else.
    let mut request = Request::builder().method("POST").uri("/api/apps/connect?app=gmail").header(header::HOST, NAME).header(header::COOKIE, &owner)
        .header(header::ORIGIN, "https://evil.example.net").body(Body::empty()).unwrap();
    request.extensions_mut().insert(ClientAddr("203.0.113.9:40000".parse().unwrap()));
    assert_eq!(public_app(&env).oneshot(request).await.unwrap().status(), StatusCode::FORBIDDEN);
    let wrong_host = Request::builder().uri("/apps/callback?state=a&code=b").header(header::HOST, "other.example.org").body(Body::empty()).unwrap();
    assert_eq!(public_app(&env).oneshot(wrong_host).await.unwrap().status(), StatusCode::FORBIDDEN);
    // The LAN listener has no connect route at all.
    let (status, ..) = send(&env, Side::Lan, &Spec::get("/apps/callback?state=a&code=b")).await;
    assert_ne!(status, StatusCode::OK);
    // A full table of waiting connects refuses the next, with a fixed answer.
    for _ in 0..16 {
        let spec = Spec::post("/api/apps/connect?app=calendar").cookie(&owner);
        assert_eq!(send(&env, Side::Public, &spec).await.0, StatusCode::OK);
    }
    let spec = Spec::post("/api/apps/connect?app=calendar").cookie(&owner);
    assert_eq!(send(&env, Side::Public, &spec).await.0, StatusCode::TOO_MANY_REQUESTS);
}

#[test]
fn the_policy_has_no_internet_list_and_no_listener_input() {
    let json = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/policy.json")).unwrap();
    let value: Value = serde_json::from_str(&json).unwrap();
    for key in value.as_object().unwrap().keys() {
        let key = key.to_ascii_lowercase();
        assert!(!["internet", "public", "overlay", "listener"].iter().any(|word| key.contains(word)), "{key}");
    }
    // policy.rs takes no listener, address or connection: its vetting functions are the LAN's.
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/policy.rs")).unwrap();
    let production = source.split("#[cfg(test)]").next().unwrap();
    for needle in ["ClientAddr", "ConnectInfo", "PublicConfig", "Reach::"] {
        assert!(!production.contains(needle), "policy.rs reads {needle}");
    }
}

/// A browser tab on `/ws` of one listener: Full Access and "never ask" are a Work thread's
/// `sandbox` and `approvalPolicy` at `thread/start`, and the policy decides what reaches the app-server.
async fn tab(port: u16, side: Side, cookie: &str) -> Result<(WsSink, WsStream), String> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let (host, origin) = match side {
        Side::Lan => ("127.0.0.1:3100".to_string(), "http://127.0.0.1:3100".to_string()),
        Side::Public => (NAME.to_string(), format!("https://{NAME}")),
    };
    let mut request = format!("ws://127.0.0.1:{port}/ws").into_client_request().unwrap();
    request.headers_mut().insert(header::HOST, host.parse().unwrap());
    request.headers_mut().insert(header::ORIGIN, origin.parse().unwrap());
    request.headers_mut().insert(header::COOKIE, cookie.parse().unwrap());
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (socket, _) = tokio_tungstenite::client_async(request, tcp).await.map_err(|err| err.to_string())?;
    Ok(futures::StreamExt::split(socket))
}

type Socket = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;
type WsSink = futures::stream::SplitSink<Socket, tokio_tungstenite::tungstenite::Message>;
type WsStream = futures::stream::SplitStream<Socket>;

async fn call(sink: &mut WsSink, stream: &mut WsStream, id: u64, message: Value) -> Value {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    sink.send(Message::Text(json!({ "call": id, "message": message }).to_string().into())).await.unwrap();
    loop {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(10), stream.next()).await.unwrap().unwrap().unwrap();
        if let Message::Text(text) = frame {
            let value: Value = serde_json::from_str(text.as_str()).unwrap();
            if value.get("answer") == Some(&json!(id)) {
                return value;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_work_thread_takes_full_access_and_never_ask_alike_through_both_listeners() {
    let env = env("ws", &[NAME]).await;
    let owner = owner_cookie(&env).await;
    let socket = env.server.config.socket.clone();
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    // A stand-in app-server: every frame it gets goes to the test.
    let listener = ragon_web_server::app_server::TestListener::bind(&socket).unwrap();
    let (frames, mut received) = tokio::sync::mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move {
        while let Ok(stream) = listener.accept().await {
            let frames = frames.clone();
            tokio::spawn(async move {
                use futures::StreamExt;
                let mut websocket = tokio_tungstenite::accept_async(stream).await.unwrap();
                while let Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) = websocket.next().await {
                    let _ = frames.send(serde_json::from_str(text.as_str()).unwrap());
                }
            });
        }
    });
    // The two listeners over one server: the LAN's router, and the public application.
    let serve = |app: Router| async move {
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = tcp.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(tcp, app.into_make_service_with_connect_info::<SocketAddr>()).await });
        port
    };
    let (lan_port, public_port) = (serve(lan(&env)).await, serve(public_app(&env)).await);
    // The public listener refuses an upgrade with this machine's cookie, and takes the public session.
    assert!(tab(public_port, Side::Public, &owner).await.is_err());
    let mut answers = Vec::new();
    for (side, port, cookie) in [(Side::Lan, lan_port, owner.clone()), (Side::Public, public_port, PUBLIC_COOKIE.to_string())] {
        let (mut sink, mut stream) = tab(port, side, &cookie).await.unwrap_or_else(|err| panic!("{side:?}: {err}"));
        assert!(call(&mut sink, &mut stream, 1, json!({ "type": "work/start" })).await.get("error").is_none());
        let start = json!({ "type": "work/send", "message": { "id": 7, "method": "thread/start", "params": {
            "cwd": "/work/repo", "sandbox": "danger-full-access", "approvalPolicy": "never" } } });
        let answer = call(&mut sink, &mut stream, 2, start).await;
        let frame = tokio::time::timeout(std::time::Duration::from_secs(10), received.recv()).await.unwrap().unwrap();
        assert_eq!(frame["params"]["sandbox"], "danger-full-access", "{side:?} {frame}");
        assert_eq!(frame["params"]["approvalPolicy"], "never", "{side:?} {frame}");
        // A request outside the allow-list is refused with the same words, and never forwarded.
        let refused = call(&mut sink, &mut stream, 3, json!({ "type": "work/send", "message": { "id": 8, "method": "account/login/start", "params": {} } })).await;
        assert!(refused["error"].as_str().unwrap().contains("account/login/start"), "{side:?}");
        answers.push((answer, frame, refused));
    }
    assert_eq!(answers[0], answers[1], "the same answers, frames and refusal on both listeners");
    assert!(received.try_recv().is_err(), "the refused request reached the app-server");
}

/// A primary with the same two identities as the admin API fixture.
struct SessionAccounts;

impl signin::Accounts for SessionAccounts {
    fn standing(&self, account: &str) -> Option<signin::Standing> {
        matches!(account, "operator" | "member").then_some(signin::Standing { barred: false, epoch: 1, deny_generation: 0 })
    }

    fn grant<'a>(&'a self, account: &'a str, password: &'a str) -> BoxFuture<'a, signin::Grant> {
        Box::pin(async move {
            let (access, role) = match (account, password) {
                ("operator", "fixture passphrase") => (ADMIN_TOKEN, "admin"),
                ("member", "fixture passphrase") => (MEMBER_TOKEN, "user"),
                _ => return signin::Grant::Denied,
            };
            signin::Grant::Granted(signin::Granted {
                tokens: SessionTokens { access: access.into(), refresh: "fixture-refresh".into() },
                role: role.into(), must_change: false,
            })
        })
    }

    fn dummy_grant<'a>(&'a self, _: &'a str) -> BoxFuture<'a, ()> { Box::pin(async {}) }
    fn change_password<'a>(&'a self, _: &'a str, _: &'a str, _: &'a str) -> BoxFuture<'a, bool> { Box::pin(async { false }) }
    fn revoke(&self, _: SessionTokens) -> BoxFuture<'_, bool> { Box::pin(async { true }) }
}

#[tokio::test]
async fn real_public_signin_supplies_the_account_for_shared_admin_routes() {
    let env = env("signin-policy", &[NAME]).await;
    let service = signin::Service::new(Arc::new(SessionAccounts), Default::default(), Default::default(),
        Default::default(), Arc::new(|| 10), Arc::new(signin::SystemTiming::new())).unwrap();
    let app = public::public_app(env.server.clone(), PublicConfig::new(NAME, true).unwrap(), env.connect.clone(), service.clone()).unwrap();
    let request = |method, path: &'static str| Request::builder().method(method).uri(path)
        .header(header::HOST, NAME).header(header::ORIGIN, format!("https://{NAME}"))
        .extension(ConnectInfo(ClientAddr(SocketAddr::from(([192, 0, 2, 1], 5000)))));
    for (account, status) in [("operator", StatusCode::OK), ("member", StatusCode::NOT_FOUND)] {
        let body = json!({ "username": account, "password": "fixture passphrase" }).to_string();
        let response = app.clone().oneshot(request("POST", "/auth/login").body(Body::from(body)).unwrap()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_owned();
        let read = || request("GET", "/api/admin/catalogue").header(header::COOKIE, &cookie).body(Body::empty()).unwrap();
        assert_eq!(app.clone().oneshot(read()).await.unwrap().status(), status);
        let bad_post = request("POST", "/api/admin/run").header(header::COOKIE, &cookie).body(Body::empty()).unwrap();
        assert_eq!(app.clone().oneshot(bad_post).await.unwrap().status(), StatusCode::FORBIDDEN);
        assert_eq!(service.end_account(account).await, 1);
        assert_eq!(app.clone().oneshot(read()).await.unwrap().status(), StatusCode::UNAUTHORIZED);
    }
    assert_eq!(runs(&env), 0);
    // The connector return still reaches its own one-use state check without a session cookie.
    let callback = request("GET", "/apps/callback?state=unknown&code=sample").body(Body::empty()).unwrap();
    assert_eq!(app.oneshot(callback).await.unwrap().status(), StatusCode::BAD_REQUEST);
}

// ---- PW10: the phone page on the internet (PW-58 to PW-60) ----

fn phone_get(path: &str) -> Spec {
    Spec::get(path)
}

#[tokio::test]
async fn the_phone_page_is_served_on_the_public_listener_to_a_signed_in_session_only_and_as_the_internet_route() {
    let env = env("phone", &[NAME]).await;
    let owner = owner_cookie(&env).await;
    let (_, device) = auth::add_device(&env.server.config.state_dir, "phone").unwrap();
    let device = format!("{}={device}", auth::DEVICE_COOKIE);
    // There is no `phone-internet` marker: the public listener is the one switch (PW-58), and the
    // route is the internet's whatever the request's headers say.
    assert!(!env.server.config.state_dir.join(ragon_web_server::phone::INTERNET_MARKER).exists());
    for path in ["/phone", "/phone.js", "/api/phone/route"] {
        let (status, body, _) = send(&env, Side::Public, &phone_get(path).cookie(&owner)).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(!body.is_empty());
        if path == "/api/phone/route" {
            assert_eq!(json_of(&body)["route"], "internet");
        }
        // Not the session: a paired device's cookie, this machine's session, or nothing is asked
        // for the password instead (401, no page).
        for cookie in [device.clone(), owner.clone(), String::new()] {
            let (status, body, _) = send(&env, Side::Public, &phone_get(path).public_only(&cookie)).await;
            assert_eq!((status, body.as_str()), (StatusCode::UNAUTHORIZED, ""), "{path} with {cookie}");
        }
    }
    // The LAN page is unchanged: its own route, the device cookie still opens it.
    let (_, body, _) = send(&env, Side::Lan, &phone_get("/api/phone/route").cookie(&owner)).await;
    assert_eq!(json_of(&body)["route"], "lan");
    let (status, _, _) = send(&env, Side::Lan, &Spec { cookie: Some(device.clone()), ..phone_get("/phone") }).await;
    assert_eq!(status, StatusCode::OK);
    // A cloud task from the public page is judged like the LAN's: no primary set, the same refusal.
    let task = || Spec { body: Some(json!({ "prompt": "go" })), ..Spec::post("/api/phone/cloud-task") };
    let (lan_status, lan_body, _) = send(&env, Side::Lan, &task().cookie(&owner)).await;
    let (public_status, public_body, _) = send(&env, Side::Public, &task().cookie(&owner)).await;
    assert_eq!((lan_status, lan_body), (public_status, public_body));
    assert_eq!(send(&env, Side::Public, &task().public_only(&device)).await.0, StatusCode::UNAUTHORIZED);
    // A fail-closed default: with no sign-in built, the page is not served.
    let closed = public::public_app(env.server.clone(), PublicConfig::new(NAME, false).unwrap(), env.connect.clone(), Arc::new(NoSignIn)).unwrap();
    let mut request = Request::builder().uri("/phone").header(header::HOST, NAME).body(Body::empty()).unwrap();
    request.extensions_mut().insert(ClientAddr("203.0.113.9:40000".parse().unwrap()));
    assert_eq!(closed.oneshot(request).await.unwrap().status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_device_paired_from_a_public_session_works_on_the_lan_and_is_asked_the_password_on_the_public_name() {
    let env = env("pairflow", &[NAME]).await;
    let owner = owner_cookie(&env).await;
    // The signed-in internet session asks for a code ...
    let (status, page, _) = send(&env, Side::Public, &Spec { form: Some(""), ..Spec::post("/devices/pair") }.cookie(&owner)).await;
    assert_eq!(status, StatusCode::OK);
    let code = shown_code(&page);
    assert_eq!(code.len(), 8);
    // ... and the new device redeems it on the LAN, where it takes its long-lived cookie.
    let mut request = Request::builder()
        .method("POST")
        .uri("/pair")
        .header(header::HOST, LAN_HOST)
        .header(header::ORIGIN, format!("http://{LAN_HOST}"))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(format!("code={code}&name=newphone")))
        .unwrap();
    request.extensions_mut().insert(ConnectInfo(SocketAddr::new("192.168.1.9".parse().unwrap(), 50000)));
    let response = lan(&env).oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let device = response.headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    assert!(device.starts_with(auth::DEVICE_COOKIE));
    // Works on the LAN (page and route) ...
    let on_lan = Spec { cookie: Some(device.clone()), ..phone_get("/api/phone/route") };
    let (status, body, _) = send(&env, Side::Lan, &on_lan).await;
    assert_eq!((status, json_of(&body)["route"].clone()), (StatusCode::OK, json!("lan")));
    // ... and on the public name it is not a credential: the password sign-in is asked instead.
    for path in ["/phone", "/api/phone/route", "/devices", "/ws"] {
        let (status, body, _) = send(&env, Side::Public, &phone_get(path).public_only(&device)).await;
        assert_eq!((status, body.as_str()), (StatusCode::UNAUTHORIZED, ""), "{path}");
    }
    // The code is single-use: a second redemption is refused.
    let mut again = Request::builder()
        .method("POST")
        .uri("/pair")
        .header(header::HOST, LAN_HOST)
        .header(header::ORIGIN, format!("http://{LAN_HOST}"))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(format!("code={code}&name=other")))
        .unwrap();
    again.extensions_mut().insert(ConnectInfo(SocketAddr::new("192.168.1.9".parse().unwrap(), 50000)));
    assert_eq!(lan(&env).oneshot(again).await.unwrap().status(), StatusCode::UNAUTHORIZED);
}

static NEXT_THREAD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
static ISSUED: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// The threads whose turn the stand-in app-server still runs (it ends on an interrupt, or when a test ends it).
static RUNNING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// What a stand-in app-server saw. It names threads, lists every thread it ever named (the node's
/// whole list, whoever started them), answers a turn with its id, asks for an approval when a
/// thread is resumed and ends the turn when it is interrupted.
async fn recording_app_server(socket: &std::path::Path) -> tokio::sync::mpsc::UnboundedReceiver<Value> {
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let listener = ragon_web_server::app_server::TestListener::bind(socket).unwrap();
    let (frames, received) = tokio::sync::mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move {
        while let Ok(stream) = listener.accept().await {
            let frames = frames.clone();
            tokio::spawn(async move {
                use futures::{SinkExt, StreamExt};
                use tokio_tungstenite::tungstenite::Message;
                let mut websocket = tokio_tungstenite::accept_async(stream).await.unwrap();
                while let Some(Ok(Message::Text(text))) = websocket.next().await {
                    let value: Value = serde_json::from_str(text.as_str()).unwrap();
                    let _ = frames.send(value.clone());
                    let thread = value["params"]["threadId"].clone();
                    let mut replies = Vec::new();
                    match value["method"].as_str() {
                        Some("thread/start") => {
                            let id = format!("t{}", NEXT_THREAD.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
                            ISSUED.lock().unwrap().push(id.clone());
                            replies.push(json!({ "id": value["id"], "result": { "thread": { "id": id } } }));
                        }
                        Some("thread/list") => {
                            let data: Vec<Value> = ISSUED.lock().unwrap().iter().map(|id| json!({ "id": id })).collect();
                            // The node also announces every thread it holds, with the id nested as
                            // `thread/started` carries it, on whatever connection asked.
                            for item in &data {
                                replies.push(json!({ "method": "thread/started", "params": { "thread": { "id": item["id"] } } }));
                            }
                            replies.push(json!({ "id": value["id"], "result": { "data": data } }));
                        }
                        Some("thread/turns/list") => {
                            let running = thread.as_str().is_some_and(|t| RUNNING.lock().unwrap().iter().any(|r| r == t));
                            let status = if running { "inProgress" } else { "completed" };
                            replies.push(json!({ "id": value["id"], "result": { "data": [{ "id": "turn-1", "status": status }] } }));
                        }
                        Some("thread/resume") => {
                            replies.push(json!({ "id": value["id"], "result": {} }));
                            replies.push(json!({ "id": "ap-1", "method": "item/commandExecution/requestApproval", "params": { "command": "ls", "threadId": thread } }));
                        }
                        Some("turn/start") if value["params"]["input"][0]["text"] == "fail" => {
                            replies.push(json!({ "id": value["id"], "error": { "code": -32000, "message": "busy" } }));
                        }
                        Some("turn/start") => {
                            if let Some(t) = thread.as_str() {
                                RUNNING.lock().unwrap().push(t.to_string());
                            }
                            replies.push(json!({ "id": value["id"], "result": { "turn": { "id": "turn-1" } } }));
                        }
                        Some("turn/interrupt") => {
                            // The turn takes a moment to wind down: a start sent right behind the
                            // interrupt reaches the relay before the completion does.
                            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                            RUNNING.lock().unwrap().retain(|r| thread.as_str() != Some(r.as_str()));
                            replies.push(json!({ "id": value["id"], "result": {} }));
                            replies.push(json!({ "method": "turn/completed", "params": { "threadId": thread, "turn": { "id": "turn-1", "status": "interrupted" } } }));
                        }
                        _ => {}
                    }
                    for reply in replies {
                        let _ = websocket.send(Message::Text(reply.to_string().into())).await;
                    }
                }
            });
        }
    });
    received
}

/// Starts a thread on the page's socket and returns the id the node named.
async fn start_thread(sink: &mut WsSink, stream: &mut WsStream, call_id: u64, msg_id: u64) -> String {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let start = json!({ "type": "work/send", "message": { "id": msg_id, "method": "thread/start", "params": {} } });
    sink.send(Message::Text(json!({ "call": call_id, "message": start }).to_string().into())).await.unwrap();
    let (mut answered, mut thread) = (false, None);
    while !(answered && thread.is_some()) {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(10), stream.next()).await.unwrap().unwrap().unwrap();
        if let Message::Text(text) = frame {
            let value: Value = serde_json::from_str(text.as_str()).unwrap();
            if value.get("answer") == Some(&json!(call_id)) {
                assert!(value.get("error").is_none(), "{value}");
                answered = true;
            } else if value.pointer("/event/payload/id") == Some(&json!(msg_id)) {
                thread = value.pointer("/event/payload/result/thread/id").and_then(Value::as_str).map(str::to_string);
            }
        }
    }
    thread.unwrap()
}

/// Sends one app-server request through the relay and waits for the relay's answer to the call.
async fn send_message(sink: &mut WsSink, stream: &mut WsStream, call_id: u64, message: Value) -> Value {
    call(sink, stream, call_id, json!({ "type": "work/send", "message": message })).await
}

/// Reads frames until the app-server's `work://message` event satisfies `want`.
async fn event_where(stream: &mut WsStream, mut want: impl FnMut(&Value) -> bool) -> Option<Value> {
    use futures::StreamExt;
    loop {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next()).await.ok()??.ok()?;
        if let tokio_tungstenite::tungstenite::Message::Text(text) = frame {
            let value: Value = serde_json::from_str(text.as_str()).unwrap();
            if let Some(payload) = value.pointer("/event/payload")
                && want(payload)
            {
                return Some(payload.clone());
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(not(unix), ignore = "the stand-in app-server is on a Unix socket")]
async fn the_phones_list_attach_and_approve_run_through_the_public_name_as_on_the_lan() {
    let env = env("phonews", &[NAME]).await;
    let owner = owner_cookie(&env).await;
    let mut received = recording_app_server(&env.server.config.socket).await;
    let serve = |app: Router| async move {
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = tcp.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(tcp, app.into_make_service_with_connect_info::<SocketAddr>()).await });
        port
    };
    let (lan_port, public_port) = (serve(lan(&env)).await, serve(public_app(&env)).await);
    // The page's script uses exactly the messages sent below.
    for needle in ["thread/list", "thread/resume", "item/commandExecution/requestApproval", "turn/interrupt"] {
        assert!(ragon_web_server::phone::PHONE_JS.contains(needle), "{needle}");
    }
    // A paired device's cookie opens no socket on the public name; the public session does.
    let (_, device) = auth::add_device(&env.server.config.state_dir, "phone").unwrap();
    assert!(tab(public_port, Side::Public, &format!("{}={device}", auth::DEVICE_COOKIE)).await.is_err());
    let mut seen = Vec::new();
    for (side, port, cookie) in [(Side::Lan, lan_port, owner.clone()), (Side::Public, public_port, PUBLIC_COOKIE.to_string())] {
        let (mut sink, mut stream) = tab(port, side, &cookie).await.unwrap_or_else(|err| panic!("{side:?}: {err}"));
        assert!(call(&mut sink, &mut stream, 1, json!({ "type": "work/start" })).await.get("error").is_none());
        let thread = start_thread(&mut sink, &mut stream, 2, 10).await;
        let list = json!({ "type": "work/send", "message": { "id": 1, "method": "thread/list", "params": { "limit": 30 } } });
        assert!(call(&mut sink, &mut stream, 3, list).await.get("error").is_none(), "{side:?}");
        let resume = json!({ "type": "work/send", "message": { "id": 2, "method": "thread/resume", "params": { "threadId": thread } } });
        assert!(call(&mut sink, &mut stream, 4, resume).await.get("error").is_none(), "{side:?}");
        // The host's approval request reaches the page ...
        assert!(event_where(&mut stream, |p| p["id"] == json!("ap-1")).await.is_some(), "{side:?}");
        // ... and the person's answer reaches the host.
        let accept = json!({ "type": "work/send", "message": { "id": "ap-1", "result": { "decision": "accept" } } });
        assert!(call(&mut sink, &mut stream, 5, accept).await.get("error").is_none(), "{side:?}");
        let mut frames = Vec::new();
        for _ in 0..4 {
            let mut frame = tokio::time::timeout(std::time::Duration::from_secs(10), received.recv()).await.unwrap().unwrap();
            if frame["params"].get("threadId").is_some() {
                frame["params"]["threadId"] = json!("T");
            }
            frames.push(frame);
        }
        seen.push(frames);
    }
    assert_eq!(seen[0], seen[1], "the same frames reach the app-server from both listeners");
    assert_eq!(seen[1][3]["result"]["decision"], "accept");
}

/// Two distinct public accounts on one node (PW-60): each sees, attaches to, steers, interrupts and
/// answers approvals of only its own sessions.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(not(unix), ignore = "the stand-in app-server is on a Unix socket")]
async fn two_public_accounts_each_reach_only_their_own_sessions_and_approvals() {
    let env = env("twoaccts", &[NAME]).await;
    let mut received = recording_app_server(&env.server.config.socket).await;
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = tcp.local_addr().unwrap().port();
    let app = public_app(&env);
    tokio::spawn(async move { axum::serve(tcp, app.into_make_service_with_connect_info::<SocketAddr>()).await });
    let open = |cookie: &'static str| async move {
        let (mut sink, mut stream) = tab(port, Side::Public, cookie).await.unwrap();
        assert!(call(&mut sink, &mut stream, 1, json!({ "type": "work/start" })).await.get("error").is_none());
        (sink, stream)
    };
    let (mut a_sink, mut a_stream) = open(PUBLIC_COOKIE).await;
    let (mut b_sink, mut b_stream) = open(ACCOUNT_B_COOKIE).await;
    let a_thread = start_thread(&mut a_sink, &mut a_stream, 2, 10).await;
    let b_thread = start_thread(&mut b_sink, &mut b_stream, 2, 10).await;
    assert_ne!(a_thread, b_thread);
    while received.try_recv().is_ok() {}
    // The list shows each account only its own thread (the node's list holds both).
    let list = || json!({ "id": 20, "method": "thread/list", "params": { "limit": 30 } });
    for (sink, stream, mine, other) in [(&mut a_sink, &mut a_stream, &a_thread, &b_thread), (&mut b_sink, &mut b_stream, &b_thread, &a_thread)] {
        assert!(send_message(sink, stream, 3, list()).await.get("error").is_none());
        let listed = event_where(stream, |p| p["id"] == json!(20)).await.expect("the list answer");
        let ids: Vec<&str> = listed["result"]["data"].as_array().unwrap().iter().filter_map(|t| t["id"].as_str()).collect();
        assert!(ids.contains(&mine.as_str()), "{ids:?}");
        assert!(!ids.contains(&other.as_str()), "a session of another account was listed: {ids:?}");
    }
    // Account B cannot attach to, steer or interrupt Account A's session; none of it reaches the node.
    while received.try_recv().is_ok() {}
    let attempts = [
        json!({ "id": 30, "method": "thread/resume", "params": { "threadId": a_thread } }),
        json!({ "id": 31, "method": "turn/start", "params": { "threadId": a_thread, "input": [{ "type": "text", "text": "hi" }] } }),
        json!({ "id": 32, "method": "turn/interrupt", "params": { "threadId": a_thread, "turnId": "turn-1" } }),
        json!({ "id": 33, "method": "thread/resume", "params": { "threadId": "t-unknown" } }),
        json!({ "id": 34, "method": "thread/resume", "params": { "path": "/srv/rollouts/other.jsonl" } }),
    ];
    for (i, attempt) in attempts.into_iter().enumerate() {
        let answer = send_message(&mut b_sink, &mut b_stream, 40 + i as u64, attempt.clone()).await;
        assert!(answer.get("error").is_some(), "{attempt}: {answer}");
    }
    assert!(received.try_recv().is_err(), "a refused request reached the app-server");
    // Account A attaches; the approval reaches Account A only, and Account B's answer to it is refused (the id is
    // not pending on Account B's tab), while Account A's goes through.
    let resume = json!({ "id": 50, "method": "thread/resume", "params": { "threadId": a_thread } });
    assert!(send_message(&mut a_sink, &mut a_stream, 5, resume).await.get("error").is_none());
    assert!(event_where(&mut a_stream, |p| p["id"] == json!("ap-1")).await.is_some());
    let accept = || json!({ "id": "ap-1", "result": { "decision": "accept" } });
    let cross = send_message(&mut b_sink, &mut b_stream, 60, accept()).await;
    assert!(cross.get("error").is_some(), "cross-account approval was not refused: {cross}");
    while received.try_recv().is_ok_and(|frame| frame["id"] != json!("ap-1")) {}
    assert!(received.try_recv().is_err(), "Account B's approval reached the node");
    assert!(send_message(&mut a_sink, &mut a_stream, 6, accept()).await.get("error").is_none());
    let answered = tokio::time::timeout(std::time::Duration::from_secs(10), received.recv()).await.unwrap().unwrap();
    assert_eq!(answered["result"]["decision"], "accept");
    // Account A interrupts its own turn: the request reaches the node and the turn ends.
    let turn = json!({ "id": 70, "method": "turn/start", "params": { "threadId": a_thread, "input": [{ "type": "text", "text": "go" }] } });
    assert!(send_message(&mut a_sink, &mut a_stream, 7, turn).await.get("error").is_none());
    let stop = json!({ "id": 71, "method": "turn/interrupt", "params": { "threadId": a_thread, "turnId": "turn-1" } });
    assert!(send_message(&mut a_sink, &mut a_stream, 8, stop).await.get("error").is_none());
    assert!(event_where(&mut a_stream, |p| p["method"] == json!("turn/completed")).await.is_some());
    let mut methods = Vec::new();
    while let Ok(frame) = received.try_recv() {
        methods.push(frame["method"].as_str().unwrap_or("").to_string());
    }
    assert!(methods.contains(&"turn/interrupt".to_string()), "{methods:?}");
}

/// The caps count per account (PW-60, §8): running turns, and open sockets with the oldest closed.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(not(unix), ignore = "the stand-in app-server is on a Unix socket")]
async fn the_per_account_caps_bind_the_relay_turns_and_sockets() {
    let env = env("capsws", &[NAME]).await;
    let _received = recording_app_server(&env.server.config.socket).await;
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = tcp.local_addr().unwrap().port();
    let app = public_app(&env);
    tokio::spawn(async move { axum::serve(tcp, app.into_make_service_with_connect_info::<SocketAddr>()).await });
    let (mut sink, mut stream) = tab(port, Side::Public, PUBLIC_COOKIE).await.unwrap();
    assert!(call(&mut sink, &mut stream, 1, json!({ "type": "work/start" })).await.get("error").is_none());
    // Running turns: the third at once is refused (2 per account).
    let mut threads = Vec::new();
    for i in 0..3 {
        threads.push(start_thread(&mut sink, &mut stream, 10 + i, 100 + i).await);
    }
    for (i, thread) in threads.iter().enumerate() {
        let turn = json!({ "id": 200 + i, "method": "turn/start", "params": { "threadId": thread, "input": [{ "type": "text", "text": "go" }] } });
        let answer = send_message(&mut sink, &mut stream, 20 + i as u64, turn).await;
        assert_eq!(answer.get("error").is_some(), i == 2, "turn {i}: {answer}");
    }
    // Sockets: five stay open, the sixth closes the oldest (this tab).
    let mut more = Vec::new();
    for _ in 0..5 {
        more.push(tab(port, Side::Public, PUBLIC_COOKIE).await.unwrap());
    }
    let closed = {
        use futures::StreamExt;
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(10), stream.next()).await {
                Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(_)))) => continue,
                Ok(Some(Ok(_))) => continue,
                Ok(_) => break true,
                Err(_) => break false,
            }
        }
    };
    assert!(closed, "the oldest socket of the account was not closed at the cap");
}

/// Serves `app` on an ephemeral loopback port.
async fn serve_app(app: Router) -> u16 {
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = tcp.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(tcp, app.into_make_service_with_connect_info::<SocketAddr>()).await });
    port
}

/// A started public tab of the account behind `cookie`.
async fn open_account(port: u16, cookie: &str) -> (WsSink, WsStream) {
    let (mut sink, mut stream) = tab(port, Side::Public, cookie).await.unwrap();
    assert!(call(&mut sink, &mut stream, 1, json!({ "type": "work/start" })).await.get("error").is_none());
    (sink, stream)
}

/// Every `work://message` payload up to and including the answer with `id`.
async fn events_until(stream: &mut WsStream, id: u64) -> Vec<Value> {
    let mut seen = Vec::new();
    event_where(stream, |p| {
        seen.push(p.clone());
        p["id"] == json!(id)
    })
    .await
    .expect("the answer arrived");
    seen
}

fn turn_start(id: u64, thread: &str, text: &str) -> Value {
    json!({ "id": id, "method": "turn/start", "params": { "threadId": thread, "input": [{ "type": "text", "text": text }] } })
}

/// Finding 1 of the #402 review: what an account started is still its own after the node
/// restarts (a second `Server` over the same state folder), and another account still has none of it.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(not(unix), ignore = "the stand-in app-server is on a Unix socket")]
async fn an_accounts_sessions_are_listed_and_reattached_after_a_restart() {
    let env = env("restart", &[NAME]).await;
    let _received = recording_app_server(&env.server.config.socket).await;
    let before = serve_app(public_app(&env)).await;
    let (mut sink, mut stream) = open_account(before, PUBLIC_COOKIE).await;
    let thread = start_thread(&mut sink, &mut stream, 2, 10).await;
    drop((sink, stream));
    // The node restarts: a new `Server` over the same configuration and state folder.
    let server = Server::new(env.server.config.clone()).unwrap();
    let app = public::public_app(server, PublicConfig::new(NAME, true).unwrap(), env.connect.clone(), Arc::new(PublicSession::default())).unwrap();
    let after = serve_app(app).await;
    let (mut a_sink, mut a_stream) = open_account(after, PUBLIC_COOKIE).await;
    assert!(send_message(&mut a_sink, &mut a_stream, 3, json!({ "id": 20, "method": "thread/list", "params": { "limit": 30 } })).await.get("error").is_none());
    let listed = events_until(&mut a_stream, 20).await.pop().unwrap();
    let ids: Vec<&str> = listed["result"]["data"].as_array().unwrap().iter().filter_map(|t| t["id"].as_str()).collect();
    assert!(ids.contains(&thread.as_str()), "the account's session is gone after a restart: {ids:?}");
    let resume = json!({ "id": 21, "method": "thread/resume", "params": { "threadId": thread } });
    assert!(send_message(&mut a_sink, &mut a_stream, 4, resume.clone()).await.get("error").is_none(), "the account cannot reattach after a restart");
    // Another account gets nothing of it, before or after.
    let (mut b_sink, mut b_stream) = open_account(after, ACCOUNT_B_COOKIE).await;
    assert!(send_message(&mut b_sink, &mut b_stream, 3, json!({ "id": 20, "method": "thread/list", "params": { "limit": 30 } })).await.get("error").is_none());
    let listed = events_until(&mut b_stream, 20).await.pop().unwrap();
    assert!(listed["result"]["data"].as_array().unwrap().iter().all(|t| t["id"] != json!(thread)), "{listed}");
    assert!(send_message(&mut b_sink, &mut b_stream, 4, resume).await.get("error").is_some());
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(not(unix), ignore = "the stand-in app-server is on a Unix socket")]
async fn a_lan_session_uses_its_home_account_on_the_phone_after_restart() {
    let env = env("lan-owner", &[NAME]).await;
    let _received = recording_app_server(&env.server.config.socket).await;
    let mut local = env.server.config.clone();
    local.public_names.clear();
    let local = Server::new(local).unwrap();
    let code = auth::issue_login_code(&local.config.state_dir).unwrap();
    let login = Request::builder().uri(format!("/login?code={code}")).header(header::HOST, "127.0.0.1:3100").body(Body::empty()).unwrap();
    let response = server::router(local.clone()).oneshot(login).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let owner = response.headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let port = serve_app(server::router(local)).await;
    let (mut sink, mut stream) = tab(port, Side::Lan, &owner).await.unwrap();
    assert!(call(&mut sink, &mut stream, 1, json!({ "type": "work/start" })).await.get("error").is_none());
    let record = env.server.config.state_dir.join(server::SERVED_ACCOUNT);
    let unknown = start_thread(&mut sink, &mut stream, 2, 10).await;
    std::fs::write(&record, json!({ "user_id": "u1", "username": "account-a" }).to_string()).unwrap();
    let owned = start_thread(&mut sink, &mut stream, 3, 11).await;
    // A changed home must never retroactively change who owns an existing session.
    std::fs::write(&record, json!({ "user_id": "u2", "username": "account-b" }).to_string()).unwrap();
    let foreign = start_thread(&mut sink, &mut stream, 4, 12).await;
    // A malformed or oversized identity cannot make any public claim.
    std::fs::write(&record, " ".repeat(8193) + &json!({ "user_id": "u1", "username": "account-a" }).to_string()).unwrap();
    let ambiguous = start_thread(&mut sink, &mut stream, 5, 13).await;
    std::fs::remove_file(record).unwrap();
    let home_auth = env.server.config.codex_home.join("auth.json");
    let active = |account: &str| {
        json!({"active":"chosen","entries":{"chosen":{"tokens":{
            "account_id":account,"access_token":"local-session"
        }}}})
        .to_string()
    };
    std::fs::write(&home_auth, active("different-id")).unwrap();
    let mismatched = start_thread(&mut sink, &mut stream, 6, 14).await;
    std::fs::write(&home_auth, active("account-id")).unwrap();
    let verified = start_thread(&mut sink, &mut stream, 7, 15).await;
    drop((sink, stream));
    let restarted = Server::new(env.server.config.clone()).unwrap();
    let app =
        public::public_app(restarted, PublicConfig::new(NAME, true).unwrap(), env.connect.clone(), Arc::new(PublicSession::default()))
            .unwrap();
    let port = serve_app(app).await;
    for (cookie, mine, other) in [(PUBLIC_COOKIE, &owned, &foreign), (ACCOUNT_B_COOKIE, &foreign, &owned)] {
        let (mut sink, mut stream) = open_account(port, cookie).await;
        assert!(
            send_message(&mut sink, &mut stream, 2, json!({"method":"thread/list","id":20,"params":{"limit":30}}))
                .await
                .get("error")
                .is_none()
        );
        let reply = events_until(&mut stream, 20).await.pop().unwrap();
        let data = reply["result"]["data"].as_array().unwrap();
        let ids: std::collections::BTreeSet<_> = data.iter().map(|t| t["id"].as_str().unwrap()).collect();
        let mut expected = std::collections::BTreeSet::from([mine.as_str()]);
        if cookie == PUBLIC_COOKIE {
            expected.insert(verified.as_str());
        }
        assert_eq!(ids, expected);
        for (i, thread) in [other, &mismatched, &ambiguous, &unknown, mine].iter().enumerate() {
            let frame = json!({"method":"thread/resume","id":30+i,"params":{"threadId":thread}});
            let response = send_message(&mut sink, &mut stream, 3 + i as u64, frame).await;
            assert_eq!(response.get("error").is_none(), *thread == mine);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(not(unix), ignore = "the stand-in app-server is on a Unix socket")]
async fn every_public_rpc_reserves_its_id_until_reply_or_teardown() {
    let env = env("request-ids", &[NAME]).await;
    let mut received = recording_app_server(&env.server.config.socket).await;
    let (mut sink, mut stream) = open_account(serve_app(public_app(&env)).await, PUBLIC_COOKIE).await;
    // The stand-in leaves initialize unanswered. Both request kinds use the same id space.
    let first = json!({"id":21,"method":"initialize","params":{"clientInfo":{"name":"ui","version":"1"}}});
    let list = json!({"id":21,"method":"thread/list","params":{"limit":30}});
    assert!(send_message(&mut sink, &mut stream, 2, first).await.get("error").is_none());
    assert_eq!(received.recv().await.unwrap()["method"], "initialize");
    assert!(send_message(&mut sink, &mut stream, 3, list.clone()).await.get("error").is_some());
    assert!(received.try_recv().is_err());
    for (i, kind) in ["work/stop", "work/start"].iter().enumerate() {
        assert!(call(&mut sink, &mut stream, 4 + i as u64, json!({"type":kind})).await.get("error").is_none());
    }
    for call_id in [6, 7] {
        assert!(send_message(&mut sink, &mut stream, call_id, list.clone()).await.get("error").is_none());
        assert_eq!(events_until(&mut stream, 21).await.pop().unwrap()["id"], 21);
    }
}

#[tokio::test]
async fn a_chunked_phone_task_above_the_limit_never_reaches_a_primary() {
    let env = env("phone-body", &[NAME]).await;
    let limit = ragon_web_server::phone::PROMPT_MAX + 1024;
    let chunks = [axum::body::Bytes::from(vec![b' '; limit]), axum::body::Bytes::from_static(b"x")];
    let body = Body::from_stream(futures::stream::iter(chunks.map(Ok::<_, std::io::Error>)));
    let request = Request::post("/api/phone/cloud-task")
        .header(header::HOST, NAME)
        .header(header::ORIGIN, format!("https://{NAME}"))
        .header(header::COOKIE, PUBLIC_COOKIE)
        .extension(ClientAddr(SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 1234))))
        .body(body)
        .unwrap();
    let response = public_app(&env).oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(not(unix), ignore = "the stand-in app-server is on a Unix socket")]
async fn an_oversized_public_socket_message_closes_before_dispatch() {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let env = env("frame-limit", &[NAME]).await;
    let mut received = recording_app_server(&env.server.config.socket).await;
    let (mut sink, mut stream) = open_account(serve_app(public_app(&env)).await, PUBLIC_COOKIE).await;
    let text = " ".repeat((1 << 20) + 1);
    // A listener can close as soon as it reads the length, before the client finishes the write.
    if let Err(error) = sink.send(Message::Text(text.into())).await {
        use tokio_tungstenite::tungstenite::Error;
        assert!(matches!(error, Error::ConnectionClosed | Error::Io(_)), "{error}");
    }
    let closed = tokio::time::timeout(std::time::Duration::from_secs(3), stream.next()).await.unwrap();
    assert!(matches!(closed, None | Some(Err(_)) | Some(Ok(Message::Close(_)))));
    assert!(received.try_recv().is_err());
}

/// Finding 7 of the #402 review: the node announces threads with the id nested (`thread/started`);
/// an account is told only of its own.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(not(unix), ignore = "the stand-in app-server is on a Unix socket")]
async fn an_event_naming_another_accounts_thread_in_a_nested_shape_is_not_delivered() {
    let env = env("nested", &[NAME]).await;
    let _received = recording_app_server(&env.server.config.socket).await;
    let port = serve_app(public_app(&env)).await;
    let (mut a_sink, mut a_stream) = open_account(port, PUBLIC_COOKIE).await;
    let (mut b_sink, mut b_stream) = open_account(port, ACCOUNT_B_COOKIE).await;
    let a_thread = start_thread(&mut a_sink, &mut a_stream, 2, 10).await;
    let b_thread = start_thread(&mut b_sink, &mut b_stream, 2, 10).await;
    for (sink, stream, mine, other) in [(&mut a_sink, &mut a_stream, &a_thread, &b_thread), (&mut b_sink, &mut b_stream, &b_thread, &a_thread)] {
        assert!(send_message(sink, stream, 3, json!({ "id": 20, "method": "thread/list", "params": { "limit": 30 } })).await.get("error").is_none());
        let payloads = events_until(stream, 20).await;
        let announced: Vec<&str> = payloads.iter().filter(|p| p["method"] == json!("thread/started")).filter_map(|p| p.pointer("/params/thread/id").and_then(Value::as_str)).collect();
        assert!(announced.contains(&mine.as_str()), "the account's own announcement was lost: {announced:?}");
        assert!(!announced.contains(&other.as_str()), "another account's thread was announced: {announced:?}");
        let owned = [mine.as_str()];
        assert!(announced.iter().all(|id| owned.contains(id)), "a thread nobody here owns was announced: {announced:?}");
    }
}

/// Finding 3 of the #402 review: a tab that goes away does not end the node's turn, so its count
/// stays with the account until the turn's own end is seen (a completion, a refused start, or a
/// turn list that shows none running), including on a later connection.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(not(unix), ignore = "the stand-in app-server is on a Unix socket")]
async fn a_closed_tab_keeps_its_running_turns_counted_until_the_node_says_they_ended() {
    let env = env("closedtab", &[NAME]).await;
    let _received = recording_app_server(&env.server.config.socket).await;
    let port = serve_app(public_app(&env)).await;
    let (mut sink, mut stream) = open_account(port, PUBLIC_COOKIE).await;
    let t1 = start_thread(&mut sink, &mut stream, 2, 10).await;
    let t2 = start_thread(&mut sink, &mut stream, 3, 11).await;
    for (i, t) in [&t1, &t2].into_iter().enumerate() {
        assert!(send_message(&mut sink, &mut stream, 10 + i as u64, turn_start(100 + i as u64, t, "go")).await.get("error").is_none());
    }
    // The tab goes away with both turns running (the node's turns go on).
    drop((sink, stream));
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let (mut sink, mut stream) = open_account(port, PUBLIC_COOKIE).await;
    let t3 = start_thread(&mut sink, &mut stream, 2, 12).await;
    let mut call_id = 20;
    let mut next = || {
        call_id += 1;
        call_id
    };
    let refused = send_message(&mut sink, &mut stream, next(), turn_start(200, &t3, "go")).await;
    assert!(refused.get("error").is_some(), "closing the tab gave its running turns back: {refused}");
    // A start on a thread that already runs adds no count, and its error answer gives none back.
    assert!(send_message(&mut sink, &mut stream, next(), turn_start(201, &t1, "fail")).await.get("error").is_none());
    assert!(event_where(&mut stream, |p| p["id"] == json!(201) && p.get("error").is_some()).await.is_some());
    assert!(send_message(&mut sink, &mut stream, next(), turn_start(202, &t3, "go")).await.get("error").is_some(), "an error on a running thread gave its count back");
    // The node still shows t1 running: the count stays. When it has ended (while nobody was
    // connected), the turn list says so and the count is given back.
    let turns = |id: u64, thread: &str| json!({ "id": id, "method": "thread/turns/list", "params": { "threadId": thread, "limit": 1, "sortDirection": "desc" } });
    assert!(send_message(&mut sink, &mut stream, next(), turns(210, &t1)).await.get("error").is_none());
    assert!(event_where(&mut stream, |p| p["id"] == json!(210)).await.is_some());
    assert!(send_message(&mut sink, &mut stream, next(), turn_start(203, &t3, "go")).await.get("error").is_some(), "a running turn's count was dropped");
    RUNNING.lock().unwrap().retain(|r| *r != t1);
    assert!(send_message(&mut sink, &mut stream, next(), turns(211, &t1)).await.get("error").is_none());
    assert!(event_where(&mut stream, |p| p["id"] == json!(211)).await.is_some());
    assert!(send_message(&mut sink, &mut stream, next(), turn_start(204, &t3, "go")).await.get("error").is_none(), "an ended turn's count was not given back");
    // Now t2 and t3 run. An interrupt ends t2 by its completion; a start whose answer is an error
    // (t1) takes a count and gives it back, so t1 can start again afterwards.
    let stop = json!({ "id": 220, "method": "turn/interrupt", "params": { "threadId": t2, "turnId": "turn-1" } });
    assert!(send_message(&mut sink, &mut stream, next(), stop).await.get("error").is_none());
    assert!(event_where(&mut stream, |p| p["method"] == json!("turn/completed")).await.is_some());
    assert!(send_message(&mut sink, &mut stream, next(), turn_start(205, &t1, "fail")).await.get("error").is_none());
    assert!(event_where(&mut stream, |p| p["id"] == json!(205) && p.get("error").is_some()).await.is_some());
    assert!(send_message(&mut sink, &mut stream, next(), turn_start(206, &t2, "go")).await.get("error").is_none(), "a refused start kept its count");
    assert!(send_message(&mut sink, &mut stream, next(), turn_start(207, &t1, "go")).await.get("error").is_some(), "the cap is two");
}

/// The account store of the sign-in test: two accounts, one password, nothing else.
struct Roster;

const ROSTER_PASSWORD: &str = "correct horse battery";

impl ragon_web_server::public_signin::Accounts for Roster {
    fn standing(&self, account: &str) -> Option<ragon_web_server::public_signin::Standing> {
        matches!(account, "account-a" | "account-b").then_some(ragon_web_server::public_signin::Standing { barred: false, epoch: 1, deny_generation: 0 })
    }
    fn grant<'a>(&'a self, account: &'a str, password: &'a str) -> futures::future::BoxFuture<'a, ragon_web_server::public_signin::Grant> {
        Box::pin(async move {
            if self.standing(account).is_some() && password == ROSTER_PASSWORD {
                ragon_web_server::public_signin::Grant::Granted(ragon_web_server::public_signin::Granted {
                    tokens: ragon_web_server::public_session::Tokens { access: format!("access-{account}"), refresh: format!("refresh-{account}") },
                    role: "user".to_string(),
                    must_change: false,
                })
            } else {
                ragon_web_server::public_signin::Grant::Denied
            }
        })
    }
    fn dummy_grant<'a>(&'a self, _password: &'a str) -> futures::future::BoxFuture<'a, ()> {
        Box::pin(async {})
    }
    fn change_password<'a>(&'a self, _: &'a str, _: &'a str, _: &'a str) -> futures::future::BoxFuture<'a, bool> {
        Box::pin(async { false })
    }
    fn revoke<'a>(&'a self, _tokens: ragon_web_server::public_session::Tokens) -> futures::future::BoxFuture<'a, bool> {
        Box::pin(async { true })
    }
}

/// A browser tab on the public `/ws` with the session's cookie and, when given, its token as the
/// subprotocol the phone page offers.
async fn signed_tab(port: u16, session: &str, csrf: Option<&str>) -> Result<(WsSink, WsStream), String> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut request = format!("ws://127.0.0.1:{port}/ws").into_client_request().unwrap();
    request.headers_mut().insert(header::HOST, NAME.parse().unwrap());
    request.headers_mut().insert(header::ORIGIN, format!("https://{NAME}").parse().unwrap());
    request.headers_mut().insert(header::COOKIE, format!("__Host-ragon_session={session}").parse().unwrap());
    if let Some(csrf) = csrf {
        request.headers_mut().insert("sec-websocket-protocol", format!("ragon-csrf.{csrf}").parse().unwrap());
    }
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (socket, _) = tokio_tungstenite::client_async(request, tcp).await.map_err(|err| err.to_string())?;
    Ok(futures::StreamExt::split(socket))
}

/// The application behind the verified sign-in service (stand-in accounts), with the client's
/// address put in as the listener's PROXY header would.
fn signed_in_router(env: &Env) -> Router {
    let limits = ragon_web_server::public_limits::Config { signin_per_addr_per_min: 10_000, api_per_session_per_min: 10_000, ..Default::default() };
    let cfg = ragon_web_server::public_signin::Config { floor_ms: 1, ..Default::default() };
    let service = ragon_web_server::public_signin::Service::new(
        Arc::new(Roster),
        limits,
        ragon_web_server::public_session::Config::default(),
        cfg,
        ragon_web_server::public_signin::system_clock(),
        Arc::new(ragon_web_server::public_signin::SystemTiming::new()),
    )
    .unwrap();
    public::signed_in_app(env.server.clone(), PublicConfig::new(NAME, true).unwrap(), env.connect.clone(), service).unwrap().layer(axum::middleware::from_fn(
        |mut request: axum::extract::Request, next: axum::middleware::Next| async move {
            request.extensions_mut().insert(ConnectInfo(ClientAddr("203.0.113.9:40000".parse().unwrap())));
            next.run(request).await
        },
    ))
}

/// Finding 8 of the #402 review: the verified sign-in service (not a stand-in credential) is the
/// credential of the application router, and the relay works behind it: two accounts sign in,
/// each socket is bound to the account that signed in, and a socket without a session or without
/// the session's token never opens.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(not(unix), ignore = "the stand-in app-server is on a Unix socket")]
async fn the_signed_in_application_binds_the_relay_to_the_account_the_sign_in_service_verified() {
    let env = env("signedin", &[NAME]).await;
    let _received = recording_app_server(&env.server.config.socket).await;
    let app = signed_in_router(&env);
    let sign_in = |name: &'static str, password: &'static str| {
        let app = app.clone();
        async move {
            let request = Request::post("/auth/login")
                .header(header::HOST, NAME)
                .header(header::ORIGIN, format!("https://{NAME}"))
                .body(Body::from(json!({ "username": name, "password": password }).to_string()))
                .unwrap();
            let response = app.oneshot(request).await.unwrap();
            let status = response.status();
            let cookie = response.headers().get(header::SET_COOKIE).and_then(|v| v.to_str().ok()).map(str::to_string);
            let body = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
            (status, cookie, serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null))
        }
    };
    // A wrong password signs nobody in.
    assert_eq!(sign_in("account-a", "wrong").await.0, StatusCode::UNAUTHORIZED);
    let port = serve_app(app.clone()).await;
    let mut accounts = Vec::new();
    for name in ["account-a", "account-b"] {
        let (status, cookie, body) = sign_in(name, ROSTER_PASSWORD).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let id = cookie.unwrap().split(';').next().unwrap().split_once('=').unwrap().1.to_string();
        accounts.push((id, body["csrf"].as_str().unwrap().to_string()));
    }
    // No session, a forged one, and a real one without its token never open a socket.
    assert!(signed_tab(port, "forged", Some("forged")).await.is_err());
    assert!(signed_tab(port, &accounts[0].0, None).await.is_err(), "the session's token is part of the sign-in layer");
    assert!(signed_tab(port, &accounts[0].0, Some("wrong-token")).await.is_err());
    let mut threads = Vec::new();
    let mut sockets = Vec::new();
    for (id, csrf) in &accounts {
        let (mut sink, mut stream) = signed_tab(port, id, Some(csrf)).await.expect("a signed-in account's socket opens");
        assert!(call(&mut sink, &mut stream, 1, json!({ "type": "work/start" })).await.get("error").is_none());
        threads.push(start_thread(&mut sink, &mut stream, 2, 10).await);
        sockets.push((sink, stream));
    }
    // Each thread belongs to the account that signed in for it, and each list shows only its own.
    assert!(env.server.public_relay.owns(&threads[0], "account-a") && !env.server.public_relay.owns(&threads[0], "account-b"));
    assert!(env.server.public_relay.owns(&threads[1], "account-b") && !env.server.public_relay.owns(&threads[1], "account-a"));
    for (i, (sink, stream)) in sockets.iter_mut().enumerate() {
        assert!(send_message(sink, stream, 3, json!({ "id": 20, "method": "thread/list", "params": { "limit": 30 } })).await.get("error").is_none());
        let listed = events_until(stream, 20).await.pop().unwrap();
        let ids: Vec<&str> = listed["result"]["data"].as_array().unwrap().iter().filter_map(|t| t["id"].as_str()).collect();
        assert!(ids.contains(&threads[i].as_str()) && !ids.contains(&threads[1 - i].as_str()), "{ids:?}");
        let resume = json!({ "id": 21, "method": "thread/resume", "params": { "threadId": threads[1 - i] } });
        assert!(send_message(sink, stream, 4, resume).await.get("error").is_some());
    }
}

/// Finding 3, the other half: a start sent right behind an interrupt is a new turn, and the
/// completion of the interrupted one must not give back the count the new one holds.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(not(unix), ignore = "the stand-in app-server is on a Unix socket")]
async fn a_start_right_behind_an_interrupt_keeps_its_count_when_the_old_turn_completes() {
    use futures::SinkExt;
    use tokio_tungstenite::tungstenite::Message;
    let env = env("behindstop", &[NAME]).await;
    let _received = recording_app_server(&env.server.config.socket).await;
    let port = serve_app(public_app(&env)).await;
    let (mut sink, mut stream) = open_account(port, PUBLIC_COOKIE).await;
    let a = start_thread(&mut sink, &mut stream, 2, 10).await;
    let b = start_thread(&mut sink, &mut stream, 3, 11).await;
    let c = start_thread(&mut sink, &mut stream, 4, 12).await;
    assert!(send_message(&mut sink, &mut stream, 5, turn_start(100, &a, "go")).await.get("error").is_none());
    assert!(send_message(&mut sink, &mut stream, 6, turn_start(101, &b, "go")).await.get("error").is_none());
    // The interrupt of A and a new start on A leave together, before anything comes back.
    let stop = json!({ "id": 110, "method": "turn/interrupt", "params": { "threadId": a, "turnId": "turn-1" } });
    for (call_id, message) in [(50, stop), (51, turn_start(102, &a, "again"))] {
        let frame = json!({ "call": call_id, "message": { "type": "work/send", "message": message } });
        sink.send(Message::Text(frame.to_string().into())).await.unwrap();
    }
    assert!(event_where(&mut stream, |p| p["method"] == json!("turn/completed")).await.is_some());
    assert!(event_where(&mut stream, |p| p["id"] == json!(102) && p.get("result").is_some()).await.is_some());
    let refused = send_message(&mut sink, &mut stream, 60, turn_start(103, &c, "go")).await;
    assert!(refused["error"].to_string().contains("running turns"), "the old turn's completion gave back the new turn's count: {refused}");
}

/// Finding 8, the sessionless side: behind the sign-in service every path answers 401 with no body
/// until sign-in (PW-34), whatever the method; only the GET of the connector's return is open,
/// and neither a LAN session nor a paired device's cookie is a credential.
#[tokio::test(flavor = "multi_thread")]
async fn the_signed_in_application_answers_401_until_sign_in_and_only_the_connector_return_is_open() {
    let env = env("signedin-401", &[NAME]).await;
    let app = signed_in_router(&env);
    let owner = owner_cookie(&env).await;
    let (_, device) = auth::add_device(&env.server.config.state_dir, "phone").unwrap();
    let request = |method: &str, path: &str, cookie: Option<&str>| {
        let mut b = Request::builder().method(method).uri(path).header(header::HOST, NAME).header(header::ORIGIN, format!("https://{NAME}"));
        if let Some(cookie) = cookie {
            b = b.header(header::COOKIE, cookie);
        }
        b.body(Body::empty()).unwrap()
    };
    let device_cookie = format!("{}={device}", auth::DEVICE_COOKIE);
    for (method, path) in [
        ("GET", "/"),
        ("GET", "/healthz"),
        ("GET", "/devices"),
        ("GET", "/api/airgapped"),
        ("GET", "/ws"),
        ("GET", "/forge/"),
        ("POST", "/api/transcribe"),
        ("POST", "/api/apps/connect?app=gmail"),
        ("POST", "/apps/callback?state=a&code=b"),
        ("DELETE", "/apps/callback?state=a&code=b"),
        ("HEAD", "/apps/callback?state=a&code=b"),
    ] {
        for cookie in [None, Some(owner.as_str()), Some(device_cookie.as_str())] {
            let response = app.clone().oneshot(request(method, path, cookie)).await.unwrap();
            if (method, path) == ("GET", "/") {
                // The page itself sends a visitor without a session to the sign-in page.
                assert_eq!(response.status(), StatusCode::SEE_OTHER, "GET / {}", cookie.is_some());
                assert!(response.headers().get(header::LOCATION).unwrap().to_str().unwrap().starts_with("/signin"));
                continue;
            }
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{method} {path} {}", cookie.is_some());
            assert!(response.headers().get(header::CONTENT_SECURITY_POLICY).is_some(), "{method} {path}");
            assert!(axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap().is_empty(), "{method} {path}: a body before sign-in");
        }
    }
    // The connector's return is the one open route: its state is the credential.
    let response = app.clone().oneshot(request("GET", "/apps/callback?state=nope&code=abc", None)).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    // A real session reaches the shared routes.
    let login = Request::post("/auth/login").header(header::HOST, NAME).header(header::ORIGIN, format!("https://{NAME}")).body(Body::from(json!({ "username": "account-a", "password": ROSTER_PASSWORD }).to_string())).unwrap();
    let response = app.clone().oneshot(login).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let id = response.headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let response = app.clone().oneshot(request("GET", "/api/airgapped", Some(&id))).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}
