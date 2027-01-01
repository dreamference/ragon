//! Admin mode's Jobs API and live log (ADMIN_UI §5.3, §10.1; tests T10's API cases and T11). No
//! real network beyond loopback, accounts store, job store, runner or home folder: the accounts
//! service is a stand-in, the job board is a table the test fills, the audit is memory. The log
//! socket is opened for real on an ephemeral loopback port.

#![allow(dead_code)]

use std::collections::HashMap;
use std::net::IpAddr;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use ragon_web_server::admin::AuditSink;
use ragon_web_server::admin::Directory;
use ragon_web_server::admin::Fleet;
use ragon_web_server::admin::Interface;
use ragon_web_server::admin::JobBoard;
use ragon_web_server::admin::JobError;
use ragon_web_server::admin::LogChunk;
use ragon_web_server::admin::Keys;
use ragon_web_server::admin::NodeInfo;
use ragon_web_server::admin::RunAnswer;
use ragon_web_server::admin::RunRequest;
use ragon_web_server::admin::Runner;
use ragon_web_server::admin::StepUp;
use ragon_web_server::admin::StepUpFail;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tower::ServiceExt;

const N1: &str = "11111111-1111-4111-8111-111111111111";
const N2: &str = "22222222-2222-4222-8222-222222222222";
const HOST: &str = "127.0.0.1:3100";
const NOT_FOUND: &str = "Not found.\n";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Scratch {
    let dir = PathBuf::from("/tmp").join(format!("lw-adminjobs-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(dir)
}

#[derive(Default)]
struct Memory(Mutex<Vec<Value>>);

impl AuditSink for Memory {
    fn record(&self, line: &Value) {
        self.0.lock().unwrap().push(line.clone());
    }
}

struct Recorder {
    runs: Arc<Mutex<Vec<RunRequest>>>,
    answer: Arc<Mutex<RunAnswer>>,
}

impl Runner for Recorder {
    fn run(&self, request: RunRequest) -> ragon_web_server::admin::Boxed<RunAnswer> {
        self.runs.lock().unwrap().push(request);
        let answer = self.answer.lock().unwrap().clone();
        Box::pin(async move { answer })
    }
}

/// Accepts the token `good` for any request, once per request, and notes what it was asked.
struct Tokens {
    asked: Mutex<Vec<(String, String, String, String)>>,
    password: bool,
}

impl StepUp for Tokens {
    fn has_password(&self, _user_id: &str) -> bool {
        self.password
    }
    fn consume(&self, user_id: &str, action: &str, inputs_hash: &str, node: &str, token: &str) -> Result<(), StepUpFail> {
        self.asked.lock().unwrap().push((user_id.to_string(), action.to_string(), inputs_hash.to_string(), node.to_string()));
        if token == "good" { Ok(()) } else { Err(StepUpFail::Invalid) }
    }
}

struct KeySet(Vec<(&'static str, &'static str)>);

impl Keys for KeySet {
    fn allows(&self, key_name: &str, _user_id: &str, _key_hash: &str, action: &str) -> bool {
        self.0.iter().any(|(key, allowed)| *key == key_name && *allowed == action)
    }
}

struct Roles;

impl Directory for Roles {
    fn role_of(&self, username: &str) -> Option<String> {
        match username {
            "ana" => Some("user".to_string()),
            "boss" => Some("admin".to_string()),
            _ => None,
        }
    }
}

struct Nodes(Vec<NodeInfo>);

impl Fleet for Nodes {
    fn nodes(&self) -> Vec<NodeInfo> {
        self.0.clone()
    }

    fn primary(&self) -> Option<String> {
        self.0.first().map(|node| node.id.clone())
    }
}

struct Env {
    server: Arc<Server>,
    _dir: Scratch,
    users: Arc<Mutex<HashMap<String, Value>>>,
    runs: Arc<Mutex<Vec<RunRequest>>>,
    answer: Arc<Mutex<RunAnswer>>,
    audit: Arc<Memory>,
    tokens: Arc<Tokens>,
}

/// A stand-in accounts service: the caller's identity from `users` by Bearer token, and the pairing
/// queue, whose switch is off once `users` holds `PAIRING_OFF`.
async fn accounts(users: Arc<Mutex<HashMap<String, Value>>>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            let users = users.clone();
            tokio::spawn(async move {
                let field = |head: &str, name: &str| {
                    head.lines().find_map(|line| line.split_once(": ").filter(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.trim().to_string()))
                };
                let (mut buffer, mut head) = (vec![0u8; 8192], String::new());
                // The body may come after the head.
                loop {
                    let n = stream.read(&mut buffer).await.unwrap_or(0);
                    head.push_str(&String::from_utf8_lossy(&buffer[..n]));
                    let body = field(&head, "content-length").and_then(|length| length.parse().ok()).unwrap_or(0);
                    if n == 0 || head.split_once("\r\n\r\n").is_some_and(|(_, sent)| sent.len() >= body) {
                        break;
                    }
                }
                let token = field(&head, "authorization").and_then(|value| value.strip_prefix("Bearer ").map(str::to_string)).unwrap_or_default();
                let found = users.lock().unwrap().get(&token).cloned();
                let (status, body) = match found {
                    Some(profile) if head.starts_with("GET /internal/admin/identity ") => ("200 OK", profile.to_string()),
                    Some(_) if head.contains(" /ragon/v1/nodes/pairing/") && users.lock().unwrap().contains_key(PAIRING_OFF) => {
                        ("404 Not Found", json!({ "error": { "code": "unknown_url", "message": "Node pairing requests are unavailable." } }).to_string())
                    }
                    Some(_) if head.contains(" /ragon/v1/nodes/pairing/") && users.lock().unwrap().contains_key(PAIRING_BROKEN) => ("200 OK", "{}".to_string()),
                    Some(_) if head.starts_with("GET /ragon/v1/nodes/pairing/requests ") => {
                        let row = json!({ "id": PAIRING_ID, "node_id": "attic", "code": "ABCD-EFGH-JKMN-PQRS", "expires": 1600.75 });
                        ("200 OK", json!({ "requests": [row], "overflow": true }).to_string())
                    }
                    Some(_) if head.starts_with("POST /ragon/v1/nodes/pairing/approve ") => {
                        if head.ends_with(&json!({ "id": PAIRING_ID }).to_string()) {
                            ("200 OK", json!({ "id": PAIRING_ID, "status": "approved" }).to_string())
                        } else {
                            ("404 Not Found", json!({ "error": { "code": "approval_refused", "message": "The pairing request was not approved." } }).to_string())
                        }
                    }
                    _ => ("401 Unauthorized", "{}".to_string()),
                };
                let reply = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                let _ = stream.write_all(reply.as_bytes()).await;
            });
        }
    });
    addr
}

/// Session tokens as the page signs them in: JWT-shaped, `aud` = `ragon-web`.
const ANA: &str = "e30.eyJhdWQiOiJyYWdvbi13ZWIifQ.ana";
const BO: &str = "e30.eyJhdWQiOiJyYWdvbi13ZWIifQ.bo";
const CY: &str = "e30.eyJhdWQiOiJyYWdvbi13ZWIifQ.cy";

fn profile(id: &str, name: &str, role: &str) -> Value {
    json!({ "user_id": id, "username": name, "role": role })
}

async fn env(tag: &str, accounts_on: bool, lan_names: &[&str]) -> Env {
    let dir = scratch(tag);
    let users: Arc<Mutex<HashMap<String, Value>>> = Arc::default();
    {
        let mut table = users.lock().unwrap();
        table.insert(ANA.into(), profile("u1", "ana", "admin"));
        table.insert(BO.into(), profile("u2", "bo", "admin"));
        table.insert(CY.into(), profile("u3", "cy", "user"));
    }
    let user_config = (!accounts_on).then(|| {
        let path = dir.0.join("user.toml");
        std::fs::write(&path, "[accounts]\nenabled = false\n").unwrap();
        path
    });
    let config = Config {
        accounts_addr: accounts(users.clone()).await,
        user_config,
        lan_names: lan_names.iter().map(|name| name.to_string()).collect(),
        ..Config::for_test(&dir.0, dir.0.join("home"), 3100)
    };
    let server = Server::new(config).unwrap();
    let runs: Arc<Mutex<Vec<RunRequest>>> = Arc::default();
    let answer = Arc::new(Mutex::new(RunAnswer::Done { result: json!({ "ok": true, "summary": "done" }) }));
    let audit = Arc::new(Memory::default());
    let tokens = Arc::new(Tokens { asked: Mutex::default(), password: true });
    {
        let (runs, answer, audit, tokens) = (runs.clone(), answer.clone(), audit.clone(), tokens.clone());
        server.admin.set_rate_limits(ragon_web_server::admin::ratelimit::Limits { reads: ragon_web_server::admin::ratelimit::Bucket { per_minute: 600_000, burst: 100_000 }, writes: ragon_web_server::admin::ratelimit::Bucket { per_minute: 600_000, burst: 100_000 } });
        server.admin.set_parts(move |parts| {
            parts.runner = Arc::new(Recorder { runs, answer });
            parts.audit = audit;
            parts.step_up = tokens;
            parts.fleet = Arc::new(Nodes(vec![NodeInfo { id: N1.into(), name: "studio".into() }, NodeInfo { id: N2.into(), name: "attic".into() }]));
            parts.directory = Arc::new(Roles);
        });
    }
    Env { server, _dir: dir, users, runs, answer, audit, tokens }
}

/// One request: by default an admin's from the node itself, with the page's own `Origin`.
#[derive(Clone)]
struct Spec {
    method: &'static str,
    path: String,
    token: Option<&'static str>,
    peer: &'static str,
    interface: Option<&'static str>,
    host: &'static str,
    origin: Option<&'static str>,
    content_type: &'static str,
    body: Option<Value>,
    headers: Vec<(&'static str, &'static str)>,
}

impl Spec {
    fn get(path: &str) -> Spec {
        Spec {
            method: "GET",
            path: format!("/api/admin/{path}"),
            token: Some(ANA),
            peer: "127.0.0.1",
            interface: None,
            host: HOST,
            origin: Some("http://127.0.0.1:3100"),
            content_type: "application/json",
            body: None,
            headers: Vec::new(),
        }
    }

    fn post(path: &str, body: Value) -> Spec {
        Spec { method: "POST", body: Some(body), ..Spec::get(path) }
    }

    fn as_token(mut self, token: &'static str) -> Spec {
        self.token = Some(token);
        self
    }

    fn from(mut self, peer: &'static str) -> Spec {
        self.peer = peer;
        self
    }
}

async fn send(env: &Env, spec: &Spec) -> (StatusCode, String) {
    let mut builder = Request::builder().method(spec.method).uri(&spec.path).header(header::HOST, spec.host);
    if let Some(token) = spec.token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some(origin) = spec.origin {
        builder = builder.header(header::ORIGIN, origin);
    }
    for (name, value) in &spec.headers {
        builder = builder.header(*name, *value);
    }
    let body = match &spec.body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, spec.content_type);
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    let mut request = builder.body(body).unwrap();
    request.extensions_mut().insert(ConnectInfo(SocketAddr::new(spec.peer.parse::<IpAddr>().unwrap(), 50000)));
    if let Some(interface) = spec.interface {
        request.extensions_mut().insert(Interface(interface.parse().unwrap()));
    }
    let response = server::router(env.server.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

fn json_of(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or(Value::Null)
}

fn uuid(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}

fn run_body(node: &str, action: &str, inputs: Value, nonce: u32) -> Value {
    confirmed(json!({ "node": node, "action": action, "inputs": inputs, "nonce": uuid(nonce) }))
}

/// `body` with the confirm object `/api/admin/run` checks for a destructive action (the one v1 takes):
/// the action, the node and the target, the operation's target field of the inputs or else the node.
/// A correct confirm on any other action is accepted and ignored.
fn confirmed(mut body: Value) -> Value {
    use ragon_web_server::admin::registry;
    let (node, action) = (body["node"].as_str().unwrap().to_string(), body["action"].as_str().unwrap().to_string());
    let field = registry::OPERATIONS.iter().find(|op| op.binding == registry::Binding::Catalogue && op.id == action).and_then(|op| op.target_field.clone());
    let target = field.and_then(|f| body["inputs"].get(&f).and_then(Value::as_str).map(str::to_string)).unwrap_or_else(|| node.clone());
    body["confirm"] = json!({ "action": action, "nodeId": node, "target": target });
    body
}

/// Python for the fake helpers: `vec_reply(name, node=..., job=..., action=...)` prints a reply of
/// `vectors/admin-job-receipts.json` verbatim, only its node, job or action swapped for the
/// request's. tests/test_admin_exec.py checks the real helper answers every step exactly so.
fn receipt_replies() -> String {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/vectors/admin-job-receipts.json");
    format!(
        r#"
VEC = json.loads(open({path:?}).read())
def vec_reply(name, **subs):
    text = json.dumps(next(s["reply"] for s in VEC["steps"] if s["name"] == name))
    for field, value in subs.items():
        text = text.replace(json.dumps(VEC[field]), json.dumps(value))
    return text
"#
    )
}

fn runs(env: &Env) -> usize {
    env.runs.lock().unwrap().len()
}

fn last_audit(env: &Env) -> Value {
    env.audit.0.lock().unwrap().last().cloned().unwrap_or(Value::Null)
}

use futures::StreamExt;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const JOB1: &str = "aaaaaaaaaaaaaaaa";
const JOB2: &str = "bbbbbbbbbbbbbbbb";
const JOB3: &str = "cccccccccccccccc";

/// A job store in memory: index entries, one log per job, and what was asked of it.
#[derive(Default)]
struct Board {
    entries: Mutex<Vec<Value>>,
    logs: Mutex<HashMap<String, (Vec<String>, bool)>>,
    cancelled: Mutex<Vec<(String, String, String)>>,
    refuse_cancel: Mutex<Option<String>>,
    /// The state a cancel answers when set (a unit that still stops); `cancelled` otherwise.
    cancel_state: Mutex<Option<String>>,
    down: Mutex<bool>,
    /// The request ID asked about already names a job start.
    id_taken: Mutex<bool>,
    bundle: Mutex<Option<ragon_web_server::admin::BundleDownload>>,
}

impl JobBoard for Board {
    fn allow_cancel(&self, _request_key: &str) -> ragon_web_server::admin::Boxed<Result<(), JobError>> {
        let taken = *self.id_taken.lock().unwrap();
        Box::pin(async move { if taken { Err(JobError::Refused("used".into())) } else { Ok(()) } })
    }

    fn recovers_group_locks(&self) -> bool { true }

    fn bundle(&self, _node: Option<&str>, _id: &str, caller_id: &str, _caller_name: &str) -> ragon_web_server::admin::Boxed<Result<ragon_web_server::admin::BundleDownload, ragon_web_server::admin::BundleError>> {
        let found = if caller_id == "u1" {
            self.bundle.lock().unwrap().clone().ok_or(ragon_web_server::admin::BundleError::Missing)
        } else {
            Err(ragon_web_server::admin::BundleError::Forbidden("another admin"))
        };
        Box::pin(async move { found })
    }

    fn list(&self, node: Option<&str>) -> ragon_web_server::admin::Boxed<Result<Vec<Value>, JobError>> {
        let down = *self.down.lock().unwrap();
        let node = node.map(str::to_string);
        let all: Vec<Value> = self.entries.lock().unwrap().iter().filter(|e| node.as_deref().is_none_or(|n| e["node"] == n)).cloned().collect();
        Box::pin(async move { if down { Err(JobError::Unavailable) } else { Ok(all) } })
    }
    fn job(&self, id: &str) -> ragon_web_server::admin::Boxed<Result<Value, JobError>> {
        let found = self.entries.lock().unwrap().iter().find(|e| e["id"] == id).cloned();
        Box::pin(async move { found.ok_or(JobError::Missing) })
    }
    fn cancel(&self, node: &str, id: &str, by_id: &str, by_name: &str) -> ragon_web_server::admin::Boxed<Result<Value, JobError>> {
        if let Some(reason) = self.refuse_cancel.lock().unwrap().clone() {
            return Box::pin(async move { Err(JobError::Refused(reason)) });
        }
        self.cancelled.lock().unwrap().push((id.to_string(), by_id.to_string(), by_name.to_string()));
        let state = self.cancel_state.lock().unwrap().clone().unwrap_or_else(|| "cancelled".into());
        let mut entries = self.entries.lock().unwrap();
        let found = entries.iter_mut().find(|e| e["id"] == id && e["node"] == node).map(|e| {
            e["state"] = json!(state);
            e.clone()
        });
        Box::pin(async move { found.ok_or(JobError::Missing) })
    }
    fn log(&self, node: &str, id: &str, from: usize) -> ragon_web_server::admin::Boxed<Result<LogChunk, JobError>> {
        if !self.entries.lock().unwrap().iter().any(|e| e["id"] == id && e["node"] == node) {
            return Box::pin(async { Err(JobError::Missing) });
        }
        let found = self.logs.lock().unwrap().get(id).cloned();
        Box::pin(async move {
            let (lines, ended) = found.ok_or(JobError::Missing)?;
            // Like the runner and the member read: an offset past the end starts over.
            let from = if from <= lines.len() { from } else { 0 };
            Ok(LogChunk { lines: lines.into_iter().skip(from).collect(), ended })
        })
    }
}

fn entry(id: &str, node: &str, action: &str, state: &str, started: &str) -> Value {
    json!({ "id": id, "node": node, "action": action, "admin": "ana", "started": started, "ended": null, "state": state })
}

async fn with_board(tag: &str) -> (Env, Arc<Board>) {
    let env = env(tag, true, &[]).await;
    let board = Arc::new(Board::default());
    board.entries.lock().unwrap().extend([
        entry(JOB1, N1, "models.download", "done", "2026-12-01T10:00:00Z"),
        entry(JOB2, N1, "update.run", "running", "2026-12-01T09:00:00Z"),
        entry(JOB3, N2, "image.build", "failed", "2026-12-02T10:00:00Z"),
    ]);
    env.server.admin.jobs.set_board(board.clone());
    env.server.admin.jobs.set_poll(std::time::Duration::from_millis(20));
    (env, board)
}

fn ids(body: &str) -> Vec<String> {
    json_of(body)["jobs"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().to_string()).collect()
}

// T10: the API cases.

/// The change lock of the first node, as the page reads it.
async fn held(env: &Env) -> Value {
    json_of(&send(env, &Spec::get("nodes")).await.1)["nodes"][0]["lock"].clone()
}

#[tokio::test]
async fn jobs_list_running_first_then_history_newest_first_and_filter_by_node_and_state() {
    let (env, _board) = with_board("list").await;
    let (status, body) = send(&env, &Spec::get("jobs")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids(&body), [JOB2, JOB3, JOB1]);
    assert_eq!(ids(&send(&env, &Spec::get(&format!("jobs?node={N2}"))).await.1), [JOB3]);
    assert_eq!(ids(&send(&env, &Spec::get("jobs?state=running")).await.1), [JOB2]);
    assert_eq!(ids(&send(&env, &Spec::get("jobs?state=ended")).await.1), [JOB3, JOB1]);
    // A value the catalogue does not allow is a bad request.
    assert_eq!(send(&env, &Spec::get("jobs?state=sideways")).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(send(&env, &Spec::get("jobs?node=not-a-node")).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn one_job_is_read_by_id_and_an_unknown_one_is_a_404_with_a_sentence() {
    let (env, _board) = with_board("one").await;
    let (status, body) = send(&env, &Spec::get(&format!("job?job={JOB1}"))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_of(&body)["job"]["action"], "models.download");
    let (status, body) = send(&env, &Spec::get("job?job=dddddddddddddddd")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(json_of(&body)["error"].as_str().unwrap().contains("No such job"));
    assert_eq!(send(&env, &Spec::get("job?job=../etc")).await.0, StatusCode::BAD_REQUEST);
}

#[cfg(unix)]
#[tokio::test]
async fn backup_detail_passes_only_the_admitted_caller_to_the_status_reader() {
    use std::os::unix::fs::PermissionsExt;

    // 1. With NoBoard connected, `GET job` stays 501 even if a backup reader is configured.
    let noboard = env("backup-detail-noboard", true, &[]).await;
    let unused_reader = noboard._dir.0.join("unused-reader");
    std::fs::write(&unused_reader, "#!/bin/sh\ntouch \"$0.ran\"\nexit 1\n").unwrap();
    std::fs::set_permissions(&unused_reader, std::fs::Permissions::from_mode(0o700)).unwrap();
    noboard.server.admin.jobs.set_backup_reader(unused_reader.clone());
    assert_eq!(send(&noboard, &Spec::get(&format!("job?job={JOB1}"))).await.0, StatusCode::NOT_IMPLEMENTED);
    assert!(!unused_reader.with_extension("ran").exists());

    // 2. With LocalRuntime installed, the reader spawns through `LocalRuntime::command()`
    //    (inheriting HOME and cwd) and runs only for `unknown` member `backup.now` entries.
    let env = env("backup-detail", true, &[]).await;
    let home = env._dir.0.join("rt-home");
    let config = home.join(".config/dreamference");
    let bin = home.join(".local/bin");
    let store = home.join("sim");
    std::fs::create_dir_all(config.join("nodes")).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(config.join("node-id"), N1).unwrap();
    std::fs::write(config.join("node-advertise.json"), r#"{"name":"Primary","auth":"primary"}"#).unwrap();
    std::fs::write(
        config.join(format!("nodes/{N2}.json")),
        json!({ "node": N2, "name": "Member", "user": "sample" }).to_string(),
    )
    .unwrap();

    let non_backup_unknown = "1111111111111111";
    let mode_file = store.join("mode");
    std::fs::write(&mode_file, "valid").unwrap();
    let admin = bin.join("ragon-admin");
    std::fs::write(
        &admin,
        format!(
            r#"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path

store = Path({store:?})
expected_home = Path({home:?}).resolve()
req = json.loads(sys.stdin.read())
starter = {{"id": "u1", "username": "ana"}}
unknown_backup = {{
    "id": {JOB1:?}, "node": {N2:?}, "action": "backup.now", "admin": starter,
    "started": "2026-12-05T01:00:00Z", "ended": None, "state": "queued", "unknown": True,
}}
local_backup = {{
    "id": {JOB2:?}, "node": {N1:?}, "action": "backup.now", "admin": starter,
    "started": "2026-12-05T01:01:00Z", "ended": "2026-12-05T01:02:00Z", "state": "done",
}}
terminal_member = {{
    "id": {JOB3:?}, "node": {N2:?}, "action": "backup.now", "admin": starter,
    "started": "2026-12-05T01:03:00Z", "ended": "2026-12-05T01:04:00Z", "state": "done",
}}
unknown_other = {{
    "id": {non_backup_unknown:?}, "node": {N2:?}, "action": "server.stop", "admin": starter,
    "started": "2026-12-05T01:05:00Z", "ended": None, "state": "running", "unknown": True,
}}

if sys.argv[1:] == ["node", "admin-hop"]:
    if req.get("op") == "resolve":
        print("null")
        sys.exit(0)
    sys.exit(1)

if sys.argv[1:] == ["admin-exec"]:
    op = req.get("op")
    job = req.get("job")
    if op == "job.status" and "admin" in req:
        assert Path(os.environ.get("HOME", "")).resolve() == expected_home
        assert Path.cwd().resolve() == expected_home
        with (store / "reader-calls.jsonl").open("a") as log:
            log.write(json.dumps(req) + "\n")
        mode = (store / "mode").read_text().strip()
        if mode == "bad-id":
            rec = {{"id": {JOB2:?}, "node": {N2:?}, "action": "backup.now", "state": "done"}}
        elif mode == "bad-action":
            rec = {{"id": {JOB1:?}, "node": {N2:?}, "action": "server.stop", "state": "done"}}
        elif mode == "bad-node":
            rec = {{"id": {JOB1:?}, "node": {N1:?}, "action": "backup.now", "state": "done"}}
        else:
            rec = {{
                "id": {JOB1:?}, "node": {N2:?}, "action": "backup.now", "state": "done",
                "result": {{"ok": True, "once": {{"secret": "hide"}}}},
            }}
        print(json.dumps({{"ok": True, "record": rec}}))
        sys.exit(0)
    if op == "job.status":
        if job == {JOB2:?}:
            print(json.dumps({{"ok": True, "local": True, "record": local_backup}}))
        elif job == {JOB1:?}:
            print(json.dumps({{"ok": True, "local": False, "memberNode": {N2:?}, "entry": unknown_backup}}))
        elif job in ({JOB3:?}, {non_backup_unknown:?}):
            print(json.dumps({{"ok": True, "local": False, "memberNode": {N2:?}}}))
        else:
            print(json.dumps({{"ok": False, "local": False, "refused": "no_job"}}))
        sys.exit(0)
    if op == "job.unknown":
        entry = terminal_member if job == {JOB3:?} else unknown_other
        print(json.dumps({{"ok": True, "node": {N2:?}, "job": job, "entry": entry}}))
        sys.exit(0)
sys.exit(1)
"#,
        ),
    )
    .unwrap();
    std::fs::set_permissions(&admin, std::fs::Permissions::from_mode(0o700)).unwrap();
    ragon_web_server::admin::runtime::install(&env.server, &home);

    let reader_calls = || {
        std::fs::read_to_string(store.join("reader-calls.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(json_of)
            .collect::<Vec<_>>()
    };

    let get_unknown = Spec::get(&format!("job?job={JOB1}"));
    assert_eq!(send(&env, &get_unknown.clone().as_token(CY)).await.0, StatusCode::NOT_FOUND);
    assert_eq!(send(&env, &Spec::get("job?job=dddddddddddddddd")).await.0, StatusCode::NOT_FOUND);
    assert_eq!(send(&env, &Spec::get(&format!("job?job={JOB2}"))).await.0, StatusCode::OK);
    let (term_status, term_body) = send(&env, &Spec::get(&format!("job?job={JOB3}"))).await;
    assert_eq!(term_status, StatusCode::OK);
    assert_eq!(json_of(&term_body)["job"]["state"], "done");
    assert_eq!(send(&env, &Spec::get(&format!("job?job={non_backup_unknown}"))).await.0, StatusCode::BAD_GATEWAY);
    assert!(reader_calls().is_empty(), "reader must only run for unknown member backup.now entries");

    for bad_mode in ["bad-id", "bad-action", "bad-node"] {
        std::fs::write(&mode_file, bad_mode).unwrap();
        assert_eq!(send(&env, &get_unknown).await.0, StatusCode::BAD_GATEWAY, "{bad_mode}");
    }

    std::fs::write(&mode_file, "valid").unwrap();
    let (status, body) = send(&env, &get_unknown).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let job = json_of(&body)["job"].clone();
    assert_eq!(job["state"], "done");
    assert!(job["result"].get("once").is_none());
    let calls = reader_calls();
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[3], json!({"op":"job.status","job":JOB1,"admin":{"id":"u1","username":"ana"}}));
}

#[tokio::test]
async fn with_no_job_store_connected_every_job_route_says_not_available_yet() {
    let env = env("noboard", true, &[]).await;
    assert_eq!(send(&env, &Spec::get("jobs")).await.0, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(send(&env, &Spec::get(&format!("job?job={JOB1}"))).await.0, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(send(&env, &Spec::post("logTicket", json!({ "job": JOB1 }))).await.0, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(send(&env, &Spec::post("cancel", json!({ "job": JOB1, "nonce": uuid(1) }))).await.0, StatusCode::NOT_IMPLEMENTED);
}

const PAIRING_ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PAIRING_OFF: &str = "pairing-off";
const PAIRING_BROKEN: &str = "pairing-broken";

#[tokio::test]
async fn an_admin_reads_and_approves_node_pairing_requests_on_the_primary() {
    let env = env("pairing", true, &[]).await;
    let queue = format!("v1/nodes/{N1}/pairing-requests");
    let (status, body) = send(&env, &Spec::get(&queue)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let row = json!({ "id": PAIRING_ID, "nodeId": "attic", "code": "ABCD-EFGH-JKMN-PQRS", "expires": 1600 });
    assert_eq!(json_of(&body), json!({ "items": [row], "nextPageToken": null, "overflow": true }));

    let approve = Spec::post(&format!("{queue}/{PAIRING_ID}:approve"), json!({}));
    let (status, body) = send(&env, &approve).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(json_of(&body), json!({ "id": PAIRING_ID, "status": "approved" }));
    let line = env.audit.0.lock().unwrap().last().cloned().unwrap();
    assert_eq!((&line["action"], &line["result"]), (&json!("approvePairing"), &json!("ok")), "{line}");
    assert_eq!(line["inputs"]["id"], PAIRING_ID, "{line}");

    // A request that expired or was decided keeps the service's own code; a malformed one never leaves.
    let stale = Spec::post(&format!("{queue}/{}:approve", "b".repeat(32)), json!({}));
    let (status, body) = send(&env, &stale).await;
    assert_eq!((status, &json_of(&body)["error"]["code"]), (StatusCode::NOT_FOUND, &json!("approval_refused")), "{body}");
    for refused in [Spec::post(&format!("{queue}/ABCD:approve"), json!({})), Spec::post(&format!("{queue}/{PAIRING_ID}:approve"), json!({ "code": "x" }))] {
        assert_eq!(send(&env, &refused).await.0, StatusCode::BAD_REQUEST);
    }
    // Only an admin, and only on the node that holds the queue.
    for spec in [Spec::get(&queue), approve.clone()] {
        assert_eq!(send(&env, &spec.as_token(CY)).await, (StatusCode::NOT_FOUND, NOT_FOUND.to_string()));
    }
    let member = Spec::get(&format!("v1/nodes/{N2}/pairing-requests"));
    assert_eq!(send(&env, &member).await.0, StatusCode::FORBIDDEN);
    // A queue that could not be read is a failed line. The switch off: both routes say so as the
    // service does, the dashboard's read leaves no line and a refused approval keeps its own.
    let lines = || env.audit.0.lock().unwrap().iter().map(|line| (line["action"].clone(), line["result"].clone())).collect::<Vec<_>>();
    let before = lines();
    env.users.lock().unwrap().insert(PAIRING_BROKEN.into(), json!({}));
    assert_eq!(send(&env, &Spec::get(&queue)).await.0, StatusCode::BAD_GATEWAY);
    assert_eq!(lines()[before.len()..], [(json!("pairingRequests"), json!("failed"))]);
    env.users.lock().unwrap().insert(PAIRING_OFF.into(), json!({}));
    for (spec, added) in [(Spec::get(&queue), vec![]), (approve, vec![(json!("approvePairing"), json!("failed"))])] {
        let before = lines();
        let (status, body) = send(&env, &spec).await;
        assert_eq!((status, &json_of(&body)["error"]["code"]), (StatusCode::NOT_FOUND, &json!("unknown_url")), "{body}");
        assert_eq!(lines()[before.len()..], added);
    }
}

#[tokio::test]
async fn job_routes_sit_behind_the_admin_checks_and_a_key_reaches_none_of_them() {
    let (env, board) = with_board("checks").await;
    for spec in [Spec::get("jobs"), Spec::get(&format!("job?job={JOB1}")), Spec::post("logTicket", json!({ "job": JOB1 })), Spec::post("cancel", json!({ "job": JOB1, "nonce": uuid(2) }))] {
        let (status, body) = send(&env, &spec.clone().as_token(CY)).await;
        assert_eq!((status, body.as_str()), (StatusCode::NOT_FOUND, NOT_FOUND), "{}", spec.path);
        let mut other = spec.clone();
        other.origin = Some("http://evil.example");
        assert_eq!(send(&env, &other).await.0, StatusCode::FORBIDDEN, "{}", spec.path);
    }
    let mut wrong_type = Spec::post("cancel", json!({ "job": JOB1, "nonce": uuid(3) }));
    wrong_type.content_type = "text/plain";
    assert_eq!(send(&env, &wrong_type).await.0, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert!(board.cancelled.lock().unwrap().is_empty(), "nothing was cancelled by a refused request");
}

#[tokio::test]
async fn cancel_stops_the_job_lets_go_of_the_lock_and_a_repeated_nonce_gets_the_first_answer() {
    let (env, board) = with_board("cancel").await;
    *env.answer.lock().unwrap() = RunAnswer::Started { job: JOB2.into(), member: true };
    let run = send(&env, &Spec::post("run", run_body(N1, "node.add", json!({}), 10))).await;
    assert_eq!(run.0, StatusCode::ACCEPTED, "{}", run.1);
    assert_eq!(held(&env).await["action"], "node.add", "the running job holds its node's lock");
    let (status, body) = send(&env, &Spec::post("cancel", json!({ "job": JOB2, "nonce": uuid(11) }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(json_of(&body)["state"], "cancelled");
    assert!(held(&env).await.is_null(), "a cancelled job lets go of the lock");
    assert_eq!(board.cancelled.lock().unwrap().as_slice(), [(JOB2.to_string(), "u1".to_string(), "ana".to_string())]);
    let (status, again) = send(&env, &Spec::post("cancel", json!({ "job": JOB2, "nonce": uuid(11) }))).await;
    assert_eq!((status, json_of(&again)), (StatusCode::OK, json_of(&body)));
    assert_eq!(board.cancelled.lock().unwrap().len(), 1, "a repeated nonce does not cancel twice");
    let line = last_audit(&env);
    assert_eq!((line["action"].as_str(), line["job"].as_str(), line["user"].as_str()), (Some("admin/cancel"), Some(JOB2), Some("ana")));
}

#[tokio::test]
async fn a_job_that_must_not_stop_half_way_answers_409_with_the_boards_sentence() {
    let (env, board) = with_board("nocancel").await;
    *board.refuse_cancel.lock().unwrap() = Some("account import must not stop half-way and has no cancel".into());
    let (status, body) = send(&env, &Spec::post("cancel", json!({ "job": JOB2, "nonce": uuid(20) }))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(json_of(&body)["error"].as_str().unwrap().contains("no cancel"));
    // The nonce was not spent by a refusal: the same one can be tried again.
    *board.refuse_cancel.lock().unwrap() = None;
    assert_eq!(send(&env, &Spec::post("cancel", json!({ "job": JOB2, "nonce": uuid(20) }))).await.0, StatusCode::OK);
    assert_eq!(send(&env, &Spec::post("cancel", json!({ "job": "dddddddddddddddd", "nonce": uuid(21) }))).await.0, StatusCode::NOT_FOUND);
    assert_eq!(send(&env, &Spec::post("cancel", json!({ "job": JOB2 }))).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_cancel_that_has_not_ended_the_job_keeps_its_lock_until_a_read_sees_the_end() {
    let (env, board) = with_board("cancel-stopping").await;
    *env.answer.lock().unwrap() = RunAnswer::Started { job: JOB2.into(), member: true };
    assert_eq!(send(&env, &Spec::post("run", run_body(N1, "node.add", json!({}), 30))).await.0, StatusCode::ACCEPTED);
    *board.cancel_state.lock().unwrap() = Some("running".into());
    let (status, body) = send(&env, &Spec::post("cancel", json!({ "job": JOB2, "nonce": uuid(31) }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(held(&env).await["action"], "node.add", "the unit still stops: the job keeps its node");
    board.entries.lock().unwrap().iter_mut().find(|e| e["id"] == JOB2).unwrap()["state"] = json!("cancelled");
    assert_eq!(send(&env, &Spec::get(&format!("job?job={JOB2}"))).await.0, StatusCode::OK);
    assert!(held(&env).await.is_null(), "the read that sees the end lets it go");
}

// The group lock of a move of the primary (ADMIN_UI §4.5, §5.2; rows A30-F1, A30-F2).

const MOVE: &str = "dddddddddddddddd";
const N3: &str = "33333333-3333-4333-8333-333333333333";

/// Who holds a node's change lock, as the page reads it.
async fn lock_of(env: &Env, node: &str) -> Value {
    let nodes = json_of(&send(env, &Spec::get("nodes")).await.1);
    nodes["nodes"].as_array().unwrap().iter().find(|each| each["id"] == node).map(|each| each["lock"].clone()).unwrap_or(Value::Null)
}

fn move_body(nonce: u32) -> Value {
    confirmed(json!({ "node": N1, "action": "node.primary", "inputs": { "primaryId": N2 }, "nonce": uuid(nonce), "stepUp": "good" }))
}

#[tokio::test]
async fn a_move_of_the_primary_is_refused_while_no_board_reads_member_jobs_to_their_end() {
    let env = env("move-no-board", true, &[]).await;
    *env.answer.lock().unwrap() = RunAnswer::Started { job: MOVE.into(), member: true };
    let (status, body) = send(&env, &Spec::post("run", move_body(1))).await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body}");
    assert_eq!(runs(&env), 0, "nothing was sent");
    assert!(lock_of(&env, N1).await.is_null() && lock_of(&env, N2).await.is_null(), "no lock was taken");
    assert_eq!(last_audit(&env)["result"], "refused: group lock needs a job board");
    assert!(env.tokens.asked.lock().unwrap().is_empty(), "the step-up was not spent");
    // Pinning a node (`self`) is no move: it takes its own node's lock only, as before.
    *env.answer.lock().unwrap() = RunAnswer::Done { result: json!({ "ok": true }) };
    let pin = confirmed(json!({ "node": N1, "action": "node.primary", "inputs": { "self": true }, "nonce": uuid(2), "stepUp": "good" }));
    assert_eq!(send(&env, &Spec::post("run", pin)).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_move_of_the_primary_takes_every_node_or_none_and_holds_them_to_the_jobs_end() {
    let (env, board) = with_board("move-group").await;
    board.entries.lock().unwrap().clear();
    // Another admin's job holds N2: the move takes nothing and names it.
    *env.answer.lock().unwrap() = RunAnswer::Started { job: JOB3.into(), member: true };
    assert_eq!(send(&env, &Spec::post("run", run_body(N2, "chat.stop", json!({}), 1)).as_token(BO)).await.0, StatusCode::ACCEPTED);
    *env.answer.lock().unwrap() = RunAnswer::Started { job: MOVE.into(), member: true };
    let (status, body) = send(&env, &Spec::post("run", move_body(2))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(json_of(&body)["holder"]["action"], "chat.stop");
    assert!(lock_of(&env, N1).await.is_null(), "all or none: N1 was not taken");
    assert_eq!(runs(&env), 1);
    board.entries.lock().unwrap().push(entry(JOB3, N2, "chat.stop", "done", "2026-12-04T10:00:00Z"));
    assert_eq!(send(&env, &Spec::get("jobs")).await.0, StatusCode::OK);
    assert!(lock_of(&env, N2).await.is_null());

    for (round, end) in ["done", "failed", "cancelled", "interrupted"].into_iter().enumerate() {
        let job = format!("{:x}", 0xd0u64 + round as u64).repeat(8);
        *env.answer.lock().unwrap() = RunAnswer::Started { job: job.clone(), member: true };
        let nonce = 10 + 10 * round as u32;
        let (status, body) = send(&env, &Spec::post("run", move_body(nonce))).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        for node in [N1, N2] {
            assert_eq!(lock_of(&env, node).await["action"], "node.primary", "the move holds {node}");
        }
        // Not an end: a running or unreadable job, a board that is down, a state nobody knows,
        // and an end read from a node the move does not hold, all keep every lock.
        board.entries.lock().unwrap().retain(|e| e["id"] != job.as_str());
        for state in ["queued", "running", "unknown", "paused", ""] {
            board.entries.lock().unwrap().push(entry(&job, N2, "node.primary", state, "2026-12-04T11:00:00Z"));
            send(&env, &Spec::get("jobs")).await;
            send(&env, &Spec::get(&format!("job?job={job}"))).await;
            board.entries.lock().unwrap().retain(|e| e["id"] != job.as_str());
        }
        board.entries.lock().unwrap().push(json!({ "id": job, "node": N2, "action": "node.primary" }));
        send(&env, &Spec::get("jobs")).await;
        board.entries.lock().unwrap().clear();
        board.entries.lock().unwrap().push(entry(&job, N3, "node.primary", end, "2026-12-04T11:00:00Z"));
        send(&env, &Spec::get("jobs")).await;
        *board.down.lock().unwrap() = true;
        assert_eq!(send(&env, &Spec::get("jobs")).await.0, StatusCode::NOT_IMPLEMENTED);
        *board.down.lock().unwrap() = false;
        for node in [N1, N2] {
            assert_eq!(lock_of(&env, node).await["action"], "node.primary", "{end}: {node} is still held");
        }
        // A second admin is refused on any node of the group while the move runs.
        *env.answer.lock().unwrap() = RunAnswer::Done { result: json!({ "ok": true }) };
        let busy = send(&env, &Spec::post("run", run_body(N2, "chat.start", json!({}), nonce + 1)).as_token(BO)).await;
        assert_eq!(busy.0, StatusCode::CONFLICT, "{}", busy.1);
        // The end, read from a node of the move, lets every node go at once.
        board.entries.lock().unwrap().clear();
        board.entries.lock().unwrap().push(entry(&job, N2, "node.primary", end, "2026-12-04T11:00:00Z"));
        send(&env, &Spec::get("jobs")).await;
        for node in [N1, N2] {
            assert!(lock_of(&env, node).await.is_null(), "{end}: {node} is free");
        }
        board.entries.lock().unwrap().clear();
    }
}

// T11: the live log.

async fn ticket_for(env: &Env, token: &'static str, job: &str) -> String {
    let (status, body) = send(env, &Spec::post("logTicket", json!({ "job": job })).as_token(token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ticket = json_of(&body)["ticket"].as_str().unwrap().to_string();
    assert!(ticket.len() >= 32);
    ticket
}

/// Serves the router on loopback; the socket tests dial it.
async fn serve(env: &Env) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = server::router(env.server.clone()).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    port
}

type Socket = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

/// Opens the log socket as a page would; `Err` carries the refusal's status.
async fn open(port: u16, job: &str, query: &str, origin: Option<&str>) -> Result<Socket, u16> {
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut request = format!("ws://127.0.0.1:{port}/api/admin/jobs/{job}/log?{query}").into_client_request().unwrap();
    request.headers_mut().insert("Host", HOST.parse().unwrap());
    if let Some(origin) = origin {
        request.headers_mut().insert("Origin", origin.parse().unwrap());
    }
    match tokio_tungstenite::client_async(request, stream).await {
        Ok((socket, _)) => Ok(socket),
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => Err(response.status().as_u16()),
        Err(other) => panic!("{other}"),
    }
}

const OWN: &str = "http://127.0.0.1:3100";

async fn lines(socket: &mut Socket) -> Vec<String> {
    let mut seen = Vec::new();
    while let Some(Ok(frame)) = socket.next().await {
        match frame {
            Message::Text(line) => seen.push(line.as_str().to_string()),
            Message::Close(_) => break,
            _ => {}
        }
    }
    seen
}

fn put_log(board: &Board, job: &str, lines: &[&str], ended: bool) {
    board.logs.lock().unwrap().insert(job.to_string(), (lines.iter().map(|l| l.to_string()).collect(), ended));
}

#[tokio::test]
async fn a_log_ticket_cannot_follow_an_id_rebound_to_another_node() {
    let (env, board) = with_board("log-owner").await;
    let port = serve(&env).await;
    let ticket = ticket_for(&env, ANA, JOB1).await;
    board.entries.lock().unwrap().iter_mut().find(|job| job["id"] == JOB1).unwrap()["node"] = json!(N2);
    put_log(&board, JOB1, &["another member's log"], true);
    let mut socket = open(port, JOB1, &format!("ticket={ticket}"), Some(OWN)).await.unwrap();
    assert!(lines(&mut socket).await.is_empty());
}

#[tokio::test]
async fn a_ticket_opens_the_log_once_and_a_page_resumes_from_the_last_line_it_has() {
    let (env, board) = with_board("log").await;
    put_log(&board, JOB1, &["one", "two", "three"], true);
    let port = serve(&env).await;
    let ticket = ticket_for(&env, ANA, JOB1).await;
    let mut socket = open(port, JOB1, &format!("ticket={ticket}"), Some(OWN)).await.unwrap();
    assert_eq!(lines(&mut socket).await, ["one", "two", "three"]);
    // Single use: the same ticket does not open a second socket.
    assert_eq!(open(port, JOB1, &format!("ticket={ticket}"), Some(OWN)).await.err(), Some(404));
    // A reopened page asks for a new ticket and names the line it has.
    let ticket = ticket_for(&env, ANA, JOB1).await;
    let mut socket = open(port, JOB1, &format!("ticket={ticket}&from=2"), Some(OWN)).await.unwrap();
    assert_eq!(lines(&mut socket).await, ["three"]);
}

#[tokio::test]
async fn a_running_jobs_log_is_followed_until_it_ends() {
    let (env, board) = with_board("follow").await;
    put_log(&board, JOB2, &["start"], false);
    let port = serve(&env).await;
    let ticket = ticket_for(&env, ANA, JOB2).await;
    let mut socket = open(port, JOB2, &format!("ticket={ticket}"), Some(OWN)).await.unwrap();
    let first = socket.next().await.unwrap().unwrap();
    assert_eq!(first.into_text().unwrap().as_str(), "start");
    put_log(&board, JOB2, &["start", "middle", "end"], true);
    assert_eq!(lines(&mut socket).await, ["middle", "end"]);
}

#[tokio::test]
async fn a_ticket_is_bound_to_its_job_and_one_try_spends_it() {
    let (env, board) = with_board("bound").await;
    put_log(&board, JOB1, &["a"], true);
    put_log(&board, JOB2, &["b"], true);
    let port = serve(&env).await;
    let ticket = ticket_for(&env, ANA, JOB1).await;
    assert_eq!(open(port, JOB2, &format!("ticket={ticket}"), Some(OWN)).await.err(), Some(404));
    assert_eq!(open(port, JOB1, &format!("ticket={ticket}"), Some(OWN)).await.err(), Some(404), "the wrong-job try spent it");
    // No ticket, an empty one and a made-up one: the same 404.
    for query in ["", "ticket=", "ticket=0000"] {
        assert_eq!(open(port, JOB1, query, Some(OWN)).await.err(), Some(404), "{query}");
    }
    // A ticket for a job the board does not know is never handed out.
    let (status, _) = send(&env, &Spec::post("logTicket", json!({ "job": "dddddddddddddddd" }))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_ticket_is_bound_to_the_user_it_was_handed_to() {
    let (env, board) = with_board("user").await;
    put_log(&board, JOB1, &["a"], true);
    let port = serve(&env).await;
    let ticket = ticket_for(&env, BO, JOB1).await;
    let mut socket = open(port, JOB1, &format!("ticket={ticket}"), Some(OWN)).await.unwrap();
    assert_eq!(lines(&mut socket).await, ["a"]);
    // The audit names the user the ticket was handed to, not anyone who presents it.
    let opened = env.audit.0.lock().unwrap().iter().find(|l| l["action"] == "admin/log").cloned().unwrap();
    assert_eq!((opened["user"].as_str(), opened["userId"].as_str(), opened["job"].as_str()), (Some("bo"), Some("u2"), Some(JOB1)));
    // A user who is not an admin never gets one.
    let (status, body) = send(&env, &Spec::post("logTicket", json!({ "job": JOB1 })).as_token(CY)).await;
    assert_eq!((status, body.as_str()), (StatusCode::NOT_FOUND, NOT_FOUND));
}

#[tokio::test]
async fn a_ticket_lasts_sixty_seconds() {
    let (env, board) = with_board("expiry").await;
    put_log(&board, JOB1, &["a"], true);
    let port = serve(&env).await;
    let early = ticket_for(&env, ANA, JOB1).await;
    let late = ticket_for(&env, ANA, JOB1).await;
    // The clock runs on with the real one: leave a busy machine some seconds before the limit.
    env.server.admin.clock.advance(45);
    assert!(open(port, JOB1, &format!("ticket={early}"), Some(OWN)).await.is_ok());
    env.server.admin.clock.advance(16);
    assert_eq!(open(port, JOB1, &format!("ticket={late}"), Some(OWN)).await.err(), Some(404));
}

#[tokio::test]
async fn the_socket_checks_origin_and_another_site_cannot_spend_the_ticket() {
    let (env, board) = with_board("origin").await;
    put_log(&board, JOB1, &["a"], true);
    let port = serve(&env).await;
    let ticket = ticket_for(&env, ANA, JOB1).await;
    for origin in [None, Some("http://evil.example"), Some("http://127.0.0.1:9999"), Some("null")] {
        assert_eq!(open(port, JOB1, &format!("ticket={ticket}"), origin).await.err(), Some(404), "{origin:?}");
    }
    // The refused tries did not spend it: the page's own origin still opens the socket.
    assert!(open(port, JOB1, &format!("ticket={ticket}"), Some(OWN)).await.is_ok());
    // The desktop main process's origin is the page's own.
    let ticket = ticket_for(&env, ANA, JOB1).await;
    assert!(open(port, JOB1, &format!("ticket={ticket}"), Some("app://ragon")).await.is_ok());
    // A path that is no job id is an unknown path.
    assert_eq!(open(port, "not-a-job", &format!("ticket={ticket}"), Some(OWN)).await.err(), Some(404));
}

// Gate rows (review-adm-A19 findings 1-3).

#[tokio::test]
async fn a_job_of_a_no_cancel_action_is_refused_before_the_board_is_asked_and_the_nonce_is_kept() {
    let (env, board) = with_board("gate-nocancel").await;
    let named = ragon_web_server::admin::NO_CANCEL;
    assert_eq!(named, ["forge.restore", "node.user.import", "node.migrate", "fleet.import", "backup.restore"]);
    for (n, action) in named.iter().enumerate() {
        let id = format!("{:016x}", 0xe0 + n);
        board.entries.lock().unwrap().push(entry(&id, N1, action, "running", "2026-12-02T11:00:00Z"));
        let (status, body) = send(&env, &Spec::post("cancel", json!({ "job": id, "nonce": uuid(40 + n as u32) }))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{action}: {body}");
        assert_eq!(last_audit(&env)["result"], "refused: no cancel");
    }
    // A job whose record names no action cannot be told apart: refused too (fail closed).
    board.entries.lock().unwrap().push(json!({ "id": "eeeeeeeeeeeeeeee", "node": N1, "state": "running" }));
    assert_eq!(send(&env, &Spec::post("cancel", json!({ "job": "eeeeeeeeeeeeeeee", "nonce": uuid(60) }))).await.0, StatusCode::CONFLICT);
    assert!(board.cancelled.lock().unwrap().is_empty(), "the board was never asked to stop one");
}

#[tokio::test]
async fn an_open_socket_ends_after_its_life_cap_and_the_page_reopens_with_a_new_ticket() {
    let (env, board) = with_board("gate-life").await;
    put_log(&board, JOB2, &["start"], false);
    env.server.admin.jobs.set_socket_life(std::time::Duration::from_millis(300));
    let port = serve(&env).await;
    let ticket = ticket_for(&env, ANA, JOB2).await;
    let mut socket = open(port, JOB2, &format!("ticket={ticket}"), Some(OWN)).await.unwrap();
    assert_eq!(socket.next().await.unwrap().unwrap().into_text().unwrap().as_str(), "start");
    // The job never ends, yet the socket does: the stream finishes (closed or dropped) within the cap.
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(Ok(frame)) = socket.next().await {
            if matches!(frame, Message::Close(_)) {
                break;
            }
        }
    })
    .await;
    assert!(ended.is_ok(), "a running job's socket outlived its life cap");
    // The page reopens it with a new ticket, which only a live admin gets.
    let ticket = ticket_for(&env, ANA, JOB2).await;
    assert!(open(port, JOB2, &format!("ticket={ticket}&from=1"), Some(OWN)).await.is_ok());
    env.users.lock().unwrap().insert(ANA.into(), profile("u1", "ana", "user"));
    let (status, _) = send(&env, &Spec::post("logTicket", json!({ "job": JOB2 }))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a demoted admin gets no new ticket");
}

#[tokio::test]
async fn a_ticket_opens_only_from_the_reach_it_was_issued_to() {
    let (env, board) = with_board("gate-reach").await;
    put_log(&board, JOB1, &["a"], true);
    let port = serve(&env).await;
    // Issued to an admin on the local network, presented from the node itself (the socket here dials
    // from loopback): refused, and the try spent it.
    let (status, body) = send(&env, &Spec::post("logTicket", json!({ "job": JOB1 })).from("192.168.1.20")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let lan = json_of(&body)["ticket"].as_str().unwrap().to_string();
    assert_eq!(open(port, JOB1, &format!("ticket={lan}"), Some(OWN)).await.err(), Some(404));
    assert_eq!(open(port, JOB1, &format!("ticket={lan}"), Some(OWN)).await.err(), Some(404), "the wrong-reach try spent it");
    // Issued at the node and opened at the node: still works.
    let node = ticket_for(&env, ANA, JOB1).await;
    assert!(open(port, JOB1, &format!("ticket={node}"), Some(OWN)).await.is_ok());
}

#[cfg(unix)]
#[tokio::test]
async fn production_primary_local_job_yields_id_streams_scrubbed_logs_and_reaches_terminal_state() {
    use std::os::unix::fs::PermissionsExt;

    let env = env("prod-local-dispatch", true, &[]).await;
    let home = env._dir.0.join("runtime-home");
    let config = home.join(".config/dreamference");
    let bin = home.join(".local/bin");
    let store = home.join("fake-store");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(config.join("node-id"), N1).unwrap();
    std::fs::write(config.join("node-advertise.json"), r#"{"name":"Primary","auth":"primary"}"#).unwrap();

    let calls_file = store.join("calls.log");
    let admin = bin.join("ragon-admin");
    std::fs::write(
        &admin,
        format!(
            r#"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path

store = Path({store:?})
calls = Path({calls:?})
req = json.loads(sys.stdin.read())
{replies}
with calls.open("a") as fh:
    fh.write(json.dumps({{"argv": sys.argv[1:], "op": req.get("op"), "action": req.get("action")}}) + "\n")

idx_path = store / "index.json"
def load_idx():
    return json.loads(idx_path.read_text()) if idx_path.exists() else []
def save_idx(items):
    idx_path.write_text(json.dumps(items))
def proj(r):
    return {{k: r.get(k) for k in ("id", "node", "action", "admin", "started", "ended", "state")}}

op = req.get("op")
if op is None:
    if req.get("action") == "labs.list":
        print(json.dumps({{"ok": True, "summary": "ok", "fields": {{"switches": []}}, "log": [], "once": {{}}}}))
        sys.exit(0)
    sys.exit(1)

if op == "job.start":
    conflict = (store / "conflict").read_text() if (store / "conflict").exists() else ""
    claimed = "ffffffffffffffff"
    if conflict == "garbage":
        # Claims a job it never started: right node on top, a record naming another action.
        print(json.dumps({{"ok": True, "job": claimed, "node": req["node"], "record": {{"id": claimed, "node": req["node"], "action": "labs.set"}}}}))
        sys.exit(0)
    seq_file = store / "seq"
    n = int(seq_file.read_text()) + 1 if seq_file.exists() else 1
    seq_file.write_text(str(n))
    jid = f"{{n:016x}}"
    inputs = dict(req.get("inputs", {{}}))
    secret = inputs.get("hfToken")
    if "hfToken" in inputs:
        inputs["hfToken"] = "<secret>"
    rec = {{
        "id": jid,
        "node": req["node"],
        "action": req["action"],
        "inputs": inputs,
        "admin": req["admin"],
        "started": f"2026-12-05T00:00:{{n:02d}}Z",
        "ended": None,
        "state": "running",
        "cancellable": True,
        "result": {{"ok": True, "summary": "running", "once": {{"leak": "never-expose"}}}},
    }}
    (store / f"{{jid}}.json").write_text(json.dumps(rec))
    line = "installing adapter (<secret>)\n" if secret else "stopping server\n"
    (store / f"{{jid}}.log").write_text(line)
    items = [i for i in load_idx() if i["id"] != jid]
    items.insert(0, proj(rec))
    save_idx(items)
    shown = dict(rec)
    shown["result"] = {{"ok": True, "summary": "running"}}
    (store / req["requestKey"]).write_text(json.dumps([jid, req["action"]]))
    if n == 1:
        sys.exit(1)
    if conflict == "record":
        # Started the job, then answered another id whose record names another node.
        print(json.dumps({{"ok": True, "job": claimed, "node": req["node"], "record": {{"id": claimed, "node": {n3:?}, "action": req["action"]}}}}))
        sys.exit(0)
    print(json.dumps({{"ok": True, "job": jid, "node": req["node"], "record": shown}}))
elif op == "job.claimed":
    print(vec_reply("cancel-settled" if (store / req["requestKey"]).exists() else "cancel-fresh"))
elif op == "job.receipt":
    receipt = store / req["requestKey"]
    if not receipt.exists():
        print(vec_reply("receipt-miss", node=req["node"]))
    elif req.get("inline"):
        print(vec_reply("reserve-other-node"))
    else:
        jid, act = json.loads(receipt.read_text())
        if act != req.get("action"):
            print(vec_reply("receipt-hit-other-action"))
        else:
            print(vec_reply("receipt-hit", node=req["node"], job=jid, action=act))
elif op == "job.status":
    p = store / f"{{req['job']}}.json"
    if not p.exists():
        print(json.dumps({{"ok": False, "local": False, "refused": "no_job", "summary": "No such job."}}))
    else:
        rec = json.loads(p.read_text())
        items = [proj(rec) if i["id"] == rec["id"] else i for i in load_idx()]
        save_idx(items)
        print(json.dumps({{"ok": True, "local": True, "record": rec}}))
elif op == "job.log":
    p = store / f"{{req['job']}}.json"
    if not p.exists():
        print(json.dumps({{"ok": False, "local": False, "refused": "no_job", "summary": "No such job."}}))
    else:
        rec = json.loads(p.read_text())
        lines = (store / f"{{req['job']}}.log").read_text().splitlines()
        fr = req.get("from", 0)
        ended = rec["state"] in ("done", "failed", "cancelled", "interrupted")
        print(json.dumps({{"ok": True, "local": True, "node": rec["node"], "job": rec["id"], "lines": lines[fr:], "ended": ended}}))
elif op == "job.list":
    items = []
    for i in load_idx():
        p = store / f"{{i['id']}}.json"
        rec = json.loads(p.read_text()) if p.exists() else i
        if req.get("node") in (None, rec["node"]):
            items.append(proj(rec))
    print(json.dumps({{"ok": True, "jobs": items}}))
elif op == "job.cancel":
    p = store / f"{{req['job']}}.json"
    if not p.exists():
        print(json.dumps({{"ok": False, "local": False, "refused": "no_job", "summary": "No such job."}}))
    else:
        rec = json.loads(p.read_text())
        rec["state"] = "cancelled"
        rec["ended"] = "2026-12-05T00:05:00Z"
        p.write_text(json.dumps(rec))
        save_idx([proj(rec) if i["id"] == rec["id"] else i for i in load_idx()])
        print(json.dumps({{"ok": True, "local": True, "record": rec}}))
else:
    print(json.dumps({{"ok": True}}))
"#,
            store = store,
            calls = calls_file,
            n3 = N3,
            replies = receipt_replies(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&admin, std::fs::Permissions::from_mode(0o700)).unwrap();

    ragon_web_server::admin::runtime::install(&env.server, &home);
    env.server.admin.jobs.set_poll(std::time::Duration::from_millis(40));

    // Auth & cross-origin gates: non-admin and foreign Origin do zero work.
    let unauth = send(&env, &Spec::post("run", run_body(N1, "server.stop", json!({}), 1)).as_token(CY)).await;
    assert_eq!((unauth.0, unauth.1.as_str()), (StatusCode::NOT_FOUND, NOT_FOUND));
    let mut foreign = Spec::post("run", run_body(N1, "server.stop", json!({}), 2));
    foreign.origin = Some("https://evil.example");
    assert_eq!(send(&env, &foreign).await.0, StatusCode::FORBIDDEN);
    assert!(!calls_file.exists(), "unauthorized requests never reach the runner");

    // Privileged Start/Restart (`server.start`) and `node.reboot` remain unavailable without root tickets.
    let start_inputs = json!({
        "noGate": false,
        "tensorize": false,
        "noDiffusion": true,
        "enableAutoToolChoice": false,
    });
    let priv_start = send(&env, &Spec::post("run", run_body(N1, "server.start", start_inputs, 3))).await;
    assert_eq!(priv_start.0, StatusCode::SERVICE_UNAVAILABLE, "{}", priv_start.1);
    let reboot = confirmed(json!({ "node": N1, "action": "node.reboot", "inputs": { "name": "Primary", "force": false }, "nonce": uuid(4), "stepUp": "good" }));
    assert_eq!(send(&env, &Spec::post("run", reboot)).await.0, StatusCode::SERVICE_UNAVAILABLE);
    assert!(lock_of(&env, N1).await.is_null(), "unavailable privileged requests release the lock");
    assert!(!calls_file.exists(), "privileged root actions are refused before spawning the runner");

    // Authorized primary-local job yields a 16-hex job ID, scrubs secrets, holds the lock, streams logs, and reaches `done`.
    let planted_secret = "hf_super_secret_token_4242";
    let body = run_body(
        N1,
        "adapter.install",
        json!({ "repo": "sample-org/sample-adapter", "thirdParty": false, "hfToken": planted_secret }),
        5,
    );
    let (status, started_raw) = send(&env, &Spec::post("run", body.clone())).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started_raw}");
    let started = json_of(&started_raw);
    let job_id = started["job"].as_str().unwrap().to_string();
    assert_eq!(job_id, "0000000000000001");
    assert!(!started_raw.contains(planted_secret));

    // Repeated nonce returns cached answer without starting a second job.
    let fresh = crate::env("prod-local-replay", true, &[]).await;
    ragon_web_server::admin::runtime::install(&fresh.server, &home);
    let restored = send(&fresh, &Spec::post("run", body.clone())).await;
    assert_eq!(restored.0, StatusCode::OK);
    assert_eq!(json_of(&restored.1)["job"], job_id);
    assert_eq!(std::fs::read_to_string(store.join("seq")).unwrap(), "1");
    let replay = send(&env, &Spec::post("run", body)).await;
    assert_eq!((replay.0, json_of(&replay.1)["job"].as_str()), (StatusCode::OK, Some(job_id.as_str())));

    // Change lock held while running; reads still pass.
    assert_eq!(lock_of(&env, N1).await["action"], "adapter.install");
    let busy = send(&env, &Spec::post("run", run_body(N1, "server.stop", json!({}), 6)).as_token(BO)).await;
    assert_eq!(busy.0, StatusCode::CONFLICT, "{}", busy.1);
    assert_eq!(json_of(&busy.1)["holder"]["admin"], "ana");
    let read_ok = send(&env, &Spec::post("run", run_body(N1, "labs.list", json!({}), 7)).as_token(BO)).await;
    assert_eq!(read_ok.0, StatusCode::OK, "{}", read_ok.1);

    // Follow live scrubbed log over WebSocket until job transitions to `done`.
    let port = serve(&env).await;
    let ticket = ticket_for(&env, ANA, &job_id).await;
    let mut socket = open(port, &job_id, &format!("ticket={ticket}"), Some(OWN)).await.unwrap();
    assert_eq!(socket.next().await.unwrap().unwrap().into_text().unwrap().as_str(), "installing adapter (<secret>)");

    let rec_path = store.join(format!("{job_id}.json"));
    let mut rec: Value = serde_json::from_str(&std::fs::read_to_string(&rec_path).unwrap()).unwrap();
    rec["state"] = json!("done");
    rec["ended"] = json!("2026-12-05T00:01:00Z");
    std::fs::write(&rec_path, rec.to_string()).unwrap();
    std::fs::write(store.join(format!("{job_id}.log")), "installing adapter (<secret>)\nadapter ready (<secret>)\n").unwrap();

    assert_eq!(lines(&mut socket).await, ["adapter ready (<secret>)"]);
    assert!(lock_of(&env, N1).await.is_null(), "terminal log observation releases the primary lock");

    let (one_status, one_raw) = send(&env, &Spec::get(&format!("job?job={job_id}"))).await;
    assert_eq!(one_status, StatusCode::OK, "{one_raw}");
    let one = json_of(&one_raw)["job"].clone();
    assert_eq!(one["state"], "done");
    assert!(one["result"].get("once").is_none(), "once-only output is never exposed in job records");
    assert!(!one_raw.contains(planted_secret));
    assert!(!serde_json::to_string(&last_audit(&env)).unwrap().contains(planted_secret));

    // Pre-take_all refresh: a finished job releases its lock on the next changing request even without polling `jobs` first.
    let second = send(&env, &Spec::post("run", run_body(N1, "server.stop", json!({}), 8))).await;
    assert_eq!(second.0, StatusCode::ACCEPTED, "{}", second.1);
    let job2 = json_of(&second.1)["job"].as_str().unwrap().to_string();
    let rec2_path = store.join(format!("{job2}.json"));
    let mut rec2: Value = serde_json::from_str(&std::fs::read_to_string(&rec2_path).unwrap()).unwrap();
    rec2["state"] = json!("done");
    rec2["ended"] = json!("2026-12-05T00:02:00Z");
    std::fs::write(&rec2_path, rec2.to_string()).unwrap();

    let third = send(&env, &Spec::post("run", run_body(N1, "server.stop", json!({}), 9)).as_token(BO)).await;
    assert_eq!(third.0, StatusCode::ACCEPTED, "{}", third.1);
    let job3 = json_of(&third.1)["job"].as_str().unwrap().to_string();
    assert_eq!(lock_of(&env, N1).await["admin"], "bo");

    // The same nonce used by another caller's start is fresh for this cancellation.
    let cancelled = send(&env, &Spec::post("cancel", json!({ "job": job3, "nonce": uuid(5) })).as_token(BO)).await;
    assert_eq!(cancelled.0, StatusCode::OK, "{}", cancelled.1);
    assert_eq!(json_of(&cancelled.1)["state"], "cancelled");
    assert!(lock_of(&env, N1).await.is_null());

    // A start reply whose record conflicts with the request is never acknowledged as it stands.
    // With no durable receipt (nothing started), the request fails and caches nothing.
    std::fs::write(store.join("conflict"), "garbage").unwrap();
    let garbage = send(&env, &Spec::post("run", run_body(N1, "server.stop", json!({}), 11))).await;
    assert_eq!(garbage.0, StatusCode::SERVICE_UNAVAILABLE, "{}", garbage.1);
    assert!(!garbage.1.contains("ffffffffffffffff"));
    assert!(lock_of(&env, N1).await.is_null());
    // With a receipt (the job did start), the receipt's job is acknowledged, never the reply's id.
    std::fs::write(store.join("conflict"), "record").unwrap();
    let conflicted = send(&env, &Spec::post("run", run_body(N1, "server.stop", json!({}), 11))).await;
    assert_eq!(conflicted.0, StatusCode::ACCEPTED, "{}", conflicted.1);
    let seq: u64 = std::fs::read_to_string(store.join("seq")).unwrap().trim().parse().unwrap();
    let recovered = format!("{seq:016x}");
    assert_eq!(json_of(&conflicted.1)["job"], recovered);
    assert_eq!(lock_of(&env, N1).await["action"], "server.stop");
    std::fs::remove_file(store.join("conflict")).unwrap();
    let cached = send(&env, &Spec::post("run", run_body(N1, "server.stop", json!({}), 11))).await;
    assert_eq!((cached.0, json_of(&cached.1)["job"].as_str()), (StatusCode::OK, Some(recovered.as_str())));
    assert_eq!(std::fs::read_to_string(store.join("seq")).unwrap().trim(), seq.to_string());
}

/// Tracker #6208: a page closed while its change runs must not kill the change half-way, free the node
/// for a second one, lose its audit line or leave its request ID unconfirmed.
#[cfg(unix)]
#[tokio::test]
async fn a_change_whose_connection_closes_runs_to_its_end_under_its_lock_and_keeps_its_answer() {
    use std::os::unix::fs::PermissionsExt;

    let env = env("prod-closed-page", true, &[]).await;
    let home = env._dir.0.join("runtime-home");
    let (config, bin) = (home.join(".config/dreamference"), home.join(".local/bin"));
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(config.join("node-id"), N1).unwrap();
    std::fs::write(config.join("node-advertise.json"), r#"{"name":"Primary","auth":"primary"}"#).unwrap();
    let marker = home.join("marker");
    let admin = bin.join("ragon-admin");
    std::fs::write(
        &admin,
        format!(
            r#"#!/usr/bin/env python3
import json, sys, time

req = json.loads(sys.stdin.read())
if req.get("op") == "job.receipt":
    print(json.dumps({{"ok": True, "node": req["node"], "job": None}}))
    sys.exit(0)
assert req["action"] == "labs.set"
with open({marker:?}, "a") as out:
    out.write("started\n")
    out.flush()
    time.sleep(1.5)
    out.write("done\n")
print(json.dumps({{"ok": True, "summary": "applied"}}))
"#
        ),
    )
    .unwrap();
    std::fs::set_permissions(&admin, std::fs::Permissions::from_mode(0o700)).unwrap();
    ragon_web_server::admin::runtime::install(&env.server, &home);
    let marked = || std::fs::read_to_string(&marker).unwrap_or_default();
    let port = serve(&env).await;

    let body = json!({ "switch": "diffusion_sidecar", "on": true });
    let path = format!("v1/nodes/{N1}/experiments:set");
    let key: &'static str = Box::leak(uuid(6208).into_boxed_str());
    let text = body.to_string();
    let mut page = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let request = format!(
        "POST /api/admin/{path} HTTP/1.1\r\nHost: {HOST}\r\nOrigin: {OWN}\r\nAuthorization: Bearer {ANA}\r\nIdempotency-Key: {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{text}",
        text.len()
    );
    tokio::io::AsyncWriteExt::write_all(&mut page, request.as_bytes()).await.unwrap();
    let begun = std::time::Instant::now();
    while marked().is_empty() {
        assert!(begun.elapsed().as_secs() < 30, "the change never started");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    drop(page);
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert_eq!(marked(), "started\n", "the change was meant to be running still");
    assert_eq!(lock_of(&env, N1).await["action"], "labs.set", "the node was let go while the change ran");

    let ended = std::time::Instant::now();
    while !lock_of(&env, N1).await.is_null() {
        assert!(ended.elapsed().as_secs() < 30, "the node was never let go");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // The lock goes just before the audit line and the kept answer are written.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(marked(), "started\ndone\n", "the change was killed half-way");
    let results: Vec<Value> = env.audit.0.lock().unwrap().iter().filter(|line| line["action"] == "labs.set").map(|line| line["result"].clone()).collect();
    assert_eq!(results, [json!("ok")]);

    // The same request again gets the answer the closed page missed, and runs nothing.
    let mut again = Spec::post(&path, body);
    again.headers.push(("idempotency-key", key));
    let (status, answer) = send(&env, &again).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(marked(), "started\ndone\n");
}

#[cfg(unix)]
#[tokio::test]
async fn production_member_job_hop_tracks_signed_status_spoof_rejection_and_terminal_lock_release() {
    use std::os::unix::fs::PermissionsExt;

    // Secondary node refuses local job dispatch and board queries fail-closed.
    let sec_env = env("prod-secondary-guard", true, &[]).await;
    let sec_home = sec_env._dir.0.join("sec-home");
    std::fs::create_dir_all(sec_home.join(".config/dreamference")).unwrap();
    std::fs::create_dir_all(sec_home.join(".local/bin")).unwrap();
    std::fs::write(sec_home.join(".config/dreamference/node-id"), N2).unwrap();
    std::fs::write(
        sec_home.join(".config/dreamference/node-advertise.json"),
        json!({ "name": "Member", "primary": N1 }).to_string(),
    )
    .unwrap();
    ragon_web_server::admin::runtime::install(&sec_env.server, &sec_home);
    assert_eq!(send(&sec_env, &Spec::post("run", run_body(N2, "server.stop", json!({}), 1))).await.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(send(&sec_env, &Spec::get("jobs")).await.0, StatusCode::NOT_IMPLEMENTED);

    // Primary with paired member N2: signed start, signed status, spoof rejection, and terminal lock release.
    let env = env("prod-member-hop", true, &[]).await;
    let home = env._dir.0.join("primary-home");
    let config = home.join(".config/dreamference");
    let bin = home.join(".local/bin");
    let store = home.join("member-sim");
    std::fs::create_dir_all(config.join("nodes")).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(config.join("node-id"), N1).unwrap();
    std::fs::write(config.join("node-advertise.json"), r#"{"name":"Primary","auth":"primary"}"#).unwrap();
    std::fs::write(
        config.join(format!("nodes/{N2}.json")),
        json!({ "node": N2, "name": "Member", "user": "sample" }).to_string(),
    )
    .unwrap();
    // A second member: a retry may name it (or the primary) while the first attempt's outcome is unknown.
    std::fs::write(
        config.join(format!("nodes/{N3}.json")),
        json!({ "node": N3, "name": "Other", "user": "sample" }).to_string(),
    )
    .unwrap();

    let ssh = bin.join("fixture-ssh");
    let admin = bin.join("ragon-admin");
    let mode_file = store.join("mode");
    std::fs::write(&mode_file, "running").unwrap();
    std::fs::write(
        &admin,
        format!(
            r#"#!/usr/bin/env python3
import json, sys
from pathlib import Path

store = Path({store:?})
idx_path = store / "index.json"
req = json.loads(sys.stdin.read())
{replies}
if sys.argv[1:] == ["node", "admin-hop"]:
    if req.get("op") == "resolve" and req.get("node") in ({n2:?}, {n3:?}):
        mode = (store / "mode").read_text().strip()
        print("null" if mode.startswith("offline") else json.dumps([{ssh:?}]))
        sys.exit(0)
    if req.get("op") == "sign":
        print(json.dumps(json.dumps(req["claims"], sort_keys=True)))
        sys.exit(0)
    sys.exit(1)

if sys.argv[1:] == ["admin-exec"]:
    items = json.loads(idx_path.read_text()) if idx_path.exists() else []
    op = req.get("op")
    receipts_path = store / "primary-receipts.json"
    receipts = json.loads(receipts_path.read_text()) if receipts_path.exists() else {{}}
    mode = (store / "mode").read_text().strip()
    key = req.get("requestKey")
    bound = receipts.get(key) if key is not None else None
    if op in ("job.index", "job.repair"):
        if op == "job.repair" and (not bound or bound["job"] is None):
            print(vec_reply("bind-other-action"))
            sys.exit(0)
        if mode == "index-failure":
            print(json.dumps({{"ok": False}}))
            sys.exit(0)
        rec = req["record"]
        proj = {{k: rec.get(k) for k in ("id", "node", "action", "admin", "started", "ended", "state")}}
        old = next((i for i in items if (i["node"], i["id"]) == (proj["node"], proj["id"])), None)
        if key is not None:
            # The whole tuple is checked before the index changes.
            if bound and ((bound["node"], bound["action"]) != (proj["node"], proj["action"]) or bound["job"] not in (None, proj["id"])):
                print(vec_reply("bind-other-action"))
                sys.exit(0)
            if old is not None and old["action"] != proj["action"]:
                print(vec_reply("bind-other-action"))
                sys.exit(0)
            receipts[key] = {{"node": proj["node"], "job": proj["id"], "action": proj["action"]}}
            receipts_path.write_text(json.dumps(receipts))
            if old is not None:
                print(json.dumps({{"ok": True, "entry": old}}))
                sys.exit(0)
        if req.get("refresh"):
            if not old or (proj["admin"] and proj["admin"].get("id") != old["admin"]["id"]):
                print(json.dumps({{"ok": False}}))
                sys.exit(0)
            if "action" in rec and rec["action"] != old["action"]:
                print(vec_reply("bind-other-action"))
                sys.exit(0)
            proj["admin"] = old["admin"]
            proj["action"] = old["action"]
        items = [i for i in items if (i["node"], i["id"]) != (proj["node"], proj["id"])]
        items.insert(0, proj)
        idx_path.write_text(json.dumps(items))
        print(json.dumps({{"ok": True, "entry": proj}}))
    elif op == "job.claimed":
        if mode == "claim-unreadable":
            print(vec_reply("reserve-other-node"))
        else:
            print(vec_reply("cancel-fresh" if not bound else "cancel-settled" if bound["job"] else "cancel-pending"))
    elif op in ("job.receipt", "job.reserve"):
        if mode == "receipts-refused" or (bound and (req.get("inline") or (bound["node"], bound["action"]) != (req["node"], req.get("action")))):
            print(vec_reply("reserve-other-node"))
        elif bound and bound["job"]:
            print(vec_reply("receipt-hit", node=req["node"], job=bound["job"], action=bound["action"]))
        else:
            if op == "job.reserve" and not bound:
                receipts[key] = {{"node": req["node"], "job": None, "action": req["action"]}}
                receipts_path.write_text(json.dumps(receipts))
            print(vec_reply("receipt-miss", node=req["node"]))
    elif op == "job.start":
        # A primary-local start of a request reserved for a member starts nothing.
        if bound and (bound["node"], bound["action"]) != (req["node"], req["action"]):
            print(vec_reply("start-primary"))
            sys.exit(0)
        with (store / "local-starts.log").open("a") as starts:
            starts.write(req["action"] + "\n")
        sys.exit(1)
    elif op == "job.unknown":
        with (store / "unknown.log").open("a") as calls:
            calls.write(json.dumps([req.get("node"), req.get("job")]) + "\n")
        if mode == "offline-refused":
            print(json.dumps({{"ok": False}}))
            sys.exit(0)
        if mode == "offline-helper-unavailable":
            sys.exit(1)
        if mode == "offline-aggregate":
            print(json.dumps({{"ok": True, "marked": 0}}))
            sys.exit(0)
        found = next((i for i in items if i["id"] == req.get("job")), None)
        if found is None or found["node"] != req.get("node"):
            print(json.dumps({{"ok": False, "refused": "no_job" if found is None else "request"}}))
            sys.exit(0)
        if mode == "offline-other-job":
            print(json.dumps({{"ok": True, "node": req["node"], "job": req["job"], "entry": {{**found, "id": "1111222233334444"}}}}))
            sys.exit(0)
        if mode == "offline-settled":
            # A detail read settled the job after the list's snapshot, before this lock.
            found.update(state="done", ended="2026-12-05T00:01:00Z")
        if found["state"] in ("queued", "running"):
            found["unknown"] = True
        idx_path.write_text(json.dumps(items))
        print(json.dumps({{"ok": True, "node": req["node"], "job": req["job"], "entry": found}}))
    elif op == "job.list":
        out = []
        for i in items:
            if req.get("node") in (None, i["node"]):
                c = dict(i)
                if c.get("unknown") and c["state"] in ("queued", "running"):
                    c["state"] = "unknown"
                out.append(c)
        print(json.dumps({{"ok": True, "jobs": out}}))
    elif op in ("job.status", "job.cancel", "job.log"):
        if op == "job.cancel":
            with (store / "cancel.log").open("a") as calls:
                calls.write(req["job"] + "\n")
        found = next((i["node"] for i in items if i["id"] == req.get("job") and i["node"] != {n1:?}), None)
        if found:
            print(json.dumps({{"ok": True, "local": False, "memberNode": found}}))
        else:
            print(json.dumps({{"ok": False, "local": False, "refused": "no_job", "summary": "No such job."}}))
    elif op is None and "action" in req:
        if bound:
            print(vec_reply("reserve-other-node"))
        else:
            with (store / "local-inline.log").open("a") as inline_log:
                inline_log.write(req["action"] + "\n")
            print(json.dumps({{"ok": True, "summary": "done", "fields": {{}}, "log": [], "once": {{}}}}))
    else:
        sys.exit(1)
    sys.exit(0)
sys.exit(1)
"#,
            store = store,
            ssh = ssh.display().to_string(),
            n1 = N1,
            n2 = N2,
            n3 = N3,
            replies = receipt_replies(),
        ),
    )
    .unwrap();
    std::fs::write(
        &ssh,
        format!(
            r#"#!/usr/bin/env python3
import json, sys
from pathlib import Path

store = Path({store:?})
op = sys.argv[1]
env = json.loads(sys.stdin.read())
claims = json.loads(env["token"])
assert claims["iss"] == "ragon-primary" and claims["node"] in ({n2:?}, {n3:?})
jid = "abcdef0123456789"
mode = (store / "mode").read_text().strip()
with (store / "member-calls.log").open("a") as calls:
    calls.write(json.dumps([op, claims["nonce"]]) + "\n")
if mode == "receipts-refused":
    sys.exit(3)  # never reached: the primary refuses before the hop

if op == "admin-job start":
    assert claims["op"] == "admin-job.start" and claims["sub"] == "u1" and claims["name"] == "ana"
    assert claims["node"] == {n2:?}
    # The member's receipt is keyed on the signed request key, never on the envelope's nonce.
    key = claims["rk"]
    assert len(key) == 64 and env["requestKey"] == key
    receipts_path = store / "member-receipts.json"
    receipts = json.loads(receipts_path.read_text()) if receipts_path.exists() else {{}}
    if key in receipts:
        print(json.dumps({{"ok": True, "job": receipts[key], "node": {n2:?}, "action": claims["act"]}}))
        sys.exit(0)
    starts_path = store / "member-starts.json"
    starts = json.loads(starts_path.read_text()) if starts_path.exists() else []
    started = jid if not starts else f"{{len(starts) + 1:016x}}"
    receipts[key] = started
    receipts_path.write_text(json.dumps(receipts))
    starts_path.write_text(json.dumps(starts + [started]))
    if mode == "lost-ack":
        sys.exit(1)  # the unit started; the reply never reaches the primary
    print(json.dumps({{"ok": True, "job": started, "node": {n2:?}, "record": {{"node": {n2:?}, "id": started, "action": claims["act"]}}}}))
elif op == "admin-action":
    assert claims["op"] == "admin-action" and len(claims["rk"]) == 64 and env["requestKey"] == claims["rk"]
    receipts_path = store / "member-receipts.json"
    receipts = json.loads(receipts_path.read_text()) if receipts_path.exists() else {{}}
    if claims["node"] == {n2:?} and claims["rk"] in receipts:
        print(json.dumps({{"ok": False, "refused": "changed", "summary": "The envelope did not match the command."}}))
    else:
        with (store / "member-inline.log").open("a") as inline_log:
            inline_log.write(json.dumps([claims["node"], env["action"]]) + "\n")
        print(json.dumps({{"ok": True, "summary": "done", "fields": {{}}, "log": [], "once": {{}}}}))
elif op == f"admin-job log {{jid}}":
    assert claims["op"] == "admin-job.log" and env["inputs"] == {{"job": jid, "offset": 0}}
    print(json.dumps({{"ok": True, "job": jid, "node": {n2:?}, "text": "finished", "offset": 8}}))
elif op == f"admin-job cancel {{jid}}":
    assert claims["op"] == "admin-job.cancel" and claims["sub"] == env["admin"]["id"] == "u1"
    assert env["inputs"] == {{"job": jid}}
    print(json.dumps({{"ok": True, "record": {{"id": jid, "node": {n2:?}, "action": "server.stop", "state": "running"}}}}))
elif op == f"admin-job status {{jid}}":
    assert claims["op"] == "admin-job.status" and claims["act"] == "admin-job.status"
    assert env["inputs"] == {{"job": jid}}
    if mode == "spoof":
        print(json.dumps({{"ok": True, "record": {{"id": jid, "node": {n1:?}, "action": "server.stop", "state": "done"}}}}))
    elif mode == "member-other-job":
        print(json.dumps({{"ok": True, "record": {{"id": "1111222233334444", "node": {n2:?}, "action": "server.stop", "state": "done"}}}}))
    elif mode == "member-refused":
        print(json.dumps({{"ok": False, "refused": "busy", "summary": "busy"}}))
    elif mode == "member-garbled":
        print("not json")
    else:
        rec = {{
            "id": jid,
            "node": {n2:?},
            "action": "server.stop",
            "admin": {{"id": "u1", "username": "ana"}},
            "started": "2026-12-05T00:00:00Z",
            "ended": "2026-12-05T00:01:00Z" if mode == "done" else None,
            "state": "running" if mode == "claim-unreadable" else mode,
            "result": {{"ok": True, "once": {{"secret": "strip-me"}}}},
        }}
        if mode == "partial":
            del rec["admin"]
            del rec["action"]
            rec["state"] = "running"
        if mode == "action-conflict":
            rec["action"] = "server.start"
        print(json.dumps({{"ok": True, "record": rec}}))
else:
    sys.exit(2)
"#,
            store = store,
            n1 = N1,
            n2 = N2,
            n3 = N3,
        ),
    )
    .unwrap();
    for script in [&admin, &ssh] {
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    ragon_web_server::admin::runtime::install(&env.server, &home);

    let group = send(&env, &Spec::post("run", move_body(12))).await;
    assert_eq!(group.0, StatusCode::NOT_IMPLEMENTED);
    assert!(lock_of(&env, N1).await.is_null());
    assert!(lock_of(&env, N2).await.is_null());

    // §10.2: one request (nonce 8) is retried with the same nonce and starts one member job.
    let member_starts = || -> Vec<String> {
        std::fs::read_to_string(store.join("member-starts.json")).map_or_else(|_| vec![], |text| serde_json::from_str(&text).unwrap())
    };
    let member_calls = || std::fs::read_to_string(store.join("member-calls.log")).unwrap_or_default().lines().count();
    // The first start on an empty store: the helper's real miss (`job: null` with the node) lets
    // the hop through. The member started the unit, then its reply was lost.
    std::fs::write(&mode_file, "lost-ack").unwrap();
    let lost = send(&env, &Spec::post("run", run_body(N2, "server.stop", json!({}), 8))).await;
    assert_eq!(lost.0, StatusCode::BAD_GATEWAY, "{}", lost.1);
    assert!(json_of(&lost.1).get("job").is_none());
    assert!(lock_of(&env, N2).await.is_null());
    assert_eq!((member_calls(), member_starts()), (1, vec!["abcdef0123456789".to_string()]));
    // While the outcome is unknown, the same request can go nowhere else: not to another member,
    // not to the primary, not as another action. Nothing is sent and nothing starts.
    retargeted_retries_start_nothing(&env, &store, "lost reply").await;
    // The retry finds the member's job, but the primary cannot write its index.
    std::fs::write(&mode_file, "index-failure").unwrap();
    let failed = send(&env, &Spec::post("run", run_body(N2, "server.stop", json!({}), 8))).await;
    assert_eq!(failed.0, StatusCode::BAD_GATEWAY);
    assert!(json_of(&failed.1).get("job").is_none());
    assert_eq!(member_starts(), ["abcdef0123456789"]);
    retargeted_retries_start_nothing(&env, &store, "failed index write").await;
    // A restarted `ragon web` holds no claim in memory: the primary's store still refuses.
    let ambiguous = crate::env("prod-member-ambiguous", true, &[]).await;
    ragon_web_server::admin::runtime::install(&ambiguous.server, &home);
    retargeted_retries_start_nothing(&ambiguous, &store, "restart").await;
    // The next retry binds it: the first job, no second start.
    std::fs::write(&mode_file, "running").unwrap();
    let (status, started_raw) = send(&env, &Spec::post("run", run_body(N2, "server.stop", json!({}), 8))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started_raw}");
    let job_id = json_of(&started_raw)["job"].as_str().unwrap().to_string();
    assert_eq!(job_id, "abcdef0123456789");
    assert_eq!(member_starts(), [job_id.clone()]);
    let index: Value = serde_json::from_str(&std::fs::read_to_string(store.join("index.json")).unwrap()).unwrap();
    assert_eq!((index[0]["node"].as_str(), index[0]["id"].as_str()), (Some(N2), Some(job_id.as_str())));
    let receipts: Value = serde_json::from_str(&std::fs::read_to_string(store.join("primary-receipts.json")).unwrap()).unwrap();
    assert_eq!(receipts.as_object().unwrap().values().collect::<Vec<_>>(), [&json!({ "node": N2, "job": job_id, "action": "server.stop" })]);
    // Each envelope kept its own single-use nonce.
    let nonces: std::collections::HashSet<String> = std::fs::read_to_string(store.join("member-calls.log")).unwrap()
        .lines().map(|line| serde_json::from_str::<Value>(line).unwrap()[1].as_str().unwrap().to_owned()).collect();
    assert_eq!(nonces.len(), 3);
    assert_eq!(lock_of(&env, N2).await["action"], "server.stop", "member lock is held until terminal state");
    // After a restart of `ragon web`, the same request answers the first job from the primary's
    // receipt, before any step-up, and nothing reaches the member; retargeted inline actions
    // reusing nonce 8 are refused with zero inline side effects, while fresh nonces succeed.
    let restarted = crate::env("prod-member-replay", true, &[]).await;
    ragon_web_server::admin::runtime::install(&restarted.server, &home);
    let receipt_path = store.join("primary-receipts.json");
    let mut pending = receipts.clone();
    pending.as_object_mut().unwrap().values_mut().next().unwrap()["job"] = Value::Null;
    let cancel_request = Spec::post("cancel", json!({ "job": job_id, "nonce": uuid(8) }));
    for claim in [&pending, &receipts] {
        std::fs::write(&receipt_path, claim.to_string()).unwrap();
        let refused = send(&restarted, &cancel_request).await;
        assert_eq!(refused.0, StatusCode::CONFLICT, "{}", refused.1);
        assert!(!store.join("cancel.log").exists());
    }
    let calls_before = member_calls();
    retargeted_retries_start_nothing(&restarted, &store, "settled restart").await;
    let replay = send(&restarted, &Spec::post("run", run_body(N2, "server.stop", json!({}), 8))).await;
    assert_eq!((replay.0, json_of(&replay.1)["job"].as_str()), (StatusCode::OK, Some(job_id.as_str())), "{}", replay.1);
    assert_eq!(member_calls(), calls_before);
    assert_eq!(member_starts(), [job_id.clone()]);
    assert_eq!(send(&restarted, &Spec::post("run", run_body(N1, "chat.stop", json!({}), 41))).await.0, StatusCode::OK);
    assert_eq!(send(&restarted, &Spec::post("run", run_body(N3, "chat.stop", json!({}), 42))).await.0, StatusCode::OK);
    assert_eq!(std::fs::read_to_string(store.join("local-inline.log")).unwrap().lines().count(), 1);
    assert_eq!(std::fs::read_to_string(store.join("member-inline.log")).unwrap().lines().count(), 1);
    // A request whose receipt the primary cannot read, or binds to another node, never reaches a member.
    let calls_before = member_calls();
    std::fs::write(&mode_file, "receipts-refused").unwrap();
    let refused = send(&restarted, &Spec::post("run", run_body(N2, "server.stop", json!({}), 30))).await;
    assert_eq!(refused.0, StatusCode::BAD_GATEWAY, "{}", refused.1);
    assert_eq!(member_calls(), calls_before);
    assert!(lock_of(&restarted, N2).await.is_null());
    std::fs::write(&mode_file, "running").unwrap();

    // Replace the runtime to discard all process-local routing state.
    ragon_web_server::admin::runtime::install(&env.server, &home);
    // Offline member marks job `unknown` in list and keeps lock held.
    std::fs::write(&mode_file, "offline").unwrap();
    let (_, list_raw) = send(&env, &Spec::get("jobs")).await;
    assert_eq!(json_of(&list_raw)["jobs"][0]["state"], "unknown");
    assert_eq!(lock_of(&env, N2).await["action"], "server.stop");
    // The offline fallback names the requested job, never the node alone.
    let unknown_calls = || std::fs::read_to_string(store.join("unknown.log")).unwrap_or_default();
    assert_eq!(unknown_calls().lines().last().map(json_of), Some(json!([N2, job_id])));

    let index_path = store.join("index.json");
    let stored = std::fs::read(&index_path).unwrap();
    let mut invalid = index[0].clone();
    invalid.as_object_mut().unwrap().remove("admin");
    let mut completed = index[0].clone();
    completed["state"] = json!("done");
    completed["admin"] = json!({"id": "u1", "username": " "});
    // Every row is checked, the primary's own and completed member rows included.
    let mut local_row = index[0].clone();
    local_row["node"] = json!(N1);
    local_row["id"] = json!("0123456789abcdef");
    local_row["state"] = json!("done");
    local_row["admin"] = json!({"id": "u1", "username": " "});
    let mut local_partial = local_row.clone();
    local_partial["admin"] = json!({"id": "u1"});
    let mut bad_id = index[0].clone();
    bad_id["state"] = json!("done");
    bad_id["id"] = json!("not-a-job");
    let mut bad_node = bad_id.clone();
    bad_node["id"] = index[0]["id"].clone();
    bad_node["node"] = json!("../member");
    for entries in [
        json!([invalid]),
        json!([completed]),
        json!([index[0], index[0]]),
        json!([index[0], local_row]),
        json!([index[0], local_partial]),
        json!([bad_id]),
        json!([bad_node]),
    ] {
        let bytes = serde_json::to_vec(&entries).unwrap();
        std::fs::write(&index_path, &bytes).unwrap();
        assert_eq!(send(&env, &Spec::get("jobs")).await.0, StatusCode::BAD_GATEWAY);
        assert_eq!(std::fs::read(&index_path).unwrap(), bytes);
    }
    std::fs::write(&index_path, &stored).unwrap();
    for (mode, expected) in [
        ("offline-refused", StatusCode::BAD_GATEWAY),
        ("offline-helper-unavailable", StatusCode::NOT_IMPLEMENTED),
    ] {
        std::fs::write(&mode_file, mode).unwrap();
        assert_eq!(send(&env, &Spec::get("jobs")).await.0, expected);
        assert_eq!(send(&env, &Spec::get(&format!("job?job={job_id}"))).await.0, expected);
        assert_eq!(std::fs::read(&index_path).unwrap(), stored);
    }

    // A reply the member did send that names another node or job, refuses, or cannot be read
    // fails the list (and detail) closed before `job.unknown` is asked or the index replaced.
    for mode in ["spoof", "member-other-job", "member-refused", "member-garbled"] {
        std::fs::write(&mode_file, mode).unwrap();
        let calls = unknown_calls();
        assert_eq!(send(&env, &Spec::get("jobs")).await.0, StatusCode::BAD_GATEWAY, "{mode}");
        assert_eq!(send(&env, &Spec::get(&format!("job?job={job_id}"))).await.0, StatusCode::BAD_GATEWAY, "{mode}");
        assert_eq!(unknown_calls(), calls, "{mode}");
        assert_eq!(std::fs::read(&index_path).unwrap(), stored, "{mode}");
        assert_eq!(lock_of(&env, N2).await["action"], "server.stop", "{mode}");
    }
    // The fallback answers for the requested job only: an aggregate count or another job's row
    // is refused and serves nothing.
    for mode in ["offline-aggregate", "offline-other-job"] {
        std::fs::write(&mode_file, mode).unwrap();
        assert_eq!(send(&env, &Spec::get("jobs")).await.0, StatusCode::BAD_GATEWAY, "{mode}");
        assert_eq!(send(&env, &Spec::get(&format!("job?job={job_id}"))).await.0, StatusCode::BAD_GATEWAY, "{mode}");
        assert_eq!(std::fs::read(&index_path).unwrap(), stored, "{mode}");
        assert_eq!(lock_of(&env, N2).await["action"], "server.stop", "{mode}");
    }

    // Spoofed member status naming primary N1 is rejected as unreadable and releases nothing.
    std::fs::write(&mode_file, "spoof").unwrap();
    assert_eq!(send(&env, &Spec::get(&format!("job?job={job_id}"))).await.0, StatusCode::BAD_GATEWAY);
    assert_eq!(lock_of(&env, N2).await["action"], "server.stop");

    std::fs::write(&mode_file, "partial").unwrap();
    let (status, list) = send(&env, &Spec::get("jobs")).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(json_of(&list)["jobs"][0]["admin"], index[0]["admin"]);
    let (status, detail) = send(&env, &Spec::get(&format!("job?job={job_id}"))).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(json_of(&detail)["job"]["admin"], index[0]["admin"]);

    assert_eq!(json_of(&list)["jobs"][0]["action"], "server.stop");
    assert_eq!(json_of(&detail)["job"]["action"], "server.stop");

    let stored = std::fs::read(&index_path).unwrap();
    std::fs::write(&mode_file, "action-conflict").unwrap();
    assert_eq!(send(&env, &Spec::get(&format!("job?job={job_id}"))).await.0, StatusCode::BAD_GATEWAY);
    assert_eq!(std::fs::read(&index_path).unwrap(), stored);

    let cold = crate::env("prod-member-partial-replay", true, &[]).await;
    ragon_web_server::admin::runtime::install(&cold.server, &home);
    let calls = member_calls();
    for server in [&env, &cold] {
        let replay = send(server, &Spec::post("run", run_body(N2, "server.stop", json!({}), 8))).await;
        assert_eq!((replay.0, json_of(&replay.1)["job"].as_str()), (StatusCode::OK, Some(job_id.as_str())));
    }
    assert_eq!(member_calls(), calls);

    std::fs::write(&mode_file, "claim-unreadable").unwrap();
    let cancel_body = Spec::post("cancel", json!({ "job": job_id, "nonce": uuid(14) }));
    assert_eq!(send(&env, &cancel_body).await.0, StatusCode::BAD_GATEWAY);
    assert!(!store.join("cancel.log").exists());
    std::fs::write(&mode_file, "running").unwrap();
    let cancel = send(&env, &cancel_body).await;
    assert_eq!(cancel.0, StatusCode::OK, "{}", cancel.1);
    assert_eq!(json_of(&cancel.1)["state"], "running");
    assert_eq!(lock_of(&env, N2).await["action"], "server.stop");

    assert_eq!(std::fs::read_to_string(store.join("cancel.log")).unwrap().lines().collect::<Vec<_>>(), [job_id.as_str()]);

    let retained: Value = serde_json::from_slice(&std::fs::read(store.join("index.json")).unwrap()).unwrap();
    assert_eq!(retained[0]["admin"], index[0]["admin"]);
    assert_eq!(retained[0]["admin"]["id"], "u1");

    // The published operation routes read the same member job: record, list and log.
    let operation = format!("v1/nodes/{N2}/operations/{job_id}");
    let (status, body) = send(&env, &Spec::get(&operation)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!((json_of(&body)["node"].as_str(), json_of(&body)["action"].as_str()), (Some(N2), Some("server.stop")));
    let (status, body) = send(&env, &Spec::get(&format!("v1/nodes/{N2}/operations"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(json_of(&body)["items"][0]["id"].as_str(), Some(job_id.as_str()));
    let (status, body) = send(&env, &Spec::get(&format!("{operation}/log?after=100"))).await;
    assert_eq!((status, json_of(&body)["items"].clone()), (StatusCode::OK, json!([])), "{body}");
    // Another node's path does not show it.
    assert_eq!(send(&env, &Spec::get(&format!("v1/nodes/{N3}/operations/{job_id}"))).await.0, StatusCode::NOT_FOUND);
    // Authentic member `done` status strips `once` and releases N2's lock.
    std::fs::write(&mode_file, "done").unwrap();
    let (done_status, done_raw) = send(&env, &Spec::get(&format!("job?job={job_id}"))).await;
    assert_eq!(done_status, StatusCode::OK, "{done_raw}");
    let done_job = json_of(&done_raw)["job"].clone();
    assert_eq!(done_job["state"], "done");
    assert!(done_job["result"].get("once").is_none());
    assert!(lock_of(&env, N2).await.is_null(), "member terminal state releases the lock");
    let (status, body) = send(&env, &Spec::get(&operation)).await;
    assert_eq!((status, json_of(&body)["state"].as_str()), (StatusCode::OK, Some("succeeded")), "{body}");
    assert!(!body.contains("\"once\""), "{body}");
    // After the job ended, a restarted primary that lost its own receipt refuses an inline
    // retry on N2 via the member's signed receipt, and a matching job retry recovers the first job.
    std::fs::remove_file(store.join("primary-receipts.json")).unwrap();
    let after = crate::env("prod-member-after", true, &[]).await;
    ragon_web_server::admin::runtime::install(&after.server, &home);
    let inline_on_member = send(&after, &Spec::post("run", run_body(N2, "chat.stop", json!({}), 8))).await;
    assert_eq!(inline_on_member.0, StatusCode::BAD_GATEWAY, "{}", inline_on_member.1);
    assert_eq!(std::fs::read_to_string(store.join("member-inline.log")).unwrap().lines().count(), 1);
    let calls_before = member_calls();
    let late = send(&after, &Spec::post("run", run_body(N2, "server.stop", json!({}), 8))).await;
    assert_eq!((late.0, json_of(&late.1)["job"].as_str()), (StatusCode::ACCEPTED, Some(job_id.as_str())), "{}", late.1);
    assert_eq!(member_calls(), calls_before + 1);
    assert_eq!(member_starts(), [job_id.clone()]);
    let index: Value = serde_json::from_str(&std::fs::read_to_string(store.join("index.json")).unwrap()).unwrap();
    assert_eq!(index.as_array().unwrap().len(), 1);
    assert_eq!(index[0]["state"], "done", "a recovered start never turns an ended job back to queued");
    let port = serve(&env).await;
    let ticket = ticket_for(&env, ANA, &job_id).await;
    let mut socket = open(port, &job_id, &format!("ticket={ticket}"), Some(OWN)).await.unwrap();
    assert_eq!(lines(&mut socket).await, ["finished"]);
    std::fs::write(store.join("index.json"), "[]").unwrap();
    let (_, pruned) = send(&env, &Spec::get("jobs")).await;
    assert_eq!(json_of(&pruned)["jobs"], json!([]));
    assert_eq!(send(&env, &Spec::get(&format!("job?job={job_id}"))).await.0, StatusCode::NOT_FOUND);
    // In the SAME running Web server (`env`), reusing nonce 8 for a conflicting node or action is
    // refused without starting anything or returning the cached 200, and index-write failure fails closed.
    let calls_before = member_calls();
    let adapter = json!({ "repo": "sample-org/sample-adapter", "thirdParty": false });
    for wrong in [
        run_body(N3, "server.stop", json!({}), 8),
        run_body(N1, "server.stop", json!({}), 8),
        run_body(N2, "adapter.install", adapter, 8),
        run_body(N2, "chat.stop", json!({}), 8),
        run_body(N1, "chat.stop", json!({}), 8),
    ] {
        let (wrong_status, wrong_body) = send(&env, &Spec::post("run", wrong)).await;
        assert_eq!(wrong_status, StatusCode::CONFLICT, "{wrong_body}");
        assert!(json_of(&wrong_body).get("job").is_none(), "{wrong_body}");
    }
    assert_eq!(member_calls(), calls_before);
    assert_eq!(member_starts(), [job_id.clone()]);
    assert_eq!(std::fs::read_to_string(store.join("local-inline.log")).unwrap().lines().count(), 1);
    assert_eq!(std::fs::read_to_string(store.join("member-inline.log")).unwrap().lines().count(), 1);
    assert_eq!(send(&env, &Spec::get(&format!("job?job={job_id}"))).await.0, StatusCode::NOT_FOUND);

    std::fs::write(&mode_file, "index-failure").unwrap();
    let unbindable = send(&env, &Spec::post("run", run_body(N2, "server.stop", json!({}), 8))).await;
    assert_eq!(unbindable.0, StatusCode::BAD_GATEWAY, "{}", unbindable.1);
    std::fs::write(&mode_file, "done").unwrap();

    let index_path = store.join("index.json");
    let before = std::fs::read(&index_path).unwrap();
    let mut different_job = receipts.clone();
    different_job.as_object_mut().unwrap().values_mut().next().unwrap()["job"] = json!("1111222233334444");
    std::fs::write(&receipt_path, different_job.to_string()).unwrap();
    let mismatch = send(&env, &Spec::post("run", run_body(N2, "server.stop", json!({}), 8))).await;
    assert_eq!(mismatch.0, StatusCode::BAD_GATEWAY, "{}", mismatch.1);
    assert_eq!(std::fs::read(&index_path).unwrap(), before);
    std::fs::write(&receipt_path, receipts.to_string()).unwrap();

    // Matching retry in the SAME running Web server restores the pruned index entry so job lookup returns 200.
    let same_replay = send(&env, &Spec::post("run", run_body(N2, "server.stop", json!({}), 8))).await;
    assert_eq!((same_replay.0, json_of(&same_replay.1)["job"].as_str()), (StatusCode::OK, Some(job_id.as_str())), "{}", same_replay.1);
    assert_eq!(member_calls(), calls_before);
    let (same_found, same_found_raw) = send(&env, &Spec::get(&format!("job?job={job_id}"))).await;
    assert_eq!(same_found, StatusCode::OK, "{same_found_raw}");
    assert_eq!(json_of(&same_found_raw)["job"]["id"], job_id.as_str());

    // A successful helper reply for the right job still has to identify its starter.
    let retained = std::fs::read(&index_path).unwrap();
    for admin in [Value::Null, json!({"id": "u1"}), json!({"id": "u2", "username": "other"})] {
        let mut entries: Value = serde_json::from_slice(&retained).unwrap();
        entries[0]["admin"] = admin;
        let bytes = serde_json::to_vec(&entries).unwrap();
        std::fs::write(&index_path, &bytes).unwrap();
        let calls = member_calls();
        let refused = send(&env, &Spec::post("run", run_body(N2, "server.stop", json!({}), 8))).await;
        assert_eq!(refused.0, StatusCode::BAD_GATEWAY, "{}", refused.1);
        assert!(json_of(&refused.1).get("job").is_none());
        assert_eq!(std::fs::read(&index_path).unwrap(), bytes);
        assert_eq!(member_calls(), calls);
    }
    std::fs::write(&index_path, retained).unwrap();

    // Prune again and verify cold replay after a Web restart also restores the entry.
    std::fs::write(store.join("index.json"), "[]").unwrap();
    assert_eq!(send(&env, &Spec::get(&format!("job?job={job_id}"))).await.0, StatusCode::NOT_FOUND);
    let replayed = crate::env("prod-member-pruned-replay", true, &[]).await;
    ragon_web_server::admin::runtime::install(&replayed.server, &home);
    let calls_before = member_calls();
    let replay = send(&replayed, &Spec::post("run", run_body(N2, "server.stop", json!({}), 8))).await;
    assert_eq!((replay.0, json_of(&replay.1)["job"].as_str()), (StatusCode::OK, Some(job_id.as_str())), "{}", replay.1);
    assert_eq!(member_calls(), calls_before);
    let index: Value = serde_json::from_str(&std::fs::read_to_string(store.join("index.json")).unwrap()).unwrap();
    assert_eq!((index[0]["node"].as_str(), index[0]["id"].as_str(), index[0]["action"].as_str()), (Some(N2), Some(job_id.as_str()), Some("server.stop")));
    let (found, found_raw) = send(&replayed, &Spec::get(&format!("job?job={job_id}"))).await;
    assert_eq!(found, StatusCode::OK, "{found_raw}");
    assert_eq!(json_of(&found_raw)["job"]["id"], job_id.as_str());
    assert_eq!(member_starts(), [job_id.clone()]);

    // A job settled after the list's snapshot keeps its terminal state when its member is
    // unreachable: the locked row is projected, never `unknown`.
    std::fs::write(&mode_file, "offline-settled").unwrap();
    let open_index = |state: &str| {
        let mut entries: Value = serde_json::from_str(&std::fs::read_to_string(store.join("index.json")).unwrap()).unwrap();
        entries[0]["state"] = json!(state);
        entries[0]["ended"] = Value::Null;
        std::fs::write(store.join("index.json"), entries.to_string()).unwrap();
    };
    open_index("running");
    let (status, settled) = send(&replayed, &Spec::get("jobs")).await;
    assert_eq!(status, StatusCode::OK, "{settled}");
    let settled = json_of(&settled)["jobs"][0].clone();
    assert_eq!((settled["id"].as_str(), settled["state"].as_str()), (Some(job_id.as_str()), Some("done")));
    let index: Value = serde_json::from_str(&std::fs::read_to_string(store.join("index.json")).unwrap()).unwrap();
    assert_eq!(index[0]["state"], "done");
    assert!(index[0].get("unknown").is_none());
    open_index("queued");
    let (status, detail) = send(&replayed, &Spec::get(&format!("job?job={job_id}"))).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(json_of(&detail)["job"]["state"], "done");
    assert!(lock_of(&replayed, N2).await.is_null());
}

/// Retries of nonce 8 (first sent to N2 as `server.stop`) aimed at another member, at the primary,
/// at another queued action, or at inline actions on local or member targets: each refused by the
/// primary's reservation/receipt before anything is sent or executed, and none takes or keeps a lock.
async fn retargeted_retries_start_nothing(env: &Env, store: &std::path::Path, window: &str) {
    let calls = || std::fs::read_to_string(store.join("member-calls.log")).unwrap_or_default().lines().count();
    let local_inline = || std::fs::read_to_string(store.join("local-inline.log")).unwrap_or_default().lines().count();
    let member_inline = || std::fs::read_to_string(store.join("member-inline.log")).unwrap_or_default().lines().count();
    let (before_calls, before_local_inline, before_member_inline) = (calls(), local_inline(), member_inline());
    let adapter = json!({ "repo": "sample-org/sample-adapter", "thirdParty": false });
    for (node, action, inputs) in [
        (N3, "server.stop", json!({})),
        (N1, "server.stop", json!({})),
        (N2, "adapter.install", adapter),
        (N1, "chat.stop", json!({})),
        (N2, "chat.stop", json!({})),
        (N3, "chat.stop", json!({})),
    ] {
        let (status, body) = send(env, &Spec::post("run", run_body(node, action, inputs, 8))).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{window}: {node} {action}: {body}");
        assert!(json_of(&body).get("job").is_none(), "{window}: {body}");
        assert!(lock_of(env, node).await.is_null(), "{window}: {node}");
    }
    assert_eq!(calls(), before_calls, "{window}: nothing reaches a member");
    assert_eq!(local_inline(), before_local_inline, "{window}: zero primary inline side effects");
    assert_eq!(member_inline(), before_member_inline, "{window}: zero member inline side effects");
    assert!(!store.join("local-starts.log").exists(), "{window}: nothing starts on the primary");
    let starts: Vec<String> = serde_json::from_str(&std::fs::read_to_string(store.join("member-starts.json")).unwrap()).unwrap();
    assert_eq!(starts, ["abcdef0123456789"], "{window}");
}

async fn send_raw(env: &Env, spec: &Spec) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(spec.method).uri(&spec.path).header(header::HOST, spec.host);
    if let Some(origin) = spec.origin {
        builder = builder.header(header::ORIGIN, origin);
    }
    if let Some(token) = spec.token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    for (name, value) in &spec.headers {
        builder = builder.header(*name, *value);
    }
    let body = match &spec.body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, spec.content_type);
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    let mut request = builder.body(body).unwrap();
    request.extensions_mut().insert(ConnectInfo(SocketAddr::new(spec.peer.parse::<IpAddr>().unwrap(), 50000)));
    let response = server::router(env.server.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, headers, bytes.to_vec())
}

#[cfg(unix)]
#[tokio::test]
async fn a44_support_bundle_download_only_and_local_runtime_verification() {
    use std::os::unix::fs::PermissionsExt;

    let env = env("a44-bundle-runtime", true, &[]).await;
    let home = env._dir.0.join("home");
    let cfg = home.join(".config/dreamference");
    let bin = home.join(".local/bin");
    let jobs_root = home.join(".local/state/dreamference/admin-jobs");
    std::fs::create_dir_all(cfg.join("nodes")).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&jobs_root).unwrap();
    std::fs::write(cfg.join("node-id"), format!("{N1}\n")).unwrap();
    std::fs::write(cfg.join("node-advertise.json"), r#"{"name":"Primary","auth":"primary","primary":null}"#).unwrap();
    std::fs::write(cfg.join("nodes").join(format!("{N2}.json")), format!(r#"{{"node":"{N2}","name":"Member","user":"u"}}"#)).unwrap();

    let job_done = "0123456789abcdef";
    let job_open = "fedcba9876543210";
    let job_done_dir = jobs_root.join(job_done);
    std::fs::create_dir_all(&job_done_dir).unwrap();
    // Minimal valid gzip payload carrying scrubbed sentinel bytes that must appear ONLY in download.
    let bundle_bytes: Vec<u8> = vec![
        0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x0b, 0xc9, 0xc8, 0x2c, 0x56,
        0x00, 0xa2, 0x44, 0x85, 0x92, 0xd4, 0xe2, 0x12, 0x00, 0x26, 0x38, 0xeb, 0x56, 0x0d, 0x00,
        0x00, 0x00,
    ];
    let bundle_path = job_done_dir.join("bundle.tar.gz");
    std::fs::write(&bundle_path, &bundle_bytes).unwrap();
    let expected_sha = {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(&bundle_bytes);
        h.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>()
    };

    let admin_bin = bin.join("ragon-admin");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, sys

N1 = "{N1}"
JOB_DONE = "{job_done}"
JOB_OPEN = "{job_open}"
SIZE = {size}
SHA = "{expected_sha}"

args = sys.argv[1:]
if args == ["admin-exec"]:
    req = json.loads(sys.stdin.read())
    op = req.get("op")
    if op in ("job.receipt", "job.reserve"):
        print(json.dumps({{"ok": True, "node": req["node"], "action": req["action"], "job": None}}))
    elif op == "job.claimed":
        print(json.dumps({{"ok": True, "claimed": False}}))
    elif op == "job.start":
        rec = {{
            "id": "1111222233334444",
            "node": req["node"],
            "action": req["action"],
            "admin": req["admin"],
            "started": "2026-12-06T00:00:00Z",
            "ended": None,
            "state": "queued",
        }}
        print(json.dumps({{"ok": True, "job": rec["id"], "node": req["node"], "record": rec}}))
    elif op == "job.status":
        jid = req.get("job")
        if jid == JOB_DONE:
            rec = {{
                "id": JOB_DONE,
                "node": N1,
                "action": "diag.bundle",
                "admin": {{"id": "u1", "username": "ana"}},
                "started": "2026-12-06T00:00:00Z",
                "ended": "2026-12-06T00:00:05Z",
                "state": "done",
                "result": {{
                    "ok": True,
                    "summary": "Support bundle ready for download.",
                    "fields": {{
                        "node": N1,
                        "fileName": f"ragon-support-{{N1}}-{{JOB_DONE}}.tar.gz",
                        "byteSize": SIZE,
                        "sha256": SHA,
                        "downloadOnly": True,
                    }},
                }},
            }}
            print(json.dumps({{"ok": True, "local": True, "record": rec}}))
        else:
            print(json.dumps({{"ok": False, "local": False, "refused": "no_job"}}))
    elif op == "job.bundle":
        jid = req.get("job")
        wanted = req.get("node")
        caller = (req.get("admin") or {{}}).get("id")
        if wanted not in (None, N1):
            print(json.dumps({{"ok": False, "local": True, "refused": "wrong_node"}}))
        elif jid == JOB_OPEN:
            print(json.dumps({{"ok": False, "local": True, "refused": "not_ready"}}))
        elif jid != JOB_DONE:
            print(json.dumps({{"ok": False, "local": False, "refused": "no_job"}}))
        elif caller != "u1":
            print(json.dumps({{"ok": False, "local": True, "refused": "unowned_job"}}))
        else:
            print(json.dumps({{
                "ok": True,
                "local": True,
                "node": N1,
                "job": JOB_DONE,
                "fileName": f"ragon-support-{{N1}}-{{JOB_DONE}}.tar.gz",
                "byteSize": SIZE,
                "sha256": SHA,
            }}))
    elif req.get("action") == "host.root-helper.install":
        print(json.dumps({{"ok": True, "summary": "sudo ragon-admin host root-helper install", "fields": {{"manual": "sudo ragon-admin host root-helper install"}}}}))
    else:
        print(json.dumps({{"ok": True, "summary": "ok", "fields": {{}}}}))
"#,
        size = bundle_bytes.len(),
    );
    std::fs::write(&admin_bin, script).unwrap();
    std::fs::set_permissions(&admin_bin, std::fs::Permissions::from_mode(0o700)).unwrap();

    ragon_web_server::admin::runtime::install(&env.server, &home);

    // Manual root-helper command and host.setup pass runtime root gate while server.start stays 503.
    let (manual_st, manual_body) = send(&env, &Spec::post("run", run_body(N1, "host.root-helper.install", json!({}), 1))).await;
    assert_eq!(manual_st, StatusCode::OK, "{manual_body}");
    assert_eq!(json_of(&manual_body)["result"]["fields"]["manual"], "sudo ragon-admin host root-helper install");

    let (setup_st, setup_body) = send(&env, &Spec::post("run", run_body(N1, "host.setup", json!({}), 2))).await;
    assert_eq!(setup_st, StatusCode::ACCEPTED, "{setup_body}");
    assert_eq!(json_of(&setup_body)["job"], "1111222233334444");

    // Non-admin user gets 404; foreign Origin gets 403.
    let (unauth_st, _, _) = send_raw(&env, &Spec::post(&format!("jobs/{job_done}/download"), json!({ "node": N1 })).as_token(CY)).await;
    assert_eq!(unauth_st, StatusCode::NOT_FOUND);

    let mut foreign = Spec::post(&format!("jobs/{job_done}/download"), json!({ "node": N1 }));
    foreign.origin = Some("https://evil.example");
    let (foreign_st, _, _) = send_raw(&env, &foreign).await;
    assert_eq!(foreign_st, StatusCode::FORBIDDEN);

    // Unowned job (Bo requesting Ana's bundle) gets 403 Forbidden.
    let (unowned_st, _, unowned_bytes) = send_raw(
        &env,
        &Spec::post(&format!("jobs/{job_done}/download"), json!({ "node": N1 })).as_token(BO),
    )
    .await;
    assert_eq!(unowned_st, StatusCode::FORBIDDEN);
    assert_eq!(json_of(&String::from_utf8_lossy(&unowned_bytes))["refused"], "unowned_job");
    assert_eq!(last_audit(&env)["result"], "refused: unowned job");

    // Wrong node gets 409 Conflict; unfinished job gets 409 Conflict.
    let (wrong_st, _, wrong_bytes) = send_raw(
        &env,
        &Spec::post(&format!("jobs/{job_done}/download"), json!({ "node": N2 })),
    )
    .await;
    assert_eq!(wrong_st, StatusCode::CONFLICT);
    assert_eq!(json_of(&String::from_utf8_lossy(&wrong_bytes))["refused"], "wrong_node");

    let (open_st, _, open_bytes) = send_raw(
        &env,
        &Spec::post(&format!("jobs/{job_open}/download"), json!({ "node": N1 })),
    )
    .await;
    assert_eq!(open_st, StatusCode::CONFLICT);
    assert_eq!(json_of(&String::from_utf8_lossy(&open_bytes))["refused"], "not_ready");

    // POST /api/admin/job returns metadata only, never bundle bytes.
    let (job_post_st, job_post_body) = send(&env, &Spec::post("job", json!({ "job": job_done }))).await;
    assert_eq!(job_post_st, StatusCode::OK, "{job_post_body}");
    assert_eq!(json_of(&job_post_body)["job"]["result"]["fields"]["downloadOnly"], true);
    assert!(json_of(&job_post_body)["job"]["result"]["fields"].get("bytes").is_none());

    // Authorized requesting admin receives exact binary attachment on both POST and GET.
    let (dl_st, dl_headers, dl_bytes) = send_raw(
        &env,
        &Spec::post(&format!("jobs/{job_done}/download"), json!({ "node": N1 })),
    )
    .await;
    assert_eq!(dl_st, StatusCode::OK);
    assert_eq!(dl_headers.get(header::CONTENT_TYPE).unwrap(), "application/gzip");
    assert_eq!(dl_headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
    assert!(
        dl_headers
            .get(header::CONTENT_DISPOSITION)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("attachment; filename=\"ragon-support-")
    );
    assert_eq!(dl_bytes, bundle_bytes);
    assert_eq!(last_audit(&env)["result"], "ok");
    assert!(!last_audit(&env).to_string().contains("bytesBase64"));

    let (get_st, _, get_bytes) = send_raw(
        &env,
        &Spec::get(&format!("jobs/{job_done}/download?node={N1}")),
    )
    .await;
    assert_eq!(get_st, StatusCode::OK);
    assert_eq!(get_bytes, bundle_bytes);

    // Tampered archive on disk fails SHA-256 verification closed with 502 Bad Gateway.
    let mut corrupted = bundle_bytes.clone();
    corrupted.push(0x99);
    std::fs::write(&bundle_path, corrupted).unwrap();
    let (tampered_st, _, _) = send_raw(
        &env,
        &Spec::post(&format!("jobs/{job_done}/download"), json!({ "node": N1 })),
    )
    .await;
    assert_eq!(tampered_st, StatusCode::BAD_GATEWAY);
}

#[cfg(unix)]
#[tokio::test]
async fn installed_ragon_admin_in_venv_without_local_bin_serves_rest_reads_and_writes() {
    use std::os::unix::fs::PermissionsExt;

    let env = env("prod-venv-admin-runner", true, &[]).await;
    let home = env._dir.0.join("venv-node-home");
    let config = home.join(".config/dreamference");
    let venv_bin = home.join(".local/share/dreamference/venv/bin");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&venv_bin).unwrap();
    std::fs::write(config.join("node-id"), N1).unwrap();
    std::fs::write(
        config.join("node-advertise.json"),
        r#"{"name":"MacNode","auth":"primary"}"#,
    )
    .unwrap();

    let admin_bin = venv_bin.join("ragon-admin");
    std::fs::write(
        &admin_bin,
        r#"#!/usr/bin/env python3
import json, os, sys

def reply(req, mode):
    op = req.get("op")
    if op == "job.receipt":
        return {"ok": True, "node": req["node"], "job": None}
    if op == "availability":
        return {
            "ok": True,
            "fields": {
                "platform": "darwin",
                "actions": {
                    "labs.list": {"state": "ready", "risk": "read", "minScope": "read"},
                    "labs.set": {"state": "ready", "risk": "change", "minScope": "operate"},
                    "server.stop": {"state": "platform", "risk": "change", "reason": "Linux only"},
                },
            },
        }
    if req.get("action") == "labs.list":
        return {
            "ok": True,
            "summary": f"{mode}:{os.getpid()}",
            "fields": {
                "switches": [
                    {
                        "name": "diffusion_sidecar",
                        "on": os.environ.get("USERPROFILE") == os.environ.get("HOME"),
                        "effect": f"pid={os.getpid()}",
                        "rollback": mode,
                    }
                ]
            },
        }
    return {"ok": True, "summary": f"{mode}:{os.getpid()}", "fields": {"changed": True}}

if sys.argv[1:] == ["admin-exec", "--read-worker"]:
    sys.stdout.write('{"ready":true,"mode":"read-only"}\n')
    sys.stdout.flush()
    for line in sys.stdin:
        req = json.loads(line)
        rid = req.pop("_rid", None)
        ans = reply(req, "warm")
        if rid is not None:
            ans["_rid"] = rid
        sys.stdout.write(json.dumps(ans) + "\n")
        sys.stdout.flush()
    sys.exit(0)

if sys.argv[1:] == ["admin-exec"]:
    req = json.loads(sys.stdin.read())
    sys.stdout.write(json.dumps(reply(req, "fresh")) + "\n")
    sys.exit(0)

sys.exit(2)
"#,
    )
    .unwrap();
    std::fs::set_permissions(&admin_bin, std::fs::Permissions::from_mode(0o700)).unwrap();

    ragon_web_server::admin::runtime::install(&env.server, &home);

    let (st_r1, body_r1) = send(&env, &Spec::post("run", run_body(N1, "labs.list", json!({}), 1))).await;
    assert_eq!(st_r1, StatusCode::OK, "{body_r1}");
    let (st_r2, body_r2) = send(&env, &Spec::post("run", run_body(N1, "labs.list", json!({}), 2))).await;
    assert_eq!(st_r2, StatusCode::OK, "{body_r2}");
    let j1 = json_of(&body_r1);
    let j2 = json_of(&body_r2);
    assert_eq!(j1["result"]["fields"]["switches"][0]["on"], json!(true));
    assert_eq!(j1["result"]["fields"]["switches"][0]["rollback"], json!("warm"));
    assert_eq!(j1["result"]["summary"], j2["result"]["summary"]);

    let (st_w, body_w) = send(
        &env,
        &Spec::post(
            "run",
            run_body(
                N1,
                "labs.set",
                json!({ "switch": "diffusion_sidecar", "on": true }),
                3,
            ),
        ),
    )
    .await;
    assert_eq!(st_w, StatusCode::OK, "{body_w}");
    let jw = json_of(&body_w);
    assert!(jw["result"]["summary"].as_str().unwrap().starts_with("fresh:"));
    assert_ne!(jw["result"]["summary"], j1["result"]["summary"]);
}

/// Bugs #6998 and #6916: a change whose runner wrote and then gave no answer is not a refusal. Both routes say so
/// with one code, also to a retry, which does not run it again; a runner's own refusal keeps `command_refused`.
/// The page reads these bodies in desktop/ui/src/admin/pages/accounts/AccountsPage.test.tsx.
#[cfg(unix)]
#[tokio::test]
#[ignore = "bug #6998"]
async fn a_change_whose_runner_gives_no_answer_is_answered_as_unconfirmed() {
    use std::os::unix::fs::PermissionsExt;

    let env = env("unconfirmed-change", true, &[]).await;
    let home = env._dir.0.join("node-home");
    let config = home.join(".config/dreamference");
    let bin = home.join(".local/bin");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(config.join("node-id"), N1).unwrap();
    std::fs::write(config.join("node-advertise.json"), r#"{"name":"studio","auth":"primary"}"#).unwrap();
    let writes = home.join("writes");
    let admin_bin = bin.join("ragon-admin");
    let script = r#"#!/usr/bin/env python3
import json, sys
req = json.loads(sys.stdin.read())
if req.get("op") == "job.receipt":
    print(json.dumps({"ok": True, "node": req["node"], "job": None}))
elif req["inputs"]["group"] == "refused":
    print(json.dumps({"ok": False, "summary": "No such group."}))
else:
    with open(WRITES, "a") as log:
        log.write(req["inputs"]["group"] + "\n")
"#;
    std::fs::write(&admin_bin, script.replace("WRITES", &json!(writes).to_string())).unwrap();
    std::fs::set_permissions(&admin_bin, std::fs::Permissions::from_mode(0o700)).unwrap();
    ragon_web_server::admin::runtime::install(&env.server, &home);

    let summary = "The node did not confirm the action's result.";
    let on_v1 = |group: &str, id: u32| {
        let mut save = Spec::post(&format!("v1/nodes/{N1}/account-groups:set"), json!({ "group": group, "sessions": 4 }));
        save.headers.push(("idempotency-key", uuid(id).leak()));
        save
    };
    for _ in 0..2 {
        let (status, body) = send(&env, &on_v1("crew", 51)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        let error = &json_of(&body)["error"];
        assert_eq!((&error["code"], &error["message"]), (&json!("outcome_unconfirmed"), &json!(summary)), "{body}");
    }
    for _ in 0..2 {
        let (status, body) = send(&env, &Spec::post("run", run_body(N1, "node.group.set", json!({ "group": "ops", "sessions": 4 }), 52))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let answer = json_of(&body);
        assert_eq!((&answer["ok"], &answer["result"]), (&json!(false), &json!({ "ok": false, "refused": "outcome_unconfirmed", "summary": summary })), "{body}");
    }
    assert_eq!(std::fs::read_to_string(&writes).unwrap(), "crew\nops\n");

    let (status, body) = send(&env, &on_v1("refused", 53)).await;
    assert_eq!((status, &json_of(&body)["error"]["code"]), (StatusCode::BAD_REQUEST, &json!("command_refused")), "{body}");
}

/// Tracker #1913 and #2537: the records are what the node's `job.status` answers, with `changed` inside `fields`.
#[tokio::test]
async fn a_failed_update_says_whether_the_version_changed() {
    let (env, board) = with_board("rollback-changed").await;
    let line = "The previous version is installed, but version 0.9.12 failed its health check.";
    let id = "eeeeeeeeeeeeeeee";
    for (action, fields, expected) in [
        ("update.rollback", json!({ "changed": true }), json!({ "summary": line, "changed": true })),
        ("update.rollback", json!({ "changed": false }), json!({ "summary": line, "changed": false })),
        // Not known, so nothing is claimed.
        ("update.rollback", json!({}), Value::Null),
        ("update.run", json!({ "changed": true }), json!({ "summary": line, "changed": true })),
        ("update.run", json!({ "changed": false }), json!({ "summary": line, "changed": false })),
        ("update.roll", json!({ "changed": true }), json!({ "summary": line, "changed": true })),
        ("update.roll", json!({ "changed": false }), json!({ "summary": line, "changed": false })),
        ("update.run", json!({}), Value::Null),
    ] {
        let mut record = entry(id, N1, action, "failed", "2026-12-01T11:00:00Z");
        record["result"] = json!({ "ok": false, "summary": line, "fields": fields });
        {
            let mut entries = board.entries.lock().unwrap();
            entries.retain(|entry| entry["id"] != id);
            entries.push(record);
        }
        let (status, body) = send(&env, &Spec::get(&format!("v1/nodes/{N1}/operations/{id}"))).await;
        let shown = json_of(&body);
        assert_eq!((status, &shown["state"]), (StatusCode::OK, &json!("failed")), "{body}");
        assert_eq!((&shown["result"], &shown["error"]["message"]), (&expected, &json!(line)), "{action} {fields}");
    }
}

/// Tracker #1983: succeeded job records store `changed` under `result.fields.changed` (as `cluster_index_actions.py` does).
#[tokio::test]
async fn a_succeeded_operation_projects_the_stored_changed_value() {
    let (env, board) = with_board("succeeded-changed").await;
    let line = "Memory budget remains 1024 MB.";
    let id = "ffffffffffffffff";
    for (result, expected_changed, expected_restart) in [
        (
            json!({ "ok": true, "summary": line, "fields": { "memoryMb": 1024, "changed": false } }),
            false,
            None,
        ),
        (
            json!({ "ok": true, "summary": line, "fields": { "memoryMb": 2048, "changed": true } }),
            true,
            None,
        ),
        (
            json!({ "ok": true, "summary": line, "fields": { "changed": true, "restartRequired": true } }),
            true,
            Some(true),
        ),
        (json!({ "ok": true, "summary": line, "fields": {} }), true, None),
        (json!({ "ok": true, "summary": line, "changed": false }), false, None),
    ] {
        let mut record = entry(id, N1, "index.budget", "done", "2026-12-01T11:00:00Z");
        record["result"] = result.clone();
        {
            let mut entries = board.entries.lock().unwrap();
            entries.retain(|entry| entry["id"] != id);
            entries.push(record);
        }
        let (status, body) = send(&env, &Spec::get(&format!("v1/nodes/{N1}/operations/{id}"))).await;
        let shown = json_of(&body);
        assert_eq!((status, &shown["state"]), (StatusCode::OK, &json!("succeeded")), "{body}");
        assert_eq!(shown["result"]["summary"], json!(line), "{result}");
        assert_eq!(shown["result"]["changed"], json!(expected_changed), "{result}");
        assert_eq!(
            shown["result"].get("restartRequired").and_then(Value::as_bool),
            expected_restart,
            "{result}"
        );
    }
}

#[tokio::test]
async fn operations_list_newest_first_read_by_node_and_refuse_what_they_do_not_know() {
    let (env, _board) = with_board("operations").await;
    let (status, body) = send(&env, &Spec::get(&format!("v1/nodes/{N1}/operations"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let page = json_of(&body);
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.iter().map(|i| i["id"].as_str().unwrap()).collect::<Vec<_>>(), [JOB1, JOB2]);
    assert_eq!((items[0]["state"].as_str(), items[1]["state"].as_str()), (Some("succeeded"), Some("running")));
    assert_eq!(items[0]["cancellable"], false);
    assert_eq!(items[1]["cancellable"], true);
    assert!(page["nextPageToken"].is_null());

    let (_, body) = send(&env, &Spec::get(&format!("v1/nodes/{N1}/operations?state=running&pageSize=1"))).await;
    assert_eq!(json_of(&body)["items"][0]["id"], JOB2);
    let (_, body) = send(&env, &Spec::get(&format!("v1/nodes/{N1}/operations?pageSize=1"))).await;
    let cursor = json_of(&body)["nextPageToken"].as_str().unwrap().to_owned();
    let (_, body) = send(&env, &Spec::get(&format!("v1/nodes/{N1}/operations?pageSize=1&pageToken={cursor}"))).await;
    assert_eq!(json_of(&body)["items"][0]["id"], JOB2);
    let moved = Spec::get(&format!("v1/nodes/{N1}/operations?pageSize=1&state=running&pageToken={cursor}"));
    assert_eq!(send(&env, &moved).await.0, StatusCode::BAD_REQUEST);
    for bad in ["notAField=1", "state=done", "pageSize=0", "state=running&state=failed"] {
        let status = send(&env, &Spec::get(&format!("v1/nodes/{N1}/operations?{bad}"))).await.0;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }

    let (status, body) = send(&env, &Spec::get(&format!("v1/nodes/{N1}/operations/{JOB2}"))).await;
    assert_eq!((status, json_of(&body)["action"].as_str()), (StatusCode::OK, Some("update.run")));
    for missing in [format!("v1/nodes/{N1}/operations/{JOB3}"), format!("v1/nodes/{N1}/operations/dddddddddddddddd")] {
        assert_eq!(send(&env, &Spec::get(&missing)).await.0, StatusCode::NOT_FOUND, "{missing}");
    }
    let artifact = Spec::get(&format!("v1/nodes/{N1}/operations/{JOB1}/artifact"));
    assert_eq!(send(&env, &artifact).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_operation_log_pages_by_sequence_and_a_cancel_is_acknowledged() {
    let (env, board) = with_board("operation-log").await;
    board.logs.lock().unwrap().insert(JOB2.into(), (vec!["one".into(), "two".into(), "three".into()], false));
    let path = format!("v1/nodes/{N1}/operations/{JOB2}/log");
    let (status, body) = send(&env, &Spec::get(&format!("{path}?pageSize=2"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let page = json_of(&body);
    assert_eq!(page["items"][1]["sequence"], 2);
    assert_eq!(page["nextPageToken"], "2");
    let (_, body) = send(&env, &Spec::get(&format!("{path}?pageToken=2"))).await;
    assert_eq!((json_of(&body)["items"][0]["text"].as_str(), json_of(&body)["items"][0]["sequence"].as_u64()), (Some("three"), Some(3)));
    let (_, body) = send(&env, &Spec::get(&format!("{path}?after=3"))).await;
    assert_eq!(json_of(&body)["items"], json!([]));
    assert_eq!(send(&env, &Spec::get(&format!("{path}?after=x"))).await.0, StatusCode::BAD_REQUEST);
    for past in ["after=9", "pageToken=9", "after=2147483647"] {
        let (status, body) = send(&env, &Spec::get(&format!("{path}?{past}"))).await;
        assert_eq!(status, StatusCode::OK, "{past}: {body}");
        assert_eq!(json_of(&body), json!({"items": [], "nextPageToken": null}), "{past}");
    }
    for huge in ["after=2147483648", "after=18446744073709551615", "pageToken=2147483648"] {
        assert_eq!(send(&env, &Spec::get(&format!("{path}?{huge}"))).await.0, StatusCode::BAD_REQUEST, "{huge}");
    }
    board.logs.lock().unwrap().insert(JOB2.into(), ((0..60).map(|n| n.to_string()).collect(), false));
    let (_, body) = send(&env, &Spec::get(&path)).await;
    assert_eq!(json_of(&body)["items"].as_array().unwrap().len(), 50, "the described default page");
    board.logs.lock().unwrap().insert(JOB2.into(), (vec!["one".into(), "two".into(), "three".into()], false));

    board.cancel_state.lock().unwrap().replace("running".into());
    let mut cancel = Spec::post(&format!("v1/nodes/{N1}/operations/{JOB2}:cancel"), json!({}));
    assert_eq!(send(&env, &cancel).await.0, StatusCode::BAD_REQUEST, "no Idempotency-Key");
    let mut named = cancel.clone();
    named.headers.push(("idempotency-key", "not-a-request-id"));
    assert_eq!(send(&env, &named).await.0, StatusCode::BAD_REQUEST, "the ID is a UUID");
    cancel.headers.push(("idempotency-key", Box::leak(uuid(77).into_boxed_str())));
    for kind in ["text/plain", "application/x-www-form-urlencoded"] {
        let plain = Spec { content_type: kind, ..cancel.clone() };
        assert_eq!(send(&env, &plain).await.0, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{kind}");
    }
    assert!(board.cancelled.lock().unwrap().is_empty());
    let (status, body) = send(&env, &cancel).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(json_of(&body)["state"], "cancelling");
    assert_eq!(board.cancelled.lock().unwrap().len(), 1);
    assert_eq!(send(&env, &cancel).await.0, StatusCode::ACCEPTED);
    assert_eq!(board.cancelled.lock().unwrap().len(), 1, "the retry cancels nothing again");
    let elsewhere = Spec { path: format!("/api/admin/v1/nodes/{N1}/operations/{JOB3}:cancel"), ..cancel };
    assert_eq!(send(&env, &elsewhere).await.0, StatusCode::NOT_FOUND);
    assert_eq!(board.cancelled.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_ended_or_uncancellable_operation_is_never_told_to_stop_and_a_bundle_downloads() {
    let (env, board) = with_board("operation-ends").await;
    let (bundle_job, restore) = ("dddddddddddddddd", "eeeeeeeeeeeeeeee");
    board.entries.lock().unwrap().extend([
        entry(bundle_job, N1, "diag.bundle", "done", "2026-12-01T11:00:00Z"),
        entry(restore, N1, "backup.restore", "running", "2026-12-01T12:00:00Z"),
    ]);
    let cancel = |id: &str, nonce| {
        let mut request = Spec::post(&format!("v1/nodes/{N1}/operations/{id}:cancel"), json!({}));
        request.headers.push(("idempotency-key", Box::leak(uuid(nonce).into_boxed_str())));
        request
    };
    // Also for an ended job: an ID that started a job cannot cancel, and is not used up by trying.
    *board.id_taken.lock().unwrap() = true;
    assert_eq!(send(&env, &cancel(JOB1, 81)).await.0, StatusCode::CONFLICT);
    *board.id_taken.lock().unwrap() = false;
    let (status, body) = send(&env, &cancel(JOB1, 81)).await;
    assert_eq!((status, json_of(&body)["state"].as_str()), (StatusCode::ACCEPTED, Some("succeeded")));
    assert_eq!(send(&env, &cancel(JOB1, 81)).await, (status, body), "a retry gets the first answer");
    assert_eq!(send(&env, &cancel(bundle_job, 81)).await.0, StatusCode::CONFLICT, "an ID names one cancel");
    assert_eq!(send(&env, &cancel(restore, 82)).await.0, StatusCode::CONFLICT);
    let absent = send(&env, &Spec::get(&format!("v1/nodes/{N1}/operations/ffffffffffffffff"))).await;
    assert_eq!(absent, (StatusCode::NOT_FOUND, "Not found.\n".to_owned()));
    assert!(board.cancelled.lock().unwrap().is_empty());

    board.bundle.lock().unwrap().replace(ragon_web_server::admin::BundleDownload {
        node: N1.into(),
        file_name: "support.tar.gz".into(),
        bytes: vec![0x1f, 0x8b, 8, 0],
    });
    let artifact = Spec::get(&format!("v1/nodes/{N1}/operations/{bundle_job}/artifact"));
    let (status, _) = send(&env, &artifact).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(send(&env, &artifact.as_token(BO)).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn f7_admin_job_with_log_lines_writes_one_audit_line_per_admin_and_job() {
    let (env, board) = with_board("f7-job-log-audit").await;

    // 1. `admin/job` without `log` (or with empty `log`) writes no `admin/log` audit line.
    let before = env.audit.0.lock().unwrap().len();
    let (st_no_log, _) = send(&env, &Spec::post("job", json!({ "job": JOB1 }))).await;
    assert_eq!(st_no_log, StatusCode::OK);
    assert_eq!(env.audit.0.lock().unwrap().len(), before);

    board
        .entries
        .lock()
        .unwrap()
        .iter_mut()
        .find(|e| e["id"] == JOB1)
        .unwrap()["log"] = json!([]);
    let (st_empty_log, _) = send(&env, &Spec::get(&format!("job?job={JOB1}"))).await;
    assert_eq!(st_empty_log, StatusCode::OK);
    assert_eq!(env.audit.0.lock().unwrap().len(), before);

    // 2. Once `admin/job` returns non-empty `log` lines, it writes one `admin/log` audit line
    //    matching the `admin/logTicket` / `admin/log` shape, and does not repeat on 2 s polls.
    board
        .entries
        .lock()
        .unwrap()
        .iter_mut()
        .find(|e| e["id"] == JOB1)
        .unwrap()["log"] = json!(["step 1", "step 2"]);

    let (st_first, body_first) = send(&env, &Spec::post("job", json!({ "job": JOB1 }))).await;
    assert_eq!(st_first, StatusCode::OK, "{body_first}");
    assert_eq!(json_of(&body_first)["job"]["log"], json!(["step 1", "step 2"]));
    assert_eq!(env.audit.0.lock().unwrap().len(), before + 1);
    let line = last_audit(&env);
    assert_eq!(
        (
            line["node"].as_str(),
            line["action"].as_str(),
            line["risk"].as_str(),
            line["result"].as_str(),
            line["job"].as_str(),
            line["user"].as_str(),
            line["userId"].as_str(),
        ),
        (
            Some(N1),
            Some("admin/log"),
            Some("read"),
            Some("ok"),
            Some(JOB1),
            Some("ana"),
            Some("u1"),
        )
    );
    assert_eq!(line["inputs"], json!({}));
    assert_eq!(line["stepUp"], json!(false));

    // Repeated poll by the same admin for the same job does not add duplicate audit lines.
    let (st_poll, _) = send(&env, &Spec::get(&format!("job?job={JOB1}"))).await;
    assert_eq!(st_poll, StatusCode::OK);
    assert_eq!(env.audit.0.lock().unwrap().len(), before + 1);

    // A second admin reading the same job's log writes one audit line for that second admin.
    let (st_bo, _) = send(&env, &Spec::post("job", json!({ "job": JOB1 })).as_token(BO)).await;
    assert_eq!(st_bo, StatusCode::OK);
    assert_eq!(env.audit.0.lock().unwrap().len(), before + 2);
    let bo_line = last_audit(&env);
    assert_eq!(
        (bo_line["action"].as_str(), bo_line["job"].as_str(), bo_line["user"].as_str(), bo_line["userId"].as_str()),
        (Some("admin/log"), Some(JOB1), Some("bo"), Some("u2"))
    );
}
