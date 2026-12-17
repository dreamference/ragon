//! Reading one `operations` resource of the Admin REST API: its record, log and artifact, from the
//! same [`super::jobs::JobBoard`] the Jobs page uses.
//!
//! A signed-in administrator sees every job of the node. A scoped key sees only jobs its own account
//! started for an action the key is granted; any other job is answered like one that does not exist,
//! and so is every job to a key made before scopes.

use std::sync::Arc;

use axum::extract::Query;
use axum::http::StatusCode;
use axum::http::Uri;
use axum::response::Response;
use serde_json::Value;
use serde_json::json;

use super::Caller;
use super::KeyRecord;
use super::answer;
use super::jobs;
use super::registry::Binding;
use super::registry::OPERATIONS;
use super::rest;
use crate::server::Server;

/// Log lines in one page, unless the caller asks for fewer.
const LOG_PAGE: usize = 50;
/// The largest line offset the description allows.
const LOG_OFFSET_MAX: usize = i32::MAX as usize;

pub(super) fn handles(operation: &str) -> bool {
    matches!(operation, "getOperation" | "operationLog" | "operationArtifact")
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
        // The same words as a path that is not there: a hidden job and an absent one look alike.
        super::not_found()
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

async fn log(request: &Request<'_>, uri: &Uri, id: &str) -> Response {
    let invalid = || request.refuse(StatusCode::BAD_REQUEST, "invalid_request");
    let Some(given) = query(uri, &["after", "pageSize", "pageToken"]) else { return invalid() };
    let Some(size) = page_size(given.get("pageSize"), LOG_PAGE) else { return invalid() };
    let offset = |text: &String| text.parse::<usize>().ok().filter(|line| *line <= LOG_OFFSET_MAX);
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

#[allow(clippy::too_many_arguments)]
pub(super) async fn serve(
    server: &Arc<Server>,
    caller: &Caller,
    key: Option<&KeyRecord>,
    uri: &Uri,
    operation: &str,
    node: &str,
    id: Option<&str>,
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
    let Some(id) = id.filter(|id| jobs::is_job_id(id)) else { return request.missing() };
    if operation != "operationLog" && uri.query().is_some() {
        return request.refuse(StatusCode::BAD_REQUEST, "invalid_request");
    }
    match operation {
        "operationLog" => log(&request, uri, id).await,
        "getOperation" => match request.job(id).await {
            Ok(job) => answer(StatusCode::OK, project(&job)),
            Err(response) => response,
        },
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
