//! One signal of one batch: a lookup, a checked address, a new TLS connection, one `POST`.

use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore};

use crate::net::{Net, forbidden};
use crate::settings::{Collector, Settings};

const CONNECT: Duration = Duration::from_secs(5);
/// For everything after the connection stands.
const EXCHANGE: Duration = Duration::from_secs(15);
const ANSWER_MAX: usize = 64 * 1024;

/// Export waits after this until the collector is set again (O7).
pub const MOVED: &str = "the collector's name leads to another address than the approved one; \
    set the collector again to approve it";

/// Why a batch was not taken. No text of the collector is in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The name has no address.
    Lookup,
    /// The name, or one of its answers, stands for an address that cannot be a collector.
    Address(&'static str),
    /// One of its answers was not there when the owner approved the collector.
    Moved,
    Unreachable,
    /// Not the collector's certificate, or no TLS at all.
    Certificate,
    Redirect(u16),
    Credential(u16),
    Status(u16),
    /// The answer was not HTTP, or did not come in time.
    Answer,
    /// The collector took the batch and refused some of it.
    Partial,
    /// The generation ended.
    Cut,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Lookup => f.write_str("the collector's name has no address"),
            Refusal::Address(why) => write!(f, "the collector's name leads to {why}"),
            Refusal::Moved => f.write_str(MOVED),
            Refusal::Unreachable => f.write_str("the collector cannot be reached"),
            Refusal::Certificate => f.write_str("the collector's certificate is not accepted"),
            Refusal::Redirect(n) => write!(f, "the collector redirects (HTTP {n}); not followed"),
            Refusal::Credential(n) => write!(f, "the collector refuses the token (HTTP {n})"),
            Refusal::Status(n) => write!(f, "the collector answers HTTP {n}"),
            Refusal::Answer => f.write_str("the collector gives no valid answer"),
            Refusal::Partial => f.write_str("the collector refused some records"),
            Refusal::Cut => f.write_str("export ended"),
        }
    }
}

/// The certificates that may vouch for the collector: its own authority if one is set, and then no
/// other, else the machine's list.
pub fn tls_config(settings: &Settings) -> Result<Arc<ClientConfig>, String> {
    let mut roots = RootCertStore::empty();
    match &settings.ca_pem {
        Some(pem) => {
            for certificate in CertificateDer::pem_slice_iter(pem.as_bytes()) {
                certificate
                    .map_err(|_| ())
                    .and_then(|c| roots.add(c).map_err(|_| ()))
                    .map_err(|()| "ca_pem is not a certificate")?;
            }
        }
        None => {
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        }
    }
    if roots.is_empty() {
        return Err("no certificate authority to check the collector with".into());
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Holds the socket of the send that is running, so that a cut can reset it.
pub trait Guard {
    /// `false`: the generation ended, and no connection is to be made.
    fn stands(&self) -> bool;
    /// `false`: the generation ended, and the socket is not to be used.
    fn open(&self, stream: &TcpStream) -> bool;
    fn close(&self);
}

/// Every address the collector's name stands for now, if each could be a collector's.
pub fn addresses(net: &dyn Net, collector: &Collector) -> Result<Vec<IpAddr>, Refusal> {
    let answers = net
        .resolve(&collector.host, collector.port)
        .map_err(|_| Refusal::Lookup)?;
    // One forbidden answer among good ones is still a name somebody points at this machine.
    if let Some(why) = answers.iter().find_map(|ip| forbidden(*ip)) {
        return Err(Refusal::Address(why));
    }
    if answers.is_empty() {
        return Err(Refusal::Lookup);
    }
    Ok(answers)
}

/// Sends `body` to `/v1/{signal}`. Tried once: a batch that fails is dropped by the caller.
pub fn post(
    net: &dyn Net,
    guard: &dyn Guard,
    tls: &Arc<ClientConfig>,
    settings: &Settings,
    signal: &str,
    body: &[u8],
) -> Result<(), Refusal> {
    let collector = &settings.collector;
    let answers = addresses(net, collector)?;
    // The whole answer: an address that joined the approved ones is as new as one that replaced them.
    if answers.iter().any(|ip| !settings.approved.contains(ip)) {
        return Err(Refusal::Moved);
    }
    let ip = *answers.first().ok_or(Refusal::Lookup)?;
    // The resolver may have taken long.
    if !guard.stands() {
        return Err(Refusal::Cut);
    }
    let stream = net
        .connect(SocketAddr::new(ip, collector.port), CONNECT)
        .map_err(|_| Refusal::Unreachable)?;
    // A cut resets the connection: what the kernel has not sent yet is thrown away.
    let _ = socket2::SockRef::from(&stream).set_linger(Some(Duration::ZERO));
    if !guard.open(&stream) {
        return Err(Refusal::Cut);
    }
    let result = exchange(stream, tls, settings, signal, body);
    guard.close();
    result
}

fn exchange(
    stream: TcpStream,
    tls: &Arc<ClientConfig>,
    settings: &Settings,
    signal: &str,
    body: &[u8],
) -> Result<(), Refusal> {
    let name =
        ServerName::try_from(settings.collector.host.clone()).map_err(|_| Refusal::Certificate)?;
    let session = ClientConnection::new(tls.clone(), name).map_err(|_| Refusal::Certificate)?;
    let timed = Timed {
        stream,
        until: Instant::now() + EXCHANGE,
    };
    let mut tls = rustls::StreamOwned::new(session, timed);
    // The handshake first: the token leaves only for a collector whose certificate was accepted.
    while tls.conn.is_handshaking() {
        tls.conn.complete_io(&mut tls.sock).map_err(handshake)?;
    }
    let head = format!(
        "POST /v1/{signal} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        settings.collector.authority(),
        settings.token,
        body.len()
    );
    // A collector that refuses may answer and close before it has read the body.
    let sent = tls
        .write_all(head.as_bytes())
        .and_then(|()| tls.write_all(body))
        .and_then(|()| tls.flush());
    let (status, answer) = answer(&mut tls).ok_or(Refusal::Answer)?;
    match status {
        200..=299 if sent.is_err() => Err(Refusal::Answer),
        200..=299 if refused_some(&answer) => Err(Refusal::Partial),
        200..=299 => Ok(()),
        300..=399 => Err(Refusal::Redirect(status)),
        401 | 403 | 407 => Err(Refusal::Credential(status)),
        _ => Err(Refusal::Status(status)),
    }
}

fn handshake(e: io::Error) -> Refusal {
    match e.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()) {
        Some(_) => Refusal::Certificate,
        None => Refusal::Answer,
    }
}

/// The status and the body, as far as it came. Nothing in the head but the status is used.
fn answer(from: &mut dyn Read) -> Option<(u16, Vec<u8>)> {
    let mut got = Vec::new();
    let mut buffer = [0; 4096];
    while got.len() < ANSWER_MAX {
        match from.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => got.extend_from_slice(&buffer[..n]),
        }
    }
    let end = got.windows(4).position(|w| w == b"\r\n\r\n")?;
    let line = std::str::from_utf8(got[..end].split(|b| *b == b'\r').next()?).ok()?;
    let mut words = line.split(' ');
    if !matches!(words.next()?, "HTTP/1.1" | "HTTP/1.0") {
        return None;
    }
    let status = words.next()?.parse().ok().filter(|n| *n >= 200)?;
    Some((status, got.split_off(end + 4)))
}

/// Whether an OTLP `partialSuccess` counts refused records. The body may be chunked, so the JSON is
/// looked for between its braces.
fn refused_some(body: &[u8]) -> bool {
    let from = body.iter().position(|b| *b == b'{');
    let to = body.iter().rposition(|b| *b == b'}');
    let (Some(from), Some(to)) = (from, to) else {
        return false;
    };
    let value: Option<serde_json::Value> = body
        .get(from..=to)
        .and_then(|json| serde_json::from_slice(json).ok());
    let partial = value.as_ref().and_then(|v| v.get("partialSuccess"));
    partial.and_then(|p| p.as_object()).is_some_and(|partial| {
        partial.iter().any(|(key, n)| {
            key.starts_with("rejected") && !matches!(n.to_string().trim_matches('"'), "0" | "null")
        })
    })
}

/// A socket whose reads and writes all end at one moment.
struct Timed {
    stream: TcpStream,
    until: Instant,
}

impl Timed {
    fn left(&self) -> io::Result<Option<Duration>> {
        match self.until.saturating_duration_since(Instant::now()) {
            Duration::ZERO => Err(io::ErrorKind::TimedOut.into()),
            left => Ok(Some(left)),
        }
    }
}

impl Read for Timed {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(self.left()?)?;
        self.stream.read(buffer)
    }
}

impl Write for Timed {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(self.left()?)?;
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}
