//! PW-6 across the two languages: `ragon-admin web public deny|allow` (Python) writes the bar
//! list, and the public front of the same tree reads it. The front is the one `ragon web serve`
//! starts (`public_front::front` in `public_wiring`), reached over TLS with the relay box's header.
//! `#[ignore]`d because it needs a Python with the package's dependencies and the checkout:
//! `RAGON_SOURCE_ROOT` names the checkout (release-build.yml runs it with `--ignored`), and
//! `RAGON_CLI_PYTHON` the interpreter (`python3`). Without them it fails, never skips.

#![cfg(unix)]

mod public_node;

use std::net::SocketAddr;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use public_node::NAME;
use public_node::enable;
use public_node::proxy_v2;
use public_node::staging_pair;
use ragon_web_server::public_front;
use ragon_web_server::public_wiring;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;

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

/// The running public page of `home`, and a TLS client's way into it.
struct Page {
    running: public_wiring::Running,
    tls: tokio_rustls::TlsConnector,
}

/// The page as `ragon web serve` starts it: the node's own front, on the node's own wiring.
async fn page(home: &Path, accounts: &str) -> Page {
    enable(home);
    let (_, authority) = staging_pair(home);
    let config = Config {
        accounts_addr: accounts.to_string(),
        accounts_url: Some(format!("http://{accounts}")),
        public_names: public_wiring::page_names(home),
        ..Config::for_test(home, home.join(".ragon"), 1)
    };
    let server = Server::new(config).unwrap();
    std::fs::create_dir_all(&server.config.state_dir).unwrap();
    std::fs::write(server.config.state_dir.join("served-account.json"), r#"{"user_id":"u1"}"#).unwrap();
    let front = public_front::front(server, home).expect("the startup front builds");
    let any: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let running = public_wiring::start_on(home, front, any, any, Arc::new(|| false), Duration::from_secs(5), Duration::from_secs(60))
        .await
        .expect("the page starts")
        .expect("the page is enabled");

    let mut roots = rustls::RootCertStore::empty();
    roots.add(authority.into()).unwrap();
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Page { running, tls: tokio_rustls::TlsConnector::from(Arc::new(client)) }
}

impl Page {
    /// One request on a connection of its own: the status and the response's head.
    async fn request(&self, line: &str, headers: &str, body: &str) -> (u16, String) {
        let addr = self.running.tls_addr().expect("the staging pair is served");
        let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        tcp.write_all(&proxy_v2()).await.unwrap();
        let mut stream = self.tls.connect(NAME.try_into().unwrap(), tcp).await.expect("the staging certificate verifies");
        let request = format!(
            "{line} HTTP/1.1\r\nHost: {NAME}\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        // The status is what counts: a server may close without a TLS goodbye.
        let _ = stream.read_to_end(&mut answer).await;
        let answer = String::from_utf8_lossy(&answer);
        let head = answer.split("\r\n\r\n").next().unwrap_or("").to_string();
        let status = head.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or_else(|| panic!("no answer to {line}"));
        (status, head)
    }
}

/// The status of a sign-in as `user`, and the session cookie when one was set.
async fn sign_in(page: &Page, user: &str) -> (u16, Option<String>) {
    let body = serde_json::json!({ "username": user, "password": PASSWORD }).to_string();
    let headers = format!("Origin: https://{NAME}\r\nContent-Type: application/json\r\n");
    let (status, head) = page.request("POST /auth/login", &headers, &body).await;
    let cookie = head
        .lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
        .and_then(|(_, v)| v.trim().split(';').next())
        .map(str::to_string);
    (status, cookie)
}

/// An API route of the node's own router, as the session `cookie`.
async fn api(page: &Page, cookie: &str) -> u16 {
    page.request("GET /api/airgapped", &format!("Cookie: {cookie}\r\n"), "").await.0
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the checkout and its Python: run with --ignored and RAGON_SOURCE_ROOT"]
async fn an_account_the_command_line_bars_is_refused_and_let_in_again_after_allow() {
    let source = PathBuf::from(std::env::var_os("RAGON_SOURCE_ROOT").expect("RAGON_SOURCE_ROOT names the checkout"));
    assert!(source.join("dreamference/cli").is_dir(), "{} is not a checkout", source.display());
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let app = page(home, &accounts().await).await;

    let (status, cookie) = sign_in(&app, "ann").await;
    assert_eq!(status, 200, "before any bar the account signs in");
    let cookie = cookie.expect("a session cookie");
    assert_eq!(api(&app, &cookie).await, 200);

    ragon_admin(&source, home, &["web", "public", "deny", " Ann "]);
    assert!(public_front::denied_path(home).is_file(), "the command wrote where the node reads");
    assert_eq!(sign_in(&app, "ann").await, (401, None), "a barred account does not sign in");
    assert_eq!(api(&app, &cookie).await, 401, "its session ends at the next request (PW-31)");
    assert_eq!(sign_in(&app, "bob").await.0, 200, "the bar names one account only");

    ragon_admin(&source, home, &["web", "public", "allow", "ANN"]);
    let (status, fresh) = sign_in(&app, "ann").await;
    assert_eq!(status, 200, "allow lets the account sign in again");
    assert_eq!(api(&app, &fresh.expect("a session cookie")).await, 200);
    assert_eq!(api(&app, &cookie).await, 401, "an ended session stays ended");
    app.running.stop().await.unwrap();
}
