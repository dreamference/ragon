//! `ragon-signal` against the real `ragon web` and the real accounts service.
//!
//! The shipped bridge daemon (`ragon_signal::serve::serve`) runs bound to the account the shipped
//! accounts service minted a binding key for, and reaches the shipped web server on loopback with
//! that key. Only signal-cli (the Signal network's client, which needs a phone number) and the
//! model's app-server socket are stand-ins. A message from the owner's number becomes a turn, and
//! the answer goes back through signal-cli; a made-up key gets nothing.
//!
//! Gated like `real_web.rs`: `RAGON_E2E_MESSENGERS=1`.

mod real;

use std::path::PathBuf;
use std::time::Duration;

use ragon_signal::bridge::Delivery;
use ragon_signal::gate::Mode;
use ragon_signal::gate::Owner;
use ragon_signal::state::AccountBinding;
use ragon_signal::state::Config;
use real::Fixture;
use real::enabled;
use real::fixture;
use serde_json::Value;
use serde_json::json;

const SIGNAL_CLI: &str = include_str!("../../signal/tests/support/signal_cli.py");

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

/// Starts the bridge in `fx`'s directory with `key` as its account binding, and a signal-cli that
/// receives one message from the owner.
fn start_bridge(fx: &Fixture, key: &str) -> (PathBuf, tokio::task::JoinHandle<Result<(), String>>) {
    let dir = fx.dir.join("signal");
    let state = dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let log = dir.join("signal-cli.log");
    let messages = vec![json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"owner","sourceDevice":1,"timestamp":now_ms(),"dataMessage":{"message":"what is 2+2?"}}}})];
    let script = dir.join("signal_cli.py");
    std::fs::write(&script, SIGNAL_CLI).unwrap();
    let python = std::env::var("RAGON_PYTHON").unwrap_or_else(|_| "python3".into());
    Config {
        mode: Mode::Dedicated,
        account: "+15550000".to_string(),
        own_uuid: Some("bridge".to_string()),
        owner: Some(Owner { aci: "owner".to_string(), fingerprint: "fp-owner".to_string() }),
        binding: None,
        port: fx.port,
        node: "test-node".to_string(),
        signal_cli: python.into(),
        signal_cli_args: vec!["-X".into(), "utf8".into(), "-u".into(), script.to_string_lossy().into_owned(), log.to_string_lossy().into_owned(), serde_json::to_string(&messages).unwrap(), "true".into()],
        signal_cli_env: vec![],
        signal_cli_version: "0.14.9".to_string(),
        vision: false,
        instance: None,
        user: None,
        delivery: Delivery::Edit,
    }
    .save(&state)
    .unwrap();
    // A cookie the web server never issued: the bridge may fall back to it, and the server refuses it.
    ragon_signal::state::save_cookie(&state, "ragon_device=never-issued").unwrap();
    ragon_signal::state::save_binding(&state, &AccountBinding { username: "alice".into(), key: key.into(), identity: "+15550000".into() }).unwrap();
    let daemon = {
        let (state, runtime) = (state.clone(), dir.join("run"));
        tokio::spawn(async move {
            ragon_signal::serve::serve(&state, Some(&runtime)).await.map_err(|err| format!("{err:?}"))
        })
    };
    (log, daemon)
}

fn sends(log: &PathBuf) -> Vec<Value> {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    text.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()).filter(|v| v["method"] == "send").collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owners_signal_message_becomes_a_turn_on_the_bound_account_and_the_answer_comes_back() {
    if !enabled() {
        return;
    }
    let mut fx = fixture("signal", "alice").await;
    let key = fx.key("alice");
    let (log, daemon) = start_bridge(&fx, &key);
    // The model's side: start the thread, accept its name, play one turn.
    let mut turned = false;
    for _ in 0..12 {
        let (frame, reply) = real::next_frame(&mut fx).await;
        let result = match frame["method"].as_str() {
            Some("thread/start") => json!({ "thread": { "id": "th-1" } }),
            Some("turn/start") => {
                assert_eq!(frame["params"]["input"][0]["text"], "what is 2+2?");
                turned = true;
                json!({ "turn": { "id": "tu-1" } })
            }
            _ => json!({}),
        };
        reply.send(json!({ "id": frame["id"], "result": result })).unwrap();
        if turned {
            for payload in [
                json!({ "method": "turn/started", "params": { "threadId": "th-1", "turn": { "id": "tu-1" } } }),
                json!({ "method": "item/agentMessage/delta", "params": { "threadId": "th-1", "delta": "The answer is " } }),
                json!({ "method": "item/agentMessage/delta", "params": { "threadId": "th-1", "delta": "**4**." } }),
                json!({ "method": "turn/completed", "params": { "threadId": "th-1", "turn": { "status": "completed" } } }),
            ] {
                reply.send(payload).unwrap();
            }
            break;
        }
    }
    assert!(turned, "no turn/start reached the app-server");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !std::fs::read_to_string(&log).unwrap_or_default().contains("The answer is 4.") {
        assert!(tokio::time::Instant::now() < deadline, "the answer never reached signal-cli: {:?}", sends(&log));
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    daemon.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_made_up_binding_key_gets_the_owner_no_turn() {
    if !enabled() {
        return;
    }
    let mut fx = fixture("signal-forged", "alice").await;
    let (log, daemon) = start_bridge(&fx, "sk-ragon-not-a-key");
    let heard = tokio::time::timeout(Duration::from_secs(12), fx.frames.recv()).await;
    assert!(heard.is_err(), "the app-server heard {:?} from a bridge with a made-up key", heard.ok().flatten().map(|(f, _)| f["method"].clone()));
    // Evidence that the bridge ran and was refused, not that it died or never saw the message: the
    // daemon is still serving, signal-cli received its requests (so the owner's message was
    // handled), and the same web server answers a made-up key with its 403 refusal.
    assert!(!daemon.is_finished(), "the bridge daemon exited before it processed the message: {:?}", daemon.await);
    let log_text = std::fs::read_to_string(&log).expect("signal-cli never received a request: the bridge did not run");
    assert!(!log_text.trim().is_empty(), "signal-cli received nothing from the bridge");
    assert!(!log_text.contains("The answer is"), "an answer went out");
    let (forged, commands) = ragon_chat::agent::AgentHandle::channel();
    let (events, _events) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(ragon_chat::agent::run_link(ragon_chat::agent::WebTarget { state: fx.state.clone(), ragon: None, key: Some("sk-ragon-not-a-key".into()) }, commands, events));
    let refused = forged.web_request("GET", "/api/chat/settings", None).await;
    assert!(refused.is_err(), "the web server accepted the made-up key: {refused:?}");
    daemon.abort();
}
