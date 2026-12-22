//! PW-6 across the two languages: `ragon-admin web public deny|allow` (Python) writes the bar
//! list, and the internet sign-in built from the same tree (`public_front::LiveAccounts`) reads it.
//! `#[ignore]`d because it needs a Python with the package's dependencies and the checkout:
//! `RAGON_SOURCE_ROOT` names the checkout (release-build.yml runs it with `--ignored`), and
//! `RAGON_CLI_PYTHON` the interpreter (`python3`). Without them it fails, never skips.

#![cfg(unix)]

use std::net::SocketAddr;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::Request;
use axum::http::header;
use axum::routing::any;
use ragon_web_server::public::ClientAddr;
use ragon_web_server::public_front;
use ragon_web_server::public_front::LiveAccounts;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tower::ServiceExt;

const PASSWORD: &str = "a long scratch password";

/// A stand-in accounts service on loopback: every password is right and every token belongs to the
/// served account `u1`, so only the bar list can refuse a sign-in.
async fn accounts() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&raw).to_string();
                    if let Some((head, rest)) = text.split_once("\r\n\r\n") {
                        let len = head
                            .lines()
                            .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                            .unwrap_or(0);
                        if rest.len() >= len {
                            break;
                        }
                    }
                }
                let line = String::from_utf8_lossy(&raw).to_string();
                let body = if line.starts_with("POST /oauth/token ") {
                    r#"{"access_token":"access-a","refresh_token":"refresh-a"}"#
                } else if line.starts_with("GET /ragon/v1/users/me ") {
                    r#"{"user_id":"u1","username":"ann","role":"user"}"#
                } else {
                    r#"{"sub":"u1"}"#
                };
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(answer.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    addr
}

/// `ragon-admin <args>` of the checkout, with `home` as the user's home and nothing else inherited.
fn ragon_admin(source: &Path, home: &Path, args: &[&str]) {
    let python = std::env::var_os("RAGON_CLI_PYTHON").unwrap_or_else(|| "python3".into());
    let output = Command::new(python)
        .args(["-c", "from dreamference.cli import main; main()"])
        .args(args)
        .current_dir(home)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("PYTHONPATH", source)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .expect("run the Python CLI");
    assert!(
        output.status.success(),
        "ragon-admin {args:?}: {}\n{}{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The internet sign-in over `home`'s bar list, as `public_front::front` builds it.
fn front(home: &Path, accounts: &str) -> Router {
    let codex_home = home.join(".ragon");
    let config = Config {
        accounts_addr: accounts.to_string(),
        accounts_url: Some(format!("http://{accounts}")),
        ..Config::for_test(home, codex_home, 1)
    };
    std::fs::create_dir_all(&config.state_dir).unwrap();
    std::fs::write(config.state_dir.join("served-account.json"), r#"{"user_id":"u1"}"#).unwrap();
    let live = LiveAccounts::new(Server::new(config).unwrap(), public_front::denied_path(home));
    let service = public_front::service(Arc::new(live)).unwrap();
    let protected = Router::new().route("/thing", any(|| async { "the thing" }));
    ragon_web_server::public_signin::router(service, protected).layer(axum::middleware::from_fn(
        |mut req: axum::extract::Request, next: axum::middleware::Next| async move {
            req.extensions_mut().insert(ConnectInfo(ClientAddr(SocketAddr::from(([198, 51, 100, 1], 5000)))));
            next.run(req).await
        },
    ))
}

/// The status of a sign-in as `user`, and the session cookie when one was set.
async fn sign_in(app: &Router, user: &str) -> (u16, Option<String>) {
    let body = serde_json::json!({ "username": user, "password": PASSWORD }).to_string();
    let response = app.clone().oneshot(Request::post("/auth/login").body(Body::from(body)).unwrap()).await.unwrap();
    let cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(str::to_string);
    (response.status().as_u16(), cookie)
}

async fn thing(app: &Router, cookie: &str) -> u16 {
    let request = Request::get("/thing").header(header::COOKIE, cookie).body(Body::empty()).unwrap();
    app.clone().oneshot(request).await.unwrap().status().as_u16()
}

#[tokio::test]
#[ignore = "needs the checkout and its Python: run with --ignored and RAGON_SOURCE_ROOT"]
async fn an_account_the_command_line_bars_is_refused_and_let_in_again_after_allow() {
    let source = PathBuf::from(std::env::var_os("RAGON_SOURCE_ROOT").expect("RAGON_SOURCE_ROOT names the checkout"));
    assert!(source.join("dreamference/cli").is_dir(), "{} is not a checkout", source.display());
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let app = front(home, &accounts().await);

    let (status, cookie) = sign_in(&app, "ann").await;
    assert_eq!(status, 200, "before any bar the account signs in");
    let cookie = cookie.expect("a session cookie");
    assert_eq!(thing(&app, &cookie).await, 200);

    ragon_admin(&source, home, &["web", "public", "deny", " Ann "]);
    assert!(public_front::denied_path(home).is_file(), "the command wrote where the node reads");
    assert_eq!(sign_in(&app, "ann").await, (401, None), "a barred account does not sign in");
    assert_eq!(thing(&app, &cookie).await, 401, "its session ends at the next request (PW-31)");
    assert_eq!(sign_in(&app, "bob").await.0, 200, "the bar names one account only");

    ragon_admin(&source, home, &["web", "public", "allow", "ANN"]);
    let (status, fresh) = sign_in(&app, "ann").await;
    assert_eq!(status, 200, "allow lets the account sign in again");
    assert_eq!(thing(&app, &fresh.expect("a session cookie")).await, 200);
    assert_eq!(thing(&app, &cookie).await, 401, "an ended session stays ended");
}
