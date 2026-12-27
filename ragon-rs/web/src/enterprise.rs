//! Company sign-in's browser addresses (specs/DREAMFERENCE_ENTERPRISE_AUTH.md §3).
//!
//! `ragon web` owns the two addresses a browser visits, their cookie and their headers; every
//! decision is the accounts service's, asked over loopback under `/internal/enterprise/`. The
//! provider's answer arrives in the callback's query, which goes on as a request body and is
//! never logged or echoed. No Ragon token is ever in a URL: a finished sign-in waits at the
//! service and this browser fetches it once, with the cookie that started it.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::extract::ConnectInfo;
use axum::extract::Query;
use axum::extract::State;
use axum::http::Extensions;
use axum::http::HeaderMap;
use axum::http::HeaderValue;
use axum::http::StatusCode;
use axum::http::Uri;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::get;
use axum::routing::post;
use serde_json::Value;
use serde_json::json;

use crate::server::Server;

/// The browser handle. `Lax`, not `Strict`: the provider's redirect back must carry it.
pub const COOKIE: &str = "ragon_enterprise";
/// How long a finished sign-in waits for its browser, as the accounts service keeps it.
const HANDOFF_SECONDS: u64 = 60;
const MAX_QUERY_VALUE: usize = 4096;

/// The paths a browser reaches without a `ragon web` credential.
pub const PUBLIC_PATHS: &[&str] = &[
    "/auth/enterprise/start",
    "/auth/enterprise/callback",
    "/auth/enterprise/session",
    "/auth/enterprise/first",
    "/auth/enterprise/mode",
    "/auth/enterprise/home/start",
    "/auth/enterprise/home/session",
    "/auth/enterprise/test",
    "/auth/enterprise/test.js",
];

const TEST_HTML: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Test company sign-in</title></head>\
<body><h1>Test company sign-in</h1><p id=\"message\">Starting\u{2026}</p><script src=\"/auth/enterprise/test.js\"></script></body></html>";

/// The one-time ticket is in the fragment, which no server or proxy sees.
const TEST_JS: &str = r#"(function () {
  "use strict";
  var ticket = location.hash.slice(1);
  history.replaceState(null, "", location.pathname);
  var message = document.getElementById("message");
  fetch("/auth/enterprise/start", { method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ purpose: "test", ticket: ticket }) })
    .then(function (r) { return r.json().then(function (j) { return { ok: r.ok, body: j }; }); })
    .then(function (r) {
      if (r.ok && r.body.authorization_url) { location.assign(r.body.authorization_url); return; }
      message.textContent = r.body.error_description || "The test could not start.";
    })
    .catch(function () { message.textContent = "The test could not start."; });
})();
"#;

pub fn routes() -> Router<Arc<Server>> {
    Router::new()
        .route("/auth/enterprise/start", post(start))
        .route("/auth/enterprise/callback", get(callback))
        .route("/auth/enterprise/session", post(session))
        .route("/auth/enterprise/first", post(first))
        .route("/auth/enterprise/mode", get(mode))
        .route("/auth/enterprise/home/start", post(home_start))
        .route("/auth/enterprise/home/session", post(home_session))
        .route("/auth/enterprise/test", get(test_page))
        .route("/auth/enterprise/test.js", get(test_js))
}

async fn test_page() -> Response {
    page(StatusCode::OK, TEST_HTML.to_string())
}

async fn test_js() -> Response {
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], TEST_JS).into_response()
}

fn page(status: StatusCode, body: String) -> Response {
    (status, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], body).into_response()
}

fn json_answer(status: StatusCode, value: &Value) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json")], value.to_string()).into_response()
}

/// The browser the accounts service counts this call against: the one behind the node's own
/// reverse proxy, when there is one.
fn peer(server: &Server, extensions: &Extensions, headers: &HeaderMap) -> String {
    server.sign_in_peer(extensions.get::<ConnectInfo<SocketAddr>>().map(|info| info.0.ip()), headers)
}

/// Passes on a rate limit's seconds to wait as `Retry-After`.
fn retry_after(response: &mut Response, answer: &Value) {
    if let Some(wait) = answer["retry_after"].as_u64() {
        response.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(wait));
    }
}

fn set_cookie(response: &mut Response, value: &str, max_age: u64) {
    let cookie = format!("{COOKIE}={value}; Secure; HttpOnly; SameSite=Lax; Path=/auth/enterprise; Max-Age={max_age}");
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
}

fn handle(headers: &HeaderMap) -> String {
    let cookies = headers.get(header::COOKIE).and_then(|value| value.to_str().ok());
    crate::auth::cookie(cookies, COOKIE).unwrap_or_default().to_string()
}

fn unreachable() -> Value {
    json!({ "error": "server_error", "error_description": "The accounts service did not answer." })
}

/// A same-origin POST (the guard checks `Origin`): a transaction, its cookie and where to go.
async fn start(
    State(server): State<Arc<Server>>,
    extensions: Extensions,
    headers: HeaderMap,
    raw: axum::body::Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    let mut wanted = serde_json::Map::new();
    for name in ["purpose", "ticket", "return_to", "password"] {
        if let Some(value) = body.get(name).and_then(Value::as_str) {
            wanted.insert(name.to_string(), Value::from(value));
        }
    }
    // Only linking says who is asking: the accounts service checks that session and its password.
    let bearer = (body["purpose"].as_str() == Some("link"))
        .then(|| headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok()))
        .flatten();
    let Ok((status, answer)) = server.login.enterprise("start", &Value::Object(wanted), &peer(&server, &extensions, &headers), bearer).await else {
        return json_answer(StatusCode::BAD_GATEWAY, &unreachable());
    };
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    let (Some(url), Some(browser)) = (answer["authorization_url"].as_str(), answer["handle"].as_str()) else {
        let mut response = json_answer(status, &answer);
        retry_after(&mut response, &answer);
        return response;
    };
    let mut response = json_answer(status, &json!({ "authorization_url": url }));
    set_cookie(&mut response, browser, answer["max_age"].as_u64().unwrap_or(300));
    response
}

/// Where the provider sends the browser back.
async fn callback(
    State(server): State<Arc<Server>>,
    extensions: Extensions,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    // A query that does not parse is an empty one: the service refuses it.
    let query = Query::<HashMap<String, String>>::try_from_uri(&uri).map(|Query(map)| map).unwrap_or_default();
    let browser = handle(&headers);
    let mut fields = serde_json::Map::new();
    fields.insert("handle".to_string(), Value::from(browser.as_str()));
    for name in ["state", "code", "error", "iss"] {
        if let Some(value) = query.get(name).filter(|value| value.len() <= MAX_QUERY_VALUE) {
            fields.insert(name.to_string(), Value::from(value.as_str()));
        }
    }
    let answer = server.login.enterprise("callback", &Value::Object(fields), &peer(&server, &extensions, &headers), None).await;
    // Too many sign-ins wait for the provider: nothing was used up, so the cookie stays and the same
    // address works again.
    if let Ok((503, refused)) = &answer
        && refused["error"]["code"].as_str() == Some("provider_busy")
    {
        let wait = "Company sign-in is busy. Wait a moment and reload this page.";
        return page(StatusCode::SERVICE_UNAVAILABLE, result_page("Sign-in is busy", wait));
    }
    let Ok((200, answer)) = answer else {
        return page(StatusCode::BAD_GATEWAY, result_page("Sign-in failed", "The accounts service did not answer."));
    };
    let ok = answer["ok"].as_bool() == Some(true);
    if ok && answer["purpose"].as_str() == Some("signin") {
        // Only a registered local path: never somewhere the answer or the query could choose.
        let target = answer["return_to"].as_str().filter(|path| path.starts_with('/') && !path.starts_with("//")).unwrap_or("/signin");
        let mut response = (StatusCode::SEE_OTHER, [(header::LOCATION, target.to_string())]).into_response();
        // A first sign-in still has a username to choose: the service says how long it waits.
        set_cookie(&mut response, &browser, answer["max_age"].as_u64().unwrap_or(HANDOFF_SECONDS));
        return response;
    }
    let mut message = answer["message"].as_str().unwrap_or("Sign-in did not work.").to_string();
    let testing = answer["purpose"].as_str() == Some("test");
    if ok && testing {
        let identity = &answer["identity"];
        message = format!(
            "{message} Issuer {}, subject {}. Go back to the terminal.",
            identity["issuer"].as_str().unwrap_or("-"),
            identity["subject"].as_str().unwrap_or("-")
        );
    }
    let title = match (ok, answer["purpose"].as_str()) {
        (true, Some("link")) => "Company account linked",
        (true, _) => "Test passed",
        (false, Some("link")) => "Linking failed",
        (false, _) => "Sign-in failed",
    };
    let limited = answer["reason"].as_str() == Some("rate-limited");
    let status = match (ok, limited) {
        (true, _) => StatusCode::OK,
        (false, true) => StatusCode::TOO_MANY_REQUESTS,
        (false, false) => StatusCode::BAD_REQUEST,
    };
    let mut response = page(status, result_page(title, &message));
    // A limited callback consumed nothing: the cookie stays so that it can still be finished.
    if limited {
        retry_after(&mut response, &answer);
    } else {
        set_cookie(&mut response, "", 0);
    }
    response
}

fn result_page(title: &str, message: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{title}</title></head>\
<body><h1>{title}</h1><p>{}</p><p><a href=\"/signin\">Back to sign-in</a></p></body></html>",
        escape(message)
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The account a page's `{"remember_device": true}` asks the web page's cookie for: always the one
/// this server serves, never one the request names. `Ok(None)`: not asked. Err: no account is served.
fn browser_home(server: &Server, raw: &[u8]) -> Result<Option<String>, Response> {
    let body: Value = serde_json::from_slice(raw).unwrap_or(Value::Null);
    if body["remember_device"].as_bool() != Some(true) {
        return Ok(None);
    }
    server.served_account().map(Some).ok_or_else(|| json_answer(StatusCode::FORBIDDEN, &wrong_account()))
}

fn wrong_account() -> Value {
    json!({ "error": "wrong-account", "error_description": "That company account is not the one this home serves." })
}

/// The token set of the sign-in this browser just finished, once. With `remember_device` the
/// accounts service first matches the person to the account served, and the answer also sets the
/// cookie that opens the web page, as a password sign-in's does.
async fn session(State(server): State<Arc<Server>>, extensions: Extensions, headers: HeaderMap, raw: axum::body::Bytes) -> Response {
    let browser = handle(&headers);
    if browser.is_empty() {
        return json_answer(StatusCode::BAD_REQUEST, &json!({ "error": "invalid_grant", "error_description": "Sign in again." }));
    }
    let mut wanted = json!({ "handle": browser });
    match browser_home(&server, &raw) {
        Ok(Some(home)) => wanted["browser_home"] = Value::from(home),
        Ok(None) => {}
        Err(refused) => return refused,
    }
    let answer = server.login.enterprise("handoff", &wanted, &peer(&server, &extensions, &headers), None).await;
    let Ok((status, mut body)) = answer else {
        return json_answer(StatusCode::BAD_GATEWAY, &unreachable());
    };
    let Ok(device) = server.take_browser_cookie(&mut body, &headers, &extensions) else {
        return json_answer(StatusCode::BAD_GATEWAY, &unreachable());
    };
    let mut response = json_answer(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY), &body);
    set_cookie(&mut response, "", 0);
    if let Some(device) = device {
        response.headers_mut().append(header::SET_COOKIE, device);
    }
    response
}

/// A first sign-in's one step: without a `username`, what to show (the provider's label and a
/// proposed name); with one, the new account's token set. The cookie stays until that succeeds.
async fn first(
    State(server): State<Arc<Server>>,
    extensions: Extensions,
    headers: HeaderMap,
    raw: axum::body::Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    let browser = handle(&headers);
    if browser.is_empty() {
        return json_answer(StatusCode::BAD_REQUEST, &json!({ "error": "expired", "error_description": "Sign in again." }));
    }
    let wanted = json!({ "handle": browser, "username": body["username"].as_str().unwrap_or_default() });
    let Ok((status, answer)) = server.login.enterprise("first", &wanted, &peer(&server, &extensions, &headers), None).await else {
        return json_answer(StatusCode::BAD_GATEWAY, &unreachable());
    };
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    let signed_in = answer["access_token"].is_string();
    let mut response = json_answer(status, &answer);
    retry_after(&mut response, &answer);
    if signed_in {
        set_cookie(&mut response, "", 0);
    }
    response
}

/// Whether the login page shows the company button: the mode is Optional or Required and the
/// provider is set up. It says nothing else, and answers without a credential. `home` is true for
/// a page served at another origin than the provider's redirect: it signs in by a home
/// transaction (`home_start`, `home_session`).
async fn mode(State(server): State<Arc<Server>>, extensions: Extensions, headers: HeaderMap) -> Response {
    let host = headers.get(header::HOST).and_then(|value| value.to_str().ok()).unwrap_or_default();
    let Ok((_, answer)) = server.login.enterprise("mode", &json!({ "host": host }), &peer(&server, &extensions, &headers), None).await else {
        return json_answer(StatusCode::OK, &json!({ "enabled": false, "home": false }));
    };
    let mut response = json_answer(
        StatusCode::OK,
        &json!({ "enabled": answer["enabled"].as_bool().unwrap_or(false), "home": answer["home"].as_bool().unwrap_or(false) }),
    );
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The cookie that names a home's own handle: only this browser holds it, and only the hash of it
/// reaches the accounts service.
const HOME_COOKIE: &str = "ragon_home";
const HOME_SECONDS: u64 = 300;

fn home_cookie(response: &mut Response, value: &str, max_age: u64) {
    let cookie = format!("{HOME_COOKIE}={value}; Secure; HttpOnly; SameSite=Strict; Path=/auth/enterprise/home; Max-Age={max_age}");
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
}

fn home_origin(headers: &HeaderMap) -> String {
    headers.get(header::HOST).and_then(|value| value.to_str().ok()).unwrap_or_default().to_ascii_lowercase()
}

/// A home at another origin starts its sign-in: a code to enter in the primary's browser. The
/// handle is made here and kept in a cookie; the accounts service holds only its hash and this
/// origin.
async fn home_start(State(server): State<Arc<Server>>, extensions: Extensions, headers: HeaderMap) -> Response {
    let handle = crate::auth::random_hex(24);
    let wanted = json!({ "handle": handle, "origin": home_origin(&headers) });
    let Ok((status, answer)) = server.login.enterprise("home/start", &wanted, &peer(&server, &extensions, &headers), None).await else {
        return json_answer(StatusCode::BAD_GATEWAY, &unreachable());
    };
    let ok = status == 200;
    let mut response = json_answer(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY), &answer);
    retry_after(&mut response, &answer);
    if ok {
        home_cookie(&mut response, &handle, HOME_SECONDS);
    }
    response
}

/// The home's one fetch: while the person has not decided, the accounts service's word
/// (`authorization_pending`); once approved, the token set, but only for the account this home
/// serves. Any other account's tokens are dropped unread and the code is spent.
async fn home_session(State(server): State<Arc<Server>>, extensions: Extensions, headers: HeaderMap, raw: axum::body::Bytes) -> Response {
    let cookies = headers.get(header::COOKIE).and_then(|value| value.to_str().ok());
    let handle = crate::auth::cookie(cookies, HOME_COOKIE).unwrap_or_default().to_string();
    if handle.is_empty() {
        return json_answer(StatusCode::BAD_REQUEST, &json!({ "error": "expired_token", "error_description": "Start again." }));
    }
    let mut wanted = json!({ "handle": handle, "origin": home_origin(&headers) });
    match browser_home(&server, &raw) {
        Ok(Some(home)) => wanted["browser_home"] = Value::from(home),
        Ok(None) => {}
        Err(refused) => return refused,
    }
    let Ok((status, mut answer)) = server.login.enterprise("home/take", &wanted, &peer(&server, &extensions, &headers), None).await else {
        return json_answer(StatusCode::BAD_GATEWAY, &unreachable());
    };
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    let Ok(device) = server.take_browser_cookie(&mut answer, &headers, &extensions) else {
        return json_answer(StatusCode::BAD_GATEWAY, &unreachable());
    };
    if let Some(token) = answer["access_token"].as_str()
        && status == StatusCode::OK
    {
        // A home that serves no account yet gives its tokens only to a browser this machine
        // already trusts (its own session or a paired device); anyone else is refused.
        let mismatch = if server.served_account().is_some() {
            server.verify_served(token).await.is_none()
        } else {
            !server.authenticated("/api/auth/session", &headers)
        };
        let mut response = if mismatch {
            json_answer(StatusCode::FORBIDDEN, &wrong_account())
        } else {
            json_answer(StatusCode::OK, &answer)
        };
        home_cookie(&mut response, "", 0);
        if let Some(device) = device.filter(|_| !mismatch) {
            response.headers_mut().append(header::SET_COOKIE, device);
        }
        return response;
    }
    let mut response = json_answer(status, &answer);
    retry_after(&mut response, &answer);
    // Only an ended transaction drops the cookie; pending, slow-down, a rate limit or a failed
    // call to the service leaves it so the next poll can still take the session.
    if matches!(answer["error"].as_str(), Some("access_denied" | "expired_token" | "invalid_grant" | "wrong-account")) {
        home_cookie(&mut response, "", 0);
    }
    response
}

#[cfg(test)]
mod helper_tests {
    use super::*;

    #[test]
    fn escape_neutralises_markup_and_ampersand_first() {
        assert_eq!(escape("<a href=\"x\">&</a>"), "&lt;a href=&quot;x&quot;&gt;&amp;&lt;/a&gt;");
        // `&` is replaced before the others, so an entity is not double-escaped into `&amp;lt;`.
        assert_eq!(escape("<"), "&lt;");
    }

    #[test]
    fn result_page_escapes_the_message_and_links_back() {
        let page = result_page("Sign-in failed", "<script>alert(1)</script>");
        assert!(page.contains("<h1>Sign-in failed</h1>"));
        assert!(!page.contains("<script>"));
        assert!(page.contains("&lt;script&gt;"));
        assert!(page.contains("href=\"/signin\""));
    }

    #[test]
    fn retry_after_passes_only_a_numeric_wait() {
        let mut response = Response::new(axum::body::Body::empty());
        retry_after(&mut response, &json!({"retry_after": 17}));
        assert_eq!(response.headers().get(header::RETRY_AFTER).unwrap(), "17");
        for answer in [json!({}), json!({"retry_after": "17"}), json!({"retry_after": -1})] {
            let mut response = Response::new(axum::body::Body::empty());
            retry_after(&mut response, &answer);
            assert!(response.headers().get(header::RETRY_AFTER).is_none(), "{answer}");
        }
    }

    #[test]
    fn cookies_are_secure_httponly_and_scoped() {
        let mut response = Response::new(axum::body::Body::empty());
        set_cookie(&mut response, "abc", 600);
        let value = response.headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().to_string();
        assert_eq!(value, "ragon_enterprise=abc; Secure; HttpOnly; SameSite=Lax; Path=/auth/enterprise; Max-Age=600");
        // A value that cannot be a header leaves the response without a cookie.
        let mut response = Response::new(axum::body::Body::empty());
        set_cookie(&mut response, "a\nb", 600);
        assert!(response.headers().get(header::SET_COOKIE).is_none());

        let mut response = Response::new(axum::body::Body::empty());
        set_cookie(&mut response, "abc", 600);
        home_cookie(&mut response, "h1", 0);
        let all: Vec<_> = response.headers().get_all(header::SET_COOKIE).iter().map(|v| v.to_str().unwrap().to_string()).collect();
        assert_eq!(all.len(), 2, "home_cookie appends, never replaces the sign-in cookie");
        assert_eq!(all[1], "ragon_home=h1; Secure; HttpOnly; SameSite=Strict; Path=/auth/enterprise/home; Max-Age=0");
    }

    #[test]
    fn handle_and_home_origin_read_headers() {
        let mut headers = HeaderMap::new();
        assert_eq!(handle(&headers), "");
        assert_eq!(home_origin(&headers), "");
        headers.insert(header::COOKIE, HeaderValue::from_static("other=1; ragon_enterprise=tok; x=2"));
        headers.insert(header::HOST, HeaderValue::from_static("Home.Example.COM:8443"));
        assert_eq!(handle(&headers), "tok");
        assert_eq!(home_origin(&headers), "home.example.com:8443");
    }
}
