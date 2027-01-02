//! Fixed access, self-service account, device, status, and split node resource adapters
//! under `/api/admin/v1/*`.
//!
//! Pre-admit adapters (`access/*` and `account*`) run under their own distinct authorities
//! (login policy, account bearer token, device owner cookie, one-time launch/pair code, or
//! monitor-page admission) before `admin::admit`. Post-admit node resource adapters
//! (`listBackups`, `removedAccounts`, `fleetLimits`, `regularKeys`, `forgeAdminLink`, `feedback`,
//! `pairingRequests`, `approvePairing`)
//! run after `admin::admit` with full scope and target-node verification.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Query};
use axum::http::request::Parts as RequestParts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::Response;
use serde_json::{Map, Value, json};

use super::registry::{OPERATIONS, Operation, Parameters};
use super::{
    Caller, KeyRecord, Record, RunAnswer, RunRequest, Server, answer, discovery, header_str,
    is_json, own_origin, project_forge_status, rest, rest_adapters, run_cert_list, scrub,
    wire_json,
};
use crate::{account, auth, server, web_login};

/// The most uploads one request to the feedback route reads: its largest page, and as many that came
/// since the page before it.
const FEEDBACK_READ: usize = 400;

const PRE_ADMIT_OPS: &[&str] = &[
    "signIn",
    "refreshLogin",
    "attachSession",
    "signOut",
    "approveDevice",
    "authorizeClient",
    "redeemLink",
    "redeemPair",
    "devices",
    "newPair",
    "newPhonePair",
    "deviceScope",
    "revokeDevice",
    "deviceScopeForm",
    "deviceRevokeForm",
    "accessStatus",
    "accountToken",
    "revokeRefresh",
    "ownProfile",
    "deleteSelf",
    "ownSessions",
    "clearSessions",
    "clearSession",
    "ownKeys",
    "newKey",
    "revokeOwnKey",
    "bindings",
    "newBinding",
    "unlink",
    "changePassword",
    "ownUsage",
];

const NODE_RESOURCE_OPS: &[&str] = &[
    "listBackups",
    "removedAccounts",
    "fleetLimits",
    "regularKeys",
    "forgeAdminLink",
    "feedback",
    "pairingRequests",
    "approvePairing",
];

pub(super) fn is_pre_admit(id: &str) -> bool {
    PRE_ADMIT_OPS.contains(&id)
}

pub(super) fn is_node_resource(id: &str) -> bool {
    NODE_RESOURCE_OPS.contains(&id)
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn err(status: StatusCode, code: &str, message: &str) -> Response {
    no_store(answer(
        status,
        json!({ "error": { "code": code, "message": message }, "error_description": message }),
    ))
}

/// The accounts service could not be reached: the relay's refusal shape (`account.rs`), so the sign-in
/// pages say why in the reader's language.
fn accounts_unavailable(reason: &str) -> Response {
    no_store(answer(
        StatusCode::BAD_GATEWAY,
        json!({ "error": { "code": "accounts_unavailable", "reason": "unreachable", "message": reason }, "error_description": reason }),
    ))
}

fn is_form_urlencoded(headers: &HeaderMap) -> bool {
    header_str(headers, header::CONTENT_TYPE)
        .and_then(|ct| ct.split(';').next())
        .is_some_and(|ct| ct.trim().eq_ignore_ascii_case("application/x-www-form-urlencoded"))
}

fn foreign_app_origin(headers: &HeaderMap) -> bool {
    header_str(headers, header::ORIGIN).is_some_and(|origin| {
        let normalized = origin.trim().to_ascii_lowercase();
        normalized.starts_with("app:") && !matches!(normalized.as_str(), "app://-" | "app://ragon")
    })
}

fn changing_origin_ok(server: &Server, method: &Method, headers: &HeaderMap) -> bool {
    if matches!(*method, Method::GET | Method::HEAD) {
        return true;
    }
    if foreign_app_origin(headers) {
        return false;
    }
    if headers.contains_key(header::ORIGIN) || headers.contains_key(header::COOKIE) {
        return own_origin(server, headers);
    }
    true
}

async fn parse_json_only(
    headers: &HeaderMap,
    uri: &Uri,
    body: Body,
    allowed_keys: &[&str],
) -> Result<Map<String, Value>, Response> {
    if uri.query().is_some() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Unexpected query string.",
        ));
    }
    if !is_json(headers) {
        return Err(err(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "application/json is required.",
        ));
    }
    let Ok(bytes) = axum::body::to_bytes(body, super::BODY_CAP).await else {
        return Err(err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "Request body is too large.",
        ));
    };
    let Ok(fields) = wire_json::object(&bytes) else {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "invalid_body",
            "Malformed JSON object.",
        ));
    };
    if !allowed_keys.is_empty() && fields.keys().any(|k| !allowed_keys.contains(&k.as_str())) {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Unexpected request field.",
        ));
    }
    if allowed_keys.is_empty() && !fields.is_empty() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Unexpected request field.",
        ));
    }
    Ok(fields)
}

async fn parse_json_or_form(
    headers: &HeaderMap,
    uri: &Uri,
    body: Body,
    allowed_keys: &[&str],
) -> Result<Map<String, Value>, Response> {
    if uri.query().is_some() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Unexpected query string.",
        ));
    }
    let as_json = is_json(headers);
    let as_form = is_form_urlencoded(headers);
    if !as_json && !as_form {
        return Err(err(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "Expected application/json or application/x-www-form-urlencoded.",
        ));
    }
    let Ok(bytes) = axum::body::to_bytes(body, super::BODY_CAP).await else {
        return Err(err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "Request body is too large.",
        ));
    };
    let fields = if as_json {
        let Ok(obj) = wire_json::object(&bytes) else {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "invalid_body",
                "Malformed JSON object.",
            ));
        };
        obj
    } else {
        let text = match std::str::from_utf8(&bytes) {
            Ok(s) => s,
            Err(_) => {
                return Err(err(
                    StatusCode::BAD_REQUEST,
                    "invalid_body",
                    "Malformed form body.",
                ));
            }
        };
        let fake_uri: Uri = if text.is_empty() {
            Uri::from_static("/form")
        } else {
            match format!("/form?{text}").parse() {
                Ok(u) => u,
                Err(_) => {
                    return Err(err(
                        StatusCode::BAD_REQUEST,
                        "invalid_body",
                        "Malformed form body.",
                    ));
                }
            }
        };
        let Ok(Query(pairs)) = Query::<Vec<(String, String)>>::try_from_uri(&fake_uri) else {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "invalid_body",
                "Malformed form body.",
            ));
        };
        let mut map = Map::new();
        for (k, v) in pairs {
            if map.insert(k, Value::String(v)).is_some() {
                return Err(err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "Duplicate form field.",
                ));
            }
        }
        map
    };
    if allowed_keys.is_empty() && !fields.is_empty() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Unexpected request field.",
        ));
    }
    if !allowed_keys.is_empty() && fields.keys().any(|k| !allowed_keys.contains(&k.as_str())) {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Unexpected request field.",
        ));
    }
    Ok(fields)
}

fn check_owner_device_session(server: &Server, headers: &HeaderMap) -> Result<(), Response> {
    if server.owner_session(headers) {
        return Ok(());
    }
    if server.authenticated("/devices", headers) {
        return Err(err(
            StatusCode::FORBIDDEN,
            "owner_required",
            "Manage paired devices on the Ragon machine itself.",
        ));
    }
    Err(err(
        StatusCode::UNAUTHORIZED,
        "unauthorized",
        "Owner session required.",
    ))
}

fn require_confirm_header<'a>(
    headers: &'a HeaderMap,
    expected: Option<&str>,
) -> Result<&'a str, Response> {
    let given = match rest::one_header(headers, "admin-confirm-target") {
        Ok(Some(v)) => v,
        Ok(None) => {
            return Err(err(
                StatusCode::PRECONDITION_REQUIRED,
                "confirmation_required",
                "Admin-Confirm-Target header is required.",
            ));
        }
        Err(()) => {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "Invalid Admin-Confirm-Target header.",
            ));
        }
    };
    if let Some(exp) = expected
        && given != exp
    {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "invalid_confirmation",
            "Confirmation target mismatch.",
        ));
    }
    Ok(given)
}

fn credential_set(upstream: &Value) -> Value {
    let mut out = match upstream.as_object() {
        Some(m) => m.clone(),
        None => Map::new(),
    };
    if !out.contains_key("access_token") {
        out.insert("access_token".into(), json!(""));
    }
    if !out.contains_key("refresh_token") {
        out.insert("refresh_token".into(), json!(""));
    }
    if !out.contains_key("expires_in") {
        out.insert("expires_in".into(), json!(900));
    }
    if !out.contains_key("token_type") {
        out.insert("token_type".into(), json!("Bearer"));
    }
    Value::Object(out)
}

fn upstream_error_response(status: StatusCode, body: Value) -> Response {
    let msg = body["error"]["message"]
        .as_str()
        .or_else(|| body["error_description"].as_str())
        .or_else(|| body["error"].as_str())
        .unwrap_or_else(|| status.canonical_reason().unwrap_or("Request failed"))
        .to_string();
    let code = body["error"]["code"]
        .as_str()
        .or_else(|| body["error"].as_str())
        .filter(|s| s.len() <= 64 && s.bytes().all(|c| c.is_ascii_lowercase() || c == b'_'))
        .unwrap_or("request_failed")
        .to_string();
    err(status, &code, &msg)
}

async fn call_accounts(
    server: &Server,
    method: Method,
    path_and_query: &str,
    bearer_header: Option<&HeaderValue>,
    content_type: Option<HeaderValue>,
    peer: Option<SocketAddr>,
    bytes: Bytes,
) -> Result<(StatusCode, Value), Response> {
    let (status, _, _, wait, raw) = account::forward(
        server,
        method,
        path_and_query,
        bearer_header,
        content_type.as_ref(),
        None,
        peer,
        bytes,
    )
    .await?;
    accounts_answer(status, wait, serde_json::from_slice(&raw).unwrap_or_else(|_| json!({})))
}

/// The accounts service's answer; one that is no success becomes the refusal the browser gets.
fn accounts_answer(status: StatusCode, wait: Option<HeaderValue>, parsed: Value) -> Result<(StatusCode, Value), Response> {
    if !status.is_success() {
        let mut refused = upstream_error_response(status, parsed);
        if let Some(value) = wait {
            refused.headers_mut().insert(header::RETRY_AFTER, value);
        }
        return Err(refused);
    }
    Ok((status, parsed))
}

/// A browser's refresh grant: sent and answered as the session it belongs to says
/// (`Login::browser_presents`, `Login::browser_answered`).
async fn refresh_browser(server: &Arc<Server>, headers: &HeaderMap, refresh: &str, peer: Option<SocketAddr>) -> Response {
    let secret = auth::cookie(header_str(headers, header::COOKIE), server::HANDOFF_COOKIE);
    let renewal = server.login.browser_presents(refresh, secret);
    let sent = renewal.as_ref().map_or(refresh, |renewal| renewal.token()).to_string();
    let encoded = web_login::form_encode(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", sent.as_str()),
        ("client_id", web_login::CLIENT_ID),
    ]);
    let ct = HeaderValue::from_static("application/x-www-form-urlencoded");
    let forwarded = account::forward(server, Method::POST, "/oauth/token", None, Some(&ct), None, peer, Bytes::from(encoded)).await;
    let (status, wait, raw) = match forwarded {
        Ok((status, _, _, wait, raw)) => (status, wait, raw),
        Err(unreached) => return unreached,
    };
    let parsed = serde_json::from_slice(&raw).unwrap_or_else(|_| json!({}));
    let (status, told) = server.login.browser_answered(renewal, status.as_u16(), parsed).await;
    match accounts_answer(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY), wait, told) {
        Ok((_, set)) => {
            let mut response = no_store(answer(StatusCode::OK, credential_set(&set)));
            // A page renews only what it stored. So this device sign-in is the one the browser kept, and
            // the older ones, which open nothing any more, go now.
            let renewed = set.get("access_token").and_then(Value::as_str).and_then(crate::app_session::session_of);
            let held: Vec<u64> = server::browser_cookies(headers).into_iter().map(|(session, _)| session).collect();
            if let Some(renewed) = renewed.filter(|renewed| held.contains(renewed)) {
                server::delete_browser_cookies(&mut response, held.into_iter().filter(|session| *session < renewed));
            }
            response
        }
        Err(refused) => refused,
    }
}

/// The Ask box keeps a conversation and its pending review for one Admin session only (ADMIN_UI
/// 18.2): signing out ends this session's; clearing every session or deleting the account ends all
/// of this administrator's. Done before the accounts service is asked, while the token still names
/// its user, so a refused or failed revocation never leaves a conversation behind.
async fn end_ask_conversations(server: &Arc<Server>, headers: &HeaderMap, every_session: bool) {
    server.admin.conversations.end_session(&super::ask::session_of(headers));
    if every_session {
        if let Some(token) = web_login::bearer(header_str(headers, header::AUTHORIZATION)) {
            if let Some(identity) = server.login.verify(token).await {
                server.admin.conversations.clear_user(&identity.user_id);
            }
        }
    }
}

pub(super) async fn pre_admit(
    server: &Arc<Server>,
    head: RequestParts,
    op: &Operation,
    params: &Parameters<'_>,
    body: Body,
) -> Response {
    if ["authorization", "origin", "host"]
        .iter()
        .any(|name| rest::one_header(&head.headers, name).is_err())
    {
        return err(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Duplicate or empty control header.",
        );
    }
    if !changing_origin_ok(server, &head.method, &head.headers) {
        return err(
            StatusCode::FORBIDDEN,
            "wrong_origin",
            "Requests from other sites are refused.",
        );
    }
    let peer = head
        .extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0);
    // Every accounts call below is made for this browser, not for the proxy in front of it.
    let peer = server.relay_addr(peer, &head.headers);
    let now = server.admin.clock.now();

    match op.id.as_str() {
        "signIn" => {
            let fields = match parse_json_only(
                &head.headers,
                &head.uri,
                body,
                &["username", "password", "create", "new_password", "remember_device", "served_page"],
            )
            .await
            {
                Ok(f) => f,
                Err(r) => return r,
            };
            let (Some(username), Some(password)) = (
                fields.get("username").and_then(Value::as_str),
                fields.get("password").and_then(Value::as_str),
            ) else {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "username and password are required.",
                );
            };
            if password.is_empty() && !peer.is_some_and(|addr| addr.ip().is_loopback()) {
                return err(StatusCode::BAD_REQUEST, "empty_password_local_only", server::REMOTE_EMPTY_PASSWORD);
            }
            let create = match fields.get("create") {
                None => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => {
                    return err(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "create must be a boolean.",
                    );
                }
            };
            let mut form = vec![
                ("grant_type", "password"),
                ("username", username),
                ("password", password),
                ("client_id", web_login::CLIENT_ID),
            ];
            if create {
                form.push(("create", "true"));
            }
            // The password a sign-in must replace (a temporary or below-policy one).
            if let Some(new_password) = fields.get("new_password").and_then(Value::as_str) {
                form.push(("new_password", new_password));
            }
            let home = server.served_account();
            match fields.get("served_page") {
                None | Some(Value::Bool(false)) => {}
                Some(Value::Bool(true)) => {
                    let Some(home) = home.as_deref().filter(|_| !create) else {
                        return err(StatusCode::FORBIDDEN, "wrong_account", server::WRONG_ACCOUNT.trim_end());
                    };
                    form.push(("served_account", home));
                }
                _ => return err(StatusCode::BAD_REQUEST, "invalid_request", "served_page must be a boolean."),
            }
            match fields.get("remember_device") {
                None | Some(Value::Bool(false)) => {}
                Some(Value::Bool(true)) => {
                    let Some(home) = home.as_deref().filter(|_| !create) else {
                        return err(StatusCode::FORBIDDEN, "wrong_account", server::WRONG_ACCOUNT.trim_end());
                    };
                    form.push(("browser_home", home));
                }
                _ => return err(StatusCode::BAD_REQUEST, "invalid_request", "remember_device must be a boolean."),
            }
            let encoded = web_login::form_encode(&form);
            let ct = HeaderValue::from_static("application/x-www-form-urlencoded");
            match call_accounts(
                server,
                Method::POST,
                "/oauth/token",
                None,
                Some(ct),
                peer,
                Bytes::from(encoded),
            )
            .await
            {
                Ok((_, mut upstream)) => {
                    let Ok(cookie) = server.take_browser_cookie(&mut upstream, &head.headers, &head.extensions) else {
                        return accounts_unavailable("The accounts service named no session.");
                    };
                    let mut response = no_store(answer(StatusCode::OK, credential_set(&upstream)));
                    if let Some(cookie) = cookie {
                        response.headers_mut().insert(header::SET_COOKIE, cookie);
                        // The cookies there now stay: which sign-in the page stores is not settled yet
                        // (`refresh_browser`).
                    }
                    response
                }
                Err(r) => r,
            }
        }
        "refreshLogin" => {
            let fields =
                match parse_json_only(&head.headers, &head.uri, body, &["refresh_token"]).await {
                    Ok(f) => f,
                    Err(r) => return r,
                };
            let Some(refresh) = fields
                .get("refresh_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "refresh_token is required.",
                );
            };
            refresh_browser(server, &head.headers, refresh, peer).await
        }
        "attachSession" => {
            let Some(token) = web_login::bearer(header_str(&head.headers, header::AUTHORIZATION))
            else {
                return err(
                    StatusCode::UNAUTHORIZED,
                    "invalid_token",
                    "Bearer token is required.",
                );
            };
            let fields =
                match parse_json_only(&head.headers, &head.uri, body, &["refresh_token"]).await {
                    Ok(f) => f,
                    Err(r) => return r,
                };
            let refresh = match fields.get("refresh_token") {
                None => "",
                Some(Value::String(s)) => s.as_str(),
                Some(_) => {
                    return err(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "refresh_token must be a string.",
                    );
                }
            };
            let mark = server.login.mark();
            let identity = match server.handing_over(&head.headers, token).await {
                Ok(identity) => identity,
                Err(server::HandOverRefusal::WrongAccount) => {
                    return err(
                        StatusCode::FORBIDDEN,
                        "wrong_account",
                        server::WRONG_ACCOUNT.trim_end(),
                    );
                }
                Err(server::HandOverRefusal::InvalidToken) => {
                    return err(
                        StatusCode::UNAUTHORIZED,
                        "invalid_token",
                        "Invalid access token.",
                    );
                }
                Err(server::HandOverRefusal::Unavailable(reason)) => return accounts_unavailable(&reason),
            };
            let Some((told, cookie)) = server.attach_login(mark, &head.headers, &head.extensions, token, refresh, identity.clone()) else {
                return err(StatusCode::CONFLICT, "session_changed", server::SESSION_CHANGED);
            };
            let mut response = no_store(answer(
                StatusCode::OK,
                json!({
                    "state": "attached",
                    "username": identity.username,
                    "role": identity.role,
                    "app_servers": told,
                }),
            ));
            if let Some(cookie) = cookie {
                response.headers_mut().insert(header::SET_COOKIE, cookie);
            }
            response
        }
        "signOut" => {
            if let Some(response) = server::end_overtaken(server, &head.headers).await {
                return response;
            }
            // Whatever the accounts service answers, this session's Ask conversation ends here.
            end_ask_conversations(server, &head.headers, false).await;
            if head.uri.query().is_some() {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "Unexpected query string.",
                );
            }
            let (signed_out, ended) = server::sign_out(server, &head.headers).await;
            let newer = server::newer_browsers(&head.headers);
            let mut response = match signed_out {
                Ok(true) => no_store(answer(StatusCode::OK, json!({ "state": "signed_out", "ok": true, "newer": newer }))),
                Ok(false) => no_store(answer(
                    StatusCode::UNAUTHORIZED,
                    json!({
                        "error": { "code": "invalid_token", "message": "Invalid access token." },
                        "error_description": "Invalid access token.",
                        "newer": newer,
                    }),
                )),
                Err(reason) => accounts_unavailable(&reason),
            };
            server::delete_browser_cookies(&mut response, ended);
            response
        }
        "approveDevice" => {
            let Some(token) = web_login::bearer(header_str(&head.headers, header::AUTHORIZATION))
            else {
                return err(
                    StatusCode::UNAUTHORIZED,
                    "invalid_token",
                    "Bearer token is required.",
                );
            };
            let fields =
                match parse_json_only(&head.headers, &head.uri, body, &["user_code", "decision"])
                    .await
                {
                    Ok(f) => f,
                    Err(r) => return r,
                };
            let mut check = false;
            let deny = match fields.get("decision") {
                None => false,
                Some(Value::String(d)) if d == "approve" => false,
                Some(Value::String(d)) if d == "deny" => true,
                Some(Value::String(d)) if d == "check" => {
                    check = true;
                    false
                }
                Some(_) => {
                    return err(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "decision must be approve, deny or check.",
                    );
                }
            };
            let Some(code) = fields
                .get("user_code")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "user_code is required.",
                );
            };
            let named = server.sign_in_peer(peer.map(|peer| peer.ip()), &head.headers);
            // A check is read only: who asks, from where and since when, for the person to compare.
            let path = if check { "/oauth/device/lookup" } else { "/oauth/device/approve" };
            let body = if deny {
                json!({ "user_code": code, "decision": "deny" })
            } else {
                json!({ "user_code": code })
            };
            match server
                .login
                .as_user_from(&named, "POST", path, token, Some(&body))
                .await
            {
                Ok((st, mut upstream, wait)) => {
                    let status = StatusCode::from_u16(st).unwrap_or(StatusCode::BAD_GATEWAY);
                    if !status.is_success() {
                        let mut refused = upstream_error_response(status, upstream);
                        if let Some(value) = wait.and_then(|wait| HeaderValue::from_str(&wait).ok()) {
                            refused.headers_mut().insert(header::RETRY_AFTER, value);
                        }
                        return refused;
                    }
                    let state = if check { "checked" } else if deny { "denied" } else { "approved" };
                    if let Some(m) = upstream.as_object_mut() {
                        m.entry("state").or_insert_with(|| json!(state));
                        no_store(answer(StatusCode::OK, Value::Object(m.clone())))
                    } else {
                        no_store(answer(
                            StatusCode::OK,
                            json!({ "state": state, "approved": !deny }),
                        ))
                    }
                }
                Err(reason) => accounts_unavailable(&reason),
            }
        }
        "authorizeClient" => {
            let Some(token) = web_login::bearer(header_str(&head.headers, header::AUTHORIZATION))
            else {
                return err(
                    StatusCode::UNAUTHORIZED,
                    "invalid_token",
                    "Bearer token is required.",
                );
            };
            let fields = match parse_json_only(
                &head.headers,
                &head.uri,
                body,
                &[
                    "client_id",
                    "redirect_uri",
                    "state",
                    "response_type",
                    "code_challenge",
                    "code_challenge_method",
                    "scope",
                ],
            )
            .await
            {
                Ok(f) => f,
                Err(r) => return r,
            };
            if fields
                .get("client_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .is_none()
                || fields
                    .get("redirect_uri")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .is_none()
            {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "client_id and redirect_uri are required.",
                );
            }
            match server
                .login
                .as_user(
                    "POST",
                    "/oauth/authorize/approve",
                    token,
                    Some(&Value::Object(fields)),
                )
                .await
            {
                Ok((st, mut upstream)) => {
                    let status = StatusCode::from_u16(st).unwrap_or(StatusCode::BAD_GATEWAY);
                    if !status.is_success() {
                        return upstream_error_response(status, upstream);
                    }
                    let redirect = upstream
                        .get("redirect_to")
                        .or_else(|| upstream.get("redirect"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    if let Some(m) = upstream.as_object_mut() {
                        m.insert("state".into(), json!("authorized"));
                        if let Some(r) = redirect {
                            m.insert("redirect".into(), json!(r));
                        }
                        no_store(answer(StatusCode::OK, Value::Object(m.clone())))
                    } else {
                        no_store(answer(
                            StatusCode::OK,
                            json!({ "state": "authorized", "redirect": redirect }),
                        ))
                    }
                }
                Err(reason) => accounts_unavailable(&reason),
            }
        }
        "redeemLink" => {
            let fields =
                match parse_json_only(&head.headers, &head.uri, body, &["code", "bridge"]).await {
                    Ok(f) => f,
                    Err(r) => return r,
                };
            let Some(code) = fields
                .get("code")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "code is required.",
                );
            };
            let bridge = match fields.get("bridge") {
                None => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => {
                    return err(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "bridge must be a boolean.",
                    );
                }
            };
            // A one-time code signs in a phone bridge only; a person signs in with a password.
            if !bridge {
                return err(StatusCode::GONE, "use_sign_in", server::SIGN_IN_FIRST.trim_end());
            }
            if !auth::take_login_code(&server.config.state_dir, code) {
                return err(
                    StatusCode::UNAUTHORIZED,
                    "invalid_code",
                    "That one-time link is invalid or has already been used.",
                );
            }
            let session_token = server.new_session_with(true);
            let cookie = format!(
                "{}={session_token}; HttpOnly; SameSite=Strict; Path=/",
                auth::SESSION_COOKIE
            );
            let mut resp = no_store(answer(
                StatusCode::OK,
                json!({ "state": "redeemed", "redirect": "/" }),
            ));
            if let Ok(hv) = HeaderValue::from_str(&cookie) {
                resp.headers_mut().insert(header::SET_COOKIE, hv);
            }
            resp
        }
        // Pairing was replaced by the account's sign-in: these answer 410 and change nothing.
        "redeemPair" | "devices" | "newPair" | "newPhonePair" | "deviceScope" | "deviceScopeForm" | "revokeDevice"
        | "deviceRevokeForm" => err(StatusCode::GONE, "pairing_removed", server::PAIRING_REPLACED),
        "accessStatus" => {
            let admitted = if server.authenticated("/status", &head.headers) {
                true
            } else if let Some(tok) =
                web_login::bearer(header_str(&head.headers, header::AUTHORIZATION))
            {
                server.verify_served(tok).await.is_some()
            } else {
                false
            };
            if !admitted {
                return err(
                    StatusCode::UNAUTHORIZED,
                    "unauthorized",
                    server::SIGN_IN_FIRST.trim_end(),
                );
            }
            let Some(program) = server.config.monitor.as_deref() else {
                return err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "monitor_unavailable",
                    "This node has no monitor.",
                );
            };
            match server.monitor.status(program).await {
                Ok(val) => {
                    let rows = match val.as_object() {
                        Some(m) => vec![rest_adapters::entry_from_map("monitor", m)],
                        None => Vec::new(),
                    };
                    let Some(mut paged) =
                        discovery::paginate(&head.uri, "monitor:status", head.uri.path(), rows, now)
                    else {
                        return err(
                            StatusCode::BAD_REQUEST,
                            "invalid_page_token",
                            "Invalid pageSize or pageToken.",
                        );
                    };
                    paged["summary"] = json!("Node monitor status");
                    paged["status"] = val;
                    no_store(answer(StatusCode::OK, paged))
                }
                Err(reason) => err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "monitor_unavailable",
                    &reason,
                ),
            }
        }
        _ => account_surface(server, head, op, params, peer, now, body).await,
    }
}

async fn account_surface(
    server: &Arc<Server>,
    head: RequestParts,
    op: &Operation,
    params: &Parameters<'_>,
    peer: Option<SocketAddr>,
    now: u64,
    body: Body,
) -> Response {
    match op.id.as_str() {
        "accountToken" => {
            let fields = match parse_json_only(
                &head.headers,
                &head.uri,
                body,
                &["grant_type", "username", "password", "new_password", "refresh_token"],
            )
            .await
            {
                Ok(f) => f,
                Err(r) => return r,
            };
            let Some(grant_type) = fields.get("grant_type").and_then(Value::as_str) else {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "grant_type is required.",
                );
            };
            let encoded = match grant_type {
                "password" => {
                    let (Some(u), Some(p)) = (
                        fields.get("username").and_then(Value::as_str),
                        fields.get("password").and_then(Value::as_str),
                    ) else {
                        return err(
                            StatusCode::BAD_REQUEST,
                            "invalid_request",
                            "username and password are required.",
                        );
                    };
                    // The replacement an invited or reset account must send with the grant (AUTH 5.4).
                    let new_password = fields.get("new_password").and_then(Value::as_str);
                    let mut form = vec![
                        ("grant_type", "password"),
                        ("username", u),
                        ("password", p),
                        ("client_id", web_login::CLIENT_ID),
                    ];
                    if let Some(n) = new_password {
                        form.push(("new_password", n));
                    }
                    web_login::form_encode(&form)
                }
                "refresh_token" => {
                    let Some(rt) = fields
                        .get("refresh_token")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    else {
                        return err(
                            StatusCode::BAD_REQUEST,
                            "invalid_request",
                            "refresh_token is required.",
                        );
                    };
                    return refresh_browser(server, &head.headers, rt, peer).await;
                }
                _ => {
                    return err(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "Unsupported grant_type.",
                    );
                }
            };
            let ct = HeaderValue::from_static("application/x-www-form-urlencoded");
            match call_accounts(
                server,
                Method::POST,
                "/oauth/token",
                None,
                Some(ct),
                peer,
                Bytes::from(encoded),
            )
            .await
            {
                Ok((_, upstream)) => no_store(answer(StatusCode::OK, credential_set(&upstream))),
                Err(r) => r,
            }
        }
        "revokeRefresh" => {
            let fields =
                match parse_json_only(&head.headers, &head.uri, body, &["token"]).await {
                    Ok(f) => f,
                    Err(r) => return r,
                };
            let Some(token) = fields
                .get("token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "token is required.",
                );
            };
            let encoded = web_login::form_encode(&[("token", token)]);
            let ct = HeaderValue::from_static("application/x-www-form-urlencoded");
            match call_accounts(
                server,
                Method::POST,
                "/oauth/revoke",
                None,
                Some(ct),
                peer,
                Bytes::from(encoded),
            )
            .await
            {
                Ok(_) => no_store(answer(StatusCode::OK, json!({ "state": "signed_out" }))),
                Err(r) => r,
            }
        }
        _ => account_bearer_surface(server, head, op, params, peer, now, body).await,
    }
}

async fn account_bearer_surface(
    server: &Arc<Server>,
    head: RequestParts,
    op: &Operation,
    params: &Parameters<'_>,
    peer: Option<SocketAddr>,
    now: u64,
    body: Body,
) -> Response {
    let Some(raw_token) = web_login::bearer(header_str(&head.headers, header::AUTHORIZATION))
    else {
        return err(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Account Bearer token is required.",
        );
    };
    let auth_hv = head.headers.get(header::AUTHORIZATION);
    let actor = auth::sha256_hex(raw_token);
    let json_ct = || Some(HeaderValue::from_static("application/json"));

    match op.id.as_str() {
        "ownProfile" => {
            let (_, upstream) = match call_accounts(
                server,
                Method::GET,
                "/ragon/v1/users/me",
                auth_hv,
                None,
                peer,
                Bytes::new(),
            )
            .await
            {
                Ok(v) => v,
                Err(r) => return r,
            };
            let mut safe = Map::new();
            for key in [
                "username",
                "email",
                "role",
                "primary_name",
                "must_change",
                "has_password",
            ] {
                if let Some(val) = upstream.get(key) {
                    safe.insert(key.into(), val.clone());
                }
            }
            let uname = safe
                .get("username")
                .and_then(Value::as_str)
                .unwrap_or("account")
                .to_string();
            let rows = vec![rest_adapters::entry_from_map(&uname, &safe)];
            let Some(mut paged) =
                discovery::paginate(&head.uri, &actor, head.uri.path(), rows, now)
            else {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_page_token",
                    "Invalid pageSize or pageToken.",
                );
            };
            paged["summary"] = json!(uname);
            for (k, v) in safe {
                paged[k] = v;
            }
            no_store(answer(StatusCode::OK, paged))
        }
        "deleteSelf" => {
            if head.uri.query().is_some() {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "Unexpected query string.",
                );
            }
            let given = match require_confirm_header(&head.headers, None) {
                Ok(g) => g.to_string(),
                Err(r) => return r,
            };
            let (_, profile) = match call_accounts(
                server,
                Method::GET,
                "/ragon/v1/users/me",
                auth_hv,
                None,
                peer,
                Bytes::new(),
            )
            .await
            {
                Ok(v) => v,
                Err(r) => return r,
            };
            let uname = profile
                .get("username")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if uname.is_empty() || given != uname {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_confirmation",
                    "Admin-Confirm-Target must match your username.",
                );
            }
            end_ask_conversations(server, &head.headers, true).await;
            match call_accounts(
                server,
                Method::DELETE,
                "/ragon/v1/users/me",
                auth_hv,
                None,
                peer,
                Bytes::new(),
            )
            .await
            {
                Ok(_) => no_store(answer(
                    StatusCode::OK,
                    json!({ "summary": "Account deleted.", "changed": true }),
                )),
                Err(r) => r,
            }
        }
        "ownSessions" => {
            let (_, upstream) = match call_accounts(
                server,
                Method::GET,
                "/ragon/v1/users/me/sessions",
                auth_hv,
                None,
                peer,
                Bytes::new(),
            )
            .await
            {
                Ok(v) => v,
                Err(r) => return r,
            };
            let raw_list = upstream
                .get("sessions")
                .and_then(Value::as_array)
                .or_else(|| upstream.as_array())
                .cloned()
                .unwrap_or_default();
            let rows: Vec<Value> = raw_list
                .iter()
                .enumerate()
                .map(|(i, item)| match item.as_object() {
                    Some(m) => {
                        let id = m
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("session-{i}"));
                        rest_adapters::entry_from_map(&id, m)
                    }
                    None => rest_adapters::entry_from_map(&format!("session-{i}"), &Map::new()),
                })
                .collect();
            // The accounts service gives sign-ins integer IDs and bindings "binding-…" IDs.
            let total = raw_list.iter().filter(|item| item["id"].is_i64()).count();
            let Some(mut paged) =
                discovery::paginate(&head.uri, &actor, head.uri.path(), rows, now)
            else {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_page_token",
                    "Invalid pageSize or pageToken.",
                );
            };
            paged["summary"] = json!(format!("{total} active session(s)"));
            paged["sessions"] = Value::Array(raw_list);
            no_store(answer(StatusCode::OK, paged))
        }
        "clearSessions" => {
            if head.uri.query().is_some() {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "Unexpected query string.",
                );
            }
            let given = match require_confirm_header(&head.headers, None) {
                Ok(g) => g.to_string(),
                Err(r) => return r,
            };
            if given != "sessions" {
                let (_, profile) = match call_accounts(
                    server,
                    Method::GET,
                    "/ragon/v1/users/me",
                    auth_hv,
                    None,
                    peer,
                    Bytes::new(),
                )
                .await
                {
                    Ok(v) => v,
                    Err(r) => return r,
                };
                if profile.get("username").and_then(Value::as_str) != Some(given.as_str()) {
                    return err(
                        StatusCode::BAD_REQUEST,
                        "invalid_confirmation",
                        "Confirmation target mismatch.",
                    );
                }
            }
            end_ask_conversations(server, &head.headers, true).await;
            match call_accounts(
                server,
                Method::DELETE,
                "/ragon/v1/users/me/sessions",
                auth_hv,
                None,
                peer,
                Bytes::new(),
            )
            .await
            {
                Ok(_) => no_store(answer(
                    StatusCode::OK,
                    json!({ "summary": "Sessions cleared.", "changed": true }),
                )),
                Err(r) => r,
            }
        }
        "clearSession" => {
            let Some(id) = params.id else {
                return super::not_found();
            };
            if head.uri.query().is_some() {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "Unexpected query string.",
                );
            }
            if let Err(r) = require_confirm_header(&head.headers, Some(id)) {
                return r;
            }
            match call_accounts(
                server,
                Method::DELETE,
                &format!("/ragon/v1/users/me/sessions/{id}"),
                auth_hv,
                None,
                peer,
                Bytes::new(),
            )
            .await
            {
                Ok(_) => no_store(answer(
                    StatusCode::OK,
                    json!({ "summary": "Session revoked.", "changed": true }),
                )),
                Err(r) => r,
            }
        }
        "ownKeys" => {
            let (_, upstream) = match call_accounts(
                server,
                Method::GET,
                "/ragon/v1/users/me/keys",
                auth_hv,
                None,
                peer,
                Bytes::new(),
            )
            .await
            {
                Ok(v) => v,
                Err(r) => return r,
            };
            let raw_list = upstream
                .get("keys")
                .and_then(Value::as_array)
                .or_else(|| upstream.as_array())
                .cloned()
                .unwrap_or_default();
            let mut fields = Map::new();
            fields.insert("keys".into(), Value::Array(raw_list.clone()));
            let projected = rest_adapters::project_keys(&fields);
            let rows = projected["items"].as_array().cloned().unwrap_or_default();
            let Some(mut paged) =
                discovery::paginate(&head.uri, &actor, head.uri.path(), rows, now)
            else {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_page_token",
                    "Invalid pageSize or pageToken.",
                );
            };
            paged["keys"] = Value::Array(raw_list);
            no_store(answer(StatusCode::OK, paged))
        }
        "newKey" => {
            let fields = match parse_json_only(&head.headers, &head.uri, body, &["name"]).await {
                Ok(f) => f,
                Err(r) => return r,
            };
            let Some(name) = fields
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "name is required.",
                );
            };
            let payload = Bytes::from(json!({ "name": name }).to_string());
            let (_, upstream) = match call_accounts(
                server,
                Method::POST,
                "/ragon/v1/users/me/keys",
                auth_hv,
                json_ct(),
                peer,
                payload,
            )
            .await
            {
                Ok(v) => v,
                Err(r) => return r,
            };
            let secret = upstream
                .get("key")
                .or_else(|| upstream.get("api_key"))
                .or_else(|| upstream.get("secret"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let mut once = Map::new();
            once.insert("name".into(), json!(name));
            if !secret.is_empty() {
                once.insert("key".into(), json!(secret));
            }
            no_store(answer(
                StatusCode::OK,
                json!({
                    "state": "created",
                    "once": Value::Object(once),
                }),
            ))
        }
        "revokeOwnKey" => {
            let Some(id) = params.id else {
                return super::not_found();
            };
            // The page names a key of only one or two dots `~1` / `~2` (a browser folds a dot segment away).
            let id = match id {
                "~1" => ".",
                "~2" => "..",
                other => other,
            };
            if head.uri.query().is_some() {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "Unexpected query string.",
                );
            }
            if let Err(r) = require_confirm_header(&head.headers, Some(id)) {
                return r;
            }
            match call_accounts(
                server,
                Method::DELETE,
                &format!("/ragon/v1/users/me/keys/{id}"),
                auth_hv,
                None,
                peer,
                Bytes::new(),
            )
            .await
            {
                Ok(_) => no_store(answer(
                    StatusCode::OK,
                    json!({ "summary": "API key revoked.", "changed": true }),
                )),
                Err(r) => r,
            }
        }
        "bindings" => {
            let (_, upstream) = match call_accounts(
                server,
                Method::GET,
                "/ragon/v1/bindings",
                auth_hv,
                None,
                peer,
                Bytes::new(),
            )
            .await
            {
                Ok(v) => v,
                Err(r) => return r,
            };
            let raw_list = upstream
                .get("bindings")
                .and_then(Value::as_array)
                .or_else(|| upstream.as_array())
                .cloned()
                .unwrap_or_default();
            let rows: Vec<Value> = raw_list
                .iter()
                .enumerate()
                .map(|(i, item)| match item.as_object() {
                    Some(m) => {
                        let id = m
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("binding-{i}"));
                        rest_adapters::entry_from_map(&id, m)
                    }
                    None => rest_adapters::entry_from_map(&format!("binding-{i}"), &Map::new()),
                })
                .collect();
            let total = rows.len();
            let Some(mut paged) =
                discovery::paginate(&head.uri, &actor, head.uri.path(), rows, now)
            else {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_page_token",
                    "Invalid pageSize or pageToken.",
                );
            };
            paged["summary"] = json!(format!("{total} binding(s)"));
            paged["bindings"] = Value::Array(raw_list);
            no_store(answer(StatusCode::OK, paged))
        }
        "newBinding" => {
            // The accounts service needs the chat kind (accounts_bindings.py `check_kind`), and
            // checks the password before it gives a Signal pairing code.
            let allowed = &["kind", "password"];
            let fields = match parse_json_only(&head.headers, &head.uri, body, allowed).await {
                Ok(v) => v,
                Err(r) => return r,
            };
            let kind = fields.get("kind").and_then(Value::as_str).unwrap_or("");
            let mut request = json!({ "chat_kind": kind });
            if let Some(password) = fields.get("password").and_then(Value::as_str) {
                request["password"] = json!(password);
            }
            let (_, upstream) = match call_accounts(
                server,
                Method::POST,
                "/ragon/v1/bindings",
                auth_hv,
                json_ct(),
                peer,
                Bytes::from(request.to_string()),
            )
            .await
            {
                Ok(v) => v,
                Err(r) => return r,
            };
            let code = upstream
                .get("code")
                .or_else(|| upstream.get("pairing_code"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let mut once = Map::new();
            if !code.is_empty() {
                once.insert("code".into(), json!(code));
            }
            no_store(answer(
                StatusCode::OK,
                json!({
                    "state": "issued",
                    "once": Value::Object(once),
                }),
            ))
        }
        "unlink" => {
            let Some(id) = params.id else {
                return super::not_found();
            };
            if head.uri.query().is_some() {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "Unexpected query string.",
                );
            }
            if let Err(r) = require_confirm_header(&head.headers, Some(id)) {
                return r;
            }
            match call_accounts(
                server,
                Method::DELETE,
                &format!("/ragon/v1/bindings/{id}"),
                auth_hv,
                None,
                peer,
                Bytes::new(),
            )
            .await
            {
                Ok(_) => no_store(answer(
                    StatusCode::OK,
                    json!({ "summary": "Binding removed.", "changed": true }),
                )),
                Err(r) => r,
            }
        }
        "changePassword" => {
            let fields =
                match parse_json_only(&head.headers, &head.uri, body, &["current", "new"]).await {
                    Ok(f) => f,
                    Err(r) => return r,
                };
            let (Some(current), Some(new_pw)) = (
                fields.get("current").and_then(Value::as_str),
                fields.get("new").and_then(Value::as_str),
            ) else {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "current and new password strings are required.",
                );
            };
            let payload = Bytes::from(json!({ "current": current, "new": new_pw }).to_string());
            match call_accounts(
                server,
                Method::POST,
                "/ragon/v1/users/me/password",
                auth_hv,
                json_ct(),
                peer,
                payload,
            )
            .await
            {
                Ok(_) => no_store(answer(
                    StatusCode::OK,
                    json!({ "summary": "Password changed.", "changed": true }),
                )),
                Err(r) => r,
            }
        }
        "ownUsage" => {
            let (_, upstream) = match call_accounts(
                server,
                Method::GET,
                "/ragon/v1/users/me/usage",
                auth_hv,
                None,
                peer,
                Bytes::new(),
            )
            .await
            {
                Ok(v) => v,
                Err(r) => return r,
            };
            let raw_list = upstream
                .get("usage")
                .and_then(Value::as_array)
                .or_else(|| upstream.as_array())
                .cloned()
                .unwrap_or_default();
            let rows: Vec<Value> = raw_list
                .iter()
                .enumerate()
                .map(|(i, item)| match item.as_object() {
                    Some(m) => {
                        let id = m
                            .get("day")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("usage-{i}"));
                        rest_adapters::entry_from_map(&id, m)
                    }
                    None => rest_adapters::entry_from_map(&format!("usage-{i}"), &Map::new()),
                })
                .collect();
            let total = rows.len();
            let Some(mut paged) =
                discovery::paginate(&head.uri, &actor, head.uri.path(), rows, now)
            else {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_page_token",
                    "Invalid pageSize or pageToken.",
                );
            };
            paged["summary"] = json!(format!("{total} usage row(s)"));
            paged["usage"] = Value::Array(raw_list);
            no_store(answer(StatusCode::OK, paged))
        }
        _ => super::not_found(),
    }
}

pub(super) async fn node_resource(
    server: &Arc<Server>,
    caller: &Caller,
    headers: &HeaderMap,
    uri: &Uri,
    peer: Option<SocketAddr>,
    op: &Operation,
    params: &Parameters<'_>,
    key: Option<&KeyRecord>,
    body: Body,
) -> Response {
    let Some(node) = params.node else {
        return super::not_found();
    };
    let peer = server.relay_addr(peer, headers);
    let holds = |source: &str| {
        OPERATIONS.iter().any(|src| src.id == source && discovery::granted(server, caller, key, src))
    };
    let allowed = match op.id.as_str() {
        "listBackups" => holds("backup.status"),
        // The owner without accounts is told below that there are none.
        "removedAccounts" | "fleetLimits" => caller.owner || holds("node.user.list"),
        "regularKeys" => holds("cert.list"),
        "forgeAdminLink" => caller.key.is_none(),
        "feedback" | "pairingRequests" | "approvePairing" => !caller.owner && caller.key.is_none(),
        _ => true,
    };
    // Before the node is looked up: a refusal is the same for a paired node and an unknown one.
    if !allowed {
        return rest::refusal(server, caller, &op.id, "-", StatusCode::FORBIDDEN, "scope_refused");
    }
    let parts = server.admin.parts();
    if !parts.fleet.nodes().iter().any(|n| n.id == node) {
        return super::not_found();
    }
    let primary = super::authoritative_primary(parts.fleet.as_ref());
    let refuse = |status, code| rest::refusal(server, caller, &op.id, node, status, code);
    let refuse_msg = |status: StatusCode, code: &str, msg: &str| {
        server.admin.write(
            caller,
            Record {
                node,
                action: &op.id,
                inputs: json!({}),
                risk: "read",
                step_up: false,
                result: format!("refused: {code}"),
                job: None,
            },
        );
        answer(status, json!({ "error": { "code": code, "message": msg } }))
    };
    let now = server.admin.clock.now();
    let identity =
        web_login::bearer(header_str(headers, header::AUTHORIZATION)).unwrap_or("owner");
    let actor = auth::sha256_hex(&json!([caller.user_id, identity]).to_string());

    let run_read = |target: &str, action: &str| {
        let req = RunRequest {
            node: target.to_string(),
            action: action.to_string(),
            inputs: json!({}),
            risk: "read".to_string(),
            job: false,
            step_up: false,
            request_key: String::new(),
            admin_id: caller.user_id.clone(),
            admin_name: caller.username.clone(),
        };
        parts.runner.run(req)
    };

    match op.id.as_str() {
        "listBackups" => {
            match run_read(node, "backup.status").await {
                RunAnswer::Done { result } => {
                    let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(true);
                    if !ok {
                        return refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable");
                    }
                    let clean = scrub("backup.status", &json!({}), &result);
                    let wrapped = json!({ "ok": true, "result": clean });
                    if let Err((code, msg)) = rest_adapters::check_projectable("Backups", &wrapped)
                    {
                        return refuse_msg(StatusCode::SERVICE_UNAVAILABLE, code, &msg);
                    }
                    let projected = rest_adapters::project_success_body(
                        "Backups",
                        "backup.status",
                        node,
                        &wrapped,
                    );
                    let items = projected["items"].as_array().cloned().unwrap_or_default();
                    let Some(paged) = discovery::paginate(uri, &actor, uri.path(), items, now)
                    else {
                        return refuse(StatusCode::BAD_REQUEST, "invalid_page_token");
                    };
                    server.admin.write(
                        caller,
                        Record {
                            node,
                            action: &op.id,
                            inputs: json!({}),
                            risk: "read",
                            step_up: false,
                            result: "ok".into(),
                            job: None,
                        },
                    );
                    answer(StatusCode::OK, paged)
                }
                RunAnswer::Failed { .. } => refuse(StatusCode::BAD_GATEWAY, "target_unavailable"),
                _ => refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
            }
        }
        "removedAccounts" | "fleetLimits" => {
            if caller.owner {
                return refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable");
            }
            if primary.as_deref() != Some(node) {
                return refuse(StatusCode::FORBIDDEN, "wrong_authority");
            }
            if op.id == "fleetLimits" && uri.query().is_some() {
                return refuse(StatusCode::BAD_REQUEST, "invalid_request");
            }
            match run_read(node, "node.user.list").await {
                RunAnswer::Done { result } => {
                    let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(true);
                    if !ok {
                        return refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable");
                    }
                    let clean = scrub("node.user.list", &json!({}), &result);
                    let wrapped = json!({ "ok": true, "result": clean });
                    let target_schema = if op.id == "fleetLimits" {
                        "Limits"
                    } else {
                        "RemovedAccounts"
                    };
                    if let Err((code, msg)) =
                        rest_adapters::check_projectable(target_schema, &wrapped)
                    {
                        return refuse_msg(StatusCode::SERVICE_UNAVAILABLE, code, &msg);
                    }
                    let payload = if op.id == "fleetLimits" {
                        rest_adapters::project_success_body(
                            "Limits",
                            "node.user.list",
                            node,
                            &wrapped,
                        )
                    } else {
                        let projected = rest_adapters::project_success_body(
                            "RemovedAccounts",
                            "node.user.list",
                            node,
                            &wrapped,
                        );
                        let items = projected["items"].as_array().cloned().unwrap_or_default();
                        let Some(paged) = discovery::paginate(uri, &actor, uri.path(), items, now)
                        else {
                            return refuse(StatusCode::BAD_REQUEST, "invalid_page_token");
                        };
                        paged
                    };
                    server.admin.write(
                        caller,
                        Record {
                            node,
                            action: &op.id,
                            inputs: json!({}),
                            risk: "read",
                            step_up: false,
                            result: "ok".into(),
                            job: None,
                        },
                    );
                    answer(StatusCode::OK, payload)
                }
                RunAnswer::Failed { .. } => refuse(StatusCode::BAD_GATEWAY, "target_unavailable"),
                _ => refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
            }
        }
        "regularKeys" => {
            let req = RunRequest {
                node: node.to_string(),
                action: "cert.list".to_string(),
                inputs: json!({}),
                risk: "read".to_string(),
                job: false,
                step_up: false,
                request_key: String::new(),
                admin_id: caller.user_id.clone(),
                admin_name: caller.username.clone(),
            };
            match run_cert_list(server, caller, headers, node, req).await {
                RunAnswer::Done { result } => {
                    let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(true);
                    if !ok {
                        return refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable");
                    }
                    let clean = scrub("cert.list", &json!({}), &result);
                    let wrapped = json!({ "ok": true, "result": clean });
                    if let Err((code, msg)) = rest_adapters::check_projectable("Keys", &wrapped) {
                        return refuse_msg(StatusCode::SERVICE_UNAVAILABLE, code, &msg);
                    }
                    let projected = rest_adapters::project_success_body(
                        "Keys",
                        "cert.list",
                        node,
                        &wrapped,
                    );
                    let items = projected["items"].as_array().cloned().unwrap_or_default();
                    let Some(paged) = discovery::paginate(uri, &actor, uri.path(), items, now)
                    else {
                        return refuse(StatusCode::BAD_REQUEST, "invalid_page_token");
                    };
                    server.admin.write(
                        caller,
                        Record {
                            node,
                            action: &op.id,
                            inputs: json!({}),
                            risk: "read",
                            step_up: false,
                            result: "ok".into(),
                            job: None,
                        },
                    );
                    answer(StatusCode::OK, paged)
                }
                RunAnswer::Failed { .. } => refuse(StatusCode::BAD_GATEWAY, "target_unavailable"),
                _ => refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
            }
        }
        "forgeAdminLink" => {
            if uri.query().is_some() {
                return refuse(StatusCode::BAD_REQUEST, "invalid_request");
            }
            match run_read(node, "forge.status").await {
                RunAnswer::Done { mut result } => {
                    let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(true);
                    if !ok {
                        return refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable");
                    }
                    if let Some(f) = result.get_mut("fields").and_then(Value::as_object_mut) {
                        f.remove("adminUrl");
                        f.remove("linkRefused");
                    }
                    let mut wrapped = json!({ "ok": true, "result": scrub("forge.status", &json!({}), &result) });
                    project_forge_status(server, caller, headers, node, &mut wrapped);
                    let fields = &wrapped["result"]["fields"];
                    let admin_url = fields
                        .get("adminUrl")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty());
                    let state = if admin_url.is_some() {
                        "ready"
                    } else {
                        fields
                            .get("linkRefused")
                            .and_then(Value::as_str)
                            .unwrap_or("unavailable")
                    };
                    let mut out = json!({ "state": state });
                    if let Some(url) = admin_url {
                        out["redirect"] = json!(url);
                    }
                    server.admin.write(
                        caller,
                        Record {
                            node,
                            action: &op.id,
                            inputs: json!({}),
                            risk: "read",
                            step_up: false,
                            result: "ok".into(),
                            job: None,
                        },
                    );
                    no_store(answer(StatusCode::OK, out))
                }
                RunAnswer::Failed { .. } => refuse(StatusCode::BAD_GATEWAY, "target_unavailable"),
                _ => refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
            }
        }
        "feedback" => {
            if primary.as_deref() != Some(node) {
                return refuse(StatusCode::FORBIDDEN, "wrong_authority");
            }
            let auth_hv = headers.get(header::AUTHORIZATION);
            let Some(cursor) = discovery::Cursor::of(uri, &actor, now) else {
                return refuse(StatusCode::BAD_REQUEST, "invalid_page_token");
            };
            // The accounts service answers a few uploads at a time, newest first, with the offset of
            // the next ones: they are read until this page is full. A later page begins after the last
            // upload of the one before, which newer uploads may have moved further down meanwhile.
            let mut offset = cursor.offset.saturating_sub(1);
            let most = offset.saturating_add(FEEDBACK_READ);
            let mut begun = !cursor.continues();
            let mut items: Vec<Value> = Vec::new();
            let mut end = 0;
            let more = 'pages: loop {
                let path = if offset == 0 { "/ragon/v1/feedback".to_string() } else { format!("/ragon/v1/feedback?offset={offset}") };
                let (_, upstream) = match call_accounts(
                    server,
                    Method::GET,
                    &path,
                    auth_hv,
                    None,
                    peer,
                    Bytes::new(),
                )
                .await
                {
                    Ok(v) => v,
                    Err(r) => {
                        server.admin.write(
                            caller,
                            Record {
                                node,
                                action: &op.id,
                                inputs: json!({}),
                                risk: "read",
                                step_up: false,
                                result: "failed".into(),
                                job: None,
                            },
                        );
                        return r;
                    }
                };
                let entries = upstream.get("entries").or_else(|| upstream.get("items")).and_then(Value::as_array);
                for (at, entry) in (offset..).zip(entries.into_iter().flatten()) {
                    if items.len() == cursor.size {
                        break 'pages true;
                    }
                    let text = |name: &str| entry.get(name).and_then(Value::as_str);
                    let id = text("id").map_or_else(|| format!("fb-{at}"), str::to_string);
                    if begun {
                        end = at + 1;
                        items.push(json!({ "id": id, "username": text("username").unwrap_or(""), "text": text("text").unwrap_or("") }));
                    } else {
                        begun = cursor.follows(&id);
                    }
                }
                match upstream.get("next").and_then(Value::as_u64).and_then(|next| usize::try_from(next).ok()).filter(|next| *next > offset) {
                    None => break false,
                    Some(next) if items.len() < cursor.size && next < most => offset = next,
                    // A page that is not full at the limit goes on in the next one.
                    Some(_) => {
                        begun = !items.is_empty();
                        break true;
                    }
                }
            };
            if !begun {
                // The upload this page follows is kept no more, or too many came since: start again.
                return refuse(StatusCode::BAD_REQUEST, "invalid_page_token");
            }
            let next = items.last().filter(|_| more).and_then(|last| last["id"].as_str()).map(|id| cursor.next(end, id));
            let paged = json!({ "items": items, "nextPageToken": next });
            server.admin.write(
                caller,
                Record {
                    node,
                    action: &op.id,
                    inputs: json!({}),
                    risk: "read",
                    step_up: false,
                    result: "ok".into(),
                    job: None,
                },
            );
            no_store(answer(StatusCode::OK, paged))
        }
        // The primary's accounts service owns the switch, the live check of the admin's session and
        // the approval's own audit line; a switch that is off answers 404 `unknown_url` here too, and
        // the dashboard's read of a queue that does not exist leaves no line.
        "pairingRequests" | "approvePairing" => {
            if primary.as_deref() != Some(node) {
                return refuse(StatusCode::FORBIDDEN, "wrong_authority");
            }
            let approving = op.id == "approvePairing";
            let (method, path, sent) = if approving {
                let Some(id) = params.id.filter(|id| {
                    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                }) else {
                    return refuse(StatusCode::BAD_REQUEST, "invalid_request");
                };
                if let Err(refused) = parse_json_only(headers, uri, body, &[]).await {
                    return refused;
                }
                (Method::POST, "/ragon/v1/nodes/pairing/approve", json!({ "id": id }))
            } else {
                (Method::GET, "/ragon/v1/nodes/pairing/requests", Value::Null)
            };
            let content_type = approving.then(|| HeaderValue::from_static("application/json"));
            let bytes = if approving { Bytes::from(sent.to_string()) } else { Bytes::new() };
            let auth_hv = headers.get(header::AUTHORIZATION);
            let answered = call_accounts(server, method, path, auth_hv, content_type, peer, bytes).await;
            let record = |result: &str| {
                server.admin.write(
                    caller,
                    Record {
                        node,
                        action: &op.id,
                        inputs: if approving { sent.clone() } else { json!({}) },
                        risk: if approving { "risky" } else { "read" },
                        step_up: false,
                        result: result.into(),
                        job: None,
                    },
                );
            };
            let upstream = match answered {
                Ok((_, upstream)) => upstream,
                Err(refused) => {
                    if approving || refused.status() != StatusCode::NOT_FOUND {
                        record("failed");
                    }
                    return refused;
                }
            };
            if approving {
                if upstream["status"] != "approved" || upstream["id"] != sent["id"] {
                    record("failed");
                    return err(StatusCode::BAD_GATEWAY, "target_unavailable", "The accounts service gave no approval.");
                }
                record("ok");
                return no_store(answer(StatusCode::OK, json!({ "id": sent["id"], "status": "approved" })));
            }
            let pending: Option<Vec<Value>> = upstream["requests"].as_array().and_then(|rows| {
                rows.iter()
                    .map(|row| {
                        Some(json!({
                            "id": row["id"].as_str()?,
                            "nodeId": row["node_id"].as_str()?,
                            "code": row["code"].as_str()?,
                            // The service keeps fractions of a second; the published schema is whole ones.
                            "expires": row["expires"].as_f64()? as u64,
                        }))
                    })
                    .collect()
            });
            let Some(items) = pending else {
                record("failed");
                return err(StatusCode::BAD_GATEWAY, "target_unavailable", "The accounts service gave no pairing queue.");
            };
            let Some(mut paged) = discovery::paginate(uri, &actor, uri.path(), items, now) else {
                return refuse(StatusCode::BAD_REQUEST, "invalid_page_token");
            };
            paged["overflow"] = json!(upstream["overflow"] == true);
            record("ok");
            no_store(answer(StatusCode::OK, paged))
        }
        _ => super::not_found(),
    }
}

#[cfg(test)]
mod origin_tests {
    use super::*;

    fn with(name: header::HeaderName, value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(name, header::HeaderValue::from_str(value).unwrap());
        headers
    }

    #[test]
    fn a_form_post_is_recognised_whatever_the_case_or_charset() {
        assert!(is_form_urlencoded(&with(header::CONTENT_TYPE, "application/x-www-form-urlencoded")));
        assert!(is_form_urlencoded(&with(header::CONTENT_TYPE, "Application/X-WWW-Form-Urlencoded; charset=utf-8")));
        assert!(!is_form_urlencoded(&with(header::CONTENT_TYPE, "application/json")));
        assert!(!is_form_urlencoded(&HeaderMap::new()));
    }

    #[test]
    fn only_the_two_known_app_origins_are_not_foreign() {
        assert!(!foreign_app_origin(&with(header::ORIGIN, "app://-")));
        assert!(!foreign_app_origin(&with(header::ORIGIN, " APP://ragon ")));
        assert!(foreign_app_origin(&with(header::ORIGIN, "app://evil")));
        assert!(foreign_app_origin(&with(header::ORIGIN, "app:other")));
        assert!(!foreign_app_origin(&with(header::ORIGIN, "https://example.test")));
        assert!(!foreign_app_origin(&HeaderMap::new()));
    }
}
