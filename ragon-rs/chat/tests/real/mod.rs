//! The shared fixture of the messengers' real end-to-end tests: the shipped accounts service and the
//! shipped web server on loopback (see `real_web.rs`).
#![allow(dead_code)]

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
use ragon_chat::agent::WebTarget;
use ragon_web_server::app_server::Launch;
use ragon_web_server::auth;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

pub fn enabled() -> bool {
    let on = |name: &str| std::env::var(name).is_ok_and(|v| v == "1");
    if on("RAGON_E2E_MESSENGERS") {
        return true;
    }
    assert!(!on("RAGON_RELEASE_GATE"), "RAGON_RELEASE_GATE=1 but RAGON_E2E_MESSENGERS=1 is not set: this test would report ok unrun");
    eprintln!("skipped: RAGON_E2E_MESSENGERS=1 is not set");
    false
}

pub fn repo() -> PathBuf {
    std::env::var_os("RAGON_REPO_ROOT").map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(".."), PathBuf::from)
}

pub fn helper() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("real").join("accounts_upstream.py")
}

pub fn python() -> Command {
    let mut command = Command::new(std::env::var("RAGON_PYTHON").unwrap_or_else(|_| "python3".into()));
    command.env("PYTHONPATH", repo());
    command
}

pub struct Fixture {
    pub dir: PathBuf,
    pub upstream: Child,
    pub users: Value,
    pub state: PathBuf,
    pub port: u16,
    pub stop: Option<tokio::sync::oneshot::Sender<()>>,
    pub frames: mpsc::UnboundedReceiver<(Value, mpsc::UnboundedSender<Value>)>,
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

pub fn fake_ragon(dir: &Path) -> PathBuf {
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
pub async fn app_server(socket: &Path) -> mpsc::UnboundedReceiver<(Value, mpsc::UnboundedSender<Value>)> {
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
pub async fn fixture(tag: &str, serving: &str) -> Fixture {
    fixture_with(tag, serving, None).await
}

/// As [`fixture`]; `front` is the HTTPS name of the Mini App's front (`[chat] telegram_mini_app_url`
/// in the node's configuration file), which the web server then serves launch pairing on.
pub async fn fixture_with(tag: &str, serving: &str, front: Option<&str>) -> Fixture {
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
    let user_config = front.map(|front| {
        let path = dir.join("config.toml");
        std::fs::write(&path, format!("[chat]\ntelegram_mini_app_url = \"https://{front}/\"\n")).unwrap();
        path
    });
    let config = Config {
        user_config,
        public_names: front.map(str::to_string).into_iter().collect(),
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
    Fixture { dir, upstream, users: ready["users"].clone(), state, port, stop: Some(stop), frames }
}

impl Fixture {
    pub fn key(&self, user: &str) -> String {
        self.users[user]["key"].as_str().unwrap().to_string()
    }

    pub fn link(&self, user: &str) -> AgentHandle {
        let (agent, commands) = AgentHandle::channel();
        let (events, _) = mpsc::unbounded_channel();
        tokio::spawn(ragon_chat::agent::run_link(WebTarget { state: self.state.clone(), ragon: None, key: Some(self.key(user)) }, commands, events));
        agent
    }

    pub fn accepts(&self, key: &str) -> bool {
        let out = python().arg(helper()).arg("probe").arg(self.dir.join("accounts")).arg(key).output().unwrap();
        assert!(out.status.success(), "probe failed: {}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["ok"] == true
    }
}

pub async fn next_frame(fx: &mut Fixture) -> (Value, mpsc::UnboundedSender<Value>) {
    tokio::time::timeout(Duration::from_secs(20), fx.frames.recv()).await.expect("the app-server heard nothing").unwrap()
}
