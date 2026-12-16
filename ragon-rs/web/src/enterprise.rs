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

fn peer(extensions: &Extensions) -> String {
    extensions.get::<ConnectInfo<SocketAddr>>().map_or_else(|| "unknown".to_string(), |info| info.0.ip().to_string())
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
async fn start(State(server): State<Arc<Server>>, extensions: Extensions, raw: axum::body::Bytes) -> Response {
    let body: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    let mut wanted = serde_json::Map::new();
    for name in ["purpose", "ticket", "return_to"] {
        if let Some(value) = body.get(name).and_then(Value::as_str) {
            wanted.insert(name.to_string(), Value::from(value));
        }
    }
    let Ok((status, answer)) = server.login.enterprise("start", &Value::Object(wanted), &peer(&extensions)).await else {
        return json_answer(StatusCode::BAD_GATEWAY, &unreachable());
    };
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    let (Some(url), Some(browser)) = (answer["authorization_url"].as_str(), answer["handle"].as_str()) else {
        return json_answer(status, &answer);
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
    let answer = server.login.enterprise("callback", &Value::Object(fields), &peer(&extensions)).await;
    let Ok((200, answer)) = answer else {
        return page(StatusCode::BAD_GATEWAY, result_page("Sign-in failed", "The accounts service did not answer."));
    };
    let ok = answer["ok"].as_bool() == Some(true);
    if ok && answer["purpose"].as_str() == Some("signin") {
        // Only a registered local path: never somewhere the answer or the query could choose.
        let target = answer["return_to"].as_str().filter(|path| path.starts_with('/') && !path.starts_with("//")).unwrap_or("/signin");
        let mut response = (StatusCode::SEE_OTHER, [(header::LOCATION, target.to_string())]).into_response();
        set_cookie(&mut response, &browser, HANDOFF_SECONDS);
        return response;
    }
    let mut message = answer["message"].as_str().unwrap_or("Sign-in did not work.").to_string();
    if ok {
        let identity = &answer["identity"];
        message = format!(
            "{message} Issuer {}, subject {}. Go back to the terminal.",
            identity["issuer"].as_str().unwrap_or("-"),
            identity["subject"].as_str().unwrap_or("-")
        );
    }
    let title = if ok { "Test passed" } else { "Sign-in failed" };
    let status = if ok { StatusCode::OK } else { StatusCode::BAD_REQUEST };
    let mut response = page(status, result_page(title, &message));
    set_cookie(&mut response, "", 0);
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

/// The token set of the sign-in this browser just finished, once.
async fn session(State(server): State<Arc<Server>>, extensions: Extensions, headers: HeaderMap) -> Response {
    let browser = handle(&headers);
    if browser.is_empty() {
        return json_answer(StatusCode::BAD_REQUEST, &json!({ "error": "invalid_grant", "error_description": "Sign in again." }));
    }
    let answer = server.login.enterprise("handoff", &json!({ "handle": browser }), &peer(&extensions)).await;
    let Ok((status, body)) = answer else {
        return json_answer(StatusCode::BAD_GATEWAY, &unreachable());
    };
    let mut response = json_answer(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY), &body);
    set_cookie(&mut response, "", 0);
    response
}
