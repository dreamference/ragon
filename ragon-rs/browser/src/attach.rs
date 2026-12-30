//! Finding the user's own browser and attaching to it with the browser's consent (`BU12`,
//! specs/DREAMFERENCE_RAGON_BROWSER_USE.md section 5.2).
//!
//! The user switches on "Allow remote debugging for this browser instance" once; the browser
//! then writes `DevToolsActivePort` into its user-data directory and asks, for every
//! connection, "Allow remote debugging?". Ragon reads the endpoint file with `O_NOFOLLOW`,
//! connects to `127.0.0.1` only, and treats the pending dialog as a deadline: a click on Allow
//! answers `Browser.getVersion`, a click on Cancel closes the socket. Ragon never starts the
//! user's browser with debugging switches, never calls `/json/version` (it answers nothing,
//! BU1) and never asks for `Target.getTargets`: it works only in a window it creates itself.

use crate::devtools::DevToolsPipe;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::read_tools::BrowserRuntime;
use crate::websocket::{UpgradeUnavailable, WebSocket};
#[cfg(unix)]
use rustix::fs::{Mode, OFlags, fstat, openat};
#[cfg(unix)]
use rustix::io::Errno;
use serde_json::{Value, json};
use std::fmt;
#[cfg(unix)]
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The longest wait for the person to answer the browser's dialog.
pub const DEFAULT_CONSENT_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a loopback TCP connect waits before treating an unanswering port as unreachable.
/// A running browser accepts the TCP connection at once and holds the WebSocket upgrade while its
/// consent prompt is open.
const LOOPBACK_DIAL_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_LOCAL_STATE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ENDPOINT_BYTES: u64 = 4096;
const PATH_PREFIX: &str = "/devtools/browser/";

/// Where a Chromium-family browser keeps its user-data directory on Linux, in priority order,
/// below the user's home. A directory that does not exist is skipped.
pub const LINUX_PROFILE_ROOTS: &[(&str, &str)] = &[
    ("Google Chrome", ".config/google-chrome"),
    ("Brave", ".config/BraveSoftware/Brave-Browser"),
    ("Chromium", ".config/chromium"),
    ("Microsoft Edge", ".config/microsoft-edge"),
    ("Vivaldi", ".config/vivaldi"),
    ("Chromium (snap)", "snap/chromium/common/chromium"),
    (
        "Google Chrome (flatpak)",
        ".var/app/com.google.Chrome/config/google-chrome",
    ),
    ("Chromium (flatpak)", ".var/app/org.chromium.Chromium/config/chromium"),
];
/// The same on macOS.
pub const MACOS_PROFILE_ROOTS: &[(&str, &str)] = &[
    (
        "Google Chrome",
        "Library/Application Support/Google/Chrome",
    ),
    (
        "Brave",
        "Library/Application Support/BraveSoftware/Brave-Browser",
    ),
    ("Chromium", "Library/Application Support/Chromium"),
    ("Microsoft Edge", "Library/Application Support/Microsoft Edge"),
    ("Vivaldi", "Library/Application Support/Vivaldi"),
];
/// On Windows the directories sit below the user's `LocalAppData` folder (`BX7`); Edge comes
/// with every Windows install, so it follows Chrome.
#[cfg(windows)]
const PROFILE_ROOTS: &[(&str, &str)] = &[
    ("Google Chrome", r"Google\Chrome\User Data"),
    ("Microsoft Edge", r"Microsoft\Edge\User Data"),
    ("Brave", r"BraveSoftware\Brave-Browser\User Data"),
    ("Chromium", r"Chromium\User Data"),
];
#[cfg(target_os = "macos")]
const PROFILE_ROOTS: &[(&str, &str)] = MACOS_PROFILE_ROOTS;
#[cfg(not(any(target_os = "macos", windows)))]
const PROFILE_ROOTS: &[(&str, &str)] = LINUX_PROFILE_ROOTS;

/// Reads one file of a user-data directory with the attach's own safety checks (`O_NOFOLLOW`,
/// owned by the user, not world-writable, size-capped). `Ok(None)`: absent. Used by
/// `ragon browser status`, which never connects to anything.
pub fn read_profile_file(
    root: &Path,
    name: &str,
    limit: u64,
) -> Result<Option<Vec<u8>>, AttachReason> {
    let directory = open_directory(root)?;
    read_file(&directory, name, limit)
}

/// A user-data directory to look in.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Candidate {
    pub browser: String,
    pub root: PathBuf,
}

/// The default candidates below `home`, in priority order. On Windows they sit below the
/// `LocalAppData` known folder, or `home\AppData\Local` when it cannot be asked.
pub fn default_candidates(home: &Path) -> Vec<Candidate> {
    #[cfg(windows)]
    let base = crate::config::windows_local_app_data_dir()
        .unwrap_or_else(|| home.join("AppData").join("Local"));
    #[cfg(not(windows))]
    let base = home.to_path_buf();
    PROFILE_ROOTS
        .iter()
        .map(|(browser, relative)| Candidate {
            browser: (*browser).to_owned(),
            root: base.join(relative),
        })
        .collect()
}

/// The loopback DevTools endpoint a browser published.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Endpoint {
    pub port: u16,
    /// Always `/devtools/browser/<id>`.
    pub path: String,
}

impl Endpoint {
    /// `ws://127.0.0.1:<port><path>`: the host is never anything else.
    pub fn url(&self) -> String {
        format!("ws://127.0.0.1:{}{}", self.port, self.path)
    }
}

/// Why a browser cannot be attached to, for `ragon browser status` and the first-run message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AttachReason {
    /// No user-data directory.
    NoProfile,
    /// The directory or a file in it is not safe to trust (a symlink, another user's, writable
    /// by everyone, not a regular file, too large).
    Unsafe(String),
    /// `Local State` is absent or unreadable JSON.
    LocalStateUnreadable,
    /// `devtools.remote_debugging.user-enabled` is not `true`: the user has not ticked the box.
    NotEnabled,
    /// Enabled, but no endpoint file: the browser is not running.
    NotRunning,
    /// The endpoint file is not a port and a `/devtools/browser/` path.
    BadEndpoint(String),
}

impl fmt::Display for AttachReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoProfile => f.write_str("no user-data directory"),
            Self::Unsafe(why) => write!(f, "not trusted: {why}"),
            Self::LocalStateUnreadable => f.write_str("`Local State` is missing or unreadable"),
            #[cfg(not(windows))]
            Self::NotEnabled => f.write_str(
                "remote debugging is not switched on (chrome://inspect/#remote-debugging)",
            ),
            #[cfg(windows)]
            Self::NotEnabled => f.write_str(
                "remote debugging is not switched on (chrome://inspect/#remote-debugging, \
                 edge://inspect in Edge)",
            ),
            Self::NotRunning => f.write_str("the browser is not running"),
            Self::BadEndpoint(why) => write!(f, "the endpoint file is invalid: {why}"),
        }
    }
}

/// One candidate's result.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AttachCheck {
    pub browser: String,
    pub root: PathBuf,
    pub status: Result<Endpoint, AttachReason>,
}

/// Checks every candidate, in order, without connecting to anything.
pub fn check_all(candidates: &[Candidate]) -> Vec<AttachCheck> {
    candidates
        .iter()
        .map(|candidate| AttachCheck {
            browser: candidate.browser.clone(),
            root: candidate.root.clone(),
            status: check_root(&candidate.root),
        })
        .collect()
}

/// Checks one user-data directory.
pub fn check_root(root: &Path) -> Result<Endpoint, AttachReason> {
    let directory = open_directory(root)?;
    let local_state = read_file(&directory, "Local State", MAX_LOCAL_STATE_BYTES)?
        .ok_or(AttachReason::LocalStateUnreadable)?;
    let enabled = serde_json::from_slice::<Value>(&local_state)
        .map_err(|_| AttachReason::LocalStateUnreadable)?
        .pointer("/devtools/remote_debugging/user-enabled")
        .and_then(Value::as_bool)
        == Some(true);
    if !enabled {
        return Err(AttachReason::NotEnabled);
    }
    let endpoint = read_file(&directory, "DevToolsActivePort", MAX_ENDPOINT_BYTES)?
        .ok_or(AttachReason::NotRunning)?;
    parse_endpoint(&endpoint)
}

fn unsafe_file(why: &str) -> AttachReason {
    AttachReason::Unsafe(why.to_owned())
}

#[cfg(unix)]
fn open_directory(root: &Path) -> Result<File, AttachReason> {
    let flags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);
    let fd = match rustix::fs::open(root, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Err(AttachReason::NoProfile),
        Err(_) => return Err(unsafe_file("the user-data directory cannot be opened safely")),
    };
    let stat = fstat(&fd).map_err(|_| unsafe_file("the user-data directory cannot be examined"))?;
    // SAFETY: geteuid has no preconditions.
    if stat.st_uid != unsafe { libc::geteuid() } {
        return Err(unsafe_file("the user-data directory is owned by another user"));
    }
    if u32::from(stat.st_mode) & 0o002 != 0 {
        return Err(unsafe_file("the user-data directory is writable by everyone"));
    }
    Ok(File::from(fd))
}

/// Reads `name` in `directory` with `O_NOFOLLOW`: `Ok(None)` when absent.
#[cfg(unix)]
fn read_file(directory: &File, name: &str, limit: u64) -> Result<Option<Vec<u8>>, AttachReason> {
    let flags = OFlags::RDONLY
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC)
        .union(OFlags::NONBLOCK);
    let fd = match openat(directory, name, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(_) => return Err(unsafe_file(&format!("`{name}` is a link or cannot be opened"))),
    };
    let stat = fstat(&fd).map_err(|_| unsafe_file(&format!("`{name}` cannot be examined")))?;
    let mode = u32::from(stat.st_mode);
    if mode & 0o170_000 != 0o100_000 {
        return Err(unsafe_file(&format!("`{name}` is not a regular file")));
    }
    // SAFETY: geteuid has no preconditions.
    if stat.st_uid != unsafe { libc::geteuid() } {
        return Err(unsafe_file(&format!("`{name}` is owned by another user")));
    }
    if mode & 0o002 != 0 {
        return Err(unsafe_file(&format!("`{name}` is writable by everyone")));
    }
    if u64::try_from(stat.st_size).map_or(true, |size| size > limit) {
        return Err(unsafe_file(&format!("`{name}` is too large")));
    }
    let mut bytes = Vec::new();
    File::from(fd)
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unsafe_file(&format!("`{name}` cannot be read")))?;
    if bytes.len() as u64 > limit {
        return Err(unsafe_file(&format!("`{name}` is too large")));
    }
    Ok(Some(bytes))
}

/// An opened user-data directory on Windows: it and every ancestor are held open without delete
/// sharing, and its files are opened relative to its handle.
#[cfg(windows)]
struct Directory {
    held: crate::windows_files::Held,
}

#[cfg(windows)]
fn open_directory(root: &Path) -> Result<Directory, AttachReason> {
    use crate::windows_files::{Problem, open_directory_chain};
    // Every component is opened relative to the one before and kept open.
    match open_directory_chain(root) {
        Ok(held) => Ok(Directory { held }),
        Err(Problem::Absent) => Err(AttachReason::NoProfile),
        Err(Problem::CannotOpen) => {
            Err(unsafe_file("the user-data directory cannot be opened safely"))
        }
        Err(problem) => Err(unsafe_file(&format!("the user-data directory {problem}"))),
    }
}

/// Reads `name` in `directory` without following a reparse point: `Ok(None)` when absent.
#[cfg(windows)]
fn read_file(
    directory: &Directory,
    name: &str,
    limit: u64,
) -> Result<Option<Vec<u8>>, AttachReason> {
    use crate::windows_files::{Problem, open_child};
    let (file, size) = match open_child(&directory.held.directory, name) {
        Ok(opened) => opened,
        Err(Problem::Absent) => return Ok(None),
        Err(problem) => return Err(unsafe_file(&format!("`{name}` {problem}"))),
    };
    if size > limit {
        return Err(unsafe_file(&format!("`{name}` is too large")));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unsafe_file(&format!("`{name}` cannot be read")))?;
    if bytes.len() as u64 > limit {
        return Err(unsafe_file(&format!("`{name}` is too large")));
    }
    Ok(Some(bytes))
}

fn bad(why: &str) -> AttachReason {
    AttachReason::BadEndpoint(why.to_owned())
}

/// Parses `DevToolsActivePort`: a port, then a `/devtools/browser/<id>` path.
pub fn parse_endpoint(bytes: &[u8]) -> Result<Endpoint, AttachReason> {
    let text = std::str::from_utf8(bytes).map_err(|_| bad("not text"))?;
    let mut lines = text.split('\n');
    let port_line = lines.next().unwrap_or_default();
    let path_line = lines.next().ok_or_else(|| bad("no path line"))?;
    if lines.any(|line| !line.trim_end_matches('\r').is_empty()) {
        return Err(bad("unexpected extra lines"));
    }
    let port_line = port_line.trim_end_matches('\r');
    if port_line.is_empty() || !port_line.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad("the port is not a number"));
    }
    let port: u16 = port_line.parse().map_err(|_| bad("the port is out of range"))?;
    if port < 1024 {
        return Err(bad("the port is out of range"));
    }
    let path = path_line.trim_end_matches('\r');
    let id = path
        .strip_prefix(PATH_PREFIX)
        .ok_or_else(|| bad("the path is not /devtools/browser/<id>"))?;
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(bad("the path has characters outside a browser id"));
    }
    Ok(Endpoint {
        port,
        path: path.to_owned(),
    })
}

/// Why an attach did not happen.
#[derive(Debug)]
pub enum AttachError {
    #[cfg(any(windows, test))]
    Disabled,
    /// Nobody is at the screen to answer the browser's dialog (unattended, no display, SSH).
    NotInteractive,
    /// No candidate can be attached to; one check per candidate says why.
    NoBrowser(Vec<AttachCheck>),
    /// The endpoint file named a port nothing listens on.
    Unreachable(io::Error),
    /// The same, for a snap or flatpak browser, whose profile lives inside its confinement.
    Confined(io::Error),
    /// The person clicked Cancel (the socket closed before an answer).
    ConsentDenied,
    /// The dialog stayed unanswered until the deadline.
    ConsentTimedOut,
    /// The browser answered something that is not DevTools.
    Protocol(String),
}

impl fmt::Display for AttachError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            #[cfg(any(windows, test))]
            Self::Disabled => f.write_str("Windows browser attach is disabled"),
            Self::NotInteractive => {
                f.write_str("attaching to the user's browser needs a person at the screen")
            }
            Self::NoBrowser(checks) => {
                f.write_str("no browser can be attached to")?;
                for check in checks {
                    if let Err(reason) = &check.status {
                        write!(f, "; {}: {reason}", check.browser)?;
                    }
                }
                Ok(())
            }
            Self::Unreachable(error) => write!(f, "the browser does not answer: {error}"),
            Self::Confined(error) => write!(f, "the confined browser does not answer: {error}"),
            Self::ConsentDenied => f.write_str("the browser's remote-debugging prompt was declined"),
            Self::ConsentTimedOut => {
                f.write_str("the browser's remote-debugging prompt was not answered in time")
            }
            Self::Protocol(why) => write!(f, "the browser did not speak DevTools: {why}"),
        }
    }
}

impl std::error::Error for AttachError {}

/// What the attach needs to know.
#[derive(Clone, Debug)]
pub struct AttachOptions {
    pub candidates: Vec<Candidate>,
    pub consent_timeout: Duration,
    /// Whether a person can answer the browser's dialog. `false` refuses before anything is
    /// read or opened.
    pub interactive: bool,
}

impl AttachOptions {
    /// The default candidates below `home` and the live session's interactivity.
    pub fn for_home(home: &Path) -> Self {
        Self {
            candidates: default_candidates(home),
            consent_timeout: DEFAULT_CONSENT_TIMEOUT,
            interactive: session_is_interactive(|name| std::env::var_os(name)),
        }
    }
}

/// Whether a person is at this session: a live managed turn (the launcher sets the channel only
/// when the browser server serves an interactive session) and a screen to show the dialog on.
pub fn session_is_interactive(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    #[cfg(unix)]
    {
        let set = |name: &str| var(name).is_some_and(|value| !value.is_empty());
        set(crate::turn::CHANNEL_ENV) && session_has_screen(&var)
    }
    // The managed-turn channel is a Unix socket; a Windows client has no live turn to answer
    // the dialog in yet, so nothing attaches there unattended.
    #[cfg(not(unix))]
    {
        let _ = var;
        false
    }
}

/// Whether this session has a screen to show a browser and its dialog on: a display on Linux, a
/// login that is not over SSH on macOS and Windows. A node, an SSH session and a headless box
/// have none.
pub fn session_has_screen(var: &impl Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    let set = |name: &str| var(name).is_some_and(|value| !value.is_empty());
    #[cfg(any(target_os = "macos", windows))]
    {
        !(set("SSH_CONNECTION") || set("SSH_TTY"))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        set("DISPLAY") || set("WAYLAND_DISPLAY")
    }
}

/// A connected, consented attach.
pub struct AttachedBrowser {
    pub browser: String,
    /// `Browser.getVersion`'s `product`, such as `Chrome/158.0.8127.107`.
    pub product: String,
    /// An attached runtime: `is_attached()` holds, `Browser.close` is never sent, and the first
    /// tab it opens is a new window (`BrowserSession::create_agent_tab`).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub runtime: BrowserRuntime,
    /// On Windows the read tools are not built yet (a later row): the attached connection
    /// itself, already marked attached, so every command goes through the attached scope.
    #[cfg(windows)]
    pub pipe: DevToolsPipe,
}

impl fmt::Debug for AttachedBrowser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AttachedBrowser")
            .field("browser", &self.browser)
            .field("product", &self.product)
            .finish_non_exhaustive()
    }
}

/// Finds the first attachable browser and connects, waiting for the person's consent.
#[cfg(not(windows))]
pub fn attach(options: &AttachOptions) -> Result<AttachedBrowser, AttachError> {
    attach_consented(options)
}

/// Attaches on Windows only when the user opted in and managed policy permits it.
/// The feature switch never grants interactivity or browser consent.
#[cfg(any(windows, test))]
pub fn attach_windows(
    config: &crate::config::BrowserConfig,
    options: &AttachOptions,
) -> Result<AttachedBrowser, AttachError> {
    if !config.windows_attach_enabled() {
        return Err(AttachError::Disabled);
    }
    attach_consented(options)
}

fn attach_consented(options: &AttachOptions) -> Result<AttachedBrowser, AttachError> {
    if !options.interactive {
        return Err(AttachError::NotInteractive);
    }
    let checks = check_all(&options.candidates);
    let mut last_unreachable = None;
    let mut confined = false;
    let mut any_ready = false;
    for check in &checks {
        let Ok(endpoint) = &check.status else {
            continue;
        };
        any_ready = true;
        match connect(endpoint, options.consent_timeout) {
            Ok((pipe, product)) => {
                return Ok(AttachedBrowser {
                    browser: check.browser.clone(),
                    product,
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    runtime: BrowserRuntime::Pipe {
                        pipe,
                        attached: true,
                    },
                    #[cfg(windows)]
                    pipe: {
                        let mut pipe = pipe;
                        pipe.mark_attached();
                        pipe
                    },
                });
            }
            // A stale endpoint file: the browser exited. Try the next browser.
            Err(AttachError::Unreachable(error)) => {
                confined = check.browser.contains("snap") || check.browser.contains("flatpak");
                last_unreachable = Some(error);
            }
            Err(error) => return Err(error),
        }
    }
    match last_unreachable {
        Some(error) if any_ready && confined => Err(AttachError::Confined(error)),
        Some(error) if any_ready => Err(AttachError::Unreachable(error)),
        _ => Err(AttachError::NoBrowser(checks)),
    }
}

/// Connects to one endpoint and asks `Browser.getVersion` under the consent deadline.
fn connect(endpoint: &Endpoint, consent: Duration) -> Result<(DevToolsPipe, String), AttachError> {
    let deadline = Instant::now() + consent;
    if consent.is_zero() {
        return Err(AttachError::ConsentTimedOut);
    }
    let stream = WebSocket::dial(endpoint.port, consent.min(LOOPBACK_DIAL_TIMEOUT))
        .map_err(AttachError::Unreachable)?;
    let socket = WebSocket::upgrade(stream, endpoint.port, &endpoint.path, deadline)
        .map_err(|error| {
            if error.get_ref().is_some_and(|cause| cause.is::<UpgradeUnavailable>()) {
                AttachError::Unreachable(error)
            } else {
                classify(error)
            }
        })?;
    let mut pipe = DevToolsPipe::from_socket(socket);
    let id = pipe
        .send("Browser.getVersion", json!({}), None, deadline)
        .map_err(classify)?;
    loop {
        let message = pipe.receive(deadline).map_err(classify)?;
        if message["id"].as_u64() != Some(id) {
            continue;
        }
        if message.get("error").is_some() {
            return Err(AttachError::Protocol("Browser.getVersion failed".into()));
        }
        let product = message["result"]["product"]
            .as_str()
            .filter(|product| !product.is_empty() && product.len() < 256)
            .ok_or_else(|| AttachError::Protocol("Browser.getVersion has no product".into()))?;
        return Ok((pipe, product.to_owned()));
    }
}

fn classify(error: io::Error) -> AttachError {
    use io::ErrorKind::{
        BrokenPipe, ConnectionAborted, ConnectionReset, InvalidData, TimedOut, UnexpectedEof,
        WouldBlock,
    };
    match error.kind() {
        TimedOut | WouldBlock => AttachError::ConsentTimedOut,
        UnexpectedEof | ConnectionReset | ConnectionAborted | BrokenPipe => {
            AttachError::ConsentDenied
        }
        InvalidData => AttachError::Protocol(error.to_string()),
        _ => AttachError::Protocol(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use super::attach_consented as attach;
    use crate::websocket::test_server as server;
    #[cfg(unix)]
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::thread;

    fn profile(enabled: Option<bool>, endpoint: Option<&str>) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        if let Some(enabled) = enabled {
            let state = json!({"devtools": {"remote_debugging": {"user-enabled": enabled}}});
            std::fs::write(dir.path().join("Local State"), state.to_string()).unwrap();
        }
        if let Some(endpoint) = endpoint {
            std::fs::write(dir.path().join("DevToolsActivePort"), endpoint).unwrap();
        }
        dir
    }

    fn options(root: &Path, consent: Duration) -> AttachOptions {
        AttachOptions {
            candidates: vec![Candidate {
                browser: "Test Browser".into(),
                root: root.to_owned(),
            }],
            consent_timeout: consent,
            interactive: true,
        }
    }

    #[test]
    fn the_default_roots_follow_the_documented_order() {
        let roots = default_candidates(Path::new("/home/u"));
        let names: Vec<_> = roots.iter().map(|c| c.browser.as_str()).collect();
        #[cfg(target_os = "linux")]
        {
            assert_eq!(
                names,
                [
                    "Google Chrome",
                    "Brave",
                    "Chromium",
                    "Microsoft Edge",
                    "Vivaldi",
                    "Chromium (snap)",
                    "Google Chrome (flatpak)",
                    "Chromium (flatpak)"
                ]
            );
            assert_eq!(roots[0].root, Path::new("/home/u/.config/google-chrome"));
            assert_eq!(
                roots[5].root,
                Path::new("/home/u/snap/chromium/common/chromium")
            );
        }
        #[cfg(target_os = "macos")]
        assert_eq!(
            names,
            ["Google Chrome", "Brave", "Chromium", "Microsoft Edge", "Vivaldi"]
        );
        #[cfg(windows)]
        {
            assert_eq!(names, ["Google Chrome", "Microsoft Edge", "Brave", "Chromium"]);
            assert!(
                roots[0].root.ends_with(r"Google\Chrome\User Data"),
                "{:?}",
                roots[0].root
            );
            assert!(roots[1].root.ends_with(r"Microsoft\Edge\User Data"));
            let base = roots[0].root.parent().unwrap().parent().unwrap().parent().unwrap();
            assert!(roots.iter().all(|root| root.root.starts_with(base)));
        }
    }

    #[test]
    fn a_running_enabled_browser_yields_a_loopback_endpoint() {
        let dir = profile(Some(true), Some("9222\n/devtools/browser/80348a7e-c597-434c\n"));
        let endpoint = check_root(dir.path()).unwrap();
        assert_eq!(endpoint.port, 9222);
        assert_eq!(
            endpoint.url(),
            "ws://127.0.0.1:9222/devtools/browser/80348a7e-c597-434c"
        );
    }

    #[test]
    fn each_way_of_not_being_attachable_has_its_own_reason() {
        let port = "9222\n/devtools/browser/abc\n";
        assert_eq!(
            check_root(profile(Some(false), Some(port)).path()),
            Err(AttachReason::NotEnabled)
        );
        assert_eq!(
            check_root(profile(None, Some(port)).path()),
            Err(AttachReason::LocalStateUnreadable)
        );
        let dir = profile(Some(true), None);
        assert_eq!(check_root(dir.path()), Err(AttachReason::NotRunning));
        std::fs::write(dir.path().join("Local State"), r#"{"devtools":{}}"#).unwrap();
        assert_eq!(check_root(dir.path()), Err(AttachReason::NotEnabled));
        std::fs::write(dir.path().join("Local State"), "not json").unwrap();
        assert_eq!(check_root(dir.path()), Err(AttachReason::LocalStateUnreadable));
        assert_eq!(
            check_root(&dir.path().join("absent")),
            Err(AttachReason::NoProfile)
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_and_unsafe_files_are_refused() {
        let port = "9222\n/devtools/browser/abc\n";
        // A symlinked endpoint file.
        let dir = profile(Some(true), None);
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::write(elsewhere.path().join("port"), port).unwrap();
        symlink(elsewhere.path().join("port"), dir.path().join("DevToolsActivePort")).unwrap();
        assert!(matches!(check_root(dir.path()), Err(AttachReason::Unsafe(_))));
        // A symlinked `Local State`.
        let dir = profile(None, Some(port));
        std::fs::write(
            elsewhere.path().join("state"),
            r#"{"devtools":{"remote_debugging":{"user-enabled":true}}}"#,
        )
        .unwrap();
        symlink(elsewhere.path().join("state"), dir.path().join("Local State")).unwrap();
        assert!(matches!(check_root(dir.path()), Err(AttachReason::Unsafe(_))));
        // A symlinked user-data directory.
        let real = profile(Some(true), Some(port));
        let link = elsewhere.path().join("link");
        symlink(real.path(), &link).unwrap();
        assert!(matches!(check_root(&link), Err(AttachReason::Unsafe(_))));
        // A world-writable file, a world-writable directory, a directory in place of a file.
        let dir = profile(Some(true), Some(port));
        let file = dir.path().join("DevToolsActivePort");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(matches!(check_root(dir.path()), Err(AttachReason::Unsafe(_))));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(matches!(check_root(dir.path()), Err(AttachReason::Unsafe(_))));
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(matches!(check_root(dir.path()), Err(AttachReason::Unsafe(_))));
        // An oversized endpoint file.
        std::fs::remove_dir(&file).unwrap();
        std::fs::write(&file, "9".repeat(5000)).unwrap();
        assert!(matches!(check_root(dir.path()), Err(AttachReason::Unsafe(_))));
    }

    /// Runs a Windows tool that ships with every install and asserts it succeeded.
    #[cfg(windows)]
    fn run(program: &str, args: &[&std::ffi::OsStr]) {
        let status = std::process::Command::new(program)
            .args(args)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "{program} {args:?}");
    }

    /// Gives the Everyone group (S-1-1-0) Modify on `path`: the Windows form of mode 0o666.
    #[cfg(windows)]
    fn grant_everyone_modify(path: &Path) {
        run(
            "icacls",
            &[path.as_os_str(), "/grant".as_ref(), "*S-1-1-0:(M)".as_ref()],
        );
    }

    #[cfg(windows)]
    fn remove_everyone(path: &Path) {
        run(
            "icacls",
            &[path.as_os_str(), "/remove:g".as_ref(), "*S-1-1-0".as_ref()],
        );
    }

    #[cfg(windows)]
    #[test]
    fn junctions_links_and_unsafe_files_are_refused_on_windows() {
        let port = "9222\n/devtools/browser/abc\n";
        assert!(check_root(profile(Some(true), Some(port)).path()).is_ok());
        // A junction in place of the user-data directory: a user can make one without any
        // privilege, so it is the link an attacker would use.
        let real = profile(Some(true), Some(port));
        let elsewhere = tempfile::tempdir().unwrap();
        let junction = elsewhere.path().join("junction");
        run(
            "cmd",
            &[
                "/c".as_ref(),
                "mklink".as_ref(),
                "/J".as_ref(),
                junction.as_os_str(),
                real.path().as_os_str(),
            ],
        );
        let result = check_root(&junction);
        assert!(matches!(&result, Err(AttachReason::Unsafe(why)) if why.contains("link")), "{result:?}");
        std::fs::remove_dir(&junction).unwrap();
        // A file symlink needs a privilege or developer mode; where it can be made, it is
        // refused too.
        let dir = profile(Some(true), None);
        std::fs::write(elsewhere.path().join("port"), port).unwrap();
        match std::os::windows::fs::symlink_file(
            elsewhere.path().join("port"),
            dir.path().join("DevToolsActivePort"),
        ) {
            Ok(()) => assert!(matches!(check_root(dir.path()), Err(AttachReason::Unsafe(_)))),
            Err(error) => eprintln!("file symlink case not run: {error}"),
        }
        // Writable by everyone: the file, then the directory.
        let dir = profile(Some(true), Some(port));
        let file = dir.path().join("DevToolsActivePort");
        grant_everyone_modify(&file);
        let result = check_root(dir.path());
        assert!(
            matches!(&result, Err(AttachReason::Unsafe(why)) if why.contains("writable by everyone")),
            "{result:?}"
        );
        remove_everyone(&file);
        assert!(check_root(dir.path()).is_ok());
        grant_everyone_modify(dir.path());
        assert!(matches!(check_root(dir.path()), Err(AttachReason::Unsafe(_))));
        remove_everyone(dir.path());
        assert!(check_root(dir.path()).is_ok());
        // A directory in place of the file, a file in place of the directory, an oversized file.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(matches!(check_root(dir.path()), Err(AttachReason::Unsafe(_))));
        std::fs::remove_dir(&file).unwrap();
        assert!(matches!(
            check_root(&dir.path().join("Local State")),
            Err(AttachReason::Unsafe(_))
        ));
        std::fs::write(&file, "9".repeat(5000)).unwrap();
        assert!(matches!(check_root(dir.path()), Err(AttachReason::Unsafe(_))));
    }

    #[cfg(windows)]
    #[test]
    fn the_not_enabled_hint_names_edge_on_windows() {
        let text = AttachReason::NotEnabled.to_string();
        assert!(text.contains("chrome://inspect/#remote-debugging"), "{text}");
        assert!(text.contains("edge://inspect"), "{text}");
    }

    #[test]
    fn malformed_endpoints_are_refused() {
        for text in [
            "",
            "9222\n",
            "9222",
            "80\n/devtools/browser/abc\n",
            "1023\n/devtools/browser/abc\n",
            "65536\n/devtools/browser/abc\n",
            "-9222\n/devtools/browser/abc\n",
            "92 22\n/devtools/browser/abc\n",
            "9222\n/json/version\n",
            "9222\n/devtools/browser/\n",
            "9222\n/devtools/browser/../x\n",
            "9222\n/devtools/browser/a/b\n",
            "9222\n/devtools/browser/a b\n",
            "9222\n/devtools/browser/a?x=1\n",
            "9222\n/devtools/browser/a#f\n",
            "9222\n/devtools/browser/a@evil.example\n",
            "9222\n@evil.example/devtools/browser/a\n",
            "9222\n//evil.example/devtools/browser/a\n",
            "9222\nws://evil.example/devtools/browser/a\n",
            "9222\n/devtools/browser/a\nextra\n",
            "9222\n/devtools/browser/a%2e\n",
        ] {
            assert!(
                matches!(parse_endpoint(text.as_bytes()), Err(AttachReason::BadEndpoint(_))),
                "{text:?}"
            );
        }
        assert!(parse_endpoint(b"1024\r\n/devtools/browser/A_b-1\r\n").is_ok());
        assert!(parse_endpoint(b"65535\n/devtools/browser/abc").is_ok());
        assert!(parse_endpoint(&[0xff, 0xfe]).is_err());
    }

    #[test]
    fn a_session_with_nobody_at_the_screen_never_looks_at_the_profile() {
        let dir = profile(Some(true), Some("9222\n/devtools/browser/abc\n"));
        let mut unattended = options(dir.path(), Duration::from_secs(1));
        unattended.interactive = false;
        assert!(matches!(attach(&unattended), Err(AttachError::NotInteractive)));
        let env = |present: &'static [&'static str]| {
            move |name: &str| present.contains(&name).then(|| "x".into())
        };
        assert!(!session_is_interactive(env(&[])));
        assert!(!session_is_interactive(env(&["DISPLAY"])));
        #[cfg(unix)]
        assert!(!session_is_interactive(env(&[crate::turn::CHANNEL_ENV])) || cfg!(target_os = "macos"));
        #[cfg(target_os = "linux")]
        assert!(session_is_interactive(env(&[crate::turn::CHANNEL_ENV, "WAYLAND_DISPLAY"])));
        // No managed turn reaches a Windows client yet: whatever the environment says, nobody
        // can answer the dialog, so the default options never attach.
        #[cfg(windows)]
        {
            assert!(!session_is_interactive(env(&["RAGON_BROWSER_TURN_CHANNEL", "SESSIONNAME"])));
            assert!(session_has_screen(&env(&[])));
            assert!(!session_has_screen(&env(&["SSH_CONNECTION"])));
            assert!(!AttachOptions::for_home(Path::new(r"C:\absent")).interactive);
        }
    }

    fn browser_dir(port: u16) -> tempfile::TempDir {
        profile(
            Some(true),
            Some(&format!("{port}\n/devtools/browser/mock-id\n")),
        )
    }

    /// A browser that waits `consent_delay`, then allows or cancels.
    fn mock_browser(
        consent_delay: Duration,
        allow: bool,
    ) -> (u16, thread::JoinHandle<Vec<String>>) {
        let (listener, port) = server::listen();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = server::read_request(&mut stream);
            assert!(request.starts_with("GET /devtools/browser/mock-id HTTP/1.1"));
            assert!(request.contains(&format!("Host: 127.0.0.1:{port}\r\n")));
            thread::sleep(consent_delay);
            if !allow {
                return Vec::new(); // the stream drops: close 1006
            }
            server::accept(&mut stream, &request);
            let mut methods = Vec::new();
            while let Ok(text) = server::read_text(&mut stream) {
                let message: Value = serde_json::from_slice(&text).unwrap();
                methods.push(message["method"].as_str().unwrap().to_owned());
                let reply = json!({"id": message["id"], "result": {
                    "protocolVersion": "1.3", "product": "Chrome/158.0.8127.107"}});
                server::write_text(&mut stream, &reply.to_string());
            }
            methods
        });
        (port, handle)
    }

    #[test]
    fn allow_after_a_delayed_click_attaches_and_sends_only_get_version() {
        let (port, handle) = mock_browser(Duration::from_millis(300), true);
        let dir = browser_dir(port);
        let attached = attach(&options(dir.path(), Duration::from_secs(10))).unwrap();
        assert_eq!(attached.browser, "Test Browser");
        assert_eq!(attached.product, "Chrome/158.0.8127.107");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        assert!(matches!(
            attached.runtime,
            BrowserRuntime::Pipe { attached: true, .. }
        ));
        #[cfg(windows)]
        assert!(attached.pipe.is_attached());
        drop(attached);
        assert_eq!(handle.join().unwrap(), ["Browser.getVersion"]);
    }

    fn windows_attach_config(user: &str, managed: &str) -> crate::config::BrowserConfig {
        let home = tempfile::tempdir().unwrap();
        let requirements = home.path().join("requirements.toml");
        std::fs::write(home.path().join("config.toml"), user).unwrap();
        std::fs::write(&requirements, managed).unwrap();
        crate::config::BrowserConfig::load(home.path(), &requirements).unwrap()
    }

    #[test]
    fn windows_attach_switch_off_refuses_before_checking_a_profile() {
        let home = tempfile::tempdir().unwrap();
        let options = options(&home.path().join("missing-profile"), Duration::from_secs(1));
        for (user, managed) in [
            ("", ""),
            ("[features]\nbrowser_attach_windows = false", ""),
            ("", "[features]\nbrowser_attach_windows = true"),
            (
                "[features]\nbrowser_attach_windows = true",
                "[features]\nbrowser_attach_windows = false",
            ),
            (
                "[features]\nbrowser_attach_windows = true",
                "allow_browser_and_computer_use = false",
            ),
        ] {
            let config = windows_attach_config(user, managed);
            assert!(
                matches!(attach_windows(&config, &options), Err(AttachError::Disabled)),
                "user={user:?}, managed={managed:?}"
            );
        }
    }

    #[test]
    fn windows_attach_switch_on_still_requires_a_live_turn_and_consent() {
        let config = windows_attach_config("[features]\nbrowser_attach_windows = true", "");
        let (port, handle) = mock_browser(Duration::from_millis(100), true);
        let dir = browser_dir(port);
        let mut options = options(dir.path(), Duration::from_secs(10));
        options.interactive = false;
        assert!(matches!(
            attach_windows(&config, &options),
            Err(AttachError::NotInteractive)
        ));
        options.interactive = true;
        let attached = attach_windows(&config, &options).unwrap();
        assert_eq!(attached.product, "Chrome/158.0.8127.107");
        drop(attached);
        assert_eq!(handle.join().unwrap(), ["Browser.getVersion"]);
    }

    #[test]
    fn cancel_is_consent_denied() {
        let (port, handle) = mock_browser(Duration::from_millis(100), false);
        let dir = browser_dir(port);
        let result = attach(&options(dir.path(), Duration::from_secs(10)));
        assert!(matches!(result, Err(AttachError::ConsentDenied)), "{result:?}");
        handle.join().unwrap();
    }

    #[test]
    fn a_close_frame_after_the_handshake_is_consent_denied_too() {
        let (listener, port) = server::listen();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = server::read_request(&mut stream);
            server::accept(&mut stream, &request);
            server::read_text(&mut stream).unwrap();
            server::write_frame(&mut stream, true, 0x8, &1006u16.to_be_bytes());
        });
        let dir = browser_dir(port);
        let result = attach(&options(dir.path(), Duration::from_secs(10)));
        assert!(matches!(result, Err(AttachError::ConsentDenied)), "{result:?}");
        handle.join().unwrap();
    }

    #[test]
    fn a_stalled_dialog_times_out_and_closes_the_socket() {
        let (listener, port) = server::listen();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            server::read_request(&mut stream);
            // The dialog is up: nothing is sent. The client must hang up on its own.
            let mut byte = [0u8; 1];
            std::io::Read::read(&mut stream, &mut byte).unwrap()
        });
        let dir = browser_dir(port);
        let started = Instant::now();
        let result = attach(&options(dir.path(), Duration::from_millis(400)));
        assert!(matches!(result, Err(AttachError::ConsentTimedOut)), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(handle.join().unwrap(), 0, "the client closed the socket");
    }

    #[test]
    fn a_stalled_answer_after_the_handshake_times_out_too() {
        let (listener, port) = server::listen();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = server::read_request(&mut stream);
            server::accept(&mut stream, &request);
            let _ = server::read_text(&mut stream);
            // Hold the socket until the client gives up.
            let _ = server::read_frame(&mut stream);
        });
        let dir = browser_dir(port);
        let result = attach(&options(dir.path(), Duration::from_millis(400)));
        assert!(matches!(result, Err(AttachError::ConsentTimedOut)), "{result:?}");
        handle.join().unwrap();
    }

    #[test]
    fn a_stale_endpoint_falls_through_to_the_next_browser() {
        let (_held, stale) = server::refusing();
        let (port, handle) = mock_browser(Duration::ZERO, true);
        let (first, second) = (browser_dir(stale), browser_dir(port));
        let mut both = options(first.path(), Duration::from_secs(10));
        both.candidates.push(Candidate {
            browser: "Second".into(),
            root: second.path().to_owned(),
        });
        assert_eq!(attach(&both).unwrap().browser, "Second");
        handle.join().unwrap();
        let only_stale = options(first.path(), Duration::from_secs(10));
        assert!(matches!(attach(&only_stale), Err(AttachError::Unreachable(_))));
    }

    #[test]
    fn a_reused_endpoint_returning_404_tries_the_next_browser() {
        let (http, stale) = server::listen();
        let reply = thread::spawn(move || {
            use std::io::Write as _;
            let (mut stream, _) = http.accept().unwrap();
            server::read_request(&mut stream);
            stream
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                .unwrap();
        });
        let (port, browser) = mock_browser(Duration::ZERO, true);
        let (first, second) = (browser_dir(stale), browser_dir(port));
        let mut both = options(first.path(), Duration::from_secs(10));
        both.candidates.push(Candidate {
            browser: "Second".into(),
            root: second.path().to_owned(),
        });
        let attached = attach(&both);
        reply.join().unwrap();
        assert_eq!(attached.unwrap().browser, "Second");
        browser.join().unwrap();
    }

    /// A loopback port whose TCP SYNs receive neither `SYN-ACK` nor `RST` (as when a packet
    /// filter drops closed ports, or a socket is bound without listening on macOS).
    #[cfg(unix)]
    fn unanswering_port() -> (Vec<std::os::fd::OwnedFd>, u16) {
        use rustix::net::{
            AddressFamily, SocketAddrV4, SocketFlags, SocketType, bind, getsockname, listen,
            socket_with,
        };
        use std::net::{Ipv4Addr, SocketAddr, TcpStream};
        // macOS has no `SOCK_CLOEXEC`; there the flag is set on the descriptor afterwards.
        #[cfg(not(target_os = "macos"))]
        let flags = SocketFlags::CLOEXEC;
        #[cfg(target_os = "macos")]
        let flags = SocketFlags::empty();
        let listener = socket_with(AddressFamily::INET, SocketType::STREAM, flags, None).unwrap();
        #[cfg(target_os = "macos")]
        rustix::io::fcntl_setfd(&listener, rustix::io::FdFlags::CLOEXEC).unwrap();
        bind(&listener, &SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = match SocketAddr::try_from(getsockname(&listener).unwrap()).unwrap() {
            SocketAddr::V4(addr) => addr.port(),
            SocketAddr::V6(_) => unreachable!(),
        };
        #[cfg(not(target_os = "macos"))]
        listen(&listener, 0).unwrap();
        let mut held = vec![listener];
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        for _ in 0..8 {
            match TcpStream::connect_timeout(&addr, Duration::from_millis(50)) {
                Ok(stream) => held.push(stream.into()),
                Err(error) if error.kind() == io::ErrorKind::TimedOut => return (held, port),
                Err(error) => panic!("expected silent drop on {port}, got {error:?}"),
            }
        }
        panic!("port {port} still accepted connections after filling backlog 0");
    }

    #[cfg(unix)]
    #[test]
    fn an_unanswering_endpoint_falls_through_to_the_next_browser() {
        let (_held, silent) = unanswering_port();
        let (port, handle) = mock_browser(Duration::ZERO, true);
        let (first, second) = (browser_dir(silent), browser_dir(port));
        let mut both = options(first.path(), Duration::from_secs(2));
        both.candidates.push(Candidate {
            browser: "Second".into(),
            root: second.path().to_owned(),
        });
        let started = Instant::now();
        assert_eq!(attach(&both).unwrap().browser, "Second");
        assert!(started.elapsed() < Duration::from_millis(1500));
        handle.join().unwrap();
        let only_silent = options(first.path(), Duration::from_secs(2));
        assert!(matches!(
            attach(&only_silent),
            Err(AttachError::Unreachable(_))
        ));
    }

    #[test]
    fn no_candidate_lists_a_reason_for_each() {
        let off = profile(Some(false), None);
        let missing = off.path().join("absent");
        let mut none = options(off.path(), Duration::from_secs(1));
        none.candidates.push(Candidate {
            browser: "Gone".into(),
            root: missing,
        });
        let error = attach(&none).err().unwrap();
        let text = error.to_string();
        assert!(text.contains("remote debugging is not switched on"), "{text}");
        assert!(text.contains("Gone: no user-data directory"), "{text}");
        assert!(matches!(error, AttachError::NoBrowser(checks) if checks.len() == 2));
    }

    #[test]
    fn a_non_devtools_listener_is_a_protocol_error_and_a_wrong_accept_is_refused() {
        let (listener, port) = server::listen();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            server::read_request(&mut stream);
            std::io::Write::write_all(
                &mut stream,
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                  Connection: Upgrade\r\nSec-WebSocket-Accept: wrong\r\n\r\n",
            )
            .unwrap();
        });
        let dir = browser_dir(port);
        let result = attach(&options(dir.path(), Duration::from_secs(10)));
        assert!(matches!(result, Err(AttachError::Protocol(_))), "{result:?}");
        handle.join().unwrap();
    }
}
