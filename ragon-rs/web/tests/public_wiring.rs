//! PW3 wiring: `ragon web serve` starts the public listeners only from the node's setting, serves the
//! certificate of the right authority folder, answers the challenge on port 80, serves nothing but 401 on
//! TLS until sign-in exists, and closes at once when the air-gap level turns on. Loopback only; test
//! certificates; no network.

#![cfg(unix)]

use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use ragon_web_server::public_wiring::{self, Running};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const NAME: &str = "chat.example.org";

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

struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("ragon-pw3wire-{}-{}", std::process::id(), rand::random::<u64>()));
        std::fs::create_dir_all(path.join(".config/dreamference")).unwrap();
        let home = Self(path);
        home.accept();
        home
    }
    /// The record of the typed confirmation (what `ragon-admin web public enable` writes).
    fn accept(&self) {
        let path = self.0.join(public_wiring::ACCEPTED);
        std::fs::write(&path, format!("accepted {}\n", public_wiring::NOTICE_DIGEST)).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    fn settings(&self, text: &str) {
        let path = self.0.join(public_wiring::SETTINGS);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    /// A self-signed pair for NAME under the given authority; returns its leaf.
    fn certificate(&self, staging: bool) -> Vec<u8> {
        let folder = public_wiring::name_folder(&self.0, NAME, staging);
        std::fs::create_dir_all(&folder).unwrap();
        let key = rcgen::KeyPair::generate().unwrap();
        let certificate = rcgen::CertificateParams::new(vec![NAME.to_string()]).unwrap().self_signed(&key).unwrap();
        let file = folder.join("serving.pem");
        std::fs::write(&file, format!("{}{}", key.serialize_pem(), certificate.pem())).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        certificate.der().to_vec()
    }
    fn challenge(&self, token: &str, answer: &str) {
        let folder = self.0.join(public_wiring::STORE).join("acme-challenge");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(token), answer).unwrap();
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn loopback() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

async fn start(home: &Home, airgap: Arc<AtomicBool>) -> Result<Option<Running>, String> {
    start_counting(home, airgap, Arc::default()).await
}

/// `start` with a route closer that only counts its calls.
async fn start_counting(home: &Home, airgap: Arc<AtomicBool>, closed: Arc<AtomicUsize>) -> Result<Option<Running>, String> {
    let level = airgap.clone();
    public_wiring::start_with(
        &home.0,
        loopback(),
        loopback(),
        Arc::new(move || level.load(Ordering::SeqCst)),
        Duration::from_millis(50),
        Arc::new(move || {
            closed.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    )
    .await
}

fn proxy_v2() -> Vec<u8> {
    let mut out = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
    out.extend([0x21, 0x11, 0, 12, 203, 0, 113, 7, 10, 0, 0, 1]);
    out.extend(4000u16.to_be_bytes());
    out.extend(443u16.to_be_bytes());
    out
}

/// A TLS request through the route's PROXY header; the served leaf and the whole answer.
async fn tls_get(addr: SocketAddr, path: &str) -> (Vec<u8>, String) {
    let mut tls = tls_handshake(addr, &proxy_v2()).await.unwrap();
    let leaf = tls.get_ref().1.peer_certificates().unwrap()[0].to_vec();
    tls.write_all(format!("GET {path} HTTP/1.1\r\nHost: {NAME}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), tls.read_to_end(&mut answer)).await;
    (leaf, String::from_utf8_lossy(&answer).to_string())
}

async fn tls_handshake(addr: SocketAddr, header: &[u8]) -> std::io::Result<tokio_rustls::client::TlsStream<TcpStream>> {
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAny))
        .with_no_client_auth();
    let mut tcp = TcpStream::connect(addr).await?;
    tcp.write_all(header).await?;
    tokio_rustls::TlsConnector::from(Arc::new(client)).connect(ServerName::try_from(NAME.to_string()).unwrap(), tcp).await
}

async fn plain_get(addr: SocketAddr, path: &str) -> String {
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    tcp.write_all(&proxy_v2()).await.unwrap();
    tcp.write_all(format!("GET {path} HTTP/1.1\r\nHost: anything\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), tcp.read_to_end(&mut answer)).await;
    String::from_utf8_lossy(&answer).to_string()
}

fn enabled(staging: bool) -> String {
    format!("enabled = true\nname = \"{NAME}\"\nstaging = {staging}\n")
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_starts_without_the_setting_or_with_it_off() {
    let home = Home::new();
    assert!(start(&home, Arc::default()).await.unwrap().is_none(), "no file");
    home.certificate(false);
    home.settings(&format!("enabled = false\nname = \"{NAME}\"\n"));
    assert!(start(&home, Arc::default()).await.unwrap().is_none(), "disabled, even with a certificate");
}

#[tokio::test(flavor = "multi_thread")]
async fn no_certificate_or_air_gap_or_a_bad_file_means_no_listener() {
    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(true); // a staging pair does not serve a production setting
    let only = start(&home, Arc::default()).await.unwrap().expect("challenge responder");
    assert!(only.tls_addr.is_none(), "the other authority's folder is not used: no TLS listener");
    only.stop().await;
    home.certificate(false);
    assert!(start(&home, Arc::new(AtomicBool::new(true))).await.unwrap_err().contains("airgapped"));
    home.settings("enabled = true\nname = ");
    assert!(start(&home, Arc::default()).await.is_err(), "an unreadable setting");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_serves_the_certificate_the_challenge_and_nothing_else() {
    let home = Home::new();
    home.settings(&enabled(false));
    let leaf = home.certificate(false);
    home.challenge("tok-1", "tok-1.thumb");
    let running = start(&home, Arc::default()).await.unwrap().expect("started");
    assert!(running.tls_addr.unwrap().ip().is_loopback() && running.http_addr.ip().is_loopback());
    let (served, answer) = tls_get(running.tls_addr.unwrap(), "/").await;
    assert_eq!(served, leaf, "the store's certificate is presented");
    assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
    assert!(answer.to_lowercase().contains("strict-transport-security"), "a production certificate pins HSTS");
    let (_, node) = tls_get(running.tls_addr.unwrap(), "/api/monitor/notices").await;
    assert!(node.starts_with("HTTP/1.1 401"), "none of the LAN server is reachable: {node}");
    let challenge = plain_get(running.http_addr, "/.well-known/acme-challenge/tok-1").await;
    assert!(challenge.starts_with("HTTP/1.1 200") && challenge.ends_with("tok-1.thumb"), "{challenge}");
    let other = plain_get(running.http_addr, "/anything?x=1").await;
    assert!(other.starts_with("HTTP/1.1 301") && other.contains(&format!("https://{NAME}/")), "{other}");
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn staging_serves_the_staging_pair_and_never_pins_hsts() {
    let home = Home::new();
    home.settings(&enabled(true));
    let production = home.certificate(false);
    let staging = home.certificate(true);
    assert_ne!(production, staging);
    let running = start(&home, Arc::default()).await.unwrap().expect("started");
    assert!(running.staging);
    let (served, answer) = tls_get(running.tls_addr.unwrap(), "/").await;
    assert_eq!(served, staging);
    assert!(!answer.to_lowercase().contains("strict-transport-security"), "{answer}");
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_the_air_gap_on_closes_the_page_at_once() {
    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(false);
    let level = Arc::new(AtomicBool::new(false));
    let running = start(&home, level.clone()).await.unwrap().expect("started");
    let (tls, http) = (running.tls_addr.unwrap(), running.http_addr);
    assert!(plain_get(http, "/").await.starts_with("HTTP/1.1 301"));
    level.store(true, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(10), running.closed()).await.expect("closed within the check interval");
    let gone = async {
        for _ in 0..100 {
            if TcpStream::connect(tls).await.is_err() && TcpStream::connect(http).await.is_err() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    };
    assert!(gone.await, "both listeners stopped accepting");
    running.stop().await;
}


// -- PW9: the switch ------------------------------------------------------------------------------

fn setting_text(home: &Home) -> String {
    std::fs::read_to_string(home.0.join(public_wiring::SETTINGS)).unwrap()
}

/// The listeners close first now, so the route's closer is awaited separately.
async fn route_stopped(route: &AtomicUsize) {
    for _ in 0..100 {
        if route.load(Ordering::SeqCst) >= 1 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the route was not stopped");
}

async fn closed_within(running: &Running) {
    tokio::time::timeout(Duration::from_secs(10), running.closed()).await.expect("closed within the check interval");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_listener_does_not_open_without_the_typed_confirmations_record() {
    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(false);
    let route = Arc::new(AtomicUsize::new(0));
    std::fs::remove_file(home.0.join(public_wiring::ACCEPTED)).unwrap();
    let error = start_counting(&home, Arc::default(), route.clone()).await.unwrap_err();
    assert!(error.contains("first-enable notice"), "{error}");
    assert_eq!(route.load(Ordering::SeqCst), 1, "the route is shut with it");
    for bad in ["accepted short\n", "yes\n", &format!("accepted {}\n", "G".repeat(64)), &format!("accepted {}x\n", "ab".repeat(32)), &format!("accepted {}\n", "ab".repeat(32))] {
        let path = home.0.join(public_wiring::ACCEPTED);
        std::fs::write(&path, bad).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(!public_wiring::notice_accepted(&home.0), "{bad:?}");
        assert!(start(&home, Arc::default()).await.is_err());
    }
    let path = home.0.join(public_wiring::ACCEPTED);
    std::fs::write(&path, format!("accepted {}\n", public_wiring::NOTICE_DIGEST)).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
    assert!(!public_wiring::notice_accepted(&home.0), "writable by others");
    std::fs::remove_file(&path).unwrap();
    let elsewhere = home.0.join("elsewhere");
    std::fs::write(&elsewhere, format!("accepted {}\n", public_wiring::NOTICE_DIGEST)).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
    assert!(!public_wiring::notice_accepted(&home.0), "a link is not a record");
    std::fs::remove_file(&path).unwrap();
    home.accept();
    assert!(public_wiring::notice_accepted(&home.0));
    start(&home, Arc::default()).await.unwrap().expect("started with the record").stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn at_airgapped_on_the_setting_is_turned_off_the_route_stopped_and_off_does_not_reopen_it() {
    let home = Home::new();
    home.settings(&enabled(true));
    home.certificate(true);
    let route = Arc::new(AtomicUsize::new(0));
    let level = Arc::new(AtomicBool::new(true));
    assert!(start_counting(&home, level.clone(), route.clone()).await.unwrap_err().contains("stays off"));
    assert_eq!(route.load(Ordering::SeqCst), 1);
    assert_eq!(setting_text(&home), format!("enabled = false\nname = \"{NAME}\"\nstaging = true\n"));
    assert_eq!(std::fs::metadata(home.0.join(public_wiring::SETTINGS)).unwrap().permissions().mode() & 0o777, 0o600);
    level.store(false, Ordering::SeqCst);
    assert!(start(&home, level).await.unwrap().is_none(), "going back to off does not turn the page on");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_level_turning_on_while_serving_closes_everything_for_good() {
    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(false);
    let route = Arc::new(AtomicUsize::new(0));
    let level = Arc::new(AtomicBool::new(false));
    let running = start_counting(&home, level.clone(), route.clone()).await.unwrap().expect("started");
    level.store(true, Ordering::SeqCst);
    closed_within(&running).await;
    route_stopped(&route).await;
    assert!(setting_text(&home).starts_with("enabled = false"), "{}", setting_text(&home));
    running.stop().await;
    level.store(false, Ordering::SeqCst);
    assert!(start(&home, level).await.unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn disable_closes_a_running_page_and_its_route_without_a_restart() {
    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(false);
    let route = Arc::new(AtomicUsize::new(0));
    let running = start_counting(&home, Arc::default(), route.clone()).await.unwrap().expect("started");
    let tls = running.tls_addr.unwrap();
    home.settings(&format!("enabled = false\nname = \"{NAME}\"\nstaging = false\n"));
    closed_within(&running).await;
    route_stopped(&route).await;
    running.stop().await;
    assert!(TcpStream::connect(tls).await.is_err(), "no connection is accepted after disable");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_setting_or_record_that_vanishes_or_cannot_be_trusted_closes_the_page() {
    for case in 0..4 {
        let home = Home::new();
        home.settings(&enabled(false));
        home.certificate(false);
        let running = start(&home, Arc::default()).await.unwrap().expect("started");
        match case {
            0 => std::fs::remove_file(home.0.join(public_wiring::SETTINGS)).unwrap(),
            1 => home.settings("enabled = true\nname = "),
            2 => std::fs::remove_file(home.0.join(public_wiring::ACCEPTED)).unwrap(),
            _ => home.settings(&format!("enabled = true\nname = \"other.example.org\"\n")),
        }
        closed_within(&running).await;
        running.stop().await;
    }
}

#[test]
fn turning_a_setting_off_keeps_the_name_and_removes_a_file_it_cannot_rewrite() {
    let home = Home::new();
    let path = home.0.join(public_wiring::SETTINGS);
    home.settings(&enabled(true));
    public_wiring::turn_setting_off(&path).unwrap();
    assert_eq!(setting_text(&home), format!("enabled = false\nname = \"{NAME}\"\nstaging = true\n"));
    home.settings("not toml [");
    public_wiring::turn_setting_off(&path).unwrap();
    assert!(!path.exists(), "off does not depend on parsing the file");
    home.settings("enabled = true\nname = \"a\\\"b\"\n");
    public_wiring::turn_setting_off(&path).unwrap();
    assert!(!path.exists(), "a name that is not a host name is not written back");
    assert!(public_wiring::turn_setting_off(&path).is_err(), "nothing to turn off");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_well_formed_stale_digest_is_not_a_confirmation() {
    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(false);
    let path = home.0.join(public_wiring::ACCEPTED);
    std::fs::write(&path, format!("accepted {}\n", "0".repeat(64))).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(!public_wiring::notice_accepted(&home.0), "changed risk terms ask again");
    assert!(start(&home, Arc::default()).await.unwrap_err().contains("first-enable notice"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_node_answers_the_challenge_with_no_certificate_and_serves_no_tls() {
    let home = Home::new();
    home.settings(&enabled(false));
    home.challenge("tok", "tok.thumb");
    let running = start(&home, Arc::default()).await.unwrap().expect("the responder runs before the first certificate");
    assert!(running.tls_addr.is_none(), "nothing to present, so no TLS listener");
    let answer = plain_get(running.http_addr, &format!("/.well-known/acme-challenge/tok")).await;
    assert!(answer.contains("200") && answer.contains("tok.thumb"), "{answer}");
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_route_closer_cannot_keep_the_listener_serving() {
    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(false);
    let level = Arc::new(AtomicBool::new(false));
    let seen = level.clone();
    let running = public_wiring::start_bounded(
        &home.0,
        loopback(),
        loopback(),
        Arc::new(move || seen.load(Ordering::SeqCst)),
        Duration::from_millis(50),
        Arc::new(|| {
            std::thread::sleep(Duration::from_secs(4));
            Ok(())
        }),
        Duration::from_millis(300),
    )
    .await
    .unwrap()
    .expect("started");
    let tls = running.tls_addr.unwrap();
    level.store(true, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(2), running.closed()).await.expect("the listener is told to close without waiting for the route");
    // Both listeners refuse while the injected closer is still blocked (it sleeps 4 s), before any explicit stop.
    let http = running.http_addr;
    let mut refused = false;
    for _ in 0..40 {
        if TcpStream::connect(tls).await.is_err() && TcpStream::connect(http).await.is_err() {
            refused = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(refused, "both listeners refuse connections while the route closer is still blocked");
    running.stop().await;
    assert!(TcpStream::connect(tls).await.is_err(), "no connection after the level turned on");
}

#[test]
fn closing_the_unit_disables_its_boot_activation_and_surfaces_failures() {
    use std::cell::RefCell;
    let calls = RefCell::new(Vec::new());
    let ok = public_wiring::close_unit_with(&|args| {
        calls.borrow_mut().push(args.join(" "));
        Ok(true)
    });
    assert!(ok.is_ok());
    assert_eq!(*calls.borrow(), vec!["disable ragon-public-tunnel.service", "stop ragon-public-tunnel.service"]);
    let failed = public_wiring::close_unit_with(&|args| if args[0] == "stop" { Ok(false) } else { Err("manager stalled".to_string()) });
    let error = failed.unwrap_err();
    assert!(error.contains("manager stalled") && error.contains("stop"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn managed_listener_checks_the_configured_route_secret_before_tls() {
    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(false);
    let path = home.0.join(public_wiring::STORE).join("route-secret");
    let secret = vec![b'x'; 497];
    std::fs::write(&path, &secret).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let running = start(&home, Arc::default()).await.unwrap().unwrap();
    let addr = running.tls_addr.unwrap();
    assert!(tls_handshake(addr, &proxy_v2()).await.is_err());
    let mut header = proxy_v2();
    header[14..16].copy_from_slice(&512u16.to_be_bytes());
    header.push(0xe0);
    header.extend(497u16.to_be_bytes());
    header.extend(secret);
    assert!(tls_handshake(addr, &header).await.is_ok());
    *header.last_mut().unwrap() ^= 1;
    assert!(tls_handshake(addr, &header).await.is_err());
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unusable_route_secret_prevents_even_challenge_only_startup() {
    let home = Home::new();
    home.settings(&enabled(false));
    let dir = home.0.join(public_wiring::STORE);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("route-secret");
    for raw in [vec![b'x'; 498], [vec![b' '; 512], vec![b'x']].concat(), Vec::new()] {
        std::fs::write(&path, raw).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(start(&home, Arc::default()).await.is_err());
    }
}
