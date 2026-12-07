//! One policy on both listeners (PUBLIC_WEB PW-36, PW-37, row PW8): the conformance cases run
//! against the LAN listener's router and the public listener's application over the same
//! `Server`, and must answer alike. Stand-ins only: an accounts service on an ephemeral loopback
//! port, a recording admin runner, a recording Google service; no network, no real accounts, no
//! certificate (the TLS and PROXY layers are tests/public.rs's).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use ragon_web_server::admin::{AuditSink, Boxed, Directory, Fleet, NodeInfo, RunAnswer, RunRequest, Runner, StepUp, StepUpFail};
use ragon_web_server::apps_connect::{ConnectService, ConnectState, Reply};
use ragon_web_server::auth;
use ragon_web_server::public::{self, ClientAddr, PublicConfig, WiringError};
use ragon_web_server::server::{self, Config, Server};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

const NAME: &str = "node.example.org";
const N1: &str = "11111111-1111-4111-8111-111111111111";
const LAN_HOST: &str = "192.168.1.2:3100";
const ANA: &str = "e30.eyJhdWQiOiJyYWdvbi13ZWIifQ.ana";
const CY: &str = "e30.eyJhdWQiOiJyYWdvbi13ZWIifQ.cy";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Scratch {
    let dir = PathBuf::from("/tmp").join(format!("lw-pw8-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(dir)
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
        (username == "ana").then(|| "user".to_string())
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
async fn accounts(users: HashMap<String, Value>) -> String {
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
                let token = head.lines().find_map(|line| line.strip_prefix("Authorization: Bearer ")).unwrap_or_default().trim().to_string();
                let (status, body) = match users.get(&token) {
                    Some(profile) if head.starts_with("GET /internal/admin/identity ") => ("200 OK", profile.to_string()),
                    _ => ("401 Unauthorized", "{}".to_string()),
                };
                let reply = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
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
}

impl ConnectService for Google {
    fn begin<'a>(&'a self, app: &'a str, redirect: &'a str) -> Reply<'a, (String, String)> {
        self.redirects.lock().unwrap().push(redirect.to_string());
        let n = self.redirects.lock().unwrap().len();
        let fail = *self.fail.lock().unwrap();
        let app = app.to_string();
        Box::pin(async move {
            if fail { Err("down".to_string()) } else { Ok((format!("https://accounts.example.com/auth?app={app}"), format!("state-{n}"))) }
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
    let dir = scratch(tag);
    let mut users = HashMap::new();
    users.insert(ANA.to_string(), json!({ "user_id": "u1", "username": "ana", "role": "admin" }));
    users.insert(CY.to_string(), json!({ "user_id": "u3", "username": "cy", "role": "user" }));
    let config = Config {
        accounts_addr: accounts(users).await,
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
    public::public_app(env.server.clone(), PublicConfig::new(NAME, true).unwrap(), env.connect.clone()).unwrap()
}

#[derive(Clone)]
struct Spec {
    method: &'static str,
    path: String,
    token: Option<&'static str>,
    cookie: Option<String>,
    body: Option<Value>,
    form: Option<&'static str>,
}

impl Spec {
    fn get(path: &str) -> Spec {
        Spec { method: "GET", path: path.to_string(), token: None, cookie: None, body: None, form: None }
    }
    fn post(path: &str) -> Spec {
        Spec { method: "POST", ..Spec::get(path) }
    }
    fn admin(path: &str) -> Spec {
        Spec { token: Some(ANA), ..Spec::get(&format!("/api/admin/{path}")) }
    }
    fn run(action: &str, inputs: Value, nonce: u32, token: &'static str) -> Spec {
        let body = json!({ "node": N1, "action": action, "inputs": inputs, "nonce": format!("00000000-0000-4000-8000-{nonce:012}") });
        Spec { method: "POST", token: Some(token), body: Some(body), ..Spec::get("/api/admin/run") }
    }
    fn token(mut self, token: &'static str) -> Spec {
        self.token = Some(token);
        self
    }
    fn cookie(mut self, cookie: &str) -> Spec {
        self.cookie = Some(cookie.to_string());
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
    if let Some(token) = spec.token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some(cookie) = &spec.cookie {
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
    let built = public::public_app(env.server.clone(), PublicConfig::new(NAME, false).unwrap(), env.connect.clone());
    assert_eq!(built.err(), Some(WiringError::NameNotServed));
    let env = self::env("wiring-ok", &[NAME]).await;
    assert!(public::public_app(env.server.clone(), PublicConfig::new(NAME, false).unwrap(), env.connect.clone()).is_ok());
}

#[tokio::test]
async fn an_admin_uses_the_admin_actions_alike_on_both_listeners() {
    let env = env("admin", &[NAME]).await;
    let (status, body) = both(&env, &Spec::admin("catalogue")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(json_of(&body)["actions"]["server.start"].is_object());
    // A read, and a change (an invite for a user needs no password): both run, on both.
    assert_eq!(both(&env, &Spec::run("dashboard.summary", json!({}), 1, ANA)).await.0, StatusCode::OK);
    assert_eq!(both(&env, &Spec::run("node.user.invite", json!({ "role": "user", "expires": "1d" }), 2, ANA)).await.0, StatusCode::OK);
    // Each ran once per listener, or neither side's runner was needed: the same count on both.
    let ran = runs(&env);
    assert!(ran >= 2 && ran % 2 == 0, "{ran}");
    assert_eq!(ran, 4, "the read and the change ran once on each listener");
    // Danger asks for the password on both, and nothing ran.
    let (status, body) = both(&env, &Spec::run("node.disable", json!({}), 3, ANA)).await;
    assert_eq!((status, json_of(&body)["risk"].as_str()), (StatusCode::PRECONDITION_REQUIRED, Some("danger")));
    assert_eq!(runs(&env), ran);
    // With the password's token it runs on both.
    for (nonce, side) in [(4, Side::Lan), (5, Side::Public)] {
        let spec = Spec::run("node.disable", json!({}), nonce, ANA).with_step_up();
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
    let read = Spec::run("settings.get", json!({ "section": "web" }), 1, ANA);
    let (lan_read, lan_body, _) = send(&env, Side::Lan, &read).await;
    let (public_read, public_body, _) = send(&env, Side::Public, &read).await;
    assert_eq!((lan_read, lan_body), (public_read, public_body));
    let write = Spec::run("settings.set", settings, 2, ANA);
    let (a, a_body, _) = send(&env, Side::Lan, &write).await;
    let (b, b_body, _) = send(&env, Side::Public, &write).await;
    assert_eq!((a, a_body), (b, b_body));
}

#[tokio::test]
async fn a_risky_action_from_the_internet_asks_for_the_password_and_never_refuses() {
    let env = env("risky", &[NAME]).await;
    let pair = |nonce| Spec::run("signal.pair-code", json!({ "user": "ana", "ttl": "1h" }), nonce, ANA);
    // The LAN page runs it at once; the internet page, like the overlay, asks for the password
    // first (a step-up, not a refusal), and runs it with the token.
    assert_eq!(send(&env, Side::Lan, &pair(1)).await.0, StatusCode::OK);
    let (status, body, _) = send(&env, Side::Public, &pair(2)).await;
    assert_eq!((status, json_of(&body)["stepUp"].as_str()), (StatusCode::PRECONDITION_REQUIRED, Some("required")));
    assert_eq!(runs(&env), 1);
    assert_eq!(send(&env, Side::Public, &pair(3).with_step_up()).await.0, StatusCode::OK);
    assert_eq!(runs(&env), 2);
}

#[tokio::test]
async fn a_non_admins_admin_request_gets_the_same_refusal_on_both_listeners() {
    let env = env("nonadmin", &[NAME]).await;
    for spec in [
        Spec::admin("catalogue").token(CY),
        Spec::admin("nodes").token(CY),
        Spec::admin("no-such-thing").token(CY),
        Spec::run("dashboard.summary", json!({}), 1, CY),
        Spec::run("node.disable", json!({}), 2, CY).with_step_up(),
    ] {
        let (status, body) = both(&env, &spec).await;
        assert_eq!((status, body.as_str()), (StatusCode::NOT_FOUND, "Not found.\n"), "{}", spec.path);
    }
    // No token, a token the accounts service does not know, and a cookie are not admin credentials.
    let owner = owner_cookie(&env).await;
    for spec in [Spec::admin("catalogue").token("unknown.token"), Spec { token: None, ..Spec::admin("catalogue") }, Spec { token: None, ..Spec::admin("catalogue") }.cookie(&owner)] {
        assert_eq!(both(&env, &spec).await.0, StatusCode::NOT_FOUND);
    }
    assert_eq!(runs(&env), 0);
}

#[tokio::test]
async fn pairing_a_new_device_works_from_a_signed_in_session_on_both_listeners() {
    let env = env("pair", &[NAME]).await;
    let owner = owner_cookie(&env).await;
    // The Devices page's pair action answers a code for a signed-in session, on both; with no
    // session it answers 401 on both.
    let pair = || Spec { form: Some(""), ..Spec::post("/devices/pair") };
    for side in [Side::Lan, Side::Public] {
        let (status, page, _) = send(&env, side, &pair().cookie(&owner)).await;
        assert_eq!(status, StatusCode::OK, "{side:?}");
        assert!(page.contains("action=\"/devices/revoke\"") || page.contains("code"), "{side:?}");
        assert_eq!(send(&env, side, &pair()).await.0, StatusCode::UNAUTHORIZED, "{side:?}");
    }
    assert_eq!(both(&env, &Spec::get("/devices")).await.0, StatusCode::UNAUTHORIZED);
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
