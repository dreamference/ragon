//! A minimal RFC 6455 client over a loopback `TcpStream`, for the user's own browser (`BU12`).
//!
//! Only what the DevTools endpoint needs: the opening handshake with an exact
//! `Sec-WebSocket-Accept` check, masked client text frames, unmasked server frames of any
//! legal length (16- and 64-bit), fragmented messages, ping answered with pong, and close.
//! A message above [`MAX_MESSAGE`] is discarded as it arrives, so host memory stays bounded.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
#[cfg(unix)]
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

/// The largest message kept in memory; a larger one is skipped (the pipe transport's cap).
pub(crate) const MAX_MESSAGE: usize = 32 * 1024 * 1024;
const MAX_HANDSHAKE: usize = 16 * 1024;
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// `SHA-1` of `data` (RFC 3174). Used only for the handshake's accept token.
pub(crate) fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for chunk in message.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = next;
        }
        for (slot, value) in h.iter_mut().zip([a, b, c, d, e]) {
            *slot = slot.wrapping_add(value);
        }
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// The `Sec-WebSocket-Accept` value for a `Sec-WebSocket-Key`.
pub(crate) fn accept_token(key: &str) -> String {
    STANDARD.encode(sha1(format!("{key}{GUID}").as_bytes()))
}

#[cfg(unix)]
pub(crate) fn random_bytes<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// The system's preferred random generator on Windows (`BX7`).
#[cfg(windows)]
fn random_bytes<const N: usize>() -> io::Result<[u8; N]> {
    use windows_sys::Win32::Security::Cryptography::{
        BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
    };
    let mut bytes = [0u8; N];
    let length = u32::try_from(N).map_err(|_| io::Error::other("too many random bytes"))?;
    // SAFETY: a null algorithm handle is allowed with BCRYPT_USE_SYSTEM_PREFERRED_RNG, and the
    // buffer holds `length` bytes.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            bytes.as_mut_ptr(),
            length,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 {
        return Err(io::Error::other(format!("BCryptGenRandom failed: {status:#x}")));
    }
    Ok(bytes)
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "WebSocket timed out")
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let duration = deadline.saturating_duration_since(Instant::now());
    if duration.is_zero() {
        return Err(timed_out());
    }
    Ok(duration)
}

fn is_timeout(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

/// A connected WebSocket client.
pub struct WebSocket {
    stream: TcpStream,
    /// Bytes read from the socket and not yet parsed into frames.
    buffer: Vec<u8>,
    /// The data message being assembled across frames.
    message: Vec<u8>,
    /// Payload bytes of the current frame still to be skipped (an oversized message).
    skipping: u64,
    oversized: bool,
    in_message: bool,
    failed: bool,
    max_message: usize,
}

/// A well-formed HTTP reply from a listener that does not offer this WebSocket.
#[derive(Debug)]
pub(crate) struct UpgradeUnavailable;

impl std::fmt::Display for UpgradeUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WebSocket upgrade was refused")
    }
}

impl std::error::Error for UpgradeUnavailable {}

impl WebSocket {
    /// Connects to `127.0.0.1:<port>` and performs the opening handshake for `path`, all under
    /// `deadline`. A browser waiting for a person's consent keeps the handshake pending, so the
    /// caller's deadline is the consent deadline.
    pub fn connect(port: u16, path: &str, deadline: Instant) -> io::Result<Self> {
        let stream = Self::dial(port, remaining(deadline)?)?;
        Self::upgrade(stream, port, path, deadline)
    }

    /// Opens the loopback TCP connection to `127.0.0.1:<port>` within `timeout`.
    pub(crate) fn dial(port: u16, timeout: Duration) -> io::Result<TcpStream> {
        if timeout.is_zero() {
            return Err(timed_out());
        }
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        let stream = TcpStream::connect_timeout(&address, timeout)?;
        stream.set_nodelay(true)?;
        Ok(stream)
    }

    /// Performs the WebSocket opening handshake on an already connected loopback stream.
    pub(crate) fn upgrade(
        stream: TcpStream,
        port: u16,
        path: &str,
        deadline: Instant,
    ) -> io::Result<Self> {
        let mut socket = Self {
            stream,
            buffer: Vec::new(),
            message: Vec::new(),
            skipping: 0,
            oversized: false,
            in_message: false,
            failed: false,
            max_message: MAX_MESSAGE,
        };
        socket.handshake(port, path, deadline)?;
        Ok(socket)
    }

    fn handshake(&mut self, port: u16, path: &str, deadline: Instant) -> io::Result<()> {
        let key = STANDARD.encode(random_bytes::<16>()?);
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        self.write_all(request.as_bytes(), deadline)?;
        let end = loop {
            if let Some(position) = self.buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                break position + 4;
            }
            if self.buffer.len() > MAX_HANDSHAKE {
                return Err(invalid("WebSocket handshake reply is too long"));
            }
            self.fill(deadline)?;
        };
        let head = String::from_utf8_lossy(&self.buffer[..end]).into_owned();
        self.buffer.drain(..end);
        let mut lines = head.split("\r\n");
        let status = lines.next().unwrap_or_default();
        if !(status.starts_with("HTTP/1.1 101")
            && status[12..].chars().next().is_none_or(char::is_whitespace))
        {
            let mut fields = status.split_ascii_whitespace();
            if matches!(fields.next(), Some("HTTP/1.0" | "HTTP/1.1"))
                && let Some(code) = fields.next().filter(|code| code.len() == 3)
                && let Ok(code) = code.parse::<u16>()
                && matches!(code, 200..=599)
                && !matches!(code, 401 | 403)
            {
                return Err(io::Error::new(io::ErrorKind::InvalidData, UpgradeUnavailable));
            }
            return Err(invalid("WebSocket upgrade was refused"));
        }
        let (mut upgrade, mut connection, mut accept) = (false, false, None);
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            match name.trim().to_ascii_lowercase().as_str() {
                "upgrade" => upgrade = value.eq_ignore_ascii_case("websocket"),
                "connection" => {
                    connection = value
                        .split(',')
                        .any(|token| token.trim().eq_ignore_ascii_case("upgrade"));
                }
                "sec-websocket-accept" => accept = Some(value.to_owned()),
                _ => {}
            }
        }
        if !upgrade || !connection || accept.as_deref() != Some(accept_token(&key).as_str()) {
            return Err(invalid("WebSocket handshake reply failed validation"));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn set_max_message(&mut self, limit: usize) {
        self.max_message = limit;
    }

    /// Whether the connection can no longer be used.
    pub fn is_failed(&self) -> bool {
        self.failed
    }

    /// Sends one masked text frame.
    pub fn send_text(&mut self, text: &[u8], deadline: Instant) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "WebSocket is closed",
            ));
        }
        if text.len() > self.max_message {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "DevTools command exceeds the WebSocket message limit",
            ));
        }
        self.send_frame(0x1, text, deadline)
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8], deadline: Instant) -> io::Result<()> {
        let mask = random_bytes::<4>()?;
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | opcode);
        match payload.len() {
            0..=125 => frame.push(0x80 | payload.len() as u8),
            126..=0xFFFF => {
                frame.push(0x80 | 126);
                frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
            }
            _ => {
                frame.push(0x80 | 127);
                frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
            }
        }
        frame.extend_from_slice(&mask);
        frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        let result = self.write_all(&frame, deadline);
        if result.is_err() {
            // A partial frame cannot be taken back.
            self.failed = true;
        }
        result
    }

    fn write_all(&mut self, mut bytes: &[u8], deadline: Instant) -> io::Result<()> {
        while !bytes.is_empty() {
            self.stream.set_write_timeout(Some(remaining(deadline)?))?;
            match self.stream.write(bytes) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => bytes = &bytes[n..],
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if is_timeout(&error) => return Err(timed_out()),
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn fill(&mut self, deadline: Instant) -> io::Result<()> {
        let mut chunk = [0u8; 16 * 1024];
        loop {
            self.stream.set_read_timeout(Some(remaining(deadline)?))?;
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "WebSocket closed without a close frame (1006)",
                    ));
                }
                Ok(n) => {
                    self.buffer.extend_from_slice(&chunk[..n]);
                    return Ok(());
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if is_timeout(&error) => return Err(timed_out()),
                Err(error) => return Err(error),
            }
        }
    }

    /// Reads the next complete text message. `Ok(None)` means a message above [`MAX_MESSAGE`]
    /// was skipped. A timeout keeps the progress made; any other error ends the connection.
    pub fn receive(&mut self, deadline: Instant) -> io::Result<Option<Vec<u8>>> {
        if self.failed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "WebSocket is closed",
            ));
        }
        match self.read_message(deadline) {
            Err(error) if !is_timeout(&error) => {
                self.failed = true;
                let _ = self.stream.shutdown(Shutdown::Both);
                Err(error)
            }
            other => other,
        }
    }

    fn read_message(&mut self, deadline: Instant) -> io::Result<Option<Vec<u8>>> {
        loop {
            if self.skipping > 0 {
                if self.buffer.is_empty() {
                    self.fill(deadline)?;
                }
                let take = usize::try_from(self.skipping)
                    .unwrap_or(usize::MAX)
                    .min(self.buffer.len());
                self.buffer.drain(..take);
                self.skipping -= take as u64;
                continue;
            }
            if self.oversized && !self.in_message {
                self.oversized = false;
                return Ok(None);
            }
            let Some((fin, opcode, header, length)) = self.parse_header()? else {
                self.fill(deadline)?;
                continue;
            };
            let control = opcode & 0x8 != 0;
            if control && (!fin || length > 125) {
                return Err(invalid("fragmented or oversized WebSocket control frame"));
            }
            if !control {
                if (opcode == 0) != self.in_message || opcode > 2 {
                    return Err(invalid("unexpected WebSocket data frame"));
                }
                if opcode == 2 {
                    return Err(invalid("binary WebSocket frames are not DevTools messages"));
                }
                let total = self.message.len() as u64 + length;
                if self.oversized || total > self.max_message as u64 {
                    self.oversized = true;
                    self.message = Vec::new();
                    self.buffer.drain(..header);
                    self.skipping = length;
                    self.in_message = !fin;
                    continue;
                }
            }
            let length = length as usize;
            while self.buffer.len() < header + length {
                self.fill(deadline)?;
            }
            let payload: Vec<u8> = self.buffer[header..header + length].to_vec();
            self.buffer.drain(..header + length);
            match opcode {
                0 | 1 => {
                    self.message.extend_from_slice(&payload);
                    self.in_message = !fin;
                    if fin {
                        return Ok(Some(std::mem::take(&mut self.message)));
                    }
                }
                0x8 => {
                    let code = payload
                        .get(..2)
                        .map(|c| u16::from_be_bytes([c[0], c[1]]))
                        .unwrap_or(1005);
                    let _ = self.send_frame(0x8, &payload[..payload.len().min(2)], deadline);
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        format!("WebSocket closed by the browser ({code})"),
                    ));
                }
                0x9 => self.send_frame(0xA, &payload, deadline)?,
                0xA => {}
                _ => return Err(invalid("unknown WebSocket opcode")),
            }
        }
    }

    /// `(fin, opcode, header length, payload length)` once a whole header is buffered.
    fn parse_header(&self) -> io::Result<Option<(bool, u8, usize, u64)>> {
        let buffer = &self.buffer;
        if buffer.len() < 2 {
            return Ok(None);
        }
        if buffer[0] & 0x70 != 0 {
            return Err(invalid("WebSocket reserved bits are set"));
        }
        if buffer[1] & 0x80 != 0 {
            return Err(invalid("WebSocket server frame is masked"));
        }
        let (header, length) = match buffer[1] & 0x7F {
            126 => {
                if buffer.len() < 4 {
                    return Ok(None);
                }
                (4, u64::from(u16::from_be_bytes([buffer[2], buffer[3]])))
            }
            127 => {
                if buffer.len() < 10 {
                    return Ok(None);
                }
                let mut bytes = [0u8; 8];
                bytes.copy_from_slice(&buffer[2..10]);
                let length = u64::from_be_bytes(bytes);
                if length >> 63 != 0 {
                    return Err(invalid("WebSocket frame length has its top bit set"));
                }
                (10, length)
            }
            short => (2, u64::from(short)),
        };
        Ok(Some((buffer[0] & 0x80 != 0, buffer[0] & 0x0F, header, length)))
    }

    /// Sends a normal close frame and shuts the socket, without waiting for the reply.
    pub fn close(&mut self) {
        if !self.failed {
            let deadline = Instant::now() + Duration::from_millis(500);
            let _ = self.send_frame(0x8, &1000u16.to_be_bytes(), deadline);
        }
        self.failed = true;
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

impl Drop for WebSocket {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

/// A loopback WebSocket server for tests: just enough of RFC 6455 to play the browser.
#[cfg(test)]
pub(crate) mod test_server {
    use super::*;
    use std::net::TcpListener;

    /// Binds a loopback listener on an ephemeral port.
    pub fn listen() -> (TcpListener, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        (listener, port)
    }

    /// A loopback port that refuses connections for as long as the returned sockets live: this end of
    /// an open connection has it, so nobody listens there and no test that runs beside this one is
    /// given it. (A port that is only bound refuses on Linux; a Mac leaves the caller waiting.)
    pub fn refusing() -> (impl Sized, u16) {
        let (listener, port) = listen();
        let held = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let refusing = held.local_addr().unwrap().port();
        ((listener, held), refusing)
    }

    /// Reads the upgrade request and returns it; the reply is [`accept`]'s job.
    pub fn read_request(stream: &mut TcpStream) -> String {
        let mut request = Vec::new();
        let mut byte = [0u8; 1];
        while !request.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        String::from_utf8(request).unwrap()
    }

    /// Answers a valid upgrade request with `101`, after checking its shape.
    pub fn accept(stream: &mut TcpStream, request: &str) {
        let key = request
            .lines()
            .find_map(|line| line.strip_prefix("Sec-WebSocket-Key: "))
            .unwrap();
        let reply = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Accept: {}\r\n\r\n",
            accept_token(key)
        );
        stream.write_all(reply.as_bytes()).unwrap();
    }

    /// One client frame: `(fin, opcode, unmasked payload)`. The client must mask.
    pub fn read_frame(stream: &mut TcpStream) -> io::Result<(bool, u8, Vec<u8>)> {
        let mut head = [0u8; 2];
        stream.read_exact(&mut head)?;
        assert!(head[1] & 0x80 != 0, "client frames must be masked");
        let length = match head[1] & 0x7F {
            126 => {
                let mut b = [0u8; 2];
                stream.read_exact(&mut b)?;
                u64::from(u16::from_be_bytes(b))
            }
            127 => {
                let mut b = [0u8; 8];
                stream.read_exact(&mut b)?;
                u64::from_be_bytes(b)
            }
            short => u64::from(short),
        };
        let mut mask = [0u8; 4];
        stream.read_exact(&mut mask)?;
        let mut payload = vec![0u8; length as usize];
        stream.read_exact(&mut payload)?;
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[i % 4];
        }
        Ok((head[0] & 0x80 != 0, head[0] & 0x0F, payload))
    }

    /// The next text message from the client, answering nothing; pongs are skipped.
    pub fn read_text(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
        loop {
            let (fin, opcode, payload) = read_frame(stream)?;
            match opcode {
                0xA => continue,
                0x8 => return Err(io::ErrorKind::ConnectionAborted.into()),
                1 => {
                    assert!(fin);
                    return Ok(payload);
                }
                other => panic!("unexpected client opcode {other}"),
            }
        }
    }

    /// One unmasked server frame.
    pub fn write_frame(stream: &mut TcpStream, fin: bool, opcode: u8, payload: &[u8]) {
        let mut frame = vec![if fin { 0x80 } else { 0 } | opcode];
        match payload.len() {
            0..=125 => frame.push(payload.len() as u8),
            126..=0xFFFF => {
                frame.push(126);
                frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
            }
            _ => {
                frame.push(127);
                frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
            }
        }
        frame.extend_from_slice(payload);
        stream.write_all(&frame).unwrap();
    }

    pub fn write_text(stream: &mut TcpStream, text: &str) {
        write_frame(stream, true, 1, text.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::test_server as server;
    use std::thread;

    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    fn connected() -> (WebSocket, thread::JoinHandle<TcpStream>) {
        let (listener, port) = server::listen();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = server::read_request(&mut stream);
            assert!(request.starts_with("GET /devtools/browser/abc HTTP/1.1\r\n"));
            assert!(request.contains(&format!("Host: 127.0.0.1:{port}\r\n")));
            assert!(request.contains("Upgrade: websocket\r\n"));
            assert!(request.contains("Sec-WebSocket-Version: 13\r\n"));
            server::accept(&mut stream, &request);
            stream
        });
        let socket = WebSocket::connect(port, "/devtools/browser/abc", deadline()).unwrap();
        (socket, handle)
    }

    #[test]
    fn handshake_text_frames_are_masked_and_long_server_frames_arrive_whole() {
        let (mut socket, handle) = connected();
        let mut peer = handle.join().unwrap();
        socket.send_text(br#"{"id":1}"#, deadline()).unwrap();
        assert_eq!(server::read_text(&mut peer).unwrap(), br#"{"id":1}"#);
        // 16-bit and 64-bit length forms, round-tripped in both directions.
        for size in [200usize, 70_000] {
            let body = format!("{{\"pad\":\"{}\"}}", "x".repeat(size));
            server::write_text(&mut peer, &body);
            assert_eq!(socket.receive(deadline()).unwrap().unwrap(), body.as_bytes());
            socket.send_text(body.as_bytes(), deadline()).unwrap();
            assert_eq!(server::read_text(&mut peer).unwrap(), body.as_bytes());
        }
    }

    #[test]
    fn ping_is_answered_and_fragments_are_joined() {
        let (mut socket, handle) = connected();
        let mut peer = handle.join().unwrap();
        server::write_frame(&mut peer, true, 0x9, b"hi");
        server::write_frame(&mut peer, false, 1, b"{\"a\":");
        server::write_frame(&mut peer, true, 0x9, b"again");
        server::write_frame(&mut peer, false, 0, b"1,");
        server::write_frame(&mut peer, true, 0, b"\"b\":2}");
        assert_eq!(
            socket.receive(deadline()).unwrap().unwrap(),
            br#"{"a":1,"b":2}"#
        );
        let (_, opcode, payload) = server::read_frame(&mut peer).unwrap();
        assert_eq!((opcode, payload.as_slice()), (0xA, &b"hi"[..]));
        let (_, opcode, payload) = server::read_frame(&mut peer).unwrap();
        assert_eq!((opcode, payload.as_slice()), (0xA, &b"again"[..]));
    }

    #[test]
    fn a_split_frame_survives_a_timeout() {
        let (mut socket, handle) = connected();
        let mut peer = handle.join().unwrap();
        peer.write_all(&[0x81, 6, b'{', b'"']).unwrap();
        let short = Instant::now() + Duration::from_millis(100);
        assert_eq!(socket.receive(short).unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(!socket.is_failed());
        peer.write_all(b"a\":}").unwrap();
        assert_eq!(socket.receive(deadline()).unwrap().unwrap(), br#"{"a":}"#.to_vec());
    }

    #[test]
    fn an_oversized_message_is_skipped_and_the_next_one_still_arrives() {
        let (mut socket, handle) = connected();
        let mut peer = handle.join().unwrap();
        socket.set_max_message(1000);
        server::write_frame(&mut peer, false, 1, &[b'a'; 600]);
        server::write_frame(&mut peer, true, 0, &[b'a'; 600]);
        server::write_text(&mut peer, "{}");
        assert!(socket.receive(deadline()).unwrap().is_none());
        assert_eq!(socket.receive(deadline()).unwrap().unwrap(), b"{}");
    }

    #[test]
    fn a_close_frame_and_an_abrupt_eof_both_end_the_connection() {
        let (mut socket, handle) = connected();
        let mut peer = handle.join().unwrap();
        server::write_frame(&mut peer, true, 0x8, &1001u16.to_be_bytes());
        let error = socket.receive(deadline()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
        assert!(error.to_string().contains("1001"));
        assert!(socket.is_failed());
        let (mut socket, handle) = connected();
        drop(handle.join().unwrap());
        let error = socket.receive(deadline()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn protocol_violations_fail_closed() {
        for bytes in [
            vec![0x81u8 | 0x40, 0],              // reserved bit
            vec![0x81, 0x80, 0, 0, 0, 0],        // masked server frame
            vec![0x82, 1, 0],                    // binary
            vec![0x09, 0],                       // fragmented control frame
            vec![0x00, 0],                       // continuation with nothing before it
            vec![0x81, 127, 0x80, 0, 0, 0, 0, 0, 0, 0], // top length bit set
        ] {
            let (mut socket, handle) = connected();
            let mut peer = handle.join().unwrap();
            peer.write_all(&bytes).unwrap();
            let error = socket.receive(deadline()).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{bytes:?}");
        }
    }

    #[test]
    fn a_wrong_accept_token_or_a_refusal_fails_the_handshake() {
        for reply in [
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: nope\r\n\r\n",
            "HTTP/1.1 200 OK\r\n\r\n",
            "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\n\r\n",
        ] {
            let (listener, port) = server::listen();
            let handle = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                server::read_request(&mut stream);
                stream.write_all(reply.as_bytes()).unwrap();
                stream
            });
            let error = WebSocket::connect(port, "/devtools/browser/abc", deadline())
                .err()
                .unwrap();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{reply}");
            drop(handle.join().unwrap());
        }
    }

    #[test]
    fn a_silent_server_times_out_the_handshake() {
        let (listener, port) = server::listen();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            server::read_request(&mut stream);
            stream
        });
        let short = Instant::now() + Duration::from_millis(150);
        let error = WebSocket::connect(port, "/devtools/browser/abc", short)
            .err()
            .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        drop(handle.join().unwrap());
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn sha1_matches_the_published_vectors() {
        assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            hex(&sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex(&sha1(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }

    #[test]
    fn accept_token_matches_the_rfc_example() {
        assert_eq!(
            accept_token("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }
}
