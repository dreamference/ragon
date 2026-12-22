//! Only the primary serves the web UI (owner 2026-12-20; specs/DREAMFERENCE_RAGON_ASK.md §4.6,
//! specs/DREAMFERENCE_AUTH.md §7).
//!
//! In an installation with several nodes the primary (`node-advertise.json` with `"auth":
//! "primary"`) serves the page and keeps the project folders. A secondary (one that pins `"primary":
//! "<node id>"`) serves none of it: its `ragon web serve` answers every request with a redirect to
//! the primary's page, so an old bookmark still lands there, and nothing else: no page, no static
//! files, no pairing, no API but one. The one is `/api/automations*`, which the primary dispatches
//! work to a member through (with that member's paired credential, checked by the server's own
//! router as before), because work started on the primary's page may still run on another node
//! (owner ruling 2); every other path is answered here and never reaches the server. The primary
//! is found by its node id when a request comes (the
//! `ragon` binary's network browse, given with [`set_finder`]); no address is ever stored, and an
//! answer is reused in memory for a few seconds only. A primary that cannot be found gets one plain
//! line. A single node (neither key) is its own primary and is unchanged.

use std::future::Future;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderValue, Request, StatusCode, header};
use axum::response::Response;
use serde_json::Value;
use tower::ServiceExt;

/// How long one browse's answer is reused for the requests that follow it (memory only).
pub const FRESH: Duration = Duration::from_secs(5);

/// This node's place in the installation, read as `NodeSettings.role()` reads it
/// (dreamference/node/node_settings.py): a pinned primary wins over `auth=primary`, and a missing,
/// unreadable or malformed file is a single node, so a broken file never turns a lone install's
/// page off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Role {
    Single,
    Primary,
    /// The pinned primary's node id.
    Secondary(String),
}

/// The role in `<home>/.config/dreamference/node-advertise.json`.
pub fn role(home: &Path) -> Role {
    let Ok(bytes) = std::fs::read(home.join(".config/dreamference/node-advertise.json")) else {
        return Role::Single;
    };
    let Ok(Value::Object(settings)) = serde_json::from_slice::<Value>(&bytes) else {
        return Role::Single;
    };
    if let Some(Value::String(id)) = settings.get("primary")
        && !id.is_empty()
    {
        return Role::Secondary(id.clone());
    }
    if settings.get("auth").and_then(Value::as_str) == Some("primary") {
        return Role::Primary;
    }
    Role::Single
}

/// The Labs switch for verifying the primary's HTTPS endpoint before using its web URL.
pub const AUTHENTICATE_PRIMARY_PAGE: &str = "authenticate_primary_page";

/// Whether this node has opted into authenticated primary-page discovery.
pub fn authenticate_primary_page(home: &Path) -> bool {
    std::fs::read_to_string(home.join(".config/dreamference/config.toml"))
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|table| table.get("labs")?.get(AUTHENTICATE_PRIMARY_PAGE)?.as_bool())
        .unwrap_or(false)
}

/// The primary's web origin, resolved by the launcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrimaryPage {
    pub url: String,
}

/// Finds the primary's page by its node id, now; `None` when it does not answer.
pub type Finder = Arc<dyn Fn(&str) -> Option<PrimaryPage> + Send + Sync>;

static FINDER: OnceLock<Finder> = OnceLock::new();

/// Sets how the primary is found (the `ragon` binary: one network browse for its id). Once per
/// process; without it no primary is ever found.
pub fn set_finder(finder: Finder) {
    let _ = FINDER.set(finder);
}

/// The primary's page now, or `None`. Runs the launcher's blocking discovery and verification.
pub fn find(node_id: &str) -> Option<PrimaryPage> {
    let page = FINDER.get().and_then(|finder| finder(node_id))?;
    page_base(&page.url).map(|url| PrimaryPage { url })
}

/// A base URL fit for a `Location`: `http(s)://` and an authority, nothing after it.
fn page_base(url: &str) -> Option<String> {
    let url = url.trim_end_matches('/');
    let rest = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://"))?;
    let clean = !rest.is_empty()
        && !rest.contains(['/', '?', '#', '@', '\\'])
        && rest.chars().all(|c| c.is_ascii_graphic());
    clean.then(|| url.to_string())
}

/// The short display form of a node id, `node-<8 hex>` (as `NodeSettings.short_id`): never a host
/// name or an address.
pub fn short_id(node_id: &str) -> String {
    let id = node_id.trim();
    let hex = |part: &str, len: usize| part.len() == len && part.chars().all(|c| c.is_ascii_hexdigit());
    if let Some(rest) = id.strip_prefix("node-")
        && hex(rest, 8)
    {
        return format!("node-{}", rest.to_ascii_lowercase());
    }
    let parts: Vec<&str> = id.split('-').collect();
    if parts.len() == 5 && parts.iter().zip([8, 4, 4, 4, 12]).all(|(part, len)| hex(part, len)) {
        return format!("node-{}", parts[0].to_ascii_lowercase());
    }
    "node-unknown".to_string()
}

/// The one line `ragon web serve` says on a secondary, and `ragon web open|pair|status` there.
pub fn secondary_line(node_id: &str, page: Option<&PrimaryPage>) -> String {
    match page {
        Some(page) => format!(
            "This node is not the primary: Ragon's web UI is on the primary node, {}, at {}/ (this node only sends browsers there).",
            short_id(node_id),
            page.url
        ),
        None => format!(
            "This node is not the primary: Ragon's web UI is on the primary node, {}, which cannot be found on the network right now (this node only sends browsers there).",
            short_id(node_id)
        ),
    }
}

/// The plain line a browser gets when the primary cannot be found.
pub fn not_found_line(node_id: &str) -> String {
    let at_the_node = if cfg!(target_os = "linux") {
        " If it stays away, `ragon-admin node emergency status` at this node shows what to do."
    } else {
        ""
    };
    format!(
        "Ragon's web UI is on the primary node, {}, and it cannot be found on the network right now. Try again once it is back.{at_the_node}",
        short_id(node_id)
    )
}

/// The redirect for one request: the primary's page at the same path. The query is dropped (it may
/// carry a one-time code meant for this node) and so is everything the request says about hosts:
/// the target comes from the primary's advertisement alone.
pub fn location(page: &PrimaryPage, path: &str) -> String {
    let path = if path.starts_with('/') && !path.starts_with("//") { path } else { "/" };
    format!("{}{path}", page.url)
}

/// What answers a secondary's port: the primary's id and the last browse.
struct Redirector {
    primary: String,
    last: tokio::sync::Mutex<Option<(Instant, Option<PrimaryPage>)>>,
}

impl Redirector {
    /// The primary's page: one browse at a time, its answer reused for [`FRESH`].
    async fn page(&self) -> Option<PrimaryPage> {
        let mut last = self.last.lock().await;
        if let Some((at, page)) = last.as_ref()
            && at.elapsed() < FRESH
        {
            return page.clone();
        }
        let id = self.primary.clone();
        let page = tokio::task::spawn_blocking(move || find(&id)).await.ok().flatten();
        *last = Some((Instant::now(), page.clone()));
        page
    }
}

fn plain(status: StatusCode, line: &str) -> Response {
    let mut response = Response::new(Body::from(format!("{line}\n")));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    response
}

async fn answer(redirector: Arc<Redirector>, request: Request<Body>) -> Response {
    let Some(page) = redirector.page().await else {
        return plain(StatusCode::SERVICE_UNAVAILABLE, &not_found_line(&redirector.primary));
    };
    let target = location(&page, request.uri().path());
    let Ok(value) = HeaderValue::from_str(&target) else {
        return plain(StatusCode::SERVICE_UNAVAILABLE, &not_found_line(&redirector.primary));
    };
    // 307: temporary, so no browser keeps this node as moved for good when the primary moves.
    let mut response = plain(StatusCode::TEMPORARY_REDIRECT, &format!("Ragon's web UI is on the primary node: {target}"));
    response.headers_mut().insert(header::LOCATION, value);
    response
}

/// The paths a secondary still serves: the automations API the primary dispatches work through.
pub fn kept(path: &str) -> bool {
    path == "/api/automations" || path.starts_with("/api/automations/")
}

/// The whole of a secondary's web server: [`kept`] paths go to `api` (the server's own router, with
/// its credential and `Host` checks), every other method and path gets [`answer`].
fn router(redirector: Arc<Redirector>, api: Option<Router>) -> Router {
    Router::new().fallback(move |request: Request<Body>| {
        let redirector = redirector.clone();
        let api = api.clone();
        async move {
            if let Some(api) = api.filter(|_| kept(request.uri().path())) {
                return api.oneshot(request).await.unwrap_or_else(|never| match never {});
            }
            answer(redirector, request).await
        }
    })
}

/// Serves the redirect on `listeners` (over HTTPS too where `tls` is set, so an `https://`
/// bookmark is sent on as well) until `shutdown`, with the [`kept`] paths answered by `server`.
pub async fn serve(
    listeners: Vec<tokio::net::TcpListener>,
    tls: Option<Arc<rustls::ServerConfig>>,
    primary: String,
    server: Option<Arc<crate::server::Server>>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let redirector = Arc::new(Redirector { primary, last: tokio::sync::Mutex::new(None) });
    let api = server.clone().map(crate::server::router);
    let (stop, _) = tokio::sync::broadcast::channel::<()>(1);
    let mut tasks = Vec::new();
    for listener in listeners {
        let mut stopped = stop.subscribe();
        let stopped = async move {
            let _ = stopped.recv().await;
        };
        let app = router(redirector.clone(), api.clone());
        // The peer's address, as the server's own router reads it (server::serve_with).
        match &tls {
            None => {
                let app = app.into_make_service_with_connect_info::<std::net::SocketAddr>();
                tasks.push(tokio::spawn(async move { axum::serve(listener, app).with_graceful_shutdown(stopped).await }));
            }
            Some(config) => {
                let listener = crate::tls::SniffingListener::new(listener, config.clone())?;
                let app = app
                    .layer(axum::middleware::map_request(crate::tls::peer_as_socket_addr))
                    .into_make_service_with_connect_info::<crate::tls::Peer>();
                tasks.push(tokio::spawn(async move { axum::serve(listener, app).with_graceful_shutdown(stopped).await }));
            }
        }
    }
    shutdown.await;
    let _ = stop.send(());
    for task in tasks {
        let _ = task.await;
    }
    if let Some(server) = server {
        server.app_server.stop_child().await;
        let _ = std::fs::remove_file(server.marker_path());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home_with(text: Option<&str>) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        if let Some(text) = text {
            let dir = home.path().join(".config/dreamference");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("node-advertise.json"), text).unwrap();
        }
        home
    }

    #[test]
    fn the_role_is_read_as_the_python_reader_reads_it() {
        let id = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001";
        assert_eq!(role(home_with(None).path()), Role::Single);
        assert_eq!(role(home_with(Some("not json")).path()), Role::Single);
        assert_eq!(role(home_with(Some("[1]")).path()), Role::Single);
        assert_eq!(role(home_with(Some(r#"{"advertise": true}"#)).path()), Role::Single);
        assert_eq!(role(home_with(Some(r#"{"auth": "primary"}"#)).path()), Role::Primary);
        assert_eq!(role(home_with(Some(&format!(r#"{{"primary": "{id}"}}"#))).path()), Role::Secondary(id.into()));
        // The pin wins over auth=primary; an empty pin is no pin.
        assert_eq!(role(home_with(Some(&format!(r#"{{"auth": "primary", "primary": "{id}"}}"#))).path()), Role::Secondary(id.into()));
        assert_eq!(role(home_with(Some(r#"{"auth": "primary", "primary": ""}"#)).path()), Role::Primary);
        assert_eq!(role(home_with(Some(r#"{"primary": 5}"#)).path()), Role::Single);
    }

    #[test]
    fn the_redirect_keeps_the_path_and_drops_everything_else() {
        let page = PrimaryPage { url: "http://192.0.2.7:3100".into() };
        assert_eq!(location(&page, "/pair"), "http://192.0.2.7:3100/pair");
        assert_eq!(location(&page, "/"), "http://192.0.2.7:3100/");
        // A scheme-relative path could name another host: it becomes the root.
        assert_eq!(location(&page, "//evil.example/x"), "http://192.0.2.7:3100/");
        assert_eq!(location(&page, ""), "http://192.0.2.7:3100/");
        assert_eq!(page_base("http://192.0.2.7:3100/").as_deref(), Some("http://192.0.2.7:3100"));
        assert_eq!(page_base("http://[fe80::1%25eth0]:3100").as_deref(), Some("http://[fe80::1%25eth0]:3100"));
        assert_eq!(page_base("http://user@host:3100"), None);
        assert_eq!(page_base("http://host:3100/x"), None);
        assert_eq!(page_base("javascript:alert(1)"), None);
    }

    #[test]
    fn lines_name_the_primary_by_its_short_id_only() {
        let id = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001";
        assert_eq!(short_id(id), "node-7c1e0c7a");
        assert_eq!(short_id("node-7C1E0C7A"), "node-7c1e0c7a");
        assert_eq!(short_id("host.local"), "node-unknown");
        let found = secondary_line(id, Some(&PrimaryPage { url: "http://192.0.2.7:3100".into() }));
        assert!(found.contains("node-7c1e0c7a") && found.contains("http://192.0.2.7:3100/"), "{found}");
        assert!(secondary_line(id, None).contains("cannot be found"));
        assert_eq!(not_found_line(id).lines().count(), 1);
    }

    #[test]
    fn only_the_automations_api_is_kept() {
        assert!(kept("/api/automations") && kept("/api/automations/runs/1"));
        for path in ["/", "/api/automationsx", "/api/threads", "/healthz", "/pair", "/api", "/api/automations/../x"] {
            assert_eq!(kept(path), path.starts_with("/api/automations/"), "{path}");
        }
    }
}
