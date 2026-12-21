//! `ragon login`, `login status`, `sessions` and `logout --all` against a stub primary
//! (specs/DREAMFERENCE_AUTH.md §11).

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use std::io::{BufRead, BufReader, Cursor, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use base64::Engine;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ragon_launcher::auth;
use ragon_launcher::auth::commands::{self, Cmd, Io};
use ragon_launcher::auth::screen;
use ratatui::{buffer::Buffer, layout::Rect};
use ragon_launcher::auth::strings::{self, Key, Lang};
use ragon_launcher::auth::switcher;
use serde_json::{Value, json};

fn tempdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-auth-commands-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn jwt(user: &str, role: &str) -> String {
    let enc = |v: Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string());
    format!("{}.{}.sig", enc(json!({"alg": "none"})), enc(json!({"preferred_username": user, "role": role, "https://api.openai.com/auth": {"chatgpt_account_id": format!("uid-{user}")}})))
}

/// A stub primary: answers the routes the commands use and records `METHOD path body`.
struct Stub {
    gate: String,
    seen: Arc<Mutex<Vec<String>>>,
}

fn stub(taken: &'static [&'static str]) -> Stub {
    stub_with_setup(taken, true, true)
}

fn stub_with_setup(taken: &'static [&'static str], mut first_open: bool, local: bool) -> Stub {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let gate = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            if reader.read_line(&mut request).unwrap_or(0) == 0 {
                continue;
            }
            let mut length = 0usize;
            let mut auth = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                let lower = line.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap_or(0);
                }
                if lower.starts_with("authorization:") {
                    auth = line.trim().to_string();
                }
            }
            let mut body = vec![0u8; length];
            reader.read_exact(&mut body).unwrap();
            let body = String::from_utf8_lossy(&body).into_owned();
            let mut parts = request.split_whitespace();
            let (method, path) = (parts.next().unwrap().to_string(), parts.next().unwrap().to_string());
            log.lock().unwrap().push(format!("{method} {path} {body} {auth}"));
            let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let user = parsed.get("username").and_then(Value::as_str).unwrap_or("");
            let (status, answer) = match (method.as_str(), path.as_str()) {
                ("GET", "/ragon/v1/info") => (200, json!({"node_id": "n1", "node_name": "box", "primary_id": "p1", "primary_name": "main-box", "accounts": true})),
                ("POST", "/oauth/token") if parsed["refresh_token"] == "down" => (503, json!({"error": {"message": "authentication server unreachable", "type": "invalid_request_error", "param": null, "code": "accounts_unavailable"}})),
                ("POST", "/oauth/token") if parsed["grant_type"] == "refresh_token" && parsed["refresh_token"] == "rt" => {
                    (200, json!({"id_token": jwt("ann", "user"), "access_token": "at", "refresh_token": "rt"}))
                }
                ("POST", "/oauth/token") if parsed["password"] == "right" => {
                    (200, json!({"id_token": jwt(user, "user"), "access_token": "at", "refresh_token": "rt", "expires_in": 3600, "token_type": "Bearer"}))
                }
                ("POST", "/oauth/token") => (401, json!({"error": "invalid_grant"})),
                ("POST", "/ragon/v1/users") if taken.contains(&user) => (409, json!({"error": "taken"})),
                ("POST", "/ragon/v1/users") => {
                    first_open = false;
                    (200, json!({"id_token": jwt(user, "admin"), "access_token": "at", "refresh_token": "rt"}))
                }
                ("GET", "/ragon/v1/setup") => (200, json!({"setup": first_open, "local": local, "node": "main-box"})),
                ("GET", "/ragon/v1/users/me") if auth.ends_with("down") => (401, json!({"error": {"message": "authentication server unreachable", "type": "invalid_request_error", "param": null, "code": "accounts_unavailable"}})),
                ("GET", me) if me.starts_with("/ragon/v1/users/me") && auth.ends_with("dead") => (401, json!({"error": "invalid_token"})),
                ("GET", "/ragon/v1/users/me") if auth.ends_with("at") => (200, json!({"username": "ann", "role": "user"})),
                ("GET", "/ragon/v1/users/me") => (200, json!({"username": "bot", "role": "user"})),
                ("GET", "/ragon/v1/users/me/sessions") => (
                    200,
                    json!({"sessions": [{"id": "s1", "machine": "laptop", "client": "ragon-cli", "last_used": "today"}],
                           "bindings": [{"id": "b1", "kind": "signal", "last_used": "never"}]}),
                ),
                ("POST", "/ragon/v1/bindings/redeem") if auth.ends_with("sk-ragon-svc") && parsed["code"] == "ABC234" => {
                    (200, json!({"id": "b1", "username": "ann", "key": "sk-ragon-bound", "chat_kind": parsed["chat_kind"], "chat_identity": parsed["chat_identity"]}))
                }
                ("POST", "/ragon/v1/bindings/redeem") => (401, json!({"error": "invalid_token"})),
                ("POST", "/ragon/v1/bindings") => (200, json!({"code": "ABC234", "chat_kind": parsed["chat_kind"], "expires_in": 3600})),
                ("DELETE", _) => (200, json!({})),
                _ => (404, json!({})),
            };
            let text = answer.to_string();
            let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
        }
    });
    Stub { gate, seen }
}

async fn run(which: &str, args: &[&str], stub: &Stub, home: &PathBuf, stdin: &str) -> (commands::Outcome, String) {
    let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
    let mut input = Cursor::new(stdin.as_bytes().to_vec());
    let mut out = Vec::new();
    let outcome = {
        let mut io = Io { input: &mut input, out: &mut out, tty: false };
        commands::run(which, &args, &stub.gate, home, &mut io).await.unwrap()
    };
    (outcome, String::from_utf8(out).unwrap())
}

#[test]
fn the_forms_are_parsed_and_the_codex_ones_forwarded() {
    let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    assert_eq!(commands::parse_login(&[]), Ok(Cmd::Screen));
    assert_eq!(commands::parse_login(&args(&["--create"])), Ok(Cmd::CreateScreen));
    assert_eq!(
        commands::parse_login(&args(&["--username", "ann", "--password-stdin"])),
        Ok(Cmd::Password { username: "ann".into(), create: false, stdin: true })
    );
    assert!(commands::parse_login(&args(&["--password-stdin"])).is_err());
    assert_eq!(commands::parse_login(&args(&["status", "--all"])), Ok(Cmd::Status { all: true }));
    assert_eq!(commands::parse_login(&args(&["status", "--json"])), Ok(Cmd::StatusJson));
    assert_eq!(commands::parse_sessions(&args(&["--revoke", "s1"])), Ok(Cmd::Sessions { revoke: Some("s1".into()) }));
    assert_eq!(commands::parse_logout(&args(&["--all"])), Cmd::LogoutAll);
    let Ok(Cmd::Forward(device)) = commands::parse_login(&args(&["--device-auth"])) else { panic!("device auth is forwarded") };
    assert_eq!(
        commands::with_issuer(device, "https://box.local:8000/"),
        args(&["login", "--device-auth", "--experimental_issuer", "https://box.local:8000"])
    );
    assert_eq!(commands::parse_login(&args(&["--with-api-key"])), Ok(Cmd::Forward(args(&["login", "--with-api-key"]))));
    assert_eq!(commands::parse_logout(&[]), Cmd::Forward(args(&["logout"])));
}

#[test]
async fn password_stdin_signs_in_and_status_names_the_user() {
    let (stub, home) = (stub(&[]), tempdir("signin"));
    let (outcome, out) = run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    assert_eq!(outcome.code, 0, "{out}");
    assert!(out.contains("Signed in as ann (user) at box (accounts kept by main-box)"), "{out}");
    let state = switcher::read_state(&home).unwrap();
    assert_eq!(state.active.as_deref(), Some("p1"));
    assert_eq!(state.entries["p1"]["tokens"]["refresh_token"], "rt");
    assert_eq!(state.entries["p1"]["tokens"]["account_id"], "uid-ann", "Codex refreshes only an entry with its account id");
    let seen = stub.seen.lock().unwrap().join("\n");
    assert!(seen.contains("\"password\":\"right\""), "the password reaches the gate in the body only");
    let (status, line) = run("login", &["status"], &stub, &home, "").await;
    assert_eq!((status.code, line.contains("Signed in as ann (user) at box")), (0, true), "{line}");
    let (_, all) = run("login", &["status", "--all"], &stub, &home, "").await;
    assert_eq!(all.trim(), "* p1: ann (user)");
    assert_eq!(doctor(&home), "signed in as ann (user)");
}

/// Sets fields of the stored entry's tokens, as an older launcher or a revoked session left them.
fn edit_tokens(home: &PathBuf, fields: Value) {
    let mut entry = switcher::read_state(home).unwrap().entries["p1"].clone();
    for (key, value) in fields.as_object().unwrap() {
        entry["tokens"][key] = value.clone();
    }
    switcher::save_entry(home, "p1", entry).unwrap();
}

#[test]
async fn an_rc_entry_without_account_id_is_repaired_and_a_refresh_keeps_it() {
    let (stub, home) = (stub(&[]), tempdir("repair"));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    // 0.9.9-rc.1 to rc.3 stored `null`.
    edit_tokens(&home, json!({"account_id": null}));
    let (status, line) = run("login", &["status"], &stub, &home, "").await;
    assert_eq!((status.code, line.trim()), (0, "Signed in as ann (user) at box (accounts kept by main-box)"));
    assert_eq!(switcher::read_state(&home).unwrap().entries["p1"]["tokens"]["account_id"], "uid-ann");
    assert!(!switcher::fill_account_ids(&home).unwrap(), "nothing left to repair");
    // The launcher's own refresh after a 401 keeps it.
    edit_tokens(&home, json!({"account_id": "", "access_token": "dead"}));
    let (status, line) = run("sessions", &[], &stub, &home, "").await;
    assert_eq!(status.code, 0, "{line}");
    let tokens = switcher::read_state(&home).unwrap().entries["p1"]["tokens"].clone();
    assert_eq!((tokens["access_token"].as_str(), tokens["account_id"].as_str()), (Some("at"), Some("uid-ann")));
    // An entry whose id token has no account id stays as it is; the old layout is Codex's.
    edit_tokens(&home, json!({"account_id": null, "id_token": "x.e30.y"}));
    assert!(!switcher::fill_account_ids(&home).unwrap());
    let old = r#"{"auth_mode":"chatgpt","tokens":{"id_token":"x","account_id":null}}"#;
    std::fs::write(home.join("auth.json"), old).unwrap();
    assert!(!switcher::fill_account_ids(&home).unwrap());
    assert_eq!(std::fs::read_to_string(home.join("auth.json")).unwrap(), old);
}

#[test]
async fn status_of_a_session_that_cannot_be_refreshed_says_it_expired() {
    let (stub, home) = (stub(&[]), tempdir("expired"));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    edit_tokens(&home, json!({"access_token": "dead", "refresh_token": "revoked"}));
    let (status, line) = run("login", &["status"], &stub, &home, "").await;
    assert_eq!((status.code, line.trim()), (1, "Session expired at box (accounts kept by main-box). Run ragon login."));
    // A refusal the refresh cures is a good session.
    edit_tokens(&home, json!({"refresh_token": "rt"}));
    let (status, line) = run("login", &["status"], &stub, &home, "").await;
    assert_eq!((status.code, line.trim()), (0, "Signed in as ann (user) at box (accounts kept by main-box)"));
}

#[test]
async fn status_on_a_secondary_with_the_primary_down_is_signed_in_and_unreachable() {
    let (stub, home) = (stub(&[]), tempdir("down"));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    edit_tokens(&home, json!({"access_token": "down", "refresh_token": "down"}));
    let (status, line) = run("login", &["status"], &stub, &home, "").await;
    assert_eq!(status.code, 0, "{line}");
    assert!(line.contains("(authentication server unreachable)"), "{line}");
}

fn doctor(home: &PathBuf) -> String {
    commands::doctor_line(home, None)
}

#[test]
async fn a_wrong_password_writes_nothing_and_status_exits_one() {
    let (stub, home) = (stub(&[]), tempdir("wrong"));
    let (outcome, out) = run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "nope\n").await;
    assert_eq!(outcome.code, 1);
    assert!(out.contains("Wrong username or password."), "{out}");
    assert!(!home.join("auth.json").exists());
    let (status, line) = run("login", &["status"], &stub, &home, "").await;
    assert_eq!(status.code, 1);
    assert_eq!(line.trim(), "Not signed in. Run ragon login.");
    assert_eq!(doctor(&home), "not signed in (run ragon login)");
}

#[test]
async fn create_names_the_first_admin_and_a_taken_name_is_refused() {
    let (stub, home) = (stub(&["bob"]), tempdir("create"));
    let (outcome, out) = run("login", &["--create", "--username", "ann", "--password-stdin"], &stub, &home, "pw\n").await;
    assert_eq!(outcome.code, 0, "{out}");
    assert!(out.contains("You are the first user of main-box and its admin."), "{out}");
    assert_eq!(switcher::read_state(&home).unwrap().entries["p1"]["tokens"]["account_id"], "uid-ann");
    let (outcome, out) = run("login", &["--create", "--username", "bob", "--password-stdin"], &stub, &tempdir("taken"), "pw\n").await;
    assert_eq!(outcome.code, 1);
    assert!(out.contains("That username is taken."), "{out}");
}

#[test]
async fn the_screen_reads_the_choice_then_the_form() {
    let (stub, home) = (stub(&[]), tempdir("screen"));
    let (outcome, out) = run("login", &[], &stub, &home, "1\nann\nright\n").await;
    assert_eq!(outcome.code, 0, "{out}");
    assert!(out.contains("Sign in to box") && out.contains("2. Create an account on main-box"), "{out}");
    let (outcome, _) = run("login", &[], &stub, &tempdir("screen3"), "3\n").await;
    assert_eq!(
        outcome.forward,
        Some(["login", "--device-auth", "--experimental_issuer", stub.gate.as_str()].map(String::from).to_vec())
    );
}

fn write_pairing_switch(enabled: bool) {
    let path = ragon_airgapped::user_config_file().unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("[features]\nnode_pairing_v2 = {enabled}\n")).unwrap();
}

fn assert_no_client_enrolment(stub: &Stub) {
    let config = ragon_airgapped::user_config_file().unwrap();
    let user_home = ragon_airgapped::home_dir().unwrap();
    assert!(!config.with_file_name("nodes").exists());
    assert!(!user_home.join(".ssh/ragon-node_ed25519").exists());
    assert!(!ragon_node_locator::node_id_file().unwrap().exists());
    assert!(stub.seen.lock().unwrap().iter().all(|request| {
        ["GET /ragon/v1/info ", "GET /ragon/v1/setup ", "POST /oauth/token ", "GET /ragon/v1/users/me "]
            .iter()
            .any(|route| request.starts_with(*route))
    }), "only the account routes should have been used");
}

#[test]
async fn login_prompts_for_credentials_on_a_client_with_pairing_v2_enabled() {
    let (stub, home) = (stub_with_setup(&[], false, false), tempdir("client-login"));
    write_pairing_switch(false);
    let (outcome, out) = run("login", &[], &stub, &home, "1\nann\nright\n").await;
    assert_eq!(outcome.code, 0, "{out}");
    assert!(out.contains("Choose 1-4: "), "{out}");

    let state_before = switcher::read_state(&home).unwrap();
    write_pairing_switch(true);
    let (status, line) = run("login", &["status"], &stub, &home, "").await;
    assert_eq!(status.code, 0, "{line}");
    assert!(line.contains("Signed in as ann (user) at box"), "{line}");
    assert_eq!(switcher::read_state(&home).unwrap(), state_before);

    let clean = tempdir("client-clean");
    let (outcome, out) = run("login", &[], &stub, &clean, "ann\nfixture-wrong\n").await;
    assert_eq!(outcome.code, 1, "{out}");
    assert!(out.contains("Username: Password: "), "{out}");
    assert!(out.contains("Wrong username or password."), "{out}");
    assert!(!out.contains("Choose 1-4: ") && !out.contains("fixture-wrong"));
    assert!(!clean.join("auth.json").exists());

    let (outcome, out) = run("login", &[], &stub, &clean, "ann\nright\n").await;
    assert_eq!(outcome.code, 0, "{out}");
    assert!(out.contains("Signed in as ann (user) at box"), "{out}");
    assert!(!out.contains("Choose 1-4: "));
    let entry = switcher::read_state(&clean).unwrap().entries["p1"].clone();
    assert_eq!(entry["tokens"]["access_token"], "at");

    switcher::save_entry(&home, "other-primary", entry.clone()).unwrap();
    let (outcome, line) = run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    assert_eq!(outcome.code, 0, "{line}");
    assert!(!line.contains("Username: ") && !line.contains("Password: "));
    let state = switcher::read_state(&home).unwrap();
    assert_eq!(state.entries["other-primary"], entry);
    assert_eq!(state.active.as_deref(), Some("p1"));
    assert!(stub.seen.lock().unwrap().iter().any(|request| {
        request.starts_with("GET /ragon/v1/users/me ") && request.ends_with("Bearer at")
    }), "the signed-in client must authorize a request with its bearer");
    assert_no_client_enrolment(&stub);
}

fn onboarding_text() -> String {
    let area = Rect::new(0, 0, 100, 20);
    let mut buffer = Buffer::empty(area);
    assert!(screen::render(true, false, area, &mut buffer));
    buffer.content.iter().map(|cell| cell.symbol()).collect()
}

#[test]
async fn an_upgraded_client_uses_the_legacy_note_when_pairing_v2_is_off() {
    let (stub, home) = (stub_with_setup(&[], false, false), tempdir("client-upgrade-off"));
    write_pairing_switch(false);
    std::fs::write(home.join("history.jsonl"), "").unwrap();
    assert!(auth::start(&stub.gate, &home, true).await.unwrap());
    assert!(onboarding_text().contains("Ragon now has accounts"));
    assert!(!screen::typing());
}

#[test]
async fn a_clean_client_uses_the_legacy_picker_when_pairing_v2_is_off() {
    let (stub, home) = (stub_with_setup(&[], false, false), tempdir("client-clean-off"));
    write_pairing_switch(false);
    assert!(auth::start(&stub.gate, &home, true).await.unwrap());
    assert!(onboarding_text().contains("Create an account"));
    assert!(!screen::typing());
}

#[test]
async fn a_node_keeps_the_legacy_picker_when_pairing_v2_is_on() {
    let (stub, home) = (stub_with_setup(&[], false, true), tempdir("node-on"));
    write_pairing_switch(true);
    let node_id = ragon_node_locator::node_id_file().unwrap();
    std::fs::create_dir_all(node_id.parent().unwrap()).unwrap();
    std::fs::write(node_id, "fixture-node").unwrap();
    assert!(auth::start(&stub.gate, &home, true).await.unwrap());
    assert!(onboarding_text().contains("Create an account"));
    assert!(!screen::typing());
    let (outcome, out) = run("login", &[], &stub, &home, "1\nann\nright\n").await;
    assert_eq!(outcome.code, 0, "{out}");
    assert!(out.contains("Choose 1-4: "), "{out}");
}

#[test]
async fn a_client_waits_for_the_first_account_on_the_node() {
    let (stub, home) = (stub_with_setup(&[], true, false), tempdir("first-elsewhere"));
    write_pairing_switch(true);
    assert!(!auth::start(&stub.gate, &home, true).await.unwrap());
    assert!(!screen::typing());
    assert!(switcher::read_state(&home).unwrap().entries.is_empty());
    assert_no_client_enrolment(&stub);
}

#[test]
async fn the_upgraded_client_onboards_with_credentials_without_replacing_its_other_session() {
    let (stub, home) = (stub_with_setup(&[], false, false), tempdir("client-upgrade-on"));
    write_pairing_switch(true);
    std::fs::write(home.join("history.jsonl"), "").unwrap();
    let other = json!({
        "auth_mode": "chatgpt",
        "tokens": {
            "id_token": jwt("other", "user"),
            "access_token": "fixture-other-access",
            "refresh_token": "fixture-other-refresh",
            "account_id": "uid-other",
        },
    });
    switcher::save_entry(&home, "other-primary", other.clone()).unwrap();

    assert!(auth::start(&stub.gate, &home, true).await.unwrap());
    assert!(screen::typing());
    assert!(onboarding_text().contains("Username:"));
    assert!(screen::paste("ann"));
    assert_eq!(
        screen::key(true, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), || {}),
        screen::HANDLED,
    );

    for (password, expected) in [("fixture-wrong", "Wrong username or password."), ("right", "Signed in")] {
        assert!(screen::paste(password));
        let rendered = onboarding_text();
        assert!(rendered.contains("Password: •"));
        assert!(!rendered.contains(password));
        let (ready, frame) = std::sync::mpsc::channel();
        assert_eq!(
            screen::key(true, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), move || { let _ = ready.send(()); }),
            screen::HANDLED,
        );
        frame.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert!(onboarding_text().contains(expected));
        let state = switcher::read_state(&home).unwrap();
        assert_eq!(state.entries["other-primary"], other);
        if password == "fixture-wrong" {
            assert!(!state.entries.contains_key("p1"));
        }
    }

    let state = switcher::read_state(&home).unwrap();
    assert_eq!(state.active.as_deref(), Some("p1"));
    assert_eq!(state.entries["p1"]["tokens"]["access_token"], "at");
    let (status, line) = run("login", &["status"], &stub, &home, "").await;
    assert_eq!(status.code, 0, "{line}");
    assert!(line.contains("Signed in as ann (user) at box"), "{line}");
    assert!(stub.seen.lock().unwrap().iter().any(|request| {
        request.starts_with("GET /ragon/v1/users/me ") && request.ends_with("Bearer at")
    }));
    assert_no_client_enrolment(&stub);
}

#[test]
async fn forwarded_forms_carry_the_issuer_and_stay_unhandled() {
    let (stub, home) = (stub(&[]), tempdir("forward"));
    let (outcome, _) = run("login", &["--device-auth"], &stub, &home, "").await;
    assert_eq!(outcome.forward.unwrap().last().map(String::as_str), Some(stub.gate.as_str()));
    let (outcome, _) = run("login", &["--with-api-key"], &stub, &home, "").await;
    assert_eq!(outcome.forward, Some(vec!["login".to_string(), "--with-api-key".to_string()]));
    let (outcome, _) = run("logout", &[], &stub, &home, "").await;
    assert_eq!(outcome.forward, Some(vec!["logout".to_string()]));
}

#[test]
async fn sessions_list_and_revoke_use_the_bearer() {
    let (stub, home) = (stub(&[]), tempdir("sessions"));
    let (outcome, out) = run("sessions", &[], &stub, &home, "").await;
    assert_eq!((outcome.code, out.trim()), (1, "Not signed in. Run ragon login."));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let (_, out) = run("sessions", &[], &stub, &home, "").await;
    assert!(out.contains("session s1  laptop  ragon-cli  last used today") && out.contains("binding b1  signal"), "{out}");
    let (outcome, out) = run("sessions", &["--revoke", "s1"], &stub, &home, "").await;
    assert_eq!(outcome.code, 0, "{out}");
    assert!(stub.seen.lock().unwrap().iter().any(|r| r.starts_with("DELETE /ragon/v1/users/me/sessions/s1 ") && r.ends_with("Bearer at")));
}

#[test]
async fn logout_all_deletes_the_sessions_then_hands_the_logout_to_codex() {
    let (stub, home) = (stub(&[]), tempdir("logoutall"));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let (outcome, out) = run("logout", &["--all"], &stub, &home, "").await;
    assert_eq!(outcome.forward, Some(vec!["logout".to_string()]), "{out}");
    assert!(stub.seen.lock().unwrap().iter().any(|r| r.starts_with("DELETE /ragon/v1/users/me/sessions ")), "all sessions, no key route");
    assert!(!stub.seen.lock().unwrap().iter().any(|r| r.contains("/keys")), "API keys are kept");
}

#[cfg(unix)]
async fn pair(args: &[&str], stub: &Stub, home: &PathBuf) -> (i32, String) {
    let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
    let mut input = Cursor::new(Vec::new());
    let mut out = Vec::new();
    let outcome = {
        let mut io = Io { input: &mut input, out: &mut out, tty: false };
        commands::run_pair(&args, &stub.gate, home, &mut io).await.unwrap()
    };
    (outcome.code, String::from_utf8(out).unwrap())
}

#[cfg(unix)]
#[test]
async fn pair_prints_a_code_for_the_signed_in_user_and_leaves_the_bridge_its_primary() {
    let (stub, home) = (stub(&[]), tempdir("pair"));
    let (code, out) = pair(&["telegram"], &stub, &home).await;
    assert_eq!((code, out.trim()), (1, "Not signed in. Run ragon login, then ragon pair telegram."));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let (code, out) = pair(&["telegram"], &stub, &home).await;
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Pairing code for telegram: ABC234") && out.contains("60 minutes"), "{out}");
    assert!(stub.seen.lock().unwrap().iter().any(|r| r.starts_with("POST /ragon/v1/bindings {\"chat_kind\":\"telegram\"} ") && r.ends_with("Bearer at")));
    let primary: Value = serde_json::from_str(&std::fs::read_to_string(home.join("chat/primary.json")).unwrap()).unwrap();
    assert_eq!((primary["gate"].as_str(), primary["node"].as_str()), (Some(stub.gate.as_str()), Some("box")));
    let (code, out) = pair(&["fax"], &stub, &home).await;
    assert_eq!(code, 2, "{out}");
}

#[cfg(unix)]
async fn pair_in(args: &[&str], stub: &Stub, home: &PathBuf, stdin: &str) -> (i32, String) {
    let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
    let mut input = Cursor::new(stdin.as_bytes().to_vec());
    let mut out = Vec::new();
    let outcome = {
        let mut io = Io { input: &mut input, out: &mut out, tty: false };
        commands::run_pair(&args, &stub.gate, home, &mut io).await.unwrap()
    };
    (outcome.code, String::from_utf8(out).unwrap())
}

/// `ragon signal setup` with accounts on: the signed-in user gives the password again, the code
/// minted for that user is redeemed with the node's service key, and the binding goes to a 0600
/// file for the bridge, never to the output.
#[cfg(unix)]
#[test]
async fn pair_signal_asks_the_password_again_and_leaves_the_binding_for_the_bridge() {
    use std::os::unix::fs::PermissionsExt;
    let stub = stub(&[]);
    let base = tempdir("pair-signal");
    let home = base.join(".ragon");
    std::fs::create_dir_all(&home).unwrap();
    let file = base.join("binding.json");
    let args = ["signal", "--identity", "+15550001", "--out", file.to_str().unwrap()];
    let (code, out) = pair_in(&args, &stub, &home, "").await;
    assert_eq!(code, 1, "{out}");
    assert!(out.starts_with("Not signed in"), "{out}");
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let (code, out) = pair_in(&args, &stub, &home, "wrong\n").await;
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("Password for ann"), "{out}");
    assert!(!stub.seen.lock().unwrap().iter().any(|r| r.starts_with("POST /ragon/v1/bindings ")), "no code without the password");
    let (code, out) = pair_in(&args, &stub, &home, "right\n").await;
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("no node service key"), "{out}");
    std::fs::create_dir_all(base.join(".config/dreamference")).unwrap();
    std::fs::write(base.join(".config/dreamference/service-key"), "sk-ragon-svc\n").unwrap();
    let (code, out) = pair_in(&args, &stub, &home, "right\n").await;
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Signal +15550001 is bound to ann") && !out.contains("sk-ragon-bound"), "{out}");
    let binding: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(binding, json!({"username": "ann", "key": "sk-ragon-bound", "identity": "+15550001"}));
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    let seen = stub.seen.lock().unwrap();
    assert!(seen.iter().any(|r| r.starts_with("POST /ragon/v1/bindings {\"chat_kind\":\"signal\"} ") && r.ends_with("Bearer at")));
    assert!(seen.iter().any(|r| r.starts_with("POST /ragon/v1/bindings/redeem ") && r.contains("+15550001") && r.ends_with("Bearer sk-ragon-svc")));
}

/// A gate that answers 404 to everything: a node without accounts (0.9.8's default).
#[cfg(unix)]
fn no_accounts_gate() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let gate = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                line.clear();
            }
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    gate
}

/// Against a node without accounts, `ragon pair` names the 0.9.7 way to pair instead of a sign-in
/// that cannot happen; a gate that does not answer at all still gets the sign-in line.
#[cfg(unix)]
#[test]
async fn pair_against_a_node_without_accounts_names_the_bridge_pairing() {
    let home = tempdir("pair-off");
    let stub = Stub { gate: no_accounts_gate(), seen: Arc::new(Mutex::new(Vec::new())) };
    let (code, out) = pair(&["telegram"], &stub, &home).await;
    assert_eq!((code, out.trim()), (1, commands::no_accounts_pair_line("telegram").as_str()));
    assert!(out.contains("ragon chat telegram pair"), "{out}");
    let (_, out) = pair(&["discord"], &stub, &home).await;
    assert!(out.contains("ragon chat discord pair"), "{out}");
    let (_, out) = pair(&["matrix"], &stub, &home).await;
    assert!(out.contains("ragon-admin matrix add-user"), "{out}");
    let (code, out) = pair(&["signal", "--identity", "+15550001", "--out", "/nonexistent/b.json"], &stub, &home).await;
    assert_eq!(code, commands::PAIR_NO_ACCOUNTS, "{out}");
    #[cfg(target_os = "linux")]
    assert_eq!(commands::PAIR_NO_ACCOUNTS, ragon_signal::setup::PAIR_NO_ACCOUNTS, "what `ragon signal setup` reads as accounts off");
    assert!(!home.join("chat/primary.json").exists(), "nothing is written for the bridge");
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let gate = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let (code, out) = pair(&["telegram"], &Stub { gate, seen: Arc::new(Mutex::new(Vec::new())) }, &home).await;
    assert_eq!((code, out.trim()), (1, "Not signed in. Run ragon login, then ragon pair telegram."));
}

#[cfg(not(unix))]
#[test]
async fn pair_says_it_is_not_available_on_windows_and_exits_two() {
    let (stub, home) = (stub(&[]), tempdir("pair"));
    let args = vec!["telegram".to_string()];
    let mut input = Cursor::new(Vec::new());
    let mut out = Vec::new();
    let outcome = {
        let mut io = Io { input: &mut input, out: &mut out, tty: false };
        commands::run_pair(&args, &stub.gate, &home, &mut io).await.unwrap()
    };
    let out = String::from_utf8(out).unwrap();
    assert_eq!(outcome.code, 2, "{out}");
    assert!(out.contains("not available on Windows"), "{out}");
}

/// `ragon login status --json` against a node that needs its first account, after it is made, and
/// in another language: the three states of the desktop app's account window
/// (docs/dev/desktop.md, "Accounts").
#[test]
async fn status_json_draws_the_desktop_account_window() {
    let (stub, home) = (stub(&[]), tempdir("status-json"));
    let (outcome, out) = run("login", &["status", "--json"], &stub, &home, "").await;
    assert_eq!(outcome.code, 0, "{out}");
    assert_eq!(out.lines().count(), 1, "one JSON line: {out}");
    let doc: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(
        (&doc["reachable"], &doc["accounts"], &doc["setup"], &doc["local"], &doc["signedIn"], &doc["user"], &doc["apiKey"]),
        (&json!(true), &json!(true), &json!(true), &json!(true), &json!(false), &Value::Null, &json!(false))
    );
    assert_eq!((&doc["node"], &doc["primary"], &doc["error"]), (&json!("box"), &json!("main-box"), &Value::Null));

    let (made, _) = run("login", &["--create", "--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    assert_eq!(made.code, 0);
    let doc = commands::status_json(&stub.gate, &home, Lang::Fr).await;
    assert_eq!((&doc["setup"], &doc["signedIn"], &doc["user"], &doc["role"]), (&json!(false), &json!(true), &json!("ann"), &json!("admin")));
    assert_eq!((&doc["lang"], &doc["text"]["SignOutAction"]), (&json!("fr"), &json!("Se déconnecter")));
    let text = doc["text"].as_object().unwrap();
    assert_eq!(text.len(), Key::ALL.len(), "the whole table, every key by name");
    assert!(!out.contains("right") && !doc.to_string().contains("right"), "no password in the document");
}

/// A gate that does not answer still gives a document and status 0; the desktop app draws "not
/// reachable" from it instead of failing.
#[test]
async fn status_json_of_an_unreachable_gate_is_still_a_document() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let stub = Stub { gate: format!("http://{}", listener.local_addr().unwrap()), seen: Arc::new(Mutex::new(Vec::new())) };
    drop(listener);
    let home = tempdir("status-json-down");
    let (outcome, out) = run("login", &["status", "--json"], &stub, &home, "").await;
    assert_eq!(outcome.code, 0, "{out}");
    let doc: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!((&doc["reachable"], &doc["accounts"], &doc["setup"], &doc["signedIn"]), (&json!(false), &json!(false), &json!(false), &json!(false)));
    assert_eq!(doc["lang"].as_str().map(str::len), Some(2));
}

/// A node without accounts (every route 404): `accounts` false, so the window shows nothing.
#[cfg(unix)]
#[test]
async fn status_json_of_a_node_without_accounts_says_so() {
    let home = tempdir("status-json-off");
    let doc = commands::status_json(&no_accounts_gate(), &home, Lang::En).await;
    assert_eq!((&doc["accounts"], &doc["setup"], &doc["signedIn"]), (&json!(false), &json!(false), &json!(false)));
}

/// The desktop app's tests draw the window from `tests/fixtures/account-text.json`: the string
/// table in every language. It must be the table itself; `RAGON_WRITE_FIXTURES=1` rewrites it.
#[test]
fn the_desktop_text_fixture_is_the_string_table() {
    let mut table = serde_json::Map::new();
    for lang in Lang::ALL {
        let text: serde_json::Map<String, Value> =
            Key::ALL.iter().map(|key| (format!("{key:?}"), Value::String(strings::text(lang, *key).to_string()))).collect();
        table.insert(lang.code().to_string(), Value::Object(text));
    }
    let want = serde_json::to_string_pretty(&Value::Object(table)).unwrap() + "\n";
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/account-text.json");
    if std::env::var_os("RAGON_WRITE_FIXTURES").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &want).unwrap();
    }
    // Line endings are the checkout's business (`core.autocrlf` on Windows); the table has no raw CR.
    let have = std::fs::read_to_string(&path).unwrap_or_default().replace("\r\n", "\n");
    assert!(have == want, "{} is stale: run this test with RAGON_WRITE_FIXTURES=1", path.display());
}
