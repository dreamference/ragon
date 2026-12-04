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

/// A stand-in accounts service: `GET /ragon/v1/users/me` answers from `users` by Bearer token.
async fn accounts(users: Arc<Mutex<HashMap<String, Value>>>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            let users = users.clone();
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 8192];
                let n = stream.read(&mut buffer).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buffer[..n]).to_string();
                let token = head
                    .lines()
                    .find_map(|line| line.strip_prefix("Authorization: Bearer ").map(|token| token.trim().to_string()))
                    .unwrap_or_default();
                let found = users.lock().unwrap().get(&token).cloned();
                let (status, body) = match found {
                    Some(profile) if head.starts_with("GET /internal/admin/identity ") => ("200 OK", profile.to_string()),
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
    json!({ "node": node, "action": action, "inputs": inputs, "nonce": uuid(nonce) })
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
}

impl JobBoard for Board {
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
    fn cancel(&self, id: &str, by_id: &str, by_name: &str) -> ragon_web_server::admin::Boxed<Result<Value, JobError>> {
        if let Some(reason) = self.refuse_cancel.lock().unwrap().clone() {
            return Box::pin(async move { Err(JobError::Refused(reason)) });
        }
        self.cancelled.lock().unwrap().push((id.to_string(), by_id.to_string(), by_name.to_string()));
        let state = self.cancel_state.lock().unwrap().clone().unwrap_or_else(|| "cancelled".into());
        let mut entries = self.entries.lock().unwrap();
        let found = entries.iter_mut().find(|e| e["id"] == id).map(|e| {
            e["state"] = json!(state);
            e.clone()
        });
        Box::pin(async move { found.ok_or(JobError::Missing) })
    }
    fn log(&self, id: &str, from: usize) -> ragon_web_server::admin::Boxed<Result<LogChunk, JobError>> {
        let found = self.logs.lock().unwrap().get(id).cloned();
        Box::pin(async move {
            let (lines, ended) = found.ok_or(JobError::Missing)?;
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

#[tokio::test]
async fn with_no_job_store_connected_every_job_route_says_not_available_yet() {
    let env = env("noboard", true, &[]).await;
    assert_eq!(send(&env, &Spec::get("jobs")).await.0, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(send(&env, &Spec::get(&format!("job?job={JOB1}"))).await.0, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(send(&env, &Spec::post("logTicket", json!({ "job": JOB1 }))).await.0, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(send(&env, &Spec::post("cancel", json!({ "job": JOB1, "nonce": uuid(1) }))).await.0, StatusCode::NOT_IMPLEMENTED);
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
    json!({ "node": N1, "action": "node.primary", "inputs": { "primaryId": N2 }, "nonce": uuid(nonce), "stepUp": "good" })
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
    let pin = json!({ "node": N1, "action": "node.primary", "inputs": { "self": true }, "nonce": uuid(2), "stepUp": "good" });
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
    env.server.admin.clock.advance(59);
    assert!(open(port, JOB1, &format!("ticket={early}"), Some(OWN)).await.is_ok());
    env.server.admin.clock.advance(2);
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
