//! The proof of a primary at its cluster's door, and which record an identity matches.
use super::*;
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};
use rustls::server::{ResolvesServerCertUsingSni, ServerConfig};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

const NAME: &str = "one.node.ragon.internal";

struct Authority {
    pem: String,
    issuer: Issuer<'static, KeyPair>,
}

impl Authority {
    fn new(name: &str) -> Self {
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.distinguished_name.push(DnType::CommonName, name);
        let key = KeyPair::generate().unwrap();
        let pem = params.clone().self_signed(&key).unwrap().pem();
        Self { pem, issuer: Issuer::new(params, key) }
    }

    fn sign(&self, name: &str) -> rustls::sign::CertifiedKey {
        let key = KeyPair::generate().unwrap();
        let cert = CertificateParams::new(vec![name.to_string()]).unwrap().signed_by(&key, &self.issuer).unwrap();
        let private = rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into();
        let signer = rustls::crypto::aws_lc_rs::sign::any_supported_type(&private).unwrap();
        rustls::sign::CertifiedKey::new(vec![cert.der().clone()], signer)
    }
}

fn info() -> Info {
    let text = r#"{"node_id":"one","node_name":"one","primary_id":"one","primary_name":"one","accounts":true,"follows":null}"#;
    crate::auth::parse_info(text).unwrap()
}

/// A door that shows `cluster`'s certificate by the node's name and `own`'s for `localhost`. It says
/// that its cluster is `says` and that its machine's authority is `machine`.
fn door(cluster: &Authority, own: &Authority, says: &str, machine: &str) -> crate::auth::Door {
    let mut shown = ResolvesServerCertUsingSni::new();
    shown.add(NAME, cluster.sign(NAME)).unwrap();
    shown.add("localhost", own.sign("localhost")).unwrap();
    let config = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions().unwrap().with_no_client_auth().with_cert_resolver(Arc::new(shown));
    let (config, says, machine) = (Arc::new(config), says.to_string(), machine.to_string());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let session = rustls::ServerConnection::new(config.clone()).unwrap();
            let mut reader = BufReader::new(rustls::StreamOwned::new(session, stream));
            let mut first = String::new();
            // A client that refuses the certificate ends the connection here.
            if reader.read_line(&mut first).is_err() { continue }
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|read| read > 2) { line.clear(); }
            let body = match first.split_whitespace().nth(1) {
                Some("/ragon/v1/info") => r#"{"node_id":"one","node_name":"one","primary_id":"one","primary_name":"one","accounts":true,"follows":null}"#,
                Some("/ragon/v1/ca.pem") => says.as_str(),
                Some("/ragon/v1/machine-ca.pem") => machine.as_str(),
                _ => "",
            };
            let stream = reader.get_mut();
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            stream.conn.send_close_notify();
            let _ = stream.flush();
        }
    });
    crate::auth::Door { gate: format!("https://localhost:{port}"), info: info(), presented: cluster.pem.clone() }
}

fn attested(door: &crate::auth::Door) -> anyhow::Result<String> {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(door.attested_machine("one"))
}

#[test]
fn only_a_door_that_the_machine_vouches_for_joins_the_two_authorities() {
    let (cluster, machine, foreign) = (Authority::new("cluster"), Authority::new("machine"), Authority::new("foreign"));
    let genuine = door(&cluster, &machine, &cluster.pem, &machine.pem);
    assert!(pin::same(&attested(&genuine).unwrap(), &machine.pem));

    // A foreign door can repeat the machine's public certificate, and has not its key.
    let repeats = door(&foreign, &foreign, &foreign.pem, &machine.pem);
    assert!(attested(&repeats).is_err());
    // It can hand `localhost` on to the genuine machine, which names its own cluster.
    let hands_on = door(&foreign, &machine, &cluster.pem, &machine.pem);
    assert!(attested(&hands_on).is_err());

    let nobody = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let silent = crate::auth::Door { gate: format!("https://{nobody}"), info: info(), presented: cluster.pem.clone() };
    assert!(attested(&silent).is_err());
}

fn candidate(gate: &str, authority: &Authority, machine: &Authority, attested: bool) -> Candidate {
    Candidate {
        overlay: crate::proxy::is_overlay_host(gate),
        renewed: None,
        gate: gate.into(), client: Client::new(), info: info(), authority: authority.pem.clone(), machine: machine.pem.clone(),
        attested_machine: attested.then(|| machine.pem.clone()),
    }
}

fn record(authority: &Authority, machine: Option<&Authority>) -> store::Primary {
    store::Primary {
        primary_id: "one".into(), primary_name: "one".into(), authority_sha256: pin::fingerprint(&authority.pem),
        machine_sha256: machine.map(|m| pin::fingerprint(&m.pem)), kind: None, key_mark: None, generation: None,
    }
}

#[test]
fn a_record_is_matched_only_by_the_authorities_it_was_proven_with() {
    let (cluster, machine, foreign) = (Authority::new("cluster"), Authority::new("machine"), Authority::new("foreign"));
    let port = "https://one.local:8000";
    // The model port, with the door's word for it.
    assert!(candidate(port, &cluster, &machine, true).matches(&record(&cluster, None)));
    assert!(candidate(port, &cluster, &machine, true).matches(&record(&machine, None)), "the record may be older than the cluster");
    assert!(!candidate(port, &foreign, &machine, false).matches(&record(&cluster, Some(&machine))));
    assert!(!candidate(port, &foreign, &foreign, true).matches(&record(&cluster, Some(&machine))));
    let mut other = record(&cluster, None);
    other.primary_id = "two".into();
    assert!(!candidate(port, &cluster, &machine, true).matches(&other));
    // By its VPN name a primary shows its machine's authority alone.
    let vpn = "https://ragon-one.netbird.selfhosted:8000";
    assert!(crate::proxy::is_overlay_host(vpn));
    assert!(candidate(vpn, &machine, &machine, false).matches(&record(&cluster, Some(&machine))));
    assert!(candidate(vpn, &machine, &machine, false).matches(&record(&machine, None)));
    assert!(!candidate(vpn, &foreign, &foreign, false).matches(&record(&cluster, Some(&machine))));
    assert!(!candidate(vpn, &foreign, &foreign, false).matches(&record(&machine, None)));
}

#[test]
fn a_silent_door_is_no_changed_identity() {
    let (cluster, machine, foreign) = (Authority::new("cluster"), Authority::new("machine"), Authority::new("foreign"));
    let port = "https://one.local:8000";
    let said = |peer: Candidate, bound| peer.prove(bound).err().map(|error| error.to_string()).unwrap_or_default();
    let known = said(candidate(port, &machine, &machine, false), record(&cluster, Some(&machine)));
    assert!(known.starts_with("Cannot check the primary"), "{known}");
    let unknown = said(candidate(port, &machine, &machine, false), record(&cluster, None));
    assert!(unknown.starts_with("Cannot check the primary") && !unknown.contains("changed"), "{unknown}");
    let changed = said(candidate(port, &foreign, &foreign, true), record(&cluster, Some(&machine)));
    assert!(changed.starts_with("The cluster's identity changed: "), "{changed}");
}

/// A gate with a DNS-only leaf and a request log that records the transport and credential presence.
struct AddressGate {
    address: std::net::SocketAddr,
    requests: Arc<Mutex<Vec<(String, bool, bool)>>>,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl AddressGate {
    fn start(bind: &str, authority: &Authority, certificate_node: &str) -> Self {
        Self::open(bind, authority, certificate_node, &authority.pem, None)
    }

    fn showing(bind: &str, authority: &Authority, certificate_node: &str, presented: &str) -> Self {
        Self::open(bind, authority, certificate_node, presented, None)
    }

    fn start_with_replacement(bind: &str, authority: &Authority, certificate_node: &str, replacement: Option<String>) -> Self {
        Self::open(bind, authority, certificate_node, &authority.pem, replacement)
    }

    fn open(bind: &str, authority: &Authority, certificate_node: &str, presented: &str, replacement: Option<String>) -> Self {
        use std::sync::atomic::{AtomicBool, Ordering};
        let key = KeyPair::generate().unwrap();
        let node_name =
            ragon_remote_node::cluster_certificate::node_name(certificate_node).unwrap();
        let mut params = CertificateParams::new(vec!["localhost".to_owned(), node_name]).unwrap();
        params
            .distinguished_name
            .push(DnType::OrganizationName, "ragon-primary");
        let cert = params.signed_by(&key, &authority.issuer).unwrap();
        let private = rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into();
        let config = Arc::new(
            ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.der().clone()], private)
            .unwrap(),
        );
        let listener = TcpListener::bind(bind).unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let (log, stop, pem) = (requests.clone(), shutdown.clone(), presented.to_owned());
        let worker = std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut first = [0];
                if stream.peek(&mut first).unwrap_or_default() == 0 {
                    continue;
                }
                if first[0] == 0x16 {
                    let session = rustls::ServerConnection::new(config.clone()).unwrap();
                    let mut tls = rustls::StreamOwned::new(session, stream);
                    Self::answer(&mut tls, &log, true, &pem, replacement.as_deref());
                    tls.conn.send_close_notify();
                    let _ = tls.flush();
                } else {
                    Self::answer(stream, &log, false, &pem, replacement.as_deref());
                }
            }
        });
        Self {
            address,
            requests,
            shutdown,
            worker: Some(worker),
        }
    }

    fn answer(
        mut stream: impl std::io::Read + Write,
        log: &Mutex<Vec<(String, bool, bool)>>,
        tls: bool,
        pem: &str,
        replacement: Option<&str>,
    ) {
        let mut reader = BufReader::new(&mut stream);
        let mut first = String::new();
        if !reader.read_line(&mut first).is_ok_and(|n| n > 0) {
            return;
        }
        let Some(path) = first.split_whitespace().nth(1) else {
            return;
        };
        let mut credential = false;
        let mut length = 0;
        loop {
            let mut line = String::new();
            if !reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                break;
            }
            if let Some((name, _)) = line.split_once(':') {
                credential |= ["authorization", "api-key", "x-api-key"]
                    .iter()
                    .any(|header| name.eq_ignore_ascii_case(header));
                if name.eq_ignore_ascii_case("content-length") {
                    length = line.split_once(':').unwrap().1.trim().parse().unwrap_or_default();
                }
            }
        }
        log.lock().unwrap().push((path.to_owned(), tls, credential));
        let mut status = "200 OK";
        let body = match path {
            "/oauth/token" if replacement.is_some() => {
                let mut body = vec![0; length];
                if std::io::Read::read_exact(&mut reader, &mut body).is_err() {
                    return;
                }
                let grant: serde_json::Value = serde_json::from_slice(&body).unwrap();
                if grant.get("new_password").and_then(serde_json::Value::as_str) == replacement {
                    // Claims: {"sub":"t-legacy","https://ragon.dev/auth":{"org":"one"}}
                    r#"{"access_token":"fixture-access","refresh_token":"fixture-refresh","id_token":"e30.eyJzdWIiOiJ0LWxlZ2FjeSIsImh0dHBzOi8vcmFnb24uZGV2L2F1dGgiOnsib3JnIjoib25lIn19.fixture"}"#
                } else {
                    status = "400 Bad Request";
                    r#"{"error":"password_change_required"}"#
                }
            }
            "/ragon/v1/info" => {
                r#"{"node_id":"one","node_name":"one","primary_id":"one","primary_name":"one","accounts":true,"tls":true}"#
            }
            "/ragon/v1/ca.pem" => pem,
            _ => "{}",
        };
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.flush();
    }
}

impl Drop for AddressGate {
    fn drop(&mut self) {
        self.shutdown
            .store(true, std::sync::atomic::Ordering::Release);
        let _ = std::net::TcpStream::connect(self.address);
        self.worker.take().unwrap().join().unwrap();
    }
}

fn reissued_machine(old_end: i32) -> (String, Authority) {
    let mut params = CertificateParams::default();
    params.distinguished_name.push(DnType::CommonName, "machine fixture");
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.not_after = rcgen::date_time_ymd(old_end, 1, 1);
    let key = KeyPair::generate().unwrap();
    let old = params.self_signed(&key).unwrap().pem();
    params.not_after = rcgen::date_time_ymd(2055, 1, 1);
    let pem = params.clone().self_signed(&key).unwrap().pem();
    (old, Authority { pem, issuer: Issuer::new(params, key) })
}

#[test]
async fn first_vpn_contact_keeps_the_saved_sign_in() {
    crate::destination::without_vpn();
    for has_cluster in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let (old, renewed) = reissued_machine(2000);
        let cluster = Authority::new("cluster fixture");
        let primary = pin::path(home.path(), "one");
        std::fs::create_dir_all(primary.parent().unwrap()).unwrap();
        std::fs::write(&primary, if has_cluster { &cluster.pem } else { &old }).unwrap();
        let file = if has_cluster {
            pin::keep_machine(home.path(), "localhost", "one", &cluster.pem, &old).unwrap().0
        } else {
            primary.clone()
        };
        let old_digest = pin::fingerprint(&old);
        let mut previous = record(&cluster, None);
        if has_cluster {
            previous.machine_sha256 = Some(old_digest);
        } else {
            previous.authority_sha256 = old_digest;
        }
        let entry = json!({"OPENAI_API_KEY": "sk-fixture"});
        let saved = store::replace(home.path(), None, previous, &entry, false).unwrap();
        let gate = AddressGate::start("127.0.0.1:0", &renewed, "one");
        let url = format!("https://localhost:{}", gate.address.port());
        let mut overlay = crate::proxy::OverlayBinding {
            node_id: "one".into(), name: "localhost".into(), addresses: vec![gate.address],
            ca_pem: old.into_bytes(), ca_path: file.clone(),
        };
        for _ in 0..2 {
            let previous = store::primary(home.path()).unwrap().unwrap();
            let peer = Candidate::discover_with_overlay(home.path(), &url, Some(overlay.clone())).await.unwrap().prove(previous).unwrap();
            let binding = peer.binding();
            let digest = pin::fingerprint(&renewed.pem);
            assert_eq!(binding.authority_sha256, if has_cluster { saved.authority_sha256.clone() } else { digest.clone() });
            assert_eq!(binding.machine_sha256.as_deref(), Some(digest.as_str()));
            assert_eq!(binding.generation, saved.generation);
            let entry = store::read_bound(home.path(), &binding).unwrap().unwrap();
            assert!(peer.request(Method::GET, "/ragon/v1/users/me").unwrap()
                .bearer_auth(entry["OPENAI_API_KEY"].as_str().unwrap()).send().await.unwrap().status().is_success());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), renewed.pem);
            overlay.ca_pem = std::fs::read(&file).unwrap();
        }
    }
}

#[test]
async fn vpn_refuses_a_different_authority_with_a_way_to_confirm_it() {
    crate::destination::without_vpn();
    let home = tempfile::tempdir().unwrap();
    let held = Authority::new("machine fixture");
    let other = Authority::new("machine fixture");
    let file = pin::path(home.path(), "one");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, &held.pem).unwrap();
    let gate = AddressGate::showing("127.0.0.1:0", &held, "one", &other.pem);
    let url = format!("https://localhost:{}", gate.address.port());
    let overlay = crate::proxy::OverlayBinding {
        node_id: "one".into(), name: "localhost".into(), addresses: vec![gate.address],
        ca_pem: held.pem.as_bytes().to_vec(), ca_path: file.clone(),
    };
    let error = Candidate::discover_with_overlay(home.path(), &url, Some(overlay)).await.err().unwrap();
    assert!(error.to_string().contains("ragon login --replace"), "{error:#}");
    assert_eq!(std::fs::read_to_string(file).unwrap(), held.pem);
    assert!(gate.requests.lock().unwrap().iter().all(|(_, _, credential)| !credential));
}

#[test]
async fn an_ended_machine_pin_only_vouches_for_its_successor_at_the_door() {
    let home = tempfile::tempdir().unwrap();
    let (old, renewed) = reissued_machine(2000);
    let other = Authority::new("machine fixture");
    let cluster = Authority::new("cluster fixture");
    let file = pin::path(home.path(), "one");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, &old).unwrap();
    // An existing door copy avoids the first-import path into the operating system's trust store.
    let (door_copy, _) = pin::keep_door(home.path(), "localhost", "one", &old, &cluster.pem).unwrap();

    let ended = door(&cluster, &renewed, &cluster.pem, &old);
    assert!(ended.pinned(home.path()).await.unwrap().is_none());
    assert!(ended.attested_machine("one").await.is_err());
    let replaced = door(&cluster, &other, &cluster.pem, &other.pem);
    assert!(replaced.pinned(home.path()).await.unwrap().is_none());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), old);

    let genuine = door(&cluster, &renewed, &cluster.pem, &renewed.pem);
    let held = genuine.pinned(home.path()).await.unwrap().flatten().expect("same machine was asked to confirm");
    let kept = genuine.keep(home.path(), &held).unwrap();
    assert_eq!(kept, door_copy);
    assert_eq!(std::fs::read_to_string(kept).unwrap(), cluster.pem);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), renewed.pem);
    assert_eq!(genuine.attested_machine("one").await.unwrap(), renewed.pem);
}

#[test]
async fn meet_rechecks_the_exact_renewal_before_updating_the_pin() {
    crate::destination::without_vpn();
    let home = tempfile::tempdir().unwrap();
    let (old, renewed) = reissued_machine(2040);
    pin::check_or_pin(home.path(), "one", &old).unwrap();
    let gate = AddressGate::showing("127.0.0.1:0", &renewed, "one", &old);
    let url = format!("https://localhost:{}", gate.address.port());
    let error = crate::auth::meet(home.path(), &url, &info(), &renewed.pem, false).await.unwrap_err();
    assert!(error.to_string().contains("changed its identity during the connection"), "{error:#}");
    assert_eq!(pin::held(home.path(), "one").unwrap().unwrap(), old);
}

#[test]
async fn door_pinned_rechecks_the_exact_renewal_before_accepting_it() {
    crate::destination::without_vpn();
    let home = tempfile::tempdir().unwrap();
    let (old, renewed) = reissued_machine(2040);
    pin::check_or_pin(home.path(), "one", &old).unwrap();
    let gate = AddressGate::showing("127.0.0.1:0", &renewed, "one", &old);
    let door = crate::auth::Door { gate: format!("https://localhost:{}", gate.address.port()), info: info(), presented: renewed.pem };
    let error = door.pinned(home.path()).await.unwrap_err();
    assert!(error.to_string().contains("changed its identity during the connection"), "{error:#}");
    assert_eq!(pin::held(home.path(), "one").unwrap().unwrap(), old);
}

fn renewed_sign_in(same_key: bool, old_end: i32, interrupted: bool) {
    let home = tempfile::tempdir().unwrap();
    let mut params = CertificateParams::default();
    params.distinguished_name.push(DnType::CommonName, "cluster fixture");
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.not_before = rcgen::date_time_ymd(1990, 1, 1);
    params.not_after = rcgen::date_time_ymd(old_end, 1, 1);
    let key = KeyPair::generate().unwrap();
    let old = params.self_signed(&key).unwrap().pem();
    params.not_after = rcgen::date_time_ymd(2055, 1, 1);
    let renewed_key = if same_key { key } else { KeyPair::generate().unwrap() };
    let renewed = Authority {
        pem: params.self_signed(&renewed_key).unwrap().pem(),
        issuer: Issuer::new(params, renewed_key),
    };
    let file = pin::path(home.path(), "one");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, &old).unwrap();
    let copy = interrupted.then(|| pin::user_certificate_copy(home.path(), "one"));
    if let Some(copy) = &copy {
        std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
        std::fs::write(copy, &old).unwrap();
        let archive = home.path().join("authorities").join(format!("{}.pem", pin::fingerprint(&old)));
        std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
        std::fs::write(archive, &old).unwrap();
        std::fs::write(&file, &renewed.pem).unwrap();
    }
    let entry = serde_json::json!({"OPENAI_API_KEY": "sk-ragon-renewal-fixture"});
    let mut previous = record(&renewed, None);
    previous.authority_sha256 = pin::fingerprint(&old);
    let saved = store::replace(home.path(), None, previous, &entry, false).unwrap();
    let gate = AddressGate::start("127.0.0.1:0", &renewed, "one");
    let url = format!("https://localhost:{}", gate.address.port());
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();

    runtime.block_on(async {
        if same_key {
            for _ in 0..2 {
                let peer = prove(home.path(), &url).await.unwrap();
                let binding = peer.binding();
                assert_eq!(binding.authority_sha256, pin::fingerprint(&renewed.pem));
                assert_eq!(binding.generation, saved.generation);
                let entry = store::read_bound(home.path(), &binding).unwrap().unwrap();
                let response = peer.request(Method::GET, "/ragon/v1/users/me").unwrap()
                    .bearer_auth(entry["OPENAI_API_KEY"].as_str().unwrap()).send().await.unwrap();
                assert!(response.status().is_success());
            }
            assert_eq!(std::fs::read_to_string(&file).unwrap(), renewed.pem);
            if let Some(copy) = &copy {
                assert_eq!(std::fs::read_to_string(copy).unwrap(), renewed.pem);
            }
            // The previous release reads a single PEM and compares its certificate bytes.
            assert!(pin::same(&std::fs::read_to_string(&file).unwrap(), &renewed.pem));
            let requests = gate.requests.lock().unwrap();
            assert_eq!(requests.iter().filter(|(path, tls, credential)| path == "/ragon/v1/users/me" && *tls && *credential).count(), 2);
        } else {
            let error = prove(home.path(), &url).await.err().expect("another key was accepted");
            let text = format!("{error:#}");
            assert!(text.contains("ragon login --replace"), "{text}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), old);
            assert_eq!(store::primary(home.path()).unwrap().unwrap().authority_sha256, saved.authority_sha256);
            assert!(gate.requests.lock().unwrap().iter().all(|(_, _, credential)| !credential));
        }
    });
}

#[test]
fn a_saved_sign_in_connects_twice_after_its_authority_ends() {
    renewed_sign_in(true, 2000, false);
}

#[test]
fn a_new_key_after_expiry_explains_how_to_confirm_replacement() {
    renewed_sign_in(false, 2000, false);
}

#[test]
fn a_saved_sign_in_connects_twice_before_its_authority_ends() {
    renewed_sign_in(true, 2040, false);
}

#[cfg(target_os = "linux")]
#[test]
fn renewal_finishes_a_user_copy_after_a_stop() {
    renewed_sign_in(true, 2000, true);
}

// Start writes the credential environment and the session TLS configuration. Run each case in
// its own process so those writes never race the rest of the launcher's tests.
fn address_case(name: &str, bind: &str, case: &str) {
    const CHILD: &str = "RAGON_TEST_ADDRESS_CHILD";
    let home = tempfile::tempdir().unwrap();
    if std::env::var(CHILD).as_deref() != Ok(name) {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("{}::{name}", module_path!().split_once("::").unwrap().1),
                "--include-ignored",
                "--nocapture",
            ])
            .env(CHILD, name)
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .env("CODEX_HOME", home.path())
            .env_remove("RAGON_CLUSTER_FINGERPRINT")
            .env("RAGON_API_KEY", "sk-ragon-address-fixture")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{stderr}"
        );
        return;
    }
    crate::destination::without_vpn();
    let trusted = Authority::new("trusted fixture");
    let other = Authority::new("other fixture");
    let served = if matches!(case, "authority" | "no-http-fallback") {
        &other
    } else {
        &trusted
    };
    let gate = AddressGate::start(bind, served, if case == "node" { "two" } else { "one" });
    let url = if case == "dns" {
        format!("https://localhost:{}", gate.address.port())
    } else {
        format!("https://{}", gate.address)
    };
    if case != "unconfirmed" {
        // This subprocess runs one test, before the runtime or HTTP client starts.
        unsafe {
            std::env::set_var("RAGON_CLUSTER_FINGERPRINT", pin::fingerprint(&trusted.pem));
        }
    }
    if case == "node" {
        std::fs::write(
            home.path().join("primary.json"),
            serde_json::to_vec(&record(&trusted, None)).unwrap(),
        )
        .unwrap();
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let result = runtime.block_on(crate::auth::start_session(&url, home.path(), false));
    let before_model = gate.requests.lock().unwrap().clone();
    assert!(
        before_model
            .iter()
            .any(|(path, _, _)| path == "/ragon/v1/info"),
        "the gate was never reached"
    );
    assert!(
        before_model
            .iter()
            .all(|(_, tls, credential)| *tls && !credential),
        "start used plaintext or sent a credential before proof: {before_model:?}"
    );
    match case {
        "authority" | "node" => {
            let error =
                format!("{:#}", result.expect_err("an unproven node was accepted")).to_lowercase();
            assert!(
                error.contains("authority")
                    || error.contains("fingerprint")
                    || error.contains("identity"),
                "expected an authority or node identity refusal, got: {error}"
            );
        }
        "unconfirmed" => {
            let error = format!(
                "{:#}",
                result.expect_err("an unconfirmed authority was accepted")
            );
            assert!(
                error.contains("RAGON_CLUSTER_FINGERPRINT") && error.contains("confirm"),
                "expected instructions to confirm the authority, got: {error}"
            );
        }
        "no-http-fallback" => {
            assert!(
                result.is_err(),
                "an HTTPS origin with the wrong identity was accepted"
            );
            assert!(session(home.path(), &url).is_none());
        }
        _ => {
            assert_eq!(
                result.unwrap_or_else(|error| panic!(
                    "the confirmed node failed to start: {error:#}"
                )),
                (url.clone(), true)
            );
            let proof = session(home.path(), &url).expect("start left no proven session");
            assert_eq!(proof.info().node_id, "one");
            let bearer = proof
                .bearer(home.path())
                .expect("no key for the proven node");
            runtime.block_on(async {
                let route = crate::destination::require_direct(&url, home.path()).unwrap();
                let client = route
                    .apply(crate::proxy::direct_client_builder(Duration::from_secs(3)))
                    .build()
                    .unwrap();
                client
                    .get(format!("{url}/v1/models"))
                    .bearer_auth(bearer)
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap();
            });
            assert_eq!(
                gate.requests.lock().unwrap().last(),
                Some(&("/v1/models".to_owned(), true, true))
            );
        }
    }
}

#[test]
fn an_ipv4_address_accepts_the_confirmed_node() {
    address_case(
        "an_ipv4_address_accepts_the_confirmed_node",
        "127.0.0.1:0",
        "valid",
    );
}

#[test]
fn an_ipv6_address_accepts_the_confirmed_node() {
    address_case(
        "an_ipv6_address_accepts_the_confirmed_node",
        "[::1]:0",
        "valid",
    );
}

#[test]
fn an_address_with_a_different_authority_receives_no_credentials() {
    address_case(
        "an_address_with_a_different_authority_receives_no_credentials",
        "127.0.0.1:0",
        "authority",
    );
}

#[test]
fn an_address_with_the_right_authority_and_wrong_node_receives_no_credentials() {
    address_case(
        "an_address_with_the_right_authority_and_wrong_node_receives_no_credentials",
        "127.0.0.1:0",
        "node",
    );
}

#[test]
fn an_unattended_address_without_trust_explains_how_to_confirm() {
    address_case(
        "an_unattended_address_without_trust_explains_how_to_confirm",
        "127.0.0.1:0",
        "unconfirmed",
    );
}

#[test]
fn refused_address_does_not_fall_back_to_http() {
    address_case(
        "refused_address_does_not_fall_back_to_http",
        "127.0.0.1:0",
        "no-http-fallback",
    );
}

#[test]
fn a_dns_name_accepts_the_confirmed_node() {
    address_case(
        "a_dns_name_accepts_the_confirmed_node",
        "127.0.0.1:0",
        "dns",
    );
}

#[cfg(target_os = "linux")]
fn terminal_replacement(name: &str, one_time: bool, stdin: bool, recreated: bool) {
    use crate::auth::commands::{Io, Login};
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use std::os::fd::FromRawFd;
    use std::process::{Command, Stdio};

    const CHILD: &str = "RAGON_TEST_TERMINAL_REPLACEMENT";
    let home = tempfile::tempdir().unwrap();
    if std::env::var(CHILD).as_deref() != Ok(name) {
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: openpty fills the two descriptors; the termios and window size use defaults.
        let opened = unsafe {
            libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null(), std::ptr::null())
        };
        assert_eq!(opened, 0, "could not open a test terminal");
        // SAFETY: openpty returned two new, owned descriptors.
        let (_master, slave) = unsafe {
            (std::fs::File::from_raw_fd(master), std::fs::File::from_raw_fd(slave))
        };
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("{}::{name}", module_path!().split_once("::").unwrap().1), "--nocapture"])
            .env(CHILD, name)
            .env("HOME", home.path())
            .env("CODEX_HOME", home.path())
            .env_remove("RAGON_API_KEY")
            .env_remove("CODEX_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .stdin(Stdio::from(slave))
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        return;
    }

    // The same local address, but the node behind it is not this machine (a tunnel).
    let elsewhere = name.starts_with("a_local_address_of_another_node");
    // `ragon login` with no name: the numbered screen and its form.
    let screen = name.starts_with("the_sign_in_screen");
    crate::destination::without_vpn();
    if !one_time {
        let marker = ragon_node_locator::node_id_file().unwrap();
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(marker, if elsewhere { "another\n" } else { "one\n" }).unwrap();
    }
    let authority = Authority::new("terminal fixture");
    if recreated {
        // The stored sign-in is of an account with the same username that an admin has since made anew.
        let claims = serde_json::json!({"sub":"former","preferred_username":"t-legacy","https://ragon.dev/auth":{"org":"one"}});
        let claims = URL_SAFE_NO_PAD.encode(claims.to_string());
        let former = crate::auth::token_entry(&format!("e30.{claims}.fixture"), "former-access", "former-refresh");
        crate::auth::test_sign_in::sign_in(home.path(), "one", &authority.pem, Some(&former));
    }
    let replacement = format!("fixture-{}", std::process::id());
    let gate = AddressGate::start_with_replacement("127.0.0.1:0", &authority, "one", Some(replacement.clone()));
    let url = format!("https://localhost:{}", gate.address.port());
    let mut args = vec!["--username".into(), "t-legacy".into(), "--fingerprint".into(), pin::fingerprint(&authority.pem)];
    if stdin {
        args.push("--password-stdin".into());
    }
    let old = if one_time { "temporary-fixture" } else { "" };
    let mut input = format!("{old}\n{replacement}\nmismatch-fixture\n{replacement}\n{replacement}\n");
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut out = Vec::new();
    if screen {
        // A fingerprint without a name only confirms the node. The screen opens for `ragon login` alone.
        args.drain(..2); // --username t-legacy
        let mut io = Io { input: &mut "".as_bytes(), out: &mut out, tty: true };
        let bound = runtime.block_on(Login::parse(&args).unwrap().run(&url, home.path(), &mut io)).unwrap().code;
        assert_eq!(bound, 0);
        args.clear();
        input = format!("1\nt-legacy\n{input}");
    }
    let mut io = Io { input: &mut input.as_bytes(), out: &mut out, tty: !stdin };
    let exit = runtime
        .block_on(Login::parse(&args).unwrap().run(&url, home.path(), &mut io)).unwrap().code;
    let said = String::from_utf8(out).unwrap();
    let grants = gate.requests.lock().unwrap().iter().filter(|(path, _, _)| path == "/oauth/token").count();
    assert!(!said.contains(&replacement) && !said.contains("mismatch-fixture") && !said.contains("temporary-fixture"));
    if elsewhere {
        assert_eq!((exit, grants), (1, 0), "{said}");
        assert!(said.contains("works only on the node itself"), "{said}");
    } else if stdin {
        assert_eq!((exit, grants), (1, 1), "{said}");
        assert!(said.contains("terminal without --password-stdin"));
    } else {
        assert_eq!((exit, grants), (i32::from(recreated), 2), "{said}");
        assert_eq!(said.contains("  1. Sign in to "), screen, "{said}");
        let other = crate::auth::strings::fmt(crate::auth::strings::Key::OtherAccount, &["one"]);
        assert_eq!(said.contains(&other), recreated, "{said}");
        assert_eq!(said.matches("New password: ").count(), 2);
        assert_eq!(said.matches("Confirm new password: ").count(), 2);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_terminal_repeats_mismatched_empty_password_replacements() {
    terminal_replacement("the_terminal_repeats_mismatched_empty_password_replacements", false, false, false);
}

#[cfg(target_os = "linux")]
#[test]
fn the_terminal_replaces_a_one_time_password() {
    terminal_replacement("the_terminal_replaces_a_one_time_password", true, false, false);
}

#[cfg(target_os = "linux")]
#[test]
fn a_taken_new_password_is_not_called_refused_when_another_account_is_stored() {
    terminal_replacement("a_taken_new_password_is_not_called_refused_when_another_account_is_stored", true, false, true);
}

#[cfg(target_os = "linux")]
#[test]
fn password_stdin_tells_the_user_how_to_replace_an_empty_password() {
    terminal_replacement("password_stdin_tells_the_user_how_to_replace_an_empty_password", false, true, false);
}

#[cfg(target_os = "linux")]
#[test]
fn a_local_address_of_another_node_gets_no_empty_password_grant() {
    terminal_replacement("a_local_address_of_another_node_gets_no_empty_password_grant", false, false, false);
}

#[cfg(target_os = "linux")]
#[test]
fn the_sign_in_screen_replaces_an_empty_password() {
    terminal_replacement("the_sign_in_screen_replaces_an_empty_password", false, false, false);
}
