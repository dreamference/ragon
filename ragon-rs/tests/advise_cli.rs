//! `ragon advise` argument handling (src/advise.rs `run_cli`): a hook needs a known event, and anything
//! that is neither a hook, `--status` nor a question is a usage error (exit 2), never a consult.

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use ragon_launcher::advise::run_cli;

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn no_arguments_is_a_usage_error() {
    assert_eq!(run_cli(&[]), 2);
}

#[test]
fn a_hook_without_an_event_is_a_usage_error() {
    assert_eq!(run_cli(&args(&["--hook"])), 2);
}

#[test]
fn a_hook_with_an_unknown_event_is_a_usage_error() {
    assert_eq!(run_cli(&args(&["--hook", "PreToolUse"])), 2);
    assert_eq!(run_cli(&args(&["--hook", ""])), 2);
}

#[test]
fn an_unknown_flag_is_a_usage_error_not_a_question() {
    assert_eq!(run_cli(&args(&["--bogus"])), 2);
    assert_eq!(run_cli(&args(&["--bogus", "is this a question?"])), 2);
}

fn set(name: &str, value: impl AsRef<std::ffi::OsStr>) {
    // SAFETY: this is the only test in this file that reads or writes these variables, and the
    // other tests here never touch the environment.
    unsafe { std::env::set_var(name, value) }
}

fn unset(name: &str) {
    // SAFETY: as in `set`.
    unsafe { std::env::remove_var(name) }
}

/// What `ragon-admin advisor setup` leaves for a loopback node at `url`: the setup state, the pairing's
/// key files and `link.bind`, so the launcher's own reader sees an installed, paired advisor.
fn install_advisor(dir: &std::path::Path, url: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let peers = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIPEER\n";
    std::fs::write(dir.join("link.key"), "KEY").unwrap();
    std::fs::write(dir.join("link.peers"), peers).unwrap();
    let digest = ragon_advise::setup::binding_digest("b", url, "", b"", b"KEY", peers.as_bytes());
    std::fs::write(dir.join("link.bind"), format!("{digest}\n")).unwrap();
    std::fs::write(dir.join("state.json"), format!(r#"{{"installed": true, "half": 0, "peer": "b", "url": "{url}", "ca_file": ""}}"#)).unwrap();
}

/// One manual consult in a clean environment: the advisor is installed and its address is exported,
/// the thread has no policy file of its own, and the root session's file says `parent_policy` (None:
/// no file). Returns the exit code and whether anything connected to the local node.
fn consult_once(parent_policy: Option<&str>) -> (i32, bool) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let home = tempfile::tempdir().unwrap();
    let state_dir = home.path().join("advisor-state");
    install_advisor(&state_dir, &url);
    let parent = "1c2d3e4f-0000-4000-8000-000000000000";
    if let Some(policy) = parent_policy {
        let session_dir = home.path().join(ragon_airgapped::SESSION_DIR);
        std::fs::create_dir_all(&session_dir).unwrap();
        std::fs::write(session_dir.join(parent), format!("{policy}\n")).unwrap();
    }
    let names = [
        "CODEX_HOME", "CODEX_THREAD_ID", "CODEX_SESSION_ID", "RAGON_ADVISOR_URL", "RAGON_ADVISOR_HOME", "RAGON_ADVISOR_PAIRED",
        "RAGON_ADVISOR_CA", "RAGON_ADVISOR_STATE_DIR", "RAGON_ADVISOR_TOKEN", "RAGON_ADVISOR_PROBE_MS",
    ];
    let keep: Vec<(&str, Option<String>)> = names.iter().map(|name| (*name, std::env::var(name).ok())).collect();
    set("CODEX_HOME", home.path());
    set("CODEX_THREAD_ID", "0b6e5c1a-7f43-4d1e-9c2a-5d8e3f0a1b2c");
    set("CODEX_SESSION_ID", parent);
    set("RAGON_ADVISOR_URL", &url);
    set("RAGON_ADVISOR_HOME", home.path().join("advisor"));
    set("RAGON_ADVISOR_STATE_DIR", &state_dir);
    unset("RAGON_ADVISOR_PAIRED");
    unset("RAGON_ADVISOR_CA");
    unset("RAGON_ADVISOR_TOKEN");
    let code = run_cli(&args(&["why is this slow?"]));
    for (name, value) in keep {
        match value {
            Some(v) => set(name, v),
            None => unset(name),
        }
    }
    (code, listener.accept().is_ok())
}

/// AD1 F3: a thread with no policy of its own inherits its parent session's `on`, so a manual
/// consult to a node that is not the paired node is refused before any connection. The setup is
/// installed and paired, so the earlier gates pass and the air-gap check is what refuses; the
/// control with the policy off reaches the local node, so the refusal is the policy, not a missing setup.
#[test]
fn a_parent_only_air_gap_restriction_refuses_the_manual_consult_before_any_connection() {
    let (code, connected) = consult_once(Some("off"));
    assert_eq!(code, 1, "the node does not answer: no advice");
    assert!(connected, "control: with the policy off the consult reaches the local node");
    let (code, connected) = consult_once(None);
    assert_eq!(code, 1);
    assert!(connected, "control: no policy file at all is off too");
    let (code, connected) = consult_once(Some("on"));
    assert_eq!(code, 1);
    assert!(!connected, "the parent's `on` refuses before any connection, not even the probe");
}
