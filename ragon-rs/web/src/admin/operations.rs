//! The five `operations` resources of the Admin REST API: a node's durable receipts, their log,
//! their cancel and their artifact, read from the same [`super::jobs::JobBoard`] the Jobs page uses.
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
use axum::http::header;
use axum::response::Response;
use serde_json::Value;
use serde_json::json;

use super::Caller;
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
const LOG_PAGE: usize = 200;

pub(super) fn handles(operation: &str) -> bool {
    matches!(operation, "operations" | "getOperation" | "cancelOperation" | "operationLog" | "operationArtifact")
}

struct Request<'a> {
    server: &'a Arc<Server>,
    caller: &'a Caller,
    key: Option<&'a KeyRecord>,
    operation: &'a str,
    node: &'a str,
}

impl Request<'_> {
    fn refuse(&self, status: StatusCode, code: &str) -> Response {
        rest::refusal(self.server, self.caller, self.operation, self.node, status, code)
    }

    fn missing(&self) -> Response {
        self.refuse(StatusCode::NOT_FOUND, "not_found")
    }

    /// Whether this caller may know of the job: its node, and for a key its starter and action.
    fn sees(&self, job: &Value) -> bool {
        if job["node"] != self.node {
            return false;
        }
        let Some(key) = self.key else {
            return self.caller.key.is_none();
        };
        job["admin"]["id"] == self.caller.user_id.as_str()
            && OPERATIONS.iter().any(|op| {
                op.binding == Binding::Catalogue
                    && job["action"] == op.id.as_str()
                    && key.permits(&self.server.policy.admin_actions, op)
            })
    }

    /// The job `id` as this caller may see it, or the answer that stands for it.
    async fn job(&self, id: &str) -> Result<Value, Response> {
        match self.server.admin.jobs.read_one(self.server, id, self.caller).await {
            Ok(record) if self.sees(&record) => {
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

/// The API's name for a job's state; a job that ended any other way failed.
fn state(job: &Value) -> &'static str {
    match job["state"].as_str() {
        Some("queued") => "queued",
        // `unknown` is a member that could not be read: still open, and said so in `error`.
        Some("running" | "unknown") => "running",
        Some("done") => "succeeded",
        Some("cancelled") => "cancelled",
        _ => "failed",
    }
}

fn instant(value: &Value) -> Value {
    value.as_str().filter(|text| !text.is_empty()).map_or(Value::Null, |text| json!(text))
}

fn project(job: &Value) -> Value {
    let state = state(job);
    let id = job["id"].as_str().unwrap_or_default();
    let action = job["action"].as_str().unwrap_or_default();
    let open = matches!(state, "queued" | "running");
    let summary = job["result"]["summary"].as_str().unwrap_or_default();
    let changes = OPERATIONS.iter().any(|op| op.id == action && op.method != "GET");
    let result = if state == "succeeded" && job["result"].is_object() {
        json!({"summary": summary, "changed": changes})
    } else {
        Value::Null
    };
    let error = if job["state"] == "unknown" {
        json!({"code": "target_unavailable", "message": "The node running this operation could not be read.", "requestId": id})
    } else if state == "failed" {
        let code = if job["state"] == "interrupted" { "interrupted" } else { "failed" };
        let message = if summary.is_empty() { "The operation did not finish." } else { summary };
        json!({"code": code, "message": message, "requestId": id})
    } else {
        Value::Null
    };
    json!({
        "id": id,
        "node": job["node"],
        "action": action,
        "state": state,
        "cancellable": open && job["cancellable"] != false && !jobs::NO_CANCEL.contains(&action),
        "submittedAt": job["started"].as_str().unwrap_or_default(),
        "startedAt": if state == "queued" { Value::Null } else { instant(&job["started"]) },
        "endedAt": instant(&job["ended"]),
        "result": result,
        "error": error,
        "children": [],
    })
}

/// What an accepted v1 command answers, first or retried: 202, where to follow it, and the job's
/// record. A record that cannot be read yet is an operation still queued.
pub(super) async fn accepted(server: &Arc<Server>, caller: &Caller, node: &str, action: &str, job: &str) -> Response {
    let record = match server.admin.jobs.read_one(server, job, caller).await {
        Ok(record) if record["node"] == node && record["action"] == action => record,
        _ => {
            let now = super::audit::stamp(server.admin.clock.now());
            json!({"id": job, "node": node, "action": action, "state": "queued", "started": now})
        }
    };
    let mut reply = answer(StatusCode::ACCEPTED, project(&record));
    let location = format!("{}/nodes/{node}/operations/{job}", super::registry::PREFIX);
    if let Ok(location) = location.parse() {
        reply.headers_mut().insert(header::LOCATION, location);
    }
    reply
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
    let size = given.map_or(Some(default), |text| text.parse().ok())?;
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
    let action = given.get("action").map(String::as_str);
    let mut rows: Vec<Value> = entries
        .iter()
        .filter(|job| request.sees(job) && action.is_none_or(|a| job["action"] == a))
        .map(project)
        .filter(|row| wanted.is_none_or(|w| row["state"] == w))
        .collect();
    // Newest first, the ID breaking ties.
    rows.sort_by(|a, b| {
        (b["submittedAt"].as_str(), b["id"].as_str()).cmp(&(a["submittedAt"].as_str(), a["id"].as_str()))
    });
    // The cursor is bound to the caller, the key, the node, the filters and these rows.
    let scope = json!([request.caller.user_id, request.caller.key_hash, request.node, wanted, action]).to_string();
    let now = request.server.admin.clock.now();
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
    let after = match given.get("after").map(|text| text.parse::<usize>()) {
        None => 0,
        Some(Ok(after)) => after,
        Some(Err(_)) => return invalid(),
    };
    let from = match given.get("pageToken").map(|text| text.parse::<usize>()) {
        None => after,
        Some(Ok(from)) if from >= after => from,
        _ => return request.refuse(StatusCode::BAD_REQUEST, "invalid_page_token"),
    };
    let job = match request.job(id).await {
        Ok(job) => job,
        Err(response) => return response,
    };
    let chunk = match request.server.admin.jobs.board().log(request.node, id, from).await {
        Ok(chunk) => chunk,
        Err(jobs::JobError::Missing) => return request.missing(),
        Err(_) => return request.refuse(StatusCode::BAD_GATEWAY, "target_unavailable"),
    };
    // The log store keeps no time per line: every line carries the operation's start.
    let time = job["started"].as_str().unwrap_or_default();
    let more = chunk.lines.len() > size;
    let items: Vec<Value> = chunk
        .lines
        .iter()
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
    // An ended job answers with its record, and nothing is asked to stop.
    if !matches!(state(&job), "queued" | "running") {
        return answer(StatusCode::ACCEPTED, project(&job));
    }
    let message = json!({"job": id, "nonce": nonce}).to_string();
    let done = jobs::cancel(request.server, request.caller, message.as_bytes()).await;
    if !done.status().is_success() {
        return done;
    }
    match request.job(id).await {
        Ok(job) => {
            let mut shown = project(&job);
            // Accepted, and the unit has not stopped yet.
            if matches!(shown["state"].as_str(), Some("queued" | "running")) {
                shown["state"] = json!("cancelling");
                shown["cancellable"] = json!(false);
            }
            answer(StatusCode::ACCEPTED, shown)
        }
        Err(response) => response,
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
        return request.refuse(StatusCode::NOT_FOUND, text::UNKNOWN_NODE);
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
        "getOperation" => match request.job(id).await {
            Ok(job) => answer(StatusCode::OK, project(&job)),
            Err(response) => response,
        },
        _ => match request.job(id).await {
            Ok(job) if job["action"] == "diag.bundle" => {
                jobs::download(server, caller, id, Some(node)).await
            }
            Ok(_) => request.missing(),
            Err(response) => response,
        },
    }
}
