//! The loopback listener: one thread per connection, one request per connection (the Linux
//! service's HTTP/1.0 handler closes after each answer too), the head read up to a cap, the body
//! left on the connection for the handler to read as far as it decides.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::service::{Head, Response, Service};

const MAX_HEAD_BYTES: usize = 64 * 1024;
const MAX_HEADERS: usize = 64;
const MAX_CONNECTIONS: usize = 64;
const IO_TIMEOUT: Duration = Duration::from_secs(150);

/// Binds 127.0.0.1 only: the sidecar is never reachable from another machine (C2).
pub fn bind(port: u16) -> io::Result<TcpListener> {
    TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "Unknown",
    }
}

pub fn write_response(out: &mut impl Write, r: &Response) -> io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        r.status,
        reason(r.status),
        r.content_type,
        r.body.len()
    );
    if let Some(cache) = r.cache_control {
        head.push_str(&format!("Cache-Control: {cache}\r\n"));
    }
    head.push_str("\r\n");
    out.write_all(head.as_bytes())?;
    out.write_all(&r.body)?;
    out.flush()
}

/// Reads a request head (up to the blank line) and parses it.
pub fn read_head(reader: &mut impl BufRead) -> Result<Head, Response> {
    let mut raw = Vec::new();
    loop {
        let mut line = Vec::new();
        let n = reader
            .take((MAX_HEAD_BYTES + 1 - raw.len().min(MAX_HEAD_BYTES)) as u64)
            .read_until(b'\n', &mut line)
            .map_err(|_| Response::json(400, &serde_json::json!({"error": "bad request"})))?;
        raw.extend_from_slice(&line);
        if raw.len() > MAX_HEAD_BYTES {
            return Err(Response::json(431, &serde_json::json!({"error": "request head too large"})));
        }
        if n == 0 || line == b"\r\n" || line == b"\n" {
            break;
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut request = httparse::Request::new(&mut headers);
    match request.parse(&raw) {
        Ok(httparse::Status::Complete(_)) => Ok(Head {
            method: request.method.unwrap_or("").to_string(),
            target: request.path.unwrap_or("").to_string(),
            headers: request
                .headers
                .iter()
                .map(|h| (h.name.to_string(), String::from_utf8_lossy(h.value).into_owned()))
                .collect(),
        }),
        _ => Err(Response::json(400, &serde_json::json!({"error": "bad request"}))),
    }
}

fn serve_connection(service: &Service, stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let Ok(mut writer) = stream.try_clone() else { return };
    let mut reader = BufReader::new(stream);
    let response = match read_head(&mut reader) {
        Ok(head) => service.handle(&head, &mut reader),
        Err(r) => r,
    };
    let _ = write_response(&mut writer, &response);
    let _ = writer.shutdown(std::net::Shutdown::Write);
}

/// One of the open connections, given back when its handler ends or panics.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Serves until the process ends.
pub fn serve(listener: TcpListener, service: Arc<Service>) -> io::Result<()> {
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        if open.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
            let busy = Response::json(503, &serde_json::json!({"error": "busy"}));
            let _ = write_response(&mut stream, &busy);
            continue;
        }
        open.fetch_add(1, Ordering::SeqCst);
        let (service, slot) = (service.clone(), Slot(open.clone()));
        std::thread::spawn(move || {
            // Dropped on a panic too, so a request that crashes its handler still frees its slot.
            let _slot = slot;
            serve_connection(&service, stream);
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_head_is_parsed_and_the_body_left_behind() {
        let mut input = BufReader::new(&b"POST /search HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\n\r\n{}"[..]);
        let head = read_head(&mut input).unwrap();
        assert_eq!((head.method.as_str(), head.path(), head.header("content-length")), ("POST", "/search", Some("2")));
        let mut rest = String::new();
        input.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "{}");
    }

    #[test]
    fn an_oversized_or_broken_head_is_refused() {
        let big = format!("GET / HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(MAX_HEAD_BYTES));
        assert_eq!(read_head(&mut BufReader::new(big.as_bytes())).unwrap_err().status, 431);
        assert_eq!(read_head(&mut BufReader::new(&b"\x01\x02\r\n\r\n"[..])).unwrap_err().status, 400);
    }

    #[test]
    fn the_answer_carries_its_length_and_closes() {
        let mut out = Vec::new();
        write_response(&mut out, &Response::json(404, &serde_json::json!({"error": "not found"}))).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: 21\r\nConnection: close\r\n\r\n"));
        assert!(text.ends_with(r#"{"error":"not found"}"#));
    }

    #[test]
    fn the_listener_is_on_loopback_only() {
        let listener = bind(0).unwrap();
        assert!(listener.local_addr().unwrap().ip().is_loopback());
    }
}
