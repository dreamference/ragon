//! What a node without Python says to a primary when it asks to be paired: HTTPS under one pinned
//! authority, and the proof that this node holds the key it submitted.
//!
//! The rules are the Linux node's (dreamference/node/secondary_pairing.py `_connect`, `_send`;
//! pairing_proof.py). First contact reads the primary's public CA and nothing else; every later
//! call is verified against that one certificate. The CA belongs to one node, so the name in the
//! gate's certificate is not compared: a primary may be reached at a typed address. The admin
//! compares the two displayed codes before approving, which is what catches a wrong first contact.

use std::io::{self, Read, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use ragon_supervisor::job_cli::base64_url_decode;
use ragon_supervisor::json::{self, Value};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use sha2::{Digest, Sha256};

pub const CA_PATH: &str = "/ragon/v1/ca.pem";
pub const INFO_PATH: &str = "/ragon/v1/info";
pub const REQUESTS_PATH: &str = "/ragon/v1/nodes/pairing/requests";
pub const STATUS_PATH: &str = "/ragon/v1/nodes/pairing/status";
pub const PREPARE_PATH: &str = "/ragon/v1/nodes/pairing/prepare";
pub const COMPLETE_PATH: &str = "/ragon/v1/nodes/pairing/complete";
/// The model port, where a primary's gate also answers for accounts (`DEFAULT_MODEL_PORT`).
pub const DEFAULT_PORT: u16 = 8000;

const TIMEOUT: Duration = Duration::from_secs(10);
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
    let text = std::str::from_utf8(pem).ok()?;
    if text.matches("-----BEGIN ").count() != 1 {
        return None;
    }
    crate::ca::pem_der(pem, "CERTIFICATE")
}

/// A certificate's fingerprint as a primary's info gives it: upper-case pairs joined by colons.
fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|byte| format!("{byte:02X}")).collect::<Vec<_>>().join(":")
}

/// Trusts one authority whatever the certificate's name; without one, anything (first contact).
#[derive(Debug)]
struct OneAuthority {
    roots: Option<rustls::RootCertStore>,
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
        if let Some(roots) = &self.roots {
            let leaf = rustls::server::ParsedCertificate::try_from(end_entity)?;
            let algorithms = self.provider.signature_verification_algorithms.all;
            rustls::client::verify_server_cert_signed_by_trust_anchor(&leaf, roots, intermediates, now, algorithms)?;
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

fn tls_config(authority: Option<&[u8]>) -> Result<Arc<rustls::ClientConfig>, Fault> {
    let invalid = |error: rustls::Error| Fault::Invalid(error.to_string());
    let roots = authority
        .map(|der| {
            let mut roots = rustls::RootCertStore::empty();
            roots.add(CertificateDer::from(der.to_vec())).map(|()| roots)
        })
        .transpose()
        .map_err(invalid)?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().map_err(invalid)?;
    let verifier = Arc::new(OneAuthority { roots, provider });
    Ok(Arc::new(builder.dangerous().with_custom_certificate_verifier(verifier).with_no_client_auth()))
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

/// One request over a connection of its own: no redirect is followed and no proxy setting is read.
fn send(
    address: &str,
    port: u16,
    config: Arc<rustls::ClientConfig>,
    (method, path): (&str, &str),
    fields: Option<&Value>,
    stop: &AtomicBool,
) -> Result<(u16, Vec<u8>), Fault> {
    let timeout = if path == COMPLETE_PATH { COMPLETE_TIMEOUT } else { TIMEOUT };
    let deadline = Instant::now() + timeout;
    let addresses = (address, port).to_socket_addrs().map_err(fault)?;
    let mut last = Fault::Network("the name has no address".into());
    let mut socket = None;
    for candidate in addresses {
        if stop.load(Ordering::SeqCst) {
            return Err(Fault::Stopped);
        }
        match TcpStream::connect_timeout(&candidate, TIMEOUT) {
            Ok(open) => {
                socket = Some(open);
                break;
            }
            Err(error) => last = fault(error),
        }
    }
    let Some(socket) = socket else { return Err(last) };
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
    /// The address is none, nobody answers, or who answers is not this primary: another id, a
    /// node that is no primary itself, or a CA other than the one it had before.
    pub fn connect(
        address: &str,
        port: u16,
        expected_id: Option<&str>,
        expected_ca: Option<&str>,
        pinned: &dyn Fn(&str) -> Option<Vec<u8>>,
        stop: &Arc<AtomicBool>,
    ) -> Result<PrimaryLink, Fault> {
        let invalid = |why: &str| Fault::Invalid(why.into());
        if !is_address(address) || port == 0 {
            return Err(invalid("invalid primary address"));
        }
        let pem = match expected_id.and_then(pinned) {
            Some(pem) => pem,
            None => match send(address, port, tls_config(None)?, ("GET", CA_PATH), None, stop)? {
                (200, pem) => pem,
                _ => return Err(invalid("primary CA unavailable")),
            },
        };
        let der = single_certificate(&pem).ok_or_else(|| invalid("primary CA unavailable"))?;
        let ca_fingerprint = fingerprint(&der);
        if expected_ca.is_some_and(|expected| expected != ca_fingerprint) {
            return Err(invalid("primary CA changed since the request"));
        }
        let config = tls_config(Some(&der))?;
        let (status, raw) = send(address, port, config.clone(), ("GET", INFO_PATH), None, stop)?;
        let info = object(&raw)?;
        let field = |name: &str| info.get(name).and_then(Value::as_str);
        let node = field("node_id").filter(|node| {
            status == 200
                && is_node_id(node)
                && expected_id.is_none_or(|expected| expected == *node)
                && field("primary_id") == Some(*node)
                && field("ca_fingerprint_sha256") == Some(&ca_fingerprint)
        });
        let node = node.ok_or_else(|| invalid("gate identity does not match the primary"))?.to_string();
        if pinned(&node).is_some_and(|held| single_certificate(&held).map(|der| fingerprint(&der)) != Some(ca_fingerprint.clone())) {
            return Err(invalid("primary CA changed"));
        }
        Ok(PrimaryLink { node, ca_fingerprint, address: address.into(), port, config, stop: stop.clone() })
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
}

#[cfg(test)]
mod known_bug_1324 {
    use super::*;
    use std::net::{SocketAddr, TcpListener};

    /// Fills the accept queue of a listener that is never accepted from, so that a further connect
    /// to it gets no answer (Linux drops its SYN). Returns the streams that hold the queue.
    fn fill_queue(target: SocketAddr) -> Vec<TcpStream> {
        let mut held = Vec::new();
        for _ in 0..200 {
            if let Ok(stream) = TcpStream::connect_timeout(&target, Duration::from_millis(20)) {
                held.push(stream);
            }
        }
        assert!(TcpStream::connect_timeout(&target, Duration::from_millis(300)).is_err(), "the fixture must not answer");
        held
    }

    /// Box 1: the first address of a name never answers; the second answers and closes at once. The
    /// call must reach the second address and must not report that the primary never answered, since
    /// it did. Under the bug the 10 s deadline (set before the addresses) has passed when the first
    /// address gives up, so the second fails at once with "the primary did not answer in time".
    #[test]
    #[ignore = "bug #1324"]
    fn a_first_address_that_never_answers_leaves_the_second_its_turn() {
        let answer = TcpListener::bind("127.0.0.1:0").expect("bind the answering listener");
        let port = answer.local_addr().expect("address").port();
        let Ok(hole) = TcpListener::bind(("::1", port)) else {
            eprintln!("skipped: no IPv6 loopback to hold the first address");
            return;
        };
        let order: Vec<SocketAddr> = ("localhost", port).to_socket_addrs().expect("resolve").collect();
        assert!(order.first().is_some_and(SocketAddr::is_ipv6), "localhost must resolve to ::1 first: {order:?}");
        let held = fill_queue(SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port)));
        let server = std::thread::spawn(move || drop(answer.accept().expect("accept")));
        let stop = AtomicBool::new(false);
        let outcome = send("localhost", port, tls_config(None).expect("tls"), ("GET", CA_PATH), None, &stop);
        server.join().expect("server thread");
        drop((held, hole));
        match outcome {
            Err(Fault::Network(text)) => assert!(!text.contains("did not answer in time"), "the second address was not tried in time: {text}"),
            other => panic!("expected the connection to be cut by the answering listener, got {other:?}"),
        }
    }

    /// Box 2: Ctrl-C is looked at only between addresses, so a call that waits on a connect keeps the
    /// person waiting up to the whole connect time (10 s) after Ctrl-C.
    #[test]
    #[ignore = "bug #1324"]
    fn ctrl_c_stops_a_call_that_waits_on_a_connect_at_once() {
        let hole = TcpListener::bind("127.0.0.1:0").expect("bind the black hole");
        let target = hole.local_addr().expect("address");
        let held = fill_queue(target);
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(200));
                stop.store(true, Ordering::SeqCst);
            });
            let started = Instant::now();
            let outcome = send("127.0.0.1", target.port(), tls_config(None).expect("tls"), ("GET", CA_PATH), None, &stop);
            let took = started.elapsed();
            assert!(took < Duration::from_secs(2), "Ctrl-C was looked at only after {took:?}");
            assert!(matches!(outcome, Err(Fault::Stopped)), "{outcome:?}");
        });
        drop((held, hole));
    }
}
