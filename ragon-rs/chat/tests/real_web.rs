//! A bound account's `ragon chat` against the real `ragon web` and the real accounts service.
//!
//! The shipped accounts service (`real/accounts_upstream.py`: `AccountsService` over a fresh store,
//! two users, one Telegram chat bound to each by the shipped `AccountsBindings`) stands behind the
//! shipped `ragon-web-server`, on loopback TCP. The hub signs in with the binding key the accounts
//! service minted (`Bearer <key>`), exactly as `ragon chat` does on a node with accounts. Only the
//! model's app-server socket is a stand-in: no model runs here. Nothing answers on the web
//! server's or the accounts service's behalf, so a binding key the service refuses, or a key of
//! another account, fails here as it does on a node.
//!
//! Gated: `RAGON_E2E_MESSENGERS=1` (the `messengers-e2e` workflow sets it). Needs a Python with the
//! repository's package (`RAGON_PYTHON`, default `python3`; `RAGON_REPO_ROOT` names the checkout).

use std::io::BufRead;
use std::io::BufReader;
use std::path::Path;
use std::path::PathBuf;
use std::process::Child;
use std::process::Command;
use std::process::Stdio;
use std::time::Duration;

use futures::SinkExt;
use futures::StreamExt;
use ragon_chat::agent::AgentHandle;
use ragon_chat::agent::FORBIDDEN_ERROR;
use ragon_chat::agent::WebTarget;
use ragon_chat::bindings::Binding;
use ragon_chat::bindings::Bindings;
use ragon_chat::hub::Hub;
use ragon_chat::hub::HubConfig;
use ragon_chat::hub::Inbound;
use ragon_web_server::app_server::Launch;
use ragon_web_server::auth;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

fn enabled() -> bool {
    if std::env::var("RAGON_E2E_MESSENGERS").is_ok_and(|v| v == "1") {
        return true;
    }
    eprintln!("skipped: RAGON_E2E_MESSENGERS=1 is not set");
    false
}

fn repo() -> PathBuf {
    std::env::var_os("RAGON_REPO_ROOT").map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(".."), PathBuf::from)
}

fn helper() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("real").join("accounts_upstream.py")
}

fn python() -> Command {
    let mut command = Command::new(std::env::var("RAGON_PYTHON").unwrap_or_else(|_| "python3".into()));
    command.env("PYTHONPATH", repo());
    command
}

struct Fixture {
    dir: PathBuf,
    upstream: Child,
    users: Value,
    state: PathBuf,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    frames: mpsc::UnboundedReceiver<(Value, mpsc::UnboundedSender<Value>)>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let _ = self.upstream.kill();
        let _ = self.upstream.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fake_ragon(dir: &Path) -> PathBuf {
    let path = dir.join("ragon");
    std::fs::write(&path, "#!/bin/sh\nif [ \"$1\" = prompt ] && [ \"$2\" = show ]; then printf 'COMPOSED:%s' \"$3\"; exit 0; fi\nexit 7\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

/// The model's side of the app-server socket, which the real web server connects to.
async fn app_server(socket: &Path) -> mpsc::UnboundedReceiver<(Value, mpsc::UnboundedSender<Value>)> {
    let listener = ragon_web_server::app_server::TestListener::bind(socket).unwrap();
    let (frames, received) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok(stream) = listener.accept().await {
            eprintln!("app-server: a connection");
            let frames = frames.clone();
            tokio::spawn(async move {
                let websocket = tokio_tungstenite::accept_async(stream).await.unwrap();
                let (mut sink, mut stream) = websocket.split();
                let (reply, mut replies) = mpsc::unbounded_channel::<Value>();
                tokio::spawn(async move {
                    while let Some(value) = replies.recv().await {
                        if sink.send(Message::Text(value.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                });
                while let Some(Ok(Message::Text(text))) = stream.next().await {
                    let frame = serde_json::from_str::<Value>(text.as_str()).unwrap();
                    eprintln!("app-server <- {}", frame.to_string().chars().take(160).collect::<String>());
                    // The handshake every link opens with; the tests look at what follows it.
                    match frame["method"].as_str() {
                        Some("initialize") => {
                            let _ = reply.send(json!({ "id": frame["id"], "result": {} }));
                        }
                        Some("initialized") => {}
                        _ => {
                            let _ = frames.send((frame, reply.clone()));
                        }
                    }
                }
            });
        }
    });
    received
}

/// The accounts service and the web server of the user `serving` (alice or bob).
async fn fixture(tag: &str, serving: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!("rg-e2e-msg-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut upstream = python()
        .arg(helper())
        .arg("serve")
        .arg(dir.join("accounts"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the accounts service");
    let mut line = String::new();
    BufReader::new(upstream.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let ready: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("accounts service said {line:?}"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let codex_home = dir.join("home");
    let state = auth::state_dir(&codex_home);
    let config = Config {
        accounts_url: Some(format!("http://127.0.0.1:{}", ready["port"])),
        accounts_addr: format!("127.0.0.1:{}", ready["port"]),
        launch: Launch { ragon: fake_ragon(&dir), env: Vec::new(), log: state.join("app-server.log") },
        ..Config::for_test(&dir, codex_home, port)
    };
    let frames = app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    std::fs::write(state.join("server.json"), json!({ "port": port }).to_string()).unwrap();
    // The home belongs to this account (`ragon web` writes it when an account owns the home).
    std::fs::write(state.join(server::SERVED_ACCOUNT), json!({ "user_id": ready["users"][serving]["user_id"] }).to_string()).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(server::serve(server, vec![listener], async move {
        let _ = stopped.await;
    }));
    Fixture { dir, upstream, users: ready["users"].clone(), state, stop: Some(stop), frames }
}

impl Fixture {
    fn key(&self, user: &str) -> String {
        self.users[user]["key"].as_str().unwrap().to_string()
    }

    fn link(&self, user: &str) -> AgentHandle {
        let (agent, commands) = AgentHandle::channel();
        let (events, _) = mpsc::unbounded_channel();
        tokio::spawn(ragon_chat::agent::run_link(WebTarget { state: self.state.clone(), ragon: None, key: Some(self.key(user)) }, commands, events));
        agent
    }

    fn accepts(&self, key: &str) -> bool {
        let out = python().arg(helper()).arg("probe").arg(self.dir.join("accounts")).arg(key).output().unwrap();
        assert!(out.status.success(), "probe failed: {}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["ok"] == true
    }
}

async fn next_frame(fx: &mut Fixture) -> (Value, mpsc::UnboundedSender<Value>) {
    tokio::time::timeout(Duration::from_secs(20), fx.frames.recv()).await.expect("the app-server heard nothing").unwrap()
}

/// The bridge's other calls open to a binding key of the account that owns the home, and to nothing
/// else: a made-up key is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_binding_key_of_the_homes_account_opens_the_bridge_calls_and_a_made_up_key_opens_nothing() {
    if !enabled() {
        return;
    }
    let fx = fixture("keys", "alice").await;
    assert!(fx.accepts(&fx.key("alice")), "the accounts service minted a key it accepts");
    let alice = fx.link("alice");
    let settings = alice.web_request("GET", "/api/chat/settings", None).await;
    assert!(settings.is_ok(), "alice's binding key is refused by the web server she owns: {settings:?}");
    let (forged, commands) = AgentHandle::channel();
    let (events, _) = mpsc::unbounded_channel();
    tokio::spawn(ragon_chat::agent::run_link(WebTarget { state: fx.state.clone(), ragon: None, key: Some("sk-ragon-not-a-key".into()) }, commands, events));
    assert!(forged.web_request("GET", "/api/chat/settings", None).await.is_err(), "a key no account minted opens the bridge calls");
}

/// A message from the bound chat becomes a turn: the hub signs in with the binding key, the web
/// server verifies it with the accounts service, and the app-server gets `thread/start` and
/// `turn/start` with the chat's text.
#[tokio::test(flavor = "multi_thread")]
async fn a_bound_chats_message_becomes_a_turn_on_the_account_it_is_bound_to() {
    if !enabled() {
        return;
    }
    let mut fx = fixture("turn", "alice").await;
    let home = fx.dir.join("chat");
    std::fs::create_dir_all(&home).unwrap();
    let mut bindings = Bindings::default();
    bindings.bind("telegram", "7", Binding { username: "alice".into(), key: fx.key("alice"), chat: "telegram:7".into() });
    bindings.save(&home).unwrap();
    let (owner, owner_commands) = AgentHandle::channel();
    let state = fx.state.clone();
    // The hub's own link is the owner's (`ragon chat` runs it with the loopback device cookie).
    let (owner_events, _owner_events_rx) = mpsc::unbounded_channel();
    tokio::spawn(ragon_chat::agent::run_link(WebTarget { state: state.clone(), ragon: None, key: None }, owner_commands, owner_events));
    // As `ragon chat` wires it (cli.rs): every per-binding link reports into the hub's own events.
    let (events, events_rx) = mpsc::unbounded_channel::<Value>();
    let user_events = events.clone();
    let mut hub = Hub::new(HubConfig::new(home), owner, Box::new(|| false))
        .with_owner_account(Box::new(|| Some("alice".to_string())))
        .with_user_links(Box::new(move |key| {
            let (agent, commands) = AgentHandle::channel();
            tokio::spawn(ragon_chat::agent::run_link(WebTarget { state: state.clone(), ragon: None, key: Some(key.to_string()) }, commands, user_events.clone()));
            agent
        }));
    let (out_tx, mut out) = mpsc::unbounded_channel();
    tokio::spawn(async move { while let Some(line) = out.recv().await { eprintln!("hub said: {line:?}"); } });
    hub.add_adapter("telegram", out_tx);
    let (inbound, inbound_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events_rx));
    let _keep = events;
    // The link signs in first and the hub takes its `connected` (link.rs: a message taken before it
    // would resume the thread it has just started).
    tokio::time::sleep(Duration::from_secs(3)).await;
    inbound.send(Inbound::Text { chat: "telegram:7".into(), text: "Clean the build folder".into() }).unwrap();
    let (frame, reply) = next_frame(&mut fx).await;
    assert_eq!(frame["method"], "thread/start");
    reply.send(json!({ "id": frame["id"], "result": { "thread": { "id": "thr-1" } } })).unwrap();
    let (frame, reply) = next_frame(&mut fx).await;
    assert_eq!(frame["method"], "thread/name/set");
    reply.send(json!({ "id": frame["id"], "result": {} })).unwrap();
    let (frame, _) = next_frame(&mut fx).await;
    assert_eq!(frame["method"], "turn/start");
    assert_eq!(frame["params"]["input"][0]["text"], "Clean the build folder");
}

/// Another account's binding key (minted by the real accounts service) must be told it is refused:
/// `ragon chat` reads a 403 on the socket as "this `ragon web` serves another account", tells the hub
/// once and stops retrying; its chat gets the one-a-day notice. The real web server answers such a
/// key on `/ws` with the same 401 as no key (AUTH §14.6, auth_login.rs pins it), so the link never
/// sees a 403 and retries every second.
#[tokio::test(flavor = "multi_thread")]
async fn another_accounts_binding_key_is_told_it_is_refused_not_retried_as_unreachable() {
    if !enabled() {
        return;
    }
    let fx = fixture("other", "alice").await;
    let bob = fx.link("bob");
    let refused = tokio::time::timeout(Duration::from_secs(20), bob.web_request("GET", "/api/chat/settings", None)).await.expect("bob's request never answered").unwrap_err();
    assert!(refused.contains(FORBIDDEN_ERROR), "bob's key on alice's home: {refused}");
}
