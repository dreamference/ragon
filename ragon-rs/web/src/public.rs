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
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;
use axum::serve::{IncomingStream, Listener};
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

/// Reads exactly one PROXY v2 header from `stream`, never a byte beyond it.
pub async fn read_proxy_header<S: tokio::io::AsyncRead + Unpin>(stream: &mut S) -> Option<SocketAddr> {
    let work = async {
        let mut prefix = [0u8; 16];
        stream.read_exact(&mut prefix).await.ok()?;
        let len = proxy_prefix(&prefix).ok()?;
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).await.ok()?;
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
    pub fn new(listener: TcpListener, config: Arc<rustls::ServerConfig>) -> io::Result<Self> {
        Self::with_sources(listener, config, Arc::new(is_route_source))
    }

    /// As `new`, with the set of source addresses the route may connect from.
    pub fn with_sources(
        listener: TcpListener,
        config: Arc<rustls::ServerConfig>,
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
                let (sorted, acceptor) = (sorted.clone(), acceptor.clone());
                tokio::spawn(async move {
                    let Some(client) = read_proxy_header(&mut stream).await else {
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

/// The public page's own sign-in (PW-28 to PW-31, a later row): the only credential the public
/// listener accepts. A paired device's cookie and this machine's own session cookie are NOT
/// credentials here (PW-59); `ragon web open`'s link is for loopback.
pub trait PublicAuth: Send + Sync {
    /// The account the request's live public session belongs to (its `__Host-` cookie and the rest
    /// of PW-29 to PW-32), or None. Fail closed: None whenever unsure.
    fn account(&self, headers: &HeaderMap) -> Option<String>;

    /// The per-account caps the relay counts sockets and running turns against (PUBLIC_WEB §8).
    fn caps(&self) -> Arc<dyn crate::public_relay::Caps>;
}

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

/// No public sign-in exists: nobody is signed in.
pub struct NoSignIn;

impl PublicAuth for NoSignIn {
    fn account(&self, _headers: &HeaderMap) -> Option<String> {
        None
    }

    fn caps(&self) -> Arc<dyn crate::public_relay::Caps> {
        Arc::new(NoCaps)
    }
}

/// The one route a visitor reaches without a session: the connector's return (its `state` is the
/// credential, `apps_connect`).
fn session_exempt(method: &Method, path: &str) -> bool {
    *method == Method::GET && path == "/apps/callback"
}

/// The public credential check. Everything that is not exempt needs `auth`; then the client's own
/// `Cookie` header is dropped (a LAN session or device cookie must never reach the shared routes
/// on the internet's word) and the node's internal session is presented in its place, so the
/// shared routes run exactly as they do for the LAN page.
async fn credential(
    state: Arc<(Arc<dyn PublicAuth>, String)>,
    mut request: Request,
    next: Next,
) -> Response {
    request.extensions_mut().insert(FromPublic);
    if session_exempt(request.method(), request.uri().path()) {
        request.headers_mut().remove(header::COOKIE);
        return next.run(request).await;
    }
    let Some(name) = state.0.account(request.headers()).filter(|name| !name.trim().is_empty()) else {
        return Response::builder().status(StatusCode::UNAUTHORIZED).body(Body::empty()).unwrap_or_default();
    };
    present(&mut request, name, state.0.caps(), &state.1);
    next.run(request).await
}

/// Puts the verified account in the extensions, drops the client's own `Cookie` header and
/// presents the node's internal session in its place.
fn present(request: &mut Request, name: String, caps: Arc<dyn crate::public_relay::Caps>, internal: &str) {
    request.extensions_mut().insert(PublicAccount { name, caps });
    request.headers_mut().remove(header::COOKIE);
    if let Ok(value) = HeaderValue::from_str(&format!("{}={}", crate::auth::SESSION_COOKIE, internal)) {
        request.headers_mut().insert(header::COOKIE, value);
    }
}

/// The credential of the signed-in application: the sign-in layer (`public_signin::router`) has
/// already checked the session (standing, token, password change, rate), and its `PublicSession`
/// names the account. A request that reaches here without one is refused.
async fn credential_signed_in(state: Arc<(Arc<crate::public_signin::Service>, String)>, mut request: Request, next: Next) -> Response {
    request.extensions_mut().insert(FromPublic);
    let name = request.extensions().get::<crate::public_signin::PublicSession>().map(|session| session.0.account.clone()).filter(|name| !name.trim().is_empty());
    let Some(name) = name else {
        return Response::builder().status(StatusCode::UNAUTHORIZED).body(Body::empty()).unwrap_or_default();
    };
    present(&mut request, name, state.0.clone(), &state.1);
    next.run(request).await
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
    let state = Arc::new((auth, server.mint_internal_session()));
    let app = crate::server::router(server.clone()).merge(crate::apps_connect::routes(server, connect)).layer(
        axum::middleware::from_fn(move |request: Request, next: Next| {
            let state = state.clone();
            async move { credential(state, request, next).await }
        }),
    );
    Ok(public_router(config, app))
}

/// The public listener's application with the verified sign-in service in front (PW-28 to PW-32,
/// PW-60): `/auth/login` is open, every other route needs a live session of `service` with its
/// token on anything that changes state, and the account of that session is what the relay binds
/// a socket to. Only the connector's return (`apps_connect::callback_route`) needs no session.
/// The transport checks of `public_router` run in front of all of it.
pub fn signed_in_app(
    server: Arc<crate::server::Server>,
    config: PublicConfig,
    connect: Arc<crate::apps_connect::ConnectState>,
    service: Arc<crate::public_signin::Service>,
) -> Result<Router, WiringError> {
    if !server.addresses.host_ok(Some(config.name())) {
        return Err(WiringError::NameNotServed);
    }
    let state = Arc::new((service.clone(), server.mint_internal_session()));
    let protected = crate::server::router(server.clone()).merge(crate::apps_connect::connect_route(server, connect.clone())).layer(axum::middleware::from_fn({
        let state = state.clone();
        move |request: Request, next: Next| {
            let state = state.clone();
            async move { credential_signed_in(state, request, next).await }
        }
    }));
    let exempt = crate::apps_connect::callback_route(connect).layer(axum::middleware::from_fn(|mut request: Request, next: Next| async move {
        // Only the GET of the connector's return is open; any other method on the path is
        // answered as every other sessionless request is (PW-34).
        if !session_exempt(request.method(), request.uri().path()) {
            return Response::builder().status(StatusCode::UNAUTHORIZED).body(Body::empty()).unwrap_or_default();
        }
        request.extensions_mut().insert(FromPublic);
        request.headers_mut().remove(header::COOKIE);
        next.run(request).await
    }));
    Ok(public_router(config, crate::public_signin::router(service, protected).merge(exempt)))
}

fn refuse() -> Response {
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
        refuse()
    } else if needs_origin(request.method(), request.headers()) && !origin_ok(&config, request.headers()) {
        refuse()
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
    }
    response
}

/// Serves `router` (from `public_router`) on `listener` until `shutdown` resolves.
pub async fn serve_public(
    listener: PublicListener,
    router: Router,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let app = router.into_make_service_with_connect_info::<ClientAddr>();
    axum::serve(listener, app).with_graceful_shutdown(shutdown).await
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
