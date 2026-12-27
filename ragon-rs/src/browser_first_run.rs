//! The first-run message of browser use (BROWSER_USE §5.1, §5.2, §9.1; row BU28, P4.7).
//!
//! The first time an attended session (the terminal or the desktop app) turns browser use on, the
//! user is told, in plain words and for the browser and system found: which page of the browser
//! switches its consented remote debugging on, what the browser's consent question and automation
//! banner mean, that Ragon works only in its own window and never reads the other windows and
//! tabs, that the browser's own background traffic stays the user's, and what happens instead
//! (the clean browser) when the user's browser cannot be attached.
//!
//! The terminal prints the message once per situation and remembers it in
//! `$CODEX_HOME/browser/first-run/<key>`. The desktop app reads it in the record of the app-server it
//! started, `$CODEX_HOME/browser/app-server.<pid>.<instance>.json`, and keeps its own "seen" note:
//! several live servers share a home (two windows, the editor, containers), so each has a record of its
//! own. Unattended runs (`exec`, Night Shift, automations, SWE-bench) never get here: `browser_session`
//! keeps them out.

use std::path::{Path, PathBuf};

/// The system the launcher runs on, as far as the message differs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Linux,
    MacOs,
    Other,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(target_os = "macos") {
            Os::MacOs
        } else if cfg!(target_os = "linux") {
            Os::Linux
        } else {
            Os::Other
        }
    }

    fn slug(self) -> &'static str {
        match self {
            Os::Linux => "linux",
            Os::MacOs => "macos",
            Os::Other => "other",
        }
    }
}

/// A Chromium-based browser that offers the consented attach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Browser {
    Chrome,
    Chromium,
    Brave,
    Edge,
    Vivaldi,
}

impl Browser {
    pub fn name(self) -> &'static str {
        match self {
            Browser::Chrome => "Google Chrome",
            Browser::Chromium => "Chromium",
            Browser::Brave => "Brave",
            Browser::Edge => "Microsoft Edge",
            Browser::Vivaldi => "Vivaldi",
        }
    }

    fn slug(self) -> &'static str {
        match self {
            Browser::Chrome => "chrome",
            Browser::Chromium => "chromium",
            Browser::Brave => "brave",
            Browser::Edge => "edge",
            Browser::Vivaldi => "vivaldi",
        }
    }

    /// The page of the browser that switches remote debugging on (§5.2): each vendor's own scheme.
    pub fn inspect_page(self) -> &'static str {
        match self {
            Browser::Chrome | Browser::Chromium => "chrome://inspect/#remote-debugging",
            Browser::Brave => "brave://inspect/#remote-debugging",
            Browser::Edge => "edge://inspect/#remote-debugging",
            Browser::Vivaldi => "vivaldi://inspect/#remote-debugging",
        }
    }
}

/// What the launcher found, in the order §5.1 decides it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Situation {
    /// `/airgapped on`: the clean browser, air-gapped (§9.2).
    Airgapped,
    /// A session on a node: the node has no user browser (§5.1).
    Node,
    /// A snap or flatpak browser keeps its profile locked away (§5.2): the clean browser.
    Confined(Browser),
    /// A browser that can be attached.
    Attachable(Browser),
    /// None found, or one without the consented attach (Safari, Firefox): the clean browser.
    NoAttachable,
}

/// The message: a key for "shown once", a title and the lines.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct FirstRun {
    pub key: String,
    pub title: String,
    pub lines: Vec<String>,
}

const OWN_WINDOW: &str = "Ragon works only in one new window of its own, with at most 3 tabs. It never lists or reads your other \
    windows and tabs.";
const CLEAN_TRAFFIC: &str = "The clean browser is Ragon's own: it starts with its background traffic (updates, sync, telemetry) \
    switched off.";

/// The message for a situation on a system.
pub fn message(os: Os, situation: Situation) -> FirstRun {
    let mut message = situation_message(os, situation);
    // BR-5: the one thing macOS does not have is said wherever the browser is introduced.
    if os == Os::MacOs {
        message.lines.push("On macOS the browser runs without the sandbox confinement other platforms add.".to_string());
    }
    message
}

fn situation_message(os: Os, situation: Situation) -> FirstRun {
    let os_slug = os.slug();
    match situation {
        Situation::Attachable(browser) => {
            let name = browser.name();
            let mut lines = vec![
                format!(
                    "Ragon found {name}. To let it work in {name}, switch remote debugging on once: open {} in {name} and turn \
                     on the remote debugging switch there.",
                    browser.inspect_page()
                ),
                format!(
                    "{name} then asks you to allow each connection, and shows a banner that it is being controlled while Ragon \
                     is connected. Allow it only for a task you started; the banner goes away when Ragon disconnects."
                ),
                OWN_WINDOW.to_string(),
                format!(
                    "{name}'s own background traffic (sync, updates, extensions, the vendor's telemetry) stays yours: it was \
                     there before browser use and Ragon's network rules do not cover it. Only the requests of Ragon's own tabs \
                     are Ragon's."
                ),
            ];
            lines.push(match os {
                Os::MacOs => format!("{name} is used when it sits in /Applications."),
                _ => format!("{name} is used when it comes from the vendor's package, not from snap or flatpak."),
            });
            lines.push(
                "Until the switch is on, or when you decline, Ragon uses a clean browser of its own and says so in the first line \
                 of the task."
                    .to_string(),
            );
            FirstRun {
                key: format!("{}-{os_slug}", browser.slug()),
                title: format!("Browser use: Ragon can work in {name}"),
                lines,
            }
        }
        Situation::Confined(browser) => FirstRun {
            key: format!("{}-confined-{os_slug}", browser.slug()),
            title: "Browser use: a clean browser".to_string(),
            lines: vec![
                format!(
                    "{} comes from snap or flatpak, which keeps its profile inside a closed box that Ragon cannot reach, so \
                     Ragon uses a clean browser of its own. Install {} from the vendor's package to let Ragon work in it.",
                    browser.name(),
                    browser.name()
                ),
                "The clean browser opens its own window on your screen, with a separate profile: sign in there when a page asks."
                    .to_string(),
                CLEAN_TRAFFIC.to_string(),
                OWN_WINDOW.to_string(),
            ],
        },
        Situation::NoAttachable => FirstRun {
            key: format!("clean-{os_slug}"),
            title: "Browser use: a clean browser".to_string(),
            lines: vec![
                "Ragon found no browser it can attach to (Chrome, Chromium, Brave, Edge and Vivaldi can be; Safari and Firefox \
                 cannot), so it uses a clean browser of its own."
                    .to_string(),
                "To work in your own browser instead, install one of those and open its inspect page once \
                 (chrome://inspect/#remote-debugging; brave://, edge:// and vivaldi:// work the same way)."
                    .to_string(),
                "The clean browser opens its own window on your screen, with a separate profile: sign in there when a page asks."
                    .to_string(),
                CLEAN_TRAFFIC.to_string(),
                "A browser you run yourself keeps its own background traffic; that is yours, not Ragon's.".to_string(),
            ],
        },
        Situation::Node => FirstRun {
            key: format!("clean-node-{os_slug}"),
            title: "Browser use: the node's clean browser".to_string(),
            lines: vec![
                "This session runs on a node or a machine without a screen, which has no browser of yours, so Ragon uses \
                 its own clean browser, without a window."
                    .to_string(),
                CLEAN_TRAFFIC.to_string(),
                "You cannot watch it live in this version; the screenshots of each step are shown in the chat.".to_string(),
            ],
        },
        Situation::Airgapped => FirstRun {
            key: format!("clean-airgapped-{os_slug}"),
            title: "Browser use: the clean browser, air-gapped".to_string(),
            lines: vec![
                "/airgapped is on, so Ragon uses its clean browser and keeps your own browser out of it. The pages it opens \
                 can reach only what the air gap allows."
                    .to_string(),
                CLEAN_TRAFFIC.to_string(),
                "Turn /airgapped off to let Ragon work in your own browser.".to_string(),
            ],
        },
    }
}

/// Where the browser executables are looked for, per system.
fn linux_candidates() -> [(&'static str, Browser); 8] {
    [
        ("google-chrome-stable", Browser::Chrome),
        ("google-chrome", Browser::Chrome),
        ("chromium", Browser::Chromium),
        ("chromium-browser", Browser::Chromium),
        ("brave-browser", Browser::Brave),
        ("microsoft-edge", Browser::Edge),
        ("microsoft-edge-stable", Browser::Edge),
        ("vivaldi", Browser::Vivaldi),
    ]
}

fn macos_candidates() -> [(&'static str, Browser); 5] {
    [
        ("Google Chrome.app", Browser::Chrome),
        ("Chromium.app", Browser::Chromium),
        ("Brave Browser.app", Browser::Brave),
        ("Microsoft Edge.app", Browser::Edge),
        ("Vivaldi.app", Browser::Vivaldi),
    ]
}

/// A path under snap or flatpak: its profile is not reachable from outside (§5.2).
fn confined(path: &Path) -> bool {
    let text = path.to_string_lossy();
    text.starts_with("/snap/") || text.contains("/flatpak/") || text.contains("/.var/app/")
}

/// The user's Chromium-based browser, if any: the first of the vendor's names found on `path`
/// (Linux) or in `/Applications` and `~/Applications` (macOS). A confined one is reported as such.
pub fn find_browser(os: Os, home: Option<&Path>, path: &std::ffi::OsStr, applications: &[PathBuf]) -> Option<(Browser, bool)> {
    match os {
        Os::Linux => {
            let mut confined_one = None;
            for (name, browser) in linux_candidates() {
                for dir in ragon_safegit::programs::folders(Some(path)) {
                    let candidate = dir.join(name);
                    if candidate.exists() {
                        // Resolve the link: `/usr/bin/chromium` may be a snap wrapper.
                        let real = std::fs::canonicalize(&candidate).unwrap_or(candidate.clone());
                        if confined(&real) || confined(&candidate) {
                            confined_one.get_or_insert(browser);
                        } else {
                            return Some((browser, false));
                        }
                    }
                }
            }
            if let Some(home) = home {
                for (app, browser) in [("org.chromium.Chromium", Browser::Chromium), ("com.brave.Browser", Browser::Brave)] {
                    if home.join(".var/app").join(app).exists() {
                        confined_one.get_or_insert(browser);
                    }
                }
            }
            confined_one.map(|browser| (browser, true))
        }
        Os::MacOs => {
            for (app, browser) in macos_candidates() {
                if applications.iter().any(|dir| dir.join(app).exists()) {
                    return Some((browser, false));
                }
            }
            None
        }
        Os::Other => None,
    }
}

/// The situation of a session, in the order of §5.1: the air gap, a node, then the browser found.
pub fn situation(airgapped: bool, node: bool, found: Option<(Browser, bool)>) -> Situation {
    if airgapped {
        Situation::Airgapped
    } else if node {
        Situation::Node
    } else {
        match found {
            Some((browser, true)) => Situation::Confined(browser),
            Some((browser, false)) => Situation::Attachable(browser),
            None => Situation::NoAttachable,
        }
    }
}

/// What an announcement is made from: injected so the tests need neither a browser nor a home.
pub struct Probe {
    pub os: Os,
    pub airgapped: bool,
    pub node: bool,
    pub home: Option<PathBuf>,
    pub path: std::ffi::OsString,
}

impl Probe {
    /// The real machine: the environment's `PATH`, this system's applications folders.
    pub fn real(airgapped: bool) -> Probe {
        let home = ragon_node_locator::home_dir();
        let node = node_like(home.as_deref(), &|name| std::env::var_os(name));
        Probe {
            os: Os::current(),
            airgapped,
            node,
            home,
            path: std::env::var_os("PATH").unwrap_or_default(),
        }
    }

    pub fn first_run(&self) -> FirstRun {
        let mut applications = vec![PathBuf::from("/Applications")];
        if let Some(home) = &self.home {
            applications.push(home.join("Applications"));
        }
        let found = find_browser(self.os, self.home.as_deref(), &self.path, &applications);
        message(self.os, situation(self.airgapped, self.node, found))
    }
}

/// A node, or a machine with no screen to open a window on: the browser there is Ragon's own, without
/// a window. A node is one by the same rule as `server`'s, not by the mere presence of the file.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn node_like(home: Option<&Path>, var: &impl Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    home.is_some_and(ragon_browser::status::is_node) || !ragon_browser::attach::session_has_screen(var)
}

/// No browser server is published on other systems.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn node_like(_home: Option<&Path>, _var: &impl Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    false
}

/// The marker of a message shown in the terminal.
fn marker(codex_home: &Path, key: &str) -> PathBuf {
    codex_home.join("browser").join("first-run").join(key)
}

/// The text the terminal prints.
pub fn render(message: &FirstRun) -> String {
    let mut text = format!("{}\n", message.title);
    for line in &message.lines {
        text.push_str(&format!("  - {line}\n"));
    }
    text
}

/// Creates `dir` (and its parents) with mode 0700 and refuses a symlinked last component.
fn private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(dir)?;
    if std::fs::symlink_metadata(dir)?.file_type().is_symlink() {
        return Err(std::io::Error::other("a symlinked folder"));
    }
    Ok(())
}

/// Opens `path` for a new file with mode 0600 that never follows a symlink.
fn private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.write(true).create_new(true).open(path)
}

/// Writes `contents` to `path` as a 0600 file: a new file next to it, renamed over it, so an
/// existing symlink at `path` is replaced and never written through. Returns the file, locked before
/// anybody can find it at `path`.
fn write_private(path: &Path, contents: &[u8]) -> std::io::Result<std::fs::File> {
    use std::io::Write;
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let staging = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&staging);
    let written = private_file(&staging).and_then(|mut file| {
        file.write_all(contents)?;
        // A file system without locks keeps the record all the same: `sweep` then leaves it alone too.
        // On Windows a lock would keep readers out, and no server publishes there (#2857).
        #[cfg(unix)]
        let _ = file.try_lock();
        std::fs::rename(&staging, path)?;
        Ok(file)
    });
    written.inspect_err(|_| {
        let _ = std::fs::remove_file(&staging);
    })
}

/// Records that the terminal showed the message called `key`. Never follows a symlink.
fn record_shown(codex_home: &Path, key: &str) {
    let seen = marker(codex_home, key);
    if let Some(parent) = seen.parent() {
        if private_dir(&codex_home.join("browser")).is_ok() && private_dir(parent).is_ok() {
            let _ = private_file(&seen).and_then(|mut file| {
                use std::io::Write;
                file.write_all(b"shown\n")
            });
        }
    }
}

/// What one live app-server tells the app that started it.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ServerRecord<'a> {
    /// The server's own process and instance: the app takes only the record that names the one it started.
    pid: u32,
    instance: &'a str,
    /// Browser use is off only in the user's settings, so the desktop app may switch it on for one
    /// thread (`@Browser`, §10.3).
    switchable: bool,
    /// The first-run message, where browser use is on.
    first_run: Option<&'a FirstRun>,
}

/// The records this process published, open and locked for as long as it lives: the system frees the
/// lock when the process ends, however it ends, and that is how `sweep` knows.
static PUBLISHED: std::sync::Mutex<Vec<(PathBuf, std::fs::File)>> = std::sync::Mutex::new(Vec::new());

fn published() -> std::sync::MutexGuard<'static, Vec<(PathBuf, std::fs::File)>> {
    PUBLISHED.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Carries the name the desktop app gives to the server it starts.
const INSTANCE_ENV: &str = "CODEX_RAGON_APP_SERVER_INSTANCE";

/// Names this process among all servers that ever run in a home. A process id does not: the system
/// gives it out again, and two containers that share a home can have the same one alive in both. As no
/// name comes twice, a record that `sweep` found ended is never replaced by a live server's.
static INSTANCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// The name becomes part of a file name: 32 lowercase hexadecimal digits and nothing else.
fn is_instance(name: &str) -> bool {
    name.len() == 32 && name.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// The name in `given`, or a new one for a server that nobody named (the editor's).
fn instance_from(given: Option<String>) -> String {
    given.filter(|name| is_instance(name)).unwrap_or_else(|| {
        let name: [u8; 16] = rand::random();
        name.iter().map(|byte| format!("{byte:02x}")).collect()
    })
}

fn instance() -> &'static str {
    INSTANCE.get_or_init(|| instance_from(None))
}

/// Consumes the desktop's one-use identity. The pinned dotenv loader reserves the CODEX_ prefix,
/// so home settings cannot supply this value to a later child launcher.
///
/// # Safety
/// Call only at process entry, before starting any other threads.
pub unsafe fn take_instance() {
    if let Some(name) = std::env::var_os(INSTANCE_ENV) {
        // SAFETY: the caller guarantees single-threaded startup.
        unsafe { std::env::remove_var(INSTANCE_ENV) };
        INSTANCE.get_or_init(|| instance_from(name.into_string().ok()));
    }
}

/// Where the app-server with this process id and instance keeps its record.
pub fn server_record(codex_home: &Path, pid: u32, instance: &str) -> PathBuf {
    codex_home.join("browser").join(format!("app-server.{pid}.{instance}.json"))
}

/// Where this process keeps its record.
#[cfg(test)]
pub fn own_record(codex_home: &Path) -> PathBuf {
    server_record(codex_home, std::process::id(), instance())
}

/// Publishes this app-server's record: the composer is available, whether browser use can change for
/// one Work chat, and the first-run message where browser use is on.
pub fn publish(codex_home: &Path, can_switch: bool, first_run: Option<&FirstRun>) {
    publish_as(codex_home, std::process::id(), instance(), can_switch, first_run);
}

fn publish_as(codex_home: &Path, pid: u32, instance: &str, can_switch: bool, first_run: Option<&FirstRun>) {
    let record = ServerRecord { pid, instance, switchable: can_switch, first_run };
    let path = server_record(codex_home, pid, instance);
    if private_dir(&codex_home.join("browser")).is_ok()
        && let Ok(json) = serde_json::to_vec(&record)
        && let Ok(file) = write_private(&path, &json)
    {
        published().push((path, file));
    }
}

/// Removes this process's own record and the records of servers that have ended, whatever their process
/// id was. A live server's record is never touched.
pub fn withdraw(codex_home: &Path) {
    withdraw_as(codex_home, std::process::id(), instance());
}

fn withdraw_as(codex_home: &Path, pid: u32, instance: &str) {
    let dir = codex_home.join("browser");
    if !std::fs::symlink_metadata(&dir).is_ok_and(|metadata| metadata.is_dir()) {
        return;
    }
    let own = server_record(codex_home, pid, instance);
    published().retain(|(path, _)| *path != own);
    let _ = std::fs::remove_file(&own);
    #[cfg(unix)]
    sweep(&dir, &|_| {});
}

/// Removes the records in `dir` whose server has ended: nobody holds their lock any more. What cannot
/// be opened or locked for another reason stays. `found_ended` hears of each before it is removed.
#[cfg(unix)]
fn sweep(dir: &Path, found_ended: &dyn Fn(&Path)) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let server = name.to_str().and_then(|name| name.strip_prefix("app-server.")?.strip_suffix(".json")?.split_once('.'));
        let named = server.is_some_and(|(pid, instance)| {
            !pid.is_empty() && pid.bytes().all(|byte| byte.is_ascii_digit()) && is_instance(instance)
        });
        if !named || !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let ended = std::fs::OpenOptions::new().read(true).write(true).open(entry.path()).ok().filter(|file| file.try_lock().is_ok());
        if ended.is_some() {
            found_ended(&entry.path());
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Announces browser use in the terminal: the message is handed to `deliver` (the launcher's start-up
/// notice, which the TUI shows inside the session) once per situation, and only after `deliver`
/// returned is it recorded as seen. Returns what was delivered, if anything.
pub fn announce(codex_home: &Path, probe: &Probe, deliver: &dyn Fn(&str)) -> Option<String> {
    let message = probe.first_run();
    // `symlink_metadata`: whatever sits at the marker's place, a symlink included, counts as seen
    // and is never followed or written through.
    if std::fs::symlink_metadata(marker(codex_home, &message.key)).is_ok() {
        return None;
    }
    let text = render(&message);
    deliver(text.trim_end());
    record_shown(codex_home, &message.key);
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two servers that are told apart by nothing but this.
    const ONE: &str = "11111111111111111111111111111111";
    const OTHER: &str = "22222222222222222222222222222222";

    fn switchable(home: &Path, pid: u32, instance: &str) -> Option<bool> {
        let record = std::fs::read(server_record(home, pid, instance)).ok()?;
        serde_json::from_slice::<serde_json::Value>(&record).unwrap()["switchable"].as_bool()
    }

    fn text(message: &FirstRun) -> String {
        message.lines.join("\n")
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_node_is_a_non_empty_node_id_or_a_machine_without_a_screen() {
        let home = tempfile::tempdir().unwrap();
        let screen = |name: &str| (name == "DISPLAY").then(|| std::ffi::OsString::from(":0"));
        let no_screen = |_: &str| None;
        let folder = home.path().join(".config/dreamference");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("node-id"), "\n").unwrap();
        // `session_has_screen` needs no variable on macOS or Windows.
        assert!(!node_like(Some(home.path()), &screen), "an empty node-id file is no node");
        if cfg!(target_os = "linux") {
            assert!(node_like(Some(home.path()), &no_screen), "no screen");
            assert!(node_like(None, &no_screen));
        }
        std::fs::write(folder.join("node-id"), "abc\n").unwrap();
        assert!(node_like(Some(home.path()), &screen));
    }

    #[test]
    fn every_macos_message_says_the_browser_is_not_confined() {
        let sentence = "On macOS the browser runs without the sandbox confinement other platforms add.";
        for situation in [
            Situation::Attachable(Browser::Chrome),
            Situation::Confined(Browser::Chromium),
            Situation::NoAttachable,
            Situation::Node,
            Situation::Airgapped,
        ] {
            assert!(text(&message(Os::MacOs, situation)).contains(sentence), "{situation:?}");
            assert!(!text(&message(Os::Linux, situation)).contains(sentence), "{situation:?}");
        }
    }

    #[test]
    fn each_browser_names_its_own_inspect_page() {
        for (browser, page) in [
            (Browser::Chrome, "chrome://inspect/#remote-debugging"),
            (Browser::Chromium, "chrome://inspect/#remote-debugging"),
            (Browser::Brave, "brave://inspect/#remote-debugging"),
            (Browser::Edge, "edge://inspect/#remote-debugging"),
            (Browser::Vivaldi, "vivaldi://inspect/#remote-debugging"),
        ] {
            for os in [Os::Linux, Os::MacOs] {
                let message = message(os, Situation::Attachable(browser));
                assert!(text(&message).contains(page), "{browser:?} on {os:?}");
                assert!(message.title.contains(browser.name()));
            }
        }
    }

    #[test]
    fn the_attach_message_covers_consent_own_window_and_background_traffic() {
        let message = message(Os::Linux, Situation::Attachable(Browser::Chrome));
        let all = text(&message);
        assert!(all.contains("asks you to allow each connection"));
        assert!(all.contains("banner"));
        assert!(all.contains("at most 3 tabs"));
        assert!(all.contains("never lists or reads your other"));
        assert!(all.contains("background traffic") && all.contains("stays yours"));
        assert!(all.contains("clean browser"));
    }

    #[test]
    fn the_message_differs_by_system() {
        let linux = message(Os::Linux, Situation::Attachable(Browser::Brave));
        let mac = message(Os::MacOs, Situation::Attachable(Browser::Brave));
        assert_ne!(linux.key, mac.key);
        assert!(text(&linux).contains("snap or flatpak") && !text(&linux).contains("/Applications"));
        assert!(text(&mac).contains("/Applications") && !text(&mac).contains("flatpak"));
    }

    #[test]
    fn the_fallbacks_say_why_the_clean_browser_is_used() {
        let none = message(Os::MacOs, Situation::NoAttachable);
        assert!(text(&none).contains("Safari and Firefox") && text(&none).contains("clean browser"));
        let node = message(Os::Linux, Situation::Node);
        assert!(text(&node).contains("runs on a node"));
        let air = message(Os::Linux, Situation::Airgapped);
        assert!(text(&air).contains("/airgapped is on") && !text(&air).contains("inspect/"));
        let boxed = message(Os::Linux, Situation::Confined(Browser::Chromium));
        assert!(text(&boxed).contains("snap or flatpak") && text(&boxed).contains("clean browser"));
        let keys = [&none, &node, &air, &boxed].map(|message| message.key.clone());
        assert_eq!(keys.iter().collect::<std::collections::HashSet<_>>().len(), 4);
    }

    #[test]
    fn the_air_gap_and_a_node_beat_a_browser_found() {
        let found = Some((Browser::Chrome, false));
        assert_eq!(situation(true, true, found), Situation::Airgapped);
        assert_eq!(situation(false, true, found), Situation::Node);
        assert_eq!(situation(false, false, found), Situation::Attachable(Browser::Chrome));
        assert_eq!(situation(false, false, Some((Browser::Chromium, true))), Situation::Confined(Browser::Chromium));
        assert_eq!(situation(false, false, None), Situation::NoAttachable);
    }

    #[test]
    fn a_browser_is_found_on_the_path_or_in_applications() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("brave-browser"), "").unwrap();
        let path = std::env::join_paths([&bin]).unwrap();
        assert_eq!(find_browser(Os::Linux, None, &path, &[]), Some((Browser::Brave, false)));
        assert_eq!(find_browser(Os::Linux, None, std::ffi::OsStr::new(""), &[]), None);

        let apps = dir.path().join("Applications");
        std::fs::create_dir_all(apps.join("Microsoft Edge.app")).unwrap();
        std::fs::create_dir_all(apps.join("Safari.app")).unwrap();
        assert_eq!(find_browser(Os::MacOs, None, std::ffi::OsStr::new(""), &[apps.clone()]), Some((Browser::Edge, false)));
        std::fs::remove_dir_all(apps.join("Microsoft Edge.app")).unwrap();
        assert_eq!(find_browser(Os::MacOs, None, std::ffi::OsStr::new(""), &[apps]), None);

        let flat = dir.path().join("home");
        std::fs::create_dir_all(flat.join(".var/app/org.chromium.Chromium")).unwrap();
        assert_eq!(find_browser(Os::Linux, Some(&flat), std::ffi::OsStr::new(""), &[]), Some((Browser::Chromium, true)));
    }

    #[test]
    fn the_terminal_shows_the_message_once_and_the_app_gets_a_file() {
        let home = tempfile::tempdir().unwrap();
        let probe = Probe { os: Os::Linux, airgapped: true, node: false, home: None, path: Default::default() };
        let first = announce(home.path(), &probe, &crate::notice::say).expect("shown the first time");
        assert!(first.contains("/airgapped is on"));
        assert!(announce(home.path(), &probe, &crate::notice::say).is_none(), "not shown twice");
        // Another situation is a first run of its own.
        let node = Probe { node: true, airgapped: false, ..probe };
        assert!(announce(home.path(), &node, &crate::notice::say).is_some());

        let record = own_record(home.path());
        publish(home.path(), false, Some(&node.first_run()));
        let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&record).unwrap()).unwrap();
        assert_eq!(json["pid"], std::process::id());
        assert_eq!(json["switchable"], false);
        assert_eq!(json["firstRun"]["key"], "clean-node-linux");
        assert!(json["firstRun"]["lines"].as_array().is_some_and(|lines| !lines.is_empty()));
        withdraw(home.path());
        assert!(!record.exists());
    }

    #[cfg(unix)]
    #[test]
    fn the_terminal_message_goes_through_the_notice_and_the_marker_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let probe = Probe { os: Os::Linux, airgapped: true, node: false, home: None, path: Default::default() };
        let key = probe.first_run().key;
        let order = std::cell::RefCell::new(Vec::new());
        let marker_path = marker(home.path(), &key);
        let deliver = |line: &str| {
            // The marker does not exist yet while the message is being delivered.
            order.borrow_mut().push(marker_path.exists());
            crate::notice::say(line);
        };
        let shown = announce(home.path(), &probe, &deliver).expect("shown");
        assert_eq!(*order.borrow(), vec![false]);
        assert!(crate::notice::said().iter().any(|line| line == shown.trim_end()));
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&marker_path), 0o600);
        assert_eq!(mode(marker_path.parent().unwrap()), 0o700);
        assert!(announce(home.path(), &probe, &deliver).is_none());
        assert_eq!(order.borrow().len(), 1, "not delivered a second time");
        // The app's record is private too.
        publish(home.path(), false, Some(&probe.first_run()));
        assert_eq!(mode(&own_record(home.path())), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_marker_or_note_is_never_followed() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("target");
        std::fs::write(&target, "keep").unwrap();
        let probe = Probe { os: Os::Linux, airgapped: true, node: false, home: None, path: Default::default() };
        let key = probe.first_run().key;
        std::fs::create_dir_all(home.path().join("browser/first-run")).unwrap();
        std::os::unix::fs::symlink(&target, marker(home.path(), &key)).unwrap();
        std::os::unix::fs::symlink(&target, own_record(home.path())).unwrap();
        assert!(announce(home.path(), &probe, &|_| {}).is_none());
        publish(home.path(), false, Some(&probe.first_run()));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
        assert!(!std::fs::symlink_metadata(own_record(home.path())).unwrap().file_type().is_symlink());
    }

    /// Another server's record: a live one holds its lock, as `publish` does; an ended one does not.
    #[cfg(unix)]
    fn record_of(home: &Path, pid: u32, live: bool) -> (PathBuf, std::fs::File) {
        let path = server_record(home, pid, ONE);
        let mut file = private_file(&path).unwrap();
        std::io::Write::write_all(&mut file, format!("{{\"pid\":{pid},\"switchable\":true}}").as_bytes()).unwrap();
        if live {
            file.try_lock().unwrap();
        }
        (path, file)
    }

    #[cfg(unix)]
    #[test]
    fn a_server_leaves_the_records_of_live_servers_and_clears_those_of_ended_ones() {
        let home = tempfile::tempdir().unwrap();
        private_dir(&home.path().join("browser/first-run")).unwrap();
        let (live, _held) = record_of(home.path(), 4_000_000_001, true);
        let (ended, _) = record_of(home.path(), 4_000_000_002, false);
        let others = [
            "app-server.json".to_string(),
            "app-server.12.json".to_string(),
            "app-server.12.x.json".to_string(),
            format!("app-server.12x.{ONE}.json"),
            format!("app-server.12.{ONE}.json.bak"),
            format!("app-server.12.{ONE}.{OTHER}.json"),
            "first-run/chrome-linux".to_string(),
        ]
        .map(|name| home.path().join("browser").join(name));
        for other in &others {
            std::fs::write(other, "x").unwrap();
        }
        let own = own_record(home.path());
        let before = std::fs::read(&live).unwrap();

        withdraw(home.path());
        publish(home.path(), true, None);
        assert_eq!(std::fs::read(&live).unwrap(), before);
        assert!(!ended.exists());
        assert!(others.iter().all(|other| other.exists()), "only records are cleared");
        let json: serde_json::Value = serde_json::from_slice(&std::fs::read(&own).unwrap()).unwrap();
        assert_eq!(json, serde_json::json!({"pid": std::process::id(), "instance": instance(), "switchable": true, "firstRun": null}));

        // Another server that starts now sees this one as live, until it is gone.
        sweep(&home.path().join("browser"), &|_| {});
        assert!(own.exists());
        published().retain(|(path, _)| *path != own);
        sweep(&home.path().join("browser"), &|_| {});
        assert!(!own.exists());
        assert!(live.exists());
    }

    #[test]
    fn a_server_takes_the_name_it_was_given_or_makes_one() {
        assert_eq!(instance_from(Some(ONE.to_string())), ONE);
        for bad in [None, Some(""), Some("1111"), Some("../../1111111111111111111111111a"), Some("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")] {
            let made = instance_from(bad.map(str::to_string));
            assert!(is_instance(&made), "{made}");
            assert_ne!(made, instance_from(None), "no name comes twice");
        }
    }

    /// #4383: between finding a server ended and removing its record, a new server with the same
    /// process id publishes.
    #[cfg(unix)]
    #[test]
    fn clearing_an_ended_server_spares_the_one_that_took_its_process_id() {
        let home = tempfile::tempdir().unwrap();
        private_dir(&home.path().join("browser")).unwrap();
        let pid = 4_000_000_003;
        drop(record_of(home.path(), pid, false));
        let cleared = std::cell::Cell::new(0);
        sweep(&home.path().join("browser"), &|_| {
            cleared.set(cleared.get() + 1);
            publish_as(home.path(), pid, OTHER, false, None);
        });
        assert_eq!(cleared.get(), 1);
        assert_eq!(switchable(home.path(), pid, OTHER), Some(false), "the live server's record is gone");
        assert_eq!(std::fs::read_dir(home.path().join("browser")).unwrap().count(), 1, "the ended server's record stays");
    }

    /// #4384: in two process namespaces that share a home, two live servers have the same process id.
    #[cfg(unix)]
    #[test]
    fn two_live_servers_with_the_same_process_id_keep_a_record_each() {
        let home = tempfile::tempdir().unwrap();
        let pid = 4_000_000_004;
        let both = || (switchable(home.path(), pid, ONE), switchable(home.path(), pid, OTHER));
        withdraw_as(home.path(), pid, ONE);
        publish_as(home.path(), pid, ONE, true, None);
        withdraw_as(home.path(), pid, OTHER);
        assert_eq!(both().0, Some(true), "the second server's start takes the first one's record");
        publish_as(home.path(), pid, OTHER, false, None);
        assert_eq!(both(), (Some(true), Some(false)));
        // The second one ends, and a third clears what it left.
        let left = server_record(home.path(), pid, OTHER);
        published().retain(|(path, _)| *path != left);
        withdraw(home.path());
        assert_eq!(both(), (Some(true), None));
        // The other way round: the first ends beside a new second.
        publish_as(home.path(), pid, OTHER, false, None);
        withdraw_as(home.path(), pid, ONE);
        assert_eq!(both(), (None, Some(false)));
    }
}
