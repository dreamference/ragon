use std::sync::atomic::{AtomicUsize, Ordering};

use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, SignatureAlgorithm};

use super::*;

const NODE: &str = "abc123";
const DNS: &str = "remote.example.org";

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Scratch {
    root: PathBuf,
    dirs: RemoteDirs,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn scratch() -> Scratch {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("ragon-remote-inventory-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let dirs = RemoteDirs::unix(&root);
    fs::create_dir_all(&dirs.state).unwrap();
    Scratch { root, dirs }
}

fn record(s: &Scratch, extra: &str) {
    let text = format!(r#"{{"dns_name":"{DNS}","overlay_name":"ragon-{NODE}.netbird.selfhosted"{extra}}}"#);
    fs::write(s.dirs.record(), text).unwrap();
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// The node's CA with the control plane's certificate served and the relay's issued.
fn set_up(s: &Scratch) {
    ca::ensure(&s.dirs, "example.org").unwrap();
    let (certificate, _) = ca::issue(&s.dirs, "control-plane", &[DNS]).unwrap();
    write(&public_cert::served_files(&s.dirs).0, &fs::read_to_string(certificate).unwrap());
    ca::issue(&s.dirs, "relay", &[DNS]).unwrap();
}

fn row<'a>(rows: &'a [Row], service: &str) -> &'a Row {
    rows.iter().find(|r| r.get("service") == Some(service)).unwrap()
}

#[test]
fn locally_issued_rows_are_available_and_verified() {
    let s = scratch();
    set_up(&s);
    record(&s, "");
    let rows = remote_rows(&s.dirs, Some(NODE));
    let keys: Vec<&str> = row(&rows, OVERLAY_CA).0.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        keys,
        ["service", "state", "renewal", "revocation", "node_id", "evidence", "expires_at", "fingerprint", "issuer_fingerprint"]
    );
    let ca_row = row(&rows, OVERLAY_CA);
    assert_eq!(ca_row.get("state"), Some("available"));
    assert_eq!(ca_row.get("evidence"), Some("local_trust_anchor"));
    assert_eq!(ca_row.get("fingerprint"), ca_row.get("issuer_fingerprint"));
    assert_eq!(ca_row.get("renewal"), Some("unavailable"));
    let control = row(&rows, CONTROL_PLANE);
    assert_eq!(control.get("state"), Some("available"));
    assert_eq!(control.get("evidence"), Some("configured_listener_file"));
    assert_eq!(control.get("issuer_fingerprint"), ca_row.get("fingerprint"));
    let expires = control.get("expires_at").unwrap();
    assert!(expires.ends_with("+00:00") && expires.len() == 25, "{expires}");
    let relay = row(&rows, RELAY);
    assert_eq!(relay.get("evidence"), Some("locally_issued"));
    assert_eq!(relay.get("state"), Some("available"));
}

#[test]
fn a_certificate_from_another_issuer_or_for_another_name_is_unverified() {
    let s = scratch();
    set_up(&s);
    record(&s, "");
    // The relay certificate names another host.
    ca::issue(&s.dirs, "relay", &["other.example.org"]).unwrap();
    let rows = remote_rows(&s.dirs, Some(NODE));
    assert_eq!(row(&rows, RELAY).get("reason"), Some("certificate_name_unverified"));
    assert_eq!(row(&rows, RELAY).get("state"), Some("unavailable"));

    // A served certificate from a stranger's CA with the same subject does not verify.
    let stranger = scratch();
    ca::ensure(&stranger.dirs, "example.org").unwrap();
    let (forged, _) = ca::issue(&stranger.dirs, "control-plane", &[DNS]).unwrap();
    write(&public_cert::served_files(&s.dirs).0, &fs::read_to_string(forged).unwrap());
    let rows = remote_rows(&s.dirs, Some(NODE));
    assert_eq!(row(&rows, CONTROL_PLANE).get("reason"), Some("certificate_unverified"));
}

#[test]
fn the_ca_must_name_the_box_in_critical_constraints() {
    let s = scratch();
    set_up(&s);
    fs::write(
        s.dirs.record(),
        format!(r#"{{"dns_name":"remote.elsewhere.net","overlay_name":"ragon-{NODE}.netbird.selfhosted"}}"#),
    )
    .unwrap();
    let rows = remote_rows(&s.dirs, Some(NODE));
    for service in REMOTE_SERVICES {
        assert_eq!(row(&rows, service).get("reason"), Some("certificate_unverified"), "{service}");
    }
}

#[test]
fn rows_without_a_record_or_a_binding() {
    let s = scratch();
    let rows = remote_rows(&s.dirs, None);
    assert!(rows.iter().all(|r| r.get("reason") == Some("node_identity_unavailable") && r.get("node_id").is_none()));
    let rows = remote_rows(&s.dirs, Some(NODE));
    assert!(rows.iter().all(|r| r.get("state") == Some("not_configured") && r.get("reason") == Some("remote_access_not_configured")));
    fs::write(s.dirs.record(), "{}").unwrap();
    let rows = remote_rows(&s.dirs, Some(NODE));
    assert!(rows.iter().all(|r| r.get("state") == Some("unavailable") && r.get("reason") == Some("remote_settings_unavailable")));
    fs::write(s.dirs.record(), format!(r#"{{"dns_name":"{DNS}","overlay_name":"ragon-other.netbird.selfhosted"}}"#)).unwrap();
    let rows = remote_rows(&s.dirs, Some(NODE));
    assert!(rows.iter().all(|r| r.get("reason") == Some("remote_node_binding_unverified")));
    // The node id is taken trimmed and lower-case, as the Python's peer name.
    record(&s, "");
    let rows = remote_rows(&s.dirs, Some(" ABC123\n"));
    assert_ne!(row(&rows, OVERLAY_CA).get("reason"), Some("remote_node_binding_unverified"));
    fs::write(s.dirs.record(), format!(r#"{{"dns_name":"bad_name.org","overlay_name":"ragon-{NODE}.netbird.selfhosted"}}"#)).unwrap();
    let rows = remote_rows(&s.dirs, Some(NODE));
    assert!(rows.iter().all(|r| r.get("reason") == Some("remote_settings_unavailable")));
}

#[test]
fn box_only_and_odd_settings() {
    let s = scratch();
    set_up(&s);
    record(&s, r#","box_only":true,"relay_name":7"#);
    let rows = remote_rows(&s.dirs, Some(NODE));
    let control = row(&rows, CONTROL_PLANE);
    assert_eq!((control.get("state"), control.get("reason")), (Some("not_configured"), Some("control_plane_not_configured")));
    assert_eq!(row(&rows, RELAY).get("reason"), Some("remote_settings_unavailable"));
    record(&s, r#","public_certificate":"yes","relay_name":"relay.example.org.evil..""#);
    let rows = remote_rows(&s.dirs, Some(NODE));
    assert_eq!(row(&rows, CONTROL_PLANE).get("reason"), Some("remote_settings_unavailable"));
    assert_eq!(row(&rows, RELAY).get("reason"), Some("remote_settings_unavailable"));
}

/// A public chain (leaf, intermediate) signed with `alg`, the intermediate self-signed.
fn public_chain(name: &str, alg: &'static SignatureAlgorithm) -> (String, String) {
    let ca_key = KeyPair::generate_for(alg).unwrap();
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.distinguished_name.push(DnType::CommonName, "Stand-in E9");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let intermediate = ca_params.self_signed(&ca_key).unwrap();
    let issuer = Issuer::new(ca_params, ca_key);
    let leaf_key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let leaf = CertificateParams::new(vec![name.to_string()]).unwrap().signed_by(&leaf_key, &issuer).unwrap();
    (leaf.pem(), intermediate.pem())
}

#[test]
fn public_certificates_verify_against_their_chain_and_binding() {
    for alg in [&rcgen::PKCS_ECDSA_P384_SHA384, &rcgen::PKCS_ECDSA_P256_SHA256, &rcgen::PKCS_RSA_SHA256] {
        let s = scratch();
        set_up(&s);
        record(&s, r#","public_certificate":true,"relay_name":"relay.example.org","relay_pushed":"PUSHED""#);
        let (leaf, intermediate) = public_chain(DNS, alg);
        let chain = format!("{leaf}{intermediate}");
        write(&public_cert::served_files(&s.dirs).0, &chain);
        let rows = remote_rows(&s.dirs, Some(NODE));
        assert_eq!(row(&rows, CONTROL_PLANE).get("reason"), Some("public_certificate_binding_unverified"), "no cached copy");
        write(&public_cert::files(&s.dirs, DNS, false).0, &chain);
        let rows = remote_rows(&s.dirs, Some(NODE));
        let control = row(&rows, CONTROL_PLANE);
        assert_eq!(control.get("state"), Some("available"), "{alg:?}: {control:?}");
        assert_eq!(control.get("evidence"), Some("configured_listener_file"));
        assert_eq!(control.get("fingerprint"), public_cert::fingerprint(leaf.as_bytes()).as_deref());
        assert_eq!(control.get("issuer_fingerprint"), public_cert::fingerprint(intermediate.as_bytes()).as_deref());

        // The relay's public certificate must be the one last pushed.
        let (relay_leaf, relay_ca) = public_chain("relay.example.org", alg);
        write(&public_cert::files(&s.dirs, "relay.example.org", false).0, &format!("{relay_leaf}{relay_ca}"));
        let rows = remote_rows(&s.dirs, Some(NODE));
        assert_eq!(row(&rows, RELAY).get("reason"), Some("public_certificate_binding_unverified"));
        let pushed = public_cert::fingerprint(relay_leaf.as_bytes()).unwrap();
        record(&s, &format!(r#","public_certificate":true,"relay_name":"relay.example.org","relay_pushed":"{pushed}""#));
        let rows = remote_rows(&s.dirs, Some(NODE));
        assert_eq!(row(&rows, RELAY).get("evidence"), Some("last_verified_push"));

        // A chain whose second certificate did not sign the first.
        let (_, other_ca) = public_chain(DNS, alg);
        let forged = format!("{leaf}{other_ca}");
        write(&public_cert::served_files(&s.dirs).0, &forged);
        write(&public_cert::files(&s.dirs, DNS, false).0, &forged);
        let rows = remote_rows(&s.dirs, Some(NODE));
        assert_eq!(row(&rows, CONTROL_PLANE).get("reason"), Some("certificate_unverified"));
        // A lone leaf has no issuer to verify against.
        write(&public_cert::served_files(&s.dirs).0, &leaf);
        let rows = remote_rows(&s.dirs, Some(NODE));
        assert_eq!(row(&rows, CONTROL_PLANE).get("reason"), Some("public_certificate_binding_unverified"));
    }
}

#[test]
fn names_and_times() {
    assert!(valid_dns_name("remote.example.org"));
    assert!(!valid_dns_name("bad_name.org"));
    assert!(!valid_dns_name("-a.org"));
    assert!(!valid_dns_name("a..org"));
    assert!(!valid_dns_name(&format!("{}.org", "a".repeat(64))));
    assert!(valid_relay_name("relay.example.org", DNS));
    assert!(!valid_relay_name(DNS, DNS));
    assert!(!valid_relay_name("example.org", DNS), "a label and a registrable domain");
    assert_eq!(iso_utc(0), "1970-01-01T00:00:00+00:00");
    assert_eq!(iso_utc(1_799_000_000), "2027-01-03T18:13:20+00:00");
    let value = Row(vec![("service".into(), "overlay_ca".into())]).to_value();
    assert_eq!(value.get("service").and_then(Value::as_str), Some("overlay_ca"));
}
