//! Audit row 74: the public internet front as `ragon web serve` starts it, in a real browser. A real
//! Chromium opens `https://ragon-test.dreamference.ai/` over TLS, served the staging certificate of a
//! test authority made here, through the startup wiring (`public_wiring::start_on` with the front
//! `public_front::front` builds), in front of a real `ragon web` server whose sign-in goes to the real
//! accounts service (the Python service, its real store). It checks: a route before sign-in is
//! refused, the address leads to the sign-in page, a wrong password, a must-change account and
//! another account's correct password fail, an internet wrong password is counted by the accounts
//! service against the internet client's address (never as the node itself), the served account signs in and
//! reaches the app, a password change on the LAN ends the internet session (PW-31), and sign-out
//! closes the session.
//!
//! No DNS and no network: Chromium maps the name to a loopback forwarder that prepends the tunnel's
//! PROXY header, as the relay box does. The certificate is checked, not waved through: Chromium
//! accepts only the staging leaf's key (`--ignore-certificate-errors-spki-list`, the test authority is
//! not a public one), and the driver reads the served certificate's subject and issuer. The authority
//! and its key exist only in this test's scratch folder.
//!
//! It needs Chromium and the `playwright` node module, so it is `#[ignore]`d in a plain `cargo test`
//! and run with `--ignored` by the "Test the web pages in a real browser" step of
//! `.github/workflows/release-build.yml`; once asked for, a missing piece fails it, it never skips:
//!   [RAGON_BROWSER_E2E_ROOT=<source checkout; required for an exported build>]
//!   RAGON_BROWSER_E2E_MODULES=<dir with node_modules/playwright>
//!   [RAGON_BROWSER_E2E_NODE=<node>] [RAGON_BROWSER_E2E_PYTHON=<python3>] [CHROMIUM_EXECUTABLE=<path>]
//!   cargo test --release -p ragon-web-server --test public_browser -- --ignored --nocapture

#![cfg(unix)]

mod public_node;

use std::io::BufRead;
use std::io::Write;
use std::net::SocketAddr;
use std::path::Path;
use std::path::PathBuf;
use std::process::Child;
use std::process::Command;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use public_node::AUTHORITY;
use public_node::NAME;
use public_node::enable;
use public_node::proxy_v2;
use public_node::staging_pair;
use ragon_web_server::admin::{AuditSink, Boxed, Fleet, NodeInfo, RunAnswer, RunRequest, Runner};
use ragon_web_server::public;
use ragon_web_server::public_wiring;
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

fn python() -> String {
    env("RAGON_BROWSER_E2E_PYTHON").unwrap_or_else(|| "python3".to_string())
}

/// The accounts service of the run, killed when the run ends.
struct Accounts(Child);

impl Drop for Accounts {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `ann` (the served account) and `cat` (must change its one-time password), in a real store.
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

/// A third, ordinary account in the same store: not the one this server serves.
fn other_account(dir: &Path, store: &Path) -> Value {
    let script = "import sys; from pathlib import Path; sys.path.insert(0, sys.argv[2]); \
        from dreamference.accounts.accounts_store import AccountsStore; \
        AccountsStore(Path(sys.argv[1]), primary_name='box').create_user('bob', 'bob-long-enough-password')";
    let out = Command::new(python())
        .args(["-I", "-c", script])
        .arg(store)
        .arg(repo_root())
        .current_dir(repo_root())
        .env("HOME", dir.join("home"))
        .output()
        .expect("python3 runs");
    assert!(out.status.success(), "the third account: {}", String::from_utf8_lossy(&out.stderr));
    json!({ "name": "bob", "password": "bob-long-enough-password" })
}

/// How many wrong passwords from a source other than the node itself the accounts store holds for
/// `account` (`browser_password_failures` takes only those: the node's own loopback is exempt).
fn remote_failures(dir: &Path, store: &Path, account: &str) -> i64 {
    let script = "import sqlite3, sys; \
        print(sqlite3.connect(sys.argv[1]).execute('SELECT COUNT(*) FROM browser_password_failures WHERE account = ?', (sys.argv[2],)).fetchone()[0])";
    let out = Command::new(python())
        .args(["-I", "-c", script])
        .arg(store)
        .arg(account)
        .env("HOME", dir.join("home"))
        .output()
        .expect("python3 runs");
    assert!(out.status.success(), "the store's failures: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().parse().expect("a count")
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
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the accounts service never listened on {port}");
}

/// The relay box's part: every connection to the returned port goes on to `tls` behind the PROXY
/// header, bytes untouched (TLS ends at the node).
async fn forwarder(tls: SocketAddr) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut browser, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Ok(mut node) = tokio::net::TcpStream::connect(tls).await else { return };
                if tokio::io::AsyncWriteExt::write_all(&mut node, &proxy_v2()).await.is_ok() {
                    let _ = tokio::io::copy_bidirectional(&mut browser, &mut node).await;
                }
            });
        }
    });
    port
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Chromium and playwright: run with --ignored"]
async fn the_public_front_signs_in_reaches_the_app_and_signs_out_in_a_real_browser_over_staging_tls() {
    let modules = env("RAGON_BROWSER_E2E_MODULES").expect("RAGON_BROWSER_E2E_MODULES names a folder with node_modules/playwright");
    let dir = PathBuf::from("/tmp").join(format!("public-browser-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let _scratch = Scratch(dir.clone());

    let store = dir.join("accounts").join("accounts.db");
    std::fs::create_dir_all(store.parent().unwrap()).unwrap();
    let mut users = seed(&dir, &store);
    users["bob"] = other_account(&dir, &store);
    let accounts_port = free_port();
    let _accounts = start_accounts(&dir, &store, accounts_port);

    // The node's `ragon web`, as `ragon web serve` builds it for a node whose page is enabled: the
    // public name is one the server answers to.
    enable(&home);
    let config = Config {
        accounts_addr: format!("127.0.0.1:{accounts_port}"),
        accounts_url: Some(format!("http://127.0.0.1:{accounts_port}")),
        public_names: public_wiring::page_names(&home),
        ..Config::for_test(&dir, home.join(".ragon"), free_port())
    };
    let server = Server::new(config).unwrap();
    std::fs::write(
        server.config.state_dir.join("served-account.json"),
        json!({ "user_id": users["ann"]["user_id"], "username": "ann" }).to_string(),
    )
    .unwrap();

    let (leaf, _) = staging_pair(&home);
    let front = ragon_web_server::public_front::front(server.clone(), &home).expect("the startup front builds");
    let running = public_wiring::start_on(
        &home,
        front,
        "127.0.0.1:0".parse().unwrap(),
        "127.0.0.1:0".parse().unwrap(),
        Arc::new(|| false),
        Duration::from_secs(5),
        Duration::from_secs(60),
    )
    .await
    .expect("the page starts")
    .expect("the page is enabled");
    assert!(running.staging);
    let port = forwarder(running.tls_addr().expect("the staging pair is served")).await;

    let config = json!({
        "name": NAME,
        "port": port,
        "modules": modules,
        "leaf": leaf,
        "authority": AUTHORITY,
        "accounts": format!("http://127.0.0.1:{accounts_port}"),
        "ann": users["ann"],
        "cat": users["cat"],
        "bob": users["bob"],
        "chromium": env("CHROMIUM_EXECUTABLE"),
    });
    let (checks, finished) = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(env("RAGON_BROWSER_E2E_NODE").unwrap_or_else(|| "node".to_string()))
            .arg(repo_root().join("scripts/qa/public_signin_browser_drive.mjs"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("node runs the driver");
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, "{config}").unwrap();
        drop(stdin);
        let mut checks: Vec<(String, bool, String)> = Vec::new();
        let mut finished = false;
        for line in std::io::BufReader::new(child.stdout.take().unwrap()).lines() {
            let line = line.unwrap();
            let Ok(seen) = serde_json::from_str::<Value>(&line) else { continue };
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
    running.stop().await.unwrap();

    let failed: Vec<_> = checks.iter().filter(|(_, ok, _)| !ok).map(|(name, _, detail)| format!("{name}: {detail}")).collect();
    assert!(failed.is_empty(), "browser checks failed:\n{}", failed.join("\n"));
    assert!(finished, "the driver did not reach its end");
    // Row 74 security review: the internet's wrong password was counted at the accounts service
    // against the internet client's address (the PROXY header's 203.0.113.7), not as the node.
    let counted = remote_failures(&dir, &store, "ann");
    assert!(counted >= 1, "the internet's wrong password for ann was not counted against the internet address (remote failures: {counted})");
    for needed in [
        "before sign-in",
        "sign-in page",
        "certificate",
        "wrong password",
        "must change",
        "another account",
        "signed in",
        "app",
        "a password change on the LAN ends the internet session",
        "signed out",
    ] {
        assert!(checks.iter().any(|(name, _, _)| name.starts_with(needed)), "no check named {needed}");
    }
}

/// The internet page's sign-in, already done by an admin: what follows is about the link.
struct AdminSession;

impl public::PublicAuth for AdminSession {
    fn verified_session(&self, request: &axum::extract::Request) -> Option<public::VerifiedSession> {
        let token = request.headers().get("x-test-session")?.to_str().ok()?;
        public::VerifiedSession::new(&ragon_web_server::auth::sha256_hex(token), token)
    }
    fn socket(&self, _request: &axum::extract::Request) -> Option<public::PublicSocket> {
        None
    }
}

/// The accounts runner's part: the real issuer over the run's own store.
struct Issuer {
    dir: PathBuf,
    store: PathBuf,
}

impl Runner for Issuer {
    fn run(&self, request: RunRequest) -> Boxed<RunAnswer> {
        let script = "import json, sys; from pathlib import Path; sys.path.insert(0, sys.argv[2]); \
            from dreamference.accounts.accounts_store import AccountsStore; \
            from dreamference.accounts.invites import AccountsInvites; \
            print(json.dumps(AccountsInvites(AccountsStore(Path(sys.argv[1]), primary_name='box')).issue(sys.argv[3], 'user', 86400)))";
        let out = Command::new(python())
            .args(["-I", "-c", script])
            .arg(&self.store)
            .arg(repo_root())
            .arg(&request.admin_name)
            .env("HOME", self.dir.join("home"))
            .output()
            .expect("python3 runs");
        assert!(out.status.success(), "the issuer: {}", String::from_utf8_lossy(&out.stderr));
        let made: Value = serde_json::from_slice(&out.stdout).expect("the issuer prints JSON");
        Box::pin(async move { RunAnswer::Done { result: json!({ "ok": true, "summary": "Invite created.", "once": { "link": made["link"] } }) } })
    }
}

struct NoAudit;

impl AuditSink for NoAudit {
    fn record(&self, _line: &Value) {}
}

struct OneNode;

const NODE_ID: &str = "11111111-1111-4111-8111-111111111111";

impl Fleet for OneNode {
    fn nodes(&self) -> Vec<NodeInfo> {
        vec![NodeInfo { id: NODE_ID.into(), name: "box".into() }]
    }
    fn primary(&self) -> Option<String> {
        Some(NODE_ID.into())
    }
}

/// Tracker #3907: an admin on the internet page makes an invite, and the very link that Admin shows
/// is opened in a browser that has never signed in. The person sets a password and signs in with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs Chromium and playwright: run with --ignored"]
async fn an_invite_made_on_the_internet_page_opens_in_a_browser_that_is_signed_out() {
    let modules = env("RAGON_BROWSER_E2E_MODULES").expect("RAGON_BROWSER_E2E_MODULES names a folder with node_modules/playwright");
    let dir = PathBuf::from("/tmp").join(format!("public-invite-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let _scratch = Scratch(dir.clone());
    let store = dir.join("accounts").join("accounts.db");
    std::fs::create_dir_all(store.parent().unwrap()).unwrap();
    let users = seed(&dir, &store);
    let accounts_port = free_port();
    let _accounts = start_accounts(&dir, &store, accounts_port);

    // The node serves its network over HTTPS, as cli.rs starts it.
    let label = ragon_web_server::cli::node_label();
    assert_ne!(label, "ragon-node", "this test needs a machine with a name in /etc/hostname");
    let host = format!("{label}.local");
    let certificates = home.join(ragon_web_server::tls::TLS_DIR);
    ragon_web_server::node_tls::ensure(&certificates, &label, &ragon_web_server::node_tls::names(&label, None)).unwrap();
    let tls = ragon_web_server::tls::load(&certificates).unwrap().expect("a certificate");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = Server::new(Config {
        accounts_addr: format!("127.0.0.1:{accounts_port}"),
        accounts_url: Some(format!("http://127.0.0.1:{accounts_port}")),
        lan_names: vec![host.clone()],
        public_names: vec![NAME.to_string()],
        ..Config::for_test(&dir, home.join(".ragon"), port)
    })
    .unwrap();
    server.set_node_ca_dir(certificates);
    let issuer = Issuer { dir: dir.clone(), store };
    server.admin.set_parts(move |parts| {
        parts.runner = Arc::new(issuer);
        parts.fleet = Arc::new(OneNode);
        parts.audit = Arc::new(NoAudit);
    });
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(ragon_web_server::server::serve_with(server.clone(), vec![listener], Some(tls), async move {
        let _ = stopped.await;
    }));

    // An admin of the real accounts service, on the public application.
    let token = admin_token(&dir, &users, accounts_port);
    let body = json!({ "node": NODE_ID, "action": "node.user.invite", "inputs": { "role": "user", "expires": "1d" }, "nonce": "00000000-0000-4000-8000-000000000001" });
    let mut request = axum::http::Request::builder()
        .method("POST")
        .uri("/api/admin/run")
        .header("host", NAME)
        .header("origin", format!("https://{NAME}"))
        .header("content-type", "application/json")
        .header("x-test-session", &token)
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    request.extensions_mut().insert(public::ClientAddr("203.0.113.9:40000".parse().unwrap()));
    let app = public::public_router(public::PublicConfig::new(NAME, true).unwrap(), public::public_inner(server.clone(), Arc::new(AdminSession)));
    let answer = tower::ServiceExt::oneshot(app, request).await.unwrap();
    let status = answer.status();
    let said = axum::body::to_bytes(answer.into_body(), 1 << 20).await.unwrap();
    let said: Value = serde_json::from_slice(&said).unwrap_or(Value::Null);
    assert_eq!(status, 200, "{said}");
    let link = said["result"]["once"]["link"].as_str().expect("Admin shows the link").to_string();

    let out = tokio::task::spawn_blocking(move || {
        Command::new(env("RAGON_BROWSER_E2E_NODE").unwrap_or_else(|| "node".to_string()))
            .arg(repo_root().join("tests/invite_page_driver.js"))
            .arg("set")
            .env("NODE_PATH", Path::new(&modules).join("node_modules"))
            .env("LINK", &link)
            .env("NAME", "bea")
            .env("PASSWORD", "chosen-by-the-person")
            // The network's name service is this machine's own part; the certificate is the one made above.
            .env("BROWSER_ARGS", json!([format!("--host-resolver-rules=MAP {host} 127.0.0.1, MAP * ~NOTFOUND"), "--ignore-certificate-errors"]).to_string())
            .output()
            .expect("node runs the driver")
    })
    .await
    .unwrap();
    let _ = stop.send(());
    let _ = serving.await;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let seen: Value = serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim().lines().last().unwrap_or_default()).expect("the driver prints JSON");
    assert_eq!((&seen["status"], &seen["form"]), (&json!(200), &json!(["name", "password", "repeat"])), "{seen}");
    assert!(seen["message"].as_str().unwrap_or_default().contains("bea"), "{seen}");
}

/// `ann` made an admin in the run's own store, and a token of the real service for them.
fn admin_token(dir: &Path, users: &Value, accounts_port: u16) -> String {
    let script = "import sqlite3, sys, json, urllib.parse, urllib.request; \
        db = sqlite3.connect(sys.argv[1]); db.execute(\"UPDATE users SET role = 'admin' WHERE username = 'ann'\"); db.commit(); \
        data = urllib.parse.urlencode({'grant_type': 'password', 'username': 'ann', 'password': sys.argv[2], 'client_id': 'ragon-web'}).encode(); \
        print(json.load(urllib.request.urlopen('http://127.0.0.1:' + sys.argv[3] + '/oauth/token', data, timeout=20))['access_token'])";
    let out = Command::new(python())
        .args(["-I", "-c", script])
        .arg(dir.join("accounts").join("accounts.db"))
        .arg(users["ann"]["password"].as_str().unwrap())
        .arg(accounts_port.to_string())
        .env("HOME", dir.join("home"))
        .output()
        .expect("python3 runs");
    assert!(out.status.success(), "ann's sign-in: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}
