//! Admin REST API v1 route, scope and confirmation tests for X14 batch 2:
//! `chat.status`, `chat.start`, `chat.stop`, `chat.telegram.*`, `chat.discord.*`
//! and `chat.repos.full-access`.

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
                            let key = format!("rgn-{name}-x14-2-{}", *seq);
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
    let dir = PathBuf::from("/tmp").join(format!("lw-x14-2-{tag}-{}", std::process::id()));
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
async fn x14_batch2_chat_read_and_operate_scopes() {
    let env = setup("chat-scopes").await;
    let read_key = mint_key(
        &env,
        "reader",
        "read",
        &["chat.status", "chat.telegram.users"],
        1,
    )
    .await;
    let op_key_a = mint_key(
        &env,
        "operator-a",
        "operate",
        &["chat.start", "chat.stop", "chat.telegram.setup"],
        2,
    )
    .await;
    let op_key_b = mint_key(
        &env,
        "operator-b",
        "operate",
        &[
            "chat.telegram.off",
            "chat.discord.setup",
            "chat.discord.off",
        ],
        3,
    )
    .await;

    *env.answer.lock().unwrap() = RunAnswer::Done {
        result: json!({ "ok": true, "summary": "ok", "fields": { "items": [] } }),
    };
    for (subpath, expected) in [
        ("messengers/chat/status", "chat.status"),
        ("messengers/telegram/users", "chat.telegram.users"),
    ] {
        let (st, body) = call(&env, "GET", subpath, &read_key, None, None, false).await;
        assert_eq!(st, StatusCode::OK, "{subpath}: {body}");
        assert_eq!(env.runs.lock().unwrap().last().unwrap().action, expected);
    }

    let (st_forbid, _) = call(
        &env,
        "POST",
        "messengers/chat:start",
        &read_key,
        Some(json!({})),
        Some(10),
        false,
    )
    .await;
    assert_eq!(st_forbid, StatusCode::FORBIDDEN);

    *env.answer.lock().unwrap() = RunAnswer::Done {
        result: json!({ "ok": true, "summary": "updated", "fields": { "changed": true } }),
    };
    for (idx, (key, subpath, body, expected)) in [
        (&op_key_a, "messengers/chat:start", json!({}), "chat.start"),
        (&op_key_a, "messengers/chat:stop", json!({}), "chat.stop"),
        (
            &op_key_a,
            "messengers/telegram:setup",
            json!({ "botToken": "123456:ABCDEF" }),
            "chat.telegram.setup",
        ),
        (
            &op_key_b,
            "messengers/telegram:off",
            json!({}),
            "chat.telegram.off",
        ),
        (
            &op_key_b,
            "messengers/discord:setup",
            json!({ "botToken": "MTIzNDU2Nzg5MDEyMzQ1Njc4.GhIjKl.MnOpQrStUvWxYz123456" }),
            "chat.discord.setup",
        ),
        (
            &op_key_b,
            "messengers/discord:off",
            json!({}),
            "chat.discord.off",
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
}

#[tokio::test]
async fn x14_batch2_telegram_remove_destructive_confirm_and_human_only_full_access() {
    let env = setup("chat-admin").await;
    let op_key = mint_key(&env, "op", "operate", &["chat.stop"], 1).await;
    let admin_key = mint_key(&env, "adm", "admin", &["chat.telegram.remove"], 2).await;

    // Operate key cannot invoke admin-scoped `chat.telegram.remove`.
    let (st_op, _) = call(
        &env,
        "POST",
        "messengers/telegram:remove",
        &op_key,
        Some(json!({
            "id": "101",
            "confirm": { "action": "chat.telegram.remove", "nodeId": N1, "target": "101" }
        })),
        Some(10),
        false,
    )
    .await;
    assert_eq!(st_op, StatusCode::FORBIDDEN);

    // Admin key without `confirm` -> 428, wrong target -> 400, matching target -> 200.
    let (st_missing, _) = call(
        &env,
        "POST",
        "messengers/telegram:remove",
        &admin_key,
        Some(json!({ "id": "101" })),
        Some(11),
        false,
    )
    .await;
    assert_eq!(st_missing, StatusCode::PRECONDITION_REQUIRED);

    let (st_wrong, _) = call(
        &env,
        "POST",
        "messengers/telegram:remove",
        &admin_key,
        Some(json!({
            "id": "101",
            "confirm": { "action": "chat.telegram.remove", "nodeId": N1, "target": "999" }
        })),
        Some(12),
        false,
    )
    .await;
    assert_eq!(st_wrong, StatusCode::BAD_REQUEST);

    let (st_ok, body_ok) = call(
        &env,
        "POST",
        "messengers/telegram:remove",
        &admin_key,
        Some(json!({
            "id": "101",
            "confirm": { "action": "chat.telegram.remove", "nodeId": N1, "target": "101" }
        })),
        Some(13),
        false,
    )
    .await;
    assert_eq!(st_ok, StatusCode::OK, "{body_ok}");
    assert_eq!(env.runs.lock().unwrap().last().unwrap().action, "chat.telegram.remove");

    // `chat.repos.full-access` has `scope: null` (human session only; refuses API key minting).
    let (st_mint, _) = call(
        &env,
        "POST",
        "admin-keys:mint",
        ANA,
        Some(json!({
            "name": "bad",
            "scope": "admin",
            "actions": ["chat.repos.full-access"],
            "expires": "1d",
            "confirm": { "action": "admin.key.mint", "nodeId": N1, "target": "bad" }
        })),
        Some(14),
        true,
    )
    .await;
    assert_eq!(st_mint, StatusCode::FORBIDDEN);

    let (st_fa, body_fa) = call(
        &env,
        "POST",
        "messenger-repositories:full-access",
        ANA,
        Some(json!({ "on": true })),
        Some(15),
        true,
    )
    .await;
    assert_eq!(st_fa, StatusCode::OK, "{body_fa}");
    assert_eq!(env.runs.lock().unwrap().last().unwrap().action, "chat.repos.full-access");
}
