//! PW3 wiring: `ragon web serve` starts the public listeners only from the node's setting, serves the
//! certificate of the right authority folder, answers the challenge on port 80, serves the front it is
//! given on TLS (the deny front: 401 everywhere; the startup front: the sign-in and nothing else before
//! it), and closes at once when the air-gap level turns on. Loopback only; test certificates; no
//! network. The startup front over the real accounts service in a real browser: `public_browser.rs`.

#![cfg(unix)]

use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use ragon_web_server::public_wiring::{self, Front, Running};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TAG: &[u8] = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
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
        std::fs::create_dir(&path).unwrap();
        std::fs::create_dir_all(path.join(".config/dreamference")).unwrap();
        let dir = path.join(".config/dreamference/remote/public");
        std::fs::create_dir_all(&dir).unwrap();
        let key = dir.join("route-secret");
        std::fs::write(&key, TAG).unwrap();
        std::fs::set_permissions(key, std::fs::Permissions::from_mode(0o600)).unwrap();
        Self(path)
    }
    fn settings(&self, text: &str) {
        let path = self.0.join(public_wiring::SETTINGS);
        std::fs::write(&path, text).unwrap();
        let permit = path.with_extension("resume");
        std::fs::write(&permit, b"1").unwrap();
        std::fs::set_permissions(permit, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    /// A self-signed pair for NAME under the given authority; returns its leaf.
    fn certificate(&self, staging: bool) -> Vec<u8> {
        self.certificate_for(NAME, staging)
    }

    fn certificate_for(&self, name: &str, staging: bool) -> Vec<u8> {
        let folder = public_wiring::name_folder(&self.0, name, staging);
        std::fs::create_dir_all(&folder).unwrap();
        let key = rcgen::KeyPair::generate().unwrap();
        let certificate = rcgen::CertificateParams::new(vec![name.to_string()]).unwrap().self_signed(&key).unwrap();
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
    let level = airgap.clone();
    public_wiring::start_on(&home.0, Front::deny(), loopback(), loopback(), Arc::new(move || level.load(Ordering::SeqCst)), Duration::from_millis(50), Duration::from_millis(25)).await.map_err(|error| error.to_string())
}

fn proxy_v2() -> Vec<u8> { proxy_v2_with(TAG) }

fn proxy_v2_with(tag: &[u8]) -> Vec<u8> {
    let mut out = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
    out.extend([0x21, 0x11, 0, 79, 203, 0, 113, 7, 10, 0, 0, 1]);
    out.extend(4000u16.to_be_bytes());
    out.extend(443u16.to_be_bytes());
    out.extend([ragon_web_server::public::ROUTE_TLV, 0, tag.len() as u8]);
    out.extend(tag);
    out
}

/// A TLS request through the route's PROXY header; the served leaf and the whole answer.
async fn tls_get(addr: SocketAddr, path: &str) -> (Vec<u8>, String) {
    tls_for(addr, path, NAME).await
}

async fn tls_for(addr: SocketAddr, path: &str, host: &str) -> (Vec<u8>, String) {
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAny))
        .with_no_client_auth();
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    tcp.write_all(&proxy_v2()).await.unwrap();
    let mut tls = tokio_rustls::TlsConnector::from(Arc::new(client)).connect(ServerName::try_from(host.to_string()).unwrap(), tcp).await.unwrap();
    let leaf = tls.get_ref().1.peer_certificates().unwrap()[0].to_vec();
    tls.write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), tls.read_to_end(&mut answer)).await;
    (leaf, String::from_utf8_lossy(&answer).to_string())
}

async fn plain_get(addr: SocketAddr, path: &str) -> String { plain_for(addr, path, NAME).await }

async fn plain_for(addr: SocketAddr, path: &str, host: &str) -> String {
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    tcp.write_all(&proxy_v2()).await.unwrap();
    tcp.write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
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
async fn tls_waits_for_a_certificate_and_all_listeners_obey_the_air_gap_and_settings() {
    let home = Home::new();
    home.settings(&enabled(false));
    let waiting = start(&home, Arc::default()).await.unwrap().unwrap();
    assert!(waiting.tls_addr().is_none());
    assert!(plain_get(waiting.http_addr, "/").await.starts_with("HTTP/1.1 404"));
    waiting.stop().await.unwrap();
    home.certificate(true); // a staging pair does not serve a production setting
    let waiting = start(&home, Arc::default()).await.unwrap().unwrap();
    assert!(waiting.tls_addr().is_none(), "the other authority's folder is not used");
    waiting.stop().await.unwrap();
    home.certificate(false);
    assert!(start(&home, Arc::new(AtomicBool::new(true))).await.unwrap_err().contains("airgapped"));
    home.settings("enabled = true\nname = ");
    assert!(start(&home, Arc::default()).await.is_err(), "an unreadable setting");
}

/// Tracker #4866. The test runs itself again to read what the page writes to stderr.
#[tokio::test(flavor = "multi_thread")]
async fn a_tls_port_lost_after_the_start_leaves_http_up_and_is_said_once() {
    const AGAIN: &str = "RAGON_TEST_LATE_TLS_PORT";
    if std::env::var_os(AGAIN).is_none() {
        let ran = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_tls_port_lost_after_the_start_leaves_http_up_and_is_said_once", "--nocapture"])
            .env(AGAIN, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&ran.stderr);
        assert!(ran.status.success(), "{said}");
        assert_eq!(said.matches("is already in use. Stop the program that holds it").count(), 1, "{said}");
        return;
    }
    let home = Home::new();
    home.settings(&enabled(false));
    let stranger = std::net::TcpListener::bind(loopback()).unwrap();
    let tls = stranger.local_addr().unwrap();
    let tick = Duration::from_millis(25);
    let running = public_wiring::start_on(&home.0, Front::deny(), tls, loopback(), Arc::new(|| false), tick, tick).await.unwrap().unwrap();
    assert!(plain_get(running.http_addr, "/").await.starts_with("HTTP/1.1 404"));
    let leaf = home.certificate(false);
    let record = home.0.join(public_wiring::STORE).join("names.json");
    std::fs::write(&record, format!(r#"{{"own":"{NAME}","project":null}}"#)).unwrap();
    std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o600)).unwrap();
    tokio::time::sleep(tick * 20).await;
    assert!(running.tls_addr().is_none());
    assert!(plain_get(running.http_addr, "/").await.starts_with("HTTP/1.1 301"), "HTTP goes on");
    drop(stranger);
    for _ in 0..200 {
        if running.tls_addr().is_some() {
            break;
        }
        tokio::time::sleep(tick).await;
    }
    assert_eq!(running.tls_addr(), Some(tls));
    assert_eq!(tls_get(tls, "/").await.0, leaf);
    running.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_serves_the_certificate_the_challenge_and_nothing_else() {
    let home = Home::new();
    home.settings(&enabled(false));
    let leaf = home.certificate(false);
    home.challenge("tok-1", "tok-1.thumb");
    let running = start(&home, Arc::default()).await.unwrap().expect("started");
    assert!(running.tls_addr().unwrap().ip().is_loopback() && running.http_addr.ip().is_loopback());
    let (served, answer) = tls_get(running.tls_addr().unwrap(), "/").await;
    assert_eq!(served, leaf, "the store's certificate is presented");
    assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
    assert!(answer.to_lowercase().contains("strict-transport-security"), "a production certificate pins HSTS");
    let (_, node) = tls_get(running.tls_addr().unwrap(), "/api/monitor/notices").await;
    assert!(node.starts_with("HTTP/1.1 401"), "none of the LAN server is reachable: {node}");
    let challenge = plain_get(running.http_addr, "/.well-known/acme-challenge/tok-1").await;
    assert!(challenge.starts_with("HTTP/1.1 200") && challenge.ends_with("tok-1.thumb"), "{challenge}");
    let other = plain_get(running.http_addr, "/anything?x=1").await;
    assert!(other.starts_with("HTTP/1.1 301") && other.contains(&format!("https://{NAME}/")), "{other}");
    let by_airgap = running.airgap_closed();
    running.stop().await.unwrap();
    assert!(!by_airgap.await, "a stop that was asked for leaves the route to its owner");
}

#[tokio::test(flavor = "multi_thread")]
async fn both_ports_close_while_the_machine_is_paired_or_waits_for_its_primary() {
    use ragon_web_server::server::{Config, Server};

    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(false);
    home.challenge("tok-1", "tok-1.thumb");
    let server = Server::new(Config::for_test(&home.0, home.0.join(".ragon"), 3100)).unwrap();
    server.primary.follow(&home.0);
    let front = Front::deny().while_primary(server);
    let running = public_wiring::start_on(&home.0, front, loopback(), loopback(), Arc::new(|| false), Duration::from_millis(50), Duration::from_millis(25))
        .await
        .unwrap()
        .expect("started");
    let role = home.0.join(".config/dreamference/node-advertise.json");
    let challenge = "/.well-known/acme-challenge/tok-1";
    let closed = [
        (r#"{"unpaired": true}"#, "not paired"),
        (r#"{"primary": "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"}"#, "not served here"),
    ];
    for (settings, line) in closed {
        std::fs::write(&role, settings).unwrap();
        for path in ["/", "/anything?x=1", challenge] {
            for answer in [plain_get(running.http_addr, path).await, tls_get(running.tls_addr().unwrap(), path).await.1] {
                assert!(answer.starts_with("HTTP/1.1 503") && answer.contains(line), "{settings} {path}: {answer}");
                assert!(!answer.contains("7c1e0c7a") && !answer.to_lowercase().contains("location:"), "{settings} {path}: {answer}");
            }
        }
        // A primary again, or out of the cluster: both ports answer as before, without a restart.
        for open in [r#"{"auth": "primary"}"#, r#"{"advertise": true}"#] {
            std::fs::write(&role, open).unwrap();
            assert!(plain_get(running.http_addr, challenge).await.ends_with("tok-1.thumb"), "{open}");
            assert!(plain_get(running.http_addr, "/").await.starts_with("HTTP/1.1 301"), "{open}");
            assert!(tls_get(running.tls_addr().unwrap(), "/").await.1.starts_with("HTTP/1.1 401"), "{open}");
        }
    }
    running.stop().await.unwrap();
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
    let (served, answer) = tls_get(running.tls_addr().unwrap(), "/").await;
    assert_eq!(served, staging);
    assert!(!answer.to_lowercase().contains("strict-transport-security"), "{answer}");
    running.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_the_air_gap_on_closes_the_page_at_once() {
    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(false);
    let level = Arc::new(AtomicBool::new(false));
    let running = start(&home, level.clone()).await.unwrap().expect("started");
    let (tls, http) = (running.tls_addr().unwrap(), running.http_addr);
    let closed = running.closed_flag();
    assert!(plain_get(http, "/").await.starts_with("HTTP/1.1 301"));
    assert!(!*closed.borrow(), "the Admin notice stands while the page is on");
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
    assert!(*closed.borrow(), "and is gone with it");
    running.stop().await.unwrap();
}


fn settings_text(home: &Home) -> String {
    std::fs::read_to_string(home.0.join(public_wiring::SETTINGS)).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_air_gap_at_start_records_the_page_as_off_so_a_later_restart_does_not_reopen_it() {
    let home = Home::new();
    home.settings(&enabled(true));
    home.certificate(true);
    assert!(start(&home, Arc::new(AtomicBool::new(true))).await.unwrap_err().contains("airgapped"));
    assert_eq!(settings_text(&home), format!("enabled = false\nname = \"{NAME}\"\nstaging = true\n"));
    assert_eq!(std::fs::metadata(home.0.join(public_wiring::SETTINGS)).unwrap().permissions().mode() & 0o777, 0o600);
    // The level is off again; without an explicit enable the page stays closed.
    assert!(start(&home, Arc::default()).await.unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_air_gap_that_closes_a_running_page_records_it_as_off_across_a_restart() {
    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(false);
    let level = Arc::new(AtomicBool::new(false));
    let running = start(&home, level.clone()).await.unwrap().expect("started");
    level.store(true, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(10), running.closed()).await.expect("closed");
    running.stop().await.unwrap();
    assert_eq!(settings_text(&home), format!("enabled = false\nname = \"{NAME}\"\nstaging = false\n"));
    level.store(false, Ordering::SeqCst);
    assert!(start(&home, level.clone()).await.unwrap().is_none(), "the restart after the level returned to off stays closed");
    home.settings(&enabled(false)); // an explicit `enable` writes the setting again
    let again = start(&home, level).await.unwrap().expect("explicit enable reopens");
    again.stop().await.unwrap();
}

#[test]
fn an_unreadable_air_gap_file_counts_as_on_for_the_public_gate() {
    use ragon_web_server::server::airgap_on_strict;
    let dir = std::env::temp_dir().join(format!("ragon-pw3gate-{}-{}", std::process::id(), rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let missing = dir.join("none.toml");
    let off = dir.join("off.toml");
    std::fs::write(&off, "ragon_airgapped = \"off\"\n").unwrap();
    let unreadable = dir.join("is-a-directory.toml");
    std::fs::create_dir(&unreadable).unwrap();
    assert!(!airgap_on_strict(None, &[missing.clone()]), "a missing file is not an error");
    assert!(!airgap_on_strict(None, &[off.clone(), missing]));
    assert!(airgap_on_strict(None, &[unreadable.clone()]), "exists and cannot be read: on");
    assert!(airgap_on_strict(None, &[off.clone(), unreadable]), "unreadable after a readable off: still on");
    assert!(airgap_on_strict(Some("on"), &[off]));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_config_file_that_becomes_unreadable_closes_a_running_page_and_blocks_start() {
    use ragon_web_server::server::airgap_on_strict;
    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(false);
    let config = home.0.join("config.toml");
    std::fs::write(&config, "ragon_airgapped = \"off\"\n").unwrap();
    let gate = {
        let config = config.clone();
        Arc::new(move || airgap_on_strict(None, std::slice::from_ref(&config)))
    };
    let running = public_wiring::start_on(&home.0, Front::deny(), loopback(), loopback(), gate.clone(), Duration::from_millis(50), Duration::from_millis(25)).await.unwrap().expect("started");
    // The file turns unreadable while the page runs (here: replaced by a directory).
    std::fs::remove_file(&config).unwrap();
    std::fs::create_dir(&config).unwrap();
    tokio::time::timeout(Duration::from_secs(10), running.closed()).await.expect("an unreadable level closes the running page");
    running.stop().await.unwrap();
    home.settings(&enabled(false));
    assert!(public_wiring::start_on(&home.0, Front::deny(), loopback(), loopback(), gate, Duration::from_millis(50), Duration::from_millis(25)).await.is_err(), "and does not start");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_off_record_is_surfaced_retried_and_never_reopens_the_page_silently() {
    // SAFETY: geteuid has no preconditions. A root user ignores directory modes, so the failure cannot be made.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(false);
    let folder = home.0.join(".config/dreamference");
    let airgap = Arc::new(AtomicBool::new(false));
    let running = start(&home, airgap.clone()).await.unwrap().expect("started");
    let by_airgap = running.airgap_closed();
    // Storage fails (neither the rewrite nor the removal can happen), then the air gap turns on.
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
    airgap.store(true, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(10), running.closed()).await.expect("the page closes at once, whatever storage does");
    assert!(by_airgap.await, "the caller learns why, to close the route too");
    let reason = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(reason) = running.unrecorded_off() {
                return reason;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the failure is surfaced to the service");
    assert!(!reason.is_empty());
    assert!(settings_text(&home).contains("enabled = true"), "still recorded as on while storage is down");
    // Storage recovers: the retry makes the off record durable without a restart.
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while running.unrecorded_off().is_some() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the retry records it");
    assert_eq!(settings_text(&home), format!("enabled = false\nname = \"{NAME}\"\nstaging = false\n"));
    assert_eq!(running.stop().await, Ok(()));
    airgap.store(false, Ordering::SeqCst);
    assert_eq!(public_wiring::read_settings(&home.0.join(public_wiring::SETTINGS)), Ok(None), "a restart stays off");
}

#[tokio::test]
async fn a_shutdown_before_the_off_record_is_durable_fails_closed() {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(false);
    let folder = home.0.join(".config/dreamference");
    let airgap = Arc::new(AtomicBool::new(false));
    let running = start(&home, airgap.clone()).await.unwrap().expect("started");
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
    airgap.store(true, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(10), async {
        while running.unrecorded_off().is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("surfaced");
    // The process is asked to exit while storage is still down: the retry is not dropped silently.
    let result = running.stop_within(Duration::from_millis(300)).await;
    assert!(result.is_err(), "an unrecorded off record must make the shutdown report failure");
    assert!(settings_text(&home).contains("enabled = true"));
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    // Storage recovers only after shutdown, and the level is already off at restart.
    airgap.store(false, Ordering::SeqCst);
    assert!(matches!(start(&home, airgap.clone()).await, Err(_) | Ok(None)),
            "stale enabled settings must not reopen either listener");
    home.settings(&enabled(false)); // explicitly enable again
    start(&home, airgap).await.unwrap().expect("fresh enable reopens").stop().await.unwrap();
}

#[tokio::test]
async fn only_a_clean_shutdown_returns_the_start_permission() {
    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(false);
    let permit = home.0.join(public_wiring::SETTINGS).with_extension("resume");
    let running = start(&home, Arc::default()).await.unwrap().unwrap();
    assert!(start(&home, Arc::default()).await.is_err(), "only one service can own the permission");
    assert_eq!(std::fs::read(&permit).unwrap(), b"");
    running.stop().await.unwrap();
    assert_eq!(std::fs::read(&permit).unwrap(), b"1");
    start(&home, Arc::default()).await.unwrap().unwrap().stop().await.unwrap();
    std::fs::remove_file(permit).unwrap();
    assert!(start(&home, Arc::default()).await.is_err(), "old settings alone cannot grant a start");
}

#[tokio::test]
async fn an_air_gap_at_start_disables_the_setting_even_if_the_permission_is_inaccessible() {
    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(false);
    let permit = home.0.join(public_wiring::SETTINGS).with_extension("resume");
    let held = std::fs::File::open(&permit).unwrap();
    held.try_lock().unwrap();
    assert!(start(&home, Arc::new(AtomicBool::new(true))).await.is_err());
    drop(held);
    assert!(start(&home, Arc::default()).await.unwrap().is_none());
}

#[tokio::test]
async fn an_unusable_route_credential_prevents_both_public_binds() {
    let home = Home::new();
    home.settings(&enabled(true));
    home.certificate(true);
    let path = home.0.join(".config/dreamference/remote/public/route-secret");
    for credential in [Vec::new(), vec![b'a'; 66]] {
        std::fs::write(&path, credential).unwrap();
        assert!(start(&home, Arc::new(AtomicBool::new(false))).await.is_err());
        assert_eq!(std::fs::read(home.0.join(public_wiring::SETTINGS).with_extension("resume")).unwrap(), b"1");
    }
}

/// Whether the port-80 side answers a connection that carries `tag`.
async fn answers(addr: SocketAddr, tag: &[u8]) -> bool {
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    tcp.write_all(&proxy_v2_with(tag)).await.unwrap();
    // The page closes a connection it does not trust, so the later steps may fail.
    let _ = tcp.write_all(format!("GET / HTTP/1.1\r\nHost: {NAME}\r\nConnection: close\r\n\r\n").as_bytes()).await;
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), tcp.read_to_end(&mut answer)).await;
    !answer.is_empty()
}

/// Whether the TLS side completes a handshake on a connection that carries `tag`.
async fn tls_answers(addr: SocketAddr, tag: &[u8]) -> bool {
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAny))
        .with_no_client_auth();
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    tcp.write_all(&proxy_v2_with(tag)).await.unwrap();
    tokio_rustls::TlsConnector::from(Arc::new(client)).connect(ServerName::try_from(NAME.to_string()).unwrap(), tcp).await.is_ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn setting_the_route_up_again_needs_no_restart_and_an_unusable_credential_is_not_taken() {
    let home = Home::new();
    home.settings(&enabled(true));
    home.certificate(true);
    let path = home.0.join(".config/dreamference/remote/public/route-secret");
    let running = start(&home, Arc::default()).await.unwrap().unwrap();
    let (tls, http) = (running.tls_addr().unwrap(), running.http_addr);
    let renewed = [b'9'; 64];
    assert!(answers(http, TAG).await && tls_answers(tls, TAG).await);
    assert!(!answers(http, &renewed).await && !tls_answers(tls, &renewed).await);

    for unusable in [&b""[..], &[b'A'; 64], &[b'a'; 66]] {
        std::fs::write(&path, unusable).unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(answers(http, TAG).await && tls_answers(tls, TAG).await);
        assert!(!answers(http, unusable).await && !tls_answers(tls, unusable).await);
    }

    std::fs::write(&path, [&renewed[..], b"\n"].concat()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !answers(http, &renewed).await || !tls_answers(tls, &renewed).await {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the running page never took the renewed credential");
    assert!(!answers(http, TAG).await && !tls_answers(tls, TAG).await, "the old credential still opens the page");
    running.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn running_page_presents_the_renewed_leaf_without_restarting() {
    let home = Home::new();
    home.settings(&enabled(true));
    let before = home.certificate(true);
    let running = start(&home, Arc::default()).await.unwrap().unwrap();
    assert_eq!(tls_get(running.tls_addr().unwrap(), "/").await.0, before);
    let renewed = home.certificate(true);
    assert_ne!(before, renewed);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let (served, _) = tls_get(running.tls_addr().unwrap(), "/").await;
            if served == renewed { break; }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }).await.expect("running listener never switched to the renewed certificate");
    running.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_registry_serves_only_the_live_issuers_exact_challenge_then_activates_tls() {
    let home = Home::new();
    home.settings(&enabled(false));
    let root = home.0.join(public_wiring::STORE);
    std::fs::create_dir_all(root.join("acme-challenge")).unwrap();
    std::fs::create_dir(root.join("acme-pending")).unwrap();
    let record = root.join("names.json");
    let path = "/.well-known/acme-challenge/tok-test";
    let token = root.join("acme-challenge/tok-test");
    std::fs::write(&token, "tok-test.thumb").unwrap();
    std::fs::set_permissions(token, std::fs::Permissions::from_mode(0o600)).unwrap();
    let running = start(&home, Arc::default()).await.unwrap().unwrap();
    assert!(running.tls_addr().is_none());
    let marker = std::fs::OpenOptions::new().write(true).create_new(true).open(root.join("acme-pending").join(NAME)).unwrap();
    marker.set_permissions(std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(plain_get(running.http_addr, path).await.starts_with("HTTP/1.1 404"));
    marker.lock().unwrap();
    assert!(plain_get(running.http_addr, path).await.ends_with("tok-test.thumb"));
    assert!(plain_get(running.http_addr, "/").await.starts_with("HTTP/1.1 404"));
    assert!(plain_for(running.http_addr, path, "unknown.example").await.starts_with("HTTP/1.1 404"));
    drop(marker);
    assert!(plain_get(running.http_addr, path).await.starts_with("HTTP/1.1 404"));
    let leaf = home.certificate(false);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(running.tls_addr().is_none(), "installation alone does not publish an unrecorded name");
    std::fs::write(&record, format!(r#"{{"own":"{NAME}","project":null}}"#)).unwrap();
    std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o600)).unwrap();
    let addr = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(addr) = running.tls_addr() { break addr; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    assert_eq!(tls_get(addr, "/").await.0, leaf);
    assert!(plain_get(running.http_addr, "/").await.starts_with("HTTP/1.1 301"));
    running.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn both_recorded_domains_are_served_with_distinct_certificates() {
    let home = Home::new();
    home.settings(&enabled(false));
    let other = "second.example";
    let primary = home.certificate(false);
    let secondary = home.certificate_for(other, false);
    let record = home.0.join(public_wiring::STORE).join("names.json");
    std::fs::write(&record, format!(r#"{{"own":"{other}","project":"{NAME}"}}"#)).unwrap();
    std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o600)).unwrap();
    let running = start(&home, Arc::default()).await.unwrap().unwrap();
    let addr = running.tls_addr().unwrap();
    for (name, leaf) in [(NAME, primary), (other, secondary)] {
        let (actual, answer) = tls_for(addr, "/", name).await;
        assert_eq!(actual, leaf);
        assert!(answer.starts_with("HTTP/1.1 401"));
        assert!(plain_for(running.http_addr, "/", name).await.contains(&format!("https://{name}/")));
    }
    running.stop().await.unwrap();
}


/// One account behind the startup front's sign-in, for the wiring test (the real accounts service
/// is driven by `public_browser.rs`).
struct OneAccount;
const GOOD: &str = "a-long-enough-password";

impl ragon_web_server::public_signin::Accounts for OneAccount {
    fn standing(&self, account: &str) -> Option<ragon_web_server::public_signin::Standing> {
        (account == "ann").then_some(ragon_web_server::public_signin::Standing { barred: false, epoch: 0 })
    }
    fn grant<'a>(&'a self, _: std::net::IpAddr, account: &'a str, password: &'a str) -> futures::future::BoxFuture<'a, ragon_web_server::public_signin::Grant> {
        use ragon_web_server::public_signin::{Grant, Granted};
        Box::pin(async move {
            if account == "ann" && password == GOOD {
                let tokens = ragon_web_server::public_session::Tokens { access: "access-token-1".into(), refresh: "refresh-token-1".into() };
                Grant::Granted(Granted { tokens, role: "user".into(), must_change: false })
            } else {
                Grant::Denied
            }
        })
    }
    fn dummy_grant<'a>(&'a self, _: &'a str) -> futures::future::BoxFuture<'a, ()> {
        Box::pin(async {})
    }
    fn change_password<'a>(&'a self, _: std::net::IpAddr, _: &'a str, _: &'a str, _: &'a str) -> futures::future::BoxFuture<'a, ragon_web_server::public_signin::PasswordChange> {
        Box::pin(async { ragon_web_server::public_signin::PasswordChange { changed: false, leftover: None } })
    }
    fn revoke<'a>(&'a self, _: ragon_web_server::public_session::Tokens) -> futures::future::BoxFuture<'a, bool> {
        Box::pin(async { true })
    }
    fn check<'a>(&'a self, _: &'a ragon_web_server::public_session::Tokens) -> futures::future::BoxFuture<'a, ragon_web_server::public_signin::Upstream> {
        Box::pin(async { ragon_web_server::public_signin::Upstream::Alive })
    }
}

/// One raw request over TLS through the route's PROXY header; the whole answer.
async fn tls_raw(addr: SocketAddr, request: String) -> String {
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAny))
        .with_no_client_auth();
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    tcp.write_all(&proxy_v2()).await.unwrap();
    let mut tls = tokio_rustls::TlsConnector::from(Arc::new(client)).connect(ServerName::try_from(NAME.to_string()).unwrap(), tcp).await.unwrap();
    tls.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), tls.read_to_end(&mut answer)).await;
    String::from_utf8_lossy(&answer).to_string()
}

fn get_with(path: &str, cookie: Option<&str>) -> String {
    let cookie = cookie.map(|c| format!("Cookie: {c}\r\n")).unwrap_or_default();
    format!("GET {path} HTTP/1.1\r\nHost: {NAME}\r\n{cookie}Connection: close\r\n\r\n")
}

fn post_with(path: &str, cookie: Option<&str>, extra: &str, body: &str) -> String {
    let cookie = cookie.map(|c| format!("Cookie: {c}\r\n")).unwrap_or_default();
    format!(
        "POST {path} HTTP/1.1\r\nHost: {NAME}\r\nOrigin: https://{NAME}\r\n{cookie}{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn body_of(answer: &str) -> &str {
    answer.split_once("\r\n\r\n").map_or("", |(_, body)| body)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_startup_front_serves_the_sign_in_and_reaches_the_app_only_through_a_session() {
    use axum::routing::get;
    let home = Home::new();
    home.settings(&enabled(true));
    home.certificate(true);
    let service = ragon_web_server::public_front::service(Arc::new(OneAccount), Default::default()).unwrap();
    let app = axum::Router::new().route("/", get(|| async { "the app" })).route("/api/notes", get(|| async { "the notes" }));
    let level = Arc::new(AtomicBool::new(false));
    let gate = level.clone();
    let running = public_wiring::start_on(&home.0, Front::signin(service, app), loopback(), loopback(), Arc::new(move || gate.load(Ordering::SeqCst)), Duration::from_millis(50), Duration::from_millis(25))
        .await
        .unwrap()
        .expect("started");
    let tls = running.tls_addr().unwrap();

    // Before sign-in: the page and its two files are open, the address sends a person there, and
    // everything else answers 401 with no body.
    let page = tls_raw(tls, get_with("/auth/signin", None)).await;
    assert!(page.starts_with("HTTP/1.1 200") && page.contains("id=\"signin\""), "{page}");
    assert!(!body_of(&page).contains(NAME), "the page names nothing of the node");
    for open in ["/auth/signin.js", "/auth/signin.css"] {
        assert!(tls_raw(tls, get_with(open, None)).await.starts_with("HTTP/1.1 200"), "{open}");
    }
    let root = tls_raw(tls, get_with("/", None)).await;
    assert!(root.starts_with("HTTP/1.1 303") && root.to_lowercase().contains("location: /auth/signin"), "{root}");
    for closed in ["/api/notes", "/auth/csrf", "/auth/signout", "/auth/sessions", "/healthz", "/index.html", "/api/monitor/notices"] {
        let answer = tls_raw(tls, get_with(closed, None)).await;
        assert!(answer.starts_with("HTTP/1.1 401") && body_of(&answer).is_empty(), "{closed}: {answer}");
    }

    // A wrong password fails; the right one gives a session cookie and nothing else.
    let wrong = tls_raw(tls, post_with("/auth/login", None, "", &format!(r#"{{"username":"ann","password":"{GOOD}-not"}}"#))).await;
    assert!(wrong.starts_with("HTTP/1.1 401") && !wrong.to_lowercase().contains("set-cookie"), "{wrong}");
    let signed = tls_raw(tls, post_with("/auth/login", None, "", &format!(r#"{{"username":"ann","password":"{GOOD}"}}"#))).await;
    assert!(signed.starts_with("HTTP/1.1 200"), "{signed}");
    let cookie = signed
        .lines()
        .find_map(|line| line.to_ascii_lowercase().starts_with("set-cookie:").then(|| line[11..].trim().split(';').next().unwrap().to_string()))
        .expect("a session cookie");
    assert!(cookie.starts_with("__Host-ragon_session="), "{cookie}");
    assert!(!signed.contains("access-token-1") && !signed.contains("refresh-token-1"), "the tokens stay on the node");

    // The session reaches the app.
    let app = tls_raw(tls, get_with("/", Some(&cookie))).await;
    assert!(app.starts_with("HTTP/1.1 200") && body_of(&app).ends_with("the app"), "{app}");
    assert!(body_of(&tls_raw(tls, get_with("/api/notes", Some(&cookie))).await).ends_with("the notes"));

    // Sign-out ends it: the address sends to the sign-in page again and the app answers 401.
    let csrf = tls_raw(tls, get_with("/auth/csrf", Some(&cookie))).await;
    let token = serde_json::from_str::<serde_json::Value>(body_of(&csrf).trim()).unwrap()["csrf"].as_str().unwrap().to_string();
    let refused = tls_raw(tls, post_with("/auth/logout", Some(&cookie), "", "")).await;
    assert!(refused.starts_with("HTTP/1.1 403"), "sign-out needs the session's token: {refused}");
    let out = tls_raw(tls, post_with("/auth/logout", Some(&cookie), &format!("x-ragon-csrf: {token}\r\n"), "")).await;
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    assert!(tls_raw(tls, get_with("/", Some(&cookie))).await.starts_with("HTTP/1.1 303"));
    assert!(tls_raw(tls, get_with("/api/notes", Some(&cookie))).await.starts_with("HTTP/1.1 401"));
    running.stop().await.unwrap();

    // The access log names the address that the route's PROXY header gave, not the tunnel's.
    let mut rows = Vec::new();
    for file in std::fs::read_dir(home.0.join(ragon_web_server::public_log::FOLDER)).unwrap() {
        let text = std::fs::read_to_string(file.unwrap().path()).unwrap();
        rows.extend(text.lines().map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()));
    }
    let signed: Vec<_> = rows.iter().filter(|row| row["route"] == "/auth/login" && row["status"] == 200).collect();
    assert_eq!(signed.len(), 1, "{rows:?}");
    assert_eq!((&signed[0]["account"], &signed[0]["address"]), (&serde_json::json!("ann"), &serde_json::json!("203.0.113.7")));
}

trait Stream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Stream for S {}

/// A connection that sends no request, past the TLS handshake on the TLS port. None: closed before that.
async fn silent(addr: SocketAddr, tls: bool) -> Option<Box<dyn Stream>> {
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    tcp.write_all(&proxy_v2()).await.ok()?;
    if !tls {
        return Some(Box::new(tcp));
    }
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAny))
        .with_no_client_auth();
    let tls = tokio_rustls::TlsConnector::from(Arc::new(client)).connect(ServerName::try_from(NAME).unwrap(), tcp).await.ok()?;
    Some(Box::new(tls))
}

/// Whether the next silent connection is closed within two seconds.
async fn closed_soon(addr: SocketAddr, tls: bool) -> bool {
    let Some(mut stream) = silent(addr, tls).await else { return true };
    tokio::time::timeout(Duration::from_secs(2), stream.read(&mut [0u8; 1])).await.is_ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_running_listeners_use_the_limits_of_the_setting() {
    let home = Home::new();
    home.certificate(false);
    for (limits, closed) in [("", false), ("[limits]\nconns_per_addr = 2\n", true), ("[limits]\nunauth_conns_total = 2\n", true)] {
        home.settings(&format!("{}{limits}", enabled(false)));
        let running = start(&home, Arc::default()).await.unwrap().expect("started");
        for (addr, tls) in [(running.http_addr, false), (running.tls_addr().unwrap(), true)] {
            let _held = [silent(addr, tls).await.expect("the first"), silent(addr, tls).await.expect("the second")];
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(closed_soon(addr, tls).await, closed, "{limits:?}, TLS {tls}");
        }
        running.stop().await.unwrap();
    }
    home.settings(&format!("{}[limits]\nheader_secs = 1\n", enabled(false)));
    let running = start(&home, Arc::default()).await.unwrap().expect("started");
    for (addr, tls) in [(running.http_addr, false), (running.tls_addr().unwrap(), true)] {
        assert!(closed_soon(addr, tls).await, "a silent visitor is closed after the second that was set, TLS {tls}");
    }
    running.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_startup_sign_in_uses_the_limits_of_the_setting() {
    use ragon_web_server::server::{Config, Server};
    let home = Home::new();
    home.certificate(false);
    for (limits, second) in [("", false), ("[limits]\nsignin_per_addr_per_min = 1\n", true)] {
        home.settings(&format!("{}{limits}", enabled(false)));
        // Nothing listens on the accounts address: a sign-in fails, and only the rate answers 429.
        let config = Config { accounts_addr: "127.0.0.1:1".into(), ..Config::for_test(&home.0, home.0.join(".ragon"), 3100) };
        let front = ragon_web_server::public_front::front(Server::new(config).unwrap(), &home.0).unwrap();
        let running = public_wiring::start_on(&home.0, front, loopback(), loopback(), Arc::new(|| false), Duration::from_millis(50), Duration::from_millis(25))
            .await
            .unwrap()
            .expect("started");
        let mut limited = Vec::new();
        for _ in 0..2 {
            let answer = tls_raw(running.tls_addr().unwrap(), post_with("/auth/login", None, "", &format!(r#"{{"username":"ann","password":"{GOOD}"}}"#))).await;
            assert!(answer.starts_with("HTTP/1.1 "), "{answer}");
            limited.push(answer.starts_with("HTTP/1.1 429"));
        }
        assert_eq!(limited, [false, second], "{limits:?}");
        running.stop().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_setting_that_would_not_be_used_keeps_the_page_closed_and_says_which() {
    let home = Home::new();
    home.certificate(false);
    for (text, named) in [
        ("[limits]\nconns_per_addr = 0\n", "conns_per_addr"),
        ("[limits]\nconns_per_addr = -1\n", "limits"),
        ("[limits]\nconns_per_addr = \"20\"\n", "limits"),
        ("[limits]\nconnections = 20\n", "connections"),
        ("[limits]\npair_failures = 30\n", "pair_failures"),
        ("conns_per_addr = 20\n", "conns_per_addr"),
    ] {
        home.settings(&format!("{}{text}", enabled(false)));
        match start(&home, Arc::default()).await {
            Err(reason) => assert!(reason.contains(named), "{text:?}: {reason}"),
            Ok(_) => panic!("{text:?} was accepted"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_the_page_off_keeps_the_limits_that_were_set() {
    let home = Home::new();
    home.certificate(false);
    home.settings(&format!("{}[limits]\nws_per_account = 3\nconns_per_addr = 7\n", enabled(false)));
    assert!(start(&home, Arc::new(AtomicBool::new(true))).await.unwrap_err().contains("airgapped"));
    let off = settings_text(&home);
    assert!(off.starts_with("enabled = false\n"), "{off}");
    let kept: toml::Table = toml::from_str(&off).unwrap();
    let set: toml::Table = toml::from_str("ws_per_account = 3\nconns_per_addr = 7\n").unwrap();
    assert_eq!(kept["limits"], toml::Value::Table(set), "{off}");
}

/// The primary of [`OneAccount`], noting which refresh tokens it revoked.
#[derive(Default)]
struct Revoked {
    seen: Arc<std::sync::Mutex<Vec<String>>>,
    /// While set, a revoke fails; how many did is counted.
    down: Arc<AtomicBool>,
    failed: Arc<AtomicUsize>,
    /// While set, a sign-in waits for the primary; how many wait is counted.
    slow: Arc<AtomicBool>,
    waiting: Arc<AtomicUsize>,
}

impl ragon_web_server::public_signin::Accounts for Revoked {
    fn standing(&self, account: &str) -> Option<ragon_web_server::public_signin::Standing> {
        ragon_web_server::public_signin::Accounts::standing(&OneAccount, account)
    }
    fn grant<'a>(&'a self, addr: std::net::IpAddr, account: &'a str, password: &'a str) -> futures::future::BoxFuture<'a, ragon_web_server::public_signin::Grant> {
        Box::pin(async move {
            self.waiting.fetch_add(1, Ordering::SeqCst);
            while self.slow.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            ragon_web_server::public_signin::Accounts::grant(&OneAccount, addr, account, password).await
        })
    }
    fn dummy_grant<'a>(&'a self, _: &'a str) -> futures::future::BoxFuture<'a, ()> {
        Box::pin(async {})
    }
    fn change_password<'a>(&'a self, _: std::net::IpAddr, _: &'a str, _: &'a str, _: &'a str) -> futures::future::BoxFuture<'a, ragon_web_server::public_signin::PasswordChange> {
        Box::pin(async { ragon_web_server::public_signin::PasswordChange { changed: false, leftover: None } })
    }
    fn revoke<'a>(&'a self, tokens: ragon_web_server::public_session::Tokens) -> futures::future::BoxFuture<'a, bool> {
        let up = !self.down.load(Ordering::SeqCst);
        if up {
            self.seen.lock().unwrap().push(tokens.refresh);
        } else {
            self.failed.fetch_add(1, Ordering::SeqCst);
        }
        Box::pin(async move { up })
    }
    fn check<'a>(&'a self, _: &'a ragon_web_server::public_session::Tokens) -> futures::future::BoxFuture<'a, ragon_web_server::public_signin::Upstream> {
        Box::pin(async { ragon_web_server::public_signin::Upstream::Alive })
    }
}

async fn until_revoked(seen: &std::sync::Mutex<Vec<String>>, token: &str) {
    for _ in 0..200 {
        if seen.lock().unwrap().iter().any(|revoked| revoked == token) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("{token} was not revoked: {:?}", seen.lock().unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_whose_page_is_off_revokes_what_the_server_before_it_left() {
    let home = Home::new();
    let store = home.0.join(".config/dreamference/web-public");
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(store.join("revocations.json"), r#"{"refresh":["left-behind"]}"#).unwrap();
    let seen = Arc::default();
    let service = ragon_web_server::public_front::service(Arc::new(Revoked { seen: Arc::clone(&seen), ..Default::default() }), Default::default()).unwrap();
    service.keep_in(&store).unwrap();
    let running = public_wiring::start_on(&home.0, Front::signin(service, axum::Router::new()), loopback(), loopback(), Arc::new(|| false), Duration::from_millis(50), Duration::from_millis(25))
        .await
        .unwrap();
    assert!(running.is_none(), "the page is off");
    until_revoked(&seen, "left-behind").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_the_air_gap_on_revokes_the_token_of_every_internet_session() {
    let home = Home::new();
    home.settings(&enabled(true));
    home.certificate(true);
    let seen = Arc::default();
    let service = ragon_web_server::public_front::service(Arc::new(Revoked { seen: Arc::clone(&seen), ..Default::default() }), Default::default()).unwrap();
    service.keep_in(&home.0.join(".config/dreamference/web-public")).unwrap();
    let level = Arc::new(AtomicBool::new(false));
    let gate = level.clone();
    let running = public_wiring::start_on(&home.0, Front::signin(service, axum::Router::new()), loopback(), loopback(), Arc::new(move || gate.load(Ordering::SeqCst)), Duration::from_millis(50), Duration::from_millis(25))
        .await
        .unwrap()
        .expect("started");
    let signed = tls_raw(running.tls_addr().unwrap(), post_with("/auth/login", None, "", &format!(r#"{{"username":"ann","password":"{GOOD}"}}"#))).await;
    assert!(signed.starts_with("HTTP/1.1 200"), "{signed}");
    assert!(seen.lock().unwrap().is_empty());
    level.store(true, Ordering::SeqCst);
    until_revoked(&seen, "refresh-token-1").await;
    running.stop().await.unwrap();
}

/// A sign-in service over `accounts` whose clock the test moves, keeping its journal in `home`.
fn service_at(home: &Home, accounts: Revoked, secs: &Arc<AtomicU64>) -> Arc<ragon_web_server::public_signin::Service> {
    let clock = secs.clone();
    let service = ragon_web_server::public_signin::Service::new(
        Arc::new(accounts),
        Default::default(),
        Default::default(),
        Default::default(),
        Arc::new(move || clock.load(Ordering::SeqCst)),
        Arc::new(ragon_web_server::public_signin::SystemTiming::new()),
    )
    .unwrap();
    service.keep_in(&home.0.join(".config/dreamference/web-public")).unwrap();
    service
}

async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..400 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("not within ten seconds: {what}");
}

fn journal(home: &Home) -> String {
    std::fs::read_to_string(home.0.join(".config/dreamference/web-public/revocations.json")).unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn airgap_retries_revocation_after_primary_recovers() {
    let home = Home::new();
    home.settings(&enabled(true));
    home.certificate(true);
    let accounts = Revoked::default();
    let (seen, down, failed) = (accounts.seen.clone(), accounts.down.clone(), accounts.failed.clone());
    let secs = Arc::new(AtomicU64::new(1_000_000));
    let service = service_at(&home, accounts, &secs);
    let level = Arc::new(AtomicBool::new(false));
    let gate = level.clone();
    let running = public_wiring::start_on(&home.0, Front::signin(service, axum::Router::new()), loopback(), loopback(), Arc::new(move || gate.load(Ordering::SeqCst)), Duration::from_millis(50), Duration::from_millis(25))
        .await
        .unwrap()
        .expect("started");
    let signed = tls_raw(running.tls_addr().unwrap(), post_with("/auth/login", None, "", &format!(r#"{{"username":"ann","password":"{GOOD}"}}"#))).await;
    assert!(signed.starts_with("HTTP/1.1 200"), "{signed}");
    down.store(true, Ordering::SeqCst);
    level.store(true, Ordering::SeqCst);
    until("the first revoke fails", || failed.load(Ordering::SeqCst) == 1).await;
    assert!(journal(&home).contains("refresh-token-1"), "still owed");
    // Still unreachable at the next try, then back: the same server revokes the token.
    secs.fetch_add(31, Ordering::SeqCst);
    until("the second revoke fails", || failed.load(Ordering::SeqCst) == 2).await;
    down.store(false, Ordering::SeqCst);
    secs.fetch_add(31, Ordering::SeqCst);
    until_revoked(&seen, "refresh-token-1").await;
    until("the journal lets the token go", || !journal(&home).contains("refresh-token-1")).await;
    running.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_under_way_when_the_air_gap_turns_on_leaves_no_session() {
    let home = Home::new();
    home.settings(&enabled(true));
    home.certificate(true);
    let accounts = Revoked::default();
    let (seen, slow, waiting) = (accounts.seen.clone(), accounts.slow.clone(), accounts.waiting.clone());
    let service = service_at(&home, accounts, &Arc::new(AtomicU64::new(1_000_000)));
    let level = Arc::new(AtomicBool::new(false));
    let gate = level.clone();
    let running = public_wiring::start_on(&home.0, Front::signin(service.clone(), axum::Router::new()), loopback(), loopback(), Arc::new(move || gate.load(Ordering::SeqCst)), Duration::from_millis(50), Duration::from_millis(25))
        .await
        .unwrap()
        .expect("started");
    slow.store(true, Ordering::SeqCst);
    let signing = tokio::spawn(tls_raw(running.tls_addr().unwrap(), post_with("/auth/login", None, "", &format!(r#"{{"username":"ann","password":"{GOOD}"}}"#))));
    until("the sign-in waits for the primary", || waiting.load(Ordering::SeqCst) == 1).await;
    level.store(true, Ordering::SeqCst);
    running.closed().await;
    // The sessions there were have been ended by now; this one comes after.
    tokio::time::sleep(Duration::from_millis(200)).await;
    slow.store(false, Ordering::SeqCst);
    until_revoked(&seen, "refresh-token-1").await;
    until("no session is left", || service.sessions().is_empty()).await;
    let _ = signing.await;
    running.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_taken_tls_port_leaves_the_page_and_its_sessions() {
    let home = Home::new();
    home.settings(&enabled(true));
    let accounts = Revoked::default();
    let seen = accounts.seen.clone();
    let service = service_at(&home, accounts, &Arc::new(AtomicU64::new(1_000_000)));
    // The TLS port is somebody else's: the page stays up and tries again when its certificate comes.
    let taken = std::net::TcpListener::bind(loopback()).unwrap();
    let running = public_wiring::start_on(&home.0, Front::signin(service.clone(), axum::Router::new()), taken.local_addr().unwrap(), loopback(), Arc::new(|| false), Duration::from_millis(50), Duration::from_millis(25))
        .await
        .unwrap()
        .expect("started");
    service.signin("203.0.113.7".parse().unwrap(), "ann", GOOD).await;
    assert_eq!(service.sessions().len(), 1);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(seen.lock().unwrap().is_empty(), "the page is up: the session stands");
    home.certificate(true);
    let record = home.0.join(public_wiring::STORE).join("names.json");
    std::fs::write(&record, format!(r#"{{"own":"{NAME}","project":null}}"#)).unwrap();
    std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(tokio::time::timeout(Duration::from_millis(500), running.closed()).await.is_err(), "the page stays up");
    assert_eq!(service.sessions().len(), 1);
    assert!(seen.lock().unwrap().is_empty(), "the session stands");
    running.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_does_not_wait_for_a_primary_that_is_away() {
    let home = Home::new();
    home.settings(&enabled(true));
    home.certificate(true);
    let accounts = Revoked::default();
    let (down, failed) = (accounts.down.clone(), accounts.failed.clone());
    let service = service_at(&home, accounts, &Arc::new(AtomicU64::new(1_000_000)));
    let level = Arc::new(AtomicBool::new(false));
    let gate = level.clone();
    let running = public_wiring::start_on(&home.0, Front::signin(service.clone(), axum::Router::new()), loopback(), loopback(), Arc::new(move || gate.load(Ordering::SeqCst)), Duration::from_millis(50), Duration::from_millis(25))
        .await
        .unwrap()
        .expect("started");
    service.signin("203.0.113.7".parse().unwrap(), "ann", GOOD).await;
    down.store(true, Ordering::SeqCst);
    level.store(true, Ordering::SeqCst);
    until("the revoke fails", || failed.load(Ordering::SeqCst) == 1).await;
    tokio::time::timeout(Duration::from_secs(15), running.stop()).await.expect("stops").unwrap();
    assert!(journal(&home).contains("refresh-token-1"), "left for the next server");
}

/// An access log file dated `days` ago, as the page writes it: named by the day's number since 1970.
fn logged(home: &Home, days: u64) -> PathBuf {
    let folder = home.0.join(ragon_web_server::public_log::FOLDER);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    let today = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() / 86_400;
    let path = folder.join(format!("access-{}.jsonl", today - days));
    std::fs::write(&path, "{}\n").unwrap();
    path
}

#[tokio::test(flavor = "multi_thread")]
async fn the_access_log_expires_without_a_request() {
    let home = Home::new();
    home.certificate(false);
    // Off, on and idle, and closed by the air gap.
    for (setting, airgap) in [(None, false), (Some(enabled(false)), false), (Some(enabled(false)), true)] {
        if let Some(text) = &setting {
            home.settings(text);
        }
        let case = format!("page {}, air gap {airgap}", setting.is_some());
        let (aged, kept) = (logged(&home, 31), logged(&home, 28));
        let level = Arc::new(AtomicBool::new(false));
        let running = start(&home, level.clone()).await.unwrap();
        assert_eq!(running.is_some(), setting.is_some());
        until(&format!("the old file goes at the start: {case}"), || !aged.exists()).await;
        if let (Some(running), true) = (&running, airgap) {
            level.store(true, Ordering::SeqCst);
            running.closed().await;
        }
        // One that comes of age while the server runs.
        let aged = logged(&home, 31);
        until(&format!("the old file goes later: {case}"), || !aged.exists()).await;
        assert!(kept.exists(), "within its 30 days: {case}");
        if let Some(running) = running {
            running.stop().await.unwrap();
        }
    }
}

/// What the stand-in of one of the node's loopback services saw: the head and the body.
type Calls = Arc<std::sync::Mutex<Vec<(String, String)>>>;

/// A stand-in service on loopback: `answer` gets each request's head and body.
async fn service_on(answer: fn(&str, &str) -> (u16, String)) -> (String, Calls) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (addr, calls) = (listener.local_addr().unwrap().to_string(), Calls::default());
    let log = calls.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            let log = log.clone();
            tokio::spawn(async move {
                let (mut raw, mut chunk) = (Vec::new(), [0u8; 4096]);
                let (head, body) = loop {
                    let n = stream.read(&mut chunk).await.unwrap_or(0);
                    raw.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&raw).to_string();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length = head.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()));
                        if body.len() >= length.unwrap_or(0) {
                            break (head.to_string(), body.to_string());
                        }
                    }
                    if n == 0 {
                        return;
                    }
                };
                log.lock().unwrap().push((head.clone(), body.clone()));
                let (status, body) = answer(&head, &body);
                let reply = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = stream.write_all(reply.as_bytes()).await;
            });
        }
    });
    (addr, calls)
}

/// Whether a request carries `name: value`; the name of a header has no case.
fn has_header(head: &str, name: &str, value: &str) -> bool {
    head.lines().filter_map(|line| line.split_once(':')).any(|(n, v)| n.eq_ignore_ascii_case(name) && v.trim() == value)
}

/// The accounts service as the page's sign-in and its Apps need it: the one account `ann`.
fn accounts_answer(head: &str, _body: &str) -> (u16, String) {
    let ok = |body: &str| (200, body.to_string());
    match head.lines().next().unwrap_or_default().split(' ').take(2).collect::<Vec<_>>()[..] {
        ["POST", "/oauth/token"] => ok(r#"{"access_token":"ann-access","refresh_token":"ann-refresh"}"#),
        ["GET", "/oauth/userinfo" | "/ragon/v1/users/me"] => ok(r#"{"user_id":"u1","username":"ann","role":"user"}"#),
        ["POST", "/oauth/revoke"] => ok("{}"),
        // `/ragon/v1/apps/session` as the accounts service answers it: to this node only, for a bearer.
        ["POST", "/ragon/v1/apps/session"] if !has_header(head, "x-ragon-local", "1") => (403, r#"{"error":"not_on_this_node"}"#.to_string()),
        ["POST", "/ragon/v1/apps/session"] if has_header(head, "authorization", "Bearer ann-access") => ok(r#"{"credential":"ann.apps-1","expires_in":120}"#),
        _ => (404, "{}".to_string()),
    }
}

/// A page whose server serves the account `ann` of `accounts`.
fn page_server(home: &Home, accounts: &str) -> Arc<ragon_web_server::server::Server> {
    use ragon_web_server::server::{Config, Server};
    home.settings(&enabled(false));
    home.certificate(false);
    let config = Config { accounts_addr: accounts.to_string(), public_names: vec![NAME.to_string()], ..Config::for_test(&home.0, home.0.join(".ragon"), 3100) };
    std::fs::create_dir_all(&config.state_dir).unwrap();
    std::fs::write(config.state_dir.join("served-account.json"), r#"{"user_id":"u1"}"#).unwrap();
    Server::new(config).unwrap()
}

async fn serving(home: &Home, front: Front) -> Running {
    public_wiring::start_on(&home.0, front, loopback(), loopback(), Arc::new(|| false), Duration::from_millis(50), Duration::from_millis(25)).await.unwrap().expect("started")
}

/// A browser signed in through the page: its cookie and its CSRF header.
async fn signed_in(addr: SocketAddr) -> (String, String) {
    let answer = tls_raw(addr, post_with("/auth/login", None, "", &format!(r#"{{"username":"ann","password":"{GOOD}"}}"#))).await;
    let cookie = answer.lines().find_map(|line| line.to_ascii_lowercase().starts_with("set-cookie:").then(|| line[11..].split(';').next().unwrap().trim().to_string()));
    let cookie = cookie.unwrap_or_else(|| panic!("no session: {answer}"));
    let answer = tls_raw(addr, get_with("/auth/csrf", Some(&cookie))).await;
    let token: serde_json::Value = serde_json::from_str(body_of(&answer)).unwrap_or_else(|_| panic!("{answer}"));
    (cookie, format!("x-ragon-csrf: {}\r\n", token["csrf"].as_str().unwrap()))
}

/// An accounts service that issues no credential for Apps.
fn accounts_without_apps(head: &str, body: &str) -> (u16, String) {
    if head.starts_with("POST /ragon/v1/apps/session ") { (503, r#"{"error":"apps_unavailable"}"#.to_string()) } else { accounts_answer(head, body) }
}

/// The Google service as the page reaches it: a loopback `Host`, no foreign `Origin`, the short
/// credential in its header. It starts `state-gmail`/`state-drive` and completes what carries one.
fn google_answer(head: &str, body: &str) -> (u16, String) {
    let lower = head.to_ascii_lowercase();
    if !lower.contains("\r\nhost: 127.0.0.1:") || lower.contains("\r\norigin:") || !has_header(head, "x-ragon-gmail-token", "ann.apps-1") {
        return (403, "{}".to_string());
    }
    let line = head.lines().next().unwrap_or_default();
    if let Some(app) = line.strip_prefix("POST /api/google/oauth/start?app=").and_then(|rest| rest.split(' ').next()) {
        return (200, format!(r#"{{"auth_url":"https://accounts.example.com/auth?app={app}&state=state-{app}"}}"#));
    }
    let pasted: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    match pasted["url"].as_str() {
        Some("http://localhost:8767/?state=state-gmail&code=4%2F0Ab" | "http://localhost:8767/?state=state-drive&code=4%2F0Ab")
            if line.starts_with("POST /api/google/oauth/complete ") => (200, r#"{"status":"ok","email":"ann@example.com"}"#.to_string()),
        _ => (400, r#"{"error":"bad"}"#.to_string()),
    }
}

/// A served page with Apps: `airgap` is what `/airgapped` says to the Apps routes.
struct AppsPage {
    running: Running,
    addr: SocketAddr,
    google: Calls,
    _home: Home,
}

async fn apps_page(accounts: fn(&str, &str) -> (u16, String), airgap: bool) -> AppsPage {
    let home = Home::new();
    let (accounts, _) = service_on(accounts).await;
    let (google_at, google) = service_on(google_answer).await;
    let front = ragon_web_server::public_front::front_with(page_server(&home, &accounts), &home.0, &google_at, Arc::new(move || airgap)).unwrap();
    let running = serving(&home, front).await;
    AppsPage { addr: running.tls_addr().unwrap(), running, google, _home: home }
}

impl AppsPage {
    async fn connect(&self, (cookie, csrf): &(String, String), app: &str) -> String {
        tls_raw(self.addr, post_with(&format!("/api/apps/connect?app={app}"), Some(cookie), csrf, "")).await
    }

    async fn paste(&self, (cookie, csrf): &(String, String), app: &str, pasted: &str) -> String {
        let body = serde_json::json!({ "app": app, "pasted": pasted }).to_string();
        tls_raw(self.addr, post_with("/api/apps/complete", Some(cookie), csrf, &body)).await
    }

    fn google_calls(&self) -> usize {
        self.google.lock().unwrap().len()
    }
}

/// Bug #4795: the page that the node really serves has to connect an App (PD-66, T-37): start,
/// consent in the person's own browser, paste the address it landed on.
#[tokio::test(flavor = "multi_thread")]
async fn the_page_the_node_serves_connects_an_app() {
    let page = apps_page(accounts_answer, false).await;
    let ann = signed_in(page.addr).await;
    let started = page.connect(&ann, "gmail").await;
    assert!(started.starts_with("HTTP/1.1 200"), "{started}");
    assert!(started.contains(r#"{"url":"https://accounts.example.com/auth?app=gmail&state=state-gmail"}"#), "{started}");
    let done = page.paste(&ann, "gmail", "http://localhost:8767/?state=state-gmail&code=4/0Ab&scope=mail").await;
    assert!(done.starts_with("HTTP/1.1 200"), "{done}");
    assert_eq!(page.google_calls(), 2);
    // Used once.
    let again = page.paste(&ann, "gmail", "http://localhost:8767/?state=state-gmail&code=4/0Ab").await;
    assert!(again.starts_with("HTTP/1.1 400") && !again.contains("4/0Ab"), "{again}");
    // Nobody without a session, and nobody without the page's own token.
    let (cookie, _) = &ann;
    for (cookie, csrf) in [(None, ""), (Some(cookie.as_str()), "")] {
        let refused = tls_raw(page.addr, post_with("/api/apps/connect?app=gmail", cookie, csrf, "")).await;
        assert!(refused.starts_with("HTTP/1.1 40"), "{refused}");
    }
    assert_eq!(page.google_calls(), 2);
    page.running.stop().await.unwrap();
}

/// The whole address, the code as it stands in it and the decoded code give the provider one code.
#[tokio::test(flavor = "multi_thread")]
async fn every_way_to_copy_the_code_gives_the_provider_the_same_one() {
    let page = apps_page(accounts_answer, false).await;
    let ann = signed_in(page.addr).await;
    for pasted in ["http://localhost:8767/?state=state-gmail&code=4%2F0Ab&scope=mail", "4%2F0Ab", "4/0Ab"] {
        let started = page.connect(&ann, "gmail").await;
        assert!(started.starts_with("HTTP/1.1 200"), "{started}");
        let done = page.paste(&ann, "gmail", pasted).await;
        assert!(done.starts_with("HTTP/1.1 200"), "{pasted}: {done}");
        let (_, body) = page.google.lock().unwrap().last().cloned().unwrap();
        assert_eq!(body, r#"{"url":"http://localhost:8767/?state=state-gmail&code=4%2F0Ab"}"#, "{pasted}");
    }
    page.running.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn what_another_session_or_app_started_is_refused_and_stays_usable() {
    let page = apps_page(accounts_answer, false).await;
    let (first, second) = (signed_in(page.addr).await, signed_in(page.addr).await);
    assert_ne!(first.0, second.0);
    assert!(page.connect(&first, "gmail").await.starts_with("HTTP/1.1 200"));
    assert!(page.connect(&first, "drive").await.starts_with("HTTP/1.1 200"));
    let back = "http://localhost:8767/?state=state-gmail&code=4/0Ab";
    for (who, app, pasted) in [(&second, "gmail", back), (&second, "gmail", "4/0Ab"), (&first, "drive", back)] {
        let refused = page.paste(who, app, pasted).await;
        assert!(refused.starts_with("HTTP/1.1 400"), "{refused}");
    }
    assert_eq!(page.google_calls(), 2, "the Google service saw a refused code");
    let done = page.paste(&first, "gmail", back).await;
    assert!(done.starts_with("HTTP/1.1 200"), "{done}");
    page.running.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_air_gap_and_a_missing_credential_keep_google_out() {
    for (accounts, airgap, status) in [(accounts_answer as fn(&str, &str) -> _, true, "HTTP/1.1 403"), (accounts_without_apps, false, "HTTP/1.1 503")] {
        let page = apps_page(accounts, airgap).await;
        let ann = signed_in(page.addr).await;
        let refused = page.connect(&ann, "gmail").await;
        assert!(refused.starts_with(status) && refused.contains(r#"{"error":""#), "{refused}");
        if airgap {
            assert!(page.paste(&ann, "gmail", "4/0Ab").await.starts_with(status));
        }
        assert_eq!(page.google_calls(), 0);
        page.running.stop().await.unwrap();
    }
}
