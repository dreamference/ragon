//! A small HTTP/1.1 server and client over `std::net`, one request per connection: plain HTTP on
//! loopback only, and HTTPS through rustls (the TLS front, [`serve_tls`], and the client's
//! `https://` addresses). Nothing here falls back from TLS to plain: a service address that says
//! `https://` is verified against the system roots (or the roots the caller injects) or refused.

use crate::dns::DnsZone;
use crate::service::{MAX_BODY, Request, Service};
use crate::tls;
use rustls::{ClientConfig, ClientConnection, ServerConfig, ServerConnection, StreamOwned};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Connections served at once; one more is closed at once (a stalled handshake holds a thread for
/// at most the read timeout, so this bounds what a flood can hold).
pub const MAX_CONNECTIONS: usize = 256;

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
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut len = 0usize;
    for _ in 0..64 {
        let mut h = String::new();
        r.by_ref().take(4096).read_line(&mut h).ok()?;
        let h = h.trim_end();
        if h.is_empty() {
            let mut body = vec![0u8; len];
            r.read_exact(&mut body).ok()?;
            return Some((method, path, String::from_utf8(body).ok()?));
        }
        if let Some((k, v)) = h.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                len = v.trim().parse().ok()?;
                if len > MAX_BODY {
                    return None;
                }
            }
        }
    }
    None
}

/// Answers one request on any stream; `peer` is the TCP peer, taken before any wrapping.
fn handle_stream<Z: DnsZone, S: Read + Write>(stream: S, peer: IpAddr, svc: &Arc<Mutex<Service<Z>>>) -> S {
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

fn timeouts(stream: &TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
}

/// Serves one plain connection with the shared service.
pub fn serve_one<Z: DnsZone>(stream: TcpStream, svc: &Arc<Mutex<Service<Z>>>) {
    timeouts(&stream);
    let Ok(peer) = stream.peer_addr() else { return };
    handle_stream(stream, peer.ip(), svc);
}

/// Serves one TLS connection: the handshake (bounded by the socket timeouts) must complete before
/// a byte is read as HTTP; a failed handshake drops the connection with no answer.
pub fn serve_tls_one<Z: DnsZone>(stream: TcpStream, cfg: &Arc<ServerConfig>, svc: &Arc<Mutex<Service<Z>>>) {
    timeouts(&stream);
    let Ok(peer) = stream.peer_addr() else { return };
    let Ok(conn) = ServerConnection::new(cfg.clone()) else { return };
    let mut tls_stream = handle_stream(StreamOwned::new(conn, stream), peer.ip(), svc);
    tls_stream.conn.send_close_notify();
    let _ = tls_stream.flush();
}

/// Holds a connection slot while a thread serves it.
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
    accept_loop(listener, move |s| serve_one(s, &svc));
}

/// Accepts TLS connections until the listener fails (the TLS front, PW-8's counterpart for the
/// name service). The peer address for the abuse counters is the TCP peer.
pub fn serve_tls<Z: DnsZone + 'static>(listener: TcpListener, cfg: Arc<ServerConfig>, svc: Arc<Mutex<Service<Z>>>) {
    accept_loop(listener, move |s| serve_tls_one(s, &cfg, &svc));
}

/// Splits a service address into (tls, host, host:port, port); `http://` only for loopback.
fn split_base(base: &str) -> Result<(bool, String, String, u16), String> {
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
    let host = host.to_string();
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
    Ok((tls, host, hostport, port))
}

fn parse_response(raw: &[u8]) -> Result<(u16, String), String> {
    let text = String::from_utf8_lossy(raw);
    let (head, body) = text.split_once("\r\n\r\n").ok_or("the name service sent no answer")?;
    let first = head.lines().next().unwrap_or("");
    if !first.starts_with("HTTP/1.") {
        return Err("the name service sent a bad answer".to_string());
    }
    let status = first.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or("the name service sent a bad answer")?;
    let declared = head
        .lines()
        .skip(1)
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse::<usize>().ok());
    if declared.is_some_and(|n| n != body.len()) {
        return Err("the name service's answer was cut short".to_string());
    }
    Ok((status, body.to_string()))
}

fn exchange<S: Read + Write>(mut s: S, host_header: &str, path: &str, body: &str) -> Result<(u16, String), String> {
    write!(
        s,
        "POST {path} HTTP/1.1\r\nHost: {host_header}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .map_err(|e| format!("cannot send to the name service: {e}"))?;
    s.flush().map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    (&mut s).take(64 * 1024).read_to_end(&mut raw).map_err(|e| format!("the name service's answer failed: {e}"))?;
    parse_response(&raw)
}

fn connect(hostport: &str) -> Result<TcpStream, String> {
    let s = TcpStream::connect(hostport).map_err(|e| format!("cannot reach the name service: {e}"))?;
    s.set_read_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
    s.set_write_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
    Ok(s)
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
    let (tls_on, host, hostport, _) = split_base(base)?;
    let s = connect(&hostport)?;
    if !tls_on {
        return exchange(s, &hostport, path, body);
    }
    let cfg = tls_cfg.ok_or("no TLS configuration for an https:// address")?;
    let name = rustls::pki_types::ServerName::try_from(host).map_err(|_| "the service host is not a valid name".to_string())?;
    let conn = ClientConnection::new(cfg.clone(), name).map_err(|e| format!("TLS setup failed: {e}"))?;
    exchange(StreamOwned::new(conn, s), &hostport, path, body)
}
