//! The little HTTP/1.1 a node's two ports speak: one request per connection, read whole before
//! anything is answered, every wait with an end.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::time::{Duration, Instant};

use ragon_supervisor::json::Value;

const HEAD_LIMIT: usize = 16 * 1024;
const HEAD_END: &[u8] = b"\r\n\r\n";
const PIECE: usize = 64 * 1024;
/// What a refused caller may still send before the connection ends under it.
const DRAIN_BYTES: usize = 4 << 20;
const DRAIN: Duration = Duration::from_secs(2);
const HOP: [&str; 6] = ["connection", "keep-alive", "proxy-connection", "content-length", "transfer-encoding", "expect"];

/// A socket whose reads and writes end at one moment, whatever the other side sends in between.
pub(crate) struct Until<'a> {
    pub stream: &'a TcpStream,
    pub at: Instant,
    /// Set where each read that brings something puts the moment off by this much.
    silence: Option<Duration>,
}

impl<'a> Until<'a> {
    pub fn after(stream: &'a TcpStream, time: Duration) -> Until<'a> {
        Until { stream, at: Instant::now() + time, silence: None }
    }

    /// Reads for as long as something comes, and ends when the other side is silent for `time`.
    pub fn silent_for(stream: &'a TcpStream, time: Duration) -> Until<'a> {
        Until { silence: Some(time), ..Until::after(stream, time) }
    }

    fn left(&self) -> io::Result<Option<Duration>> {
        let left = self.at.saturating_duration_since(Instant::now());
        if left.is_zero() { Err(io::ErrorKind::TimedOut.into()) } else { Ok(Some(left)) }
    }
}

impl Read for Until<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(self.left()?)?;
        let read = self.stream.read(buffer)?;
        if let Some(silence) = self.silence.filter(|_| read > 0) {
            self.at = Instant::now() + silence;
        }
        Ok(read)
    }
}

impl Write for Until<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(self.left()?)?;
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// A request's line and headers, and what came behind them in the same reads.
pub(crate) struct Request {
    pub method: String,
    pub path: String,
    headers: Vec<(String, String)>,
    pub rest: Vec<u8>,
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

impl Request {
    pub fn read(source: &mut dyn Read) -> io::Result<Request> {
        let mut raw = Vec::new();
        let mut buffer = [0u8; 4096];
        let end = loop {
            if let Some(end) = raw.windows(HEAD_END.len()).position(|window| window == HEAD_END) {
                break end;
            }
            if raw.len() > HEAD_LIMIT {
                return Err(invalid("the head is too long"));
            }
            match source.read(&mut buffer)? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                count => raw.extend_from_slice(&buffer[..count]),
            }
        };
        let rest = raw.split_off(end + HEAD_END.len());
        Request::parse(&raw[..end], rest).ok_or_else(|| invalid("not a request"))
    }

    fn parse(head: &[u8], rest: Vec<u8>) -> Option<Request> {
        let text = std::str::from_utf8(head).ok()?;
        let mut lines = text.split("\r\n");
        let mut first = lines.next()?.split(' ');
        let (method, path, version) = (first.next()?, first.next()?, first.next()?);
        let sound = first.next().is_none() && !method.is_empty() && path.starts_with('/') && version.starts_with("HTTP/1.");
        let headers = lines
            .map(|line| {
                let (name, value) = line.split_once(':')?;
                let plain = !name.is_empty() && !name.contains(|c: char| c.is_whitespace() || c.is_control()) && !value.contains(['\r', '\n', '\0']);
                plain.then(|| (name.to_ascii_lowercase(), value.trim().to_string()))
            })
            .collect::<Option<Vec<_>>>()?;
        sound.then(|| Request { method: method.into(), path: path.into(), headers, rest })
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    /// The length of the body; None when it is not given by one plain `Content-Length`.
    pub fn length(&self) -> Option<usize> {
        let given: Vec<&str> = self.headers.iter().filter(|(name, _)| name == "content-length").map(|(_, value)| value.as_str()).collect();
        match given[..] {
            _ if self.header("transfer-encoding").is_some() => None,
            [] => Some(0),
            [one] if one.bytes().all(|byte| byte.is_ascii_digit()) => one.parse().ok(),
            _ => None,
        }
    }

    /// The body, which `length` bytes long.
    pub fn body(&mut self, source: &mut dyn Read, length: usize) -> io::Result<Vec<u8>> {
        let mut body = std::mem::take(&mut self.rest);
        body.truncate(length);
        let left = length - body.len();
        if source.take(left as u64).read_to_end(&mut body)? < left {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(body)
    }

    /// The head for the engine: one request per connection, with a body of `length`.
    pub fn head_for_engine(&self, length: usize) -> Vec<u8> {
        let mut out = format!("{} {} HTTP/1.1\r\n", self.method, self.path);
        for (name, value) in self.headers.iter().filter(|(name, _)| !HOP.contains(&name.as_str())) {
            out.push_str(&format!("{name}: {value}\r\n"));
        }
        out.push_str(&format!("content-length: {length}\r\nconnection: close\r\n\r\n"));
        out.into_bytes()
    }
}

/// An answer with a JSON body, after which the connection ends.
pub(crate) fn answer(status: &str, body: &Value, extra: &str) -> Vec<u8> {
    let body = body.to_json();
    let length = body.len();
    format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {length}\r\n{extra}Connection: close\r\n\r\n{body}").into_bytes()
}

/// Ends a connection whose caller may still be sending: closing with unread bytes would reset it,
/// and the caller would not see the answer.
pub(crate) fn finish(stream: &TcpStream) {
    let _ = stream.shutdown(Shutdown::Write);
    let mut source = Until::after(stream, DRAIN);
    let mut buffer = [0u8; 4096];
    let mut read = 0;
    while read < DRAIN_BYTES {
        match source.read(&mut buffer) {
            Ok(count) if count > 0 => read += count,
            _ => break,
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
}

/// Copies until `from` ends or either side fails; whether it ended in order.
pub(crate) fn copy(from: &mut dyn Read, to: &mut dyn Write) -> bool {
    let mut buffer = vec![0u8; PIECE];
    loop {
        match from.read(&mut buffer) {
            Ok(0) => return true,
            Ok(count) => {
                if to.write_all(&buffer[..count]).and_then(|()| to.flush()).is_err() {
                    return false;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> io::Result<Request> {
        Request::read(&mut text.as_bytes())
    }

    #[test]
    fn a_body_is_delimited_in_one_way_only() {
        let length = |headers: &str| read(&format!("POST /v1/responses HTTP/1.1\r\n{headers}\r\n")).unwrap().length();
        assert_eq!(length("Content-Length: 12\r\n"), Some(12));
        assert_eq!(length(""), Some(0));
        for headers in [
            "Content-Length: 12\r\nContent-Length: 12\r\n",
            "Content-Length: +12\r\n",
            "Content-Length: 12\r\nTransfer-Encoding: chunked\r\n",
        ] {
            assert_eq!(length(headers), None, "{headers}");
        }
    }

    #[test]
    fn what_is_no_request_is_refused() {
        for text in ["GET /\r\n\r\n", "GET x HTTP/1.1\r\n\r\n", "GET / HTTP/1.1\r\nno header\r\n\r\n", "GET / HTTP/1.1\r\na b: c\r\n\r\n", "GET / HTTP/1.1\r\n"] {
            assert!(read(text).is_err(), "{text}");
        }
        assert!(read(&format!("GET / HTTP/1.1\r\na: {}\r\n\r\n", "x".repeat(2 * HEAD_LIMIT))).is_err());
    }

    #[test]
    fn the_engine_gets_one_request_per_connection() {
        let mut request = read("POST /v1/responses HTTP/1.1\r\nHost: n\r\nConnection: keep-alive\r\nContent-Length: 3\r\n\r\nabcGET / HTTP/1.1").unwrap();
        let body = request.body(&mut io::empty(), 3).unwrap();
        assert_eq!(body, b"abc", "what follows the body is not a second request");
        let head = String::from_utf8(request.head_for_engine(7)).unwrap();
        assert_eq!(head, "POST /v1/responses HTTP/1.1\r\nhost: n\r\ncontent-length: 7\r\nconnection: close\r\n\r\n");
    }
}
