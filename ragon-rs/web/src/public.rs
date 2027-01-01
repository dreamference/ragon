//! The public listener of `ragon web` (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §3, row PW2).
//!
//! The relay box forwards TCP; TLS ends here (PW-8). The listener binds loopback only (PW-9), takes
//! a connection only from the tunnel's loopback source and requires the PROXY protocol v2 header
//! haproxy prepends, before the TLS handshake (PW-10). Every request then passes `guard`: `Host`
//! equal to the public name (PW-14), `Origin` equal to it on state-changing requests and upgrades
//! (PW-32), and the content-security headers on every answer (PW-33, PW-13). Everything fails
//! closed: an unparseable header, a source that is not the route, a wrong version, a missing
//! `Host` all end the connection or answer 403. The startup wiring serves the internet sign-in
//! (`public_signin`, `public_front`) behind it; `deny_router` (401 on every path, PW-34) is what it
//! serves when the sign-in cannot be built.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;
use axum::serve::Listener;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::AsyncReadExt;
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
}

impl PublicConfig {
    /// `name` is the public host name (lowercase letters, digits, dots and hyphens); None otherwise.
    pub fn new(name: &str, hsts: bool) -> Option<Self> {
        let name = name.trim().to_ascii_lowercase();
        let label_ok = |l: &str| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        let valid = !name.is_empty() && name.len() <= 253 && name.split('.').all(label_ok) && name.parse::<IpAddr>().is_err();
        valid.then_some(Self { name, hsts })
    }

    pub fn name(&self) -> &str {
        &self.name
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

/// The route TLV on both public backend connections: the PROXY header's unique id, which HAProxy sends since 2.2.
pub const ROUTE_TLV: u8 = 0x05;

/// The custom TLV of a relay box set up before that; only HAProxy 2.9 and newer can send it.
pub const ROUTE_TLV_BEFORE: u8 = 0xe0;

/// Parse every TLV and accept exactly one route tag.
pub fn proxy_route_tag(family: u8, body: &[u8]) -> Option<&[u8]> {
    let address_len = match family { 0x11 => 12, 0x21 => 36, _ => return None };
    let mut rest = body.get(address_len..)?;
    let (mut tag, mut before) = (None, None);
    while !rest.is_empty() {
        let (head, tail) = rest.split_at_checked(3)?;
        let len = usize::from(u16::from_be_bytes([head[1], head[2]]));
        let (value, tail) = tail.split_at_checked(len)?;
        let held = match head[0] {
            ROUTE_TLV => tag.replace(value),
            ROUTE_TLV_BEFORE => before.replace(value),
            _ => None,
        };
        if held.is_some() {
            return None;
        }
        rest = tail;
    }
    before.or(tag)
}

/// Equality of two byte strings without an early exit on the first difference.
fn same_secret(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub(crate) fn valid_secret(secret: &[u8]) -> bool {
    secret.len() == 64 && secret.iter().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

/// The tunnel credential the listeners require now. Clones share it, so a renewed one reaches every
/// listener for its next connection. It has no `Debug`: the value is never printed.
#[derive(Clone)]
pub struct RouteSecret(Arc<RwLock<Arc<[u8]>>>);

impl RouteSecret {
    /// Refuses anything but 64 lowercase hex characters.
    pub fn new(secret: Vec<u8>) -> io::Result<Self> {
        if !valid_secret(&secret) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid tunnel credential"));
        }
        Ok(Self(Arc::new(RwLock::new(secret.into()))))
    }

    /// Requires `secret` from the next connection on; an unusable one is refused and the present one stays.
    pub fn replace(&self, secret: Vec<u8>) -> io::Result<()> {
        if !valid_secret(&secret) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid tunnel credential"));
        }
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = secret.into();
        Ok(())
    }

    pub(crate) fn current(&self) -> Arc<[u8]> {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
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
        Self::with_credential(listener, config, RouteSecret::new(secret)?, source_ok)
    }

    /// As `with_sources`, with a credential the caller can renew while the listener runs.
    pub fn with_credential(
        listener: TcpListener,
        config: Arc<rustls::ServerConfig>,
        secret: RouteSecret,
        source_ok: Arc<dyn Fn(IpAddr) -> bool + Send + Sync>,
    ) -> io::Result<Self> {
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
                let (sorted, acceptor, secret) = (sorted.clone(), acceptor.clone(), secret.current());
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

/// Every path answers 401 with no body (PW-34): served when the sign-in cannot be built.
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

/// A live public session's store key and its node-held account credential (PW-29).
#[derive(Clone)]
pub struct VerifiedSession {
    key: String,
    authorization: HeaderValue,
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
        Some(Self { key: key.to_owned(), authorization })
    }

    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    /// The `Bearer …` of the session's account at the node's own services.
    pub(crate) fn authorization(&self) -> &str {
        self.authorization.to_str().unwrap_or_default()
    }
}

/// What an internet session's open `/ws` is held to (PW-30, PW-31, §8): the public message size,
/// a check of the session before each message is dispatched, and the session's end. The relay
/// (`relay::run_tab_held`) closes the socket when `ended` resolves or `check` answers false.
pub struct PublicSocket {
    /// The largest message and frame the socket takes (`public_limits::Config::ws_frame_max`).
    pub message_max: usize,
    /// Asked before each message from the browser is dispatched: false closes the socket.
    pub check: Arc<dyn Fn() -> futures::future::BoxFuture<'static, bool> + Send + Sync>,
    /// Resolves when the socket must close: the session ended, a periodic check found it ended,
    /// barred or unconfirmed, or the account opened a socket over its limit (the oldest closes).
    /// Holds the socket's place in the account's count until it is dropped.
    pub ended: futures::future::BoxFuture<'static, ()>,
    /// Whether the session itself is gone (ended here: signed out, barred, ended at the primary,
    /// past a lifetime), read when the socket closes: only then are the tab's running turns
    /// interrupted. A socket closed with its session still live (the account's sixth socket, a
    /// primary that could not be asked) leaves its turns running.
    pub session_gone: Arc<dyn Fn() -> bool + Send + Sync>,
    /// The account's running turns (§8: two at once), shared by all its sockets.
    pub turns: Arc<dyn TurnSlots>,
}

/// The places of one internet account's running turns. A place belongs to one start: the pending
/// request until its answer names the turn, then that turn of that thread. It is given back by its own
/// name only. What counts is the threads that hold a place, since a thread runs one turn at a time; a
/// detached review whose thread is not known yet counts as one more.
pub trait TurnSlots: Send + Sync {
    /// A place for a request that starts a turn in `thread` (`detached`: in a new thread forked from
    /// it); None when the account runs as many turns as it may.
    fn take(&self, thread: &str, detached: bool) -> Option<u64>;
    fn give_back(&self, place: u64);
    /// The answer named the turn, and the thread it runs in.
    fn named(&self, place: u64, thread: &str, turn: &str);
    /// The answer accepted the request into the thread's queue: its turn comes later, unannounced.
    fn queued(&self, place: u64);
    fn started(&self, thread: &str, turn: &str);
    fn ended(&self, thread: &str, turn: &str);
    /// The app-server let go of the thread.
    fn closed(&self, thread: &str);
    /// The connection that would bring the answer ended.
    fn unanswered(&self, place: u64);
    /// The places the app-server can be asked about by now.
    fn askable(&self) -> Vec<Place>;
    /// The app-server runs nothing for `place`: given back, unless it changed since `askable` told it.
    fn idle(&self, place: &Place);
    /// `thread` runs and may be the detached review of `place`, whose answer was lost: the place is
    /// that thread's from now on. False when another place of the account holds the thread. A place
    /// that changed since `askable` told it stays as it is, and the answer is true: it is taken.
    fn found(&self, place: &Place, thread: &str) -> bool;
}

/// A place, for asking the app-server about it.
pub struct Place {
    pub id: u64,
    pub thread: String,
    /// The review runs in a thread forked from `thread`, whose name was never told.
    pub detached: bool,
    /// How often the place had changed when it was told. Asking takes a while, and another tab may
    /// settle the place meanwhile.
    pub changes: u64,
}

/// Carries the [`PublicSocket`] of an upgrade from `authorize` to the `/ws` handler, which takes it.
#[derive(Clone)]
pub struct PublicSocketSlot(Arc<std::sync::Mutex<Option<PublicSocket>>>);

impl PublicSocketSlot {
    pub fn take(&self) -> Option<PublicSocket> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
    }
}

/// Resolves the public cookie to a verified session. The account bearer comes from the node.
pub trait PublicAuth: Send + Sync {
    fn verified_session(&self, request: &Request) -> Option<VerifiedSession>;
    /// The hold on a WebSocket upgrade of the request's verified session; None refuses the upgrade.
    /// No default: every front decides how its sockets end with the session.
    fn socket(&self, request: &Request) -> Option<PublicSocket>;
}

pub struct NoSignIn;

impl PublicAuth for NoSignIn {
    fn verified_session(&self, _request: &Request) -> Option<VerifiedSession> {
        None
    }
    fn socket(&self, _request: &Request) -> Option<PublicSocket> {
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

/// Prepare a shared route with the verified session's identity. The guard keeps its
/// capability valid through dispatch and removes it on completion or cancellation.
fn authorize<'a>(
    auth: &dyn PublicAuth,
    sessions: &'a ForwardedSessions,
    request: &mut Request,
) -> Result<ForwardedRequest<'a>, StatusCode> {
    request.extensions_mut().insert(FromPublic);
    request.headers_mut().remove(header::AUTHORIZATION);
    let session = auth.verified_session(request).ok_or(StatusCode::UNAUTHORIZED)?;
    if let Some(connection) = request.extensions().get::<crate::public_serve::Connection>() {
        connection.mark();
    }
    let forwarded = sessions.begin(&session).ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    // A WebSocket outlives this request: it is held to the session (and its account's socket
    // limit) for as long as it is open, or not opened at all. `/ws` refuses an upgrade from the
    // public listener that carries no hold.
    if request.headers().contains_key(header::UPGRADE) {
        let socket = auth.socket(request).ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
        request.extensions_mut().insert(PublicSocketSlot(Arc::new(std::sync::Mutex::new(Some(socket)))));
    }
    let mut cookie = HeaderValue::from_str(&format!("{}={}", crate::auth::SESSION_COOKIE, forwarded.token))
        .expect("generated session cookie is ASCII");
    cookie.set_sensitive(true);
    request.headers_mut().insert(header::COOKIE, cookie);
    if request.uri().path().starts_with("/api/admin/") {
        request.headers_mut().insert(header::AUTHORIZATION, session.authorization);
    } else if request.uri().path().starts_with("/api/apps/") {
        request.extensions_mut().insert(session);
    }
    Ok(forwarded)
}

fn empty_response(status: StatusCode) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    response
}

/// The public listener's application (PW8): the LAN listener's own router over the same `server`,
/// so the one `Policy` (`policy.json`, `policy.rs`), the admin routes and the admin catalogue are
/// the ones the LAN page runs, with no list of its own. Added: the public credential (`auth`, a
/// required argument: no default sign-in), the transport checks of `public_router` and the Apps
/// routes (`apps_connect`), all in front of the shared routes.
pub fn public_app(
    server: Arc<crate::server::Server>,
    config: PublicConfig,
    connect: Arc<crate::apps_connect::ConnectState>,
    auth: Arc<dyn PublicAuth>,
) -> Result<Router, WiringError> {
    if !server.addresses.host_ok(Some(config.name())) {
        return Err(WiringError::NameNotServed);
    }
    Ok(public_router(config, public_with_apps(server, connect, auth)))
}

/// The shared routes behind the public credential only, without the transport checks: the caller
/// puts them behind `public_router_names` once (the startup wiring serves several names, and a
/// second guard of one name would refuse the other). Without the Apps routes: `public_with_apps`.
pub fn public_inner(server: Arc<crate::server::Server>, auth: Arc<dyn PublicAuth>) -> Router {
    authorized(server.clone(), crate::server::router(server), auth)
}

/// `public_inner` with the routes that connect an App (`apps_connect`): what the node serves.
pub fn public_with_apps(server: Arc<crate::server::Server>, connect: Arc<crate::apps_connect::ConnectState>, auth: Arc<dyn PublicAuth>) -> Router {
    let routes = crate::server::router(server.clone()).merge(crate::apps_connect::routes(connect));
    authorized(server, routes, auth)
}

fn authorized(server: Arc<crate::server::Server>, routes: Router, auth: Arc<dyn PublicAuth>) -> Router {
    routes.layer(axum::middleware::from_fn(move |request: Request, next: Next| {
        let auth = auth.clone();
        let server = server.clone();
        async move {
            let mut request = request;
            match authorize(auth.as_ref(), &server.public_requests, &mut request) {
                Ok(_guard) => next.run(request).await,
                Err(status) => empty_response(status),
            }
        }
    }))
}

fn refuse() -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::FORBIDDEN;
    response.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("close"));
    response
}

/// The single value of header `name`, None if absent, repeated or not text.
pub(crate) fn single<'a>(headers: &'a HeaderMap, name: HeaderName) -> Option<&'a str> {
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

/// Headers in which a client could name its own address, path or method. Every `x-forwarded-*` and
/// `x-original-*` header is dropped too (`is_forwarding`).
const FORWARDING: [&str; 15] = [
    "forwarded",
    "via",
    "x-real-ip",
    "x-client-ip",
    "true-client-ip",
    "cf-connecting-ip",
    "fastly-client-ip",
    "x-cluster-client-ip",
    "x-originating-ip",
    "x-remote-addr",
    "x-remote-ip",
    "x-envoy-external-address",
    "x-http-method-override",
    "x-method-override",
    "x-rewrite-url",
];

fn is_forwarding(name: &str) -> bool {
    FORWARDING.contains(&name) || name.starts_with("x-forwarded-") || name.starts_with("x-original-")
}

async fn guard(config: Arc<PublicConfig>, mut request: Request, next: Next) -> Response {
    let mut response = if !host_ok(&config, request.headers()) {
        refuse()
    } else if needs_origin(request.method(), request.headers()) && !origin_ok(&config, request.headers()) {
        refuse()
    } else {
        // The client's own forwarding headers are never believed: the address is the PROXY header's.
        let named: Vec<HeaderName> = request.headers().keys().filter(|name| is_forwarding(name.as_str())).cloned().collect();
        for name in named {
            request.headers_mut().remove(name);
        }
        next.run(request).await
    };
    let ui_policy = response.extensions_mut().remove::<crate::server::UiDocumentPolicy>();
    let headers = response.headers_mut();
    // A proxied policy can narrow the public policy. Only our known app and resume
    // policies already meet the public script and framing requirements on their own.
    let policies: Vec<_> = headers.get_all(header::CONTENT_SECURITY_POLICY).iter().cloned().collect();
    let app_policy = policies.iter().any(|p| p == crate::server::CSP || p == crate::server::RESUME_CSP
        || ui_policy.as_ref().is_some_and(|ui| p == &ui.0));
    if !app_policy {
        headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
        for policy in policies {
            headers.append(header::CONTENT_SECURITY_POLICY, policy);
        }
    }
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

/// Serves `router` (from `public_router`) on `listener` until `shutdown` resolves, within
/// `limits` (§8, `public_serve`).
pub async fn serve_public(
    listener: PublicListener,
    router: Router,
    limits: crate::public_limits::Config,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    crate::public_serve::serve(listener, router, limits.into(), shutdown).await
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
        fn socket(&self, _request: &Request) -> Option<PublicSocket> {
            None
        }
    }

    fn session_request(cookie: &'static str) -> Request {
        Request::builder().uri("/api/repos/status").header(header::COOKIE, cookie)
            .header(header::AUTHORIZATION, "Bearer from-client").body(Body::empty()).unwrap()
    }

    #[test]
    fn only_a_request_with_a_session_makes_its_connection_a_signed_in_one() {
        let sessions = ForwardedSessions::default();
        let (connection, counts) = crate::public_serve::stranger();
        let strangers = || counts.lock().unwrap().unauthenticated_open();
        let mut refused = session_request("__Host-session=unknown");
        refused.extensions_mut().insert(connection.clone());
        assert!(matches!(authorize(&CookieSessions, &sessions, &mut refused), Err(StatusCode::UNAUTHORIZED)));
        assert_eq!(strangers(), 1);
        let mut let_in = session_request("__Host-session=one");
        let_in.extensions_mut().insert(connection);
        let _guard = authorize(&CookieSessions, &sessions, &mut let_in).unwrap();
        assert_eq!(strangers(), 0);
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
    fn client_credentials_are_removed_and_only_the_apps_routes_get_the_session() {
        let sessions = ForwardedSessions::default();
        for path in ["/api/apps/connect", "/api/apps/complete", "/apps/callback", "/api/repos/status"] {
            let mut req = session_request("__Host-session=one");
            *req.uri_mut() = path.parse().unwrap();
            let _guard = authorize(&CookieSessions, &sessions, &mut req).unwrap();
            assert!(req.headers().get(header::AUTHORIZATION).is_none());
            let session = req.extensions().get::<VerifiedSession>().map(|session| session.authorization().to_string());
            assert_eq!(session.as_deref(), path.starts_with("/api/apps/").then_some("Bearer held-on-node"), "{path}");
        }
        for path in ["/api/apps/complete", "/apps/callback"] {
            let mut stranger = session_request("__Host-session=unknown");
            *stranger.uri_mut() = path.parse().unwrap();
            assert!(matches!(authorize(&CookieSessions, &sessions, &mut stranger), Err(StatusCode::UNAUTHORIZED)), "{path}");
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
