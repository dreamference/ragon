//! A minimal HTTP/1.1 client over loopback TCP: GET, and a streamed POST that reports each
//! server-sent `data:` line with its arrival time. No TLS: the model server answers on loopback.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// "http://127.0.0.1:8000/" or "127.0.0.1:8000" to "127.0.0.1:8000".
pub fn host_port(url: &str) -> String {
    let u = url.trim().trim_start_matches("http://");
    u.split('/').next().unwrap_or(u).to_string()
}

fn connect(addr: &str, timeout: Duration) -> Result<TcpStream, String> {
    let s = TcpStream::connect(addr).map_err(|e| format!("cannot connect to {addr}: {e}"))?;
    s.set_read_timeout(Some(timeout)).ok();
    s.set_write_timeout(Some(timeout)).ok();
    s.set_nodelay(true).ok();
    Ok(s)
}

fn send(
    stream: &mut TcpStream,
    method: &str,
    addr: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(), String> {
    let mut req =
        format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAccept: */*\r\n");
    if let Some(b) = body {
        req += &format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            b.len()
        );
    }
    req += "\r\n";
    if let Some(b) = body {
        req += b;
    }
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("write failed: {e}"))
}

/// Reads the status line and headers; returns (status, chunked, content_length).
fn read_head(r: &mut BufReader<TcpStream>) -> Result<(u16, bool, Option<usize>), String> {
    let mut line = String::new();
    r.read_line(&mut line)
        .map_err(|e| format!("read failed: {e}"))?;
    let status = line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or("bad status line")?;
    let (mut chunked, mut len) = (false, None);
    loop {
        line.clear();
        if r.read_line(&mut line)
            .map_err(|e| format!("read failed: {e}"))?
            == 0
            || line.trim().is_empty()
        {
            break;
        }
        let l = line.to_ascii_lowercase();
        if let Some(v) = l.strip_prefix("transfer-encoding:") {
            chunked = v.contains("chunked");
        } else if let Some(v) = l.strip_prefix("content-length:") {
            len = Some(content_length(v)?);
        }
    }
    Ok((status, chunked, len))
}

/// A Content-Length value: decimal digits only (no sign, no empty value). An invalid value is a
/// header error, never `None`, which `read_body` would turn into read-until-EOF success.
fn content_length(value: &str) -> Result<usize, String> {
    let t = value.trim();
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
        return Err("bad content-length".into());
    }
    t.parse().map_err(|_| "bad content-length".to_string())
}

/// The size on a chunk line; `from_str_radix` takes a leading `+`, so only hex digits count.
fn chunk_size(line: &str) -> Result<usize, String> {
    let hex = line.trim().split(';').next().unwrap_or("0");
    if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("bad chunk size".into());
    }
    usize::from_str_radix(hex, 16).map_err(|_| "bad chunk size".to_string())
}

#[cfg(test)]
mod tests {
    use super::{chunk_size, content_length, read_head};
    use std::io::{BufReader, Write};
    use std::net::{TcpListener, TcpStream};

    fn head_of(raw: &'static str) -> Result<(u16, bool, Option<usize>), String> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.write_all(raw.as_bytes()).unwrap();
        });
        let mut r = BufReader::new(TcpStream::connect(addr).unwrap());
        let out = read_head(&mut r);
        t.join().unwrap();
        out
    }

    #[test]
    fn an_invalid_content_length_is_a_header_error_and_an_absent_one_is_none() {
        assert_eq!(content_length(" 12\r\n"), Ok(12));
        for bad in ["+5", "abc", "", "-1", "1 2", "\u{661}"] {
            assert!(content_length(bad).is_err(), "{bad:?}");
        }
        for bad in ["+5", "abc"] {
            let raw: &'static str =
                Box::leak(format!("HTTP/1.1 200 OK\r\nContent-Length: {bad}\r\n\r\n").into());
            assert!(head_of(raw).is_err(), "{bad:?}");
        }
        assert_eq!(head_of("HTTP/1.1 200 OK\r\n\r\n"), Ok((200, false, None)));
        assert_eq!(
            head_of("HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\n"),
            Ok((200, false, Some(7)))
        );
    }

    #[test]
    fn a_chunk_size_is_hex_digits_only() {
        assert_eq!(chunk_size("1a;ext\r\n"), Ok(26));
        for bad in ["+5", "-1", "", "\u{661}", "+"] {
            assert!(chunk_size(bad).is_err(), "{bad:?}");
        }
    }

    fn serve_once(reply: &'static [u8]) -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut c, _) = l.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = c.read(&mut buf);
            c.write_all(reply).unwrap();
        });
        addr
    }

    fn fetch(reply: &'static [u8]) -> Result<String, String> {
        super::get(&serve_once(reply), "/", std::time::Duration::from_secs(5))
    }

    #[test]
    fn a_content_length_with_a_sign_is_an_error_not_a_read_to_close() {
        let ok = fetch(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello world");
        assert_eq!(ok.unwrap(), "hello");
        for bad in ["+5", "-5", "5x", ""] {
            let reply: &'static [u8] = Box::leak(
                format!("HTTP/1.1 200 OK\r\nContent-Length: {bad}\r\n\r\nhello world").into_bytes().into_boxed_slice(),
            );
            assert_eq!(fetch(reply).unwrap_err(), "bad content-length", "{bad:?}");
        }
    }

    #[test]
    fn a_chunked_body_decodes_and_a_signed_chunk_size_fails() {
        let ok = fetch(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n1;x=1\r\n!\r\n0\r\n\r\n");
        assert_eq!(ok.unwrap(), "hello!");
        let bad = fetch(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n+5\r\nhello\r\n0\r\n\r\n");
        assert_eq!(bad.unwrap_err(), "bad chunk size");
    }

    #[test]
    fn a_non_200_status_and_a_bad_status_line_are_errors() {
        assert_eq!(fetch(b"HTTP/1.1 503 X\r\nContent-Length: 0\r\n\r\n").unwrap_err(), "GET /: HTTP 503");
        assert_eq!(fetch(b"garbage\r\n\r\n").unwrap_err(), "bad status line");
    }
}

/// Feeds the body to `on_bytes` as it arrives, decoding chunked transfer.
fn read_body(
    r: &mut BufReader<TcpStream>,
    chunked: bool,
    len: Option<usize>,
    on_bytes: &mut dyn FnMut(&[u8]),
) -> Result<(), String> {
    if chunked {
        loop {
            let mut size = String::new();
            if r.read_line(&mut size)
                .map_err(|e| format!("read failed: {e}"))?
                == 0
            {
                return Err("unexpected EOF reading HTTP chunk size".into());
            }
            let n = chunk_size(&size)?;
            if n == 0 {
                loop {
                    let mut trailer = String::new();
                    match r.read_line(&mut trailer).map_err(|e| format!("read failed: {e}"))? {
                        0 => return Err("unexpected EOF reading HTTP chunk trailer".into()),
                        _ if trailer == "\r\n" => return Ok(()),
                        _ => {}
                    }
                }
            }
            let mut buf = vec![0u8; n];
            r.read_exact(&mut buf)
                .map_err(|e| format!("read failed: {e}"))?;
            on_bytes(&buf);
            let mut crlf = [0u8; 2];
            r.read_exact(&mut crlf)
                .map_err(|e| format!("read failed: {e}"))?;
            if crlf != *b"\r\n" {
                return Err("invalid HTTP chunk delimiter".into());
            }
        }
    }
    let mut left = len.unwrap_or(usize::MAX);
    let mut buf = [0u8; 8192];
    while left > 0 {
        let want = buf.len().min(left);
        let n = r
            .read(&mut buf[..want])
            .map_err(|e| format!("read failed: {e}"))?;
        if n == 0 {
            if len.is_some() {
                return Err("unexpected EOF before HTTP Content-Length".into());
            }
            break;
        }
        on_bytes(&buf[..n]);
        left -= n;
    }
    Ok(())
}

pub fn get(addr: &str, path: &str, timeout: Duration) -> Result<String, String> {
    let mut s = connect(addr, timeout)?;
    send(&mut s, "GET", addr, path, None)?;
    let mut r = BufReader::new(s);
    let (status, chunked, len) = read_head(&mut r)?;
    let mut body = Vec::new();
    read_body(&mut r, chunked, len, &mut |b| body.extend_from_slice(b))?;
    if status != 200 {
        return Err(format!("GET {path}: HTTP {status}"));
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// POSTs `body` and calls `on_data(payload, arrival)` for every `data: …` line of the event stream
/// (including `[DONE]`). Arrival is the instant the bytes carrying the line were read.
pub fn post_stream(
    addr: &str,
    path: &str,
    body: &str,
    timeout: Duration,
    on_data: &mut dyn FnMut(&str, Instant),
) -> Result<(), String> {
    let mut s = connect(addr, timeout)?;
    send(&mut s, "POST", addr, path, Some(body))?;
    let mut r = BufReader::new(s);
    let (status, chunked, len) = read_head(&mut r)?;
    if status != 200 {
        let mut b = Vec::new();
        read_body(&mut r, chunked, len, &mut |x| b.extend_from_slice(x)).ok();
        return Err(format!(
            "POST {path}: HTTP {status} {}",
            String::from_utf8_lossy(&b)
                .chars()
                .take(200)
                .collect::<String>()
        ));
    }
    let mut pending = String::new();
    read_body(&mut r, chunked, len, &mut |bytes| {
        let at = Instant::now();
        pending.push_str(&String::from_utf8_lossy(bytes));
        while let Some(i) = pending.find('\n') {
            let line: String = pending.drain(..=i).collect();
            if let Some(p) = line.trim_end().strip_prefix("data:") {
                on_data(p.trim_start(), at);
            }
        }
    })
}
