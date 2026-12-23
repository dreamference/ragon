//! R17 re-check 3 M1(e) and re-check 4 F2, the part that needs no browser and no `openssl`:
//! the narrowed remote-access CA, loaded as the only trust anchor of rustls/webpki (the verifier
//! the launcher's own TLS clients use), vouches for the control plane's and the relay's names and
//! for no overlay name. A joined node B holds the key of its own CA, so only this check keeps B's
//! CA from signing for node A's overlay name (spec §2, §16.4.4). The platform verifiers (T15b)
//! are run on each platform's own CI; this is the hermetic one that always runs.

use std::path::PathBuf;
use std::sync::Arc;

use ragon_remote_node::ca::{ca_certificate, ensure, issue};
use ragon_remote_node::paths::RemoteDirs;
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::RootCertStore;

const CONTROL_PLANE: &str = "remote.example.org";
const RELAY: &str = "relay.example.org";
const OVERLAY_A: &str = "ragon-7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001.netbird.selfhosted";

struct Scratch(PathBuf, RemoteDirs);

impl Scratch {
    fn new(label: &str) -> Scratch {
        let root = std::env::temp_dir().join(format!("ragon-r17-webpki-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dirs = RemoteDirs::unix(&root);
        std::fs::create_dir_all(&dirs.state).unwrap();
        Scratch(root, dirs)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn der(path: &std::path::Path) -> CertificateDer<'static> {
    let bytes = std::fs::read(path).unwrap();
    let (_, pem) = x509_parser::pem::parse_x509_pem(&bytes).unwrap();
    CertificateDer::from(pem.contents)
}

/// Whether webpki accepts `leaf` for `name` with `ca` as the one trust anchor.
fn verifies(ca: &std::path::Path, leaf: &std::path::Path, name: &str) -> Result<(), String> {
    let mut roots = RootCertStore::empty();
    roots.add(der(ca)).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider).build().unwrap();
    use rustls::client::danger::ServerCertVerifier;
    verifier
        .verify_server_cert(&der(leaf), &[], &ServerName::try_from(name.to_string()).unwrap(), &[], UnixTime::now())
        .map(|_| ())
        .map_err(|error| format!("{error:?}"))
}

#[test]
fn the_narrowed_ca_vouches_for_its_own_two_names_and_for_no_overlay_name() {
    let scratch = Scratch::new("narrow");
    ensure(&scratch.1, &[CONTROL_PLANE, RELAY]).unwrap();
    let ca = ca_certificate(&scratch.1);
    for name in [CONTROL_PLANE, RELAY] {
        let (leaf, _) = issue(&scratch.1, &format!("own-{name}"), &[name]).unwrap();
        assert_eq!(verifies(&ca, &leaf, name), Ok(()), "{name}");
    }
    // The leaf is validly signed by the CA's key and matches its own name; only the CA's
    // constraints stand between it and the browser's acceptance.
    for name in [OVERLAY_A, "mightling-7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001.netbird.selfhosted", "hub.netbird.selfhosted", "example.org", "other.example.org"] {
        let (leaf, _) = issue(&scratch.1, "other", &[name]).unwrap();
        assert!(verifies(&ca, &leaf, name).is_err(), "the narrowed CA must not vouch for {name}");
    }
}

#[test]
fn node_bs_narrowed_ca_cannot_vouch_for_node_as_overlay_name() {
    // Node B's CA permits only B's own two hosts; B holds its key and signs a leaf for A's name.
    let b = Scratch::new("node-b");
    ensure(&b.1, &["b-hub.example.net", "b-relay.example.net"]).unwrap();
    let (forged, _) = issue(&b.1, "forged", &[OVERLAY_A]).unwrap();
    assert!(verifies(&ca_certificate(&b.1), &forged, OVERLAY_A).is_err());
    // And the CA of node A does not vouch for B's host either: each root covers its own names.
    let a = Scratch::new("node-a");
    ensure(&a.1, &[CONTROL_PLANE]).unwrap();
    let (leaf, _) = issue(&b.1, "bs-own", &["b-hub.example.net"]).unwrap();
    assert_eq!(verifies(&ca_certificate(&b.1), &leaf, "b-hub.example.net"), Ok(()));
    assert!(verifies(&ca_certificate(&a.1), &leaf, "b-hub.example.net").is_err());
}
