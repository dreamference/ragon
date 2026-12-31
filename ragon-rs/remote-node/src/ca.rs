//! The node's own certificate authority (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §2, §4.1), in
//! Rust: the port of dreamference/remote/remote_certificate_authority.py, which runs `openssl`, for
//! a node that has neither Python nor `openssl` (the Windows node first, owner answers Q1, Q77).
//!
//! Made once by `remote setup`. The control plane's certificate and the relay's are issued from it,
//! and every enrolled client installs its certificate in the system trust store, the only store
//! NetBird's client reads. A root in a system store could vouch for any site, so this one is
//! name-constrained: it may sign only the control plane's host and the relay's (from 0.9.11, row R17
//! M1; the scope and the overlay's domain are no longer permitted). A client's TLS stack refuses a certificate it signed
//! for anything else, so a stolen CA key cannot impersonate another site to an enrolled machine.
//!
//! Kept exactly as the Linux design: EC P-256 keys (PKCS#8 PEM, as `openssl req -newkey` writes
//! them), the CA `/O=Ragon/CN=Ragon node CA` for 3650 days with critical `basicConstraints`
//! `CA:TRUE, pathlen:0`, critical `keyUsage keyCertSign, cRLSign` and critical `nameConstraints`;
//! leaves `/O=Ragon/CN=<first name>` for 825 days with the names as DNS SANs, `serverAuth`,
//! critical `keyUsage digitalSignature` and critical `CA:FALSE`; the same files under the remote
//! state folder (`ca/ca.crt`, `ca/ca.key`, `certs/<label>.crt`, `certs/<label>.key`). A new leaf is
//! made beside the pair in use and replaces it only once signed. What `openssl` left beside them
//! and nothing reads (`certs/<label>.csr`, `certs/<label>.ext`, `ca/ca.srl`) is not written.
//!
//! Key files are created 0600 in 0700 folders on Unix. On Windows the state folder is the
//! `netbird` sidecar's private data folder, closed by the elevated installer (interface I2): this
//! module sets no ACL of its own and refuses to create that folder itself, so a key is never
//! written under a folder that only inherits the node root's wider access (`ca/` and `certs/` are
//! made inside it and inherit its protection).
//!
//! The CA's key must be the key of its certificate: a pair that does not match is refused before
//! anything is signed (the Linux `openssl x509 -CA -CAkey` refuses it the same way). Issuing is
//! serialised by a lock file (`ca/issue.lock`), and a pair whose publication was interrupted
//! (the key replaced, the certificate not) is completed or replaced on the next call, never kept.

use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose,
    GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose, NameConstraints, SanType,
    PKCS_ECDSA_P256_SHA256,
};
use x509_parser::extensions::GeneralName;
use x509_parser::prelude::{FromDer, X509Certificate};

use crate::paths::RemoteDirs;

/// How long the CA is valid, in days (`CA_DAYS` of the Python).
pub const CA_DAYS: u64 = 3650;
/// How long a server certificate is valid: the ceiling Apple's and the browsers' stores accept.
pub const LEAF_DAYS: u64 = 825;
/// The CA's subject, organisation then common name, as `-subj /O=Ragon/CN=Ragon node CA`.
pub const CA_ORGANISATION: &str = "Ragon";
pub const CA_COMMON_NAME: &str = "Ragon node CA";
/// A name of this many labels or more gets its parent as the default scope.
const SCOPE_PARENT_MIN_LABELS: usize = 3;
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// The renewal horizon of the Linux `ensure_certificate` (its default `days=60`): callers pass
/// this to [`ensure_certificate`].
pub const RENEW_BEFORE_DAYS: u64 = 60;
/// How often a replacement blocked by another process (Windows sharing violation) is retried.
const RENAME_TRIES: u32 = 20;
const RENAME_PAUSE: Duration = Duration::from_millis(100);

/// What went wrong, without any key material in the text.
#[derive(Debug)]
pub enum CaError {
    /// A file could not be read or written.
    Io(String),
    /// A certificate or key could not be made, read or signed.
    Certificate(String),
}

impl fmt::Display for CaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CaError::Io(why) | CaError::Certificate(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for CaError {}

/// The CA's folder, `<state>/ca`.
pub fn ca_dir(dirs: &RemoteDirs) -> PathBuf {
    dirs.state.join("ca")
}

/// The CA's certificate, the one file clients install.
pub fn ca_certificate(dirs: &RemoteDirs) -> PathBuf {
    ca_dir(dirs).join("ca.crt")
}

/// The CA's private key; it never leaves the node.
pub fn ca_key(dirs: &RemoteDirs) -> PathBuf {
    ca_dir(dirs).join("ca.key")
}

/// The issued certificates' folder, `<state>/certs`.
pub fn certs_dir(dirs: &RemoteDirs) -> PathBuf {
    dirs.state.join("certs")
}

/// A server certificate and its key under `certs/` (`control-plane`, `relay`, `matrix`).
pub fn leaf_files(dirs: &RemoteDirs, label: &str) -> (PathBuf, PathBuf) {
    let folder = certs_dir(dirs);
    (folder.join(format!("{label}.crt")), folder.join(format!("{label}.key")))
}

/// The domain a new CA may sign under, for a box name (`RemoteSettings.default_ca_scope`): its
/// parent domain for a name of three labels or more, else the name itself.
pub fn default_ca_scope(dns_name: &str) -> String {
    let name = dns_name.trim_matches('.').to_ascii_lowercase();
    let labels: Vec<&str> = name.split('.').collect();
    if labels.len() >= SCOPE_PARENT_MIN_LABELS { labels[1..].join(".") } else { labels.join(".") }
}

/// Whether a name lies in a scope: the domain itself or a name under it
/// (`RemoteSettings.in_scope`).
pub fn in_scope(dns_name: &str, scope: &str) -> bool {
    let name = dns_name.trim_matches('.').to_ascii_lowercase();
    let base = scope.trim_matches('.').to_ascii_lowercase();
    name == base || name.ends_with(&format!(".{base}"))
}

/// The names a new CA permits (`constraints` of the Python): exactly the control plane's host and
/// the relay's, no scope, no overlay domain (spec §4.1, row R17 M1). A CA in a client's system store
/// is then good for those two hosts and their subtrees, never for an overlay name.
pub fn permitted_for(hosts: &[&str]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for host in hosts {
        let host = host.trim_matches('.').to_ascii_lowercase();
        if !names.contains(&host) {
            names.push(host);
        }
    }
    names
}

/// Makes the CA if there is none. An existing CA is kept, whatever it was made for: `remote setup`
/// checks that first ([`permits`]).
pub fn ensure(dirs: &RemoteDirs, hosts: &[&str]) -> Result<(), CaError> {
    ensure_at(dirs, hosts, SystemTime::now())
}

/// [`ensure`] at a given time (for the tests).
pub fn ensure_at(dirs: &RemoteDirs, hosts: &[&str], now: SystemTime) -> Result<(), CaError> {
    let (certificate, key) = (ca_certificate(dirs), ca_key(dirs));
    if certificate.is_file() && key.is_file() {
        recover_ca(dirs)?;
        if !left_unfinished(dirs) {
            return Ok(());
        }
    }
    private_folder(&dirs.state, &ca_dir(dirs))?;
    let _lock = issue_lock(dirs)?;
    if certificate.is_file() && key.is_file() && !left_unfinished(dirs) {
        return Ok(());
    }
    let (key_pem, certificate_pem) = make_ca(hosts, now)?;
    write_private(&key, key_pem.as_bytes())?;
    // A key without its certificate would not issue: leave neither behind.
    write_public(&certificate, certificate_pem.as_bytes()).inspect_err(|_| {
        let _ = fs::remove_file(&key);
    })
}

/// Whether the CA is what an interrupted first setup left: its certificate file is read and holds
/// no whole certificate, and nothing was issued under it, so no client can trust it.
fn left_unfinished(dirs: &RemoteDirs) -> bool {
    const END: &[u8] = b"-----END CERTIFICATE-----";
    let Ok(pem) = fs::read(ca_certificate(dirs)) else { return false };
    let whole = pem.windows(END.len()).any(|bytes| bytes == END)
        && pem_der(&pem, "CERTIFICATE").is_some_and(|der| X509Certificate::from_der(&der).is_ok());
    !whole && issued_nothing(dirs)
}

/// Whether the folder of the node's certificates holds none; false when it cannot be listed.
fn issued_nothing(dirs: &RemoteDirs) -> bool {
    match fs::read_dir(certs_dir(dirs)) {
        Ok(mut entries) => entries.all(|entry| {
            entry.is_ok_and(|entry| entry.path().extension().is_none_or(|extension| extension != "crt"))
        }),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

/// A new CA's key and certificate (PEM), constrained to `hosts`.
fn make_ca(hosts: &[&str], now: SystemTime) -> Result<(String, String), CaError> {
    let signing_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
        .map_err(|e| CaError::Certificate(format!("could not make the node CA's key: {e}")))?;
    let mut params = CertificateParams::default();
    params.distinguished_name = subject(CA_COMMON_NAME);
    params.not_before = at(now);
    params.not_after = at(now + DAY * CA_DAYS as u32);
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params.name_constraints = Some(NameConstraints {
        permitted_subtrees: permitted_for(hosts).into_iter().map(GeneralSubtree::DnsName).collect(),
        excluded_subtrees: Vec::new(),
    });
    let made = params
        .self_signed(&signing_key)
        .map_err(|e| CaError::Certificate(format!("could not make the node's CA: {e}")))?;
    Ok((signing_key.serialize_pem(), made.pem()))
}

/// The names the CA's `nameConstraints` permit, lower-case, from its PEM. None when the
/// certificate cannot be read or has no such extension.
pub fn permitted_names(certificate_pem: &[u8]) -> Option<Vec<String>> {
    let der = pem_der(certificate_pem, "CERTIFICATE")?;
    let (_, certificate) = X509Certificate::from_der(&der).ok()?;
    let constraints = certificate.name_constraints().ok()??;
    let subtrees = constraints.value.permitted_subtrees.as_ref()?;
    Some(
        subtrees
            .iter()
            .filter_map(|subtree| match subtree.base {
                GeneralName::DNSName(name) => Some(name.to_ascii_lowercase()),
                _ => None,
            })
            .collect(),
    )
}

/// Whether the existing CA permits any name besides `hosts` (a CA made before 0.9.11 permits the
/// scope and the overlay's domain). False when there is no CA or it cannot be read.
pub fn is_wide(dirs: &RemoteDirs, hosts: &[&str]) -> bool {
    let Ok(pem) = fs::read(ca_certificate(dirs)) else { return false };
    let Some(permitted) = permitted_names(&pem) else { return false };
    let wanted = permitted_for(hosts);
    permitted.iter().any(|entry| !wanted.iter().any(|name| name.eq_ignore_ascii_case(entry)))
}

/// What to say where the node reports remote state, when the CA is wide.
pub fn wide_notice(dns_name: &str) -> String {
    format!("remote-access CA is wide (pre-0.9.11): run `ragon node remote setup {dns_name} --narrow-ca`")
}

/// Whether the existing CA's key holds the curve's numbers instead of its name, as macOS's own
/// `openssl` (LibreSSL) made it for the Python setup; OpenSSL and Python refuse such a chain. False
/// when there is no CA or it cannot be read.
pub fn spells_out_its_curve(dirs: &RemoteDirs) -> bool {
    // The object identifier `prime-field`, encoded: a named curve does not hold it.
    const PRIME_FIELD: &[u8] = &[0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x01, 0x01];
    let Ok(pem) = fs::read(ca_certificate(dirs)) else { return false };
    let Some(der) = pem_der(&pem, "CERTIFICATE") else { return false };
    let Ok((_, certificate)) = X509Certificate::from_der(&der) else { return false };
    certificate.public_key().raw.windows(PRIME_FIELD.len()).any(|bytes| bytes == PRIME_FIELD)
}

/// What the setup says about such a CA.
pub fn curve_notice(dns_name: &str) -> String {
    format!(
        "the node's CA was made by macOS's own openssl and does not name its curve, so OpenSSL and Python refuse its \
         certificates: run `ragon node remote setup {dns_name} --narrow-ca`; every enrolled client must then join again"
    )
}

/// Remakes the CA constrained to `hosts`, replacing the old one (a new key, mode 0600 in the 0700
/// folder). The caller reissues the leaves under it ([`issue`]) and every enrolled client installs
/// the new certificate again; until then they do not trust the node.
pub fn rotate(dirs: &RemoteDirs, hosts: &[&str]) -> Result<(), CaError> {
    rotate_at(dirs, hosts, SystemTime::now())
}

/// [`rotate`] at a given time (for the tests).
pub fn rotate_at(dirs: &RemoteDirs, hosts: &[&str], now: SystemTime) -> Result<(), CaError> {
    let (certificate, key) = (ca_certificate(dirs), ca_key(dirs));
    private_folder(&dirs.state, &ca_dir(dirs))?;
    let _lock = issue_lock(dirs)?;
    recover_locked(dirs)?;
    let (new_key, new_certificate) = new_ca_files(dirs);
    let (key_pem, certificate_pem) = make_ca(hosts, now)?;
    // Both new files exist before either replaces the pair in use; a crash between the two moves
    // is finished by [`recover_ca`], so the key never stays without its certificate.
    let staged = write_private(&new_key, key_pem.as_bytes())
        .and_then(|()| write_public(&new_certificate, certificate_pem.as_bytes()))
        .and_then(|()| replace(&new_key, &key));
    if let Err(error) = staged {
        // The pair in use is untouched (or the key moved and the next call finishes it).
        if !new_certificate.exists() || new_key.exists() {
            let _ = fs::remove_file(&new_key);
            let _ = fs::remove_file(&new_certificate);
        }
        return Err(error);
    }
    replace(&new_certificate, &certificate)
}

/// The files a new CA is made in before it replaces `ca.{crt,key}`.
fn new_ca_files(dirs: &RemoteDirs) -> (PathBuf, PathBuf) {
    (ca_key(dirs).with_extension("key.new"), ca_certificate(dirs).with_extension("crt.new"))
}

/// Finishes or drops an interrupted [`rotate`]: takes the lock only when a `.new` file is there.
fn recover_ca(dirs: &RemoteDirs) -> Result<(), CaError> {
    let (new_key, new_certificate) = new_ca_files(dirs);
    if !new_key.exists() && !new_certificate.exists() {
        return Ok(());
    }
    let _lock = issue_lock(dirs)?;
    recover_locked(dirs)
}

/// [`recover_ca`] with the issue lock held. While the new key is still beside the old one nothing
/// was replaced: the half-made files go. Once the key is in place, the new certificate that belongs
/// to it is moved in after it (or removed if it is not that key's).
fn recover_locked(dirs: &RemoteDirs) -> Result<(), CaError> {
    let (new_key, new_certificate) = new_ca_files(dirs);
    if new_key.exists() {
        let _ = fs::remove_file(&new_key);
        let _ = fs::remove_file(&new_certificate);
    } else if new_certificate.exists() {
        if pair_matches(&new_certificate, &ca_key(dirs)) {
            replace(&new_certificate, &ca_certificate(dirs))?;
        } else {
            let _ = fs::remove_file(&new_certificate);
        }
    }
    Ok(())
}

/// Whether the existing CA may sign a name: its constraints name it or a domain above it. False
/// when there is no CA or it cannot be read.
pub fn permits(dirs: &RemoteDirs, dns_name: &str) -> bool {
    let Ok(pem) = fs::read(ca_certificate(dirs)) else { return false };
    let Some(permitted) = permitted_names(&pem) else { return false };
    let name = dns_name.trim_end_matches('.').to_ascii_lowercase();
    permitted
        .iter()
        .any(|entry| name == *entry || name.ends_with(&format!(".{}", entry.trim_start_matches('.'))))
}

/// Issues a server certificate under `certs/<label>`, for `names` (the first is its common name).
/// The new key and certificate are made beside the pair in use and replace it only once signed,
/// so a failure leaves the old key with its own certificate.
pub fn issue(dirs: &RemoteDirs, label: &str, names: &[&str]) -> Result<(PathBuf, PathBuf), CaError> {
    issue_at(dirs, label, names, SystemTime::now())
}

/// [`issue`] at a given time (for the tests).
pub fn issue_at(
    dirs: &RemoteDirs,
    label: &str,
    names: &[&str],
    now: SystemTime,
) -> Result<(PathBuf, PathBuf), CaError> {
    let _lock = issue_lock(dirs)?;
    recover(dirs, label)?;
    issue_locked(dirs, label, names, now)
}

fn issue_locked(dirs: &RemoteDirs, label: &str, names: &[&str], now: SystemTime) -> Result<(PathBuf, PathBuf), CaError> {
    let Some(first) = names.first() else {
        return Err(CaError::Certificate(format!("the {label} certificate needs a name")));
    };
    let issuer = load_issuer(dirs)?;
    private_folder(&dirs.state, &certs_dir(dirs))?;
    let (certificate, key) = leaf_files(dirs, label);
    let (new_certificate, new_key) = new_files(dirs, label);
    let leaf_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
        .map_err(|e| CaError::Certificate(format!("could not make the {label} key: {e}")))?;
    let mut params = CertificateParams::default();
    params.distinguished_name = subject(first);
    params.subject_alt_names = names
        .iter()
        .map(|name| {
            (*name).try_into().map(SanType::DnsName).map_err(|e| {
                CaError::Certificate(format!("{name} is not a DNS name for the {label} certificate: {e}"))
            })
        })
        .collect::<Result<_, _>>()?;
    params.not_before = at(now);
    params.not_after = at(now + DAY * LEAF_DAYS as u32);
    params.is_ca = IsCa::ExplicitNoCa;
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.use_authority_key_identifier_extension = true;
    let signed = params
        .signed_by(&leaf_key, &issuer)
        .map_err(|e| CaError::Certificate(format!("could not sign the {label} certificate: {e}")))?;
    let staged = write_private(&new_key, leaf_key.serialize_pem().as_bytes())
        .and_then(|()| write_public(&new_certificate, signed.pem().as_bytes()))
        .and_then(|()| replace(&new_key, &key));
    if let Err(error) = staged {
        // The pair in use is untouched: drop the half-made one.
        let _ = fs::remove_file(&new_key);
        let _ = fs::remove_file(&new_certificate);
        return Err(error);
    }
    // The key is in place; the certificate stays as `<label>.crt.new` until it is too, and
    // [`recover`] finishes the move on the next call if this one fails.
    replace(&new_certificate, &certificate)?;
    Ok((certificate, key))
}

/// The files a new pair is made in before it replaces `certs/<label>.{crt,key}`.
fn new_files(dirs: &RemoteDirs, label: &str) -> (PathBuf, PathBuf) {
    let folder = certs_dir(dirs);
    (folder.join(format!("{label}.crt.new")), folder.join(format!("{label}.key.new")))
}

/// Brings `certs/<label>` back to a consistent state after an interrupted [`issue`]. While the new
/// key is still beside the old one, nothing was replaced: the half-made files go. Once the key is
/// in place, the new certificate that belongs to it is moved in after it (or removed if it is not
/// that key's). Called with the issue lock held.
fn recover(dirs: &RemoteDirs, label: &str) -> Result<(), CaError> {
    let (certificate, key) = leaf_files(dirs, label);
    let (new_certificate, new_key) = new_files(dirs, label);
    if new_key.exists() {
        let _ = fs::remove_file(&new_key);
        let _ = fs::remove_file(&new_certificate);
        return Ok(());
    }
    if new_certificate.exists() {
        if pair_matches(&new_certificate, &key) {
            replace(&new_certificate, &certificate)?;
        } else {
            let _ = fs::remove_file(&new_certificate);
        }
    }
    Ok(())
}

/// Whether a certificate file holds the public half of a key file.
pub fn pair_matches(certificate: &Path, key: &Path) -> bool {
    let Some(der) = fs::read(certificate).ok().and_then(|pem| pem_der(&pem, "CERTIFICATE")) else { return false };
    let Ok((_, parsed)) = X509Certificate::from_der(&der) else { return false };
    let Some(pair) = fs::read_to_string(key).ok().and_then(|pem| KeyPair::from_pem(&pem).ok()) else { return false };
    parsed.public_key().subject_public_key.data.as_ref() == pair.public_key_raw()
}

/// Holds `ca/issue.lock` exclusively until dropped: one issuer at a time, across processes.
fn issue_lock(dirs: &RemoteDirs) -> Result<fs::File, CaError> {
    let path = ca_dir(dirs).join("issue.lock");
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| io_error("open", &path, e))?;
    file.lock().map_err(|e| io_error("lock", &path, e))?;
    Ok(file)
}

/// Renames `from` over `to`. On Windows a file another process holds open without delete sharing
/// cannot be replaced for a moment: that is retried for about two seconds.
pub(crate) fn replace(from: &Path, to: &Path) -> Result<(), CaError> {
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            // ERROR_ACCESS_DENIED (5) and ERROR_SHARING_VIOLATION (32).
            Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32)) && tries < RENAME_TRIES => {
                tries += 1;
                std::thread::sleep(RENAME_PAUSE);
            }
            Err(e) => return Err(io_error("replace", to, e)),
        }
    }
}

/// Keeps a server certificate for `names`, issuing a new one when it is missing, expires within
/// `renew_before_days`, or does not cover every name (`ensure_certificate` of the Python).
pub fn ensure_certificate(
    dirs: &RemoteDirs,
    label: &str,
    names: &[&str],
    renew_before_days: u64,
) -> Result<(PathBuf, PathBuf), CaError> {
    ensure_certificate_at(dirs, label, names, renew_before_days, SystemTime::now())
}

/// [`ensure_certificate`] at a given time (for the tests).
pub fn ensure_certificate_at(
    dirs: &RemoteDirs,
    label: &str,
    names: &[&str],
    renew_before_days: u64,
    now: SystemTime,
) -> Result<(PathBuf, PathBuf), CaError> {
    let _lock = issue_lock(dirs)?;
    recover(dirs, label)?;
    let (certificate, key) = leaf_files(dirs, label);
    if certificate.is_file() && key.is_file() && pair_matches(&certificate, &key) {
        let due = now + DAY * renew_before_days as u32;
        let fresh = expiry(&certificate).is_some_and(|expires| expires > due);
        let covered = dns_names(&certificate)
            .is_some_and(|held| names.iter().all(|name| held.iter().any(|h| h == &name.to_ascii_lowercase())));
        if fresh && covered {
            return Ok((certificate, key));
        }
    }
    issue_locked(dirs, label, names, now)
}

/// When a certificate file expires. None when it cannot be read.
pub fn expiry(certificate: &Path) -> Option<SystemTime> {
    let der = pem_der(&fs::read(certificate).ok()?, "CERTIFICATE")?;
    let (_, parsed) = X509Certificate::from_der(&der).ok()?;
    let seconds = parsed.validity().not_after.timestamp();
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(u64::try_from(seconds).ok()?))
}

/// The DNS names in a certificate file's subjectAltName, lower-case.
pub fn dns_names(certificate: &Path) -> Option<Vec<String>> {
    let der = pem_der(&fs::read(certificate).ok()?, "CERTIFICATE")?;
    let (_, parsed) = X509Certificate::from_der(&der).ok()?;
    let san = parsed.subject_alternative_name().ok()??;
    Some(
        san.value
            .general_names
            .iter()
            .filter_map(|name| match name {
                GeneralName::DNSName(name) => Some(name.to_ascii_lowercase()),
                _ => None,
            })
            .collect(),
    )
}

/// The first PEM block of a kind (`CERTIFICATE`), as DER.
pub(crate) fn pem_der(pem: &[u8], label: &str) -> Option<Vec<u8>> {
    x509_parser::pem::Pem::iter_from_buffer(pem)
        .map_while(Result::ok)
        .find(|block| block.label == label)
        .map(|block| block.contents)
}

fn load_issuer(dirs: &RemoteDirs) -> Result<Issuer<'static, KeyPair>, CaError> {
    let certificate = ca_certificate(dirs);
    let key = ca_key(dirs);
    let certificate_pem = fs::read_to_string(&certificate).map_err(|e| io_error("read", &certificate, e))?;
    let key_pem = fs::read_to_string(&key).map_err(|e| io_error("read", &key, e))?;
    let signing_key = KeyPair::from_pem(&key_pem)
        .map_err(|_| CaError::Certificate(format!("{} is not a key the node can sign with", key.display())))?;
    // rcgen takes the issuer's name from the certificate and signs with the key without checking
    // that they belong together; a key from another CA would sign leaves no client accepts.
    let held = pem_der(certificate_pem.as_bytes(), "CERTIFICATE")
        .and_then(|der| X509Certificate::from_der(&der).ok().map(|(_, c)| c.public_key().subject_public_key.data.to_vec()));
    if held.as_deref() != Some(signing_key.public_key_raw()) {
        return Err(CaError::Certificate(format!(
            "{} is not the key of the CA certificate {}",
            key.display(),
            certificate.display()
        )));
    }
    Issuer::from_ca_cert_pem(&certificate_pem, signing_key)
        .map_err(|e| CaError::Certificate(format!("{} is not a CA certificate: {e}", certificate.display())))
}

fn subject(common_name: &str) -> DistinguishedName {
    let mut name = DistinguishedName::new();
    name.push(DnType::OrganizationName, CA_ORGANISATION);
    name.push(DnType::CommonName, common_name);
    name
}

fn at(when: SystemTime) -> time::OffsetDateTime {
    let seconds = when.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    time::OffsetDateTime::from_unix_timestamp(seconds as i64).unwrap_or(time::OffsetDateTime::UNIX_EPOCH)
}

fn io_error(verb: &str, path: &Path, error: std::io::Error) -> CaError {
    CaError::Io(format!("could not {verb} {}: {error}", path.display()))
}

/// Creates `folder` inside `root`, the provisioned folder it belongs to (the remote state folder or
/// the control plane's), and on Unix closes it to everyone but its owner (0700). On Unix missing
/// parents are created as the Linux code does. On Windows `root` must already exist, made private
/// by the installer (interface I2): this code never creates it, so nothing it writes can inherit
/// the node root's wider access; folders inside it inherit its protection.
pub(crate) fn private_folder(root: &Path, folder: &Path) -> Result<(), CaError> {
    prepare_folder(root, folder, cfg!(unix))
}

fn prepare_folder(root: &Path, folder: &Path, create_root: bool) -> Result<(), CaError> {
    if !folder.starts_with(root) {
        return Err(CaError::Io(format!("{} is not inside {}", folder.display(), root.display())));
    }
    if !create_root && !root.is_dir() {
        return Err(CaError::Io(format!(
            "{} does not exist: the node installer makes it private; install (or repair) the node before remote setup",
            root.display()
        )));
    }
    fs::create_dir_all(folder).map_err(|e| io_error("create", folder, e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700))
            .map_err(|e| io_error("close", folder, e))?;
    }
    Ok(())
}

/// Writes a key: created 0600 on Unix (never readable by others, not even for a moment).
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<(), CaError> {
    let _ = fs::remove_file(path);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|e| io_error("create", path, e))?;
    file.write_all(bytes).and_then(|()| file.sync_all()).map_err(|e| io_error("write", path, e))
}

/// Writes a certificate whole or not at all: synced beside its place, then renamed into it.
fn write_public(path: &Path, bytes: &[u8]) -> Result<(), CaError> {
    let mut staging = path.as_os_str().to_owned();
    staging.push(".tmp");
    let staging = PathBuf::from(staging);
    let written = fs::File::create(&staging)
        .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()))
        .map_err(|e| io_error("write", path, e))
        .and_then(|()| replace(&staging, path));
    if written.is_err() {
        let _ = fs::remove_file(&staging);
    }
    written
}

#[cfg(test)]
#[path = "ca_tests.rs"]
mod tests;
