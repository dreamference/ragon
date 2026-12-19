//! A small blocking HTTP/1.1 client for the advisor's OpenAI-style server: `GET /v1/models` (the
//! probe) and `POST /v1/chat/completions`. The node channel's authentication is a bearer token here;
//! the launcher's overlay transport replaces this layer behind the same two functions.
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub token: Option<String>,
}

/// `http://host:port` (a path is ignored). `None` for anything else.
pub fn parse_url(url: &str, token: Option<String>) -> Option<Endpoint> {
    let rest = url.strip_prefix("http://")?;
    let authority = rest.split('/').next()?;
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || h.starts_with('[') => (h.trim_matches(['[', ']']), p.parse().ok()?),
        _ => (authority, 80),
    };
    (!host.is_empty()).then(|| Endpoint { host: host.to_string(), port, token })
}

/// The request goes to a machine on the user's own network only (the node channel is local).
pub fn is_local(host: &str) -> bool {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
            IpAddr::V6(v6) => {
                let first = v6.segments()[0];
                v6.is_loopback() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
            }
        };
    }
    let host = host.to_lowercase();
    host == "localhost"
        || !host.contains('.')
        || [".local", ".lan", ".internal", ".home.arpa"].iter().any(|suffix| host.ends_with(suffix))
}

#[derive(Debug)]
pub enum Probe {
    Ready(String),
    NotReady(String),
    Down(String),
}

#[derive(Debug)]
pub enum CallError {
    Busy,
    Failed(String),
}

struct Response {
    status: u16,
    body: String,
}

fn request(ep: &Endpoint, method: &str, path: &str, body: Option<&str>, timeout: Option<Duration>) -> Result<Response, String> {
    let addr = (ep.host.as_str(), ep.port).to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or("no address")?;
    let mut stream = match timeout {
        Some(t) => TcpStream::connect_timeout(&addr, t),
        None => TcpStream::connect(addr),
    }
    .map_err(|e| e.to_string())?;
    if let Some(t) = timeout {
        let _ = stream.set_read_timeout(Some(t));
        let _ = stream.set_write_timeout(Some(t));
    }
    let auth = ep.token.as_ref().map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
    let payload = body.unwrap_or("");
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}:{}\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        ep.host,
        ep.port,
        payload.len()
    );
    stream.write_all(head.as_bytes()).and_then(|_| stream.write_all(payload.as_bytes())).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    parse_response(&raw)
}

fn parse_response(raw: &[u8]) -> Result<Response, String> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or("incomplete response")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let status: u16 = head.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or("bad status line")?;
    let mut body = raw[split + 4..].to_vec();
    if head.to_lowercase().contains("transfer-encoding: chunked") {
        let mut out = Vec::new();
        let mut rest = &body[..];
        while let Some(eol) = rest.windows(2).position(|w| w == b"\r\n") {
            let size_line = String::from_utf8_lossy(&rest[..eol]);
            let size_text = size_line.trim().split(';').next().unwrap_or("0");
            // `from_str_radix` takes a leading `+`: a size line must be hex digits only.
            let size = if size_text.bytes().all(|b| b.is_ascii_hexdigit()) { usize::from_str_radix(size_text, 16).unwrap_or(0) } else { 0 };
            if size == 0 || rest.len() < eol + 2 + size {
                break;
            }
            out.extend_from_slice(&rest[eol + 2..eol + 2 + size]);
            rest = &rest[(eol + 2 + size + 2).min(rest.len())..];
        }
        body = out;
    }
    Ok(Response { status, body: String::from_utf8_lossy(&body).to_string() })
}

pub fn probe(ep: &Endpoint, timeout: Duration) -> Probe {
    match request(ep, "GET", "/v1/models", None, Some(timeout)) {
        Err(e) => Probe::Down(e),
        Ok(r) if r.status != 200 => Probe::Down(format!("status {}", r.status)),
        Ok(r) => {
            let value: Value = serde_json::from_str(&r.body).unwrap_or(Value::Null);
            let model = &value["data"][0];
            let Some(id) = model["id"].as_str() else { return Probe::Down("no model listed".into()) };
            match model["state"].as_str() {
                None | Some("ready") => Probe::Ready(id.to_string()),
                Some(state) => Probe::NotReady(state.to_string()),
            }
        }
    }
}

/// One completion; blocks until the server answers (the caller owns the deadline).
pub fn complete(ep: &Endpoint, model: &str, system: &str, user: &str, max_tokens: u32) -> Result<String, CallError> {
    let body = json!({"model": model, "max_tokens": max_tokens, "temperature": 0, "stream": false,
        "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}]});
    let response = request(ep, "POST", "/v1/chat/completions", Some(&body.to_string()), None).map_err(CallError::Failed)?;
    match response.status {
        429 | 503 => Err(CallError::Busy),
        200 => {
            let value: Value = serde_json::from_str(&response.body).map_err(|e| CallError::Failed(e.to_string()))?;
            value["choices"][0]["message"]["content"]
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| CallError::Failed("no content in the answer".into()))
        }
        other => Err(CallError::Failed(format!("status {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chunk_size_with_a_sign_ends_the_body() {
        let ok = parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n");
        assert_eq!(ok.unwrap().body, "hello");
        let signed = parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n+5\r\nhello\r\n0\r\n\r\n");
        assert_eq!(signed.unwrap().body, "");
    }

    #[test]
    fn only_local_hosts_are_called() {
        for host in ["127.0.0.1", "192.168.1.5", "10.0.0.2", "localhost", "spark-1", "box.local", "fd00::1"] {
            assert!(is_local(host), "{host}");
        }
        for host in ["8.8.8.8", "example.com", "2001:db8::1"] {
            assert!(!is_local(host), "{host}");
        }
    }

    #[test]
    fn a_url_is_split_and_https_is_refused() {
        assert_eq!(parse_url("http://10.0.0.2:8080/x", None).map(|e| (e.host, e.port)), Some(("10.0.0.2".into(), 8080)));
        assert!(parse_url("https://10.0.0.2", None).is_none());
    }
}
