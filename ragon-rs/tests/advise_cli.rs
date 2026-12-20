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

/// AD1 F3: a thread with no policy of its own inherits its parent session's `on`, so a manual
/// consult to a node that is not paired is refused before any connection.
#[test]
fn a_parent_only_air_gap_restriction_refuses_the_manual_consult_before_any_connection() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let home = tempfile::tempdir().unwrap();
    let parent = "1c2d3e4f-0000-4000-8000-000000000000";
    let session_dir = home.path().join(ragon_airgapped::SESSION_DIR);
    std::fs::create_dir_all(&session_dir).unwrap();
    std::fs::write(session_dir.join(parent), "on\n").unwrap();
    let keep: Vec<(&str, Option<String>)> =
        ["CODEX_HOME", "CODEX_THREAD_ID", "CODEX_SESSION_ID", "RAGON_ADVISOR_URL", "RAGON_ADVISOR_HOME", "RAGON_ADVISOR_PAIRED"]
            .iter()
            .map(|name| (*name, std::env::var(name).ok()))
            .collect();
    set("CODEX_HOME", home.path());
    set("CODEX_THREAD_ID", "0b6e5c1a-7f43-4d1e-9c2a-5d8e3f0a1b2c");
    set("CODEX_SESSION_ID", parent);
    set("RAGON_ADVISOR_URL", format!("http://127.0.0.1:{port}"));
    set("RAGON_ADVISOR_HOME", home.path().join("advisor"));
    unset("RAGON_ADVISOR_PAIRED");
    let code = run_cli(&args(&["why is this slow?"]));
    for (name, value) in keep {
        match value {
            Some(v) => set(name, v),
            None => unset(name),
        }
    }
    assert_eq!(code, 1);
    assert!(listener.accept().is_err(), "no connection, not even the probe");
}
