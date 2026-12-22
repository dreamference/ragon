//! `ragon relay-forward` and `ragon --remote … --watch <host id>` (relay_forward.rs; REMOTE_SESSIONS
//! §7.4, T15) against an in-process TLS echo server on loopback: every request head names the
//! primary in `Host` and everything else goes through unchanged under the pinned CA, a server under
//! another CA sees nothing, connections are bounded, and the `Ragon-Watch` header is there only with
//! the flag.

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use std::ffi::OsString;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ragon_launcher::relay_forward::{self as relay, Upstream};
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

const PRIMARY: &str = "33333333-cccc";
const WATCH7: &str = "Ragon-Watch: host-7\r\n";
const UPGRADE: &[u8] = b"GET /backend-api/wham/remote/control/server HTTP/1.1\r\nHost: 127.0.0.1:1\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n";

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

fn acceptor(ca: &Ca) -> TlsAcceptor {
    let params = CertificateParams::new(vec!["localhost".to_string()]).unwrap();
    let key = KeyPair::generate().unwrap();
    let leaf = params.signed_by(&key, &ca.issuer).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf.der().clone()], rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into())
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

/// A TLS echo server under `ca` (or plain TCP without one): it records every byte it reads after
/// the handshake and sends each back.
async fn echo(ca: Option<&Ca>) -> (SocketAddr, Arc<Mutex<Vec<u8>>>) {
    let tls = ca.map(acceptor);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Arc<Mutex<Vec<u8>>> = Arc::default();
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { return };
            let (tls, log) = (tls.clone(), log.clone());
            tokio::spawn(async move {
                let mut stream: Box<dyn Stream> = match tls {
                    Some(tls) => match tls.accept(stream).await {
                        Ok(stream) => Box::new(stream),
                        Err(_) => return,
                    },
                    None => Box::new(stream),
                };
                let mut buf = [0u8; 4096];
                while let Ok(n) = stream.read(&mut buf).await {
                    if n == 0 || stream.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                    log.lock().unwrap().extend_from_slice(&buf[..n]);
                }
            });
        }
    });
    (addr, seen)
}

trait Stream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Stream for T {}

/// A forwarder on a free loopback port to `primary` under `pinned`.
async fn forwarder(primary: SocketAddr, pinned: &Ca, watch: Option<&str>, limit: usize) -> SocketAddr {
    let upstream = Upstream { host: "localhost".into(), addresses: vec![primary], tls: Some(relay::tls_config(&pinned.cert.pem()).unwrap()) };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(relay::serve(listener, Arc::new(upstream), watch.map(|id| relay::HostHeader::Watch(id.to_string())), limit));
    addr
}

/// `UPGRADE` as the primary at `port` receives it, with the watch line when given.
fn upgrade_at(port: u16, watch: Option<&str>) -> Vec<u8> {
    let watch = watch.map(|id| format!("Ragon-Watch: {id}\r\n")).unwrap_or_default();
    format!("GET /backend-api/wham/remote/control/server HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n{watch}\r\n").into_bytes()
}

/// Sends `bytes` and reads until `bytes` and `extra` more came back (or the line goes quiet).
async fn exchange(at: SocketAddr, bytes: &[u8], extra: usize) -> Vec<u8> {
    let mut client = TcpStream::connect(at).await.unwrap();
    client.write_all(bytes).await.unwrap();
    let want = bytes.len() + extra;
    let mut back = vec![0u8; want + 64];
    let mut got = 0;
    while got < want {
        match tokio::time::timeout(Duration::from_secs(5), client.read(&mut back[got..])).await {
            Ok(Ok(n)) if n > 0 => got += n,
            _ => break,
        }
    }
    back.truncate(got);
    back
}

#[test]
async fn the_upgrade_reaches_the_pinned_primary_named_in_host_and_its_frames_unchanged() {
    let primary = ca("primary ca");
    let (addr, seen) = echo(Some(&primary)).await;
    let at = forwarder(addr, &primary, None, 4).await;
    let frames = [0x81, 0x85, 1, 2, 3, 4, 0, 255, 13, 10, 0];
    let mut sent = UPGRADE.to_vec();
    sent.extend_from_slice(&frames);
    let mut arrived = upgrade_at(addr.port(), None);
    arrived.extend_from_slice(&frames);
    assert_eq!(exchange(at, &sent, arrived.len() - sent.len()).await, arrived);
    assert_eq!(*seen.lock().unwrap(), arrived);
}

#[test]
async fn every_request_on_a_kept_alive_connection_names_the_primary_and_keeps_its_body() {
    let primary = ca("primary ca");
    let (addr, seen) = echo(Some(&primary)).await;
    let at = forwarder(addr, &primary, None, 4).await;
    let first = "POST /backend-api/wham/remote/control/server/enroll HTTP/1.1\r\nHost: 127.0.0.1:1\r\nContent-Length: 18\r\n\r\n{\"name\":\"Host: x\"}";
    let second = "GET /backend-api/x HTTP/1.1\r\nHost: 127.0.0.1:1\r\n\r\n";
    let third = "POST /y HTTP/1.1\r\nHost: 127.0.0.1:1\r\nConnection: keep-alive\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n";
    let sent = format!("{first}{second}{third}");
    let host = format!("Host: localhost:{}", addr.port());
    let arrived = format!(
        "{}{}{}",
        first.replace("Host: 127.0.0.1:1", &host),
        second.replace("Host: 127.0.0.1:1", &host),
        third.replace("Host: 127.0.0.1:1", &host).replace("Connection: keep-alive\r\n", "").replace("chunked\r\n\r\n", "chunked\r\nConnection: close\r\n\r\n"),
    );
    let back = exchange(at, sent.as_bytes(), arrived.len() - sent.len()).await;
    assert_eq!(String::from_utf8(back).unwrap(), arrived);
    assert_eq!(String::from_utf8_lossy(&seen.lock().unwrap()), arrived);
}

#[test]
async fn a_server_under_another_ca_sees_nothing() {
    let (addr, seen) = echo(Some(&ca("a squatter's ca"))).await;
    let at = forwarder(addr, &ca("primary ca"), None, 4).await;
    assert!(exchange(at, UPGRADE, 0).await.is_empty());
    assert!(seen.lock().unwrap().is_empty(), "the squatter read application bytes");
}

#[test]
async fn a_connection_over_the_bound_is_closed_at_once() {
    let primary = ca("primary ca");
    let (addr, _) = echo(Some(&primary)).await;
    let at = forwarder(addr, &primary, None, 1).await;
    let mut held = TcpStream::connect(at).await.unwrap();
    held.write_all(UPGRADE).await.unwrap();
    let mut one = [0u8; 1];
    held.read_exact(&mut one).await.unwrap();
    let mut over = TcpStream::connect(at).await.unwrap();
    let read = tokio::time::timeout(Duration::from_secs(5), over.read(&mut one)).await.expect("closed, not queued");
    assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
    drop(held);
}

#[test]
async fn the_watch_header_is_added_only_with_the_flag() {
    let primary = ca("primary ca");
    let (addr, seen) = echo(Some(&primary)).await;
    let with = forwarder(addr, &primary, Some("host-7"), 4).await;
    let arrived = upgrade_at(addr.port(), Some("host-7"));
    let back = String::from_utf8(exchange(with, UPGRADE, arrived.len() - UPGRADE.len()).await).unwrap();
    assert!(back.ends_with(&format!("Upgrade: websocket\r\n{WATCH7}\r\n")), "{back}");
    seen.lock().unwrap().clear();
    let without = forwarder(addr, &primary, None, 4).await;
    let arrived = upgrade_at(addr.port(), None);
    assert_eq!(exchange(without, UPGRADE, arrived.len() - UPGRADE.len()).await, arrived);
    assert!(!String::from_utf8_lossy(&seen.lock().unwrap()).to_ascii_lowercase().contains("ragon-watch"));
}

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// The local address the rewritten `--remote` names.
fn local(args: &[OsString]) -> SocketAddr {
    let text = args[2].to_string_lossy();
    text.strip_prefix("ws://").and_then(|rest| rest.strip_suffix('/')).unwrap().parse().unwrap()
}

#[test]
async fn the_flag_points_remote_at_loopback_and_names_the_host_through_the_pin() {
    let home = std::path::PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
    let primary = ca("primary ca");
    let pin = home.join("nodes").join(PRIMARY).join("ca.pem");
    std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
    std::fs::write(&pin, primary.cert.pem()).unwrap();
    std::fs::write(home.join("auth.json"), format!("{{\"version\":2,\"active\":\"{PRIMARY}\",\"entries\":{{}}}}")).unwrap();
    let (addr, seen) = echo(Some(&primary)).await;
    let remote = format!("wss://localhost:{}/", addr.port());
    let args = relay::with_watch(os(&["ragon", "--remote", &remote, "--watch", "host-9"])).await.unwrap();
    assert_eq!(args.len(), 3);
    assert!(local(&args).ip().is_loopback());
    let arrived = upgrade_at(addr.port(), Some("host-9"));
    let back = String::from_utf8(exchange(local(&args), UPGRADE, arrived.len() - UPGRADE.len()).await).unwrap();
    assert_eq!(back.as_bytes(), arrived, "{back}");
    // Codex's reconnect hint names the address typed and the flag, not the loopback listener.
    let mut hint: Vec<String> = vec!["codex".into(), "--remote".into(), args[2].to_string_lossy().into_owned()];
    relay::reconnect_hint(&mut hint);
    assert_eq!(hint, ["codex", "--remote", remote.as_str(), "--watch", "host-9"]);
    assert!(String::from_utf8_lossy(&seen.lock().unwrap()).contains("Ragon-Watch: host-9"));
    // A desktop whose code this device claimed: its credential goes instead, and stays off the
    // command line and out of the hint.
    let kept = home.join("relay-clients").join(PRIMARY).join("host-desk");
    std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
    std::fs::write(&kept, "cli_a.s-e_cret").unwrap();
    let args = relay::with_watch(os(&["ragon", "--remote", &remote, "--watch", "host-desk"])).await.unwrap();
    assert!(!format!("{args:?}").contains("s-e_cret"));
    let line = "Ragon-Paired-Client: cli_a.s-e_cret\r\n";
    let back = String::from_utf8(exchange(local(&args), UPGRADE, upgrade_at(addr.port(), None).len() + line.len() - UPGRADE.len()).await).unwrap();
    assert!(back.contains(line) && !back.contains("Ragon-Watch"), "{back}");
    // Without the flag the command line, and so Codex's own dial, is left alone.
    let plain = os(&["ragon", "--remote", &remote]);
    assert_eq!(relay::with_watch(plain.clone()).await.unwrap(), plain);
}

#[test]
async fn the_flag_is_refused_without_a_pin_or_with_a_bad_id() {
    let (addr, seen) = echo(Some(&ca("primary ca"))).await;
    let remote = format!("wss://localhost:{}/", addr.port());
    let refused = relay::with_watch(os(&["ragon", "--remote", &remote, "--watch", "host-9"])).await.unwrap_err();
    assert!(refused.contains("ragon login"), "{refused}");
    let bad = relay::with_watch(os(&["ragon", "--remote", &remote, "--watch", "a\r\nX: y"])).await.unwrap_err();
    assert!(bad.contains("host id"), "{bad}");
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
async fn an_overlay_name_that_is_not_the_remembered_nodes_is_refused_before_any_connection() {
    let home = std::path::PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
    let pin = home.join("nodes").join(PRIMARY).join("ca.pem");
    std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
    std::fs::write(&pin, ca("primary ca").cert.pem()).unwrap();
    std::fs::write(home.join("auth.json"), format!("{{\"version\":2,\"active\":\"{PRIMARY}\",\"entries\":{{}}}}")).unwrap();
    let refused = relay::with_watch(os(&["ragon", "--remote", "wss://box.netbird.selfhosted:8000/", "--watch", "h1"])).await.unwrap_err();
    assert!(refused.contains(ragon_launcher::auth::NO_PIN_OVERLAY), "{refused}");
    assert!(!refused.contains("not supported"), "{refused}");
}

#[test]
async fn a_plain_loopback_remote_is_carried_without_tls() {
    let (addr, seen) = echo(None).await;
    let args = relay::with_watch(os(&["ragon", "--remote", &format!("ws://127.0.0.1:{}/", addr.port()), "--watch", "h1"])).await.unwrap();
    exchange(local(&args), UPGRADE, "Ragon-Watch: h1\r\n".len()).await;
    assert!(String::from_utf8_lossy(&seen.lock().unwrap()).contains("\r\nRagon-Watch: h1\r\n\r\n"));
}

#[test]
async fn relay_forward_takes_only_an_https_primary() {
    assert_eq!(relay::run_cli(&["--to".into(), "http://box.example:8000".into()]).await, 1);
    assert_eq!(relay::run_cli(&["--port".into(), "0".into()]).await, 2);
    assert_eq!(relay::run_cli(&["--bind".into(), "0.0.0.0".into()]).await, 2);
}
