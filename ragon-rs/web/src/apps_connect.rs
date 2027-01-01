//! Connecting an App from the public page (gate spec PD-66; specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md row PW8).
//!
//! The built-in Google client is a desktop client: after consent Google sends the browser to
//! [`RETURN`], an address on the person's own computer where nothing answers. The person copies
//! that address from the address bar and pastes it into the page, so connecting needs no browser
//! on the node. Two routes, on the public listener only, both for a signed-in session:
//!
//! - `POST /api/apps/connect?app=<gmail|drive|calendar>` asks the Google service for the sign-in
//!   address, remembers its one-time `state` for this session and App for ten minutes, and answers
//!   `{"url": ...}`.
//! - `POST /api/apps/complete` with `{"app": ..., "pasted": ...}` takes that address, or the code
//!   in it. An address must carry the `state` this very session started for this App; a bare code
//!   is bound to the started request by PKCE, at Google. Used once.
//!
//! The session is the one the public credential verified (`public::authorize` puts it into the
//! request); these routes read no cookie and no header themselves. The Google service gets a
//! short credential the accounts service issues for the session's account, never the account's name.
//!
//! Fail closed: the air gap, a full table, an unknown App, an unusable value and a service error all
//! end in a fixed refusal. No answer and no log line carries a value the visitor sent.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{Query, Request, State};
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde_json::{Value, json};

use crate::public::VerifiedSession;
use crate::telegram_app::percent_decode;
use crate::web_login;

/// The Apps the page connects (`ragon-apps` `App::key`).
pub const APPS: [&str; 3] = ["gmail", "drive", "calendar"];
/// Where Google sends the browser after consent: the redirect of the built-in client.
pub const RETURN: &str = "http://localhost:8767/";
/// How long a started request stays valid.
pub const STATE_TTL: Duration = Duration::from_secs(600);
/// The most started requests at once, over all sessions; one session holds one for each App.
pub const MAX_PENDING: usize = 64;
/// The longest `state`, `code` or credential taken.
const MAX_VALUE: usize = 1024;
const MAX_URI_BYTES: usize = 8192;
/// The largest body of `/api/apps/complete`: a pasted address and its JSON.
const MAX_BODY: usize = 2 * MAX_URI_BYTES;

const SIGN_IN: &str = "Sign in first.";
const UNKNOWN_APP: &str = "Unknown app.";
const AIRGAPPED: &str = "/airgapped is on, so no App can be connected.";
const NO_CREDENTIAL: &str = "The accounts service did not let this page connect an App. Try again in a minute.";
const NO_SERVICE: &str = "The Google service did not answer.";
const TOO_MANY: &str = "Too many connections are waiting; try again in a few minutes.";
const NOT_STARTED: &str = "This does not belong to a connection started here in the last ten minutes. Press Connect and sign in again.";
const NOT_CONNECTED: &str = "The App was not connected. Press Connect again, and leave every box ticked on Google's page.";

/// Why the node's services did not do their part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The accounts service issued no credential for the session's account; Google saw nothing.
    NoCredential,
    /// The Google service could not be asked or refused.
    Service,
}

pub type Reply<'a, T> = Pin<Box<dyn Future<Output = Result<T, Failure>> + Send + 'a>>;

/// The node's Google service, as the page needs it. `authorization` is the session's own
/// `Bearer …` at the accounts service.
pub trait ConnectService: Send + Sync {
    /// The sign-in address for `app`; the `state` is in its query.
    fn begin<'a>(&'a self, authorization: &'a str, app: &'a str) -> Reply<'a, String>;
    /// Hands the service the `code` that came back with `state`.
    fn complete<'a>(&'a self, authorization: &'a str, state: &'a str, code: &'a str) -> Reply<'a, ()>;
}

/// The services of this node, on loopback.
pub struct LiveService {
    accounts: String,
    google: String,
}

impl LiveService {
    pub fn new(accounts: &str, google: &str) -> Self {
        Self { accounts: accounts.to_string(), google: google.to_string() }
    }

    /// The short credential that names the session's account to the Google service.
    async fn credential(&self, authorization: &str) -> Result<String, Failure> {
        let headers = [("Authorization", authorization), ("x-ragon-local", "1")];
        match web_login::call(&self.accounts, "POST", "/ragon/v1/apps/session", &headers, None).await {
            Ok((200, answer)) => answer["credential"].as_str().filter(|value| credential_ok(value)).map(str::to_string).ok_or(Failure::NoCredential),
            _ => Err(Failure::NoCredential),
        }
    }

    async fn google(&self, authorization: &str, path: &str, body: Option<&str>) -> Result<Value, Failure> {
        let credential = self.credential(authorization).await?;
        let headers = [("X-Ragon-Gmail-Token", credential.as_str())];
        match web_login::call(&self.google, "POST", path, &headers, body.map(|text| ("application/json", text))).await {
            Ok((200, answer)) => Ok(answer),
            _ => Err(Failure::Service),
        }
    }
}

impl ConnectService for LiveService {
    fn begin<'a>(&'a self, authorization: &'a str, app: &'a str) -> Reply<'a, String> {
        Box::pin(async move {
            let path = format!("/api/google/oauth/start?{}", web_login::form_encode(&[("app", app)]));
            let answer = self.google(authorization, &path, None).await?;
            answer["auth_url"].as_str().map(str::to_string).ok_or(Failure::Service)
        })
    }

    fn complete<'a>(&'a self, authorization: &'a str, state: &'a str, code: &'a str) -> Reply<'a, ()> {
        Box::pin(async move {
            let url = format!("{RETURN}?{}", web_login::form_encode(&[("state", state), ("code", code)]));
            let answer = self.google(authorization, "/api/google/oauth/complete", Some(&json!({ "url": url }).to_string())).await?;
            if answer["status"] == "ok" { Ok(()) } else { Err(Failure::Service) }
        })
    }
}

/// Whether `/airgapped` is on (`server::public_airgap_on`; tests pass their own).
pub type Airgap = Arc<dyn Fn() -> bool + Send + Sync>;

/// A session's store key and an App.
type Started = (String, String);

/// What the two routes share.
pub struct ConnectState {
    service: Arc<dyn ConnectService>,
    airgap: Airgap,
    pending: Mutex<HashMap<Started, (String, Instant)>>,
}

impl ConnectState {
    pub fn new(service: Arc<dyn ConnectService>, airgap: Airgap) -> Arc<Self> {
        Arc::new(Self { service, airgap, pending: Mutex::default() })
    }

    /// Keeps the `state` of a started request, in place of the one this session had for `app`.
    /// Public so that a test of the routes can fill the table.
    pub fn remember(&self, session: &str, app: &str, state: &str) -> bool {
        let mut pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
        pending.retain(|_, (_, started)| started.elapsed() < STATE_TTL);
        let key = (session.to_string(), app.to_string());
        if pending.len() >= MAX_PENDING && !pending.contains_key(&key) {
            return false;
        }
        pending.insert(key, (state.to_string(), Instant::now()));
        true
    }

    /// Takes out the `state` this session started for `app` and that has not expired. With `named`,
    /// only when it is that one: another session's or App's address leaves the request usable.
    fn take(&self, session: &str, app: &str, named: Option<&str>) -> Option<String> {
        let mut pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
        pending.retain(|_, (_, started)| started.elapsed() < STATE_TTL);
        let key = (session.to_string(), app.to_string());
        let (state, _) = pending.get(&key)?;
        if named.is_some_and(|named| named != state) {
            return None;
        }
        pending.remove(&key).map(|(state, _)| state)
    }
}

/// Both routes. They answer only a request that `public::authorize` gave its session.
pub fn routes(state: Arc<ConnectState>) -> Router {
    Router::new().route("/api/apps/connect", post(begin)).route("/api/apps/complete", post(complete)).with_state(state)
}

fn answer(status: StatusCode, body: &Value) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json")], body.to_string()).into_response()
}

fn refuse(status: StatusCode, text: &'static str) -> Response {
    answer(status, &json!({ "error": text }))
}

fn value_ok(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_VALUE && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~/+=%".contains(&b))
}

fn credential_ok(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_VALUE && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn query_of(uri: &Uri) -> HashMap<String, String> {
    if uri.query().is_some_and(|query| query.len() > MAX_URI_BYTES) {
        return HashMap::new();
    }
    Query::<HashMap<String, String>>::try_from_uri(uri).map(|q| q.0).unwrap_or_default()
}

/// The `state` and the `code` of what was pasted: the address the browser landed on (an address
/// bar may leave out `http://`), or the bare code. A code copied out of the address still has its
/// percent escapes: they are decoded once, as in the whole address, and a `+` stays a `+`.
fn parse_pasted(pasted: &str) -> Option<(Option<String>, String)> {
    let pasted = pasted.trim();
    let address = pasted.strip_prefix("http://").unwrap_or(pasted);
    let Some(query) = address.strip_prefix(&RETURN["http://".len()..]) else {
        return percent_decode(&pasted.replace('+', "%2B")).filter(|code| value_ok(code)).map(|code| (None, code));
    };
    let mut query = query_of(&format!("/{query}").parse().ok()?);
    let (state, code) = (query.remove("state")?, query.remove("code")?);
    (value_ok(&state) && value_ok(&code)).then_some((Some(state), code))
}

/// The verified session of `request`, when the air gap is off.
fn admitted(state: &ConnectState, request: &Request) -> Result<VerifiedSession, Response> {
    let session = request.extensions().get::<VerifiedSession>().cloned().ok_or_else(|| refuse(StatusCode::UNAUTHORIZED, SIGN_IN))?;
    if (state.airgap)() {
        return Err(refuse(StatusCode::FORBIDDEN, AIRGAPPED));
    }
    Ok(session)
}

fn failed(failure: Failure, text: &'static str) -> Response {
    match failure {
        Failure::NoCredential => refuse(StatusCode::SERVICE_UNAVAILABLE, NO_CREDENTIAL),
        Failure::Service => refuse(StatusCode::BAD_GATEWAY, text),
    }
}

async fn begin(State(state): State<Arc<ConnectState>>, request: Request) -> Response {
    let session = match admitted(&state, &request) {
        Ok(session) => session,
        Err(refusal) => return refusal,
    };
    let query = query_of(request.uri());
    let Some(app) = query.get("app").filter(|app| APPS.contains(&app.as_str())) else {
        return refuse(StatusCode::BAD_REQUEST, UNKNOWN_APP);
    };
    let url = match state.service.begin(session.authorization(), app).await {
        Ok(url) => url,
        Err(failure) => return failed(failure, NO_SERVICE),
    };
    let token = url.parse::<Uri>().ok().and_then(|uri| query_of(&uri).remove("state")).filter(|token| value_ok(token));
    let Some(token) = token.filter(|_| url.len() <= MAX_URI_BYTES && url.starts_with("https://")) else {
        return refuse(StatusCode::BAD_GATEWAY, NO_SERVICE);
    };
    if !state.remember(session.key(), app, &token) {
        return refuse(StatusCode::TOO_MANY_REQUESTS, TOO_MANY);
    }
    answer(StatusCode::OK, &json!({ "url": url }))
}

async fn complete(State(state): State<Arc<ConnectState>>, request: Request) -> Response {
    let session = match admitted(&state, &request) {
        Ok(session) => session,
        Err(refusal) => return refusal,
    };
    let body = axum::body::to_bytes(request.into_body(), MAX_BODY).await.ok();
    let body: Value = body.and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
    let Some(app) = body["app"].as_str().filter(|app| APPS.contains(app)) else {
        return refuse(StatusCode::BAD_REQUEST, UNKNOWN_APP);
    };
    let taken = body["pasted"].as_str().and_then(parse_pasted).and_then(|(named, code)| Some((state.take(session.key(), app, named.as_deref())?, code)));
    let Some((token, code)) = taken else {
        return refuse(StatusCode::BAD_REQUEST, NOT_STARTED);
    };
    match state.service.complete(session.authorization(), &token, &code).await {
        Ok(()) => answer(StatusCode::OK, &json!({ "status": "ok" })),
        Err(failure) => failed(failure, NOT_CONNECTED),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> Arc<ConnectState> {
        ConnectState::new(Arc::new(LiveService::new("", "")), Arc::new(|| false))
    }

    #[test]
    fn a_started_request_is_taken_once_by_its_session_and_app() {
        let s = state();
        assert!(s.remember("ann", "gmail", "abc"));
        assert_eq!(s.take("bob", "gmail", Some("abc")), None);
        assert_eq!(s.take("bob", "gmail", None), None);
        assert_eq!(s.take("ann", "drive", Some("abc")), None);
        assert_eq!(s.take("ann", "gmail", Some("other")), None);
        assert_eq!(s.take("ann", "gmail", Some("abc")).as_deref(), Some("abc"), "a refused try must leave it usable");
        assert_eq!(s.take("ann", "gmail", Some("abc")), None);
    }

    #[test]
    fn a_new_start_replaces_the_older_one() {
        let s = state();
        assert!(s.remember("ann", "gmail", "first"));
        assert!(s.remember("ann", "gmail", "second"));
        assert_eq!(s.take("ann", "gmail", Some("first")), None);
        assert_eq!(s.take("ann", "gmail", None).as_deref(), Some("second"));
    }

    #[test]
    fn the_table_is_full_at_max_pending() {
        let s = state();
        for i in 0..MAX_PENDING {
            assert!(s.remember(&format!("s{i}"), "gmail", "x"));
        }
        assert!(!s.remember("one-more", "gmail", "x"));
        assert!(s.remember("s0", "gmail", "again"), "a session may always start its own again");
        assert!(s.take("s0", "gmail", None).is_some());
        assert!(s.remember("one-more", "gmail", "x"));
    }

    #[test]
    fn an_expired_request_is_refused_and_pruned() {
        let s = state();
        let Some(old) = Instant::now().checked_sub(STATE_TTL + Duration::from_secs(1)) else { return };
        let late = |session: &str| s.pending.lock().unwrap().insert((session.into(), "gmail".into()), ("old".into(), old));
        late("ann");
        assert_eq!(s.take("ann", "gmail", Some("old")), None);
        late("ann");
        assert_eq!(s.take("ann", "gmail", None), None);
        for i in 0..MAX_PENDING {
            late(&format!("s{i}"));
        }
        assert!(s.remember("fresh", "gmail", "x"), "expired entries must not count against the limit");
        assert_eq!(s.pending.lock().unwrap().len(), 1);
    }

    #[test]
    fn what_was_pasted_is_the_return_address_or_a_bare_code() {
        let both = Some((Some("s1".to_string()), "4/0Ab".to_string()));
        assert_eq!(parse_pasted(" http://localhost:8767/?state=s1&code=4%2F0Ab&scope=a%20b\n"), both);
        assert_eq!(parse_pasted("localhost:8767/?code=4/0Ab&state=s1"), both);
        assert_eq!(parse_pasted("4/0Ab"), Some((None, "4/0Ab".to_string())));
        for bad in [
            "", "http://localhost:8767/", "http://localhost:8767/?state=s1&error=access_denied", "http://localhost:8767/?code=c1",
            "http://localhost:8767/?state=s1&code=a%0Ab", "https://localhost:8767/?state=s1&code=c1", "http://localhost:8767.example.org/?state=s1&code=c1",
            "https://evil.example.org/?state=s1&code=c1", "two words",
        ] {
            assert_eq!(parse_pasted(bad), None, "{bad}");
        }
        assert_eq!(parse_pasted(&format!("http://localhost:8767/?state=s1&code=c1&x={}", "x".repeat(MAX_URI_BYTES))), None);
    }

    #[test]
    fn a_copied_code_is_the_same_however_it_was_copied() {
        let code = |pasted: &str| parse_pasted(pasted).map(|(_, code)| code);
        for pasted in ["http://localhost:8767/?state=s1&code=4%2F0A%2Bb&scope=mail", "4%2F0A%2Bb", "4%2f0A%2bb", "4/0A+b"] {
            assert_eq!(code(pasted).as_deref(), Some("4/0A+b"), "{pasted}");
        }
        // Decoded once, and checked after that.
        assert_eq!(code("a%252Fb").as_deref(), Some("a%2Fb"));
        for bad in ["a%0Ab", "a%20b", "a%26b", "a%", "a%2", "a%zz", "a%FF", "%"] {
            assert_eq!(code(bad), None, "{bad}");
        }
        assert_eq!(code(&"%61".repeat(MAX_VALUE)), Some("a".repeat(MAX_VALUE)));
        assert_eq!(code(&"%61".repeat(MAX_VALUE + 1)), None);
    }

    #[test]
    fn values_are_limited_in_characters_and_length() {
        assert!(value_ok("4/0Aab-c._~+=%") && credential_ok("a.B_9-"));
        for bad in ["", "a b", "a<b", "a&b", "a\r\nb"] {
            assert!(!value_ok(bad) && !credential_ok(bad), "{bad:?}");
        }
        assert!(!credential_ok("a/b"));
        assert!(value_ok(&"a".repeat(MAX_VALUE)));
        assert!(!value_ok(&"a".repeat(MAX_VALUE + 1)));
    }

    #[test]
    fn query_of_parses_and_caps_the_uri() {
        let q = query_of(&"/x?state=s1&code=c1".parse().unwrap());
        assert_eq!(q.get("state").map(String::as_str), Some("s1"));
        let long: Uri = format!("/x?state={}", "a".repeat(MAX_URI_BYTES)).parse().unwrap();
        assert!(query_of(&long).is_empty());
        assert!(query_of(&"/x".parse::<Uri>().unwrap()).is_empty());
    }
}
