//! HTTPS for `ragon web` with the node's own certificate (specs/DREAMFERENCE_AUTH.md §6).
//!
//! `ragon-admin` makes the node's CA and a server certificate signed by it in
//! `~/.local/share/dreamference/tls` (the gate's `ModelGateTls`); the gate on port 8000 and this
//! server serve the same certificate. One port serves both: the first byte of a connection tells a
//! TLS ClientHello (0x16, a handshake record) from plain HTTP. The CLI accepts plain HTTP only
//! from a direct loopback connection.

use std::io::{self, Read as _};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError, RwLock, TryLockError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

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

use crate::node_tls::{self, Clock};
use crate::public_cert::{MAX_PEM, Stamp, read_input, stamp};

/// The node's certificate files, under the home directory (`model_gate_tls.py`'s `TLS_DIR`).
pub const TLS_DIR: &str = ".local/share/dreamference/tls";
const SERVER_CERT: &str = "server.pem";
const SERVER_KEY: &str = "server.key";
/// The first byte of a TLS handshake record.
const HANDSHAKE_RECORD: u8 = 0x16;
/// How long a connection may stay silent before its first byte, and how long a handshake may take.
const SNIFF_TIMEOUT: Duration = Duration::from_secs(30);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long handshakes leave certificate files alone that could not be taken. Other files, and the
/// same ones once they changed, are looked at by the next handshake.
const CERTIFICATE_LOOK: Duration = Duration::from_secs(1);
/// The certificate and its key, in the order [`NodeCertificate`] has them.
const PAIR: [&str; 2] = [SERVER_CERT, SERVER_KEY];
/// Connections sorted but not yet taken by the server.
const BACKLOG: usize = 64;

/// The server's TLS configuration from `dir`, or None when the node has no certificate there.
pub fn load(dir: &Path) -> io::Result<Option<Arc<rustls::ServerConfig>>> {
    load_at(dir, &Clock::machine())
}

/// [`load`] with the clock the certificate's dates are held against.
pub(crate) fn load_at(dir: &Path, clock: &Clock) -> io::Result<Option<Arc<rustls::ServerConfig>>> {
    NodeCertificate::open(dir, clock)?.map(serve_with).transpose()
}

/// Load the LAN listener and identify its advertised DNS names covered by the current leaf.
pub(crate) fn load_lan(
    dir: &Path,
    lan_names: &[String],
    clock: &Clock,
) -> io::Result<(Arc<rustls::ServerConfig>, Vec<String>)> {
    use x509_parser::prelude::{FromDer, X509Certificate};

    let mut certificate = NodeCertificate::open(dir, clock)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "certificate or key is missing"))?;
    let invalid = |message| io::Error::new(io::ErrorKind::InvalidData, message);
    let pair = certificate.current();
    let (_, leaf) = X509Certificate::from_der(&pair.cert[0]).map_err(|_| invalid("invalid certificate"))?;
    // One that is not valid yet was made by this node before its clock went back: it still serves.
    if leaf.validity().not_after.timestamp() < clock.now().unix_timestamp() {
        return Err(invalid("certificate is expired"));
    }
    let dns_names = dns_names(&leaf)?;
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
    certificate.advertised = covered.clone();
    Ok((serve_with(certificate)?, covered))
}

/// Whether the leaf is within its dates now.
fn within(leaf: &x509_parser::certificate::X509Certificate<'_>, clock: &Clock) -> bool {
    x509_parser::time::ASN1Time::from_timestamp(clock.now().unix_timestamp())
        .is_ok_and(|now| leaf.validity().is_valid_at(now))
}

fn dns_names<'a>(leaf: &'a x509_parser::certificate::X509Certificate<'_>) -> io::Result<Vec<&'a str>> {
    use x509_parser::extensions::GeneralName;

    Ok(leaf.subject_alternative_name()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid certificate names"))?
        .into_iter()
        .flat_map(|san| &san.value.general_names)
        .filter_map(|name| match name {
            GeneralName::DNSName(name) => Some(*name),
            _ => None,
        })
        .collect())
}

fn serve_with(certificate: NodeCertificate) -> io::Result<Arc<rustls::ServerConfig>> {
    let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err.to_string()))?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(certificate));
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// The node's certificate, read again when a renewal or an enrollment replaced its files: a later
/// handshake gets the new leaf, a connection already open keeps the one it started with.
#[derive(Debug)]
struct NodeCertificate {
    dir: PathBuf,
    /// Where the links of somebody else's making led at start, for the chain and the key. A link
    /// that appears later, or leads elsewhere then, is not followed.
    linked: [Option<PathBuf>; 2],
    /// The DNS names the listener was announced with; a replacement must cover them all. Empty for
    /// a listener that announces none.
    advertised: Vec<String>,
    /// What handshakes present. Held only to copy or to swap the pointer, never while reading.
    pair: RwLock<Arc<rustls::sign::CertifiedKey>>,
    /// Held by the one handshake that looks at the files; the others do not wait for it and get the
    /// pair served until then.
    look: Mutex<Look>,
    clock: Clock,
}

/// The public key of the authority that signed the served leaf: None for somebody's own certificate,
/// Err when that authority could not be read.
type Authority = Result<Option<Vec<u8>>, String>;

/// A certificate and a key file, and their versions.
type Files = ([PathBuf; 2], [Stamp; 2]);

#[derive(Debug)]
struct Look {
    /// What the served pair was read from.
    seen: Files,
    /// What could not be taken since `at`.
    refused: Vec<Files>,
    at: Instant,
    /// What a set has to come from to be taken; only a restart changes the key.
    authority: Authority,
    /// What was reported as left alone because of its authority.
    warned: Vec<Files>,
}

impl NodeCertificate {
    /// None when the certificate or the key is missing.
    fn open(dir: &Path, clock: &Clock) -> io::Result<Option<Self>> {
        let linked = PAIR.map(|name| {
            let path = dir.join(name);
            (path.is_symlink() && !node_tls::is_alias(&path)).then(|| path.canonicalize().ok()).flatten()
        });
        let mut opened: Option<Self> = None;
        let mut failed = None;
        for files in candidates(dir, &linked).into_iter().filter(|files| files.iter().all(|file| file.is_file())) {
            let (pair, versions) = match Self::read(&files) {
                Ok(read) => read,
                Err(err) => {
                    failed.get_or_insert(err);
                    continue;
                }
            };
            let signed = node_tls::signed_in_its_generation(dir, &files[0], &pair.cert[0]);
            if signed == Ok(false) {
                failed.get_or_insert(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: was not issued by the node authority", files[0].display()),
                ));
                continue;
            }
            let look = Look {
                authority: node_tls::authority_key(dir, &files[0], &pair.cert[0]),
                seen: (files, versions),
                refused: Vec::new(),
                at: Instant::now(),
                warned: Vec::new(),
            };
            let certificate = Self {
                dir: dir.to_path_buf(),
                linked: linked.clone(),
                advertised: Vec::new(),
                pair: RwLock::new(Arc::new(pair)),
                look: Mutex::new(look),
                clock: clock.clone(),
            };
            // One whose authority cannot be read is taken only when there is no better one.
            if signed.is_ok() && certificate.in_dates(&certificate.served()) {
                return Ok(Some(certificate));
            }
            opened.get_or_insert(certificate);
        }
        match (opened, failed) {
            (None, Some(err)) => Err(err),
            (opened, _) => Ok(opened),
        }
    }

    /// The chain and its key with the versions of the two files they came from. An error when one
    /// is not a regular file, is past the size limit or unreadable, or the key is not the leaf's.
    fn read(files: &[PathBuf; 2]) -> io::Result<(rustls::sign::CertifiedKey, [Stamp; 2])> {
        let invalid = |err: &dyn std::fmt::Display| io::Error::new(io::ErrorKind::InvalidData, err.to_string());
        let (cert, cert_meta) = read_input(&files[0], false, MAX_PEM)?;
        let (key, key_meta) = read_input(&files[1], false, MAX_PEM)?;
        let chain = CertificateDer::pem_slice_iter(&cert)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| invalid(&err))?;
        if chain.is_empty() {
            return Err(invalid(&"empty certificate chain"));
        }
        let key = PrivateKeyDer::from_pem_slice(&key).map_err(|err| invalid(&err))?;
        let pair = rustls::sign::CertifiedKey::from_der(chain, key, &rustls::crypto::aws_lc_rs::default_provider())
            .map_err(|err| invalid(&err))?;
        Ok((pair, [stamp(&cert_meta)?, stamp(&key_meta)?]))
    }

    fn served(&self) -> Arc<rustls::sign::CertifiedKey> {
        self.pair.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn in_dates(&self, pair: &rustls::sign::CertifiedKey) -> bool {
        use x509_parser::prelude::{FromDer, X509Certificate};

        X509Certificate::from_der(&pair.cert[0]).is_ok_and(|(_, leaf)| within(&leaf, &self.clock))
    }

    fn covers_advertised(&self, pair: &rustls::sign::CertifiedKey) -> bool {
        use x509_parser::prelude::{FromDer, X509Certificate};

        self.advertised.is_empty()
            || X509Certificate::from_der(&pair.cert[0]).is_ok_and(|(_, leaf)| {
                dns_names(&leaf).is_ok_and(|dns_names| {
                    self.advertised.iter().all(|name| dns_names.iter().any(|dns| dns.eq_ignore_ascii_case(name)))
                })
            })
    }

    /// The authority to hold on to when `pair` from the file `path` is taken, or why it is not taken.
    fn same_authority(
        &self,
        held: &Authority,
        path: &Path,
        pair: &rustls::sign::CertifiedKey,
    ) -> Result<Option<Vec<u8>>, String> {
        let new = node_tls::authority_key(&self.dir, path, &pair.cert[0])
            .map_err(|err| format!("the authority of a new certificate cannot be read: {err}"))?;
        let (key, same) = match (held, new) {
            (Ok(None), new) => (new, true),
            (Ok(Some(key)), _) => (Some(key.clone()), node_tls::issued_under(&pair.cert[0], key)),
            (Err(_), Some(key)) => {
                let same = node_tls::issued_under(&self.served().cert[0], &key);
                (Some(key), same)
            }
            (Err(_), None) => (None, false),
        };
        if same { Ok(key) } else { Err(format!("{}: is from another authority", path.display())) }
    }

    /// The pair to serve now: every handshake asks whether other files are current. A pair that does
    /// not match (two files can be read between their two renames), is not from its generation's
    /// authority, is outside its dates or lacks an advertised name is left alone: the old pair stays
    /// and a later handshake tries again. So is one of another authority than the listener started
    /// with, since clients know that one, or of one that cannot be read; that is reported once. Only
    /// when the old pair is itself outside its dates do the generations before the current one count
    /// too, and a name may be lacking.
    fn current(&self) -> Arc<rustls::sign::CertifiedKey> {
        self.current_with(Self::read)
    }

    fn current_with(
        &self,
        read: impl Fn(&[PathBuf; 2]) -> io::Result<(rustls::sign::CertifiedKey, [Stamp; 2])>,
    ) -> Arc<rustls::sign::CertifiedKey> {
        let look = match self.look.try_lock() {
            Ok(look) => Some(look),
            Err(TryLockError::Poisoned(look)) => Some(look.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        };
        if let Some(mut look) = look {
            if look.at.elapsed() >= CERTIFICATE_LOOK {
                look.refused.clear();
                look.at = Instant::now();
            }
            let good = self.in_dates(&self.served());
            for files in candidates(&self.dir, &self.linked).into_iter().take(if good { 1 } else { usize::MAX }) {
                let Some(versions) = versions(&files) else { continue };
                let found = (files, versions);
                if look.seen == found || look.refused.contains(&found) {
                    continue;
                }
                if let Ok((pair, versions)) = read(&found.0)
                    && node_tls::signed_in_its_generation(&self.dir, &found.0[0], &pair.cert[0]) != Ok(false)
                    && self.in_dates(&pair)
                    && (!good || self.covers_advertised(&pair))
                {
                    match self.same_authority(&look.authority, &found.0[0], &pair) {
                        Ok(authority) => {
                            *self.pair.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(pair);
                            look.seen = (found.0, versions);
                            look.authority = Ok(authority);
                            break;
                        }
                        Err(why) if !look.warned.contains(&found) => {
                            eprintln!("ragon web: {why}; the certificate in use stays until a restart");
                            look.warned.push(found.clone());
                        }
                        Err(_) => {}
                    }
                }
                look.refused.push(found);
            }
        }
        self.served()
    }
}

/// The certificate and key files to read, best first: the two in the folder itself unless they are
/// the node writers' links into `current`, then the generations (node_tls.rs). The files of a
/// generation never change, so a pair read there is whole.
fn candidates(dir: &Path, linked: &[Option<PathBuf>; 2]) -> Vec<[PathBuf; 2]> {
    let current = node_tls::current_snapshot(dir);
    let alias = PAIR.map(|name| node_tls::is_alias(&dir.join(name)));
    let mut found = Vec::new();
    // The copies Windows has for links are refreshed one by one after the switch.
    if alias != [true, true] && !(node_tls::windows_form() && current.is_some()) {
        let file = |index: usize| {
            let path = dir.join(PAIR[index]);
            match (&current, &linked[index]) {
                (Some(current), _) if alias[index] => current.join(PAIR[index]),
                (_, Some(target)) if path.canonicalize().is_ok_and(|now| now == *target) => target.clone(),
                _ => path,
            }
        };
        found.push([file(0), file(1)]);
    }
    let generations = node_tls::snapshots(dir).into_iter().filter(|place| place != dir);
    found.extend(generations.map(|place| PAIR.map(|name| place.join(name))));
    found
}

/// The versions of two files; none while one of them is missing.
fn versions(files: &[PathBuf; 2]) -> Option<[Stamp; 2]> {
    let now = |file: &PathBuf| std::fs::symlink_metadata(file).and_then(|meta| stamp(&meta)).ok();
    Some([now(&files[0])?, now(&files[1])?])
}

impl rustls::server::ResolvesServerCert for NodeCertificate {
    fn resolve(&self, _hello: rustls::server::ClientHello<'_>) -> Option<Arc<rustls::sign::CertifiedKey>> {
        Some(self.current())
    }
}

/// A separate TLS identity for the desktop, selected by its SNI. Other TLS clients
/// keep the node certificate (or still have no HTTPS service when there is none).
pub const DESKTOP_TLS_NAME: &str = "ragon-desktop.localhost";

#[derive(Debug)]
struct DesktopCertificate {
    desktop: Arc<rustls::sign::CertifiedKey>,
    node: Option<Arc<dyn rustls::server::ResolvesServerCert>>,
}

impl rustls::server::ResolvesServerCert for DesktopCertificate {
    fn resolve(&self, hello: rustls::server::ClientHello<'_>) -> Option<Arc<rustls::sign::CertifiedKey>> {
        if hello.server_name() == Some(DESKTOP_TLS_NAME) {
            Some(self.desktop.clone())
        } else {
            self.node.as_ref()?.resolve(hello)
        }
    }
}

/// Creates a fresh identity each time web starts. Only the certificate is published
/// in the user's private server record; its private key stays in this process.
pub fn with_desktop_identity(
    node: Option<Arc<rustls::ServerConfig>>,
) -> io::Result<(Arc<rustls::ServerConfig>, String)> {
    let invalid = |err: &dyn std::fmt::Display| io::Error::other(err.to_string());
    let identity = rcgen::generate_simple_self_signed(vec![DESKTOP_TLS_NAME.to_owned()]).map_err(|err| invalid(&err))?;
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let desktop = rustls::sign::CertifiedKey::from_der(
        vec![identity.cert.der().clone()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(identity.signing_key.serialize_der()).into(),
        &provider,
    ).map_err(|err| invalid(&err))?;
    let resolver = Arc::new(DesktopCertificate {
        desktop: Arc::new(desktop),
        node: node.as_ref().map(|config| config.cert_resolver.clone()),
    });
    let config = match node {
        Some(config) => {
            let mut config = (*config).clone();
            config.cert_resolver = resolver;
            config
        }
        None => {
            let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
                .with_safe_default_protocol_versions()
                .map_err(|err| invalid(&err))?
                .with_no_client_auth()
                .with_cert_resolver(resolver);
            config.alpn_protocols = vec![b"http/1.1".to_vec()];
            config
        }
    };
    Ok((Arc::new(config), identity.cert.pem()))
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
        Self::with_lan_policy(listener, config, false)
    }

    pub(crate) fn with_lan_policy(
        mut listener: impl Listener<Io = TcpStream, Addr = SocketAddr>,
        config: Arc<rustls::ServerConfig>,
        require_lan_tls: bool,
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
                    if let Some(io) = sort(stream, &acceptor, require_lan_tls && !peer.ip().to_canonical().is_loopback()).await {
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
async fn sort(stream: TcpStream, acceptor: &TlsAcceptor, require_tls: bool) -> Option<Io> {
    let mut first = [0u8; 1];
    match tokio::time::timeout(SNIFF_TIMEOUT, stream.peek(&mut first)).await {
        Ok(Ok(1..)) => {}
        _ => return None,
    }
    if first[0] != HANDSHAKE_RECORD {
        return (!require_tls).then_some(Io::Plain(stream));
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

/// Whether the request's own connection was TLS, put in its extensions by the listener.
#[derive(Clone, Copy, Debug)]
pub struct Encrypted(pub bool);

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
/// Inspects the public listener leaf, distinguishing an absent certificate from an
/// unreadable or malformed PEM chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListenerCertificate {
    Absent,
    Invalid,
    Available {
        leaf_fingerprint: String,
        chain_len: usize,
    },
}

fn generation_listener_leaf(
    dir: &crate::public_cert::InputDirectory,
    name: &str,
) -> io::Result<std::fs::File> {
    if name.len() != 32 || !name.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err(io::Error::other("invalid TLS generation name"));
    }
    dir.subdirectory("generations")?
        .subdirectory(name)?
        .regular(SERVER_CERT, false)
}

fn listener_leaf(dir: &Path) -> io::Result<std::fs::File> {
    use crate::public_cert::InputDirectory;
    let root = InputDirectory::open(dir)?;
    let cert = dir.join(SERVER_CERT);
    let current = dir.join("current");

    if std::fs::symlink_metadata(&cert).is_ok_and(|meta| meta.is_symlink()) {
        if std::fs::read_link(&cert)?.as_os_str() != "current/server.pem" {
            return Err(io::Error::other("unexpected TLS compatibility link"));
        }
        let target = std::fs::read_link(&current)
            .map_err(|error| io::Error::other(format!("unusable TLS pointer: {error}")))?;
        let name = target.file_name().and_then(|part| part.to_str()).unwrap_or("");
        if target.as_os_str() != Path::new("generations").join(name).as_os_str() {
            return Err(io::Error::other("unexpected TLS generation link"));
        }
        return generation_listener_leaf(&root, name)
            .map_err(|error| io::Error::other(format!("unusable TLS generation: {error}")));
    }

    // A regular current pointer is the link-free form for Windows.
    if std::fs::symlink_metadata(&current).is_ok_and(|meta| meta.is_file()) {
        let mut pointer = String::new();
        root.regular("current", false)?
            .take(34)
            .read_to_string(&mut pointer)?;
        let name = pointer.strip_suffix('\n').unwrap_or(&pointer);
        return generation_listener_leaf(&root, name)
            .map_err(|error| io::Error::other(format!("unusable TLS generation: {error}")));
    }
    root.regular(SERVER_CERT, false)
}

pub fn read_listener_certificate(dir: &Path) -> ListenerCertificate {
    let file = match listener_leaf(dir) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return ListenerCertificate::Absent;
        }
        Err(_) => return ListenerCertificate::Invalid,
    };
    let iter = CertificateDer::pem_reader_iter(file);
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
        request.extensions_mut().insert(Encrypted(peer.tls));
        if let Some(local) = peer.interface {
            request.extensions_mut().insert(crate::admin::Interface(local.ip()));
        }
    }
    request
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node_tls::tests::{Served, WINDOWS_FORM, copy_folder, ends, flatten, leaf_of, serial};

    #[tokio::test]
    async fn lan_listener_uses_replaced_leaf_on_later_handshake() {
        let fixture = tempfile::tempdir().unwrap();
        let dir = fixture.path();
        let names = ["first.local".to_owned(), "second.local".to_owned()];
        crate::node_tls::ensure(dir, "first", &names[..1]).unwrap();
        let (config, covered) = load_lan(dir, &names, &Clock::machine()).unwrap();
        assert_eq!(covered, names[..1]);

        let tcp = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = tcp.local_addr().unwrap();
        let mut listener = SniffingListener::with_lan_policy(tcp, config, true).unwrap();
        let service = tokio::spawn(async move {
            loop {
                drop(listener.accept().await);
            }
        });

        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from_pem_file(dir.join(crate::node_tls::CA_CERT)).unwrap()).unwrap();
        let mut client = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions().unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        client.resumption = rustls::client::Resumption::disabled();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(client));
        let leaf = async |name: &'static str| {
            let stream = TcpStream::connect(address).await.unwrap();
            connector.connect(name.try_into().unwrap(), stream).await
                .map(|stream| stream.get_ref().1.peer_certificates().unwrap()[0].clone())
        };

        let old_leaf = leaf("first.local").await.unwrap();
        let old_cert = std::fs::read(dir.join(SERVER_CERT)).unwrap();
        assert!(crate::node_tls::ensure(dir, "first", &names).unwrap());
        flatten(dir);
        let new_cert = std::fs::read(dir.join(SERVER_CERT)).unwrap();
        let expected = CertificateDer::from_pem_slice(&new_cert).unwrap();
        assert_ne!(expected, old_leaf);

        // Model the interval between publishing the new key and its matching leaf.
        std::fs::write(dir.join(SERVER_CERT), old_cert).unwrap();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(leaf("first.local").await.unwrap(), old_leaf);
        std::fs::write(dir.join(SERVER_CERT), new_cert).unwrap();

        let replacement = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(cert) = leaf("second.local").await {
                    break cert;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await;
        service.abort();
        assert_eq!(replacement.expect("the live LAN listener did not offer the replacement leaf"), expected);
    }

    /// A folder with the node's certificate for `first.local`, and its leaf.
    fn node_folder() -> (tempfile::TempDir, CertificateDer<'static>) {
        let fixture = tempfile::tempdir().unwrap();
        crate::node_tls::ensure(fixture.path(), "first", &["first.local".to_owned()]).unwrap();
        flatten(fixture.path());
        let leaf = CertificateDer::from_pem_file(fixture.path().join(SERVER_CERT)).unwrap();
        (fixture, leaf)
    }

    /// Until the next handshake looks at the files again.
    fn until_the_next_look() {
        std::thread::sleep(CERTIFICATE_LOOK + Duration::from_millis(100));
    }

    /// The leaf a handshake would get now; None when it is still waiting after five seconds.
    fn leaf_in_time(certificate: &Arc<NodeCertificate>) -> Option<CertificateDer<'static>> {
        let (send, answer) = std::sync::mpsc::channel();
        let certificate = certificate.clone();
        std::thread::spawn(move || send.send(certificate.current().cert[0].clone()));
        answer.recv_timeout(Duration::from_secs(5)).ok()
    }

    #[test]
    fn the_old_leaf_is_served_while_another_handshake_reads_the_new_files() {
        let (fixture, old) = node_folder();
        let certificate = Arc::new(NodeCertificate::open(fixture.path(), &Clock::machine()).unwrap().unwrap());
        let names = ["first.local".to_owned(), "second.local".to_owned()];
        assert!(crate::node_tls::ensure(fixture.path(), "first", &names).unwrap());
        let new = CertificateDer::from_pem_file(fixture.path().join(SERVER_CERT)).unwrap();
        until_the_next_look();

        let (reading, started) = std::sync::mpsc::channel();
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let slow = certificate.clone();
        let reader = std::thread::spawn(move || {
            slow.current_with(|files| {
                reading.send(()).unwrap();
                let _ = wait.recv();
                NodeCertificate::read(files)
            })
        });
        started.recv_timeout(Duration::from_secs(5)).expect("nobody reads the replaced files");
        let meanwhile = leaf_in_time(&certificate);
        drop(release);
        assert_eq!(reader.join().unwrap().cert[0], new);
        assert_eq!(meanwhile.expect("a handshake waited for the other one's read"), old);
        assert_eq!(certificate.current().cert[0], new);
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_or_a_link_in_place_of_the_leaf_keeps_the_old_leaf() {
        use std::os::unix::ffi::OsStrExt;

        let (fixture, old) = node_folder();
        let certificate = Arc::new(NodeCertificate::open(fixture.path(), &Clock::machine()).unwrap().unwrap());
        let cert = fixture.path().join(SERVER_CERT);
        let pipe = std::ffi::CString::new(cert.as_os_str().as_bytes()).unwrap();
        std::fs::remove_file(&cert).unwrap();
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        until_the_next_look();
        let with_pipe = leaf_in_time(&certificate);
        // Lets a reader that did open the pipe go, so a failure ends the test instead of hanging it.
        let writer = std::fs::OpenOptions::new().read(true).write(true).open(&cert).unwrap();

        std::fs::remove_file(&cert).unwrap();
        let names = ["first.local".to_owned(), "second.local".to_owned()];
        assert!(crate::node_tls::ensure(fixture.path(), "first", &names).unwrap());
        flatten(fixture.path());
        let new = CertificateDer::from_pem_file(&cert).unwrap();
        let elsewhere = fixture.path().join("elsewhere.pem");
        std::fs::rename(&cert, &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &cert).unwrap();
        drop(writer);
        until_the_next_look();
        let with_link = leaf_in_time(&certificate);

        std::fs::rename(&elsewhere, &cert).unwrap();
        until_the_next_look();
        assert_eq!(with_pipe.expect("a pipe held up the handshake"), old);
        assert_eq!(with_link.expect("a link held up the handshake"), old);
        assert_eq!(leaf_in_time(&certificate).unwrap(), new, "the plain file is taken again");
    }

    #[test]
    fn files_past_the_size_limit_keep_the_old_leaf() {
        for name in [SERVER_CERT, SERVER_KEY] {
            let (fixture, old) = node_folder();
            let certificate = Arc::new(NodeCertificate::open(fixture.path(), &Clock::machine()).unwrap().unwrap());
            let names = ["first.local".to_owned(), "second.local".to_owned()];
            assert!(crate::node_tls::ensure(fixture.path(), "first", &names).unwrap());
            flatten(fixture.path());
            let good = std::fs::read(fixture.path().join(name)).unwrap();
            let mut long = good.clone();
            long.resize(good.len() + 300 * 1024, b'\n');
            std::fs::write(fixture.path().join(name), long).unwrap();
            until_the_next_look();
            assert_eq!(leaf_in_time(&certificate).unwrap(), old, "{name}");
            std::fs::write(fixture.path().join(name), good).unwrap();
            until_the_next_look();
            assert_ne!(leaf_in_time(&certificate).unwrap(), old, "{name}");
        }
    }

    #[tokio::test]
    async fn a_replaced_leaf_without_the_advertised_names_is_not_taken() {
        let (fixture, old) = node_folder();
        let dir = fixture.path();
        let (config, covered) = load_lan(dir, &["first.local".to_owned()], &Clock::machine()).unwrap();
        assert!(covered.contains(&"first.local".to_owned()));
        let generic = NodeCertificate::open(dir, &Clock::machine()).unwrap().unwrap();
        let tcp = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = tcp.local_addr().unwrap();
        let mut listener = SniffingListener::with_lan_policy(tcp, config, true).unwrap();
        let service = tokio::spawn(async move {
            loop {
                drop(listener.accept().await);
            }
        });
        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from_pem_file(dir.join(crate::node_tls::CA_CERT)).unwrap()).unwrap();
        let mut client = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions().unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        client.resumption = rustls::client::Resumption::disabled();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(client));

        // A sound pair of the same authority, for another name only.
        assert!(crate::node_tls::ensure(dir, "other", &["other.local".to_owned()]).unwrap());
        let other = CertificateDer::from_pem_file(dir.join(SERVER_CERT)).unwrap();
        tokio::time::sleep(CERTIFICATE_LOOK + Duration::from_millis(100)).await;
        let stream = TcpStream::connect(address).await.unwrap();
        let served = connector.connect("first.local".try_into().unwrap(), stream).await
            .map(|stream| stream.get_ref().1.peer_certificates().unwrap()[0].clone());
        service.abort();
        assert_eq!(generic.current().cert[0], other, "a listener that advertises no names takes any sound pair");
        assert_eq!(served.expect("the advertised name is no longer covered"), old);
    }

    /// CT-5: what was opened before the change goes on, and the next connection gets the new one.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stream_opened_before_the_renewal_goes_on() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let served = Served::start().await;
        let mut stream = served.connect().await.unwrap();
        let old = leaf_of(&stream);
        let mut echoed = async |text: &[u8]| {
            stream.write_all(text).await.unwrap();
            stream.flush().await.unwrap();
            let mut back = vec![0; text.len()];
            stream.read_exact(&mut back).await.unwrap();
            assert_eq!(back, text);
        };
        echoed(b"before").await;
        served.time.advance(time::Duration::days(800));
        let new = served.renewed(&old).await;
        assert_ne!(serial(&new), serial(&old));
        echoed(b"after the change").await;
        served.time.advance(time::Duration::days(30));
        echoed(b"after the end of the old one").await;
    }

    /// CT-5: the first full handshake after the switch shows the new pair, however short before it
    /// another one saw the old pair.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn the_first_handshake_after_the_switch_shows_the_new_pair() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let served = Served::start().await;
        let dir = served.folder.path();
        let mut stream = served.connect().await.unwrap();
        // A whole new generation is ready, so that only the switch lies between the two handshakes.
        let elsewhere = tempfile::tempdir().unwrap();
        crate::node_tls::tests::copy_folder(dir, elsewhere.path());
        let mut names = crate::node_tls::certified_names(dir);
        names.push("second.local".to_owned());
        crate::node_tls::ensure_at(elsewhere.path(), "pc", &|| names.clone(), &served.time.clock()).unwrap();
        let new = CertificateDer::from_pem_file(elsewhere.path().join(SERVER_CERT)).unwrap();
        let generation = std::fs::read_link(elsewhere.path().join("current")).unwrap();
        crate::node_tls::tests::copy_folder(&elsewhere.path().join(&generation), &dir.join(&generation));
        let next = dir.join("next");
        std::os::unix::fs::symlink(&generation, &next).unwrap();

        let before = leaf_of(&served.connect().await.unwrap());
        assert_eq!(before, leaf_of(&stream));
        std::fs::rename(&next, dir.join("current")).unwrap();
        let after = leaf_of(&served.connect().await.unwrap());
        assert_ne!(new, before);
        assert_eq!(after, new, "the first handshake after the switch shows the old pair");

        stream.write_all(b"still open").await.unwrap();
        stream.flush().await.unwrap();
        let mut back = [0; 10];
        stream.read_exact(&mut back).await.unwrap();
        assert_eq!(&back, b"still open");
    }

    /// A half-restored folder: the current generation has this node's authority, but the leaf and key
    /// of another node with the same names. No client of this node would take it.
    #[cfg(unix)]
    #[test]
    fn a_generation_whose_leaf_another_authority_signed_is_not_served() {
        let names = ["first.local".to_owned(), "second.local".to_owned()];
        let stranger = tempfile::tempdir().unwrap();
        crate::node_tls::ensure(stranger.path(), "first", &names).unwrap();
        for windows in [false, true] {
            crate::node_tls::tests::WINDOWS_FORM.set(windows);
            let fixture = tempfile::tempdir().unwrap();
            let dir = fixture.path();
            let shown = |certificate: &NodeCertificate| certificate.current().cert[0].clone();
            crate::node_tls::ensure(dir, "first", &names[..1]).unwrap();
            let running = NodeCertificate::open(dir, &Clock::machine()).unwrap().unwrap();
            let old = shown(&running);

            assert!(crate::node_tls::ensure(dir, "first", &names).unwrap());
            let current = crate::node_tls::current_snapshot(dir).unwrap();
            let own = PAIR.map(|name| std::fs::read(current.join(name)).unwrap());
            for name in PAIR {
                std::fs::copy(stranger.path().join(name), current.join(name)).unwrap();
            }
            until_the_next_look();
            assert_eq!(shown(&running), old, "windows form: {windows}, running");
            let started = NodeCertificate::open(dir, &Clock::machine()).unwrap().unwrap();
            assert_eq!(shown(&started), old, "windows form: {windows}, started");

            // The renewal as it was made, by the same authority, is taken.
            for (name, data) in PAIR.iter().zip(&own) {
                std::fs::write(current.join(name), data).unwrap();
            }
            until_the_next_look();
            let new = CertificateDer::from_pem_slice(&own[0]).unwrap();
            assert_ne!(new, old);
            assert_eq!([shown(&running), shown(&started)], [new.clone(), new], "windows form: {windows}");

            // With no generation before it there is nothing to serve.
            std::fs::remove_file(current.join("previous")).unwrap();
            for name in PAIR {
                std::fs::copy(stranger.path().join(name), current.join(name)).unwrap();
            }
            assert!(NodeCertificate::open(dir, &Clock::machine()).is_err(), "windows form: {windows}");
        }
        crate::node_tls::tests::WINDOWS_FORM.set(false);
    }

    /// Makes the current generation of `from` the current one of `dir`, as a restore or a writer does.
    #[cfg(unix)]
    fn take_generation(from: &Path, dir: &Path) {
        let generation = crate::node_tls::current_snapshot(from).unwrap();
        let name = generation.file_name().unwrap().to_str().unwrap();
        copy_folder(&generation, &dir.join("generations").join(name));
        let next = dir.join("next");
        if WINDOWS_FORM.get() {
            std::fs::write(&next, format!("{name}\n")).unwrap();
        } else {
            std::os::unix::fs::symlink(Path::new("generations").join(name), &next).unwrap();
        }
        std::fs::rename(next, dir.join("current")).unwrap();
    }

    /// What `ragon web` says about the node's authority while the named test of this module runs. The
    /// test gets a process of its own, for that is where its words can be read.
    fn said_by(test: &str) -> Vec<String> {
        let name = format!("{}::{test}", module_path!().split_once("::").unwrap().1);
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args([&name, "--exact", "--nocapture", "--test-threads=1"])
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&run.stdout).contains("running 1 test"), "{name} did not run");
        String::from_utf8_lossy(&run.stderr).lines()
            .filter(|line| line.starts_with("ragon web: ") && line.contains("authority"))
            .map(str::to_owned)
            .collect()
    }

    /// CR-6: the folder of a running server gets the whole set of another node with the same names.
    /// Every client was given this node's authority, so only a restart takes the other one.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_set_of_another_authority_waits_for_a_restart() {
        let served = Served::start().await;
        let (dir, ca) = (served.folder.path(), served.ca());
        let old = leaf_of(&served.connect().await.unwrap());
        let stranger = tempfile::tempdir().unwrap();
        let names = crate::node_tls::certified_names(dir);
        crate::node_tls::ensure_at(stranger.path(), "pc", &|| names.clone(), &served.time.clock()).unwrap();
        take_generation(stranger.path(), dir);
        let foreign = CertificateDer::from_pem_file(dir.join(SERVER_CERT)).unwrap();
        assert_ne!(served.ca(), ca);
        for look in 0..4 {
            let shown = served.connect_trusting(&ca).await.map(|stream| leaf_of(&stream));
            assert_eq!(shown.expect("a client of this node is locked out"), old, "look {look}");
            tokio::time::sleep(CERTIFICATE_LOOK + Duration::from_millis(100)).await;
        }
        let started = NodeCertificate::open(dir, &served.time.clock()).unwrap().unwrap();
        assert_eq!(started.current().cert[0], foreign, "a restart takes what is there");
    }

    /// CR-6: the next generation's authority cannot be read, so nobody can tell whose it is.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_set_whose_authority_cannot_be_read_waits() {
        let served = Served::start().await;
        let (dir, ca) = (served.folder.path(), served.ca());
        let old = leaf_of(&served.connect().await.unwrap());
        let elsewhere = tempfile::tempdir().unwrap();
        copy_folder(dir, elsewhere.path());
        let mut names = crate::node_tls::certified_names(dir);
        names.push("second.local".to_owned());
        crate::node_tls::ensure_at(elsewhere.path(), "pc", &|| names.clone(), &served.time.clock()).unwrap();
        let renewed = crate::node_tls::current_snapshot(elsewhere.path()).unwrap();
        let authority = std::fs::read(renewed.join(crate::node_tls::CA_CERT)).unwrap();
        std::fs::write(renewed.join(crate::node_tls::CA_CERT), "not a certificate").unwrap();
        take_generation(elsewhere.path(), dir);
        for look in 0..4 {
            let shown = served.connect_trusting(&ca).await.map(|stream| leaf_of(&stream));
            assert_eq!(shown.unwrap(), old, "look {look}");
            tokio::time::sleep(CERTIFICATE_LOOK + Duration::from_millis(100)).await;
        }
        std::fs::write(dir.join("current").join(crate::node_tls::CA_CERT), authority).unwrap();
        let new = CertificateDer::from_pem_file(dir.join(SERVER_CERT)).unwrap();
        assert_ne!(new, old);
        assert_eq!(leaf_of(&served.connect_trusting(&ca).await.unwrap()), new, "the authority can be read again");
    }

    #[cfg(unix)]
    #[test]
    fn a_set_that_has_to_wait_is_reported_once() {
        let (foreign, unreadable) = std::thread::scope(|scope| {
            let foreign = scope.spawn(|| said_by("a_set_of_another_authority_waits_for_a_restart"));
            let unreadable = scope.spawn(|| said_by("a_set_whose_authority_cannot_be_read_waits"));
            (foreign.join().unwrap(), unreadable.join().unwrap())
        });
        assert_eq!((foreign.len(), unreadable.len()), (1, 1), "{foreign:?} {unreadable:?}");
        assert!(foreign[0].contains("restart"), "{foreign:?}");
    }

    /// CR-2, CR-6: a new leaf, and then the authority issued again with its key, need no restart.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_renewed_authority_with_the_same_key_needs_no_restart() {
        let served = Served::start().await;
        let key = || std::fs::read(served.folder.path().join(crate::node_tls::CA_KEY)).unwrap();
        let (first_ca, first_key) = (served.ca(), key());
        let first = leaf_of(&served.connect().await.unwrap());
        served.time.set(ends(&first_ca) - time::Duration::days(870));
        let second = served.renewed(&first).await;
        assert_eq!(served.ca(), first_ca);
        // The second leaf is still good when the authority is issued again.
        served.time.advance(time::Duration::days(15));
        served.renewed(&second).await;
        assert_ne!(served.ca(), first_ca);
        assert_eq!(key(), first_key);
    }

    /// The other forms of the folder: the one Windows has, and the files without generations.
    #[cfg(unix)]
    #[test]
    fn every_form_of_the_folder_keeps_the_authority_of_the_start() {
        let names = ["first.local".to_owned(), "second.local".to_owned()];
        for form in ["links", "windows", "flat"] {
            WINDOWS_FORM.set(form == "windows");
            let (fixture, stranger, next) =
                (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let dir = fixture.path();
            crate::node_tls::ensure(dir, "first", &names[..1]).unwrap();
            crate::node_tls::ensure(stranger.path(), "first", &names[..1]).unwrap();
            copy_folder(dir, next.path());
            crate::node_tls::ensure(next.path(), "first", &names).unwrap();
            let replace = |from: &Path| {
                if form == "flat" {
                    flatten(from);
                    copy_folder(from, dir);
                } else {
                    take_generation(from, dir);
                }
            };
            if form == "flat" {
                flatten(dir);
            }
            let leaf = |store: &Path| CertificateDer::from_pem_file(store.join(SERVER_CERT)).unwrap();
            let (old, foreign, new) = (leaf(dir), leaf(stranger.path()), leaf(next.path()));
            let running = NodeCertificate::open(dir, &Clock::machine()).unwrap().unwrap();
            replace(stranger.path());
            assert_eq!(running.current().cert[0], old, "{form}: another authority");
            let started = NodeCertificate::open(dir, &Clock::machine()).unwrap().unwrap();
            assert_eq!(started.current().cert[0], foreign, "{form}: a restart");
            replace(next.path());
            assert_eq!(running.current().cert[0], new, "{form}: the same authority");
            assert_eq!(started.current().cert[0], foreign, "{form}: started with the other one");
        }
        WINDOWS_FORM.set(false);
    }

    /// A server that had to start without a readable authority holds on to the one of its leaf.
    #[cfg(unix)]
    #[test]
    fn a_start_without_a_readable_authority_keeps_the_one_of_its_leaf() {
        let names = ["first.local".to_owned(), "second.local".to_owned()];
        let (fixture, stranger, next) =
            (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = fixture.path();
        crate::node_tls::ensure(dir, "first", &names[..1]).unwrap();
        crate::node_tls::ensure(stranger.path(), "first", &names[..1]).unwrap();
        copy_folder(dir, next.path());
        crate::node_tls::ensure(next.path(), "first", &names).unwrap();
        std::fs::write(dir.join("current").join(crate::node_tls::CA_CERT), "not a certificate").unwrap();
        let running = NodeCertificate::open(dir, &Clock::machine()).unwrap().unwrap();
        let old = running.current().cert[0].clone();
        take_generation(stranger.path(), dir);
        assert_eq!(running.current().cert[0], old, "another authority");
        take_generation(next.path(), dir);
        let new = CertificateDer::from_pem_file(dir.join(SERVER_CERT)).unwrap();
        assert_ne!(new, old);
        assert_eq!(running.current().cert[0], new, "the same authority");
    }

    /// Certificate and key come from the generation that is current at the look, in both forms of the
    /// folder; links of somebody else's making that appear in place of the files lead nowhere.
    #[cfg(unix)]
    #[test]
    fn a_later_generation_is_served_whole_and_a_later_foreign_link_is_not() {
        use std::os::unix::fs::symlink;

        let issued = || {
            let store = tempfile::tempdir().unwrap();
            crate::node_tls::ensure(store.path(), "first", &["first.local".to_owned()]).unwrap();
            store
        };
        let (first, second, foreign) = (issued(), tempfile::tempdir().unwrap(), issued());
        // The next certificate of the same authority.
        copy_folder(first.path(), second.path());
        let names = ["first.local".to_owned(), "second.local".to_owned()];
        assert!(crate::node_tls::ensure(second.path(), "first", &names).unwrap());
        let leaf = |store: &Path| CertificateDer::from_pem_file(store.join(SERVER_CERT)).unwrap();
        for windows in [false, true] {
            crate::node_tls::tests::WINDOWS_FORM.set(windows);
            let fixture = tempfile::tempdir().unwrap();
            let dir = fixture.path();
            // What a writer leaves when it is cut right after its switch: Windows' copies are then
            // still those of the generation before.
            let publish = |store: &Path, name: &str| {
                let generation = dir.join("generations").join(name);
                std::fs::create_dir_all(&generation).unwrap();
                for file in [crate::node_tls::CA_CERT, "ca.key", SERVER_CERT, SERVER_KEY] {
                    std::fs::copy(store.join(file), generation.join(file)).unwrap();
                    if windows && !dir.join(file).exists() {
                        std::fs::copy(store.join(file), dir.join(file)).unwrap();
                    } else if !windows && !dir.join(file).is_symlink() {
                        symlink(Path::new("current").join(file), dir.join(file)).unwrap();
                    }
                }
                let next = dir.join("next");
                if windows {
                    std::fs::write(&next, format!("{name}\n")).unwrap();
                } else {
                    symlink(Path::new("generations").join(name), &next).unwrap();
                }
                std::fs::rename(next, dir.join("current")).unwrap();
            };
            publish(first.path(), "0123456789abcdef0123456789abcdef");
            let certificate = NodeCertificate::open(dir, &Clock::machine()).unwrap().unwrap();
            let served = || {
                until_the_next_look();
                let pair = certificate.current();
                // Of one generation: the key signs for the certificate.
                pair.keys_match().unwrap();
                pair.cert[0].clone()
            };
            assert_eq!(served(), leaf(first.path()), "windows form: {windows}");
            publish(second.path(), "fedcba9876543210fedcba9876543210");
            assert_eq!(served(), leaf(second.path()), "windows form: {windows}");
            for name in [SERVER_CERT, SERVER_KEY] {
                std::fs::remove_file(dir.join(name)).unwrap();
                symlink(foreign.path().join(name), dir.join(name)).unwrap();
            }
            assert_eq!(served(), leaf(second.path()), "windows form: {windows}");
        }
        crate::node_tls::tests::WINDOWS_FORM.set(false);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_look_that_waits_for_the_lock_holds_up_no_handshake() {
        let served = Served::start().await;
        let old = leaf_of(&served.connect().await.unwrap());
        let held = crate::node_tls::lock_generation(served.folder.path()).unwrap();
        served.time.advance(time::Duration::days(800));
        for _ in 0..5 {
            tokio::time::sleep(CERTIFICATE_LOOK / 2).await;
            let stream = tokio::time::timeout(Duration::from_secs(5), served.connect()).await
                .expect("a handshake waited for the look").unwrap();
            assert_eq!(leaf_of(&stream), old);
        }
        drop(held);
        served.renewed(&old).await;
    }

    #[cfg(unix)]
    #[test]
    fn listener_certificate_only_follows_the_committed_generation_alias() {
        use std::os::unix::fs::symlink;

        let fixture = tempfile::tempdir().unwrap();
        let dir = fixture.path();
        let relative = Path::new("generations/0123456789abcdef0123456789abcdef");
        let snapshot = dir.join(relative);
        std::fs::create_dir_all(&snapshot).unwrap();
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let pem = cert.cert.pem();
        std::fs::write(snapshot.join(SERVER_CERT), &pem).unwrap();
        symlink(relative, dir.join("current")).unwrap();
        let alias = dir.join(SERVER_CERT);
        symlink("current/server.pem", &alias).unwrap();
        assert!(matches!(
            read_listener_certificate(dir),
            ListenerCertificate::Available { chain_len: 1, .. }
        ));

        std::fs::remove_file(&alias).unwrap();
        symlink(relative.join(SERVER_CERT), &alias).unwrap();
        assert_eq!(read_listener_certificate(dir), ListenerCertificate::Invalid);
        std::fs::remove_file(&alias).unwrap();
        symlink("current/server.pem", &alias).unwrap();
        std::fs::remove_file(dir.join("current")).unwrap();
        symlink(&snapshot, dir.join("current")).unwrap();
        assert_eq!(read_listener_certificate(dir), ListenerCertificate::Invalid);
        std::fs::remove_file(dir.join("current")).unwrap();
        symlink(relative, dir.join("current")).unwrap();
        std::fs::rename(snapshot.join(SERVER_CERT), dir.join("other.pem")).unwrap();
        symlink(dir.join("other.pem"), snapshot.join(SERVER_CERT)).unwrap();
        assert_eq!(read_listener_certificate(dir), ListenerCertificate::Invalid);
    }

    #[test]
    fn listener_certificate_reads_a_link_free_generation() {
        let fixture = tempfile::tempdir().unwrap();
        let dir = fixture.path();
        let name = "0123456789abcdef0123456789abcdef";
        let snapshot = dir.join("generations").join(name);
        std::fs::create_dir_all(&snapshot).unwrap();
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        std::fs::write(snapshot.join(SERVER_CERT), cert.cert.pem()).unwrap();
        std::fs::write(dir.join("current"), format!("{name}\n")).unwrap();
        assert!(matches!(
            read_listener_certificate(dir),
            ListenerCertificate::Available { chain_len: 1, .. }
        ));

        std::fs::write(dir.join("current"), format!("generations/{name}\n")).unwrap();
        assert_eq!(read_listener_certificate(dir), ListenerCertificate::Invalid);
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
