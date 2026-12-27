//! Same-machine chat heartbeat integration tests across `ragon web`, `ragon_automations_sched`,
//! and the shared `app-server` WebSocket (`specs/DREAMFERENCE_RAGON_AUTOMATIONS.md` §§4.4, 4.5, 4.9, 5, Q9).
//!
//! Windows runs what Windows does: the answers before the scheduler is admitted, and the pause of a
//! heartbeat whose chat was archived. The other two start runs through `#!/bin/sh` stand-ins and, for
//! the cold start, a Unix socket, so they are not built there.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use futures::{SinkExt, StreamExt};
use ragon_automations_sched::engine::{Control, Scheduler, Settings};
use ragon_automations_sched::host::HostMachine;
use ragon_automations_sched::ragon_automations::{AutomationStatus, AutomationStore, RunState};
use ragon_automations_sched::Api;
use ragon_web_server::app_server::TestListener;
use ragon_web_server::automations::install as install_automations;
use ragon_web_server::relay::{Shared, deliver};
use ragon_web_server::server::{self, Config, Server};
use ragon_web_server::auth;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tower::ServiceExt;

const HOST_HEADER: &str = "127.0.0.1:3100";
const ORIGIN_HEADER: &str = "http://127.0.0.1:3100";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Scratch {
    // `/tmp` on Unix: a socket below a long temporary directory passes the length limit.
    let base = if cfg!(windows) { std::env::temp_dir() } else { PathBuf::from("/tmp") };
    let dir = base.join(format!("lw-autop9-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(dir)
}

fn authed_req(method: &str, uri: &str, cookie: &str, body: Option<Value>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, HOST_HEADER)
        .header(header::COOKIE, cookie);
    if !matches!(method, "GET" | "HEAD") {
        builder = builder.header(header::ORIGIN, ORIGIN_HEADER);
    }
    match body {
        Some(val) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(val.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    }
}

async fn call_json(server: &Arc<Server>, req: Request<Body>) -> (StatusCode, Value) {
    let resp = server::router(server.clone()).oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let parsed = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, parsed)
}

fn write_node_id(home: &Path, node_id: &str) {
    let cfg = home.join(".config/dreamference");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("node-id"), format!("{node_id}\n")).unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_serve_starts_the_shared_app_server_for_a_due_heartbeat_without_a_tab() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    use ragon_automations_sched::ragon_automations::{AutomationCreate, AutomationFile, AutomationKind};
    use ragon_automations_sched::{host::RUNNER_NAME, serve::now_ms};
    use ragon_web_server::cli::{Environment, RunnerGate, run_cli_with_runner_gate};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    // A nondefault home always gets its own socket, even when XDG_RUNTIME_DIR is set.
    let codex_home = home.join("fixture-ragon");
    let state = auth::state_dir(&codex_home);
    let socket = ragon_web_server::app_server::socket_for(&codex_home, home, &state);
    let launch_log = codex_home.join("launched");
    let runner_log = codex_home.join("runner");
    let ragon = home.join("ragon");
    let runner = home.join(RUNNER_NAME);
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::write(codex_home.join("config.toml"), "[features]\nchat_heartbeats = true\n").unwrap();
    std::fs::write(&ragon, r#"#!/bin/sh
for arg do
    case "$arg" in
        unix://*) printf '%s\n' "$arg" >> "$CODEX_HOME/launched"; exec sleep 30 ;;
    esac
done
exit 2
"#).unwrap();
    std::fs::write(&runner, r#"#!/bin/sh
printf '%s\n%s\n' "$RAGON_APP_SERVER_SOCKET" "$RAGON_AUTOMATION_ID" > "$CODEX_HOME/runner"
"#).unwrap();
    // The queue of agent runs gives a place: the test host's own ragon-admin, which says `wait` on a
    // machine without 16 GiB free, is not asked.
    let admin = home.join(".local/bin/ragon-admin");
    std::fs::create_dir_all(admin.parent().unwrap()).unwrap();
    std::fs::write(&admin, r#"#!/bin/sh
case "$3" in --start=*) echo start; read -r started ;; esac
"#).unwrap();
    for program in [&ragon, &runner, &admin] {
        std::fs::set_permissions(program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let due = now_ms().div_euclid(1000) * 1000 - 5000;
    let created = due - 3_600_000;
    let store = AutomationStore::new(&codex_home);
    let file = AutomationFile::new(AutomationCreate {
        id: Some("cold-hb".into()),
        kind: AutomationKind::Heartbeat,
        name: "Cold start heartbeat".into(),
        prompt: "Check.".into(),
        status: AutomationStatus::Active,
        rrule: "FREQ=HOURLY".into(),
        cwds: Vec::new(),
        model: None,
        reasoning_effort: None,
        target_thread_id: Some("thr-cold".into()),
        destination: Some("thread".into()),
        extra: Default::default(),
    }, created).unwrap();
    store.create(&file, None).unwrap();
    std::fs::write(
        store.sidecars_root().join("scheduler.json"),
        json!({"last_tick_ms": due - 1000, "next_due_ms": {}}).to_string(),
    ).unwrap();

    let model = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let model_url = format!("http://{}", model.local_addr().unwrap());
    let model_task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = model.accept().await {
            let _ = stream.read(&mut [0u8; 512]).await;
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 18\r\n\r\n{\"session_pool\":3}").await;
        }
    });
    let environment = Environment {
        home: home.to_path_buf(),
        codex_home: codex_home.clone(),
        ragon: ragon.clone(),
        child_env: vec![
            ("CODEX_HOME".into(), codex_home.to_string_lossy().into_owned()),
            ("DREAMFERENCE_VLLM_HOST".into(), model_url),
        ],
    };
    assert!(!socket.exists());
    let web = tokio::spawn(async move {
        run_cli_with_runner_gate(
            &["serve".into(), "--port".into(), "0".into()],
            environment,
            RunnerGate::for_ragon_path(ragon),
        ).await
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        if let Ok(launch) = std::fs::read_to_string(&launch_log)
            && !launch.is_empty()
        {
            assert_eq!(launch, format!("unix://{}\n", socket.display()));
            break;
        }
        let runs = store.list_runs(Some("cold-hb"), None).unwrap();
        assert!(runs.is_empty(), "first due heartbeat never reached the shared launcher: {runs:?}");
        assert!(!web.is_finished(), "Web exited before launching app-server");
        assert!(tokio::time::Instant::now() < deadline, "Web never launched the shared app-server");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Act as the spawned server only after the actual launch command has been observed.
    let listener = TestListener::bind(&socket).unwrap();
    let fixture = tokio::spawn(async move {
        while let Ok(stream) = listener.accept().await {
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                while let Some(Ok(WsMessage::Text(text))) = ws.next().await {
                    let msg: Value = serde_json::from_str(&text).unwrap();
                    let result = match msg["method"].as_str() {
                        Some("initialize") => json!({"userAgent": "fixture"}),
                        Some("thread/read") => {
                            assert_eq!(msg["params"]["threadId"], "thr-cold");
                            json!({"thread": {"id": "thr-cold", "status": {"type": "idle"}}})
                        }
                        Some("initialized") => continue,
                        method => panic!("unexpected admission RPC {method:?}"),
                    };
                    ws.send(WsMessage::Text(json!({"id": msg["id"], "result": result}).to_string().into())).await.unwrap();
                }
            });
        }
    });
    let expected_runner_log = format!("{}\ncold-hb\n", socket.display());
    tokio::time::timeout_at(deadline, async {
        while std::fs::read_to_string(&runner_log).ok().as_deref() != Some(expected_runner_log.as_str()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await.expect("due heartbeat did not dispatch to the runner on the shared socket");
    assert_eq!(store.list_runs(Some("cold-hb"), None).unwrap().len(), 1);
    assert_eq!(std::fs::read_to_string(launch_log).unwrap().lines().count(), 1);
    web.abort();
    fixture.abort();
    model_task.abort();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_shared_app_server_heartbeat_admission_dispatch_and_archive_pause() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = scratch("web-hb");
    let home = scratch.0.join("home");
    let codex_home = home.join(".ragon");
    let project = scratch.0.join("project");
    std::fs::create_dir_all(&project).unwrap();
    write_node_id(&home, "node-local");

    let server = Server::new(Config::for_test(&scratch.0, codex_home.clone(), 3100)).unwrap();
    std::fs::write(
        server.config.state_dir.join("served-account.json"),
        r#"{"user_id": "acct-owner"}"#,
    )
    .unwrap();
    let cookie = format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session());

    let control = Arc::new(Control::default());
    let api = Arc::new(Api::open(
        &codex_home,
        "node-local",
        control.clone(),
        Arc::new(|| {}),
        Arc::new(|| false),
    ));
    assert!(install_automations(&server, &home, api));

    // Bind stand-in WebSocket `ragon app-server` on `server.app_server.socket()` using `tokio_tungstenite`.
    let ws_listener = TestListener::bind(server.app_server.socket()).unwrap();
    let thread_mode = Arc::new(Mutex::new("active".to_string()));
    let mode_bg = thread_mode.clone();
    let project_bg = project.clone();
    let turn_log: Arc<Mutex<Vec<Value>>> = Arc::default();
    let turn_log_bg = turn_log.clone();
    let next_reply_text = Arc::new(Mutex::new("Checked logs.\nNO_FINDINGS".to_string()));
    let reply_bg = next_reply_text.clone();

    let ws_task = tokio::spawn(async move {
        while let Ok(stream) = ws_listener.accept().await {
            let mode_conn = mode_bg.clone();
            let proj_conn = project_bg.clone();
            let turns_conn = turn_log_bg.clone();
            let reply_conn = reply_bg.clone();
            tokio::spawn(async move {
                let Ok(ws) = tokio_tungstenite::accept_async(stream).await else { return };
                let (mut sink, mut source) = ws.split();
                while let Some(Ok(frame)) = source.next().await {
                    let WsMessage::Text(text) = frame else {
                        if matches!(frame, WsMessage::Close(_)) {
                            break;
                        }
                        continue;
                    };
                    let Ok(msg) = serde_json::from_str::<Value>(&text) else { continue };
                    let Some(method) = msg.get("method").and_then(Value::as_str) else { continue };
                    let Some(id) = msg.get("id").cloned() else { continue };
                    match method {
                        "initialize" => {
                            let _ = sink
                                .send(WsMessage::Text(
                                    json!({"id": id, "result": {"userAgent": "tungstenite-stub"}})
                                        .to_string()
                                        .into(),
                                ))
                                .await;
                        }
                        "configRequirements/read" => {
                            let _ = sink
                                .send(WsMessage::Text(
                                    json!({"id": id, "result": {"requirements": null}})
                                        .to_string()
                                        .into(),
                                ))
                                .await;
                        }
                        "config/read" => {
                            let _ = sink
                                .send(WsMessage::Text(
                                    json!({"id": id, "result": {"config": {"sandbox_mode": "workspace-write"}}})
                                        .to_string()
                                        .into(),
                                ))
                                .await;
                        }
                        "thread/read" => {
                            let mode = mode_conn.lock().unwrap().clone();
                            let thread_json = match mode.as_str() {
                                "active" => json!({
                                    "id": "thr-chat-1",
                                    "cwd": proj_conn,
                                    "owner": "acct-owner",
                                    "status": {"type": "active", "activeFlags": []}
                                }),
                                "wrong_owner" => json!({
                                    "id": "thr-chat-1",
                                    "cwd": proj_conn,
                                    "owner": "acct-other",
                                    "status": {"type": "idle"}
                                }),
                                "remote" => json!({
                                    "id": "thr-chat-1",
                                    "cwd": proj_conn,
                                    "owner": "acct-owner",
                                    "status": {"type": "idle"},
                                    "environments": [{"environmentId": "remote-node", "cwd": "/repo", "runtimeWorkspaceRoots": []}]
                                }),
                                _ => json!({
                                    "id": "thr-chat-1",
                                    "cwd": proj_conn,
                                    "owner": "acct-owner",
                                    "status": {"type": "idle"},
                                    "environments": [{"environmentId": "local", "cwd": proj_conn, "runtimeWorkspaceRoots": []}]
                                }),
                            };
                            let _ = sink
                                .send(WsMessage::Text(
                                    json!({"id": id, "result": {"thread": thread_json}})
                                        .to_string()
                                        .into(),
                                ))
                                .await;
                        }
                        "thread/resume" => {
                            let _ = sink
                                .send(WsMessage::Text(
                                    json!({
                                        "id": id,
                                        "result": {
                                            "thread": {"id": "thr-chat-1", "cwd": proj_conn, "owner": "acct-owner", "status": {"type": "idle"}},
                                            "cwd": proj_conn,
                                            "sandbox": {"type": "workspaceWrite", "networkAccess": false},
                                            "approvalPolicy": "never"
                                        }
                                    })
                                    .to_string()
                                    .into(),
                                ))
                                .await;
                        }
                        "turn/start" => {
                            turns_conn.lock().unwrap().push(msg["params"].clone());
                            let text_out = reply_conn.lock().unwrap().clone();
                            let _ = sink
                                .send(WsMessage::Text(
                                    json!({"id": id, "result": {"turn": {"id": "turn-hb", "status": "inProgress"}}})
                                        .to_string()
                                        .into(),
                                ))
                                .await;
                            let _ = sink
                                .send(WsMessage::Text(
                                    json!({"method": "item/completed", "params": {"threadId": "thr-chat-1", "item": {"type": "agentMessage", "text": text_out}}})
                                        .to_string()
                                        .into(),
                                ))
                                .await;
                            let _ = sink
                                .send(WsMessage::Text(
                                    json!({"method": "turn/completed", "params": {"threadId": "thr-chat-1", "turn": {"id": "turn-hb", "status": "completed"}}})
                                        .to_string()
                                        .into(),
                                ))
                                .await;
                        }
                        _ => {}
                    }
                }
            });
        }
    });

    // Python runner stand-in that speaks the exact heartbeat WebSocket protocol against `RAGON_APP_SERVER_SOCKET`
    // and updates the run record, so `ragon-web-server` tests need no cross-crate binary.
    let runner_script = scratch.0.join("runner-hb.py");
    std::fs::write(
        &runner_script,
        r#"#!/usr/bin/env python3
import json, os, socket, struct, sys, time
from pathlib import Path

run_id = sys.argv[1]
codex_home = Path(os.environ["CODEX_HOME"])
auto_id = os.environ["RAGON_AUTOMATION_ID"]
sock_path = os.environ["RAGON_APP_SERVER_SOCKET"]
run_file = codex_home / "ragon-automations" / auto_id / "runs" / f"{run_id}.json"

s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect(sock_path)
s.sendall(
    b"GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
    b"Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
)
buf = b""
while b"\r\n\r\n" not in buf:
    buf += s.recv(4096)

def send_ws(obj):
    data = json.dumps(obj).encode()
    mask = b"\x11\x22\x33\x44"
    head = bytearray([0x81])
    if len(data) < 126:
        head.append(0x80 | len(data))
    else:
        head.append(0x80 | 126)
        head.extend(struct.pack("!H", len(data)))
    head.extend(mask)
    masked = bytes(b ^ mask[i & 3] for i, b in enumerate(data))
    s.sendall(bytes(head) + masked)

rest = buf.split(b"\r\n\r\n", 1)[1]
def recv_exact(n):
    global rest
    while len(rest) < n:
        chunk = s.recv(4096)
        if not chunk:
            raise EOFError
        rest += chunk
    out, rest = rest[:n], rest[n:]
    return out

def recv_ws():
    h = recv_exact(2)
    ln = h[1] & 0x7F
    if ln == 126:
        ln = struct.unpack("!H", recv_exact(2))[0]
    payload = recv_exact(ln)
    return json.loads(payload.decode())

send_ws({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "ragon-automations"}}})
recv_ws()
send_ws({"method": "initialized"})
send_ws({"id": 2, "method": "thread/resume", "params": {"threadId": "thr-chat-1", "excludeTurns": True}})
recv_ws()
envelope = f"<heartbeat>\n  <automation_id>{auto_id}</automation_id>\n  <current_time_iso>2026-12-06T22:30:00Z</current_time_iso>\n  <instructions>\nCheck logs.\n  </instructions>\n</heartbeat>\n"
send_ws({
    "id": 3,
    "method": "turn/start",
    "params": {
        "threadId": "thr-chat-1",
        "input": [{"type": "text", "text": envelope, "text_elements": []}],
        "turnTrigger": "automation_heartbeat_scheduled",
        "additionalContext": {"automation_info": {"value": "NO_FINDINGS", "kind": "application"}}
    }
})
final_msg = ""
while True:
    m = recv_ws()
    if m.get("method") == "item/completed":
        final_msg = m["params"]["item"]["text"]
    elif m.get("method") == "turn/completed":
        break
s.close()

rec = json.loads(run_file.read_text())
rec["state"] = "done"
rec["ended_at_ms"] = rec["scheduled_at_ms"] + 1000
rec["thread_id"] = "thr-chat-1"
rec["final_message"] = final_msg
findings = bool(final_msg.strip()) and final_msg.strip().splitlines()[-1].strip() != "NO_FINDINGS"
rec["findings"] = findings
rec["archived"] = not findings
# The test reads the record while this runs: it is replaced whole (tracker #3472). Written
# slowly on purpose, so that a write in place would be read half done every time.
text = json.dumps(rec)
part = run_file.with_suffix(".part")
with part.open("w") as out:
    time.sleep(0.2)
    out.write(text)
os.replace(part, run_file)
"#,
    )
    .unwrap();
    std::fs::set_permissions(&runner_script, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Stand-in model `/health` listener.
    let model_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let model_port = model_listener.local_addr().unwrap().port();
    let model_task = tokio::spawn(async move {
        while let Ok((mut s, _)) = model_listener.accept().await {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut b = [0u8; 256];
            let _ = s.read(&mut b).await;
            let _ = s
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 18\r\n\r\n{\"session_pool\":3}")
                .await;
        }
    });

    // Create heartbeat via `ragon web` HTTP API with 1-minute RRULE (5-min floor applies).
    let (status, created) = call_json(
        &server,
        authed_req(
            "POST",
            "/api/automations",
            &cookie,
            Some(json!({
                "id": "hb-chat-1",
                "kind": "heartbeat",
                "name": "Chat watcher",
                "prompt": "Check logs.",
                "status": "ACTIVE",
                "rrule": "RRULE:FREQ=MINUTELY;INTERVAL=1",
                "cwds": [],
                "target_thread_id": "thr-chat-1",
                "sidecar": {"bridge": true},
                "destination": "thread"
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");

    std::fs::write(
        codex_home.join("config.toml"),
        "[features]\nchat_heartbeats = true\n",
    )
    .unwrap();
    let store = AutomationStore::new(&codex_home);
    let t0 = store.load("hb-chat-1").unwrap().file.unwrap().created_at;
    let min = 60_000_i64;
    let mut sched = Scheduler::new(store.clone(), Settings::new("node-local", "UTC"));
    let mut machine = HostMachine::new(&home, &codex_home)
        .with_model_host(Some(ragon_automations_sched::host::ModelHost { url: format!("http://127.0.0.1:{model_port}"), saved: false }))
        .with_app_server_socket(Some(server.app_server.socket().to_path_buf()))
        .with_runner(vec![runner_script.into_os_string()])
        .with_search_path(""); // the test host's own ragon-admin is not asked

    let tick_blocking = |sched: &mut Scheduler, machine: &mut HostMachine, control: &Control, at: i64| {
        tokio::task::block_in_place(|| sched.tick(machine, control, at).unwrap())
    };

    // Arm at t0 + 1m (1-minute RRULE does not fire before +5m floor).
    let r_init = tick_blocking(&mut sched, &mut machine, &control, t0 + min);
    assert!(r_init.started.is_empty() && r_init.skipped.is_empty());

    // 1) +5m while thread is mid-turn (`active`) -> skipped with "the target thread is mid-turn".
    let r_mid = tick_blocking(&mut sched, &mut machine, &control, t0 + 5 * min + 2_000);
    assert_eq!(
        r_mid.skipped,
        vec![("hb-chat-1".to_string(), "the target thread is mid-turn".to_string())]
    );

    // 2) +10m with owner mismatch -> skipped.
    *thread_mode.lock().unwrap() = "wrong_owner".to_string();
    let r_owner = tick_blocking(&mut sched, &mut machine, &control, t0 + 10 * min + 2_000);
    assert_eq!(r_owner.skipped.len(), 1);
    assert!(r_owner.skipped[0].1.contains("owner mismatch"), "{r_owner:?}");

    // 3) +15m with remote-session thread -> skipped.
    *thread_mode.lock().unwrap() = "remote".to_string();
    let r_remote = tick_blocking(&mut sched, &mut machine, &control, t0 + 15 * min + 2_000);
    assert_eq!(r_remote.skipped.len(), 1);
    assert!(r_remote.skipped[0].1.contains("remote-session"), "{r_remote:?}");

    // 4) +20m idle same-owner local thread -> executes quiet NO_FINDINGS turn!
    *thread_mode.lock().unwrap() = "idle".to_string();
    let r_quiet = tick_blocking(&mut sched, &mut machine, &control, t0 + 20 * min + 2_000);
    assert_eq!(r_quiet.started.len(), 1);
    let quiet_run_id = r_quiet.started[0].clone();

    async fn wait_done(
        store: &AutomationStore,
        machine: &mut HostMachine,
        run_id: &str,
    ) -> ragon_automations_sched::ragon_automations::RunRecord {
        use ragon_automations_sched::engine::Machine;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            machine.refresh();
            let rec = store.load_run("hb-chat-1", run_id).unwrap();
            if rec.state == RunState::Done && !machine.thread_running("thr-chat-1") {
                return rec;
            }
            assert!(tokio::time::Instant::now() < deadline, "run {run_id} did not finish: {rec:?}");
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }
    let quiet_rec = wait_done(&store, &mut machine, &quiet_run_id).await;
    assert!(!quiet_rec.findings && quiet_rec.archived);
    assert_eq!(quiet_rec.thread_id.as_deref(), Some("thr-chat-1"));

    // 5) +25m with real findings -> surfaces in `/api/automations/runs?archived=false` and `/api/automations/reports`.
    *next_reply_text.lock().unwrap() = "Alert: CI check failed on main.".to_string();
    let r_loud = tick_blocking(&mut sched, &mut machine, &control, t0 + 25 * min + 2_000);
    assert_eq!(r_loud.started.len(), 1, "{r_loud:?}");
    let loud_run_id = r_loud.started[0].clone();
    let mut loud_rec = wait_done(&store, &mut machine, &loud_run_id).await;
    assert!(loud_rec.findings && !loud_rec.archived);
    // The runner saves a result through the store and says whether a messenger may have it; the
    // stand-in above only wrote the file.
    loud_rec.report_eligible = true;
    store.save_run(&loud_rec).unwrap();

    let (_, inbox) = call_json(
        &server,
        authed_req("GET", "/api/automations/runs?archived=false", &cookie, None),
    )
    .await;
    let inbox_ids: Vec<&str> = inbox["runs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["run_id"].as_str())
        .collect();
    // Note: the 3rd consecutive skip at +15m also raised one streak inbox item per §4.5, plus the loud run;
    // the quiet NO_FINDINGS run is never in the inbox.
    assert!(inbox_ids.contains(&loud_run_id.as_str()));
    assert!(!inbox_ids.contains(&quiet_run_id.as_str()));

    let (_, reports) = call_json(
        &server,
        authed_req(
            "GET",
            &format!("/api/automations/reports?after={}", t0 + 18 * min),
            &cookie,
            None,
        ),
    )
    .await;
    let report_ids: Vec<&str> = reports["reports"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["run_id"].as_str())
        .collect();
    assert_eq!(report_ids, vec![loud_run_id.as_str()]);

    assert_eq!(turn_log.lock().unwrap().len(), 2);

    // 6) Q9: Archiving `thr-chat-1` on the relay pauses `hb-chat-1` while keeping its file intact.
    let shared = Shared::for_tab(42);
    let (out_tx, _out_rx) = mpsc::unbounded_channel();
    let (up_tx, _up_rx) = mpsc::unbounded_channel();
    deliver(
        &server,
        &shared,
        &out_tx,
        42,
        &json!({"method": "thread/archived", "params": {"threadId": "thr-chat-1"}}).to_string(),
        &up_tx,
    );
    let after_archive = store.load("hb-chat-1").unwrap();
    assert_eq!(after_archive.file.unwrap().status, AutomationStatus::Paused);

    ws_task.abort();
    model_task.abort();
}

/// Archives `thr-chat-1` from a signed-in page, over the page's own socket, on an app-server that
/// takes the archive, refuses it or goes away before it answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_heartbeat_is_paused_only_when_its_chat_was_really_archived() {
    use std::time::Duration;

    use ragon_automations_sched::ragon_automations::{AutomationCreate, AutomationFile, AutomationKind};
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    for (outcome, expected) in [
        ("refused", AutomationStatus::Active),
        ("lost", AutomationStatus::Active),
        ("archived", AutomationStatus::Paused),
    ] {
        let scratch = scratch(&format!("archive-{outcome}"));
        let codex_home = scratch.0.join("home/.ragon");
        std::fs::create_dir_all(&codex_home).unwrap();
        std::fs::write(codex_home.join("config.toml"), "[features]\nchat_heartbeats = true\n").unwrap();
        let store = AutomationStore::new(&codex_home);
        let file = AutomationFile::new(AutomationCreate {
            id: Some("hb".into()),
            kind: AutomationKind::Heartbeat,
            name: "Watcher".into(),
            prompt: "Check.".into(),
            status: AutomationStatus::Active,
            rrule: "FREQ=HOURLY".into(),
            cwds: Vec::new(),
            model: None,
            reasoning_effort: None,
            target_thread_id: Some("thr-chat-1".into()),
            destination: Some("thread".into()),
            extra: Default::default(),
        }, 1_700_000_000_000).unwrap();
        store.create(&file, None).unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = Server::new(Config::for_test(&scratch.0, codex_home.clone(), port)).unwrap();
        let app_server = TestListener::bind(server.app_server.socket()).unwrap();
        let (asked, mut archives) = mpsc::unbounded_channel::<Value>();
        let fixture = tokio::spawn(async move {
            while let Ok(stream) = app_server.accept().await {
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                while let Some(Ok(WsMessage::Text(text))) = ws.next().await {
                    let msg: Value = serde_json::from_str(&text).unwrap();
                    if msg["method"] != "thread/archive" {
                        continue;
                    }
                    let frames = match outcome {
                        "refused" => vec![json!({"id": msg["id"], "error": {"code": -32000, "message": "cannot archive"}})],
                        "archived" => vec![
                            json!({"id": msg["id"], "result": {}}),
                            json!({"method": "thread/archived", "params": {"threadId": "thr-chat-1"}}),
                        ],
                        _ => Vec::new(),
                    };
                    for frame in frames {
                        ws.send(WsMessage::Text(frame.to_string().into())).await.unwrap();
                    }
                    let _ = asked.send(msg);
                    if outcome == "lost" {
                        break;
                    }
                }
            }
        });
        let cookie = format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session());
        let serving = tokio::spawn(server::serve(server.clone(), vec![listener], std::future::pending()));
        let mut upgrade = format!("ws://127.0.0.1:{port}/ws").into_client_request().unwrap();
        upgrade.headers_mut().insert("origin", format!("http://127.0.0.1:{port}").parse().unwrap());
        upgrade.headers_mut().insert("cookie", cookie.parse().unwrap());
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (mut page, _) = tokio_tungstenite::client_async(upgrade, tcp).await.unwrap();
        for call in [
            json!({"call": 1, "message": {"type": "work/start"}}),
            json!({"call": 2, "message": {"type": "work/send", "message": {
                "id": 7, "method": "thread/archive", "params": {"threadId": "thr-chat-1"},
            }}}),
        ] {
            page.send(WsMessage::Text(call.to_string().into())).await.unwrap();
        }
        // What the page sees last: the answer to its archive, the archive itself, or the lost server.
        let last = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let Some(Ok(frame)) = page.next().await else { panic!("{outcome}: the page's socket closed") };
                let WsMessage::Text(text) = frame else { continue };
                let frame: Value = serde_json::from_str(&text).unwrap();
                let payload = &frame["event"]["payload"];
                let done = match outcome {
                    "refused" => payload["id"] == 7 && payload.get("error").is_some(),
                    "archived" => payload["method"] == "thread/archived",
                    _ => frame["event"]["channel"] == "work://exit",
                };
                if done {
                    break frame;
                }
            }
        }).await;
        assert!(last.is_ok(), "{outcome}: the page never heard the end of its archive");
        assert_eq!(archives.recv().await.unwrap()["params"]["threadId"], "thr-chat-1");
        assert_eq!(store.load("hb").unwrap().file.unwrap().status, expected, "{outcome}");
        serving.abort();
        fixture.abort();
    }
}

/// Tracker #2590: a signed-in page or Desktop on Windows learns through the real route that nothing
/// runs automations here, and the same server takes them once the scheduler is admitted.
#[tokio::test]
async fn windows_answers_say_nothing_runs_until_the_scheduler_is_admitted() {
    let scratch = scratch("web-not-admitted");
    let home = scratch.0.join("home");
    let codex_home = home.join(".ragon");
    write_node_id(&home, "node-local");
    let server = Server::new(Config::for_test(&scratch.0, codex_home.clone(), 3100)).unwrap();
    let cookie = format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session());
    let (prepared, api) = ragon_automations_sched::serve::prepare_on("windows", codex_home.clone(), home.clone(), Arc::new(|| false));
    assert!(install_automations(&server, &home, api));
    let body = json!({
        "id": "daily", "kind": "cron", "name": "Daily", "prompt": "Check.", "status": "ACTIVE",
        "rrule": "RRULE:FREQ=DAILY;BYHOUR=6;BYMINUTE=0", "cwds": [], "model": null,
        "reasoning_effort": null, "target_thread_id": null, "destination": null
    });

    let (status, listed) = call_json(&server, authed_req("GET", "/api/automations", &cookie, None)).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert!(listed["not_run_here"].as_str().is_some_and(|why| why.contains("sandbox")), "{listed}");
    let (status, refused) = call_json(&server, authed_req("POST", "/api/automations", &cookie, Some(body.clone()))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert!(refused["error"].as_str().is_some_and(|why| why.starts_with("The automation was not saved. ")), "{refused}");
    assert!(!codex_home.join("automations/daily").exists());

    let handle = prepared.start_with_runner_path(home.join("no-runner"), None);
    let (status, created) = call_json(&server, authed_req("POST", "/api/automations", &cookie, Some(body))).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let (_, listed) = call_json(&server, authed_req("GET", "/api/automations", &cookie, None)).await;
    assert!(listed.get("not_run_here").is_none(), "{listed}");
    handle.stop();
}
