//! AD1 F2 on a real channel: https to a node whose certificate its pinned CA signed, a request that
//! carries the bearer token only inside the verified TLS session, and a node that another CA signed
//! (or any host that merely answers at the address) refused during the handshake, before any packet.
use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair, SanType};
use ragon_advise::client::{self, Probe};
use ragon_advise::{Env, ask};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ADVICE: &str = r#"{"verdict":"revise","findings":[{"file":"src/parser.py","line":12,"text":"an empty string reaches split()"}],"next_step":"return early"}"#;

struct Ca {
    cert: rcgen::Certificate,
    key: KeyPair,
}

fn ca(name: &str) -> Ca {
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.distinguished_name.push(rcgen::DnType::CommonName, name);
    let key = KeyPair::generate().unwrap();
    Ca { cert: params.self_signed(&key).unwrap(), key }
}

struct Node {
    port: u16,
    seen: Arc<Mutex<Vec<String>>>,
}

/// A TLS node on 127.0.0.1 with a certificate signed by `signer`; records each request it reads.
fn node(signer: &Ca, minimum_reply_bytes: usize) -> Node {
    serve(vec![tls_config(signer, None)], minimum_reply_bytes)
}

/// What a machine shows for 127.0.0.1; with `primary`, a cluster's primary certificate for that node id.
fn tls_config(signer: &Ca, primary: Option<&str>) -> Arc<rustls::ServerConfig> {
    let mut params = CertificateParams::new(vec!["localhost".to_string()]).unwrap();
    params.subject_alt_names.push(SanType::IpAddress("127.0.0.1".parse().unwrap()));
    if let Some(id) = primary {
        params.distinguished_name.push(rcgen::DnType::OrganizationName, "ragon-primary");
        params.subject_alt_names.push(SanType::DnsName(format!("{id}.node.ragon.internal").try_into().unwrap()));
    }
    let key = KeyPair::generate().unwrap();
    let leaf = params.signed_by(&key, &signer.cert, &signer.key).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf.der().clone()], rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap())
        .unwrap();
    Arc::new(config)
}

/// One machine after another behind one address: connection `i` gets `configs[i]`, later ones the last.
fn serve(configs: Vec<Arc<rustls::ServerConfig>>, minimum_reply_bytes: usize) -> Node {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for (index, stream) in listener.incoming().flatten().enumerate() {
            let (config, log) = (configs[index.min(configs.len() - 1)].clone(), log.clone());
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let Ok(conn) = rustls::ServerConnection::new(config) else { return };
                let mut tls = rustls::StreamOwned::new(conn, stream);
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let Ok(n) = tls.read(&mut buf) else { return };
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&raw).to_string();
                    if let Some(split) = text.find("\r\n\r\n") {
                        let length = text[..split].to_lowercase().split("content-length:").nth(1).and_then(|v| v.split("\r\n").next()).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
                        if raw.len() >= split + 4 + length {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&raw).to_string();
                log.lock().unwrap().push(text.clone());
                let mut body = if text.starts_with("GET ") && text.contains("/v1/models ") {
                    r#"{"data":[{"id":"advisor-model","state":"ready"}]}"#.to_string()
                } else {
                    serde_json::json!({"choices": [{"message": {"content": ADVICE}}]}).to_string()
                };
                body.extend(std::iter::repeat_n(' ', minimum_reply_bytes.saturating_sub(body.len())));
                let _ = write!(tls, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = tls.flush();
                tls.conn.send_close_notify();
                let _ = tls.flush();
            });
        }
    });
    Node { port, seen }
}

fn endpoint(node: &Node, pinned: &Ca) -> client::Endpoint {
    let mut ep = client::parse_url(&format!("https://127.0.0.1:{}", node.port), Some("tok-123".into())).unwrap();
    ep.ca_pem = Some(pinned.cert.pem());
    ep
}

#[test]
fn a_node_signed_by_the_pinned_ca_is_called_over_tls_with_the_token_inside_it() {
    let pinned = ca("paired node CA");
    let node = node(&pinned, 0);
    let ep = endpoint(&node, &pinned);
    assert!(client::check(&ep).is_ok());
    let Probe::Ready(model) = client::probe(&ep, Duration::from_secs(5)) else { panic!("probe") };
    assert_eq!(model, "advisor-model");
    let text = client::complete(&ep, &model, "system", "user", 50).unwrap();
    assert!(text.contains("return early"));
    let seen = node.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert!(seen.iter().all(|r| r.to_lowercase().contains("authorization: bearer tok-123")), "{seen:?}");
}

#[test]
fn tls_probe_and_completion_reject_replies_over_the_byte_limit() {
    let pinned = ca("paired node CA");
    let node = node(&pinned, 256 * 1024 + 1);
    let ep = endpoint(&node, &pinned);
    let reason = "advisor reply exceeds the byte limit";

    assert!(matches!(client::probe(&ep, Duration::from_secs(5)), Probe::Down(error) if error == reason));
    assert!(matches!(client::complete(&ep, "advisor-model", "system", "user", 50),
        Err(client::CallError::Failed(error)) if error == reason));
}

#[test]
fn a_node_another_ca_signed_is_refused_in_the_handshake_and_gets_no_packet() {
    let pinned = ca("paired node CA");
    let impostor_ca = ca("any host on the lan");
    let impostor = node(&impostor_ca, 0);
    let ep = endpoint(&impostor, &pinned);
    assert!(matches!(client::probe(&ep, Duration::from_secs(5)), Probe::Down(_)));
    assert!(client::complete(&ep, "m", "system", "SECRET PACKET", 50).is_err());
    std::thread::sleep(Duration::from_millis(200));
    assert!(impostor.seen.lock().unwrap().is_empty(), "no request, no token, no packet reached the impostor");
}

#[test]
fn ask_over_the_real_channel_uses_the_record_it_is_given_and_nothing_else() {
    let pinned = ca("paired node CA");
    let node = node(&pinned, 0);
    let dir = std::env::temp_dir().join(format!("ragon-advise-tls-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ca.pem"), pinned.cert.pem()).unwrap();
    let mut env = Env::new(&dir.join("advisor"));
    env.url = Some(format!("https://127.0.0.1:{}", node.port));
    env.token = Some("tok-123".into());
    env.ca_file = Some(dir.join("ca.pem"));
    env.paired = true;
    env.airgap = true;
    env.probe_timeout = Duration::from_secs(5);
    let advice = ask(&env, "why?", &dir).unwrap();
    assert!(advice.contains("return early"), "{advice}");
    // the same address with another node's CA pinned: refused, nothing sent
    let other = ca("another node");
    std::fs::write(dir.join("ca.pem"), other.cert.pem()).unwrap();
    let before = node.seen.lock().unwrap().len();
    assert!(ask(&env, "why?", &dir).is_err());
    assert_eq!(node.seen.lock().unwrap().len(), before);
}

/// The environment the launcher hands a consult of the paired primary `id` at `node`.
fn paired_primary(node: &Node, pinned: &Ca, id: &str, dir: &std::path::Path) -> Env {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("ca.pem"), pinned.cert.pem()).unwrap();
    let mut env = Env::new(&dir.join("advisor"));
    env.url = Some(format!("https://127.0.0.1:{}", node.port));
    env.token = Some("tok-123".into());
    env.ca_file = Some(dir.join("ca.pem"));
    env.node = Some(id.to_string());
    env.paired = true;
    env.probe_timeout = Duration::from_secs(5);
    env
}

/// Tracker #2534.
#[test]
fn a_former_primary_of_the_cluster_gets_neither_the_key_nor_the_question() {
    let cluster = ca("cluster CA");
    let dir = tempfile::tempdir().unwrap();
    for (shown, passes) in [("primary-one", true), ("former-one", false)] {
        let node = serve(vec![tls_config(&cluster, Some(shown))], 0);
        let mut ep = endpoint(&node, &cluster);
        ep.node = Some("primary-one".into());
        let probe = client::probe(&ep, Duration::from_secs(5));
        let completion = client::complete(&ep, "advisor-model", "system", "SECRET PACKET", 50);
        let env = paired_primary(&node, &cluster, "primary-one", &dir.path().join(shown));
        let advice = ask(&env, "why?", dir.path());
        assert_eq!(matches!(probe, Probe::Ready(_)), passes, "{shown}: {probe:?}");
        assert_eq!(completion.is_ok(), passes, "{shown}: {completion:?}");
        assert_eq!(advice.is_ok(), passes, "{shown}: {advice:?}");
        assert_eq!(node.seen.lock().unwrap().is_empty(), !passes, "{shown}");
    }
}

/// Tracker #2534: the address changes hands between the probe and the streamed question.
#[test]
fn a_streamed_question_never_reaches_a_former_primary() {
    let cluster = ca("cluster CA");
    let dir = tempfile::tempdir().unwrap();
    let node = serve(vec![tls_config(&cluster, Some("primary-one")), tls_config(&cluster, Some("former-one"))], 0);
    let mut env = paired_primary(&node, &cluster, "primary-one", dir.path());
    env.stream = true;
    assert!(ask(&env, "why?", dir.path()).is_err());
    std::thread::sleep(Duration::from_millis(200));
    let seen = node.seen.lock().unwrap();
    assert!(seen.len() == 1 && seen[0].starts_with("GET /v1/models"), "{seen:?}");
}

/// FRONTDOOR R34: the client asks the primary for the cluster's advisor, at the primary's own certificate
/// and with the account, below a path of its own.
#[test]
fn the_advisor_of_a_cluster_is_asked_at_its_primary() {
    let cluster = ca("cluster CA");
    let dir = tempfile::tempdir().unwrap();
    for stream in [false, true] {
        let node = serve(vec![tls_config(&cluster, Some("primary-one"))], 0);
        let mut env = paired_primary(&node, &cluster, "primary-one", &dir.path().join(stream.to_string()));
        (env.door, env.stream) = (true, stream);
        // The stand-in has no answer in pieces; the request is what counts then.
        assert_eq!(ask(&env, "why?", dir.path()).is_ok(), !stream);
        let seen = node.seen.lock().unwrap();
        let first = |index: usize| seen[index].lines().next().unwrap().to_string();
        assert_eq!(first(0), "GET /ragon/v1/advisor/v1/models HTTP/1.1");
        assert_eq!(first(1), "POST /ragon/v1/advisor/v1/chat/completions HTTP/1.1");
        assert!(seen.iter().all(|request| request.to_lowercase().contains("authorization: bearer tok-123")));
    }
}
