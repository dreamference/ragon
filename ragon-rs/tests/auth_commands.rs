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
use std::path::{Path, PathBuf};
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
    format!("{}.{}.sig", enc(json!({"alg": "none"})), enc(json!({"preferred_username": user, "https://api.openai.com/auth": {"chatgpt_plan_type": role, "chatgpt_account_id": format!("uid-{user}")}})))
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
                ("POST", "/oauth/token") if parsed["grant_type"] == "refresh_token" && parsed["refresh_token"] == "rt-old" => {
                    (200, json!({"id_token": jwt("ann", "user"), "access_token": "at", "refresh_token": "rt-new"}))
                }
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
                ("GET", "/ragon/v1/users/me/sign-in-methods") if taken.contains(&"signal-password") => {
                    (200, json!({"password": true, "company": null, "signal_pairing_password": true}))
                }
                ("GET", "/ragon/v1/users/me/sign-in-methods") if taken.contains(&"company-only") => {
                    (200, json!({"password": false, "company": {"issuer": "https://idp.test", "subject": "ab\u{2026}yz"}, "available": true}))
                }
                ("GET", "/ragon/v1/users/me/sessions") => (
                    200,
                    json!({"sessions": [
                        {"id": 7, "client_id": "ragon-cli", "machine": "laptop", "created": 1.5, "last_use": 1700000000.25, "current": true},
                        {"id": 9, "client_id": "ragon-desktop", "machine": "phone", "created": 2.5, "last_use": null, "current": false}]}),
                ),
                ("POST", "/ragon/v1/bindings/redeem") if auth.ends_with("sk-ragon-svc") && parsed["code"] == "ABC234" => {
                    (200, json!({"id": "b1", "username": "ann", "key": "sk-ragon-bound", "chat_kind": parsed["chat_kind"], "chat_identity": parsed["chat_identity"]}))
                }
                ("POST", "/ragon/v1/bindings/redeem") => (401, json!({"error": "invalid_token"})),
                ("POST", "/ragon/v1/bindings") if taken.contains(&"signal-password") && parsed["password"] != "right" => {
                    (403, json!({"error": {"code": "invalid_password", "message": "The password is wrong."}}))
                }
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
async fn a_refresh_keeps_the_successor_the_primary_sends() {
    let (stub, home) = (stub(&[]), tempdir("rotation"));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    edit_tokens(&home, json!({"account_id": "uid-ann", "access_token": "dead", "refresh_token": "rt-old"}));
    let (status, line) = run("sessions", &[], &stub, &home, "").await;
    assert_eq!(status.code, 0, "{line}");
    let tokens = switcher::read_state(&home).unwrap().entries["p1"]["tokens"].clone();
    assert_eq!(tokens["refresh_token"], "rt-new");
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
    assert_eq!(commands::parse_login(&args(&["--reset-pin"])), Ok(Cmd::ResetPin { certificate: None }));
    assert_eq!(commands::parse_login(&args(&["--reset-pin", "--certificate", "0f"])), Ok(Cmd::ResetPin { certificate: Some("0f".into()) }));
    assert!(commands::parse_login(&args(&["--reset-pin", "--certificate"])).is_err());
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
fn help_names_every_form_and_only_answers_when_asked() {
    let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    for (which, asked) in [("login", &["--help"][..]), ("login", &["status", "-h"]), ("logout", &["--all", "--help"]), ("sessions", &["-h"])] {
        let usage = commands::help(which, &args(asked)).expect("a usage text");
        assert!(usage.starts_with(&format!("usage: ragon {which}")), "{usage}");
    }
    let login = commands::help("login", &args(&["--help"])).expect("a usage text");
    for form in ["--create", "--username", "--password-stdin", "--device-auth", "--with-api-key", "status [--all | --json]", "sessions [--revoke <id>]", "--reset-pin [--certificate <sha256>]"] {
        assert!(login.contains(form), "{form} is missing: {login}");
    }
    assert_eq!(commands::help("login", &args(&["status", "--all"])), None);
    assert_eq!(commands::help("logout", &[]), None);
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

/// An id token of the primary `org`.
fn issued_by(org: &str) -> String {
    let payload = json!({"preferred_username": "bob", "https://ragon.dev/auth": {"org": org}});
    format!("e30.{}.sig", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload.to_string()))
}

/// Writes `auth.json` in the old layout, one entry and no `version`, and answers that entry.
fn old_layout(home: &PathBuf, entry: Value) -> Value {
    std::fs::write(home.join("auth.json"), entry.to_string()).unwrap();
    entry
}

/// Bug #4769: the old layout's one entry was dropped by a sign-in at another primary.
#[test]
async fn a_sign_in_at_a_second_primary_keeps_the_old_layouts_entry() {
    let (stub, home) = (stub(&[]), tempdir("old-layout"));
    let first = old_layout(&home, ragon_launcher::auth::token_entry(&issued_by("p0"), "at-0", "rt-0"));
    let (outcome, out) = run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    assert_eq!(outcome.code, 0, "{out}");
    let state = switcher::read_state(&home).unwrap();
    assert_eq!(state.active.as_deref(), Some("p1"));
    assert_eq!(state.entries["p1"]["tokens"]["refresh_token"], "rt");
    assert_eq!(state.entries.get("p0"), Some(&first), "the first primary's sign-in stays as it was");
    assert_eq!(state.entries.len(), 2);
    // At its own primary the old entry is the one that is replaced.
    old_layout(&home, ragon_launcher::auth::token_entry(&issued_by("p1"), "at-0", "rt-0"));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let state = switcher::read_state(&home).unwrap();
    assert_eq!((state.entries.len(), state.entries["p1"]["tokens"]["refresh_token"].as_str()), (1, Some("rt")));
}

/// Bug #4769, the first-run form: the start selects the primary, then the form's tokens are saved.
#[test]
async fn the_sign_in_form_at_a_second_primary_keeps_the_old_layouts_entry() {
    use ragon_launcher::auth::screen::{Tokens, save};
    let home = tempdir("old-layout-form");
    let tokens = Tokens { id_token: issued_by("p1"), access_token: "at-1".into(), refresh_token: "rt-1".into() };
    let first = old_layout(&home, ragon_launcher::auth::token_entry(&issued_by("p0"), "at-0", "rt-0"));
    switcher::set_active(&home, "p1").unwrap();
    let selected = switcher::read_state(&home).unwrap();
    assert_eq!((selected.active.as_deref(), selected.entries.get("p0")), (Some("p1"), Some(&first)));
    save(&home, "p1", &tokens).unwrap();
    let state = switcher::read_state(&home).unwrap();
    assert_eq!(state.active.as_deref(), Some("p1"));
    assert_eq!(state.entries.get("p0"), Some(&first));
    assert_eq!(state.entries["p1"]["tokens"]["refresh_token"], "rt-1");
    // An entry that names no primary, such as an API key, is kept too.
    let key = old_layout(&home, json!({"auth_mode": "apikey", "OPENAI_API_KEY": "key-of-nobody"}));
    switcher::set_active(&home, "p1").unwrap();
    assert_eq!(std::fs::read_to_string(home.join("auth.json")).unwrap(), key.to_string(), "it still serves any node");
    save(&home, "p1", &tokens).unwrap();
    let state = switcher::read_state(&home).unwrap();
    assert_eq!((state.active.as_deref(), state.unowned.as_ref()), (Some("p1"), Some(&key)));
    assert_eq!(state.entries["p1"]["tokens"]["refresh_token"], "rt-1");
}

/// The form files a sign-in under the primary it was sent to, whatever the answered token says.
#[test]
fn the_sign_in_form_files_a_sign_in_under_the_primary_it_was_sent_to() {
    use ragon_launcher::auth::screen::{Grant, Node, Outcome, Tokens, save, sign_in};
    let (stub, home) = (stub(&[]), tempdir("form-primary"));
    let first = ragon_launcher::auth::token_entry(&issued_by("p1"), "at-0", "rt-0");
    switcher::save_entry(&home, "p1", first.clone()).unwrap();
    switcher::set_active(&home, "p2").unwrap();
    let node = Node { gate: stub.gate.clone(), primary_id: "p2".into(), codex_home: home.clone(), ..Node::default() };
    let grant = Grant { username: "ann".into(), password: "right".into(), ..Grant::default() };
    let outcome = sign_in(&node, &grant);
    assert!(matches!(outcome, Outcome::Signed { .. }), "{outcome:?}");
    let check = |refresh: &str| {
        let state = switcher::read_state(&home).unwrap();
        assert_eq!(state.active.as_deref(), Some("p2"));
        assert_eq!(state.entries.get("p1"), Some(&first), "the other primary's sign-in stays as it was");
        assert_eq!(state.entries["p2"]["tokens"]["refresh_token"], refresh);
        assert_eq!(state.entries.len(), 2);
    };
    check("rt");
    for (id_token, refresh) in [(issued_by("p1"), "rt-1"), (issued_by(""), "rt-2")] {
        save(&home, "p2", &Tokens { id_token, access_token: "at".into(), refresh_token: refresh.into() }).unwrap();
        check(refresh);
    }
}

/// Bug #4769: a saved API key that names no primary is kept at a sign-in, and no primary gets it,
/// whatever it calls itself.
#[test]
async fn a_kept_api_key_is_never_the_entry_of_a_primary() {
    let (stub, home) = (stub(&[]), tempdir("old-layout-key"));
    let key = old_layout(&home, json!({"OPENAI_API_KEY": "key-of-nobody"}));
    assert!(matches!(ragon_launcher::auth::start(&stub.gate, &home, false).await, Ok(true)), "the start goes on");
    let (outcome, out) = run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    assert_eq!(outcome.code, 0, "{out}");
    let text = || std::fs::read_to_string(home.join("auth.json")).unwrap();
    for id in ["unnamed", "unowned", "", "p2"] {
        switcher::set_active(&home, id).unwrap();
        assert_eq!(switcher::read_state(&home).unwrap().entries.get(id), None, "nothing was signed in at {id:?}");
        switcher::remove_entry(&home, id).unwrap();
        switcher::save_entry(&home, "p1", json!({"OPENAI_API_KEY": null})).unwrap();
        assert!(text().contains(key["OPENAI_API_KEY"].as_str().unwrap()), "the key is kept after {id:?}");
    }
}

#[test]
async fn a_write_never_takes_an_unknown_file_for_an_empty_one() {
    let home = tempdir("unknown-layout");
    for text in [r#"{"version":3,"accounts":{"p0":{}}}"#, r#"{"version":2,"active":"p0","entries":[{}]}"#, "[]"] {
        std::fs::write(home.join("auth.json"), text).unwrap();
        assert!(switcher::save_entry(&home, "p1", json!({})).is_err(), "{text}");
        assert!(switcher::remove_entry(&home, "p1").is_err(), "{text}");
        assert_eq!(std::fs::read_to_string(home.join("auth.json")).unwrap(), text);
    }
    let first = old_layout(&home, ragon_launcher::auth::token_entry(&issued_by("p0"), "at-0", "rt-0"));
    switcher::remove_entry(&home, "p1").unwrap();
    let state = switcher::read_state(&home).unwrap();
    assert_eq!((state.active.as_deref(), state.entries.get("p0")), (Some("p0"), Some(&first)));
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

/// `sessions/..` is folded into the account itself, whose DELETE removes it (tracker #3634).
#[test]
async fn a_session_id_that_a_url_folds_is_never_sent() {
    let (stub, home) = (stub(&[]), tempdir("sessions-dots"));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    for id in ["..", ".", "../..", "7/..", "%2e%2e", ""] {
        let (outcome, out) = run("sessions", &["--revoke", id], &stub, &home, "").await;
        assert_ne!(outcome.code, 0, "{id:?}: {out}");
    }
    assert!(!stub.seen.lock().unwrap().iter().any(|r| r.starts_with("DELETE")));
}

#[test]
async fn sessions_list_and_revoke_use_the_bearer() {
    let (stub, home) = (stub(&[]), tempdir("sessions"));
    let (outcome, out) = run("sessions", &[], &stub, &home, "").await;
    assert_eq!((outcome.code, out.trim()), (1, "Not signed in. Run ragon login."));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let (_, out) = run("sessions", &[], &stub, &home, "").await;
    // The accounts service's real shape: integer id, client_id, numeric or null last_use (no bindings member).
    assert!(out.contains("session 7  laptop  ragon-cli  last used 1700000000.25  (this session)"), "{out}");
    assert!(out.contains("session 9  phone  ragon-desktop  last used never"), "{out}");
    assert!(!out.contains("binding"), "{out}");
    let (outcome, out) = run("sessions", &["--revoke", "9"], &stub, &home, "").await;
    assert_eq!(outcome.code, 0, "{out}");
    assert!(stub.seen.lock().unwrap().iter().any(|r| r.starts_with("DELETE /ragon/v1/users/me/sessions/9 ") && r.ends_with("Bearer at")));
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

async fn pair(args: &[&str], stub: &Stub, home: &Path) -> (i32, String) {
    let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
    let mut input = Cursor::new(Vec::new());
    let mut out = Vec::new();
    let outcome = {
        let mut io = Io { input: &mut input, out: &mut out, tty: false };
        commands::run_pair_for_platform(&args, &stub.gate, home, home.parent(), &mut io, true).await.unwrap()
    };
    (outcome.code, String::from_utf8(out).unwrap())
}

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

async fn pair_in(args: &[&str], stub: &Stub, home: &Path, profile: &Path, stdin: &str) -> (i32, String) {
    let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
    let mut input = Cursor::new(stdin.as_bytes().to_vec());
    let mut out = Vec::new();
    let outcome = {
        let mut io = Io { input: &mut input, out: &mut out, tty: false };
        commands::run_pair_for_platform(&args, &stub.gate, home, Some(profile), &mut io, true).await.unwrap()
    };
    (outcome.code, String::from_utf8(out).unwrap())
}

/// `ragon pair telegram` on a supervised node (RAGON_NODE_DIR) and without one: the node's key
/// places count for the bridge it supervises, the user's key is the one in the OS profile, and a
/// key beside CODEX_HOME (its parent's) is never taken for either.
#[test]
async fn pair_telegram_reads_the_supervised_nodes_key_places_and_the_profile_never_codex_homes_parent() {
    let (stub, base) = (stub(&[]), tempdir("pair-node"));
    let (home, profile, node) = (base.join("apps/codex"), base.join("profile"), base.join("node"));
    for dir in [&home, &profile, &node.join("secrets"), &base.join("apps/.config/dreamference")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(base.join("apps/.config/dreamference/service-key"), "sk-wrong-app-parent\n").unwrap();
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let no_key = "this machine has no service key";
    // No node: only the user's profile counts, and it has no key.
    let (code, out) = pair_in(&["telegram"], &stub, &home, &profile, "").await;
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(no_key), "{out}");
    // A supervised node with its own key: the bridge's primary goes to its folder, no note.
    std::fs::write(node.join("secrets/service-key"), "sk-node\n").unwrap();
    unsafe { std::env::set_var("RAGON_NODE_DIR", &node) };
    let (code, out) = pair_in(&["telegram"], &stub, &home, &profile, "").await;
    let primary = std::fs::read_to_string(node.join("bridge-telegram/primary.json"));
    // The same node without its own key: the profile's key counts, CODEX_HOME's parent's does not.
    std::fs::remove_file(node.join("secrets/service-key")).unwrap();
    let (code_parent, out_parent) = pair_in(&["telegram"], &stub, &home, &profile, "").await;
    std::fs::create_dir_all(profile.join(".config/dreamference")).unwrap();
    std::fs::write(profile.join(".config/dreamference/service-key"), "sk-ragon-svc\n").unwrap();
    let (code_profile, out_profile) = pair_in(&["telegram"], &stub, &home, &profile, "").await;
    unsafe { std::env::remove_var("RAGON_NODE_DIR") };
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains(no_key), "{out}");
    let primary: Value = serde_json::from_str(&primary.unwrap()).unwrap();
    assert_eq!(primary["gate"].as_str(), Some(stub.gate.as_str()));
    assert_eq!(code_parent, 0, "{out_parent}");
    assert!(out_parent.contains(no_key), "CODEX_HOME's parent's key was taken: {out_parent}");
    assert_eq!(code_profile, 0, "{out_profile}");
    assert!(!out_profile.contains(no_key), "{out_profile}");
}

/// `ragon signal setup` with accounts on: the signed-in user gives the password again, the code
/// minted for that user is redeemed with the node's service key, and the binding goes to a 0600
/// file for the bridge, never to the output.
#[test]
async fn pair_signal_asks_the_password_again_and_leaves_the_binding_for_the_bridge() {
    let stub = stub(&[]);
    let base = tempdir("pair-signal");
    let user_home = base.join("users/ann");
    // CODEX_HOME moved out of the profile: the key is still the profile's, never one beside it.
    let home = base.join("apps/ragon-home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&user_home).unwrap();
    std::fs::create_dir_all(base.join("apps/.config/dreamference")).unwrap();
    std::fs::write(base.join("apps/.config/dreamference/service-key"), "sk-wrong-app-parent\n").unwrap();
    // Unrelated service-key files in parent or sibling folders must never override `~/.config/dreamference/service-key`.
    std::fs::create_dir_all(base.join("users/secrets")).unwrap();
    std::fs::write(base.join("users/service-key"), "sk-wrong-parent\n").unwrap();
    std::fs::write(base.join("users/secrets/service-key"), "sk-wrong-parent-secret\n").unwrap();
    std::fs::write(user_home.join("service-key"), "sk-wrong-home-root\n").unwrap();
    let file = base.join("binding.json");
    let args = ["signal", "--identity", "+15550001", "--out", file.to_str().unwrap()];
    let (code, out) = pair_in(&args, &stub, &home, &user_home, "").await;
    assert_eq!(code, 1, "{out}");
    assert!(out.starts_with("Not signed in"), "{out}");
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let (code, out) = pair_in(&args, &stub, &home, &user_home, "wrong\n").await;
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("Password for ann"), "{out}");
    assert!(!stub.seen.lock().unwrap().iter().any(|r| r.starts_with("POST /ragon/v1/bindings ")), "no code without the password");
    let (code, out) = pair_in(&args, &stub, &home, &user_home, "right\n").await;
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("no node service key"), "{out}");
    std::fs::create_dir_all(user_home.join(".config/dreamference")).unwrap();
    std::fs::write(user_home.join(".config/dreamference/service-key"), "sk-ragon-svc\n").unwrap();
    let (code, out) = pair_in(&args, &stub, &home, &user_home, "right\n").await;
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Signal +15550001 is bound to ann") && !out.contains("sk-ragon-bound"), "{out}");
    let binding: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(binding, json!({"username": "ann", "key": "sk-ragon-bound", "identity": "+15550001"}));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    #[cfg(windows)]
    {
        // Exactly a protected DACL of two entries, full control for this account's SID and for
        // SYSTEM, nothing inherited. The path goes by the environment: powershell.exe joins the
        // arguments after -Command into the script text.
        let shell = std::path::Path::new(&std::env::var("SystemRoot").unwrap()).join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let script = "
            $ErrorActionPreference = 'Stop'
            (Get-Acl -LiteralPath $env:RAGON_TEST_BINDING).Sddl
            [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
            (New-Object System.Security.Principal.SecurityIdentifier 'LA').Value
        ";
        let shown = std::process::Command::new(shell)
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("RAGON_TEST_BINDING", &file)
            .output()
            .unwrap();
        assert!(shown.status.success(), "{}", String::from_utf8_lossy(&shown.stderr));
        let shown = String::from_utf8_lossy(&shown.stdout).to_string();
        let mut lines = shown.lines().map(str::trim).filter(|line| !line.is_empty());
        let (sddl, me) = (lines.next().unwrap_or_default(), lines.next().unwrap_or_default());
        assert!(me.starts_with("S-1-"), "{shown}");
        // LA identifies the machine's local Administrator by its full SID.
        let local_admin = lines.next().unwrap_or_default();
        let me = match me {
            "S-1-5-18" => "SY",
            sid if sid == local_admin => "LA",
            sid => sid,
        };
        let dacl = &sddl[sddl.find("D:").unwrap_or_else(|| panic!("no DACL in {sddl}")) + 2..];
        let dacl = &dacl[..dacl.find("S:").unwrap_or(dacl.len())];
        // Flags before the first entry (P, often PAI): protected.
        let (flags, entries) = dacl.split_at(dacl.find('(').unwrap_or(dacl.len()));
        assert!(flags.contains('P'), "{sddl}");
        let mut entries: Vec<&str> = entries.split_inclusive(')').collect();
        entries.sort_unstable();
        let mut wanted = vec![format!("(A;;FA;;;{me})"), "(A;;FA;;;SY)".to_string()];
        wanted.sort_unstable();
        assert_eq!(entries, wanted, "{sddl}");
    }
    let before = std::fs::read_to_string(&file).unwrap();
    let again: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
    let mut input = Cursor::new(b"right\n".to_vec());
    let mut sink = Vec::new();
    let mut io = Io { input: &mut input, out: &mut sink, tty: false };
    assert!(commands::run_pair_for_platform(&again, &stub.gate, &home, Some(&user_home), &mut io, true).await.is_err(), "an existing binding file is never reused");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    let seen = stub.seen.lock().unwrap();
    assert!(seen.iter().any(|r| r.starts_with("POST /ragon/v1/bindings {\"chat_kind\":\"signal\"} ") && r.ends_with("Bearer at")));
    assert!(seen.iter().any(|r| r.starts_with("POST /ragon/v1/bindings/redeem ") && r.contains("+15550001") && r.ends_with("Bearer sk-ragon-svc")));
    assert!(!seen.iter().any(|r| r.contains("sk-wrong")), "no other key is ever sent");
}

/// With the primary check on, the CLI sends the password in the authenticated pairing request.
#[test]
async fn pair_signal_submits_the_password_to_the_primary_check() {
    let stub = stub(&["signal-password"]);
    let (base, home) = (tempdir("pair-signal-primary"), tempdir("pair-signal-primary-home"));
    let profile = base.join("profile");
    let config = profile.join(".config/dreamference");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("service-key"), "sk-ragon-svc\n").unwrap();
    let file = base.join("binding.json");
    let args = ["signal", "--identity", "+15550001", "--out", file.to_str().unwrap()];
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;

    let (code, out) = pair_in(&args, &stub, &home, &profile, "wrong\n").await;
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("The password is wrong."));
    assert!(!file.exists());
    assert!(!stub.seen.lock().unwrap().iter().any(|r| r.starts_with("POST /ragon/v1/bindings/redeem ")));

    let (code, out) = pair_in(&args, &stub, &home, &profile, "right\n").await;
    assert_eq!(code, 0, "{out}");
    assert!(file.is_file());
    let seen = stub.seen.lock().unwrap();
    let grant_count = seen.iter().filter(|r| r.starts_with("POST /oauth/token ")).count();
    let pairing_count = seen.iter().filter(|r| r.starts_with("POST /ragon/v1/bindings ") && r.ends_with("Bearer at")).count();
    assert_eq!(grant_count, 1, "only the initial sign-in uses the password grant");
    assert_eq!(pairing_count, 2, "both attempts reached the primary's pairing check");
}

/// A person who signs in only with the company account pairs Signal from the live session: no
/// password is asked and none is sent, the code is still minted and redeemed as for anyone else.
#[test]
async fn pair_signal_from_a_company_only_session_asks_no_password() {
    let stub = stub(&["company-only"]);
    let (base, home) = (tempdir("pair-signal-company"), tempdir("pair-signal-company-home"));
    let user_home = base.join("users/ann");
    std::fs::create_dir_all(user_home.join(".config/dreamference")).unwrap();
    std::fs::write(user_home.join(".config/dreamference/service-key"), "sk-ragon-svc\n").unwrap();
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let file = base.join("binding.json");
    let args = ["signal", "--identity", "+15550001", "--out", file.to_str().unwrap()];
    let (code, out) = pair_in(&args, &stub, &home, &user_home, "").await;
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("no password is asked") && !out.contains("Password for"), "{out}");
    let binding: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(binding["username"], "ann");
    let seen = stub.seen.lock().unwrap();
    let grants = seen.iter().filter(|r| r.starts_with("POST /oauth/token") && r.contains("\"password\"")).count();
    assert_eq!(grants, 1, "only the earlier login sent a password: {seen:?}");
    assert!(seen.iter().any(|r| r.starts_with("POST /ragon/v1/bindings {\"chat_kind\":\"signal\"} ")));
}

/// The launcher's own entry, `run_pair` (lib.rs), with CODEX_HOME outside the profile: the key is
/// read from the OS profile (this case's private HOME and USERPROFILE), never beside CODEX_HOME.
#[test]
async fn pair_signal_from_the_launcher_reads_the_key_in_the_os_profile() {
    let stub = stub(&[]);
    let profile = PathBuf::from(std::env::var_os("HOME").unwrap());
    assert_eq!(std::env::var_os("USERPROFILE").map(PathBuf::from), Some(profile.clone()));
    assert_eq!(commands::user_profile(), Some(profile.clone()));
    let base = tempdir("pair-run");
    let home = base.join("apps/ragon-home");
    std::fs::create_dir_all(&home).unwrap();
    assert!(!home.starts_with(profile.join(".ragon")) && home.parent() != Some(profile.as_path()));
    std::fs::create_dir_all(base.join("apps/.config/dreamference")).unwrap();
    std::fs::write(base.join("apps/.config/dreamference/service-key"), "sk-wrong-app-parent\n").unwrap();
    std::fs::create_dir_all(profile.join(".config/dreamference")).unwrap();
    std::fs::write(profile.join(".config/dreamference/service-key"), "sk-ragon-svc\n").unwrap();
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let file = base.join("binding.json");
    let args: Vec<String> = ["signal", "--identity", "+15550001", "--out", file.to_str().unwrap()].iter().map(|a| (*a).to_string()).collect();
    let mut input = Cursor::new(b"right\n".to_vec());
    let mut out = Vec::new();
    let outcome = {
        let mut io = Io { input: &mut input, out: &mut out, tty: false };
        commands::run_pair(&args, &stub.gate, &home, &mut io).await.unwrap()
    };
    let out = String::from_utf8(out).unwrap();
    assert_eq!(outcome.code, 0, "{out}");
    let seen = stub.seen.lock().unwrap();
    assert!(seen.iter().any(|r| r.starts_with("POST /ragon/v1/bindings/redeem ") && r.ends_with("Bearer sk-ragon-svc")), "{seen:?}");
    assert!(!seen.iter().any(|r| r.contains("sk-wrong")), "no other key is ever sent");
}

/// A binding file goes only to a volume that keeps its DACL (NTFS sets FILE_PERSISTENT_ACLS;
/// FAT32 and exFAT do not), whatever else the volume can do.
#[test]
async fn a_secret_file_needs_a_volume_that_keeps_permissions() {
    const NTFS: u32 = 0x03E7_06FF;
    const FAT32: u32 = 0x0002_0206;
    const EXFAT: u32 = 0x0002_0206 | 0x0000_0004;
    assert!(commands::volume_keeps_acls(NTFS));
    assert!(commands::volume_keeps_acls(commands::FILE_PERSISTENT_ACLS));
    for flags in [0, FAT32, EXFAT, !commands::FILE_PERSISTENT_ACLS] {
        assert!(!commands::volume_keeps_acls(flags), "{flags:#x}");
    }
}

/// Windows, on a volume without file permissions (a box proof formats a FAT32 VHD and names a
/// folder on it in RAGON_TEST_NO_ACL_DIR): the secret file is refused and nothing is left there.
#[cfg(windows)]
#[test]
#[ignore = "needs a FAT32 or exFAT folder in RAGON_TEST_NO_ACL_DIR (box proof)"]
async fn a_secret_file_is_refused_on_a_volume_without_permissions() {
    let dir = PathBuf::from(std::env::var("RAGON_TEST_NO_ACL_DIR").unwrap());
    let file = dir.join(format!("binding-{}.json", std::process::id()));
    let err = commands::create_secret_file(&file).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::Unsupported, "{err}");
    assert!(err.to_string().contains("keeps no file permissions"), "{err}");
    assert!(!file.exists(), "nothing is left behind");
    // On the ordinary temp folder (NTFS) the same call succeeds.
    let ok = std::env::temp_dir().join(format!("binding-ntfs-{}.json", std::process::id()));
    drop(commands::create_secret_file(&ok).unwrap());
    std::fs::remove_file(&ok).unwrap();
}

/// Without a platform private-file writer for Signal (neither Unix nor Windows), `ragon pair signal` refuses
/// before contacting the gate or creating `--out` with inherited permissions.
#[test]
async fn pair_signal_refuses_without_writing_binding_when_platform_lacks_private_writer() {
    let stub = stub(&[]);
    let base = tempdir("pair-signal-gated");
    let home = base.join(".ragon");
    std::fs::create_dir_all(base.join(".config/dreamference")).unwrap();
    std::fs::write(base.join(".config/dreamference/service-key"), "sk-ragon-svc\n").unwrap();
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    stub.seen.lock().unwrap().clear();

    let file = base.join("binding.json");
    let args: Vec<String> = ["signal", "--identity", "+15550001", "--out", file.to_str().unwrap()]
        .iter()
        .map(|a| (*a).to_string())
        .collect();
    let mut input = Cursor::new(b"right\n".to_vec());
    let mut out = Vec::new();
    let outcome = {
        let mut io = Io { input: &mut input, out: &mut out, tty: false };
        commands::run_pair_for_platform(&args, &stub.gate, &home, Some(&base), &mut io, false).await.unwrap()
    };
    let out = String::from_utf8(out).unwrap();
    assert_eq!(outcome.code, 2, "{out}");
    assert!(out.contains("not available on this platform"), "{out}");
    assert!(!file.exists(), "must never create an unprotected binding file");
    assert!(stub.seen.lock().unwrap().is_empty(), "must not mint or redeem a binding code");
}

/// A gate that answers 404 to everything: a node without accounts (0.9.8's default).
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
    #[cfg(any(unix, windows))]
    {
        let (code, out) = pair(&["signal", "--identity", "+15550001", "--out", "/nonexistent/b.json"], &stub, &home).await;
        assert_eq!(code, commands::PAIR_NO_ACCOUNTS, "{out}");
    }
    #[cfg(not(any(unix, windows)))]
    {
        let (code, out) = pair(&["signal", "--identity", "+15550001", "--out", "/nonexistent/b.json"], &stub, &home).await;
        assert_eq!(code, 2, "{out}");
    }
    #[cfg(target_os = "linux")]
    assert_eq!(commands::PAIR_NO_ACCOUNTS, ragon_signal::setup::PAIR_NO_ACCOUNTS, "what `ragon signal setup` reads as accounts off");
    assert!(!home.join("chat/primary.json").exists(), "nothing is written for the bridge");
    // Bound but never listening: connections are refused, and no test that runs beside this one can get the port.
    let closed = tokio::net::TcpSocket::new_v4().unwrap();
    closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let gate = format!("http://{}", closed.local_addr().unwrap());
    let (code, out) = pair(&["telegram"], &Stub { gate, seen: Arc::new(Mutex::new(Vec::new())) }, &home).await;
    assert_eq!((code, out.trim()), (1, "Not signed in. Run ragon login, then ragon pair telegram."));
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

/// Two API keys give two marks, the same key the same one, and the document never holds the key: the
/// desktop window compares the marks before it sends a project's text.
#[test]
async fn status_json_marks_the_api_key_without_telling_it() {
    let (stub, home) = (stub(&[]), tempdir("status-json-key"));
    let first = commands::status_json(&stub.gate, &home, Lang::En).await;
    let id = first["primaryId"].as_str().expect("the primary's id").to_string();
    let mut marks = Vec::new();
    for key in ["sk-ragon-one", "sk-ragon-two", "sk-ragon-one"] {
        let auth = json!({ "version": 2, "active": id, "entries": { id.as_str(): { "OPENAI_API_KEY": key } } });
        std::fs::write(home.join("auth.json"), auth.to_string()).unwrap();
        let doc = commands::status_json(&stub.gate, &home, Lang::En).await;
        assert_eq!(doc["apiKey"], json!(true));
        assert!(!doc.to_string().contains(key), "the key is in the document");
        marks.push(doc["apiKeyId"].as_str().expect("a mark").to_string());
    }
    assert_ne!(marks[0], marks[1]);
    assert_eq!(marks[0], marks[2]);
}

/// A gate that does not answer still gives a document and status 0; the desktop app draws "not
/// reachable" from it instead of failing.
#[test]
async fn status_json_of_an_unreachable_gate_is_still_a_document() {
    // Bound but never listening: connections are refused, and no test that runs beside this one can get the port.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let stub = Stub { gate: format!("http://{}", socket.local_addr().unwrap()), seen: Arc::new(Mutex::new(Vec::new())) };
    let home = tempdir("status-json-down");
    let (outcome, out) = run("login", &["status", "--json"], &stub, &home, "").await;
    assert_eq!(outcome.code, 0, "{out}");
    let doc: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!((&doc["reachable"], &doc["accounts"], &doc["setup"], &doc["signedIn"]), (&json!(false), &json!(false), &json!(false), &json!(false)));
    assert_eq!(doc["lang"].as_str().map(str::len), Some(2));
}

/// An OpenAI-compatible server has no Ragon info route. Desktop may send once status confirms
/// that the server answered without accounts (#4663).
#[test]
async fn status_json_of_a_node_without_accounts_says_so() {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::{method, path}};

    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [{"id": "fixture"}]})))
        .mount(&server).await;
    Mock::given(method("POST")).and(path("/v1/responses"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server).await;
    let stub = Stub { gate: server.uri(), seen: Arc::new(Mutex::new(Vec::new())) };
    let home = tempdir("status-json-off");
    let (outcome, out) = run("login", &["status", "--json"], &stub, &home, "").await;
    assert_eq!(outcome.code, 0, "{out}");
    let doc: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(doc["reachable"], true, "the info route answered 404");
    assert_eq!((&doc["accounts"], &doc["setup"], &doc["signedIn"]), (&json!(false), &json!(false), &json!(false)));
    assert_eq!((&doc["primaryId"], &doc["error"]), (&Value::Null, &Value::Null));
}

/// The 404 above confirms reachability only for an endpoint that was never known as Ragon's. A
/// remembered HTTPS primary that answers 404 for its info route stays not reachable (#4663).
#[test]
async fn status_json_of_a_remembered_https_primary_answering_404_is_unreachable() {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut params = CertificateParams::new(Vec::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let key = KeyPair::generate().unwrap();
    let ca = params.clone().self_signed(&key).unwrap().pem();
    let authority = ca.clone();
    let issuer = rcgen::Issuer::new(params, key);
    let key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec!["127.0.0.1".to_string()]).unwrap().signed_by(&key, &issuer).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf.der().clone()], rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into())
        .unwrap();
    let tls = tokio_rustls::TlsAcceptor::from(Arc::new(config));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gate = format!("https://{}", listener.local_addr().unwrap());
    let gone = Arc::new(AtomicBool::new(false));
    let not_found = Arc::new(AtomicUsize::new(0));
    let (now_gone, answered) = (gone.clone(), not_found.clone());
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (tls, ca, gone, answered) = (tls.clone(), ca.clone(), now_gone.clone(), answered.clone());
            tokio::spawn(async move {
                let Ok(mut stream) = tls.accept(stream).await else { return };
                let mut buf = vec![0u8; 16384];
                let Ok(n) = stream.read(&mut buf).await else { return };
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                let route = request.split_whitespace().nth(1).unwrap_or("");
                let (status, body) = match route {
                    "/ragon/v1/info" if !gone.load(Ordering::SeqCst) => {
                        ("200 OK", json!({"node_id": "11111111-aaaa", "node_name": "box", "accounts": false}).to_string())
                    }
                    "/ragon/v1/ca.pem" if !gone.load(Ordering::SeqCst) => ("200 OK", ca),
                    _ => ("404 Not Found", String::new()),
                };
                if route == "/ragon/v1/info" && status.starts_with("404") {
                    answered.fetch_add(1, Ordering::SeqCst);
                }
                let reply = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = stream.write_all(reply.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let home = tempdir("status-json-remembered-404");
    // Pinned here, so no first contact puts the test's authority into the account's trust store
    // (Windows and macOS keep it wherever HOME points).
    auth::pin::meet(&home, "127.0.0.1", "11111111-aaaa", &authority).unwrap();
    let first = commands::status_json(&gate, &home, Lang::En).await;
    assert_eq!((&first["reachable"], &first["error"]), (&json!(true), &Value::Null), "the remembered primary answers: {first}");

    gone.store(true, Ordering::SeqCst);
    let doc = commands::status_json(&gate, &home, Lang::En).await;
    // Two answers: the first contact's question and the one over the remembered certificate.
    assert_eq!(not_found.load(Ordering::SeqCst), 2, "the 404 was received over the remembered certificate");
    assert_eq!((&doc["reachable"], &doc["primaryId"], &doc["error"]), (&json!(false), &Value::Null, &Value::Null), "{doc}");
}

/// The desktop app's tests draw the window from `tests/fixtures/account-text.json`: the string
/// table in every language. It must be the table itself; `RAGON_WRITE_FIXTURES=1` rewrites it.
#[test]
fn the_desktop_text_fixture_is_the_string_table() {
    // Sorted maps: a build of the whole workspace makes serde_json's own keep the insertion order.
    let mut table = std::collections::BTreeMap::new();
    for lang in Lang::ALL {
        let text: std::collections::BTreeMap<String, String> =
            Key::ALL.iter().map(|key| (format!("{key:?}"), strings::text(lang, *key).to_string())).collect();
        table.insert(lang.code().to_string(), text);
    }
    let want = serde_json::to_string_pretty(&table).unwrap() + "\n";
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/account-text.json");
    if std::env::var_os("RAGON_WRITE_FIXTURES").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &want).unwrap();
    }
    // Line endings are the checkout's business (`core.autocrlf` on Windows); the table has no raw CR.
    let have = std::fs::read_to_string(&path).unwrap_or_default().replace("\r\n", "\n");
    assert!(have == want, "{} is stale: run this test with RAGON_WRITE_FIXTURES=1", path.display());
}
