//! The Account page and its way to the primary (specs/DREAMFERENCE_AUTH.md §12, §14.4).
//!
//! `/account` is a static page and `/account.js` its script: identity, sessions, API keys, phone
//! bindings and usage for everyone, and the users list for an admin. The page keeps the user's JWT
//! in the browser's local storage (`/oauth/token`, the password grant) and calls the primary's
//! `/ragon/v1/*` routes through this server, because the page's policy lets it talk to its own
//! origin only. The proxy changes nothing: method, path, query, body, `Authorization` and
//! `Content-Type` go to the accounts service, and its status, body and content type come back, so
//! every rule (who may call what, the last-admin guard) stays the service's. Plain HTTP to the
//! primary's gate only, as the forge proxy. The one header it adds is `X-Ragon-Peer`, the browser's
//! address: this server reaches the gate from loopback, and the gate must not take a phone's request
//! for one made on the node (the first account is made on the node only, AUTH §8.6).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::extract::Request;
use axum::extract::State;
use axum::http::StatusCode;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use hyper_util::rt::TokioIo;

use crate::assets;
use crate::server::Server;

/// Where the primary's gate answers when nothing else is configured.
pub const DEFAULT_ACCOUNTS_URL: &str = "http://127.0.0.1:8000";
/// The largest request body passed on: a password change or a key name is tiny.
const MAX_REQUEST: usize = 64 * 1024;
/// The largest answer passed back: a usage listing over many days.
const MAX_ANSWER: usize = 4 * 1024 * 1024;
/// Names the browser's address for the gate (`model_gate_service.py`, `RELAY_HEADER`).
pub const RELAY_HEADER: &str = "x-ragon-peer";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);

/// Whether a path hands a one-time export to the person it was sent to (`/ragon/v1/export/<token>`).
pub fn is_export_path(path: &str) -> bool {
    path.strip_prefix("/ragon/v1/export/").is_some_and(|token| !token.is_empty() && !token.contains('/'))
}

/// Whether an answer must never be kept by a browser or a cache: a one-time link's content, and the
/// account lifecycle's notices (a person's "An admin signed out this device", RQ-53.2).
pub fn is_uncached_path(path: &str) -> bool {
    is_export_path(path) || path == "/ragon/v1/users/me/notices"
}

/// Where the accounts service answers: host and port of the configured URL (plain HTTP only).
pub fn upstream(accounts_url: Option<&str>) -> Option<String> {
    let url = accounts_url.unwrap_or(DEFAULT_ACCOUNTS_URL).trim().trim_end_matches('/');
    let authority = url.strip_prefix("http://")?;
    (!authority.is_empty() && !authority.contains('/') && !authority.contains('@')).then(|| authority.to_string())
}

fn secured_html(body: &'static str, content_type: &'static str) -> Response {
    (StatusCode::OK, [(header::CONTENT_TYPE, content_type)], body).into_response()
}

/// `GET /account`.
pub async fn page(State(server): State<Arc<Server>>, headers: axum::http::HeaderMap, extensions: axum::http::Extensions) -> Response {
    let source = if server.password_network(&extensions, &headers) {
        assets::ACCOUNT_HTML.to_string()
    } else {
        let (before, form) = assets::ACCOUNT_HTML.split_once("<!-- password form -->").unwrap_or(("", ""));
        let (_, after) = form.split_once("<!-- end password form -->").unwrap_or(("", ""));
        format!("{before}<form id=\"signin\" hidden></form>{after}")
    };
    let body = crate::access_i18n::localize(&source, &headers);
    let mut response = (StatusCode::OK, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], body).into_response();
    crate::access_i18n::vary(&mut response);
    response
}

/// `GET /account.js`.
pub async fn script() -> Response {
    secured_html(assets::ACCOUNT_JS, "text/javascript; charset=utf-8")
}

/// The relay's own refusal. The code is the one every client knows; `reason` says which refusal it is,
/// so a page can say it in the reader's language (the message stays English).
fn failure(status: StatusCode, reason: &str, message: &str) -> Response {
    let body = serde_json::json!({ "error": { "code": "accounts_unavailable", "reason": reason, "message": message } });
    (status, [(header::CONTENT_TYPE, "application/json")], body.to_string()).into_response()
}

/// Forwards an internal request to the configured plain-HTTP accounts service with `X-Ragon-Peer`,
/// never forwarding browser cookies.
pub(crate) async fn forward(
    server: &Server,
    method: axum::http::Method,
    target_path_and_query: &str,
    authorization: Option<&axum::http::HeaderValue>,
    content_type: Option<&axum::http::HeaderValue>,
    accept: Option<&axum::http::HeaderValue>,
    peer: Option<SocketAddr>,
    bytes: axum::body::Bytes,
) -> Result<(StatusCode, Option<axum::http::HeaderValue>, Option<axum::http::HeaderValue>, Option<axum::http::HeaderValue>, axum::body::Bytes), Response> {
    let effective_url = server.config.accounts_url.clone().or_else(|| {
        if server.config.accounts_addr == crate::web_login::ACCOUNTS_OFF {
            Some(crate::web_login::ACCOUNTS_OFF.to_string())
        } else if !server.config.accounts_addr.is_empty() && server.config.accounts_addr != "127.0.0.1:9" {
            Some(format!("http://{}", server.config.accounts_addr))
        } else {
            None
        }
    });
    if effective_url.as_deref() == Some(crate::web_login::ACCOUNTS_OFF) {
        return Err(failure(StatusCode::SERVICE_UNAVAILABLE, "unreachable", "authentication server unreachable"));
    }
    let Some(authority) = upstream(effective_url.as_deref()) else {
        return Err(failure(StatusCode::SERVICE_UNAVAILABLE, "bad_address", "The accounts service address is not a plain http URL."));
    };
    let mut outgoing = axum::http::Request::builder()
        .method(method)
        .uri(target_path_and_query)
        .header(header::HOST, authority.as_str());
    if let Some(value) = authorization {
        outgoing = outgoing.header(header::AUTHORIZATION, value);
    }
    if let Some(value) = content_type {
        outgoing = outgoing.header(header::CONTENT_TYPE, value);
    }
    if let Some(value) = accept {
        outgoing = outgoing.header(header::ACCEPT, value);
    }
    let peer_str = peer.map_or_else(|| "unknown".to_string(), |addr| addr.ip().to_string());
    outgoing = outgoing.header(RELAY_HEADER, peer_str);
    if target_path_and_query.split('?').next() == Some("/oauth/token") {
        outgoing = outgoing.header("x-ragon-password-surface", if peer.is_some() { "web" } else { "unavailable" });
    }
    let Ok(outgoing) = outgoing.header(header::CONTENT_LENGTH, bytes.len()).body(Body::from(bytes)) else {
        return Err(failure(StatusCode::BAD_REQUEST, "not_passed_on", "The request could not be passed on."));
    };
    let sent = tokio::time::timeout(ANSWER_TIMEOUT, send(&authority, outgoing)).await;
    match sent {
        Err(_) => Err(failure(StatusCode::GATEWAY_TIMEOUT, "timeout", "The accounts service did not answer in time.")),
        Ok(Err(reason)) => Err(failure(StatusCode::BAD_GATEWAY, "unreachable", &reason)),
        Ok(Ok(response)) => {
            let status = response.status();
            let resp_ct = response.headers().get(header::CONTENT_TYPE).cloned();
            let resp_cd = response.headers().get(header::CONTENT_DISPOSITION).cloned();
            let wait = response.headers().get(header::RETRY_AFTER).cloned();
            let Ok(collected) = axum::body::to_bytes(Body::new(response.into_body()), MAX_ANSWER).await else {
                return Err(failure(StatusCode::BAD_GATEWAY, "unreadable", "The accounts service's answer could not be read."));
            };
            Ok((status, resp_ct, resp_cd, wait, collected))
        }
    }
}

/// Passes `/oauth/token`, `/oauth/revoke` and `/ragon/v1/*` to the accounts service.
pub async fn proxy(State(server): State<Arc<Server>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let uncached = is_uncached_path(parts.uri.path());
    let disposition = is_export_path(parts.uri.path());
    let Ok(bytes) = axum::body::to_bytes(body, MAX_REQUEST).await else {
        return failure(StatusCode::PAYLOAD_TOO_LARGE, "too_large", "The request is too large.");
    };
    let target = parts.uri.path_and_query().map(|value| value.as_str().to_string()).unwrap_or_else(|| parts.uri.path().to_string());
    let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|info| info.0);
    // Behind a proxy on this node the browser is the one it names, so its attempts are not the node's own.
    let peer = if parts.uri.path() == "/oauth/token" && !server.password_network(&parts.extensions, &parts.headers) {
        None
    } else {
        server.relay_addr(peer, &parts.headers)
    };
    match forward(
        &server,
        parts.method,
        &target,
        parts.headers.get(header::AUTHORIZATION),
        parts.headers.get(header::CONTENT_TYPE),
        parts.headers.get(header::ACCEPT),
        peer,
        bytes,
    )
    .await
    {
        Err(err) => err,
        Ok((status, content_type, resp_cd, wait, collected)) => {
            let attachment = resp_cd.filter(|_| disposition);
            let mut answer = (status, collected).into_response();
            if let Some(value) = content_type {
                answer.headers_mut().insert(header::CONTENT_TYPE, value);
            }
            if let Some(value) = wait {
                answer.headers_mut().insert(header::RETRY_AFTER, value);
            }
            if let Some(value) = attachment {
                answer.headers_mut().insert(header::CONTENT_DISPOSITION, value);
            }
            if uncached {
                answer.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
            }
            answer
        }
    }
}

async fn send(authority: &str, request: axum::http::Request<Body>) -> Result<axum::http::Response<hyper::body::Incoming>, String> {
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect(authority))
        .await
        .map_err(|_| "The accounts service did not answer in time.".to_string())?
        .map_err(|_| "The accounts service is not answering.".to_string())?;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| "The accounts service is not answering.".to_string())?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    sender.send_request(request).await.map_err(|_| "The accounts service closed the connection.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstream_takes_plain_http_only() {
        assert_eq!(upstream(None).as_deref(), Some("127.0.0.1:8000"));
        assert_eq!(upstream(Some("http://10.0.0.1:9/")).as_deref(), Some("10.0.0.1:9"));
        assert_eq!(upstream(Some("https://node:8000")), None);
        assert_eq!(upstream(Some("http://a@b")), None);
    }

    #[test]
    fn an_export_link_is_one_token_and_never_cached() {
        assert!(is_export_path("/ragon/v1/export/abc123"));
        assert!(!is_export_path("/ragon/v1/export/"));
        assert!(!is_export_path("/ragon/v1/export/a/b"));
        assert!(is_uncached_path("/ragon/v1/export/abc123"));
        assert!(is_uncached_path("/ragon/v1/users/me/notices"));
        assert!(!is_uncached_path("/ragon/v1/users/me"));
    }
}
