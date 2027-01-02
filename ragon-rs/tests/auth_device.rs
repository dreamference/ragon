//! `ragon login --device-auth` and the app-server's `account/ragon/signIn` against a stub primary
//! (specs/DREAMFERENCE_AUTH.md §5.5, §5.8). Codex's device client is not patched, so the stub
//! answers in Codex's shape (user code, 403 while pending, approval, exchange) and a reader of
//! that shape follows it; the launcher's part is the forward with the issuer named.

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;
#[path = "support/tls_gate.rs"]
#[allow(dead_code)]
mod tls_gate;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ragon_launcher::auth::commands::{self, Cmd};
use ragon_launcher::auth::signin_rpc::{self, NAME_TAKEN, REFUSED_IN_WORDS, UNREACHABLE, WRONG_CREDENTIALS};
use ragon_launcher::auth::{pin, store};
use serde_json::{Value, json};

/// The issuer is a process variable: the tests that set it run one at a time.
static SERIAL: Mutex<()> = Mutex::new(());

fn tempdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-auth-device-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn token(user: &str, role: &str) -> String {
    use base64::Engine;
    let enc = |v: Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string());
    format!("{}.{}.sig", enc(json!({"alg": "none"})), enc(json!({"sub": format!("uid-{user}"), "preferred_username": user, "https://ragon.dev/auth": {"org": "p1"}, "https://api.openai.com/auth": {"chatgpt_plan_type": role}})))
}

fn start_stub(approve_after: usize) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let gate = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let polls = AtomicUsize::new(0);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            if reader.read_line(&mut request).unwrap_or(0) == 0 {
                continue;
            }
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; length];
            reader.read_exact(&mut body).unwrap();
            let body = String::from_utf8_lossy(&body).into_owned();
            let mut parts = request.split_whitespace();
            let (method, path) = (parts.next().unwrap().to_string(), parts.next().unwrap().to_string());
            log.lock().unwrap().push(format!("{method} {path} {body}"));
            let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let name = parsed["username"].as_str().unwrap_or("");
            let tokens = |user: &str, role: &str| json!({"id_token": token(user, role), "access_token": "at", "refresh_token": "rt"});
            let (status, answer) = match (method.as_str(), path.as_str()) {
                ("GET", "/ragon/v1/info") => (200, json!({"node_id": "p1", "node_name": "box", "primary_id": "p1", "primary_name": "main-box", "accounts": true, "follows": null})),
                ("GET", "/ragon/v1/setup") => (200, json!({"setup": false, "accounts": true, "password_login": true, "local": false, "node": "main-box", "company": false})),
                ("POST", "/api/accounts/deviceauth/usercode") => (200, json!({"device_auth_id": "d1", "user_code": "ABCD-1234", "interval": "0"})),
                ("POST", "/api/accounts/deviceauth/token") => {
                    if polls.fetch_add(1, Ordering::SeqCst) < approve_after {
                        (403, json!({}))
                    } else {
                        (200, json!({"authorization_code": "ac", "code_challenge": "cc", "code_verifier": "cv"}))
                    }
                }
                ("POST", "/oauth/token") if parsed["grant_type"] == "password" && parsed["password"] == " pw " && name == " ann " => (200, tokens(" ann ", "admin")),
                ("POST", "/oauth/token") if parsed["grant_type"] == "password" && parsed["password"] == "" && name == "empty" => (200, tokens("empty", "user")),
                ("POST", "/oauth/token") if name == "reset" && parsed["password"] == "fixture-temporary" => {
                    if parsed["new_password"] == " fixture-new " {
                        (200, tokens("reset", "user"))
                    } else if parsed["new_password"].is_string() {
                        (400, json!({"error": "invalid_request", "error_description": "The replacement is too short."}))
                    } else {
                        (400, json!({"error": "password_change_required", "error_description": "Choose a new password to sign in."}))
                    }
                }
                ("POST", "/oauth/token") if parsed["grant_type"] == "authorization_code" => (200, tokens("dev", "user")),
                // The throttle's answer, a pause of ten minutes or one that names no time.
                ("POST", "/oauth/token") if name == "paused" => (400, json!({"error": "invalid_grant"})),
                ("POST", "/oauth/token") => (401, json!({"error": "invalid_grant"})),
                ("POST", "/ragon/v1/users") if name == "taken" => (409, json!({"error": "taken"})),
                ("POST", "/ragon/v1/users") if name == "bad name" => (422, json!({})),
                ("POST", "/ragon/v1/users") => (200, tokens(name, "user")),
                _ => (404, json!({})),
            };
            let text = answer.to_string();
            let retry = match parsed["password"].as_str() {
                Some(wait) if name == "paused" => format!("Retry-After: {wait}\r\n"),
                _ => String::new(),
            };
            let _ = write!(stream, "HTTP/1.1 {status} X\r\n{retry}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
        }
    });
    let front = tls_gate::TlsGate::before(&gate);
    // SAFETY: each test runs in a process of its own.
    unsafe { std::env::set_var("RAGON_CLUSTER_FINGERPRINT", pin::fingerprint(&front.ca_pem)) };
    (front.gate, seen)
}

fn access_token(home: &std::path::Path) -> String {
    let entry: Value = serde_json::from_slice(&std::fs::read(home.join("auth.json")).unwrap()).unwrap();
    entry["tokens"]["access_token"].as_str().unwrap().to_string()
}

#[test]
async fn the_device_form_waits_for_the_approval_and_stores_the_sign_in() {
    let (gate, seen) = start_stub(2);
    let home = tempdir("form");
    let (mut input, mut out) = (std::io::Cursor::new(Vec::new()), Vec::new());
    let mut io = commands::Io { input: &mut input, out: &mut out, tty: false };
    let outcome = commands::run("login", &["--device-auth".to_string()], &gate, &home, &mut io).await.unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!((outcome.code, outcome.forward), (0, None), "{out}");
    assert!(out.contains("ABCD-1234") && out.contains(&format!("{gate}/codex/device")), "{out}");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.iter().filter(|line| line.contains("/deviceauth/token")).count(), 3, "two refusals, then the approval");
    assert!(seen.iter().any(|line| line.contains("/deviceauth/callback")));
    assert_eq!(access_token(&home), "at");
    assert_eq!(store::primary(&home).unwrap().unwrap().primary_id, "p1");
}

#[test]
async fn the_signin_rpc_keeps_the_text_as_typed_and_writes_the_active_entry() {
    let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (gate, seen) = start_stub(0);
    unsafe { std::env::set_var("CODEX_APP_SERVER_LOGIN_ISSUER", &gate) };
    let home = tempdir("signin");

    let ok = signin_rpc::sign_in(&home, false, " ann ", " pw ").await.unwrap();
    assert_eq!((ok.username.as_str(), ok.role.as_str(), ok.must_change_password), (" ann ", "admin", false));
    assert_eq!(ok.issuer, gate);
    assert!(seen.lock().unwrap().iter().any(|line| line.contains(r#""username":" ann ""#) && line.contains(r#""password":" pw ""#)));
    assert_eq!(access_token(&home), "at");

    // Another account takes its place only after a sign-out: here each has a home of its own.
    let empty = signin_rpc::sign_in(&tempdir("signin-empty"), false, "empty", "").await.unwrap();
    assert_eq!(empty.username, "empty");

    assert_eq!(signin_rpc::sign_in(&home, false, "ann", "wrong").await.unwrap_err().code, WRONG_CREDENTIALS);
    // Beside a sign-in the question of the replacement comes first, and nothing is asked for at the primary.
    assert_eq!(signin_rpc::sign_in(&home, true, "taken", "x").await.unwrap_err().code, REFUSED_IN_WORDS);
    assert!(!seen.lock().unwrap().iter().any(|line| line.contains("taken")), "an account was asked for before the question");
    assert_eq!(signin_rpc::sign_in(&tempdir("signin-taken"), true, "taken", "x").await.unwrap_err().code, NAME_TAKEN);
    assert_eq!(signin_rpc::sign_in(&tempdir("signin-bad-name"), true, "bad name", "x").await.unwrap_err().code, NAME_TAKEN);
    assert_eq!(signin_rpc::sign_in(&tempdir("signin-newbie"), true, "newbie", "x").await.unwrap().username, "newbie");
}

#[test]
async fn the_signin_rpc_requires_replacement_before_storing_the_account() {
    let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (gate, _) = start_stub(0);
    unsafe { std::env::set_var("CODEX_APP_SERVER_LOGIN_ISSUER", &gate) };
    let home = tempdir("replace-password");

    let challenge = signin_rpc::sign_in(&home, false, "reset", "fixture-temporary").await.unwrap_err();
    assert_eq!(challenge.code, signin_rpc::PASSWORD_CHANGE_REQUIRED);
    assert!(!home.join("auth.json").exists());

    let refused = signin_rpc::sign_in_with_replacement(&home, false, "reset", "fixture-temporary", Some("")).await.unwrap_err();
    assert_eq!(refused.code, REFUSED_IN_WORDS);
    assert_eq!(refused.message, "The replacement is too short.");
    assert!(!home.join("auth.json").exists());

    let wrong = signin_rpc::sign_in_with_replacement(&home, false, "reset", "fixture-wrong", Some(" fixture-new ")).await.unwrap_err();
    assert_eq!(wrong.code, signin_rpc::WRONG_CREDENTIALS);
    assert!(!home.join("auth.json").exists());

    let signed_in = signin_rpc::sign_in_with_replacement(&home, false, "reset", "fixture-temporary", Some(" fixture-new ")).await.unwrap();
    assert_eq!(signed_in.username, "reset");
    assert!(!signed_in.must_change_password);
    assert_eq!(access_token(&home), "at");
}

/// Tracker #1193: the pause is the server's own number, and the words fit a wrong password that
/// starts one as well as any password typed inside one. The stub's "paused" account answers with
/// the password as its `Retry-After`.
#[test]
async fn the_signin_rpc_says_how_long_the_server_pauses_sign_in() {
    let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (gate, _) = start_stub(0);
    unsafe { std::env::set_var("CODEX_APP_SERVER_LOGIN_ISSUER", &gate) };
    let home = tempdir("paused");

    for seconds in ["1", "613"] {
        let paused = signin_rpc::sign_in(&home, false, "paused", seconds).await.unwrap_err();
        assert_eq!(paused.code, -32006, "{}", paused.message);
        assert!(paused.message.contains(&format!("paused for {seconds} s.")), "{}", paused.message);
        assert!(!paused.message.contains("Wrong"), "the words say the password was wrong: {}", paused.message);
    }
    let replacing = signin_rpc::sign_in_with_replacement(&home, false, "paused", "8", Some("fixture-new")).await.unwrap_err();
    assert_eq!(replacing.code, -32006);

    // No time, or none that can be read: no number is made up.
    for unread in ["0", "soon", "-4", "Wed, 21 Oct 2026 07:28:00 GMT"] {
        let refused = signin_rpc::sign_in(&home, false, "paused", unread).await.unwrap_err();
        assert_eq!((refused.code, refused.message.as_str()), (WRONG_CREDENTIALS, "Wrong username or password."), "{unread}");
    }
    assert!(!home.join("auth.json").exists());
}

#[test]
async fn the_signin_rpc_names_an_unreachable_primary() {
    let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // Bound but never listening: connections are refused, and no test that runs beside this one can get the port.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let gate = format!("http://{}", socket.local_addr().unwrap());
    unsafe { std::env::set_var("CODEX_APP_SERVER_LOGIN_ISSUER", &gate) };
    let home = tempdir("down");
    assert_eq!(signin_rpc::sign_in(&home, false, "ann", "x").await.unwrap_err().code, UNREACHABLE);
}
