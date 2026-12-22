//! `ragon relay-forward` and `ragon --remote <address> --watch <host id>`: a listener on 127.0.0.1
//! that copies each TCP connection to the primary's gate over TLS checked against the primary's pin
//! (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.4, D3, T15).
//!
//! * **relay-forward** lets an unmodified Codex host use `codex remote-control`: its host check takes
//!   only the vendor's hosts and loopback, so it is given `chatgpt_base_url =
//!   "http://127.0.0.1:<port>/backend-api/"` and this listener carries the HTTP requests and the
//!   WebSocket upgrade to the primary. Ragon's own build reaches the primary directly (patch 0007).
//! * **--watch** names the relayed host a session watches: the launcher points Codex's `--remote` at
//!   a loopback listener of the same kind that adds `Ragon-Watch: <host id>` to the session's
//!   upgrade request, so no Codex patch carries it. Codex's reconnect hint at exit names the address
//!   typed and the flag, not that listener ([`reconnect_hint`], one line in patch 0008). When this
//!   device claimed the host's pairing code and the host is a desktop, the listener adds
//!   `Ragon-Paired-Client: <credential>` instead (`relay_cmd::saved_credential`): the primary lets
//!   no other device drive a desktop, whoever is signed in there.
//!
//! Every request head is rewritten on its way: `Host` names the primary (`<host>:<port>`), not the
//! loopback listener, and `--watch` adds its header; bodies, the upgrade's frames and every answer
//! go through unchanged. A request whose body has no `Content-Length` (chunked) is the connection's
//! last: it is sent with `Connection: close`, as nothing after it is parsed.
//!
//! The primary may be named by its overlay name: it is then proven as the launcher's own session
//! proves it (`node::overlay_host_session`, REMOTE_ACCESS §16.4.1) and must be the primary whose CA
//! is pinned here.
//!
//! The TLS handshake with the primary completes before a byte of the client is read, so a server
//! under another CA or name sees nothing. Connections are bounded ([`MAX_CONNECTIONS`]); one over the
//! bound is closed at once.

use std::ffi::OsString;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio_rustls::rustls;

use crate::remote_attach::{Host, load_pin, parse_target};

/// The default loopback port of `ragon relay-forward`.
pub const DEFAULT_PORT: u16 = 18321;
/// Connections carried at once; a host holds one WebSocket and a few short requests.
pub const MAX_CONNECTIONS: usize = 32;
pub const WATCH_HEADER: &str = "Ragon-Watch";
/// The credential the primary gave this device when it claimed a desktop's pairing code.
pub const PAIRED_CLIENT_HEADER: &str = "Ragon-Paired-Client";
const WATCH_FLAG: &str = "--watch";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HEAD_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a kept-alive connection may wait for its next request.
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_HEAD: usize = 16 * 1024;

/// The `--remote` address typed and the host id of this process's `--watch`, for the reconnect hint.
static WATCHED: Mutex<Option<(String, String)>> = Mutex::new(None);

/// Where every connection goes.
#[derive(Clone)]
pub struct Upstream {
    /// The name the TLS certificate must carry (an IP address as text is checked as one).
    pub host: String,
    pub addresses: Vec<SocketAddr>,
    /// The pin's configuration; `None` only for a loopback `ws://` target of `--watch`.
    pub tls: Option<Arc<rustls::ClientConfig>>,
}

impl Upstream {
    /// The `Host` every forwarded request carries: the name the certificate carries and the port.
    #[must_use]
    pub fn authority(&self) -> String {
        let port = self.addresses.first().map_or(443, SocketAddr::port);
        if self.host.contains(':') { format!("[{}]:{port}", self.host) } else { format!("{}:{port}", self.host) }
    }
}

/// A client TLS configuration that trusts `ca_pem` alone, never the system roots.
pub fn tls_config(ca_pem: &str) -> Result<Arc<rustls::ClientConfig>, String> {
    ragon_web_server::accounts_forward::tls_config(ca_pem)
}

/// What the listener adds to each request to name the host a session is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostHeader {
    /// `Ragon-Watch: <host id>`.
    Watch(String),
    /// `Ragon-Paired-Client: <credential>`; the credential names the host.
    PairedClient(String),
}

impl HostHeader {
    fn line(&self) -> String {
        match self {
            HostHeader::Watch(id) => format!("{WATCH_HEADER}: {id}\r\n"),
            HostHeader::PairedClient(credential) => format!("{PAIRED_CLIENT_HEADER}: {credential}\r\n"),
        }
    }
}

/// Accepts on `listener` until the process ends, at most `limit` connections at once.
/// `named` is added to every request head of each connection.
pub async fn serve(listener: TcpListener, upstream: Arc<Upstream>, named: Option<HostHeader>, limit: usize) {
    let slots = Arc::new(Semaphore::new(limit.max(1)));
    loop {
        let client = match listener.accept().await {
            Ok((client, _)) => client,
            Err(_) => {
                // Out of descriptors, for one: wait rather than spin.
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let Ok(slot) = slots.clone().try_acquire_owned() else { continue };
        let (upstream, named) = (upstream.clone(), named.clone());
        tokio::spawn(async move {
            let _ = forward(client, &upstream, named.as_ref()).await;
            drop(slot);
        });
    }
}

fn timed_out(_: tokio::time::error::Elapsed) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out")
}

async fn forward(client: TcpStream, upstream: &Upstream, named: Option<&HostHeader>) -> std::io::Result<()> {
    let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&upstream.addresses[..])).await.map_err(timed_out)??;
    let host = upstream.authority();
    match &upstream.tls {
        Some(config) => {
            let name = rustls::pki_types::ServerName::try_from(upstream.host.clone())
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?;
            let connector = tokio_rustls::TlsConnector::from(config.clone());
            let tls = tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(name, tcp)).await.map_err(timed_out)??;
            pipe(client, tls, &host, named).await
        }
        None => pipe(client, tcp, &host, named).await,
    }
}

/// Requests go up head by head (each rewritten), answers come back unchanged; each side's end is
/// passed on as a write shutdown, as `copy_bidirectional` does.
async fn pipe<S: AsyncRead + AsyncWrite + Unpin>(client: TcpStream, upstream: S, host: &str, named: Option<&HostHeader>) -> std::io::Result<()> {
    let (mut client_read, mut client_write) = client.into_split();
    let (mut upstream_read, mut upstream_write) = tokio::io::split(upstream);
    let up = async {
        requests(&mut client_read, &mut upstream_write, host, named).await?;
        upstream_write.shutdown().await
    };
    let down = async {
        tokio::io::copy(&mut upstream_read, &mut client_write).await?;
        client_write.shutdown().await
    };
    tokio::try_join!(up, down).map(|_| ())
}

/// How the bytes after a request head are carried.
#[derive(Debug, PartialEq, Eq)]
enum Body {
    /// This many bytes, then the next request's head.
    Length(u64),
    /// Everything to the end, unparsed: the upgrade's frames, or a chunked body (sent with
    /// `Connection: close`, so no request follows it on this connection).
    Rest { close: bool },
}

fn header<'a>(head: &'a [u8], wanted: &str) -> Option<&'a [u8]> {
    head.split(|&b| b == b'\n').skip(1).find_map(|line| {
        let colon = line.iter().position(|&b| b == b':')?;
        line[..colon].trim_ascii().eq_ignore_ascii_case(wanted.as_bytes()).then(|| line[colon + 1..].trim_ascii())
    })
}

fn body_of(head: &[u8]) -> std::io::Result<Body> {
    if header(head, "upgrade").is_some() || head.starts_with(b"CONNECT ") {
        return Ok(Body::Rest { close: false });
    }
    if header(head, "transfer-encoding").is_some() {
        return Ok(Body::Rest { close: true });
    }
    match header(head, "content-length") {
        None => Ok(Body::Length(0)),
        Some(value) => std::str::from_utf8(value)
            .ok()
            .and_then(|text| text.parse::<u64>().ok())
            .map(Body::Length)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "bad Content-Length")),
    }
}

async fn requests<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(client: &mut R, upstream: &mut W, host: &str, named: Option<&HostHeader>) -> std::io::Result<()> {
    let mut buffer = Vec::with_capacity(4096);
    let mut wait = HEAD_TIMEOUT;
    loop {
        let Some(head) = tokio::time::timeout(wait, read_head(client, &mut buffer)).await.map_err(timed_out)?? else {
            return Ok(());
        };
        let body = body_of(&head)?;
        upstream.write_all(&rewrite_head(&head, host, named, matches!(body, Body::Rest { close: true }))).await?;
        match body {
            Body::Length(length) => {
                let held = usize::try_from(length).unwrap_or(usize::MAX).min(buffer.len());
                upstream.write_all(&buffer[..held]).await?;
                buffer.drain(..held);
                let owed = length - held as u64;
                if owed > 0 && tokio::io::copy(&mut (&mut *client).take(owed), upstream).await? < owed {
                    return Err(std::io::ErrorKind::UnexpectedEof.into());
                }
            }
            Body::Rest { .. } => {
                upstream.write_all(&buffer).await?;
                tokio::io::copy(client, upstream).await?;
                return Ok(());
            }
        }
        wait = IDLE_TIMEOUT;
    }
}

/// The next request head from `buffer` and `stream`, up to and including its blank line; what was
/// read after it stays in `buffer`. `None` when the client closed between requests.
async fn read_head<R: AsyncRead + Unpin>(stream: &mut R, buffer: &mut Vec<u8>) -> std::io::Result<Option<Vec<u8>>> {
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buffer.split_off(end + 4);
            return Ok(Some(std::mem::replace(buffer, rest)));
        }
        if buffer.len() > MAX_HEAD {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "request head too large"));
        }
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return if buffer.is_empty() { Ok(None) } else { Err(std::io::ErrorKind::UnexpectedEof.into()) };
        }
        buffer.extend_from_slice(&chunk[..n]);
    }
}

/// `head` (ending in its blank line) with `Host` naming `host` (second line), any `Ragon-Watch`
/// and `Ragon-Paired-Client` replaced by `named` when given, and `Connection: close` when `close`; every other line
/// kept in its order.
pub fn rewrite_head(head: &[u8], host: &str, named: Option<&HostHeader>, close: bool) -> Vec<u8> {
    let body = head.strip_suffix(b"\r\n\r\n").unwrap_or(head);
    let mut out = Vec::with_capacity(head.len() + 96);
    for (index, line) in body.split(|&b| b == b'\n').enumerate() {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let name = line.split(|&b| b == b':').next().unwrap_or_default().trim_ascii();
        let dropped = |wanted: &str| name.eq_ignore_ascii_case(wanted.as_bytes());
        if index > 0 && (dropped("host") || (named.is_some() && (dropped(WATCH_HEADER) || dropped(PAIRED_CLIENT_HEADER))) || (close && dropped("connection"))) {
            continue;
        }
        out.extend_from_slice(line);
        out.extend_from_slice(b"\r\n");
        if index == 0 {
            out.extend_from_slice(format!("Host: {host}\r\n").as_bytes());
        }
    }
    if let Some(named) = named {
        out.extend_from_slice(named.line().as_bytes());
    }
    if close {
        out.extend_from_slice(b"Connection: close\r\n");
    }
    out.extend_from_slice(b"\r\n");
    out
}

/// Neither the group nor others may write what this process creates from now on (umask gains
/// 022). Codex's foreground `remote-control` creates its socket folder in `/tmp` under the umask and
/// then checks that only its owner can write there (`unix_socket.rs`), so under a umask of 002
/// `ragon remote-control` stopped before it linked.
pub fn no_group_write() {
    #[cfg(unix)]
    // SAFETY: umask only swaps the process's file-creation mask; called before Codex starts threads
    // that create files.
    unsafe {
        let mask = libc::umask(0o022);
        libc::umask(mask | 0o022);
    }
}

/// Codex's reconnect hint under `--watch` (`DisconnectInfo::command`, called from patch 0008):
/// `--remote` names the address typed and `--watch` the host, not this process's loopback
/// listener, which ends with the process. Left alone without `--watch`.
pub fn reconnect_hint(command: &mut Vec<String>) {
    let Some((typed, id)) = WATCHED.lock().ok().and_then(|slot| slot.clone()) else { return };
    if let Some(index) = command.iter().position(|word| word == "--remote")
        && index + 1 < command.len()
    {
        command.splice(index + 1..=index + 1, [typed, WATCH_FLAG.to_string(), id]);
    }
}

/// A host id as the header may carry it: 1 to 128 letters, digits, `.`, `_` or `-`.
pub fn valid_watch(id: &str) -> bool {
    (1..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Takes `--watch <id>` (or `--watch=<id>`) out of the command line, which Codex does not know.
/// Nothing after `--` is looked at.
pub fn without_watch_flag(args: Vec<OsString>) -> (Vec<OsString>, Option<String>) {
    let mut out = Vec::with_capacity(args.len());
    let mut found = None;
    let mut rest = args.into_iter().enumerate();
    while let Some((index, arg)) = rest.next() {
        match arg.to_str() {
            Some("--") if index > 0 => {
                out.push(arg);
                out.extend(rest.map(|(_, arg)| arg));
                break;
            }
            Some(WATCH_FLAG) if index > 0 => found = Some(rest.next().map(|(_, value)| value.to_string_lossy().into_owned()).unwrap_or_default()),
            Some(text) if index > 0 && text.starts_with("--watch=") => found = Some(text["--watch=".len()..].to_string()),
            _ => out.push(arg),
        }
    }
    (out, found)
}

/// The index of `--remote`'s value in `args` and the value.
fn remote_value(args: &[OsString]) -> Option<(usize, String)> {
    let end = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
    args[..end].iter().enumerate().skip(1).find_map(|(index, arg)| match arg.to_str() {
        Some("--remote") => args.get(index + 1).filter(|_| index + 1 < end).map(|value| (index + 1, value.to_string_lossy().into_owned())),
        Some(text) => text.strip_prefix("--remote=").map(|value| (index, value.to_string())),
        None => None,
    })
}

/// The addresses of `host`: the overlay's proven ones when the session is bound to it, never the
/// system resolver for an overlay name.
async fn addresses(host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let url = format!("https://{}:{port}", if host.contains(':') { format!("[{host}]") } else { host.to_string() });
    if let Some(bound) = crate::proxy::overlay_binding().filter(|bound| bound.covers(&url)) {
        return Ok(bound.addresses.iter().map(|address| SocketAddr::new(address.ip(), port)).collect());
    }
    if crate::proxy::is_overlay_host(&url) {
        return proven_overlay(host, &url, port).await;
    }
    let found: Vec<SocketAddr> = tokio::net::lookup_host((host, port)).await.map_err(|error| format!("cannot resolve {host}: {error}"))?.collect();
    if found.is_empty() { Err(format!("cannot resolve {host}")) } else { Ok(found) }
}

/// The addresses of the primary at its overlay name, proven as the launcher's own session proves it
/// (`node::overlay_host_session`, REMOTE_ACCESS §16.4.1): the remembered node's own overlay name
/// only, NetBird's network checked, the node's info read under its pin at the addresses NetBird gave.
/// The node proven must be the primary pinned here, whose CA the forwarder trusts. The process's
/// overlay binding is left as it was: only the addresses are kept.
async fn proven_overlay(host: &str, url: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let before = crate::proxy::overlay_binding();
    let home = ragon_node_locator::codex_home();
    let proven = crate::node::overlay_host_session(&crate::auth::system_resolver, home.as_deref(), url, ragon_node_locator::remembered().as_ref()).await;
    let bound = crate::proxy::overlay_binding();
    crate::proxy::bind_overlay(before);
    proven.map_err(|error| error.to_string())?;
    let bound = bound.ok_or_else(|| format!("{host} was not proven"))?;
    let primary = home.as_deref().and_then(crate::remote_join::pinned_primary).map(|(id, _)| id);
    if primary.as_deref() != Some(bound.node_id.as_str()) {
        return Err(format!("{host} is node {}, not the primary whose CA is pinned here.", bound.node_id));
    }
    Ok(bound.addresses.iter().map(|address| SocketAddr::new(address.ip(), port)).collect())
}

/// The pinned primary's CA as a TLS configuration (`<ragon home>/nodes/<id>/ca.pem`, read by
/// [`load_pin`]: one certificate, never trust on first use), and the primary's id.
fn primary_tls() -> Result<(String, Arc<rustls::ClientConfig>), String> {
    let home = crate::auth::local::ragon_home().ok_or("cannot find the Ragon home")?;
    let (id, _) = crate::remote_join::pinned_primary(&home).ok_or("No CA is pinned for the primary yet: run ragon login first.")?;
    let pin = load_pin(Host::current().map_err(|refusal| refusal.to_string())?, &home, &id).map_err(|refusal| refusal.to_string())?;
    Ok((id, tls_config(&pin.pem)?))
}

/// `--watch <id>` beside `--remote`: the listener is started and `--remote` pointed at it. Without
/// `--remote` the command line is left as it is (Codex then refuses an unknown `--watch` itself).
pub async fn with_watch(args: Vec<OsString>) -> Result<Vec<OsString>, String> {
    if remote_value(&args).is_none() {
        return Ok(args);
    }
    match without_watch_flag(args) {
        (args, Some(id)) => watch_through_loopback(args, &id).await,
        (args, None) => Ok(args),
    }
}

/// `ragon --remote <address> --watch <id>`: starts the loopback listener for this process and
/// returns `args` with `--remote` pointed at it.
pub async fn watch_through_loopback(mut args: Vec<OsString>, id: &str) -> Result<Vec<OsString>, String> {
    if !valid_watch(id) {
        return Err("`--watch` needs a host id of letters, digits, `.`, `_` or `-`.".into());
    }
    let (index, address) = remote_value(&args).ok_or("`--watch` needs `--remote <address>`.")?;
    let target = parse_target(&address).map_err(|refusal| refusal.to_string())?;
    let tls = if target.secure { Some(primary_tls()?.1) } else { None };
    let upstream = Upstream { addresses: addresses(&target.host, target.port).await?, host: target.host, tls };
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.map_err(|error| error.to_string())?;
    let port = listener.local_addr().map_err(|error| error.to_string())?.port();
    let named = match crate::auth::local::ragon_home().and_then(|home| crate::relay_cmd::saved_credential(&home, id)) {
        Some(credential) => HostHeader::PairedClient(credential),
        None => HostHeader::Watch(id.to_string()),
    };
    tokio::spawn(serve(listener, Arc::new(upstream), Some(named), MAX_CONNECTIONS));
    if let Ok(mut slot) = WATCHED.lock() {
        *slot = Some((address.clone(), id.to_string()));
    }
    let local = format!("ws://127.0.0.1:{port}/");
    let value = if args[index].to_string_lossy().starts_with("--remote=") { format!("--remote={local}") } else { local };
    args[index] = value.into();
    Ok(args)
}

const USAGE: &str = "Usage: ragon relay-forward [--port <port>] [--to https://<primary>:<port>]";

/// `ragon relay-forward [--port N] [--to URL]`: runs until stopped.
pub async fn run_cli(args: &[String]) -> i32 {
    let mut port = DEFAULT_PORT;
    let mut to = None;
    let mut words = args.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            "--port" => match words.next().and_then(|value| value.parse::<u16>().ok()).filter(|port| *port > 0) {
                Some(value) => port = value,
                None => return usage(),
            },
            "--to" => match words.next() {
                Some(value) => to = Some(value.clone()),
                None => return usage(),
            },
            _ => return usage(),
        }
    }
    match run(port, to).await {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("ragon relay-forward: {message}");
            1
        }
    }
}

fn usage() -> i32 {
    eprintln!("{USAGE}");
    2
}

async fn run(port: u16, to: Option<String>) -> Result<(), String> {
    let gate = match to {
        Some(url) => url,
        None => crate::node::resolve_host(false).await.map_err(|error| error.to_string())?,
    };
    let url = reqwest::Url::parse(gate.trim()).map_err(|_| format!("{gate} is not a URL"))?;
    if url.scheme() != "https" {
        return Err(format!(
            "{gate} is not an https gate. On the primary itself, point chatgpt_base_url at http://127.0.0.1:8000/backend-api/ directly."
        ));
    }
    let host = url.host_str().ok_or("the gate has no host")?.trim_start_matches('[').trim_end_matches(']').to_string();
    let upstream_port = url.port_or_known_default().unwrap_or(443);
    let (id, tls) = primary_tls()?;
    let upstream = Upstream { addresses: addresses(&host, upstream_port).await?, host, tls: Some(tls) };
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await.map_err(|error| format!("cannot listen on 127.0.0.1:{port}: {error}"))?;
    println!("Forwarding 127.0.0.1:{port} to {gate} under the pinned CA of the primary {id}.");
    println!("In the Codex host's config.toml: chatgpt_base_url = \"http://127.0.0.1:{port}/backend-api/\"");
    serve(listener, Arc::new(upstream), None, MAX_CONNECTIONS).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_watch_flag_is_taken_out_in_both_forms_and_never_after_the_separator() {
        let (args, watch) = without_watch_flag(os(&["ragon", "--remote", "wss://p:8000/", "--watch", "h-1"]));
        assert_eq!((args, watch.as_deref()), (os(&["ragon", "--remote", "wss://p:8000/"]), Some("h-1")));
        let (args, watch) = without_watch_flag(os(&["ragon", "--watch=h.2", "--remote=wss://p:8000/"]));
        assert_eq!((args, watch.as_deref()), (os(&["ragon", "--remote=wss://p:8000/"]), Some("h.2")));
        let (args, watch) = without_watch_flag(os(&["ragon", "exec", "--", "--watch", "x"]));
        assert_eq!((args, watch), (os(&["ragon", "exec", "--", "--watch", "x"]), None));
    }

    #[test]
    fn the_head_names_the_primary_replaces_the_watch_header_and_keeps_every_other_line() {
        let head = b"GET / HTTP/1.1\r\nHost: 127.0.0.1:1\r\nragon-watch: other\r\nUpgrade: websocket\r\n\r\n";
        let out = String::from_utf8(rewrite_head(head, "box.example:8000", Some(&HostHeader::Watch("h1".into())), false)).unwrap();
        assert_eq!(out, "GET / HTTP/1.1\r\nHost: box.example:8000\r\nUpgrade: websocket\r\nRagon-Watch: h1\r\n\r\n");
        // A desktop's credential takes the place of both headers: the primary refuses the two together.
        let head = b"GET / HTTP/1.1\r\nHost: 127.0.0.1:1\r\nRagon-Watch: other\r\nragon-paired-client: x\r\nUpgrade: websocket\r\n\r\n";
        let out = String::from_utf8(rewrite_head(head, "box.example:8000", Some(&HostHeader::PairedClient("cli_a.b".into())), false)).unwrap();
        assert_eq!(out, "GET / HTTP/1.1\r\nHost: box.example:8000\r\nUpgrade: websocket\r\nRagon-Paired-Client: cli_a.b\r\n\r\n");
        // Without --watch a client's own header is passed on; a chunked request closes the connection.
        let head = b"POST /x HTTP/1.1\r\nhost: 127.0.0.1:1\r\nRagon-Watch: x\r\nConnection: keep-alive\r\nTransfer-Encoding: chunked\r\n\r\n";
        let out = String::from_utf8(rewrite_head(head, "[2001:db8::1]:8000", None, true)).unwrap();
        assert_eq!(out, "POST /x HTTP/1.1\r\nHost: [2001:db8::1]:8000\r\nRagon-Watch: x\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n");
    }

    #[test]
    fn the_body_decides_what_follows_a_head() {
        assert_eq!(body_of(b"GET / HTTP/1.1\r\nUpgrade: websocket\r\n\r\n").unwrap(), Body::Rest { close: false });
        assert_eq!(body_of(b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap(), Body::Rest { close: true });
        assert_eq!(body_of(b"POST / HTTP/1.1\r\nContent-Length: 12\r\n\r\n").unwrap(), Body::Length(12));
        assert_eq!(body_of(b"GET / HTTP/1.1\r\nX-Upgrade-Note: 1\r\n\r\n").unwrap(), Body::Length(0));
        assert!(body_of(b"POST / HTTP/1.1\r\nContent-Length: -1\r\n\r\n").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn remote_control_takes_group_and_other_write_out_of_the_umask() {
        // SAFETY: the test reads and restores the mask; nothing else in this test creates files.
        let before = unsafe { libc::umask(0o002) };
        no_group_write();
        let after = unsafe { libc::umask(before) };
        assert_eq!(after, 0o022);
    }

    #[test]
    fn the_reconnect_hint_names_the_typed_address_and_the_watch() {
        *WATCHED.lock().unwrap() = Some(("wss://box.example:8000/".into(), "h-2".into()));
        let mut command: Vec<String> = ["codex", "--remote", "ws://127.0.0.1:41000/"].map(String::from).to_vec();
        reconnect_hint(&mut command);
        assert_eq!(command, ["codex", "--remote", "wss://box.example:8000/", "--watch", "h-2"]);
        *WATCHED.lock().unwrap() = None;
        let mut command: Vec<String> = ["codex", "--remote", "ws://127.0.0.1:41000/"].map(String::from).to_vec();
        reconnect_hint(&mut command);
        assert_eq!(command, ["codex", "--remote", "ws://127.0.0.1:41000/"]);
    }

    #[test]
    fn a_host_id_cannot_break_the_header() {
        assert!(valid_watch("3f2c1a9e-0b1d-4c5e-8f00-123456789abc"));
        for bad in ["", "a b", "a\r\nX: y", "a:b", &"x".repeat(129)] {
            assert!(!valid_watch(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_remote_value_is_found_in_both_forms() {
        assert_eq!(remote_value(&os(&["ragon", "--remote", "wss://p:1/"])), Some((2, "wss://p:1/".into())));
        assert_eq!(remote_value(&os(&["ragon", "--remote=wss://p:1/"])), Some((1, "wss://p:1/".into())));
        assert_eq!(remote_value(&os(&["ragon", "--", "--remote", "wss://p:1/"])), None);
    }
}
