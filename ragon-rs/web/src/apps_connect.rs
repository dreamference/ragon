//! Connecting an App from the public page (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md PW-36, row PW8).
//!
//! The connector's sign-in opens in the visitor's own browser, and its callback returns through
//! the public name to the node (`https://<name>/apps/callback`), so connecting needs no browser on
//! the node itself. Two routes, both on the public listener only:
//!
//! - `POST /api/apps/connect?app=<gmail|drive|calendar>` needs a signed-in session (the same
//!   credential every other route takes). It asks the Google service for the sign-in address and
//!   the one-time `state`, remembers the `state` for ten minutes, and answers `{"url": ...}`.
//! - `GET /apps/callback?state=..&code=..` is the return of the visitor's browser from the
//!   connector. A cross-site navigation does not carry the `SameSite=Strict` session cookie, so the
//!   credential here is the `state`: one this node issued, unexpired, used once. Anything else is
//!   refused with a fixed answer; the service sees no `code` that did not come with such a `state`.
//!
//! Fail closed: a full table, an unknown app, an unusable value and a service error all end in a
//! fixed refusal, and no answer carries a value the visitor sent.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::json;

use crate::server::Server;

/// The Apps the page connects (`ragon-apps` `App::key`).
pub const APPS: [&str; 3] = ["gmail", "drive", "calendar"];
/// How long a `state` stays valid.
pub const STATE_TTL: Duration = Duration::from_secs(600);
/// The most connects waiting for their callback at once.
pub const MAX_PENDING: usize = 16;
/// The longest `state` or `code` taken.
const MAX_VALUE: usize = 1024;
const MAX_URI_BYTES: usize = 8192;

pub type Reply<'a, T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'a>>;

/// The node's Google service, as the page needs it. The real one speaks to loopback; tests use a
/// stand-in.
pub trait ConnectService: Send + Sync {
    /// The sign-in address for `app` with `redirect` as the callback, and the `state` the service
    /// will expect back.
    fn begin<'a>(&'a self, app: &'a str, redirect: &'a str) -> Reply<'a, (String, String)>;
    /// Hands the service the `code` that came back with `state`.
    fn complete<'a>(&'a self, state: &'a str, code: &'a str) -> Reply<'a, ()>;
}

/// What the two routes share.
pub struct ConnectState {
    name: String,
    service: Arc<dyn ConnectService>,
    pending: Mutex<HashMap<String, Instant>>,
}

impl ConnectState {
    pub fn new(name: &str, service: Arc<dyn ConnectService>) -> Arc<Self> {
        Arc::new(Self { name: name.to_string(), service, pending: Mutex::default() })
    }

    /// The callback address registered with the connector for this node.
    pub fn redirect(&self) -> String {
        format!("https://{}/apps/callback", self.name)
    }

    fn remember(&self, state: &str) -> bool {
        let now = Instant::now();
        let mut pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
        pending.retain(|_, issued| now.duration_since(*issued) < STATE_TTL);
        if pending.len() >= MAX_PENDING {
            return false;
        }
        pending.insert(state.to_string(), now);
        true
    }

    /// Takes `state` out: true once for a state this node issued and that has not expired.
    fn take(&self, state: &str) -> bool {
        let mut pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
        pending.remove(state).is_some_and(|issued| issued.elapsed() < STATE_TTL)
    }
}

/// Both routes. `server` judges the session of the connect request.
pub fn routes(server: Arc<Server>, state: Arc<ConnectState>) -> Router {
    let connect = {
        let (server, state) = (server, state.clone());
        post(move |uri: Uri, headers: HeaderMap| {
            let (server, state) = (server.clone(), state.clone());
            async move { begin(server, state, uri, headers).await }
        })
    };
    let callback = get(callback).with_state(state);
    Router::new().route("/api/apps/connect", connect).route("/apps/callback", callback)
}

fn plain(status: StatusCode, text: &'static str) -> Response {
    (status, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response()
}

fn value_ok(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_VALUE && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~/+=%".contains(&b))
}

fn query_of(uri: &Uri) -> HashMap<String, String> {
    if uri.query().is_some_and(|query| query.len() > MAX_URI_BYTES) {
        return HashMap::new();
    }
    Query::<HashMap<String, String>>::try_from_uri(uri).map(|q| q.0).unwrap_or_default()
}

async fn begin(server: Arc<Server>, state: Arc<ConnectState>, uri: Uri, headers: HeaderMap) -> Response {
    if !server.authenticated(uri.path(), &headers) {
        return plain(StatusCode::UNAUTHORIZED, "Sign in first.\n");
    }
    let query = query_of(&uri);
    let Some(app) = query.get("app").filter(|app| APPS.contains(&app.as_str())) else {
        return plain(StatusCode::BAD_REQUEST, "Unknown app.\n");
    };
    let Ok((url, token)) = state.service.begin(app, &state.redirect()).await else {
        return plain(StatusCode::BAD_GATEWAY, "The Google service did not answer.\n");
    };
    if !value_ok(&token) || url.len() > MAX_URI_BYTES || !url.starts_with("https://") {
        return plain(StatusCode::BAD_GATEWAY, "The Google service did not answer.\n");
    }
    if !state.remember(&token) {
        return plain(StatusCode::TOO_MANY_REQUESTS, "Too many connections are waiting; try again in a few minutes.\n");
    }
    (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], json!({ "url": url }).to_string()).into_response()
}

async fn callback(State(state): State<Arc<ConnectState>>, uri: Uri) -> Response {
    let query = query_of(&uri);
    let Some(token) = query.get("state").filter(|value| value_ok(value)) else {
        return plain(StatusCode::BAD_REQUEST, "This connection link is not valid.\n");
    };
    if !state.take(token) {
        return plain(StatusCode::BAD_REQUEST, "This connection link is not valid.\n");
    }
    // The connector's refusal (the visitor said no) ends the attempt; the state is already spent.
    let Some(code) = query.get("code").filter(|value| value_ok(value)) else {
        return plain(StatusCode::BAD_REQUEST, "The account was not connected.\n");
    };
    match state.service.complete(token, code).await {
        Ok(()) => plain(StatusCode::OK, "Connected. You can close this page.\n"),
        Err(_) => plain(StatusCode::BAD_GATEWAY, "The account was not connected.\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Nothing;
    impl ConnectService for Nothing {
        fn begin<'a>(&'a self, _app: &'a str, _redirect: &'a str) -> Reply<'a, (String, String)> {
            Box::pin(async { Err("no".to_string()) })
        }
        fn complete<'a>(&'a self, _state: &'a str, _code: &'a str) -> Reply<'a, ()> {
            Box::pin(async { Err("no".to_string()) })
        }
    }

    fn state() -> Arc<ConnectState> {
        ConnectState::new("box.example", Arc::new(Nothing))
    }

    #[test]
    fn redirect_names_the_public_callback() {
        assert_eq!(state().redirect(), "https://box.example/apps/callback");
    }

    #[test]
    fn a_state_is_taken_once() {
        let s = state();
        assert!(s.remember("abc"));
        assert!(s.take("abc"));
        assert!(!s.take("abc"));
        assert!(!s.take("never-issued"));
    }

    #[test]
    fn the_table_is_full_at_max_pending() {
        let s = state();
        for i in 0..MAX_PENDING {
            assert!(s.remember(&format!("s{i}")));
        }
        assert!(!s.remember("one-more"));
        assert!(s.take("s0"));
        assert!(s.remember("one-more"));
    }

    #[test]
    fn an_expired_state_is_refused_and_pruned() {
        let s = state();
        let old = Instant::now().checked_sub(STATE_TTL + Duration::from_secs(1));
        let Some(old) = old else { return };
        s.pending.lock().unwrap().insert("old".to_string(), old);
        assert!(!s.take("old"));
        for i in 0..MAX_PENDING - 1 {
            assert!(s.remember(&format!("s{i}")));
        }
        s.pending.lock().unwrap().insert("old2".to_string(), old);
        assert!(s.remember("fresh"), "expired entries must not count against the limit");
        assert!(!s.pending.lock().unwrap().contains_key("old2"));
    }

    #[test]
    fn value_ok_limits_characters_and_length() {
        assert!(value_ok("4/0Aab-c._~+=%"));
        assert!(!value_ok(""));
        assert!(!value_ok("a b"));
        assert!(!value_ok("a<b"));
        assert!(!value_ok("a&b"));
        assert!(value_ok(&"a".repeat(MAX_VALUE)));
        assert!(!value_ok(&"a".repeat(MAX_VALUE + 1)));
    }

    #[test]
    fn query_of_parses_and_caps_the_uri() {
        let uri: Uri = "/apps/callback?state=s1&code=c1".parse().unwrap();
        let q = query_of(&uri);
        assert_eq!(q.get("state").map(String::as_str), Some("s1"));
        assert_eq!(q.get("code").map(String::as_str), Some("c1"));
        let long: Uri = format!("/x?state={}", "a".repeat(MAX_URI_BYTES)).parse().unwrap();
        assert!(query_of(&long).is_empty());
        assert!(query_of(&"/x".parse::<Uri>().unwrap()).is_empty());
    }
}
