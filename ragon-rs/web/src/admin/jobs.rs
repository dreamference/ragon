//! The Jobs API and the live log socket (ADMIN_UI §5.3, §10.1, §10.2; row A19).
//!
//! `GET jobs` and `GET job` read the primary's index and a node's record, `POST cancel` stops a
//! job's unit (a nonce, like `run`), and `POST logTicket` hands out a ticket that opens one
//! WebSocket, `GET /api/admin/jobs/<id>/log`: single use, 60 seconds, bound to the job and to the
//! user who asked. A browser cannot put an `Authorization` header on a WebSocket, so the socket is
//! the one admin route whose credential is the ticket; it is checked after `Origin` and answers
//! every failure with the 404 of an unknown path.
//!
//! The job store and the member hop are not here: [`JobBoard`] is the seam they plug into (the
//! primary's index and `admin-job status|log|cancel` over the pairing), refused until then.

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::RwLock;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use axum::body::Body;
use axum::extract::FromRequestParts;
use axum::extract::Query;
use axum::extract::ws::Message;
use axum::extract::ws::WebSocket;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::StatusCode;
use axum::http::Uri;
use axum::http::header;
use axum::http::request::Parts as RequestParts;
use axum::response::IntoResponse;
use axum::response::Response;
use rand::RngCore;
use serde_json::Value;
use serde_json::json;

use super::Caller;
use super::Record;
use super::lock;
use super::seams::Boxed;
use super::text;
use crate::policy::AdminLists;
use crate::server::Server;

/// How long a log ticket opens a socket.
pub const TICKET_LIFE: u64 = 60;
/// How often an open socket asks the board for new lines.
const POLL: Duration = Duration::from_millis(500);
/// The longest line a socket relays; the rest of a longer one is cut.
const LINE_CAP: usize = 64 * 1024;
/// The states of a job that is still going (`unknown` is a member that could not be read).
const ACTIVE: [&str; 3] = ["queued", "running", "unknown"];
/// The states of a job that has ended (§5.1): only these let go of a change lock. Any other state,
/// a missing one, or a record the board could not read keeps the lock (fail closed).
const ENDED: [&str; 4] = ["done", "failed", "cancelled", "interrupted"];

/// How long an open log socket lives at most; the page reopens it with a new ticket, and that
/// ticket is only handed to an admin who is one now (§3.2), so a demoted admin's socket ends here.
pub const SOCKET_LIFE: Duration = Duration::from_secs(5 * 60);
/// The actions that must not stop half-way (§5.3): a cancel of one of their jobs is refused here, and
/// a job whose action cannot be read is refused too (fail closed). The catalogue carries no flag yet.
pub const NO_CANCEL: [&str; 5] = ["forge.restore", "node.user.import", "node.migrate", "fleet.import", "backup.restore"];
/// Maximum size of a downloadable support bundle archive (16 MiB).
pub const BUNDLE_CAP: usize = 16 * 1024 * 1024;
const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];

/// Verified scrubbed support bundle ready for attachment-only HTTP delivery (row A44, RQ-22.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BundleDownload {
    pub node: String,
    pub file_name: String,
    pub bytes: Vec<u8>,
}

/// Why a support bundle download was refused or could not be served.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BundleError {
    Unavailable,
    Missing,
    Forbidden(&'static str),
    WrongNode,
    NotReady,
    Failed,
}

/// Why the board could not answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobError {
    /// Nothing is connected to read jobs yet.
    Unavailable,
    /// No such job.
    Missing,
    /// The job's node could not be reached.
    Unreadable,
    /// The job may not be cancelled now: a line for people.
    Refused(String),
}

/// What a socket follows: the lines from a point on.
#[derive(Clone, Debug, Default)]
pub struct LogChunk {
    pub lines: Vec<String>,
    /// The job had ended when the chunk was read, so `lines` hold its tail and nothing follows.
    pub ended: bool,
}

/// The primary's view of jobs on every node.
pub trait JobBoard: Send + Sync {
    /// Whether this board can observe a member job finishing and release its change lock.
    fn tracks_member_jobs(&self) -> bool { true }

    /// Whether group lock ownership survives a Web restart.
    fn recovers_group_locks(&self) -> bool { false }

    /// The index entries (id, node, action, admin, started, ended, state), optionally of one node.
    fn list(&self, node: Option<&str>) -> Boxed<Result<Vec<Value>, JobError>>;
    /// One job's record: secrets already replaced.
    fn job(&self, id: &str) -> Boxed<Result<Value, JobError>>;
    /// Checks the caller's cancel key against live start reservations and receipts on the primary.
    fn allow_cancel(&self, _request_key: &str) -> Boxed<Result<(), JobError>> {
        Box::pin(async { Err(JobError::Unavailable) })
    }
    /// Stops the job's unit; the record after it, with its `node` and `state`.
    fn cancel(&self, node: &str, id: &str, by_id: &str, by_name: &str) -> Boxed<Result<Value, JobError>>;
    /// The log's lines from line `from` (zero-based).
    fn log(&self, node: &str, id: &str, from: usize) -> Boxed<Result<LogChunk, JobError>>;
    /// Completed scrubbed support bundle for download-only delivery to the requesting admin.
    fn bundle(
        &self,
        _node: Option<&str>,
        _id: &str,
        _caller_id: &str,
        _caller_name: &str,
    ) -> Boxed<Result<BundleDownload, BundleError>> {
        Box::pin(async { Err(BundleError::Unavailable) })
    }
}

/// The board of a primary with no job store connected.
pub struct NoBoard;

impl JobBoard for NoBoard {
    fn tracks_member_jobs(&self) -> bool { false }

    fn list(&self, _node: Option<&str>) -> Boxed<Result<Vec<Value>, JobError>> {
        Box::pin(async { Err(JobError::Unavailable) })
    }
    fn job(&self, _id: &str) -> Boxed<Result<Value, JobError>> {
        Box::pin(async { Err(JobError::Unavailable) })
    }
    fn cancel(&self, _node: &str, _id: &str, _by_id: &str, _by_name: &str) -> Boxed<Result<Value, JobError>> {
        Box::pin(async { Err(JobError::Unavailable) })
    }
    fn log(&self, _node: &str, _id: &str, _from: usize) -> Boxed<Result<LogChunk, JobError>> {
        Box::pin(async { Err(JobError::Unavailable) })
    }
}

/// Who a ticket was handed to.
struct Ticket {
    node: String,
    job: String,
    user_id: String,
    username: String,
    expires: u64,
    reach: super::Reach,
}

type BackupCommand = Arc<dyn Fn() -> std::io::Result<tokio::process::Command> + Send + Sync>;

/// Bounded cache of `(user_id, job_id)` pairs whose inline `admin/job` log tail was audited.
const AUDITED_LOG_CAP: usize = 4096;

/// Jobs state on the primary: the board and the live tickets.
pub struct Jobs {
    board: RwLock<Arc<dyn JobBoard>>,
    backup_reader: RwLock<Option<BackupCommand>>,
    backup_reads: tokio::sync::Semaphore,
    tickets: Mutex<HashMap<String, Ticket>>,
    audited_logs: Mutex<(HashSet<(String, String)>, VecDeque<(String, String)>)>,
    poll: RwLock<Duration>,
    life: RwLock<Duration>,
}

impl Jobs {
    pub fn new() -> Jobs {
        Jobs {
            board: RwLock::new(Arc::new(NoBoard)),
            backup_reader: RwLock::default(),
            backup_reads: tokio::sync::Semaphore::new(4),
            tickets: Mutex::default(),
            audited_logs: Mutex::default(),
            poll: RwLock::new(POLL),
            life: RwLock::new(SOCKET_LIFE),
        }
    }

    /// Connects the job store (the owning rows at start-up, and tests).
    pub fn set_board(&self, board: Arc<dyn JobBoard>) {
        *self.board.write().unwrap_or_else(std::sync::PoisonError::into_inner) = board;
    }

    /// Connects `LocalRuntime`'s command builder for member backup detail reads.
    pub(super) fn set_backup_command(&self, builder: BackupCommand) {
        *self.backup_reader.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(builder);
    }

    /// Connects an executable path for member backup detail reads in unit tests.
    pub fn set_backup_reader(&self, executable: PathBuf) {
        self.set_backup_command(Arc::new(move || {
            let mut command = tokio::process::Command::from(ragon_safegit::programs::given(&executable)?.into_program()?);
            command
                .kill_on_drop(true)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            Ok(command)
        }));
    }

    pub(super) async fn read_one_for_rest(&self, server: &Server, id: &str, caller: &Caller) -> Result<Value, JobError> {
        self.read_one(server, id, caller).await
    }

    async fn read_one(&self, server: &Server, id: &str, caller: &Caller) -> Result<Value, JobError> {
        let result = self.board().job(id).await;
        let fleet = server.admin.parts().fleet;
        let primary = fleet
            .primary()
            .or_else(|| fleet.nodes().first().map(|node| node.id.clone()));
        let member_node = match &result {
            Ok(entry)
                if entry["action"] == "backup.now"
                    && (entry["unknown"] == true || entry["state"] == "unknown") =>
            {
                entry["node"]
                    .as_str()
                    .filter(|node| !node.is_empty() && primary.as_deref() != Some(*node))
                    .map(str::to_owned)
            }
            _ => None,
        };
        let reader = self.backup_reader.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        if let (Some(expected_node), Some(build_command)) = (member_node, reader) {
            let _slot = self.backup_reads.try_acquire().map_err(|_| JobError::Unreadable)?;
            let request = json!({
                "op": "job.status",
                "job": id,
                "admin": { "id": caller.user_id, "username": caller.username },
            });
            let command = build_command().map_err(|_| JobError::Unreadable)?;
            return tokio::time::timeout(
                Duration::from_secs(90),
                read_backup(command, id, &expected_node, request),
            )
            .await
            .map_err(|_| JobError::Unreadable)?;
        }
        result
    }

    /// How often an open socket looks for new lines (tests make it short).
    pub fn set_poll(&self, every: Duration) {
        *self.poll.write().unwrap_or_else(std::sync::PoisonError::into_inner) = every;
    }

    /// How long an open socket lives at most (tests make it short).
    pub fn set_socket_life(&self, life: Duration) {
        *self.life.write().unwrap_or_else(std::sync::PoisonError::into_inner) = life;
    }

    fn life(&self) -> Duration {
        *self.life.read().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn board(&self) -> Arc<dyn JobBoard> {
        self.board.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn poll(&self) -> Duration {
        *self.poll.read().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn tickets(&self) -> std::sync::MutexGuard<'_, HashMap<String, Ticket>> {
        self.tickets.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A new single-use ticket for `job`, bound to the user.
    fn issue(&self, node: &str, job: &str, user_id: &str, username: &str, reach: super::Reach, now: u64) -> String {
        let mut bytes = [0u8; 24];
        rand::rng().fill_bytes(&mut bytes);
        let ticket: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let mut live = self.tickets();
        live.retain(|_, held| held.expires > now);
        live.insert(ticket.clone(), Ticket { node: node.to_owned(), job: job.to_string(), user_id: user_id.to_string(), username: username.to_string(), expires: now + TICKET_LIFE, reach });
        ticket
    }

    /// Uses a ticket for this job from the reach it was issued to: the user it was handed to. A
    /// ticket is gone after one try, right or wrong, so a guess for the wrong job or from another
    /// reach burns it.
    fn redeem(&self, ticket: &str, job: &str, reach: super::Reach, now: u64) -> Option<(String, String, String)> {
        let held = self.tickets().remove(ticket)?;
        (held.job == job && held.reach == reach && held.expires > now).then_some((held.user_id, held.username, held.node))
    }

    /// Records the first `admin/job` response that returns log lines for `(user_id, job)` so
    /// opening/reading a job's log tail writes one audit line without repeating on 2 s polls.
    fn note_log_audited(&self, user_id: &str, job: &str) -> bool {
        let mut guard = self
            .audited_logs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (user_id.to_owned(), job.to_owned());
        if guard.0.contains(&key) {
            return false;
        }
        if guard.1.len() >= AUDITED_LOG_CAP
            && let Some(oldest) = guard.1.pop_front()
        {
            guard.0.remove(&oldest);
        }
        guard.0.insert(key.clone());
        guard.1.push_back(key);
        true
    }
}

impl Default for Jobs {
    fn default() -> Jobs {
        Jobs::new()
    }
}

pub(super) fn is_job_id(text: &str) -> bool {
    text.len() == 16 && text.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// The job a start reply names, when the reply has one of the two shapes a start may answer
/// and every identity it supplies agrees with the request (§10.2).
///
/// A new start carries its `record`, which must name this `job`, `node` and `action`. A receipt
/// hit (a retry of a request that already started a job) carries no record and must name the
/// `node`. In both, a top-level `node` or `action`, when present, must be the request's.
pub(super) fn started_job(reply: &Value, node: &str, action: &str) -> Option<String> {
    if reply.get("ok") != Some(&Value::Bool(true)) {
        return None;
    }
    let job = reply.get("job").and_then(Value::as_str).filter(|id| is_job_id(id))?;
    let agrees = |field: &str, want: &str| reply.get(field).is_none_or(|value| value.as_str() == Some(want));
    if !agrees("node", node) || !agrees("action", action) {
        return None;
    }
    let shaped = match reply.get("record") {
        Some(record) => {
            record.is_object()
                && record.get("id").and_then(Value::as_str) == Some(job)
                && record.get("node").and_then(Value::as_str) == Some(node)
                && record.get("action").and_then(Value::as_str) == Some(action)
        }
        None => reply.get("node").and_then(Value::as_str) == Some(node),
    };
    shaped.then(|| job.to_owned())
}

fn active(state: &str) -> bool {
    ACTIVE.contains(&state)
}

pub(super) fn ended(state: &str) -> bool {
    ENDED.contains(&state)
}

fn state_of(entry: &Value) -> &str {
    entry.get("state").and_then(Value::as_str).unwrap_or("unknown")
}

/// What a read of the board that failed says.
fn board_failure(error: &JobError) -> Response {
    match error {
        JobError::Unavailable => super::failure(StatusCode::NOT_IMPLEMENTED, text::NOT_READY, json!({})),
        JobError::Missing => super::failure(StatusCode::NOT_FOUND, text::NO_SUCH_JOB, json!({})),
        JobError::Unreadable => super::failure(StatusCode::BAD_GATEWAY, text::JOB_UNREADABLE, json!({})),
        JobError::Refused(reason) => super::answer(StatusCode::CONFLICT, json!({ "error": reason })),
    }
}

/// A job that has ended lets go of its node's change lock (the runner tells the board, the board
/// tells the next read). Only a state that names the end does; the lock is the job's own, so an
/// entry of another job, or one that names a node its job does not hold, lets nothing go.
pub(super) fn release_ended(server: &Server, entries: &[Value]) {
    for entry in entries {
        if !entry.get("state").and_then(Value::as_str).is_some_and(ended) {
            continue;
        }
        if let (Some(node), Some(id)) = (entry.get("node").and_then(Value::as_str), entry.get("id").and_then(Value::as_str)) {
            server.admin.finished(node, id);
        }
    }
}

/// A message of the catalogue, from the query of a GET or the body of a POST.
fn vet(server: &Server, kind: &str, fields: &serde_json::Map<String, Value>) -> Result<(), String> {
    let mut message = fields.clone();
    message.insert("type".to_string(), json!(kind));
    server.policy.admin_actions.vet_message(&Value::Object(message), &AdminLists::new())
}

fn query_of(uri: &Uri) -> Option<serde_json::Map<String, Value>> {
    let Query(pairs) = Query::<HashMap<String, String>>::try_from_uri(uri).ok()?;
    Some(pairs.into_iter().map(|(name, value)| (name, Value::String(value))).collect())
}

fn bad_request(why: &str) -> Response {
    super::failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({ "detail": why }))
}

/// `GET jobs`: running jobs first, then the history, newest first; filtered by node and state.
pub async fn list(server: &Arc<Server>, uri: &Uri) -> Response {
    let Some(query) = query_of(uri) else { return bad_request("query") };
    list_from_fields(server, query).await
}

/// `POST jobs`: same-origin browser read equivalent of `GET jobs`.
pub(super) async fn list_post(server: &Arc<Server>, bytes: &[u8]) -> Response {
    let Some(body) = parse_body(bytes) else { return bad_request("body") };
    list_from_fields(server, body).await
}

async fn list_from_fields(server: &Arc<Server>, mut query: serde_json::Map<String, Value>) -> Response {
    // The catalogue's `state` has no `?`, but a page that names no state wants every job.
    query.entry("state").or_insert_with(|| json!("all"));
    if let Err(why) = vet(server, "admin/jobs", &query) {
        return bad_request(&why);
    }
    let wanted = query.get("state").and_then(Value::as_str).unwrap_or("all");
    let node = query.get("node").and_then(Value::as_str);
    let mut entries = match server.admin.jobs.board().list(node).await {
        Ok(entries) => entries,
        Err(error) => return board_failure(&error),
    };
    release_ended(server, &entries);
    entries.retain(|entry| node.is_none_or(|node| entry.get("node").and_then(Value::as_str) == Some(node)));
    entries.retain(|entry| match wanted {
        "running" => active(state_of(entry)),
        "ended" => !active(state_of(entry)),
        _ => true,
    });
    let started = |entry: &Value| entry.get("started").and_then(Value::as_str).unwrap_or_default().to_string();
    entries.sort_by(|a, b| active(state_of(b)).cmp(&active(state_of(a))).then_with(|| started(b).cmp(&started(a))));
    super::answer(StatusCode::OK, json!({ "jobs": entries }))
}

/// Ask the runner for one signed member status, bounding both its lifetime and its output.
async fn read_backup(
    mut command: tokio::process::Command,
    id: &str,
    expected_node: &str,
    request: Value,
) -> Result<Value, JobError> {
    const LIMIT: u64 = 1024 * 1024;
    let unreadable = |_| JobError::Unreadable;
    let mut child = command.arg("admin-exec").spawn().map_err(unreadable)?;
    let mut input = child.stdin.take().ok_or(JobError::Unreadable)?;
    input.write_all(request.to_string().as_bytes()).await.map_err(unreadable)?;
    drop(input);
    let mut output = Vec::new();
    child.stdout.take().ok_or(JobError::Unreadable)?.take(LIMIT + 1)
        .read_to_end(&mut output).await.map_err(unreadable)?;
    if output.len() as u64 > LIMIT || !child.wait().await.map_err(unreadable)?.success() {
        return Err(JobError::Unreadable);
    }
    let mut answer: Value = serde_json::from_slice(&output).map_err(|_| JobError::Unreadable)?;
    if answer["refused"] == "no_job" {
        return Err(JobError::Missing);
    }
    if answer["ok"] != true
        || answer["record"]["id"] != id
        || answer["record"]["node"] != expected_node
        || answer["record"]["action"] != "backup.now"
    {
        return Err(JobError::Unreadable);
    }
    let mut record = answer["record"].take();
    if let Some(result) = record.get_mut("result").and_then(Value::as_object_mut) {
        result.remove("once");
    }
    Ok(record)
}

/// `GET job`: one job's record.
pub(super) async fn one(server: &Arc<Server>, caller: &Caller, uri: &Uri) -> Response {
    let Some(query) = query_of(uri) else { return bad_request("query") };
    one_from_fields(server, caller, query).await
}

/// `POST job`: same-origin browser read equivalent of `GET job`.
pub(super) async fn one_post(server: &Arc<Server>, caller: &Caller, bytes: &[u8]) -> Response {
    let Some(body) = parse_body(bytes) else { return bad_request("body") };
    one_from_fields(server, caller, body).await
}

async fn one_from_fields(
    server: &Arc<Server>,
    caller: &Caller,
    query: serde_json::Map<String, Value>,
) -> Response {
    if let Err(why) = vet(server, "admin/job", &query) {
        return bad_request(&why);
    }
    let id = query.get("job").and_then(Value::as_str).unwrap_or_default();
    match server.admin.jobs.read_one(server, id, caller).await {
        Ok(record) => {
            release_ended(server, std::slice::from_ref(&record));
            if record
                .get("log")
                .and_then(Value::as_array)
                .is_some_and(|lines| !lines.is_empty())
                && server.admin.jobs.note_log_audited(&caller.user_id, id)
            {
                let node = record.get("node").and_then(Value::as_str).unwrap_or("-");
                server.admin.write(
                    caller,
                    Record {
                        node,
                        action: "admin/log",
                        inputs: json!({}),
                        risk: "read",
                        step_up: false,
                        result: "ok".to_string(),
                        job: Some(id),
                    },
                );
            }
            super::answer(StatusCode::OK, json!({ "job": record }))
        }
        Err(error) => board_failure(&error),
    }
}

fn parse_body(bytes: &[u8]) -> Option<serde_json::Map<String, Value>> {
    match serde_json::from_slice::<Value>(bytes) {
        Ok(Value::Object(body)) => Some(body),
        _ => None,
    }
}

/// `POST logTicket`: a ticket for the job's log socket, for this admin only.
pub(super) async fn ticket(server: &Arc<Server>, caller: &Caller, bytes: &[u8]) -> Response {
    let admin = &server.admin;
    let Some(body) = parse_body(bytes) else { return bad_request("body") };
    if let Err(why) = vet(server, "admin/logTicket", &body) {
        return bad_request(&why);
    }
    let id = body.get("job").and_then(Value::as_str).unwrap_or_default().to_string();
    // A ticket is handed out only for a job the board knows.
    let record = match admin.jobs.board().job(&id).await {
        Ok(record) => record,
        Err(error) => return board_failure(&error),
    };
    let Some(node) = record["node"].as_str() else { return board_failure(&JobError::Unreadable) };
    let now = admin.clock.now();
    let ticket = admin.jobs.issue(node, &id, &caller.user_id, &caller.username, caller.reach, now);
    admin.write(caller, Record { node, action: "admin/logTicket", inputs: json!({}), risk: "read", step_up: false, result: "ok".to_string(), job: Some(&id) });
    super::answer(StatusCode::OK, json!({ "ticket": ticket, "expiresIn": TICKET_LIFE }))
}

/// `POST cancel`: stops a job's unit. A repeated nonce gets the first answer, like `run`.
pub(super) async fn cancel(server: &Arc<Server>, caller: &Caller, bytes: &[u8]) -> Response {
    let admin = &server.admin;
    let Some(body) = parse_body(bytes) else { return bad_request("body") };
    if let Err(why) = vet(server, "admin/cancel", &body) {
        return bad_request(&why);
    }
    let id = body.get("job").and_then(Value::as_str).unwrap_or_default().to_string();
    let nonce = body.get("nonce").and_then(Value::as_str).unwrap_or_default().to_string();
    let now = admin.clock.now();
    let record = |node: &str, result: &str| admin.write(caller, Record { node, action: "admin/cancel", inputs: json!({}), risk: "change", step_up: false, result: result.to_string(), job: Some(&id) });
    let claimed = admin.state().peek(&caller.user_id, &nonce, &id, "admin/cancel", false, now);
    match claimed {
        lock::Claim::Answered(first) => return super::answer(StatusCode::OK, first),
        lock::Claim::Conflict => return super::failure(StatusCode::CONFLICT, text::NONCE_USED, json!({})),
        lock::Claim::Running => return super::failure(StatusCode::CONFLICT, text::SAME_NONCE_RUNNING, json!({})),
        lock::Claim::Fresh => {}
    }
    // Fail closed: the job's action must be readable and not one that cannot stop half-way, whatever
    // the board would answer to a cancel.
    let board = admin.jobs.board();
    let found = match board.job(&id).await {
        Ok(found) => found,
        Err(error) => return board_failure(&error),
    };
    if !may_cancel(&found) {
        record(found.get("node").and_then(Value::as_str).unwrap_or("-"), "refused: no cancel");
        return board_failure(&JobError::Refused("This job cannot be cancelled: it must not stop half-way.".to_string()));
    }
    let Some(owner) = found["node"].as_str() else { return board_failure(&JobError::Unreadable) };
    let claimed = admin.state().claim(&caller.user_id, &nonce, &id, "admin/cancel", false, now);
    match claimed {
        lock::Claim::Fresh => {}
        lock::Claim::Conflict => return super::failure(StatusCode::CONFLICT, text::NONCE_USED, json!({})),
        lock::Claim::Running | lock::Claim::Answered(_) => {
            return super::failure(StatusCode::CONFLICT, text::SAME_NONCE_RUNNING, json!({}));
        }
    }
    match stop(server, caller, owner, &id, &caller.request_key(&nonce)).await {
        Ok(updated) => {
            let first = json!({ "ok": true, "job": id, "state": updated.get("state").cloned().unwrap_or_else(|| json!("cancelled")) });
            admin.state().answer(&caller.user_id, &nonce, first.clone());
            super::answer(StatusCode::OK, first)
        }
        Err(error) => {
            admin.state().forget(&caller.user_id, &nonce);
            board_failure(&error)
        }
    }
}

/// Whether the job's action is readable and may stop half-way, and the node said nothing else of this job.
pub(super) fn may_cancel(found: &Value) -> bool {
    found.get("cancellable") != Some(&Value::Bool(false))
        && found.get("action").and_then(Value::as_str).is_some_and(|action| !NO_CANCEL.contains(&action))
}

/// The part of a cancel behind its claim: one ticket to the board, the unit stopped, the ended
/// job's lock let go, and the audit line.
pub(super) async fn stop(server: &Arc<Server>, caller: &Caller, owner: &str, id: &str, request_key: &str) -> Result<Value, JobError> {
    let admin = &server.admin;
    let record = |node: &str, result: &str| admin.write(caller, Record { node, action: "admin/cancel", inputs: json!({}), risk: "change", step_up: false, result: result.to_string(), job: Some(id) });
    let board = admin.jobs.board();
    if let Err(error) = board.allow_cancel(request_key).await {
        record(owner, "refused: cancel nonce");
        return Err(error);
    }
    match board.cancel(owner, id, &caller.user_id, &caller.username).await {
        Ok(updated) if updated["node"] == owner && updated["id"] == id => {
            // A cancel that has not ended the job yet keeps its lock: the next read lets it go.
            release_ended(server, std::slice::from_ref(&updated));
            record(owner, "ok");
            Ok(updated)
        }
        Ok(_) => Err(JobError::Unreadable),
        Err(error) => {
            record("-", "failed");
            Err(error)
        }
    }
}

/// `GET jobs/<id>/log`: the WebSocket. The ticket is the credential; `Origin` is checked before it
/// is used, so another site cannot burn a ticket. Every failure is the 404 of an unknown path.
pub async fn log_socket(server: &Arc<Server>, mut head: RequestParts, id: &str) -> Response {
    let hidden = super::not_found;
    if !is_job_id(id) || !super::own_origin(server, &head.headers) {
        return hidden();
    }
    let query = head.uri.query().and_then(|_| Query::<HashMap<String, String>>::try_from_uri(&head.uri).ok()).map(|Query(pairs)| pairs).unwrap_or_default();
    let Some(given) = query.get("ticket").filter(|given| !given.is_empty()) else { return hidden() };
    let from = query.get("from").and_then(|from| crate::ascii_uint::<usize>(from)).unwrap_or(0);
    // The upgrade is taken first: it has no side effect, and a ticket is not spent on a request that cannot open a socket.
    let Ok(upgrade) = WebSocketUpgrade::from_request_parts(&mut head, &()).await else { return hidden() };
    let admin = &server.admin;
    let reach = reach_of(server, &head);
    let Some((user_id, username, node)) = admin.jobs.redeem(given, id, reach, admin.clock.now()) else { return hidden() };
    let caller = Caller { user_id, username, key: None, key_hash: String::new(), client: super::client_kind(&head.headers, false), reach, loopback_peer: false, owner: false, ask: None };
    admin.write(&caller, Record { node: &node, action: "admin/log", inputs: json!({}), risk: "read", step_up: false, result: "ok".to_string(), job: Some(id) });
    let (board, poll, life, id) = (admin.jobs.board(), admin.jobs.poll(), admin.jobs.life(), id.to_string());
    upgrade.on_upgrade(move |socket| async move {
        // The socket's life is capped: the page reopens it with a new ticket.
        let _ = tokio::time::timeout(life, follow(socket, board, node, id, from, poll)).await;
    }).into_response()
}

fn reach_of(server: &Server, head: &RequestParts) -> super::Reach {
    let peer = head.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|info| info.0.ip());
    let interface = head.extensions.get::<super::Interface>().map(|interface| interface.0);
    if head.extensions.get::<crate::public::FromPublic>().is_some() {
        return super::Reach::Public;
    }
    super::classify(peer, interface, server.through_proxy(&head.headers))
}

/// Relays a job's log, one text frame per line, until the job has ended and its tail is sent, or
/// the page goes away. The page counts the lines it has and reopens from there.
async fn follow(mut socket: WebSocket, board: Arc<dyn JobBoard>, node: String, id: String, mut from: usize, poll: Duration) {
    loop {
        let chunk = match board.log(&node, &id, from).await {
            Ok(chunk) => chunk,
            Err(_) => {
                let _ = socket.send(Message::Close(None)).await;
                return;
            }
        };
        for line in chunk.lines {
            let line: String = line.chars().take(LINE_CAP).collect();
            if socket.send(Message::Text(line.into())).await.is_err() {
                return;
            }
            from += 1;
        }
        if chunk.ended {
            let _ = socket.send(Message::Close(None)).await;
            return;
        }
        tokio::select! {
            _ = tokio::time::sleep(poll) => {}
            frame = socket.recv() => match frame {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return,
                Some(Ok(_)) => {}
            },
        }
    }
}

/// Whether `rest` (the path after `/api/admin/`) is a job's log socket: its job id.
pub fn socket_job(rest: &str) -> Option<&str> {
    rest.strip_prefix("jobs/")?.strip_suffix("/log").filter(|id| !id.contains('/'))
}

/// Whether `rest` (the path after `/api/admin/`) is a job's support-bundle download: its job id.
pub fn download_job(rest: &str) -> Option<&str> {
    rest.strip_prefix("jobs/")?.strip_suffix("/download").filter(|id| !id.contains('/'))
}

fn safe_bundle_name(candidate: &str, node: &str, job_id: &str) -> String {
    let valid = candidate.len() <= 128
        && candidate.ends_with(".tar.gz")
        && candidate.len() > ".tar.gz".len()
        && candidate
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
    if valid {
        return candidate.to_string();
    }
    let clean_node: String = node
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') { ch } else { '_' })
        .take(48)
        .collect();
    let shown = if clean_node.is_empty() { "node" } else { clean_node.as_str() };
    format!("ragon-support-{shown}-{job_id}.tar.gz")
}

/// `GET|POST jobs/<id>/download`: streams only a completed, scrubbed `diag.bundle` archive as an
/// attachment to the requesting admin; never writes bundle contents to audit, logs, or JSON replies.
pub(super) async fn download(
    server: &Arc<Server>,
    caller: &Caller,
    id: &str,
    requested_node: Option<&str>,
) -> Response {
    let admin = &server.admin;
    let shown_node = requested_node.unwrap_or("-");
    let audit_line = |node: &str, result: &str, job: Option<&str>| {
        admin.write(
            caller,
            Record {
                node,
                action: "diag.bundle",
                inputs: json!({}),
                risk: "read",
                step_up: false,
                result: result.to_string(),
                job,
            },
        );
    };
    if !is_job_id(id) {
        audit_line(shown_node, "refused: bad job", None);
        return super::failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
    }
    if let Some(node) = requested_node {
        if !crate::policy::admin_node_id(node) {
            let clipped: String = node.chars().take(80).collect();
            audit_line(&clipped, "refused: bad node", Some(id));
            return super::failure(StatusCode::BAD_REQUEST, text::BAD_REQUEST, json!({}));
        }
        if !admin.parts().fleet.nodes().iter().any(|known| known.id == node) {
            audit_line(node, "refused: unknown node", Some(id));
            return super::failure(StatusCode::NOT_FOUND, text::UNKNOWN_NODE, json!({}));
        }
    }
    match admin.jobs.board().bundle(requested_node, id, &caller.user_id, &caller.username).await {
        Ok(bundle) => {
            if requested_node.is_some_and(|wanted| wanted != bundle.node) {
                audit_line(shown_node, "refused: wrong node", Some(id));
                return super::answer(
                    StatusCode::CONFLICT,
                    json!({ "ok": false, "refused": "wrong_node", "error": "This bundle belongs to another node." }),
                );
            }
            if bundle.bytes.is_empty()
                || bundle.bytes.len() > BUNDLE_CAP
                || !bundle.bytes.starts_with(&GZIP_MAGIC)
            {
                audit_line(&bundle.node, "failed", Some(id));
                return super::failure(StatusCode::BAD_GATEWAY, text::JOB_UNREADABLE, json!({}));
            }
            let file_name = safe_bundle_name(&bundle.file_name, &bundle.node, id);
            let disposition = format!("attachment; filename=\"{file_name}\"");
            audit_line(&bundle.node, "ok", Some(id));
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/gzip")
                .header(header::CONTENT_DISPOSITION, disposition)
                .header(header::CACHE_CONTROL, "no-store")
                .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
                .body(Body::from(bundle.bytes))
                .unwrap_or_else(|_| super::failure(StatusCode::BAD_GATEWAY, text::JOB_UNREADABLE, json!({})))
        }
        Err(BundleError::Forbidden(why)) => {
            audit_line(shown_node, &format!("refused: {why}"), Some(id));
            super::answer(
                StatusCode::FORBIDDEN,
                json!({ "ok": false, "refused": "unowned_job", "error": "Only the requesting admin may download this support bundle." }),
            )
        }
        Err(BundleError::WrongNode) => {
            audit_line(shown_node, "refused: wrong node", Some(id));
            super::answer(
                StatusCode::CONFLICT,
                json!({ "ok": false, "refused": "wrong_node", "error": "This bundle belongs to another node." }),
            )
        }
        Err(BundleError::NotReady) => {
            audit_line(shown_node, "refused: not ready", Some(id));
            super::answer(
                StatusCode::CONFLICT,
                json!({ "ok": false, "refused": "not_ready", "error": "The support bundle job has not finished yet." }),
            )
        }
        Err(BundleError::Missing) => {
            audit_line(shown_node, "refused: no job", Some(id));
            super::failure(StatusCode::NOT_FOUND, text::NO_SUCH_JOB, json!({}))
        }
        Err(BundleError::Failed) => {
            audit_line(shown_node, "failed", Some(id));
            super::answer(
                StatusCode::BAD_GATEWAY,
                json!({ "ok": false, "refused": "failed", "error": "Support bundle collection or redaction failed." }),
            )
        }
        Err(BundleError::Unavailable) => {
            audit_line(shown_node, "failed", Some(id));
            super::failure(StatusCode::NOT_IMPLEMENTED, text::NOT_READY, json!({}))
        }
    }
}

#[cfg(test)]
mod gap_tests {
    use super::*;
    use crate::admin::Reach;

    #[test]
    fn socket_and_download_paths_name_one_job_only() {
        assert_eq!(socket_job("jobs/abc/log"), Some("abc"));
        assert_eq!(socket_job("jobs/a/b/log"), None);
        assert_eq!(socket_job("jobs/abc/download"), None);
        assert_eq!(socket_job("jobs//log"), Some(""));
        assert_eq!(download_job("jobs/abc/download"), Some("abc"));
        assert_eq!(download_job("jobs/a/b/download"), None);
        assert_eq!(download_job("jobs/abc/log"), None);
        assert_eq!(download_job("x/abc/download"), None);
    }

    #[test]
    fn bundle_name_keeps_a_clean_candidate_and_rebuilds_the_rest() {
        assert_eq!(safe_bundle_name("a-b_1.tar.gz", "n", "j"), "a-b_1.tar.gz");
        // Not a tarball, bare suffix, slash, space, too long: all rebuilt from node and job.
        for bad in ["a.zip", ".tar.gz", "../x.tar.gz", "a b.tar.gz", &format!("{}.tar.gz", "a".repeat(128))] {
            assert_eq!(safe_bundle_name(bad, "n1", "job"), "ragon-support-n1-job.tar.gz", "{bad}");
        }
        assert_eq!(safe_bundle_name("", "a/b c", "j"), "ragon-support-a_b_c-j.tar.gz");
        assert_eq!(safe_bundle_name("", "", "j"), "ragon-support-node-j.tar.gz");
        let long = "n".repeat(100);
        assert_eq!(safe_bundle_name("", &long, "j"), format!("ragon-support-{}-j.tar.gz", "n".repeat(48)));
        // 128 characters exactly is still accepted.
        let edge = format!("{}.tar.gz", "a".repeat(128 - 7));
        assert_eq!(safe_bundle_name(&edge, "n", "j"), edge);
    }

    #[test]
    fn job_states_split_into_active_and_ended() {
        for s in ["queued", "running", "unknown"] {
            assert!(active(s) && !ended(s), "{s}");
        }
        for s in ["done", "failed", "cancelled", "interrupted"] {
            assert!(ended(s) && !active(s), "{s}");
        }
        assert!(!active("weird") && !ended("weird"));
        assert_eq!(state_of(&json!({"state": "done"})), "done");
        assert_eq!(state_of(&json!({"state": 3})), "unknown");
        assert_eq!(state_of(&json!({})), "unknown");
    }

    #[test]
    fn job_ids_are_sixteen_lowercase_hex() {
        assert!(is_job_id("0123456789abcdef"));
        assert!(!is_job_id("0123456789ABCDEF"));
        assert!(!is_job_id("0123456789abcde"));
        assert!(!is_job_id("0123456789abcdeg"));
        assert!(!is_job_id(""));
    }

    #[test]
    fn body_parses_only_as_a_json_object() {
        assert!(parse_body(br#"{"job":"x"}"#).is_some());
        assert!(parse_body(b"[1]").is_none());
        assert!(parse_body(b"\"s\"").is_none());
        assert!(parse_body(b"{broken").is_none());
        assert!(parse_body(b"").is_none());
    }

    #[test]
    fn a_ticket_is_single_use_and_bound_to_job_reach_and_time() {
        let jobs = Jobs::new();
        let t = jobs.issue("n1", "job1", "u", "alice", Reach::Lan, 100);
        assert_eq!(t.len(), 48);
        assert_eq!(jobs.redeem(&t, "job1", Reach::Lan, 101), Some(("u".into(), "alice".into(), "n1".into())));
        assert!(jobs.redeem(&t, "job1", Reach::Lan, 101).is_none(), "second use");
        // A wrong job or reach burns the ticket.
        let t = jobs.issue("n1", "job1", "u", "alice", Reach::Lan, 100);
        assert!(jobs.redeem(&t, "job2", Reach::Lan, 101).is_none());
        assert!(jobs.redeem(&t, "job1", Reach::Lan, 101).is_none());
        let t = jobs.issue("n1", "job1", "u", "alice", Reach::Lan, 100);
        assert!(jobs.redeem(&t, "job1", Reach::Overlay, 101).is_none());
        assert!(jobs.redeem(&t, "job1", Reach::Lan, 101).is_none());
        // Expired exactly at the end of its life.
        let t = jobs.issue("n1", "job1", "u", "alice", Reach::Node, 100);
        assert!(jobs.redeem(&t, "job1", Reach::Node, 100 + TICKET_LIFE).is_none());
        let t = jobs.issue("n1", "job1", "u", "alice", Reach::Node, 100);
        assert!(jobs.redeem(&t, "job1", Reach::Node, 100 + TICKET_LIFE - 1).is_some());
    }

    #[test]
    fn issuing_drops_expired_tickets() {
        let jobs = Jobs::new();
        let old = jobs.issue("n", "j", "u", "a", Reach::Node, 0);
        let _fresh = jobs.issue("n", "j", "u", "a", Reach::Node, TICKET_LIFE + 5);
        assert!(!jobs.tickets().contains_key(&old));
        assert_eq!(jobs.tickets().len(), 1);
    }

    #[test]
    fn a_log_tail_is_audited_once_per_user_and_job_and_the_cache_is_bounded() {
        let jobs = Jobs::new();
        assert!(jobs.note_log_audited("u", "j"));
        assert!(!jobs.note_log_audited("u", "j"));
        assert!(jobs.note_log_audited("v", "j"));
        assert!(jobs.note_log_audited("u", "k"));
        for i in 0..AUDITED_LOG_CAP {
            jobs.note_log_audited("bulk", &i.to_string());
        }
        let guard = jobs.audited_logs.lock().unwrap();
        assert_eq!(guard.0.len(), AUDITED_LOG_CAP);
        assert_eq!(guard.1.len(), AUDITED_LOG_CAP);
        // The oldest pair was evicted, so it audits again.
        drop(guard);
        assert!(jobs.note_log_audited("u", "j"));
    }

    #[test]
    fn board_failures_map_to_distinct_statuses() {
        assert_eq!(board_failure(&JobError::Unavailable).status(), StatusCode::NOT_IMPLEMENTED);
        assert_eq!(board_failure(&JobError::Missing).status(), StatusCode::NOT_FOUND);
        assert_eq!(board_failure(&JobError::Unreadable).status(), StatusCode::BAD_GATEWAY);
        assert_eq!(board_failure(&JobError::Refused("no".into())).status(), StatusCode::CONFLICT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_tail_is_audited_once_per_user_and_job() {
        let jobs = Jobs::new();
        assert!(jobs.note_log_audited("u1", "j1"));
        assert!(!jobs.note_log_audited("u1", "j1"));
        assert!(jobs.note_log_audited("u2", "j1"), "another user is audited on their own");
        assert!(jobs.note_log_audited("u1", "j2"), "another job is audited on its own");
    }

    #[test]
    fn the_audited_log_cache_is_bounded_and_forgets_the_oldest_first() {
        let jobs = Jobs::new();
        for n in 0..AUDITED_LOG_CAP {
            assert!(jobs.note_log_audited("u", &format!("j{n}")));
        }
        assert!(jobs.note_log_audited("u", "overflow"));
        {
            let guard = jobs.audited_logs.lock().unwrap();
            assert_eq!(guard.0.len(), AUDITED_LOG_CAP);
            assert_eq!(guard.1.len(), AUDITED_LOG_CAP);
        }
        assert!(jobs.note_log_audited("u", "j0"), "the oldest entry was evicted");
        assert!(!jobs.note_log_audited("u", "overflow"), "a recent entry is still remembered");
    }

    /// Tracker #1835: a rollback to a kept version goes on without its job.
    #[test]
    fn a_job_its_node_calls_not_cancellable_is_not_cancelled() {
        let job = |more: Value| {
            let mut job = json!({ "action": "update.rollback" });
            job.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            job
        };
        assert!(may_cancel(&job(json!({}))));
        assert!(may_cancel(&job(json!({ "cancellable": true }))));
        assert!(!may_cancel(&job(json!({ "cancellable": false }))));
    }

    #[test]
    fn a_readable_action_outside_the_no_cancel_list_may_be_cancelled() {
        assert!(may_cancel(&json!({ "action": "backup.create" })));
        for action in NO_CANCEL {
            assert!(!may_cancel(&json!({ "action": action })), "{action}");
        }
        assert!(!may_cancel(&json!({})), "an unreadable action is not stoppable");
        assert!(!may_cancel(&json!({ "action": 5 })));
    }
}
#[cfg(test)]
mod ticket_tests {
    use super::*;
    use crate::admin::Reach;

    const JOB: &str = "0123456789abcdef";

    #[test]
    fn job_ids_are_sixteen_lowercase_hex() {
        assert!(is_job_id(JOB));
        assert!(!is_job_id("0123456789abcde"));
        assert!(!is_job_id("0123456789abcdef0"));
        assert!(!is_job_id("0123456789ABCDEF"));
        assert!(!is_job_id("0123456789abcdeg"));
        assert!(!is_job_id(""));
    }

    #[test]
    fn started_job_checks_record_node_and_action() {
        let record = json!({ "ok": true, "job": JOB, "record": { "id": JOB, "node": "n1", "action": "a" } });
        assert_eq!(started_job(&record, "n1", "a").as_deref(), Some(JOB));
        assert_eq!(started_job(&record, "n2", "a"), None);
        assert_eq!(started_job(&record, "n1", "b"), None);
        let other_id = json!({ "ok": true, "job": JOB, "record": { "id": "fedcba9876543210", "node": "n1", "action": "a" } });
        assert_eq!(started_job(&other_id, "n1", "a"), None);
        let not_ok = json!({ "ok": false, "job": JOB, "record": { "id": JOB, "node": "n1", "action": "a" } });
        assert_eq!(started_job(&not_ok, "n1", "a"), None);
        let bad_id = json!({ "ok": true, "job": "short", "node": "n1" });
        assert_eq!(started_job(&bad_id, "n1", "a"), None);
    }

    #[test]
    fn started_job_receipt_hit_must_name_the_node() {
        let hit = json!({ "ok": true, "job": JOB, "node": "n1" });
        assert_eq!(started_job(&hit, "n1", "a").as_deref(), Some(JOB));
        assert_eq!(started_job(&hit, "n2", "a"), None);
        let nameless = json!({ "ok": true, "job": JOB });
        assert_eq!(started_job(&nameless, "n1", "a"), None);
        let wrong_action = json!({ "ok": true, "job": JOB, "node": "n1", "action": "x" });
        assert_eq!(started_job(&wrong_action, "n1", "a"), None);
    }

    #[test]
    fn ticket_is_single_use_and_bound_to_job_and_reach() {
        let jobs = Jobs::new();
        let t = jobs.issue("n1", JOB, "u1", "ann", Reach::Lan, 100);
        assert_eq!(t.len(), 48);
        assert_eq!(jobs.redeem(&t, JOB, Reach::Lan, 101), Some(("u1".into(), "ann".into(), "n1".into())));
        assert_eq!(jobs.redeem(&t, JOB, Reach::Lan, 101), None, "second use");
    }

    #[test]
    fn wrong_job_reach_or_late_redeem_burns_the_ticket() {
        let jobs = Jobs::new();
        let t = jobs.issue("n1", JOB, "u1", "ann", Reach::Lan, 100);
        assert_eq!(jobs.redeem(&t, "fedcba9876543210", Reach::Lan, 101), None);
        assert_eq!(jobs.redeem(&t, JOB, Reach::Lan, 101), None, "burned by the wrong job");
        let t = jobs.issue("n1", JOB, "u1", "ann", Reach::Lan, 100);
        assert_eq!(jobs.redeem(&t, JOB, Reach::Overlay, 101), None);
        assert_eq!(jobs.redeem(&t, JOB, Reach::Lan, 101), None, "burned by the wrong reach");
        let t = jobs.issue("n1", JOB, "u1", "ann", Reach::Lan, 100);
        assert_eq!(jobs.redeem(&t, JOB, Reach::Lan, 100 + TICKET_LIFE), None, "expired exactly at its life");
        let t = jobs.issue("n1", JOB, "u1", "ann", Reach::Lan, 100);
        assert!(jobs.redeem(&t, JOB, Reach::Lan, 100 + TICKET_LIFE - 1).is_some());
    }

    #[test]
    fn issuing_drops_expired_tickets() {
        let jobs = Jobs::new();
        let old = jobs.issue("n1", JOB, "u1", "ann", Reach::Node, 0);
        let _new = jobs.issue("n1", JOB, "u1", "ann", Reach::Node, TICKET_LIFE + 5);
        assert_eq!(jobs.tickets().len(), 1);
        assert_eq!(jobs.redeem(&old, JOB, Reach::Node, 1), None, "swept, not redeemable");
    }

    #[test]
    fn log_audit_is_noted_once_per_user_and_job() {
        let jobs = Jobs::new();
        assert!(jobs.note_log_audited("u1", JOB));
        assert!(!jobs.note_log_audited("u1", JOB));
        assert!(jobs.note_log_audited("u2", JOB));
        assert!(jobs.note_log_audited("u1", "fedcba9876543210"));
    }

    #[test]
    fn log_audit_cache_is_bounded_and_forgets_the_oldest() {
        let jobs = Jobs::new();
        for n in 0..AUDITED_LOG_CAP {
            assert!(jobs.note_log_audited(&format!("u{n}"), JOB));
        }
        assert!(jobs.note_log_audited("extra", JOB));
        let guard = jobs.audited_logs.lock().unwrap();
        assert_eq!(guard.0.len(), AUDITED_LOG_CAP);
        assert_eq!(guard.1.len(), AUDITED_LOG_CAP);
        drop(guard);
        assert!(jobs.note_log_audited("u0", JOB), "the oldest entry was evicted");
        assert!(!jobs.note_log_audited("extra", JOB), "a recent entry stays");
    }
}

