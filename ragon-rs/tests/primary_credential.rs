//! On-disk compatibility at the Codex and launcher entry points.

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use std::fs;
use std::path::Path;

use codex_login::{AuthCredentialsStoreMode, AuthKeyringBackendKind, load_auth_dot_json, login_with_api_key};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::tempdir;

fn key_record(key: &str) -> Value {
    let digest = Sha256::new().chain_update(b"ragon api key\0").chain_update(key.as_bytes()).finalize();
    let mark: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    json!({
        "primary_id": "first", "primary_name": "First", "authority_sha256": "a1".repeat(32),
        "kind": "key", "key_mark": mark,
    })
}

fn key_entry(key: &str) -> Value {
    json!({"auth_mode": "apikey", "OPENAI_API_KEY": key})
}

/// A person's sign-in with `key`, at a confirmed primary that accepts every key.
fn save_key(home: &Path, key: &str) -> std::io::Result<()> {
    use ragon_launcher::auth::store::{FirstSignIn, KeyCheck, confirm_session};
    let check: KeyCheck = std::sync::Arc::new(|_: &str| Ok(()));
    let first: FirstSignIn = std::sync::Arc::new(|_, _| Err(std::io::Error::other("this is no first sign-in")));
    confirm_session(home, Some((check, first)));
    login_with_api_key(home, key, AuthCredentialsStoreMode::File, AuthKeyringBackendKind::Direct)
}

fn load(home: &Path) -> Option<codex_login::AuthDotJson> {
    load_auth_dot_json(home, AuthCredentialsStoreMode::File, AuthKeyringBackendKind::Direct)
        .expect("reading a signed-out home succeeds")
}

fn loaded_key(home: &Path) -> Option<String> {
    load(home).and_then(|auth| auth.openai_api_key)
}

fn put(home: &Path, name: &str, doc: &Value) -> Vec<u8> {
    let bytes = serde_json::to_vec_pretty(doc).unwrap();
    fs::write(home.join(name), &bytes).unwrap();
    if name == "primary.json" {
        let subject = doc["key_mark"].as_str().unwrap_or("fixture-user");
        let context = json!([doc["primary_id"], doc["authority_sha256"], doc["kind"], subject]);
        // Each test runs in a separate process with its own sign-in context.
        unsafe { std::env::set_var("RAGON_SIGNIN_CONTEXT", context.to_string()) };
    }
    bytes
}

fn assert_signed_out(auth: Value, primary: Option<Value>) {
    let home = tempdir().unwrap();
    let home = home.path();
    let credential = put(home, "auth.json", &auth);
    let binding = primary.map(|p| put(home, "primary.json", &p));
    assert!(load(home).is_none());
    assert!(ragon_launcher::auth::bearer(home, None).is_none());
    assert_eq!(fs::read(home.join("auth.json")).unwrap(), credential);
    assert_eq!(fs::read(home.join("primary.json")).ok(), binding);
}

#[test]
fn an_older_sign_in_reads_as_signed_out() {
    assert_signed_out(json!({"version": 2, "active": "first", "entries": {
        "first": key_entry("fixture-first"), "second": key_entry("fixture-second")
    }}), None);
}

#[test]
fn an_unknown_version_reads_as_signed_out() {
    let mut entry = key_entry("fixture");
    entry["version"] = json!(99);
    assert_signed_out(entry, Some(key_record("fixture")));
}

#[test]
fn a_key_requires_its_matching_primary_record() {
    assert_signed_out(key_entry("fixture"), None);
    assert_signed_out(key_entry("fixture"), Some(key_record("different")));
}

#[test]
fn a_matching_key_and_record_are_read_without_modification() {
    let home = tempdir().unwrap();
    let bytes = put(home.path(), "auth.json", &key_entry("fixture"));
    let record = put(home.path(), "primary.json", &key_record("fixture"));
    assert_eq!(loaded_key(home.path()).as_deref(), Some("fixture"));
    assert_eq!(fs::read(home.path().join("auth.json")).unwrap(), bytes);
    assert_eq!(fs::read(home.path().join("primary.json")).unwrap(), record);
}

#[test]
fn saving_a_different_key_requires_the_launcher() {
    let home = tempdir().unwrap();
    let old = put(home.path(), "auth.json", &key_entry("fixture-first"));
    let binding = put(home.path(), "primary.json", &key_record("fixture-first"));
    assert!(save_key(home.path(), "fixture-second").is_err());
    assert_eq!(fs::read(home.path().join("auth.json")).unwrap(), old);
    assert_eq!(fs::read(home.path().join("primary.json")).unwrap(), binding);
}

#[cfg(unix)]
#[test]
fn a_new_credential_file_is_private_even_when_the_previous_file_was_shared() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempdir().unwrap();
    put(home.path(), "auth.json", &key_entry("fixture"));
    put(home.path(), "primary.json", &key_record("fixture"));
    let path = home.path().join("auth.json");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    save_key(home.path(), "fixture").unwrap();
    assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn a_reader_with_an_open_file_sees_a_complete_generation() {
    use std::io::Read;
    let home = tempdir().unwrap();
    let before = put(home.path(), "auth.json", &key_entry("fixture"));
    put(home.path(), "primary.json", &key_record("fixture"));
    let mut reader = fs::File::open(home.path().join("auth.json")).unwrap();
    save_key(home.path(), "fixture").unwrap();
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, before);
    assert_eq!(loaded_key(home.path()).as_deref(), Some("fixture"));
}

fn account(primary_id: &str) -> Value {
    use base64::Engine as _;
    let payload = json!({
        "sub": "fixture-user",
        "https://ragon.dev/auth": {"org": primary_id},
        "https://api.openai.com/auth": {"chatgpt_account_id": "fixture-account"}
    });
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload.to_string());
    ragon_launcher::auth::token_entry(&format!("e30.{encoded}.fixture"), "fixture-access", "fixture-refresh")
}

fn account_record() -> Value {
    json!({
        "primary_id": "first", "primary_name": "First", "authority_sha256": "a1".repeat(32),
        "kind": "account",
    })
}

#[test]
fn an_account_requires_the_issuing_primary() {
    assert_signed_out(account("second"), Some(account_record()));
    assert_signed_out(account("first"), None);
}

#[test]
fn an_account_and_a_key_cannot_share_a_sign_in() {
    let mut entry = account("first");
    entry["OPENAI_API_KEY"] = json!("fixture");
    assert_signed_out(entry, Some(account_record()));
}

#[test]
fn the_states_between_replace_steps_are_signed_out() {
    let home = tempdir().unwrap();
    let home = home.path();
    put(home, "auth.json", &key_entry("fixture-old"));
    put(home, "primary.json", &key_record("fixture-old"));
    assert_eq!(loaded_key(home).as_deref(), Some("fixture-old"));
    fs::remove_file(home.join("auth.json")).unwrap();
    assert!(load(home).is_none());
    put(home, "primary.json", &key_record("fixture-new"));
    assert!(load(home).is_none());
    put(home, "auth.json", &key_entry("fixture-new"));
    assert_eq!(loaded_key(home).as_deref(), Some("fixture-new"));
}

#[test]
fn codex_saves_wait_for_the_shared_store_lock() {
    use std::fs::OpenOptions;
    use std::sync::mpsc;
    use std::time::Duration;
    let home = tempdir().unwrap();
    put(home.path(), "auth.json", &key_entry("fixture"));
    put(home.path(), "primary.json", &key_record("fixture"));
    let lock = OpenOptions::new().create(true).truncate(false).read(true).write(true)
        .open(home.path().join("sign-in.lock")).unwrap();
    lock.lock().unwrap();
    let (ready, starting) = mpsc::channel();
    let (done, result) = mpsc::channel();
    let dir = home.path().to_owned();
    let worker = std::thread::spawn(move || {
        ready.send(()).unwrap();
        done.send(save_key(&dir, "fixture")).unwrap();
    });
    starting.recv_timeout(Duration::from_secs(5)).unwrap();
    let early = result.recv_timeout(Duration::from_millis(250));
    lock.unlock().unwrap();
    assert!(matches!(early, Err(mpsc::RecvTimeoutError::Timeout)));
    result.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    worker.join().unwrap();
}

#[test]
fn a_new_key_cannot_overwrite_an_account_in_codex() {
    let home = tempdir().unwrap();
    let entry = put(home.path(), "auth.json", &account("first"));
    let binding = put(home.path(), "primary.json", &account_record());
    assert!(save_key(home.path(), "fixture").is_err());
    assert_eq!(fs::read(home.path().join("auth.json")).unwrap(), entry);
    assert_eq!(fs::read(home.path().join("primary.json")).unwrap(), binding);
}

async fn public_gate(accounts: bool) -> wiremock::MockServer {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::{method, path}};
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/ragon/v1/info"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "node_id": "first", "primary_id": "first", "accounts": accounts
        }))).mount(&server).await;
    server
}

#[test]
async fn an_environment_key_needs_an_authority_before_the_session_starts() {
    let home = tempdir().unwrap();
    let server = public_gate(true).await;
    unsafe { std::env::set_var("RAGON_API_KEY", "sk-ragon-fixture") };
    let before = put(home.path(), "auth.json", &json!({"version": 99}));
    assert!(ragon_launcher::auth::start(&server.uri(), home.path(), false).await.is_err());
    assert_eq!(fs::read(home.path().join("auth.json")).unwrap(), before);
    assert!(!home.path().join("primary.json").exists());
    assert!(std::env::var_os("CODEX_API_KEY").is_none());
}

#[test]
async fn an_accounts_off_gate_runs_without_the_service_key() {
    let home = tempdir().unwrap();
    let server = public_gate(false).await;
    // With a record, "no accounts" counts only from the primary that proved itself.
    let before = put(home.path(), "auth.json", &key_entry("fixture-stored"));
    unsafe { std::env::set_var("RAGON_API_KEY", "sk-ragon-fixture") };
    assert!(ragon_launcher::auth::start(&server.uri(), home.path(), false).await.is_ok());
    assert!(std::env::var_os("CODEX_API_KEY").is_none());
    assert_eq!(fs::read(home.path().join("auth.json")).unwrap(), before);
    assert!(!home.path().join("primary.json").exists());
}

#[test]
fn a_process_without_a_session_context_reads_as_signed_out() {
    let home = tempdir().unwrap();
    put(home.path(), "auth.json", &key_entry("fixture"));
    put(home.path(), "primary.json", &key_record("fixture"));
    assert_eq!(loaded_key(home.path()).as_deref(), Some("fixture"));
    unsafe { std::env::remove_var("RAGON_SIGNIN_CONTEXT") };
    assert!(load(home.path()).is_none());
    assert!(save_key(home.path(), "fixture").is_err());
}

#[test]
async fn offline_status_keeps_the_bound_account_and_logout_needs_no_server() {
    use ragon_launcher::auth::{commands, strings::Lang};
    let home = tempdir().unwrap();
    put(home.path(), "auth.json", &account("first"));
    put(home.path(), "primary.json", &account_record());
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let gate = format!("https://{}", listener.local_addr().unwrap());
    drop(listener);
    let status = commands::status_json(&gate, home.path(), Lang::detect()).await;
    assert_eq!(status["primaryId"], "first");
    assert_eq!(status["reachable"], false);
    assert_eq!(status["signedIn"], true);
    assert_eq!(status["user"], "fixture-user");
    assert_eq!(status["fingerprint"], "A1A1-A1A1-A1A1-A1A1-A1A1");
    assert!(status["error"].as_str().is_some_and(|s| !s.is_empty()));
    let mut input = std::io::empty();
    let mut output = Vec::new();
    let mut io = commands::Io { input: &mut input, out: &mut output, tty: false };
    let outcome = commands::run("logout", &[], &gate, home.path(), &mut io).await.unwrap();
    assert_eq!(outcome.code, 0);
    assert!(!home.path().join("primary.json").exists());
    assert!(!home.path().join("auth.json").exists());
}
