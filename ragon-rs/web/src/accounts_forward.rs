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
//! keeps for that id (`<codex home>/nodes/<id>/ca.pem`). Without all three nothing is forwarded:
//! the sign-in page then says the accounts service cannot be reached, and pairing and the
//! one-time link still sign a browser in.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::net::TcpStream;

pub use crate::web_login::ACCOUNTS_ADDR;

/// The largest request head taken; the accounts service's own body limit is 64 KiB.
const MAX_HEAD: usize = 16 * 1024;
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
pub const FORWARDED_EXACT: &[&str] = &["/codex/device", "/.well-known/openid-configuration", "/ragon/v1/users", "/ragon/v1/nodes", "/ragon/v1/setup"];
pub const FORWARDED_PREFIXES: &[&str] = &["/oauth", "/api/accounts/deviceauth", "/ragon/v1/users", "/ragon/v1/bindings", "/ragon/v1/nodes"];
/// The request headers passed on (`FORWARD_HEADERS`), plus the body's framing.
pub const FORWARD_HEADERS: &[&str] =
    &["authorization", "api-key", "content-type", "accept", "chatgpt-account-id", "openai-organization", "content-length", "transfer-encoding"];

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
        Some((host, port)) => (host, port.parse::<u16>().ok()?),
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
    let ca_pem = std::fs::read_to_string(&pin)
        .ok()
        .filter(|text| text.contains("BEGIN CERTIFICATE"))
        .ok_or_else(|| format!("the primary's CA is not pinned ({})", pin.display()))?;
    Ok(Upstream { node_id, host, port, ca_pem })
}

/// A client TLS configuration that trusts the pinned CA alone.
pub fn tls_config(ca_pem: &str) -> Result<Arc<rustls::ClientConfig>, String> {
    use rustls::pki_types::CertificateDer;
    use rustls::pki_types::pem::PemObject;
    let mut roots = rustls::RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(ca_pem.as_bytes()) {
        roots.add(certificate.map_err(|err| format!("pinned CA: {err}"))?).map_err(|err| format!("pinned CA: {err}"))?;
    }
    if roots.is_empty() {
        return Err("pinned CA: no certificate".into());
    }
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|err| err.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// The request line's method and path, and the head rewritten for the primary: its own `Host`,
/// `Connection: close`, and of the client's headers only [`FORWARD_HEADERS`]. None for a head that
/// is not HTTP/1.x in origin form.
pub fn rewrite_head(head: &str, host: &str, port: u16) -> Option<(String, String, String)> {
    let mut lines = head.split("\r\n");
    let request = lines.next()?;
    let mut parts = request.split(' ');
    let (method, path, version) = (parts.next()?, parts.next()?, parts.next()?);
    if !version.starts_with("HTTP/1.") || parts.next().is_some() || !path.starts_with('/') {
        return None;
    }
    let authority = if port == 443 { host.to_string() } else { format!("{host}:{port}") };
    let mut out = format!("{method} {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n");
    for line in lines.filter(|line| !line.is_empty()) {
        let name = line.split(':').next().unwrap_or("").trim().to_ascii_lowercase();
        if FORWARD_HEADERS.contains(&name.as_str()) {
            out.push_str(line);
            out.push_str("\r\n");
        }
    }
    out.push_str("\r\n");
    Some((method.to_string(), path.to_string(), out))
}

fn answer(status: u16, reason: &str, message: &str) -> String {
    let body = serde_json::json!({ "error": message }).to_string();
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// What an unreachable primary answers (AUTH §10): the live check 401, any other route 503.
pub fn unreachable(path: &str) -> String {
    if path.starts_with("/ragon/v1/users/me") {
        answer(401, "Unauthorized", "authentication server unreachable")
    } else {
        answer(503, "Service Unavailable", "authentication server unreachable")
    }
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
async fn forward(mut client: TcpStream, upstream: Arc<Upstream>, tls: Arc<rustls::ClientConfig>) {
    let Some((head, early)) = read_head(&mut client).await else { return };
    let Some((_, path, head)) = rewrite_head(&head, &upstream.host, upstream.port) else {
        let _ = client.write_all(answer(400, "Bad Request", "bad request").as_bytes()).await;
        return;
    };
    if !forwarded(&path) {
        let _ = client.write_all(answer(404, "Not Found", "not an authentication route").as_bytes()).await;
        return;
    }
    let connected = tokio::time::timeout(CONNECT_TIMEOUT, async {
        let tcp = TcpStream::connect((upstream.host.as_str(), upstream.port)).await.map_err(|err| err.to_string())?;
        let name = rustls::pki_types::ServerName::try_from(upstream.host.clone()).map_err(|err| err.to_string())?;
        tokio_rustls::TlsConnector::from(tls).connect(name, tcp).await.map_err(|err| err.to_string())
    })
    .await;
    let mut primary = match connected {
        Ok(Ok(stream)) => stream,
        Ok(Err(_)) | Err(_) => {
            let _ = client.write_all(unreachable(&path).as_bytes()).await;
            return;
        }
    };
    let exchange = async {
        primary.write_all(head.as_bytes()).await?;
        primary.write_all(&early).await?;
        let (mut from_client, mut to_client) = client.split();
        let (mut from_primary, mut to_primary) = tokio::io::split(primary);
        // The request's body (any framing) goes on as it comes; the answer comes back until the
        // primary closes, which `Connection: close` makes it do after one answer.
        let upload = async {
            let _ = tokio::io::copy(&mut from_client, &mut to_primary).await;
            let _ = to_primary.flush().await;
        };
        let download = tokio::io::copy(&mut from_primary, &mut to_client);
        tokio::select! {
            result = download => { result?; }
            _ = async { upload.await; std::future::pending::<()>().await } => {}
        }
        to_client.shutdown().await
    };
    let _ = tokio::time::timeout(EXCHANGE_TIMEOUT, exchange).await;
}

/// Serves the forwarder on `listener` until the process ends.
pub async fn serve(listener: TcpListener, upstream: Upstream) -> Result<(), String> {
    let tls = tls_config(&upstream.ca_pem)?;
    let upstream = Arc::new(upstream);
    loop {
        let Ok((client, peer)) = listener.accept().await else { continue };
        if !peer.ip().is_loopback() {
            continue;
        }
        tokio::spawn(forward(client, upstream.clone(), tls.clone()));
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
        ] {
            assert!(forwarded(path), "{path}");
        }
        for path in ["/", "/v1/chat/completions", "/ragon/v1/info", "/ragon/v1/ca.pem", "/backend-api/x", "/ragon/v1/usersx", "/api/admin/x", "/oauthx", "/ragon/v1/setup/x"] {
            assert!(!forwarded(path), "{path}");
        }
    }

    #[test]
    fn the_primary_url_is_https_with_a_plain_name() {
        assert_eq!(parse_primary_url("https://spark-a.local:8000"), Some(("spark-a.local".into(), 8000)));
        assert_eq!(parse_primary_url("https://Spark-A.local/"), Some(("spark-a.local".into(), 8000)));
        assert_eq!(parse_primary_url("http://spark-a.local:8000"), None, "never plain HTTP");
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
        std::fs::write(advert.join("node-advertise.json"), r#"{"primary":"node-p1","primary_url":"https://spark.local:8000"}"#).unwrap();
        assert!(upstream(&home, &codex).unwrap_err().contains("not pinned"));
        std::fs::create_dir_all(codex.join("nodes/node-p1")).unwrap();
        std::fs::write(codex.join("nodes/node-p1/ca.pem"), "-----BEGIN CERTIFICATE-----\nx\n-----END CERTIFICATE-----\n").unwrap();
        let up = upstream(&home, &codex).unwrap();
        assert_eq!((up.node_id.as_str(), up.host.as_str(), up.port), ("node-p1", "spark.local", 8000));
        // A pinned id that could climb out of the pin folder is refused.
        std::fs::write(advert.join("node-advertise.json"), r#"{"primary":"../x","primary_url":"https://spark.local:8000"}"#).unwrap();
        assert!(upstream(&home, &codex).is_err());
    }

    #[test]
    fn the_head_goes_on_with_the_primarys_host_and_one_answer() {
        let head = "POST /oauth/token HTTP/1.1\r\nHost: 127.0.0.1:18100\r\nConnection: keep-alive\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 12\r\nX-Forwarded-For: 10.0.0.9\r\nCookie: s=1\r\nAuthorization: Bearer t";
        let (method, path, out) = rewrite_head(head, "spark.local", 8000).unwrap();
        assert_eq!((method.as_str(), path.as_str()), ("POST", "/oauth/token"));
        assert!(out.starts_with("POST /oauth/token HTTP/1.1\r\nHost: spark.local:8000\r\nConnection: close\r\n"), "{out}");
        assert!(out.contains("Content-Length: 12\r\n") && out.contains("Authorization: Bearer t\r\n"));
        assert!(!out.contains("127.0.0.1:18100") && !out.contains("keep-alive") && !out.contains("10.0.0.9") && !out.contains("Cookie"));
        assert!(out.ends_with("\r\n\r\n"));
        assert_eq!(rewrite_head("GET http://x/ HTTP/1.1", "h", 1), None, "absolute form is no route");
        assert_eq!(rewrite_head("GET / SPDY/3", "h", 1), None);
    }

    #[test]
    fn an_unreachable_primary_is_401_on_the_live_check_and_503_elsewhere() {
        assert!(unreachable("/ragon/v1/users/me").starts_with("HTTP/1.1 401 "));
        assert!(unreachable("/oauth/token").starts_with("HTTP/1.1 503 "));
        assert!(unreachable("/oauth/token").contains("authentication server unreachable"));
    }

    #[test]
    fn only_a_windows_node_serving_the_lan_holds_the_accounts_port() {
        assert!(wanted(true, true));
        assert!(!wanted(true, false) && !wanted(false, true) && !wanted(false, false));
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
        tokio::spawn(async move {
            let acceptor = tokio_rustls::TlsAcceptor::from(server_config);
            loop {
                let (tcp, _) = primary.accept().await.unwrap();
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
                    let body = if text.contains(&format!("Host: localhost:{primary_port}")) { r#"{"access_token":"jwt"}"# } else { r#"{"wrong":"host"}"# };
                    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    tls.write_all(reply.as_bytes()).await.unwrap();
                    let _ = tls.shutdown().await;
                });
            }
        });
        let start = |ca: &str| {
            let upstream = Upstream { node_id: "p".into(), host: "localhost".into(), port: primary_port, ca_pem: ca.to_string() };
            async move {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = listener.local_addr().unwrap().to_string();
                tokio::spawn(serve(listener, upstream));
                addr
            }
        };
        let pinned = start(&crate::node_tls::ca_pem(&dir.join("primary")).unwrap()).await;
        let (status, body) = crate::web_login::call(&pinned, "POST", "/oauth/token", &[], Some(("application/x-www-form-urlencoded", "grant_type=password"))).await.unwrap();
        assert_eq!((status, body["access_token"].as_str()), (200, Some("jwt")), "{body}");
        let (status, _) = crate::web_login::call(&pinned, "GET", "/v1/models", &[], None).await.unwrap();
        assert_eq!(status, 404, "not an authentication route");
        let wrong = start(&crate::node_tls::ca_pem(&dir.join("other")).unwrap()).await;
        let (status, body) = crate::web_login::call(&wrong, "GET", "/ragon/v1/users/me", &[("Authorization", "Bearer x")], None).await.unwrap();
        assert_eq!(status, 401, "another CA's primary is never trusted: {body}");
    }
}
