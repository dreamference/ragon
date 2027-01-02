//! TLS configurations for the service's front and the node's client (rustls, the aws-lc provider
//! named explicitly). Protocol versions are rustls's safe defaults: 1.2 and 1.3 only. There is no
//! switch that skips certificate or host-name verification: a client built here always verifies,
//! against the system's roots or against roots the caller hands in.

use ragon_node_locator::find_program;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, NoServerSessionStorage, ParsedCertificate, ResolvesServerCert};
use rustls::sign::{CertifiedKey, SingleCertAndKey};
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, RwLock};
use std::time::Duration;

const DAY: i64 = 86_400;
const HOUR: i64 = 3_600;
pub(crate) const PEM_LIMIT: u64 = 1 << 20;
const UNAVAILABLE_WARNING: &str =
    "Certificate inspection is unavailable; no expiry warning can be given.";

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

fn read_pem(path: &Path) -> std::io::Result<Vec<u8>> {
    if !path.metadata()?.is_file() {
        return Err(std::io::Error::other("expected a regular PEM file"));
    }
    read_pem_file(File::open(path)?)
}

fn read_pem_file(file: File) -> std::io::Result<Vec<u8>> {
    let mut pem = Vec::new();
    file.take(PEM_LIMIT + 1).read_to_end(&mut pem)?;
    if pem.len() as u64 > PEM_LIMIT {
        return Err(std::io::Error::other("PEM file exceeds 1 MiB"));
    }
    Ok(pem)
}

#[derive(PartialEq, Eq)]
pub(crate) struct Pems {
    pub(crate) cert: Vec<u8>,
    pub(crate) key: Vec<u8>,
}

impl Pems {
    pub(crate) fn read(cert: &Path, key: &Path) -> Result<Self, String> {
        Ok(Self {
            cert: read_pem(cert).map_err(|e| format!("cannot read the certificate file: {e}"))?,
            key: read_pem(key).map_err(|e| format!("cannot read the key file: {e}"))?,
        })
    }

    pub(crate) fn read_bundle(path: &Path) -> Result<Self, String> {
        #[cfg(target_os = "linux")]
        let contents = crate::renewal::open_generation(path).and_then(read_pem_file);
        #[cfg(not(target_os = "linux"))]
        let contents = read_pem(path);
        let cert = contents.map_err(|e| format!("cannot read the managed pair: {e}"))?;
        Ok(Self {
            key: cert.clone(),
            cert,
        })
    }

    pub(crate) fn certified_key(&self) -> Result<CertifiedKey, String> {
        let certs = CertificateDer::pem_slice_iter(&self.cert)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "the certificate PEM is damaged")?;
        // A PEM iterator may return the intact first block of a chain with a truncated tail.
        let markers = |marker: &[u8]| {
            self.cert
                .windows(marker.len())
                .filter(|w| *w == marker)
                .count()
        };
        if certs.is_empty()
            || markers(b"-----BEGIN CERTIFICATE-----") != certs.len()
            || markers(b"-----END CERTIFICATE-----") != certs.len()
        {
            return Err("the certificate PEM chain is empty or incomplete".into());
        }
        for cert in &certs {
            ParsedCertificate::try_from(cert).map_err(|_| "the certificate chain is damaged")?;
        }
        let mut keys = PrivateKeyDer::pem_slice_iter(&self.key);
        let key = keys
            .next()
            .and_then(Result::ok)
            .ok_or("the key PEM is damaged")?;
        // The iterator can skip unknown sections and overlook a nested BEGIN.
        // Count key markers independently so a second or incomplete key is still refused.
        let key_markers = |prefix: &[u8]| {
            self.key
                .split(|byte| matches!(byte, b'\r' | b'\n'))
                .filter_map(|line| line.trim_ascii_end().strip_prefix(prefix))
                .filter_map(|label| label.strip_suffix(b"-----"))
                .filter(|label| *label == b"PRIVATE KEY" || label.ends_with(b" PRIVATE KEY"))
                .count()
        };
        if keys.next().is_some()
            || key_markers(b"-----BEGIN ") != 1
            || key_markers(b"-----END ") != 1
        {
            return Err("the key PEM must contain one complete private key".into());
        }
        let pair = CertifiedKey::from_der(certs, key, &provider())
            .map_err(|e| format!("the certificate/key pair is invalid: {e}"))?;
        pair.keys_match()
            .map_err(|e| format!("the certificate and key do not match: {e}"))?;
        Ok(pair)
    }
}

fn server_with(resolver: Arc<dyn ResolvesServerCert>) -> Result<ServerConfig, String> {
    Ok(ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_cert_resolver(resolver))
}

/// The server's configuration from a PEM chain and a PEM private key.
pub fn server_config(cert: &Path, key: &Path) -> Result<Arc<ServerConfig>, String> {
    let pair = Pems::read(cert, key)?.certified_key()?;
    server_with(Arc::new(SingleCertAndKey::from(pair))).map(Arc::new)
}

#[derive(Debug)]
struct LivePair(RwLock<Arc<CertifiedKey>>);

impl ResolvesServerCert for LivePair {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.0.read().unwrap().clone())
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Leaf {
    serial: String,
    fingerprint: String,
    pub(crate) starts_at: i64,
    pub(crate) expires_at: i64,
    expiry_utc: String,
}

impl Leaf {
    pub(crate) fn read(der: &[u8]) -> Result<Self, String> {
        let program = find_program("openssl")
            .ok_or("cannot find openssl to inspect the certificate")?;
        let mut child = Command::new(program)
            .args([
                "x509",
                "-inform",
                "DER",
                "-noout",
                "-startdate",
                "-enddate",
                "-serial",
                "-fingerprint",
                "-sha256",
            ])
            .env("LC_ALL", "C")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start openssl to inspect the certificate: {e}"))?;
        let written = child.stdin.take().unwrap().write_all(der);
        let output = child.wait_with_output().map_err(|e| e.to_string())?;
        if written.is_err() || !output.status.success() {
            return Err("openssl could not inspect the certificate".into());
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let field = |key| text.lines().find_map(|line| line.strip_prefix(key));
        let leaf = (|| {
            let expiry = field("notAfter=")?;
            Some(Self {
                serial: field("serial=")?.into(),
                fingerprint: text
                    .lines()
                    .find_map(|line| line.split_once(" Fingerprint="))?
                    .1
                    .into(),
                starts_at: openssl_date(field("notBefore=")?)?,
                expires_at: openssl_date(expiry)?,
                expiry_utc: expiry.into(),
            })
        })();
        leaf.ok_or_else(|| "could not read the certificate validity and serial from openssl".into())
    }
}

// OpenSSL prints "Jan  1 00:00:00 2051 GMT" for both X.509 time encodings.
pub(crate) fn openssl_date(text: &str) -> Option<i64> {
    let mut words = text.split_whitespace();
    let month_name = words.next()?;
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|m| *m == month_name)?;
    let day: i64 = words.next()?.parse().ok()?;
    let mut time = words.next()?.split(':');
    let hour: i64 = time.next()?.parse().ok()?;
    let minute: i64 = time.next()?.parse().ok()?;
    let second: i64 = time.next()?.parse().ok()?;
    let year: i64 = words.next()?.parse().ok()?;
    if words.next()? != "GMT" || !(1..=9999).contains(&year) {
        return None;
    }
    let leap = |y| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let leap_days = |y| y / 4 - y / 100 + y / 400;
    let before_month = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let days = (year - 1970) * 365 + leap_days(year - 1) - leap_days(1969)
        + before_month[month]
        + i64::from(month > 1 && leap(year))
        + day
        - 1;
    Some(days * DAY + hour * HOUR + minute * 60 + second)
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Current,
    Expiring,
    Expired,
    Unavailable,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Notice {
    at: i64,
    status: Status,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct State {
    #[serde(flatten)]
    leaf: Option<Leaf>,
    status: Status,
    warning: Option<String>,
    last_warning: Option<Notice>,
    reload_error: Option<String>,
}

impl State {
    fn save(&self, path: &Path) -> std::io::Result<()> {
        let mut staged = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        serde_json::to_writer_pretty(&mut staged, self)?;
        staged.as_file().sync_all()?;
        staged.persist(path)?;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub(crate) struct ActiveLeaf {
    pub(crate) leaf: Leaf,
    pub(crate) der: CertificateDer<'static>,
}

struct Watch {
    cert: PathBuf,
    key: PathBuf,
    generation: Option<PathBuf>,
    managed: bool,
    ignored_generation: Option<Pems>,
    path: PathBuf,
    seen: Option<Result<Pems, String>>,
    pending: Option<(CertifiedKey, Leaf)>,
    live: Arc<LivePair>,
    leaf: Option<Leaf>,
    #[cfg(target_os = "linux")]
    renewed: Option<Arc<RwLock<Option<ActiveLeaf>>>>,
    reload_error: Option<String>,
    published: Option<State>,
    state_write_failed: bool,
}

impl Watch {
    fn refresh(&mut self, now: i64) {
        let generation = self
            .generation
            .as_deref()
            .filter(|path| self.managed || path.exists());
        let bundle = generation.map(Pems::read_bundle).filter(|found| {
            self.managed
                || found
                    .as_ref()
                    .ok()
                    .is_none_or(|pems| self.ignored_generation.as_ref() != Some(pems))
        });
        let managed = bundle.is_some();
        let found = bundle.unwrap_or_else(|| Pems::read(&self.cert, &self.key));
        if self.seen.as_ref() != Some(&found) {
            self.seen = None;
            self.pending = None;
            match found
                .as_ref()
                .map_err(Clone::clone)
                .and_then(Pems::certified_key)
            {
                Ok(pair) => match Leaf::read(&pair.cert[0]) {
                    Ok(leaf) => {
                        self.seen = Some(found);
                        self.pending = Some((pair, leaf));
                    }
                    // Inspection can fail even when the files are good. Try again next time.
                    Err(error) => self.reject(error),
                },
                Err(error) => {
                    self.seen = Some(found);
                    self.reject(error);
                }
            }
        }
        if let Some((pair, leaf)) = self.pending.take() {
            if self.leaf.as_ref() != Some(&leaf) && now < leaf.starts_at {
                self.reject("the replacement certificate is not yet valid".into());
                self.pending = Some((pair, leaf));
            } else if self.leaf.as_ref() != Some(&leaf) && now >= leaf.expires_at {
                self.reject("the replacement certificate has expired".into());
            } else {
                #[cfg(target_os = "linux")]
                if managed
                    && !crate::renewal::covers(&pair.cert[0], &self.live.0.read().unwrap().cert[0])
                {
                    self.reject("the managed certificate does not cover the names in use".into());
                    self.publish(now);
                    return;
                }
                #[cfg(target_os = "linux")]
                let mut active = self.renewed.as_ref().map(|slot| slot.write().unwrap());
                #[cfg(target_os = "linux")]
                if let Some(active) = &mut active {
                    **active = Some(ActiveLeaf {
                        leaf: leaf.clone(),
                        der: pair.cert[0].clone(),
                    });
                }
                *self.live.0.write().unwrap() = Arc::new(pair);
                self.managed = managed;
                self.leaf = Some(leaf);
                self.reload_error = None;
            }
        }
        if self.leaf.is_none() {
            let pair = self.live.0.read().unwrap().clone();
            self.leaf = Leaf::read(&pair.cert[0]).ok();
            #[cfg(target_os = "linux")]
            if let Some(renewed) = &self.renewed {
                *renewed.write().unwrap() = self.leaf.clone().map(|leaf| ActiveLeaf {
                    leaf,
                    der: pair.cert[0].clone(),
                });
            }
        }
        self.publish(now);
    }

    fn reject(&mut self, error: String) {
        if self.reload_error.as_ref() != Some(&error) {
            eprintln!("TLS: {error}; keeping the certificate in use");
        }
        self.reload_error = Some(error);
    }

    fn publish(&mut self, now: i64) {
        let (status, interval, warning) = match &self.leaf {
            Some(leaf) => {
                let remaining = leaf.expires_at - now;
                if remaining <= 0 {
                    (
                        Status::Expired,
                        DAY,
                        Some(format!(
                            "The name service certificate expired on {}. TLS clients reject it. Install a valid certificate and key.",
                            leaf.expiry_utc
                        )),
                    )
                } else if remaining <= 21 * DAY {
                    (
                        Status::Expiring,
                        if remaining <= 3 * DAY { HOUR } else { DAY },
                        Some(format!(
                            "The name service certificate expires on {}. Install a renewed certificate and key.",
                            leaf.expiry_utc
                        )),
                    )
                } else {
                    (Status::Current, DAY, None)
                }
            }
            None => (Status::Unavailable, DAY, Some(UNAVAILABLE_WARNING.into())),
        };
        let last = self
            .published
            .as_ref()
            .zip(self.leaf.as_ref())
            .filter(|(state, leaf)| {
                state
                    .leaf
                    .as_ref()
                    .is_some_and(|old| old.fingerprint == leaf.fingerprint)
            })
            .and_then(|(state, _)| state.last_warning);
        let due = status != Status::Unavailable
            && warning.is_some()
            && last.is_none_or(|n| n.status != status || now < n.at || now - n.at >= interval);
        let next = State {
            leaf: self.leaf.clone(),
            status,
            warning,
            last_warning: if due {
                Some(Notice { at: now, status })
            } else {
                last
            },
            reload_error: self.reload_error.clone(),
        };
        if self.state_write_failed || self.published.as_ref() != Some(&next) {
            match next.save(&self.path) {
                Ok(()) => self.state_write_failed = false,
                Err(e) if !self.state_write_failed => {
                    eprintln!("TLS: cannot write certificate status: {e}");
                    self.state_write_failed = true;
                }
                Err(_) => {}
            }
            if due {
                eprintln!(
                    "TLS certificate warning: {}",
                    next.warning.as_deref().unwrap()
                );
            }
            self.published = Some(next);
        }
    }
}

/// Keep reading the supplied pair while the standalone service is running.
pub fn watched_server_config(
    cert: PathBuf,
    key: PathBuf,
    data: &Path,
) -> Result<Arc<ServerConfig>, String> {
    let bootstrap = Pems::read(&cert, &key);
    let bootstrap_pair = bootstrap
        .as_ref()
        .map_err(Clone::clone)
        .and_then(Pems::certified_key);
    #[cfg(target_os = "linux")]
    let renewal = crate::renewal::Renewal::configured(data);
    #[cfg(target_os = "linux")]
    let saved = crate::renewal::better_generation(
        data,
        bootstrap_pair.as_ref().ok(),
        crate::http::now_secs() as i64,
    );
    #[cfg(not(target_os = "linux"))]
    let saved: Option<(PathBuf, Pems, CertifiedKey)> = None;
    #[cfg(target_os = "linux")]
    let generation = renewal.as_ref().map(|config| {
        saved
            .as_ref()
            .map_or_else(|| config.generation(), |(path, _, _)| path.clone())
    });
    #[cfg(not(target_os = "linux"))]
    let generation: Option<PathBuf> = None;
    let managed = saved.is_some() && generation.is_some();
    // Keep an existing, lower-priority bundle from undoing the startup choice on the first tick.
    let ignored_generation = generation
        .as_deref()
        .filter(|_| !managed)
        .and_then(|path| Pems::read_bundle(path).ok());
    // With ordering off, continue watching the operator's files for further replacements.
    let (seen, pair) = match saved {
        Some((_, pems, pair)) if managed => (Ok(pems), pair),
        Some((_, _, pair)) => (bootstrap, pair),
        None => (bootstrap, bootstrap_pair?),
    };
    let leaf = Leaf::read(&pair.cert[0])
        .inspect_err(|error| eprintln!("TLS: {UNAVAILABLE_WARNING} {error}"))
        .ok();
    #[cfg(target_os = "linux")]
    let renewed = renewal.as_ref().map(|_| {
        Arc::new(RwLock::new(leaf.clone().map(|leaf| ActiveLeaf {
            leaf,
            der: pair.cert[0].clone(),
        })))
    });
    let live = Arc::new(LivePair(RwLock::new(Arc::new(pair))));
    let mut config = server_with(live.clone())?;
    // Resumed sessions would not present the new serial to returning clients.
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.send_tls13_tickets = 0;
    let path = data.join("tls-status.json");
    let published = File::open(&path)
        .ok()
        .and_then(|file| serde_json::from_reader(file).ok());
    let mut watch = Watch {
        cert,
        key,
        generation: generation.clone(),
        managed,
        ignored_generation,
        path,
        seen: Some(seen),
        pending: None,
        live,
        leaf,
        #[cfg(target_os = "linux")]
        renewed: renewed.clone(),
        reload_error: None,
        published,
        state_write_failed: false,
    };
    watch.publish(crate::http::now_secs() as i64);
    std::thread::Builder::new()
        .name("names-tls-watch".into())
        .spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(1));
                watch.refresh(crate::http::now_secs() as i64);
            }
        })
        .map_err(|e| format!("cannot start the certificate watcher: {e}"))?;
    #[cfg(target_os = "linux")]
    if let (Some(renewal), Some(renewed), Some(generation)) = (renewal, renewed, generation) {
        renewal.start(renewed, generation);
    }
    Ok(Arc::new(config))
}

/// The client's configuration: `roots` when given (tests), else the system's trust store. An empty
/// store is an error, never an open door.
pub fn client_config(roots: Option<RootCertStore>) -> Result<Arc<ClientConfig>, String> {
    let roots = match roots {
        Some(r) => r,
        None => {
            let mut store = RootCertStore::empty();
            let loaded = rustls_native_certs::load_native_certs();
            for cert in loaded.certs {
                let _ = store.add(cert);
            }
            store
        }
    };
    if roots.is_empty() {
        return Err(
            "no trusted certificate roots are available to verify the name service".to_string(),
        );
    }
    let cfg = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}
