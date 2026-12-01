//! HTTPS for `ragon web` with the node's own certificate (specs/DREAMFERENCE_AUTH.md §6).
//!
//! `ragon-admin` makes the node's CA and a server certificate signed by it in
//! `~/.local/share/dreamference/tls` (the gate's `ModelGateTls`); the gate on port 8000 and this
//! server serve the same certificate. One port serves both: the first byte of a connection tells a
//! TLS ClientHello (0x16, a handshake record) from plain HTTP, which stays served in 0.9.9 as on the
//! gate. Without the files the server is plain HTTP, exactly as before.

use std::io;
use std::net::SocketAddr;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::extract::ConnectInfo;
use axum::extract::Request;
use axum::serve::{IncomingStream, Listener};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

/// The node's certificate files, under the home directory (`model_gate_tls.py`'s `TLS_DIR`).
pub const TLS_DIR: &str = ".local/share/dreamference/tls";
const SERVER_CERT: &str = "server.pem";
const SERVER_KEY: &str = "server.key";
/// The certificate `ragon web` presents for the node's overlay names, signed by the per-node web CA
/// (`remote_web_certificate_authority.py`, specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §16.4.4).
const WEB_CERT: &str = "web-server.pem";
const WEB_KEY: &str = "web-server.key";
/// The overlay's domain, which every honest node's overlay names sit under.
const OVERLAY_DOMAIN: &str = "netbird.selfhosted";
/// The first byte of a TLS handshake record.
const HANDSHAKE_RECORD: u8 = 0x16;
/// How long a connection may stay silent before its first byte, and how long a handshake may take.
const SNIFF_TIMEOUT: Duration = Duration::from_secs(30);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// Connections sorted but not yet taken by the server.
const BACKLOG: usize = 64;

/// Whether an SNI name is one of a node's overlay names (`ragon-<id>.<domain>` or the legacy
/// `mightling-<id>.<domain>`), the only names the web CA's certificate is presented for.
pub fn is_overlay_name(sni: &str) -> bool {
    let name = sni.to_ascii_lowercase();
    let name = name.strip_suffix('.').unwrap_or(&name);
    (name.starts_with("ragon-") || name.starts_with("mightling-"))
        && name.strip_suffix(OVERLAY_DOMAIN).is_some_and(|stem| stem.ends_with('.') && !stem.trim_end_matches('.').contains('.'))
}

/// Whether an address is in the overlay's range (RFC 6598, 100.64.0.0/10).
pub fn in_overlay_range(ip: std::net::IpAddr) -> bool {
    match ip.to_canonical() {
        std::net::IpAddr::V4(v4) => v4.octets()[0] == 100 && v4.octets()[1] & 0xc0 == 0x40,
        std::net::IpAddr::V6(_) => false,
    }
}

/// Picks the certificate by SNI: the web CA's for an overlay name, the node's own (gate CA) for
/// everything else. The gate CA has no name constraints, so it is never used for an overlay name
/// when a web certificate exists; without one an overlay name gets the gate's, as before.
#[derive(Debug)]
struct Sni {
    gate: Arc<rustls::sign::CertifiedKey>,
    web: Option<Arc<rustls::sign::CertifiedKey>>,
}

impl rustls::server::ResolvesServerCert for Sni {
    fn resolve(&self, hello: rustls::server::ClientHello<'_>) -> Option<Arc<rustls::sign::CertifiedKey>> {
        match (hello.server_name(), &self.web) {
            (Some(name), Some(web)) if is_overlay_name(name) => Some(web.clone()),
            _ => Some(self.gate.clone()),
        }
    }
}

fn certified(cert: &Path, key: &Path, provider: &rustls::crypto::CryptoProvider) -> io::Result<Arc<rustls::sign::CertifiedKey>> {
    let invalid = |err: &dyn std::fmt::Display| io::Error::new(io::ErrorKind::InvalidData, err.to_string());
    let chain = CertificateDer::pem_file_iter(cert)
        .map_err(|err| invalid(&err))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| invalid(&err))?;
    let key = PrivateKeyDer::from_pem_file(key).map_err(|err| invalid(&err))?;
    rustls::sign::CertifiedKey::from_der(chain, key, provider).map(Arc::new).map_err(|err| invalid(&err))
}

/// The server's TLS configuration from `dir`, or None when the node has no certificate there.
pub fn load(dir: &Path) -> io::Result<Option<Arc<rustls::ServerConfig>>> {
    let (cert, key) = (dir.join(SERVER_CERT), dir.join(SERVER_KEY));
    if !cert.is_file() || !key.is_file() {
        return Ok(None);
    }
    let invalid = |err: &dyn std::fmt::Display| io::Error::new(io::ErrorKind::InvalidData, err.to_string());
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let gate = certified(&cert, &key, &provider)?;
    let (web_cert, web_key) = (dir.join(WEB_CERT), dir.join(WEB_KEY));
    let web = if web_cert.is_file() && web_key.is_file() {
        // A bad web certificate must not drop the node to plain HTTP: the overlay names then get
        // the gate's certificate (which a browser rejects), and the LAN keeps working.
        certified(&web_cert, &web_key, &provider).map_err(|err| eprintln!("ragon web: the overlay certificate is unusable: {err}")).ok()
    } else {
        None
    };
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| invalid(&err))?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(Sni { gate, web }));
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Some(Arc::new(config)))
}

/// A connection the server reads: plain HTTP or HTTPS.
pub enum Io {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl Io {
    /// The address this connection came in on.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        match self {
            Io::Plain(stream) => stream.local_addr(),
            Io::Tls(stream) => stream.get_ref().0.local_addr(),
        }
    }
}

impl AsyncRead for Io {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Io::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Io::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Io {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Io::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Io::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Io::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Io::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Io::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Io::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }
}

/// A listener that hands the server each connection after its first byte has said what it is.
///
/// Sorting and handshakes run in their own tasks, so a silent client or a broken handshake holds
/// up no other connection; the accept loop ends when the listener is dropped.
pub struct SniffingListener {
    ready: mpsc::Receiver<(Io, SocketAddr)>,
    local: SocketAddr,
    accepting: tokio::task::JoinHandle<()>,
}

impl SniffingListener {
    pub fn new(listener: TcpListener, config: Arc<rustls::ServerConfig>) -> io::Result<Self> {
        let local = listener.local_addr()?;
        let acceptor = TlsAcceptor::from(config);
        let (sorted, ready) = mpsc::channel(BACKLOG);
        let accepting = tokio::spawn(async move {
            loop {
                let (stream, peer) = match listener.accept().await {
                    Ok(accepted) => accepted,
                    Err(_) => {
                        // Out of descriptors, or a connection reset before it was taken: as axum does.
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        continue;
                    }
                };
                if sorted.is_closed() {
                    return;
                }
                let (sorted, acceptor) = (sorted.clone(), acceptor.clone());
                tokio::spawn(async move {
                    if let Some(io) = sort(stream, &acceptor).await {
                        let _ = sorted.send((io, peer)).await;
                    }
                });
            }
        });
        Ok(Self { ready, local, accepting })
    }
}

impl Drop for SniffingListener {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

/// The connection as plain HTTP or after its handshake; None if it closed, stayed silent or failed.
async fn sort(stream: TcpStream, acceptor: &TlsAcceptor) -> Option<Io> {
    let mut first = [0u8; 1];
    match tokio::time::timeout(SNIFF_TIMEOUT, stream.peek(&mut first)).await {
        Ok(Ok(1..)) => {}
        _ => return None,
    }
    if first[0] != HANDSHAKE_RECORD {
        // No plain HTTP on the overlay interface (§16.4.4): a connection that came in on an overlay
        // address and did not start a handshake is closed, whatever it asks for.
        if stream.local_addr().is_ok_and(|local| in_overlay_range(local.ip())) {
            return None;
        }
        return Some(Io::Plain(stream));
    }
    match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
        Ok(Ok(tls)) => Some(Io::Tls(Box::new(tls))),
        _ => None,
    }
}

impl Listener for SniffingListener {
    type Io = Io;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.ready.recv().await {
            Some(connection) => connection,
            // The accept loop never ends while the listener lives.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.local)
    }
}

/// The peer's address for the router, as `ConnectInfo<SocketAddr>` gives it on a plain listener,
/// and whether the connection came in on an overlay address.
#[derive(Clone, Copy, Debug)]
pub struct Peer(pub SocketAddr, pub bool);

impl axum::extract::connect_info::Connected<IncomingStream<'_, SniffingListener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, SniffingListener>) -> Self {
        let overlay = stream.io().local_addr().is_ok_and(|local| in_overlay_range(local.ip()));
        Peer(*stream.remote_addr(), overlay)
    }
}

/// On a connection that came in over the overlay: `Strict-Transport-Security`, and `Secure` on every
/// cookie the response sets (§16.4.4), so the pairing cookie never travels in the clear.
pub async fn overlay_hardening(request: Request, next: axum::middleware::Next) -> axum::response::Response {
    let overlay = request.extensions().get::<ConnectInfo<Peer>>().is_some_and(|ConnectInfo(peer)| peer.1);
    let mut response = next.run(request).await;
    if overlay {
        use axum::http::{HeaderValue, header};
        response.headers_mut().insert(header::STRICT_TRANSPORT_SECURITY, HeaderValue::from_static("max-age=31536000"));
        let cookies: Vec<HeaderValue> = response.headers().get_all(header::SET_COOKIE).iter().cloned().collect();
        response.headers_mut().remove(header::SET_COOKIE);
        for cookie in cookies {
            let mut bytes = cookie.as_bytes().to_vec();
            if !String::from_utf8_lossy(&bytes).to_ascii_lowercase().contains("; secure") {
                bytes.extend_from_slice(b"; Secure");
            }
            if let Ok(value) = HeaderValue::from_bytes(&bytes) {
                response.headers_mut().append(header::SET_COOKIE, value);
            }
        }
    }
    response
}

/// Copies the peer's address into the `ConnectInfo<SocketAddr>` a plain listener would give.
pub async fn peer_as_socket_addr(mut request: Request) -> Request {
    if let Some(ConnectInfo(Peer(addr, _))) = request.extensions().get::<ConnectInfo<Peer>>().copied() {
        request.extensions_mut().insert(ConnectInfo(addr));
    }
    request
}
