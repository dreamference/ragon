//! Which browser a session uses, chosen at its first browser tool call (`BU13`,
//! specs/DREAMFERENCE_RAGON_BROWSER_USE.md section 5.1).
//!
//! The user's own browser is the default (consented attach, `BU12`). Every fallback to the
//! clean browser that the person did not ask for says so on the first tool output, with the
//! reason; the choice is never silent. The choice holds for the session. While the air gap is on
//! the browser is unavailable, or the clean one without a network where the kill switch says so.

use crate::attach::{AttachCheck, AttachError, AttachReason, AttachedBrowser};
use crate::clean::{Allowed, CleanBrowser, KillSwitch, Mode};
use crate::policy::BrowserSetting;
use crate::read_tools::BrowserRuntime;
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

/// How long a browser that was not running gets to publish its endpoint after it is started.
pub const DEFAULT_START_WAIT: Duration = Duration::from_secs(20);
const START_POLL: Duration = Duration::from_millis(250);

/// What is true of the session when the first browser tool is called.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Situation {
    /// A person is at this session (a managed interactive turn). `false`: exec, Night Shift,
    /// automations, SWE-bench.
    pub attended: bool,
    /// A screen to show the browser and its consent dialog on. `false`: a node, SSH, headless.
    pub screen: bool,
    /// A node installation always uses the clean browser.
    pub node: bool,
    /// `/airgapped on`.
    pub airgapped: bool,
    /// The `browser` key of `policy.toml`.
    pub setting: BrowserSetting,
    /// An unattended read-only run (BR-2, `unattended.rs`): the clean browser, headless, and
    /// never the user's, whatever else is true.
    pub unattended: bool,
    /// The turn came from a phone (BR-8, `phone.rs`): the clean browser without a window, and
    /// never the user's.
    pub phone: bool,
}

impl Situation {
    /// Reads the live session: the turn channel, the screen and the setting in `policy.toml`.
    pub fn from_env(
        var: impl Fn(&str) -> Option<OsString>,
        airgapped: bool,
        setting: BrowserSetting,
    ) -> Self {
        let set = |name: &str| var(name).is_some_and(|value| !value.is_empty());
        let unattended = crate::unattended::is_on(&var);
        Self {
            unattended,
            phone: crate::phone::is_on(&var),
            // A run the runner marked unattended is never attended, even with a stray channel.
            attended: set(crate::turn::CHANNEL_ENV) && !unattended,
            screen: crate::attach::session_has_screen(&var),
            node: false,
            airgapped,
            setting,
        }
    }

    /// Whether this session may be given the user's own browser at all: a person is there, with a
    /// screen for the consent dialog, no air gap and no `clean` setting. Every field is named, so
    /// a new kind of session cannot be added without deciding this for it.
    pub(crate) const fn may_use_users_browser(self) -> bool {
        let Self {
            attended,
            screen,
            node,
            airgapped,
            setting,
            unattended,
            phone,
        } = self;
        attended && screen && !node && !airgapped && !unattended && !phone && matches!(setting, BrowserSetting::User)
    }

    /// How the clean browser starts, the first time and after each idle close: in a window only
    /// for a person at a screen, never for an unattended run or a turn from a phone.
    fn clean_mode(&self) -> Mode {
        if self.screen && !self.node && !self.unattended && !self.phone {
            Mode::Headed
        } else {
            Mode::Headless
        }
    }
}

/// Which browser was chosen.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// The user's own browser, one window of the agent's own.
    Attached,
    /// The browser Ragon owns.
    Clean,
}

/// The line an unattended read-only run gets, here and in `ragon browser status`.
pub const UNATTENDED_NOTICE: &str = "Unattended run: this is the clean browser, read-only. Nothing is clicked, typed or downloaded.";

/// The reason in [`fallback_notice`] when `/airgapped on` moved the session to the clean browser.
pub const AIRGAPPED_REASON: &str = "airgapped";

/// The one line shown when the clean browser is used and the person did not ask for it.
pub fn fallback_notice(reason: &str) -> String {
    format!("the agent uses its own clean browser: {reason}; you are not signed in there")
}

/// Why attaching to the user's browser did not happen, in a few plain words.
pub fn attach_reason(error: &AttachError) -> String {
    match error {
        #[cfg(test)]
        AttachError::Disabled => "Windows browser attach is disabled".to_owned(),
        AttachError::NotInteractive => "session on a node".to_owned(),
        AttachError::NoBrowser(checks) => no_browser_reason(checks),
        AttachError::Unreachable(_) => "the browser does not answer".to_owned(),
        AttachError::Confined(_) => "confined browser".to_owned(),
        AttachError::ConsentDenied => "the browser's prompt was declined".to_owned(),
        AttachError::ConsentTimedOut => "the browser's prompt was not answered".to_owned(),
        AttachError::Protocol(_) => "the browser is not Chromium-based".to_owned(),
    }
}

fn no_browser_reason(checks: &[AttachCheck]) -> String {
    let reasons: Vec<&AttachReason> = checks
        .iter()
        .filter_map(|check| check.status.as_ref().err())
        .collect();
    if reasons
        .iter()
        .any(|reason| matches!(reason, AttachReason::NotEnabled))
    {
        return "consent switch off".to_owned();
    }
    if reasons
        .iter()
        .any(|reason| matches!(reason, AttachReason::Unsafe(_)))
    {
        return "the browser's profile is not trusted".to_owned();
    }
    if reasons
        .iter()
        .any(|reason| matches!(reason, AttachReason::LocalStateUnreadable))
    {
        return "the browser's settings cannot be read".to_owned();
    }
    if reasons
        .iter()
        .any(|reason| matches!(reason, AttachReason::NotRunning))
    {
        // Started the normal way and still no endpoint: it did not come up, or its switch is off.
        return "the browser did not start".to_owned();
    }
    "no Chromium-based browser found".to_owned()
}

/// The seams to the outside world, so every row of the table runs without a browser.
pub struct Seams {
    /// One consented attach attempt.
    pub attach: Box<dyn FnMut() -> Result<AttachedBrowser, AttachError> + Send>,
    /// Starts the user's browser the normal way, with no switches, when it is attachable but
    /// not running. Gets the browser's name.
    pub start_browser: Box<dyn FnMut(&str) -> io::Result<()> + Send>,
    /// How long to wait for a started browser to publish its endpoint.
    pub start_wait: Duration,
    /// Launches the clean browser.
    pub clean: Box<dyn FnMut(&Path, Mode) -> io::Result<BrowserRuntime> + Send>,
}

impl Seams {
    /// The real browser: attach through `Local State`, start by name, launch Chromium.
    /// `kill` ends the clean browser when the air gap is switched on.
    pub fn real(home: &Path, kill: &KillSwitch, memory_scope_enabled: bool) -> Self {
        let options_home = home.to_path_buf();
        let kill = kill.clone();
        Self {
            attach: Box::new(move || {
                crate::attach::attach(&crate::attach::AttachOptions::for_home(&options_home))
            }),
            start_browser: Box::new(start_user_browser),
            start_wait: DEFAULT_START_WAIT,
            clean: Box::new(move |codex_home, mode| {
                let executable = crate::read_tools::resolve_clean_browser_executable(codex_home)?;
                let cap = memory_scope_enabled
                    .then(crate::guard::MemoryCap::system_default)
                    .flatten();
                CleanBrowser::launch_capped(&executable, codex_home, mode, cap.as_ref(), &kill)
                    .map(BrowserRuntime::Clean)
            }),
        }
    }
}

/// Starts the user's browser the normal way: the same command the person would use, no
/// switches, so nothing opens a debugging port by itself (§5.2).
fn start_user_browser(browser: &str) -> io::Result<()> {
    use std::process::Stdio;
    let mut command;
    #[cfg(target_os = "macos")]
    {
        let app = match browser {
            "Brave" => "Brave Browser",
            other => other.split(" (").next().unwrap_or(other),
        };
        command = ragon_safegit::programs::start("open");
        command.arg("-a").arg(app);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let program = match browser {
            "Google Chrome" => "google-chrome",
            "Brave" => "brave-browser",
            "Microsoft Edge" => "microsoft-edge",
            "Vivaldi" => "vivaldi",
            "Chromium (snap)" => "chromium",
            _ => "chromium",
        };
        command = match browser {
            "Google Chrome (flatpak)" => {
                let mut flatpak = ragon_safegit::programs::start("flatpak");
                flatpak.args(["run", "com.google.Chrome"]);
                flatpak
            }
            "Chromium (flatpak)" => {
                let mut flatpak = ragon_safegit::programs::start("flatpak");
                flatpak.args(["run", "org.chromium.Chromium"]);
                flatpak
            }
            _ => ragon_safegit::programs::start(program),
        };
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
}

/// The outcome of the choice.
pub struct Chosen {
    pub runtime: BrowserRuntime,
    pub kind: Kind,
    /// The non-silent line for the first tool output, when the clean browser was not asked for.
    pub notice: Option<String>,
}

/// Chooses the browser for this session (§5.1) and starts it.
pub fn choose_runtime(
    situation: Situation,
    codex_home: &Path,
    seams: &mut Seams,
) -> io::Result<Chosen> {
    let clean = |seams: &mut Seams, mode: Mode, notice: Option<String>| -> io::Result<Chosen> {
        Ok(Chosen {
            runtime: (seams.clean)(codex_home, mode)?,
            kind: Kind::Clean,
            notice,
        })
    };
    check_airgap(situation.airgapped)?;
    if situation.unattended {
        return clean(
            seams,
            situation.clean_mode(),
            Some(UNATTENDED_NOTICE.to_owned()),
        );
    }
    if !situation.attended {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the browser is not available in unattended runs (exec, Night Shift, automations)",
        ));
    }
    if situation.setting == BrowserSetting::Clean {
        return clean(seams, situation.clean_mode(), None);
    }
    if situation.phone {
        return clean(seams, situation.clean_mode(), Some(fallback_notice("the task came from a phone")));
    }
    if situation.node || !situation.screen {
        let reason = if situation.node { "session on a node" } else { "no screen in this session" };
        return clean(
            seams,
            Mode::Headless,
            Some(fallback_notice(reason)),
        );
    }
    match attach_with_start(seams) {
        Ok(attached) => Ok(Chosen {
            runtime: attached.runtime,
            kind: Kind::Attached,
            notice: None,
        }),
        Err(error) => clean(
            seams,
            Mode::Headed,
            Some(fallback_notice(&attach_reason(&error))),
        ),
    }
}

/// One attach; when the browser is attachable but not running, starts it the normal way and
/// waits for its endpoint.
fn attach_with_start(seams: &mut Seams) -> Result<AttachedBrowser, AttachError> {
    let first = (seams.attach)();
    let Err(AttachError::NoBrowser(checks)) = &first else {
        return first;
    };
    let Some(browser) = checks
        .iter()
        .find(|check| matches!(check.status, Err(AttachReason::NotRunning)))
        .map(|check| check.browser.clone())
    else {
        return first;
    };
    if (seams.start_browser)(&browser).is_err() {
        return first;
    }
    let until = Instant::now() + seams.start_wait;
    let mut last = first;
    while Instant::now() < until {
        thread::sleep(START_POLL.min(seams.start_wait));
        match (seams.attach)() {
            Err(AttachError::NoBrowser(checks))
                if checks
                    .iter()
                    .any(|check| matches!(check.status, Err(AttachReason::NotRunning))) =>
            {
                last = Err(AttachError::NoBrowser(checks));
            }
            other => return other,
        }
    }
    last
}

fn check_airgap(airgapped: bool) -> io::Result<()> {
    if airgapped {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the browser is off while airgapped mode is on",
        ));
    }
    Ok(())
}

/// The session's browser, chosen when it is first needed and then locked.
pub struct LazyBrowserRuntime {
    situation: Box<dyn Fn(Option<&str>) -> Situation + Send>,
    /// The conversation the current call belongs to: `/airgapped` is read per thread.
    thread: Option<String>,
    seams: Seams,
    kind: Option<Kind>,
    notice: Option<String>,
    /// Says whether only a browser without a network may run now.
    kill: KillSwitch,
}

impl LazyBrowserRuntime {
    pub fn new(
        situation: impl Fn(Option<&str>) -> Situation + Send + 'static,
        seams: Seams,
    ) -> Self {
        Self {
            situation: Box::new(situation),
            thread: None,
            seams,
            kind: None,
            notice: None,
            kill: KillSwitch::default(),
        }
    }

    /// The switch the clean browser is launched with.
    #[must_use]
    pub fn with_kill_switch(mut self, kill: &KillSwitch) -> Self {
        self.kill = kill.clone();
        self
    }

    /// Chooses at first use and starts or reconnects to the chosen browser.
    pub fn runtime(&mut self, codex_home: &Path) -> io::Result<BrowserRuntime> {
        let mut situation = (self.situation)(self.thread.as_deref());
        if self.kill.allowed() == Allowed::Contained {
            // The launch reads the kill switch again: it starts this one contained, or fails.
            situation.airgapped = false;
            let users = situation.setting == BrowserSetting::User || self.kind == Some(Kind::Attached);
            if users && self.kind != Some(Kind::Clean) {
                return self.leave_the_users_browser(situation, codex_home);
            }
        }
        check_airgap(situation.airgapped)?;
        let chosen = if self.kind == Some(Kind::Clean) {
            // Locked: a clean browser that was closed is started again, without a new line.
            Chosen {
                runtime: (self.seams.clean)(codex_home, situation.clean_mode())?,
                kind: Kind::Clean,
                notice: None,
            }
        } else if self.kind == Some(Kind::Attached) {
            // Idle close drops the connection, but the next call still belongs to this browser.
            if !situation.attended || !situation.screen || situation.setting != BrowserSetting::User {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "the session can no longer attach to your browser",
                ));
            }
            Chosen {
                runtime: attach_with_start(&mut self.seams).map_err(io::Error::other)?.runtime,
                kind: Kind::Attached,
                notice: None,
            }
        } else {
            choose_runtime(situation, codex_home, &mut self.seams)?
        };
        self.kind = Some(chosen.kind);
        self.notice = chosen.notice;
        Ok(chosen.runtime)
    }

    /// `/airgapped on` ends the use of the user's own browser, which cannot be held off the
    /// network, for the rest of the session (§9.2).
    fn leave_the_users_browser(
        &mut self,
        mut situation: Situation,
        codex_home: &Path,
    ) -> io::Result<BrowserRuntime> {
        situation.setting = BrowserSetting::Clean;
        let chosen = choose_runtime(situation, codex_home, &mut self.seams)?;
        self.kind = Some(Kind::Clean);
        self.notice = chosen.notice.or_else(|| Some(fallback_notice(AIRGAPPED_REASON)));
        Ok(chosen.runtime)
    }

    /// Tells the choice which conversation the next call belongs to.
    pub fn set_thread(&mut self, thread_id: Option<&str>) {
        self.thread = thread_id.map(str::to_owned);
    }

    /// The choice, once made.
    pub fn kind(&self) -> Option<Kind> {
        self.kind
    }

    /// The first-tool-output line, once.
    pub fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devtools::DevToolsPipe;
    use std::sync::{Arc, Mutex};

    fn runtime(attached: bool) -> BrowserRuntime {
        let (_browser_read, writer) = io::pipe().unwrap();
        let (reader, _browser_write) = io::pipe().unwrap();
        BrowserRuntime::Pipe {
            pipe: DevToolsPipe::from_pipes(reader, writer).unwrap(),
            attached,
        }
    }

    /// What the fake seams were asked to do.
    #[derive(Default)]
    struct Log {
        attaches: usize,
        started: Vec<String>,
        clean: Vec<Mode>,
    }

    type Outcome = Box<dyn FnMut(usize) -> Result<(), AttachError> + Send>;

    fn seams(log: &Arc<Mutex<Log>>, mut attach: Outcome) -> Seams {
        let (for_attach, for_start, for_clean) =
            (Arc::clone(log), Arc::clone(log), Arc::clone(log));
        Seams {
            attach: Box::new(move || {
                let count = {
                    let mut log = for_attach.lock().unwrap();
                    log.attaches += 1;
                    log.attaches
                };
                attach(count).map(|()| AttachedBrowser {
                    browser: "Test Browser".to_owned(),
                    product: "Chrome/158".to_owned(),
                    runtime: runtime(true),
                })
            }),
            start_browser: Box::new(move |browser| {
                for_start.lock().unwrap().started.push(browser.to_owned());
                Ok(())
            }),
            start_wait: Duration::from_secs(5),
            clean: Box::new(move |_, mode| {
                for_clean.lock().unwrap().clean.push(mode);
                Ok(runtime(false))
            }),
        }
    }

    fn check(status: Result<(), AttachReason>) -> AttachCheck {
        AttachCheck {
            browser: "Test Browser".to_owned(),
            root: "/profile".into(),
            status: status.map(|()| crate::attach::Endpoint {
                port: 1,
                path: "/devtools/browser/x".to_owned(),
            }),
        }
    }

    fn client() -> Situation {
        Situation {
            attended: true,
            screen: true,
            node: false,
            airgapped: false,
            setting: BrowserSetting::User,
            unattended: false,
            phone: false,
        }
    }

    fn choose(situation: Situation, attach: Outcome) -> (io::Result<Chosen>, Arc<Mutex<Log>>) {
        let log = Arc::new(Mutex::new(Log::default()));
        let mut seams = seams(&log, attach);
        let chosen = choose_runtime(situation, Path::new("/home"), &mut seams);
        (chosen, log)
    }

    fn never() -> Outcome {
        Box::new(|_| panic!("the user's browser must not be tried"))
    }

    #[test]
    fn only_an_attended_session_with_a_screen_may_use_the_users_browser() {
        assert!(client().may_use_users_browser());
        for other in [
            Situation { attended: false, ..client() },
            Situation { screen: false, ..client() },
            Situation { airgapped: true, ..client() },
            Situation { setting: BrowserSetting::Clean, ..client() },
            Situation { unattended: true, ..client() },
            Situation { phone: true, ..client() },
        ] {
            assert!(!other.may_use_users_browser(), "{other:?}");
        }
    }

    #[test]
    fn unattended_runs_get_no_browser_and_nothing_is_tried() {
        let (chosen, log) = choose(
            Situation {
                attended: false,
                ..client()
            },
            never(),
        );
        let error = chosen.err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("unattended"));
        assert!(log.lock().unwrap().clean.is_empty());
    }

    #[test]
    fn an_unattended_read_only_run_gets_the_clean_headless_browser_and_never_the_users() {
        // Even with a screen, an attended flag and the user's browser setting: `never()` panics
        // if the attach is tried.
        let (chosen, log) = choose(
            Situation {
                unattended: true,
                ..client()
            },
            never(),
        );
        let chosen = chosen.unwrap();
        assert_eq!(chosen.kind, Kind::Clean);
        assert!(chosen.notice.unwrap().contains("read-only"));
        let log = log.lock().unwrap();
        assert_eq!(log.attaches, 0);
        assert!(log.started.is_empty());
        assert_eq!(log.clean.len(), 1);
        assert_eq!(log.clean[0], Mode::Headless);
    }

    #[test]
    fn a_turn_from_a_phone_gets_the_clean_browser_without_a_window() {
        for setting in [BrowserSetting::User, BrowserSetting::Clean] {
            let (chosen, log) = choose(Situation { phone: true, setting, ..client() }, Box::new(|_| panic!("the user's browser was tried")));
            let chosen = chosen.unwrap();
            assert_eq!(chosen.kind, Kind::Clean);
            assert_eq!(log.lock().unwrap().clean, [Mode::Headless]);
            assert_eq!(chosen.notice.is_some(), setting == BrowserSetting::User);
        }
        let env = |name: &str| match name {
            "DISPLAY" => Some(OsString::from(":0")),
            name if name == crate::turn::CHANNEL_ENV || name == crate::phone::PHONE_ENV => Some("1".into()),
            _ => None,
        };
        let live = Situation::from_env(env, false, BrowserSetting::User);
        assert!(live.phone && live.attended);
        assert_eq!(live.clean_mode(), Mode::Headless);
    }

    #[test]
    fn the_runner_marker_beats_a_stray_turn_channel_and_a_screen() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| OsString::from(*value))
            }
        };
        let both = Situation::from_env(
            env(&[
                ("DISPLAY", ":0"),
                (crate::turn::CHANNEL_ENV, "/c"),
                (crate::unattended::LOG_ENV, "/log"),
            ]),
            false,
            BrowserSetting::User,
        );
        assert!(both.unattended && !both.attended);
        let plain = Situation::from_env(env(&[(crate::turn::CHANNEL_ENV, "/c")]), false, BrowserSetting::User);
        assert!(!plain.unattended && plain.attended);
        // No marker and no channel stays an error: nothing opens by accident.
        let (chosen, _) = choose(
            Situation::from_env(env(&[]), false, BrowserSetting::User),
            never(),
        );
        assert!(chosen.is_err());
    }

    #[test]
    fn airgapped_refuses_to_choose_a_browser() {
        let (chosen, log) = choose(
            Situation {
                airgapped: true,
                ..client()
            },
            never(),
        );
        assert_eq!(chosen.err().unwrap().kind(), io::ErrorKind::PermissionDenied);
        assert!(log.lock().unwrap().clean.is_empty());
    }

    #[test]
    fn the_clean_setting_is_not_a_fallback_and_says_nothing() {
        let (chosen, log) = choose(
            Situation {
                setting: BrowserSetting::Clean,
                ..client()
            },
            never(),
        );
        let chosen = chosen.unwrap();
        assert_eq!((chosen.kind, chosen.notice), (Kind::Clean, None));
        assert_eq!(log.lock().unwrap().clean, [Mode::Headed]);
    }

    #[test]
    fn a_node_uses_a_headless_clean_browser_with_its_notice() {
        let (chosen, log) = choose(
            Situation {
                node: true,
                ..client()
            },
            never(),
        );
        let chosen = chosen.unwrap();
        assert_eq!(chosen.kind, Kind::Clean);
        assert_eq!(
            chosen.notice.as_deref(),
            Some(
                "the agent uses its own clean browser: session on a node; you are not signed in there"
            )
        );
        assert_eq!(log.lock().unwrap().clean, [Mode::Headless]);
    }

    #[test]
    fn a_client_with_an_attachable_browser_attaches_and_says_nothing() {
        let (chosen, log) = choose(client(), Box::new(|_| Ok(())));
        let chosen = chosen.unwrap();
        assert_eq!((chosen.kind, chosen.notice), (Kind::Attached, None));
        assert!(matches!(
            chosen.runtime,
            BrowserRuntime::Pipe { attached: true, .. }
        ));
        assert!(log.lock().unwrap().clean.is_empty());
    }

    fn fell_back(error: fn() -> AttachError, reason: &str) {
        let (chosen, log) = choose(client(), Box::new(move |_| Err(error())));
        let chosen = chosen.unwrap();
        assert_eq!(chosen.kind, Kind::Clean);
        assert_eq!(
            chosen.notice.unwrap(),
            format!("the agent uses its own clean browser: {reason}; you are not signed in there")
        );
        assert_eq!(log.lock().unwrap().clean, [Mode::Headed]);
    }

    #[test]
    fn every_way_the_attach_fails_falls_back_with_a_named_reason() {
        fell_back(
            || AttachError::NoBrowser(vec![check(Err(AttachReason::NoProfile))]),
            "no Chromium-based browser found",
        );
        fell_back(
            || AttachError::NoBrowser(vec![check(Err(AttachReason::NotEnabled))]),
            "consent switch off",
        );
        fell_back(
            || AttachError::NoBrowser(vec![check(Err(AttachReason::Unsafe("a symlink".into())))]),
            "the browser's profile is not trusted",
        );
        fell_back(
            || AttachError::Unreachable(io::Error::other("refused")),
            "the browser does not answer",
        );
        fell_back(
            || AttachError::Confined(io::Error::other("refused")),
            "confined browser",
        );
        fell_back(
            || AttachError::ConsentDenied,
            "the browser's prompt was declined",
        );
        fell_back(
            || AttachError::ConsentTimedOut,
            "the browser's prompt was not answered",
        );
        fell_back(
            || AttachError::Protocol("html".into()),
            "the browser is not Chromium-based",
        );
    }

    #[test]
    fn a_browser_that_is_not_running_is_started_without_switches_then_attached() {
        let (chosen, log) = choose(
            client(),
            Box::new(|count| {
                if count < 3 {
                    Err(AttachError::NoBrowser(vec![check(Err(
                        AttachReason::NotRunning,
                    ))]))
                } else {
                    Ok(())
                }
            }),
        );
        let chosen = chosen.unwrap();
        assert_eq!((chosen.kind, chosen.notice), (Kind::Attached, None));
        let log = log.lock().unwrap();
        assert_eq!(log.started, ["Test Browser"]);
        assert_eq!(log.attaches, 3);
        assert!(log.clean.is_empty());
    }

    #[test]
    fn a_started_browser_that_never_answers_falls_back_after_the_wait() {
        let log = Arc::new(Mutex::new(Log::default()));
        let mut seams = seams(
            &log,
            Box::new(|_| {
                Err(AttachError::NoBrowser(vec![check(Err(
                    AttachReason::NotRunning,
                ))]))
            }),
        );
        seams.start_wait = Duration::from_millis(300);
        let chosen = choose_runtime(client(), Path::new("/home"), &mut seams).unwrap();
        assert_eq!(chosen.kind, Kind::Clean);
        assert!(
            chosen
                .notice
                .unwrap()
                .contains("the browser did not start;")
        );
        assert_eq!(log.lock().unwrap().started.len(), 1);
    }

    #[test]
    fn the_locked_choice_refuses_to_reattach_or_launch_while_airgapped() {
        let log = Arc::new(Mutex::new(Log::default()));
        let airgapped = Arc::new(Mutex::new(false));
        let live = Arc::clone(&airgapped);
        let mut lazy = LazyBrowserRuntime::new(
            move |_| Situation {
                airgapped: *live.lock().unwrap(),
                ..client()
            },
            seams(&log, Box::new(|_| Ok(()))),
        );
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.kind(), Some(Kind::Attached));
        assert_eq!(lazy.take_notice(), None);
        *airgapped.lock().unwrap() = true;
        let error = lazy.runtime(Path::new("/home")).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(lazy.kind(), Some(Kind::Attached));
        assert_eq!(log.lock().unwrap().attaches, 1);
        assert!(log.lock().unwrap().clean.is_empty());

        *airgapped.lock().unwrap() = false;
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.kind(), Some(Kind::Attached));
        assert_eq!(lazy.take_notice(), None);
        assert_eq!(log.lock().unwrap().attaches, 2);
    }

    /// A session under the air gap, for each way it can have started.
    fn airgapped(situation: Situation) -> Situation {
        Situation { airgapped: true, ..situation }
    }

    #[test]
    fn a_contained_air_gap_moves_an_attached_session_to_the_clean_browser_for_good() {
        let log = Arc::new(Mutex::new(Log::default()));
        let gap = Arc::new(Mutex::new(false));
        let live = Arc::clone(&gap);
        let kill = KillSwitch::default();
        let mut lazy = LazyBrowserRuntime::new(
            move |_| Situation { airgapped: *live.lock().unwrap(), ..client() },
            seams(&log, Box::new(|_| Ok(()))),
        )
        .with_kill_switch(&kill);
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.kind(), Some(Kind::Attached));

        *gap.lock().unwrap() = true;
        kill.allow(Allowed::Contained);
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.kind(), Some(Kind::Clean));
        assert_eq!(
            lazy.take_notice().as_deref(),
            Some("the agent uses its own clean browser: airgapped; you are not signed in there")
        );

        *gap.lock().unwrap() = false;
        kill.release();
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.kind(), Some(Kind::Clean));
        assert_eq!(lazy.take_notice(), None);
        assert_eq!(log.lock().unwrap().attaches, 1);
        assert_eq!(log.lock().unwrap().clean.len(), 2);
    }

    #[test]
    fn a_first_call_under_a_contained_air_gap_never_attaches_and_keeps_the_other_rules() {
        let kill = KillSwitch::default();
        kill.allow(Allowed::Contained);
        let first = |situation: Situation| {
            let log = Arc::new(Mutex::new(Log::default()));
            let mut lazy = LazyBrowserRuntime::new(
                move |_| airgapped(situation),
                seams(&log, Box::new(|_| panic!("attached under the air gap"))),
            )
            .with_kill_switch(&kill);
            let started = lazy.runtime(Path::new("/home")).is_ok();
            let modes = log.lock().unwrap().clean.clone();
            (started, modes, lazy.take_notice())
        };
        let told = Some(fallback_notice(AIRGAPPED_REASON));
        assert_eq!(first(client()), (true, vec![Mode::Headed], told.clone()));
        let node = Situation { screen: false, ..client() };
        assert_eq!(first(node), (true, vec![Mode::Headless], told));
        let asked = Situation { setting: BrowserSetting::Clean, ..client() };
        assert_eq!(first(asked), (true, vec![Mode::Headed], None));
        let unattended = Situation { attended: false, unattended: true, ..client() };
        let read_only = Some(UNATTENDED_NOTICE.to_owned());
        assert_eq!(first(unattended), (true, vec![Mode::Headless], read_only));
        let exec = Situation { attended: false, ..client() };
        assert_eq!(first(exec), (false, vec![], None));
    }

    #[test]
    fn a_contained_browser_that_does_not_start_is_an_error_and_nothing_else_is_tried() {
        let log = Arc::new(Mutex::new(Log::default()));
        let kill = KillSwitch::default();
        kill.allow(Allowed::Contained);
        let mut seams = seams(&log, Box::new(|_| panic!("attached under the air gap")));
        seams.clean = Box::new(|_, _| Err(io::Error::other("did not start")));
        let mut lazy =
            LazyBrowserRuntime::new(|_| airgapped(client()), seams).with_kill_switch(&kill);
        for _ in 0..2 {
            let error = lazy.runtime(Path::new("/home")).err().unwrap();
            assert_eq!(error.to_string(), "did not start");
            assert_eq!((lazy.kind(), lazy.take_notice()), (None, None));
        }
    }

    #[test]
    fn the_live_situation_comes_from_the_turn_channel_and_the_screen() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| std::ffi::OsString::from(value))
            }
        };
        let channel = crate::turn::CHANNEL_ENV;
        let screen_env: &[(&str, &str)] = if cfg!(target_os = "macos") {
            &[]
        } else {
            &[("DISPLAY", ":0")]
        };
        let headless_env: &[(&str, &str)] = if cfg!(target_os = "macos") {
            &[("SSH_CONNECTION", "1")]
        } else {
            &[]
        };
        let unattended = Situation::from_env(env(screen_env), false, BrowserSetting::User);
        assert!(!unattended.attended && unattended.screen);
        let headless = Situation::from_env(env(headless_env), false, BrowserSetting::User);
        assert!(!headless.screen);
        let _ = channel;
    }
}
