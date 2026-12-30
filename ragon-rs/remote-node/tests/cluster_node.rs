//! A node without Python and its cluster certificates, on the platform the test runs on: what the
//! pairing leaves, what a renewal changes, what is refused, and whom the port accepts.
//!
//! The authority here is rcgen's. The same rules are tested against the real one (the root
//! helper's, with `openssl`) and the real primary by tests/test_cluster_certificates.py.

use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use aws_lc_rs::encoding::{AsDer, PublicKeyX509Der};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeyPair as RsaKey, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};
use ragon_remote_node::cluster_certificate::{ClusterNode, INSTALL_OPERATION, READ_OPERATION, directory, node_name, sent_digest};
use ragon_remote_node::cluster_port::NodePort;
use ragon_remote_node::link_report::Identity;
use ragon_remote_node::node_account::NodeFiles;
#[cfg(unix)]
use ragon_remote_node::node_account::{NodeKeeper, SOCKET_NAME, ServiceNode, administers};
use ragon_remote_node::node_doors::{NodeDoors, Ports};
use ragon_remote_node::primary_only::{FACT_FILE, Places};
#[cfg(unix)]
use ragon_remote_node::primary_only::{LOOKUP, certified, publish};
use ragon_remote_node::primary_pin;
use ragon_supervisor::json::{self, Value};
use rcgen::{
    BasicConstraints, CertificateParams, CertificateRevocationListParams, CertificateSigningRequestParams, CertifiedIssuer, DnType,
    ExtendedKeyUsagePurpose, IsCa, KeyIdMethod, KeyPair, KeyUsagePurpose, RevokedCertParams, SerialNumber,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, ServerConnection, StreamOwned};
use time::{Duration, OffsetDateTime};

const NODE: &str = "11111111-2222-4333-8444-555555555555";
const OTHER: &str = "99999999-2222-4333-8444-555555555555";
const PRIMARY: &str = "22222222-2222-4333-8444-555555555555";

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let path = std::env::temp_dir().join(format!("ragon-cluster-node-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Folder(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Authority(CertifiedIssuer<'static, KeyPair>);

impl Authority {
    fn new() -> Authority {
        let mut params = CertificateParams::default();
        params.distinguished_name.push(DnType::CommonName, "Ragon cluster");
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        Authority(CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap())
    }

    fn sign(&self, key: &impl rcgen::PublicKeyData, name: &str, usages: &[ExtendedKeyUsagePurpose], serial: u64, days: i64) -> String {
        let mut params = CertificateParams::new(vec![name.to_string()]).unwrap();
        params.extended_key_usages = usages.to_vec();
        params.serial_number = Some(SerialNumber::from(serial));
        params.not_before = OffsetDateTime::now_utc() - Duration::days(30);
        params.not_after = OffsetDateTime::now_utc() + Duration::days(days);
        params.signed_by(key, &self.0).unwrap().pem().replace("\r\n", "\n")
    }

    /// What `sign-node` answers to this request.
    fn node(&self, request: &str, node_id: &str, serial: u64, days: i64) -> String {
        let asked = CertificateSigningRequestParams::from_pem(request).unwrap();
        self.sign(&asked.public_key, &node_name(node_id).unwrap(), &[ExtendedKeyUsagePurpose::ServerAuth], serial, days)
    }

    /// A caller's key and certificate, in one PEM.
    fn caller(&self, serial: u64) -> String {
        let key = KeyPair::generate().unwrap();
        let usages = [ExtendedKeyUsagePurpose::ClientAuth, ExtendedKeyUsagePurpose::ServerAuth];
        key.serialize_pem() + &self.sign(&key, "ragon.local", &usages, serial, 800)
    }

    fn trust(&self, number: u64, revoked: &[u64]) -> String {
        let now = OffsetDateTime::now_utc();
        let row = |serial: &u64| RevokedCertParams {
            serial_number: SerialNumber::from(*serial),
            revocation_time: now,
            reason_code: None,
            invalidity_date: None,
        };
        let list = CertificateRevocationListParams {
            this_update: now - Duration::days(1),
            next_update: now + Duration::days(3650),
            crl_number: SerialNumber::from(number),
            issuing_distribution_point: None,
            revoked_certs: revoked.iter().map(row).collect(),
            key_identifier_method: KeyIdMethod::Sha256,
        };
        (self.0.pem() + &list.signed_by(&self.0).unwrap().pem().unwrap()).replace("\r\n", "\n")
    }
}

fn base64(bytes: &[u8], alphabet: &[u8; 2]) -> String {
    let digit = |n: u8| match n {
        0..=25 => (b'A' + n) as char,
        26..=51 => (b'a' + n - 26) as char,
        52..=61 => (b'0' + n - 52) as char,
        _ => alphabet[usize::from(n - 62)] as char,
    };
    let bits: Vec<u8> = bytes.iter().flat_map(|byte| (0..8).rev().map(move |bit| byte >> bit & 1)).collect();
    bits.chunks(6).map(|six| digit((0..6).fold(0, |n, at| n << 1 | six.get(at).copied().unwrap_or(0)))).collect()
}

/// A primary's Admin signing key.
struct Primary(RsaKey);

impl Primary {
    fn new() -> Primary {
        Primary(RsaKey::generate(KeySize::Rsa2048).unwrap())
    }

    fn pairing_key(&self, primary: &str, member: &str) -> String {
        let der: PublicKeyX509Der<'_> = self.0.public_key().as_der().unwrap();
        let mut text = base64(der.as_ref(), b"+/");
        text.push_str(&"=".repeat((4 - text.len() % 4) % 4));
        format!("ssh-ed25519 AAAA {}:{primary}:{member}:{text}", primary_pin::PIN_COMMENT)
    }

    fn package(&self, node_id: &str, certificate: &str, trust: &str) -> String {
        self.package_as(PRIMARY, node_id, certificate, trust)
    }

    fn package_as(&self, primary: &str, node_id: &str, certificate: &str, trust: &str) -> String {
        let end = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() + 60;
        let digest = sent_digest(certificate, trust).unwrap();
        let claims = format!(
            r#"{{"iss":"ragon-primary","purpose":"ragon-cluster-certificate-v1","primary":"{primary}","node":"{node_id}","digest":"{digest}","exp":{end}}}"#
        );
        let signed = format!("{}.{}", base64(br#"{"alg":"RS256"}"#, b"-_"), base64(claims.as_bytes(), b"-_"));
        let mut signature = vec![0; self.0.public_modulus_len()];
        self.0.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), signed.as_bytes(), &mut signature).unwrap();
        let fields = [("token", format!("{signed}.{}", base64(&signature, b"-_"))), ("certificate", certificate.into()), ("trust", trust.into())];
        Value::Object(fields.into_iter().map(|(name, text)| (name.to_string(), Value::str(text))).collect()).to_json()
    }
}

/// Pairs as `ragon node authorize` does; `grant` is the writing of `authorized_keys`.
fn pair(path: &Path, key: &str, grant: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    primary_pin::keep(path, key, Some(NODE), grant)
}

fn keep(path: &Path, key: &str) -> Result<(), String> {
    pair(path, key, || Ok(()))
}

fn serve(home: &Path, operation: &str, input: &str) -> Result<String, String> {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = ClusterNode::new(home, Some(NODE.into())).serve(operation, &mut input.as_bytes(), &mut out, &mut err);
    if code == 0 { Ok(String::from_utf8(out).unwrap()) } else { Err(String::from_utf8(err).unwrap()) }
}

fn request(home: &Path) -> String {
    let answer = json::parse(&serve(home, READ_OPERATION, "").unwrap()).unwrap();
    answer.get("request").and_then(Value::as_str).unwrap().to_string()
}

/// A paired node: its home, its primary, its authority; the first certificate is installed.
fn paired(name: &str) -> (Folder, Primary, Authority) {
    let (home, primary, authority) = (Folder::new(name), Primary::new(), Authority::new());
    keep(&primary_pin::path(&home.0), &primary.pairing_key(PRIMARY, NODE)).unwrap();
    let certificate = authority.node(&request(&home.0), NODE, 1, 40);
    serve(&home.0, INSTALL_OPERATION, &primary.package(NODE, &certificate, &authority.trust(1, &[]))).unwrap();
    (home, primary, authority)
}

fn files(home: &Path) -> Vec<(String, String)> {
    let mut files: Vec<_> = fs::read_dir(directory(home))
        .unwrap()
        .map(|entry| entry.unwrap())
        .map(|entry| (entry.file_name().into_string().unwrap(), fs::read_to_string(entry.path()).unwrap()))
        .collect();
    files.sort();
    files
}

#[test]
fn a_pairing_leaves_a_certificate_and_a_renewal_replaces_it() {
    let (home, primary, authority) = paired("renewal");
    let first = files(&home.0);
    assert_eq!(first.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["node.pem", "trust.pem"]);
    assert!(first[0].1.contains("PRIVATE KEY") && first.iter().all(|(_, text)| !text.contains('\r')));

    let asked = request(&home.0);
    assert_eq!(files(&home.0).len(), 3, "the pending key waits for its answer");
    // The request differs in its signature only: the pending key is kept.
    let public = |text: &str| rcgen::PublicKeyData::der_bytes(&CertificateSigningRequestParams::from_pem(text).unwrap().public_key).to_vec();
    assert_eq!(public(&request(&home.0)), public(&asked));
    let renewed = authority.node(&asked, NODE, 2, 825);
    serve(&home.0, INSTALL_OPERATION, &primary.package(NODE, &renewed, &authority.trust(2, &[]))).unwrap();
    let second = files(&home.0);
    assert_eq!(second.len(), 2);
    assert!(second[0].1.ends_with(&renewed) && second[0].1 != first[0].1 && second[1].1 != first[1].1);

    // A new list alone: the certificate stays.
    serve(&home.0, INSTALL_OPERATION, &primary.package(NODE, "", &authority.trust(300, &[1]))).unwrap();
    assert_eq!(files(&home.0)[0], second[0]);
}

#[test]
fn only_its_own_primarys_newer_answer_is_installed() {
    let (home, primary, authority) = paired("refusals");
    let trust = authority.trust(256, &[1]);
    let asked = request(&home.0);
    let good = authority.node(&asked, NODE, 3, 825);
    serve(&home.0, INSTALL_OPERATION, &primary.package(NODE, &good, &trust)).unwrap();

    let asked = request(&home.0);
    let (good, stranger) = (authority.node(&asked, NODE, 4, 825), Authority::new());
    let held = files(&home.0);
    let refused = [
        (Primary::new().package(NODE, &good, &trust), "not signed by this node's primary"),
        (primary.package(OTHER, &good, &trust), "not signed by this node's primary"),
        (primary.package(NODE, &good, &trust).replace("BEGIN CERT", "BEGIN  CERT"), "not signed by this node's primary"),
        (primary.package(NODE, &stranger.node(&asked, NODE, 4, 825), &trust), "not from this authority"),
        (primary.package(NODE, "", &stranger.trust(999, &[])), "not from this authority"),
        // 255 is one byte and 256 is two: compared as numbers.
        (primary.package(NODE, &good, &authority.trust(255, &[])), "older than the one in use"),
        (primary.package(NODE, &authority.node(&asked, OTHER, 4, 825), &trust), "another node"),
        (primary.package(NODE, &authority.node(&asked, NODE, 1, 825), &trust), "revoked"),
        (primary.package(NODE, &authority.node(&asked, NODE, 4, -1), &trust), "expired"),
        (primary.package(NODE, &good, "nonsense"), "not an authority and its list"),
    ];
    for (package, reason) in refused {
        let said = serve(&home.0, INSTALL_OPERATION, &package).expect_err(reason);
        assert!(said.contains(reason), "{said} (wanted: {reason})");
        assert_eq!(files(&home.0), held, "{reason}");
    }
    serve(&home.0, INSTALL_OPERATION, &primary.package(NODE, &good, &trust)).unwrap();
}

#[test]
fn a_detached_node_deletes_its_certificate_and_keeps_the_trust() {
    let (home, primary, authority) = paired("detach");
    let trust = files(&home.0).remove(1);
    request(&home.0);
    assert!(serve(&home.0, INSTALL_OPERATION, &Primary::new().package(NODE, "", "")).is_err());
    assert_eq!(files(&home.0).len(), 3, "only its own primary detaches it");
    for _ in 0..2 {
        serve(&home.0, INSTALL_OPERATION, &primary.package(NODE, "", "")).unwrap();
        assert_eq!(files(&home.0), [trust.clone()]);
    }
    // Added again, it takes a new certificate.
    let certificate = authority.node(&request(&home.0), NODE, 2, 825);
    serve(&home.0, INSTALL_OPERATION, &primary.package(NODE, &certificate, &authority.trust(2, &[1]))).unwrap();
    assert_eq!(files(&home.0).len(), 2);
}

#[test]
fn a_node_keeps_to_its_first_primary() {
    let home = Folder::new("pin");
    let (path, primary) = (primary_pin::path(&home.0), Primary::new());
    let keep = |key: &str| keep(&path, key);
    // A laptop that only runs jobs here pins nothing.
    keep("ssh-ed25519 AAAA somebody").unwrap();
    assert!(!path.exists());
    assert!(keep(&primary.pairing_key(PRIMARY, OTHER)).is_err() && !path.exists());
    keep(&primary.pairing_key(PRIMARY, NODE)).unwrap();
    keep(&primary.pairing_key(PRIMARY, NODE)).unwrap();
    let held = fs::read(&path).unwrap();
    let said = keep(&primary.pairing_key(OTHER, NODE)).unwrap_err();
    assert!(said.contains(PRIMARY));
    // Tracker #1559: deleting the pin leaves the former primary's SSH key where it is.
    assert!(said.contains(&format!("removes the SSH key of {PRIMARY} from the .ssh/authorized_keys")), "{said}");
    assert!(keep(&Primary::new().pairing_key(PRIMARY, NODE)).unwrap_err().contains("another key"));
    assert_eq!(fs::read(&path).unwrap(), held);
}

#[test]
fn an_interrupted_install_never_leaves_a_new_certificate_with_older_trust() {
    let (home, primary, authority) = paired("interrupted");
    let folder = directory(&home.0);
    let renewed = authority.node(&request(&home.0), NODE, 2, 825);
    let package = primary.package(NODE, &renewed, &authority.trust(2, &[1]));
    let (node, trust) = (folder.join("node.pem"), folder.join("trust.pem"));
    let held = fs::read(&node).unwrap();
    // A folder where a file belongs: that write fails.
    fs::remove_file(&trust).unwrap();
    fs::create_dir_all(trust.join("x")).unwrap();
    assert!(serve(&home.0, INSTALL_OPERATION, &package).unwrap_err().contains("could not write trust.pem"));
    assert_eq!(fs::read(&node).unwrap(), held);
    // The same answer, sent again, completes it: the pending key was kept.
    fs::remove_dir_all(&trust).unwrap();
    serve(&home.0, INSTALL_OPERATION, &package).unwrap();
    assert!(fs::read_to_string(&node).unwrap().ends_with(&renewed));
}

/// Holds the lock at `path` as another process would, starts `then`, lets `meanwhile` change what
/// `then` decides on, and lets go.
fn behind_the_lock<T: Send + 'static>(path: &Path, then: impl FnOnce() -> T + Send + 'static, meanwhile: impl FnOnce()) -> T {
    let lock = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path).unwrap();
    lock.lock().unwrap();
    let other = std::thread::spawn(then);
    std::thread::sleep(std::time::Duration::from_millis(500));
    meanwhile();
    drop(lock);
    other.join().unwrap()
}

#[test]
fn an_install_that_overlaps_a_newer_one_puts_no_older_list_back() {
    let (home, primary, authority) = paired("overlap");
    let folder = directory(&home.0);
    let older = primary.package(NODE, "", &authority.trust(2, &[]));
    let newer = authority.trust(3, &[7]);
    let at = home.0.clone();
    let said = behind_the_lock(
        &folder.with_extension("lock"),
        move || serve(&at, INSTALL_OPERATION, &older),
        || fs::write(folder.join("trust.pem"), &newer).unwrap(),
    );
    assert!(said.unwrap_err().contains("older than the one in use"));
    assert_eq!(fs::read_to_string(folder.join("trust.pem")).unwrap(), newer);
}

#[test]
fn a_first_pairing_that_overlaps_another_does_not_replace_its_pin() {
    let home = Folder::new("pins");
    let (path, first) = (primary_pin::path(&home.0), Primary::new());
    // The other primary's pin, made where this test cannot collide with it.
    let spare = Folder::new("pins-spare");
    keep(&primary_pin::path(&spare.0), &first.pairing_key(OTHER, NODE)).unwrap();
    let won = fs::read(primary_pin::path(&spare.0)).unwrap();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let (at, key) = (path.clone(), Primary::new().pairing_key(PRIMARY, NODE));
    let said = behind_the_lock(&path.with_extension("lock"), move || keep(&at, &key), || fs::write(&path, &won).unwrap());
    assert!(said.unwrap_err().contains(OTHER));
    assert_eq!(fs::read(&path).unwrap(), won);
}

#[test]
fn a_pairing_that_cannot_authorise_the_key_leaves_no_pin() {
    let home = Folder::new("ungranted");
    let (path, primary) = (primary_pin::path(&home.0), Primary::new());
    let full = || Err("authorized_keys: no space".to_string());
    assert_eq!(pair(&path, &primary.pairing_key(PRIMARY, NODE), full).unwrap_err(), "authorized_keys: no space");
    assert!(!path.exists());
    // A pin from an earlier pairing is not this call's to take back.
    keep(&path, &primary.pairing_key(PRIMARY, NODE)).unwrap();
    let held = fs::read(&path).unwrap();
    pair(&path, &primary.pairing_key(PRIMARY, NODE), full).unwrap_err();
    assert_eq!(fs::read(&path).unwrap(), held);
}

/// The TLS of a caller with these certificates.
fn client(trust: &str, own: Option<&str>) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from_pem_slice(trust.as_bytes()).unwrap()).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider).with_protocol_versions(&[&rustls::version::TLS13]).unwrap().with_root_certificates(roots);
    Arc::new(match own {
        None => config.with_no_client_auth(),
        Some(own) => {
            let chain = vec![CertificateDer::from_pem_slice(own.as_bytes()).unwrap()];
            config.with_client_auth_cert(chain, PrivateKeyDer::from_pem_slice(own.as_bytes()).unwrap()).unwrap()
        }
    })
}

/// What a caller with these certificates reads from the node's port, and why the port refused it.
fn call(port: &NodePort, trust: &str, own: Option<&str>) -> (String, Result<(), String>) {
    let config = client(trust, own);
    let name = ServerName::try_from(node_name(NODE).unwrap()).unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let caller = std::thread::spawn(move || {
        let mut read = String::new();
        let mut link = ClientConnection::new(config, name).unwrap();
        let mut stream = TcpStream::connect(address).unwrap();
        let _ = rustls::Stream::new(&mut link, &mut stream).read_to_string(&mut read);
        read
    });
    let (mut stream, _) = listener.accept().unwrap();
    let mut link = ServerConnection::new(port.config().unwrap()).unwrap();
    let served = (|| {
        while link.is_handshaking() {
            link.complete_io(&mut stream)?;
        }
        link.writer().write_all(b"served")?;
        link.send_close_notify();
        link.complete_io(&mut stream).map(|_| ())
    })();
    drop(stream);
    (caller.join().unwrap(), served.map_err(|error: std::io::Error| error.to_string()))
}

#[test]
fn the_port_accepts_only_the_primarys_certificate() {
    let (home, primary, authority) = paired("port");
    let port = NodePort::new(&directory(&home.0));
    let trust = authority.trust(1, &[]);
    let own = authority.caller(7);
    assert_eq!(call(&port, &trust, Some(&own)), ("served".into(), Ok(())));

    let node = fs::read_to_string(directory(&home.0).join("node.pem")).unwrap();
    let stranger = Authority::new().caller(7);
    for (own, reason) in [
        (None, "no certificates"),
        (Some(node.as_str()), "client authentication"),
        (Some(stranger.as_str()), "BadSignature"),
    ] {
        let (read, said) = call(&port, &trust, own);
        let said = said.unwrap_err();
        assert!(read.is_empty() && said.contains(reason), "{said} (wanted: {reason})");
    }

    // Revoked while the port runs.
    serve(&home.0, INSTALL_OPERATION, &primary.package(NODE, "", &authority.trust(2, &[7]))).unwrap();
    let (read, said) = call(&port, &trust, Some(&own));
    assert!(read.is_empty() && said.unwrap_err().contains("Revoked"));
    assert_eq!(call(&port, &trust, Some(&authority.caller(8))), ("served".into(), Ok(())));

    // Without its files it serves nobody.
    fs::remove_file(directory(&home.0).join("trust.pem")).unwrap();
    assert!(port.config().unwrap_err().contains("missing"));
}

/// A stand-in for the model server, on a loopback port: it lists one model, and answers a request
/// with the request's own body. A request for `slow` gets its answer's first half only.
struct Engine {
    port: u16,
    /// What the engine saw of a caller that left before its answer ended.
    left: std::sync::mpsc::Receiver<()>,
}

impl Engine {
    fn new() -> Engine {
        Engine::at(TcpListener::bind(("127.0.0.1", 0)).unwrap())
    }

    fn at(listener: TcpListener) -> Engine {
        let port = listener.local_addr().unwrap().port();
        let (tell, left) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let tell = tell.clone();
                std::thread::spawn(move || Engine::serve(stream, &tell));
            }
        });
        Engine { port, left }
    }

    fn serve(mut stream: TcpStream, tell: &std::sync::mpsc::Sender<()>) {
        let mut raw = Vec::new();
        let mut buffer = [0u8; 65536];
        let body = loop {
            let count = stream.read(&mut buffer).unwrap_or(0);
            raw.extend_from_slice(&buffer[..count]);
            let Some(end) = raw.windows(4).position(|window| window == b"\r\n\r\n") else {
                if count == 0 {
                    return;
                }
                continue;
            };
            let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
            let length = head.lines().find_map(|line| line.strip_prefix("content-length: ")).map_or(0, |text| text.parse().unwrap());
            if raw.len() >= end + 4 + length || count == 0 {
                break raw.split_off(end + 4);
            }
        };
        let body = match raw.starts_with(b"GET /v1/models ") {
            true => br#"{"data": [{"id": "org/m", "owned_by": "ragon-engine", "max_model_len": 9}]}"#.to_vec(),
            false if raw.starts_with(b"GET /metrics ") => b"ragon:sessions{a=\"b\"} 4\nsglang:num_running_reqs 2\n".to_vec(),
            false if raw.starts_with(b"GET ") => {
                let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n");
                return;
            }
            false => body,
        };
        stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).unwrap();
        if body.windows(4).any(|window| window == b"slow") {
            stream.write_all(&body[..body.len() / 2]).unwrap();
            if stream.read(&mut buffer).unwrap_or(0) == 0 {
                tell.send(()).unwrap();
            }
            return;
        }
        let _ = stream.write_all(&body);
    }
}

/// A port nobody listens on, given out once in this program. It is below the range the system hands out by
/// itself: a port of that range is free again as soon as it is known, and can go to a server of another test.
fn free_port() -> u16 {
    static NEXT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);
    free_port_in(20_000 + (std::process::id() % 100) as u16 * 100, &NEXT)
}

/// The next free port from `first` on, one that no other program given the same start has taken: a port is
/// held by an advisory lock on a file of its name for as long as this program runs (tracker #2361, #2364).
/// Binding it to look is not enough: two programs both find it free, and the second then talks to the first's server.
fn free_port_in(first: u16, next: &std::sync::atomic::AtomicU16) -> u16 {
    static HELD: std::sync::Mutex<Vec<fs::File>> = std::sync::Mutex::new(Vec::new());
    loop {
        let port = first + next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        assert!(port < 32_768, "no free port below the system's own range");
        let claim = fs::OpenOptions::new().create(true).write(true).truncate(false).open(std::env::temp_dir().join(format!("ragon-test-port-{port}.lock")));
        let Ok(claim) = claim else { continue };
        if claim.try_lock().is_ok() && TcpListener::bind(("127.0.0.1", port)).is_ok() {
            HELD.lock().unwrap().push(claim);
            return port;
        }
    }
}

#[test]
fn two_programs_that_start_at_the_same_port_are_given_different_ones() {
    // As two test programs are whose process numbers end in the same two digits.
    let (one, other) = (std::sync::atomic::AtomicU16::new(0), std::sync::atomic::AtomicU16::new(0));
    let given: Vec<(u16, u16)> = (0..20).map(|_| (free_port_in(31_000, &one), free_port_in(31_000, &other))).collect();
    let mut all: Vec<u16> = given.iter().flat_map(|(a, b)| [*a, *b]).collect();
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), 40, "ports given to both programs: {given:?}");
}

/// The ports of the node below `home` in front of `engine`; every caller is another machine unless
/// `own` says so.
fn doors(home: &Path, engine: u16, own: fn(IpAddr, IpAddr) -> bool) -> (NodeDoors, Ports) {
    let ports = Ports { address: IpAddr::from([127, 0, 0, 1]), model: free_port(), link: free_port(), engine, own, silence: SILENCE };
    let identity = Identity { node_id: Some(NODE.into()), version: "1".into(), build: Some("org/m@1".into()) };
    let mut doors = NodeDoors::new(home, ports, identity, Box::new(|_| ()));
    doors.follow(doors.engine_port().is_some());
    (doors, ports)
}

const SILENCE: std::time::Duration = std::time::Duration::from_millis(600);
const HERE: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
const HERE6: IpAddr = IpAddr::V6(std::net::Ipv6Addr::LOCALHOST);

fn post(path: &str, body: &str) -> String {
    format!("POST {path} HTTP/1.1\r\nHost: n\r\nContent-Length: {}\r\n\r\n{body}", body.len())
}

const LOAD: &str = "GET /ragon/v1/load HTTP/1.1\r\nHost: n\r\n\r\n";

/// The link as the primary opens it, with its request sent.
fn link(port: u16, trust: &str, own: &str, request: &str) -> StreamOwned<ClientConnection, TcpStream> {
    link_to(HERE, port, trust, own, request)
}

fn link_to(at: IpAddr, port: u16, trust: &str, own: &str, request: &str) -> StreamOwned<ClientConnection, TcpStream> {
    let socket = TcpStream::connect((at, port)).unwrap();
    socket.set_read_timeout(Some(std::time::Duration::from_secs(20))).unwrap();
    let name = ServerName::try_from(node_name(NODE).unwrap()).unwrap();
    let mut link = StreamOwned::new(ClientConnection::new(client(trust, Some(own)), name).unwrap(), socket);
    link.write_all(request.as_bytes()).unwrap();
    link.flush().unwrap();
    link
}

/// The whole answer to a request over the link.
fn ask(port: u16, trust: &str, own: &str, request: &str) -> String {
    let mut text = String::new();
    link(port, trust, own, request).read_to_string(&mut text).unwrap();
    text
}

/// The whole answer to a request over plain HTTP; None when nothing listens.
fn plain(port: u16, request: &str) -> Option<String> {
    plain_to(HERE, port, request)
}

fn plain_to(at: IpAddr, port: u16, request: &str) -> Option<String> {
    let mut socket = TcpStream::connect((at, port)).ok()?;
    socket.set_read_timeout(Some(std::time::Duration::from_secs(20))).unwrap();
    socket.write_all(request.as_bytes()).unwrap();
    let mut text = Vec::new();
    let _ = socket.read_to_end(&mut text);
    Some(String::from_utf8_lossy(&text).into_owned())
}

#[test]
fn the_primary_is_served_over_the_link_and_another_machine_is_refused() {
    let (home, _primary, authority) = paired("doors");
    let (engine, trust) = (Engine::new(), authority.trust(1, &[]));
    let own = authority.caller(7);
    let (_doors, ports) = doors(&home.0, engine.port, |_, _| false);

    let report = ask(ports.link, &trust, &own, LOAD);
    let body = json::parse(report.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(body.get("state").and_then(Value::as_str), Some("ok"), "{report}");
    assert_eq!(body.get("build").and_then(Value::as_str), Some("org/m@1"));
    assert_eq!(body.get("sessions_busy").and_then(Value::as_u64), Some(2));
    assert_eq!(body.get("sessions_total").and_then(Value::as_u64), Some(4));
    assert!(body.get("hold").unwrap().is_null() && body.get("mem_available_mib").is_some());

    let answer = ask(ports.link, &trust, &own, &post("/v1/responses", r#"{"model": "gpt-x", "n": 1.0}"#));
    assert!(answer.starts_with("HTTP/1.1 200 ") && answer.ends_with(r#"{"model": "org/m", "n": 1.0}"#), "{answer}");
    assert!(ask(ports.link, &trust, &own, &post("/v1/embeddings", "{}")).starts_with("HTTP/1.1 404 "));

    for request in [post("/v1/responses", "{}"), "GET /v1/models HTTP/1.1\r\n\r\n".into(), LOAD.into()] {
        let answer = plain(ports.model, &request).unwrap();
        assert!(answer.starts_with("HTTP/1.1 403 ") && answer.contains("primary_only") && answer.contains("node-22222222"), "{answer}");
        assert_eq!(plain(ports.link, &request).unwrap_or_default().find("HTTP/"), None, "the link speaks TLS only");
    }
}

#[test]
fn a_long_request_over_a_slow_network_arrives_and_a_silent_one_ends() {
    let (home, _primary, authority) = paired("doors-slow");
    let (engine, trust, own) = (Engine::new(), authority.trust(1, &[]), authority.caller(7));
    let (_doors, ports) = doors(&home.0, engine.port, |_, _| false);
    let (head, body) = ("POST /v1/responses HTTP/1.1\r\nHost: n\r\nContent-Length: 20\r\n\r\n", r#"{"model": "org/m"}  "#);
    let mut slow = link(ports.link, &trust, &own, head);
    for piece in body.as_bytes().chunks(2) {
        std::thread::sleep(SILENCE / 4); // the whole takes two and a half times `SILENCE`
        slow.write_all(piece).unwrap();
        slow.flush().unwrap();
    }
    let mut answer = String::new();
    slow.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");

    let mut silent = link(ports.link, &trust, &own, &format!("{head}{{"));
    let began = std::time::Instant::now();
    assert!(!matches!(silent.read(&mut [0u8; 1]), Ok(1..)), "no answer to half a request");
    assert!(began.elapsed() < std::time::Duration::from_secs(10));
}

#[test]
fn a_refused_caller_that_sends_much_still_reads_the_refusal() {
    let (home, _primary, _authority) = paired("doors-much");
    let engine = Engine::new();
    let (_doors, ports) = doors(&home.0, engine.port, |_, _| false);
    let answer = plain(ports.model, &post("/v1/responses", &"x".repeat(1 << 20))).unwrap();
    assert!(answer.contains("primary_only"), "{answer}");
}

#[test]
fn this_machine_goes_on_with_the_model() {
    let (home, _primary, _authority) = paired("doors-own");
    let engine = Engine::new();
    let (_doors, ports) = doors(&home.0, engine.port, ragon_remote_node::primary_only::own_machine);
    let answer = plain(ports.model, &post("/v1/responses", r#"{"model": "x"}"#)).unwrap();
    assert!(answer.starts_with("HTTP/1.1 200 ") && answer.ends_with(r#"{"model": "x"}"#), "as it came: {answer}");
}

#[test]
fn the_engine_stops_when_the_primary_leaves() {
    let (home, _primary, authority) = paired("doors-leave");
    let engine = Engine::new();
    let (_doors, ports) = doors(&home.0, engine.port, |_, _| false);
    let mut left = link(ports.link, &authority.trust(1, &[]), &authority.caller(7), &post("/v1/responses", r#"{"model": "org/m", "x": "slow"}"#));
    let mut some = [0u8; 16];
    left.read_exact(&mut some).unwrap();
    assert!(engine.left.try_recv().is_err(), "the engine works on");
    drop(left);
    engine.left.recv_timeout(std::time::Duration::from_secs(10)).expect("the engine's client left too");
}

#[test]
fn the_ports_follow_the_pairing() {
    let (home, primary, authority) = paired("doors-follow");
    let (engine, trust, own) = (Engine::new(), authority.trust(1, &[]), authority.caller(7));
    let (mut doors, ports) = doors(&home.0, engine.port, |_, _| false);
    assert_eq!(doors.engine_port(), Some(engine.port));

    doors.admit(false);
    assert!(ask(ports.link, &trust, &own, LOAD).contains("battery"));
    let held = ask(ports.link, &trust, &own, &post("/v1/responses", "{}"));
    assert!(held.starts_with("HTTP/1.1 503 ") && held.contains("Retry-After"), "{held}");

    serve(&home.0, INSTALL_OPERATION, &primary.package(NODE, "", "")).unwrap();
    assert_eq!(doors.engine_port(), None);
    // Until the engine is back on its port, other machines are let in through this one.
    assert!(plain(ports.model, "GET /v1/models HTTP/1.1\r\nConnection: close\r\n\r\n").unwrap().starts_with("HTTP/1.1 200 "));
    doors.follow(false);
    assert_eq!((plain(ports.model, LOAD), plain(ports.link, LOAD)), (None, None), "both ports are given back");

    // A node with a certificate that follows nobody (its pin is gone) keeps its public port.
    let certificate = authority.node(&request(&home.0), NODE, 2, 40);
    serve(&home.0, INSTALL_OPERATION, &primary.package(NODE, &certificate, &trust)).unwrap();
    assert_eq!(doors.engine_port(), Some(engine.port));
    fs::remove_file(primary_pin::path(&home.0)).unwrap();
    assert_eq!(doors.engine_port(), None);
}

/// What a service may find where its pin belongs: a damaged file, no text, no file at all. One that
/// may not be read is [`a_node_whose_files_are_another_accounts_stays_closed`].
fn damage(pin: &Path, how: &str) {
    match how {
        "half" => fs::write(pin, "Primary-Node: ").unwrap(),
        "empty" => fs::write(pin, "").unwrap(),
        "bytes" => fs::write(pin, [0xff, 0xfe, 0]).unwrap(),
        _ => {
            fs::remove_file(pin).unwrap();
            fs::create_dir(pin).unwrap();
        }
    }
}

const DAMAGES: [&str; 4] = ["half", "empty", "bytes", "folder"];
const MODELS: &str = "GET /v1/models HTTP/1.1\r\nConnection: close\r\n\r\n";

#[test]
fn a_node_whose_pin_cannot_be_read_stays_closed_and_says_why() {
    for how in DAMAGES {
        let (home, _primary, _authority) = paired(&format!("damaged-{how}"));
        let (engine, pin) = (Engine::new(), primary_pin::path(&home.0));
        let (tell, told) = std::sync::mpsc::channel();
        let ports = Ports { address: IpAddr::from([127, 0, 0, 1]), model: free_port(), link: free_port(), engine: engine.port, own: |_, _| false, silence: SILENCE };
        let identity = Identity { node_id: Some(NODE.into()), version: "1".into(), build: None };
        let mut doors = NodeDoors::new(&home.0, ports, identity, Box::new(move |line| tell.send(line.to_string()).unwrap()));
        damage(&pin, how);
        assert_eq!(doors.engine_port(), Some(engine.port), "{how}: the engine stays on loopback");
        for _ in 0..3 {
            doors.follow(true);
        }
        assert!(plain(ports.model, MODELS).unwrap().starts_with("HTTP/1.1 403 "), "{how}: another machine is refused");
        let said: Vec<String> = told.try_iter().filter(|line| line.contains(pin.to_str().unwrap())).collect();
        assert_eq!(said.len(), 1, "{how}: said once: {said:?}");

        // Without a certificate no node is closed, whatever its pin (R57); without a pin it follows nobody.
        let node = directory(&home.0).join("node.pem");
        fs::rename(&node, home.0.join("aside")).unwrap();
        assert_eq!(doors.engine_port(), None, "{how}");
        fs::rename(home.0.join("aside"), &node).unwrap();
        if how == "folder" { fs::remove_dir(&pin).unwrap() } else { fs::remove_file(&pin).unwrap() }
        assert_eq!(doors.engine_port(), None, "{how}");
    }
}

/// What an account that reaches the service's state folder reads there.
fn published(state: &Path) -> Option<Result<String, String>> {
    ragon_remote_node::primary_only::published(&Places::only(state))
}

/// What the service tells the other accounts here, without a secret, follows the pairing.
#[test]
fn the_service_says_to_every_account_whom_the_node_serves_alone() {
    let (home, _primary, _authority) = paired("told");
    let state = Folder::new("told-state");
    let fact = state.0.join(FACT_FILE);
    let (node, pin) = (directory(&home.0).join("node.pem"), primary_pin::path(&home.0));
    let (quiet, _ports) = doors(&home.0, 1, |_, _| false);
    assert!(!fact.exists());
    let mut doors = quiet.told_in(Places::only(&state.0));
    assert_eq!(published(&state.0), Some(Ok(PRIMARY.into())), "at once, before the engine starts");
    assert_eq!(fs::read_to_string(&fact).unwrap().replace(' ', ""), format!(r#"{{"primary":"{PRIMARY}"}}"#), "and nothing else");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&fact).unwrap().permissions().mode() & 0o777, 0o644);
    }
    fs::write(&fact, "x").unwrap();
    assert!(published(&state.0).unwrap().unwrap_err().contains(FACT_FILE), "damaged");
    doors.follow(true);
    assert_eq!(published(&state.0), Some(Ok(PRIMARY.into())), "written again");

    let held = fs::read(&pin).unwrap();
    fs::write(&pin, "not a pin").unwrap();
    doors.follow(true);
    assert_eq!(published(&state.0), Some(Ok(String::new())), "closed, by a primary that is not known");
    fs::write(&pin, held).unwrap();
    fs::remove_file(&node).unwrap();
    doors.follow(false);
    assert!(published(&state.0).is_none() && fact.exists(), "open, and said so");
}

/// The service was registered again under another account: its own folders are closed to it. A test
/// that runs as root reads them all the same, and finds the node closed too.
#[cfg(unix)]
#[test]
fn a_node_whose_files_are_another_accounts_stays_closed() {
    use std::os::unix::fs::PermissionsExt;
    let (home, _primary, _authority) = paired("no-access");
    let (doors, _ports) = doors(&home.0, 1, |_, _| false);
    let pin = primary_pin::path(&home.0);
    let mode = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    let files = NodeFiles::Own(home.0.clone(), Some(NODE.into()));
    mode(&pin, 0);
    assert_eq!(doors.engine_port(), Some(1), "the pin");
    let folders = [pin.parent().unwrap().to_path_buf(), directory(&home.0)];
    folders.iter().for_each(|folder| mode(folder, 0));
    let (port, follows) = (doors.engine_port(), files.follows());
    folders.iter().for_each(|folder| mode(folder, 0o700));
    assert_eq!(port, Some(1), "the folders of the pin and of the certificate");
    assert!(follows.unwrap().is_some(), "no other primary may take it for a node that follows nobody");
}

#[test]
fn a_pin_that_cannot_be_read_is_not_replaced() {
    for how in DAMAGES {
        let (home, _primary, _authority) = paired(&format!("kept-{how}"));
        let (pin, held) = (primary_pin::path(&home.0), files(&home.0));
        damage(&pin, how);
        let said = keep(&pin, &Primary::new().pairing_key(OTHER, NODE)).unwrap_err();
        assert!(said.contains(pin.to_str().unwrap()), "{how}: it names what to delete: {said}");
        assert!(pin.exists() && files(&home.0) == held, "{how}");
        assert_eq!(NodeFiles::Own(home.0.clone(), None).follows(), Ok(Some(String::new())), "{how}");
    }
}

/// The key that waits for an answer. The requests made with one key differ: each is signed anew.
fn pending(home: &Path) -> String {
    fs::read_to_string(directory(home).join("node.key")).unwrap()
}

#[test]
fn the_former_primarys_certificate_goes_before_another_one_is_pinned() {
    let (home, first, authority) = paired("change");
    let (pin, node) = (primary_pin::path(&home.0), directory(&home.0).join("node.pem"));
    request(&home.0);
    let former = pending(&home.0);
    // The same primary again, also over a pin from before the id was kept: nothing goes.
    let held = files(&home.0);
    keep(&pin, &first.pairing_key(PRIMARY, NODE)).unwrap();
    let text = fs::read_to_string(&pin).unwrap();
    fs::write(&pin, text.split_once('\n').unwrap().1).unwrap();
    keep(&pin, &first.pairing_key(PRIMARY, NODE)).unwrap();
    assert_eq!(files(&home.0), held);

    let (engine, trust, own) = (Engine::new(), authority.trust(1, &[]), authority.caller(7));
    let (mut doors, ports) = doors(&home.0, engine.port, |_, _| false);
    assert!(ask(ports.link, &trust, &own, LOAD).starts_with("HTTP/1.1 200 "));
    // As the refusal of another primary asks for.
    fs::remove_file(&pin).unwrap();
    doors.follow(false);
    assert_eq!(plain(ports.link, LOAD), None, "whoever is followed no longer is let in no longer");

    // The certificate cannot be deleted: then nobody is pinned beside it.
    let (certificate, second) = (fs::read(&node).unwrap(), Primary::new());
    fs::remove_file(&node).unwrap();
    fs::create_dir_all(node.join("x")).unwrap();
    assert!(keep(&pin, &second.pairing_key(OTHER, NODE)).unwrap_err().contains("node.pem"));
    assert!(!pin.exists());
    fs::remove_dir_all(&node).unwrap();
    fs::write(&node, certificate).unwrap();

    keep(&pin, &second.pairing_key(OTHER, NODE)).unwrap();
    assert_eq!(files(&home.0).iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["trust.pem"], "the list outlives a change, as on Linux");
    assert_eq!(NodeFiles::Own(home.0.clone(), None).certified(), Ok(false), "no member until the new certificate comes");
    request(&home.0);
    assert_ne!(pending(&home.0), former, "a key of its own for the new primary");
}

/// `ragon node request`: the node asks for a certificate, then pins, then installs the answer.
#[test]
fn a_node_that_asks_another_primary_makes_a_new_key_and_keeps_it_for_the_answer() {
    let (home, _first, _authority) = paired("ask-other");
    request(&home.0);
    let (former, second, authority) = (pending(&home.0), Primary::new(), Authority::new());
    let pin = primary_pin::path(&home.0);
    fs::remove_file(&pin).unwrap();
    let files = NodeFiles::Own(home.0.clone(), Some(NODE.into()));
    let asked = files.certificate_request().unwrap();
    let key = pending(&home.0);
    assert_ne!(key, former);
    assert_eq!(files.certified(), Ok(false), "a former primary's certificate");
    files.certificate_request().unwrap();
    assert_eq!(pending(&home.0), key, "asked again after a cut-off run");
    files.keep(&second.pairing_key(OTHER, NODE), || Ok(())).unwrap();
    let certificate = authority.node(&asked, NODE, 1, 40);
    files.install_paired(&certificate, &authority.trust(1, &[])).unwrap();
    assert_eq!(files.certified(), Ok(true));
}

#[test]
fn an_answer_of_the_former_primary_that_waited_is_not_installed() {
    let (home, first, authority) = paired("late");
    let renewed = authority.node(&request(&home.0), NODE, 2, 40);
    let package = first.package(NODE, &renewed, &authority.trust(2, &[]));
    let (at, pin) = (home.0.clone(), primary_pin::path(&home.0));
    let lock = directory(&home.0).with_extension("lock");
    let said = behind_the_lock(&lock, move || serve(&at, INSTALL_OPERATION, &package), || fs::remove_file(&pin).unwrap());
    assert!(said.unwrap_err().contains(&format!("follows no primary: add the node again on the primary with `ragon-admin node add {NODE}`")));
}

/// A node whose service has an account of its own, as an installed Mac node: the paired account's
/// home, the service's folder, and the way from the one to the other.
#[cfg(unix)]
struct Installed {
    home: Folder,
    state: Folder,
    service: ServiceNode,
}

#[cfg(unix)]
impl Installed {
    fn new(name: &str, admits: fn(u32) -> bool) -> Installed {
        let home = Folder::new(&format!("{name}-home"));
        // The temporary folder of a Mac is too long for the address of a socket.
        let state = Folder(Path::new("/tmp").join(format!("ragon-{name}-{}", std::process::id())));
        fs::create_dir_all(&state.0).unwrap();
        let id = home.0.join("node-id");
        fs::write(&id, format!("{NODE}\n")).unwrap();
        NodeKeeper::new(&state.0, &id, admits).open(&state.0.join(SOCKET_NAME)).unwrap();
        let service = ServiceNode::new(&state.0);
        Installed { home, state, service }
    }

    fn serve(&self, operation: &str, input: &str) -> Result<String, String> {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = self.service.serve(operation, &mut input.as_bytes(), &mut out, &mut err);
        if code == 0 { Ok(String::from_utf8(out).unwrap()) } else { Err(String::from_utf8(err).unwrap()) }
    }

    fn pin(&self) -> Option<primary_pin::Pin> {
        primary_pin::Pin::read(&primary_pin::path(&self.state.0)).unwrap()
    }
}

#[cfg(unix)]
#[test]
fn a_node_that_runs_as_a_service_account_answers_its_primary_and_refuses_the_others() {
    let node = Installed::new("service", administers);
    let (primary, authority, engine) = (Primary::new(), Authority::new(), Engine::new());
    let (mut doors, ports) = doors(&node.state.0, engine.port, |_, _| false);
    assert_eq!((doors.engine_port(), plain(ports.link, LOAD)), (None, None), "not paired yet");

    node.service.keep(&primary.pairing_key(PRIMARY, NODE), || Ok(())).unwrap();
    let asked = json::parse(&node.serve(READ_OPERATION, "").unwrap()).unwrap();
    let certificate = authority.node(asked.get("request").and_then(Value::as_str).unwrap(), NODE, 1, 40);
    let trust = authority.trust(1, &[]);
    assert_eq!(node.serve(INSTALL_OPERATION, &primary.package(NODE, &certificate, &trust)).unwrap(), "installed\n");

    doors.follow(doors.engine_port().is_some());
    assert!(ask(ports.link, &trust, &authority.caller(7), LOAD).starts_with("HTTP/1.1 200 "));
    assert!(plain(ports.model, &post("/v1/responses", "{}")).unwrap().contains("primary_only"));
    // The paired account holds nothing of it, and the key was never in an answer.
    let held: Vec<_> = fs::read_dir(&node.home.0).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(held, ["node-id"]);
    let answer = node.serve(READ_OPERATION, "").unwrap();
    assert!(answer.contains("BEGIN CERTIFICATE") && !answer.contains("PRIVATE KEY"), "{answer}");

    // What it refuses, it refuses in the words of a node that keeps its own files.
    let foreign = Primary::new().package(NODE, "", "");
    let said = node.serve(INSTALL_OPERATION, &foreign).unwrap_err();
    assert_eq!(said, serve(&node.state.0, INSTALL_OPERATION, &foreign).unwrap_err());
    node.serve(INSTALL_OPERATION, &primary.package(NODE, "", "")).unwrap();
    assert_eq!(doors.engine_port(), None, "detached");
}

#[cfg(unix)]
#[test]
fn installed_mac_jobs_require_the_paired_peer_and_an_active_certificate() {
    use ragon_supervisor::job_socket::{self, SocketServer};
    use ragon_supervisor::jobs::Store;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::os::unix::fs::PermissionsExt;
    let node = Installed::new("paired-jobs", administers);
    fs::set_permissions(&node.state.0, fs::Permissions::from_mode(0o755)).unwrap();
    let primary = Primary::new();
    let socket = node.state.0.join(job_socket::SOCKET_NAME);
    let store = Store::new(node.state.0.join("jobs"));
    let repo = store.repo_path("probe").unwrap();
    let mut server = SocketServer::new(store);
    server.installed_state = Some(node.state.0.clone());
    let server = Arc::new(server);
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let listener = scope.spawn(|| server.serve(&socket, &stop));
        let check = std::panic::catch_unwind(|| {
            let start = std::time::Instant::now();
            while !socket.exists() {
                assert!(start.elapsed() < std::time::Duration::from_secs(5));
                std::thread::yield_now();
            }
            let list = || job_socket::request(&socket, "list").and_then(|line|
                job_socket::parse_lines_answer(&line).map_err(std::io::Error::other));
            assert!(list().is_err());
            node.service.keep(&primary.pairing_key(PRIMARY, NODE), || Ok(())).unwrap();
            assert!(list().is_err(), "pairing is pending");
            assert_eq!(fs::metadata(&node.state.0).unwrap().permissions().mode() & 0o777, 0o755);
            node.serve(INSTALL_OPERATION, &certificate_for(&node, (&primary, PRIMARY), &Authority::new())).unwrap();
            assert!(list().unwrap().is_empty());
            let mut advertisement = Vec::new();
            let status = job_socket::relay_git(&socket, "git-receive-pack", "probe", &b"0000"[..], &mut advertisement).unwrap();
            assert_eq!(status, 0);
            assert!(!advertisement.is_empty());
            let missing = job_socket::relay_git(&socket, "git-upload-pack", "missing", std::io::empty(), std::io::sink()).unwrap();
            assert_ne!(missing, 0);
            assert!(repo.join("HEAD").is_file(), "the daemon created the bare repository");
            let binding = job_socket::binding_path(&node.state.0);
            let held = fs::read_to_string(&binding).unwrap();
            let saved = binding.with_extension("saved");
            fs::rename(&binding, &saved).unwrap();
            let refusal = list().unwrap_err().to_string();
            assert!(refusal.contains("remove the node from the primary and pair it again"), "{refusal}");
            let refusal = job_socket::relay_git(&socket, "git-upload-pack", "probe", std::io::empty(), std::io::sink()).unwrap_err();
            assert!(refusal.to_string().contains("pair it again"), "{refusal}");
            fs::rename(saved, &binding).unwrap();
            let (_, pin) = held.split_once('\n').unwrap();
            fs::write(&binding, format!("{}\n{pin}", job_socket::current_uid().wrapping_add(1))).unwrap();
            assert!(list().is_err(), "another peer cannot use the installed queue");
            fs::write(binding, held).unwrap();
            node.serve(INSTALL_OPERATION, &primary.package(NODE, "", "")).unwrap();
            assert!(list().is_err(), "detaching revokes access");
        });
        stop.store(true, Ordering::SeqCst);
        listener.join().unwrap().unwrap();
        if let Err(panic) = check { std::panic::resume_unwind(panic); }
    });
}

/// The package with which the primary installs a certificate for the key that the node holds now.
#[cfg(unix)]
fn certificate_for(node: &Installed, (primary, id): (&Primary, &str), authority: &Authority) -> String {
    let asked = json::parse(&node.serve(READ_OPERATION, "").unwrap()).unwrap();
    let certificate = authority.node(asked.get("request").and_then(Value::as_str).unwrap(), NODE, 1, 40);
    primary.package_as(id, NODE, &certificate, &authority.trust(1, &[]))
}

/// #1738: a paired node is uninstalled, and one that is not paired is installed with another account
/// and a state folder that no other account reaches. The former service's word stands for nothing.
#[cfg(unix)]
#[test]
fn a_new_service_with_a_private_state_folder_is_not_taken_for_the_former_one() {
    use ragon_supervisor::common_folder::{give, uninstalled};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let home = Folder::new("another-account");
    fs::create_dir_all(&home.0).unwrap();
    let (private, common) = (home.0.join("private"), home.0.join(".config/dreamference"));
    let (former, new) = (home.0.join("former"), private.join("new"));
    [&former, &new, &common].iter().for_each(|folder| fs::create_dir_all(folder).unwrap());
    let account = fs::metadata(&home.0).unwrap().uid();
    let mode = |mode| fs::set_permissions(&private, fs::Permissions::from_mode(mode)).unwrap();
    let from_outside = |places: &Places| {
        mode(0);
        let said = ragon_remote_node::primary_only::published(places);
        assert!(fs::metadata(&new).is_err(), "this test needs an account that is not root");
        mode(0o700);
        said
    };
    let places = |state: &Path| Places { state: state.into(), common: Some(common.clone()), program: None };
    for removed in [true, false] {
        publish(&places(&former), Some(&Ok(PRIMARY.into()))).unwrap();
        assert_eq!(from_outside(&places(&new)), Some(Ok(PRIMARY.into())), "the former service's word");
        if removed {
            uninstalled(&home.0, &former).unwrap();
            assert_eq!(from_outside(&places(&new)), Some(Ok(PRIMARY.into())), "its pairing is still there (#1744)");
        }
        give(&home.0, account + 1, |_, _| Ok(())).unwrap();
        assert!(from_outside(&places(&new)).unwrap().unwrap_err().contains("is missing"), "nobody has said it yet");
        publish(&places(&new), None).unwrap();
        assert_eq!(from_outside(&places(&new)), None, "the new node is not paired");
        uninstalled(&home.0, &new).unwrap();
        assert!(!common.join(FACT_FILE).exists(), "and leaves no word behind");
    }
}

/// Nobody calls `NodeDoors::follow` here: what a web server of another account reads is said when
/// the command answers, not at the service's next look.
#[cfg(unix)]
#[test]
fn a_pairing_is_told_to_the_other_accounts_before_the_command_answers() {
    let node = Installed::new("told-now", administers);
    let (first, second, authority) = (Primary::new(), Primary::new(), Authority::new());
    let told = || published(&node.state.0);
    let files = NodeFiles::Service(node.service.clone());
    for (primary, id) in [(&first, PRIMARY), (&second, OTHER)] {
        node.service.keep(&primary.pairing_key(id, NODE), || Ok(())).unwrap();
        assert_eq!(told(), None, "it holds no certificate yet");
        node.serve(INSTALL_OPERATION, &certificate_for(&node, (primary, id), &authority)).unwrap();
        assert_eq!(told(), Some(Ok(id.into())), "the certificate is answered for");
        // The same primary pairs again, and its key is not authorised: nothing opens.
        node.service.keep(&primary.pairing_key(id, NODE), || Err("no space".into())).unwrap_err();
        node.serve(INSTALL_OPERATION, "{}").unwrap_err();
        assert_eq!(told(), Some(Ok(id.into())));
        node.serve(INSTALL_OPERATION, &primary.package_as(id, NODE, "", "")).unwrap();
        files.leave().unwrap();
        assert_eq!(told(), None, "removed");
        assert!(node.state.0.join(FACT_FILE).exists(), "said, not left out");
    }

    // The pairing that a Windows account kept itself, handed over.
    let (earlier, _primary, _authority) = paired("told-earlier");
    assert_eq!(node.service.take_over(&earlier.0).unwrap(), "");
    assert_eq!(told(), Some(Ok(PRIMARY.into())), "taken over");
}

/// The service's state folder is below one that it alone enters. This process stands for both
/// accounts: `private` is closed while the other one reads.
#[cfg(unix)]
#[test]
fn an_account_that_cannot_reach_the_state_folder_still_learns_whom_the_node_follows() {
    use std::os::unix::fs::PermissionsExt;
    let private = Folder::new("unreached");
    let (state, common) = (private.0.join("state"), Folder::new("unreached-common"));
    fs::create_dir_all(&state).unwrap();
    let places = Places { state: state.clone(), common: Some(common.0.clone()), program: None };
    let mode = |mode| fs::set_permissions(&private.0, fs::Permissions::from_mode(mode)).unwrap();
    let from_outside = || {
        mode(0);
        let (reached, said) = (fs::metadata(&state).is_ok(), ragon_remote_node::primary_only::published(&places));
        mode(0o700);
        assert!(!reached, "this test needs an account that is not root");
        said
    };
    mode(0);
    assert!(published(&state).is_some_and(|said| said.is_err()), "without a second place it is not known either");
    mode(0o700);
    assert!(from_outside().unwrap().unwrap_err().contains("is missing"), "nothing was said: not known, so closed");

    let id = state.join("node-id");
    fs::write(&id, format!("{NODE}\n")).unwrap();
    let socket = Path::new("/tmp").join(format!("ragon-unreached-{}", std::process::id()));
    fs::create_dir_all(&socket).unwrap();
    let installed = std::time::Instant::now();
    NodeKeeper::new(&state, &id, administers).told_in(places.clone()).open(&socket.join(SOCKET_NAME)).unwrap();
    let node = Installed { home: Folder::new("unreached-home"), state: Folder(state.clone()), service: ServiceNode::new(&socket) };
    let (quiet, _ports) = doors(&state, 1, |_, _| false);
    drop(quiet.told_in(places.clone()));
    assert_eq!(from_outside(), None, "not paired, and said so");

    let (primary, authority) = (Primary::new(), Authority::new());
    node.service.keep(&primary.pairing_key(PRIMARY, NODE), || Ok(())).unwrap();
    let package = certificate_for(&node, (&primary, PRIMARY), &authority);
    // The one place that such an account reaches cannot be written: no pairing.
    let fact = common.0.join(FACT_FILE);
    fs::remove_file(&fact).unwrap();
    fs::create_dir_all(fact.join("in the way")).unwrap();
    assert!(node.serve(INSTALL_OPERATION, &package).unwrap_err().contains(fact.to_str().unwrap()));
    assert!(!certified(&state));
    fs::remove_dir_all(&fact).unwrap();
    node.serve(INSTALL_OPERATION, &package).unwrap();
    assert!(installed.elapsed() > LOOKUP, "a web server may have looked just before the installation");
    assert_eq!(from_outside(), Some(Ok(PRIMARY.into())), "paired");

    // An account that reaches the state folder goes by it alone.
    fs::write(&fact, "x").unwrap();
    assert_eq!(ragon_remote_node::primary_only::published(&places), Some(Ok(PRIMARY.into())));
    assert!(from_outside().unwrap().unwrap_err().contains("is damaged"));
    fs::remove_dir_all(&socket).unwrap();
}

/// The other accounts cannot be told: then the node is not paired either.
#[cfg(unix)]
#[test]
fn a_pairing_that_cannot_be_told_is_refused() {
    let node = Installed::new("told-not", administers);
    let (primary, authority, fact) = (Primary::new(), Authority::new(), node.state.0.join(FACT_FILE));
    node.service.keep(&primary.pairing_key(PRIMARY, NODE), || Ok(())).unwrap();
    let package = certificate_for(&node, (&primary, PRIMARY), &authority);
    let _ = fs::remove_file(&fact);
    fs::create_dir_all(fact.join("in the way")).unwrap(); // stops root too
    let refused = node.serve(INSTALL_OPERATION, &package).unwrap_err();
    assert!(refused.contains(FACT_FILE), "{refused}");
    assert!(!certified(&node.state.0));
    fs::remove_dir_all(&fact).unwrap();
    assert_eq!(node.serve(INSTALL_OPERATION, &package).unwrap(), "installed\n", "the primary asks again");
    assert_eq!(published(&node.state.0), Some(Ok(PRIMARY.into())));
}

/// A paired node starts and cannot replace the file, which says "not paired" from before.
#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_replaced_never_says_that_a_paired_node_is_open() {
    use std::os::unix::fs::PermissionsExt;
    let (home, _primary, _authority) = paired("told-stale");
    let state = Folder::new("told-stale-state");
    publish(&Places::only(&state.0), None).unwrap();
    let mode = |mode| fs::set_permissions(&state.0, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o555);
    assert!(fs::write(state.0.join("probe"), "").is_err(), "this test needs an account that is not root");
    let (quiet, _ports) = doors(&home.0, 1, |_, _| false);
    let mut doors = quiet.told_in(Places::only(&state.0));
    assert!(matches!(published(&state.0), Some(Err(_))), "{:?}", published(&state.0));
    mode(0o755);
    doors.follow(true);
    assert_eq!(published(&state.0), Some(Ok(PRIMARY.into())), "the next look names it");
}

#[cfg(unix)]
#[test]
fn only_an_account_that_administers_the_machine_pairs_it() {
    let node = Installed::new("service-stranger", |_| false);
    let key = Primary::new().pairing_key(PRIMARY, NODE);
    let granted = std::cell::Cell::new(false);
    let grant = || {
        granted.set(true);
        Ok(())
    };
    assert!(node.service.keep(&key, grant).unwrap_err().contains("does not administer"));
    assert!(!granted.get() && node.pin().is_none());
    assert!(node.serve(READ_OPERATION, "").unwrap_err().contains("does not administer"));
    // A request larger than the socket holds is refused as well, and does not hang.
    assert!(node.serve(INSTALL_OPERATION, &"x".repeat(1 << 20)).unwrap_err().contains("does not administer"));
    assert!(!directory(&node.state.0).exists());

    assert!(administers(0) && administers(ragon_supervisor::job_socket::current_uid()));
    assert!(!administers(4_000_000), "an account that does not exist");
}

#[cfg(unix)]
#[test]
fn a_pin_is_taken_back_when_the_key_was_not_authorised() {
    let node = Installed::new("service-grant", administers);
    let key = Primary::new().pairing_key(PRIMARY, NODE);
    let fails = || Err("no space".to_string());
    // A laptop that only runs jobs here asks the service nothing.
    node.service.keep("ssh-ed25519 AAAA somebody", || Ok(())).unwrap();
    assert_eq!(node.service.keep(&key, fails).unwrap_err(), "no space");
    assert!(node.pin().is_none());
    node.service.keep(&key, || Ok(())).unwrap();
    let held = node.pin();
    assert!(held.is_some());
    assert_eq!(node.service.keep(&key, fails).unwrap_err(), "no space");
    assert_eq!(node.pin(), held, "it was pinned before");
    assert!(node.service.keep(&Primary::new().pairing_key(OTHER, NODE), || Ok(())).unwrap_err().contains(PRIMARY));
}

#[cfg(unix)]
#[test]
fn the_pin_goes_with_the_primary_that_removes_the_node_and_with_nobody_else() {
    let (own, node) = (Folder::new("leave-own"), Installed::new("service-leave", administers));
    let kept = [(NodeFiles::Own(own.0.clone(), Some(NODE.into())), &own.0), (NodeFiles::Service(node.service.clone()), &node.state.0)];
    for (files, folder) in kept {
        let (first, second, pin) = (Primary::new(), Primary::new(), primary_pin::path(folder));
        let withdraw = || files.serve(INSTALL_OPERATION, &mut first.package(NODE, "", "").as_bytes(), &mut Vec::new(), &mut Vec::new());
        files.keep(&first.pairing_key(PRIMARY, NODE), || Ok(())).unwrap();
        // A laptop's key is removed: nobody who may have signed for the primary did.
        assert_ne!(files.serve(INSTALL_OPERATION, &mut second.package(NODE, "", "").as_bytes(), &mut Vec::new(), &mut Vec::new()), 0);
        files.leave().unwrap();
        assert!(pin.exists());
        // The removal was cut off, and the primary paired the node again.
        assert_eq!(withdraw(), 0);
        files.keep(&first.pairing_key(PRIMARY, NODE), || Ok(())).unwrap();
        files.leave().unwrap();
        assert!(pin.exists());

        assert_eq!(withdraw(), 0);
        assert!(pin.exists(), "the primary may ask again until its key is gone");
        files.leave().unwrap();
        files.leave().unwrap();
        assert_eq!(files.follows(), Ok(None));
        files.keep(&second.pairing_key(OTHER, NODE), || Ok(())).unwrap();
        files.leave().unwrap();
        assert_eq!(files.follows(), Ok(Some(OTHER.into())));
    }
}

/// What the account whose home is `home` still keeps of a pairing.
#[cfg(unix)]
fn left_behind(home: &Path) -> Vec<&'static str> {
    let folder = directory(home);
    let files = [("pin", primary_pin::path(home)), ("node.pem", folder.join("node.pem")), ("node.key", folder.join("node.key"))];
    files.into_iter().filter(|(_, path)| path.exists()).map(|(name, _)| name).collect()
}

#[cfg(unix)]
#[test]
fn a_pairing_that_the_account_kept_moves_to_the_service_once() {
    let node = Installed::new("service-take", administers);
    let (earlier, primary, _authority) = paired("take-home");
    request(&earlier.0); // A renewal was asked for.
    let (doors, _ports) = doors(&node.state.0, 1, |_, _| false);
    let held = files(&earlier.0).into_iter().filter(|(name, _)| name != "node.key").collect::<Vec<_>>();
    assert_eq!(node.service.take_over(&earlier.0), Ok(String::new()));
    assert_eq!(node.pin().unwrap().primary, PRIMARY);
    assert_eq!(files(&node.state.0), held, "the key and the certificate, as they were");
    assert_eq!(doors.engine_port(), Some(1), "the network is closed without a new pairing");
    assert_eq!(left_behind(&earlier.0), Vec::<&str>::new());

    // The primary removes the node: the earlier pairing does not come back.
    node.serve(INSTALL_OPERATION, &primary.package(NODE, "", "")).unwrap();
    NodeFiles::Service(node.service.clone()).leave().unwrap();
    assert_eq!(node.service.take_over(&earlier.0), Ok(String::new()));
    assert!(node.pin().is_none());
}

#[cfg(unix)]
#[test]
fn an_earlier_pairing_never_replaces_the_services_pin() {
    let node = Installed::new("service-held", administers);
    let (earlier, _primary, _authority) = paired("held-home");
    node.service.keep(&Primary::new().pairing_key(OTHER, NODE), || Ok(())).unwrap();
    let pin = node.pin();
    assert_eq!(node.service.take_over(&earlier.0), Ok(String::new()));
    assert_eq!(node.pin(), pin);
    assert!(!directory(&node.state.0).join("node.pem").exists());
    assert_eq!(left_behind(&earlier.0), Vec::<&str>::new(), "nobody reads it, and it may not come back");
}

#[cfg(unix)]
#[test]
fn an_earlier_pairing_meets_neither_a_damaged_pin_nor_a_former_certificate() {
    let node = Installed::new("service-former", administers);
    let (earlier, primary, _authority) = paired("former-home");
    let pin = primary_pin::path(&node.state.0);
    node.service.keep(&primary.pairing_key(PRIMARY, NODE), || Ok(())).unwrap();
    fs::write(&pin, "not a pin").unwrap();
    assert!(node.service.take_over(&earlier.0).unwrap_err().contains(pin.to_str().unwrap()));
    assert_eq!(left_behind(&earlier.0), ["pin", "node.pem"]);

    // The service has a former primary's certificate, and the account none.
    fs::remove_file(&pin).unwrap();
    let folder = directory(&node.state.0);
    fs::create_dir_all(&folder).unwrap();
    fs::rename(directory(&earlier.0).join("node.pem"), folder.join("node.pem")).unwrap();
    assert_eq!(node.service.take_over(&earlier.0), Ok(String::new()));
    assert_eq!(node.pin().unwrap().primary, PRIMARY);
    assert!(!folder.join("node.pem").exists());
}

#[cfg(unix)]
#[test]
fn an_earlier_pairing_that_the_service_does_not_take_stays() {
    // A service that is not running, and an account that may not ask.
    let off = Folder::new("take-off");
    let stranger = Installed::new("service-take-no", |_| false);
    for service in [ServiceNode::new(&off.0), stranger.service.clone()] {
        let (earlier, _primary, _authority) = paired("take-stays");
        assert!(service.take_over(&earlier.0).is_err());
        assert_eq!(left_behind(&earlier.0), ["pin", "node.pem"]);
    }
    let node = Installed::new("service-take-some", administers);
    // A pin from before the id was kept: the node is added again.
    let (nameless, _primary, _authority) = paired("take-nameless");
    let pin = primary_pin::path(&nameless.0);
    fs::write(&pin, primary_pin::Pin::read(&pin).unwrap().unwrap().pem).unwrap();
    assert_eq!(node.service.take_over(&nameless.0), Ok(String::new()));
    assert!(node.pin().is_none() && pin.exists());
    // No key of a primary.
    fs::write(&pin, format!("Primary-Node: {PRIMARY}\nnot a key\n")).unwrap();
    assert!(node.service.take_over(&nameless.0).unwrap_err().contains("not the pin"));
    assert!(node.pin().is_none() && pin.exists());
    // A certificate that ended meanwhile: the pin is enough for the primary to send another.
    let (ended, _primary, authority) = paired("take-ended");
    let own = directory(&ended.0).join("node.pem");
    let key = fs::read_to_string(&own).unwrap();
    let key = &key[..key.find("-----BEGIN CERTIFICATE").unwrap()];
    let old = authority.node(&request(&ended.0), NODE, 2, -1);
    fs::write(&own, format!("{key}{old}")).unwrap();
    assert!(node.service.take_over(&ended.0).unwrap().contains("expired"));
    assert_eq!(node.pin().unwrap().primary, PRIMARY);
    assert!(!directory(&node.state.0).join("node.pem").exists() && !directory(&node.state.0).join("node.key").exists());
}

#[cfg(unix)]
#[test]
fn without_its_service_a_node_is_not_paired_at_all() {
    let state = Folder::new("service-off");
    let service = ServiceNode::new(&state.0);
    let key = Primary::new().pairing_key(PRIMARY, NODE);
    let said = service.keep(&key, || panic!("the key counts only with its pin")).unwrap_err();
    assert!(said.contains("ragon server start"), "{said}");
    let mut err = Vec::new();
    assert_eq!(service.serve(READ_OPERATION, &mut "".as_bytes(), &mut Vec::new(), &mut err), 1);
    assert!(String::from_utf8(err).unwrap().contains("does not answer"));
    assert_eq!(fs::read_dir(&state.0).unwrap().count(), 0);
}

/// The engine of [`a_node_that_is_paired_while_it_serves`], in a process of its own: this program
/// again, with the supervisor's `--host` and `--port`.
#[test]
#[ignore = "the engine another test starts"]
fn the_engine_process() {
    let args: Vec<String> = std::env::args().collect();
    let value = |flag: &str| args.get(args.iter().position(|arg| arg == flag)? + 1).cloned();
    let (Some(host), Some(port)) = (value("--host"), value("--port")) else { return };
    let _engine = Engine::at(TcpListener::bind((host.as_str(), port.parse().unwrap())).unwrap());
    loop {
        std::thread::park();
    }
}

struct Service(NodeDoors);

impl ragon_supervisor::cli::NodeHooks for Service {
    fn engine_port(&mut self) -> Option<u16> {
        self.0.engine_port()
    }
    fn follow_ports(&mut self, moved: bool) {
        self.0.follow(moved);
    }
}

/// The whole way, as the node's service goes it: the engine serves the network, the node is paired,
/// the engine starts again on loopback, and both ports open beside it.
#[test]
fn a_node_that_is_paired_while_it_serves() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (home, primary, authority) = (Folder::new("service"), Primary::new(), Authority::new());
    let ports = Ports { address: IpAddr::from([0, 0, 0, 0]), model: free_port(), link: free_port(), engine: free_port(), own: |_, _| false, silence: SILENCE };
    let mut opts = ragon_supervisor::cli::parse(&["run".to_string(), "--port".into(), ports.model.to_string(), "--".into(), "x".into()]).unwrap();
    opts.state_dir = home.0.join("state");
    opts.jobs_dir = None;
    let program = std::env::current_exe().unwrap().display().to_string();
    let port = ports.model.to_string();
    let words = [program.as_str(), "the_engine_process", "--exact", "--ignored", "--nocapture", "--", "--host", "0.0.0.0", "--port", port.as_str()];
    opts.engine = words.map(String::from).to_vec();
    let identity = Identity { node_id: Some(NODE.into()), version: "1".into(), build: None };
    let (say, said) = std::sync::mpsc::channel::<String>();
    let say = Box::new(move |line: &str| say.send(line.to_string()).unwrap());
    let mut service = Service(NodeDoors::new(&home.0, ports, identity, say));
    static STOP: AtomicBool = AtomicBool::new(false);
    let running = std::thread::spawn(move || ragon_supervisor::cli::supervise_with(&opts, &STOP, &mut service));

    const MODELS: &str = "GET /v1/models HTTP/1.1\r\nConnection: close\r\n\r\n";
    let until = |what: &str, done: &dyn Fn() -> bool| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(40);
        while !done() {
            assert!(std::time::Instant::now() < end, "{what}");
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    };
    let says = |port: u16, text: &str| plain(port, MODELS).is_some_and(|answer| answer.contains(text));
    until("open to the network at first", &|| says(ports.model, "org/m"));
    assert_eq!((plain(ports.link, MODELS), plain(ports.engine, MODELS)), (None, None));

    keep(&primary_pin::path(&home.0), &primary.pairing_key(PRIMARY, NODE)).unwrap();
    let certificate = authority.node(&request(&home.0), NODE, 1, 40);
    let trust = authority.trust(1, &[]);
    serve(&home.0, INSTALL_OPERATION, &primary.package(NODE, &certificate, &trust)).unwrap();
    until("closed to other machines", &|| says(ports.model, "primary_only"));
    until("the engine on loopback", &|| says(ports.engine, "org/m"));
    let own = authority.caller(7);
    let answer = ask(ports.link, &trust, &own, &post("/v1/responses", r#"{"model": "x"}"#));
    assert!(answer.ends_with(r#"{"model": "org/m"}"#), "{answer}");
    if TcpListener::bind((HERE6, 0)).is_ok() {
        // The primary may know this machine by an IPv6 address, and so may the others.
        let mut report = String::new();
        link_to(HERE6, ports.link, &trust, &own, LOAD).read_to_string(&mut report).unwrap();
        assert!(report.starts_with("HTTP/1.1 200 "), "{report}");
        assert!(plain_to(HERE6, ports.model, MODELS).unwrap().contains("primary_only"));
    }

    serve(&home.0, INSTALL_OPERATION, &primary.package(NODE, "", "")).unwrap();
    until("open to the network again", &|| says(ports.model, "org/m") && plain(ports.engine, MODELS).is_none());
    // R58: a notice for each change, once, that names where the others go.
    let said: Vec<String> = said.try_iter().filter(|line| line.contains("model port")).collect();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].contains("serves only this machine and the primary; other machines use node-"), "{said:?}");
    assert!(said[1].contains("serves the network again"), "{said:?}");
    assert_eq!((plain(ports.link, MODELS), plain_to(HERE6, ports.link, MODELS)), (None, None));
    STOP.store(true, Ordering::SeqCst);
    assert_eq!(running.join().unwrap(), 0);
}
