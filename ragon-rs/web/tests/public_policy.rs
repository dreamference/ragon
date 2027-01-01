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
use ragon_web_server::apps_connect::{ConnectService, ConnectState, Failure, MAX_PENDING, Reply};
use ragon_web_server::auth;
use ragon_web_server::public::{self, ClientAddr, NoSignIn, PublicAuth, PublicConfig, WiringError};
use ragon_web_server::server::{self, Config, Server};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

const NAME: &str = "node.example.org";
const N1: &str = "11111111-1111-4111-8111-111111111111";
/// The node's name on its network.
const NODE: &str = "buildbox";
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
    // A UNIX socket path holds 103 bytes on macOS, which its per-user temp directory leaves too little
    // room for, so the scratch sits in /tmp wherever there is one.
    let base = if cfg!(windows) || !std::path::Path::new("/tmp").is_dir() {
        std::env::temp_dir()
    } else {
        std::path::PathBuf::from("/tmp")
    };
    let dir = base.join(format!("pw8-{tag}-{}", auth::random_hex(16)));
    std::fs::create_dir(&dir).unwrap();
    Scratch(dir)
}

/// A stand-in for the public sign-in (a later row): the page's own cookie, and nothing else.
struct PublicSession;

impl PublicAuth for PublicSession {
    fn verified_session(&self, request: &axum::extract::Request) -> Option<public::VerifiedSession> {
        let mut matches = request.headers().get_all(header::COOKIE).iter().filter_map(|value| value.to_str().ok())
            .flat_map(|text| text.split(';').map(str::trim))
            .filter_map(|part| match part {
                PUBLIC_COOKIE => Some((part, ADMIN_TOKEN)),
                MEMBER_COOKIE => Some((part, MEMBER_TOKEN)),
                STALE_COOKIE => Some((part, "unknown.token")),
                _ => None,
            });
        let (cookie, bearer) = matches.next()?;
        if matches.next().is_some() { return None; }
        public::VerifiedSession::new(&auth::sha256_hex(cookie), bearer)
    }
    /// A socket held to nothing but the public message size: the sign-in's own holds are
    /// tests/public_signin_ws.rs's.
    fn socket(&self, _request: &axum::extract::Request) -> Option<public::PublicSocket> {
        Some(public::PublicSocket { message_max: 1 << 20, check: Arc::new(|| Box::pin(async { true })), ended: Box::pin(std::future::pending()), session_gone: Arc::new(|| false), turns: Arc::new(FreeTurns) })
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
                    Some(profile) if head.starts_with("GET /internal/admin/identity ") => ("200 OK", profile.to_string()),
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

/// A stand-in Google service: hands out states, notes what it was given and for whom.
#[derive(Default)]
struct Google {
    started: Mutex<Vec<String>>,
    completed: Mutex<Vec<(String, String)>>,
    fail: Mutex<Option<Failure>>,
    next_url: Mutex<Option<String>>,
}

impl ConnectService for Google {
    fn begin<'a>(&'a self, authorization: &'a str, app: &'a str) -> Reply<'a, String> {
        self.started.lock().unwrap().push(authorization.to_string());
        let n = self.started.lock().unwrap().len();
        let fail = *self.fail.lock().unwrap();
        let url = self.next_url.lock().unwrap().take().unwrap_or_else(|| format!("https://accounts.example.com/auth?app={app}&state=state-{n}"));
        Box::pin(async move { fail.map_or(Ok(url), Err) })
    }
    fn complete<'a>(&'a self, _authorization: &'a str, state: &'a str, code: &'a str) -> Reply<'a, ()> {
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
    let config = Config {
        accounts_addr: accounts(users, oversized_chunked).await,
        public_names: public_names.iter().map(|name| name.to_string()).collect(),
        lan_names: ["192.168.1.2", NODE, &format!("{NODE}.local")].map(String::from).to_vec(),
        ..Config::for_test(&dir.0, dir.0.join("home"), 3100)
    };
    let server = Server::new(config).unwrap();
    // The node serves its network over HTTPS (cli.rs says so once the certificate is loaded).
    // Its name is the certificate's, not the machine's these tests run on (tracker #4025).
    if tag != "no-https" {
        let names = ragon_web_server::node_tls::names(if tag == "no-name" { "" } else { NODE }, None);
        ragon_web_server::node_tls::ensure(&dir.0.join("tls"), NODE, &names).unwrap();
        server.set_node_ca_dir(dir.0.join("tls"));
    }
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
    let connect = ConnectState::new(google.clone(), Arc::new(|| false));
    Env { server, runs, google, connect, _dir: dir }
}

fn lan(env: &Env) -> Router {
    server::router(env.server.clone())
}

fn public_app(env: &Env) -> Router {
    public::public_app(env.server.clone(), PublicConfig::new(NAME, true).unwrap(), env.connect.clone(), Arc::new(PublicSession)).unwrap()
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
    /// What the page sends after the person pasted `pasted`.
    fn pasted(app: &str, pasted: &str) -> Spec {
        Spec { body: Some(json!({ "app": app, "pasted": pasted })), ..Spec::post("/api/apps/complete").public_only(PUBLIC_COOKIE) }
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
    /// The confirmation a destructive action carries (the page's confirm dialog): its action, node and target.
    fn confirmed(mut self) -> Spec {
        let action = self.body.as_ref().unwrap()["action"].clone();
        self.body.as_mut().unwrap()["confirm"] = json!({ "action": action, "nodeId": N1, "target": N1 });
        self
    }
    /// `confirmed`, of an action whose target is a person.
    fn confirmed_for(self, name: &str) -> Spec {
        let mut spec = self.confirmed();
        spec.body.as_mut().unwrap()["confirm"]["target"] = json!(name);
        spec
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
    format!("{}={}", auth::SESSION_COOKIE, env.server.mint_internal_session())
}

#[tokio::test]
async fn the_application_is_not_built_for_a_name_the_server_does_not_serve() {
    let env = env("wiring", &[]).await;
    let built = public::public_app(env.server.clone(), PublicConfig::new(NAME, false).unwrap(), env.connect.clone(), Arc::new(PublicSession));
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
    let (status, body) = both(&env, &Spec::run("node.disable", json!({}), 3, ADMIN_TOKEN).confirmed()).await;
    assert_eq!((status, json_of(&body)["risk"].as_str()), (StatusCode::PRECONDITION_REQUIRED, Some("danger")));
    assert_eq!(runs(&env), ran);
    // With the password's token it runs on both.
    for (nonce, side) in [(4, Side::Lan), (5, Side::Public)] {
        let spec = Spec::run("node.disable", json!({}), nonce, ADMIN_TOKEN).confirmed().with_step_up();
        let (mut status, mut body, _) = send(&env, side, &spec).await;
        // A danger action is rate limited per credential (the earlier refused try counted): wait out the stated pause once.
        if status == StatusCode::TOO_MANY_REQUESTS {
            let wait = json_of(&body)["retryAfter"].as_u64().unwrap_or(2);
            tokio::time::sleep(std::time::Duration::from_secs(wait + 1)).await;
            (status, body, _) = send(&env, side, &spec).await;
        }
        assert_eq!(status, StatusCode::OK, "{side:?} {body}");
    }
    assert_eq!(runs(&env), ran + 2);
}

/// Answers an invite or a reset as the accounts runner does.
struct Links(Arc<Mutex<Vec<RunRequest>>>);

impl Runner for Links {
    fn run(&self, request: RunRequest) -> Boxed<RunAnswer> {
        self.0.lock().unwrap().push(request);
        Box::pin(async { RunAnswer::Done { result: json!({ "ok": true, "summary": "done", "once": { "link": "/invite#token=one-time" } }) } })
    }
}

fn links(env: &Env) {
    let runs = env.runs.clone();
    env.server.admin.set_parts(move |parts| parts.runner = Arc::new(Links(runs)));
}

fn invite_and_reset(nonce: u32) -> [Spec; 2] {
    [
        Spec::run("node.user.invite", json!({ "role": "user", "expires": "1d" }), nonce, ADMIN_TOKEN),
        Spec::run("node.user.reset", json!({ "name": "member", "handOver": true }), nonce + 1, ADMIN_TOKEN).confirmed_for("member").with_step_up(),
    ]
}

/// `send`, again after the pause that a danger action's limit names.
async fn send_waiting(env: &Env, side: Side, spec: &Spec) -> (StatusCode, String) {
    let (status, body, _) = send(env, side, spec).await;
    if status != StatusCode::TOO_MANY_REQUESTS {
        return (status, body);
    }
    tokio::time::sleep(std::time::Duration::from_secs(json_of(&body)["retryAfter"].as_u64().unwrap_or(2) + 1)).await;
    let (status, body, _) = send(env, side, spec).await;
    (status, body)
}

/// The link that Admin shows is the node's HTTPS address on its network, from the internet page (whose
/// visitors must be signed in, #3907) and from a page opened over plain HTTP (#3912) alike.
#[tokio::test]
async fn a_link_made_in_admin_is_one_a_person_without_an_account_can_open_over_https() {
    let env = env("links", &[NAME]).await;
    links(&env);
    let expected = format!("https://{NODE}.local:3100/invite#token=one-time");
    for (nonce, side) in [(1, Side::Lan), (11, Side::Public)] {
        for spec in invite_and_reset(nonce) {
            let (status, body) = send_waiting(&env, side, &spec).await;
            assert_eq!(status, StatusCode::OK, "{side:?} {body}");
            assert_eq!(json_of(&body)["result"]["once"]["link"], expected.as_str(), "{side:?} {body}");
        }
    }
    // Signed out, the internet page keeps the person out and the link's own server lets them in.
    assert_eq!(send(&env, Side::Public, &Spec::get("/invite")).await.0, StatusCode::UNAUTHORIZED);
    let mut request = Request::builder().uri("/invite").header(header::HOST, LAN_HOST).body(Body::empty()).unwrap();
    let peer = ragon_web_server::tls::Peer { address: "192.168.1.9:50000".parse().unwrap(), interface: None, tls: true };
    request.extensions_mut().insert(ConnectInfo(peer));
    let app = lan(&env).layer(axum::middleware::map_request(ragon_web_server::tls::peer_as_socket_addr));
    assert_eq!(app.oneshot(request).await.unwrap().status(), StatusCode::OK);
}

#[tokio::test]
async fn admin_makes_no_link_when_the_node_has_no_address_to_give() {
    for (tag, code, why) in [("no-https", "no_link_certificate", "certificate"), ("no-name", "no_link_name", "no usable network name matching its certificate")] {
        let env = env(tag, &[NAME]).await;
        links(&env);
        for (nonce, side) in [(1, Side::Lan), (11, Side::Public)] {
            for spec in invite_and_reset(nonce) {
                let (status, body) = send_waiting(&env, side, &spec).await;
                assert_eq!(status, StatusCode::CONFLICT, "{tag} {side:?} {body}");
                let said = json_of(&body);
                assert_eq!(said["refused"], code, "{body}");
                let sentence = said["error"].as_str().unwrap();
                assert!(sentence.contains("HTTPS") && sentence.contains(why), "{body}");
                if code == "no_link_name" {
                    assert!(sentence.contains("host name"), "{body}");
                }
            }
        }
        assert_eq!(runs(&env), 0, "an invite that no one can get was made");
        // A reset that goes to the person's chat shows the admin no link, so no address is needed.
        let chat = Spec::run("node.user.reset", json!({ "name": "member", "channel": "0123456789abcdef" }), 21, ADMIN_TOKEN).confirmed_for("member").with_step_up();
        assert_eq!(send_waiting(&env, Side::Lan, &chat).await.0, StatusCode::OK);
    }
}

/// An HTTPS front whose requests do not say so gets no invite page (#3912), so Admin gives out the
/// node's own address there, or says what the proxy must send.
#[tokio::test]
async fn a_link_goes_to_the_address_of_a_front_only_while_the_front_says_it_uses_https() {
    for (tag, protocol, origin, expected) in [
        ("front-says", Some("https"), "https", Ok(format!("https://{NAME}/invite#token=one-time"))),
        ("front-silent", None, "https", Ok(format!("https://{NODE}.local:3100/invite#token=one-time"))),
        ("front-plain", Some("http"), "https", Ok(format!("https://{NODE}.local:3100/invite#token=one-time"))),
        ("front-app", None, "app", Ok(format!("https://{NODE}.local:3100/invite#token=one-time"))),
        ("no-https", None, "https", Err("no_link_proxy")),
    ] {
        for tls in [false, true] {
            let env = env(tag, &[NAME]).await;
            links(&env);
            let [invite, _] = invite_and_reset(1);
            let origin = if origin == "app" { "app://-".to_string() } else { format!("https://{NAME}") };
            let mut request = Request::builder().method("POST").uri(&invite.path).header(header::HOST, NAME).header(header::ORIGIN, origin)
                .header(header::CONTENT_TYPE, "application/json").header(header::AUTHORIZATION, format!("Bearer {ADMIN_TOKEN}")).header("x-forwarded-for", "192.168.1.9");
            if let Some(protocol) = protocol {
                request = request.header("x-forwarded-proto", protocol);
            }
            let mut request = request.body(Body::from(invite.body.as_ref().unwrap().to_string())).unwrap();
            request.extensions_mut().insert(ConnectInfo(SocketAddr::new("127.0.0.1".parse().unwrap(), 50000)));
            request.extensions_mut().insert(ragon_web_server::tls::Encrypted(tls));
            let response = lan(&env).oneshot(request).await.unwrap();
            let status = response.status();
            let body = String::from_utf8(axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
            match expected {
                Ok(ref link) => assert_eq!((status, json_of(&body)["result"]["once"]["link"].as_str()), (StatusCode::OK, Some(link.as_str())), "{tag} {body}"),
                Err(code) => assert_eq!((status, json_of(&body)["refused"].as_str(), runs(&env)), (StatusCode::CONFLICT, Some(code), 0), "{tag} {body}"),
            }
        }
    }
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
async fn oversized_connector_values_are_refused_before_contacting_the_provider() {
    let env = env("query-limit", &[NAME]).await;
    let path = format!("/api/apps/connect?app=gmail&extra={}", "x".repeat(8192));
    let spec = Spec::post(&path).public_only(PUBLIC_COOKIE);
    assert_eq!(send(&env, Side::Public, &spec).await.0, StatusCode::BAD_REQUEST);
    assert!(env.google.started.lock().unwrap().is_empty());
    let begin = Spec::post("/api/apps/connect?app=gmail").public_only(PUBLIC_COOKIE);
    assert_eq!(send(&env, Side::Public, &begin).await.0, StatusCode::OK);
    let pasted = "http://localhost:8767/?state=state-1&code=sample";
    for extra in [8192, 20_000] {
        let oversized = Spec::pasted("gmail", &format!("{pasted}&extra={}", "x".repeat(extra)));
        assert_eq!(send(&env, Side::Public, &oversized).await.0, StatusCode::BAD_REQUEST);
        assert!(env.google.completed.lock().unwrap().is_empty(), "the provider saw a completion of {extra} bytes too many");
    }
    assert_eq!(send(&env, Side::Public, &Spec::pasted("gmail", pasted)).await.0, StatusCode::OK);
}

#[tokio::test]
async fn unusable_sign_in_addresses_are_not_returned_or_remembered() {
    let long = format!("https://example.org/?state=state-1&x={}", "x".repeat(8192));
    let addresses = [
        long.as_str(), "http://accounts.example.com/auth?state=state-1", "javascript:alert(1)?state=state-1", "//accounts.example.com/auth?state=state-1",
        "HTTPS://accounts.example.com/auth?state=state-1", "ftp://accounts.example.com/?state=state-1", "https://accounts.example.com/auth",
    ];
    for (i, bad) in addresses.into_iter().enumerate() {
        let env = env(&format!("bad-url-{i}"), &[NAME]).await;
        *env.google.next_url.lock().unwrap() = Some(bad.to_string());
        let spec = Spec::post("/api/apps/connect?app=gmail").public_only(PUBLIC_COOKIE);
        let (status, body, _) = send(&env, Side::Public, &spec).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{bad}");
        assert!(!body.contains(bad) && !body.contains("url"), "{bad}");
        // The state was never remembered, so nothing pasted reaches the service.
        for pasted in ["http://localhost:8767/?state=state-1&code=sample", "sample"] {
            assert_eq!(send(&env, Side::Public, &Spec::pasted("gmail", pasted)).await.0, StatusCode::BAD_REQUEST, "{bad}");
        }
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

#[tokio::test]
async fn pairing_is_gone_on_both_listeners_even_for_a_signed_in_session() {
    let env = env("pair", &[NAME]).await;
    let owner = owner_cookie(&env).await;
    // A password sign-in replaced the Devices page and its pair action: no route answers them.
    let pair = || Spec { form: Some(""), ..Spec::post("/devices/pair") };
    for side in [Side::Lan, Side::Public] {
        let (status, page, _) = send(&env, side, &pair().cookie(&owner)).await;
        assert_ne!(status, StatusCode::OK, "{side:?}");
        assert!(!page.contains("class=\"code\""), "{side:?}");
        assert_eq!(send(&env, side, &pair()).await.0, StatusCode::UNAUTHORIZED, "{side:?}");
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
        ("POST", "/api/apps/connect?app=gmail"), ("POST", "/api/apps/complete"), ("GET", "/apps/callback?state=a&code=b"), ("GET", "/api/airgapped"), ("GET", "/ws"), ("POST", "/api/upload?thread=t&kind=file"),
        ("GET", "/api/admin/catalogue"), ("GET", "/forge/"), ("GET", "/account"),
    ];
    for (method, path) in routes {
        let base = Spec { method, form: (method == "POST").then_some(""), ..Spec::get(path) };
        // The same cookies open the LAN page's routes (the LAN is unchanged) ...
        if path == "/healthz" {
            assert_eq!(send(&env, Side::Lan, &base.clone().cookie(&owner)).await.0, StatusCode::OK);
            // A paired browser's cookie opens nothing, not even here.
            assert_eq!(send(&env, Side::Lan, &Spec { cookie: Some(device.clone()), ..base.clone() }).await.0, StatusCode::UNAUTHORIZED);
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
    // cookie is dropped before the routes see it, so a route is judged on the session alone.
    let both_kinds = Spec::get("/api/airgapped").public_only(&format!("{owner}; {PUBLIC_COOKIE}"));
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
    for (method, path) in [("GET", "/"), ("GET", "/healthz"), ("GET", "/devices"), ("GET", "/api/airgapped"), ("GET", "/images/x.png"), ("GET", "/forge/"), ("POST", "/api/transcribe"), ("POST", "/api/apps/connect?app=gmail"), ("POST", "/api/apps/complete")] {
        let spec = Spec { method, ..Spec::get(path) };
        let (status, _, headers) = send(&env, Side::Public, &spec).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        assert!(headers.get(header::CONTENT_SECURITY_POLICY).is_some(), "{path}");
    }
}

#[tokio::test]
async fn an_app_is_connected_by_what_the_session_that_started_it_pastes() {
    let env = env("apps", &[NAME]).await;
    let connect = |app: &str| Spec::post(&format!("/api/apps/connect?app={app}")).public_only(PUBLIC_COOKIE);
    // An unknown app and a service that is down are refused with fixed answers.
    assert_eq!(send(&env, Side::Public, &connect("mail")).await.0, StatusCode::BAD_REQUEST);
    for (failure, status) in [(Failure::NoCredential, StatusCode::SERVICE_UNAVAILABLE), (Failure::Service, StatusCode::BAD_GATEWAY)] {
        *env.google.fail.lock().unwrap() = Some(failure);
        assert_eq!(send(&env, Side::Public, &connect("gmail")).await.0, status);
    }
    *env.google.fail.lock().unwrap() = None;
    let (status, body, _) = send(&env, Side::Public, &connect("drive")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_of(&body)["url"], "https://accounts.example.com/auth?app=drive&state=state-3");
    assert_eq!(env.google.started.lock().unwrap().last(), Some(&format!("Bearer {ADMIN_TOKEN}")), "the session's own credential is used");
    // Another session, another App, another state and an address of another place reach nothing.
    let back = "http://localhost:8767/?state=state-3&code=abc123";
    let others = [
        Spec::pasted("drive", back).public_only(MEMBER_COOKIE), Spec::pasted("drive", "abc123").public_only(MEMBER_COOKIE), Spec::pasted("gmail", back),
        Spec::pasted("drive", "http://localhost:8767/?state=nope&code=abc123"), Spec::pasted("drive", "http://localhost:8767/?code=abc123"),
        Spec::pasted("drive", "https://evil.example.net/?state=state-3&code=abc123"), Spec::pasted("drive", ""), Spec::pasted("mail", back),
    ];
    for other in others {
        let (status, body, _) = send(&env, Side::Public, &other).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{:?}", other.body);
        assert!(!body.contains("abc123") && !body.contains("state-3"), "{body}");
    }
    assert!(env.google.completed.lock().unwrap().is_empty());
    // None of them spent the request; what belongs to it does, once.
    assert_eq!(send(&env, Side::Public, &Spec::pasted("drive", back)).await.0, StatusCode::OK);
    assert_eq!(env.google.completed.lock().unwrap().clone(), vec![("state-3".to_string(), "abc123".to_string())]);
    assert_eq!(send(&env, Side::Public, &Spec::pasted("drive", back)).await.0, StatusCode::BAD_REQUEST);
    // The code alone is enough in the session that started the request.
    assert_eq!(send(&env, Side::Public, &connect("gmail")).await.0, StatusCode::OK);
    assert_eq!(send(&env, Side::Public, &Spec::pasted("gmail", " 4/0Ab ")).await.0, StatusCode::OK);
    assert_eq!(env.google.completed.lock().unwrap().last(), Some(&("state-4".to_string(), "4/0Ab".to_string())));
}

#[tokio::test]
async fn the_connect_routes_keep_the_transport_checks_and_are_not_on_the_lan() {
    let env = env("apps-limits", &[NAME]).await;
    // A wrong Host or a foreign Origin on the public listener is 403 before anything else.
    for path in ["/api/apps/connect?app=gmail", "/api/apps/complete"] {
        for (host, origin) in [(NAME, "https://evil.example.net"), ("other.example.org", "https://other.example.org")] {
            let mut request = Request::builder().method("POST").uri(path).header(header::HOST, host).header(header::COOKIE, PUBLIC_COOKIE)
                .header(header::ORIGIN, origin).body(Body::empty()).unwrap();
            request.extensions_mut().insert(ClientAddr("203.0.113.9:40000".parse().unwrap()));
            assert_eq!(public_app(&env).oneshot(request).await.unwrap().status(), StatusCode::FORBIDDEN, "{path} {host}");
        }
        let owner = owner_cookie(&env).await;
        assert_ne!(send(&env, Side::Lan, &Spec::post(path).cookie(&owner)).await.0, StatusCode::OK, "{path}");
    }
    assert!(env.google.started.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_full_table_of_waiting_connects_refuses_the_next() {
    let env = env("apps-full", &[NAME]).await;
    for i in 0..MAX_PENDING {
        assert!(env.connect.remember(&format!("session-{i}"), "calendar", "waiting"));
    }
    let spec = Spec::post("/api/apps/connect?app=calendar").public_only(PUBLIC_COOKIE);
    let (status, body, _) = send(&env, Side::Public, &spec).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(!body.contains("url"), "{body}");
    // The refused start left nothing behind.
    assert_eq!(send(&env, Side::Public, &Spec::pasted("calendar", "sample")).await.0, StatusCode::BAD_REQUEST);
    assert!(env.google.completed.lock().unwrap().is_empty());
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

/// PW10: on the internet page a signed-in tab lists sessions, attaches to one, answers an approval and
/// interrupts a turn, over the public listener and its own session; this machine's cookie does none of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_public_session_lists_attaches_approves_and_interrupts() {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let env = env("pw10", &[NAME]).await;
    let owner = owner_cookie(&env).await;
    let socket = env.server.config.socket.clone();
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    // A stand-in app-server: it asks for an approval when a session is attached, and answers every request.
    let listener = ragon_web_server::app_server::TestListener::bind(&socket).unwrap();
    let (frames, mut received) = tokio::sync::mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move {
        while let Ok(stream) = listener.accept().await {
            let frames = frames.clone();
            tokio::spawn(async move {
                let mut websocket = tokio_tungstenite::accept_async(stream).await.unwrap();
                while let Some(Ok(Message::Text(text))) = websocket.next().await {
                    let frame: Value = serde_json::from_str(text.as_str()).unwrap();
                    let mut replies = Vec::new();
                    if frame.get("method").is_some() {
                        replies.push(json!({ "id": frame["id"], "result": { "answered": frame["method"] } }));
                    }
                    if frame["method"] == "thread/resume" {
                        replies.push(json!({ "id": "ap-1", "method": "item/commandExecution/requestApproval", "params": { "threadId": "t1", "command": "make" } }));
                    }
                    let _ = frames.send(frame);
                    for reply in replies {
                        websocket.send(Message::Text(reply.to_string().into())).await.unwrap();
                    }
                }
            });
        }
    });
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = tcp.local_addr().unwrap().port();
    let app = public_app(&env);
    tokio::spawn(async move { axum::serve(tcp, app.into_make_service_with_connect_info::<SocketAddr>()).await });
    assert!(tab(port, Side::Public, &owner).await.is_err());

    let (mut sink, mut stream) = tab(port, Side::Public, PUBLIC_COOKIE).await.unwrap();
    // Sends one of the page's messages, and reads until `done` accepts an app-server message.
    async fn relayed(stream: &mut WsStream, done: impl Fn(&Value) -> bool) -> Value {
        loop {
            let frame = tokio::time::timeout(std::time::Duration::from_secs(10), stream.next()).await.unwrap().unwrap().unwrap();
            if let Message::Text(text) = frame {
                let value: Value = serde_json::from_str(text.as_str()).unwrap();
                if let Some(payload) = value.pointer("/event/payload").filter(|payload| done(payload)) {
                    return payload.clone();
                }
            }
        }
    }
    let frame = |call: u64, message: Value| Message::Text(json!({ "call": call, "message": message }).to_string().into());
    assert!(call(&mut sink, &mut stream, 1, json!({ "type": "work/start" })).await.get("error").is_none());
    let steps = [
        (11, "thread/list", json!({ "limit": 30 })),
        (12, "thread/resume", json!({ "threadId": "t1" })),
        (13, "turn/interrupt", json!({ "threadId": "t1", "turnId": "u1" })),
    ];
    for (id, method, params) in steps {
        let request = json!({ "id": id, "method": method, "params": params });
        sink.send(frame(id, json!({ "type": "work/send", "message": request }))).await.unwrap();
        let answer = relayed(&mut stream, |payload| payload["id"] == json!(id)).await;
        assert_eq!(answer["result"]["answered"], method);
        let got = tokio::time::timeout(std::time::Duration::from_secs(10), received.recv()).await.unwrap().unwrap();
        assert_eq!((&got["method"], &got["params"]), (&json!(method), &params));
        if method == "thread/resume" {
            let asked = relayed(&mut stream, |payload| payload["id"] == "ap-1").await;
            assert_eq!(asked["method"], "item/commandExecution/requestApproval");
            let decision = json!({ "id": "ap-1", "result": { "decision": "accept" }, "seen": { "method": asked["method"], "params": asked["params"], "item": null } });
            assert!(call(&mut sink, &mut stream, 20, json!({ "type": "work/send", "message": decision })).await.get("error").is_none());
            let got = tokio::time::timeout(std::time::Duration::from_secs(10), received.recv()).await.unwrap().unwrap();
            assert_eq!((&got["id"], &got["result"]["decision"]), (&json!("ap-1"), &json!("accept")));
        }
    }
    assert!(received.try_recv().is_err(), "a frame nobody sent reached the app-server");
}

const SHORT: std::time::Duration = std::time::Duration::from_millis(400);

/// The public application behind the public listener's own limits, a request body limit of `SHORT`,
/// with an Ask thread `thr-1` to attach to: the port and the thread's folder.
async fn limited(env: &Env) -> (u16, PathBuf) {
    use ragon_web_server::public_serve::{ServeLimits, serve};
    let root = env.server.ask_root();
    let folder = ragon_web_server::ask::new_folder(&root).unwrap();
    ragon_web_server::ask::link_thread(&root, "thr-1", &folder).unwrap();
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = tcp.local_addr().unwrap().port();
    let app = public_app(env);
    tokio::spawn(serve(tcp, app, ServeLimits { body: SHORT, ..ServeLimits::default() }, std::future::pending()));
    (port, folder)
}

/// Opens an upload of `length` bytes and sends its head.
async fn upload(port: u16, uri: &str, length: usize) -> tokio::net::TcpStream {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let head = format!(
        "POST {uri} HTTP/1.1\r\nHost: {NAME}\r\nOrigin: https://{NAME}\r\nCookie: {PUBLIC_COOKIE}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream
}

async fn whole_answer(stream: &mut tokio::net::TcpStream) -> String {
    let mut got = Vec::new();
    let _ = tokio::time::timeout(SHORT * 50, stream.read_to_end(&mut got)).await.expect("the page held the connection open");
    String::from_utf8_lossy(&got).into_owned()
}

/// Waits until `folder` holds `count` files.
async fn holds(folder: &std::path::Path, count: usize) {
    let files = || std::fs::read_dir(folder).unwrap().count();
    for _ in 0..200 {
        if files() == count {
            return;
        }
        tokio::time::sleep(SHORT / 8).await;
    }
    panic!("{} files in the thread's folder, not {count}", files());
}

/// #1498: the limit is on the time without progress, not on the whole of a signed-in person's upload.
#[tokio::test]
async fn a_slow_upload_of_a_signed_in_person_that_keeps_arriving_finishes() {
    let env = env("slow-upload", &[NAME]).await;
    let (port, folder) = limited(&env).await;
    let mut stream = upload(port, "/api/upload?thread=thr-1&name=slow.bin&kind=file", 20).await;
    let started = std::time::Instant::now();
    for _ in 0..20 {
        tokio::time::sleep(SHORT / 8).await;
        stream.write_all(b"x").await.expect("the page cut an upload that kept arriving");
    }
    assert!(started.elapsed() > SHORT * 2);
    let answer = whole_answer(&mut stream).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert_eq!(std::fs::read(folder.join("slow.bin")).unwrap(), [b'x'; 20]);
}

/// #1498: an upload that is cut, by the limit or by the visitor, leaves no file; the limit says why.
#[tokio::test]
async fn a_cut_upload_leaves_no_file_and_the_answer_says_why() {
    let env = env("cut-upload", &[NAME]).await;
    let (port, folder) = limited(&env).await;
    let before = std::fs::read_dir(&folder).unwrap().count();
    let mut stream = upload(port, "/api/upload?thread=thr-1&name=cut.bin&kind=file", 100).await;
    stream.write_all(b"some").await.unwrap();
    holds(&folder, before + 1).await;
    let answer = whole_answer(&mut stream).await;
    assert!(answer.starts_with("HTTP/1.1 408"), "{answer}");
    assert!(answer.contains("The upload broke off: nothing arrived for"), "{answer}");
    holds(&folder, before).await;

    let mut stream = upload(port, "/api/upload?thread=thr-1&name=left.bin&kind=file", 100).await;
    stream.write_all(b"some").await.unwrap();
    holds(&folder, before + 1).await;
    drop(stream);
    holds(&folder, before).await;
}

/// #1498: a project's file is written the same way and is cut the same way.
#[tokio::test]
async fn a_cut_project_file_leaves_no_file() {
    let env = env("cut-project", &[NAME]).await;
    std::fs::create_dir_all(&env.server.config.state_dir).unwrap();
    std::fs::write(env.server.config.state_dir.join("served-account.json"), r#"{"user_id":"u1","username":"operator"}"#).unwrap();
    let (port, _) = limited(&env).await;
    let body = r#"{"name":"site"}"#;
    let mut made = upload(port, "/api/projects/folder", body.len()).await;
    made.write_all(body.as_bytes()).await.unwrap();
    let made = whole_answer(&mut made).await;
    let made: Value = serde_json::from_str(made.split_once("\r\n\r\n").unwrap().1.trim()).unwrap_or_else(|_| panic!("{made}"));
    let folder = made["path"].as_str().unwrap();
    let before = std::fs::read_dir(folder).unwrap().count();
    let uri = format!("/api/projects/file?folder={}&path=main.rs", folder.replace('/', "%2F"));
    let mut stream = upload(port, &uri, 100).await;
    stream.write_all(b"some").await.unwrap();
    holds(std::path::Path::new(folder), before + 1).await;
    let answer = whole_answer(&mut stream).await;
    assert!(answer.starts_with("HTTP/1.1 408"), "{answer}");
    holds(std::path::Path::new(folder), before).await;
}

/// Places for turns that nothing counts.
struct FreeTurns;

impl ragon_web_server::public::TurnSlots for FreeTurns {
    fn take(&self, _: &str, _: bool) -> Option<u64> {
        Some(0)
    }
    fn give_back(&self, _: u64) {}
    fn named(&self, _: u64, _: &str, _: &str) {}
    fn queued(&self, _: u64) {}
    fn started(&self, _: &str, _: &str) {}
    fn ended(&self, _: &str, _: &str) {}
    fn closed(&self, _: &str) {}
    fn unanswered(&self, _: u64) {}
    fn askable(&self) -> Vec<ragon_web_server::public::Place> {
        Vec::new()
    }
    fn idle(&self, _: &ragon_web_server::public::Place) {}
    fn found(&self, _: &ragon_web_server::public::Place, _: &str) -> bool {
        false
    }
}

/// The access log of the public page names what a change through the Admin REST API was: its id in the
/// registry, never the caller's path (bug #5400).
#[tokio::test]
#[ignore = "bug #5400"]
async fn the_access_log_names_every_change_of_the_admin_rest_api() {
    let env = env("log-names", &[NAME]).await;
    let folder = env._dir.0.join("web-public-log");
    let calls = [
        ("DELETE", "account/sessions", Some("clearSessions")),
        ("POST", "access/pairings", Some("newPair")),
        ("PATCH", "access/devices/secret-device", Some("deviceScope")),
        ("POST", "session/step-ups", Some("stepUp")),
        ("DELETE", "no-such/secret-device", None),
        ("GET", "session", None),
    ];
    for (method, path, _) in calls {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/admin/v1/{path}"))
            .header(header::HOST, NAME)
            .header(header::ORIGIN, format!("https://{NAME}"))
            .header(header::COOKIE, PUBLIC_COOKIE)
            .header(header::CONTENT_TYPE, "application/json")
            .extension(ClientAddr("203.0.113.9:40000".parse().unwrap()))
            .body(Body::from("{}"))
            .unwrap();
        let app = ragon_web_server::public_log::logged(public_app(&env), folder.clone(), None, Default::default());
        app.oneshot(request).await.unwrap();
    }
    let mut rows: Vec<Value> = Vec::new();
    for entry in std::fs::read_dir(&folder).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!text.contains("secret-device"), "{text}");
        rows.extend(text.lines().map(|line| serde_json::from_str::<Value>(line).unwrap()));
    }
    let named: Vec<Option<&str>> = rows.iter().map(|row| row["action"].as_str()).collect();
    assert_eq!(named, calls.map(|(_, _, name)| name), "{rows:?}");
}
