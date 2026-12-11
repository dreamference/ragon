//! The hooks listener (KW6, spec §4) against a TLS client with a test certificate: the one path, the
//! fixed 404, the size cap on bytes read, the deadline, the reload of a renewed certificate and
//! the refusal to open anything without a complete, private setup. No account, no network.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ragon_chat::hooks::{self, Gate, Handler, HooksConfig};
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

const SECRET: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-abcde";

fn scratch(tag: &str) -> tempfile::TempDir {
    let held = tempfile::Builder::new().prefix(tag).tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(held.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    held
}

#[test]
fn same_tag_hooks_fixtures_have_separate_storage() {
    let first = scratch("same-hooks");
    std::fs::write(first.path().join("marker"), b"keep").unwrap();
    let second = scratch("same-hooks");
    assert_ne!(first.path(), second.path());
    drop(second);
    assert_eq!(std::fs::read(first.path().join("marker")).unwrap(), b"keep");
}

fn write_cert(dir: &Path) -> Vec<u8> {
    let made = rcgen::generate_simple_self_signed(vec!["hooks.test".to_string()]).unwrap();
    std::fs::write(dir.join(hooks::CERT_FILE), made.cert.pem()).unwrap();
    std::fs::write(dir.join(hooks::KEY_FILE), made.signing_key.serialize_pem()).unwrap();
    made.cert.der().to_vec()
}

fn counting() -> (Handler, Arc<AtomicUsize>, Arc<std::sync::Mutex<Vec<Vec<u8>>>>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (c, s) = (calls.clone(), seen.clone());
    let handler: Handler = Arc::new(move |body| {
        c.fetch_add(1, Ordering::SeqCst);
        s.lock().unwrap().push(body);
        Box::pin(async { Some(br#"{"version":"2.0"}"#.to_vec()) })
    });
    (handler, calls, seen)
}

async fn serve(dir: &Path, handler: Handler) -> hooks::Hooks {
    write_cert(dir);
    let config = HooksConfig::new(0, dir.join(hooks::CERT_FILE), dir.join(hooks::KEY_FILE), SECRET).unwrap();
    hooks::start(config, handler).await.unwrap()
}

/// Sends raw bytes over TLS (trusting any certificate: the leaf is read separately) and returns the
/// reply bytes and the leaf the server presented.
async fn exchange(address: std::net::SocketAddr, raw: &[u8]) -> (Vec<u8>, Vec<u8>) {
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
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let config = rustls::ClientConfig::builder().dangerous().with_custom_certificate_verifier(Arc::new(Any)).with_no_client_auth();
    let tcp = TcpStream::connect(address).await.unwrap();
    let mut tls = TlsConnector::from(Arc::new(config)).connect(ServerName::try_from("hooks.test").unwrap(), tcp).await.unwrap();
    let leaf = tls.get_ref().1.peer_certificates().unwrap()[0].to_vec();
    let _ = tls.write_all(raw).await;
    let mut reply = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(8), tls.read_to_end(&mut reply)).await;
    (reply, leaf)
}

fn post(path: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!("POST {path} HTTP/1.1\r\nHost: hooks.test\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(body);
    out
}

fn right() -> String {
    format!("/kakao/{SECRET}")
}

const FIXED_404: &[u8] = b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

#[tokio::test]
async fn the_right_path_reaches_the_handler_with_the_exact_body() {
    let dir = scratch("ok");
    let (handler, calls, seen) = counting();
    let hooks = serve(dir.path(), handler).await;
    assert!(hooks.address.ip().is_loopback());
    let (reply, _) = exchange(hooks.address, &post(&right(), b"{\"a\":1}")).await;
    let text = String::from_utf8(reply).unwrap();
    assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "{text}");
    assert!(text.contains("Connection: close") && text.ends_with(r#"{"version":"2.0"}"#));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(seen.lock().unwrap()[0], b"{\"a\":1}");
}

#[tokio::test]
async fn anything_else_gets_the_same_fixed_404_and_no_handler_call() {
    let dir = scratch("404");
    let (handler, calls, _) = counting();
    let hooks = serve(dir.path(), handler).await;
    let wrong_secret = format!("/kakao/{}", SECRET.replace('A', "B"));
    let truncated = format!("/kakao/{}", &SECRET[..SECRET.len() - 1]);
    let longer = format!("/kakao/{SECRET}x");
    let prefix_only = "/kakao/".to_string();
    let get = format!("GET {} HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n", right()).into_bytes();
    let put = format!("PUT {} HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n", right()).into_bytes();
    let query = post(&format!("{}?x=1", right()), b"{}");
    let cases: Vec<Vec<u8>> = vec![
        post(&wrong_secret, b"{}"),
        post(&truncated, b"{}"),
        post(&longer, b"{}"),
        post(&prefix_only, b"{}"),
        post("/", b"{}"),
        post("/kakao", b"{}"),
        post(&right().to_uppercase(), b"{}"),
        get,
        put,
        query,
        b"POST\r\n\r\n".to_vec(),
        b"garbage\r\n\r\n".to_vec(),
        format!("POST {} HTTP/2.0\r\nContent-Length: 2\r\n\r\n{{}}", right()).into_bytes(),
        format!("POST {} HTTP/1.1\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{{}}", right()).into_bytes(),
        format!("POST {} HTTP/1.1\r\nContent-Length: -1\r\n\r\n", right()).into_bytes(),
        format!("POST {} HTTP/1.1\r\nHost: x\r\n\r\n", right()).into_bytes(),
        format!("POST {} HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{{}}\r\n0\r\n\r\n", right()).into_bytes(),
        format!("POST {} HTTP/1.1\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n{{}}", right()).into_bytes(),
        // more body bytes than declared (a pipelined second request)
        format!("POST {} HTTP/1.1\r\nContent-Length: 2\r\n\r\n{{}}POST / HTTP/1.1\r\n\r\n", right()).into_bytes(),
        // a head over the 8 KiB cap
        format!("POST {} HTTP/1.1\r\nX-Pad: {}\r\nContent-Length: 2\r\n\r\n{{}}", right(), "a".repeat(9000)).into_bytes(),
    ];
    for (n, raw) in cases.iter().enumerate() {
        let (reply, _) = exchange(hooks.address, raw).await;
        assert_eq!(reply, FIXED_404, "case {n}: {}", String::from_utf8_lossy(&reply));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn the_body_cap_counts_bytes_not_promises() {
    let dir = scratch("cap");
    let (handler, calls, seen) = counting();
    let hooks = serve(dir.path(), handler).await;
    let at_cap = vec![b' '; hooks::MAX_BODY];
    let (reply, _) = exchange(hooks.address, &post(&right(), &at_cap)).await;
    assert!(reply.starts_with(b"HTTP/1.1 200"));
    assert_eq!(seen.lock().unwrap()[0].len(), hooks::MAX_BODY);
    // Declares one byte too many: refused before any body byte is read (no body is even sent).
    let head = format!("POST {} HTTP/1.1\r\nContent-Length: {}\r\n\r\n", right(), hooks::MAX_BODY + 1);
    let (reply, _) = exchange(hooks.address, head.as_bytes()).await;
    assert!(reply.starts_with(b"HTTP/1.1 413"), "{}", String::from_utf8_lossy(&reply));
    // Declares a small body and sends more: the extra is refused, the handler is not called again.
    let mut lie = post(&right(), b"{}");
    lie.extend_from_slice(&vec![b'x'; 5000]);
    let (reply, _) = exchange(hooks.address, &lie).await;
    assert_eq!(reply, FIXED_404);
    // A wrong path with a huge declared length is a 404, not a 413: nothing about the cap leaks.
    let head = format!("POST /kakao/nope HTTP/1.1\r\nContent-Length: {}\r\n\r\n", 10 * hooks::MAX_BODY);
    let (reply, _) = exchange(hooks.address, head.as_bytes()).await;
    assert_eq!(reply, FIXED_404);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_slow_client_and_a_hung_handler_are_cut_at_the_deadline() {
    let dir = scratch("slow");
    let (handler, calls, _) = counting();
    let hooks = serve(dir.path(), handler).await;
    // Half a head, then silence: closed by the deadline, handler untouched.
    let started = Instant::now();
    let (reply, _) = exchange(hooks.address, b"POST /kakao/").await;
    assert!(reply.is_empty());
    assert!(started.elapsed() < hooks::DEADLINE + Duration::from_secs(2), "{:?}", started.elapsed());
    // A body that never completes.
    let started = Instant::now();
    let head = format!("POST {} HTTP/1.1\r\nContent-Length: 100\r\n\r\n{{}}", right());
    let (reply, _) = exchange(hooks.address, head.as_bytes()).await;
    assert!(reply.is_empty());
    assert!(started.elapsed() < hooks::DEADLINE + Duration::from_secs(2));
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // A handler that never returns: the fixed 404 arrives inside the deadline.
    let hung: Handler = Arc::new(|_| Box::pin(std::future::pending()));
    let dir2 = scratch("hung");
    let hooks2 = serve(dir2.path(), hung).await;
    let started = Instant::now();
    let (reply, _) = exchange(hooks2.address, &post(&right(), b"{}")).await;
    assert_eq!(reply, FIXED_404);
    assert!(started.elapsed() < hooks::DEADLINE, "{:?}", started.elapsed());
}

#[tokio::test]
async fn the_default_handler_refuses_even_the_right_path_and_plain_tcp_is_closed() {
    let dir = scratch("refuse");
    let hooks = serve(dir.path(), hooks::refuse_all()).await;
    let (reply, _) = exchange(hooks.address, &post(&right(), b"{}")).await;
    assert_eq!(reply, FIXED_404);
    let mut plain = TcpStream::connect(hooks.address).await.unwrap();
    let _ = plain.write_all(post(&right(), b"{}").as_slice()).await;
    let mut bytes = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(8), plain.read_to_end(&mut bytes)).await;
    assert!(!String::from_utf8_lossy(&bytes).contains("200 OK"));
}

#[tokio::test]
async fn a_renewed_certificate_is_served_without_a_restart() {
    let dir = scratch("reload");
    let (handler, _, _) = counting();
    let hooks = serve(dir.path(), handler).await;
    let (_, first) = exchange(hooks.address, &post(&right(), b"{}")).await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let renewed = write_cert(dir.path());
    assert_ne!(first, renewed);
    let (_, second) = exchange(hooks.address, &post(&right(), b"{}")).await;
    assert_eq!(second, renewed);
    // A half-written renewal keeps the last good certificate.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    std::fs::write(dir.path().join(hooks::CERT_FILE), "-----BEGIN CERT").unwrap();
    let (_, third) = exchange(hooks.address, &post(&right(), b"{}")).await;
    assert_eq!(third, renewed);
}

#[test]
fn the_config_never_prints_its_secret() {
    let config = HooksConfig::new(3110, "c".into(), "k".into(), SECRET).unwrap();
    let shown = format!("{config:?} {config:#?}");
    assert!(!shown.contains(SECRET) && !shown.contains(&SECRET[..12]) && shown.contains("redacted"));
}

#[tokio::test]
async fn nothing_binds_without_a_loadable_certificate() {
    let dir = scratch("nocert");
    std::fs::write(dir.path().join(hooks::CERT_FILE), "nope").unwrap();
    std::fs::write(dir.path().join(hooks::KEY_FILE), "nope").unwrap();
    let config = HooksConfig::new(0, dir.path().join(hooks::CERT_FILE), dir.path().join(hooks::KEY_FILE), SECRET).unwrap();
    assert!(hooks::start(config, hooks::refuse_all()).await.is_err());
}

#[cfg(unix)]
#[test]
fn the_listener_is_configured_only_by_a_complete_private_setup() {
    use std::os::unix::fs::PermissionsExt;
    let home = scratch("load");
    let folder = hooks::folder(home.path());
    std::fs::create_dir_all(&folder).unwrap();
    assert!(HooksConfig::load(home.path()).is_none(), "nothing present");
    let settings = |text: &str| std::fs::write(folder.join(hooks::SETTINGS_FILE), text).unwrap();
    settings(r#"{"enabled":true,"port":3110}"#);
    write_cert(&folder);
    let secret = folder.join(hooks::SECRET_FILE);
    std::fs::write(&secret, format!("{SECRET}\n")).unwrap();
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(HooksConfig::load(home.path()).is_none(), "a secret others can read");
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(HooksConfig::load(home.path()).is_some(), "complete");
    assert_eq!(HooksConfig::load(home.path()).unwrap().name, None, "no name written");
    settings(r#"{"enabled":true,"port":3110,"name":"Hooks.Example.org"}"#);
    assert_eq!(HooksConfig::load(home.path()).unwrap().name.as_deref(), Some("hooks.example.org"));
    for bad in ["https://x.test/", "x.test:8443", "a b.test", "nodot"] {
        settings(&format!(r#"{{"enabled":true,"port":3110,"name":"{bad}"}}"#));
        assert_eq!(HooksConfig::load(home.path()).unwrap().name, None, "{bad}: an odd name is dropped, the listener still runs");
    }
    settings(r#"{"enabled":true,"port":3110}"#);
    settings(&format!("{}{}", " ".repeat(4096), r#"{"enabled":true,"port":3110}"#));
    assert!(HooksConfig::load(home.path()).is_none(), "oversized settings");
    settings(r#"{"enabled":true,"port":3110}"#);
    std::fs::rename(&secret, folder.join("private-target")).unwrap();
    std::os::unix::fs::symlink(folder.join("private-target"), &secret).unwrap();
    assert!(HooksConfig::load(home.path()).is_none(), "linked secret");
    std::fs::remove_file(&secret).unwrap();
    std::fs::rename(folder.join("private-target"), &secret).unwrap();
    for bad in [r#"{"enabled":false,"port":3110}"#, r#"{"port":3110}"#, r#"{"enabled":true}"#, r#"{"enabled":true,"port":80}"#, r#"{"enabled":true,"port":70000}"#, "not json"] {
        settings(bad);
        assert!(HooksConfig::load(home.path()).is_none(), "{bad}");
    }
    settings(r#"{"enabled":true,"port":3110}"#);
    for short in ["", "short", &SECRET[..42], &format!("{SECRET}x"), &SECRET.replace('A', "/")] {
        std::fs::write(&secret, short).unwrap();
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(HooksConfig::load(home.path()).is_none(), "{short:?}");
    }
    std::fs::write(&secret, SECRET).unwrap();
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::remove_file(folder.join(hooks::KEY_FILE)).unwrap();
    assert!(HooksConfig::load(home.path()).is_none(), "no key");
}

#[test]
fn the_gate_wants_the_configured_bot_and_a_paired_user() {
    let body = |bot: &str, user: &str, utterance: &str| {
        serde_json::json!({"bot": {"id": bot}, "userRequest": {"user": {"id": user}, "utterance": utterance}}).to_string().into_bytes()
    };
    let paired = |key: &str| key == "key-1";
    assert_eq!(hooks::gate(&body("b1", "key-1", "hello"), Some("b1"), &paired), Gate::Pass);
    assert_eq!(hooks::gate(&body("b2", "key-1", "hello"), Some("b1"), &paired), Gate::Refuse);
    assert_eq!(hooks::gate(&body("b1", "key-2", "hello"), Some("b1"), &paired), Gate::Refuse);
    assert_eq!(hooks::gate(&body("b1", "key-2", "/pair 12345678"), Some("b1"), &paired), Gate::Pair);
    assert_eq!(hooks::gate(&body("b2", "key-2", "/pair 12345678"), Some("b1"), &paired), Gate::Refuse);
    assert_eq!(hooks::gate(&body("b1", "key-1", "hello"), None, &paired), Gate::Refuse);
    assert_eq!(hooks::gate(&body("", "key-1", "hello"), Some(""), &paired), Gate::Refuse);
    assert_eq!(hooks::gate(&body("b1", "", "hello"), Some("b1"), &|_| true), Gate::Refuse);
    assert_eq!(hooks::gate(b"{", Some("b1"), &paired), Gate::Refuse);
    assert_eq!(hooks::gate(b"{}", Some("b1"), &paired), Gate::Refuse);
}

fn get(path: &str, extra: &str) -> Vec<u8> {
    format!("GET {path} HTTP/1.1\r\nHost: hooks.test\r\n{extra}\r\n").into_bytes()
}

#[tokio::test]
async fn the_media_route_serves_a_taken_token_once_and_everything_else_stays_the_same_404() {
    let dir = scratch("media");
    write_cert(dir.path());
    let token = "ab".repeat(32);
    let left = Arc::new(std::sync::Mutex::new(Some(hooks::MediaBody { mime: "image/png", bytes: b"\x89PNG-bytes".to_vec() })));
    let (l, expect) = (left.clone(), token.clone());
    let take: hooks::MediaTake = Arc::new(move |asked| if asked == expect { l.lock().unwrap().take() } else { None });
    let (handler, calls, _) = counting();
    let config = HooksConfig::new(0, dir.path().join(hooks::CERT_FILE), dir.path().join(hooks::KEY_FILE), SECRET).unwrap();
    let hooks = hooks::start_with_media(config, handler, Some(take)).await.unwrap();
    let path = format!("{}{token}", hooks::MEDIA_PREFIX);
    // Refused shapes first: none of them takes the image.
    for raw in [
        get(&path, "Content-Length: 5\r\n"),
        get(&path, "Transfer-Encoding: chunked\r\n"),
        get(&format!("{path}?a=1"), ""),
        get(&format!("{path}/"), ""),
        post(&path, b"{}"),
        format!("HEAD {path} HTTP/1.1\r\nHost: hooks.test\r\n\r\n").into_bytes(),
        get(&format!("{}{}", hooks::MEDIA_PREFIX, "AB".repeat(32)), ""),
    ] {
        assert_eq!(exchange(hooks.address, &raw).await.0, FIXED_404);
    }
    assert!(left.lock().unwrap().is_some(), "no refused request took the image");
    let (reply, _) = exchange(hooks.address, &get(&path, "")).await;
    let text = String::from_utf8_lossy(&reply).to_string();
    assert!(text.starts_with("HTTP/1.1 200 OK\r\nContent-Type: image/png\r\n") && text.ends_with("\r\n\r\n\u{fffd}PNG-bytes"), "{text}");
    assert!(text.contains("X-Content-Type-Options: nosniff") && text.contains("Cache-Control: no-store"));
    assert_eq!(exchange(hooks.address, &get(&path, "")).await.0, FIXED_404, "once");
    assert_eq!(calls.load(Ordering::SeqCst), 0, "the skill handler never saw a media request");
}

#[tokio::test]
async fn without_a_media_store_the_media_path_is_a_404() {
    let dir = scratch("nomedia");
    let (handler, _, _) = counting();
    let hooks = serve(dir.path(), handler).await;
    assert_eq!(exchange(hooks.address, &get(&format!("{}{}", hooks::MEDIA_PREFIX, "ab".repeat(32)), "")).await.0, FIXED_404);
}

#[cfg(unix)]
#[tokio::test]
async fn hooks_only_serve_stays_up_and_refuses_a_request() {
    use std::os::unix::fs::PermissionsExt;
    let home = scratch("serve");
    let folder = hooks::folder(home.path());
    std::fs::create_dir_all(&folder).unwrap();
    let socket = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = socket.local_addr().unwrap();
    let settings = serde_json::json!({"enabled": true, "port": address.port()});
    std::fs::write(folder.join(hooks::SETTINGS_FILE), settings.to_string()).unwrap();
    write_cert(&folder);
    let secret = folder.join(hooks::SECRET_FILE);
    std::fs::write(&secret, SECRET).unwrap();
    std::fs::set_permissions(secret, std::fs::Permissions::from_mode(0o600)).unwrap();
    let environment = ragon_chat::Environment {
        home: home.path().to_path_buf(), codex_home: home.path().join("state"),
        ragon: home.path().join("absent"), accounts: Some(false),
    };
    drop(socket);
    let task = tokio::spawn(async move {
        ragon_chat::run_cli_with_browse(&["serve".into()], environment, &|_| None).await
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        while TcpStream::connect(address).await.is_err() {
            assert!(!task.is_finished(), "serve exited before binding hooks");
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    let (reply, _) = exchange(address, &post("/unknown", b"{}")).await;
    assert!(reply.starts_with(b"HTTP/1.1 404"));
    assert!(!task.is_finished());
    task.abort();
    let _ = task.await;
}

// -- KW6-R4: `ragon chat status` checks the public handshake presents the node's current leaf -------

async fn leaf(address: std::net::SocketAddr, cert: PathBuf) -> hooks::Leaf {
    tokio::task::spawn_blocking(move || hooks::check_leaf(&address.to_string(), "hooks.test", &cert)).await.unwrap()
}

#[tokio::test]
async fn kw6_the_handshake_is_current_other_silent_or_has_nothing_to_compare() {
    let dir = scratch("leaf");
    let listener = serve(&dir.path(), Arc::new(|_| Box::pin(async { None }))).await;
    let node_cert = dir.path().join(hooks::CERT_FILE);
    assert_eq!(leaf(listener.address, node_cert.clone()).await, hooks::Leaf::Current);

    // The node's file says another leaf (a stale or foreign certificate is what the box shows).
    let other = scratch("leaf-other");
    write_cert(&other.path());
    assert_eq!(leaf(listener.address, other.path().join(hooks::CERT_FILE)).await, hooks::Leaf::Other);

    // No certificate on the node: nothing to compare, and that is a failure, not a pass.
    assert_eq!(leaf(listener.address, dir.path().join("missing.pem")).await, hooks::Leaf::NoCertificate);
    let empty = dir.path().join("empty.pem");
    std::fs::write(&empty, "").unwrap();
    assert_eq!(leaf(listener.address, empty).await, hooks::Leaf::NoCertificate);

    // Nothing listens.
    listener.stop();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(leaf(listener.address, node_cert).await, hooks::Leaf::NoAnswer);
}

#[test]
fn kw6_the_recorded_name_comes_only_from_an_enabled_plain_host_name_and_the_lines_say_which_failure() {
    let home = scratch("leaf-name");
    let folder = hooks::folder(&home.path());
    std::fs::create_dir_all(&folder).unwrap();
    let write = |text: &str| std::fs::write(folder.join(hooks::SETTINGS_FILE), text).unwrap();
    assert_eq!(hooks::recorded_name(&home.path()), None, "no file");
    write(r#"{"enabled":true,"name":"hooks.example.org","port":3110}"#);
    assert_eq!(hooks::recorded_name(&home.path()).as_deref(), Some("hooks.example.org"));
    write(r#"{"enabled":false,"name":"hooks.example.org"}"#);
    assert_eq!(hooks::recorded_name(&home.path()), None);
    for bad in ["", "localhost", "a b.c", "x.y/z", "evil.example.org:1"] {
        write(&format!(r#"{{"enabled":true,"name":"{bad}"}}"#));
        assert_eq!(hooks::recorded_name(&home.path()), None, "{bad}");
    }
    assert!(hooks::leaf_line("h.example.org", hooks::Leaf::Current).contains("presents the node's current certificate"));
    assert!(hooks::leaf_line("h.example.org", hooks::Leaf::Other).contains("not the node's current one"));
    assert!(hooks::leaf_line("h.example.org", hooks::Leaf::NoAnswer).contains("nothing answers"));
    assert!(hooks::leaf_line("h.example.org", hooks::Leaf::NoCertificate).contains("no certificate"));
}

#[test]
fn scratch_folders_are_exclusive_private_and_never_predictable() {
    // A predictable path (name + pid) can be pre-created by another local user; the folder must be
    // new, random and private, and a planted folder at the old name must be left alone.
    let planted = std::env::temp_dir().join(format!("ragon-chat-hooks-planted-{}", std::process::id()));
    let _ = std::fs::remove_dir(&planted);
    std::fs::create_dir(&planted).unwrap();
    std::fs::write(planted.join("keep"), "x").unwrap();
    let (a, b) = (scratch("planted"), scratch("planted"));
    assert_ne!(a.path(), b.path(), "two scratch folders never share a path");
    assert_ne!(a.path(), planted, "the folder is not the predictable name");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&a.path()).unwrap().permissions().mode() & 0o777, 0o700);
    }
    drop((a, b));
    assert!(planted.join("keep").exists(), "a planted folder is never deleted");
    std::fs::remove_dir_all(&planted).unwrap();
}
