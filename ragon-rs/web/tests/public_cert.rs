//! PW3: the public listener's certificate (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §5): reload
//! without dropping a connection, an expired certificate that keeps serving, a bad file that is
//! ignored, and the port-80 responder. Loopback only; test certificates; no network.

#![cfg(unix)]

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::routing::get;
use ragon_web_server::public::{self, PublicConfig, PublicListener};
use ragon_web_server::public_cert::{self, CertStore, Level, PlainListener, Reload};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TAG: &[u8] = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const NAME: &str = "chat.example.org";

struct Pair {
    pem: String,
    leaf: Vec<u8>,
}

fn pair(expired: bool) -> Pair {
    let key = rcgen::KeyPair::generate().unwrap();
    let mut params = rcgen::CertificateParams::new(vec![NAME.to_string()]).unwrap();
    if expired {
        params.not_before = rcgen::date_time_ymd(2001, 1, 1);
        params.not_after = rcgen::date_time_ymd(2002, 1, 1);
    }
    let certificate = params.self_signed(&key).unwrap();
    Pair { pem: format!("{}{}", key.serialize_pem(), certificate.pem()), leaf: certificate.der().to_vec() }
}

fn write_private(path: &Path, text: &str) {
    let temporary = path.with_extension("new");
    std::fs::write(&temporary, text).unwrap();
    std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::rename(&temporary, path).unwrap();
}

fn folder() -> (tempdir::Dir, PathBuf) {
    let dir = tempdir::Dir::new();
    let file = dir.path().join(public_cert::SERVING);
    (dir, file)
}

/// A scratch folder removed on drop (no extra crate).
mod tempdir {
    use std::path::{Path, PathBuf};
    pub struct Dir(PathBuf);
    impl Dir {
        pub fn new() -> Self {
            let path = std::env::temp_dir().join(format!("ragon-pw3-{}-{}", std::process::id(), rand::random::<u64>()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        pub fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

// -- the store --------------------------------------------------------------------------------

#[test]
fn the_store_does_not_open_without_a_usable_pair() {
    let (dir, file) = folder();
    assert!(CertStore::open(&file).is_err(), "absent");
    std::fs::write(&file, "not a pem").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(CertStore::open(&file).is_err(), "garbage");
    write_private(&file, &pair(false).pem.replace("PRIVATE KEY", "PRIVATE KEZ"));
    assert!(CertStore::open(&file).is_err(), "no key");
    let one = pair(false);
    let other = pair(false);
    let key_only = &one.pem[..one.pem.find("-----BEGIN CERTIFICATE").unwrap()];
    let cert_only = &other.pem[other.pem.find("-----BEGIN CERTIFICATE").unwrap()..];
    write_private(&file, &format!("{key_only}{cert_only}"));
    assert!(CertStore::open(&file).is_err(), "a key that is not the certificate's");
    write_private(&file, cert_only);
    assert!(CertStore::open(&file).is_err(), "no key at all");
    write_private(&file, key_only);
    assert!(CertStore::open(&file).is_err(), "no certificate");
    drop(dir);
}

#[test]
fn a_file_open_to_others_or_a_symlink_is_refused() {
    let (dir, file) = folder();
    write_private(&file, &pair(false).pem);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
    assert!(CertStore::open(&file).is_err());
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(CertStore::open(&file).is_ok());
    let real = dir.path().join("real.pem");
    std::fs::rename(&file, &real).unwrap();
    symlink(&real, &file).unwrap();
    assert!(CertStore::open(&file).is_err());
}

#[test]
fn an_expired_certificate_is_loaded_and_served() {
    let (_dir, file) = folder();
    let expired = pair(true);
    write_private(&file, &expired.pem);
    let store = CertStore::open(&file).expect("expiry is never a reason to stop serving");
    assert_eq!(store.leaf(), expired.leaf);
}

#[test]
fn a_reload_swaps_a_good_pair_and_ignores_a_bad_one() {
    let (_dir, file) = folder();
    let first = pair(false);
    write_private(&file, &first.pem);
    let store = CertStore::open(&file).unwrap();
    assert_eq!(store.reload(), Reload::Unchanged);

    write_private(&file, "garbage that is not a pem");
    assert!(matches!(store.reload(), Reload::Kept(_)));
    assert_eq!(store.leaf(), first.leaf, "the previous pair stays");

    // A key and certificate from two renewals (a torn write) are not a pair: ignored.
    let (one, other) = (pair(false), pair(false));
    let torn = format!("{}{}", &one.pem[..one.pem.find("-----BEGIN CERTIFICATE").unwrap()], &other.pem[other.pem.find("-----BEGIN CERTIFICATE").unwrap()..]);
    write_private(&file, &torn);
    assert!(matches!(store.reload(), Reload::Kept(_)));
    assert_eq!(store.leaf(), first.leaf);

    let second = pair(false);
    write_private(&file, &second.pem);
    assert_eq!(store.reload(), Reload::Replaced);
    assert_eq!(store.leaf(), second.leaf);

    std::fs::remove_file(&file).unwrap();
    assert!(matches!(store.reload(), Reload::Kept(_)));
    assert_eq!(store.leaf(), second.leaf, "a removed file leaves the pair in use");
}

// -- TLS: a renewal drops no connection -------------------------------------------------------

#[derive(Debug)]
struct AcceptAny;

impl ServerCertVerifier for AcceptAny {
    fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &rustls::DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &rustls::DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms.supported_schemes()
    }
}

fn proxy_v2(port: u16) -> Vec<u8> {
    let mut out = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
    out.extend([0x21, 0x11, 0, 79]);
    out.extend([203, 0, 113, 7]);
    out.extend([10, 0, 0, 1]);
    out.extend(port.to_be_bytes());
    out.extend(443u16.to_be_bytes());
    out.extend([public::ROUTE_TLV, 0, TAG.len() as u8]);
    out.extend(TAG);
    out
}

async fn open(port: u16) -> (tokio_rustls::client::TlsStream<TcpStream>, Vec<u8>) {
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAny))
        .with_no_client_auth();
    let mut tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    tcp.write_all(&proxy_v2(4000)).await.unwrap();
    let tls = tokio_rustls::TlsConnector::from(Arc::new(client)).connect(ServerName::try_from(NAME.to_string()).unwrap(), tcp).await.unwrap();
    let leaf = tls.get_ref().1.peer_certificates().unwrap()[0].to_vec();
    (tls, leaf)
}

async fn fetch(tls: &mut tokio_rustls::client::TlsStream<TcpStream>, close: bool) -> String {
    let connection = if close { "close" } else { "keep-alive" };
    tls.write_all(format!("GET /ok HTTP/1.1\r\nHost: {NAME}\r\nConnection: {connection}\r\n\r\n").as_bytes()).await.unwrap();
    let mut seen = Vec::new();
    let mut buffer = [0u8; 512];
    while !String::from_utf8_lossy(&seen).contains("fine") {
        let n = tokio::time::timeout(Duration::from_secs(10), tls.read(&mut buffer)).await.unwrap().unwrap();
        assert!(n > 0, "the connection was dropped");
        seen.extend_from_slice(&buffer[..n]);
    }
    String::from_utf8_lossy(&seen).to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_renewal_drops_no_open_connection_and_new_ones_see_the_new_certificate() {
    let (_dir, file) = folder();
    let first = pair(false);
    write_private(&file, &first.pem);
    let store = CertStore::open(&file).unwrap();
    let config = public_cert::reloadable_tls_config(store.clone()).unwrap();
    let tcp = public::bind_loopback("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = tcp.local_addr().unwrap().port();
    let listener = PublicListener::new(tcp, config, TAG.to_vec()).unwrap();
    let app = public::public_router(PublicConfig::new(NAME, true).unwrap(), Router::new().route("/ok", get(|| async { "fine" })));
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(public::serve_public(listener, app, Default::default(), async move {
        let _ = stopped.await;
    }));

    let (mut held, seen) = open(port).await;
    assert_eq!(seen, first.leaf);
    assert!(fetch(&mut held, false).await.contains("200"));

    let second = pair(false);
    write_private(&file, &second.pem);
    assert_eq!(store.reload(), Reload::Replaced);

    // The connection opened before the swap carries on; a new one gets the new certificate.
    assert!(fetch(&mut held, false).await.contains("200"));
    let (mut fresh, seen) = open(port).await;
    assert_eq!(seen, second.leaf);
    assert!(fetch(&mut fresh, true).await.contains("200"));

    // The expired certificate keeps serving (owner answer Q110).
    let expired = pair(true);
    write_private(&file, &expired.pem);
    assert_eq!(store.reload(), Reload::Replaced);
    let (mut old, seen) = open(port).await;
    assert_eq!(seen, expired.leaf);
    assert!(fetch(&mut old, true).await.contains("200"));

    let _ = stop.send(());
    server.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_watch_task_picks_up_a_new_file() {
    let (_dir, file) = folder();
    write_private(&file, &pair(false).pem);
    let store = CertStore::open(&file).unwrap();
    let watcher = store.watch(Duration::from_millis(20));
    let next = pair(false);
    write_private(&file, &next.pem);
    for _ in 0..200 {
        if store.leaf() == next.leaf {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    watcher.abort();
    assert_eq!(store.leaf(), next.leaf);
}

// -- port 80 ----------------------------------------------------------------------------------

struct Port80 {
    port: u16,
    folder: tempdir::Dir,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

async fn port80(sources: Option<Arc<dyn Fn(std::net::IpAddr) -> bool + Send + Sync>>) -> Port80 {
    let folder = tempdir::Dir::new();
    let tcp = public::bind_loopback("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = tcp.local_addr().unwrap().port();
    let listener = match sources {
        Some(s) => PlainListener::with_sources(tcp, TAG.to_vec(), s).unwrap(),
        None => PlainListener::new(tcp, TAG.to_vec()).unwrap(),
    };
    let router = public_cert::challenge_router(NAME, folder.path().to_path_buf());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(public_cert::serve_plain(listener, router, Default::default(), async move {
        let _ = stopped.await;
    }));
    Port80 { port, folder, stop: Some(stop), task }
}

impl Port80 {
    async fn stop(mut self) {
        let _ = self.stop.take().unwrap().send(());
        self.task.await.unwrap().unwrap();
    }

    async fn ask(&self, header: bool, request: &str) -> Option<String> {
        let work = async {
            let mut tcp = TcpStream::connect(("127.0.0.1", self.port)).await.ok()?;
            if header {
                tcp.write_all(&proxy_v2(5000)).await.ok()?;
            }
            tcp.write_all(request.as_bytes()).await.ok()?;
            let mut answer = Vec::new();
            let _ = tcp.read_to_end(&mut answer).await;
            (!answer.is_empty()).then(|| String::from_utf8_lossy(&answer).to_string())
        };
        tokio::time::timeout(Duration::from_secs(10), work).await.ok().flatten()
    }
}

fn request(method: &str, path: &str, host: &str) -> String {
    format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
}

fn status(answer: &str) -> &str {
    answer.lines().next().unwrap_or_default()
}

fn header_of<'a>(answer: &'a str, name: &str) -> Option<&'a str> {
    answer.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim()))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_challenge_is_answered_from_the_folder_and_nothing_else_is() {
    let run = port80(None).await;
    let token = "tok-en_0123456789abcdefghij";
    let body = format!("{token}.abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQ");
    std::fs::write(run.folder.path().join(token), &body).unwrap();

    let path = format!("/.well-known/acme-challenge/{token}");
    let answer = run.ask(true, &request("GET", &path, NAME)).await.unwrap();
    assert!(status(&answer).contains("200"), "{answer}");
    assert!(answer.ends_with(&body), "{answer}");
    assert_eq!(header_of(&answer, "content-type"), Some("text/plain"));
    assert_eq!(header_of(&answer, "cache-control"), Some("no-store"));
    // The CA's validation server may use any Host: the answer does not depend on it.
    assert!(status(&run.ask(true, &request("GET", &path, "other.example.net")).await.unwrap()).contains("200"));
    let head = run.ask(true, &request("HEAD", &path, NAME)).await.unwrap();
    assert!(status(&head).contains("200") && !head.contains(&body), "{head}");

    // Not found, a bad token, a path out of the folder, a directory, a symlink, a long answer.
    for missing in ["/.well-known/acme-challenge/nope", "/.well-known/acme-challenge/", "/.well-known/acme-challenge/a.b", "/.well-known/acme-challenge/..%2Fx", "/.well-known/acme-challenge/a/b"] {
        let answer = run.ask(true, &request("GET", missing, NAME)).await.unwrap();
        assert!(status(&answer).contains("404"), "{missing}: {answer}");
    }
    std::fs::create_dir(run.folder.path().join("adir")).unwrap();
    std::fs::write(run.folder.path().join("big"), "x".repeat(5000)).unwrap();
    symlink("/etc/hostname", run.folder.path().join("link")).unwrap();
    for refused in ["adir", "big", "link"] {
        let answer = run.ask(true, &request("GET", &format!("/.well-known/acme-challenge/{refused}"), NAME)).await.unwrap();
        assert!(status(&answer).contains("404"), "{refused}: {answer}");
    }
    // A path that climbs out of the challenge folder to a file beside it is not a token.
    let secret = format!("ragon-pw3-secret-{}", std::process::id());
    let outside = run.folder.path().parent().unwrap().join(&secret);
    std::fs::write(&outside, "short secret").unwrap();
    for climb in [format!("../{secret}"), format!("%2e%2e/{secret}"), format!("..%2f{secret}"), format!("./{secret}")] {
        let answer = run.ask(true, &request("GET", &format!("/.well-known/acme-challenge/{climb}"), NAME)).await.unwrap();
        assert!(!answer.contains("short secret"), "{climb}: {answer}");
        assert!(status(&answer).contains("404"), "{climb}: {answer}");
    }
    std::fs::remove_file(&outside).unwrap();
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn everything_else_redirects_to_the_configured_name_never_to_host() {
    let run = port80(None).await;
    for (path, host) in [("/", NAME), ("/anything?x=1", "evil.example.net"), ("/%0d%0aSet-Cookie:x", NAME), ("//evil.example.net/", "evil.example.net"), ("/.well-known/other", NAME)] {
        let answer = run.ask(true, &request("GET", path, host)).await.unwrap();
        assert!(status(&answer).contains("301"), "{path}: {answer}");
        assert_eq!(header_of(&answer, "location"), Some("https://chat.example.org/"), "{path}");
        assert!(!answer.to_ascii_lowercase().contains("set-cookie"), "{answer}");
    }
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_get_and_head_are_answered() {
    let run = port80(None).await;
    for method in ["POST", "PUT", "DELETE", "PATCH", "OPTIONS"] {
        let answer = run.ask(true, &format!("{method} / HTTP/1.1\r\nHost: {NAME}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")).await.unwrap();
        assert!(status(&answer).contains("405"), "{method}: {answer}");
        assert!(answer.contains("GET, HEAD"));
    }
    run.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_without_the_proxy_header_or_from_elsewhere_gets_no_answer() {
    let run = port80(None).await;
    assert!(run.ask(false, &request("GET", "/", NAME)).await.is_none());
    run.stop().await;
    let foreign = port80(Some(Arc::new(|_| false))).await;
    assert!(foreign.ask(true, &request("GET", "/", NAME)).await.is_none());
    foreign.stop().await;
}

#[test]
fn the_listener_binds_loopback_only() {
    assert!(public::bind_loopback("0.0.0.0:0".parse().unwrap()).is_err());
}

// -- the expiry banner ------------------------------------------------------------------------

#[test]
fn the_banner_follows_the_state_the_python_client_writes() {
    let dir = tempdir::Dir::new();
    let golden = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("vectors/public-web-cert/state.json")).unwrap();
    std::fs::write(dir.path().join(public_cert::STATE), golden).unwrap();
    // Golden: not_after 8776000, renewal failed.
    assert_eq!(public_cert::banner(dir.path(), NAME, 100), None);
    let warning = public_cert::banner(dir.path(), NAME, 8_776_000 - 14 * public_cert::DAY).unwrap();
    assert_eq!(warning.level, Level::Warning);
    let expired = public_cert::banner(dir.path(), NAME, 8_776_000).unwrap();
    assert_eq!(expired.level, Level::Expired);
    assert!(expired.text.contains("expired"));
    assert_eq!(public_cert::banner(dir.path(), NAME, 99_999_999).unwrap().level, Level::Expired);
    std::fs::write(dir.path().join(public_cert::STATE), "{not json").unwrap();
    assert_eq!(public_cert::banner(dir.path(), NAME, 99_999_999), None);
}
