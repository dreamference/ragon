//! The emergency page of a secondary whose primary is down (ADMIN_UI RQ-25.1-25.3, row A31, T36).
//!
//! `/emergency` (the page and its script) and `/api/emergency` (status) and
//! `/api/emergency/{restart,promote}` answer only:
//!
//! - at the node itself (a loopback peer with no proxy in front, [`super::classify`]): from the
//!   local network or the overlay they are a path that does not exist;
//! - on a secondary (the node list does not hold the pinned primary): on a primary or a lone node
//!   they do not exist either, Admin mode is there;
//! - never for Ragon's own tools, a forwarder or a phone bridge (as `/api/admin/*`); a `Host` that
//!   is not one of this server's names (another site rebinding its name to loopback) is refused by
//!   `ragon web`'s guard before these routes.
//!
//! They take no account, cookie or token: the accounts live on the primary, which is down. Status
//! needs nothing more. Restart and promote need the emergency code that only
//! `sudo ragon-admin node emergency-code` mints at the node, and promote the backup passphrase;
//! both arrive in a JSON body from the page's own origin and go to `ragon-admin node emergency
//! <verb> --json` on standard input, which checks the code through the root helper and is the
//! single implementation (`dreamference/node/emergency.py`). Neither is logged or echoed.

use std::net::IpAddr;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use axum::extract::Request;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::get;
use axum::routing::post;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;

use super::Boxed;
use super::Interface;
use super::Reach;
use super::answer;
use super::classify;
use super::from_a_tool_or_forwarder;
use super::is_json;
use super::not_found;
use super::own_origin;
use crate::server::Server;

/// The page and its script.
pub const PAGE_HTML: &str = include_str!("../../static/emergency.html");
pub const PAGE_JS: &str = include_str!("../../static/emergency.js");

/// A body holds a code and a passphrase, nothing more.
// One escaped JSON surrogate pair can use twelve bytes per passphrase character.
const BODY_CAP: usize = 16 * 1024;
/// Restart starts the server in the background and answers at once; promote restores a backup.
const STATUS_TIMEOUT: Duration = Duration::from_secs(30);
const CHANGE_TIMEOUT: Duration = Duration::from_secs(180);
const RESPONSE_CAP: u64 = 64 * 1024;
/// Held while a restart or a promote runs: this node does one at a time.
static CHANGE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const BUSY: &str = "A restart or a promote is still running at this node. Check again in a few minutes.";
const NO_ANSWER_YET: &str = "This takes longer than expected and is still running at this node. Check again in a few minutes.";

/// Whether a path is one of the emergency page's: `ragon web`'s guard lets them through without a
/// device credential, because they judge the request themselves.
pub fn is_emergency_path(path: &str) -> bool {
    matches!(
        path,
        "/emergency"
            | "/emergency.js"
            | "/api/emergency"
            | "/api/emergency/restart"
            | "/api/emergency/promote"
    )
}

/// Runs the page's actions: `ragon-admin node emergency <verb> --json` with `body` on standard
/// input. `None` when there is nothing to run them with (the routes then do not exist).
pub trait Emergency: Send + Sync {
    fn call(&self, verb: &'static str, body: Value) -> Boxed<Option<Value>>;
}

/// No backend: a `ragon web` without the node's runtime.
pub struct NoEmergency;

impl Emergency for NoEmergency {
    fn call(&self, _verb: &'static str, _body: Value) -> Boxed<Option<Value>> {
        Box::pin(async { None })
    }
}

/// The node's `ragon-admin`.
pub struct AdminCommand {
    pub home: PathBuf,
    pub executable: PathBuf,
}

impl Emergency for AdminCommand {
    fn call(&self, verb: &'static str, body: Value) -> Boxed<Option<Value>> {
        let (home, executable) = (self.home.clone(), self.executable.clone());
        Box::pin(async move {
            let changes = verb != "status";
            let held = match changes.then(|| CHANGE.try_lock()).transpose() {
                Ok(held) => held,
                Err(_) => return Some(json!({ "ok": false, "error": BUSY })),
            };
            let program = ragon_safegit::programs::given(&executable).and_then(|program| program.into_program()).ok()?;
            let mut child = tokio::process::Command::from(program)
                .args(["node", "emergency", verb, "--json"])
                .current_dir(&home)
                .env("HOME", &home)
                .env("USERPROFILE", &home)
                // A passphrase or code with a non-ASCII letter must reach the Python side unchanged
                // on a node whose console code page is not UTF-8.
                .env("PYTHONUTF8", "1")
                .env("PYTHONIOENCODING", "utf-8")
                // A change that has begun is never stopped half-way.
                .kill_on_drop(!changes)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            let mut stdin = child.stdin.take()?;
            let mut stdout = child.stdout.take()?;
            let run = async move {
                let _held = held;
                stdin.write_all(body.to_string().as_bytes()).await.ok()?;
                drop(stdin);
                let mut text = Vec::new();
                (&mut stdout)
                    .take(RESPONSE_CAP)
                    .read_to_end(&mut text)
                    .await
                    .ok()?;
                child.wait().await.ok()?;
                serde_json::from_slice::<Value>(&text)
                    .ok()
                    .filter(Value::is_object)
            };
            if changes {
                to_its_end(run, CHANGE_TIMEOUT).await
            } else {
                tokio::time::timeout(STATUS_TIMEOUT, run).await.ok().flatten()
            }
        })
    }
}

/// Runs a change in a task of its own, so that neither a closed page nor the end of the wait ends it.
async fn to_its_end(
    run: impl Future<Output = Option<Value>> + Send + 'static,
    wait: Duration,
) -> Option<Value> {
    match tokio::time::timeout(wait, tokio::spawn(run)).await {
        Ok(answer) => answer.ok().flatten(),
        Err(_) => Some(json!({ "ok": false, "error": NO_ANSWER_YET })),
    }
}

pub fn routes() -> Router<Arc<Server>> {
    Router::new()
        .route("/emergency", get(page))
        .route("/emergency.js", get(script))
        .route("/api/emergency", get(status))
        .route("/api/emergency/restart", post(restart))
        .route("/api/emergency/promote", post(promote))
}

/// The node itself, a secondary, and not a tool, a forwarder or a bridge.
fn admitted(server: &Server, request: &Request) -> bool {
    let headers = request.headers();
    let peer: Option<IpAddr> = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip());
    let interface = request
        .extensions()
        .get::<Interface>()
        .map(|interface| interface.0);
    if classify(peer, interface, server.through_proxy(headers)) != Reach::Node {
        return false;
    }
    if from_a_tool_or_forwarder(headers) || server.is_bridge_caller(headers) {
        return false;
    }
    secondary(server)
}

/// A secondary pins a primary that is not in its own node list (a primary lists itself).
fn secondary(server: &Server) -> bool {
    let fleet = server.admin.parts().fleet;
    fleet
        .primary()
        .is_some_and(|primary| !fleet.nodes().iter().any(|node| node.id == primary))
}

fn no_store(response: Response) -> Response {
    let mut response = response;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

async fn page(State(server): State<Arc<Server>>, request: Request) -> Response {
    if !admitted(&server, &request) {
        return not_found();
    }
    no_store(
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            PAGE_HTML,
        )
            .into_response(),
    )
}

async fn script(State(server): State<Arc<Server>>, request: Request) -> Response {
    if !admitted(&server, &request) {
        return not_found();
    }
    no_store(
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
            PAGE_JS,
        )
            .into_response(),
    )
}

async fn status(State(server): State<Arc<Server>>, request: Request) -> Response {
    if !admitted(&server, &request) {
        return not_found();
    }
    let backend = server.admin.parts().emergency;
    match backend.call("status", json!({})).await {
        Some(value) => answer(StatusCode::OK, value),
        None => not_found(),
    }
}

async fn restart(State(server): State<Arc<Server>>, request: Request) -> Response {
    change(server, request, "restart").await
}

async fn promote(State(server): State<Arc<Server>>, request: Request) -> Response {
    change(server, request, "promote").await
}

/// The body the page sends: `code`, and `passphrase` for promote, strings only.
fn body_of(bytes: &[u8], verb: &str) -> Option<Value> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let object = value.as_object()?;
    let allowed: &[&str] = if verb == "promote" {
        &["code", "passphrase"]
    } else {
        &["code"]
    };
    if object.keys().any(|key| !allowed.contains(&key.as_str()))
        || object.values().any(|value| !value.is_string())
    {
        return None;
    }
    Some(value)
}

async fn change(server: Arc<Server>, request: Request, verb: &'static str) -> Response {
    if !admitted(&server, &request) {
        return not_found();
    }
    let headers: HeaderMap = request.headers().clone();
    if !own_origin(&server, &headers) || !is_json(&headers) {
        return answer(
            StatusCode::FORBIDDEN,
            json!({ "ok": false, "error": "This page's own form only." }),
        );
    }
    let Ok(bytes) = axum::body::to_bytes(request.into_body(), BODY_CAP).await else {
        return answer(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({ "ok": false, "error": "The request is too large." }),
        );
    };
    let Some(body) = body_of(&bytes, verb) else {
        return answer(
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "The request could not be read." }),
        );
    };
    if body["passphrase"]
        .as_str()
        .is_some_and(|passphrase| passphrase.chars().count() > crate::policy::ADMIN_SECRET_MAX)
    {
        return answer(
            StatusCode::BAD_REQUEST,
            json!({
                "ok": false,
                "error": format!("The backup passphrase may contain at most {} characters.",
                                 crate::policy::ADMIN_SECRET_MAX),
            }),
        );
    }
    let backend = server.admin.parts().emergency;
    match backend.call(verb, body).await {
        Some(value) => {
            let ok = value.get("ok").and_then(Value::as_bool) == Some(true);
            answer(
                if ok {
                    StatusCode::OK
                } else {
                    StatusCode::FORBIDDEN
                },
                value,
            )
        }
        None => not_found(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn the_command_runs_with_the_nodes_home_and_utf8_text_like_every_admin_command() {
        use std::os::unix::fs::PermissionsExt;
        let home = std::env::temp_dir().join(format!("ragon-emergency-env-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&home).unwrap();
        let stub = home.join("stub.sh");
        std::fs::write(
            &stub,
            "#!/bin/sh\ncat >/dev/null\nprintf '{\"utf8\":\"%s\",\"io\":\"%s\",\"profile\":\"%s\"}' \"$PYTHONUTF8\" \"$PYTHONIOENCODING\" \"$USERPROFILE\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        let command = AdminCommand { home: home.clone(), executable: stub };
        let mut seen = None;
        // The stub was just written: a fork elsewhere may briefly hold it busy.
        for _ in 0..50 {
            seen = command.call("status", json!({})).await;
            if seen.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(
            seen,
            Some(json!({ "utf8": "1", "io": "utf-8", "profile": home.to_string_lossy() }))
        );
    }

    #[tokio::test]
    async fn a_change_that_outlasts_the_wait_is_said_to_run_on_and_does() {
        let (done, ended) = tokio::sync::oneshot::channel();
        let run = async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            done.send(()).unwrap();
            None
        };
        let answer = to_its_end(run, Duration::from_millis(10)).await;
        assert_eq!(answer, Some(json!({ "ok": false, "error": NO_ANSWER_YET })));
        ended.await.unwrap();
    }

    #[test]
    fn a_body_holds_only_the_code_and_for_promote_the_passphrase() {
        assert!(body_of(br#"{"code":"12345678"}"#, "restart").is_some());
        assert!(body_of(br#"{"code":"1","passphrase":"p"}"#, "promote").is_some());
        assert!(body_of(br#"{"code":"1","passphrase":"p"}"#, "restart").is_none());
        assert!(body_of(br#"{"code":1}"#, "restart").is_none());
        assert!(body_of(br#"{"code":"1","node":"x"}"#, "promote").is_none());
        assert!(body_of(b"[]", "restart").is_none());
        assert!(body_of(b"not json", "restart").is_none());
    }

    #[test]
    fn the_body_cap_holds_the_longest_admin_passphrase_escaped() {
        let escaped: String = "\u{10000}"
            .repeat(crate::policy::ADMIN_SECRET_MAX)
            .encode_utf16()
            .map(|unit| format!("\\u{unit:04x}"))
            .collect();
        let body = format!(r#"{{"code":"12345678","passphrase":"{escaped}"}}"#);
        assert!(body.len() <= BODY_CAP, "{} > {BODY_CAP}", body.len());
        let parsed = body_of(body.as_bytes(), "promote").expect("a maximal passphrase body parses");
        assert_eq!(parsed["passphrase"].as_str().unwrap().chars().count(), crate::policy::ADMIN_SECRET_MAX);
    }

    #[test]
    fn only_its_own_paths_pass_the_guard() {
        for path in [
            "/emergency",
            "/emergency.js",
            "/api/emergency",
            "/api/emergency/restart",
            "/api/emergency/promote",
        ] {
            assert!(is_emergency_path(path), "{path}");
        }
        for path in [
            "/emergency/",
            "/api/emergency/other",
            "/api/emergencyx",
            "/api/admin/run",
            "/",
        ] {
            assert!(!is_emergency_path(path), "{path}");
        }
    }
}
