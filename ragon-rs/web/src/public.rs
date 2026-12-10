//! The public listener of `ragon web` (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §3, row PW2).
//!
//! The relay box forwards TCP; TLS ends here (PW-8). The listener binds loopback only (PW-9), takes
//! a connection only from the tunnel's loopback source and requires the PROXY protocol v2 header
//! haproxy prepends, before the TLS handshake (PW-10). Every request then passes `guard`: `Host`
//! equal to the public name (PW-14), `Origin` equal to it on state-changing requests and upgrades
//! (PW-32), and the content-security headers on every answer (PW-33, PW-13). Everything fails
//! closed: an unparseable header, a source that is not the route, a wrong version, a missing
//! `Host` all end the connection or answer 403. Sign-in, sessions and the policy are later rows;
//! until a router is wired, `deny_router` answers 401 on every path (PW-34).

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Request};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::serve::{IncomingStream, Listener};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

/// The PROXY protocol v2 signature.
const SIGNATURE: [u8; 12] = *b"\r\n\r\n\0\r\nQUIT\n";
/// The longest header body taken (addresses plus TLVs); a longer one is refused.
const MAX_PROXY_BODY: usize = 512;
const PROXY_TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
/// Connections in setup (header, handshake) at once; further ones are closed at once.
const MAX_SETUP: usize = 256;
const BACKLOG: usize = 64;
/// The PROXY v2 TLV type that carries the route secret (the custom range 0xE0..=0xEF).
pub const ROUTE_TLV: u8 = 0xE0;
/// The shortest route secret taken (the box's setup writes 64 hex characters).
pub const MIN_ROUTE_SECRET: usize = 16;
/// HSTS: one year, never `includeSubDomains` (PW-13).
const HSTS: &str = "max-age=31536000";
const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; \
                   frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src 'none'";

/// What the public listener serves: the one name and whether HSTS is sent (once a certificate has
/// been issued, PW-13).
#[derive(Clone, Debug)]
pub struct PublicConfig {
    name: String,
    hsts: bool,
    refusals: RefusalLog,
}

/// Why a request was answered 403.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefusalReason {
    Host,
    Origin,
}

/// Where the refusal line goes (PW-32: a log line on every 403). It carries the reason and the
/// client address from the PROXY header, never a header value or a path (those are the client's).
#[derive(Clone)]
pub struct RefusalLog(Arc<dyn Fn(RefusalReason, Option<SocketAddr>) + Send + Sync>);

impl std::fmt::Debug for RefusalLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RefusalLog")
    }
}

impl RefusalLog {
    pub fn new(sink: impl Fn(RefusalReason, Option<SocketAddr>) + Send + Sync + 'static) -> Self {
        Self(Arc::new(sink))
    }

    /// The default: one line on stderr (the user unit's journal).
    fn stderr() -> Self {
        Self::new(|reason, client| {
            let client = client.map_or_else(|| "unknown".to_string(), |addr| addr.ip().to_string());
            eprintln!("public: refused 403 ({reason:?}) from {client}");
        })
    }
}

impl PublicConfig {
    /// `name` is the public host name (lowercase letters, digits, dots and hyphens); None otherwise.
    pub fn new(name: &str, hsts: bool) -> Option<Self> {
        let name = name.trim().to_ascii_lowercase();
        let label_ok = |l: &str| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        let valid = !name.is_empty() && name.len() <= 253 && name.split('.').all(label_ok) && name.parse::<IpAddr>().is_err();
        valid.then(|| Self { name, hsts, refusals: RefusalLog::stderr() })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The same configuration with refusals going to `log`.
    pub fn with_refusal_log(mut self, log: RefusalLog) -> Self {
        self.refusals = log;
        self
    }
}

/// A client address the PROXY header gave, put in the request's extensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientAddr(pub SocketAddr);

/// Why a PROXY header was refused.
#[derive(Debug, PartialEq, Eq)]
pub enum ProxyError {
    /// Not a version 2 header, or not a PROXY command over TCP.
    NotProxy,
    /// The declared length does not fit the family, or exceeds the limit.
    Length,
    /// The client address is unusable (unspecified).
    Address,
}

/// The first 16 bytes of a header: its body length when it is a PROXY command over TCP/IPv4/IPv6.
pub fn proxy_prefix(prefix: &[u8; 16]) -> Result<usize, ProxyError> {
    if prefix[..12] != SIGNATURE || prefix[12] != 0x21 || !matches!(prefix[13], 0x11 | 0x21) {
        return Err(ProxyError::NotProxy);
    }
    let len = usize::from(u16::from_be_bytes([prefix[14], prefix[15]]));
    let need = if prefix[13] == 0x11 { 12 } else { 36 };
    if len < need || len > MAX_PROXY_BODY {
        return Err(ProxyError::Length);
    }
    Ok(len)
}

/// The client's source address from a header body (after `proxy_prefix` accepted its prefix).
pub fn proxy_client(family: u8, body: &[u8]) -> Result<SocketAddr, ProxyError> {
    let addr = match family {
        0x11 if body.len() >= 12 => {
            let ip = Ipv4Addr::new(body[0], body[1], body[2], body[3]);
            SocketAddr::new(ip.into(), u16::from_be_bytes([body[8], body[9]]))
        }
        0x21 if body.len() >= 36 => {
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&body[..16]);
            SocketAddr::new(Ipv6Addr::from(octets).into(), u16::from_be_bytes([body[32], body[33]]))
        }
        _ => return Err(ProxyError::Length),
    };
    if addr.ip().is_unspecified() {
        return Err(ProxyError::Address);
    }
    Ok(addr)
}

/// The value of the route TLV ([`ROUTE_TLV`]) in a header body (after the address block), None
/// when it is absent or the TLV area is malformed (a truncated entry is never skipped over).
pub fn proxy_route_tag(family: u8, body: &[u8]) -> Option<&[u8]> {
    let mut rest = body.get(if family == 0x11 { 12 } else { 36 }..)?;
    while !rest.is_empty() {
        let (head, tail) = rest.split_at_checked(3)?;
        let len = usize::from(u16::from_be_bytes([head[1], head[2]]));
        let (value, tail) = tail.split_at_checked(len)?;
        if head[0] == ROUTE_TLV {
            return Some(value);
        }
        rest = tail;
    }
    None
}

/// Equality of two byte strings without an early exit on the first difference.
fn same_secret(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Whether `secret` may be used as the route secret (PW-10): long enough, printable ASCII without
/// spaces (the box writes it into haproxy's configuration).
pub fn route_secret_ok(secret: &[u8]) -> bool {
    secret.len() >= MIN_ROUTE_SECRET && secret.iter().all(|b| b.is_ascii_graphic())
}

/// Reads exactly one PROXY v2 header from `stream`, never a byte beyond it. The header must carry
/// `secret` in the route TLV: any other process on the node can connect from loopback and write a
/// PROXY header of its own, and only the tunnel's route knows the secret (the box's haproxy adds
/// it). An unusable `secret` (empty or short) refuses every connection: fail closed. Returns the
/// client address.
pub async fn read_proxy_header<S: AsyncRead + Unpin>(stream: &mut S, secret: &[u8]) -> Option<SocketAddr> {
    if !route_secret_ok(secret) {
        return None;
    }
    let work = async {
        let mut prefix = [0u8; 16];
        stream.read_exact(&mut prefix).await.ok()?;
        let len = proxy_prefix(&prefix).ok()?;
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).await.ok()?;
        if !proxy_route_tag(prefix[13], &body).is_some_and(|tag| same_secret(tag, secret)) {
            return None;
        }
        proxy_client(prefix[13], &body).ok()
    };
    tokio::time::timeout(PROXY_TIMEOUT, work).await.ok().flatten()
}

/// Binds `addr` only if it is a loopback address (PW-9); a wildcard or LAN address is an error.
pub fn bind_loopback(addr: SocketAddr) -> io::Result<TcpListener> {
    if !addr.ip().is_loopback() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the public listener binds loopback only"));
    }
    let listener = std::net::TcpListener::bind(addr)?;
    listener.set_nonblocking(true)?;
    TcpListener::from_std(listener)
}

/// TLS 1.2 and 1.3 only (PW-13), HTTP/1.1, from a PEM chain and key.
pub fn tls_config(chain: Vec<CertificateDer<'static>>, key: PrivateKeyDer<'static>) -> io::Result<Arc<rustls::ServerConfig>> {
    let invalid = |err: rustls::Error| io::Error::new(io::ErrorKind::InvalidData, err.to_string());
    let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(invalid)?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(invalid)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// Whether `ip` is the route's source: the tunnel connects from loopback (an IPv4-mapped IPv6
/// loopback counts as loopback).
pub fn is_route_source(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()),
    }
}

/// Hands the server a connection only after the route check, the PROXY header and the TLS
/// handshake, in that order; a connection failing any step is closed unanswered.
pub struct PublicListener {
    ready: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
    local: SocketAddr,
    accepting: tokio::task::JoinHandle<()>,
}

impl PublicListener {
    /// `listener` must be a loopback one (`bind_loopback`); refused otherwise. Every PROXY header
    /// must carry `route_secret` (see `read_proxy_header`); a secret that is not usable
    /// (`route_secret_ok`) is refused here, so a listener without one cannot be built.
    pub fn new(listener: TcpListener, config: Arc<rustls::ServerConfig>, route_secret: Vec<u8>) -> io::Result<Self> {
        Self::with_sources(listener, config, route_secret, Arc::new(is_route_source))
    }

    /// As `new`, with the set of source addresses the route may connect from.
    pub fn with_sources(
        listener: TcpListener,
        config: Arc<rustls::ServerConfig>,
        route_secret: Vec<u8>,
        source_ok: Arc<dyn Fn(IpAddr) -> bool + Send + Sync>,
    ) -> io::Result<Self> {
        if !route_secret_ok(&route_secret) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "the public listener needs a route secret"));
        }
        let route_secret: Arc<[u8]> = Arc::from(route_secret);
        let local = listener.local_addr()?;
        if !local.ip().is_loopback() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "the public listener binds loopback only"));
        }
        let acceptor = TlsAcceptor::from(config);
        let (sorted, ready) = mpsc::channel(BACKLOG);
        let setup = Arc::new(Semaphore::new(MAX_SETUP));
        let accepting = tokio::spawn(async move {
            loop {
                let (mut stream, peer) = match listener.accept().await {
                    Ok(accepted) => accepted,
                    Err(_) => {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        continue;
                    }
                };
                if sorted.is_closed() {
                    return;
                }
                if !source_ok(peer.ip()) {
                    continue;
                }
                let Ok(permit) = setup.clone().try_acquire_owned() else {
                    continue;
                };
                let (sorted, acceptor, route_secret) = (sorted.clone(), acceptor.clone(), route_secret.clone());
                tokio::spawn(async move {
                    let Some(client) = read_proxy_header(&mut stream, &route_secret).await else {
                        return;
                    };
                    let Ok(Ok(tls)) = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await else {
                        return;
                    };
                    drop(permit);
                    let _ = sorted.send((tls, client)).await;
                });
            }
        });
        Ok(Self { ready, local, accepting })
    }
}

impl Drop for PublicListener {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

impl Listener for PublicListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.ready.recv().await {
            Some(connection) => connection,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.local)
    }
}

impl axum::extract::connect_info::Connected<IncomingStream<'_, PublicListener>> for ClientAddr {
    fn connect_info(stream: IncomingStream<'_, PublicListener>) -> Self {
        ClientAddr(*stream.remote_addr())
    }
}

/// Where the public certificate and key live, under the home directory (PW-23).
pub const PUBLIC_DIR: &str = ".config/dreamference/web-public";
/// The certificate chain and the private key (mode 0600) in `PUBLIC_DIR`.
pub const CHAIN_FILE: &str = "fullchain.pem";
pub const KEY_FILE: &str = "privkey.pem";
/// Where the route secret lives, under the home directory. The single source of truth is the
/// writer, `RemotePublicRoute.route_secret_path` (`remote/public/route-secret` under the
/// remote-access folder); `tests/test_remote_public_route.py` pins that this equals it.
pub const ROUTE_SECRET_PATH: &str = ".config/dreamference/remote/public/route-secret";
/// The writer's form of the secret: this many lowercase hexadecimal characters.
pub const ROUTE_SECRET_HEX: usize = 64;
/// The public listener's loopback port when `--public-port` is not given (3100 is the LAN/loopback UI).
/// It is the node end of the tunnel's TLS forward, `NODE_PUBLIC_PORT` in
/// `dreamference/remote/remote_public_route.py`; `tests/test_remote_public_route.py` pins that they agree.
pub const DEFAULT_PUBLIC_PORT: u16 = 3443;

/// `ragon web start|serve --public <name> [--public-port N]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicOptions {
    pub name: String,
    pub port: u16,
}

impl PublicOptions {
    /// The words the unit or agent passes on: `--public` and, when not the default, `--public-port`.
    pub fn words(&self) -> Vec<String> {
        let mut words = vec!["--public".to_string(), self.name.clone()];
        if self.port != DEFAULT_PUBLIC_PORT {
            words.extend(["--public-port".to_string(), self.port.to_string()]);
        }
        words
    }
}

/// The public options from a command line: None without `--public`; an error for a bad name, a
/// bad or zero port, a port equal to the UI's (`ui_port`), or `--public-port` without `--public`.
pub fn parse_public_options(args: &[String], ui_port: u16) -> Result<Option<PublicOptions>, String> {
    let value = |flag: &str| {
        let index = args.iter().position(|arg| arg == flag)?;
        Some(args.get(index + 1).map_or("", String::as_str))
    };
    let Some(name) = value("--public") else {
        return match value("--public-port") {
            Some(_) => Err("--public-port needs --public <name>".to_string()),
            None => Ok(None),
        };
    };
    let name = PublicConfig::new(name, false)
        .ok_or_else(|| "--public takes the public host name (letters, digits, dots and hyphens; not an address)".to_string())?
        .name;
    let port = match value("--public-port").map(str::parse::<u16>) {
        None => DEFAULT_PUBLIC_PORT,
        Some(Ok(port)) if port != 0 => port,
        Some(_) => return Err("--public-port takes a port number".to_string()),
    };
    if port == ui_port {
        return Err("--public-port must differ from --port".to_string());
    }
    Ok(Some(PublicOptions { name, port }))
}

/// A regular file that is not a symlink; with `private`, one only its owner can access (unix).
fn plain_file(path: &std::path::Path, private: bool) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path).map_err(|err| format!("{}: {err}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o7777 != 0o600 {
            return Err(format!("{} must have mode exactly 0600", path.display()));
        }
    }
    #[cfg(not(unix))]
    let _ = private;
    Ok(())
}

/// What `ragon web serve --public` serves with, from `dir`.
pub struct PublicTls {
    pub config: Arc<rustls::ServerConfig>,
    /// HSTS goes out once a certificate has been issued (PW-13): true whenever one was loaded.
    pub hsts: bool,
}

/// Loads the public certificate and key. Refuses (fails closed) a symlink, a key readable by
/// others, a missing or malformed file, and a key that does not match. An expired certificate
/// loads and serves (PW-24).
pub fn load_public_tls(dir: &std::path::Path) -> Result<PublicTls, String> {
    let (chain_path, key_path) = (dir.join(CHAIN_FILE), dir.join(KEY_FILE));
    plain_file(&chain_path, false)?;
    plain_file(&key_path, true)?;
    let chain = CertificateDer::pem_file_iter(&chain_path)
        .map_err(|err| err.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| err.to_string())?;
    if chain.is_empty() {
        return Err(format!("{} holds no certificate", chain_path.display()));
    }
    let key = PrivateKeyDer::from_pem_file(&key_path).map_err(|err| err.to_string())?;
    let config = tls_config(chain, key).map_err(|err| format!("the public certificate and key do not match: {err}"))?;
    Ok(PublicTls { config, hsts: true })
}

/// Reads the route secret from `home` (`ROUTE_SECRET_PATH`). The secret is mandatory: a missing,
/// symlinked, group- or world-accessible file, or content that is not exactly what the writer
/// makes (`ROUTE_SECRET_HEX` lowercase hex characters, one trailing newline allowed) is an error,
/// so the public listener never starts without one.
pub fn read_route_secret(home: &std::path::Path) -> Result<Vec<u8>, String> {
    let path = home.join(ROUTE_SECRET_PATH);
    plain_file(&path, true).map_err(|err| format!("the route secret: {err}"))?;
    let text = std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))?;
    let secret = text.strip_suffix(b"\n").unwrap_or(&text);
    if secret.len() != ROUTE_SECRET_HEX || !secret.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(format!("{} is not a route secret ({ROUTE_SECRET_HEX} lowercase hex characters)", path.display()));
    }
    Ok(secret.to_vec())
}

/// Binds the public listener on loopback `port` and serves the deny router behind the public
/// checks (sign-in is a later row) until `shutdown` resolves. `route_secret` is mandatory.
pub async fn serve_public_deny(
    options: &PublicOptions,
    tls: PublicTls,
    route_secret: Vec<u8>,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let tcp = bind_loopback(SocketAddr::from((Ipv4Addr::LOCALHOST, options.port)))?;
    let listener = PublicListener::new(tcp, tls.config, route_secret)?;
    let config = PublicConfig::new(&options.name, tls.hsts).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "bad public name"))?;
    serve_public(listener, public_router(config, deny_router()), shutdown).await
}

/// Every path answers 401 with no body (PW-34): the router until sign-in is wired.
pub fn deny_router() -> Router {
    Router::new().fallback(|| async { StatusCode::UNAUTHORIZED })
}

/// `inner` behind the public checks and headers.
pub fn public_router(config: PublicConfig, inner: Router) -> Router {
    let config = Arc::new(config);
    inner.layer(axum::middleware::from_fn(move |request: Request, next: Next| {
        let config = config.clone();
        async move { guard(config, request, next).await }
    }))
}

fn refuse(config: &PublicConfig, request: &Request, reason: RefusalReason) -> Response {
    let client = request.extensions().get::<ConnectInfo<ClientAddr>>().map(|ConnectInfo(ClientAddr(addr))| *addr);
    (config.refusals.0)(reason, client);
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::FORBIDDEN;
    response.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("close"));
    response
}

/// The single value of header `name`, None if absent, repeated or not text.
fn single<'a>(headers: &'a HeaderMap, name: HeaderName) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?;
    if values.next().is_some() {
        return None;
    }
    first.to_str().ok()
}

/// Whether the request's `Host` is exactly the public name (case-insensitive, an explicit `:443`
/// allowed, nothing else).
pub fn host_ok(config: &PublicConfig, headers: &HeaderMap) -> bool {
    let Some(host) = single(headers, header::HOST) else { return false };
    let host = host.to_ascii_lowercase();
    host == config.name || host.strip_suffix(":443") == Some(config.name.as_str())
}

/// Whether the request needs an `Origin` check: anything but GET and HEAD, and any upgrade.
pub fn needs_origin(method: &Method, headers: &HeaderMap) -> bool {
    !matches!(*method, Method::GET | Method::HEAD) || headers.contains_key(header::UPGRADE)
}

/// Whether `Origin` is exactly `https://<name>`.
pub fn origin_ok(config: &PublicConfig, headers: &HeaderMap) -> bool {
    single(headers, header::ORIGIN).is_some_and(|origin| origin.eq_ignore_ascii_case(&format!("https://{}", config.name)))
}

/// Headers a client could use to name its own address or route; `x-forwarded-*` and `x-original-*` are dropped by prefix.
const FORWARDING: [&str; 15] = [
    "forwarded",
    "x-real-ip",
    "x-client-ip",
    "true-client-ip",
    "cf-connecting-ip",
    "fastly-client-ip",
    "x-cluster-client-ip",
    "x-http-method-override",
    "x-method-override",
    "x-rewrite-url",
    "via",
    "x-originating-ip",
    "x-remote-addr",
    "x-remote-ip",
    "x-envoy-external-address",
];

fn is_forwarding(name: &str) -> bool {
    FORWARDING.contains(&name) || name.starts_with("x-forwarded-") || name.starts_with("x-original-")
}

async fn guard(config: Arc<PublicConfig>, mut request: Request, next: Next) -> Response {
    let mut response = if !host_ok(&config, request.headers()) {
        refuse(&config, &request, RefusalReason::Host)
    } else if needs_origin(request.method(), request.headers()) && !origin_ok(&config, request.headers()) {
        refuse(&config, &request, RefusalReason::Origin)
    } else {
        // The client's own forwarding headers are never believed: the address is the PROXY header's.
        let doomed: Vec<_> = request.headers().keys().filter(|k| is_forwarding(k.as_str())).cloned().collect();
        for name in doomed {
            request.headers_mut().remove(name);
        }
        next.run(request).await
    };
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    // No-store on every answer: a cacheable one is a later row's decision, never the default.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if config.hsts {
        headers.insert(header::STRICT_TRANSPORT_SECURITY, HeaderValue::from_static(HSTS));
    }
    response
}

/// The time and count limits of the public listener (slowloris, PW-46: the counts of
/// unauthenticated connections are `public_limits`, these bound the time and the total).
#[derive(Clone, Copy, Debug)]
pub struct ServeLimits {
    /// From the start of a request's head to its end; also bounds a connection idle between requests.
    pub header_read: Duration,
    /// A connection that neither delivers a byte nor takes one for this long is closed.
    pub idle: Duration,
    /// A request whose handler (reading its body included) takes longer is answered 408.
    pub request: Duration,
    /// Connections open at once; a further one is closed at once, unanswered.
    pub max_connections: usize,
    /// After the shutdown signal, how long open connections may finish.
    pub grace: Duration,
}

impl Default for ServeLimits {
    fn default() -> Self {
        Self {
            header_read: Duration::from_secs(10),
            idle: Duration::from_secs(120),
            request: Duration::from_secs(300),
            max_connections: 1024,
            grace: Duration::from_secs(5),
        }
    }
}

/// A connection that fails (not closes) when neither a read nor a write makes progress for `idle`:
/// one deadline for both directions, pushed out by progress in either (a response streaming to a
/// client that sends nothing is alive).
struct TimedIo<S> {
    inner: S,
    idle: Duration,
    deadline: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl<S> TimedIo<S> {
    fn new(inner: S, idle: Duration) -> Self {
        Self { inner, idle, deadline: None }
    }

    /// Progress was made: the deadline moves `idle` ahead (its waker stays registered).
    fn progressed(&mut self) {
        if let Some(deadline) = self.deadline.as_mut() {
            deadline.as_mut().reset(tokio::time::Instant::now() + self.idle);
        }
    }

    /// Nothing moved: true when the shared deadline has passed.
    fn stalled(&mut self, cx: &mut Context<'_>) -> bool {
        let idle = self.idle;
        self.deadline.get_or_insert_with(|| Box::pin(tokio::time::sleep(idle))).as_mut().poll(cx).is_ready()
    }
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "the connection made no progress")
}

impl<S: AsyncRead + Unpin> AsyncRead for TimedIo<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        match Pin::new(&mut this.inner).poll_read(cx, buf) {
            Poll::Ready(result) => {
                this.progressed();
                Poll::Ready(result)
            }
            Poll::Pending if this.stalled(cx) => Poll::Ready(Err(timed_out())),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for TimedIo<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8]) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        match Pin::new(&mut this.inner).poll_write(cx, data) {
            Poll::Ready(result) => {
                this.progressed();
                Poll::Ready(result)
            }
            Poll::Pending if this.stalled(cx) => Poll::Ready(Err(timed_out())),
            Poll::Pending => Poll::Pending,
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        match Pin::new(&mut this.inner).poll_flush(cx) {
            Poll::Ready(result) => {
                this.progressed();
                Poll::Ready(result)
            }
            Poll::Pending if this.stalled(cx) => Poll::Ready(Err(timed_out())),
            Poll::Pending => Poll::Pending,
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Serves `router` (from `public_router`) on `listener` until `shutdown` resolves, with the
/// default limits.
pub async fn serve_public(
    listener: PublicListener,
    router: Router,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    serve_public_with(listener, router, ServeLimits::default(), shutdown).await
}

/// `serve_public` with explicit limits: HTTP/1.1 only; a head that does not arrive in
/// `header_read` closes the connection, so does a stall of `idle` in either direction; a request
/// whose handler runs past `request` is answered 408; more than `max_connections` open connections
/// are closed unanswered (the signed-in ones are kept: a new one is the one refused).
pub async fn serve_public_with(
    mut listener: PublicListener,
    router: Router,
    limits: ServeLimits,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    use hyper_util::rt::{TokioIo, TokioTimer};
    use hyper_util::service::TowerToHyperService;
    let slots = Arc::new(Semaphore::new(limits.max_connections));
    let request_limit = limits.request;
    let router = router.layer(axum::middleware::from_fn(move |request: Request, next: Next| async move {
        match tokio::time::timeout(request_limit, next.run(request)).await {
            Ok(response) => response,
            Err(_) => StatusCode::REQUEST_TIMEOUT.into_response(),
        }
    }));
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let mut connections = tokio::task::JoinSet::new();
    tokio::pin!(shutdown);
    loop {
        let (tls, client) = tokio::select! {
            () = &mut shutdown => break,
            next = listener.ready.recv() => match next {
                Some(connection) => connection,
                None => break,
            },
            Some(_) = connections.join_next(), if !connections.is_empty() => continue,
        };
        let Ok(slot) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let app = router.clone().layer(axum::middleware::map_request(move |mut request: Request| async move {
            request.extensions_mut().insert(ConnectInfo(ClientAddr(client)));
            request
        }));
        let mut stopped = stopped.clone();
        connections.spawn(async move {
            let _slot = slot;
            let io = TokioIo::new(TimedIo::new(tls, limits.idle));
            let mut http = hyper::server::conn::http1::Builder::new();
            http.timer(TokioTimer::new()).header_read_timeout(limits.header_read);
            let connection = http.serve_connection(io, TowerToHyperService::new(app)).with_upgrades();
            tokio::pin!(connection);
            tokio::select! {
                _ = connection.as_mut() => {}
                _ = stopped.changed() => {
                    connection.as_mut().graceful_shutdown();
                    let _ = tokio::time::timeout(limits.grace, connection.as_mut()).await;
                }
            }
        });
    }
    let _ = stop.send(true);
    drop(listener);
    let _ = tokio::time::timeout(limits.grace + Duration::from_secs(1), async { while connections.join_next().await.is_some() {} }).await;
    connections.abort_all();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v4_header(src: [u8; 4], port: u16) -> Vec<u8> {
        let mut out = SIGNATURE.to_vec();
        out.extend([0x21, 0x11, 0, 12]);
        out.extend(src);
        out.extend([10, 0, 0, 1]);
        out.extend(port.to_be_bytes());
        out.extend(443u16.to_be_bytes());
        out
    }

    #[test]
    fn a_v4_header_gives_the_client_address() {
        let bytes = v4_header([203, 0, 113, 9], 5555);
        let prefix: [u8; 16] = bytes[..16].try_into().unwrap();
        assert_eq!(proxy_prefix(&prefix), Ok(12));
        assert_eq!(proxy_client(prefix[13], &bytes[16..]).unwrap(), "203.0.113.9:5555".parse().unwrap());
    }

    #[test]
    fn local_command_unknown_family_and_bad_lengths_are_refused() {
        let good = v4_header([203, 0, 113, 9], 1);
        let mut p: [u8; 16] = good[..16].try_into().unwrap();
        p[12] = 0x20; // LOCAL
        assert_eq!(proxy_prefix(&p), Err(ProxyError::NotProxy));
        let mut p: [u8; 16] = good[..16].try_into().unwrap();
        p[13] = 0x00; // UNSPEC
        assert_eq!(proxy_prefix(&p), Err(ProxyError::NotProxy));
        let mut p: [u8; 16] = good[..16].try_into().unwrap();
        p[12] = 0x11; // version 1
        assert_eq!(proxy_prefix(&p), Err(ProxyError::NotProxy));
        let mut p: [u8; 16] = good[..16].try_into().unwrap();
        p[15] = 4; // too short for IPv4
        assert_eq!(proxy_prefix(&p), Err(ProxyError::Length));
        let mut p: [u8; 16] = good[..16].try_into().unwrap();
        p[14] = 0xff; // beyond the limit
        assert_eq!(proxy_prefix(&p), Err(ProxyError::Length));
        assert_eq!(proxy_client(0x11, &[0u8; 12]), Err(ProxyError::Address));
    }

    #[test]
    fn only_loopback_binds_and_only_the_tunnel_is_the_source() {
        assert!(bind_loopback("0.0.0.0:0".parse().unwrap()).is_err());
        assert!(bind_loopback("[::]:0".parse().unwrap()).is_err());
        assert!(bind_loopback("192.168.1.5:0".parse().unwrap()).is_err());
        assert!(is_route_source("127.0.0.1".parse().unwrap()));
        assert!(is_route_source("::1".parse().unwrap()));
        assert!(is_route_source("::ffff:127.0.0.1".parse().unwrap()));
        assert!(!is_route_source("192.168.1.5".parse().unwrap()));
        assert!(!is_route_source("203.0.113.9".parse().unwrap()));
        assert!(!is_route_source("::ffff:203.0.113.9".parse().unwrap()));
    }

    #[test]
    fn names_are_validated() {
        assert!(PublicConfig::new("Chat.Example.org", false).is_some_and(|c| c.name() == "chat.example.org"));
        for bad in ["", "a b", "x.y/", "-a.org", "a..org", "127.0.0.1", "a.org:443", "a_b.org"] {
            assert!(PublicConfig::new(bad, false).is_none(), "{bad}");
        }
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (k, v) in pairs {
            map.append(HeaderName::from_bytes(k.as_bytes()).unwrap(), HeaderValue::from_str(v).unwrap());
        }
        map
    }

    #[test]
    fn host_and_origin_must_be_exactly_the_name() {
        let c = PublicConfig::new("chat.example.org", false).unwrap();
        assert!(host_ok(&c, &headers(&[("host", "chat.example.org")])));
        assert!(host_ok(&c, &headers(&[("host", "CHAT.example.org:443")])));
        for bad in ["chat.example.org:8443", "chat.example.org.evil.net", "evil.net", "127.0.0.1", "localhost", ""] {
            assert!(!host_ok(&c, &headers(&[("host", bad)])), "{bad}");
        }
        assert!(!host_ok(&c, &headers(&[])));
        assert!(!host_ok(&c, &headers(&[("host", "chat.example.org"), ("host", "evil.net")])));
        assert!(origin_ok(&c, &headers(&[("origin", "https://chat.example.org")])));
        for bad in ["http://chat.example.org", "https://chat.example.org:444", "https://x.chat.example.org", "null", "https://chat.example.org/"] {
            assert!(!origin_ok(&c, &headers(&[("origin", bad)])), "{bad}");
        }
        assert!(!origin_ok(&c, &headers(&[])));
        assert!(needs_origin(&Method::POST, &headers(&[])));
        assert!(needs_origin(&Method::DELETE, &headers(&[])));
        assert!(needs_origin(&Method::GET, &headers(&[("upgrade", "websocket")])));
        assert!(!needs_origin(&Method::GET, &headers(&[])));
    }
}
