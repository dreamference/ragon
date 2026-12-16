//! Translate an admitted Admin v1 REST operation to one vetted catalogue execution.

use std::sync::Arc;
use std::sync::LazyLock;

use axum::body::Body;
use axum::extract::Query;
use axum::http::HeaderMap;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::Uri;
use axum::response::Response;
use serde::Deserialize;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

use super::AdminLists;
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

    pub fn confirmation_supplied(&self) -> bool {
        self.confirmation.is_some()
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

/// Keyed HMAC-SHA256 digest using a node-private per-process random 32-byte key so secret inputs
/// never sit unkeyed in in-memory replay entries.
pub(super) fn intent_digest(payload: &Value) -> String {
    static KEY: LazyLock<[u8; 32]> = LazyLock::new(rand::random);
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for (idx, byte) in KEY.iter().enumerate() {
        ipad[idx] ^= byte;
        opad[idx] ^= byte;
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(payload.to_string().as_bytes());
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let digest = outer.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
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
    code: &'static str,
) -> Response {
    let valid_node = server
        .admin
        .parts()
        .fleet
        .nodes()
        .into_iter()
        .find(|known| known.id == node)
        .map(|known| known.id);
    let audit_node = valid_node.as_deref().unwrap_or("-");
    server.admin.write(
        caller,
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
    let refuse = |status, code: &'static str| refusal(server, caller, &operation.id, node, status, code);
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
    super::run(
        server,
        caller,
        headers,
        message.to_string().as_bytes(),
        Some(&submission),
    )
    .await
}
