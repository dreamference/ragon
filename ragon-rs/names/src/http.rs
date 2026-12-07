//! A small HTTP/1.1 server and client over `std::net`, plain HTTP, one request per connection.
//! The TLS front of the service and a TLS client are a later row (they need a live certificate).

use crate::dns::DnsZone;
use crate::service::{MAX_BODY, Request, Service};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
fn read_request(stream: &TcpStream) -> Option<(String, String, String)> {
    let mut r = BufReader::new(stream.try_clone().ok()?);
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

/// Serves one connection with the shared service.
pub fn serve_one<Z: DnsZone>(stream: TcpStream, svc: &Arc<Mutex<Service<Z>>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let Ok(peer) = stream.peer_addr() else { return };
    let Some((method, path, body)) = read_request(&stream) else { return };
    let resp = svc.lock().unwrap().handle(&Request { method, path, body, peer: peer.ip() }, now_secs());
    let mut s = stream;
    let _ = write!(
        s,
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        resp.status,
        reason(resp.status),
        resp.body.len(),
        resp.body
    );
}

/// Accepts connections until the listener fails; one thread per connection (reads time out).
pub fn serve<Z: DnsZone + 'static>(listener: TcpListener, svc: Arc<Mutex<Service<Z>>>) {
    for stream in listener.incoming().flatten() {
        let svc = svc.clone();
        std::thread::spawn(move || serve_one(stream, &svc));
    }
}

/// POSTs `body` to `http://host:port<path>`; returns the status and the body.
pub fn post(base: &str, path: &str, body: &str) -> Result<(u16, String), String> {
    let hostport = base.strip_prefix("http://").ok_or_else(|| {
        if base.starts_with("https://") {
            "https needs the TLS client (not in this build); use an http:// address".to_string()
        } else {
            "the service address must start with http://".to_string()
        }
    })?;
    let hostport = hostport.trim_end_matches('/');
    let mut s = TcpStream::connect(hostport).map_err(|e| format!("cannot reach the name service: {e}"))?;
    s.set_read_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
    s.set_write_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
    write!(
        s,
        "POST {path} HTTP/1.1\r\nHost: {hostport}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    s.take(64 * 1024).read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n").ok_or("the name service sent no answer")?;
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or("the name service sent a bad answer")?;
    Ok((status, body.to_string()))
}
