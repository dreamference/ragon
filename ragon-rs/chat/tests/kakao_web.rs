//! KakaoTalk through the whole bridge (audit row 134): a skill request over TLS to the real hooks
//! listener, the real `Kakao` adapter with its DEFAULT callback policy, the real `Hub`, a real
//! `ragon web` (the `ragon-web-server` crate on loopback) and a stand-in app-server on its socket;
//! the answer is posted to `https://bot-api.kakao.com/...` over TLS: a test CA signs that name, the
//! client trusts it, and a CONNECT proxy sends the connection to the stand-in. Nothing replaces
//! `callback_ok`, so the list of `DEFAULT_CALLBACK_HOSTS` is what lets the answer out.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use ragon_chat::agent::{AgentHandle, WebTarget};
use ragon_chat::hooks::{self, HooksConfig};
use ragon_chat::hub::{Hub, HubConfig};
use ragon_chat::kakao::{self, Kakao, KakaoConfig, Options};
use ragon_web_server::app_server::Launch;
use ragon_web_server::auth;
use ragon_web_server::server::{self, Config, Server};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_tungstenite::tungstenite::Message;

const SECRET: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-abcde";
const BOT: &str = "bot-1";
const CALLBACK: &str = "https://bot-api.kakao.com/v1/callback/abc";

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `ragon prompt show <name> --composed` prints a marker; anything else fails.
#[cfg(windows)]
fn fake_ragon(dir: &Path) -> PathBuf {
    let path = dir.join("ragon.cmd");
    std::fs::write(&path, "@echo off\r\nif \"%~1\"==\"prompt\" if \"%~2\"==\"show\" if \"%~4\"==\"--composed\" (\r\n  <nul set /p =\"COMPOSED:%~3\"\r\n  exit /b 0\r\n)\r\necho unexpected: %* 1>&2\r\nexit /b 7\r\n").unwrap();
    path
}

/// `ragon prompt show <name> --composed` prints a marker; anything else fails.
#[cfg(unix)]
fn fake_ragon(dir: &Path) -> PathBuf {
    let path = dir.join("ragon");
    std::fs::write(&path, "#!/bin/sh\nif [ \"$1\" = prompt ] && [ \"$2\" = show ] && [ \"$4\" = --composed ]; then printf 'COMPOSED:%s' \"$3\"; exit 0; fi\necho \"unexpected: $*\" >&2\nexit 7\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

type Frames = mpsc::UnboundedReceiver<(Value, mpsc::UnboundedSender<Value>)>;

async fn fake_app_server(socket: &Path) -> Frames {
    let listener = ragon_web_server::app_server::TestListener::bind(socket).unwrap();
    let (frames, received) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok(stream) = listener.accept().await {
            let frames = frames.clone();
            tokio::spawn(async move {
                let websocket = tokio_tungstenite::accept_async(stream).await.unwrap();
                let (mut sink, mut stream) = websocket.split();
                let (reply, mut replies) = mpsc::unbounded_channel::<Value>();
                tokio::spawn(async move {
                    while let Some(value) = replies.recv().await {
                        if sink.send(Message::Text(value.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                });
                while let Some(Ok(Message::Text(text))) = stream.next().await {
                    let _ = frames.send((serde_json::from_str::<Value>(text.as_str()).unwrap(), reply.clone()));
                }
            });
        }
    });
    received
}

async fn next_frame(frames: &mut Frames) -> (Value, mpsc::UnboundedSender<Value>) {
    tokio::time::timeout(Duration::from_secs(20), frames.recv()).await.expect("the app-server heard nothing").unwrap()
}

/// A CA, and a server certificate it signs for `bot-api.kakao.com`.
fn tls_for_kakao() -> (String, TlsAcceptor) {
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let mut ca_params = rcgen::CertificateParams::new(Vec::new()).unwrap();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca_params.distinguished_name.push(rcgen::DnType::CommonName, "test kakao ca");
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let key = rcgen::KeyPair::generate().unwrap();
    let issuer = rcgen::Issuer::new(ca_params, ca_key);
    let leaf = rcgen::CertificateParams::new(vec!["bot-api.kakao.com".to_string()]).unwrap().signed_by(&key, &issuer).unwrap();
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(leaf.der().to_vec())], PrivateKeyDer::try_from(key.serialize_der()).unwrap())
        .unwrap();
    (ca.pem(), TlsAcceptor::from(Arc::new(config)))
}

/// The stand-in for Kakao's callback endpoint: records (path, body) of each POST, answers 200.
async fn callback_server(acceptor: TlsAcceptor, posts: mpsc::UnboundedSender<(String, Value)>) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else { return };
            let acceptor = acceptor.clone();
            let posts = posts.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else { return };
                let mut raw = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let Ok(n) = tls.read(&mut chunk).await else { return };
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&chunk[..n]);
                    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                    let head = String::from_utf8_lossy(&raw[..split]).to_string();
                    let length = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                    if raw.len() < split + 4 + length {
                        continue;
                    }
                    let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                    let body: Value = serde_json::from_slice(&raw[split + 4..split + 4 + length]).unwrap_or(Value::Null);
                    let _ = posts.send((path, body));
                    let _ = tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").await;
                    let _ = tls.shutdown().await;
                    return;
                }
            });
        }
    });
    address
}

/// An HTTP CONNECT proxy that allows only `bot-api.kakao.com:443` and sends it to `target`.
async fn connect_proxy(target: std::net::SocketAddr) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut client, _)) = listener.accept().await else { return };
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if client.read(&mut byte).await.unwrap_or(0) == 0 {
                        return;
                    }
                    head.push(byte[0]);
                }
                let text = String::from_utf8_lossy(&head).to_string();
                if !text.starts_with("CONNECT bot-api.kakao.com:443 ") {
                    let _ = client.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n").await;
                    return;
                }
                let Ok(mut upstream) = TcpStream::connect(target).await else { return };
                let _ = client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await;
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });
    address
}

async fn skill_post(address: std::net::SocketAddr, path: &str, body: &Value) -> (u16, Value) {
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
    let mut tls = TlsConnector::from(Arc::new(config)).connect(ServerName::try_from("hooks.test").unwrap(), tcp).await.unwrap();
    let body = serde_json::to_vec(body).unwrap();
    let mut raw = format!("POST {path} HTTP/1.1\r\nHost: hooks.test\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
    raw.extend_from_slice(&body);
    let _ = tls.write_all(&raw).await;
    let mut reply = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), tls.read_to_end(&mut reply)).await;
    let status = String::from_utf8_lossy(&reply).split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let split = reply.windows(4).position(|w| w == b"\r\n\r\n").map_or(reply.len(), |at| at + 4);
    (status, serde_json::from_slice(&reply[split..]).unwrap_or(Value::Null))
}

fn skill(user: &str, utterance: &str, callback: &str) -> Value {
    json!({
        "bot": { "id": BOT, "name": "Ragon" },
        "intent": { "id": "i1", "name": "fallback" },
        "action": { "id": "a1", "name": "ragon", "params": {}, "detailParams": {}, "clientExtra": {} },
        "userRequest": { "block": { "id": "b1", "name": "fallback" }, "user": { "id": user, "type": "botUserKey", "properties": {} },
            "utterance": utterance, "timezone": "Asia/Seoul", "lang": "ko", "callbackUrl": callback },
        "contexts": [],
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kakao_message_reaches_the_agent_through_ragon_web_and_the_answer_goes_to_the_default_callback_host() {
    let scratch = Scratch(std::env::temp_dir().join(format!("kw-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&scratch.0);
    std::fs::create_dir_all(&scratch.0).unwrap();
    let dir = scratch.0.clone();

    // `ragon web` on loopback with a stand-in app-server behind it.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let codex_home = dir.join("home");
    let state_dir = auth::state_dir(&codex_home);
    let config = Config { launch: Launch { ragon: fake_ragon(&dir), env: Vec::new(), log: state_dir.join("app-server.log") }, ..Config::for_test(&dir, codex_home.clone(), port) };
    let mut app_server = fake_app_server(&config.socket).await;
    let web = Server::new(config).unwrap();
    std::fs::write(state_dir.join("server.json"), json!({ "port": port }).to_string()).unwrap();
    tokio::spawn(server::serve(web.clone(), vec![listener], std::future::pending::<()>()));

    // The hub, linked to it.
    let (agent, commands) = AgentHandle::channel();
    let (events_tx, events) = mpsc::unbounded_channel();
    tokio::spawn(ragon_chat::agent::run_link(WebTarget { state: state_dir.clone(), ragon: None, key: None }, commands, events_tx));
    let chat_dir = dir.join("chat");
    std::fs::create_dir_all(&chat_dir).unwrap();
    let mut hub = Hub::new(HubConfig::new(chat_dir.clone()), agent, Box::new(|| false));
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    hub.add_adapter("kakao", out_tx);
    let (inbound_tx, inbound_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events));

    // The Kakao callback host as it is on the internet: a certificate for its name, a CA the client trusts.
    let (ca_pem, acceptor) = tls_for_kakao();
    let (posts_tx, mut posts) = mpsc::unbounded_channel();
    let callback_host = callback_server(acceptor, posts_tx).await;
    let proxy = connect_proxy(callback_host).await;

    // The adapter, with every default of `Options::new` but the client's route to the callback host.
    let mut kakao_config = KakaoConfig::new(BOT);
    kakao_config.users.insert("alice".to_string());
    kakao_config.save(&chat_dir).unwrap();
    let mut options = Options::new(&kakao_config);
    options.client = Some(
        kakao::client_builder()
            .proxy(reqwest::Proxy::https(format!("http://{proxy}")).unwrap())
            .add_root_certificate(reqwest::Certificate::from_pem(ca_pem.as_bytes()).unwrap())
            .build()
            .unwrap(),
    );
    let (adapter_tx, mut adapter_rx) = mpsc::channel(kakao::INBOUND_CAPACITY);
    tokio::spawn(async move {
        while let Some(inbound) = adapter_rx.recv().await {
            if inbound_tx.send(inbound).is_err() {
                break;
            }
        }
    });
    let adapter = Kakao::new(chat_dir.clone(), &kakao_config, adapter_tx, options);
    let handler = adapter.handler();
    tokio::spawn(adapter.run(out_rx));
    let made = rcgen::generate_simple_self_signed(vec!["hooks.test".to_string()]).unwrap();
    std::fs::write(chat_dir.join(hooks::CERT_FILE), made.cert.pem()).unwrap();
    std::fs::write(chat_dir.join(hooks::KEY_FILE), made.signing_key.serialize_pem()).unwrap();
    let hooks_config = HooksConfig::new(0, chat_dir.join(hooks::CERT_FILE), chat_dir.join(hooks::KEY_FILE), SECRET).unwrap();
    let hooks_listener = hooks::start(hooks_config, handler).await.unwrap();

    // The app-server initializes with the link before the first message.
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialize");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialized");
    tokio::time::sleep(Duration::from_millis(500)).await;

    // Kakao's skill request: the answer is promised by callback.
    let (address, path, request) = (hooks_listener.address, format!("/kakao/{SECRET}"), skill("alice", "Clean the build folder", CALLBACK));
    let sent = tokio::spawn(async move { skill_post(address, &path, &request).await });
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "thread/start");
    reply.send(json!({ "id": frame["id"], "result": { "thread": { "id": "thr-1" } } })).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "thread/name/set");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "turn/start");
    assert_eq!(frame["params"]["input"][0]["text"], "Clean the build folder");
    reply.send(json!({ "id": frame["id"], "result": { "turn": { "id": "turn-1" } } })).unwrap();
    for delta in ["Done", "."] {
        reply.send(json!({ "method": "item/agentMessage/delta", "params": { "threadId": "thr-1", "turnId": "turn-1", "itemId": "m", "delta": delta } })).unwrap();
    }
    reply.send(json!({ "method": "turn/completed", "params": { "threadId": "thr-1", "turn": { "id": "turn-1", "status": "completed" } } })).unwrap();

    let (status, answer) = sent.await.unwrap();
    assert_eq!(status, 200);
    assert!(answer.get("useCallback") == Some(&Value::Bool(true)) || answer.pointer("/template/outputs").is_some(), "{answer}");
    let (path, body) = tokio::time::timeout(Duration::from_secs(20), posts.recv()).await.expect("no answer reached the callback host").unwrap();
    assert_eq!(path, "/v1/callback/abc");
    let text = body.pointer("/template/outputs/0/simpleText/text").and_then(Value::as_str).unwrap_or_default().to_string();
    assert!(text.contains("Done."), "{body}");
}
