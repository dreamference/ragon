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

const TAG: &[u8] = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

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
        Some(s) => PublicListener::with_sources(tcp, f.server.clone(), TAG.to_vec(), s).unwrap(),
        None => PublicListener::new(tcp, f.server.clone(), TAG.to_vec()).unwrap(),
    };
    let app = public::public_router(PublicConfig::new(NAME, hsts).unwrap(), router);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(public::serve_public(listener, app, Default::default(), async move {
        let _ = stopped.await;
    }));
    Running { port, stop: Some(stop), task }
}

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

#[tokio::test]
async fn the_public_guard_retains_the_document_sandbox() {
    use axum::body::Body;
    use axum::http::{Request, header};
    use tower::ServiceExt;

    let policy = "sandbox; default-src 'none'";
    let documents = Router::new().route("/document", get(move || async move {
        ([(header::CONTENT_SECURITY_POLICY, policy)], "fixture")
    }));
    let app = public::public_router(PublicConfig::new(NAME, false).unwrap(), documents);
    let response = app.oneshot(Request::get("/document").header(header::HOST, NAME).body(Body::empty()).unwrap()).await.unwrap();
    assert!(response.status().is_success());
    let policies = response.headers().get_all(header::CONTENT_SECURITY_POLICY);
    assert!(policies.iter().any(|value| value.to_str().unwrap().split(';').any(|directive| directive.trim() == "sandbox")));
}

#[tokio::test]
async fn the_public_resume_page_keeps_its_single_script_hash_policy() {
    use axum::{body::Body, http::{Request, StatusCode, header}};
    use ragon_web_server::server::{self, Config, Server};
    use tower::ServiceExt;

    let home = tempfile::tempdir().unwrap();
    let mut config = Config::for_test(home.path(), home.path().join("home"), 3100);
    config.public_names.push(NAME.to_owned());
    let inner = server::router(Server::new(config).unwrap());
    let callback = || Request::get("/forge/user/oauth2/ragon/callback")
        .header(header::HOST, NAME).header(header::ACCEPT, "text/html")
        .body(Body::empty()).unwrap();
    let resume = inner.clone().oneshot(callback()).await.unwrap();
    assert_eq!(resume.status(), StatusCode::UNAUTHORIZED);
    let policy = &resume.headers()[header::CONTENT_SECURITY_POLICY];
    assert!(policy.to_str().unwrap().contains("script-src 'sha256-"));

    let front = public::public_router(PublicConfig::new(NAME, false).unwrap(), inner);
    let response = front.oneshot(callback()).await.unwrap();
    assert_eq!(response.status(), resume.status());
    let policies: Vec<_> = response.headers().get_all(header::CONTENT_SECURITY_POLICY).iter().collect();
    assert_eq!(policies, [policy]);
}

#[tokio::test]
async fn the_public_app_keeps_its_blob_media_and_worker_policy() {
    use axum::{body::Body, http::{Request, header}};
    use tower::ServiceExt;
    let app = Router::new().route("/", get(|| async { ([(header::CONTENT_SECURITY_POLICY, ragon_web_server::server::CSP)], "fixture") }));
    let app = public::public_router(PublicConfig::new(NAME, false).unwrap(), app);
    let response = app.oneshot(Request::get("/").header(header::HOST, NAME).body(Body::empty()).unwrap()).await.unwrap();
    let policies: Vec<_> = response.headers().get_all(header::CONTENT_SECURITY_POLICY).iter().collect();
    assert_eq!(policies, [ragon_web_server::server::CSP]);
    assert_eq!(response.headers()[header::X_FRAME_OPTIONS], "DENY");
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
    assert!(PublicListener::new(wildcard, fixture().server, TAG.to_vec()).is_err());
}

/// Inspect the current process's listening sockets for the requested port.
#[cfg(target_os = "linux")]
fn owned_listeners(port: u16) -> Vec<String> {
    let own: std::collections::BTreeSet<_> = std::fs::read_dir("/proc/self/fd").unwrap()
        .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
        .filter_map(|path| path.to_str()?.strip_prefix("socket:[")?.strip_suffix(']').map(str::to_owned))
        .collect();
    let mut addrs = Vec::new();
    for file in ["/proc/self/net/tcp", "/proc/self/net/tcp6"] {
        let table = match std::fs::read_to_string(file) {
            Err(e) if file.ends_with("tcp6") && e.kind() == std::io::ErrorKind::NotFound => continue,
            result => result.unwrap(),
        };
        for line in table.lines().skip(1) {
            let fields: Vec<_> = line.split_whitespace().collect();
            let (addr, local_port) = fields[1].split_once(':').unwrap();
            if fields[3] == "0A" && own.contains(fields[9]) && u16::from_str_radix(local_port, 16).unwrap() == port {
                addrs.push(addr.to_owned());
            }
        }
    }
    addrs
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn the_listener_adds_no_non_loopback_socket() {
    let f = fixture();
    let run = start(&f, inner(), true, None).await;
    assert_eq!(owned_listeners(run.port), ["0100007F"]);
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_authenticated_tunnel_reaches_the_handler() {
    let f = fixture();
    let run = start(&f, inner(), true, None).await;
    let good = proxy_v2([192, 0, 2, 1], 1);
    let mut wrong = good.clone();
    *wrong.last_mut().unwrap() ^= 1;
    let mut missing = good[..28].to_vec();
    missing[15] = 12;
    let mut duplicate = good.clone();
    duplicate.extend_from_slice(&good[28..]);
    duplicate[15] = (duplicate.len() - 16) as u8;
    let mut other = good.clone();
    other[28] = 0xe1;
    for header in [wrong, missing, duplicate, other] {
        assert!(ask(&f, run.port, Some(header), &get_request("/who", NAME, "")).await.is_none());
    }
    // A relay box set up before the unique id was used sends the same secret as the custom TLV.
    assert_eq!(good[28], public::ROUTE_TLV);
    let mut before = good.clone();
    before[28] = public::ROUTE_TLV_BEFORE;
    let mut wrong_before = before.clone();
    *wrong_before.last_mut().unwrap() ^= 1;
    assert!(ask(&f, run.port, Some(wrong_before), &get_request("/who", NAME, "")).await.is_none());
    for header in [before, good] {
        assert!(ask(&f, run.port, Some(header), &get_request("/who", NAME, "")).await.is_some());
    }
    run.stop().await;
}

/// What HAProxy 3.4.10 sent the tunnel for a client at 203.0.113.9:4242 and one at [2001:db8::9]:4242
/// that asked for `NAME`, up to the TLS hello. Its backend line was the one of a relay box set up
/// before the unique id was used: `send-proxy-v2 set-proxy-v2-tlv-fmt(0xE0) <secret>`.
const RECORDED_V4: &[u8] = b"\x0d\x0a\x0d\x0a\x00\x0d\x0a\x51\x55\x49\x54\x0a\x21\x11\x00\x4f\xcb\x00\x71\x09\xc0\x00\x02\x07\
      \x10\x92\x01\xbb\xe0\x00\x40\
      0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const RECORDED_V6: &[u8] = b"\x0d\x0a\x0d\x0a\x00\x0d\x0a\x51\x55\x49\x54\x0a\x21\x21\x00\x67\x20\x01\x0d\xb8\x00\x00\x00\x00\
      \x00\x00\x00\x00\x00\x00\x00\x09\x20\x01\x0d\xb8\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x07\
      \x10\x92\x01\xbb\xe0\x00\x40\
      0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// What HAProxy 2.8.30 sent the tunnel for the same two clients with the backend line of today's
/// `RemotePublicRoute.haproxy_config`: `send-proxy-v2 proxy-v2-options unique-id`. For the IPv6 client
/// the frontend was bound to `:::443`. tests/test_remote_public_route_real_haproxy.py holds the tag and
/// the secret against what a real HAProxy sends.
const RECORDED_UNIQUE_ID_V4: &[u8] = b"\x0d\x0a\x0d\x0a\x00\x0d\x0a\x51\x55\x49\x54\x0a\x21\x11\x00\x4f\xcb\x00\x71\x09\xc0\x00\x02\x07\
      \x10\x92\x01\xbb\x05\x00\x40\
      0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const RECORDED_UNIQUE_ID_V6: &[u8] = b"\x0d\x0a\x0d\x0a\x00\x0d\x0a\x51\x55\x49\x54\x0a\x21\x21\x00\x67\x20\x01\x0d\xb8\x00\x00\x00\x00\
      \x00\x00\x00\x00\x00\x00\x00\x09\x20\x01\x0d\xb8\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x07\
      \x10\x92\x01\xbb\x05\x00\x40\
      0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

async fn assert_handled_with_name_and_client(v4: &[u8], v6: &[u8]) {
    let f = fixture();
    let routed = Router::new().route(
        "/routed",
        get(|ConnectInfo(ClientAddr(client)): ConnectInfo<ClientAddr>, headers: HeaderMap| async move {
            format!("{} for {client}", headers["host"].to_str().unwrap())
        }),
    );
    let run = start(&f, routed, false, None).await;
    for (recorded, client) in [(v4, "203.0.113.9:4242"), (v6, "[2001:db8::9]:4242")] {
        let answer = ask(&f, run.port, Some(recorded.to_vec()), &get_request("/routed", NAME, "")).await;
        let answer = answer.unwrap_or_else(|| panic!("the stream for {client} was refused"));
        assert!(status(&answer).contains("200"), "{answer}");
        assert!(answer.ends_with(&format!("{NAME} for {client}")), "{answer}");
    }
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn recorded_haproxy_streams_reach_the_handler_with_name_and_client() {
    assert_handled_with_name_and_client(RECORDED_UNIQUE_ID_V4, RECORDED_UNIQUE_ID_V6).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn recorded_haproxy_streams_with_the_earlier_tag_reach_the_handler_with_name_and_client() {
    assert_handled_with_name_and_client(RECORDED_V4, RECORDED_V6).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_public_certificate_policy_supplies_hsts() {
    let f = fixture();
    for enabled in [false, true] {
        let inner = Router::new().fallback(|| async { ([("strict-transport-security", "max-age=42; includeSubDomains")], "ok") });
        let run = start(&f, inner, enabled, None).await;
        let reply = ask(&f, run.port, Some(proxy_v2([192, 0, 2, 1], 1)), &get_request("/", NAME, "")).await.unwrap();
        assert_eq!(header_of(&reply, "strict-transport-security"), enabled.then_some("max-age=31536000"));
        run.stop().await;
    }
}

// -- the limits of §8 at their real values, through the route and TLS ---------------------------

type Tls = tokio_rustls::client::TlsStream<TcpStream>;

/// A visitor's open connection from `client`; None when the page refuses it.
async fn visit(f: &Fixture, port: u16, client: [u8; 4], text: &str) -> Option<Tls> {
    let mut tcp = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
    tcp.write_all(&proxy_v2(client, 1)).await.ok()?;
    let name = rustls::pki_types::ServerName::try_from(NAME.to_string()).unwrap();
    let mut tls = connector(f, &[&rustls::version::TLS13]).connect(name, tcp).await.ok()?;
    tls.write_all(text.as_bytes()).await.ok()?;
    Some(tls)
}

/// Whether a request on the open connection is answered.
async fn answered(tls: &mut Tls) -> bool {
    let mut buf = [0u8; 2048];
    matches!(tokio::time::timeout(Duration::from_secs(10), tls.read(&mut buf)).await, Ok(Ok(n)) if n > 0)
}

const KEEP: &str = "GET /who HTTP/1.1\r\nHost: chat.example.org\r\n\r\n";

#[tokio::test(flavor = "multi_thread")]
async fn a_half_sent_request_is_closed_after_fifteen_seconds() {
    let f = fixture();
    let run = start(&f, inner(), true, None).await;
    let mut tls = visit(&f, run.port, [203, 0, 113, 9], "GET /who HTTP/1.1\r\nHost: chat.example.org\r\nX-Slow: a").await.unwrap();
    let mut buf = [0u8; 64];
    let ended = tokio::time::timeout(Duration::from_secs(40), tls.read(&mut buf)).await;
    assert!(matches!(ended, Ok(Ok(0) | Err(_))), "a half-sent request held its connection for 40 seconds");
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_does_not_wait_for_a_visitor_who_holds_a_half_sent_request() {
    let f = fixture();
    let run = start(&f, inner(), true, None).await;
    let _held = visit(&f, run.port, [203, 0, 113, 9], "GET /who HTTP/1.1\r\nHost: chat.example.org\r\n").await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    tokio::time::timeout(Duration::from_secs(12), run.stop()).await.expect("one visitor held the stop");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_twenty_first_connection_of_an_address_is_closed_and_other_addresses_are_served() {
    let f = fixture();
    let run = start(&f, inner(), true, None).await;
    let mut open = Vec::new();
    for n in 0..20 {
        let mut tls = visit(&f, run.port, [203, 0, 113, 9], KEEP).await.unwrap();
        assert!(answered(&mut tls).await, "connection {n}");
        open.push(tls);
    }
    let served = match visit(&f, run.port, [203, 0, 113, 9], KEEP).await {
        Some(mut tls) => answered(&mut tls).await,
        None => false,
    };
    assert!(!served, "the 21st connection was served");
    let mut other = visit(&f, run.port, [198, 51, 100, 7], KEEP).await.unwrap();
    assert!(answered(&mut other).await);
    drop(open);
    run.stop().await;
}
