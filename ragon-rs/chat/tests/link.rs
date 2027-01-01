//! The whole path on this side of the messenger: the hub, the link signing in to a real `ragon web`
//! (the `ragon-web-server` crate, serving on loopback) and its bridge policy, down to a stand-in
//! app-server on a Unix socket. No real `ragon`, no model, no messenger.

#[path = "../../telemetry-store/tests/support/writer.rs"]
mod telemetry_store;

use std::collections::HashMap;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::Query;
use futures::SinkExt;
use futures::StreamExt;
use ragon_chat::agent::AgentHandle;
use ragon_chat::agent::WebTarget;
use ragon_chat::attachments::{self, Uploaded};
use ragon_chat::hub::Hub;
use ragon_chat::hub::HubConfig;
use ragon_chat::hub::Inbound;
use ragon_chat::hub::Outbound;
use ragon_web_server::app_server::Launch;
use ragon_web_server::{ask, ask_client};
use ragon_web_server::auth;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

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

/// `ragon prompt show <name> --composed` prints a marker, `ragon night add` queues; anything else fails.
fn fake_ragon(dir: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let path = dir.join("ragon.cmd");
        std::fs::write(
            &path,
            "@echo off\r\nif \"%~1\"==\"prompt\" if \"%~2\"==\"show\" if \"%~4\"==\"--composed\" (\r\n  <nul set /p =\"COMPOSED:%~3\"\r\n  exit /b 0\r\n)\r\nif \"%~1\"==\"night\" if \"%~2\"==\"add\" (\r\n  echo Queued 20151021-1300-abc on branch night/20151021-1300-abc.\r\n  echo task %~3\r\n  exit /b 0\r\n)\r\necho unexpected: %* 1>&2\r\nexit /b 7\r\n",
        )
        .unwrap();
        path
    }
    #[cfg(not(windows))]
    {
        let path = dir.join("ragon");
        std::fs::write(
            &path,
            "#!/bin/sh\nif [ \"$1\" = prompt ] && [ \"$2\" = show ] && [ \"$4\" = --composed ]; then printf 'COMPOSED:%s' \"$3\"; exit 0; fi\nif [ \"$1 $2\" = \"night add\" ]; then echo \"Queued 20151021-1300-abc on branch night/20151021-1300-abc.\"; echo \"task $3\"; exit 0; fi\necho \"unexpected: $*\" >&2\nexit 7\n",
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

// Both attachment tests use the production HTTP client and router on a disposable node.
async fn attachment_node(dir: &Path, speech_addr: Option<String>) -> (Arc<Server>, u16, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut config = Config::for_test(dir, dir.join("home"), port);
    if let Some(addr) = speech_addr {
        config.speech_addr = addr;
    }
    let node = Server::new(config).unwrap();
    let router = server::router(node.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let cookie = ask_client::sign_in(&node.config.state_dir, port).await.unwrap();
    (node, port, cookie)
}

#[tokio::test]
async fn node_attachment_reads_an_uploaded_png_with_tesseract() {
    let langs = match tokio::process::Command::new("tesseract").arg("--list-langs").output().await {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        langs => {
            let langs = langs.expect("could not run Tesseract");
            assert!(langs.status.success(), "Tesseract could not list its languages");
            String::from_utf8_lossy(&langs.stdout).into_owned()
        }
    };
    if !langs.lines().any(|line| line.trim() == "eng") {
        // A release-gate run (`RAGON_RELEASE_GATE=1`) must have it: fail, never report ok unrun.
        let gate = std::env::var("RAGON_RELEASE_GATE").is_ok_and(|v| v == "1");
        assert!(!gate, "RAGON_RELEASE_GATE=1 but Tesseract or its English data is missing: this test would run nothing");
        eprintln!("skipped: Tesseract with English language data is not installed");
        return;
    }

    let scratch = scratch("node-ocr");
    let (node, port, cookie) = attachment_node(&scratch.dir, None).await;
    let root = node.ask_root();
    let folder = ask::new_folder(&root).unwrap();
    ask::link_thread(&root, "ocr-thread", &folder).unwrap();
    let png = include_bytes!("fixtures/node-ocr.png");
    let saved = ask_client::upload(port, &cookie, "ocr-thread", "screenshot.png", true, png).await.unwrap();

    let saved_path = folder.join("screenshot.png");
    assert_eq!(Path::new(&saved.path), saved_path);
    assert_eq!(std::fs::read(saved_path).unwrap().as_slice(), png);
    assert_eq!(saved.text.as_deref(), Some("ORANGE KITE"));
    let input = attachments::compose("", &[Uploaded {
        name: "screenshot.png".to_string(),
        image: true,
        saved: Ok(saved),
    }]).unwrap();
    assert_eq!(input, json!([{ "type": "text", "text": "[Screenshot text: ORANGE KITE]", "text_elements": [] }]));
}

#[tokio::test]
async fn node_attachment_uploads_a_wav_to_the_speech_service() {
    use axum::body::Bytes;
    use axum::http::{HeaderMap, StatusCode, header};

    const WAV: &[u8] = include_bytes!("fixtures/node-speech.wav");
    let speech = axum::Router::new().route("/v1/audio/transcriptions", axum::routing::post(
        |headers: HeaderMap, body: Bytes| async move {
            let Some(boundary) = headers
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("multipart/form-data; boundary="))
            else {
                return (StatusCode::BAD_REQUEST, "expected multipart audio");
            };
            let mut file_part = format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"speech.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
            ).into_bytes();
            file_part.extend_from_slice(WAV);
            file_part.extend_from_slice(format!("\r\n--{boundary}").as_bytes());
            if !body.windows(file_part.len()).any(|part| part == file_part) {
                return (StatusCode::BAD_REQUEST, "expected the uploaded WAV bytes");
            }
            (StatusCode::OK, r#"{"text":" Orange kite overhead "}"#)
        },
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let speech_addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(listener, speech).await.unwrap() });

    let scratch = scratch("node-speech");
    let (_node, port, cookie) = attachment_node(&scratch.dir, Some(speech_addr)).await;
    let text = ask_client::transcribe(port, &cookie, "audio/wav", WAV).await.unwrap();
    assert_eq!(attachments::heard_notice(&text), "Heard: Orange kite overhead");
}

struct RunningWeb {
    port: u16,
    stop: tokio::sync::oneshot::Sender<()>,
    serving: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl RunningWeb {
    async fn start(dir: &Path, codex_home: &Path) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        Self::serve_with(dir, codex_home, listener)
    }

    async fn restart(self, dir: &Path, codex_home: &Path) -> Self {
        let preferred_port = self.port;
        self.stop().await;
        Self::restart_after_stop(dir, codex_home, preferred_port).await
    }

    async fn restart_after_stop(dir: &Path, codex_home: &Path, preferred_port: u16) -> Self {
        let listener = match tokio::net::TcpListener::bind(("127.0.0.1", preferred_port)).await {
            Ok(listener) => listener,
            Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {
                tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap()
            }
            Err(err) => panic!("failed to bind restarted ragon web listener: {err}"),
        };
        Self::serve_with(dir, codex_home, listener)
    }

    fn serve_with(dir: &Path, codex_home: &Path, listener: tokio::net::TcpListener) -> Self {
        let port = listener.local_addr().unwrap().port();
        let state_dir = auth::state_dir(codex_home);
        let config = Config {
            launch: Launch { ragon: fake_ragon(dir), env: Vec::new(), log: state_dir.join("app-server.log") },
            ..Config::for_test(dir, codex_home.to_path_buf(), port)
        };
        let server = Server::new(config).unwrap();
        // What `ragon web serve` writes on every start, so clients find the port.
        auth::write_private(&state_dir.join("server.json"), &json!({ "port": port }).to_string()).unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let serving = tokio::spawn(server::serve(server, vec![listener], async move {
            let _ = stopped.await;
        }));
        Self { port, stop, serving }
    }

    async fn stop(self) {
        let _ = self.stop.send(());
        self.serving.await.unwrap().unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_message_reaches_the_agent_through_ragon_web_an_approval_comes_back_and_a_restart_is_survived() {
    let scratch = scratch("e2e");
    let codex_home = scratch.dir.join("home");
    let state_dir = auth::state_dir(&codex_home);
    let socket = Config::for_test(&scratch.dir, codex_home.clone(), 0).socket;
    let mut app_server = fake_app_server(&socket).await;
    let web = RunningWeb::start(&scratch.dir, &codex_home).await;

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
    // The app-server refuses a thread with window tools to a client that does not declare this.
    assert_eq!(frame["params"]["capabilities"]["experimentalApi"], true);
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
    let web = web.restart(&scratch.dir, &codex_home).await;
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

    web.stop().await;
}

/// #6370: an approval clicked while the link to `ragon web` is down is not delivered, so its card
/// does not say it was approved.
#[tokio::test(flavor = "multi_thread")]
async fn a_disconnected_approval_reply_cannot_close_as_approved() {
    let outcome = card_answered_after_ragon_web_went("lost-approval", false).await;
    assert!(outcome.starts_with("Not sent"), "the reply could not be delivered, but the card says {outcome:?}");
}

/// #6370: a card asked over a connection that is gone cannot be answered over the next one, so it
/// does not say it was approved after the link is back.
#[tokio::test(flavor = "multi_thread")]
async fn an_approval_from_before_a_reconnect_cannot_close_as_approved() {
    let outcome = card_answered_after_ragon_web_went("stale-approval", true).await;
    assert!(outcome.starts_with("Not sent"), "the new connection never asked this, but the card says {outcome:?}");
}

async fn card_answered_after_ragon_web_went(tag: &str, restarted: bool) -> String {
    let scratch = scratch(tag);
    let codex_home = scratch.dir.join("home");
    let state_dir = auth::state_dir(&codex_home);
    let socket = Config::for_test(&scratch.dir, codex_home.clone(), 0).socket;
    let mut app_server = fake_app_server(&socket).await;
    let web = RunningWeb::start(&scratch.dir, &codex_home).await;

    let (agent, commands) = AgentHandle::channel();
    let (events_tx, events) = mpsc::unbounded_channel();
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

    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialize");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialized");
    connected_settled(&mut connected).await;
    inbound.send(Inbound::Text { chat: "telegram:7".into(), text: "Clean the build folder".into() }).unwrap();
    let mut tab = None;
    for method in ["thread/start", "thread/name/set", "turn/start"] {
        let (frame, reply) = next_frame(&mut app_server).await;
        assert_eq!(frame["method"], method);
        let result = match method {
            "thread/start" => json!({ "thread": { "id": "thr-1" } }),
            "turn/start" => json!({ "turn": { "id": "turn-1" } }),
            _ => json!({}),
        };
        reply.send(json!({ "id": frame["id"], "result": result })).unwrap();
        if method == "turn/start" {
            reply
                .send(json!({ "id": 900, "method": "item/commandExecution/requestApproval", "params": { "threadId": "thr-1", "turnId": "turn-1", "itemId": "i", "startedAtMs": 0, "command": "rm -rf build" } }))
                .unwrap();
            tab = Some(reply);
        }
    }
    let approval = loop {
        if let Outbound::Approval { id, .. } = next_out(&mut out).await {
            break id;
        }
    };

    // `ragon web` goes away and the agent's side of its tab closes: the link is in backoff.
    let port = web.port;
    web.stop().await;
    tab.unwrap().send(json!("close")).unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let mut web_again = None;
    if restarted {
        web_again = Some(RunningWeb::restart_after_stop(&scratch.dir, &codex_home, port).await);
        let (frame, reply) = next_frame(&mut app_server).await;
        assert_eq!(frame["method"], "initialize");
        reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
        let (frame, _) = next_frame(&mut app_server).await;
        assert_eq!(frame["method"], "initialized");
        connected_settled(&mut connected).await;
        let (frame, reply) = next_frame(&mut app_server).await;
        assert_eq!(frame["method"], "thread/resume");
        reply.send(json!({ "id": frame["id"], "result": { "thread": { "id": "thr-1" } } })).unwrap();
        // Whatever else the hub asks on taking the thread up again is answered, so it is not held.
        tokio::spawn(async move {
            while let Some((frame, reply)) = app_server.recv().await {
                eprintln!("after the reconnect: {}", frame["method"]);
                let _ = reply.send(json!({ "id": frame["id"], "result": {} }));
            }
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
    }

    inbound.send(Inbound::Answer { chat: "telegram:7".into(), approval, choice: 0 }).unwrap();
    let outcome = loop {
        if let Outbound::ApprovalClosed { outcome, .. } = next_out(&mut out).await {
            break outcome;
        }
    };
    if let Some(web) = web_again {
        web.stop().await;
    }
    outcome
}

/// Tracker #1564: if another listener takes `ragon web`'s ephemeral port between stopping and
/// restarting, the restart takes a free port, updates `server.json`, and the link signs in to the
/// moved server and resumes the active thread.
#[tokio::test(flavor = "multi_thread")]
async fn a_chat_link_restart_takes_a_free_port_when_the_previous_port_is_in_use() {
    let scratch = scratch("e2e-port-taken");
    let codex_home = scratch.dir.join("home");
    let state_dir = auth::state_dir(&codex_home);
    let socket = Config::for_test(&scratch.dir, codex_home.clone(), 0).socket;
    let mut app_server = fake_app_server(&socket).await;
    let web = RunningWeb::start(&scratch.dir, &codex_home).await;
    let old_port = web.port;

    let (agent, commands) = AgentHandle::channel();
    let (events_tx, events) = mpsc::unbounded_channel();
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

    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialize");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialized");
    connected_settled(&mut connected).await;

    inbound.send(Inbound::Text { chat: "telegram:7".into(), text: "Clean the build folder".into() }).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "thread/start");
    reply.send(json!({ "id": frame["id"], "result": { "thread": { "id": "thr-1" } } })).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "thread/name/set");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "turn/start");
    reply.send(json!({ "id": frame["id"], "result": { "turn": { "id": "turn-1" } } })).unwrap();
    reply
        .send(json!({ "method": "item/agentMessage/delta", "params": { "threadId": "thr-1", "turnId": "turn-1", "itemId": "m", "delta": "Done." } }))
        .unwrap();
    reply.send(json!({ "method": "turn/completed", "params": { "threadId": "thr-1", "turn": { "id": "turn-1", "status": "completed" } } })).unwrap();
    assert_eq!(next_out(&mut out).await, Outbound::TurnEnded { chat: "telegram:7".into() });
    assert_eq!(next_out(&mut out).await, Outbound::Message { chat: "telegram:7".into(), markdown: "Done.".into() });

    // Another listener takes the previous port between `ragon web` stopping and starting again.
    web.stop().await;
    let squatter = match tokio::net::TcpListener::bind(("127.0.0.1", old_port)).await {
        Ok(listener) => Some(listener),
        Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => None,
        Err(err) => panic!("could not occupy previous port {old_port}: {err}"),
    };
    let (release_squatter, squatter_done) = tokio::sync::oneshot::channel::<()>();
    let squatting = tokio::spawn(async move {
        if let Some(squatter) = squatter {
            tokio::pin!(squatter_done);
            loop {
                tokio::select! {
                    _ = &mut squatter_done => break,
                    accepted = squatter.accept() => {
                        if let Ok((stream, _)) = accepted {
                            drop(stream);
                        }
                    }
                }
            }
        }
    });

    let web = RunningWeb::restart_after_stop(&scratch.dir, &codex_home, old_port).await;
    assert_ne!(web.port, old_port);
    assert_eq!(ragon_web_server::cli::running_port(&state_dir), web.port);

    reply.send(json!("close")).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialize");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialized");
    connected_settled(&mut connected).await;

    inbound.send(Inbound::Text { chat: "telegram:7".into(), text: "And the cache?".into() }).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "thread/resume");
    assert_eq!(frame["params"]["threadId"], "thr-1");
    reply.send(json!({ "id": frame["id"], "result": { "thread": { "id": "thr-1" } } })).unwrap();
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "turn/start");
    assert_eq!(frame["params"]["input"][0]["text"], "And the cache?");

    let _ = release_squatter.send(());
    squatting.await.unwrap();
    web.stop().await;
}

/// A group's task through the real `ragon web`: its policy starts the work in the checkout it made
/// for the group, passes the named member's approval, and starts nothing in any other folder.
#[tokio::test(flavor = "multi_thread")]
async fn a_groups_task_starts_only_in_the_checkout_ragon_web_made_for_it() {
    use ragon_chat::groups::{Change, Folder, Groups};
    use ragon_web_server::chat_repos::{CheckoutRecord, root_dir, save_index};
    let scratch = scratch("group");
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
    std::fs::write(state_dir.join("server.json"), json!({ "port": port }).to_string()).unwrap();
    let serving = tokio::spawn(server::serve(server, vec![listener], std::future::pending()));

    let group = "matrix:!room:node";
    let checkout = root_dir(&codex_home).join("team/site/matrix-c1");
    let other = scratch.dir.join("other");
    std::fs::create_dir_all(&checkout).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let record = CheckoutRecord {
        thread: "c1".into(),
        repo: "team/site".into(),
        bridge: "matrix".into(),
        chat: "!room:node".into(),
        device: "owner".into(),
        dir: checkout.display().to_string(),
        branch: Some("phone/c1".into()),
        base: "main".into(),
        app_threads: Vec::new(),
        read_only: false,
        created: 1,
        last_used: 1,
    };
    save_index(&codex_home, &[record]).unwrap();
    let chat_dir = scratch.dir.join("chat");
    let set = |path: &Path| {
        let folder = Folder { repo: "team/site".into(), path: path.display().to_string() };
        assert!(Groups::apply(&chat_dir, &Change::SetFolder { chat: group, folder: &folder }).unwrap());
    };
    assert!(Groups::apply(&chat_dir, &Change::Allow { chat: group, name: "Team" }).unwrap());
    assert!(Groups::apply(&chat_dir, &Change::AddMember { chat: group, user: "43" }).unwrap());
    set(&checkout);

    let (agent, commands) = AgentHandle::channel();
    let (link_tx, mut from_link) = mpsc::unbounded_channel::<Value>();
    let (events_tx, events) = mpsc::unbounded_channel();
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
    tokio::spawn(ragon_chat::agent::run_link(WebTarget { state: state_dir, ragon: None, key: None }, commands, link_tx));
    let mut config = HubConfig::new(chat_dir.clone());
    config.messenger_groups = true;
    let mut hub = Hub::new(config, agent, Box::new(|| false));
    let (out_tx, mut out) = mpsc::unbounded_channel();
    hub.add_adapter("matrix", out_tx);
    let (inbound, inbound_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events));
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialize");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    assert_eq!(next_frame(&mut app_server).await.0["method"], "initialized");
    connected_settled(&mut connected).await;

    let say = |text: &str| inbound.send(Inbound::Group { chat: group.into(), sender: "43".into(), tagged: true, text: text.into() }).unwrap();
    say("Fix the typo");
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "thread/start");
    assert_eq!(frame["params"]["baseInstructions"], "COMPOSED:chat-work");
    assert_eq!(frame["params"]["cwd"], json!(checkout));
    assert_eq!(frame["params"]["approvalPolicy"], "on-request");
    assert_eq!(frame["params"]["sandbox"], "workspace-write");
    reply.send(json!({ "id": frame["id"], "result": { "thread": { "id": "thr-1" } } })).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "thread/name/set");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "turn/start");
    reply.send(json!({ "id": frame["id"], "result": { "turn": { "id": "turn-1" } } })).unwrap();
    let params = json!({ "threadId": "thr-1", "turnId": "turn-1", "itemId": "i", "startedAtMs": 0, "command": "make", "cwd": checkout });
    reply.send(json!({ "id": 900, "method": "item/commandExecution/requestApproval", "params": params })).unwrap();
    let approval = match next_out(&mut out).await {
        Outbound::Approval { chat, id, .. } if chat == group => id,
        other => panic!("expected an approval, got {other:?}"),
    };
    for sender in ["99", "43"] {
        inbound.send(Inbound::GroupAnswer { chat: group.into(), sender: sender.into(), approval: approval.clone(), choice: 0 }).unwrap();
    }
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame, json!({ "id": 900, "result": { "decision": "accept" } }));
    assert!(matches!(next_out(&mut out).await, Outbound::Notice { text, .. } if text == ragon_chat::hub::WHO_MAY_APPROVE));
    assert!(matches!(next_out(&mut out).await, Outbound::ApprovalClosed { .. }));
    reply.send(json!({ "method": "turn/completed", "params": { "threadId": "thr-1", "turn": { "id": "turn-1", "status": "completed" } } })).unwrap();
    assert!(matches!(next_out(&mut out).await, Outbound::TurnEnded { .. }));

    // A folder `ragon web` did not make: its policy refuses, and nothing reaches the agent.
    set(&other);
    say("And here");
    match next_out(&mut out).await {
        Outbound::Notice { text, .. } => assert!(text.contains("group folder set"), "{text}"),
        other => panic!("expected the refusal, got {other:?}"),
    }
    assert!(app_server.try_recv().is_err());
    serving.abort();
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

const OWNER_KEY: &str = "sk-ragon-bk-owner";
const OTHER_KEY: &str = "sk-ragon-bk-other";
/// A key of the served account whose first Accounts lookup fails (503) and later ones succeed.
const FLAKY_KEY: &str = "sk-ragon-bk-flaky";
/// A key nobody has asked about before the lookup counts: unknown to Accounts.
const UNSEEN_KEY: &str = "sk-ragon-bk-unseen";
/// Lookups the stand-in has answered, by the key asked about.
type Lookups = std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, usize>>>;

/// A stand-in accounts service for `GET /ragon/v1/users/me`: a binding key of the account this home
/// serves (user 7), a binding key of another account (user 8), anything else unknown (401).
/// Returns its address and the count of lookups per key.
async fn accounts_stand_in() -> (String, Lookups) {
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let lookups = Lookups::default();
    let counted = lookups.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let counted = counted.clone();
            tokio::spawn(async move {
                let mut buffer = [0u8; 4096];
                let n = stream.read(&mut buffer).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&buffer[..n]).into_owned();
                let key = text.split("Bearer ").nth(1).and_then(|rest| rest.split_whitespace().next()).unwrap_or("").to_string();
                let seen = {
                    let mut hits = counted.lock().unwrap();
                    let seen = hits.entry(key).or_insert(0);
                    *seen += 1;
                    *seen
                };
                let (status, body) = if text.starts_with("GET /ragon/v1/users/me ") && text.contains(&format!("Bearer {FLAKY_KEY}")) && seen == 1 {
                    ("503 Service Unavailable", json!({ "error": "unavailable" }))
                } else if text.starts_with("GET /ragon/v1/users/me ") && (text.contains(&format!("Bearer {OWNER_KEY}")) || text.contains(&format!("Bearer {FLAKY_KEY}"))) {
                    ("200 OK", json!({ "username": "owner-user", "user_id": "7", "role": "user", "key_name": "bridge-0123456789abcdef", "binding_verified": true }))
                } else if text.starts_with("GET /ragon/v1/users/me ") && text.contains(&format!("Bearer {OTHER_KEY}")) {
                    ("200 OK", json!({ "username": "other-user", "user_id": "8", "role": "user", "key_name": "bridge-fedcba9876543210", "binding_verified": true }))
                } else {
                    ("401 Unauthorized", json!({ "error": "invalid_token" }))
                };
                let body = body.to_string();
                let reply = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = stream.write_all(reply.as_bytes()).await;
            });
        }
    });
    (addr, lookups)
}

/// Accounts on, as `ragon chat` runs on an accounts node: a chat bound to the account this `ragon web`
/// serves reaches it through `Hub::with_user_links` with `Authorization: Bearer <binding_key>`. An inbound
/// message starts that account's turn and the reply comes back to the chat, and every bridge operation
/// (upload, the files an agent made and one of them, Night Shift queueing, automations) succeeds with its
/// real result. Dropping `/ws` from the guard's Bearer check, or any of the bridge paths, breaks it.
///
/// The bridge's air-gap-dependent calls need the level off in the server's environment; the test runs
/// in a child process of itself that starts with it, so nothing writes the environment of a running
/// multithreaded runtime.
#[test]
fn a_bound_chat_message_becomes_the_accounts_turn_and_its_bridge_operations_succeed() {
    const CHILD: &str = "RAGON_LINK_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(a_bound_chat_body());
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["a_bound_chat_message_becomes_the_accounts_turn_and_its_bridge_operations_succeed", "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD, "1")
        .env(ragon_airgapped::ENV_VAR, "off")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
}

async fn a_bound_chat_body() {
    let scratch = scratch("bound");
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let codex_home = scratch.dir.join("home");
    let state_dir = auth::state_dir(&codex_home);
    std::fs::create_dir_all(&state_dir).unwrap();
    // The account this `ragon web` serves: user 7.
    std::fs::write(state_dir.join("served-account.json"), json!({ "user_id": "7", "username": "owner-user" }).to_string()).unwrap();
    // One checkout Night Shift may queue in from a phone.
    let repo = scratch.dir.join("app");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let night = codex_home.join("night");
    std::fs::create_dir_all(night.join("tasks")).unwrap();
    std::fs::write(night.join("tasks/old.json"), json!({ "id": "old", "repo": repo.canonicalize().unwrap(), "status": "queued", "task": "Earlier task" }).to_string()).unwrap();
    let (accounts, _) = accounts_stand_in().await;
    let config = Config {
        launch: Launch { ragon: fake_ragon(&scratch.dir), env: Vec::new(), log: state_dir.join("app-server.log") },
        accounts_addr: accounts.clone(),
        ..Config::for_test(&scratch.dir, codex_home.clone(), address.port())
    };
    let mut app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    server.automations.install(std::sync::Arc::new(|method, path, _query, _body| {
        path.starts_with("/api/automations").then(|| (200, json!({ "handled": format!("{method} {path}") })))
    }));
    std::fs::write(state_dir.join("server.json"), json!({ "port": address.port() }).to_string()).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));

    // The hub, wired as `ragon chat` wires it with accounts on: one link per binding key.
    let chat_dir = scratch.dir.join("chat");
    std::fs::create_dir_all(&chat_dir).unwrap();
    let mut bindings = ragon_chat::bindings::Bindings::default();
    bindings.bind("matrix", "@owner:example", ragon_chat::bindings::Binding { username: "owner-user".into(), key: OWNER_KEY.into(), chat: "matrix:!room:example".into() });
    bindings.save(&chat_dir).unwrap();
    let (link_events_tx, mut link_events) = mpsc::unbounded_channel::<Value>();
    let (events_tx, mut events) = mpsc::unbounded_channel::<Value>();
    // Force the loaded-host order where `initialized` reaches the app-server before `CONNECTED`
    // reaches the hub: a `connected` processed after the first message resumes the thread it started.
    tokio::spawn(async move {
        while let Some(event) = link_events.recv().await {
            if event["method"] == ragon_chat::agent::CONNECTED {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            if events_tx.send(event).is_err() {
                break;
            }
        }
    });
    // Drop the unused owner receiver so periodic hub sweeps (`push_repo_notices`) fail fast instead
    // of blocking forever on an unserved channel.
    let (owner_agent, _) = AgentHandle::channel();
    let (bridge, commands) = AgentHandle::channel();
    tokio::spawn(ragon_chat::agent::run_link(WebTarget { state: state_dir.clone(), ragon: None, key: Some(OWNER_KEY.into()) }, commands, link_events_tx));
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialize");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialized");
    let linked = bridge.clone();
    let mut hub_config = HubConfig::new(chat_dir);
    hub_config.repo_notice_interval = Duration::from_millis(50);
    let mut hub = Hub::new(hub_config, owner_agent, Box::new(|| false))
        .with_owner_account(Box::new(|| Some("owner-user".to_string())))
        .with_user_links(Box::new(move |key| {
            // The hub asks for the link of the chat's binding key, and of no other.
            assert_eq!(key, OWNER_KEY);
            linked.clone()
        }));
    let connected = tokio::time::timeout(Duration::from_secs(10), events.recv())
        .await
        .expect("the link never said it connected")
        .unwrap();
    assert_eq!(connected["method"], ragon_chat::agent::CONNECTED);
    hub.on_event(connected).await;
    let (out_tx, mut out) = mpsc::unbounded_channel();
    hub.add_adapter("matrix", out_tx);
    let (inbound, inbound_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events));

    // An inbound message from the bound chat: the bound link signs in with the key, and the account's
    // turn starts under the bridge policy.
    inbound.send(Inbound::Text { chat: "matrix:!room:example".into(), text: "Make the report".into() }).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "thread/start");
    assert_eq!(frame["params"]["baseInstructions"], "COMPOSED:chat");
    reply.send(json!({ "id": frame["id"], "result": { "thread": { "id": "thr-1" } } })).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "thread/name/set");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "turn/start");
    assert_eq!(frame["params"]["input"][0]["text"], "Make the report");
    reply.send(json!({ "id": frame["id"], "result": { "turn": { "id": "turn-1" } } })).unwrap();
    // The agent writes a file into the thread's Ask folder and answers.
    let folder = ragon_web_server::ask::folder_of(&server.ask_root(), "thr-1").expect("the policy linked the thread to an Ask folder");
    std::fs::write(folder.join("report.md"), "# Report").unwrap();
    // The hub registers the turn when it has taken the `turn/start` answer: events sent at once can beat it.
    tokio::time::sleep(Duration::from_millis(500)).await;
    reply.send(json!({ "method": "item/agentMessage/delta", "params": { "threadId": "thr-1", "turnId": "turn-1", "itemId": "m", "delta": "Done." } })).unwrap();
    reply.send(json!({ "method": "turn/completed", "params": { "threadId": "thr-1", "turn": { "id": "turn-1", "status": "completed" } } })).unwrap();
    assert_eq!(next_out(&mut out).await, Outbound::TurnEnded { chat: "matrix:!room:example".into() });
    assert_eq!(next_out(&mut out).await, Outbound::Message { chat: "matrix:!room:example".into(), markdown: "Done.".into() });

    // The bridge's other calls, each as the chat's binding key, each with its real result.
    let saved = bridge.upload("thr-1", "notes.txt", false, b"hello".to_vec()).await.unwrap();
    assert_eq!(PathBuf::from(&saved.path), folder.join("notes.txt"));
    assert_eq!(std::fs::read(folder.join("notes.txt")).unwrap(), b"hello");
    let made = bridge.made_files("thr-1", 0).await.unwrap();
    assert!(made.iter().any(|file| file.name == "report.md" && file.bytes == 8), "{made:?}");
    assert_eq!(bridge.made_file("thr-1", "report.md").await.unwrap(), b"# Report");
    let repos = bridge.web("/api/night/repos", None).await.unwrap();
    assert_eq!(repos["repos"][0]["name"], "app", "{repos}");
    let path = repos["repos"][0]["path"].as_str().unwrap().to_string();
    let added = bridge.web("/api/night/add", Some(json!({ "repo": path, "task": "Fix the parser" }))).await.unwrap();
    assert_eq!(added["queued"], true, "{added}");
    assert_eq!(added["lines"][1], "task Fix the parser", "{added}");
    let status = bridge.web("/api/night/status", None).await.unwrap();
    assert_eq!(status["tasks"][0]["task"], "Earlier task", "{status}");
    let automations = bridge.web_request("GET", "/api/automations", None).await.unwrap();
    assert_eq!(automations["handled"], "GET /api/automations", "{automations}");
    // A refusal stays a refusal for a bound key: a repository Night Shift may not queue in.
    assert!(bridge.web("/api/night/add", Some(json!({ "repo": "/", "task": "x" }))).await.is_err());

    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}

/// A bound Telegram topic's commands and button presses pass through the keyed link to the web
/// server. The forge stand-in advances the bare repository's base ref only on a valid merge request.
#[tokio::test]
async fn a_bound_telegram_chat_pushes_and_merges_its_checkout() {
    const CHAT: &str = "telegram:42/7";
    const BASE_REF: &str = "refs/heads/main";

    struct RoomyHost;
    impl ragon_web_server::chat_repos::HostProbe for RoomyHost {
        fn free_bytes(&self, _path: &Path) -> Result<u64, String> {
            Ok(1 << 50)
        }
        fn swe_night_running(&self) -> bool {
            false
        }
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    let scratch = scratch("bound-repo");
    let seed = scratch.dir.join("seed");
    std::fs::create_dir(&seed).unwrap();
    git(&seed, &["init", "--initial-branch=main"]);
    git(&seed, &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--allow-empty", "-m", "seed"]);
    let initial = git(&seed, &["rev-parse", "HEAD"]);
    let bare = scratch.dir.join("repo.git");
    git(&scratch.dir, &["clone", "--bare", "seed", "repo.git"]);

    let repos = json!({ "ok": true, "data": [{
        "full_name": "org/widget", "default_branch": "main", "private": true,
        "updated_at": "2015-10-20T12:00:00Z", "permissions": { "push": true },
        "clone_url": format!("file://{}", bare.display())
    }] });
    fn phone_ref(bare: &Path) -> String {
        git(bare, &["for-each-ref", "--format=%(refname)", "refs/heads/phone/"])
    }

    let forge_repo = bare.clone();
    let forge = axum::Router::new()
        .route("/api/v1/version", axum::routing::get(|| async { axum::Json(json!({ "version": "1.22.0" })) }))
        .route(
            "/api/v1/repos/search",
            axum::routing::get(move |Query(query): Query<HashMap<String, String>>| async move {
                if query.get("page").is_none_or(|page| page == "1") {
                    axum::Json(repos)
                } else {
                    axum::Json(json!({ "ok": true, "data": [] }))
                }
            }),
        )
        .route("/api/v1/repos/org/widget/pulls", axum::routing::get({
            let bare = bare.clone();
            move |Query(query): Query<HashMap<String, String>>| async move {
                if query.get("page").is_some_and(|page| page != "1") {
                    return axum::Json(json!([]));
                }
                let reference = phone_ref(&bare);
                let branch = reference.strip_prefix("refs/heads/").unwrap();
                axum::Json(json!([{ "number": 1, "head": { "ref": branch }, "base": { "ref": "main" } }]))
            }
        }))
        .route("/api/v1/repos/org/widget/commits/{sha}/status", axum::routing::get(|| async {
            axum::Json(json!({ "state": "success", "total_count": 1 }))
        }))
        .route("/api/v1/repos/org/widget/pulls/1", axum::routing::get({
            let bare = bare.clone();
            move || async move {
                axum::Json(json!({ "mergeable": true, "head": { "sha": git(&bare, &["rev-parse", &phone_ref(&bare)]) }, "base": { "ref": "main" } }))
            }
        }))
        .route("/api/v1/repos/org/widget/pulls/1/merge", axum::routing::post(move |axum::Json(body): axum::Json<Value>| async move {
            use axum::http::StatusCode;
            let head = git(&forge_repo, &["rev-parse", &phone_ref(&forge_repo)]);
            if body != json!({ "Do": "merge", "head_commit_id": head }) {
                return StatusCode::CONFLICT;
            }
            git(&forge_repo, &["merge-base", "--is-ancestor", BASE_REF, &head]);
            git(&forge_repo, &["update-ref", BASE_REF, &head]);
            StatusCode::NO_CONTENT
        }));
    let forge_listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let forge_url = format!("http://{}", forge_listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(forge_listener, forge).await.unwrap() });

    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let codex_home = scratch.dir.join("home");
    let state_dir = auth::state_dir(&codex_home);
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::write(state_dir.join("served-account.json"), json!({ "user_id": "7", "username": "owner-user" }).to_string()).unwrap();
    std::fs::write(state_dir.join("server.json"), json!({ "port": address.port() }).to_string()).unwrap();
    auth::write_private(&state_dir.join(ragon_web_server::chat_repos::TOKEN_FILE), "fixture\n").unwrap();
    let user_config = scratch.dir.join("user/.config/dreamference/config.toml");
    std::fs::create_dir_all(user_config.parent().unwrap()).unwrap();
    std::fs::write(&user_config, "").unwrap();
    let (accounts_addr, _) = accounts_stand_in().await;
    let config = Config {
        forge_url: Some(forge_url),
        user_config: Some(user_config),
        accounts_addr,
        ..Config::for_test(&scratch.dir, codex_home, address.port())
    };
    let mut frames = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    server.chat_repos.set_probe(std::sync::Arc::new(RoomyHost));
    server.chat_repos.set_allow_file_protocol(true);
    let web = tokio::spawn(server::serve(server.clone(), vec![listener], std::future::pending()));

    // Open from the web app for the base chat. Its bound forum topic uses that checkout via
    // the topic-to-repo mapping and receives the Hub's own completion messages.
    let origin = format!("http://{address}");
    let opened = reqwest::Client::new().post(format!("{origin}/api/repos/open"))
        .header("Origin", &origin)
        .header("Cookie", format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session()))
        .json(&json!({ "repo": "org/widget", "bridge": "telegram", "chat": "42" }))
        .send().await.unwrap();
    let status = opened.status();
    let checkout: Value = opened.json().await.unwrap();
    assert_eq!(status, reqwest::StatusCode::OK, "{checkout}");
    let branch = format!("phone/{}", checkout["thread"].as_str().unwrap());
    let push_ref = format!("refs/heads/{branch}");
    let worktree = Path::new(checkout["cwd"].as_str().unwrap());
    std::fs::write(worktree.join("feature.txt"), "messenger checkout\n").unwrap();
    git(worktree, &["add", "feature.txt"]);
    git(worktree, &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-m", "advance checkout"]);
    let head = git(worktree, &["rev-parse", "HEAD"]);

    let chat_dir = scratch.dir.join("chat");
    std::fs::create_dir(&chat_dir).unwrap();
    ragon_chat::store::set_repo_topic(&chat_dir, 42, "org/widget", 7);
    let mut bindings = ragon_chat::bindings::Bindings::default();
    bindings.bind("telegram", "42", ragon_chat::bindings::Binding { username: "owner-user".into(), key: OWNER_KEY.into(), chat: "telegram:42".into() });
    bindings.save(&chat_dir).unwrap();
    let (bridge, commands) = AgentHandle::channel();
    let (events_tx, mut events) = mpsc::unbounded_channel();
    let link = tokio::spawn(ragon_chat::agent::run_link(WebTarget { state: state_dir, ragon: None, key: Some(OWNER_KEY.into()) }, commands, events_tx));
    let (frame, reply) = next_frame(&mut frames).await;
    assert_eq!(frame["method"], "initialize");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    assert_eq!(next_frame(&mut frames).await.0["method"], "initialized");
    assert_eq!(tokio::time::timeout(Duration::from_secs(10), events.recv()).await.unwrap().unwrap()["method"], ragon_chat::agent::CONNECTED);

    let (owner, _) = AgentHandle::channel();
    let mut hub = Hub::new(HubConfig::new(chat_dir), owner, Box::new(|| false))
        .with_owner_account(Box::new(|| Some("owner-user".into())))
        .with_user_links(Box::new(move |key| {
            assert_eq!(key, OWNER_KEY);
            bridge.clone()
        }));
    let (out_tx, mut out) = mpsc::unbounded_channel();
    hub.add_adapter("telegram", out_tx);

    for (command, prompt, button, outcome, notice, target, before) in [
        ("/push", format!("Push 1 commits of org/widget ({branch}) to the forge?"), "Push", "Pushing.",
         "Pushed 1 commits of org/widget.".to_string(), push_ref.as_str(), None),
        ("/merge", format!("Merge 1 commits of org/widget ({branch}) into main?"), "Merge", "Merging.",
         format!("Merged {branch} into main in org/widget."), BASE_REF, Some(initial.as_str())),
    ] {
        hub.on_inbound(Inbound::Text { chat: CHAT.into(), text: command.into() }).await;
        let message = next_out(&mut out).await;
        let Outbound::Approval { chat, id, text, options } = message else {
            panic!("{command} did not ask for confirmation: {message:?}");
        };
        assert_eq!(chat, CHAT);
        assert_eq!(text, prompt);
        assert_eq!(options, [button, "Cancel"]);
        let previous = git(&bare, &["for-each-ref", "--format=%(objectname)", target]);
        assert_eq!(previous, before.unwrap_or(""), "{command} changed a ref before confirmation");

        hub.on_inbound(Inbound::Answer { chat: CHAT.into(), approval: id.clone(), choice: 0 }).await;
        assert_eq!(next_out(&mut out).await, Outbound::ApprovalClosed { chat: CHAT.into(), id, outcome: outcome.into() });
        assert_eq!(next_out(&mut out).await, Outbound::Notice { chat: CHAT.into(), text: notice });
        assert_eq!(git(&bare, &["rev-parse", target]), head);
    }
    assert_eq!(git(&bare, &["rev-parse", &push_ref]), head);
    link.abort();
    web.abort();
}

/// Bug #6912: a chat refused while nobody was signed in on this computer is served by the first message
/// after its account signed in, not ten minutes later.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_chat_is_answered_once_its_account_signs_in() {
    const CHAT: &str = "matrix:!room:example";
    let scratch = scratch("signed-in-later");
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let codex_home = scratch.dir.join("home");
    let state_dir = auth::state_dir(&codex_home);
    std::fs::create_dir_all(&state_dir).unwrap();
    let (accounts, _) = accounts_stand_in().await;
    let config = Config {
        launch: Launch { ragon: fake_ragon(&scratch.dir), env: Vec::new(), log: state_dir.join("app-server.log") },
        accounts_addr: accounts,
        ..Config::for_test(&scratch.dir, codex_home.clone(), address.port())
    };
    let mut app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    std::fs::write(state_dir.join("server.json"), json!({ "port": address.port() }).to_string()).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));

    // The hub, wired as `ragon chat` wires it with accounts on.
    let chat_dir = scratch.dir.join("chat");
    std::fs::create_dir_all(&chat_dir).unwrap();
    let mut bindings = ragon_chat::bindings::Bindings::default();
    bindings.bind("matrix", "@owner:example", ragon_chat::bindings::Binding { username: "owner-user".into(), key: OWNER_KEY.into(), chat: CHAT.into() });
    bindings.save(&chat_dir).unwrap();
    let (events_tx, events) = mpsc::unbounded_channel::<Value>();
    let (owner_agent, _) = AgentHandle::channel();
    let home = codex_home.clone();
    let mut hub = Hub::new(HubConfig::new(chat_dir), owner_agent, Box::new(|| false))
        .with_owner_account(Box::new(move || ragon_web_server::telegram_app::home_account(&home)))
        .with_user_links(Box::new(move |key| {
            let (handle, commands) = AgentHandle::channel();
            let target = WebTarget { state: state_dir.clone(), ragon: None, key: Some(key.to_string()) };
            tokio::spawn(ragon_chat::agent::run_link(target, commands, events_tx.clone()));
            handle
        }));
    let (out_tx, mut out) = mpsc::unbounded_channel();
    hub.add_adapter("matrix", out_tx);
    let (inbound, inbound_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events));

    inbound.send(Inbound::Text { chat: CHAT.into(), text: "hello".into() }).unwrap();
    assert_eq!(next_out(&mut out).await, Outbound::Notice { chat: CHAT.into(), text: ragon_chat::hub::OTHER_ACCOUNT.into() });
    // The hub takes the link's own word of the refusal after the failed request.
    tokio::time::sleep(Duration::from_millis(500)).await;
    // Nobody signed in since: the next message is not asked about again.
    inbound.send(Inbound::Text { chat: CHAT.into(), text: "hello again".into() }).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(app_server.try_recv().is_err() && out.try_recv().is_err(), "a refused chat is told once");

    // `ragon login` as the paired account: the sign-in and the record of its primary.
    // Claims: {"sub":"7","preferred_username":"owner-user","https://ragon.dev/auth":{"org":"p"}}
    let id_token = "eyJhbGciOiJub25lIn0.eyJzdWIiOiI3IiwicHJlZmVycmVkX3VzZXJuYW1lIjoib3duZXItdXNlciIsImh0dHBzOi8vcmFnb24uZGV2L2F1dGgiOnsib3JnIjoicCJ9fQ.sig";
    std::fs::write(codex_home.join("auth.json"), json!({ "tokens": { "id_token": id_token, "access_token": "t", "account_id": "7" } }).to_string()).unwrap();
    let record = json!({ "primary_id": "p", "primary_name": "box", "authority_sha256": "ab".repeat(32), "kind": "account" });
    std::fs::write(codex_home.join("primary.json"), record.to_string()).unwrap();
    assert_eq!(server.served_account().as_deref(), Some("7"), "ragon web serves the account that signed in");

    inbound.send(Inbound::Text { chat: CHAT.into(), text: "Make the report".into() }).unwrap();
    for expected in ["initialize", "initialized", "thread/start"] {
        let (frame, reply) = next_frame(&mut app_server).await;
        assert_eq!(frame["method"], expected);
        if expected == "initialize" {
            reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
        }
    }
    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}

/// A chat of user 7 whose link a real `ragon web` refused, as user `served` or nobody was served. The test
/// hands the hub its messages and the link's events itself, so it says which the hub sees first.
struct RefusedChat {
    hub: Hub,
    app_server: Frames,
    link_events: mpsc::UnboundedReceiver<Value>,
    out: mpsc::UnboundedReceiver<Outbound>,
    links: Arc<std::sync::atomic::AtomicUsize>,
    served: PathBuf,
    _stop: tokio::sync::oneshot::Sender<()>,
    _scratch: Scratch,
}

const REFUSED_CHAT: &str = "matrix:!room:example";

fn refused_chat_text() -> Inbound {
    Inbound::Text { chat: REFUSED_CHAT.into(), text: "Make the report".into() }
}

impl RefusedChat {
    async fn start(tag: &str, served: Option<Value>) -> RefusedChat {
        let mut chat = RefusedChat::set_up(tag, served, accounts_stand_in().await.0, None).await;
        assert!(!chat.reaches_the_agent(refused_chat_text()).await, "the chat's account is not served yet");
        chat.is_told_of_the_refusal().await;
        chat
    }

    /// The chat before its first message; its link finds `ragon web`'s state folder as `alias` where given.
    async fn set_up(tag: &str, served: Option<Value>, accounts: String, alias: Option<&std::ffi::OsStr>) -> RefusedChat {
        let scratch = scratch(tag);
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let codex_home = scratch.dir.join("home");
        let state_dir = auth::state_dir(&codex_home);
        std::fs::create_dir_all(&state_dir).unwrap();
        let served_file = state_dir.join("served-account.json");
        if let Some(served) = served {
            std::fs::write(&served_file, served.to_string()).unwrap();
        }
        let config = Config {
            launch: Launch { ragon: fake_ragon(&scratch.dir), env: Vec::new(), log: state_dir.join("app-server.log") },
            accounts_addr: accounts,
            ..Config::for_test(&scratch.dir, codex_home.clone(), port)
        };
        let app_server = fake_app_server(&config.socket).await;
        let server = Server::new(config).unwrap();
        std::fs::write(state_dir.join("server.json"), json!({ "port": port }).to_string()).unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(server::serve(server, vec![listener], async move {
            let _ = stopped.await;
        }));
        let linked_state = alias.map_or(state_dir.clone(), |name| codex_home.join(name));
        #[cfg(unix)]
        if alias.is_some() {
            std::os::unix::fs::symlink(&state_dir, &linked_state).unwrap();
        }
        let chat_dir = scratch.dir.join("chat");
        std::fs::create_dir_all(&chat_dir).unwrap();
        let mut bindings = ragon_chat::bindings::Bindings::default();
        bindings.bind("matrix", "@owner:example", ragon_chat::bindings::Binding { username: "owner-user".into(), key: OWNER_KEY.into(), chat: REFUSED_CHAT.into() });
        bindings.save(&chat_dir).unwrap();
        let (events_tx, link_events) = mpsc::unbounded_channel::<Value>();
        let (owner_agent, _) = AgentHandle::channel();
        let links = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let opened = links.clone();
        let mut hub = Hub::new(HubConfig::new(chat_dir), owner_agent, Box::new(|| false))
            .with_owner_account(Box::new(move || ragon_web_server::telegram_app::home_account(&codex_home)))
            .with_user_links(Box::new(move |key| {
                opened.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let (handle, commands) = AgentHandle::channel();
                let target = WebTarget { state: linked_state.clone(), ragon: None, key: Some(key.to_string()) };
                tokio::spawn(ragon_chat::agent::run_link(target, commands, events_tx.clone()));
                handle
            }));
        let (out_tx, out) = mpsc::unbounded_channel();
        hub.add_adapter("matrix", out_tx);
        RefusedChat { hub, app_server, link_events, out, links, served: served_file, _stop: stop, _scratch: scratch }
    }

    async fn is_told_of_the_refusal(&mut self) {
        assert_eq!(next_out(&mut self.out).await, Outbound::Notice { chat: REFUSED_CHAT.into(), text: ragon_chat::hub::OTHER_ACCOUNT.into() });
    }

    fn serve(&self, account: &Value) {
        std::fs::write(&self.served, account.to_string()).unwrap();
    }

    /// The link's word of the refusal reaches the hub.
    async fn hub_hears_of_the_refusal(&mut self) {
        let event = tokio::time::timeout(Duration::from_secs(10), self.link_events.recv()).await.expect("the link said nothing").unwrap();
        assert_eq!(event["method"], ragon_chat::agent::FORBIDDEN_EVENT);
        self.hub.on_event(event).await;
    }

    /// Whether `message` starts a thread at the app-server; the hub is done with it otherwise.
    async fn reaches_the_agent(&mut self, message: Inbound) -> bool {
        let taken = self.hub.on_inbound(message);
        tokio::pin!(taken);
        loop {
            tokio::select! {
                () = &mut taken => return false,
                frame = next_frame(&mut self.app_server) => {
                    let (frame, reply) = frame;
                    match frame["method"].as_str() {
                        Some("initialize") => reply.send(json!({ "id": frame["id"], "result": {} })).unwrap(),
                        Some("thread/start") => return true,
                        _ => {}
                    }
                }
            }
        }
    }
}

/// Bug #6912: the account signs in after `ragon web` refused the chat and before the hub takes note of that.
/// The refusal is still one of the time before the sign-in, for a text and for a message with a file.
#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_before_the_hub_hears_of_the_refusal_still_serves_the_chat() {
    let file = ragon_chat::attachments::Media { name: "notes.txt".into(), mime: "text/plain".into(), bytes: b"notes".to_vec() };
    let media = Inbound::Media { chat: REFUSED_CHAT.into(), text: "Make the report".into(), attachments: vec![file], dropped: vec![] };
    let mut dropped = Vec::new();
    for (tag, message) in [("late-word-text", refused_chat_text()), ("late-word-media", media)] {
        let mut chat = RefusedChat::start(tag, None).await;
        chat.serve(&json!({ "user_id": "7", "username": "owner-user" }));
        chat.hub_hears_of_the_refusal().await;
        if !chat.reaches_the_agent(message).await {
            dropped.push(tag);
        }
    }
    assert!(dropped.is_empty(), "dropped after the sign-in: {dropped:?}");
}

/// Bug #6912: the message after the sign-in overtakes the link's word of the refusal. The link that waits
/// out the refusal asks again for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_ahead_of_the_word_of_the_refusal_is_served_after_the_sign_in() {
    let mut chat = RefusedChat::start("overtaken-word", None).await;
    chat.serve(&json!({ "user_id": "7", "username": "owner-user" }));
    assert!(chat.reaches_the_agent(refused_chat_text()).await, "the message after the sign-in was dropped");
}

/// Bug #6912: `ragon web` goes by the user id it serves, and its record may hold nothing else.
#[tokio::test(flavor = "multi_thread")]
async fn a_served_account_known_by_its_id_alone_serves_the_refused_chat() {
    let mut dropped = Vec::new();
    for (tag, before) in [("id-after-nobody", None), ("id-after-another", Some(json!({ "user_id": "8" })))] {
        let mut chat = RefusedChat::start(tag, before).await;
        chat.hub_hears_of_the_refusal().await;
        chat.serve(&json!({ "user_id": "7" }));
        if !chat.reaches_the_agent(refused_chat_text()).await {
            dropped.push(tag);
        }
    }
    assert!(dropped.is_empty(), "dropped after the sign-in: {dropped:?}");
}

/// Bug #6912: a sign-in that cannot be read for a moment is no other account, so `ragon web` is not asked
/// again for it; the sign-in that follows is.
#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_that_cannot_be_read_is_no_reason_to_ask_again() {
    let mut chat = RefusedChat::start("unreadable", Some(json!({ "user_id": "8", "username": "other-user" }))).await;
    chat.hub_hears_of_the_refusal().await;
    std::fs::write(&chat.served, "{").unwrap();
    assert!(!chat.reaches_the_agent(refused_chat_text()).await);
    // A new attempt would open a second link, or fail for another reason and tell the chat so.
    let opened = chat.links.load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!((opened, chat.out.try_recv().ok()), (1, None), "ragon web was asked again with no other account signed in");
    chat.serve(&json!({ "user_id": "7", "username": "owner-user" }));
    assert!(chat.reaches_the_agent(refused_chat_text()).await, "the message after the sign-in was dropped");
}

/// An accounts service whose first look at the owner's key waits: it says when it was asked, and answers once let go.
async fn accounts_that_wait() -> (String, tokio::sync::oneshot::Receiver<()>, tokio::sync::oneshot::Sender<()>) {
    let (behind, _) = accounts_stand_in().await;
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let (asked, was_asked) = tokio::sync::oneshot::channel();
    let (let_go, go) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let mut first = Some((asked, go));
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut head = [0u8; 4096];
            let read = stream.peek(&mut head).await.unwrap_or(0);
            let gate = if String::from_utf8_lossy(&head[..read]).contains(OWNER_KEY) { first.take() } else { None };
            let behind = behind.clone();
            tokio::spawn(async move {
                if let Some((asked, go)) = gate {
                    let _ = asked.send(());
                    let _ = go.await;
                }
                let mut service = tokio::net::TcpStream::connect(behind).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut stream, &mut service).await;
            });
        }
    });
    (address, was_asked, let_go)
}

/// Bug #6912: the chat's account is served when its link asks, signs out before `ragon web` judges the request,
/// and signs in again after the refusal. Whether the hub heard of the refusal or not, the next message is served.
#[tokio::test(flavor = "multi_thread")]
async fn an_account_that_signed_out_during_the_request_is_served_again_after_its_sign_in() {
    let owner = json!({ "user_id": "7", "username": "owner-user" });
    let mut dropped = Vec::new();
    for (tag, hub_hears) in [("flap-heard", true), ("flap-overtaken", false)] {
        let (accounts, asked, let_go) = accounts_that_wait().await;
        let mut chat = RefusedChat::set_up(tag, Some(owner.clone()), accounts, None).await;
        let served = chat.served.clone();
        let sign_out = async move {
            tokio::time::timeout(Duration::from_secs(10), asked).await.expect("the accounts service was not asked").unwrap();
            std::fs::remove_file(served).unwrap();
            let_go.send(()).unwrap();
        };
        let (reached, ()) = tokio::join!(chat.reaches_the_agent(refused_chat_text()), sign_out);
        assert!(!reached, "{tag}: nobody is served when ragon web judges the request");
        chat.is_told_of_the_refusal().await;
        chat.serve(&owner);
        if hub_hears {
            chat.hub_hears_of_the_refusal().await;
        }
        if !chat.reaches_the_agent(refused_chat_text()).await {
            dropped.push(tag);
        }
    }
    assert!(dropped.is_empty(), "dropped after the sign-in: {dropped:?}");
}

/// Bug #6912: the hub looks for the sign-in where the link does, also in a folder whose name is not UTF-8.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_state_folder_whose_name_is_not_utf8_serves_the_refused_chat() {
    let name = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"web-\xff");
    let probe = scratch("native-probe");
    if std::fs::write(probe.dir.join(name), "").is_err() {
        // This file system (APFS) holds no such name, so there is no such folder either.
        return;
    }
    let mut chat = RefusedChat::set_up("native-path", None, accounts_stand_in().await.0, Some(name)).await;
    assert!(!chat.reaches_the_agent(refused_chat_text()).await, "the chat's account is not served yet");
    chat.is_told_of_the_refusal().await;
    chat.hub_hears_of_the_refusal().await;
    chat.serve(&json!({ "user_id": "7", "username": "owner-user" }));
    assert!(chat.reaches_the_agent(refused_chat_text()).await, "the message after the sign-in was dropped");
}

/// Accounts on: another account's binding key at the socket is refused with 403 (the link reports it
/// once, fails its requests and its chat is told), which is not the 401 of an unknown key (the link then
/// only retries). The bridge's HTTP routes tell the two apart in the same way.
#[tokio::test(flavor = "multi_thread")]
async fn another_accounts_binding_key_gets_403_at_the_socket_and_the_chat_is_told_once() {
    let scratch = scratch("wrong");
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let codex_home = scratch.dir.join("home");
    let state_dir = auth::state_dir(&codex_home);
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::write(state_dir.join("served-account.json"), json!({ "user_id": "7", "username": "owner-user" }).to_string()).unwrap();
    let (accounts, lookups) = accounts_stand_in().await;
    let config = Config {
        launch: Launch { ragon: fake_ragon(&scratch.dir), env: Vec::new(), log: state_dir.join("app-server.log") },
        accounts_addr: accounts.clone(),
        ..Config::for_test(&scratch.dir, codex_home.clone(), address.port())
    };
    let server = Server::new(config).unwrap();
    std::fs::write(state_dir.join("server.json"), json!({ "port": address.port() }).to_string()).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));

    // The refused account's chat, through the hub: the link is refused, the chat is told once.
    let chat_dir = scratch.dir.join("chat");
    std::fs::create_dir_all(&chat_dir).unwrap();
    let mut bindings = ragon_chat::bindings::Bindings::default();
    bindings.bind("matrix", "@other:example", ragon_chat::bindings::Binding { username: "other-user".into(), key: OTHER_KEY.into(), chat: "matrix:!other:example".into() });
    bindings.save(&chat_dir).unwrap();
    let (events_tx, events) = mpsc::unbounded_channel::<Value>();
    let (owner_agent, _) = AgentHandle::channel();
    let factory_state = state_dir.clone();
    let factory_events = events_tx.clone();
    let mut hub = Hub::new(HubConfig::new(chat_dir), owner_agent, Box::new(|| false))
        .with_owner_account(Box::new(|| Some("owner-user".to_string())))
        .with_user_links(Box::new(move |key| {
            let (handle, commands) = AgentHandle::channel();
            let target = WebTarget { state: factory_state.clone(), ragon: None, key: Some(key.to_string()) };
            tokio::spawn(ragon_chat::agent::run_link(target, commands, factory_events.clone()));
            handle
        }));
    let (out_tx, mut out) = mpsc::unbounded_channel();
    hub.add_adapter("matrix", out_tx);
    let (inbound, inbound_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events));
    inbound.send(Inbound::Text { chat: "matrix:!other:example".into(), text: "hello".into() }).unwrap();
    let mut told = None;
    for _ in 0..10 {
        if let Outbound::Notice { chat, text } = next_out(&mut out).await {
            told = Some((chat, text));
            break;
        }
    }
    assert_eq!(told, Some(("matrix:!other:example".to_string(), ragon_chat::hub::OTHER_ACCOUNT.to_string())));

    // The link itself: 403 is reported once, as an event naming the key, and requests fail with the
    // refusal; an unknown key is not a 403, so no such event, only a retry.
    let (agent, commands) = AgentHandle::channel();
    let (forbidden_tx, mut forbidden) = mpsc::unbounded_channel::<Value>();
    tokio::spawn(ragon_chat::agent::run_link(WebTarget { state: state_dir.clone(), ragon: None, key: Some(OTHER_KEY.into()) }, commands, forbidden_tx));
    let event = tokio::time::timeout(Duration::from_secs(10), forbidden.recv()).await.expect("no event").unwrap();
    assert_eq!(event["method"], ragon_chat::agent::FORBIDDEN_EVENT);
    assert_eq!(event["params"]["key"], OTHER_KEY);
    let error = agent.request("thread/start", json!({})).await.unwrap_err();
    assert!(error.contains(ragon_chat::agent::FORBIDDEN_ERROR), "{error}");

    let (unknown, commands) = AgentHandle::channel();
    let (unknown_tx, mut unknown_events) = mpsc::unbounded_channel::<Value>();
    tokio::spawn(ragon_chat::agent::run_link(WebTarget { state: state_dir.clone(), ragon: None, key: Some("sk-ragon-nobody".into()) }, commands, unknown_tx));
    let error = unknown.request("thread/start", json!({})).await.unwrap_err();
    assert!(!error.contains(ragon_chat::agent::FORBIDDEN_ERROR) && error.contains("401"), "{error}");
    assert!(unknown_events.try_recv().is_err(), "an unknown key is no 403");

    // A failed Accounts lookup is no account mismatch: the served account's own key whose first
    // lookup fails (503) is refused with the 401 of any unverified credential, not the 403 of
    // another account (which makes a chat back off for ten minutes), and costs one lookup. An
    // unknown key costs one lookup too.
    let http = reqwest::Client::new();
    let upgrade = |key: &str| {
        let mut request = format!("ws://{address}/ws").into_client_request().unwrap();
        request.headers_mut().insert("authorization", format!("Bearer {key}").parse().unwrap());
        request.headers_mut().insert("origin", format!("http://127.0.0.1:{}", address.port()).parse().unwrap());
        request
    };
    let refusal = |result| match result {
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => response.status().as_u16(),
        other => panic!("expected an HTTP refusal, got {other:?}"),
    };
    let hits = |key: &str| lookups.lock().unwrap().get(key).copied().unwrap_or(0);
    assert_eq!(refusal(tokio_tungstenite::connect_async(upgrade(FLAKY_KEY)).await), 401, "a failed lookup is no wrong account");
    assert_eq!(hits(FLAKY_KEY), 1, "one lookup for the failed key");
    assert_eq!(refusal(tokio_tungstenite::connect_async(upgrade(UNSEEN_KEY)).await), 401);
    assert_eq!(hits(UNSEEN_KEY), 1, "one lookup for an unknown key");
    assert_eq!(refusal(tokio_tungstenite::connect_async(upgrade(OTHER_KEY)).await), 403);

    // No other credential opens an HTTP route of the bridge either: a missing and an unknown key get
    // 401, another account's key the 403 of the socket.
    for path in ["/api/ask/files?thread=thr-1", "/api/night/status", "/api/automations"] {
        let url = format!("http://{address}{path}");
        assert_eq!(http.get(&url).send().await.unwrap().status().as_u16(), 401, "{path} without a key");
        assert_eq!(http.get(&url).bearer_auth("sk-ragon-nobody").send().await.unwrap().status().as_u16(), 401, "{path} with an unknown key");
        assert_eq!(http.get(&url).bearer_auth(OTHER_KEY).send().await.unwrap().status().as_u16(), 403, "{path} with another account's key");
    }

    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}

/// The spans the real writer stored, once there are `n`.
async fn stored_spans(dir: &Path, n: usize) -> Vec<Value> {
    let mut found = Vec::new();
    for _ in 0..250 {
        found = telemetry_store::records(dir);
        if found.len() >= n {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the store holds {found:?}, not {n} spans");
}

/// A Telegram and a Matrix message through the hub, the link and the real `ragon web` to a stand-in
/// app-server, with `[features] telemetry` as given. Returns the `trace` of each turn's request.
async fn two_messenger_turns(scratch: &Scratch, on: bool) -> Vec<Value> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let codex_home = scratch.dir.join("home");
    let state_dir = auth::state_dir(&codex_home);
    let web = Config {
        launch: Launch { ragon: fake_ragon(&scratch.dir), env: Vec::new(), log: state_dir.join("app-server.log") },
        ..Config::for_test(&scratch.dir, codex_home.clone(), port)
    };
    let mut app_server = fake_app_server(&web.socket).await;
    let server = Server::new(web).unwrap();
    std::fs::write(codex_home.join("config.toml"), format!("[features]\ntelemetry = {on}\n")).unwrap();
    std::fs::write(state_dir.join("server.json"), json!({ "port": port }).to_string()).unwrap();
    server.telemetry.set_dir(scratch.dir.join("t"));
    tokio::spawn(server::serve(server.clone(), vec![listener], std::future::pending()));
    let channels = ragon_chat::agent::channels(Some(codex_home.join("config.toml")));
    for channel in channels.iter() {
        channel.set_dir(scratch.dir.join("t"));
    }
    let (agent, commands) = AgentHandle::channel();
    let (events_tx, events) = mpsc::unbounded_channel();
    tokio::spawn(ragon_chat::agent::run_link_traced(WebTarget { state: state_dir, ragon: None, key: None }, commands, events_tx, channels));
    let mut hub = Hub::new(HubConfig::new(scratch.dir.join("chat")), agent, Box::new(|| false));
    let (out_tx, _out) = mpsc::unbounded_channel();
    hub.add_adapter("telegram", out_tx.clone());
    hub.add_adapter("matrix", out_tx);
    let (inbound, inbound_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events));

    let mut traces = Vec::new();
    let mut threads = 0;
    let mut sent = false;
    while traces.len() < 2 {
        let (frame, reply) = next_frame(&mut app_server).await;
        let result = match frame["method"].as_str().unwrap_or_default() {
            "initialized" => {
                // As in the first test: the hub takes the link's `connected` before a message.
                tokio::time::sleep(Duration::from_millis(300)).await;
                Value::Null
            }
            "thread/start" => {
                // How long the thread took to open is part of the accepted message's span alone.
                tokio::time::sleep(Duration::from_millis(120)).await;
                threads += 1;
                json!({ "thread": { "id": format!("thr-{threads}") } })
            }
            "turn/start" => json!({ "turn": { "id": format!("turn-{threads}") } }),
            _ => json!({}),
        };
        if !result.is_null() {
            reply.send(json!({ "id": frame["id"], "result": result })).unwrap();
        }
        if frame["method"] == "turn/start" {
            assert_eq!(frame["params"]["input"][0]["text"], "Sentinel words");
            assert_eq!(frame.get("traceparent"), None);
            traces.push(frame.get("trace").cloned().unwrap_or_default());
            let status = if threads == 1 { "completed" } else { "interrupted" };
            reply.send(json!({ "method": "turn/completed", "params": { "threadId": format!("thr-{threads}"), "turn": { "id": format!("turn-{threads}"), "status": status } } })).unwrap();
        }
        if frame["method"] == "initialized" && !sent {
            sent = true;
            inbound.send(Inbound::Text { chat: "telegram:7".into(), text: "Sentinel words".into() }).unwrap();
            inbound.send(Inbound::Text { chat: "matrix:!room:node".into(), text: "Sentinel words".into() }).unwrap();
        }
    }
    if on {
        stored_spans(&scratch.dir.join("t"), 6).await;
    } else {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    traces
}

#[tokio::test(flavor = "multi_thread")]
async fn a_messengers_message_is_one_trace_from_its_acceptance_to_the_web_services_turn() {
    let scratch = scratch("trace-on");
    let dir = scratch.dir.join("t");
    let _writer = telemetry_store::Store::start(&dir);
    let traces = two_messenger_turns(&scratch, true).await;
    let spans = stored_spans(&dir, 6).await;
    assert_eq!(spans.len(), 6, "{spans:?}");
    for (trace, (component, end)) in traces.iter().zip([("chat", "ok"), ("matrix", "cancelled")]) {
        let header = ragon_log::telemetry::TraceContext::parse(trace["traceparent"].as_str().unwrap()).unwrap();
        let of = |operation: &str| spans.iter().find(|s| s["trace_id"] == header.trace_id() && s["operation"] == operation).unwrap_or_else(|| panic!("no {operation} in {spans:?}"));
        let (accept, forward, turn) = (of("messenger.accept"), of("messenger.forward"), of("web.turn"));
        assert_eq!((accept["component"].as_str(), forward["component"].as_str(), turn["component"].as_str()), (Some(component), Some(component), Some("web")));
        assert_eq!(accept.get("parent_span_id"), None);
        assert_eq!(forward["parent_span_id"], accept["span_id"]);
        assert_eq!(turn["parent_span_id"], forward["span_id"]);
        assert_eq!(turn["span_id"], header.span_id());
        assert_eq!((accept["outcome"].as_str(), forward["outcome"].as_str(), turn["outcome"].as_str()), (Some(end), Some("ok"), Some("ok")));
        assert!(accept["duration_ns"].as_u64().unwrap() >= 120_000_000 + forward["duration_ns"].as_u64().unwrap(), "{spans:?}");
        // Outcome and duration, no size and no text.
        assert!(accept.get("bytes").is_none() && accept.get("count").is_none(), "{accept}");
    }
    assert_ne!(traces[0], traces[1]);
    let text = format!("{spans:?}");
    assert!(!text.contains("Sentinel") && !text.contains("telegram") && !text.contains("room"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn with_telemetry_off_a_messengers_message_carries_and_leaves_nothing() {
    let scratch = scratch("trace-off");
    assert_eq!(two_messenger_turns(&scratch, false).await, [Value::Null, Value::Null]);
    assert!(!scratch.dir.join("t").exists());
}

/// A Bot API with one group: a tag from someone who is not a named member, handed out once both of
/// the bridge's links have signed in, and what the bridge then sends.
async fn group_bot_api(ready: Arc<tokio::sync::Notify>) -> (String, mpsc::UnboundedReceiver<Value>) {
    let (sent, sends) = mpsc::unbounded_channel::<Value>();
    let handed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let api = axum::Router::new().route(
        "/{bot}/{method}",
        axum::routing::post(move |axum::extract::Path((_, method)): axum::extract::Path<(String, String)>, axum::Json(body): axum::Json<Value>| {
            let (sent, ready, handed) = (sent.clone(), ready.clone(), handed.clone());
            async move {
                let result = match method.as_str() {
                    "getMe" => json!({ "id": 1, "username": "my_ragon_bot" }),
                    "getUpdates" if !handed.swap(true, std::sync::atomic::Ordering::SeqCst) => {
                        ready.notified().await;
                        json!([{ "update_id": 1, "message": {
                            "message_id": 5, "chat": { "id": -100500, "type": "supergroup", "title": "Team" },
                            "from": { "id": 999, "is_bot": false }, "text": "@my_ragon_bot what is two and two",
                            "entities": [{ "type": "mention", "offset": 0, "length": 13 }] } }])
                    }
                    "getUpdates" => {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        json!([])
                    }
                    "sendMessage" => {
                        let _ = sent.send(body);
                        json!({ "message_id": 900 })
                    }
                    _ => json!(true),
                };
                axum::Json(json!({ "ok": true, "result": result }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    (root, sends)
}

/// GR-9 (tracker #425), accounts on, with real links and a real `ragon web`: an account's link
/// connects at its owner's first message while a group answer is pending, and that answer still
/// reaches the group. It is sent only when the thread's air-gap level can be asked. A child process
/// for the same reason as the test above.
#[test]
fn a_pending_group_answer_outlives_the_first_connection_of_an_accounts_link() {
    const CHILD: &str = "RAGON_LINK_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(a_pending_group_answer_body());
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["a_pending_group_answer_outlives_the_first_connection_of_an_accounts_link", "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD, "1")
        .env(ragon_airgapped::ENV_VAR, "off")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
}

async fn a_pending_group_answer_body() {
    use ragon_chat::groups::{Change, Groups};
    let scratch = scratch("gr9-second-link");
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let codex_home = scratch.dir.join("home");
    let state_dir = auth::state_dir(&codex_home);
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::write(state_dir.join("served-account.json"), json!({ "user_id": "7", "username": "owner-user" }).to_string()).unwrap();
    let (accounts, _) = accounts_stand_in().await;
    let config = Config {
        launch: Launch { ragon: fake_ragon(&scratch.dir), env: Vec::new(), log: state_dir.join("app-server.log") },
        accounts_addr: accounts,
        ..Config::for_test(&scratch.dir, codex_home.clone(), address.port())
    };
    let mut app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    std::fs::write(state_dir.join("server.json"), json!({ "port": address.port() }).to_string()).unwrap();
    let web = tokio::spawn(server::serve(server, vec![listener], std::future::pending()));

    let chat_dir = scratch.dir.join("chat");
    std::fs::create_dir_all(&chat_dir).unwrap();
    let mut bindings = ragon_chat::bindings::Bindings::default();
    bindings.bind("matrix", "@owner:example", ragon_chat::bindings::Binding { username: "owner-user".into(), key: OWNER_KEY.into(), chat: "matrix:!room:example".into() });
    bindings.save(&chat_dir).unwrap();
    assert!(Groups::apply(&chat_dir, &Change::Allow { chat: "telegram:-100500", name: "Team" }).unwrap());

    // Every link reports here; the test hears of each connection after the hub has it.
    let (link_tx, mut from_links) = mpsc::unbounded_channel::<Value>();
    let (events_tx, events) = mpsc::unbounded_channel::<Value>();
    let (connected_tx, mut connected) = mpsc::unbounded_channel::<()>();
    let named = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let names = named.clone();
    tokio::spawn(async move {
        while let Some(event) = from_links.recv().await {
            if event["method"] == ragon_chat::agent::CONNECTED {
                names.lock().unwrap().push(event["params"].clone());
            }
            let is_connected = event["method"] == ragon_chat::agent::CONNECTED;
            if events_tx.send(event).is_err() {
                break;
            }
            if is_connected {
                let _ = connected_tx.send(());
            }
        }
    });

    let (answers, commands) = AgentHandle::channel();
    tokio::spawn(ragon_chat::agent::run_answers_link(WebTarget { state: state_dir.clone(), ragon: None, key: None }, commands, link_tx.clone()));
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialize");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialized");
    let (owner_agent, commands) = AgentHandle::channel();
    tokio::spawn(ragon_chat::agent::run_link(WebTarget { state: state_dir.clone(), ragon: None, key: None }, commands, link_tx.clone()));
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialize");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialized");
    connected_settled(&mut connected).await;
    let mut hub_config = HubConfig::new(chat_dir);
    hub_config.messenger_groups = true;
    let user_state = state_dir.clone();
    let mut hub = Hub::new(hub_config, owner_agent, Box::new(|| false))
        .with_answers_link(answers)
        .with_owner_account(Box::new(|| Some("owner-user".to_string())))
        .with_user_links(Box::new(move |key| {
            let (handle, commands) = AgentHandle::channel();
            let target = WebTarget { state: user_state.clone(), ragon: None, key: Some(key.to_string()) };
            tokio::spawn(ragon_chat::agent::run_link(target, commands, link_tx.clone()));
            handle
        }));
    let (out_tx, mut out) = mpsc::unbounded_channel();
    hub.add_adapter("telegram", out_tx.clone());
    hub.add_adapter("matrix", out_tx);
    let (inbound, inbound_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events));

    // A stranger asks in the group; the answer stays pending.
    inbound.send(Inbound::Group { chat: "telegram:-100500".into(), sender: "999".into(), tagged: true, text: "what is two and two".into() }).unwrap();
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "thread/start");
    reply.send(json!({ "id": frame["id"], "result": { "thread": { "id": "an-1" } } })).unwrap();
    let (frame, pending) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "turn/start");
    pending.send(json!({ "id": frame["id"], "result": { "turn": { "id": "tu-1" } } })).unwrap();

    // The account's first message opens its link, which signs in and connects.
    inbound.send(Inbound::Text { chat: "matrix:!room:example".into(), text: "Make the report".into() }).unwrap();
    // Everything that link asks from here on is answered, the hub's resume of its own turn included.
    let (started_tx, mut started) = mpsc::unbounded_channel::<()>();
    tokio::spawn(async move {
        while let Some((frame, reply)) = app_server.recv().await {
            let result = match frame["method"].as_str() {
                Some("initialized") => continue,
                Some("thread/start" | "thread/resume") => json!({ "thread": { "id": "thr-1" } }),
                Some("thread/turns/list") => json!({ "data": [{ "id": "turn-1", "status": "inProgress", "items": [] }] }),
                Some("turn/start") => json!({ "turn": { "id": "turn-1" } }),
                _ => json!({}),
            };
            let turn = frame["method"] == "turn/start";
            reply.send(json!({ "id": frame["id"], "result": result })).unwrap();
            if turn {
                let _ = started_tx.send(());
            }
        }
    });
    tokio::time::timeout(Duration::from_secs(10), started.recv()).await.expect("the account's turn never started").unwrap();
    connected_settled(&mut connected).await;
    tokio::time::sleep(Duration::from_millis(500)).await;

    pending.send(json!({ "method": "item/agentMessage/delta", "params": { "threadId": "an-1", "turnId": "tu-1", "itemId": "m", "delta": "Four." } })).unwrap();
    pending.send(json!({ "method": "turn/completed", "params": { "threadId": "an-1", "turn": { "id": "tu-1", "status": "completed" } } })).unwrap();
    loop {
        match next_out(&mut out).await {
            Outbound::Message { chat, markdown } if chat == "telegram:-100500" => {
                assert!(markdown.contains("Four."), "{markdown}");
                break;
            }
            Outbound::Notice { chat, text } if chat == "telegram:-100500" => panic!("the pending answer was dropped: {text}"),
            _ => {}
        }
    }
    // Each link names itself, so the hub touches no other link's threads.
    assert_eq!(*named.lock().unwrap(), [json!({ "link": "own" }), json!({ "key": OWNER_KEY })]);
    web.abort();
}

/// GR-9 (tracker #425): the running bridge, not a hub a test put together, answers someone who tags
/// the bot in an allowed group without being a named member, on a link `ragon web` holds to the
/// answers-only profile.
#[tokio::test(flavor = "multi_thread")]
async fn the_running_bridge_answers_an_unnamed_group_member_on_the_answers_only_link() {
    an_unnamed_member_is_answered(false).await;
}

/// The same from `ragon chat telegram serve`, the node's supervised Telegram bridge, which puts its
/// own hub together.
#[tokio::test(flavor = "multi_thread")]
async fn the_supervised_telegram_bridge_answers_an_unnamed_group_member_on_the_answers_only_link() {
    an_unnamed_member_is_answered(true).await;
}

#[tokio::test]
async fn an_adapter_that_fails_to_start_is_started_once_it_answers() {
    use axum::{Json, Router, http::StatusCode, routing::get};
    use ragon_chat::cli::{Environment, SupervisedDirs, serve_at};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let scratch = scratch("matrix-start-retry");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let homeserver = format!("http://{}", listener.local_addr().unwrap());
    let whoami = Arc::new(AtomicUsize::new(0));
    let calls = whoami.clone();
    let sync = Arc::new(tokio::sync::Notify::new());
    let synced = sync.clone();
    let matrix = Router::new()
        .route("/_matrix/client/v3/account/whoami", get(move || {
            let attempt = calls.fetch_add(1, Ordering::Relaxed);
            async move {
                if attempt == 0 {
                    return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "errcode": "M_UNKNOWN" })));
                }
                (StatusCode::OK, Json(json!({ "user_id": "@bridge:fixture" })))
            }
        }))
        .route("/_matrix/client/v3/sync", get(move || {
            let synced = synced.clone();
            async move {
                synced.notify_one();
                std::future::pending::<Json<Value>>().await
            }
        }));
    let server = tokio::spawn(async move { axum::serve(listener, matrix).await.unwrap() });
    let home = scratch.dir.join("home");
    let dir = scratch.dir.join("chat");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("matrix.json"), json!({
        "homeserver": homeserver, "user_id": "@bridge:fixture", "access_token": "fixture",
    }).to_string()).unwrap();
    let environment = Environment { codex_home: home.join(".ragon"), ragon: home.join("no-ragon"), home, accounts: Some(false) };
    let dirs = SupervisedDirs { chat_dir: Some(dir), node_dir: None, state_dir: None };
    let mut bridge = tokio::spawn(async move { serve_at(&environment, &dirs, "http://127.0.0.1:1").await });
    let continued = tokio::select! {
        result = &mut bridge => Err(format!("bridge exited before syncing: {result:?}")),
        result = tokio::time::timeout(Duration::from_secs(8), sync.notified()) => result.map_err(|_| "Matrix never started syncing".to_string()),
    };
    bridge.abort();
    server.abort();
    assert!(continued.is_ok(), "{continued:?}");
    assert_eq!(whoami.load(Ordering::Relaxed), 2);
}

async fn an_unnamed_member_is_answered(supervised: bool) {
    use ragon_chat::cli::{Environment, SupervisedDirs, serve_at};
    use ragon_chat::groups::{Change, Groups};
    let scratch = scratch(if supervised { "gr9-sidecar" } else { "gr9" });
    let home = scratch.dir.join("home");
    let codex_home = home.join(".ragon");
    let chat_dir = scratch.dir.join("chat");
    std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
    std::fs::write(home.join(".config/dreamference/config.toml"), "[features]\nmessenger_groups = true\n\n[chat]\ntelegram_groups = true\n").unwrap();
    ragon_chat::store::TelegramConfig::new("42:secret".to_string()).save(&chat_dir).unwrap();
    // The supervised bridge reads the token from the secret store only.
    ragon_chat::store::TelegramConfig::save_secret(&chat_dir, "42:secret").unwrap();
    assert!(Groups::apply(&chat_dir, &Change::Allow { chat: "telegram:-100500", name: "Team" }).unwrap());
    let socket = Config::for_test(&scratch.dir, codex_home.clone(), 0).socket;
    let mut app_server = fake_app_server(&socket).await;
    let web = RunningWeb::start(&scratch.dir, &codex_home).await;
    let ready = Arc::new(tokio::sync::Notify::new());
    let (root, mut sends) = group_bot_api(ready.clone()).await;
    let environment = Environment { codex_home, home: home.clone(), ragon: home.join("no-ragon"), accounts: Some(false) };
    let dirs = SupervisedDirs { chat_dir: Some(chat_dir), node_dir: None, state_dir: None };
    let web_state = auth::state_dir(&environment.codex_home);
    let bridge = tokio::spawn(async move {
        if !supervised {
            return serve_at(&environment, &dirs, &root).await;
        }
        let data = dirs.chat_dir.clone().unwrap();
        let args = ["telegram", "serve", "--port", "0", "--api-root", &root, "--data-dir", data.to_str().unwrap(), "--web-state", web_state.to_str().unwrap()];
        ragon_chat::run_cli_supervised(&args.map(str::to_string), environment, SupervisedDirs::default()).await
    });

    // The owner's link and, when the bridge opens one, the answers-only link sign in. Whichever
    // links there are, the tag is handed out once they are in.
    let mut links = 0;
    while links < 2 {
        let Ok(Some((frame, reply))) = tokio::time::timeout(Duration::from_secs(10), app_server.recv()).await else { break };
        match frame["method"].as_str() {
            Some("initialize") => reply.send(json!({ "id": frame["id"], "result": {} })).unwrap(),
            Some("initialized") => links += 1,
            other => panic!("unexpected before any message: {other:?}"),
        }
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    ready.notify_one();

    let mut started = Value::Null;
    let answer = loop {
        tokio::select! {
            frame = app_server.recv() => {
                let (frame, reply) = frame.unwrap();
                match frame["method"].as_str() {
                    Some("thread/start") => {
                        started = frame["params"].clone();
                        reply.send(json!({ "id": frame["id"], "result": { "thread": { "id": "an-1" } } })).unwrap();
                    }
                    Some("turn/start") => {
                        assert_eq!(frame["params"]["input"][0]["text"], "what is two and two");
                        reply.send(json!({ "id": frame["id"], "result": { "turn": { "id": "tu-1" } } })).unwrap();
                        reply.send(json!({ "method": "item/agentMessage/delta", "params": { "threadId": "an-1", "turnId": "tu-1", "itemId": "m", "delta": "Four." } })).unwrap();
                        reply.send(json!({ "method": "turn/completed", "params": { "threadId": "an-1", "turn": { "id": "tu-1", "status": "completed" } } })).unwrap();
                    }
                    _ => {}
                }
            }
            sent = sends.recv() => break sent.unwrap(),
            () = tokio::time::sleep(Duration::from_secs(15)) => panic!("an unnamed member who tagged the bot got no answer"),
        }
    };
    assert_eq!(answer["chat_id"], -100500);
    assert!(answer["text"].as_str().is_some_and(|text| text.contains("Four.")), "{answer}");
    // `ragon web`, not the bridge, decided what this thread may do.
    let cwd = started["cwd"].as_str().unwrap();
    assert!(Path::new(cwd).file_name().unwrap().to_string_lossy().starts_with("answers-"), "{cwd}");
    assert_eq!(started["sandbox"], "read-only", "{started}");
    assert_eq!(started["approvalPolicy"], "never", "{started}");
    assert_eq!(started["config"]["features.shell_tool"], false, "{started}");
    assert_eq!(started["config"]["features.memories"], false, "{started}");

    bridge.abort();
    web.stop().await;
}

/// Tracker #425: the answers-only link tells the hub when its connection is lost, and nothing when it
/// opens, so that its sign-in cannot cut off an answer that waited for it.
#[tokio::test(flavor = "multi_thread")]
async fn the_answers_link_reports_its_lost_connection_and_not_its_sign_in() {
    let scratch = scratch("answers-lost");
    let codex_home = scratch.dir.join("home");
    let socket = Config::for_test(&scratch.dir, codex_home.clone(), 0).socket;
    let mut app_server = fake_app_server(&socket).await;
    let web = RunningWeb::start(&scratch.dir, &codex_home).await;
    let (_agent, commands) = AgentHandle::channel();
    let (events_tx, mut events) = mpsc::unbounded_channel();
    let target = WebTarget { state: auth::state_dir(&codex_home), ragon: None, key: None };
    tokio::spawn(ragon_chat::agent::run_answers_link(target, commands, events_tx));
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "initialize");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    assert_eq!(next_frame(&mut app_server).await.0["method"], "initialized");
    let early = tokio::time::timeout(Duration::from_millis(500), events.recv()).await;
    assert!(early.is_err(), "signing in says nothing to the hub: {early:?}");

    reply.send(json!("close")).unwrap();
    let lost = tokio::time::timeout(Duration::from_secs(10), events.recv()).await.expect("the loss was not reported").unwrap();
    assert_eq!(lost["method"], "ragon/answers-lost");
    web.stop().await;
}

