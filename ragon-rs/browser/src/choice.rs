//! Which browser a session uses, chosen at its first browser tool call (`BU13`,
//! specs/DREAMFERENCE_RAGON_BROWSER_USE.md section 5.1).
//!
//! The user's own browser is the default (consented attach, `BU12`). Every fallback to the
//! clean browser that the person did not ask for says so on the first tool output, with the
//! reason; the choice is never silent. The choice holds for the session. It changes only when
//! `/airgapped on` forces the clean browser.

use crate::attach::{AttachCheck, AttachError, AttachReason, AttachedBrowser};
use crate::clean::{CleanBrowser, Mode};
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
    /// The `browser` key of `policy.toml`.
    pub setting: BrowserSetting,
}

impl Situation {
    /// Reads the live session: the turn channel, the screen and the setting in `policy.toml`.
    pub fn from_env(
        var: impl Fn(&str) -> Option<OsString>,
        airgapped: bool,
        setting: BrowserSetting,
    ) -> Self {
        let set = |name: &str| var(name).is_some_and(|value| !value.is_empty());
        Self {
            attended: set(crate::turn::CHANNEL_ENV),
            screen: crate::attach::session_has_screen(&var),
            airgapped,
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
    /// Launches the clean browser; the flag is `/airgapped on` (§9.2 launch layers).
    pub clean: Box<dyn FnMut(&Path, Mode, bool) -> io::Result<BrowserRuntime> + Send>,
}

impl Seams {
    /// The real browser: attach through `Local State`, start by name, launch Chromium.
    pub fn real(home: &Path) -> Self {
        let options_home = home.to_path_buf();
        Self {
            attach: Box::new(move || {
                crate::attach::attach(&crate::attach::AttachOptions::for_home(&options_home))
            }),
            start_browser: Box::new(start_user_browser),
            start_wait: DEFAULT_START_WAIT,
            clean: Box::new(|codex_home, mode, airgapped| {
                let executable = crate::read_tools::resolve_clean_browser_executable(codex_home)?;
                CleanBrowser::launch(&executable, codex_home, mode, airgapped)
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
            runtime: (seams.clean)(codex_home, mode, situation.airgapped)?,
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
    /// The clean browser now running was started with the `/airgapped on` layers.
    clean_airgapped: bool,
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
            clean_airgapped: false,
        }
    }

    /// A choice that is always the clean browser (the session was asked for it): the browser
    /// still follows `/airgapped` and restarts when it flips.
    pub fn clean_only(
        situation: impl Fn(Option<&str>) -> Situation + Send + 'static,
        seams: Seams,
    ) -> Self {
        let mut lazy = Self::new(situation, seams);
        lazy.kind = Some(Kind::Clean);
        lazy
    }

    /// Whether `/airgapped` is on for the conversation of the current call.
    pub fn airgapped_now(&self) -> bool {
        (self.situation)(self.thread.as_deref()).airgapped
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
            // The pending flags are cleared only once the launch worked: a transient failure
            // that is retried must not lose the `"airgapped"` line (§5.1, never silent).
            let runtime = (self.seams.clean)(codex_home, mode, situation.airgapped)?;
            self.switch_to_clean = false;
            Chosen {
                runtime,
                kind: Kind::Clean,
                notice: Some(fallback_notice("airgapped")),
            }
        } else if self.kind == Some(Kind::Clean) {
            // Locked: a clean browser that was closed is started again, without a new line,
            // unless `/airgapped on` came on since it started: then the line says why. This is
            // read from the state itself, not from a flag that only a live browser sets, so a
            // `browser_close` between the two never hides it.
            let notice = (situation.airgapped && !self.clean_airgapped)
                .then(|| fallback_notice("airgapped"));
            let runtime = (self.seams.clean)(codex_home, mode, situation.airgapped)?;
            Chosen {
                runtime,
                kind: Kind::Clean,
                notice,
            }
        } else {
            choose_runtime(situation, codex_home, &mut self.seams)?
        };
        self.clean_airgapped = chosen.kind == Kind::Clean && situation.airgapped;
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

    /// `true` when the running browser no longer fits `/airgapped` (§5.1, §9.2): the session is
    /// in the user's browser and `/airgapped on` has been turned on since, or the clean browser
    /// was started with the other air-gap setting. The next [`Self::runtime`] then starts the
    /// clean browser with the right layers.
    pub fn airgap_forces_switch(&mut self) -> bool {
        let airgapped = (self.situation)(self.thread.as_deref()).airgapped;
        match self.kind {
            Some(Kind::Attached) if airgapped => {
                self.switch_to_clean = true;
                true
            }
            Some(Kind::Clean) if airgapped != self.clean_airgapped => true,
            _ => false,
        }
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
        clean_airgapped: Vec<bool>,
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
            clean: Box::new(move |_, mode, airgapped| {
                let mut log = for_clean.lock().unwrap();
                log.clean.push(mode);
                log.clean_airgapped.push(airgapped);
                drop(log);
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
    fn airgapped_uses_the_clean_browser_with_its_notice() {
        let (chosen, _) = choose(
            Situation {
                airgapped: true,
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
        let unattended =
            Situation::from_env(env(&[("DISPLAY", ":0")]), false, BrowserSetting::User);
        assert!(!unattended.attended && unattended.screen);
        let headless = Situation::from_env(env(&[]), false, BrowserSetting::User);
        assert!(!headless.screen);
        let _ = channel;
    }

    #[test]
    fn airgapped_sessions_start_the_clean_browser_with_the_air_gap_layers() {
        // Even with `browser = "user"`: the clean browser, the notice, and the layers.
        let log = Arc::new(Mutex::new(Log::default()));
        let mut lazy = LazyBrowserRuntime::new(
            |_| Situation {
                airgapped: true,
                ..client()
            },
            seams(&log, never()),
        );
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.kind(), Some(Kind::Clean));
        assert_eq!(
            lazy.take_notice().as_deref(),
            Some("the agent uses its own clean browser: airgapped; you are not signed in there")
        );
        assert_eq!(log.lock().unwrap().clean_airgapped, [true]);
        assert_eq!(log.lock().unwrap().attaches, 0);
    }

    #[test]
    fn the_user_browser_to_airgapped_switch_starts_the_layers() {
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
        *airgapped.lock().unwrap() = true;
        assert!(lazy.airgap_forces_switch());
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(log.lock().unwrap().clean_airgapped, [true]);
        assert!(lazy.take_notice().unwrap().contains("airgapped"));
    }

    #[test]
    fn a_running_clean_browser_restarts_with_the_layers_when_airgapped_turns_on() {
        let log = Arc::new(Mutex::new(Log::default()));
        let airgapped = Arc::new(Mutex::new(false));
        let live = Arc::clone(&airgapped);
        let mut lazy = LazyBrowserRuntime::new(
            move |_| Situation {
                airgapped: *live.lock().unwrap(),
                setting: BrowserSetting::Clean,
                ..client()
            },
            seams(&log, never()),
        );
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.take_notice(), None);
        assert!(!lazy.airgap_forces_switch(), "nothing changed yet");
        *airgapped.lock().unwrap() = true;
        assert!(lazy.airgap_forces_switch());
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(log.lock().unwrap().clean_airgapped, [false, true]);
        assert!(lazy.take_notice().unwrap().contains("airgapped"));
        assert!(!lazy.airgap_forces_switch(), "already air-gapped");
        // `/airgapped off` again: the layers come off, with no line.
        *airgapped.lock().unwrap() = false;
        assert!(lazy.airgap_forces_switch());
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(log.lock().unwrap().clean_airgapped, [false, true, false]);
        assert_eq!(lazy.take_notice(), None);
    }

    #[test]
    fn the_airgapped_notice_survives_a_closed_browser_and_a_failed_launch() {
        let log = Arc::new(Mutex::new(Log::default()));
        let airgapped = Arc::new(Mutex::new(false));
        let fail_next = Arc::new(Mutex::new(false));
        let live = Arc::clone(&airgapped);
        let mut inner = seams(&log, never());
        let (for_fail, for_log) = (Arc::clone(&fail_next), Arc::clone(&log));
        inner.clean = Box::new(move |_, mode, airgapped| {
            if std::mem::take(&mut *for_fail.lock().unwrap()) {
                return Err(io::Error::other("transient launch failure"));
            }
            let mut log = for_log.lock().unwrap();
            log.clean.push(mode);
            log.clean_airgapped.push(airgapped);
            drop(log);
            Ok(runtime(false))
        });
        let mut lazy = LazyBrowserRuntime::new(
            move |_| Situation {
                airgapped: *live.lock().unwrap(),
                setting: BrowserSetting::Clean,
                ..client()
            },
            inner,
        );
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(lazy.take_notice(), None);
        // `browser_close` ended the browser while `/airgapped` was off; no live browser is asked
        // `airgap_forces_switch`. `/airgapped on` comes, and the next start fails once.
        *airgapped.lock().unwrap() = true;
        *fail_next.lock().unwrap() = true;
        assert!(lazy.runtime(Path::new("/home")).is_err());
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(log.lock().unwrap().clean_airgapped, [false, true]);
        assert!(lazy.take_notice().unwrap().contains("airgapped"));
    }

    #[test]
    fn a_failed_switch_from_the_user_browser_keeps_its_pending_notice() {
        let log = Arc::new(Mutex::new(Log::default()));
        let airgapped = Arc::new(Mutex::new(false));
        let fail_next = Arc::new(Mutex::new(false));
        let live = Arc::clone(&airgapped);
        let mut inner = seams(&log, Box::new(|_| Ok(())));
        let (for_fail, for_log) = (Arc::clone(&fail_next), Arc::clone(&log));
        inner.clean = Box::new(move |_, mode, airgapped| {
            if std::mem::take(&mut *for_fail.lock().unwrap()) {
                return Err(io::Error::other("transient launch failure"));
            }
            let mut log = for_log.lock().unwrap();
            log.clean.push(mode);
            log.clean_airgapped.push(airgapped);
            drop(log);
            Ok(runtime(false))
        });
        let mut lazy = LazyBrowserRuntime::new(
            move |_| Situation {
                airgapped: *live.lock().unwrap(),
                ..client()
            },
            inner,
        );
        lazy.runtime(Path::new("/home")).unwrap();
        *airgapped.lock().unwrap() = true;
        assert!(lazy.airgap_forces_switch());
        *fail_next.lock().unwrap() = true;
        assert!(lazy.runtime(Path::new("/home")).is_err());
        lazy.runtime(Path::new("/home")).unwrap();
        assert!(lazy.take_notice().unwrap().contains("airgapped"));
    }

    #[test]
    fn a_clean_only_choice_follows_airgapped_without_ever_attaching() {
        let log = Arc::new(Mutex::new(Log::default()));
        let airgapped = Arc::new(Mutex::new(false));
        let live = Arc::clone(&airgapped);
        let mut lazy = LazyBrowserRuntime::clean_only(
            move |_| Situation {
                airgapped: *live.lock().unwrap(),
                ..client()
            },
            seams(&log, never()),
        );
        assert!(!lazy.airgapped_now());
        lazy.runtime(Path::new("/home")).unwrap();
        *airgapped.lock().unwrap() = true;
        assert!(lazy.airgapped_now());
        assert!(lazy.airgap_forces_switch());
        lazy.runtime(Path::new("/home")).unwrap();
        assert_eq!(log.lock().unwrap().clean_airgapped, [false, true]);
        assert_eq!(log.lock().unwrap().attaches, 0);
    }
}
