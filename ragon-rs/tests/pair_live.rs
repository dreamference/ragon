//! Audit row 126, the launcher leg: `ragon login` and `ragon pair <kind>` (`run_pair`) against the
//! real Python `AccountsOauth`, then the code `ragon pair` printed is redeemed by
//! `ragon_chat::bindings`. The request `run_pair` sends (path, JSON keys, kind names) is checked by
//! the server that answers it, not by a stub.

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use std::io::BufRead;
use std::io::BufReader;
use std::io::Cursor;
use std::path::PathBuf;
use std::process::Child;
use std::process::Command;
use std::process::Stdio;

use ragon_chat::bindings::KINDS;
use ragon_chat::bindings::Primary;
use ragon_launcher::auth::commands;
use ragon_launcher::auth::commands::Io;
use serde_json::Value;

struct Server {
    child: Child,
    gate: String,
    service_key: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(home: &PathBuf) -> Server {
    // The checkout holding `dreamference`: named by RAGON_TEST_PYTHONPATH (the workflows and the
    // Codex export do), else this repository when the test runs inside it. No third way: a test that
    // cannot tell which server code it ran against fails.
    let default_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let root = std::env::var_os("RAGON_TEST_PYTHONPATH").map_or(default_root, PathBuf::from);
    assert!(root.join("dreamference").is_dir(), "set RAGON_TEST_PYTHONPATH to the checkout that holds `dreamference` (not {})", root.display());
    let python = std::env::var("RAGON_TEST_PYTHON").unwrap_or_else(|_| if cfg!(windows) { "python".into() } else { "python3".into() });
    let mut child = Command::new(python)
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("chat/tests/support/serve_accounts.py"))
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
    Server { child, gate: text("gate"), service_key: text("service_key") }
}

#[test]
async fn ragon_pair_mints_a_code_for_every_chat_kind_that_the_chat_crate_redeems() {
    let root = std::env::temp_dir().join(format!("ragon-pair-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (home, profile) = (root.join("codex"), root.join("profile"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(profile.join(".config/dreamference")).unwrap();
    let server = start(&root);
    std::fs::write(profile.join(".config/dreamference/service-key"), format!("{}\n", server.service_key)).unwrap();

    let mut input = Cursor::new(b"pw-ada-123\n".to_vec());
    let mut out = Vec::new();
    {
        let mut io = Io { input: &mut input, out: &mut out, tty: false };
        let args: Vec<String> = ["--username", "ada", "--password-stdin"].map(String::from).to_vec();
        let outcome = commands::run("login", &args, &server.gate, &home, &mut io).await.unwrap();
        assert_eq!(outcome.code, 0, "login: {}", String::from_utf8_lossy(&out));
    }
    for (n, kind) in KINDS.into_iter().enumerate() {
        let mut input = Cursor::new(Vec::new());
        let mut out = Vec::new();
        let outcome = {
            let mut io = Io { input: &mut input, out: &mut out, tty: false };
            commands::run_pair_for_platform(&[kind.to_string()], &server.gate, &home, Some(&profile), &mut io, true).await.unwrap()
        };
        let shown = String::from_utf8(out).unwrap();
        assert_eq!(outcome.code, 0, "{kind}: {shown}");
        let code = shown.lines().find_map(|l| l.strip_prefix(&format!("Pairing code for {kind}: "))).unwrap_or_else(|| panic!("{kind}: no code in {shown}")).trim().to_string();
        let primary = Primary::load(&home.join("chat"), &profile).expect("ragon pair leaves the bridge its primary");
        let identity = format!("id-{n}");
        let redeemed = primary.redeem(&code, kind, &identity).await.unwrap_or_else(|e| panic!("{kind}: {e:?}"));
        assert_eq!(redeemed.username, "ada", "{kind}");
        let listed = primary.sessions(&redeemed.key).await.unwrap();
        assert!(listed.iter().any(|(_, k, i)| (k.as_str(), i.as_str()) == (kind, identity.as_str())), "{kind}: {listed:?}");
    }
    // `ragon pair signal`: it has its own mint, asks the password again, redeems at once and leaves the
    // binding in FILE; that key must be the account's live bridge key on the same server.
    let file = root.join("signal-binding.json");
    let mut input = Cursor::new(b"pw-ada-123\n".to_vec());
    let mut out = Vec::new();
    let outcome = {
        let mut io = Io { input: &mut input, out: &mut out, tty: false };
        let args: Vec<String> = ["signal", "--identity", "+15550100", "--out", file.to_str().unwrap()].map(String::from).to_vec();
        commands::run_pair_for_platform(&args, &server.gate, &home, Some(&profile), &mut io, true).await.unwrap()
    };
    let shown = String::from_utf8(out).unwrap();
    assert_eq!(outcome.code, 0, "signal: {shown}");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).expect("ragon pair signal writes its binding file")).unwrap();
    assert_eq!((saved["username"].as_str(), saved["identity"].as_str()), (Some("ada"), Some("+15550100")));
    let primary = Primary::load(&home.join("chat"), &profile).unwrap();
    let listed = primary.sessions(saved["key"].as_str().expect("the binding file holds the key")).await.unwrap();
    assert!(listed.iter().any(|(_, k, i)| (k.as_str(), i.as_str()) == ("signal", "+15550100")), "signal: {listed:?}");
}
