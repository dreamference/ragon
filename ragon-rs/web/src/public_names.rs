//! PW5: two public names at once (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §4.2, PW-22). The project's
//! name and the user's own domain share the one listener; each has its own certificate file and its
//! own `Host` and `Origin` check (`public::public_router_names`).
//!
//! - `NameSet` is the TLS certificate resolver: it presents the certificate of exactly the server
//!   name the client asked for. A client that sends no server name, or one that is not served, gets
//!   no certificate and the handshake fails: there is no default certificate (fail closed), so one
//!   name's certificate is never shown for another's.
//! - `challenge_router_names` is port 80 for several names: the HTTP-01 answer and the redirect are
//!   given only for a served `Host`, and the redirect goes to that host's own name.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use axum::response::Response;
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use tower::ServiceExt;

use crate::public::PublicConfig;
use crate::public_cert::{CertStore, challenge_only_router, challenge_router};

/// The served names and the certificate store of each.
#[derive(Debug)]
pub struct NameSet {
    stores: BTreeMap<String, Arc<CertStore>>,
}

impl NameSet {
    /// None when there is no name, a name is not a valid host name, or a name appears twice.
    pub fn new(entries: Vec<(String, Arc<CertStore>)>) -> Option<Arc<Self>> {
        let mut stores = BTreeMap::new();
        for (name, store) in entries {
            let config = PublicConfig::new(&name, false)?;
            if stores.insert(config.name().to_string(), store).is_some() {
                return None;
            }
        }
        (!stores.is_empty()).then(|| Arc::new(Self { stores }))
    }

    pub fn names(&self) -> Vec<String> {
        self.stores.keys().cloned().collect()
    }

    /// The store of `name`, exact match, case-insensitive; None for a name that is not served.
    pub fn store(&self, name: &str) -> Option<&Arc<CertStore>> {
        self.stores.get(&name.trim_end_matches('.').to_ascii_lowercase())
    }
}

impl ResolvesServerCert for NameSet {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.store(hello.server_name()?)?.resolve(hello)
    }
}

/// TLS 1.2 and 1.3 only, HTTP/1.1, presenting the certificate of the name asked for.
pub fn names_tls_config(names: Arc<NameSet>) -> io::Result<Arc<rustls::ServerConfig>> {
    crate::public_cert::reloadable_tls_config(names)
}

/// `Host` without a port-80 suffix, lowercase; None when absent, repeated or not text.
fn host_of(request: &Request) -> Option<String> {
    let mut values = request.headers().get_all(header::HOST).iter();
    let first = values.next()?;
    if values.next().is_some() {
        return None;
    }
    let raw = first.to_str().ok()?;
    if raw.len() > 253 + ":80".len() { return None; }
    let host = raw.to_ascii_lowercase();
    Some(host.strip_suffix(":80").map(str::to_string).unwrap_or(host))
}

/// Port 80 for several names: each served `Host` gets `challenge_router` of its own name (answers
/// from the node's challenge folder, a redirect to `https://<that name>/`); any other `Host`
/// gets 404 and no answer from the folder. None when a name is not a valid host name.
pub fn challenge_router_names(names: &[String], folder: PathBuf) -> Option<Router> {
    challenge_router_names_pending(names, folder, None)
}

/// A host with a marker file in `pending` is being issued its first certificate: it gets the
/// challenge answer only (`challenge_only_router`), read from disk on every request so the marker's
/// removal ends it at once. The marker must be a regular file (not a link) under a valid host name;
/// a host without one gets 404 as before.
fn pending_host(pending: &Path, host: &str) -> bool {
    if PublicConfig::new(host, false).is_none_or(|config| config.name() != host) {
        return false;
    }
    let file = crate::public_cert::InputDirectory::open(pending).and_then(|dir| dir.regular(host, true));
    file.is_ok_and(|file| matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
}

/// `challenge_router_names` plus the challenge-only hosts marked in the `pending` folder.
pub fn challenge_router_names_pending(names: &[String], folder: PathBuf, pending: Option<PathBuf>) -> Option<Router> {
    let mut routers = BTreeMap::new();
    for name in names {
        let config = PublicConfig::new(name, false)?;
        routers.insert(config.name().to_string(), challenge_router(config.name(), folder.clone()));
    }
    if routers.is_empty() && pending.is_none() {
        return None;
    }
    let routers = Arc::new(routers);
    let only = challenge_only_router(folder);
    Some(Router::new().fallback(move |request: Request| {
        let (routers, only, pending) = (routers.clone(), only.clone(), pending.clone());
        async move {
            let host = host_of(&request);
            if let Some(router) = host.as_ref().and_then(|host| routers.get(host).cloned()) {
                return router.oneshot(request).await.unwrap_or_else(|never| match never {});
            }
            if let (Some(host), Some(pending)) = (host.as_deref(), pending.as_deref()) {
                if pending_host(pending, host) {
                    return only.oneshot(request).await.unwrap_or_else(|never| match never {});
                }
            }
            let mut response = Response::new(axum::body::Body::empty());
            *response.status_mut() = StatusCode::NOT_FOUND;
            response
        }
    }))
}

/// A single snapshot supplies both HTTP dispatch and the SNI resolver. Only names with a usable
/// certificate enter it. The challenge-only router remains available while the first pair is issued.
#[derive(Debug)]
pub(crate) struct LiveNames {
    root: PathBuf,
    primary: String,
    legacy_primary: std::sync::atomic::AtomicBool,
    staging: bool,
    /// What TLS serves behind the public checks: built once at start, so sessions and lockouts
    /// live as long as the page, not as long as one refresh.
    front: Router,
    state: std::sync::RwLock<LiveRoutes>,
}

#[derive(Debug)]
struct LiveRoutes {
    stores: BTreeMap<String, Arc<CertStore>>,
    https: Router,
    http: Router,
}

impl LiveNames {
    pub(crate) fn open(root: PathBuf, primary: &str, staging: bool, front: Router) -> Arc<Self> {
        let names = Arc::new(Self {
            root, primary: primary.to_owned(), staging, front,
            legacy_primary: std::sync::atomic::AtomicBool::new(true),
            state: std::sync::RwLock::new(LiveRoutes {
                stores: BTreeMap::new(), https: Router::new(), http: Router::new(),
            }),
        });
        names.refresh();
        if !names.can_serve_tls() {
            names.legacy_primary.store(false, std::sync::atomic::Ordering::Release);
        }
        names
    }

    fn recorded(&self) -> Vec<String> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Record { project: Option<String>, own: Option<String> }
        let bytes = match crate::public_cert::read_input(&self.root.join("names.json"), true, 4096) {
            Ok((bytes, _)) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound && self.legacy_primary.load(std::sync::atomic::Ordering::Acquire) => {
                return vec![self.primary.clone()];
            }
            Err(_) => return Vec::new(),
        };
        self.legacy_primary.store(false, std::sync::atomic::Ordering::Release);
        let Ok(record) = serde_json::from_slice::<Record>(&bytes) else { return Vec::new() };
        let names: Vec<_> = [record.project, record.own].into_iter().flatten().collect();
        if names.len() == 2 && names[0] == names[1] ||
            names.iter().any(|name| PublicConfig::new(name, false).is_none_or(|cfg| cfg.name() != name)) {
            return Vec::new();
        }
        names
    }

    pub(crate) fn refresh(&self) {
        let old = self.state.read().unwrap().stores.clone();
        let authority = if self.staging { "staging" } else { "production" };
        let mut stores = BTreeMap::new();
        for name in self.recorded() {
            if let Some(store) = old.get(&name) {
                store.reload();
                stores.insert(name, store.clone());
            } else {
                match CertStore::open(self.root.join(authority).join(&name).join(crate::public_cert::SERVING)) {
                    Ok(store) => { stores.insert(name, store); }
                    // Not there yet: the first certificate of this name is still being issued.
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => eprintln!("the public page does not serve {name}: its certificate is refused: {error}"),
                }
            }
        }
        let names: Vec<String> = stores.keys().cloned().collect();
        let configs = names.iter().filter_map(|name| PublicConfig::new(name, !self.staging)).collect();
        let https = crate::public::public_router_names(configs, self.front.clone())
            .unwrap_or_else(|| Router::new().fallback(|| async { StatusCode::FORBIDDEN }));
        let http = challenge_router_names_pending(&names, self.root.join("acme-challenge"), Some(self.root.join("acme-pending")))
            .expect("validated host names and a pending directory");
        *self.state.write().unwrap() = LiveRoutes { stores, https, http };
    }

    pub(crate) fn can_serve_tls(&self) -> bool { !self.state.read().unwrap().stores.is_empty() }

    pub(crate) fn router(self: &Arc<Self>, tls: bool) -> Router {
        let names = self.clone();
        Router::new().fallback(move |request: Request| {
            let router = {
                let state = names.state.read().unwrap();
                if tls { state.https.clone() } else { state.http.clone() }
            };
            async move { router.oneshot(request).await.unwrap_or_else(|never| match never {}) }
        })
    }
}

impl ResolvesServerCert for LiveNames {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let name = hello.server_name()?.to_ascii_lowercase();
        self.state.read().ok()?.stores.get(&name)?.resolve(hello)
    }
}

#[cfg(test)]
mod host_of_tests {
    use super::*;

    fn request(hosts: &[&str]) -> Request {
        let mut builder = Request::builder().uri("/");
        for host in hosts {
            builder = builder.header(header::HOST, *host);
        }
        builder.body(axum::body::Body::empty()).unwrap()
    }

    #[test]
    fn host_is_lowercased_and_loses_only_port_80() {
        assert_eq!(host_of(&request(&["Example.COM"])).as_deref(), Some("example.com"));
        assert_eq!(host_of(&request(&["example.com:80"])).as_deref(), Some("example.com"));
        assert_eq!(host_of(&request(&["Example.com:8080"])).as_deref(), Some("example.com:8080"));
    }

    #[test]
    fn absent_repeated_or_oversized_host_is_none() {
        assert_eq!(host_of(&request(&[])), None);
        assert_eq!(host_of(&request(&["a.example", "b.example"])), None);
        let long = format!("{}.example", "a".repeat(260));
        assert_eq!(host_of(&request(&[&long])), None);
        let mut req = request(&[]);
        req.headers_mut().insert(header::HOST, axum::http::HeaderValue::from_bytes(&[0xff, 0xfe]).unwrap());
        assert_eq!(host_of(&req), None);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// The line goes to standard error, so the refresh runs in a second copy of this test program.
    #[test]
    fn a_refused_certificate_is_named_with_the_reason() {
        const NAME: &str = "alice.example.org";
        if let Some(root) = std::env::var_os("RAGON_TEST_REFUSED_ROOT") {
            LiveNames::open(root.into(), NAME, false, Router::new());
            return;
        }
        let root = std::env::temp_dir().join(format!("pw-refused-{}", rand::random::<u128>()));
        let folder = root.join("production").join(NAME);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join(crate::public_cert::SERVING);
        std::fs::write(&file, "not for others to read").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let reason = CertStore::open(&file).unwrap_err().to_string();

        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "public_names::tests::a_refused_certificate_is_named_with_the_reason", "--nocapture"])
            .env("RAGON_TEST_REFUSED_ROOT", &root)
            .output()
            .unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        let said = String::from_utf8_lossy(&run.stderr);
        assert!(run.status.success(), "{said}");
        assert!(said.contains(NAME) && said.contains(&reason), "{said}");
    }
}
