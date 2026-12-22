//! A small blocking HTTP/1.1 client for the advisor's OpenAI-style server: `GET /v1/models` (the
//! probe) and `POST /v1/chat/completions`. The channel is `https` to a paired node: the connection
//! trusts the node's pinned CA and nothing else (no system roots, no proxy, no redirect), so the node's
//! identity, not its name or its address, says it is the paired node (AD1 F2). Plain `http` is for the
//! same machine only (a loopback address), and the bearer token never goes over it to another.
use if_addrs::{IfAddr, Interface};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

// Allow room for the JSON envelope, model metadata and HTTP framing around short advice.
const MAX_REPLY_BYTES: u64 = 256 * 1024;
const REPLY_TOO_LARGE: &str = "advisor reply exceeds the byte limit";

#[derive(Debug, Clone)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub token: Option<String>,
    pub https: bool,
    /// The paired node's pinned CA, PEM. Required for `https`; `None` refuses the connection.
    pub ca_pem: Option<String>,
}

/// `http://host:port` or `https://host:port` (a path is ignored). `None` for anything else.
pub fn parse_url(url: &str, token: Option<String>) -> Option<Endpoint> {
    let (https, rest) = match (url.strip_prefix("https://"), url.strip_prefix("http://")) {
        (Some(rest), _) => (true, rest),
        (None, Some(rest)) => (false, rest),
        _ => return None,
    };
    let authority = rest.split('/').next()?;
    let default_port = if https { 443 } else { 80 };
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        // An IPv6 literal: the host is what sits inside the brackets, a port may follow them.
        let (host, after) = bracketed.split_once(']')?;
        match after.strip_prefix(':') {
            Some(port) => (host, port.parse().ok()?),
            None if after.is_empty() => (host, default_port),
            None => return None,
        }
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().ok()?),
            None => (authority, default_port),
        }
    };
    (!host.is_empty()).then(|| Endpoint { host: host.to_string(), port, token, https, ca_pem: None })
}

/// A loopback address literal: the one place plain `http` and a bare token are allowed, because
/// nothing leaves the machine. A name is not trusted to mean loopback (a hosts file or a resolver
/// decides what it means).
pub fn is_loopback(host: &str) -> bool {
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Air-gap uses literal addresses on this machine or on an attached private LAN. Check the same
/// host that the HTTP client will dial, without resolving names or sending a probe.
pub(crate) fn is_local(host: &str) -> bool {
    let Ok(ip) = host.parse::<IpAddr>().map(|ip| ip.to_canonical()) else {
        return false;
    };
    ip.is_loopback()
        || (lan_address(ip)
            && if_addrs::get_if_addrs().is_ok_and(|interfaces| interfaces.iter().any(|interface| on_lan(ip, interface))))
}

fn lan_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
        // The advisor endpoint does not carry an interface scope for IPv6 link-local addresses.
        IpAddr::V6(ip) => ip.is_unique_local(),
    }
}

fn on_lan(ip: IpAddr, interface: &Interface) -> bool {
    if !interface.is_oper_up() || interface.is_p2p() || !lan_address(interface.ip()) {
        return false;
    }
    match (ip, &interface.addr) {
        (IpAddr::V4(ip), IfAddr::V4(addr)) => {
            addr.prefixlen != 0
                && Some(ip) != addr.broadcast
                && ip.to_bits() & addr.netmask.to_bits() == addr.ip.to_bits() & addr.netmask.to_bits()
        }
        (IpAddr::V6(ip), IfAddr::V6(addr)) => {
            addr.prefixlen != 0
                && ip.to_bits() & addr.netmask.to_bits() == addr.ip.to_bits() & addr.netmask.to_bits()
        }
        _ => false,
    }
}

/// Whether the endpoint may be called at all: `https` with a pinned CA that parses, or plain `http`
/// to a loopback address. The reason when it may not.
pub fn check(ep: &Endpoint) -> Result<(), &'static str> {
    if ep.https {
        let pem = ep.ca_pem.as_deref().ok_or("advisor is not a paired node: no pinned CA for its address")?;
        reqwest::Certificate::from_pem(pem.as_bytes()).map_err(|_| "the pinned CA of the advisor node is not a certificate")?;
        Ok(())
    } else if is_loopback(&ep.host) {
        Ok(())
    } else {
        Err("plain http is only for this machine; a node is called over https with its pinned CA")
    }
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

fn read_reply(reader: impl Read) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    // Read one extra byte to distinguish an exact-limit reply from a truncated one.
    reader.take(MAX_REPLY_BYTES + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_REPLY_BYTES {
        return Err(REPLY_TOO_LARGE.into());
    }
    Ok(bytes)
}

fn request_tls(ep: &Endpoint, method: &str, path: &str, body: Option<&str>, timeout: Option<Duration>) -> Result<Response, String> {
    let pem = ep.ca_pem.as_deref().ok_or("no pinned CA")?;
    let ca = reqwest::Certificate::from_pem(pem.as_bytes()).map_err(|e| e.to_string())?;
    let host = if ep.host.contains(':') { format!("[{}]", ep.host) } else { ep.host.clone() };
    let client = reqwest::blocking::Client::builder()
        .use_rustls_tls()
        .tls_built_in_root_certs(false)
        .add_root_certificate(ca)
        .no_proxy()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(timeout.unwrap_or(Duration::from_secs(10)))
        .timeout(timeout)
        .build()
        .map_err(|e| e.to_string())?;
    let url = format!("https://{host}:{}{path}", ep.port);
    let mut call = if method == "GET" { client.get(url) } else { client.post(url).header("Content-Type", "application/json").body(body.unwrap_or("").to_string()) };
    if let Some(token) = &ep.token {
        call = call.bearer_auth(token);
    }
    let response = call.send().map_err(|e| e.to_string())?;
    let status = response.status().as_u16();
    let bytes = read_reply(response)?;
    let body = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    Ok(Response { status, body: String::from_utf8_lossy(body).into_owned() })
}

fn request(ep: &Endpoint, method: &str, path: &str, body: Option<&str>, timeout: Option<Duration>) -> Result<Response, String> {
    check(ep).map_err(str::to_string)?;
    if ep.https {
        return request_tls(ep, method, path, body, timeout);
    }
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
    let raw = read_reply(stream)?;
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
            let Some(end) = (eol + 2).checked_add(size) else { break };
            if size == 0 || rest.len() < end {
                break;
            }
            out.extend_from_slice(&rest[eol + 2..end]);
            rest = &rest[end.saturating_add(2).min(rest.len())..];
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
    complete_with_timeout(ep, model, system, user, max_tokens, None)
}

pub(crate) fn complete_with_timeout(ep: &Endpoint, model: &str, system: &str, user: &str, max_tokens: u32, timeout: Option<Duration>) -> Result<String, CallError> {
    let body = json!({"model": model, "max_tokens": max_tokens, "temperature": 0, "stream": false,
        "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}]});
    let response = request(ep, "POST", "/v1/chat/completions", Some(&body.to_string()), timeout).map_err(CallError::Failed)?;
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
    use std::net::Ipv4Addr;

    #[test]
    fn a_private_advisor_requires_an_active_local_subnet() {
        let mut interface = Interface {
            name: "test".into(),
            addr: IfAddr::V4(if_addrs::Ifv4Addr {
                ip: Ipv4Addr::new(192, 168, 1, 2),
                netmask: Ipv4Addr::new(255, 255, 255, 0),
                prefixlen: 24,
                broadcast: Some(Ipv4Addr::new(192, 168, 1, 255)),
            }),
            index: None,
            oper_status: if_addrs::IfOperStatus::Up,
            is_p2p: false,
            #[cfg(windows)]
            adapter_name: String::new(),
        };
        let neighbor = Ipv4Addr::new(192, 168, 1, 3).into();
        assert!(on_lan(neighbor, &interface));
        assert!(!on_lan(Ipv4Addr::new(192, 168, 2, 3).into(), &interface));
        assert!(!on_lan(Ipv4Addr::new(192, 168, 1, 255).into(), &interface));
        interface.is_p2p = true;
        assert!(!on_lan(neighbor, &interface));
        interface.is_p2p = false;
        interface.oper_status = if_addrs::IfOperStatus::Down;
        assert!(!on_lan(neighbor, &interface));
    }

    #[test]
    fn reply_read_accepts_the_limit_and_stops_one_byte_past_it() {
        use std::io::Cursor;

        let exact = vec![b' '; MAX_REPLY_BYTES as usize];
        assert_eq!(read_reply(exact.as_slice()).unwrap(), exact);

        let mut longer = Cursor::new(vec![b' '; MAX_REPLY_BYTES as usize + 8]);
        assert_eq!(read_reply(&mut longer).unwrap_err(), REPLY_TOO_LARGE);
        assert_eq!(longer.position(), MAX_REPLY_BYTES + 1);
    }

    #[test]
    fn loopback_probe_and_completion_reject_replies_over_the_byte_limit() {
        use std::io::BufRead;
        use std::net::{Ipv4Addr, TcpListener};

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let ep = parse_url(&format!("http://{}", listener.local_addr().unwrap()), None).unwrap();
        let server = std::thread::spawn(move || {
            for mut body in [
                br#"{"data":[{"id":"advisor-model"}]}"#.to_vec(),
                br#"{"choices":[{"message":{"content":"advice"}}]}"#.to_vec(),
            ] {
                body.resize(MAX_REPLY_BYTES as usize, b' ');
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                // Consume each complete request so the socket closes cleanly.
                let mut request = std::io::BufReader::new(&mut stream);
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    assert_ne!(request.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("Content-Length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                request.read_exact(&mut vec![0; length]).unwrap();
                write!(stream, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n").unwrap();
                let _ = stream.write_all(&body);
            }
        });

        let probe = probe(&ep, Duration::from_secs(5));
        let completion = complete(&ep, "advisor-model", "system", "user", 50);
        server.join().unwrap();
        assert!(matches!(probe, Probe::Down(reason) if reason == REPLY_TOO_LARGE));
        assert!(matches!(completion, Err(CallError::Failed(reason)) if reason == REPLY_TOO_LARGE));
    }

    #[test]
    fn a_chunk_size_with_a_sign_ends_the_body() {
        let ok = parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n");
        assert_eq!(ok.unwrap().body, "hello");
        let signed = parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n+5\r\nhello\r\n0\r\n\r\n");
        assert_eq!(signed.unwrap().body, "");
    }

    #[test]
    fn a_chunk_size_that_overflows_does_not_panic() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\nabc\r\n0\r\n\r\n";
        let response = parse_response(raw).unwrap();
        assert_eq!(response.status, 200);
    }

    #[test]
    fn an_ipv6_literal_without_a_port_takes_the_default_port() {
        let ep = parse_url("http://[::1]", None).unwrap();
        assert_eq!((ep.host.as_str(), ep.port), ("::1", 80));
        let ep = parse_url("https://[fd00::1]/v1", None).unwrap();
        assert_eq!((ep.host.as_str(), ep.port), ("fd00::1", 443));
        let ep = parse_url("http://[::1]:8000", None).unwrap();
        assert_eq!((ep.host.as_str(), ep.port), ("::1", 8000));
    }

    #[test]
    fn plain_http_is_for_loopback_addresses_only() {
        for host in ["127.0.0.1", "127.9.9.9", "::1"] {
            assert!(is_loopback(host), "{host}");
        }
        for host in ["localhost", "192.168.1.5", "10.0.0.2", "169.254.169.254", "metadata", "evil.internal", "attacker.lan", "box.local", "100.64.0.1", "8.8.8.8"] {
            assert!(!is_loopback(host), "{host}");
            let ep = parse_url(&format!("http://{host}:8000"), Some("secret".into())).unwrap();
            assert!(check(&ep).is_err(), "{host}");
        }
    }

    #[test]
    fn a_bracketed_ipv6_address_needs_no_port() {
        let ep = parse_url("http://[::1]", None).expect("an IPv6 literal without a port");
        assert_eq!((ep.host.as_str(), ep.port, ep.https), ("::1", 80, false));
        let ep = parse_url("https://[fd00::2]/v1", None).unwrap();
        assert_eq!((ep.host.as_str(), ep.port, ep.https), ("fd00::2", 443, true));
        assert_eq!(parse_url("http://[::1]:8000", None).map(|e| (e.host, e.port)), Some(("::1".into(), 8000)));
        assert!(parse_url("http://[::1]x", None).is_none());
    }

    #[test]
    fn a_url_is_split_and_https_needs_a_pinned_ca() {
        assert_eq!(parse_url("http://10.0.0.2:8080/x", None).map(|e| (e.host, e.port)), Some(("10.0.0.2".into(), 8080)));
        let https = parse_url("https://spark.local", None).unwrap();
        assert_eq!((https.https, https.port), (true, 443));
        assert!(check(&https).is_err(), "https without a pinned CA is refused");
        assert!(parse_url("ftp://10.0.0.2", None).is_none());
    }

    #[test]
    fn a_bracketed_address_is_read_with_and_without_a_port() {
        let with = parse_url("http://[::1]:8000/v1", None).unwrap();
        assert_eq!((with.host.as_str(), with.port), ("::1", 8000));
        let without = parse_url("http://[::1]", None).unwrap();
        assert_eq!((without.host.as_str(), without.port), ("::1", 80));
        assert!(check(&without).is_ok(), "the IPv6 loopback literal is this machine");
        let tls = parse_url("https://[fd00::2]/x", None).unwrap();
        assert_eq!((tls.host.as_str(), tls.port, tls.https), ("fd00::2", 443, true));
    }

    #[test]
    fn an_address_with_no_host_or_a_bad_port_is_refused() {
        for url in ["http://", "http://:8000", "https:///x", "http://host:", "http://host:99999", "http://host:abc", "HTTP://host", "10.0.0.2:8000"] {
            assert!(parse_url(url, None).is_none(), "{url}");
        }
    }

    #[test]
    fn a_response_without_a_header_end_or_a_status_is_an_error() {
        assert!(parse_response(b"").is_err());
        assert!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n").is_err(), "no blank line yet: the read was cut");
        assert!(parse_response(b"garbage\r\n\r\nbody").is_err(), "no status code");
        assert!(parse_response(b"HTTP/1.1 abc OK\r\n\r\n").is_err());
        let plain = parse_response(b"HTTP/1.1 429 Too Many\r\n\r\nwait").unwrap();
        assert_eq!((plain.status, plain.body.as_str()), (429, "wait"));
    }

    #[test]
    fn a_chunked_body_is_joined_and_a_cut_one_keeps_what_arrived_whole() {
        let head = "HTTP/1.1 200 OK\r\nTRANSFER-ENCODING: Chunked\r\n\r\n";
        let joined = parse_response(format!("{head}3;ext=1\r\nabc\r\nA\r\n0123456789\r\n0\r\n\r\n").as_bytes()).unwrap();
        assert_eq!(joined.body, "abc0123456789", "an extension is ignored and the size is hex, either case");
        let lower = parse_response(format!("{head}a\r\n0123456789\r\n0\r\n\r\n").as_bytes()).unwrap();
        assert_eq!(lower.body, "0123456789");
        let cut = parse_response(format!("{head}3\r\nabc\r\nc\r\nonly-part").as_bytes()).unwrap();
        assert_eq!(cut.body, "abc", "a chunk that did not arrive in full is not used");
        let junk = parse_response(format!("{head}zz\r\nabc\r\n0\r\n\r\n").as_bytes()).unwrap();
        assert_eq!(junk.body, "", "a size that is not hex ends the body");
        let no_end = parse_response(format!("{head}3\r\nabc").as_bytes()).unwrap();
        assert_eq!(no_end.body, "abc", "the last chunk lacking its CRLF is still read");
    }
}
