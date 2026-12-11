//! PW5: two public names at once (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §4.2, PW-22). In-memory
//! streams and test certificates only; no socket, no network.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use axum::routing::any;
use ragon_web_server::public::{PublicConfig, public_router_names};
use ragon_web_server::public_cert::{CertStore, SERVING};
use ragon_web_server::public_names::{NameSet, challenge_router_names, challenge_router_names_pending, names_tls_config};
use rustls::pki_types::ServerName;
use tower::ServiceExt;

const PROJECT: &str = "alice.example.org";
const OWN: &str = "chat.example.net";

struct Authority {
    ca: rcgen::CertifiedIssuer<'static, rcgen::KeyPair>,
}

fn authority() -> Authority {
    let mut params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    Authority { ca: rcgen::CertifiedIssuer::self_signed(params, rcgen::KeyPair::generate().unwrap()).unwrap() }
}

/// Writes a private `serving.pem` for `name` under `dir/<name>/` and returns its path and leaf.
fn issue(authority: &Authority, dir: &Path, name: &str) -> (PathBuf, Vec<u8>) {
    let key = rcgen::KeyPair::generate().unwrap();
    let certificate = rcgen::CertificateParams::new(vec![name.to_string()]).unwrap().signed_by(&key, &authority.ca).unwrap();
    let folder = dir.join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join(SERVING);
    std::fs::write(&file, format!("{}{}", key.serialize_pem(), certificate.pem())).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    (file, certificate.der().to_vec())
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pw5-{tag}-{}", rand::random::<u128>()));
    std::fs::create_dir(&dir).unwrap();
    dir
}

/// The leaf the server presents when the client asks for `sni` (None: the handshake failed).
async fn handshake(authority: &Authority, names: Arc<NameSet>, sni: Option<&str>) -> Option<Vec<u8>> {
    let acceptor = tokio_rustls::TlsAcceptor::from(names_tls_config(names).unwrap());
    let mut roots = rustls::RootCertStore::empty();
    roots.add(authority.ca.der().clone()).unwrap();
    let mut client = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    // A client with no server name: the test connector sends none, the others send `sni`.
    client.enable_sni = sni.is_some();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(client));
    let (near, far) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(async move {
        let _ = acceptor.accept(far).await;
    });
    let dns = ServerName::try_from(sni.unwrap_or(PROJECT).to_string()).unwrap();
    let result = connector.connect(dns, near).await;
    server.abort();
    let tls = result.ok()?;
    let (_, connection) = tls.get_ref();
    Some(connection.peer_certificates()?[0].as_ref().to_vec())
}

fn names(authority: &Authority, dir: &Path) -> (Arc<NameSet>, Vec<u8>, Vec<u8>) {
    let (project_file, project_leaf) = issue(authority, dir, PROJECT);
    let (own_file, own_leaf) = issue(authority, dir, OWN);
    let set = NameSet::new(vec![
        (PROJECT.to_string(), CertStore::open(project_file).unwrap()),
        (OWN.to_string(), CertStore::open(own_file).unwrap()),
    ])
    .unwrap();
    (set, project_leaf, own_leaf)
}

#[tokio::test]
async fn each_name_is_served_with_its_own_certificate_and_nothing_else_is() {
    let authority = authority();
    let dir = scratch("tls");
    let (set, project_leaf, own_leaf) = names(&authority, &dir);
    assert_eq!(handshake(&authority, set.clone(), Some(PROJECT)).await, Some(project_leaf.clone()));
    assert_eq!(handshake(&authority, set.clone(), Some(OWN)).await, Some(own_leaf.clone()));
    assert_ne!(project_leaf, own_leaf);
    // Case does not matter for a host name.
    assert_eq!(handshake(&authority, set.clone(), Some("CHAT.Example.NET")).await, Some(own_leaf));
    // A name that is not served, a sibling of a served name and no name at all get no certificate.
    assert_eq!(handshake(&authority, set.clone(), Some("other.example.org")).await, None);
    assert_eq!(handshake(&authority, set.clone(), Some("x.alice.example.org")).await, None);
    assert_eq!(handshake(&authority, set.clone(), None).await, None);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_set_needs_valid_distinct_names() {
    let authority = authority();
    let dir = scratch("set");
    let (file, _) = issue(&authority, &dir, PROJECT);
    let store = CertStore::open(&file).unwrap();
    assert!(NameSet::new(vec![]).is_none());
    assert!(NameSet::new(vec![("not a name".into(), store.clone())]).is_none());
    assert!(NameSet::new(vec![("203.0.113.9".into(), store.clone())]).is_none());
    assert!(NameSet::new(vec![(PROJECT.into(), store.clone()), (PROJECT.to_uppercase(), store.clone())]).is_none());
    let one = NameSet::new(vec![(PROJECT.into(), store)]).unwrap();
    assert_eq!(one.names(), vec![PROJECT.to_string()]);
    let _ = std::fs::remove_dir_all(dir);
}

fn app() -> Router {
    let configs = vec![PublicConfig::new(PROJECT, true).unwrap(), PublicConfig::new(OWN, true).unwrap()];
    public_router_names(configs, Router::new().fallback(any(|| async { "inner" }))).unwrap()
}

async fn call(router: &Router, method: &str, host: Option<&str>, origin: Option<&str>) -> StatusCode {
    let mut request = Request::builder().method(method).uri("/x");
    if let Some(host) = host {
        request = request.header(header::HOST, host);
    }
    if let Some(origin) = origin {
        request = request.header(header::ORIGIN, origin);
    }
    router.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap().status()
}

#[tokio::test]
async fn host_and_origin_are_checked_per_name() {
    let router = app();
    assert_eq!(call(&router, "GET", Some(PROJECT), None).await, StatusCode::OK);
    assert_eq!(call(&router, "GET", Some(OWN), None).await, StatusCode::OK);
    assert_eq!(call(&router, "GET", Some("CHAT.example.net:443"), None).await, StatusCode::OK);
    // A state-changing request needs the Origin of the very name in `Host`, not of the other name.
    assert_eq!(call(&router, "POST", Some(OWN), Some(&format!("https://{OWN}"))).await, StatusCode::OK);
    assert_eq!(call(&router, "POST", Some(PROJECT), Some(&format!("https://{PROJECT}"))).await, StatusCode::OK);
    assert_eq!(call(&router, "POST", Some(OWN), Some(&format!("https://{PROJECT}"))).await, StatusCode::FORBIDDEN);
    assert_eq!(call(&router, "POST", Some(PROJECT), Some(&format!("https://{OWN}"))).await, StatusCode::FORBIDDEN);
    assert_eq!(call(&router, "POST", Some(OWN), None).await, StatusCode::FORBIDDEN);
    // Any other host, a sibling, a port other than 443 and no host at all are refused.
    for host in [Some("other.example.org"), Some("x.chat.example.net"), Some("chat.example.net:8443"), Some("127.0.0.1"), None] {
        assert_eq!(call(&router, "GET", host, None).await, StatusCode::FORBIDDEN, "{host:?}");
    }
}

#[test]
fn a_router_needs_names_and_refuses_a_repeated_one() {
    let inner = Router::new();
    assert!(public_router_names(vec![], inner.clone()).is_none());
    let twice = vec![PublicConfig::new(OWN, false).unwrap(), PublicConfig::new("CHAT.example.net", false).unwrap()];
    assert!(public_router_names(twice, inner).is_none());
}

async fn port80(router: &Router, path: &str, host: Option<&str>) -> (StatusCode, Option<String>, String) {
    let mut request = Request::builder().method("GET").uri(path);
    if let Some(host) = host {
        request = request.header(header::HOST, host);
    }
    let response = router.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
    let status = response.status();
    let location = response.headers().get(header::LOCATION).map(|v| v.to_str().unwrap().to_string());
    let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
    (status, location, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn port_80_answers_the_challenge_and_redirects_each_name_to_itself() {
    let dir = scratch("p80");
    std::fs::write(dir.join("tok_en-1"), "tok_en-1.thumb").unwrap();
    std::fs::set_permissions(dir.join("tok_en-1"), std::fs::Permissions::from_mode(0o600)).unwrap();
    let router = challenge_router_names(&[PROJECT.to_string(), OWN.to_string()], dir.clone()).unwrap();
    let (status, _, body) = port80(&router, "/.well-known/acme-challenge/tok_en-1", Some(OWN)).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "tok_en-1.thumb"));
    let (status, _, body) = port80(&router, "/.well-known/acme-challenge/tok_en-1", Some("chat.example.net:80")).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "tok_en-1.thumb"));
    // The redirect goes to the host's own name, from the configured set, never to a made-up host.
    let (status, location, _) = port80(&router, "/anything", Some(PROJECT)).await;
    assert_eq!((status, location.as_deref()), (StatusCode::MOVED_PERMANENTLY, Some("https://alice.example.org/")));
    let (_, location, _) = port80(&router, "/anything", Some(OWN)).await;
    assert_eq!(location.as_deref(), Some("https://chat.example.net/"));
    // A host that is not served gets neither an answer nor a redirect.
    for host in [Some("evil.example.com"), Some("x.chat.example.net"), None] {
        let (status, location, body) = port80(&router, "/.well-known/acme-challenge/tok_en-1", host).await;
        assert_eq!((status, location, body.as_str()), (StatusCode::NOT_FOUND, None, ""), "{host:?}");
        assert_eq!(port80(&router, "/anything", host).await.0, StatusCode::NOT_FOUND);
    }
    assert!(challenge_router_names(&[], dir.clone()).is_none());
    assert!(challenge_router_names(&["bad name".to_string()], dir.clone()).is_none());
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_host_being_issued_its_first_certificate_gets_the_challenge_answer_only() {
    let dir = scratch("pending");
    let pending = dir.join("pending");
    std::fs::create_dir_all(&pending).unwrap();
    std::fs::write(dir.join("tok_en-1"), "tok_en-1.thumb").unwrap();
    std::fs::set_permissions(dir.join("tok_en-1"), std::fs::Permissions::from_mode(0o600)).unwrap();
    let router = challenge_router_names_pending(&[PROJECT.to_string()], dir.clone(), Some(pending.clone())).unwrap();
    let path = "/.well-known/acme-challenge/tok_en-1";
    // Not yet marked: 404, as before.
    assert_eq!(port80(&router, path, Some(OWN)).await.0, StatusCode::NOT_FOUND);
    let marker = std::fs::OpenOptions::new().write(true).create_new(true).open(pending.join(OWN)).unwrap();
    marker.set_permissions(std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(port80(&router, path, Some(OWN)).await.0, StatusCode::NOT_FOUND, "a crashed issuer leaves no permission");
    marker.lock().unwrap();
    let (status, _, body) = port80(&router, path, Some(OWN)).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "tok_en-1.thumb"));
    // Challenge only: no redirect, no other path; another host is still refused.
    let (status, location, _) = port80(&router, "/anything", Some(OWN)).await;
    assert_eq!((status, location), (StatusCode::NOT_FOUND, None));
    assert_eq!(port80(&router, path, Some("evil.example.com")).await.0, StatusCode::NOT_FOUND);
    // A marker for another name or a link does not open a host; removing the marker closes it at once.
    std::os::unix::fs::symlink(pending.join(OWN), pending.join("link.example.net")).unwrap();
    assert_eq!(port80(&router, path, Some("link.example.net")).await.0, StatusCode::NOT_FOUND);
    std::fs::remove_file(pending.join(OWN)).unwrap();
    assert_eq!(port80(&router, path, Some(OWN)).await.0, StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn simultaneous_test_folders_are_exclusively_owned() {
    let first = scratch("same");
    std::fs::write(first.join("sentinel"), b"keep").unwrap();
    let second = scratch("same");
    assert_ne!(first, second);
    assert_eq!(std::fs::read(first.join("sentinel")).unwrap(), b"keep");
    std::fs::remove_dir_all(first).unwrap();
    std::fs::remove_dir_all(second).unwrap();
}
