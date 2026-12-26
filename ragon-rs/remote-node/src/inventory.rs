//! The remote rows of the node's read-only certificate inventory: the port of the remote half of
//! dreamference/remote/remote_certificate_inventory.py (`overlay_ca`, `remote_control_plane`,
//! `remote_relay`). The same rows, keys, states, reasons and evidence words, read from the same
//! files: no listener is probed and no private key is read. The model gate's rows are not remote
//! access and stay with their own code.
//!
//! A row is `available` only when its certificate verifies against the issuer it is meant to
//! have: the node's CA (name-constrained, critical, naming the box) for the locally issued
//! certificates, the chain's next certificate for the public ones, which must also be the one the
//! record says was obtained or pushed (by SHA-256 fingerprint). Signatures are checked with
//! aws-lc-rs: ECDSA P-256/P-384 and RSA PKCS#1 with SHA-256/384/512, which covers the node's CA and
//! Let's Encrypt's intermediates.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use aws_lc_rs::signature::{self, UnparsedPublicKey, VerificationAlgorithm};
use ragon_supervisor::json::Value;
use sha2::{Digest, Sha256};
use x509_parser::extensions::GeneralName;
use x509_parser::prelude::{FromDer, X509Certificate};

use crate::paths::RemoteDirs;
use crate::{ca, control_plane, public_cert};

pub const OVERLAY_CA: &str = "overlay_ca";
pub const CONTROL_PLANE: &str = "remote_control_plane";
pub const RELAY: &str = "remote_relay";
pub const REMOTE_SERVICES: [&str; 3] = [OVERLAY_CA, CONTROL_PLANE, RELAY];
const MAX_NAME: usize = 253;

/// One inventory row: keys in the Python's order (an update replaces a key where it stands).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row(pub Vec<(String, String)>);

impl Row {
    fn new(service: &str) -> Row {
        let mut row = Row::default();
        row.set("service", service);
        for key in ["state", "renewal", "revocation"] {
            row.set(key, "unavailable");
        }
        row
    }

    pub fn set(&mut self, key: &str, value: &str) {
        match self.0.iter_mut().find(|(k, _)| k == key) {
            Some(entry) => entry.1 = value.to_string(),
            None => self.0.push((key.to_string(), value.to_string())),
        }
    }

    fn update(&mut self, other: Row) {
        for (key, value) in other.0 {
            self.set(&key, &value);
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    /// The row as a JSON object, for the status the launcher prints.
    pub fn to_value(&self) -> Value {
        Value::Object(self.0.iter().map(|(k, v)| (k.clone(), Value::str(v.clone()))).collect())
    }
}

fn reason(reason: &str) -> Row {
    let mut row = Row::default();
    row.set("reason", reason);
    row
}

/// The node id as `NodeIdentity.read` takes the node-id file's text: a UUID (with or without its
/// hyphens, braces or `urn:uuid:`, any case, white space around it) in its canonical lower-case
/// hyphenated form. None for anything else, so a corrupt file is never echoed.
pub fn canonical_node_id(text: &str) -> Option<String> {
    let hex: String = text.trim().replace("urn:", "").replace("uuid:", "");
    let hex = hex.trim_matches(|c| c == '{' || c == '}').replace('-', "");
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let hex = hex.to_ascii_lowercase();
    Some(format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]))
}

/// The three remote rows for a node (`node_id`: the node-id file's text, None when unreadable).
/// The id is validated and stored canonical ([`canonical_node_id`]); an invalid one reads as none.
pub fn remote_rows(dirs: &RemoteDirs, node_id: Option<&str>) -> Vec<Row> {
    let mut rows: Vec<Row> = REMOTE_SERVICES.iter().map(|s| Row::new(s)).collect();
    let node_id = node_id.and_then(canonical_node_id);
    let Some(node_id) = node_id.as_deref() else {
        rows.iter_mut().for_each(|r| r.set("reason", "node_identity_unavailable"));
        return rows;
    };
    rows.iter_mut().for_each(|r| r.set("node_id", node_id));
    let record = read_record(dirs);
    let Some(record) = record else {
        let (state, why) = missing_record(&dirs.record());
        rows.iter_mut().for_each(|r| {
            r.set("state", state);
            r.set("reason", why);
        });
        return rows;
    };
    if record.get("overlay_name").and_then(Value::as_str) != Some(control_plane::overlay_name(node_id).as_str()) {
        rows.iter_mut().for_each(|r| r.set("reason", "remote_node_binding_unverified"));
        return rows;
    }
    let dns_name = match record.get("dns_name").and_then(Value::as_str) {
        Some(name) if valid_dns_name(name) => name.to_string(),
        _ => {
            rows.iter_mut().for_each(|r| r.set("reason", "remote_settings_unavailable"));
            return rows;
        }
    };
    let issuer = overlay_issuer(dirs, &dns_name);
    rows[0].update(metadata(issuer.as_deref(), issuer.as_deref(), &[], "local_trust_anchor"));
    rows[1].update(control_plane_row(dirs, &record, &dns_name, issuer.as_deref()));
    let relay = match record.get("relay_name") {
        None | Some(Value::Null) => {
            let certificate = read_certificate(&ca::leaf_files(dirs, "relay").0);
            metadata(certificate.as_deref(), issuer.as_deref(), &[&dns_name], "locally_issued")
        }
        Some(Value::String(relay)) if valid_dns_name(relay) && valid_relay_name(relay, &dns_name) => {
            let path = public_cert::files(dirs, relay, false).0;
            let pushed = record.get("relay_pushed").and_then(Value::as_str).map(str::to_string);
            public_metadata(&path, relay, Expected::Value(pushed), "last_verified_push")
        }
        Some(_) => reason("remote_settings_unavailable"),
    };
    rows[2].update(relay);
    rows
}

/// `remote.json` when it is an object with a box name (`RemoteSettings.read`).
fn read_record(dirs: &RemoteDirs) -> Option<Value> {
    let value = ragon_supervisor::json::parse(&fs::read_to_string(dirs.record()).ok()?).ok()?;
    let named = value.get("dns_name").is_some_and(truthy);
    (matches!(value, Value::Object(_)) && named).then_some(value)
}

/// Python's truth of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => *n != 0.0,
        Value::Precise(_) => true,
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn missing_record(path: &Path) -> (&'static str, &'static str) {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => ("not_configured", "remote_access_not_configured"),
        _ => ("unavailable", "remote_settings_unavailable"),
    }
}

fn control_plane_row(dirs: &RemoteDirs, record: &Value, dns_name: &str, issuer: Option<&[u8]>) -> Row {
    if matches!(record.get("box_only"), Some(Value::Bool(true))) {
        let mut row = Row::default();
        row.set("state", "not_configured");
        row.set("reason", "control_plane_not_configured");
        return row;
    }
    let path = public_cert::served_files(dirs).0;
    match record.get("public_certificate") {
        Some(Value::Bool(true)) => {
            let cached = public_cert::files(dirs, dns_name, false).0;
            public_metadata(&path, dns_name, Expected::File(cached), "configured_listener_file")
        }
        None | Some(Value::Null) | Some(Value::Bool(false)) => {
            let certificate = read_certificate(&path);
            metadata(certificate.as_deref(), issuer, &[dns_name], "configured_listener_file")
        }
        Some(_) => reason("remote_settings_unavailable"),
    }
}

/// A DNS name of at most 253 characters whose labels are letters, digits and inner hyphens.
pub fn valid_dns_name(name: &str) -> bool {
    crate::box_deploy::valid_dns_name(name)
}

fn valid_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    (1..=63).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

/// `RemoteRelayCertificate.valid_name`: a name with a parent domain that is not the box's.
pub fn valid_relay_name(relay_name: &str, dns_name: &str) -> bool {
    relay_name != dns_name
        && relay_name.len() <= MAX_NAME
        && relay_name.split('.').count() >= 3
        && relay_name.split('.').all(valid_label)
}

/// The node's CA (DER) when it may sign the box's name: its name constraints critical, naming the
/// box in a permitted subtree and in no excluded one.
fn overlay_issuer(dirs: &RemoteDirs, dns_name: &str) -> Option<Vec<u8>> {
    if !ca::permits(dirs, dns_name) {
        return None;
    }
    let der = read_certificate(&ca::ca_certificate(dirs))?;
    let issuer = parse_exact(&der)?;
    let constraints = issuer.name_constraints().ok()??;
    let matches = |subtrees: &Option<Vec<x509_parser::extensions::GeneralSubtree>>| {
        subtrees.iter().flatten().any(|subtree| match subtree.base {
            GeneralName::DNSName(entry) => {
                ca::in_scope(dns_name, entry)
                    && !(entry.starts_with('.') && dns_name.eq_ignore_ascii_case(&entry[1..]))
            }
            _ => false,
        })
    };
    (constraints.critical && matches(&constraints.value.permitted_subtrees) && !matches(&constraints.value.excluded_subtrees))
        .then_some(der)
}

/// The first certificate of a PEM file, as DER; None unless every block of the file reads
/// ([`pem_certificates`]).
fn read_certificate(path: &Path) -> Option<Vec<u8>> {
    pem_certificates(&fs::read(path).ok()?)?.into_iter().next()
}

/// Every certificate of a PEM text, as DER, failing closed: None when any PEM block is malformed,
/// any certificate does not parse or has bytes after its DER, or there is none (as
/// `x509.load_pem_x509_certificates` raises).
fn pem_certificates(pem: &[u8]) -> Option<Vec<Vec<u8>>> {
    let blocks: Vec<x509_parser::pem::Pem> = x509_parser::pem::Pem::iter_from_buffer(pem).collect::<Result<_, _>>().ok()?;
    let ders: Vec<Vec<u8>> = blocks.into_iter().filter(|b| b.label == "CERTIFICATE").map(|b| b.contents).collect();
    (!ders.is_empty() && ders.iter().all(|der| parse_exact(der).is_some())).then_some(ders)
}

/// A certificate whose DER is exactly one certificate (no trailing bytes, which the fingerprint
/// would otherwise cover).
fn parse_exact(der: &[u8]) -> Option<X509Certificate<'_>> {
    match X509Certificate::from_der(der) {
        Ok((rest, certificate)) if rest.is_empty() => Some(certificate),
        _ => None,
    }
}

fn metadata(certificate: Option<&[u8]>, issuer: Option<&[u8]>, names: &[&str], evidence: &str) -> Row {
    match (certificate, issuer) {
        (Some(certificate), Some(issuer)) => verified_row(certificate, issuer, names, evidence),
        _ => reason("certificate_unverified"),
    }
}

/// What a public certificate must be: the one in a file (its fingerprint), or a recorded one.
enum Expected {
    File(PathBuf),
    Value(Option<String>),
}

fn public_metadata(path: &Path, name: &str, expected: Expected, evidence: &str) -> Row {
    let expected = match expected {
        Expected::File(file) => public_cert::fingerprint_file(&file),
        Expected::Value(value) => value,
    };
    let Some(chain) = fs::read(path).ok().and_then(|pem| pem_certificates(&pem)) else {
        return reason("certificate_unverified");
    };
    if chain.len() < 2 || Some(fingerprint(&chain[0])) != expected {
        return reason("public_certificate_binding_unverified");
    }
    verified_row(&chain[0], &chain[1], &[name], evidence)
}

fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|b| format!("{b:02x}")).collect()
}

fn verified_row(certificate_der: &[u8], issuer_der: &[u8], names: &[&str], evidence: &str) -> Row {
    let unverified = || reason("certificate_unverified");
    let (Some(certificate), Some(issuer)) = (parse_exact(certificate_der), parse_exact(issuer_der)) else {
        return unverified();
    };
    if !directly_issued_by(&certificate, &issuer) {
        return unverified();
    }
    match issuer.basic_constraints() {
        Ok(Some(constraints)) if constraints.value.ca => {}
        _ => return unverified(),
    }
    if !names.is_empty() {
        let Ok(Some(san)) = certificate.subject_alternative_name() else { return unverified() };
        let dns: Vec<String> = san
            .value
            .general_names
            .iter()
            .filter_map(|n| match n {
                GeneralName::DNSName(d) => Some(d.to_ascii_lowercase()),
                _ => None,
            })
            .collect();
        if names.iter().any(|n| !dns.contains(&n.to_ascii_lowercase())) {
            return reason("certificate_name_unverified");
        }
    }
    let mut row = Row::default();
    row.set("state", "available");
    row.set("evidence", evidence);
    row.set("expires_at", &iso_utc(certificate.validity().not_after.timestamp()));
    row.set("fingerprint", &fingerprint(certificate_der));
    row.set("issuer_fingerprint", &fingerprint(issuer_der));
    row
}

/// `verify_directly_issued_by`: the issuer's subject is the certificate's issuer and its key
/// signed the certificate.
fn directly_issued_by(certificate: &X509Certificate<'_>, issuer: &X509Certificate<'_>) -> bool {
    if certificate.issuer().as_raw() != issuer.subject().as_raw() {
        return false;
    }
    let key = issuer.public_key();
    let key_bytes: &[u8] = &key.subject_public_key.data;
    let ec = key.algorithm.algorithm.to_id_string() == "1.2.840.10045.2.1";
    let rsa = key.algorithm.algorithm.to_id_string() == "1.2.840.113549.1.1.1";
    // An uncompressed EC point is 65 bytes on P-256 and 97 on P-384.
    let (p256, p384) = (ec && key_bytes.len() == 65, ec && key_bytes.len() == 97);
    let algorithm: &'static dyn VerificationAlgorithm = match certificate.signature_algorithm.algorithm.to_id_string().as_str() {
        "1.2.840.10045.4.3.2" if p256 => &signature::ECDSA_P256_SHA256_ASN1,
        "1.2.840.10045.4.3.2" if p384 => &signature::ECDSA_P384_SHA256_ASN1,
        "1.2.840.10045.4.3.3" if p256 => &signature::ECDSA_P256_SHA384_ASN1,
        "1.2.840.10045.4.3.3" if p384 => &signature::ECDSA_P384_SHA384_ASN1,
        "1.2.840.113549.1.1.11" if rsa => &signature::RSA_PKCS1_2048_8192_SHA256,
        "1.2.840.113549.1.1.12" if rsa => &signature::RSA_PKCS1_2048_8192_SHA384,
        "1.2.840.113549.1.1.13" if rsa => &signature::RSA_PKCS1_2048_8192_SHA512,
        _ => return false,
    };
    UnparsedPublicKey::new(algorithm, key_bytes)
        .verify(certificate.tbs_certificate.as_ref(), &certificate.signature_value.data)
        .is_ok()
}

/// `datetime.isoformat()` of a UTC time: `2027-03-15T12:00:00+00:00`.
fn iso_utc(seconds: i64) -> String {
    match time::OffsetDateTime::from_unix_timestamp(seconds) {
        Ok(t) => format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+00:00",
            t.year(),
            u8::from(t.month()),
            t.day(),
            t.hour(),
            t.minute(),
            t.second()
        ),
        Err(_) => String::new(),
    }
}

#[cfg(test)]
#[path = "inventory_tests.rs"]
mod tests;
