use std::sync::atomic::{AtomicUsize, Ordering};

use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, SignatureAlgorithm};

use super::*;

const NODE: &str = "0f8fd7a2-3c51-4e0b-9a7d-2b1c6e5f4a10";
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
    ca::ensure(&s.dirs, &["remote.example.org", "relay.example.org"]).unwrap();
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
    ca::ensure(&stranger.dirs, &["remote.example.org", "relay.example.org"]).unwrap();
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
    // The node id is read as NodeIdentity.read does: canonical in every row.
    record(&s, "");
    let rows = remote_rows(&s.dirs, Some(" 0F8FD7A2-3C51-4E0B-9A7D-2B1C6E5F4A10\n"));
    assert_ne!(row(&rows, OVERLAY_CA).get("reason"), Some("remote_node_binding_unverified"));
    assert!(rows.iter().all(|r| r.get("node_id") == Some(NODE)));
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

#[test]
fn the_node_id_is_canonical_or_absent() {
    for text in [NODE, " 0F8FD7A2-3C51-4E0B-9A7D-2B1C6E5F4A10\n", "0f8fd7a23c514e0b9a7d2b1c6e5f4a10", "{0f8fd7a2-3c51-4e0b-9a7d-2b1c6e5f4a10}", "urn:uuid:0f8fd7a2-3c51-4e0b-9a7d-2b1c6e5f4a10"] {
        assert_eq!(canonical_node_id(text).as_deref(), Some(NODE), "{text:?}");
    }
    let s = scratch();
    set_up(&s);
    record(&s, "");
    for corrupt in ["", "\n", "abc123", "0f8fd7a2-3c51-4e0b-9a7d-2b1c6e5f4a1", "0f8fd7a2-3c51-4e0b-9a7d-2b1c6e5f4a1g", "secret token text"] {
        let rows = remote_rows(&s.dirs, Some(corrupt));
        for r in &rows {
            assert_eq!(r.get("reason"), Some("node_identity_unavailable"), "{corrupt:?}");
            assert_eq!(r.get("node_id"), None, "{corrupt:?} is never echoed");
        }
    }
    let rows = remote_rows(&s.dirs, Some(&format!("{}\n", NODE.to_uppercase())));
    assert!(rows.iter().all(|r| r.get("node_id") == Some(NODE)));
    assert_eq!(row(&rows, OVERLAY_CA).get("state"), Some("available"));
}

#[test]
fn malformed_pem_or_trailing_der_fails_closed() {
    let s = scratch();
    set_up(&s);
    let (served, _) = public_cert::served_files(&s.dirs);
    let leaf = fs::read_to_string(&served).unwrap();
    record(&s, "");
    // A corrupt block after the served certificate: unverified, not the first block alone.
    write(&served, &format!("{leaf}-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----\n"));
    assert_eq!(row(&remote_rows(&s.dirs, Some(NODE)), CONTROL_PLANE).get("reason"), Some("certificate_unverified"));
    // A header that is not a header.
    write(&served, &format!("{leaf}-----BEGIN broken\n"));
    assert_eq!(row(&remote_rows(&s.dirs, Some(NODE)), CONTROL_PLANE).get("reason"), Some("certificate_unverified"));
    // Bytes after the certificate's DER.
    let der = ca::pem_der(leaf.as_bytes(), "CERTIFICATE").unwrap();
    let mut padded = der.clone();
    padded.extend_from_slice(&[0, 0, 0]);
    assert_eq!(ca::pem_der(pem_of(&der).as_bytes(), "CERTIFICATE").as_deref(), Some(der.as_slice()), "pem_of round-trips");
    write(&served, &pem_of(&padded));
    assert_eq!(row(&remote_rows(&s.dirs, Some(NODE)), CONTROL_PLANE).get("reason"), Some("certificate_unverified"));
    write(&served, &leaf);
    assert_eq!(row(&remote_rows(&s.dirs, Some(NODE)), CONTROL_PLANE).get("state"), Some("available"));

    // A public chain [leaf, intermediate] followed by a corrupt block: unverified, never available.
    let relay = "relay.example.net";
    let (relay_leaf, intermediate) = public_chain(relay, &rcgen::PKCS_ECDSA_P256_SHA256);
    let path = public_cert::files(&s.dirs, relay, false).0;
    let pushed = public_cert::fingerprint(relay_leaf.as_bytes()).unwrap();
    record(&s, &format!(r#","relay_name":"{relay}","relay_pushed":"{pushed}""#));
    write(&path, &format!("{relay_leaf}{intermediate}"));
    assert_eq!(row(&remote_rows(&s.dirs, Some(NODE)), RELAY).get("state"), Some("available"));
    write(&path, &format!("{relay_leaf}{intermediate}-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n"));
    assert_eq!(row(&remote_rows(&s.dirs, Some(NODE)), RELAY).get("reason"), Some("certificate_unverified"));
    // A leaf followed by a corrupt block: unverified, not a binding question.
    write(&path, &format!("{relay_leaf}-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n"));
    assert_eq!(row(&remote_rows(&s.dirs, Some(NODE)), RELAY).get("reason"), Some("certificate_unverified"));
}

/// Writes a CA of our own making as the node's CA (key and certificate), with `extension` as its
/// only name-constraints source.
fn own_ca(s: &Scratch, constraints: Option<rcgen::NameConstraints>, custom: Option<rcgen::CustomExtension>) {
    let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.distinguished_name.push(DnType::OrganizationName, "Ragon");
    params.distinguished_name.push(DnType::CommonName, "Ragon node CA");
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.name_constraints = constraints;
    params.custom_extensions = custom.into_iter().collect();
    let made = params.self_signed(&key).unwrap();
    write(&ca::ca_certificate(&s.dirs), &made.pem());
    write(&ca::ca_key(&s.dirs), &key.serialize_pem());
    let (certificate, _) = ca::issue(&s.dirs, "control-plane", &[DNS]).unwrap();
    write(&public_cert::served_files(&s.dirs).0, &fs::read_to_string(certificate).unwrap());
    ca::issue(&s.dirs, "relay", &[DNS]).unwrap();
}

#[test]
fn constraints_must_be_critical_and_exclusions_win() {
    // Non-critical nameConstraints permitting example.org: the CA does not count as constrained.
    let s = scratch();
    // NameConstraints { permittedSubtrees [0] { GeneralSubtree { dNSName "example.org" } } }
    let mut content = vec![0x30, 0x11, 0xa0, 0x0f, 0x30, 0x0d, 0x82, 0x0b];
    content.extend_from_slice(b"example.org");
    let mut extension = rcgen::CustomExtension::from_oid_content(&[2, 5, 29, 30], content);
    extension.set_criticality(false);
    own_ca(&s, None, Some(extension));
    assert!(ca::permits(&s.dirs, DNS), "the names are there");
    record(&s, "");
    let rows = remote_rows(&s.dirs, Some(NODE));
    for service in REMOTE_SERVICES {
        assert_eq!(row(&rows, service).get("reason"), Some("certificate_unverified"), "{service}");
    }

    // Critical, permitting example.org but excluding the box: the exclusion wins.
    let s = scratch();
    own_ca(
        &s,
        Some(rcgen::NameConstraints {
            permitted_subtrees: vec![rcgen::GeneralSubtree::DnsName("example.org".into())],
            excluded_subtrees: vec![rcgen::GeneralSubtree::DnsName(DNS.into())],
        }),
        None,
    );
    record(&s, "");
    let rows = remote_rows(&s.dirs, Some(NODE));
    assert_eq!(row(&rows, OVERLAY_CA).get("reason"), Some("certificate_unverified"));
    // The same CA without the exclusion is accepted (the control).
    let s = scratch();
    own_ca(
        &s,
        Some(rcgen::NameConstraints {
            permitted_subtrees: vec![rcgen::GeneralSubtree::DnsName("example.org".into())],
            excluded_subtrees: Vec::new(),
        }),
        None,
    );
    record(&s, "");
    assert_eq!(row(&remote_rows(&s.dirs, Some(NODE)), OVERLAY_CA).get("state"), Some("available"));
}

/// A CERTIFICATE PEM block of any bytes (standard base64, 64 characters a line).
fn pem_of(der: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for chunk in der.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |acc, (i, b)| acc | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            text.push(if i <= chunk.len() { ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    let lines: Vec<&str> = text.as_bytes().chunks(64).map(|l| std::str::from_utf8(l).unwrap()).collect();
    format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", lines.join("\n"))
}


#[test]
fn a_record_without_a_usable_dns_name_or_a_non_file_record_is_unavailable() {
    let s = scratch();
    for text in [r#"{"dns_name":""}"#, r#"{"dns_name":0}"#, r#"{"dns_name":[]}"#, r#"{"dns_name":null}"#, "[1,2]", "\"text\"", "not json", ""] {
        fs::write(s.dirs.record(), text).unwrap();
        let rows = remote_rows(&s.dirs, Some(NODE));
        assert!(
            rows.iter().all(|r| r.get("state") == Some("unavailable") && r.get("reason") == Some("remote_settings_unavailable")),
            "{text:?}"
        );
    }
    // A record path that exists but cannot be read as a file is unavailable, never "not configured".
    fs::remove_file(s.dirs.record()).unwrap();
    fs::create_dir_all(s.dirs.record()).unwrap();
    let rows = remote_rows(&s.dirs, Some(NODE));
    assert!(rows.iter().all(|r| r.get("state") == Some("unavailable") && r.get("reason") == Some("remote_settings_unavailable")));
}

/// A record whose name is a false value is no record; one with any other name is refused later, for
/// the binding it lacks. So the reason tells how the number was read.
#[test]
fn a_numeric_dns_name_is_as_true_as_its_f64() {
    let s = scratch();
    for (name, reason) in [
        ("0.0", "remote_settings_unavailable"),
        ("0e5", "remote_settings_unavailable"),
        ("1e-400", "remote_settings_unavailable"),
        ("0e99999999999999999999", "remote_settings_unavailable"),
        ("1", "remote_node_binding_unverified"),
        ("9007199254740993", "remote_node_binding_unverified"),
        ("1e400", "remote_node_binding_unverified"),
    ] {
        fs::write(s.dirs.record(), format!(r#"{{"dns_name":{name}}}"#)).unwrap();
        for row in remote_rows(&s.dirs, Some(NODE)) {
            assert_eq!(row.get("reason"), Some(reason), "{name}");
        }
    }
}

#[test]
fn extension_numbers_leave_the_inventory_record_readable() {
    let s = scratch();
    for n in include_str!("../tests/fixtures/extension-numbers.txt").lines() {
        fs::write(
            s.dirs.record(),
            format!(r#"{{"dns_name":"remote.example.org","future":{n}}}"#),
        )
        .unwrap();
        assert!(read_record(&s.dirs).is_some(), "{n}");
    }
}

#[test]
fn label_and_relay_name_limits() {
    let l63 = "a".repeat(63);
    assert!(valid_label(&l63));
    assert!(!valid_label(&"a".repeat(64)));
    assert!(!valid_label(""));
    assert!(!valid_label("a-"));
    assert!(!valid_label("-a"));
    assert!(valid_label("a-b"));
    assert!(!valid_label("a_b"));
    assert!(valid_relay_name(&format!("{l63}.example.org"), DNS));
    assert!(!valid_relay_name("relay..example.org", DNS), "an empty label");
    assert!(!valid_relay_name(".relay.example.org", DNS));
    let long = format!("{}.{}.{}.{}.org", "a".repeat(63), "b".repeat(63), "c".repeat(63), "d".repeat(63));
    assert!(long.len() > 253 && !valid_relay_name(&long, DNS), "over the 253 character limit");
}

#[test]
fn a_time_outside_the_calendar_reads_as_empty() {
    assert_eq!(iso_utc(i64::MAX), "");
    assert_eq!(iso_utc(i64::MIN), "");
    assert_eq!(iso_utc(-1), "1969-12-31T23:59:59+00:00");
}
