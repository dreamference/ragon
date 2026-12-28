//! The hooks listener (specs/DREAMFERENCE_RAGON_MESSENGERS_KAKAO_WECHAT.md §4, row KW6).
//!
//! Inside `ragon chat serve`, on `127.0.0.1:<port>` (default 3110), rustls with the `hooks`
//! certificate that `ragon-admin remote hooks on` put in the remote-access folder. It serves exactly
//! one path, `POST /kakao/<path secret>`; everything else is closed with one fixed 404. It fails
//! closed:
//!
//! - nothing is bound unless the settings, the certificate, the key and a private path secret are
//!   all present and well formed ([`HooksConfig::load`]);
//! - the path secret is compared in constant time, and a wrong path, a wrong method and a malformed
//!   request all get the same bytes, without reading a body;
//! - the body is read by its declared length, never beyond 64 KiB, and a request that uses chunked
//!   framing is refused (the cap is on bytes actually read);
//! - the whole request, handshake to reply, has one deadline of four seconds, whatever the handler
//!   does; a handler that is late or absent gets the fixed 404;
//! - the certificate files are re-read when they change, so a renewal needs no restart;
//! - the listener logs no path, secret or body.
//!
//! What the Kakao adapter does with a body (KW7) is behind [`Handler`]; [`refuse_all`] is the
//! default. [`gate`] is the rule of §4's exposure paragraph: the configured `bot.id` and a paired
//! `botUserKey`.

use std::fs;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio_rustls::TlsAcceptor;

#[cfg(windows)]
mod windows;

/// The default port on the node's loopback; the tunnel's second `-R` forwards to it.
pub const DEFAULT_PORT: u16 = 3110;
/// The one path prefix; the secret follows it.
pub const PATH_PREFIX: &str = "/kakao/";
/// Request bodies over this many bytes are refused.
pub const MAX_BODY: usize = 64 * 1024;
/// Request line and headers together.
const MAX_HEAD: usize = 8 * 1024;
/// One request, from accept to reply.
pub const DEADLINE: Duration = Duration::from_secs(4);
/// What is kept back for writing the reply when a handler runs late.
const WRITE_MARGIN: Duration = Duration::from_millis(500);
/// Connections served at once; further ones are dropped at accept.
const MAX_CONNECTIONS: usize = 64;
/// The settings, certificate, key and secret, under the remote-access folder.
pub const SETTINGS_FILE: &str = "hooks.json";
pub const CERT_FILE: &str = "hooks_cert.pem";
pub const KEY_FILE: &str = "hooks_key.pem";
pub const SECRET_FILE: &str = "hooks_secret";
/// 32 random bytes in unpadded base64url.
const SECRET_LEN: usize = 43;

pub(crate) const MEDIA_PREFIX: &str = "/kakao-media/";
const MEDIA_TOKEN_LEN: usize = 64;
const MEDIA_WRITE: Duration = Duration::from_secs(30);
const MAX_MEDIA_WRITES: usize = 4;

const NOT_FOUND: &[u8] = b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const TOO_LARGE: &[u8] = b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

/// The remote-access folder under a user's home.
pub fn folder(home: &Path) -> PathBuf {
    home.join(".config/dreamference/remote")
}

/// Where the listener is and what it presents.
#[derive(Clone)]
pub struct HooksConfig {
    pub port: u16,
    pub cert: PathBuf,
    pub key: PathBuf,
    secret: String,
    pub(crate) media_origin: Option<String>,
}

/// Prints everything but the secret, so a `{:?}` in a log line or a failed assertion never shows it.
impl std::fmt::Debug for HooksConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HooksConfig").field("port", &self.port).field("cert", &self.cert).field("key", &self.key).field("secret", &"<redacted>").finish()
    }
}

impl HooksConfig {
    /// A config with an explicit secret (tests; the loader checks the file's permissions).
    pub fn new(port: u16, cert: PathBuf, key: PathBuf, secret: &str) -> Option<Self> {
        valid_secret(secret).then(|| Self { port, cert, key, secret: secret.to_string(), media_origin: None })
    }

    /// The path the skill URL ends in (`/kakao/<secret>`), for `ragon chat kakao setup` to print once
    /// on a terminal. The secret is never logged.
    pub fn skill_path(&self) -> String {
        format!("/kakao/{}", self.secret)
    }

    /// The listener's configuration under `home`, or None unless everything is present and well
    /// formed: `hooks.json` with a port, the certificate and key files, and a path secret in a
    /// file that no other user can read. None means: open no socket.
    pub fn load(home: &Path) -> Option<Self> {
        let dir = folder(home);
        let settings = ragon_web_server::admin::wire_json::value(&read_file(&dir.join(SETTINGS_FILE), 4096, false)?)?;
        if settings.get("enabled").and_then(serde_json::Value::as_bool) != Some(true) {
            return None;
        }
        let port = u16::try_from(settings.get("port")?.as_u64()?).ok().filter(|port| *port >= 1024)?;
        let cert = dir.join(CERT_FILE);
        let key = dir.join(KEY_FILE);
        if !cert.is_file() || !key.is_file() {
            return None;
        }
        let secret_path = dir.join(SECRET_FILE);
        let secret = read_regular(&secret_path, SECRET_LEN + 2, true)
            .map_err(|err| {
                if cfg!(windows) {
                    eprintln!("Remote hooks: {err}");
                }
            })
            .ok()?;
        let mut config = Self::new(port, cert, key, std::str::from_utf8(&secret).ok()?.trim())?;
        config.media_origin = settings.get("name").and_then(serde_json::Value::as_str)
            .filter(|host| valid_media_host(host)).map(|host| format!("https://{host}"));
        Some(config)
    }
}

/// The port the box answers the hooks name on (haproxy's public TLS port).
pub const PUBLIC_PORT: u16 = 443;

/// What the public handshake of the hooks name shows against the node's current certificate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leaf {
    /// The handshake presents the node's current leaf.
    Current,
    /// It presents another certificate: not the one the node holds (the box answers for another
    /// backend, a stale certificate is served, or something else answers the name).
    Other,
    /// Nothing answered the handshake in time.
    NoAnswer,
    /// The node holds no readable certificate for the name, so there is nothing to compare with.
    NoCertificate,
}

/// The hooks name `hooks.json` records while the listener is on, or None (off, unreadable, or a
/// name that is not a plain host name).
pub fn recorded_name(home: &Path) -> Option<String> {
    let settings = ragon_web_server::admin::wire_json::value(&read_file(&folder(home).join(SETTINGS_FILE), 4096, false)?)?;
    if settings.get("enabled").and_then(serde_json::Value::as_bool) != Some(true) {
        return None;
    }
    let name = settings.get("name")?.as_str()?;
    let plain = !name.is_empty() && name.len() <= 253 && name.contains('.') && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    plain.then(|| name.to_string())
}

/// How long the check waits for each of the connection and the handshake.
const LEAF_WAIT: Duration = Duration::from_secs(5);

/// Whether the TLS handshake at `address` (SNI `name`) presents the leaf in `node_cert` (the PEM the
/// listener serves). Nothing is sent after the handshake; the certificate is not trusted here, only
/// compared, and the handshake's signature is still checked, so the server must hold the leaf's key.
pub fn check_leaf(address: &str, name: &str, node_cert: &Path) -> Leaf {
    use std::net::ToSocketAddrs;
    let Some(expected) = read_file(node_cert, 256 * 1024, false)
        .and_then(|pem| CertificateDer::pem_slice_iter(&pem).next())
        .and_then(Result::ok)
    else {
        return Leaf::NoCertificate;
    };
    let Ok(server_name) = rustls::pki_types::ServerName::try_from(name.to_string()) else { return Leaf::NoAnswer };
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let Ok(builder) = rustls::ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions() else { return Leaf::NoAnswer };
    let config = builder.dangerous().with_custom_certificate_verifier(Arc::new(CompareOnly(provider))).with_no_client_auth();
    let Some(socket) = address.to_socket_addrs().ok().and_then(|mut addrs| addrs.next()) else { return Leaf::NoAnswer };
    let Ok(mut tcp) = std::net::TcpStream::connect_timeout(&socket, LEAF_WAIT) else { return Leaf::NoAnswer };
    let _ = tcp.set_read_timeout(Some(LEAF_WAIT));
    let _ = tcp.set_write_timeout(Some(LEAF_WAIT));
    let Ok(mut connection) = rustls::ClientConnection::new(Arc::new(config), server_name) else { return Leaf::NoAnswer };
    let started = Instant::now();
    while connection.is_handshaking() {
        if started.elapsed() > LEAF_WAIT * 2 || connection.complete_io(&mut tcp).is_err() {
            return Leaf::NoAnswer;
        }
    }
    match connection.peer_certificates().and_then(|chain| chain.first()) {
        Some(leaf) if leaf.as_ref() == expected.as_ref() => Leaf::Current,
        Some(_) => Leaf::Other,
        None => Leaf::NoAnswer,
    }
}

/// The line `ragon chat status` prints for a [`Leaf`].
pub fn leaf_line(name: &str, leaf: Leaf) -> String {
    match leaf {
        Leaf::Current => format!("Hooks: {name} presents the node's current certificate."),
        Leaf::Other => format!("Hooks: {name} presents a certificate that is not the node's current one (`ragon-admin remote hooks status`)."),
        Leaf::NoAnswer => format!("Hooks: nothing answers the TLS handshake on {name}:{PUBLIC_PORT}: is `ragon chat serve` running (`ragon chat start`)?"),
        Leaf::NoCertificate => format!("Hooks: the node has no certificate for {name} (`ragon-admin remote hooks status`)."),
    }
}

/// Takes any certificate and checks only that the handshake's signature is made by the leaf's key:
/// the caller compares the leaf itself. It carries no data, so trusting nothing here costs nothing.
#[derive(Debug)]
struct CompareOnly(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for CompareOnly {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn valid_media_host(host: &str) -> bool {
    host.len() <= 253 && host.contains('.') && host.bytes().any(|b| b.is_ascii_alphabetic())
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len()) && !label.starts_with('-') && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

pub(crate) fn read_file(path: &Path, limit: usize, private: bool) -> Option<Vec<u8>> {
    read_regular(path, limit, private).ok()
}

pub(crate) fn read_regular(path: &Path, limit: usize, private: bool) -> io::Result<Vec<u8>> {
    let result = read_regular_file(path, limit, private);
    #[cfg(windows)]
    if private {
        return result.map_err(|err| {
            io::Error::new(err.kind(), format!("invalid private file {}: {err}", path.display()))
        });
    }
    result
}

fn read_regular_file(path: &Path, limit: usize, private: bool) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 { return Err(io::Error::other("invalid private file")); }
    }
    #[cfg(windows)]
    if private {
        windows::check_private(&file)?;
    }
    #[cfg(not(any(unix, windows)))]
    let _ = private;
    if !meta.is_file() || meta.len() > limit as u64 { return Err(io::Error::other("invalid private file")); }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit { return Err(io::Error::other("file too large")); }
    Ok(bytes)
}

fn valid_secret(secret: &str) -> bool {
    secret.len() == SECRET_LEN && secret.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Equality that does not stop at the first difference. Lengths are compared first: they are not
/// secret (the secret's length is fixed).
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

// -- the certificate --------------------------------------------------------------------------

type Stamp = (Option<SystemTime>, Option<SystemTime>);

fn stamp(cert: &Path, key: &Path) -> Stamp {
    let modified = |path: &Path| fs::metadata(path).and_then(|meta| meta.modified()).ok();
    (modified(cert), modified(key))
}

fn load_certified_key(cert: &Path, key: &Path) -> Option<Arc<CertifiedKey>> {
    let pem = read_file(cert, 256 * 1024, false)?;
    let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&pem).collect::<Result<_, _>>().ok()?;
    if chain.is_empty() {
        return None;
    }
    let key = PrivateKeyDer::from_pem_slice(&read_file(key, 64 * 1024, false)?).ok()?;
    let signing = rustls::crypto::aws_lc_rs::sign::any_supported_type(&key).ok()?;
    Some(Arc::new(CertifiedKey::new(chain, signing)))
}

/// Presents the certificate in the files and re-reads them when either changes. A file that is
/// half written (a renewal in progress) leaves the last good certificate in place.
#[derive(Debug)]
pub(crate) struct ReloadingCertificate {
    cert: PathBuf,
    key: PathBuf,
    current: Mutex<(Stamp, Arc<CertifiedKey>)>,
}

impl ReloadingCertificate {
    pub(crate) fn new(cert: &Path, key: &Path) -> Option<Self> {
        let first = load_certified_key(cert, key)?;
        Some(Self { cert: cert.to_path_buf(), key: key.to_path_buf(), current: Mutex::new((stamp(cert, key), first)) })
    }
}

impl ResolvesServerCert for ReloadingCertificate {
    fn resolve(&self, _client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let mut current = self.current.lock().ok()?;
        let now = stamp(&self.cert, &self.key);
        if now != current.0 {
            if let Some(next) = load_certified_key(&self.cert, &self.key) {
                *current = (now, next);
            }
        }
        Some(current.1.clone())
    }
}

// -- the rule of §4 ---------------------------------------------------------------------------

/// What §4's exposure rule makes of a request body.
#[derive(Debug, PartialEq, Eq)]
pub enum Gate {
    /// Names the configured `bot.id` and a paired `botUserKey`.
    Pass,
    /// Names the configured `bot.id`; the user is not paired and the utterance is `/pair …`.
    Pair,
    /// Anything else: at most one fixed line, nothing acted on.
    Refuse,
}

/// Applies the rule. No configured `bot.id` refuses everything.
pub fn gate(body: &[u8], bot_id: Option<&str>, paired: &dyn Fn(&str) -> bool) -> Gate {
    let Some(configured) = bot_id.filter(|id| !id.is_empty()) else { return Gate::Refuse };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) else { return Gate::Refuse };
    let named = value.pointer("/bot/id").and_then(serde_json::Value::as_str);
    if named.is_none_or(|id| !constant_time_eq(id.as_bytes(), configured.as_bytes())) {
        return Gate::Refuse;
    }
    let Some(user) = value.pointer("/userRequest/user/id").and_then(serde_json::Value::as_str).filter(|id| !id.is_empty()) else {
        return Gate::Refuse;
    };
    if paired(user) {
        return Gate::Pass;
    }
    let utterance = value.pointer("/userRequest/utterance").and_then(serde_json::Value::as_str).unwrap_or("");
    if utterance.trim_start().starts_with("/pair") { Gate::Pair } else { Gate::Refuse }
}

// -- the listener -----------------------------------------------------------------------------

/// What the adapter answers to an accepted body: `Some(json)` is sent as 200, None is the fixed 404.
pub type Handler = Arc<dyn Fn(Vec<u8>) -> Pin<Box<dyn Future<Output = Option<Vec<u8>>> + Send>> + Send + Sync>;

/// One image served once: its sniffed type and its bytes.
pub struct MediaBody {
    pub mime: &'static str,
    pub bytes: Arc<Vec<u8>>,
}

/// Takes the image for a token, removing it: a second call for the same token must give None.
pub type MediaTake = Arc<dyn Fn(&str) -> Option<MediaBody> + Send + Sync>;

/// The handler until KW7: answers nothing.
pub fn refuse_all() -> Handler {
    Arc::new(|_| Box::pin(async { None }))
}

/// A running listener.
pub struct Hooks {
    pub address: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl Hooks {
    /// Stops accepting.
    pub fn stop(&self) {
        self.task.abort();
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Binds the loopback and serves. Fails (binds nothing) when the certificate or key does not load.
pub async fn start(config: HooksConfig, handler: Handler) -> io::Result<Hooks> {
    start_with_media(config, handler, None).await
}

/// [`start`] with the media route (KW8) when `media` is given; without it that path is a 404 too.
pub async fn start_with_media(config: HooksConfig, handler: Handler, media: Option<MediaTake>) -> io::Result<Hooks> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let resolver = ReloadingCertificate::new(&config.cert, &config.key)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "the hooks certificate or key does not load"))?;
    let tls = rustls::ServerConfig::builder().with_no_client_auth().with_cert_resolver(Arc::new(resolver));
    let acceptor = TlsAcceptor::from(Arc::new(tls));
    let listener = TcpListener::bind(("127.0.0.1", config.port))
        .await
        .map_err(|err| crate::listener_error(config.port, err))?;
    let address = listener.local_addr()?;
    let expected: Arc<str> = Arc::from(format!("{PATH_PREFIX}{}", config.secret));
    let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let media_writes = Arc::new(Semaphore::new(MAX_MEDIA_WRITES));
    let task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { continue };
            let Ok(permit) = permits.clone().try_acquire_owned() else { continue };
            let (acceptor, expected, handler, media) = (acceptor.clone(), expected.clone(), handler.clone(), media.clone());
            let media_writes = media_writes.clone();
            tokio::spawn(async move {
                let _permit = permit;
                let deadline = Instant::now() + DEADLINE;
                let _ = tokio::time::timeout(DEADLINE + MEDIA_WRITE, connection(stream, acceptor, &expected, handler, media, &media_writes, deadline)).await;
            });
        }
    });
    Ok(Hooks { address, task })
}

async fn connection(
    stream: TcpStream,
    acceptor: TlsAcceptor,
    expected: &str,
    handler: Handler,
    media: Option<MediaTake>,
    media_writes: &Semaphore,
    deadline: Instant,
) {
    let left = || deadline.saturating_duration_since(Instant::now());
    let Ok(Ok(mut tls)) = tokio::time::timeout(left(), acceptor.accept(stream)).await else { return };
    let parsed = match tokio::time::timeout(left(), request(&mut tls, expected, media.is_some())).await {
        Ok(Ok(parsed)) => parsed,
        Ok(Err(_)) => Parsed::Refuse,
        Err(_) => return,
    };
    let reply = match parsed {
        Parsed::Body(body) => match tokio::time::timeout(left().saturating_sub(WRITE_MARGIN), handler(body)).await {
            Ok(Some(answer)) => ok_response(&answer),
            _ => NOT_FOUND.to_vec(),
        },
        Parsed::Media(token) => {
            if let Ok(_slot) = media_writes.try_acquire()
                && let Some(image) = media.as_ref().and_then(|take| take(&token))
            {
                // A concurrent request cannot take a token after this connection takes it.
                let _ = tokio::time::timeout(MEDIA_WRITE, async {
                    if tls.write_all(&media_headers(&image)).await.is_ok() {
                        let _ = tls.write_all(&image.bytes).await;
                    }
                    let _ = tls.shutdown().await;
                })
                .await;
                return;
            }
            NOT_FOUND.to_vec()
        }
        Parsed::TooLarge => TOO_LARGE.to_vec(),
        Parsed::Refuse => NOT_FOUND.to_vec(),
    };
    // Only a valid image token gets the longer write bound above; every other reply is inside the
    // four seconds.
    let _ = tokio::time::timeout(left(), async {
        let _ = tls.write_all(&reply).await;
        let _ = tls.shutdown().await;
    })
    .await;
}

fn media_headers(image: &MediaBody) -> Vec<u8> {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nContent-Disposition: inline\r\nConnection: close\r\n\r\n",
        image.mime,
        image.bytes.len()
    )
    .into_bytes()
}

fn ok_response(body: &[u8]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(body);
    out
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Parsed {
    Body(Vec<u8>),
    /// A well-formed media token (its presence is for the store to decide).
    Media(String),
    TooLarge,
    Refuse,
}

/// Reads one request: the head (at most 8 KiB), the method and path, then the body by its length.
/// No body byte is read before the method and path are right.
async fn request<S: AsyncReadExt + Unpin>(stream: &mut S, expected: &str, media: bool) -> io::Result<Parsed> {
    read_post(stream, &|target| constant_time_eq(target.as_bytes(), expected.as_bytes()), &mut String::new(), media).await
}

/// [`request`] with the path rule as a predicate; the accepted target is left in `target_out`
/// (the shared relay forwards it, the node's listener checks the secret in it).
pub(crate) async fn read_post<S: AsyncReadExt + Unpin>(stream: &mut S, path_ok: &(dyn Fn(&str) -> bool + Sync), target_out: &mut String, media: bool) -> io::Result<Parsed> {
    let mut buffer: Vec<u8> = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let end = loop {
        if let Some(at) = find(&buffer, b"\r\n\r\n") {
            break at;
        }
        if buffer.len() >= MAX_HEAD {
            return Ok(Parsed::Refuse);
        }
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Ok(Parsed::Refuse);
        }
        buffer.extend_from_slice(&chunk[..n]);
    };
    if end > MAX_HEAD {
        return Ok(Parsed::Refuse);
    }
    let Ok(head) = std::str::from_utf8(&buffer[..end]) else { return Ok(Parsed::Refuse) };
    let mut lines = head.split("\r\n");
    let mut line = lines.next().unwrap_or("").split(' ');
    let (method, target, version, extra) = (line.next(), line.next(), line.next(), line.next());
    // The method and the path first, and nothing else decides before they are right.
    let right = method == Some("POST")
        && extra.is_none()
        && matches!(version, Some("HTTP/1.1" | "HTTP/1.0"))
        && target.is_some_and(path_ok);
    if !right {
        let token = target.and_then(|target| target.strip_prefix(MEDIA_PREFIX)).filter(|token| valid_media_token(token));
        let get = method == Some("GET") && extra.is_none() && matches!(version, Some("HTTP/1.1" | "HTTP/1.0"));
        let served = media && get && buffer.len() == end + 4 && no_body(lines);
        return Ok(match token {
            Some(token) if served => Parsed::Media(token.to_string()),
            _ => Parsed::Refuse,
        });
    }
    target_out.clear();
    target_out.push_str(target.unwrap_or_default());
    let mut length: Option<usize> = None;
    for header in lines {
        let Some((name, value)) = header.split_once(':') else { return Ok(Parsed::Refuse) };
        if !valid_header(name, value) {
            return Ok(Parsed::Refuse);
        }
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Ok(Parsed::Refuse);
        }
        if name.eq_ignore_ascii_case("content-length") {
            let value = value.trim();
            if length.is_some() || value.is_empty() || value.len() > 9 || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Ok(Parsed::Refuse);
            }
            length = value.parse().ok();
        }
    }
    let Some(length) = length else { return Ok(Parsed::Refuse) };
    if length > MAX_BODY {
        return Ok(Parsed::TooLarge);
    }
    let mut body: Vec<u8> = buffer[end + 4..].to_vec();
    if body.len() > length {
        return Ok(Parsed::Refuse);
    }
    while body.len() < length {
        let want = chunk.len().min(length - body.len());
        let n = stream.read(&mut chunk[..want]).await?;
        if n == 0 {
            return Ok(Parsed::Refuse);
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Ok(Parsed::Body(body))
}

/// A media token's shape, checked before any lookup.
pub fn valid_media_token(token: &str) -> bool {
    token.len() == MEDIA_TOKEN_LEN && token.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// RFC 9112: no whitespace between a field name and the colon, and no control byte in a value.
fn valid_header(name: &str, value: &str) -> bool {
    !name.is_empty()
        && !name.bytes().any(|b| b <= b' ' || b == 0x7f)
        && !value.bytes().any(|b| (b < b' ' && b != b'\t') || b == 0x7f)
}

/// A GET that declares no body and no chunked framing.
fn no_body<'a>(headers: impl Iterator<Item = &'a str>) -> bool {
    for header in headers {
        let Some((name, value)) = header.split_once(':') else { return false };
        if !valid_header(name, value) {
            return false;
        }
        if name.eq_ignore_ascii_case("transfer-encoding") || (name.eq_ignore_ascii_case("content-length") && value.trim() != "0") {
            return false;
        }
    }
    true
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

#[cfg(all(test, windows))]
pub(crate) fn set_test_secret_acl(path: &Path) {
    use std::process::Command;

    let user = Command::new("whoami.exe")
        .args(["/user", "/fo", "csv", "/nh"])
        .output()
        .unwrap();
    assert!(user.status.success(), "could not get fixture owner SID");
    let csv = String::from_utf8_lossy(&user.stdout);
    let sid = csv.trim().rsplit_once(',').unwrap().1.trim_matches('"');
    assert!(sid.starts_with("S-1-"), "expected a fixture owner SID");
    let status = Command::new("icacls.exe")
        .arg(path)
        .args([
            "/inheritance:r",
            "/grant:r",
            &format!("*{sid}:(F)"),
            "*S-1-5-18:(F)",
            "*S-1-5-32-544:(F)",
            "/Q",
        ])
        .output()
        .unwrap()
        .status;
    assert!(status.success(), "could not make the fixture ACL private");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-chat-hooks-unit-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn extension_numbers_on_enabled_and_closed_switches() {
        let home = tempfile::tempdir().unwrap();
        let dir = folder(home.path());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(CERT_FILE), []).unwrap();
        fs::write(dir.join(KEY_FILE), []).unwrap();
        let secret = dir.join(SECRET_FILE);
        fs::write(&secret, "a".repeat(SECRET_LEN)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();
        }
        #[cfg(windows)]
        set_test_secret_acl(&secret);
        for n in include_str!("../../remote-node/tests/fixtures/extension-numbers.txt").lines() {
            for enabled in ["", r#""enabled":false,"#, r#""enabled":true,"#] {
                let text =
                    format!(r#"{{{enabled}"name":"a.example.org","port":3110,"future":{n}}}"#);
                fs::write(dir.join(SETTINGS_FILE), text).unwrap();
                let open = enabled.contains("true") && n != "1e400";
                assert_eq!(
                    HooksConfig::load(home.path()).is_some(),
                    open,
                    "{enabled}{n}"
                );
                assert_eq!(
                    recorded_name(home.path()).as_deref(),
                    open.then_some("a.example.org"),
                    "{enabled}{n}"
                );
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_listener_rejects_a_secret_other_accounts_can_read_or_write() {
        let home = tempfile::tempdir().unwrap();
        let dir = folder(home.path());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(SETTINGS_FILE), br#"{"enabled":true,"port":3110}"#).unwrap();
        fs::write(dir.join(CERT_FILE), []).unwrap();
        fs::write(dir.join(KEY_FILE), []).unwrap();
        let secret = dir.join(SECRET_FILE);
        fs::write(&secret, "a".repeat(SECRET_LEN)).unwrap();

        set_test_secret_acl(&secret);
        assert!(HooksConfig::load(home.path()).is_some(), "private ACL permits startup");

        for (grant, right) in [
            ("*S-1-5-32-545:(R)", "read"),
            ("*S-1-5-32-545:(W)", "write"),
        ] {
            let status = std::process::Command::new("icacls.exe")
                .arg(&secret)
                .args(["/grant:r", grant, "/Q"])
                .output()
                .unwrap()
                .status;
            assert!(
                status.success(),
                "could not grant the local Users group {right} access"
            );
            assert!(
                HooksConfig::load(home.path()).is_none(),
                "a secret the local Users group can {right} must prevent startup"
            );
            let err = read_regular(&secret, SECRET_LEN + 2, true).unwrap_err();
            assert!(err.to_string().contains(SECRET_FILE), "{err}");
        }
    }

    #[test]
    fn a_path_secret_is_exactly_the_fixed_length_of_url_safe_characters() {
        let good = "a".repeat(SECRET_LEN);
        assert!(valid_secret(&good));
        assert!(valid_secret(&format!("{}-_9", "Z".repeat(SECRET_LEN - 3))));
        assert!(!valid_secret(&good[1..]));
        assert!(!valid_secret(&format!("{good}a")));
        assert!(!valid_secret(&format!("{}/", "a".repeat(SECRET_LEN - 1))));
        assert!(!valid_secret(&format!("{} ", "a".repeat(SECRET_LEN - 1))));
        assert!(!valid_secret(&format!("{}é", "a".repeat(SECRET_LEN - 2))));
        assert!(!valid_secret(""));
    }

    #[test]
    fn the_secret_comparison_needs_equal_length_and_every_byte() {
        assert!(constant_time_eq(b"", b""));
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"xbc"));
        assert!(!constant_time_eq(b"abc", b"ab"));
        assert!(!constant_time_eq(b"ab", b"abc"));
    }

    #[test]
    fn the_header_end_is_found_at_its_first_position_or_not_at_all() {
        assert_eq!(find(b"GET / HTTP/1.1\r\n\r\nbody", b"\r\n\r\n"), Some(14));
        assert_eq!(find(b"a\r\n\r\nb\r\n\r\n", b"\r\n\r\n"), Some(1));
        assert_eq!(find(b"\r\n\r", b"\r\n\r\n"), None);
        assert_eq!(find(b"", b"\r\n\r\n"), None);
        assert_eq!(find(b"\r\n\r\n", b"\r\n\r\n"), Some(0));
    }

    #[cfg(unix)]
    #[test]
    fn a_private_file_read_refuses_loose_modes_symlinks_directories_and_oversize_files() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("read");
        let file = dir.join("secret");
        fs::write(&file, b"12345").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_regular(&file, 5, true).unwrap(), b"12345");
        assert!(read_regular(&file, 4, true).is_err(), "one byte over the limit is refused");
        assert_eq!(read_file(&file, 4, true), None);

        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(read_regular(&file, 5, true).is_err(), "group-readable private file is refused");
        assert_eq!(read_regular(&file, 5, false).unwrap(), b"12345", "a non-private read ignores the mode");

        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(read_regular(&link, 5, false).is_err(), "a symlink is never followed");
        assert!(read_regular(&dir, 5, false).is_err(), "a directory is not a file");
        assert!(read_regular(&dir.join("missing"), 5, true).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_skill_path_carries_the_secret_and_a_config_needs_a_valid_one() {
        let secret = "k".repeat(SECRET_LEN);
        let config = HooksConfig::new(8443, PathBuf::from("c.pem"), PathBuf::from("k.pem"), &secret).unwrap();
        assert_eq!(config.skill_path(), format!("/kakao/{secret}"));
        assert!(HooksConfig::new(8443, PathBuf::from("c.pem"), PathBuf::from("k.pem"), "short").is_none());
        assert!(HooksConfig::new(8443, PathBuf::from("c.pem"), PathBuf::from("k.pem"), &format!("{}/", "k".repeat(SECRET_LEN - 1))).is_none());
    }

    #[test]
    fn the_ok_response_frames_the_body_with_its_byte_length_and_find_locates_the_head_end() {
        let body = "{\"a\":\"\u{e9}\"}".as_bytes();
        let reply = ok_response(body);
        let end = find(&reply, b"\r\n\r\n").unwrap();
        let head = std::str::from_utf8(&reply[..end]).unwrap();
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(head.contains(&format!("Content-Length: {}", body.len())), "bytes, not characters: {head}");
        assert!(head.contains("Content-Type: application/json") && head.contains("Connection: close"));
        assert_eq!(&reply[end + 4..], body);
        assert_eq!(find(b"abcabc", b"ca"), Some(2));
        assert_eq!(find(b"abc", b"x"), None);
        assert_eq!(find(b"ab", b"abc"), None, "a needle longer than the haystack is not found");
    }
}
