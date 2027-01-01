//! The agent as a host (specs/DREAMFERENCE_RAGON_SYNC.md §18), end to end:
//! - protocol and policy edge cases against a stand-in socket and a real `ragon web` hub on
//!   loopback; and
//! - the real `ragon-sync` `Agent` + live `Host` against a real `ragon web` hub and a real `ragon
//!   app-server` backed by an in-process loopback `MockModel` (#38).

// The stand-in app-server listens on a Unix socket: nothing here runs on Windows.
#![cfg(unix)]

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures::SinkExt;
use futures::StreamExt;
use ragon_sync::client::HubClient;
use ragon_sync::config::Settings;
use ragon_sync::live::Connection;
use ragon_sync::live::Host;
use ragon_web_server::auth;
use ragon_web_server::policy::Policy;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use ragon_web_server::sync_live::{ANSWER_THERE, ANSWER_WITHIN};
use ragon_web_server::approvals::CHANGED;
use ragon_web_server::sync_store;
use ragon_web_server::sync_store::Caller;
use ragon_web_server::sync_store::Upload;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

const T: &str = "01501d9e-35a4-7942-99ae-c3151dc137cc";
const HIDDEN: &str = "01501d9e-35a4-7942-99ae-c3151dc15ec7";
const NEW: &str = "01501d9e-35a4-7942-99ae-c3151dc1a0e0";
/// A throwaway thread, loaded: kept on this device like an excluded one.
const EPHEMERAL: &str = "01501d9e-35a4-7942-99ae-c3151dc1e9e9";
/// Threads not loaded, which the server describes on `thread/read`: one in an excluded folder, one not.
const UNLOADED_HIDDEN: &str = "01501d9e-35a4-7942-99ae-c3151dc1b0b0";
const UNLOADED: &str = "01501d9e-35a4-7942-99ae-c3151dc1c0c0";
/// Not loaded either: a subagent's thread, one the server answers about with another thread, an
/// Ask thread, and one with no folder.
const SUBAGENT: &str = "01501d9e-35a4-7942-99ae-c3151dc1d1d1";
const MISLABELED: &str = "01501d9e-35a4-7942-99ae-c3151dc1d2d2";
const ASKED: &str = "01501d9e-35a4-7942-99ae-c3151dc1d3d3";
const NO_FOLDER: &str = "01501d9e-35a4-7942-99ae-c3151dc1d4d4";

/// What the stand-in server says about a thread, as `thread/resume` and `thread/read` answer it.
fn described(thread: &str) -> Option<Value> {
    match thread {
        T | NEW | UNLOADED => Some(json!({ "id": thread, "cwd": "/home/user/app" })),
        HIDDEN => Some(json!({ "id": thread, "cwd": "/home/user/secret/x" })),
        UNLOADED_HIDDEN => Some(json!({ "id": thread, "cwd": "/home/user/secret/y" })),
        EPHEMERAL => Some(json!({ "id": thread, "cwd": "/home/user/app", "ephemeral": true })),
        SUBAGENT => Some(json!({ "id": thread, "cwd": "/home/user/app", "parentThreadId": T })),
        MISLABELED => Some(json!({ "id": T, "cwd": "/home/user/app" })),
        ASKED => Some(json!({ "id": thread, "cwd": "/home/user/ask/q" })),
        NO_FOLDER => Some(json!({ "id": thread })),
        _ => None,
    }
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Scratch {
    let dir = PathBuf::from("/tmp").join(format!("lh-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(dir)
}

/// A stand-in app-server: answers what the host asks, records every message it gets, and sends
/// what the test hands it.
async fn fake_app_server(socket: &Path) -> (mpsc::UnboundedReceiver<Value>, mpsc::UnboundedSender<Value>) {
    fake_app_server_with_turn_gate(socket, None).await
}

async fn fake_app_server_with_turn_gate(
    socket: &Path,
    turn_gate: Option<tokio::sync::oneshot::Receiver<()>>,
) -> (mpsc::UnboundedReceiver<Value>, mpsc::UnboundedSender<Value>) {
    fake_app_server_with_snapshot(socket, turn_gate, None).await
}

async fn fake_app_server_with_snapshot(
    socket: &Path,
    mut turn_gate: Option<tokio::sync::oneshot::Receiver<()>>,
    snapshot: Option<&'static str>,
) -> (mpsc::UnboundedReceiver<Value>, mpsc::UnboundedSender<Value>) {
    let listener = tokio::net::UnixListener::bind(socket).unwrap();
    let (heard_tx, heard) = mpsc::unbounded_channel::<Value>();
    let (say, mut to_say) = mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        loop {
            tokio::select! {
                frame = socket.next() => {
                    let Some(Ok(Message::Text(text))) = frame else { break };
                    let value: Value = serde_json::from_str(&text).unwrap();
                    let _ = heard_tx.send(value.clone());
                    let (Some(id), Some(method)) = (value.get("id").cloned(), value.get("method").and_then(Value::as_str)) else { continue };
                    if method == "turn/start" && let Some(gate) = turn_gate.take() {
                        gate.await.expect("the test releases the turn response");
                    }
                    let thread = value.pointer("/params/threadId").and_then(Value::as_str).unwrap_or_default();
                    let mid_turn = snapshot.filter(|_| method == "thread/resume" && thread == T);
                    let completed = |id: &str| Message::Text(json!({
                        "method": "turn/completed", "params": { "threadId": T, "turn": { "id": id } }
                    }).to_string().into());
                    if mid_turn == Some("before") {
                        socket.send(completed("active")).await.unwrap();
                    }
                    let result = match method {
                        "thread/backgroundTerminals/list" => Some(json!({ "data": [
                            { "itemId": "cmd-old", "processId": "6" }, { "itemId": "cmd-now", "processId": "7" }
                        ], "nextCursor": null })),
                        "thread/loaded/list" => Some(json!({ "data": [T, HIDDEN, EPHEMERAL], "nextCursor": null })),
                        "thread/resume" | "thread/read" => described(thread).map(|mut thread| {
                            if mid_turn.is_some() {
                                thread["turns"] = json!([{ "id": "active", "status": "inProgress" }]);
                            }
                            json!({ "thread": thread })
                        }),
                        "thread/start" => Some(json!({ "thread": { "id": NEW, "cwd": value.pointer("/params/cwd").cloned().unwrap_or(Value::Null) } })),
                        _ => Some(json!({})),
                    };
                    let answer = match result {
                        Some(result) => json!({ "id": id, "result": result }),
                        None => json!({ "id": id, "error": { "code": -32600, "message": "no such thread" } }),
                    }
                    .to_string();
                    if socket.send(Message::Text(answer.into())).await.is_err() {
                        break;
                    }
                    if let Some(order) = mid_turn {
                        if order == "after" || order == "unrelated" {
                            socket.send(completed(if order == "after" { "active" } else { "another" })).await.unwrap();
                        }
                        socket.send(Message::Text(json!({
                            "method": "item/agentMessage/delta",
                            "params": { "threadId": T, "itemId": "item", "delta": "after resume" }
                        }).to_string().into())).await.unwrap();
                    }
                }
                said = to_say.recv() => {
                    let Some(said) = said else { break };
                    if socket.send(Message::Text(said.to_string().into())).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    (heard, say)
}

async fn hub(dir: &Path) -> (Arc<Server>, String) {
    hub_with_public_names(dir, Vec::new()).await
}

async fn hub_with_public_names(dir: &Path, public_names: Vec<String>) -> (Arc<Server>, String) {
    let codex_home = dir.join("node");
    sync_store::set_enabled(&codex_home, true).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = Config {
        public_names,
        ..Config::for_test(dir, codex_home, port)
    };
    let server = Server::new(config).unwrap();
    tokio::spawn(server::serve(server.clone(), vec![listener], std::future::pending::<()>()));
    (server, format!("http://127.0.0.1:{port}"))
}

/// Waits until the stand-in server has heard a message `matches` accepts.
async fn heard(heard: &mut mpsc::UnboundedReceiver<Value>, matches: impl Fn(&Value) -> bool) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let value = heard.recv().await.expect("the server is still there");
            if matches(&value) {
                return value;
            }
        }
    })
    .await
    .expect("heard in time")
}

async fn follow(base: &str, cookie: &str, after: u64) -> Value {
    reqwest::Client::new().get(format!("{base}/api/sync/live/{T}?after={after}&wait=5")).header("Cookie", cookie).send().await.unwrap().json().await.unwrap()
}

async fn command(base: &str, cookie: &str, body: Value) -> (u16, Value) {
    let response = reqwest::Client::new().post(format!("{base}/api/sync/commands")).header("Cookie", cookie).header("Origin", base).json(&body).send().await.unwrap();
    (response.status().as_u16(), response.json().await.unwrap_or(Value::Null))
}

async fn state_of(base: &str, cookie: &str, id: u64) -> Value {
    for _ in 0..100 {
        let answer: Value = reqwest::Client::new().get(format!("{base}/api/sync/commands/{id}")).header("Cookie", cookie).send().await.unwrap().json().await.unwrap();
        let state = answer["command"]["state"].as_str().unwrap_or_default().to_string();
        if matches!(state.as_str(), "done" | "failed" | "expired") {
            return answer["command"].clone();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("command {id} never finished");
}

#[tokio::test]
async fn attach_to_running_turn_exposes_stop() {
    for order in ["running", "before", "after", "unrelated"] {
        let scratch = scratch(order);
        let (server, base) = hub(&scratch.0).await;
        let state = &server.config.state_dir;
        let (device, secret) = auth::add_device_of(state, "laptop", auth::DeviceKind::Sync).unwrap();
        let owner = Caller { device, name: "laptop".to_string(), agent: true, scope: auth::Scope::Control };
        let file = format!("rollout-2015-10-26T10-00-00-{T}.jsonl");
        let meta = json!({ "type": "session_meta", "payload": { "cwd": scratch.0.join("app") } });
        server.sync_store().unwrap().append(T, &owner, &Upload::first(&file), format!("{meta}\n").as_bytes()).unwrap();
        let (_, token) = auth::add_device(state, "signal-phone").unwrap();
        let phone = format!("{}={token}", auth::DEVICE_COOKIE);
        let socket = scratch.0.join("app.sock");
        let (mut heard_rx, _say) = fake_app_server_with_snapshot(&socket, None, Some(order)).await;
        let (host, mut incoming) = Host::new(&scratch.0);
        host.look(&[socket], &Settings::default()).await;
        assert!(host.attached());
        let client = HubClient::new(&base, &secret).unwrap();
        tokio::time::timeout(Duration::from_secs(5), host.publish(&client, &mut incoming)).await.unwrap().unwrap();

        let seen = follow(&base, &phone, 0).await;
        let running = order == "running" || order == "unrelated";
        assert_eq!(seen["running"], running, "{order}: {seen}");
        let methods: Vec<_> = seen["events"].as_array().unwrap().iter()
            .filter_map(|event| event["message"]["method"].as_str()).collect();
        let expected = match order {
            "before" => vec!["turn/completed", "item/agentMessage/delta"],
            "running" => vec!["turn/started", "item/agentMessage/delta"],
            _ => vec!["turn/started", "turn/completed", "item/agentMessage/delta"],
        };
        assert_eq!(methods, expected, "{order}");
        if running {
            assert_eq!(seen["turn"], "active");
            let (status, sent) = command(&base, &phone, json!({ "kind": "send", "thread": T, "text": "continue" })).await;
            assert_eq!(status, 200, "{sent}");
            host.wait_for_commands(&client, 0).await.unwrap();
            let steer = heard(&mut heard_rx, |msg| msg["method"] == "turn/steer").await;
            assert_eq!(steer["params"]["expectedTurnId"], "active");
            let (status, stopped) = command(&base, &phone, json!({ "kind": "stop", "thread": T })).await;
            assert_eq!(status, 200, "{stopped}");
            host.wait_for_commands(&client, 0).await.unwrap();
            let stop = heard(&mut heard_rx, |msg| msg["method"] == "turn/interrupt").await;
            assert_eq!(stop["params"]["turnId"], "active");
        }
    }
}

#[tokio::test]
async fn a_phone_follows_a_turn_on_the_laptop_answers_its_approval_steers_and_stops_it() {
    let scratch = scratch("follow");
    let (server, base) = hub(&scratch.0).await;
    // The laptop's agent, paired, with its thread published.
    let state = &server.config.state_dir;
    let (laptop, secret) = auth::add_device_of(state, "laptop", auth::DeviceKind::Sync).unwrap();
    let owner = Caller { device: laptop.clone(), name: "laptop".to_string(), agent: true, scope: auth::Scope::Control };
    let file = format!("rollout-2015-10-26T10-00-00-{T}.jsonl");
    server.sync_store().unwrap().append(T, &owner, &Upload::first(&file), b"{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/home/user/app\"}}\n").unwrap();
    // A phone's device cookie: since sign-in replaced pairing, the device cookies that still open
    // the hub are the Signal bridges' (a paired browser's opens nothing).
    let (phone_id, phone_token) = auth::add_device(state, "signal-phone").unwrap();
    let phone = format!("{}={phone_token}", auth::DEVICE_COOKIE);
    let _ = phone_id;
    // A server on the laptop that the agent attaches to (the TUI's control socket, say).
    let laptop_home = scratch.0.join("laptop");
    let socket = laptop_home.join("app-server-control").join("app-server-control.sock");
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let (mut heard_rx, say) = fake_app_server(&socket).await;
    let (host, mut incoming) = Host::new(&laptop_home);
    let settings = Settings { exclude: vec![PathBuf::from("/home/user/secret")], ..Settings::default() };
    host.look(std::slice::from_ref(&socket), &settings).await;
    assert!(host.attached());
    let hello = heard(&mut heard_rx, |v| v["method"] == "initialize").await;
    assert_eq!(hello["params"]["capabilities"]["experimentalApi"], true, "the wider permissions an approval asks for are sent");
    let hub_client = Arc::new(HubClient::new(&base, &secret).unwrap());
    {
        let (host, hub_client) = (host.clone(), hub_client.clone());
        tokio::spawn(async move {
            loop {
                let _ = host.publish(&hub_client, &mut incoming).await;
            }
        });
    }
    {
        let (host, hub_client) = (host.clone(), hub_client.clone());
        tokio::spawn(async move {
            loop {
                if host.wait_for_commands(&hub_client, 2).await.is_err() {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        });
    }
    // A turn starts on the laptop and asks for an approval; the phone sees both.
    say.send(json!({ "method": "turn/started", "params": { "threadId": T, "turn": { "id": "turn-1" } } })).unwrap();
    say.send(json!({ "method": "item/agentMessage/delta", "params": { "threadId": T, "itemId": "m1", "delta": "Cleaning up" } })).unwrap();
    say.send(json!({ "id": 41, "method": "item/commandExecution/requestApproval", "params": { "threadId": T, "command": "rm -rf build" } })).unwrap();
    // The excluded thread's events never reach the hub.
    say.send(json!({ "method": "turn/started", "params": { "threadId": HIDDEN, "turn": { "id": "turn-x" } } })).unwrap();
    let mut seen = json!({});
    for _ in 0..50 {
        seen = follow(&base, &phone, 0).await;
        if seen["pending"].as_array().is_some_and(|p| !p.is_empty()) {
            break;
        }
    }
    assert_eq!((seen["running"].as_bool(), seen["turn"].as_str(), seen["online"].as_bool()), (Some(true), Some("turn-1"), Some(true)));
    assert_eq!(seen["pending"][0]["id"], 41);
    assert_eq!(seen["whole"], json!([41]), "the agent says that it sent all of the request");
    // A page that does not say it showed the request gets no approval through, as release 0.9.11.1's.
    let (status, refused) = command(&base, &phone, json!({ "kind": "approve", "thread": T, "request": 41, "decision": "accept" })).await;
    assert_eq!((status, refused["error"].as_str()), (400, Some(ANSWER_THERE)));
    assert!(seen["events"].as_array().unwrap().iter().any(|e| e["message"]["params"]["delta"] == "Cleaning up"));
    let hidden: Value = reqwest::Client::new().get(format!("{base}/api/sync/live/{HIDDEN}")).header("Cookie", &phone).send().await.unwrap().json().await.unwrap_or(Value::Null);
    assert!(hidden.get("events").is_none(), "a thread kept on its device is followed by nobody: {hidden}");
    // The phone approves: the laptop's server gets the answer, through the policy.
    let (status, sent) = command(&base, &phone, json!({ "kind": "approve", "thread": T, "request": 41, "decision": "accept", "shown": true, "seen": { "method": "item/commandExecution/requestApproval", "params": seen["pending"][0]["params"], "item": null } })).await;
    assert_eq!(status, 200, "{sent}");
    let answer = heard(&mut heard_rx, |v| v.get("id") == Some(&json!(41)) && v.get("result").is_some()).await;
    assert_eq!(answer["result"]["decision"], "accept");
    assert_eq!(state_of(&base, &phone, sent["command"]["id"].as_u64().unwrap()).await["state"], "done");
    say.send(json!({ "method": "serverRequest/resolved", "params": { "threadId": T, "requestId": 41 } })).unwrap();
    // A message while the turn runs steers it; Stop interrupts it.
    let (_, sent) = command(&base, &phone, json!({ "kind": "send", "thread": T, "text": "keep the logs" })).await;
    let steer = heard(&mut heard_rx, |v| v["method"] == "turn/steer").await;
    assert_eq!((steer["params"]["expectedTurnId"].as_str(), steer["params"]["input"][0]["text"].as_str()), (Some("turn-1"), Some("keep the logs")));
    assert_eq!(state_of(&base, &phone, sent["command"]["id"].as_u64().unwrap()).await["state"], "done");
    let (_, sent) = command(&base, &phone, json!({ "kind": "stop", "thread": T })).await;
    let stop = heard(&mut heard_rx, |v| v["method"] == "turn/interrupt").await;
    assert_eq!(stop["params"]["turnId"], "turn-1");
    assert_eq!(state_of(&base, &phone, sent["command"]["id"].as_u64().unwrap()).await["state"], "done");
    // Ragon stopped the turn: the phone is told why, once, and nothing of the excluded thread's.
    let reason = |thread: &str| json!({ "method": "warning", "params": { "threadId": thread, "message": format!("The turn was stopped: box sent nothing for 15 minutes. When it is back: ragon resume {thread}") } });
    say.send(reason(HIDDEN)).unwrap();
    say.send(reason(T)).unwrap();
    // When the turn ends, the next message starts a turn, with the model chosen.
    say.send(json!({ "method": "turn/completed", "params": { "threadId": T, "turn": { "id": "turn-1" } } })).unwrap();
    // The mock's words reach the hub through the agent's own tick, so the phone looks every 100 ms
    // for up to 10 s (fifty looks in a row without a pause ended before the first one arrived).
    for _ in 0..100 {
        seen = follow(&base, &phone, 0).await;
        if seen["running"] == false {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let told: Vec<&Value> = seen["events"].as_array().unwrap().iter().map(|e| &e["message"]).filter(|m| m["method"] == "warning").collect();
    assert_eq!(told, [&reason(T)]);
    // Asked of the hub itself: its route answers nothing for a thread it does not store.
    assert!(server.sync_live().unwrap().follow(HIDDEN, 0).events.is_empty(), "the stop reason of a thread kept on its device");
    let (_, sent) = command(&base, &phone, json!({ "kind": "send", "thread": T, "text": "now the docs", "model": "fake-model" })).await;
    let start = heard(&mut heard_rx, |v| v["method"] == "turn/start").await;
    assert_eq!((start["params"]["model"].as_str(), start["params"]["threadId"].as_str()), (Some("fake-model"), Some(T)));
    assert_eq!(state_of(&base, &phone, sent["command"]["id"].as_u64().unwrap()).await["state"], "done");
    // A new thread in one of the laptop's folders.
    let (status, sent) = command(&base, &phone, json!({ "kind": "start", "device": laptop, "cwd": "/home/user/app", "text": "a new task" })).await;
    assert_eq!(status, 200, "{sent}");
    let opened = heard(&mut heard_rx, |v| v["method"] == "thread/start").await;
    assert_eq!(opened["params"]["cwd"], "/home/user/app");
    let done = state_of(&base, &phone, sent["command"]["id"].as_u64().unwrap()).await;
    assert_eq!((done["state"].as_str(), done["thread"].as_str()), (Some("done"), Some(NEW)));
    // A folder the laptop did not offer is refused by the hub.
    let (status, _) = command(&base, &phone, json!({ "kind": "start", "device": laptop, "cwd": "/home/user/secret/x", "text": "no" })).await;
    assert_eq!(status, 400);
}

/// What the stand-in server has heard since the last look, without waiting.
#[tokio::test]
async fn executed_send_ack_survives_disconnect() {
    let scratch = scratch("lost-ack");
    let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_addr = relay.local_addr().unwrap();
    let relay_base = format!("http://{relay_addr}");
    let (server, base) = hub_with_public_names(&scratch.0, vec![relay_addr.to_string()]).await;
    let state = &server.config.state_dir;
    let (laptop, secret) = auth::add_device_of(state, "laptop", auth::DeviceKind::Sync).unwrap();
    let owner = Caller { device: laptop, name: "laptop".into(), agent: true, scope: auth::Scope::Control };
    let file = format!("rollout-2015-10-26T10-00-00-{T}.jsonl");
    server.sync_store().unwrap().append(T, &owner, &Upload::first(&file), b"{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/workspace/project\"}}\n").unwrap();
    let (_, token) = auth::add_device(state, "signal-phone").unwrap();
    let phone = format!("{}={token}", auth::DEVICE_COOKIE);

    let laptop_home = scratch.0.join("laptop");
    std::fs::create_dir_all(&laptop_home).unwrap();
    let socket = laptop_home.join("control.sock");
    let (release_turn, turn_gate) = tokio::sync::oneshot::channel();
    let (mut heard_rx, _say) = fake_app_server_with_turn_gate(&socket, Some(turn_gate)).await;
    let (host, _incoming) = Host::new(&laptop_home);
    host.look(&[socket], &Settings::default()).await;
    assert!(host.attached());

    let hub_client = HubClient::new(&base, &secret).unwrap();
    host.wait_for_commands(&hub_client, 0).await.unwrap();
    let (status, sent) = command(&base, &phone, json!({ "kind": "send", "thread": T, "text": "hello", "model": "fake-model" })).await;
    assert_eq!(status, 200, "{sent}");
    let id = sent["command"]["id"].as_u64().unwrap();

    // Relay the delivery to the real hub. Once the app-server has received turn/start, cut the
    // connection before releasing its successful response, so the acknowledgement cannot arrive.
    let hub_addr = base.strip_prefix("http://").unwrap().to_string();
    let (disconnect, disconnected) = tokio::sync::oneshot::channel();
    let (confirm_cut, cut_confirmed) = tokio::sync::oneshot::channel();
    let (restore, mut restored) = tokio::sync::oneshot::channel();
    let relay_task = tokio::spawn(async move {
        {
            let (mut downstream, _) = relay.accept().await.unwrap();
            let mut upstream = tokio::net::TcpStream::connect(&hub_addr).await.unwrap();
            tokio::select! {
                result = tokio::io::copy_bidirectional(&mut downstream, &mut upstream) => {
                    result.unwrap();
                }
                _ = disconnected => {}
            }
        }
        confirm_cut.send(()).unwrap();
        loop {
            tokio::select! {
                biased;
                _ = &mut restored => break,
                connection = relay.accept() => drop(connection.unwrap()),
            }
        }
        loop {
            let (mut downstream, _) = relay.accept().await.unwrap();
            let mut upstream = tokio::net::TcpStream::connect(&hub_addr).await.unwrap();
            let _ = tokio::io::copy_bidirectional(&mut downstream, &mut upstream).await;
        }
    });
    let relay_client = HubClient::new(&relay_base, &secret).unwrap();
    let sending = tokio::spawn({
        let (host, relay_client) = (host.clone(), relay_client.clone());
        async move { host.wait_for_commands(&relay_client, 0).await }
    });
    heard(&mut heard_rx, |msg| msg["method"] == "turn/start").await;
    disconnect.send(()).unwrap();
    cut_confirmed.await.unwrap();
    release_turn.send(()).unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(10), sending).await.unwrap().unwrap();
    let live = server.sync_live().unwrap();
    assert_eq!(live.command_state(id).unwrap().state, "delivered");

    restore.send(()).unwrap();
    host.wait_for_commands(&relay_client, 0).await.unwrap();
    host.wait_for_commands(&relay_client, 0).await.unwrap();
    assert!(!heard_so_far(&mut heard_rx).iter().any(|msg| msg["method"] == "turn/start"), "reconnection must not start a second turn");
    if live.command_state(id).unwrap().state == "delivered" {
        // A missing acknowledgement becomes the failure the phone shows at the hub deadline.
        tokio::time::sleep(ANSWER_WITHIN + Duration::from_secs(1)).await;
        host.wait_for_commands(&relay_client, 0).await.unwrap();
    }
    relay_task.abort();
    let outcome = state_of(&base, &phone, id).await;
    assert_eq!(outcome["state"], "done", "reconnection lost the completed local turn's outcome: {outcome}");
}

fn heard_so_far(heard: &mut mpsc::UnboundedReceiver<Value>) -> Vec<Value> {
    std::iter::from_fn(|| heard.try_recv().ok()).collect()
}

#[tokio::test]
async fn the_host_refuses_what_concerns_a_thread_kept_on_this_device_and_answers_an_approval_in_its_own_thread() {
    let scratch = scratch("kept");
    let socket = scratch.0.join("s.sock");
    let (mut heard_rx, say) = fake_app_server(&socket).await;
    let (events, mut asked) = mpsc::unbounded_channel();
    let connection = Connection::open(&socket, events).await.unwrap();
    let settings = Settings { exclude: vec![PathBuf::from("/home/user/secret")], ..Settings::default() };
    // Neither the excluded thread nor the throwaway is attached.
    assert_eq!(connection.attach_loaded(&settings).await.into_iter().collect::<Vec<_>>(), vec![T.to_string()]);
    let (policy, home) = (Policy::embedded(), scratch.0.join("home"));
    let carry = |command: Value| {
        let (connection, policy, home) = (connection.clone(), &policy, &home);
        async move { connection.carry_out(policy, home, &command).await }
    };
    heard_so_far(&mut heard_rx);
    let kept: Result<Option<String>, String> = Err("this thread is kept on this device".to_string());
    // Send and stop leave a kept thread alone, loaded or not, and one the server does not know.
    say.send(json!({ "method": "turn/started", "params": { "threadId": HIDDEN, "turn": { "id": "turn-h" } } })).unwrap();
    say.send(json!({ "method": "turn/started", "params": { "threadId": EPHEMERAL, "turn": { "id": "turn-e" } } })).unwrap();
    for thread in [HIDDEN, EPHEMERAL, UNLOADED_HIDDEN, "01501d9e-35a4-7942-99ae-c3151dc1ffff"] {
        assert_eq!(carry(json!({ "kind": "send", "thread": thread, "text": "hi" })).await, kept, "send to {thread}");
        assert_eq!(carry(json!({ "kind": "stop", "thread": thread })).await, kept, "stop on {thread}");
    }
    let methods: Vec<Value> = heard_so_far(&mut heard_rx).iter().map(|v| v["method"].clone()).collect();
    assert!(methods.iter().all(|m| m == "thread/read"), "only reads, never a resume, a turn or an interrupt: {methods:?}");
    // A published thread not loaded yet is resumed, then gets its turn.
    assert_eq!(carry(json!({ "kind": "send", "thread": UNLOADED, "text": "hi" })).await, Ok(Some(UNLOADED.to_string())));
    let methods: Vec<Value> = heard_so_far(&mut heard_rx).iter().map(|v| v["method"].clone()).collect();
    assert_eq!(methods, vec![json!("thread/read"), json!("thread/resume"), json!("turn/start")]);
    // Approvals: one not waiting, ones asked in kept threads, and one whose thread the hub names wrongly.
    assert_eq!(carry(json!({ "kind": "approve", "thread": T, "request": 50, "decision": "accept" })).await, Err("that approval is not waiting any more".to_string()));
    for (id, thread) in [(51, HIDDEN), (52, EPHEMERAL), (53, T)] {
        say.send(json!({ "id": id, "method": "item/commandExecution/requestApproval", "params": { "threadId": thread, "command": "rm -rf build" } })).unwrap();
    }
    let mut requests = 0;
    while requests < 3 {
        let (_, message) = tokio::time::timeout(Duration::from_secs(10), asked.recv()).await.expect("asked in time").unwrap();
        requests += usize::from(message.get("id").is_some());
    }
    assert_eq!(carry(json!({ "kind": "approve", "thread": T, "request": 51, "decision": "accept" })).await, kept);
    assert_eq!(carry(json!({ "kind": "approve", "thread": T, "request": 52, "decision": "accept" })).await, kept);
    assert_eq!(carry(json!({ "kind": "approve", "thread": HIDDEN, "request": 53, "decision": "accept", "shown": true, "seen": { "method": "item/commandExecution/requestApproval", "params": { "threadId": T, "command": "rm -rf build" }, "item": null } })).await, Ok(Some(T.to_string())));
    // An answer is sent without waiting for one back: everything heard up to it is in order.
    let mut answered = Vec::new();
    while answered.last() != Some(&json!(53)) {
        let value = heard(&mut heard_rx, |v| v.get("result").is_some()).await;
        answered.push(value["id"].clone());
    }
    assert_eq!(answered, vec![json!(53)], "only the approval in a published thread is answered");
    // A new thread starts only in a folder this device offers.
    for cwd in ["/home/user/secret/x", "/home/user/elsewhere"] {
        assert_eq!(carry(json!({ "kind": "start", "cwd": cwd, "text": "no" })).await, Err("a new thread starts in one of the folders this device offers".to_string()));
    }
    assert!(heard_so_far(&mut heard_rx).iter().all(|v| v["method"] != "thread/start"));
}

#[tokio::test]
#[ignore = "bug #7060: discovery resumes threads it already knows are kept"]
async fn a_kept_loaded_thread_is_inspected_once_per_attachment() {
    let scratch = scratch("kept-discovery");
    let socket = scratch.0.join("s.sock");
    let (mut heard_rx, _say) = fake_app_server(&socket).await;
    let (events, _asked) = mpsc::unbounded_channel();
    let connection = Connection::open(&socket, events).await.unwrap();
    let settings = Settings { exclude: vec![PathBuf::from("/home/user/secret")], ..Settings::default() };
    let expected = [T.to_string()].into_iter().collect();
    assert_eq!(connection.attach_loaded(&settings).await, expected);
    assert_eq!(connection.attach_loaded(&settings).await, expected);
    let requests = heard_so_far(&mut heard_rx);

    // A folder previously kept must still attach when it is offered again.
    assert!(connection.attach_loaded(&Settings::default()).await.contains(HIDDEN));
    assert!(!connection.holds(EPHEMERAL));

    for kept in [HIDDEN, EPHEMERAL] {
        let resumes = requests.iter().filter(|v| v["method"] == "thread/resume" && v["params"]["threadId"] == kept).count();
        assert_eq!(resumes, 1, "an unchanged kept thread was resumed again: {kept}");
    }
}

#[tokio::test]
async fn a_folder_excluded_while_its_thread_is_followed_is_let_go() {
    let scratch = scratch("let-go");
    let socket = scratch.0.join("s.sock");
    let (_heard, _say) = fake_app_server(&socket).await;
    let (events, _asked) = mpsc::unbounded_channel();
    let connection = Connection::open(&socket, events).await.unwrap();
    let followed: Vec<String> = connection.attach_loaded(&Settings::default()).await.into_iter().collect();
    assert_eq!(followed, vec![T.to_string(), HIDDEN.to_string()]);
    // `ragon sync exclude /home/user/secret` while the thread is loaded: the next look lets it go.
    let settings = Settings { exclude: vec![PathBuf::from("/home/user/secret")], ..Settings::default() };
    assert_eq!(connection.attach_loaded(&settings).await.into_iter().collect::<Vec<_>>(), vec![T.to_string()]);
    assert!(!connection.holds(HIDDEN), "its events no longer reach the hub");
    let refused = connection.carry_out(&Policy::embedded(), &scratch.0.join("home"), &json!({ "kind": "send", "thread": HIDDEN, "text": "hi" })).await;
    assert_eq!(refused, Err("this thread is kept on this device".to_string()));
}

#[tokio::test]
async fn a_subagents_thread_and_one_the_server_answers_about_as_another_are_kept() {
    let scratch = scratch("subagent");
    let socket = scratch.0.join("s.sock");
    let (mut heard_rx, _say) = fake_app_server(&socket).await;
    let (events, _asked) = mpsc::unbounded_channel();
    let connection = Connection::open(&socket, events).await.unwrap();
    // With a folder excluded, a thread whose folder is unknown is kept: an answer about another
    // thread says nothing of this one's.
    let settings = Settings { exclude: vec![PathBuf::from("/home/user/secret")], ..Settings::default() };
    connection.attach_loaded(&settings).await;
    heard_so_far(&mut heard_rx);
    for thread in [SUBAGENT, MISLABELED] {
        let refused = connection.carry_out(&Policy::embedded(), &scratch.0.join("home"), &json!({ "kind": "send", "thread": thread, "text": "hi" })).await;
        assert_eq!(refused, Err("this thread is kept on this device".to_string()), "send to {thread}");
    }
    let methods: Vec<Value> = heard_so_far(&mut heard_rx).iter().map(|v| v["method"].clone()).collect();
    assert!(methods.iter().all(|m| m == "thread/read"), "only reads: {methods:?}");
}

#[tokio::test]
async fn the_host_offers_no_ask_folder_or_none_and_sends_as_the_policy_vets() {
    let scratch = scratch("offers");
    let socket = scratch.0.join("s.sock");
    let (mut heard_rx, _say) = fake_app_server(&socket).await;
    let (events, _asked) = mpsc::unbounded_channel();
    let connection = Connection::open(&socket, events).await.unwrap();
    connection.attach_loaded(&Settings::default()).await;
    let (policy, home) = (Policy::embedded(), scratch.0.join("home"));
    let folder = home.join("ask").join(ASKED);
    std::fs::create_dir_all(&folder).unwrap();
    heard_so_far(&mut heard_rx);
    for thread in [ASKED, NO_FOLDER] {
        assert_eq!(connection.carry_out(&policy, &home, &json!({ "kind": "send", "thread": thread, "text": "hi" })).await, Ok(Some(thread.to_string())));
    }
    // The resume went through the policy as the page's would: an Ask thread stays in its folder.
    let resumed = heard_so_far(&mut heard_rx).into_iter().find(|v| v["method"] == "thread/resume" && v["params"]["threadId"] == ASKED).unwrap();
    assert_eq!(resumed["params"]["cwd"], json!(std::fs::canonicalize(&folder).unwrap().to_string_lossy()));
    assert_eq!(resumed["params"]["sandbox"], "workspace-write");
    // Both are followed now, yet neither folder is offered for a new thread.
    assert!(connection.holds(ASKED) && connection.holds(NO_FOLDER));
    assert_eq!(connection.projects(), vec!["/home/user/app".to_string(), "/home/user/secret/x".to_string()]);
    for cwd in ["/home/user/ask/q", ""] {
        assert_eq!(
            connection.carry_out(&policy, &home, &json!({ "kind": "start", "cwd": cwd, "text": "no" })).await,
            Err("a new thread starts in one of the folders this device offers".to_string())
        );
    }
}

#[tokio::test]
async fn an_approval_is_accept_or_decline_of_a_command_or_a_file_change_and_answered_once() {
    let scratch = scratch("answer");
    let socket = scratch.0.join("s.sock");
    let (mut heard_rx, say) = fake_app_server(&socket).await;
    let (events, mut asked) = mpsc::unbounded_channel();
    let connection = Connection::open(&socket, events).await.unwrap();
    connection.attach_loaded(&Settings::default()).await;
    let (policy, home) = (Policy::embedded(), scratch.0.join("home"));
    say.send(json!({ "id": 60, "method": "item/commandExecution/requestApproval", "params": { "threadId": T, "command": "make" } })).unwrap();
    say.send(json!({ "id": 61, "method": "item/tool/requestUserInput", "params": { "threadId": T, "questions": [] } })).unwrap();
    for _ in 0..2 {
        tokio::time::timeout(Duration::from_secs(10), asked.recv()).await.expect("asked in time").unwrap();
    }
    let carry = |command: Value| {
        let (connection, policy, home) = (connection.clone(), &policy, &home);
        async move { connection.carry_out(policy, home, &command).await }
    };
    for decision in ["acceptForSession", "cancel"] {
        assert_eq!(carry(json!({ "kind": "approve", "request": 60, "decision": decision })).await, Err("an approval is accept or decline".to_string()));
    }
    assert_eq!(carry(json!({ "kind": "approve", "request": 61, "decision": "accept" })).await, Err("this question is answered on the device itself".to_string()));
    assert_eq!(carry(json!({ "kind": "approve", "request": 60, "decision": "decline" })).await, Ok(Some(T.to_string())));
    // A second answer before the server says the request is resolved is refused, not sent.
    assert!(carry(json!({ "kind": "approve", "request": 60, "decision": "accept", "shown": true, "seen": { "method": "item/commandExecution/requestApproval", "params": { "threadId": T, "command": "make" }, "item": null } })).await.unwrap_err().contains("no server request 60"));
    let answer = heard(&mut heard_rx, |v| v.get("result").is_some()).await;
    assert_eq!(answer, json!({ "id": 60, "result": { "decision": "decline" } }));
    // A message after it: once its turn is answered, the server has heard everything sent before.
    assert_eq!(carry(json!({ "kind": "send", "thread": T, "text": "go on" })).await, Ok(Some(T.to_string())));
    let after: Vec<Value> = heard_so_far(&mut heard_rx);
    assert!(after.iter().all(|v| v.get("result").is_none()), "answered once: {after:?}");
}

#[tokio::test]
async fn an_approval_needs_a_page_that_showed_the_request_and_a_request_that_lists_it() {
    let scratch = scratch("shown");
    let socket = scratch.0.join("s.sock");
    let (mut heard_rx, say) = fake_app_server(&socket).await;
    let (events, mut asked) = mpsc::unbounded_channel();
    let connection = Connection::open(&socket, events).await.unwrap();
    connection.attach_loaded(&Settings::default()).await;
    let (policy, home) = (Policy::embedded(), scratch.0.join("home"));
    let ask = |id: u64, list: Value| json!({ "id": id, "method": "item/commandExecution/requestApproval", "params": { "threadId": T, "command": "make", "availableDecisions": list } });
    for request in [ask(41, Value::Null), ask(42, json!(["decline", "cancel"])), ask(43, json!(["accept", "cancel"]))] {
        say.send(request).unwrap();
        tokio::time::timeout(Duration::from_secs(10), asked.recv()).await.expect("asked in time").unwrap();
    }
    let carry = |command: Value| {
        let (connection, policy, home) = (connection.clone(), &policy, &home);
        async move { connection.carry_out(policy, home, &command).await }
    };
    // What a hub of release 0.9.11.1 passes on does not say that the request was shown.
    let remote: Value = serde_json::from_str(include_str!("../../web/vectors/remote-approval.json")).unwrap();
    let older = |name: &str| remote["recorded"][name]["commands"][0].clone();
    let there = Err(ANSWER_THERE.to_string());
    assert_eq!(carry(older("hub_accept")).await, there);
    let seen = |list: Value| json!({ "method": "item/commandExecution/requestApproval", "params": ask(0, list)["params"], "item": null });
    assert_eq!(carry(json!({ "kind": "approve", "request": 41, "decision": "accept", "shown": "yes", "seen": seen(Value::Null) })).await, there);
    assert_eq!(carry(json!({ "kind": "approve", "request": 41, "decision": "accept", "shown": true })).await, there, "not said what was shown");
    assert_eq!(carry(json!({ "kind": "approve", "request": 42, "decision": "accept", "shown": true, "seen": seen(json!(["decline", "cancel"])) })).await, there);
    let done = Ok(Some(T.to_string()));
    assert_eq!(carry(json!({ "kind": "approve", "request": 43, "decision": "accept", "shown": true, "seen": seen(json!(["accept", "cancel"])) })).await, done);
    assert_eq!(carry(older("hub_decline")).await, done);
    let mut answers = Vec::new();
    while answers.len() < 2 {
        answers.push(heard(&mut heard_rx, |v| v.get("result").is_some()).await);
    }
    assert_eq!(answers, [json!({ "id": 43, "result": { "decision": "accept" } }), json!({ "id": 41, "result": { "decision": "decline" } })]);
}

/// The page elsewhere may not have heard the last messages yet; the connection has.
#[tokio::test]
async fn an_approval_is_sent_only_for_what_its_request_asks_now() {
    let scratch = scratch("orders");
    let socket = scratch.0.join("s.sock");
    let (mut heard_rx, say) = fake_app_server(&socket).await;
    let (events, mut told) = mpsc::unbounded_channel();
    let connection = Connection::open(&socket, events).await.unwrap();
    connection.attach_loaded(&Settings::default()).await;
    let (policy, home) = (Policy::embedded(), scratch.0.join("home"));
    let vectors: Value = serde_json::from_str(include_str!("../../web/vectors/approval-scope.json")).unwrap();
    let (mut accepted, mut changed) = (Vec::new(), 0);
    for (index, case) in vectors["orders"].as_array().unwrap().iter().enumerate() {
        // Request ids are never used again.
        let id = 100 + index * 2;
        let text = case.to_string().replace("\"t1\"", &format!("\"{T}\"")).replace("\"f1\"", &format!("\"f-{index}\"")).replace("\"c1\"", &format!("\"c-{index}\""))
            .replace("\"id\":7,", &format!("\"id\":{id},")).replace("\"id\":8,", &format!("\"id\":{},", id + 1)).replace("\"requestId\":7,", &format!("\"requestId\":{id},")).replace("\"requestId\":7}", &format!("\"requestId\":{id}}}"));
        let own: Value = serde_json::from_str(&text).unwrap();
        for message in own["before"].as_array().unwrap().iter().chain(own["after"].as_array().unwrap()) {
            say.send(message.clone()).unwrap();
        }
        // Once the last message is passed on, all are taken in.
        say.send(json!({ "method": "item/agentMessage/delta", "params": { "threadId": T, "turnId": "u1", "itemId": format!("m-{index}"), "delta": "said" } })).unwrap();
        let mut over = false;
        loop {
            let (thread, message) = tokio::time::timeout(Duration::from_secs(10), told.recv()).await.expect("told in time").unwrap();
            over |= thread == T && message["method"] == "serverRequest/resolved" && message["params"]["requestId"] == id;
            if message["params"]["itemId"] == format!("m-{index}") {
                break;
            }
        }
        let approve = json!({ "kind": "approve", "request": id, "decision": "accept", "shown": true, "seen": own["seen"] });
        let answer = connection.carry_out(&policy, &home, &approve).await;
        assert_eq!(answer.is_ok(), case["passes"] == true, "{}: {answer:?}", case["name"]);
        changed += usize::from(answer == Err(CHANGED.to_string()));
        // Who follows the thread is told that the request is over, whatever took its place.
        if case["waits"] == false {
            assert!(over, "{}", case["name"]);
        }
        if case["passes"] == true {
            accepted.push(json!(id));
        }
    }
    assert!(changed > 10 && accepted.len() > 5, "{changed} {accepted:?}");
    // A message after them: once its turn is answered, the server has heard everything sent before.
    assert_eq!(connection.carry_out(&policy, &home, &json!({ "kind": "send", "thread": T, "text": "go on" })).await, Ok(Some(T.to_string())));
    let answers: Vec<Value> = heard_so_far(&mut heard_rx).iter().filter(|v| v.get("result").is_some()).map(|v| v["id"].clone()).collect();
    assert_eq!(answers, accepted);
}

#[tokio::test]
async fn an_approval_is_given_only_for_what_the_request_and_its_item_still_say() {
    let scratch = scratch("seen");
    let socket = scratch.0.join("s.sock");
    let (mut heard_rx, say) = fake_app_server(&socket).await;
    let (events, mut asked) = mpsc::unbounded_channel();
    let connection = Connection::open(&socket, events).await.unwrap();
    connection.attach_loaded(&Settings::default()).await;
    let (policy, home) = (Policy::embedded(), scratch.0.join("home"));
    let carry = |command: Value| {
        let (connection, policy, home) = (connection.clone(), &policy, &home);
        async move { connection.carry_out(policy, home, &command).await }
    };
    let changed = Err(CHANGED.to_string());
    let done = Ok(Some(T.to_string()));
    let remote: Value = serde_json::from_str(include_str!("../../web/vectors/remote-approval.json")).unwrap();
    let (mut lists, mut accepted) = (0, Vec::new());
    for (index, case) in remote["seen"].as_array().unwrap().iter().enumerate() {
        // Each case has a thread's messages of its own item.
        let own = |value: &Value| -> Value {
            let text = value.to_string().replace("\"t1\"", &format!("\"{T}\"")).replace("\"f1\"", &format!("\"f-{index}\"")).replace("\"c1\"", &format!("\"c-{index}\""));
            serde_json::from_str(&text).unwrap()
        };
        for step in own(&case["steps"]).as_array().unwrap() {
            say.send(match step.get("snapshot") {
                Some(items) => json!({ "id": format!("read-{index}"), "result": { "thread": { "id": T, "turns": [{ "id": "u1", "items": items }] } } }),
                None => step.clone(),
            })
            .unwrap();
        }
        let mut request = own(&case["request"]);
        request["id"] = json!(index);
        say.send(request).unwrap();
        // The request is the last of them: once it is passed on, all are taken in.
        loop {
            let (_, message) = tokio::time::timeout(Duration::from_secs(10), asked.recv()).await.expect("asked in time").unwrap();
            lists += usize::from(message["method"] == "item/fileChange/patchUpdated");
            if message["id"] == index {
                break;
            }
        }
        let approve = json!({ "kind": "approve", "request": index, "decision": "accept", "shown": true, "seen": own(&case["seen"]) });
        let current = case["current"] == true;
        assert_eq!(carry(approve).await, if current { done.clone() } else { changed.clone() }, "{}", case["name"]);
        if current {
            accepted.push(json!(index));
        } else {
            // Declining needs nothing shown.
            assert_eq!(carry(json!({ "kind": "approve", "request": index, "decision": "decline" })).await, done, "{}", case["name"]);
        }
    }
    assert!(lists > 3, "the lists of a change are passed on: {lists}");
    // The server asks again under the same id: the answer to the first is none to the second.
    let params = json!({ "threadId": T, "turnId": "u1", "itemId": "c", "command": "make" });
    for command in ["make", "make install"] {
        let mut request = json!({ "id": 700, "method": "item/commandExecution/requestApproval", "params": params });
        request["params"]["command"] = json!(command);
        say.send(request).unwrap();
        tokio::time::timeout(Duration::from_secs(10), asked.recv()).await.expect("asked in time").unwrap();
    }
    assert_eq!(carry(json!({ "kind": "approve", "request": 700, "decision": "accept", "shown": true, "seen": { "method": "item/commandExecution/requestApproval", "params": params, "item": null } })).await, changed);
    // A message after it: once its turn is answered, the server has heard everything sent before.
    assert_eq!(carry(json!({ "kind": "send", "thread": T, "text": "go on" })).await, done);
    let answers: Vec<Value> = heard_so_far(&mut heard_rx).iter().filter(|v| v["result"]["decision"] == "accept").map(|v| v["id"].clone()).collect();
    assert_eq!(answers, accepted, "only what was current is approved");
}

#[cfg(unix)]
mod real_app_server {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::Ordering;
    use std::sync::Mutex;

    use ragon_sync::agent::Agent;
    use ragon_sync::config::DeviceFile;
    use ragon_web_server::app_server::AppServer;
    use ragon_web_server::app_server::Launch;
    use ragon_web_server::app_server::server_args;
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;

    use super::*;

    fn is_executable(path: &Path) -> bool {
        std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && (meta.permissions().mode() & 0o111) != 0)
    }

    /// What the approved command prints. The command's own text does not hold it, so finding it in a
    /// tool output proves that the command ran.
    const APPROVED_OUTPUT: &str = "approved-by-phone";
    const APPROVED_COMMAND: &str = "printf 'approved-by-%s' phone";

    /// The tool calls whose output, as the model received it, is the approved command's.
    fn approved_calls(request: &Value) -> std::collections::BTreeSet<String> {
        request["input"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|item| item["type"].as_str().is_some_and(|kind| kind.ends_with("call_output")))
            .filter(|item| item["output"].to_string().contains(APPROVED_OUTPUT))
            .filter_map(|item| item["call_id"].as_str().map(str::to_owned))
            .collect()
    }

    /// Finds the built `ragon` binary: `RAGON_REAL_BIN` / `RAGON_BIN`, else the workspace export's
    /// sibling `codex`/`ragon` next to this test binary, else `PATH`. Under a release gate an installed
    /// `ragon` from `PATH` is not taken, and a missing build fails.
    fn real_ragon() -> Option<PathBuf> {
        let required = std::env::var("RAGON_REQUIRE_REAL").is_ok_and(|v| v == "1")
            || std::env::var("RAGON_RELEASE_GATE").is_ok_and(|v| v == "1");
        for var in ["RAGON_REAL_BIN", "RAGON_BIN"] {
            if let Ok(raw) = std::env::var(var) {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    let path = PathBuf::from(trimmed);
                    assert!(is_executable(&path), "{var}={} is not an executable file", path.display());
                    return Some(path);
                }
            }
        }
        if let Some(target_dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().and_then(Path::parent).map(Path::to_path_buf)) {
            for name in ["ragon", "codex"] {
                let candidate = target_dir.join(name);
                if is_executable(&candidate) {
                    return Some(candidate);
                }
            }
        }
        assert!(!required, "RAGON_REQUIRE_REAL/RAGON_RELEASE_GATE is set, but no built ragon binary was found");
        if let Ok(path_var) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let candidate = dir.join("ragon");
                if is_executable(&candidate) {
                    return Some(candidate);
                }
            }
        }
        None
    }

    struct MockModel {
        url: String,
        requests: Arc<Mutex<Vec<Value>>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for MockModel {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    fn sse(events: &[Value]) -> String {
        events
            .iter()
            .map(|event| {
                let kind = event["type"].as_str().unwrap_or("message");
                format!("event: {kind}\ndata: {event}\n\n")
            })
            .collect()
    }

    fn model_sse_for(request: &Value, seq: u64) -> String {
        let items = request.get("input").and_then(Value::as_array);
        let last_user = items.and_then(|list| list.iter().rposition(|item| item.get("role").and_then(Value::as_str) == Some("user")));
        let last_output = items.and_then(|list| {
            list.iter()
                .rposition(|item| item.get("type").and_then(Value::as_str).is_some_and(|kind| kind.ends_with("call_output")))
        });
        let resp_id = format!("resp-{seq}");
        let usage = json!({
            "input_tokens": 1,
            "input_tokens_details": null,
            "output_tokens": 1,
            "output_tokens_details": null,
            "total_tokens": 2
        });
        let item = if last_output.is_some_and(|out_i| last_user.is_none_or(|user_i| out_i > user_i)) {
            json!({
                "type": "message",
                "role": "assistant",
                "id": format!("msg-{seq}"),
                "content": [{ "type": "output_text", "text": "approval round-trip complete" }]
            })
        } else if last_user.is_some_and(|user_i| items.unwrap()[user_i].to_string().contains("needs-approval")) {
            let tools: Vec<&str> = request
                .get("tools")
                .and_then(Value::as_array)
                .map(|list| list.iter().filter_map(|tool| tool.get("name").and_then(Value::as_str)).collect())
                .unwrap_or_default();
            let (name, args) = if tools.contains(&"exec_command") {
                (
                    "exec_command",
                    json!({
                        "cmd": APPROVED_COMMAND,
                        "sandbox_permissions": "require_escalated",
                        "justification": "Phone approval round trip"
                    }),
                )
            } else {
                (
                    "shell_command",
                    json!({
                        "command": APPROVED_COMMAND,
                        "sandbox_permissions": "require_escalated",
                        "justification": "Phone approval round trip"
                    }),
                )
            };
            json!({
                "type": "function_call",
                "id": format!("fc-{seq}"),
                "call_id": format!("call-{seq}"),
                "name": name,
                "arguments": args.to_string()
            })
        } else {
            json!({
                "type": "message",
                "role": "assistant",
                "id": format!("msg-{seq}"),
                "content": [{ "type": "output_text", "text": "ready" }]
            })
        };
        sse(&[
            json!({ "type": "response.created", "response": { "id": resp_id } }),
            json!({ "type": "response.output_item.done", "item": item }),
            json!({ "type": "response.completed", "response": { "id": resp_id, "usage": usage } }),
        ])
    }

    async fn start_mock_model() -> MockModel {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
        let recorded = requests.clone();
        let counter = Arc::new(AtomicU64::new(0));
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let recorded = recorded.clone();
                let counter = counter.clone();
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 8192];
                    let header_end = loop {
                        let Ok(n) = stream.read(&mut buf).await else { return };
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&buf[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos;
                        }
                    };
                    let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
                    let first_line = head.lines().next().unwrap_or_default();
                    let mut parts = first_line.split_whitespace();
                    let method = parts.next().unwrap_or_default();
                    let raw_path = parts.next().unwrap_or_default().split('?').next().unwrap_or_default().trim_end_matches('/');
                    let content_len = head
                        .lines()
                        .find_map(|line| {
                            let (name, val) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length").then(|| val.trim().parse::<usize>().ok()).flatten()
                        })
                        .unwrap_or(0);
                    let body_start = header_end + 4;
                    while raw.len() < body_start + content_len {
                        let Ok(n) = stream.read(&mut buf).await else { break };
                        if n == 0 {
                            break;
                        }
                        raw.extend_from_slice(&buf[..n]);
                    }
                    let body_slice = &raw[body_start..raw.len().min(body_start + content_len)];
                    let (status, content_type, body) = match (method, raw_path) {
                        ("GET", "/v1/models") => (
                            "200 OK",
                            "application/json",
                            json!({
                                "object": "list",
                                "data": [{ "id": "mock-model", "object": "model", "owned_by": "ragon", "max_model_len": 32768 }]
                            })
                            .to_string(),
                        ),
                        ("POST", "/v1/responses") => {
                            let parsed: Value = serde_json::from_slice(body_slice).unwrap_or_else(|_| json!({}));
                            recorded.lock().unwrap_or_else(|p| p.into_inner()).push(parsed.clone());
                            let seq = counter.fetch_add(1, Ordering::SeqCst) + 1;
                            ("200 OK", "text/event-stream", model_sse_for(&parsed, seq))
                        }
                        _ => ("404 Not Found", "application/json", "{}".to_string()),
                    };
                    let reply = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(reply.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        MockModel { url: format!("http://127.0.0.1:{port}"), requests, task }
    }

    struct ChildGuard(std::process::Child);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    async fn follow_thread(base: &str, cookie: &str, thread: &str, after: u64) -> Value {
        reqwest::Client::new()
            .get(format!("{base}/api/sync/live/{thread}?after={after}&wait=1"))
            .header("Cookie", cookie)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn next_matching(
        stream: &mut ragon_web_server::app_server::Upstream,
        seen: &mut Vec<Value>,
        matches: impl Fn(&Value) -> bool,
    ) -> Value {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let frame = stream.next().await.expect("app-server stream open").expect("ws frame");
                let Message::Text(text) = frame else { continue };
                let value: Value = serde_json::from_str(&text).unwrap();
                seen.push(value.clone());
                if matches(&value) {
                    return value;
                }
            }
        })
        .await
        .expect("expected message from real ragon app-server")
    }

    #[tokio::test]
    async fn live_host_and_real_app_server_with_mock_model_stream_turns_and_answer_approvals() {
        let Some(ragon) = real_ragon() else {
            eprintln!("skipping real app-server sync live test: no built ragon binary");
            return;
        };
        let scratch = scratch("real-live");
        let mock = start_mock_model().await;
        let (server, base) = hub(&scratch.0).await;
        let hub_port: u16 = base.rsplit_once(':').unwrap().1.parse().unwrap();

        let state = &server.config.state_dir;
        let (laptop, secret) = auth::add_device_of(state, "laptop", auth::DeviceKind::Sync).unwrap();
        let (_phone_id, phone_token) = auth::add_device(state, "signal-phone").unwrap();
        let phone = format!("{}={phone_token}", auth::DEVICE_COOKIE);

        let laptop_user = scratch.0.join("laptop-user");
        let laptop_home = laptop_user.join(".ragon");
        let project_raw = scratch.0.join("project");
        std::fs::create_dir_all(&laptop_home).unwrap();
        std::fs::create_dir_all(&project_raw).unwrap();
        let project = std::fs::canonicalize(&project_raw).unwrap();
        let project_str = project.to_str().unwrap().to_string();

        let socket = laptop_home.join("app-server-control").join("app-server-control.sock");
        std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
        let listen = format!("unix://{}", socket.display());
        let mut cmd = std::process::Command::new(&ragon);
        cmd.args(server_args(&socket, &listen))
            .env("HOME", &laptop_user)
            .env("USERPROFILE", &laptop_user)
            .env("CODEX_HOME", &laptop_home)
            .env("DREAMFERENCE_VLLM_HOST", &mock.url)
            .env("RUST_LOG", "warn")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        for removed in [
            "DREAMFERENCE_RAGON_AIRGAPPED",
            "DREAMFERENCE_CONFIG_PATH",
            "DREAMFERENCE_RAGON_NODE",
            "RAGON_UPSTREAM_TESTS",
            "RAGON_APP_AUDIT",
        ] {
            cmd.env_remove(removed);
        }
        let mut child = ChildGuard(cmd.spawn().expect("spawn real ragon app-server"));

        let connector = AppServer::new(
            socket.clone(),
            Launch { ragon: PathBuf::new(), env: Vec::new(), log: PathBuf::new() },
        );
        let mut tui = tokio::time::timeout(Duration::from_secs(45), async {
            loop {
                if let Some(status) = child.0.try_wait().unwrap() {
                    let mut err = String::new();
                    if let Some(mut stderr) = child.0.stderr.take() {
                        use std::io::Read;
                        let _ = stderr.read_to_string(&mut err);
                    }
                    panic!("real ragon app-server exited early ({status}): {err}");
                }
                if let Ok(stream) = connector.connect_once().await {
                    return stream;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("real ragon app-server did not listen on control socket in time");

        let mut tui_seen = Vec::new();
        tui.send(Message::Text(
            json!({
                "id": 1,
                "method": "initialize",
                "params": { "clientInfo": { "name": "tui-test", "title": null, "version": "0.1.0" } }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        next_matching(&mut tui, &mut tui_seen, |v| v.get("id") == Some(&json!(1))).await;
        tui.send(Message::Text(json!({ "method": "initialized" }).to_string().into())).await.unwrap();

        // Open a real thread and materialize its rollout before Host::look attaches, so Host must
        // discover it through `thread/loaded/list`'s `data` array.
        tui.send(Message::Text(
            json!({
                "id": 2,
                "method": "thread/start",
                "params": {
                    "cwd": project_str,
                    "sandbox": "workspace-write",
                    "approvalPolicy": "on-request"
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        let started = next_matching(&mut tui, &mut tui_seen, |v| v.get("id") == Some(&json!(2))).await;
        let tid = started
            .pointer("/result/thread/id")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("thread/start returned no thread id: {started}"))
            .to_string();

        tui.send(Message::Text(
            json!({
                "id": 3,
                "method": "turn/start",
                "params": {
                    "threadId": tid,
                    "input": [{ "type": "text", "text": "hello", "text_elements": [] }]
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        next_matching(
            &mut tui,
            &mut tui_seen,
            |v| v["method"] == "turn/completed" && v.pointer("/params/threadId").and_then(Value::as_str) == Some(tid.as_str()),
        )
        .await;

        // Publish the real rollout file written by `ragon app-server` to the real `ragon web` hub.
        DeviceFile {
            device: laptop.clone(),
            name: "laptop".to_string(),
            secret: secret.clone(),
            port: hub_port,
            local: true,
        }
        .save(&laptop_home)
        .unwrap();
        let hub_client = Arc::new(HubClient::new(&base, &secret).unwrap());
        let mut sync_agent = Agent::load(&laptop_home, &ragon, Settings::default()).unwrap();
        let report = sync_agent.cycle(&hub_client).await;
        assert!(report.errors.is_empty(), "sync agent upload failed: {:?}", report.errors);

        let threads: Value = reqwest::Client::new()
            .get(format!("{base}/api/sync/threads"))
            .header("Cookie", &phone)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(
            threads["threads"].as_array().is_some_and(|list| list.iter().any(|t| t["thread"] == tid)),
            "published thread {tid} missing on hub: {threads}"
        );

        // Attach the live Host: requires `thread/loaded/list` to return `{"data": [tid, ...]}`.
        let (host, mut incoming) = Host::new(&laptop_home);
        host.look(std::slice::from_ref(&socket), &Settings::default()).await;
        assert!(host.attached());

        let pub_task = {
            let (host, hub_client) = (host.clone(), hub_client.clone());
            tokio::spawn(async move {
                loop {
                    let _ = host.publish(&hub_client, &mut incoming).await;
                }
            })
        };
        let poll_task = {
            let (host, hub_client) = (host.clone(), hub_client.clone());
            tokio::spawn(async move {
                loop {
                    if host.wait_for_commands(&hub_client, 1).await.is_err() {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            })
        };

        let mut laptop_status = Value::Null;
        for _ in 0..80 {
            let status: Value = reqwest::Client::new()
                .get(format!("{base}/api/sync/status"))
                .header("Cookie", &phone)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            if let Some(dev) = status["devices"].as_array().and_then(|d| d.iter().find(|d| d["id"] == laptop))
                && dev["online"] == true
            {
                laptop_status = dev.clone();
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(laptop_status["online"], true, "laptop host never came online: {laptop_status}");
        assert!(
            laptop_status["projects"].as_array().is_some_and(|p| p.iter().any(|c| c == &project_str)),
            "Host failed to populate projects from thread/loaded/list 'data': {laptop_status}"
        );

        // 1. A turn started on the laptop streams live to the phone and pauses on approval.
        tui.send(Message::Text(
            json!({
                "id": 4,
                "method": "turn/start",
                "params": {
                    "threadId": tid,
                    "input": [{ "type": "text", "text": "needs-approval from laptop", "text_elements": [] }]
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

        let mut seen = json!({});
        for _ in 0..100 {
            seen = follow_thread(&base, &phone, &tid, 0).await;
            if seen["pending"].as_array().is_some_and(|p| !p.is_empty()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(seen["running"], true, "phone never saw live turn from loaded thread: {seen}");
        assert_eq!(seen["pending"][0]["method"], "item/commandExecution/requestApproval", "{seen}");
        let req_1 = seen["pending"][0]["id"].clone();

        let (code, sent) = command(
            &base,
            &phone,
            json!({ "kind": "approve", "thread": tid, "request": req_1, "decision": "accept", "shown": true, "seen": { "method": "item/commandExecution/requestApproval", "params": seen["pending"][0]["params"], "item": null } }),
        )
        .await;
        assert_eq!(code, 200, "{sent}");
        assert_eq!(state_of(&base, &phone, sent["command"]["id"].as_u64().unwrap()).await["state"], "done");

        for _ in 0..100 {
            seen = follow_thread(&base, &phone, &tid, 0).await;
            if seen["running"] == false
                && seen["events"]
                    .as_array()
                    .is_some_and(|ev| ev.iter().any(|e| e.to_string().contains("approval round-trip complete")))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(seen["running"], false, "first turn did not finish after phone approval: {seen}");
        next_matching(
            &mut tui,
            &mut tui_seen,
            |v| v["method"] == "turn/completed" && v.pointer("/params/threadId").and_then(Value::as_str) == Some(tid.as_str()),
        )
        .await;

        // 2. A turn started from the paired phone shows on the laptop client, and its approval
        // answered on the phone reaches the real app-server and MockModel (b-sync-03).
        let cursor = seen["next"].as_u64().unwrap_or(0);
        tui_seen.clear();
        let (code, sent) = command(
            &base,
            &phone,
            json!({ "kind": "send", "thread": tid, "text": "needs-approval from phone" }),
        )
        .await;
        assert_eq!(code, 200, "{sent}");
        assert_eq!(state_of(&base, &phone, sent["command"]["id"].as_u64().unwrap()).await["state"], "done");

        next_matching(
            &mut tui,
            &mut tui_seen,
            |v| v["method"] == "turn/started" && v.pointer("/params/threadId").and_then(Value::as_str) == Some(tid.as_str()),
        )
        .await;

        let mut phone_live = json!({});
        for _ in 0..100 {
            phone_live = follow_thread(&base, &phone, &tid, cursor).await;
            if phone_live["pending"].as_array().is_some_and(|p| !p.is_empty()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(phone_live["pending"][0]["method"], "item/commandExecution/requestApproval", "{phone_live}");
        let req_2 = phone_live["pending"][0]["id"].clone();

        let (code, approved) = command(
            &base,
            &phone,
            json!({ "kind": "approve", "thread": tid, "request": req_2, "decision": "accept", "shown": true, "seen": { "method": "item/commandExecution/requestApproval", "params": phone_live["pending"][0]["params"], "item": null } }),
        )
        .await;
        assert_eq!(code, 200, "{approved}");
        assert_eq!(state_of(&base, &phone, approved["command"]["id"].as_u64().unwrap()).await["state"], "done");

        next_matching(
            &mut tui,
            &mut tui_seen,
            |v| v["method"] == "turn/completed" && v.pointer("/params/threadId").and_then(Value::as_str) == Some(tid.as_str()),
        )
        .await;
        assert!(
            tui_seen.iter().any(|v| v["method"] == "serverRequest/resolved"),
            "laptop client did not see approval resolved: {tui_seen:?}"
        );

        for _ in 0..100 {
            phone_live = follow_thread(&base, &phone, &tid, cursor).await;
            if phone_live["running"] == false
                && phone_live["events"]
                    .as_array()
                    .is_some_and(|ev| ev.iter().any(|e| e.to_string().contains("approval round-trip complete")))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(phone_live["running"], false, "phone-started turn did not finish: {phone_live}");

        let recorded = mock.requests.lock().unwrap_or_else(|p| p.into_inner()).clone();
        assert!(
            recorded.iter().any(|r| r.to_string().contains("needs-approval from phone")),
            "MockModel never saw the phone's prompt"
        );
        let approved = recorded.last().map(approved_calls).unwrap_or_default();
        assert_eq!(approved.len(), 2, "both approved commands must have run and answered the model: {approved:?}");

        pub_task.abort();
        poll_task.abort();
    }
}

#[tokio::test]
async fn a_stop_from_a_following_device_ends_the_command_of_the_stopped_turn_only() {
    let scratch = scratch("stop-command");
    let socket = scratch.0.join("s.sock");
    let (mut heard_rx, say) = fake_app_server(&socket).await;
    let (events, mut news) = mpsc::unbounded_channel();
    let connection = Connection::open(&socket, events).await.unwrap();
    connection.attach_loaded(&Settings::default()).await;
    let item = |turn: &str, id: &str| json!({ "method": "item/started", "params": { "threadId": T, "turnId": turn, "item": { "type": "commandExecution", "id": id, "command": "sleep 600" } } });
    say.send(item("turn-0", "cmd-old")).unwrap();
    say.send(json!({ "method": "turn/started", "params": { "threadId": T, "turn": { "id": "turn-1" } } })).unwrap();
    say.send(item("turn-1", "cmd-now")).unwrap();
    // The second command item has been read once both have come through.
    for _ in 0..2 {
        loop {
            let (_, message) = tokio::time::timeout(Duration::from_secs(10), news.recv()).await.expect("the news came").unwrap();
            if message["method"] == "item/started" {
                break;
            }
        }
    }
    heard_so_far(&mut heard_rx);
    let (policy, home) = (Policy::embedded(), scratch.0.join("home"));
    connection.carry_out(&policy, &home, &json!({ "kind": "stop", "thread": T })).await.unwrap();
    let ended: Vec<Value> = heard_so_far(&mut heard_rx)
        .into_iter()
        .filter(|m| m["method"] == "thread/backgroundTerminals/terminate")
        .map(|m| m["params"]["processId"].clone())
        .collect();
    assert_eq!(ended, [json!("7")]);
}

#[tokio::test]
async fn executed_send_ack_survives_disconnect_and_host_restart() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let scratch = scratch("ack-restart");
    let (server, base) = hub(&scratch.0).await;
    let state = &server.config.state_dir;
    let (device, secret) = auth::add_device_of(state, "laptop", auth::DeviceKind::Sync).unwrap();
    let owner = Caller { device, name: "laptop".into(), agent: true, scope: auth::Scope::Control };
    let file = format!("rollout-2015-10-26T10-00-00-{T}.jsonl");
    server.sync_store().unwrap().append(T, &owner, &Upload::first(&file), b"{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/work/project\"}}\n").unwrap();
    let (phone_id, phone_token) = auth::add_device(state, "signal-phone").unwrap();
    auth::set_scope(state, &phone_id, auth::Scope::Control).unwrap();
    let phone = format!("{}={phone_token}", auth::DEVICE_COOKIE);
    let hub_client = HubClient::new(&base, &secret).unwrap();
    hub_client.host(json!({"host":"fixture","kind":"agent","holding":[T]}), 0).await.unwrap();
    let (status, queued) = command(&base, &phone, json!({"kind":"send","thread":T,"text":"hello"})).await;
    assert_eq!(status, 200, "{queued}");
    let delivery = hub_client.host(json!({"host":"fixture","kind":"agent","holding":[T]}), 0).await.unwrap();
    let id = delivery["commands"][0]["id"].as_u64().unwrap();

    // A one-shot transport sends the hub's actual command and disconnects on the receipt POST.
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let unreliable = HubClient::new(&format!("http://{}", listener.local_addr().unwrap()), &secret).unwrap();
    let transport = tokio::spawn(async move {
        let (mut poll, _) = listener.accept().await.unwrap();
        let body = delivery.to_string();
        let mut request = [0; 4096];
        assert!(poll.read(&mut request).await.unwrap() > 0);
        let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        poll.write_all(response.as_bytes()).await.unwrap();
        drop(poll);
        let (mut receipt, _) = listener.accept().await.unwrap();
        assert!(receipt.read(&mut request).await.unwrap() > 0);
    });

    let home = scratch.0.join("laptop");
    let socket = scratch.0.join("first.sock");
    let (mut heard_rx, _say) = fake_app_server(&socket).await;
    let (host, _events) = Host::new(&home);
    host.look(&[socket], &Settings::default()).await;
    assert!(host.wait_for_commands(&unreliable, 0).await.is_err());
    transport.await.unwrap();
    heard(&mut heard_rx, |msg| msg["method"] == "turn/start").await;
    assert!(!heard_so_far(&mut heard_rx).iter().any(|msg| msg["method"] == "turn/start"));
    drop(host);

    let socket = scratch.0.join("restarted.sock");
    let (mut restarted_rx, _say) = fake_app_server(&socket).await;
    let (restarted, _events) = Host::new(&home);
    restarted.look(&[socket], &Settings::default()).await;
    restarted.wait_for_commands(&hub_client, 0).await.unwrap();
    let status: Value = reqwest::Client::new().get(format!("{base}/api/sync/commands/{id}"))
        .header("Cookie", &phone).send().await.unwrap().json().await.unwrap();
    assert_eq!(status["command"]["state"], "done", "{status}");
    assert!(!heard_so_far(&mut restarted_rx).iter().any(|msg| msg["method"] == "turn/start" || msg["method"] == "turn/steer"));
}
