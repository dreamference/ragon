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
//! `$CODEX_HOME/browser/first-run/<key>`. The desktop app reads `$CODEX_HOME/browser/first-run.json`,
//! which the launcher rewrites at every app start, and keeps its own "seen" note. Unattended runs
//! (`exec`, Night Shift, automations, SWE-bench) never get here: `browser_session` keeps them out.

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
                "This session runs on a node, which has no browser of yours, so Ragon uses the node's own clean browser, \
                 without a window."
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
                for dir in std::env::split_paths(path) {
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
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let node = home.as_ref().is_some_and(|home| home.join(".config/dreamference/node-id").exists());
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
/// existing symlink at `path` is replaced and never written through.
fn write_private(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let staging = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&staging);
    let written = private_file(&staging).and_then(|mut file| file.write_all(contents));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&staging);
        return Err(error);
    }
    std::fs::rename(&staging, path).inspect_err(|_| {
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

/// The note that browser use is off only in the user's settings, so the desktop app may switch it
/// on for one thread (`@Browser`, §10.3): written by the launcher, read by the app's host.
fn switchable(codex_home: &Path) -> PathBuf {
    codex_home.join("browser").join("switchable.json")
}

/// Publishes desktop composer availability and whether browser use can change for one Work chat.
pub fn mark_composer(codex_home: &Path, can_switch: bool) {
    let dir = codex_home.join("browser");
    if private_dir(&dir).is_ok() {
        let _ = write_private(&switchable(codex_home), format!("{{\"switchable\":{can_switch},\"pid\":{}}}\n", std::process::id()).as_bytes());
    }
}

/// Removes the previous desktop launch's browser state.
pub fn withdraw(codex_home: &Path) {
    let dir = codex_home.join("browser");
    if std::fs::symlink_metadata(&dir).is_ok_and(|metadata| metadata.is_dir()) {
        let _ = std::fs::remove_file(dir.join("first-run.json"));
        let _ = std::fs::remove_file(switchable(codex_home));
    }
}

/// Announces browser use for an attended session. The terminal message is handed to `deliver`
/// (the launcher's start-up notice, which the TUI shows inside the session) once per situation,
/// and only after `deliver` returned is it recorded as seen; the desktop app gets
/// `browser/first-run.json`, which it shows once and remembers itself. Returns what was
/// delivered, if anything.
pub fn announce(codex_home: &Path, tui: bool, probe: &Probe, deliver: &dyn Fn(&str)) -> Option<String> {
    let message = probe.first_run();
    if !tui {
        let dir = codex_home.join("browser");
        if private_dir(&dir).is_ok() {
            if let Ok(json) = serde_json::to_string(&message) {
                let _ = write_private(&dir.join("first-run.json"), json.as_bytes());
            }
        }
        return None;
    }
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

    fn text(message: &FirstRun) -> String {
        message.lines.join("\n")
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
        let first = announce(home.path(), true, &probe, &crate::notice::say).expect("shown the first time");
        assert!(first.contains("/airgapped is on"));
        assert!(announce(home.path(), true, &probe, &crate::notice::say).is_none(), "not shown twice");
        // Another situation is a first run of its own.
        let node = Probe { node: true, airgapped: false, ..probe };
        assert!(announce(home.path(), true, &node, &crate::notice::say).is_some());

        assert!(announce(home.path(), false, &node, &crate::notice::say).is_none());
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(home.path().join("browser/first-run.json")).unwrap()).unwrap();
        assert_eq!(json["key"], "clean-node-linux");
        withdraw(home.path());
        assert!(!home.path().join("browser/first-run.json").exists());
        assert!(json["lines"].as_array().is_some_and(|lines| !lines.is_empty()));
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
        let shown = announce(home.path(), true, &probe, &deliver).expect("shown");
        assert_eq!(*order.borrow(), vec![false]);
        assert!(crate::notice::said().iter().any(|line| line == shown.trim_end()));
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&marker_path), 0o600);
        assert_eq!(mode(marker_path.parent().unwrap()), 0o700);
        assert!(announce(home.path(), true, &probe, &deliver).is_none());
        assert_eq!(order.borrow().len(), 1, "not delivered a second time");
        // The app's note is private too.
        announce(home.path(), false, &probe, &deliver);
        assert_eq!(mode(&home.path().join("browser/first-run.json")), 0o600);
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
        std::os::unix::fs::symlink(&target, home.path().join("browser/first-run.json")).unwrap();
        assert!(announce(home.path(), true, &probe, &|_| {}).is_none());
        announce(home.path(), false, &probe, &|_| {});
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
        assert!(!std::fs::symlink_metadata(home.path().join("browser/first-run.json")).unwrap().file_type().is_symlink());
    }
}
