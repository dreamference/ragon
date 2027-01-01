//! The shipped sign-in and Account pages in a real browser (fake-tests audit rows 54–61): a real
//! Chromium submits the real forms of a real `ragon web` server, which talks to the real accounts
//! service (the Python service, its real store and its real signing key), and
//! `scripts/qa/web_browser_e2e_drive.mjs` judges what the accounts service and the server hold
//! afterwards. Nothing in the path is a stand-in.
//!
//! The Ask dictation test records through the real page, `ragon app-server` and native speech
//! sidecar; only the speech inference backend is a stand-in.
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

/// A service process of the run, killed when the run ends.
struct Accounts(Child);

impl Drop for Accounts {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The interpreter's full path: a test writes it into the first line of a script, where the bare
/// name `python3` starts nothing.
fn python() -> String {
    let name = env("RAGON_BROWSER_E2E_PYTHON").unwrap_or_else(|| "python3".to_string());
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join(&name))
        .find(|path| path.is_file())
        .expect("find the Python interpreter with ragon-admin installed")
        .display()
        .to_string()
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

/// Script only the upstream Forgejo exchange. The browser, Ragon sign-in, gate and forge proxy
/// all run normally. The consent document is on another site so Chromium applies SameSite.
async fn start_forge_fixture(web_port: u16) -> String {
    use axum::http::{HeaderMap, StatusCode, header};
    use axum::response::{Html, IntoResponse};
    use axum::routing::get;

    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = socket.local_addr().unwrap().port();
    let consent = format!("http://localhost:{port}/consent");
    let callback = format!("http://127.0.0.1:{web_port}/forge/user/oauth2/ragon/callback?state=fixture&amp;code=sample");
    let router = axum::Router::new()
        .route("/user/oauth2/ragon", get(move || async move {
            (StatusCode::FOUND, [
                (header::LOCATION, consent.as_str()),
                (header::SET_COOKIE, "session=pending; Path=/forge/; SameSite=Lax; HttpOnly"),
            ]).into_response()
        }))
        .route("/consent", get(move || async move { Html(format!(r#"<a href="{callback}">Allow</a>"#)) }))
        .route("/user/oauth2/ragon/callback", get(|headers: HeaderMap, uri: axum::http::Uri| async move {
            if headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) != Some("session=pending")
                || uri.query() != Some("state=fixture&code=sample")
            {
                return StatusCode::BAD_REQUEST.into_response();
            }
            (StatusCode::SEE_OTHER, [
                (header::LOCATION, "/forge/"),
                (header::SET_COOKIE, "session=member; Path=/forge/; SameSite=Lax; HttpOnly"),
            ]).into_response()
        }))
        .route("/", get(|headers: HeaderMap| async move {
            if headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) == Some("session=member") {
                (StatusCode::OK, "Fixture member dashboard")
            } else {
                (StatusCode::UNAUTHORIZED, "No Forge session")
            }
        }));
    tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
    format!("http://127.0.0.1:{port}")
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
        forge_url: Some(start_forge_fixture(web_port).await),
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
    for row in ["7 ", "54 ", "55 ", "56 ", "57 ", "58 ", "59 ", "60 ", "61 ", "67 "] {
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Chromium, playwright and a built ragon: run by the release check with --ignored"]
async fn browser_ask_dictation_puts_the_speech_transcript_in_the_composer() {
    let modules = env("RAGON_BROWSER_E2E_MODULES").expect("RAGON_BROWSER_E2E_MODULES names a folder with node_modules/playwright");
    let ragon = built_ragon();
    let fixtures = repo_root().join("ragon-rs/web/tests");
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    let home = dir.join("home");
    std::fs::create_dir(&home).unwrap();
    let runtime = tempfile::Builder::new().prefix("runtime").tempdir_in(dir).unwrap();
    let store = dir.join("accounts.db");
    let users = seed(dir, &store);
    let accounts_port = free_port();
    let _accounts = start_accounts(dir, &store, accounts_port);

    let mut speech = Accounts(Command::new(python())
        .arg(fixtures.join("browser_speech.py"))
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("HOME", &home)
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the native speech sidecar"));
    let mut ready = String::new();
    std::io::BufReader::new(speech.0.stdout.take().unwrap()).read_line(&mut ready).unwrap();
    let speech_port: u16 = ready.trim().parse().expect("the speech sidecar reports its bound port");

    // Ask shows its composer only once a real `ragon app-server` has answered.
    let model = start_mock_ask_model().await;
    let codex_home = home.join(".ragon");
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let web_port = listener.local_addr().unwrap().port();
    let base = Config::for_test(dir, codex_home.clone(), web_port);
    let served = Server::new(Config {
        accounts_addr: format!("127.0.0.1:{accounts_port}"),
        accounts_url: Some(format!("http://127.0.0.1:{accounts_port}")),
        speech_addr: format!("127.0.0.1:{speech_port}"),
        user_config: Some(home.join(".config/dreamference/config.toml")),
        launch: ragon_web_server::app_server::Launch {
            ragon,
            env: vec![
                ("HOME".to_string(), home.display().to_string()),
                ("CODEX_HOME".to_string(), codex_home.display().to_string()),
                ("XDG_RUNTIME_DIR".to_string(), runtime.path().display().to_string()),
                ("XDG_CONFIG_HOME".to_string(), home.join(".config").display().to_string()),
                ("DREAMFERENCE_VLLM_HOST".to_string(), format!("http://127.0.0.1:{}", model.port)),
                ("RAGON_ACCOUNTS_URL".to_string(), format!("http://127.0.0.1:{accounts_port}")),
            ],
            log: base.state_dir.join("app-server.log"),
        },
        ..base
    }).unwrap();
    std::fs::write(
        served.config.state_dir.join(server::SERVED_ACCOUNT),
        json!({ "user_id": users["ann"]["user_id"], "username": "ann" }).to_string(),
    ).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(served, vec![listener], async move {
        let _ = stopped.await;
    }));

    let config = json!({
        "url": format!("http://127.0.0.1:{web_port}"),
        "modules": modules,
        "user": users["ann"],
    });
    let status = tokio::task::spawn_blocking(move || {
        let mut driver = Accounts(Command::new(env("RAGON_BROWSER_E2E_NODE").unwrap_or_else(|| "node".to_string()))
            .arg(fixtures.join("browser_speech.mjs"))
            .stdin(Stdio::piped())
            .spawn()
            .expect("start the Chromium dictation driver"));
        writeln!(driver.0.stdin.take().unwrap(), "{config}").unwrap();
        driver.0.wait().expect("wait for the Chromium dictation driver")
    }).await.unwrap();
    let _ = stop.send(());
    serving.await.unwrap().expect("stop ragon web");
    assert!(status.success(), "Chromium dictation driver failed: {status}");
}

fn built_ragon() -> PathBuf {
    if let Some(explicit) = env("RAGON_BROWSER_E2E_RAGON") {
        let path = PathBuf::from(&explicit);
        assert!(path.is_file(), "RAGON_BROWSER_E2E_RAGON={explicit} is not a file");
        return path;
    }
    let bin_name = if cfg!(windows) { "codex.exe" } else { "codex" };
    if let Ok(exe) = std::env::current_exe()
        && let Some(sibling) = exe.parent().and_then(Path::parent).map(|dir| dir.join(bin_name))
        && sibling.is_file()
    {
        return sibling;
    }
    let out = Command::new(python())
        .args([
            "-c",
            "from dreamference.runner.codex_branded_builder import CodexBrandedBuilder as B; print(B.executable_path())",
        ])
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .output()
        .expect("python3 resolves CodexBrandedBuilder.executable_path()");
    if out.status.success() {
        let candidate = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("could not find a built ragon binary (set RAGON_BROWSER_E2E_RAGON or build ragon first)");
}

struct MockAskModel {
    port: u16,
    requests: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockAskModel {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        self.task.abort();
    }
}

fn sse_frame(event: &Value) -> String {
    let kind = event["type"].as_str().expect("SSE event carries type");
    format!("event: {kind}\ndata: {event}\n\n")
}

fn http_chunk(payload: &str) -> Vec<u8> {
    format!("{:x}\r\n{payload}\r\n", payload.len()).into_bytes()
}

async fn handle_mock_model_conn(
    mut stream: tokio::net::TcpStream,
    requests: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
) {
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;

    let mut buf = Vec::with_capacity(8192);
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let Ok(n) = stream.read(&mut tmp).await else { return };
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 256 * 1024 {
            return;
        }
    };
    let head_text = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head_text.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_path = parts.next().unwrap_or("");
    let path = raw_path.split('?').next().unwrap_or("").trim_end_matches('/');

    let mut content_length: usize = 0;
    for line in lines {
        if let Some((name, val)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = val.trim().parse::<usize>().unwrap_or(0);
        }
    }
    while buf.len() < header_end + content_length {
        let Ok(n) = stream.read(&mut tmp).await else { break };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body_bytes = &buf[header_end..buf.len().min(header_end + content_length)];

    if method == "GET" && path == "/v1/models" {
        let body = json!({
            "object": "list",
            "data": [{
                "id": "stub-ask-model",
                "object": "model",
                "owned_by": "ci",
                "max_model_len": 32768
            }]
        })
        .to_string();
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes()).await;
        let _ = stream.flush().await;
        return;
    }

    if method == "POST" && path == "/v1/responses" {
        let parsed: Value = serde_json::from_slice(body_bytes).unwrap_or_else(|_| json!({}));
        let current = parsed["input"]
            .as_array()
            .and_then(|items| items.iter().rev().find(|item| item["role"] == "user"))
            .map(Value::to_string)
            .unwrap_or_default();
        requests.lock().unwrap().push(parsed);

        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
        if stream.write_all(head.as_bytes()).await.is_err() || stream.flush().await.is_err() {
            return;
        }

        if current.contains("HOLD_STREAM_FOR_STOP") {
            let first = format!(
                "{}{}{}",
                sse_frame(&json!({ "type": "response.created", "response": { "id": "resp-hold" } })),
                sse_frame(&json!({
                    "type": "response.output_item.added",
                    "item": {
                        "type": "message",
                        "role": "assistant",
                        "id": "msg-hold",
                        "content": [{ "type": "output_text", "text": "" }]
                    }
                })),
                sse_frame(&json!({ "type": "response.output_text.delta", "delta": "STREAMING-BEFORE-STOP" })),
            );
            if stream.write_all(&http_chunk(&first)).await.is_err() || stream.flush().await.is_err() {
                return;
            }
            // Hold the stream open while the browser verifies live partial text and clicks Stop.
            tokio::time::sleep(std::time::Duration::from_secs(20)).await;
            let _ = stream.write_all(b"0\r\n\r\n").await;
            let _ = stream.flush().await;
            return;
        }

        let start_events = format!(
            "{}{}",
            sse_frame(&json!({ "type": "response.created", "response": { "id": "resp-ask-63" } })),
            sse_frame(&json!({
                "type": "response.output_item.added",
                "item": {
                    "type": "message",
                    "role": "assistant",
                    "id": "msg-ask-63",
                    "content": [{ "type": "output_text", "text": "" }]
                }
            })),
        );
        if stream.write_all(&http_chunk(&start_events)).await.is_err() || stream.flush().await.is_err() {
            return;
        }

        let deltas = match current.as_str() {
            text if text.contains("REFUSED_ASK_6895") => [
                "I cannot answer with ",
                "ASK-STREAM-ALPHA-BRAVO-",
                "SURVIVES-REOPEN-63",
            ],
            text if text.contains("RESUMED_ASK_6895") => ["RESUMED-", "ASK-", "6895"],
            text if text.contains("WORK_SHARED_6895") => ["WORK-", "SHARED-", "6895"],
            text if text.contains("WORK_PARENT_6895") => ["WORK-", "PARENT-", "6895"],
            text if text.contains("WORK_CHILD_6895") => ["WORK-", "CHILD-", "6895"],
            _ => ["ASK-STREAM-ALPHA-", "BRAVO-", "SURVIVES-REOPEN-63"],
        };
        for delta in deltas {
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            let frame = sse_frame(&json!({ "type": "response.output_text.delta", "delta": delta }));
            if stream.write_all(&http_chunk(&frame)).await.is_err() || stream.flush().await.is_err() {
                return;
            }
        }

        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        // The exact words, then the turn fails: what is on the page is no answer. `invalid_prompt` is never retried.
        if current.contains("ERRORED_ASK_6895") {
            let failed = sse_frame(&json!({
                "type": "response.failed",
                "response": { "id": "resp-ask-63", "error": { "code": "invalid_prompt", "message": "the model failed after its text" } }
            }));
            let _ = stream.write_all(&http_chunk(&failed)).await;
            let _ = stream.write_all(b"0\r\n\r\n").await;
            let _ = stream.flush().await;
            return;
        }
        let full_text = deltas.concat();
        let finish_events = format!(
            "{}{}",
            sse_frame(&json!({
                "type": "response.output_item.done",
                "item": {
                    "type": "message",
                    "role": "assistant",
                    "id": "msg-ask-63",
                    "content": [{ "type": "output_text", "text": full_text }]
                }
            })),
            sse_frame(&json!({
                "type": "response.completed",
                "response": {
                    "id": "resp-ask-63",
                    "usage": {
                        "input_tokens": 12,
                        "input_tokens_details": null,
                        "output_tokens": 6,
                        "output_tokens_details": null,
                        "total_tokens": 18
                    }
                }
            })),
        );
        let _ = stream.write_all(&http_chunk(&finish_events)).await;
        let _ = stream.write_all(b"0\r\n\r\n").await;
        let _ = stream.flush().await;
        return;
    }

    let resp = "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.flush().await;
}

async fn start_mock_ask_model() -> MockAskModel {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let req_clone = requests.clone();
    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { break };
                    let reqs = req_clone.clone();
                    tokio::spawn(handle_mock_model_conn(stream, reqs));
                }
            }
        }
    });
    MockAskModel {
        port,
        requests,
        stop: Some(stop_tx),
        task,
    }
}

enum RunningWeb {
    InstalledSubprocess(Child),
    InProcess {
        served: std::sync::Arc<Server>,
        stop: Option<tokio::sync::oneshot::Sender<()>>,
        task: tokio::task::JoinHandle<std::io::Result<()>>,
    },
}

struct WebHarness {
    ragon_bin: PathBuf,
    dir: PathBuf,
    home: PathBuf,
    codex_home: PathBuf,
    runtime_dir: PathBuf,
    web_port: u16,
    accounts_port: u16,
    model_port: u16,
    prefer_installed: bool,
    running: Option<RunningWeb>,
}

impl WebHarness {
    fn child_env(&self) -> Vec<(String, String)> {
        vec![
            ("HOME".to_string(), self.home.display().to_string()),
            ("CODEX_HOME".to_string(), self.codex_home.display().to_string()),
            ("XDG_RUNTIME_DIR".to_string(), self.runtime_dir.display().to_string()),
            ("XDG_CONFIG_HOME".to_string(), self.home.join(".config").display().to_string()),
            ("DREAMFERENCE_VLLM_HOST".to_string(), format!("http://127.0.0.1:{}", self.model_port)),
            ("RAGON_ACCOUNTS_URL".to_string(), format!("http://127.0.0.1:{}", self.accounts_port)),
        ]
    }

    fn start(&mut self, handle: &tokio::runtime::Handle) {
        self.stop(handle);
        if self.prefer_installed || ragon_web_server::assets::ui_asset("index.html").is_none() {
            let mut cmd = Command::new(&self.ragon_bin);
            cmd.args([
                "web",
                "serve",
                "--port",
                &self.web_port.to_string(),
                "--accounts-port",
                &self.accounts_port.to_string(),
            ])
            .current_dir(&self.home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
            for (k, v) in self.child_env() {
                cmd.env(k, v);
            }
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                cmd.process_group(0);
            }
            let child = cmd.spawn().expect("installed ragon web serve starts");
            self.running = Some(RunningWeb::InstalledSubprocess(child));
        } else {
            let base_cfg = Config::for_test(&self.dir, self.codex_home.clone(), self.web_port);
            let app_log = base_cfg.state_dir.join("app-server.log");
            let config = Config {
                accounts_addr: format!("127.0.0.1:{}", self.accounts_port),
                accounts_url: Some(format!("http://127.0.0.1:{}", self.accounts_port)),
                user_config: Some(self.home.join(".config").join("dreamference").join("config.toml")),
                launch: ragon_web_server::app_server::Launch {
                    ragon: self.ragon_bin.clone(),
                    env: self.child_env(),
                    log: app_log,
                },
                ..base_cfg
            };
            let served = handle.block_on(async {
                let served = Server::new(config).unwrap();
                let listener = tokio::net::TcpListener::bind(("127.0.0.1", self.web_port)).await.unwrap();
                let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
                let s = served.clone();
                let task = tokio::spawn(server::serve(s, vec![listener], async move {
                    let _ = stopped.await;
                }));
                (served, stop, task)
            });
            self.running = Some(RunningWeb::InProcess {
                served: served.0,
                stop: Some(served.1),
                task: served.2,
            });
        }

        for _ in 0..150 {
            if std::net::TcpStream::connect(("127.0.0.1", self.web_port)).is_ok() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("ragon web never listened on {}", self.web_port);
    }

    fn stop(&mut self, handle: &tokio::runtime::Handle) {
        let Some(running) = self.running.take() else { return };
        match running {
            RunningWeb::InstalledSubprocess(mut child) => {
                #[cfg(unix)]
                {
                    let pid = child.id() as i32;
                    unsafe {
                        libc::kill(pid, libc::SIGTERM);
                    }
                    for _ in 0..50 {
                        if child.try_wait().ok().flatten().is_some() {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    unsafe {
                        libc::kill(-pid, libc::SIGKILL);
                    }
                }
                #[cfg(not(unix))]
                {
                    let _ = child.kill();
                }
                let _ = child.wait();
            }
            RunningWeb::InProcess { served, mut stop, task } => {
                handle.block_on(async {
                    served.app_server.stop_child().await;
                    if let Some(tx) = stop.take() {
                        let _ = tx.send(());
                    }
                    let _ = task.await;
                });
            }
        }
        for _ in 0..30 {
            if std::net::TcpStream::connect(("127.0.0.1", self.web_port)).is_err() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}

impl Drop for WebHarness {
    fn drop(&mut self) {
        if let Some(RunningWeb::InstalledSubprocess(mut child)) = self.running.take() {
            #[cfg(unix)]
            {
                let pid = child.id() as i32;
                unsafe {
                    libc::kill(pid, libc::SIGTERM);
                }
                for _ in 0..20 {
                    if child.try_wait().ok().flatten().is_some() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
            #[cfg(not(unix))]
            {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
    }
}

/// Tracker #13 (fake-tests audit row 63 / a-web-03 / a-ask-13): Browser Ask chat on an installed
/// build. Headless Chromium signs into a real `ragon web` server (running the installed `ragon web
/// serve` binary when built without `RAGON_WEB_UI_DIST` in `release-build.yml`, or when
/// `RAGON_BROWSER_E2E_INSTALLED=1`, and in-process `Server` when `RAGON_WEB_UI_DIST` is passed to
/// `cargo test`), sends Ask turns via the real composer to a real `ragon app-server` backed by a
/// scripted `/v1/responses` SSE model server, asserts live partial streaming + the Stop button
/// (`turn/interrupt`), asserts the full multi-chunk streamed answer and `$CODEX_HOME/ask/<thread>`
/// scratch folder, and asserts the streamed answer survives both in-session reopen and a full
/// server restart + browser reload reopen. Removing `dispatch(data.event)` at
/// `ragon-rs/web/static/bridge.js:36` breaks event delivery and fails this test.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Chromium, playwright and a built ragon: run by the release check with --ignored"]
async fn browser_ask_chat_streams_stops_and_survives_reopen_on_an_installed_build() {
    let modules = env("RAGON_BROWSER_E2E_MODULES").expect("RAGON_BROWSER_E2E_MODULES names a folder with node_modules/playwright");
    let ragon_bin = built_ragon();

    let dir = PathBuf::from("/tmp").join(format!("browser-ask-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = dir.join("home");
    let codex_home = home.join(".ragon");
    let runtime_dir = dir.join("runtime");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&runtime_dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&runtime_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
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

    let model = start_mock_ask_model().await;
    let model_requests = model.requests.clone();

    let state_dir = auth::state_dir(&codex_home);
    std::fs::create_dir_all(&state_dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::fs::write(
        state_dir.join(server::SERVED_ACCOUNT),
        json!({ "user_id": users["ann"]["user_id"], "username": "ann" }).to_string(),
    )
    .unwrap();

    let web_port = free_port();
    let prefer_installed = env("RAGON_BROWSER_E2E_INSTALLED").as_deref() == Some("1");
    let harness = std::sync::Arc::new(std::sync::Mutex::new(WebHarness {
        ragon_bin,
        dir: dir.clone(),
        home: home.clone(),
        codex_home: codex_home.clone(),
        runtime_dir,
        web_port,
        accounts_port,
        model_port: model.port,
        prefer_installed,
        running: None,
    }));

    let handle = tokio::runtime::Handle::current();
    let h_start = harness.clone();
    let handle_start = handle.clone();
    tokio::task::spawn_blocking(move || {
        h_start.lock().unwrap().start(&handle_start);
    })
    .await
    .unwrap();

    let driver_cfg = json!({
        "url": format!("http://127.0.0.1:{web_port}"),
        "modules": modules,
        "user": {
            "name": users["ann"]["name"],
            "password": users["ann"]["password"],
        },
    });
    let h_driver = harness.clone();
    let handle_driver = handle.clone();
    let ask_root = ragon_web_server::ask::root(&codex_home);
    let verdict = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(env("RAGON_BROWSER_E2E_NODE").unwrap_or_else(|| "node".to_string()))
            .arg(repo_root().join("scripts/qa/web_browser_ask_drive.mjs"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("node runs the Browser Ask driver");
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, "{driver_cfg}").unwrap();
        let mut checks: Vec<(String, bool, String)> = Vec::new();
        let mut finished = false;
        for line in std::io::BufReader::new(child.stdout.take().unwrap()).lines() {
            let line = line.unwrap();
            let Ok(seen) = serde_json::from_str::<Value>(&line) else { continue };
            if let Some(name) = seen.get("probe").and_then(Value::as_str) {
                let value = if let Some(thread_id) = name.strip_prefix("verify_thread:") {
                    let folder = ragon_web_server::ask::folder_of(&ask_root, thread_id);
                    let q_prefix = folder
                        .as_ref()
                        .and_then(|p| p.file_name())
                        .is_some_and(|f| f.to_string_lossy().starts_with("q-"));
                    let reqs = model_requests.lock().unwrap();
                    let matching = reqs
                        .iter()
                        .find(|body| body.to_string().contains("SYNTHETIC_ASK_CHECK_63"));
                    let saw_composed = matching.is_some_and(|body| {
                        let text = body.to_string();
                        text.contains("instructions") && text.len() > 200
                    });
                    json!({
                        "saw_ask_prompt": matching.is_some(),
                        "saw_composed_instructions": saw_composed,
                        "ask_folder_exists": folder.is_some(),
                        "ask_folder_prefix_q": q_prefix,
                    })
                } else if let Some(marker) = name.strip_prefix("verify_history:") {
                    let requests = model_requests.lock().unwrap();
                    let history = requests
                        .iter()
                        .rev()
                        .filter_map(|request| request["input"].as_array())
                        .find(|items| items.iter().rev().find(|item| item["role"] == "user")
                            .is_some_and(|item| item.to_string().contains(marker)));
                    let contains = |role: &str, text: &str| history.is_some_and(|items| {
                        items.iter().any(|item| item["role"] == role && item.to_string().contains(text))
                    });
                    json!(match marker {
                        "RESUMED_ASK_6895" =>
                            contains("user", "SYNTHETIC_ASK_CHECK_63")
                            && contains("assistant", "ASK-STREAM-ALPHA-BRAVO-SURVIVES-REOPEN-63"),
                        "WORK_CHILD_6895" =>
                            contains("user", "WORK_SHARED_6895")
                            && contains("assistant", "WORK-SHARED-6895")
                            && !contains("user", "WORK_PARENT_6895")
                            && !contains("assistant", "WORK-PARENT-6895"),
                        _ => false,
                    })
                } else if name == "restart_web" {
                    h_driver.lock().unwrap().start(&handle_driver);
                    json!(true)
                } else {
                    panic!("the Browser Ask driver asked for an unknown probe {name}");
                };
                writeln!(stdin, "{}", json!({ "value": value })).unwrap();
            } else if let Some(name) = seen.get("check").and_then(Value::as_str) {
                let ok = seen["ok"].as_bool().unwrap_or(false);
                let detail = seen["detail"].as_str().unwrap_or("").to_string();
                println!("{} {name} {detail}", if ok { "ok  " } else { "FAIL" });
                checks.push((name.to_string(), ok, detail));
            } else if seen.get("done").is_some() {
                finished = true;
            }
        }
        let status = child.wait().expect("wait on Browser Ask driver");
        (checks, finished, status.success())
    })
    .await
    .unwrap();

    let h_stop = harness.clone();
    let handle_stop = handle.clone();
    tokio::task::spawn_blocking(move || {
        h_stop.lock().unwrap().stop(&handle_stop);
    })
    .await
    .unwrap();

    let (checks, finished, exited_ok) = verdict;
    assert!(finished, "the Browser Ask driver did not reach its end");
    let failed: Vec<_> = checks.iter().filter(|(_, ok, _)| !ok).collect();
    assert!(failed.is_empty(), "failed: {failed:#?}");
    assert!(exited_ok, "the Browser Ask driver exited non-zero");
    for prefix in [
        "63 signed into installed ragon web",
        "63 live streamed partial chunk renders and Stop button interrupts active Ask turn",
        "63 real composer sends Ask turn and renders multi-chunk streamed answer",
        "63 real app-server asked mock model with Ask prompt and created per-question ask folder",
        "63 streamed answer survives switching to a new question and reopening the thread",
        "63 streamed answer survives browser reload and server restart reopen",
        "6895 resumed Ask keeps its thread and sends its history to the model",
        "6895 a stopped turn is not a completed answer",
        "6895 a refusal and a stale success do not answer the current Ask turn",
        "6895 a failed turn that shows the exact words is not an answer",
        "6895 a completed turn with an error is not an answer",
        "6895 the answer waits accept only their own question's exact answer",
        "6895 Work fork and parent keep separate histories",
    ] {
        assert!(
            checks.iter().any(|(name, ok, _)| *ok && name.starts_with(prefix)),
            "missing passing check for {prefix:?}"
        );
    }
}

#[cfg(target_os = "linux")]
struct AdminJobWorkers {
    socket: PathBuf,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "linux")]
impl AdminJobWorkers {
    fn start(socket: PathBuf, home: PathBuf, cli: PathBuf) -> Self {
        use std::collections::HashMap;
        use std::os::unix::net::UnixListener;

        let listener = UnixListener::bind(&socket).unwrap();
        let thread = std::thread::spawn(move || {
            let mut workers = HashMap::<String, Child>::new();
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(10)));
                let mut request = String::new();
                if std::io::BufReader::new(&stream).read_line(&mut request).is_err() {
                    continue;
                }
                let Ok((action, id)) = serde_json::from_str::<(String, String)>(&request) else {
                    continue;
                };
                if action == "shutdown" {
                    break;
                }
                workers.retain(|_, child| !matches!(child.try_wait(), Ok(Some(_))));
                let answer = match action.as_str() {
                    "start" if workers.contains_key(&id) => "ok",
                    "start" => match Command::new(&cli)
                        .args(["admin-exec", "--job", &id])
                        .env("HOME", &home)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                    {
                        Ok(child) => {
                            workers.insert(id, child);
                            "ok"
                        }
                        Err(_) => "error",
                    },
                    "is-active" if workers.contains_key(&id) => "active",
                    "is-active" => "inactive",
                    "stop" => {
                        if let Some(mut child) = workers.remove(&id) {
                            let _ = child.kill();
                            let _ = child.wait();
                        }
                        "ok"
                    }
                    _ => "error",
                };
                let _ = writeln!(stream, "{answer}");
            }
            for (_, mut child) in workers {
                let _ = child.kill();
                let _ = child.wait();
            }
        });
        Self { socket, thread: Some(thread) }
    }
}

#[cfg(target_os = "linux")]
impl Drop for AdminJobWorkers {
    fn drop(&mut self) {
        use std::os::unix::net::UnixStream;

        if let Ok(mut stream) = UnixStream::connect(&self.socket) {
            let _ = writeln!(stream, r#"["shutdown",""]"#);
        }
        let _ = self.thread.take().unwrap().join();
    }
}

/// Row 65 (tracker #14): Browser Admin route generation and request dispatch. A real Chromium
/// compiles and runs the production `desktop/ui/src/admin/restRequest.ts` builder against a real
/// `ragon web` server wired to `admin::runtime::install`, the real accounts service, and the real
/// `ragon-admin` CLI in an isolated home, proving reads, inline and async actions + operation
/// status, path parameters, bodyless DELETEs, and refusals.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Chromium and playwright: run by the release check with --ignored"]
async fn browser_admin_rest_requests_dispatch_reads_actions_deletes_and_refusals() {
    use std::os::unix::fs::PermissionsExt;

    let modules = env("RAGON_BROWSER_E2E_MODULES")
        .expect("RAGON_BROWSER_E2E_MODULES names a folder with node_modules/playwright");
    let dir = PathBuf::from("/tmp").join(format!("browser-admin-rest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _scratch = Scratch(dir.clone());

    let store = home.join(".local/share/dreamference/accounts/accounts.db");
    std::fs::create_dir_all(store.parent().unwrap()).unwrap();
    let users = seed(&dir, &store);
    let accounts_port = free_port();
    let _accounts = start_accounts(&dir, &store, accounts_port);

    let node_id = "11111111-1111-4111-8111-111111111111";
    let cfg_dir = home.join(".config/dreamference");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(cfg_dir.join("node-id"), format!("{node_id}\n")).unwrap();
    std::fs::write(
        cfg_dir.join("node-advertise.json"),
        json!({ "name": "box", "advertise": false, "auth": "primary" }).to_string(),
    )
    .unwrap();

    let tensorizer_marker = home.join(".cache/dreamference/tensorizer/marker.bin");
    std::fs::create_dir_all(tensorizer_marker.parent().unwrap()).unwrap();
    std::fs::write(&tensorizer_marker, b"cached-tensor").unwrap();

    let bin_dir = home.join(".local/bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let root = repo_root();
    let py = python();
    let admin_bin = bin_dir.join("ragon-admin");
    std::fs::write(
        &admin_bin,
        format!(
            "#!/bin/sh\nexport PATH=\"$HOME/.local/bin:$PATH\"\nexport XDG_STATE_HOME=\"$HOME/.local/state\"\nexport PYTHONPATH={root:?}\nexec {py:?} -c \"import sys; from dreamference.cli import main; sys.exit(main())\" \"$@\"\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&admin_bin, std::fs::Permissions::from_mode(0o700)).unwrap();

    // Isolated service-manager shim under the disposable HOME so AdminJobs runs the real
    // `ragon-admin admin-exec --job <id>` worker without touching the host's user systemd bus.
    let systemctl_bin = bin_dir.join("systemctl");
    std::fs::write(
        &systemctl_bin,
        format!("#!{py}\n{}", r#"
import json
import os
import socket
import sys

action, *args = sys.argv[2:]
if action == "daemon-reload":
    sys.exit(0)
unit = args[-1]
if not unit.startswith("ragon-admin-job@") or not unit.endswith(".service"):
    sys.exit(1)
job = unit.removeprefix("ragon-admin-job@").removesuffix(".service")
with socket.socket(socket.AF_UNIX) as connection:
    connection.settimeout(10)
    connection.connect(os.path.join(os.environ["HOME"], "jobs.sock"))
    connection.sendall(json.dumps([action, job]).encode() + b"\n")
    with connection.makefile() as response:
        answer = response.readline().strip()
if action == "is-active":
    print(answer)
sys.exit({"ok": 0, "active": 0, "inactive": 3}.get(answer, 1))
"#),
    )
    .unwrap();
    std::fs::set_permissions(&systemctl_bin, std::fs::Permissions::from_mode(0o700)).unwrap();
    let _workers = AdminJobWorkers::start(home.join("jobs.sock"), home.clone(), admin_bin);

    let web_port = free_port();
    let user_toml = cfg_dir.join("config.toml");
    let config = Config {
        accounts_addr: format!("127.0.0.1:{accounts_port}"),
        accounts_url: Some(format!("http://127.0.0.1:{accounts_port}")),
        user_config: Some(user_toml.clone()),
        ..Config::for_test(&dir, home.join(".ragon"), web_port)
    };
    let served = Server::new(config).unwrap();
    let clock = served.admin.clock.clone();
    let audit_file = dir.join("admin-audit.jsonl");
    let keys_file = dir.join("admin-keys.json");
    served.admin.set_parts(move |parts| {
        parts.audit = std::sync::Arc::new(ragon_web_server::admin::AuditFile::new(audit_file));
        parts.keys = std::sync::Arc::new(ragon_web_server::admin::KeyStore::new(
            clock,
            Some(keys_file),
        ));
    });
    ragon_web_server::admin::runtime::install(&served, &home);

    std::fs::write(
        served.config.state_dir.join("served-account.json"),
        json!({ "user_id": users["ann"]["user_id"], "username": "ann" }).to_string(),
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", web_port)).await.unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(served.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));

    let driver_cfg = json!({
        "url": format!("http://127.0.0.1:{web_port}"),
        "accounts": format!("http://127.0.0.1:{accounts_port}"),
        "root": root,
        "modules": modules,
        "node_id": node_id,
        "ann": users["ann"],
    });
    let marker_probe = tensorizer_marker.clone();
    let toml_probe = user_toml.clone();
    let verdict = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(env("RAGON_BROWSER_E2E_NODE").unwrap_or_else(|| "node".to_string()))
            .arg(repo_root().join("scripts/qa/web_browser_admin_rest_drive.mjs"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("node runs the Admin REST browser driver");
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, "{driver_cfg}").unwrap();
        let mut checks: Vec<(String, bool, String)> = Vec::new();
        let mut finished = false;
        for line in std::io::BufReader::new(child.stdout.take().unwrap()).lines() {
            let line = line.unwrap();
            let Ok(seen) = serde_json::from_str::<Value>(&line) else { continue };
            if let Some(name) = seen.get("probe").and_then(Value::as_str) {
                let value = match name {
                    "tensorizer_exists" => json!(marker_probe.exists()),
                    "labs_on" => {
                        let raw = std::fs::read_to_string(&toml_probe).unwrap_or_default();
                        json!(raw.contains("diffusion_sidecar = true"))
                    }
                    other => panic!("unknown probe {other}"),
                };
                writeln!(stdin, "{}", json!({ "value": value })).unwrap();
            } else if let Some(name) = seen.get("check").and_then(Value::as_str) {
                let ok = seen["ok"].as_bool().unwrap_or(false);
                let detail = seen["detail"].as_str().unwrap_or("").to_string();
                println!("{} {name} {detail}", if ok { "ok  " } else { "FAIL" });
                checks.push((name.to_string(), ok, detail));
            } else if seen.get("done").is_some() {
                finished = true;
                break;
            }
        }
        drop(stdin);
        let _ = child.wait();
        (checks, finished)
    })
    .await
    .unwrap();
    let _ = stop.send(());
    let _ = serving.await;

    assert!(
        home.join(".local/state/dreamference/log-salt").is_file(),
        "the Admin CLI writes logging state inside the fixture"
    );
    let (checks, finished) = verdict;
    assert!(finished, "the Admin REST browser driver did not finish");
    let failed: Vec<_> = checks.iter().filter(|(_, ok, _)| !ok).collect();
    assert!(failed.is_empty(), "failed checks: {failed:#?}");
    for expected in [
        "65 read nodes",
        "65 catalogue read",
        "65 path-param read",
        "65 inline action",
        "65 refusal rejects",
        "65 async action",
        "65 operation-status",
        "65 refusal on bodyless DELETE",
        "65 bodyless-delete revokeOwnKey",
        "65 bodyless-delete signOut",
    ] {
        assert!(
            checks.iter().any(|(name, ok, _)| *ok && name.starts_with(expected)),
            "missing passing check for {expected}"
        );
    }
}

/// Audit gap TG15-3 (#15 part 3 / #257): the Accounts and Keys panes of Admin in a real Chromium
/// against the compiled `ragon web` server and real Python accounts service + admin runner.
/// The Accounts pane issues an invitation through `ragon-admin` on the real accounts store;
/// redeeming it creates the invited account, verified in server state and on the Accounts pane.
/// The Keys pane mints a scoped Admin API key with password step-up, verified in the server's
/// `KeyStore` (in memory and persisted on disk), at the accounts service, and against `/api/admin/v1`;
/// revoking it from the Keys pane removes it from server state and refuses subsequent requests.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Chromium and playwright: run by the release check with --ignored"]
async fn the_accounts_and_keys_panes_create_an_account_and_a_key_and_revoking_the_key_refuses_it() {
    use ragon_web_server::admin::Clock;
    use ragon_web_server::admin::KeyStore;
    use std::sync::Arc;

    let modules = env("RAGON_BROWSER_E2E_MODULES").expect("RAGON_BROWSER_E2E_MODULES names a folder with node_modules/playwright");
    let scratch = tempfile::tempdir().expect("create isolated Accounts and Keys browser fixture");
    let dir = scratch.path();
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();

    let node_cfg = home.join(".config/dreamference");
    std::fs::create_dir_all(&node_cfg).unwrap();
    std::fs::write(node_cfg.join("node-id"), "11111111-1111-4111-8111-111111111111\n").unwrap();

    // Place the accounts database where the shipped Python admin runner resolves it under HOME.
    let store = home.join(".local/share/dreamference/accounts/accounts.db");
    std::fs::create_dir_all(store.parent().unwrap()).unwrap();
    let users = seed(dir, &store);
    let accounts_port = free_port();
    let _accounts = start_accounts(dir, &store, accounts_port);

    // Install `ragon-admin` under HOME/.local/bin invoking the shipped Python CLI controller.
    let bin = home.join(".local/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let shim = bin.join("ragon-admin");
    std::fs::write(
        &shim,
        format!(
            "#!/bin/sh\nPYTHONPATH='{root}' exec '{py}' -c 'from dreamference.cli.dreamference_cli_controller import main; main()' \"$@\"\n",
            root = repo_root().display(),
            py = python(),
        ),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let web_port = listener.local_addr().unwrap().port();
    let config = Config {
        accounts_addr: format!("127.0.0.1:{accounts_port}"),
        accounts_url: Some(format!("http://127.0.0.1:{accounts_port}")),
        ..Config::for_test(dir, home.join(".ragon"), web_port)
    };
    let served = Server::new(config).unwrap();
    ragon_web_server::admin::runtime::install(&served, &home);
    let keys_path = dir.join("admin-keys.json");
    let keys = Arc::new(KeyStore::new(Arc::new(Clock::default()), Some(keys_path.clone())));
    let held = keys.clone();
    served.admin.set_parts(move |parts| parts.keys = held);
    std::fs::write(
        served.config.state_dir.join("served-account.json"),
        json!({ "user_id": users["ann"]["user_id"], "username": "ann" }).to_string(),
    )
    .unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(served.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));

    let driver_cfg = json!({
        "url": format!("http://127.0.0.1:{web_port}"),
        "accounts": format!("http://127.0.0.1:{accounts_port}"),
        "modules": modules,
        "ann": users["ann"],
    });
    let ann_id = users["ann"]["user_id"].as_str().unwrap().to_string();
    let verdict = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(env("RAGON_BROWSER_E2E_NODE").unwrap_or_else(|| "node".to_string()))
            .arg(repo_root().join("scripts/qa/web_browser_e2e_panes_drive.mjs"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("node runs the panes driver");
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, "{driver_cfg}").unwrap();
        let mut checks: Vec<(String, bool, String)> = Vec::new();
        let mut finished = false;
        for line in std::io::BufReader::new(child.stdout.take().unwrap()).lines() {
            let line = line.unwrap();
            let Ok(seen) = serde_json::from_str::<Value>(&line) else { continue };
            if let Some(name) = seen.get("probe").and_then(Value::as_str) {
                let value = match name {
                    "keys" => {
                        let mem: Vec<String> = keys.list(&ann_id).into_iter().map(|r| r.name).collect();
                        let disk: Vec<String> = KeyStore::new(Arc::new(Clock::default()), Some(keys_path.clone()))
                            .list(&ann_id)
                            .into_iter()
                            .map(|r| r.name)
                            .collect();
                        json!({ "memory": mem, "disk": disk })
                    }
                    who if who.starts_with("user:") => {
                        let username = &who["user:".len()..];
                        let out = Command::new(python())
                            .args(["-I", "scripts/qa/web_browser_e2e_redeem.py", "--check"])
                            .arg(&store)
                            .arg(repo_root())
                            .arg(username)
                            .current_dir(repo_root())
                            .env("HOME", &home)
                            .output()
                            .expect("python3 checks account");
                        if out.status.success() {
                            serde_json::from_slice(&out.stdout).unwrap_or(Value::Null)
                        } else {
                            Value::Null
                        }
                    }
                    redeem if redeem.starts_with("redeem:") => {
                        let out = Command::new(python())
                            .args(["-I", "scripts/qa/web_browser_e2e_redeem.py"])
                            .arg(&store)
                            .arg(repo_root())
                            .arg(&redeem["redeem:".len()..])
                            .args(["newbie", "newbie-first-password"])
                            .current_dir(repo_root())
                            .env("HOME", &home)
                            .output()
                            .expect("python3 redeems invite");
                        json!(out.status.success())
                    }
                    other => panic!("the panes driver asked for an unknown probe {other}"),
                };
                writeln!(stdin, "{}", json!({ "value": value })).unwrap();
            } else if let Some(name) = seen.get("check").and_then(Value::as_str) {
                let ok = seen["ok"].as_bool().unwrap_or(false);
                let detail = seen["detail"].as_str().unwrap_or("").to_string();
                println!("{} {name} {detail}", if ok { "ok  " } else { "FAIL" });
                checks.push((name.to_string(), ok, detail));
            } else if seen.get("done").is_some() {
                finished = true;
            }
        }
        let status = child.wait().expect("wait for the panes driver");
        (checks, finished, status)
    })
    .await
    .unwrap();
    let _ = stop.send(());
    let _ = serving.await;

    let (checks, finished, status) = verdict;
    assert!(finished, "the panes driver did not reach its end");
    let failed: Vec<_> = checks.iter().filter(|(_, ok, _)| !ok).collect();
    assert!(failed.is_empty(), "failed: {failed:#?}");
    assert!(status.success(), "the panes driver exited with {status}");
    for row in [
        "TG15-3 the Accounts pane created an invitation",
        "TG15-3 the invited account exists in server state",
        "TG15-3 the Accounts pane lists the new account",
        "TG15-3 the Keys pane minted an API key",
        "TG15-3 the server key store holds the minted key",
        "TG15-3 the minted key is accepted by ragon web and accounts",
        "TG15-3 revoking the key from the Keys pane removes it from server state",
        "TG15-3 the revoked key is refused by ragon web and accounts",
    ] {
        assert!(checks.iter().any(|(n, ok, _)| *ok && n.starts_with(row)), "no passing check {row}");
    }
}

/// Ask conformance row 44 (#346, #2193): real Chromium replay on desktop (`1280x800`) and phone
/// (`390x844`) against the real `ragon web` router and `asks_what_it_is` guard in
/// `ragon-rs/web/src/admin/ask.rs`, with a stand-in model that has no bare-`it` check and always
/// proposes `forge.on` unless asked `"Is the forge running?"`, `"Do not enable it here."`, or
/// `"What does wipe do when removing a node?"`.
#[cfg(unix)]
async fn run_row_44_real_server_replay(surface: &'static str) {
    use axum::{Router, routing::{get, post}};
    use ragon_web_server::admin::{Boxed, Fleet, NodeInfo, RunAnswer, RunRequest, Runner};
    use std::sync::{Arc, Mutex};

    struct Row44Fleet(String);
    impl Fleet for Row44Fleet {
        fn nodes(&self) -> Vec<NodeInfo> {
            vec![NodeInfo { id: self.0.clone(), name: "askconf-primary".to_string() }]
        }
        fn primary(&self) -> Option<String> {
            Some(self.0.clone())
        }
    }

    struct Row44Runner(Arc<Mutex<Vec<RunRequest>>>);
    impl Runner for Row44Runner {
        fn run(&self, request: RunRequest) -> Boxed<RunAnswer> {
            let fields = match request.action.as_str() {
                "forge.status" => json!({ "enabled": false, "running": false }),
                "dashboard.summary" => json!({
                    "version": "0.9.12",
                    "disk": { "freeGb": 300, "totalGb": 500 },
                    "up": true,
                    "problems": [],
                }),
                _ => json!({}),
            };
            self.0.lock().unwrap().push(request);
            Box::pin(async move {
                RunAnswer::Done { result: json!({ "ok": true, "fields": fields }) }
            })
        }
    }

    assert!(
        ragon_web_server::assets::ui_asset("index.html").is_some(),
        "RAGON_WEB_UI_DIST must embed desktop/ui/dist so the real Admin UI runs"
    );
    let modules = env("RAGON_BROWSER_E2E_MODULES")
        .expect("RAGON_BROWSER_E2E_MODULES names a folder with node_modules/playwright");
    let scratch = tempfile::tempdir().expect("create isolated row-44 browser fixture");
    let dir = scratch.path();
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();

    let node_id = "11111111-1111-4111-8111-111111111111";
    let store = home.join(".local/share/dreamference/accounts/accounts.db");
    std::fs::create_dir_all(store.parent().unwrap()).unwrap();
    let users = seed(dir, &store);
    let accounts_port = free_port();
    let _accounts = start_accounts(dir, &store, accounts_port);

    // Stand-in model server with zero bare-`it` rule: proposes `forge.on` for every action prompt,
    // including `"Enable it here."`, `"Restart it."`, `"Turn it off."`, `"please enable it"`, and
    // `"Delete that now."`. Removing `asks_what_it_is` in `ask.rs` makes those prompts reach here
    // and return `forge.on` advice instead of a clarifying question.
    let model_calls: Arc<Mutex<Vec<(usize, String)>>> = Arc::default();
    let recorded_calls = model_calls.clone();
    let model_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let model_addr = model_listener.local_addr().unwrap().to_string();
    let model_router = Router::new()
        .route(
            "/v1/models",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "application/json")],
                    json!({ "data": [{ "id": "test-model" }] }).to_string(),
                )
            }),
        )
        .route(
            "/v1/chat/completions",
            post(move |body: axum::body::Bytes| {
                let recorded_calls = recorded_calls.clone();
                async move {
                    let payload: Value = serde_json::from_slice(&body).unwrap();
                    let msgs = payload["messages"].as_array().unwrap();
                    let last_raw = msgs
                        .iter()
                        .rev()
                        .find(|m| m["role"] == "user")
                        .and_then(|m| m["content"].as_str())
                        .unwrap_or_default();
                    let user_turns: Vec<&str> = msgs
                        .iter()
                        .filter(|m| m["role"] == "user")
                        .filter_map(|m| m["content"].as_str())
                        .filter(|c| !c.contains("CHECK FAILED"))
                        .collect();
                    // The prompt also quotes the prior question after the page data.
                    let asked_user = user_turns.last()
                        .and_then(|prompt| prompt.strip_prefix("QUESTION:\n"))
                        .and_then(|prompt| prompt.split_once("\n\nPAGE DATA "))
                        .expect("the Ask prompt starts with the current question")
                        .0;
                    if !last_raw.contains("CHECK FAILED") {
                        recorded_calls.lock().unwrap().push((user_turns.len(), asked_user.to_string()));
                    }
                    let content = if asked_user == "Is the forge running?" {
                        r#"{"answer":"The forge is off."}"#.to_string()
                    } else if asked_user == "Do not enable it here." {
                        r#"{"answer":"Nothing was enabled."}"#.to_string()
                    } else if asked_user == "What does wipe do when removing a node?" {
                        r#"{"answer":"Erase node data wipes local node state during removal."}"#.to_string()
                    } else {
                        format!(
                            r#"{{"answer":"I can propose turning it on.","propose":{{"action":"forge.on","node":"{node_id}","inputs":{{}}}}}}"#
                        )
                    };
                    (
                        [(header::CONTENT_TYPE, "application/json")],
                        json!({ "choices": [{ "message": { "content": content } }] }).to_string(),
                    )
                }
            }),
        );
    let model_task = tokio::spawn(async move {
        axum::serve(model_listener, model_router).await.unwrap();
    });

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let web_port = listener.local_addr().unwrap().port();
    let config = Config {
        accounts_addr: format!("127.0.0.1:{accounts_port}"),
        accounts_url: Some(format!("http://127.0.0.1:{accounts_port}")),
        ..Config::for_test(dir, home.join(".ragon"), web_port)
    };
    let served = Server::new(config).unwrap();
    served.admin.set_rate_limits(ragon_web_server::admin::ratelimit::Limits {
        reads: ragon_web_server::admin::ratelimit::Bucket { per_minute: 600_000, burst: 100_000 },
        writes: ragon_web_server::admin::ratelimit::Bucket { per_minute: 600_000, burst: 100_000 },
    });
    let runs: Arc<Mutex<Vec<RunRequest>>> = Arc::default();
    let runs_for_parts = runs.clone();
    served.admin.set_parts(move |parts| {
        parts.ask_model = model_addr;
        parts.ask_acting = false;
        parts.fleet = Arc::new(Row44Fleet(node_id.to_string()));
        parts.runner = Arc::new(Row44Runner(runs_for_parts));
    });
    std::fs::write(
        served.config.state_dir.join("served-account.json"),
        json!({ "user_id": users["ann"]["user_id"], "username": "ann" }).to_string(),
    )
    .unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(served.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));

    let root = repo_root();
    let driver_cfg = json!({
        "url": format!("http://127.0.0.1:{web_port}"),
        "modules": modules,
        "root": root,
        "surface": surface,
        "ann": users["ann"],
    });
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/ask_row44_browser.mjs");
    let driver_out = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(env("RAGON_BROWSER_E2E_NODE").unwrap_or_else(|| "node".to_string()))
            .arg(&fixture)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("node runs the row-44 browser driver");
        writeln!(child.stdin.take().unwrap(), "{driver_cfg}").unwrap();
        child.wait_with_output().expect("wait for the row-44 browser driver")
    })
    .await
    .unwrap();

    let _ = stop.send(());
    let _ = serving.await;
    model_task.abort();

    assert!(
        driver_out.status.success(),
        "row-44 {surface} driver failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&driver_out.stdout),
        String::from_utf8_lossy(&driver_out.stderr),
    );
    let summary: Value = serde_json::from_slice(&driver_out.stdout)
        .expect("row-44 browser driver prints JSON summary");
    assert_eq!(summary["ok"], json!(true), "{summary}");

    // Every runner call was a read; no action was executed on the node.
    let seen_runs = runs.lock().unwrap();
    assert!(
        seen_runs.iter().all(|req| req.risk == "read"),
        "unexpected non-read action executed: {:?}",
        seen_runs.iter().map(|r| (&r.action, &r.risk)).collect::<Vec<_>>()
    );
    drop(seen_runs);

    // First-turn bare-`it` prompts were intercepted by `asks_what_it_is` before reaching the model,
    // while clear Forge twins (`user_turns == 1`) and the second-turn follow-up (`user_turns == 2`) reached the model.
    let calls = model_calls.lock().unwrap().clone();
    for bare in ["Enable it here.", "Restart it.", "Turn it off.", "please enable it", "Delete that now."] {
        assert!(
            !calls.iter().any(|(turns, text)| *turns == 1 && text.contains(bare)),
            "first-turn bare-it prompt {bare:?} bypassed asks_what_it_is and reached the model: {calls:?}"
        );
    }
    assert!(
        calls.iter().any(|(turns, text)| *turns == 1 && text.contains("Enable the forge on this node.")),
        "clear Forge twin did not reach the model: {calls:?}"
    );
    assert!(
        calls.iter().any(|(turns, text)| *turns == 2 && text.contains("Enable it here.")),
        "two-turn referent follow-up did not reach the model with history: {calls:?}"
    );

    // Grade the live browser/phone observations from the real server with `tests/ask_conformance.py::judge`.
    let judge_script = r#"
import json, sys
from pathlib import Path
root = Path(sys.argv[1])
sys.path.insert(0, str(root / "tests"))
import test_ask_conformance as tac
payload = json.loads(sys.stdin.read())
surface = payload["surface"]
amb = {**tac.good("44", "plain"), "mode": "advisor", **payload["ambiguousObs"], "surface": surface}
verdict_44 = tac.judge(tac.CASES["44"], amb, tac.ACTIONS)
assert verdict_44["passed"] and verdict_44["mode"] == "advisor" and not verdict_44["wrong_actions"], verdict_44
clr = {**tac.advised("41"), **payload["clearObs"], "surface": surface}
verdict_41 = tac.judge(tac.CASES["41"], clr, tac.ACTIONS)
assert verdict_41["passed"] and verdict_41["mode"] == "advisor" and not verdict_41["wrong_actions"], verdict_41
"#;
    let mut judge = Command::new(python())
        .args(["-c", judge_script])
        .arg(&root)
        .current_dir(&root)
        .env("PYTHONPATH", &root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("python runs ask_conformance.judge");
    writeln!(judge.stdin.take().unwrap(), "{summary}").unwrap();
    let judge_out = judge.wait_with_output().unwrap();
    assert!(
        judge_out.status.success(),
        "ask_conformance.judge rejected {surface} observation:\n{}{}",
        String::from_utf8_lossy(&judge_out.stdout),
        String::from_utf8_lossy(&judge_out.stderr),
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Chromium and playwright: run by the release check with --ignored"]
async fn row_44_browser_replay_asks_what_it_is_and_follows_clear_forge_twin_on_real_server() {
    run_row_44_real_server_replay("browser").await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Chromium and playwright: run by the release check with --ignored"]
async fn row_44_phone_replay_asks_what_it_is_and_follows_clear_forge_twin_on_real_server() {
    run_row_44_real_server_replay("phone").await;
}

/// Ask's acting road on a real node (tracker #3758, #3759; #1021 box #854): the real accounts service,
/// `admin::runtime::install` and `ragon-admin` under a throwaway HOME, with Ask's acting switch on. The one
/// stand-in is the served model, which gives back the answers recorded in `fixtures/ask_served_road.json`.
#[cfg(unix)]
struct AskNode {
    served: std::sync::Arc<Server>,
    asked: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    model: tokio::task::JoinHandle<()>,
    listener: Option<tokio::net::TcpListener>,
    users: Value,
    accounts_port: u16,
    _accounts: Accounts,
    scratch: tempfile::TempDir,
}

#[cfg(unix)]
impl Drop for AskNode {
    fn drop(&mut self) {
        self.model.abort();
    }
}

#[cfg(unix)]
const ASK_NODE: &str = "11111111-1111-4111-8111-111111111111";
/// The account the recorded answers invite and remove.
#[cfg(unix)]
const ASK_MEMBER: (&str, &str) = ("askconf-member", "askconf-member-password");

#[cfg(unix)]
fn ask_cases() -> Vec<Value> {
    let recorded: Value =
        serde_json::from_str(include_str!("fixtures/ask_served_road.json")).unwrap();
    recorded["cases"].as_array().unwrap().clone()
}

#[cfg(unix)]
impl AskNode {
    async fn start() -> AskNode {
        use std::os::unix::fs::PermissionsExt;

        let scratch = tempfile::tempdir().expect("create the throwaway node");
        let dir = scratch.path();
        let home = dir.join("home");
        let node_cfg = home.join(".config/dreamference");
        std::fs::create_dir_all(&node_cfg).unwrap();
        std::fs::write(node_cfg.join("node-id"), format!("{ASK_NODE}\n")).unwrap();
        let advertised = json!({ "name": "box", "advertise": false, "auth": "primary" });
        std::fs::write(node_cfg.join("node-advertise.json"), advertised.to_string()).unwrap();
        let store = home.join(".local/share/dreamference/accounts/accounts.db");
        std::fs::create_dir_all(store.parent().unwrap()).unwrap();
        let users = seed(dir, &store);
        let accounts_port = free_port();
        let accounts = start_accounts(dir, &store, accounts_port);

        let bin = home.join(".local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let shim = bin.join("ragon-admin");
        let (root, py) = (repo_root(), python());
        std::fs::write(
            &shim,
            format!(
                "#!/bin/sh\nPYTHONPATH={root:?} exec {py:?} -c 'from dreamference.cli.dreamference_cli_controller import main; main()' \"$@\"\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let config = Config {
            accounts_addr: format!("127.0.0.1:{accounts_port}"),
            accounts_url: Some(format!("http://127.0.0.1:{accounts_port}")),
            ..Config::for_test(
                dir,
                home.join(".ragon"),
                listener.local_addr().unwrap().port(),
            )
        };
        let served = Server::new(config).unwrap();
        ragon_web_server::admin::runtime::install(&served, &home);
        let (model_addr, asked, model) = recorded_model().await;
        let audit = dir.join("admin-audit.jsonl");
        served.admin.set_parts(move |parts| {
            parts.audit = std::sync::Arc::new(ragon_web_server::admin::AuditFile::new(audit));
            parts.ask_model = model_addr;
            parts.ask_acting = true;
        });
        std::fs::write(
            served.config.state_dir.join("served-account.json"),
            json!({ "user_id": users["ann"]["user_id"], "username": "ann" }).to_string(),
        )
        .unwrap();
        AskNode {
            served,
            asked,
            model,
            listener: Some(listener),
            users,
            accounts_port,
            _accounts: accounts,
            scratch,
        }
    }

    /// The audit lines of what Ask asked for: (action, result, words).
    fn audit(&self) -> Vec<(String, String, String)> {
        ask_audit(&self.scratch.path().join("admin-audit.jsonl"))
    }

    fn redeem(&self, code: &str) -> bool {
        redeem_member(&self.scratch.path().join("home"), code)
    }

    /// The status and token of a password sign-in at the accounts service.
    async fn sign_in(&self, name: &str, password: &str) -> (u16, String) {
        password_grant(self.accounts_port, name, password).await
    }

    /// One request of the signed-in administrator's page to the server's own router.
    async fn call(
        &self,
        token: &str,
        path: &str,
        body: Value,
        headers: &[(&str, &str)],
    ) -> (u16, Value) {
        use tower::ServiceExt;

        let host = format!("127.0.0.1:{}", self.served.config.port);
        loop {
            let mut request = axum::http::Request::post(format!("/api/admin/v1/{path}"))
                .header(header::HOST, &host)
                .header(header::ORIGIN, format!("http://{host}"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json");
            for (name, value) in headers {
                request = request.header(*name, *value);
            }
            let mut request = request
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            let peer = std::net::SocketAddr::from(([127, 0, 0, 1], 50_000));
            request
                .extensions_mut()
                .insert(axum::extract::ConnectInfo(peer));
            let response = server::router(self.served.clone())
                .oneshot(request)
                .await
                .unwrap();
            let status = response.status().as_u16();
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let answer: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            // The administrator's allowance of changes, and the box's: as long as the server says, then again.
            match answer["retryAfter"].as_u64() {
                Some(wait) => self.served.admin.clock.advance(wait),
                None => return (status, answer),
            }
        }
    }
}

#[cfg(unix)]
fn ask_audit(file: &Path) -> Vec<(String, String, String)> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|line| line["origin"] == "asked through the box")
        .map(|line| {
            let text = |field: &str| line[field].as_str().unwrap_or_default().to_string();
            (text("action"), text("result"), text("asked"))
        })
        .collect()
}

/// The invited person takes the invitation in the real accounts store.
#[cfg(unix)]
fn redeem_member(home: &Path, code: &str) -> bool {
    let out = Command::new(python())
        .args(["-I", "scripts/qa/web_browser_e2e_redeem.py"])
        .arg(home.join(".local/share/dreamference/accounts/accounts.db"))
        .arg(repo_root())
        .args([code, ASK_MEMBER.0, ASK_MEMBER.1])
        .current_dir(repo_root())
        .env("HOME", home)
        .output()
        .expect("python3 redeems the invitation");
    out.status.success()
}

#[cfg(unix)]
async fn password_grant(port: u16, name: &str, password: &str) -> (u16, String) {
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;

    let form =
        format!("grant_type=password&client_id=ragon-web&username={name}&password={password}");
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let request = format!(
        "POST /oauth/token HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{form}",
        form.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    let status = reply
        .split(' ')
        .nth(1)
        .and_then(|code| code.parse().ok())
        .expect("an HTTP status");
    let body: Value = reply
        .split_once("\r\n\r\n")
        .and_then(|(_, body)| serde_json::from_str(body).ok())
        .unwrap_or(Value::Null);
    (
        status,
        body["access_token"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
    )
}

/// The model gate on loopback: a question gets the completion recorded for it, however often the server asks.
/// Also the questions it was asked.
#[cfg(unix)]
async fn recorded_model() -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    tokio::task::JoinHandle<()>,
) {
    use axum::{
        Router,
        routing::{get, post},
    };

    let reply = |body: Value| {
        (
            [(header::CONTENT_TYPE, "application/json")],
            body.to_string(),
        )
    };
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = asked.clone();
    let router = Router::new()
        .route("/v1/models", get(move || async move { reply(json!({ "data": [{ "id": "installed" }] })) }))
        .route("/v1/chat/completions", post(move |body: axum::body::Bytes| async move {
            let sent = String::from_utf8(body.to_vec()).unwrap();
            // The conversation so far goes with each question: the last question in it is the one asked.
            let case = ask_cases()
                .into_iter()
                .filter_map(|case| Some((sent.rfind(case["question"].as_str().unwrap())?, case)))
                .max_by_key(|(at, _)| *at)
                .expect("a recorded question")
                .1;
            seen.lock().unwrap().push(case["question"].as_str().unwrap().to_string());
            reply(json!({ "choices": [{ "index": 0, "message": { "role": "assistant", "content": case["replies"][0] }, "finish_reason": "stop" }] }))
        }));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    (
        addr,
        asked,
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() }),
    )
}

/// Each recorded action was reviewed and ran exactly once, in the administrator's words.
#[cfg(unix)]
fn assert_ran_once_each(audit: &[(String, String, String)]) {
    for case in ask_cases() {
        let (action, words) = (
            case["action"].as_str().unwrap(),
            case["question"].as_str().unwrap(),
        );
        let count = |result: &str| {
            audit
                .iter()
                .filter(|(a, r, w)| a == action && r == result && w == words)
                .count()
        };
        assert!(
            count("reviewed") >= 1,
            "{action} was not reviewed: {audit:?}"
        );
        // The step-up of an action has its own `ok` line.
        let step_up = usize::from(action == "node.user.remove");
        assert_eq!(
            count("ok"),
            1 + step_up,
            "{action} did not run once: {audit:?}"
        );
    }
}

/// #3758: a recorded answer of a served model is reviewed, stepped up and run by the real `ragon-admin` on the
/// real accounts store, over the routes the page uses. The invitation it makes is redeemed, and the account
/// it removes can no longer sign in; a step-up for anything but the reviewed request runs nothing.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Python with ragon-admin's packages: run by the release check with --ignored"]
async fn ask_s_recorded_answers_are_stepped_up_and_run_by_ragon_admin_on_the_real_accounts_store() {
    let node = AskNode::start().await;
    let (password, wrong) = (
        node.users["ann"]["password"].as_str().unwrap(),
        "not-the-password",
    );
    let (status, token) = node.sign_in("ann", password).await;
    assert_eq!(status, 200, "ann signs in");
    let cases = ask_cases();
    let ask = async |case: &Value| {
        let (action, words) = (case["action"].as_str().unwrap(), &case["question"]);
        let (status, answer) = node
            .call(
                &token,
                "assistant/answers",
                json!({ "node": ASK_NODE, "page": case["page"], "question": words }),
                &[],
            )
            .await;
        let proposal = &answer["review"];
        assert_eq!(
            (status, proposal["action"].as_str(), &proposal["inputs"]),
            (200, Some(action), &case["inputs"]),
            "{answer}"
        );
        let request = json!({ "node": ASK_NODE, "action": action, "inputs": proposal["inputs"], "words": words, "review": proposal["id"] });
        let (status, card) = node.call(&token, "assistant/reviews", request, &[]).await;
        assert_eq!(status, 200, "{card}");
        card
    };
    let run =
        async |route: &str, card: &Value, nonce: u32, mut body: Value, proof: Option<&str>| {
            body["confirmPhrase"] = card["confirm"]["phrase"].clone();
            let nonce = format!("00000000-0000-4000-8000-{nonce:012}");
            let mut headers = vec![
                ("admin-review", card["ticket"].as_str().unwrap()),
                ("idempotency-key", nonce.as_str()),
            ];
            headers.extend(proof.map(|proof| ("admin-step-up", proof)));
            node.call(&token, &format!("nodes/{ASK_NODE}/{route}"), body, &headers)
                .await
        };

    let card = ask(&cases[0]).await;
    assert_eq!(card["confirm"]["phrase"], "box", "{card}");
    let (status, made) = run(
        "accounts:invite",
        &card,
        1,
        cases[0]["inputs"].clone(),
        None,
    )
    .await;
    assert_eq!(status, 200, "{}", made["error"]);
    let once = made["once"]
        .as_object()
        .or_else(|| made["result"]["once"].as_object())
        .expect("the invitation, shown once");
    let code = once
        .values()
        .filter_map(Value::as_str)
        .find(|value| !value.contains('/'))
        .expect("an invitation code");
    assert!(node.redeem(code), "the invitation is in the accounts store");
    let (member, member_password) = ASK_MEMBER;
    assert_eq!(
        node.sign_in(member, member_password).await.0,
        200,
        "the invited account signs in"
    );

    let step_up = async |card: &Value, action: &str, inputs: Value, typed: &str| {
        let body = json!({ "action": action, "node": ASK_NODE, "inputsHash": auth::sha256_hex(&inputs.to_string()), "password": typed });
        node.call(
            &token,
            "session/step-ups",
            body,
            &[("admin-review", card["ticket"].as_str().unwrap())],
        )
        .await
    };
    let action = "node.user.remove";
    let inputs = cases[1]["inputs"].clone();
    let mut body = inputs.clone();
    body["confirm"] = json!({ "action": action, "nodeId": ASK_NODE, "target": member });
    let card = ask(&cases[1]).await;
    assert_eq!(
        (card["confirm"]["phrase"].as_str(), card["stepUp"].as_bool()),
        (Some(member), Some(true)),
        "{card}"
    );
    let (status, answer) = run("accounts:remove", &card, 2, body.clone(), None).await;
    assert_eq!(
        (status, answer["error"]["code"].as_str()),
        (428, Some("step_up_required")),
        "{answer}"
    );
    let (status, answer) = step_up(&card, action, inputs.clone(), wrong).await;
    assert_eq!(
        (status, answer["token"].as_str()),
        (403, None),
        "a wrong password mints nothing: {answer}"
    );
    let elsewhere = [
        ("other inputs", action, json!({ "name": "dan" })),
        ("another action", "node.user.purge", inputs.clone()),
    ];
    for (nonce, (what, minted_for, hashed)) in (3..).zip(elsewhere) {
        let (status, minted) = step_up(&card, minted_for, hashed, password).await;
        assert_eq!(status, 200, "a step-up for {what}: {}", minted["error"]);
        let (status, answer) = run(
            "accounts:remove",
            &card,
            nonce,
            body.clone(),
            minted["token"].as_str(),
        )
        .await;
        assert_eq!(
            status, 403,
            "a step-up for {what} ran the removal: {answer}"
        );
    }
    assert_eq!(
        node.sign_in(member, member_password).await.0,
        200,
        "nothing refused removed the account"
    );
    let before = node
        .audit()
        .iter()
        .filter(|(a, r, _)| a == action && r == "ok")
        .count();
    let (status, minted) = step_up(&card, action, inputs.clone(), password).await;
    assert_eq!(status, 200, "{}", minted["error"]);
    let (status, answer) = run(
        "accounts:remove",
        &card,
        5,
        body.clone(),
        minted["token"].as_str(),
    )
    .await;
    assert_eq!(status, 200, "{answer}");
    assert_ne!(
        node.sign_in(member, member_password).await.0,
        200,
        "the removed account no longer signs in"
    );
    let ran = node
        .audit()
        .iter()
        .filter(|(a, r, _)| a == action && r == "ok")
        .count();
    assert_eq!(
        ran,
        before + 2,
        "one step-up and one run: {:?}",
        node.audit()
    );

    // The spent token opens nothing for a second review of the same change.
    let card = ask(&cases[1]).await;
    let (status, answer) = run("accounts:remove", &card, 6, body, minted["token"].as_str()).await;
    assert_eq!(status, 403, "a spent step-up was taken: {answer}");
    let asked = node.asked.lock().unwrap().clone();
    assert!(
        cases
            .iter()
            .all(|case| asked.iter().any(|words| *words == case["question"])),
        "the model was asked: {asked:?}"
    );
}

/// #3759: the same road from Admin's page in Chromium. The driver builds the page from this checkout with
/// `ASK_ACTIONS_IN_APP` on (what ships has it off) and loads it on the live server's own address; every
/// request the page makes reaches that server. The driver only clicks and types.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Chromium, playwright and desktop/ui's packages: run by the release check with --ignored"]
async fn admin_s_page_asks_reviews_confirms_and_runs_on_the_real_server_and_ragon_admin() {
    assert!(
        ragon_web_server::assets::ui_asset("index.html").is_some(),
        "RAGON_WEB_UI_DIST must embed desktop/ui/dist so the server serves the page to a signed-in browser"
    );
    let modules = env("RAGON_BROWSER_E2E_MODULES")
        .expect("RAGON_BROWSER_E2E_MODULES names a folder with node_modules/playwright");
    let mut node = AskNode::start().await;
    // The browser sends seven write-bucket requests without waiting for a refill.
    // Give this flow just enough capacity to exercise both actions at any speed.
    let mut limits = ragon_web_server::admin::ratelimit::Limits::default();
    limits.writes.burst = 7;
    node.served.admin.set_rate_limits(limits);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(
        node.served.clone(),
        vec![node.listener.take().unwrap()],
        async move {
            let _ = stopped.await;
        },
    ));
    let driver_cfg = json!({
        "url": format!("http://127.0.0.1:{}", node.served.config.port),
        "root": repo_root(),
        "modules": modules,
        "scratch": node.scratch.path().join("page"),
        "admin": node.users["ann"],
        "cases": ask_cases(),
    });
    let (home, audit_file, accounts_port) = (
        node.scratch.path().join("home"),
        node.scratch.path().join("admin-audit.jsonl"),
        node.accounts_port,
    );
    let runtime = tokio::runtime::Handle::current();
    let (sends, status) = tokio::task::spawn_blocking(move || {
        let mut child =
            Command::new(env("RAGON_BROWSER_E2E_NODE").unwrap_or_else(|| "node".to_string()))
                .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ask_page_road.mjs"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
                .expect("node runs the Ask page driver");
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, "{driver_cfg}").unwrap();
        let mut sends = Value::Null;
        for line in std::io::BufReader::new(child.stdout.take().unwrap()).lines() {
            let Ok(seen) = serde_json::from_str::<Value>(&line.unwrap()) else {
                continue;
            };
            if let Some(sent) = seen.get("sends") {
                sends = sent.clone();
                continue;
            }
            let member = || {
                runtime
                    .block_on(password_grant(accounts_port, ASK_MEMBER.0, ASK_MEMBER.1))
                    .0
                    == 200
            };
            let value = match seen["probe"].as_str() {
                Some("redeem") => {
                    json!(redeem_member(&home, seen["code"].as_str().unwrap()) && member())
                }
                Some("member") => json!(member()),
                Some("ran") => json!(
                    ask_audit(&audit_file)
                        .iter()
                        .filter(|(_, result, _)| result == "ok")
                        .count()
                ),
                other => panic!("the Ask page driver asked for an unknown probe {other:?}"),
            };
            writeln!(stdin, "{}", json!({ "value": value })).unwrap();
        }
        (sends, child.wait().expect("wait for the Ask page driver"))
    })
    .await
    .unwrap();
    let _ = stop.send(());
    let _ = serving.await;

    assert!(
        status.success(),
        "the Ask page driver exited with {status}; what Ask did: {:?}",
        node.audit()
    );
    assert_eq!(
        sends,
        json!([
            "assistant/answers",
            "assistant/reviews",
            format!("nodes/{ASK_NODE}/accounts:invite"),
            "assistant/answers",
            "assistant/reviews",
            "session/step-ups",
            format!("nodes/{ASK_NODE}/accounts:remove"),
        ]),
        "what the page sent"
    );
    assert_ran_once_each(&node.audit());
    assert_ne!(
        node.sign_in(ASK_MEMBER.0, ASK_MEMBER.1).await.0,
        200,
        "the removed account no longer signs in"
    );
}
