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

use ragon_chat::bindings::KINDS;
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
    // The repository root, unless RAGON_TEST_PYTHONPATH names the checkout holding `dreamference`.
    // Inside the repository the default root holds it; in the Codex export it does not, and then
    // the installed one serves (a named root is checked by the script).
    let named = std::env::var_os("RAGON_TEST_PYTHONPATH").map(PathBuf::from);
    let default_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = named.clone().or_else(|| default_root.join("dreamference").is_dir().then_some(default_root));
    let home = std::env::temp_dir().join(format!("ragon-live-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let python = std::env::var("RAGON_TEST_PYTHON").unwrap_or_else(|_| "python3".into());
    let mut child = Command::new(python)
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/support/serve_accounts.py"))
        .arg(home.join("accounts"))
        .arg(root.as_deref().map_or(String::new(), |r| r.display().to_string()))
        .env("PYTHONPATH", root.unwrap_or_default())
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
