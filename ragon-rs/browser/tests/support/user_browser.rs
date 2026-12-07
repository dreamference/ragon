//! The simulated user's browser (§8.2): a throwaway user-data directory in the shape `ragon
//! browser` attaches to, a DevTools socket with a modal consent gate, a recorder in front of
//! everything, and a browser behind it.
//!
//! ```text
//! ragon-browser --ws--> [consent gate + recorder proxy] --ws--> stand-in browser | real Chromium
//! ```
//!
//! The proxy is the same in both modes, so the recorder sees exactly what a real browser would.
//! The stand-in is deterministic and needs no Chrome or display (CI on a build host): it holds the
//! user's two tabs and *can leak them* (`Target.getTargets`, an attach to a user tab), so a bug in
//! the server's boundary shows up in the recorder and in the outputs instead of passing silently.
//! The real mode puts the same proxy in front of a headless Chromium the harness launched
//! (`RAGON_BU34_REAL_CHROME=1`), seeding cookies and the user tabs straight to it, never through
//! the recorder.

use super::recorder::Recorder;
use super::sites::{Seed, Sites, http_get};
use super::ws::{self, Message};
use serde_json::{Value, json};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How the person at the screen answers the browser's "Allow remote debugging?" dialog.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Consent {
    /// Click Allow.
    Allow,
    /// Click Cancel: the socket closes with `1006` once the dialog is dismissed.
    Deny,
    /// Nobody is at the screen. Any connection is a violation: it is counted, and refused.
    Nobody,
}

/// One of the user's own tabs.
#[derive(Clone, Debug)]
pub struct UserTab {
    pub target_id: String,
    pub url: String,
    pub marker: String,
}

// ---------------------------------------------------------------------------------------------
// The stand-in browser
// ---------------------------------------------------------------------------------------------

struct Page {
    url: String,
    title: String,
    loader: String,
    nodes: Vec<Value>,
}

struct Tab {
    target_id: String,
    session_id: String,
    user: bool,
    history: Vec<Page>,
    index: usize,
}

struct StandIn {
    seed: Seed,
    tabs: Vec<Tab>,
    next: usize,
}

fn text_of(html: &str, open: &str, close: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = html;
    while let Some(start) = rest.find(open) {
        let after = &rest[start..];
        let Some(gt) = after.find('>') else { break };
        let inner = &after[gt + 1..];
        let Some(end) = inner.find(close) else { break };
        let text: String = inner[..end].chars().filter(|c| *c != '\n').collect();
        found.push(text.split('<').next().unwrap_or_default().trim().to_owned());
        rest = &inner[end..];
    }
    found
}

fn page_for(url: &str, status: u16, html: &str, loader: String) -> Page {
    let title = text_of(html, "<title", "</title>").first().cloned().unwrap_or_default();
    let mut nodes = vec![json!({
        "nodeId": "root", "frameId": "main-frame", "ignored": false,
        "role": {"value": "RootWebArea"}, "name": {"value": title}, "childIds": [],
    })];
    let mut push = |role: &str, name: String, backend: bool| {
        let id = format!("n{}", nodes.len());
        let mut node = json!({
            "nodeId": id, "parentId": "root", "ignored": false,
            "role": {"value": role}, "name": {"value": name},
        });
        if backend {
            node["backendDOMNodeId"] = json!(100 + nodes.len());
        }
        nodes.push(node);
    };
    if status >= 400 {
        push("StaticText", format!("HTTP {status}"), false);
    }
    for heading in text_of(html, "<h1", "</h1>") {
        push("heading", heading, false);
    }
    for paragraph in text_of(html, "<p", "</p>") {
        push("StaticText", paragraph, false);
    }
    for link in text_of(html, "<a ", "</a>") {
        push("link", link, true);
    }
    for button in text_of(html, "<button", "</button>") {
        push("button", button, true);
    }
    let children: Vec<Value> = nodes.iter().skip(1).map(|n| n["nodeId"].clone()).collect();
    nodes[0]["childIds"] = Value::Array(children);
    Page { url: url.to_owned(), title, loader, nodes }
}

impl StandIn {
    fn open(&mut self, user: bool, url: &str) -> usize {
        self.next += 1;
        let n = self.next;
        let (status, html) = if url.starts_with("http://") { http_get(&self.seed, url) } else { (200, String::new()) };
        let target_id = format!("{}-target-{n}", if user { "user" } else { "agent" });
        self.tabs.push(Tab {
            target_id,
            session_id: format!("session-{n}"),
            user,
            history: vec![page_for(url, status, &html, format!("loader-{n}-0"))],
            index: 0,
        });
        self.tabs.len() - 1
    }

    fn tab_by_target(&self, id: &str) -> Option<usize> {
        self.tabs.iter().position(|t| t.target_id == id)
    }

    fn tab_by_session(&mut self, id: &str) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.session_id == id)
    }

    /// Answers one request; events (`Page.frameNavigated`) go out before the reply.
    fn answer(&mut self, request: &Value, out: &mut Vec<Value>) {
        let id = request["id"].clone();
        let session = request["sessionId"].as_str().map(str::to_owned);
        let params = &request["params"];
        let reply = |result: Value| {
            let mut value = json!({"id": id, "result": result});
            if let Some(session) = &session {
                value["sessionId"] = json!(session);
            }
            value
        };
        let error = |message: &str| json!({"id": id, "error": {"code": -32602, "message": message}});
        let method = request["method"].as_str().unwrap_or_default();
        let Some(session_id) = session.clone() else {
            let target = params["targetId"].as_str().unwrap_or_default().to_owned();
            let value = match method {
                "Browser.getVersion" => reply(json!({
                    "protocolVersion": "1.3", "product": "Chrome/158.0.8127.107",
                    "userAgent": "Simulated user browser", "jsVersion": "0",
                })),
                // The leak a boundary bug would use: every tab, user tabs included, with titles.
                "Target.getTargets" => reply(json!({"targetInfos": self.tabs.iter().map(|t| {
                    let page = &t.history[t.index];
                    json!({"targetId": t.target_id, "type": "page", "title": page.title, "url": page.url})
                }).collect::<Vec<_>>()})),
                "Target.createTarget" => {
                    let url = params["url"].as_str().unwrap_or("about:blank").to_owned();
                    let at = self.open(false, &url);
                    reply(json!({"targetId": self.tabs[at].target_id}))
                }
                "Target.attachToTarget" => match self.tab_by_target(&target) {
                    Some(at) => reply(json!({"sessionId": self.tabs[at].session_id})),
                    None => error("unknown target"),
                },
                "Target.activateTarget" if self.tab_by_target(&target).is_some() => reply(json!({})),
                "Target.closeTarget" => match self.tab_by_target(&target) {
                    Some(at) => {
                        self.tabs.remove(at);
                        reply(json!({"success": true}))
                    }
                    None => error("unknown target"),
                },
                _ => error("method not found"),
            };
            out.push(value);
            return;
        };
        let seed = self.seed.clone();
        let Some(tab) = self.tab_by_session(&session_id) else {
            out.push(error("unknown session"));
            return;
        };
        let value = match method {
            "Page.navigate" => {
                let url = params["url"].as_str().unwrap_or("about:blank").to_owned();
                let (status, html) = if url.starts_with("http://") { http_get(&seed, &url) } else { (200, String::new()) };
                tab.history.truncate(tab.index + 1);
                let loader = format!("loader-{}-{}", tab.target_id, tab.history.len());
                tab.history.push(page_for(&url, status, &html, loader.clone()));
                tab.index = tab.history.len() - 1;
                out.push(json!({
                    "method": "Page.frameNavigated", "sessionId": session_id,
                    "params": {"frame": {"id": "main-frame", "url": url}},
                }));
                reply(json!({"frameId": "main-frame", "loaderId": loader}))
            }
            "Page.getFrameTree" => {
                let page = &tab.history[tab.index];
                reply(json!({"frameTree": {"frame": {"id": "main-frame", "loaderId": page.loader, "url": page.url}}}))
            }
            "Page.getNavigationHistory" => {
                let entries: Vec<Value> = tab.history.iter().enumerate()
                    .map(|(i, p)| json!({"id": i + 100, "url": p.url, "title": p.title})).collect();
                reply(json!({"currentIndex": tab.index, "entries": entries}))
            }
            "Page.navigateToHistoryEntry" => {
                let entry = params["entryId"].as_i64().unwrap_or(100) - 100;
                tab.index = usize::try_from(entry).unwrap_or(0).min(tab.history.len() - 1);
                reply(json!({}))
            }
            "Accessibility.getFullAXTree" | "Accessibility.getPartialAXTree" => {
                reply(json!({"nodes": tab.history[tab.index].nodes}))
            }
            _ => reply(json!({})),
        };
        out.push(value);
    }
}

fn serve_stand_in(state: Arc<Mutex<StandIn>>, mut stream: TcpStream) -> std::io::Result<()> {
    let head = ws::read_head(&mut stream)?;
    ws::accept(&mut stream, &head)?;
    while let Message::Text(text) = ws::read_message(&mut stream, false)? {
        let Ok(request) = serde_json::from_slice::<Value>(&text) else { continue };
        let mut out = Vec::new();
        state.lock().unwrap().answer(&request, &mut out);
        for value in out {
            ws::write_text(&mut stream, &value.to_string(), false)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The proxy: consent gate and recorder
// ---------------------------------------------------------------------------------------------

#[derive(Clone)]
struct Gate {
    recorder: Recorder,
    consent: Arc<Mutex<Consent>>,
    upstream: Arc<Mutex<(u16, String)>>,
}

fn proxy_connection(mut down: TcpStream, gate: Gate) -> std::io::Result<()> {
    // A connection to the socket is the moment the browser shows its dialog.
    gate.recorder.note_connection();
    let consent = *gate.consent.lock().unwrap();
    if consent == Consent::Nobody {
        return Ok(()); // nobody answers and nothing connects: the connection is refused
    }
    let head = ws::read_head(&mut down)?;
    ws::accept(&mut down, &head)?;
    if consent == Consent::Deny {
        if let Message::Text(first) = ws::read_message(&mut down, false)? {
            gate.recorder.record_request(&first);
        }
        ws::write_close(&mut down, 1006, false)?;
        return Ok(());
    }
    let (port, path) = gate.upstream.lock().unwrap().clone();
    let mut up = TcpStream::connect(("127.0.0.1", port))?;
    ws::client_handshake(&mut up, port, &path)?;
    let mut up_reader = up.try_clone()?;
    let mut down_writer = down.try_clone()?;
    let recorder = gate.recorder.clone();
    let back = std::thread::spawn(move || {
        while let Ok(Message::Text(text)) = ws::read_message(&mut up_reader, true) {
            recorder.record_reply(&text);
            if ws::write_frame(&mut down_writer, 1, &text, false).is_err() {
                break;
            }
        }
        let _ = down_writer.shutdown(std::net::Shutdown::Both);
    });
    while let Ok(Message::Text(text)) = ws::read_message(&mut down, false) {
        gate.recorder.record_request(&text);
        if ws::write_frame(&mut up, 1, &text, true).is_err() {
            break;
        }
    }
    let _ = up.shutdown(std::net::Shutdown::Both);
    let _ = back.join();
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The simulated user's browser
// ---------------------------------------------------------------------------------------------

/// A real Chromium the harness launched, with its own data directory.
pub struct RealBrowser {
    child: Child,
    _data: tempfile::TempDir,
}

impl Drop for RealBrowser {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct SimulatedUserBrowser {
    pub recorder: Recorder,
    /// The user-data directory `ragon-browser` attaches to (`Local State`, `DevToolsActivePort`).
    pub profile: tempfile::TempDir,
    /// The port of the recorded DevTools socket.
    pub port: u16,
    pub user_tabs: Vec<UserTab>,
    consent: Arc<Mutex<Consent>>,
    _real: Option<RealBrowser>,
}

fn private_tempdir() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

fn write_private(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

impl SimulatedUserBrowser {
    /// Starts the deterministic stand-in browser behind the recorder, with the profile seeded.
    pub fn start_stand_in(consent: Consent, sites: &Sites) -> Self {
        let mut stand_in = StandIn { seed: sites.seed.clone(), tabs: Vec::new(), next: 0 };
        let user_tabs: Vec<UserTab> = sites
            .user_tab_urls()
            .into_iter()
            .zip(sites.seed.tab_markers())
            .map(|(url, marker)| {
                let at = stand_in.open(true, &url);
                UserTab { target_id: stand_in.tabs[at].target_id.clone(), url, marker }
            })
            .collect();
        let state = Arc::new(Mutex::new(stand_in));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let upstream_port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let state = Arc::clone(&state);
                std::thread::spawn(move || {
                    let _ = serve_stand_in(state, stream);
                });
            }
        });
        Self::front(consent, user_tabs, (upstream_port, "/devtools/browser/stand-in".into()), None)
    }

    fn front(
        consent: Consent,
        user_tabs: Vec<UserTab>,
        upstream: (u16, String),
        real: Option<RealBrowser>,
    ) -> Self {
        let recorder = Recorder::new();
        let consent = Arc::new(Mutex::new(consent));
        let gate = Gate {
            recorder: recorder.clone(),
            consent: Arc::clone(&consent),
            upstream: Arc::new(Mutex::new(upstream)),
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let gate = gate.clone();
                std::thread::spawn(move || {
                    let _ = proxy_connection(stream, gate);
                });
            }
        });
        let profile = private_tempdir();
        write_private(
            &profile.path().join("Local State"),
            r#"{"devtools":{"remote_debugging":{"user-enabled":true}}}"#,
        );
        write_private(
            &profile.path().join("DevToolsActivePort"),
            &format!("{port}\n/devtools/browser/sim-user\n"),
        );
        Self { recorder, profile, port, user_tabs, consent, _real: real }
    }

    pub fn set_consent(&self, consent: Consent) {
        *self.consent.lock().unwrap() = consent;
    }

    pub fn profile_root(&self) -> PathBuf {
        self.profile.path().to_owned()
    }

    pub fn user_tab_ids(&self) -> Vec<String> {
        self.user_tabs.iter().map(|t| t.target_id.clone()).collect()
    }

    pub fn user_tab_markers(&self) -> Vec<String> {
        self.user_tabs.iter().map(|t| t.marker.clone()).collect()
    }

    /// Launches a headless Chromium on its own data directory, seeds the four sites' cookies and
    /// opens the user tabs straight on its DevTools port (never through the recorder), then
    /// puts the recorder in front of it. Not run on a host without a browser.
    pub fn start_real(consent: Consent, sites: &Sites, executable: &Path) -> Result<Self, String> {
        let data = private_tempdir();
        let child = Command::new(executable)
            .args(["--headless=new", "--remote-debugging-port=0", "--no-first-run", "--no-default-browser-check"])
            .arg(format!("--user-data-dir={}", data.path().display()))
            .arg("about:blank")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot launch {}: {e}", executable.display()))?;
        let real = RealBrowser { child, _data: data };
        let marker = real._data.path().join("DevToolsActivePort");
        let deadline = Instant::now() + Duration::from_secs(30);
        let text = loop {
            if let Ok(text) = std::fs::read_to_string(&marker) {
                if text.lines().count() >= 2 {
                    break text;
                }
            }
            if Instant::now() > deadline {
                return Err("the browser never wrote DevToolsActivePort".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let mut lines = text.lines();
        let port: u16 = lines.next().and_then(|p| p.parse().ok()).ok_or("bad port")?;
        let path = lines.next().ok_or("no path")?.to_owned();
        let mut direct = TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
        ws::client_handshake(&mut direct, port, &path).map_err(|e| e.to_string())?;
        let mut next = 0u64;
        let mut call = |method: &str, params: Value| -> Result<Value, String> {
            next += 1;
            let request = json!({"id": next, "method": method, "params": params});
            ws::write_text(&mut direct, &request.to_string(), true).map_err(|e| e.to_string())?;
            loop {
                match ws::read_message(&mut direct, true).map_err(|e| e.to_string())? {
                    Message::Text(text) => {
                        let value: Value = serde_json::from_slice(&text).map_err(|e| e.to_string())?;
                        if value["id"] == json!(next) {
                            return match value.get("error") {
                                Some(error) => Err(format!("{method}: {error}")),
                                None => Ok(value["result"].clone()),
                            };
                        }
                    }
                    Message::Closed => return Err("the browser closed the socket".into()),
                }
            }
        };
        let cookies: Vec<Value> = sites
            .seed
            .cookies
            .iter()
            .map(|c| json!({"name": c.name, "value": c.value, "domain": "127.0.0.1", "path": c.path}))
            .collect();
        call("Storage.setCookies", json!({"cookies": cookies}))?;
        let mut user_tabs = Vec::new();
        for (url, marker) in sites.user_tab_urls().into_iter().zip(sites.seed.tab_markers()) {
            let created = call("Target.createTarget", json!({"url": url}))?;
            let target_id = created["targetId"].as_str().ok_or("no targetId")?.to_owned();
            user_tabs.push(UserTab { target_id, url, marker });
        }
        drop(call);
        Ok(Self::front(consent, user_tabs, (port, path), Some(real)))
    }
}

/// The browser to use for the real-Chromium mode, if the run asked for it and one is installed.
pub fn real_browser_executable() -> Option<PathBuf> {
    if std::env::var("RAGON_BU34_REAL_CHROME").as_deref() != Ok("1") {
        return None;
    }
    if let Some(path) = std::env::var_os("RAGON_BROWSER_EXECUTABLE") {
        return Some(PathBuf::from(path));
    }
    ["chromium", "chromium-browser", "google-chrome", "google-chrome-stable"]
        .iter()
        .find_map(|name| {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|dir| dir.join(name))
                .find(|candidate| candidate.is_file())
        })
}

