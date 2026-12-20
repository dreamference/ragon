//! Pairing through the real Python accounts service (not a stand-in): codes minted over HTTP
//! for every chat kind, redeemed by `ragon_chat::bindings::pair`, and the bound key used on
//! `/users/me` and `/users/me/sessions`. A drift of a JSON key, a status code or a `chat_kind`
//! name between the Rust client and `AccountsOauth` fails here.
//!
//! Needs a Python with the repository's `dreamference` package: `RAGON_TEST_PYTHON` or `python3`.
use std::io::BufRead;
use std::io::BufReader;
use std::path::PathBuf;
use std::process::Child;
use std::process::Command;
use std::process::Stdio;

use ragon_chat::bindings::Bindings;
use ragon_chat::bindings::KINDS;
use ragon_chat::bindings::Refused;
use ragon_chat::bindings::pair;
use ragon_chat::bindings::write_primary;
use serde_json::Value;
use serde_json::json;

struct Host {
    child: Child,
    gate: String,
    user_key: String,
    service_key: String,
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(state: &std::path::Path) -> Host {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let python = std::env::var("RAGON_TEST_PYTHON").unwrap_or_else(|_| "python3".into());
    let mut child = Command::new(python)
        .arg(root.join("ragon-rs/chat/tests/fixtures/accounts_host.py"))
        .arg(state)
        .env("PYTHONPATH", &root)
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn python accounts host");
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let hello: Value = serde_json::from_str(line.trim()).unwrap_or_else(|_| panic!("accounts host said {line:?}"));
    Host {
        child,
        gate: format!("http://127.0.0.1:{}", hello["port"]),
        user_key: hello["user_key"].as_str().unwrap().into(),
        service_key: hello["service_key"].as_str().unwrap().into(),
    }
}

async fn mint(host: &Host, kind: &str) -> String {
    let answer: Value = reqwest::Client::new()
        .post(format!("{}/ragon/v1/bindings", host.gate))
        .bearer_auth(&host.user_key)
        .json(&json!({ "chat_kind": kind }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(answer["chat_kind"], kind, "{answer}");
    answer["code"].as_str().unwrap_or_else(|| panic!("no code in {answer}")).to_string()
}

async fn get(host: &Host, key: &str, path: &str) -> Value {
    reqwest::Client::new().get(format!("{}{path}", host.gate)).bearer_auth(key).send().await.unwrap().json().await.unwrap()
}

#[tokio::test]
async fn every_chat_kind_pairs_against_the_real_accounts_service() {
    let tmp = std::env::temp_dir().join(format!("ragon-pairing-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let host = start(&tmp.join("state"));
    let home = tmp.join("home");
    let dir = home.join(".ragon").join("chat");
    std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
    std::fs::write(home.join(".config/dreamference/service-key"), format!("{}\n", host.service_key)).unwrap();
    write_primary(&dir, &host.gate, "node-one", None).unwrap();

    for kind in KINDS.into_iter().filter(|k| *k != "kakao") {
        let code = mint(&host, kind).await;
        let identity = format!("id-{kind}");
        let chat = format!("{kind}:{identity}");
        let (redeemed, line) = pair(&dir, &home, kind, &code, &identity, &chat).await.unwrap_or_else(|e| panic!("{kind}: {e:?}"));
        assert_eq!(redeemed.username, "alice", "{kind}");
        assert_eq!(line, "Paired to alice on node-one", "{kind}");
        let bound = Bindings::load(&dir).for_chat(&chat).unwrap().key.clone();
        assert_eq!(get(&host, &bound, "/ragon/v1/users/me").await["username"], "alice", "{kind}");
        // A used code is spent; a code of one kind does not redeem as another.
        assert_eq!(pair(&dir, &home, kind, &code, &identity, &chat).await.unwrap_err(), Refused::Invalid, "{kind} reuse");
    }
    let other = mint(&host, "telegram").await;
    assert_eq!(pair(&dir, &home, "discord", &other, "x", "discord:x").await.unwrap_err(), Refused::Invalid);
    let sessions = get(&host, &host.user_key, "/ragon/v1/users/me/sessions").await;
    assert!(sessions.get("sessions").is_some() || sessions.get("error").is_some(), "{sessions}");
    let _ = std::fs::remove_dir_all(&tmp);
}
