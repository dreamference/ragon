//! PW3 wiring: `ragon web serve` starts the public listeners only from the node's setting, serves the
//! certificate of the right authority folder, answers the challenge on port 80, serves nothing but 401 on
//! TLS until sign-in exists, and closes at once when the air-gap level turns on. Loopback only; test
//! certificates; no network.

#![cfg(unix)]

use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ragon_web_server::public_wiring::{self, Running};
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
        let home = Self(path);
        home.accepted(&format!("accepted {}\n", public_wiring::NOTICE_DIGEST));
        home
    }
    /// The record of the typed confirmation (PW9), owner-only as the admin writes it.
    fn accepted(&self, text: &str) {
        let path = self.0.join(public_wiring::ACCEPTED);
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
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
    public_wiring::start_on(&home.0, loopback(), loopback(), Arc::new(move || level.load(Ordering::SeqCst)), Duration::from_millis(50), Duration::from_millis(25)).await
}

fn proxy_v2() -> Vec<u8> {
    let mut out = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
    out.extend([0x21, 0x11, 0, 79, 203, 0, 113, 7, 10, 0, 0, 1]);
    out.extend(4000u16.to_be_bytes());
    out.extend(443u16.to_be_bytes());
    out.extend([ragon_web_server::public::ROUTE_TLV, 0, TAG.len() as u8]);
    out.extend(TAG);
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
    let running = public_wiring::start_on(&home.0, loopback(), loopback(), gate.clone(), Duration::from_millis(50), Duration::from_millis(25)).await.unwrap().expect("started");
    // The file turns unreadable while the page runs (here: replaced by a directory).
    std::fs::remove_file(&config).unwrap();
    std::fs::create_dir(&config).unwrap();
    tokio::time::timeout(Duration::from_secs(10), running.closed()).await.expect("an unreadable level closes the running page");
    running.stop().await.unwrap();
    home.settings(&enabled(false));
    assert!(public_wiring::start_on(&home.0, loopback(), loopback(), gate, Duration::from_millis(50), Duration::from_millis(25)).await.is_err(), "and does not start");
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
    // Storage fails (neither the rewrite nor the removal can happen), then the air gap turns on.
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
    airgap.store(true, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(10), running.closed()).await.expect("the page closes at once, whatever storage does");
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


async fn start_closing(home: &Home, level: Arc<AtomicBool>, closer: public_wiring::CloseRoute) -> Result<Option<Running>, String> {
    public_wiring::start_closing(&home.0, loopback(), loopback(), Arc::new(move || level.load(Ordering::SeqCst)), Duration::from_millis(50), Duration::from_millis(25), closer).await
}

fn counting_closer() -> (public_wiring::CloseRoute, Arc<std::sync::atomic::AtomicUsize>) {
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = count.clone();
    (Arc::new(move || { seen.fetch_add(1, Ordering::SeqCst); Ok(()) }), count)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_listener_does_not_open_without_the_typed_confirmations_record() {
    for record in [None, Some("accepted 0000000000000000000000000000000000000000000000000000000000000000\n"), Some("accepted \n"), Some("")] {
        let home = Home::new();
        home.settings(&enabled(false));
        home.certificate(false);
        std::fs::remove_file(home.0.join(public_wiring::ACCEPTED)).unwrap();
        if let Some(text) = record {
            home.accepted(text);
        }
        let error = start(&home, Arc::default()).await.err().expect("refused");
        assert!(error.contains("not confirmed"), "{error}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_confirmation_record_that_is_a_link_or_readable_by_others_is_not_a_confirmation() {
    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(false);
    let record = home.0.join(public_wiring::ACCEPTED);
    let real = home.0.join("real-record");
    std::fs::rename(&record, &real).unwrap();
    std::os::unix::fs::symlink(&real, &record).unwrap();
    assert!(start(&home, Arc::default()).await.is_err(), "a link is never read");
    std::fs::remove_file(&record).unwrap();
    std::fs::rename(&real, &record).unwrap();
    std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o666)).unwrap();
    assert!(start(&home, Arc::default()).await.is_err(), "a record others can write is refused");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_air_gap_stops_the_route_whether_it_was_on_at_start_or_turned_on_later() {
    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(false);
    let (closer, count) = counting_closer();
    assert!(start_closing(&home, Arc::new(AtomicBool::new(true)), closer).await.is_err());
    assert_eq!(count.load(Ordering::SeqCst), 1, "on at start: the route is closed");
    let home = Home::new();
    home.settings(&enabled(false));
    home.certificate(false);
    let (closer, count) = counting_closer();
    let level = Arc::new(AtomicBool::new(false));
    let running = start_closing(&home, level.clone(), closer).await.unwrap().expect("started");
    assert_eq!(count.load(Ordering::SeqCst), 0, "serving: the route is left alone");
    level.store(true, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(10), running.closed()).await.expect("closed");
    running.stop().await.unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1, "turned on while serving: the route is closed");
}

#[test]
fn closing_the_unit_disables_its_boot_activation_before_stopping_it_and_surfaces_failures() {
    let calls = std::cell::RefCell::new(Vec::new());
    let ok = public_wiring::close_unit_with(&|args| { calls.borrow_mut().push(args.join(" ")); Ok(true) });
    assert!(ok.is_ok());
    assert_eq!(*calls.borrow(), vec![format!("disable {}", public_wiring::TUNNEL_UNIT), format!("stop {}", public_wiring::TUNNEL_UNIT)]);
    let failed = public_wiring::close_unit_with(&|args| if args[0] == "disable" { Ok(false) } else { Err("boom".to_string()) });
    let message = failed.unwrap_err();
    assert!(message.contains("disable") && message.contains("boom"), "{message}");
}
