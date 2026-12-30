//! `/api/views/…`: the account's conversations for the phone bridges (specs/DREAMFERENCE_RAGON_CHAT.md,
//! "Views"), through the real router and a real store in a scratch home. The accounts service and the
//! app-server are stand-ins on loopback. A test binary of its own: it points the home folder at a
//! scratch one, which the air gap's own reader needs.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;

use axum::body::Body;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use futures::SinkExt;
use futures::StreamExt;
use ragon_web_server::ask;
use ragon_web_server::auth;
use ragon_web_server::server;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

const HOST: &str = "127.0.0.1:3100";
/// The user's configuration of a home without accounts, with views on.
const ON: &str = "[accounts]\nenabled = false\n[features]\nmessenger_views = true\n";

/// A home of nobody, for everything that reads the user's own configuration in this process.
fn no_ones_home() {
    static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    HOME.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: every test calls this first, and nothing else in this binary writes the environment.
        unsafe {
            std::env::set_var("HOME", dir.path());
            std::env::set_var("USERPROFILE", dir.path());
            std::env::set_var("CODEX_HOME", dir.path().join(".ragon"));
            std::env::remove_var(ragon_airgapped::ENV_VAR);
            std::env::remove_var("DREAMFERENCE_CONFIG_PATH");
            std::env::remove_var("DREAMFERENCE_ACCOUNTS_ENABLED");
        }
        dir
    });
}

struct Node {
    dir: tempfile::TempDir,
    server: Arc<Server>,
    /// The chat bridge's session and the Signal bridge's device, as cookies.
    chat: String,
    signal: String,
}

fn config(dir: &Path, accounts: &str) -> Config {
    Config { accounts_addr: accounts.to_string(), user_config: Some(dir.join("user.toml")), ..Config::for_test(dir, dir.join("home"), 3100) }
}

async fn node_at(accounts: &str) -> Node {
    no_ones_home();
    let dir = tempfile::Builder::new().prefix("vw").tempdir_in(if cfg!(unix) { PathBuf::from("/tmp") } else { std::env::temp_dir() }).unwrap();
    std::fs::write(dir.path().join("user.toml"), ON).unwrap();
    let server = Server::new(config(dir.path(), accounts)).unwrap();
    let code = auth::issue_login_code(&server.config.state_dir).unwrap();
    let request = Request::get(format!("/login?code={code}&bridge=1")).header(header::HOST, HOST).body(Body::empty()).unwrap();
    let response = server::router(server.clone()).oneshot(request).await.unwrap();
    let chat = response.headers()[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
    let (_, token) = auth::add_device(&server.config.state_dir, "signal-bridge").unwrap();
    let signal = format!("{}={token}", auth::DEVICE_COOKIE);
    Node { dir, server, chat, signal }
}

async fn node() -> Node {
    node_at("127.0.0.1:9").await
}

/// Sends a command with the credential `by`: a cookie, or a key as `Bearer …`.
async fn send(server: &Arc<Server>, by: &str, command: &str, body: Value) -> (StatusCode, Vec<u8>) {
    let name = if by.starts_with("Bearer ") { header::AUTHORIZATION } else { header::COOKIE };
    let mut request = Request::post(format!("/api/views/{command}")).header(header::HOST, HOST).header(header::ORIGIN, format!("http://{HOST}"));
    if !by.is_empty() {
        request = request.header(name, by);
    }
    let response = server::router(server.clone()).oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = response.status();
    (status, axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap().to_vec())
}

fn from(messenger: &str, identity: &str, args: Value) -> Value {
    json!({ "messenger": messenger, "identity": identity, "chat": "private", "args": args })
}

impl Node {
    async fn raw(&self, messenger: &str, command: &str, args: Value) -> (StatusCode, Vec<u8>) {
        let by = if messenger == "signal" { &self.signal } else { &self.chat };
        send(&self.server, by, command, from(messenger, "owner", args)).await
    }

    async fn run(&self, messenger: &str, command: &str, args: Value) -> (StatusCode, Value) {
        let (status, body) = self.raw(messenger, command, args).await;
        (status, serde_json::from_slice(&body).unwrap_or_else(|_| panic!("{command}: {}", String::from_utf8_lossy(&body))))
    }

    async fn ok(&self, messenger: &str, command: &str, args: Value) -> Value {
        let (status, value) = self.run(messenger, command, args).await;
        assert_eq!(status, StatusCode::OK, "{messenger} {command}: {value}");
        value
    }

    /// An Ask thread's folder, as `thread/start` leaves it.
    fn thread(&self, id: &str) -> PathBuf {
        let root = self.server.ask_root();
        let folder = ask::new_folder_for(&root, "chat").unwrap();
        ask::link_thread(&root, id, &folder).unwrap();
        folder
    }

    async fn talk(&self, messenger: &str, text: &str, thread: &str) {
        let turn = self.ok(messenger, "say", json!({ "text": text })).await["turn"].clone();
        self.ok(messenger, "bind", json!({ "turn": turn, "thread": thread })).await;
        self.ok(messenger, "finish", json!({ "turn": turn, "text": format!("{text} answered") })).await;
    }

    /// An app-server that answers `thread/delete` with `refusal`, if there is one, and the threads it was asked to delete.
    fn app_server(&self, refusal: Arc<Mutex<Option<&'static str>>>) -> Arc<Mutex<Vec<String>>> {
        let listener = ragon_web_server::app_server::TestListener::bind(&self.server.config.socket).unwrap();
        let deleted = Arc::new(Mutex::new(Vec::new()));
        let seen = deleted.clone();
        tokio::spawn(async move {
            while let Ok(stream) = listener.accept().await {
                let (refusal, seen) = (refusal.clone(), seen.clone());
                tokio::spawn(async move {
                    let Ok(mut socket) = tokio_tungstenite::accept_async(stream).await else { return };
                    while let Some(Ok(Message::Text(text))) = socket.next().await {
                        let asked: Value = serde_json::from_str(text.as_str()).unwrap();
                        let mut answer = json!({ "id": asked["id"], "result": {} });
                        if asked["method"] == "thread/delete" {
                            seen.lock().unwrap().push(asked["params"]["threadId"].as_str().unwrap().to_string());
                            if let Some(message) = *refusal.lock().unwrap() {
                                answer = json!({ "id": asked["id"], "error": { "code": -32600, "message": message } });
                            }
                        }
                        if !asked["id"].is_null() {
                            socket.send(Message::Text(answer.to_string().into())).await.unwrap();
                        }
                    }
                });
            }
        });
        deleted
    }
}

fn holds(answer: &Value, expected: &Value) -> bool {
    match (answer, expected) {
        (Value::Object(answer), Value::Object(expected)) => expected.iter().all(|(key, value)| answer.get(key).is_some_and(|got| holds(got, value))),
        (Value::Array(answer), Value::Array(expected)) => answer.len() == expected.len() && answer.iter().zip(expected).all(|(got, value)| holds(got, value)),
        _ => answer == expected,
    }
}

/// The accounts service: a key's profile, or a refusal.
async fn accounts(profiles: Arc<Mutex<Vec<(&'static str, Value)>>>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = Vec::new();
            let mut part = [0u8; 2048];
            while !request.windows(4).any(|end| end == b"\r\n\r\n") {
                match stream.read(&mut part).await {
                    Ok(n) if n > 0 => request.extend_from_slice(&part[..n]),
                    _ => break,
                }
            }
            let request = String::from_utf8_lossy(&request).into_owned();
            let profile = profiles.lock().unwrap().iter().find(|(key, _)| request.contains(&format!("Bearer {key}\r\n"))).map(|(_, profile)| profile.clone());
            let (status, body) = profile.map_or(("401 Unauthorized", json!({})), |profile| ("200 OK", profile));
            let body = body.to_string();
            let _ = stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
        }
    });
    addr
}

fn binding(user: &str, messenger: &str, identity: &str) -> Value {
    let name = format!("bridge-{}", &auth::sha256_hex(&format!("{messenger}\0{identity}"))[..16]);
    json!({ "username": user, "user_id": user, "role": "user", "key_name": name, "binding_verified": true })
}

fn serve_account(server: &Server, user: &str) {
    std::fs::write(server.config.state_dir.join(server::SERVED_ACCOUNT), json!({ "user_id": user, "username": user }).to_string()).unwrap();
}

#[tokio::test]
async fn without_the_switch_every_command_is_absent_and_nothing_is_written() {
    let node = node().await;
    for text in ["", "[accounts]\nenabled = false\n[features]\nmessenger_views = false\n"] {
        std::fs::write(node.dir.path().join("user.toml"), text).unwrap();
        assert_eq!(node.run("signal", "open", json!({})).await, (StatusCode::NOT_FOUND, json!({ "error": "off" })));
    }
    assert!(!node.server.config.codex_home.join("chat/views").exists());
    // Accounts are on unless the configuration says otherwise, and then a bridge's session is no binding.
    std::fs::write(node.dir.path().join("user.toml"), "[features]\nmessenger_views = true\n").unwrap();
    assert_eq!(node.run("signal", "open", json!({})).await.0, StatusCode::UNAUTHORIZED);
    std::fs::write(node.dir.path().join("user.toml"), ON).unwrap();
    assert_eq!(node.ok("signal", "open", json!({})).await["session"], 0);
}

/// The two bridges of one user, each with its own credential, share one Coordinatr and one list.
#[tokio::test]
async fn the_common_sequence_holds_over_http() {
    let node = node().await;
    let deleted = node.app_server(Arc::default());
    for thread in ["thread-home", "thread-trip"] {
        let folder = node.thread(thread);
        std::fs::create_dir(folder.join("out")).unwrap();
        for name in ["photo.png", "out/report.pdf"] {
            std::fs::write(folder.join(name), name).unwrap();
        }
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../vectors/messenger-views.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for (n, step) in fixture["steps"].as_array().unwrap().iter().enumerate() {
        let (messenger, command) = (step["view"].as_str().unwrap(), step["command"].as_str().unwrap());
        let (status, body) = node.raw(messenger, command, step["args"].clone()).await;
        if command == "file" && step.get("refuse").is_none() {
            assert_eq!(String::from_utf8_lossy(&body), step["expect"]["name"].as_str().unwrap(), "step {n}: {step}");
            continue;
        }
        let value: Value = serde_json::from_slice(&body).unwrap();
        match step.get("refuse") {
            Some(code) => assert!(!status.is_success() && value["error"] == *code, "step {n}: {step}\nanswered {status} {value}"),
            None => assert!(status.is_success() && holds(&value, &step["expect"]), "step {n}: {step}\nanswered {status} {value}"),
        }
    }
    assert_eq!(*deleted.lock().unwrap(), ["thread-trip", "thread-home"]);

    // Another start of the service finds the same list.
    let again = Server::new(config(node.dir.path(), "127.0.0.1:9")).unwrap();
    let (_, token) = auth::add_device(&again.config.state_dir, "signal-bridge").unwrap();
    let (_, body) = send(&again, &format!("{}={token}", auth::DEVICE_COOKIE), "threads", from("signal", "owner", json!({}))).await;
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["threads"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn only_a_bridge_opens_a_view_and_only_for_its_own_messenger() {
    let node = node().await;
    let owner = format!("{}={}", auth::SESSION_COOKIE, node.server.mint_internal_session());
    for (by, messenger, expected) in [
        ("", "telegram", StatusCode::UNAUTHORIZED),
        (owner.as_str(), "telegram", StatusCode::UNAUTHORIZED),
        (node.signal.as_str(), "telegram", StatusCode::UNAUTHORIZED),
        (node.chat.as_str(), "signal", StatusCode::UNAUTHORIZED),
        (node.chat.as_str(), "app", StatusCode::UNAUTHORIZED),
        (node.chat.as_str(), "telegram", StatusCode::OK),
        (node.signal.as_str(), "signal", StatusCode::OK),
    ] {
        assert_eq!(send(&node.server, by, "open", from(messenger, "owner", json!({}))).await.0, expected, "{messenger}");
    }
}

/// Every private command from a group, and from a chat that does not say what it is.
#[tokio::test]
async fn a_group_reads_and_changes_nothing() {
    let node = node().await;
    node.thread("t-1");
    node.talk("telegram", "opal", "t-1").await;
    let before = node.ok("telegram", "history", json!({})).await;
    for chat in [json!("group"), Value::Null] {
        for command in ["open", "say", "home", "new", "use", "threads", "history", "find", "file", "forget", "delete", "name", "status", "stop", "answer", "notices", "close"] {
            let mut body = from("telegram", "owner", json!({ "n": 0, "text": "opal", "confirm": "FORGET" }));
            body["chat"] = chat.clone();
            let (status, answer) = send(&node.server, &node.chat, command, body).await;
            assert_eq!((status, String::from_utf8(answer).unwrap()), (StatusCode::FORBIDDEN, r#"{"error":"private_chats_only"}"#.to_string()), "{command}");
        }
    }
    assert_eq!(node.ok("telegram", "history", json!({})).await, before);
}

#[tokio::test]
async fn with_accounts_only_the_live_binding_of_this_very_chat_opens_its_accounts_conversations() {
    let profiles = Arc::new(Mutex::new(vec![
        ("sk-ragon-ann-tg", binding("ann", "telegram", "42")),
        ("sk-ragon-ann-sig", binding("ann", "signal", "+15550001")),
        ("sk-ragon-bea-tg", binding("bea", "telegram", "43")),
        ("sk-ragon-ann", json!({ "username": "ann", "user_id": "ann", "role": "user", "binding_verified": false })),
    ]));
    let node = node_at(&accounts(profiles.clone()).await).await;
    serve_account(&node.server, "ann");
    let ask = |key: &str, messenger: &str, identity: &str, command: &'static str, args: Value| {
        let (server, by, body) = (node.server.clone(), format!("Bearer {key}"), from(messenger, identity, args));
        async move {
            let (status, body) = send(&server, &by, command, body).await;
            (status, serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null))
        }
    };
    assert_eq!(ask("sk-ragon-ann-tg", "telegram", "42", "say", json!({ "text": "opal" })).await.0, StatusCode::OK);
    let (_, seen) = ask("sk-ragon-ann-sig", "signal", "+15550001", "history", json!({})).await;
    assert_eq!(seen["messages"][0]["text"], "opal", "her other messenger shows it");

    // The key names its chat: it is no other messenger's, and no other person's.
    for (messenger, identity) in [("matrix", "42"), ("telegram", "43"), ("signal", "+15550001")] {
        assert_eq!(ask("sk-ragon-ann-tg", messenger, identity, "history", json!({})).await, (StatusCode::FORBIDDEN, json!({ "error": "not_this_binding" })));
    }
    assert_eq!(ask("sk-ragon-ann", "telegram", "42", "history", json!({})).await.0, StatusCode::UNAUTHORIZED, "a person's own key");
    assert_eq!(ask("sk-ragon-bea-tg", "telegram", "43", "history", json!({})).await.0, StatusCode::FORBIDDEN, "another account's binding");
    let (status, _) = send(&node.server, &node.chat, "history", from("telegram", "42", json!({}))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "a bridge's session is no binding");

    // The same home for another account: a Coordinatr of its own.
    serve_account(&node.server, "bea");
    let (_, other) = ask("sk-ragon-bea-tg", "telegram", "43", "history", json!({})).await;
    assert_eq!((&other["session"], &other["messages"]), (&json!(0), &json!([])));

    serve_account(&node.server, "ann");
    profiles.lock().unwrap().retain(|(key, _)| *key != "sk-ragon-ann-tg");
    assert_eq!(ask("sk-ragon-ann-tg", "telegram", "42", "history", json!({})).await.0, StatusCode::UNAUTHORIZED, "a revoked binding");
}

/// One session at `on` by its own folder and one at `off`, read by the real resolver.
#[tokio::test]
async fn a_folder_at_on_keeps_its_session_from_messengers_that_leave_the_machine() {
    let node = node().await;
    let closed = node.thread("t-closed");
    node.thread("t-open");
    node.talk("matrix", "plain opal", "t-open").await;
    node.ok("matrix", "new", json!({})).await;
    node.talk("matrix", "secret opal", "t-closed").await;
    std::fs::write(closed.join("dreamference.toml"), "ragon_airgapped = \"on\"\n").unwrap();

    let listed = node.ok("telegram", "threads", json!({})).await;
    assert_eq!(listed["threads"].as_array().unwrap().len(), 1, "{listed}");
    let found = node.ok("telegram", "find", json!({ "text": "opal" })).await;
    assert_eq!(found["found"].as_array().unwrap().len(), 2, "{found}");
    assert!(!format!("{listed}{found}").contains("secret"));
    assert_eq!(node.run("telegram", "use", json!({ "n": 1 })).await, (StatusCode::NOT_FOUND, json!({ "error": "not_found" })));
    assert_eq!(node.ok("matrix", "threads", json!({})).await["threads"].as_array().unwrap().len(), 2, "Matrix stays on the machine");

    // A thread whose folder is gone has no level to read: withheld too.
    std::fs::remove_dir_all(&closed).unwrap();
    assert_eq!(node.ok("telegram", "threads", json!({})).await["threads"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn forget_deletes_the_agents_thread_first_and_keeps_everything_when_that_fails() {
    let node = node().await;
    let refusal = Arc::new(Mutex::new(Some("failed to delete thread: busy")));
    let deleted = node.app_server(refusal.clone());
    let folder = node.thread("t-home");
    std::fs::write(folder.join("note.txt"), "opal").unwrap();
    node.talk("signal", "opal", "t-home").await;
    assert_eq!(node.ok("signal", "forget", json!({ "confirm": "FORGET" })).await["erased"], false);
    assert_eq!(node.ok("signal", "history", json!({})).await["messages"].as_array().unwrap().len(), 2);
    assert!(folder.join("note.txt").exists());

    // One the app-server no longer knows is deleted: an erasure cut short can be asked for again.
    *refusal.lock().unwrap() = Some("thread not found: t-home");
    assert_eq!(node.ok("signal", "forget", json!({ "confirm": "FORGET" })).await["erased"], true);
    assert_eq!(node.ok("signal", "history", json!({})).await["messages"], json!([]));
    assert!(!folder.exists());
    assert_eq!(*deleted.lock().unwrap(), ["t-home", "t-home"]);

    // A fork works on in the folder it shares.
    *refusal.lock().unwrap() = None;
    let folder = node.thread("t-next");
    ask::link_thread(&node.server.ask_root(), "t-fork", &folder).unwrap();
    node.talk("signal", "again", "t-next").await;
    assert_eq!(node.ok("signal", "forget", json!({ "confirm": "FORGET" })).await["erased"], true);
    assert!(folder.exists());
    assert_eq!(ask::folder_of(&node.server.ask_root(), "t-next"), None);
}

#[tokio::test]
async fn a_night_report_reaches_every_messenger_once_with_its_own_time() {
    let node = node().await;
    let reports = server_night(&node).join("reports");
    std::fs::create_dir_all(&reports).unwrap();
    std::fs::write(reports.join("2026-12-01.md"), "old").unwrap();
    for messenger in ["signal", "telegram"] {
        node.ok(messenger, "open", json!({})).await;
        assert_eq!(node.ok(messenger, "notices", json!({})).await["notes"], json!([]), "an old report is no news");
    }
    let new = reports.join("2026-12-02.md");
    std::fs::write(&new, "two tasks done").unwrap();
    let written = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    std::fs::File::options().write(true).open(&new).unwrap().set_modified(written).unwrap();
    for messenger in ["signal", "telegram"] {
        let notes = node.ok(messenger, "notices", json!({})).await["notes"].clone();
        assert_eq!(notes.as_array().unwrap().len(), 1, "{notes}");
        assert_eq!((&notes[0]["text"], &notes[0]["at"]), (&json!("two tasks done"), &json!(1_700_000_000_000u64)));
        node.ok(messenger, "seen", json!({ "note": notes[0]["n"] })).await;
        assert_eq!(node.ok(messenger, "notices", json!({})).await["notes"], json!([]));
    }
    assert_eq!(node.ok("signal", "history", json!({})).await["messages"][0]["by"], "night");
}

fn server_night(node: &Node) -> PathBuf {
    node.server.config.codex_home.join("night")
}

/// The store sits behind the web service: neither bridge may use it on its own.
#[test]
fn only_the_web_service_declares_the_store() {
    let declares = |name: &str| {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(name).join("Cargo.toml");
        let manifest: toml::Table = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display())).parse().unwrap();
        manifest.to_string().contains("ragon-views")
    };
    assert!(declares("web"));
    assert!(!declares("chat") && !declares("signal"));
}
