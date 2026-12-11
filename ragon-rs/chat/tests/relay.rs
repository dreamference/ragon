//! The shared KakaoTalk relay (KW14, spec §16.5) end to end with stand-ins: a relay service on
//! loopback with a test certificate, the node's tunnel client dialling out to it, a TLS client in
//! Kakao's place and a handler in the adapter's place. No account, no network beyond loopback.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ragon_chat::hooks::Handler;
use ragon_chat::relay::{self, Relay, RelayConfig};
use ragon_chat::relay_client::{self, ClientConfig, Endpoint, SENTENCE, SetupError, Tls};
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

const DOMAIN: &str = "relay.test";
const MARKER: &str = "zebra-quartz-7731-message-body";

fn scratch(tag: &str) -> tempfile::TempDir {
    let dir = tempfile::Builder::new().prefix(tag).tempdir().unwrap();
    std::fs::create_dir(dir.path().join("server")).unwrap();
    std::fs::create_dir(dir.path().join("node")).unwrap();
    dir
}

/// Owns a spawned child process: whatever way the test ends (a failed assertion included), the
/// child is killed and reaped, so no service outlives its fixture directory.
struct ChildGuard(std::process::Child);

impl std::ops::Deref for ChildGuard {
    type Target = std::process::Child;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for ChildGuard {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(unix)]
#[test]
fn a_panic_after_the_spawn_still_kills_and_reaps_the_child() {
    let pid = std::sync::Arc::new(AtomicUsize::new(0));
    let seen = pid.clone();
    let outcome = std::panic::catch_unwind(move || {
        let child = ChildGuard(std::process::Command::new("sleep").arg("600").spawn().unwrap());
        seen.store(child.id() as usize, Ordering::SeqCst);
        panic!("an assertion failed after the spawn");
    });
    assert!(outcome.is_err());
    let pid = pid.load(Ordering::SeqCst);
    assert_ne!(pid, 0);
    // Reaped: the pid is gone, so signal 0 finds no process.
    let alive = std::process::Command::new("kill").args(["-0", &pid.to_string()]).status().unwrap().success();
    assert!(!alive, "the child outlived the failed test");
}

struct World {
    relay: Relay,
    client_tls: Tls,
    endpoint: Endpoint,
    dir: PathBuf,
}

async fn world(root: &Path, config_state: Option<&Path>) -> World {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let server = root.join("server");
    let made = rcgen::generate_simple_self_signed(vec!["localhost".to_string(), format!("*.{DOMAIN}")]).unwrap();
    std::fs::write(server.join("cert.pem"), made.cert.pem()).unwrap();
    std::fs::write(server.join("key.pem"), made.signing_key.serialize_pem()).unwrap();
    let state = config_state.map_or_else(|| server.join("names.json"), Path::to_path_buf);
    let relay = relay::start(RelayConfig {
        domain: DOMAIN.to_string(),
        public_listen: "127.0.0.1:0".parse().unwrap(),
        tunnel_listen: "127.0.0.1:0".parse().unwrap(),
        cert: server.join("cert.pem"),
        key: server.join("key.pem"),
        state,
    })
    .await
    .unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(made.cert.der().to_vec())).unwrap();
    let client_tls: Tls = Some(Arc::new(rustls::ClientConfig::builder().with_root_certificates(roots).with_no_client_auth()));
    let endpoint = Endpoint { url: format!("wss://localhost:{}", relay.tunnel_address.port()), domain: DOMAIN.to_string() };
    World { relay, client_tls, endpoint, dir: root.join("node") }
}

fn counting(answer: &'static [u8]) -> (Handler, Arc<AtomicUsize>, Arc<std::sync::Mutex<Vec<Vec<u8>>>>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (c, s) = (calls.clone(), seen.clone());
    let handler: Handler = Arc::new(move |body| {
        c.fetch_add(1, Ordering::SeqCst);
        s.lock().unwrap().push(body);
        Box::pin(async move { Some(answer.to_vec()) })
    });
    (handler, calls, seen)
}

async fn opt_in(w: &World) -> ClientConfig {
    let say = |_: &str| {};
    let ask = |_: &str| Some("yes".to_string());
    relay_client::setup(&w.dir, Some(&w.endpoint), false, &w.client_tls, &say, &ask).await.unwrap();
    ClientConfig::load(&w.dir).unwrap()
}

async fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// A TLS request in Kakao's place, to `<sni>` on the public listener; returns the whole reply.
async fn kakao(w: &World, sni: &str, raw: &[u8]) -> Vec<u8> {
    kakao_at(w.relay.public_address, sni, raw).await
}

async fn kakao_at(address: std::net::SocketAddr, sni: &str, raw: &[u8]) -> Vec<u8> {
    #[derive(Debug)]
    struct Any;
    impl rustls::client::danger::ServerCertVerifier for Any {
        fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: rustls::pki_types::UnixTime) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn verify_tls13_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms.supported_schemes()
        }
    }
    let config = rustls::ClientConfig::builder().dangerous().with_custom_certificate_verifier(Arc::new(Any)).with_no_client_auth();
    let tcp = TcpStream::connect(address).await.unwrap();
    let mut tls = TlsConnector::from(Arc::new(config)).connect(ServerName::try_from(sni.to_string()).unwrap(), tcp).await.unwrap();
    let _ = tls.write_all(raw).await;
    let mut reply = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(8), tls.read_to_end(&mut reply)).await;
    reply
}

fn post(path: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!("POST {path} HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(body);
    out
}

fn status_line(reply: &[u8]) -> String {
    String::from_utf8_lossy(reply).lines().next().unwrap_or_default().to_string()
}

#[tokio::test]
async fn a_message_reaches_a_node_with_no_relay_box_and_the_answer_comes_back() {
    let root = scratch("e2e");
    let w = world(root.path(), None).await;
    let config = opt_in(&w).await;
    let (handler, calls, seen) = counting(br#"{"version":"2.0","useCallback":true}"#);
    let _tunnel = relay_client::run(config.clone(), handler, w.client_tls.clone());
    wait_for("the tunnel", || w.relay.tunnel_up(&config.name)).await;
    let body = format!(r#"{{"bot":{{"id":"b"}},"userRequest":{{"utterance":"{MARKER}"}}}}"#);
    let sni = format!("{}.{DOMAIN}", config.name);
    let target = format!("/kakao/{}", config.secret);
    let reply = kakao(&w, &sni, &post(&target, body.as_bytes())).await;
    assert!(status_line(&reply).contains("200"), "{}", String::from_utf8_lossy(&reply));
    assert!(String::from_utf8_lossy(&reply).contains("useCallback"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(seen.lock().unwrap()[0], body.as_bytes());
    let totals = w.relay.totals(&config.name);
    assert_eq!((totals.requests, totals.refusals), (1, 0));
    // SR-4: the relay's disk holds the counters, never the text.
    w.relay.flush().unwrap();
    for entry in std::fs::read_dir(root.path().join("server")).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains(MARKER));
        assert!(!String::from_utf8_lossy(&bytes).contains(&config.secret));
    }
}

#[tokio::test]
async fn only_the_node_secret_path_reaches_the_adapter_and_strangers_get_the_fixed_404() {
    let root = scratch("paths");
    let w = world(root.path(), None).await;
    let config = opt_in(&w).await;
    let (handler, calls, _) = counting(b"{}");
    let _tunnel = relay_client::run(config.clone(), handler, w.client_tls.clone());
    wait_for("the tunnel", || w.relay.tunnel_up(&config.name)).await;
    let sni = format!("{}.{DOMAIN}", config.name);
    // right name, wrong secret: the relay forwards, the node refuses
    assert!(status_line(&kakao(&w, &sni, &post("/kakao/not-the-secret", b"{}")).await).contains("404"));
    // right name, a path outside /kakao/: refused at the relay
    assert!(status_line(&kakao(&w, &sni, &post("/other", b"{}")).await).contains("404"));
    // GET is refused
    assert!(status_line(&kakao(&w, &sni, b"GET /kakao/x HTTP/1.1\r\n\r\n").await).contains("404"));
    // a name nobody holds, and a name outside the domain
    let target = format!("/kakao/{}", config.secret);
    assert!(status_line(&kakao(&w, &format!("aaaaaaaaaaaaaaaaaaaa.{DOMAIN}"), &post(&target, b"{}")).await).contains("404"));
    assert!(status_line(&kakao(&w, &format!("{}.other.test", config.name), &post(&target, b"{}")).await).contains("404"));
    // a name two labels deep is not a name
    assert!(status_line(&kakao(&w, &format!("x.{}.{DOMAIN}", config.name), &post(&target, b"{}")).await).contains("404"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    // a stranger's request never made a counter for a name nobody holds
    assert_eq!(w.relay.names(), 1);
}

#[tokio::test]
async fn the_request_goes_only_to_the_tunnel_whose_name_was_called() {
    let root = scratch("two");
    let w = world(root.path(), None).await;
    let first = opt_in(&w).await;
    let second_dir = root.path().join("node2");
    std::fs::create_dir_all(&second_dir).unwrap();
    let (say, ask) = (|_: &str| {}, |_: &str| Some("yes".to_string()));
    relay_client::setup(&second_dir, Some(&w.endpoint), false, &w.client_tls, &say, &ask).await.unwrap();
    let second = ClientConfig::load(&second_dir).unwrap();
    assert_ne!(first.name, second.name);
    let (h1, c1, _) = counting(b"{\"n\":1}");
    let (h2, c2, _) = counting(b"{\"n\":2}");
    let _t1 = relay_client::run(first.clone(), h1, w.client_tls.clone());
    let _t2 = relay_client::run(second.clone(), h2, w.client_tls.clone());
    wait_for("both tunnels", || w.relay.tunnel_up(&first.name) && w.relay.tunnel_up(&second.name)).await;
    let reply = kakao(&w, &format!("{}.{DOMAIN}", second.name), &post(&format!("/kakao/{}", second.secret), b"{}")).await;
    assert!(String::from_utf8_lossy(&reply).contains("\"n\":2"));
    assert_eq!((c1.load(Ordering::SeqCst), c2.load(Ordering::SeqCst)), (0, 1));
    // the first node's secret at the second node's name is refused by the second node
    let wrong = kakao(&w, &format!("{}.{DOMAIN}", second.name), &post(&format!("/kakao/{}", first.secret), b"{}")).await;
    assert!(status_line(&wrong).contains("404"));
    assert_eq!(c1.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn setup_shows_the_sentence_and_refuses_without_a_typed_yes() {
    let root = scratch("consent");
    let w = world(root.path(), None).await;
    for reply in [None, Some(""), Some("y"), Some("YES"), Some("yes please"), Some("no")] {
        let shown = std::sync::Mutex::new(String::new());
        let say = |line: &str| shown.lock().unwrap().push_str(line);
        let ask = |_: &str| reply.map(str::to_string);
        let result = relay_client::setup(&w.dir, Some(&w.endpoint), false, &w.client_tls, &say, &ask).await;
        assert_eq!(result, Err(SetupError::NotConfirmed), "{reply:?}");
        assert!(shown.lock().unwrap().contains(SENTENCE));
        assert!(ClientConfig::load(&w.dir).is_none());
        assert_eq!(w.relay.names(), 0, "nothing was asked of the relay");
    }
    // with a relay box the shared relay is not offered, and the sentence is never reached
    let asked = std::sync::atomic::AtomicBool::new(false);
    let ask = |_: &str| {
        asked.store(true, Ordering::SeqCst);
        Some("yes".to_string())
    };
    let result = relay_client::setup(&w.dir, Some(&w.endpoint), true, &w.client_tls, &|_| {}, &ask).await;
    assert_eq!(result, Err(SetupError::RelayBoxConfigured));
    assert!(!asked.load(Ordering::SeqCst));
    // no address configured: not offered
    assert_eq!(relay_client::setup(&w.dir, None, false, &w.client_tls, &|_| {}, &ask).await, Err(SetupError::NotOffered));
    assert_eq!(w.relay.names(), 0);
    // the sentence is SR-3's, word for word
    assert_eq!(SENTENCE, "The shared relay run by the Ragon project reads your KakaoTalk messages and the answers while it passes them on. It stores none of them. Use your own relay box to keep them from it.");
    assert!(relay_client::status(&w.dir).contains(SENTENCE));
}

#[tokio::test]
async fn opting_out_frees_the_name_and_closes_the_door() {
    let root = scratch("off");
    let w = world(root.path(), None).await;
    let config = opt_in(&w).await;
    let (handler, calls, _) = counting(b"{}");
    let tunnel = relay_client::run(config.clone(), handler, w.client_tls.clone());
    wait_for("the tunnel", || w.relay.tunnel_up(&config.name)).await;
    assert_eq!(relay_client::off(&w.dir, &w.client_tls).await.unwrap(), Some(true));
    drop(tunnel);
    assert!(ClientConfig::load(&w.dir).is_none());
    assert_eq!(w.relay.names(), 0);
    wait_for("the tunnel to go", || !w.relay.tunnel_up(&config.name)).await;
    let reply = kakao(&w, &format!("{}.{DOMAIN}", config.name), &post(&format!("/kakao/{}", config.secret), b"{}")).await;
    assert!(status_line(&reply).contains("404"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    // the old token no longer opens a tunnel
    let (handler, _, _) = counting(b"{}");
    let _again = relay_client::run(config.clone(), handler, w.client_tls.clone());
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!w.relay.tunnel_up(&config.name));
    assert!(relay_client::status(&w.dir).contains("off"));
}

#[tokio::test]
async fn a_wrong_token_opens_no_tunnel_and_registrations_are_limited_per_source() {
    let root = scratch("auth");
    let w = world(root.path(), None).await;
    let config = opt_in(&w).await;
    let forged = ClientConfig { token: format!("{}.{}", config.name, "0".repeat(64)), ..config.clone() };
    let (handler, _, _) = counting(b"{}");
    let _t = relay_client::run(forged, handler, w.client_tls.clone());
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(!w.relay.tunnel_up(&config.name));
    // one registration done; four more are allowed from this address, the next is refused
    let mut refused = 0;
    for i in 0..6 {
        let dir = root.path().join(format!("more{i}"));
        std::fs::create_dir_all(&dir).unwrap();
        let result = relay_client::setup(&dir, Some(&w.endpoint), false, &w.client_tls, &|_| {}, &|_: &str| Some("yes".to_string())).await;
        refused += usize::from(matches!(result, Err(SetupError::Refused(_))));
    }
    assert_eq!(refused, 2);
    assert_eq!(w.relay.names(), relay::REGISTER_PER_HOUR);
}

#[tokio::test]
async fn sixty_requests_a_minute_per_name_then_the_429() {
    let root = scratch("rate");
    let w = world(root.path(), None).await;
    let config = opt_in(&w).await;
    let (handler, calls, _) = counting(b"{}");
    let _t = relay_client::run(config.clone(), handler, w.client_tls.clone());
    wait_for("the tunnel", || w.relay.tunnel_up(&config.name)).await;
    let (sni, target) = (format!("{}.{DOMAIN}", config.name), format!("/kakao/{}", config.secret));
    let mut ok = 0;
    for _ in 0..relay::RATE_PER_MINUTE {
        ok += usize::from(status_line(&kakao(&w, &sni, &post(&target, b"{}")).await).contains("200"));
    }
    assert_eq!(ok, relay::RATE_PER_MINUTE);
    assert!(status_line(&kakao(&w, &sni, &post(&target, b"{}")).await).contains("429"));
    assert_eq!(calls.load(Ordering::SeqCst), relay::RATE_PER_MINUTE);
    assert_eq!(w.relay.totals(&config.name).refusals, 1);
}

#[tokio::test]
async fn a_body_over_the_limit_is_refused_before_it_is_read() {
    let root = scratch("size");
    let w = world(root.path(), None).await;
    let config = opt_in(&w).await;
    let (handler, calls, _) = counting(b"{}");
    let _t = relay_client::run(config.clone(), handler, w.client_tls.clone());
    wait_for("the tunnel", || w.relay.tunnel_up(&config.name)).await;
    let head = format!("POST /kakao/{} HTTP/1.1\r\nContent-Length: {}\r\n\r\n", config.secret, relay::MAX_BODY + 1);
    let reply = kakao(&w, &format!("{}.{DOMAIN}", config.name), head.as_bytes()).await;
    assert!(status_line(&reply).contains("413"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_node_that_does_not_answer_in_time_gets_the_404_inside_the_deadline_and_the_tunnel_survives() {
    let root = scratch("slow");
    let w = world(root.path(), None).await;
    let config = opt_in(&w).await;
    let slow: Handler = Arc::new(|_| Box::pin(async {
        tokio::time::sleep(Duration::from_secs(30)).await;
        Some(b"{}".to_vec())
    }));
    let _t = relay_client::run(config.clone(), slow, w.client_tls.clone());
    wait_for("the tunnel", || w.relay.tunnel_up(&config.name)).await;
    let started = Instant::now();
    let reply = kakao(&w, &format!("{}.{DOMAIN}", config.name), &post(&format!("/kakao/{}", config.secret), b"{}")).await;
    assert!(status_line(&reply).contains("404"));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(w.relay.tunnel_up(&config.name));
}

#[tokio::test]
async fn no_tunnel_means_404_and_the_table_survives_a_restart() {
    let root = scratch("restart");
    let state = root.path().join("server").join("names.json");
    let (name, secret, token);
    {
        let w = world(root.path(), Some(&state)).await;
        let config = opt_in(&w).await;
        (name, secret, token) = (config.name.clone(), config.secret.clone(), config.token.clone());
        // registered but not connected: nothing to forward to
        assert!(status_line(&kakao(&w, &format!("{name}.{DOMAIN}"), &post(&format!("/kakao/{secret}"), b"{}")).await).contains("404"));
        w.relay.flush().unwrap();
    }
    let w = world(root.path(), Some(&state)).await;
    assert_eq!(w.relay.names(), 1);
    let config = ClientConfig { endpoint: w.endpoint.clone(), name, token, secret };
    let (handler, _, _) = counting(b"{}");
    let _t = relay_client::run(config.clone(), handler, w.client_tls.clone());
    wait_for("the tunnel on the restarted relay", || w.relay.tunnel_up(&config.name)).await;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(std::fs::metadata(&state).unwrap().mode() & 0o777, 0o600);
    }
}

#[test]
fn the_node_config_is_private_and_a_world_readable_one_is_ignored() {
    let root = scratch("private");
    let config = ClientConfig {
        endpoint: Endpoint { url: "wss://relay.test:1".to_string(), domain: DOMAIN.to_string() },
        name: "abc".to_string(),
        token: "abc.def".to_string(),
        secret: "s".repeat(48),
    };
    config.save(&root.path().join("node")).unwrap();
    assert_eq!(ClientConfig::load(&root.path().join("node")), Some(config.clone()));
    assert_eq!(format!("{config:?}").matches("abc.def").count(), 0, "the token never prints");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = root.path().join("node").join(relay_client::CONFIG_FILE);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(ClientConfig::load(&root.path().join("node")).is_none());
    }
    let plain = ClientConfig { endpoint: Endpoint { url: "ws://relay.test:1".to_string(), ..config.endpoint.clone() }, ..config };
    plain.save(&root.path().join("node")).unwrap();
    assert!(ClientConfig::load(&root.path().join("node")).is_none(), "a plain ws:// address is never dialled");
}

#[test]
fn the_endpoint_comes_from_two_chat_keys_and_must_be_wss() {
    let text = "[chat]\nkakao_relay_url = \"wss://relay.example:8443\"\nkakao_relay_domain = \"relay.example\"\n";
    assert_eq!(Endpoint::from_config(text), Some(Endpoint { url: "wss://relay.example:8443".to_string(), domain: "relay.example".to_string() }));
    assert_eq!(Endpoint::from_config("[chat]\nkakao_relay_url = \"ws://relay.example\"\nkakao_relay_domain = \"relay.example\"\n"), None);
    assert_eq!(Endpoint::from_config("kakao_relay_url = \"wss://x.y\"\nkakao_relay_domain = \"x.y\"\n"), None);
    assert_eq!(Endpoint::from_config(""), None);
}

#[test]
fn the_relay_has_no_logging_and_no_body_switch_in_its_source() {
    let source = include_str!("../src/relay.rs");
    let service = source.split("#[cfg(test)]").next().unwrap();
    for banned in ["println!", "eprintln!", "dbg!", "tracing", "log::", "env::var"] {
        assert!(!service.contains(banned), "the relay service must not contain {banned}");
    }
    // the table writer takes counts only
    assert!(service.contains("pub fn record(&mut self, name: &str, bytes: usize, refused: bool, now: u64)"));
}

#[test]
fn the_unit_runs_as_its_own_user_and_touches_nothing_else() {
    let unit = include_str!("../deploy/ragon-kakao-relay.service");
    for needed in ["User=ragon-kakao-relay", "NoNewPrivileges=yes", "ProtectHome=yes", "ProtectSystem=strict", "PrivateTmp=yes", "StateDirectory=ragon-kakao-relay", "ExecStart=/usr/local/bin/ragon-kakao-relay /etc/ragon-kakao-relay/relay.conf"] {
        assert!(unit.lines().any(|l| l.trim() == needed), "{needed}");
    }
    for forbidden in ["User=root", "systemctl", "haproxy", "Requires=", "BindsTo=", "PartOf=", "docker", "ReadWritePaths=/"] {
        assert!(!unit.contains(forbidden), "{forbidden}");
    }
}

/// A failed release (the relay cannot be verified) still ends the live tunnel: the setup goes first,
/// the running client notices on its own, and it does not dial again although the relay would still
/// accept the old token. The tunnel handle is NOT dropped.
#[tokio::test]
async fn removing_local_consent_blocks_the_next_request_on_the_open_tunnel() {
    let root = scratch("withdrawn");
    let w = world(root.path(), None).await;
    let config = opt_in(&w).await;
    let (handler, calls, _) = counting(b"{}");
    let _tunnel = relay_client::run_watched(Some(w.dir.clone()), config.clone(), handler, w.client_tls.clone());
    wait_for("the tunnel", || w.relay.tunnel_up(&config.name)).await;
    let host = format!("{}.{DOMAIN}", config.name);
    let request = post(&format!("/kakao/{}", config.secret), b"{}");
    assert!(status_line(&kakao(&w, &host, &request).await).contains("200"));
    ClientConfig::remove(&w.dir).unwrap();
    let reply = kakao(&w, &host, &request).await;
    assert!(!status_line(&reply).contains("200"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_failed_release_still_stops_the_live_tunnel_and_its_reconnects() {
    let root = scratch("failedoff");
    let w = world(root.path(), None).await;
    let config = opt_in(&w).await;
    let (handler, calls, _) = counting(b"{}");
    let _tunnel = relay_client::run_watched(Some(w.dir.clone()), config.clone(), handler, w.client_tls.clone());
    wait_for("the tunnel", || w.relay.tunnel_up(&config.name)).await;
    // no trust roots for the test certificate: the release cannot reach the relay
    assert_eq!(relay_client::off(&w.dir, &None).await.unwrap(), Some(false));
    assert!(ClientConfig::load(&w.dir).is_none());
    assert_eq!(w.relay.names(), 1, "the name was not released at the relay");
    wait_for("the live tunnel to end", || !w.relay.tunnel_up(&config.name)).await;
    // the relay still takes the token, yet no reconnect follows (first back-off is 1 s)
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(!w.relay.tunnel_up(&config.name));
    let reply = kakao(&w, &format!("{}.{DOMAIN}", config.name), &post(&format!("/kakao/{}", config.secret), b"{}")).await;
    assert!(status_line(&reply).contains("404"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

/// An opt-out whose setup file cannot be removed is an error, not a quiet success.
#[tokio::test]
async fn an_opt_out_that_cannot_remove_the_setup_says_so() {
    let root = scratch("offfail");
    let w = world(root.path(), None).await;
    let config = opt_in(&w).await;
    std::fs::remove_file(w.dir.join(relay_client::CONFIG_FILE)).unwrap();
    // a folder where the file belongs: it cannot be loaded and cannot be unlinked as a file
    std::fs::create_dir(w.dir.join(relay_client::CONFIG_FILE)).unwrap();
    assert!(relay_client::off(&w.dir, &w.client_tls).await.is_err());
    assert!(w.relay.names() >= 1 && config.name.len() > 0);
}

#[test]
fn separate_relay_scratch_roots_preserve_each_others_files() {
    let first = scratch("same");
    std::fs::write(first.path().join("marker"), b"keep").unwrap();
    let second = scratch("same");
    assert_ne!(first.path(), second.path());
    drop(second);
    assert_eq!(std::fs::read(first.path().join("marker")).unwrap(), b"keep");
}

#[cfg(unix)]
#[test]
fn relay_storage_refuses_oversized_and_linked_setup_and_preserves_a_staging_sentinel() {
    use std::os::unix::fs::symlink;
    let root = scratch("storage");
    let dir = root.path().join("node");
    let file = dir.join(relay_client::CONFIG_FILE);
    let json = serde_json::json!({"url":"wss://relay.test", "domain":DOMAIN, "name":"n", "token":"key", "secret":"s".repeat(32)}).to_string();
    relay::write_private(&file, &(json.clone() + &" ".repeat(16384))).unwrap();
    assert!(ClientConfig::load(&dir).is_none());
    let sentinel = root.path().join("sentinel");
    relay::write_private(&sentinel, &json).unwrap();
    std::fs::remove_file(&file).unwrap();
    symlink(&sentinel, &file).unwrap();
    assert!(ClientConfig::load(&dir).is_none());
    let state = root.path().join("names.json");
    symlink(&sentinel, state.with_extension("tmp")).unwrap();
    let mut registry = relay::Registry::open(&state).unwrap();
    registry.register(1).unwrap();
    registry.flush().unwrap();
    assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), json);
}

// -- KW14 review findings -------------------------------------------------------------------------

#[test]
fn registrations_are_counted_per_ipv6_slash_64_and_a_mapped_v4_as_the_v4() {
    use std::net::IpAddr;
    let ip = |text: &str| text.parse::<IpAddr>().unwrap();
    assert_eq!(relay::source_key(ip("2001:db8:1:2:aaaa::1")), relay::source_key(ip("2001:db8:1:2:bbbb:cccc:dddd:eeee")), "one subscriber's /64 is one source");
    assert_ne!(relay::source_key(ip("2001:db8:1:2::1")), relay::source_key(ip("2001:db8:1:3::1")));
    assert_eq!(relay::source_key(ip("192.0.2.9")), ip("192.0.2.9"));
    assert_eq!(relay::source_key(ip("::ffff:192.0.2.9")), ip("192.0.2.9"));
}

#[tokio::test]
async fn a_new_name_is_on_disk_the_moment_it_is_issued() {
    let root = scratch("flush-now");
    let state = root.path().join("server").join("names.json");
    let w = world(&root.path(), Some(&state)).await;
    let config = opt_in(&w).await;
    // No wait for the 30 s tick and no drop of the relay: the table already names it.
    let text = std::fs::read_to_string(&state).unwrap();
    assert!(text.contains(&config.name), "{text}");
    assert!(!text.contains(&config.token), "only a hash of the token is kept");
}

#[tokio::test]
async fn a_name_whose_setup_cannot_be_saved_is_given_back_to_the_relay() {
    let root = scratch("save-fails");
    let w = world(&root.path(), None).await;
    // The node's folder sits under a regular file: the config cannot be written.
    let blocked = root.path().join("node").join("file");
    std::fs::write(&blocked, "x").unwrap();
    let dir = blocked.join("chat");
    let result = relay_client::setup(&dir, Some(&w.endpoint), false, &w.client_tls, &|_| {}, &|_: &str| Some("yes".to_string())).await;
    assert!(matches!(result, Err(SetupError::Local(_))), "{result:?}");
    wait_for("the unused name to be released", || w.relay.names() == 0).await;
    assert!(ClientConfig::load(&dir).is_none());
}

#[tokio::test]
async fn a_relay_with_a_certificate_from_an_unknown_authority_is_refused() {
    let root = scratch("untrusted");
    let w = world(&root.path(), None).await;
    // The node trusts another authority only: the relay's certificate does not chain to it.
    let other = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(other.cert.der().to_vec())).unwrap();
    let wrong: Tls = Some(Arc::new(rustls::ClientConfig::builder().with_root_certificates(roots).with_no_client_auth()));
    for tls in [wrong.clone(), None] {
        let result = relay_client::setup(&w.dir, Some(&w.endpoint), false, &tls, &|_| {}, &|_: &str| Some("yes".to_string())).await;
        assert!(matches!(result, Err(SetupError::Refused(_))), "{result:?}");
        assert!(ClientConfig::load(&w.dir).is_none(), "nothing is saved from a relay that could not be verified");
        assert_eq!(w.relay.names(), 0, "and nothing was registered");
    }
    // A name made with the right trust never opens a tunnel through the wrong one.
    let config = opt_in(&w).await;
    let (handler, calls, _) = counting(b"{}");
    let _tunnel = relay_client::run(config.clone(), handler, wrong);
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(!w.relay.tunnel_up(&config.name));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_client_that_finishes_tls_and_then_says_nothing_is_let_go_at_the_upgrade_deadline() {
    let root = scratch("stall");
    let w = world(&root.path(), None).await;
    let tcp = TcpStream::connect(w.relay.tunnel_address).await.unwrap();
    let connector = TlsConnector::from(w.client_tls.clone().unwrap());
    let mut tls = connector.connect(ServerName::try_from("localhost").unwrap(), tcp).await.unwrap();
    let started = Instant::now();
    let mut sink = Vec::new();
    let closed = tokio::time::timeout(relay::UPGRADE_WAIT + Duration::from_secs(4), tls.read_to_end(&mut sink)).await;
    assert!(closed.is_ok(), "the relay still holds a stalled connection after the deadline");
    assert!(started.elapsed() >= Duration::from_secs(8), "it was let go too early: {:?}", started.elapsed());
}

#[cfg(unix)]
#[tokio::test]
async fn the_service_stops_cleanly_on_sigterm() {
    let root = scratch("sigterm");
    let server = root.path().join("server");
    let made = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    std::fs::write(server.join("cert.pem"), made.cert.pem()).unwrap();
    std::fs::write(server.join("key.pem"), made.signing_key.serialize_pem()).unwrap();
    let conf = format!(
        "domain = \"relay.test\"\npublic_listen = \"127.0.0.1:0\"\ntunnel_listen = \"127.0.0.1:0\"\ncert = \"{0}/cert.pem\"\nkey = \"{0}/key.pem\"\nstate = \"{0}/names.json\"\n",
        server.display()
    );
    let conf_path = server.join("relay.conf");
    std::fs::write(&conf_path, conf).unwrap();
    let mut child = ChildGuard(std::process::Command::new(env!("CARGO_BIN_EXE_ragon-kakao-relay")).arg(&conf_path).spawn().unwrap());
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(child.try_wait().unwrap().is_none(), "the service did not start");
    assert!(std::process::Command::new("kill").args(["-TERM", &child.id().to_string()]).status().unwrap().success());
    let until = Instant::now() + Duration::from_secs(8);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > until {
            let _ = child.kill();
            panic!("it did not stop on SIGTERM");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(status.code(), Some(0), "stopped by the signal instead of ending on its own: no final write");
}

// -- review 1 of the fixes ------------------------------------------------------------------------

/// Opens `count` plain TCP connections and says nothing: each holds one connection permit of that side
/// until its TLS deadline.
async fn hold(address: std::net::SocketAddr, count: usize) -> Vec<TcpStream> {
    let mut held = Vec::new();
    for _ in 0..count {
        held.push(TcpStream::connect(address).await.unwrap());
    }
    held
}

#[tokio::test]
async fn a_full_tunnel_side_does_not_stop_kakao_requests_and_a_full_public_side_does_not_stop_nodes() {
    let root = scratch("pools");
    let w = world(&root.path(), None).await;
    let config = opt_in(&w).await;
    let (handler, _, _) = counting(br#"{"version":"2.0"}"#);
    let _tunnel = relay_client::run(config.clone(), handler, w.client_tls.clone());
    wait_for("the tunnel", || w.relay.tunnel_up(&config.name)).await;
    // Every tunnel permit taken (one is the live tunnel): Kakao's request still gets an answer.
    let idle = hold(w.relay.tunnel_address, relay::MAX_CONNECTIONS).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let reply = kakao(&w, &format!("{}.{DOMAIN}", config.name), &post("/kakao/wrong", b"{}")).await;
    assert!(status_line(&reply).contains("404"), "{}", status_line(&reply));
    drop(idle);
    // Every public permit taken: a node can still register.
    let idle = hold(w.relay.public_address, relay::MAX_CONNECTIONS).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let dir = root.path().join("another");
    std::fs::create_dir_all(&dir).unwrap();
    let result = relay_client::setup(&dir, Some(&w.endpoint), false, &w.client_tls, &|_| {}, &|_: &str| Some("yes".to_string())).await;
    assert!(result.is_ok(), "{result:?}");
    drop(idle);
}

/// A table that cannot be written whoever runs the test (root included): a directory sits where the
/// temporary file of the atomic write goes, so opening it for writing fails.
/// Makes the folder of `state` refuse new files, so the table cannot be published whatever name the
/// staged file gets. False when this process may write there anyway (a privileged user): the caller
/// then skips, since the failure cannot be produced.
#[cfg(unix)]
fn block_writes(state: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let parent = state.parent().unwrap();
    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o500)).unwrap();
    let probe = parent.join(".probe");
    if std::fs::File::create(&probe).is_ok() {
        let _ = std::fs::remove_file(&probe);
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700)).unwrap();
        eprintln!("skipped: this user can write to a read-only folder");
        return false;
    }
    true
}

#[cfg(unix)]
fn unblock_writes(state: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(state.parent().unwrap(), std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[tokio::test]
async fn no_name_is_issued_when_the_table_cannot_be_written() {
    let root = scratch("flush-fails");
    let state = root.path().join("server").join("names.json");
    let w = world(&root.path(), Some(&state)).await;
    if !block_writes(&state) { return; }
    let result = relay_client::setup(&w.dir, Some(&w.endpoint), false, &w.client_tls, &|_| {}, &|_: &str| Some("yes".to_string())).await;
    assert!(matches!(result, Err(SetupError::Refused(_))), "{result:?}");
    assert!(ClientConfig::load(&w.dir).is_none());
    assert_eq!(w.relay.names(), 0, "the unsaved name is not kept");
}

#[test]
fn a_malformed_name_table_is_never_opened_as_an_empty_or_partial_registry() {
    use serde_json::json;

    let root = scratch("invalid-registry");
    let state = root.path().join("server").join("names.json");
    let counts = json!({"requests": 1, "bytes": 8, "refusals": 0});
    let entry = json!({"token_hash": "a".repeat(64), "created": 1, "last_seen": 2, "days": {"1": counts}});
    let mut broken = vec![json!({}), json!({"names": []}), json!({"names": {"bad.name": entry}})];
    for (field, invalid) in [
        ("days", json!(null)),
        ("days", json!({"bad": counts})),
        ("days", json!({"1": counts, "01": counts})),
        ("days", json!({"1": {"requests": 1, "bytes": 8}})),
        ("token_hash", json!("short")),
    ] {
        let mut item = entry.clone();
        item[field] = invalid;
        broken.push(json!({"names": {"good": entry, "invalid": item}}));
    }
    for value in broken {
        std::fs::write(&state, value.to_string()).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&state, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
        assert_eq!(relay::Registry::open(&state).unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read_to_string(&state).unwrap(), value.to_string());
    }
}

#[test]
fn the_final_registry_snapshot_stays_closed_to_late_writers() {
    let root = scratch("closed-registry");
    let state = root.path().join("server").join("names.json");
    let mut registry = relay::Registry::open(&state).unwrap();
    let (name, _) = registry.register(0).unwrap();
    registry.finish().unwrap();
    let snapshot = std::fs::read(&state).unwrap();

    registry.touch(&name, 1);
    registry.record(&name, 4, false, 1);
    assert_eq!(registry.release_silent(relay::KEEP_SECONDS + 1, &|_| false), 0);
    assert!(!registry.release(&name));
    assert!(registry.register(1).is_none());
    registry.flush().unwrap();
    assert_eq!(std::fs::read(&state).unwrap(), snapshot);
}

#[tokio::test]
async fn opting_out_does_not_confirm_a_failed_registry_write() {
    let root = scratch("off-write-error");
    let state = root.path().join("server").join("names.json");
    let w = world(&root.path(), Some(&state)).await;
    let config = opt_in(&w).await;
    if !block_writes(&state) { return; }

    assert_eq!(relay_client::off(&w.dir, &w.client_tls).await.unwrap(), Some(false));
    assert!(ClientConfig::load(&w.dir).is_none());
    assert_eq!(w.relay.names(), 0);
    assert!(relay::Registry::open(&state).unwrap().contains(&config.name));

    unblock_writes(&state);
    w.relay.shutdown().await.unwrap();
    assert!(!relay::Registry::open(&state).unwrap().contains(&config.name));
}

#[tokio::test]
async fn a_counter_changed_after_the_last_periodic_flush_survives_the_stop() {
    let root = scratch("final-write");
    let state = root.path().join("server").join("names.json");
    let w = world(&root.path(), Some(&state)).await;
    let config = opt_in(&w).await;
    let (handler, _, _) = counting(b"{}");
    let _t = relay_client::run(config.clone(), handler, w.client_tls.clone());
    wait_for("the tunnel", || w.relay.tunnel_up(&config.name)).await;
    let (sni, target) = (format!("{}.{DOMAIN}", config.name), format!("/kakao/{}", config.secret));
    assert!(status_line(&kakao(&w, &sni, &post(&target, b"{}")).await).contains("200"));
    let before = w.relay.totals(&config.name);
    assert_eq!(before.requests, 1);
    // The 30 s tick has not run: the file on disk still has no request.
    assert_eq!(relay::Registry::open(&state).unwrap().totals(&config.name).requests, 0);
    w.relay.shutdown().await.unwrap();
    assert_eq!(relay::Registry::open(&state).unwrap().totals(&config.name).requests, 1, "the stop lost the counter");
}

#[tokio::test]
async fn a_failed_final_write_is_reported_by_the_stop() {
    let root = scratch("final-fails");
    let state = root.path().join("server").join("names.json");
    let w = world(&root.path(), Some(&state)).await;
    let _ = opt_in(&w).await;
    if !block_writes(&state) { return; }
    assert!(w.relay.shutdown().await.is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn the_service_exits_non_zero_when_its_final_write_fails() {
    let root = scratch("sigterm-fails");
    let server = root.path().join("server");
    let made = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    std::fs::write(server.join("cert.pem"), made.cert.pem()).unwrap();
    std::fs::write(server.join("key.pem"), made.signing_key.serialize_pem()).unwrap();
    let conf = format!(
        "domain = \"relay.test\"\npublic_listen = \"127.0.0.1:0\"\ntunnel_listen = \"127.0.0.1:0\"\ncert = \"{0}/cert.pem\"\nkey = \"{0}/key.pem\"\nstate = \"{0}/names.json\"\n",
        server.display()
    );
    let conf_path = server.join("relay.conf");
    std::fs::write(&conf_path, conf).unwrap();
    let mut child = ChildGuard(std::process::Command::new(env!("CARGO_BIN_EXE_ragon-kakao-relay")).arg(&conf_path).spawn().unwrap());
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(child.try_wait().unwrap().is_none(), "the service did not start");
    if !block_writes(&server.join("names.json")) { return; }
    assert!(std::process::Command::new("kill").args(["-TERM", &child.id().to_string()]).status().unwrap().success());
    let until = Instant::now() + Duration::from_secs(8);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > until {
            let _ = child.kill();
            panic!("it did not stop on SIGTERM");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(status.code(), Some(1), "a failed final write must end the process non-zero");
}

#[tokio::test]
async fn a_request_in_flight_at_the_stop_is_cancelled_and_never_counted() {
    check_in_flight_stop(true).await;
}

#[tokio::test]
async fn dropping_the_relay_cancels_its_in_flight_connections() {
    check_in_flight_stop(false).await;
}

#[tokio::test]
async fn cancelling_shutdown_still_closes_both_listeners() {
    use futures::FutureExt;

    let root = scratch("cancel-shutdown");
    let w = world(&root.path(), None).await;
    let addresses = [w.relay.public_address, w.relay.tunnel_address];
    // On the current-thread runtime the listeners cannot finish while we poll shutdown once.
    assert!(w.relay.shutdown().now_or_never().is_none());
    for address in addresses {
        wait_for("the listener to close", || std::net::TcpListener::bind(address).is_ok()).await;
    }
}

async fn check_in_flight_stop(explicit_shutdown: bool) {
    let root = scratch("in-flight");
    let state = root.path().join("server").join("names.json");
    let w = world(&root.path(), Some(&state)).await;
    let config = opt_in(&w).await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let entered = Arc::new(AtomicUsize::new(0));
    let (g, e) = (gate.clone(), entered.clone());
    let handler: Handler = Arc::new(move |_| {
        let (g, e) = (g.clone(), e.clone());
        Box::pin(async move {
            e.fetch_add(1, Ordering::SeqCst);
            g.notified().await;
            Some(b"{}".to_vec())
        })
    });
    let _t = relay_client::run(config.clone(), handler, w.client_tls.clone());
    wait_for("the tunnel", || w.relay.tunnel_up(&config.name)).await;
    let (sni, target) = (format!("{}.{DOMAIN}", config.name), format!("/kakao/{}", config.secret));
    let address = w.relay.public_address;
    let request = tokio::spawn(async move { kakao_at(address, &sni, &post(&target, b"{}")).await });
    wait_for("the request to reach the handler", || entered.load(Ordering::SeqCst) == 1).await;
    if explicit_shutdown {
        w.relay.shutdown().await.unwrap();
    } else {
        drop(w.relay);
    }
    // The handler answers only now, after the stop: the connection must already be gone.
    gate.notify_waiters();
    let reply = request.await.unwrap();
    assert!(!status_line(&reply).contains("200"), "a request answered after the final write: {}", status_line(&reply));
    let table = relay::Registry::open(&state).unwrap();
    assert_eq!(table.totals(&config.name).requests, 0, "a request in flight at the stop was counted");
}

#[cfg(unix)]
#[tokio::test]
async fn the_service_persists_a_counted_request_and_exits_zero_on_sigterm() {
    let root = scratch("sigterm-ok");
    let server = root.path().join("server");
    let reserve = || std::net::TcpListener::bind(std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 0))).unwrap();
    let ports = (reserve(), reserve());
    let (public, tunnel) = (ports.0.local_addr().unwrap(), ports.1.local_addr().unwrap());
    let made = rcgen::generate_simple_self_signed(vec!["localhost".to_string(), format!("*.{DOMAIN}")]).unwrap();
    std::fs::write(server.join("cert.pem"), made.cert.pem()).unwrap();
    std::fs::write(server.join("key.pem"), made.signing_key.serialize_pem()).unwrap();
    let conf = format!(
        "domain = \"{DOMAIN}\"\npublic_listen = \"{public}\"\ntunnel_listen = \"{tunnel}\"\ncert = \"{0}/cert.pem\"\nkey = \"{0}/key.pem\"\nstate = \"{0}/names.json\"\n",
        server.display()
    );
    let conf_path = server.join("relay.conf");
    std::fs::write(&conf_path, conf).unwrap();
    drop(ports);
    let mut child = ChildGuard(std::process::Command::new(env!("CARGO_BIN_EXE_ragon-kakao-relay")).arg(&conf_path).spawn().unwrap());
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(made.cert.der().to_vec())).unwrap();
    let client_tls: Tls = Some(Arc::new(rustls::ClientConfig::builder().with_root_certificates(roots).with_no_client_auth()));
    let endpoint = Endpoint { url: format!("wss://localhost:{}", tunnel.port()), domain: DOMAIN.to_string() };
    let node = root.path().join("node");
    let mut registered = false;
    for _ in 0..100 {
        if relay_client::setup(&node, Some(&endpoint), false, &client_tls, &|_| {}, &|_: &str| Some("yes".to_string())).await.is_ok() {
            registered = true;
            break;
        }
        assert!(child.try_wait().unwrap().is_none(), "the service died at start");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(registered, "the node could not register with the child service");
    let config = ClientConfig::load(&node).unwrap();
    let (handler, _, _) = counting(b"{}");
    let _t = relay_client::run(config.clone(), handler, client_tls.clone());
    let (sni, target) = (format!("{}.{DOMAIN}", config.name), format!("/kakao/{}", config.secret));
    let mut counted = false;
    for _ in 0..100 {
        if status_line(&kakao_at(public, &sni, &post(&target, b"{}")).await).contains("200") {
            counted = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(counted, "no counted request went through the child service");
    let state = server.join("names.json");
    let before = relay::Registry::open(&state).unwrap().totals(&config.name);
    assert_eq!(before.requests - before.refusals, 0, "the periodic flush already saved the successful request");
    assert!(std::process::Command::new("kill").args(["-TERM", &child.id().to_string()]).status().unwrap().success());
    let until = Instant::now() + Duration::from_secs(8);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > until {
            let _ = child.kill();
            panic!("it did not stop on SIGTERM");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(status.code(), Some(0), "a successful final write must end the process with 0");
    let restarted = world(&root.path(), Some(&state)).await;
    let after = restarted.relay.totals(&config.name);
    assert_eq!(after.requests - after.refusals, 1, "the restarted relay lost the successful request");
    restarted.relay.shutdown().await.unwrap();
}
