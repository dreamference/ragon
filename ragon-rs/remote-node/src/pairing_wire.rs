//! What a node without Python says to a primary when it asks to be paired: HTTPS under one pinned
//! authority, and the proof that this node holds the key it submitted.
//!
//! The rules are the Linux node's (dreamference/node/secondary_pairing.py `_connect`, `_send`;
//! pairing_proof.py). First contact reads the primary's public CA and nothing else; every later
//! call is verified against that one certificate. The host name in the certificate is not
//! compared with the address, since a primary may be reached at a typed one; at the door it has to name
//! the primary's id (`Holder`). The admin
//! compares the two displayed codes before approving, which is what catches a wrong first contact.

use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::time::{Duration, Instant};

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use ragon_supervisor::job_cli::base64_url_decode;
use ragon_supervisor::json::{self, Value};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use sha2::{Digest, Sha256};

use crate::primary_trust;

pub const CA_PATH: &str = "/ragon/v1/ca.pem";
pub const INFO_PATH: &str = "/ragon/v1/info";
pub const REQUESTS_PATH: &str = "/ragon/v1/nodes/pairing/requests";
pub const STATUS_PATH: &str = "/ragon/v1/nodes/pairing/status";
pub const PREPARE_PATH: &str = "/ragon/v1/nodes/pairing/prepare";
pub const COMPLETE_PATH: &str = "/ragon/v1/nodes/pairing/complete";
/// Why a completion was refused: the primary's network has no advert of this node.
pub const NOT_ADVERTISED: &str = "not_advertised";
/// The model port, where a primary's gate also answers for accounts (`DEFAULT_MODEL_PORT`).
pub const DEFAULT_PORT: u16 = 8000;
/// A primary's door, the one address of its cluster (`DOOR_PORT`).
pub const DOOR_PORT: u16 = 443;

const TIMEOUT: Duration = Duration::from_secs(10);
/// How long an address may take to connect while the name has another one to try.
const NEXT_ADDRESS: Duration = Duration::from_secs(4);
/// The primary finds this node, logs in to it over SSH and signs its certificate before it answers.
const COMPLETE_TIMEOUT: Duration = Duration::from_secs(60);
/// How often a waiting call looks whether the person pressed Ctrl-C.
const LOOK: Duration = Duration::from_millis(100);
/// The body of an answer; its head may take as much again.
const ANSWER_MAX: usize = 64 * 1024;
const MAX_HOST: usize = 253;
const PROOF_VERSION: &str = "ragon-node-pairing-completion-v1";
const KEY_BEGIN: &str = "-----BEGIN OPENSSH PRIVATE KEY-----";
const KEY_END: &str = "-----END OPENSSH PRIVATE KEY-----";
const KEY_MAGIC: &[u8] = b"openssh-key-v1\0";
const ED25519: &[u8] = b"ssh-ed25519";

/// Why a call has no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Ctrl-C while it waited.
    Stopped,
    /// The connection failed; the same call may work later.
    Network(String),
    /// The other side answered what a primary never answers.
    Invalid(String),
}

impl std::fmt::Display for Fault {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fault::Stopped => out.write_str("stopped"),
            Fault::Network(why) | Fault::Invalid(why) => out.write_str(why),
        }
    }
}

/// Whether `id` may name a node.
pub fn is_node_id(id: &str) -> bool {
    id.len() <= 64
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Whether `address` is an IP address (an IPv6 one with or without its scope) or a host name.
pub fn is_address(address: &str) -> bool {
    if address.is_empty() || address.len() > MAX_HOST || !address.bytes().all(|b| b.is_ascii_graphic()) {
        return false;
    }
    let (host, scope) = split_scope(address);
    match (host.parse::<IpAddr>(), scope) {
        (Ok(_), None) => true,
        (Ok(IpAddr::V6(_)), Some(scope)) => {
            !scope.is_empty() && scope.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        }
        (Ok(IpAddr::V4(_)), Some(_)) => false,
        (Err(_), _) => address.strip_suffix('.').unwrap_or(address).split('.').all(is_label),
    }
}

/// A typed address, and the port when it names one: `<name>:<port>`, `[<IPv6 address>]:<port>`.
pub fn typed(text: &str) -> Option<(&str, Option<u16>)> {
    let (address, port) = match text.strip_prefix('[').and_then(|rest| rest.split_once(']')) {
        Some((address, "")) => (address, None),
        Some((address, rest)) => (address, Some(rest.strip_prefix(':')?)),
        None => match text.split_once(':') {
            Some((address, port)) if !port.contains(':') => (address, Some(port)),
            _ => (text, None), // An IPv6 address has more colons.
        },
    };
    let number = |port: &str| port.bytes().all(|b| b.is_ascii_digit()).then(|| port.parse::<u16>().ok()).flatten().filter(|port| *port != 0);
    let port = match port {
        Some(port) => Some(number(port)?),
        None => None,
    };
    is_address(address).then_some((address, port))
}

fn is_label(label: &str) -> bool {
    (1..=63).contains(&label.len())
        && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !label.starts_with('-')
        && !label.ends_with('-')
}

fn split_scope(address: &str) -> (&str, Option<&str>) {
    address.split_once('%').map_or((address, None), |(host, scope)| (host, Some(scope)))
}

/// The one certificate in `pem`, as DER; None for none, a damaged one or a bundle of several.
fn single_certificate(pem: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(pem).ok()?.trim();
    if !text.starts_with("-----BEGIN CERTIFICATE-----")
        || !text.ends_with("-----END CERTIFICATE-----")
        || text.matches("-----").count() != 4
    {
        return None;
    }
    crate::ca::pem_der(text.as_bytes(), "CERTIFICATE")
}

fn ca_certificate(der: &[u8]) -> Option<x509_parser::certificate::X509Certificate<'_>> {
    let (rest, cert) = x509_parser::parse_x509_certificate(der).ok()?;
    (rest.is_empty() && cert.basic_constraints().ok()??.value.ca && cert.extensions_map().is_ok()).then_some(cert)
}

fn current_authority(der: &[u8], now: i64) -> bool {
    ca_certificate(der).is_some_and(|cert| {
        let dates = cert.validity();
        dates.not_before.timestamp() <= now && now < dates.not_after.timestamp()
    })
}

fn take_der<'a>(input: &mut &'a [u8], tag: u8) -> Option<(&'a [u8], &'a [u8])> {
    let source = *input;
    let (&actual, rest) = source.split_first()?;
    let (&first, rest) = rest.split_first()?;
    if actual != tag {
        return None;
    }
    let (length, rest) = if first < 128 {
        (usize::from(first), rest)
    } else {
        let count = usize::from(first & 127);
        if count == 0 || count > std::mem::size_of::<usize>() {
            return None;
        }
        let (bytes, rest) = rest.split_at_checked(count)?;
        if bytes[0] == 0 {
            return None;
        }
        let length = bytes.iter().fold(0usize, |n, b| (n << 8) | usize::from(*b));
        if length < 128 {
            return None;
        }
        (length, rest)
    };
    let (contents, remaining) = rest.split_at_checked(length)?;
    let encoded = &source[..source.len() - remaining.len()];
    *input = remaining;
    Some((encoded, contents))
}

/// The signed fields around the serial and dates, preserving the DER of each extension.
fn authority_fields(mut tbs: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    let (_, mut fields) = take_der(&mut tbs, 0x30)?;
    if !tbs.is_empty() {
        return None;
    }
    let (_, version) = take_der(&mut fields, 0xa0)?;
    if version != [0x02, 0x01, 0x02] {
        return None;
    }
    take_der(&mut fields, 0x02)?;
    let first = fields;
    let (_, algorithm) = take_der(&mut fields, 0x30)?;
    take_der(&mut fields, 0x30)?;
    let issuer_end = first.len() - fields.len();
    take_der(&mut fields, 0x30)?;
    Some((&first[..issuer_end], fields, algorithm))
}

fn same_authority(held: &[u8], shown: &[u8], now: i64) -> bool {
    current_authority(shown, now) && (held == shown || successor(held, shown).unwrap_or(false))
}

fn successor(held: &[u8], shown: &[u8]) -> Option<bool> {
    let old = ca_certificate(held)?;
    let new = ca_certificate(shown)?;
    let old_fields = authority_fields(old.tbs_certificate.as_ref())?;
    let new_fields = authority_fields(new.tbs_certificate.as_ref())?;
    if old_fields != new_fields || old.issuer().as_raw() != old.subject().as_raw()
        || new.signature_algorithm != new.tbs_certificate.signature
        || old.signature_algorithm != old.tbs_certificate.signature
    {
        return Some(false);
    }
    // Rustls supplies the signature algorithms used by this same connection.
    let algorithms = rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms;
    let key = old.public_key();
    let mut spki = key.raw;
    let (_, mut key_fields) = take_der(&mut spki, 0x30)?;
    let (_, key_identifier) = take_der(&mut key_fields, 0x30)?;
    if new.signature_value.unused_bits != 0 || key.subject_public_key.unused_bits != 0 {
        return Some(false);
    }
    Some(algorithms.all.iter().any(|algorithm| {
        algorithm.public_key_alg_id().as_ref() == key_identifier
            && algorithm.signature_alg_id().as_ref() == new_fields.2
            && algorithm.verify_signature(&key.subject_public_key.data, new.tbs_certificate.as_ref(), &new.signature_value.data).is_ok()
    }))
}

/// A certificate's fingerprint as a primary's info gives it: upper-case pairs joined by colons.
fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|byte| format!("{byte:02X}")).collect::<Vec<_>>().join(":")
}

/// Holds the verified certificate of every connection to one primary against that primary's id
/// ([`primary_trust::check`]).
#[derive(Debug)]
struct Holder {
    /// The port is the door's, where a certificate without a role is refused too.
    at_door: bool,
    /// The primary's id: the one the person chose, else the one it says on the first connection.
    node: OnceLock<String>,
    /// The certificate of that first connection.
    first: OnceLock<Vec<u8>>,
}

impl Holder {
    fn new(port: u16, node: Option<&str>) -> Holder {
        Holder { at_door: port == DOOR_PORT, node: node.map(|node| OnceLock::from(node.to_string())).unwrap_or_default(), first: OnceLock::new() }
    }

    /// Checks a connection's certificate, before anything is sent on it.
    fn check(&self, certificate: &[u8]) -> Result<(), String> {
        primary_trust::check(certificate, None, self.at_door)?;
        self.first.get_or_init(|| certificate.to_vec());
        primary_trust::check(certificate, self.node.get().map(String::as_str), self.at_door)
    }

    /// Takes the id that the primary said on the first connection, and keeps it for the later ones.
    fn belongs_to(&self, node: &str) -> Result<(), String> {
        let kept = self.node.get_or_init(|| node.to_string());
        match self.first.get() {
            Some(certificate) if kept == node => self.check(certificate),
            _ => Err(format!("its certificate does not name node {node}")),
        }
    }
}

/// Trusts one authority, and under it the certificate of one primary (`Holder`), whatever address it
/// was reached at; without one, anything (first contact).
#[derive(Debug)]
struct OneAuthority {
    trust: Option<(rustls::RootCertStore, Arc<Holder>, Vec<u8>)>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for OneAuthority {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if let Some((roots, holder, authority)) = &self.trust {
            if !current_authority(authority, now.as_secs() as i64) {
                return Err(rustls::Error::InvalidCertificate(rustls::CertificateError::Expired));
            }
            let leaf = rustls::server::ParsedCertificate::try_from(end_entity)?;
            let algorithms = self.provider.signature_verification_algorithms.all;
            rustls::client::verify_server_cert_signed_by_trust_anchor(&leaf, roots, intermediates, now, algorithms)?;
            holder.check(end_entity).map_err(rustls::Error::General)?;
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

fn tls_config(authority: Option<(&[u8], Arc<Holder>)>) -> Result<Arc<rustls::ClientConfig>, Fault> {
    let invalid = |error: rustls::Error| Fault::Invalid(error.to_string());
    // Under an authority no server name is sent, as with a typed IP: for `localhost`, by which a relay on
    // this machine is reached, the door shows the model port's own certificate, of another authority
    // (`GATE_PROOF_NAME` in dreamference/node/cluster_tls.py).
    let named = authority.is_none();
    let trust = authority
        .map(|(der, holder)| {
            let mut roots = rustls::RootCertStore::empty();
            roots.add(CertificateDer::from(der.to_vec())).map(|()| (roots, holder, der.to_vec()))
        })
        .transpose()
        .map_err(invalid)?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().map_err(invalid)?;
    let verifier = Arc::new(OneAuthority { trust, provider });
    let mut config = builder.dangerous().with_custom_certificate_verifier(verifier).with_no_client_auth();
    // A resumed session shows no certificate, and every connection has to show its own.
    config.resumption = rustls::client::Resumption::disabled();
    config.enable_sni = named;
    Ok(Arc::new(config))
}

/// A socket whose whole exchange ends at one deadline, or when the person stops it.
struct Patient<'a> {
    socket: TcpStream,
    deadline: Instant,
    stop: &'a AtomicBool,
}

impl Patient<'_> {
    fn until<T>(&mut self, mut attempt: impl FnMut(&mut TcpStream) -> io::Result<T>) -> io::Result<T> {
        loop {
            if self.stop.load(Ordering::SeqCst) {
                return Err(io::Error::other(Halt));
            }
            if Instant::now() >= self.deadline {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "the primary did not answer in time"));
            }
            match attempt(&mut self.socket) {
                Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted) => {}
                other => return other,
            }
        }
    }
}

/// Marks the I/O error of a call the person stopped.
#[derive(Debug)]
struct Halt;

impl std::fmt::Display for Halt {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("stopped")
    }
}

impl std::error::Error for Halt {}

impl Read for Patient<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.until(|socket| socket.read(buf))
    }
}

impl Write for Patient<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.until(|socket| socket.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

fn fault(error: io::Error) -> Fault {
    if error.get_ref().is_some_and(|inner| inner.is::<Halt>()) { Fault::Stopped } else { Fault::Network(error.to_string()) }
}

/// What `work` answers, or [`Halt`] as soon as the person stops the call. The system cannot break
/// off a name lookup or a connect, so a stopped one ends by itself on its own thread.
fn unless_stopped<T: Send + 'static>(stop: &AtomicBool, work: impl FnOnce() -> io::Result<T> + Send + 'static) -> io::Result<T> {
    let (done, answer) = mpsc::channel();
    std::thread::Builder::new().spawn(move || done.send(work()))?;
    loop {
        if stop.load(Ordering::SeqCst) {
            return Err(io::Error::other(Halt));
        }
        match answer.recv_timeout(LOOK) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(io::Error::other("the connection attempt broke off")),
        }
    }
}

/// A connection to the first of `addresses` that takes one.
fn open(addresses: &[SocketAddr], stop: &AtomicBool) -> Result<TcpStream, Fault> {
    let mut last = Fault::Network("the name has no address".into());
    for (index, &address) in addresses.iter().enumerate() {
        let patience = if index + 1 < addresses.len() { NEXT_ADDRESS } else { TIMEOUT };
        match unless_stopped(stop, move || TcpStream::connect_timeout(&address, patience)).map_err(fault) {
            Err(Fault::Network(why)) => last = Fault::Network(why),
            other => return other,
        }
    }
    Err(last)
}

/// One request over a connection of its own: no redirect is followed and no proxy setting is read.
fn send(
    address: &str,
    port: u16,
    config: Arc<rustls::ClientConfig>,
    (method, path): (&str, &str),
    fields: Option<&Value>,
    stop: &AtomicBool,
) -> Result<(u16, Vec<u8>), Fault> {
    let named = (address.to_string(), port);
    let addresses = unless_stopped(stop, move || named.to_socket_addrs().map(Vec::from_iter)).map_err(fault)?;
    exchange(&addresses, address, port, config, (method, path), fields, stop)
}

/// [`send`] to the primary's looked-up `addresses`.
fn exchange(
    addresses: &[SocketAddr],
    address: &str,
    port: u16,
    config: Arc<rustls::ClientConfig>,
    (method, path): (&str, &str),
    fields: Option<&Value>,
    stop: &AtomicBool,
) -> Result<(u16, Vec<u8>), Fault> {
    let socket = open(addresses, stop)?;
    // From the open connection on: an address that did not answer takes nothing from the next one.
    let deadline = Instant::now() + if path == COMPLETE_PATH { COMPLETE_TIMEOUT } else { TIMEOUT };
    socket.set_read_timeout(Some(LOOK)).and_then(|()| socket.set_write_timeout(Some(LOOK))).map_err(fault)?;
    let mut socket = Patient { socket, deadline, stop };
    // A scope names an interface of this machine; the primary has no use for it.
    let (host, _) = split_scope(address);
    let name = ServerName::try_from(host.trim_end_matches('.').to_string()).map_err(|error| Fault::Invalid(error.to_string()))?;
    let mut link = rustls::ClientConnection::new(config, name).map_err(|error| Fault::Invalid(error.to_string()))?;
    let mut stream = rustls::Stream::new(&mut link, &mut socket);

    let body = fields.map(Value::to_json).unwrap_or_default();
    let shown = if host.contains(':') { format!("[{host}]") } else { host.to_string() };
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {shown}:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body.as_bytes())).and_then(|()| stream.flush()).map_err(fault)?;
    read_answer(&mut stream)
}

/// The status and the body of one HTTP/1.1 answer.
fn read_answer(stream: &mut impl Read) -> Result<(u16, Vec<u8>), Fault> {
    let invalid = |why: &str| Fault::Invalid(why.into());
    let mut raw = Vec::new();
    let mut open = true;
    loop {
        if let Some(end) = raw.windows(4).position(|four| four == b"\r\n\r\n") {
            let head = std::str::from_utf8(&raw[..end]).map_err(|_| invalid("invalid pairing response"))?;
            let mut lines = head.split("\r\n");
            let status: u16 = lines
                .next()
                .filter(|line| line.starts_with("HTTP/1."))
                .and_then(|line| line.split(' ').nth(1))
                .and_then(|code| code.parse().ok())
                .ok_or_else(|| invalid("invalid pairing response"))?;
            let header = |name: &str| {
                head.split("\r\n").skip(1).filter_map(|line| line.split_once(':')).find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.trim())
            };
            let length = header("content-length").map(|text| text.parse::<usize>().map_err(|_| invalid("invalid pairing response"))).transpose()?;
            let chunked = header("transfer-encoding").is_some_and(|text| text.eq_ignore_ascii_case("chunked"));
            let body = &raw[end + 4..];
            let whole = if chunked { unchunked(body)? } else { length.filter(|length| body.len() >= *length).map(|length| body[..length].to_vec()) };
            if whole.as_ref().map_or(body.len(), Vec::len) > ANSWER_MAX || length.is_some_and(|length| length > ANSWER_MAX) {
                return Err(invalid("oversize pairing response"));
            }
            if let Some(whole) = whole {
                return Ok((status, whole));
            }
            if !open {
                // Only an answer that states no length ends with its connection.
                return if chunked || length.is_some() { Err(Fault::Network("the connection was cut".into())) } else { Ok((status, body.to_vec())) };
            }
        } else if !open {
            return Err(Fault::Network("the connection was cut".into()));
        }
        if raw.len() > 3 * ANSWER_MAX {
            return Err(invalid("oversize pairing response"));
        }
        let mut part = [0u8; 8192];
        match stream.read(&mut part) {
            Ok(0) => open = false,
            Ok(count) => raw.extend_from_slice(&part[..count]),
            // Closed without a goodbye: `open` decides whether what came is a whole answer.
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => open = false,
            Err(error) => return Err(fault(error)),
        }
    }
}

/// The text of a chunked body; None while its last chunk has not come.
fn unchunked(mut rest: &[u8]) -> Result<Option<Vec<u8>>, Fault> {
    let mut whole = Vec::new();
    loop {
        let Some(end) = rest.windows(2).position(|two| two == b"\r\n") else { return Ok(None) };
        let size = std::str::from_utf8(&rest[..end])
            .ok()
            .and_then(|line| usize::from_str_radix(line.split(';').next()?.trim(), 16).ok())
            .filter(|size| *size <= ANSWER_MAX)
            .ok_or_else(|| Fault::Invalid("invalid pairing response".into()))?;
        rest = &rest[end + 2..];
        if size == 0 {
            return Ok(Some(whole));
        }
        if rest.len() < size + 2 {
            return Ok(None);
        }
        whole.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
}

/// A primary's answers to this node.
pub trait Wire {
    /// One call: the status and the JSON object that came with it.
    ///
    /// # Errors
    /// [`Fault`] when there is no such answer.
    fn call(&self, method: &str, path: &str, fields: &Value) -> Result<(u16, Value), Fault>;
}

/// A primary whose identity and CA were checked.
pub struct PrimaryLink {
    pub node: String,
    pub ca_fingerprint: String,
    address: String,
    port: u16,
    config: Arc<rustls::ClientConfig>,
    stop: Arc<AtomicBool>,
}

impl PrimaryLink {
    /// Contacts the primary at `address`: takes its public CA (the one `pinned` already holds for
    /// `expected_id`, else the one it shows), then verifies who answers under it.
    ///
    /// # Errors
    /// The primary cannot be reached or verified, or its renewed pin cannot be saved.
    pub fn connect(
        address: &str,
        port: u16,
        expected_id: Option<&str>,
        expected_ca: Option<&str>,
        pinned: &dyn Fn(&str) -> Option<Vec<u8>>,
        refresh: &dyn Fn(&str, &[u8]) -> Result<(), String>,
        stop: &Arc<AtomicBool>,
    ) -> Result<PrimaryLink, Fault> {
        if !is_address(address) || port == 0 {
            return Err(Fault::Invalid("invalid primary address".into()));
        }
        let held = expected_id.and_then(pinned);
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        if let Some(der) = held.as_deref().and_then(single_certificate).filter(|der| current_authority(der, now)) {
            match Self::verify(address, port, expected_id, expected_ca, &der, stop) {
                Ok(Some(link)) => {
                    link.refresh_pin(&der, held.as_deref(), pinned, |_| {
                        Err("the saved authority changed during the connection; try again".into())
                    })?;
                    return Ok(link);
                }
                Ok(None) => {}
                Err(Fault::Network(why)) if why.starts_with("invalid peer certificate") => {}
                Err(fault) => return Err(fault),
            }
        }
        // No credentials are sent while reading the public certificate.
        let shown = match send(address, port, tls_config(None)?, ("GET", CA_PATH), None, stop)? {
            (200, pem) => pem,
            (status, _) => return Err(Fault::Invalid(format!("it showed no certificate authority (status {status})"))),
        };
        let der = single_certificate(&shown).ok_or_else(|| Fault::Invalid("primary CA unavailable".into()))?;
        if let (Some(node), Some(held)) = (expected_id, held.as_deref())
            && !single_certificate(held).is_some_and(|old| same_authority(&old, &der, now))
        {
            return Err(Self::other_ca(node));
        }
        let link = Self::verify(address, port, expected_id, expected_ca, &der, stop)?
            .ok_or_else(|| Fault::Invalid("gate identity does not match the primary".into()))?;
        link.refresh_pin(&der, held.as_deref(), pinned, |node| {
            if expected_ca.is_some() {
                Ok(())
            } else {
                refresh(node, &shown)
            }
        })?;
        Ok(link)
    }

    fn verify(
        address: &str, port: u16, expected_id: Option<&str>, expected_ca: Option<&str>, der: &[u8], stop: &Arc<AtomicBool>,
    ) -> Result<Option<Self>, Fault> {
        let invalid = |why: &str| Fault::Invalid(why.into());
        if !current_authority(der, time::OffsetDateTime::now_utc().unix_timestamp()) {
            return Err(invalid("the primary's authority is outside its validity dates or is not a CA"));
        }
        let ca_fingerprint = fingerprint(der);
        if expected_ca.is_some_and(|expected| expected != ca_fingerprint) {
            return Err(invalid("primary CA changed since the request"));
        }
        let holder = Arc::new(Holder::new(port, expected_id));
        let config = tls_config(Some((der, holder.clone())))?;
        let (status, raw) = send(address, port, config.clone(), ("GET", INFO_PATH), None, stop)?;
        if status != 200 {
            return Err(Fault::Invalid(format!("it did not say which node it is (status {status})")));
        }
        let info = object(&raw)?;
        let field = |name: &str| info.get(name).and_then(Value::as_str);
        let node = field("node_id").filter(|node| {
            is_node_id(node) && expected_id.is_none_or(|expected| expected == *node) && field("primary_id") == Some(*node)
        });
        let node = node.ok_or_else(|| invalid("gate identity does not match the primary"))?.to_string();
        holder.belongs_to(&node).map_err(Fault::Invalid)?;
        if field("ca_fingerprint_sha256") != Some(&ca_fingerprint) {
            if expected_ca.is_some() {
                return Err(invalid("primary CA changed since the request"));
            }
            return Ok(None);
        }
        Ok(Some(Self { node, ca_fingerprint, address: address.into(), port, config, stop: stop.clone() }))
    }

    fn refresh_pin(
        &self, der: &[u8], originally_held: Option<&[u8]>, pinned: &dyn Fn(&str) -> Option<Vec<u8>>,
        refresh: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<(), Fault> {
        match pinned(&self.node) {
            Some(current) => {
                let old = single_certificate(&current).ok_or_else(|| Self::other_ca(&self.node))?;
                if !same_authority(&old, der, time::OffsetDateTime::now_utc().unix_timestamp()) {
                    return Err(Self::other_ca(&self.node));
                }
                if old != der {
                    refresh(&self.node).map_err(Fault::Invalid)?;
                }
            }
            None if originally_held.is_some() => {
                return Err(Fault::Invalid("the saved authority was removed during the connection; try again".into()));
            }
            None => {}
        }
        Ok(())
    }

    fn other_ca(node: &str) -> Fault {
        Fault::Invalid(format!(
            "its certificate is not from the authority this machine remembers for it. If you are sure that it is the \
             right primary, delete ~/.ragon/nodes/{node}/ca.pem and try again"
        ))
    }

}

impl Wire for PrimaryLink {
    fn call(&self, method: &str, path: &str, fields: &Value) -> Result<(u16, Value), Fault> {
        let (status, raw) = send(&self.address, self.port, self.config.clone(), (method, path), Some(fields), &self.stop)?;
        Ok((status, object(&raw)?))
    }
}

fn object(raw: &[u8]) -> Result<Value, Fault> {
    std::str::from_utf8(raw)
        .ok()
        .and_then(|text| json::parse(text).ok())
        .filter(|value| matches!(value, Value::Object(_)))
        .ok_or_else(|| Fault::Invalid("invalid pairing response".into()))
}

/// Signs `values` with this node's OpenSSH private key, as a primary verifies it: Ed25519 over
/// Python's `json.dumps` of the version and the values, in hex. None for a key of another kind, a
/// key with a passphrase, or text that is not ASCII (which no field may hold).
pub fn proof(private_key: &str, values: &[Option<&str>]) -> Option<String> {
    if values.iter().flatten().any(|text| !text.bytes().all(|b| (b' '..=b'~').contains(&b))) {
        return None;
    }
    let listed: Vec<String> = std::iter::once(Some(PROOF_VERSION))
        .chain(values.iter().copied())
        .map(|value| value.map_or_else(|| "null".to_string(), |text| Value::str(text).to_json()))
        .collect();
    let message = format!("[{}]", listed.join(", "));
    let pair = ed25519_key(private_key)?;
    Some(pair.sign(message.as_bytes()).as_ref().iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Reads an unencrypted Ed25519 key in OpenSSH's own format (PROTOCOL.key).
fn ed25519_key(text: &str) -> Option<Ed25519KeyPair> {
    let inner = text.split_once(KEY_BEGIN)?.1.split_once(KEY_END)?.0;
    let encoded: String = inner.chars().filter(|c| !c.is_whitespace()).map(|c| if c == '+' { '-' } else if c == '/' { '_' } else { c }).collect();
    let bytes = base64_url_decode(&encoded).ok()?;
    let mut rest = bytes.strip_prefix(KEY_MAGIC)?;
    let (cipher, kdf, _options) = (field(&mut rest)?, field(&mut rest)?, field(&mut rest)?);
    if cipher != b"none" || kdf != b"none" || number(&mut rest)? != 1 {
        return None;
    }
    let _public = field(&mut rest)?;
    let mut private = field(&mut rest)?;
    if number(&mut private)? != number(&mut private)? || field(&mut private)? != ED25519 {
        return None;
    }
    let public = field(&mut private)?;
    let seed = field(&mut private)?.get(..32)?;
    let pair = Ed25519KeyPair::from_seed_and_public_key(seed, public).ok()?;
    (pair.public_key().as_ref() == public).then_some(pair)
}

fn number(rest: &mut &[u8]) -> Option<u32> {
    let (head, tail) = rest.split_first_chunk::<4>()?;
    *rest = tail;
    Some(u32::from_be_bytes(*head))
}

fn field<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let length = number(rest)? as usize;
    let (head, tail) = rest.split_at_checked(length)?;
    *rest = tail;
    Some(head)
}

#[cfg(test)]
mod tests {
    #[test]
    fn checks_the_shared_authority_cases() {
        let fixture = json::parse(include_str!("../../vectors/pairing-authorities.json")).unwrap();
        let Value::Number(epoch) = *fixture.get("epoch").unwrap() else { panic!("missing epoch") };
        let certs = fixture.get("certificates").unwrap();
        let Value::Object(cases) = fixture.get("cases").unwrap() else { panic!("missing cases") };
        for (case, item) in cases {
            let [Value::String(held), Value::String(shown), Value::Bool(expected)] = item.as_array().unwrap().as_slice() else {
                panic!("invalid case: {case}");
            };
            let parse = |name| single_certificate(certs.get(name).unwrap().as_str().unwrap().as_bytes());
            let accepted = parse(held).zip(parse(shown)).is_some_and(|(old, new)| same_authority(&old, &new, epoch as i64));
            assert_eq!(accepted, *expected, "{case}");
        }
    }

    use super::*;

    #[test]
    fn a_typed_primary_is_a_name_or_an_address() {
        for good in ["primary.example", "Primary", "192.0.2.41", "2001:db8::41", "fe80::1%en0", "a.b.", "xn--bcher-kva.example"] {
            assert!(is_address(good), "{good}");
        }
        for bad in ["", "a b", "a/b", "-a.example", "a..b", "192.0.2.41%en0", "fe80::1%", "fe80::1%e n", "a:8000", "https://a", "b\u{fc}cher", "a_b", "x\x1b[2J"] {
            assert!(!is_address(bad), "{bad}");
        }
        assert!(!is_address(&"a.".repeat(127)));
    }

    #[test]
    fn an_answer_ends_where_it_says_it_ends() {
        let read = |text: &str| read_answer(&mut text.as_bytes());
        assert_eq!(read("HTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\n{}and more"), Ok((201, b"{}".to_vec())));
        assert_eq!(read("HTTP/1.0 200 OK\r\n\r\n{\"a\":1}"), Ok((200, b"{\"a\":1}".to_vec())));
        assert_eq!(read("HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n1\r\n{\r\n1;x\r\n}\r\n0\r\n\r\n"), Ok((200, b"{}".to_vec())));
        let cut = Err(Fault::Network("the connection was cut".into()));
        assert_eq!(read("HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n{}"), cut);
        assert_eq!(read("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n"), cut);
        assert_eq!(read("HTTP/1.1 200 OK\r\nConte"), cut);
        let oversize = Err(Fault::Invalid("oversize pairing response".into()));
        assert_eq!(read(&format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", ANSWER_MAX + 1)), oversize);
        assert_eq!(read(&format!("HTTP/1.1 200 OK\r\n\r\n{}", "x".repeat(ANSWER_MAX + 1))), oversize);
        assert_eq!(read("SSH-2.0-OpenSSH\r\n\r\n"), Err(Fault::Invalid("invalid pairing response".into())));
    }

    /// An address that never answers a connect. A Mac says nothing for a port that is bound and does not
    /// listen. Linux refuses there, but drops every attempt once a listener's queue is full, which newer
    /// Macs reset. (Windows refuses both at once, so there is no such address there.)
    #[cfg(unix)]
    fn silent_address() -> (SocketAddr, impl Sized) {
        use socket2::{Domain, Socket, Type};
        let socket = Socket::new(Domain::IPV4, Type::STREAM, None).unwrap();
        socket.bind(&SocketAddr::from(([127, 0, 0, 1], 0)).into()).unwrap();
        let address = socket.local_addr().unwrap().as_socket().unwrap();
        let attempt = || TcpStream::connect_timeout(&address, Duration::from_millis(300));
        let mut queued = Vec::new();
        let mut last = attempt();
        if last.as_ref().is_err_and(|error| error.kind() == io::ErrorKind::ConnectionRefused) {
            socket.listen(1).unwrap();
            last = attempt();
            while let Ok(open) = last {
                queued.push(open);
                assert!(queued.len() < 64, "the queue never fills");
                last = attempt();
            }
        }
        let why = last.expect_err("a port that does not listen took a connection").kind();
        assert_eq!(why, io::ErrorKind::TimedOut, "the address answers");
        (address, (socket, queued))
    }

    /// A primary's gate that answers one request with `{}` after `delay`.
    #[cfg(unix)]
    fn gate(delay: Duration) -> SocketAddr {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let certificate = rcgen::CertificateParams::new(vec!["primary".to_string()]).unwrap().self_signed(&key).unwrap();
        let private = rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into());
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate.der().clone()], private)
            .unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            let mut link = rustls::StreamOwned::new(rustls::ServerConnection::new(Arc::new(config)).unwrap(), socket);
            let _ = link.read(&mut [0u8; 4096]).unwrap();
            std::thread::sleep(delay);
            link.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}").unwrap();
        });
        address
    }

    #[cfg(unix)]
    #[test]
    fn a_primary_is_reached_when_its_first_address_never_answers() {
        let (silent, _held) = silent_address();
        // The gate's answer takes longer than what the first address would have left of one deadline.
        let addresses = [silent, gate(TIMEOUT - NEXT_ADDRESS + Duration::from_secs(1))];
        let answer = exchange(&addresses, "primary", 8000, tls_config(None).unwrap(), ("GET", CA_PATH), None, &AtomicBool::new(false));
        assert_eq!(answer, Ok((200, b"{}".to_vec())));
    }

    #[cfg(unix)]
    #[test]
    fn ctrl_c_ends_a_connect_that_waits() {
        let (silent, _held) = silent_address();
        let stop = AtomicBool::new(false);
        let took = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(300));
                stop.store(true, Ordering::SeqCst);
            });
            let started = Instant::now();
            let answer = exchange(&[silent, silent], "primary", 8000, tls_config(None).unwrap(), ("GET", CA_PATH), None, &stop);
            assert_eq!(answer, Err(Fault::Stopped));
            started.elapsed()
        });
        assert!(took < Duration::from_secs(2), "{took:?}");
    }

    #[test]
    fn at_the_doors_port_a_certificate_without_a_role_has_to_name_the_primary_too() {
        let certificate = |name: &str| {
            let mut params = rcgen::CertificateParams::new(vec![name.to_string()]).unwrap();
            params.distinguished_name = rcgen::DistinguishedName::new();
            params.self_signed(&rcgen::KeyPair::generate().unwrap()).unwrap().der().to_vec()
        };
        for (port, name, passes) in [(DOOR_PORT, "box.local", false), (DEFAULT_PORT, "box.local", true), (DOOR_PORT, "primary-a.node.ragon.internal", true)] {
            assert_eq!(Holder::new(port, Some("primary-a")).check(&certificate(name)).is_ok(), passes, "{port} {name}");
            let holder = Holder::new(port, None);
            assert_eq!(holder.check(&certificate(name)), Ok(()), "nobody said an id yet");
            assert_eq!(holder.belongs_to("primary-a").is_ok(), passes, "{port} {name}");
        }
        // No certificate can name such an id.
        let long = "a".repeat(64);
        assert!(is_node_id(&long) && Holder::new(DOOR_PORT, Some(&long)).check(&certificate("box.local")).is_err());
    }

    #[test]
    fn the_last_address_says_why_nobody_was_reached() {
        let unused = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let go = AtomicBool::new(false);
        assert!(matches!(open(&[unused, unused], &go), Err(Fault::Network(why)) if why != "the name has no address"));
        assert!(matches!(open(&[], &go), Err(Fault::Network(why)) if why == "the name has no address"));
    }
}
