//! Translate an admitted REST resource to one fixed policy message.

use axum::body::Body;
use axum::extract::Query;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::registry::Operation;
use super::{AdminLists, Caller, Record, Server, answer, is_json};
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Confirmation {
    action: String,
    node_id: String,
    target: String,
}

pub(super) struct Submission {
    pub operation: &'static Operation,
    confirmation: Option<Confirmation>,
}

impl Submission {
    pub fn confirmed(&self, node: &str, inputs: &Value) -> bool {
        let Some(given) = &self.confirmation else {
            return false;
        };
        if self.operation.id == "fleet.run" {
            return false;
        }
        if given.action != self.operation.id || given.node_id != node {
            return false;
        }
        let target = match self.operation.target_field.as_deref() {
            None => node,
            Some(field) => match inputs.get(field) {
                Some(Value::String(value)) => value,
                // A changing fleet selection needs a server-held revision snapshot.
                Some(_) => return false,
                None => node,
            },
        };
        !target.is_empty() && target == given.target
    }

    pub fn confirmation_supplied(&self) -> bool {
        self.confirmation.is_some()
    }
}

/// An omitted catalogue boolean means false. Keep order within lists and JSON's sorted object
/// keys so proofs and retries recognize the same wire intent across client encodings.
pub(super) fn canonical_inputs(
    catalogue: &crate::policy::AdminCatalogue,
    action: &str,
    inputs: &Value,
) -> Value {
    let mut result = inputs.clone();
    if let Some(fields) = result.as_object_mut() {
        for (name, spec) in catalogue.actions()[action]["inputs"]
            .as_object()
            .expect("catalogue inputs")
        {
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

/// Keep the in-memory intent comparison private even for low-entropy secret inputs.
/// The receipt lane owns the separately persisted retry record.
pub(super) fn intent_digest(action: &str, inputs: &Value) -> String {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    static KEY: std::sync::LazyLock<[u8; 32]> = std::sync::LazyLock::new(rand::random);
    let mut mac = Hmac::<Sha256>::new_from_slice(&*KEY).expect("fixed key");
    mac.update(json!([action, inputs]).to_string().as_bytes());
    format!("{:x}", mac.finalize().into_bytes())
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
            Value::from(raw.parse::<i64>().ok()?)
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
    code: &str,
) -> Response {
    server.admin.write(
        caller,
        Record {
            node,
            action: op,
            inputs: json!({}),
            risk: "read",
            step_up: false,
            result: format!("refused: {code}"),
            job: None,
        },
    );
    answer(status, json!({"error": {"code": code}}))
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
    let refuse = |status, code| refusal(server, caller, &operation.id, node, status, code);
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
    if catalogue
        .vet_inputs(&operation.id, &inputs, &AdminLists::new())
        .is_err()
    {
        return invalid();
    }
    let Ok(nonce) = one_header(headers, "idempotency-key") else {
        return invalid();
    };
    let nonce = match nonce {
        Some(id) if crate::policy::admin_node_id(id) => id.to_owned(),
        None if is_read => {
            let hex = super::hop::fresh_nonce();
            format!(
                "{}-{}-{}-{}-{}",
                &hex[..8],
                &hex[8..12],
                &hex[12..16],
                &hex[16..20],
                &hex[20..]
            )
        }
        _ => return invalid(),
    };
    let mut message =
        json!({"action": operation.id, "node": node, "nonce": nonce, "inputs": inputs});
    match one_header(headers, "admin-step-up") {
        Ok(Some(proof)) => message["stepUp"] = json!(proof),
        Ok(None) => {}
        Err(()) => return invalid(),
    }
    match one_header(headers, "admin-review") {
        Ok(Some(ticket)) if caller.key.is_none() => {
            message["ask"] = json!(ticket);
            if let Some(phrase) = typed {
                if !phrase.is_string() {
                    return invalid();
                }
                message["confirm"] = phrase;
            }
        }
        Ok(None) if typed.is_none() => {}
        _ => return refuse(StatusCode::FORBIDDEN, "review_refused"),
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
        Some(&submission),
    )
    .await;
    let status = response.status();
    if !status.is_success() {
        return response;
    }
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
        } else if matches!(code, "busy" | "conflict") {
            StatusCode::CONFLICT
        } else {
            StatusCode::BAD_REQUEST
        };
        return answer(
            err_status,
            json!({ "error": { "code": code, "message": msg } }),
        );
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
        return accepted(node, projected);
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

pub(super) fn tagged(mut line: Value) -> Value {
    let _ = REQUEST_ID.try_with(|id| line["requestId"] = json!(id));
    line
}

/// Give admitted failures a stable machine code and the node's audit ID. Preserve the
/// indistinguishable hidden response for callers that did not pass admission.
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

pub(super) async fn respond(future: impl std::future::Future<Output = Response>) -> Response {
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
        .unwrap_or(fallback);
    let message = body["error"]["message"]
        .as_str()
        .or_else(|| body["error_description"].as_str())
        .or_else(|| body["error"].as_str())
        .unwrap_or_else(|| status.canonical_reason().unwrap_or("Request failed"));
    let mut detail = json!({"code":code,"message":message,"requestId":id});
    if matches!(code, "confirmation_required" | "invalid_confirmation") {
        detail["fields"] = json!([{"field":"confirm.target","reason":if code=="confirmation_required" {"required"}else{"mismatch"}}]);
    } else if let Some(fields) = error_fields(&body["error"]["fields"]) {
        // The fields at fault, as the handler named them (a field name and a short reason, no values).
        detail["fields"] = fields;
    }
    let mut envelope = json!({"error":detail});
    if let Some(desc) = body["error_description"].as_str() {
        envelope["error_description"] = json!(desc);
    }
    let mut reply = answer(status, envelope);
    if let Some(value) = retry_after.filter(|_| matches!(status, StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE)) {
        reply.headers_mut().insert(axum::http::header::RETRY_AFTER, value);
    } else if status == StatusCode::TOO_MANY_REQUESTS {
        let delay = body["retryAfter"].as_u64().unwrap_or(1);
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
