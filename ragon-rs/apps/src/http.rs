//! A minimal HTTP/1.1 GET over a std `TcpStream`, for the loopback service only.
//!
//! The crate is called from the TUI and the app server, which must not gain an HTTP client or an
//! async runtime through a patch; the service is a Python `http.server` that answers each request
//! with a `Content-Length` and closes, so reading to the end is the whole protocol.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

/// The header the service requires on everything but `/status` and the connect pages.
pub const AUTH_HEADER: &str = "X-Ragon-Gmail-Token";

/// The largest answer read; the service caps a message or a file at 20,000 characters, so this is
/// a guard against a runaway, not a limit a correct answer reaches.
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// The largest file a download reads: the 50 MiB cap of `drive_save` and its headers.
pub const MAX_DOWNLOAD_BYTES: usize = 51 * 1024 * 1024;

/// What a download answered: the status, the file's name and type from the service's headers, and the bytes.
#[derive(Debug, PartialEq)]
pub struct Download {
    /// The HTTP status.
    pub status: u16,
    /// `X-Ragon-File-Name`, percent-decoded; empty when absent.
    pub name: String,
    /// `X-Ragon-File-Type`; empty when absent.
    pub content_type: String,
    /// The body.
    pub body: Vec<u8>,
}

/// Why a download failed, so the caller can word it by cause.
#[derive(Debug, Clone, PartialEq)]
pub enum DownloadError {
    /// The service could not be reached (nothing listens, the connection was refused).
    Unreachable(String),
    /// The service did not answer within the read timeout.
    TimedOut,
    /// The service answered, but the reply was unusable (cut short, over the cap, malformed).
    Bad(String),
}

/// Sends `GET path` to `addr` and returns the status code and the body.
///
/// Args: `secret` goes in [`AUTH_HEADER`] when given; `timeout` bounds the connect, each read and
/// each write.
pub fn get(addr: &str, path: &str, secret: Option<&str>, timeout: Duration) -> Result<(u16, String), String> {
    let raw = fetch(addr, path, secret, timeout, MAX_RESPONSE_BYTES + 1)?;
    if raw.len() > MAX_RESPONSE_BYTES {
        return Err("reply too large".into());
    }
    parse_response(&raw)
}

#[derive(Debug)]
pub enum PostError {
    Before(String),
    Unknown(String),
}

fn post_response(input: impl Read) -> Result<(u16, String), PostError> {
    let mut raw = Vec::new();
    input.take(MAX_RESPONSE_BYTES as u64 + 1).read_to_end(&mut raw).map_err(|e| PostError::Unknown(e.to_string()))?;
    if raw.len() > MAX_RESPONSE_BYTES {
        return Err(PostError::Unknown("reply too large".into()));
    }
    parse_response(&raw).map_err(PostError::Unknown)
}

/// Sends `POST path` with a raw body (a file's bytes) and the description of the request in the
/// `X-Ragon-Meta` header (percent-encoded JSON); returns the status code and the body.
pub fn post(
    addr: &str,
    path: &str,
    secret: Option<&str>,
    meta: &str,
    body: &[u8],
    timeout: Duration,
) -> Result<(u16, String), PostError> {
    let encoded_meta = encode(meta);
    if encoded_meta.len() > MAX_META_BYTES {
        return Err(PostError::Before("the message text is too long to send in one request".into()));
    }
    let target = addr
        .to_socket_addrs()
        .map_err(|error| PostError::Before(format!("bad address {addr}: {error}")))?
        .next()
        .ok_or_else(|| PostError::Before(format!("bad address {addr}")))?;
    let mut stream = TcpStream::connect_timeout(&target, timeout).map_err(|error| PostError::Before(error.to_string()))?;
    stream.set_read_timeout(Some(timeout)).map_err(|error| PostError::Before(error.to_string()))?;
    stream.set_write_timeout(Some(timeout)).map_err(|error| PostError::Before(error.to_string()))?;
    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAccept: application/json\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nX-Ragon-Meta: {}\r\n",
        body.len(),
        encoded_meta
    );
    if let Some(secret) = secret {
        request.push_str(&format!("{AUTH_HEADER}: {secret}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).map_err(|error| PostError::Unknown(error.to_string()))?;
    stream.write_all(body).map_err(|error| PostError::Unknown(error.to_string()))?;
    post_response(stream)
}

/// The most the encoded description may take in its one header line: the service's HTTP server
/// refuses a header line over 64 KiB, so a longer one is refused here, before anything is sent.
pub const MAX_META_BYTES: usize = 60 * 1024;

/// Like [`get`], for a file: the body stays bytes and at most [`MAX_DOWNLOAD_BYTES`] are read.
pub fn download(addr: &str, path: &str, secret: Option<&str>, timeout: Duration) -> Result<Download, DownloadError> {
    let target = addr
        .to_socket_addrs()
        .ok()
        .and_then(|mut found| found.next())
        .ok_or_else(|| DownloadError::Unreachable(format!("bad address {addr}")))?;
    let stream = TcpStream::connect_timeout(&target, timeout).map_err(|error| DownloadError::Unreachable(error.to_string()))?;
    let raw = exchange(stream, addr, path, secret, timeout, MAX_DOWNLOAD_BYTES).map_err(|error| {
        if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) {
            DownloadError::TimedOut
        } else {
            DownloadError::Bad(error.to_string())
        }
    })?;
    parse_download(&raw).map_err(DownloadError::Bad)
}

fn fetch(addr: &str, path: &str, secret: Option<&str>, timeout: Duration, max: usize) -> Result<Vec<u8>, String> {
    let target = addr
        .to_socket_addrs()
        .map_err(|error| format!("bad address {addr}: {error}"))?
        .next()
        .ok_or_else(|| format!("bad address {addr}"))?;
    let stream = TcpStream::connect_timeout(&target, timeout).map_err(|error| error.to_string())?;
    exchange(stream, addr, path, secret, timeout, max).map_err(|error| error.to_string())
}

fn exchange(
    mut stream: TcpStream,
    addr: &str,
    path: &str,
    secret: Option<&str>,
    timeout: Duration,
    max: usize,
) -> std::io::Result<Vec<u8>> {
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let mut request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAccept: application/json\r\n");
    if let Some(secret) = secret {
        request.push_str(&format!("{AUTH_HEADER}: {secret}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes())?;
    let mut raw = Vec::new();
    stream.take(max as u64).read_to_end(&mut raw)?;
    Ok(raw)
}

/// Splits a raw response for a download; a body that reached the read cap is refused as truncated.
pub fn parse_download(raw: &[u8]) -> Result<Download, String> {
    if raw.len() >= MAX_DOWNLOAD_BYTES {
        return Err("the file is larger than 50 MiB".into());
    }
    let split = raw.windows(4).position(|window| window == b"\r\n\r\n").ok_or("no end of headers")?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or("no status line")?;
    let header = |wanted: &str| {
        head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim().eq_ignore_ascii_case(wanted).then(|| value.trim().to_string())
        })
    };
    let body = &raw[split + 4..];
    if let Some(length) = header("content-length") {
        // `parse` takes a leading `+`: a length is ASCII digits only.
        let promised = Some(length.as_str()).filter(|v| v.bytes().all(|b| b.is_ascii_digit())).and_then(|v| v.parse::<usize>().ok()).ok_or("bad content length")?;
        if body.len() < promised {
            return Err(format!("the reply was cut short ({} of {promised} bytes)", body.len()));
        }
    }
    Ok(Download {
        status,
        name: decode(&header("x-ragon-file-name").unwrap_or_default()),
        content_type: header("x-ragon-file-type").unwrap_or_default(),
        body: body.to_vec(),
    })
}

/// Reverses [`encode`].
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%'
            && let Some(value) = text.get(at + 1..at + 3).filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(value);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Splits a raw HTTP response into its status code and body (chunked bodies are decoded).
pub fn parse_response(raw: &[u8]) -> Result<(u16, String), String> {
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or("no end of headers")?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let body = &raw[split + 4..];
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or("no status line")?;
    let chunked = head.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });
    let body = if chunked { dechunk(body)? } else { body.to_vec() };
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

fn dechunk(mut body: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let end = body.windows(2).position(|window| window == b"\r\n").ok_or("bad chunk")?;
        let size_text = String::from_utf8_lossy(&body[..end]);
        let size_hex = size_text.split(';').next().unwrap_or("").trim();
        // `from_str_radix` takes a leading `+`: only hex digits are a size.
        if !size_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("bad chunk size".into());
        }
        let size = usize::from_str_radix(size_hex, 16).map_err(|_| "bad chunk size")?;
        body = &body[end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if body.len() < size {
            return Err("truncated chunk".into());
        }
        out.extend_from_slice(&body[..size]);
        body = body.get(size + 2..).unwrap_or_default();
    }
}

/// Percent-encodes a query value or a path segment (RFC 3986 unreserved characters stay).
pub fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_is_not_a_hex_digit_a_chunk_size_or_a_length() {
        assert_eq!(decode("a%20b"), "a b");
        assert_eq!(decode("a%+Fb"), "a%+Fb");
        assert_eq!(dechunk(b"3\r\nabc\r\n0\r\n\r\n").unwrap(), b"abc");
        assert!(dechunk(b"+3\r\nabc\r\n0\r\n\r\n").is_err());
        let signed = b"HTTP/1.1 200 OK\r\nContent-Length: +3\r\n\r\nabcdef";
        let plain = b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabcdef";
        assert!(parse_download(signed).is_err());
        assert!(parse_download(plain).is_ok());
    }
    #[test]
    fn a_content_length_that_is_not_plain_digits_is_refused() {
        for bad in ["", "abc", "3x", "-3", "1_0", " "] {
            let raw = format!("HTTP/1.1 200 OK\r\nContent-Length: {bad}\r\n\r\nabcdef");
            assert_eq!(parse_download(raw.as_bytes()).unwrap_err(), "bad content length", "length {bad:?}");
        }
    }

    #[test]
    fn a_reply_without_a_length_or_shorter_than_promised_is_judged_on_the_body() {
        let none = parse_download(b"HTTP/1.1 200 OK\r\nX-Ragon-File-Name: a%20b.txt\r\n\r\nabc").unwrap();
        assert_eq!((none.status, none.name.as_str(), none.body.as_slice()), (200, "a b.txt", b"abc".as_slice()));
        let cut = parse_download(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nabc").unwrap_err();
        assert_eq!(cut, "the reply was cut short (3 of 9 bytes)");
        let exact = parse_download(b"HTTP/1.1 200 OK\r\ncontent-length: 3\r\n\r\nabc").unwrap();
        assert_eq!(exact.body, b"abc");
    }

    #[test]
    fn a_chunk_size_takes_extensions_but_not_blanks_or_non_hex() {
        assert_eq!(dechunk(b"3;ext=1\r\nabc\r\n0\r\n\r\n").unwrap(), b"abc");
        assert_eq!(dechunk(b"A\r\n0123456789\r\n0\r\n\r\n").unwrap(), b"0123456789");
        for bad in [&b"\r\nabc\r\n0\r\n\r\n"[..], b"g\r\nabc\r\n0\r\n\r\n", b"-1\r\nabc\r\n"] {
            assert_eq!(dechunk(bad).unwrap_err(), "bad chunk size");
        }
        assert_eq!(dechunk(b"5\r\nabc").unwrap_err(), "truncated chunk");
        assert_eq!(dechunk(b"3").unwrap_err(), "bad chunk");
    }

    #[test]
    fn decode_keeps_a_broken_or_split_escape_as_it_came() {
        assert_eq!(decode("100%"), "100%");
        assert_eq!(decode("a%4"), "a%4");
        assert_eq!(decode("%zz"), "%zz");
        assert_eq!(decode("%C3%A9"), "é");
        assert_eq!(decode("é%4é"), "é%4é");
    }

    use std::net::TcpListener;

    #[test]
    fn a_content_length_with_extra_junk_is_refused_and_an_exact_one_is_read() {
        for bad in ["", "abc", "-3", "3.5", "0x3", "3 4", "99999999999999999999999999"] {
            let raw = format!("HTTP/1.1 200 OK\r\nContent-Length: {bad}\r\n\r\nabc");
            assert_eq!(parse_download(raw.as_bytes()).unwrap_err(), "bad content length", "{bad:?}");
        }
        let exact = parse_download(b"HTTP/1.1 200 OK\r\ncontent-length: 3\r\n\r\nabc").unwrap();
        assert_eq!(exact.body, b"abc");
        let none = parse_download(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
        assert_eq!((none.status, none.body.len()), (204, 0));
    }

    #[test]
    fn a_reply_at_the_read_cap_or_without_a_head_is_refused() {
        let big = vec![b'x'; MAX_DOWNLOAD_BYTES];
        assert!(parse_download(&big).unwrap_err().contains("50 MiB"));
        assert_eq!(parse_download(b"HTTP/1.1 200 OK\r\nA: b").unwrap_err(), "no end of headers");
        assert_eq!(parse_download(b"HTTP/1.1\r\n\r\n").unwrap_err(), "no status line");
    }

    #[test]
    fn chunk_sizes_take_upper_case_hex_and_extensions_and_refuse_junk() {
        let body = b"A\r\n0123456789\r\n0;ext=1\r\n\r\n";
        assert_eq!(dechunk(body).unwrap(), b"0123456789");
        assert_eq!(dechunk(b"3;x=y\r\nabc\r\n0\r\n\r\n").unwrap(), b"abc");
        for bad in ["\r\nabc\r\n", "-3\r\nabc\r\n", "g\r\nabc\r\n", "3 3\r\nabc\r\n"] {
            assert_eq!(dechunk(bad.as_bytes()).unwrap_err(), "bad chunk size", "{bad:?}");
        }
        assert_eq!(dechunk(b"5\r\nabc").unwrap_err(), "truncated chunk");
        assert_eq!(dechunk(b"3\r\nabc").unwrap_err(), "bad chunk");
    }

    #[test]
    fn a_percent_escape_that_is_cut_or_not_hex_stays_as_written() {
        assert_eq!(decode("%4A%4a"), "JJ");
        assert_eq!(decode("100%"), "100%");
        assert_eq!(decode("a%4"), "a%4");
        assert_eq!(decode("%zz%4"), "%zz%4");
        assert_eq!(decode("%é1"), "%é1");
        assert_eq!(decode(&encode("naïve file.txt")), "naïve file.txt");
    }

    #[test]
    fn a_download_with_a_bad_length_or_chunk_is_refused_with_its_reason() {
        let reply = |length: &str| format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\nabc").into_bytes();
        for bad in ["", "3x", "-1", "0x3", " +3"] {
            assert_eq!(parse_download(&reply(bad)).err().as_deref(), Some("bad content length"), "{bad:?}");
        }
        assert!(parse_download(&reply("3")).unwrap().body == b"abc");
        assert_eq!(parse_download(&reply("10")).err().as_deref(), Some("the reply was cut short (3 of 10 bytes)"));
        assert_eq!(dechunk(b"\r\nabc").err().as_deref(), Some("bad chunk size"));
        assert_eq!(dechunk(b"zz\r\n").err().as_deref(), Some("bad chunk size"));
        assert_eq!(dechunk(b"3;ext=1\r\nabc\r\n0\r\n\r\n").unwrap(), b"abc");
        assert_eq!(dechunk(b"5\r\nab").err().as_deref(), Some("truncated chunk"));
        assert_eq!(dechunk(b"3").err().as_deref(), Some("bad chunk"));
    }

    #[test]
    fn a_download_keeps_its_bytes_name_and_type() {
        let raw = b"HTTP/1.0 200 OK\r\nX-Ragon-File-Name: a%20b.pdf\r\nX-Ragon-File-Type: application/pdf\r\n\r\n\x00\xff%PDF";
        let got = parse_download(raw).expect("parsed");
        assert_eq!((got.status, got.name.as_str(), got.content_type.as_str()), (200, "a b.pdf", "application/pdf"));
        assert_eq!(got.body, b"\x00\xff%PDF");
        assert!(parse_download(&vec![b'x'; MAX_DOWNLOAD_BYTES]).is_err());
    }

    #[test]
    fn a_reply_as_the_python_service_writes_it_is_read() {
        // The headers `BaseHTTPRequestHandler` and `_reply_file` send, with a non-ASCII name.
        let raw = b"HTTP/1.0 200 OK\r\nServer: BaseHTTP/0.6 Python/3.12\r\nDate: Fri, 04 Dec 2026 10:00:00 GMT\r\n\
Content-Type: application/octet-stream\r\nContent-Length: 4\r\n\
X-Ragon-File-Name: %C3%9Cbersicht%20%E6%BC%A2%E5%AD%97%20100%25.pdf\r\nX-Ragon-File-Type: application/pdf\r\n\r\n%PDF";
        let got = parse_download(raw).expect("parsed");
        assert_eq!(got.name, "\u{dc}bersicht \u{6f22}\u{5b57} 100%.pdf");
        assert_eq!(got.body, b"%PDF");
        let json_error = b"HTTP/1.0 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}";
        assert!(parse_download(json_error).expect("parsed").content_type.is_empty());
    }

    #[test]
    fn a_download_shorter_than_its_content_length_is_refused() {
        let cut = b"HTTP/1.0 200 OK\r\nContent-Length: 10\r\nX-Ragon-File-Type: a/b\r\n\r\n12345";
        assert!(parse_download(cut).expect_err("short").contains("cut short"));
        let whole = b"HTTP/1.0 200 OK\r\nContent-Length: 5\r\nX-Ragon-File-Type: a/b\r\n\r\n12345";
        assert_eq!(parse_download(whole).expect("whole").body, b"12345");
    }

    #[test]
    fn a_download_error_names_its_cause() {
        // Port 1: no test beside this one can be given it, so the connection is refused.
        assert!(matches!(download("127.0.0.1:1", "/x", None, Duration::from_millis(500)), Err(DownloadError::Unreachable(_))));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr").to_string();
        let server = std::thread::spawn(move || {
            let (_stream, _) = listener.accept().expect("accept");
            std::thread::sleep(Duration::from_millis(900));
        });
        assert_eq!(download(&addr, "/x", None, Duration::from_millis(300)), Err(DownloadError::TimedOut));
        let _ = server.join();
    }

    #[test]
    fn oversized_post_reply_is_unknown_even_with_chunked_framing() {
        for header in ["", "Transfer-Encoding: chunked\r\n"] {
            let mut raw = format!("HTTP/1.1 200 OK\r\n{header}\r\n").into_bytes();
            raw.resize(MAX_RESPONSE_BYTES + 1, b' ');
            assert!(matches!(post_response(raw.as_slice()), Err(PostError::Unknown(e)) if e == "reply too large"));
        }
    }

    #[test]
    fn plain_and_chunked_bodies() {
        let plain = b"HTTP/1.0 200 OK\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(parse_response(plain), Ok((200, "{}".to_string())));
        let chunked = b"HTTP/1.1 401 Unauthorized\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n{\"a\r\n4\r\n\":1}\r\n0\r\n\r\n";
        assert_eq!(parse_response(chunked), Ok((401, "{\"a\":1}".to_string())));
        assert!(parse_response(b"garbage").is_err());
    }

    #[test]
    fn encoding_keeps_unreserved_characters_only() {
        assert_eq!(encode("a@x.com|17f"), "a%40x.com%7C17f");
        assert_eq!(encode("from:alice newer_than:7d"), "from%3Aalice%20newer_than%3A7d");
    }

    #[test]
    fn a_request_carries_the_secret_and_reads_the_answer() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr").to_string();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buffer = [0u8; 1024];
            let read = stream.read(&mut buffer).unwrap_or(0);
            let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
            let _ = stream.write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 11\r\n\r\n{\"ok\":true}");
            request
        });
        let answer = get(&addr, "/search?query=x", Some("s3cret"), Duration::from_secs(2));
        assert_eq!(answer, Ok((200, "{\"ok\":true}".to_string())));
        let request = server.join().unwrap_or_default();
        assert!(request.starts_with("GET /search?query=x HTTP/1.1"));
        assert!(request.contains("X-Ragon-Gmail-Token: s3cret"));
    }

    #[test]
    fn oversized_get_reports_reply_size() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            let body = serde_json::json!({"events": [{"description": "é".repeat(MAX_RESPONSE_BYTES / 2)}]})
                .to_string();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).unwrap();
            // The client is allowed to close its side once it has read through the cap.
            let _ = stream.write_all(body.as_bytes());
        });
        let answer = get(&addr, "/calendar/events", None, Duration::from_secs(5));
        server.join().unwrap();
        assert_eq!(answer.err().as_deref(), Some("reply too large"));
    }

    #[test]
    fn a_closed_port_is_an_error_not_a_hang() {
        // Port 1: no test beside this one can be given it, so the connection is refused.
        assert!(get("127.0.0.1:1", "/status", None, Duration::from_millis(500)).is_err());
    }
}
