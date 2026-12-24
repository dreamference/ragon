//! `BX7`: attaching to a real Edge or Chrome on Windows (spec §5.2, §15.4).
//!
//! The browser runs headless under a throwaway user-data directory in `%TEMP%`, never a real
//! profile. The directory's `Local State` is seeded with the consent switch the user ticks at
//! `chrome://inspect/#remote-debugging`; the browser is started with
//! `--remote-debugging-port=0`, a test-only switch Ragon never passes to the user's browser,
//! which makes it write `DevToolsActivePort` without a dialog, so no person is needed. A
//! "user tab" holding a secret marker stands for the person's own page.
//!
//! The test then goes through the production path: `attach_windows` reads the directory with the
//! Windows checks, connects only to IPv4 loopback and asks `Browser.getVersion`; the attached
//! scope refuses browser-wide and foreign-target commands before anything is written; the agent
//! opens its own window, navigates it and reads it; and nothing it receives carries the user
//! tab's marker. The consent dialog itself needs a person and a headed browser: an owner script.
//!
//! The test launches real browsers only when `RAGON_LIVE_BROWSER_TESTS=1`; otherwise it skips.
//! `RAGON_BROWSER_EXECUTABLE` names the binaries (`;`-separated); otherwise the installed Edge
//! and Chrome are used. It skips, saying so, when none is found. With `RAGON_REQUIRE_CHROME=1` it
//! fails instead, and also when Chrome was not among the browsers it attached to
//! (`required_chrome.rs`).
#![cfg(windows)]

use ragon_browser::attach::{
    AttachError, AttachOptions, AttachReason, Candidate, attach_windows, check_root,
};
use ragon_browser::config::BrowserConfig;
use ragon_browser::devtools::DevToolsPipe;
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[path = "required_chrome.rs"]
mod required_chrome;

const USER_MARKER: &str = "USER-SECRET-7f3a";
const AGENT_MARKER: &str = "AGENT-PAGE-91c2";

/// The switch that allows launching real browsers: without it the test does nothing.
const LIVE_SWITCH: &str = "RAGON_LIVE_BROWSER_TESTS";

/// Whether the live switch value opts in: exactly `1`.
fn live_enabled(value: Option<std::ffi::OsString>) -> bool {
    value.is_some_and(|value| value == "1")
}

#[test]
fn live_tests_need_the_explicit_switch() {
    assert!(!live_enabled(None));
    assert!(!live_enabled(Some("".into())));
    assert!(!live_enabled(Some("0".into())));
    assert!(!live_enabled(Some("true".into())));
    assert!(live_enabled(Some("1".into())));
}

/// The binaries to test: the named ones, or the installed Edge and Chrome.
fn browsers() -> Vec<PathBuf> {
    if let Some(named) = std::env::var_os("RAGON_BROWSER_EXECUTABLE") {
        return std::env::split_paths(&named)
            .filter(|path| !path.as_os_str().is_empty())
            .collect();
    }
    let mut roots = Vec::new();
    for variable in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(root) = std::env::var_os(variable) {
            roots.push(PathBuf::from(root));
        }
    }
    let mut found = Vec::new();
    for relative in [
        r"Microsoft\Edge\Application\msedge.exe",
        r"Google\Chrome\Application\chrome.exe",
    ] {
        if let Some(path) = roots
            .iter()
            .map(|root| root.join(relative))
            .find(|p| p.is_file())
        {
            found.push(path);
        }
    }
    found
}

/// A headless browser on a throwaway user-data directory, its whole process tree killed and
/// the directory removed on drop.
struct Browser {
    child: Child,
    dir: Option<tempfile::TempDir>,
}

impl Browser {
    fn start(executable: &Path, consent: bool) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("ragon-bx7-")
            .tempdir()
            .unwrap();
        let state = json!({"devtools": {"remote_debugging": {"user-enabled": consent}}});
        std::fs::write(dir.path().join("Local State"), state.to_string()).unwrap();
        let child = Command::new(executable)
            .arg("--headless=new")
            .arg("--remote-debugging-port=0")
            .arg(format!("--user-data-dir={}", dir.path().display()))
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-sync",
                "--disable-extensions",
                "--disable-background-networking",
                "--disable-component-update",
            ])
            .arg(format!("data:text/html,{USER_MARKER}"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let browser = Self {
            child,
            dir: Some(dir),
        };
        let endpoint = browser.root().join("DevToolsActivePort");
        let deadline = Instant::now() + Duration::from_secs(60);
        while !endpoint.is_file() {
            assert!(
                Instant::now() < deadline,
                "{} wrote no DevToolsActivePort",
                executable.display()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        // The browser writes the file in one go; give a slow disk a moment for the second line.
        std::thread::sleep(Duration::from_millis(300));
        browser
    }

    fn root(&self) -> &Path {
        self.dir.as_ref().unwrap().path()
    }

    /// Kills the process tree by its pid and waits for the parent.
    fn kill(&mut self) {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &self.child.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = self.child.wait();
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.kill();
        let Some(dir) = self.dir.take() else { return };
        let path = dir.path().to_path_buf();
        // Child processes can hold files for a moment after the tree is killed.
        let deadline = Instant::now() + Duration::from_secs(20);
        while let Err(error) = std::fs::remove_dir_all(&path) {
            if !path.exists() {
                break;
            }
            if Instant::now() >= deadline {
                if !std::thread::panicking() {
                    panic!("throwaway profile {} not removed: {error}", path.display());
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        drop(dir);
    }
}

/// The user tab's target id, read the way the test (never Ragon) can: the HTTP list.
fn user_tab_id(port: u16) -> String {
    let loopback = Ipv4Addr::LOCALHOST;
    let mut stream = TcpStream::connect((loopback, port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    write!(
        stream,
        "GET /json/list HTTP/1.1\r\nHost: {loopback}:{port}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    // The DevTools HTTP server keeps the connection open: read up to `Content-Length`.
    let mut response = Vec::new();
    let mut chunk = [0u8; 4096];
    let body = loop {
        let read = stream.read(&mut chunk).unwrap();
        assert!(read > 0, "/json/list ended early");
        response.extend_from_slice(&chunk[..read]);
        let text = String::from_utf8_lossy(&response);
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            continue;
        };
        let length = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())?
            })
            .expect("/json/list has a Content-Length");
        if body.len() >= length {
            break body[..length].to_owned();
        }
    };
    let targets: Value = serde_json::from_str(&body).unwrap();
    targets
        .as_array()
        .unwrap()
        .iter()
        .find(|target| {
            target["type"] == "page" && target["url"].as_str().unwrap_or("").starts_with("data:")
        })
        .and_then(|target| target["id"].as_str())
        .expect("the user tab is listed")
        .to_owned()
}

/// Sends a command and waits for its reply, keeping every message received on the way.
fn call(
    pipe: &mut DevToolsPipe,
    seen: &mut Vec<Value>,
    method: &str,
    params: Value,
    session: Option<&str>,
) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    let id = pipe.send(method, params, session, deadline).unwrap();
    loop {
        let message = pipe.receive(deadline).unwrap();
        seen.push(message.clone());
        if message["id"].as_u64() == Some(id) {
            assert!(message.get("error").is_none(), "{method}: {message}");
            return message["result"].clone();
        }
    }
}

fn refused(pipe: &mut DevToolsPipe, method: &str, params: Value, session: Option<&str>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let error = pipe
        .send(method, params, session, deadline)
        .expect_err(method);
    assert_eq!(
        error.kind(),
        io::ErrorKind::PermissionDenied,
        "{method}: {error}"
    );
}

fn enabled_config() -> BrowserConfig {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[features]\nbrowser_attach_windows = true",
    )
    .unwrap();
    BrowserConfig::load(home.path(), &home.path().join("requirements.toml")).unwrap()
}

fn options(browser: &str, root: &Path) -> AttachOptions {
    AttachOptions {
        candidates: vec![Candidate {
            browser: browser.to_owned(),
            root: root.to_owned(),
        }],
        consent_timeout: Duration::from_secs(30),
        interactive: true,
    }
}

/// The whole attach against one binary; returns `Browser.getVersion`'s product.
fn attach_to(executable: &Path) -> String {
    let name = executable
        .file_stem()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let mut browser = Browser::start(executable, true);
    let endpoint = check_root(browser.root()).unwrap();
    let user_tab = user_tab_id(endpoint.port);

    let attached = attach_windows(&enabled_config(), &options(&name, browser.root())).unwrap();
    assert_eq!(attached.browser, name);
    assert!(attached.pipe.is_attached());
    let product = attached.product.clone();
    let mut pipe = attached.pipe;
    let mut seen = Vec::new();

    // Refused before anything is written: browser-wide reads, cookies and storage, script,
    // the user's own tab, and a first tab that is not a window of the agent's own.
    refused(&mut pipe, "Target.getTargets", json!({}), None);
    refused(
        &mut pipe,
        "Target.setDiscoverTargets",
        json!({"discover": true}),
        None,
    );
    refused(&mut pipe, "Storage.getCookies", json!({}), None);
    refused(&mut pipe, "Network.getAllCookies", json!({}), None);
    refused(
        &mut pipe,
        "Target.attachToTarget",
        json!({"targetId": user_tab, "flatten": true}),
        None,
    );
    refused(
        &mut pipe,
        "Target.closeTarget",
        json!({"targetId": user_tab}),
        None,
    );
    refused(
        &mut pipe,
        "Target.activateTarget",
        json!({"targetId": user_tab}),
        None,
    );
    refused(
        &mut pipe,
        "Page.navigate",
        json!({"url": "about:blank"}),
        Some("not-owned"),
    );
    refused(
        &mut pipe,
        "Target.createTarget",
        json!({"url": "about:blank"}),
        None,
    );

    // The agent's own window: created, attached, navigated, read.
    let created = call(
        &mut pipe,
        &mut seen,
        "Target.createTarget",
        json!({"url": "about:blank", "newWindow": true}),
        None,
    );
    let target = created["targetId"].as_str().unwrap().to_owned();
    assert_ne!(target, user_tab);
    assert_eq!(pipe.owned_targets(), [target.clone()]);
    let session = call(
        &mut pipe,
        &mut seen,
        "Target.attachToTarget",
        json!({"targetId": target, "flatten": true}),
        None,
    )["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(pipe.owns_session(&session));
    // Script stays refused even in the agent's own tab.
    refused(
        &mut pipe,
        "Runtime.evaluate",
        json!({"expression": "1"}),
        Some(&session),
    );
    call(
        &mut pipe,
        &mut seen,
        "Page.enable",
        json!({}),
        Some(&session),
    );
    call(
        &mut pipe,
        &mut seen,
        "Page.navigate",
        json!({"url": format!("data:text/html,<p>{AGENT_MARKER}</p>")}),
        Some(&session),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let document = call(
            &mut pipe,
            &mut seen,
            "DOM.getDocument",
            json!({"depth": -1}),
            Some(&session),
        );
        if document.to_string().contains(AGENT_MARKER) {
            break;
        }
        assert!(Instant::now() < deadline, "the agent page never loaded");
        std::thread::sleep(Duration::from_millis(200));
    }
    let shot = call(
        &mut pipe,
        &mut seen,
        "Page.captureScreenshot",
        json!({"format": "png"}),
        Some(&session),
    );
    assert!(shot["data"].as_str().is_some_and(|data| data.len() > 100));
    // A second tab joins the agent's window; it may not open another.
    refused(
        &mut pipe,
        "Target.createTarget",
        json!({"url": "about:blank", "newWindow": true}),
        None,
    );
    call(
        &mut pipe,
        &mut seen,
        "Target.closeTarget",
        json!({"targetId": target}),
        None,
    );

    // Nothing the agent received names or carries the user's tab.
    for message in &seen {
        let text = message.to_string();
        assert!(!text.contains(USER_MARKER), "{text}");
        assert!(!text.contains(&user_tab), "{text}");
    }
    drop(pipe);

    // After the browser is gone the endpoint is stale or absent: never a silent attach.
    browser.kill();
    match attach_windows(&enabled_config(), &options(&name, browser.root())) {
        Err(AttachError::Unreachable(_)) => {}
        Err(AttachError::NoBrowser(checks))
            if matches!(checks[0].status, Err(AttachReason::NotRunning)) => {}
        other => panic!("attach after exit: {other:?}"),
    }
    product
}

/// The browser never switches the consent on by itself, and Ragon does not attach without it.
fn refuses_without_consent(executable: &Path) {
    let browser = Browser::start(executable, false);
    assert_eq!(check_root(browser.root()), Err(AttachReason::NotEnabled));
    let result = attach_windows(&enabled_config(), &options("off", browser.root()));
    assert!(
        matches!(result, Err(AttachError::NoBrowser(_))),
        "{result:?}"
    );
}

#[test]
fn attaches_to_real_edge_and_chrome_on_windows() {
    if !live_enabled(std::env::var_os(LIVE_SWITCH)) {
        eprintln!("skipped: set {LIVE_SWITCH}=1 to launch the installed browsers");
        return;
    }
    let required =
        required_chrome::chrome_required(std::env::var_os(required_chrome::REQUIRE_SWITCH));
    let mut attached = Vec::new();
    for executable in browsers() {
        let product = attach_to(&executable);
        refuses_without_consent(&executable);
        eprintln!("attached: {} = {product}", executable.display());
        attached.push((executable.display().to_string(), product));
    }
    if let Err(error) = required_chrome::check_required(required, &attached) {
        panic!("{error}");
    }
    if attached.is_empty() {
        eprintln!("skipped: no Edge or Chrome found; set RAGON_BROWSER_EXECUTABLE");
    }
}
