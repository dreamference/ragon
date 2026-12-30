//! The `operations` resources of the Admin REST API beside `getOperation`: a node's list of durable
//! receipts, their log, their cancel and their artifact, read from the same [`super::jobs::JobBoard`] the Jobs page uses.
//!
//! A signed-in administrator sees every job of the node. A scoped key sees only jobs its own account
//! started for an action the key is granted; any other job is answered like one that does not exist.
//! Cancelling needs the operate scope, and a key made before scopes reaches none of these routes.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Query;
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::http::Uri;
use axum::response::Response;
use serde_json::Value;
use serde_json::json;

use super::Caller;
use super::Record;
use super::ask_actions;
use super::lock;
use super::KeyRecord;
use super::answer;
use super::discovery;
use super::jobs;
use super::registry::Binding;
use super::registry::OPERATIONS;
use super::registry::Scope;
use super::rest;
use super::text;
use crate::server::Server;

/// Log lines in one page, unless the caller asks for fewer.
const LOG_PAGE: usize = 50;
/// The largest line offset the description allows.
const LOG_OFFSET_MAX: usize = i32::MAX as usize;

pub(super) fn handles(operation: &str) -> bool {
    matches!(operation, "operations" | "cancelOperation" | "operationLog" | "operationArtifact")
}

/// Whether this caller may know of the job: its node, and for a key its starter and action.
/// `getOperation` asks this too.
pub(super) fn sees(server: &Server, caller: &Caller, key: Option<&KeyRecord>, node: &str, job: &Value) -> bool {
    if job["node"] != node {
        return false;
    }
    let Some(key) = key else {
        return caller.key.is_none();
    };
    job["admin"]["id"] == caller.user_id.as_str()
        && OPERATIONS.iter().any(|op| {
            op.binding == Binding::Catalogue
                && job["action"] == op.id.as_str()
                && key.permits(&server.policy.admin_actions, op)
        })
}

struct Request<'a> {
    server: &'a Arc<Server>,
    caller: &'a Caller,
    key: Option<&'a KeyRecord>,
    operation: &'a str,
    node: &'a str,
}

impl Request<'_> {
    fn refuse(&self, status: StatusCode, code: &'static str) -> Response {
        rest::refusal(self.server, self.caller, self.operation, self.node, status, code)
    }

    fn missing(&self) -> Response {
        // The same words as a path that is not there: a hidden job and an absent one look alike.
        super::not_found()
    }

    /// The job `id` as this caller may see it, or the answer that stands for it.
    async fn job(&self, id: &str) -> Result<Value, Response> {
        match self.server.admin.jobs.read_one_for_rest(self.server, id, self.caller).await {
            Ok(record) if sees(self.server, self.caller, self.key, self.node, &record) => {
                jobs::release_ended(self.server, std::slice::from_ref(&record));
                Ok(record)
            }
            Ok(_) | Err(jobs::JobError::Missing) => Err(self.missing()),
            Err(jobs::JobError::Unavailable) => {
                Err(self.refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable"))
            }
            Err(_) => Err(self.refuse(StatusCode::BAD_GATEWAY, "target_unavailable")),
        }
    }
}

/// A job as `getOperation` shows it. A job that projection cannot state (a member that could not be
/// read) stays in the list as running, with the reason, so that one row does not fail the rest.
fn project(job: &Value, node: &str, now: u64) -> Value {
    let id = job["id"].as_str().unwrap_or_default();
    let action = job["action"].as_str().unwrap_or_default();
    let mut shown = super::project_v1_operation(id, node, action, now, Some(job)).unwrap_or_else(|_| {
        json!({
            "id": id,
            "node": node,
            "action": action,
            "state": "running",
            "cancellable": !jobs::NO_CANCEL.contains(&action),
            "submittedAt": job["started"].as_str().unwrap_or_default(),
            "startedAt": job["started"],
            "endedAt": Value::Null,
            "result": Value::Null,
            "error": {"code": "target_unavailable", "message": "The node running this operation could not be read.", "requestId": rest::current_request_id()},
            "children": [],
        })
    });
    if job["cancellable"] == false {
        shown["cancellable"] = json!(false);
    }
    shown
}

/// Whether the board still counts the job as running or waiting.
fn open(job: &Value) -> bool {
    matches!(job["state"].as_str(), Some("queued" | "running" | "unknown"))
}

/// The query's pairs when every name is one of `allowed` and none repeats.
fn query(uri: &Uri, allowed: &[&str]) -> Option<std::collections::HashMap<String, String>> {
    let pairs = if uri.query().is_some() {
        Query::<Vec<(String, String)>>::try_from_uri(uri).ok()?.0
    } else {
        Vec::new()
    };
    let mut found = std::collections::HashMap::new();
    for (name, value) in pairs {
        if !allowed.contains(&name.as_str()) || found.insert(name, value).is_some() {
            return None;
        }
    }
    Some(found)
}

fn page_size(given: Option<&String>, default: usize) -> Option<usize> {
    let size = given.map_or(Some(default), |text| crate::ascii_uint::<usize>(text))?;
    (1..=200).contains(&size).then_some(size)
}

async fn list(request: &Request<'_>, uri: &Uri) -> Response {
    let invalid = || request.refuse(StatusCode::BAD_REQUEST, "invalid_request");
    let Some(given) = query(uri, &["state", "action", "pageSize", "pageToken"]) else { return invalid() };
    let wanted = given.get("state").map(String::as_str);
    if wanted.is_some_and(|w| !["queued", "running", "cancelling", "cancelled", "succeeded", "failed"].contains(&w)) {
        return invalid();
    }
    let Some(size) = page_size(given.get("pageSize"), 50) else { return invalid() };
    let entries = match request.server.admin.jobs.board().list(Some(request.node)).await {
        Ok(entries) => entries,
        Err(jobs::JobError::Unavailable) => {
            return request.refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable");
        }
        Err(_) => return request.refuse(StatusCode::BAD_GATEWAY, "target_unavailable"),
    };
    jobs::release_ended(request.server, &entries);
    let now = request.server.admin.clock.now();
    let action = given.get("action").map(String::as_str);
    let mut rows: Vec<Value> = entries
        .iter()
        .filter(|job| sees(request.server, request.caller, request.key, request.node, job) && action.is_none_or(|a| job["action"] == a))
        .map(|job| project(job, request.node, now))
        .filter(|row| wanted.is_none_or(|w| row["state"] == w))
        .collect();
    // Newest first, the ID breaking ties.
    rows.sort_by(|a, b| {
        (b["submittedAt"].as_str(), b["id"].as_str()).cmp(&(a["submittedAt"].as_str(), a["id"].as_str()))
    });
    // The cursor is bound to the caller, the key, the node, the filters and these rows.
    let scope = json!([request.caller.user_id, request.caller.key_hash, request.node, wanted, action]).to_string();
    match discovery::page_rows(Some(size), given.get("pageToken"), &scope, "operations", rows, now) {
        Some(page) => answer(StatusCode::OK, page),
        None => request.refuse(StatusCode::BAD_REQUEST, "invalid_page_token"),
    }
}

/// `after` is the last sequence the caller holds; a page token is the same number, as text.
async fn log(request: &Request<'_>, uri: &Uri, id: &str) -> Response {
    let invalid = || request.refuse(StatusCode::BAD_REQUEST, "invalid_request");
    let Some(given) = query(uri, &["after", "pageSize", "pageToken"]) else { return invalid() };
    let Some(size) = page_size(given.get("pageSize"), LOG_PAGE) else { return invalid() };
    let offset = |text: &String| crate::ascii_uint::<usize>(text).filter(|line| *line <= LOG_OFFSET_MAX);
    let after = match given.get("after").map(offset) {
        None => 0,
        Some(Some(after)) => after,
        Some(None) => return invalid(),
    };
    let from = match given.get("pageToken").map(offset) {
        None => after,
        Some(Some(from)) if from >= after => from,
        _ => return request.refuse(StatusCode::BAD_REQUEST, "invalid_page_token"),
    };
    let job = match request.job(id).await {
        Ok(job) => job,
        Err(response) => return response,
    };
    // Read whole and skip here: a board asked past the end of a log starts it over, which the live
    // view wants after a log was cut and a page must not do.
    let chunk = match request.server.admin.jobs.board().log(request.node, id, 0).await {
        Ok(chunk) => chunk,
        Err(jobs::JobError::Missing) => return request.missing(),
        Err(_) => return request.refuse(StatusCode::BAD_GATEWAY, "target_unavailable"),
    };
    // The log store keeps no time per line: every line carries the operation's start.
    let time = job["started"].as_str().unwrap_or_default();
    let more = chunk.lines.len().saturating_sub(from) > size;
    let items: Vec<Value> = chunk
        .lines
        .iter()
        .skip(from)
        .take(size)
        .enumerate()
        .map(|(index, line)| json!({"sequence": from + index + 1, "time": time, "text": line}))
        .collect();
    let next = more.then(|| (from + size).to_string());
    answer(StatusCode::OK, json!({"items": items, "nextPageToken": next}))
}

async fn cancel(request: &Request<'_>, headers: &HeaderMap, id: &str, body: Body) -> Response {
    let invalid = || request.refuse(StatusCode::BAD_REQUEST, "invalid_request");
    let Ok(Some(nonce)) = rest::one_header(headers, "idempotency-key") else { return invalid() };
    if !crate::policy::admin_node_id(nonce) {
        return invalid();
    }
    if !super::is_json(headers) {
        return request.refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type");
    }
    let Ok(bytes) = axum::body::to_bytes(body, super::BODY_CAP).await else {
        return request.refuse(StatusCode::PAYLOAD_TOO_LARGE, "invalid_body");
    };
    if !super::wire_json::object(&bytes).is_ok_and(|fields| fields.is_empty()) {
        return invalid();
    }
    let job = match request.job(id).await {
        Ok(job) => job,
        Err(response) => return response,
    };
    // Seeing a job is not stopping it: a read key never changes a node.
    if request.key.is_some_and(|key| key.scope == Some(Scope::Read)) {
        return request.refuse(StatusCode::FORBIDDEN, "scope_refused");
    }
    // The request ID is claimed where the commands claim theirs, ended job or not.
    let admin = &request.server.admin;
    let actor = super::v1_actor(request.caller, &ask_actions::session_of(headers), request.node);
    let request_key = super::v1_request_key(&actor, nonce);
    let intent = format!("cancel:{id}");
    let state_dir = request.server.config.state_dir.as_path();
    let now = admin.clock.now();
    let claimed = admin.state().claim(&actor, nonce, request.node, &intent, false, now);
    match claimed {
        lock::Claim::Fresh => {}
        lock::Claim::Answered(first) => return answer(StatusCode::ACCEPTED, first),
        lock::Claim::Conflict | lock::Claim::Running => {
            return request.refuse(StatusCode::CONFLICT, "conflict");
        }
    }
    // A caller that gives up mid-stop gives the claim back, so the same request ID is not "running" for ever.
    let _unanswered = super::UnansweredNonce { server: Arc::clone(request.server), actor: actor.clone(), nonce: nonce.to_owned() };
    // The durable binding outlives a restart: an ID a command holds cannot cancel, and the reverse.
    match admin.bind_v1_intent(state_dir, &request_key, &intent, None, now) {
        Ok(super::V1Bind::Created | super::V1Bind::Existing(_)) => {}
        Ok(super::V1Bind::Conflict) => {
            admin.state().forget(&actor, nonce);
            return request.refuse(StatusCode::CONFLICT, "conflict");
        }
        Err(()) => {
            admin.state().forget(&actor, nonce);
            return request.refuse(StatusCode::SERVICE_UNAVAILABLE, "intent_store_unavailable");
        }
    }
    let keep = |shown: Value| {
        admin.state().answer(&actor, nonce, shown.clone());
        answer(StatusCode::ACCEPTED, shown)
    };
    let forget = |response: Response| {
        admin.state().forget(&actor, nonce);
        response
    };
    // An ended job answers with its record, and nothing is asked to stop. The ID is still held to
    // the node's receipts: one that started a job cannot also cancel.
    if !open(&job) {
        if let Err(error) = admin.jobs.board().allow_cancel(&request_key).await {
            return forget(match error {
                jobs::JobError::Refused(_) => request.refuse(StatusCode::CONFLICT, "conflict"),
                _ => request.refuse(StatusCode::BAD_GATEWAY, "target_unavailable"),
            });
        }
        admin.write(request.caller, Record { node: request.node, action: "admin/cancel", inputs: json!({}), risk: "change", step_up: false, result: "ended".to_string(), job: Some(id) });
        return keep(project(&job, request.node, now));
    }
    if !jobs::may_cancel(&job) {
        return forget(request.refuse(StatusCode::CONFLICT, "not_cancellable"));
    }
    if let Err(error) = jobs::stop(request.server, request.caller, request.node, id, &request_key).await {
        return forget(match error {
            jobs::JobError::Missing => request.missing(),
            jobs::JobError::Refused(_) => request.refuse(StatusCode::CONFLICT, "conflict"),
            _ => request.refuse(StatusCode::BAD_GATEWAY, "target_unavailable"),
        });
    }
    match request.job(id).await {
        Ok(job) => {
            let mut shown = project(&job, request.node, now);
            // Accepted, and the unit has not stopped yet.
            if matches!(shown["state"].as_str(), Some("queued" | "running")) {
                shown["state"] = json!("cancelling");
                shown["cancellable"] = json!(false);
            }
            keep(shown)
        }
        Err(response) => forget(response),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn serve(
    server: &Arc<Server>,
    caller: &Caller,
    key: Option<&KeyRecord>,
    headers: &HeaderMap,
    uri: &Uri,
    operation: &str,
    node: &str,
    id: Option<&str>,
    body: Body,
) -> Response {
    let request = Request { server, caller, key, operation, node };
    // A key made before scopes reached only `run`: these routes do not widen it.
    if key.is_some_and(|key| key.scope.is_none()) {
        return request.missing();
    }
    // A key without a record was refused at the door; a node outside the fleet has no jobs.
    let known = server.admin.parts().fleet.nodes().iter().any(|known| known.id == node);
    if !known {
        return request.missing();
    }
    if operation == "operations" {
        return list(&request, uri).await;
    }
    let Some(id) = id.filter(|id| jobs::is_job_id(id)) else { return request.missing() };
    if operation != "operationLog" && uri.query().is_some() {
        return request.refuse(StatusCode::BAD_REQUEST, "invalid_request");
    }
    match operation {
        "operationLog" => log(&request, uri, id).await,
        "cancelOperation" => cancel(&request, headers, id, body).await,
        _ => match request.job(id).await {
            Ok(job) if job["action"] == "diag.bundle" => {
                let download = jobs::download(server, caller, id, Some(node)).await;
                if download.status() == StatusCode::NOT_FOUND { request.missing() } else { download }
            }
            Ok(_) => request.missing(),
            Err(response) => response,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_page_of_operations_holds_when_a_row_is_an_unreadable_job() {
        let jobs = [
            json!({"id": "a1", "action": "labs.set", "started": "2026-01-01T00:00:02Z", "state": "running"}),
            json!({"id": "b2", "action": "labs.set", "started": "2026-01-01T00:00:01Z", "unknown": true}),
        ];
        let rows = || jobs.iter().map(|job| project(job, "n1", 100)).collect::<Vec<_>>();
        let scope = "scope".to_string();
        let first = discovery::page_rows(Some(1), None, &scope, "operations", rows(), 100).unwrap();
        let token = first["nextPageToken"].as_str().unwrap().to_string();
        // The next request projects the same jobs again.
        let second = discovery::page_rows(Some(1), Some(&token), &scope, "operations", rows(), 101);
        assert!(second.is_some(), "the cursor of page one must open page two");
    }
}

#[cfg(test)]
mod helper_tests {
    use super::*;

    #[test]
    fn page_size_defaults_and_stays_between_1_and_200() {
        assert_eq!(page_size(None, 50), Some(50));
        assert_eq!(page_size(Some(&"1".to_string()), 50), Some(1));
        assert_eq!(page_size(Some(&"200".to_string()), 50), Some(200));
        assert_eq!(page_size(Some(&"0".to_string()), 50), None);
        assert_eq!(page_size(Some(&"201".to_string()), 50), None);
        assert_eq!(page_size(Some(&"-3".to_string()), 50), None);
        assert_eq!(page_size(Some(&"ten".to_string()), 50), None);
    }

    #[test]
    fn query_takes_only_allowed_names_once_each() {
        let uri = |q: &str| format!("/ops{q}").parse::<Uri>().unwrap();
        assert!(query(&uri(""), &["state"]).unwrap().is_empty());
        assert_eq!(query(&uri("?state=running"), &["state"]).unwrap()["state"], "running");
        assert!(query(&uri("?other=1"), &["state"]).is_none());
        assert!(query(&uri("?state=a&state=b"), &["state"]).is_none());
    }

    #[test]
    fn only_queued_running_and_unknown_jobs_are_open() {
        for state in ["queued", "running", "unknown"] {
            assert!(open(&json!({ "state": state })), "{state}");
        }
        for state in ["succeeded", "failed", "cancelled", "cancelling"] {
            assert!(!open(&json!({ "state": state })), "{state}");
        }
        assert!(!open(&json!({})));
    }
}
