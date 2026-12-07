//! A loopback WebSocket server for the DevTools socket, and a small client for the proxy's
//! upstream leg. Text frames only, which is all DevTools speaks.

use std::io::{self, Read, Write};
use std::net::TcpStream;

const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const OP_TEXT: u8 = 0x1;
const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xA;

/// One message from the peer.
#[derive(Debug, PartialEq, Eq)]
pub enum Message {
    Text(Vec<u8>),
    /// A close frame (or end of stream) ended the connection.
    Closed,
}

pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in message.chunks(64) {
        let mut w = [0u32; 80];
        for (i, word) in block.chunks(4).enumerate() {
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
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn base64(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn accept_token(key: &str) -> String {
    base64(&sha1(format!("{key}{GUID}").as_bytes()))
}

/// Reads an HTTP request head (up to the blank line) from `stream`.
pub fn read_head(stream: &mut TcpStream) -> io::Result<String> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte)?;
        head.push(byte[0]);
        if head.len() > 16 * 1024 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "request head too large"));
        }
    }
    String::from_utf8(head).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not text"))
}

/// The request line's path (`GET <path> HTTP/1.1`).
pub fn request_path(head: &str) -> String {
    head.split_whitespace().nth(1).unwrap_or_default().to_owned()
}

/// Answers an upgrade request with `101`.
pub fn accept(stream: &mut TcpStream, head: &str) -> io::Result<()> {
    let key = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("sec-websocket-key").then(|| value.trim().to_owned())
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no Sec-WebSocket-Key"))?;
    let reply = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Accept: {}\r\n\r\n",
        accept_token(&key)
    );
    stream.write_all(reply.as_bytes())
}

/// Client side of the upgrade: connects-side handshake on an open stream. The accept token is
/// not verified; the upstream is a loopback server this harness started or a local browser.
pub fn client_handshake(stream: &mut TcpStream, port: u16, path: &str) -> io::Result<()> {
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Key: c2ltdWxhdGVkLXVzZXItYnI=\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(request.as_bytes())?;
    let head = read_head(stream)?;
    if head.starts_with("HTTP/1.1 101") {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::ConnectionRefused, head.lines().next().unwrap_or("")))
    }
}

fn read_frame(stream: &mut TcpStream) -> io::Result<(bool, u8, Vec<u8>)> {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head)?;
    let masked = head[1] & 0x80 != 0;
    let mut length = u64::from(head[1] & 0x7F);
    if length == 126 {
        let mut b = [0u8; 2];
        stream.read_exact(&mut b)?;
        length = u64::from(u16::from_be_bytes(b));
    } else if length == 127 {
        let mut b = [0u8; 8];
        stream.read_exact(&mut b)?;
        length = u64::from_be_bytes(b);
    }
    let mut mask = [0u8; 4];
    if masked {
        stream.read_exact(&mut mask)?;
    }
    let length = usize::try_from(length)
        .ok()
        .filter(|n| *n <= 64 * 1024 * 1024)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "frame too large"))?;
    let mut payload = vec![0u8; length];
    stream.read_exact(&mut payload)?;
    if masked {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[i % 4];
        }
    }
    Ok((head[0] & 0x80 != 0, head[0] & 0x0F, payload))
}

/// Writes one frame; `mask` is for client-to-server frames.
pub fn write_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8], mask: bool) -> io::Result<()> {
    let mut frame = vec![0x80 | opcode];
    let flag = if mask { 0x80 } else { 0 };
    match payload.len() {
        n if n < 126 => frame.push(flag | n as u8),
        n if n <= 0xFFFF => {
            frame.push(flag | 126);
            frame.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            frame.push(flag | 127);
            frame.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    if mask {
        let key = [0x12, 0x34, 0x56, 0x78];
        frame.extend_from_slice(&key);
        frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ key[i % 4]));
    } else {
        frame.extend_from_slice(payload);
    }
    stream.write_all(&frame)
}

pub fn write_text(stream: &mut TcpStream, text: &str, mask: bool) -> io::Result<()> {
    write_frame(stream, OP_TEXT, text.as_bytes(), mask)
}

/// A close frame with a status code (`1006` is what a browser's Cancel looks like to the peer).
pub fn write_close(stream: &mut TcpStream, code: u16, mask: bool) -> io::Result<()> {
    write_frame(stream, OP_CLOSE, &code.to_be_bytes(), mask)
}

/// Reads the next text message, answering pings; fragments are joined.
pub fn read_message(stream: &mut TcpStream, mask_replies: bool) -> io::Result<Message> {
    let mut joined: Vec<u8> = Vec::new();
    loop {
        let (fin, opcode, payload) = match read_frame(stream) {
            Ok(frame) => frame,
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(Message::Closed),
            Err(error) => return Err(error),
        };
        match opcode {
            OP_CLOSE => return Ok(Message::Closed),
            OP_PING => write_frame(stream, OP_PONG, &payload, mask_replies)?,
            OP_PONG => {}
            _ => {
                joined.extend_from_slice(&payload);
                if fin {
                    return Ok(Message::Text(joined));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn sha1_and_the_accept_token_match_the_published_vectors() {
        assert_eq!(hex(&sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(accept_token("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }
}
