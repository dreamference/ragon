//! HTTPS for `ragon web` with the node's own certificate (specs/DREAMFERENCE_AUTH.md §6).
//!
//! `ragon-admin` makes the node's CA and a server certificate signed by it in
//! `~/.local/share/dreamference/tls` (the gate's `ModelGateTls`); the gate on port 8000 and this
//! server serve the same certificate. One port serves both: the first byte of a connection tells a
//! TLS ClientHello (0x16, a handshake record) from plain HTTP. The LAN web listener accepts
//! plain HTTP only from a loopback peer and requires a certificate before binding.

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
/// The first byte of a TLS handshake record.
const HANDSHAKE_RECORD: u8 = 0x16;
/// How long a connection may stay silent before its first byte, and how long a handshake may take.
const SNIFF_TIMEOUT: Duration = Duration::from_secs(30);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// Connections sorted but not yet taken by the server.
const BACKLOG: usize = 64;

/// The server's TLS configuration from `dir`, or None when the node has no certificate there.
pub fn load(dir: &Path) -> io::Result<Option<Arc<rustls::ServerConfig>>> {
    Ok(load_with_leaf(dir)?.map(|(config, _)| config))
}

/// Load the LAN listener and identify its advertised DNS names covered by the current leaf.
pub(crate) fn load_lan(
    dir: &Path,
    lan_names: &[String],
) -> io::Result<(Arc<rustls::ServerConfig>, Vec<String>)> {
    use x509_parser::{extensions::GeneralName, prelude::{FromDer, X509Certificate}};

    let (config, leaf) = load_with_leaf(dir)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "certificate or key is missing"))?;
    let invalid = |message| io::Error::new(io::ErrorKind::InvalidData, message);
    let (_, leaf) = X509Certificate::from_der(leaf.as_ref()).map_err(|_| invalid("invalid certificate"))?;
    if !leaf.validity().is_valid() {
        return Err(invalid("certificate is expired or not yet valid"));
    }
    let dns_names: Vec<_> = leaf.subject_alternative_name()
        .map_err(|_| invalid("invalid certificate names"))?
        .into_iter()
        .flat_map(|san| &san.value.general_names)
        .filter_map(|name| match name {
            GeneralName::DNSName(name) => Some(*name),
            _ => None,
        })
        .collect();
    let mut covered: Vec<_> = lan_names.iter()
        .filter(|name| name.parse::<std::net::IpAddr>().is_err()
            && !name.eq_ignore_ascii_case("localhost")
            && dns_names.iter().any(|dns| dns.eq_ignore_ascii_case(name)))
        .cloned()
        .collect();
    if covered.is_empty() {
        return Err(invalid("certificate covers none of the node's LAN names"));
    }
    if dns_names.iter().any(|name| name.eq_ignore_ascii_case("localhost")) {
        covered.push("localhost".into());
    }
    Ok((config, covered))
}

fn load_with_leaf(dir: &Path) -> io::Result<Option<(Arc<rustls::ServerConfig>, CertificateDer<'static>)>> {
    let (cert, key) = (dir.join(SERVER_CERT), dir.join(SERVER_KEY));
    if !cert.is_file() || !key.is_file() {
        return Ok(None);
    }
    let invalid = |err: &dyn std::fmt::Display| io::Error::new(io::ErrorKind::InvalidData, err.to_string());
    let chain = CertificateDer::pem_file_iter(&cert)
        .map_err(|err| invalid(&err))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| invalid(&err))?;
    let leaf = chain.first().cloned().ok_or_else(|| invalid(&"empty certificate chain"))?;
    let key = PrivateKeyDer::from_pem_file(&key).map_err(|err| invalid(&err))?;
    let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|err| invalid(&err))?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(|err| invalid(&err))?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Some((Arc::new(config), leaf)))
}

/// Refuse to serve protected LAN connections without a loaded certificate.
pub(crate) fn check_lan_https(require_lan_https: bool, config: Option<&Arc<rustls::ServerConfig>>) -> io::Result<()> {
    if require_lan_https && config.is_none() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "LAN web access requires a usable TLS certificate"));
    }
    Ok(())
}

/// A connection the server reads: plain HTTP or HTTPS.
pub enum Io {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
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
        Self::with_lan_https(listener, config, false)
    }

    pub(crate) fn with_lan_https(
        mut listener: impl Listener<Io = TcpStream, Addr = SocketAddr>,
        config: Arc<rustls::ServerConfig>,
        require_lan_https: bool,
    ) -> io::Result<Self> {
        let local = listener.local_addr()?;
        let acceptor = TlsAcceptor::from(config);
        let (sorted, ready) = mpsc::channel(BACKLOG);
        let accepting = tokio::spawn(async move {
            loop {
                let (stream, peer) = listener.accept().await;
                if sorted.is_closed() {
                    return;
                }
                let (sorted, acceptor) = (sorted.clone(), acceptor.clone());
                tokio::spawn(async move {
                    if let Some(io) = sort(stream, &acceptor, peer, require_lan_https).await {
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
async fn sort(
    stream: TcpStream,
    acceptor: &TlsAcceptor,
    peer: SocketAddr,
    require_lan_https: bool,
) -> Option<Io> {
    let mut first = [0u8; 1];
    match tokio::time::timeout(SNIFF_TIMEOUT, stream.peek(&mut first)).await {
        Ok(Ok(1..)) => {}
        _ => return None,
    }
    if first[0] != HANDSHAKE_RECORD {
        // Use the accepted socket's peer, never Host, Origin or forwarded headers.
        return (!require_lan_https || peer.ip().to_canonical().is_loopback()).then_some(Io::Plain(stream));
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

/// The peer's address for the router, as `ConnectInfo<SocketAddr>` gives it on a plain listener.
#[derive(Clone, Copy, Debug)]
pub struct Peer {
    pub address: SocketAddr,
    pub interface: Option<SocketAddr>,
    pub tls: bool,
}

impl axum::extract::connect_info::Connected<IncomingStream<'_, TcpListener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, TcpListener>) -> Self {
        Self { address: *stream.remote_addr(), interface: stream.io().local_addr().ok(), tls: false }
    }
}

impl axum::extract::connect_info::Connected<IncomingStream<'_, SniffingListener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, SniffingListener>) -> Self {
        let interface = match stream.io() {
            Io::Plain(stream) => stream.local_addr(),
            Io::Tls(stream) => stream.get_ref().0.local_addr(),
        };
        Self { address: *stream.remote_addr(), interface: interface.ok(), tls: matches!(stream.io(), Io::Tls(_)) }
    }
}

/// Read-only metadata of the node's local listener certificate (`server.pem` in `dir`).
///
/// Inspects only `server.pem` (never `server.key`) and rejects symlinks, distinguishing an absent
/// certificate from an unreadable or malformed PEM chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListenerCertificate {
    Absent,
    Invalid,
    Available {
        leaf_fingerprint: String,
        chain_len: usize,
    },
}

pub fn read_listener_certificate(dir: &Path) -> ListenerCertificate {
    let cert = dir.join(SERVER_CERT);
    match std::fs::symlink_metadata(&cert) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return ListenerCertificate::Invalid,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return ListenerCertificate::Absent,
        Err(_) => return ListenerCertificate::Invalid,
    }
    let Ok(iter) = CertificateDer::pem_file_iter(&cert) else {
        return ListenerCertificate::Invalid;
    };
    let Ok(chain) = iter.collect::<Result<Vec<_>, _>>() else {
        return ListenerCertificate::Invalid;
    };
    let Some(leaf) = chain.first() else {
        return ListenerCertificate::Invalid;
    };
    let digest = <sha2::Sha256 as sha2::Digest>::digest(leaf.as_ref());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    ListenerCertificate::Available {
        leaf_fingerprint: hex,
        chain_len: chain.len(),
    }
}

/// Copies the peer's address into the `ConnectInfo<SocketAddr>` a plain listener would give.
pub async fn peer_as_socket_addr(mut request: Request) -> Request {
    if let Some(ConnectInfo(peer)) = request.extensions().get::<ConnectInfo<Peer>>().copied() {
        request.extensions_mut().insert(ConnectInfo(peer.address));
        if let Some(local) = peer.interface {
            request.extensions_mut().insert(crate::admin::Interface(local.ip()));
        }
    }
    request
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lan_https_keeps_password_requests_off_plain_lan_connections() {
        use tokio::io::AsyncWriteExt;

        let leaf = rcgen::generate_simple_self_signed(vec!["fixture.local".into()]).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let server = rustls::ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions().unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf.cert.der().clone()],
                PrivateKeyDer::Pkcs8(leaf.signing_key.serialize_der().into()),
            ).unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(server));
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        // Keep every real socket on loopback. Supply a fixture LAN peer to the classifier.
        let lan_peer = SocketAddr::from(([192, 0, 2, 1], 12345));
        let mapped_lan_peer = SocketAddr::from((std::net::Ipv4Addr::new(192, 0, 2, 1).to_ipv6_mapped(), 12345));
        let mapped_loopback = SocketAddr::from((std::net::Ipv4Addr::LOCALHOST.to_ipv6_mapped(), 12345));
        for (require_lan_https, peer, allows_plain) in [
            (false, lan_peer, true),
            (true, lan_peer, false),
            (true, mapped_lan_peer, false),
            (true, mapped_loopback, true),
        ] {
            for path in ["/", "/api/auth/login", "/ragon/v1/account/token", "/oauth/token"] {
                let mut client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
                let (stream, _) = listener.accept().await.unwrap();
                let request = format!("POST {path} HTTP/1.1\r\nHost: fixture.local\r\nX-Forwarded-Proto: https\r\n\r\n");
                client.write_all(request.as_bytes()).await.unwrap();
                let io = sort(stream, &acceptor, peer, require_lan_https).await;
                assert_eq!(matches!(io, Some(Io::Plain(_))), allows_plain, "{path} from {peer}");
            }
        }

        let mut roots = rustls::RootCertStore::empty();
        roots.add(leaf.cert.der().clone()).unwrap();
        let client = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions().unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(client));
        let tcp = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (stream, _) = listener.accept().await.unwrap();
        let (accepted, connected) = tokio::join!(
            sort(stream, &acceptor, lan_peer, true),
            connector.connect("fixture.local".try_into().unwrap(), tcp),
        );
        assert!(connected.is_ok());
        assert!(matches!(accepted, Some(Io::Tls(_))));
    }

    #[test]
    fn listener_certificate_distinguishes_absent_invalid_and_available_without_key() {
        let dir = std::env::temp_dir().join(format!("ragon-tls-meta-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        assert_eq!(read_listener_certificate(&dir), ListenerCertificate::Absent);

        std::fs::write(dir.join(SERVER_CERT), "not-a-pem").unwrap();
        assert_eq!(read_listener_certificate(&dir), ListenerCertificate::Invalid);

        let key = rcgen::KeyPair::generate().unwrap();
        let params = rcgen::CertificateParams::new(vec!["localhost".to_string()]).unwrap();
        let cert = params.self_signed(&key).unwrap();
        let expected = {
            let digest = <sha2::Sha256 as sha2::Digest>::digest(cert.der().as_ref());
            digest.iter().map(|b| format!("{b:02x}")).collect::<String>()
        };
        std::fs::write(dir.join(SERVER_CERT), cert.pem()).unwrap();
        // `server.key` is absent on purpose: metadata inspection never opens private keys.
        assert_eq!(
            read_listener_certificate(&dir),
            ListenerCertificate::Available {
                leaf_fingerprint: expected,
                chain_len: 1,
            }
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
