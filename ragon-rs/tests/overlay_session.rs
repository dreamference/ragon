//! A session to a node by its overlay name is TLS under the node's pin, proven at every start
//! (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §16.4.1; tests T1, T3, T4, T9, T16, T17, T19, T20, T22).
//!
//! Everything runs on loopback and offline: a fake node (a TLS listener under a test gate CA that
//! names the overlay name), a squatter (the same name under another CA), a relay (a TCP forwarder
//! that records every byte), a plain-HTTP listener and a node whose certificate lacks the overlay
//! name. The overlay name reaches them through the resolver seam, never through DNS.

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ragon_launcher::auth::{self, OverlayProof, Secured};
use ragon_launcher::proxy;
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

const OVERLAY: &str = "ragon-11111111-aaaa.netbird.selfhosted";
const NODE: &str = "11111111-aaaa";
const PROMPT: &str = "PROMPT-TEXT-THE-RELAY-MUST-NOT-SEE";

/// The launcher's binding is process-wide; tests that touch it take turns.
static SERIAL: Mutex<()> = Mutex::new(());

struct Ca {
    cert: rcgen::Certificate,
    issuer: rcgen::Issuer<'static, KeyPair>,
}

fn ca(name: &str) -> Ca {
    let mut params = CertificateParams::new(Vec::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.distinguished_name.push(DnType::CommonName, name);
    let key = KeyPair::generate().unwrap();
    let cert = params.clone().self_signed(&key).unwrap();
    Ca { cert, issuer: rcgen::Issuer::new(params, key) }
}

fn acceptor(ca: &Ca, names: &[&str]) -> TlsAcceptor {
    let params = CertificateParams::new(names.iter().map(|name| name.to_string()).collect::<Vec<_>>()).unwrap();
    let key = KeyPair::generate().unwrap();
    let leaf = params.signed_by(&key, &ca.issuer).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf.der().clone()], rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into())
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

/// What a fake node does with `/ragon/v1/info`.
#[derive(Clone, Copy)]
enum Info {
    /// The info of a node that follows this primary.
    Follows(&'static str),
    Answer,
    Busy,
    Redirect(SocketAddr),
    /// The right info with a megabyte behind it.
    Large,
}

/// What the fake node was sent, request by request (request line and body).
type Requests = Arc<Mutex<Vec<String>>>;

/// A fake node under `ca`: serves its info and `/v1/models` over TLS; records every request.
async fn node(ca: &Ca, names: &[&str], id: &str, info: Info) -> (SocketAddr, Requests) {
    let tls = acceptor(ca, names);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Requests = Arc::default();
    let log = seen.clone();
    let id = id.to_string();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { return };
            let (tls, log, id) = (tls.clone(), log.clone(), id.clone());
            tokio::spawn(async move {
                let Ok(mut stream) = tls.accept(stream).await else { return };
                let mut buf = vec![0u8; 16384];
                let Ok(n) = stream.read(&mut buf).await else { return };
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                log.lock().unwrap().push(request.clone());
                let path = request.split_whitespace().nth(1).unwrap_or("").to_string();
                let reply = match (path.as_str(), info) {
                    ("/ragon/v1/info", Info::Follows(primary)) => {
                        json(&format!(r#"{{"node_id":"{id}","name":"spark-1","primary_id":null,"follows":"{primary}"}}"#))
                    }
                    ("/ragon/v1/info", Info::Redirect(to)) => {
                        format!("HTTP/1.1 302 Found\r\nLocation: http://{to}/elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    }
                    ("/ragon/v1/info", Info::Answer) => json(&format!(r#"{{"node_id":"{id}","node_name":"spark-1","accounts":true}}"#)),
                    ("/ragon/v1/info", Info::Busy) => "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                    ("/ragon/v1/info", Info::Large) => {
                        json(&format!(r#"{{"node_id":"{id}","node_name":"spark-1","accounts":true,"pad":"{}"}}"#, "x".repeat(1 << 20)))
                    }
                    ("/v1/models", _) => json(r#"{"data":[{"id":"m"}]}"#),
                    _ => json(r#"{"ok":true}"#),
                };
                let _ = stream.write_all(reply.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    (addr, seen)
}

/// One address for two nodes, as two machines with the same model port have: a connection goes to
/// `named` when its TLS greeting, which is plain text, asks for `name`, else to `other`.
async fn by_name(name: &'static str, named: SocketAddr, other: SocketAddr) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut greeting = vec![0u8; 16384];
                let Ok(size) = stream.peek(&mut greeting).await else { return };
                let meant = greeting[..size].windows(name.len()).any(|part| part == name.as_bytes());
                let Ok(mut to) = TcpStream::connect(if meant { named } else { other }).await else { return };
                let _ = tokio::io::copy_bidirectional(&mut stream, &mut to).await;
            });
        }
    });
    addr
}

fn json(body: &str) -> String {
    format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

/// A TCP forwarder to `target` that records every byte in both directions.
async fn relay(target: SocketAddr) -> (SocketAddr, Arc<Mutex<Vec<u8>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let bytes: Arc<Mutex<Vec<u8>>> = Arc::default();
    let log = bytes.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut client, _)) = listener.accept().await else { return };
            let log = log.clone();
            tokio::spawn(async move {
                let Ok(mut upstream) = TcpStream::connect(target).await else { return };
                let (mut cr, mut cw) = client.split();
                let (mut ur, mut uw) = upstream.split();
                let up = async {
                    let mut buf = [0u8; 8192];
                    while let Ok(n) = cr.read(&mut buf).await {
                        if n == 0 || uw.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                        log.lock().unwrap().extend_from_slice(&buf[..n]);
                    }
                    let _ = uw.shutdown().await;
                };
                let down = async {
                    let mut buf = [0u8; 8192];
                    while let Ok(n) = ur.read(&mut buf).await {
                        if n == 0 || cw.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                        log.lock().unwrap().extend_from_slice(&buf[..n]);
                    }
                    let _ = cw.shutdown().await;
                };
                tokio::join!(up, down);
            });
        }
    });
    (addr, bytes)
}

/// A listener that answers plain HTTP and counts the connections it gets, with what it read.
async fn plain() -> (SocketAddr, Arc<AtomicUsize>, Arc<Mutex<Vec<u8>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let read: Arc<Mutex<Vec<u8>>> = Arc::default();
    let (counter, log) = (count.clone(), read.clone());
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            counter.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 4096];
            if let Ok(n) = stream.read(&mut buf).await {
                log.lock().unwrap().extend_from_slice(&buf[..n]);
            }
            let _ = stream.write_all(json(&format!(r#"{{"node_id":"{NODE}","node_name":"spark-1"}}"#)).as_bytes()).await;
        }
    });
    (addr, count, read)
}

/// A Codex home holding `ca`'s certificate as the pin of node `id`.
fn home(tag: &str, pinned: Option<(&str, &Ca)>) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-overlay-session-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    if let Some((id, ca)) = pinned {
        let file = auth::pin::path(&dir, id);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, ca.cert.pem()).unwrap();
    }
    dir
}

/// The overlay name resolves to `addr`; any other name fails the test.
fn resolves_to(addr: SocketAddr) -> impl Fn(&str, u16) -> Vec<SocketAddr> + Sync {
    move |name, _| {
        assert_eq!(name, OVERLAY, "only the overlay name may be resolved");
        vec![addr]
    }
}

#[test]
async fn a_node_that_proves_itself_under_the_pin_is_used_at_its_overlay_name() {
    let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let gate = ca("gate");
    let (addr, seen) = node(&gate, &[OVERLAY, "spark-1.local"], NODE, Info::Answer).await;
    let home = home("proven", Some((NODE, &gate)));
    let proven = auth::prove_overlay(&resolves_to(addr), OVERLAY, addr.port(), &home, NODE).await.expect("proven");
    assert_eq!(proven.node_name, "spark-1");
    assert_eq!(proven.binding.name, OVERLAY);
    assert_eq!(seen.lock().unwrap().len(), 1, "one request, the info document");

    // T1: the launcher's own clients now reach the name through the binding, with the system
    // resolver never asked (the name is not in DNS), the pin as the only root, no redirect.
    proxy::bind_overlay(Some(proven.binding));
    let client = proxy::direct_client(Duration::from_secs(3)).unwrap();
    let url = format!("https://{OVERLAY}:{}/v1/models", addr.port());
    assert!(client.get(&url).send().await.unwrap().status().is_success());
    proxy::bind_overlay(None);
}

#[test]
async fn without_a_pin_nothing_is_resolved_or_sent() {
    // T5, T20: the listener fails the test on any connection, the resolver on any call.
    let gate = ca("gate");
    let (addr, count, _) = plain().await;
    let _ = gate;
    let home = home("nopin", None);
    let nothing = |_: &str, _: u16| -> Vec<SocketAddr> { panic!("the resolver was asked without a pin") };
    let refused = auth::prove_overlay(&nothing, OVERLAY, addr.port(), &home, NODE).await.unwrap_err();
    assert_eq!(refused, OverlayProof::NoPin);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert!(auth::NO_PIN_OVERLAY.contains("cannot check your node's identity over the VPN"));
}

#[test]
async fn a_squatter_with_the_name_under_another_ca_is_refused_without_advising_a_reset() {
    // T3: the same name and the same id, signed by a CA this machine does not hold.
    let gate = ca("gate");
    let squatter_ca = ca("squatter");
    let (addr, seen) = node(&squatter_ca, &[OVERLAY], NODE, Info::Answer).await;
    let home = home("squatter", Some((NODE, &gate)));
    let refused = auth::prove_overlay(&resolves_to(addr), OVERLAY, addr.port(), &home, NODE).await.unwrap_err();
    assert!(matches!(refused, OverlayProof::Failed(_)), "{refused:?}");
    assert!(seen.lock().unwrap().is_empty(), "the squatter never completed a request");
}

#[test]
async fn a_node_that_answers_as_another_node_is_refused() {
    let gate = ca("gate");
    let (addr, _) = node(&gate, &[OVERLAY], "22222222-2222-4222-8222-222222222222", Info::Answer).await;
    let home = home("otherid", Some((NODE, &gate)));
    let refused = auth::prove_overlay(&resolves_to(addr), OVERLAY, addr.port(), &home, NODE).await.unwrap_err();
    assert!(matches!(&refused, OverlayProof::Failed(why) if why.contains("22222222-2222-4222-8222-222222222222")), "{refused:?}");
}

#[test]
async fn a_relay_in_front_of_the_node_sees_ciphertext_only() {
    // T4: the session completes through a plain TCP forwarder and the forwarder never sees the prompt.
    let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let gate = ca("gate");
    let (real, _) = node(&gate, &[OVERLAY], NODE, Info::Answer).await;
    let (relayed, bytes) = relay(real).await;
    let home = home("relay", Some((NODE, &gate)));
    let proven = auth::prove_overlay(&resolves_to(relayed), OVERLAY, relayed.port(), &home, NODE).await.expect("proven through the relay");
    proxy::bind_overlay(Some(proven.binding));
    let client = proxy::direct_client(Duration::from_secs(3)).unwrap();
    let url = format!("https://{OVERLAY}:{}/v1/chat/completions", relayed.port());
    let answer = client.post(&url).body(format!(r#"{{"prompt":"{PROMPT}"}}"#)).send().await.unwrap();
    assert!(answer.status().is_success());
    proxy::bind_overlay(None);
    let seen = bytes.lock().unwrap().clone();
    assert!(!seen.is_empty());
    assert!(!seen.windows(PROMPT.len()).any(|window| window == PROMPT.as_bytes()), "the relay saw the prompt");
}

#[test]
async fn a_peer_that_answers_plain_http_only_gets_no_plain_request() {
    // T16: a pin is held, a plain-HTTP listener sits at the name; only TLS bytes reach it.
    let gate = ca("gate");
    let (addr, count, read) = plain().await;
    let home = home("downgrade", Some((NODE, &gate)));
    let refused = auth::prove_overlay(&resolves_to(addr), OVERLAY, addr.port(), &home, NODE).await.unwrap_err();
    assert!(matches!(refused, OverlayProof::Failed(_)), "{refused:?}");
    assert!(count.load(Ordering::SeqCst) >= 1, "the handshake reached it");
    let read = read.lock().unwrap().clone();
    assert!(!read.starts_with(b"GET ") && !read.starts_with(b"POST "), "a plain request was sent");
}

#[test]
async fn a_pin_larger_than_the_limit_proves_nothing_and_nothing_is_asked() {
    // The file holds the CA that signs the node, so only the rule about its size refuses it.
    let gate = ca("gate");
    let (addr, seen) = node(&gate, &[OVERLAY], NODE, Info::Answer).await;
    let home = home("large-pin", Some((NODE, &gate)));
    let file = auth::pin::path(&home, NODE);
    let pem = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{pem}{}", "\n".repeat(64 << 10))).unwrap();
    let resolver = |_: &str, _: u16| -> Vec<SocketAddr> { panic!("resolved without a usable pin") };
    let refused = auth::prove_overlay(&resolver, OVERLAY, addr.port(), &home, NODE).await.unwrap_err();
    assert_eq!(refused, OverlayProof::NoPin);
    assert!(seen.lock().unwrap().is_empty(), "the node was asked");
}

#[test]
async fn an_info_larger_than_the_limit_proves_nothing() {
    let gate = ca("gate");
    let (addr, _) = node(&gate, &[OVERLAY], NODE, Info::Large).await;
    let home = home("large-info", Some((NODE, &gate)));
    let refused = auth::prove_overlay(&resolves_to(addr), OVERLAY, addr.port(), &home, NODE).await.unwrap_err();
    assert!(matches!(&refused, OverlayProof::Failed(why) if why.contains("far more")), "{refused:?}");
}

#[test]
async fn a_node_whose_certificate_lacks_the_overlay_name_must_be_updated() {
    // T17: it holds the key (the proof by id passes by its label) but not the name.
    let gate = ca("gate");
    let (addr, _) = node(&gate, &["spark-1.local"], NODE, Info::Answer).await;
    let home = home("outdated", Some((NODE, &gate)));
    let refused = auth::prove_overlay(&resolves_to(addr), OVERLAY, addr.port(), &home, NODE).await.unwrap_err();
    assert_eq!(refused, OverlayProof::Outdated);
}

#[test]
async fn a_redirect_from_the_peer_is_not_followed() {
    // T22: the answer to the info request redirects to a plain listener, which must stay untouched.
    let gate = ca("gate");
    let (elsewhere, count, _) = plain().await;
    let (addr, _) = node(&gate, &[OVERLAY], NODE, Info::Redirect(elsewhere)).await;
    let home = home("redirect", Some((NODE, &gate)));
    let refused = auth::prove_overlay(&resolves_to(addr), OVERLAY, addr.port(), &home, NODE).await.unwrap_err();
    assert!(matches!(&refused, OverlayProof::Failed(why) if why.contains("redirect")), "{refused:?}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(count.load(Ordering::SeqCst), 0, "the redirect target was contacted");
}

#[test]
async fn a_name_that_does_not_resolve_is_said_so_and_a_swapped_in_squatter_is_refused_at_the_next_start() {
    // T19: the proof is made again at every start, nothing proven is carried over.
    let gate = ca("gate");
    let (real, _) = node(&gate, &[OVERLAY], NODE, Info::Answer).await;
    let home = home("again", Some((NODE, &gate)));
    assert!(auth::prove_overlay(&resolves_to(real), OVERLAY, real.port(), &home, NODE).await.is_ok());
    let squatter_ca = ca("squatter");
    let (squatter, _) = node(&squatter_ca, &[OVERLAY], NODE, Info::Answer).await;
    let second = auth::prove_overlay(&resolves_to(squatter), OVERLAY, squatter.port(), &home, NODE).await.unwrap_err();
    assert!(matches!(second, OverlayProof::Failed(_)), "{second:?}");
    let silent = |_: &str, _: u16| Vec::new();
    assert_eq!(auth::prove_overlay(&silent, OVERLAY, real.port(), &home, NODE).await.unwrap_err(), OverlayProof::Unresolved);
}

#[test]
async fn a_host_on_the_overlay_without_a_proven_binding_is_refused_before_any_connection() {
    // T20 and T25 (the name half): `secure_gate` and `ragon login` take no first-use pin over the overlay.
    let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    proxy::bind_overlay(None);
    let (addr, count, _) = plain().await;
    let home = home("destination", None);
    let host = format!("http://{OVERLAY}:{}", addr.port());
    let refused = auth::secure_gate(&host, &home, NODE, "spark-1").await.unwrap_err();
    assert!(refused.to_string().contains("cannot check your node's identity"), "{refused}");
    let gate = format!("https://{OVERLAY}:{}", addr.port());
    let refused = auth::commands::connect(&gate, &home).await.err().expect("refused");
    assert!(refused.to_string().contains("cannot check your node's identity"), "{refused}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(count.load(Ordering::SeqCst), 0, "no connection was made");
    assert!(!auth::pin::path(&home, NODE).exists(), "no pin was taken");

    // With a binding for that name the same host is the pinned https gate.
    let gate_ca = ca("gate");
    let (real, _) = node(&gate_ca, &[OVERLAY], NODE, Info::Answer).await;
    let pinned = self::home("destination-bound", Some((NODE, &gate_ca)));
    let proven = auth::prove_overlay(&resolves_to(real), OVERLAY, real.port(), &pinned, NODE).await.unwrap();
    proxy::bind_overlay(Some(proven.binding));
    let host = format!("http://{OVERLAY}:{}", real.port());
    assert_eq!(auth::secure_gate(&host, &pinned, NODE, "spark-1").await.unwrap(), Secured::Https(format!("https://{OVERLAY}:{}", real.port())));
    proxy::bind_overlay(None);
}

#[test]
fn only_names_under_the_overlay_domain_count_as_the_overlay() {
    for yes in [
        "http://ragon-11111111-aaaa.netbird.selfhosted:8000",
        "https://mightling-11111111-aaaa.netbird.selfhosted",
        "https://RAGON-11111111-AAAA.NetBird.SelfHosted.:8000/v1",
        // Forms the URL standard reads as the same host, which `reqwest` connects to.
        "http://ragon-11111111-aaaa.netbird%2Eselfhosted:8000",
        "http://ragon-11111111-aaaa.netbird\u{3002}selfhosted:8000",
        "ragon-11111111-aaaa.netbird.selfhosted:8000",
    ] {
        assert!(proxy::is_overlay_host(yes), "{yes}");
    }
    for no in ["http://192.168.1.20:8000", "https://spark-1.local:8000", "https://evilnetbird.selfhosted", "https://netbird.selfhosted.example.com"] {
        assert!(!proxy::is_overlay_host(no), "{no}");
    }
}

/// Codex's own client builder, the one every model request goes through, reads the pin from the
/// environment like the real process does.
fn codex_client(pin: &std::path::Path, native_roots: Option<&std::path::Path>) -> reqwest::Client {
    // SAFETY: the test holds SERIAL, and no other test reads these variables.
    unsafe {
        std::env::set_var("CODEX_CA_CERTIFICATE", pin);
        match native_roots {
            Some(file) => std::env::set_var("SSL_CERT_FILE", file),
            None => std::env::remove_var("SSL_CERT_FILE"),
        }
    }
    codex_http_client::build_reqwest_client_with_custom_ca(reqwest::Client::builder().timeout(Duration::from_secs(3))).expect("codex client")
}

#[test]
async fn codexs_own_client_reaches_the_overlay_name_under_the_pin_alone() {
    // T1 (Codex's builder), T9, T18, T22: bound name, no resolver, pin-only roots, no redirect.
    let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let gate = ca("gate");
    let (real, _) = node(&gate, &[OVERLAY], NODE, Info::Answer).await;
    let home = home("codex", Some((NODE, &gate)));
    let proven = auth::prove_overlay(&resolves_to(real), OVERLAY, real.port(), &home, NODE).await.expect("proven");
    assert_eq!(proven.binding.node_id, NODE);
    let pin = proven.binding.ca_path.clone();
    proxy::bind_overlay(Some(proven.binding));
    let url = format!("https://{OVERLAY}:{}/v1/models", real.port());
    assert!(codex_client(&pin, None).get(&url).send().await.unwrap().status().is_success());

    // Another node's gate CA sits where the OS roots would: a certificate for this overlay name under
    // it is refused, because the pin is the only root.
    let other = ca("another node's gate");
    let (squatter, _) = node(&other, &[OVERLAY], NODE, Info::Answer).await;
    let roots = home.join("os-roots.pem");
    std::fs::write(&roots, other.cert.pem()).unwrap();
    proxy::bind_overlay(Some(proxy::OverlayBinding { node_id: NODE.into(), name: OVERLAY.into(), addresses: vec![squatter], ca_pem: gate.cert.pem().into_bytes(), ca_path: pin.clone() }));
    let url = format!("https://{OVERLAY}:{}/v1/models", squatter.port());
    assert!(codex_client(&pin, Some(&roots)).get(&url).send().await.is_err(), "the pin is the only root");

    // Control: with no binding the same client does take the OS roots, so the refusal above is the
    // patch's doing, not an artefact of the fixture.
    proxy::bind_overlay(None);
    let (local, _) = node(&other, &["localhost"], NODE, Info::Answer).await;
    let direct = format!("https://localhost:{}/v1/models", local.port());
    assert!(codex_client(&pin, Some(&roots)).get(&direct).send().await.unwrap().status().is_success(), "the OS roots are honoured when nothing is bound");
}

/// T22 for the clients that ask for a proxy at every hop: they follow redirects themselves.
#[test]
async fn codexs_pool_follows_no_redirect_from_the_bound_node() {
    use codex_http_client::{ClientRouteClass, HttpClientFactory, OutboundProxyPolicy, RouteAwareClientPool};
    let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (gate, (elsewhere, connections, _)) = (ca("gate"), plain().await);
    let (real, _) = node(&gate, &[OVERLAY], NODE, Info::Redirect(elsewhere)).await;
    let ca_path = home("pool-redirect", Some((NODE, &gate))).join("unused.pem");
    proxy::bind_overlay(Some(proxy::OverlayBinding { node_id: NODE.into(), name: OVERLAY.into(), addresses: vec![real], ca_pem: gate.cert.pem().into_bytes(), ca_path }));
    let pool = RouteAwareClientPool::new(HttpClientFactory::new(OutboundProxyPolicy::RespectSystemProxy), ClientRouteClass::Other);
    let answer = pool.get(format!("https://{OVERLAY}:{}/ragon/v1/info", real.port())).send().await.unwrap();
    assert_eq!((answer.status().as_u16(), connections.load(Ordering::SeqCst)), (302, 0));
    proxy::bind_overlay(None);
}

/// A remembered node: id `NODE`, known at `OVERLAY`, with the model port of `addr`.
fn remembered(addr: SocketAddr) -> ragon_node_locator::Node {
    ragon_node_locator::Node { node: NODE.into(), remote: OVERLAY.into(), model_port: addr.port(), ..ragon_node_locator::Node::default() }
}

#[test]
async fn a_node_that_gives_no_info_is_not_accused_of_squatting() {
    // §16.5: "no answer" and "busy" are not the proof's failure.
    let gate = ca("gate");
    let home = home("silent", Some((NODE, &gate)));
    let (_held, closed) = closed_port();
    let refused = auth::prove_overlay(&resolves_to(closed), OVERLAY, closed.port(), &home, NODE).await.unwrap_err();
    assert!(matches!(refused, OverlayProof::NoAnswer(_)), "{refused:?}");
    // A session waits for such a primary (FRONTDOOR R47).
    let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let away = ragon_launcher::node::overlay_session(&resolves_to(closed), Some(&home), &remembered(closed)).await.unwrap_err();
    assert!(away.is::<ragon_launcher::node::Down>(), "{away}");
}

#[test]
async fn a_refusal_for_a_node_silent_at_both_ports_names_both() {
    // Tracker #2563: the model port and the door were both asked; the refusal named one.
    let gate = ca("gate");
    let home = home("silent-both", Some((NODE, &gate)));
    let (_held, closed) = closed_port();
    let refused = auth::prove_overlay(&resolves_to(closed), OVERLAY, closed.port(), &home, NODE).await.unwrap_err();
    let text = ragon_launcher::node::overlay_refusal(&remembered(closed), &refused);
    assert!(text.contains(&format!("port {}", closed.port())) && text.contains("port 443"), "{text}");
}

#[test]
async fn the_session_url_is_https_at_the_overlay_name_and_a_failed_proof_leaves_nothing_bound() {
    // T1 (launcher half), T3, T19 through `overlay_session`, the function every start calls.
    let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let gate = ca("gate");
    let (real, _) = node(&gate, &[OVERLAY], NODE, Info::Answer).await;
    let home = home("session", Some((NODE, &gate)));
    let url = ragon_launcher::node::overlay_session(&resolves_to(real), Some(&home), &remembered(real)).await.expect("session");
    assert_eq!(url, format!("https://{OVERLAY}:{}", real.port()));
    assert!(proxy::overlay_binding().is_some_and(|bound| bound.covers(&url)));

    // The next start meets a squatter: refused, and the earlier binding is gone.
    let other = ca("squatter");
    let (squatter, _) = node(&other, &[OVERLAY], NODE, Info::Answer).await;
    let refused = ragon_launcher::node::overlay_session(&resolves_to(squatter), Some(&home), &remembered(squatter)).await.unwrap_err();
    assert!(refused.to_string().contains("did not prove it is") && !refused.to_string().contains("reset-pin"), "{refused}");
    assert!(proxy::overlay_binding().is_none());
}

/// A port of this machine that refuses every connection: bound, never listening. It is taken as long
/// as the socket lives.
fn closed_port() -> (tokio::net::TcpSocket, SocketAddr) {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = socket.local_addr().unwrap();
    (socket, addr)
}

#[test]
async fn a_primary_whose_model_port_is_closed_is_reached_at_its_door_over_the_vpn() {
    // Tracker #2186. The test's door is at a port of its own: the resolver names it for port 443.
    let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    const DOOR: u16 = ragon_node_locator::DOOR_PORT;
    let gate = ca("gate");
    let home = home("door", Some((NODE, &gate)));
    let (_held, closed) = closed_port();
    let at = |door: SocketAddr| {
        move |name: &str, port: u16| {
            assert_eq!(name, OVERLAY, "only the overlay name may be resolved");
            vec![if port == DOOR { door } else { closed }]
        }
    };

    let (door, seen) = node(&gate, &[OVERLAY], NODE, Info::Answer).await;
    let url = ragon_launcher::node::overlay_session(&at(door), Some(&home), &remembered(closed)).await.expect("a session at the door");
    assert_eq!(url, format!("https://{OVERLAY}:{DOOR}"));
    let bound = proxy::overlay_binding().expect("bound");
    assert!(bound.covers(&url) && bound.addresses == [door]);
    let client = proxy::direct_client(Duration::from_secs(3)).unwrap();
    assert!(client.get(format!("{url}/v1/models")).send().await.unwrap().status().is_success());
    assert_eq!(seen.lock().unwrap().len(), 2, "the info document and the request");

    let (busy, _) = node(&gate, &[OVERLAY], NODE, Info::Busy).await;
    let refused = ragon_launcher::node::overlay_session(&at(busy), Some(&home), &remembered(closed)).await.unwrap_err();
    let text = refused.to_string();
    assert!(text.contains("answered 503 on port 443"), "{text}");
    assert!(text.contains(&format!("did not answer on port {}", closed.port())), "{text}");

    // Whoever is at that port has to be the pinned node, by the same proof as at the model port.
    let stranger = ca("stranger");
    let (other_ca, sent) = node(&stranger, &[OVERLAY], NODE, Info::Answer).await;
    let (other_id, _) = node(&gate, &[OVERLAY], "22222222-2222-4222-8222-222222222222", Info::Answer).await;
    let refused = ragon_launcher::node::overlay_session(&at(other_id), Some(&home), &remembered(closed)).await.unwrap_err();
    assert!(refused.to_string().contains("did not prove it is") && !refused.is::<ragon_launcher::node::Down>(), "{refused}");
    assert!(proxy::overlay_binding().is_none());

    // Tracker #2401: another certificate there, or no TLS at all, is refused too and sent nothing, but the
    // node is only silent: an older door and another web server show the same.
    let (no_tls, count, read) = plain().await;
    for unknown in [other_ca, no_tls] {
        let refused = ragon_launcher::node::overlay_session(&at(unknown), Some(&home), &remembered(closed)).await.unwrap_err();
        let text = refused.to_string();
        assert!(refused.is::<ragon_launcher::node::Down>(), "{text}");
        assert!(text.contains("did not answer on port") && text.contains("port 443"), "{text}");
        assert!(!text.contains("is not your node") && !text.contains("reset-pin"), "{text}");
        assert!(proxy::overlay_binding().is_none());
    }
    assert!(sent.lock().unwrap().is_empty(), "a stranger is sent nothing");
    assert!(count.load(Ordering::SeqCst) >= 1, "it was asked");
    let read = read.lock().unwrap().clone();
    assert!(!read.starts_with(b"GET ") && !read.starts_with(b"POST "), "a plain request was sent");

    // One that answers at the model port and fails there is refused, whoever is at the door.
    let model_port = |name: &str, port: u16| {
        assert_eq!((name, port), (OVERLAY, other_ca.port()), "the door is not asked");
        vec![other_ca]
    };
    assert!(matches!(auth::prove_overlay(&model_port, OVERLAY, other_ca.port(), &home, NODE).await, Err(OverlayProof::Failed(_))));
}

#[test]
async fn a_remembered_overlay_machine_that_joined_a_cluster_leads_to_its_primary() {
    // Tracker #1109: only the primary is used, over the VPN too, and it proves itself under its own pin.
    let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    const PRIMARY: &str = "22222222-2222-4222-8222-222222222222";
    const PRIMARY_NAME: &str = "ragon-22222222-2222-4222-8222-222222222222.netbird.selfhosted";
    let (gate, primary_gate) = (ca("gate"), ca("primary"));
    let (member, sent) = node(&gate, &[OVERLAY], NODE, Info::Follows(PRIMARY)).await;
    let (primary, _) = node(&primary_gate, &[PRIMARY_NAME], PRIMARY, Info::Answer).await;
    // The primary is asked at the model port of the remembered machine.
    let both = by_name(PRIMARY_NAME, primary, member).await;
    let resolver = move |name: &str, _: u16| {
        assert!([OVERLAY, PRIMARY_NAME].contains(&name), "only the two overlay names may be resolved: {name}");
        vec![both]
    };
    let peer = || ragon_node_locator::node_peer(PRIMARY_NAME).unwrap();
    let start = async |home: &std::path::Path, peers: Vec<ragon_node_locator::Node>| {
        ragon_launcher::node::overlay_primary_session(&resolver, Some(home), &remembered(both), || peers).await
    };
    let home = home("joined", Some((NODE, &gate)));

    // The primary has no address on the VPN, or two machines claim it: one sentence that says what to do.
    for peers in [vec![], vec![peer(), peer()]] {
        let refused = start(&home, peers).await.unwrap_err().to_string();
        assert!(refused.contains("(node-22222222) has no address of its own on the VPN: start ragon once on"), "{refused}");
        assert!(proxy::overlay_binding().is_none());
    }
    // It has one, but this computer never met it: refused like every unproven machine.
    assert!(start(&home, vec![peer()]).await.unwrap_err().to_string().contains(auth::NO_PIN_OVERLAY));
    assert!(proxy::overlay_binding().is_none());

    let pin = auth::pin::path(&home, PRIMARY);
    std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
    std::fs::write(pin, primary_gate.cert.pem()).unwrap();
    let (url, used) = start(&home, vec![peer()]).await.expect("the primary");
    assert_eq!((url, used.unwrap().node), (format!("https://{PRIMARY_NAME}:{}", both.port()), PRIMARY.to_string()));
    assert!(proxy::overlay_binding().is_some_and(|bound| bound.node_id == PRIMARY));
    assert!(sent.lock().unwrap().iter().all(|request| request.starts_with("GET /ragon/v1/info ")), "the node was only asked who it is");
    proxy::bind_overlay(None);

    // A machine that follows no primary is used itself.
    let (alone, _) = node(&gate, &[OVERLAY], NODE, Info::Answer).await;
    let resolver = resolves_to(alone);
    let (url, used) = ragon_launcher::node::overlay_primary_session(&resolver, Some(&home), &remembered(alone), || panic!("not asked")).await.unwrap();
    assert_eq!((url, used), (format!("https://{OVERLAY}:{}", alone.port()), None));
    proxy::bind_overlay(None);
}

#[test]
async fn a_configured_overlay_host_is_proven_or_refused_never_used_as_it_is() {
    // T25: DREAMFERENCE_VLLM_HOST, `vllm_host` and a child process's inherited host all arrive here.
    let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (listening, count, _) = plain().await;
    let home = home("configured", None);
    let host = format!("http://{OVERLAY}:{}", listening.port());
    // No remembered node: no id to find a pin under, nothing is connected to, the text says why.
    let refused = ragon_launcher::node::overlay_host_session(&resolves_to(listening), Some(&home), &host, None).await.unwrap_err();
    assert!(refused.to_string().contains("joining once at home"), "{refused}");
    // A remembered node of another name does not make the host its own.
    let mut elsewhere = remembered(listening);
    elsewhere.remote = "ragon-99999999-zzzz.netbird.selfhosted".into();
    assert!(ragon_launcher::node::overlay_host_session(&resolves_to(listening), Some(&home), &host, Some(&elsewhere)).await.is_err());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(count.load(Ordering::SeqCst), 0, "no connection was made");

    // The remembered node's own name, with its pin and a node that proves itself: https under the pin.
    let gate = ca("gate");
    let (real, _) = node(&gate, &[OVERLAY], NODE, Info::Answer).await;
    let pinned = self::home("configured-pinned", Some((NODE, &gate)));
    let host = format!("http://{OVERLAY}:{}", real.port());
    let url = ragon_launcher::node::overlay_host_session(&resolves_to(real), Some(&pinned), &host, Some(&remembered(real))).await.expect("proven");
    assert_eq!(url, format!("https://{OVERLAY}:{}", real.port()));
    proxy::bind_overlay(None);
}

#[test]
async fn sign_in_start_refuses_an_overlay_gate_nobody_proved() {
    // auth::start fetched /ragon/v1/ca.pem and took a first-use pin from any HTTPS gate; at an overlay
    // name with no binding it now sends nothing.
    let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    proxy::bind_overlay(None);
    let (addr, count, _) = plain().await;
    let home = home("start", None);
    let gate = format!("https://{OVERLAY}:{}", addr.port());
    let refused = auth::start(&gate, &home, false).await.unwrap_err();
    assert!(refused.to_string().contains("cannot check your node's identity"), "{refused}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert!(!auth::pin::path(&home, NODE).exists());
}

#[test]
async fn a_helper_process_is_given_the_https_url_of_the_proven_node() {
    // The code index's session process reads the host from the environment and speaks plain HTTP to
    // what it finds there; it must not be handed the overlay name as it was configured.
    let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let gate = ca("gate");
    let (real, _) = node(&gate, &[OVERLAY], NODE, Info::Answer).await;
    let home = home("child", Some((NODE, &gate)));
    ragon_launcher::node::overlay_session(&resolves_to(real), Some(&home), &remembered(real)).await.expect("session");
    let bound = proxy::overlay_binding().expect("bound");
    assert_eq!(bound.base_url(), format!("https://{OVERLAY}:{}", real.port()));
    proxy::bind_overlay(None);
}
