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
    crate::auth::Door { gate: format!("https://127.0.0.1:{port}"), info: info(), presented: cluster.pem.clone() }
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
