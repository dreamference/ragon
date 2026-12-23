//! Admin REST API v1 route, scope, notice-filtering and destructive confirmation tests for X14 batch 4:
//! `index.*`, `alerts.set`, `fleet.run`, `placement.set`, `maintenance.*`, `fleet.export`, `fleet.import`.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use ragon_web_server::admin::{
    AuditSink, Boxed, Directory, Fleet, KeyStore, NodeInfo, RunAnswer, RunRequest, Runner, StepUp,
    StepUpFail, alerts,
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
    dir: Scratch,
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
                            let key = format!("rgn-{name}-x14-4-{}", *seq);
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
    let dir = PathBuf::from("/tmp").join(format!("lw-x14-4-{tag}-{}", std::process::id()));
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
        dir: Scratch(dir),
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
async fn x14_batch4_index_alerts_placement_maintenance_and_fleet_export_scopes() {
    let env = setup("b4-scopes").await;
    let read_key = mint_key(&env, "reader", "read", &["index.status"], 1).await;
    let op_key_a = mint_key(
        &env,
        "operator-a",
        "operate",
        &[
            "index.pause",
            "index.resume",
            "index.budget",
            "alerts.set",
        ],
        2,
    )
    .await;
    let op_key_b = mint_key(
        &env,
        "operator-b",
        "operate",
        &[
            "placement.set",
            "maintenance.on",
            "maintenance.off",
            "fleet.export",
        ],
        3,
    )
    .await;

    *env.answer.lock().unwrap() = RunAnswer::Done {
        result: json!({
            "ok": true,
            "summary": "active",
            "fields": { "items": [], "paused": false, "memoryMb": 40960 }
        }),
    };
    let (st_idx, body_idx) = call(&env, "GET", "index/status", &read_key, None, None, false).await;
    assert_eq!(st_idx, StatusCode::OK, "{body_idx}");
    assert_eq!(env.runs.lock().unwrap().last().unwrap().action, "index.status");

    let (st_forbid, _) = call(&env, "POST", "index:pause", &read_key, Some(json!({})), Some(9), false).await;
    assert_eq!(st_forbid, StatusCode::FORBIDDEN);

    *env.answer.lock().unwrap() = RunAnswer::Done {
        result: json!({ "ok": true, "summary": "ok", "fields": { "changed": true } }),
    };
    for (idx, (key, subpath, body, expected)) in [
        (&op_key_a, "index:pause", json!({}), "index.pause"),
        (&op_key_a, "index:resume", json!({}), "index.resume"),
        (
            &op_key_a,
            "index:budget",
            json!({ "memory": 4096 }),
            "index.budget",
        ),
        (
            &op_key_a,
            "alerts:set",
            json!({ "diskFull": "dashboardAndPhone", "quietFrom": "22:00", "quietTo": "07:00" }),
            "alerts.set",
        ),
        (
            &op_key_b,
            "placement:set",
            json!({ "node": N1, "accepts": true, "reservedUser": "ana" }),
            "placement.set",
        ),
        (
            &op_key_b,
            "maintenance:on",
            json!({ "message": "Draining node", "countdown": "15m" }),
            "maintenance.on",
        ),
        (&op_key_b, "maintenance:off", json!({}), "maintenance.off"),
        (
            &op_key_b,
            "fleet:export",
            json!({ "passphrase": "correct-horse-battery", "accounts": false }),
            "fleet.export",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let (st, resp) = call(
            &env,
            "POST",
            subpath,
            key,
            Some(body),
            Some(20 + idx as u32),
            false,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{subpath}: {resp}");
        assert_eq!(env.runs.lock().unwrap().last().unwrap().action, expected);
    }

    // Conditional danger on `fleet.export` when `accounts: true` requires admin authority + `confirm`.
    let (st_op_acc, _) = call(
        &env,
        "POST",
        "fleet:export",
        &op_key_b,
        Some(json!({ "passphrase": "correct-horse-battery", "accounts": true })),
        Some(40),
        false,
    )
    .await;
    assert!(matches!(
        st_op_acc,
        StatusCode::FORBIDDEN | StatusCode::PRECONDITION_REQUIRED
    ));

    // Verify `alerts::Settings::load_from_home` loads `admin-alerts.json` written by `alerts.set`.
    let home = env.dir.0.join("home");
    let state_dir = home.join(".local/state/dreamference");
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::write(
        state_dir.join("admin-alerts.json"),
        json!({
            "channels": { "disk-full": "dashboardAndPhone", "node-down": "dashboard" },
            "quietFrom": "22:00",
            "quietTo": "07:00"
        })
        .to_string(),
    )
    .unwrap();
    let loaded = alerts::Settings::load_from_home(&home).unwrap();
    assert!(loaded.allows_component("disk:/home", 12 * 60));
    assert!(!loaded.allows_component("disk:/home", 23 * 60));
    assert!(!loaded.allows_component("liveness", 12 * 60));
}

#[tokio::test]
async fn x14_batch4_fleet_run_and_fleet_import_confirm_and_human_only() {
    let env = setup("b4-fleet").await;
    for forbidden in ["fleet.run", "fleet.import"] {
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
            Some(10),
            true,
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{forbidden}");
    }

    // `fleet.run` wrapping safe read `host.check` runs as a `202 Operation`.
    *env.answer.lock().unwrap() = RunAnswer::Started {
        job: "job-fleet-run".into(),
        member: false,
    };
    let (st_fr, body_fr) = call(
        &env,
        "POST",
        "fleet:run",
        ANA,
        Some(json!({ "action": "host.check", "inputs": {}, "nodes": [N1] })),
        Some(20),
        false,
    )
    .await;
    assert_eq!(st_fr, StatusCode::ACCEPTED, "{body_fr}");
    assert_eq!(env.runs.lock().unwrap().last().unwrap().action, "fleet.run");

    // Destructive `fleet.import` requires `confirm` naming `nodeId` (428 when absent, 202 when confirmed).
    let env_imp = setup("b4-imp").await;
    let upload = json!({
        "name": "fleet.json",
        "type": "json",
        "size": 2,
        "data": "e30="
    });
    let (st_missing, _) = call(
        &env_imp,
        "POST",
        "fleet:import",
        ANA,
        Some(json!({ "file": upload, "passphrase": "correct-horse-battery" })),
        Some(30),
        true,
    )
    .await;
    assert_eq!(st_missing, StatusCode::PRECONDITION_REQUIRED);

    *env_imp.answer.lock().unwrap() = RunAnswer::Started {
        job: "job-fleet-imp".into(),
        member: false,
    };
    let (st_ok, body_ok) = call(
        &env_imp,
        "POST",
        "fleet:import",
        ANA,
        Some(json!({
            "file": upload,
            "passphrase": "correct-horse-battery",
            "confirm": { "action": "fleet.import", "nodeId": N1, "target": N1 }
        })),
        Some(31),
        true,
    )
    .await;
    assert_eq!(st_ok, StatusCode::ACCEPTED, "{body_ok}");
    assert_eq!(env_imp.runs.lock().unwrap().last().unwrap().action, "fleet.import");
}
