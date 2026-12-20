//! Audit row 126: a pairing code is minted by the real Python `AccountsOauth` (`POST
//! /ragon/v1/bindings`, as `ragon pair <kind>` does), redeemed by `ragon_chat::bindings::pair`, and
//! the key it returns drives `sessions` and `revoke` (`/sessions`, `/sessions revoke 1`) against the
//! same server. A renamed JSON key, a status code or a chat kind that drifts on either side fails here.

use std::io::BufRead;
use std::io::BufReader;
use std::path::PathBuf;
use std::process::Child;
use std::process::Command;
use std::process::Stdio;

use std::time::Duration;

use ragon_chat::agent::AgentHandle;
use ragon_chat::bindings::Bindings;
use ragon_chat::bindings::KINDS;
use ragon_chat::hub::Hub;
use ragon_chat::hub::HubConfig;
use ragon_chat::hub::Inbound;
use ragon_chat::hub::Outbound;
use tokio::sync::mpsc;
use ragon_chat::bindings::Primary;
use ragon_chat::bindings::Refused;
use ragon_chat::bindings::pair;
use ragon_chat::bindings::write_primary;
use serde_json::Value;
use serde_json::json;

struct Server {
    child: Child,
    gate: String,
    user_key: String,
    service_key: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(tag: &str) -> (Server, PathBuf, PathBuf) {
    // The checkout holding `dreamference`: named by RAGON_TEST_PYTHONPATH (the workflows and the
    // Codex export do), else this repository when the test runs inside it. No third way.
    let default_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = std::env::var_os("RAGON_TEST_PYTHONPATH").map_or(default_root, PathBuf::from);
    assert!(root.join("dreamference").is_dir(), "set RAGON_TEST_PYTHONPATH to the checkout that holds `dreamference` (not {})", root.display());
    let home = std::env::temp_dir().join(format!("ragon-live-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let python = std::env::var("RAGON_TEST_PYTHON").unwrap_or_else(|_| if cfg!(windows) { "python".into() } else { "python3".into() });
    let mut child = Command::new(python)
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/support/serve_accounts.py"))
        .arg(home.join("accounts"))
        .arg(&root)
        .env("PYTHONPATH", &root)
        .stdout(Stdio::piped())
        .spawn()
        .expect("python3 must start the real accounts server");
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let said: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("the accounts server said {line:?}"));
    let text = |name: &str| said[name].as_str().unwrap().to_string();
    let server = Server { child, gate: text("gate"), user_key: text("user_key"), service_key: text("service_key") };
    let dir = home.join(".ragon").join("chat");
    std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
    std::fs::write(home.join(".config/dreamference/service-key"), format!("{}\n", server.service_key)).unwrap();
    write_primary(&dir, &server.gate, "node-one", None).unwrap();
    (server, home, dir)
}

async fn mint(server: &Server, kind: &str) -> String {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let response = client
        .post(format!("{}/ragon/v1/bindings", server.gate))
        .bearer_auth(&server.user_key)
        .json(&json!({ "chat_kind": kind }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200, "minting a {kind} code");
    let body: Value = response.json().await.unwrap();
    body["code"].as_str().expect("the primary answers a `code`").to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_minted_code_redeems_and_the_key_lists_and_revokes_its_binding_for_every_chat_kind() {
    let (server, home, dir) = start("kinds");
    // Every kind either side knows: the bridge's list, the primary's `signal`, and (by minting
    // against the primary) a kind only one side lists fails here.
    let kinds: Vec<&str> = KINDS.iter().copied().chain(["signal"]).collect();
    for (n, kind) in kinds.into_iter().enumerate() {
        let identity = format!("id-{n}");
        let code = mint(&server, kind).await;
        let primary = Primary::load(&dir, &home).unwrap();
        // Kakao's `pair` needs the bot's own setup (`KakaoConfig`); its redeem is the same call.
        let redeemed = if kind == "kakao" {
            primary.redeem(&code, kind, &identity).await.unwrap_or_else(|e| panic!("{kind}: {e:?}"))
        } else {
            let (redeemed, line) = pair(&dir, &home, kind, &code, &identity, &format!("{kind}:{identity}")).await.unwrap_or_else(|e| panic!("{kind}: {e:?}"));
            assert_eq!(line, "Paired to ada on node-one");
            redeemed
        };
        assert_eq!(redeemed.username, "ada", "{kind}");
        let sessions = primary.sessions(&redeemed.key).await.unwrap();
        let (id, listed_kind, listed_identity) = sessions.iter().find(|s| s.2 == identity).unwrap_or_else(|| panic!("{kind}: not listed in {sessions:?}")).clone();
        assert_eq!((listed_kind.as_str(), listed_identity.as_str()), (kind, identity.as_str()));
        // A used code is spent.
        assert!(matches!(primary.redeem(&code, kind, &identity).await, Err(Refused::Invalid)), "{kind}: a code worked twice");
        primary.revoke(&redeemed.key, &id).await.unwrap();
        assert!(primary.sessions(&redeemed.key).await.is_err(), "{kind}: the revoked binding's key still works");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_for_another_kind_or_a_wrong_code_is_invalid_not_unreachable() {
    let (server, home, dir) = start("refused");
    let code = mint(&server, "telegram").await;
    assert!(matches!(pair(&dir, &home, "discord", &code, "9", "x").await, Err(Refused::Invalid)));
    assert!(matches!(pair(&dir, &home, "telegram", "ZZZZZZ", "9", "x").await, Err(Refused::Invalid)));
    assert!(pair(&dir, &home, "telegram", &code, "9", "telegram:9").await.is_ok(), "the right kind still redeems");
}

fn say(chat: &str, text: &str) -> Inbound {
    Inbound::Text { chat: chat.to_string(), text: text.to_string() }
}

async fn next_notice(rx: &mut mpsc::UnboundedReceiver<Outbound>) -> String {
    loop {
        match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("the hub answered") {
            Some(Outbound::Notice { text, .. }) => return text,
            Some(_) => {}
            None => panic!("the hub closed"),
        }
    }
}

/// `/whoami`, `/sessions` and `/sessions revoke 1` typed into a hub whose binding `pair` just saved,
/// against the real server: the numbering the user sees is the server's order, and revoking session
/// 1 kills that binding's key there.
#[tokio::test(flavor = "multi_thread")]
async fn the_chat_commands_show_and_revoke_the_sessions_the_server_holds() {
    let (server, home, dir) = start("commands");
    let mut keys = Vec::new();
    for (kind, identity, chat) in [("telegram", "7", "telegram:7"), ("matrix", "@b:x", "matrix:!b:x")] {
        let code = mint(&server, kind).await;
        let (redeemed, _) = pair(&dir, &home, kind, &code, identity, chat).await.unwrap();
        keys.push(redeemed.key);
    }
    let (owner, _owner_rx) = AgentHandle::channel();
    let mut config = HubConfig::new(dir.clone());
    config.draft_interval = Duration::from_millis(10);
    let hub = Hub::new(config, owner, Box::new(|| false)).with_user_links(Box::new(|_| AgentHandle::channel().0));
    let mut hub = hub;
    let (tg_tx, mut telegram) = mpsc::unbounded_channel();
    let (mx_tx, _matrix) = mpsc::unbounded_channel();
    hub.add_adapter("telegram", tg_tx);
    hub.add_adapter("matrix", mx_tx);
    let (inbound, inbound_rx) = mpsc::unbounded_channel();
    let (_events, events_rx) = mpsc::unbounded_channel();
    tokio::spawn(hub.run(inbound_rx, events_rx));

    inbound.send(say("telegram:7", "/whoami")).unwrap();
    assert_eq!(next_notice(&mut telegram).await, "Paired to ada on node-one");
    inbound.send(say("telegram:7", "/sessions")).unwrap();
    let listing = next_notice(&mut telegram).await;
    // The server lists the newest first, and that is the number the user types.
    assert!(listing.contains("1. matrix @b:x"), "{listing}");
    assert!(listing.contains("2. telegram 7"), "{listing}");
    inbound.send(say("telegram:7", "/sessions revoke 1")).unwrap();
    assert_eq!(next_notice(&mut telegram).await, "Revoked the matrix session.");
    let primary = Primary::load(&dir, &home).unwrap();
    assert!(primary.sessions(&keys[1]).await.is_err(), "session 1's key still works on the server");
    let left = primary.sessions(&keys[0]).await.unwrap();
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(Bindings::load(&dir).get("matrix", "@b:x").is_none(), "the revoked chat is still bound here");
}
