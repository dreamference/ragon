//! `ragon relay-forward` and `ragon --remote <address> --watch <host id>`: a listener on 127.0.0.1
//! that copies each TCP connection to the primary's gate over TLS checked against the primary's pin
//! (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.4, D3, T15).
//!
//! * **relay-forward** lets an unmodified Codex host use `codex remote-control`: its host check takes
//!   only the vendor's hosts and loopback, so it is given `chatgpt_base_url =
//!   "http://127.0.0.1:<port>/backend-api/"` and this listener carries the HTTP requests and the
//!   WebSocket upgrade to the primary, bytes unchanged. Ragon's own build reaches the primary
//!   directly (patch 0007).
//! * **--watch** names the relayed host a session watches: the launcher points Codex's `--remote` at
//!   a loopback listener of the same kind that adds `Ragon-Watch: <host id>` to the session's
//!   upgrade request and copies everything else unchanged, so no Codex patch carries it.
//!
//! The TLS handshake with the primary completes before a byte of the client is read, so a server
//! under another CA or name sees nothing. Connections are bounded ([`MAX_CONNECTIONS`]); one over the
//! bound is closed at once.

use std::ffi::OsString;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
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
const WATCH_FLAG: &str = "--watch";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HEAD_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_HEAD: usize = 16 * 1024;

/// Where every connection goes.
#[derive(Clone)]
pub struct Upstream {
    /// The name the TLS certificate must carry (an IP address as text is checked as one).
    pub host: String,
    pub addresses: Vec<SocketAddr>,
    /// The pin's configuration; `None` only for a loopback `ws://` target of `--watch`.
    pub tls: Option<Arc<rustls::ClientConfig>>,
}

/// A client TLS configuration that trusts `ca_pem` alone, never the system roots.
pub fn tls_config(ca_pem: &str) -> Result<Arc<rustls::ClientConfig>, String> {
    ragon_web_server::accounts_forward::tls_config(ca_pem)
}

/// Accepts on `listener` until the process ends, at most `limit` connections at once.
/// `watch` adds `Ragon-Watch` to the first request head of each connection.
pub async fn serve(listener: TcpListener, upstream: Arc<Upstream>, watch: Option<String>, limit: usize) {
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
        let (upstream, watch) = (upstream.clone(), watch.clone());
        tokio::spawn(async move {
            let _ = forward(client, &upstream, watch.as_deref()).await;
            drop(slot);
        });
    }
}

fn timed_out(_: tokio::time::error::Elapsed) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out")
}

async fn forward(client: TcpStream, upstream: &Upstream, watch: Option<&str>) -> std::io::Result<()> {
    let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&upstream.addresses[..])).await.map_err(timed_out)??;
    match &upstream.tls {
        Some(config) => {
            let name = rustls::pki_types::ServerName::try_from(upstream.host.clone())
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?;
            let connector = tokio_rustls::TlsConnector::from(config.clone());
            let tls = tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(name, tcp)).await.map_err(timed_out)??;
            pipe(client, tls, watch).await
        }
        None => pipe(client, tcp, watch).await,
    }
}

async fn pipe<S: AsyncRead + AsyncWrite + Unpin>(mut client: TcpStream, mut upstream: S, watch: Option<&str>) -> std::io::Result<()> {
    if let Some(id) = watch {
        let (head, rest) = tokio::time::timeout(HEAD_TIMEOUT, read_head(&mut client)).await.map_err(timed_out)??;
        upstream.write_all(&with_watch_header(&head, id)).await?;
        upstream.write_all(&rest).await?;
    }
    tokio::io::copy_bidirectional(&mut client, &mut upstream).await.map(|_| ())
}

/// The request head up to and including its blank line, and the bytes read after it.
async fn read_head(stream: &mut TcpStream) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    let mut buffer = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    loop {
        if let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buffer.split_off(end + 4);
            return Ok((buffer, rest));
        }
        if buffer.len() > MAX_HEAD {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "request head too large"));
        }
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buffer.extend_from_slice(&chunk[..n]);
    }
}

/// `head` (ending in its blank line) with any `Ragon-Watch` line replaced by one naming `id`.
pub fn with_watch_header(head: &[u8], id: &str) -> Vec<u8> {
    let body = head.strip_suffix(b"\r\n\r\n").unwrap_or(head);
    let mut out = Vec::with_capacity(head.len() + 64);
    for (index, line) in body.split(|&b| b == b'\n').enumerate() {
        let name = line.split(|&b| b == b':').next().unwrap_or_default();
        if index > 0 && name.trim_ascii().eq_ignore_ascii_case(WATCH_HEADER.as_bytes()) {
            continue;
        }
        out.extend_from_slice(line.strip_suffix(b"\r").unwrap_or(line));
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("{WATCH_HEADER}: {id}\r\n\r\n").as_bytes());
    out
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
        // Only `relay-forward` without `--to` proves the node first (in `resolve_host`).
        return Err(format!("{host} is an overlay name: run relay-forward without --to; --watch over the overlay is not supported yet."));
    }
    let found: Vec<SocketAddr> = tokio::net::lookup_host((host, port)).await.map_err(|error| format!("cannot resolve {host}: {error}"))?.collect();
    if found.is_empty() { Err(format!("cannot resolve {host}")) } else { Ok(found) }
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
    tokio::spawn(serve(listener, Arc::new(upstream), Some(id.to_string()), MAX_CONNECTIONS));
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
    fn the_header_replaces_any_the_client_sent_and_keeps_every_other_line() {
        let head = b"GET / HTTP/1.1\r\nHost: 127.0.0.1:1\r\nragon-watch: other\r\nUpgrade: websocket\r\n\r\n";
        let out = String::from_utf8(with_watch_header(head, "h1")).unwrap();
        assert_eq!(out, "GET / HTTP/1.1\r\nHost: 127.0.0.1:1\r\nUpgrade: websocket\r\nRagon-Watch: h1\r\n\r\n");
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
