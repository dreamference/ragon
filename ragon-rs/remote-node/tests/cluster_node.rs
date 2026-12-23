//! A node without Python and its cluster certificates, on the platform the test runs on: what the
//! pairing leaves, what a renewal changes, what is refused, and whom the port accepts.
//!
//! The authority here is rcgen's. The same rules are tested against the real one (the root
//! helper's, with `openssl`) and the real primary by tests/test_cluster_certificates.py.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use aws_lc_rs::encoding::{AsDer, PublicKeyX509Der};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeyPair as RsaKey, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};
use ragon_remote_node::cluster_certificate::{ClusterNode, INSTALL_OPERATION, READ_OPERATION, directory, node_name, sent_digest};
use ragon_remote_node::cluster_port::NodePort;
use ragon_remote_node::primary_pin;
use ragon_supervisor::json::{self, Value};
use rcgen::{
    BasicConstraints, CertificateParams, CertificateRevocationListParams, CertificateSigningRequestParams, CertifiedIssuer, DnType,
    ExtendedKeyUsagePurpose, IsCa, KeyIdMethod, KeyPair, KeyUsagePurpose, RevokedCertParams, SerialNumber,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, ServerConnection};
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
        let end = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() + 60;
        let digest = sent_digest(certificate, trust).unwrap();
        let claims = format!(
            r#"{{"iss":"ragon-primary","purpose":"ragon-cluster-certificate-v1","primary":"{PRIMARY}","node":"{node_id}","digest":"{digest}","exp":{end}}}"#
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
    assert!(keep(&primary.pairing_key(OTHER, NODE)).unwrap_err().contains(PRIMARY));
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

/// What a caller with these certificates reads from the node's port, and why the port refused it.
fn call(port: &NodePort, trust: &str, own: Option<&str>) -> (String, Result<(), String>) {
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from_pem_slice(trust.as_bytes()).unwrap()).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider).with_protocol_versions(&[&rustls::version::TLS13]).unwrap().with_root_certificates(roots);
    let config = match own {
        None => config.with_no_client_auth(),
        Some(own) => {
            let chain = vec![CertificateDer::from_pem_slice(own.as_bytes()).unwrap()];
            config.with_client_auth_cert(chain, PrivateKeyDer::from_pem_slice(own.as_bytes()).unwrap()).unwrap()
        }
    };
    let name = ServerName::try_from(node_name(NODE).unwrap()).unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let caller = std::thread::spawn(move || {
        let mut read = String::new();
        let mut link = ClientConnection::new(Arc::new(config), name).unwrap();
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
