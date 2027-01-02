//! The public listener's certificate (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §5, row PW3).
//!
//! The node's ACME client (`dreamference/remote/remote_public_acme.py`) keeps the key and chain in
//! one file, `serving.pem`, replaced by one rename (`remote_public_web_store.py` documents the
//! folder). This module serves from it:
//!
//! - `CertStore` is the TLS server's certificate resolver. It re-reads the file when it changes and
//!   swaps the new pair in; connections already open keep the pair they started with, so a renewal
//!   drops no session (PW-23). A file that is unreadable, open to other users, not a pair or
//!   mismatched is ignored and the previous pair stays; a certificate that has *expired* is still
//!   loaded and served (owner answer Q110, PW-24): expiry is never a reason to stop serving.
//!   With no usable pair at all the store does not open and the listener does not start.
//! - `challenge_router` is the port-80 listener's whole behaviour (PW-12): it answers the HTTP-01
//!   challenge from the node's challenge folder and otherwise redirects to `https://<name>/`, built
//!   from the configured name and never from `Host`. `PlainListener` hands it connections only from
//!   the tunnel, after the PROXY header, as the 443 listener does.
//! - `Level` and `banner` are the expiry rules (`remote_public_web_rules.py`, the same table in
//!   `vectors/public-web-cert/rules.json`) for the admin banner; the page that shows it and
//!   the notice channel are later rows.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use axum::serve::Listener;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc};

use crate::public::{RouteSecret, is_route_source, read_proxy_header};

/// The file the node's client writes: the private key, then the chain.
pub const SERVING: &str = "serving.pem";
pub const STATE: &str = "state.json";
pub(crate) const MAX_PEM: u64 = 256 * 1024;
const MAX_ANSWER: u64 = 1024;
const MAX_TOKEN: usize = 128;
const CHALLENGE_PREFIX: &str = "/.well-known/acme-challenge/";
const MAX_SETUP: usize = 256;
const BACKLOG: usize = 64;
pub const DAY: u64 = 86_400;
const WARN_DAYS: u64 = 14;

/// What a reload did.
#[derive(Debug, PartialEq, Eq)]
pub enum Reload {
    /// The file has not changed since the last look.
    Unchanged,
    /// A new pair is being served.
    Replaced,
    /// The file changed but is not usable; the previous pair stays.
    Kept(String),
}

/// The certificate the TLS server presents, swapped without a restart.
pub struct CertStore {
    path: PathBuf,
    current: RwLock<Arc<CertifiedKey>>,
    seen: Mutex<Option<Stamp>>,
}

impl std::fmt::Debug for CertStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CertStore").field("path", &self.path).finish_non_exhaustive()
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// What identifies a version of a file, see [`stamp`].
pub(crate) type Stamp = (SystemTime, u64, u64);

/// What identifies a version of the file: modification time, length and (on unix) inode, since a
/// renewal is a rename of a new file and two within one clock tick would otherwise look the same.
pub(crate) fn stamp(meta: &std::fs::Metadata) -> io::Result<Stamp> {
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(meta);
    #[cfg(not(unix))]
    let inode = 0;
    Ok((meta.modified()?, meta.len(), inode))
}

/// Open the directory once. Every leaf is opened without following links and checked
/// on the same handle used to read it. Callers supply fixed, single-component names.
pub(crate) struct InputDirectory {
    dir: std::fs::File,
    #[cfg(windows)]
    path: std::path::PathBuf,
}

impl InputDirectory {
    pub(crate) fn open(path: &std::path::Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use rustix::fs::{open, Mode, OFlags};
            let dir = open(path, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?;
            Ok(Self { dir: dir.into() })
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            // OPEN_REPARSE_POINT | BACKUP_SEMANTICS; omit FILE_SHARE_DELETE so the
            // directory cannot be replaced while its children are being opened.
            let dir = std::fs::OpenOptions::new().read(true).share_mode(1 | 2)
                .custom_flags(0x0020_0000 | 0x0200_0000).open(path)?;
            let meta = dir.metadata()?;
            if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
                return Err(io::Error::other("expected a plain directory"));
            }
            Ok(Self { dir, path: path.into() })
        }
    }

    pub(crate) fn subdirectory(&self, name: &str) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use rustix::fs::{openat, Mode, OFlags};
            let dir = openat(
                &self.dir,
                name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            Ok(Self { dir: dir.into() })
        }
        #[cfg(windows)]
        Self::open(&self.path.join(name))
    }

    pub(crate) fn regular(&self, name: &str, private: bool) -> io::Result<std::fs::File> {
        #[cfg(unix)]
        let file: std::fs::File = {
            use rustix::fs::{openat, Mode, OFlags};
            openat(&self.dir, name, OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW, Mode::empty())?.into()
        };
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            let _ = &self.dir;
            let file = std::fs::OpenOptions::new().read(true).custom_flags(0x0020_0000).open(self.path.join(name))?;
            if file.metadata()?.file_attributes() & 0x400 != 0 {
                return Err(io::Error::other("reparse point refused"));
            }
            if private {
                // As `private` on unix; the administrators can take any file (PW-65).
                crate::windows_access::check(&file, crate::windows_access::Readers::OwnAndMachine)?;
            }
            file
        };
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(io::Error::other("expected a regular file"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            if private && (meta.permissions().mode() & 0o077 != 0 || meta.uid() != unsafe { libc::geteuid() }) {
                return Err(io::Error::other("expected an owner-only file"));
            }
        }
        Ok(file)
    }


}

pub(crate) fn read_input(path: &Path, private: bool, limit: u64) -> io::Result<(Vec<u8>, std::fs::Metadata)> {
    let dir = InputDirectory::open(path.parent().ok_or_else(|| invalid("missing parent"))?)?;
    let name = path.file_name().and_then(|n| n.to_str()).ok_or_else(|| invalid("missing name"))?;
    let file = dir.regular(name, private)?;
    let meta = file.metadata()?;
    let mut bytes = Vec::new();
    use std::io::Read;
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit { return Err(invalid("file exceeds its size limit")); }
    Ok((bytes, meta))
}

/// Reads `path` if it is a plain file of ours that nobody else can read, and parses it.
fn load(path: &Path) -> io::Result<(CertifiedKey, Stamp)> {
    let (bytes, meta) = read_input(path, true, MAX_PEM)?;
    let chain = CertificateDer::pem_slice_iter(&bytes).collect::<Result<Vec<_>, _>>().map_err(|e| invalid(e.to_string()))?;
    if chain.is_empty() {
        return Err(invalid("no certificate"));
    }
    let key = PrivateKeyDer::from_pem_slice(&bytes).map_err(|e| invalid(e.to_string()))?;
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    // `from_der` refuses a key that does not belong to the leaf; it does not look at the dates.
    let certified = CertifiedKey::from_der(chain, key, &provider).map_err(|e| invalid(e.to_string()))?;
    Ok((certified, stamp(&meta)?))
}

impl CertStore {
    /// Opens the store on `path`; an error (and no listener) when there is no usable pair.
    pub fn open(path: impl Into<PathBuf>) -> io::Result<Arc<Self>> {
        let path = path.into();
        let (certified, seen) = load(&path)?;
        Ok(Arc::new(Self { path, current: RwLock::new(Arc::new(certified)), seen: Mutex::new(Some(seen)) }))
    }

    /// Looks at the file again and swaps a usable new pair in; never leaves the store without one.
    pub fn reload(&self) -> Reload {
        let current = std::fs::symlink_metadata(&self.path).and_then(|m| stamp(&m)).ok();
        {
            let seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
            if current.is_some() && *seen == current {
                return Reload::Unchanged;
            }
        }
        match load(&self.path) {
            Ok((certified, seen)) => {
                *self.current.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(certified);
                *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(seen);
                Reload::Replaced
            }
            Err(error) => Reload::Kept(error.to_string()),
        }
    }

    /// Looks every `every` until the task is dropped or aborted.
    pub fn watch(self: &Arc<Self>, every: Duration) -> tokio::task::JoinHandle<()> {
        let store = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                let _ = store.reload();
            }
        })
    }

    /// The leaf certificate now served, DER.
    pub fn leaf(&self) -> Vec<u8> {
        self.current.read().unwrap_or_else(|e| e.into_inner()).cert[0].as_ref().to_vec()
    }
}

impl ResolvesServerCert for CertStore {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.current.read().unwrap_or_else(|e| e.into_inner()).clone())
    }
}

/// TLS 1.2 and 1.3 only (PW-13), HTTP/1.1, presenting whatever `store` holds at each handshake.
pub fn reloadable_tls_config(store: Arc<dyn ResolvesServerCert>) -> io::Result<Arc<rustls::ServerConfig>> {
    let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(|e| invalid(e.to_string()))?
        .with_no_client_auth()
        .with_cert_resolver(store);
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

// -- port 80 ----------------------------------------------------------------------------------

/// Hands the server a plain connection only from the tunnel and only after its PROXY header.
pub struct PlainListener {
    ready: mpsc::Receiver<(TcpStream, SocketAddr)>,
    local: SocketAddr,
    accepting: tokio::task::JoinHandle<()>,
}

impl PlainListener {
    /// `listener` must be a loopback one (`public::bind_loopback`).
    pub fn new(listener: TcpListener, secret: Vec<u8>) -> io::Result<Self> {
        Self::with_sources(listener, secret, Arc::new(is_route_source))
    }

    /// As `new`, with the set of source addresses the route may connect from.
    pub fn with_sources(listener: TcpListener, secret: Vec<u8>, source_ok: Arc<dyn Fn(IpAddr) -> bool + Send + Sync>) -> io::Result<Self> {
        Self::with_credential(listener, RouteSecret::new(secret)?, source_ok)
    }

    /// As `with_sources`, with a credential the caller can renew while the listener runs.
    pub fn with_credential(listener: TcpListener, secret: RouteSecret, source_ok: Arc<dyn Fn(IpAddr) -> bool + Send + Sync>) -> io::Result<Self> {
        let local = listener.local_addr()?;
        if !local.ip().is_loopback() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "the port-80 listener binds loopback only"));
        }
        let (sorted, ready) = mpsc::channel(BACKLOG);
        let setup = Arc::new(Semaphore::new(MAX_SETUP));
        let accepting = tokio::spawn(async move {
            loop {
                let Ok((mut stream, peer)) = listener.accept().await else {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                };
                if sorted.is_closed() {
                    return;
                }
                if !source_ok(peer.ip()) {
                    continue;
                }
                let Ok(permit) = setup.clone().try_acquire_owned() else { continue };
                let (sorted, secret) = (sorted.clone(), secret.current());
                tokio::spawn(async move {
                    let Some(client) = read_proxy_header(&mut stream, &secret).await else { return };
                    let _ = sorted.try_send((stream, client));
                    drop(permit);
                });
            }
        });
        Ok(Self { ready, local, accepting })
    }
}

impl Drop for PlainListener {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

impl Listener for PlainListener {
    type Io = TcpStream;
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

/// A token as the ACME client writes it: 1 to 128 letters, digits, `-` and `_`.
pub fn token_ok(token: &str) -> bool {
    !token.is_empty() && token.len() <= MAX_TOKEN && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn plain(status: StatusCode) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("close"));
    response
}

async fn answer(folder: &Path, token: &str, head: bool) -> Response {
    let path = folder.join(token);
    let Ok((text, _)) = read_input(&path, false, MAX_ANSWER) else { return plain(StatusCode::NOT_FOUND) };
    if text.is_empty() { return plain(StatusCode::NOT_FOUND); }
    let mut response = plain(StatusCode::OK);
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
    if !head {
        *response.body_mut() = Body::from(text);
    }
    response
}

/// The whole of port 80: the challenge answer, or a redirect to `https://<name>/`, nothing else.
pub fn challenge_router(name: &str, folder: PathBuf) -> Router {
    let target = HeaderValue::from_str(&format!("https://{name}/")).expect("a validated host name is a header value");
    let folder = Arc::new(folder);
    Router::new().fallback(move |request: Request| {
        let (target, folder) = (target.clone(), folder.clone());
        async move {
            let head = match *request.method() {
                Method::GET => false,
                Method::HEAD => true,
                _ => {
                    let mut response = plain(StatusCode::METHOD_NOT_ALLOWED);
                    response.headers_mut().insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
                    return response;
                }
            };
            if let Some(token) = request.uri().path().strip_prefix(CHALLENGE_PREFIX) {
                return if token_ok(token) { answer(&folder, token, head).await } else { plain(StatusCode::NOT_FOUND) };
            }
            let mut response = plain(StatusCode::MOVED_PERMANENTLY);
            response.headers_mut().insert(header::LOCATION, target);
            response
        }
    })
}

/// Port 80 for a name whose first certificate is being asked for: the challenge answer and nothing
/// else (no redirect: the name has no HTTPS listener yet), 404 for every other path.
pub fn challenge_only_router(folder: PathBuf) -> Router {
    let folder = Arc::new(folder);
    Router::new().fallback(move |request: Request| {
        let folder = folder.clone();
        async move {
            let head = match *request.method() {
                Method::GET => false,
                Method::HEAD => true,
                _ => return plain(StatusCode::METHOD_NOT_ALLOWED),
            };
            match request.uri().path().strip_prefix(CHALLENGE_PREFIX) {
                Some(token) if token_ok(token) => answer(&folder, token, head).await,
                _ => plain(StatusCode::NOT_FOUND),
            }
        }
    })
}

/// Serves `router` on `listener` until `shutdown` resolves, within `limits` (§8, `public_serve`).
pub async fn serve_plain(
    listener: PlainListener,
    router: Router,
    limits: crate::public_limits::Config,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    crate::public_serve::serve(listener, router, limits.into(), shutdown).await
}

// -- the rules (PW-24) ------------------------------------------------------------------------

/// The certificate's state for the admin banner and `status`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Ok,
    /// A renewal has failed and 14 days or fewer remain.
    Warning,
    /// The date has passed. The listener keeps serving the certificate.
    Expired,
}

/// `Expired` once `not_after` has passed; `Warning` when a renewal failed and 14 days or fewer remain.
pub fn level(not_after: u64, now: u64, renewal_failed: bool) -> Level {
    if now >= not_after {
        Level::Expired
    } else if renewal_failed && not_after - now <= WARN_DAYS * DAY {
        Level::Warning
    } else {
        Level::Ok
    }
}

/// Whether a renewal is due: a third of the lifetime or less remains (a nonsense window is due).
pub fn renew_due(not_before: u64, not_after: u64, now: u64) -> bool {
    if not_after <= not_before {
        return true;
    }
    let remaining = not_after.saturating_sub(now);
    remaining.saturating_mul(3) <= not_after - not_before
}

/// The admin banner (red on every page for every admin, PW-24); None while the certificate is fine.
#[derive(Debug, PartialEq, Eq)]
pub struct Banner {
    pub level: Level,
    pub text: String,
}

/// The banner for the state file in `dir` (`state.json`); a missing or unreadable file is no banner,
/// the status command says "unknown" instead.
pub fn banner(dir: &Path, name: &str, now: u64) -> Option<Banner> {
    let path = dir.join(STATE);
    let (bytes, _) = read_input(&path, false, MAX_PEM).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let not_after = value.get("not_after")?.as_u64()?;
    let failed = value.get("renewal_failed").and_then(serde_json::Value::as_bool).unwrap_or(false);
    let level = level(not_after, now, failed);
    let text = match level {
        Level::Ok => return None,
        Level::Expired => format!("The public page's certificate for {name} has expired. Visitors see a warning."),
        Level::Warning => format!("Renewing the public page's certificate for {name} has failed; it expires soon."),
    };
    Some(Banner { level, text })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_bare_words() {
        assert!(token_ok("abc-DEF_012"));
        for bad in ["", "a/b", "../x", "a.b", "a b", "a\n", &"x".repeat(129)] {
            assert!(!token_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_golden_table_agrees_with_the_python_rules() {
        let table: serde_json::Value = serde_json::from_str(include_str!("../vectors/public-web-cert/rules.json")).unwrap();
        assert_eq!(table["day"].as_u64(), Some(DAY));
        for case in table["cases"].as_array().unwrap() {
            let (before, after, now) = (case["not_before"].as_u64().unwrap(), case["not_after"].as_u64().unwrap(), case["now"].as_u64().unwrap());
            let failed = case["failed"].as_bool().unwrap();
            let expected = match case["level"].as_str().unwrap() {
                "ok" => Level::Ok,
                "warning" => Level::Warning,
                _ => Level::Expired,
            };
            assert_eq!(level(after, now, failed), expected, "{}", case["why"]);
            assert_eq!(renew_due(before, after, now), case["renew"].as_bool().unwrap(), "{}", case["why"]);
        }
    }

    fn state_dir(json: Option<&str>) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        if let Some(json) = json {
            std::fs::write(dir.path().join(STATE), json).unwrap();
        }
        dir
    }

    #[test]
    fn level_changes_exactly_at_the_expiry_and_the_warning_window() {
        let after = 100 * DAY;
        assert_eq!(level(after, after - 1, false), Level::Ok);
        assert_eq!(level(after, after, false), Level::Expired);
        assert_eq!(level(after, after, true), Level::Expired);
        assert_eq!(level(after, after + 1, false), Level::Expired);
        // A failed renewal warns at 14 days left, not at 15; without a failure never.
        assert_eq!(level(after, after - WARN_DAYS * DAY, true), Level::Warning);
        assert_eq!(level(after, after - WARN_DAYS * DAY - 1, true), Level::Ok);
        assert_eq!(level(after, after - 1, false), Level::Ok);
    }

    #[test]
    fn renew_due_treats_a_nonsense_window_as_due_and_does_not_underflow() {
        assert!(renew_due(10, 10, 0));
        assert!(renew_due(20, 10, 0));
        // 90-day lifetime: due at 30 days left, not at 31.
        let (before, after) = (0, 90 * DAY);
        assert!(renew_due(before, after, after - 30 * DAY));
        assert!(!renew_due(before, after, after - 30 * DAY - 1));
        // Past the expiry the remaining time saturates at zero.
        assert!(renew_due(before, after, after + 5 * DAY));
        assert!(renew_due(before, after, u64::MAX));
    }

    #[test]
    fn banner_is_silent_when_fine_missing_or_unreadable() {
        let now = 50 * DAY;
        let fine = format!(r#"{{"not_after": {}}}"#, 100 * DAY);
        assert_eq!(banner(state_dir(Some(&fine)).path(), "x.example", now), None);
        assert_eq!(banner(state_dir(None).path(), "x.example", now), None);
        for bad in ["", "not json", "[]", "{}", r#"{"not_after": "soon"}"#, r#"{"not_after": -1}"#] {
            assert_eq!(banner(state_dir(Some(bad)).path(), "x.example", now), None, "{bad:?}");
        }
        assert_eq!(banner(Path::new("/nonexistent-state-dir"), "x.example", now), None);
    }

    #[test]
    fn banner_names_the_host_and_the_level() {
        let now = 50 * DAY;
        let expired = format!(r#"{{"not_after": {}}}"#, now - 1);
        let got = banner(state_dir(Some(&expired)).path(), "x.example", now).unwrap();
        assert_eq!(got.level, Level::Expired);
        assert!(got.text.contains("x.example") && got.text.contains("expired"), "{}", got.text);

        let soon = format!(r#"{{"not_after": {}, "renewal_failed": true}}"#, now + DAY);
        let got = banner(state_dir(Some(&soon)).path(), "x.example", now).unwrap();
        assert_eq!(got.level, Level::Warning);
        assert!(got.text.contains("x.example") && got.text.contains("failed"), "{}", got.text);

        // A renewal flag that is not a boolean counts as no failure.
        let odd = format!(r#"{{"not_after": {}, "renewal_failed": "yes"}}"#, now + DAY);
        assert_eq!(banner(state_dir(Some(&odd)).path(), "x.example", now), None);
    }

    async fn body_of(response: Response) -> Vec<u8> {
        axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap().to_vec()
    }

    #[tokio::test]
    async fn the_challenge_answer_is_served_plain_and_hardened() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("tok-1"), "tok-1.thumb").unwrap();
        let got = answer(dir.path(), "tok-1", false).await;
        assert_eq!(got.status(), StatusCode::OK);
        assert_eq!(got.headers()[header::CONTENT_TYPE], "text/plain");
        assert_eq!(got.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(got.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(body_of(got).await, b"tok-1.thumb");
        // HEAD carries the headers and no body.
        let head = answer(dir.path(), "tok-1", true).await;
        assert_eq!(head.status(), StatusCode::OK);
        assert!(body_of(head).await.is_empty());
    }

    #[tokio::test]
    async fn the_challenge_answer_is_missing_when_absent_empty_oversized_or_a_link() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(answer(dir.path(), "none", false).await.status(), StatusCode::NOT_FOUND);
        std::fs::write(dir.path().join("empty"), "").unwrap();
        assert_eq!(answer(dir.path(), "empty", false).await.status(), StatusCode::NOT_FOUND);
        std::fs::write(dir.path().join("exact"), "a".repeat(MAX_ANSWER as usize)).unwrap();
        assert_eq!(answer(dir.path(), "exact", false).await.status(), StatusCode::OK);
        std::fs::write(dir.path().join("big"), "a".repeat(MAX_ANSWER as usize + 1)).unwrap();
        assert_eq!(answer(dir.path(), "big", false).await.status(), StatusCode::NOT_FOUND);
        #[cfg(unix)]
        {
            let secret = tempfile::tempdir().unwrap();
            std::fs::write(secret.path().join("s"), "secret").unwrap();
            std::os::unix::fs::symlink(secret.path().join("s"), dir.path().join("link")).unwrap();
            assert_eq!(answer(dir.path(), "link", false).await.status(), StatusCode::NOT_FOUND);
        }
    }
}
