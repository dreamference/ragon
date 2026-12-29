//! `/users reset|promote|demote|remove` run for real against the real accounts service (tracker #3634).
//!
//! Gated: `RAGON_E2E_ACCOUNTS_PYTHON` is a Python with the node package's dependencies and
//! `RAGON_E2E_ACCOUNTS_SRC` the checkout that holds `dreamference/`. `tests/users_live_service.py`
//! serves the service from them; the command reads `auth.json` and the issuer as it does in the TUI.

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;
#[path = "support/tls_gate.rs"]
#[allow(dead_code)]
mod tls_gate;

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use base64::Engine;
use ragon_launcher::auth::{self, pin, slash, store};
use serde_json::{Value, json};

fn said(args: &str) -> String {
    slash::command("users", args).join("\n")
}

#[test]
fn users_actions_work_against_the_real_service() {
    let (Ok(python), Ok(src)) = (
        std::env::var("RAGON_E2E_ACCOUNTS_PYTHON"),
        std::env::var("RAGON_E2E_ACCOUNTS_SRC"),
    ) else {
        eprintln!("skipped: RAGON_E2E_ACCOUNTS_PYTHON and RAGON_E2E_ACCOUNTS_SRC are not set");
        return;
    };
    let dir = std::env::temp_dir().join(format!("ragon-users-live-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut service = Command::new(python)
        .arg(format!("{src}/tests/users_live_service.py"))
        .arg(&dir)
        .env("PYTHONPATH", &src)
        .env("HOME", &dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(service.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let up: Value = serde_json::from_str(&line).expect("the service did not start");
    let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(json!({"sub": "alice", "email": "alice", "https://ragon.dev/auth": {"org": "p1"}}).to_string());
    let auth =
        json!({"tokens": {"id_token": format!("h.{claims}.s"), "access_token": up["token"]}});
    let info = json!({"node_id": "p1", "primary_id": "p1", "accounts": true, "follows": null});
    let front = tls_gate::TlsGate::with_info(up["url"].as_str().unwrap(), Some(info.to_string()));
    let primary = store::Primary {
        primary_id: "p1".into(),
        primary_name: "p1".into(),
        authority_sha256: pin::fingerprint(&front.ca_pem),
        machine_sha256: None,
        kind: None,
        generation: None,
        key_mark: None,
    };
    store::replace(&dir, None, primary, &auth, true).unwrap();
    // SAFETY: this file holds one test, so nothing else reads the environment meanwhile.
    unsafe { std::env::set_var("CODEX_HOME", &dir) };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    assert!(runtime.block_on(auth::start(&front.gate, &dir, false)).unwrap());
    let password = up["password"].as_str().unwrap();

    assert_eq!(said("promote bob not-it"), "/users: The password is wrong.");
    assert_eq!(
        said(&format!("promote bob {password}")),
        "bob is now admin."
    );
    assert_eq!(said(&format!("demote bob {password}")), "bob is now user.");
    let reset = said(&format!("reset bob {password}"));
    assert!(reset.starts_with("One-time password for bob"), "{reset}");
    let removed = said(&format!("remove bob {password}"));
    assert!(
        removed.contains("bob") && !removed.starts_with("/users:"),
        "{removed}"
    );
    // The password with its end blanks cut is another one.
    assert_eq!(
        said(&format!("remove me {}", password.trim())),
        "/users: The password is wrong."
    );
    // Accounts whose names a URL would read as the caller, its parent or itself.
    for name in ["me", "..", "."] {
        let removed = said(&format!("remove {name} {password}"));
        assert!(removed.starts_with(name), "{removed}");
        assert!(!removed.starts_with("/users:"), "{removed}");
    }
    let left = slash::command("users", "").join("\n");
    assert!(
        left.contains("alice") && !left.contains("bob") && !left.contains("\"me\""),
        "{left}"
    );

    drop(service.stdin.take());
    service.wait().unwrap();
    std::fs::remove_dir_all(&dir).ok();
}
