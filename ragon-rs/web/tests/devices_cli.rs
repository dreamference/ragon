//! `ragon web devices` and `ragon web revoke` (tracker #764): a sync agent paired with a served hub
//! through its real route, then the two commands run in their own process, as a user runs them
//! beside `ragon web serve`, and the agent's next request.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use ragon_web_server::app_server::Launch;
use ragon_web_server::auth;
use ragon_web_server::cli;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use ragon_web_server::sync_store;
use serde_json::Value;
use serde_json::json;
use tower::ServiceExt;

const HOST: &str = "127.0.0.1:3100";
const ORIGIN: &str = "http://127.0.0.1:3100";
/// The scratch folder, and with it the order to be `ragon web <words>` instead of a test.
const CHILD_DIR: &str = "RAGON_WEB_DEVICES_CLI_TEST_DIR";
const CHILD_WORDS: &str = "RAGON_WEB_DEVICES_CLI_TEST_WORDS";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn config(dir: &Path) -> Config {
    let codex_home = dir.join("home");
    let state_dir = auth::state_dir(&codex_home);
    Config {
        codex_home,
        socket: dir.join("run").join("s.sock"),
        launch: Launch { ragon: dir.join("ragon"), env: Vec::new(), log: state_dir.join("app-server.log") },
        images_dir: dir.join("images"),
        speech_addr: "127.0.0.1:9".to_string(),
        accounts_addr: "127.0.0.1:9".to_string(),
        user_config: Some(dir.join("user/.config/dreamference/config.toml")),
        forge_url: None,
        phone_admin: None,
        monitor: None,
        monitor_store: None,
        accounts_url: None,
        state_dir,
        port: 3100,
        lan_names: Vec::new(),
        public_names: Vec::new(),
    }
}

/// Not a test of its own: the process [`ragon_web`] starts runs the command here and exits with its
/// code.
#[tokio::test]
async fn command_process() {
    let (Some(dir), Ok(words)) = (std::env::var_os(CHILD_DIR), std::env::var(CHILD_WORDS)) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let environment = cli::Environment {
        codex_home: dir.join("home"),
        home: dir.join("user"),
        ragon: dir.join("ragon"),
        child_env: Vec::new(),
    };
    let words: Vec<String> = words.split(' ').map(str::to_string).collect();
    std::process::exit(cli::run_cli(&words, environment).await);
}

/// `ragon web <words>`: its exit code and everything it printed.
fn ragon_web(dir: &Path, words: &str) -> (i32, String) {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["command_process", "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD_DIR, dir)
        .env(CHILD_WORDS, words)
        .env("HOME", dir.join("user"))
        .output()
        .unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.code().unwrap(), text)
}

async fn call(server: &Arc<Server>, method: &str, uri: &str, bearer: Option<&str>, body: &str) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, HOST)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(secret) = bearer {
        request = request.header(header::AUTHORIZATION, format!("Bearer {secret}"));
    }
    let response = server::router(server.clone()).oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// Pairs a sync agent the way one does: a code, then `POST /api/sync/pair`. Returns its secret.
async fn pair(server: &Arc<Server>, name: &str) -> String {
    let code = auth::issue_pairing_code(&server.config.state_dir).unwrap();
    let body = json!({ "code": code, "name": name }).to_string();
    let (status, answer) = call(server, "POST", "/api/sync/pair", None, &body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer["secret"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn devices_lists_a_paired_agent_and_revoke_refuses_its_next_request() {
    let scratch = Scratch(PathBuf::from("/tmp").join(format!("lw-devices-cli-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&scratch.0);
    std::fs::create_dir_all(scratch.0.join("user")).unwrap();
    let dir = scratch.0.as_path();
    let server = Server::new(config(dir)).unwrap();
    sync_store::set_enabled(&server.config.codex_home, true).unwrap();
    let laptop = pair(&server, "laptop").await;
    let desktop = pair(&server, "desktop").await;

    let (code, listed) = ragon_web(dir, "devices");
    assert_eq!(code, 0, "{listed}");
    for name in ["laptop", "desktop"] {
        assert!(listed.lines().any(|line| line.contains(&format!("  {name}  sync agent, control, paired "))), "{listed}");
    }
    assert_eq!(call(&server, "GET", "/api/sync/status", Some(&laptop), "").await.0, StatusCode::OK);

    let (code, said) = ragon_web(dir, "revoke nobody");
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("No paired device is called nobody"), "{said}");
    assert_eq!(call(&server, "GET", "/api/sync/status", Some(&laptop), "").await.0, StatusCode::OK, "nothing was revoked");

    let (code, said) = ragon_web(dir, "revoke laptop");
    assert_eq!(code, 0, "{said}");
    assert!(said.contains("Revoked laptop ("), "{said}");
    assert_eq!(call(&server, "GET", "/api/sync/status", Some(&laptop), "").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&server, "GET", "/api/sync/status", Some(&desktop), "").await.0, StatusCode::OK, "the other agent stays");
    let (_, listed) = ragon_web(dir, "devices");
    assert!(!listed.contains("  laptop  "), "{listed}");
    assert!(listed.contains("  desktop  "), "{listed}");
}
