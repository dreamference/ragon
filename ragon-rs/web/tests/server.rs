//! `ragon web` end to end, with no real network, no real `ragon` and no real app-server: requests go
//! to the router in memory, the WebSocket test talks to a server on an ephemeral loopback port, and
//! the app-server is a WebSocket on a scratch Unix socket that this test answers itself.

#[path = "../../telemetry-store/tests/support/writer.rs"]
mod telemetry_store;
#[path = "../../airgapped/tests/support/quiet_folder.rs"]
mod quiet_folder;

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use futures::SinkExt;
use futures::StreamExt;
use ragon_web_server::app_server::Launch;
use ragon_web_server::auth;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use serde_json::Value;
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

struct Scratch {
    dir: PathBuf,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A scratch folder short enough for a Unix socket path, made new: nothing this test did not make is removed.
fn scratch(tag: &str) -> Scratch {
    let root = Path::new("/tmp");
    std::fs::create_dir_all(root).unwrap();
    let dir = root.join(format!("lw-{tag}-{}", auth::random_hex(4)));
    std::fs::create_dir(&dir).expect("a new scratch folder");
    Scratch { dir }
}

#[test]
fn two_scratch_folders_of_one_tag_are_apart() {
    let first = scratch("same");
    let kept = first.dir.join("keep");
    std::fs::write(&kept, "first").unwrap();
    drop(scratch("same"));
    assert_eq!(std::fs::read_to_string(kept).unwrap(), "first");
}

/// A stand-in for `ragon`: `prompt show <name> --composed` prints a marker naming the prompt and the
/// folder it ran in; anything else fails, so an attempt to start an app-server is visible.
/// Windows runs no `#!/bin/sh`: there it is a batch file with the same answers.
#[cfg(windows)]
fn fake_ragon(dir: &Path) -> PathBuf {
    for (id, file, rel, kind, size) in [(1, "report.pdf", "report.pdf", "pdf", 9), (2, "notes.md", "sub/notes.md", "markdown", 7), (3, "page.html", "page.html", "html", 30)] {
        let path = std::path::absolute(dir.join("docs").join(file)).unwrap();
        let found = json!({ "path": path, "rel": rel, "kind": kind, "size": size });
        std::fs::write(dir.join(format!("locate-documents-{id}.json")), found.to_string()).unwrap();
    }
    std::fs::write(dir.join("status.json"), r#"{"collections":[{"name":"documents"}]}"#).unwrap();
    let path = dir.join("ragon.cmd");
    let script = r#"@echo off
if "%~1 %~2 %~4"=="prompt show --composed" (
<nul set /p "=COMPOSED:%~3:%CD%"
exit /b 0
)
if "%~1 %~2 %~4"=="docs locate --json" goto locate
if "%~1 %~2"=="docs status" goto status
if "%~1"=="docs" goto docs
echo unexpected: %* 1>&2
exit /b 7
:locate
set "id=%~3"
set "id=%id:/=-%"
if not exist "%~dp0locate-%id%.json" goto missing
type "%~dp0locate-%id%.json"
exit /b 0
:missing
echo ragon-docs: no document 1>&2
exit /b 1
:status
type "%~dp0status.json"
exit /b 0
:docs
>>"%~dp0docs-calls" echo %~2 %~3
if "%~nx3"==".ssh" goto refused
echo done
exit /b 0
:refused
echo ragon-docs: never indexed 1>&2
exit /b 1
"#;
    std::fs::write(&path, script.replace("\r\n", "\n").replace('\n', "\r\n")).unwrap();
    path
}

#[cfg(not(windows))]
fn fake_ragon(dir: &Path) -> PathBuf {
    let path = dir.join("ragon");
    std::fs::write(
        &path,
        "#!/bin/sh\nif [ \"$1\" = prompt ] && [ \"$2\" = show ] && [ \"$4\" = --composed ]; then printf 'COMPOSED:%s:%s' \"$3\" \"$(pwd)\"; exit 0; fi\n\
         d=$(dirname \"$0\")/docs\n\
         if [ \"$1\" = docs ] && [ \"$2\" = locate ] && [ \"$4\" = --json ]; then case \"$3\" in\n\
         documents/1) printf '{\"path\":\"%s/report.pdf\",\"rel\":\"report.pdf\",\"kind\":\"pdf\",\"size\":9}' \"$d\" ;;\n\
         documents/2) printf '{\"path\":\"%s/notes.md\",\"rel\":\"sub/notes.md\",\"kind\":\"markdown\",\"size\":7}' \"$d\" ;;\n\
         documents/3) printf '{\"path\":\"%s/page.html\",\"rel\":\"page.html\",\"kind\":\"html\",\"size\":30}' \"$d\" ;;\n\
         *) echo 'ragon-docs: no document' >&2; exit 1 ;; esac; exit 0; fi\n\
         if [ \"$1\" = docs ] && [ \"$2\" = status ]; then printf '{\"collections\":[{\"name\":\"documents\"}]}'; exit 0; fi\n\
         if [ \"$1\" = docs ]; then echo \"$2 $3\" >> \"$(dirname \"$0\")/docs-calls\"; if [ \"$3\" = /home/x/.ssh ]; then echo 'ragon-docs: never indexed' >&2; exit 1; fi; echo done; exit 0; fi\n\
         echo \"unexpected: $*\" >&2\nexit 7\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

fn config(dir: &Path, port: u16, lan_names: Vec<String>) -> Config {
    let codex_home = dir.join("home");
    let state_dir = auth::state_dir(&codex_home);
    Config {
        codex_home,
        socket: dir.join("run").join("s.sock"),
        launch: Launch { ragon: fake_ragon(dir), env: Vec::new(), log: state_dir.join("app-server.log") },
        images_dir: dir.join("images"),
        // Nothing listens on port 9 (discard): a test that needs the service starts its own.
        speech_addr: "127.0.0.1:9".to_string(),
        accounts_addr: "127.0.0.1:9".to_string(),
        // Never the real ~/.config/dreamference/config.toml: a scratch one, absent unless a test writes it.
        user_config: Some(dir.join("user/.config/dreamference/config.toml")),
        forge_url: None,
        phone_admin: None,
        monitor: None,
        monitor_store: None,
        accounts_url: None,
        state_dir,
        port,
        lan_names,
        public_names: Vec::new(),
    }
}

const HOST: &str = "127.0.0.1:3100";
const ORIGIN: &str = "http://127.0.0.1:3100";

fn request(method: &str, uri: &str) -> axum::http::request::Builder {
    Request::builder().method(method).uri(uri).header(header::HOST, HOST)
}

async fn call(server: &Arc<Server>, request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, String) {
    let response = server::router(server.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, headers, String::from_utf8_lossy(&body).into_owned())
}

/// An owner credential for the router: the node's own internal session, as the public listener
/// presents for a visitor it signed in. A browser's only way in is the account sign-in, whose
/// accounts service these tests do not run (auth_account.rs covers it with a stand-in).
async fn sign_in(server: &Arc<Server>) -> String {
    format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session())
}

const PROTECTED: &[(&str, &str)] = &[
    ("GET", "/"),
    ("GET", "/index.html"),
    ("GET", "/assets/index.js"),
    ("GET", "/bridge.js"),
    ("GET", "/ws"),
    ("GET", "/ws/answers"),
    ("GET", "/forge/"),
    ("GET", "/forge"),
    ("POST", "/forge/user/logout"),
    ("GET", "/healthz"),
    ("POST", "/api/upload?thread=t&kind=file"),
    ("POST", "/api/projects/folder"),
    ("DELETE", "/api/projects/folder?folder=/tmp"),
    ("GET", "/api/projects/own?folder=/tmp"),
    ("POST", "/api/projects/file?folder=/tmp&path=a.txt"),
    ("POST", "/api/transcribe"),
    ("GET", "/api/apps"),
    ("GET", "/api/airgapped"),
    ("GET", "/api/chat/settings"),
    ("GET", "/api/node/role"),
    ("GET", "/api/ask/files?thread=t"),
    ("GET", "/api/night/repos"),
    ("POST", "/api/night/add"),
    ("GET", "/api/night/status"),
    ("GET", "/api/monitor/status"),
    ("GET", "/api/monitor/notices"),
    ("GET", "/status"),
    ("GET", "/api/night/reports"),
    ("GET", "/api/automations"),
    ("POST", "/api/automations"),
    ("PATCH", "/api/automations/daily"),
    ("DELETE", "/api/automations/daily"),
    ("POST", "/api/automations/daily/run"),
    ("GET", "/api/automations/runs?after=0"),
    ("POST", "/api/automations/runs/run-1/read"),
    ("GET", "/api/automations/reports"),
    ("GET", "/api/ask/file?thread=t&name=a"),
    ("GET", "/images/0123456789abcdef.jpg"),
    ("GET", "/docs/documents/1"),
    ("GET", "/api/docs"),
    ("POST", "/api/docs/add"),
    ("POST", "/api/telegram/check"),
    ("GET", "/api/telegram/pending-pairs"),
    ("POST", "/api/telegram/pending-pairs/approve"),
    ("POST", "/api/telegram/pending-pairs/decline"),
    ("GET", "/devices"),
    ("POST", "/devices/pair"),
    ("POST", "/devices/phone"),
    ("POST", "/devices/revoke"),
    ("POST", "/devices/scope"),
    ("GET", "/api/sync/status"),
    ("GET", "/api/sync/threads"),
    ("GET", "/api/sync/manifest"),
    ("PUT", "/api/sync/rollouts/01501d9e-35a4-7942-99ae-c3151dc137cc?offset=0"),
    ("POST", "/api/sync/threads/01501d9e-35a4-7942-99ae-c3151dc137cc/delete"),
    ("GET", "/api/repos"),
    ("POST", "/api/repos/open"),
    ("GET", "/api/repos/state?thread=01234567"),
    ("GET", "/api/repos/diff?thread=01234567&scope=uncommitted"),
    ("GET", "/api/repos/log?thread=01234567"),
    ("GET", "/anything-else"),
];

#[tokio::test]
async fn every_route_but_the_sign_in_pages_needs_a_credential_on_loopback_too() {
    let scratch = scratch("auth");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    for (method, uri) in PROTECTED {
        let (status, headers, _) = call(&server, request(method, uri).header(header::ORIGIN, ORIGIN).body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}");
        assert!(headers.get(header::CONTENT_SECURITY_POLICY).unwrap().to_str().unwrap().starts_with("default-src 'none'"));
    }
    let (status, _, _) = call(&server, request("GET", "/pair.css").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    for uri in ["/pair", "/pair.js", "/devices", "/devices.js"] {
        let (status, _, _) = call(&server, request("GET", uri).body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}: no route, and no credential either");
    }
    let icon = server::router(server.clone()).oneshot(request("GET", "/ragon-app-icon.png").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(icon.status(), StatusCode::OK);
    assert_eq!(icon.headers()[header::CONTENT_TYPE], "image/png");
    let bytes = axum::body::to_bytes(icon.into_body(), 64 * 1024).await.unwrap();
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    // Signed in, the same routes answer.
    let cookie = sign_in(&server).await;
    let (status, _, body) = call(&server, request("GET", "/healthz").header(header::COOKIE, &cookie).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["ok"], true);
    let (status, _, body) = call(&server, request("GET", "/").header(header::COOKIE, &cookie).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Ragon"));
    let (status, headers, body) = call(&server, request("GET", "/bridge.js").header(header::COOKIE, &cookie).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/javascript"));
    assert!(body.contains("window.electronBridge") && body.contains("ragonWindowType = \"web\""));
    // The machine's air-gap level, for the Signal bridge, which cannot read the user's files.
    let (status, _, body) = call(&server, request("GET", "/api/airgapped").header(header::COOKIE, &cookie).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    let level = serde_json::from_str::<Value>(&body).unwrap()["level"].as_str().unwrap().to_string();
    assert!(level == "on" || level == "off", "{body}");
    // A made-up session cookie is nothing.
    let (status, _, _) =
        call(&server, request("GET", "/healthz").header(header::COOKIE, "ragon_session=forged").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_owner_token_opens_the_health_check_and_nothing_else() {
    let scratch = scratch("bearer");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let token = std::fs::read_to_string(server.config.state_dir.join("token")).unwrap();
    let (status, _, _) =
        call(&server, request("GET", "/healthz").header(header::AUTHORIZATION, format!("Bearer {token}")).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) =
        call(&server, request("GET", "/healthz").header(header::AUTHORIZATION, "Bearer wrong").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // A command inside the agent's sandbox can read the token file: it must not open the bridge,
    // the page or an upload with it.
    for (method, uri) in [("GET", "/ws"), ("GET", "/"), ("POST", "/api/upload?thread=t&kind=file")] {
        let bearer = request(method, uri)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::ORIGIN, ORIGIN)
            .header(header::UPGRADE, "websocket");
        assert_eq!(call(&server, bearer.body(Body::empty()).unwrap()).await.0, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
}

#[tokio::test]
async fn a_login_link_works_once() {
    let scratch = scratch("login");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let code = auth::issue_login_code(&server.config.state_dir).unwrap();
    let (status, headers, _) = call(&server, request("GET", &format!("/login?code={code}&bridge=1")).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(headers.get(header::SET_COOKIE).is_some());
    let (status, headers, _) = call(&server, request("GET", &format!("/login?code={code}&bridge=1")).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.get(header::SET_COOKIE).is_none());
}

/// Audit row 73: the shared sidecar conformance set's `web` cases (`vectors/signed-out-web.json`, kept equal to it by tests/test_sidecar_conformance_web.py) is replayed against the real
/// router, not the Python stand-in: the signed-out front page, every route to a sidecar and a
/// request from another site must each get the recorded status, text and headers.
#[tokio::test]
async fn the_recorded_signed_out_answers_are_what_the_real_router_gives() {
    let data: Value = serde_json::from_str(include_str!("../vectors/signed-out-web.json")).unwrap();
    let cases = data["cases"].as_array().unwrap();
    assert!(cases.len() >= 8, "the recorded set shrank to {}", cases.len());
    let scratch = scratch("signed-out-conformance");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    for case in cases {
        let (method, path) = (case["method"].as_str().unwrap(), case["path"].as_str().unwrap());
        let body = Body::from(case["raw_body"].as_str().unwrap_or("").to_string());
        let mut builder = request(method, path);
        for (name, value) in case["headers"].as_object().into_iter().flatten() {
            builder = builder.header(name.as_str(), value.as_str().unwrap());
        }
        let (status, headers, text) = call(&server, builder.body(body).unwrap()).await;
        let name = case["name"].as_str().unwrap();
        assert_eq!(status.as_u16() as u64, case["status"].as_u64().unwrap(), "{name}: {text}");
        if let Some(expected) = case["text"].as_str() {
            assert_eq!(text.trim(), expected, "{name}");
        }
        for needle in case["text_has"].as_array().into_iter().flatten() {
            assert!(text.contains(needle.as_str().unwrap()), "{name}: no {needle} in the page");
        }
        for (header, part) in case["response_headers"].as_object().into_iter().flatten() {
            let got = headers.get(header.as_str()).and_then(|v| v.to_str().ok()).unwrap_or("");
            assert!(got.contains(part.as_str().unwrap()), "{name}: {header} is {got:?}, expected {part}");
        }
    }
}

#[tokio::test]
async fn device_refusal_keeps_its_status_and_styles_only_the_browser_document() {
    let scratch = scratch("refusal-page");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    for (accept, content_type) in [("text/html", "text/html"), ("*/*", "text/plain")] {
        let req = request("GET", "/devices").header(header::ACCEPT, accept).body(Body::empty()).unwrap();
        let (status, headers, body) = call(&server, req).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with(content_type));
        assert_eq!(headers[header::VARY], "Accept");
        assert!(body.contains("Sign in first"));
        assert_eq!(body.contains("/pair.css"), accept == "text/html");
        assert_eq!(body.contains("/ragon-app-icon.png"), accept == "text/html");
    }
}

// The signed-in WebKit document enforces both its response header and its meta policy.
#[tokio::test]
async fn safari_socket_policy_names_only_the_requested_authority() {
    let dir = scratch("safari-socket");
    let mut cfg = config(&dir.dir, 3100, vec!["node.local".into()]);
    cfg.public_names = vec!["front.example".into()];
    let server = Server::new(cfg).unwrap();
    let cookie = sign_in(&server).await;
    for (host, tls, public, scheme) in [
        (HOST, false, false, "ws"),
        ("node.local:3100", false, false, "ws"),
        ("node.local:3100", true, false, "wss"),
        ("front.example", false, true, "wss"),
    ] {
        let mut req = Request::get("/").header(header::HOST, host).header(header::COOKIE, &cookie)
            .extension(ragon_web_server::tls::Encrypted(tls)).body(Body::empty()).unwrap();
        if public { req.extensions_mut().insert(ragon_web_server::public::FromPublic); }
        let mut app = server::router(server.clone());
        if public {
            let config = ragon_web_server::public::PublicConfig::new(host, false).unwrap();
            app = ragon_web_server::public::public_router(config, app);
        }
        let response = app.oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers().get_all(header::CONTENT_SECURITY_POLICY).iter().count(), 1);
        let policy = response.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().to_owned();
        let page = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let page = String::from_utf8(page.to_vec()).unwrap();
        let connect = format!("connect-src 'self' {scheme}://{host}");
        assert_eq!(policy.split(';').map(str::trim).find(|d| d.starts_with("connect-src")), Some(connect.as_str()));
        for tag in page.split('<').filter(|tag| tag.starts_with("meta ") && tag.to_ascii_lowercase().contains("content-security-policy")) {
            assert!(tag.contains(&format!("{connect};")), "{tag}");
        }
    }
    for (host, origin) in [("unserved.example", None), (HOST, Some("https://unserved.example"))] {
        let mut req = Request::get("/").header(header::HOST, host).header(header::COOKIE, &cookie);
        if let Some(origin) = origin { req = req.header(header::ORIGIN, origin); }
        let (_, headers, _) = call(&server, req.body(Body::empty()).unwrap()).await;
        let policy = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert_eq!(policy.split(';').map(str::trim).find(|d| d.starts_with("connect-src")), Some("connect-src 'self'"));
    }
}

#[tokio::test]
async fn safari_pdf_worker_is_allowed_without_opening_frames() {
    let dir = scratch("safari-child");
    let server = Server::new(config(&dir.dir, 3100, Vec::new())).unwrap();
    let req = request("GET", "/").header(header::COOKIE, sign_in(&server).await).body(Body::empty()).unwrap();
    let (status, headers, page) = call(&server, req).await;
    assert_eq!(status, StatusCode::OK);
    let policy = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    for directive in ["child-src 'self'", "frame-src 'none'"] {
        assert!(policy.split(';').any(|d| d.trim() == directive), "missing {directive} in {policy}");
        for meta in page.split('<').filter(|t| t.starts_with("meta ") && t.to_ascii_lowercase().contains("content-security-policy")) {
            assert!(meta.contains(&format!("{directive};")), "{meta}");
        }
    }
}

/// A build with the UI embedded (`RAGON_WEB_UI_DIST`, as every `ragon` build sets it) serves the
/// UI's page with the bridge first, and every asset the page names. Without it there is nothing
/// to check but the placeholder.
#[tokio::test]
async fn the_embedded_ui_is_served_with_the_bridge_first() {
    let scratch = scratch("ui");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let cookie = sign_in(&server).await;
    let (status, _, page) = call(&server, request("GET", "/").header(header::COOKIE, &cookie).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    if ragon_web_server::assets::ui_asset("index.html").is_none() {
        assert!(page.contains("RAGON_WEB_UI_DIST"), "the placeholder says how to embed the UI");
        return;
    }
    let bridge = page.find(ragon_web_server::assets::BRIDGE_TAG).expect("the bridge tag");
    let module = page.find("type=\"module\"").expect("the UI's module script");
    assert!(bridge < module, "{page}");
    let assets: Vec<&str> = page.split('"').filter(|part| part.starts_with("./assets/") || part.starts_with("/assets/")).collect();
    assert!(!assets.is_empty(), "{page}");
    for asset in assets {
        let path = asset.trim_start_matches('.');
        let (status, headers, _) = call(&server, request("GET", path).header(header::COOKIE, &cookie).body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        let kind = headers[header::CONTENT_TYPE].to_str().unwrap();
        assert!(kind.starts_with("text/javascript") || kind.starts_with("text/css") || kind == "image/png", "{path}: {kind}");
    }
}

#[tokio::test]
async fn host_and_origin_must_be_the_servers_own_even_with_a_credential() {
    let scratch = scratch("origin");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let cookie = sign_in(&server).await;
    // DNS rebinding: a name that resolves here but is not this server's.
    let rebound = Request::builder().uri("/healthz").header(header::HOST, "evil.example:3100").header(header::COOKIE, &cookie);
    assert_eq!(call(&server, rebound.body(Body::empty()).unwrap()).await.0, StatusCode::MISDIRECTED_REQUEST);
    // The LAN address is not served by a loopback-only server.
    let lan = Request::builder().uri("/healthz").header(header::HOST, "192.168.50.105:3100").header(header::COOKIE, &cookie);
    assert_eq!(call(&server, lan.body(Body::empty()).unwrap()).await.0, StatusCode::MISDIRECTED_REQUEST);
    // A POST or an upgrade from another site, or with no Origin at all.
    for origin in [Some("http://evil.example"), Some("null"), None] {
        let mut post = request("POST", "/api/upload?thread=t&kind=file").header(header::COOKIE, &cookie);
        let mut upgrade = request("GET", "/ws").header(header::COOKIE, &cookie).header(header::UPGRADE, "websocket");
        if let Some(origin) = origin {
            post = post.header(header::ORIGIN, origin);
            upgrade = upgrade.header(header::ORIGIN, origin);
        }
        assert_eq!(call(&server, post.body(Body::empty()).unwrap()).await.0, StatusCode::FORBIDDEN, "{origin:?}");
        assert_eq!(call(&server, upgrade.body(Body::empty()).unwrap()).await.0, StatusCode::FORBIDDEN, "{origin:?}");
    }
}

#[tokio::test]
async fn an_advertised_node_answers_to_its_lan_address() {
    let scratch = scratch("lan");
    let server = Server::new(config(&scratch.dir, 3100, vec!["192.168.50.105".to_string()])).unwrap();
    let lan = Request::builder().uri("/healthz").header(header::HOST, "192.168.50.105:3100");
    // Reached, and still refused without a credential: the LAN gets no more than loopback.
    assert_eq!(call(&server, lan.body(Body::empty()).unwrap()).await.0, StatusCode::UNAUTHORIZED);
}

/// An attachment the disk took only part of is an error, not a saved file: run in a child process
/// of this test binary whose files may not grow past 1 MiB, as a full disk refuses a write.
#[cfg(unix)]
#[test]
fn an_upload_the_disk_could_not_hold_is_refused_and_removed() {
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "an_upload_into_a_full_disk", "--ignored", "--nocapture"])
        .env("LW_UPLOAD_FULL_DISK", "1")
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&child.stdout);
    assert!(child.status.success() && out.contains("1 passed"), "{out}{}", String::from_utf8_lossy(&child.stderr));
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "run by an_upload_the_disk_could_not_hold_is_refused_and_removed"]
async fn an_upload_into_a_full_disk() {
    if std::env::var_os("LW_UPLOAD_FULL_DISK").is_none() {
        return;
    }
    let scratch = scratch("upload-full");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let cookie = sign_in(&server).await;
    let root = server.ask_root();
    let folder = ragon_web_server::ask::new_folder(&root).unwrap();
    ragon_web_server::ask::link_thread(&root, "thr-1", &folder).unwrap();
    // SAFETY: this process runs this one test; past the limit a write fails with EFBIG.
    unsafe {
        libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
        let limit = libc::rlimit { rlim_cur: 1 << 20, rlim_max: libc::RLIM_INFINITY };
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
    }
    let upload = request("POST", "/api/upload?thread=thr-1&name=big.bin&kind=file")
        .header(header::ORIGIN, ORIGIN)
        .header(header::COOKIE, &cookie)
        .body(Body::from(vec![0u8; 2 << 20]))
        .unwrap();
    let (status, _, body) = call(&server, upload).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert!(!folder.join("big.bin").exists());
}

#[tokio::test]
async fn uploads_go_to_an_ask_threads_folder_within_the_caps() {
    let scratch = scratch("upload");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let cookie = sign_in(&server).await;
    let root = server.ask_root();
    let folder = ragon_web_server::ask::new_folder(&root).unwrap();
    ragon_web_server::ask::link_thread(&root, "thr-1", &folder).unwrap();
    let upload = |uri: String, body: Vec<u8>| {
        request("POST", &uri).header(header::ORIGIN, ORIGIN).header(header::COOKIE, &cookie).body(Body::from(body)).unwrap()
    };
    let (status, _, body) = call(&server, upload("/api/upload?thread=thr-1&name=../../notes.txt&kind=file".into(), b"hello".to_vec())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let path = PathBuf::from(serde_json::from_str::<Value>(&body).unwrap()["path"].as_str().unwrap());
    assert_eq!(path, folder.join("notes.txt"));
    assert_eq!(std::fs::read(&path).unwrap(), b"hello");
    // The same name again gets a new file, not an overwrite.
    let (_, _, body) = call(&server, upload("/api/upload?thread=thr-1&name=notes.txt&kind=file".into(), b"again".to_vec())).await;
    assert!(body.contains("notes-1.txt"), "{body}");
    // Over the image cap.
    let big = vec![0u8; (server::IMAGE_CAP + 1) as usize];
    let (status, _, _) = call(&server, upload("/api/upload?thread=thr-1&name=a.png&kind=image".into(), big)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(!folder.join("a.png").exists());
    // A kind that is neither an image nor a file is refused, and nothing is written.
    let (status, _, body) = call(&server, upload("/api/upload?thread=thr-1&name=b.txt&kind=video".into(), b"x".to_vec())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(!folder.join("b.txt").exists());
    // Not an Ask thread: no folder of the user's is ever written.
    let (status, _, _) = call(&server, upload("/api/upload?thread=thr-other&name=a.txt&kind=file".into(), b"x".to_vec())).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A picture an answer shows: a signed-in user gets the stored bytes as a JPEG; every other path under
/// /images/ is 404, a file the service did not write and a link out of the store among them.
#[tokio::test]
async fn a_stored_answer_image_is_given_byte_for_byte_and_nothing_else_is() {
    let scratch = scratch("images");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let cookie = sign_in(&server).await;
    let store = scratch.dir.join("images");
    std::fs::create_dir_all(store.join("sub")).unwrap();
    let get = |path: String| {
        let server = server.clone();
        let request = request("GET", &path).header(header::COOKIE, &cookie).body(Body::empty()).unwrap();
        async move {
            let response = server::router(server).oneshot(request).await.unwrap();
            let (parts, body) = response.into_parts();
            (parts.status, parts.headers, axum::body::to_bytes(body, usize::MAX).await.unwrap().to_vec())
        }
    };
    // Not text, so a lossy copy would differ.
    let stored: [(&str, &[u8]); 2] = [("0123456789abcdef.jpg", b"\xff\xd8\xff\xe0first\x00"), ("fedcba9876543210.jpg", b"\xff\xd8\xff\xe1second\x80")];
    for (name, bytes) in stored {
        std::fs::write(store.join(name), bytes).unwrap();
    }
    for (name, bytes) in stored {
        let (status, headers, body) = get(format!("/images/{name}")).await;
        assert_eq!(status, StatusCode::OK, "{name}");
        assert_eq!(headers.get(header::CONTENT_TYPE).unwrap(), "image/jpeg");
        assert_eq!(body, bytes, "{name}");
    }

    std::fs::write(store.join("notes.txt"), b"private").unwrap();
    std::fs::write(store.join("sub").join("0123456789abcdef.jpg"), b"private").unwrap();
    std::fs::write(scratch.dir.join("secret"), b"private").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(scratch.dir.join("secret"), store.join("aaaaaaaaaaaaaaaa.jpg")).unwrap();
    for path in ["/images/1111111111111111.jpg", "/images/notes.txt", "/images/sub/0123456789abcdef.jpg", "/images/..%2Fsecret", "/images/aaaaaaaaaaaaaaaa.jpg"] {
        let (status, _, body) = get(path.to_string()).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_ne!(body, b"private", "{path}");
    }
}

/// The New project dialog's routes (project_folders.rs): a project's own folder from its name, a
/// second of the name refused, files only into this account's project folders and never outside them.
#[tokio::test]
async fn a_new_project_gets_its_own_folder_and_files_go_only_into_it() {
    let scratch = scratch("projects");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let cookie = sign_in(&server).await;
    std::fs::create_dir_all(&server.config.state_dir).unwrap();
    std::fs::write(server.config.state_dir.join("served-account.json"), r#"{"user_id":"u-1","username":"ann"}"#).unwrap();
    let send = |method: &str, uri: String, body: Vec<u8>| {
        request(method, &uri).header(header::ORIGIN, ORIGIN).header(header::COOKIE, &cookie).body(Body::from(body)).unwrap()
    };
    let (status, _, body) = call(&server, send("POST", "/api/projects/folder".into(), br#"{"name":"Web Site"}"#.to_vec())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let folder = serde_json::from_str::<Value>(&body).unwrap()["path"].as_str().unwrap().to_string();
    assert!(folder.replace('\\', "/").ends_with("/ragon-projects/ann/web-site"), "{folder}");
    let (status, _, body) = call(&server, send("POST", "/api/projects/folder".into(), br#"{"name":"web site"}"#.to_vec())).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(body.contains("You already have a project called web site."), "{body}");
    let encoded = |text: &str| text.replace('/', "%2F").replace('\\', "%5C").replace('?', "%3F").replace(' ', "%20");
    let (status, _, body) = call(&server, send("POST", format!("/api/projects/file?folder={}&path=src%2Fmain.rs", encoded(&folder)), b"fn main() {}".to_vec())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(std::fs::read(PathBuf::from(&folder).join("src/main.rs")).unwrap(), b"fn main() {}");
    for bad in ["..%2Fescape.txt", "%2Fetc%2Fx", ".git%2Fconfig"] {
        let (status, _, body) = call(&server, send("POST", format!("/api/projects/file?folder={}&path={bad}", encoded(&folder)), b"x".to_vec())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }
    assert!(!PathBuf::from(&folder).parent().unwrap().join("escape.txt").exists());
    let big = vec![0u8; (ragon_web_server::project_folders::FILE_LIMIT + 1) as usize];
    let (status, _, _) = call(&server, send("POST", format!("/api/projects/file?folder={}&path=big.bin", encoded(&folder)), big)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(!PathBuf::from(&folder).join("big.bin").exists());
    // Another account's project and any other folder are never this account's.
    let theirs = ragon_web_server::project_folders::create(&server.config.codex_home, "bob", "secret").unwrap();
    for other in [theirs.to_string_lossy().into_owned(), scratch.dir.to_string_lossy().into_owned()] {
        let (status, _, _) = call(&server, send("POST", format!("/api/projects/file?folder={}&path=a.txt", encoded(&other)), b"x".to_vec())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{other}");
        let (_, _, body) = call(&server, send("GET", format!("/api/projects/own?folder={}", encoded(&other)), Vec::new())).await;
        assert!(body.contains(r#""own":false"#), "{body}");
        let (status, _, _) = call(&server, send("DELETE", format!("/api/projects/folder?folder={}", encoded(&other)), Vec::new())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{other}");
    }
    assert!(!theirs.join("a.txt").exists() && theirs.is_dir());
    // A folder with files in it is never taken back; an empty one is.
    let (_, _, body) = call(&server, send("DELETE", format!("/api/projects/folder?folder={}", encoded(&folder)), Vec::new())).await;
    assert!(body.contains(r#""removed":false"#), "{body}");
    let (_, _, body) = call(&server, send("POST", "/api/projects/folder".into(), br#"{"name":"empty"}"#.to_vec())).await;
    let empty = serde_json::from_str::<Value>(&body).unwrap()["path"].as_str().unwrap().to_string();
    let (_, _, body) = call(&server, send("DELETE", format!("/api/projects/folder?folder={}", encoded(&empty)), Vec::new())).await;
    assert!(body.contains(r#""removed":true"#) && !PathBuf::from(&empty).exists(), "{body}");
}

/// A thread's `cwd` is the plain `C:\...`, and the page compares the two (`plain_path` in relay.rs).
#[cfg(windows)]
#[tokio::test]
async fn a_new_projects_folder_is_answered_as_a_plain_path() {
    let scratch = scratch("projects-plain");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let cookie = sign_in(&server).await;
    let post = request("POST", "/api/projects/folder").header(header::ORIGIN, ORIGIN).header(header::COOKIE, &cookie);
    let (status, _, body) = call(&server, post.body(Body::from(r#"{"name":"Web Site"}"#)).unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let path = serde_json::from_str::<Value>(&body).unwrap()["path"].as_str().unwrap().to_string();
    assert!(!path.starts_with(r"\\?\"), "{path}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn uploads_of_one_name_at_once_each_get_their_own_file() {
    let scratch = scratch("upload-race");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let cookie = sign_in(&server).await;
    let root = server.ask_root();
    let folder = ragon_web_server::ask::new_folder(&root).unwrap();
    ragon_web_server::ask::link_thread(&root, "thr-1", &folder).unwrap();
    let uploads: Vec<_> = (0..32)
        .map(|n| {
            let request = request("POST", "/api/upload?thread=thr-1&name=photo.jpg&kind=file")
                .header(header::ORIGIN, ORIGIN)
                .header(header::COOKIE, &cookie)
                .body(Body::from(format!("photo {n}")))
                .unwrap();
            let server = server.clone();
            tokio::spawn(async move { call(&server, request).await })
        })
        .collect();
    let mut paths = Vec::new();
    for upload in uploads {
        let (status, _, body) = upload.await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        paths.push(
            serde_json::from_str::<Value>(&body).unwrap()["path"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    paths.sort();
    paths.dedup();
    assert_eq!(
        paths.len(),
        32,
        "each upload has a file of its own: {paths:?}"
    );
}

/// A phone bridge's image (`read=1`): its text is read by the offline reader, here a stand-in with
/// Tesseract's command line, and the answer says whether the served model takes images, as the
/// launcher's catalog records it; a plain upload's answer is unchanged.
#[tokio::test]
#[cfg_attr(not(unix), ignore = "its stand-in programs are /bin/sh scripts")]
async fn a_bridge_upload_reads_an_images_text_and_says_whether_the_model_takes_images() {
    let scratch = scratch("ocr");
    let reader = scratch.dir.join("tesseract");
    std::fs::write(
        &reader,
        "#!/bin/sh\nif [ \"$1\" = --list-langs ]; then printf 'List of available languages (2):\\neng\\nosd\\n'; exit 0; fi\n[ \"$2\" = stdout ] && [ \"$3\" = -l ] && [ \"$4\" = eng ] || exit 3\nprintf 'Air purifier   HEPA 13\\n\\n\\n42 dB night mode\\n'\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&reader, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    // SAFETY: no other test in this binary reads this variable.
    unsafe { std::env::set_var(ragon_web_server::ocr::OCR_ENV, &reader) };
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let cookie = sign_in(&server).await;
    let root = server.ask_root();
    let folder = ragon_web_server::ask::new_folder(&root).unwrap();
    ragon_web_server::ask::link_thread(&root, "thr-1", &folder).unwrap();
    let upload = |uri: &str| request("POST", uri).header(header::ORIGIN, ORIGIN).header(header::COOKIE, &cookie).body(Body::from(b"\xff\xd8jpeg".to_vec())).unwrap();
    let (status, _, body) = call(&server, upload("/api/upload?thread=thr-1&name=shot.jpg&kind=image&read=1")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let answer: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(answer["text"], json!("Air purifier HEPA 13\n\n42 dB night mode"));
    assert_eq!(answer["vision"], json!(false), "no catalog: not taken as a yes");
    std::fs::write(server.config.codex_home.join("model_catalog.json"), r#"{"models":[{"slug":"m","input_modalities":["text","image"]}]}"#).unwrap();
    let (_, _, body) = call(&server, upload("/api/upload?thread=thr-1&name=shot.jpg&kind=image&read=1")).await;
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["vision"], json!(true));
    // A file is never read; a plain upload's answer carries neither field.
    let (_, _, body) = call(&server, upload("/api/upload?thread=thr-1&name=a.pdf&kind=file&read=1")).await;
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["text"], Value::Null);
    let (_, _, body) = call(&server, upload("/api/upload?thread=thr-1&name=shot.jpg&kind=image")).await;
    let plain: Value = serde_json::from_str(&body).unwrap();
    assert!(plain.get("text").is_none() && plain.get("vision").is_none(), "{plain}");
}

/// `/api/automations/*` (specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §4.1): 503 until the launcher installs
/// the scheduler's handler, then the handler's status and body, with the query decoded and the body
/// passed through.
#[tokio::test]
async fn the_automations_routes_answer_503_then_reach_the_installed_handler() {
    let scratch = scratch("automations");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let cookie = sign_in(&server).await;
    let get = |uri: &str| request("GET", uri).header(header::COOKIE, &cookie).body(Body::empty()).unwrap();
    let (status, _, body) = call(&server, get("/api/automations")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");

    let installed = server.automations.install(std::sync::Arc::new(|method, path, query, body| {
        path.starts_with("/api/automations").then(|| (201, json!({ "method": method, "path": path, "after": query.get("after"), "body": String::from_utf8_lossy(body) })))
    }));
    assert!(installed);
    let post = request("POST", "/api/automations/daily/run").header(header::ORIGIN, ORIGIN).header(header::COOKIE, &cookie).body(Body::from("{}")).unwrap();
    let (status, _, body) = call(&server, post).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let seen: Value = serde_json::from_str(&body).unwrap();
    assert_eq!((seen["method"].as_str(), seen["path"].as_str(), seen["body"].as_str()), (Some("POST"), Some("/api/automations/daily/run"), Some("{}")));
    let (_, _, body) = call(&server, get("/api/automations/runs?after=12%2B3")).await;
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["after"], "12+3", "{body}");
}

/// Tests that set the air-gap level in the environment, or need the one of a folder, take this first: the
/// level is the process's, and they would read each other's.
static AIRGAP_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Files back to a phone: the thread's changed files are listed and one is given, only from its
/// folder, and never at a user-level `/airgapped on`.
#[tokio::test]
async fn a_threads_files_are_listed_and_given_and_never_at_air_gap_on() {
    let _env = AIRGAP_ENV.lock().await;
    let scratch = scratch("files");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let cookie = sign_in(&server).await;
    let root = server.ask_root();
    let folder = ragon_web_server::ask::new_folder(&root).unwrap();
    ragon_web_server::ask::link_thread(&root, "thr-1", &folder).unwrap();
    std::fs::write(folder.join("report.md"), "# Purifiers").unwrap();
    // SAFETY: the other tests here accept either level.
    unsafe { std::env::set_var(ragon_airgapped::ENV_VAR, "off") };
    let get = |uri: &str| request("GET", uri).header(header::COOKIE, &cookie).body(Body::empty()).unwrap();
    let (status, _, body) = call(&server, get("/api/ask/files?thread=thr-1&since=0")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["files"][0]["name"], "report.md");
    let (status, _, body) = call(&server, get("/api/ask/file?thread=thr-1&name=report.md")).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "# Purifiers"));
    assert_eq!(call(&server, get("/api/ask/file?thread=thr-1&name=../../etc/passwd")).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&server, get("/api/ask/file?thread=thr-other&name=report.md")).await.0, StatusCode::NOT_FOUND);
    // SAFETY: as above.
    unsafe { std::env::set_var(ragon_airgapped::ENV_VAR, "on") };
    let (status, _, body) = call(&server, get("/api/ask/file?thread=thr-1&name=report.md")).await;
    unsafe { std::env::remove_var(ragon_airgapped::ENV_VAR) };
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}

#[tokio::test]
async fn ask_browser_download_requires_the_owner_and_a_file_in_that_question() {
    let _env = AIRGAP_ENV.lock().await;
    let scratch = scratch("ask-download");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let owner = sign_in(&server).await;
    let root = server.ask_root();
    let folder = ragon_web_server::ask::new_folder(&root).unwrap();
    let other = ragon_web_server::ask::new_folder(&root).unwrap();
    ragon_web_server::ask::link_thread(&root, "question", &folder).unwrap();
    ragon_web_server::ask::link_thread(&root, "other", &other).unwrap();
    std::fs::create_dir(folder.join("output")).unwrap();
    std::fs::write(folder.join("output/report.zip"), "file bytes").unwrap();
    std::fs::write(other.join("other.txt"), "outside the question").unwrap();
    // One link only, so that nothing but the refusal to follow the folder link keeps it in.
    std::fs::write(other.join("single.txt"), "outside the question").unwrap();
    std::fs::hard_link(other.join("other.txt"), folder.join("linked.txt")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&other, folder.join("elsewhere")).unwrap();

    let code = auth::issue_login_code(&server.config.state_dir).unwrap();
    let (_, headers, _) = call(&server, request("GET", &format!("/login?code={code}&bridge=1")).body(Body::empty()).unwrap()).await;
    let bridge = headers[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap();
    let download = "/api/ask/download?thread=question&name=output%2Freport.zip";
    let get = |uri: &str, cookie: &str| request("GET", uri).header(header::COOKIE, cookie).body(Body::empty()).unwrap();
    assert_eq!(call(&server, get(download, "")).await.0, StatusCode::UNAUTHORIZED);

    let (status, headers, body) = call(&server, get(download, &owner)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(headers[header::CONTENT_TYPE], "application/octet-stream");
    assert_eq!(headers[header::CONTENT_DISPOSITION], "attachment; filename=\"report.zip\"; filename*=UTF-8''report.zip");
    assert_eq!(body, "file bytes");
    assert_eq!(call(&server, get(download, bridge)).await.0, StatusCode::FORBIDDEN);
    for name in ["other.txt", "linked.txt", "elsewhere/single.txt", "%2Foutput%2Freport.zip", "output%2F..%2Fother.txt", "C%3Aother.txt"] {
        let uri = format!("/api/ask/download?thread=question&name={name}");
        assert_eq!(call(&server, get(&uri, &owner)).await.0, StatusCode::NOT_FOUND, "{name}");
    }
    assert_eq!(call(&server, get("/api/ask/download?thread=other&name=output%2Freport.zip", &owner)).await.0, StatusCode::NOT_FOUND);
    // SAFETY: the other tests here accept either level.
    unsafe { std::env::set_var(ragon_airgapped::ENV_VAR, "on") };
    let (status, _, body) = call(&server, get(download, &owner)).await;
    unsafe { std::env::remove_var(ragon_airgapped::ENV_VAR) };
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(body.contains("air gap"), "{body}");
}

/// `/api/ask/file` sends no file over 100 MB (tracker #3086): a sparse file one byte over the cap is
/// refused with 413 and the same folder's small file still goes; `/api/ask/files` lists both.
#[tokio::test]
async fn an_ask_file_over_the_cap_is_refused_and_a_smaller_one_still_goes() {
    let _env = AIRGAP_ENV.lock().await;
    let scratch = scratch("filecap");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let cookie = sign_in(&server).await;
    let root = server.ask_root();
    let folder = ragon_web_server::ask::new_folder(&root).unwrap();
    ragon_web_server::ask::link_thread(&root, "thr-cap", &folder).unwrap();
    std::fs::write(folder.join("small.md"), "ok").unwrap();
    let cap = ragon_web_server::ask_files::MAX_FILE_BYTES;
    std::fs::File::create(folder.join("big.bin")).unwrap().set_len(cap + 1).unwrap();
    // SAFETY: the other tests here accept either level.
    unsafe { std::env::set_var(ragon_airgapped::ENV_VAR, "off") };
    let get = |uri: &str| request("GET", uri).header(header::COOKIE, &cookie).body(Body::empty()).unwrap();
    let (status, _, body) = call(&server, get("/api/ask/file?thread=thr-cap&name=big.bin")).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    let (status, _, body) = call(&server, get("/api/ask/file?thread=thr-cap&name=small.md")).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "ok"));
    let (status, _, body) = call(&server, get("/api/ask/files?thread=thr-cap&since=0")).await;
    unsafe { std::env::remove_var(ragon_airgapped::ENV_VAR) };
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut names: Vec<String> = serde_json::from_str::<Value>(&body).unwrap()["files"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap().to_string()).collect();
    names.sort();
    assert!(names.contains(&"small.md".to_string()), "{names:?}");
}

/// Desk work from a phone (DW6): a recorded desk thread's folder is the chosen one and its files go
/// back through DW2's check only; the thread stops being served when the choice changes or goes, and
/// at an air gap. A phone's upload never lands in it.
#[tokio::test]
async fn a_desk_threads_files_come_only_from_the_chosen_folder_by_the_send_check() {
    let _env = AIRGAP_ENV.lock().await;
    let scratch = scratch("desk");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let cookie = sign_in(&server).await;
    let desk = scratch.dir.join("desk");
    let other = scratch.dir.join("other");
    let outside = scratch.dir.join("outside.txt");
    for folder in [&desk, &other] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let (desk, other) = (desk.canonicalize().unwrap(), other.canonicalize().unwrap());
    std::fs::write(desk.join("report.docx"), "DOCX").unwrap();
    std::fs::write(desk.join(".hidden"), "h").unwrap();
    std::fs::write(&outside, "secret").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, desk.join("link.txt")).unwrap();
    let config_file = server.config.user_config.clone().unwrap();
    std::fs::create_dir_all(config_file.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&server.config.codex_home).unwrap();
    std::fs::write(server.config.codex_home.join("config.toml"), "[features]\ndesk_work = true\n").unwrap();
    let choose = |folder: Option<&Path>| {
        // A TOML literal string: no escapes to get wrong in a path.
        let text = folder.map(|f| format!("[chat]\ndesk_folder = '{}'\n", f.display())).unwrap_or_default();
        std::fs::write(&config_file, text).unwrap();
    };
    choose(Some(&desk));
    ragon_web_server::desk_phone::record_thread(&server.config.codex_home, "dsk-1", &desk).unwrap();
    let get = |uri: &str| request("GET", uri).header(header::COOKIE, &cookie).body(Body::empty()).unwrap();
    let (status, _, body) = call(&server, get("/api/ask/files?thread=dsk-1&since=0")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let names: Vec<String> = serde_json::from_str::<Value>(&body).unwrap()["files"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names, ["report.docx"], "no hidden file, no link");
    let (status, _, body) = call(&server, get("/api/ask/file?thread=dsk-1&name=report.docx")).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "DOCX"));
    for name in [".hidden", "link.txt", "../outside.txt", "sub%2Fx", "%2Fetc%2Fpasswd", "missing.docx"] {
        assert_eq!(call(&server, get(&format!("/api/ask/file?thread=dsk-1&name={name}"))).await.0, StatusCode::NOT_FOUND, "{name}");
    }
    assert_eq!(call(&server, get("/api/ask/file?thread=dsk-2&name=report.docx")).await.0, StatusCode::NOT_FOUND, "another thread");
    // A phone's attachment is never written into the user's folder.
    let upload = request("POST", "/api/upload?thread=dsk-1&name=a.txt&kind=file").header(header::ORIGIN, ORIGIN).header(header::COOKIE, &cookie).body(Body::from("x")).unwrap();
    assert_eq!(call(&server, upload).await.0, StatusCode::NOT_FOUND);
    assert!(!desk.join("a.txt").exists());
    assert_eq!(call(&server, get("/api/ask/files?thread=dsk-2&since=0")).await.0, StatusCode::NOT_FOUND);
    // Another folder chosen since, or none: the thread is served no more.
    choose(Some(&other));
    assert_eq!(call(&server, get("/api/ask/file?thread=dsk-1&name=report.docx")).await.0, StatusCode::NOT_FOUND);
    choose(None);
    assert_eq!(call(&server, get("/api/ask/files?thread=dsk-1&since=0")).await.0, StatusCode::NOT_FOUND);
    choose(Some(&desk));
    assert_eq!(call(&server, get("/api/ask/file?thread=dsk-1&name=report.docx")).await.0, StatusCode::OK);
    std::fs::write(desk.join("dreamference.toml"), "ragon_airgapped = \"on\"").unwrap();
    let listed = call(&server, get("/api/ask/files?thread=dsk-1&since=0")).await.0;
    let given = call(&server, get("/api/ask/file?thread=dsk-1&name=report.docx")).await.0;
    assert_eq!((listed, given), (StatusCode::FORBIDDEN, StatusCode::FORBIDDEN));
}

/// Desk work from a phone, across the relay (DW6): a paired bridge's `thread/start` with the desk
/// prompt reaches the app-server in the folder the user chose and nowhere else, whatever it sent;
/// the thread's files are served only once the server has named the thread; a resume stays in the
/// folder; with nothing chosen, or from the owner's own page, the start never leaves.
#[tokio::test(flavor = "multi_thread")]
async fn a_bridges_desk_thread_starts_in_the_chosen_folder_and_is_served_once_named() {
    let _env = AIRGAP_ENV.lock().await;
    let scratch = scratch("desk-relay");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = config(&scratch.dir, port, Vec::new());
    let mut app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));
    let desk = scratch.dir.join("desk");
    std::fs::create_dir_all(&desk).unwrap();
    let desk = desk.canonicalize().unwrap();
    std::fs::write(desk.join("report.docx"), "DOCX").unwrap();
    let config_file = server.config.user_config.clone().unwrap();
    std::fs::create_dir_all(config_file.parent().unwrap()).unwrap();

    let connect = |cookie: String| async move {
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let mut upgrade = format!("ws://127.0.0.1:{port}/ws").into_client_request_with_origin(port);
        upgrade.headers_mut().insert(header::COOKIE, cookie.parse().unwrap());
        let (websocket, _) = tokio_tungstenite::client_async(upgrade, tcp).await.unwrap();
        let (sink, stream) = websocket.split();
        let mut browser = Browser { sink, stream, next: 0 };
        let started = browser.call(json!({ "type": "work/start" })).await;
        assert!(started.get("error").is_none(), "{started}");
        browser
    };
    let (_, token) = auth::add_device(&server.config.state_dir, "signal-bridge").unwrap();
    let mut bridge = connect(format!("{}={token}", auth::DEVICE_COOKIE)).await;
    let owner_cookie = sign_in(&server).await;
    let mut page = connect(owner_cookie.clone()).await;
    let start = |id: u64| {
        json!({ "type": "work/send", "message": { "id": id, "method": "thread/start", "params": {
            "prompt": "desk-work", "cwd": "/etc", "sandbox": "danger-full-access", "approvalPolicy": "never", "baseInstructions": "its own" } } })
    };

    // Disabled by default, even with a folder configured or with desk_work in user_config alone.
    std::fs::create_dir_all(&server.config.codex_home).unwrap();
    std::fs::write(&config_file, format!("[features]\ndesk_work = true\n[chat]\ndesk_folder = '{}'\n", desk.display())).unwrap();
    let none = bridge.call(start(1)).await;
    assert!(none["error"].as_str().is_some_and(|e| e.contains("Desk work from the phone is off")), "{none}");
    // Chosen in <codex_home>/config.toml, but asked by the owner's own page: refused too.
    std::fs::write(server.config.codex_home.join("config.toml"), "[features]\ndesk_work = true\n").unwrap();
    std::fs::write(&config_file, format!("[chat]\ndesk_folder = '{}'\n", desk.display())).unwrap();
    let from_page = page.call(start(2)).await;
    assert!(from_page["error"].as_str().is_some_and(|e| e.contains("phone bridge")), "{from_page}");
    assert!(tokio::time::timeout(Duration::from_millis(300), app_server.recv()).await.is_err(), "neither start reached the app-server");

    // From the bridge: the chosen folder, the pinned sandbox and approvals, the Work prompt's text.
    let seal = desk.join("dreamference.toml");
    std::fs::write(&seal, "ragon_airgapped = \"on\"").unwrap();
    assert!(bridge.call(start(20)).await["error"].as_str().unwrap().contains("airgapped"));
    assert!(tokio::time::timeout(Duration::from_millis(100), app_server.recv()).await.is_err());
    std::fs::remove_file(&seal).unwrap();
    let sent = bridge.call(start(3)).await;
    assert_eq!(sent["result"], Value::Null, "{sent}");
    let (frame, reply) = next_frame(&mut app_server).await;
    let params = &frame["params"];
    assert_eq!(params["cwd"], json!(desk.to_string_lossy()));
    assert_eq!((params["sandbox"].as_str(), params["approvalPolicy"].as_str()), (Some("workspace-write"), Some("on-request")));
    assert!(params["baseInstructions"].as_str().unwrap().starts_with("COMPOSED:chat-work:"), "{params}");
    assert!(params.get("prompt").is_none());
    // Not served before the server names the thread; served after.
    let get = |uri: &str| Request::builder().uri(uri).header(header::HOST, format!("127.0.0.1:{port}")).header(header::COOKIE, &owner_cookie).body(Body::empty()).unwrap();
    assert_eq!(call(&server, get("/api/ask/file?thread=dsk-live&name=report.docx")).await.0, StatusCode::NOT_FOUND);
    reply.send(json!({ "id": 3, "result": { "thread": { "id": "dsk-live" } } })).unwrap();
    assert_eq!(bridge.message().await["result"]["thread"]["id"], "dsk-live");
    let (status, _, body) = call(&server, get("/api/ask/file?thread=dsk-live&name=report.docx")).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "DOCX"));
    // A resume stays in the folder, whatever the bridge asks.
    bridge.call(json!({ "type": "work/send", "message": { "id": 4, "method": "thread/resume", "params": { "threadId": "dsk-live", "cwd": "/etc" } } })).await;
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame["params"]["cwd"], json!(desk.to_string_lossy()));
    // A thread nobody recorded is not a bridge's to resume.
    let other = bridge.call(json!({ "type": "work/send", "message": { "id": 5, "method": "thread/resume", "params": { "threadId": "dsk-other", "cwd": "/etc" } } })).await;
    assert!(other.get("error").is_some(), "{other}");
    let fork = json!({"type":"work/send","message":{"id":6,"method":"thread/fork","params":{"threadId":"dsk-live"}}});
    let answer = page.call(fork).await;
    assert!(answer.get("error").is_none(), "{answer}");
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["params"]["cwd"], json!(desk.to_string_lossy()));
    reply.send(json!({"id":6,"result":{"thread":{"id":"dsk-child"}}})).unwrap();
    assert_eq!(page.message().await["result"]["thread"]["id"], "dsk-child");
    let resume = json!({"type":"work/send","message":{"id":7,"method":"thread/resume","params":{"threadId":"dsk-child"}}});
    assert!(bridge.call(resume).await.get("error").is_none());
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame["params"]["cwd"], json!(desk.to_string_lossy()));

    std::fs::write(&seal, "ragon_airgapped = \"on\"").unwrap();
    let (_, _, status) = call(&server, get("/api/airgapped?thread=dsk-live")).await;
    assert_eq!(serde_json::from_str::<Value>(&status).unwrap()["level"], "on");
    std::fs::remove_file(&seal).unwrap();
    let other_folder = scratch.dir.join("replacement");
    std::fs::create_dir(&other_folder).unwrap();
    for (codex_cfg, chat_cfg) in [
        ("", format!("[chat]\ndesk_folder = '{}'\n", desk.display())),
        ("[features]\ndesk_work = true\n", String::new()),
        ("[features]\ndesk_work = true\n", format!("[chat]\ndesk_folder = '{}'\n", other_folder.display())),
    ] {
        std::fs::write(server.config.codex_home.join("config.toml"), codex_cfg).unwrap();
        std::fs::write(&config_file, chat_cfg).unwrap();
        for method in ["turn/start","thread/resume","thread/fork"] {
            let client = if method == "thread/fork" { &mut page } else { &mut bridge };
            let refused = client.call(json!({"type":"work/send","message":{"id":8,"method":method,"params":{"threadId":"dsk-child"}}})).await;
            assert!(refused.get("error").is_some(), "{method} {refused}");
        }
        assert!(tokio::time::timeout(Duration::from_millis(100), app_server.recv()).await.is_err());
    }
    std::fs::write(server.config.codex_home.join("config.toml"), "[features]\ndesk_work = true\n").unwrap();
    std::fs::write(&config_file, format!("[chat]\ndesk_folder = '{}'\n", desk.display())).unwrap();
    bridge.call(start(9)).await;
    let (_, reply) = next_frame(&mut app_server).await;
    let reg = server.config.codex_home.join("desk-phone/threads.json");
    std::fs::write(reg, b"invalid").unwrap();
    reply.send(json!({"id":9,"result":{"thread":{"id":"unrecorded"}}})).unwrap();
    let denied = bridge.message().await;
    assert!(denied.get("error").is_some() && denied.get("result").is_none(), "{denied}");
    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}

/// Night Shift from a phone: the repositories a task may go to (a checkout already queued in),
/// queueing through `ragon night add` there and nowhere else, the queue, and the reports after a name.
#[tokio::test]
#[cfg_attr(not(unix), ignore = "its stand-in programs are /bin/sh scripts")]
async fn night_shift_is_queued_and_read_for_a_phone_bridge() {
    let scratch = scratch("night");
    let mut config = config(&scratch.dir, 3100, Vec::new());
    let repo = scratch.dir.join("app");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let ragon = scratch.dir.join("ragon-night");
    std::fs::write(&ragon, "#!/bin/sh\n[ \"$1 $2\" = \"night add\" ] || exit 9\necho \"Queued 20151021-1300-abc on branch night/20151021-1300-abc, from 0123456789.\"\necho \"cwd $(pwd) task $3\"\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&ragon, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    config.launch.ragon = ragon;
    let night = config.codex_home.join("night");
    std::fs::create_dir_all(night.join("tasks")).unwrap();
    std::fs::create_dir_all(night.join("reports")).unwrap();
    std::fs::write(night.join("tasks/old.json"), json!({ "id": "old", "repo": repo.canonicalize().unwrap(), "status": "queued", "task": "Earlier task" }).to_string()).unwrap();
    std::fs::write(night.join("reports/2015-10-21.md"), "# Night Shift, 2015-10-21\n\n## app\n\n- old: done").unwrap();
    let server = Server::new(config).unwrap();
    let cookie = sign_in(&server).await;
    let get = |uri: &str| request("GET", uri).header(header::COOKIE, &cookie).body(Body::empty()).unwrap();
    let post = |body: Value| request("POST", "/api/night/add").header(header::ORIGIN, ORIGIN).header(header::COOKIE, &cookie).body(Body::from(body.to_string())).unwrap();
    let (_, _, body) = call(&server, get("/api/night/repos")).await;
    let repos: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(repos["repos"][0]["name"], "app", "{body}");
    let path = repos["repos"][0]["path"].as_str().unwrap().to_string();
    let (status, _, body) = call(&server, post(json!({ "repo": path, "task": "Fix the parser" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let added: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(added["queued"], true, "{body}");
    assert!(added["lines"][1].as_str().unwrap().ends_with("task Fix the parser"), "{body}");
    // Anywhere else is refused.
    assert_eq!(call(&server, post(json!({ "repo": "/etc", "task": "x" }))).await.0, StatusCode::FORBIDDEN);
    let (_, _, body) = call(&server, get("/api/night/status")).await;
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["tasks"][0]["task"], "Earlier task");
    let (_, _, body) = call(&server, get("/api/night/reports?after=2015-10-20.md")).await;
    let reports: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(reports["latest"], "2015-10-21.md");
    assert!(reports["reports"][0]["text"].as_str().unwrap().contains("old: done"));
    let (_, _, body) = call(&server, get("/api/night/reports?after=2015-10-21.md")).await;
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["reports"], json!([]));
}

/// The stand-in app-server: one WebSocket connection on the Unix socket (loopback on Windows),
/// its frames handed to the test.
async fn fake_app_server(socket: &Path) -> tokio::sync::mpsc::UnboundedReceiver<(Value, tokio::sync::mpsc::UnboundedSender<Value>)> {
    let listener = ragon_web_server::app_server::TestListener::bind(socket).unwrap();
    let (frames, received) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok(stream) = listener.accept().await {
            let frames = frames.clone();
            tokio::spawn(async move {
                let websocket = tokio_tungstenite::accept_async(stream).await.unwrap();
                let (mut sink, mut stream) = websocket.split();
                let (reply, mut replies) = tokio::sync::mpsc::unbounded_channel::<Value>();
                tokio::spawn(async move {
                    while let Some(value) = replies.recv().await {
                        // Null: the app-server goes away.
                        if value.is_null() {
                            let _ = sink.close().await;
                            break;
                        }
                        if sink.send(Message::Text(value.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                });
                while let Some(Ok(Message::Text(text))) = stream.next().await {
                    let _ = frames.send((serde_json::from_str::<Value>(text.as_str()).unwrap(), reply.clone()));
                }
            });
        }
    });
    received
}

struct Browser {
    sink: futures::stream::SplitSink<tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>, Message>,
    stream: futures::stream::SplitStream<tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>>,
    next: u64,
}

impl Browser {
    async fn call(&mut self, message: Value) -> Value {
        self.next += 1;
        let call = self.next;
        self.sink.send(Message::Text(json!({ "call": call, "message": message }).to_string().into())).await.unwrap();
        loop {
            let frame = self.frame().await;
            if frame.get("answer") == Some(&json!(call)) {
                return frame;
            }
        }
    }

    async fn frame(&mut self) -> Value {
        let frame = tokio::time::timeout(Duration::from_secs(10), self.stream.next()).await.unwrap().unwrap().unwrap();
        serde_json::from_str(frame.into_text().unwrap().as_str()).unwrap()
    }

    /// The next `work://message` event.
    async fn message(&mut self) -> Value {
        loop {
            let frame = self.frame().await;
            if frame.pointer("/event/channel") == Some(&json!("work://message")) {
                return frame["event"]["payload"].clone();
            }
        }
    }
}

async fn next_frame(
    received: &mut tokio::sync::mpsc::UnboundedReceiver<(Value, tokio::sync::mpsc::UnboundedSender<Value>)>,
) -> (Value, tokio::sync::mpsc::UnboundedSender<Value>) {
    tokio::time::timeout(Duration::from_secs(10), received.recv()).await.unwrap().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_work_open_large_saved_thread_keeps_connection() {
    let scratch = scratch("ws-large-thread");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = config(&scratch.dir, port, Vec::new());
    let mut app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));

    let cookie = sign_in(&server).await;
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut upgrade = format!("ws://127.0.0.1:{port}/ws").into_client_request_with_origin(port);
    upgrade.headers_mut().insert(header::COOKIE, cookie.parse().unwrap());
    // The test client stands in for a browser that can receive the large reply.
    let browser_config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default().max_frame_size(Some(32 * 1024 * 1024));
    let (websocket, _) = tokio_tungstenite::client_async_with_config(upgrade, tcp, Some(browser_config)).await.unwrap();
    let (sink, stream) = websocket.split();
    let mut browser = Browser { sink, stream, next: 0 };
    let started = browser.call(json!({ "type": "work/start" })).await;
    assert_eq!(started["result"]["started"], false, "{started}");

    let read = json!({ "id": 1, "method": "thread/read", "params": { "threadId": "saved", "includeTurns": true } });
    let sent = browser.call(json!({ "type": "work/send", "message": read })).await;
    assert!(sent.get("error").is_none(), "{sent}");
    let (request, reply) = next_frame(&mut app_server).await;
    assert_eq!(request, read);

    // The stand-in sends each reply as a single text frame. This saved command output
    // puts the frame over 16 MiB, near the size reported for the failing chat.
    let output_bytes = 21_610_376;
    reply.send(json!({ "id": 1, "result": { "thread": { "id": "saved", "turns": [{
        "id": "saved-turn", "status": "completed", "items": [{
            "type": "commandExecution", "id": "command", "aggregatedOutput": "x".repeat(output_bytes)
        }]
    }] } } })).unwrap();
    let opened = loop {
        let frame = browser.frame().await;
        let channel = frame.pointer("/event/channel").and_then(Value::as_str);
        assert_ne!(channel, Some("work://exit"), "app-server connection closed while opening the saved chat");
        if channel == Some("work://message") && frame["event"]["payload"]["id"] == 1 {
            break frame;
        }
    };
    let thread = &opened["event"]["payload"]["result"]["thread"];
    assert_eq!(thread["turns"][0]["id"], "saved-turn");
    assert_eq!(thread["turns"][0]["items"][0]["aggregatedOutput"].as_str().map(str::len), Some(output_bytes));

    let next = json!({ "id": 2, "method": "thread/turns/list", "params": { "threadId": "saved", "limit": 1 } });
    let sent = browser.call(json!({ "type": "work/send", "message": next })).await;
    assert!(sent.get("error").is_none(), "{sent}");
    let (request, next_reply) = next_frame(&mut app_server).await;
    assert_eq!(request, next);
    assert!(reply.same_channel(&next_reply), "the follow-up should use the original app-server connection");
    let page = json!({ "id": 2, "result": { "data": [{ "id": "saved-turn" }], "nextCursor": null } });
    next_reply.send(page.clone()).unwrap();
    assert_eq!(browser.message().await, page);

    drop(browser);
    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(not(unix), ignore = "its stand-in programs are /bin/sh scripts")]
async fn a_tab_reaches_the_app_server_through_the_policy_and_ask_threads_get_their_prompt_and_folder() {
    let scratch = scratch("ws");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = config(&scratch.dir, port, Vec::new());
    let mut app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));

    // Without a credential the upgrade is refused.
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut refused = format!("ws://127.0.0.1:{port}/ws").into_client_request_with_origin(port);
    refused.headers_mut().remove(header::COOKIE);
    assert!(tokio_tungstenite::client_async(refused, tcp).await.is_err());

    let cookie = sign_in(&server).await;
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut upgrade = format!("ws://127.0.0.1:{port}/ws").into_client_request_with_origin(port);
    upgrade.headers_mut().insert(header::COOKIE, cookie.parse().unwrap());
    let (websocket, _) = tokio_tungstenite::client_async(upgrade, tcp).await.unwrap();
    let (sink, stream) = websocket.split();
    let mut browser = Browser { sink, stream, next: 0 };

    // Sending before starting is refused; starting connects to the server already listening.
    let early = browser.call(json!({ "type": "work/send", "message": { "id": 0, "method": "thread/list" } })).await;
    assert!(early["error"].as_str().unwrap().contains("not running"));
    let started = browser.call(json!({ "type": "work/start" })).await;
    assert_eq!(started["result"]["started"], false, "{started}");
    // The UI tells Ask threads from projects by this folder, named as their `cwd` will be.
    let ask_root = started["result"]["ask_root"].as_str().unwrap();
    assert_eq!(Path::new(ask_root), server.ask_root().canonicalize().unwrap().as_path(), "{started}");

    // An ordinary request passes; one outside the allow-list never reaches the server.
    let refused = browser.call(json!({ "type": "work/send", "message": { "id": 1, "method": "account/login/start", "params": {} } })).await;
    assert!(refused["error"].as_str().unwrap().contains("account/login/start"));
    browser.call(json!({ "type": "work/send", "message": { "jsonrpc": "2.0", "id": 2, "method": "thread/list", "params": {} } })).await;
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame, json!({ "id": 2, "method": "thread/list", "params": {} }));

    // The phone page asks for whole approvals, and gets the change's files and the wider permissions.
    let hello = json!({ "id": 20, "method": "initialize", "params": { "clientInfo": { "name": "ragon-phone" }, "capabilities": { "experimentalApi": true } } });
    browser.call(json!({ "type": "work/send", "message": hello })).await;
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame, hello);
    let started = json!({ "method": "item/started", "params": { "threadId": "t1", "turnId": "u1", "item": { "type": "fileChange", "id": "i1", "status": "inProgress", "changes": [{ "path": "a.ts" }] } } });
    let approval = json!({ "id": 90, "method": "item/commandExecution/requestApproval", "params": { "threadId": "t1", "turnId": "u1", "itemId": "i2", "command": "ls",
        "additionalPermissions": { "network": { "enabled": true }, "fileSystem": null } } });
    // The newer list of the same change is what the page has to show, also while the request waits.
    let replaced = json!({ "method": "item/fileChange/patchUpdated", "params": { "threadId": "t1", "turnId": "u1", "itemId": "i1", "changes": [{ "path": "a.ts", "kind": { "type": "delete" }, "diff": "" }] } });
    for sent in [started, replaced.clone(), approval, replaced] {
        reply.send(sent.clone()).unwrap();
        assert_eq!(browser.message().await, sent);
    }
    browser.call(json!({ "type": "work/send", "message": { "id": 90, "result": { "decision": "decline" } } })).await;
    assert_eq!(next_frame(&mut app_server).await.0, json!({ "id": 90, "result": { "decision": "decline" } }));

    // An Ask thread: the prompt comes from `ragon prompt show ask --composed`, run in the Ask root;
    // the folder is new, and the UI's cwd, sandbox and instructions are gone.
    let ask = browser
        .call(json!({ "type": "work/send", "message": { "id": 3, "method": "thread/start", "params": {
            "prompt": "ask", "cwd": "/home/user", "sandbox": "danger-full-access", "baseInstructions": "the page's own" } } }))
        .await;
    assert_eq!(ask["result"], Value::Null, "{ask}");
    let (frame, reply) = next_frame(&mut app_server).await;
    let root = server.ask_root().canonicalize().unwrap();
    let params = &frame["params"];
    assert_eq!(params["baseInstructions"], json!(format!("COMPOSED:ask:{}", root.display())));
    assert_eq!(params["sandbox"], "workspace-write");
    let folder = PathBuf::from(params["cwd"].as_str().unwrap());
    assert_eq!(folder.parent().unwrap(), root);
    assert!(params.get("prompt").is_none());
    // The server's answer names the thread, and the folder is named after it.
    reply.send(json!({ "id": 3, "result": { "thread": { "id": "thr-ask-1" } } })).unwrap();
    assert_eq!(browser.message().await["result"]["thread"]["id"], "thr-ask-1");
    assert_eq!(ragon_web_server::ask::folder_of(&root, "thr-ask-1"), Some(folder.clone()));

    // Resumed elsewhere, it stays in its folder.
    browser
        .call(json!({ "type": "work/send", "message": { "id": 4, "method": "thread/resume", "params": { "threadId": "thr-ask-1", "cwd": "/home/user" } } }))
        .await;
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame["params"]["cwd"], json!(folder.to_string_lossy()));

    // An unknown prompt name is refused.
    let unknown = browser
        .call(json!({ "type": "work/send", "message": { "id": 5, "method": "thread/start", "params": { "prompt": "mine" } } }))
        .await;
    assert!(unknown["error"].as_str().unwrap().contains("mine"));

    // An approval the server asked for can be answered once; one it never asked for, never.
    reply.send(json!({ "id": "ap-1", "method": "item/commandExecution/requestApproval", "params": {} })).unwrap();
    assert_eq!(browser.message().await["id"], "ap-1");
    let invented = browser.call(json!({ "type": "work/send", "message": { "id": "ap-2", "result": { "decision": "approved" } } })).await;
    assert!(invented.get("error").is_some());
    let answered = browser.call(json!({ "type": "work/send", "message": { "id": "ap-1", "result": { "decision": "approved" }, "seen": { "method": "item/commandExecution/requestApproval", "params": {}, "item": null } } })).await;
    assert!(answered.get("error").is_none(), "{answered}");
    assert_eq!(next_frame(&mut app_server).await.0["id"], "ap-1");
    let twice = browser.call(json!({ "type": "work/send", "message": { "id": "ap-1", "result": { "decision": "approved" } } })).await;
    assert!(twice.get("error").is_some());

    // A running turn is Night Shift's cue to wait.
    reply.send(json!({ "method": "turn/started", "params": { "threadId": "thr-ask-1" } })).unwrap();
    browser.message().await;
    assert!(server.marker_path().exists());
    reply.send(json!({ "method": "turn/completed", "params": { "threadId": "thr-ask-1" } })).unwrap();
    browser.message().await;
    assert!(!server.marker_path().exists());

    // Something on the protocol channel that is not protocol is reported, not delivered.
    reply.send(json!("a bare string")).unwrap();
    loop {
        let frame = browser.frame().await;
        if frame.pointer("/event/channel") == Some(&json!("work://protocol-error")) {
            break;
        }
    }

    // The air-gap level answers from the shared resolver; the window commands are no-ops.
    let level = browser.call(json!({ "type": "work/airgapped", "thread": "thr-ask-1" })).await;
    assert!(["off", "on"].contains(&level["result"]["level"].as_str().unwrap()), "{level}");
    assert_eq!(browser.call(json!({ "type": "window/close" })).await["result"], Value::Null);
    assert!(browser.call(json!({ "type": "shell/run" })).await.get("error").is_some());

    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}

/// A client request for `/ws` with the server's own Origin and Host.
trait OriginRequest {
    fn into_client_request_with_origin(self, port: u16) -> tokio_tungstenite::tungstenite::handshake::client::Request;
}

impl OriginRequest for String {
    fn into_client_request_with_origin(self, port: u16) -> tokio_tungstenite::tungstenite::handshake::client::Request {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut request = self.into_client_request().unwrap();
        request.headers_mut().insert(header::ORIGIN, format!("http://127.0.0.1:{port}").parse().unwrap());
        request
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watch_device_reads_and_follows_threads_and_changes_nothing() {
    let scratch = scratch("ws-watch");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = config(&scratch.dir, port, Vec::new());
    let _app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));

    let (_, token) = auth::add_device(&server.config.state_dir, "signal-bridge").unwrap();
    assert_eq!(auth::set_scope(&server.config.state_dir, "signal-bridge", auth::Scope::Watch).unwrap().len(), 1);
    let cookie = format!("{}={token}", auth::DEVICE_COOKIE);

    // The routes that start or feed work answer 403 (SYNC §5.1, O4).
    let folder = scratch.dir.display().to_string();
    for (uri, body) in [
        ("/api/night/add", json!({ "repo": folder, "task": "Fix the parser" })),
        ("/api/docs/add", json!({ "collection": "notes", "folder": folder })),
        ("/api/upload?kind=file&name=a.txt", json!("text")),
    ] {
        let post = Request::builder()
            .method("POST")
            .uri(uri)
            .header(header::HOST, format!("127.0.0.1:{port}"))
            .header(header::ORIGIN, format!("http://127.0.0.1:{port}"))
            .header(header::COOKIE, &cookie)
            .body(Body::from(body.to_string()))
            .unwrap();
        assert_eq!(call(&server, post).await.0, StatusCode::FORBIDDEN, "{uri}");
    }

    // The open tab's reading and following (a paired browser's watch scope on the socket) went
    // with the browser device: only a Signal bridge's cookie opens `/ws` now, and a bridge's tab
    // is held to the bridge's limits, so that part is covered by `relay::watch_message`'s tests.
    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}

/// GR-9 end to end: a session signed in with `profile=answers` is held to the profile on the real
/// websocket (relay.rs applies it to real traffic, not only to the Policy stub) and opens no HTTP route.
#[tokio::test(flavor = "multi_thread")]
async fn an_answers_only_session_is_held_to_its_profile_on_the_real_websocket() {
    // Its folder asks for `on` below, and a level in the environment comes before the folder's.
    let _env = AIRGAP_ENV.lock().await;
    let scratch = scratch("ws-answers");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = config(&scratch.dir, port, Vec::new());
    let mut app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));

    let cookie = ragon_web_server::ask_client::sign_in_answers(&server.config.state_dir, port).await.unwrap();
    // No HTTP route opens for it.
    for uri in ["/", "/api/threads/files", "/api/night/status", "/api/airgapped"] {
        let get = Request::builder().uri(uri).header(header::HOST, format!("127.0.0.1:{port}")).header(header::COOKIE, &cookie).body(Body::empty()).unwrap();
        let status = call(&server, get).await.0;
        assert!(status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN || status == StatusCode::SEE_OTHER, "{uri}: {status}");
    }

    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut upgrade = format!("ws://127.0.0.1:{port}/ws").into_client_request_with_origin(port);
    upgrade.headers_mut().insert(header::COOKIE, cookie.parse().unwrap());
    let (websocket, _) = tokio_tungstenite::client_async(upgrade, tcp).await.unwrap();
    let (sink, stream) = websocket.split();
    let mut browser = Browser { sink, stream, next: 0 };
    let started = browser.call(json!({ "type": "work/start" })).await;
    assert!(started.get("error").is_none(), "{started}");

    // What the profile does not name is refused and never reaches the app-server.
    for (id, (method, params)) in [
        ("thread/resume", json!({ "threadId": "ask-1" })),
        ("thread/list", json!({})),
        ("command/exec", json!({ "command": ["cat", "/etc/passwd"] })),
        ("fs/readFile", json!({ "path": "/etc/passwd" })),
        ("thread/shellCommand", json!({ "threadId": "ask-1", "command": "id" })),
        ("turn/start", json!({ "threadId": "ask-1", "input": [{ "type": "text", "text": "x", "text_elements": [] }] })),
        ("thread/start", json!({ "prompt": "chat-work", "cwd": "/" })),
    ]
    .into_iter()
    .enumerate()
    {
        let refused = browser.call(json!({ "type": "work/send", "message": { "id": 20 + id, "method": method, "params": params } })).await;
        assert!(refused.get("error").is_some(), "{method}: {refused}");
    }
    let approval = browser.call(json!({ "type": "work/send", "message": { "id": 0, "result": { "decision": "accept" } } })).await;
    assert!(approval.get("error").is_some(), "{approval}");
    assert!(tokio::time::timeout(Duration::from_millis(500), app_server.recv()).await.is_err(), "nothing reached the app-server");

    // What it may send is rebuilt: its own folder, read-only, no approvals, whatever it asked.
    let start = json!({ "type": "work/send", "message": { "id": 40, "method": "thread/start", "params": {
        "prompt": "ask", "cwd": "/", "sandbox": "danger-full-access", "approvalPolicy": "on-request" } } });
    let started = browser.call(start).await;
    assert_eq!(started["result"], Value::Null, "{started}");
    let (frame, reply) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "thread/start", "{frame}");
    assert_eq!(frame["params"]["sandbox"], "read-only", "{frame}");
    assert_eq!(frame["params"]["approvalPolicy"], "never", "{frame}");
    assert!(frame["params"]["cwd"].as_str().is_some_and(|cwd| cwd.rsplit(['/', '\\']).next().unwrap().starts_with("answers-")), "{frame}");

    reply.send(json!({"id":40,"result":{"thread":{"id":"created-thread"}}})).unwrap();
    assert_eq!(browser.message().await["id"], 40);
    let name = json!({"type":"work/send","message":{"method":"thread/name/set","id":41,
        "params":{"threadId":"created-thread","name":"Question"}}});
    let named = browser.call(name.clone()).await;
    assert!(named.get("error").is_none(), "{named}");
    assert_eq!(next_frame(&mut app_server).await.0["method"], "thread/name/set");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let search = server.config.launch.ragon.with_file_name("ragon-search");
        std::fs::write(&search, "#!/bin/sh\nprintf '%s' '{\"results\":[{\"title\":\"Fixture\"}]}'\n").unwrap();
        std::fs::set_permissions(&search, std::fs::Permissions::from_mode(0o700)).unwrap();
        reply.send(json!({"method":"turn/started","params":{"threadId":"created-thread","turn":{"id":"live"}}})).unwrap();
        let invoke = |id| json!({"method":"item/tool/call","id":id,"params":{
            "tool":"ragon_search","threadId":"created-thread","turnId":"live","arguments":{"query":"question"}
        }});
        reply.send(invoke(501)).unwrap();
        let (found, _) = next_frame(&mut app_server).await;
        assert_eq!(found["result"]["success"], true);
        let cwd = Path::new(frame["params"]["cwd"].as_str().unwrap());
        std::fs::write(cwd.join("dreamference.toml"), "ragon_airgapped = 'on'\n").unwrap();
        reply.send(invoke(502)).unwrap();
        let (closed, _) = next_frame(&mut app_server).await;
        assert_eq!(closed["result"]["success"], false);
        assert!(closed["result"]["contentItems"].as_array().unwrap().is_empty());
    }
    let other_cookie = ragon_web_server::ask_client::sign_in_answers(&server.config.state_dir, port).await.unwrap();
    let tcp = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).await.unwrap();
    let mut request = format!("ws://localhost:{port}/ws").into_client_request_with_origin(port);
    request.headers_mut().insert(header::COOKIE, other_cookie.parse().unwrap());
    request.headers_mut().insert(header::HOST, format!("{}:{port}", std::net::Ipv4Addr::LOCALHOST).parse().unwrap());
    let (ws, _) = tokio_tungstenite::client_async(request, tcp).await.unwrap();
    let (sink, stream) = ws.split();
    let mut other = Browser {sink, stream, next:0};
    assert!(other.call(json!({"type":"work/start"})).await.get("error").is_none());
    assert!(other.call(name).await.get("error").is_some());
    assert!(tokio::time::timeout(Duration::from_millis(100), app_server.recv()).await.is_err());

    // Over 64 KiB, the link's cap, the socket closes and nothing is forwarded.
    let long = json!({"call":900,"message":{"type":"work/send","message":{"method":"thread/start","id":77,"params":{"prompt":"ask","name":"x".repeat(70 << 10)}}}});
    let _ = other.sink.send(Message::text(long.to_string())).await;
    let ended = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(Ok(frame)) = other.stream.next().await {
            if frame.is_close() {
                break;
            }
        }
    });
    assert!(ended.await.is_ok(), "an oversized message ends the link");
    assert!(tokio::time::timeout(Duration::from_millis(100), app_server.recv()).await.is_err());

    // The open socket ends with its session, which 128 newer ones push out.
    for _ in 0..128 {
        ragon_web_server::ask_client::sign_in_answers(&server.config.state_dir, port).await.unwrap();
    }
    let _ = browser.sink.send(Message::text(json!({ "call": 901, "message": { "type": "work/start" } }).to_string())).await;
    let told = async {
        while let Some(Ok(frame)) = browser.stream.next().await {
            if let Message::Text(text) = &frame
                && let Ok(answer) = serde_json::from_str::<Value>(text)
                && answer["answer"] == 901
            {
                return Some(answer);
            }
        }
        None
    };
    // Told so, or closed already by the look at an idle socket.
    let told = tokio::time::timeout(Duration::from_secs(10), told).await.expect("the socket ends");
    assert!(told.as_ref().is_none_or(|answer| answer.get("error").is_some()), "{told:?}");

    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}

/// The Signal bridge's way to the same link (GR-9): its own credential opens `/ws/answers`, held to
/// the profile although it opens more on `/ws`; nobody else's does, nor any from the internet.
#[tokio::test(flavor = "multi_thread")]
async fn a_bridges_device_opens_an_answers_only_socket_on_a_path_of_its_own() {
    let scratch = scratch("ws-answers-device");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = config(&scratch.dir, port, Vec::new());
    let mut app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));
    let open = async |port: u16, path: &str, cookie: String| {
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let mut upgrade = format!("ws://127.0.0.1:{port}{path}").into_client_request_with_origin(port);
        upgrade.headers_mut().insert(header::COOKIE, cookie.parse().unwrap());
        match tokio_tungstenite::client_async(upgrade, tcp).await {
            Ok((websocket, _)) => {
                let (sink, stream) = websocket.split();
                Ok(Browser { sink, stream, next: 0 })
            }
            Err(tokio_tungstenite::tungstenite::Error::Http(response)) => Err(response.status().as_u16()),
            Err(err) => panic!("{err}"),
        }
    };
    let (id, token) = auth::add_device(&server.config.state_dir, "signal-bridge").unwrap();
    let device = format!("{}={token}", auth::DEVICE_COOKIE);
    let send = |id: u32, method: &str, params: Value| json!({ "type": "work/send", "message": { "id": id, "method": method, "params": params } });

    // On its own socket the bridge may list threads; here the same credential may not.
    let mut own = open(port, "/ws", device.clone()).await.unwrap();
    assert!(own.call(json!({ "type": "work/start" })).await.get("error").is_none());
    let turns = send(1, "thread/turns/list", json!({ "threadId": "ask-1" }));
    let mut answers = open(port, "/ws/answers", device.clone()).await.unwrap();
    assert!(answers.call(json!({ "type": "work/start" })).await.get("error").is_none());
    let refused = answers.call(turns).await;
    assert!(refused["error"].as_str().is_some_and(|error| error.contains("answers-only")), "{refused}");
    let approval = answers.call(json!({ "type": "work/send", "message": { "id": 0, "result": { "decision": "accept" } } })).await;
    assert!(approval.get("error").is_some(), "{approval}");
    let started = answers.call(send(2, "thread/start", json!({ "prompt": "ask", "cwd": "/", "sandbox": "danger-full-access" }))).await;
    assert!(started.get("error").is_none(), "{started}");
    let (frame, _) = next_frame(&mut app_server).await;
    assert_eq!(frame["method"], "thread/start", "{frame}");
    assert_eq!(frame["params"]["sandbox"], "read-only", "{frame}");
    assert_eq!(frame["params"]["approvalPolicy"], "never", "{frame}");
    assert!(frame["params"]["cwd"].as_str().is_some_and(|cwd| cwd.rsplit(['/', '\\']).next().unwrap().starts_with("answers-")), "{frame}");

    // A device that is no longer paired loses the open socket's use at once.
    assert_eq!(auth::revoke_device(&server.config.state_dir, &id).unwrap().len(), 1);
    let revoked = answers.call(send(3, "thread/start", json!({ "prompt": "ask" }))).await;
    assert!(revoked.get("error").is_some(), "{revoked}");

    assert_eq!(open(port, "/ws/answers", sign_in(&server).await).await.err(), Some(403), "the owner's own session has /ws");
    assert_eq!(open(port, "/ws/answers", device).await.err(), Some(401), "a device that is not paired");

    // Never from the internet, whatever the credential.
    let (_, token) = auth::add_device(&server.config.state_dir, "signal-bridge").unwrap();
    let device = format!("{}={token}", auth::DEVICE_COOKIE);
    let outside = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let outside_port = outside.local_addr().unwrap().port();
    let from_public = server::router(server.clone()).layer(axum::Extension(ragon_web_server::public::FromPublic));
    let public = tokio::spawn(async move { axum::serve(outside, from_public).await });
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", outside_port)).await.unwrap();
    let mut upgrade = format!("ws://127.0.0.1:{port}/ws/answers").into_client_request_with_origin(port);
    upgrade.headers_mut().insert(header::COOKIE, device.parse().unwrap());
    match tokio_tungstenite::client_async(upgrade, tcp).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => assert_eq!(response.status().as_u16(), 404),
        other => panic!("{other:?}"),
    }
    public.abort();
    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}

/// An answers-only link behind an internet session is held to both at once: the profile refuses
/// what it does not name, and the socket closes when the session is found ended.
#[tokio::test(flavor = "multi_thread")]
async fn an_answers_only_socket_of_an_internet_session_is_held_to_both() {
    let scratch = scratch("ws-answers-public");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = config(&scratch.dir, port, Vec::new());
    let mut app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    let live = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (held, session) = (server.clone(), live.clone());
    let router = axum::Router::new().route(
        "/ws",
        axum::routing::get(move |upgrade: axum::extract::ws::WebSocketUpgrade| async move {
            let check = session.clone();
            let public = ragon_web_server::public::PublicSocket {
                message_max: 1 << 20,
                check: Arc::new(move || {
                    let live = check.load(std::sync::atomic::Ordering::SeqCst);
                    Box::pin(async move { live })
                }),
                ended: Box::pin(std::future::pending()),
                session_gone: Arc::new(|| true),
                turns: Arc::new(FreeTurns),
            };
            upgrade.on_upgrade(move |socket| ragon_web_server::relay::run_tab_held(socket, held, None, None, true, true, false, Some(public), false, false))
        }),
    );
    let serving = tokio::spawn(async move { axum::serve(listener, router).await });

    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let upgrade = format!("ws://127.0.0.1:{port}/ws").into_client_request_with_origin(port);
    let (websocket, _) = tokio_tungstenite::client_async(upgrade, tcp).await.unwrap();
    let (sink, stream) = websocket.split();
    let mut browser = Browser { sink, stream, next: 0 };
    assert!(browser.call(json!({ "type": "work/start" })).await.get("error").is_none());
    let exec = json!({ "type": "work/send", "message": { "id": 7, "method": "command/exec", "params": { "command": ["id"] } } });
    let refused = browser.call(exec).await;
    assert!(refused["error"].as_str().is_some_and(|error| error.contains("answers-only")), "{refused}");
    let start = json!({ "type": "work/send", "message": { "id": 8, "method": "thread/start", "params": { "prompt": "ask" } } });
    assert!(browser.call(start).await.get("error").is_none());
    assert_eq!(next_frame(&mut app_server).await.0["params"]["sandbox"], "read-only");

    live.store(false, std::sync::atomic::Ordering::SeqCst);
    let late = json!({ "call": 99, "message": { "type": "work/send", "message": { "id": 9, "method": "thread/start", "params": { "prompt": "ask" } } } });
    browser.sink.send(Message::text(late.to_string())).await.unwrap();
    let closed = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(Ok(frame)) = browser.stream.next().await {
            if let Message::Close(frame) = frame {
                return frame.map(|frame| frame.reason.to_string());
            }
        }
        None
    })
    .await
    .expect("the socket closes");
    assert_eq!(closed.as_deref(), Some("session ended"));
    assert!(tokio::time::timeout(Duration::from_millis(200), app_server.recv()).await.is_err(), "nothing passed after the session ended");
    serving.abort();
}

/// Every route that takes a request other than a read, as `(method, route, a URI it answers)`; `ANY`
/// stands for a route that takes every method. A new route of the kind fails the test below until
/// it is listed here, and so is decided for a `watch` device.
const ROUTES_THAT_CHANGE: &[(&str, &str, &str)] = &[
    ("POST", "/api/upload", "/api/upload?kind=file&name=a.txt"),
    ("POST", "/api/auth/login", "/api/auth/login"),
    ("POST", "/api/auth/refresh", "/api/auth/refresh"),
    ("POST", "/api/auth/session", "/api/auth/session"),
    ("DELETE", "/api/auth/session", "/api/auth/session"),
    ("POST", "/api/auth/device", "/api/auth/device"),
    ("POST", "/api/auth/authorize", "/api/auth/authorize"),
    ("POST", "/api/auth/invite/open", "/api/auth/invite/open"),
    ("POST", "/api/auth/invite/redeem", "/api/auth/invite/redeem"),
    ("POST", "/auth/enterprise/start", "/auth/enterprise/start"),
    ("POST", "/auth/enterprise/session", "/auth/enterprise/session"),
    ("POST", "/auth/enterprise/first", "/auth/enterprise/first"),
    ("POST", "/auth/enterprise/home/start", "/auth/enterprise/home/start"),
    ("POST", "/auth/enterprise/home/session", "/auth/enterprise/home/session"),
    ("POST", "/api/transcribe", "/api/transcribe"),
    ("POST", "/api/docs/{action}", "/api/docs/add"),
    ("POST", "/api/night/add", "/api/night/add"),
    ("POST", "/api/projects/folder", "/api/projects/folder"),
    ("DELETE", "/api/projects/folder", "/api/projects/folder?folder=/tmp"),
    ("POST", "/api/projects/file", "/api/projects/file?folder=/tmp&path=a.txt"),
    ("POST", "/api/phone/cloud-task", "/api/phone/cloud-task"),
    ("POST", "/api/phone/push", "/api/phone/push"),
    ("DELETE", "/api/phone/push", "/api/phone/push"),
    ("POST", "/api/bridge/conversation", "/api/bridge/conversation"),
    ("POST", "/api/views/{command}", "/api/views/say"),
    ("POST", "/api/telegram/check", "/api/telegram/check"),
    ("POST", "/api/telegram/launch-pair", "/api/telegram/launch-pair"),
    ("POST", "/api/telegram/pending-pairs/approve", "/api/telegram/pending-pairs/approve"),
    ("POST", "/api/telegram/pending-pairs/decline", "/api/telegram/pending-pairs/decline"),
    ("ANY", "/forge", "/forge"),
    ("ANY", "/forge/", "/forge/"),
    ("ANY", "/forge/{*path}", "/forge/user/logout"),
    ("ANY", "/oauth/token", "/oauth/token"),
    ("ANY", "/oauth/revoke", "/oauth/revoke"),
    ("ANY", "/ragon/v1/{*path}", "/ragon/v1/users/me/keys"),
    ("ANY", "/api/admin/{*rest}", "/api/admin/run"),
    ("ANY", "/api/automations", "/api/automations"),
    ("ANY", "/api/automations/{*rest}", "/api/automations/daily/run"),
    ("ANY", "/api/monitor/notices", "/api/monitor/notices"),
    ("POST", "/api/sync/pair", "/api/sync/pair"),
    ("PUT", "/api/sync/rollouts/{rollout}", "/api/sync/rollouts/01501d9e-35a4-7942-99ae-c3151dc137cc?offset=0"),
    ("POST", "/api/sync/threads/{thread}/meta", "/api/sync/threads/01501d9e-35a4-7942-99ae-c3151dc137cc/meta"),
    ("POST", "/api/sync/threads/{thread}/delete", "/api/sync/threads/01501d9e-35a4-7942-99ae-c3151dc137cc/delete"),
    ("POST", "/api/sync/threads/{thread}/withdraw", "/api/sync/threads/01501d9e-35a4-7942-99ae-c3151dc137cc/withdraw"),
    ("POST", "/api/sync/forget", "/api/sync/forget"),
    ("POST", "/api/sync/host", "/api/sync/host"),
    ("POST", "/api/sync/commands", "/api/sync/commands"),
    ("POST", "/api/repos/open", "/api/repos/open"),
    ("POST", "/api/repos/off", "/api/repos/off"),
    ("POST", "/api/repos/commit", "/api/repos/commit"),
    ("POST", "/api/repos/push", "/api/repos/push"),
    ("POST", "/api/repos/update", "/api/repos/update"),
    ("POST", "/api/repos/merge", "/api/repos/merge"),
    ("POST", "/api/repos/pr", "/api/repos/pr"),
    ("POST", "/api/repos/main", "/api/repos/main"),
    ("POST", "/api/repos/budget", "/api/repos/budget"),
    ("POST", "/api/repos/access", "/api/repos/access"),
    ("POST", "/api/emergency/restart", "/api/emergency/restart"),
    ("POST", "/api/emergency/promote", "/api/emergency/promote"),
];

/// The `(method, route)` pairs other than reads in the router's tables, read from their source:
/// `router()` in server.rs and the `routes()` it merges.
fn routes_that_change_in_the_source() -> std::collections::BTreeSet<(String, String)> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = std::collections::BTreeSet::new();
    for (file, table) in [("server.rs", "pub fn router("), ("admin/mod.rs", "pub fn routes("), ("admin/emergency.rs", "pub fn routes("), ("sync_hub.rs", "pub fn routes("), ("chat_repos.rs", "pub fn routes("), ("enterprise.rs", "pub fn routes("), ("invite.rs", "pub fn routes("), ("views.rs", "pub fn routes(")] {
        let source = std::fs::read_to_string(src.join(file)).unwrap().replace("\r\n", "\n");
        let start = source.find(table).unwrap_or_else(|| panic!("{file}: no {table}"));
        let body = &source[start..start + source[start..].find("\n}\n").unwrap()];
        if file == "server.rs" {
            let merged: Vec<&str> = body.match_indices(".merge(").map(|(at, _)| &body[at..at + body[at..].find('\n').unwrap()]).collect();
            assert_eq!(merged, [".merge(crate::enterprise::routes())", ".merge(crate::invite::routes())", ".merge(crate::admin::routes())", ".merge(crate::admin::emergency::routes())", ".merge(crate::sync_hub::routes())", ".merge(crate::chat_repos::routes())", ".merge(crate::views::routes())"], "a new table must be read here too");
            assert!(!body.contains(".nest("), "a nested router must be read here too");
        }
        let mut rest = body;
        while let Some(at) = rest.find(".route(") {
            rest = &rest[at + ".route(".len()..];
            let mut depth = 1;
            let end = rest
                .char_indices()
                .find(|&(_, c)| {
                    depth += match c {
                        '(' => 1,
                        ')' => -1,
                        _ => 0,
                    };
                    depth == 0
                })
                .unwrap()
                .0;
            let call = &rest[..end];
            let path = call.split('"').nth(1).unwrap().to_string();
            for (word, method) in [("post(", "POST"), ("put(", "PUT"), ("delete(", "DELETE"), ("patch(", "PATCH"), ("options(", "OPTIONS"), ("any(", "ANY")] {
                let named = call.match_indices(word).any(|(at, _)| !call[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_'));
                if named {
                    found.insert((method.to_string(), path.clone()));
                }
            }
        }
    }
    found
}

/// A `watch` device (SYNC §5.1, O4) is refused at the router on every request but a read, on every
/// route that takes one and on a path that does not exist. The Mini App's launch check passes.
/// Monitor notices have their own Bearer check and refuse watch cookies with 401.
/// A `control` device and a sync agent's secret are not touched by this guard.
#[tokio::test]
async fn a_watch_device_is_refused_everything_but_a_read_at_the_router() {
    let listed: std::collections::BTreeSet<(String, String)> =
        ROUTES_THAT_CHANGE.iter().map(|(method, route, _)| (method.to_string(), route.to_string())).collect();
    assert_eq!(routes_that_change_in_the_source(), listed, "list a new route in ROUTES_THAT_CHANGE and decide it for a watch device");
    assert_eq!(server::WATCH_MAY_SEND, ["/api/telegram/check"]);

    let scratch = scratch("watch-router");
    let config = config(&scratch.dir, 3100, Vec::new());
    let chat = config.codex_home.join("chat");
    std::fs::create_dir_all(&chat).unwrap();
    std::fs::write(chat.join("telegram.json"), r#"{"token":"7:tok","consented":1,"users":[42]}"#).unwrap();
    let server = Server::new(config).unwrap();
    let (_, watch) = auth::add_device(&server.config.state_dir, "signal-bridge").unwrap();
    auth::set_scope(&server.config.state_dir, "signal-bridge", auth::Scope::Watch).unwrap();
    let watch = format!("{}={watch}", auth::DEVICE_COOKIE);
    let (_, control) = auth::add_device(&server.config.state_dir, "signal-work").unwrap();
    let control = format!("{}={control}", auth::DEVICE_COOKIE);
    let refused = json!({ "error": "This device may watch threads only." });
    let send = |method: &str, uri: &str, cookie: &str| {
        request(method, uri)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .unwrap()
    };

    let mut sent = 0;
    for (method, _, uri) in ROUTES_THAT_CHANGE.iter().copied().chain([("POST", "", "/no-such-route"), ("DELETE", "", "/api/night/status")]) {
        let methods: &[&str] = if method == "ANY" { &["POST", "PUT", "DELETE", "PATCH"] } else { &[method] };
        for method in methods {
            let (status, _, body) = call(&server, send(method, uri, &watch)).await;
            if server::WATCH_MAY_SEND.contains(&uri) {
                assert_eq!(status, StatusCode::OK, "{method} {uri}: {body}");
                continue;
            }
            if uri == "/api/monitor/notices" {
                assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}: {body}");
                continue;
            }
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}: {body}");
            assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), refused, "{method} {uri}");
            sent += 1;
        }
    }
    assert!(sent > ROUTES_THAT_CHANGE.len());

    // Reads pass, and so does the launch check, which answers for a watch device's Mini App.
    let (status, _, _) = call(&server, request("GET", "/api/night/status").header(header::COOKIE, &watch).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let check = request("POST", "/api/telegram/check")
        .header(header::ORIGIN, ORIGIN)
        .header(header::COOKIE, &watch)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "initData": telegram_launch("7:tok", 42, now) }).to_string()))
        .unwrap();
    let (status, _, body) = call(&server, check).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["ok"], true, "{body}");

    // A control device and a sync agent's secret are passed on to the route.
    let (_, _, body) = call(&server, send("POST", "/api/repos/budget", &control)).await;
    assert!(!body.contains("may watch threads only"), "{body}");
    let (sync_id, secret) = auth::add_device_of(&server.config.state_dir, "laptop-sync", auth::DeviceKind::Sync).unwrap();
    auth::set_scope(&server.config.state_dir, &sync_id, auth::Scope::Watch).unwrap();
    let upload = request("PUT", "/api/sync/rollouts/01501d9e-35a4-7942-99ae-c3151dc137cc?offset=0")
        .header(header::ORIGIN, ORIGIN)
        .header(header::AUTHORIZATION, format!("Bearer {secret}"))
        .body(Body::from("{}\n"))
        .unwrap();
    let (_, _, body) = call(&server, upload).await;
    assert!(!body.contains("may watch threads only"), "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_tab_lets_go_of_the_server() {
    let scratch = scratch("ws-closed");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = config(&scratch.dir, port, Vec::new());
    let _app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let before = Arc::strong_count(&server);

    let (_, token) = auth::add_device(&server.config.state_dir, "signal-bridge").unwrap();
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut upgrade = format!("ws://127.0.0.1:{port}/ws").into_client_request_with_origin(port);
    upgrade.headers_mut().insert(header::COOKIE, format!("{}={token}", auth::DEVICE_COOKIE).parse().unwrap());
    let (websocket, _) = tokio_tungstenite::client_async(upgrade, tcp).await.unwrap();
    let (mut sink, stream) = websocket.split();
    sink.send(Message::Close(None)).await.unwrap();
    drop((sink, stream));

    // The tab's task ends with its socket: nothing of it is left holding the server.
    let mut left = Arc::strong_count(&server);
    for _ in 0..100 {
        if left == before {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        left = Arc::strong_count(&server);
    }
    assert_eq!(left, before);

    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_narrowed_or_revoked_with_its_tab_open_is_held_to_it_on_the_next_message() {
    let scratch = scratch("ws-revoke");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = config(&scratch.dir, port, Vec::new());
    let mut app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));

    let state = server.config.state_dir.clone();
    let (_, token) = auth::add_device(&state, "signal-bridge").unwrap();
    let cookie = format!("{}={token}", auth::DEVICE_COOKIE);
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut upgrade = format!("ws://127.0.0.1:{port}/ws").into_client_request_with_origin(port);
    upgrade.headers_mut().insert(header::COOKIE, cookie.parse().unwrap());
    let (websocket, _) = tokio_tungstenite::client_async(upgrade, tcp).await.unwrap();
    let (sink, stream) = websocket.split();
    let mut browser = Browser { sink, stream, next: 0 };
    let started = browser.call(json!({ "type": "work/start" })).await;
    assert!(started.get("error").is_none(), "{started}");
    let turn = |id: u64| json!({ "type": "work/send", "message": { "id": id, "method": "turn/start", "params": { "threadId": "thr-1", "input": [] } } });
    let sent = browser.call(turn(1)).await;
    assert!(sent.get("error").is_none(), "{sent}");
    assert_eq!(next_frame(&mut app_server).await.0["method"], "turn/start");

    // Narrowed to watch: the open tab may no longer start work (SYNC §5.1, O4).
    auth::set_scope(&state, "signal-bridge", auth::Scope::Watch).unwrap();
    let refused = browser.call(turn(2)).await;
    assert!(refused["error"].as_str().is_some_and(|e| e.contains("watch")), "{refused}");

    // Revoked: the open tab is refused and closed, as its next request over HTTP would be.
    auth::set_scope(&state, "signal-bridge", auth::Scope::Control).unwrap();
    auth::revoke_device(&state, "signal-bridge").unwrap();
    let revoked = browser.call(turn(3)).await;
    assert!(revoked["error"].as_str().is_some_and(|e| e.contains("revoked")), "{revoked}");
    assert!(tokio::time::timeout(Duration::from_millis(500), app_server.recv()).await.is_err());
    let mut closed = tokio::time::timeout(Duration::from_secs(10), browser.stream.next()).await.unwrap();
    // The end of the tab's link to the app-server may be told before the close, and nothing else.
    if let Some(Ok(Message::Text(text))) = &closed
        && serde_json::from_str::<Value>(text.as_str()).unwrap() == json!({ "event": { "channel": "work://exit", "payload": null } })
    {
        closed = tokio::time::timeout(Duration::from_secs(10), browser.stream.next()).await.unwrap();
    }
    assert!(!matches!(closed, Some(Ok(Message::Text(_)))), "{closed:?}");

    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(not(unix), ignore = "its stand-in programs are /bin/sh scripts")]
async fn with_nothing_listening_the_server_starts_the_app_server_and_reports_why_it_failed() {
    let scratch = scratch("spawn");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = Server::new(config(&scratch.dir, port, Vec::new())).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));
    let cookie = sign_in(&server).await;
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut upgrade = format!("ws://127.0.0.1:{port}/ws").into_client_request_with_origin(port);
    upgrade.headers_mut().insert(header::COOKIE, cookie.parse().unwrap());
    let (websocket, _) = tokio_tungstenite::client_async(upgrade, tcp).await.unwrap();
    let (sink, stream) = websocket.split();
    let mut browser = Browser { sink, stream, next: 0 };
    let started = browser.call(json!({ "type": "work/start" })).await;
    let error = started["error"].as_str().unwrap();
    assert!(error.contains("exited") && error.contains("unexpected: -c features.code_mode_host=true -c feedback.enabled=false"), "{started}");
    // The stand-in was asked for the shared server's command (A7), on the private socket.
    let log = std::fs::read_to_string(&server.config.launch.log).unwrap();
    let socket = server.config.socket.display().to_string();
    assert!(log.contains(&format!("unexpected: -c features.code_mode_host=true -c feedback.enabled=false -c features.realtime_conversation=false app-server --listen unix://{socket}")), "{log}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(server.config.socket.parent().unwrap()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}

#[tokio::test]
async fn ask_deadline_includes_sign_in_and_websocket_upgrade() {
    use tokio::io::AsyncWriteExt;

    for finish_login in [false, true] {
        let scratch = scratch("ask-deadline");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (upgrade_seen, mut upgrade) = tokio::sync::oneshot::channel();
        let fixture = tokio::spawn(async move {
            let (mut login, _) = listener.accept().await.unwrap();
            if finish_login {
                login.write_all(b"HTTP/1.1 200 OK\r\nSet-Cookie: fixture=session\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                login.shutdown().await.unwrap();
                let (_socket, _) = listener.accept().await.unwrap();
                upgrade_seen.send(()).unwrap();
                std::future::pending::<()>().await;
            } else {
                std::future::pending::<()>().await;
            }
        });
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            ragon_web_server::ask_client::ask(&scratch.dir, port, "hello", Duration::from_millis(250)),
        )
        .await;
        fixture.abort();
        assert_eq!(result.expect("the Ask deadline must fire before the fixture timeout").unwrap_err(), "no answer in time");
        if finish_login {
            upgrade.try_recv().expect("the client reached the WebSocket connection");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ragon_web_ask_signs_in_like_a_browser_and_runs_one_ask_thread() {
    let (answer, seen) = run_web_ask_with_completion(&["o", "k"], json!({ "status": "completed" })).await;
    assert_eq!(answer.unwrap(), "ok");
    let start = seen.iter().find(|frame| frame["method"] == "thread/start").unwrap();
    assert!(start["params"]["baseInstructions"].as_str().unwrap().starts_with("COMPOSED:ask:"));
    assert_eq!(seen.iter().find(|frame| frame["method"] == "turn/start").unwrap()["params"]["input"][0]["text"], "Say ok");
    assert!(seen.iter().any(|frame| frame["method"] == "initialized"));
}

#[tokio::test(flavor = "multi_thread")]
async fn ragon_web_ask_reports_a_failed_completion_with_or_without_partial_text() {
    let mut unexpected = Vec::new();
    for deltas in [vec![], vec!["Partial answer"]] {
        let turn = json!({ "status": "failed", "error": { "message": "fixture model stopped responding" } });
        let (answer, _) = run_web_ask_with_completion(&deltas, turn).await;
        if !matches!(&answer, Err(why) if why.contains("fixture model stopped responding")) {
            unexpected.push(format!("deltas={deltas:?}, answer={answer:?}"));
        }
    }
    assert!(unexpected.is_empty(), "{}", unexpected.join("\n"));
}

async fn run_web_ask_with_completion(deltas: &[&str], turn: Value) -> (Result<String, String>, Vec<Value>) {
    let scratch = scratch("askcli");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = config(&scratch.dir, port, Vec::new());
    let mut app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));
    // The stand-in answers like the app-server: a thread, then a streamed reply.
    let deltas: Vec<String> = deltas.iter().map(|delta| delta.to_string()).collect();
    let seen = tokio::spawn(async move {
        let mut seen = Vec::new();
        loop {
            let (frame, reply) = next_frame(&mut app_server).await;
            seen.push(frame.clone());
            let id = frame.get("id").cloned();
            match frame.get("method").and_then(Value::as_str) {
                Some("initialize") => reply.send(json!({ "id": id, "result": {} })).unwrap(),
                Some("thread/start") => reply.send(json!({ "id": id, "result": { "thread": { "id": "thr-cli" } } })).unwrap(),
                Some("turn/start") => {
                    reply.send(json!({ "id": id, "result": {} })).unwrap();
                    for delta in &deltas {
                        reply.send(json!({ "method": "item/agentMessage/delta", "params": { "threadId": "thr-cli", "delta": delta } })).unwrap();
                    }
                    reply.send(json!({ "method": "turn/completed", "params": { "threadId": "thr-cli", "turn": turn } })).unwrap();
                    return seen;
                }
                _ => {}
            }
        }
    });
    let answer = ragon_web_server::ask_client::ask(&server.config.state_dir, port, "Say ok", Duration::from_secs(10)).await;
    let seen = seen.await.unwrap();
    let _ = stop.send(());
    serving.await.unwrap().unwrap();
    (answer, seen)
}

#[tokio::test]
async fn a_cited_document_is_served_by_its_id_and_never_runs_on_this_origin() {
    let scratch = scratch("docs");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let docs = scratch.dir.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("report.pdf"), b"%PDF-1.4\n").unwrap();
    std::fs::write(docs.join("notes.md"), b"# Notes").unwrap();
    std::fs::write(docs.join("page.html"), b"<script>steal()</script>hello").unwrap();
    let cookie = sign_in(&server).await;
    let get = |uri: &str| request("GET", uri).header(header::COOKIE, &cookie).body(Body::empty()).unwrap();
    let (status, headers, body) = call(&server, get("/docs/documents/1")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "application/pdf");
    assert!(headers[header::CONTENT_DISPOSITION].to_str().unwrap().starts_with("inline"));
    assert!(!headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap().contains("script-src"), "no scripts of this origin");
    assert!(body.starts_with("%PDF"));
    let (status, headers, body) = call(&server, get("/docs/documents/2")).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "# Notes"));
    assert_eq!(headers[header::CONTENT_TYPE], "text/plain; charset=utf-8");
    assert!(headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap().starts_with("sandbox"));
    assert!(headers[header::CONTENT_DISPOSITION].to_str().unwrap().contains("filename=\"notes.md\""));
    // A saved page is a download, never a page of this origin.
    let (status, headers, _) = call(&server, get("/docs/documents/3")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers[header::CONTENT_DISPOSITION].to_str().unwrap().starts_with("attachment"));
    assert_eq!(headers[header::CONTENT_TYPE], "application/octet-stream");
    for uri in ["/docs/documents/9", "/docs/../1", "/docs/documents/1.pdf", "/docs/%2e%2e/1", "/docs/documents"] {
        assert_eq!(call(&server, get(uri)).await.0, StatusCode::NOT_FOUND, "{uri}");
    }
}

#[tokio::test]
async fn the_collections_are_managed_through_ragon_docs_with_names_and_full_paths_only() {
    let scratch = scratch("docset");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let cookie = sign_in(&server).await;
    let (status, _, body) = call(&server, request("GET", "/api/docs").header(header::COOKIE, &cookie).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["collections"][0]["name"], "documents");
    let post = |uri: &str, body: &str| request("POST", uri).header(header::COOKIE, &cookie).header(header::ORIGIN, ORIGIN).body(Body::from(body.to_string())).unwrap();
    let (notes, secret) = if cfg!(windows) { (r"C:\Users\x\Notes", r"C:\Users\x\.ssh") } else { ("/home/x/Notes", "/home/x/.ssh") };
    let add = |folder: &str| post("/api/docs/add", &json!({ "folder": folder }).to_string());
    assert_eq!(call(&server, add(notes)).await.0, StatusCode::OK);
    let (status, _, body) = call(&server, add(secret)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body.contains("never indexed"), "{body}");
    assert_eq!(call(&server, post("/api/docs/remove", r#"{"name":"notes"}"#)).await.0, StatusCode::OK);
    assert_eq!(call(&server, post("/api/docs/reindex", r#"{"name":"documents"}"#)).await.0, StatusCode::OK);
    for (uri, body) in [("/api/docs/add", r#"{"folder":"relative"}"#), ("/api/docs/remove", r#"{"name":"../x"}"#), ("/api/docs/add", "not json")] {
        assert_eq!(call(&server, post(uri, body)).await.0, StatusCode::BAD_REQUEST, "{uri} {body}");
    }
    assert_eq!(call(&server, post("/api/docs/delete-everything", "{}")).await.0, StatusCode::NOT_FOUND);
    // From another site, nothing changes.
    let foreign = request("POST", "/api/docs/remove").header(header::COOKIE, &cookie).header(header::ORIGIN, "http://evil.example").body(Body::from(r#"{"name":"documents"}"#)).unwrap();
    assert_eq!(call(&server, foreign).await.0, StatusCode::FORBIDDEN);
    let calls = std::fs::read_to_string(scratch.dir.join("docs-calls")).unwrap();
    assert_eq!(calls.lines().collect::<Vec<_>>(), [format!("add {notes}"), format!("add {secret}"), "remove notes".into(), "reindex documents".into()]);
}

#[tokio::test]
async fn stored_images_are_served_by_their_names_and_nothing_else() {
    let scratch = scratch("images");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let store = server.config.images_dir.clone();
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(store.join("0123456789abcdef.jpg"), b"\xff\xd8\xffjpeg").unwrap();
    std::fs::write(scratch.dir.join("secret.jpg"), b"outside").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(scratch.dir.join("secret.jpg"), store.join("fedcba9876543210.jpg")).unwrap();
    let cookie = sign_in(&server).await;
    let get = |uri: &str| request("GET", uri).header(header::COOKIE, &cookie).body(Body::empty()).unwrap();
    let (status, headers, body) = call(&server, get("/images/0123456789abcdef.jpg")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/jpeg");
    assert!(headers[header::CACHE_CONTROL].to_str().unwrap().contains("immutable"));
    assert!(body.ends_with("jpeg"));
    for uri in ["/images/fedcba9876543210.jpg", "/images/../secret.jpg", "/images/%2e%2e%2fsecret.jpg", "/images/0123456789abcdef.png", "/images/aaaaaaaaaaaaaaaa.jpg"] {
        assert_eq!(call(&server, get(uri)).await.0, StatusCode::NOT_FOUND, "{uri}");
    }
}

#[tokio::test]
async fn a_recording_is_passed_to_speech_to_text_and_the_text_comes_back() {
    let scratch = scratch("speech");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut settings = config(&scratch.dir, 3100, Vec::new());
    settings.speech_addr = listener.local_addr().unwrap().to_string();
    let server = Server::new(settings).unwrap();
    // The stand-in service: reads the whole request, checks the form, answers with text.
    let service = tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        use tokio::io::AsyncWriteExt;
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut raw = Vec::new();
        let mut buffer = [0u8; 4096];
        loop {
            let read = stream.read(&mut buffer).await.unwrap();
            raw.extend_from_slice(&buffer[..read]);
            if read == 0 || raw.ends_with(b"--\r\n") {
                break;
            }
        }
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 22\r\n\r\n{\"text\":\" Hello Ask \"}").await.unwrap();
        String::from_utf8_lossy(&raw).into_owned()
    });
    let cookie = sign_in(&server).await;
    let post = |content_type: &str, body: &'static [u8]| {
        request("POST", "/api/transcribe")
            .header(header::COOKIE, &cookie)
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from(body))
            .unwrap()
    };
    let (status, _, body) = call(&server, post("audio/webm;codecs=opus", b"OPUSDATA")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["text"], "Hello Ask");
    let sent = service.await.unwrap();
    assert!(sent.starts_with("POST /v1/audio/transcriptions HTTP/1.1\r\n"), "{sent}");
    assert!(sent.contains("Systran/faster-whisper-small") && sent.contains("filename=\"speech.webm\"") && sent.contains("OPUSDATA"));
    // Not audio, or empty: refused, each saying why.
    assert_eq!(call(&server, post("text/plain", b"hi")).await.0, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(call(&server, post("audio/webm", b"")).await.0, StatusCode::BAD_REQUEST);
    // No service: an address held bound but not listening, so it refuses and no other test can
    // take it. The stand-in's own port, once dropped, was sometimes bound by a test running beside
    // this one, which then answered (about 1 run in 4 of the whole file).
    let closed = tokio::net::TcpSocket::new_v4().unwrap();
    closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let mut settings = config(&scratch.dir, 3100, Vec::new());
    settings.speech_addr = closed.local_addr().unwrap().to_string();
    let no_service = Server::new(settings).unwrap();
    let cookie = sign_in(&no_service).await;
    let again = request("POST", "/api/transcribe")
        .header(header::COOKIE, &cookie)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "audio/webm")
        .body(Body::from(&b"again"[..]))
        .unwrap();
    let (status, _, body) = call(&no_service, again).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(body.contains("ragon-admin voice start"));
    drop(closed);
}

/// Telegram's launch parameters for `user`, signed with `token` the way Telegram signs them.
fn telegram_launch(token: &str, user: i64, auth_date: u64) -> String {
    use ragon_web_server::telegram_app::hmac_sha256;
    let user_json = format!("{{\"id\":{user}}}");
    let check = format!("auth_date={auth_date}\nuser={user_json}");
    let secret = hmac_sha256(b"WebAppData", token.as_bytes());
    let hash: String = hmac_sha256(&secret, check.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    format!("auth_date={auth_date}&user=%7B%22id%22%3A{user}%7D&hash={hash}")
}

/// The Mini App (TELEGRAM_MOONSHOT §15): its HTTPS front's name is served as given, and the launch
/// check answers whether the page was opened from this node's bot by a paired user, behind the
/// credential like every route.
#[tokio::test]
async fn a_mini_app_launch_is_checked_against_ragon_chats_bot_behind_the_credential() {
    let scratch = scratch("tgapp");
    let mut config = config(&scratch.dir, 3100, Vec::new());
    config.public_names = vec!["node.example.ts.net".to_string()];
    let chat = config.codex_home.join("chat");
    std::fs::create_dir_all(&chat).unwrap();
    std::fs::write(chat.join("telegram.json"), r#"{"token":"7:tok","consented":1,"users":[42]}"#).unwrap();
    let server = Server::new(config).unwrap();
    let cookie = sign_in(&server).await;
    let check = |init_data: String, host: &'static str, origin: &'static str| {
        Request::builder()
            .method("POST")
            .uri("/api/telegram/check")
            .header(header::HOST, host)
            .header(header::ORIGIN, origin)
            .header(header::COOKIE, &cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "initData": init_data }).to_string()))
            .unwrap()
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let front = ("node.example.ts.net", "https://node.example.ts.net");
    let (status, _, body) = call(&server, check(telegram_launch("7:tok", 42, now), front.0, front.1)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["ok"], true);
    for (init_data, why) in [
        (telegram_launch("7:tok", 43, now), "not paired"),
        (telegram_launch("8:other", 42, now), "this Ragon's bot"),
        (telegram_launch("7:tok", 42, now - 3 * 24 * 3600), "too old"),
        (String::new(), "this Ragon's bot"),
    ] {
        let (_, _, body) = call(&server, check(init_data, front.0, front.1)).await;
        let answer = serde_json::from_str::<Value>(&body).unwrap();
        assert_eq!(answer["ok"], false);
        assert!(answer["reason"].as_str().unwrap().contains(why), "{answer}");
    }
    // Another name is still refused, and the front's name gets no more than loopback.
    let (status, _, _) = call(&server, check(telegram_launch("7:tok", 42, now), "evil.example", "https://evil.example")).await;
    assert_eq!(status, StatusCode::MISDIRECTED_REQUEST);
    let bare = Request::builder().uri("/healthz").header(header::HOST, front.0);
    assert_eq!(call(&server, bare.body(Body::empty()).unwrap()).await.0, StatusCode::UNAUTHORIZED);
}

/// First launch of the Mini App with no credential (CHAT_REPOS §12.1 G2): requires both Telegram's
/// signed launch data for a paired user and the configured HTTPS front (`Host` and `Origin`), waits
/// for the bot's approval, issues a `Browser` device labelled `telegram-app` with `control` scope,
/// hands out the device cookie once, and can be revoked like any device.
#[tokio::test]
async fn discords_front_is_a_public_name_but_never_serves_telegrams_launch_pairing() {
    // DISCORD §3.11: Discord's launch carries nothing signed, so its front gets the deep links and
    // the device sign-in, never `/bridge.js` or Telegram's launch pairing.
    let scratch = scratch("dcfront");
    let mut config = config(&scratch.dir, 3100, vec!["[addr]".to_string()]);
    config.public_names = vec!["dc.example.ts.net".to_string()];
    let user_config = config.user_config.clone().unwrap();
    std::fs::create_dir_all(user_config.parent().unwrap()).unwrap();
    std::fs::write(&user_config, "[chat]\ndiscord_web_url = \"https://dc.example.ts.net/\"\n").unwrap();
    let server = Server::new(config).unwrap();
    assert!(server.public_host(Some("dc.example.ts.net")));
    let (status, _, locked) = call(
        &server,
        Request::builder().uri("/").header(header::HOST, "DC.example.ts.net").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(!locked.contains("/bridge.js"), "{locked}");
    let (status, _, _) = call(
        &server,
        Request::builder().uri("/bridge.js").header(header::HOST, "dc.example.ts.net").body(Body::empty()).unwrap(),
    )
    .await;
    assert_ne!(status, StatusCode::OK);
}

#[tokio::test]
async fn git_through_the_front_is_not_passed_on_whatever_host_the_front_forwards() {
    let scratch = scratch("gitfront");
    // A stand-in forge that answers every connection, never the machine's own.
    let forge = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let forge_url = format!("http://{}", forge.local_addr().unwrap());
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((mut stream, _)) = forge.accept().await {
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer).await;
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nfake forge").await;
        }
    });
    let mut config = config(&scratch.dir, 3100, Vec::new());
    config.public_names = vec!["node.example.ts.net".to_string()];
    config.forge_url = Some(forge_url);
    let server = Server::new(config).unwrap();
    let git = "/forge/o/r.git/info/refs?service=git-upload-pack";
    // `tailscale serve` passes the client's own Host on and writes the forwarding headers itself.
    let forwarded = request("GET", git).header("x-forwarded-for", "192.0.2.9").header("x-forwarded-host", "node.example.ts.net").body(Body::empty()).unwrap();
    let (status, _, body) = call(&server, forwarded).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    let front = Request::builder().method("GET").uri(git).header(header::HOST, "node.example.ts.net").body(Body::empty()).unwrap();
    assert_eq!(call(&server, front).await.0, StatusCode::UNAUTHORIZED);
    // Any one forwarding header alone marks the front.
    for name in ["forwarded", "x-forwarded-for", "x-forwarded-host", "x-real-ip"] {
        let forwarded = request("GET", git).header(name, "192.0.2.9").body(Body::empty()).unwrap();
        assert_eq!(call(&server, forwarded).await.0, StatusCode::UNAUTHORIZED, "{name}");
    }
    // On the LAN and loopback it is passed on to the forge (none here) without a sign-in.
    let (status, _, body) = call(&server, request("GET", git).body(Body::empty()).unwrap()).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "fake forge"));
}

#[tokio::test]
async fn a_mini_app_launch_no_longer_pairs_and_an_old_launch_device_opens_nothing() {
    // Stale under web sign-in rulings A/B3: the Mini App's launch pairing (a pending request the bot
    // approved into a `telegram-app` device cookie) is retired; the Mini App signs in like any browser.
    let scratch = scratch("tgpair");
    let mut config = config(&scratch.dir, 3100, vec!["192.168.50.105".to_string()]);
    config.public_names = vec!["node.example.ts.net".to_string()];
    let chat = config.codex_home.join("chat");
    std::fs::create_dir_all(&chat).unwrap();
    std::fs::write(chat.join("telegram.json"), r#"{"token":"7:tok","consented":1,"users":[42]}"#).unwrap();
    let server = Server::new(config).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let front_host = "node.example.ts.net";
    let front_origin = "https://node.example.ts.net";
    let valid_init = telegram_launch("7:tok", 42, now);
    let state = server.config.state_dir.clone();
    let nothing_recorded = || {
        assert!(auth::load_devices(&state).is_empty(), "no device minted");
        assert!(ragon_web_server::telegram_app::list_pending_pairs(&state, now).is_empty(), "no pending request");
    };
    let gone = |status: StatusCode, headers: &axum::http::HeaderMap, body: &str, what: &str| {
        assert_eq!(status, StatusCode::GONE, "{what}: {body}");
        assert!(headers.get(header::SET_COOKIE).is_none(), "{what}: no cookie");
        let answer: Value = serde_json::from_str(body).unwrap();
        assert_eq!(answer["ok"], false, "{what}");
        assert_eq!(answer["error"]["code"], "pairing_removed", "{what}");
        assert_eq!(answer["reason"], server::PAIRING_REPLACED, "{what}");
    };

    // A valid first launch on the configured front, and its poll: 410, no cookie, nothing recorded.
    let post_pair = Request::builder()
        .method("POST")
        .uri("/api/telegram/launch-pair")
        .header(header::HOST, front_host)
        .header(header::ORIGIN, front_origin)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "initData": valid_init }).to_string()))
        .unwrap();
    let (status, headers, body) = call(&server, post_pair).await;
    gone(status, &headers, &body, "launch-pair POST");
    let poll = Request::builder()
        .uri("/api/telegram/launch-pair?pending=0123456789abcdef")
        .header(header::HOST, front_host)
        .header(ragon_web_server::telegram_app::INIT_DATA_HEADER, &valid_init)
        .body(Body::empty())
        .unwrap();
    let (status, headers, body) = call(&server, poll).await;
    gone(status, &headers, &body, "launch-pair poll");
    nothing_recorded();

    // Unauthenticated `/` includes `/bridge.js` only on the configured front host, never on loopback or LAN.
    let (status, _, locked_loopback) = call(&server, request("GET", "/").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(!locked_loopback.contains("/bridge.js"), "{locked_loopback}");
    let (status, _, locked_lan) = call(
        &server,
        Request::builder().uri("/").header(header::HOST, "192.168.50.105:3100").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(!locked_lan.contains("/bridge.js"), "{locked_lan}");
    let (status, _, locked_front) = call(
        &server,
        Request::builder().uri("/").header(header::HOST, front_host).body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(locked_front.contains("/bridge.js"), "{locked_front}");

    // The pending-request routes `ragon chat` used: still behind a credential (401 without one),
    // and with the owner's session or a `bridge=1` session they list, approve and decline nothing.
    let (status, _, _) = call(&server, request("GET", "/api/telegram/pending-pairs").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let login_code = auth::issue_login_code(&server.config.state_dir).unwrap();
    let (_, login_headers, _) = call(
        &server,
        request("GET", &format!("/login?code={login_code}&bridge=1")).body(Body::empty()).unwrap(),
    )
    .await;
    let bridge_cookie = login_headers[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    let owner = sign_in(&server).await;
    for cookie in [&owner, &bridge_cookie] {
        let list = request("GET", "/api/telegram/pending-pairs").header(header::COOKIE, cookie).body(Body::empty()).unwrap();
        let (status, headers, body) = call(&server, list).await;
        gone(status, &headers, &body, "pending-pairs list");
        for uri in ["/api/telegram/pending-pairs/approve", "/api/telegram/pending-pairs/decline"] {
            let post = request("POST", uri)
                .header(header::ORIGIN, ORIGIN)
                .header(header::COOKIE, cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "id": "0123456789abcdef" }).to_string()))
                .unwrap();
            let (status, headers, body) = call(&server, post).await;
            gone(status, &headers, &body, uri);
        }
    }
    nothing_recorded();

    // A `telegram-app` device a launch paired before the update opens nothing: not the launch
    // check, not `/healthz`, not the page.
    let (_, old_token) = auth::add_device(&server.config.state_dir, "telegram-app").unwrap();
    let old_cookie = format!("{}={old_token}", auth::DEVICE_COOKIE);
    let check = Request::builder()
        .method("POST")
        .uri("/api/telegram/check")
        .header(header::HOST, front_host)
        .header(header::ORIGIN, front_origin)
        .header(header::COOKIE, &old_cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "initData": valid_init }).to_string()))
        .unwrap();
    assert_eq!(call(&server, check).await.0, StatusCode::UNAUTHORIZED);
    for uri in ["/healthz", "/"] {
        let get = Request::builder().uri(uri).header(header::HOST, front_host).header(header::COOKIE, &old_cookie).body(Body::empty()).unwrap();
        assert_eq!(call(&server, get).await.0, StatusCode::UNAUTHORIZED, "{uri}");
    }
}

#[tokio::test]
async fn a_request_from_another_site_is_refused_whatever_its_method_or_the_case_of_its_upgrade() {
    let scratch = scratch("origin-kinds");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let options = request("OPTIONS", "/api/apps").header(header::ORIGIN, "http://evil.example").body(Body::empty()).unwrap();
    assert_eq!(call(&server, options).await.0, StatusCode::FORBIDDEN, "an OPTIONS request is not a read");
    let upgrade = request("GET", "/ws")
        .header(header::ORIGIN, "http://evil.example")
        .header(header::UPGRADE, "WebSocket")
        .header(header::CONNECTION, "Upgrade")
        .body(Body::empty())
        .unwrap();
    assert_eq!(call(&server, upgrade).await.0, StatusCode::FORBIDDEN, "the upgrade is named in any case");
}

#[tokio::test]
async fn index_html_without_a_credential_is_the_locked_page_like_the_root() {
    let scratch = scratch("locked-index");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    for path in ["/", "/index.html"] {
        let (status, headers, _) = call(&server, request("GET", path).body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/html"), "{path}");
    }
}

#[tokio::test]
async fn a_sync_agents_secret_opens_nothing_outside_the_hub() {
    let scratch = scratch("sync-secret");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let (_, secret) = auth::add_device_of(&server.config.state_dir, "laptop-sync", auth::DeviceKind::Sync).unwrap();
    for path in ["/healthz", "/api/apps", "/devices"] {
        let get = request("GET", path).header(header::AUTHORIZATION, format!("Bearer {secret}")).body(Body::empty()).unwrap();
        assert_eq!(call(&server, get).await.0, StatusCode::UNAUTHORIZED, "{path}");
    }
}

fn sync_pair(code: &str) -> Request<Body> {
    request("POST", "/api/sync/pair")
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "code": code, "name": "laptop-sync" }).to_string()))
        .unwrap()
}

fn wrong_code(code: &str) -> &'static str {
    if code == "00000000" { "11111111" } else { "00000000" }
}

#[tokio::test]
async fn wrong_codes_sent_to_the_hub_count_toward_the_ten() {
    let scratch = scratch("guess-hub");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    hub_on(&server);
    let code = auth::issue_pairing_code(&server.config.state_dir).unwrap();
    for _ in 0..auth::PAIRING_ATTEMPTS {
        assert_eq!(call(&server, sync_pair(wrong_code(&code))).await.0, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(call(&server, sync_pair(&code)).await.0, StatusCode::UNAUTHORIZED, "the right code no longer works");
}

fn hub_on(server: &Arc<Server>) {
    ragon_web_server::sync_store::set_enabled(&server.config.codex_home, true).unwrap();
}

fn with_header(name: header::HeaderName, value: &str) -> axum::http::HeaderMap {
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(name, axum::http::HeaderValue::from_str(value).unwrap());
    headers
}

#[tokio::test]
async fn a_device_cookie_beside_the_owners_session_is_the_owner() {
    let scratch = scratch("owner-and-device");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let owner = sign_in(&server).await;
    let (_, token) = auth::add_device(&server.config.state_dir, "signal-bridge").unwrap();
    auth::set_scope(&server.config.state_dir, "signal-bridge", auth::Scope::Watch).unwrap();
    let device = format!("{}={token}", auth::DEVICE_COOKIE);
    let alone = with_header(header::COOKIE, &device);
    assert_eq!(server.paired_device_name(&alone).as_deref(), Some("signal-bridge"));
    assert!(server.watch_device(&alone));
    let both = with_header(header::COOKIE, &format!("{owner}; {device}"));
    assert_eq!(server.paired_device_name(&both), None);
    assert!(!server.watch_device(&both));
}

#[tokio::test]
async fn only_bridge_one_signs_in_a_bridge_session() {
    let scratch = scratch("bridge-flag");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    for (flag, bridge) in [("1", true), ("0", false), ("", false), ("yes", false)] {
        let code = auth::issue_login_code(&server.config.state_dir).unwrap();
        let login = request("GET", &format!("/login?code={code}&bridge={flag}")).body(Body::empty()).unwrap();
        let (status, headers, _) = call(&server, login).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        if !bridge {
            // A browser's old `ragon web open` link: the sign-in page, no session.
            assert!(headers.get(header::SET_COOKIE).is_none(), "bridge={flag}");
            assert_eq!(headers[header::LOCATION], "/", "bridge={flag}");
            continue;
        }
        let cookie = headers[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
        let cookie = with_header(header::COOKIE, &cookie);
        assert!(server.owner_session(&cookie), "bridge={flag}");
        assert!(server.bridge_session(&cookie), "bridge={flag}");
        assert!(server.machine_credential_only(&cookie), "bridge={flag}");
    }
}

#[tokio::test]
async fn the_configured_mini_app_host_alone_is_the_front_and_an_empty_host_never_is() {
    let scratch = scratch("front-host");
    let mut config = config(&scratch.dir, 3100, Vec::new());
    config.public_names = vec!["other.example.ts.net".to_string(), " ".to_string()];
    let user_config = config.user_config.clone().unwrap();
    std::fs::create_dir_all(user_config.parent().unwrap()).unwrap();
    let server = Server::new(config).unwrap();
    // Without a mini app, a public name is the front, and a blank one names no host.
    assert!(server.front_host_ok(&with_header(header::HOST, "other.example.ts.net")));
    assert!(!server.front_host_ok(&with_header(header::HOST, "")));
    assert!(!server.front_host_ok(&with_header(header::HOST, "  ")));
    std::fs::write(&user_config, "[chat]\ntelegram_mini_app_url = \"https://tg.example.ts.net/app\"\n").unwrap();
    assert!(server.front_host_ok(&with_header(header::HOST, "TG.example.ts.net")));
    assert!(!server.front_host_ok(&with_header(header::HOST, "other.example.ts.net")), "another public name is not the mini app's");
    assert!(!server.front_host_ok(&with_header(header::HOST, HOST)));
}

#[tokio::test]
async fn every_answer_carries_the_safety_headers() {
    let scratch = scratch("safety-headers");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let owner = sign_in(&server).await;
    let refused = request("GET", "/api/apps").body(Body::empty()).unwrap();
    let wrong_host = Request::builder().uri("/").header(header::HOST, "evil.example").body(Body::empty()).unwrap();
    let served = request("GET", "/healthz").header(header::COOKIE, &owner).body(Body::empty()).unwrap();
    for (what, request) in [("refused", refused), ("wrong host", wrong_host), ("served", served)] {
        let (_, headers, _) = call(&server, request).await;
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff", "{what}");
        assert_eq!(headers[header::REFERRER_POLICY], "no-referrer", "{what}");
        assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY", "{what}");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store", "{what}");
    }
}

/// A stand-in for `ragon-node-monitor`: counts its runs in `runs` beside it and prints a document
/// with one item down on a node that is otherwise ok.
#[cfg(unix)]
fn fake_monitor(dir: &Path) -> PathBuf {
    let path = dir.join("ragon-node-monitor");
    std::fs::write(
        &path,
        "#!/bin/sh\nif [ \"$1\" = history ]; then\n\
if [ -e \"$(dirname \"$0\")/nohistory\" ]; then printf '{\"series\":[]}'; else \
printf '{\"series\":[{\"name\":\"engine\",\"points\":[[100,0],[160,2],[220,0]]},{\"name\":\"disk <root>\",\"points\":[[100,0],[160,1]]}]}'; fi\n\
exit 0\nfi\n[ \"$1 $2\" = \"status --json\" ] || exit 2\necho run >> \"$(dirname \"$0\")/runs\"\n\
printf '{\"node\":{\"state\":\"down\"},\"items\":[{\"name\":\"engine\",\"state\":\"ok\",\"detail\":\"healthy\"},\
{\"name\":\"disk <root>\",\"state\":\"down\",\"detail\":\"2%% free\"}]}'\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[cfg(unix)]
#[tokio::test]
async fn the_status_page_and_its_json_come_from_the_monitor_and_are_cached_for_ten_seconds() {
    let scratch = scratch("monitor");
    let mut cfg = config(&scratch.dir, 3100, Vec::new());
    cfg.monitor = Some(fake_monitor(&scratch.dir));
    let server = Server::new(cfg).unwrap();
    let cookie = sign_in(&server).await;
    let get = |uri: &str| request("GET", uri).header(header::COOKIE, &cookie).body(Body::empty()).unwrap();

    let (status, headers, body) = call(&server, get("/api/monitor/status")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("application/json"));
    let value: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(value["node"]["state"], "down");
    assert_eq!(value["items"][0]["state"], "ok");
    assert_eq!(value["items"][1]["state"], "down");

    // The page and a second ask within ten seconds reuse that run.
    let (status, headers, page) = call(&server, get("/status")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/html"));
    assert!(page.contains("healthy") && page.contains("2% free"), "{page}");
    assert!(page.contains("state down") && page.contains("state ok"));
    assert!(page.contains("disk &lt;root&gt;") && !page.contains("<root>"));
    let _ = call(&server, get("/api/monitor/status")).await;
    let runs = std::fs::read_to_string(scratch.dir.join("runs")).unwrap();
    assert_eq!(runs.lines().count(), 1, "the monitor ran more than once in ten seconds");

    // One inline svg strip chart per series, named and escaped, with no script.
    assert_eq!(page.matches("<svg").count(), 2, "{page}");
    assert_eq!(page.matches("<polyline").count(), 2, "{page}");
    assert!(page.contains("aria-label=\"disk &lt;root&gt;\""), "{page}");
    assert!(!page.contains("No samples recorded yet"), "{page}");
    assert!(!page.contains("<script"), "{page}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_status_page_with_no_samples_says_so_instead_of_drawing_an_empty_chart() {
    let scratch = scratch("monitor-empty");
    std::fs::write(scratch.dir.join("nohistory"), "").unwrap();
    let mut cfg = config(&scratch.dir, 3100, Vec::new());
    cfg.monitor = Some(fake_monitor(&scratch.dir));
    let server = Server::new(cfg).unwrap();
    let cookie = sign_in(&server).await;
    let (status, _, page) = call(&server, request("GET", "/status").header(header::COOKIE, &cookie).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("No samples recorded yet"), "{page}");
    assert!(!page.contains("<svg") && !page.contains("<polyline"), "{page}");
    assert!(page.contains("healthy"), "the item list still draws: {page}");
}

#[tokio::test]
async fn the_status_routes_say_so_when_there_is_no_monitor_or_it_fails() {
    let scratch = scratch("monitor-none");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let cookie = sign_in(&server).await;
    let get = |uri: &str| request("GET", uri).header(header::COOKIE, &cookie).body(Body::empty()).unwrap();
    assert_eq!(call(&server, get("/api/monitor/status")).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&server, get("/status")).await.0, StatusCode::NOT_FOUND);

    let mut cfg = config(&scratch.dir, 3100, Vec::new());
    cfg.monitor = Some(scratch.dir.join("missing"));
    let server = Server::new(cfg).unwrap();
    let cookie = sign_in(&server).await;
    let get = |uri: &str| request("GET", uri).header(header::COOKIE, &cookie).body(Body::empty()).unwrap();
    let (status, _, body) = call(&server, get("/api/monitor/status")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body.contains("did not start"), "{body}");
    assert_eq!(call(&server, get("/status")).await.0, StatusCode::SERVICE_UNAVAILABLE);
}

/// A CA and a server certificate signed by it for `localhost` and 127.0.0.1, as `ModelGateTls`
/// makes them, written where `tls::load` reads them; the CA's certificate in DER.
fn node_certificate(dir: &Path) -> rustls::pki_types::CertificateDer<'static> {
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca = rcgen::CertifiedIssuer::self_signed(ca_params, ca_key).unwrap();
    let key = rcgen::KeyPair::generate().unwrap();
    let mut params = rcgen::CertificateParams::new(vec!["localhost".to_string()]).unwrap();
    params.subject_alt_names.push(rcgen::SanType::IpAddress(std::net::Ipv4Addr::LOCALHOST.into()));
    let certificate = params.signed_by(&key, &ca).unwrap();
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("server.pem"), certificate.pem()).unwrap();
    std::fs::write(dir.join("server.key"), key.serialize_pem()).unwrap();
    ca.der().clone()
}

/// The status line the server answers `GET /healthz` with, over `stream`.
async fn status_line<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(mut stream: S) -> String {
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;
    stream.write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").await.unwrap();
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer).await;
    String::from_utf8_lossy(&answer).lines().next().unwrap_or_default().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_node_certificate_serves_https_beside_plain_http_on_one_port() {
    use ragon_web_server::tls;
    use tokio::io::AsyncWriteExt;
    let scratch = scratch("tls");
    let folder = scratch.dir.join("tls");
    assert!(tls::load(&folder).unwrap().is_none(), "no certificate: plain HTTP as before");
    let ca = node_certificate(&folder);
    let config_tls = tls::load(&folder).unwrap().expect("the node's certificate");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = Server::new(config(&scratch.dir, port, Vec::new())).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve_with(server.clone(), vec![listener], Some(config_tls), async move {
        let _ = stopped.await;
    }));

    // A silent client and a broken handshake hold up nobody.
    let _silent = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut broken = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    broken.write_all(b"\x16\x03\x01\x00\x05hello").await.unwrap();

    // HTTPS, verified against the node's CA only.
    let mut roots = rustls::RootCertStore::empty();
    roots.add(ca).unwrap();
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(client));
    for name in ["localhost", "127.0.0.1"] {
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let name = rustls::pki_types::ServerName::try_from(name.to_string()).unwrap();
        let secure = tokio::time::timeout(Duration::from_secs(10), connector.connect(name, tcp)).await.unwrap().unwrap();
        let line = tokio::time::timeout(Duration::from_secs(10), status_line(secure)).await.unwrap();
        assert!(line.starts_with("HTTP/1.1 "), "{line}");
    }

    // Plain HTTP on the same port, as an older client speaks it.
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let line = tokio::time::timeout(Duration::from_secs(10), status_line(tcp)).await.unwrap();
    assert!(line.starts_with("HTTP/1.1 "), "{line}");

    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}

/// What the door's client `client` is answered for `request`, sent behind the door's first line.
#[cfg(unix)]
async fn through_the_door(socket: &Path, client: &str, request: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
    let line = format!("RAGON-DOOR/1 {client} 51000 192.168.1.2 443 {}\r\n", "ab".repeat(32));
    stream.write_all(format!("{line}{request}").as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut answer)).await.expect("the answer ends");
    String::from_utf8_lossy(&answer).to_string()
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_doors_clients_get_the_page_as_the_machine_they_are() {
    use ragon_web_server::door;
    let scratch = scratch("door");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = Server::new(config(&scratch.dir, listener.local_addr().unwrap().port(), Vec::new())).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("web.sock");
    server.open_door(door::listen(&socket).unwrap(), folder.path(), &[]);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));

    let get = |path: &str, host: &str, more: &str| format!("GET {path} HTTP/1.1\r\nHost: {host}\r\n{more}Connection: close\r\n\r\n");
    let page = through_the_door(&socket, "192.168.1.9", &get("/signin", "ragon.local", "")).await;
    assert!(page.starts_with("HTTP/1.1 200") && page.contains(">Sign in</h1>"), "{page}");
    let other = through_the_door(&socket, "192.168.1.9", &get("/signin", "evil.example", "")).await;
    assert!(other.starts_with("HTTP/1.1 421"), "{other}");

    // The cluster gets another name while the page runs: a sign-in post, with its Origin, follows it.
    let post = |host: &str| format!("POST /api/auth/login HTTP/1.1\r\nHost: {host}\r\nOrigin: https://{host}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let settings = folder.path().join(".config/dreamference/node-advertise.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    for (name, now, before) in [("office", "office.local", "ragon.local"), ("ragon", "ragon.local", "office.local")] {
        std::fs::write(&settings, json!({ "cluster_name": name }).to_string()).unwrap();
        let page = through_the_door(&socket, "192.168.1.9", &get("/signin", now, "")).await;
        assert!(page.starts_with("HTTP/1.1 200"), "{now}: {page}");
        let sign_in = through_the_door(&socket, "192.168.1.9", &post(now)).await;
        assert!(!sign_in.starts_with("HTTP/1.1 421") && !sign_in.starts_with("HTTP/1.1 403"), "{now}: {sign_in}");
        let old = through_the_door(&socket, "192.168.1.9", &get("/signin", before, "")).await;
        assert!(old.starts_with("HTTP/1.1 421"), "{before}: {old}");
    }

    // The desktop app's code works on this machine only: a client elsewhere is not taken for it.
    for (client, status) in [("127.0.0.1", "HTTP/1.1 503"), ("192.168.1.9", "HTTP/1.1 401")] {
        let code = auth::random_hex(16);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let expires = json!({ "expires": now + 60 }).to_string();
        auth::write_private(&server.config.state_dir.join("app-logins").join(auth::sha256_hex(&code)), &expires).unwrap();
        let answer = through_the_door(&socket, client, &get(&format!("/login?code={code}"), "ragon.local", &format!("{}: 1\r\n", auth::APP_HEADER))).await;
        assert!(answer.starts_with(status), "{client}: {answer}");
    }

    // Without the door's line nothing is served.
    let mut stream = tokio::net::UnixStream::connect(&socket).await.unwrap();
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    stream.write_all(get("/signin", "localhost", "").as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer).await;
    assert!(answer.is_empty());

    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}

/// Whether a client that trusts only `root` completes a request to `name` on `port`.
async fn answers_as(port: u16, name: &str, root: rustls::pki_types::CertificateDer<'static>) -> bool {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(root).unwrap();
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let name = rustls::pki_types::ServerName::try_from(name.to_string()).unwrap();
    let connecting = tokio_rustls::TlsConnector::from(Arc::new(client)).connect(name, tcp);
    match tokio::time::timeout(Duration::from_secs(10), connecting).await.unwrap() {
        Ok(secure) => tokio::time::timeout(Duration::from_secs(10), status_line(secure)).await.unwrap().starts_with("HTTP/1.1 "),
        Err(_) => false,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_desktop_identity_answers_to_its_own_name_and_leaves_the_node_certificate_as_it_was() {
    use ragon_web_server::tls;
    use rustls::pki_types::pem::PemObject;
    let scratch = scratch("desktop-tls");
    let folder = scratch.dir.join("tls");
    let ca = node_certificate(&folder);
    for node in [None, tls::load(&folder).unwrap()] {
        let has_node = node.is_some();
        let (config_tls, published) = tls::with_desktop_identity(node).unwrap();
        assert!(!published.contains("PRIVATE KEY"));
        let desktop = rustls::pki_types::CertificateDer::from_pem_slice(published.as_bytes()).unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = Server::new(config(&scratch.dir, port, Vec::new())).unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let serving = tokio::spawn(server::serve_with(server, vec![listener], Some(config_tls), async move {
            let _ = stopped.await;
        }));

        assert!(answers_as(port, tls::DESKTOP_TLS_NAME, desktop.clone()).await);
        assert_eq!(answers_as(port, "localhost", ca.clone()).await, has_node);
        // Neither certificate stands in for the other.
        assert!(!answers_as(port, tls::DESKTOP_TLS_NAME, ca.clone()).await);
        assert!(!answers_as(port, "localhost", desktop).await);
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let line = tokio::time::timeout(Duration::from_secs(10), status_line(tcp)).await.unwrap();
        assert!(line.starts_with("HTTP/1.1 "), "plain HTTP: {line}");

        let _ = stop.send(());
        serving.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn browser_refusals_render_titled_html_with_way_back_while_api_callers_keep_plain_text() {
    let scratch = scratch("browser-refusals");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    std::fs::write(server.config.state_dir.join("served-account.json"), r#"{"user_id":"7","username":"ann"}"#).unwrap();

    // Protected pages without a sign-in: a browser gets titled HTML with the one way in, the sign-in page.
    for (uri, heading) in [("/status", "<h1>Node status</h1>"), ("/account", "<h1>Account</h1>")] {
        let html_req = request("GET", uri).header(header::ACCEPT, "text/html,application/xhtml+xml").body(Body::empty()).unwrap();
        let (status, headers, body) = call(&server, html_req).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
        assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/html"), "{uri}");
        assert_eq!(headers[header::VARY], "Accept", "{uri}");
        // Every protected page answers with the one sign-in page, not a page of its own.
        let _ = heading;
        assert!(body.contains("/pair.css") && body.contains("<h1>Sign in to Ragon</h1>"), "{uri}: {body}");
        assert!(body.contains("Sign in first"), "{uri}: {body}");
        assert!(body.contains("href=\"/\"") && !body.contains("href=\"/pair\""), "{uri}: {body}");

        for accept in [Some("application/json"), None] {
            let mut api_req = request("GET", uri);
            if let Some(a) = accept {
                api_req = api_req.header(header::ACCEPT, a);
            }
            let (status, headers, body) = call(&server, api_req.body(Body::empty()).unwrap()).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri} api");
            assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/plain"), "{uri} api");
            assert_eq!(body, server::SIGN_IN_FIRST);
        }
    }

    // Misdirected Host and signed-in 404 also render titled HTML for browsers and keep plain text for API callers.
    let bad_host = Request::builder()
        .uri("/")
        .header(header::HOST, "unknown.example:3100")
        .header(header::ACCEPT, "text/html")
        .body(Body::empty())
        .unwrap();
    let (status, headers, body) = call(&server, bad_host).await;
    assert_eq!(status, StatusCode::MISDIRECTED_REQUEST);
    assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/html"));
    assert!(body.contains("<h1>") && body.contains("This server does not answer to that name."), "{body}");

    let cookie = sign_in(&server).await;
    let missing_html = request("GET", "/no-such-page")
        .header(header::COOKIE, &cookie)
        .header(header::ACCEPT, "text/html")
        .body(Body::empty())
        .unwrap();
    let (status, headers, body) = call(&server, missing_html).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/html"));
    assert!(body.contains("<h1>Not found</h1>") && body.contains("href=\"/\""), "{body}");

    let missing_api = request("GET", "/no-such-page").header(header::COOKIE, &cookie).body(Body::empty()).unwrap();
    let (status, headers, body) = call(&server, missing_api).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(headers[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/plain"));
    assert_eq!(body, "Not found.\n");
}

#[tokio::test]
async fn placeholder_leads_with_unavailable_message_and_links_install_guide() {
    let scratch = scratch("placeholder-copy");
    let server = Server::new(config(&scratch.dir, 3100, Vec::new())).unwrap();
    let cookie = sign_in(&server).await;
    let (status, _, page) = call(&server, request("GET", "/").header(header::COOKIE, &cookie).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    if ragon_web_server::assets::ui_asset("index.html").is_some() {
        return;
    }
    let lead = page.find("The web interface is unavailable on this installation").expect("unavailable lead");
    let details = page.find("RAGON_WEB_UI_DIST").expect("build details");
    assert!(lead < details, "{page}");
    assert!(page.contains("https://ragon.dreamference.ai/docs/get-started/installation/"), "{page}");
}

#[cfg(unix)]
#[tokio::test]
async fn status_page_names_the_node_offers_retry_and_way_back_without_scripts() {
    let dir = scratch("status-node-scope");
    let mut cfg = config(&dir.dir, 3100, vec!["node-alpha".to_string(), "node-alpha.local".to_string()]);
    cfg.monitor = Some(fake_monitor(&dir.dir));
    cfg.user_config = Some(dir.dir.join("dreamference.toml"));
    let server = Server::new(cfg).unwrap();
    let cookie = sign_in(&server).await;
    let get_status = || {
        Request::builder()
            .uri("/status")
            .header(header::HOST, "node-alpha.local:3100")
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
            .unwrap()
    };
    let (status, _, page) = call(&server, get_status()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("node-alpha"), "must name the node: {page}");
    assert!(page.contains("href=\"/status\""), "must offer script-free retry: {page}");
    assert!(page.contains("href=\"/\""), "must offer way back: {page}");
    assert!(!page.contains("<script"), "{page}");

    std::fs::write(dir.dir.join("node-advertise.json"), r#"{"display_name":"Studio Primary"}"#).unwrap();
    let (status, _, named_page) = call(&server, get_status()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(named_page.contains("Studio Primary"), "must prefer configured display_name: {named_page}");

    std::fs::write(dir.dir.join("node-advertise.json"), r#"{"display_name":"bad/name"}"#).unwrap();
    let (status, _, fallback_page) = call(&server, get_status()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(fallback_page.contains("node-alpha") && !fallback_page.contains("bad/name"), "{fallback_page}");

    // Loopback-only server with empty lan_names falls back to the machine's host name, not 127.0.0.1.
    let loopback_scratch = scratch("status-loopback-host");
    let mut loopback_cfg = config(&loopback_scratch.dir, 3100, Vec::new());
    loopback_cfg.monitor = Some(fake_monitor(&loopback_scratch.dir));
    let loopback_server = Server::new(loopback_cfg).unwrap();
    let loopback_cookie = sign_in(&loopback_server).await;
    let loopback_req = Request::builder()
        .uri("/status")
        .header(header::HOST, "127.0.0.1:3100")
        .header(header::COOKIE, &loopback_cookie)
        .body(Body::empty())
        .unwrap();
    let (status, _, loopback_page) = call(&loopback_server, loopback_req).await;
    assert_eq!(status, StatusCode::OK);
    let machine_host = ragon_web_server::cli::node_label();
    assert!(loopback_page.contains(&machine_host), "expected machine host {machine_host}: {loopback_page}");
    assert!(!loopback_page.contains("127.0.0.1"), "must not fall back to request Host 127.0.0.1: {loopback_page}");
}

#[tokio::test]
async fn a_lan_server_accepts_bonjour_local_hosts_to_auth_and_refuses_foreign_hosts() {
    let scratch = scratch("lan-bonjour-host");
    let mut configured = ragon_web_server::cli::lan_names();
    configured.push("mac-node".to_string());
    configured.push("mac-node.local".to_string());
    configured.sort();
    configured.dedup();
    let server = Server::new(config(&scratch.dir, 3100, configured.clone())).unwrap();

    // Configured Bonjour `.local` and short host headers (case-insensitive) pass the 421 Host
    // gate and reach credential checks (401 on protected routes, 200 on `/pair`).
    let mut allowed_hosts = vec![
        "mac-node.local:3100".to_string(),
        "MAC-NODE.LOCAL:3100".to_string(),
        "mac-node:3100".to_string(),
    ];
    for name in configured.iter().filter(|n| n.ends_with(".local")) {
        allowed_hosts.push(format!("{name}:3100"));
    }
    for host in &allowed_hosts {
        for uri in ["/", "/healthz", "/api/apps"] {
            let req = Request::builder().method("GET").uri(uri).header(header::HOST, host).body(Body::empty()).unwrap();
            let (status, _, _) = call(&server, req).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "GET {uri} with Host: {host} must reach auth (401), never 421");
        }
        let css_req = Request::builder().method("GET").uri("/pair.css").header(header::HOST, host).body(Body::empty()).unwrap();
        assert_eq!(call(&server, css_req).await.0, StatusCode::OK, "GET /pair.css with Host: {host}");

        let origin = format!("http://{}", host.to_ascii_lowercase());
        let post_req = Request::builder()
            .method("POST")
            .uri("/devices/pair")
            .header(header::HOST, host)
            .header(header::ORIGIN, &origin)
            .body(Body::empty())
            .unwrap();
        assert_eq!(call(&server, post_req).await.0, StatusCode::UNAUTHORIZED, "POST with matching .local Host/Origin");
    }

    // Foreign, unconfigured, wrong-port, or domain-spoofed Host headers still get 421.
    for foreign in [
        "foreign-box.local:3100",
        "mac-node.local.evil.example:3100",
        "sub.mac-node.local:3100",
        "mac-node.local:9999",
        "mac-node.local",
        "evil.example:3100",
    ] {
        for uri in ["/", "/pair.css", "/healthz"] {
            let req = Request::builder().method("GET").uri(uri).header(header::HOST, foreign).body(Body::empty()).unwrap();
            let (status, _, _) = call(&server, req).await;
            assert_eq!(status, StatusCode::MISDIRECTED_REQUEST, "GET {uri} with foreign Host: {foreign}");
        }
    }
}

/// Runs `static/bridge.js` as the Telegram Mini App page against the server on `port` and returns
/// what it did (tests/bridge_page_driver.js: real HTTP with the page's Host and Origin and a cookie
/// jar, a real WebSocket upgrade). A missing Node fails the test: the page is the thing under test.
async fn run_bridge_page(port: u16, init_data: &str, cookie: &str, expected: &str) -> Value {
    let found = tokio::process::Command::new("node").arg("--version").output().await;
    assert!(found.as_ref().is_ok_and(|out| out.status.success()), "node is required to run the Mini App page and was not found");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = tokio::process::Command::new("node")
        .arg(root.join("tests/bridge_page_driver.js"))
        .arg(root.join("static/bridge.js"))
        .arg(port.to_string())
        .arg("node.example.ts.net")
        .arg(init_data)
        .arg("")
        .arg(cookie)
        .arg(expected)
        .output()
        .await
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    serde_json::from_str(text.trim().lines().last().unwrap()).unwrap()
}

/// Audit row 124: the page's own script, run in Node, checks its Telegram launch over real HTTP
/// against the real server (Host, Origin, the cookie jar and the status codes are the server's, not
/// a stand-in's): a signed-in paired user connects, an unknown user is told why, a signed-out page
/// gets the 401 and leaves the sign-in form alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_mini_app_page_checks_its_launch_over_real_http() {
    let scratch = scratch("tgpage");
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut config = config(&scratch.dir, port, Vec::new());
    config.public_names = vec!["node.example.ts.net".to_string()];
    let chat = config.codex_home.join("chat");
    std::fs::create_dir_all(&chat).unwrap();
    std::fs::write(chat.join("telegram.json"), r#"{"token":"7:tok","consented":1,"users":[42]}"#).unwrap();
    let server = Server::new(config).unwrap();
    let cookie = sign_in(&server).await;
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let app = server::router(server.clone());
    let serving = tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>())
            .with_graceful_shutdown(async { let _ = stopped.await; })
            .await
    });
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let steps = |page: &Value| -> Vec<(String, String, u64, bool)> {
        page["fetches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| (f["method"].as_str().unwrap().to_string(), f["url"].as_str().unwrap().to_string(), f["status"].as_u64().unwrap(), f["sentCookie"].as_bool().unwrap()))
            .collect()
    };

    // A signed-in, paired user: one POST to the launch check, answered 200 with the cookie sent, then the socket.
    let init = telegram_launch("7:tok", 42, now);
    let page = run_bridge_page(port, &init, &cookie, "connected").await;
    assert_eq!(steps(&page), vec![("POST".into(), "/api/telegram/check".into(), 200, true)], "{page}");
    assert_eq!(page["sockets"], 1, "{page}");
    assert_eq!(page["upgraded"], 1, "the server must complete the WebSocket upgrade: {page}");
    assert_eq!(page["socketUrls"], serde_json::json!([format!("wss://node.example.ts.net/ws")]), "{page}");
    assert_eq!(page["socketRefused"], serde_json::json!([]), "{page}");

    // A Telegram user the bot does not know is refused by the server, and the page says why.
    let stranger = telegram_launch("7:tok", 43, now);
    let refused = run_bridge_page(port, &stranger, &cookie, "refused").await;
    assert_eq!(steps(&refused), vec![("POST".into(), "/api/telegram/check".into(), 200, true)], "{refused}");
    assert_eq!(refused["sockets"], 0, "{refused}");
    assert!(refused["body"].as_str().unwrap().contains("not paired"), "{refused}");

    // Signed out: the server answers 401 and the page neither connects nor covers the sign-in form.
    let out = run_bridge_page(port, &init, "", "signedout").await;
    assert_eq!(steps(&out), vec![("POST".into(), "/api/telegram/check".into(), 401, false)], "{out}");
    assert_eq!(out["sockets"], 0, "{out}");
    assert!(out["body"].is_null(), "{out}");

    let _ = stop.send(());
    let _ = serving.await;
}

/// One HTTP/1.1 request over a real TCP connection to the listener `server::serve` opened; the
/// answer is read to the end (`Connection: close`) and split into status, header block and body.
async fn over_tcp(port: u16, method: &str, path: &str, extra: &[(&str, &str)]) -> (u16, String, String) {
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;
    let mut raw = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: 0\r\n");
    for (name, value) in extra {
        raw.push_str(&format!("{name}: {value}\r\n"));
    }
    raw.push_str("\r\n");
    let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    tcp.write_all(raw.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), tcp.read_to_end(&mut answer)).await.unwrap().unwrap();
    let answer = String::from_utf8_lossy(&answer).into_owned();
    let (head, body) = answer.split_once("\r\n\r\n").expect("a complete HTTP answer");
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, head.to_ascii_lowercase(), body.to_string())
}

/// Tracker 57 (audit row 73): a signed-out browser that connects to the running listener gets the
/// locked sign-in page (not the stock placeholder under a 401) and every sidecar route refuses it,
/// each with its own signed-out answer. The Python conformance rows only check their own stand-in.
#[tokio::test(flavor = "multi_thread")]
async fn a_signed_out_browser_gets_the_locked_page_and_each_sidecar_route_refuses_it() {
    let scratch = scratch("signed-out-live");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = Server::new(config(&scratch.dir, port, Vec::new())).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));

    // The front page: 401, an HTML document, the locked UI's markers, none of the app's.
    let (status, head, page) = over_tcp(port, "GET", "/", &[("Accept", "text/html")]).await;
    assert_eq!(status, 401, "{head}");
    assert!(head.contains("content-type: text/html"), "{head}");
    for header in ["x-content-type-options: nosniff", "x-frame-options: deny", "cache-control: no-store"] {
        assert!(head.contains(header), "no {header}: {head}");
    }
    for marker in [
        "lang=\"en\" data-unpaired=\"1\"",
        "data-i18n=\"access.locked.pageTitle\"",
        "data-i18n=\"access.locked.title\"",
        "Sign in to Ragon",
        "href=\"/pair.css\"",
        "data-i18n=\"access.locked.noAccount\"",
    ] {
        assert!(page.contains(marker), "the locked page lacks {marker}: {page}");
    }
    for stock in ["<script", "/assets/", "<!-- password sign-in -->", "Pairing was replaced"] {
        assert!(!page.contains(stock), "the signed-out page carries {stock}: {page}");
    }
    let (status, _, _) = over_tcp(port, "GET", "/index.html", &[]).await;
    assert_eq!(status, 401);

    // Each sidecar route signed out: the image store, the speech and search services, the forge.
    for (method, path) in [
        ("GET", "/images/x.png"),
        ("GET", "/api/images/x"),
        ("POST", "/api/transcribe"),
        ("POST", "/api/search"),
        ("GET", "/forge/"),
        ("GET", "/forge/user/login"),
    ] {
        let origin = format!("http://127.0.0.1:{port}");
        let (status, head, body) = over_tcp(port, method, path, &[("Origin", origin.as_str())]).await;
        assert_eq!(status, 401, "{method} {path}: {head}");
        assert!(head.contains("content-type: text/plain"), "{method} {path}: {head}");
        assert_eq!(body.trim(), server::SIGN_IN_FIRST.trim(), "{method} {path}");
    }
    // From another site the same posts are refused before the sign-in is even asked.
    for path in ["/api/transcribe", "/api/search"] {
        let (status, _, body) = over_tcp(port, "POST", path, &[("Origin", "http://evil.example")]).await;
        assert_eq!(status, 403, "{path}");
        assert_eq!(body.trim(), "Requests from other sites are refused.", "{path}");
    }

    let _ = stop.send(());
    let _ = serving.await;
}

const FOREIGN: &str = "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01";

/// A signed-in page on a server whose configuration has `[features] telemetry` as given, the
/// stand-in app-server, and the folder of the telemetry writer.
async fn traced_page(
    scratch: &Scratch,
    on: bool,
) -> (Browser, tokio::sync::mpsc::UnboundedReceiver<(Value, tokio::sync::mpsc::UnboundedSender<Value>)>, PathBuf, Arc<Server>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = config(&scratch.dir, port, Vec::new());
    std::fs::create_dir_all(&config.codex_home).unwrap();
    std::fs::write(config.codex_home.join("config.toml"), format!("[features]\ntelemetry = {on}\n")).unwrap();
    let app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    let dir = scratch.dir.join("t");
    server.telemetry.set_dir(dir.clone());
    tokio::spawn(server::serve(server.clone(), vec![listener], std::future::pending()));
    let page = traced_tab(&server).await;
    (page, app_server, dir, server)
}

async fn traced_tab(server: &Arc<Server>) -> Browser {
    let port = server.config.port;
    let cookie = sign_in(server).await;
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut upgrade = format!("ws://127.0.0.1:{port}/ws").into_client_request_with_origin(port);
    upgrade.headers_mut().insert(header::COOKIE, cookie.parse().unwrap());
    let (sink, stream) = tokio_tungstenite::client_async(upgrade, tcp).await.unwrap().0.split();
    Browser { sink, stream, next: 0 }
}

/// The records the real store holds, once there are `n`.
async fn stored_spans(dir: &Path, n: usize) -> Vec<Value> {
    let mut found = Vec::new();
    for _ in 0..250 {
        found = telemetry_store::records(dir);
        if found.len() >= n {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the store holds {found:?}, not {n} records");
}

fn turn_request(id: u64, trace: Value) -> Value {
    json!({ "id": id, "method": "turn/start", "trace": trace,
        "params": { "threadId": "thr-1", "input": [{ "type": "text", "text": "grüß private-words" }] } })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pages_turn_is_one_trace_of_the_web_service_whatever_trace_the_page_names() {
    let scratch = scratch("trace-on");
    let _writer = telemetry_store::Store::start(&scratch.dir.join("t"));
    let (mut page, mut app_server, dir, server) = traced_page(&scratch, true).await;
    let started = page.call(json!({ "type": "work/start" })).await;
    assert_eq!(started["result"]["telemetry"], true, "{started}");

    // Another account's trace, one that is none, and none at all: each turn gets a new one, and
    // nothing else of the request changes.
    let mut parents = Vec::new();
    for (id, trace) in [(5, json!({ "traceparent": FOREIGN, "tracestate": "a=b" })), (6, json!({ "traceparent": "00-0-0-01" })), (7, json!("x")), (8, Value::Null)] {
        page.call(json!({ "type": "work/send", "waited_ms": 1500, "message": turn_request(id, trace) })).await;
        let (mut frame, reply) = next_frame(&mut app_server).await;
        let trace = frame.as_object_mut().unwrap().remove("trace").unwrap();
        let mut sent = turn_request(id, Value::Null);
        sent.as_object_mut().unwrap().remove("trace");
        assert_eq!(frame, sent);
        assert_eq!(trace.as_object().unwrap().len(), 1, "{trace}");
        let parent = ragon_log::telemetry::TraceContext::parse(trace["traceparent"].as_str().unwrap()).unwrap();
        assert!(!FOREIGN.contains(&parent.trace_id()) && !FOREIGN.contains(&parent.span_id()));
        parents.push(parent);
        let answer = json!({ "id": id, "result": { "turn": { "id": format!("turn-{id}") } } });
        let end = |status: &str| json!({ "method": "turn/completed", "params": { "threadId": "thr-1", "turn": { "id": format!("turn-{id}"), "status": status } } });
        match id {
            5 => {
                reply.send(answer).unwrap();
                for delta in ["", "private-words", " more"] {
                    reply.send(json!({ "method": "item/agentMessage/delta", "params": { "threadId": "thr-1", "turnId": "turn-5", "itemId": "i", "delta": delta } })).unwrap();
                }
                reply.send(end("completed")).unwrap();
            }
            // The end may overtake the answer.
            6 => { reply.send(end("interrupted")).unwrap(); reply.send(answer).unwrap(); }
            7 => reply.send(json!({ "id": id, "error": { "code": -32600, "message": "private-words" } })).unwrap(),
            _ => reply.send(answer).unwrap(),
        }
        while page.message().await["id"] != id {}
    }
    // Any other request carries nothing.
    page.call(json!({ "type": "work/send", "waited_ms": 3, "message": { "id": 9, "method": "thread/list", "params": {}, "trace": { "traceparent": FOREIGN } } })).await;
    assert_eq!(next_frame(&mut app_server).await.0, json!({ "id": 9, "method": "thread/list", "params": {} }));
    // The page leaves while turn 8 runs.
    page.call(json!({ "type": "work/stop" })).await;

    let mut spans = stored_spans(&dir, 9).await;
    assert_eq!(spans.len(), 9, "{spans:?}");
    // Turn 5 alone answered with words: one event of its root span says how long the first took, from the send.
    let first_word = spans.remove(spans.iter().position(|s| s.get("severity").is_some()).unwrap());
    let submit = spans.iter().find(|s| s["operation"] == "web.submit" && s["trace_id"] == parents[0].trace_id()).unwrap();
    assert_eq!((&first_word["operation"], &first_word["trace_id"], &first_word["span_id"]), (&submit["operation"], &submit["trace_id"], &submit["span_id"]));
    assert_eq!((first_word["severity"].as_str(), first_word.get("outcome")), (Some("info"), None));
    assert!((1_500_000_000..=submit["duration_ns"].as_u64().unwrap()).contains(&first_word["duration_ns"].as_u64().unwrap()), "{first_word}");
    let ends = [("ok", "ok", None), ("ok", "cancelled", None), ("error", "error", Some("invalid_request")), ("ok", "disconnected", None)];
    for (parent, (turn_end, submit_end, kind)) in parents.iter().zip(ends) {
        let of = |operation: &str| {
            let found: Vec<&Value> = spans.iter().filter(|s| s["trace_id"] == parent.trace_id() && s["operation"] == operation).collect();
            assert_eq!(found.len(), 1, "{operation} of {spans:?}");
            found[0]
        };
        let (submit, turn) = (of("web.submit"), of("web.turn"));
        assert_eq!(turn["span_id"], parent.span_id());
        assert_eq!(turn["parent_span_id"], submit["span_id"]);
        assert_eq!(submit.get("parent_span_id"), None);
        assert_eq!((submit["component"].as_str(), turn["component"].as_str()), (Some("web"), Some("web")));
        assert_eq!((turn["outcome"].as_str(), submit["outcome"].as_str()), (Some(turn_end), Some(submit_end)));
        assert_eq!(submit.get("error_kind").and_then(Value::as_str), kind);
        // From the page's send: what it waited is in the submit alone.
        assert!(submit["duration_ns"].as_u64().unwrap() >= 1_500_000_000 && turn["duration_ns"].as_u64().unwrap() < 1_500_000_000, "{spans:?}");
        assert_eq!(turn["ts"].as_u64().unwrap() - submit["ts"].as_u64().unwrap(), 1_500_000_000);
        assert_eq!((submit["bytes"].as_u64(), submit["count"].as_u64()), (Some(20), Some(1)));
    }
    let ids: std::collections::HashSet<String> = parents.iter().map(|p| p.trace_id()).collect();
    assert_eq!(ids.len(), 4);
    assert!(!format!("{spans:?}").contains("private-words"));

    // Another signed-in page has traces of its own, and a wait nobody can have had is not believed.
    let mut other = traced_tab(&server).await;
    other.call(json!({ "type": "work/start" })).await;
    other.call(json!({ "type": "work/send", "waited_ms": 1e300, "traceparent": parents[0].header(), "message": turn_request(5, json!({ "traceparent": parents[0].header() })) })).await;
    let (frame, reply) = next_frame(&mut app_server).await;
    assert!(!frame["trace"]["traceparent"].as_str().unwrap().contains(&parents[0].trace_id()));
    reply.send(json!({ "id": 5, "error": { "code": 1, "message": "no" } })).unwrap();
    let spans = stored_spans(&dir, 11).await;
    assert!(spans[9..].iter().all(|s| s["error_kind"] == "internal" && s["duration_ns"].as_u64().unwrap() < 60_000_000_000), "{spans:?}");

    // The app-server goes away with a turn unanswered.
    other.call(json!({ "type": "work/send", "message": turn_request(6, Value::Null) })).await;
    next_frame(&mut app_server).await.1.send(Value::Null).unwrap();
    let spans = stored_spans(&dir, 13).await;
    assert!(spans[11..].iter().all(|s| s["outcome"] == "disconnected"), "{spans:?}");
}

#[cfg(unix)]
const AT_HOME: &str = "LW_AT_HOME";

/// Runs `test` alone in a process whose home, temporary folder and own folder are in `home`, and which has
/// no air-gap level from the environment.
#[cfg(unix)]
fn passes_at_home(test: &str, home: &Path) {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    for (key, folder) in [
        ("HOME", ""),
        ("CODEX_HOME", ".ragon"),
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_STATE_HOME", ".local/state"),
        ("XDG_RUNTIME_DIR", "run"),
        ("TMPDIR", "tmp"),
    ] {
        std::fs::create_dir_all(home.join(folder)).unwrap();
        child.env(key, home.join(folder));
    }
    let child = child
        .args(["--exact", test, "--include-ignored", "--nocapture"])
        .env(AT_HOME, "1")
        .env_remove(ragon_airgapped::ENV_VAR)
        .env_remove("DREAMFERENCE_CONFIG_PATH")
        .current_dir(home)
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&child.stdout);
    assert!(child.status.success() && out.contains("1 passed"), "{out}{}", String::from_utf8_lossy(&child.stderr));
}

/// #6560: whatever other programs do in the temporary folder, and without a pause.
#[cfg(unix)]
#[test]
fn a_busy_temporary_folder_keeps_no_page_turn_from_its_mark() {
    let busy = scratch("busy");
    let home = busy.dir.join("home");
    quiet_folder::beside_a_busy_program(&busy.dir, || {
        passes_at_home("only_a_turn_in_a_known_folder_without_the_air_gap_says_that_it_may_leave", &home);
    });
}

#[cfg(unix)]
#[test]
fn only_a_turn_in_a_known_folder_without_the_air_gap_says_that_it_may_leave() {
    let home = Scratch { dir: quiet_folder::quiet_base().join(format!("lw-quiet-{}", auth::random_hex(4))) };
    passes_at_home("turns_in_an_unknown_a_known_and_an_air_gapped_folder", &home.dir);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "run by only_a_turn_in_a_known_folder_without_the_air_gap_says_that_it_may_leave"]
async fn turns_in_an_unknown_a_known_and_an_air_gapped_folder() {
    if std::env::var_os(AT_HOME).is_none() {
        return;
    }
    let scratch = Scratch { dir: std::env::temp_dir().join("trace-export") };
    std::fs::create_dir(&scratch.dir).unwrap();
    let _writer = telemetry_store::Store::start(&scratch.dir.join("t"));
    let (mut page, mut app_server, dir, server) = traced_page(&scratch, true).await;
    std::fs::write(server.config.codex_home.join("config.toml"), "[features]\ntelemetry = true\ntelemetry_export = true\n").unwrap();
    page.call(json!({ "type": "work/start" })).await;
    let folder = scratch.dir.join("works-here");
    std::fs::create_dir_all(&folder).unwrap();
    let level = |level: &str| std::fs::write(folder.join("dreamference.toml"), format!("ragon_airgapped = \"{level}\"\n")).unwrap();
    level("off");

    // Nobody told the tab where the thread works; then it hears it; then the folder is air-gapped.
    let mut before = 0;
    for (id, may_leave) in [(5, false), (6, true), (7, false)] {
        if id == 7 {
            level("on");
        }
        page.call(json!({ "type": "work/send", "message": turn_request(id, Value::Null) })).await;
        let (_, reply) = next_frame(&mut app_server).await;
        reply.send(json!({ "id": id, "result": { "turn": { "id": format!("turn-{id}") } } })).unwrap();
        reply.send(json!({ "method": "turn/completed", "params": { "threadId": "thr-1", "turn": { "id": format!("turn-{id}"), "status": "completed" } } })).unwrap();
        let spans = stored_spans(&dir, before + 2).await;
        for span in &spans[before..] {
            assert_eq!(span.get("exportable").is_some(), may_leave, "turn {id}: {span}");
        }
        before = spans.len();
        reply.send(json!({ "id": 100 + id, "result": { "thread": { "id": "thr-1", "cwd": folder }, "cwd": folder } })).unwrap();
        while page.message().await["id"] != 100 + id {}
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn with_telemetry_off_a_pages_turn_carries_no_trace_and_leaves_nothing() {
    let scratch = scratch("trace-off");
    let (mut page, mut app_server, dir, _server) = traced_page(&scratch, false).await;
    let started = page.call(json!({ "type": "work/start" })).await;
    assert_eq!(started["result"].get("telemetry"), None, "{started}");
    page.call(json!({ "type": "work/send", "waited_ms": 5, "message": turn_request(5, json!({ "traceparent": FOREIGN })) })).await;
    let (frame, reply) = next_frame(&mut app_server).await;
    let mut sent = turn_request(5, Value::Null);
    sent.as_object_mut().unwrap().remove("trace");
    assert_eq!(frame, sent);
    reply.send(json!({ "id": 5, "result": { "turn": { "id": "turn-5" } } })).unwrap();
    assert_eq!(page.message().await["id"], 5);
    page.call(json!({ "type": "work/stop" })).await;
    assert!(!dir.exists());
}

/// Places for turns that nothing counts.
struct FreeTurns;

impl ragon_web_server::public::TurnSlots for FreeTurns {
    fn take(&self, _: &str, _: bool) -> Option<u64> {
        Some(0)
    }
    fn give_back(&self, _: u64) {}
    fn named(&self, _: u64, _: &str, _: &str) {}
    fn queued(&self, _: u64) {}
    fn started(&self, _: &str, _: &str) {}
    fn ended(&self, _: &str, _: &str) {}
    fn closed(&self, _: &str) {}
    fn unanswered(&self, _: u64) {}
    fn askable(&self) -> Vec<ragon_web_server::public::Place> {
        Vec::new()
    }
    fn idle(&self, _: &ragon_web_server::public::Place) {}
    fn found(&self, _: &ragon_web_server::public::Place, _: &str) -> bool {
        false
    }
}

/// A phone bridge writes its question from the request and sends no `seen`; its answers still hold
/// only the fields that the request that waits takes (#4204).
#[tokio::test(flavor = "multi_thread")]
async fn a_bridge_answers_with_the_fields_of_the_request_that_waits_alone() {
    let scratch = scratch("bridge-refusal");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = config(&scratch.dir, port, Vec::new());
    let mut app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));
    let (_, token) = auth::add_device(&server.config.state_dir, "signal-bridge").unwrap();
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut upgrade = format!("ws://127.0.0.1:{port}/ws").into_client_request_with_origin(port);
    upgrade.headers_mut().insert(header::COOKIE, format!("{}={token}", auth::DEVICE_COOKIE).parse().unwrap());
    let (websocket, _) = tokio_tungstenite::client_async(upgrade, tcp).await.unwrap();
    let (sink, stream) = websocket.split();
    let mut bridge = Browser { sink, stream, next: 0 };
    assert!(bridge.call(json!({ "type": "work/start" })).await.get("error").is_none());
    let opened = bridge.call(json!({ "type": "work/send", "message": { "id": 1, "method": "configRequirements/read", "params": {} } })).await;
    assert!(opened.get("error").is_none(), "{opened}");
    let (_, reply) = next_frame(&mut app_server).await;

    let wanted = json!({ "network": { "enabled": true } });
    let answer = |id: u64, result: &Value| json!({ "type": "work/send", "message": { "id": id, "result": result } });
    let (grant, none) = (json!({ "permissions": wanted, "scope": "turn" }), json!({ "permissions": {}, "scope": "turn" }));
    let (accept, decline) = (json!({ "decision": "accept" }), json!({ "decision": "decline" }));
    let mixed = json!({ "decision": "decline", "permissions": wanted });
    // What does not fit is refused and leaves the request waiting; the answer after it goes on.
    let [run, change, more] = ["commandExecution", "fileChange", "permissions"].map(|kind| format!("item/{kind}/requestApproval"));
    let cases = [
        (&more, [&mixed, &decline, &accept], &grant),
        (&more, [&mixed, &decline, &accept], &none),
        (&run, [&mixed, &none, &grant], &accept),
        (&run, [&mixed, &none, &grant], &decline),
        (&change, [&mixed, &none, &grant], &decline),
    ];
    for (id, (method, misfits, fits)) in (90..).zip(cases) {
        let request = json!({ "id": id, "method": method, "params": { "threadId": "t1", "turnId": "u1", "itemId": format!("p{id}"), "permissions": wanted } });
        reply.send(request.clone()).unwrap();
        assert_eq!(bridge.message().await, request);
        for result in misfits {
            let refused = bridge.call(answer(id, result)).await;
            assert!(refused["error"].as_str().is_some_and(|why| why.contains("this answer does not fit the request that waits")), "{method} {result}: {refused}");
        }
        assert!(bridge.call(answer(id, fits)).await.get("error").is_none(), "{method} {fits}");
        assert_eq!(next_frame(&mut app_server).await.0, json!({ "id": id, "result": fits }));
    }
    assert!(app_server.try_recv().is_err(), "nothing else reached the app-server");
    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}

/// A messenger's answer follows its question by minutes: the command may have ended meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn a_bridge_accepts_a_command_only_while_it_waits_to_run() {
    let scratch = scratch("bridge-state");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = config(&scratch.dir, port, Vec::new());
    let mut app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));
    let (_, token) = auth::add_device(&server.config.state_dir, "signal-bridge").unwrap();
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut upgrade = format!("ws://127.0.0.1:{port}/ws").into_client_request_with_origin(port);
    upgrade.headers_mut().insert(header::COOKIE, format!("{}={token}", auth::DEVICE_COOKIE).parse().unwrap());
    let (websocket, _) = tokio_tungstenite::client_async(upgrade, tcp).await.unwrap();
    let (sink, stream) = websocket.split();
    let mut bridge = Browser { sink, stream, next: 0 };
    assert!(bridge.call(json!({ "type": "work/start" })).await.get("error").is_none());
    let opened = bridge.call(json!({ "type": "work/send", "message": { "id": 1, "method": "configRequirements/read", "params": {} } })).await;
    assert!(opened.get("error").is_none(), "{opened}");
    let (_, reply) = next_frame(&mut app_server).await;

    let answer = |id: u64, decision: &str| json!({ "type": "work/send", "message": { "id": id, "result": { "decision": decision } } });
    for (id, decision) in [(90, "accept"), (91, "decline")] {
        let item = json!({ "type": "commandExecution", "id": format!("c{id}"), "status": "inProgress", "command": "ls" });
        let about = |method: &str, item: &Value| json!({ "method": method, "params": { "threadId": "t1", "turnId": "u1", "item": item } });
        let request = json!({ "id": id, "method": "item/commandExecution/requestApproval", "params": { "threadId": "t1", "turnId": "u1", "itemId": item["id"], "command": "ls" } });
        let mut ended = item.clone();
        ended["status"] = json!("completed");
        for message in [about("item/started", &item), request, about("item/completed", &ended)] {
            reply.send(message.clone()).unwrap();
            assert_eq!(bridge.message().await, message);
        }
        let response = bridge.call(answer(id, decision)).await;
        if decision == "accept" {
            assert!(response["error"].as_str().is_some_and(|why| why.contains("this request has changed since it was shown")), "{response}");
            assert!(app_server.try_recv().is_err(), "nothing reached the app-server");
            assert!(bridge.call(answer(id, "decline")).await.get("error").is_none(), "a refusal still passes");
        } else {
            assert!(response.get("error").is_none(), "{response}");
        }
        assert_eq!(next_frame(&mut app_server).await.0, json!({ "id": id, "result": { "decision": "decline" } }));
    }
    let _ = stop.send(());
    serving.await.unwrap().unwrap();
}

/// The page may not have heard the last messages yet; the relay has.
#[tokio::test(flavor = "multi_thread")]
async fn an_approval_is_passed_on_only_for_what_its_request_asks_now() {
    let vectors: Value = serde_json::from_str(include_str!("../vectors/approval-scope.json")).unwrap();
    let scratch = scratch("orders");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = config(&scratch.dir, port, Vec::new());
    let mut app_server = fake_app_server(&config.socket).await;
    let server = Server::new(config).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));

    let cookie = sign_in(&server).await;
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut upgrade = format!("ws://127.0.0.1:{port}/ws").into_client_request_with_origin(port);
    upgrade.headers_mut().insert(header::COOKIE, cookie.parse().unwrap());
    let (websocket, _) = tokio_tungstenite::client_async(upgrade, tcp).await.unwrap();
    let (sink, stream) = websocket.split();
    let mut browser = Browser { sink, stream, next: 0 };

    assert!(browser.call(json!({ "type": "work/start" })).await.get("error").is_none());
    browser.call(json!({ "type": "work/send", "message": { "id": 1, "method": "thread/list", "params": {} } })).await;
    let (_, reply) = next_frame(&mut app_server).await;
    let mut accepted = 0;
    for (index, case) in vectors["orders"].as_array().unwrap().iter().enumerate() {
        // Request ids are never used again.
        let id = 100 + index * 2;
        let text = case.to_string().replace("\"f1\"", &format!("\"f-{index}\"")).replace("\"c1\"", &format!("\"c-{index}\""))
            .replace("\"id\":7,", &format!("\"id\":{id},")).replace("\"id\":8,", &format!("\"id\":{},", id + 1)).replace("\"requestId\":7,", &format!("\"requestId\":{id},")).replace("\"requestId\":7}", &format!("\"requestId\":{id}}}"));
        let own: Value = serde_json::from_str(&text).unwrap();
        let answer = |seen: Option<&Value>| {
            let mut message = json!({ "id": id, "result": { "decision": "accept" } });
            if let Some(seen) = seen {
                message["seen"] = seen.clone();
            }
            json!({ "type": "work/send", "message": message })
        };
        for part in ["before", "after"] {
            for message in own[part].as_array().unwrap() {
                reply.send(message.clone()).unwrap();
            }
            let tag = format!("{part}-{index}");
            reply.send(json!({ "method": "said", "params": { "tag": tag } })).unwrap();
            let mut over = false;
            loop {
                let message = browser.message().await;
                over |= message["method"] == "serverRequest/resolved" && message["params"]["requestId"] == id;
                if message["params"]["tag"] == tag.as_str() {
                    break;
                }
            }
            if part == "before" {
                assert!(browser.call(answer(None)).await["error"].is_string(), "{}: without what was shown", case["name"]);
                if case["approve"] == false {
                    assert!(browser.call(answer(Some(&own["seen"]))).await["error"].is_string(), "{}", case["name"]);
                }
            } else if case["waits"] == false {
                assert!(over, "{}", case["name"]);
            }
        }
        assert!(browser.call(answer(None)).await["error"].is_string(), "{}: afterwards, without what was shown", case["name"]);
        let answered = browser.call(answer(Some(&own["seen"]))).await;
        assert_eq!(answered.get("error").is_none(), case["passes"] == true, "{}: {answered}", case["name"]);
        if case["passes"] == true {
            accepted += 1;
            // What the card showed is for this node alone.
            assert_eq!(next_frame(&mut app_server).await.0, json!({ "id": id, "result": { "decision": "accept" } }), "{}", case["name"]);
        }
    }
    assert!(accepted > 5);
    // A grant with a word of refusal beside it is not a refusal: the app-server would read the grant alone.
    let wanted = json!({ "network": { "enabled": true } });
    let request = json!({ "id": 90, "method": "item/permissions/requestApproval", "params": { "threadId": "t1", "turnId": "u1", "itemId": "p", "permissions": wanted } });
    reply.send(request.clone()).unwrap();
    assert_eq!(browser.message().await, request);
    let answer = |result: Value| json!({ "type": "work/send", "message": { "id": 90, "result": result } });
    for word in ["decline", "cancel", "abort", "denied"] {
        let refused = browser.call(answer(json!({ "decision": word, "permissions": wanted }))).await;
        assert!(refused["error"].as_str().is_some_and(|why| why.contains("this answer does not fit the request that waits")), "{word}: {refused}");
    }
    let refusal = json!({ "permissions": {}, "scope": "turn" });
    assert!(browser.call(answer(refusal.clone())).await.get("error").is_none());
    assert_eq!(next_frame(&mut app_server).await.0, json!({ "id": 90, "result": refusal }));
    assert!(app_server.try_recv().is_err(), "nothing else reached the app-server");
    let _ = stop.send(());
    let _ = serving.await;
}

#[tokio::test]
async fn default_silence_is_disabled_in_the_chat_settings_route() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), 3100, Vec::new());
    let user = config.user_config.as_ref().unwrap();
    std::fs::create_dir_all(user.parent().unwrap()).unwrap();
    std::fs::write(user, "[chat]\nanswer_seconds = 45\n").unwrap();
    let server = Server::new(config).unwrap();
    let cookie = sign_in(&server).await;
    let get = request("GET", "/api/chat/settings").header(header::COOKIE, &cookie).body(Body::empty()).unwrap();
    let (status, _, body) = call(&server, get).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let settings: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(settings["newThreadAfterSeconds"], 0, "{body}");
}

/// `GET /api/chat/settings` is what the Signal bridge, which cannot read the home folder, follows: the
/// node's own files, read anew at every request.
#[tokio::test]
async fn the_chat_settings_route_answers_what_the_nodes_own_files_say() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), 3100, Vec::new());
    let user = config.user_config.clone().unwrap();
    std::fs::create_dir_all(user.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&config.codex_home).unwrap();
    std::fs::write(
        &user,
        "[chat]\nnew_thread_after_hours = 2\nanswer_seconds = 90\ntool_calls = 7\ncommand_seconds = 0\n\
         night_report_to = [\"Telegram\"]\nautomation_report_to = [\"matrix\"]\nsync_notices_to = []\n\
         [features]\nmessenger_groups = true\n",
    )
    .unwrap();
    std::fs::write(config.codex_home.join("config.toml"), "[features]\ndesk_work = true\n").unwrap();
    let server = Server::new(config).unwrap();
    let cookie = sign_in(&server).await;
    let get = || request("GET", "/api/chat/settings").header(header::COOKIE, &cookie).body(Body::empty()).unwrap();

    let (status, _, body) = call(&server, get()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).unwrap(),
        serde_json::json!({
            "deskWork": true, "messengerGroups": true, "newThreadAfterSeconds": 7200, "answerSeconds": 90,
            "toolCalls": 7, "commandSeconds": 0, "nightReportTo": ["telegram"],
            "automationReportTo": ["matrix"], "syncNoticesTo": [],
        })
    );

    // The user edits the file: the next request answers it, with no restart.
    std::fs::write(&user, "[chat]\nanswer_seconds = 45\n").unwrap();
    let (_, _, body) = call(&server, get()).await;
    let now: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!((now["answerSeconds"].as_u64(), now["toolCalls"].as_u64(), now["messengerGroups"].as_bool()), (Some(45), Some(25), Some(false)), "{body}");
}
