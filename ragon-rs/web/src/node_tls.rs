//! The node's own CA and server certificate, made in Rust where no gate makes them (a Windows node).
//!
//! A Linux node's `ragon-admin` makes them with the gate's `ModelGateTls`
//! (`dreamference/vllm_server/model_gate_tls.py`, specs/DREAMFERENCE_AUTH.md §6); a Windows node has
//! no Python and no gate, so `ragon web serve --lan` makes the same files itself, in the same folder
//! ([`crate::tls::TLS_DIR`] under the web home) and the same shape: an ECDSA P-256 CA named
//! `Ragon node CA <host>`, valid ten years, `path_length=0`; a server certificate for the node's
//! names plus `127.0.0.1` and `::1`, valid 825 days, issued again by the same CA when its names
//! changed or 30 days are left. Files a gate made are kept as long as they fit: the rule that
//! decides ([`needs_server_certificate`]) is the gate's.

use std::path::Path;

use rcgen::BasicConstraints;
use rcgen::CertificateParams;
use rcgen::DistinguishedName;
use rcgen::DnType;
use rcgen::ExtendedKeyUsagePurpose;
use rcgen::IsCa;
use rcgen::Issuer;
use rcgen::KeyPair;
use rcgen::KeyUsagePurpose;
use rcgen::SanType;

use crate::auth;

pub const CA_CERT: &str = "ca.pem";
pub const CA_KEY: &str = "ca.key";
pub const SERVER_CERT: &str = "server.pem";
pub const SERVER_KEY: &str = "server.key";
pub const CA_DAYS: i64 = 3650;
pub const SERVER_DAYS: i64 = 825;
/// A server certificate this close to its end is issued again.
pub const RENEW_DAYS: i64 = 30;
pub const CA_NAME: &str = "Ragon node CA";
pub const LOOPBACK_NAME: &str = "localhost";
const LOOPBACK_ADDRESSES: [std::net::IpAddr; 2] =
    [std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)];

/// The time the certificate work goes by, and how often a waiting look asks for it. The program
/// always uses [`Clock::machine`]; only tests build another one, and nothing outside the process
/// can set it.
#[derive(Clone)]
pub struct Clock {
    now: std::sync::Arc<dyn Fn() -> time::OffsetDateTime + Send + Sync>,
    wake: std::time::Duration,
}

impl Clock {
    pub fn machine() -> Self {
        Self { now: std::sync::Arc::new(time::OffsetDateTime::now_utc), wake: std::time::Duration::from_secs(60) }
    }

    pub(crate) fn now(&self) -> time::OffsetDateTime {
        (self.now)()
    }
}

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Clock").field("wake", &self.wake).finish_non_exhaustive()
    }
}

/// What one look at the folder did.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Looked {
    /// Whether the certificates are other ones now.
    pub changed: bool,
    /// Why nothing was renewed although the look was made: the clock.
    pub warning: Option<&'static str>,
}

/// The names the server certificate covers, as the gate's `ModelGateTls.names`: `<label>.local`,
/// the label, `localhost`, then the overlay name when the node is a remote-access peer. `label`
/// is [`crate::cli::host_label`] of the computer's name, the name the node advertises.
pub fn names(label: &str, overlay: Option<&str>) -> Vec<String> {
    let mut wanted = Vec::new();
    if !label.is_empty() {
        wanted.push(format!("{label}.local"));
        wanted.push(label.to_string());
    }
    wanted.push(LOOPBACK_NAME.to_string());
    if let Some(overlay) = overlay.filter(|name| !name.is_empty()) {
        wanted.push(overlay.to_string());
    }
    let mut seen = std::collections::HashSet::new();
    wanted.retain(|name| seen.insert(name.clone()));
    wanted
}

/// Makes the CA once and a server certificate for `names` when there is none that fits.
/// Returns whether anything was written.
pub fn ensure(dir: &Path, host_label: &str, names: &[String]) -> Result<bool, String> {
    Ok(ensure_at(dir, host_label, &|| names.to_vec(), &Clock::machine())?.changed)
}

/// One look under the generation lock. The names and the time are read after the lock is held:
/// a writer that waited for another one decides on what is true then.
pub(crate) fn ensure_at(
    dir: &Path,
    host_label: &str,
    names: &dyn Fn() -> Vec<String>,
    clock: &Clock,
) -> Result<Looked, String> {
    let _generation = lock_generation(dir)?;
    ensure_locked(dir, host_label, &names(), clock.now())
}

/// Serializes the web server's certificate writers and readers across processes.
pub(crate) fn lock_generation(dir: &Path) -> Result<std::fs::File, String> {
    if !dir.exists() {
        auth::private_dir(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    }
    let path = dir.join("generation.lock");
    let mut options = std::fs::OpenOptions::new();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let lock = options.open(&path).map_err(|err| format!("{}: {err}", path.display()))?;
    lock.lock().map_err(|err| format!("{}: {err}", path.display()))?;
    Ok(lock)
}

/// Renews the certificate under the generation lock, which the caller keeps through loading.
pub(crate) fn ensure_locked(dir: &Path, host_label: &str, names: &[String], now: time::OffsetDateTime) -> Result<Looked, String> {
    auth::private_dir(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    let mut wrote = false;
    if ca_pem(dir).is_none() || KeyPair::from_pem(&std::fs::read_to_string(dir.join(CA_KEY)).unwrap_or_default()).is_err() {
        create_ca(dir, host_label, now)?;
        wrote = true;
    }
    if needs_server_certificate(dir, names, now) {
        create_server_certificate(dir, names, now)?;
        wrote = true;
    }
    Ok(Looked { changed: wrote, warning: None })
}

/// Every write passes here first, so a test can end the process's work at each of them.
fn step() -> std::io::Result<()> {
    #[cfg(test)]
    tests::cut()?;
    Ok(())
}

fn write(dir: &Path, name: &str, text: &str) -> Result<(), String> {
    step().map_err(|err| format!("{}: {err}", dir.join(name).display()))?;
    auth::write_private(&dir.join(name), text).map_err(|err| format!("{}: {err}", dir.join(name).display()))
}

fn days(n: i64) -> time::Duration {
    time::Duration::days(n)
}

/// A new CA: an earlier server certificate is removed with it, since nobody could verify it.
fn create_ca(dir: &Path, host_label: &str, now: time::OffsetDateTime) -> Result<(), String> {
    let key = KeyPair::generate().map_err(|err| err.to_string())?;
    let mut params = CertificateParams::default();
    let mut name = DistinguishedName::new();
    let common: String = format!("{CA_NAME} {host_label}").trim().chars().take(64).collect();
    name.push(DnType::CommonName, common);
    params.distinguished_name = name;
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params.not_before = now - time::Duration::minutes(5);
    params.not_after = now + days(CA_DAYS);
    let certificate = params.self_signed(&key).map_err(|err| err.to_string())?;
    write(dir, CA_KEY, &key.serialize_pem())?;
    write(dir, CA_CERT, &certificate.pem())?;
    let _ = std::fs::remove_file(dir.join(SERVER_CERT));
    Ok(())
}

/// Whether to issue the server certificate again (the gate's rule): missing, not issued by this
/// CA, covering other DNS names, or under [`RENEW_DAYS`] from its end at `now`.
pub fn needs_server_certificate(dir: &Path, names: &[String], now: time::OffsetDateTime) -> bool {
    let read = |file: &str| std::fs::read(dir.join(file)).ok();
    let (Some(server), Some(ca), true) = (read(SERVER_CERT), read(CA_CERT), dir.join(SERVER_KEY).exists()) else {
        return true;
    };
    let (Ok((_, server)), Ok((_, ca))) = (x509_parser::pem::parse_x509_pem(&server), x509_parser::pem::parse_x509_pem(&ca)) else {
        return true;
    };
    let (Ok(server), Ok(ca)) = (server.parse_x509(), ca.parse_x509()) else {
        return true;
    };
    let Some(covered) = dns_names(&server) else { return true };
    let covered: std::collections::BTreeSet<String> = covered.into_iter().collect();
    let wanted: std::collections::BTreeSet<String> = names.iter().cloned().collect();
    let left = server.validity().not_after.to_datetime() - now;
    server.issuer() != ca.subject() || covered != wanted || left < days(RENEW_DAYS)
        || !matches!(crate::tls::load(dir), Ok(Some(_)))
}

fn dns_names(certificate: &x509_parser::certificate::X509Certificate) -> Option<Vec<String>> {
    let names = certificate.subject_alternative_name().ok()??.value.general_names.iter();
    Some(
        names
            .filter_map(|name| match name {
                x509_parser::extensions::GeneralName::DNSName(dns) => Some(dns.to_string()),
                _ => None,
            })
            .collect(),
    )
}

/// The names the server certificate in `dir` covers; none when it cannot be read.
pub fn certified_names(dir: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read(dir.join(SERVER_CERT)) else { return Vec::new() };
    let Ok((_, pem)) = x509_parser::pem::parse_x509_pem(&text) else { return Vec::new() };
    pem.parse_x509().ok().and_then(|certificate| dns_names(&certificate)).unwrap_or_default()
}

/// The server certificate for `names` (and loopback by address), signed by the CA in `dir`.
fn create_server_certificate(dir: &Path, names: &[String], now: time::OffsetDateTime) -> Result<(), String> {
    let ca_key_pem = std::fs::read_to_string(dir.join(CA_KEY)).map_err(|err| format!("{CA_KEY}: {err}"))?;
    let ca_pem = std::fs::read_to_string(dir.join(CA_CERT)).map_err(|err| format!("{CA_CERT}: {err}"))?;
    let ca_key = KeyPair::from_pem(&ca_key_pem).map_err(|err| format!("{CA_KEY}: {err}"))?;
    let issuer = Issuer::from_ca_cert_pem(&ca_pem, ca_key).map_err(|err| format!("{CA_CERT}: {err}"))?;
    let key = KeyPair::generate().map_err(|err| err.to_string())?;
    let mut params = CertificateParams::default();
    let mut subject = DistinguishedName::new();
    let first = names.first().map(String::as_str).unwrap_or(LOOPBACK_NAME);
    subject.push(DnType::CommonName, first.chars().take(64).collect::<String>());
    params.distinguished_name = subject;
    params.is_ca = IsCa::ExplicitNoCa;
    let mut alternatives = Vec::new();
    for name in names {
        alternatives.push(SanType::DnsName(name.clone().try_into().map_err(|err| format!("{name}: {err}"))?));
    }
    alternatives.extend(LOOPBACK_ADDRESSES.iter().map(|address| SanType::IpAddress(*address)));
    params.subject_alt_names = alternatives;
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.not_before = now - time::Duration::minutes(5);
    params.not_after = now + days(SERVER_DAYS);
    let certificate = params.signed_by(&key, &issuer).map_err(|err| err.to_string())?;
    // The key first: a certificate whose key is missing is issued again at the next start.
    write(dir, SERVER_KEY, &key.serialize_pem())?;
    write(dir, SERVER_CERT, &certificate.pem())
}

/// The CA certificate clients pin (`/ragon/v1/ca.pem`), when the node has one.
pub fn ca_pem(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(CA_CERT)).ok().filter(|text| text.contains("BEGIN CERTIFICATE"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    thread_local! {
        /// How many steps this thread's writer may still take; None for all it wants.
        static STEPS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    }

    /// Fails at the step where the test ends the writer, and at every later one: it is gone.
    pub(super) fn cut() -> std::io::Result<()> {
        match STEPS.get() {
            None => Ok(()),
            Some(0) => Err(std::io::Error::other("the writer ended here")),
            Some(left) => {
                STEPS.set(Some(left - 1));
                Ok(())
            }
        }
    }

    fn names_of(label: &str) -> Vec<String> {
        names(label, None)
    }

    /// A fresh folder of this test's own, removed first if a run before left it.
    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-node-tls-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_names_are_the_gates() {
        assert_eq!(names("office-pc", None), ["office-pc.local", "office-pc", "localhost"]);
        assert_eq!(names("", None), ["localhost"]);
        assert_eq!(names("box", Some("ragon-ab12.example")), ["box.local", "box", "localhost", "ragon-ab12.example"]);
        assert_eq!(names("localhost", None), ["localhost.local", "localhost"]);
    }

    #[test]
    fn a_fresh_folder_gets_a_ca_and_a_server_certificate_that_the_server_loads() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let tls = scratch("fresh").join("tls");
        assert!(ensure(&tls, "office-pc", &names_of("office-pc")).unwrap());
        for file in [CA_CERT, CA_KEY, SERVER_CERT, SERVER_KEY] {
            assert!(tls.join(file).exists(), "{file}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(tls.join(CA_KEY)).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(tls.join(SERVER_KEY)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert!(crate::tls::load(&tls).unwrap().is_some(), "the server's own loader takes the files");
        assert!(!needs_server_certificate(&tls, &names_of("office-pc"), time::OffsetDateTime::now_utc()));
        // A second start changes nothing.
        let before = std::fs::read(tls.join(SERVER_CERT)).unwrap();
        assert!(!ensure(&tls, "office-pc", &names_of("office-pc")).unwrap());
        assert_eq!(std::fs::read(tls.join(SERVER_CERT)).unwrap(), before);
        assert!(ca_pem(&tls).unwrap().contains("BEGIN CERTIFICATE"));
    }

    #[test]
    fn the_ca_is_a_ca_for_ten_years_and_the_server_certificate_its_child() {
        let dir = scratch("shape");
        ensure(&dir, "office-pc", &names_of("office-pc")).unwrap();
        let ca_pem = std::fs::read(dir.join(CA_CERT)).unwrap();
        let server_pem = std::fs::read(dir.join(SERVER_CERT)).unwrap();
        let (_, ca) = x509_parser::pem::parse_x509_pem(&ca_pem).unwrap();
        let (_, server) = x509_parser::pem::parse_x509_pem(&server_pem).unwrap();
        let (ca, server) = (ca.parse_x509().unwrap(), server.parse_x509().unwrap());
        assert!(ca.is_ca());
        assert!(ca.subject().to_string().contains("Ragon node CA office-pc"), "{}", ca.subject());
        let ca_life = ca.validity().not_after.to_datetime() - ca.validity().not_before.to_datetime();
        assert!(ca_life >= days(CA_DAYS) && ca_life < days(CA_DAYS + 1), "{ca_life}");
        assert!(!server.is_ca());
        assert_eq!(server.issuer(), ca.subject());
        let life = server.validity().not_after.to_datetime() - server.validity().not_before.to_datetime();
        assert!(life >= days(SERVER_DAYS) && life < days(SERVER_DAYS + 1), "{life}");
        let san = server.subject_alternative_name().unwrap().unwrap();
        use x509_parser::extensions::GeneralName;
        let dns: Vec<String> = san.value.general_names.iter().filter_map(|name| match name {
            GeneralName::DNSName(dns) => Some(dns.to_string()),
            _ => None,
        }).collect();
        assert_eq!(dns, ["office-pc.local", "office-pc", "localhost"]);
        let ips: Vec<Vec<u8>> = san.value.general_names.iter().filter_map(|name| match name {
            GeneralName::IPAddress(bytes) => Some(bytes.to_vec()),
            _ => None,
        }).collect();
        let mut v6 = vec![0u8; 16];
        v6[15] = 1;
        assert_eq!(ips, [vec![127, 0, 0, 1], v6]);
        assert!(server.verify_signature(Some(ca.public_key())).is_ok());
    }

    #[test]
    fn other_names_a_new_ca_or_the_last_month_issue_it_again() {
        let dir = scratch("renew");
        let tls = dir.as_path();
        ensure(tls, "office-pc", &names_of("office-pc")).unwrap();
        let now = time::OffsetDateTime::now_utc();
        assert!(needs_server_certificate(tls, &names_of("renamed-pc"), now), "another name");
        assert!(needs_server_certificate(tls, &names_of("office-pc"), now + days(SERVER_DAYS - RENEW_DAYS + 1)), "the last month");
        assert!(!needs_server_certificate(tls, &names_of("office-pc"), now + days(SERVER_DAYS - RENEW_DAYS - 2)));
        // The renamed machine gets a certificate for its new names from the same CA.
        let ca_before = std::fs::read(tls.join(CA_CERT)).unwrap();
        assert!(ensure(tls, "office-pc", &names_of("renamed-pc")).unwrap());
        assert_eq!(std::fs::read(tls.join(CA_CERT)).unwrap(), ca_before);
        assert!(!needs_server_certificate(tls, &names_of("renamed-pc"), now));
        // A missing key, or a CA made again, also issues it again.
        std::fs::remove_file(tls.join(SERVER_KEY)).unwrap();
        assert!(needs_server_certificate(tls, &names_of("renamed-pc"), now));
        ensure(tls, "office-pc", &names_of("renamed-pc")).unwrap();
        std::fs::remove_file(tls.join(CA_KEY)).unwrap();
        assert!(ensure(tls, "office-pc", &names_of("renamed-pc")).unwrap());
        assert_ne!(std::fs::read(tls.join(CA_CERT)).unwrap(), ca_before);
        assert!(!needs_server_certificate(tls, &names_of("renamed-pc"), now));
    }

    #[test]
    fn garbage_in_the_folder_is_replaced_not_served() {
        let dir = scratch("garbage");
        for file in [CA_CERT, CA_KEY, SERVER_CERT, SERVER_KEY] {
            std::fs::write(dir.join(file), "not a certificate").unwrap();
        }
        assert!(needs_server_certificate(&dir, &names_of("pc"), time::OffsetDateTime::now_utc()));
        assert_eq!(ca_pem(&dir), None);
        // A CA file that is no certificate is made again, with its key, and served from then on.
        assert!(ensure(&dir, "pc", &names_of("pc")).unwrap());
        assert!(ca_pem(&dir).is_some());
        assert!(!needs_server_certificate(&dir, &names_of("pc"), time::OffsetDateTime::now_utc()));
    }
}
