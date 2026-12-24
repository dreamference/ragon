//! Admin REST API v1 route, scope and destructive confirmation tests for X14 batch 3:
//! `update.check`, `update.run`, `update.restart`, `update.roll`, `update.rollback`,
//! `update.full`, `node.reboot`, `node.shutdown` and `services.restart`.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use ragon_web_server::admin::{
    AuditSink, Boxed, Directory, Fleet, KeyStore, NodeInfo, RunAnswer, RunRequest, Runner, StepUp,
    StepUpFail,
};
use ragon_web_server::auth;
use ragon_web_server::server::{self, Config, Server};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

const N1: &str = "11111111-1111-4111-8111-111111111111";
const HOST: &str = "127.0.0.1:3100";
const ANA: &str = "e30.eyJhdWQiOiJyYWdvbi13ZWIifQ.ana";

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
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
    fn run(&self, request: RunRequest) -> Boxed<RunAnswer> {
        self.runs.lock().unwrap().push(request);
        let ans = self.answer.lock().unwrap().clone();
        Box::pin(async move { ans })
    }
}

struct Tokens;
impl StepUp for Tokens {
    fn has_password(&self, _user_id: &str) -> bool {
        true
    }
    fn consume(
        &self,
        _user_id: &str,
        _action: &str,
        _hash: &str,
        _node: &str,
        token: &str,
    ) -> Result<(), StepUpFail> {
        if token == "good" {
            Ok(())
        } else {
            Err(StepUpFail::Invalid)
        }
    }
}

struct Roles;
impl Directory for Roles {
    fn role_of(&self, username: &str) -> Option<String> {
        (username == "ana").then(|| "admin".to_string())
    }
}

struct Nodes(Vec<NodeInfo>);
impl Fleet for Nodes {
    fn nodes(&self) -> Vec<NodeInfo> {
        self.0.clone()
    }
    fn primary(&self) -> Option<String> {
        self.0.first().map(|n| n.id.clone())
    }
}

struct Env {
    server: Arc<Server>,
    _dir: Scratch,
    runs: Arc<Mutex<Vec<RunRequest>>>,
    answer: Arc<Mutex<RunAnswer>>,
}

async fn start_accounts(users: Arc<Mutex<HashMap<String, Value>>>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let counter = Arc::new(Mutex::new(0usize));
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            let users = users.clone();
            let counter = counter.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = stream.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 || buf.len() > 8192 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let req = String::from_utf8_lossy(&buf);
                    if let Some((hdrs, body)) = req.split_once("\r\n\r\n") {
                        let len = hdrs
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.eq_ignore_ascii_case("Content-Length")
                                    .then(|| v.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                        if body.len() >= len {
                            break;
                        }
                    }
                }
                let head = String::from_utf8_lossy(&buf);
                let token = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("authorization")
                            .then(|| v.trim().strip_prefix("Bearer ").map(|t| t.trim().to_string()))?
                    })
                    .unwrap_or_default();
                let fields: Value = head
                    .split("\r\n\r\n")
                    .nth(1)
                    .and_then(|t| serde_json::from_str(t).ok())
                    .unwrap_or_default();
                let (status, body) = {
                    let mut map = users.lock().unwrap();
                    match map.get(&token).cloned() {
                        Some(profile) if head.starts_with("GET /internal/admin/keys ") => {
                            let hashes: Vec<String> = map
                                .iter()
                                .filter(|(_, candidate)| {
                                    candidate["admin_key"] == true
                                        && candidate["user_id"] == profile["user_id"]
                                })
                                .map(|(k, _)| auth::sha256_hex(k))
                                .collect();
                            ("200 OK", json!({ "hashes": hashes }).to_string())
                        }
                        Some(mut profile) if head.starts_with("POST /internal/admin/keys ") => {
                            let mut seq = counter.lock().unwrap();
                            *seq += 1;
                            let name = fields["name"].as_str().unwrap_or("k");
                            let key = format!("rgn-{name}-x14-3-{}", *seq);
                            profile["admin_key"] = json!(true);
                            profile["key_name"] = json!(name);
                            map.insert(key.clone(), profile);
                            ("200 OK", json!({ "key": key }).to_string())
                        }
                        Some(profile)
                            if head.starts_with("GET /internal/admin/identity ")
                                || head.starts_with("GET /ragon/v1/users/me ") =>
                        {
                            ("200 OK", profile.to_string())
                        }
                        _ => ("401 Unauthorized", "{}".to_string()),
                    }
                };
                let reply = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes()).await;
            });
        }
    });
    addr
}

async fn setup(tag: &str) -> Env {
    let dir = PathBuf::from("/tmp").join(format!("lw-x14-3-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let users: Arc<Mutex<HashMap<String, Value>>> = Arc::default();
    users.lock().unwrap().insert(
        ANA.into(),
        json!({ "user_id": "u1", "username": "ana", "role": "admin" }),
    );
    let config = Config {
        accounts_addr: start_accounts(users).await,
        ..Config::for_test(&dir, dir.join("home"), 3100)
    };
    let server = Server::new(config).unwrap();
    let runs: Arc<Mutex<Vec<RunRequest>>> = Arc::default();
    let answer = Arc::new(Mutex::new(RunAnswer::Done {
        result: json!({ "ok": true, "summary": "done", "fields": { "changed": true } }),
    }));
    let store = Arc::new(KeyStore::new(server.admin.clock.clone(), None));
    {
        let (runs, answer) = (runs.clone(), answer.clone());
        server.admin.set_parts(move |parts| {
            parts.runner = Arc::new(Recorder { runs, answer });
            parts.audit = Arc::new(Memory::default());
            parts.step_up = Arc::new(Tokens);
            parts.keys = store;
            parts.fleet = Arc::new(Nodes(vec![NodeInfo {
                id: N1.into(),
                name: "studio".into(),
            }]));
            parts.directory = Arc::new(Roles);
            parts.ask_model = "127.0.0.1:9".into();
        });
    }
    Env {
        server,
        _dir: Scratch(dir),
        runs,
        answer,
    }
}

async fn call(
    env: &Env,
    method: &str,
    subpath: &str,
    token: &str,
    body: Option<Value>,
    nonce: Option<u32>,
    step_up: bool,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(format!("/api/admin/v1/nodes/{N1}/{subpath}"))
        .header(header::HOST, HOST)
        .header(header::ORIGIN, "http://127.0.0.1:3100")
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    if let Some(n) = nonce {
        builder = builder.header("idempotency-key", format!("00000000-0000-4000-8000-{n:012}"));
    }
    if step_up {
        builder = builder.header("admin-step-up", "good");
    }
    let req_body = match body {
        Some(v) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let mut req = builder.body(req_body).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::new("127.0.0.1".parse::<IpAddr>().unwrap(), 50000)));
    let resp = server::router(env.server.clone()).oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

async fn mint_key(env: &Env, name: &str, scope: &str, actions: &[&str], nonce: u32) -> String {
    let (status, body) = call(
        env,
        "POST",
        "admin-keys:mint",
        ANA,
        Some(json!({
            "name": name,
            "scope": scope,
            "actions": actions,
            "expires": "1d",
            "confirm": { "action": "admin.key.mint", "nodeId": N1, "target": name }
        })),
        Some(nonce),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["result"]["once"]["key"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn x14_batch3_updates_and_services_scopes() {
    let env = setup("upd-scopes").await;
    let read_key = mint_key(&env, "reader", "read", &["update.check"], 1).await;
    let op_key = mint_key(
        &env,
        "operator",
        "operate",
        &[
            "update.run",
            "update.restart",
            "update.roll",
            "update.rollback",
            "services.restart",
        ],
        2,
    )
    .await;

    *env.answer.lock().unwrap() = RunAnswer::Done {
        result: json!({
            "ok": true,
            "summary": "up to date",
            "fields": { "installedVersion": "0.9.11", "latestVersion": "0.9.11", "items": [] }
        }),
    };
    let (st_chk, body_chk) = call(&env, "POST", "updates:check", &read_key, Some(json!({})), Some(10), false).await;
    assert_eq!(st_chk, StatusCode::OK, "{body_chk}");
    assert_eq!(env.runs.lock().unwrap().last().unwrap().action, "update.check");

    let (st_forbid, _) = call(&env, "POST", "updates:run", &read_key, Some(json!({})), Some(11), false).await;
    assert_eq!(st_forbid, StatusCode::FORBIDDEN);

    *env.answer.lock().unwrap() = RunAnswer::Done {
        result: json!({ "ok": true, "summary": "restarted", "fields": { "changed": true } }),
    };
    let (st_svc, body_svc) = call(
        &env,
        "POST",
        "services:restart",
        &op_key,
        Some(json!({ "node": N1, "service": "web" })),
        Some(12),
        false,
    )
    .await;
    assert_eq!(st_svc, StatusCode::OK, "{body_svc}");
    assert_eq!(env.runs.lock().unwrap().last().unwrap().action, "services.restart");

    for (idx, (tag, subpath, body, action_id)) in [
        ("run", "updates:run", json!({}), "update.run"),
        ("rst", "updates:restart", json!({ "which": "web" }), "update.restart"),
        ("roll", "updates:roll", json!({ "nodes": [N1] }), "update.roll"),
        ("rb", "updates:rollback", json!({ "nodes": [N1] }), "update.rollback"),
    ]
    .into_iter()
    .enumerate()
    {
        let sub_env = setup(tag).await;
        let sub_key = mint_key(&sub_env, "op", "operate", &[action_id], 1).await;
        *sub_env.answer.lock().unwrap() = RunAnswer::Started {
            job: format!("job-upd-{idx}"),
            member: false,
        };
        let (st, resp) = call(&sub_env, "POST", subpath, &sub_key, Some(body), Some(20), false).await;
        assert_eq!(st, StatusCode::ACCEPTED, "{subpath}: {resp}");
        assert_eq!(sub_env.runs.lock().unwrap().last().unwrap().action, action_id);
    }
}

fn confirmed_rollback() -> Value {
    json!({
        "nodes": [N1], "installed": "0.9.13-b", "previous": "0.9.12-a",
        "confirm": { "action": "update.rollback", "nodeId": N1, "target": N1 },
    })
}

/// Tracker #1837: the rollback that names a version runs as root, so an administrator confirms it afresh.
#[tokio::test]
async fn a_rollback_to_a_kept_version_takes_an_administrator_and_no_key() {
    let env = setup("rollback-key").await;
    let operate = mint_key(&env, "op", "operate", &["update.rollback"], 1).await;
    let admin = mint_key(&env, "adm", "admin", &["update.rollback"], 2).await;
    let before = env.runs.lock().unwrap().len();
    let mut nonce = 20;
    let named = [confirmed_rollback(), json!({ "nodes": [N1], "previous": "0.9.12-a" }), json!({ "nodes": [N1], "installed": "0.9.13-b" })];
    for key in [&operate, &admin] {
        for body in &named {
            for step_up in [false, true] {
                nonce += 1;
                let (status, answer) = call(&env, "POST", "updates:rollback", key, Some(body.clone()), Some(nonce), step_up).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
            }
        }
    }
    let mut unconfirmed = confirmed_rollback();
    unconfirmed.as_object_mut().unwrap().remove("confirm");
    for (body, step_up) in [(confirmed_rollback(), false), (unconfirmed, true)] {
        nonce += 1;
        let (status, answer) = call(&env, "POST", "updates:rollback", ANA, Some(body), Some(nonce), step_up).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{answer}");
    }
    assert_eq!(env.runs.lock().unwrap().len(), before, "refused before dispatch");

    // The older restore keeps what it had.
    let (status, answer) = call(&env, "POST", "updates:rollback", &operate, Some(json!({ "nodes": [N1] })), Some(50), false).await;
    assert!(status.is_success(), "{status} {answer}");
    let (status, answer) = call(&env, "POST", "updates:rollback", ANA, Some(confirmed_rollback()), Some(51), true).await;
    assert!(status.is_success(), "{status} {answer}");
    assert_eq!(env.runs.lock().unwrap().len(), before + 2);
}

/// Tracker #218, D2, D8 and D9: the node's refusals of a rollback, and who may not ask.
#[tokio::test]
async fn a_rollback_the_node_refuses_keeps_its_status_and_code() {
    let env = setup("rollback").await;
    let inputs = json!({ "nodes": [N1], "installed": "0.9.13-b", "previous": "0.9.12-a" });
    let body = confirmed_rollback();
    for (nonce, code, expected) in [
        (20, "confirmation_required", StatusCode::PRECONDITION_REQUIRED),
        (21, "stale_confirmation", StatusCode::CONFLICT),
        (22, "rollback_disabled", StatusCode::CONFLICT),
    ] {
        *env.answer.lock().unwrap() = RunAnswer::Done {
            result: json!({ "ok": false, "refused": code, "summary": "Nothing was changed.", "fields": {} }),
        };
        let (status, answer) = call(&env, "POST", "updates:rollback", ANA, Some(body.clone()), Some(nonce), true).await;
        assert_eq!((status, &answer["error"]["code"]), (expected, &json!(code)), "{answer}");
        assert_eq!(answer["error"]["message"], "Nothing was changed.");
        // The two versions are missing, not the name of a target.
        let fields = json!([{ "field": "installed", "reason": "required" }, { "field": "previous", "reason": "required" }]);
        assert_eq!(answer["error"].get("fields"), (code == "confirmation_required").then_some(&fields), "{answer}");
    }
    // The node gets the confirmed versions as they were sent.
    assert_eq!(env.runs.lock().unwrap().last().unwrap().inputs, inputs);

    let before = env.runs.lock().unwrap().len();
    let reader = mint_key(&env, "reader", "read", &["host.check"], 2).await;
    let (status, _) = call(&env, "POST", "updates:rollback", &reader, Some(body), Some(23), false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(env.runs.lock().unwrap().len(), before);
}

#[tokio::test]
async fn x14_batch3_manual_update_full_and_destructive_power_confirm() {
    let env = setup("pwr").await;

    // `update.full`, `node.reboot` and `node.shutdown` refuse API key minting (`scope: null`).
    for forbidden in ["update.full", "node.reboot", "node.shutdown"] {
        let (st, _) = call(
            &env,
            "POST",
            "admin-keys:mint",
            ANA,
            Some(json!({
                "name": "bad",
                "scope": "admin",
                "actions": [forbidden],
                "expires": "1d",
                "confirm": { "action": "admin.key.mint", "nodeId": N1, "target": "bad" }
            })),
            Some(30),
            true,
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{forbidden}");
    }

    *env.answer.lock().unwrap() = RunAnswer::Done {
        result: json!({
            "ok": true,
            "summary": "ragon-admin node provision --all",
            "fields": { "command": "ragon-admin node provision --all", "items": [] }
        }),
    };
    let (st_full, body_full) = call(
        &env,
        "POST",
        "updates:full",
        ANA,
        Some(json!({ "all": true })),
        Some(31),
        false,
    )
    .await;
    assert_eq!(st_full, StatusCode::OK, "{body_full}");
    assert_eq!(env.runs.lock().unwrap().last().unwrap().action, "update.full");

    for (tag, subpath, action_id) in [
        ("reboot", "membership:reboot", "node.reboot"),
        ("shutdown", "membership:shutdown", "node.shutdown"),
    ] {
        let p_env = setup(tag).await;
        let (st_missing, _) = call(
            &p_env,
            "POST",
            subpath,
            ANA,
            Some(json!({ "name": N1, "force": false })),
            Some(40),
            true,
        )
        .await;
        assert_eq!(st_missing, StatusCode::PRECONDITION_REQUIRED, "{action_id}");

        let (st_wrong, _) = call(
            &p_env,
            "POST",
            subpath,
            ANA,
            Some(json!({
                "name": N1,
                "force": false,
                "confirm": { "action": action_id, "nodeId": N1, "target": "wrong-node" }
            })),
            Some(41),
            true,
        )
        .await;
        assert_eq!(st_wrong, StatusCode::BAD_REQUEST, "{action_id}");

        *p_env.answer.lock().unwrap() = RunAnswer::Started {
            job: format!("job-{tag}"),
            member: false,
        };
        let (st_ok, body_ok) = call(
            &p_env,
            "POST",
            subpath,
            ANA,
            Some(json!({
                "name": N1,
                "force": false,
                "confirm": { "action": action_id, "nodeId": N1, "target": N1 }
            })),
            Some(42),
            true,
        )
        .await;
        assert_eq!(st_ok, StatusCode::ACCEPTED, "{action_id}: {body_ok}");
        assert_eq!(p_env.runs.lock().unwrap().last().unwrap().action, action_id);
    }
}
