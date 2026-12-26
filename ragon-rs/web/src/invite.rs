//! The page behind an invite or reset link (specs/DREAMFERENCE_RAGON_ADMIN_UI.md T21, RQ-27.1): the
//! person who holds the link, or an invite's short code, chooses the password.
//!
//! Every decision is the accounts service's, asked over loopback. The one-time token is in the
//! link's fragment, which no server, proxy or referrer sees; the page's script takes it out of the
//! address and sends it in a request body, which is never logged or echoed. Both the token and the
//! chosen password would be readable on the way over plain HTTP, so another machine gets the page and
//! may post to it over an encrypted connection only.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::ConnectInfo;
use axum::extract::State;
use axum::http::Extensions;
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::http::Uri;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::get;
use axum::routing::post;
use serde_json::Value;
use serde_json::json;

use crate::access_i18n;
use crate::assets;
use crate::server::Server;
use crate::server::field;
use crate::server::html_localized;
use crate::server::limited;
use crate::web_login::invite_redeem_body;

/// The paths a browser reaches without a `ragon web` credential.
pub const PUBLIC_PATHS: &[&str] = &["/invite", "/invite.js", "/api/auth/invite/open", "/api/auth/invite/redeem"];

/// What a link can be; the page has a form for these and for nothing else.
const KINDS: &[&str] = &["invite", "reset"];

pub fn routes() -> Router<Arc<Server>> {
    Router::new()
        .route("/invite", get(page))
        .route("/invite.js", get(script))
        .route("/api/auth/invite/open", post(open))
        .route("/api/auth/invite/redeem", post(redeem))
}

async fn page(State(server): State<Arc<Server>>, extensions: Extensions, uri: Uri, headers: HeaderMap) -> Response {
    if server.private_way(&extensions, &headers) {
        return html_localized(StatusCode::OK, &access_i18n::localize(assets::INVITE_HTML, &headers));
    }
    // A link of before 0.9.12 has its token in the query: out of the address first.
    if uri.query().is_some() {
        return (StatusCode::SEE_OTHER, [(header::LOCATION, "/invite")]).into_response();
    }
    html_localized(StatusCode::FORBIDDEN, &access_i18n::localize(assets::INVITE_PLAIN_HTML, &headers))
}

async fn script(State(server): State<Arc<Server>>, extensions: Extensions, headers: HeaderMap) -> Response {
    if !server.private_way(&extensions, &headers) {
        return not_encrypted();
    }
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], assets::INVITE_JS).into_response()
}

fn not_encrypted() -> Response {
    refusal(StatusCode::FORBIDDEN, "not_encrypted", "This address is not encrypted. Ask an administrator for a new link.")
}

fn refusal(status: StatusCode, code: &str, message: &str) -> Response {
    (status, axum::Json(json!({ "error": { "code": code, "message": message } }))).into_response()
}

/// The service's answer to a step, down to what the page may learn: a good one is what `read` makes
/// of it, a refusal its code and sentence, and anything else is no answer at all.
fn told(answer: Result<(u16, Value, Option<String>), String>, read: impl Fn(&Value) -> Option<Value>) -> Response {
    match answer {
        Ok((200, body, _)) => match read(&body) {
            Some(body) => axum::Json(body).into_response(),
            None => refusal(StatusCode::BAD_GATEWAY, "unreadable", "The accounts service gave an answer that cannot be used."),
        },
        Ok((status, body, wait)) if status >= 400 => {
            let text = |name: &str| body["error"][name].as_str().unwrap_or_default();
            limited(Ok((status, json!({ "error": { "code": text("code"), "message": text("message") } }), wait)))
        }
        Ok(_) => refusal(StatusCode::BAD_GATEWAY, "unreadable", "The accounts service gave an answer that cannot be used."),
        Err(reason) => limited(Err(reason)),
    }
}

/// The browser that the accounts service counts wrong links against.
fn peer(server: &Server, extensions: &Extensions, headers: &HeaderMap) -> String {
    server.sign_in_peer(extensions.get::<ConnectInfo<SocketAddr>>().map(|info| info.0.ip()), headers)
}

/// The fields the page may send, and nothing else of its request.
fn sent(raw: &Bytes) -> Value {
    let body: Value = serde_json::from_slice(raw).unwrap_or(Value::Null);
    let text = |name| field(&body, name).unwrap_or_default();
    invite_redeem_body(text("secret"), text("username"), text("password"))
}

/// Whether a link still works, and whether it is an invite or a reset. It names nobody.
async fn open(State(server): State<Arc<Server>>, extensions: Extensions, headers: HeaderMap, raw: Bytes) -> Response {
    if !server.private_way(&extensions, &headers) {
        return not_encrypted();
    }
    let secret = json!({ "secret": sent(&raw)["secret"] });
    let answer = server.login.invite("open", &secret, &peer(&server, &extensions, &headers)).await;
    told(answer, |body| {
        let kind = body["kind"].as_str().filter(|kind| KINDS.contains(kind))?;
        Some(json!({ "kind": kind }))
    })
}

/// Sets the password. `sign_in` says whether this page's own sign-in takes the account: a server
/// serves one account, and the others sign in on their own devices.
async fn redeem(State(server): State<Arc<Server>>, extensions: Extensions, headers: HeaderMap, raw: Bytes) -> Response {
    if !server.private_way(&extensions, &headers) {
        return not_encrypted();
    }
    let answer = server.login.invite("redeem", &sent(&raw), &peer(&server, &extensions, &headers)).await;
    let served = server.served_account();
    told(answer, |body| {
        let (username, user_id) = (body["username"].as_str()?, body["user_id"].as_str()?);
        Some(json!({ "username": username, "sign_in": served.as_deref().is_none_or(|served| served == user_id) }))
    })
}
