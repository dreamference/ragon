//! The page behind an invite or reset link (specs/DREAMFERENCE_RAGON_ADMIN_UI.md T21, RQ-27.1): the
//! person who holds the link, or an invite's short code, chooses the password.
//!
//! Every decision is the accounts service's, asked over loopback. The one-time token is in the
//! link's fragment, which no server, proxy or referrer sees; the page's script takes it out of the
//! address and sends it in a request body, which is never logged or echoed.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::ConnectInfo;
use axum::extract::State;
use axum::http::Extensions;
use axum::http::HeaderMap;
use axum::http::StatusCode;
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

pub fn routes() -> Router<Arc<Server>> {
    Router::new()
        .route("/invite", get(page))
        .route("/invite.js", get(script))
        .route("/api/auth/invite/open", post(open))
        .route("/api/auth/invite/redeem", post(redeem))
}

async fn page(headers: HeaderMap) -> Response {
    html_localized(StatusCode::OK, &access_i18n::localize(assets::INVITE_HTML, &headers))
}

async fn script() -> Response {
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], assets::INVITE_JS).into_response()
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
    let secret = json!({ "secret": sent(&raw)["secret"] });
    limited(server.login.invite("open", &secret, &peer(&server, &extensions, &headers)).await)
}

/// Sets the password. `sign_in` says whether this page's own sign-in takes the account: a server
/// serves one account, and the others sign in on their own devices.
async fn redeem(State(server): State<Arc<Server>>, extensions: Extensions, headers: HeaderMap, raw: Bytes) -> Response {
    let mut answer = server.login.invite("redeem", &sent(&raw), &peer(&server, &extensions, &headers)).await;
    if let Ok((200, body, _)) = &mut answer {
        let sign_in = server.served_account().is_none_or(|served| body["user_id"] == served.as_str());
        *body = json!({ "username": body["username"], "sign_in": sign_in });
    }
    limited(answer)
}
