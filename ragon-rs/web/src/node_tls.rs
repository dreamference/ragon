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
    use std::cell::Cell;
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use rustls::pki_types::pem::PemObject as _;
    use rustls::pki_types::{CertificateDer, UnixTime};
    use time::OffsetDateTime;
    use tokio::net::TcpStream;
    use tokio_rustls::client::TlsStream;
    use x509_parser::prelude::{FromDer as _, X509Certificate};

    use super::*;

    const HOST: &str = "office-pc.example";
    const FILES: [&str; 4] = [CA_KEY, SERVER_KEY, CA_CERT, SERVER_CERT];

    thread_local! {
        /// How many steps this thread's writer may still take; None for all it wants.
        static STEPS: Cell<Option<usize>> = const { Cell::new(None) };
        /// Whether the writer meets one failed step and goes on, instead of ending there.
        static FAILS_ONCE: Cell<bool> = const { Cell::new(false) };
        /// Whether this thread writes and reads the form of the folder that Windows has.
        pub(crate) static WINDOWS_FORM: Cell<bool> = const { Cell::new(false) };
    }

    /// Fails at the step where the test ends the writer, and at every later one: it is gone.
    pub(super) fn cut() -> std::io::Result<()> {
        match STEPS.get() {
            None => Ok(()),
            Some(0) => {
                if FAILS_ONCE.get() {
                    STEPS.set(None);
                }
                Err(std::io::Error::other("the writer ended here"))
            }
            Some(left) => {
                STEPS.set(Some(left - 1));
                Ok(())
            }
        }
    }

    /// The time all parts of a test go by; only the test moves it.
    #[derive(Clone, Debug)]
    pub(crate) struct SharedTime(Arc<Mutex<OffsetDateTime>>);

    impl SharedTime {
        pub(crate) fn new() -> Self {
            Self(Arc::new(Mutex::new(at(2030, 1, 1))))
        }

        pub(crate) fn now(&self) -> OffsetDateTime {
            *self.0.lock().unwrap()
        }

        pub(crate) fn set(&self, now: OffsetDateTime) {
            *self.0.lock().unwrap() = now;
        }

        pub(crate) fn advance(&self, by: time::Duration) {
            *self.0.lock().unwrap() += by;
        }

        /// The clock a server is started with; its waiting looks ask for the time often.
        pub(crate) fn clock(&self) -> Clock {
            let time = self.clone();
            Clock { now: Arc::new(move || time.now()), wake: Duration::from_millis(20) }
        }
    }

    impl rustls::time_provider::TimeProvider for SharedTime {
        fn current_time(&self) -> Option<UnixTime> {
            Some(unix(self.now()))
        }
    }

    /// Midnight of a day, UTC.
    pub(crate) fn at(year: i32, month: u8, day: u8) -> OffsetDateTime {
        time::Date::from_calendar_date(year, month.try_into().unwrap(), day).unwrap().midnight().assume_utc()
    }

    fn unix(time: OffsetDateTime) -> UnixTime {
        UnixTime::since_unix_epoch(Duration::from_secs(time.unix_timestamp() as u64))
    }

    fn provider() -> Arc<rustls::crypto::CryptoProvider> {
        Arc::new(rustls::crypto::aws_lc_rs::default_provider())
    }

    fn roots(ca: &CertificateDer<'static>) -> Arc<rustls::RootCertStore> {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(ca.clone()).unwrap();
        Arc::new(roots)
    }

    /// A client that trusts `ca` and lives at the test's time.
    fn client(ca: &CertificateDer<'static>, time: &SharedTime) -> Arc<rustls::ClientConfig> {
        let mut client = rustls::ClientConfig::builder_with_details(provider(), Arc::new(time.clone()))
            .with_safe_default_protocol_versions().unwrap()
            .with_root_certificates(roots(ca))
            .with_no_client_auth();
        client.resumption = rustls::client::Resumption::disabled();
        Arc::new(client)
    }

    /// Whether a client that trusts `ca` takes `leaf` at `time`, as a handshake decides it.
    fn accepted(ca: &CertificateDer<'static>, leaf: &CertificateDer, time: OffsetDateTime) -> bool {
        use rustls::client::danger::ServerCertVerifier as _;

        let verifier = rustls::client::WebPkiServerVerifier::builder_with_provider(roots(ca), provider()).build().unwrap();
        verifier.verify_server_cert(leaf, &[], &"localhost".try_into().unwrap(), &[], unix(time)).is_ok()
    }

    pub(crate) fn der(path: &Path) -> CertificateDer<'static> {
        CertificateDer::from_pem_file(path).unwrap()
    }

    fn parsed<'a>(der: &'a CertificateDer) -> X509Certificate<'a> {
        X509Certificate::from_der(der).unwrap().1
    }

    fn starts(der: &CertificateDer) -> OffsetDateTime {
        parsed(der).validity().not_before.to_datetime()
    }

    fn ends(der: &CertificateDer) -> OffsetDateTime {
        parsed(der).validity().not_after.to_datetime()
    }

    pub(crate) fn serial(der: &CertificateDer) -> String {
        parsed(der).raw_serial_as_string()
    }

    /// The web server's listener, started as `ragon web` starts it on a node that serves its LAN,
    /// answering each connection with what it was sent.
    pub(crate) struct Served {
        address: std::net::SocketAddr,
        pub(crate) time: SharedTime,
        pub(crate) folder: tempfile::TempDir,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for Served {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl Served {
        pub(crate) async fn start() -> Self {
            use axum::serve::Listener as _;

            let (folder, time) = (tempfile::tempdir().unwrap(), SharedTime::new());
            let names = names(HOST, None);
            let mut opened =
                crate::cli::open_listeners(0, true, true, folder.path(), HOST, move || names.clone(), &time.clock()).await.unwrap();
            let port = opened.listeners[0].local_addr().unwrap().port();
            let mut listener =
                crate::tls::SniffingListener::with_lan_policy(opened.listeners.remove(0), opened.tls.unwrap(), true).unwrap();
            let task = tokio::spawn(async move {
                loop {
                    let (stream, _) = listener.accept().await;
                    tokio::spawn(async move {
                        let (mut from, mut to) = tokio::io::split(stream);
                        let _ = tokio::io::copy(&mut from, &mut to).await;
                    });
                }
            });
            Self { address: (std::net::Ipv4Addr::LOCALHOST, port).into(), time, folder, task }
        }

        pub(crate) fn ca(&self) -> CertificateDer<'static> {
            der(&self.folder.path().join(CA_CERT))
        }

        /// A new connection of a client that trusts the node's authority and lives at the same time.
        pub(crate) async fn connect(&self) -> std::io::Result<TlsStream<TcpStream>> {
            let stream = TcpStream::connect(self.address).await?;
            tokio_rustls::TlsConnector::from(client(&self.ca(), &self.time)).connect("localhost".try_into().unwrap(), stream).await
        }

        /// The certificate new connections get once it is not `old` any more; nothing is started here.
        pub(crate) async fn renewed(&self, old: &CertificateDer<'static>) -> CertificateDer<'static> {
            let wait = async {
                loop {
                    if let Ok(leaf) = self.connect().await.map(|stream| leaf_of(&stream))
                        && leaf != *old
                    {
                        return leaf;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(20), wait).await.expect("the running server never showed a new certificate")
        }
    }

    pub(crate) fn leaf_of(stream: &TlsStream<TcpStream>) -> CertificateDer<'static> {
        stream.get_ref().1.peer_certificates().unwrap()[0].clone().into_owned()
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

    /// Leaves the four files alone in the folder, as the 0.9.12 writers had it.
    pub(crate) fn flatten(dir: &Path) {
        let files = FILES.map(|name| (name, std::fs::read(dir.join(name)).unwrap()));
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            if entry.file_type().unwrap().is_dir() {
                std::fs::remove_dir_all(entry.path()).unwrap();
            } else {
                std::fs::remove_file(entry.path()).unwrap();
            }
        }
        for (name, data) in files {
            std::fs::write(dir.join(name), data).unwrap();
        }
    }

    /// The folder with its links as they are.
    fn copy_folder(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap().flatten() {
            let target = to.join(entry.file_name());
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                copy_folder(&entry.path(), &target);
            } else if kind.is_symlink() {
                #[cfg(unix)]
                std::os::unix::fs::symlink(std::fs::read_link(entry.path()).unwrap(), target).unwrap();
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    /// One look of the writer at the test's time.
    fn look_at(dir: &Path, time: &SharedTime, names: &[String]) -> Result<Looked, String> {
        ensure_at(dir, HOST, &|| names.to_vec(), &time.clock())
    }

    fn renewed(warning: Option<&'static str>, changed: bool) -> Result<Looked, String> {
        Ok(Looked { changed, warning })
    }

    fn text(path: std::path::PathBuf) -> String {
        std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
    }

    #[test]
    fn the_names_are_the_gates() {
        assert_eq!(names("office-pc", None), ["office-pc.local", "office-pc", "localhost"]);
        assert_eq!(names("office-pc.example", None), ["office-pc.local", "office-pc.example", "localhost"]);
        assert_eq!(names("", None), ["localhost"]);
        assert_eq!(names("box", Some("ragon-ab12.example")), ["box.local", "box", "localhost", "ragon-ab12.example"]);
        assert_eq!(names("localhost", None), ["localhost.local", "localhost"]);
    }

    /// CT-3: the clock moves, nothing is started by hand, and new connections get a certificate that
    /// holds at the later time, when the one before is refused.
    #[tokio::test]
    async fn the_certificate_past_its_end_is_renewed_while_serving() {
        let served = Served::start().await;
        let authority = served.ca();
        let authority_key = text(served.folder.path().join(CA_KEY));
        let first = leaf_of(&served.connect().await.unwrap());

        // In its last month it is renewed before its end.
        served.time.advance(days(800));
        assert!(accepted(&authority, &first, served.time.now()));
        let second = served.renewed(&first).await;
        assert_ne!(serial(&second), serial(&first));
        assert!(accepted(&authority, &second, served.time.now()));

        // A computer that was off past the end of the certificate.
        served.time.advance(days(826));
        assert!(!accepted(&authority, &second, served.time.now()));
        let third = served.renewed(&second).await;
        assert_ne!(serial(&third), serial(&second));
        assert!(accepted(&served.ca(), &third, served.time.now()));
        assert_eq!(served.ca(), authority, "the authority holds for longer");

        // Past the end of the authority: it is issued again with its key.
        served.time.set(at(2060, 2, 1));
        assert!(ends(&authority) < served.time.now());
        assert!(!accepted(&authority, &third, served.time.now()));
        let fourth = served.renewed(&third).await;
        let reissued = served.ca();
        assert_ne!(serial(&reissued), serial(&authority));
        assert!(starts(&reissued) < served.time.now() && served.time.now() < ends(&reissued));
        assert!(accepted(&reissued, &fourth, served.time.now()));
        assert!(accepted(&authority, &fourth, served.time.now()), "a client that kept the first authority goes on");
        assert_eq!(text(served.folder.path().join(CA_KEY)), authority_key);
    }

    #[tokio::test]
    async fn a_running_server_looks_every_twelve_hours() {
        let served = Served::start().await;
        let record = || text(served.folder.path().join("last-look"));
        let first = record();
        served.time.advance(time::Duration::minutes(12 * 60 - 1));
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(record(), first, "a look came too early");
        served.time.advance(time::Duration::minutes(1));
        let due = format!("{} 0\n", served.time.now().unix_timestamp());
        for _ in 0..200 {
            if record() == due {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no look after twelve hours: {}", record());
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

    #[cfg(unix)]
    #[test]
    fn the_folder_has_the_generations_records_and_links_of_the_protocol() {
        let (dir, time) = (scratch("layout"), SharedTime::new());
        assert_eq!(look_at(&dir, &time, &names_of(HOST)), renewed(None, true));
        let target = |name: &str| std::fs::read_link(dir.join(name)).unwrap();
        let first = target("current");
        let id = first.strip_prefix("generations").unwrap().to_str().unwrap().to_string();
        assert!(id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()), "{id}");
        for name in [CA_CERT, CA_KEY, SERVER_CERT, SERVER_KEY] {
            assert_eq!(target(name), Path::new("current").join(name));
        }
        let now = time.now().unix_timestamp();
        let end = (time.now() + days(825)).unix_timestamp();
        assert_eq!(text(dir.join("current/validity")), format!("{} {end}\n", now - 86_400));
        assert!(!dir.join("current/previous").exists());
        assert_eq!(text(dir.join("authority-commit")), "1\n");
        assert_eq!(text(dir.join("last-look")), format!("{now} 0\n"));
        let old = der(&dir.join(SERVER_CERT));

        // Exactly 30 days are left: another generation that names the one before it.
        time.advance(days(794));
        assert_eq!(look_at(&dir, &time, &names_of(HOST)), renewed(None, false));
        time.advance(days(1));
        assert_eq!(look_at(&dir, &time, &names_of(HOST)), renewed(None, true));
        assert_ne!(target("current"), first);
        assert_eq!(text(dir.join("current/previous")), format!("{id}\n"));
        assert_eq!(der(&dir.join(&first).join(SERVER_CERT)), old, "the generation before stays");
        assert_ne!(der(&dir.join(SERVER_CERT)), old);
    }

    #[test]
    fn the_ca_is_a_ca_for_thirty_years_and_the_server_certificate_its_child() {
        let (dir, time) = (scratch("shape"), SharedTime::new());
        look_at(&dir, &time, &names_of("office-pc")).unwrap();
        let (ca_der, server_der) = (der(&dir.join(CA_CERT)), der(&dir.join(SERVER_CERT)));
        let (ca, server) = (parsed(&ca_der), parsed(&server_der));
        assert!(ca.is_ca());
        assert_eq!(ca.subject().to_string(), "CN=Ragon node CA office-pc");
        assert_eq!((starts(&ca_der), ends(&ca_der)), (at(2029, 12, 31), at(2060, 1, 1)));
        assert!(!server.is_ca());
        assert_eq!(server.issuer(), ca.subject());
        assert_eq!((starts(&server_der), ends(&server_der)), (time.now() - days(1), time.now() + days(825)));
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
    fn the_authority_is_issued_again_with_its_key_at_855_days() {
        let (dir, time) = (scratch("authority"), SharedTime::new());
        let names = names_of(HOST);
        look_at(&dir, &time, &names).unwrap();
        let (old, key) = (der(&dir.join(CA_CERT)), text(dir.join(CA_KEY)));
        time.set(ends(&old) - days(856));
        look_at(&dir, &time, &names).unwrap();
        assert_eq!(der(&dir.join(CA_CERT)), old, "856 days are left");
        time.advance(days(1));
        // The computer has another name by now; the authority keeps its own.
        ensure_at(&dir, "renamed-pc", &|| names.clone(), &time.clock()).unwrap();
        let new = der(&dir.join(CA_CERT));
        assert_ne!(serial(&new), serial(&old));
        assert_eq!(text(dir.join(CA_KEY)), key);
        assert_eq!(parsed(&new).subject().as_raw(), parsed(&old).subject().as_raw());
        assert_eq!(parsed(&new).public_key().raw, parsed(&old).public_key().raw);
        let extensions = |der: &CertificateDer| -> Vec<_> {
            parsed(der).extensions().iter().map(|one| (one.oid.to_id_string(), one.critical, one.value.to_vec())).collect()
        };
        assert_eq!(extensions(&new), extensions(&old));
        assert_eq!((starts(&new), ends(&new)), (time.now() - days(1), at(2087, 8, 29)));
        // Clients that hold either certificate of the authority take the server's.
        let leaf = der(&dir.join(SERVER_CERT));
        assert!(accepted(&old, &leaf, time.now()) && accepted(&new, &leaf, time.now()));
    }

    #[test]
    fn in_seventy_years_no_certificate_ends_unnoticed_or_outlives_its_authority() {
        let (dir, time) = (scratch("years"), SharedTime::new());
        let names = names_of(HOST);
        let mut keys = std::collections::HashSet::new();
        let mut authorities = std::collections::HashSet::new();
        while time.now().year() < 2100 {
            look_at(&dir, &time, &names).unwrap();
            let (ca, leaf) = (der(&dir.join(CA_CERT)), der(&dir.join(SERVER_CERT)));
            assert!(accepted(&ca, &leaf, time.now()), "{}", time.now());
            assert!(ends(&leaf) <= ends(&ca) && ends(&leaf) - time.now() > days(30), "{}", time.now());
            assert!(ends(&ca) - time.now() > days(855), "{}", time.now());
            keys.insert(text(dir.join(CA_KEY)));
            authorities.insert(serial(&ca));
            time.advance(days(199));
        }
        assert_eq!((keys.len(), authorities.len()), (1, 3));
    }

    #[test]
    fn other_names_or_the_last_month_issue_it_again_and_lost_files_come_back() {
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
        // A file lost beside the generations comes back from them; no certificate is made for it.
        let leaf = std::fs::read(tls.join(SERVER_CERT)).unwrap();
        for lost in [SERVER_KEY, CA_KEY, CA_CERT] {
            std::fs::remove_file(tls.join(lost)).unwrap();
            assert!(needs_server_certificate(tls, &names_of("renamed-pc"), now) || lost == CA_KEY);
            ensure(tls, "office-pc", &names_of("renamed-pc")).unwrap();
            assert_eq!(std::fs::read(tls.join(SERVER_CERT)).unwrap(), leaf, "{lost}");
            assert_eq!(std::fs::read(tls.join(CA_CERT)).unwrap(), ca_before, "{lost}");
            assert!(tls.join(lost).is_file(), "{lost}");
        }
    }

    #[test]
    fn garbage_in_place_of_an_authority_is_said_and_neither_served_nor_replaced() {
        let dir = scratch("garbage");
        for file in [CA_CERT, CA_KEY, SERVER_CERT, SERVER_KEY] {
            std::fs::write(dir.join(file), "not a certificate").unwrap();
        }
        assert!(needs_server_certificate(&dir, &names_of("pc"), time::OffsetDateTime::now_utc()));
        assert_eq!(ca_pem(&dir), None);
        // A new authority would lock out every client that trusts the one that was here.
        assert!(ensure(&dir, "pc", &names_of("pc")).is_err());
        for file in [CA_CERT, CA_KEY, SERVER_CERT, SERVER_KEY] {
            assert_eq!(text(dir.join(file)), "not a certificate");
        }
    }

    #[test]
    fn a_published_authority_whose_key_is_lost_is_never_replaced() {
        let (dir, time) = (scratch("lost"), SharedTime::new());
        look_at(&dir, &time, &names_of(HOST)).unwrap();
        time.advance(days(800));
        look_at(&dir, &time, &names_of(HOST)).unwrap();
        for generation in std::fs::read_dir(dir.join("generations")).unwrap().flatten() {
            std::fs::remove_file(generation.path().join(CA_KEY)).unwrap();
        }
        let (ca, leaf) = (text(dir.join(CA_CERT)), text(dir.join(SERVER_CERT)));
        time.advance(days(800));
        assert!(look_at(&dir, &time, &names_of(HOST)).is_err());
        assert_eq!((text(dir.join(CA_CERT)), text(dir.join(SERVER_CERT))), (ca, leaf));
        // The record alone is enough to know that an authority was here.
        for lost in ["generations", "current", CA_CERT, CA_KEY, SERVER_CERT, SERVER_KEY] {
            let path = dir.join(lost);
            let _ = std::fs::remove_file(&path).or_else(|_| std::fs::remove_dir_all(&path));
        }
        assert!(look_at(&dir, &time, &names_of(HOST)).is_err());
        assert!(!dir.join(CA_CERT).exists());
    }

    #[test]
    fn the_flat_files_of_0_9_12_become_the_first_generation() {
        let (dir, time) = (scratch("flat"), SharedTime::new());
        look_at(&dir, &time, &names_of(HOST)).unwrap();
        flatten(&dir);
        let before = FILES.map(|name| text(dir.join(name)));
        assert_eq!(look_at(&dir, &time, &names_of(HOST)), renewed(None, true));
        assert_eq!(FILES.map(|name| text(dir.join(name))), before);
        assert_eq!(FILES.map(|name| text(dir.join("current").join(name))), before);
        assert_eq!(look_at(&dir, &time, &names_of(HOST)), renewed(None, false));
        // A 0.9.12 program that wrote over them afterwards is heard as well.
        flatten(&dir);
        time.advance(days(800));
        assert_eq!(look_at(&dir, &time, &names_of(HOST)), renewed(None, true));
        assert_eq!(text(dir.join(CA_KEY)), before[0]);
        let previous = text(dir.join("current/previous"));
        assert_eq!(text(dir.join("generations").join(previous.trim_end()).join(SERVER_CERT)), before[3]);
    }

    #[test]
    fn a_clock_that_went_back_renews_nothing_and_is_named() {
        let (dir, time) = (scratch("clock"), SharedTime::new());
        look_at(&dir, &time, &names_of(HOST)).unwrap();
        let (ca, leaf, key) = (der(&dir.join(CA_CERT)), der(&dir.join(SERVER_CERT)), text(dir.join(CA_KEY)));
        let same = || der(&dir.join(CA_CERT)) == ca && der(&dir.join(SERVER_CERT)) == leaf;
        // Before this program was built: nothing is renewed, however often it looks.
        time.set(at(1970, 1, 2));
        for _ in 0..3 {
            let looked = look_at(&dir, &time, &names_of("renamed-pc")).unwrap();
            assert!(!looked.changed && looked.warning.is_some_and(|why| why.contains("clock")), "{looked:?}");
            assert!(same());
        }
        assert!(crate::tls::load_at(&dir, &time.clock()).unwrap().is_some(), "the last pair is still served");
        // Before the last look: held once, then the clock is taken to be right.
        time.set(at(2029, 6, 1));
        let looked = look_at(&dir, &time, &names_of(HOST)).unwrap();
        assert!(!looked.changed && looked.warning.is_some_and(|why| why.contains("clock")), "{looked:?}");
        assert!(same());
        time.advance(time::Duration::hours(12));
        assert_eq!(look_at(&dir, &time, &names_of(HOST)), renewed(None, true));
        assert!(accepted(&der(&dir.join(CA_CERT)), &der(&dir.join(SERVER_CERT)), time.now()));
        assert_eq!(text(dir.join(CA_KEY)), key);
    }

    #[test]
    fn a_first_start_with_a_wrong_clock_still_gets_a_certificate() {
        let (dir, time) = (scratch("first-clock"), SharedTime::new());
        time.set(at(2001, 1, 1));
        assert!(look_at(&dir, &time, &names_of(HOST)).unwrap().changed);
        let key = text(dir.join(CA_KEY));
        time.set(at(2030, 1, 1));
        assert_eq!(look_at(&dir, &time, &names_of(HOST)), renewed(None, true));
        assert!(accepted(&der(&dir.join(CA_CERT)), &der(&dir.join(SERVER_CERT)), time.now()));
        assert_eq!(text(dir.join(CA_KEY)), key);
    }

    /// The certificate a server that starts now would serve, as a client takes it that trusts the
    /// authority handed out now.
    fn read_back(dir: &Path, time: &SharedTime) -> Option<CertificateDer<'static>> {
        let ca = CertificateDer::from_pem_slice(ca_pem(dir)?.as_bytes()).unwrap();
        let mut server = rustls::ServerConnection::new(crate::tls::load_at(dir, &time.clock()).unwrap()?).unwrap();
        let mut client = rustls::ClientConnection::new(client(&ca, time), "localhost".try_into().unwrap()).unwrap();
        while client.is_handshaking() {
            let mut sent = Vec::new();
            client.write_tls(&mut sent).unwrap();
            let mut sent = sent.as_slice();
            while !sent.is_empty() {
                server.read_tls(&mut sent).unwrap();
                server.process_new_packets().unwrap();
            }
            let mut answer = Vec::new();
            while server.wants_write() {
                server.write_tls(&mut answer).unwrap();
            }
            let mut answer = answer.as_slice();
            while !answer.is_empty() {
                client.read_tls(&mut answer).unwrap();
                client.process_new_packets().expect("the server would serve a pair its authority does not vouch for");
            }
        }
        Some(client.peer_certificates().unwrap()[0].clone().into_owned())
    }

    /// The authority's key in the one generation that a first issue left, current already or not.
    fn first_key(dir: &Path) -> String {
        let made: Vec<_> = std::fs::read_dir(dir.join("generations")).unwrap().map(|entry| entry.unwrap().path()).collect();
        assert_eq!(made.len(), 1, "{made:?}");
        text(made[0].join(CA_KEY))
    }

    /// Ends the writer, or lets one step fail, at each of its steps in turn: what is left serves a
    /// whole pair, and the next look finishes with the same authority.
    fn cut_everywhere(tag: &str, before: impl Fn(&Path, &SharedTime)) {
        for (fails_once, name) in [(false, "ended"), (true, "failed")] {
            let (base, time) = (scratch(&format!("{tag}-{name}-base")), SharedTime::new());
            before(&base, &time);
            let old = read_back(&base, &time);
            let authority = std::fs::read_to_string(base.join(CA_KEY)).ok();
            let work = scratch(&format!("{tag}-{name}"));
            let mut steps = 0;
            loop {
                let dir = work.join(steps.to_string());
                copy_folder(&base, &dir);
                STEPS.set(Some(steps));
                FAILS_ONCE.set(fails_once);
                let looked = look_at(&dir, &time, &names_of(HOST));
                let finished = STEPS.replace(None).is_some_and(|left| left > 0) && looked.is_ok();
                FAILS_ONCE.set(false);
                let at = format!("{tag}, {name} at step {steps}: {looked:?}");
                let there = |name: &str| dir.join(name).symlink_metadata().is_ok();
                assert!(there("authority-commit") || !there("current"), "{at}: switched before the authority was on record");
                let left = read_back(&dir, &time);
                assert!(left.is_some() || old.is_none(), "{at}: nothing to serve");
                let authority = authority.clone().or_else(|| left.is_some().then(|| first_key(&dir)));
                if !finished {
                    assert!(look_at(&dir, &time, &names_of(HOST)).is_ok(), "{at}");
                    let new = read_back(&dir, &time);
                    assert!(new.is_some(), "{at}");
                    assert_eq!(look_at(&dir, &time, &names_of(HOST)), renewed(None, false), "{at}");
                    assert_eq!(read_back(&dir, &time), new, "{at}");
                }
                if let Some(authority) = authority {
                    assert_eq!(text(dir.join(CA_KEY)), authority, "{at}: another authority");
                }
                if finished {
                    break;
                }
                steps += 1;
            }
            assert!(steps > 20, "{tag}: only {steps} steps were seen");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_first_issue_cut_anywhere_is_finished_by_the_next_look() {
        cut_everywhere("cut-first", |_, _| {});
    }

    #[cfg(unix)]
    #[test]
    fn a_renewal_cut_anywhere_serves_a_whole_pair_and_keeps_the_authority() {
        cut_everywhere("cut-renewal", |dir, time| {
            look_at(dir, time, &names_of(HOST)).unwrap();
            time.advance(days(800));
        });
        cut_everywhere("cut-authority", |dir, time| {
            look_at(dir, time, &names_of(HOST)).unwrap();
            time.set(at(2057, 8, 28));
            look_at(dir, time, &names_of(HOST)).unwrap();
            time.advance(days(1));
        });
    }

    #[cfg(unix)]
    #[test]
    fn taking_over_flat_files_cut_anywhere_serves_a_whole_pair_and_keeps_the_authority() {
        cut_everywhere("cut-flat", |dir, time| {
            look_at(dir, time, &names_of(HOST)).unwrap();
            time.advance(days(800));
            flatten(dir);
        });
    }

    /// The form of the folder that Windows has, written and read on every system; the lock and the
    /// flushes of Windows itself are not tried here.
    #[test]
    fn the_windows_form_has_a_regular_current_file_and_copies() {
        WINDOWS_FORM.set(true);
        let (dir, time) = (scratch("windows"), SharedTime::new());
        look_at(&dir, &time, &names_of(HOST)).unwrap();
        for advance in [0, 800] {
            time.advance(days(advance));
            look_at(&dir, &time, &names_of(HOST)).unwrap();
            let current = text(dir.join("current"));
            assert!(current.len() == 33 && current.ends_with('\n'), "{current:?}");
            let generation = dir.join("generations").join(current.trim_end());
            for name in FILES {
                assert!(!dir.join(name).is_symlink(), "{name}");
                assert_eq!(text(dir.join(name)), text(generation.join(name)), "{name}");
            }
            assert_eq!(read_back(&dir, &time), Some(der(&generation.join(SERVER_CERT))));
        }
        cut_everywhere("windows-first", |_, _| {});
        cut_everywhere("windows-renewal", |dir, time| {
            look_at(dir, time, &names_of(HOST)).unwrap();
            time.advance(days(800));
        });
        WINDOWS_FORM.set(false);
    }
}
