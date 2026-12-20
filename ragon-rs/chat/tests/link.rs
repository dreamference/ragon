//! The whole path on this side of the messenger: the hub, the link signing in to a real `ragon web`
//! (the `ragon-web-server` crate, serving on loopback) and its bridge policy, down to a stand-in
//! app-server on a Unix socket. No real `ragon`, no model, no messenger.

use std::path::Component;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use futures::SinkExt;
use futures::StreamExt;
use ragon_chat::agent::AgentHandle;
use ragon_chat::agent::WebTarget;
use ragon_chat::hub::Hub;
use ragon_chat::hub::HubConfig;
use ragon_chat::hub::Inbound;
use ragon_chat::hub::Outbound;
use ragon_web_server::app_server::Launch;
use ragon_web_server::auth;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

struct Scratch {
    dir: PathBuf,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn scratch(tag: &str) -> Scratch {
    let dir = std::env::temp_dir().join(format!("lc-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Scratch { dir }
}

/// `ragon prompt show <name> --composed` prints a marker; anything else fails.
fn fake_ragon(dir: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let path = dir.join("ragon.cmd");
        std::fs::write(
            &path,
            "@echo off\r\nif \"%~1\"==\"prompt\" if \"%~2\"==\"show\" if \"%~4\"==\"--composed\" (\r\n  <nul set /p =\"COMPOSED:%~3\"\r\n  exit /b 0\r\n)\r\necho unexpected: %* 1>&2\r\nexit /b 7\r\n",
        )
        .unwrap();
        path
    }
    #[cfg(not(windows))]
    {
        let path = dir.join("ragon");
        std::fs::write(
            &path,
            "#!/bin/sh\nif [ \"$1\" = prompt ] && [ \"$2\" = show ] && [ \"$4\" = --composed ]; then printf 'COMPOSED:%s' \"$3\"; exit 0; fi\necho \"unexpected: $*\" >&2\nexit 7\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }
}

type Frames = mpsc::UnboundedReceiver<(Value, mpsc::UnboundedSender<Value>)>;

async fn fake_app_server(socket: &Path) -> Frames {
    let listener = ragon_web_server::app_server::TestListener::bind(socket).unwrap();
    let (frames, received) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok(stream) = listener.accept().await {
            let frames = frames.clone();
            tokio::spawn(async move {
                let websocket = tokio_tungstenite::accept_async(stream).await.unwrap();
                let (mut sink, mut stream) = websocket.split();
                let (reply, mut replies) = mpsc::unbounded_channel::<Value>();
                tokio::spawn(async move {
                    while let Some(value) = replies.recv().await {
                        // The test's way to end this connection, as a stopping server would.
                        if value == json!("close") {
                            let _ = sink.close().await;
                            break;
                        }
                        if sink.send(Message::Text(value.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                });
                while let Some(Ok(Message::Text(text))) = stream.next().await {
                    let _ = frames.send((serde_json::from_str::<Value>(text.as_str()).unwrap(), reply.clone()));
                }
            });
        }
    });
    received
}

async fn next_frame(frames: &mut Frames) -> (Value, mpsc::UnboundedSender<Value>) {
    tokio::time::timeout(Duration::from_secs(10), frames.recv()).await.expect("the app-server heard nothing").unwrap()
}

async fn next_out(rx: &mut mpsc::UnboundedReceiver<Outbound>) -> Outbound {
    loop {
        // Generous: with the signal, launcher and web suites running beside it on a busy machine,
        // one answer once took longer than ten seconds to arrive.
        let out = tokio::time::timeout(Duration::from_secs(30), rx.recv()).await.expect("no output").unwrap();
        if !matches!(out, Outbound::Draft { .. }) {
            return out;
        }
    }
}

/// Waits for the link's next `connected` to reach the hub, then gives the idle hub a moment to take it.
async fn connected_settled(connected: &mut mpsc::UnboundedReceiver<()>) {
    tokio::time::timeout(Duration::from_secs(10), connected.recv()).await.expect("the link never said it connected").unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_message_reaches_the_agent_through_ragon_web_an_approval_comes_back_and_a_restart_is_survived() {
    let scratch = scratch("e2e");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let codex_home = scratch.dir.join("home");
    let state_dir = auth::state_dir(&codex_home);
    let config = Config {
        launch: Launch { ragon: fake_ragon(&scratch.dir), env: Vec::new(), log: state_dir.join("app-server.log") },
        ..Config::for_test(&scratch.dir, codex_home.clone(), port)
    };
    let mut app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    // What `ragon web serve` writes, so clients find the port.
    std::fs::write(state_dir.join("server.json"), json!({ "port": port }).to_string()).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));

    let (agent, commands) = AgentHandle::channel();
    let (events_tx, events) = mpsc::unbounded_channel();
    // The link's events pass through here, so the test can tell when each `connected` is out.
    let (link_tx, mut from_link) = mpsc::unbounded_channel::<Value>();
    let (connected_tx, mut connected) = mpsc::unbounded_channel::<()>();
    tokio::spawn(async move {
        while let Some(event) = from_link.recv().await {
            let is_connected = event["method"] == ragon_chat::agent::CONNECTED;
            if events_tx.send(event).is_err() {
                break;
            }
            if is_connected {
                let _ = connected_tx.send(());
            }
        }
    });
    tokio::spawn(ragon_chat::agent::run_link(WebTarget { state: state_dir.clone(), ragon: None, key: None }, commands, link_tx));
    let mut hub = Hub::new(HubConfig::new(scratch.dir.join("chat")), agent, Box::new(|| false));
    let (out_tx, mut out) = mpsc::unbounded_channel();
    hub.add_adapter("telegram", out_tx);
    let (inbound, inbound_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events));

    // The link signs in and initializes.
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialize");
    assert_eq!(frame["params"]["clientInfo"]["name"], "ragon-chat");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialized");
    // The hub must have taken the link's first `connected` before the first message: taken after
    // it, it resumes the thread the message just started, and this stand-in never answers a resume.
    connected_settled(&mut connected).await;

    inbound.send(Inbound::Text { chat: "telegram:7".into(), text: "Clean the build folder".into() }).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "thread/start");
    // The policy, not the bridge, turned `prompt: ask` into the instructions and an Ask folder.
    assert_eq!(frame["params"]["baseInstructions"], "COMPOSED:chat");
    let cwd = frame["params"]["cwd"].as_str().unwrap();
    assert!(Path::new(cwd).components().any(|c| c == Component::Normal("ask".as_ref())), "{cwd}");
    reply.send(json!({ "id": frame["id"], "result": { "thread": { "id": "thr-1" } } })).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "thread/name/set");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "turn/start");
    assert_eq!(frame["params"]["input"][0]["text"], "Clean the build folder");
    reply.send(json!({ "id": frame["id"], "result": { "turn": { "id": "turn-1" } } })).unwrap();

    // The agent asks; the phone approves; the answer passes the policy's pending check.
    reply
        .send(json!({ "id": 900, "method": "item/commandExecution/requestApproval", "params": { "threadId": "thr-1", "turnId": "turn-1", "itemId": "i", "startedAtMs": 0, "command": "rm -rf build" } }))
        .unwrap();
    let approval = match next_out(&mut out).await {
        Outbound::Approval { id, text, .. } => {
            assert!(text.contains("rm -rf build"));
            id
        }
        other => panic!("expected an approval, got {other:?}"),
    };
    inbound.send(Inbound::Answer { chat: "telegram:7".into(), approval, choice: 0 }).unwrap();
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame, json!({ "id": 900, "result": { "decision": "accept" } }));
    assert!(matches!(next_out(&mut out).await, Outbound::ApprovalClosed { .. }));

    for delta in ["Done", "."] {
        reply.send(json!({ "method": "item/agentMessage/delta", "params": { "threadId": "thr-1", "turnId": "turn-1", "itemId": "m", "delta": delta } })).unwrap();
    }
    reply.send(json!({ "method": "turn/completed", "params": { "threadId": "thr-1", "turn": { "id": "turn-1", "status": "completed" } } })).unwrap();
    assert_eq!(next_out(&mut out).await, Outbound::TurnEnded { chat: "telegram:7".into() });
    assert_eq!(next_out(&mut out).await, Outbound::Message { chat: "telegram:7".into(), markdown: "Done.".into() });

    // `ragon web` restarts: its sessions were in memory, so the bridge must sign in again.
    let _ = stop.send(());
    serving.await.unwrap().unwrap();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let config = Config {
        launch: Launch { ragon: fake_ragon(&scratch.dir), env: Vec::new(), log: state_dir.join("app-server.log") },
        ..Config::for_test(&scratch.dir, codex_home.clone(), port)
    };
    let server = Server::new(config).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));
    // In-process, the old server's tab outlives its listener; a real restart ends the process.
    // Closing the agent's side ends the tab, and the bridge must find the new server.
    reply.send(json!("close")).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialize");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialized");
    // The same chat continues its thread: resubscribed first, on the new connection, once the hub
    // has taken this connection's `connected`.
    connected_settled(&mut connected).await;
    inbound.send(Inbound::Text { chat: "telegram:7".into(), text: "And the cache?".into() }).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "thread/resume");
    assert_eq!(frame["params"]["threadId"], "thr-1");
    reply.send(json!({ "id": frame["id"], "result": { "thread": { "id": "thr-1" } } })).unwrap();
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "turn/start");
    assert_eq!(frame["params"]["input"][0]["text"], "And the cache?");

    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}

/// `ragon web` refusing a binding key's upgrade with 403 (the key's account is not the one this
/// home belongs to): the link tells the hub once, fails the requests made meanwhile with a plain
/// error, and does not loop on the refusal.
#[tokio::test(flavor = "multi_thread")]
async fn a_403_on_a_bound_link_is_reported_once_and_not_retried_in_a_loop() {
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;
    let scratch = scratch("forbidden");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = scratch.dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("server.json"), json!({ "port": port }).to_string()).unwrap();
    let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = attempts.clone();
    let heard = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let heard_in = heard.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut buffer = [0u8; 2048];
            let n = stream.read(&mut buffer).await.unwrap_or(0);
            *heard_in.lock().unwrap() = String::from_utf8_lossy(&buffer[..n]).to_ascii_lowercase();
            let body = "This ragon web belongs to another account.";
            let reply = format!("HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            let _ = stream.write_all(reply.as_bytes()).await;
        }
    });
    let (agent, commands) = AgentHandle::channel();
    let (events_tx, mut events) = mpsc::unbounded_channel::<Value>();
    tokio::spawn(ragon_chat::agent::run_link(WebTarget { state, ragon: None, key: Some("key-other".into()) }, commands, events_tx));
    let event = tokio::time::timeout(Duration::from_secs(10), events.recv()).await.expect("no event").unwrap();
    assert_eq!(event["method"], ragon_chat::agent::FORBIDDEN_EVENT);
    assert_eq!(event["params"]["key"], "key-other");
    let error = agent.request("thread/start", json!({})).await.unwrap_err();
    assert!(error.contains(ragon_chat::agent::FORBIDDEN_ERROR), "{error}");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 1, "one attempt, no loop");
    assert!(events.try_recv().is_err(), "told once");
    let request = heard.lock().unwrap().clone();
    assert!(request.contains("authorization: bearer key-other"), "{request}");
}

/// A stand-in accounts service for `GET /ragon/v1/users/me`: a binding key of account 7 (`ann`),
/// a binding key of account 8, anything else unknown.
async fn accounts_stand_in() -> String {
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buffer = [0u8; 4096];
                let n = stream.read(&mut buffer).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buffer[..n]).into_owned();
                let (status, body) = if text.starts_with("GET /ragon/v1/users/me ") && text.contains("Bearer sk-ragon-bk-ann") {
                    ("200 OK", json!({ "username": "ann", "user_id": "7", "role": "user", "key_name": "bridge-0123456789abcdef", "binding_verified": true }))
                } else if text.starts_with("GET /ragon/v1/users/me ") && text.contains("Bearer sk-ragon-bk-bea") {
                    ("200 OK", json!({ "username": "bea", "user_id": "8", "role": "user", "key_name": "bridge-fedcba9876543210", "binding_verified": true }))
                } else {
                    ("401 Unauthorized", json!({ "error": "invalid_token" }))
                };
                let body = body.to_string();
                let reply = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = stream.write_all(reply.as_bytes()).await;
            });
        }
    });
    addr
}

/// Accounts on: a bound chat's `Bearer <binding_key>` is what opens `ragon web` for it. The link
/// signs in with the key and reaches the app-server; the bridge's HTTP routes answer that key and
/// refuse no key, another account's key and an unknown key. Dropping `/ws` or the Bearer check
/// from the server's guard breaks the first half; accepting any verified key breaks the second.
#[tokio::test(flavor = "multi_thread")]
async fn a_bound_chat_signs_in_to_ragon_web_with_its_binding_key_and_another_accounts_key_is_refused() {
    let scratch = scratch("bound");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let codex_home = scratch.dir.join("home");
    let state_dir = auth::state_dir(&codex_home);
    std::fs::create_dir_all(&state_dir).unwrap();
    // The account this `ragon web` serves: ann, user 7.
    std::fs::write(state_dir.join("served-account.json"), json!({ "user_id": "7", "username": "ann" }).to_string()).unwrap();
    let config = Config {
        launch: Launch { ragon: fake_ragon(&scratch.dir), env: Vec::new(), log: state_dir.join("app-server.log") },
        accounts_addr: accounts_stand_in().await,
        ..Config::for_test(&scratch.dir, codex_home.clone(), port)
    };
    let mut app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    std::fs::write(state_dir.join("server.json"), json!({ "port": port }).to_string()).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));

    // The wrong account's key never gets a socket: 401 on the upgrade, same on the HTTP routes.
    let http = reqwest::Client::new();
    let url = |path: &str| format!("http://127.0.0.1:{port}{path}");
    for path in ["/api/ask/files", "/api/night/status", "/api/automations"] {
        let none = http.get(url(path)).send().await.unwrap().status();
        assert_eq!(none.as_u16(), 401, "{path} without a key");
        let other = http.get(url(path)).bearer_auth("sk-ragon-bk-bea").send().await.unwrap().status();
        assert_eq!(other.as_u16(), 401, "{path} with another account's binding key");
        let unknown = http.get(url(path)).bearer_auth("sk-ragon-nobody").send().await.unwrap().status();
        assert_eq!(unknown.as_u16(), 401, "{path} with an unknown key");
        let own = http.get(url(path)).bearer_auth("sk-ragon-bk-ann").send().await.unwrap().status();
        assert_ne!(own.as_u16(), 401, "{path} with the bound account's key");
        assert_ne!(own.as_u16(), 403, "{path} with the bound account's key");
    }

    // The bound account's key signs the link in over `/ws`: the app-server hears `initialize`.
    let (agent, commands) = AgentHandle::channel();
    let (events_tx, events) = mpsc::unbounded_channel();
    tokio::spawn(ragon_chat::agent::run_link(
        WebTarget { state: state_dir.clone(), ragon: None, key: Some("sk-ragon-bk-ann".into()) },
        commands,
        events_tx,
    ));
    let mut hub = Hub::new(HubConfig::new(scratch.dir.join("chat")), agent, Box::new(|| false));
    let (out_tx, _out) = mpsc::unbounded_channel();
    hub.add_adapter("telegram", out_tx);
    let (_inbound, inbound_rx) = mpsc::unbounded_channel::<Inbound>();
    tokio::spawn(hub.run(inbound_rx, events));
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialize");
    assert_eq!(frame["params"]["clientInfo"]["name"], "ragon-chat");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialized");

    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}
