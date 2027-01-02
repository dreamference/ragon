//! The TLS front and the client transport (row PW4 follow-up, spec §13 and PW-13's profile). A
//! stand-in certificate authority (rcgen) issues the service's certificate; nothing leaves loopback
//! and no real certificate is involved. What must hold: a trusted certificate works end to end; an
//! untrusted authority, a wrong host name, a plain client on the TLS port and a TLS client on a
//! plain port all fail with the zone untouched; a bad certificate or key file stops the start; plain
//! HTTP is never offered off loopback.

#[path = "fixtures/public_targets.rs"]
mod public_targets;
use public_targets::TARGETS;
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use ragon_names::client::{HttpTransport, NodeNames, TlsTransport};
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
    NodeNames { dir, transport: &t, airgapped_on: false }.claim("alice", TARGETS[0], http::now_secs())
}

#[test]
fn a_trusted_certificate_carries_a_claim_end_to_end() {
    let p = pki(&["localhost"]);
    let (port, zone) = tls_front(&p);
    let cfg = tls::client_config(Some(roots(&p))).unwrap();
    let out = claim_over(format!("https://localhost:{port}"), cfg).expect("claim over TLS");
    assert!(out.contains("Claimed alice.names.test"), "{out}");
    assert_eq!(zone.lookup("alice").map(|(a, _)| a.to_string()), Some(TARGETS[0].to_string()));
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

// ---- the node's `ragon-name` binary ----

fn run_name(args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_ragon-name")).args(args).env_remove("RAGON_NAME_SERVICE").output().unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stderr).into_owned())
}

#[test]
fn standalone_name_uses_platform_home_and_refuses_extra_words() {
    let dir = tmp("profile");
    let invoke = |words: &[&str]| Command::new(env!("CARGO_BIN_EXE_ragon-name"))
        .args(["--airgapped", "off", "--service", "https://names.example"])
        .args(words).env_remove("HOME").env_remove("USERPROFILE")
        .env(if cfg!(windows) { "USERPROFILE" } else { "HOME" }, &dir).output().unwrap();
    let result = invoke(&["release"]);
    assert!(String::from_utf8_lossy(&result.stderr).contains("holds no name"));
    for words in [vec!["release", "extra"], vec!["update", "--address", "unused", "extra"], vec!["claim", "alpha", "--address", "unused", "extra"]] {
        let result = invoke(&words);
        assert!(String::from_utf8_lossy(&result.stderr).contains("usage:"), "{words:?}");
    }
}

#[test]
fn the_air_gap_refusal_comes_before_any_socket_is_opened() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.set_nonblocking(true).unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let t = HttpTransport { base: base.clone() };
    let node = NodeNames { dir: tmp("ag"), transport: &t, airgapped_on: true };
    let e = node.claim("alice", TARGETS[0], http::now_secs()).unwrap_err();
    assert_eq!(e, ragon_names::client::AIRGAPPED_REFUSAL);
    // The binary: "on", an unknown level and no level at all all count as on.
    let state = tmp("agbin");
    for level in [&["--airgapped", "on"][..], &["--airgapped", "maybe"], &[]] {
        let mut a = vec!["--service", base.as_str(), "--state", state.to_str().unwrap()];
        a.extend_from_slice(level);
        a.extend(["claim", "alice", "--address", TARGETS[0]]);
        let (code, err) = run_name(&a);
        assert_eq!(code, 1);
        assert!(err.contains("/airgapped is on"), "{err}");
    }
    assert!(matches!(l.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock), "a socket was opened");
    assert!(!state.join("name-key").exists(), "no key is made while air-gapped");
}

#[test]
fn the_name_binary_has_no_default_service_address() {
    let state = tmp("nosvc");
    let s = state.to_str().unwrap();
    let (code, err) = run_name(&["--airgapped", "off", "--state", s, "claim", "alice", "--address", TARGETS[0]]);
    assert_eq!(code, 1);
    assert!(err.contains("no name service address"), "{err}");
    assert!(err.contains("--service https://<host>") && err.contains("RAGON_NAME_SERVICE"), "{err}");

    // Whitespace-only RAGON_NAME_SERVICE or an empty/whitespace --service (even with RAGON_NAME_SERVICE set)
    // is treated as unset and explains how to set the service before opening any socket.
    for (env_val, extra) in [("   ", &[][..]), ("https://names.example", &["--service", ""]), ("https://names.example", &["--service", "  "])] {
        let mut a = vec!["--airgapped", "off", "--state", s];
        a.extend_from_slice(extra);
        a.extend(["claim", "alice", "--address", TARGETS[0]]);
        let out = Command::new(env!("CARGO_BIN_EXE_ragon-name"))
            .args(&a)
            .env("RAGON_NAME_SERVICE", env_val)
            .output()
            .unwrap();
        let got = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{got}");
        assert!(got.contains("no name service address"), "env={env_val:?} extra={extra:?}: {got}");
        assert!(got.contains("--service https://<host>") && got.contains("RAGON_NAME_SERVICE"), "{got}");
    }
    assert!(!state.join("name-key").exists(), "no key is made without a service address");
}

#[test]
fn the_binary_takes_its_flags_in_the_order_ragon_admin_sends_them() {
    // `ragon-admin web public name` runs: ragon-name --airgapped off <verb> ... --service URL.
    let (svc, zone) = service();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || http::serve(l, svc));
    let home = tmp("home");
    let out = Command::new(env!("CARGO_BIN_EXE_ragon-name"))
        .args(["--airgapped", "off", "claim", "alice", "--address", TARGETS[0], "--service", &base])
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env_remove("RAGON_NAME_SERVICE")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(zone.lookup("alice").is_some());
    assert!(home.join(".config/dreamference/name/name-key").exists());
    // A second `--airgapped` that is not `off`, even after the verb, wins.
    let out = Command::new(env!("CARGO_BIN_EXE_ragon-name"))
        .args(["--airgapped", "off", "release", "--airgapped", "on", "--service", &base])
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("/airgapped is on"));
    assert!(zone.lookup("alice").is_some(), "nothing was released");
}

#[test]
fn a_name_flag_without_its_value_is_an_error() {
    let state = tmp("dangling");
    let s = state.to_str().unwrap();
    for args in [&["--state", s, "release", "--airgapped"][..], &["--state", s, "release", "--service", "--airgapped", "off"], &["--airgapped", "off", "release", "--state"]] {
        let (code, err) = run_name(args);
        assert_eq!(code, 2, "{err}");
        assert!(err.contains("needs a value"), "{err}");
    }
}

/// #2973: where `HOME` and the profile folder differ, the state is in the one that every part of Ragon takes: the
/// profile on Windows (Git Bash sets a `HOME` of its own), `HOME` elsewhere. Without it, or with it empty, in the other.
#[test]
fn the_state_is_in_the_one_home_folder() {
    let (svc, _zone) = service();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || http::serve(l, svc));
    let (first, second) = if cfg!(windows) { ("USERPROFILE", "HOME") } else { ("HOME", "USERPROFILE") };
    for (case, name) in [(Some("first"), "alice"), (Some(""), "bob-one"), (None, "carol-one")] {
        let root = tmp(&format!("one-home-{name}"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_ragon-name"));
        command
            .args(["--airgapped", "off", "claim", name, "--address", "198.51.100.7", "--service", &base])
            .env_remove(first)
            .env(second, root.join("second"))
            .env_remove("RAGON_NAME_SERVICE");
        match case {
            Some("") => _ = command.env(first, ""),
            Some(folder) => _ = command.env(first, root.join(folder)),
            None => {}
        }
        let out = command.output().unwrap();
        assert!(out.status.success(), "{first}={case:?}: {}", String::from_utf8_lossy(&out.stderr));
        let key = |folder: &str| root.join(folder).join(".config/dreamference/name/name-key").exists();
        assert_eq!((key("first"), key("second")), if case == Some("first") { (true, false) } else { (false, true) }, "{first}={case:?}");
    }
}
