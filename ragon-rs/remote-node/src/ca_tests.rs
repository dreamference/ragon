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
        // The installer's private state folder: on Windows the CA refuses to make it itself.
        fs::create_dir_all(&dirs.state).unwrap();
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
    ensure_at(&scratch.dirs, &["remote.example.org"], now).unwrap();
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
        ["remote.example.org"]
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
    ensure(&scratch.dirs, &["remote.example.org"]).unwrap();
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
    ensure(&scratch.dirs, &["remote.example.org"]).unwrap();
    let before = (fs::read(ca_certificate(&scratch.dirs)).unwrap(), fs::read(ca_key(&scratch.dirs)).unwrap());
    ensure(&scratch.dirs, &["remote.other.net"]).unwrap();
    let after = (fs::read(ca_certificate(&scratch.dirs)).unwrap(), fs::read(ca_key(&scratch.dirs)).unwrap());
    assert_eq!(before, after);
    assert!(!permits(&scratch.dirs, "remote.other.net"));
}

#[test]
fn permits_follows_the_constraints() {
    let scratch = Scratch::new();
    assert!(!permits(&scratch.dirs, "remote.example.org"), "no CA, no name");
    ensure(&scratch.dirs, &["remote.example.org"]).unwrap();
    for name in ["remote.example.org", "Remote.Example.ORG.", "a.remote.example.org"] {
        assert!(permits(&scratch.dirs, name), "{name}");
    }
    for name in ["example.org", "example.com", "badexample.org", "other.example.org", "remote.example.org.evil.net", "ragon-1.netbird.selfhosted", "selfhosted"] {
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
    assert_eq!(permitted_for(".Remote.Example.org", None), ["remote.example.org"]);
    assert_eq!(permitted_for("remote.example.org", Some("remote.example.org")), ["remote.example.org"]);
    assert_eq!(permitted_for("remote.example.org", Some("Relay.Example.org.")), ["remote.example.org", "relay.example.org"]);
}

#[test]
fn a_leaf_has_the_linux_shape_and_chains_to_the_ca() {
    let scratch = Scratch::new();
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    ensure_at(&scratch.dirs, &["remote.example.org", "relay.example.org"], now).unwrap();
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
    ensure(&scratch.dirs, &["remote.example.org"]).unwrap();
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
    ensure_at(&scratch.dirs, &["remote.example.org"], start).unwrap();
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
    ensure(&scratch.dirs, &["remote.example.org"]).unwrap();
    let ca = ca_certificate(&scratch.dirs);
    let (good, _) = issue(&scratch.dirs, "control-plane", &["remote.example.org"]).unwrap();
    let (ok, why) = verify(&ca, &good, "remote.example.org");
    assert!(ok, "{why}");
    let (overlay, _) = issue(&scratch.dirs, "matrix", &["ragon-1.netbird.selfhosted"]).unwrap();
    let (ok, why) = verify(&ca, &overlay, "ragon-1.netbird.selfhosted");
    assert!(!ok, "the overlay's domain is not permitted (R17 M1): {why}");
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
    ensure(&scratch.dirs, &["remote.example.org"]).unwrap();
    let (leaf, _) = issue(&scratch.dirs, "relay", &["remote.example.org"]).unwrap();
    let (ok, why) = verify(&ca_certificate(&scratch.dirs), &leaf, "remote.example.org");
    assert!(ok, "{why}");
    let ca_der = der_of(&ca_certificate(&scratch.dirs));
    let (_, ca) = X509Certificate::from_der(&ca_der).unwrap();
    let leaf_der = der_of(&leaf);
    let (_, parsed) = X509Certificate::from_der(&leaf_der).unwrap();
    assert_eq!(parsed.issuer().as_raw(), ca.subject().as_raw());
}

fn certs_left(dirs: &RemoteDirs) -> Vec<String> {
    let mut names: Vec<String> =
        fs::read_dir(certs_dir(dirs)).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

#[test]
fn a_ca_key_from_another_ca_is_refused_before_signing() {
    let (ours, other) = (Scratch::new(), Scratch::new());
    ensure(&ours.dirs, &["remote.example.org"]).unwrap();
    ensure(&other.dirs, &["remote.example.org"]).unwrap();
    let (certificate, key) = issue(&ours.dirs, "relay", &["remote.example.org"]).unwrap();
    let before = (fs::read(&certificate).unwrap(), fs::read(&key).unwrap());
    // A valid P-256 key, but another CA's: rcgen alone would sign with it under our CA's name.
    fs::copy(ca_key(&other.dirs), ca_key(&ours.dirs)).unwrap();
    let error = issue(&ours.dirs, "relay", &["remote.example.org"]).unwrap_err();
    assert!(error.to_string().contains("is not the key of the CA certificate"), "{error}");
    assert!(!error.to_string().contains("PRIVATE"), "no key material in the message");
    assert_eq!(before, (fs::read(&certificate).unwrap(), fs::read(&key).unwrap()));
    assert_eq!(certs_left(&ours.dirs), ["relay.crt", "relay.key"]);
    assert!(ensure_certificate(&ours.dirs, "matrix", &["ragon-1.netbird.selfhosted"], RENEW_BEFORE_DAYS).is_err());
    // The matching key back: issuing works again and the leaf chains to the installed CA.
    fs::copy(ca_key(&other.dirs), ca_key(&ours.dirs)).unwrap();
    fs::copy(ca_certificate(&other.dirs), ca_certificate(&ours.dirs)).unwrap();
    issue(&ours.dirs, "relay", &["remote.example.org"]).unwrap();
    assert!(pair_matches(&certificate, &key));
}

#[test]
fn an_interrupted_publish_is_completed_not_kept() {
    let scratch = Scratch::new();
    let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    ensure_at(&scratch.dirs, &["remote.example.org"], start).unwrap();
    let names = ["remote.example.org"];
    let (certificate, key) = issue_at(&scratch.dirs, "relay", &names, start).unwrap();
    let old_certificate = fs::read(&certificate).unwrap();
    // The second rename fails: the live certificate cannot be replaced (a non-empty folder stands
    // in for a file another process holds open on Windows).
    fs::remove_file(&certificate).unwrap();
    fs::create_dir(&certificate).unwrap();
    fs::write(certificate.join("held"), b"x").unwrap();
    let error = issue_at(&scratch.dirs, "relay", &names, start).unwrap_err();
    assert!(error.to_string().contains("could not replace"), "{error}");
    let (staged, _) = new_files(&scratch.dirs, "relay");
    assert!(pair_matches(&staged, &key), "the new key is in place and its certificate staged");
    // The old certificate is live again beside the new key: a broken pair.
    fs::remove_dir_all(&certificate).unwrap();
    fs::write(&certificate, &old_certificate).unwrap();
    assert!(!pair_matches(&certificate, &key));
    let staged_bytes = fs::read(&staged).unwrap();
    // The next call (well within the renewal horizon) completes the move instead of keeping it.
    ensure_certificate_at(&scratch.dirs, "relay", &names, RENEW_BEFORE_DAYS, start).unwrap();
    assert_eq!(fs::read(&certificate).unwrap(), staged_bytes);
    assert!(pair_matches(&certificate, &key));
    assert_eq!(certs_left(&scratch.dirs), ["relay.crt", "relay.key"]);
}

#[test]
fn a_mismatched_pair_is_reissued_and_half_made_files_are_dropped() {
    let scratch = Scratch::new();
    let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    ensure_at(&scratch.dirs, &["remote.example.org"], start).unwrap();
    let names = ["remote.example.org"];
    let (certificate, key) = issue_at(&scratch.dirs, "relay", &names, start).unwrap();
    let (_, other_key) = issue_at(&scratch.dirs, "control-plane", &names, start).unwrap();
    // Fresh and covering the name, but not the key's certificate (no staged file to finish).
    fs::copy(&other_key, &key).unwrap();
    let mismatched = fs::read(&certificate).unwrap();
    ensure_certificate_at(&scratch.dirs, "relay", &names, RENEW_BEFORE_DAYS, start).unwrap();
    assert_ne!(fs::read(&certificate).unwrap(), mismatched, "reissued, not kept");
    assert!(pair_matches(&certificate, &key));
    // A crash before the key moved: the pair in use stays, the half-made files go.
    let (kept_certificate, kept_key) = (fs::read(&certificate).unwrap(), fs::read(&key).unwrap());
    let (staged_certificate, staged_key) = new_files(&scratch.dirs, "relay");
    fs::write(&staged_key, b"partial").unwrap();
    fs::write(&staged_certificate, b"partial").unwrap();
    ensure_certificate_at(&scratch.dirs, "relay", &names, RENEW_BEFORE_DAYS, start).unwrap();
    assert_eq!((kept_certificate, kept_key), (fs::read(&certificate).unwrap(), fs::read(&key).unwrap()));
    assert_eq!(
        certs_left(&scratch.dirs),
        ["control-plane.crt", "control-plane.key", "relay.crt", "relay.key"]
    );
}

#[test]
fn concurrent_issues_leave_one_consistent_pair() {
    let scratch = Scratch::new();
    ensure(&scratch.dirs, &["remote.example.org"]).unwrap();
    let dirs = &scratch.dirs;
    std::thread::scope(|threads| {
        for _ in 0..8 {
            threads.spawn(|| {
                for _ in 0..5 {
                    issue(dirs, "relay", &["remote.example.org"]).unwrap();
                }
            });
        }
    });
    let (certificate, key) = leaf_files(dirs, "relay");
    assert!(pair_matches(&certificate, &key));
    assert_eq!(certs_left(dirs), ["relay.crt", "relay.key"]);
}

#[test]
fn without_parents_the_state_folder_must_be_provisioned() {
    let scratch = Scratch::new();
    let node = scratch.root.join("ProgramData-Ragon");
    let state = node.join("netbird");
    // The Windows rule: the installer's private state folder missing -> refused, nothing created,
    // whether the folder asked for is inside it or the state folder itself (the node folder
    // existing does not count: it is not private).
    let error = prepare_folder(&state, &state.join("ca"), false).unwrap_err();
    assert!(error.to_string().contains("install"), "{error}");
    assert!(!node.exists());
    fs::create_dir_all(&node).unwrap();
    assert!(prepare_folder(&state, &state, false).is_err());
    assert!(!state.exists());
    // Provisioned: folders are made inside it, never outside.
    fs::create_dir_all(&state).unwrap();
    prepare_folder(&state, &state.join("ca"), false).unwrap();
    prepare_folder(&state, &state.join("lego").join("bin"), false).unwrap();
    assert!(state.join("ca").is_dir() && state.join("lego").join("bin").is_dir());
    prepare_folder(&state, &state.join("ca"), false).unwrap();
    assert!(prepare_folder(&state, &node.join("elsewhere"), false).is_err());
    assert!(!node.join("elsewhere").exists());
    // The Unix rule keeps the Linux behaviour: parents made.
    let unix_state = scratch.root.join("home").join(".config").join("remote");
    prepare_folder(&unix_state, &unix_state.join("ca"), true).unwrap();
    assert!(unix_state.join("ca").is_dir());
    assert_eq!(RENEW_BEFORE_DAYS, 60, "the Linux ensure_certificate default");
}

/// The SIDs an allow ACE of a file's security descriptor names (SDDL from PowerShell's Get-Acl).
#[cfg(windows)]
fn allowed_sids(path: &Path) -> Vec<String> {
    let script = format!("(Get-Acl -LiteralPath '{}').Sddl", path.display().to_string().replace('\'', "''"));
    let out = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &script]).output().unwrap();
    assert!(out.status.success(), "Get-Acl failed on {}", path.display());
    let sddl = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let dacl = sddl.split("D:").nth(1).unwrap_or_default().split("S:").next().unwrap_or_default().to_string();
    // An ACE is (type;flags;rights;object;inherited object;SID); inherit-only ones (IO) grant
    // nothing on the object itself.
    dacl.split('(')
        .map(|ace| ace.trim_end_matches(')').split(';').collect::<Vec<_>>())
        .filter(|fields| fields.len() == 6 && fields[0] == "A" && !fields[1].contains("IO"))
        .map(|fields| fields[5].to_string())
        .collect()
}

/// Box proof (Windows box-proof list, row "remote CA keys (W7 item 3)"): run elevated on the
/// installed node. An unprovisioned node folder is refused with nothing created; in the
/// installer's state folder the CA and leaf keys allow only SYSTEM, Administrators and service
/// SIDs (NT SERVICE\ragon-node), never Users, Authenticated Users, Everyone or the signed-in user.
/// A CA made here is removed again unless one was there before.
#[cfg(windows)]
#[test]
#[ignore = "box proof: elevated Windows, after install.ps1"]
fn box_proof_windows_keys_stay_in_the_installers_private_folder() {
    let empty = std::env::temp_dir().join(format!("ragon-unprovisioned-{}", std::process::id()));
    fs::create_dir_all(&empty).unwrap();
    let unprovisioned = RemoteDirs::windows(&empty);
    let error = ensure(&unprovisioned, &["remote.example.org"]).unwrap_err();
    assert!(error.to_string().contains("install"), "{error}");
    assert!(!unprovisioned.state.exists(), "nothing created before provisioning");
    fs::remove_dir_all(&empty).unwrap();

    let dirs = RemoteDirs::here().expect("RAGON_NODE_DIR or ProgramData");
    assert!(dirs.state.is_dir(), "{} is made by install.ps1", dirs.state.display());
    let had_ca = ca_dir(&dirs).exists();
    let had_certs = certs_dir(&dirs).exists();
    if !had_ca {
        ensure(&dirs, &["remote.example.org"]).unwrap();
    }
    let label = format!("proof-{}", std::process::id());
    let (certificate, key) = issue(&dirs, &label, &["proof.example.org"]).unwrap();
    for path in [ca_key(&dirs), key.clone(), ca_dir(&dirs), certs_dir(&dirs)] {
        let sids = allowed_sids(&path);
        assert!(!sids.is_empty(), "{} has an allow ACE", path.display());
        for sid in &sids {
            assert!(
                sid == "SY" || sid == "BA" || sid.starts_with("S-1-5-80-"),
                "{} grants {sid}: {sids:?}",
                path.display()
            );
        }
    }
    let _ = fs::remove_file(certificate);
    let _ = fs::remove_file(key);
    if !had_certs {
        let _ = fs::remove_dir_all(certs_dir(&dirs));
    }
    if !had_ca {
        let _ = fs::remove_dir_all(ca_dir(&dirs));
    }
}

/// A CA made before 0.9.11: the scope and the overlay's domain, as the old code wrote them.
fn make_wide_ca(scratch: &Scratch, now: SystemTime) {
    ensure_at(&scratch.dirs, &["example.org", "netbird.selfhosted"], now).unwrap();
}

#[test]
fn a_new_ca_permits_only_the_control_plane_and_the_relay_in_its_certificate() {
    let scratch = Scratch::new();
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    ensure_at(&scratch.dirs, &permitted_for("remote.example.org", Some("remote.example.org")), now).unwrap();
    let pem = fs::read(ca_certificate(&scratch.dirs)).unwrap();
    assert_eq!(permitted_names(&pem).unwrap(), ["remote.example.org"]);
    let der = der_of(&ca_certificate(&scratch.dirs));
    let (_, ca) = X509Certificate::from_der(&der).unwrap();
    let constraints = ca.name_constraints().unwrap().unwrap();
    assert!(constraints.critical);
    assert!(constraints.value.excluded_subtrees.is_none());
    assert!(!is_wide(&scratch.dirs, &["remote.example.org"]));

    let split = Scratch::new();
    ensure_at(&split.dirs, &permitted_for("remote.example.org", Some("relay.example.org")), now).unwrap();
    assert_eq!(permitted_names(&fs::read(ca_certificate(&split.dirs)).unwrap()).unwrap(), ["remote.example.org", "relay.example.org"]);
}

#[test]
fn the_wide_ca_report_fires_on_an_old_ca_and_not_on_a_new_one() {
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let names = permitted_for("remote.example.org", None);
    let old = Scratch::new();
    assert!(!is_wide(&old.dirs, &names), "no CA, nothing to report");
    make_wide_ca(&old, now);
    assert!(is_wide(&old.dirs, &names));
    assert!(wide_notice("remote.example.org").contains("ragon node remote setup remote.example.org --narrow-ca"));
    let new = Scratch::new();
    ensure_at(&new.dirs, &names, now).unwrap();
    assert!(!is_wide(&new.dirs, &names));
    // A relay name still in use is part of the narrow set; one no longer used makes the CA wide.
    let both = permitted_for("remote.example.org", Some("relay.example.org"));
    ensure_at(&old.dirs, &both, now).unwrap();
    assert!(is_wide(&old.dirs, &names), "a relay name the CA no longer needs is wide");
}

#[test]
fn rotating_narrows_the_ca_keeps_the_key_private_and_reissued_leaves_chain_to_it() {
    let scratch = Scratch::new();
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    make_wide_ca(&scratch, now);
    let (old_certificate, old_key) = (fs::read(ca_certificate(&scratch.dirs)).unwrap(), fs::read(ca_key(&scratch.dirs)).unwrap());
    let (leaf, _) = issue_at(&scratch.dirs, "control-plane", &["remote.example.org"], now).unwrap();
    let old_leaf = fs::read(&leaf).unwrap();

    let names = permitted_for("remote.example.org", None);
    rotate_at(&scratch.dirs, &names, now).unwrap();
    let pem = fs::read(ca_certificate(&scratch.dirs)).unwrap();
    assert_eq!(permitted_names(&pem).unwrap(), ["remote.example.org"]);
    assert_ne!(pem, old_certificate);
    assert_ne!(fs::read(ca_key(&scratch.dirs)).unwrap(), old_key, "a new key");
    assert!(!is_wide(&scratch.dirs, &names));
    let left: Vec<_> = fs::read_dir(ca_dir(&scratch.dirs)).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert!(left.iter().all(|n| !n.ends_with(".new")), "no .new file left: {left:?}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&ca_key(&scratch.dirs)), 0o600);
        assert_eq!(mode(&ca_dir(&scratch.dirs)), 0o700);
    }

    // The old leaf no longer chains; the reissued one does, and carries the new CA's key id.
    let (new_leaf, _) = issue_at(&scratch.dirs, "control-plane", &["remote.example.org"], now).unwrap();
    assert_ne!(fs::read(&new_leaf).unwrap(), old_leaf);
    let (ca_der, leaf_der) = (der_of(&ca_certificate(&scratch.dirs)), der_of(&new_leaf));
    let (_, new_ca) = X509Certificate::from_der(&ca_der).unwrap();
    let (_, leaf) = X509Certificate::from_der(&leaf_der).unwrap();
    assert!(leaf.verify_signature(Some(new_ca.public_key())).is_ok(), "the reissued leaf chains to the new CA");
    let stale_der = pem_der(&old_leaf, "CERTIFICATE").unwrap();
    let (_, stale) = X509Certificate::from_der(&stale_der).unwrap();
    assert!(stale.verify_signature(Some(new_ca.public_key())).is_err(), "the old leaf does not");
}
