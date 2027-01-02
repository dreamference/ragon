//! `ragon login`, `login status`, `sessions` and `logout --all` against a stub primary
//! (specs/DREAMFERENCE_AUTH.md §11).

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;
#[path = "../src/auth/test_sign_in.rs"]
#[allow(dead_code)]
mod test_sign_in;
#[path = "support/tls_gate.rs"]
mod tls_gate;

use std::io::{BufRead, BufReader, Cursor, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ragon_launcher::auth;
use ragon_launcher::auth::commands::{self, Cmd, Io};
use ragon_launcher::auth::screen;
use ratatui::{buffer::Buffer, layout::Rect};
use ragon_launcher::auth::strings::{self, Key, Lang};
use ragon_launcher::auth::{pin, store, token_entry};
use serde_json::{Value, json};

fn tempdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-auth-commands-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn jwt(primary: &str, user: &str, role: &str) -> String {
    let enc = |v: Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string());
    format!("{}.{}.sig", enc(json!({"alg": "none"})), enc(json!({"sub": format!("uid-{user}"), "preferred_username": user, "https://ragon.dev/auth": {"org": primary}, "https://api.openai.com/auth": {"chatgpt_plan_type": role, "chatgpt_account_id": format!("uid-{user}")}})))
}

/// A stub primary: answers the routes the commands use and records `METHOD path body`.
struct Stub {
    gate: String,
    /// Its authority; empty for a server without TLS.
    ca_pem: String,
    seen: Arc<Mutex<Vec<String>>>,
    accounts: Arc<AtomicBool>,
}

impl Stub {
    /// A server without TLS, which has no accounts or is none of Ragon's.
    fn plain(gate: String) -> Self {
        Self { gate, ca_pem: String::new(), seen: Arc::default(), accounts: Arc::default() }
    }
}

fn stub(taken: &'static [&'static str]) -> Stub {
    stub_with_setup(taken, true, true)
}

fn stub_with_setup(taken: &'static [&'static str], first_open: bool, local: bool) -> Stub {
    stub_of("p1", taken, first_open, local)
}

/// The primary `id`, whose fingerprint this process confirms at a first contact.
fn stub_of(id: &'static str, taken: &'static [&'static str], first_open: bool, local: bool) -> Stub {
    stub_with_capabilities(id, taken, first_open, local, json!({}))
}

fn stub_with_capabilities(
    id: &'static str,
    taken: &'static [&'static str],
    mut first_open: bool,
    local: bool,
    capabilities: Value,
) -> Stub {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let gate = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let accounts = Arc::new(AtomicBool::new(true));
    let advertised_accounts = accounts.clone();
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
                ("GET", "/ragon/v1/info") => (200, json!({"node_id": id, "node_name": "box", "primary_id": id, "primary_name": "main-box", "accounts": advertised_accounts.load(Ordering::Relaxed), "follows": null})),
                ("POST", "/oauth/token") if parsed["refresh_token"] == "down" => (503, json!({"error": {"message": "authentication server unreachable", "type": "invalid_request_error", "param": null, "code": "accounts_unavailable"}})),
                ("POST", "/oauth/token") if parsed["grant_type"] == "refresh_token" && parsed["refresh_token"] == "rt-old" => {
                    (200, json!({"id_token": jwt(id, "ann", "user"), "access_token": "at", "refresh_token": "rt-new"}))
                }
                ("POST", "/oauth/token") if parsed["grant_type"] == "refresh_token" && parsed["refresh_token"] == "rt" => {
                    (200, json!({"id_token": jwt(id, "ann", "user"), "access_token": "at", "refresh_token": "rt"}))
                }
                ("POST", "/oauth/token") if parsed["password"] == "right" => {
                    (200, json!({"id_token": jwt(id, user, "user"), "access_token": "at", "refresh_token": "rt", "expires_in": 3600, "token_type": "Bearer"}))
                }
                ("POST", "/oauth/token") => (401, json!({"error": "invalid_grant"})),
                ("POST", "/ragon/v1/users") if taken.contains(&user) => (409, json!({"error": "taken"})),
                ("POST", "/ragon/v1/users") => {
                    first_open = false;
                    (200, json!({"id_token": jwt(id, user, "admin"), "access_token": "at", "refresh_token": "rt"}))
                }
                ("GET", "/ragon/v1/setup") => {
                    let mut setup = capabilities.clone();
                    setup["setup"] = json!(first_open);
                    setup["local"] = json!(local);
                    setup["node"] = json!("main-box");
                    (200, setup)
                }
                ("GET", "/ragon/v1/users/me") if auth.ends_with("down") => (401, json!({"error": {"message": "authentication server unreachable", "type": "invalid_request_error", "param": null, "code": "accounts_unavailable"}})),
                ("GET", me) if me.starts_with("/ragon/v1/users/me") && auth.ends_with("dead") => (401, json!({"error": "invalid_token"})),
                ("GET", "/ragon/v1/users/me") if auth.contains("sk-ragon-answers-") => (auth.rsplit('-').next().unwrap().parse().unwrap(), json!({})),
                ("GET", "/ragon/v1/users/me") if auth.ends_with("at") => (200, json!({"username": "ann", "role": "user"})),
                ("GET", "/ragon/v1/users/me") => (200, json!({"username": "bot", "role": "user"})),
                ("GET", "/ragon/v1/users/me/sign-in-methods") if taken.contains(&"signal-password") => {
                    (200, json!({"password": true, "company": null, "signal_pairing_password": true}))
                }
                ("GET", "/ragon/v1/users/me/sign-in-methods") if taken.contains(&"company-only") => {
                    (200, json!({"password": false, "company": {"issuer": "https://idp.test", "subject": "ab\u{2026}yz"}, "available": true}))
                }
                ("GET", "/ragon/v1/bindings?limit=1000") if taken.contains(&"paged-bindings") => (
                    200,
                    json!({"bindings": [
                        {"id": "b-telegram", "chat_kind": "telegram", "chat_identity": "+15551234567"},
                        {"id": "b-other", "chat_kind": "signal", "chat_identity": "+15557654321"},
                    ], "next": "100_2"}),
                ),
                ("GET", "/ragon/v1/bindings?limit=1000&after=100_2") => (200, json!({"bindings": [
                    {"id": "b-signal", "chat_kind": "signal", "chat_identity": "+15551234567"},
                ]})),
                ("GET", "/ragon/v1/bindings?limit=1000") if taken.contains(&"huge-bindings") => (200, json!({
                    "bindings": [{"id": "b-signal", "chat_kind": "signal", "chat_identity": "+15551234567"}],
                    "pad": "x".repeat(16 * 1024 * 1024),
                })),
                ("GET", "/ragon/v1/bindings?limit=1000") |
                ("GET", "/ragon/v1/bindings") => (200, json!({"bindings": [
                    {"id": "b-telegram", "chat_kind": "telegram", "chat_identity": "+15551234567"},
                    {"id": "b-other", "chat_kind": "signal", "chat_identity": "+15557654321"},
                    {"id": "b-signal", "chat_kind": "signal", "chat_identity": "+15551234567"},
                ]})),
                ("GET", "/ragon/v1/users/me/sessions") => (
                    200,
                    json!({"sessions": [
                        {"id": 7, "client_id": "ragon-cli", "machine": "laptop", "created": 1.5, "last_use": 1700000000.25, "current": true},
                        {"id": 9, "client_id": "ragon-desktop", "machine": "phone", "created": 2.5, "last_use": null, "current": false}]}),
                ),
                ("POST", "/ragon/v1/bindings/redeem") if auth.ends_with("sk-ragon-svc") && parsed["code"] == "ABC234" => {
                    let key = if taken.contains(&"large-binding") { "x".repeat(60_000) } else { "sk-ragon-bound".into() };
                    (200, json!({"id": "b1", "username": "ann", "key": key, "chat_kind": parsed["chat_kind"], "chat_identity": parsed["chat_identity"]}))
                }
                ("POST", "/ragon/v1/bindings/redeem") => (401, json!({"error": "invalid_token"})),
                ("POST", "/ragon/v1/bindings") if taken.contains(&"signal-password") && parsed["password"] != "right" => {
                    (403, json!({"error": {"code": "invalid_password", "message": "The password is wrong."}}))
                }
                ("POST", "/ragon/v1/bindings") => (200, json!({"code": "ABC234", "chat_kind": parsed["chat_kind"], "expires_in": 3600})),
                ("DELETE", _) | ("POST", "/oauth/revoke") => (200, json!({})),
                _ => (404, json!({})),
            };
            let text = answer.to_string();
            let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
        }
    });
    let front = tls_gate::TlsGate::before(&gate);
    // SAFETY: each test runs in a process of its own.
    unsafe { std::env::set_var("RAGON_CLUSTER_FINGERPRINT", pin::fingerprint(&front.ca_pem)) };
    Stub { gate: front.gate, ca_pem: front.ca_pem, seen, accounts }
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
    let tokens = entry(&home)["tokens"].clone();
    assert_eq!(tokens["refresh_token"], "rt-new");
}

#[test]
fn the_forms_are_parsed_and_every_sign_in_is_the_launchers_own() {
    let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    assert_eq!(commands::parse_login(&[]), Ok(Cmd::Screen));
    assert_eq!(commands::parse_login(&args(&["--create"])), Ok(Cmd::CreateScreen));
    assert_eq!(
        commands::parse_login(&args(&["--username", "ann", "--password-stdin"])),
        Ok(Cmd::Password { username: "ann".into(), create: false, stdin: true })
    );
    assert!(commands::parse_login(&args(&["--password-stdin"])).is_err());
    assert_eq!(commands::parse_login(&args(&["status"])), Ok(Cmd::Status));
    assert!(commands::parse_login(&args(&["status", "--all"])).is_err(), "there is one sign-in");
    assert_eq!(commands::parse_login(&args(&["status", "--json"])), Ok(Cmd::StatusJson));
    assert!(commands::parse_login(&args(&["--reset-pin"])).is_err());
    assert_eq!(commands::parse_sessions(&args(&["--revoke", "s1"])), Ok(Cmd::Sessions { revoke: Some("s1".into()) }));
    assert_eq!(commands::parse_logout(&args(&["--all"])), Cmd::LogoutAll);
    assert_eq!(commands::parse_login(&args(&["--device-auth"])), Ok(Cmd::Device));
    assert_eq!(commands::parse_login(&args(&["--with-api-key"])), Ok(Cmd::Key));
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
    for form in ["--create", "--username", "--password-stdin", "--device-auth", "--with-api-key", "status [--json]", "sessions [--revoke <id>]", "--primary", "--fingerprint", "--replace"] {
        assert!(login.contains(form), "{form} is missing: {login}");
    }
    assert_eq!(commands::help("login", &args(&["status"])), None);
    assert_eq!(commands::help("logout", &[]), None);
}

#[test]
async fn password_stdin_signs_in_and_status_names_the_user() {
    let (stub, home) = (stub(&[]), tempdir("signin"));
    let (outcome, out) = run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    assert_eq!(outcome.code, 0, "{out}");
    assert!(out.contains("Signed in as ann (user) at box (accounts kept by main-box)"), "{out}");
    let record = store::primary(&home).unwrap().unwrap();
    assert_eq!((record.primary_id.as_str(), record.kind), ("p1", Some(store::Kind::Account)));
    assert_eq!(record.authority_sha256, pin::fingerprint(&stub.ca_pem));
    assert_eq!(entry(&home)["tokens"]["refresh_token"], "rt");
    assert_eq!(entry(&home)["tokens"]["account_id"], "uid-ann", "Codex refreshes only an entry with its account id");
    let seen = stub.seen.lock().unwrap().join("\n");
    assert!(seen.contains("\"password\":\"right\""), "the password reaches the gate in the body only");
    let (status, line) = run("login", &["status"], &stub, &home, "").await;
    assert_eq!((status.code, line.contains("Signed in as ann (user) at box")), (0, true), "{line}");
    assert_eq!(doctor(&home), "signed in as ann (user)");
}

/// The credential file as it is.
fn entry(home: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(home.join("auth.json")).unwrap()).unwrap()
}

/// The first line of an answer: `login status` says the primary's fingerprint below it.
fn first_line(out: &str) -> &str {
    out.lines().next().unwrap_or_default()
}

#[test]
async fn a_file_of_an_older_release_is_signed_out_and_stays_until_a_sign_in() {
    for old in [
        json!({"version": 2, "active": "p1", "entries": {"p1": token_entry(&jwt("p1", "ann", "user"), "at", "rt")}}),
        token_entry(&jwt("p1", "ann", "user"), "at", "rt"),
        json!({"OPENAI_API_KEY": "key-of-nobody"}),
    ] {
        let (stub, home) = (stub(&[]), tempdir("older"));
        std::fs::write(home.join("auth.json"), old.to_string()).unwrap();
        assert!(matches!(auth::start(&stub.gate, &home, false).await, Ok(true)), "the start goes on");
        let (status, line) = run("login", &["status"], &stub, &home, "").await;
        assert_eq!((status.code, first_line(&line)), (1, "Not signed in. Run ragon login."));
        assert_eq!(entry(&home), old, "nothing changed the file");
        let confirmed = store::primary(&home).unwrap().unwrap();
        assert_eq!((confirmed.primary_id.as_str(), confirmed.kind), ("p1", None));
        let full = pin::fingerprint(&stub.ca_pem);
        let (outcome, out) = run("login", &["--fingerprint", &full, "--json"], &stub, &home, "").await;
        assert!(outcome.code == 0 && out.contains(r#""ok":true"#), "{out}");
        assert_eq!(entry(&home), old, "a confirmation is no sign-in");
        assert!(!stub.seen.lock().unwrap().iter().any(|request| request.contains("Bearer")), "nothing of it was sent");
        let (outcome, out) = run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
        assert_eq!(outcome.code, 0, "{out}");
        assert_eq!(entry(&home)["tokens"]["refresh_token"], "rt");
        assert!(entry(&home).get("entries").is_none());
    }
}

#[test]
async fn a_sign_in_at_another_primary_takes_the_place_of_the_first_only_when_agreed() {
    let (first, home) = (stub(&[]), tempdir("another"));
    let sign_in = ["--username", "ann", "--password-stdin"];
    run("login", &sign_in, &first, &home, "right\n").await;
    let before = (entry(&home), store::primary(&home).unwrap());
    let second = stub_of("p2", &[], true, true);
    let (outcome, out) = run("login", &sign_in, &second, &home, "right\n").await;
    assert_eq!(outcome.code, 1, "{out}");
    assert!(out.contains("--replace"), "{out}");
    assert_eq!((entry(&home), store::primary(&home).unwrap()), before);
    assert!(!second.seen.lock().unwrap().iter().any(|request| request.contains("right")), "no password was sent");

    let agreed = ["--replace", "--username", "ann", "--password-stdin"];
    let (outcome, out) = run("login", &agreed, &second, &home, "right\n").await;
    assert_eq!(outcome.code, 0, "{out}");
    assert_eq!(store::primary(&home).unwrap().unwrap().primary_id, "p2");
    assert_eq!(first.seen.lock().unwrap().iter().filter(|request| request.contains("right")).count(), 1);
}

fn asked(stub: &Stub, what: &str) -> usize {
    stub.seen.lock().unwrap().iter().filter(|request| request.starts_with(what)).count()
}

fn reach_at(gate: &str) {
    // SAFETY: each test runs in a process of its own.
    unsafe { std::env::set_var("DREAMFERENCE_VLLM_HOST", gate) };
}

#[test]
async fn a_replaced_sign_in_is_ended_at_its_own_primary() {
    let (first, home) = (stub(&[]), tempdir("ended"));
    run("login", &["--username", "ann", "--password-stdin"], &first, &home, "right\n").await;
    let second = stub_of("p2", &[], true, true);
    reach_at(&first.gate);
    let agreed = ["--replace", "--username", "ann", "--password-stdin"];
    let (outcome, out) = run("login", &agreed, &second, &home, "right\n").await;
    assert_eq!(outcome.code, 0, "{out}");
    let revoked: Vec<String> = first.seen.lock().unwrap().iter().filter(|r| r.starts_with("POST /oauth/revoke")).cloned().collect();
    assert_eq!(revoked.len(), 1, "{revoked:?}");
    assert!(revoked[0].contains("\"token\":\"rt\""), "{revoked:?}");
    assert_eq!(asked(&second, "POST /oauth/revoke"), 0);
}

#[test]
async fn the_same_person_signs_in_again_without_a_question_and_another_one_only_when_agreed() {
    let (stub, home) = (stub(&[]), tempdir("again"));
    let sign_in = |name: &'static str| ["--username", name, "--password-stdin"];
    for _ in 0..2 {
        let (outcome, out) = run("login", &sign_in("ann"), &stub, &home, "right\n").await;
        assert_eq!(outcome.code, 0, "{out}");
    }
    assert_eq!(asked(&stub, "POST /oauth/revoke"), 0);
    let before = entry(&home);
    let grants = asked(&stub, "POST /oauth/token");
    let (outcome, out) = run("login", &sign_in("bob"), &stub, &home, "right\n").await;
    assert_eq!(outcome.code, 1, "{out}");
    assert!(out.contains("--replace"), "{out}");
    assert_eq!((entry(&home), asked(&stub, "POST /oauth/token")), (before.clone(), grants), "nothing was asked for");

    // Who signs in is known only after the grant here: that grant does not stay open.
    let primary = commands::connect(&stub.gate, &home).await.unwrap();
    let refused = primary.sign_in("bob", "right").await.unwrap().unwrap_err();
    assert!(refused.contains("--replace"), "{refused}");
    assert_eq!((entry(&home), asked(&stub, "POST /oauth/revoke")), (before, 1));

    let (outcome, out) = run("login", &["--replace", "--username", "bob", "--password-stdin"], &stub, &home, "right\n").await;
    assert_eq!(outcome.code, 0, "{out}");
    assert_eq!(asked(&stub, "POST /oauth/revoke"), 2, "the session of the first account is ended");
    assert_eq!(store::status(&home).unwrap().unwrap().user.as_deref(), Some("bob"));
}

#[test]
async fn a_key_that_the_primary_does_not_know_changes_nothing() {
    let (stub, home) = (stub(&[]), tempdir("mistyped"));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let before = (entry(&home), store::primary(&home).unwrap());
    for key in ["dead", "answers-302", "answers-403", "answers-404", "answers-429", "answers-503"] {
        let (outcome, out) = run("login", &["--replace", "--with-api-key"], &stub, &home, &format!("sk-ragon-{key}\n")).await;
        assert_eq!(outcome.code, 1, "{key}: {out}");
        assert_eq!((entry(&home), store::primary(&home).unwrap()), before, "{key}");
    }
    assert_eq!(asked(&stub, "POST /oauth/revoke"), 0);
}

#[test]
async fn a_confirmed_primary_is_named_and_another_fingerprint_binds_nothing() {
    let (stub, home) = (stub(&[]), tempdir("confirmed"));
    let full = pin::fingerprint(&stub.ca_pem);
    let (outcome, out) = run("login", &["--fingerprint", &"0".repeat(64)], &stub, &home, "").await;
    assert_eq!(outcome.code, 1, "{out}");
    assert!(store::primary(&home).unwrap().is_none());
    let (outcome, out) = run("login", &["--fingerprint", &full], &stub, &home, "").await;
    assert_eq!(outcome.code, 0, "{out}");
    assert!(out.contains("main-box"), "{out}");
    assert_eq!(store::primary(&home).unwrap().unwrap().authority_sha256, full);
}

#[test]
async fn sign_out_removes_a_file_that_no_record_binds() {
    for (name, record) in [("old", None), ("damaged", Some("{"))] {
        let home = tempdir(&format!("unbound-{name}"));
        std::fs::write(home.join("auth.json"), r#"{"version":2,"entries":{"p1":{"tokens":{"access_token":"at"}}}}"#).unwrap();
        if let Some(text) = record {
            std::fs::write(home.join("primary.json"), text).unwrap();
        }
        let nobody = Stub::plain(String::new());
        let (outcome, out) = run("logout", &[], &nobody, &home, "").await;
        assert_eq!(outcome.code, 0, "{out}");
        assert!(!home.join("auth.json").exists() && !home.join("primary.json").exists(), "{name}");
    }
}

#[test]
async fn a_start_with_the_file_of_an_older_release_goes_on_signed_out_and_leaves_it_alone() {
    let (stub, home) = (stub(&[]), tempdir("old-start"));
    let old = r#"{"version":2,"entries":{"p1":{"tokens":{"access_token":"at","refresh_token":"rt"}}}}"#;
    std::fs::write(home.join("auth.json"), old).unwrap();
    assert!(auth::start(&stub.gate, &home, false).await.unwrap());
    assert_eq!(std::fs::read_to_string(home.join("auth.json")).unwrap(), old);
    assert_eq!(std::env::var(store::SESSION_ENV).unwrap(), store::SIGNED_OUT);
    let seen = stub.seen.lock().unwrap();
    assert!(!seen.iter().any(|request| request.contains("Bearer") || request.contains("rt")), "{seen:?}");
}

/// A server without TLS that says it is `p1` without accounts, and the requests it was sent.
fn plain_without_accounts() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let gate = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            stream.set_read_timeout(Some(std::time::Duration::from_secs(1))).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            // A TLS greeting is no text: only a request in the clear is counted.
            if reader.read_line(&mut request).is_err() || !request.contains(" HTTP/1.1") {
                continue;
            }
            let mut head = request;
            while reader.read_line(&mut head).is_ok_and(|read| read > 2) {}
            log.lock().unwrap().push(head);
            let text = json!({"node_id": "p1", "node_name": "box", "primary_id": "p1", "primary_name": "main-box", "accounts": false, "follows": null}).to_string();
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
        }
    });
    (gate, seen)
}

#[test]
async fn with_a_record_no_accounts_counts_only_from_the_proven_primary() {
    let (stub, home) = (stub(&[]), tempdir("plain-bound"));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let before = entry(&home);
    let (gate, seen) = plain_without_accounts();
    assert!(auth::start(&gate, &home, false).await.is_err());
    assert_eq!(entry(&home), before);
    let seen = seen.lock().unwrap();
    assert!(seen.iter().all(|r| r.starts_with("GET /ragon/v1/info ") && !r.to_ascii_lowercase().contains("authorization")), "{seen:?}");
}

#[test]
async fn without_a_record_a_plain_server_without_accounts_starts() {
    let home = tempdir("plain-unbound");
    let (gate, _) = plain_without_accounts();
    assert!(!auth::start(&gate, &home, false).await.unwrap());
    assert!(store::primary(&home).unwrap().is_none());
}

#[test]
async fn a_sign_in_on_the_screen_is_the_running_sessions_own_after_another_program_changed_it() {
    let (stub, home) = (stub(&[]), tempdir("own-session"));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    reach_at(&stub.gate);
    assert!(auth::start(&stub.gate, &home, false).await.unwrap());
    assert_eq!(auth::bearer(&home, None).as_deref(), Some("at"));
    // Another program replaces the sign-in: this session has none any more.
    let bound = store::primary(&home).unwrap();
    let mut next = bound.clone().unwrap();
    (next.kind, next.generation) = (None, None);
    store::replace(&home, bound.as_ref(), next, &token_entry(&jwt("p1", "bob", "user"), "of-bob", "rt-bob"), true).unwrap();
    assert_eq!(auth::bearer(&home, None), None);
    let (outcome, out) = run("login", &["--replace", "--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    assert_eq!(outcome.code, 0, "{out}");
    assert_eq!(auth::bearer(&home, None).as_deref(), Some("at"));
}

/// Sets fields of the stored entry's tokens, as an older launcher or a revoked session left them.
fn edit_tokens(home: &Path, fields: Value) {
    let mut entry = entry(home);
    for (key, value) in fields.as_object().unwrap() {
        entry["tokens"][key] = value.clone();
    }
    std::fs::write(home.join("auth.json"), entry.to_string()).unwrap();
}

#[test]
async fn a_refresh_fills_in_a_missing_account_id() {
    let (stub, home) = (stub(&[]), tempdir("repair"));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    edit_tokens(&home, json!({"account_id": null, "access_token": "dead"}));
    let (status, line) = run("sessions", &[], &stub, &home, "").await;
    assert_eq!(status.code, 0, "{line}");
    let tokens = entry(&home)["tokens"].clone();
    assert_eq!((tokens["access_token"].as_str(), tokens["account_id"].as_str()), (Some("at"), Some("uid-ann")));
}

#[test]
async fn status_of_a_session_that_cannot_be_refreshed_says_it_expired() {
    let (stub, home) = (stub(&[]), tempdir("expired"));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    edit_tokens(&home, json!({"access_token": "dead", "refresh_token": "revoked"}));
    let (status, line) = run("login", &["status"], &stub, &home, "").await;
    assert_eq!((status.code, first_line(&line)), (1, "Session expired at box (accounts kept by main-box). Run ragon login."));
    // A refusal the refresh cures is a good session.
    edit_tokens(&home, json!({"refresh_token": "rt"}));
    let (status, line) = run("login", &["status"], &stub, &home, "").await;
    assert_eq!((status.code, first_line(&line)), (0, "Signed in as ann (user) at box (accounts kept by main-box)"));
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
    assert_eq!(first_line(&line), "Not signed in. Run ragon login.");
    assert_eq!(doctor(&home), "not signed in (run ragon login)");
}

#[test]
async fn create_names_the_first_admin_and_a_taken_name_is_refused() {
    let (stub, home) = (stub(&["bob"]), tempdir("create"));
    let (outcome, out) = run("login", &["--create", "--username", "ann", "--password-stdin"], &stub, &home, "pw\n").await;
    assert_eq!(outcome.code, 0, "{out}");
    assert!(out.contains("You are the first user of main-box and its admin."), "{out}");
    assert_eq!(entry(&home)["tokens"]["account_id"], "uid-ann");
    let (outcome, out) = run("login", &["--create", "--username", "bob", "--password-stdin"], &stub, &tempdir("taken"), "pw\n").await;
    assert_eq!(outcome.code, 1);
    assert!(out.contains("That username is taken."), "{out}");
}

#[test]
async fn the_screen_reads_the_choice_then_the_form() {
    let (stub, home) = (stub(&[]), tempdir("screen"));
    // The screen with the choices is the one a user who turned pairing off keeps.
    write_pairing_switch(false);
    let (outcome, out) = run("login", &[], &stub, &home, "1\nann\nright\n").await;
    assert_eq!(outcome.code, 0, "{out}");
    assert!(out.contains("Sign in to box") && out.contains("2. Create an account on main-box"), "{out}");
    let (outcome, out) = run("login", &[], &stub, &tempdir("screen3"), "9\n").await;
    assert_eq!((outcome.code, outcome.forward), (1, None), "{out}");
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

    let before = (entry(&home), store::primary(&home).unwrap());
    write_pairing_switch(true);
    let (status, line) = run("login", &["status"], &stub, &home, "").await;
    assert_eq!(status.code, 0, "{line}");
    assert!(line.contains("Signed in as ann (user) at box"), "{line}");
    assert_eq!((entry(&home), store::primary(&home).unwrap()), before);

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
    assert_eq!(entry(&clean)["tokens"]["access_token"], "at");

    let (outcome, line) = run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    assert_eq!(outcome.code, 0, "{line}");
    assert!(!line.contains("Username: ") && !line.contains("Password: "));
    assert!(stub.seen.lock().unwrap().iter().any(|request| {
        request.starts_with("GET /ragon/v1/users/me ") && request.ends_with("Bearer at")
    }), "the signed-in client must authorize a request with its bearer");
    let other = tempdir("client-other-ways");
    let (outcome, out) = run("login", &[], &stub, &other, "\x1b\n1\nann\nright\n").await;
    assert_eq!(outcome.code, 0, "{out}");
    assert!(out.contains("Press Enter with no name for other ways to sign in"), "{out}");
    assert!(out.contains("Choose 1-4: "), "{out}");
    assert_no_client_enrolment(&stub);
}

#[test]
async fn client_login_with_no_name_opens_other_sign_in_methods() {
    let (stub, home) = (stub_with_setup(&[], false, false), tempdir("client-empty-name"));
    write_pairing_switch(true);
    let (outcome, out) = run("login", &[], &stub, &home, "\n1\nann\nright\n").await;
    assert!(out.contains("Choose 1-4: "), "{out}");
    assert_eq!(outcome.code, 0, "{out}");
    assert!(out.contains("Signed in as ann (user) at box"), "{out}");
}

#[test]
async fn plain_client_login_offers_company_and_hides_creation_when_required() {
    let stub = stub_with_capabilities(
        "p1",
        &[],
        false,
        false,
        json!({"company": true, "create_account": false}),
    );
    let home = tempdir("client-company-prompt");
    write_pairing_switch(true);
    let (outcome, out) = run("login", &[], &stub, &home, "\x1b\n2\n").await;
    assert!(out.contains("  5. Sign in with company account"), "{out}");
    assert!(out.contains("Choose 1, 3, 4 or 5: "), "{out}");
    assert!(!out.contains("Create an account") && !out.contains("Password: "), "{out}");
    assert_eq!(outcome.code, 1, "{out}");
    assert_eq!(asked(&stub, "POST /ragon/v1/users "), 0);
}

fn onboarding_text() -> String {
    let area = Rect::new(0, 0, 100, 20);
    let mut buffer = Buffer::empty(area);
    assert!(screen::render(true, false, area, &mut buffer));
    buffer.content.iter().map(|cell| cell.symbol()).collect()
}

#[test]
async fn client_onboarding_hides_creation_when_setup_disables_it() {
    let stub = stub_with_capabilities(
        "p1",
        &[],
        false,
        false,
        json!({"company": true, "create_account": false}),
    );
    let home = tempdir("client-company-picker");
    write_pairing_switch(true);
    assert!(auth::start(&stub.gate, &home, true).await.unwrap());
    assert!(onboarding_text().contains("Username:"));
    assert_eq!(
        screen::key(true, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), || {}),
        screen::HANDLED,
    );
    let picker = onboarding_text();
    assert!(picker.contains("Sign in with company account"), "{picker}");
    assert!(!picker.contains("Create an account"), "{picker}");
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

    let (outcome, out) = run("login", &[], &stub, &home, "1\n\nfixture-wrong\n").await;
    assert_eq!(outcome.code, 1, "{out}");
    assert!(out.contains("Choose 1-4: Username: Password: "), "{out}");
    assert!(out.contains("Wrong username or password."), "{out}");
}

#[test]
async fn a_client_waits_for_the_first_account_on_the_node() {
    let (stub, home) = (stub_with_setup(&[], true, false), tempdir("first-elsewhere"));
    write_pairing_switch(true);
    assert!(!auth::start(&stub.gate, &home, true).await.unwrap());
    assert!(!screen::typing());
    assert!(!home.join("auth.json").exists());
    assert_no_client_enrolment(&stub);
}

#[test]
async fn the_upgraded_client_onboards_with_credentials() {
    let (stub, home) = (stub_with_setup(&[], false, false), tempdir("client-upgrade-on"));
    write_pairing_switch(true);
    std::fs::write(home.join("history.jsonl"), "").unwrap();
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
        assert_eq!(home.join("auth.json").exists(), password == "right");
    }

    assert_eq!(store::primary(&home).unwrap().unwrap().primary_id, "p1");
    assert_eq!(entry(&home)["tokens"]["access_token"], "at");
    let (status, line) = run("login", &["status"], &stub, &home, "").await;
    assert_eq!(status.code, 0, "{line}");
    assert!(line.contains("Signed in as ann (user) at box"), "{line}");
    assert!(stub.seen.lock().unwrap().iter().any(|request| {
        request.starts_with("GET /ragon/v1/users/me ") && request.ends_with("Bearer at")
    }));
    assert_no_client_enrolment(&stub);
}

#[test]
async fn a_key_is_kept_for_its_primary_until_the_sign_out() {
    let (stub, home) = (stub(&[]), tempdir("key"));
    let (outcome, _) = run("login", &["--with-api-key"], &stub, &home, "key-of-another-service\n").await;
    assert_ne!(outcome.code, 0);
    assert!(!home.join("auth.json").exists());
    let (outcome, out) = run("login", &["--with-api-key"], &stub, &home, "sk-ragon-fixture\n").await;
    assert_eq!((outcome.code, outcome.forward), (0, None), "{out}");
    assert_eq!(entry(&home)["OPENAI_API_KEY"], "sk-ragon-fixture");
    assert_eq!(store::primary(&home).unwrap().unwrap().kind, Some(store::Kind::Key));
    let (outcome, out) = run("logout", &[], &stub, &home, "").await;
    assert_eq!((outcome.code, outcome.forward), (0, None), "{out}");
    assert!(!home.join("auth.json").exists() && store::primary(&home).unwrap().is_none());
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
    assert!(out.contains("session 7  laptop  ragon-cli  last used 2023-11-14 22:13:20 UTC  (this session)"), "{out}");
    assert!(out.contains("session 9  phone  ragon-desktop  last used never"), "{out}");
    assert!(!out.contains("binding"), "{out}");
    let (outcome, out) = run("sessions", &["--revoke", "9"], &stub, &home, "").await;
    assert_eq!(outcome.code, 0, "{out}");
    assert!(stub.seen.lock().unwrap().iter().any(|r| r.starts_with("DELETE /ragon/v1/users/me/sessions/9 ") && r.ends_with("Bearer at")));
}

#[test]
async fn logout_all_deletes_the_sessions_then_the_stored_sign_in() {
    let (stub, home) = (stub(&[]), tempdir("logoutall"));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let (outcome, out) = run("logout", &["--all"], &stub, &home, "").await;
    assert_eq!((outcome.code, outcome.forward), (0, None), "{out}");
    assert!(!home.join("auth.json").exists() && store::primary(&home).unwrap().is_none());
    assert!(stub.seen.lock().unwrap().iter().any(|r| r.starts_with("DELETE /ragon/v1/users/me/sessions ")), "all sessions, no key route");
    assert!(!stub.seen.lock().unwrap().iter().any(|r| r.contains("/keys")), "API keys are kept");
}

#[cfg(unix)] // `ragon sync` and its crate are Unix only
#[test]
async fn logout_says_how_to_pair_sync_again() {
    let stub = stub(&[]);
    let cases = [
        ("client", Some(false), Some("To pair sync again, run `ragon web pair` on your node, then `ragon sync enable` on this device.")),
        ("unpaired", None, None),
        ("node", Some(true), Some("To pair sync again, run `ragon sync enable`.")),
    ];

    for (mode, logout_args) in [("plain", &[][..]), ("all", &["--all"][..])] {
        for (role, local, expected_hint) in cases {
            let home = tempdir(&format!("logout-sync-{mode}-{role}"));
            let (login, out) = run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
            assert_eq!(login.code, 0, "{out}");
            if let Some(local) = local {
                ragon_sync::config::DeviceFile {
                    device: "fixture-device".into(),
                    name: "fixture".into(),
                    secret: "fixture".into(),
                    port: 3100,
                    local,
                }.save(&home).unwrap();
            }

            let (outcome, out) = run("logout", logout_args, &stub, &home, "").await;
            assert_eq!(outcome.code, 0, "{mode}/{role}: {out}");
            let hint = out.lines().find(|line| line.starts_with("To pair sync again"));
            assert_eq!(hint, expected_hint, "{mode}/{role}: {out}");
            assert!(!home.join("sync/device.toml").exists());
        }
    }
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

#[test]
async fn pair_telegram_on_unwritable_supervised_node_dir_does_not_silently_drop_missing_bridge_primary() {
    let (stub, base) = (stub(&[]), tempdir("pair-node-bridge-unwritable"));
    let (home, node) = (base.join("client"), base.join("node"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&node).unwrap();
    // A regular file where the sidecar needs a directory prevents writing even for an
    // administrator, without depending on the test runner's permissions or platform.
    std::fs::write(node.join("bridge-telegram"), "").unwrap();
    unsafe { std::env::set_var("RAGON_NODE_DIR", &node) };
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let (code, out) = pair_in(&["telegram"], &stub, &home, &base, "").await;
    unsafe { std::env::remove_var("RAGON_NODE_DIR") };
    assert_eq!(code, 1, "an unusable Telegram pairing must fail");
    assert!(!out.contains("Pairing code for telegram:"), "an unusable code was printed");
    assert!(out.contains("supervised Telegram bridge"), "{out}");
}

/// The Matrix bridge a node supervises reads the primary from its own folder (`bridge-matrix`), not
/// from the user's. A node where Matrix was never set up gets no such folder.
#[test]
async fn pair_matrix_gives_the_supervised_bridge_its_primary() {
    let (stub, base) = (stub(&[]), tempdir("pair-matrix-node"));
    let (home, node) = (base.join("client"), base.join("node"));
    let bridge = node.join("bridge-matrix");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&node).unwrap();
    unsafe { std::env::set_var("RAGON_NODE_DIR", &node) };
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let (code, out) = pair_in(&["matrix"], &stub, &home, &base, "").await;
    assert_eq!(code, 0, "{out}");
    assert!(!bridge.exists(), "a folder was made for a bridge that is not set up");

    std::fs::create_dir(&bridge).unwrap();
    std::fs::write(bridge.join("matrix.json"), "{}").unwrap();
    let (code, out) = pair_in(&["matrix"], &stub, &home, &base, "").await;
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Pairing code for matrix: ABC234"), "{out}");
    let primary = ragon_chat::bindings::Primary::load(&bridge, &base).expect("the supervised bridge knows no primary");
    assert_eq!((primary.gate, primary.node), (stub.gate.clone(), "box".to_string()));
}

/// A Windows install makes the folder of every sidecar, also of one nobody set up: only `matrix.json`
/// in it says that this node's own bridge is the one to pair with.
#[test]
async fn pair_matrix_leaves_an_unconfigured_supervised_bridge_alone() {
    let (stub, base) = (stub(&[]), tempdir("pair-matrix-unconfigured"));
    let (home, node) = (base.join("client"), base.join("node"));
    let bridge = node.join("bridge-matrix");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&bridge).unwrap();
    unsafe { std::env::set_var("RAGON_NODE_DIR", &node) };
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let (code, out) = pair_in(&["matrix"], &stub, &home, &base, "").await;
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Pairing code for matrix: ABC234"), "{out}");
    assert_eq!(std::fs::read_dir(&bridge).unwrap().count(), 0, "the unconfigured bridge was given a primary");
}

/// The same folder closed to the person who pairs, as the install leaves it: a file that is not there
/// still reads as not there, and a bridge that is set up cannot be prepared.
#[cfg(unix)]
#[test]
async fn pair_matrix_on_a_closed_bridge_folder_fails_only_when_the_bridge_is_set_up() {
    use std::os::unix::fs::PermissionsExt;
    let (stub, base) = (stub(&[]), tempdir("pair-matrix-closed"));
    let (home, node) = (base.join("client"), base.join("node"));
    let bridge = node.join("bridge-matrix");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&bridge).unwrap();
    let close = |mode| std::fs::set_permissions(&bridge, std::fs::Permissions::from_mode(mode)).unwrap();
    unsafe { std::env::set_var("RAGON_NODE_DIR", &node) };
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    close(0o111);
    if std::fs::write(bridge.join("probe"), "").is_ok() {
        close(0o700);
        return; // The superuser: no folder is closed to it.
    }
    let (code, out) = pair_in(&["matrix"], &stub, &home, &base, "").await;
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Pairing code for matrix: ABC234"), "{out}");

    close(0o700);
    std::fs::write(bridge.join("matrix.json"), "{}").unwrap();
    // Its setup can be seen but not written beside; then it cannot be seen either.
    for mode in [0o111, 0o000] {
        close(mode);
        let (code, out) = pair_in(&["matrix"], &stub, &home, &base, "").await;
        assert_eq!(code, 1, "{mode:o}: {out}");
        assert!(out.contains("supervised Matrix bridge") && !out.contains("Pairing code for matrix:"), "{mode:o}: {out}");
    }
    close(0o700);
}

/// The person who pairs may not look into the bridge's folder at all. What the supervisor and the bridge
/// say of it outside that folder tells a bridge nobody set up from one that could not be prepared.
#[cfg(unix)]
#[test]
async fn pair_matrix_beside_a_folder_it_may_not_read_asks_the_supervisor() {
    use std::os::unix::fs::PermissionsExt;
    let (stub, base) = (stub(&[]), tempdir("pair-matrix-unreadable"));
    let (home, node) = (base.join("client"), base.join("node"));
    let (bridge, state) = (node.join("bridge-matrix"), node.join("node"));
    for dir in [&home, &bridge, &state] {
        std::fs::create_dir_all(dir).unwrap();
    }
    unsafe { std::env::set_var("RAGON_NODE_DIR", &node) };
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    // The bridge's own `/status`, on the port its card names.
    let says = Arc::new(Mutex::new("not configured"));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let detail = says.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut line = String::new();
            let _ = BufReader::new(&stream).read_line(&mut line);
            let body = json!({ "detail": *detail.lock().unwrap() }).to_string();
            let found = if line.starts_with("GET /status ") { "200 OK" } else { "404 Not Found" };
            let _ = write!(stream, "HTTP/1.1 {found}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let closed_port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let card = |enabled: bool, running: bool, port: u16, reason: Option<&str>| {
        json!([{ "id": "web", "enabled": false }, { "id": "bridge-matrix", "enabled": enabled, "running": running, "port": port, "reason": reason }]).to_string()
    };
    let awaiting = "awaiting setup: Matrix bridge configuration is missing";

    let allow = |mode| std::fs::set_permissions(&bridge, std::fs::Permissions::from_mode(mode)).unwrap();
    allow(0);
    if std::fs::read_dir(&bridge).is_ok() {
        allow(0o700);
        return; // The superuser: no folder is closed to it.
    }
    let not_set_up = [
        ("held until it is set up", card(true, false, closed_port, Some(awaiting))),
        ("up, and waiting to be set up", card(true, true, port, None)),
        ("switched off", card(false, false, closed_port, Some("off (switched off in the settings)"))),
    ];
    for (name, cards) in &not_set_up {
        std::fs::write(state.join("sidecars-state.json"), cards).unwrap();
        let (code, out) = pair_in(&["matrix"], &stub, &home, &base, "").await;
        assert_eq!(code, 0, "{name}: {out}");
        assert!(out.contains("Pairing code for matrix: ABC234"), "{name}: {out}");
        assert!(out.contains("this node's own Matrix bridge"), "{name}: {out}");
    }

    *says.lock().unwrap() = "Matrix bridge on NetBird";
    let set_up_or_unknown = [
        ("at work", card(true, true, port, None)),
        ("at work despite a stale setup card", card(true, false, port, Some(awaiting))),
        ("crashed", card(true, false, closed_port, Some("restarting in 5 s (exit 1)"))),
        ("no card of it", json!([{ "id": "web", "enabled": false }]).to_string()),
        ("nothing that can be read", "{".to_string()),
    ];
    for (name, cards) in &set_up_or_unknown {
        std::fs::write(state.join("sidecars-state.json"), cards).unwrap();
        let (code, out) = pair_in(&["matrix"], &stub, &home, &base, "").await;
        assert_eq!(code, 1, "{name}: {out}");
        assert!(out.contains("supervised Matrix bridge") && !out.contains("Pairing code for matrix:"), "{name}: {out}");
    }
    allow(0o700);
}

#[test]
async fn pair_matrix_prints_no_code_the_supervised_bridge_cannot_redeem() {
    let (stub, base) = (stub(&[]), tempdir("pair-matrix-unwritable"));
    let (home, node) = (base.join("client"), base.join("node"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&node).unwrap();
    // A regular file where the bridge's folder belongs: not writable on any platform.
    std::fs::write(node.join("bridge-matrix"), "").unwrap();
    unsafe { std::env::set_var("RAGON_NODE_DIR", &node) };
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let (code, out) = pair_in(&["matrix"], &stub, &home, &base, "").await;
    assert_eq!(code, 1, "an unusable Matrix pairing must fail: {out}");
    assert!(!out.contains("Pairing code for matrix:"), "an unusable code was printed");
    assert!(out.contains("supervised Matrix bridge"), "{out}");
}

#[test]
async fn pair_matrix_failed_supervised_write_keeps_the_local_pairing() {
    let (stub, base) = (stub(&[]), tempdir("pair-matrix-keep-local"));
    let (home, node) = (base.join("client"), base.join("node"));
    let (chat, bridge) = (home.join("chat"), node.join("bridge-matrix"));
    std::fs::create_dir_all(&chat).unwrap();
    // The bridge is configured but its primary cannot be replaced by a file.
    std::fs::create_dir_all(bridge.join("primary.json/occupied")).unwrap();
    std::fs::write(bridge.join("matrix.json"), "{}").unwrap();
    unsafe { std::env::set_var("RAGON_NODE_DIR", &node) };
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;

    let former = r#"{"gate":"https://former.test","node":"former","ca_pem":null}"#;
    let bindings = r#"{"bindings":{"matrix:chat":{"username":"ann","key":"fixture"}}}"#;
    std::fs::write(chat.join("primary.json"), former).unwrap();
    std::fs::write(chat.join("bindings.json"), bindings).unwrap();

    let (code, out) = pair_in(&["matrix"], &stub, &home, &base, "").await;
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("supervised Matrix bridge") && !out.contains("Pairing code for matrix:"), "{out}");
    assert_eq!(std::fs::read_to_string(chat.join("primary.json")).unwrap(), former);
    assert_eq!(std::fs::read_to_string(chat.join("bindings.json")).unwrap(), bindings);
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

#[test]
async fn signal_missing_setup_points_to_supported_recovery() {
    let (stub, profile) = (stub(&[]), tempdir("signal-missing-setup"));
    let home = profile.join("ragon-home");
    std::fs::create_dir(&home).unwrap();
    let file = profile.join("binding.json");
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;

    let args = ["signal", "--identity", "+15550001", "--out", file.to_str().unwrap()];
    let (code, out) = pair_in(&args, &stub, &home, &profile, "right\n").await;
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("no node service key"), "{out}");
    assert!(!file.exists());
    assert!(out.contains("primary node administrator"), "{out}");
    assert!(out.contains("rerun `ragon signal setup`"), "{out}");
    assert!(!out.contains("`ragon-admin node service-key`"), "{out}");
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
    let stub = Stub::plain(no_accounts_gate());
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
    let (code, out) = pair(&["telegram"], &Stub::plain(gate), &home).await;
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
        test_sign_in::sign_in(&home, &id, &stub.ca_pem, Some(&json!({"OPENAI_API_KEY": key})));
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
    let stub = Stub::plain(format!("http://{}", socket.local_addr().unwrap()));
    let home = tempdir("status-json-down");
    let (outcome, out) = run("login", &["status", "--json"], &stub, &home, "").await;
    assert_eq!(outcome.code, 0, "{out}");
    let doc: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!((&doc["reachable"], &doc["accounts"], &doc["setup"], &doc["signedIn"]), (&json!(false), &json!(false), &json!(false), &json!(false)));
    assert_eq!(doc["lang"].as_str().map(str::len), Some(2));
}

/// A confirmed node can serve without accounts. Plain status must give a usable explanation.
#[test]
async fn test_the_status_of_a_node_without_accounts_does_not_ask_for_a_sign_in() {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::{method, path}};

    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/ragon/v1/info"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "node_id": "p1", "node_name": "box", "primary_id": "p1", "primary_name": "box", "accounts": false,
        })))
        .mount(&server).await;
    let front = tls_gate::TlsGate::before(&server.uri());
    let stub = Stub { gate: front.gate, ca_pem: front.ca_pem, seen: Arc::default(), accounts: Arc::default() };
    let home = tempdir("status-no-accounts");
    let fingerprint = pin::fingerprint(&stub.ca_pem);
    let (bound, out) = run("login", &["--fingerprint", &fingerprint], &stub, &home, "").await;
    assert_eq!(bound.code, 0, "{out}");
    assert_eq!(store::primary(&home).unwrap().unwrap().authority_sha256, fingerprint);

    let (status, out) = run("login", &["status"], &stub, &home, "").await;
    assert_eq!(status.code, 1, "{out}");
    assert_eq!(first_line(&out), strings::t(Key::NoAccounts));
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
    let stub = Stub::plain(server.uri());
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
    assert!(not_found.load(Ordering::SeqCst) > 0, "the 404 was received");
    assert_eq!((&doc["reachable"], &doc["primaryId"]), (&json!(false), &Value::Null), "{doc}");
    assert!(doc["error"].is_string(), "{doc}");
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

#[test]
async fn the_sign_in_screen_asks_nobody_else_for_a_grant_while_an_account_is_signed_in() {
    use ragon_launcher::auth::screen;
    let (stub, home) = (stub(&[]), tempdir("screen-other"));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    assert!(auth::start(&stub.gate, &home, false).await.unwrap());
    let (before, granted) = (entry(&home), asked(&stub, "POST /oauth/token"));
    let node = screen::Node { gate: stub.gate.clone(), codex_home: home.clone(), ..screen::Node::default() };
    let signs_in = |username: &str| {
        let (node, grant) = (node.clone(), screen::Grant { username: username.into(), password: "right".into(), ..screen::Grant::default() });
        tokio::task::spawn_blocking(move || screen::sign_in(&node, &grant))
    };
    let other = signs_in("bob").await.unwrap();
    assert!(matches!(&other, screen::Outcome::Failed(text) if text.contains("--replace")), "{other:?}");
    assert_eq!((entry(&home), asked(&stub, "POST /oauth/token")), (before, granted));
    assert!(matches!(signs_in("ann").await.unwrap(), screen::Outcome::Signed { .. }));
    assert_eq!(asked(&stub, "POST /oauth/token"), granted + 1);
}

#[test]
async fn a_sign_out_ends_the_session_at_its_primary_or_says_that_it_stays() {
    let (stub, home) = (stub(&[]), tempdir("ends-session"));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let (outcome, out) = run("logout", &[], &stub, &home, "").await;
    assert_eq!((outcome.code, out.as_str(), asked(&stub, "POST /oauth/revoke")), (0, "Signed out.\n", 1));

    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let away = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let mut said = Vec::new();
    let mut io = Io { input: &mut std::io::empty(), out: &mut said, tty: false };
    let outcome = commands::run("logout", &[], &format!("https://localhost:{}", away.port()), &home, &mut io).await.unwrap();
    let said = String::from_utf8(said).unwrap();
    assert!(outcome.code == 0 && said.starts_with("Signed out.\n") && said.contains("main-box"), "{said}");
    assert!(!home.join("auth.json").exists() && store::primary(&home).unwrap().is_none());
    assert_eq!(asked(&stub, "POST /oauth/revoke"), 1);
}

#[test]
async fn logout_reports_a_concurrent_sign_in_instead_of_success() {
    let (stub, home) = (stub(&[]), tempdir("logout-meanwhile"));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let former = store::primary(&home).unwrap().unwrap();
    // While logout asks for the primary, another program completes a sign-in.
    let asked = TcpListener::bind("127.0.0.1:0").unwrap();
    let gate = format!("https://{}", asked.local_addr().unwrap());
    let place = home.clone();
    let meanwhile = std::thread::spawn(move || {
        let _connection = asked.accept().unwrap();
        store::replace(&place, Some(&former), former.clone(), &entry(&place), true).unwrap();
        sign_in_files(&place)
    });
    let (code, said) = says("logout", &[], &gate, &home).await;
    assert_eq!(sign_in_files(&home), meanwhile.join().unwrap(), "the new sign-in stays");
    assert!(code == 1 && !said.contains("Signed out.") && said.contains("Another sign-in"), "{code}: {said}");

    for _ in 0..2 {
        let (code, said) = says("logout", &[], "", &home).await;
        assert!(code == 0 && said.starts_with("Signed out.\n"), "also with none left: {code}: {said}");
        assert!(sign_in_files(&home).iter().all(Option::is_none));
    }
}

fn sign_in_files(home: &Path) -> [Option<Vec<u8>>; 2] {
    ["auth.json", "primary.json"].map(|name| std::fs::read(home.join(name)).ok())
}

/// `run` at an address of its own, also where the command ends in an error: its status and all it said.
async fn says(which: &str, args: &[&str], gate: &str, home: &Path) -> (i32, String) {
    let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
    let mut out = Vec::new();
    let mut io = Io { input: &mut Cursor::new(Vec::new()), out: &mut out, tty: false };
    let ended = commands::run(which, &args, gate, home, &mut io).await;
    let said = String::from_utf8(out).unwrap();
    match ended {
        Ok(outcome) => (outcome.code, said),
        Err(error) => (1, format!("{said}{error:#}")),
    }
}

/// The three commands that ask the primary about the stored sign-in.
const ASKING: [(&str, &[&str]); 3] = [("login", &["status"]), ("sessions", &[]), ("logout", &["--all"])];

#[test]
async fn a_changed_primary_is_named_by_every_command_and_the_sign_in_stays() {
    let (first, home) = (stub(&[]), tempdir("changed"));
    run("login", &["--username", "wilma", "--password-stdin"], &first, &home, "right\n").await;
    let before = sign_in_files(&home);
    // The same id under another authority.
    let second = stub_of("p1", &[], true, true);
    let status = commands::status_json(&second.gate, &home, Lang::En).await;
    let shown = status["replaced"]["fingerprint"].as_str().unwrap_or_else(|| panic!("{status}")).to_string();
    for (which, args) in ASKING {
        let (code, said) = says(which, args, &second.gate, &home).await;
        assert_ne!(code, 0, "{which} {args:?}: {said}");
        assert_eq!(said.matches(&shown).count(), 1, "{which} {args:?} names the new certificate {shown} once: {said}");
        assert!(!said.contains("Not signed in"), "{which} {args:?}: {said}");
        assert_eq!(said.contains("wilma"), which == "login", "{which} {args:?}: {said}");
        assert_eq!(sign_in_files(&home), before, "{which} {args:?}");
    }
    let seen = second.seen.lock().unwrap().clone();
    assert!(seen.iter().all(|request| request.starts_with("GET /ragon/v1/") && !request.to_ascii_lowercase().contains("authorization")), "{seen:?}");
    // The primary itself still answers all three.
    for (which, args) in ASKING {
        let (code, said) = says(which, args, &first.gate, &home).await;
        assert_eq!(code, 0, "{which} {args:?}: {said}");
    }
    assert_eq!(sign_in_files(&home)[0], None, "signed out everywhere");
}

#[test]
async fn a_primary_that_is_away_keeps_the_sign_in_and_status_names_it() {
    let (first, home) = (stub(&[]), tempdir("away"));
    run("login", &["--username", "wilma", "--password-stdin"], &first, &home, "right\n").await;
    let before = sign_in_files(&home);
    for (which, args) in ASKING {
        let (code, said) = says(which, args, "https://127.0.0.1:1", &home).await;
        assert_ne!(code, 0, "{which} {args:?}: {said}");
        assert!(!said.is_empty() && !said.contains("Not signed in"), "{which} {args:?}: {said}");
        assert_eq!(said.contains("wilma"), which == "login", "{which} {args:?}: {said}");
        assert_eq!(sign_in_files(&home), before, "{which} {args:?}");
    }
    // The plain sign-out is this computer's own and needs no answer.
    says("logout", &[], "https://127.0.0.1:1", &home).await;
    assert_eq!(sign_in_files(&home), [None, None]);
}

#[test]
async fn a_run_with_a_key_of_its_own_signs_nobody_in() {
    let (stub, home) = (stub(&[]), tempdir("own-key"));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let (before, grants) = (sign_in_files(&home), asked(&stub, "POST"));
    // SAFETY: each test runs in a process of its own.
    unsafe {
        std::env::set_var("RAGON_ISSUER", &stub.gate);
        std::env::set_var("RAGON_API_KEY", "sk-ragon-fixture-env");
    }
    for (create, name) in [(false, "ann"), (true, "cleo")] {
        let refused = auth::signin_rpc::sign_in(&home, create, name, "right").await.map(|_| ()).unwrap_err();
        assert_eq!(refused.message, strings::t(Key::EnvironmentKeySet));
        assert_eq!((sign_in_files(&home), asked(&stub, "POST")), (before.clone(), grants), "{name}");
    }
    // SAFETY: as above.
    unsafe { std::env::remove_var("RAGON_API_KEY") }
    auth::signin_rpc::sign_in(&home, false, "ann", "right").await.unwrap();
    assert!(asked(&stub, "POST") > grants);
}

/// A window that looks at another primary offers its first account only where it can be made (#5422).
#[test]
async fn a_look_says_whether_the_primary_is_this_computer() {
    for local in [true, false] {
        let (stub, home) = (stub_with_setup(&[], true, local), tempdir(if local { "look-here" } else { "look-there" }));
        let (outcome, out) = run("login", &["--look", "--json"], &stub, &home, "").await;
        assert_eq!(outcome.code, 0, "{out}");
        let seen: Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!((&seen["setup"], &seen["local"]), (&json!(true), &json!(local)), "{out}");
    }
}

#[test]
async fn an_account_is_created_only_after_the_replacement_is_agreed() {
    let (stub, home) = (stub(&[]), tempdir("create-agreed"));
    run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    let before = sign_in_files(&home);
    let form = "{\"mode\":\"create\",\"username\":\"bob\",\"password\":\"a-long-password\"}\n";
    let (_, said) = run("login", &["--form-stdin", "--json"], &stub, &home, form).await;
    let answer: Value = serde_json::from_str(said.trim()).unwrap();
    assert_eq!(answer["ok"], false, "{said}");
    assert!(answer["message"].as_str().is_some_and(|text| !text.is_empty()), "{said}");
    assert_eq!(asked(&stub, "POST /ragon/v1/users"), 0, "the account was created before the answer");
    assert_eq!(sign_in_files(&home), before);
    let (_, said) = run("login", &["--form-stdin", "--json", "--replace"], &stub, &home, form).await;
    let answer: Value = serde_json::from_str(said.trim()).unwrap();
    assert_eq!((&answer["ok"], asked(&stub, "POST /ragon/v1/users")), (&json!(true), 1), "{said}");
}

/// `ragon signal remove` ends the bridge's binding with this command.
#[test]
async fn pair_signal_remove_ends_that_signal_binding_only() {
    let (stub, home) = (stub(&[]), tempdir("unbind"));
    let (login, out) = run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    assert_eq!(login.code, 0, "{out}");
    let args = ["signal", "--identity", "+15551234567", "--remove"];
    let (code, out) = pair_in(&args, &stub, &home, &home, "").await;
    assert_eq!(code, 0, "{out}");
    let seen = stub.seen.lock().unwrap();
    let deleted: Vec<&str> = seen.iter().filter_map(|line| line.strip_prefix("DELETE ")).map(|rest| rest.split(' ').next().unwrap()).collect();
    assert_eq!(deleted, ["/ragon/v1/bindings/b-signal"], "{out}");
}

#[test]
async fn pair_signal_remove_reads_bindings_in_pages() {
    let (stub, home) = (stub(&["paged-bindings"]), tempdir("unbind-pages"));
    let (login, out) = run("login", &["--username", "account", "--password-stdin"], &stub, &home, "right\n").await;
    assert_eq!(login.code, 0, "{out}");
    let args = ["signal", "--identity", "+15551234567", "--remove"];
    let (code, out) = pair_in(&args, &stub, &home, &home, "").await;
    assert_eq!(code, 0, "{out}");
    let seen = stub.seen.lock().unwrap();
    let binding_requests: Vec<_> = seen.iter()
        .filter(|request| request.contains(" /ragon/v1/bindings"))
        .map(|request| request.split_whitespace().take(2).collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(binding_requests, [
        "GET /ragon/v1/bindings?limit=1000",
        "GET /ragon/v1/bindings?limit=1000&after=100_2",
        "DELETE /ragon/v1/bindings/b-signal",
    ]);
}

#[test]
async fn pair_signal_remove_refuses_a_page_over_the_size_limit() {
    let (stub, home) = (stub(&["huge-bindings"]), tempdir("unbind-huge"));
    let (login, out) = run("login", &["--username", "account", "--password-stdin"], &stub, &home, "right\n").await;
    assert_eq!(login.code, 0, "{out}");
    let args = ["signal", "--identity", "+15551234567", "--remove"];
    let (code, out) = pair_in(&args, &stub, &home, &home, "").await;
    assert_eq!(code, 1, "{out}");
    assert!(!stub.seen.lock().unwrap().iter().any(|request| request.starts_with("DELETE ")), "{out}");
}

#[test]
async fn pair_signal_remove_checks_the_binding_owner_before_listing() {
    let (stub, home) = (stub(&[]), tempdir("unbind-owner"));
    let (login, out) = run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    assert_eq!(login.code, 0, "{out}");
    let args = ["signal", "--identity", "+15551234567", "--remove", "--owner", "other-account"];
    let (code, out) = pair_in(&args, &stub, &home, &home, "").await;
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("other-account"), "{out}");
    assert_eq!(asked(&stub, "GET /ragon/v1/bindings"), 0);
    assert_eq!(asked(&stub, "DELETE /ragon/v1/bindings/b-signal"), 0);

    let args = ["signal", "--identity", "+15551234567", "--remove", "--owner", "ann"];
    let (code, out) = pair_in(&args, &stub, &home, &home, "").await;
    assert_eq!(code, 0, "{out}");
    assert_eq!(asked(&stub, "DELETE /ragon/v1/bindings/b-signal"), 1);
}

#[test]
async fn pair_signal_remove_needs_accounts_enabled_again() {
    let (stub, home) = (stub(&[]), tempdir("unbind-accounts-off"));
    let args = ["signal", "--identity", "+15551234567", "--remove", "--owner", "ann"];

    stub.accounts.store(false, Ordering::Relaxed);
    let (code, refused) = pair_in(&args, &stub, &home, &home, "").await;
    assert_eq!(code, 1, "{refused}");
    assert_eq!(asked(&stub, "GET /ragon/v1/bindings"), 0);
    assert_eq!(asked(&stub, "DELETE /ragon/v1/bindings/b-signal"), 0);

    stub.accounts.store(true, Ordering::Relaxed);
    let (login, out) = run("login", &["--username", "ann", "--password-stdin"], &stub, &home, "right\n").await;
    assert_eq!(login.code, 0, "{out}");
    let (code, out) = pair_in(&args, &stub, &home, &home, "").await;
    assert_eq!(code, 0, "{out}");
    assert_eq!(asked(&stub, "DELETE /ragon/v1/bindings/b-signal"), 1);

    assert!(refused.contains("[accounts] enabled = true"), "missing accounts recovery instructions: {refused}");
    assert!(
        refused.contains("run `ragon-admin server start`, then sign in as ann and retry"),
        "missing accounts restart before sign-in: {refused}"
    );
}

#[cfg(target_os = "linux")]
#[test]
async fn pair_signal_reports_how_to_end_a_binding_after_write_failure() {
    const CASE: &str = "pair_signal_reports_how_to_end_a_binding_after_write_failure";
    if let Some(gate) = std::env::var_os("SIGNAL_TEST_WRITE_GATE") {
        let base = PathBuf::from(std::env::var_os("SIGNAL_TEST_WRITE_PROFILE").unwrap());
        let file = base.join("binding.json");
        let args = ["signal", "--identity", "+15550001", "--out", file.to_str().unwrap()].map(str::to_string);
        let mut input = Cursor::new(Vec::new());
        let mut output = Vec::new();
        let mut io = Io { input: &mut input, out: &mut output, tty: false };
        let result = commands::run_pair_for_platform(&args, gate.to_str().unwrap(), &base.join(".ragon"), Some(&base), &mut io, true).await;
        let error = match result {
            Err(error) => format!("{error:#}"),
            Ok(_) => panic!("a partial binding response was accepted: {}", String::from_utf8_lossy(&output)),
        };
        assert!(error.contains("File too large"), "{error}");
        assert!(error.contains("sign in as ann and remove Signal +15550001"), "{error}");
        assert!(!file.exists(), "a truncated response was left behind");
        return;
    }

    let stub = stub(&["company-only", "large-binding"]);
    let base = tempdir("pair-write-failure");
    std::fs::create_dir_all(base.join(".config/dreamference")).unwrap();
    std::fs::write(base.join(".config/dreamference/service-key"), "sk-ragon-svc\n").unwrap();
    let (login, out) = run("login", &["--username", "ann", "--password-stdin"], &stub, &base.join(".ragon"), "right\n").await;
    assert_eq!(login.code, 0, "{out}");
    // Limit only the child. The fixture can still serve the full response to it: the key is below what a
    // bridge reads of a redeemed binding (64 KiB) and above the limit, in blocks of 512 and of 1,024 bytes.
    let child = std::process::Command::new("sh")
        .args(["-c", r#"trap '' XFSZ; ulimit -f 32 || exit; exec "$@""#, "sh"])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", CASE, "--nocapture"])
        .env("SIGNAL_TEST_WRITE_GATE", &stub.gate)
        .env("SIGNAL_TEST_WRITE_PROFILE", &base)
        .output().unwrap();
    let redeemed = asked(&stub, "POST /ragon/v1/bindings/redeem");
    std::fs::remove_dir_all(&base).unwrap();
    assert_eq!(redeemed, 1, "the binding must have been redeemed before the write failed");
    assert!(child.status.success(), "{}{}", String::from_utf8_lossy(&child.stdout), String::from_utf8_lossy(&child.stderr));
}

#[test]
async fn refused_key_reports_refusal_and_fails() {
    let (stub, home) = (stub(&[]), tempdir("refused-key"));
    let primary = commands::status_json(&stub.gate, &home, Lang::En).await;
    let id = primary["primaryId"].as_str().unwrap();
    test_sign_in::sign_in(&home, id, &stub.ca_pem, Some(&json!({"OPENAI_API_KEY": "sk-ragon-dead"})));
    let (status, line) = run("login", &["status"], &stub, &home, "").await;
    assert_eq!(status.code, 1);
    assert!(line.contains("API key") && line.contains("refused") && !line.contains("sk-ragon-dead"));
}
