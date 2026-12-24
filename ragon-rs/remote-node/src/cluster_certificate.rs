//! The node's half of its cluster certificate, on a node without Python (macOS, Windows): it makes
//! the key, asks, and installs the answer (FRONTDOOR R35, R39).
//!
//! The rules are those of the Linux node (dreamference/node/node_certificate_receiver.py), word for
//! word in what a refusal says: tests/test_cluster_certificates.py runs the same tests, with the
//! same primary, against both. No `openssl` is needed: `rcgen` on aws-lc-rs makes the key (EC
//! P-256) and the request.
//!
//! The key never leaves the node. More than one machine may hold a pairing key of this node, so an
//! installing request must be signed with the Admin key of the one primary this node follows
//! ([`crate::primary_pin`]).

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use aws_lc_rs::digest::{SHA256, digest};
use ragon_supervisor::json::{self, Value};
use ragon_supervisor::private_file;
use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair, PKCS_ECDSA_P256_SHA256, PublicKeyData};
use x509_parser::certificate::X509Certificate;
use x509_parser::extensions::GeneralName;
use x509_parser::pem::Pem;
use x509_parser::prelude::FromDer;
use x509_parser::revocation_list::CertificateRevocationList;

use crate::primary_only::{Places, publish};
use crate::primary_pin::{self, Pin};

pub const READ_OPERATION: &str = "certificate-read";
pub const INSTALL_OPERATION: &str = "certificate-install";
/// The operations of `serve-job` this module answers; neither takes an argument.
pub const OPERATIONS: [&str; 2] = [READ_OPERATION, INSTALL_OPERATION];
pub const NODE_FILE: &str = "node.pem";
pub const TRUST_FILE: &str = "trust.pem";
pub(crate) const PENDING_KEY: &str = "node.key";
const PURPOSE: &str = "ragon-cluster-certificate-v1";
const ISSUER: &str = "ragon-primary";
/// The name in a node's certificate is made from its id, not from its address, which may change.
const NODE_SUFFIX: &str = ".node.ragon.internal";
const MAX_LABEL: usize = 63;
pub const MAX_BYTES: u64 = 4 * 1024 * 1024;
const CERTIFICATE_LABEL: &str = "CERTIFICATE";
const CERTIFICATE_BEGIN: &str = "-----BEGIN CERTIFICATE-----";
const CERTIFICATE_END: &str = "-----END CERTIFICATE-----";
const CRL_LABEL: &str = "X509 CRL";
const CRL_BEGIN: &str = "-----BEGIN X509 CRL-----";
/// A node paired before the pin was kept has none; pairing it again pins its primary.
fn no_primary(node_id: Option<&str>) -> String {
    format!("this node follows no primary: add the node again on the primary with `ragon-admin node add {}`", node_id.unwrap_or("<name>"))
}
const NOT_A_TRUST: &str = "the trust is not an authority and its list";

/// The folder of the certificates below an account's home, as on Linux.
pub fn directory(home: &Path) -> PathBuf {
    home.join(".local").join("share").join("dreamference").join("cluster-tls")
}

/// The name in a node's certificate; None for an id that cannot be a DNS label.
pub fn node_name(node_id: &str) -> Option<String> {
    let plain = node_id.len() <= MAX_LABEL
        && node_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && node_id.bytes().any(|b| b != b'-')
        && !node_id.starts_with('-')
        && !node_id.ends_with('-');
    plain.then(|| format!("{node_id}{NODE_SUFFIX}"))
}

/// The digest the primary signs over what it sends: SHA-256 of Python's
/// `json.dumps([certificate, trust])`. None for text that is not ASCII, which no PEM is.
pub fn sent_digest(certificate: &str, trust: &str) -> Option<String> {
    if !certificate.is_ascii() || !trust.is_ascii() {
        return None;
    }
    let text = format!("[{}, {}]", Value::str(certificate).to_json(), Value::str(trust).to_json());
    Some(digest(&SHA256, text.as_bytes()).as_ref().iter().map(|byte| format!("{byte:02x}")).collect())
}

/// The authority's certificate and its revocation list (DER), checked against each other.
pub(crate) struct Trust {
    pub authority: Vec<u8>,
    pub list: Vec<u8>,
}

impl Trust {
    /// Reads a trust file: one authority, then the list this authority signed.
    pub fn parse(text: &str) -> Result<Trust, String> {
        Trust::blocks(text).ok_or_else(|| NOT_A_TRUST.to_string())
    }

    fn blocks(text: &str) -> Option<Trust> {
        let start = text.is_ascii().then(|| text.find(CRL_BEGIN))??;
        let mut authorities = blocks(&text[..start], CERTIFICATE_LABEL)?;
        let list = blocks(&text[start..], CRL_LABEL)?.into_iter().next()?;
        let authority = authorities.pop()?;
        {
            let (_, issuer) = X509Certificate::from_der(&authority).ok()?;
            let (_, revoked) = CertificateRevocationList::from_der(&list).ok()?;
            let sound = authorities.is_empty()
                && issuer.is_ca()
                && revoked.issuer().as_raw() == issuer.subject().as_raw()
                && revoked.crl_number().is_some()
                && revoked.verify_signature(issuer.public_key()).is_ok();
            sound.then_some(())?;
        }
        Some(Trust { authority, list })
    }

    /// Whether `held` is an earlier authority's file, or this one's with a list no later than ours.
    fn may_replace(&self, held: &Trust) -> bool {
        let read = |trust: &Trust| -> Option<(Vec<u8>, Vec<u8>)> {
            let (_, authority) = X509Certificate::from_der(&trust.authority).ok()?;
            let (_, list) = CertificateRevocationList::from_der(&trust.list).ok()?;
            Some((authority.public_key().raw.to_vec(), list.crl_number()?.to_bytes_be()))
        };
        let (Some((key, number)), Some((held_key, held_number))) = (read(self), read(held)) else { return false };
        // Big-endian without leading zeros: a longer number is a larger one.
        key != held_key || (number.len(), &number) >= (held_number.len(), &held_number)
    }
}

/// The DER of each PEM block in `text`; None when one is damaged or is not a `label`.
fn blocks(text: &str, label: &str) -> Option<Vec<Vec<u8>>> {
    Pem::iter_from_buffer(text.as_bytes())
        .map(|block| block.ok().filter(|block| block.label == label).map(|block| block.contents))
        .collect()
}

/// The first certificate in `text`, as PEM; the text around it (a key) is left out.
fn certificate_in(text: &str) -> Option<&str> {
    let from = &text[text.find(CERTIFICATE_BEGIN)?..];
    Some(&from[..from.find(CERTIFICATE_END)? + CERTIFICATE_END.len()])
}

fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs() as i64)
}

/// `rcgen` ends lines with CRLF on Windows; these files read the same on every platform.
fn unix_lines(pem: &str) -> String {
    pem.replace("\r\n", "\n")
}

/// Checks that a certificate is `node_id`'s, from this authority, valid and not revoked; its
/// public key (the point).
fn check(certificate: &str, trust: &Trust, node_id: &str) -> Result<Vec<u8>, String> {
    const STRANGER: &str = "the certificate is not from this authority";
    let der = certificate_in(certificate)
        .filter(|_| certificate.is_ascii())
        .and_then(|pem| blocks(pem, CERTIFICATE_LABEL)?.into_iter().next())
        .ok_or(STRANGER)?;
    let (_, leaf) = X509Certificate::from_der(&der).map_err(|_| STRANGER)?;
    let (_, authority) = X509Certificate::from_der(&trust.authority).map_err(|_| STRANGER)?;
    let (_, revoked) = CertificateRevocationList::from_der(&trust.list).map_err(|_| STRANGER)?;
    if leaf.issuer().as_raw() != authority.subject().as_raw() || leaf.verify_signature(Some(authority.public_key())).is_err() {
        return Err(STRANGER.into());
    }
    let (Ok(Some(names)), Ok(Some(usage))) = (leaf.subject_alternative_name(), leaf.extended_key_usage()) else {
        return Err(STRANGER.into());
    };
    let names: Vec<&str> = names.value.general_names.iter().filter_map(|name| if let GeneralName::DNSName(name) = name { Some(*name) } else { None }).collect();
    if names != [node_name(node_id).ok_or_else(|| format!("not a node id: {node_id:?}"))?] {
        return Err("the certificate is for another node".into());
    }
    let usage = usage.value;
    let more = usage.any || usage.client_auth || usage.code_signing || usage.email_protection || usage.time_stamping || usage.ocsp_signing;
    if !usage.server_auth || more || !usage.other.is_empty() {
        return Err("the certificate is not a node's".into());
    }
    if revoked.iter_revoked_certificates().any(|row| row.user_certificate == leaf.tbs_certificate.serial) {
        return Err("the certificate is revoked".into());
    }
    if leaf.validity().not_after.timestamp() <= unix_now() {
        return Err("the certificate has expired".into());
    }
    Ok(leaf.public_key().subject_public_key.data.to_vec())
}

/// This node's certificate files, its id and the pin of its primary.
pub struct ClusterNode {
    folder: PathBuf,
    pin: PathBuf,
    node_id: Option<String>,
    /// Where the other accounts of this machine read whom the node serves alone.
    told: Option<Places>,
}

impl ClusterNode {
    /// The node whose files are the account's with this `home`.
    pub fn new(home: &Path, node_id: Option<String>) -> ClusterNode {
        ClusterNode { folder: directory(home), pin: primary_pin::path(home), node_id, told: None }
    }

    /// Says in the service's `places` that the node is closed ([`publish`]) before a
    /// certificate closes it.
    pub(crate) fn told_in(self, places: &Places) -> ClusterNode {
        ClusterNode { told: Some(places.clone()), ..self }
    }

    /// Without this a program of another account would go on serving the network, so there is no
    /// certificate without it.
    fn tell_first(&self) -> Result<(), String> {
        let Some(places) = &self.told else { return Ok(()) };
        // A pairing that is taken over gets its pin after the certificate.
        let primary = Pin::read(&self.pin).map(|pin| pin.map(|pin| pin.primary).unwrap_or_default());
        publish(places, Some(&primary)).map_err(|error| format!("the other accounts of this machine cannot be told that it is closed: {error}"))
    }

    /// The request a pairing sends along with its proof.
    ///
    /// # Errors
    /// The key could not be made or kept.
    pub fn certificate_request(&self) -> Result<String, String> {
        let _lock = self.lock()?;
        self.request()
    }

    /// Deletes what a former primary gave this node, which follows nobody now. A key alone stays: a
    /// pairing makes it for its own request before it pins its primary.
    ///
    /// # Errors
    /// The certificate could not be deleted.
    pub(crate) fn forget_former(&self) -> Result<(), String> {
        let _lock = self.lock()?;
        self.remove_former()
    }

    fn remove_former(&self) -> Result<(), String> {
        match fs::symlink_metadata(self.folder.join(NODE_FILE)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            _ => self.remove(),
        }
    }

    /// Installs the certificate a primary answered a pairing with. The caller had this answer from
    /// the primary itself, over the connection verified under its CA; what the certificate and the
    /// trust must be is checked here as for every other install.
    ///
    /// # Errors
    /// The certificate or the trust is refused, or could not be written.
    pub fn install_paired(&self, certificate: &str, trust: &str) -> Result<(), String> {
        let _lock = self.lock()?;
        self.install(certificate, trust)
    }

    /// Answers one of [`OPERATIONS`] over the pairing's SSH connection: 0 when done, 1 when refused
    /// (the reason goes to `err`), 2 for any other operation.
    pub fn serve(&self, operation: &str, source: &mut dyn Read, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
        let answer = match operation {
            READ_OPERATION => self.lock().and_then(|_lock| self.read()),
            INSTALL_OPERATION => self.receive(source).map(|()| "installed".to_string()),
            _ => return 2,
        };
        let written = answer.and_then(|line| writeln!(out, "{line}").and_then(|()| out.flush()).map_err(|error| error.to_string()));
        match written {
            Ok(()) => 0,
            Err(reason) => {
                let _ = writeln!(err, "The certificate was not installed: {reason}");
                1
            }
        }
    }

    /// The request, and the certificate and trust in use (empty when there is none), as JSON.
    fn read(&self) -> Result<String, String> {
        let held = || -> Option<(String, String)> {
            let own = fs::read_to_string(self.folder.join(NODE_FILE)).ok()?;
            Some((format!("{}\n", certificate_in(&own)?), fs::read_to_string(self.folder.join(TRUST_FILE)).ok()?))
        };
        let (certificate, trust) = held().unwrap_or_default();
        let fields = [("request", self.request()?), ("certificate", certificate), ("trust", trust)];
        Ok(Value::Object(fields.into_iter().map(|(name, text)| (name.to_string(), Value::str(text))).collect()).to_json())
    }

    /// This node's certificate request; one pending key is kept until it is answered.
    fn request(&self) -> Result<String, String> {
        if Pin::read(&self.pin) == Ok(None) {
            self.remove_former()?; // The next primary gets a key of its own.
        }
        let key = match self.pending_key() {
            Some(key) => key,
            None => {
                let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(|error| error.to_string())?;
                self.write(PENDING_KEY, &unix_lines(&key.serialize_pem()))?;
                key
            }
        };
        // The authority sets every name itself; it takes the public key only.
        let mut params = CertificateParams::default();
        params.distinguished_name = DistinguishedName::new();
        params.distinguished_name.push(DnType::CommonName, "ragon");
        let request = params.serialize_request(&key).and_then(|request| request.pem()).map_err(|error| error.to_string())?;
        Ok(unix_lines(&request))
    }

    fn pending_key(&self) -> Option<KeyPair> {
        let key = KeyPair::from_pem(&fs::read_to_string(self.folder.join(PENDING_KEY)).ok()?).ok()?;
        key.is_compatible(&PKCS_ECDSA_P256_SHA256).then_some(key)
    }

    fn receive(&self, source: &mut dyn Read) -> Result<(), String> {
        let mut text = String::new();
        source.take(MAX_BYTES).read_to_string(&mut text).map_err(|error| error.to_string())?;
        let sent = json::parse(&text)?;
        let field = |name: &str| sent.get(name).and_then(Value::as_str).ok_or("malformed request");
        let (token, certificate, trust) = (field("token")?, field("certificate")?, field("trust")?);
        // Asked under the lock: a pin that is replaced meanwhile takes this certificate along.
        let _lock = self.lock()?;
        self.authorised(token, certificate, trust)?;
        self.install(certificate, trust)?;
        primary_pin::mark_withdrawn(&self.pin, certificate.is_empty() && trust.is_empty())
    }

    /// Installs what another account held for this node until now: the key and its certificate
    /// (`node.pem`), and the trust.
    ///
    /// # Errors
    /// As for every other install; the key is not kept then.
    pub(crate) fn take_over(&self, own: &str, trust: &str) -> Result<(), String> {
        let certificate = certificate_in(own).ok_or("there is no certificate")?;
        let _lock = self.lock()?;
        self.write(PENDING_KEY, own.split(CERTIFICATE_BEGIN).next().unwrap_or_default())?;
        self.install(&format!("{certificate}\n"), trust).inspect_err(|_| {
            let _ = fs::remove_file(self.folder.join(PENDING_KEY));
        })
    }

    /// One `serve-job` process at a time reads or writes the certificate files: two installs never
    /// both compare with the same list, nor two requests make two keys. The lock is beside the
    /// folder, which holds certificate files only.
    fn lock(&self) -> Result<fs::File, String> {
        primary_pin::lock(&self.folder.with_extension("lock")).map_err(|error| format!("could not lock the certificate files: {error}"))
    }

    /// Checks that the one primary this node follows signed exactly this answer, for this node.
    fn authorised(&self, token: &str, certificate: &str, trust: &str) -> Result<(), String> {
        let pin = Pin::read(&self.pin)?.ok_or_else(|| no_primary(self.node_id.as_deref()))?;
        let claims = pin.claims(token).unwrap_or(Value::Null);
        let says = |name: &str, wanted: &str| claims.get(name).and_then(Value::as_str) == Some(wanted);
        let signed = says("iss", ISSUER)
            && says("purpose", PURPOSE)
            && self.node_id.as_deref().is_some_and(|id| says("node", id))
            && (pin.primary.is_empty() || says("primary", &pin.primary))
            && sent_digest(certificate, trust).is_some_and(|digest| says("digest", &digest));
        if !signed {
            return Err("the request is not signed by this node's primary".into());
        }
        if claims.get("exp").and_then(Value::as_u64).is_none_or(|end| end <= unix_now() as u64) {
            return Err("the request has expired; check both clocks".into());
        }
        Ok(())
    }

    /// Checks and installs the certificate (empty: the one in use stays) and the trust; changes
    /// nothing when one is refused. The trust is written first, so that an interrupted install
    /// never leaves a new certificate with older trust. Both are empty when the primary detaches
    /// this node.
    fn install(&self, certificate: &str, trust: &str) -> Result<(), String> {
        if certificate.is_empty() && trust.is_empty() {
            return self.remove();
        }
        let node_id = self.node_id.as_deref().ok_or("this node has no id")?;
        let sent = Trust::parse(trust)?;
        // A list from before a revocation would accept the revoked certificate again.
        let held = fs::read_to_string(self.folder.join(TRUST_FILE)).ok().and_then(|text| Trust::parse(&text).ok());
        if held.is_some_and(|held| !sent.may_replace(&held)) {
            return Err("the revocation list is older than the one in use".into());
        }
        let own_file = if certificate.is_empty() {
            let own = fs::read_to_string(self.folder.join(NODE_FILE)).map_err(|error| format!("{NODE_FILE}: {error}"))?;
            check(&own, &sent, node_id)?;
            None
        } else {
            let public = check(certificate, &sent, node_id)?;
            let key = self.pending_key().ok_or("no request is waiting for an answer")?;
            if key.der_bytes() != public {
                return Err("the certificate is for another key".into());
            }
            Some(format!("{}{certificate}", unix_lines(&key.serialize_pem())))
        };
        self.tell_first()?;
        self.write(TRUST_FILE, trust)?;
        if let Some(own_file) = own_file {
            self.write(NODE_FILE, &own_file)?;
            let _ = fs::remove_file(self.folder.join(PENDING_KEY));
        }
        Ok(())
    }

    /// Deletes this node's certificate and keys. The trust stays, as on Linux: it is no secret, and
    /// its revocation list may not be replaced by an older one at the next pairing. The key goes
    /// first: while the certificate is here, a removal that was cut off is done again.
    fn remove(&self) -> Result<(), String> {
        for name in [PENDING_KEY, NODE_FILE] {
            match fs::remove_file(self.folder.join(name)) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(format!("could not delete {name}: {error}")),
                _ => {}
            }
        }
        Ok(())
    }

    fn write(&self, name: &str, text: &str) -> Result<(), String> {
        private_file::write(&self.folder.join(name), text.as_bytes()).map_err(|error| format!("could not write {name}: {error}"))
    }
}
