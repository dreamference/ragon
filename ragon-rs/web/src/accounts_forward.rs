//! The sign-in back end of a node with no accounts service of its own (a Windows node).
//!
//! `ragon web` signs a browser in through the accounts service on loopback ([`ACCOUNTS_ADDR`],
//! web_login.rs) and its Account page goes through `accounts_url` (account.rs). On a Linux node
//! that is the Python service on 18100, which on a secondary forwards the authentication routes to
//! the pinned primary (`dreamference/accounts/accounts_secondary.py`, specs/DREAMFERENCE_AUTH.md
//! §7). A Windows node can never be primary and has no Python, so `ragon web serve` holds the same
//! loopback port itself, forwarding the same routes unchanged to the primary's gate over HTTPS,
//! verified against the primary's pinned CA and nothing else. It keeps no accounts and no cache:
//! web_login's own 60 s cache of `/ragon/v1/users/me` is the one AUTH §7 asks for.
//!
//! The primary is the one the node's `node-advertise.json` pins (`"primary": "<node id>"`), at
//! the address it names (`"primary_url": "https://<name>:<port>"`), its CA the pin the launcher
//! keeps for that id (`<codex home>/nodes/<id>/ca.pem`, or the file beside it for the authority that
//! the port shows: `authority_file`). Without all three nothing is forwarded:
//! the sign-in page then says the accounts service cannot be reached, and pairing and the
//! one-time link still sign a browser in.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ragon_remote_node::primary_trust::Trust;
use serde_json::Value;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::net::TcpStream;
use tokio::sync::Semaphore;

pub use crate::web_login::ACCOUNTS_ADDR;

/// The largest request head taken; the accounts service's own body limit is 64 KiB.
const MAX_HEAD: usize = 16 * 1024;
const MAX_CONNECTIONS: usize = 64;
const HEAD_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(30);

/// Where the forwarder sends: the primary's gate and the CA it must be signed by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upstream {
    pub node_id: String,
    /// The TLS server name and `Host`.
    pub host: String,
    pub port: u16,
    pub ca_pem: String,
}

/// The routes a secondary forwards to its primary unchanged, exactly `accounts_secondary.py`'s
/// `FORWARDED_EXACT` and `FORWARDED_PREFIXES` (AUTH §7); everything else answers 404 here.
pub const FORWARDED_EXACT: &[&str] = &[
    "/codex/device",
    "/.well-known/openid-configuration",
    "/ragon/v1/users",
    "/ragon/v1/nodes",
    "/ragon/v1/setup",
    "/backend-api/plugins/featured",
];
pub const FORWARDED_PREFIXES: &[&str] = &[
    "/oauth",
    "/api/accounts/deviceauth",
    "/ragon/v1/users",
    "/ragon/v1/bindings",
    "/ragon/v1/nodes",
    "/backend-api/ps/plugins",
    "/ragon/v1/plugins.git",
];
/// The request headers passed on (`FORWARD_HEADERS`), plus the body's framing.
/// The request headers passed on. The body's framing is not among them: the forwarder reads one
/// body of `Content-Length` bytes itself (`body_length`) and states that length afresh.
pub const FORWARD_HEADERS: &[&str] = &["authorization", "api-key", "content-type", "accept", "chatgpt-account-id", "openai-organization"];

/// The largest body the Linux accounts service reads (`accounts_service.py` MAX_BODY).
pub const MAX_BODY: usize = 64 * 1024;

pub fn forwarded(path: &str) -> bool {
    let route = path.split('?').next().unwrap_or(path);
    FORWARDED_EXACT.contains(&route)
        || FORWARDED_PREFIXES.iter().any(|prefix| route == *prefix || route.strip_prefix(prefix).is_some_and(|rest| rest.starts_with('/')))
}

/// `https://<host>[:<port>]` (port 8000 when absent, the gate's) as host and port; a name of
/// letters, digits, dots and hyphens only.
pub fn parse_primary_url(url: &str) -> Option<(String, u16)> {
    let rest = url.trim().strip_prefix("https://")?.trim_end_matches('/');
    let (host, port) = match rest.rsplit_once(':') {
        Some((host, port)) => (host, crate::ascii_uint::<u16>(port)?),
        None => (rest, 8000),
    };
    let plain = !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    plain.then(|| (host.to_ascii_lowercase(), port))
}

/// The upstream the node's files name, or why there is none (a line for the server's log).
pub fn upstream(home: &Path, codex_home: &Path) -> Result<Upstream, String> {
    let advert = home.join(".config/dreamference/node-advertise.json");
    let value: Value = std::fs::read_to_string(&advert)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .ok_or_else(|| format!("{} is missing or not JSON", advert.display()))?;
    let node_id = value
        .get("primary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        .ok_or("no primary is pinned (\"primary\" in node-advertise.json)")?
        .to_string();
    let (host, port) = value
        .get("primary_url")
        .and_then(Value::as_str)
        .and_then(parse_primary_url)
        .ok_or("the primary's address is not set (\"primary_url\": \"https://<name>:8000\" in node-advertise.json)")?;
    let pin = codex_home.join("nodes").join(&node_id).join("ca.pem");
    let pin = ragon_node_locator::authority_file(&pin, &host, port);
    let ca_pem = std::fs::read_to_string(&pin)
        .ok()
        .filter(|text| text.contains("BEGIN CERTIFICATE"))
        .ok_or_else(|| format!("the primary's CA is not pinned ({})", pin.display()))?;
    Ok(Upstream { node_id, host, port, ca_pem })
}

/// What a client trusts that calls the primary `node` at `host` and `port`: that primary, by `ca_pem`,
/// its authority there, and with `system` whom the system's authorities vouch for as well.
pub fn trust(ca_pem: &[u8], node: Option<&str>, host: &str, port: u16, system: bool) -> Trust {
    Trust { pem: ca_pem.to_vec(), node: node.map(str::to_string), at_door: ragon_node_locator::shows_door(host, port), system, any_name: false }
}

/// A client TLS configuration that trusts the pinned primary alone.
pub fn tls_config(upstream: &Upstream) -> Result<Arc<rustls::ClientConfig>, String> {
    let trust = trust(upstream.ca_pem.as_bytes(), Some(&upstream.node_id), &upstream.host, upstream.port, false);
    trust.config().map(Arc::new).map_err(|why| format!("pinned CA: {why}"))
}

/// The request line's method and path, and the head rewritten for the primary: its own `Host`,
/// `Connection: close`, and of the client's headers only [`FORWARD_HEADERS`]. Device-code start
/// also gets a public host derived from the request's Host. The caller adds the body framing.
pub fn rewrite_head(head: &str, host: &str, port: u16) -> Option<(String, String, String)> {
    let mut lines = head.split("\r\n");
    if lines.clone().any(|line| line.contains(['\r', '\n'])) {
        return None;
    }
    let request = lines.next()?;
    let mut parts = request.split(' ');
    let (method, path, version) = (parts.next()?, parts.next()?, parts.next()?);
    if !version.starts_with("HTTP/1.") || parts.next().is_some() || !path.starts_with('/') {
        return None;
    }
    let authority = if port == 443 { host.to_string() } else { format!("{host}:{port}") };
    let mut out = format!("{method} {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n");
    let device_start = method == "POST" && path.split('?').next() == Some("/api/accounts/deviceauth/usercode");
    let mut public_host = None;
    for line in lines.filter(|line| !line.is_empty()) {
        let (name, value) = line.split_once(':').unwrap_or((line, ""));
        let name = name.trim().to_ascii_lowercase();
        if device_start && name == "host" && public_host.replace(value.trim()).is_some() {
            return None;
        }
        if FORWARD_HEADERS.contains(&name.as_str()) {
            out.push_str(line);
            out.push_str("\r\n");
        }
    }
    if let Some(host) = public_host.filter(|host| !host.is_empty() && *host != "127.0.0.1:18100") {
        out.push_str(&format!("X-Ragon-Public-Host: {host}\r\n"));
    }
    Some((method.to_string(), path.to_string(), out))
}

/// The Linux accounts service's §10 error answer (`AccountsOauth.api_error`), whole.
fn api_error(status: u16, reason: &str, code: &str, message: &str) -> String {
    let body = serde_json::json!({ "error": { "message": message, "type": "invalid_request_error", "param": null, "code": code } }).to_string();
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// The length of the one body a request head announces, judged as the Linux accounts service
/// judges it (`AccountsService.answer`): chunked (or any transfer coding) is refused with 411, a
/// Content-Length that is not a number (or two that differ) with 400, one above 64 KiB with 413;
/// none is an empty body. The error is the whole answer to send back.
pub fn body_length(head: &str) -> Result<usize, String> {
    let mut length: Option<&str> = None;
    for line in head.split("\r\n").skip(1) {
        let Some((name, value)) = line.split_once(':') else { continue };
        let (name, value) = (name.trim().to_ascii_lowercase(), value.trim());
        if name == "transfer-encoding" {
            return Err(api_error(411, "Length Required", "length_required", "Send a Content-Length."));
        }
        if name == "content-length" {
            if length.is_some_and(|seen| seen != value) {
                return Err(api_error(400, "Bad Request", "invalid_request", "Bad Content-Length."));
            }
            length = Some(value);
        }
    }
    let Some(value) = length.filter(|value| !value.is_empty()) else { return Ok(0) };
    match crate::ascii_int(value).ok_or(()) {
        Ok(n) if n < 0 || n as u64 > MAX_BODY as u64 => Err(api_error(413, "Payload Too Large", "body_too_large", "The body is too large.")),
        Ok(n) => Ok(n as usize),
        Err(_) => Err(api_error(400, "Bad Request", "invalid_request", "Bad Content-Length.")),
    }
}

/// Reads the rest of a body of `length` bytes after `early` (what came with the head); bytes past
/// it (a second, pipelined request) are dropped. None when the client stops short.
async fn read_body<R: tokio::io::AsyncRead + Unpin>(stream: &mut R, mut early: Vec<u8>, length: usize) -> Option<Vec<u8>> {
    early.truncate(length);
    let mut chunk = [0u8; 4096];
    while early.len() < length {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        early.extend_from_slice(&chunk[..n.min(length - early.len())]);
    }
    Some(early)
}

fn answer(status: u16, reason: &str, message: &str) -> String {
    let body = serde_json::json!({ "error": message }).to_string();
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn json_ok(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// What an unreachable primary answers (AUTH §10, remote-sessions §3.2 V18): the live check 401,
/// GET reads of the plugin catalogue an empty list, any other route 503.
pub fn unreachable(path: &str) -> String {
    unreachable_for("GET", path)
}

pub fn unreachable_for(method: &str, path: &str) -> String {
    let route = path.split('?').next().unwrap_or(path).trim_end_matches('/');
    if route.starts_with("/ragon/v1/users/me") {
        return answer(401, "Unauthorized", "authentication server unreachable");
    }
    if method == "GET" {
        match route {
            "/backend-api/ps/plugins/list"
            | "/backend-api/ps/plugins/search"
            | "/backend-api/ps/plugins/workspace/shared"
            | "/backend-api/ps/plugins/installed" => {
                return json_ok(r#"{"plugins":[],"pagination":{"next_page_token":null}}"#);
            }
            "/backend-api/ps/plugins/suggested/codex" => {
                return json_ok(r#"{"enabled":false,"plugins":[]}"#);
            }
            "/backend-api/plugins/featured" => {
                return json_ok("[]");
            }
            _ => {}
        }
    }
    answer(503, "Service Unavailable", "authentication server unreachable")
}

/// Reads up to the end of the head; the bytes after it (the start of a body) come back too.
async fn read_head(stream: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buffer = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    loop {
        if let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buffer.split_off(end + 4);
            let head = String::from_utf8(buffer[..end].to_vec()).ok()?;
            return Some((head, rest));
        }
        if buffer.len() > MAX_HEAD {
            return None;
        }
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..n]);
    }
}

/// One connection: a single request forwarded, the primary's answer copied back, then closed.
async fn forward(
    mut client: TcpStream,
    upstream: Arc<Upstream>,
    tls: Arc<rustls::ClientConfig>,
    head_timeout: Duration,
) {
    let Ok(Some((received, early))) =
        tokio::time::timeout(head_timeout, read_head(&mut client)).await
    else {
        return;
    };
    let Some((method, path, head)) = rewrite_head(&received, &upstream.host, upstream.port) else {
        let _ = client.write_all(answer(400, "Bad Request", "bad request").as_bytes()).await;
        return;
    };
    if !forwarded(&path) {
        let _ = client.write_all(answer(404, "Not Found", "not an authentication route").as_bytes()).await;
        return;
    }
    // One request, bounded, read whole here: the primary gets exactly one body of a stated length.
    let length = match body_length(&received) {
        Ok(length) => length,
        Err(refusal) => {
            let _ = client.write_all(refusal.as_bytes()).await;
            return;
        }
    };
    let Ok(Some(body)) = tokio::time::timeout(EXCHANGE_TIMEOUT, read_body(&mut client, early, length)).await else {
        let _ = client.write_all(answer(400, "Bad Request", "the request did not arrive whole").as_bytes()).await;
        return;
    };
    let head = format!("{head}Content-Length: {length}\r\n\r\n");
    let connected = tokio::time::timeout(CONNECT_TIMEOUT, async {
        let tcp = TcpStream::connect((upstream.host.as_str(), upstream.port)).await.map_err(|err| err.to_string())?;
        let name = rustls::pki_types::ServerName::try_from(upstream.host.clone()).map_err(|err| err.to_string())?;
        tokio_rustls::TlsConnector::from(tls).connect(name, tcp).await.map_err(|err| err.to_string())
    })
    .await;
    let mut primary = match connected {
        Ok(Ok(stream)) => stream,
        Ok(Err(_)) | Err(_) => {
            let _ = client.write_all(unreachable_for(&method, &path).as_bytes()).await;
            return;
        }
    };
    let exchange = async {
        primary.write_all(head.as_bytes()).await?;
        primary.write_all(&body).await?;
        primary.flush().await?;
        // The answer comes back until the primary closes, which `Connection: close` makes it do
        // after one answer. Nothing more of the client's goes on.
        tokio::io::copy(&mut primary, &mut client).await?;
        client.shutdown().await
    };
    let _ = tokio::time::timeout(EXCHANGE_TIMEOUT, exchange).await;
}

/// Serves the forwarder on `listener` until the process ends, trusting what `tls` trusts (made by
/// [`tls_config`] from the pinned CA before the caller reports sign-in as on).
pub async fn serve(listener: TcpListener, upstream: Upstream, tls: Arc<rustls::ClientConfig>) {
    serve_with_limits(
        listener,
        upstream,
        tls,
        Arc::new(Semaphore::new(MAX_CONNECTIONS)),
        HEAD_TIMEOUT,
    )
    .await;
}

async fn serve_with_limits(
    listener: TcpListener,
    upstream: Upstream,
    tls: Arc<rustls::ClientConfig>,
    connections: Arc<Semaphore>,
    head_timeout: Duration,
) {
    let upstream = Arc::new(upstream);
    loop {
        let Ok((client, peer)) = listener.accept().await else { continue };
        if !peer.ip().is_loopback() {
            continue;
        }
        // Close excess sockets here so they never start a task or wait for a permit.
        let Ok(permit) = connections.clone().try_acquire_owned() else { continue };
        let (upstream, tls) = (upstream.clone(), tls.clone());
        tokio::spawn(async move {
            let _permit = permit;
            forward(client, upstream, tls, head_timeout).await;
        });
    }
}

/// Whether `serve` holds the accounts port itself: on a Windows node serving the LAN, which has no
/// accounts service; a Linux node runs the Python one.
pub fn wanted(windows: bool, lan: bool) -> bool {
    windows && lan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-accounts-forward-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn only_the_authentication_routes_are_forwarded() {
        for path in [
            "/oauth/token",
            "/oauth/revoke",
            "/ragon/v1/users/me",
            "/ragon/v1/users",
            "/ragon/v1/users/me/keys",
            "/ragon/v1/bindings/abc",
            "/ragon/v1/nodes",
            "/ragon/v1/setup",
            "/.well-known/openid-configuration",
            "/api/accounts/deviceauth/usercode",
            "/codex/device",
            "/oauth/userinfo?x=1",
            "/backend-api/plugins/featured",
            "/backend-api/ps/plugins/list?limit=10",
            "/backend-api/ps/plugins/alpha/install",
            "/ragon/v1/plugins.git/info/refs?service=git-upload-pack",
        ] {
            assert!(forwarded(path), "{path}");
        }
        for path in ["/", "/v1/chat/completions", "/ragon/v1/info", "/ragon/v1/ca.pem", "/backend-api/x", "/ragon/v1/usersx", "/api/admin/x", "/oauthx", "/ragon/v1/setup/x"] {
            assert!(!forwarded(path), "{path}");
        }
    }

    #[test]
    fn the_primary_url_is_https_with_a_plain_name() {
        assert_eq!(parse_primary_url("https://primary-a.test:8000"), Some(("primary-a.test".into(), 8000)));
        assert_eq!(parse_primary_url("https://Primary-A.test/"), Some(("primary-a.test".into(), 8000)));
        assert_eq!(parse_primary_url("http://primary-a.test:8000"), None, "never plain HTTP");
        assert_eq!(parse_primary_url("https://a b:8000"), None);
        assert_eq!(parse_primary_url("https://evil@host:8000"), None);
        assert_eq!(parse_primary_url("https://host:99999"), None);
    }

    #[test]
    fn the_upstream_needs_a_pinned_primary_its_address_and_its_ca() {
        let home = scratch("upstream");
        let codex = home.join(".ragon");
        let advert = home.join(".config/dreamference");
        std::fs::create_dir_all(&advert).unwrap();
        assert!(upstream(&home, &codex).unwrap_err().contains("missing"));
        std::fs::write(advert.join("node-advertise.json"), r#"{"advertise":true,"web":true}"#).unwrap();
        assert!(upstream(&home, &codex).unwrap_err().contains("no primary"));
        std::fs::write(advert.join("node-advertise.json"), r#"{"advertise":true,"primary":"node-p1"}"#).unwrap();
        assert!(upstream(&home, &codex).unwrap_err().contains("address"));
        std::fs::write(advert.join("node-advertise.json"), r#"{"primary":"node-p1","primary_url":"https://primary.test:8000"}"#).unwrap();
        assert!(upstream(&home, &codex).unwrap_err().contains("not pinned"));
        std::fs::create_dir_all(codex.join("nodes/node-p1")).unwrap();
        std::fs::write(codex.join("nodes/node-p1/ca.pem"), "-----BEGIN CERTIFICATE-----\nx\n-----END CERTIFICATE-----\n").unwrap();
        let up = upstream(&home, &codex).unwrap();
        assert_eq!((up.node_id.as_str(), up.host.as_str(), up.port), ("node-p1", "primary.test", 8000));
        // A pinned id that could climb out of the pin folder is refused.
        std::fs::write(advert.join("node-advertise.json"), r#"{"primary":"../x","primary_url":"https://primary.test:8000"}"#).unwrap();
        assert!(upstream(&home, &codex).is_err());
    }

    /// Tracker #2476: a node that first met its primary at the door holds the cluster's authority as
    /// the pin and the machine's own beside it, which the model port shows.
    #[test]
    fn the_authority_is_the_one_that_the_port_shows() {
        let dir = scratch("by-port");
        let (home, codex) = (dir.join("home"), dir.join("codex"));
        let advert = home.join(".config/dreamference");
        let node = codex.join("nodes/node-p1");
        std::fs::create_dir_all(&advert).unwrap();
        std::fs::create_dir_all(&node).unwrap();
        let pem = |body: &str| format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n");
        for (file, body) in [("ca.pem", "cluster"), ("machine-ca.pem", "machine"), ("door-ca.pem", "door")] {
            std::fs::write(node.join(file), pem(body)).unwrap();
        }
        let at = |url: &str| {
            let text = format!(r#"{{"primary":"node-p1","primary_url":"{url}"}}"#);
            std::fs::write(advert.join("node-advertise.json"), text).unwrap();
            upstream(&home, &codex).unwrap().ca_pem
        };
        assert_eq!(at("https://primary.test:8000"), pem("machine"));
        assert_eq!(at("https://primary.test:443"), pem("door"));
        // Without the machine's own authority the pin counts, as before; and without the pin nothing does.
        std::fs::remove_file(node.join("machine-ca.pem")).unwrap();
        assert_eq!(at("https://primary.test:8000"), pem("cluster"));
        std::fs::write(node.join("machine-ca.pem"), pem("machine")).unwrap();
        std::fs::remove_file(node.join("ca.pem")).unwrap();
        assert!(upstream(&home, &codex).unwrap_err().contains("not pinned"));
    }

    /// What a stand-in machine was sent: set once any connection on either loopback address has sent bytes.
    struct Sent {
        flag: Arc<std::sync::atomic::AtomicBool>,
        tasks: Vec<tokio::task::JoinHandle<()>>,
    }

    impl Sent {
        fn finish(self) -> bool {
            for task in &self.tasks {
                task.abort();
            }
            self.flag.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    /// A stand-in machine for the name `localhost`: one port served on 127.0.0.1 and, where the host has
    /// one, on [::1] too. The forwarder tries the addresses of the name in the system's order (::1 first
    /// on a Mac and on Windows), and a refused first address costs a sign-in part of its time limit
    /// (tracker #1869). Every connection is answered, so a failed handshake on one address does not end
    /// the stand-in before the forwarder tries the other.
    async fn loopback_machine(acceptor: tokio_rustls::TlsAcceptor) -> (u16, Sent) {
        let v4 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = v4.local_addr().unwrap().port();
        let v6 = TcpListener::bind(("::1", port)).await.ok();
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut tasks = Vec::new();
        for listener in std::iter::once(v4).chain(v6) {
            let (acceptor, flag) = (acceptor.clone(), flag.clone());
            tasks.push(tokio::spawn(async move {
                while let Ok((tcp, _)) = listener.accept().await {
                    let Ok(mut tls) = acceptor.accept(tcp).await else { continue };
                    let read = tls.read(&mut [0u8; 4096]).await.unwrap_or(0);
                    if read > 0 {
                        flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    let _ = tls.write_all(json_ok("{}").as_bytes()).await;
                    let _ = tls.shutdown().await;
                }
            }));
        }
        (port, Sent { flag, tasks })
    }

    /// Tracker #1869: the stand-in answers on the IPv6 loopback at the very port of the IPv4 one.
    #[tokio::test]
    async fn the_stand_in_machine_listens_on_both_loopback_addresses() {
        if TcpListener::bind("[::1]:0").await.is_err() {
            return; // a host without an IPv6 loopback has one address to serve
        }
        let dir = scratch("both-loopback");
        let names = vec!["localhost".to_string()];
        crate::node_tls::ensure(&dir, "m", &names).unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(crate::tls::load(&dir).unwrap().unwrap());
        let (port, sent) = loopback_machine(acceptor).await;
        for host in ["127.0.0.1", "[::1]"] {
            let mut tcp = tokio::net::TcpStream::connect(format!("{host}:{port}")).await.unwrap_or_else(|e| panic!("{host}:{port}: {e}"));
            tcp.write_all(b"x").await.unwrap();
        }
        sent.finish();
    }

    /// Tracker #2507: a former primary of the cluster still has a certificate with the cluster's names. A
    /// sign-in goes to the primary that is pinned, and to no other.
    #[tokio::test]
    async fn a_sign_in_never_reaches_a_former_primary() {
        use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};

        let dir = scratch("former");
        let (home, codex) = (dir.join("home"), dir.join("codex"));
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let key = KeyPair::generate().unwrap();
        std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
        std::fs::create_dir_all(codex.join("nodes/node-p1")).unwrap();
        std::fs::write(codex.join("nodes/node-p1/ca.pem"), params.self_signed(&key).unwrap().pem()).unwrap();
        let issuer = Issuer::new(params, key);
        // The status a sign-in gets, and whether the machine that names `node` was sent anything.
        let sign_in = async |node: &str| {
            let tls = dir.join(node);
            let key = KeyPair::generate().unwrap();
            let mut params = CertificateParams::new(vec!["localhost".into(), format!("{node}.node.ragon.internal")]).unwrap();
            params.distinguished_name.push(DnType::OrganizationName, "ragon-primary");
            std::fs::create_dir_all(&tls).unwrap();
            std::fs::write(tls.join("server.pem"), params.signed_by(&key, &issuer).unwrap().pem()).unwrap();
            std::fs::write(tls.join("server.key"), key.serialize_pem()).unwrap();
            let acceptor = tokio_rustls::TlsAcceptor::from(crate::tls::load(&tls).unwrap().unwrap());
            let (port, sent) = loopback_machine(acceptor).await;
            let url = format!("https://localhost:{port}");
            std::fs::write(home.join(".config/dreamference/node-advertise.json"), format!(r#"{{"primary":"node-p1","primary_url":"{url}"}}"#)).unwrap();
            let (listener, upstream, tls) = crate::cli::prepare_accounts_forward(&home, &codex, "127.0.0.1:0").await.unwrap();
            let at = listener.local_addr().unwrap().to_string();
            tokio::spawn(serve(listener, upstream, tls));
            let form = ("application/x-www-form-urlencoded", "grant_type=password");
            let (status, _) = crate::web_login::call(&at, "POST", "/oauth/token", &[], Some(form)).await.unwrap();
            (status, sent.finish())
        };
        assert_eq!(sign_in("node-p1").await, (200, true));
        assert_eq!(sign_in("node-former").await, (503, false));
    }

    #[test]
    fn the_head_goes_on_with_the_primarys_host_and_one_answer() {
        let head = "POST /oauth/token HTTP/1.1\r\nHost: 127.0.0.1:18100\r\nConnection: keep-alive\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 12\r\nX-Forwarded-For: 192.0.2.9\r\nCookie: s=1\r\nAuthorization: Bearer t";
        let (method, path, out) = rewrite_head(head, "primary.test", 8000).unwrap();
        assert_eq!((method.as_str(), path.as_str()), ("POST", "/oauth/token"));
        assert!(out.starts_with("POST /oauth/token HTTP/1.1\r\nHost: primary.test:8000\r\nConnection: close\r\n"), "{out}");
        assert!(out.contains("Authorization: Bearer t\r\n"));
        assert!(!out.contains("127.0.0.1:18100") && !out.contains("keep-alive") && !out.contains("192.0.2.9") && !out.contains("Cookie"));
        assert!(!out.contains("Content-Length"), "the forwarder states the length itself");
        assert!(out.ends_with("Authorization: Bearer t\r\n") && !out.ends_with("\r\n\r\n"));
        assert_eq!(rewrite_head("GET http://x/ HTTP/1.1", "h", 1), None, "absolute form is no route");
        assert_eq!(rewrite_head("GET / SPDY/3", "h", 1), None);
    }

    #[test]
    fn device_code_start_keeps_the_public_host_of_the_secondary() {
        let head = concat!(
            "POST /api/accounts/deviceauth/usercode HTTP/1.1\r\n",
            "hOsT: secondary.example:8000\r\n",
            "X-Ragon-Public-Host: unrelated.example",
        );
        let (_, _, out) = rewrite_head(head, "primary.example", 8000).unwrap();
        assert!(out.contains("\r\nHost: primary.example:8000\r\n"), "{out}");
        assert!(out.contains("\r\nX-Ragon-Public-Host: secondary.example:8000\r\n"), "{out}");
        assert!(!out.contains("unrelated.example"), "{out}");
    }

    #[test]
    fn rewrite_head_requires_paired_line_endings() {
        for ending in ["\r", "\n"] {
            let head = format!("GET / HTTP/1.1\r\n{ending}");
            assert!(rewrite_head(&head, "primary.test", 443).is_none(), "{ending:?}");
        }
    }

    #[test]
    fn the_body_is_framed_as_the_linux_accounts_service_frames_it() {
        let head = |extra: &str| format!("POST /oauth/token HTTP/1.1\r\nHost: x{extra}");
        assert_eq!(body_length(&head("")), Ok(0), "no length: an empty body");
        assert_eq!(body_length(&head("\r\nContent-Length: 12")), Ok(12));
        assert_eq!(body_length(&head("\r\ncontent-length:  65536 ")), Ok(MAX_BODY), "64 KiB is allowed");
        let refused = |extra: &str| body_length(&head(extra)).unwrap_err();
        let chunked = refused("\r\nTransfer-Encoding: chunked");
        assert!(chunked.starts_with("HTTP/1.1 411 ") && chunked.contains(r#""code":"length_required""#) && chunked.contains("Send a Content-Length."), "{chunked}");
        assert!(refused("\r\nContent-Length: 12\r\nTransfer-Encoding: gzip").starts_with("HTTP/1.1 411 "), "no transfer coding at all");
        let big = refused("\r\nContent-Length: 65537");
        assert!(big.starts_with("HTTP/1.1 413 ") && big.contains(r#""code":"body_too_large""#) && big.contains("The body is too large."), "{big}");
        assert!(refused("\r\nContent-Length: -1").starts_with("HTTP/1.1 413 "), "as Python: a negative length is too large");
        let bad = refused("\r\nContent-Length: twelve");
        assert!(bad.starts_with("HTTP/1.1 400 ") && bad.contains("Bad Content-Length."), "{bad}");
        assert!(refused("\r\nContent-Length: 12\r\nContent-Length: 13").starts_with("HTTP/1.1 400 "), "two lengths that differ");
        assert_eq!(body_length(&head("\r\nContent-Length: 12\r\nContent-Length: 12")), Ok(12));
    }

    #[tokio::test]
    async fn exactly_one_body_is_read_and_nothing_after_it() {
        // Part came with the head; the rest follows; a pipelined second request is not taken.
        let (mut writer, mut reader) = tokio::io::duplex(1024);
        writer.write_all(b"=passwordGET /oauth/token HTTP/1.1\r\n\r\n").await.unwrap();
        let body = read_body(&mut reader, b"grant_type".to_vec(), 19).await.unwrap();
        assert_eq!(body, b"grant_type=password");
        // A head that came with more than its body: cut to the stated length.
        assert_eq!(read_body(&mut reader, b"abcdef".to_vec(), 3).await.unwrap(), b"abc");
        // A client that stops short: no body.
        let (writer, mut reader) = tokio::io::duplex(64);
        drop(writer);
        assert_eq!(read_body(&mut reader, b"ab".to_vec(), 5).await, None);
    }

    #[test]
    fn an_unreachable_primary_is_401_on_the_live_check_empty_on_plugin_lists_and_503_elsewhere() {
        assert!(unreachable("/ragon/v1/users/me").starts_with("HTTP/1.1 401 "));
        assert!(unreachable("/oauth/token").starts_with("HTTP/1.1 503 "));
        assert!(unreachable("/oauth/token").contains("authentication server unreachable"));
        assert!(unreachable_for("GET", "/backend-api/ps/plugins/list?limit=5").ends_with(r#"{"plugins":[],"pagination":{"next_page_token":null}}"#));
        assert!(unreachable_for("GET", "/backend-api/ps/plugins/suggested/codex").ends_with(r#"{"enabled":false,"plugins":[]}"#));
        assert!(unreachable_for("GET", "/backend-api/plugins/featured").ends_with("[]"));
        assert!(unreachable_for("POST", "/backend-api/ps/plugins/alpha/install").starts_with("HTTP/1.1 503 "));
    }

    #[test]
    fn only_a_windows_node_serving_the_lan_holds_the_accounts_port() {
        assert!(wanted(true, true));
        assert!(!wanted(true, false) && !wanted(false, true) && !wanted(false, false));
    }

    async fn start_local_forwarder(
        connections: Arc<Semaphore>,
        head_timeout: Duration,
    ) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let upstream = Upstream {
            node_id: "fixture".into(),
            host: "localhost".into(),
            port: 0,
            ca_pem: String::new(),
        };
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
        tokio::spawn(serve_with_limits(
            listener,
            upstream,
            Arc::new(tls),
            connections,
            head_timeout,
        ));
        addr
    }

    #[tokio::test]
    async fn an_idle_connection_closes_at_the_header_deadline() {
        let addr = start_local_forwarder(Arc::new(Semaphore::new(1)), Duration::from_millis(30)).await;
        let mut client = TcpStream::connect(addr).await.unwrap();
        let read = tokio::time::timeout(Duration::from_secs(2), client.read(&mut [0])).await;
        assert_eq!(read.expect("header deadline did not close the socket").unwrap(), 0);
    }

    #[tokio::test]
    async fn a_connection_is_closed_at_capacity_and_the_next_one_can_be_served() {
        let connections = Arc::new(Semaphore::new(1));
        let occupied = connections.clone().try_acquire_owned().unwrap();
        let addr = start_local_forwarder(connections, HEAD_TIMEOUT).await;
        let mut rejected = TcpStream::connect(addr).await.unwrap();
        let read = tokio::time::timeout(Duration::from_secs(2), rejected.read(&mut [0])).await;
        assert_eq!(read.expect("no capacity but the socket stayed open").unwrap(), 0);

        drop(occupied);
        let mut client = TcpStream::connect(addr).await.unwrap();
        client.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n").await.unwrap();
        let mut response = String::new();
        tokio::time::timeout(Duration::from_secs(2), client.read_to_string(&mut response))
            .await
            .expect("a connection within capacity did not get a response")
            .unwrap();
        assert!(response.starts_with("HTTP/1.1 404 "), "{response}");
    }

    /// One listener of the stand-in primary: each connection is counted in `reached` and answered
    /// once, by whether its head names the primary (`Host: localhost:<port>`).
    async fn primary_answer(listener: TcpListener, acceptor: tokio_rustls::TlsAcceptor, reached: Arc<std::sync::atomic::AtomicUsize>, port: u16) {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            reached.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else { return };
                let mut seen = Vec::new();
                let mut chunk = [0u8; 1024];
                while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = tls.read(&mut chunk).await.unwrap();
                    if n == 0 { return; }
                    seen.extend_from_slice(&chunk[..n]);
                }
                let text = String::from_utf8_lossy(&seen).to_string();
                let body = if text.contains(&format!("Host: localhost:{port}")) { r#"{"access_token":"jwt"}"# } else { r#"{"wrong":"host"}"# };
                let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                tls.write_all(reply.as_bytes()).await.unwrap();
                let _ = tls.shutdown().await;
            });
        }
    }

    /// End to end on loopback: a stand-in primary with a node CA of its own answers over TLS; the
    /// forwarder passes the sign-in through and refuses a primary signed by another CA.
    #[tokio::test]
    async fn a_sign_in_reaches_the_primary_through_its_pinned_ca_only() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let dir = scratch("e2e");
        let names = vec!["localhost".to_string()];
        crate::node_tls::ensure(&dir.join("primary"), "primary", &names).unwrap();
        crate::node_tls::ensure(&dir.join("other"), "other", &names).unwrap();
        let server_config = crate::tls::load(&dir.join("primary")).unwrap().unwrap();
        let primary = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let primary_port = primary.local_addr().unwrap().port();
        // The forwarder asks for its primary by name, `localhost`, and tries the addresses the system
        // gives for it in their order: ::1 first on a Mac and on Windows, 127.0.0.1 first on most
        // Linux systems. Its one port is served on both loopback addresses, so whichever is tried first
        // is the primary's own, and no sign-in spends part of the 5 s it has to reach the primary
        // (`CONNECT_TIMEOUT`) on a refused address first. A host without an IPv6 loopback has no
        // second listener to make, and the primary is the first one alone, as before.
        let other_family = TcpListener::bind(("::1", primary_port)).await.ok();
        let acceptor = tokio_rustls::TlsAcceptor::from(server_config);
        let reached = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        tokio::spawn(primary_answer(primary, acceptor.clone(), reached.clone(), primary_port));
        if let Some(other_family) = other_family {
            tokio::spawn(primary_answer(other_family, acceptor, reached.clone(), primary_port));
        }
        let start = |ca: &str| {
            let upstream = Upstream { node_id: "p".into(), host: "localhost".into(), port: primary_port, ca_pem: ca.to_string() };
            async move {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = listener.local_addr().unwrap().to_string();
                let tls = tls_config(&upstream).unwrap();
                tokio::spawn(serve(listener, upstream, tls));
                addr
            }
        };
        let pinned = start(&crate::node_tls::ca_pem(&dir.join("primary")).unwrap()).await;
        let (status, body) = crate::web_login::call(&pinned, "POST", "/oauth/token", &[], Some(("application/x-www-form-urlencoded", "grant_type=password"))).await.unwrap();
        assert_eq!((status, body["access_token"].as_str()), (200, Some("jwt")), "{body}");
        assert_eq!(reached.load(std::sync::atomic::Ordering::SeqCst), 1);
        // Framing the Linux service refuses is refused here, and never reaches the primary.
        let raw = |request: String| {
            let pinned = pinned.clone();
            async move {
                let mut stream = TcpStream::connect(&pinned).await.unwrap();
                stream.write_all(request.as_bytes()).await.unwrap();
                let mut reply = String::new();
                let _ = stream.read_to_string(&mut reply).await;
                reply
            }
        };
        let chunked = raw("POST /oauth/token HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n".into()).await;
        assert!(chunked.starts_with("HTTP/1.1 411 "), "{chunked}");
        let big = raw(format!("POST /oauth/token HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n", MAX_BODY + 1)).await;
        assert!(big.starts_with("HTTP/1.1 413 "), "{big}");
        assert_eq!(reached.load(std::sync::atomic::Ordering::SeqCst), 1, "neither reached the primary");
        let (status, _) = crate::web_login::call(&pinned, "GET", "/v1/models", &[], None).await.unwrap();
        assert_eq!(status, 404, "not an authentication route");
        let wrong = start(&crate::node_tls::ca_pem(&dir.join("other")).unwrap()).await;
        let (status, body) = crate::web_login::call(&wrong, "GET", "/ragon/v1/users/me", &[("Authorization", "Bearer x")], None).await.unwrap();
        assert_eq!(status, 401, "another CA's primary is never trusted: {body}");
    }
}

#[cfg(test)]
mod radix_plus_tests {
    use super::*;

    #[test]
    fn a_signed_length_or_port_is_refused() {
        assert_eq!(body_length("POST / HTTP/1.1\r\nContent-Length: 12").unwrap(), 12);
        assert!(body_length("POST / HTTP/1.1\r\nContent-Length: +12").is_err());
        assert!(body_length("POST / HTTP/1.1\r\nContent-Length: \u{661}2").is_err());
        assert!(parse_primary_url("https://example.org:8443").is_some());
        assert!(parse_primary_url("https://example.org:+8443").is_none());
        assert!(parse_primary_url("https://example.org:\u{668}443").is_none());
    }
}
