//! The Signal bridge's client of `ragon web`, run against the real thing: `ragon_signal::agent`'s
//! pairing, upload, settings, conversation store, file list and `/ws` probe go over HTTP and a
//! WebSocket to a real `ragon-web-server` on loopback (real `Origin` checks, device cookie and
//! `/pair` code), down to a stand-in app-server on a socket. `ragon-signal`'s own tests run
//! against a hand-written server that enforces none of that.

use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use futures::SinkExt;
use futures::StreamExt;
use ragon_signal::agent;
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

#[tokio::test(flavor = "multi_thread")]
async fn the_signal_bridges_web_client_is_accepted_by_the_real_ragon_web() {
    let scratch = scratch("signal-seam");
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
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));
    // The app-server answers every request of the bridge's handshake.
    tokio::spawn(async move {
        while let Some((frame, reply)) = app_server.recv().await {
            if let Some(id) = frame.get("id").filter(|_| frame.get("method").is_some()) {
                let _ = reply.send(json!({ "id": id, "result": {} }));
            }
        }
    });

    // Pairing over HTTP is gone from ragon web (sign-in ruling A1): neither a wrong code nor the one
    // `issue_pairing_code` made is taken, and no device is left behind. The bridge's credential is
    // the device record this node issues itself, which the real server then accepts.
    assert!(agent::pair(port, "00000000", "signal-bridge").await.is_err(), "a wrong pairing code was accepted");
    let code = auth::issue_pairing_code(&state_dir).unwrap();
    assert!(agent::pair(port, &code, "signal-bridge").await.is_err(), "ragon web paired over HTTP");
    assert!(auth::load_devices(&state_dir).is_empty(), "a refused pairing left a device");
    let (_, token) = auth::add_device(&state_dir, "signal-bridge").unwrap();
    let cookie = format!("ragon_device={token}");

    // The thread the bridge's turns run in: an Ask folder, as `ragon web` makes for a phone's thread.
    let ask_root = server.ask_root();
    let folder = ragon_web_server::ask::new_folder_for(&ask_root, "chat").unwrap();
    ragon_web_server::ask::link_thread(&ask_root, "thr-signal", &folder).unwrap();

    // The settings the bridge reads, and a mutating upload (the real server refuses one without Origin).
    agent::chat_settings(port, &cookie).await.expect("/api/chat/settings");
    let saved = agent::upload(port, &cookie, "thr-signal", "note.txt", false, b"hello from signal")
        .await
        .expect("ragon web refused the bridge's upload");
    assert!(saved.path.ends_with("note.txt"), "{}", saved.path);
    assert_eq!(std::fs::read(&saved.path).unwrap(), b"hello from signal");

    // The conversation store is a bound account's (binding key from the accounts service): a plain
    // device cookie is refused by the real server, both ways. The bound path is the accounts tests'.
    let refused = agent::stored_conversation(port, &cookie).await.expect_err("a device cookie read a bound account's conversation");
    assert_eq!(refused.0, 401, "{refused:?}");
    assert!(agent::store_conversation(port, &cookie, &json!({ "thread": "x" })).await.unwrap_err().contains("401"));

    // The folder listing for files-back answers for the same thread.
    let made = agent::made_files(port, &cookie, "thr-signal", 0).await.expect("/api/ask/files");
    assert!(made.iter().any(|(name, bytes)| name == "note.txt" && *bytes == 17), "{made:?}");
    assert_eq!(agent::made_file(port, &cookie, "thr-signal", "note.txt").await.unwrap(), b"hello from signal");

    // `/ws`: the bridge connects with its cookie and Origin, and the handshake reaches the app-server.
    let probed = agent::probe(port, &cookie, None, Duration::from_secs(20)).await.expect("the /ws probe failed");
    assert!(probed.is_object(), "{probed}");

    // A request with no credential is not the bridge's: the real server refuses it.
    assert!(agent::web_json(port, "ragon_device=forged", "/api/chat/settings", None).await.is_err());

    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}
