//! Translate an admitted Admin v1 REST operation to one vetted catalogue execution.

use std::future::Future;
use std::sync::Arc;
use std::sync::LazyLock;

use axum::body::Body;
use axum::extract::Query;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::Response;
use serde::Deserialize;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

use super::Caller;
use super::Record;
use super::Server;
use super::answer;
use super::is_json;
use super::registry::Operation;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Confirmation {
    action: String,
    node_id: String,
    target: String,
    /// The node's name as the administrator typed it, for a protection switched off
    /// (`typed_node_name`); never part of the target comparison.
    #[serde(default)]
    node_name: Option<String>,
}

pub(super) struct Submission {
    pub operation: &'static Operation,
    confirmation: Option<Confirmation>,
}

impl Submission {
    pub fn confirmed(&self, node: &str, inputs: &Value, fleet_snapshot: Option<&str>) -> bool {
        let Some(given) = &self.confirmation else {
            return false;
        };
        if given.action != self.operation.id || given.node_id != node {
            return false;
        }
        if self.operation.id == "fleet.run" {
            return fleet_snapshot.is_some_and(|snap| !snap.is_empty() && snap == given.target);
        }
        let target = match self.operation.target_field.as_deref() {
            None => node,
            Some(field) => match inputs.get(field) {
                Some(Value::String(value)) => value,
                // Multi-target selections require a server-held snapshot ID.
                Some(_) => return false,
                None => node,
            },
        };
        !target.is_empty() && target == given.target
    }

    /// The confirm field of a legacy `/api/admin/run` body (the object v1 takes), checked by
    /// `confirmed` like v1's. `Ok(None)`: none given. `Err`: not a confirmation of this action.
    pub fn legacy(action: &str, confirm: Option<&Value>) -> Result<Option<Self>, ()> {
        let Some(confirm) = confirm else {
            return Ok(None);
        };
        let confirmation: Confirmation = serde_json::from_value(confirm.clone()).map_err(|_| ())?;
        let operation = super::registry::OPERATIONS
            .iter()
            .find(|op| op.binding == super::registry::Binding::Catalogue && op.id == action)
            .ok_or(())?;
        Ok(Some(Self { operation, confirmation: Some(confirmation) }))
    }

    /// The inputs a legacy confirmation is checked against: a list target (node.migrate's secondaries)
    /// is named as its ids, sorted and joined with commas, since `confirmed` takes one string.
    pub fn legacy_inputs(&self, inputs: &Value) -> Value {
        let mut out = inputs.clone();
        let Some(field) = self.operation.target_field.as_deref().filter(|_| self.operation.id != "fleet.run") else {
            return out;
        };
        if let Some(Value::Array(items)) = inputs.get(field) {
            let mut ids: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
            if ids.len() == items.len() && !ids.is_empty() {
                ids.sort_unstable();
                out[field] = Value::String(ids.join(","));
            }
        }
        out
    }

    pub fn confirmation_supplied(&self) -> bool {
        self.confirmation.is_some()
    }

    /// The node name typed into the confirmation, if any.
    pub fn typed_node_name(&self) -> Option<&str> {
        self.confirmation.as_ref().and_then(|c| c.node_name.as_deref())
    }

    pub fn confirmation_tuple(&self) -> Option<(&str, &str, &str)> {
        self.confirmation
            .as_ref()
            .map(|c| (c.action.as_str(), c.node_id.as_str(), c.target.as_str()))
    }
}

/// An omitted non-optional catalogue boolean means `false`. Object keys stay sorted (`serde_json`
/// `BTreeMap`) and list order is preserved so step-up proofs and replay checks compare canonical intent.
pub(super) fn canonical_inputs(
    catalogue: &crate::policy::AdminCatalogue,
    action: &str,
    inputs: &Value,
) -> Value {
    let mut result = inputs.clone();
    if let Some(fields) = result.as_object_mut()
        && let Some(spec_map) = catalogue
            .actions()
            .get(action)
            .and_then(|entry| entry.get("inputs"))
            .and_then(Value::as_object)
    {
        for (name, spec) in spec_map {
            if spec == "bool" {
                fields.entry(name).or_insert(Value::Bool(false));
            }
        }
        if let Some(inner) = fields.get("action").and_then(Value::as_str)
            && catalogue.actions().contains_key(inner)
            && let Some(nested) = fields.get("inputs")
        {
            let nested = canonical_inputs(catalogue, inner, nested);
            fields.insert("inputs".to_owned(), nested);
        }
    }
    result
}

/// Keyed HMAC-SHA256 digest using a provided 32-byte node-private key so secret inputs never sit
/// unkeyed in replay entries on disk or in memory.
pub(super) fn intent_digest_with_key(key: &[u8; 32], domain: &str, payload: &Value) -> String {
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for (idx, byte) in key.iter().enumerate() {
        ipad[idx] ^= byte;
        opad[idx] ^= byte;
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(json!([domain, payload]).to_string().as_bytes());
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let digest = outer.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Keyed HMAC-SHA256 digest using a node-private per-process random 32-byte key.
pub(super) fn intent_digest(domain: &str, payload: &Value) -> String {
    static KEY: LazyLock<[u8; 32]> = LazyLock::new(rand::random);
    intent_digest_with_key(&KEY, domain, payload)
}

fn query_inputs(uri: &Uri, specs: &Value) -> Option<Map<String, Value>> {
    let Query(pairs) = Query::<Vec<(String, String)>>::try_from_uri(uri).ok()?;
    let mut fields = Map::new();
    for (field, raw) in pairs {
        let kind = specs.get(&field)?;
        let kind = kind.as_str().unwrap_or("").trim_end_matches('?');
        let (list, kind) = match kind.strip_prefix("list:") {
            Some(inner) => (true, inner),
            None => (false, kind),
        };
        let value = if kind == "bool" {
            Value::Bool(raw.parse().ok()?)
        } else if kind == "port" || kind.starts_with("int:") {
            Value::from(crate::ascii_int(&raw)?)
        } else {
            Value::String(raw)
        };
        if list {
            fields
                .entry(field)
                .or_insert_with(|| Value::Array(Vec::new()))
                .as_array_mut()?
                .push(value);
        } else if fields.insert(field, value).is_some() {
            return None;
        }
    }
    Some(fields)
}

pub(super) fn one_header<'a>(
    headers: &'a HeaderMap,
    name: &'static str,
) -> Result<Option<&'a str>, ()> {
    let mut values = headers.get_all(name).iter();
    let value = values
        .next()
        .map(|value| value.to_str().map_err(|_| ()))
        .transpose()?;
    if values.next().is_some() || value.is_some_and(str::is_empty) {
        Err(())
    } else {
        Ok(value)
    }
}

pub(super) fn refusal(
    server: &Server,
    caller: &Caller,
    op: &str,
    node: &str,
    status: StatusCode,
    code: &'static str,
) -> Response {
    refusal_attributed(server, caller, None, None, op, node, status, code)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn refusal_attributed(
    server: &Server,
    caller: &Caller,
    selected_node: Option<&str>,
    receipt_id: Option<&str>,
    op: &str,
    node: &str,
    status: StatusCode,
    code: &'static str,
) -> Response {
    // "-" names no node: a refusal before the grant looks none up.
    let valid_node = (node != "-")
        .then(|| server.admin.parts().fleet.nodes().into_iter().find(|known| known.id == node))
        .flatten()
        .map(|known| known.id);
    let audit_node = valid_node.as_deref().unwrap_or("-");
    let selected = selected_node.filter(|sel| valid_node.as_deref().is_some_and(|n| n != *sel));
    server.admin.write_targeted_receipt(
        caller,
        selected,
        receipt_id,
        Record {
            node: audit_node,
            action: op,
            inputs: json!({}),
            risk: "read",
            step_up: false,
            result: format!("refused: {code}"),
            job: None,
        },
    );
    answer(status, json!({ "error": { "code": code }, "refused": code }))
}

pub(super) async fn command(
    server: &Arc<Server>,
    caller: &Caller,
    headers: &HeaderMap,
    uri: &Uri,
    operation: &'static Operation,
    node: &str,
    body: Body,
) -> Response {
    // Inspect and verify `Admin-Review` up front so early validation refusals retain verified
    // Ask provenance, selected-member attribution and bound receipt correlation without logging
    // unvalidated inputs or raw unissued tokens.
    let session = super::ask_actions::session_of(headers);
    let peek_nonce = one_header(headers, "idempotency-key")
        .ok()
        .flatten()
        .filter(|id| crate::policy::admin_node_id(id))
        .map(str::to_owned);
    let (attributed_caller, selected_for_audit, early_receipt_id, review_ticket) =
        match one_header(headers, "admin-review") {
            Err(()) => {
                return refusal(
                    server,
                    caller,
                    &operation.id,
                    node,
                    StatusCode::FORBIDDEN,
                    "review_refused",
                );
            }
            // Advisor mode (`ask::ACTING_ENV` off): nothing runs from an Ask review.
            Ok(Some(_)) if !server.admin.parts().ask_acting => {
                return refusal(
                    server,
                    caller,
                    &operation.id,
                    node,
                    StatusCode::FORBIDDEN,
                    super::ask::ADVISOR_REFUSED,
                );
            }
            Ok(Some(_)) if caller.key.is_some() => {
                return refusal(
                    server,
                    caller,
                    &operation.id,
                    node,
                    StatusCode::FORBIDDEN,
                    "review_refused",
                );
            }
            Ok(Some(ticket_id)) => {
                let verified = match server.admin.ask().lookup(&caller.user_id, &session, ticket_id) {
                    super::ask_actions::Lookup::Found(ticket) => {
                        let node_ok = ticket.node == node
                            || (super::is_accounts_action(&operation.id) && ticket.target == node);
                        (ticket.action == operation.id && node_ok).then_some(ticket)
                    }
                    super::ask_actions::Lookup::Unknown => None,
                };
                if let Some(ticket) = verified {
                    let asked = Caller {
                        ask: Some(ticket.words),
                        ..caller.clone()
                    };
                    let selected = (ticket.node != node).then_some(ticket.node);
                    let rid = peek_nonce
                        .as_deref()
                        .map(|n| super::ask_actions::ask_receipt_id(ticket_id, n));
                    (asked, selected, rid, Some(ticket_id.to_owned()))
                } else {
                    (caller.clone(), None, None, Some(ticket_id.to_owned()))
                }
            }
            Ok(None) => (caller.clone(), None, None, None),
        };

    let refuse = |status, code: &'static str| {
        refusal_attributed(
            server,
            &attributed_caller,
            selected_for_audit.as_deref(),
            early_receipt_id.as_deref(),
            &operation.id,
            node,
            status,
            code,
        )
    };
    let invalid = || refuse(StatusCode::BAD_REQUEST, "invalid_request");
    let is_read = operation.method == Method::GET.as_str();
    if !is_read && !is_json(headers) {
        return refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type");
    }
    let Ok(bytes) = axum::body::to_bytes(body, if is_read { 0 } else { super::BODY_CAP }).await
    else {
        return refuse(
            if is_read {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::PAYLOAD_TOO_LARGE
            },
            "invalid_body",
        );
    };
    let catalogue = &server.policy.admin_actions;
    let Some(entry) = catalogue.actions().get(&operation.id) else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable");
    };
    let mut fields = if is_read {
        let Some(fields) = query_inputs(uri, &entry["inputs"]) else {
            return invalid();
        };
        fields
    } else {
        if uri.query().is_some() {
            return invalid();
        }
        let Ok(fields) = super::wire_json::object(&bytes) else {
            return invalid();
        };
        fields
    };
    let confirm = fields.remove("confirm");
    let Ok(confirmation) = confirm.map(serde_json::from_value).transpose() else {
        return invalid();
    };
    let typed = fields.remove("confirmPhrase");
    let inputs = Value::Object(fields);
    let Ok(lists) = super::lists_for_slashes(server, node, &operation.id, &inputs, caller, headers, true).await else {
        return refusal(server, caller, &operation.id, "-", StatusCode::FORBIDDEN, "scope_refused");
    };
    if catalogue
        .vet_inputs(&operation.id, &inputs, &lists)
        .is_err()
    {
        return refuse(StatusCode::BAD_REQUEST, "invalid_inputs");
    }
    let Ok(nonce) = one_header(headers, "idempotency-key") else {
        return invalid();
    };
    let nonce = match nonce {
        Some(id) if crate::policy::admin_node_id(id) => id.to_owned(),
        None if is_read => super::ask_actions::new_ticket_id(),
        _ => return invalid(),
    };
    let mut message =
        json!({ "action": operation.id, "node": node, "nonce": nonce, "inputs": inputs });
    match one_header(headers, "admin-step-up") {
        Ok(Some(proof)) => message["stepUp"] = json!(proof),
        Ok(None) => {}
        Err(()) => return invalid(),
    }
    match review_ticket {
        Some(ticket) => {
            message["ask"] = json!(ticket);
            if let Some(phrase) = typed {
                if !phrase.is_string() {
                    return invalid();
                }
                message["confirm"] = phrase;
            }
        }
        None if typed.is_none() => {}
        None => return refuse(StatusCode::FORBIDDEN, "review_refused"),
    }
    let submission = Submission {
        operation,
        confirmation,
    };
    let response = super::run(
        server,
        caller,
        headers,
        message.to_string().as_bytes(),
        Some((&submission, lists)),
    )
    .await;
    let status = response.status();
    if !status.is_success() {
        return response;
    }
    let saved_location = response
        .headers()
        .get(axum::http::header::LOCATION)
        .cloned();
    let Ok(raw_body) = axum::body::to_bytes(response.into_body(), super::BODY_CAP * 16).await
    else {
        return refuse(StatusCode::BAD_GATEWAY, "invalid_result");
    };
    let Ok(parsed) = serde_json::from_slice::<Value>(&raw_body) else {
        return refuse(StatusCode::BAD_GATEWAY, "invalid_result");
    };
    if parsed.get("ok") == Some(&Value::Bool(false)) {
        let inner = parsed.get("result").unwrap_or(&parsed);
        let code = inner
            .get("refused")
            .or_else(|| parsed.get("refused"))
            .and_then(Value::as_str)
            .unwrap_or("command_refused");
        let greyed = inner
            .get("greyed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let msg = inner
            .get("summary")
            .or_else(|| inner.get("reason"))
            .or_else(|| parsed.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("Command refused");
        let err_status = if greyed
            || matches!(
                code,
                "unavailable" | "cert_lifecycle_unavailable" | "not_ready" | "planned"
            ) {
            StatusCode::SERVICE_UNAVAILABLE
        } else if matches!(
            code,
            "airgap"
                | "no_source"
                | "ownership"
                | "read_only_worker"
                | "secret_output"
                | "manual"
                | "ticket"
                | "lifecycle"
                | "platform"
        ) {
            StatusCode::FORBIDDEN
        } else if code == "confirmation_required" {
            StatusCode::PRECONDITION_REQUIRED
        } else if matches!(code, "busy" | "busy_now" | "conflict" | "outcome_unconfirmed" | "stale_confirmation" | "rollback_disabled") {
            StatusCode::CONFLICT
        } else {
            StatusCode::BAD_REQUEST
        };
        let mut error = json!({ "code": code, "message": msg });
        if code == "confirmation_required" {
            // The node asks for the two versions of a rollback, not for the name of a target.
            error["fields"] = ["installed", "previous"].map(|field| json!({ "field": field, "reason": "required" })).into();
        }
        return answer(err_status, json!({ "error": error }));
    }
    if status == StatusCode::ACCEPTED && parsed.get("id").is_some() && parsed.get("job").is_none() {
        let mut resp = answer(StatusCode::ACCEPTED, parsed);
        if let Some(loc) = saved_location {
            resp.headers_mut().insert(axum::http::header::LOCATION, loc);
        }
        return resp;
    }
    if status == StatusCode::ACCEPTED || parsed.get("job").is_some() {
        let cancellable = entry
            .get("cancellable")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let projected = super::rest_adapters::project_operation_started(
            &operation.id,
            node,
            &parsed,
            server.admin.clock.now(),
            cancellable,
        );
        // The published reference's operation resource, or the one the run already named.
        let mut resp = accepted(node, projected);
        if let Some(loc) = saved_location {
            resp.headers_mut().insert(header::LOCATION, loc);
        }
        return resp;
    }
    if let Some(rep) = operation
        .success
        .get(&200)
        .or_else(|| operation.success.values().next())
    {
        if rep.media == "application/x-ndjson" || rep.schema == "AuditStream" {
            let ndjson = super::rest_adapters::audit_ndjson(&parsed);
            return axum::response::IntoResponse::into_response((
                StatusCode::OK,
                [(axum::http::header::CONTENT_TYPE, "application/x-ndjson")],
                ndjson,
            ));
        }
        if let Err((code, msg)) = super::rest_adapters::check_projectable(&rep.schema, &parsed) {
            return answer(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({ "error": { "code": code, "message": msg } }),
            );
        }
        let projected =
            super::rest_adapters::project_success_body(&rep.schema, &operation.id, node, &parsed);
        return answer(StatusCode::OK, projected);
    }
    answer(StatusCode::OK, parsed)
}

tokio::task_local! { static REQUEST_ID: String; }

pub(super) fn current_request_id() -> String {
    REQUEST_ID
        .try_with(Clone::clone)
        .unwrap_or_else(|_| super::hop::fresh_nonce())
}

/// `future` for a task of its own, under this request's ID.
pub(super) fn with_request_id<F: Future>(future: F) -> impl Future<Output = F::Output> {
    let id = REQUEST_ID.try_with(Clone::clone).ok();
    async move {
        match id {
            Some(id) => REQUEST_ID.scope(id, future).await,
            None => future.await,
        }
    }
}

pub(super) fn tagged(mut line: Value) -> Value {
    let _ = REQUEST_ID.try_with(|id| line["requestId"] = json!(id));
    line
}

/// A handler's `fields` list kept through `respond`: at most 8 entries of a short id-like field name
/// and reason, nothing else.
fn error_fields(fields: &Value) -> Option<Value> {
    let short = |text: &Value| text.as_str().filter(|s| !s.is_empty() && s.len() <= 64 && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"._- ".contains(&c))).map(str::to_string);
    let list: Vec<Value> = fields
        .as_array()?
        .iter()
        .take(8)
        .filter_map(|item| Some(json!({ "field": short(&item["field"])?, "reason": short(&item["reason"])? })))
        .collect();
    (!list.is_empty()).then(|| Value::Array(list))
}

/// Give admitted v1 failures a stable machine code and the node's audit request ID while
/// preserving hidden 404 responses, structured refusal attributes (`refused`, `stepUp`, `clearDraft`)
/// and a handler's own `Retry-After`.
pub(super) async fn respond(future: impl Future<Output = Response>) -> Response {
    let id = super::hop::fresh_nonce();
    let response = REQUEST_ID.scope(id.clone(), future).await;
    let status = response.status();
    if status.is_success() || status.is_redirection() || status == StatusCode::NOT_FOUND {
        return response;
    }
    // A handler's own Retry-After (a busy model, a rate window) survives the rewrite.
    let retry_after = response.headers().get(axum::http::header::RETRY_AFTER).cloned();
    // A sign-in limit's wait survives the envelope, whatever the status.
    let wait = response.headers().get(axum::http::header::RETRY_AFTER).cloned();
    let bytes = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap_or_default();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let fallback = match status {
        StatusCode::BAD_REQUEST => "invalid_request",
        StatusCode::UNAUTHORIZED => "unauthorized",
        StatusCode::FORBIDDEN => "policy_refused",
        StatusCode::CONFLICT => "conflict",
        StatusCode::LOCKED => "idle_locked",
        StatusCode::PRECONDITION_REQUIRED => "step_up_required",
        StatusCode::TOO_MANY_REQUESTS => "rate_limited",
        StatusCode::PAYLOAD_TOO_LARGE => "payload_too_large",
        StatusCode::UNSUPPORTED_MEDIA_TYPE => "unsupported_media_type",
        StatusCode::BAD_GATEWAY => "target_unavailable",
        StatusCode::GATEWAY_TIMEOUT => "gateway_timeout",
        _ => "unavailable",
    };
    // Each candidate is checked on its own: a handler's `error` is often the sentence for the
    // person, and it must not hide the code in `refused`.
    let code = [&body["error"]["code"], &body["error"], &body["code"], &body["refused"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|s| !s.is_empty() && s.len() <= 64 && s.bytes().all(|c| c.is_ascii_lowercase() || c == b'_'))
        .unwrap_or(fallback)
        .to_owned();
    let message = body["error"]["message"]
        .as_str()
        .or_else(|| body["error_description"].as_str())
        .or_else(|| body["error"].as_str())
        .unwrap_or_else(|| status.canonical_reason().unwrap_or("Request failed"))
        .to_owned();
    let mut detail = json!({
        "code": code,
        "message": message,
        "requestId": id,
    });
    // The relay's refusal says which one it is, so a page can say it in the reader's language.
    if code == "accounts_unavailable" {
        if let Some(reason) = body["error"]["reason"].as_str().filter(|s| !s.is_empty() && s.len() <= 32 && s.bytes().all(|c| c.is_ascii_lowercase() || c == b'_')) {
            detail["reason"] = json!(reason);
        }
    }
    if let Some(fields) = error_fields(&body["error"]["fields"]) {
        // The fields at fault, as the handler named them (a field name and a short reason, no values).
        detail["fields"] = fields;
    } else if matches!(code.as_str(), "confirmation_required" | "invalid_confirmation") {
        detail["fields"] = json!([{
            "field": "confirm.target",
            "reason": if code == "confirmation_required" { "required" } else { "mismatch" }
        }]);
    }
    let retry_delay = body["retryAfter"].as_u64();
    let mut out = match body {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    out.insert("error".into(), detail);
    let mut reply = answer(status, Value::Object(out));
    if let Some(value) = retry_after.filter(|_| matches!(status, StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE)) {
        reply.headers_mut().insert(axum::http::header::RETRY_AFTER, value);
    } else if status == StatusCode::TOO_MANY_REQUESTS {
        let delay = retry_delay.unwrap_or(1);
        reply
            .headers_mut()
            .insert(axum::http::header::RETRY_AFTER, delay.into());
    }
    if let Some(value) = wait {
        reply.headers_mut().insert(axum::http::header::RETRY_AFTER, value);
    }
    reply
}

/// A started command: the Operation, and in `Location` the resource the published reference
/// says it names.
fn accepted(node: &str, operation: Value) -> Response {
    let location = operation["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .and_then(|id| HeaderValue::from_str(&format!("/api/admin/v1/nodes/{node}/operations/{id}")).ok());
    let mut response = answer(StatusCode::ACCEPTED, operation);
    if let Some(location) = location {
        response.headers_mut().insert(header::LOCATION, location);
    }
    response
}

#[cfg(test)]
mod accepted_tests {
    use super::*;

    #[test]
    fn a_started_command_names_its_operation_in_location() {
        let response = accepted("node-1", json!({ "id": "job-1", "state": "queued" }));
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert_eq!(response.headers()[header::LOCATION], "/api/admin/v1/nodes/node-1/operations/job-1");
        // Nothing to name: no header is better than one that leads nowhere.
        assert!(!accepted("node-1", json!({ "state": "queued" })).headers().contains_key(header::LOCATION));
    }
}

#[cfg(test)]
mod radix_plus_tests {
    use super::*;

    #[test]
    fn a_signed_port_in_a_query_is_refused() {
        let specs = serde_json::json!({"port": "port"});
        let ok: Uri = "/x?port=80".parse().unwrap();
        assert!(query_inputs(&ok, &specs).is_some());
        for bad in ["/x?port=%2B80", "/x?port=%D9%A1"] {
            let uri: Uri = bad.parse().unwrap();
            assert!(query_inputs(&uri, &specs).is_none(), "{bad}");
        }
    }
}

#[cfg(test)]
mod query_tests {
    use super::*;

    fn inputs(query: &str, specs: Value) -> Option<Map<String, Value>> {
        query_inputs(&format!("/x?{query}").parse::<Uri>().unwrap(), &specs)
    }

    #[test]
    fn query_values_are_typed_by_their_spec() {
        let specs = json!({ "on": "bool", "n": "int:1-9?", "p": "port", "s": "text" });
        let got = inputs("on=true&n=4&p=8080&s=hi", specs).unwrap();
        assert_eq!(got["on"], json!(true));
        assert_eq!(got["n"], json!(4));
        assert_eq!(got["p"], json!(8080));
        assert_eq!(got["s"], json!("hi"));
    }

    #[test]
    fn a_query_that_does_not_fit_its_spec_is_refused() {
        let specs = json!({ "on": "bool", "n": "port", "s": "text" });
        assert!(inputs("on=yes", specs.clone()).is_none());
        assert!(inputs("n=eighty", specs.clone()).is_none());
        assert!(inputs("unknown=1", specs.clone()).is_none());
        assert!(inputs("s=a&s=b", specs).is_none());
    }

    /// The primary forwards what this fills in, and a node from before the drafter switch refuses a start
    /// that names it: the switch travels only when it was asked for.
    #[test]
    fn an_ordinary_start_is_not_given_the_drafter_switch() {
        let catalogue = &crate::policy::Policy::embedded().admin_actions;
        let start = canonical_inputs(catalogue, "server.start", &json!({ "port": 8000 }));
        assert_eq!(start["noGate"], json!(false));
        assert_eq!(start.get("noDraft"), None);
        let asked = canonical_inputs(catalogue, "server.start", &json!({ "noDraft": true }));
        assert_eq!(asked["noDraft"], json!(true));
    }

    #[test]
    fn a_list_field_collects_repeats_in_order() {
        let got = inputs("id=a&id=b", json!({ "id": "list:text" })).unwrap();
        assert_eq!(got["id"], json!(["a", "b"]));
        assert!(inputs("", json!({ "id": "list:text" })).unwrap().is_empty());
    }

    #[test]
    fn error_fields_keep_eight_short_id_like_entries_and_drop_the_rest() {
        let ok = json!({ "field": "name", "reason": "too long" });
        assert_eq!(error_fields(&json!([ok.clone()])), Some(json!([ok.clone()])));
        let bad = json!({ "field": "a/b", "reason": "x" });
        assert_eq!(error_fields(&json!([bad, ok.clone()])), Some(json!([ok.clone()])));
        assert_eq!(error_fields(&json!([{ "field": "a", "reason": "" }])), None);
        assert_eq!(error_fields(&json!([{ "field": "a".repeat(65), "reason": "x" }])), None);
        assert_eq!(error_fields(&json!("nope")), None);
        assert_eq!(error_fields(&json!([])), None);
        let many = Value::Array(vec![ok; 12]);
        assert_eq!(error_fields(&many).unwrap().as_array().unwrap().len(), 8);
    }
}
