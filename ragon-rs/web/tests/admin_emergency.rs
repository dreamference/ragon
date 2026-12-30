//! T36 (ADMIN_UI RQ-25.1-25.3, row A31; ledger row C12c): the emergency page of a secondary answers
//! only at the node itself, only on a secondary, never for Ragon's own tools, and hands the code
//! and the passphrase to `ragon-admin node emergency` untouched. The code itself is checked there,
//! through the root helper (tests/test_node_emergency.py, tests/test_admin_root.py).

use std::net::IpAddr;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use ragon_web_server::admin::Boxed;
use ragon_web_server::admin::Fleet;
use ragon_web_server::admin::NodeInfo;
use ragon_web_server::admin::emergency::Emergency;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use serde_json::Value;
use serde_json::json;
use tower::ServiceExt;

const PRIMARY: &str = "11111111-1111-4111-8111-111111111111";
const MEMBER: &str = "22222222-2222-4222-8222-222222222222";
const HOST: &str = "127.0.0.1:3100";
const ORIGIN: &str = "http://127.0.0.1:3100";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The node list as the runtime gives it: a secondary lists only itself and pins its primary.
struct Fleetish {
    nodes: Vec<NodeInfo>,
    primary: Option<String>,
}

impl Fleet for Fleetish {
    fn nodes(&self) -> Vec<NodeInfo> {
        self.nodes.clone()
    }

    fn primary(&self) -> Option<String> {
        self.primary.clone()
    }
}

/// `ragon-admin node emergency`: records each call and answers `reply`.
struct Backend {
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    reply: Value,
}

impl Emergency for Backend {
    fn call(&self, verb: &'static str, body: Value) -> Boxed<Option<Value>> {
        self.calls.lock().unwrap().push((verb.to_string(), body));
        let reply = self.reply.clone();
        Box::pin(async move { Some(reply) })
    }
}

struct Env {
    server: Arc<Server>,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    _dir: Scratch,
}

fn env(tag: &str, secondary: bool, reply: Value) -> Env {
    let dir = PathBuf::from("/tmp").join(format!("lw-emergency-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let server = Server::new(Config::for_test(&dir, dir.join("home"), 3100)).unwrap();
    let calls: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
    let backend = Arc::new(Backend {
        calls: calls.clone(),
        reply,
    });
    let fleet = if secondary {
        Fleetish {
            nodes: vec![NodeInfo {
                id: MEMBER.into(),
                name: "attic".into(),
            }],
            primary: Some(PRIMARY.into()),
        }
    } else {
        Fleetish {
            nodes: vec![NodeInfo {
                id: PRIMARY.into(),
                name: "studio".into(),
            }],
            primary: Some(PRIMARY.into()),
        }
    };
    server.admin.set_parts(move |parts| {
        parts.emergency = backend;
        parts.fleet = Arc::new(fleet);
    });
    Env {
        server,
        calls,
        _dir: Scratch(dir),
    }
}

struct Ask {
    host: &'static str,
    method: &'static str,
    path: &'static str,
    peer: &'static str,
    origin: Option<&'static str>,
    content_type: &'static str,
    body: Option<String>,
    headers: Vec<(&'static str, &'static str)>,
}

impl Ask {
    fn get(path: &'static str) -> Ask {
        Ask {
            host: HOST,
            method: "GET",
            path,
            peer: "127.0.0.1",
            origin: None,
            content_type: "application/json",
            body: None,
            headers: Vec::new(),
        }
    }

    fn post(path: &'static str, body: Value) -> Ask {
        Ask {
            method: "POST",
            origin: Some(ORIGIN),
            body: Some(body.to_string()),
            ..Ask::get(path)
        }
    }

    fn from(mut self, peer: &'static str) -> Ask {
        self.peer = peer;
        self
    }
}

async fn send(env: &Env, ask: &Ask) -> (StatusCode, String) {
    let mut builder = Request::builder()
        .method(ask.method)
        .uri(ask.path)
        .header(header::HOST, ask.host);
    if let Some(origin) = ask.origin {
        builder = builder.header(header::ORIGIN, origin);
    }
    for (name, value) in &ask.headers {
        builder = builder.header(*name, *value);
    }
    let body = match &ask.body {
        Some(text) => {
            builder = builder.header(header::CONTENT_TYPE, ask.content_type);
            Body::from(text.clone())
        }
        None => Body::empty(),
    };
    let mut request = builder.body(body).unwrap();
    request.extensions_mut().insert(ConnectInfo(SocketAddr::new(
        ask.peer.parse::<IpAddr>().unwrap(),
        50000,
    )));
    let response = server::router(env.server.clone())
        .oneshot(request)
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

fn status_reply() -> Value {
    json!({ "ok": true, "secondary": true, "primary": { "id": PRIMARY, "reachable": false } })
}

const ALL: [&str; 3] = ["/emergency", "/emergency.js", "/api/emergency"];

#[tokio::test]
async fn t36_at_the_node_a_secondary_serves_the_page_and_its_status_without_any_credential() {
    let env = env("status", true, status_reply());
    let (code, page) = send(&env, &Ask::get("/emergency")).await;
    assert_eq!(code, StatusCode::OK);
    assert!(page.contains("Emergency page of this node"));
    assert!(page.contains("sudo ragon-admin node emergency-code"));
    let (code, script) = send(&env, &Ask::get("/emergency.js")).await;
    assert_eq!(code, StatusCode::OK);
    assert!(script.contains("/api/emergency"));
    let (code, body) = send(&env, &Ask::get("/api/emergency")).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["primary"]["reachable"],
        json!(false)
    );
    assert_eq!(
        env.calls.lock().unwrap().as_slice(),
        &[("status".to_string(), json!({}))]
    );
}

#[tokio::test]
async fn t36_from_the_lan_the_overlay_or_a_proxy_the_page_does_not_exist() {
    let env = env("reach", true, status_reply());
    for peer in ["192.168.1.20", "100.64.0.1"] {
        for path in ALL {
            assert_eq!(
                send(&env, &Ask::get(path).from(peer)).await.0,
                StatusCode::NOT_FOUND,
                "{peer} {path}"
            );
        }
        let (code, _) = send(
            &env,
            &Ask::post("/api/emergency/restart", json!({ "code": "12345678" })).from(peer),
        )
        .await;
        assert_ne!(code, StatusCode::OK, "{peer}");
    }
    let mut proxied = Ask::get("/api/emergency");
    proxied.headers.push(("x-forwarded-for", "203.0.113.9"));
    assert_eq!(send(&env, &proxied).await.0, StatusCode::NOT_FOUND);
    let mut rebound = Ask::get("/api/emergency");
    rebound.host = "evil.example:3100";
    assert_ne!(
        send(&env, &rebound).await.0,
        StatusCode::OK,
        "another site's name rebound to loopback"
    );
    assert!(env.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn t36_on_a_primary_the_page_does_not_exist() {
    let env = env("primary", false, status_reply());
    for path in ALL {
        assert_eq!(
            send(&env, &Ask::get(path)).await.0,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    assert_eq!(
        send(
            &env,
            &Ask::post(
                "/api/emergency/promote",
                json!({ "code": "1", "passphrase": "p" })
            )
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert!(env.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn t36_ragons_own_tools_and_sandboxes_on_loopback_are_refused() {
    let env = env(
        "tools",
        true,
        json!({ "ok": true, "summary": "restarting" }),
    );
    for (name, value) in [
        ("x-ragon-tool", "1"),
        ("x-ragon-user", "u1"),
        ("user-agent", "codex/1.0"),
        ("user-agent", "ragon-fetch"),
    ] {
        let mut ask = Ask::post("/api/emergency/restart", json!({ "code": "12345678" }));
        ask.headers.push((name, value));
        assert_eq!(send(&env, &ask).await.0, StatusCode::NOT_FOUND, "{name}");
        let mut read = Ask::get("/api/emergency");
        read.headers.push((name, value));
        assert_eq!(send(&env, &read).await.0, StatusCode::NOT_FOUND, "{name}");
    }
    assert!(env.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn t36_a_change_comes_only_from_the_pages_own_form() {
    let env = env("form", true, json!({ "ok": true, "summary": "restarting" }));
    let mut no_origin = Ask::post("/api/emergency/restart", json!({ "code": "12345678" }));
    no_origin.origin = None;
    assert_ne!(send(&env, &no_origin).await.0, StatusCode::OK);
    let mut foreign = Ask::post("/api/emergency/restart", json!({ "code": "12345678" }));
    foreign.origin = Some("http://evil.example");
    assert_ne!(send(&env, &foreign).await.0, StatusCode::OK);
    let mut form = Ask::post("/api/emergency/restart", json!({ "code": "12345678" }));
    form.content_type = "text/plain";
    assert_ne!(send(&env, &form).await.0, StatusCode::OK);
    let (code, _) = send(
        &env,
        &Ask::post(
            "/api/emergency/restart",
            json!({ "code": "1", "node": "other" }),
        ),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(
        send(
            &env,
            &Ask::post("/api/emergency/restart", json!({ "code": 1 }))
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert!(
        env.calls.lock().unwrap().is_empty(),
        "nothing reached ragon-admin"
    );
}

#[tokio::test]
async fn t36_restart_and_promote_hand_the_secrets_to_ragon_admin_and_say_its_verdict() {
    let env = env(
        "verdict",
        true,
        json!({ "ok": true, "summary": "The model server is restarting." }),
    );
    let (code, body) = send(
        &env,
        &Ask::post("/api/emergency/restart", json!({ "code": "12345678" })),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert!(body.contains("restarting"));
    let (code, _) = send(
        &env,
        &Ask::post(
            "/api/emergency/promote",
            json!({ "code": "87654321", "passphrase": "pass" }),
        ),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(
        env.calls.lock().unwrap().as_slice(),
        &[
            ("restart".to_string(), json!({ "code": "12345678" })),
            (
                "promote".to_string(),
                json!({ "code": "87654321", "passphrase": "pass" })
            ),
        ]
    );
    let refused = env_refusing("refused");
    let (code, body) = send(
        &refused,
        &Ask::post("/api/emergency/restart", json!({ "code": "00000000" })),
    )
    .await;
    assert_eq!(code, StatusCode::FORBIDDEN);
    assert!(body.contains("does not match"));
    assert!(!body.contains("00000000"), "the code is never echoed");
}

fn env_refusing(tag: &str) -> Env {
    env(
        tag,
        true,
        json!({ "ok": false, "error": "That code does not match, has expired or was used." }),
    )
}

#[tokio::test]
async fn without_the_nodes_runtime_the_status_does_not_exist() {
    let dir = PathBuf::from("/tmp").join(format!("lw-emergency-bare-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let server = Server::new(Config::for_test(&dir, dir.join("home"), 3100)).unwrap();
    server.admin.set_parts(|parts| {
        parts.fleet = Arc::new(Fleetish {
            nodes: vec![NodeInfo {
                id: MEMBER.into(),
                name: "attic".into(),
            }],
            primary: Some(PRIMARY.into()),
        });
    });
    let env = Env {
        server,
        calls: Arc::default(),
        _dir: Scratch(dir),
    };
    assert_eq!(
        send(&env, &Ask::get("/api/emergency")).await.0,
        StatusCode::NOT_FOUND
    );
}

/// The checkout, the Playwright project and the Python interpreter the release browser gate supplies.
#[cfg(target_os = "linux")]
fn browser_inputs() -> (PathBuf, String, PathBuf) {
    let root = std::env::var_os("RAGON_BROWSER_E2E_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    let root = root.canonicalize().unwrap();
    let modules = std::env::var("RAGON_BROWSER_E2E_MODULES")
        .expect("RAGON_BROWSER_E2E_MODULES names a directory with node_modules/playwright");
    let python_name =
        std::env::var_os("RAGON_BROWSER_E2E_PYTHON").unwrap_or_else(|| "python3".into());
    let python = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join(&python_name))
        .find(|path| path.is_file())
        .expect("find the Python interpreter with ragon-admin installed");
    (root, modules, python)
}

/// The release browser gate supplies Chromium, Playwright and the installed Python CLI.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "needs Chromium, Playwright and ragon-admin; run with --ignored"]
async fn the_secondary_page_restarts_and_promotes_through_ragon_admin() {
    use std::process::Stdio;
    use std::time::Duration;

    use ragon_web_server::admin::emergency::AdminCommand;
    use tokio::io::AsyncWriteExt;
    use tokio::process::Command;

    let (root, modules, python) = browser_inputs();
    let fixture = root.join("scripts/qa/emergency_browser_fixture.py");
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let fixture_command = |verb: &str| {
        let mut command = Command::new(&python);
        command
            .arg("-I")
            .arg(&fixture)
            .arg(verb)
            .env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin")
            .kill_on_drop(true);
        command
    };
    let setup = fixture_command("prepare")
        .args([MEMBER, PRIMARY])
        .output()
        .await
        .expect("run the scratch fixture");
    assert!(
        setup.status.success(),
        "prepare scratch fixture: {}",
        String::from_utf8_lossy(&setup.stderr)
    );
    let mut inputs: Value = serde_json::from_slice(&setup.stdout).expect("fixture setup JSON");

    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let server = Server::new(Config::for_test(home, home.join(".ragon"), addr.port())).unwrap();
    let admin = AdminCommand {
        home: home.to_path_buf(),
        executable: home.join("ragon-admin-fixture"),
    };
    server.admin.set_parts(move |parts| {
        parts.emergency = Arc::new(admin);
        parts.fleet = Arc::new(Fleetish {
            nodes: vec![NodeInfo {
                id: MEMBER.into(),
                name: "secondary".into(),
            }],
            primary: Some(PRIMARY.into()),
        });
    });
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let serving = tokio::spawn(server::serve(server, vec![listener], async {
        let _ = stopped.await;
    }));

    inputs["origin"] = json!(format!("http://{addr}"));
    inputs["modules"] = json!(modules);
    inputs["scratch"] = json!(home);
    inputs["python"] = json!(python);
    inputs["fixture"] = json!(fixture);
    inputs["member"] = json!(MEMBER);
    let mut browser =
        Command::new(std::env::var("RAGON_BROWSER_E2E_NODE").unwrap_or_else(|_| "node".into()))
            .arg(root.join("scripts/qa/emergency_browser_drive.mjs"))
            .stdin(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("start the Chromium driver");
    let mut stdin = browser.stdin.take().unwrap();
    stdin
        .write_all(inputs.to_string().as_bytes())
        .await
        .unwrap();
    drop(stdin);
    let result = tokio::time::timeout(Duration::from_secs(120), browser.wait()).await;
    drop(browser);
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
    assert!(
        result
            .expect("the browser test timed out")
            .unwrap()
            .success(),
        "the emergency browser driver failed"
    );

    let verified = fixture_command("verify").output().await.unwrap();
    assert!(
        verified.status.success(),
        "verify scratch state: {}",
        String::from_utf8_lossy(&verified.stderr)
    );
}

/// Restart replaces a real process: the test above records the request only. Same inputs as that
/// test; run with `cargo test --test admin_emergency browser_restart_replaces_the_model -- --ignored`.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "needs Chromium, Playwright and the checkout's Python dependencies"]
async fn browser_restart_replaces_the_model() {
    use ragon_web_server::admin::emergency::AdminCommand;

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = Server::new(Config::for_test(
        dir.path(),
        home.join(".ragon"),
        addr.port(),
    ))
    .unwrap();
    let command = AdminCommand {
        executable: home.join(".local/bin/ragon-admin"),
        home: home.clone(),
    };
    server.admin.set_parts(move |parts| {
        parts.emergency = Arc::new(command);
        parts.fleet = Arc::new(Fleetish {
            nodes: vec![NodeInfo {
                id: MEMBER.into(),
                name: "secondary".into(),
            }],
            primary: Some(PRIMARY.into()),
        });
    });
    let web = tokio::spawn(async move {
        axum::serve(
            listener,
            server::router(server).into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });
    let (root, modules, python) = browser_inputs();
    let script = root.join("ragon-rs/web/tests/fixtures/emergency_browser.mjs");
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(120),
        tokio::process::Command::new(
            std::env::var("RAGON_BROWSER_E2E_NODE").unwrap_or_else(|_| "node".into()),
        )
        .env("RAGON_BROWSER_E2E_MODULES", modules)
        .arg(script)
        .arg(format!("http://{addr}"))
        .arg(&home)
        .arg(python)
        .kill_on_drop(true)
        .output(),
    )
    .await;
    web.abort();
    let output = result.expect("browser proof timed out").unwrap();
    assert!(
        output.status.success(),
        "browser proof failed:\n{}\n{}\nrestart log: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        std::fs::read_to_string(home.join(".local/share/dreamference/logs/emergency-restart.log"))
            .unwrap_or_default(),
    );
    print!("{}", String::from_utf8_lossy(&output.stdout));
}

/// Tracker #6153: a page that is closed or loaded again while its node becomes the primary must not
/// kill the takeover half-way, and a second one must not run beside it.
#[cfg(unix)]
#[tokio::test]
#[ignore = "bug #6153"]
async fn a_promote_whose_page_is_closed_runs_to_its_end_alone() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let executable = home.join("ragon-admin");
    std::fs::write(
        &executable,
        "#!/bin/sh\ncat >/dev/null\necho started >>marker\nsleep 1.5\necho finished >>marker\necho '{\"ok\":true,\"summary\":\"promoted\"}'\n",
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    let marked = || std::fs::read_to_string(home.join("marker")).unwrap_or_default();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = Server::new(Config::for_test(dir.path(), home.join(".ragon"), addr.port())).unwrap();
    let command = ragon_web_server::admin::emergency::AdminCommand { home: home.clone(), executable };
    server.admin.set_parts(move |parts| {
        parts.emergency = Arc::new(command);
        parts.fleet = Arc::new(Fleetish {
            nodes: vec![NodeInfo { id: MEMBER.into(), name: "attic".into() }],
            primary: Some(PRIMARY.into()),
        });
    });
    let app = server::router(server).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await });
    let promote = async || {
        let body = r#"{"code":"12345678","passphrase":"sample"}"#;
        let mut page = tokio::net::TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "POST /api/emergency/promote HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        page.write_all(request.as_bytes()).await.unwrap();
        page
    };

    let page = promote().await;
    let begun = std::time::Instant::now();
    while marked().is_empty() {
        assert!(begun.elapsed().as_secs() < 30, "the promote never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(page);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut second = String::new();
    promote().await.read_to_string(&mut second).await.unwrap();
    tokio::time::sleep(Duration::from_millis(2000)).await;
    assert_eq!(marked(), "started\nfinished\n", "the first takeover alone, to its end");
    assert!(second.contains(r#""ok":false"#) && second.contains("still running"), "{second}");
}
