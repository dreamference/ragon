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
    let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?
        .with_no_client_auth()
        .with_cert_resolver(names);
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// `Host` without a port-80 suffix, lowercase; None when absent, repeated or not text.
fn host_of(request: &Request) -> Option<String> {
    let mut values = request.headers().get_all(header::HOST).iter();
    let first = values.next()?;
    if values.next().is_some() {
        return None;
    }
    let host = first.to_str().ok()?.to_ascii_lowercase();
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
    std::fs::symlink_metadata(pending.join(host)).is_ok_and(|meta| meta.file_type().is_file())
}

/// `challenge_router_names` plus the challenge-only hosts marked in the `pending` folder.
pub fn challenge_router_names_pending(names: &[String], folder: PathBuf, pending: Option<PathBuf>) -> Option<Router> {
    let mut routers = BTreeMap::new();
    for name in names {
        let config = PublicConfig::new(name, false)?;
        routers.insert(config.name().to_string(), challenge_router(config.name(), folder.clone()));
    }
    if routers.is_empty() {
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
