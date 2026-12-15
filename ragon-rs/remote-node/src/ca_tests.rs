//! The CA's tests: the certificates' shape read back with x509-parser, the files and their modes,
//! the renewal rules, and (where `openssl` is installed) the interoperability with the Linux CA:
//! `openssl verify` accepts what this module issues, and refuses a name outside the constraints.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use x509_parser::extensions::{GeneralName, ParsedExtension};
use x509_parser::oid_registry::{
    OID_X509_EXT_BASIC_CONSTRAINTS, OID_X509_EXT_EXTENDED_KEY_USAGE, OID_X509_EXT_KEY_USAGE,
    OID_X509_EXT_NAME_CONSTRAINTS,
};

use super::*;

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A fresh remote layout under the temporary folder, removed when dropped.
struct Scratch {
    root: PathBuf,
    dirs: RemoteDirs,
}

impl Scratch {
    fn new() -> Scratch {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("ragon-remote-ca-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let dirs = RemoteDirs::unix(&root);
        Scratch { root, dirs }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn der_of(path: &Path) -> Vec<u8> {
    pem_der(&fs::read(path).unwrap(), "CERTIFICATE").expect("a PEM certificate")
}

fn critical(certificate: &X509Certificate<'_>, oid: &x509_parser::der_parser::Oid<'_>) -> bool {
    certificate.extensions().iter().find(|e| &e.oid == oid).map(|e| e.critical).expect("extension present")
}

fn subject_parts(certificate: &X509Certificate<'_>) -> Vec<String> {
    certificate
        .subject()
        .iter_attributes()
        .map(|attribute| attribute.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn the_ca_has_the_linux_shape() {
    let scratch = Scratch::new();
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    ensure_at(&scratch.dirs, "example.org", now).unwrap();
    let der = der_of(&ca_certificate(&scratch.dirs));
    let (_, ca) = X509Certificate::from_der(&der).unwrap();

    assert_eq!(subject_parts(&ca), ["Ragon", "Ragon node CA"]);
    assert_eq!(ca.subject().as_raw(), ca.issuer().as_raw());
    assert_eq!(ca.validity().not_before.timestamp(), 1_800_000_000);
    assert_eq!(ca.validity().not_after.timestamp(), 1_800_000_000 + 3650 * 86_400);

    let basic = ca.basic_constraints().unwrap().unwrap().value;
    assert!(basic.ca);
    assert_eq!(basic.path_len_constraint, Some(0));
    assert!(critical(&ca, &OID_X509_EXT_BASIC_CONSTRAINTS));

    let usage = ca.key_usage().unwrap().unwrap().value;
    assert!(usage.key_cert_sign() && usage.crl_sign());
    assert!(!usage.digital_signature());
    assert!(critical(&ca, &OID_X509_EXT_KEY_USAGE));

    assert!(critical(&ca, &OID_X509_EXT_NAME_CONSTRAINTS));
    assert_eq!(
        permitted_names(&fs::read(ca_certificate(&scratch.dirs)).unwrap()).unwrap(),
        ["example.org", "netbird.selfhosted"]
    );
    let constraints = ca.name_constraints().unwrap().unwrap().value;
    assert!(constraints.excluded_subtrees.is_none());

    // EC P-256, as `-newkey ec -pkeyopt ec_paramgen_curve:P-256`, written as PKCS#8.
    let spki = ca.public_key();
    assert_eq!(spki.algorithm.algorithm.to_id_string(), "1.2.840.10045.2.1");
    let curve = spki.algorithm.parameters.as_ref().unwrap().as_oid().unwrap();
    assert_eq!(curve.to_id_string(), "1.2.840.10045.3.1.7");
    let key = fs::read_to_string(ca_key(&scratch.dirs)).unwrap();
    assert!(key.starts_with("-----BEGIN PRIVATE KEY-----"), "PKCS#8 like openssl req");
}

#[cfg(unix)]
#[test]
fn keys_are_0600_in_0700_folders() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new();
    ensure(&scratch.dirs, "example.org").unwrap();
    let (_, leaf_key) = issue(&scratch.dirs, "relay", &["remote.example.org"]).unwrap();
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&ca_dir(&scratch.dirs)), 0o700);
    assert_eq!(mode(&certs_dir(&scratch.dirs)), 0o700);
    assert_eq!(mode(&ca_key(&scratch.dirs)), 0o600);
    assert_eq!(mode(&leaf_key), 0o600);
}

#[test]
fn an_existing_ca_is_kept_whatever_it_was_made_for() {
    let scratch = Scratch::new();
    ensure(&scratch.dirs, "example.org").unwrap();
    let before = (fs::read(ca_certificate(&scratch.dirs)).unwrap(), fs::read(ca_key(&scratch.dirs)).unwrap());
    ensure(&scratch.dirs, "other.net").unwrap();
    let after = (fs::read(ca_certificate(&scratch.dirs)).unwrap(), fs::read(ca_key(&scratch.dirs)).unwrap());
    assert_eq!(before, after);
    assert!(!permits(&scratch.dirs, "remote.other.net"));
}

#[test]
fn permits_follows_the_constraints() {
    let scratch = Scratch::new();
    assert!(!permits(&scratch.dirs, "remote.example.org"), "no CA, no name");
    ensure(&scratch.dirs, "example.org").unwrap();
    for name in ["example.org", "remote.example.org", "Remote.Example.ORG.", "a.b.example.org", "ragon-1.netbird.selfhosted"] {
        assert!(permits(&scratch.dirs, name), "{name}");
    }
    for name in ["example.com", "badexample.org", "example.org.evil.net", "selfhosted"] {
        assert!(!permits(&scratch.dirs, name), "{name}");
    }
    fs::write(ca_certificate(&scratch.dirs), b"not a certificate").unwrap();
    assert!(!permits(&scratch.dirs, "remote.example.org"), "an unreadable CA permits nothing");
}

#[test]
fn scope_rules_match_the_python() {
    assert_eq!(default_ca_scope("remote.dreamference.ai"), "dreamference.ai");
    assert_eq!(default_ca_scope("Remote.Example.Org."), "example.org");
    assert_eq!(default_ca_scope("example.org"), "example.org");
    assert_eq!(default_ca_scope("a.b.c.example.org"), "b.c.example.org");
    assert!(in_scope("remote.example.org", "example.org"));
    assert!(in_scope("example.org.", ".Example.org"));
    assert!(!in_scope("badexample.org", "example.org"));
    assert_eq!(permitted_for(".Example.org"), ["example.org", "netbird.selfhosted"]);
}

#[test]
fn a_leaf_has_the_linux_shape_and_chains_to_the_ca() {
    let scratch = Scratch::new();
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    ensure_at(&scratch.dirs, "example.org", now).unwrap();
    let (certificate, key) =
        issue_at(&scratch.dirs, "control-plane", &["remote.example.org", "relay.example.org"], now).unwrap();
    assert_eq!(certificate, certs_dir(&scratch.dirs).join("control-plane.crt"));
    assert_eq!(key, certs_dir(&scratch.dirs).join("control-plane.key"));
    assert!(fs::read_to_string(&key).unwrap().starts_with("-----BEGIN PRIVATE KEY-----"));

    let ca_der = der_of(&ca_certificate(&scratch.dirs));
    let (_, ca) = X509Certificate::from_der(&ca_der).unwrap();
    let der = der_of(&certificate);
    let (_, leaf) = X509Certificate::from_der(&der).unwrap();

    assert_eq!(subject_parts(&leaf), ["Ragon", "remote.example.org"]);
    assert_eq!(leaf.issuer().as_raw(), ca.subject().as_raw(), "the issuer is the CA's subject, byte for byte");
    leaf.verify_signature(Some(ca.public_key())).expect("signed by the CA's key");
    assert_eq!(leaf.validity().not_after.timestamp(), 1_800_000_000 + 825 * 86_400);
    assert_eq!(dns_names(&certificate).unwrap(), ["remote.example.org", "relay.example.org"]);

    let basic = leaf.basic_constraints().unwrap().unwrap().value;
    assert!(!basic.ca);
    assert!(critical(&leaf, &OID_X509_EXT_BASIC_CONSTRAINTS));
    let usage = leaf.key_usage().unwrap().unwrap().value;
    assert!(usage.digital_signature() && !usage.key_cert_sign());
    assert!(critical(&leaf, &OID_X509_EXT_KEY_USAGE));
    let extended = leaf.extended_key_usage().unwrap().unwrap().value;
    assert!(extended.server_auth && !extended.client_auth);
    assert!(!critical(&leaf, &OID_X509_EXT_EXTENDED_KEY_USAGE));

    // The authority key identifier names the CA's subject key identifier.
    let ski = ca.extensions().iter().find_map(|e| match e.parsed_extension() {
        ParsedExtension::SubjectKeyIdentifier(id) => Some(id.0.to_vec()),
        _ => None,
    });
    let aki = leaf.extensions().iter().find_map(|e| match e.parsed_extension() {
        ParsedExtension::AuthorityKeyIdentifier(id) => id.key_identifier.as_ref().map(|k| k.0.to_vec()),
        _ => None,
    });
    assert!(ski.is_some());
    assert_eq!(ski, aki);
    assert!(matches!(
        leaf.subject_alternative_name().unwrap().unwrap().value.general_names[0],
        GeneralName::DNSName("remote.example.org")
    ));
}

#[test]
fn a_failed_issue_keeps_the_pair_in_use() {
    let scratch = Scratch::new();
    ensure(&scratch.dirs, "example.org").unwrap();
    let (certificate, key) = issue(&scratch.dirs, "relay", &["remote.example.org"]).unwrap();
    let before = (fs::read(&certificate).unwrap(), fs::read(&key).unwrap());
    fs::write(ca_key(&scratch.dirs), b"-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n").unwrap();
    let error = issue(&scratch.dirs, "relay", &["remote.example.org"]).unwrap_err();
    assert!(!error.to_string().contains("AAAA"), "no key material in the message");
    assert_eq!(before, (fs::read(&certificate).unwrap(), fs::read(&key).unwrap()));
    assert!(issue(&scratch.dirs, "relay", &[]).is_err(), "a certificate needs a name");
    let left: Vec<_> = fs::read_dir(certs_dir(&scratch.dirs)).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left.len(), 2, "no .new file left behind: {left:?}");
}

#[test]
fn ensure_certificate_renews_when_due_or_short_of_a_name() {
    let scratch = Scratch::new();
    let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    ensure_at(&scratch.dirs, "example.org", start).unwrap();
    let (certificate, _) = ensure_certificate_at(&scratch.dirs, "matrix", &["ragon-1.netbird.selfhosted"], 60, start).unwrap();
    let first = fs::read(&certificate).unwrap();

    let later = start + DAY * 700;
    ensure_certificate_at(&scratch.dirs, "matrix", &["ragon-1.netbird.selfhosted"], 60, later).unwrap();
    assert_eq!(fs::read(&certificate).unwrap(), first, "125 days left: kept");

    let due = start + DAY * 770;
    ensure_certificate_at(&scratch.dirs, "matrix", &["ragon-1.netbird.selfhosted"], 60, due).unwrap();
    let second = fs::read(&certificate).unwrap();
    assert_ne!(second, first, "55 days left: renewed");

    ensure_certificate_at(&scratch.dirs, "matrix", &["RAGON-1.netbird.selfhosted", "x.netbird.selfhosted"], 60, due).unwrap();
    assert_ne!(fs::read(&certificate).unwrap(), second, "a missing name: reissued");
    assert_eq!(dns_names(&certificate).unwrap(), ["ragon-1.netbird.selfhosted", "x.netbird.selfhosted"]);
}

fn openssl() -> Option<&'static str> {
    Command::new("openssl").arg("version").output().ok().filter(|o| o.status.success()).map(|_| "openssl")
}

fn verify(ca: &Path, leaf: &Path, name: &str) -> (bool, String) {
    let output = Command::new("openssl")
        .args(["verify", "-x509_strict", "-purpose", "sslserver", "-verify_hostname", name, "-CAfile"])
        .arg(ca)
        .arg(leaf)
        .output()
        .unwrap();
    (output.status.success(), format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)))
}

#[test]
fn openssl_accepts_the_leaves_and_enforces_the_constraints() {
    let Some(_) = openssl() else {
        eprintln!("openssl is not installed: the interoperability test is skipped");
        return;
    };
    let scratch = Scratch::new();
    ensure(&scratch.dirs, "example.org").unwrap();
    let ca = ca_certificate(&scratch.dirs);
    let (good, _) = issue(&scratch.dirs, "control-plane", &["remote.example.org"]).unwrap();
    let (ok, why) = verify(&ca, &good, "remote.example.org");
    assert!(ok, "{why}");
    let (overlay, _) = issue(&scratch.dirs, "matrix", &["ragon-1.netbird.selfhosted"]).unwrap();
    let (ok, why) = verify(&ca, &overlay, "ragon-1.netbird.selfhosted");
    assert!(ok, "{why}");
    let (bad, _) = issue(&scratch.dirs, "evil", &["bank.example.com"]).unwrap();
    let (ok, why) = verify(&ca, &bad, "bank.example.com");
    assert!(!ok, "a name outside the constraints must be refused: {why}");
    assert!(why.contains("permitted subtree"), "{why}");
}

#[test]
fn a_ca_made_by_the_linux_openssl_command_issues_here() {
    let Some(openssl) = openssl() else {
        eprintln!("openssl is not installed: the interoperability test is skipped");
        return;
    };
    let scratch = Scratch::new();
    fs::create_dir_all(ca_dir(&scratch.dirs)).unwrap();
    // remote_certificate_authority.py `ensure`, argument for argument.
    let made = Command::new(openssl)
        .args(["req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-days", "3650"])
        .args(["-subj", "/O=Ragon/CN=Ragon node CA", "-keyout"])
        .arg(ca_key(&scratch.dirs))
        .arg("-out")
        .arg(ca_certificate(&scratch.dirs))
        .args(["-addext", "basicConstraints=critical,CA:TRUE,pathlen:0"])
        .args(["-addext", "keyUsage=critical,keyCertSign,cRLSign"])
        .args(["-addext", "nameConstraints=critical,permitted;DNS:example.org,permitted;DNS:netbird.selfhosted"])
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    assert!(permits(&scratch.dirs, "remote.example.org"));
    assert!(!permits(&scratch.dirs, "example.com"));
    ensure(&scratch.dirs, "example.org").unwrap();
    let (leaf, _) = issue(&scratch.dirs, "relay", &["remote.example.org"]).unwrap();
    let (ok, why) = verify(&ca_certificate(&scratch.dirs), &leaf, "remote.example.org");
    assert!(ok, "{why}");
    let ca_der = der_of(&ca_certificate(&scratch.dirs));
    let (_, ca) = X509Certificate::from_der(&ca_der).unwrap();
    let leaf_der = der_of(&leaf);
    let (_, parsed) = X509Certificate::from_der(&leaf_der).unwrap();
    assert_eq!(parsed.issuer().as_raw(), ca.subject().as_raw());
}
