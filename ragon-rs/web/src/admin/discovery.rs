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

/// Whether the caller may use `op` at all. Looks up no node: what refuses on it must not depend on
/// which nodes are paired.
pub(super) fn granted(server: &Server, caller: &Caller, record: Option<&KeyRecord>, op: &Operation) -> bool {
    if op.binding != Binding::Catalogue || (super::is_accounts_action(&op.id) && caller.owner) {
        return false;
    }
    if op.id.starts_with("chat.group.")
        && !(caller.owner || server.served_account().as_deref() == Some(&caller.user_id))
    {
        return false;
    }
    let Some(record) = record else {
        return caller.key.is_none();
    };
    record.permits(&server.policy.admin_actions, op)
}

/// `granted`, on this node: the accounts and the group chats are the primary's.
pub(super) fn permitted(
    server: &Server,
    caller: &Caller,
    record: Option<&KeyRecord>,
    op: &Operation,
    node: &str,
    primary: Option<&str>,
) -> bool {
    let primary_only = super::is_accounts_action(&op.id) || op.id.starts_with("chat.group.");
    (!primary_only || primary == Some(node)) && granted(server, caller, record, op)
}

/// A list uses the grant of the action that supplies its rows.
pub(super) fn picker_permitted(list: &str, visible: impl Fn(&Operation) -> bool) -> bool {
    let source = if super::is_accounts_pick(list) {
        match list { "node.user.invites" | "node.group.list" => list, _ => "node.user.list" }
    } else if super::swe_bench_pick_field(list).is_some() { "swe-bench.status" } else { list };
    OPERATIONS.iter().any(|op| op.id == source && visible(op))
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

/// Where one page of a list that another service holds and pages itself begins.
pub(super) struct Cursor {
    pub size: usize,
    /// How many rows came before this page when the last one was read.
    pub offset: usize,
    /// The mark of the last row of that page (`None`: this is the first page).
    last: Option<String>,
    expires: u64,
    bound: Value,
}

impl Cursor {
    /// The page a request asks for; `None` for a query or a token that is not this list's.
    pub fn of(uri: &Uri, actor: &str, now: u64) -> Option<Cursor> {
        let Query(page) = Query::<Page>::try_from_uri(uri).ok()?;
        let size = match page.page_size.as_deref() {
            None => 50,
            Some(text) => crate::ascii_uint::<usize>(text).filter(|size| (1..=200).contains(size))?,
        };
        let mut cursor = Cursor { size, offset: 0, last: None, expires: now.saturating_add(600), bound: json!([actor, uri.path(), size]) };
        if let Some(token) = page.page_token {
            let parts: Vec<&str> = token.split('.').collect();
            let [offset, last, expiry, mac] = parts[..] else { return None };
            let expiry: u64 = crate::ascii_uint(expiry)?;
            cursor.offset = crate::ascii_uint(offset)?;
            if expiry <= now || !crate::auth::same_secret(mac, &cursor.sign(cursor.offset, last, expiry)) {
                return None;
            }
            cursor.last = Some(last.to_string());
        }
        Some(cursor)
    }

    /// Whether this is the page after another one.
    pub fn continues(&self) -> bool {
        self.last.is_some()
    }

    /// Whether the row with this id ended the page before this one.
    pub fn follows(&self, id: &str) -> bool {
        self.last.as_deref() == Some(Self::mark(id).as_str())
    }

    /// The token of the page after the row `id`, which is the `offset`th.
    pub fn next(&self, offset: usize, id: &str) -> String {
        let last = Self::mark(id);
        format!("{offset}.{last}.{}.{}", self.expires, self.sign(offset, &last, self.expires))
    }

    fn mark(id: &str) -> String {
        rest::intent_digest("row", &json!(id))
    }

    fn sign(&self, offset: usize, last: &str, expiry: u64) -> String {
        rest::intent_digest("cursor", &json!([self.bound, offset, last, expiry]))
    }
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
    let node = params.node.unwrap_or("-");
    let refuse = |status, code| rest::refusal(server, caller, &op.id, node, status, code);
    // Whether what this read shows is allowed, by `may`.
    let shown = |may: &dyn Fn(&Operation) -> bool| match (op.id.as_str(), params.list) {
        ("capabilities", _) => OPERATIONS.iter().any(may),
        ("choices", Some(list)) => key.is_none() || picker_permitted(list, may),
        _ => true,
    };
    let scope_refused = || rest::refusal(server, caller, &op.id, "-", StatusCode::FORBIDDEN, "scope_refused");
    // The grant first, then the node: a refusal is the same for a paired node and an unknown one.
    if !shown(&|action| granted(server, caller, key, action)) {
        return scope_refused();
    }
    let primary = super::authoritative_primary(parts.fleet.as_ref());
    let visible = |action: &Operation, node: &str| {
        permitted(server, caller, key, action, node, primary.as_deref())
    };
    if !shown(&|action| visible(action, node)) {
        return scope_refused();
    }
    let known = parts.fleet.nodes();
    if params.node.is_some() && !known.iter().any(|n| n.id == node) {
        return super::not_found();
    }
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

#[cfg(test)]
mod page_tests {
    use super::*;

    fn rows(n: usize) -> Vec<Value> {
        (0..n).map(|i| json!({"id": format!("r{i}")})).collect()
    }

    fn next_token(page: &Value) -> String {
        page["nextPageToken"].as_str().expect("a next page").to_owned()
    }

    #[test]
    fn page_size_outside_one_to_two_hundred_is_refused() {
        assert!(page_rows(Some(0), None, "a", "/p", rows(3), 10).is_none());
        assert!(page_rows(Some(201), None, "a", "/p", rows(3), 10).is_none());
        assert!(page_rows(Some(1), None, "a", "/p", rows(3), 10).is_some());
        assert!(page_rows(Some(200), None, "a", "/p", rows(3), 10).is_some());
    }

    #[test]
    fn pages_walk_every_row_once_and_the_last_page_has_no_token() {
        let all = rows(5);
        let first = page_rows(Some(2), None, "a", "/p", all.clone(), 10).unwrap();
        assert_eq!(first["items"], json!(all[0..2]));
        let t1 = next_token(&first);
        let second = page_rows(Some(2), Some(&t1), "a", "/p", all.clone(), 11).unwrap();
        assert_eq!(second["items"], json!(all[2..4]));
        let t2 = next_token(&second);
        let last = page_rows(Some(2), Some(&t2), "a", "/p", all.clone(), 12).unwrap();
        assert_eq!(last["items"], json!(all[4..5]));
        assert!(last["nextPageToken"].is_null());
    }

    #[test]
    fn token_expires_ten_minutes_after_it_was_issued() {
        let all = rows(3);
        let first = page_rows(Some(1), None, "a", "/p", all.clone(), 100).unwrap();
        let token = next_token(&first);
        assert!(token.split('.').nth(1) == Some("700"));
        assert!(page_rows(Some(1), Some(&token), "a", "/p", all.clone(), 699).is_some());
        assert!(page_rows(Some(1), Some(&token), "a", "/p", all, 700).is_none());
    }

    #[test]
    fn token_is_bound_to_caller_path_size_and_rows() {
        let all = rows(4);
        let token = next_token(&page_rows(Some(2), None, "a", "/p", all.clone(), 10).unwrap());
        let ok = |actor, path, size, r: Vec<Value>| {
            page_rows(Some(size), Some(&token), actor, path, r, 11).is_some()
        };
        assert!(ok("a", "/p", 2, all.clone()));
        assert!(!ok("b", "/p", 2, all.clone()));
        assert!(!ok("a", "/q", 2, all.clone()));
        assert!(!ok("a", "/p", 1, all.clone()));
        let mut changed = all;
        changed[3] = json!({"id": "other"});
        assert!(!ok("a", "/p", 2, changed));
    }

    #[test]
    fn malformed_or_forged_tokens_are_refused() {
        let all = rows(4);
        let token = next_token(&page_rows(Some(2), None, "a", "/p", all.clone(), 10).unwrap());
        let mut parts = token.split('.');
        let (off, exp, mac) = (parts.next().unwrap(), parts.next().unwrap(), parts.next().unwrap());
        for bad in [
            String::new(),
            "x.y.z".to_owned(),
            format!("{off}.{exp}"),
            format!("{off}.{exp}.{mac}.extra"),
            format!("3.{exp}.{mac}"),
            format!("{off}.{}.{mac}", exp.parse::<u64>().unwrap() + 1),
            format!("{off}.{exp}.{}", "0".repeat(mac.len())),
            // an offset at or past the end is never valid, even when the cursor was signed for it
            format!("4.{exp}.{mac}"),
        ] {
            assert!(
                page_rows(Some(2), Some(&bad), "a", "/p", all.clone(), 11).is_none(),
                "{bad}"
            );
        }
    }

    #[test]
    fn default_page_size_is_fifty_and_empty_rows_give_an_empty_page() {
        let page = page_rows(None, None, "a", "/p", rows(60), 1).unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 50);
        assert!(page["nextPageToken"].is_string());
        let empty = page_rows(None, None, "a", "/p", Vec::new(), 1).unwrap();
        assert_eq!(empty["items"], json!([]));
        assert!(empty["nextPageToken"].is_null());
    }

    #[test]
    fn paginate_sorts_by_id_and_rejects_unknown_or_bad_query() {
        let shuffled = vec![json!({"id": "b"}), json!({"id": "a"}), json!({"id": "c"})];
        let uri: Uri = "/x?pageSize=2".parse().unwrap();
        let page = paginate(&uri, "a", "/x", shuffled.clone(), 1).unwrap();
        assert_eq!(page["items"], json!([{"id": "a"}, {"id": "b"}]));
        for q in ["/x?bogus=1", "/x?pageSize=abc", "/x?pageSize=0"] {
            let uri: Uri = q.parse().unwrap();
            assert!(paginate(&uri, "a", "/x", shuffled.clone(), 1).is_none(), "{q}");
        }
    }
}
