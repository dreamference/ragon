//! A small HTTP/1.1 server and client over `std::net`, one request per connection: plain HTTP on
//! loopback only, and HTTPS through rustls (the TLS front, [`serve_tls`], and the client's
//! `https://` addresses, [`post`]).

use crate::dns::DnsZone;
use crate::service::{MAX_BODY, Request, Service};
use crate::tls;
use rustls::{ClientConfig, ClientConnection, ServerConfig, ServerConnection, StreamOwned};
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const MAX_CONNECTIONS: usize = 64;

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        _ => "Service Unavailable",
    }
}

/// Reads one request; `None` for anything malformed or too large (the connection is dropped).
fn read_request<R: Read>(r: &mut BufReader<R>) -> Option<(String, String, String)> {
    let mut line = String::new();
    r.by_ref().take(2048).read_line(&mut line).ok()?;
    if !line.ends_with("\r\n") { return None; }
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    if parts.next()? != "HTTP/1.1" || parts.next().is_some() { return None; }
    let mut total = 0;
    let mut len = None;
    for _ in 0..64 {
        let mut h = String::new();
        r.by_ref().take(4096).read_line(&mut h).ok()?;
        total += h.len();
        if total > 16384 || !h.ends_with("\r\n") { return None; }
        let h = h.strip_suffix("\r\n")?;
        if h.is_empty() {
            let mut body = vec![0u8; len.unwrap_or(0)];
            r.read_exact(&mut body).ok()?;
            return Some((method, path, String::from_utf8(body).ok()?));
        }
        let (key, value) = h.split_once(':')?;
        if key.trim() != key || key.eq_ignore_ascii_case("transfer-encoding") { return None; }
        if key.eq_ignore_ascii_case("content-length") {
            let size = value.trim().parse().ok()?;
            if len.replace(size).is_some() || size > MAX_BODY { return None; }
        }
    }
    None
}

/// Answers one request on any stream (public so a test can drive a stand-in stream); `peer` is the TCP peer, taken before any wrapping.
pub fn handle_stream<Z: DnsZone, S: Read + Write>(stream: S, peer: IpAddr, svc: &Arc<Mutex<Service<Z>>>) -> S {
    let mut r = BufReader::new(stream);
    if let Some((method, path, body)) = read_request(&mut r) {
        let resp = svc.lock().unwrap().handle(&Request { method, path, body, peer }, now_secs());
        let _ = write!(
            r.get_mut(),
            "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            resp.status,
            reason(resp.status),
            resp.body.len(),
            resp.body
        );
        let _ = r.get_mut().flush();
    }
    r.into_inner()
}

/// The most one connection may last, handshake and request together (an absolute deadline: a peer
/// that makes slow progress on every read still loses its slot when this has passed).
pub const CONNECTION_DEADLINE: Duration = Duration::from_secs(10);
/// The longest single socket operation inside that deadline.
const OP_TIMEOUT: Duration = Duration::from_secs(5);

/// Time since a connection began; a test injects a controlled one.
pub trait Clock {
    fn elapsed(&self) -> Duration;
}

pub struct RealClock(Instant);
impl RealClock {
    pub fn start() -> Self {
        RealClock(Instant::now())
    }
}
impl Clock for RealClock {
    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }
}

/// A stream whose sockets can be given a per-operation timeout.
pub trait SetTimeouts {
    fn set_timeouts(&self, t: Duration) -> std::io::Result<()>;
}
impl SetTimeouts for TcpStream {
    fn set_timeouts(&self, t: Duration) -> std::io::Result<()> {
        self.set_read_timeout(Some(t))?;
        self.set_write_timeout(Some(t))
    }
}

/// Every read and write first checks the absolute deadline (a `TimedOut` error once it has passed)
/// and caps the socket's own timeout at what is left of it.
pub struct Deadline<S, C> {
    inner: S,
    clock: C,
    limit: Duration,
}
impl<S: SetTimeouts, C: Clock> Deadline<S, C> {
    pub fn new(inner: S, clock: C, limit: Duration) -> Self {
        Deadline { inner, clock, limit }
    }
    fn arm(&self) -> std::io::Result<()> {
        let left = self.limit.saturating_sub(self.clock.elapsed());
        if left.is_zero() {
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "connection deadline passed"));
        }
        self.inner.set_timeouts(left.min(OP_TIMEOUT))
    }
}
impl<S: Read + SetTimeouts, C: Clock> Read for Deadline<S, C> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.arm()?;
        self.inner.read(buf)
    }
}
impl<S: Write + SetTimeouts, C: Clock> Write for Deadline<S, C> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.arm()?;
        self.inner.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.arm()?;
        self.inner.flush()
    }
}

/// Serves one plain connection with the shared service.
pub fn serve_one<Z: DnsZone>(stream: TcpStream, svc: &Arc<Mutex<Service<Z>>>) {
    let Ok(peer) = stream.peer_addr() else { return };
    handle_stream(Deadline::new(stream, RealClock::start(), CONNECTION_DEADLINE), peer.ip(), svc);
}

/// Serves one TLS connection: the handshake (bounded, with the request, by the absolute [`CONNECTION_DEADLINE`]) must complete before
/// a byte is read as HTTP; a failed handshake drops the connection with no answer.
pub fn serve_tls_one<Z: DnsZone>(stream: TcpStream, cfg: &Arc<ServerConfig>, svc: &Arc<Mutex<Service<Z>>>) {
    let Ok(peer) = stream.peer_addr() else { return };
    let Ok(conn) = ServerConnection::new(cfg.clone()) else { return };
    let guarded = Deadline::new(stream, RealClock::start(), CONNECTION_DEADLINE);
    let mut tls_stream = handle_stream(StreamOwned::new(conn, guarded), peer.ip(), svc);
    tls_stream.conn.send_close_notify();
    let _ = tls_stream.flush();
}

struct Slot(Arc<AtomicUsize>);
impl Slot {
    fn take(count: &Arc<AtomicUsize>) -> Option<Slot> {
        if count.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            count.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Slot(count.clone()))
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Plain HTTP is for loopback (a test, or a local TLS-terminating proxy) and nothing else.
pub fn is_loopback_listener(l: &TcpListener) -> bool {
    l.local_addr().is_ok_and(|a| a.ip().is_loopback())
}

fn accept_loop<F>(listener: TcpListener, serve: F)
where
    F: Fn(TcpStream) + Send + Sync + 'static,
{
    let serve = Arc::new(serve);
    let count = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming().flatten() {
        let Some(slot) = Slot::take(&count) else { continue };
        let serve = serve.clone();
        std::thread::spawn(move || {
            let _slot = slot;
            serve(stream);
        });
    }
}

/// Accepts plain connections until the listener fails. A listener that is not on loopback is
/// refused (returns at once): the service is never offered unencrypted to a network.
pub fn serve<Z: DnsZone + 'static>(listener: TcpListener, svc: Arc<Mutex<Service<Z>>>) {
    if !is_loopback_listener(&listener) {
        return;
    }
    sweep_in_background(&svc);
    accept_loop(listener, move |s| serve_one(s, &svc));
}

/// Accepts TLS connections until the listener fails, on any address. The address the abuse counters
/// see is the TCP peer.
pub fn serve_tls<Z: DnsZone + 'static>(listener: TcpListener, cfg: Arc<ServerConfig>, svc: Arc<Mutex<Service<Z>>>) {
    sweep_in_background(&svc);
    accept_loop(listener, move |s| serve_tls_one(s, &cfg, &svc));
}

fn sweep_in_background<Z: DnsZone + 'static>(svc: &Arc<Mutex<Service<Z>>>) {
    let weak = Arc::downgrade(svc);
    std::thread::spawn(move || sweep_on_ticks(weak, || {
        std::thread::sleep(Duration::from_secs(60));
        Some(now_secs())
    }));
}

fn sweep_on_ticks<Z: DnsZone>(service: std::sync::Weak<Mutex<Service<Z>>>, mut tick: impl FnMut() -> Option<u64>) {
    while let Some(now) = tick() {
        let Some(service) = service.upgrade() else { break };
        service.lock().unwrap().sweep(now);
    }
}

/// Splits a service address into (tls, host, host:port); `http://` only for loopback.
fn split_base(base: &str) -> Result<(bool, String, String), String> {
    let (tls, rest) = if let Some(r) = base.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = base.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("the service address must start with https://".to_string());
    };
    let rest = rest.trim_end_matches('/');
    if rest.is_empty() || rest.contains(['/', '?', '#', '@', ' ']) {
        return Err("the service address must be a host and an optional port".to_string());
    }
    let default_port = if tls { 443 } else { 80 };
    let bad_port = || "the service address has a bad port".to_string();
    let (host, port) = if let Some(r) = rest.strip_prefix('[') {
        let (h, after) = r.split_once(']').ok_or("the service address has a bad host")?;
        match after {
            "" => (h, default_port),
            a => (h, a.strip_prefix(':').ok_or_else(bad_port)?.parse::<u16>().map_err(|_| bad_port())?),
        }
    } else {
        match rest.split_once(':') {
            Some((h, p)) => (h, p.parse::<u16>().map_err(|_| bad_port())?),
            None => (rest, default_port),
        }
    };
    let host = host.parse::<IpAddr>().map(|ip| ip.to_string()).unwrap_or_else(|_| host.to_string());
    if host.is_empty() {
        return Err("the service address has no host".to_string());
    }
    if !tls {
        let loopback = host == "localhost" || host.parse::<IpAddr>().is_ok_and(|a| a.is_loopback());
        if !loopback {
            return Err("http:// is only for a service on this machine; use an https:// address".to_string());
        }
    }
    let hostport = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    Ok((tls, host, hostport))
}

/// One spelling of a service address (scheme, lower-case host and port), so a saved record can be
/// compared with the service a later command names.
pub fn service_address(base: &str) -> Result<String, String> {
    let (tls, _, hostport) = split_base(base)?;
    Ok(format!("{}://{}", if tls { "https" } else { "http" }, hostport.to_ascii_lowercase()))
}

/// POSTs `body` to the service at `base`; returns the status and the body. `http://` is allowed
/// for a loopback host only; `https://` is verified against the system's roots. No redirect is
/// followed (a 3xx is returned as the status and the caller refuses it).
pub fn post(base: &str, path: &str, body: &str) -> Result<(u16, String), String> {
    let (tls_on, ..) = split_base(base)?;
    let cfg = if tls_on { Some(tls::client_config(None)?) } else { None };
    post_with(base, path, body, cfg.as_ref())
}

/// [`post`] with a caller's TLS configuration (a test injects its own root).
pub fn post_with(base: &str, path: &str, body: &str, tls_cfg: Option<&Arc<ClientConfig>>) -> Result<(u16, String), String> {
    let (tls_on, host, hostport) = split_base(base)?;
    let secured = if tls_on {
        let cfg = tls_cfg.ok_or("no TLS configuration for an https:// address")?;
        let name = rustls::pki_types::ServerName::try_from(host).map_err(|_| "the service host is not a valid name".to_string())?;
        Some(ClientConnection::new(cfg.clone(), name).map_err(|e| format!("TLS setup failed: {e}"))?)
    } else {
        None
    };
    let stream = TcpStream::connect(&hostport).map_err(|e| format!("cannot reach the name service: {e}"))?;
    let stream = Deadline::new(stream, RealClock::start(), CONNECTION_DEADLINE);
    match secured {
        Some(conn) => exchange(StreamOwned::new(conn, stream), &hostport, path, body),
        None => exchange(stream, &hostport, path, body),
    }
}

fn exchange<S: Read + Write>(mut s: S, hostport: &str, path: &str, body: &str) -> Result<(u16, String), String> {
    write!(
        s,
        "POST {path} HTTP/1.1\r\nHost: {hostport}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .map_err(|e| format!("cannot send to the name service: {e}"))?;
    s.flush().map_err(|e| format!("cannot send to the name service: {e}"))?;
    read_response(s)
}

fn read_response(stream: impl Read) -> Result<(u16, String), String> {
    let mut raw = Vec::new();
    stream.take(64 * 1024 + 1).read_to_end(&mut raw).map_err(|e| e.to_string())?;
    if raw.len() > 64 * 1024 { return Err("service response is too large".into()); }
    let text = std::str::from_utf8(&raw).map_err(|e| e.to_string())?;
    let (head, body) = text.split_once("\r\n\r\n").ok_or("the name service sent no answer")?;
    let mut declared = None;
    for line in head.lines().skip(1) {
        let (key, value) = line.split_once(':').ok_or("bad response header")?;
        if key.trim() != key || key.eq_ignore_ascii_case("transfer-encoding") { return Err("unsupported response framing".into()); }
        if key.eq_ignore_ascii_case("content-length") && declared.replace(Some(value.trim()).filter(|v| v.bytes().all(|b| b.is_ascii_digit())).and_then(|v| v.parse::<usize>().ok()).ok_or("bad response length")?).is_some() {
            return Err("duplicate response length".into());
        }
    }
    if declared.is_some_and(|n| n != body.len()) { return Err("incomplete response".into()); }
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or("the name service sent a bad answer")?;
    Ok((status, body.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signed_response_length_is_refused() {
        assert!(read_response(Cursor::new(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"[..])).is_ok());
        assert!(read_response(Cursor::new(&b"HTTP/1.1 200 OK\r\nContent-Length: +2\r\n\r\nok"[..])).is_err());
    }
    use crate::{dns::MemoryZone, service::Config, store::{Record, Store}};
    use std::io::Cursor;

    #[test]
    fn idle_ticks_retire_stale_dns_without_requests() {
        let zone = MemoryZone::new();
        let mut service = Service::new(Config::new("names.test"), Store::in_memory(), zone.clone());
        service.cfg.expiry_secs = 60;
        for (name, updated) in [("stale", 1), ("active", 59)] {
            service.store.put(Record { name: name.into(), address: std::net::Ipv4Addr::LOCALHOST.to_string(),
                public_key: String::new(), updated }).unwrap();
        }
        service.restore_zone(61).unwrap();
        assert!(zone.lookup("stale").is_none());
        assert!(zone.lookup("active").is_some());
        let service = Arc::new(Mutex::new(service));
        let mut ticks = [118, 119].into_iter();
        sweep_on_ticks(Arc::downgrade(&service), || ticks.next());
        assert!(zone.lookup("active").is_none());
        assert!(service.lock().unwrap().store.is_empty());
    }

    impl SetTimeouts for Cursor<Vec<u8>> {
            fn set_timeouts(&self, _: Duration) -> std::io::Result<()> { Ok(()) }
        }

    #[test]
    fn worker_slots_and_absolute_deadlines_refuse_excess_work() {
        let count = Arc::new(AtomicUsize::new(0));
        let slots: Vec<_> = (0..MAX_CONNECTIONS).map(|_| Slot::take(&count).unwrap()).collect();
        assert!(Slot::take(&count).is_none());
        drop(slots);
        assert!(Slot::take(&count).is_some());
        struct End;
        impl Clock for End { fn elapsed(&self) -> Duration { CONNECTION_DEADLINE } }
        let mut stream = Deadline::new(Cursor::new(vec![1]), End, CONNECTION_DEADLINE);
        assert_eq!(stream.read(&mut [0]).unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn oversized_responses_never_yield_partial_success() {
        let mut bytes = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
        bytes.resize(65537, b' ');
        assert!(read_response(bytes.as_slice()).is_err());
    }

    #[test]
    fn chunked_or_otherwise_ambiguous_responses_are_refused() {
        let chunked = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
        assert_eq!(read_response(chunked.as_bytes()).unwrap_err(), "unsupported response framing");
        let lower = "HTTP/1.1 200 OK\r\ntransfer-encoding: Chunked\r\nContent-Length: 5\r\n\r\nhello";
        assert!(read_response(lower.as_bytes()).is_err());
        let ok = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
        assert_eq!(read_response(ok.as_bytes()).unwrap(), (200, "hello".to_string()));
    }

    #[test]
    fn incomplete_or_ambiguous_request_framing_is_refused() {
        for header in ["Content-Length: 1\r\nContent-Length: 1\r\n\r\na", "Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n", "X-Test: value", "Content-Length: 4097\r\n\r\n"] {
            let input = format!("POST /v1/claim HTTP/1.1\r\n{header}");
            assert!(read_request(&mut BufReader::new(input.as_bytes())).is_none());
        }
    }
}
