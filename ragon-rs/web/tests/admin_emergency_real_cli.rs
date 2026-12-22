//! Row 147: the emergency page's backend, `AdminCommand`, against the real `ragon-admin`.
//!
//! `tests/admin_emergency.rs` replaces `AdminCommand` with a backend that returns a fixed value, so
//! a wrong argv or stdin contract between `ragon web` and `ragon-admin node emergency <verb> --json`
//! goes unseen. This runs the shipped `AdminCommand` against the Python CLI of this checkout in a
//! scratch home (no root, no model server): the node is not a secondary there, so `status` answers
//! and the changing verbs refuse with a JSON object, never a crash or silence.
//!
//! Needs `RAGON_ADMIN_PYTHON` (an interpreter with the repository's requirements) and
//! `RAGON_ADMIN_REPO` (the checkout root); the release check sets both. Without them the test
//! returns early, saying so.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use ragon_web_server::admin::emergency::AdminCommand;
use ragon_web_server::admin::emergency::Emergency;
use serde_json::json;

fn wrapper(dir: &std::path::Path) -> Option<PathBuf> {
    let python = std::env::var("RAGON_ADMIN_PYTHON").ok()?;
    let repo = std::env::var("RAGON_ADMIN_REPO").ok()?;
    let script = dir.join("ragon-admin");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nPYTHONPATH='{repo}' exec '{python}' -c 'import sys; from dreamference.cli import main; sys.argv[0] = \"ragon-admin\"; sys.exit(main())' \"$@\"\n"
        ),
    )
    .ok()?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).ok()?;
    Some(script)
}

#[tokio::test]
async fn admin_command_talks_to_the_real_ragon_admin() {
    let dir = tempfile::tempdir().unwrap();
    let Some(executable) = wrapper(dir.path()) else {
        assert!(
            std::env::var_os("GITHUB_ACTIONS").is_none(),
            "the release workflow must set RAGON_ADMIN_PYTHON and RAGON_ADMIN_REPO"
        );
        eprintln!("RAGON_ADMIN_PYTHON / RAGON_ADMIN_REPO not set: real CLI test not run");
        return;
    };
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let backend = AdminCommand { home, executable };

    let status = backend
        .call("status", json!({}))
        .await
        .expect("status answered");
    assert_eq!(status["ok"], json!(true), "{status}");
    assert_eq!(status["secondary"], json!(false), "{status}");
    assert!(status["actions"]["restart"].is_object(), "{status}");

    for verb in ["restart", "promote"] {
        let answer = backend
            .call(verb, json!({"code": "000000", "passphrase": "x"}))
            .await
            .unwrap_or_else(|| panic!("{verb} gave no JSON object"));
        assert_eq!(answer["ok"], json!(false), "{verb}: {answer}");
    }
}
