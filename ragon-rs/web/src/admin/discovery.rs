//! Scope-filtered REST discovery. Page cursors bind the caller, collection and current rows.
use super::registry::{Binding, OPERATIONS, Operation, Parameters};
use super::{Caller, KeyRecord, Picker, Record, Server, answer, rest};
use axum::extract::Query;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct Page {
    page_size: Option<String>,
    page_token: Option<String>,
}

pub(super) fn permitted(
    server: &Server,
    caller: &Caller,
    record: Option<&KeyRecord>,
    op: &Operation,
    node: &str,
    primary: Option<&str>,
) -> bool {
    if op.binding != Binding::Catalogue {
        return false;
    }
    if super::is_accounts_action(&op.id) && (caller.owner || primary != Some(node)) {
        return false;
    }
    if op.id.starts_with("chat.group.")
        && (primary != Some(node)
            || !(caller.owner || server.served_account().as_deref() == Some(&caller.user_id)))
    {
        return false;
    }
    let Some(record) = record else {
        return caller.key.is_none();
    };
    record.permits(&server.policy.admin_actions, op)
}

pub(super) fn paginate(uri: &Uri, actor: &str, path: &str, rows: Vec<Value>, now: u64) -> Option<Value> {
    page(uri, actor, path, rows, now)
}

fn page(uri: &Uri, actor: &str, path: &str, mut rows: Vec<Value>, now: u64) -> Option<Value> {
    let Query(page) = Query::<Page>::try_from_uri(uri).ok()?;
    rows.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    // External text: a sign (`+5`) is as malformed here as on the operations routes.
    let size = match page.page_size.as_deref() {
        None => None,
        Some(text) => Some(crate::ascii_uint::<usize>(text)?),
    };
    page_rows(size, page.page_token.as_ref(), actor, path, rows, now)
}

/// One page of `rows`, in the order given, with a cursor bound to the caller, the path and the rows.
pub(super) fn page_rows(
    page_size: Option<usize>,
    page_token: Option<&String>,
    actor: &str,
    path: &str,
    rows: Vec<Value>,
    now: u64,
) -> Option<Value> {
    let size = page_size.unwrap_or(50);
    if !(1..=200).contains(&size) {
        return None;
    }
    // The request id of an unreadable row's error is new on every request: it is no part of the rows' identity.
    let stable: Vec<Value> = rows
        .iter()
        .map(|row| {
            let mut row = row.clone();
            if let Some(error) = row.get_mut("error").and_then(Value::as_object_mut) {
                error.remove("requestId");
            }
            row
        })
        .collect();
    let snapshot = rest::intent_digest("page", &json!([actor, path, size, stable]));
    let sign = |offset, expiry| rest::intent_digest("cursor", &json!([snapshot, offset, expiry]));
    let start = if let Some(token) = page_token {
        let mut parts = token.split('.');
        let offset: usize = crate::ascii_uint(parts.next()?)?;
        let expiry: u64 = crate::ascii_uint(parts.next()?)?;
        let mac = parts.next()?;
        if parts.next().is_some()
            || expiry <= now
            || offset >= rows.len()
            || !crate::auth::same_secret(mac, &sign(offset, expiry))
        {
            return None;
        }
        offset
    } else {
        0
    };
    let end = (start + size).min(rows.len());
    let expires = now.saturating_add(600);
    let next = (end < rows.len()).then(|| format!("{end}.{expires}.{}", sign(end, expires)));
    Some(json!({"items": &rows[start..end], "nextPageToken":next}))
}

pub(super) async fn read(
    server: &Arc<Server>,
    caller: &Caller,
    headers: &HeaderMap,
    uri: &Uri,
    op: &Operation,
    params: &Parameters<'_>,
    key: Option<&KeyRecord>,
) -> Response {
    let parts = server.admin.parts();
    let primary = super::authoritative_primary(parts.fleet.as_ref());
    let node = params.node.unwrap_or("-");
    let refuse = |status, code| rest::refusal(server, caller, &op.id, node, status, code);
    let known = parts.fleet.nodes();
    if params.node.is_some() && !known.iter().any(|n| n.id == node) {
        return super::not_found();
    }
    let visible = |action: &Operation, node: &str| {
        permitted(server, caller, key, action, node, primary.as_deref())
    };
    let node_visible = |node: &str| OPERATIONS.iter().any(|action| visible(action, node));
    let result = match op.id.as_str() {
        "session" => {
            if uri.query().is_some() {
                return refuse(StatusCode::BAD_REQUEST, "invalid_request");
            }
            json!({"accounts":super::accounts_enabled(server),"local":caller.reach==super::Reach::Node,
                "signedIn":!caller.owner,"admin":true,"primary":primary.as_ref().filter(|id|node_visible(id))})
        }
        _ => {
            let rows = match op.id.as_str() {
                "nodes" => known.iter().filter(|n|node_visible(&n.id)).map(|n| json!({"id":n.id,"name":n.name,
                    "state":"unknown","role":if primary.as_deref()==Some(&n.id) {"primary"}else{"member"},"hasSource":null})).collect(),
                "capabilities" => {
                    if !node_visible(node) { return refuse(StatusCode::FORBIDDEN,"scope_refused"); }
                    let Some(inventory) = parts.runner.availability(node.to_owned()).await.filter(Value::is_object)
                        else { return refuse(StatusCode::SERVICE_UNAVAILABLE,"availability_unavailable"); };
                    OPERATIONS.iter().filter(|action| visible(action,node)).map(|action| {
                        let row = &inventory[&action.id];
                        let available = row["state"] == "ready";
                        json!({"id":action.id,"risk":server.policy.admin_actions.actions()[&action.id]["risk"],
                            "available":available,"reason":if available {None} else {Some(row["reason"].as_str().unwrap_or("Unavailable on this node."))},
                            "minScope":action.scope})
                    }).collect()
                }
                "choices" => {
                    let Some(list) = params.list else { return super::not_found() };
                    if key.is_some() {
                        // Require the grant for the source read as well as policy use of this list.
                        let source = if super::is_accounts_pick(list) {
                            match list { "node.user.invites" | "node.group.list" => list, _ => "node.user.list" }
                        } else if super::swe_bench_pick_field(list).is_some() { "swe-bench.status" } else { list };
                        if !OPERATIONS.iter().any(|action| action.id==source && visible(action,node)) {
                            return refuse(StatusCode::FORBIDDEN, "scope_refused");
                        }
                    }
                    let response = super::pick(server,caller,headers,Picker {node:node.into(),list:list.into()}).await;
                    if !response.status().is_success() { return response; }
                    let items = axum::body::to_bytes(response.into_body(),super::BODY_CAP).await.ok()
                        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
                    let Some(options) = items.as_ref().and_then(|v| v["items"].as_array()) else {
                        return refuse(StatusCode::BAD_GATEWAY,"invalid_result");
                    };
                    options.iter().filter_map(|v|v.as_str()).map(|id|json!({"id":id,"label":id})).collect()
                }
                _ => return super::not_found(),
            };
            let identity = crate::web_login::bearer(super::header_str(
                headers,
                axum::http::header::AUTHORIZATION,
            ))
            .unwrap_or("owner");
            let actor = crate::auth::sha256_hex(&json!([caller.user_id, identity]).to_string());
            let Some(result) = page(uri, &actor, uri.path(), rows, server.admin.clock.now()) else {
                return refuse(StatusCode::BAD_REQUEST, "invalid_page_token");
            };
            result
        }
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
    answer(StatusCode::OK, result)
}
