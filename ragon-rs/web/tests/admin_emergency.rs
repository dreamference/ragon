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
    for peer in ["192.168.1.20", "100.64.0.5"] {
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
