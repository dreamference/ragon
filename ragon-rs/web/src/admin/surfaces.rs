//! Fixed access, self-service account, device, status, and split node resource adapters
//! under `/api/admin/v1/*`.
//!
//! Pre-admit adapters (`access/*` and `account*`) run under their own distinct authorities
//! (login policy, account bearer token, device owner cookie, one-time launch/pair code, or
//! monitor-page admission) before `admin::admit`. Post-admit node resource adapters
//! (`listBackups`, `removedAccounts`, `fleetLimits`, `regularKeys`, `forgeAdminLink`, `feedback`)
//! run after `admin::admit` with full scope and target-node verification.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Query};
use axum::http::request::Parts as RequestParts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::Response;
use serde_json::{Map, Value, json};

use super::registry::{OPERATIONS, Operation, Parameters};
use super::{
    Caller, KeyRecord, Record, RunAnswer, RunRequest, Server, answer, audit, discovery, header_str,
    is_json, own_origin, project_forge_status, rest, rest_adapters, run_cert_list, scrub,
    wire_json,
};
use crate::{account, ask, auth, server, web_login};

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
    let parsed: Value = if raw.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&raw).unwrap_or_else(|_| json!({}))
    };
    if !status.is_success() {
        let mut refused = upstream_error_response(status, parsed);
        if let Some(value) = wait {
            refused.headers_mut().insert(header::RETRY_AFTER, value);
        }
        return Err(refused);
    }
    Ok((status, parsed))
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
            if !server.password_network(&head.extensions, &head.headers) {
                server::audit_password_network_refusal();
                return err(StatusCode::FORBIDDEN, "forbidden", "Password sign-in is unavailable on this connection.");
            }
            let fields = match parse_json_only(
                &head.headers,
                &head.uri,
                body,
                &["username", "password", "create", "new_password", "remember_device"],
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
                    let cookie = upstream.as_object_mut().and_then(|set| set.remove("browser_cookie"));
                    let mut response = no_store(answer(StatusCode::OK, credential_set(&upstream)));
                    if let Some(cookie) = cookie.as_ref().and_then(Value::as_str)
                        && cookie.len() == 43 && cookie.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
                    {
                        let tls = head.extensions.get::<ConnectInfo<crate::tls::Peer>>().is_some_and(|p| p.0.tls);
                        let front = server.public_host(header_str(&head.headers, header::HOST));
                        let secure = if tls || front { "; Secure" } else { "" };
                        let value = format!("{}={cookie}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{secure}", server::BROWSER_DEVICE_COOKIE, server::DEVICE_COOKIE_MAX_AGE);
                        if let Ok(value) = HeaderValue::from_str(&value) {
                            response.headers_mut().insert(header::SET_COOKIE, value);
                        }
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
            let sent = server.login.current_refresh(refresh);
            let encoded = web_login::form_encode(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", sent.as_str()),
                ("client_id", web_login::CLIENT_ID),
            ]);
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
                Ok((_, upstream)) => {
                    server.login.browser_answered(refresh, &upstream);
                    no_store(answer(StatusCode::OK, credential_set(&upstream)))
                }
                Err(r) => r,
            }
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
            let identity = match server.verify_served(token).await {
                Some(identity) => identity,
                None => match server.login.verify(token).await {
                    Some(identity) if server.claim_account(&head.headers, &identity) => identity,
                    Some(_) => {
                        return err(
                            StatusCode::FORBIDDEN,
                            "wrong_account",
                            server::WRONG_ACCOUNT.trim_end(),
                        );
                    }
                    None => {
                        return err(
                            StatusCode::UNAUTHORIZED,
                            "invalid_token",
                            "Invalid access token.",
                        );
                    }
                },
            };
            let told = server.attach_login(&head.headers, token, refresh, identity.clone());
            no_store(answer(
                StatusCode::OK,
                json!({
                    "state": "attached",
                    "username": identity.username,
                    "role": identity.role,
                    "app_servers": told,
                }),
            ))
        }
        "signOut" => {
            // Whatever the accounts service answers, this session's Ask conversation ends here.
            end_ask_conversations(server, &head.headers, false).await;
            if head.uri.query().is_some() {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "Unexpected query string.",
                );
            }
            if let Some(response) = server::browser_logout(server, &head.headers).await {
                return response;
            }
            let known = match web_login::bearer(header_str(&head.headers, header::AUTHORIZATION)) {
                Some(token) => server.verify_served(token).await.is_some(),
                None => false,
            };
            if !known {
                return err(
                    StatusCode::UNAUTHORIZED,
                    "invalid_token",
                    "Invalid access token.",
                );
            }
            server.login.clear_session();
            no_store(answer(
                StatusCode::OK,
                json!({ "state": "signed_out", "ok": true }),
            ))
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
            if !auth::take_login_code(&server.config.state_dir, code) {
                return err(
                    StatusCode::UNAUTHORIZED,
                    "invalid_code",
                    "That one-time link is invalid or has already been used.",
                );
            }
            let session_token = server.new_session_with(bridge);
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
        "redeemPair" => {
            let fields =
                match parse_json_or_form(&head.headers, &head.uri, body, &["code", "name"]).await {
                    Ok(f) => f,
                    Err(r) => return r,
                };
            let Some(raw_code) = fields.get("code").and_then(Value::as_str) else {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "code is required.",
                );
            };
            let code = raw_code.trim();
            if code.is_empty() {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "code is required.",
                );
            }
            let name = match fields.get("name") {
                None => "",
                Some(Value::String(s)) => s.as_str(),
                Some(_) => {
                    return err(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "name must be a string.",
                    );
                }
            };
            let state = &server.config.state_dir;
            if ask::is_bridge_device(name) && server.served_account().is_some() {
                return err(
                    StatusCode::FORBIDDEN,
                    "bridge_pairs_through_account",
                    server::BRIDGE_PAIRS_THROUGH_ITS_ACCOUNT.trim_end(),
                );
            }
            if auth::take_pairing_code(state, code) {
                server.pairing_failures.store(0, Ordering::Relaxed);
                match auth::add_device(state, name) {
                    Ok((device_id, device_token)) => {
                        let cookie = format!(
                            "{}={device_token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
                            auth::DEVICE_COOKIE,
                            server::DEVICE_COOKIE_MAX_AGE
                        );
                        let mut resp = no_store(answer(
                            StatusCode::OK,
                            json!({
                                "state": "paired",
                                "redirect": "/",
                                "deviceId": device_id,
                            }),
                        ));
                        if let Ok(hv) = HeaderValue::from_str(&cookie) {
                            resp.headers_mut().insert(header::SET_COOKIE, hv);
                        }
                        resp
                    }
                    Err(io_err) => err(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "unavailable",
                        &format!("Could not record the device: {io_err}"),
                    ),
                }
            } else {
                server.pairing_failed();
                tokio::time::sleep(Duration::from_millis(500)).await;
                err(
                    StatusCode::UNAUTHORIZED,
                    "invalid_pairing_code",
                    "That code is wrong or has expired.",
                )
            }
        }
        "devices" => {
            if let Err(r) = check_owner_device_session(server, &head.headers) {
                return r;
            }
            let list = auth::load_devices(&server.config.state_dir);
            let total = list.len();
            let rows: Vec<Value> = list
                .into_iter()
                .map(|dev| {
                    let mut m = Map::new();
                    m.insert("name".into(), json!(dev.name));
                    m.insert("scope".into(), json!(dev.scope.name()));
                    m.insert("kind".into(), json!(dev.kind.name()));
                    m.insert("created".into(), json!(audit::stamp(dev.created)));
                    m.insert("lastUsed".into(), json!(audit::stamp(dev.last_used)));
                    rest_adapters::entry_from_map(&dev.id, &m)
                })
                .collect();
            let Some(mut paged) =
                discovery::paginate(&head.uri, "owner:devices", head.uri.path(), rows, now)
            else {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_page_token",
                    "Invalid pageSize or pageToken.",
                );
            };
            paged["summary"] = json!(format!("{total} paired device(s)"));
            paged["phoneAvailable"] = json!(server.config.phone_admin.is_some());
            no_store(answer(StatusCode::OK, paged))
        }
        "newPair" => {
            if let Err(r) = check_owner_device_session(server, &head.headers) {
                return r;
            }
            if let Err(r) = parse_json_or_form(&head.headers, &head.uri, body, &[]).await {
                return r;
            }
            match auth::issue_pairing_code(&server.config.state_dir) {
                Ok(code) => no_store(answer(
                    StatusCode::OK,
                    json!({
                        "state": "issued",
                        "expiresIn": 600,
                        "once": {
                            "code": code,
                            "port": server.config.port.to_string(),
                        },
                    }),
                )),
                Err(io_err) => err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "unavailable",
                    &format!("Could not write a pairing code: {io_err}"),
                ),
            }
        }
        "newPhonePair" => {
            if let Err(r) = check_owner_device_session(server, &head.headers) {
                return r;
            }
            if let Err(r) = parse_json_or_form(&head.headers, &head.uri, body, &[]).await {
                return r;
            }
            let Some(admin_bin) = server.config.phone_admin.clone() else {
                return err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "phone_pair_unavailable",
                    "Phone pairing is not configured on this node.",
                );
            };
            let state = &server.config.state_dir;
            let _ = std::fs::create_dir_all(state);
            let file = state.join(format!("phone-bundle-v1-{}.json", super::hop::fresh_nonce()));
            let outcome = server::mint_phone_bundle(&admin_bin, &file).await;
            let _ = std::fs::remove_file(&file);
            match outcome {
                Ok(bundle) => {
                    let mut once = Map::new();
                    once.insert("managementUrl".into(), json!(bundle.management_url));
                    once.insert("setupKey".into(), json!(bundle.setup_key));
                    once.insert("overlayName".into(), json!(bundle.overlay_name));
                    if let Some(ca) = bundle.ca {
                        once.insert("ca".into(), json!(ca));
                    }
                    no_store(answer(
                        StatusCode::OK,
                        json!({
                            "state": "issued",
                            "once": Value::Object(once),
                        }),
                    ))
                }
                Err(reason) => err(StatusCode::BAD_GATEWAY, "target_unavailable", &reason),
            }
        }
        "deviceScope" | "deviceScopeForm" => {
            if let Err(r) = check_owner_device_session(server, &head.headers) {
                return r;
            }
            let Some(id) = params.id else {
                return super::not_found();
            };
            let fields = if op.id == "deviceScope" {
                match parse_json_only(&head.headers, &head.uri, body, &["scope"]).await {
                    Ok(f) => f,
                    Err(r) => return r,
                }
            } else {
                match parse_json_or_form(&head.headers, &head.uri, body, &["scope"]).await {
                    Ok(f) => f,
                    Err(r) => return r,
                }
            };
            let Some(scope_str) = fields.get("scope").and_then(Value::as_str) else {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "scope is required.",
                );
            };
            let Some(scope) = auth::Scope::parse(scope_str) else {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "scope must be watch or control.",
                );
            };
            match auth::set_scope(&server.config.state_dir, id, scope) {
                Ok(changed) if changed.is_empty() => err(
                    StatusCode::BAD_REQUEST,
                    "unknown_device",
                    "No paired device has that id.",
                ),
                Ok(_) => no_store(answer(
                    StatusCode::OK,
                    json!({
                        "summary": format!("Device {id} scope changed to {}.", scope.name()),
                        "changed": true,
                    }),
                )),
                Err(io_err) => err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "unavailable",
                    &format!("Could not change scope: {io_err}"),
                ),
            }
        }
        "revokeDevice" | "deviceRevokeForm" => {
            if let Err(r) = check_owner_device_session(server, &head.headers) {
                return r;
            }
            let Some(id) = params.id else {
                return super::not_found();
            };
            if op.id == "revokeDevice" {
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
            } else {
                let fields = match parse_json_or_form(
                    &head.headers,
                    &head.uri,
                    body,
                    &["confirmTarget"],
                )
                .await
                {
                    Ok(f) => f,
                    Err(r) => return r,
                };
                match fields.get("confirmTarget").and_then(Value::as_str) {
                    None | Some("") => {
                        return err(
                            StatusCode::PRECONDITION_REQUIRED,
                            "confirmation_required",
                            "confirmTarget is required.",
                        );
                    }
                    Some(given) if given != id => {
                        return err(
                            StatusCode::BAD_REQUEST,
                            "invalid_confirmation",
                            "Confirmation target mismatch.",
                        );
                    }
                    Some(_) => {}
                }
            }
            let state = &server.config.state_dir;
            let known = auth::load_devices(state).iter().any(|d| d.id == id);
            if !known {
                return err(
                    StatusCode::BAD_REQUEST,
                    "unknown_device",
                    "No paired device has that id.",
                );
            }
            match auth::revoke_device_by_id(state, id) {
                Ok(_) => no_store(answer(
                    StatusCode::OK,
                    json!({
                        "summary": format!("Device {id} revoked."),
                        "changed": true,
                    }),
                )),
                Err(io_err) => err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "unavailable",
                    &format!("Could not revoke device: {io_err}"),
                ),
            }
        }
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
                    "Sign in or pair this device first.",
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
                &["grant_type", "username", "password", "refresh_token"],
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
            let mut presented: Option<String> = None;
            let encoded = match grant_type {
                "password" => {
                    if !server.password_network(&head.extensions, &head.headers) {
                        server::audit_password_network_refusal();
                return err(StatusCode::FORBIDDEN, "forbidden", "Password sign-in is unavailable on this connection.");
                    }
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
                    web_login::form_encode(&[
                        ("grant_type", "password"),
                        ("username", u),
                        ("password", p),
                        ("client_id", web_login::CLIENT_ID),
                    ])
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
                    presented = Some(rt.to_string());
                    web_login::form_encode(&[
                        ("grant_type", "refresh_token"),
                        ("refresh_token", server.login.current_refresh(rt).as_str()),
                        ("client_id", web_login::CLIENT_ID),
                    ])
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
                Ok((_, upstream)) => {
                    if let Some(presented) = &presented {
                        server.login.browser_answered(presented, &upstream);
                    }
                    no_store(answer(StatusCode::OK, credential_set(&upstream)))
                }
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
            // The accounts service needs the chat kind (accounts_bindings.py `check_kind`).
            let fields = match parse_json_only(&head.headers, &head.uri, body, &["kind"]).await {
                Ok(v) => v,
                Err(r) => return r,
            };
            let kind = fields.get("kind").and_then(Value::as_str).unwrap_or("");
            let (_, upstream) = match call_accounts(
                server,
                Method::POST,
                "/ragon/v1/bindings",
                auth_hv,
                json_ct(),
                peer,
                Bytes::from(json!({ "chat_kind": kind }).to_string()),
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
) -> Response {
    let Some(node) = params.node else {
        return super::not_found();
    };
    let peer = server.relay_addr(peer, headers);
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

    let permits_source = |source_id: &str| -> bool {
        OPERATIONS
            .iter()
            .find(|o| o.id == source_id)
            .is_some_and(|src| {
                discovery::permitted(server, caller, key, src, node, primary.as_deref())
            })
    };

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
            if !permits_source("backup.status") {
                return refuse(StatusCode::FORBIDDEN, "scope_refused");
            }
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
            if !permits_source("node.user.list") {
                return refuse(StatusCode::FORBIDDEN, "scope_refused");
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
            if !permits_source("cert.list") {
                return refuse(StatusCode::FORBIDDEN, "scope_refused");
            }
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
            if caller.key.is_some() {
                return refuse(StatusCode::FORBIDDEN, "scope_refused");
            }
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
            if caller.owner || caller.key.is_some() {
                return refuse(StatusCode::FORBIDDEN, "scope_refused");
            }
            if primary.as_deref() != Some(node) {
                return refuse(StatusCode::FORBIDDEN, "wrong_authority");
            }
            let auth_hv = headers.get(header::AUTHORIZATION);
            let (_, upstream) = match call_accounts(
                server,
                Method::GET,
                "/ragon/v1/feedback",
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
            let entries = upstream
                .get("entries")
                .or_else(|| upstream.get("items"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let items: Vec<Value> = entries
                .into_iter()
                .enumerate()
                .filter_map(|(i, v)| v.as_object().cloned().map(|m| (i, m)))
                .map(|(i, m)| {
                    json!({
                        "id": m.get("id").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("fb-{i}")),
                        "username": m.get("username").and_then(Value::as_str).unwrap_or(""),
                        "text": m.get("text").and_then(Value::as_str).unwrap_or(""),
                    })
                })
                .collect();
            let Some(paged) = discovery::paginate(uri, &actor, uri.path(), items, now) else {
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
            no_store(answer(StatusCode::OK, paged))
        }
        _ => super::not_found(),
    }
}
