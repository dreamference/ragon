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

mod real;

use std::time::Duration;

use ragon_chat::agent::AgentHandle;
use ragon_chat::agent::FORBIDDEN_ERROR;
use ragon_chat::agent::WebTarget;
use ragon_chat::bindings::Binding;
use ragon_chat::bindings::Bindings;
use ragon_chat::hub::Hub;
use ragon_chat::hub::HubConfig;
use ragon_chat::hub::Inbound;
use real::enabled;
use real::fixture;
use real::next_frame;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

/// Without `RAGON_E2E_MESSENGERS=1` these tests are skipped and report ok. In a release-gate run
/// (`RAGON_RELEASE_GATE=1`) that is a failure: a test that did not run proves nothing.
#[test]
#[ignore = "bug #6868"]
fn a_release_gate_run_fails_instead_of_skipping() {
    let run = |gate: &str| {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["a_bound_chats_message_becomes_a_turn_on_the_account_it_is_bound_to", "--exact"])
            .env_remove("RAGON_E2E_MESSENGERS")
            .env("RAGON_RELEASE_GATE", gate)
            .output()
            .unwrap()
    };
    let (gated, plain) = (run("1"), run("0"));
    let said = String::from_utf8_lossy(&gated.stdout);
    assert!(!gated.status.success() && said.contains("0 passed; 1 failed"), "{said}");
    assert!(plain.status.success(), "a plain cargo test skips it: {plain:?}");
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

/// Another account's binding key (minted by the real accounts service) is told so by the real web
/// server on `/ws` with a 403 (AUTH §14.6: the bridge stops retrying and tells its chat once), where a
/// made-up key keeps the 401. So the link reports the account is not served here, never success, and
/// the app-server hears nothing from it.
#[tokio::test(flavor = "multi_thread")]
async fn another_accounts_binding_key_is_told_it_is_not_served_here_and_reaches_nothing() {
    if !enabled() {
        return;
    }
    let mut fx = fixture("other", "alice").await;
    let bob = fx.link("bob");
    let refused = tokio::time::timeout(Duration::from_secs(20), bob.web_request("GET", "/api/chat/settings", None)).await.expect("bob's request never answered").unwrap_err();
    assert!(refused.contains(FORBIDDEN_ERROR), "bob's key on alice's home: {refused}");
    assert!(tokio::time::timeout(Duration::from_secs(2), fx.frames.recv()).await.is_err(), "the app-server heard bob's link");
}
