//! Minimal deadline-enforced HTTP/1.1 client over local TCP sockets, with SSE `data:` streaming.
//! Uses IP literals (mapping `localhost` directly to `127.0.0.1`) so no DNS query ever leaves.

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub enum HttpError {
    Timeout,
    Status(u16, String),
    Transport(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Timeout => write!(f, "timed out"),
            HttpError::Status(code, body) => {
                if body.is_empty() {
                    write!(f, "HTTP {code}")
                } else {
                    write!(f, "HTTP {code}: {body}")
                }
            }
            HttpError::Transport(msg) => write!(f, "{msg}"),
        }
    }
}

/// Parses an OpenAI-compatible local endpoint URL (`"http://127.0.0.1:8000"`,
/// `"http://localhost:8000/v1"`, `"[::1]:8000"`) into a `SocketAddr` without DNS resolution.
pub fn parse_endpoint(url: &str) -> Result<SocketAddr, String> {
    let trimmed = url.trim();
    if trimmed.starts_with("https://") {
        return Err("local model endpoint must use http://, not https://".into());
    }
    let without_scheme = trimmed.strip_prefix("http://").unwrap_or(trimmed);
    let authority = without_scheme.split('/').next().unwrap_or(without_scheme).trim();
    if authority.is_empty() {
        return Err("empty endpoint address".into());
    }
    if let Some(port_str) = authority.strip_prefix("localhost:") {
        let port: u16 = port_str
            .parse()
            .map_err(|_| format!("invalid port in endpoint: {port_str}"))?;
        return Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
    }
    authority
        .parse::<SocketAddr>()
        .map_err(|e| format!("invalid local endpoint socket address '{authority}': {e}"))
}

fn remaining_until(deadline: Instant) -> Result<Duration, HttpError> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or(HttpError::Timeout)
}

fn is_timeout_io(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
    )
}

fn map_io(err: std::io::Error, context: &str, deadline: Instant) -> HttpError {
    if is_timeout_io(&err) || Instant::now() >= deadline {
        HttpError::Timeout
    } else {
        HttpError::Transport(format!("{context}: {err}"))
    }
}

fn set_stream_deadline(stream: &TcpStream, deadline: Instant) -> Result<(), HttpError> {
    let rem = remaining_until(deadline)?;
    stream
        .set_read_timeout(Some(rem))
        .map_err(|e| map_io(e, "set_read_timeout", deadline))?;
    stream
        .set_write_timeout(Some(rem))
        .map_err(|e| map_io(e, "set_write_timeout", deadline))?;
    Ok(())
}

fn connect_until(addr: SocketAddr, deadline: Instant) -> Result<TcpStream, HttpError> {
    let rem = remaining_until(deadline)?;
    let stream = TcpStream::connect_timeout(&addr, rem)
        .map_err(|e| map_io(e, "connect failed", deadline))?;
    let _ = stream.set_nodelay(true);
    set_stream_deadline(&stream, deadline)?;
    Ok(stream)
}

fn write_request(
    stream: &mut TcpStream,
    method: &str,
    addr: SocketAddr,
    path: &str,
    body: Option<&str>,
    deadline: Instant,
) -> Result<(), HttpError> {
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAccept: */*\r\n"
    );
    if let Some(b) = body {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            b.len()
        ));
    }
    req.push_str("\r\n");
    if let Some(b) = body {
        req.push_str(b);
    }
    let bytes = req.as_bytes();
    let mut written = 0usize;
    while written < bytes.len() {
        set_stream_deadline(stream, deadline)?;
        let n = stream
            .write(&bytes[written..])
            .map_err(|e| map_io(e, "write failed", deadline))?;
        if n == 0 {
            return Err(HttpError::Transport("write returned 0 bytes".into()));
        }
        written += n;
    }
    Ok(())
}

fn read_line_until(
    r: &mut BufReader<TcpStream>,
    line: &mut String,
    deadline: Instant,
) -> Result<usize, HttpError> {
    set_stream_deadline(r.get_ref(), deadline)?;
    r.read_line(line)
        .map_err(|e| map_io(e, "read failed", deadline))
}

fn read_head(
    r: &mut BufReader<TcpStream>,
    deadline: Instant,
) -> Result<(u16, bool, Option<usize>), HttpError> {
    let mut line = String::new();
    let n = read_line_until(r, &mut line, deadline)?;
    if n == 0 {
        return Err(HttpError::Transport("empty response from server".into()));
    }
    let status: u16 = line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| HttpError::Transport("malformed HTTP status line".into()))?;
    let mut chunked = false;
    let mut content_len = None;
    loop {
        line.clear();
        let n = read_line_until(r, &mut line, deadline)?;
        if n == 0 || line.trim().is_empty() {
            break;
        }
        let lower = line.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("transfer-encoding:") {
            chunked = v.contains("chunked");
        } else if let Some(v) = lower.strip_prefix("content-length:") {
            content_len = v.trim().parse::<usize>().ok();
        }
    }
    Ok((status, chunked, content_len))
}

fn read_body(
    r: &mut BufReader<TcpStream>,
    chunked: bool,
    content_len: Option<usize>,
    deadline: Instant,
    on_bytes: &mut dyn FnMut(&[u8]) -> ControlFlow<()>,
) -> Result<(), HttpError> {
    let mut buf = [0u8; 4096];
    if chunked {
        loop {
            let mut size_line = String::new();
            if read_line_until(r, &mut size_line, deadline)? == 0 {
                return Ok(());
            }
            let hex = size_line.trim().split(';').next().unwrap_or("0");
            let chunk_size = usize::from_str_radix(hex, 16)
                .map_err(|_| HttpError::Transport("invalid HTTP chunk size".into()))?;
            if chunk_size == 0 {
                return Ok(());
            }
            let mut left = chunk_size;
            while left > 0 {
                set_stream_deadline(r.get_ref(), deadline)?;
                let want = buf.len().min(left);
                let n = r
                    .read(&mut buf[..want])
                    .map_err(|e| map_io(e, "chunk read failed", deadline))?;
                if n == 0 {
                    return Err(HttpError::Transport("unexpected EOF inside HTTP chunk".into()));
                }
                left -= n;
                if on_bytes(&buf[..n]).is_break() {
                    return Ok(());
                }
            }
            set_stream_deadline(r.get_ref(), deadline)?;
            let mut crlf = [0u8; 2];
            let _ = r.read_exact(&mut crlf);
        }
    }

    let mut left = content_len.unwrap_or(usize::MAX);
    while left > 0 {
        set_stream_deadline(r.get_ref(), deadline)?;
        let want = buf.len().min(left);
        let n = r
            .read(&mut buf[..want])
            .map_err(|e| map_io(e, "body read failed", deadline))?;
        if n == 0 {
            break;
        }
        left -= n;
        if on_bytes(&buf[..n]).is_break() {
            return Ok(());
        }
    }
    Ok(())
}

/// Sends an HTTP `GET` bounded by `deadline`.
pub fn get(addr: SocketAddr, path: &str, deadline: Instant) -> Result<String, HttpError> {
    let mut stream = connect_until(addr, deadline)?;
    write_request(&mut stream, "GET", addr, path, None, deadline)?;
    let mut r = BufReader::new(stream);
    let (status, chunked, len) = read_head(&mut r, deadline)?;
    let mut body = Vec::new();
    read_body(&mut r, chunked, len, deadline, &mut |bytes| {
        body.extend_from_slice(bytes);
        ControlFlow::Continue(())
    })?;
    let text = String::from_utf8_lossy(&body).into_owned();
    if status != 200 {
        let short: String = text.chars().take(200).collect();
        return Err(HttpError::Status(status, short));
    }
    Ok(text)
}

/// Sends a streamed `POST` bounded by `deadline`, invoking `on_data(payload, arrival_instant)`
/// for each `data:` SSE line until `data: [DONE]` or stream end.
pub fn post_stream(
    addr: SocketAddr,
    path: &str,
    body: &str,
    deadline: Instant,
    on_data: &mut dyn FnMut(&str, Instant) -> Result<ControlFlow<()>, String>,
) -> Result<(), HttpError> {
    let mut stream = connect_until(addr, deadline)?;
    write_request(&mut stream, "POST", addr, path, Some(body), deadline)?;
    let mut r = BufReader::new(stream);
    let (status, chunked, len) = read_head(&mut r, deadline)?;
    if status != 200 {
        let mut err_body = Vec::new();
        let _ = read_body(&mut r, chunked, len, deadline, &mut |bytes| {
            if err_body.len() < 512 {
                err_body.extend_from_slice(bytes);
            }
            ControlFlow::Continue(())
        });
        let short: String = String::from_utf8_lossy(&err_body).chars().take(200).collect();
        return Err(HttpError::Status(status, short));
    }

    let mut pending = String::new();
    let mut callback_err: Option<String> = None;
    read_body(&mut r, chunked, len, deadline, &mut |bytes| {
        let arrival = Instant::now();
        pending.push_str(&String::from_utf8_lossy(bytes));
        while let Some(nl) = pending.find('\n') {
            let line: String = pending.drain(..=nl).collect();
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if let Some(payload) = trimmed.strip_prefix("data:") {
                let data = payload.trim_start();
                if data == "[DONE]" {
                    return ControlFlow::Break(());
                }
                match on_data(data, arrival) {
                    Ok(ControlFlow::Continue(())) => {}
                    Ok(ControlFlow::Break(())) => return ControlFlow::Break(()),
                    Err(msg) => {
                        callback_err = Some(msg);
                        return ControlFlow::Break(());
                    }
                }
            }
        }
        ControlFlow::Continue(())
    })?;

    if let Some(msg) = callback_err {
        return Err(HttpError::Transport(msg));
    }
    if Instant::now() > deadline {
        return Err(HttpError::Timeout);
    }
    Ok(())
}
