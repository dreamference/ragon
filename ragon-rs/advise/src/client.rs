//! A small blocking HTTP/1.1 client for the advisor's OpenAI-style server: `GET /v1/models` (the
//! probe) and `POST /v1/chat/completions`. The channel is `https` to a paired node: the connection
//! trusts the node's pinned CA and nothing else (no system roots, no proxy, no redirect), so the node's
//! identity, not its name or its address, says it is the paired node (AD1 F2). The authority of a
//! cluster signs for every machine of it, so a certificate with a role of a cluster also has to name
//! the paired node's id (`ragon_remote_node::primary_trust`). Plain `http` is for the
//! same machine only (a loopback address), and the bearer token never goes over it to another.
use ragon_remote_node::primary_trust;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

// Allow room for the JSON envelope, model metadata and HTTP framing around short advice.
pub(crate) const MAX_REPLY_BYTES: u64 = 256 * 1024;
pub(crate) const CONSULT_HEADER: &str = "x-ragon-advisor-consult";

/// Where a cluster's primary answers for its advisor, in front of the server's own paths (FRONTDOOR R34).
pub const DOOR: &str = "/ragon/v1/advisor";
const REPLY_TOO_LARGE: &str = "advisor reply exceeds the byte limit";

#[derive(Debug, Clone)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub token: Option<String>,
    pub https: bool,
    /// The paired node's pinned CA, PEM. Required for `https`; `None` refuses the connection.
    pub ca_pem: Option<String>,
    /// The id of the paired node whose CA that is, when it is known.
    pub node: Option<String>,
    /// What stands in front of the server's paths: nothing, or [`DOOR`].
    pub base: &'static str,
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
    (!host.is_empty()).then(|| Endpoint { host: host.to_string(), port, token, https, ca_pem: None, node: None, base: "" })
}

/// A loopback address literal: the one place plain `http` and a bare token are allowed, because
/// nothing leaves the machine. A name is not trusted to mean loopback (a hosts file or a resolver
/// decides what it means). The air gap's wider question, this machine or its LAN, is `lan::is_local`.
pub fn is_loopback(host: &str) -> bool {
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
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
    IncompleteReasoning,
    Failed(String),
}

pub(crate) fn incomplete_reasoning(value: &Value) -> bool {
    value["reason"] == "incomplete_reasoning"
}

pub(crate) fn incomplete_reasoning_body(body: &[u8]) -> bool {
    serde_json::from_slice(body).is_ok_and(|value| incomplete_reasoning(&value))
}

pub(crate) fn unavailable_reason(body: &[u8]) -> String {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| {
            let reason: String = value["error"].as_str()?.chars().filter(|ch| !ch.is_control()).take(480).collect();
            (!reason.trim().is_empty()).then_some(reason)
        })
        .unwrap_or_else(|| "status 503".into())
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

/// The TLS configuration of a call to the paired node: nothing is sent before it has passed.
pub(crate) fn pinned(ep: &Endpoint) -> Result<rustls::ClientConfig, String> {
    let pem = ep.ca_pem.as_deref().ok_or("no pinned CA")?;
    primary_trust::given(&[primary_trust::Given { pem: pem.as_bytes().to_vec(), node: ep.node.clone() }])
}

fn request_tls(ep: &Endpoint, method: &str, path: &str, body: Option<&str>, timeout: Option<Duration>, consult: Option<&str>) -> Result<Response, String> {
    let host = if ep.host.contains(':') { format!("[{}]", ep.host) } else { ep.host.clone() };
    let client = reqwest::blocking::Client::builder()
        .use_preconfigured_tls(pinned(ep)?)
        .no_proxy()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(timeout.unwrap_or(Duration::from_secs(10)))
        .timeout(timeout)
        .build()
        .map_err(|e| e.to_string())?;
    let url = format!("https://{host}:{}{}{path}", ep.port, ep.base);
    let mut call = if method == "GET" { client.get(url) } else { client.post(url).header("Content-Type", "application/json").body(body.unwrap_or("").to_string()) };
    if let Some(token) = &ep.token {
        call = call.bearer_auth(token);
    }
    if let Some(id) = consult {
        call = call.header(CONSULT_HEADER, id);
    }
    let response = call.send().map_err(|e| primary_trust::refusal(&e).unwrap_or_else(|| e.to_string()))?;
    let status = response.status().as_u16();
    let bytes = read_reply(response)?;
    let body = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    Ok(Response { status, body: String::from_utf8_lossy(body).into_owned() })
}

fn request(ep: &Endpoint, method: &str, path: &str, body: Option<&str>, timeout: Option<Duration>, consult: Option<&str>) -> Result<Response, String> {
    check(ep).map_err(str::to_string)?;
    if ep.https {
        return request_tls(ep, method, path, body, timeout, consult);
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
    let consult = consult.map(|id| format!("{CONSULT_HEADER}: {id}\r\n")).unwrap_or_default();
    let payload = body.unwrap_or("");
    let head = format!(
        "{method} {}{path} HTTP/1.1\r\nHost: {}:{}\r\n{auth}{consult}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        ep.base,
        ep.host,
        ep.port,
        payload.len()
    );
    stream.write_all(head.as_bytes()).and_then(|_| stream.write_all(payload.as_bytes())).map_err(|e| e.to_string())?;
    let raw = read_to_its_end(stream)?;
    parse_response(&raw)
}

/// Reads a reply up to the end it declares, or to the end of the connection when it declares none. A reply
/// that is here whole counts however the connection ends: the server's end can stay open longer than the
/// answer takes and then be reset (on Windows by a child process that inherited it; ragon-tracker#2800).
fn read_to_its_end(mut reader: impl Read) -> Result<Vec<u8>, String> {
    let (mut raw, mut buf) = (Vec::new(), [0; 8192]);
    while !is_whole(&raw)? {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(read) => raw.extend_from_slice(&buf[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(raw)
}

/// Whether everything the reply declares is here; an error once it is over the limit.
fn is_whole(raw: &[u8]) -> Result<bool, String> {
    let mut size = raw.len();
    let mut whole = false;
    if let Some((head, body)) = split_head(raw) {
        if is_chunked(&head) {
            whole = join_chunks(body).1;
        } else if let Some(length) = head.lines().find_map(|line| line.strip_prefix("content-length:")?.trim().parse::<usize>().ok()) {
            size = size.max((raw.len() - body.len()).saturating_add(length));
            whole = body.len() >= length;
        }
    }
    if size as u64 > MAX_REPLY_BYTES { Err(REPLY_TOO_LARGE.into()) } else { Ok(whole) }
}

/// The head in lower case, and the body as far as it is here.
fn split_head(raw: &[u8]) -> Option<(String, &[u8])> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    Some((String::from_utf8_lossy(&raw[..split]).to_lowercase(), &raw[split + 4..]))
}

fn is_chunked(head: &str) -> bool {
    head.contains("transfer-encoding: chunked")
}

/// The chunks that are here in full, joined, and whether the one that ends the body is here too.
fn join_chunks(mut rest: &[u8]) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    while let Some(eol) = rest.windows(2).position(|w| w == b"\r\n") {
        let size_line = String::from_utf8_lossy(&rest[..eol]);
        let size_text = size_line.trim().split(';').next().unwrap_or("0");
        // `from_str_radix` takes a leading `+`: a size line must be hex digits only.
        let size = if size_text.bytes().all(|b| b.is_ascii_hexdigit()) { usize::from_str_radix(size_text, 16).unwrap_or(0) } else { 0 };
        if size == 0 {
            return (out, true);
        }
        let Some(end) = (eol + 2).checked_add(size).filter(|end| rest.len() >= *end) else { break };
        out.extend_from_slice(&rest[eol + 2..end]);
        rest = &rest[end.saturating_add(2).min(rest.len())..];
    }
    (out, false)
}

fn parse_response(raw: &[u8]) -> Result<Response, String> {
    let (head, body) = split_head(raw).ok_or("incomplete response")?;
    let status: u16 = head.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or("bad status line")?;
    let body = if is_chunked(&head) { join_chunks(body).0 } else { body.to_vec() };
    Ok(Response { status, body: String::from_utf8_lossy(&body).to_string() })
}

pub fn probe(ep: &Endpoint, timeout: Duration) -> Probe {
    model_from_reply(request(ep, "GET", "/v1/models", None, Some(timeout), None)).0
}

/// A probe owned by the consultation. The runtime drops the in-flight response on a skip,
/// including while the peer has sent no headers. The hook can itself run inside Tokio.
pub(crate) fn consult_probe(
    ep: &Endpoint,
    timeout: Duration,
    skipped: impl Fn() -> bool + Send,
) -> Option<(Probe, bool)> {
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(runtime) => runtime,
                Err(error) => return Some((Probe::Down(error.to_string()), false)),
            };
            runtime.block_on(async {
                tokio::select! {
                    biased;
                    _ = async {
                        while !skipped() {
                            tokio::time::sleep(Duration::from_millis(25)).await;
                        }
                    } => None,
                    reply = tokio::time::timeout(timeout, model_reply(ep)) => Some(model_from_reply(
                        reply.unwrap_or_else(|error| Err(error.to_string())),
                    )),
                }
            })
        }).join().unwrap_or_else(|_| Some((Probe::Down("advisor probe worker ended".into()), false)))
    })
}

pub(crate) fn async_client(ep: &Endpoint) -> Result<reqwest::Client, String> {
    check(ep).map_err(str::to_string)?;
    let builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .https_only(ep.https);
    let builder = if ep.https {
        builder.use_preconfigured_tls(pinned(ep)?)
    } else {
        builder.use_rustls_tls().tls_built_in_root_certs(false)
    };
    builder.build().map_err(|error| error.to_string())
}

async fn model_reply(ep: &Endpoint) -> Result<Response, String> {
    let client = async_client(ep)?;
    let scheme = if ep.https { "https" } else { "http" };
    let host = if ep.host.contains(':') { format!("[{}]", ep.host) } else { ep.host.clone() };
    let mut call = client.get(format!("{scheme}://{host}:{}{}/v1/models", ep.port, ep.base));
    if let Some(token) = &ep.token {
        call = call.bearer_auth(token);
    }
    let mut response = call.send().await.map_err(|error| {
        primary_trust::refusal(&error).unwrap_or_else(|| error.to_string())
    })?;
    let status = response.status().as_u16();
    if response.content_length().is_some_and(|length| length > MAX_REPLY_BYTES) {
        return Err(REPLY_TOO_LARGE.into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
        if (bytes.len() + chunk.len()) as u64 > MAX_REPLY_BYTES {
            return Err(REPLY_TOO_LARGE.into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let body = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    Ok(Response { status, body: String::from_utf8_lossy(body).into_owned() })
}

fn model_from_reply(reply: Result<Response, String>) -> (Probe, bool) {
    match model_metadata(reply) {
        Err(why) => (Probe::Down(why), false),
        Ok(model) => {
            let probe = match (model["id"].as_str(), model["state"].as_str()) {
                (None, _) => Probe::Down("no model listed".into()),
                (Some(id), None | Some("ready")) => Probe::Ready(id.to_string()),
                (Some(_), Some(state)) => Probe::NotReady(state.to_string()),
            };
            (probe, model["consult_load"].as_bool() == Some(true))
        }
    }
}

/// A load status only counts when it identifies the same consult as the completion.
pub(crate) fn probe_load(ep: &Endpoint, timeout: Duration, consult: &str) -> Option<String> {
    let model = model_metadata(request(ep, "GET", "/v1/models", None, Some(timeout), Some(consult))).ok()?;
    if model["consult"].as_str() == Some(consult) {
        model["load"].as_str().map(str::to_owned)
    } else {
        None
    }
}

fn model_metadata(reply: Result<Response, String>) -> Result<Value, String> {
    let r = reply?;
    if r.status != 200 {
        return Err(format!("status {}", r.status));
    }
    let value: Value = serde_json::from_str(&r.body).unwrap_or(Value::Null);
    Ok(value.get("data").and_then(|data| data.get(0)).cloned().unwrap_or(Value::Null))
}

/// One completion; blocks until the server answers (the caller owns the deadline).
pub fn complete(ep: &Endpoint, model: &str, system: &str, user: &str, max_tokens: u32) -> Result<String, CallError> {
    complete_with_timeout(ep, model, system, user, max_tokens, "high", None, None)
}

pub(crate) fn complete_with_timeout(ep: &Endpoint, model: &str, system: &str, user: &str, max_tokens: u32, effort: &str, timeout: Option<Duration>, consult: Option<&str>) -> Result<String, CallError> {
    let body = json!({"model": model, "reasoning_effort": effort, "max_tokens": max_tokens, "temperature": 0, "stream": false,
        "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}]});
    let response = request(ep, "POST", "/v1/chat/completions", Some(&body.to_string()), timeout, consult).map_err(CallError::Failed)?;
    match response.status {
        503 if incomplete_reasoning_body(response.body.as_bytes()) => Err(CallError::IncompleteReasoning),
        429 => Err(CallError::Busy),
        503 => Err(CallError::Failed(unavailable_reason(response.body.as_bytes()))),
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

    const WHOLE: &str = "{\"choices\":[{\"message\":{\"content\":\"advice\"}}]}";

    /// One completion from a server that sends `reply` and then does `end` with the connection.
    fn answered_by(reply: String, end: impl FnOnce(TcpStream) + Send) -> Result<String, CallError> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let ep = parse_url(&format!("http://{}", listener.local_addr().unwrap()), None).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                // Not the whole request: a close with unread bytes is a reset, on every system.
                stream.read_exact(&mut [0; 16]).unwrap();
                stream.write_all(reply.as_bytes()).unwrap();
                end(stream);
            });
            complete_with_timeout(&ep, "m", "s", "u", 50, "high", Some(Duration::from_secs(3)), None)
        })
    }

    /// The two ways a reply says where it ends.
    fn whole_replies() -> [String; 2] {
        let head = "HTTP/1.1 200 OK\r\nConnection: close\r\n";
        [
            format!("{head}Content-Length: {}\r\n\r\n{WHOLE}", WHOLE.len()),
            format!("{head}Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{WHOLE}\r\n0\r\n\r\n", WHOLE.len()),
        ]
    }

    /// On Windows a child process can keep the server's connection open past its answer, and the
    /// connection is reset when that child ends (ragon-tracker#2800).
    #[test]
    fn an_answer_that_arrived_whole_does_not_wait_for_the_end_of_the_connection() {
        for reply in whole_replies() {
            // Open until the call has returned: its own end of the connection closes then.
            let answer = answered_by(reply.clone(), |mut stream| drop(stream.read_to_end(&mut Vec::new())));
            assert_eq!(answer.as_deref().ok(), Some("advice"), "{answer:?} for {reply}");
        }
    }

    #[test]
    fn an_answer_that_arrived_whole_survives_a_reset() {
        for reply in whole_replies() {
            let answer = answered_by(reply.clone(), |stream| {
                std::thread::sleep(Duration::from_millis(200));
                drop(stream);
            });
            assert_eq!(answer.as_deref().ok(), Some("advice"), "{answer:?} for {reply}");
        }
    }

    #[test]
    fn a_reset_in_the_middle_of_an_answer_is_still_an_error() {
        let cut = [
            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{WHOLE}", WHOLE.len() + 1),
            format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{WHOLE}\r\n", WHOLE.len()),
            format!("HTTP/1.1 200 OK\r\n\r\n{WHOLE}"),
        ];
        for reply in cut {
            let answer = answered_by(reply.clone(), |stream| {
                std::thread::sleep(Duration::from_millis(200));
                drop(stream);
            });
            assert!(matches!(answer, Err(CallError::Failed(_))), "{answer:?} for {reply}");
        }
    }

    #[test]
    fn a_declared_length_over_the_byte_limit_is_refused_at_once() {
        let reply = format!("HTTP/1.1 200 OK\r\nContent-Length: {MAX_REPLY_BYTES}\r\n\r\n");
        let answer = answered_by(reply, |stream| {
            std::thread::sleep(Duration::from_millis(200));
            drop(stream);
        });
        assert!(matches!(&answer, Err(CallError::Failed(why)) if why == REPLY_TOO_LARGE), "{answer:?}");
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
