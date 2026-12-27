//! Run with Playwright's full Chromium executable and a freshly built Ragon launcher:
//! `RAGON_BIN=... RAGON_BROWSER_EXECUTABLE=... cargo test -p ragon-browser --test browser_serve -- --ignored --nocapture`
#![cfg(any(target_os = "linux", target_os = "macos"))]

use ragon_browser::turn;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

const TURN: &str = "browser-fixture";
const TEXT: &str = "Chromium fixture loaded";
const BUTTON: &str = "Update fixture";
const CLICKED: &str = "Fixture click complete";

struct Fixture {
    origin: String,
    requests: Arc<Mutex<Vec<(String, String)>>>,
}

impl Fixture {
    fn start(body: String) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);
        std::thread::spawn(move || {
            for mut stream in listener.incoming().map_while(Result::ok) {
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
                let Some(request) = lines.next().filter(|line| !line.is_empty()) else {
                    continue;
                };
                let agent = lines
                    .take_while(|line| !line.is_empty())
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("user-agent")
                            .then(|| value.to_owned())
                    })
                    .unwrap_or_default();
                log.lock().unwrap().push((request, agent));
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Self {
            origin: format!("http://{addr}"),
            requests,
        }
    }
}

fn start_turn_owner(channel: &Path) {
    let path = turn::socket_path(channel.to_str().unwrap(), TURN).unwrap();
    let owner = UnixListener::bind(path).unwrap();
    std::thread::spawn(move || {
        let mut watchers = Vec::new();
        for mut stream in owner.incoming().map_while(Result::ok) {
            let mut signal = [0];
            stream.read_exact(&mut signal).unwrap();
            assert!(matches!(signal[0], turn::WATCH | turn::CHECK));
            stream.write_all(&signal).unwrap();
            if signal[0] == turn::WATCH {
                watchers.push(stream);
            }
        }
    });
}

struct Mcp {
    child: Child,
    replies: mpsc::Receiver<String>,
    id: u64,
}

impl Mcp {
    fn start(home: &Path, channel: &Path) -> Self {
        let bin = std::env::var("RAGON_BIN").expect("set RAGON_BIN to the built launcher");
        let chrome = std::env::var("RAGON_BROWSER_EXECUTABLE")
            .expect("set RAGON_BROWSER_EXECUTABLE to Playwright's Chromium executable");
        for path in [&bin, &chrome] {
            assert!(
                Path::new(path).is_absolute() && Path::new(path).is_file(),
                "{path}"
            );
        }
        let mut command = Command::new(bin);
        command
            .args(["browser", "serve"])
            .env_clear()
            .env("HOME", home)
            .env("CODEX_HOME", home)
            .env(turn::CHANNEL_ENV, channel)
            .env("RAGON_BROWSER_EXECUTABLE", chrome)
            .current_dir(home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        for key in ["PATH", "LD_LIBRARY_PATH"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        let mut child = command.spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (output, replies) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if output.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            replies,
            id: 0,
        }
    }

    fn send(&mut self, message: Value) {
        let input = self.child.stdin.as_mut().unwrap();
        writeln!(input, "{message}").unwrap();
        input.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params}));
        let line = self
            .replies
            .recv_timeout(Duration::from_secs(45))
            .unwrap_or_else(|error| panic!("{method}: no MCP reply ({error})"));
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            reply["id"], self.id,
            "{method}: unexpected MCP message {reply}"
        );
        assert!(reply.get("error").is_none(), "{method}: {reply}");
        reply["result"].clone()
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        self.request(
            "tools/call",
            json!({
                "name": name,
                "arguments": arguments,
                "_meta": {"x-codex-turn-metadata": {"thread_id": "test", "turn_id": TURN}},
            }),
        )
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

fn text(reply: &Value) -> &str {
    reply["content"][0]["text"]
        .as_str()
        .expect("MCP text content")
}

#[test]
#[ignore = "requires a built launcher and Playwright Chromium"]
fn browser_serve_drives_headless_chromium() {
    let home = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let main = Fixture::start(format!(
        "<!doctype html><h1>{TEXT}</h1><button onclick=\"this.after('{CLICKED}'); this.disabled = true\">{BUTTON}</button>"
    ));
    let private = Fixture::start("<!doctype html><h1>Denied fixture</h1>".to_owned());
    // Loopback is allowed by default. Configure a deny only for this second local fixture.
    std::fs::write(
        home.path().join("config.toml"),
        format!(
            "[browser_use.origins.\"{}\"]\naccess = \"deny\"\n",
            private.origin
        ),
    )
    .unwrap();

    let channel = home.path().join("0123456789abcdef01234567");
    start_turn_owner(&channel);
    let mut mcp = Mcp::start(home.path(), &channel);
    let init = mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": {"name": "browser-serve-test", "version": "1"},
        }),
    );
    assert!(init["capabilities"]["tools"].is_object(), "{init}");
    mcp.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    let open = mcp.call(
        "browser_open",
        json!({"url": format!("{}/start", main.origin)}),
    );
    assert_eq!(open["isError"], false, "navigate: {open}");
    assert!(
        main.requests
            .lock()
            .unwrap()
            .iter()
            .any(|(request, agent)| {
                request.starts_with("GET /start ") && agent.contains("HeadlessChrome/")
            }),
        "the fixture did not receive a page request from headless Chromium"
    );

    let snapshot = mcp.call("browser_snapshot", json!({}));
    assert_eq!(snapshot["isError"], false, "snapshot: {snapshot}");
    assert!(text(&snapshot).contains(TEXT), "{snapshot}");
    assert!(!text(&snapshot).contains(CLICKED), "{snapshot}");
    let reference = text(&snapshot)
        .lines()
        .find_map(|line| {
            let control = line
                .trim_start()
                .strip_prefix(&format!("button \"{BUTTON}\""))?;
            control
                .split_once("[ref=")?
                .1
                .split_once(']')
                .map(|(reference, _)| reference)
        })
        .expect("fixture button ref in accessibility snapshot");

    let clicked = mcp.call(
        "browser_click",
        json!({"ref": reference, "element": BUTTON}),
    );
    assert_eq!(clicked["isError"], false, "click: {clicked}");
    let snapshot = mcp.call("browser_snapshot", json!({}));
    assert_eq!(
        snapshot["isError"], false,
        "snapshot after click: {snapshot}"
    );
    assert!(text(&snapshot).contains(CLICKED), "{snapshot}");

    let denied = mcp.call(
        "browser_open",
        json!({"url": format!("{}/private", private.origin)}),
    );
    let requests = private.requests.lock().unwrap();
    assert!(
        denied["isError"] == true
            && text(&denied).contains("denied by browser policy")
            && requests.is_empty(),
        "private fixture must be denied before any HTTP request: {denied}; requests: {:?}",
        *requests,
    );
    println!(
        "Verified real headless Chromium navigation, snapshot, click, and private-origin denial"
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a built launcher, Python test environment, Firefox and geckodriver"]
fn browser_serve_drives_headless_firefox() {
    let source = std::env::var("RAGON_TEST_SOURCE").expect("set RAGON_TEST_SOURCE to the checkout");
    let python = std::env::var("RAGON_TEST_PYTHON").expect("set RAGON_TEST_PYTHON to the test Python");
    let binary = std::env::var("RAGON_BIN").expect("set RAGON_BIN to the built launcher");
    assert!(Path::new(&binary).is_absolute() && Path::new(&binary).is_file());

    let home = tempfile::tempdir().unwrap();
    let channel = home.path().join("0123456789abcdef01234567");
    start_turn_owner(&channel);

    let result = Command::new(python)
        .current_dir(source)
        .env("RAGON_REQUIRE_FIREFOX", "1")
        .env("RAGON_FIREFOX_TEST_CHANNEL", channel)
        .env("RAGON_FIREFOX_TEST_TURN", TURN)
        .args([
            "-m",
            "pytest",
            "-q",
            "tests/test_firefox_extension_idle.py::test_real_pair_and_serve_drive_firefox_after_idle",
        ])
        .status()
        .unwrap();
    assert!(result.success(), "Firefox integration test exited with {result}");
}
