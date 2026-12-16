//! End-to-end supervised `bridge-telegram` tests running in a dedicated test binary so the real
//! inherited `RAGON_AIRGAPPED=1` supervisor flag stays set in the process environment across the
//! full lifecycle (I2 line 36: `"network": "local"` sidecars are not restarted on air-gap changes).
//!
//! Exercises:
//! 1. Startup under `RAGON_AIRGAPPED=1` and both live transitions (`on -> off` and `off -> on`)
//!    while `RAGON_AIRGAPPED=1` remains set in the process environment.
//! 2. Conflicting legacy `telegram.json` token vs machine secret store, user-list editing via
//!    `ragon chat telegram remove`, and secret deletion leaving zero active credentials.
//! 3. Local no-accounts pairing (`/pair <code>`) plus message receive and reply with the bot token
//!    present only in the machine secret store (`<node_dir>/secrets/telegram-bot-token`), and code
//!    preservation if `/pair` arrives while no secret-store token is present.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ragon_chat::{Environment, SupervisedDirs};
use ragon_chat::sidecar::{SidecarOptions, run_with_listener};
use ragon_chat::store::{TelegramConfig, issue_pairing_code, take_pairing_code, write_private};
use ragon_chat::telegram::{Poller, TelegramApi};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct BotStandin {
    calls: Vec<(String, String)>,
    updates: VecDeque<Value>,
    sent_messages: Vec<(i64, String)>,
}

async fn wait_status(client: &reqwest::Client, base: &str, expected: &str) {
    let mut last = String::new();
    for _ in 0..80 {
        let doc: Value = client
            .get(format!("{base}/status"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        last = doc["detail"].as_str().unwrap_or_default().to_string();
        if last == expected {
            return;
        }
        tokio::time::sleep(Duration::from_millis(35)).await;
    }
    panic!("expected /status detail {expected:?}, last was {last:?}");
}

#[tokio::test]
async fn supervised_sidecar_honors_real_airgap_flag_transitions_secret_rotation_and_no_accounts_pairing() {
    // SAFETY: this integration test binary contains only this test, modelling a `"network": "local"`
    // sidecar process launched by the supervisor with `RAGON_AIRGAPPED=1` in its environment.
    unsafe {
        std::env::set_var("RAGON_AIRGAPPED", "1");
    }

    let scratch = Scratch(std::env::temp_dir().join(format!(
        "ragon-tg-sup-e2e-{}",
        std::process::id()
    )));
    let _ = std::fs::remove_dir_all(&scratch.0);
    let node_dir = scratch.0.join("ProgramData/Ragon");
    let data_dir = node_dir.join("bridge-telegram");
    let state_dir = node_dir.join("node");
    let home = scratch.0.join("service-home");
    let codex_home = home.join(".ragon");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();

    // Verify `AirgapWatch` booted with real `RAGON_AIRGAPPED=1` and no `config.toml` yet:
    // starts paused, unpauses on `off`, and re-pauses on `on` while `RAGON_AIRGAPPED=1` stays set.
    let node_cfg = node_dir.join("config.toml");
    let bare_watch = ragon_chat::sidecar::AirgapWatch::new(Some(&node_dir), &home);
    assert!(bare_watch.is_airgapped(), "RAGON_AIRGAPPED=1 without config.toml must start paused");
    std::fs::write(&node_cfg, "ragon_airgapped = \"off\"\n").unwrap();
    assert!(!bare_watch.is_airgapped(), "live off must lift inherited RAGON_AIRGAPPED=1");
    std::fs::write(&node_cfg, "ragon_airgapped = \"on\"\n").unwrap();
    assert!(bare_watch.is_airgapped(), "live on must re-pause");

    // Now leave `ragon_airgapped = "on"` in `config.toml` AND `RAGON_AIRGAPPED=1` in the process
    // environment before booting the supervised sidecar (matching how `WinNode` boots air-gapped).
    // Also verify that if `/pair <code>` reaches a supervised no-accounts poller when no machine
    // secret-store token exists, the local pairing code is NOT silently consumed/lost.
    let preserved_code = issue_pairing_code(&data_dir).unwrap();
    let (dummy_tx, _dummy_rx) = mpsc::unbounded_channel();
    let mut unconfigured_poller = Poller::new(
        TelegramApi::new("http://127.0.0.1:9", "000:unused"),
        data_dir.clone(),
        dummy_tx,
    )
    .with_accounts(false)
    .with_supervised(vec![node_dir.clone()], home.clone())
    .with_secret_roots(vec![node_dir.clone(), home.clone()]);
    unconfigured_poller
        .handle(&json!({
            "update_id": 1,
            "message": {
                "message_id": 1,
                "chat": { "id": 5150, "type": "private" },
                "from": { "id": 5150 },
                "text": format!("/pair {preserved_code}"),
            }
        }))
        .await;
    assert!(
        take_pairing_code(&data_dir, &preserved_code),
        "pairing code must not be consumed when secret-store token is missing"
    );

    // Seed a conflicting legacy token in `telegram.json` plus a current token ONLY in the machine
    // secret store (`ProgramData\Ragon\secrets\telegram-bot-token`).
    write_private(
        &TelegramConfig::path(&data_dir),
        r#"{"token":"111:legacy-json-token","consented":55,"users":[909]}"#,
    )
    .unwrap();
    let secret_path = node_dir.join("secrets/telegram-bot-token");
    write_private(&secret_path, "222:machine-secret-token\n").unwrap();

    let state = Arc::new(Mutex::new(BotStandin::default()));
    let state_for_srv = state.clone();
    let bot_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bot_root = format!("http://127.0.0.1:{}", bot_listener.local_addr().unwrap().port());
    let bot_srv = tokio::spawn(async move {
        let app = axum::Router::new().route(
            "/{bot}/{method}",
            axum::routing::post(
                move |axum::extract::Path((bot, method)): axum::extract::Path<(String, String)>,
                      axum::Json(body): axum::Json<Value>| {
                    let st = state_for_srv.clone();
                    async move {
                        st.lock()
                            .unwrap()
                            .calls
                            .push((bot.clone(), method.clone()));
                        match method.as_str() {
                            "getMe" => axum::Json(json!({
                                "ok": true,
                                "result": { "id": 7, "is_bot": true, "username": "win_node_bot" }
                            })),
                            "getUpdates" => {
                                let next = st.lock().unwrap().updates.pop_front();
                                if let Some(upd) = next {
                                    axum::Json(json!({ "ok": true, "result": [upd] }))
                                } else {
                                    tokio::time::sleep(Duration::from_millis(60)).await;
                                    axum::Json(json!({ "ok": true, "result": [] }))
                                }
                            }
                            "sendMessage" => {
                                let chat_id = body["chat_id"].as_i64().unwrap_or_default();
                                let text = body["text"].as_str().unwrap_or_default().to_string();
                                st.lock().unwrap().sent_messages.push((chat_id, text));
                                axum::Json(json!({ "ok": true, "result": { "message_id": 1 } }))
                            }
                            _ => axum::Json(json!({ "ok": true, "result": true })),
                        }
                    }
                },
            ),
        );
        let _ = axum::serve(bot_listener, app).await;
    });

    let sidecar_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = sidecar_listener.local_addr().unwrap().port();
    let env = Environment {
        codex_home,
        home: home.clone(),
        ragon: scratch.0.join("ragon.exe"),
        accounts: Some(false),
    };
    let dirs = SupervisedDirs {
        chat_dir: Some(data_dir.clone()),
        node_dir: Some(node_dir.clone()),
        state_dir: Some(state_dir.clone()),
    };
    let opts = SidecarOptions {
        port,
        data_dir: Some(data_dir.clone()),
        state_dir: Some(state_dir),
        web_state: Some(scratch.0.join("web-state")),
        api_root: bot_root,
        poll_interval: Duration::from_millis(25),
    };
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let sidecar = tokio::spawn(run_with_listener(
        sidecar_listener,
        opts,
        env.clone(),
        dirs.clone(),
        async move {
            let _ = stop_rx.await;
        },
    ));

    let client = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{port}");

    // 1. Booted under real `RAGON_AIRGAPPED=1` + `ragon_airgapped = "on"`: paused, zero Bot API traffic.
    let health: Value = client
        .get(format!("{base}/healthz"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health, json!({ "ok": true }));
    wait_status(&client, &base, "paused (air-gapped)").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        state.lock().unwrap().calls.is_empty(),
        "must not contact Bot API while booted with RAGON_AIRGAPPED=1"
    );

    // 2. Transition 1 (`on -> off`) while `RAGON_AIRGAPPED=1` stays set in the process environment.
    std::fs::write(&node_cfg, "ragon_airgapped = \"off\"\n").unwrap();
    assert_eq!(std::env::var("RAGON_AIRGAPPED").unwrap(), "1");
    wait_status(
        &client,
        &base,
        "on (less private), @win_node_bot, 1 paired user(s)",
    )
    .await;
    {
        let calls = &state.lock().unwrap().calls;
        assert!(!calls.is_empty());
        assert!(
            calls.iter().all(|(bot, _)| bot == "bot222:machine-secret-token"),
            "conflicting legacy JSON token must never override the secret store: {calls:?}"
        );
    }

    // 3. Transition 2 (`off -> on`) while running: pauses polling and stops outbound Bot API calls.
    std::fs::write(&node_cfg, "ragon_airgapped = \"on\"\n").unwrap();
    wait_status(&client, &base, "paused (air-gapped)").await;
    tokio::time::sleep(Duration::from_millis(90)).await;
    let calls_at_pause = state.lock().unwrap().calls.len();
    tokio::time::sleep(Duration::from_millis(140)).await;
    assert_eq!(
        state.lock().unwrap().calls.len(),
        calls_at_pause,
        "no new Bot API requests may leave while re-paused"
    );

    // 4. Lift air-gap again (`on -> off`), remove user 909 through real `run_cli`, verify
    // `telegram.json` keeps only metadata (no token!), then pair user 4242 locally and send/receive!
    std::fs::write(&node_cfg, "ragon_airgapped = \"off\"\n").unwrap();
    wait_status(
        &client,
        &base,
        "on (less private), @win_node_bot, 1 paired user(s)",
    )
    .await;

    assert_eq!(
        ragon_chat::run_cli_supervised(
            &["telegram".into(), "remove".into(), "909".into()],
            env.clone(),
            dirs,
        )
        .await,
        0
    );
    let after_remove: Value =
        serde_json::from_str(&std::fs::read_to_string(TelegramConfig::path(&data_dir)).unwrap())
            .unwrap();
    assert_eq!(after_remove, json!({ "consented": 55, "users": [] }));
    assert!(after_remove.get("token").is_none());
    wait_status(
        &client,
        &base,
        "on (less private), @win_node_bot, 0 paired user(s)",
    )
    .await;

    // Issue a local pairing code and pair user 4242 with token ONLY in `node_dir/secrets/telegram-bot-token`.
    let code = issue_pairing_code(&data_dir).unwrap();
    state.lock().unwrap().updates.push_back(json!({
        "update_id": 10,
        "message": {
            "message_id": 10,
            "chat": { "id": 4242, "type": "private" },
            "from": { "id": 4242 },
            "text": format!("/pair {code}"),
        }
    }));
    wait_status(
        &client,
        &base,
        "on (less private), @win_node_bot, 1 paired user(s)",
    )
    .await;
    let after_pair: Value =
        serde_json::from_str(&std::fs::read_to_string(TelegramConfig::path(&data_dir)).unwrap())
            .unwrap();
    assert_eq!(after_pair, json!({ "consented": 55, "users": [4242] }));
    assert!(after_pair.get("token").is_none());

    // Newly paired user 4242 sends `/help` -> accepted by Poller, processed by Hub, answered via Renderer!
    state.lock().unwrap().updates.push_back(json!({
        "update_id": 11,
        "message": {
            "message_id": 11,
            "chat": { "id": 4242, "type": "private" },
            "from": { "id": 4242 },
            "text": "/help",
        }
    }));
    let mut got_pair_ack = false;
    let mut got_help_reply = false;
    for _ in 0..80 {
        {
            let sent = &state.lock().unwrap().sent_messages;
            got_pair_ack = sent
                .iter()
                .any(|(cid, text)| *cid == 4242 && text.starts_with("Paired. Send a message to start."));
            got_help_reply = sent
                .iter()
                .any(|(cid, text)| *cid == 4242 && !text.starts_with("Paired.") && text.contains("/new"));
        }
        if got_pair_ack && got_help_reply {
            break;
        }
        tokio::time::sleep(Duration::from_millis(35)).await;
    }
    assert!(got_pair_ack, "expected pairing confirmation message");
    assert!(got_help_reply, "expected Hub/Renderer reply to paired user's message");

    // 5. Delete the secret-store token (even after re-injecting a legacy JSON token to confirm it
    // cannot resurrect the session): sidecar stops polling and reports `"off"`.
    write_private(
        &TelegramConfig::path(&data_dir),
        r#"{"token":"111:legacy-json-token","consented":55,"users":[4242]}"#,
    )
    .unwrap();
    std::fs::remove_file(&secret_path).unwrap();
    wait_status(&client, &base, "off").await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let calls_after_delete = state.lock().unwrap().calls.len();
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(state.lock().unwrap().calls.len(), calls_after_delete);

    let _ = stop_tx.send(());
    assert_eq!(sidecar.await.unwrap(), 0);
    bot_srv.abort();
}
