//! A sign-in through the real app-server, as the desktop app, the terminal's first-run screen and the
//! editors ask for it: the launcher's own start (`auth::start`), then Codex's app-server on standard
//! input and output, against a stub primary behind TLS. Tracker #5660.

#![recursion_limit = "256"]

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;
#[path = "support/tls_gate.rs"]
#[allow(dead_code)]
mod tls_gate;

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ragon_launcher::auth::{commands, pin, store};
use serde_json::{Value, json};

const GATE: &str = "RAGON_TEST_APP_SERVER_GATE";
/// Set for an app-server that no launcher confirmed a primary for.
const UNCONFIRMED: &str = "RAGON_TEST_APP_SERVER_UNCONFIRMED";
const STACK: usize = 16 * 1024 * 1024;
const WAIT: Duration = Duration::from_secs(60);
const KEY: &str = "sk-ragon-fixture";

/// The child's half: a start of the launcher, then the app-server. Without the variable this is no test.
#[core::prelude::v1::test]
fn app_server_child() {
    let Ok(gate) = std::env::var(GATE) else { return };
    // The test harness has begun a line of its own.
    println!();
    let serve = async move {
        let home = codex_utils_home_dir::find_codex_home().unwrap().to_path_buf();
        if std::env::var_os(UNCONFIRMED).is_none() {
            ragon_launcher::auth::start(&gate, &home, false).await.unwrap();
        }
        let paths = codex_arg0::Arg0DispatchPaths { codex_self_exe: std::env::current_exe().ok(), ..Default::default() };
        let options = codex_app_server::AppServerRuntimeOptions {
            plugin_startup_tasks: codex_app_server::PluginStartupTasks::Skip,
            ..Default::default()
        };
        codex_app_server::run_main_with_transport_options(
            paths,
            Default::default(),
            Default::default(),
            false,
            false,
            codex_app_server::AppServerTransport::Stdio,
            codex_protocol::protocol::SessionSource::VSCode,
            Default::default(),
            options,
        )
        .await
        .unwrap();
    };
    let run = move || {
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().thread_stack_size(STACK).build().unwrap();
        runtime.block_on(serve);
        std::process::exit(0);
    };
    let _ = std::thread::Builder::new().stack_size(STACK).spawn(run).unwrap().join();
    std::process::exit(1);
}

/// A stub primary, and who it signs in.
struct Stub {
    gate: String,
    /// The account and the primary that the next grant names.
    grants: Arc<Mutex<(String, String)>>,
    /// While set, nothing answers at the primary's address.
    away: Arc<AtomicBool>,
    /// While set, the primary knows `KEY` no longer.
    revoked: Arc<AtomicBool>,
    /// How often users/me was asked about `KEY`.
    asked: Arc<AtomicUsize>,
}

fn field(body: &str, name: &str) -> String {
    let json: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    if let Some(value) = json[name].as_str() {
        return value.to_string();
    }
    let pair = body.split('&').find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='));
    pair.unwrap_or_default().replace("%3A", ":")
}

fn tokens(user: &str, org: &str, turn: usize) -> Value {
    use base64::Engine;
    let enc = |v: Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string());
    let claims = json!({
        "sub": format!("uid-{user}"), "preferred_username": user, "email": format!("{user}@example.com"),
        "https://ragon.dev/auth": {"org": org},
        "https://api.openai.com/auth": {"chatgpt_plan_type": "user", "chatgpt_account_id": format!("uid-{user}")},
    });
    let id = format!("{}.{}.sig", enc(json!({"alg": "none"})), enc(claims));
    json!({"id_token": id, "access_token": format!("at.{user}.{turn}"), "refresh_token": format!("rt.{user}.{org}.{turn}")})
}

impl Stub {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let plain = format!("http://{}", listener.local_addr().unwrap());
        let grants = Arc::new(Mutex::new(("ann".to_string(), "p1".to_string())));
        let away = Arc::new(AtomicBool::new(false));
        let (revoked, asked) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
        let (next, silent) = (grants.clone(), away.clone());
        let (ended, count) = (revoked.clone(), asked.clone());
        std::thread::spawn(move || {
            for (turn, stream) in listener.incoming().enumerate() {
                let Ok(mut stream) = stream else { break };
                if silent.load(Ordering::SeqCst) {
                    continue;
                }
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                if reader.read_line(&mut request).unwrap_or(0) == 0 {
                    continue;
                }
                let (mut length, mut bearer) = (0usize, String::new());
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("authorization")
                    {
                        bearer = value.trim().trim_start_matches("Bearer ").to_string();
                    }
                }
                let mut body = vec![0u8; length];
                if reader.read_exact(&mut body).is_err() {
                    continue;
                }
                let body = String::from_utf8_lossy(&body).into_owned();
                let path = request.split_whitespace().nth(1).unwrap_or_default();
                let (user, org) = next.lock().unwrap().clone();
                let grant = field(&body, "grant_type");
                if path == "/ragon/v1/users/me" && bearer == KEY {
                    count.fetch_add(1, Ordering::SeqCst);
                }
                let (status, answer) = match path {
                    "/ragon/v1/info" => (200, json!({"node_id": "p1", "node_name": "box", "primary_id": "p1", "primary_name": "main-box", "accounts": true, "follows": null})),
                    "/ragon/v1/setup" => (200, json!({"setup": false, "accounts": true, "password_login": true, "local": false, "node": "main-box", "company": true})),
                    "/api/accounts/deviceauth/usercode" => (200, json!({"device_auth_id": "d1", "user_code": "ABCD-1234", "interval": "0"})),
                    "/api/accounts/deviceauth/token" => (200, json!({"authorization_code": "ac", "code_challenge": "cc", "code_verifier": "cv"})),
                    "/oauth/token" if grant == "refresh_token" => {
                        let former = field(&body, "refresh_token");
                        let mut parts = former.split('.').skip(1);
                        (200, tokens(parts.next().unwrap_or_default(), parts.next().unwrap_or_default(), turn))
                    }
                    "/oauth/token" if matches!(grant.as_str(), "authorization_code" | "password") => (200, tokens(&user, &org, turn)),
                    "/oauth/token" => (400, json!({"error": "unsupported_grant_type"})),
                    "/oauth/revoke" => (200, json!({})),
                    // A key that says how it is answered, the one key that is known, and no other.
                    "/ragon/v1/users/me" => match bearer.strip_prefix("sk-ragon-answers-") {
                        Some(status) => (status.parse().unwrap(), json!({})),
                        None if bearer == KEY && !ended.load(Ordering::SeqCst) => (200, json!({"username": "bot", "role": "user"})),
                        None if bearer.starts_with("at.") => (200, json!({"username": user, "role": "user"})),
                        None => (401, json!({"error": "invalid_token"})),
                    },
                    // As model_gate_compat.py answers it: `account/read` looks its account up here.
                    "/backend-api/wham/accounts/check" => {
                        let entry = |user: &str| json!({"id": format!("uid-{user}"), "workspace_backend_origin": "NO_CONSTRAINT", "account_routing_override": "NO_CONSTRAINT"});
                        (200, json!({"accounts": [entry("ann"), entry("bob"), entry("cid")]}))
                    }
                    _ => (404, json!({})),
                };
                let text = answer.to_string();
                let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
            }
        });
        let front = tls_gate::TlsGate::before(&plain);
        // SAFETY: each test runs in a process of its own. The app-servers it starts inherit this.
        unsafe { std::env::set_var("RAGON_CLUSTER_FINGERPRINT", pin::fingerprint(&front.ca_pem)) };
        Self { gate: front.gate, grants, away, revoked, asked }
    }

    fn grant(&self, user: &str, org: &str) {
        *self.grants.lock().unwrap() = (user.to_string(), org.to_string());
    }

    /// A command of the launcher in another terminal of the same user.
    async fn launcher(&self, home: &Path, command: &str, args: &[&str]) {
        let args: Vec<String> = args.iter().map(ToString::to_string).collect();
        let (mut input, mut out) = (std::io::empty(), Vec::new());
        let mut io = commands::Io { input: &mut input, out: &mut out, tty: false };
        let done = commands::run(command, &args, &self.gate, home, &mut io).await.unwrap();
        assert_eq!(done.code, 0, "{}", String::from_utf8_lossy(&out));
    }
}

/// A home whose Codex settings name the stub, as the launcher writes them.
fn home(stub: &Stub) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let gate = &stub.gate;
    let config = format!(
        "model = \"test\"\nmodel_provider = \"ragon\"\nchatgpt_base_url = \"{gate}/backend-api/\"\n\n\
         [model_providers.ragon]\nname = \"main-box\"\nbase_url = \"{gate}/v1\"\nwire_api = \"responses\"\n\
         requires_openai_auth = true\nsupports_websockets = false\n"
    );
    std::fs::write(home.path().join("config.toml"), config).unwrap();
    home
}

/// The two files of a sign-in, as they are.
fn files(home: &Path) -> [Option<Vec<u8>>; 2] {
    ["primary.json", "auth.json"].map(|name| std::fs::read(home.join(name)).ok())
}

fn stored(home: &Path) -> Value {
    std::fs::read(home.join("auth.json")).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or(Value::Null)
}

/// The app-server, spoken to as an app does.
struct App {
    child: Child,
    input: ChildStdin,
    lines: Receiver<Value>,
    notes: VecDeque<Value>,
    asked: u64,
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl App {
    fn open(stub: &Stub, home: &Path) -> Self {
        Self::started(stub, home, &[])
    }

    fn started(stub: &Stub, home: &Path, more: &[(&str, &str)]) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "app_server_child", "--nocapture"])
            .env(GATE, &stub.gate)
            .env("CODEX_HOME", home)
            .envs(more.iter().copied())
            .current_dir(home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (input, output) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let (send, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if let Ok(message @ Value::Object(_)) = serde_json::from_str(&line)
                    && send.send(message).is_err()
                {
                    break;
                }
            }
        });
        let mut app = Self { child, input, lines, notes: VecDeque::new(), asked: 0 };
        let client = json!({"clientInfo": {"name": "ragon_test", "title": null, "version": "0"}, "capabilities": {"experimentalApi": true}});
        app.ask("initialize", client).unwrap();
        writeln!(app.input, "{}", json!({"method": "initialized"})).unwrap();
        app
    }

    /// One request; the refusal's text when it is refused.
    fn ask(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.asked += 1;
        writeln!(self.input, "{}", json!({"id": self.asked, "method": method, "params": params})).unwrap();
        loop {
            let message = self.lines.recv_timeout(WAIT).unwrap_or_else(|error| panic!("no answer to {method}: {error}"));
            if message["id"] != self.asked {
                self.notes.push_back(message);
            } else if message["error"].is_object() {
                return Err(message["error"]["message"].as_str().unwrap_or_default().to_string());
            } else {
                return Ok(message["result"].clone());
            }
        }
    }

    /// The end of the sign-in `login` as the app is told it.
    fn completed(&mut self, login: &Value) -> Result<(), String> {
        loop {
            let note = self.notes.pop_front().unwrap_or_else(|| self.lines.recv_timeout(WAIT).expect("the sign-in never ended"));
            if note["method"] == "account/login/completed" && note["params"]["loginId"] == *login {
                return match note["params"]["success"].as_bool() {
                    Some(true) => Ok(()),
                    _ => Err(note["params"]["error"].as_str().unwrap_or_default().to_string()),
                };
            }
        }
    }

    fn device_code(&mut self) -> Result<(), String> {
        let begun = self.ask("account/login/start", json!({"type": "chatgptDeviceCode"}))?;
        assert_eq!(begun["userCode"], "ABCD-1234");
        self.completed(&begun["loginId"])
    }

    fn api_key(&mut self, key: &str) -> Result<(), String> {
        self.ask("account/login/start", json!({"type": "apiKey", "apiKey": key})).map(drop)
    }

    /// The account as the app shows it: an address, `key`, or nothing.
    fn account(&mut self, renew: bool) -> String {
        let account = self.ask("account/read", json!({"refreshToken": renew})).unwrap()["account"].clone();
        match account["type"].as_str() {
            Some("apiKey") => "key".to_string(),
            Some(_) => account["email"].as_str().unwrap_or_default().to_string(),
            None => String::new(),
        }
    }
}

#[test]
fn app_server_device_code_and_api_key_login_persist_from_a_signed_out_start() {
    let stub = Stub::start();
    let device = home(&stub);
    let mut app = App::open(&stub, device.path());
    assert_eq!(app.account(false), "");
    let by_code = app.device_code().map(|()| app.account(false));
    let key = home(&stub);
    let mut other = App::open(&stub, key.path());
    assert_eq!(other.account(false), "");
    let by_key = other.api_key(KEY).map(|()| other.account(false));
    assert_eq!((by_code, by_key), (Ok("ann@example.com".to_string()), Ok("key".to_string())));

    assert_eq!(stored(key.path())["OPENAI_API_KEY"], KEY);
    let bound = store::primary(key.path()).unwrap().unwrap();
    assert_eq!((bound.primary_id.as_str(), bound.kind), ("p1", Some(store::Kind::Key)));
    let bound = store::primary(device.path()).unwrap().unwrap();
    assert_eq!((bound.primary_id.as_str(), bound.kind), ("p1", Some(store::Kind::Account)));

    // The same client renews the sign-in, and the next start has it.
    let first = stored(device.path())["tokens"]["access_token"].clone();
    assert_eq!(app.account(true), "ann@example.com");
    let renewed = stored(device.path())["tokens"]["access_token"].clone();
    assert!(renewed.is_string() && renewed != first, "{first} {renewed}");
    assert_eq!(store::primary(device.path()).unwrap().unwrap().generation, bound.generation);
    drop((app, other));
    assert_eq!(App::open(&stub, device.path()).account(false), "ann@example.com");
    assert_eq!(App::open(&stub, key.path()).account(false), "key");
}

/// The control: this way in has its own request, which the launcher answers.
#[test]
fn app_server_password_login_persists_from_a_signed_out_start() {
    let stub = Stub::start();
    let home = home(&stub);
    let mut app = App::open(&stub, home.path());
    app.ask("account/ragon/signIn", json!({"mode": "signIn", "username": "ann", "password": "pw"})).unwrap();
    assert_eq!(app.account(false), "ann@example.com");
    assert_eq!(stored(home.path())["tokens"]["refresh_token"].as_str().unwrap().split('.').nth(1), Some("ann"));
}

/// Codex's callback server listens on port 1455 of the machine, or 1457, and ends the one that is there.
#[test]
#[ignore = "takes the machine's fixed sign-in port: two runs at once end each other's sign-in"]
async fn app_server_browser_login_persists_from_a_signed_out_start() {
    let stub = Stub::start();
    let home = home(&stub);
    let mut app = App::open(&stub, home.path());
    let begun = app.ask("account/login/start", json!({"type": "chatgpt"})).unwrap();
    let url = reqwest::Url::parse(begun["authUrl"].as_str().unwrap()).unwrap();
    let query = |name: &str| url.query_pairs().find(|(key, _)| key == name).unwrap().1.into_owned();
    let mut back = reqwest::Url::parse(&query("redirect_uri")).unwrap();
    back.query_pairs_mut().append_pair("code", "ac").append_pair("state", &query("state"));
    let browser = reqwest::Client::builder().no_proxy().build().unwrap();
    let page = browser.get(back).send().await.unwrap().text().await.unwrap();
    assert_eq!(app.completed(&begun["loginId"]), Ok(()), "{page}");
    assert_eq!(app.account(false), "ann@example.com");
    assert_eq!(stored(home.path())["tokens"]["refresh_token"].as_str().unwrap().split('.').nth(1), Some("ann"));
}

#[test]
fn an_answer_of_another_primary_is_not_stored() {
    let stub = Stub::start();
    let home = home(&stub);
    let mut app = App::open(&stub, home.path());
    let before = files(home.path());
    stub.grant("ann", "p2");
    let refused = app.device_code().unwrap_err();
    assert!(refused.contains("does not match the confirmed primary"), "{refused}");
    assert_eq!(files(home.path()), before);
    assert_eq!(app.account(false), "");
    // The primary's own answer is stored afterwards.
    stub.grant("ann", "p1");
    assert_eq!(app.device_code(), Ok(()));
    assert_eq!(app.account(false), "ann@example.com");
}

/// A terminal confirmed another primary while the app was open: the app does not take its place.
#[test]
fn a_record_of_another_primary_stays() {
    let stub = Stub::start();
    let home = home(&stub);
    let mut app = App::open(&stub, home.path());
    let mut other = store::primary(home.path()).unwrap().unwrap();
    assert_eq!((other.primary_id.as_str(), other.kind), ("p1", None));
    (other.primary_id, other.primary_name, other.authority_sha256) = ("p2".into(), "other-box".into(), "cd".repeat(32));
    std::fs::write(home.path().join("primary.json"), serde_json::to_vec(&other).unwrap()).unwrap();
    let before = files(home.path());
    for refused in [app.device_code().unwrap_err(), app.api_key(KEY).unwrap_err()] {
        assert!(refused.contains("This computer uses other-box"), "{refused}");
    }
    assert_eq!(files(home.path()), before);
}

#[test]
async fn an_app_that_was_open_does_not_write_over_a_newer_sign_in() {
    let stub = Stub::start();
    let home = home(&stub);
    let mut signed_out = App::open(&stub, home.path());
    stub.grant("bob", "p1");
    stub.launcher(home.path(), "login", &["--device-auth"]).await;
    let bobs = files(home.path());
    assert!(bobs.iter().all(Option::is_some));

    stub.grant("ann", "p1");
    let refused = signed_out.device_code().unwrap_err();
    assert!(refused.contains("Another account or key is signed in"), "{refused}");
    let refused = signed_out.api_key(KEY).unwrap_err();
    assert!(refused.contains("Another account or key is signed in"), "{refused}");
    assert_eq!(files(home.path()), bobs);

    // The same for one that was signed in and whose sign-in was replaced since.
    let mut former = App::open(&stub, home.path());
    assert_eq!(former.account(false), "bob@example.com");
    stub.grant("cid", "p1");
    stub.launcher(home.path(), "login", &["--device-auth", "--replace"]).await;
    let cids = files(home.path());
    assert_ne!(cids, bobs);
    former.account(true);
    assert_eq!(files(home.path()), cids, "a renewal wrote over the newer sign-in");
    stub.grant("bob", "p1");
    assert!(former.device_code().is_err());
    assert!(former.api_key(KEY).is_err());
    assert_eq!(files(home.path()), cids);
}

#[test]
async fn after_a_sign_out_the_next_first_sign_in_is_stored() {
    let stub = Stub::start();
    let home = home(&stub);
    let mut app = App::open(&stub, home.path());
    assert_eq!(app.device_code(), Ok(()));
    app.ask("account/logout", Value::Null).unwrap();
    assert_eq!((app.account(false).as_str(), files(home.path())), ("", [None, None]));

    stub.grant("bob", "p1");
    assert_eq!(app.device_code(), Ok(()));
    assert_eq!(app.account(false), "bob@example.com");
    let renewed = app.account(true);
    assert_eq!(renewed, "bob@example.com");

    // Signed out in a terminal while the app is open.
    stub.launcher(home.path(), "logout", &[]).await;
    assert_eq!(files(home.path()), [None, None]);
    assert_eq!(app.api_key(KEY), Ok(()));
    assert_eq!(app.account(false), "key");
    assert_eq!(store::primary(home.path()).unwrap().unwrap().primary_id, "p1");
}

#[test]
fn without_a_confirmed_primary_a_first_sign_in_fails_with_one_line() {
    let stub = Stub::start();
    let home = home(&stub);
    let mut app = App::started(&stub, home.path(), &[(UNCONFIRMED, "1")]);
    let refused = app.api_key(KEY).unwrap_err();
    assert!(refused.contains("No primary is confirmed here") && !refused.contains('\n'), "{refused}");
    assert_eq!(files(home.path()), [None, None]);
}

#[test]
fn a_key_that_is_no_ragon_key_and_a_run_with_its_own_key_store_nothing() {
    let stub = Stub::start();
    let home = home(&stub);
    let mut app = App::open(&stub, home.path());
    let before = files(home.path());
    let refused = app.api_key("fixture").unwrap_err();
    assert!(refused.contains("sk-ragon-"), "{refused}");
    assert_eq!(files(home.path()), before);
    drop(app);
    let mut own = App::started(&stub, home.path(), &[("RAGON_API_KEY", "sk-ragon-of-this-run")]);
    let refused = own.device_code().unwrap_err();
    assert!(refused.contains("RAGON_API_KEY"), "{refused}");
    assert_eq!(files(home.path()), before);
}

/// The launcher's `login --with-api-key` refuses the same keys, in the same words.
#[test]
async fn a_key_that_the_primary_does_not_accept_is_not_stored() {
    let stub = Stub::start();
    let home = home(&stub);
    let mut app = App::open(&stub, home.path());
    let before = files(home.path());
    assert_eq!(before[1], None);
    for status in ["401", "403", "404"] {
        let answer = app.api_key(&format!("sk-ragon-answers-{status}"));
        let refused = format!("main-box did not accept this key ({status}). Nothing was changed.");
        assert!(answer.as_ref().is_err_and(|text| text.contains(&refused) && !text.contains('\n')), "{status}: {answer:?}");
        assert_eq!(files(home.path()), before, "{status}");
        assert_eq!(app.account(false), "", "{status}");
    }

    // Signed in elsewhere since: that sign-in stays, and the open app says the same.
    stub.launcher(home.path(), "login", &["--device-auth"]).await;
    let anns = files(home.path());
    assert!(anns.iter().all(Option::is_some));
    let mut signed_in = App::open(&stub, home.path());
    for status in ["401", "403", "404"] {
        let key = format!("sk-ragon-answers-{status}");
        let answer = app.api_key(&key);
        let refused = format!("main-box did not accept this key ({status}). Nothing was changed.");
        assert!(answer.as_ref().is_err_and(|text| text.contains(&refused)), "{status}: {answer:?}");
        assert!(signed_in.api_key(&key).is_err(), "{status}");
        assert_eq!(files(home.path()), anns, "{status}");
        assert_eq!(signed_in.account(false), "ann@example.com", "{status}");
    }

    // A key it knows is stored after a refused one.
    stub.launcher(home.path(), "logout", &[]).await;
    assert_eq!(app.api_key(KEY), Ok(()));
    assert_eq!((app.account(false).as_str(), stored(home.path())["OPENAI_API_KEY"].as_str()), ("key", Some(KEY)));
}

#[test]
fn a_key_is_not_stored_while_the_primary_does_not_answer() {
    let stub = Stub::start();
    let home = home(&stub);
    let mut app = App::open(&stub, home.path());
    let before = files(home.path());
    stub.away.store(true, Ordering::SeqCst);
    let answer = app.api_key(KEY);
    assert!(answer.as_ref().is_err_and(|text| text.contains("The primary did not answer.") && !text.contains('\n')), "{answer:?}");
    assert_eq!(files(home.path()), before);
    stub.away.store(false, Ordering::SeqCst);
    assert_eq!(app.account(false), "");
    assert_eq!(app.api_key(KEY), Ok(()));
    assert_eq!(app.account(false), "key");
}

/// An app that is signed in with `KEY`, and the files of that sign-in.
fn signed_in_with_key(stub: &Stub) -> (tempfile::TempDir, App, [Option<Vec<u8>>; 2]) {
    let home = home(stub);
    let mut app = App::open(stub, home.path());
    assert_eq!(app.api_key(KEY), Ok(()));
    assert_eq!(app.account(false), "key");
    let before = files(home.path());
    assert!(before.iter().all(Option::is_some));
    (home, app, before)
}

/// The primary knew the key when it was stored and does not know it now.
#[test]
fn the_stored_key_entered_again_is_refused_once_the_primary_does_not_accept_it() {
    let stub = Stub::start();
    let (home, mut app, before) = signed_in_with_key(&stub);
    stub.revoked.store(true, Ordering::SeqCst);
    let earlier = stub.asked.load(Ordering::SeqCst);
    let answer = app.api_key(KEY);
    let asked = stub.asked.load(Ordering::SeqCst) - earlier;
    let refused = "main-box did not accept this key (401). Nothing was changed.";
    assert!(asked == 1 && answer.as_ref().is_err_and(|text| text.contains(refused) && !text.contains('\n')), "asked {asked} times: {answer:?}");
    assert_eq!(files(home.path()), before);

    // Accepted again, it is the same sign-in as before.
    stub.revoked.store(false, Ordering::SeqCst);
    assert_eq!(app.api_key(KEY), Ok(()));
    assert_eq!((app.account(false).as_str(), &files(home.path())[0]), ("key", &before[0]));
}

#[test]
fn the_stored_key_entered_again_is_refused_while_the_primary_does_not_answer() {
    let stub = Stub::start();
    let (home, mut app, before) = signed_in_with_key(&stub);
    stub.away.store(true, Ordering::SeqCst);
    let answer = app.api_key(KEY);
    assert!(answer.as_ref().is_err_and(|text| text.contains("The primary did not answer.") && !text.contains('\n')), "{answer:?}");
    assert_eq!(files(home.path()), before);
    stub.away.store(false, Ordering::SeqCst);
    assert_eq!(app.api_key(KEY), Ok(()));
    assert_eq!((app.account(false).as_str(), &files(home.path())[0]), ("key", &before[0]));
}
