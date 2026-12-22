//! The TLS front and the client transport (row PW4 follow-up, spec §13 and PW-13's profile). A
//! stand-in certificate authority (rcgen) issues the service's certificate; nothing leaves loopback
//! and no real certificate is involved. What must hold: a trusted certificate works end to end; an
//! untrusted authority, a wrong host name, a plain client on the TLS port and a TLS client on a
//! plain port all fail with the zone untouched; a bad certificate or key file stops the start; plain
//! HTTP is never offered off loopback.

use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use ragon_names::client::{NodeNames, TlsTransport};
use ragon_names::dns::MemoryZone;
use ragon_names::service::{Config, Service};
use ragon_names::store::Store;
use ragon_names::{http, tls};
use rustls::RootCertStore;
use rustls::pki_types::CertificateDer;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

fn tmp(label: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let p = std::env::temp_dir().join(format!("ragon-names-tls-{label}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir_all(&p).unwrap();
    p
}

struct Pki {
    ca_der: CertificateDer<'static>,
    cert_pem: String,
    key_pem: String,
}

/// A fresh stand-in authority and a leaf for `names`, signed by it.
fn pki(names: &[&str]) -> Pki {
    let ca_key = KeyPair::generate().unwrap();
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let issuer = Issuer::new(ca_params, ca_key);
    let leaf_key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(names.iter().map(|n| n.to_string()).collect::<Vec<_>>()).unwrap().signed_by(&leaf_key, &issuer).unwrap();
    Pki { ca_der: ca.der().clone(), cert_pem: leaf.pem(), key_pem: leaf_key.serialize_pem() }
}

fn roots(p: &Pki) -> RootCertStore {
    let mut r = RootCertStore::empty();
    r.add(p.ca_der.clone()).unwrap();
    r
}

fn files(p: &Pki) -> (PathBuf, PathBuf) {
    let d = tmp("pem");
    std::fs::write(d.join("cert.pem"), &p.cert_pem).unwrap();
    std::fs::write(d.join("key.pem"), &p.key_pem).unwrap();
    (d.join("cert.pem"), d.join("key.pem"))
}

fn service() -> (Arc<Mutex<Service<MemoryZone>>>, MemoryZone) {
    let z = MemoryZone::new();
    (Arc::new(Mutex::new(Service::new(Config::new("names.test"), Store::in_memory(), z.clone()))), z)
}

/// A TLS front on loopback for the service; returns its port.
fn tls_front(p: &Pki) -> (u16, MemoryZone) {
    let (cert, key) = files(p);
    let cfg = tls::server_config(&cert, &key).unwrap();
    let (svc, zone) = service();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || http::serve_tls(l, cfg, svc));
    (port, zone)
}

fn claim_over(base: String, cfg: Arc<rustls::ClientConfig>) -> Result<String, String> {
    let dir = tmp("node");
    let t = TlsTransport { base, config: cfg };
    NodeNames { dir, transport: &t, airgapped_on: false }.claim("alice", "198.51.100.7", http::now_secs())
}

#[test]
fn a_trusted_certificate_carries_a_claim_end_to_end() {
    let p = pki(&["localhost"]);
    let (port, zone) = tls_front(&p);
    let cfg = tls::client_config(Some(roots(&p))).unwrap();
    let out = claim_over(format!("https://localhost:{port}"), cfg).expect("claim over TLS");
    assert!(out.contains("Claimed alice.names.test"), "{out}");
    assert_eq!(zone.lookup("alice").map(|(a, _)| a.to_string()), Some("198.51.100.7".to_string()));
}

#[test]
fn an_untrusted_authority_is_refused_and_the_zone_is_untouched() {
    let served = pki(&["localhost"]);
    let other = pki(&["localhost"]);
    let (port, zone) = tls_front(&served);
    let cfg = tls::client_config(Some(roots(&other))).unwrap();
    let err = claim_over(format!("https://localhost:{port}"), cfg).unwrap_err();
    assert!(!err.contains("Claimed"), "{err}");
    assert!(zone.lookup("alice").is_none());
}

#[test]
fn a_certificate_for_another_host_name_is_refused() {
    let p = pki(&["names.example"]);
    let (port, zone) = tls_front(&p);
    let cfg = tls::client_config(Some(roots(&p))).unwrap();
    // The authority is trusted, but the address names 127.0.0.1, which the certificate does not cover.
    assert!(claim_over(format!("https://127.0.0.1:{port}"), cfg).is_err());
    assert!(zone.lookup("alice").is_none());
}

#[test]
fn a_plain_client_on_the_tls_port_gets_nothing_and_changes_nothing() {
    let p = pki(&["localhost"]);
    let (port, zone) = tls_front(&p);
    let r = http::post(&format!("http://127.0.0.1:{port}"), "/v1/claim", "{}");
    assert!(r.is_err(), "{r:?}");
    assert!(zone.lookup("alice").is_none());
}

#[test]
fn a_tls_client_on_a_plain_port_fails() {
    let (svc, _) = service();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || http::serve(l, svc));
    let p = pki(&["localhost"]);
    let cfg = tls::client_config(Some(roots(&p))).unwrap();
    assert!(http::post_with(&format!("https://localhost:{port}"), "/v1/health", "{}", Some(&cfg)).is_err());
}

#[test]
fn an_https_service_address_is_not_silently_downgraded() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let first = std::thread::spawn(move || {
        let mut byte = [0u8; 1];
        std::io::Read::read_exact(&mut l.accept().unwrap().0, &mut byte).unwrap();
        byte[0]
    });
    let cfg = tls::client_config(Some(roots(&pki(&["localhost"])))).unwrap();
    assert!(http::post_with(&format!("https://localhost:{port}"), "/v1/claim", "{}", Some(&cfg)).is_err());
    assert_eq!(first.join().unwrap(), 0x16, "the client must open with a TLS handshake record");
}

#[test]
fn https_without_a_tls_configuration_is_an_error_not_a_downgrade() {
    assert!(http::post_with("https://localhost:1", "/v1/claim", "{}", None).is_err());
}

#[test]
fn an_empty_root_store_is_refused() {
    assert!(tls::client_config(Some(RootCertStore::empty())).is_err());
}

#[test]
fn plain_http_is_only_for_loopback_and_refused_before_connecting() {
    for base in ["http://192.0.2.1:9", "http://names.example", "http://[2001:db8::1]:80", "ftp://127.0.0.1", "127.0.0.1:80", "https://a@b.example", "https://names.example/x", "https://names.example:99999"] {
        let e = http::post(base, "/v1/claim", "{}").unwrap_err();
        assert!(!e.contains("cannot reach"), "{base}: {e}");
    }
}

#[test]
fn a_plain_listener_off_loopback_is_not_served() {
    let (svc, _) = service();
    let l = TcpListener::bind("0.0.0.0:0").unwrap();
    // `serve` returns at once instead of accepting.
    let h = std::thread::spawn(move || http::serve(l, svc));
    h.join().unwrap();
}

#[test]
fn bad_certificate_or_key_files_stop_the_start() {
    let p = pki(&["localhost"]);
    let other = pki(&["localhost"]);
    let (cert, key) = files(&p);
    let (_, other_key) = files(&other);
    let d = tmp("bad");
    let empty = d.join("empty.pem");
    let junk = d.join("junk.pem");
    std::fs::write(&empty, "").unwrap();
    std::fs::write(&junk, "-----BEGIN CERTIFICATE-----\nnot base64 !!\n-----END CERTIFICATE-----\n").unwrap();
    assert!(tls::server_config(&cert, &key).is_ok());
    assert!(tls::server_config(&d.join("missing.pem"), &key).is_err());
    assert!(tls::server_config(&cert, &d.join("missing.pem")).is_err());
    assert!(tls::server_config(&empty, &key).is_err());
    assert!(tls::server_config(&junk, &key).is_err());
    assert!(tls::server_config(&cert, &empty).is_err());
    assert!(tls::server_config(&cert, &other_key).is_err(), "a key that is not the certificate's");
}

fn run_service(args: &[&str]) -> (i32, String) {
    let data = tmp("svc");
    let out = Command::new(env!("CARGO_BIN_EXE_ragon-names-service"))
        .args(["--zone", "names.test", "--data"])
        .arg(&data)
        .args(args)
        .output()
        .unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stderr).into_owned())
}

#[test]
fn the_service_binary_never_falls_back_to_plain_http() {
    let p = pki(&["localhost"]);
    let (cert, key) = files(&p);
    let c = cert.to_str().unwrap();
    let k = key.to_str().unwrap();
    let (code, err) = run_service(&["--listen", "0.0.0.0:0"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("not offered unencrypted"), "{err}");
    assert_eq!(run_service(&["--listen", "127.0.0.1:0", "--tls-cert", c]).0, 2, "one flag alone");
    assert_eq!(run_service(&["--listen", "127.0.0.1:0", "--tls-key", k]).0, 2, "one flag alone");
    let (code, err) = run_service(&["--listen", "127.0.0.1:0", "--tls-cert", "/nonexistent/cert.pem", "--tls-key", k]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("TLS:"), "{err}");
}

// ---- cross-family review round: dangling flags, notice order ----

fn argv(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_dangling_flag_is_an_error_never_an_absent_flag() {
    use ragon_names::args::parse;
    let base = ["--zone", "z.test", "--data", "/d"];
    for flag in ["--tls-cert", "--tls-key", "--listen", "--zone", "--data"] {
        let mut a = argv(&base);
        a.push(flag.into());
        let (msg, code) = parse(a).unwrap_err();
        assert_eq!(code, 2);
        assert!(msg.contains(flag) && msg.contains("needs a value"), "{msg}");
    }
    // A recognized flag where an operand belongs is a missing operand (adjacent flags).
    for (flag, next) in [("--tls-cert", "--tls-key"), ("--tls-key", "--tls-cert"), ("--data", "--tls-cert"), ("--zone", "--data"), ("--listen", "--zone")] {
        let a = argv(&["--zone", "z.test", "--data", "/d", flag, next, "x.pem"]);
        let (msg, code) = parse(a).unwrap_err();
        assert_eq!(code, 2);
        assert!(msg.contains(flag) && msg.contains("needs a value"), "{msg}");
    }
    let (msg, _) = parse(argv(&["--zone", "--tls-key", "--data", "/d", "--tls-cert", "c.pem"])).unwrap_err();
    assert!(msg.contains("--zone") && msg.contains("needs a value"), "{msg}");
    // Cert present, key dangling (and the reverse): still refused, not plaintext.
    for pair in [["--tls-cert", "c.pem", "--tls-key"], ["--tls-key", "k.pem", "--tls-cert"]] {
        let mut a = argv(&base);
        a.extend(argv(&pair));
        assert!(parse(a).is_err());
    }
    // One TLS flag with its value still needs the other.
    let mut a = argv(&base);
    a.extend(argv(&["--tls-cert", "c.pem"]));
    assert!(parse(a).unwrap_err().0.contains("go together"));
    // The well-formed lines parse.
    let mut a = argv(&base);
    a.extend(argv(&["--tls-cert", "c.pem", "--tls-key", "k.pem"]));
    assert_eq!(parse(a).unwrap().tls, Some(("c.pem".into(), "k.pem".into())));
    assert!(parse(argv(&base)).unwrap().tls.is_none());
}

#[test]
fn the_service_binary_answers_over_tls_on_a_wildcard_address_and_never_in_plain() {
    let p = pki(&["localhost"]);
    let (cert, key) = files(&p);
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut child = Command::new(env!("CARGO_BIN_EXE_ragon-names-service"))
        .args(["--zone", "names.test", "--listen", &format!("0.0.0.0:{port}"), "--data"])
        .arg(tmp("bin"))
        .arg("--tls-cert")
        .arg(&cert)
        .arg("--tls-key")
        .arg(&key)
        .spawn()
        .unwrap();
    let cfg = tls::client_config(Some(roots(&p))).unwrap();
    let mut answer = Err("never asked".to_string());
    for _ in 0..100 {
        answer = http::post_with(&format!("https://localhost:{port}"), "/v1/claim", "{}", Some(&cfg));
        if answer.is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let plain = http::post(&format!("http://127.0.0.1:{port}"), "/v1/claim", "{}");
    let _ = child.kill();
    let _ = child.wait();
    let (status, body) = answer.expect("the service never answered over TLS");
    assert!(status == 400 && body.starts_with('{'), "{status} {body}");
    assert!(plain.is_err(), "{plain:?}");
}
