//! PW6: internet sign-in (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §6) against stand-ins: an account
//! store that is a table in memory, a clock and a pause that are counters. No socket, no network, no
//! real account, no waiting.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::Request;
use axum::http::Response;
use axum::http::header;
use axum::routing::any;
use futures::StreamExt as _;
use futures::future::BoxFuture;
use ragon_web_server::public::ClientAddr;
use ragon_web_server::public_limits;
use ragon_web_server::public_session;
use ragon_web_server::public_session::Tokens;
use ragon_web_server::public_signin::Accounts;
use ragon_web_server::public_signin::Grant;
use ragon_web_server::public_signin::Granted;
use ragon_web_server::public_signin::PasswordChange;
use ragon_web_server::public_signin::Upstream;
use ragon_web_server::public_signin::Service;
use ragon_web_server::public_signin::Standing;
use ragon_web_server::public_signin::Timing;
use ragon_web_server::public_signin::Why;
use tower::ServiceExt;

const GOOD: &str = "correct horse battery";

#[derive(Clone)]
struct Account {
    password: String,
    role: String,
    must_change: bool,
    barred: bool,
    epoch: u64,
}

#[derive(Default)]
struct Inner {
    accounts: BTreeMap<String, Account>,
    revoked: Vec<String>,
    /// The first grant-shaped call (real or dummy) waits on this.
    gate: Option<Arc<tokio::sync::Notify>>,
    /// The next revoke waits on this.
    revoke_gate: Option<Arc<tokio::sync::Notify>>,
    /// How many revokes still fail before one succeeds.
    revoke_failures: usize,
    /// The first password change waits on this.
    change_gate: Option<Arc<tokio::sync::Notify>>,
    /// The client address every grant was counted against, in order.
    peers: Vec<IpAddr>,
    session_counts: Vec<(String, usize)>,
    /// Accounts whose right password the listener must refuse (another account than the served one).
    others: Vec<String>,
    /// Refresh tokens whose session the primary ended (a reset, a password change, a revoke there).
    ended: Vec<String>,
    /// Access tokens that have run out: the check renews them.
    expired: Vec<String>,
    /// The primary cannot be asked about a session.
    upstream_down: bool,
    /// The next upstream check waits on this.
    check_gate: Option<Arc<tokio::sync::Notify>>,
    /// How many upstream checks were made.
    checks: usize,
    /// The temporary token set of each password change, for the listener to revoke.
    change_leftovers: usize,
}

/// The stand-in primary. Every grant-shaped call (real or dummy) takes `grant_ms` of fake time.
struct StandIn {
    inner: Mutex<Inner>,
    ms: Arc<AtomicU64>,
    grant_ms: AtomicU64,
    real: AtomicUsize,
    dummy: AtomicUsize,
    changes: AtomicUsize,
    unavailable: std::sync::atomic::AtomicBool,
    seq: AtomicU64,
}

impl StandIn {
    fn new(ms: Arc<AtomicU64>) -> Arc<StandIn> {
        let s = Arc::new(StandIn {
            inner: Mutex::new(Inner::default()),
            ms,
            grant_ms: AtomicU64::new(120),
            real: AtomicUsize::new(0),
            dummy: AtomicUsize::new(0),
            changes: AtomicUsize::new(0),
            unavailable: Default::default(),
            seq: AtomicU64::new(0),
        });
        s.add("ann", GOOD, "user");
        s.add("member", GOOD, "user");
        s.add("root", GOOD, "admin");
        s
    }
    fn add(&self, name: &str, password: &str, role: &str) {
        self.inner.lock().unwrap().accounts.insert(
            name.into(),
            Account { password: password.into(), role: role.into(), must_change: false, barred: false, epoch: 1 },
        );
    }
    fn with(&self, name: &str, f: impl FnOnce(&mut Account)) {
        f(self.inner.lock().unwrap().accounts.get_mut(name).unwrap());
    }
    fn revoked(&self) -> Vec<String> {
        self.inner.lock().unwrap().revoked.clone()
    }
    fn spend(&self) {
        self.ms.fetch_add(self.grant_ms.load(Ordering::SeqCst), Ordering::SeqCst);
    }
}

impl Accounts for StandIn {
    fn standing(&self, account: &str) -> Option<Standing> {
        self.inner.lock().unwrap().accounts.get(account).map(|a| Standing { barred: a.barred, epoch: a.epoch })
    }
    fn grant<'a>(&'a self, addr: IpAddr, account: &'a str, password: &'a str) -> BoxFuture<'a, Grant> {
        Box::pin(async move {
            self.real.fetch_add(1, Ordering::SeqCst);
            self.inner.lock().unwrap().peers.push(addr);
            let gate = self.inner.lock().unwrap().gate.take();
            if let Some(g) = gate {
                g.notified().await;
            }
            self.spend();
            if self.unavailable.load(Ordering::SeqCst) {
                return Grant::Unavailable;
            }
            let n = self.seq.fetch_add(1, Ordering::SeqCst);
            let g = self.inner.lock().unwrap();
            match g.accounts.get(account) {
                Some(a) if a.password == password && g.others.iter().any(|o| o == account) => {
                    Grant::Refused(Tokens { access: format!("access-secret-{n}"), refresh: format!("refresh-secret-{n}") })
                }
                Some(a) if a.password == password => Grant::Granted(Granted {
                    tokens: Tokens { access: format!("access-secret-{n}"), refresh: format!("refresh-secret-{n}") },
                    role: a.role.clone(),
                    must_change: a.must_change,
                }),
                _ => Grant::Denied,
            }
        })
    }
    fn report_sessions<'a>(&'a self, refresh: &'a str, count: usize) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.inner.lock().unwrap().session_counts.push((refresh.to_string(), count));
        })
    }
    fn dummy_grant<'a>(&'a self, _password: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.dummy.fetch_add(1, Ordering::SeqCst);
            let gate = self.inner.lock().unwrap().gate.take();
            if let Some(g) = gate {
                g.notified().await;
            }
            self.spend();
        })
    }
    fn change_password<'a>(&'a self, addr: IpAddr, account: &'a str, old: &'a str, new: &'a str) -> BoxFuture<'a, PasswordChange> {
        Box::pin(async move {
            self.changes.fetch_add(1, Ordering::SeqCst);
            let gate = self.inner.lock().unwrap().change_gate.take();
            if let Some(g) = gate {
                g.notified().await;
            }
            let mut g = self.inner.lock().unwrap();
            g.peers.push(addr);
            let leftover = (g.change_leftovers > 0).then(|| {
                g.change_leftovers -= 1;
                Tokens { access: "access-change".into(), refresh: "refresh-change".into() }
            });
            let changed = match g.accounts.get_mut(account) {
                Some(a) if a.password == old => {
                    a.password = new.into();
                    a.epoch += 1;
                    a.must_change = false;
                    true
                }
                _ => false,
            };
            PasswordChange { changed, leftover }
        })
    }
    fn check<'a>(&'a self, tokens: &'a Tokens) -> BoxFuture<'a, Upstream> {
        Box::pin(async move {
            let gate = self.inner.lock().unwrap().check_gate.take();
            if let Some(g) = gate {
                g.notified().await;
            }
            let mut g = self.inner.lock().unwrap();
            g.checks += 1;
            if g.upstream_down {
                Upstream::Unknown
            } else if g.ended.contains(&tokens.refresh) {
                Upstream::Ended
            } else if g.expired.contains(&tokens.access) {
                Upstream::Renewed(Tokens { access: format!("{}-renewed", tokens.access), refresh: format!("{}-renewed", tokens.refresh) })
            } else {
                Upstream::Alive
            }
        })
    }
    fn revoke<'a>(&'a self, tokens: Tokens) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            let gate = self.inner.lock().unwrap().revoke_gate.take();
            if let Some(g) = gate {
                g.notified().await;
            }
            let mut g = self.inner.lock().unwrap();
            if g.revoke_failures > 0 {
                g.revoke_failures -= 1;
                return false;
            }
            g.revoked.push(tokens.refresh);
            true
        })
    }
}

/// Fake time in milliseconds; a pause advances it and is recorded.
struct FakeTiming {
    ms: Arc<AtomicU64>,
    pauses: Mutex<Vec<u64>>,
}

impl Timing for FakeTiming {
    fn now_ms(&self) -> u64 {
        self.ms.load(Ordering::SeqCst)
    }
    fn sleep_ms(&self, ms: u64) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.pauses.lock().unwrap().push(ms);
            self.ms.fetch_add(ms, Ordering::SeqCst);
        })
    }
}

struct Rig {
    svc: Arc<Service>,
    accts: Arc<StandIn>,
    timing: Arc<FakeTiming>,
    secs: Arc<AtomicU64>,
}

fn rig_with(limits: public_limits::Config, sessions: public_session::Config, floor_ms: u64) -> Rig {
    let ms = Arc::new(AtomicU64::new(0));
    let secs = Arc::new(AtomicU64::new(1_000_000));
    let accts = StandIn::new(ms.clone());
    let timing = Arc::new(FakeTiming { ms, pauses: Mutex::new(Vec::new()) });
    let clock = {
        let secs = secs.clone();
        Arc::new(move || secs.load(Ordering::SeqCst)) as Arc<dyn Fn() -> u64 + Send + Sync>
    };
    let cfg = ragon_web_server::public_signin::Config { floor_ms, ..Default::default() };
    let svc = Service::new(accts.clone(), limits, sessions, cfg, clock, timing.clone()).unwrap();
    Rig { svc, accts, timing, secs }
}

fn rig() -> Rig {
    let limits = public_limits::Config { signin_per_addr_per_min: 10_000, api_per_session_per_min: 10_000, ..Default::default() };
    rig_with(limits, public_session::Config::default(), 500)
}

#[tokio::test]
async fn successful_public_signins_report_the_live_web_session_count() {
    let r = rig();
    let peer = IpAddr::from([192, 0, 2, 1]);
    assert_eq!(r.svc.signin(peer, "ann", GOOD).await.1, Why::Signed);
    assert_eq!(r.svc.signin(peer, "ann", GOOD).await.1, Why::Signed);
    assert_ne!(r.svc.signin(peer, "ann", "a wrong password!").await.1, Why::Signed);
    let primary = r.accts.inner.lock().unwrap();
    let counts: Vec<_> = primary.session_counts.iter().map(|(_, count)| *count).collect();
    assert_eq!(counts, [1, 2]);
    assert!(primary.session_counts.iter().all(|(credential, _)| credential.starts_with("refresh-secret-")));
}

impl Rig {
    fn advance(&self, secs: u64) {
        self.secs.fetch_add(secs, Ordering::SeqCst);
    }
    /// The router with the test's client address taken from the `x-test-addr` header, standing in
    /// for the PROXY header of the real listener.
    fn app(&self) -> Router {
        // `/api/upload`, `/api/json` and `/forge/pack` answer the length of the body they were handed.
        let length = any(|request: axum::extract::Request| async move {
            axum::body::to_bytes(request.into_body(), usize::MAX).await.map_or_else(|_| "broken".to_string(), |b| b.len().to_string())
        });
        let protected = Router::new()
            .route("/thing", any(|| async { "the thing" }))
            .route("/ws", any(|| async { "socket" }))
            .route("/api/json", length.clone())
            .route("/api/upload", length.clone())
            // A machine behind that refuses an upload unread, and one that gives up after a piece.
            .route("/api/projects/file", any(|| async { axum::http::StatusCode::PAYLOAD_TOO_LARGE }))
            .route(
                "/api/transcribe",
                any(|request: axum::extract::Request| async move {
                    let _ = request.into_body().into_data_stream().next().await;
                    axum::http::StatusCode::SERVICE_UNAVAILABLE
                }),
            )
            .route("/forge/{*path}", length);
        with_test_addr(ragon_web_server::public_signin::router(self.svc.clone(), protected))
    }
}

/// `app` behind the client address of the `x-test-addr` header.
fn with_test_addr(app: Router) -> Router {
    app.layer(axum::middleware::from_fn(|mut req: axum::extract::Request, next: axum::middleware::Next| async move {
        let ip: IpAddr = req.headers().get("x-test-addr").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or("198.51.100.1".parse().unwrap());
        req.extensions_mut().insert(ConnectInfo(ClientAddr(SocketAddr::new(ip, 5000))));
        next.run(req).await
    }))
}

struct Got {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Got {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap_or(serde_json::Value::Null)
    }
    fn cookie_id(&self) -> String {
        let c = self.header("set-cookie").expect("a cookie");
        c.split(';').next().unwrap().split_once('=').unwrap().1.to_string()
    }
}

async fn send(app: &Router, req: Request<Body>) -> Got {
    let r: Response<Body> = app.clone().oneshot(req).await.unwrap();
    let status = r.status().as_u16();
    let mut headers: Vec<(String, String)> = r.headers().iter().map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("?").to_string())).collect();
    headers.sort();
    let body = String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
    Got { status, headers, body }
}

fn login_req(addr: &str, user: &str, password: &str) -> Request<Body> {
    Request::post("/auth/login")
        .header("x-test-addr", addr)
        .body(Body::from(serde_json::json!({ "username": user, "password": password }).to_string()))
        .unwrap()
}

async fn login(app: &Router, user: &str, password: &str) -> Got {
    send(app, login_req("198.51.100.1", user, password)).await
}

fn get_with(path: &str, id: &str) -> Request<Body> {
    Request::get(path).header(header::COOKIE, format!("__Host-ragon_session={id}")).body(Body::empty()).unwrap()
}

fn post_with(path: &str, id: &str, csrf: Option<&str>, body: &str) -> Request<Body> {
    let mut b = Request::post(path).header(header::COOKIE, format!("__Host-ragon_session={id}")).header("x-test-addr", "198.51.100.1");
    if let Some(c) = csrf {
        b = b.header("x-ragon-csrf", c);
    }
    b.body(Body::from(body.to_string())).unwrap()
}

async fn signed_in(_r: &Rig, app: &Router, user: &str) -> (String, String) {
    let got = login(app, user, GOOD).await;
    assert_eq!(got.status, 200, "{}", got.body);
    (got.cookie_id(), got.json()["csrf"].as_str().unwrap().to_string())
}

// Detailed refusals and protected events use independent files in the same private directory.
fn audit_lines(folder: &std::path::Path) -> String {
    let mut paths: Vec<_> = folder.read_dir().unwrap().map(|e| e.unwrap().path()).collect();
    paths.sort();
    let mut lines = String::new();
    for path in paths {
        #[cfg(unix)] {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        lines.push_str(&std::fs::read_to_string(path).unwrap());
    }
    lines
}

// ---- the cookie and what the answer carries ----

#[tokio::test]
async fn the_public_log_records_signin_results_without_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("log");
    let app = ragon_web_server::public_log::logged(rig().app(), folder.clone(), None, Default::default());
    let refused = login(&app, "fixture-absent", GOOD).await;
    assert_eq!(refused.status, 401);
    let wrong = login(&app, "member", "incorrect fixture value").await;
    assert_eq!(wrong.status, 401);
    let ok = login(&app, "member", GOOD).await;
    assert_eq!(ok.status, 200);
    let refused = send(&app, post_with("/api/upload", &ok.cookie_id(), None, "")).await;
    assert_eq!(refused.status, 403);
    let lines = audit_lines(&folder);
    let events: Vec<serde_json::Value> = lines.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(events.len(), 4);
    assert_eq!(events[0]["reason"], "UnknownAccount");
    assert_eq!(events[0]["status"], 401);
    assert_eq!(events[1]["reason"], "WrongPassword");
    assert_eq!(events[2]["reason"], "Signed");
    assert_eq!(events[2]["account"], "member");
    assert_eq!(events[3]["account"], "member");
    assert_eq!(events[3]["route"], "/api/upload");
    assert_eq!(events[3]["reason"], "RequestRefused");
    assert!(!lines.contains("incorrect fixture value"));
    assert!(!lines.contains(GOOD));
    assert!(!lines.contains(ok.json()["csrf"].as_str().unwrap()));
    assert!(!lines.contains(ok.header("set-cookie").unwrap().split(';').next().unwrap().split_once('=').unwrap().1));
}

#[cfg(unix)]
#[tokio::test]
async fn the_public_log_notifies_the_monitor_on_a_new_lockout() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("log");
    let monitor = home.path().join("monitor");
    // The stand-in is local to this fixture; the real monitor is never invoked.
    std::fs::write(&monitor, "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$0.receipt\"\n").unwrap();
    std::fs::set_permissions(&monitor, std::fs::Permissions::from_mode(0o700)).unwrap();
    let config = public_limits::Config { pair_failures: 1, account_failures: 1, ..Default::default() };
    let r = rig_with(config, Default::default(), 500);
    let app = ragon_web_server::public_log::logged(r.app(), folder.clone(), Some(monitor), Default::default());
    assert_eq!(login(&app, "member", "incorrect fixture value").await.status, 401);
    assert_eq!(login(&app, "member", GOOD).await.status, 401);
    let text = audit_lines(&folder);
    let rows: Vec<serde_json::Value> = text.lines().map(|s| serde_json::from_str(s).unwrap()).collect();
    assert_eq!(rows.iter().filter(|row| row["lockout"] == true).count(), 1);
    assert!(rows.iter().any(|row| row["reason"] == "Refused(Locked)"));
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let receipt = std::fs::read_to_string(home.path().join("monitor.receipt")).unwrap_or_default();
            if receipt.contains("notice-add") && receipt.contains("web public log --failures") { break; }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }).await.unwrap();
}

#[tokio::test]
async fn a_good_sign_in_sets_one_cookie_with_every_attribute_of_pw_29_and_leaks_no_token() {
    let r = rig();
    let app = r.app();
    let got = login(&app, "ann", GOOD).await;
    assert_eq!(got.status, 200);
    let cookie = got.header("set-cookie").unwrap();
    let mut parts = cookie.split("; ");
    let first = parts.next().unwrap();
    let (name, id) = first.split_once('=').unwrap();
    assert_eq!(name, "__Host-ragon_session");
    assert_eq!(id.len(), 64);
    assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
    let attrs: Vec<&str> = parts.collect();
    assert_eq!(attrs, ["Path=/", "Secure", "HttpOnly", "SameSite=Strict"]);
    assert!(!cookie.to_ascii_lowercase().contains("domain"));
    assert_eq!(got.headers.iter().filter(|(k, _)| k == "set-cookie").count(), 1);
    // No token, in any header or in the body; the CSRF value is not the cookie id.
    let everything = format!("{:?} {}", got.headers, got.body);
    assert!(!everything.contains("secret"), "{everything}");
    let j = got.json();
    assert_eq!(j["username"], "ann");
    assert_eq!(j["must_change"], false);
    assert!(j["csrf"].as_str().unwrap().len() >= 32);
    assert_ne!(j["csrf"].as_str().unwrap(), id);
}

// ---- PW-4, PW-44: uniform answers and timing ----

#[tokio::test]
async fn every_failure_gets_the_same_answer_and_the_same_time_and_one_grant_shaped_call() {
    let r = rig();
    r.accts.add("short", "elevenchars", "user"); // 11 characters
    r.accts.add("barred", GOOD, "user");
    r.accts.with("barred", |a| a.barred = true);
    r.accts.add("empty", "", "user");
    let app = r.app();
    let long_name = "a".repeat(80);
    let cases: Vec<(&str, String, String)> = vec![
        ("wrong password", "ann".into(), "not the password!!".into()),
        ("unknown name", "nobody".into(), GOOD.into()),
        ("barred account", "barred".into(), GOOD.into()),
        ("short password, right one", "short".into(), "elevenchars".into()),
        ("empty password, right one", "empty".into(), "".into()),
        ("empty everything", "".into(), "".into()),
        ("name too long", long_name, GOOD.into()),
        ("service-like name with spaces", "  ".into(), GOOD.into()),
    ];
    let mut answers = Vec::new();
    for (i, (label, user, pw)) in cases.iter().enumerate() {
        let (real0, dummy0) = (r.accts.real.load(Ordering::SeqCst), r.accts.dummy.load(Ordering::SeqCst));
        let t0 = r.timing.now_ms();
        // A different address each time: the answer must not depend on the counters.
        let got = send(&app, login_req(&format!("198.51.100.{}", 10 + i), user, pw)).await;
        let took = r.timing.now_ms() - t0;
        let real = r.accts.real.load(Ordering::SeqCst) - real0;
        let dummy = r.accts.dummy.load(Ordering::SeqCst) - dummy0;
        assert_eq!(real + dummy, 1, "{label}: exactly one grant-shaped call");
        // Only a name and a password the policy lets through reach the real grant.
        assert_eq!(real, usize::from(*label == "wrong password"), "{label}");
        assert_eq!(took, 500, "{label}: every answer takes the floor");
        answers.push((label, got));
    }
    let (first_label, first) = (&answers[0].0, &answers[0].1);
    assert_eq!(first.status, 401);
    assert!(first.header("retry-after").is_none() && first.header("set-cookie").is_none());
    for (label, got) in &answers[1..] {
        assert_eq!((got.status, &got.headers, &got.body), (first.status, &first.headers, &first.body), "{label} differs from {first_label}");
    }
}

#[tokio::test]
async fn the_wrong_password_of_a_real_account_is_the_same_answer_with_a_real_grant() {
    let r = rig();
    let app = r.app();
    let wrong = login(&app, "ann", "not the password!!").await;
    let unknown = login(&app, "nobody", "not the password!!").await;
    assert_eq!((wrong.status, &wrong.headers, &wrong.body), (unknown.status, &unknown.headers, &unknown.body));
    assert_eq!(r.accts.real.load(Ordering::SeqCst), 1);
    assert_eq!(r.accts.dummy.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_policy_failure_is_padded_and_a_slow_grant_is_never_hidden_by_a_sleep() {
    let r = rig();
    let app = r.app();
    r.accts.grant_ms.store(900, Ordering::SeqCst);
    let got = login(&app, "ann", "short").await;
    assert_eq!(got.status, 401);
    // The dummy took 900 ms, above the 500 ms floor: no pause is added.
    assert!(r.timing.pauses.lock().unwrap().is_empty());
    r.accts.grant_ms.store(120, Ordering::SeqCst);
    login(&app, "ann", "short").await;
    assert_eq!(*r.timing.pauses.lock().unwrap(), vec![380]);
}

#[tokio::test]
async fn the_password_minimum_counts_characters_not_bytes() {
    let r = rig();
    r.accts.add("eleven", &"é".repeat(11), "user");
    r.accts.add("twelve", &"é".repeat(12), "user");
    r.accts.add("exact", "abcdefghijkl", "user");
    let app = r.app();
    assert_eq!(login(&app, "eleven", &"é".repeat(11)).await.status, 401);
    assert_eq!(login(&app, "twelve", &"é".repeat(12)).await.status, 200);
    assert_eq!(login(&app, "exact", "abcdefghijkl").await.status, 200);
    assert_eq!(login(&app, "exact", "abcdefghijk").await.status, 401);
}

#[tokio::test]
async fn an_absurdly_long_password_and_a_malformed_body_fail_like_a_wrong_password() {
    let r = rig();
    let app = r.app();
    let wrong = login(&app, "ann", "not the password!!").await;
    let long = login(&app, "ann", &"x".repeat(2000)).await;
    let junk = send(&app, Request::post("/auth/login").header("x-test-addr", "198.51.100.1").body(Body::from("not json")).unwrap()).await;
    let huge = send(&app, Request::post("/auth/login").header("x-test-addr", "198.51.100.1").body(Body::from("x".repeat(100_000))).unwrap()).await;
    let get = send(&app, Request::get("/auth/login").body(Body::empty()).unwrap()).await;
    for g in [&long, &junk, &huge] {
        assert_eq!((g.status, &g.headers, &g.body), (wrong.status, &wrong.headers, &wrong.body));
    }
    assert_eq!(get.status, 401);
    assert!(get.body.is_empty());
}

#[tokio::test]
async fn a_name_is_matched_under_the_key_the_limiter_counts_and_a_cut_name_matches_nothing() {
    let r = rig();
    let app = r.app();
    assert_eq!(login(&app, "  ANN ", GOOD).await.json()["username"], "ann");
    // 64 characters of the real name's prefix plus more must not reach an account whose name is the cut.
    let cut = "b".repeat(64);
    r.accts.add(&cut, GOOD, "user");
    assert_eq!(login(&app, &format!("{cut}zzz"), GOOD).await.status, 401);
    assert_eq!(login(&app, &cut, GOOD).await.status, 200);
}

#[tokio::test]
async fn an_unavailable_primary_is_the_same_failure_as_a_wrong_password() {
    let r = rig();
    let app = r.app();
    let wrong = login(&app, "ann", "not the password!!").await;
    r.accts.unavailable.store(true, Ordering::SeqCst);
    let got = login(&app, "ann", GOOD).await;
    assert_eq!((got.status, &got.headers, &got.body), (wrong.status, &wrong.headers, &wrong.body));
}

// ---- PW-43, PW-45: the limits are wired ----

#[tokio::test]
async fn barred_short_unknown_wrong_and_unanswered_attempts_reach_the_address_limit_at_the_same_count() {
    async fn onset(kind: &str) -> usize {
        let r = rig();
        for i in 0..40 {
            r.accts.add(&format!("u{i}"), GOOD, "user");
            if kind == "barred" {
                r.accts.with(&format!("u{i}"), |a| a.barred = true);
            }
        }
        // An outage of the primary: a real name's grant gets no answer; an invented name never asks.
        r.accts.unavailable.store(kind == "outage", Ordering::SeqCst);
        let app = r.app();
        for i in 0..40 {
            // A new name each time, so only the address counter counts.
            let (user, pw) = match kind {
                "unknown" => (format!("nobody{i}"), GOOD.to_string()),
                "wrong" => (format!("u{i}"), format!("not the password {i}")),
                "short" => (format!("u{i}"), "short".to_string()),
                _ => (format!("u{i}"), GOOD.to_string()),
            };
            if send(&app, login_req("203.0.113.9", &user, &pw)).await.status == 429 {
                return i;
            }
        }
        panic!("{kind}: the address was never refused");
    }
    let a = onset("unknown").await;
    assert!(a > 0 && a < 40);
    for kind in ["wrong", "short", "barred", "outage"] {
        assert_eq!(onset(kind).await, a, "{kind}");
    }
}

#[tokio::test]
async fn an_account_locks_after_its_failures_answers_like_a_wrong_password_and_the_owner_is_told() {
    let r = rig();
    let app = r.app();
    let wrong = login(&app, "ann", "not the password!!").await;
    // Ten failures from ten addresses lock the account (account_failures = 10).
    for i in 0..10 {
        send(&app, login_req(&format!("192.0.2.{}", 20 + i), "ann", "not the password!!")).await;
    }
    let locked = send(&app, login_req("192.0.2.99", "ann", GOOD)).await;
    assert_eq!((locked.status, &locked.headers, &locked.body), (wrong.status, &wrong.headers, &wrong.body));
    assert!(locked.header("set-cookie").is_none());
    // After the lockout the right password signs in and the answer tells the owner.
    r.advance(901);
    let ok = send(&app, login_req("192.0.2.98", "ann", GOOD)).await;
    assert_eq!(ok.status, 200, "{}", ok.body);
    let notice = ok.json()["notice"].as_str().unwrap().to_string();
    assert!(notice.contains("failed internet sign-ins, locked out 15 minutes"), "{notice}");
}

#[tokio::test]
async fn unlock_clears_a_lockout() {
    let r = rig();
    let app = r.app();
    for i in 0..10 {
        send(&app, login_req(&format!("192.0.2.{}", 20 + i), "ann", "not the password!!")).await;
    }
    assert_eq!(send(&app, login_req("192.0.2.99", "ann", GOOD)).await.status, 401);
    assert!(r.svc.unlock("ann"));
    assert_eq!(send(&app, login_req("192.0.2.99", "ann", GOOD)).await.status, 200);
}

#[tokio::test]
async fn an_unlock_also_lifts_a_lockout_at_the_password_change() {
    let r = rig();
    let folder = tempfile::tempdir().unwrap();
    r.svc.keep_in(folder.path()).unwrap();
    let app = r.app();
    let (id, csrf) = signed_in(&r, &app, "ann").await;
    let change = |old: &str| post_with("/auth/password", &id, Some(&csrf), &serde_json::json!({ "old": old, "new": "a brand new password" }).to_string());
    let lock = async || {
        for i in 0..10 {
            send(&app, login_req(&format!("192.0.2.{}", 20 + i), "ann", "not the password!!")).await;
        }
        // Refused before the password is looked at; the status is that of a wrong one (PW-44).
        let locked = send(&app, change(GOOD)).await;
        assert_eq!((locked.status, locked.json()["error"].as_str()), (401, Some("refused")));
    };
    // The request that `ragon-admin web public unlock ann` leaves.
    let requests = folder.path().join(ragon_web_server::public_signin::UNLOCKS);
    let request = requests.join(ragon_web_server::auth::sha256_hex("ann"));
    let unlock = || {
        std::fs::create_dir_all(&requests).unwrap();
        std::fs::write(&request, "").unwrap();
    };
    lock().await;
    unlock();
    assert_eq!(send(&app, change("nope")).await.status, 403, "the old password is checked again");
    assert!(!request.exists(), "an unlock is used once");
    lock().await;
    unlock();
    assert_eq!(send(&app, change(GOOD)).await.status, 200);
}

#[tokio::test]
async fn one_address_trying_many_names_is_refused_before_any_account_locks() {
    let r = rig();
    for n in ["bob", "c1", "c2", "c3"] {
        r.accts.add(n, GOOD, "user");
    }
    let app = r.app();
    // 5 names, 4 wrong guesses each: 20 failures of one address, no name past its own limit.
    for round in 0..4 {
        for n in ["ann", "bob", "c1", "c2", "c3"] {
            assert_eq!(send(&app, login_req("203.0.113.5", n, &format!("guess number {round} wrong"))).await.status, 401);
        }
    }
    // The address is refused (429) and neither account is locked: from elsewhere both sign in.
    assert_eq!(send(&app, login_req("203.0.113.5", "ann", GOOD)).await.status, 429);
    assert_eq!(send(&app, login_req("203.0.113.77", "ann", GOOD)).await.status, 200);
    assert_eq!(send(&app, login_req("203.0.113.78", "bob", GOOD)).await.status, 200);
}

#[tokio::test]
async fn the_sign_in_rate_per_address_is_wired() {
    let limits = public_limits::Config { signin_per_addr_per_min: 3, ..Default::default() };
    let r = rig_with(limits, public_session::Config::default(), 500);
    let app = r.app();
    let mut statuses = Vec::new();
    for _ in 0..5 {
        statuses.push(send(&app, login_req("203.0.113.1", "nobody", "whatever it is")).await.status);
    }
    assert_eq!(statuses, [401, 401, 401, 429, 429]);
}

#[tokio::test]
async fn two_sign_ins_for_one_name_at_once_check_the_password_once() {
    let r = rig();
    let gate = Arc::new(tokio::sync::Notify::new());
    r.accts.inner.lock().unwrap().gate = Some(gate.clone());
    let a = r.svc.clone();
    let first = tokio::spawn(async move { a.signin("198.51.100.1".parse().unwrap(), "ann", GOOD).await });
    // Let the first reach the grant and wait on the gate.
    while r.accts.real.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    let (second, why) = r.svc.signin("198.51.100.2".parse().unwrap(), "ann", GOOD).await;
    assert_eq!((second.status, why), (401, Why::InFlight));
    assert_eq!(r.accts.real.load(Ordering::SeqCst), 1);
    gate.notify_one();
    let (first, why) = first.await.unwrap();
    assert_eq!((first.status, why), (200, Why::Signed));
    // The guard is released: the name can sign in again.
    r.accts.inner.lock().unwrap().gate = None;
    assert_eq!(r.svc.signin("198.51.100.3".parse().unwrap(), "ann", GOOD).await.1, Why::Signed);
}

#[tokio::test]
async fn a_cancelled_sign_in_releases_its_name() {
    let r = rig();
    let gate = Arc::new(tokio::sync::Notify::new());
    r.accts.inner.lock().unwrap().gate = Some(gate);
    let a = r.svc.clone();
    let first = tokio::spawn(async move { a.signin("198.51.100.1".parse().unwrap(), "ann", GOOD).await });
    while r.accts.real.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    first.abort();
    let _ = first.await;
    r.accts.inner.lock().unwrap().gate = None;
    assert_eq!(r.svc.signin("198.51.100.3".parse().unwrap(), "ann", GOOD).await.1, Why::Signed);
}

// ---- PW-34: nothing before sign-in ----

#[tokio::test]
async fn without_a_session_every_route_is_401_with_no_body() {
    let r = rig();
    let app = r.app();
    for path in ["/thing", "/healthz", "/images/x", "/forge/", "/api/transcribe", "/auth/csrf", "/auth/sessions", "/auth/signout", "/ragon/v1/users", "/nonexistent/deep/path", "/index.html", "/auth/signin/x"] {
        let got = send(&app, Request::get(path).body(Body::empty()).unwrap()).await;
        assert_eq!((got.status, got.body.as_str()), (401, ""), "{path}");
        let got = send(&app, Request::post(path).body(Body::empty()).unwrap()).await;
        assert_eq!((got.status, got.body.as_str()), (401, ""), "POST {path}");
    }
    // The address itself sends a person to the sign-in page, with nothing in the answer.
    let got = send(&app, Request::get("/").body(Body::empty()).unwrap()).await;
    assert_eq!((got.status, got.body.as_str()), (303, ""));
    assert_eq!(send(&app, Request::post("/").body(Body::empty()).unwrap()).await.status, 401);
    // The open routes are the page, its two files and the sign-in itself, nothing else.
    assert_eq!(ragon_web_server::public_signin::OPEN_PATHS, ["/auth/signin", "/auth/signin.js", "/auth/signin.css", "/auth/login"]);
    for path in &ragon_web_server::public_signin::OPEN_PATHS[..3] {
        let got = send(&app, Request::get(*path).body(Body::empty()).unwrap()).await;
        assert_eq!(got.status, 200, "{path}");
        assert!(!got.body.contains("ragon_session") && !got.body.to_lowercase().contains("version"), "{path} names nothing");
        assert_eq!(send(&app, Request::post(*path).body(Body::empty()).unwrap()).await.status, 405, "POST {path}");
    }
    // A junk cookie, a cookie of the right shape that is unknown, and a cookie under another name.
    for cookie in ["__Host-ragon_session=zzz", &format!("__Host-ragon_session={}", "ab".repeat(32)), &format!("ragon_session={}", "ab".repeat(32))] {
        let got = send(&app, Request::get("/thing").header(header::COOKIE, cookie).body(Body::empty()).unwrap()).await;
        assert_eq!((got.status, got.body.as_str()), (401, ""));
    }
}

// ---- sessions: lifetimes, sign-out, revocation ----

#[tokio::test]
async fn a_session_reaches_the_protected_routes_and_ends_at_each_lifetime() {
    let r = rig();
    let app = r.app();
    let (id, _) = signed_in(&r, &app, "ann").await;
    assert_eq!(send(&app, get_with("/thing", &id)).await.body, "the thing");
    // Idle: 12 hours with no request.
    r.advance(12 * 3600 - 1);
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 200);
    r.advance(12 * 3600);
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 401);
    assert_eq!(r.accts.revoked().len(), 1);
    // Absolute: 14 days, however active.
    let (id, _) = signed_in(&r, &app, "ann").await;
    for _ in 0..27 {
        r.advance(12 * 3600 - 60);
        assert_eq!(send(&app, get_with("/thing", &id)).await.status, 200);
    }
    r.advance(14 * 86_400 - 27 * (12 * 3600 - 60));
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 401);
    assert_eq!(r.accts.revoked().len(), 2);
}

#[tokio::test]
async fn a_session_nobody_touches_is_revoked_by_the_sweep() {
    let r = rig();
    let app = r.app();
    signed_in(&r, &app, "ann").await;
    assert_eq!(r.svc.sweep().await, 0);
    r.advance(12 * 3600);
    assert_eq!(r.svc.sweep().await, 1);
    assert_eq!(r.accts.revoked().len(), 1);
}

#[tokio::test]
async fn after_sign_out_the_cookie_is_refused_the_refresh_token_is_revoked_and_the_cookie_cleared() {
    let r = rig();
    let app = r.app();
    let (id, csrf) = signed_in(&r, &app, "ann").await;
    // Sign-out is a state change: it needs the token too.
    assert_eq!(send(&app, post_with("/auth/logout", &id, None, "")).await.status, 403);
    let got = send(&app, post_with("/auth/logout", &id, Some(&csrf), "")).await;
    assert_eq!(got.status, 200);
    let clear = got.header("set-cookie").unwrap();
    assert!(clear.starts_with("__Host-ragon_session=;") && clear.contains("Max-Age=0") && clear.contains("Secure") && clear.contains("SameSite=Strict") && !clear.contains("Domain"));
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 401);
    assert_eq!(r.accts.revoked().len(), 1);
    assert!(r.accts.revoked()[0].starts_with("refresh-secret"));
}

#[tokio::test]
async fn a_deny_ends_the_session_at_its_next_request_and_blocks_a_new_sign_in() {
    let r = rig();
    let app = r.app();
    let (id, _) = signed_in(&r, &app, "ann").await;
    r.accts.with("ann", |a| a.barred = true);
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 401);
    assert_eq!(r.accts.revoked().len(), 1);
    assert_eq!(login(&app, "ann", GOOD).await.status, 401);
    // Lifting the bar does not revive the old cookie.
    r.accts.with("ann", |a| a.barred = false);
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 401);
    assert_eq!(login(&app, "ann", GOOD).await.status, 200);
}

#[tokio::test]
async fn a_password_changed_elsewhere_or_a_removed_account_ends_the_session() {
    let r = rig();
    let app = r.app();
    let (id, _) = signed_in(&r, &app, "ann").await;
    r.accts.with("ann", |a| a.epoch += 1);
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 401);
    let (id, _) = signed_in(&r, &app, "root").await;
    r.accts.inner.lock().unwrap().accounts.remove("root");
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 401);
    assert_eq!(r.accts.revoked().len(), 2);
}

#[tokio::test]
async fn the_admin_end_account_ends_every_session_of_the_account_only() {
    let r = rig();
    let app = r.app();
    let (a1, _) = signed_in(&r, &app, "ann").await;
    let (a2, _) = signed_in(&r, &app, "ann").await;
    let (b, _) = signed_in(&r, &app, "root").await;
    assert_eq!(r.svc.end_account("ANN").await, 2);
    assert_eq!(r.accts.revoked().len(), 2);
    for id in [a1, a2] {
        assert_eq!(send(&app, get_with("/thing", &id)).await.status, 401);
    }
    assert_eq!(send(&app, get_with("/thing", &b)).await.status, 200);
}

#[tokio::test]
async fn a_full_store_refuses_the_sign_in_and_revokes_what_the_grant_made() {
    let sessions = public_session::Config { max_sessions: 1, ..Default::default() };
    let limits = public_limits::Config { signin_per_addr_per_min: 10_000, ..Default::default() };
    let r = rig_with(limits, sessions, 500);
    let app = r.app();
    signed_in(&r, &app, "ann").await;
    let got = login(&app, "root", GOOD).await;
    assert_eq!(got.status, 401);
    assert!(got.header("set-cookie").is_none());
    assert_eq!(r.accts.revoked().len(), 1);
}

#[tokio::test]
async fn a_person_lists_and_ends_their_own_sessions_and_nobody_elses() {
    let r = rig();
    let app = r.app();
    let (id1, csrf1) = signed_in(&r, &app, "ann").await;
    let (_id2, _) = signed_in(&r, &app, "ann").await;
    let (idb, csrfb) = signed_in(&r, &app, "root").await;
    let list = send(&app, get_with("/auth/sessions", &id1)).await.json();
    let rows = list["sessions"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows.iter().filter(|s| s["current"] == true).count(), 1);
    let other = rows.iter().find(|s| s["current"] == false).unwrap()["handle"].as_str().unwrap().to_string();
    let mine = rows.iter().find(|s| s["current"] == true).unwrap()["handle"].as_str().unwrap().to_string();
    let del = |id: &str, csrf: &str, h: &str| {
        Request::delete(format!("/auth/sessions/{h}")).header(header::COOKIE, format!("__Host-ragon_session={id}")).header("x-ragon-csrf", csrf).body(Body::empty()).unwrap()
    };
    // Another account's handle is not found, and ends nothing.
    assert_eq!(send(&app, del(&idb, &csrfb, &other)).await.status, 404);
    assert_eq!(send(&app, get_with("/auth/sessions", &id1)).await.json()["sessions"].as_array().unwrap().len(), 2);
    assert_eq!(send(&app, del(&id1, &csrf1, &other)).await.status, 200);
    assert_eq!(r.accts.revoked().len(), 1);
    let ending_mine = send(&app, del(&id1, &csrf1, &mine)).await;
    assert_eq!(ending_mine.status, 200);
    assert!(ending_mine.header("set-cookie").unwrap().contains("Max-Age=0"));
    assert_eq!(send(&app, get_with("/thing", &id1)).await.status, 401);
    assert_eq!(send(&app, get_with("/thing", &idb)).await.status, 200);
    // The list carries no id and no token.
    let l = send(&app, get_with("/auth/sessions", &idb)).await;
    assert!(!l.body.contains(&idb) && !l.body.contains("secret"));
}

// ---- password change (PW-4, PW-31) ----

#[tokio::test]
async fn a_password_change_from_the_internet_needs_twelve_characters_and_ends_every_session() {
    let r = rig();
    let app = r.app();
    let (id, csrf) = signed_in(&r, &app, "ann").await;
    let (id2, _) = signed_in(&r, &app, "ann").await;
    let body = |old: &str, new: &str| serde_json::json!({ "old": old, "new": new }).to_string();
    // Too short: refused before anything changes.
    let short = send(&app, post_with("/auth/password", &id, Some(&csrf), &body(GOOD, "elevenchars"))).await;
    assert_eq!(short.status, 400);
    assert_eq!(r.accts.inner.lock().unwrap().accounts["ann"].password, GOOD);
    // Wrong old password: refused and counted.
    assert_eq!(send(&app, post_with("/auth/password", &id, Some(&csrf), &body("nope", "a brand new password"))).await.status, 403);
    // Needs the token like any state change.
    assert_eq!(send(&app, post_with("/auth/password", &id, None, &body(GOOD, "a brand new password"))).await.status, 403);
    let ok = send(&app, post_with("/auth/password", &id, Some(&csrf), &body(GOOD, "a brand new password"))).await;
    assert_eq!(ok.status, 200);
    assert!(ok.header("set-cookie").unwrap().contains("Max-Age=0"));
    for id in [&id, &id2] {
        assert_eq!(send(&app, get_with("/thing", id)).await.status, 401);
    }
    assert_eq!(r.accts.revoked().len(), 2);
    assert_eq!(login(&app, "ann", "a brand new password").await.status, 200);
}

#[tokio::test]
async fn an_account_that_must_change_its_password_reaches_only_the_change_page() {
    let r = rig();
    r.accts.with("ann", |a| a.must_change = true);
    let app = r.app();
    let got = login(&app, "ann", GOOD).await;
    assert_eq!(got.status, 200);
    assert_eq!(got.json()["must_change"], true);
    let id = got.cookie_id();
    let csrf = got.json()["csrf"].as_str().unwrap().to_string();
    let blocked = send(&app, get_with("/thing", &id)).await;
    assert_eq!(blocked.status, 403);
    assert!(blocked.body.contains("password_change_required"));
    assert_eq!(send(&app, get_with("/auth/sessions", &id)).await.status, 403);
    assert_eq!(send(&app, get_with("/auth/csrf", &id)).await.status, 200);
    let changed = send(&app, post_with("/auth/password", &id, Some(&csrf), &serde_json::json!({ "old": GOOD, "new": "a brand new password" }).to_string())).await;
    assert_eq!(changed.status, 200);
    let (id, _) = {
        let g = login(&app, "ann", "a brand new password").await;
        (g.cookie_id(), ())
    };
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 200);
}

// ---- PW-32: CSRF ----

#[tokio::test]
async fn a_state_change_without_the_session_token_is_a_bare_403_and_a_read_needs_none() {
    let r = rig();
    let app = r.app();
    let (id, csrf) = signed_in(&r, &app, "ann").await;
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 200);
    for method in ["POST", "PUT", "DELETE", "PATCH", "OPTIONS"] {
        let req = |c: Option<&str>| {
            let mut b = Request::builder().method(method).uri("/thing").header(header::COOKIE, format!("__Host-ragon_session={id}"));
            if let Some(c) = c {
                b = b.header("x-ragon-csrf", c);
            }
            b.body(Body::empty()).unwrap()
        };
        for bad in [None, Some("wrong"), Some(""), Some(&csrf[..csrf.len() - 1])] {
            let got = send(&app, req(bad)).await;
            assert_eq!((got.status, got.body.as_str()), (403, ""), "{method} {bad:?}");
        }
        assert_eq!(send(&app, req(Some(&csrf))).await.status, 200, "{method}");
    }
    // The token of another session is no good.
    let (_id2, csrf2) = signed_in(&r, &app, "ann").await;
    let req = Request::post("/thing").header(header::COOKIE, format!("__Host-ragon_session={id}")).header("x-ragon-csrf", csrf2).body(Body::empty()).unwrap();
    assert_eq!(send(&app, req).await.status, 403);
    // The token is readable by the page with a GET (not from a cookie).
    assert_eq!(send(&app, get_with("/auth/csrf", &id)).await.json()["csrf"], csrf.as_str());
}

#[tokio::test]
async fn a_websocket_upgrade_needs_the_token_in_the_header_or_the_subprotocol() {
    let r = rig();
    let app = r.app();
    let (id, csrf) = signed_in(&r, &app, "ann").await;
    let up = |extra: Option<(&str, String)>| {
        let mut b = Request::get("/ws").header(header::COOKIE, format!("__Host-ragon_session={id}")).header(header::UPGRADE, "websocket");
        if let Some((k, v)) = extra {
            b = b.header(k, v);
        }
        b.body(Body::empty()).unwrap()
    };
    assert_eq!(send(&app, up(None)).await.status, 403);
    assert_eq!(send(&app, up(Some(("sec-websocket-protocol", "chat, ragon-csrf.wrong".into())))).await.status, 403);
    assert_eq!(send(&app, up(Some(("sec-websocket-protocol", format!("chat, ragon-csrf.{csrf}"))))).await.status, 200);
    assert_eq!(send(&app, up(Some(("x-ragon-csrf", csrf.clone())))).await.status, 200);
    // The subprotocol is not a carrier for an ordinary state change.
    let req = Request::post("/thing").header(header::COOKIE, format!("__Host-ragon_session={id}")).header("sec-websocket-protocol", format!("ragon-csrf.{csrf}")).body(Body::empty()).unwrap();
    assert_eq!(send(&app, req).await.status, 403);
}

#[tokio::test]
async fn a_cross_site_post_is_refused_by_the_listener_before_it_reaches_the_session_layer() {
    use ragon_web_server::public::PublicConfig;
    let r = rig();
    let app = ragon_web_server::public::public_router(PublicConfig::new("chat.example.org", false).unwrap(), r.app());
    let (id, csrf) = signed_in(&r, &r.app(), "ann").await;
    let post = |origin: Option<&str>| {
        let mut b = Request::post("/thing").header(header::HOST, "chat.example.org").header(header::COOKIE, format!("__Host-ragon_session={id}")).header("x-ragon-csrf", csrf.clone());
        if let Some(o) = origin {
            b = b.header(header::ORIGIN, o);
        }
        b.body(Body::empty()).unwrap()
    };
    assert_eq!(send(&app, post(Some("https://evil.example.com"))).await.status, 403);
    assert_eq!(send(&app, post(Some("https://other.chat.example.org"))).await.status, 403);
    assert_eq!(send(&app, post(None)).await.status, 403);
    assert_eq!(send(&app, post(Some("https://chat.example.org"))).await.status, 200);
}

// ---- the API rate of a session is wired ----

#[tokio::test]
async fn a_session_over_its_request_rate_gets_429() {
    let limits = public_limits::Config { api_per_session_per_min: 3, signin_per_addr_per_min: 10_000, ..Default::default() };
    let r = rig_with(limits, public_session::Config::default(), 500);
    let app = r.app();
    let (id, _) = signed_in(&r, &app, "ann").await;
    let mut s = Vec::new();
    for _ in 0..5 {
        s.push(send(&app, get_with("/thing", &id)).await.status);
    }
    assert_eq!(s, [200, 200, 200, 429, 429]);
}

// ---- configuration fails closed ----

#[test]
fn a_bad_configuration_is_refused_and_the_minimum_cannot_be_lowered() {
    let ms = Arc::new(AtomicU64::new(0));
    let accts = StandIn::new(ms.clone());
    let timing = Arc::new(FakeTiming { ms, pauses: Mutex::new(Vec::new()) });
    let clock = Arc::new(|| 1u64) as Arc<dyn Fn() -> u64 + Send + Sync>;
    let make = |limits: public_limits::Config, sessions: public_session::Config, cfg: ragon_web_server::public_signin::Config| {
        Service::new(accts.clone(), limits, sessions, cfg, clock.clone(), timing.clone()).err()
    };
    let ok = (public_limits::Config::default(), public_session::Config::default(), ragon_web_server::public_signin::Config::default());
    assert!(make(ok.0.clone(), ok.1.clone(), ok.2.clone()).is_none());
    assert!(make(public_limits::Config { account_failures: 0, ..ok.0.clone() }, ok.1.clone(), ok.2.clone()).is_some());
    assert!(make(ok.0.clone(), public_session::Config { idle_secs: 0, ..ok.1.clone() }, ok.2.clone()).is_some());
    assert!(make(ok.0.clone(), ok.1.clone(), ragon_web_server::public_signin::Config { min_password_chars: 11, ..ok.2.clone() }).is_some());
    assert!(make(ok.0.clone(), ok.1.clone(), ragon_web_server::public_signin::Config { min_password_chars: 0, ..ok.2.clone() }).is_some());
    assert!(make(ok.0.clone(), ok.1.clone(), ragon_web_server::public_signin::Config { floor_ms: 0, ..ok.2.clone() }).is_some());
}


// ---- parallel attempts do not tell a real name from an invented one ----

#[tokio::test]
async fn parallel_attempts_at_a_real_and_at_an_invented_name_are_refused_alike() {
    for name in ["ann", "nobody"] {
        let r = rig();
        let gate = Arc::new(tokio::sync::Notify::new());
        r.accts.inner.lock().unwrap().gate = Some(gate.clone());
        let a = r.svc.clone();
        let n = name.to_string();
        let first = tokio::spawn(async move { a.signin("198.51.100.1".parse().unwrap(), &n, "a wrong password!").await });
        while r.accts.real.load(Ordering::SeqCst) + r.accts.dummy.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        // 30 more attempts while the first is being checked: each is refused the same way, none
        // is counted against the address, and whether the name exists changes nothing.
        let mut whys = Vec::new();
        for i in 0..30 {
            let (reply, why) = r.svc.signin(format!("203.0.113.{}", 10 + i).parse().unwrap(), name, "a wrong password!").await;
            assert_eq!(reply.status, 401);
            whys.push(why);
        }
        assert!(whys.iter().all(|w| *w == Why::InFlight), "{name}: {whys:?}");
        gate.notify_one();
        assert_eq!(first.await.unwrap().1, if name == "ann" { Why::WrongPassword } else { Why::UnknownAccount });
    }
}

// ---- revocation is never lost ----

#[tokio::test]
async fn a_revoke_that_fails_is_tried_again_and_never_dropped() {
    let r = rig();
    let app = r.app();
    let (id, csrf) = signed_in(&r, &app, "ann").await;
    r.accts.inner.lock().unwrap().revoke_failures = 2;
    assert_eq!(send(&app, post_with("/auth/logout", &id, Some(&csrf), "")).await.status, 200);
    // The session is gone; its refresh token is still waiting to be revoked.
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 401);
    assert!(r.accts.revoked().is_empty());
    assert_eq!(r.svc.sessions().pending_revocations(), 1);
    // Inside the back-off nothing is asked again; afterwards the second try fails, the third works.
    r.svc.flush_revocations().await;
    assert_eq!(r.svc.sessions().pending_revocations(), 1);
    r.advance(31);
    r.svc.flush_revocations().await;
    assert!(r.accts.revoked().is_empty());
    assert_eq!(r.svc.sessions().pending_revocations(), 1);
    r.advance(31);
    assert_eq!(r.svc.sweep().await, 0);
    assert_eq!(r.accts.revoked().len(), 1);
    assert_eq!(r.svc.sessions().pending_revocations(), 0);
}

#[tokio::test]
async fn a_request_cancelled_while_revoking_loses_no_token() {
    let r = rig();
    let app = r.app();
    signed_in(&r, &app, "ann").await;
    signed_in(&r, &app, "root").await;
    let gate = Arc::new(tokio::sync::Notify::new());
    r.accts.inner.lock().unwrap().revoke_gate = Some(gate);
    r.advance(12 * 3600);
    let svc = r.svc.clone();
    let task = tokio::spawn(async move { svc.sweep().await });
    while r.accts.inner.lock().unwrap().revoke_gate.is_some() {
        tokio::task::yield_now().await;
    }
    // Both tokens are out of the queue, the first revoke is waiting: the client goes away.
    task.abort();
    let _ = task.await;
    assert_eq!(r.svc.sessions().pending_revocations(), 2);
    assert!(r.accts.revoked().is_empty());
    r.svc.flush_revocations().await;
    assert_eq!(r.accts.revoked().len(), 2);
    assert_eq!(r.svc.sessions().pending_revocations(), 0);
}

#[tokio::test]
async fn an_outage_past_the_queue_limit_keeps_every_token_and_holds_new_grants_back() {
    let sessions = public_session::Config { max_sessions: 2, ..Default::default() };
    let limits = public_limits::Config { signin_per_addr_per_min: 10_000, api_per_session_per_min: 10_000, ..Default::default() };
    let r = rig_with(limits, sessions, 500);
    let app = r.app();
    let limit = r.svc.sessions().backlog_limit();
    assert_eq!(limit, 8);
    // The primary does not confirm a revoke.
    r.accts.inner.lock().unwrap().revoke_failures = usize::MAX;
    for _ in 0..limit {
        let (id, csrf) = signed_in(&r, &app, "member").await;
        assert_eq!(send(&app, post_with("/auth/logout", &id, Some(&csrf), "")).await.status, 200);
    }
    assert_eq!(r.svc.sessions().pending_revocations(), limit);
    assert_eq!(r.accts.real.load(Ordering::SeqCst), limit);
    // At the limit no grant is asked for: the sign-in is refused with the usual answer.
    let (refused, why) = r.svc.signin(IpAddr::from([192, 0, 2, 1]), "member", GOOD).await;
    assert_eq!((refused.status, why), (401, Why::RevokeBacklog));
    assert!(refused.set_cookie.is_none());
    assert_eq!(r.accts.real.load(Ordering::SeqCst), limit);
    // Retries during the outage lose nothing.
    for _ in 0..3 {
        r.advance(31);
        r.svc.flush_revocations().await;
    }
    assert_eq!(r.svc.sessions().pending_revocations(), limit);
    // After recovery every token that was issued is revoked, once.
    let gate = Arc::new(tokio::sync::Notify::new());
    {
        let mut primary = r.accts.inner.lock().unwrap();
        primary.revoke_failures = 0;
        primary.revoke_gate = Some(gate.clone());
    }
    r.advance(31);
    let mut flush = Box::pin(r.svc.flush_revocations());
    tokio::select! {
        biased;
        () = &mut flush => panic!("the primary has not confirmed the batch"),
        () = std::future::ready(()) => (),
    }
    let (refused, why) = r.svc.signin(IpAddr::from([192, 0, 2, 1]), "member", GOOD).await;
    assert_eq!((refused.status, why), (401, Why::RevokeBacklog));
    assert!(refused.set_cookie.is_none());
    assert_eq!(r.accts.real.load(Ordering::SeqCst), limit);
    gate.notify_one();
    flush.await;
    let mut got = r.accts.revoked();
    got.sort();
    got.dedup();
    assert_eq!(got.len(), limit);
    assert_eq!(r.svc.sessions().pending_revocations(), 0);
    assert_eq!(login(&app, "member", GOOD).await.status, 200);
}

// ---- password change and sign-in share the account guard ----

#[tokio::test]
async fn a_password_change_in_flight_holds_the_account_guard_against_sign_in_and_a_second_change() {
    let r = rig();
    let app = r.app();
    let (id, csrf) = signed_in(&r, &app, "member").await;
    let (id2, csrf2) = signed_in(&r, &app, "member").await;
    let gate = Arc::new(tokio::sync::Notify::new());
    r.accts.inner.lock().unwrap().change_gate = Some(gate.clone());
    let body = serde_json::json!({ "old": "nope", "new": "a brand new password" }).to_string();
    let (a, b) = (app.clone(), body.clone());
    let first = tokio::spawn(async move { send(&a, post_with("/auth/password", &id, Some(&csrf), &b)).await });
    while r.accts.changes.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    // A second change for the same account is refused before it reaches the primary.
    let second = send(&app, post_with("/auth/password", &id2, Some(&csrf2), &body)).await;
    assert_eq!(second.status, 429);
    assert_eq!(r.accts.changes.load(Ordering::SeqCst), 1);
    // A sign-in for the same name is refused before a grant is asked.
    let real = r.accts.real.load(Ordering::SeqCst);
    let (reply, why) = r.svc.signin(IpAddr::from([192, 0, 2, 9]), "member", GOOD).await;
    assert_eq!((reply.status, why), (401, Why::InFlight));
    assert_eq!(r.accts.real.load(Ordering::SeqCst), real);
    gate.notify_one();
    assert_eq!(first.await.unwrap().status, 403);
    // Released: the next change reaches the primary again.
    assert_eq!(send(&app, post_with("/auth/password", &id2, Some(&csrf2), &body)).await.status, 403);
    assert_eq!(r.accts.changes.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn overlapping_wrong_old_passwords_share_one_failure_budget() {
    let limits = public_limits::Config { pair_failures: 1, account_failures: 1, signin_per_addr_per_min: 10_000, api_per_session_per_min: 10_000, ..Default::default() };
    let r = rig_with(limits, public_session::Config::default(), 500);
    let app = r.app();
    let (id, csrf) = signed_in(&r, &app, "member").await;
    let (id2, csrf2) = signed_in(&r, &app, "member").await;
    let gate = Arc::new(tokio::sync::Notify::new());
    r.accts.inner.lock().unwrap().change_gate = Some(gate.clone());
    let body = serde_json::json!({ "old": "nope", "new": "a brand new password" }).to_string();
    let (a, b) = (app.clone(), body.clone());
    let first = tokio::spawn(async move { send(&a, post_with("/auth/password", &id, Some(&csrf), &b)).await });
    while r.accts.changes.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    // With one failure allowed, the overlapping attempt must not get a guess of its own.
    let second = send(&app, post_with("/auth/password", &id2, Some(&csrf2), &body)).await;
    assert_ne!(second.status, 403);
    assert_eq!(r.accts.changes.load(Ordering::SeqCst), 1);
    gate.notify_one();
    assert_eq!(first.await.unwrap().status, 403);
    // The budget is spent: now the account is locked and the primary is not asked again.
    let third = send(&app, post_with("/auth/password", &id2, Some(&csrf2), &body)).await;
    assert_ne!(third.status, 403);
    assert_eq!(r.accts.changes.load(Ordering::SeqCst), 1);
}

// ---- security review round 2 (row 74): one test per fixed finding, each fails without its fix ----

#[tokio::test]
async fn the_grant_and_the_old_password_check_are_counted_against_the_internet_client_address() {
    // Both reviews' address finding: the primary must see the PROXY client, never the node itself.
    let r = rig();
    let app = r.app();
    assert_eq!(send(&app, login_req("203.0.113.7", "ann", GOOD)).await.status, 200);
    let got = send(&app, login_req("203.0.113.7", "ann", GOOD)).await;
    let (id, csrf) = (got.cookie_id(), got.json()["csrf"].as_str().unwrap().to_string());
    let mut change = post_with("/auth/password", &id, Some(&csrf), &serde_json::json!({ "old": GOOD, "new": "another long password" }).to_string());
    change.headers_mut().insert("x-test-addr", "203.0.113.9".parse().unwrap());
    assert_eq!(send(&app, change).await.status, 200);
    let want: Vec<IpAddr> = ["203.0.113.7", "203.0.113.7", "203.0.113.9"].iter().map(|a| a.parse().unwrap()).collect();
    assert_eq!(r.accts.inner.lock().unwrap().peers, want);
}

#[tokio::test]
async fn a_session_the_primary_ended_ends_here_at_its_very_next_request() {
    // PW-31 (both reviews, round 3 Codex 2): a reset, a password change or a session removal at the
    // primary ends the internet session "at once": the next request is refused, with no cached
    // answer in between (the clock does not move).
    let r = rig();
    let app = r.app();
    let (id, _) = signed_in(&r, &app, "ann").await;
    let (other, _) = signed_in(&r, &app, "root").await;
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 200);
    let ann_refresh = "refresh-secret-0".to_string();
    r.accts.inner.lock().unwrap().ended.push(ann_refresh.clone());
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 401);
    assert_eq!(r.accts.revoked(), [ann_refresh]);
    // The other account's session is untouched, and the ended cookie does not come back.
    assert_eq!(send(&app, get_with("/thing", &other)).await.status, 200);
    r.accts.inner.lock().unwrap().ended.clear();
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 401);
}

#[tokio::test]
async fn the_upstream_check_runs_for_every_request_renews_a_run_out_token_and_fails_closed() {
    let r = rig();
    let app = r.app();
    let (id, _) = signed_in(&r, &app, "ann").await;
    let before = r.accts.inner.lock().unwrap().checks;
    for _ in 0..5 {
        assert_eq!(send(&app, get_with("/thing", &id)).await.status, 200);
    }
    assert_eq!(r.accts.inner.lock().unwrap().checks - before, 5, "every request asks the primary");
    // The access token ran out: renewed, the session lives on, the renewed set is what is revoked.
    r.accts.inner.lock().unwrap().expired.push("access-secret-0".into());
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 200);
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 200);
    assert_eq!(r.accts.inner.lock().unwrap().checks - before, 7);
    // The primary cannot be asked: refused, not ended; it answers again: the session is back.
    r.accts.inner.lock().unwrap().upstream_down = true;
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 401);
    assert!(r.accts.revoked().is_empty());
    r.accts.inner.lock().unwrap().upstream_down = false;
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 200);
    assert_eq!(send(&app, post_with("/auth/logout", &id, Some(&csrf_of(&r, &app, &id).await), "")).await.status, 200);
    assert_eq!(r.accts.revoked(), ["refresh-secret-0-renewed"]);
}

async fn csrf_of(_r: &Rig, app: &Router, id: &str) -> String {
    send(app, get_with("/auth/csrf", id)).await.json()["csrf"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn another_accounts_right_password_is_refused_and_its_tokens_are_revoked_even_after_a_failed_revoke() {
    // Codex review 4: the tokens of a refused grant go through the tracked revoke queue.
    let r = rig();
    let app = r.app();
    r.accts.inner.lock().unwrap().others.push("root".into());
    r.accts.inner.lock().unwrap().revoke_failures = 1;
    let got = login(&app, "root", GOOD).await;
    assert_eq!(got.status, 401);
    assert!(got.header("set-cookie").is_none());
    assert!(r.accts.revoked().is_empty(), "the first revoke failed");
    assert_eq!(r.svc.sessions().pending_revocations(), 1, "kept, not dropped");
    r.advance(60);
    r.svc.sweep().await;
    assert_eq!(r.accts.revoked(), ["refresh-secret-0"]);
}

#[tokio::test]
async fn a_password_change_hands_its_check_tokens_to_the_revoke_queue() {
    // Codex review 4: the temporary grant of a password change is revoked through the queue too.
    let r = rig();
    let app = r.app();
    let (id, csrf) = signed_in(&r, &app, "ann").await;
    r.accts.inner.lock().unwrap().change_leftovers = 2;
    let wrong = post_with("/auth/password", &id, Some(&csrf), &serde_json::json!({ "old": "not the password", "new": "another long password" }).to_string());
    assert_eq!(send(&app, wrong).await.status, 403);
    let right = post_with("/auth/password", &id, Some(&csrf), &serde_json::json!({ "old": GOOD, "new": "another long password" }).to_string());
    assert_eq!(send(&app, right).await.status, 200);
    let revoked = r.accts.revoked();
    assert_eq!(revoked.iter().filter(|t| *t == "refresh-change").count(), 2, "{revoked:?}");
}

#[tokio::test]
async fn a_refused_address_is_answered_before_its_body_is_read() {
    // Codex review 5: an address the limiter refuses gets no body read and no grant.
    let limits = public_limits::Config { signin_per_addr_per_min: 10_000, addr_failures: 2, account_failures: 2, pair_failures: 2, ..Default::default() };
    let r = rig_with(limits, public_session::Config::default(), 500);
    let app = r.app();
    for name in ["ann", "member"] {
        assert_eq!(send(&app, login_req("203.0.113.5", name, "wrong password here")).await.status, 401);
    }
    let calls = r.accts.real.load(Ordering::SeqCst) + r.accts.dummy.load(Ordering::SeqCst);
    // A body that never ends: answered at once all the same.
    let endless = Body::from_stream(futures::stream::pending::<Result<axum::body::Bytes, std::io::Error>>());
    let req = Request::post("/auth/login").header("x-test-addr", "203.0.113.5").body(endless).unwrap();
    let got = tokio::time::timeout(std::time::Duration::from_secs(5), send(&app, req)).await.expect("answered without the body");
    assert_eq!(got.status, 429);
    assert_eq!(r.accts.real.load(Ordering::SeqCst) + r.accts.dummy.load(Ordering::SeqCst), calls);
}

#[tokio::test]
async fn a_sign_in_body_that_never_ends_is_given_up_after_the_deadline() {
    // Codex review 5: the body is read under a deadline, then fails like a wrong password.
    let r = rig();
    let app = r.app();
    let endless = Body::from_stream(futures::stream::pending::<Result<axum::body::Bytes, std::io::Error>>());
    let req = Request::post("/auth/login").header("x-test-addr", "203.0.113.6").body(endless).unwrap();
    let limit = std::time::Duration::from_secs(ragon_web_server::public_signin::LOGIN_BODY_SECS + 1);
    let got = tokio::time::timeout(limit, send(&app, req)).await.expect("given up at the deadline");
    assert_eq!(got.status, 401);
}

// ---- attacks on the cookie, the token and the sign-in body ----

/// A planted id does not become a session, and every sign-in makes its own.
#[tokio::test]
async fn a_sign_in_never_adopts_a_cookie_the_client_brings() {
    let r = rig();
    let app = r.app();
    let planted = "ab".repeat(32);
    let mut req = login_req("198.51.100.1", "ann", GOOD);
    req.headers_mut().insert(header::COOKIE, format!("__Host-ragon_session={planted}").parse().unwrap());
    let got = send(&app, req).await;
    assert_eq!(got.status, 200);
    assert_ne!(got.cookie_id(), planted);
    assert_eq!(send(&app, get_with("/thing", &planted)).await.status, 401, "planted id became a session");
    // signing in twice makes two ids, never the same one
    let again = login(&app, "ann", GOOD).await;
    assert_ne!(again.cookie_id(), got.cookie_id());
}

/// Names, cases, quotes and lengths near the real cookie open nothing.
#[tokio::test]
async fn a_cookie_that_only_looks_like_the_session_is_not_one() {
    let r = rig();
    let app = r.app();
    let (id, _csrf) = signed_in(&r, &app, "ann").await;
    let upper = id.to_uppercase();
    let variants = [
        format!("ragon_session={id}"),
        format!("__host-ragon_session={id}"),
        format!("x__Host-ragon_session={id}"),
        format!("__Host-ragon_session_x={id}"),
        format!("__Host-ragon_session=\"{id}\""),
        format!("__Host-ragon_session={upper}"),
        format!("__Host-ragon_session={id}x"),
        format!("__Host-ragon_session= {id}x"),
        format!("__Host-ragon_session={}", &id[..63]),
        format!("a={id}"),
        format!("__Host-ragon_session{id}"),
    ];
    for v in variants {
        let req = Request::get("/thing").header(header::COOKIE, v.clone()).body(Body::empty()).unwrap();
        assert_eq!(send(&app, req).await.status, 401, "accepted: {v}");
    }
    // the right cookie still works, also second in a list and after an empty one
    let req = Request::get("/thing").header(header::COOKIE, format!("a=b; __Host-ragon_session=; __Host-ragon_session={id}")).body(Body::empty()).unwrap();
    assert_eq!(send(&app, req).await.status, 200);
}

/// Which of the two people it speaks for cannot be told.
#[tokio::test]
async fn a_request_with_two_valid_sessions_gets_neither() {
    let r = rig();
    let app = r.app();
    let (ann, _) = signed_in(&r, &app, "ann").await;
    let (root, _) = signed_in(&r, &app, "root").await;
    let req = Request::get("/auth/sessions")
        .header(header::COOKIE, format!("__Host-ragon_session={ann}; __Host-ragon_session={root}"))
        .body(Body::empty())
        .unwrap();
    let got = send(&app, req).await;
    assert_eq!(got.status, 401, "ambiguous cookies accepted: {}", got.body);
}

/// Both still run out on time.
#[tokio::test]
async fn a_request_with_two_valid_sessions_keeps_neither_alive() {
    let r = rig();
    let app = r.app();
    let (ann, _) = signed_in(&r, &app, "ann").await;
    let (root, _) = signed_in(&r, &app, "root").await;
    let idle = public_session::Config::default().idle_secs;
    r.advance(idle - 10);
    let req = Request::get("/thing").header(header::COOKIE, format!("__Host-ragon_session={ann}; __Host-ragon_session={root}")).body(Body::empty()).unwrap();
    assert_eq!(send(&app, req).await.status, 401);
    r.advance(20);
    assert_eq!(send(&app, get_with("/thing", &ann)).await.status, 401, "ann kept alive by a refused request");
    assert_eq!(send(&app, get_with("/thing", &root)).await.status, 401, "root kept alive by a refused request");
}

/// The stale session is ended; one session sent twice is still one.
#[tokio::test]
async fn a_stale_cookie_does_not_hide_a_valid_one() {
    let r = rig();
    let app = r.app();
    let (ann, _) = signed_in(&r, &app, "ann").await;
    let (root, _) = signed_in(&r, &app, "root").await;
    r.accts.inner.lock().unwrap().accounts.get_mut("ann").unwrap().epoch += 1;
    let req = Request::get("/thing").header(header::COOKIE, format!("__Host-ragon_session={ann}; __Host-ragon_session={root}")).body(Body::empty()).unwrap();
    assert_eq!(send(&app, req).await.status, 200);
    assert_eq!(send(&app, get_with("/thing", &ann)).await.status, 401);
    // the same session presented twice is not ambiguous
    let req = Request::get("/thing").header(header::COOKIE, format!("__Host-ragon_session={root}; __Host-ragon_session={root}")).body(Body::empty()).unwrap();
    assert_eq!(send(&app, req).await.status, 200);
}

/// Empty, foreign, cut, padded, doubled or longer tokens change nothing.
#[tokio::test]
async fn a_session_token_is_accepted_only_whole_and_once() {
    let r = rig();
    let app = r.app();
    let (ann, csrf) = signed_in(&r, &app, "ann").await;
    let (_root, csrf_root) = signed_in(&r, &app, "root").await;
    let cases: Vec<(&str, Vec<String>)> = vec![
        ("empty", vec!["".into()]),
        ("other session", vec![csrf_root.clone()]),
        ("prefix", vec![csrf[..csrf.len() - 1].to_string()]),
        ("padded", vec![format!(" {csrf}")]),
        ("padded tail", vec![format!("{csrf} ")]),
        ("upper", vec![csrf.to_uppercase()]),
        ("dup good+bad", vec![csrf.clone(), csrf_root.clone()]),
        ("dup bad+good", vec![csrf_root.clone(), csrf.clone()]),
        ("dup good+good", vec![csrf.clone(), csrf.clone()]),
        ("extended", vec![format!("{csrf}0")]),
    ];
    for (what, vals) in cases {
        let mut b = Request::post("/thing").header(header::COOKIE, format!("__Host-ragon_session={ann}")).header("x-test-addr", "198.51.100.1");
        for v in &vals {
            b = b.header("x-ragon-csrf", v.as_str());
        }
        let got = send(&app, b.body(Body::empty()).unwrap()).await;
        let expect_ok = false;
        assert_eq!(got.status == 200, expect_ok, "csrf case {what}: status {}", got.status);
    }
    // good token passes; method override headers do not turn a POST into a GET
    let ok = send(&app, post_with("/thing", &ann, Some(&csrf), "")).await;
    assert_eq!(ok.status, 200);
    let mut o = post_with("/thing", &ann, None, "");
    o.headers_mut().insert("x-http-method-override", "GET".parse().unwrap());
    assert_eq!(send(&app, o).await.status, 403, "method override skipped csrf");
}

/// A WebSocket cannot send headers, so its token travels in the subprotocol.
#[tokio::test]
async fn the_subprotocol_token_counts_only_on_an_upgrade_and_only_whole() {
    let r = rig();
    let app = r.app();
    let (ann, csrf) = signed_in(&r, &app, "ann").await;
    let sub = |p: &str| {
        Request::post("/ws").header(header::COOKIE, format!("__Host-ragon_session={ann}")).header("sec-websocket-protocol", p.to_string()).body(Body::empty()).unwrap()
    };
    // not an upgrade: the subprotocol token must not count
    assert_eq!(send(&app, sub(&format!("ragon-csrf.{csrf}"))).await.status, 403);
    let mut up = sub(&format!("ragon-csrf.{csrf}x"));
    up.headers_mut().insert(header::UPGRADE, "websocket".parse().unwrap());
    assert_eq!(send(&app, up).await.status, 403, "extended token accepted");
    let mut up = sub("ragon-csrf.");
    up.headers_mut().insert(header::UPGRADE, "websocket".parse().unwrap());
    assert_eq!(send(&app, up).await.status, 403, "empty token accepted");
}

/// Lists, a NUL in the name, an oversized body and other verbs all fail alike.
#[tokio::test]
async fn odd_sign_in_bodies_sign_nobody_in() {
    let r = rig();
    let app = r.app();
    let bodies = [
        format!(r#"{{"username":"nobody","username":"ann","password":"{GOOD}"}}"#),
        format!(r#"{{"username":["ann"],"password":"{GOOD}"}}"#),
        format!(r#"{{"username":"ann\u0000","password":"{GOOD}"}}"#),
        format!(r#"{{"username":"ann","password":"{GOOD}"}}"#), // escapes decode to ann: allowed, same key
        format!(r#"[{{"username":"ann","password":"{GOOD}"}}]"#),
    ];
    let mut statuses = Vec::new();
    for b in bodies {
        let req = Request::post("/auth/login").header("x-test-addr", "198.51.100.5").body(Body::from(b)).unwrap();
        statuses.push(send(&app, req).await.status);
    }
    assert_eq!(statuses[1..3], [401, 401]);
    assert_eq!(statuses[4], 401);
    // an oversize body is refused alike (not 413, not a different shape) and costs one failure, not a crash
    let big = Request::post("/auth/login").header("x-test-addr", "198.51.100.6").body(Body::from(vec![b'a'; 3 << 20])).unwrap();
    let got = send(&app, big).await;
    assert_eq!(got.status, 401);
    // other methods and odd verbs: no sign-in, no counter
    for m in ["GET", "PUT", "DELETE", "PATCH"] {
        let req = Request::builder().method(m).uri("/auth/login").header("x-test-addr", "198.51.100.7").body(Body::from(format!(r#"{{"username":"ann","password":"{GOOD}"}}"#))).unwrap();
        let got = send(&app, req).await;
        assert!(got.status == 401 && got.header("set-cookie").is_none(), "{m} signed in");
    }
}

/// Neither the answer nor its headers tell them apart.
#[tokio::test]
async fn a_locked_account_and_a_locked_invented_name_answer_alike() {
    let r = rig();
    let app = r.app();
    for i in 0..10 {
        send(&app, login_req(&format!("192.0.2.{}", 20 + i), "ann", "not the password!!")).await;
        send(&app, login_req(&format!("192.0.2.{}", 60 + i), "ghost", "not the password!!")).await;
    }
    let real = send(&app, login_req("192.0.2.99", "ann", GOOD)).await;
    let fake = send(&app, login_req("192.0.2.98", "ghost", GOOD)).await;
    assert_eq!((real.status, &real.headers, &real.body), (fake.status, &fake.headers, &fake.body));
    assert!(real.header("retry-after").is_none());
    let pauses = r.timing.pauses.lock().unwrap().clone();
    assert!(pauses.iter().all(|p| *p <= 500));
}

/// Spelled as it is, in capitals, or with a path around it.
#[tokio::test]
async fn a_session_handle_ends_no_session_of_another_account() {
    let r = rig();
    let app = r.app();
    let (ann, csrf) = signed_in(&r, &app, "ann").await;
    let (root, _) = signed_in(&r, &app, "root").await;
    let list = send(&app, get_with("/auth/sessions", &root)).await.json();
    let handle = list["sessions"][0]["handle"].as_str().unwrap().to_string();
    for h in [handle.clone(), handle.to_uppercase(), format!("{handle}%00"), format!("..%2f{handle}"), format!("{handle}/")] {
        let req = Request::delete(format!("/auth/sessions/{h}")).header(header::COOKIE, format!("__Host-ragon_session={ann}")).header("x-ragon-csrf", csrf.clone()).body(Body::empty()).unwrap();
        let got = send(&app, req).await;
        assert_ne!(got.status, 200, "ann ended root's session with handle {h}");
    }
    assert_eq!(send(&app, get_with("/thing", &root)).await.status, 200);
}

/// A primary that cannot be asked refuses the request, and the refusal does not count as use.
#[tokio::test]
async fn a_request_refused_because_the_primary_is_silent_keeps_no_session_alive() {
    let r = rig();
    let app = r.app();
    let (ann, _) = signed_in(&r, &app, "ann").await;
    let idle = public_session::Config::default().idle_secs;
    r.advance(idle - 10);
    r.accts.inner.lock().unwrap().upstream_down = true;
    assert_eq!(send(&app, get_with("/thing", &ann)).await.status, 401);
    r.accts.inner.lock().unwrap().upstream_down = false;
    r.advance(20);
    assert_eq!(send(&app, get_with("/thing", &ann)).await.status, 401);
}

// ---- the sizes of §8 are wired (tracker #1505) ----

/// The status of a signed-in POST of `len` bytes, its length declared or not.
async fn posted(app: &Router, path: &str, session: &(String, String), len: usize, declared: bool) -> u16 {
    posted_as(app, path, session, len, declared, None).await
}

async fn posted_as(app: &Router, path: &str, (id, csrf): &(String, String), len: usize, declared: bool, media: Option<&str>) -> u16 {
    let mut request = post_with(path, id, Some(csrf), &"x".repeat(len));
    if let Some(media) = media {
        request.headers_mut().insert(header::CONTENT_TYPE, media.parse().unwrap());
    }
    if declared {
        request.headers_mut().insert(header::CONTENT_LENGTH, len.to_string().parse().unwrap());
    }
    let got = send(app, request).await;
    if got.status == 200 {
        assert_eq!(got.body, len.to_string(), "the body arrives whole");
    }
    got.status
}

#[tokio::test]
async fn a_body_or_an_upload_over_its_size_gets_413() {
    let limits = public_limits::Config {
        body_max: 10,
        upload_file_max: 100,
        upload_account_day_max: 150,
        signin_per_addr_per_min: 10_000,
        ..Default::default()
    };
    let r = rig_with(limits, public_session::Config::default(), 500);
    let app = r.app();
    let ann = signed_in(&r, &app, "ann").await;
    for declared in [true, false] {
        assert_eq!(posted(&app, "/api/json", &ann, 10, declared).await, 200);
        assert_eq!(posted(&app, "/api/json", &ann, 11, declared).await, 413);
        assert_eq!(posted(&app, "/api/upload", &ann, 101, declared).await, 413);
        // git's own data is not a JSON body.
        assert_eq!(posted(&app, "/forge/pack", &ann, 11, declared).await, 200);
    }
    // The day of the account: 100 and 50 fit in 150, one more byte does not.
    assert_eq!(posted(&app, "/api/upload", &ann, 100, true).await, 200);
    assert_eq!(posted(&app, "/api/upload", &ann, 50, false).await, 200);
    assert_eq!(posted(&app, "/api/upload", &ann, 1, true).await, 413);
    r.advance(86_400);
    let ann = signed_in(&r, &app, "ann").await;
    assert_eq!(posted(&app, "/api/upload", &ann, 100, false).await, 200);
}

/// A form as a browser sends an attachment: a text field, then each file with its headers.
fn form(boundary: &str, files: &[usize]) -> Vec<u8> {
    let mut body = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"_csrf\"\r\n\r\ntoken\r\n").into_bytes();
    for (n, len) in files.iter().enumerate() {
        let head = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{n}.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n");
        body.extend_from_slice(head.as_bytes());
        // Line ends and a line that only begins like the boundary are the file's own bytes.
        let mut file = format!("\r\n--{boundary}x\r\n").into_bytes();
        file.resize(*len, b'\n');
        body.extend_from_slice(&file);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

/// The status of a signed-in POST of `body` under `/forge/`, its length declared or sent in pieces.
async fn attached(app: &Router, (id, csrf): &(String, String), media: &str, body: Vec<u8>, declared: bool) -> u16 {
    let len = body.len();
    let mut request = post_with("/forge/ann/repo/issues/attachments", id, Some(csrf), "");
    request.headers_mut().insert(header::CONTENT_TYPE, media.parse().unwrap());
    if declared {
        request.headers_mut().insert(header::CONTENT_LENGTH, len.to_string().parse().unwrap());
        *request.body_mut() = Body::from(body);
    } else {
        let pieces: Vec<Result<Vec<u8>, std::io::Error>> = body.chunks(7).map(|piece| Ok(piece.to_vec())).collect();
        *request.body_mut() = Body::from_stream(futures::stream::iter(pieces));
    }
    let got = send(app, request).await;
    if got.status == 200 {
        assert_eq!(got.body, len.to_string(), "the form arrives whole");
    }
    got.status
}

#[tokio::test]
async fn a_forge_attachment_counts_the_bytes_of_its_files_and_a_git_push_counts_nothing() {
    let limits = public_limits::Config {
        body_max: 600,
        upload_file_max: 100,
        upload_account_day_max: 250,
        signin_per_addr_per_min: 10_000,
        ..Default::default()
    };
    let r = rig_with(limits, public_session::Config::default(), 500);
    let app = r.app();
    let mut ann = signed_in(&r, &app, "ann").await;
    let media = "multipart/form-data; boundary=b7";
    for declared in [true, false] {
        assert_eq!(attached(&app, &ann, media, form("b7", &[101]), declared).await, 413, "one byte over a file's size");
        assert_eq!(attached(&app, &ann, "Multipart/Form-Data; Boundary=\"b7\"", form("b7", &[101]), declared).await, 413);
        // A refused form counts nothing, a file of the size itself fits, and two files are two.
        assert_eq!(attached(&app, &ann, media, form("b7", &[100, 101]), declared).await, 413);
        assert_eq!(attached(&app, &ann, media, form("b7", &[100, 100]), declared).await, 200);
        // The day has 50 left for either kind: the frame took nothing of it.
        assert_eq!(attached(&app, &ann, media, form("b7", &[51]), declared).await, 413);
        assert_eq!(attached(&app, &ann, media, form("b7", &[50]), declared).await, 200);
        assert_eq!(posted(&app, "/api/upload", &ann, 1, declared).await, 413);
        // What is no file is held to the size of any other body.
        let mut long = form("b7", &[]);
        long.splice(0..0, vec![b'x'; 600]);
        assert_eq!(attached(&app, &ann, media, long, declared).await, 413);
        r.advance(86_400);
        ann = signed_in(&r, &app, "ann").await;
    }
    for declared in [true, false] {
        let push = Some("application/x-git-receive-pack-request");
        assert_eq!(posted_as(&app, "/forge/ann/repo/git-receive-pack", &ann, 1000, declared, push).await, 200);
        assert_eq!(posted_as(&app, "/forge/ann/repo/issues", &ann, 601, declared, Some("Application/JSON")).await, 413);
    }
}

/// A form of parts with these headers (without the empty line after them) and lengths.
fn form_of(boundary: &str, parts: &[(&str, usize)]) -> Vec<u8> {
    let part = |(headers, len): &(&str, usize)| format!("--{boundary}\r\n{headers}\r\n\r\n{}\r\n", "x".repeat(*len));
    format!("{}--{boundary}--\r\n", parts.iter().map(part).collect::<String>()).into_bytes()
}

#[tokio::test]
async fn only_the_file_name_of_the_content_disposition_makes_a_part_a_file() {
    let limits = public_limits::Config {
        body_max: 600,
        upload_file_max: 100,
        upload_account_day_max: 100,
        signin_per_addr_per_min: 10_000,
        ..Default::default()
    };
    let r = rig_with(limits, public_session::Config::default(), 500);
    let app = r.app();
    let ann = signed_in(&r, &app, "ann").await;
    let media = "multipart/form-data; boundary=b7";
    // One byte over a file's size: a file is refused, a field is not.
    let fields = [
        r#"Content-Disposition: form-data; name="filename""#,
        r#"Content-Disposition: form-data; name=filename"#,
        r#"Content-Disposition: form-data; name="a; filename=b""#,
        r#"Content-Disposition: form-data; name="a\"; filename=\"b""#,
        "Content-Disposition: form-data; name=\"a\"\r\nX-Note: a; filename=\"b\"",
    ];
    let files = [
        r#"Content-Disposition: form-data; name="a"; filename="b""#,
        r#"content-disposition:form-data;name=a;FileName=b"#,
        r#"Content-Disposition: form-data; name="a"; filename*=UTF-8''b"#,
        r#"Content-Disposition: form-data; name="a"; filename*0="b"; filename*1="c""#,
        r#"Content-Disposition: form-data; name="a\"; b"; filename = "c""#,
        "Content-Disposition: form-data; name=\"a\";\r\n filename=\"b\"",
    ];
    for declared in [true, false] {
        for headers in fields {
            assert_eq!(attached(&app, &ann, media, form_of("b7", &[(headers, 101)]), declared).await, 200, "{headers}");
        }
        for headers in files {
            assert_eq!(attached(&app, &ann, media, form_of("b7", &[(headers, 101)]), declared).await, 413, "{headers}");
        }
        // The boundary is read the same way.
        let quoted = r#"multipart/form-data; boundary="b;7""#;
        assert_eq!(attached(&app, &ann, quoted, form_of("b;7", &[(files[0], 101)]), declared).await, 413);
    }
    // Ten bytes of the day are left: two files of five fit beside a field called `filename`.
    assert_eq!(attached(&app, &ann, media, form_of("b7", &[(files[0], 90)]), true).await, 200);
    let three = form_of("b7", &[(files[0], 5), (fields[0], 5), (files[0], 5)]);
    assert_eq!(attached(&app, &ann, media, three.clone(), true).await, 200);
    assert_eq!(attached(&app, &ann, media, three, false).await, 413, "the day is used up");
}

// ---- the life of an upload's allowance: taken, and settled by each way an upload can end ----

/// A file of 25 at most, 30 a day.
fn upload_rig() -> Rig {
    let limits = public_limits::Config {
        body_max: 600,
        upload_file_max: 25,
        upload_account_day_max: 30,
        signin_per_addr_per_min: 10_000,
        ..Default::default()
    };
    rig_with(limits, public_session::Config::default(), 500)
}

/// A signed-in upload of which `came` arrives, piece by piece; then it breaks off, or nothing more
/// ever comes.
fn cut_upload(path: &str, (id, csrf): &(String, String), declared: Option<usize>, came: &[Vec<u8>], breaks: bool) -> Request<Body> {
    let mut request = post_with(path, id, Some(csrf), "");
    if let Some(len) = declared {
        request.headers_mut().insert(header::CONTENT_LENGTH, len.to_string().parse().unwrap());
    }
    let came: Vec<Result<Vec<u8>, std::io::Error>> = came.iter().cloned().map(Ok).collect();
    let end = futures::stream::iter(breaks.then(|| Err(std::io::ErrorKind::ConnectionReset.into())));
    let came = futures::stream::iter(came).chain(end);
    *request.body_mut() = if breaks { Body::from_stream(came) } else { Body::from_stream(came.chain(futures::stream::pending())) };
    request
}

/// An upload under way whose pieces are sent by hand; `None` ends it, an error breaks it off.
type Pieces = futures::channel::mpsc::UnboundedSender<Result<Vec<u8>, std::io::Error>>;

/// `request` with a body that comes as it is sent to the returned end.
fn by_hand(mut request: Request<Body>) -> (Pieces, Request<Body>) {
    let (pieces, body) = futures::channel::mpsc::unbounded();
    *request.body_mut() = Body::from_stream(body);
    (pieces, request)
}

/// Exactly `left` bytes of the account's day are free: a file of 25, the rest, and not one more.
async fn assert_left(app: &Router, session: &(String, String), left: usize, why: &str) {
    assert_eq!(posted(app, "/api/upload", session, 25, true).await, 200, "{why}: the whole file again");
    if left > 25 {
        assert_eq!(posted(app, "/api/upload", session, left - 25, true).await, 200, "{why}: the rest of the day");
    }
    assert_eq!(posted(app, "/api/upload", session, 1, true).await, 413, "{why}: no more than the day");
}

#[tokio::test]
async fn a_complete_upload_keeps_its_allowance() {
    for declared in [true, false] {
        let r = upload_rig();
        let app = r.app();
        let ann = signed_in(&r, &app, "ann").await;
        assert_eq!(posted(&app, "/api/upload", &ann, 5, declared).await, 200);
        assert_left(&app, &ann, 25, "5 came").await;
    }
}

#[tokio::test]
async fn an_upload_the_visitor_cuts_off_counts_only_what_came() {
    let r = upload_rig();
    let app = r.app();
    let ann = signed_in(&r, &app, "ann").await;
    send(&app, cut_upload("/api/upload", &ann, Some(25), &[vec![b'x']], true)).await;
    assert_left(&app, &ann, 29, "1 of 25 came").await;
}

#[tokio::test]
async fn an_upload_the_machine_behind_refuses_counts_only_what_was_taken_of_it() {
    for (path, status, left) in [("/api/projects/file", 413, 30), ("/api/transcribe", 503, 29)] {
        let r = upload_rig();
        let app = r.app();
        let ann = signed_in(&r, &app, "ann").await;
        let got = send(&app, cut_upload(path, &ann, Some(25), &[vec![b'x'], vec![b'x'; 24]], false)).await;
        assert_eq!(got.status, status);
        assert_left(&app, &ann, left, path).await;
    }
}

const LONG: std::time::Duration = std::time::Duration::from_secs(60);
const SHORT: std::time::Duration = std::time::Duration::from_millis(400);

/// `app` behind the public page's own listener, until `stop` resolves; and a connection to it that
/// has sent an upload of 25 of which one byte came.
async fn upload_under_way(
    app: &Router,
    (id, csrf): &(String, String),
    chunked: bool,
    (body, grace): (std::time::Duration, std::time::Duration),
    stop: impl Future<Output = ()> + Send + 'static,
) -> (tokio::task::JoinHandle<std::io::Result<()>>, tokio::net::TcpStream) {
    use tokio::io::AsyncWriteExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let counts = public_limits::Config::default();
    let limits = ragon_web_server::public_serve::ServeLimits { header: LONG, body, stall: LONG, grace, counts };
    let page = tokio::spawn(ragon_web_server::public_serve::serve(listener, app.clone(), limits, stop));
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (framing, came) = if chunked { ("Transfer-Encoding: chunked", "1\r\nx\r\n") } else { ("Content-Length: 25", "x") };
    let request = format!(
        "POST /api/upload HTTP/1.1\r\nHost: a\r\nCookie: __Host-ragon_session={id}\r\nx-ragon-csrf: {csrf}\r\n{framing}\r\n\r\n{came}"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    (page, stream)
}

#[tokio::test]
async fn an_upload_that_takes_too_long_counts_only_what_came() {
    use tokio::io::AsyncReadExt;
    for chunked in [false, true] {
        let r = upload_rig();
        let app = r.app();
        let ann = signed_in(&r, &app, "ann").await;
        let (page, mut stream) = upload_under_way(&app, &ann, chunked, (SHORT, LONG), std::future::pending()).await;
        let mut answer = Vec::new();
        tokio::time::timeout(LONG, stream.read_to_end(&mut answer)).await.expect("no answer").unwrap();
        let answer = String::from_utf8_lossy(&answer);
        assert!(answer.starts_with("HTTP/1.1 408"), "{answer}");
        assert_left(&app, &ann, 29, if chunked { "no length" } else { "a length" }).await;
        page.abort();
    }
}

#[tokio::test]
async fn an_upload_that_a_stop_of_the_server_cuts_off_counts_only_what_came() {
    for chunked in [false, true] {
        let r = upload_rig();
        let app = r.app();
        let ann = signed_in(&r, &app, "ann").await;
        let (page, stream) = upload_under_way(&app, &ann, chunked, (LONG, SHORT), tokio::time::sleep(SHORT)).await;
        tokio::time::timeout(LONG, page).await.expect("the stop hung").unwrap().unwrap();
        assert_left(&app, &ann, 29, if chunked { "no length" } else { "a length" }).await;
        drop(stream);
    }
}

#[tokio::test]
async fn an_upload_without_a_length_counts_what_came_unless_it_is_refused_for_its_size() {
    let r = upload_rig();
    let app = r.app();
    let ann = signed_in(&r, &app, "ann").await;
    let cut = cut_upload("/api/upload", &ann, None, &[vec![b'x'; 4], vec![b'x']], true);
    assert_eq!(send(&app, cut).await.status, 400);
    assert_left(&app, &ann, 25, "5 came").await;

    // Refused for its size, a file's or what the day has left: none of what came first counts.
    let r = upload_rig();
    let app = r.app();
    let ann = signed_in(&r, &app, "ann").await;
    let over = cut_upload("/api/upload", &ann, None, &[vec![b'x'; 20], vec![b'x'; 6]], true);
    assert_eq!(send(&app, over).await.status, 413);
    assert_eq!(posted(&app, "/api/upload", &ann, 10, true).await, 200);
    let over = cut_upload("/api/upload", &ann, None, &[vec![b'x'; 15], vec![b'x'; 6]], true);
    assert_eq!(send(&app, over).await.status, 413);
    assert_eq!(posted(&app, "/api/upload", &ann, 20, false).await, 200, "only the whole 10 are counted");
    assert_eq!(posted(&app, "/api/upload", &ann, 1, false).await, 413);
}

#[tokio::test]
async fn a_restarted_server_starts_the_day_afresh() {
    let r = upload_rig();
    let app = r.app();
    let ann = signed_in(&r, &app, "ann").await;
    let mut under_way = Box::pin(send(&app, cut_upload("/api/upload", &ann, Some(25), &[vec![b'x']], false)));
    assert!(futures::future::poll_immediate(&mut under_way).await.is_none());
    // The counts are in memory only: the new server knows nothing of the upload the stop cut off.
    let again = upload_rig();
    let app = again.app();
    let ann = signed_in(&again, &app, "ann").await;
    drop(under_way);
    assert_left(&app, &ann, 30, "after the restart").await;
}

#[tokio::test]
async fn an_upload_cut_off_after_midnight_gives_nothing_back_to_the_new_day() {
    let r = upload_rig();
    let app = r.app();
    let ann = signed_in(&r, &app, "ann").await;
    let mut under_way = Box::pin(send(&app, cut_upload("/api/upload", &ann, Some(25), &[vec![b'x']], false)));
    assert!(futures::future::poll_immediate(&mut under_way).await.is_none());
    r.advance(86_400);
    let ann = signed_in(&r, &app, "ann").await;
    assert_eq!(posted(&app, "/api/upload", &ann, 5, true).await, 200);
    drop(under_way);
    assert_left(&app, &ann, 25, "the new day's own 5").await;
}

#[tokio::test]
async fn a_forge_attachment_that_is_cut_off_counts_the_bytes_of_its_files_that_came() {
    let r = upload_rig();
    let app = r.app();
    let ann = signed_in(&r, &app, "ann").await;
    let file = r#"Content-Disposition: form-data; name="a"; filename="b""#;
    let whole = form_of("b7", &[(file, 20)]);
    // The end of the form is the file's last 19 bytes, a line end and the closing boundary.
    let came = whole[..whole.len() - 19 - "\r\n--b7--\r\n".len()].to_vec();
    for breaks in [true, false] {
        let mut request = cut_upload("/forge/ann/repo/issues/attachments", &ann, Some(whole.len()), std::slice::from_ref(&came), breaks);
        request.headers_mut().insert(header::CONTENT_TYPE, "multipart/form-data; boundary=b7".parse().unwrap());
        let mut upload = Box::pin(send(&app, request));
        // Broken off by the visitor, or given up by the time limit, which drops it.
        assert_eq!(futures::future::poll_immediate(&mut upload).await.is_some(), breaks);
    }
    assert_left(&app, &ann, 28, "1 of 20 came, twice").await;
}

/// A form with one file of 20, cut into the head with the file's first `len` bytes and the rest.
fn form_up_to(len: usize) -> (usize, Vec<u8>) {
    let whole = form_of("b7", &[(r#"Content-Disposition: form-data; name="a"; filename="b""#, 20)]);
    let tail = 20 - len + "\r\n--b7--\r\n".len();
    (whole.len(), whole[..whole.len() - tail].to_vec())
}

fn cut_form(session: &(String, String), len: usize, came: &[Vec<u8>], breaks: bool) -> Request<Body> {
    let mut request = cut_upload("/forge/ann/repo/issues/attachments", session, Some(len), came, breaks);
    request.headers_mut().insert(header::CONTENT_TYPE, "multipart/form-data; boundary=b7".parse().unwrap());
    request
}

#[tokio::test]
async fn a_forge_attachment_is_refused_as_soon_as_the_day_is_used_up() {
    let r = upload_rig();
    let app = r.app();
    let ann = signed_in(&r, &app, "ann").await;
    assert_eq!(posted(&app, "/api/upload", &ann, 25, true).await, 200);
    // 5 are left, and the file's sixth byte is one too many: the rest is not waited for.
    let (len, five) = form_up_to(5);
    let mut fits = Box::pin(send(&app, cut_form(&ann, len, std::slice::from_ref(&five), false)));
    assert!(futures::future::poll_immediate(&mut fits).await.is_none(), "5 fit");
    let one = Box::pin(send(&app, cut_form(&ann, len, &[form_up_to(1).1], false)));
    assert_eq!(futures::future::poll_immediate(one).await.expect("read on past the day").status, 413, "the first holds all 5");
    drop(fits);
    assert_eq!(posted(&app, "/api/upload", &ann, 1, true).await, 413, "the 5 that came count");
}

#[tokio::test]
async fn an_upload_that_gives_back_leaves_what_a_form_beside_it_has_counted() {
    let r = upload_rig();
    let app = r.app();
    let ann = signed_in(&r, &app, "ann").await;
    let mut under_way = Box::pin(send(&app, cut_upload("/api/upload", &ann, Some(25), &[vec![b'x']], false)));
    assert!(futures::future::poll_immediate(&mut under_way).await.is_none());
    // The upload holds 25 of the day's 30. A form that is cut off after 4 counts them; one whose
    // last bytes are a line that may be a boundary counts none of these.
    let (len, came) = form_up_to(4);
    assert_eq!(send(&app, cut_form(&ann, len, &[came], true)).await.status, 400);
    let (len, mut came) = form_up_to(0);
    came.extend_from_slice(b"\r\n--b");
    assert_eq!(send(&app, cut_form(&ann, len, &[came], true)).await.status, 400);
    drop(under_way);
    // 1 of the upload and 4 of the form.
    assert_left(&app, &ann, 25, "4 of the form").await;
}

const FILE: &str = "--b7\r\nContent-Disposition: form-data; name=\"a\"; filename=\"b\"\r\n\r\n";

/// The status of a form that comes in these pieces, then ends or breaks off, and what it took of a
/// day of 30.
async fn form_in(pieces: Vec<Vec<u8>>, breaks: bool) -> (u16, u64) {
    let limits = public_limits::Config { body_max: 3000, upload_file_max: 30, upload_account_day_max: 30, ..Default::default() };
    let r = rig_with(limits, public_session::Config::default(), 500);
    let app = r.app();
    let ann = signed_in(&r, &app, "ann").await;
    let (sender, request) = by_hand(cut_form(&ann, pieces.iter().map(Vec::len).sum(), &[], true));
    pieces.into_iter().for_each(|piece| sender.unbounded_send(Ok(piece)).unwrap());
    if breaks {
        sender.unbounded_send(Err(std::io::ErrorKind::ConnectionReset.into())).unwrap();
    }
    drop(sender);
    let status = send(&app, request).await.status;
    // The most that still fits, found bit by bit: a refused upload counts nothing.
    let mut left = 0;
    for more in [16, 8, 4, 2, 1] {
        if posted(&app, "/api/upload", &ann, more, true).await == 200 {
            left += more as u64;
        }
    }
    (status, 30 - left)
}

#[tokio::test]
async fn a_form_gets_the_same_answer_and_the_same_charge_however_it_is_cut_into_pieces() {
    let blanks = " ".repeat(1025);
    let x = |n: usize| "x".repeat(n);
    let mut bodies = Vec::new();
    // Exactly the day's 30 and one byte over it.
    for (over, status, took) in [(0, 200, 30), (1, 413, 0)] {
        bodies.push((format!("{FILE}{}\r\n--b7--\r\n", x(30 + over)), status, took));
        // Blanks behind the boundary between two files.
        bodies.push((format!("{FILE}{}\r\n--b7{blanks}\r\n{}{}\r\n--b7--", x(20), &FILE[6..], x(10 + over)), status, took));
        bodies.push((format!("{FILE}{}\r\n--b7{blanks}\r\n\r\nabc\r\n--b7--", x(30 + over)), status, took));
        // Lines that only begin like a boundary are the file's: 2, 7, 8, 7 and 6 bytes.
        bodies.push((format!("{FILE}\r\n--b7x\r\n--b7 x\r\n--b7-\r\n--b{}\r\n--b7--", x(3 + over)), status, took));
        // A lone line feed begins no boundary where the form's lines end in both, and the other way round.
        bodies.push((format!("{FILE}\n--b7--{}\r\n--b7--", x(23 + over)), status, took));
        bodies.push((format!("{}{}\r\n--b7--\n", FILE.replace("\r\n", "\n"), x(29 + over)), status, took));
    }
    // An end in a line that may be a boundary: it is no file's.
    bodies.push((format!("{FILE}{}\r\n--b7", x(30)), 200, 30));
    bodies.push((format!("{FILE}{}\r\n--b7 \t", x(12)), 200, 12));
    bodies.push((format!("{FILE}{}\r", x(12)), 200, 12));
    for (body, status, took) in bodies {
        let body = body.into_bytes();
        let shown = body.escape_ascii().to_string().replace(&blanks, "[1025 blanks]");
        for breaks in [false, true] {
            // A form that is over a limit is refused before it breaks off.
            let want = (if breaks && status == 200 { 400 } else { status }, took);
            assert_eq!(form_in(vec![body.clone()], breaks).await, want, "in one piece, breaks {breaks}: {shown}");
            assert_eq!(form_in(body.chunks(1).map(<[u8]>::to_vec).collect(), breaks).await, want, "byte by byte, breaks {breaks}: {shown}");
            for at in 1..body.len() {
                let pieces = vec![body[..at].to_vec(), body[at..].to_vec()];
                assert_eq!(form_in(pieces, breaks).await, want, "cut at {at}, breaks {breaks}: {shown}");
            }
        }
    }
}

/// An upload, a form or one without a length, that goes on past so many midnights.
async fn past_midnight(form: bool, midnights: u64) {
    let r = upload_rig();
    let app = r.app();
    let ann = signed_in(&r, &app, "ann").await;
    // Of the first day's 30, 24 are held by an upload with a length and 3 by one that comes by hand.
    let mut held = Box::pin(send(&app, cut_upload("/api/upload", &ann, Some(24), &[vec![b'x']], false)));
    assert!(futures::future::poll_immediate(&mut held).await.is_none());
    let begin = || by_hand(if form { cut_form(&ann, 500, &[], true) } else { cut_upload("/api/upload", &ann, None, &[], true) });
    let head = if form { FILE } else { "" };
    let ((first, one), (second, two)) = (begin(), begin());
    let (mut one, mut two) = (Box::pin(send(&app, one)), Box::pin(send(&app, two)));
    first.unbounded_send(Ok(format!("{head}xxx").into_bytes())).unwrap();
    second.unbounded_send(Ok(head.as_bytes().to_vec())).unwrap();
    assert!(futures::future::poll_immediate(&mut one).await.is_none());
    assert!(futures::future::poll_immediate(&mut two).await.is_none());
    r.advance(86_400 * midnights);
    // The check: 3 are left of the first day, before and after the new day has an upload.
    first.unbounded_send(Ok(b"x".to_vec())).unwrap();
    assert!(futures::future::poll_immediate(&mut one).await.is_none());
    let ann = signed_in(&r, &app, "ann").await;
    assert_eq!(posted(&app, "/api/upload", &ann, 5, true).await, 200);
    second.unbounded_send(Ok(b"xxx".to_vec())).unwrap();
    let refused = futures::future::poll_immediate(&mut two).await.expect("read on past the day it began on");
    assert_eq!(refused.status, 413, "form {form}");
    // The refund: the upload with a length gives 23 back to the first day.
    drop(held);
    first.unbounded_send(Ok(vec![b'x'; 19])).unwrap();
    assert!(futures::future::poll_immediate(&mut one).await.is_none(), "form {form}");
    // The charge: what comes last and breaks off leaves the new day alone.
    first.unbounded_send(Ok(b"\r\n".to_vec())).unwrap();
    first.unbounded_send(Err(std::io::ErrorKind::ConnectionReset.into())).unwrap();
    assert_eq!(one.await.status, 400);
    assert_left(&app, &ann, 25, "the new day's own 5").await;
}

#[tokio::test]
async fn a_form_that_goes_on_past_midnight_counts_for_the_day_it_began_on() {
    past_midnight(true, 1).await;
    past_midnight(true, 2).await;
}

#[tokio::test]
async fn an_upload_without_a_length_that_goes_on_past_midnight_counts_for_the_day_it_began_on() {
    past_midnight(false, 1).await;
    past_midnight(false, 2).await;
}

#[tokio::test]
async fn a_line_end_that_came_before_midnight_is_not_counted_on_the_day_the_form_breaks_off() {
    let r = upload_rig();
    let app = r.app();
    let ann = signed_in(&r, &app, "ann").await;
    let (_, mut came) = form_up_to(20);
    came.extend_from_slice(b"\r\n");
    let mut under_way = Box::pin(send(&app, cut_form(&ann, 500, &[came], false)));
    assert!(futures::future::poll_immediate(&mut under_way).await.is_none());
    r.advance(86_400);
    let ann = signed_in(&r, &app, "ann").await;
    drop(under_way);
    assert_left(&app, &ann, 30, "the new day").await;
}

#[tokio::test]
async fn an_upload_whose_session_check_ends_after_midnight_counts_for_the_day_it_began_on() {
    let r = upload_rig();
    let app = r.app();
    let now = r.secs.load(Ordering::SeqCst);
    r.advance(86_400 - now % 86_400 - 10);
    let ann = signed_in(&r, &app, "ann").await;
    assert_eq!(posted(&app, "/api/upload", &ann, 25, true).await, 200);
    let gate = Arc::new(tokio::sync::Notify::new());
    r.accts.inner.lock().unwrap().check_gate = Some(gate.clone());
    let mut upload = Box::pin(posted(&app, "/api/upload", &ann, 6, true));
    assert!(futures::future::poll_immediate(&mut upload).await.is_none());
    r.advance(20);
    gate.notify_one();
    assert_eq!(upload.await, 413, "5 were left of the day it began on");
    assert_left(&app, &ann, 30, "the new day").await;
}

#[tokio::test]
async fn a_form_still_being_read_from_the_day_before_takes_no_room_from_a_new_one() {
    let r = upload_rig();
    let app = r.app();
    let ann = signed_in(&r, &app, "ann").await;
    // All forms of one day may hold 630 together: the day's 30 and one body of 600.
    let form = form_of("b7", &[("Content-Disposition: form-data; name=\"a\"", 400)]);
    let mut under_way = Box::pin(send(&app, cut_form(&ann, 600, &[form[..400].to_vec()], false)));
    assert!(futures::future::poll_immediate(&mut under_way).await.is_none());
    let media = "multipart/form-data; boundary=b7";
    assert_eq!(attached(&app, &ann, media, form.clone(), true).await, 413, "one day's room is shared");
    r.advance(86_400);
    let ann = signed_in(&r, &app, "ann").await;
    assert_eq!(attached(&app, &ann, media, form, true).await, 200, "the new day has its own");
}

#[tokio::test]
async fn a_signed_in_form_that_keeps_coming_is_not_cut_at_the_body_limit() {
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;
    let r = upload_rig();
    let app = r.app();
    let (id, csrf) = signed_in(&r, &app, "ann").await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let limit = std::time::Duration::from_secs(1);
    let counts = public_limits::Config::default();
    let limits = ragon_web_server::public_serve::ServeLimits { header: LONG, body: limit, stall: LONG, grace: LONG, counts };
    let page = tokio::spawn(ragon_web_server::public_serve::serve(listener, app, limits, std::future::pending()));
    // The first request on its connection, in pieces that take longer than the limit together.
    let form = form_of("b7", &[(r#"Content-Disposition: form-data; name="a"; filename="b""#, 20)]);
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let head = format!(
        "POST /forge/ann/repo/issues/attachments HTTP/1.1\r\nHost: a\r\nConnection: close\r\nCookie: __Host-ragon_session={id}\r\nx-ragon-csrf: {csrf}\r\nContent-Type: multipart/form-data; boundary=b7\r\nContent-Length: {}\r\n\r\n",
        form.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    for piece in form.chunks(form.len().div_ceil(6)) {
        // It may be answered and closed already; the answer tells.
        let _ = stream.write_all(piece).await;
        tokio::time::sleep(limit / 4).await;
    }
    let mut answer = String::new();
    tokio::time::timeout(LONG, stream.read_to_string(&mut answer)).await.expect("no answer").unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    page.abort();
}

// ---- what outlives the process: the revocation journal, `unlock`, the access log ----

fn journal_of(dir: &std::path::Path) -> String {
    std::fs::read_to_string(dir.join("revocations.json")).unwrap_or_default()
}

#[tokio::test]
async fn a_restart_revokes_the_refresh_tokens_of_the_sessions_it_ended() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("web-public");
    {
        let before = rig();
        before.svc.keep_in(&store).unwrap();
        signed_in(&before, &before.app(), "ann").await;
        assert!(journal_of(&store).contains("refresh-secret-0"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(store.join("revocations.json")).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
    // The server is gone with its sessions; the one that replaces it owes the primary the revoke.
    let after = rig();
    after.svc.keep_in(&store).unwrap();
    after.svc.drain_revocations().await;
    assert_eq!(after.accts.revoked(), vec!["refresh-secret-0".to_string()]);
    assert!(!journal_of(&store).contains("refresh-secret"), "{}", journal_of(&store));
}

#[tokio::test]
async fn the_journal_keeps_a_token_until_the_primary_confirms_it_and_follows_a_renewal() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("web-public");
    let r = rig();
    r.svc.keep_in(&store).unwrap();
    let app = r.app();
    let (id, _) = signed_in(&r, &app, "ann").await;
    r.accts.inner.lock().unwrap().expired.push("access-secret-0".into());
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 200);
    let kept = journal_of(&store);
    assert!(kept.contains("\"refresh-secret-0-renewed\"") && !kept.contains("\"refresh-secret-0\""), "{kept}");
    r.accts.inner.lock().unwrap().revoke_failures = 1;
    r.svc.end_all().await;
    assert!(journal_of(&store).contains("refresh-secret-0-renewed"), "not yet confirmed");
    assert_eq!(send(&app, get_with("/thing", &id)).await.status, 401);
    r.advance(31);
    r.svc.flush_revocations().await;
    assert!(!journal_of(&store).contains("refresh-secret"));
}

#[tokio::test]
async fn a_node_that_never_served_the_page_gets_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let r = rig();
    r.svc.keep_in(&dir.path().join("web-public")).unwrap();
    r.svc.drain_revocations().await;
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn a_second_web_server_never_takes_the_journal_of_the_one_that_serves() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("web-public");
    let serving = rig();
    serving.svc.keep_in(&store).unwrap();
    signed_in(&serving, &serving.app(), "ann").await;
    let second = rig();
    assert!(second.svc.keep_in(&store).is_err());
    second.svc.drain_revocations().await;
    assert!(second.accts.revoked().is_empty());
}

#[tokio::test]
async fn no_session_is_given_whose_token_cannot_be_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("not-a-folder");
    std::fs::write(&store, b"").unwrap();
    let r = rig();
    r.svc.keep_in(&store).unwrap();
    let got = login(&r.app(), "ann", GOOD).await;
    assert_eq!(got.status, 401, "{}", got.body);
    assert_eq!(r.accts.revoked(), vec!["refresh-secret-0".to_string()]);
}

#[tokio::test]
async fn unlock_lifts_a_lockout_at_the_next_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("web-public");
    let r = rig();
    r.svc.keep_in(&store).unwrap();
    let app = r.app();
    // Wrong passwords from many addresses, so the account is what gets refused.
    for n in 0..40 {
        send(&app, login_req(&format!("203.0.113.{n}"), "ann", "wrong wrong wrong")).await;
        r.advance(61);
        if send(&app, login_req("198.51.100.7", "ann", GOOD)).await.status != 200 {
            break;
        }
    }
    for n in 100..140 {
        send(&app, login_req(&format!("203.0.113.{n}"), "ann", "wrong wrong wrong")).await;
    }
    assert_ne!(send(&app, login_req("198.51.100.8", "ann", GOOD)).await.status, 200, "locked out");
    // What `ragon-admin web public unlock Ann` leaves behind: the hash of the account key.
    std::fs::create_dir_all(store.join("unlock")).unwrap();
    let request = store.join("unlock").join(ragon_web_server::auth::sha256_hex("ann"));
    std::fs::write(&request, b"").unwrap();
    assert_eq!(send(&app, login_req("198.51.100.8", " Ann", GOOD)).await.status, 200);
    assert!(!request.exists(), "carried out once");
}

#[tokio::test]
async fn the_access_log_names_each_request_and_holds_no_secret() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("log");
    let r = rig();
    r.svc.keep_in(&dir.path().join("web-public")).unwrap();
    // The listener names the address before the log sees the request.
    let app = with_test_addr(ragon_web_server::public_log::logged(r.app(), logs.clone(), None, Default::default()));
    login(&app, "ann", "a-wrong-password-here").await;
    let (id, _) = signed_in(&r, &app, "ann").await;
    assert_eq!(send(&app, get_with("/thing?token=query-secret", &id)).await.status, 200);
    assert_eq!(send(&app, post_with("/thing", &id, None, "")).await.status, 403);
    // `audit_lines` also checks that every file is the owner's alone.
    let text = audit_lines(&logs);
    let rows: Vec<serde_json::Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    for (route, status, reason) in [
        ("/auth/login", 401, serde_json::json!("WrongPassword")),
        ("/auth/login", 200, serde_json::json!("Signed")),
        ("other", 200, serde_json::json!(null)),
        // Refused for the missing CSRF token: still the account's request.
        ("other", 403, serde_json::json!("RequestRefused")),
    ] {
        let named = |row: &&serde_json::Value| row["route"] == route && row["status"] == status && row["reason"] == reason;
        let row = rows.iter().find(named).unwrap_or_else(|| panic!("{route} {status}: {text}"));
        assert_eq!((&row["account"], &row["address"]), (&serde_json::json!("ann"), &serde_json::json!("198.51.100.1")), "{text}");
    }
    for secret in ["a-wrong-password-here", GOOD, "query-secret", "refresh-secret", "access-secret", id.as_str()] {
        assert!(!text.contains(secret), "{secret}");
    }
}
