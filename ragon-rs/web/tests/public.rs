//! PW2: the public listener (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §3), against a stand-in for
//! the relay box: a client that writes the PROXY v2 header haproxy would, then speaks TLS. A test
//! certificate; loopback only; no network.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use axum::http::HeaderMap;
use axum::routing::{any, get};
use ragon_web_server::public::{self, ClientAddr, PublicConfig, PublicListener};
use rustls::pki_types::pem::PemObject;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const NAME: &str = "chat.example.org";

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
    let tcp = public::bind_loopback("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = tcp.local_addr().unwrap().port();
    let listener = match sources {
        Some(s) => PublicListener::with_sources(tcp, f.server.clone(), s, ROUTE_TAG.to_vec()).unwrap(),
        None => PublicListener::with_route_secret(tcp, f.server.clone(), ROUTE_TAG.to_vec()).unwrap(),
    };
    let app = public::public_router(PublicConfig::new(NAME, hsts).unwrap(), router);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(public::serve_public(listener, app, async move {
        let _ = stopped.await;
    }));
    Running { port, stop: Some(stop), task }
}

const ROUTE_TAG: &[u8] = b"fixture-route";

fn proxy_v2(client: [u8; 4], port: u16) -> Vec<u8> {
    let mut out = proxy_v2_tagged(client, ROUTE_TAG);
    out[24..26].copy_from_slice(&port.to_be_bytes());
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
    assert!(PublicListener::with_route_secret(wildcard, fixture().server, ROUTE_TAG.to_vec()).is_err());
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


/// A PROXY v2 header with the route TLV (type 0xE0) appended after the address block.
fn proxy_v2_tagged(client: [u8; 4], tag: &[u8]) -> Vec<u8> {
    let mut out = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
    out.extend([0x21, 0x11]);
    out.extend(((12 + 3 + tag.len()) as u16).to_be_bytes());
    out.extend(client);
    out.extend([10, 0, 0, 1]);
    out.extend(1u16.to_be_bytes());
    out.extend(443u16.to_be_bytes());
    out.push(public::ROUTE_TLV);
    out.extend((tag.len() as u16).to_be_bytes());
    out.extend(tag);
    out
}

async fn start_custom(
    f: &Fixture,
    config: PublicConfig,
    secret: Option<&[u8]>,
    limits: public::Limits,
) -> Running {
    let tcp = public::bind_loopback("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = tcp.local_addr().unwrap().port();
    let listener = match secret {
        Some(s) => PublicListener::with_route_secret(tcp, f.server.clone(), s.to_vec()).unwrap(),
        None => PublicListener::with_route_secret(tcp, f.server.clone(), ROUTE_TAG.to_vec()).unwrap(),
    };
    let app = public::public_router(config, inner());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(public::serve_public_with(listener, app, limits, async move {
        let _ = stopped.await;
    }));
    Running { port, stop: Some(stop), task }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_process_cannot_forge_a_proxy_header_without_the_route_secret() {
    let f = fixture();
    let run = start_custom(&f, PublicConfig::new(NAME, false).unwrap(), Some(b"s3cret-tag"), public::Limits::default()).await;
    let req = get_request("/who", NAME, "");
    // The route (secret present) is served and its client address is the header's.
    let ok = ask(&f, run.port, Some(proxy_v2_tagged([203, 0, 113, 7], b"s3cret-tag")), &req).await.unwrap();
    assert_eq!(status(&ok), "HTTP/1.1 200 OK");
    assert!(ok.ends_with("203.0.113.7:1"), "{ok}");
    // A forger on loopback: no tag, a wrong tag, a prefix of the tag, an empty tag, a plain header.
    let mut missing = proxy_v2([198, 51, 100, 1], 1);
    missing.truncate(28);
    missing[14..16].copy_from_slice(&12u16.to_be_bytes());
    for header in [
        missing,
        proxy_v2_tagged([198, 51, 100, 1], b"wrong-tag!"),
        proxy_v2_tagged([198, 51, 100, 1], b"s3cret"),
        proxy_v2_tagged([198, 51, 100, 1], b""),
    ] {
        assert!(ask(&f, run.port, Some(header), &req).await.is_none(), "a forged header was answered");
    }
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_truncated_tlv_is_refused_and_an_empty_secret_refuses_everything() {
    assert_eq!(public::proxy_route_tag(0x11, &[0u8; 12]), None);
    let mut body = vec![0u8; 12];
    body.extend([public::ROUTE_TLV, 0, 9, 1, 2]); // declares 9 bytes, carries 2
    assert_eq!(public::proxy_route_tag(0x11, &body), None);
    let mut tagged = vec![0; 12];
    tagged.extend([public::ROUTE_TLV, 0, 1, 42]);
    let mut duplicate = tagged.clone();
    duplicate.extend([public::ROUTE_TLV, 0, 1, 42]);
    assert!(public::proxy_route_tag(0x11, &duplicate).is_none(), "ambiguous route tag");
    tagged.push(1);
    assert!(public::proxy_route_tag(0x11, &tagged).is_none(), "truncated extension after a valid route tag");
    let f = fixture();
    let run = start_custom(&f, PublicConfig::new(NAME, false).unwrap(), Some(b""), public::Limits::default()).await;
    assert!(ask(&f, run.port, Some(proxy_v2_tagged([203, 0, 113, 7], b"")), &get_request("/who", NAME, "")).await.is_none());
    run.stop().await;
}

fn quick_limits() -> public::Limits {
    public::Limits { header_read: Duration::from_millis(600), idle: Duration::from_millis(1500), grace: Duration::from_millis(500), ..public::Limits::default() }
}

/// Opens a TLS connection through the stand-in route and returns it with nothing sent yet.
async fn open_tls(f: &Fixture, port: u16) -> tokio_rustls::client::TlsStream<TcpStream> {
    let mut tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    tcp.write_all(&proxy_v2([203, 0, 113, 9], 1)).await.unwrap();
    let name = rustls::pki_types::ServerName::try_from(NAME.to_string()).unwrap();
    connector(f, &[&rustls::version::TLS13]).connect(name, tcp).await.unwrap()
}

#[tokio::test]
async fn a_full_public_listener_refuses_the_next_connection_and_preserves_the_first() {
    let f = fixture();
    let limits = public::Limits { max_connections: 1, ..public::Limits::default() };
    let run = start_custom(&f, PublicConfig::new(NAME, false).unwrap(), None, limits).await;
    let mut first = open_tls(&f, run.port).await;
    first.write_all(format!("GET /who HTTP/1.1\r\nHost: {NAME}\r\n\r\n").as_bytes()).await.unwrap();
    let mut prefix = [0; 12];
    tokio::time::timeout(Duration::from_secs(3), first.read_exact(&mut prefix)).await.unwrap().unwrap();
    assert_eq!(&prefix, b"HTTP/1.1 200");
    let request = get_request("/who", NAME, "");
    let overflow = ask(&f, run.port, Some(proxy_v2([1, 2, 3, 4], 1)), &request);
    assert!(tokio::time::timeout(Duration::from_secs(3), overflow).await.expect("overflow must close promptly").is_none());
    first.write_all(request.as_bytes()).await.unwrap();
    let mut rest = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(3), first.take(8192).read_to_end(&mut rest)).await.unwrap();
    assert!(rest.windows(prefix.len()).any(|bytes| bytes == prefix));
    run.stop().await;
}

/// Whether the server closes `tls` within `within` (a read ends: EOF or an error).
async fn closed_within(tls: &mut tokio_rustls::client::TlsStream<TcpStream>, within: Duration) -> bool {
    let mut sink = Vec::new();
    tokio::time::timeout(within, tls.read_to_end(&mut sink)).await.is_ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_request_head_and_a_silent_connection_are_closed() {
    let f = fixture();
    let run = start_custom(&f, PublicConfig::new(NAME, false).unwrap(), None, quick_limits()).await;
    // Slowloris: a head that never ends.
    let mut slow = open_tls(&f, run.port).await;
    slow.write_all(b"GET /who HTTP/1.1\r\nHost: chat.example.org\r\nX-A: ").await.unwrap();
    assert!(closed_within(&mut slow, Duration::from_secs(6)).await, "a stalled head was kept open");
    // The trickle: a byte every 300 ms never idles the connection, only the head limit ends it.
    let mut trickle = open_tls(&f, run.port).await;
    trickle.write_all(b"GET /who HTTP/1.1\r\nHost: chat.example.org\r\nX-A: ").await.unwrap();
    let started = std::time::Instant::now();
    let mut ended = false;
    while started.elapsed() < Duration::from_secs(4) {
        if trickle.write_all(b"a").await.is_err() || trickle.flush().await.is_err() {
            ended = true;
            break;
        }
        let mut probe = [0u8; 1];
        if let Ok(Ok(0) | Err(_)) = tokio::time::timeout(Duration::from_millis(300), trickle.read(&mut probe)).await {
            ended = true;
            break;
        }
    }
    assert!(ended, "a trickled head was kept open past the head limit");
    // A connection that sends nothing at all.
    let mut silent = open_tls(&f, run.port).await;
    assert!(closed_within(&mut silent, Duration::from_secs(6)).await, "a silent connection was kept open");
    // A well-behaved request still works.
    let ok = ask(&f, run.port, Some(proxy_v2([203, 0, 113, 9], 1)), &get_request("/who", NAME, "")).await.unwrap();
    assert_eq!(status(&ok), "HTTP/1.1 200 OK");
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_ends_open_connections_in_time() {
    let f = fixture();
    let run = start_custom(&f, PublicConfig::new(NAME, false).unwrap(), None, public::Limits { idle: Duration::from_secs(60), header_read: Duration::from_secs(60), grace: Duration::from_millis(300), ..public::Limits::default() }).await;
    let mut open = open_tls(&f, run.port).await;
    open.write_all(b"GET /who HTTP/1.1\r\nHost: chat.example.org\r\n").await.unwrap();
    let started = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(10), run.stop()).await.expect("shutdown hung on an open connection");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn every_403_is_logged_with_its_reason_and_the_client_address_only() {
    let f = fixture();
    let lines = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = lines.clone();
    let config = PublicConfig::new(NAME, false)
        .unwrap()
        .with_refusal_log(public::RefusalLog::new(move |reason, client| sink.lock().unwrap().push((reason, client))));
    let run = start_custom(&f, config, None, public::Limits::default()).await;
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
        let run = start_custom(&f, PublicConfig::new(NAME, on).unwrap(), None, public::Limits::default()).await;
        // On the success path, a 403 and an unknown path alike.
        for request in [get_request("/who", NAME, ""), get_request("/who", "evil.example.net", ""), get_request("/nowhere", NAME, "")] {
            let answer = ask(&f, run.port, Some(proxy_v2([203, 0, 113, 9], 1)), &request).await.unwrap();
            assert_eq!(header_of(&answer, "strict-transport-security"), header_expected, "{answer}");
        }
        run.stop().await;
    }
}

#[test]
fn the_public_certificate_loads_only_when_its_files_are_safe() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec![NAME.to_string()]).unwrap().self_signed(&key).unwrap();
    let other = rcgen::KeyPair::generate().unwrap();
    let write = |name: &str, text: &str, mode: u32| {
        let path = dir.join(name);
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        #[cfg(not(unix))]
        let _ = mode;
    };
    assert!(public::load_public_tls(&dir).is_err(), "no files");
    write(public::CHAIN_FILE, &cert.pem(), 0o644);
    write(public::KEY_FILE, &key.serialize_pem(), 0o600);
    // PW-10: no route secret, no public mode.
    let missing = public::load_public_tls(&dir).err().expect("a missing route secret");
    assert!(missing.contains("route secret"), "{missing}");
    write(public::SECRET_FILE, "tag-value", 0o600);
    let loaded = public::load_public_tls(&dir).unwrap();
    assert!(loaded.hsts && loaded.route_secret == b"tag-value");
    #[cfg(unix)]
    {
        write(public::KEY_FILE, &key.serialize_pem(), 0o640);
        assert!(public::load_public_tls(&dir).is_err(), "a group-readable key");
    }
    write(public::KEY_FILE, &other.serialize_pem(), 0o600);
    assert!(public::load_public_tls(&dir).is_err(), "a key that does not match");
    write(public::KEY_FILE, "not a key", 0o600);
    assert!(public::load_public_tls(&dir).is_err(), "garbage key");
    write(public::KEY_FILE, &key.serialize_pem(), 0o600);
    write(public::SECRET_FILE, " tag-value \n", 0o600);
    assert_eq!(public::load_public_tls(&dir).unwrap().route_secret, b"tag-value".to_vec());
    #[cfg(unix)]
    {
        write(public::SECRET_FILE, "tag", 0o644);
        assert!(public::load_public_tls(&dir).is_err(), "a world-readable secret");
    }
    write(public::SECRET_FILE, "  \n", 0o600);
    assert!(public::load_public_tls(&dir).is_err(), "an empty secret");
    write(public::SECRET_FILE, "tag-value", 0o600);
    for (name, value, cap) in [
        (public::CHAIN_FILE, cert.pem(), 256 * 1024),
        (public::KEY_FILE, key.serialize_pem(), 64 * 1024),
        (public::SECRET_FILE, "tag-value".into(), 512),
    ] {
        write(name, &format!("{value}{}", " ".repeat(cap)), 0o600);
        assert!(public::load_public_tls(dir).is_err(), "oversized {name} with a valid prefix");
        write(name, &value, 0o600);
    }
    write(public::SECRET_FILE, &"s".repeat(474), 0o600);
    assert!(public::load_public_tls(dir).is_err(), "secret cannot fit the IPv6 route header");
    write(public::SECRET_FILE, "tag-value", 0o600);
    #[cfg(unix)]
    {
        let parent = tempfile::tempdir().unwrap();
        let link = parent.path().join("certificates");
        std::os::unix::fs::symlink(dir, &link).unwrap();
        assert!(public::load_public_tls(&link).is_err(), "symlinked certificate directory");
    }
    // A symlinked key is refused (symlinks are a Unix-only part of this check).
    #[cfg(unix)]
    {
        std::fs::rename(dir.join(public::KEY_FILE), dir.join("real.key")).unwrap();
        std::os::unix::fs::symlink(dir.join("real.key"), dir.join(public::KEY_FILE)).unwrap();
        assert!(public::load_public_tls(&dir).is_err(), "a symlinked key");
    }
}

#[tokio::test]
async fn an_occupied_public_port_fails_the_bind_and_an_empty_secret_never_binds() {
    let f = fixture();
    let holder = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = holder.local_addr().unwrap().port();
    let options = public::PublicOptions { name: NAME.to_string(), port };
    let tls = |secret: &[u8]| public::PublicTls { config: f.server.clone(), hsts: true, route_secret: secret.to_vec() };
    let err = public::bind_public_deny(&options, tls(b"s")).err().expect("the port is taken");
    assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
    // The serving entry point reports the same failure instead of swallowing it.
    let served = public::serve_public_deny(&options, tls(b"s"), std::future::pending()).await;
    assert_eq!(served.err().map(|e| e.kind()), Some(std::io::ErrorKind::AddrInUse));
    drop(holder);
    assert!(public::bind_public_deny(&options, tls(b"")).is_err(), "an empty route secret is refused");
    assert!(public::bind_public_deny(&options, tls(b"s")).is_ok(), "a free port binds");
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

/// The serving path itself (`ragon web serve --public`), driven to its shutdown with a connection
/// open on the public listener: the connection is closed by the shutdown and serve returns only
/// once the public task has finished. Fails if `serve_command` stops awaiting the drain.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_serve_path_drains_the_public_listener_before_it_returns() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = tempfile::tempdir().unwrap();
    let home = fixture.path().to_owned();
    let public_dir = home.join(ragon_web_server::public::PUBLIC_DIR);
    std::fs::create_dir_all(&public_dir).unwrap();
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca = rcgen::CertifiedIssuer::self_signed(ca_params, ca_key).unwrap();
    let key = rcgen::KeyPair::generate().unwrap();
    let certificate = rcgen::CertificateParams::new(vec![NAME.to_string()]).unwrap().signed_by(&key, &ca).unwrap();
    for (name, text, mode) in [
        (public::CHAIN_FILE, certificate.pem(), 0o644),
        (public::KEY_FILE, key.serialize_pem(), 0o600),
        (public::SECRET_FILE, "tag-value".to_string(), 0o600),
    ] {
        let path = public_dir.join(name);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    let reserve = || std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let (web, public_socket) = (reserve(), reserve());
    let web_port = web.local_addr().unwrap().port();
    let public_port = public_socket.local_addr().unwrap().port();
    drop((web, public_socket));
    let environment = ragon_web_server::Environment {
        codex_home: home.join(".ragon"),
        home: home.clone(),
        ragon: std::path::PathBuf::from("/nonexistent/ragon"),
        child_env: Vec::new(),
    };
    let state_file = environment.state_dir().join("server.json");
    let args: Vec<String> = ["--port", &web_port.to_string(), "--public", NAME, "--public-port", &public_port.to_string()].iter().map(|w| w.to_string()).collect();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let gate = ragon_web_server::RunnerGate::for_ragon_path(environment.ragon.clone());
    let (release, hold) = tokio::sync::oneshot::channel::<()>();
    let serve = tokio::spawn(async move {
        ragon_web_server::run_serve_until(&args, environment, gate, async move {
            let _ = stopped.await;
        }, Some(hold))
        .await
    });
    let ready = async {
        while !std::fs::read_to_string(&state_file).is_ok_and(|text| text.contains(&format!("\"public_port\":{public_port}"))) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), ready).await.expect("the server never published its state");
    // The relay stand-in: the tagged PROXY header, TLS, and a request body that never ends.
    let mut roots = rustls::RootCertStore::empty();
    roots.add(ca.der().clone()).unwrap();
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let mut tcp = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, public_port)).await.unwrap();
    tcp.write_all(&proxy_v2_tagged([203, 0, 113, 9], b"tag-value")).await.unwrap();
    let mut open = tokio_rustls::TlsConnector::from(Arc::new(client))
        .connect(rustls::pki_types::ServerName::try_from(NAME.to_string()).unwrap(), tcp)
        .await
        .unwrap();
    // A body that never completes: the connection stays open until the drain's grace ends it.
    open.write_all(b"POST /act HTTP/1.1\r\nHost: chat.example.org\r\nContent-Length: 1000\r\n\r\nabc").await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _ = stop.send(());
    // The public listener has stopped and its connection is closed, but its task is held open:
    // serve must still be waiting for it (its drain), not have returned.
    assert!(closed_within(&mut open, Duration::from_secs(10)).await, "the open connection was closed by the shutdown");
    let mut serve = serve;
    assert!(tokio::time::timeout(Duration::from_millis(700), &mut serve).await.is_err(), "serve returned without awaiting the public task");
    let _ = release.send(());
    let code = tokio::time::timeout(Duration::from_secs(20), serve).await.expect("serve hung after the drain").unwrap();
    assert_eq!(code, 0);
    assert!(TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, public_port)).await.is_err(), "the public port is released");
}
