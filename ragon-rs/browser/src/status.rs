//! `ragon browser status [--json] [--test-attach]` (`BU30`, specs/DREAMFERENCE_RAGON_BROWSER_USE.md
//! sections 5.1 to 5.3): which browser the next session will use, whether the user's own browser
//! is attachable and, when it is not, why, the inspect page that switches the consent on, and
//! whether the clean browser is installed.
//!
//! The report is built from files only: `Local State`, `DevToolsActivePort`, `Last Version`, the
//! application's `Info.plist`. It never opens a socket, so running it can never make the browser
//! show its consent prompt. `--test-attach` is the one explicit way to find out for real: it
//! makes the same consented attach a session would, and the browser asks.

use crate::attach::{
    AttachOptions, AttachReason, LINUX_PROFILE_ROOTS, MACOS_PROFILE_ROOTS,
    check_root, read_profile_file,
};
use crate::choice::{UNATTENDED_NOTICE, attach_reason, fallback_notice};
use crate::policy::{BrowserSetting, MutationPolicy};
use serde_json::{Value, json};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

/// The first Chromium version with the consented remote-debugging attach (spec U18).
pub const MINIMUM_MAJOR_VERSION: u32 = 144;
const MAX_VERSION_FILE_BYTES: u64 = 256;
const MAX_PLIST_BYTES: u64 = 1024 * 1024;
const UNATTENDED_REASON: &str = "unattended run";
const USAGE: &str = "usage: ragon browser status [--json] [--test-attach]\nShows browser availability, attachability and installation guidance for this machine.";

/// The operating system the report is for. Chosen by the caller so both can be tested anywhere.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Os {
    Linux,
    Macos,
}

impl Os {
    /// The system this binary runs on.
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else {
            Self::Linux
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::Macos => "macos",
        }
    }
}

/// The runnable install command (if any) and the human-readable guidance.
pub(crate) fn clean_browser_guidance(os: Os, node: bool) -> (Option<&'static str>, &'static str) {
    match (os, node) {
        (Os::Macos, _) => (
            None,
            "install a supported Chromium-family browser such as Google Chrome in `/Applications`, then rerun `ragon browser status`",
        ),
        (Os::Linux, true) => (
            Some("ragon-admin browser install"),
            "run `ragon-admin browser install`",
        ),
        (Os::Linux, false) => (
            None,
            "install Chromium or another Chromium-family browser with the system's package manager",
        ),
    }
}

/// What the browser family needs to be told apart on disk.
struct Family {
    /// The name `attach.rs` uses.
    name: &'static str,
    /// `<scheme>://inspect/#remote-debugging`.
    scheme: &'static str,
    /// Executables below the filesystem root on Linux.
    linux_executables: &'static [&'static str],
    /// The bundle in `/Applications` on macOS.
    mac_app: &'static str,
    /// A snap or flatpak browser: its profile lives inside its confinement, so a session that
    /// finds its endpoint closed uses the clean browser with the reason "confined browser".
    confined: bool,
}

const FAMILIES: &[Family] = &[
    Family {
        name: "Google Chrome",
        scheme: "chrome",
        linux_executables: &[
            "usr/bin/google-chrome",
            "usr/bin/google-chrome-stable",
            "opt/google/chrome/chrome",
        ],
        mac_app: "Google Chrome.app",
        confined: false,
    },
    Family {
        name: "Brave",
        scheme: "brave",
        linux_executables: &["usr/bin/brave-browser", "opt/brave.com/brave/brave"],
        mac_app: "Brave Browser.app",
        confined: false,
    },
    Family {
        name: "Chromium",
        scheme: "chrome",
        linux_executables: &["usr/bin/chromium", "usr/bin/chromium-browser"],
        mac_app: "Chromium.app",
        confined: false,
    },
    Family {
        name: "Microsoft Edge",
        scheme: "edge",
        linux_executables: &[
            "usr/bin/microsoft-edge",
            "usr/bin/microsoft-edge-stable",
            "opt/microsoft/msedge/msedge",
        ],
        mac_app: "Microsoft Edge.app",
        confined: false,
    },
    Family {
        name: "Vivaldi",
        scheme: "vivaldi",
        linux_executables: &["usr/bin/vivaldi", "usr/bin/vivaldi-stable", "opt/vivaldi/vivaldi"],
        mac_app: "Vivaldi.app",
        confined: false,
    },
    Family {
        name: "Chromium (snap)",
        scheme: "chrome",
        linux_executables: &["snap/bin/chromium"],
        mac_app: "",
        confined: true,
    },
    Family {
        name: "Google Chrome (flatpak)",
        scheme: "chrome",
        linux_executables: &["var/lib/flatpak/exports/bin/com.google.Chrome"],
        mac_app: "",
        confined: true,
    },
    Family {
        name: "Chromium (flatpak)",
        scheme: "chrome",
        linux_executables: &["var/lib/flatpak/exports/bin/org.chromium.Chromium"],
        mac_app: "",
        confined: true,
    },
];

/// Browsers that are not Chromium-based and so cannot be attached to (the line of §5.1), below
/// the home directory on Linux and in `/Applications` on macOS.
const OTHER_BROWSERS_LINUX: &[&str] = &[".mozilla", "snap/firefox", ".var/app/org.mozilla.firefox"];
const OTHER_BROWSERS_MACOS: &[&str] = &["Firefox.app", "Safari.app", "Zen.app", "Orion.app"];

/// What the live session looks like, gathered once so the report itself is a pure function.
#[derive(Clone, Debug)]
pub struct Inputs {
    pub os: Os,
    /// The user's home directory.
    pub home: PathBuf,
    /// `/` on a real machine; the root of a fixture in tests.
    pub system_root: PathBuf,
    /// `/Applications`, `~/Applications` on macOS.
    pub application_dirs: Vec<PathBuf>,
    /// `browser` in the user's `policy.toml`.
    pub user_setting: BrowserSetting,
    /// `browser` in the managed copy.
    pub managed_setting: BrowserSetting,
    /// `/airgapped on` (read through the fail-closed reader).
    pub airgapped: bool,
    /// Whether the clean browser can run without a network then (`features.browser_airgap_layers`).
    pub contains_when_airgapped: bool,
    /// That switch is set to something that is no boolean, so it counts as off.
    pub airgap_layers_damaged: bool,
    /// The runner marked this run unattended (`unattended.rs`): the clean browser, whatever else
    /// is true, a turn channel or a terminal included.
    pub unattended: bool,
    /// `~/.config/dreamference/node-id` exists.
    pub node: bool,
    /// A display (Linux) or a login not over SSH (macOS).
    pub screen: bool,
    /// Where the clean browser's executable is, when there is one.
    pub clean_executable: Option<PathBuf>,
    /// Why a launch of the clean browser is refused, its folder being open to other accounts for one.
    pub clean_refused: Option<String>,
    /// The result of `--test-attach`, when it was asked for.
    pub attach_test: Option<Result<AttachProbe, String>>,
}

/// The matched profile family and the product reported by its live endpoint.
#[derive(Clone, Debug)]
pub struct AttachProbe {
    pub browser: String,
    pub product: String,
}

/// One browser found on this machine.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BrowserReport {
    pub name: String,
    pub inspect_page: String,
    pub profile: String,
    pub version: Option<String>,
    pub running: bool,
    pub confined: bool,
    pub attachable: bool,
    /// The §5.1 reason, when it is not attachable.
    pub reason: Option<String>,
}

/// Which browser the next session gets.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Selection {
    /// `own` (the user's browser), `clean`, or `none` while the air gap is on.
    pub kind: &'static str,
    /// The user's browser chosen, when `kind` is `own`.
    pub browser: Option<String>,
    /// Why the clean browser or none, when it was not asked for or was forced.
    pub reason: Option<String>,
    /// The one line the session shows when it falls back, when it does.
    pub notice: Option<String>,
}

/// The whole report.
#[derive(Clone, Debug)]
pub struct Report {
    pub os: Os,
    pub mode: &'static str,
    pub setting: BrowserSetting,
    pub managed_override: bool,
    pub airgapped: bool,
    pub airgap_layers_damaged: bool,
    pub browsers: Vec<BrowserReport>,
    pub selection: Selection,
    /// The page that switches the consent on, for the browser found.
    pub inspect_page: Option<String>,
    pub clean_executable: Option<PathBuf>,
    /// Why a launch of the clean browser is refused, its folder being open to other accounts for one.
    pub clean_refused: Option<String>,
    pub attach_test: Option<Result<AttachProbe, String>>,
}

fn family(name: &str) -> Option<&'static Family> {
    FAMILIES.iter().find(|family| family.name == name)
}

/// The inspect page that carries the consent switch, for `scheme`.
pub fn inspect_page(scheme: &str) -> String {
    format!("{scheme}://inspect/#remote-debugging")
}

/// The leading number of a version such as `146.0.7680.80`.
pub fn major_version(version: &str) -> Option<u32> {
    version.trim().split('.').next()?.parse().ok()
}

fn clean_version(raw: &str) -> Option<String> {
    let version = raw.trim();
    let valid = !version.is_empty()
        && version.len() < 64
        && version.split('.').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
    valid.then(|| version.to_owned())
}

/// `CFBundleShortVersionString` of an XML `Info.plist`; a binary one gives `None`.
pub fn plist_version(text: &str) -> Option<String> {
    let after = text.split("<key>CFBundleShortVersionString</key>").nth(1)?;
    let value = after.split("<string>").nth(1)?.split("</string>").next()?;
    clean_version(value)
}

fn mac_app_version(directories: &[PathBuf], app: &str) -> Option<String> {
    for directory in directories {
        let plist = directory.join(app).join("Contents/Info.plist");
        let Ok(meta) = std::fs::metadata(&plist) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_PLIST_BYTES {
            continue;
        }
        if let Some(version) = std::fs::read_to_string(&plist)
            .ok()
            .and_then(|text| plist_version(&text))
        {
            return Some(version);
        }
    }
    None
}

fn mac_app_installed(directories: &[PathBuf], app: &str) -> bool {
    !app.is_empty() && directories.iter().any(|directory| directory.join(app).is_dir())
}

fn linux_installed(root: &Path, family: &Family) -> bool {
    family
        .linux_executables
        .iter()
        .any(|relative| root.join(relative).exists())
}

fn tilde(home: &Path, path: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

fn probe(inputs: &Inputs, name: &str, relative: &str) -> Option<BrowserReport> {
    let family = family(name)?;
    let root = inputs.home.join(relative);
    let installed = match inputs.os {
        Os::Linux => linux_installed(&inputs.system_root, family),
        Os::Macos => mac_app_installed(&inputs.application_dirs, family.mac_app),
    };
    let check = check_root(&root);
    let profile_exists = !matches!(check, Err(AttachReason::NoProfile));
    if !installed && !profile_exists {
        return None;
    }
    let last_version = || {
        read_profile_file(&root, "Last Version", MAX_VERSION_FILE_BYTES)
            .ok()
            .flatten()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|text| clean_version(&text))
    };
    let version = match inputs.os {
        Os::Macos => mac_app_version(&inputs.application_dirs, family.mac_app).or_else(last_version),
        Os::Linux => last_version(),
    };
    let running = matches!(&check, Ok(_));
    let too_old = version
        .as_deref()
        .and_then(major_version)
        .is_some_and(|major| major < MINIMUM_MAJOR_VERSION);
    let (attachable, reason) = if too_old {
        (false, Some("version too old".to_owned()))
    } else {
        // A snap or flatpak browser is judged by its files like any other, because a session tries
        // it like any other; only connecting tells whether its confinement lets Ragon in.
        match &check {
            Ok(_) | Err(AttachReason::NotRunning) => (true, None),
            // Installed but never run: no profile yet, so the consent cannot be on.
            Err(AttachReason::NoProfile | AttachReason::NotEnabled) => {
                (false, Some("consent switch off".to_owned()))
            }
            Err(AttachReason::Unsafe(_)) => {
                (false, Some("the browser's profile is not trusted".to_owned()))
            }
            Err(AttachReason::LocalStateUnreadable) => {
                (false, Some("the browser's settings cannot be read".to_owned()))
            }
            Err(AttachReason::BadEndpoint(_)) => {
                (false, Some("the browser's endpoint file is invalid".to_owned()))
            }
        }
    };
    Some(BrowserReport {
        name: name.to_owned(),
        inspect_page: inspect_page(family.scheme),
        profile: tilde(&inputs.home, &root),
        version,
        running,
        confined: family.confined,
        attachable,
        reason,
    })
}

fn has_non_chromium_browser(inputs: &Inputs) -> bool {
    match inputs.os {
        Os::Linux => OTHER_BROWSERS_LINUX
            .iter()
            .any(|relative| inputs.home.join(relative).exists()),
        Os::Macos => OTHER_BROWSERS_MACOS
            .iter()
            .any(|app| mac_app_installed(&inputs.application_dirs, app)),
    }
}

fn clean_selection(reason: &str, announce: bool) -> Selection {
    Selection {
        kind: "clean",
        browser: None,
        reason: Some(reason.to_owned()),
        notice: announce.then(|| fallback_notice(reason)),
    }
}

/// Builds the report. Pure: everything it needs is in `inputs` or on the files below them.
pub fn build(inputs: &Inputs) -> Report {
    let roots = match inputs.os {
        Os::Linux => LINUX_PROFILE_ROOTS,
        Os::Macos => MACOS_PROFILE_ROOTS,
    };
    let browsers: Vec<BrowserReport> = roots
        .iter()
        .filter_map(|(name, relative)| probe(inputs, name, relative))
        .collect();
    let mode = if inputs.node {
        "node"
    } else {
        "client"
    };
    let setting = if inputs.user_setting == BrowserSetting::Clean
        || inputs.managed_setting == BrowserSetting::Clean
    {
        BrowserSetting::Clean
    } else {
        BrowserSetting::User
    };
    let managed_override =
        inputs.managed_setting == BrowserSetting::Clean && inputs.user_setting != BrowserSetting::Clean;

    // The browser a session would attach to: one that is running first (as `attach` does), else
    // the first one that only needs starting.
    let attachable = |running: bool| {
        browsers
            .iter()
            .find(|browser| browser.attachable && browser.running == running)
    };
    let usable = attachable(true).or_else(|| attachable(false));
    // The browser the person most likely means: the first found, to name its inspect page.
    let attached = inputs.attach_test.as_ref().and_then(|result| result.as_ref().ok());
    let hint = attached
        .and_then(|probe| browsers.iter().find(|browser| browser.name == probe.browser))
        .or(usable)
        .or_else(|| browsers.first());

    let selection = if inputs.airgapped && inputs.contains_when_airgapped && !inputs.unattended {
        clean_selection(crate::choice::AIRGAPPED_REASON, setting != BrowserSetting::Clean)
    } else if inputs.airgapped && !inputs.contains_when_airgapped {
        // `choose_runtime` starts no browser at all then, the clean one included.
        off_selection()
    } else if inputs.unattended {
        Selection {
            notice: Some(UNATTENDED_NOTICE.to_owned()),
            ..clean_selection(UNATTENDED_REASON, false)
        }
    } else if setting == BrowserSetting::Clean {
        clean_selection("browser = \"clean\" in policy.toml", false)
    } else if inputs.node {
        clean_selection("session on a node", true)
    } else if !inputs.screen {
        clean_selection("no screen in this session", true)
    } else if let Some(probe) = attached {
        own_selection(&probe.browser)
    } else if let Some(browser) = usable {
        match &inputs.attach_test {
            Some(Err(reason)) => clean_selection(reason, true),
            _ => own_selection(&browser.name),
        }
    } else {
        clean_selection(&no_browser_reason(inputs, &browsers), true)
    };
    Report {
        os: inputs.os,
        mode,
        setting,
        managed_override,
        airgapped: inputs.airgapped,
        airgap_layers_damaged: inputs.airgap_layers_damaged,
        browsers: browsers.clone(),
        selection,
        inspect_page: hint.map(|browser| browser.inspect_page.clone()),
        clean_executable: inputs.clean_executable.clone(),
        clean_refused: inputs.clean_refused.clone(),
        attach_test: inputs.attach_test.clone(),
    }
}

fn off_selection() -> Selection {
    Selection {
        kind: "none",
        browser: None,
        reason: Some("airgapped".to_owned()),
        notice: Some("no browser: it is off while airgapped mode is on".to_owned()),
    }
}

fn own_selection(browser: &str) -> Selection {
    Selection {
        kind: "own",
        browser: Some(browser.to_owned()),
        reason: None,
        notice: None,
    }
}

fn no_browser_reason(inputs: &Inputs, browsers: &[BrowserReport]) -> String {
    let reasons: Vec<&str> = browsers
        .iter()
        .filter_map(|browser| browser.reason.as_deref())
        .collect();
    // The most useful reason first: a browser the person can fix with one switch.
    for wanted in ["consent switch off", "version too old"] {
        if reasons.contains(&wanted) {
            return wanted.to_owned();
        }
    }
    if let Some(reason) = reasons.first() {
        return (*reason).to_owned();
    }
    if has_non_chromium_browser(inputs) {
        "not Chromium-based".to_owned()
    } else {
        "no Chromium-based browser found".to_owned()
    }
}

impl Report {
    /// The stable machine-readable form (`schema` 1).
    pub fn to_json(&self) -> Value {
        let browsers: Vec<Value> = self
            .browsers
            .iter()
            .map(|browser| {
                json!({
                    "name": browser.name,
                    "inspect_page": browser.inspect_page,
                    "profile": browser.profile,
                    "version": browser.version,
                    "running": browser.running,
                    "confined": browser.confined,
                    "attachable": browser.attachable,
                    "reason": browser.reason,
                })
            })
            .collect();
        let attach_test = match &self.attach_test {
            None => Value::Null,
            Some(Ok(probe)) => json!({ "attached": true, "product": probe.product }),
            Some(Err(reason)) => json!({ "attached": false, "reason": reason }),
        };
        let (install, hint) = clean_browser_guidance(self.os, self.mode == "node");
        json!({
            "schema": 1,
            "os": self.os.name(),
            "mode": self.mode,
            "airgapped": self.airgapped,
            "airgap_layers_setting_valid": !self.airgap_layers_damaged,
            "policy": {
                "browser": match self.setting {
                    BrowserSetting::User => "own",
                    BrowserSetting::Clean => "clean",
                },
                "managed_override": self.managed_override,
            },
            "minimum_major_version": MINIMUM_MAJOR_VERSION,
            "browsers": browsers,
            "attachable": self.browsers.iter().any(|browser| browser.attachable),
            "next_session": {
                "browser": self.selection.kind,
                "name": self.selection.browser,
                "reason": self.selection.reason,
                "notice": self.selection.notice,
            },
            "inspect_page": self.inspect_page,
            "clean_browser": {
                "available": self.clean_executable.is_some() && self.clean_refused.is_none(),
                "path": self.clean_executable.as_ref().map(|path| path.display().to_string()),
                "refused": self.clean_refused,
                "install": install,
                "hint": self.clean_executable.is_none().then_some(hint),
            },
            "attach_test": attach_test,
        })
    }

    /// The text for a terminal.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        let setting = match self.setting {
            BrowserSetting::User => "own",
            BrowserSetting::Clean => "clean",
        };
        out.push_str(&format!(
            "mode: {} ({})\n",
            self.mode,
            if self.mode == "node" {
                "no user browser here; the clean browser is used"
            } else {
                "your own browser can be used"
            }
        ));
        out.push_str(&format!(
            "/airgapped: {}\n",
            if self.airgapped { "on" } else { "off" }
        ));
        if self.airgap_layers_damaged {
            out.push_str(
                "config.toml: browser_airgap_layers under [features] must be true or false, without quotes; it is neither, so the layers are off\n",
            );
        }
        out.push_str(&format!(
            "policy.toml: browser = \"{setting}\"{}\n",
            if self.managed_override {
                " (set by the managed copy)"
            } else {
                ""
            }
        ));
        if self.browsers.is_empty() {
            out.push_str("your browser: no Chromium-based browser found\n");
        } else {
            out.push_str("your browser:\n");
        }
        for browser in &self.browsers {
            let version = browser.version.as_deref().unwrap_or("version unknown");
            let state = match &browser.reason {
                None if browser.running => "attachable (running)".to_owned(),
                None => "attachable (not running; it is started the normal way)".to_owned(),
                Some(reason) => format!("not attachable: {reason}"),
            };
            out.push_str(&format!(
                "  {} {version}: {state} [{}]\n",
                browser.name, browser.profile
            ));
            if browser.confined && browser.attachable {
                out.push_str(
                    "    a snap or flatpak browser: if its confinement keeps the connection closed, the session uses the clean browser\n",
                );
            }
            if browser.reason.as_deref() == Some("consent switch off") {
                out.push_str(&format!(
                    "    to switch it on, open {} in {} and turn on \"Allow remote debugging for this browser instance\"\n",
                    browser.inspect_page, browser.name
                ));
            }
            if browser.reason.as_deref() == Some("version too old") {
                out.push_str(&format!(
                    "    the consented attach needs version {MINIMUM_MAJOR_VERSION} or newer\n"
                ));
            }
        }
        match (&self.selection.browser, &self.selection.notice, &self.selection.reason) {
            (Some(name), _, _) => {
                out.push_str(&format!("next session: your own browser ({name}); the browser asks you to allow the connection\n"));
            }
            (None, Some(notice), _) => {
                out.push_str(&format!("next session: {notice}\n"));
            }
            (None, None, Some(reason)) => {
                out.push_str(&format!("next session: the clean browser ({reason})\n"));
            }
            _ => out.push_str("next session: the clean browser\n"),
        }
        match &self.clean_executable {
            Some(_) if let Some(reason) = &self.clean_refused => {
                out.push_str(&format!("clean browser: cannot start: {reason}\n"));
            }
            Some(path) => out.push_str(&format!("clean browser: available ({})\n", path.display())),
            None => {
                let (_, hint) = clean_browser_guidance(self.os, self.mode == "node");
                out.push_str(&format!("clean browser: not installed; {hint}\n"));
            }
        }
        match &self.attach_test {
            None => {}
            Some(Ok(probe)) => out.push_str(&format!("attach test: attached to {}\n", probe.product)),
            Some(Err(reason)) => out.push_str(&format!("attach test: not attached ({reason})\n")),
        }
        out
    }
}

/// The live machine, as `Inputs`.
pub fn live_inputs(test_attach: bool) -> std::io::Result<Inputs> {
    let codex_home = ragon_airgapped::codex_home()
        .ok_or_else(|| std::io::Error::other("could not resolve CODEX_HOME"))?;
    let home = ragon_airgapped::home_dir().unwrap_or_else(|| codex_home.clone());
    let requirements = crate::config::system_requirements_file();
    let (user_setting, managed_setting) = MutationPolicy::browser_settings(&codex_home, &requirements);
    let airgapped = crate::origins::resolve_airgap_level(None) == ragon_airgapped::Level::On;
    let var = |name: &str| std::env::var_os(name);
    let screen = crate::attach::session_has_screen(&var);
    let node = is_node(&home);
    let mut application_dirs = vec![PathBuf::from("/Applications")];
    application_dirs.push(home.join("Applications"));
    let mut inputs = Inputs {
        os: Os::current(),
        home,
        system_root: PathBuf::from("/"),
        application_dirs,
        user_setting,
        managed_setting,
        airgapped,
        contains_when_airgapped: crate::clean::can_contain(&codex_home),
        airgap_layers_damaged: crate::config::browser_airgap_layers_damaged(&codex_home),
        unattended: crate::unattended::is_on(var),
        node,
        screen,
        clean_executable: crate::read_tools::resolve_clean_browser_executable(&codex_home).ok(),
        clean_refused: crate::clean::folder_refusal(&codex_home),
        attach_test: None,
    };
    if test_attach {
        let mut options = AttachOptions::for_home(&inputs.home);
        options.interactive |= std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
        inputs.attach_test = Some(probe_attach(&inputs, &options, |options| {
            crate::attach::attach(options)
                .map(|attached| AttachProbe { browser: attached.browser, product: attached.product })
                .map_err(|error| attach_reason(&error))
        }));
    }
    Ok(inputs)
}

fn probe_attach(
    inputs: &Inputs,
    options: &AttachOptions,
    attach: impl FnOnce(&AttachOptions) -> Result<AttachProbe, String>,
) -> Result<AttachProbe, String> {
    if inputs.airgapped {
        return Err("airgapped".to_owned());
    }
    if inputs.unattended {
        return Err(UNATTENDED_REASON.to_owned());
    }
    if inputs.user_setting == BrowserSetting::Clean || inputs.managed_setting == BrowserSetting::Clean {
        return Err("browser = \"clean\" in policy.toml".to_owned());
    }
    if inputs.node {
        return Err("session on a node".to_owned());
    }
    if !inputs.screen {
        return Err("no screen in this session".to_owned());
    }
    if !options.interactive {
        return Err("the invocation is unattended".to_owned());
    }
    attach(options)
}

/// A machine with `~/.config/dreamference/node-id` is a node: it has no user browser (D3).
pub fn is_node(home: &Path) -> bool {
    std::fs::read_to_string(home.join(".config/dreamference/node-id"))
        .is_ok_and(|id| !id.trim().is_empty())
}

/// `ragon browser status …`: returns the exit code.
pub fn run(args: &[String]) -> i32 {
    let mut json_output = false;
    let mut test_attach = false;
    for argument in args {
        match argument.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return 0;
            }
            "--json" => json_output = true,
            "--test-attach" => test_attach = true,
            _ => {
                eprintln!("{USAGE}");
                return 2;
            }
        }
    }
    let inputs = match live_inputs(test_attach) {
        Ok(inputs) => inputs,
        Err(error) => {
            eprintln!("ragon browser status: {error}");
            return 1;
        }
    };
    let report = build(&inputs);
    if json_output {
        println!("{}", report.to_json());
    } else {
        print!("{}", report.to_text());
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const PORT_FILE: &str = "9222\n/devtools/browser/abc-123\n";

    struct Fixture {
        dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            for sub in ["home", "root", "apps"] {
                fs::create_dir_all(dir.path().join(sub)).unwrap();
            }
            Self { dir }
        }

        fn home(&self) -> PathBuf {
            self.dir.path().join("home")
        }

        /// A user-data directory below the home.
        fn profile(&self, relative: &str, enabled: Option<bool>, port: Option<&str>, version: Option<&str>) {
            let root = self.home().join(relative);
            fs::create_dir_all(&root).unwrap();
            let state = match enabled {
                Some(on) => json!({"devtools": {"remote_debugging": {"user-enabled": on}}}),
                None => json!({}),
            };
            fs::write(root.join("Local State"), state.to_string()).unwrap();
            if let Some(port) = port {
                fs::write(root.join("DevToolsActivePort"), port).unwrap();
            }
            if let Some(version) = version {
                fs::write(root.join("Last Version"), version).unwrap();
            }
        }

        fn executable(&self, relative: &str) {
            let path = self.dir.path().join("root").join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }

        fn app(&self, name: &str, version: &str) {
            let contents = self.dir.path().join("apps").join(name).join("Contents");
            fs::create_dir_all(&contents).unwrap();
            fs::write(
                contents.join("Info.plist"),
                format!(
                    "<?xml version=\"1.0\"?><plist><dict>\n<key>CFBundleName</key>\n<string>x</string>\n<key>CFBundleShortVersionString</key>\n<string>{version}</string>\n</dict></plist>"
                ),
            )
            .unwrap();
        }

        fn inputs(&self, os: Os) -> Inputs {
            Inputs {
                os,
                home: self.home(),
                system_root: self.dir.path().join("root"),
                application_dirs: vec![self.dir.path().join("apps")],
                user_setting: BrowserSetting::User,
                managed_setting: BrowserSetting::User,
                airgapped: false,
                contains_when_airgapped: false,
                airgap_layers_damaged: false,
                unattended: false,
                node: false,
                screen: true,
                clean_executable: Some(PathBuf::from("/usr/bin/chromium")),
                clean_refused: None,
                attach_test: None,
            }
        }
    }

    fn only(report: &Report) -> &BrowserReport {
        assert_eq!(report.browsers.len(), 1, "{:?}", report.browsers);
        &report.browsers[0]
    }

    #[test]
    fn a_running_chrome_with_consent_is_attachable() {
        let fixture = Fixture::new();
        fixture.profile(".config/google-chrome", Some(true), Some(PORT_FILE), Some("146.0.7680.80\n"));
        let report = build(&fixture.inputs(Os::Linux));
        let chrome = only(&report);
        assert!(chrome.attachable && chrome.running);
        assert_eq!(chrome.version.as_deref(), Some("146.0.7680.80"));
        assert_eq!(chrome.profile, "~/.config/google-chrome");
        assert_eq!(report.selection.kind, "own");
        assert_eq!(report.selection.browser.as_deref(), Some("Google Chrome"));
        assert_eq!(report.selection.notice, None);
        assert_eq!(report.mode, "client");
        assert!(report.to_text().contains("next session: your own browser (Google Chrome)"));
    }

    #[test]
    fn consent_on_but_browser_not_running_is_still_attachable() {
        let fixture = Fixture::new();
        fixture.profile(".config/chromium", Some(true), None, Some("150.0.1.1"));
        let report = build(&fixture.inputs(Os::Linux));
        let chromium = only(&report);
        assert!(chromium.attachable && !chromium.running);
        assert_eq!(report.selection.kind, "own");
        assert!(report.to_text().contains("not running; it is started the normal way"));
    }

    #[test]
    fn a_running_browser_is_preferred_to_one_that_must_be_started() {
        let fixture = Fixture::new();
        fixture.profile(".config/google-chrome", Some(true), None, Some("146.0.1.1"));
        fixture.profile(".config/BraveSoftware/Brave-Browser", Some(true), Some(PORT_FILE), Some("146.0.1.1"));
        let report = build(&fixture.inputs(Os::Linux));
        assert_eq!(report.selection.browser.as_deref(), Some("Brave"));
    }

    #[test]
    fn consent_switch_off_names_the_inspect_page_and_the_exact_notice() {
        for (relative, name, page) in [
            (".config/google-chrome", "Google Chrome", "chrome://inspect/#remote-debugging"),
            (".config/chromium", "Chromium", "chrome://inspect/#remote-debugging"),
            (".config/BraveSoftware/Brave-Browser", "Brave", "brave://inspect/#remote-debugging"),
            (".config/microsoft-edge", "Microsoft Edge", "edge://inspect/#remote-debugging"),
            (".config/vivaldi", "Vivaldi", "vivaldi://inspect/#remote-debugging"),
        ] {
            let fixture = Fixture::new();
            fixture.profile(relative, Some(false), None, Some("146.0.1.1"));
            let report = build(&fixture.inputs(Os::Linux));
            let found = only(&report);
            assert_eq!(found.name, name);
            assert!(!found.attachable);
            assert_eq!(found.reason.as_deref(), Some("consent switch off"));
            assert_eq!(found.inspect_page, page);
            assert_eq!(report.inspect_page.as_deref(), Some(page));
            assert_eq!(report.selection.kind, "clean");
            assert_eq!(
                report.selection.notice.as_deref(),
                Some("the agent uses its own clean browser: consent switch off; you are not signed in there")
            );
            let text = report.to_text();
            assert!(text.contains(&format!("open {page} in {name}")), "{text}");
        }
    }

    #[test]
    fn a_missing_switch_key_is_off() {
        let fixture = Fixture::new();
        fixture.profile(".config/google-chrome", None, None, Some("146.0.1.1"));
        let report = build(&fixture.inputs(Os::Linux));
        assert_eq!(only(&report).reason.as_deref(), Some("consent switch off"));
    }

    #[test]
    fn an_old_version_cannot_be_attached() {
        let fixture = Fixture::new();
        fixture.profile(".config/google-chrome", Some(true), Some(PORT_FILE), Some("143.0.7000.1"));
        let report = build(&fixture.inputs(Os::Linux));
        assert_eq!(only(&report).reason.as_deref(), Some("version too old"));
        assert_eq!(report.selection.reason.as_deref(), Some("version too old"));
        assert!(report.to_text().contains("needs version 144 or newer"));
        let fixture = Fixture::new();
        fixture.profile(".config/google-chrome", Some(true), Some(PORT_FILE), Some("144.0.1.1"));
        assert!(only(&build(&fixture.inputs(Os::Linux))).attachable);
    }

    #[test]
    fn a_snap_or_flatpak_browser_is_judged_by_its_files_as_a_session_does() {
        for (relative, name) in [
            ("snap/chromium/common/chromium", "Chromium (snap)"),
            (".var/app/org.chromium.Chromium/config/chromium", "Chromium (flatpak)"),
            (".var/app/com.google.Chrome/config/google-chrome", "Google Chrome (flatpak)"),
        ] {
            for port in [Some(PORT_FILE), None] {
                let fixture = Fixture::new();
                fixture.profile(relative, Some(true), port, Some("150.0.1.1"));
                let report = build(&fixture.inputs(Os::Linux));
                let found = only(&report);
                assert_eq!(found.name, name);
                assert!(found.confined && found.attachable);
                assert_eq!(found.running, port.is_some());
                assert_eq!(found.reason, None);
                assert_eq!(report.selection.kind, "own");
                assert_eq!(report.selection.browser.as_deref(), Some(name));
                assert!(report.to_text().contains("if its confinement keeps the connection closed"));
            }
            let fixture = Fixture::new();
            fixture.profile(relative, Some(false), Some(PORT_FILE), Some("150.0.1.1"));
            let report = build(&fixture.inputs(Os::Linux));
            assert_eq!(only(&report).reason.as_deref(), Some("consent switch off"));
            assert_eq!(report.selection.reason.as_deref(), Some("consent switch off"));
            assert!(!report.to_text().contains("if its confinement"));
        }
    }

    #[test]
    fn a_confined_browser_does_not_hide_a_vendor_package_one() {
        let fixture = Fixture::new();
        fixture.profile("snap/chromium/common/chromium", Some(true), Some(PORT_FILE), Some("150.0.1.1"));
        fixture.profile(".config/google-chrome", Some(true), Some(PORT_FILE), Some("150.0.1.1"));
        let report = build(&fixture.inputs(Os::Linux));
        assert_eq!(report.selection.browser.as_deref(), Some("Google Chrome"));
    }

    #[test]
    fn an_installed_browser_that_never_ran_has_the_switch_off() {
        let fixture = Fixture::new();
        fixture.executable("usr/bin/vivaldi");
        let report = build(&fixture.inputs(Os::Linux));
        let found = only(&report);
        assert_eq!(found.name, "Vivaldi");
        assert_eq!(found.reason.as_deref(), Some("consent switch off"));
        assert_eq!(found.version, None);
        assert_eq!(report.inspect_page.as_deref(), Some("vivaldi://inspect/#remote-debugging"));
    }

    #[test]
    fn a_browser_with_a_dangling_endpoint_file_is_reported_not_trusted_or_invalid() {
        let fixture = Fixture::new();
        fixture.profile(".config/google-chrome", Some(true), Some("nonsense"), Some("146.0.1.1"));
        let report = build(&fixture.inputs(Os::Linux));
        assert!(!only(&report).attachable);
        assert_eq!(report.selection.kind, "clean");
    }

    #[test]
    fn a_node_uses_the_clean_browser_even_with_a_browser_installed() {
        let fixture = Fixture::new();
        fixture.profile(".config/google-chrome", Some(true), Some(PORT_FILE), Some("146.0.1.1"));
        let mut inputs = fixture.inputs(Os::Linux);
        inputs.node = true;
        let report = build(&inputs);
        assert_eq!(report.mode, "node");
        assert_eq!(report.selection.kind, "clean");
        assert_eq!(report.selection.reason.as_deref(), Some("session on a node"));
        assert_eq!(
            report.selection.notice.as_deref(),
            Some("the agent uses its own clean browser: session on a node; you are not signed in there")
        );
        let mut headless = fixture.inputs(Os::Linux);
        headless.screen = false;
        assert_eq!(build(&headless).selection.reason.as_deref(), Some("no screen in this session"));
    }

    #[test]
    fn an_unattended_run_gets_the_clean_browser_as_the_chooser_gives_it() {
        let fixture = Fixture::new();
        fixture.profile(".config/google-chrome", Some(true), Some(PORT_FILE), Some("146.0.1.1"));
        let mut inputs = fixture.inputs(Os::Linux);
        assert_eq!(build(&inputs).selection.kind, "own");
        inputs.unattended = true;
        // Not even a successful attach test makes it the user's browser.
        inputs.attach_test = Some(Ok(AttachProbe {
            browser: "Google Chrome".to_owned(),
            product: "Chrome/146.0.1.1".to_owned(),
        }));
        let report = build(&inputs);
        assert_eq!(report.selection.kind, "clean");
        assert_eq!(report.selection.reason.as_deref(), Some("unattended run"));
        assert_eq!(report.selection.notice.as_deref(), Some(UNATTENDED_NOTICE));
        inputs.airgapped = true;
        assert_eq!(build(&inputs).selection.kind, "none");
    }

    #[test]
    fn airgapped_means_no_browser_and_wins_over_the_other_reasons() {
        let fixture = Fixture::new();
        fixture.profile(".config/google-chrome", Some(true), Some(PORT_FILE), Some("146.0.1.1"));
        let mut inputs = fixture.inputs(Os::Linux);
        inputs.airgapped = true;
        inputs.user_setting = BrowserSetting::Clean;
        let report = build(&inputs);
        assert_eq!(report.selection.kind, "none");
        assert_eq!(report.selection.reason.as_deref(), Some("airgapped"));
        let text = report.to_text();
        assert!(text.contains("/airgapped: on"));
        assert!(text.contains("next session: no browser: it is off while airgapped mode is on"));
        assert!(!text.contains("its own clean browser"));
    }

    #[test]
    fn airgapped_with_containment_means_the_clean_browser_with_its_reason() {
        let fixture = Fixture::new();
        fixture.profile(".config/google-chrome", Some(true), Some(PORT_FILE), Some("146.0.1.1"));
        let mut inputs = fixture.inputs(Os::Linux);
        inputs.contains_when_airgapped = true;
        assert_eq!(build(&inputs).selection.kind, "own", "the air gap is off");
        inputs.airgapped = true;
        let selection = build(&inputs).selection;
        assert_eq!(selection.kind, "clean");
        assert_eq!(selection.reason.as_deref(), Some("airgapped"));
        assert!(selection.notice.unwrap().contains("its own clean browser: airgapped"));
        inputs.unattended = true;
        assert_eq!(build(&inputs).selection.notice.as_deref(), Some(UNATTENDED_NOTICE));
    }

    #[test]
    fn the_clean_setting_has_no_notice_and_a_managed_copy_overrides_the_user() {
        let fixture = Fixture::new();
        fixture.profile(".config/google-chrome", Some(true), Some(PORT_FILE), Some("146.0.1.1"));
        let mut inputs = fixture.inputs(Os::Linux);
        inputs.user_setting = BrowserSetting::Clean;
        let report = build(&inputs);
        assert_eq!(report.selection.kind, "clean");
        assert_eq!(report.selection.notice, None);
        assert_eq!(
            report.selection.reason.as_deref(),
            Some("browser = \"clean\" in policy.toml")
        );
        assert!(!report.managed_override);
        let mut managed = fixture.inputs(Os::Linux);
        managed.managed_setting = BrowserSetting::Clean;
        let report = build(&managed);
        assert!(report.managed_override);
        assert_eq!(report.selection.kind, "clean");
        assert!(report.to_text().contains("set by the managed copy"));
        assert_eq!(report.to_json()["policy"]["managed_override"], true);
    }

    #[test]
    fn firefox_only_is_not_chromium_based_and_nothing_at_all_says_so() {
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.home().join(".mozilla")).unwrap();
        let report = build(&fixture.inputs(Os::Linux));
        assert!(report.browsers.is_empty());
        assert_eq!(report.selection.reason.as_deref(), Some("not Chromium-based"));
        assert_eq!(report.inspect_page, None);
        let fixture = Fixture::new();
        let report = build(&fixture.inputs(Os::Linux));
        assert_eq!(report.selection.reason.as_deref(), Some("no Chromium-based browser found"));
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.dir.path().join("apps/Safari.app")).unwrap();
        let report = build(&fixture.inputs(Os::Macos));
        assert_eq!(report.selection.reason.as_deref(), Some("not Chromium-based"));
    }

    #[test]
    fn macos_reads_the_profile_and_the_application_version() {
        let fixture = Fixture::new();
        fixture.app("Google Chrome.app", "146.0.7680.80");
        fixture.profile(
            "Library/Application Support/Google/Chrome",
            Some(true),
            Some(PORT_FILE),
            None,
        );
        let report = build(&fixture.inputs(Os::Macos));
        let chrome = only(&report);
        assert!(chrome.attachable && chrome.running);
        assert_eq!(chrome.version.as_deref(), Some("146.0.7680.80"));
        assert_eq!(chrome.profile, "~/Library/Application Support/Google/Chrome");
        assert_eq!(report.selection.browser.as_deref(), Some("Google Chrome"));
        assert_eq!(report.to_json()["os"], "macos");
    }

    #[test]
    fn macos_old_app_version_and_switch_off_and_every_family() {
        let fixture = Fixture::new();
        fixture.app("Brave Browser.app", "143.1.2.3");
        fixture.profile(
            "Library/Application Support/BraveSoftware/Brave-Browser",
            Some(true),
            Some(PORT_FILE),
            Some("150.0.0.1"),
        );
        let report = build(&fixture.inputs(Os::Macos));
        assert_eq!(only(&report).reason.as_deref(), Some("version too old"));

        let fixture = Fixture::new();
        for app in ["Microsoft Edge.app", "Vivaldi.app", "Chromium.app"] {
            fixture.app(app, "150.0.1.1");
        }
        fixture.profile("Library/Application Support/Microsoft Edge", Some(false), None, None);
        let report = build(&fixture.inputs(Os::Macos));
        let names: Vec<&str> = report.browsers.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["Chromium", "Microsoft Edge", "Vivaldi"]);
        let edge = report.browsers.iter().find(|b| b.name == "Microsoft Edge").unwrap();
        assert_eq!(edge.reason.as_deref(), Some("consent switch off"));
        assert_eq!(edge.inspect_page, "edge://inspect/#remote-debugging");
        // An app that was never started: no profile, so the switch cannot be on.
        let vivaldi = report.browsers.iter().find(|b| b.name == "Vivaldi").unwrap();
        assert_eq!(vivaldi.reason.as_deref(), Some("consent switch off"));
        // A Chromium that never ran still has nothing attachable.
        assert_eq!(report.selection.kind, "clean");
    }

    #[test]
    fn plist_versions_parse_and_garbage_does_not() {
        let plist = "<key>CFBundleShortVersionString</key>\n\t<string>146.0.7680.80</string>";
        assert_eq!(plist_version(plist).as_deref(), Some("146.0.7680.80"));
        assert_eq!(plist_version("bplist00\u{1}\u{2}"), None);
        assert_eq!(plist_version("<key>CFBundleShortVersionString</key><string>../x</string>"), None);
        assert_eq!(major_version("146.0.1"), Some(146));
        assert_eq!(major_version("x"), None);
    }

    #[test]
    fn status_never_connects_to_the_browser() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let fixture = Fixture::new();
        fixture.profile(
            ".config/google-chrome",
            Some(true),
            Some(&format!("{port}\n/devtools/browser/abc-123\n")),
            Some("146.0.1.1"),
        );
        let report = build(&fixture.inputs(Os::Linux));
        let _ = report.to_json();
        let _ = report.to_text();
        assert!(only(&report).attachable);
        let error = listener.accept().unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
    }

    #[test]
    fn an_explicit_attach_test_can_overrule_the_file_guess() {
        let fixture = Fixture::new();
        fixture.profile(".config/google-chrome", Some(true), Some(PORT_FILE), Some("146.0.1.1"));
        let mut inputs = fixture.inputs(Os::Linux);
        inputs.attach_test = Some(Err("the browser's prompt was declined".to_owned()));
        let report = build(&inputs);
        assert_eq!(report.selection.kind, "clean");
        assert!(report.selection.notice.as_deref().unwrap().contains("prompt was declined"));
        assert_eq!(report.to_json()["attach_test"]["attached"], false);
        inputs.attach_test = Some(Ok(AttachProbe {
            browser: "Google Chrome".to_owned(),
            product: "Chrome/146.0.1.1".to_owned(),
        }));
        let report = build(&inputs);
        assert_eq!(report.selection.kind, "own");
        assert_eq!(report.to_json()["attach_test"]["product"], "Chrome/146.0.1.1");
        assert!(report.to_text().contains("attach test: attached to Chrome/146.0.1.1"));
    }

    #[test]
    fn live_attach_checks_isolation_policy_and_attendance_before_connecting() {
        let fixture = Fixture::new();
        let inputs = fixture.inputs(Os::Linux);
        let clean = BrowserSetting::Clean;
        let cases = [
            (Inputs { airgapped: true, ..inputs.clone() }, true, false),
            (Inputs { user_setting: clean, ..inputs.clone() }, true, false),
            (Inputs { managed_setting: clean, ..inputs.clone() }, true, false),
            // The marker wins over a turn channel or a terminal, which both make it interactive.
            (Inputs { unattended: true, ..inputs.clone() }, true, false),
            (inputs.clone(), false, false),
            (inputs, true, true),
        ];
        for (inputs, interactive, allowed) in cases {
            let options = AttachOptions {
                interactive,
                ..AttachOptions::for_home(&inputs.home)
            };
            let mut calls = 0;
            let result = probe_attach(&inputs, &options, |_| {
                calls += 1;
                Ok(AttachProbe {
                    browser: "Google Chrome".to_owned(),
                    product: "Chrome/146.0.1.1".to_owned(),
                })
            });
            assert_eq!(calls, usize::from(allowed));
            assert_eq!(result.is_ok(), allowed);
        }
    }

    #[test]
    fn a_successful_confined_attach_selects_the_matched_profile() {
        let fixture = Fixture::new();
        fixture.profile(
            ".var/app/org.chromium.Chromium/config/chromium",
            Some(true),
            Some(PORT_FILE),
            Some("150.0.1.1"),
        );
        let mut inputs = fixture.inputs(Os::Linux);
        inputs.attach_test = Some(Ok(AttachProbe {
            browser: "Chromium (flatpak)".to_owned(),
            product: "Chrome/150.0.1.1".to_owned(),
        }));
        let report = build(&inputs);
        assert_eq!(report.selection.kind, "own");
        assert_eq!(report.selection.browser.as_deref(), Some("Chromium (flatpak)"));
        assert_eq!(report.selection.reason, None);
        assert_eq!(report.to_json()["attach_test"]["attached"], true);
    }

    #[test]
    fn macos_missing_browser_uses_manual_install_guidance() {
        let fixture = Fixture::new();
        let mut inputs = fixture.inputs(Os::Macos);
        inputs.clean_executable = None;
        let report = build(&inputs);
        let value = report.to_json();
        assert!(
            report.to_text().contains("Google Chrome in `/Applications`")
                && value["clean_browser"]["install"].is_null()
                && value["clean_browser"]["hint"].as_str().is_some_and(|hint| {
                    hint.contains("Google Chrome in `/Applications`")
                }),
            "bug #5593: macOS must show the manual browser install hint"
        );
    }

    #[test]
    fn macos_ssh_uses_the_clean_browser_without_claiming_node_mode() {
        let fixture = Fixture::new();
        let mut inputs = fixture.inputs(Os::Macos);
        inputs.screen = false;
        let report = build(&inputs);
        assert!(
            report.mode == "client" && report.selection.reason.as_deref() == Some("no screen in this session"),
            "bug #5593: a screenless client must remain a client"
        );
    }

    #[test]
    fn linux_missing_browser_guidance_distinguishes_nodes_and_clients() {
        let fixture = Fixture::new();
        let mut inputs = fixture.inputs(Os::Linux);
        inputs.clean_executable = None;
        let client = build(&inputs);
        inputs.node = true;
        let node = build(&inputs);
        assert!(
            client.to_text().contains("system's package manager")
                && client.to_json()["clean_browser"]["install"].is_null()
                && node.to_text().contains("run `ragon-admin browser install`")
                && node.to_json()["clean_browser"]["install"] == "ragon-admin browser install",
            "bug #5593: only the Linux node can run the admin installer"
        );
    }

    #[test]
    fn json_has_the_documented_schema() {
        let fixture = Fixture::new();
        fixture.profile(".config/BraveSoftware/Brave-Browser", Some(false), None, Some("146.0.1.1"));
        let mut inputs = fixture.inputs(Os::Linux);
        inputs.clean_executable = None;
        let value = build(&inputs).to_json();
        assert_eq!(value["schema"], 1);
        assert_eq!(value["os"], "linux");
        assert_eq!(value["mode"], "client");
        assert_eq!(value["airgapped"], false);
        assert_eq!(value["policy"]["browser"], "own");
        assert_eq!(value["minimum_major_version"], 144);
        assert_eq!(value["attachable"], false);
        assert_eq!(value["inspect_page"], "brave://inspect/#remote-debugging");
        assert_eq!(value["next_session"]["browser"], "clean");
        assert_eq!(value["next_session"]["reason"], "consent switch off");
        assert_eq!(value["clean_browser"]["available"], false);
        assert_eq!(value["clean_browser"]["path"], Value::Null);
        let brave = &value["browsers"][0];
        for key in ["name", "inspect_page", "profile", "version", "running", "confined", "attachable", "reason"] {
            assert!(brave.get(key).is_some(), "{key}");
        }
        assert_eq!(value["attach_test"], Value::Null);
        assert!(build(&inputs).to_text().contains("clean browser: not installed; install Chromium"));
        let mut present = fixture.inputs(Os::Linux);
        present.clean_executable = Some(PathBuf::from("/opt/clean/chromium"));
        let value = build(&present).to_json();
        assert_eq!(value["clean_browser"]["available"], true);
        assert_eq!(value["clean_browser"]["path"], "/opt/clean/chromium");
    }

    #[test]
    fn the_node_id_file_makes_a_node() {
        let fixture = Fixture::new();
        assert!(!is_node(&fixture.home()));
        let config = fixture.home().join(".config/dreamference");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("node-id"), "\n").unwrap();
        assert!(!is_node(&fixture.home()));
        fs::write(config.join("node-id"), "abc\n").unwrap();
        assert!(is_node(&fixture.home()));
    }

    /// Tracker #1265: the browser is installed, but its folder is one that a launch refuses. The real command, as
    /// its own process with a home of its own.
    #[test]
    fn a_browser_folder_that_a_launch_refuses_is_not_called_available() {
        use std::os::unix::fs::PermissionsExt;
        const TEST: &str = "status::tests::a_browser_folder_that_a_launch_refuses_is_not_called_available";
        const CHILD: &str = "RAGON_TEST_BROWSER_STATUS_FOLDER";
        if let Some(format) = std::env::var_os(CHILD) {
            let json: &[String] = if format == "json" { &["--json".to_owned()] } else { &[] };
            assert_eq!(run(json), 0);
            return;
        }
        let dir = crate::downloads::canonical_tempdir();
        let home = dir.path().join("home");
        let executable = dir.path().join("chromium");
        fs::write(&executable, "").unwrap();
        let folder = |path: &Path, mode: u32| {
            fs::create_dir_all(path).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        // The folders above count too, and a temporary folder is open to the group under umask 002.
        folder(dir.path(), 0o700);
        let status = |format: &str| {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "--nocapture", TEST])
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env(CHILD, format)
                .env("HOME", &home)
                .env("CODEX_HOME", &home)
                .env("RAGON_BROWSER_EXECUTABLE", &executable)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        let refused = |named: &str| {
            let text = status("text");
            let line = text.lines().find(|line| line.starts_with("clean browser: ")).unwrap();
            assert!(line.starts_with("clean browser: cannot start: "), "{text}");
            assert!(line.contains(named), "{text}");
            let json = status("json");
            assert!(json.contains("\"available\":false"), "{json}");
            assert!(json.contains(named), "{json}");
        };
        let ready = || {
            let text = status("text");
            assert!(text.contains(&format!("clean browser: available ({})", executable.display())), "{text}");
            let json = status("json");
            assert!(json.contains("\"available\":true"), "{json}");
            assert!(json.contains("\"refused\":null"), "{json}");
        };

        folder(&home, 0o775);
        refused(&format!("run: chmod go-w '{}'", home.display()));
        // The command it names is enough, and asking for the status makes no folder.
        folder(&home, 0o755);
        ready();
        assert!(!home.join("browser").exists());

        folder(&home.join("browser"), 0o775);
        refused("the folder browser in it is open to other accounts");
        folder(&home.join("browser"), 0o755);
        ready();
    }

    /// Tracker #784: the real command, as its own process with a home of its own.
    #[test]
    fn a_damaged_airgap_layers_switch_is_named_in_the_status() {
        const TEST: &str = "status::tests::a_damaged_airgap_layers_switch_is_named_in_the_status";
        const CHILD: &str = "RAGON_TEST_BROWSER_STATUS";
        if let Some(format) = std::env::var_os(CHILD) {
            let json: &[String] = if format == "json" { &["--json".to_owned()] } else { &[] };
            assert_eq!(run(json), 0);
            return;
        }
        let dir = crate::downloads::canonical_tempdir();
        let home = dir.path();
        let status = |config: Option<&str>, format: &str| {
            let file = home.join("config.toml");
            let _ = fs::remove_file(&file);
            if let Some(line) = config {
                fs::write(&file, format!("[features]\n{line}\n")).unwrap();
            }
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "--nocapture", TEST])
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env(CHILD, format)
                .env("HOME", home)
                .env("CODEX_HOME", home)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        let notice = |text: &str| -> Vec<String> {
            assert!(text.contains("next session: "), "{text}");
            let named = |line: &&str| line.contains("browser_airgap_layers");
            text.lines().filter(named).map(str::to_owned).collect()
        };
        for value in ["\"true\"", "\"false\"", "1", "[]"] {
            let line = format!("browser_airgap_layers = {value}");
            let lines = notice(&status(Some(&line), "text"));
            assert_eq!(lines.len(), 1, "{value}: {lines:?}");
            for words in ["[features]", "true or false", "the layers are off"] {
                assert!(lines[0].contains(words), "{value}: {lines:?}");
            }
            assert!(status(Some(&line), "json").contains("\"airgap_layers_setting_valid\":false"));
        }
        for config in [
            None,
            Some("browser_use = true"),
            Some("browser_airgap_layers = false"),
            Some("browser_airgap_layers = true"),
        ] {
            assert_eq!(notice(&status(config, "text")), Vec::<String>::new(), "{config:?}");
            assert!(status(config, "json").contains("\"airgap_layers_setting_valid\":true"));
        }
    }

    #[test]
    fn unknown_arguments_are_refused() {
        assert_eq!(run(&["--bogus".to_owned()]), 2);
    }
}
