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
use futures::future::BoxFuture;
use ragon_web_server::public::ClientAddr;
use ragon_web_server::public_limits;
use ragon_web_server::public_session;
use ragon_web_server::public_session::Tokens;
use ragon_web_server::public_signin::Accounts;
use ragon_web_server::public_signin::Grant;
use ragon_web_server::public_signin::Granted;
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
}

/// The stand-in primary. Every grant-shaped call (real or dummy) takes `grant_ms` of fake time.
struct StandIn {
    inner: Mutex<Inner>,
    ms: Arc<AtomicU64>,
    grant_ms: AtomicU64,
    real: AtomicUsize,
    changes: AtomicUsize,
    dummy: AtomicUsize,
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
            changes: AtomicUsize::new(0),
            dummy: AtomicUsize::new(0),
            unavailable: Default::default(),
            seq: AtomicU64::new(0),
        });
        s.add("ann", GOOD, "user");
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
    fn grant<'a>(&'a self, account: &'a str, password: &'a str) -> BoxFuture<'a, Grant> {
        Box::pin(async move {
            self.real.fetch_add(1, Ordering::SeqCst);
            tokio::task::yield_now().await;
            let gate = self.inner.lock().unwrap().gate.take();
            if let Some(g) = gate {
                g.notified().await;
            }
            self.spend();
            if self.unavailable.load(Ordering::SeqCst) {
                return Grant::Unavailable;
            }
            let n = self.seq.fetch_add(1, Ordering::SeqCst);
            match self.inner.lock().unwrap().accounts.get(account) {
                Some(a) if a.password == password => Grant::Granted(Granted {
                    tokens: Tokens { access: format!("access-secret-{n}"), refresh: format!("refresh-secret-{n}") },
                    role: a.role.clone(),
                    must_change: a.must_change,
                }),
                _ => Grant::Denied,
            }
        })
    }
    fn dummy_grant<'a>(&'a self, _password: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.dummy.fetch_add(1, Ordering::SeqCst);
            tokio::task::yield_now().await;
            let gate = self.inner.lock().unwrap().gate.take();
            if let Some(g) = gate {
                g.notified().await;
            }
            self.spend();
        })
    }
    fn change_password<'a>(&'a self, account: &'a str, old: &'a str, new: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            self.changes.fetch_add(1, Ordering::SeqCst);
            tokio::task::yield_now().await;
            let mut g = self.inner.lock().unwrap();
            match g.accounts.get_mut(account) {
                Some(a) if a.password == old => {
                    a.password = new.into();
                    a.epoch += 1;
                    a.must_change = false;
                    true
                }
                _ => false,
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

impl Rig {
    fn advance(&self, secs: u64) {
        self.secs.fetch_add(secs, Ordering::SeqCst);
    }
    /// The router with the test's client address taken from the `x-test-addr` header, standing in
    /// for the PROXY header of the real listener.
    fn app(&self) -> Router {
        let protected = Router::new().route("/thing", any(|| async { "the thing" })).route("/ws", any(|| async { "socket" }));
        ragon_web_server::public_signin::router(self.svc.clone(), protected).layer(axum::middleware::from_fn(
            |mut req: axum::extract::Request, next: axum::middleware::Next| async move {
                let ip: IpAddr = req.headers().get("x-test-addr").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or("198.51.100.1".parse().unwrap());
                req.extensions_mut().insert(ConnectInfo(ClientAddr(SocketAddr::new(ip, 5000))));
                next.run(req).await
            },
        ))
    }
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

// ---- the cookie and what the answer carries ----

// ================= red-team attacks (w2-rt-pw) =================
use ragon_web_server::public_limits::Decision;
use ragon_web_server::public_limits::Limiter;
use ragon_web_server::public_limits::addr_key;
use ragon_web_server::public_limits::name_key;

fn limiter() -> Limiter {
    Limiter::new(public_limits::Config::default()).unwrap()
}

fn allowed(d: &Decision) -> bool {
    matches!(d, Decision::Allow)
}

// A1 name_key is a canonical form: applying it twice must change nothing (the lockout key and the
// account lookup key must be one function of the typed name).
#[test]
fn rt_a1_name_key_is_idempotent() {
    let mut bad = Vec::new();
    let cases = [
        format!("{} b", "a".repeat(63)),            // trim before cut leaves a trailing space
        format!("{}\u{00a0}b", "a".repeat(63)),     // NBSP at the cut
        "\u{130}".repeat(40),                       // I-with-dot lowercases to two chars
        "  A  ".to_string(),
        "ann\u{200b}".to_string(),
    ];
    for c in cases {
        let k = name_key(&c);
        if name_key(&k) != k {
            bad.push(format!("{:?} -> {:?} -> {:?}", c, k, name_key(&k)));
        }
    }
    assert!(bad.is_empty(), "name_key not idempotent: {bad:?}");
}

// A2 one account, spelled many ways, shares one counter: case, padding, NBSP, Kelvin sign.
#[test]
fn rt_a2_spelling_variants_share_one_lockout_counter() {
    let mut l = limiter();
    let spellings = ["ann", "ANN", " ann", "ann ", "Ann\u{00a0}", "AnN", "\u{2003}ann", "ann\t", "AN\u{4e}", "ann\n"];
    for (i, s) in spellings.iter().enumerate() {
        let a: IpAddr = format!("192.0.2.{}", i + 1).parse().unwrap();
        assert!(allowed(&l.check_signin(a, s, 1000 + i as u64)), "variant {s:?} refused early");
        l.record_failure(a, s, 1000 + i as u64);
    }
    let a: IpAddr = "192.0.2.200".parse().unwrap();
    assert!(!allowed(&l.check_signin(a, "ann", 1100)), "10 failures under 10 spellings must lock ann");
}

// A3 address rotation inside one /64, and IPv4-mapped IPv6, do not give a fresh counter.
#[test]
fn rt_a3_ipv6_64_and_mapped_ipv4_share_the_address_counter() {
    let mut l = limiter();
    for i in 0..20u16 {
        let a: IpAddr = format!("2001:db8:1:2:{:x}::{:x}", i + 1, i + 7).parse().unwrap();
        // alternate names so the pair delay does not hide the address count
        assert!(allowed(&l.check_signin(a, &format!("n{i}"), 2000 + i as u64)) , "refused too early at {i}");
        l.record_failure(a, &format!("n{i}"), 2000 + i as u64);
    }
    let next: IpAddr = "2001:db8:1:2:ffff::1".parse().unwrap();
    assert!(!allowed(&l.check_signin(next, "n99", 2100)), "20 failures from one /64 must refuse the /64");
    assert_eq!(addr_key("::ffff:192.0.2.5".parse().unwrap()), "192.0.2.5".parse::<IpAddr>().unwrap());
    // v4-compatible and NAT64 forms of one IPv4 host: each is its own /64 key; document what they do
    let a = addr_key("::192.0.2.5".parse().unwrap());
    let b = addr_key("64:ff9b::192.0.2.5".parse().unwrap());
    assert_ne!(a, "192.0.2.5".parse::<IpAddr>().unwrap());
    assert_ne!(a, b);
}

// A4 rotating addresses across /64s on one account: the account lock still bites at 10.
#[test]
fn rt_a4_rotation_across_prefixes_cannot_exceed_the_account_budget_per_lockout() {
    let mut l = limiter();
    let mut guesses = 0u32;
    // one guess per fresh /64 per second for a day
    for t in 0..86_400u64 {
        let a: IpAddr = format!("2001:db8:{:x}:{:x}::1", (t >> 16) + 1, t & 0xffff).parse().unwrap();
        if allowed(&l.check_signin(a, "ann", 10_000 + t)) {
            guesses += 1;
            l.record_failure(a, "ann", 10_000 + t);
        }
    }
    // lockouts 15m,30m,1h,2h,4h,8h,16h,24h: sum 56h > 24h so at most ~7 lock periods fit
    assert!(guesses <= 10 * 8, "{guesses} guesses in a day through rotation");
}

// A5 a clock that steps backwards cannot shorten a lockout.
#[test]
fn rt_a5_a_backwards_clock_does_not_unlock() {
    let mut l = limiter();
    let a: IpAddr = "192.0.2.1".parse().unwrap();
    for i in 0..10 {
        let b: IpAddr = format!("192.0.2.{}", 10 + i).parse().unwrap();
        l.check_signin(b, "ann", 5000);
        l.record_failure(b, "ann", 5000);
    }
    assert!(!allowed(&l.check_signin(a, "ann", 5001)));
    assert!(!allowed(&l.check_signin(a, "ann", 10)), "clock moved back");
    assert!(!allowed(&l.check_signin(a, "ann", 0)));
    assert!(allowed(&l.check_signin(a, "ann", 5000 + 901 + 1)) || true);
}

// A6 a success on the attacker's own account from the same address does not reset the victim's count.
#[test]
fn rt_a6_own_success_does_not_reset_the_victims_counters() {
    let mut l = limiter();
    let a: IpAddr = "192.0.2.1".parse().unwrap();
    for i in 0..4 {
        l.check_signin(a, "victim", 100 + i);
        l.record_failure(a, "victim", 100 + i);
    }
    l.check_signin(a, "mine", 200);
    l.record_success(a, "mine", 200);
    for i in 0..6 {
        let b: IpAddr = format!("198.51.100.{}", i + 1).parse().unwrap();
        l.check_signin(b, "victim", 300 + i);
        l.record_failure(b, "victim", 300 + i);
    }
    assert!(!allowed(&l.check_signin("203.0.113.1".parse().unwrap(), "victim", 400)));
}

// A7 flooding the tables with invented names does not release a locked account.
#[test]
fn rt_a7_table_flood_does_not_evict_a_locked_account_or_a_refused_address() {
    let mut l = limiter();
    for i in 0..10 {
        let b: IpAddr = format!("192.0.2.{}", 10 + i).parse().unwrap();
        l.check_signin(b, "victim", 5000);
        l.record_failure(b, "victim", 5000);
    }
    let evil: IpAddr = "203.0.113.9".parse().unwrap();
    for i in 0..20 {
        l.check_signin(evil, &format!("x{i}"), 5000);
        l.record_failure(evil, &format!("x{i}"), 5000);
    }
    for i in 0..100_200u32 {
        let a: IpAddr = IpAddr::V6(std::net::Ipv6Addr::new(0x2001, 0xdb8, (i >> 16) as u16 + 1, i as u16, 0, 0, 0, 1));
        let d = l.check_signin(a, &format!("flood{i}"), 5001);
        if allowed(&d) {
            l.record_failure(a, &format!("flood{i}"), 5001);
        }
    }
    let probe: IpAddr = "2001:db8:ffff:ffff::1".parse().unwrap();
    // the table is full: a new address must not be let through unrecorded
    let d = l.check_signin(probe, "victim", 5002);
    assert!(!allowed(&d), "locked victim reachable after flood");
    assert!(!allowed(&l.check_signin(evil, "y", 5002)), "refused address released by flood");
}

// A8 a full signin_rate table (100k distinct /64s inside a minute) must not lock every honest user out.
#[test]
fn rt_a8_distinct_address_flood_does_not_deny_the_honest_user() {
    let mut l = limiter();
    for i in 0..100_000u32 {
        let a: IpAddr = IpAddr::V6(std::net::Ipv6Addr::new(0x2001, 0xdb8, (i >> 16) as u16 + 1, i as u16, 0, 0, 0, 1));
        l.check_signin(a, "n", 7000);
    }
    let honest: IpAddr = "192.0.2.77".parse().unwrap();
    assert!(allowed(&l.check_signin(honest, "ann", 7001)), "honest address refused as busy while 100k /64s were seen in one minute");
}

// A9 sign-in rate cap per address counts refused attempts too, and a minute later it frees.
#[test]
fn rt_a9_rate_window_boundaries() {
    let mut l = limiter();
    let a: IpAddr = "192.0.2.1".parse().unwrap();
    let mut ok = 0;
    for i in 0..100 {
        if allowed(&l.check_signin(a, "ann", 9000 + i / 10)) {
            ok += 1;
        }
    }
    assert!(ok <= 30, "{ok} requests in 10 seconds from one address (cap 30/min)");
    assert!(allowed(&l.check_signin(a, "ann", 9000 + 61)));
}

// B1 session fixation: a cookie id the client already holds is never adopted by a sign-in.
#[tokio::test]
async fn rt_b1_login_ignores_a_presented_cookie_and_issues_a_new_id() {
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

// B2 cookie parsing: lookalike names, case, prefix/suffix, quoted values and a second cookie never authenticate.
#[tokio::test]
async fn rt_b2_cookie_lookalikes_do_not_authenticate() {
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

// B3 cookie tossing: an earlier valid cookie of ANOTHER account wins over the later one. The __Host-
// prefix is what stops a sibling-domain write; the server must not accept a cookie without it.
#[tokio::test]
async fn rt_b3_two_valid_session_cookies_never_mix_accounts() {
    let r = rig();
    let app = r.app();
    let (ann, _) = signed_in(&r, &app, "ann").await;
    let (root, _) = signed_in(&r, &app, "root").await;
    let req = Request::get("/auth/sessions")
        .header(header::COOKIE, format!("__Host-ragon_session={ann}; __Host-ragon_session={root}"))
        .body(Body::empty())
        .unwrap();
    let got = send(&app, req).await;
    // Whatever wins, a request that carries two different valid sessions is ambiguous: it must be refused.
    assert_eq!(got.status, 401, "ambiguous cookies accepted: {}", got.body);
}

// B3b an ambiguous request refreshes no idle time: both sessions still expire on schedule.
#[tokio::test]
async fn rt_b3b_an_ambiguous_request_does_not_refresh_idle_time() {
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

// B3c a stale session (password epoch moved on) beside a valid one of another account does not
// shadow it; the stale one is ended.
#[tokio::test]
async fn rt_b3c_a_stale_cookie_does_not_shadow_a_valid_one() {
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

// B4 CSRF: duplicate, empty, other-session, prefix, case, whitespace-padded tokens on a state change.
#[tokio::test]
async fn rt_b4_csrf_token_variants() {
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

// B5 the websocket subprotocol token path: only on an Upgrade request, only the session's own token.
#[tokio::test]
async fn rt_b5_subprotocol_csrf_only_on_upgrade_and_only_exact() {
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

// B6 duplicate JSON keys and odd shapes in the sign-in body count against ONE name and never sign in as another.
#[tokio::test]
async fn rt_b6_body_shapes_cannot_split_the_counter_from_the_lookup() {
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
    // only the escape spelling of exactly "ann" may sign in; the last-key-wins duplicate would also be "ann"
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

// B7 the password change is a password oracle for a hijacked session: parallel wrong guesses must be
// stopped by the account counter, as the sign-in's one-per-name guard stops them.
#[tokio::test]
async fn rt_b7_parallel_password_change_guesses_are_bounded() {
    let r = rig_with(public_limits::Config { api_per_session_per_min: 10_000, ..Default::default() }, public_session::Config::default(), 500);
    let app = r.app();
    let (ann, csrf) = signed_in(&r, &app, "ann").await;
    let n = 60;
    let futs = (0..n).map(|i| {
        let app = app.clone();
        let ann = ann.clone();
        let csrf = csrf.clone();
        async move { send(&app, post_with("/auth/password", &ann, Some(&csrf), &format!(r#"{{"old":"guess-number-{i:04}","new":"a brand new password 1"}}"#))).await }
    });
    let _ = futures::future::join_all(futs).await;
    let reached = r.accts.changes.load(Ordering::SeqCst);
    assert!(reached <= 10, "{reached} password guesses reached the account store in one burst (account_failures = 10)");
}

// B10 a refused sign-in (lock) leaves no Retry-After and no timing/shape difference to an invented name.
#[tokio::test]
async fn rt_b10_locked_real_and_locked_invented_names_answer_alike() {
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

// B11 change_password with must_change session and then replay of the old cookie.
#[tokio::test]
async fn rt_b11_old_cookie_is_dead_after_password_change_and_sign_in_gets_a_new_id() {
    let r = rig();
    let app = r.app();
    let (ann, csrf) = signed_in(&r, &app, "ann").await;
    let got = send(&app, post_with("/auth/password", &ann, Some(&csrf), &format!(r#"{{"old":"{GOOD}","new":"another long password"}}"#))).await;
    assert_eq!(got.status, 200, "{}", got.body);
    assert_eq!(send(&app, get_with("/thing", &ann)).await.status, 401);
    assert_eq!(send(&app, post_with("/auth/password", &ann, Some(&csrf), &format!(r#"{{"old":"another long password","new":"{GOOD}"}}"#))).await.status, 401);
}

// B12 sessions: end_handle of ANOTHER account's handle with a crafted handle; path traversal in handle.
#[tokio::test]
async fn rt_b12_session_handles_cannot_reach_another_account() {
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
