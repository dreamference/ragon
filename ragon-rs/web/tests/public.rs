//! PW2: the public listener (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §3), against a stand-in for
//! the relay box: a client that writes the PROXY v2 header haproxy would, then speaks TLS. A test
//! certificate; loopback only; no network.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use axum::http::HeaderMap;
use axum::routing::{any, get};
use ragon_web_server::public::{self, ClientAddr, PublicConfig, PublicListener, ServeLimits};
use rustls::pki_types::pem::PemObject;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const NAME: &str = "chat.example.org";
/// The route secret the stand-in route writes into the PROXY header (what the box's haproxy adds).
const SECRET: &[u8] = b"0123456789abcdef0123456789abcdef";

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

fn inner() -> Router {
    Router::new()
        .route("/who", get(|ConnectInfo(ClientAddr(addr)): ConnectInfo<ClientAddr>| async move { addr.to_string() }))
        .route("/fwd", get(|headers: HeaderMap| async move { format!("{}", headers.contains_key("x-forwarded-for")) }))
        .route("/act", any(|| async { "acted" }))
}

struct Running {
    port: u16,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Running {
    async fn stop(mut self) {
        let _ = self.stop.take().unwrap().send(());
        self.task.await.unwrap().unwrap();
    }
}

async fn start(f: &Fixture, router: Router, hsts: bool, sources: Option<Arc<dyn Fn(std::net::IpAddr) -> bool + Send + Sync>>) -> Running {
    start_with(f, router, hsts, sources, ServeLimits::default()).await
}

/// Starts the listener with `config` (the 403-log and HSTS tests build their own).
async fn start_config(f: &Fixture, config: PublicConfig, limits: ServeLimits) -> Running {
    let tcp = public::bind_loopback("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = tcp.local_addr().unwrap().port();
    let listener = PublicListener::new(tcp, f.server.clone(), SECRET.to_vec()).unwrap();
    let app = public::public_router(config, inner());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(public::serve_public_with(listener, app, limits, async move {
        let _ = stopped.await;
    }));
    Running { port, stop: Some(stop), task }
}

async fn start_with(
    f: &Fixture,
    router: Router,
    hsts: bool,
    sources: Option<Arc<dyn Fn(std::net::IpAddr) -> bool + Send + Sync>>,
    limits: ServeLimits,
) -> Running {
    let tcp = public::bind_loopback("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = tcp.local_addr().unwrap().port();
    let listener = match sources {
        Some(s) => PublicListener::with_sources(tcp, f.server.clone(), SECRET.to_vec(), s).unwrap(),
        None => PublicListener::new(tcp, f.server.clone(), SECRET.to_vec()).unwrap(),
    };
    let app = public::public_router(PublicConfig::new(NAME, hsts).unwrap(), router);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(public::serve_public_with(listener, app, limits, async move {
        let _ = stopped.await;
    }));
    Running { port, stop: Some(stop), task }
}

fn proxy_v2(client: [u8; 4], port: u16) -> Vec<u8> {
    proxy_v2_tlv(client, port, Some((0xE0, SECRET)))
}

/// A header with one TLV (type, value) after the address block, or none.
fn proxy_v2_tlv(client: [u8; 4], port: u16, tlv: Option<(u8, &[u8])>) -> Vec<u8> {
    let tail = tlv.map(|(kind, value)| [vec![kind], (value.len() as u16).to_be_bytes().to_vec(), value.to_vec()].concat()).unwrap_or_default();
    let mut out = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
    out.extend([0x21, 0x11]);
    out.extend((12 + tail.len() as u16).to_be_bytes());
    out.extend(client);
    out.extend([10, 0, 0, 1]);
    out.extend(port.to_be_bytes());
    out.extend(443u16.to_be_bytes());
    out.extend(tail);
    out
}

fn connector(f: &Fixture, versions: &[&'static rustls::SupportedProtocolVersion]) -> tokio_rustls::TlsConnector {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(f.ca.clone()).unwrap();
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_protocol_versions(versions)
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    tokio_rustls::TlsConnector::from(Arc::new(client))
}

/// One request through the stand-in route: the PROXY header, TLS, the request text; the answer.
async fn ask(f: &Fixture, port: u16, header: Option<Vec<u8>>, request: &str) -> Option<String> {
    ask_with(f, port, header, request, &[&rustls::version::TLS13, &rustls::version::TLS12]).await
}

async fn ask_with(
    f: &Fixture,
    port: u16,
    header: Option<Vec<u8>>,
    request: &str,
    versions: &[&'static rustls::SupportedProtocolVersion],
) -> Option<String> {
    let work = async {
        let mut tcp = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        if let Some(header) = header {
            tcp.write_all(&header).await.ok()?;
        }
        let name = rustls::pki_types::ServerName::try_from(NAME.to_string()).unwrap();
        let mut tls = connector(f, versions).connect(name, tcp).await.ok()?;
        tls.write_all(request.as_bytes()).await.ok()?;
        let mut answer = Vec::new();
        let _ = tls.read_to_end(&mut answer).await;
        (!answer.is_empty()).then(|| String::from_utf8_lossy(&answer).to_string())
    };
    tokio::time::timeout(Duration::from_secs(15), work).await.ok().flatten()
}

fn get_request(path: &str, host: &str, extra: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nHost: {host}\r\n{extra}Connection: close\r\n\r\n")
}

fn status(answer: &str) -> &str {
    answer.lines().next().unwrap_or_default()
}

fn header_of<'a>(answer: &'a str, name: &str) -> Option<&'a str> {
    answer.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim()))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_client_address_comes_from_the_proxy_header() {
    let f = fixture();
    let run = start(&f, inner(), false, None).await;
    let answer = ask(&f, run.port, Some(proxy_v2([203, 0, 113, 9], 4242)), &get_request("/who", NAME, "")).await.unwrap();
    assert!(status(&answer).contains("200"), "{answer}");
    assert!(answer.ends_with("203.0.113.9:4242"), "{answer}");
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_without_a_valid_proxy_header_is_closed_unanswered() {
    let f = fixture();
    let run = start(&f, inner(), false, None).await;
    let good = proxy_v2([203, 0, 113, 9], 1);
    let mut local = good.clone();
    local[12] = 0x20;
    let v1 = b"PROXY TCP4 203.0.113.9 10.0.0.1 1 443\r\n".to_vec();
    let mut unspecified = proxy_v2([0, 0, 0, 0], 1);
    unspecified[16] = 0;
    for header in [None, Some(local), Some(v1), Some(good[..10].to_vec()), Some(b"GET / HTTP/1.1\r\n\r\n".to_vec())] {
        assert!(ask(&f, run.port, header, &get_request("/who", NAME, "")).await.is_none());
    }
    assert!(ask(&f, run.port, Some(unspecified), &get_request("/who", NAME, "")).await.is_none());
    // Plain HTTP after a good header gets no answer either: TLS is required.
    let mut tcp = TcpStream::connect(("127.0.0.1", run.port)).await.unwrap();
    tcp.write_all(&good).await.unwrap();
    tcp.write_all(get_request("/who", NAME, "").as_bytes()).await.unwrap();
    let mut got = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(15), tcp.read_to_end(&mut got)).await;
    assert!(!String::from_utf8_lossy(&got).contains("HTTP/1.1 200"));
    // The listener still serves after all of that.
    assert!(ask(&f, run.port, Some(good), &get_request("/who", NAME, "")).await.is_some());
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_that_is_not_the_route_is_dropped() {
    let f = fixture();
    let only_other: Arc<dyn Fn(std::net::IpAddr) -> bool + Send + Sync> = Arc::new(|ip| ip == "10.9.9.9".parse::<std::net::IpAddr>().unwrap());
    let run = start(&f, inner(), false, Some(only_other)).await;
    assert!(ask(&f, run.port, Some(proxy_v2([203, 0, 113, 9], 1)), &get_request("/who", NAME, "")).await.is_none());
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn host_and_origin_are_checked_and_forwarding_headers_are_not_believed() {
    let f = fixture();
    let run = start(&f, inner(), false, None).await;
    let header = || Some(proxy_v2([203, 0, 113, 9], 1));
    for host in ["evil.example.net", "127.0.0.1", "localhost", "chat.example.org.evil.net"] {
        let a = ask(&f, run.port, header(), &get_request("/who", host, "")).await.unwrap();
        assert!(status(&a).contains("403"), "{host}: {a}");
        assert!(!a.contains("203.0.113.9"));
    }
    // A request with no Host at all (HTTP/1.0 style).
    let a = ask(&f, run.port, header(), "GET /who HTTP/1.0\r\n\r\n").await.unwrap();
    assert!(status(&a).contains("403"), "{a}");
    // State-changing: wrong, missing and right Origin.
    let post = |origin: &str| format!("POST /act HTTP/1.1\r\nHost: {NAME}\r\n{origin}Content-Length: 0\r\nConnection: close\r\n\r\n");
    for origin in ["Origin: https://evil.example.net\r\n", "Origin: https://x.chat.example.org\r\n", "Origin: null\r\n", ""] {
        let a = ask(&f, run.port, header(), &post(origin)).await.unwrap();
        assert!(status(&a).contains("403"), "{origin}: {a}");
    }
    let a = ask(&f, run.port, header(), &post("Origin: https://chat.example.org\r\n")).await.unwrap();
    assert!(a.ends_with("acted"), "{a}");
    // A WebSocket upgrade from another origin is refused before the handler.
    let upgrade = format!(
        "GET /act HTTP/1.1\r\nHost: {NAME}\r\nOrigin: https://evil.example.net\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: x3JJHMbDL1EzLkh9GBhXDw==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    let a = ask(&f, run.port, header(), &upgrade).await.unwrap();
    assert!(status(&a).contains("403"), "{a}");
    // A client's own X-Forwarded-For never reaches the handler.
    let a = ask(&f, run.port, header(), &get_request("/fwd", NAME, "X-Forwarded-For: 1.2.3.4\r\n")).await.unwrap();
    assert!(a.ends_with("false"), "{a}");
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_answer_carries_the_security_headers_and_the_default_router_denies() {
    let f = fixture();
    let run = start(&f, public::deny_router(), true, None).await;
    let header = || Some(proxy_v2([203, 0, 113, 9], 1));
    let post = format!("POST /x HTTP/1.1\r\nHost: {NAME}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    for (request, code) in [
        (get_request("/healthz", NAME, ""), "401"),
        (get_request("/images/a.png", NAME, ""), "401"),
        (get_request("/api/transcribe", NAME, ""), "401"),
        (get_request("/x", "evil.net", ""), "403"),
        (post, "403"),
    ] {
        let a = ask(&f, run.port, header(), &request).await.unwrap();
        assert!(status(&a).contains(code), "{request}: {a}");
        let csp = header_of(&a, "content-security-policy").expect("csp");
        assert!(csp.contains("frame-ancestors 'none'") && csp.contains("default-src 'self'") && !csp.contains("unsafe-inline"), "{csp}");
        assert_eq!(header_of(&a, "x-content-type-options"), Some("nosniff"));
        assert_eq!(header_of(&a, "referrer-policy"), Some("no-referrer"));
        assert_eq!(header_of(&a, "cache-control"), Some("no-store"));
        let hsts = header_of(&a, "strict-transport-security").expect("hsts");
        assert!(hsts.contains("max-age=31536000") && !hsts.to_ascii_lowercase().contains("includesubdomains"), "{hsts}");
    }
    run.stop().await;
    // Without a certificate issued yet, no HSTS.
    let run = start(&f, public::deny_router(), false, None).await;
    let a = ask(&f, run.port, header(), &get_request("/", NAME, "")).await.unwrap();
    assert!(header_of(&a, "strict-transport-security").is_none());
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_handler_cannot_replace_the_security_headers() {
    let f = fixture();
    let sloppy = Router::new().fallback(|| async {
        ([("content-security-policy", "default-src *"), ("cache-control", "public, max-age=999")], "x")
    });
    let run = start(&f, sloppy, false, None).await;
    let a = ask(&f, run.port, Some(proxy_v2([203, 0, 113, 9], 1)), &get_request("/", NAME, "")).await.unwrap();
    assert_eq!(header_of(&a, "cache-control"), Some("no-store"));
    assert!(header_of(&a, "content-security-policy").unwrap().contains("frame-ancestors 'none'"));
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tls_1_2_and_1_3_both_work_and_a_wildcard_bind_is_refused() {
    let f = fixture();
    let run = start(&f, public::deny_router(), false, None).await;
    for versions in [&[&rustls::version::TLS12][..], &[&rustls::version::TLS13][..]] {
        let a = ask_with(&f, run.port, Some(proxy_v2([203, 0, 113, 9], 1)), &get_request("/", NAME, ""), versions).await;
        assert!(a.is_some(), "a supported version must work");
    }
    run.stop().await;
    assert!(public::bind_loopback("0.0.0.0:0".parse().unwrap()).is_err());
    let wildcard = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
    assert!(PublicListener::new(wildcard, fixture().server, SECRET.to_vec()).is_err());
}

/// Socket inodes this process holds open, from /proc/self/fd: other processes on a busy host open
/// and close listeners meanwhile, and a host-wide before/after comparison would be flaky.
#[cfg(target_os = "linux")]
fn own_socket_inodes() -> std::collections::BTreeSet<String> {
    let Ok(dir) = std::fs::read_dir("/proc/self/fd") else { return Default::default() };
    dir.flatten()
        .filter_map(|entry| std::fs::read_link(entry.path()).ok())
        .filter_map(|target| target.to_string_lossy().strip_prefix("socket:[").and_then(|rest| rest.strip_suffix(']')).map(str::to_string))
        .collect()
}

/// Listening TCP sockets of this process on a non-loopback address, from /proc/net/tcp{,6}.
#[cfg(target_os = "linux")]
fn non_loopback_listeners() -> std::collections::BTreeSet<String> {
    let own = own_socket_inodes();
    let mut found = std::collections::BTreeSet::new();
    for (file, v6) in [("/proc/net/tcp", false), ("/proc/net/tcp6", true)] {
        let Ok(text) = std::fs::read_to_string(file) else { continue };
        for line in text.lines().skip(1) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 10 || fields[3] != "0A" || !own.contains(fields[9]) {
                continue;
            }
            let addr = fields[1].split(':').next().unwrap_or_default();
            let loopback = if v6 {
                addr == "00000000000000000000000001000000" || addr == "0000000000000000FFFF00000100007F"
            } else {
                addr.ends_with("7F")
            };
            if !loopback {
                found.insert(format!("{file} {}", fields[1]));
            }
        }
    }
    found
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn the_listener_adds_no_non_loopback_socket() {
    let f = fixture();
    let before = non_loopback_listeners();
    let run = start(&f, inner(), true, None).await;
    let _ = ask(&f, run.port, Some(proxy_v2([203, 0, 113, 9], 1)), &get_request("/who", NAME, "")).await;
    let during = non_loopback_listeners();
    run.stop().await;
    assert!(before.is_empty() && during.is_empty(), "this process opened a non-loopback listener: {before:?} {during:?}");
}


#[tokio::test(flavor = "multi_thread")]
async fn every_403_is_logged_with_its_reason_and_the_client_address_only() {
    let f = fixture();
    let lines = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = lines.clone();
    let config = PublicConfig::new(NAME, false)
        .unwrap()
        .with_refusal_log(public::RefusalLog::new(move |reason, client| sink.lock().unwrap().push((reason, client))));
    let run = start_config(&f, config, ServeLimits::default()).await;
    let header = || Some(proxy_v2([203, 0, 113, 9], 4242));
    let wrong_host = ask(&f, run.port, header(), &get_request("/who", "evil.example.net", "")).await.unwrap();
    assert!(status(&wrong_host).contains("403"));
    let wrong_origin = ask(&f, run.port, header(), &format!("POST /act HTTP/1.1\r\nHost: {NAME}\r\nOrigin: https://evil.example.net\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")).await.unwrap();
    assert!(status(&wrong_origin).contains("403"));
    let fine = ask(&f, run.port, header(), &get_request("/who", NAME, "")).await.unwrap();
    assert_eq!(status(&fine), "HTTP/1.1 200 OK");
    run.stop().await;
    let lines = lines.lock().unwrap();
    let client = Some("203.0.113.9:4242".parse().unwrap());
    assert_eq!(*lines, vec![(public::RefusalReason::Host, client), (public::RefusalReason::Origin, client)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn hsts_follows_the_flag_and_never_includes_subdomains() {
    let f = fixture();
    for (on, header_expected) in [(true, Some("max-age=31536000")), (false, None)] {
        let run = start_config(&f, PublicConfig::new(NAME, on).unwrap(), ServeLimits::default()).await;
        // On the success path, a 403 and an unknown path alike.
        for request in [get_request("/who", NAME, ""), get_request("/who", "evil.example.net", ""), get_request("/nowhere", NAME, "")] {
            let answer = ask(&f, run.port, Some(proxy_v2([203, 0, 113, 9], 1)), &request).await.unwrap();
            assert_eq!(header_of(&answer, "strict-transport-security"), header_expected, "{answer}");
        }
        run.stop().await;
    }
}

#[cfg(unix)]
#[test]
fn the_public_certificate_loads_only_when_its_files_are_safe() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = ScratchDir::new("cert");
    let dir = scratch.path().to_path_buf();
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec![NAME.to_string()]).unwrap().self_signed(&key).unwrap();
    let other = rcgen::KeyPair::generate().unwrap();
    let write = |name: &str, text: &str, mode: u32| {
        let path = dir.join(name);
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    assert!(public::load_public_tls(&dir).is_err(), "no files");
    write(public::CHAIN_FILE, &cert.pem(), 0o644);
    write(public::KEY_FILE, &key.serialize_pem(), 0o600);
    let loaded = public::load_public_tls(&dir).unwrap();
    assert!(loaded.hsts);
    write(public::KEY_FILE, &key.serialize_pem(), 0o640);
    assert!(public::load_public_tls(&dir).is_err(), "a group-readable key");
    write(public::KEY_FILE, &key.serialize_pem(), 0o700);
    assert!(public::load_public_tls(&dir).is_err(), "an owner-executable key");
    write(public::KEY_FILE, &key.serialize_pem(), 0o400);
    assert!(public::load_public_tls(&dir).is_err(), "a key that is not exactly 0600");
    write(public::KEY_FILE, &other.serialize_pem(), 0o600);
    assert!(public::load_public_tls(&dir).is_err(), "a key that does not match");
    write(public::KEY_FILE, "not a key", 0o600);
    assert!(public::load_public_tls(&dir).is_err(), "garbage key");
    write(public::KEY_FILE, &key.serialize_pem(), 0o600);
    // A symlinked key is refused.
    std::fs::rename(dir.join(public::KEY_FILE), dir.join("real.key")).unwrap();
    std::os::unix::fs::symlink(dir.join("real.key"), dir.join(public::KEY_FILE)).unwrap();
    assert!(public::load_public_tls(&dir).is_err(), "a symlinked key");
}

#[test]
fn the_start_options_are_validated() {
    let args = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    assert_eq!(public::parse_public_options(&args(&["--lan"]), 3100), Ok(None));
    let ok = public::parse_public_options(&args(&["--public", "Chat.Example.org"]), 3100).unwrap().unwrap();
    assert_eq!((ok.name.as_str(), ok.port), ("chat.example.org", public::DEFAULT_PUBLIC_PORT));
    assert_eq!(ok.words(), args(&["--public", "chat.example.org"]));
    let moved = public::parse_public_options(&args(&["--public", "chat.example.org", "--public-port", "4000"]), 3100).unwrap().unwrap();
    assert_eq!(moved.words(), args(&["--public", "chat.example.org", "--public-port", "4000"]));
    for bad in [
        &["--public"][..],
        &["--public", "127.0.0.1"],
        &["--public", "a b"],
        &["--public-port", "4000"],
        &["--public", "x.example.org", "--public-port", "0"],
        &["--public", "x.example.org", "--public-port", "nine"],
        &["--public", "x.example.org", "--public-port", "3100"],
        &["--public", "x.example.org", "--public-port"],
    ] {
        assert!(public::parse_public_options(&args(bad), 3100).is_err(), "{bad:?}");
    }
}

// -- D2: the route secret ----------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_header_without_the_route_secret_is_closed_unanswered() {
    let f = fixture();
    let run = start(&f, inner(), true, None).await;
    let req = get_request("/who", NAME, "");
    let wrong: &[u8] = b"0123456789abcdef0123456789abcdeX";
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("no tlv", proxy_v2_tlv([203, 0, 113, 9], 1, None)),
        ("wrong secret", proxy_v2_tlv([203, 0, 113, 9], 1, Some((0xE0, wrong)))),
        ("a prefix of the secret", proxy_v2_tlv([203, 0, 113, 9], 1, Some((0xE0, &SECRET[..SECRET.len() - 1])))),
        ("the secret plus a byte", proxy_v2_tlv([203, 0, 113, 9], 1, Some((0xE0, &[SECRET, b"x"].concat())))),
        ("empty value", proxy_v2_tlv([203, 0, 113, 9], 1, Some((0xE0, b"")))),
        ("another tlv type", proxy_v2_tlv([203, 0, 113, 9], 1, Some((0xE1, SECRET)))),
    ];
    for (what, header) in cases {
        assert!(ask(&f, run.port, Some(header), &req).await.is_none(), "{what} was served");
    }
    // A truncated TLV is never skipped over.
    let mut cut = proxy_v2([203, 0, 113, 9], 1);
    cut.truncate(cut.len() - 4);
    cut[15] -= 4; // keep the declared length equal to the bytes sent
    assert!(ask(&f, run.port, Some(cut), &req).await.is_none());
    // The right secret is served, and the client is the header's.
    let ok = ask(&f, run.port, Some(proxy_v2([203, 0, 113, 9], 4242)), &req).await.unwrap();
    assert!(status(&ok).contains("200"));
    assert!(ok.contains("203.0.113.9:4242"));
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listener_cannot_be_built_without_a_usable_route_secret() {
    let f = fixture();
    for secret in [Vec::new(), b"short".to_vec(), b"has a space in it, long enough".to_vec(), b"tab\tinside-and-long-enough".to_vec()] {
        let tcp = public::bind_loopback("127.0.0.1:0".parse().unwrap()).unwrap();
        assert!(PublicListener::new(tcp, f.server.clone(), secret.clone()).is_err(), "{secret:?} was taken");
        let tcp = public::bind_loopback("127.0.0.1:0".parse().unwrap()).unwrap();
        assert!(PublicListener::with_sources(tcp, f.server.clone(), secret, Arc::new(public::is_route_source)).is_err());
    }
}

#[tokio::test]
async fn the_proxy_reader_refuses_everything_without_a_usable_secret() {
    let good = proxy_v2([203, 0, 113, 9], 1);
    assert!(public::read_proxy_header(&mut good.as_slice(), SECRET).await.is_some());
    for secret in [&b""[..], b"short", b"0123456789abcdeX0123456789abcdef"] {
        assert!(public::read_proxy_header(&mut good.as_slice(), secret).await.is_none());
    }
    // An empty configured secret must not match an empty tag.
    let empty_tag = proxy_v2_tlv([203, 0, 113, 9], 1, Some((0xE0, b"")));
    assert!(public::read_proxy_header(&mut empty_tag.as_slice(), b"").await.is_none());
}

// -- D1: time and count limits ------------------------------------------------------------------

type Tls = tokio_rustls::client::TlsStream<TcpStream>;

async fn open(f: &Fixture, port: u16) -> Tls {
    let mut tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    tcp.write_all(&proxy_v2([203, 0, 113, 9], 1)).await.unwrap();
    let name = rustls::pki_types::ServerName::try_from(NAME.to_string()).unwrap();
    connector(f, &[&rustls::version::TLS13]).connect(name, tcp).await.unwrap()
}

/// Whether the server closes `tls` within `within` (a read ends with 0 bytes or an error).
async fn closed_within(tls: &mut Tls, within: Duration) -> bool {
    let mut buf = [0u8; 256];
    matches!(tokio::time::timeout(within, tls.read(&mut buf)).await, Ok(Ok(0) | Err(_)))
}

fn quick() -> ServeLimits {
    ServeLimits {
        header_read: Duration::from_secs(1),
        idle: Duration::from_secs(30),
        request: Duration::from_secs(30),
        max_connections: 64,
        grace: Duration::from_secs(1),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_head_that_never_ends_is_closed() {
    let f = fixture();
    let run = start_with(&f, inner(), true, None, quick()).await;
    let mut tls = open(&f, run.port).await;
    tls.write_all(b"GET /who HTTP/1.1\r\nHost: chat.example.org\r\nX-Slow: a").await.unwrap();
    assert!(closed_within(&mut tls, Duration::from_secs(8)).await, "a stalled head held its connection");
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_sends_nothing_is_closed_by_the_idle_limit() {
    let f = fixture();
    let limits = ServeLimits { idle: Duration::from_secs(1), header_read: Duration::from_secs(30), ..quick() };
    let run = start_with(&f, inner(), true, None, limits).await;
    let mut tls = open(&f, run.port).await;
    assert!(closed_within(&mut tls, Duration::from_secs(8)).await, "a silent connection stayed open");
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_body_is_answered_408_or_closed() {
    let f = fixture();
    let router = Router::new().route("/up", axum::routing::post(|body: axum::body::Bytes| async move { body.len().to_string() }));
    let limits = ServeLimits { request: Duration::from_secs(1), idle: Duration::from_secs(30), header_read: Duration::from_secs(30), ..quick() };
    let run = start_with(&f, router, true, None, limits).await;
    let mut tls = open(&f, run.port).await;
    tls.write_all(b"POST /up HTTP/1.1\r\nHost: chat.example.org\r\nOrigin: https://chat.example.org\r\nContent-Length: 100\r\n\r\nab").await.unwrap();
    let mut got = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(8), tls.read_to_end(&mut got)).await.expect("the stalled body held the connection");
    let text = String::from_utf8_lossy(&got);
    assert!(text.is_empty() || text.starts_with("HTTP/1.1 408"), "{text}");
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_connection_cap_refuses_the_next_one_and_keeps_the_open_ones() {
    let f = fixture();
    let limits = ServeLimits { max_connections: 2, ..quick() };
    let limits = ServeLimits { header_read: Duration::from_secs(30), ..limits };
    let run = start_with(&f, inner(), true, None, limits).await;
    let mut first = open(&f, run.port).await;
    let mut second = open(&f, run.port).await;
    // Both are served: send a request on the first and read its answer (keep-alive).
    first.write_all(get_request("/who", NAME, "").replace("Connection: close", "Connection: keep-alive").as_bytes()).await.unwrap();
    let mut buf = [0u8; 512];
    let n = tokio::time::timeout(Duration::from_secs(5), first.read(&mut buf)).await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(&buf[..n]).contains("200"));
    // A third is closed unanswered (the handshake may complete first; reading ends at once).
    let name = rustls::pki_types::ServerName::try_from(NAME.to_string()).unwrap();
    let mut tcp = TcpStream::connect(("127.0.0.1", run.port)).await.unwrap();
    tcp.write_all(&proxy_v2([203, 0, 113, 9], 1)).await.unwrap();
    if let Ok(mut third) = connector(&f, &[&rustls::version::TLS13]).connect(name, tcp).await {
        let _ = third.write_all(get_request("/who", NAME, "").as_bytes()).await;
        let mut answer = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), third.read_to_end(&mut answer)).await;
        assert!(answer.is_empty(), "a connection over the cap was served");
    }
    // The first two are still open.
    assert!(!closed_within(&mut second, Duration::from_millis(300)).await);
    // Closing one frees a slot.
    drop(second);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(ask(&f, run.port, Some(proxy_v2([203, 0, 113, 9], 1)), &get_request("/who", NAME, "")).await.is_some());
    run.stop().await;
}

#[test]
fn the_default_limits_are_bounded() {
    let l = ServeLimits::default();
    assert!(l.header_read <= Duration::from_secs(30) && l.idle <= Duration::from_secs(300));
    assert!(l.request <= Duration::from_secs(600) && l.max_connections > 0 && l.max_connections <= 4096);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_response_streaming_past_the_idle_limit_is_not_cut_but_a_silent_one_is() {
    let f = fixture();
    let router = Router::new().route(
        "/stream",
        get(|| async {
            let ticks = futures::stream::unfold(0u8, |n| async move {
                if n >= 8 {
                    return None;
                }
                tokio::time::sleep(Duration::from_millis(400)).await;
                Some((Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"x")), n + 1))
            });
            axum::body::Body::from_stream(ticks)
        }),
    );
    let limits = ServeLimits { idle: Duration::from_secs(1), header_read: Duration::from_secs(30), request: Duration::from_secs(60), ..quick() };
    let run = start_with(&f, router, true, None, limits).await;
    let answer = ask(&f, run.port, Some(proxy_v2([203, 0, 113, 9], 1)), &get_request("/stream", NAME, "")).await.unwrap();
    // Eight bytes over 3.2 s with idle = 1 s and the client silent: all of them arrive.
    assert_eq!(answer.matches("\r\nx\r\n").count(), 8, "{answer:?}");
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_ends_open_connections_in_time() {
    let f = fixture();
    let limits = ServeLimits { idle: Duration::from_secs(60), header_read: Duration::from_secs(60), grace: Duration::from_millis(300), ..ServeLimits::default() };
    let run = start_config(&f, PublicConfig::new(NAME, false).unwrap(), limits).await;
    let mut held = open(&f, run.port).await;
    held.write_all(b"GET /who HTTP/1.1\r\nHost: chat.example.org\r\n").await.unwrap();
    let started = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(10), run.stop()).await.expect("shutdown hung on an open connection");
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// The route secret is read from the one path the writer uses, and only in the writer's form.
#[cfg(unix)]
#[test]
fn the_route_secret_is_read_from_the_writers_path_and_form_only() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = ScratchDir::new("secret");
    let home = scratch.path().to_path_buf();
    let path = home.join(public::ROUTE_SECRET_PATH);
    assert_eq!(public::ROUTE_SECRET_PATH, ".config/dreamference/remote/public/route-secret");
    assert!(public::read_route_secret(&home).is_err(), "no file");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let write = |text: &str, mode: u32| {
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let good = "0123456789abcdef".repeat(4);
    write(&format!("{good}\n"), 0o600);
    assert_eq!(public::read_route_secret(&home).unwrap(), good.as_bytes());
    write(&good, 0o600);
    assert_eq!(public::read_route_secret(&home).unwrap(), good.as_bytes(), "no newline is fine");
    write(&format!("{good}\n"), 0o644);
    assert!(public::read_route_secret(&home).is_err(), "a world-readable secret");
    write(&format!("{good}\n"), 0o640);
    assert!(public::read_route_secret(&home).is_err(), "a group-readable secret");
    for mode in [0o700, 0o400, 0o500, 0o200, 0o000, 0o4600] {
        write(&format!("{good}\n"), mode);
        assert!(public::read_route_secret(&home).is_err(), "mode {mode:o} is not exactly 0600");
    }
    for bad in ["", "\n", "  \n", &good[..63], &format!("{good}0"), &good.to_uppercase(), &format!("{good}\n\n"), &format!(" {good}"), &"g".repeat(64)] {
        write(bad, 0o600);
        assert!(public::read_route_secret(&home).is_err(), "{bad:?} was taken");
    }
    // A symlink is refused, and a secret in the certificate folder is not read.
    std::fs::remove_file(&path).unwrap();
    std::fs::write(home.join("real"), format!("{good}\n")).unwrap();
    std::fs::set_permissions(home.join("real"), std::fs::Permissions::from_mode(0o600)).unwrap();
    std::os::unix::fs::symlink(home.join("real"), &path).unwrap();
    assert!(public::read_route_secret(&home).is_err(), "a symlinked secret");
}

/// A test directory this run created itself: `create_dir` fails on a path that already exists, so a
/// predictable name planted by someone else is never adopted or removed. Removed on drop.
#[cfg(unix)]
struct ScratchDir(std::path::PathBuf);

#[cfg(unix)]
impl ScratchDir {
    fn new(tag: &str) -> Self {
        use std::os::unix::fs::DirBuilderExt;
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..64 {
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "ragon-public-{tag}-{}-{nanos:x}-{}",
                std::process::id(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Self(path),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("scratch directory: {err}"),
            }
        }
        panic!("no fresh scratch directory name");
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

#[cfg(unix)]
impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The private-file check counts every permission bit, the special ones included: a secret and a
/// key whose mode is 0o4600 or 0o1600 are refused, and the filesystem really kept the bit.
#[cfg(unix)]
#[test]
fn the_private_file_check_counts_the_special_bits() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = ScratchDir::new("bits");
    let home = scratch.path();
    let target = home.join(public::ROUTE_SECRET_PATH);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    let good = "0123456789abcdef".repeat(4);
    for mode in [0o4600, 0o1600] {
        std::fs::write(&target, format!("{good}\n")).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode)).unwrap();
        let kept = std::fs::metadata(&target).unwrap().permissions().mode() & 0o7777;
        assert_eq!(kept, mode, "the filesystem dropped the special bit; the test proves nothing");
        assert!(public::read_route_secret(home).is_err(), "secret mode {mode:o} was taken");
    }
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec![NAME.to_string()]).unwrap().self_signed(&key).unwrap();
    let certs = scratch.path().join("certs");
    std::fs::create_dir(&certs).unwrap();
    let put = |name: &str, text: &str, mode: u32| {
        let path = certs.join(name);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    put(public::CHAIN_FILE, &cert.pem(), 0o644);
    put(public::KEY_FILE, &key.serialize_pem(), 0o600);
    assert!(public::load_public_tls(&certs).is_ok(), "the control: exactly 0600 loads");
    for mode in [0o4600, 0o1600] {
        std::fs::set_permissions(certs.join(public::KEY_FILE), std::fs::Permissions::from_mode(mode)).unwrap();
        assert!(public::load_public_tls(&certs).is_err(), "key mode {mode:o} was taken");
    }
}
