//! Which browser a session uses, chosen at its first browser tool call (`BU13`,
//! specs/DREAMFERENCE_RAGON_BROWSER_USE.md section 5.1).
//!
//! The user's own browser is the default (consented attach, `BU12`). Every fallback to the
//! clean browser that the person did not ask for says so on the first tool output, with the
//! reason; the choice is never silent. The choice holds for the session. It changes only when
//! `/airgapped on` forces the clean browser.

use crate::attach::{AttachCheck, AttachError, AttachReason, AttachedBrowser};
use crate::clean::{CleanBrowser, KillSwitch, Mode};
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
    /// `/airgapped on`.
    pub airgapped: bool,
    /// The task came from a phone bridge (BR-8): the clean browser on this machine, and every
    /// gated action asked on the phone. Never the user's own browser.
    pub bridge: bool,
    /// The `browser` key of `policy.toml`.
    pub setting: BrowserSetting,
}

impl Situation {
    pub(crate) fn allows_user_browser(self) -> bool {
        self.attended && self.screen && !self.airgapped && !self.bridge && self.setting == BrowserSetting::User
    }

    /// Whether the chooser could hand this session the user's own browser at all: a person is
    /// there, there is a screen for the consent dialog, the session is not air-gapped, the task
    /// is not a phone bridge's and the setting is not `clean`. Anything else is left to
    /// `choose_runtime`'s own fallbacks.
    pub const fn may_use_users_browser(&self) -> bool {
        self.attended
            && self.screen
            && !self.airgapped
            && !self.bridge
            && !matches!(self.setting, BrowserSetting::Clean)
    }

    /// Reads the live session: the turn channel, the screen and the setting in `policy.toml`.
    pub fn from_env(
        var: impl Fn(&str) -> Option<OsString>,
        airgapped: bool,
        bridge: bool,
        setting: BrowserSetting,
    ) -> Self {
        let set = |name: &str| var(name).is_some_and(|value| !value.is_empty());
        Self {
            attended: set(crate::turn::CHANNEL_ENV),
            screen: crate::attach::session_has_screen(&var),
            airgapped,
            bridge,
            setting,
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

/// The one line shown when the clean browser is used and the person did not ask for it.
pub fn fallback_notice(reason: &str) -> String {
    format!("the agent uses its own clean browser: {reason}; you are not signed in there")
}

/// Why attaching to the user's browser did not happen, in a few plain words.
pub fn attach_reason(error: &AttachError) -> String {
    match error {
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
        return "remote debugging is switched off in the browser".to_owned();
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
    pub fn real(home: &Path, kill: &KillSwitch) -> Self {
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
                CleanBrowser::launch_with(&executable, codex_home, mode, &kill)
                    .map(BrowserRuntime::Clean)
            }),
        }
    }
}

/// Starts the user's browser the normal way: the same command the person would use, no
/// switches, so nothing opens a debugging port by itself (§5.2).
fn start_user_browser(browser: &str) -> io::Result<()> {
    use std::process::{Command, Stdio};
    let mut command;
    #[cfg(target_os = "macos")]
    {
        let app = match browser {
            "Brave" => "Brave Browser",
            other => other.split(" (").next().unwrap_or(other),
        };
        command = Command::new("open");
        command.arg("-a").arg(app);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let program = match browser {
            "Google Chrome" => "google-chrome",
            "Brave" => "brave-browser",
            "Chromium (snap)" => "chromium",
            _ => "chromium",
        };
        command = Command::new(program);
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
    if !situation.attended {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the browser is not available in unattended runs (exec, Night Shift, automations)",
        ));
    }
    let client_mode = if situation.screen {
        Mode::Headed
    } else {
        Mode::Headless
    };
    // A task from a phone bridge never gets the user's own browser, whatever the setting says;
    // the person at the screen is not the person who sent the task (BR-8).
    if situation.bridge {
        return clean(seams, client_mode, Some(fallback_notice("task from a phone bridge")));
    }
    if situation.airgapped {
        return clean(seams, client_mode, Some(fallback_notice("airgapped")));
    }
    if situation.setting == BrowserSetting::Clean {
        return clean(seams, client_mode, None);
    }
    if !situation.screen {
        return clean(
            seams,
            Mode::Headless,
            Some(fallback_notice("session on a node")),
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

/// The session's browser, chosen when it is first needed and then locked.
pub struct LazyBrowserRuntime {
    situation: Box<dyn Fn(Option<&str>) -> Situation + Send>,
    /// The conversation the current call belongs to: `/airgapped` is read per thread.
    thread: Option<String>,
    seams: Seams,
    kind: Option<Kind>,
    notice: Option<String>,
    switch_to_clean: bool,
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
            switch_to_clean: false,
        }
    }

    /// Chooses (the first time, or after `/airgapped on` forced the switch) and starts.
    pub fn runtime(&mut self, codex_home: &Path) -> io::Result<BrowserRuntime> {
        let situation = (self.situation)(self.thread.as_deref());
        let mode = if situation.screen {
            Mode::Headed
        } else {
            Mode::Headless
        };
        let chosen = if self.switch_to_clean {
            self.switch_to_clean = false;
            Chosen {
                runtime: (self.seams.clean)(codex_home, mode)?,
                kind: Kind::Clean,
                notice: Some(fallback_notice(if situation.bridge {
                    "task from a phone bridge"
                } else {
                    "airgapped"
                })),
            }
        } else if self.kind == Some(Kind::Clean) {
            // Locked: a clean browser that was closed is started again, without a new line.
            Chosen {
                runtime: (self.seams.clean)(codex_home, mode)?,
                kind: Kind::Clean,
                notice: None,
            }
        } else {
            choose_runtime(situation, codex_home, &mut self.seams)?
        };
        self.kind = Some(chosen.kind);
        self.notice = chosen.notice;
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

    /// `true` when the session is in the user's browser and `/airgapped on` has been turned on
    /// since: the only reason the choice changes mid-session (§5.1). The next [`Self::runtime`]
    /// then starts the clean browser.
    pub fn airgap_forces_switch(&mut self) -> bool {
        if self.kind == Some(Kind::Attached) && {
            let now = (self.situation)(self.thread.as_deref());
            now.airgapped || now.bridge
        } {
            self.switch_to_clean = true;
            return true;
        }
        false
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
            airgapped: false,
            bridge: false,
            setting: BrowserSetting::User,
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
    fn a_task_from_a_phone_bridge_gets_the_clean_browser_whatever_the_setting() {
        for setting in [BrowserSetting::User, BrowserSetting::Clean] {
            for screen in [true, false] {
                let (chosen, log) = choose(
                    Situation {
                        bridge: true,
                        screen,
                        setting,
                        ..client()
                    },
                    never(),
                );
                let chosen = chosen.unwrap();
                assert_eq!(chosen.kind, Kind::Clean);
                assert_eq!(log.lock().unwrap().attaches, 0, "the user's browser is never tried");
                if setting == BrowserSetting::User {
                    assert!(chosen.notice.unwrap().contains("phone bridge"));
                }
            }
        }
    }

    #[test]
    fn a_phone_bridge_task_moves_a_session_off_the_users_browser_and_it_stays_off() {
        let log = Arc::new(Mutex::new(Log::default()));
        let bridge = Arc::new(Mutex::new(false));
        let live = Arc::clone(&bridge);
        let mut lazy = LazyBrowserRuntime::new(
            move |_| Situation {
                bridge: *live.lock().unwrap(),
                ..client()
            },
            seams(&log, Box::new(|_| Ok(()))),
        );
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.kind(), Some(Kind::Attached));
        assert!(!lazy.airgap_forces_switch());
        *bridge.lock().unwrap() = true;
        assert!(lazy.airgap_forces_switch());
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.kind(), Some(Kind::Clean));
        assert!(lazy.take_notice().unwrap().contains("phone bridge"));
        // The mark going away does not hand the user's browser back to the same session.
        *bridge.lock().unwrap() = false;
        assert!(!lazy.airgap_forces_switch());
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.kind(), Some(Kind::Clean));
        assert_eq!(log.lock().unwrap().attaches, 1);
    }

    #[test]
    fn airgapped_uses_the_clean_browser_with_its_notice() {
        let (chosen, _) = choose(
            Situation {
                airgapped: true,
                bridge: false,
                ..client()
            },
            never(),
        );
        let chosen = chosen.unwrap();
        assert_eq!(chosen.kind, Kind::Clean);
        assert_eq!(
            chosen.notice.as_deref(),
            Some("the agent uses its own clean browser: airgapped; you are not signed in there")
        );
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
                screen: false,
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
            "remote debugging is switched off in the browser",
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
    fn the_choice_is_locked_and_only_airgapped_on_changes_it() {
        let log = Arc::new(Mutex::new(Log::default()));
        let airgapped = Arc::new(Mutex::new(false));
        let live = Arc::clone(&airgapped);
        let mut lazy = LazyBrowserRuntime::new(
            move |_| Situation {
                airgapped: *live.lock().unwrap(),
                bridge: false,
                ..client()
            },
            seams(&log, Box::new(|_| Ok(()))),
        );
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.kind(), Some(Kind::Attached));
        assert_eq!(lazy.take_notice(), None);
        // A setting that changes later does not move a running session.
        assert!(!lazy.airgap_forces_switch());
        *airgapped.lock().unwrap() = true;
        assert!(lazy.airgap_forces_switch());
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.kind(), Some(Kind::Clean));
        assert!(lazy.take_notice().unwrap().contains("airgapped"));
        assert_eq!(log.lock().unwrap().attaches, 1);
        // Once clean, a relaunch after `browser_close` stays clean and silent.
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.take_notice(), None);
        assert_eq!(log.lock().unwrap().clean.len(), 2);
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
        #[cfg(not(target_os = "macos"))]
        {
            let unattended =
                Situation::from_env(env(&[("DISPLAY", ":0")]), false, false, BrowserSetting::User);
            assert!(!unattended.attended && unattended.screen);
            let headless = Situation::from_env(env(&[]), false, false, BrowserSetting::User);
            assert!(!headless.screen);
        }
        #[cfg(target_os = "macos")]
        {
            let unattended = Situation::from_env(env(&[]), false, false, BrowserSetting::User);
            assert!(!unattended.attended && unattended.screen);
            let headless = Situation::from_env(
                env(&[("SSH_CONNECTION", "1")]),
                false,
                false,
                BrowserSetting::User,
            );
            assert!(!headless.screen);
        }
        let _ = channel;
    }

    /// The production wiring of the bridge mark: `real_choice_in` reads the marks folder and both
    /// thread ids, with no process-environment change.
    fn bridge_runtime(
        marks: Option<std::path::PathBuf>,
        env_thread: Option<&'static str>,
        log: &Arc<Mutex<Log>>,
        enabled: bool,
    ) -> LazyBrowserRuntime {
        let config_home = tempfile::tempdir().unwrap();
        std::fs::write(
            config_home.path().join("config.toml"),
            format!("[features]\nremote_browser_approvals = {enabled}\n"),
        ).unwrap();
        let home = config_home.path().to_path_buf();
        let var = move |name: &str| -> Option<std::ffi::OsString> {
            let _keep_config = &config_home;
            match name {
                n if n == crate::turn::CHANNEL_ENV => Some("1".into()),
                "DISPLAY" => Some(":0".into()),
                "CODEX_THREAD_ID" => env_thread.map(Into::into),
                _ => None,
            }
        };
        crate::read_tools::real_choice_in(
            &home,
            &home.join("requirements.toml"),
            marks,
            var,
            |_| ragon_airgapped::Level::Off,
            seams(log, Box::new(|_| Ok(()))),
        )
    }

    #[test]
    fn disabled_phone_routing_keeps_the_native_browser_choice() {
        let marks = tempfile::tempdir().unwrap();
        ragon_airgapped::mark_bridge_thread_in(marks.path(), "th1").unwrap();
        let log = Arc::new(Mutex::new(Log::default()));
        let mut lazy = bridge_runtime(Some(marks.path().to_path_buf()), None, &log, false);
        lazy.set_thread(Some("th1"));
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.kind(), Some(Kind::Attached));
        assert_eq!(log.lock().unwrap().attaches, 1);
    }

    #[test]
    fn a_marked_phone_bridge_thread_gets_the_clean_browser_and_never_tries_the_users() {
        let marks = tempfile::tempdir().unwrap();
        ragon_airgapped::mark_bridge_thread_in(marks.path(), "th1").unwrap();
        let path = || Some(marks.path().to_path_buf());
        // The thread id the call carries.
        let log = Arc::new(Mutex::new(Log::default()));
        let mut lazy = bridge_runtime(path(), None, &log, true);
        lazy.set_thread(Some("th1"));
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.kind(), Some(Kind::Clean));
        assert!(lazy.take_notice().unwrap().contains("phone bridge"));
        let (attaches, cleans) = {
            let log = log.lock().unwrap();
            (log.attaches, log.clean.len())
        };
        assert_eq!((attaches, cleans), (0, 1));
        // The thread id the process was started with.
        let log = Arc::new(Mutex::new(Log::default()));
        let mut lazy = bridge_runtime(path(), Some("th1"), &log, true);
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.kind(), Some(Kind::Clean));
        assert_eq!(log.lock().unwrap().attaches, 0);
        // An unmarked thread still gets the user's browser.
        let log = Arc::new(Mutex::new(Log::default()));
        let mut lazy = bridge_runtime(path(), Some("th2"), &log, true);
        lazy.set_thread(Some("th3"));
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.kind(), Some(Kind::Attached));
        assert_eq!(log.lock().unwrap().attaches, 1);
        // With no folder to read the marks from, nothing shows the thread is not a bridge's.
        let log = Arc::new(Mutex::new(Log::default()));
        let mut lazy = bridge_runtime(None, None, &log, true);
        lazy.set_thread(Some("th2"));
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.kind(), Some(Kind::Clean));
        assert_eq!(log.lock().unwrap().attaches, 0);
    }
}
