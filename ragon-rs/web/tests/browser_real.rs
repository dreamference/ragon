//! The shipped web pages in a real browser, against the real server and the real accounts service.
//!
//! Each test binds the shipped router (`server::router`) on a TCP port, starts the shipped
//! `AccountsService` (tests/browser/accounts_upstream.py) over a fresh store, drives the page with
//! Chromium through `tests/browser/drive.mjs`, and then asks the accounts service itself whether the
//! click had its effect (a session ended, a key stopped working, a password changed). Nothing here
//! answers on the page's behalf.
//!
//! Gated: set `RAGON_BROWSER_TESTS=1` (the release check does). Needs `node` with Playwright's
//! Chromium (`RAGON_PLAYWRIGHT_DIR` names a directory holding `node_modules/playwright`, default
//! `desktop/electron`) and a Python with the repository's package (`RAGON_PYTHON`, default `python3`).

use std::io::BufRead;
use std::io::BufReader;
use std::path::Path;
use std::path::PathBuf;
use std::process::Child;
use std::process::Command;
use std::process::Stdio;
use std::sync::Arc;

use ragon_web_server::auth;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use serde_json::Value;

fn enabled() -> bool {
    if std::env::var("RAGON_BROWSER_TESTS").is_ok_and(|v| v == "1") {
        return true;
    }
    eprintln!("skipped: RAGON_BROWSER_TESTS=1 is not set");
    false
}

/// The checkout holding the `dreamference` package: `RAGON_REPO_ROOT`, or two levels above this crate.
fn repo() -> PathBuf {
    std::env::var_os("RAGON_REPO_ROOT").map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(".."), PathBuf::from)
}

fn browser_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("browser")
}

fn python() -> Command {
    let mut command = Command::new(std::env::var("RAGON_PYTHON").unwrap_or_else(|_| "python3".into()));
    command.env("PYTHONPATH", repo());
    command
}

struct Fixture {
    dir: PathBuf,
    upstream: Child,
    base: String,
    server: Arc<Server>,
    refresh: Value,
    sessions: Value,
    ready: Value,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.upstream.kill();
        let _ = self.upstream.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The accounts service seeded with `users` (`name:password[:sessions[:usage rows]]`) behind the real
/// web server on a real port.
async fn fixture(tag: &str, users: &[&str]) -> Fixture {
    fixture_with(tag, users, |_| {}).await
}

async fn fixture_with(tag: &str, users: &[&str], tune: impl FnOnce(&mut Config)) -> Fixture {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    fixture_on(tag, users, listener, tune).await
}

/// `fixture_with` on a port the caller already holds.
async fn fixture_on(tag: &str, users: &[&str], listener: tokio::net::TcpListener, tune: impl FnOnce(&mut Config)) -> Fixture {
    let dir = std::env::temp_dir().join(format!("rg-browser-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut upstream = python()
        .arg(browser_dir().join("accounts_upstream.py"))
        .arg("serve")
        .arg(dir.join("accounts"))
        .args(users)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the accounts service");
    let mut line = String::new();
    BufReader::new(upstream.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let ready: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("accounts service said {line:?}"));
    let port = listener.local_addr().unwrap().port();
    let mut config = Config {
        accounts_url: Some(format!("http://127.0.0.1:{}", ready["port"])),
        ..Config::for_test(&dir, dir.join("home"), port)
    };
    // Company sign-in (and the sign-in page's own grants) reach the accounts service by this address.
    if users.iter().any(|u| u.starts_with("--company=")) {
        config.accounts_addr = format!("127.0.0.1:{}", ready["port"]);
    }
    tune(&mut config);
    let server = Server::new(config).unwrap();
    let app = server::router(server.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await;
    });
    Fixture { dir, upstream, base: format!("http://127.0.0.1:{port}"), server, refresh: ready["refresh"].clone(), sessions: ready["sessions"].clone(), ready: ready.clone() }
}

/// Runs one browser scenario; the page's JSON answer, or a panic carrying the page's console.
async fn drive(fx: &Fixture, scenario: &str, args: &[&str]) -> Value {
    let code = auth::issue_login_code(&fx.server.config.state_dir).unwrap();
    let (base, scenario, args) = (fx.base.clone(), scenario.to_string(), args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
    let output = tokio::task::spawn_blocking(move || {
        Command::new("node").arg(browser_dir().join("drive.mjs")).arg(&scenario).arg(&base).arg(&code).args(&args).output().unwrap()
    })
    .await
    .unwrap();
    assert!(output.status.success(), "browser scenario failed: {}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap()
}

/// Whether the accounts service still accepts the credential (`login USER PW`, `refresh T`, `key K`).
fn accepts(fx: &Fixture, probe: &[&str]) -> bool {
    let out = python()
        .arg(browser_dir().join("accounts_upstream.py"))
        .arg("probe")
        .arg(fx.dir.join("accounts"))
        .args(probe)
        .output()
        .unwrap();
    assert!(out.status.success(), "probe failed: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice::<Value>(&out.stdout).unwrap()["ok"] == true
}

/// Whether the accounts service has approved the device code (its test provider front answers).
fn approved(fx: &Fixture, code: &str) -> bool {
    let url = format!("http://127.0.0.1:{}/device?code={code}", fx.ready["idp"]);
    let out = Command::new("curl").args(["-s", &url]).output().unwrap();
    serde_json::from_slice::<Value>(&out.stdout).unwrap()["approved"] == true
}

fn refresh_tokens(fx: &Fixture, user: &str) -> Vec<String> {
    fx.refresh[user].as_array().unwrap().iter().map(|t| t.as_str().unwrap().to_string()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn account_page_revokes_exactly_the_session_it_names() {
    if !enabled() {
        return;
    }
    let fx = fixture("sessions-one", &["alice:alice-pw-1:2"]).await;
    let tokens = refresh_tokens(&fx, "alice");
    let seen = drive(&fx, "sessions", &["alice", "alice-pw-1", "2", "one", "alice-s1"]).await;
    // The browser clicked the row labelled alice-s1 (the second seeded session). Its DELETE must name
    // that session's independently known id, and its refresh token alone is refused afterwards.
    let ids: Vec<String> = fx.sessions["alice"].as_array().unwrap().iter().map(|i| i.to_string()).collect();
    let index = 1;
    assert_eq!(seen["revokedId"].as_str().unwrap(), ids[index], "the DELETE named another session than the row clicked");
    for (i, token) in tokens.iter().enumerate() {
        let live = accepts(&fx, &["refresh", token]);
        assert_eq!(live, i != index, "seeded session {i} (id {}) live={live}; the page revoked session {index}", ids[i]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn account_page_revoke_all_ends_every_session() {
    if !enabled() {
        return;
    }
    let fx = fixture("sessions-all", &["alice:alice-pw-1:2"]).await;
    let tokens = refresh_tokens(&fx, "alice");
    drive(&fx, "sessions", &["alice", "alice-pw-1", "2", "all"]).await;
    for token in &tokens {
        assert!(!accepts(&fx, &["refresh", token]), "a session survived Revoke all");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn account_page_deletes_the_signed_in_account() {
    if !enabled() {
        return;
    }
    let fx = fixture("delete", &["alice:alice-pw-1", "bob:bob-pw-2"]).await;
    assert!(accepts(&fx, &["login", "bob", "bob-pw-2"]));
    drive(&fx, "delete_self", &["bob", "bob-pw-2"]).await;
    assert!(!accepts(&fx, &["login", "bob", "bob-pw-2"]), "the deleted account can still sign in");
    assert!(accepts(&fx, &["login", "alice", "alice-pw-1"]), "deleting one account removed another");
}

#[tokio::test(flavor = "multi_thread")]
async fn account_page_creates_and_revokes_a_key() {
    if !enabled() {
        return;
    }
    let fx = fixture("keys", &["alice:alice-pw-1"]).await;
    let made = drive(&fx, "key_create", &["alice", "alice-pw-1", "ci-key"]).await;
    let key = made["key"].as_str().unwrap();
    assert!(accepts(&fx, &["key", key]), "the key the page showed does not work: {key}");
    drive(&fx, "key_revoke", &["alice", "alice-pw-1", "ci-key"]).await;
    assert!(!accepts(&fx, &["key", key]), "the revoked key still works");
}

#[tokio::test(flavor = "multi_thread")]
async fn account_page_changes_the_password_and_shows_usage() {
    if !enabled() {
        return;
    }
    let fx = fixture("password", &["alice:alice-pw-1:0:1"]).await;
    drive(&fx, "password_and_usage", &["alice", "alice-pw-1", "alice-pw-NEW", "12"]).await;
    assert!(!accepts(&fx, &["login", "alice", "alice-pw-1"]), "the old password still signs in");
    assert!(accepts(&fx, &["login", "alice", "alice-pw-NEW"]), "the new password does not sign in");
}

/// Row 67: the Devices page and the pairing form, end to end between two browsers.
#[tokio::test(flavor = "multi_thread")]
async fn devices_page_pairs_scopes_and_revokes_a_phone() {
    if !enabled() {
        return;
    }
    let fx = fixture_with("devices", &[], |c| c.lan_names = vec!["ragon-box.local".into()]).await;
    drive(&fx, "devices", &[]).await;
}

/// Row 71 (company sign-in): a device approval started at /device goes through company sign-in at the
/// provider, the first-name screen, and back to /device, where the waiting device code is approved.
/// The accounts service is the shipped one with company sign-in on; the provider is the repository's
/// in-process test provider. The check afterwards asks the accounts service whether the code was approved.
#[tokio::test(flavor = "multi_thread")]
async fn company_sign_in_returns_to_the_device_form_and_approves_the_waiting_client() {
    if !enabled() {
        return;
    }
    // The accounts service must know the web server's port before it starts: the provider sends the
    // browser back to that origin, and a page served from another one is a per-account home.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("--company=https://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let fx = fixture_on("company", &[&origin, "root:a-long-local-admin-password"], listener, |_| {}).await;
    let (idp, code) = (fx.ready["idp"].to_string(), fx.ready["device_code"].as_str().unwrap().to_string());
    assert!(!approved(&fx, &code), "the device code is approved before anybody signed in");
    drive(&fx, "company", &[&idp, &code, "dana"]).await;
    assert!(approved(&fx, &code), "the page said Approved but the accounts service did not approve the device code");
}

/// Row 71: the packaged listener answers a clean browser, and every recorded signed-out sidecar route
/// answers as recorded (tests/test_sidecar_conformance_web.py in its live mode against this server).
#[tokio::test(flavor = "multi_thread")]
async fn signed_out_front_and_sidecar_routes_answer_as_recorded() {
    if !enabled() {
        return;
    }
    let fx = fixture("front", &[]).await;
    drive(&fx, "front", &[]).await;
    let (base, root) = (fx.base.clone(), repo());
    let output = tokio::task::spawn_blocking(move || {
        let mut command = python();
        if let Some(lib) = std::env::var_os("RAGON_PYTEST_PATH") {
            let mut path = std::ffi::OsString::from(root.as_os_str());
            path.push(":");
            path.push(lib);
            command.env("PYTHONPATH", path);
        }
        command
            .current_dir(&root)
            .env("RAGON_SIDECAR_WEB_URL", &base)
            .args(["-m", "pytest", "tests/test_sidecar_conformance_web.py", "-k", "live", "-q", "-p", "no:cacheprovider"])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && text.contains(" passed") && !text.contains(" failed"), "live sidecar conformance: {text}{}", String::from_utf8_lossy(&output.stderr));
}

/// Audit row 75: a Mini App launch on the locked front shows its pairing code, the bot's owner approves
/// it through the real route, and the page that is already open reloads into the app by itself.
#[tokio::test(flavor = "multi_thread")]
async fn telegram_front_reloads_by_itself_once_the_bot_approves() {
    if !enabled() {
        return;
    }
    let fx = fixture_with("telegram", &[], |c| {
        c.public_names = vec!["node.example.ts.net".to_string()];
        let chat = c.codex_home.join("chat");
        std::fs::create_dir_all(&chat).unwrap();
        std::fs::write(chat.join("telegram.json"), r#"{"token":"7:tok","consented":1,"users":[42]}"#).unwrap();
    })
    .await;
    drive(&fx, "telegram", &["7:tok", "42", "node.example.ts.net"]).await;
    let devices = auth::load_devices(&fx.server.config.state_dir);
    assert_eq!(devices.len(), 1, "exactly the approved Mini App is paired");
    assert_eq!(devices[0].name, "telegram-app");
}

/// Audit row 65: requests built by the shipped TypeScript builder (restRequest.ts with the generated
/// route table) reach the compiled server from a real browser: a read, a path-parameter change, a
/// refused bodyless DELETE and the confirmed one, each checked against the device list on disk.
#[tokio::test(flavor = "multi_thread")]
async fn admin_requests_from_the_typescript_builder_reach_the_server() {
    if !enabled() {
        return;
    }
    let fx = fixture("adminrest", &[]).await;
    let (id, _token) = auth::add_device(&fx.server.config.state_dir, "builder-phone").unwrap();
    let ui = repo().join("desktop/ui/src/admin");
    drive(&fx, "adminRest", &[ui.join("restRequest.ts").to_str().unwrap(), ui.join("generated/routes.ts").to_str().unwrap(), &id]).await;
    let devices = auth::load_devices(&fx.server.config.state_dir);
    assert!(devices.iter().all(|d| d.id != id), "the confirmed DELETE removed the device");
}
