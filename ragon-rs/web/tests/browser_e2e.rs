//! The shipped sign-in and Account pages in a real browser (fake-tests audit rows 54–61): a real
//! Chromium submits the real forms of a real `ragon web` server, which talks to the real accounts
//! service (the Python service, its real store and its real signing key), and
//! `scripts/qa/web_browser_e2e_drive.mjs` judges what the accounts service and the server hold
//! afterwards. Nothing in the path is a stand-in.
//!
//! It needs a built Chromium and the `playwright` node module, so it is `#[ignore]`d in a plain
//! `cargo test` and run with `--ignored` by the "Test the web pages in a real browser" step of
//! `.github/workflows/release-build.yml`; once asked for, a missing piece
//! fails it, it never skips:
//!   [RAGON_BROWSER_E2E_ROOT=<source checkout; required for an exported build>]
//!   RAGON_BROWSER_E2E_MODULES=<dir with node_modules/playwright, e.g. desktop/electron>
//!   [RAGON_BROWSER_E2E_NODE=<node>] [RAGON_BROWSER_E2E_PYTHON=<python3>] [CHROMIUM_EXECUTABLE=<path>]
//!   cargo test --release -p ragon-web-server --test browser_e2e -- --ignored --nocapture

use std::io::BufRead;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::Child;
use std::process::Command;
use std::process::Stdio;

use axum::http::{HeaderMap, header};
use ragon_web_server::admin::ask;
use ragon_web_server::auth;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use serde_json::Value;
use serde_json::json;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn repo_root() -> PathBuf {
    env("RAGON_BROWSER_E2E_ROOT").map(PathBuf::from).unwrap_or_else(|| {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").canonicalize().unwrap()
    })
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// The accounts service of the run, killed when the run ends.
struct Accounts(Child);

impl Drop for Accounts {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn python() -> String {
    env("RAGON_BROWSER_E2E_PYTHON").unwrap_or_else(|| "python3".to_string())
}

fn seed(dir: &Path, store: &Path) -> Value {
    let out = Command::new(python())
        .args(["-I", "scripts/qa/web_browser_e2e_seed.py"])
        .arg(store)
        .arg(repo_root())
        .current_dir(repo_root())
        .env("HOME", dir.join("home"))
        .output()
        .expect("python3 runs");
    assert!(out.status.success(), "seed failed: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).expect("the seed prints JSON")
}

fn start_accounts(dir: &Path, store: &Path, port: u16) -> Accounts {
    let child = Command::new(python())
        .args(["-m", "dreamference.accounts.accounts_service", "--port", &port.to_string(), "--store"])
        .arg(store)
        .args(["--primary-name", "box"])
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("HOME", dir.join("home"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the accounts service starts");
    let accounts = Accounts(child);
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return accounts;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("the accounts service never listened on {port}");
}

/// A synthetic completion for a real Ask Admin turn. Inference is outside the sign-out check.
async fn start_ask_fixture(server: &Server) -> tokio::task::JoinHandle<()> {
    use axum::{Router, routing::{get, post}};

    // A string body with its type: the crate takes axum without the `json` feature.
    let reply = |body: Value| ([(header::CONTENT_TYPE, "application/json")], body.to_string());

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    server.admin.set_parts(move |parts| parts.ask_model = addr);
    let router = Router::new()
        .route("/v1/models", get(move || async move { reply(json!({ "data": [{ "id": "test-model" }] })) }))
        .route("/v1/chat/completions", post(move || async move {
            reply(json!({ "choices": [{ "message": { "content": r#"{"answer":"Use the Accounts page."}"# } }] }))
        }));
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Chromium and playwright: run by the release check with --ignored"]
async fn the_signin_and_account_pages_work_in_a_real_browser_against_the_real_accounts_service() {
    let modules = env("RAGON_BROWSER_E2E_MODULES").expect("RAGON_BROWSER_E2E_MODULES names a folder with node_modules/playwright");
    let dir = PathBuf::from("/tmp").join(format!("browser-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("home")).unwrap();
    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _scratch = Scratch(dir.clone());

    let store = dir.join("accounts").join("accounts.db");
    std::fs::create_dir_all(store.parent().unwrap()).unwrap();
    let users = seed(&dir, &store);
    let accounts_port = free_port();
    let _accounts = start_accounts(&dir, &store, accounts_port);

    let web_port = free_port();
    let config = Config {
        accounts_addr: format!("127.0.0.1:{accounts_port}"),
        accounts_url: Some(format!("http://127.0.0.1:{accounts_port}")),
        ..Config::for_test(&dir, dir.join("home").join(".ragon"), web_port)
    };
    let served = Server::new(config).unwrap();
    let ask_fixture = start_ask_fixture(&served).await;
    // The account this `ragon web` serves, as a node's supervisor writes it.
    std::fs::write(
        served.config.state_dir.join("served-account.json"),
        json!({ "user_id": users["ann"]["user_id"], "username": "ann" }).to_string(),
    )
    .unwrap();
    let codes: Vec<String> = (0..7).map(|_| auth::issue_login_code(&served.config.state_dir).unwrap()).collect();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", web_port)).await.unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(served.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));

    let mut cat = users["cat"].clone();
    cat["new_password"] = json!("cat-replacement-password");
    let mut dee = users["dee"].clone();
    dee["new_password"] = json!("dee-replacement-password");
    let config = json!({
        "url": format!("http://127.0.0.1:{web_port}"),
        "accounts": format!("http://127.0.0.1:{accounts_port}"),
        "modules": modules,
        "codes": codes,
        "ann": users["ann"],
        "dan": users["dan"],
        "cat": cat,
        "dee": dee,
    });
    let state = served.clone();
    let users = users.clone();
    let runtime = tokio::runtime::Handle::current();
    let verdict = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(env("RAGON_BROWSER_E2E_NODE").unwrap_or_else(|| "node".to_string()))
            .arg(repo_root().join("scripts/qa/web_browser_e2e_drive.mjs"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("node runs the driver");
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, "{config}").unwrap();
        let mut checks: Vec<(String, bool, String)> = Vec::new();
        let mut finished = false;
        let mut attach_events = None;
        let grant_detail = regex::Regex::new(r"^status=[0-9]{3} token_present=(true|false)$").unwrap();
        for line in std::io::BufReader::new(child.stdout.take().unwrap()).lines() {
            let line = line.unwrap();
            let Ok(seen) = serde_json::from_str::<Value>(&line) else { continue };
            if let Some(name) = seen.get("probe").and_then(Value::as_str) {
                let value = match name {
                    "has_session" => json!(state.login.has_session()),
                    "app_refreshed" => {
                        let reply = runtime.block_on(state.login.refresh_answer(json!(1)));
                        json!(reply["result"]["chatgptAccountId"] == users["ann"]["user_id"]
                            && reply["result"]["accessToken"].as_str().is_some_and(|token| !token.is_empty()))
                    }
                    "watch_attach" => {
                        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                        state.login.register(u64::MAX, tx);
                        let initial_handoff = rx.try_recv().is_ok();
                        attach_events = Some(rx);
                        json!(initial_handoff)
                    }
                    "attached_successor" => {
                        // Only a new login RPC after reopening /signin counts as reattachment.
                        state.login.forget(u64::MAX);
                        let mut rx = attach_events.take().expect("watch for attach before reloading");
                        let login = rx.try_recv().ok().and_then(|message| {
                            serde_json::from_str::<Value>(message.to_text().ok()?).ok()
                        });
                        json!(login.is_some_and(|rpc| {
                            rpc["method"] == "account/login/start"
                                && rpc["params"]["chatgptAccountId"] == users["ann"]["user_id"]
                                && seen["token"].is_string()
                                && rpc["params"]["accessToken"] == seen["token"]
                        }))
                    }
                    "ask_history_size" => {
                        let mut headers = HeaderMap::new();
                        let token = seen["token"].as_str().filter(|token| !token.is_empty())
                            .expect("an Ask history probe needs the signed-in browser's credential");
                        headers.insert(header::AUTHORIZATION, format!("Bearer {token}").parse().unwrap());
                        json!(state.admin.conversations.history(&ask::session_of(&headers)).len())
                    }
                    who if who.starts_with("serve:") => {
                        let user = &users[&who["serve:".len()..]];
                        let file = state.config.state_dir.join(server::SERVED_ACCOUNT);
                        std::fs::write(file, json!({ "user_id": user["user_id"], "username": user["name"] }).to_string()).unwrap();
                        json!(true)
                    }
                    other => panic!("the driver asked for an unknown probe {other}"),
                };
                writeln!(stdin, "{}", json!({ "value": value })).unwrap();
            } else if let Some(name) = seen.get("check").and_then(Value::as_str) {
                let ok = seen["ok"].as_bool().unwrap_or(false);
                let detail = seen["detail"].as_str().unwrap_or("").to_string();
                if name.starts_with("56 Approve ") || name.starts_with("56 Deny ") {
                    // Validate before printing: an unexpected response body can contain a live token.
                    assert!(
                        grant_detail.is_match(&detail),
                        "unsafe device grant diagnostic"
                    );
                }
                println!("{} {name} {detail}", if ok { "ok  " } else { "FAIL" });
                checks.push((name.to_string(), ok, detail));
            } else if seen.get("done").is_some() {
                finished = true;
            }
        }
        let _ = child.wait();
        (checks, finished)
    })
    .await
    .unwrap();
    let _ = stop.send(());
    let _ = serving.await;
    ask_fixture.abort();

    let (checks, finished) = verdict;
    assert!(finished, "the driver did not reach its end");
    let failed: Vec<_> = checks.iter().filter(|(_, ok, _)| !ok).collect();
    assert!(failed.is_empty(), "failed: {failed:#?}");
    for row in ["54 ", "55 ", "56 ", "57 ", "58 ", "59 ", "60 ", "61 ", "67 "] {
        assert!(checks.iter().any(|(name, ok, _)| *ok && name.starts_with(row)), "no passing check for audit row {row}");
    }
}

/// Row 71: a company sign-in that starts on the device approval page comes back to it, for a new
/// identity (first-name screen) and for the same identity again. The accounts service is the real
/// one with its enterprise flow; only the provider's side is a stand-in.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Chromium and playwright: run by the release check with --ignored"]
async fn company_signin_started_at_the_device_page_returns_to_the_device_form() {
    let modules = env("RAGON_BROWSER_E2E_MODULES").expect("RAGON_BROWSER_E2E_MODULES names a folder with node_modules/playwright");
    let dir = PathBuf::from("/tmp").join(format!("browser-company-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("home")).unwrap();
    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _scratch = Scratch(dir.clone());
    std::fs::create_dir_all(dir.join("accounts")).unwrap();

    let web_port = free_port();
    let service = Command::new(python())
        .args(["-I", "scripts/qa/web_browser_company_service.py"])
        .arg(repo_root())
        .arg(dir.join("accounts").join("accounts.db"))
        .arg(format!("http://127.0.0.1:{web_port}"))
        .current_dir(repo_root())
        .env("HOME", dir.join("home"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("the company accounts service starts");
    let mut service = Accounts(service);
    let mut first_line = String::new();
    std::io::BufReader::new(service.0.stdout.take().unwrap()).read_line(&mut first_line).unwrap();
    let ready: Value = serde_json::from_str(&first_line).unwrap_or_else(|_| panic!("the company accounts service said {first_line:?}"));
    let accounts_port = ready["port"].as_u64().unwrap();

    let config = Config {
        accounts_addr: format!("127.0.0.1:{accounts_port}"),
        accounts_url: Some(format!("http://127.0.0.1:{accounts_port}")),
        ..Config::for_test(&dir, dir.join("home").join(".ragon"), web_port)
    };
    let served = Server::new(config).unwrap();
    let codes: Vec<String> = (0..2).map(|_| auth::issue_login_code(&served.config.state_dir).unwrap()).collect();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", web_port)).await.unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(served.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));
    let config = json!({
        "url": format!("http://127.0.0.1:{web_port}"),
        "accounts": format!("http://127.0.0.1:{accounts_port}"),
        "idp": format!("http://127.0.0.1:{}", ready["idp"]),
        "modules": modules,
        "codes": codes,
        "username": "dana",
    });
    let output = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(env("RAGON_BROWSER_E2E_NODE").unwrap_or_else(|| "node".to_string()))
            .arg(repo_root().join("scripts/qa/web_browser_company_drive.mjs"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("node runs the driver");
        writeln!(child.stdin.take().unwrap(), "{config}").unwrap();
        let mut checks: Vec<(String, bool, String)> = Vec::new();
        let mut finished = false;
        for line in std::io::BufReader::new(child.stdout.take().unwrap()).lines() {
            let Ok(seen) = serde_json::from_str::<Value>(&line.unwrap()) else { continue };
            if let Some(name) = seen.get("check").and_then(Value::as_str) {
                let ok = seen["ok"].as_bool().unwrap_or(false);
                let detail = seen["detail"].as_str().unwrap_or("").to_string();
                println!("{} {name} {detail}", if ok { "ok  " } else { "FAIL" });
                checks.push((name.to_string(), ok, detail));
            } else if seen.get("done").is_some() {
                finished = true;
            }
        }
        let _ = child.wait();
        (checks, finished)
    })
    .await
    .unwrap();
    let _ = stop.send(());
    let _ = serving.await;

    let (checks, finished) = output;
    assert!(finished, "the driver did not reach its end");
    let failed: Vec<_> = checks.iter().filter(|(_, ok, _)| !ok).collect();
    assert!(failed.is_empty(), "failed: {failed:#?}");
    for name in ["71 a new company identity", "71 choosing the name returns", "71 a returning company identity", "71 first sign-in", "71 returning sign-in"] {
        assert!(checks.iter().any(|(n, ok, _)| *ok && n.starts_with(name)), "no passing check {name}");
    }
}
