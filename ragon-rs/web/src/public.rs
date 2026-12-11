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
use axum::response::Response;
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

/// The private route TLV on both public backend connections.
pub const ROUTE_TLV: u8 = 0xe0;

/// Parse every TLV and accept exactly one route tag.
pub fn proxy_route_tag(family: u8, body: &[u8]) -> Option<&[u8]> {
    let address_len = match family { 0x11 => 12, 0x21 => 36, _ => return None };
    let mut rest = body.get(address_len..)?;
    let mut tag = None;
    while !rest.is_empty() {
        let (head, tail) = rest.split_at_checked(3)?;
        let len = usize::from(u16::from_be_bytes([head[1], head[2]]));
        let (value, tail) = tail.split_at_checked(len)?;
        if head[0] == ROUTE_TLV && tag.replace(value).is_some() {
            return None;
        }
        rest = tail;
    }
    tag
}

/// Equality of two byte strings without an early exit on the first difference.
fn same_secret(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub(crate) fn valid_secret(secret: &[u8]) -> bool {
    secret.len() == 64 && secret.iter().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

/// Read one bounded PROXY v2 header. Only an authenticated route may supply an address.
pub async fn read_proxy_header<S: tokio::io::AsyncRead + Unpin>(stream: &mut S, secret: &[u8]) -> Option<SocketAddr> {
    let work = async {
        let mut prefix = [0u8; 16];
        stream.read_exact(&mut prefix).await.ok()?;
        let len = proxy_prefix(&prefix).ok()?;
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).await.ok()?;
        if !valid_secret(secret) || !same_secret(proxy_route_tag(prefix[13], &body)?, secret) {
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
    /// `listener` must be a loopback one (`bind_loopback`); refused otherwise.
    pub fn new(listener: TcpListener, config: Arc<rustls::ServerConfig>, secret: Vec<u8>) -> io::Result<Self> {
        Self::with_sources(listener, config, secret, Arc::new(is_route_source))
    }

    /// As `new`, with the set of source addresses the route may connect from.
    pub fn with_sources(
        listener: TcpListener,
        config: Arc<rustls::ServerConfig>,
        secret: Vec<u8>,
        source_ok: Arc<dyn Fn(IpAddr) -> bool + Send + Sync>,
    ) -> io::Result<Self> {
        if !valid_secret(&secret) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid tunnel credential"));
        }
        let secret: Arc<[u8]> = secret.into();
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
                let (sorted, acceptor, secret) = (sorted.clone(), acceptor.clone(), secret.clone());
                tokio::spawn(async move {
                    let Some(client) = read_proxy_header(&mut stream, &secret).await else {
                        return;
                    };
                    let Ok(Ok(tls)) = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await else {
                        return;
                    };
                    let _ = sorted.try_send((tls, client));
                    drop(permit);
                });
            }
        });
        Ok(Self { ready, local, accepting })
    }
}

impl PublicListener {
    /// The loopback address it listens on.
    pub fn local_addr(&self) -> SocketAddr {
        self.local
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
/// The certificate chain, the private key (mode 0600) and the optional route secret in `PUBLIC_DIR`.
pub const CHAIN_FILE: &str = "fullchain.pem";
pub const KEY_FILE: &str = "privkey.pem";
pub const SECRET_FILE: &str = "route-secret";
/// The public listener's loopback port when `--public-port` is not given (3100 is the LAN/loopback UI).
pub const DEFAULT_PUBLIC_PORT: u16 = 3101;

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

/// What `ragon web serve --public` serves with, from `dir`.
pub struct PublicTls {
    pub config: Arc<rustls::ServerConfig>,
    /// HSTS goes out once a certificate has been issued (PW-13): true whenever one was loaded.
    pub hsts: bool,
    /// The route secret (PW-10): required, so only the tunnel can name a client address. A missing
    /// or malformed file is an error (fail closed).
    pub route_secret: Vec<u8>,
}

/// The PROXY route credential shared by the standalone and managed TLS listeners: 64 lowercase hex
/// characters in an owner-only file, read without following a link and bounded. Anything else is an
/// error, never "no secret".
pub(crate) fn load_route_secret(dir: &std::path::Path) -> Result<Vec<u8>, String> {
    let (raw, _) = crate::public_cert::read_input(&dir.join(SECRET_FILE), true, MAX_PROXY_BODY as u64)
        .map_err(|err| format!("route secret: {err}"))?;
    let secret = raw.trim_ascii().to_vec();
    if !valid_secret(&secret) {
        return Err("the route secret is not 64 lowercase hex characters".into());
    }
    Ok(secret)
}

/// Loads the public certificate, key and required route secret. Refuses (fails closed) a symlink,
/// a key readable by others, a missing or malformed file, and a key that does not match. An
/// expired certificate loads and serves (PW-24).
pub fn load_public_tls(dir: &std::path::Path) -> Result<PublicTls, String> {
    let (chain, _) = crate::public_cert::read_input(&dir.join(CHAIN_FILE), false, 256 * 1024)
        .map_err(|err| format!("certificate chain: {err}"))?;
    let (key, _) = crate::public_cert::read_input(&dir.join(KEY_FILE), true, 64 * 1024)
        .map_err(|err| format!("private key: {err}"))?;
    let chain = CertificateDer::pem_slice_iter(&chain).collect::<Result<Vec<_>, _>>().map_err(|err| err.to_string())?;
    if chain.is_empty() {
        return Err("empty certificate chain".into());
    }
    let key = PrivateKeyDer::from_pem_slice(&key).map_err(|err| err.to_string())?;
    let config = tls_config(chain, key).map_err(|err| format!("the public certificate and key do not match: {err}"))?;
    let route_secret = load_route_secret(dir)?;
    Ok(PublicTls { config, hsts: true, route_secret })
}

/// Binds the public listener on loopback `port` and builds the deny router behind the public
/// checks (sign-in is a later row). The bind happens here, so a caller can fail startup before it
/// reports readiness. The listener only ever accepts PROXY headers that carry the route secret.
pub fn bind_public_deny(options: &PublicOptions, tls: PublicTls) -> io::Result<(PublicListener, Router)> {
    let tcp = bind_loopback(SocketAddr::from((Ipv4Addr::LOCALHOST, options.port)))?;
    let listener = PublicListener::new(tcp, tls.config, tls.route_secret)?;
    let config = PublicConfig::new(&options.name, tls.hsts).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "bad public name"))?;
    Ok((listener, public_router(config, deny_router())))
}

/// `bind_public_deny` and then serve until `shutdown` resolves.
pub async fn serve_public_deny(
    options: &PublicOptions,
    tls: PublicTls,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let (listener, router) = bind_public_deny(options, tls)?;
    serve_public(listener, router, shutdown).await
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

/// `inner` behind the public checks for several names at once (PW-22): each name has its own
/// `Host` and `Origin` check, so a request whose `Host` is one served name must carry that name's
/// `Origin`, never another's. A `Host` that is none of them is refused like any other wrong host.
/// None when `configs` is empty or names the same host twice (fail closed).
pub fn public_router_names(configs: Vec<PublicConfig>, inner: Router) -> Option<Router> {
    let mut seen = std::collections::BTreeSet::new();
    if configs.is_empty() || !configs.iter().all(|c| seen.insert(c.name.clone())) {
        return None;
    }
    let configs: Arc<Vec<Arc<PublicConfig>>> = Arc::new(configs.into_iter().map(Arc::new).collect());
    Some(inner.layer(axum::middleware::from_fn(move |request: Request, next: Next| {
        let configs = configs.clone();
        async move {
            // The first config stands in for an unknown host: `guard` then refuses it by `host_ok`.
            let chosen = configs.iter().find(|c| host_ok(c, request.headers())).unwrap_or(&configs[0]).clone();
            guard(chosen, request, next).await
        }
    })))
}

/// Why the public application was not built.
#[derive(Debug, PartialEq, Eq)]
pub enum WiringError {
    /// The server does not answer to the public name (`public_names`), so its own `Host` and
    /// `Origin` checks would refuse every request: refused at build time, not at the first request.
    NameNotServed,
}

/// Put in the extensions of every request the public application takes (a client cannot set an
/// extension): the admin routes judge it as the LAN is judged (owner ruling Q114), not as the overlay.
#[derive(Clone, Copy, Debug)]
pub struct FromPublic;

/// The verified account of a public request, put in the extensions by the credential check (a
/// client cannot set an extension): the relay binds a socket to it (PW-60).
#[derive(Clone)]
pub struct PublicAccount {
    pub name: String,
    pub caps: Arc<dyn crate::public_relay::Caps>,
}

/// Caps that refuse everything: what a listener with no sign-in counts against.
struct NoCaps;

impl crate::public_relay::Caps for NoCaps {
    fn ws_open(&self, _: &str, _: u64) -> Result<Option<u64>, ()> {
        Err(())
    }
    fn ws_close(&self, _: &str, _: u64) {}
    fn turn_start(&self, _: &str) -> bool {
        false
    }
    fn turn_end(&self, _: &str) {}
}

/// A live public session's store key and its node-held account credential (PW-29).
pub struct VerifiedSession {
    key: String,
    authorization: HeaderValue,
    account: String,
}

impl VerifiedSession {
    pub fn new(key: &str, access: &str) -> Option<Self> {
        if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return None;
        }
        if access.is_empty() || access.len() > 8192 || !access.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b)) {
            return None;
        }
        let mut authorization = HeaderValue::from_str(&format!("Bearer {access}")).ok()?;
        authorization.set_sensitive(true);
        Some(Self { key: key.to_owned(), authorization, account: String::new() })
    }

    /// The account the session belongs to: the relay binds a socket to it (PW-60).
    pub fn with_account(mut self, account: &str) -> Self {
        self.account = account.to_owned();
        self
    }
}

/// Resolves the public cookie to a verified session. The account bearer comes from the node.
pub trait PublicAuth: Send + Sync {
    fn verified_session(&self, request: &Request) -> Option<VerifiedSession>;

    /// Mount login and session checks around the application when supplied by the verifier.
    fn session_routes(self: Arc<Self>, protected: Router) -> Router {
        protected
    }

    /// The per-account caps the relay counts sockets and running turns against (PUBLIC_WEB §8).
    fn caps(self: Arc<Self>) -> Arc<dyn crate::public_relay::Caps> {
        Arc::new(NoCaps)
    }
}

pub struct NoSignIn;

impl PublicAuth for NoSignIn {
    fn verified_session(&self, _request: &Request) -> Option<VerifiedSession> {
        None
    }
}

/// Capabilities exist only while the shared router is handling an authenticated request.
/// Each carries the stable, distinct public session key used by confirmation nonces.
#[derive(Default)]
pub(crate) struct ForwardedSessions(std::sync::Mutex<std::collections::HashSet<String>>);

const MAX_FORWARDED_REQUESTS: usize = 10_000;

struct ForwardedRequest<'a> {
    sessions: &'a ForwardedSessions,
    token: String,
}

impl ForwardedSessions {
    fn begin(&self, session: &VerifiedSession) -> Option<ForwardedRequest<'_>> {
        let mut active = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if active.len() >= MAX_FORWARDED_REQUESTS {
            return None;
        }
        let token = format!("{}.public-{}", crate::auth::random_hex(32), session.key);
        if !active.insert(token.clone()) {
            return None;
        }
        Some(ForwardedRequest { sessions: self, token })
    }

    pub(crate) fn identity<'a>(&self, token: &'a str) -> Option<&'a str> {
        if token.len() != 136 { return None; }
        let (_, identity) = token.split_once('.')?;
        if !self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(token) {
            return None;
        }
        Some(identity)
    }
}

impl Drop for ForwardedRequest<'_> {
    fn drop(&mut self) {
        self.sessions.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&self.token);
    }
}

/// The one route a visitor reaches without a session: the connector's return (its `state` is the
/// credential, `apps_connect`).
fn session_exempt(method: &Method, path: &str) -> bool {
    *method == Method::GET && path == "/apps/callback"
}

/// The account of the verified session, between `authorize` and the credential layer that binds the
/// caps to it.
#[derive(Clone)]
struct VerifiedAccount(String);

/// Prepare a shared route with the verified session's identity. The guard keeps its
/// capability valid through dispatch and removes it on completion or cancellation.
fn authorize<'a>(
    auth: &dyn PublicAuth,
    sessions: &'a ForwardedSessions,
    request: &mut Request,
) -> Result<Option<ForwardedRequest<'a>>, StatusCode> {
    request.extensions_mut().insert(FromPublic);
    request.headers_mut().remove(header::AUTHORIZATION);
    if session_exempt(request.method(), request.uri().path()) {
        request.headers_mut().remove(header::COOKIE);
        return Ok(None);
    }
    // Never a client's: a request extension cannot be set from outside the process.
    request.extensions_mut().remove::<PublicAccount>();
    let session = auth.verified_session(request).ok_or(StatusCode::UNAUTHORIZED)?;
    if !session.account.trim().is_empty() {
        request.extensions_mut().insert(VerifiedAccount(session.account.clone()));
    }
    let forwarded = sessions.begin(&session).ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let mut cookie = HeaderValue::from_str(&format!("{}={}", crate::auth::SESSION_COOKIE, forwarded.token))
        .expect("generated session cookie is ASCII");
    cookie.set_sensitive(true);
    request.headers_mut().insert(header::COOKIE, cookie);
    if request.uri().path().starts_with("/api/admin/") {
        request.headers_mut().insert(header::AUTHORIZATION, session.authorization);
    }
    Ok(Some(forwarded))
}

fn empty_response(status: StatusCode) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    response
}

/// The public listener's application with the sign-in service as its credential (PW-28 to PW-32,
/// PW-60): `public_app` with the service as the verifier, so a request without a live session of
/// `service` is refused 401, only the connector's return is open, and the account of the session is
/// what the relay binds a socket to.
pub fn signed_in_app(
    server: Arc<crate::server::Server>,
    config: PublicConfig,
    connect: Arc<crate::apps_connect::ConnectState>,
    service: Arc<crate::public_signin::Service>,
) -> Result<Router, WiringError> {
    public_app(server, config, connect, service)
}

/// The public listener's application (PW8): the LAN listener's own router over the same `server`,
/// so the one `Policy` (`policy.json`, `policy.rs`), the admin routes and the admin catalogue are
/// the ones the LAN page runs, with no list of its own. Added: the public credential (`auth`, a
/// required argument: no default sign-in), the transport checks of `public_router` and the Apps
/// callback (`apps_connect`), all in front of the shared routes.
pub fn public_app(
    server: Arc<crate::server::Server>,
    config: PublicConfig,
    connect: Arc<crate::apps_connect::ConnectState>,
    auth: Arc<dyn PublicAuth>,
) -> Result<Router, WiringError> {
    if !server.addresses.host_ok(Some(config.name())) {
        return Err(WiringError::NameNotServed);
    }
    let (connect, callback) = crate::apps_connect::split_routes(server.clone(), connect);
    let shared = crate::server::router(server.clone()).merge(connect);
    let verifier = auth.clone();
    let credential = axum::middleware::from_fn(move |mut request: Request, next: Next| {
        let auth = verifier.clone();
        let server = server.clone();
        async move {
            match authorize(auth.as_ref(), &server.public_requests, &mut request) {
                Ok(_guard) => {
                    if let Some(VerifiedAccount(name)) = request.extensions_mut().remove::<VerifiedAccount>() {
                        request.extensions_mut().insert(PublicAccount { name, caps: auth.clone().caps() });
                    }
                    next.run(request).await
                }
                Err(status) => empty_response(status),
            }
        }
    });
    let app = auth.session_routes(shared.layer(credential.clone())).merge(callback.layer(credential));
    Ok(public_router(config, app))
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

const FORWARDING: [&str; 5] = ["forwarded", "x-forwarded-for", "x-forwarded-host", "x-forwarded-proto", "x-real-ip"];

async fn guard(config: Arc<PublicConfig>, mut request: Request, next: Next) -> Response {
    let mut response = if !host_ok(&config, request.headers()) {
        refuse(&config, &request, RefusalReason::Host)
    } else if needs_origin(request.method(), request.headers()) && !origin_ok(&config, request.headers()) {
        refuse(&config, &request, RefusalReason::Origin)
    } else {
        // The client's own forwarding headers are never believed: the address is the PROXY header's.
        for name in FORWARDING {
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
    } else {
        headers.remove(header::STRICT_TRANSPORT_SECURITY);
    }
    response
}


/// The time limits of a public connection (slowloris: PW-46 keeps the counts, these keep the time).
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// From the start of a request's head to its end; also bounds a connection idle between requests.
    pub header_read: Duration,
    /// A connection that neither delivers a byte nor takes one for this long is closed.
    pub idle: Duration,
    /// After the shutdown signal, how long open connections may finish.
    pub grace: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self { header_read: Duration::from_secs(10), idle: Duration::from_secs(120), grace: Duration::from_secs(5) }
    }
}

/// A connection that fails (not closes) when a read or a write makes no progress for `idle`.
struct TimedIo<S> {
    inner: S,
    idle: Duration,
    read: Option<Pin<Box<tokio::time::Sleep>>>,
    write: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl<S> TimedIo<S> {
    fn new(inner: S, idle: Duration) -> Self {
        Self { inner, idle, read: None, write: None }
    }
}

fn stalled(deadline: &mut Option<Pin<Box<tokio::time::Sleep>>>, idle: Duration, cx: &mut Context<'_>) -> bool {
    deadline.get_or_insert_with(|| Box::pin(tokio::time::sleep(idle))).as_mut().poll(cx).is_ready()
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "the connection made no progress")
}

impl<S: AsyncRead + Unpin> AsyncRead for TimedIo<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        match Pin::new(&mut this.inner).poll_read(cx, buf) {
            Poll::Ready(result) => {
                this.read = None;
                Poll::Ready(result)
            }
            Poll::Pending if stalled(&mut this.read, this.idle, cx) => Poll::Ready(Err(timed_out())),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for TimedIo<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8]) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        match Pin::new(&mut this.inner).poll_write(cx, data) {
            Poll::Ready(result) => {
                this.write = None;
                Poll::Ready(result)
            }
            Poll::Pending if stalled(&mut this.write, this.idle, cx) => Poll::Ready(Err(timed_out())),
            Poll::Pending => Poll::Pending,
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        match Pin::new(&mut this.inner).poll_flush(cx) {
            Poll::Ready(result) => {
                this.write = None;
                Poll::Ready(result)
            }
            Poll::Pending if stalled(&mut this.write, this.idle, cx) => Poll::Ready(Err(timed_out())),
            Poll::Pending => Poll::Pending,
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Serves `router` (from `public_router`) on `listener` until `shutdown` resolves, with the
/// default time limits.
pub async fn serve_public(
    listener: PublicListener,
    router: Router,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    serve_public_with(listener, router, Limits::default(), shutdown).await
}

/// `serve_public` with explicit time limits: HTTP/1.1 only, a head that does not arrive in
/// `header_read` closes the connection, and so does a stall of `idle` in either direction.
pub async fn serve_public_with(
    mut listener: PublicListener,
    router: Router,
    limits: Limits,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    use hyper_util::rt::{TokioIo, TokioTimer};
    use hyper_util::service::TowerToHyperService;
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
        let app = router.clone().layer(axum::middleware::map_request(move |mut request: Request| async move {
            request.extensions_mut().insert(ConnectInfo(ClientAddr(client)));
            request
        }));
        let mut stopped = stopped.clone();
        connections.spawn(async move {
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

    struct CookieSessions;

    impl PublicAuth for CookieSessions {
        fn verified_session(&self, request: &Request) -> Option<VerifiedSession> {
            let cookie = request.headers().get(header::COOKIE)?.to_str().ok()?;
            match cookie {
                "__Host-session=one" | "__Host-session=two" =>
                    VerifiedSession::new(&crate::auth::sha256_hex(cookie), "held-on-node"),
                _ => None,
            }
        }
    }

    fn session_request(cookie: &'static str) -> Request {
        Request::builder().uri("/api/repos/status").header(header::COOKIE, cookie)
            .header(header::AUTHORIZATION, "Bearer from-client").body(Body::empty()).unwrap()
    }

    #[test]
    fn public_confirmations_follow_the_verified_session_across_requests() {
        let sessions = ForwardedSessions::default();
        let repos = crate::chat_repos::ChatRepos::new();
        let caller = |req: &Request| {
            let cookie = req.headers()[header::COOKIE].to_str().unwrap();
            let token = crate::auth::cookies(Some(cookie), crate::auth::SESSION_COOKIE).next().unwrap();
            let key = sessions.identity(token).unwrap();
            format!("session:{}", crate::auth::sha256_hex(key))
        };
        let mut first = session_request("__Host-session=one");
        let mut second = session_request("__Host-session=two");
        let first_guard = authorize(&CookieSessions, &sessions, &mut first).unwrap();
        let _second_guard = authorize(&CookieSessions, &sessions, &mut second).unwrap();
        let nonce = repos.issue_nonce(&caller(&first), "thread", "commit");
        assert!(!repos.check_nonce(&caller(&second), "thread", "commit", &nonce));
        drop(first_guard);
        let expired = crate::auth::cookies(Some(first.headers()[header::COOKIE].to_str().unwrap()), crate::auth::SESSION_COOKIE).next().unwrap();
        assert!(sessions.identity(expired).is_none());
        let mut later = session_request("__Host-session=one");
        let _later_guard = authorize(&CookieSessions, &sessions, &mut later).unwrap();
        assert!(repos.take_nonce(&caller(&later), "thread", "commit", &nonce).is_some());
    }

    #[test]
    fn client_credentials_are_removed_from_callbacks_and_non_admin_routes() {
        let sessions = ForwardedSessions::default();
        for path in ["/apps/callback", "/api/repos/status"] {
            let mut req = session_request("__Host-session=one");
            *req.uri_mut() = path.parse().unwrap();
            let guard = authorize(&CookieSessions, &sessions, &mut req).unwrap();
            assert!(req.headers().get(header::AUTHORIZATION).is_none());
            if path == "/apps/callback" {
                assert!(guard.is_none());
                assert!(req.headers().get(header::COOKIE).is_none());
            }
        }
    }

    #[test]
    fn invalid_principals_are_refused() {
        let key = crate::auth::sha256_hex("session");
        assert!(VerifiedSession::new("invalid", "credential").is_none());
        assert!(VerifiedSession::new(&key, "").is_none());
        assert!(VerifiedSession::new(&key, "two words").is_none());
        assert!(VerifiedSession::new(&key, &"a".repeat(8193)).is_none());
    }

    #[test]
    fn full_forwarding_table_refuses_dispatch() {
        let sessions = ForwardedSessions::default();
        sessions.0.lock().unwrap().extend((0..MAX_FORWARDED_REQUESTS).map(|i| i.to_string()));
        let mut req = session_request("__Host-session=one");
        assert!(matches!(authorize(&CookieSessions, &sessions, &mut req), Err(StatusCode::SERVICE_UNAVAILABLE)));
        assert_eq!(sessions.0.lock().unwrap().len(), MAX_FORWARDED_REQUESTS);
        assert!(req.headers().get(header::AUTHORIZATION).is_none());
    }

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
