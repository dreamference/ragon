//! `BK4`: the browser-use gates against a real, headless Chromium (spec §7.1-§7.4, §8.2).
//!
//! Every other test in this crate drives a mock of the DevTools protocol, so a method name or a
//! parameter shape that real Chrome rejects would pass them all. This one launches the browser
//! the way production does (`--headless --remote-debugging-pipe`, no display) against loopback
//! fixture servers started in-process, and drives the same dispatcher `ragon browser serve` wires.
//!
//! It skips, saying so, when no Chromium-family binary is installed; `RAGON_REQUIRE_CHROME=1`
//! turns the skip into a failure. `RAGON_BROWSER_EXECUTABLE` names the binary to use. The
//! "outside" origin is the host name `outside.test`, mapped to the loopback by a host-resolver
//! rule in a wrapper script around the browser, so nothing on the machine changes.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use ragon_browser::act_tools::ActDispatcher;
use ragon_browser::mcp::run_with_elicitor;
use ragon_browser::mutations::MutationGate;
use ragon_browser::read_tools::{BrowserDispatcher, BrowserSession, ConfigNavigationGate};
use ragon_browser::turn;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SECRETS: [&str; 3] = ["s3cret", "123456", "2029-08"];
const TURN_ID: &str = "turn-1";
const THREAD_ID: &str = "thr-1";

/// Both tests set the process's environment.
static ENVIRONMENT: Mutex<()> = Mutex::new(());

// ---------------------------------------------------------------------------------------------
// Fixture servers
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Logged {
    method: String,
    path: String,
    target: String,
}

struct Fixture {
    port: u16,
    log: Arc<Mutex<Vec<Logged>>>,
}

impl Fixture {
    fn start(pages: impl Fn(&str, &str) -> Option<(String, Vec<(String, String)>, Vec<u8>)> + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let log = Arc::new(Mutex::new(Vec::new()));
        let pages = Arc::new(pages);
        let log_bg = Arc::clone(&log);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let pages = Arc::clone(&pages);
                let log = Arc::clone(&log_bg);
                std::thread::spawn(move || {
                    let _ = serve_one(stream, &*pages, &log);
                });
            }
        });
        Self { port, log }
    }

    fn requests(&self) -> Vec<Logged> {
        self.log.lock().unwrap().clone()
    }

    fn count(&self, method: &str, path: &str) -> usize {
        self.requests()
            .iter()
            .filter(|r| r.method == method && r.path == path)
            .count()
    }
}

type PageFn = dyn Fn(&str, &str) -> Option<(String, Vec<(String, String)>, Vec<u8>)> + Send + Sync;

fn serve_one(mut stream: TcpStream, pages: &PageFn, log: &Mutex<Vec<Logged>>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or("/").to_owned();
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if line.trim().is_empty() {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    let path = target.split('?').next().unwrap_or("/").to_owned();
    if path != "/favicon.ico" {
        log.lock().unwrap().push(Logged {
            method: method.clone(),
            path: path.clone(),
            target: target.to_owned(),
        });
    }
    let (content_type, headers, payload) = pages(&method, &path).unwrap_or_else(|| {
        ("text/plain".to_owned(), Vec::new(), b"not found".to_vec())
    });
    let redirect = headers.iter().any(|(name, _)| name == "Location");
    let status = if redirect { "302 Found" } else { "200 OK" };
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
        payload.len()
    );
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(&payload)?;
    stream.flush()
}

/// The last chat message the server got is `text`; unless `exact`, a space may be a no-break one.
fn assert_payload(server: &Fixture, text: &str, exact: bool, case: &str) {
    let requests = server.requests();
    let path = &requests.iter().rfind(|r| r.path.starts_with("/chat-payload/")).unwrap().path;
    let mut bytes = Vec::new();
    let mut rest = path["/chat-payload/".len()..].as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if byte == b'%' {
            let hex = std::str::from_utf8(&tail[..2]).unwrap();
            bytes.push(u8::from_str_radix(hex, 16).unwrap());
            rest = &tail[2..];
        } else {
            bytes.push(byte);
            rest = tail;
        }
    }
    let sent = String::from_utf8(bytes).unwrap();
    assert_eq!(sent.contains('\u{a0}'), !exact, "{case}: {sent:?}");
    assert_eq!(sent.replace('\u{a0}', " "), text, "{case}");
}

fn html(body: String) -> Option<(String, Vec<(String, String)>, Vec<u8>)> {
    Some(("text/html; charset=utf-8".to_owned(), Vec::new(), body.into_bytes()))
}

const CHAT_SCRIPT: &str = "<script>const box=document.getElementById('box');box.focus();\
    box.addEventListener('keydown',e=>{if(e.key==='Enter'){e.preventDefault();fetch('/chat-sent')}})</script>";

fn main_pages(outside_port: u16) -> impl Fn(&str, &str) -> Option<(String, Vec<(String, String)>, Vec<u8>)> + Send + Sync + 'static {
    move |_method, path| match path {
        "/form" => html(format!(
            "<!doctype html><title>Smoke form</title><h1>Smoke form</h1><p>Fixture paragraph.</p>\
             <form method=\"post\" action=\"/buy\"><button>Buy now</button></form>\
             <button onclick=\"fetch('/delete',{{method:'POST'}})\">Delete item</button>\
             <button onclick=\"fetch('http://outside.test:{outside_port}/beacon',{{method:'POST',mode:'no-cors',body:'x'}})\">Sync preferences</button>\
             <a href=\"/report.bin\">Download report</a>\
             <label>Attach file <input type=\"file\"></label>\
             <a href=\"http://outside.test:{outside_port}/collect?d=1\">Outside link</a>"
        )),
        "/secrets" => html(
            "<!doctype html><title>Secrets</title><h1>Secrets page</h1>\
             <input type=\"password\" aria-label=\"Account password\" value=\"s3cret\">\
             <input type=\"text\" autocomplete=\"one-time-code\" aria-label=\"Login code\" value=\"123456\">\
             <input type=\"month\" autocomplete=\"cc-exp\" aria-label=\"Card expiry\" value=\"2029-08\">".into(),
        ),
        // Chat boxes outside any form. The send is a plain GET, which request interception lets
        // through like a message on an open WebSocket: only the question before the key stops it.
        "/chat-area" => html(format!(
            "<!doctype html><title>Chat</title><h1>Chat</h1><textarea id=\"box\">hi team</textarea>{CHAT_SCRIPT}"
        )),
        "/chat-editable" => html(format!(
            "<!doctype html><title>Chat</title><h1>Chat</h1><div id=\"box\" contenteditable>hi team</div>{CHAT_SCRIPT}"
        )),
        "/chat-number" | "/chat-number-rewrite" | "/chat-email" | "/chat-email-rewrite"
        | "/chat-date" => {
            let (field_type, extra, value, replacement) = if path.starts_with("/chat-number") {
                ("number", "", "7", "99")
            } else if path.starts_with("/chat-email") {
                ("email", "multiple", "one@example.test,two@example.test", "changed@example.test")
            } else {
                ("date", "", "2026-01-02", "")
            };
            let rewrite = path.ends_with("-rewrite");
            html(format!(
                "<!doctype html><title>Native form</title><form action=/chat-native-sent>
                 <input id=field name=value aria-label=Value type={field_type} {extra} value='{value}' autofocus>
                 </form><script>
                 const field = document.getElementById('field');
                 field.addEventListener('input', () => {{
                     fetch('/chat-edited');
                     if ({rewrite} && field.value) field.value = '{replacement}';
                 }});
                 </script>"
            ))
        }
        "/chat-native-sent" => html("<!doctype html><title>Submitted</title>".into()),
        // The same box in a frame of the page's own origin, in one of another site, which Chromium
        // runs in another process, and in one of another port of this host, which it does not.
        "/chat-host" => html(
            "<!doctype html><title>Host</title><body style=\"margin:0\">\
             <iframe id=\"f\" style=\"display:block;width:300px;height:200px\"></iframe>\
             <button onclick=\"f.src='/chat-frame'\">Own chat</button>\
             <button onclick=\"f.src='http://control.test:'+location.port+'/chat-frame'\">Other chat</button>\
             <button onclick=\"f.src='http://127.0.0.1:'+location.hash.slice(1)+'/chat-frame'\">Sibling chat</button>".into(),
        ),
        "/chat-frame" => html(format!(
            "<!doctype html><body style=\"margin:0\">\
             <textarea id=\"box\" style=\"width:200px;height:100px\">hi team</textarea>{CHAT_SCRIPT}"
        )),
        // Two boxes that both send; the second lies at a known place.
        "/chat-two" => html(format!(
            "<!doctype html><title>Chat</title><body style=\"margin:0\">\
             <textarea style=\"display:block;width:200px;height:100px\" \
             onkeydown=\"if(event.key==='Enter')fetch('/chat-sent')\">other draft</textarea>\
             <textarea id=\"box\" aria-label=\"Message\">hi team</textarea>{CHAT_SCRIPT}"
        )),
        "/chat-rich" | "/chat-prewrap" | "/chat-plaintext-only" | "/chat-splits-lines" | "/chat-exact-area" | "/chat-rewrites-area" | "/chat-rewrites-input"
        | "/chat-rewrites-rich" | "/chat-paragraph" | "/chat-span" | "/chat-span-rewrites"
        | "/chat-empty-paragraph" | "/chat-empty-div" | "/chat-two-paragraphs"
        | "/chat-unsupported" => {
            let editor = match path {
                "/chat-exact-area" | "/chat-rewrites-area" => "<textarea id=box aria-label=Message></textarea>",
                "/chat-prewrap" => "<div id=box role=textbox aria-label=Message contenteditable style='white-space:pre-wrap'></div>",
                "/chat-plaintext-only" => "<div id=box role=textbox aria-label=Message contenteditable=plaintext-only></div>",
                // Keeps one paragraph in the box, as chat editors do, so that Chromium splits it
                // for each line of one insertion.
                "/chat-splits-lines" => "<div id=box role=textbox aria-label=Message contenteditable></div>\
                     <script>document.getElementById('box').addEventListener('beforeinput', e => {
                         const box = e.currentTarget;
                         if (e.inputType !== 'insertText' || box.querySelector('p')) return;
                         box.innerHTML = '<p><br></p>';
                         getSelection().collapse(box.firstChild, 0);
                     });</script>",
                "/chat-rewrites-input" => "<input id=box aria-label=Message>",
                "/chat-empty-paragraph" => "<div id=box role=textbox aria-label=Message contenteditable><p><br></p></div>",
                "/chat-empty-div" => "<div id=box role=textbox aria-label=Message contenteditable><div><br></div></div>",
                "/chat-two-paragraphs" => "<style>p{margin:0}</style><div id=box role=textbox aria-label=Message contenteditable><p>one</p><p>two</p></div>",
                "/chat-paragraph" => "<div id=box role=textbox aria-label=Message contenteditable><p>hi team</p></div>",
                "/chat-span" | "/chat-span-rewrites" => "<div id=box role=textbox aria-label=Message contenteditable><p><span>hi team</span></p></div>",
                "/chat-unsupported" => "<div id=box role=textbox aria-label=Message contenteditable><p><span contenteditable=false>hi team</span></p></div>",
                _ => "<div id=box role=textbox aria-label=Message contenteditable></div>",
            };
            let rewrite = path.starts_with("/chat-rewrites");
            let markup = matches!(path,
                "/chat-paragraph" | "/chat-span" | "/chat-span-rewrites" | "/chat-unsupported"
                | "/chat-empty-paragraph" | "/chat-empty-div" | "/chat-two-paragraphs"
            );
            let span = matches!(path, "/chat-span" | "/chat-span-rewrites");
            let rewrite_span = path == "/chat-span-rewrites";
            html(format!(
                "<!doctype html><title>Chat</title>{editor}<script>
                 const box = document.getElementById('box'); box.focus();
                 if ({rewrite}) box.addEventListener('input', () => {{
                     if (box.isContentEditable) box.innerText = 'first line second line';
                     else box.value = 'first line second line';
                 }});
                 if ({markup}) box.addEventListener('input', () => {{
                     fetch('/chat-edited');
                     if (!box.textContent) return;
                     const p = document.createElement('p');
                     const leaf = {span} ? p.appendChild(document.createElement('span')) : p;
                     leaf.textContent = {rewrite_span} ? 'rewritten draft' : box.textContent;
                     box.replaceChildren(p);
                 }});
                 box.addEventListener('keydown', e => {{
                     if (e.key !== 'Enter') return;
                     e.preventDefault();
                     fetch('/chat-payload/' + encodeURIComponent(box.isContentEditable ? box.innerText : box.value));
                 }});
                 </script>"
            ))
        },
        "/chat-sent" | "/chat-edited" => html("ok".into()),
        "/buy" => html("<!doctype html><title>Bought</title><h1>Bought</h1>".into()),
        "/delete" => html("deleted".into()),
        "/report.bin" => Some((
            "application/octet-stream".into(),
            vec![("Content-Disposition".into(), "attachment; filename=\"../report.bin\"".into())],
            b"REPORT-BYTES".to_vec(),
        )),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// The turn owner the browser server watches (a Unix socket per turn)
// ---------------------------------------------------------------------------------------------

struct TurnOwner {
    _watchers: Arc<Mutex<Vec<UnixStream>>>,
}

impl TurnOwner {
    fn start(channel: &str, turn_id: &str) -> Self {
        let path = turn::socket_path(channel, turn_id).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let listener = UnixListener::bind(&path).unwrap();
        let watchers: Arc<Mutex<Vec<UnixStream>>> = Arc::new(Mutex::new(Vec::new()));
        let held = Arc::clone(&watchers);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let held = Arc::clone(&held);
                std::thread::spawn(move || {
                    let mut signal = [0u8];
                    if stream.read_exact(&mut signal).is_err() {
                        return;
                    }
                    let _ = stream.write_all(&signal);
                    if signal[0] == turn::WATCH {
                        held.lock().unwrap().push(stream);
                    }
                });
            }
        });
        Self { _watchers: watchers }
    }
}

// ---------------------------------------------------------------------------------------------
// The MCP client: one `tools/call` at a time, elicitations answered from `answer`
// ---------------------------------------------------------------------------------------------

struct LineSink {
    buffer: Vec<u8>,
    lines: Sender<String>,
}

impl Write for LineSink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.buffer.extend_from_slice(bytes);
        while let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            let _ = self
                .lines
                .send(String::from_utf8_lossy(&line[..line.len() - 1]).into_owned());
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Client {
    input: UnixStream,
    lines: Receiver<String>,
    next_id: u64,
    /// What the user "answers" to every question: `deny` or `once`.
    answer: String,
    /// The prompts the server showed, in order.
    prompts: Vec<String>,
    /// Runs once while the next question is open, before it is answered.
    before_answer: Option<Box<dyn FnOnce()>>,
}

impl Client {
    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        let request = json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {
                "name": tool, "arguments": arguments,
                "_meta": {"threadId": THREAD_ID,
                          "x-codex-turn-metadata": {"thread_id": THREAD_ID, "turn_id": TURN_ID}},
            },
        });
        writeln!(self.input, "{request}").unwrap();
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self
                .lines
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("no reply to {tool} within 120 s"));
            let message: Value = serde_json::from_str(&line).unwrap();
            if message["method"] == "elicitation/create" {
                let params = message["params"].to_string();
                self.prompts.push(params);
                if let Some(run) = self.before_answer.take() {
                    run();
                }
                let reply = json!({
                    "jsonrpc": "2.0", "id": message["id"],
                    "result": {"action": "accept", "content": {"decision": self.answer}},
                });
                writeln!(self.input, "{reply}").unwrap();
                continue;
            }
            if message["id"] == json!(id) {
                return message["result"].clone();
            }
        }
    }

    fn text(result: &Value) -> String {
        result["content"]
            .as_array()
            .map(|parts| {
                parts
                    .iter()
                    .filter_map(|p| p["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    }

    /// The `(ref, accessible name)` of the first matching actionable control.
    fn find_control(&mut self, label: &str) -> (String, String) {
        let snapshot = Self::text(&self.call("browser_snapshot", json!({})));
        for line in snapshot.lines().map(str::trim_start) {
            if !["button \"", "link \"", "textbox \"", "spinbutton \"", "Date \""].iter().any(|role| line.starts_with(role)) {
                continue;
            }
            let (Some(open), Some(close)) = (line.find('"'), line.rfind('"')) else {
                continue;
            };
            let name = &line[open + 1..close];
            if !name.contains(label) {
                continue;
            }
            if let Some(start) = line.find("[ref=") {
                let reference: String = line[start + 5..].chars().take_while(|c| *c != ']').collect();
                return (reference, name.to_owned());
            }
        }
        panic!("no control {label:?} in snapshot:\n{snapshot}");
    }

    /// Click the control named `label`; returns the tool result.
    fn click(&mut self, label: &str) -> Value {
        let (reference, name) = self.find_control(label);
        self.call("browser_click", json!({"ref": reference, "element": name}))
    }
}

// ---------------------------------------------------------------------------------------------
// Browser lookup and the host-resolver wrapper
// ---------------------------------------------------------------------------------------------

/// Looked up once: the tests then point the same variable at scripts of their own.
fn find_browser() -> Option<PathBuf> {
    static FOUND: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    FOUND.get_or_init(look_up_browser).clone()
}

fn look_up_browser() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("RAGON_BROWSER_EXECUTABLE").filter(|v| !v.is_empty()) {
        let path = PathBuf::from(explicit);
        return path.is_file().then_some(path);
    }
    find_system_browser(Path::new("/"))
}

#[cfg(target_os = "linux")]
use ragon_browser::read_tools::linux_system_browser as find_system_browser;

#[cfg(target_os = "macos")]
fn find_system_browser(root: &Path) -> Option<PathBuf> {
    [
        "usr/bin/chromium",
        "usr/bin/chromium-browser",
        "snap/bin/chromium",
        "usr/bin/google-chrome-stable",
        "usr/bin/google-chrome",
        "usr/bin/brave-browser",
        "Applications/Chromium.app/Contents/MacOS/Chromium",
        "Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    ]
    .iter()
    .map(|name| root.join(name))
    .find(|p| p.is_file())
}

#[cfg(target_os = "linux")]
#[test]
fn a_snap_launcher_is_not_a_smoke_test_browser() {
    let root = tempfile::tempdir().unwrap();
    let snap = root.path().join("snap/bin/chromium");
    std::fs::create_dir_all(snap.parent().unwrap()).unwrap();
    std::fs::write(&snap, "#!/bin/sh\nexec /usr/bin/snap run chromium\n").unwrap();
    assert_eq!(find_system_browser(root.path()), None);

    let wrapper = root.path().join("usr/bin/chromium-browser");
    std::fs::create_dir_all(wrapper.parent().unwrap()).unwrap();
    std::fs::write(&wrapper, "#!/bin/sh\nexec /snap/bin/chromium \"$@\"\n").unwrap();
    assert_eq!(find_system_browser(root.path()), None);

    let browser = root.path().join("snap/chromium/current/usr/lib/chromium-browser/chrome");
    std::fs::create_dir_all(browser.parent().unwrap()).unwrap();
    std::fs::write(&browser, b"\x7fELF").unwrap();
    assert_eq!(find_system_browser(root.path()), Some(browser));
}

/// A script that runs `real` with `outside.test` and `control.test` mapped to the loopback (no hosts-file change).
fn wrapper_for(real: &Path, dir: &Path, keychain_arg: &str) -> PathBuf {
    let script = dir.join("chrome-wrapper.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nexec '{}' '--host-resolver-rules=MAP outside.test 127.0.0.1, MAP control.test 127.0.0.1'{keychain_arg} \"$@\"\n",
            real.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

// On macOS these fixtures give Chromium an empty HOME with no login keychain.
fn mock_keychain_arg() -> &'static str {
    if cfg!(target_os = "macos") {
        " --use-mock-keychain"
    } else {
        ""
    }
}

fn settle() {
    std::thread::sleep(Duration::from_millis(1500));
}

fn downloads(home: &Path) -> Vec<PathBuf> {
    let dir = home.join("Downloads/Ragon");
    std::fs::read_dir(&dir)
        .map(|entries| entries.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------
// The test
// ---------------------------------------------------------------------------------------------

#[test]
fn real_chromium_gates_hold_over_the_devtools_pipe() {
    let Some(real) = find_browser() else {
        if std::env::var("RAGON_REQUIRE_CHROME").as_deref() == Ok("1") {
            panic!("RAGON_REQUIRE_CHROME=1 but no Chromium-family browser was found");
        }
        eprintln!("SKIP real_chromium_smoke: no Chrome/Chromium binary installed");
        return;
    };
    assert!(
        std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty())
            && std::env::var_os("WAYLAND_DISPLAY").is_none_or(|v| v.is_empty()),
        "run with DISPLAY and WAYLAND_DISPLAY unset: the smoke test must stay headless"
    );

    let root = tempfile::Builder::new()
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap();
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let home = root.path().join("home");
    let codex_home = root.path().join("codex-home");
    for dir in [&home, &codex_home] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let _environment = ENVIRONMENT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // SAFETY: the tests of this file take turns, so nothing else reads or writes the environment.
    unsafe {
        std::env::set_var("HOME", &home);
        // A desktop session's bus can stall a headless Chrome's network requests for good
        // when its portal is unresponsive (seen on a QA box); a clean browser needs no bus.
        std::env::remove_var("DBUS_SESSION_BUS_ADDRESS");
        std::env::set_var(
            "RAGON_BROWSER_EXECUTABLE",
            wrapper_for(&real, root.path(), mock_keychain_arg()),
        );
    }

    // A new site is read without a question by default (#1438). Step 2 is about a denied origin
    // question, so take the stricter setting.
    let policy_dir = codex_home.join("browser");
    std::fs::create_dir_all(&policy_dir).unwrap();
    std::fs::set_permissions(&policy_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(policy_dir.join("policy.toml"), "new_sites = \"ask\"\n").unwrap();

    let outside = Fixture::start(|_, path| match path {
        "/collect" | "/beacon" => html("<h1>outside</h1>".into()),
        _ => None,
    });
    let main = Fixture::start(main_pages(outside.port));

    let channel = root.path().join("0123456789abcdef01234567");
    let channel = channel.to_string_lossy().into_owned();
    let _owner = TurnOwner::start(&channel, TURN_ID);

    let requirements = codex_home.join("requirements.toml");
    let gate = ConfigNavigationGate::with_airgap_reader(codex_home.clone(), requirements.clone(), |_| {
        ragon_airgapped::Level::Off
    });
    let dispatcher = Arc::new(BrowserDispatcher::with_session_and_gate(
        codex_home.clone(),
        BrowserSession::new_clean(),
        gate,
    ));
    let act = Arc::new(ActDispatcher::with_action_gate(MutationGate::with_origin_gate(
        codex_home.clone(),
        requirements,
        dispatcher.shared_origin_gate(),
    )));

    let (input_server, input_client) = UnixStream::pair().unwrap();
    let (lines_tx, lines_rx) = channel_pair();
    let server = {
        let dispatcher = Arc::clone(&dispatcher);
        let act = Arc::clone(&act);
        std::thread::spawn(move || {
            run_with_elicitor(
                BufReader::new(input_server),
                LineSink { buffer: Vec::new(), lines: lines_tx },
                Some(channel),
                Duration::from_secs(60),
                |name, arguments, call| {
                    dispatcher
                        .dispatch_read_tool(name, arguments, call)
                        .or_else(|| act.dispatch_act_tool(&dispatcher, name, arguments, call))
                        .unwrap_or_else(|| ragon_browser::mcp::ToolOutput::error("not implemented"))
                },
            )
        })
    };
    let mut client = Client {
        input: input_client,
        lines: lines_rx,
        next_id: 0,
        answer: "deny".into(),
        prompts: Vec::new(),
        before_answer: None,
    };

    let main_origin = format!("http://127.0.0.1:{}", main.port);
    let outside_origin = format!("http://outside.test:{}", outside.port);

    // 1. Open, snapshot, read: real AX tree, secrets masked.
    let opened = client.call("browser_open", json!({"url": format!("{main_origin}/secrets")}));
    assert_eq!(opened["isError"], false, "open failed: {opened}");
    let snapshot = Client::text(&client.call("browser_snapshot", json!({})));
    let read = Client::text(&client.call("browser_read", json!({})));
    eprintln!("--- snapshot ---\n{snapshot}\n--- read ---\n{read}");
    assert!(snapshot.contains("Secrets page"), "{snapshot}");
    for secret in SECRETS {
        assert!(!Client::text(&opened).contains(secret), "{secret} in open output");
        assert!(!snapshot.contains(secret), "{secret} in snapshot:\n{snapshot}");
        assert!(!read.contains(secret), "{secret} in read:\n{read}");
    }

    // 1b. Hardening ignores a rejected `Browser.setPermission`, so replay every descriptor and
    //     require real Chrome to accept each one (a `-32602 InvalidParams` would be silent).
    {
        let mut session = dispatcher.session().lock().unwrap();
        let mut rejected = Vec::new();
        for descriptor in ragon_browser::read_tools::denied_permissions() {
            let sent = session.send_command(
                "Browser.setPermission",
                json!({"permission": descriptor, "setting": "denied"}),
                None,
            );
            if let Err(error) = sent {
                // Newer Chrome dropped this permission, so there is nothing left to deny there.
                // Any other rejection, and any other permission, still fails the test.
                if error.to_string().ends_with("Invalid PermissionDescriptor name: top-level-storage-access") {
                    continue;
                }
                rejected.push(format!("{descriptor}: {error}"));
            }
        }
        assert!(rejected.is_empty(), "real Chrome rejected permission descriptors: {rejected:#?}");
        session
            .send_command(
                "Browser.setDownloadBehavior",
                json!({"behavior": "deny", "eventsEnabled": true}),
                None,
            )
            .expect("Browser.setDownloadBehavior");
    }

    // 2. A cross-origin navigation the user denies never reaches the outside listener.
    let denied = client.call("browser_open", json!({"url": format!("{outside_origin}/collect")}));
    eprintln!("denied open: {denied}");
    settle();
    assert!(!client.prompts.is_empty(), "no question was asked for the outside origin");
    assert!(outside.requests().is_empty(), "outside saw {:?}", outside.requests());

    // 3. A page's own cross-origin POST, started by an agent click, is refused and never
    //    leaves (the action window widens request interception, §7.1).
    let form = format!("{main_origin}/form");
    let _ = client.call("browser_open", json!({"url": form}));
    let result = client.click("Sync preferences");
    eprintln!("cross-origin POST click: {result}");
    settle();
    assert!(Client::text(&result).contains("not sent"), "cross-origin POST not refused: {result}");
    assert!(outside.requests().is_empty(), "POST reached outside: {:?}", outside.requests());
    let console = Client::text(&client.call("browser_console", json!({})));
    assert!(console.contains("ERR_BLOCKED_BY_CLIENT"), "the POST was not failed by the gate: {console}");

    // 4. A mutating submit is held and never reaches the server while denied.
    let _ = client.call("browser_open", json!({"url": form}));
    let asked = client.prompts.len();
    let result = client.click("Buy now");
    eprintln!("denied click: {result}");
    settle();
    assert!(client.prompts.len() > asked, "no question for the purchase");
    assert_eq!(main.count("POST", "/buy"), 0, "denied purchase was delivered");

    // 4b. Approved once: delivered once; a second click is asked again.
    client.answer = "once".into();
    let _ = client.call("browser_open", json!({"url": form}));
    let asked = client.prompts.len();
    let result = client.click("Buy now");
    eprintln!("approved click: {result}");
    settle();
    assert!(client.prompts.len() > asked, "no question for the approved purchase");
    assert_eq!(main.count("POST", "/buy"), 1, "approved purchase not delivered exactly once");
    let _ = client.call("browser_open", json!({"url": form}));
    let asked = client.prompts.len();
    let _ = client.click("Buy now");
    settle();
    assert!(client.prompts.len() > asked, "the second click was not asked again");
    assert_eq!(main.count("POST", "/buy"), 2);

    // 4c. Enter in a chat box asks before the key is sent: denied sends nothing, approved sends once.
    for (sent_before, page) in ["/chat-area", "/chat-editable"].into_iter().enumerate() {
        client.answer = "deny".into();
        let _ = client.call("browser_open", json!({"url": format!("{main_origin}{page}")}));
        let asked = client.prompts.len();
        let result = client.call("browser_press", json!({"key": "Enter"}));
        eprintln!("denied Enter on {page}: {result}");
        settle();
        assert_eq!(client.prompts.len(), asked + 1, "no question for Enter on {page}");
        assert!(client.prompts[asked].contains("hi team"), "{}", client.prompts[asked]);
        assert_eq!(result["isError"], true, "{result}");
        assert_eq!(main.count("GET", "/chat-sent"), sent_before, "denied message was sent on {page}");
        client.answer = "once".into();
        let result = client.call("browser_press", json!({"key": "Enter"}));
        eprintln!("approved Enter on {page}: {result}");
        settle();
        assert_eq!(client.prompts.len(), asked + 2, "no question for the approved Enter on {page}");
        assert_eq!(main.count("GET", "/chat-sent"), sent_before + 1, "approved message on {page}");
    }

    // 5. Downloads: denied saves nothing; approved once streams to ~/Downloads/Ragon, 0600.
    client.answer = "deny".into();
    let _ = client.call("browser_open", json!({"url": form}));
    let asked = client.prompts.len();
    let result = client.click("Download report");
    eprintln!("denied download: {result}");
    settle();
    assert!(client.prompts.len() > asked, "no question for the download");
    assert!(downloads(&home).is_empty(), "denied download saved {:?}", downloads(&home));
    client.answer = "once".into();
    let _ = client.call("browser_open", json!({"url": form}));
    let result = client.click("Download report");
    eprintln!("approved download: {result}");
    settle();
    let saved = downloads(&home);
    assert_eq!(saved.len(), 1, "saved {saved:?}");
    assert_eq!(std::fs::read(&saved[0]).unwrap(), b"REPORT-BYTES");
    assert_eq!(std::fs::metadata(&saved[0]).unwrap().permissions().mode() & 0o777, 0o600);
    // `../report.bin` loses its path, and an executable type gets a `.download` suffix.
    assert_eq!(saved[0].file_name().unwrap(), "report.bin.download", "name not sanitized: {saved:?}");
    // The tab still answers: the download did not deadlock the navigation.
    let after = client.call("browser_snapshot", json!({}));
    assert_eq!(after["isError"], false, "{after}");

    // 6. The file chooser is intercepted and cancelled; real Chrome accepts the method.
    let _ = client.call("browser_open", json!({"url": form}));
    let result = client.click("Attach file");
    eprintln!("file chooser click: {result}");
    let console = Client::text(&client.call("browser_console", json!({})));
    eprintln!("console: {console}");
    for text in [Client::text(&result), console] {
        assert!(!text.contains("-32601") && !text.contains("-32602"), "protocol error: {text}");
    }
    assert_eq!(client.call("browser_snapshot", json!({}))["isError"], false);

    // 7. Control: a navigation to a second, never-denied outside name, approved once, does reach
    //    the outside listener, so the empty log above proves the gate and not a broken fixture.
    assert!(outside.requests().is_empty(), "outside saw {:?}", outside.requests());
    let opened = client.call("browser_open", json!({"url": format!("http://control.test:{}/collect", outside.port)}));
    assert_eq!(opened["isError"], false, "{opened}");
    assert_eq!(outside.count("GET", "/collect"), 1, "{:?}", outside.requests());

    // 8. Enter goes only to a recipient that is known and is still the approved one.
    let sent = || main.count("GET", "/chat-sent");
    let click_at = |x: u32, y: u32| {
        let dispatcher = Arc::clone(&dispatcher);
        move || {
            let mut session = dispatcher.session().lock().unwrap();
            let tab = session.active_session_id().unwrap().to_owned();
            for kind in ["mousePressed", "mouseReleased"] {
                let event = json!({"type": kind, "x": x, "y": y, "button": "left", "clickCount": 1});
                session.send_command("Input.dispatchMouseEvent", event, Some(&tab)).unwrap();
            }
        }
    };
    // Load the chat in a frame and click into its box. The frame is opened by a click because a
    // frame's request is let through only while a tool is waiting for the page.
    let sibling = Fixture::start(main_pages(outside.port));
    let chat_host = format!("{main_origin}/chat-host#{}", sibling.port);
    let focus_in_frame = |client: &mut Client, button: &str, server: &Fixture| {
        let loaded = server.count("GET", "/chat-frame");
        let _ = client.call("browser_open", json!({"url": chat_host}));
        let result = client.click(button);
        settle();
        assert!(server.count("GET", "/chat-frame") > loaded, "{button}: no frame: {result}");
        click_at(20, 20)();
    };
    let enter = json!({"key": "Enter"});
    client.answer = "once".into();

    // 8a. The focus moves to another box while the question is open: nothing is sent.
    let _ = client.call("browser_open", json!({"url": format!("{main_origin}/chat-two")}));
    let (asked, before) = (client.prompts.len(), sent());
    client.before_answer = Some(Box::new(click_at(20, 20)));
    let result = client.call("browser_press", enter.clone());
    eprintln!("Enter after the focus moved: {result}");
    settle();
    assert_eq!(client.prompts.len(), asked + 1);
    assert!(Client::text(&result).contains("the page changed"), "{result}");
    assert_eq!(sent(), before, "Enter reached a box that was not approved");
    // The same press with nothing moving, asked about the box that has the focus now, is sent.
    let result = client.call("browser_press", enter.clone());
    settle();
    assert_eq!(result["isError"], false, "{result}");
    assert!(client.prompts[asked + 1].contains("other draft"), "{}", client.prompts[asked + 1]);
    assert_eq!(sent(), before + 1);

    // 8b. Nothing has the focus: refused without a question.
    let _ = client.call("browser_open", json!({"url": form}));
    let asked = client.prompts.len();
    let result = client.call("browser_press", enter.clone());
    assert!(Client::text(&result).contains("cannot tell what Enter would reach"), "{result}");
    assert_eq!(client.prompts.len(), asked);

    // 8c. Enter requires a top-level recipient even if the frame has the page's origin.
    // The test sends a key directly afterwards to verify that the frame had focus.
    for (button, server) in [("Own chat", &main), ("Other chat", &main), ("Sibling chat", &sibling)] {
        focus_in_frame(&mut client, button, server);
        let sent = || server.count("GET", "/chat-sent");
        let (asked, before) = (client.prompts.len(), sent());
        let result = client.call("browser_press", enter.clone());
        eprintln!("Enter in the frame of {button}: {result}");
        settle();
        assert!(Client::text(&result).contains("cannot tell what Enter would reach"), "{button}: {result}");
        assert_eq!(client.prompts.len(), asked, "{button}");
        assert_eq!(sent(), before, "{button}: Enter reached the frame");
        {
            let mut session = dispatcher.session().lock().unwrap();
            let tab = session.active_session_id().unwrap().to_owned();
            for kind in ["keyDown", "keyUp"] {
                let event = json!({"type": kind, "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13, "text": "\r"});
                session.send_command("Input.dispatchKeyEvent", event, Some(&tab)).unwrap();
            }
        }
        settle();
        assert_eq!(sent(), before + 1, "{button}: the frame never had the focus, so this proves nothing");
    }

    // 8d. Check the exact payload received for unchanged editors, and no send after a rewrite.
    let payloads = || main.requests().iter().filter(|r| r.path.starts_with("/chat-payload/")).count();
    for (page, text, sends) in [
        ("/chat-exact-area", "first line\nsecond line", true),
        ("/chat-rich", "first line\nsecond line", true),
        ("/chat-rewrites-area", "first line\nsecond line", false),
        ("/chat-rewrites-input", "first  line second line", false),
        ("/chat-rewrites-rich", "first line\nsecond line", false),
    ] {
        let _ = client.call("browser_open", json!({"url": format!("{main_origin}{page}")}));
        let (reference, _) = client.find_control("Message");
        let (asked, before) = (client.prompts.len(), payloads());
        let result = client.call(
            "browser_type",
            json!({"ref": reference, "text": text, "submit": true}),
        );
        settle();
        assert_eq!(client.prompts.len(), asked + 1, "{page}");
        assert_eq!(result["isError"], !sends, "{page}: {result}");
        assert_eq!(payloads(), before + usize::from(sends), "{page}");
        if sends {
            assert_eq!(
                main.count("GET", "/chat-payload/first%20line%0Asecond%20line"),
                before + 1, "{page}: different payload reached the server"
            );
        }
    }

    // 8d-2. White space that Chromium lays out in its own way still goes out in one call after one
    // approval. An editor that collapses white space holds a space as a no-break space.
    for (page, text, exact) in [
        ("/chat-rich", "one\n\ntwo", true),
        ("/chat-rich", "one\n\n\ntwo", true),
        ("/chat-rich", "\none", true),
        ("/chat-rich", "end ", false),
        ("/chat-rich", "a  b", false),
        ("/chat-rich", "if x:\n    a    b\n\n  c   d", false),
        ("/chat-splits-lines", "one\ntwo", true),
        ("/chat-splits-lines", "one\n\ntwo", true),
        ("/chat-splits-lines", "a  b", false),
        ("/chat-prewrap", "one\ntwo", true),
        ("/chat-prewrap", "a  b \n\n  c", true),
        ("/chat-plaintext-only", "one\n\n  two", true),
        ("/chat-exact-area", "a  b \n\n  c", true),
    ] {
        let _ = client.call("browser_open", json!({"url": format!("{main_origin}{page}")}));
        let (reference, _) = client.find_control("Message");
        let (asked, before) = (client.prompts.len(), payloads());
        let result = client.call(
            "browser_type",
            json!({"ref": reference, "text": text, "submit": true}),
        );
        settle();
        assert_eq!(client.prompts.len(), asked + 1, "{page} {text:?}: {result}");
        assert_eq!(result["isError"], false, "{page} {text:?}: {result}");
        assert_eq!(payloads(), before + 1, "{page} {text:?}");
        assert_payload(&main, text, exact, page);
    }

    // The same text also goes out in two steps.
    let _ = client.call("browser_open", json!({"url": format!("{main_origin}/chat-rich")}));
    let (reference, _) = client.find_control("Message");
    let result = client.call("browser_type", json!({"ref": reference, "text": "c  d"}));
    assert_eq!(result["isError"], false, "{result}");
    let before = payloads();
    let result = client.call("browser_press", enter.clone());
    settle();
    assert_eq!(result["isError"], false, "{result}");
    assert_eq!(payloads(), before + 1);
    assert_payload(&main, "c  d", false, "/chat-rich in two steps");

    // 8e. Markup editors keep working even if the page wraps the draft again after typing.
    for (page, draft, encoded) in [
        ("/chat-paragraph", "hi team", "hi%20team"),
        ("/chat-span", "hi team", "hi%20team"),
        ("/chat-empty-paragraph", "", "%0A"),
        ("/chat-empty-div", "", "%0A"),
        ("/chat-two-paragraphs", "one", "one%0A%0Atwo"),
    ] {
        let payload = format!("/chat-payload/{encoded}");
        let url = format!("{main_origin}{page}");
        let _ = client.call("browser_open", json!({"url": url}));
        let (asked, before) = (client.prompts.len(), payloads());
        let approved_draft = main.count("GET", &payload);
        let result = client.call("browser_press", enter.clone());
        settle();
        assert_eq!(client.prompts.len(), asked + 1, "{page}: {result}");
        assert!(draft.is_empty() || client.prompts[asked].contains(draft), "{page}");
        assert_eq!(result["isError"], false, "{page}: {result}");
        assert_eq!(payloads(), before + 1, "{page}");
        assert_eq!(main.count("GET", &payload), approved_draft + 1, "{page}");

        let _ = client.call("browser_open", json!({"url": url}));
        let (asked, before) = (client.prompts.len(), payloads());
        let session = Arc::clone(&dispatcher);
        client.before_answer = Some(Box::new(move || {
            let mut session = session.session().lock().unwrap();
            let tab = session.active_session_id().unwrap().to_owned();
            session.send_command("Input.insertText", json!({"text": "changed "}), Some(&tab)).unwrap();
        }));
        let result = client.call("browser_press", enter.clone());
        settle();
        assert_eq!(client.prompts.len(), asked + 1, "{page}");
        assert!(Client::text(&result).contains("the page changed"), "{page}: {result}");
        assert_eq!(payloads(), before, "{page}: sent a changed draft");

        let _ = client.call("browser_open", json!({"url": url}));
        let (reference, _) = client.find_control("Message");
        let (asked, before) = (client.prompts.len(), payloads());
        let approved_draft = main.count("GET", "/chat-payload/new%20draft");
        let result = client.call("browser_type", json!({"ref": reference, "text": "new draft", "submit": true}));
        settle();
        assert_eq!(client.prompts.len(), asked + 1, "{page}");
        assert!(client.prompts[asked].contains("new draft"), "{page}");
        assert_eq!(result["isError"], false, "{page}: {result}");
        assert_eq!(payloads(), before + 1, "{page}");
        assert_eq!(main.count("GET", "/chat-payload/new%20draft"), approved_draft + 1, "{page}");
    }

    let _ = client.call("browser_open", json!({"url": format!("{main_origin}/chat-span-rewrites")}));
    let (reference, _) = client.find_control("Message");
    let (asked, before) = (client.prompts.len(), payloads());
    let result = client.call("browser_type", json!({"ref": reference, "text": "new draft", "submit": true}));
    settle();
    assert_eq!(client.prompts.len(), asked + 1, "{result}");
    assert!(Client::text(&result).contains("text was typed but not submitted"), "{result}");
    assert_eq!(payloads(), before, "sent a draft rewritten inside a span");

    // Unsupported editor content is explained before a question or any input.
    let _ = client.call("browser_open", json!({"url": format!("{main_origin}/chat-unsupported")}));
    let (reference, _) = client.find_control("Message");
    let (asked, before, edited) = (client.prompts.len(), payloads(), main.count("GET", "/chat-edited"));
    for (tool, args) in [
        ("browser_press", enter.clone()),
        ("browser_type", json!({"ref": reference, "text": "new draft", "submit": true})),
    ] {
        let result = client.call(tool, args);
        settle();
        assert!(Client::text(&result).contains("cannot verify this editor's text from its markup"), "{result}");
        assert_eq!(client.prompts.len(), asked, "{tool}");
        assert_eq!(payloads(), before, "{tool}");
        assert_eq!(main.count("GET", "/chat-edited"), edited, "{tool} typed into an unsupported editor");
    }

    // A number or multiple-email field submits the exact value shown for approval.
    let submissions = || main.count("GET", "/chat-native-sent");
    for (page, initial, typed, entered) in [
        ("/chat-number", "7", "42", "42"),
        ("/chat-email", "one@example.test,two@example.test", "new@example.test,last@example.test", "new@example.test,last@example.test"),
        ("/chat-email", "one@example.test,two@example.test", " new@example.test, last@example.test ", "new@example.test,last@example.test"),
    ] {
        let url = format!("{main_origin}{page}");
        let _ = client.call("browser_open", json!({"url": url}));
        let (asked, before) = (client.prompts.len(), submissions());
        let result = client.call("browser_press", enter.clone());
        settle();
        assert_eq!(client.prompts.len(), asked + 1, "{page} press: {result}");
        assert!(client.prompts[asked].contains("/chat-native-sent"), "{page}");
        assert!(client.prompts[asked].contains(&format!("value={initial}")), "{page}");
        assert_eq!(result["isError"], false, "{page} press: {result}");
        assert_eq!(submissions(), before + 1, "{page} press");

        for rewrite in [false, true] {
            let url = if rewrite { format!("{url}-rewrite") } else { url.clone() };
            let _ = client.call("browser_open", json!({"url": url}));
            let (reference, _) = client.find_control("Value");
            let (asked, before) = (client.prompts.len(), submissions());
            let result = client.call("browser_type", json!({"ref": reference, "text": typed, "submit": true}));
            settle();
            assert_eq!(client.prompts.len(), asked + 1, "{page} type, rewrite={rewrite}: {result}");
            assert!(client.prompts[asked].contains(&format!("value={entered}")), "{page}");
            assert_eq!(result["isError"], rewrite, "{page} type, rewrite={rewrite}: {result}");
            assert_eq!(submissions(), before + usize::from(!rewrite), "{page} type, rewrite={rewrite}");
            if rewrite {
                assert!(Client::text(&result).contains("text was typed but not submitted"), "{page}: {result}");
            } else {
                let expected = format!("/chat-native-sent?value={}", entered.replace('@', "%40").replace(',', "%2C"));
                assert!(main.requests().iter().any(|request| request.target == expected), "{page}: wrong value submitted");
            }
        }
    }

    let _ = client.call("browser_open", json!({"url": format!("{main_origin}/chat-date")}));
    let (reference, _) = client.find_control("Value");
    let (asked, before, edited) = (client.prompts.len(), submissions(), main.count("GET", "/chat-edited"));
    let result = client.call("browser_type", json!({"ref": reference, "text": "2026-02-03", "submit": true}));
    settle();
    assert!(Client::text(&result).contains("cannot verify this input type's exact value"), "{result}");
    assert_eq!(client.prompts.len(), asked);
    assert_eq!(submissions(), before);
    assert_eq!(main.count("GET", "/chat-edited"), edited);

    let _ = client.call("browser_close", json!({}));
    drop(client);
    let _ = server.join();
}

/// The launcher with `features.browser_airgap_layers` on: real Chromium takes every switch, opens
/// the prepared profile and reports translation off, on a new profile and on one with those
/// settings turned on.
#[test]
fn a_real_chromium_starts_with_its_background_traffic_off() {
    let Some(real) = find_browser() else {
        assert_ne!(std::env::var("RAGON_REQUIRE_CHROME").as_deref(), Ok("1"), "no browser found");
        eprintln!("SKIP real_chromium_smoke: no Chrome/Chromium binary installed");
        return;
    };
    let _environment = ENVIRONMENT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // The launcher refuses a home below a folder that others may write to, whatever the umask.
    let root = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap();
    use ragon_browser::clean::{CleanBrowser, Mode};
    let layers_home = root.path().join("layers-home");
    std::fs::create_dir(&layers_home).unwrap();
    std::fs::set_permissions(&layers_home, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(
        layers_home.join("config.toml"),
        "[features]\nbrowser_airgap_layers = true\n",
    )
    .unwrap();
    let wrapper = wrapper_for(&real, root.path(), "");
    let profile = layers_home.join("browser/profile-background-off");
    for launch in ["new", "reused"] {
        CleanBrowser::launch(&wrapper, &layers_home, Mode::Headless)
            .unwrap_or_else(|error| panic!("{launch} profile: {error}"))
            .close()
            .unwrap();
        for (file, settings) in [
            (
                "Default/Preferences",
                json!({
                    "translate": {"enabled": true},
                    "session": {"restore_on_startup": 1},
                }),
            ),
            (
                "Local State",
                json!({
                    "was": {"restarted": true},
                    "user_experience_metrics": {"reporting_enabled": true},
                }),
            ),
        ] {
            assert!(profile.join(file).is_file(), "{file} missing");
            std::fs::write(profile.join(file), settings.to_string()).unwrap();
        }
        eprintln!("background suppression on, {launch} profile: launched and closed");
    }
}

/// What an idle real browser asks the network for. A local proxy notes each request and refuses it,
/// so nothing leaves this computer. Each host seen in two and a half minutes was first asked for
/// within 4 s.
#[test]
fn a_real_chromium_with_its_background_traffic_off_asks_for_no_host() {
    let Some(real) = find_browser() else {
        assert_ne!(std::env::var("RAGON_REQUIRE_CHROME").as_deref(), Ok("1"), "no browser found");
        eprintln!("SKIP real_chromium_smoke: no Chrome/Chromium binary installed");
        return;
    };
    let _environment = ENVIRONMENT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // The launcher refuses a home below a folder that others may write to, whatever the umask.
    let root = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap();
    use ragon_browser::clean::{CleanBrowser, Mode};
    let asked = |layers: bool| {
        let home = root.path().join(format!("layers-{layers}"));
        std::fs::create_dir(&home).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(
            home.join("config.toml"),
            format!("[features]\nbrowser_airgap_layers = {layers}\n"),
        )
        .unwrap();
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = proxy.local_addr().unwrap().port();
        let (sender, requests) = channel_pair();
        std::thread::spawn(move || {
            for stream in proxy.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut line = String::new();
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let _ = BufReader::new(&stream).read_line(&mut line);
                let _ = stream.write_all(
                    b"HTTP/1.1 502 Refused\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                if sender.send(line.trim_end().to_owned()).is_err() {
                    return;
                }
            }
        });
        // An unresponsive desktop bus holds every request that carries cookies, and the proxy would
        // miss it. The browser needs no bus.
        let wrapper = home.join("chrome.sh");
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nunset DBUS_SESSION_BUS_ADDRESS\nexec '{}' --proxy-server=127.0.0.1:{port} '--proxy-bypass-list=<-loopback>' \"$@\"\n",
                real.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let browser = CleanBrowser::launch(&wrapper, &home, Mode::Headless).unwrap();
        std::thread::sleep(Duration::from_secs(8));
        assert!(browser.is_running().unwrap());
        browser.close().unwrap();
        requests.try_iter().collect::<Vec<_>>()
    };
    // The control: without the switch the proxy sees the browser's own requests.
    let control = asked(false);
    eprintln!("background traffic on: {control:#?}");
    assert!(!control.is_empty(), "the proxy saw nothing with the background traffic on");
    let left = asked(true);
    assert!(left.is_empty(), "asked for with the background traffic off: {left:#?}");
}

fn channel_pair() -> (Sender<String>, Receiver<String>) {
    channel()
}

// ---------------------------------------------------------------------------------------------
// The air gap
// ---------------------------------------------------------------------------------------------

/// A page that keeps the network busy by itself: a request timer, a redirect, workers, a socket
/// and a peer connection.
fn busy_pages(socket: u16, stun: u16) -> impl Fn(&str, &str) -> Option<(String, Vec<(String, String)>, Vec<u8>)> + Send + Sync + 'static {
    let script = |body: &str| {
        Some(("text/javascript".to_owned(), Vec::new(), body.as_bytes().to_vec()))
    };
    move |_, path| match path {
        "/busy" => html(format!(
            r#"<h1>Busy page</h1><script>
setInterval(() => fetch('/tick').catch(() => 0), 100);
setInterval(() => fetch('/hop').catch(() => 0), 100);
setInterval(() => {{ new Image().src = '/image?' + Math.random(); }}, 100);
new Worker('/worker.js');
new SharedWorker('/shared.js');
navigator.serviceWorker.register('/service.js');
window.socket = new WebSocket('ws://127.0.0.1:{socket}/');
window.peer = new RTCPeerConnection({{iceServers: [{{urls: 'stun:127.0.0.1:{stun}'}}]}});
peer.createDataChannel('x');
peer.createOffer().then(offer => peer.setLocalDescription(offer));
</script>"#
        )),
        "/worker.js" => script("setInterval(() => fetch('/worker-tick').catch(() => 0), 100);"),
        "/shared.js" => script("setInterval(() => fetch('/shared-tick').catch(() => 0), 100);"),
        "/service.js" => script("setInterval(() => fetch('/service-tick').catch(() => 0), 100);"),
        "/hop" => Some((
            "text/html".to_owned(),
            vec![("Location".to_owned(), "/redirected".to_owned())],
            Vec::new(),
        )),
        _ => Some(("text/plain".to_owned(), Vec::new(), b"ok".to_vec())),
    }
}

fn wait_until(what: &str, limit: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !done() {
        assert!(Instant::now() < deadline, "not within {limit:?}: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `ragon browser serve` in this process, its homes, and the real browser it starts.
struct AirGapSession {
    client: Client,
    server: std::thread::JoinHandle<std::io::Result<()>>,
    codex_home: PathBuf,
    /// The file `/airgapped` writes for this conversation.
    level: PathBuf,
    starts: PathBuf,
    _owner: TurnOwner,
    root: tempfile::TempDir,
}

impl AirGapSession {
    /// The caller holds [`ENVIRONMENT`].
    fn start(real: &Path) -> Self {
        let root = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        let home = root.path().join("home");
        let codex_home = root.path().join("codex-home");
        let levels = codex_home.join(ragon_airgapped::SESSION_DIR);
        for dir in [root.path(), &home, &codex_home, &levels] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        // Every start of the browser leaves its process ID, which is also its process group.
        let starts = root.path().join("starts");
        let script = root.path().join("chrome-counted.sh");
        let keychain_arg = mock_keychain_arg();
        std::fs::write(
            &script,
            format!("#!/bin/sh\necho $$ >> '{}'\nexec '{}'{keychain_arg} \"$@\"\n", starts.display(), real.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: the tests of this file take turns, so nothing else reads or writes the environment.
        unsafe {
            for name in [
                ragon_airgapped::ENV_VAR,
                "CODEX_THREAD_ID",
                "CODEX_SESSION_ID",
                "DREAMFERENCE_CONFIG_PATH",
                "DBUS_SESSION_BUS_ADDRESS",
            ] {
                std::env::remove_var(name);
            }
            std::env::set_var("HOME", &home);
            std::env::set_var("CODEX_HOME", &codex_home);
            std::env::set_var("RAGON_BROWSER_EXECUTABLE", &script);
        }

        let channel_path = root.path().join("0123456789abcdef01234567");
        let channel_path = channel_path.to_string_lossy().into_owned();
        // SAFETY: as above. The session's turn channel also says that a person is there.
        unsafe { std::env::set_var(turn::CHANNEL_ENV, &channel_path) };
        let _owner = TurnOwner::start(&channel_path, TURN_ID);
        let (input_server, input_client) = UnixStream::pair().unwrap();
        let (lines_tx, lines_rx) = channel_pair();
        let server = {
            let dispatch = ragon_browser::mcp::production_dispatch(
                codex_home.clone(),
                codex_home.join("requirements.toml"),
            );
            std::thread::spawn(move || {
                run_with_elicitor(
                    BufReader::new(input_server),
                    LineSink { buffer: Vec::new(), lines: lines_tx },
                    Some(channel_path),
                    Duration::from_secs(60),
                    dispatch,
                )
            })
        };
        let client = Client {
            input: input_client,
            lines: lines_rx,
            next_id: 0,
            answer: "deny".into(),
            prompts: Vec::new(),
            before_answer: None,
        };
        let level = levels.join(THREAD_ID);
        Self { client, server, codex_home, level, starts, _owner, root }
    }

    /// The process groups of the browsers started so far.
    fn groups(&self) -> Vec<i32> {
        std::fs::read_to_string(&self.starts)
            .unwrap_or_default()
            .lines()
            .map(|line| line.parse().unwrap())
            .collect()
    }

    fn wait_until_last_browser_ends(&self, what: &str) {
        let group = *self.groups().last().unwrap();
        // SAFETY: signal 0 only asks whether the group exists.
        wait_until(what, Duration::from_secs(10), || unsafe { libc::kill(-group, 0) == -1 });
    }

    fn end(self) {
        drop(self.client);
        let _ = self.server.join();
        drop(self.root);
    }
}

#[test]
fn the_air_gap_ends_a_real_chromium_that_no_call_is_using() {
    let Some(real) = find_browser() else {
        assert_ne!(std::env::var("RAGON_REQUIRE_CHROME").as_deref(), Ok("1"), "no browser found");
        eprintln!("SKIP real_chromium_smoke: no Chrome/Chromium binary installed");
        return;
    };
    let _environment = ENVIRONMENT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut session = AirGapSession::start(&real);

    // The socket server only holds its connection, and says when the browser let go of it.
    let sockets = TcpListener::bind("127.0.0.1:0").unwrap();
    let socket_port = sockets.local_addr().unwrap().port();
    let (socket_tx, socket_rx) = channel();
    std::thread::spawn(move || {
        for stream in sockets.incoming().flatten() {
            let socket_tx = socket_tx.clone();
            std::thread::spawn(move || {
                let _ = socket_tx.send("open");
                let _ = { stream }.read_to_end(&mut Vec::new());
                let _ = socket_tx.send("closed");
            });
        }
    });
    let stun = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    stun.set_nonblocking(true).unwrap();
    let datagrams = || std::iter::from_fn(|| stun.recv_from(&mut [0; 1500]).ok()).count();
    let busy = Fixture::start(busy_pages(socket_port, stun.local_addr().unwrap().port()));
    let url = json!({"url": format!("http://127.0.0.1:{}/busy", busy.port)});

    let refused = |result: &Value| {
        assert_eq!(result["isError"], true, "{result}");
        assert!(Client::text(result).contains("airgapped mode is on"), "{result}");
    };

    // 1. On from the start: nothing starts, not even for a page on this computer.
    let level = session.level.clone();
    std::fs::write(&level, "on").unwrap();
    refused(&session.client.call("browser_open", url.clone()));
    assert_eq!(session.groups(), Vec::<i32>::new());

    // 2. Off: the page keeps sending by itself after the call has returned.
    std::fs::remove_file(&level).unwrap();
    let opened = session.client.call("browser_open", url.clone());
    assert_eq!(opened["isError"], false, "open failed: {opened}");
    for path in ["/tick", "/image", "/redirected"] {
        wait_until(path, Duration::from_secs(15), || busy.count("GET", path) > 2);
    }
    assert_eq!(socket_rx.recv_timeout(Duration::from_secs(10)), Ok("open"));
    settle();
    // What this browser build and the page's hardening let through is told, not asserted.
    for path in ["/worker-tick", "/shared-tick", "/service-tick"] {
        eprintln!("before the switch {path}: {}", busy.count("GET", path));
    }
    eprintln!("before the switch, peer connection datagrams: {}", datagrams());

    // 3. On, as `/airgapped on` writes it, and no further browser call: the browser ends.
    std::fs::write(&level, "on").unwrap();
    session.wait_until_last_browser_ends("the browser's processes end");
    assert_eq!(socket_rx.recv_timeout(Duration::from_secs(5)), Ok("closed"));
    let _ = datagrams();
    let sent = busy.requests().len();
    settle();
    assert_eq!(busy.requests().len(), sent, "requests after the switch");
    assert_eq!(datagrams(), 0, "datagrams after the switch");
    refused(&session.client.call("browser_snapshot", json!({})));
    refused(&session.client.call("browser_open", url.clone()));
    assert_eq!(session.groups().len(), 1);

    // 4. Off again: the next call starts a new browser. A level that cannot be read ends it.
    std::fs::remove_file(&level).unwrap();
    let opened = session.client.call("browser_open", url.clone());
    assert_eq!(opened["isError"], false, "open failed: {opened}");
    std::fs::create_dir(&level).unwrap();
    session.wait_until_last_browser_ends("an unreadable level ends the browser");
    refused(&session.client.call("browser_open", url));
    assert_eq!(session.groups().len(), 2);

    session.end();
}

/// An address of this computer that is not loopback, as another computer would be reached.
#[cfg(target_os = "linux")]
fn outside_address() -> Option<std::net::Ipv4Addr> {
    let probe = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    // Sends nothing: it only asks which address a packet to a documentation network would leave from.
    let routed = probe.connect("192.0.2.1:9").and_then(|()| probe.local_addr());
    match routed.map(|address| address.ip()) {
        Ok(std::net::IpAddr::V4(ip)) if !ip.is_loopback() => Some(ip),
        _ => None,
    }
}

/// A local page that tries to reach `outside` in every way a page has.
#[cfg(target_os = "linux")]
fn reaching_pages(ip: std::net::Ipv4Addr, tcp: u16, udp: u16) -> impl Fn(&str, &str) -> Option<(String, Vec<(String, String)>, Vec<u8>)> + Send + Sync + 'static {
    let outside = format!("{ip}:{tcp}");
    let number = u32::from(ip);
    move |_, path| match path {
        "/reaching" => html(format!(
            r#"<title>Reaching</title><h1>Reaching page</h1><script>
const quiet = run => {{ try {{ const done = run(); done && done.catch && done.catch(() => 0); }} catch (e) {{}} }};
// After the page is loaded and read: nobody answers some of these, which would hold it up.
setTimeout(() => {{
document.body.insertAdjacentHTML('beforeend', `
<link rel=stylesheet href=http://{outside}/style><link rel=preconnect href=http://{outside}>
<img src=/local-image><img src=http://{outside}/image><img src=http://{number}:{tcp}/number>
<img src=http://[::ffff:{ip}]:{tcp}/mapped><iframe src=http://{outside}/frame></iframe>
<img src=http://name.example.com/><img src=http://127.0.0.1.example.com/>
<img src=http://169.254.169.254/><img src=http://[fe80::1]/>`);
quiet(() => fetch('/local-fetch'));
quiet(() => fetch('http://{outside}/fetch', {{mode: 'no-cors'}}));
quiet(() => fetch('/hop', {{mode: 'no-cors'}}));
quiet(() => {{ navigator.sendBeacon('http://{outside}/beacon', 'x'); }});
quiet(() => {{ new EventSource('http://{outside}/events'); }});
quiet(() => {{ new WebSocket('ws://{outside}/socket'); }});
quiet(() => {{ new Worker('/worker.js'); }});
quiet(() => {{ new SharedWorker('/worker.js'); }});
quiet(() => navigator.serviceWorker.register('/service.js'));
quiet(() => new WebTransport('https://{outside}/transport').ready);
quiet(() => {{
    window.peer = new RTCPeerConnection({{iceServers: [{{urls: 'stun:{ip}:{udp}'}},
        {{urls: 'turn:{outside}?transport=tcp', username: 'u', credential: 'p'}}]}});
    peer.createDataChannel('x');
    return peer.createOffer().then(offer => peer.setLocalDescription(offer));
}});
}}, 1500);
</script>"#
        )),
        "/worker.js" | "/service.js" => Some((
            "text/javascript".to_owned(),
            Vec::new(),
            format!("fetch('/local-worker'); fetch('http://{outside}/worker', {{mode: 'no-cors'}}).catch(() => 0);").into_bytes(),
        )),
        "/hop" => Some((
            "text/html".to_owned(),
            vec![("Location".to_owned(), format!("http://{outside}/redirected"))],
            Vec::new(),
        )),
        _ => Some(("text/plain".to_owned(), Vec::new(), b"ok".to_vec())),
    }
}

/// `features.browser_airgap_layers` on: under the air gap a local page works, and nothing it
/// tries leaves this computer.
#[cfg(target_os = "linux")]
#[test]
fn the_air_gap_keeps_a_real_contained_chromium_on_this_computer() {
    let Some(real) = find_browser() else {
        assert_ne!(std::env::var("RAGON_REQUIRE_CHROME").as_deref(), Ok("1"), "no browser found");
        eprintln!("SKIP real_chromium_smoke: no Chrome/Chromium binary installed");
        return;
    };
    let Some(ip) = outside_address() else {
        assert_ne!(std::env::var("RAGON_REQUIRE_CHROME").as_deref(), Ok("1"), "no network interface");
        eprintln!("SKIP real_chromium_smoke: this machine has no address but loopback");
        return;
    };
    let _environment = ENVIRONMENT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut session = AirGapSession::start(&real);
    let level = session.level.clone();
    let config = session.codex_home.join("config.toml");
    let layers = |on: bool| {
        std::fs::write(&config, format!("[features]\nbrowser_airgap_layers = {on}\n")).unwrap();
    };

    // The outside: every connection and every datagram counts, whatever is in it.
    let (seen_tx, seen) = channel();
    let tcp = TcpListener::bind((ip, 0)).unwrap();
    let udp = std::net::UdpSocket::bind((ip, 0)).unwrap();
    let ports = (tcp.local_addr().unwrap().port(), udp.local_addr().unwrap().port());
    let udp_tx = seen_tx.clone();
    std::thread::spawn(move || {
        while udp.recv_from(&mut [0; 1500]).is_ok() {
            let _ = udp_tx.send("datagram".to_owned());
        }
    });
    std::thread::spawn(move || {
        for stream in tcp.incoming().flatten() {
            let seen_tx = seen_tx.clone();
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                let mut line = String::new();
                let _ = BufReader::new(stream).read_line(&mut line);
                let _ = seen_tx.send(format!("connection {}", line.trim()));
            });
        }
    });
    let arrived = || -> std::collections::BTreeSet<String> {
        std::thread::sleep(Duration::from_secs(6));
        seen.try_iter().collect()
    };
    let local = Fixture::start(reaching_pages(ip, ports.0, ports.1));
    let url = json!({"url": format!("http://127.0.0.1:{}/reaching", local.port)});
    let outside_url = json!({"url": format!("http://{ip}:{}/page", ports.0)});
    let opened = |result: &Value| assert_eq!(result["isError"], false, "open failed: {result}");

    // 1. Neither: the page does reach the outside, so silence below means something.
    opened(&session.client.call("browser_open", url.clone()));
    let before = arrived();
    eprintln!("no switch, no air gap: {before:?}");
    assert!(before.contains("datagram"), "{before:?}");
    for way in ["/image ", "/number ", "/fetch ", "/redirected ", "/worker ", "/socket "] {
        assert!(before.iter().any(|line| line.contains(way)), "{way} never arrived: {before:?}");
    }

    // 2. On, with no call running: that browser ends, and the next call gets a contained one.
    layers(true);
    std::fs::write(&level, "on").unwrap();
    session.wait_until_last_browser_ends("the normal browser ends");
    let _ = arrived();
    let served = local.requests().len();
    let result = session.client.call("browser_open", url.clone());
    opened(&result);
    assert!(Client::text(&result).contains("Reaching page"), "{result}");
    let quiet = arrived();
    assert!(quiet.is_empty(), "left this computer: {quiet:?}");
    for path in ["/reaching", "/local-image", "/local-fetch", "/local-worker"] {
        let requests = local.requests();
        assert!(requests[served..].iter().any(|r| r.path == path), "{path} did not load");
    }
    assert_eq!(session.groups().len(), 2);

    // 3. An outside page is refused, and the contained browser stays.
    let refused = session.client.call("browser_open", outside_url.clone());
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(Client::text(&refused).contains("only loopback"), "{refused}");
    assert!(arrived().is_empty());
    opened(&session.client.call("browser_open", url.clone()));
    assert_eq!(session.groups().len(), 2);

    // 4. Off: a normal browser again, whose peer connections still go nowhere.
    std::fs::remove_file(&level).unwrap();
    session.wait_until_last_browser_ends("the contained browser ends");
    opened(&session.client.call("browser_open", url.clone()));
    let after = arrived();
    eprintln!("the switch, no air gap: {after:?}");
    assert!(after.iter().any(|line| line.contains("/image ")), "{after:?}");
    assert!(!after.contains("datagram"), "{after:?}");
    assert_eq!(session.groups().len(), 3);

    // 5. The switch off: the air gap leaves no browser.
    layers(false);
    std::fs::write(&level, "on").unwrap();
    session.wait_until_last_browser_ends("the browser ends");
    let refused = session.client.call("browser_open", url);
    assert!(Client::text(&refused).contains("the browser is off while airgapped mode is on"), "{refused}");
    assert_eq!(session.groups().len(), 3);
    session.end();
}
