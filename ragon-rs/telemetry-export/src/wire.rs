//! One signal of one batch: a lookup, a checked address, a new TLS connection, one `POST`.

use std::io::{self, BufRead, BufReader, Read, Write};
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
/// The whole answer, head and chunk sizes included.
const ANSWER_MAX: u64 = 64 * 1024;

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
    /// The answer was not HTTP, not JSON, too long, or did not come whole and in time.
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
    // Another approved address when one takes no connection. Nothing was sent to that one.
    let until = Instant::now() + CONNECT;
    let mut connected = None;
    for (tried, ip) in answers.iter().enumerate() {
        // The resolver, or the address before, may have taken long.
        if !guard.stands() {
            return Err(Refusal::Cut);
        }
        // What is left of the one time limit, shared with the addresses still to try.
        let to_try = u32::try_from(answers.len() - tried).unwrap_or(u32::MAX);
        let share = until.saturating_duration_since(Instant::now()) / to_try;
        if share.is_zero() {
            break;
        }
        if let Ok(stream) = net.connect(SocketAddr::new(*ip, collector.port), share) {
            connected = Some(stream);
            break;
        }
    }
    let stream = connected.ok_or(Refusal::Unreachable)?;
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
    answer(&mut tls)?;
    // A "yes" to a batch that did not leave whole is none.
    sent.map_err(|_| Refusal::Answer)
}

fn handshake(e: io::Error) -> Refusal {
    match e.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()) {
        Some(_) => Refusal::Certificate,
        None => Refusal::Answer,
    }
}

/// Whether the collector took the batch. A "yes" is believed only when the whole answer was read: a missing part may
/// be the one that counts refused records. Nothing in the head but the status and the framing is used.
fn answer(from: &mut dyn Read) -> Result<(), Refusal> {
    let mut from = BufReader::new(from.take(ANSWER_MAX));
    let status = status(&line(&mut from)?).ok_or(Refusal::Answer)?;
    match status {
        200..=299 => {}
        300..=399 => return Err(Refusal::Redirect(status)),
        401 | 403 | 407 => return Err(Refusal::Credential(status)),
        _ => return Err(Refusal::Status(status)),
    }
    let body = body(&mut from, status)?;
    match refused_some(&body) {
        Some(false) => Ok(()),
        Some(true) => Err(Refusal::Partial),
        None => Err(Refusal::Answer),
    }
}

fn status(line: &str) -> Option<u16> {
    let mut words = line.split(' ');
    if !matches!(words.next()?, "HTTP/1.1" | "HTTP/1.0") {
        return None;
    }
    words.next()?.parse().ok().filter(|n| *n >= 200)
}

/// One line without its end. One that the answer or its limit cut off is none.
fn line(from: &mut impl BufRead) -> Result<String, Refusal> {
    let mut line = Vec::new();
    from.read_until(b'\n', &mut line)
        .map_err(|_| Refusal::Answer)?;
    let line = line.strip_suffix(b"\r\n").ok_or(Refusal::Answer)?;
    String::from_utf8(line.to_vec()).map_err(|_| Refusal::Answer)
}

/// Reads the rest of the head and then the body, to the end that the head says it has.
fn body(from: &mut BufReader<io::Take<&mut dyn Read>>, status: u16) -> Result<Vec<u8>, Refusal> {
    let (mut length, mut chunked) = (None, false);
    loop {
        let line = line(from)?;
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').ok_or(Refusal::Answer)?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            if chunked || !value.eq_ignore_ascii_case("chunked") {
                return Err(Refusal::Answer);
            }
            chunked = true;
        } else if name.eq_ignore_ascii_case("content-length") {
            let n = size(value, 10)?;
            if length.is_some_and(|before| before != n) {
                return Err(Refusal::Answer);
            }
            length = Some(n);
        }
    }
    let mut body = Vec::new();
    if status == 204 {
        return Ok(body);
    }
    if chunked {
        loop {
            let line = line(from)?;
            // What follows a semicolon says something about the chunk, not about its size.
            let n = size(line.split(';').next().unwrap_or_default().trim(), 16)?;
            if n == 0 {
                break;
            }
            exactly(from, n, &mut body)?;
            if !self::line(from)?.is_empty() {
                return Err(Refusal::Answer);
            }
        }
        // Fields after the last chunk; an empty line ends them.
        while !line(from)?.is_empty() {}
    } else if let Some(n) = length {
        exactly(from, n, &mut body)?;
    } else {
        from.read_to_end(&mut body).map_err(|_| Refusal::Answer)?;
        // Ended by the limit and not by the collector.
        if from.get_ref().limit() == 0 {
            return Err(Refusal::Answer);
        }
    }
    Ok(body)
}

/// Digits only: the parser alone would take a sign.
fn size(text: &str, radix: u32) -> Result<u64, Refusal> {
    let digits = !text.is_empty() && text.chars().all(|c| c.is_digit(radix));
    let n = digits.then(|| u64::from_str_radix(text, radix).ok());
    n.flatten().ok_or(Refusal::Answer)
}

fn exactly(from: &mut impl Read, n: u64, to: &mut Vec<u8>) -> Result<(), Refusal> {
    match from.take(n).read_to_end(to) {
        Ok(got) if got as u64 == n => Ok(()),
        _ => Err(Refusal::Answer),
    }
}

/// Whether an OTLP `partialSuccess` counts refused records; `None` when the body is no answer of OTLP. An
/// empty one says nothing and refuses nothing.
fn refused_some(body: &[u8]) -> Option<bool> {
    if body.trim_ascii().is_empty() {
        return Some(false);
    }
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let Some(partial) = value.as_object()?.get("partialSuccess") else {
        return Some(false);
    };
    if partial.is_null() {
        return Some(false);
    }
    Some(partial.as_object()?.iter().any(|(key, n)| {
        key.starts_with("rejected") && !matches!(n.to_string().trim_matches('"'), "0" | "null")
    }))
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

#[cfg(test)]
mod tests {
    use super::*;

    const REFUSED: &str = r#"{"partialSuccess":{"rejectedSpans":"1"}}"#;

    /// Gives one byte at a time, and fails if it is read beyond its end: the collector keeps the connection.
    struct Slow<'a>(&'a [u8]);

    impl Read for Slow<'_> {
        fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
            let (first, rest) = self.0.split_first().ok_or(io::ErrorKind::TimedOut)?;
            to[0] = *first;
            self.0 = rest;
            Ok(1)
        }
    }

    fn of(head: &str, body: &str) -> Result<(), Refusal> {
        let text = format!("HTTP/1.1 {head}\r\n\r\n{body}");
        let whole = answer(&mut text.as_bytes());
        // An answer that says where it ends is the same however slowly it comes, and needs no end.
        if head.contains(':') {
            assert_eq!(answer(&mut Slow(text.as_bytes())), whole, "{text:?}");
        }
        whole
    }

    #[test]
    fn an_answer_ends_where_its_head_says() {
        let chunked = "200 OK\r\nTransfer-Encoding: chunked";
        let length = |n: usize| format!("200 OK\r\ncontent-length:{n}");
        let refused = format!(
            "1;name=x\r\n{{\r\n{:X}\r\n{}\r\n00\r\nA: b\r\n\r\n",
            REFUSED.len() - 1,
            &REFUSED[1..]
        );
        assert_eq!(of(chunked, &refused), Err(Refusal::Partial));
        assert_eq!(of(&length(REFUSED.len()), REFUSED), Err(Refusal::Partial));
        assert_eq!(of("200 OK", REFUSED), Err(Refusal::Partial));
        for (head, body) in [
            (chunked, "2\r\n{}\r\n0\r\n\r\n"),
            (chunked, "0\r\n\r\n"),
            (&length(2), "{}"),
            (&length(0), ""),
            ("204 No Content\r\nServer: x", ""),
            ("200 OK", ""),
            ("200 OK", r#"{"partialSuccess":null}"#),
            (
                "200 OK",
                r#"{"partialSuccess":{"rejectedSpans":"0","errorMessage":"slow"}}"#,
            ),
        ] {
            assert_eq!(of(head, body), Ok(()), "{head:?} {body:?}");
        }
    }

    #[test]
    fn an_answer_that_cannot_be_read_whole_is_a_refusal() {
        let chunked = "200 OK\r\nTransfer-Encoding: chunked";
        let long = " ".repeat(ANSWER_MAX as usize);
        let huge = format!("{:x}\r\n{long}\r\n0\r\n\r\n", long.len());
        for (head, body) in [
            (chunked, ""),
            (chunked, "2\r\n{}"),
            (chunked, "2\r\n{}\r\n"),
            (chunked, "2\r\n{}\r\n0\r\n"),
            (chunked, "2\r\n{}}\r\n0\r\n\r\n"),
            (chunked, "+2\r\n{}\r\n0\r\n\r\n"),
            (chunked, "ffffffffffffffffff\r\n{}"),
            (chunked, &huge),
            ("200 OK\r\nTransfer-Encoding: gzip", "{}"),
            ("200 OK\r\nContent-Length: 3", "{}"),
            ("200 OK\r\nContent-Length: -2", "{}"),
            ("200 OK\r\nContent-Length: 2\r\nContent-Length: 3", "{} "),
            ("200 OK\r\nno field", "{}"),
            ("200 OK", &long),
            ("200 OK", "{"),
            ("200 OK", "[]"),
            ("200 OK", "taken"),
            ("200 OK", r#"{"partialSuccess":1}"#),
        ] {
            assert_eq!(
                of(head, body),
                Err(Refusal::Answer),
                "{head:?} {:.40}",
                body
            );
        }
        assert_eq!(
            answer(&mut "HTTP/1.1 200 OK\r\n".as_bytes()),
            Err(Refusal::Answer)
        );
        // What is refused by its status is that, whatever comes after it.
        assert_eq!(of("503 Busy", "{"), Err(Refusal::Status(503)));
    }
}
