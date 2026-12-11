//! PW6/PW7 wiring (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §6, §8, §9) against stand-ins: the account
//! store is a table in memory, the clock and the answer-time pause are counters, the relay box is a
//! client that writes the PROXY v2 header and speaks TLS with a test certificate. Loopback only; no
//! network, no real account, no waiting.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Router;
use futures::future::BoxFuture;
use ragon_web_server::public;
use ragon_web_server::public_config;
use ragon_web_server::public_control;
use ragon_web_server::public_journal::FileJournal;
use ragon_web_server::public_journal::Journal;
use ragon_web_server::public_journal::MemJournal;
use ragon_web_server::public_log::NoLog;
use ragon_web_server::public_session::Tokens;
use ragon_web_server::public_signin::Accounts;
use ragon_web_server::public_signin::Grant;
use ragon_web_server::public_signin::Granted;
use ragon_web_server::public_signin::Service;
use ragon_web_server::public_signin::Standing;
use ragon_web_server::public_signin::Timing;
use ragon_web_server::public_signin::Why;
use ragon_web_server::public_serve;
use ragon_web_server::public_serve::Runtime;
use rustls::pki_types::pem::PemObject;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

const NAME: &str = "chat.example.org";
const GOOD: &str = "correct horse battery";

/// A fresh, empty directory made by this call alone: `create_dir` fails when the path exists, so
/// nothing already there is ever deleted or reused.
fn scratch(tag: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    loop {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let d = std::env::temp_dir().join(format!("ragon-public-wiring-{tag}-{}-{nanos}-{n}", std::process::id()));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&d) {
            Ok(()) => return d,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => panic!("cannot make a scratch directory: {e}"),
        }
    }
}

// ---- stand-ins ----

#[derive(Default)]
struct Acc {
    accounts: Mutex<BTreeMap<String, bool>>, // name -> barred by the store
    revoked: Mutex<Vec<String>>,
    fail_revoke: AtomicBool,
    seq: AtomicU64,
    dummy: AtomicUsize,
    real: AtomicUsize,
    pause_revoke: AtomicBool,
    pause_grant: AtomicBool,
    reached: tokio::sync::Notify,
    resume: tokio::sync::Notify,
}

impl Acc {
    fn new(names: &[&str]) -> Arc<Acc> {
        let a = Arc::new(Acc::default());
        for n in names {
            a.accounts.lock().unwrap().insert(n.to_string(), false);
        }
        a
    }
    fn revoked(&self) -> Vec<String> {
        self.revoked.lock().unwrap().clone()
    }
}

impl Accounts for Acc {
    fn standing(&self, account: &str) -> Option<Standing> {
        self.accounts.lock().unwrap().get(account).map(|b| Standing { barred: *b, epoch: 1, deny_generation: 0 })
    }
    fn grant<'a>(&'a self, account: &'a str, password: &'a str) -> BoxFuture<'a, Grant> {
        Box::pin(async move {
            if self.pause_grant.swap(false, Ordering::SeqCst) {
                self.reached.notify_one();
                self.resume.notified().await;
            }
            self.real.fetch_add(1, Ordering::SeqCst);
            if self.accounts.lock().unwrap().contains_key(account) && password == GOOD {
                let n = self.seq.fetch_add(1, Ordering::SeqCst);
                Grant::Granted(Granted {
                    tokens: Tokens { access: format!("access-{n}"), refresh: format!("refresh-{n}") },
                    role: "user".into(),
                    must_change: false,
                })
            } else {
                Grant::Denied
            }
        })
    }
    fn dummy_grant<'a>(&'a self, _: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.dummy.fetch_add(1, Ordering::SeqCst);
        })
    }
    fn change_password<'a>(&'a self, _: &'a str, _: &'a str, _: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async { false })
    }
    fn revoke<'a>(&'a self, tokens: Tokens) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            if self.pause_revoke.swap(false, Ordering::SeqCst) {
                self.reached.notify_one();
                self.resume.notified().await;
            }
            if self.fail_revoke.load(Ordering::SeqCst) {
                return false;
            }
            self.revoked.lock().unwrap().push(tokens.refresh);
            true
        })
    }
}

struct FakeTiming {
    ms: AtomicU64,
    pauses: Mutex<Vec<u64>>,
}

impl FakeTiming {
    fn new() -> Arc<FakeTiming> {
        Arc::new(FakeTiming { ms: AtomicU64::new(0), pauses: Mutex::new(Vec::new()) })
    }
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

fn settings(extra: &str) -> public_config::Settings {
    match public_config::parse(&format!("enabled = true\nname = \"{NAME}\"\n{extra}")).unwrap() {
        public_config::Loaded::Enabled(s) => *s,
        public_config::Loaded::Disabled => panic!("disabled"),
    }
}

struct World {
    dir: PathBuf,
    acc: Arc<Acc>,
    secs: Arc<AtomicU64>,
    timing: Arc<FakeTiming>,
    rt: Arc<Runtime>,
}

fn world_in(dir: &Path, acc: Arc<Acc>, secs: Arc<AtomicU64>, extra: &str) -> World {
    let timing = FakeTiming::new();
    let clock = {
        let secs = secs.clone();
        Arc::new(move || secs.load(Ordering::SeqCst)) as Arc<dyn Fn() -> u64 + Send + Sync>
    };
    let rt = public_serve::build(&settings(extra), &dir.join("web-public"), acc.clone(), Router::new(), clock, timing.clone()).unwrap();
    World { dir: dir.to_path_buf(), acc, secs, timing, rt: Arc::new(rt) }
}

fn world(tag: &str, extra: &str) -> World {
    world_in(&scratch(tag), Acc::new(&["account-a", "account-b"]), Arc::new(AtomicU64::new(1_800_000_000)), extra)
}

/// A configuration file as an admin would leave it: owner-writable only.
fn write_config(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

fn ip(n: u8) -> IpAddr {
    format!("198.51.100.{n}").parse().unwrap()
}

// ---- TLS through a stand-in route ----

struct Fixture {
    ca: rustls::pki_types::CertificateDer<'static>,
    server: Arc<rustls::ServerConfig>,
}

fn fixture() -> Fixture {
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca = rcgen::CertifiedIssuer::self_signed(ca_params, ca_key).unwrap();
    let key = rcgen::KeyPair::generate().unwrap();
    let certificate = rcgen::CertificateParams::new(vec![NAME.to_string()]).unwrap().signed_by(&key, &ca).unwrap();
    let chain = rustls::pki_types::CertificateDer::pem_slice_iter(certificate.pem().as_bytes()).collect::<Result<Vec<_>, _>>().unwrap();
    let key = rustls::pki_types::PrivateKeyDer::from_pem_slice(key.serialize_pem().as_bytes()).unwrap();
    Fixture { ca: ca.der().clone(), server: public::tls_config(chain, key).unwrap() }
}

const TAG: &[u8] = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn proxy_v2(client: [u8; 4], port: u16) -> Vec<u8> {
    let mut out = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
    out.extend([0x21, 0x11, 0, (12 + 3 + TAG.len()) as u8]);
    out.extend(client);
    out.extend([10, 0, 0, 1]);
    out.extend(port.to_be_bytes());
    out.extend(443u16.to_be_bytes());
    out.extend([public::ROUTE_TLV, 0, TAG.len() as u8]);
    out.extend(TAG);
    out
}

fn connector(f: &Fixture) -> tokio_rustls::TlsConnector {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(f.ca.clone()).unwrap();
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    tokio_rustls::TlsConnector::from(Arc::new(client))
}

type Tls = tokio_rustls::client::TlsStream<TcpStream>;

async fn connect(f: &Fixture, port: u16, client: [u8; 4]) -> Tls {
    let mut tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    tcp.write_all(&proxy_v2(client, 40_000)).await.unwrap();
    let name = rustls::pki_types::ServerName::try_from(NAME.to_string()).unwrap();
    connector(f).connect(name, tcp).await.unwrap()
}

/// One request through the stand-in route, the answer text (None: closed with no answer).
async fn ask(f: &Fixture, port: u16, client: [u8; 4], request: &str) -> Option<String> {
    let work = async {
        let mut tls = connect(f, port, client).await;
        tls.write_all(request.as_bytes()).await.ok()?;
        let mut answer = Vec::new();
        let _ = tls.read_to_end(&mut answer).await;
        (!answer.is_empty()).then(|| String::from_utf8_lossy(&answer).to_string())
    };
    tokio::time::timeout(Duration::from_secs(15), work).await.ok().flatten()
}

fn get(path: &str, extra: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nHost: {NAME}\r\n{extra}Connection: close\r\n\r\n")
}

fn post(path: &str, body: &str, extra: &str) -> String {
    format!(
        "POST {path} HTTP/1.1\r\nHost: {NAME}\r\nOrigin: https://{NAME}\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn status(answer: &str) -> &str {
    answer.lines().next().unwrap_or_default()
}

fn header<'a>(answer: &'a str, name: &str) -> Option<&'a str> {
    answer.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim()))
}

async fn launch(w: &World, f: &Fixture) -> public_serve::Running {
    public_serve::launch(w.rt.clone(), f.server.clone(), Arc::new(|_| true), TAG.to_vec(), 0).await.unwrap()
}

fn logged(w: &World) -> String {
    let mut all = String::new();
    if let Ok(entries) = std::fs::read_dir(w.dir.join("web-public")) {
        for e in entries.flatten() {
            if e.file_name().to_string_lossy().starts_with("access-") {
                all.push_str(&std::fs::read_to_string(e.path()).unwrap());
            }
        }
    }
    all
}

// ---- start: nothing changes unless the file enables it ----

#[tokio::test]
async fn without_the_file_or_with_it_off_nothing_starts_and_nothing_is_written() {
    let home = scratch("start-off");
    let state = home.join("state");
    assert!(public_serve::start(&home, &state).await.unwrap().is_none());
    let config = public_config::path_for(&home);
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    write_config(&config, "enabled = false\nname = \"chat.example.org\"\n");
    assert!(public_serve::start(&home, &state).await.unwrap().is_none());
    assert!(!state.exists(), "no state directory was made");
}

#[tokio::test]
async fn an_enabled_node_that_cannot_open_says_why_and_stays_closed() {
    let home = scratch("start-closed");
    let state = home.join("state");
    let config = public_config::path_for(&home);
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    write_config(&config, "enabled = true\nname = \"chat.example.org\"\n");
    // The live account store is a later row: closed, with the reason.
    assert!(public_serve::start(&home, &state).await.err().unwrap().contains("account bridge"));
    // A typo in the file is an error too, never the defaults.
    write_config(&config, "enabled = true\nname = \"chat.example.org\"\n[limits]\nacount_failures = 3\n");
    assert!(public_serve::start(&home, &state).await.err().unwrap().contains("web-public.toml"));
}

#[test]
fn the_certificate_is_read_only_from_private_regular_files() {
    let f = fixture();
    let _ = f;
    let dir = scratch("tls");
    assert!(public_serve::load_tls(&dir).unwrap().is_none(), "no certificate yet");
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec![NAME.to_string()]).unwrap().self_signed(&key).unwrap();
    std::fs::write(dir.join(public_serve::CERT_FILE), cert.pem()).unwrap();
    std::fs::write(dir.join(public_serve::KEY_FILE), key.serialize_pem()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.join(public_serve::KEY_FILE), std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(public_serve::load_tls(&dir).unwrap_err().contains("owner only"));
        std::fs::set_permissions(dir.join(public_serve::KEY_FILE), std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    assert!(public_serve::load_tls(&dir).unwrap().is_some());
    std::fs::write(dir.join(public_serve::CERT_FILE), "not a certificate").unwrap();
    assert!(public_serve::load_tls(&dir).is_err(), "junk is an error, not no certificate");
}

// ---- the page, the sign-in and the list over the route ----

#[tokio::test(flavor = "multi_thread")]
async fn a_visitor_gets_the_sign_in_page_signs_in_and_sees_and_ends_their_sessions() {
    let f = fixture();
    let w = world("route", "");
    let run = launch(&w, &f).await;
    let port = run.addr.port();

    // Nothing but the page before sign-in: "/" sends a browser to it, everything else is a bare 401.
    let r = ask(&f, port, [203, 0, 113, 9], &get("/", "")).await.unwrap();
    assert!(status(&r).contains("303") && header(&r, "location") == Some("/signin"), "{r}");
    let r = ask(&f, port, [203, 0, 113, 9], &get("/settings/sessions", "")).await.unwrap();
    assert!(status(&r).contains("401"), "{r}");
    let page = ask(&f, port, [203, 0, 113, 9], &get("/signin", "")).await.unwrap();
    assert!(status(&page).contains("200"), "{page}");
    assert!(header(&page, "content-security-policy").unwrap().contains("script-src 'self'"));
    assert!(!page.contains("<script>") && page.contains("src=\"/signin.js\""), "no inline script");
    for leak in ["version", "model", "node id"] {
        assert!(!page.to_lowercase().contains(leak), "the page leaks {leak}");
    }
    let js = ask(&f, port, [203, 0, 113, 9], &get("/signin.js", "")).await.unwrap();
    assert!(js.contains("/auth/login") && !js.contains("localStorage"), "the page keeps nothing in the browser");

    // A wrong password and an unknown name answer alike.
    let wrong = ask(&f, port, [203, 0, 113, 9], &post("/auth/login", r#"{"username":"account-a","password":"not the one at all"}"#, "")).await.unwrap();
    let unknown = ask(&f, port, [203, 0, 113, 9], &post("/auth/login", r#"{"username":"nobody","password":"not the one at all"}"#, "")).await.unwrap();
    assert!(status(&wrong).contains("401") && status(&unknown).contains("401"));
    assert_eq!(wrong.split("\r\n\r\n").nth(1), unknown.split("\r\n\r\n").nth(1));

    // Sign in: the cookie has every attribute of PW-29.
    let ok = ask(&f, port, [203, 0, 113, 9], &post("/auth/login", &format!(r#"{{"username":"Account-A","password":"{GOOD}"}}"#), "")).await.unwrap();
    assert!(status(&ok).contains("200"), "{ok}");
    let cookie_line = header(&ok, "set-cookie").unwrap().to_string();
    for part in ["__Host-ragon_session=", "HttpOnly", "Secure", "SameSite=Strict", "Path=/"] {
        assert!(cookie_line.contains(part), "{cookie_line}");
    }
    assert!(!cookie_line.contains("Domain"));
    let cookie = cookie_line.split(';').next().unwrap().to_string();
    let csrf = ok.split("\"csrf\":\"").nth(1).unwrap().split('"').next().unwrap().to_string();

    // The Settings page and the list.
    let sessions = ask(&f, port, [203, 0, 113, 9], &get("/settings/sessions", &format!("Cookie: {cookie}\r\n"))).await.unwrap();
    assert!(status(&sessions).contains("200") && sessions.contains("/settings/sessions.js"), "{sessions}");
    let list = ask(&f, port, [203, 0, 113, 9], &get("/auth/sessions", &format!("Cookie: {cookie}\r\n"))).await.unwrap();
    assert!(list.contains("\"current\":true"), "{list}");
    let handle = list.split("\"handle\":\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    assert!(!list.contains("refresh") && !list.contains("access-"), "no token in the list");

    // Ending it needs the CSRF token; with it the session is gone and its token is revoked.
    let del = |c: &str| format!("DELETE /auth/sessions/{handle} HTTP/1.1\r\nHost: {NAME}\r\nOrigin: https://{NAME}\r\nCookie: {cookie}\r\n{c}Connection: close\r\n\r\n");
    let refused = ask(&f, port, [203, 0, 113, 9], &del("")).await.unwrap();
    assert!(status(&refused).contains("403"), "{refused}");
    let ended = ask(&f, port, [203, 0, 113, 9], &del(&format!("x-ragon-csrf: {csrf}\r\n"))).await.unwrap();
    assert!(status(&ended).contains("200"), "{ended}");
    let after = ask(&f, port, [203, 0, 113, 9], &get("/auth/sessions", &format!("Cookie: {cookie}\r\n"))).await.unwrap();
    assert!(status(&after).contains("401"), "a cookie after the end is refused: {after}");
    assert_eq!(w.acc.revoked(), vec!["refresh-0".to_string()]);

    // The log has the attempts by name and result, and never a password or a token.
    let log = logged(&w);
    assert!(log.contains(&format!("{} signin name=\"account-a\" result=fail reason=wrong_password", std::net::Ipv4Addr::from([203, 0, 113, 9]))), "{log}");
    assert!(log.contains("signin name=\"nobody\" result=fail reason=unknown_account"), "{log}");
    assert!(log.contains("signin name=\"Account-A\" result=ok reason=signed_in"), "the name is logged as typed: {log}");
    for secret in [GOOD, "not the one at all", "refresh-0", "access-0", csrf.as_str()] {
        assert!(!log.contains(secret), "the log holds {secret}");
    }
    run.stop(&w.rt).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_oversized_body_is_refused_and_connections_are_counted_per_address() {
    let f = fixture();
    let w = world("counts", "[limits]\nconns_per_addr = 2\nbody_max = 1000\n");
    let run = launch(&w, &f).await;
    let port = run.addr.port();

    let big = format!("POST /auth/login HTTP/1.1\r\nHost: {NAME}\r\nOrigin: https://{NAME}\r\nContent-Length: 5000\r\nConnection: close\r\n\r\n");
    let r = ask(&f, port, [203, 0, 113, 20], &big).await.unwrap();
    assert!(status(&r).contains("413"), "{r}");
    assert!(logged(&w).contains("status=413") && logged(&w).contains("reason=body_too_large"));

    // Two idle connections from one address fill its place; the third is closed unanswered,
    // another address is unaffected, and a freed place is usable again.
    let a = connect(&f, port, [203, 0, 113, 21]).await;
    let b = connect(&f, port, [203, 0, 113, 21]).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(ask(&f, port, [203, 0, 113, 21], &get("/signin", "")).await.is_none(), "the third connection of the address is closed");
    assert!(ask(&f, port, [203, 0, 113, 22], &get("/signin", "")).await.unwrap().contains("200 OK"));
    drop(a);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(ask(&f, port, [203, 0, 113, 21], &get("/signin", "")).await.unwrap().contains("200 OK"));
    drop(b);
    assert!(logged(&w).contains("reason=connection_refused"));
    run.stop(&w.rt).await;
}

// ---- timer: sweep, deny, unlock ----

#[tokio::test]
async fn the_timer_sweeps_idle_sessions_and_revokes_their_tokens() {
    let w = world("sweep", "");
    let (reply, why) = w.rt.service.signin(ip(1), "account-a", GOOD).await;
    assert_eq!((reply.status, why), (200, Why::Signed));
    assert!(w.acc.revoked().is_empty());
    w.secs.fetch_add(12 * 3600 + 1, Ordering::SeqCst);
    w.rt.tick(true).await;
    assert_eq!(w.acc.revoked(), vec!["refresh-0".to_string()], "a session nobody touched is revoked by the timer");
    assert_eq!(w.rt.service.sessions().len(), 0);
}

#[tokio::test]
async fn deny_ends_every_session_at_once_bars_the_next_sign_in_and_allow_restores_it() {
    let w = world("deny", "");
    let (_, why) = w.rt.service.signin(ip(1), "account-a", GOOD).await;
    assert_eq!(why, Why::Signed);
    let (_, why) = w.rt.service.signin(ip(2), "account-a", GOOD).await;
    assert_eq!(why, Why::Signed);
    let (_, why) = w.rt.service.signin(ip(3), "account-b", GOOD).await;
    assert_eq!(why, Why::Signed);
    let dir = w.dir.join("web-public");
    assert!(public_control::set_denied(&dir, "ACCOUNT-A", true).unwrap());

    // Before any timer tick the next sign-in is already refused as a wrong password would be.
    let (reply, why) = w.rt.service.signin(ip(4), "account-a", GOOD).await;
    assert_eq!((reply.status, why), (401, Why::Barred));
    assert!(reply.set_cookie.is_none());

    let report = w.rt.tick(false).await;
    assert_eq!(report.newly_denied, vec!["account-a".to_string()]);
    assert_eq!(report.ended_sessions, 2);
    let mut revoked = w.acc.revoked();
    revoked.sort();
    assert_eq!(revoked, vec!["refresh-0".to_string(), "refresh-1".to_string()], "only account-a's tokens");
    assert_eq!(w.rt.service.sessions().len(), 1, "the other session survives");
    let log = logged(&w);
    assert!(log.contains("admin action=deny account=\"account-a\""), "{log}");

    assert!(public_control::set_denied(&dir, "account-a", false).unwrap());
    let (_, why) = w.rt.service.signin(ip(5), "account-a", GOOD).await;
    assert_eq!(why, Why::Signed);
}

#[tokio::test]
async fn an_end_all_request_ends_every_session_of_every_account_and_is_consumed() {
    let w = world("endall", "");
    for (n, name) in ["account-a", "account-a", "account-b"].iter().enumerate() {
        let (_, why) = w.rt.service.signin(ip(60 + n as u8), name, GOOD).await;
        assert_eq!(why, Why::Signed);
    }
    let file = public_control::control_dir(&w.dir.join("web-public")).join(public_control::END_ALL_FILE);
    std::fs::write(&file, "end-all\n").unwrap();
    let report = w.rt.tick(false).await;
    assert_eq!(report.ended_all, 3);
    assert!(w.rt.service.sessions().is_empty(), "no session survives disable");
    assert!(!file.exists(), "the request was consumed");
    assert_eq!(w.acc.revoked().len(), 3, "every token was revoked");
    assert!(logged(&w).contains("admin action=disable"));
    assert_eq!(w.rt.tick(false).await.ended_all, 0, "once only");
}

#[tokio::test]
async fn a_deny_then_an_allow_between_ticks_still_ends_the_sessions_and_revokes_the_tokens() {
    let w = world("denyallow", "");
    let (_, why) = w.rt.service.signin(ip(1), "account-a", GOOD).await;
    assert_eq!(why, Why::Signed);
    let dir = w.dir.join("web-public");
    assert!(public_control::set_denied(&dir, "account-a", true).unwrap());
    assert!(public_control::set_denied(&dir, "account-a", false).unwrap());
    let report = w.rt.tick(false).await;
    assert_eq!(report.ended_sessions, 1, "the committed deny survives the allow");
    assert_eq!(w.acc.revoked(), vec!["refresh-0".to_string()]);
    assert_eq!(w.rt.service.sessions().len(), 0, "the old cookie stays invalid after the allow");
    // Consumed once: a later tick does nothing more.
    assert_eq!(w.rt.tick(false).await.ended_sessions, 0);
    let (_, why) = w.rt.service.signin(ip(2), "account-a", GOOD).await;
    assert_eq!(why, Why::Signed, "a new sign-in after the allow works");
}

#[tokio::test]
async fn unlock_clears_a_lockout_from_the_next_tick_and_only_for_that_name() {
    let w = world("unlock", "");
    // Ten failures from ten addresses lock the name (the per-address rows do not fire first).
    for n in 0..10u8 {
        let (_, why) = w.rt.service.signin(ip(10 + n), "account-a", "wrong wrong wrong").await;
        assert_eq!(why, Why::WrongPassword);
    }
    let (reply, why) = w.rt.service.signin(ip(40), "account-a", GOOD).await;
    assert_eq!((reply.status, why), (401, Why::Refused(ragon_web_server::public_limits::Reason::Locked)), "locked, with the right password");
    let dir = w.dir.join("web-public");
    public_control::request_unlock(&dir, "Account-A").unwrap();
    let report = w.rt.tick(false).await;
    assert_eq!(report.unlocked, 1);
    let (_, why) = w.rt.service.signin(ip(41), "account-a", GOOD).await;
    assert_eq!(why, Why::Signed);
    assert_eq!(std::fs::read_dir(public_control::control_dir(&dir).join(public_control::UNLOCK_DIR)).unwrap().count(), 0, "the request was consumed");
    assert!(logged(&w).contains("admin action=unlock account=\"account-a\" result=cleared"));
}

#[tokio::test]
async fn a_junk_or_linked_unlock_request_is_consumed_and_does_nothing() {
    let w = world("junk", "");
    let dir = public_control::control_dir(&w.dir.join("web-public")).join(public_control::UNLOCK_DIR);
    std::fs::write(dir.join("a.req"), "bad name with spaces").unwrap();
    std::fs::write(dir.join("b.req"), vec![b'x'; 5000]).unwrap();
    std::fs::write(dir.join("c.txt"), "account-a").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.join("c.txt"), dir.join("d.req")).unwrap();
    let report = w.rt.tick(false).await;
    assert_eq!(report.unlocked, 0);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "only committed requests were consumed");
    assert_eq!(std::fs::read_to_string(dir.join("c.txt")).unwrap(), "account-a");
}

// ---- dummy record and padding (PW-44) ----

#[tokio::test]
async fn every_refusal_runs_the_dummy_check_and_every_answer_waits_for_the_floor() {
    let w = world("pad", "[signin]\nfloor_ms = 600\n");
    let svc = &w.rt.service;
    // A wrong password (real grant), an unknown name, a barred name, a short password, an
    // address refusal (31st request in a minute): one grant-shaped call each, one pause each.
    w.acc.accounts.lock().unwrap().insert("barred".into(), true);
    let cases: [(&str, &str); 4] = [("account-a", "wrong wrong wrong"), ("nobody", GOOD), ("barred", GOOD), ("account-a", "short")];
    for (i, (name, pw)) in cases.iter().enumerate() {
        let before = (w.acc.real.load(Ordering::SeqCst), w.acc.dummy.load(Ordering::SeqCst));
        let (reply, _) = svc.signin(ip(100 + i as u8), name, pw).await;
        assert_eq!(reply.status, 401);
        let after = (w.acc.real.load(Ordering::SeqCst), w.acc.dummy.load(Ordering::SeqCst));
        assert_eq!((after.0 + after.1) - (before.0 + before.1), 1, "{name}: exactly one grant-shaped call");
        assert_eq!(i == 0, after.0 > before.0, "{name}: real only when every check passed");
    }
    for n in 0..30 {
        let _ = svc.signin(ip(200), &format!("guess{n}"), GOOD).await;
    }
    let dummies_before = w.acc.dummy.load(Ordering::SeqCst);
    let (reply, why) = svc.signin(ip(200), "account-a", GOOD).await;
    assert!(matches!(why, Why::Refused(_)), "{why:?}");
    assert!(reply.status == 429 || reply.status == 401);
    assert_eq!(w.acc.dummy.load(Ordering::SeqCst), dummies_before + 1, "a refusal also does the dummy check");
    let pauses = w.timing.pauses.lock().unwrap().clone();
    assert!(!pauses.is_empty() && pauses.iter().all(|p| *p == 600), "the fake grants cost nothing, so every answer paused the whole floor: {pauses:?}");
}

// ---- the revocation journal ----

#[tokio::test]
async fn a_restart_revokes_the_tokens_of_the_sessions_it_ended_and_a_failed_revoke_is_kept() {
    let dir = scratch("journal");
    let acc = Acc::new(&["account-a"]);
    let secs = Arc::new(AtomicU64::new(1_800_000_000));
    {
        let w = world_in(&dir, acc.clone(), secs.clone(), "");
        for n in 1..=2 {
            assert_eq!(w.rt.service.signin(ip(n), "account-a", GOOD).await.1, Why::Signed);
        }
        // The node dies here: sessions were in memory, the tokens were not revoked.
        assert!(acc.revoked().is_empty());
    }
    let journal = std::fs::read_to_string(dir.join("web-public").join("revocations.jsonl")).unwrap();
    assert_eq!(journal.lines().count(), 2);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(dir.join("web-public").join("revocations.jsonl")).unwrap().permissions().mode() & 0o777, 0o600);
    }

    // The next start, with the primary down: the tokens stay owed.
    acc.fail_revoke.store(true, Ordering::SeqCst);
    let w = world_in(&dir, acc.clone(), secs.clone(), "");
    w.rt.tick(true).await;
    assert!(acc.revoked().is_empty());
    assert_eq!(std::fs::read_to_string(dir.join("web-public").join("revocations.jsonl")).unwrap().lines().count(), 2, "still owed");

    // The primary is back: after the retry delay both are revoked and the journal is empty.
    acc.fail_revoke.store(false, Ordering::SeqCst);
    w.secs.fetch_add(60, Ordering::SeqCst);
    w.rt.tick(true).await;
    let mut revoked = acc.revoked();
    revoked.sort();
    assert_eq!(revoked, vec!["refresh-0".to_string(), "refresh-1".to_string()]);
    drop(w);
    assert!(FileJournal::open(&dir.join("web-public")).unwrap().owed().is_empty());
}

#[tokio::test]
async fn a_token_that_cannot_be_journaled_opens_no_session_and_is_revoked() {
    let acc = Acc::new(&["account-a"]);
    let journal = Arc::new(MemJournal::default());
    journal.fail.store(true, Ordering::SeqCst);
    let secs = Arc::new(AtomicU64::new(1_800_000_000));
    let clock = {
        let secs = secs.clone();
        Arc::new(move || secs.load(Ordering::SeqCst)) as Arc<dyn Fn() -> u64 + Send + Sync>
    };
    let s = settings("");
    let svc = Service::with_parts(
        acc.clone(),
        s.limits,
        s.sessions,
        s.signin,
        clock,
        FakeTiming::new(),
        Some(journal.clone() as Arc<dyn Journal>),
        Arc::new(NoLog),
    )
    .unwrap();
    let (reply, why) = svc.signin(ip(1), "account-a", GOOD).await;
    assert_eq!((reply.status, why), (401, Why::Journal));
    assert!(reply.set_cookie.is_none());
    assert_eq!(svc.sessions().len(), 0);
    assert_eq!(acc.revoked(), vec!["refresh-0".to_string()], "the token the primary gave is revoked at once");
    journal.fail.store(false, Ordering::SeqCst);
    assert_eq!(svc.signin(ip(1), "account-a", GOOD).await.1, Why::Signed);
    assert_eq!(journal.owed().len(), 1);
}

#[test]
fn a_same_length_rewrite_of_the_deny_list_is_seen_and_an_oversized_list_is_an_error() {
    let dir = scratch("deny-stamp");
    let deny = public_control::Deny::open(&dir).unwrap();
    public_control::set_denied(&dir, "account-a", true).unwrap();
    assert!(deny.contains("account-a"));
    // Same length, same second: allow account-a and deny account-b in two rewrites.
    public_control::set_denied(&dir, "account-a", false).unwrap();
    public_control::set_denied(&dir, "account-b", true).unwrap();
    assert!(deny.contains("account-b") && !deny.contains("account-a"));
    // A list past its limit is refused whole, never cut.
    let path = public_control::control_dir(&dir).join(public_control::DENIED_FILE);
    let mut big = "deny-v1 100001\n".to_string();
    for i in 0..100_001 { big.push_str(&format!("n{i}\t1\tblocked\n")); }
    std::fs::write(&path, big).unwrap();
    assert!(deny.contains("account-b"));
    assert!(deny.contains("unlisted"), "unknown state closes the gate for every account");
    assert!(public_control::Deny::open(&dir).is_err());
}

fn cookie_id(reply: &ragon_web_server::public_signin::Reply) -> String {
    let c = reply.set_cookie.clone().expect("a cookie");
    c.split(';').next().unwrap().split_once('=').unwrap().1.to_string()
}

#[tokio::test]
async fn the_old_cookie_is_refused_right_after_an_allow_and_a_later_session_survives_the_tick() {
    let w = world("oldcookie", "");
    let dir = w.dir.join("web-public");
    let (old, why) = w.rt.service.signin(ip(1), "account-a", GOOD).await;
    assert_eq!(why, Why::Signed);
    let old = cookie_id(&old);
    assert!(w.rt.service.session_for(&[old.clone()]).await.is_some());
    assert!(public_control::set_denied(&dir, "account-a", true).unwrap());
    assert!(public_control::set_denied(&dir, "account-a", false).unwrap());
    // After the allow and before any tick: the old cookie is already dead, a new sign-in works.
    assert!(w.rt.service.session_for(&[old]).await.is_none(), "the old cookie is refused before the node ticks");
    let (new, why) = w.rt.service.signin(ip(2), "account-a", GOOD).await;
    assert_eq!(why, Why::Signed);
    let new = cookie_id(&new);
    assert!(w.rt.service.session_for(&[new.clone()]).await.is_some());
    let report = w.rt.tick(false).await;
    assert_eq!(report.ended_sessions, 0, "the old one was already ended; the new one is not touched");
    assert!(w.rt.service.session_for(&[new.clone()]).await.is_some(), "a session issued after the allow survives the tick");
    assert!(w.rt.service.session_for(&[new]).await.is_some(), "and after the event is gone");
}

#[tokio::test]
async fn a_session_issued_after_the_allow_survives_a_tick_that_ends_an_older_one() {
    let w = world("afterallow", "");
    let dir = w.dir.join("web-public");
    let (old, _) = w.rt.service.signin(ip(1), "account-a", GOOD).await;
    let old = cookie_id(&old);
    assert!(public_control::set_denied(&dir, "account-a", true).unwrap());
    assert!(public_control::set_denied(&dir, "account-a", false).unwrap());
    let (new, _) = w.rt.service.signin(ip(2), "account-a", GOOD).await;
    let new = cookie_id(&new);
    // The tick runs first this time, with the old session still in the store (nobody used it).
    assert_eq!(w.rt.tick(false).await.ended_sessions, 1, "only the old session is ended");
    assert!(w.rt.service.session_for(&[old]).await.is_none());
    assert!(w.rt.service.session_for(&[new]).await.is_some());
}

#[tokio::test]
async fn a_deny_the_list_refuses_as_full_publishes_no_event_and_ends_no_session() {
    let w = world("full", "");
    let dir = w.dir.join("web-public");
    let (c, why) = w.rt.service.signin(ip(1), "account-a", GOOD).await;
    assert_eq!(why, Why::Signed);
    let cookie = cookie_id(&c);
    let control = public_control::control_dir(&dir);
    let mut text = "deny-v1 100000\n".to_string();
    for n in 0..100_000 {
        text.push_str(&format!("filler{n}\t1\tblocked\n"));
    }
    std::fs::write(control.join(public_control::DENIED_FILE), &text).unwrap();
    assert!(public_control::set_denied(&dir, "account-a", true).is_err(), "the full list refuses");
    assert_eq!(std::fs::read_to_string(control.join(public_control::DENIED_FILE)).unwrap(), text);
    assert_eq!(w.rt.tick(false).await.ended_sessions, 0);
    assert!(w.rt.service.session_for(&[cookie]).await.is_some(), "the refused deny revoked nothing");
}

#[tokio::test]
async fn cutoff_survives_more_than_a_directory_scan_window() {
    let w = world("window", "");
    let dir = w.dir.join("web-public");
    for _ in 0..1025 {
        public_control::set_denied(&dir, "account-a", true).unwrap();
        public_control::set_denied(&dir, "account-a", false).unwrap();
    }
    let cookie = cookie_id(&w.rt.service.signin(ip(1), "account-a", GOOD).await.0);
    public_control::set_denied(&dir, "account-a", true).unwrap();
    public_control::set_denied(&dir, "account-a", false).unwrap();
    assert!(w.rt.service.session_for(&[cookie]).await.is_none());
    assert_eq!(w.acc.revoked(), ["refresh-0"]);
}

#[tokio::test]
async fn cutoff_poll_paused_across_allow_and_signin_preserves_newer_tokens() {
    let w = world("poll-cutoff", "");
    let dir = w.dir.join("web-public");
    for name in ["account-a", "account-b"] {
        assert_eq!(w.rt.service.signin(ip(1), name, GOOD).await.1, Why::Signed);
        public_control::set_denied(&dir, name, true).unwrap();
    }
    // The timer has sampled both denials when it reaches the first account's revoke.
    w.acc.pause_revoke.store(true, Ordering::SeqCst);
    let change = async {
        w.acc.reached.notified().await;
        public_control::set_denied(&dir, "account-b", false).unwrap();
        let reply = w.rt.service.signin(ip(2), "account-b", GOOD).await.0;
        w.acc.resume.notify_one();
        cookie_id(&reply)
    };
    let (report, fresh) =
        tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(w.rt.tick(false), change) }).await.unwrap();
    assert_eq!(report.ended_sessions, 2);
    assert_eq!(w.acc.revoked(), ["refresh-0", "refresh-1"]);
    assert!(w.rt.service.session_for(&[fresh]).await.is_some());
}

#[tokio::test]
async fn cutoff_changed_during_grant_refuses_cookie_and_returns_token() {
    let w = world("grant-cutoff", "");
    let dir = w.dir.join("web-public");
    w.acc.pause_grant.store(true, Ordering::SeqCst);
    let change = async {
        w.acc.reached.notified().await;
        public_control::set_denied(&dir, "account-a", true).unwrap();
        public_control::set_denied(&dir, "account-a", false).unwrap();
        w.rt.tick(false).await;
        w.acc.resume.notify_one();
    };
    let ((reply, _), ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(w.rt.service.signin(ip(1), "account-a", GOOD), change)
    })
    .await
    .unwrap();
    assert_eq!(reply.status, 401);
    assert!(reply.set_cookie.is_none());
    assert!(w.rt.service.sessions().is_empty());
    assert_eq!(w.acc.revoked(), ["refresh-0"]);
}

#[tokio::test]
async fn cutoff_missing_or_unreadable_state_refuses_until_same_decision_recovers() {
    let w = world("missing-cutoff", "");
    let dir = w.dir.join("web-public");
    let path = public_control::control_dir(&dir).join(public_control::DENIED_FILE);
    let old = cookie_id(&w.rt.service.signin(ip(1), "account-a", GOOD).await.0);
    public_control::set_denied(&dir, "account-a", true).unwrap();
    public_control::set_denied(&dir, "account-a", false).unwrap();
    let backup = path.with_extension("saved");
    std::fs::rename(&path, &backup).unwrap();
    assert!(public_control::Deny::open(&dir).is_err());
    assert!(public_control::set_denied(&dir, "account-b", true).is_err());
    assert!(!path.exists());
    assert!(w.rt.service.session_for(&[old]).await.is_none());
    let refused = w.rt.service.signin(ip(2), "account-b", GOOD).await.0;
    assert_eq!(refused.status, 401);
    assert!(refused.set_cookie.is_none());
    std::fs::create_dir(&path).unwrap();
    assert_eq!(w.rt.service.signin(ip(3), "account-b", GOOD).await.0.status, 401);
    w.rt.tick(false).await;
    assert!(path.is_dir());
    std::fs::remove_dir(&path).unwrap();
    std::fs::rename(backup, &path).unwrap();
    assert_eq!(w.rt.service.signin(ip(4), "account-b", GOOD).await.1, Why::Signed);
}

#[tokio::test]
async fn cutoff_oversized_chunked_login_never_reaches_a_grant() {
    use axum::body::{Body, Bytes};
    use axum::extract::ConnectInfo;
    use axum::http::Request;
    use tower::ServiceExt;
    let w = world("chunk-limit", "[limits]\nbody_max = 64\n");
    let chunks = [
        Bytes::from_static(br#"{"username":"account-a","#),
        Bytes::from_static(br#""password":"correct horse battery"}                 "#),
    ];
    let body = Body::from_stream(futures::stream::iter(chunks.map(Ok::<_, std::io::Error>)));
    let request = Request::post("/auth/login")
        .header("host", NAME)
        .header("origin", format!("https://{NAME}"))
        .header("content-type", "application/json")
        .extension(ConnectInfo(public::ClientAddr((ip(1), 1234).into())))
        .body(body)
        .unwrap();
    let response = w.rt.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), 413);
    assert_eq!(w.acc.real.load(Ordering::SeqCst) + w.acc.dummy.load(Ordering::SeqCst), 0);
    assert!(w.rt.service.sessions().is_empty());
}

#[tokio::test]
async fn poll_leaves_partially_written_requests_for_atomic_publication() {
    let w = world("unlock-stage", "");
    let dir = public_control::control_dir(&w.dir.join("web-public")).join(public_control::UNLOCK_DIR);
    let staging = dir.join(".pending-fixture");
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.write(true).create_new(true).open(&staging).unwrap();
    std::io::Write::write_all(&mut file, b"account-").unwrap();
    assert_eq!(w.rt.tick(false).await.unlocked, 0);
    std::io::Write::write_all(&mut file, b"a").unwrap();
    drop(file);
    std::fs::rename(staging, dir.join("fixture.req")).unwrap();
    assert_eq!(w.rt.tick(false).await.unlocked, 1);
    assert_eq!(w.rt.tick(false).await.unlocked, 0);
}

#[tokio::test]
async fn incomplete_or_invalid_length_requests_never_dispatch() {
    use axum::body::{Body, Bytes};
    use axum::extract::ConnectInfo;
    use axum::http::Request;
    use tower::ServiceExt;
    let w = world("body-refusals", "[limits]\nbody_secs = 1\nbody_max = 64\n");
    let request = |path| {
        Request::post(path)
            .header("host", NAME)
            .header("origin", format!("https://{NAME}"))
            .extension(ConnectInfo(public::ClientAddr((ip(1), 1234).into())))
    };
    let pending = Body::from_stream(futures::stream::pending::<Result<Bytes, std::io::Error>>());
    let slow = request("/auth/login").body(pending).unwrap();
    assert_eq!(w.rt.router.clone().oneshot(slow).await.unwrap().status(), 408);
    let invalid = request("/auth/login").header("content-length", "unknown").body(Body::empty()).unwrap();
    assert_eq!(w.rt.router.clone().oneshot(invalid).await.unwrap().status(), 413);
    let protected = request("/auth/logout").header("content-length", "1000").body(Body::empty()).unwrap();
    assert_eq!(w.rt.router.clone().oneshot(protected).await.unwrap().status(), 401);
    assert_eq!(w.acc.real.load(Ordering::SeqCst) + w.acc.dummy.load(Ordering::SeqCst), 0);
    assert!(w.rt.service.sessions().is_empty());
}
