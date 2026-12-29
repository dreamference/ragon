//! The local tools read the bearer from the active entry of auth.json (AUTH §14.5).

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use ragon_launcher::auth::{bearer, bearer_from_text};

/// A file of an older release, which held several sign-ins.
const V2: &str = r#"{"version":2,"active":"b","entries":{"b":{"auth_mode":"chatgpt","tokens":{"access_token":"tok-b"}}}}"#;

#[test]
fn a_one_entry_file_and_an_api_key_entry_are_read() {
    assert_eq!(bearer_from_text(r#"{"tokens":{"access_token":"solo"}}"#).as_deref(), Some("solo"));
    assert_eq!(bearer_from_text(r#"{"OPENAI_API_KEY":"sk-ragon-1"}"#).as_deref(), Some("sk-ragon-1"));
}

#[test]
fn an_older_file_or_no_credential_gives_none() {
    assert_eq!(bearer_from_text(V2), None);
    assert_eq!(bearer_from_text("{}"), None);
    assert_eq!(bearer_from_text("not json"), None);
}

#[test]
fn nothing_is_given_before_a_primary_proved_itself() {
    let dir = std::env::temp_dir().join(format!("ragon-auth-local-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("auth.json"), r#"{"OPENAI_API_KEY":"sk-ragon-1"}"#).unwrap();
    // SAFETY: each test runs in a process of its own.
    unsafe { std::env::set_var("DREAMFERENCE_VLLM_HOST", "https://127.0.0.1:9") };
    assert_eq!(bearer(&dir, None), None);
    assert_eq!(bearer(&dir, Some("sk-ragon-env")), None);
    let _ = std::fs::remove_dir_all(&dir);
}
