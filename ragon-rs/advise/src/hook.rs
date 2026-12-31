//! `ragon advise --hook <event>`: the gate, the packet, one bounded call, the answer as hook output.
//! A failed consult lets the turn continue and reports a specific reason when one is available.
use crate::client::{self, CallError, Endpoint, Probe};
use crate::gate::{self, Consult};
use crate::packet::{self, Inputs};
use crate::related::{Shown, related, section_names};
use crate::rollout::{self, Item};
use crate::schema::{self, Answer, Verdict};
use crate::store::Store;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, BufReader, self, Read};
use std::hash::{BuildHasher, RandomState};
use std::path::{Path, PathBuf};
use std::process::ChildStdout;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, mpsc};
use std::time::{Duration, Instant, SystemTime};

const TIME_LIMIT: Duration = Duration::from_secs(90);
/// With the time limit on: how long a model that is loaded for each question may take to load, from the
/// question. The time to answer starts once it has loaded (#4844).
const LOAD_LIMIT: Duration = Duration::from_secs(180);
/// How often a front that loads for a question is asked how far it is.
const LOAD_POLL: Duration = Duration::from_millis(200);
const LOADING: &str = "The advisor is loading its model";
/// How long the start of a session waits for git, for all it asks together.
const START_LIMIT: Duration = Duration::from_secs(2);
const DISCOVERY_RETRY_MS: u64 = 10_000;
const NO_ANSWER: &str = "The advisor did not answer. Continuing without advice.";
/// The same for a chain of Macs, which is down as soon as one of its machines is.
const CHAIN_LOST: &str = "The advisor did not answer, so this session goes on without advice.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    PostToolUse,
    Stop,
    SessionStart,
    UserPromptSubmit,
}

impl Event {
    pub fn parse(name: &str) -> Option<Event> {
        match name.to_lowercase().replace(['-', '_'], "").as_str() {
            "posttooluse" => Some(Event::PostToolUse),
            "stop" => Some(Event::Stop),
            "sessionstart" => Some(Event::SessionStart),
            "userpromptsubmit" => Some(Event::UserPromptSubmit),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Off,
    Verdict,
    Auto,
}

#[derive(Debug, Clone)]
pub struct Env {
    /// The advisor's folder: state, session logs, `calls.jsonl`, the skip file.
    pub home: PathBuf,
    /// `ragon-admin advisor setup` ran, its pairing binding verifies, and the session was handed what
    /// it recorded. Without it nothing is consulted, whatever the variables say. `Env::new` is true
    /// (callers that build an `Env` by hand mean to consult); `from_process` reads the state.
    pub set_up: bool,
    pub url: Option<String>,
    pub token: Option<String>,
    /// The paired node's pinned CA (a PEM file the launcher exports); an `https` address is called
    /// only with it, and trusts nothing else.
    pub ca_file: Option<PathBuf>,
    /// The id of the paired node `ca_file` is the pin of; the launcher sets the two together.
    pub node: Option<String>,
    pub level: Level,
    /// Air-gap is `on` for this session (the launcher resolves it): the request goes to the paired
    /// local node only, never to an address that is merely reachable (AD1 F3).
    pub airgap: bool,
    /// The address is a paired node's: the launcher took it from the paired list (the node channel's
    /// pinned identity), not from an advertisement or a hand-set variable.
    pub paired: bool,
    /// The address is the gate of the cluster's primary, which asks the cluster's advisor (FRONTDOOR
    /// R34). The launcher has then filled in the address, the token, the CA and the id already.
    pub door: bool,
    /// The wait limit: 3 minutes interactive, 20 minutes for a background task (rulings 76, 77).
    pub wait: Duration,
    pub(crate) deadline: Option<Instant>,
    /// The longest a load may take under the time limit: [`LOAD_LIMIT`].
    pub load_limit: Duration,
    load: Arc<Load>,
    /// When a hook's wait limit ends, with or without the time limit: git, the probe and the answer share it.
    collect_by: Option<Instant>,
    /// The advisor is the chain of Macs: a consult that fails is always said (`Setup::chain`).
    chain: bool,
    /// How long to wait behind another consult before skipping.
    pub queue_wait: Duration,
    pub probe_timeout: Duration,
    /// Created or written again when the user presses the skip key. Only a write after the hook
    /// started is a skip of this consult.
    pub skip_file: PathBuf,
    /// `skip_file` is the folder's shared one: a hook waits for its own session's beside it.
    skip_by_session: bool,
    /// The skip file's time as the hook started (`Some(None)`: there was none); `None`: not looked yet.
    skip_before: Option<Option<SystemTime>>,
    pub cap_chars: usize,
    pub short_context: bool,
    effort_rule: bool,
    pub stream: bool,
    /// Whether a session is told of every question that got no answer. So it is on Windows, where the
    /// halves are two people's desktops and one that is off or restarts is an ordinary day.
    pub says_failures: bool,
}

pub fn advisor_home(var: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    var("RAGON_ADVISOR_HOME").map(PathBuf::from).unwrap_or_else(|| {
        let home = || ragon_airgapped::home_of(&|name| var(name).map(Into::into));
        let codex = var("CODEX_HOME").map(PathBuf::from).or_else(|| home().map(|home| home.join(".codex")));
        codex.unwrap_or_else(|| PathBuf::from(".codex")).join("advisor")
    })
}

impl Env {
    pub fn new(home: &Path) -> Env {
        Env {
            home: home.to_path_buf(),
            set_up: true,
            url: None,
            token: None,
            ca_file: None,
            node: None,
            level: Level::Auto,
            airgap: false,
            paired: false,
            door: false,
            wait: Duration::from_secs(180),
            deadline: None,
            load_limit: LOAD_LIMIT,
            load: Arc::default(),
            collect_by: None,
            chain: false,
            queue_wait: Duration::from_secs(60),
            probe_timeout: Duration::from_secs(2),
            skip_file: home.join("skip"),
            skip_by_session: false,
            skip_before: None,
            cap_chars: packet::DEFAULT_CAP_CHARS,
            short_context: false,
            effort_rule: false,
            stream: false,
            says_failures: false,
        }
    }

    pub fn set_short_context(&mut self, settings: &toml::Table) {
        self.short_context = settings.get("features")
            .and_then(|features| features.get("advisor_short_context"))
            .and_then(toml::Value::as_bool)
            .unwrap_or(false);
    }

    pub fn set_effort_rule(&mut self, settings: &toml::Table) {
        self.effort_rule = settings.get("features")
            .and_then(|features| features.get("advisor_effort_rule"))
            .and_then(toml::Value::as_bool)
            .unwrap_or(false);
    }

    pub fn from_process() -> Env {
        let setup = crate::setup::state_dir().map(|dir| crate::setup::read(&dir));
        Env::from_vars(setup, &|name: &str| std::env::var(name).ok())
    }

    /// The environment from the verified setup state and a variable lookup. The advisor is set up
    /// only when the state is installed and its pairing binding verifies and the address, the CA and
    /// the pairing's identity handed to the session are the recorded ones; the address, the CA
    /// and `paired` the consult uses come from the launcher's one trusted record, never from the
    /// variables.
    pub fn from_vars(setup: Option<crate::setup::Setup>, lookup: &dyn Fn(&str) -> Option<String>) -> Env {
        let var = |name: &str| lookup(name).filter(|v| !v.is_empty());
        let home = advisor_home(&var);
        let mut env = Env::new(&home);
        env.url = var("RAGON_ADVISOR_URL");
        env.token = var("RAGON_ADVISOR_TOKEN");
        // `paired` and `ca_file` are never read from the environment: the launcher derives them,
        // with the address, from one trusted record (src/advise.rs; AD1 F3). The CA variable is only
        // compared here with the recorded one, never used as the CA.
        let handed_ca = var("RAGON_ADVISOR_CA").map(PathBuf::from);
        let handed_pair = var("RAGON_ADVISOR_PAIR");
        env.chain = setup.as_ref().is_some_and(|s| s.chain);
        env.set_up = setup.is_some_and(|s| {
            let recorded_ca = (!s.ca_file.is_empty()).then(|| PathBuf::from(&s.ca_file));
            s.installed && s.pair.is_some() && handed_pair == s.pair && env.url.as_deref() == Some(s.url.as_str()) && handed_ca == recorded_ca
        });
        env.says_failures = cfg!(windows) && env.set_up;
        env.level = crate::resolve::parse_level(var("RAGON_ADVISOR_LEVEL").as_deref());
        // The standalone automation and both Night Shift launch paths set the class on
        // their children. A background model request alone does not make this a background task.
        if var("DREAMFERENCE_RAGON_CLASS").as_deref() == Some("background")
            && (var("RAGON_NIGHT_RUN").as_deref() == Some("1") || var("RAGON_AUTOMATION_ID").is_some())
        {
            env.wait = Duration::from_secs(20 * 60);
        }
        let millis = |name: &str| var(name).and_then(|v| v.parse::<u64>().ok()).map(Duration::from_millis);
        env.wait = millis("RAGON_ADVISOR_WAIT_MS").unwrap_or(env.wait);
        env.queue_wait = millis("RAGON_ADVISOR_QUEUE_WAIT_MS").unwrap_or(env.queue_wait);
        env.skip_file = skip_file(lookup);
        env.skip_by_session = var("RAGON_ADVISOR_SKIP_FILE").is_none();
        env.note_old_skip();
        env
    }

    fn skip_time(&self) -> Option<SystemTime> {
        std::fs::metadata(&self.skip_file).and_then(|meta| meta.modified()).ok()
    }

    /// Remembers a skip file left from before this hook. It is not removed here: the hook runs after
    /// every tool call, and the file may be the skip of another hook that is waiting now.
    fn note_old_skip(&mut self) {
        if self.skip_before.is_none() {
            self.skip_before = Some(self.skip_time());
        }
    }

    /// Whether the user pressed the skip key since the hook started. Compares the file's time with
    /// its own earlier one, never with the clock, which can run ahead of file times.
    pub(crate) fn skip_pressed(&self) -> bool {
        self.skip_time().is_some_and(|time| self.skip_before != Some(Some(time)))
    }

    /// Whether the user skipped this consult. Only then is the skip file removed: one from before this
    /// hook may be the skip of another hook that is waiting now. One that nobody takes ends no later
    /// consult, as each hook notes it at its start; the next press writes the same file again.
    fn take_skip(&self) -> bool {
        let pressed = self.skip_pressed();
        if pressed {
            let _ = std::fs::remove_file(&self.skip_file);
        }
        pressed
    }

    /// Account for discovery and setup in the same budget as the network call.
    pub fn set_time_limit(&mut self, settings: &toml::Table, started: Instant) {
        let enabled = settings.get("features").and_then(|f| f.get("advisor_time_limit")).and_then(toml::Value::as_bool) == Some(true);
        self.deadline = enabled.then(|| started + self.wait.min(TIME_LIMIT));
        self.load = Arc::new(Load { began: Some(started), ..Load::default() });
        // Inside the hook's own timeout, which would end it with nothing said.
        self.collect_by = Some(self.deadline.unwrap_or(started + self.wait));
    }

    /// When a hook's wait limit ends, and git with it. `None` before the hook's start is known.
    pub fn collect_by(&self) -> Option<Instant> {
        self.collect_by
    }

    /// `deadline`, or what stands in its place once the front has said that it loads.
    pub(crate) fn until(&self, deadline: Instant) -> Instant {
        self.load.until.lock().unwrap_or_else(PoisonError::into_inner).unwrap_or(deadline)
    }

    pub(crate) fn consult_id(&self) -> Option<&str> {
        self.load.consult.get().map(String::as_str)
    }

    /// When the time limit ends, as far as it is known now.
    pub(crate) fn time_limit(&self) -> Option<Instant> {
        self.deadline.map(|deadline| self.until(deadline))
    }

    /// Says once, when the front has said so, that the model is loading.
    pub(crate) fn say_loading(&self, display: &mut impl FnMut(&str) -> io::Result<()>) {
        if self.load.unsaid.load(Ordering::Relaxed)
            && display(&format!("{LOADING} (at most {} s).\n", self.load_limit.as_secs())).is_ok()
        {
            self.load.unsaid.store(false, Ordering::Relaxed);
        }
    }

    fn wait_limit(&self) -> Duration {
        if self.deadline.is_some() { self.wait.min(TIME_LIMIT) } else { self.wait }
    }

    /// The hook's `timeout_sec`: the wait limit plus the probe and the slack of ADV-T1.
    pub fn hook_timeout_secs(&self) -> u64 {
        // A load has a limit of its own in front of the time to answer.
        let load = if self.deadline.is_some() { self.load_limit } else { Duration::ZERO };
        (load + self.wait_limit()).as_secs() + 30
    }
}

/// The skip file of a question asked by hand in this environment, and the name that the sessions' own
/// skip files begin with ([`session_skip_file`]).
pub fn skip_file(lookup: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    let var = |name: &str| lookup(name).filter(|v| !v.is_empty());
    var("RAGON_ADVISOR_SKIP_FILE").map(PathBuf::from).unwrap_or_else(|| advisor_home(&var).join("skip"))
}

/// The skip file of one session, or of one agent it started: sessions share the advisor's folder, and a
/// skip ends only the wait of the one whose user pressed the key (#4751). The hook that waits and the key
/// both take it from here.
pub fn session_skip_file(shared: &Path, session: &str) -> PathBuf {
    let mut name = shared.file_name().unwrap_or_default().to_os_string();
    name.push("-");
    name.push(crate::store::safe(session));
    shared.with_file_name(name)
}

/// The user's skip: creates the skip file, or writes it again when it is there. It is never empty: a write of
/// nothing need not change the file's time. Two presses within one step of the file system's clock leave the same
/// time, and a hook that noted the first does not see the second.
pub fn press_skip(file: &Path) -> std::io::Result<()> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(file, "skip\n")
}

/// Whether a text shown during a question is the loading line, which belongs to no answer.
pub fn is_loading_notice(text: &str) -> bool {
    text.starts_with(LOADING)
}

/// What a front that loads its model for each question has said of the question in progress.
#[derive(Debug, Default)]
struct Load {
    /// When the time limit's clock started.
    began: Option<Instant>,
    /// Opaque correlation ID used only with fronts that support scoped load status.
    consult: OnceLock<String>,
    /// In place of the time limit's deadline.
    until: Mutex<Option<Instant>>,
    /// The loading line has yet to be shown.
    unsaid: AtomicBool,
}

impl Load {
    fn set_until(&self, until: Instant) {
        *self.until.lock().unwrap_or_else(PoisonError::into_inner) = Some(until);
    }
}

/// Asks the front how far its load is until it has loaded or the question has ended: while it loads the
/// wait ends at the load limit, and once it has loaded the time to answer starts.
fn watch_load(load: Arc<Load>, ep: Endpoint, probe_timeout: Duration, load_limit: Duration, answer: Duration, ended: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let Some(consult) = load.consult.get() else { return };
        let mut loading = false;
        while !ended.load(Ordering::Relaxed) {
            match client::probe_load(&ep, probe_timeout, consult).as_deref() {
                Some("loading") if !loading => {
                    loading = true;
                    load.set_until(load.began.unwrap_or_else(Instant::now) + load_limit);
                    load.unsaid.store(true, Ordering::Relaxed);
                }
                Some("loaded") => {
                    load.set_until(Instant::now() + answer);
                    return;
                }
                _ => {}
            }
            std::thread::sleep(LOAD_POLL);
        }
    });
}

/// Ends the watch of a load with the question.
struct Ends(Arc<AtomicBool>);

impl Drop for Ends {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// How a consult ended when it gave no answer.
#[derive(Debug)]
struct Ended {
    outcome: &'static str,
    reason: String,
    user_skipped: bool,
    /// This failure has a specific, user-facing explanation.
    show_reason: bool,
    /// Git took the whole wait limit: the advisor was never asked, which is said also without the time limit.
    in_git: bool,
}

impl Ended {
    fn notice(&self, env: &Env) -> Option<&str> {
        if self.show_reason {
            return Some(&self.reason);
        }
        if env.chain {
            return (!self.user_skipped).then_some(CHAIN_LOST);
        }
        if self.in_git {
            return Some(NO_ANSWER);
        }
        // Words may already be on the screen: their end is said also without the time limit.
        if env.stream && env.deadline.is_none() && self.outcome != "skipped" {
            return Some(crate::stream::NO_ANSWER);
        }
        (env.deadline.is_some() && !self.user_skipped).then_some(NO_ANSWER)
    }
}

fn incomplete_reasoning() -> Ended {
    Ended { show_reason: true, ..ended("error", "The advisor was still reasoning when its response ended.") }
}

fn ended(outcome: &'static str, reason: impl Into<String>) -> Ended {
    Ended { outcome, reason: reason.into(), user_skipped: false, show_reason: false, in_git: false }
}

fn skipped_by_user() -> Ended {
    Ended { user_skipped: true, ..ended("skipped", "skipped by the user") }
}

/// Wait for a validated answer or a skip, including during the readiness probe.
fn consult(
    env: &Env,
    system: &'static str,
    user: Option<String>,
    effort: &'static str,
    display: &mut impl FnMut(&str) -> io::Result<()>,
) -> Result<Answer, Ended> {
    if !env.set_up {
        return Err(ended("skipped", "advisor is not set up"));
    }
    let mut user_text = user.ok_or_else(|| Ended { show_reason: true, ..ended("skipped", "advisor packet exceeds the size limit") })?;
    let url = env.url.as_deref().ok_or_else(|| ended("skipped", "no advisor node"))?;
    if env.airgap && !env.paired {
        return Err(ended("skipped", "air-gap is on: only the paired local node is consulted"));
    }
    let mut endpoint: Endpoint = client::parse_url(url, env.token.clone()).ok_or_else(|| ended("skipped", "advisor address is not an http(s) node address"))?;
    let local = |at: &Endpoint| if env.door { crate::lan::is_local_gate(&at.host, at.port) } else { crate::lan::is_local(&at.host) };
    if env.airgap && !local(&endpoint) {
        return Err(ended("skipped", "air-gap is on: the paired advisor address is outside the local network"));
    }
    endpoint.ca_pem = env.ca_file.as_ref().and_then(|path| std::fs::read_to_string(path).ok());
    endpoint.node = env.node.clone();
    if env.door {
        endpoint.base = client::DOOR;
    }
    if let Err(why) = client::check(&endpoint) {
        return Err(ended("skipped", why));
    }
    // Git, the node search and the ledger may have taken seconds: a skip pressed meanwhile counts.
    if env.take_skip() {
        return Err(skipped_by_user());
    }
    let limit = env.deadline;
    let ends = Ends(Arc::default());
    let (load, load_limit, answer_limit) = (env.load.clone(), env.load_limit, env.wait.min(TIME_LIMIT));
    let (watched, watch_over) = (load.clone(), ends.0.clone());
    // The request's own limit: with a front that loads for a question, the longest both may take.
    let remaining = move || match limit.map(|end| match load.began.filter(|_| load.consult.get().is_some()) {
        Some(began) => end.max(began + load_limit + answer_limit),
        None => end,
    }) {
        Some(end) => end.checked_duration_since(Instant::now()).filter(|t| !t.is_zero()).map(Some)
            .ok_or_else(|| ended("timeout", "advisor wait limit reached")),
        None => Ok(None),
    };
    let timeout = env.probe_timeout.min(remaining()?.unwrap_or(env.probe_timeout));
    let (probe, reported) = client::consult_probe(&endpoint, timeout, || env.skip_pressed()).ok_or_else(skipped_by_user)?;
    if env.skip_pressed() {
        return Err(skipped_by_user());
    }
    remaining()?;
    let model = match probe {
        Probe::Ready(model) => {
            if limit.is_some() && reported {
                watched.consult.get_or_init(|| format!("{:016x}", RandomState::new().hash_one(())));
                watch_load(watched, endpoint.clone(), timeout, load_limit, answer_limit, watch_over);
            }
            model
        },
        Probe::NotReady(state) => return Err(ended("skipped", format!("advisor model not ready ({state})"))),
        Probe::Down(why) => return Err(ended("skipped", format!("advisor not answering the probe: {why}"))),
    };
    // What the hook collected before took its part of the wait. A by-hand question's wait starts here.
    let deadline = limit.or(env.collect_by).unwrap_or_else(|| Instant::now() + env.wait);
    if env.stream {
        let result = crate::stream::consult(&endpoint, &model, &user_text, effort, env, deadline, display);
        return result.map_err(|error| match error {
            crate::stream::Error::IncompleteReasoning => incomplete_reasoning(),
            crate::stream::Error::Cancelled => skipped_by_user(),
            crate::stream::Error::Busy => ended("skipped", "advisor busy: queue wait limit reached"),
            crate::stream::Error::Invalid { content, .. } => ended("invalid", format!("invalid answer after one retry: {content}")),
            crate::stream::Error::Unavailable(why) => ended("error", format!("engine error: {why}")),
            crate::stream::Error::Failed => ended("error", crate::stream::NO_ANSWER),
            crate::stream::Error::Timeout => ended("timeout", crate::stream::NO_ANSWER),
        });
    }
    let (tx, rx) = mpsc::channel();
    let request_load = env.load.clone();
    let queue_wait = env.queue_wait;
    let short_context = env.short_context;
    let mut work = move || {
        let poll = (queue_wait / 10).clamp(Duration::from_millis(10), Duration::from_secs(1));
        let queue_deadline = Instant::now() + queue_wait;
        let mut retry = false;
        loop {
            let content = match client::complete_with_timeout(&endpoint, &model, system, &user_text, 700, effort, remaining()?, request_load.consult.get().map(String::as_str)) {
                Ok(content) => content,
                Err(CallError::IncompleteReasoning) => return Err(incomplete_reasoning()),
                Err(CallError::Busy) if limit.is_some() => return Err(ended("skipped", "advisor busy")),
                Err(CallError::Busy) if Instant::now() < queue_deadline => {
                    std::thread::sleep(poll);
                    continue;
                }
                Err(CallError::Busy) => return Err(ended("skipped", "advisor busy: queue wait limit reached")),
                Err(CallError::Failed(why)) => return Err(ended("error", format!("engine error: {why}"))),
            };
            match schema::parse(&content) {
                Ok(answer) => return Ok(answer),
                Err(_) if retry => return Err(ended("invalid", format!("invalid answer after one retry: {content}"))),
                Err(why) => {
                    if short_context {
                        user_text.push_str(packet::SHORT_RETRY);
                    } else {
                        user_text.push_str(&format!("\n\nYour last answer was invalid ({why}). Reply with the JSON object only."));
                    }
                    retry = true;
                }
            }
        }
    };
    std::thread::spawn(move || { let _ = tx.send(work()); });
    wait_for_answer(deadline, env, Instant::now, |wait| {
        env.say_loading(display);
        rx.recv_timeout(wait)
    })
}

fn wait_for_answer<T>(
    deadline: Instant,
    env: &Env,
    now: impl Fn() -> Instant,
    mut receive: impl FnMut(Duration) -> Result<Result<T, Ended>, mpsc::RecvTimeoutError>,
) -> Result<T, Ended> {
    let timeout = || ended("timeout", format!("no answer within the wait limit of {} s", env.wait_limit().as_secs()));
    loop {
        let poll = Duration::from_millis(25);
        let wait = if env.deadline.is_some() {
            let left = env.until(deadline).saturating_duration_since(now());
            if left.is_zero() {
                return Err(timeout());
            }
            poll.min(left)
        } else {
            poll
        };
        match receive(wait) {
            Ok(_) if env.deadline.is_some() && now() >= env.until(deadline) => return Err(timeout()),
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(ended("error", "consult worker ended without an answer")),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if env.skip_pressed() {
            return Err(skipped_by_user());
        }
        if now() >= env.until(deadline) {
            return Err(timeout());
        }
    }
}

/// The commit a session starts from; empty when git did not say within 30 s or by `deadline`.
fn git_head(cwd: &Path, deadline: Option<Instant>) -> String {
    let limit = deadline.map_or(git_limit(None), |by| by.min(git_limit(None)));
    git_output(cwd, &["rev-parse", "HEAD"], Some(limit)).map(|o| String::from_utf8_lossy(&o).trim().to_string()).unwrap_or_default()
}

/// Asks with the packet of the environment's kind. An answer comes with the packet it was given for.
fn consult_packet(
    env: &Env,
    items: &[Item],
    question: &str,
    full: impl FnOnce() -> Option<packet::Packet>,
    display: &mut impl FnMut(&str) -> io::Result<()>,
) -> (Result<(Answer, Vec<String>), Ended>, u128) {
    let (system, user) = if env.short_context {
        let system = if env.stream { crate::stream::PROMPT } else { packet::SHORT_SYSTEM_PROMPT };
        match packet::short_packet(system, items, question) {
            Ok(user) => (system, Some(user)),
            Err(why) => return (Err(ended("skipped", why)), 0),
        }
    } else {
        (packet::SYSTEM_PROMPT, full())
    };
    let started = Instant::now();
    let (user, excerpts) = user.map(|packet| (Some(packet.text), packet.excerpts)).unwrap_or_default();
    let mut result = consult(env, system, user, gate::reasoning_effort(env.effort_rule, question), display).map(|answer| (answer, excerpts));
    // A skip counts whatever came of the question, also one pressed just before its last reply.
    if env.take_skip() {
        result = Err(skipped_by_user());
    }
    (result, started.elapsed().as_millis())
}

#[derive(Default)]
struct Diff {
    text: String,
    /// Files in the selected sections, including those clipped from the packet text.
    shown_files: HashSet<String>,
    hash: String,
    /// The time limit ended before git did: there is no diff, not an empty one.
    late: bool,
    /// The diff names a submodule. Git says only that one is changed, so another edit in it may not show.
    submodule: bool,
    untracked: bool,
    tracked_only: bool,
    files: BTreeMap<String, String>,
}

/// How git shows a submodule in a diff, after the `+` or `-`.
const SUBMODULE_LINE: &[u8] = b"Subproject commit ";

#[derive(Default)]
struct TextEnds {
    head: String,
    tail: VecDeque<char>,
    chars: usize,
}

impl TextEnds {
    fn push(&mut self, text: &str) {
        let half = packet::DIFF_CAP_CHARS / 2;
        for ch in text.chars() {
            if self.chars < half {
                self.head.push(ch);
            } else {
                if self.tail.len() == half {
                    self.tail.pop_front();
                }
                self.tail.push_back(ch);
            }
            self.chars += 1;
        }
    }

    fn finish(mut self) -> String {
        if self.chars > packet::DIFF_CAP_CHARS {
            self.head.push_str(&packet::cut_marker(self.chars - packet::DIFF_CAP_CHARS));
        }
        self.head.extend(self.tail);
        self.head
    }
}

/// Keep just the two ends of the diff. Hash the whole decoded stream so changes in the omitted
/// middle still trigger a verdict and existing gate fingerprints remain valid.
fn capture_diff(mut reader: impl Read) -> io::Result<Diff> {
    let mut ends = TextEnds::default();
    // How much of the line was read, and whether it still reads like a submodule's.
    let (mut column, mut matching, mut submodule) = (0, true, false);
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut buf = [0; 8192];
    let mut pending = 0;
    loop {
        let read = match reader.read(&mut buf[pending..]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        let bytes = &buf[..pending + read];
        pending = 0;
        let mut chunks = bytes.utf8_chunks().peekable();
        while let Some(chunk) = chunks.next() {
            let invalid = chunk.invalid();
            let replacement = if invalid.is_empty() {
                ""
            } else if read != 0 && chunks.peek().is_none() && std::str::from_utf8(invalid).unwrap_err().error_len().is_none() {
                // Only an incomplete final code point can carry over to the next read.
                pending = invalid.len();
                ""
            } else {
                "\u{fffd}"
            };
            for text in [chunk.valid(), replacement] {
                for byte in text.bytes() {
                    hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
                }
                ends.push(text);
                for ch in text.chars() {
                    if ch == '\n' {
                        (column, matching) = (0, true);
                        continue;
                    }
                    // The first character of a line only says whether the line is new.
                    if matching && column > 0 {
                        matching = SUBMODULE_LINE.get(column - 1).is_some_and(|byte| char::from(*byte) == ch);
                        submodule |= matching && column == SUBMODULE_LINE.len();
                    }
                    column += 1;
                }
            }
        }
        if read == 0 {
            break;
        }
        let end = bytes.len();
        buf.copy_within(end - pending..end, 0);
    }
    Ok(Diff { text: ends.finish(), hash: format!("{hash:016x}"), submodule, ..Diff::default() })
}

/// What git prints in `cwd`, for the parts of a consult that are collected before it asks: `None`
/// when git failed or did not end by `deadline` (after 30 s without one).
///
/// The hooks run outside the sandbox in a checkout whose config the agent can write, so git goes
/// through `ragon_safegit`, which starts none of the programs that config names.
pub fn git_output(cwd: &Path, args: &[&str], deadline: Option<Instant>) -> Option<Vec<u8>> {
    let whole = |mut output: ChildStdout| {
        let mut bytes = Vec::new();
        output.read_to_end(&mut bytes).map(|_| bytes)
    };
    ragon_safegit::read_by(cwd, args, git_limit(deadline), whole).ok().flatten()
}

fn git_limit(deadline: Option<Instant>) -> Instant {
    deadline.unwrap_or_else(|| Instant::now() + ragon_safegit::DEFAULT_TIMEOUT)
}

/// A streaming reader for one Git patch. A long source line may span many reads.
struct Sections<R> {
    input: R,
    pending: Vec<u8>,
    start_of_line: bool,
}

impl<R: BufRead> Sections<R> {
    fn next_chunk(&mut self, line: &mut Vec<u8>) -> io::Result<bool> {
        line.clear();
        let boundary = self.start_of_line;
        self.input.by_ref().take(8192).read_until(b'\n', line)?;
        self.start_of_line = line.last() == Some(&b'\n');
        Ok(boundary && line.starts_with(b"diff --git "))
    }
}

fn collect_sections(input: impl Read, before: Option<&BTreeMap<String, String>>) -> io::Result<Diff> {
    let mut sections = Sections { input: BufReader::new(input), pending: Vec::new(), start_of_line: true };
    let mut result = Diff::default();
    let mut text = TextEnds::default();
    let mut key = Vec::new();
    sections.next_chunk(&mut key)?;
    while !key.is_empty() {
        let line_header = String::from_utf8_lossy(&key);
        let header = line_header.trim_end().to_owned();
        let mut line = Vec::new();
        let section = capture_diff(key.as_slice().chain(SectionBody { sections: &mut sections, line: &mut line, next: 0 }))?;
        if before.and_then(|before| before.get(&header)) != Some(&section.hash) || section.submodule {
            text.push(&section.text);
            section_names(line_header.trim_end_matches('\n'), &mut result.shown_files);
        }
        result.submodule |= section.submodule;
        result.files.insert(header, section.hash);
        key = std::mem::take(&mut sections.pending);
    }
    result.text = text.finish();
    Ok(result)
}

struct SectionBody<'a, R> {
    sections: &'a mut Sections<R>,
    line: &'a mut Vec<u8>,
    next: usize,
}

impl<R: BufRead> Read for SectionBody<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.sections.pending.is_empty() || buf.is_empty() {
            return Ok(0);
        }
        if self.next == self.line.len() {
            self.next = 0;
            if self.sections.next_chunk(self.line)? {
                self.sections.pending = std::mem::take(self.line);
                return Ok(0);
            }
        }
        let count = buf.len().min(self.line.len() - self.next);
        buf[..count].copy_from_slice(&self.line[self.next..self.next + count]);
        self.next += count;
        Ok(count)
    }
}

fn git_diff(
    cwd: &Path,
    head: &str,
    deadline: Option<Instant>,
    private: &[&Path],
    before: Option<&BTreeMap<String, String>>,
    untracked_since: Option<&str>,
) -> Diff {
    let result = collect_tree(cwd, head, git_limit(deadline), private, before, untracked_since);
    match result {
        Ok(diff) => diff,
        Err(error) => Diff { late: error.kind() == io::ErrorKind::TimedOut, ..Diff::default() },
    }
}

fn collect_tree(
    cwd: &Path,
    head: &str,
    deadline: Instant,
    private: &[&Path],
    before: Option<&BTreeMap<String, String>>,
    untracked_since: Option<&str>,
) -> io::Result<Diff> {
    let mut args = vec!["diff", "--no-renames", "--no-color", "--full-index"];
    if !head.is_empty() {
        args.push(head);
    }
    let baseline = before.cloned();
    let mut diff = ragon_safegit::read_by(cwd, &args, deadline, move |output| collect_sections(output, baseline.as_ref()))?
        .unwrap_or_default();
    let mut text = TextEnds::default();
    text.push(&diff.text);
    let since = untracked_since.and_then(|time| time.get(..19)).map(str::to_owned);
    if let Some(up) = git_output(cwd, &["rev-parse", "--show-cdup"], Some(deadline)) {
        let root = cwd.join(String::from_utf8_lossy(&up).trim_end_matches(['\r', '\n'])).canonicalize()?;
        let read_root = root.clone();
        let private: Vec<_> = private.iter().filter_map(|path| path.canonicalize().ok()).collect();
        let baseline = before.cloned();
        let collect = move |output| {
            let mut found = Diff::default();
            let mut text = TextEnds::default();
            crate::untracked::read(&read_root, &private, deadline, output, |path| {
                since.as_deref().is_none_or(|began| recent(path, began))
            }, |name, fingerprint, contents| {
                let header = format!("New file {name}");
                if baseline.as_ref().and_then(|before| before.get(&header)).is_none_or(|old| old != fingerprint) {
                    text.push(&format!("\n{header}\n{contents}"));
                    section_names(&header, &mut found.shown_files);
                    found.untracked = true;
                }
                found.files.insert(header, fingerprint.to_owned());
                Ok(())
            })?;
            found.text = text.finish();
            Ok(found)
        };
        // Query at the root rather than limiting discovery to a subdirectory.
        match ragon_safegit::read_by(&root, &["ls-files", "--others", "--exclude-standard", "-z"], deadline, collect) {
            Ok(Some(found)) => {
                text.push(&found.text);
                diff.untracked = found.untracked;
                diff.shown_files.extend(found.shown_files);
                diff.files.extend(found.files);
            }
            Err(error) if error.kind() == io::ErrorKind::TimedOut => diff.tracked_only = true,
            Err(error) => return Err(error),
            Ok(None) => diff.tracked_only = true,
        }
    } else {
        diff.tracked_only = true;
    }
    diff.late = diff.tracked_only && Instant::now() >= deadline;
    diff.hash = tree_hash(&diff.files);
    if let Some(before) = before {
        for header in before.keys().filter(|header| !diff.files.contains_key(*header)) {
            section_names(header, &mut diff.shown_files);
            text.push(&format!("\n{header}\n[change reverted since the turn began]\n"));
        }
    }
    diff.text = text.finish();
    Ok(diff)
}

fn tree_hash(files: &BTreeMap<String, String>) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for (header, fingerprint) in files {
        hash.update(header.as_bytes());
        hash.update(fingerprint.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

/// Remember the changes already present. The prompt hook handles successive turns, including
/// those in a resumed session. SessionStart remains the fallback for launches with only that hook.
fn remember_start(event: Event, data: &Value, session: &str, cwd: &Path, store: &Store, limit: Option<Instant>, private: &[&Path]) {
    if data["agent_id"].is_string() {
        return;
    }
    let turn = data["turn_id"].as_str().filter(|turn| !turn.is_empty());
    let by = Instant::now() + START_LIMIT;
    let by = limit.map_or(by, |limit| limit.min(by));
    let state = match event {
        Event::SessionStart if matches!(data["source"].as_str(), Some("startup" | "clear")) && store.is_new(session) => None,
        Event::UserPromptSubmit if turn.is_some() => {
            let Ok(state) = store.begin(session, || git_head(cwd, Some(by))) else { return };
            if state.tree_turn.as_deref() == turn {
                return;
            }
            Some(state)
        }
        _ => return,
    };
    let head = state.map_or_else(|| git_head(cwd, Some(by)), |state| state.head);
    let found = git_diff(cwd, &head, Some(by), private, None, None);
    if head.is_empty() && found.hash.is_empty() {
        return;
    }
    store.update(session, &head, |saved| {
        if saved.head == head && (turn.is_some() || saved.diff_hash.is_empty()) {
            if saved.tree_turn.is_none() {
                saved.tracked_only = found.tracked_only;
                saved.tree_start = (!found.late || found.tracked_only).then_some(found.files);
                saved.diff_hash = if found.late || found.submodule || found.tracked_only { String::new() } else { found.hash };
            } else if let Some(stopped) = saved.tree_stop.take()
                && !found.late
                && let Some(inherited) = saved.tree_start.as_mut()
            {
                // Only edits between Stop and the next prompt are newly inherited.
                inherited.retain(|key, _| !stopped.contains_key(key) || found.files.contains_key(key));
                for (key, value) in &found.files {
                    if stopped.get(key) != Some(value) {
                        inherited.insert(key.clone(), value.clone());
                    }
                }
                if tree_hash(&stopped) == saved.diff_hash {
                    saved.diff_hash = found.hash;
                }
            }
            saved.tree_turn = turn.map(str::to_owned);
        }
    });
}

/// Whether a file that differs from `head` was written since the session began. What git or the file's
/// times do not say counts as written.
fn written_since(began: Option<&str>, cwd: &Path, head: &str, deadline: Option<Instant>) -> bool {
    // To the second: a file's time can be a little behind the clock that named the session's start.
    let Some(began) = began.and_then(|time| time.get(..19)) else { return true };
    let args: Vec<&str> = ["diff", "--name-only", "-z", head].into_iter().filter(|arg| !arg.is_empty()).collect();
    let up = git_output(cwd, &["rev-parse", "--show-cdup"], deadline);
    let (Some(up), Some(names)) = (up, git_output(cwd, &args, deadline)) else { return true };
    let top = cwd.join(String::from_utf8_lossy(&up).trim());
    names.split(|byte| *byte == 0).filter(|name| !name.is_empty()).any(|name| {
        let Some(name) = std::str::from_utf8(name).ok() else { return true };
        let path = top.join(name);
        if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) {
            // A dirty gitlink may keep the same outer patch across edits.
            let Some(log) = git_output(&path, &["rev-parse", "--git-path", "logs/HEAD"], deadline) else { return true };
            let Ok(log) = std::str::from_utf8(&log) else { return true };
            if recent(&path.join(log.trim_end_matches(['\r', '\n'])), began) {
                return true;
            }
            let Some(tracked) = git_output(&path, &["diff", "--name-only", "-z", "HEAD"], deadline) else { return true };
            let Some(untracked) = git_output(&path, &["ls-files", "--others", "--exclude-standard", "-z"], deadline) else { return true };
            // A changed gitlink without inner paths has no file timestamp to compare.
            return (tracked.is_empty() && untracked.is_empty()) || [tracked, untracked].iter()
                .flat_map(|paths| paths.split(|b| *b == 0)).filter(|p| !p.is_empty())
                .any(|p| std::str::from_utf8(p).map_or(true, |p| recent(&path.join(p), began)));
        }
        recent(&path, began)
    })
}

fn recent(path: &Path, began: &str) -> bool {
    last_written(path).is_none_or(|time| &crate::store::iso(time)[..19] >= began)
}

/// When a file was last written or put in its place, in seconds since 1970. For a file that is gone, its
/// folder's time. `None` for a folder (a submodule) and for what cannot be read.
fn last_written(file: &Path) -> Option<u64> {
    let meta = match std::fs::symlink_metadata(file) {
        Ok(meta) if meta.is_dir() => return None,
        Ok(meta) => meta,
        Err(_) => file.ancestors().skip(1).find_map(|folder| std::fs::symlink_metadata(folder).ok())?,
    };
    // A file that was moved or copied into place keeps its old time of writing.
    #[cfg(unix)]
    let placed = u64::try_from(std::os::unix::fs::MetadataExt::ctime(&meta)).ok();
    #[cfg(not(unix))]
    let placed = meta.created().ok().map(crate::store::secs);
    Some(crate::store::secs(meta.modified().ok()?).max(placed?))
}

fn context_output(event: &str, text: &str) -> String {
    json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": text}}).to_string()
}

fn framed(advice: &str) -> String {
    format!("Advisor finding about your task. Check it against the code; you may reject it.\n{advice}")
}

/// Answers a hook. `input` is the JSON Codex writes to stdin; `ledger` renders the compaction ledger
/// for the rollout text and the working directory. Returns the hook's stdout, or `None`.
pub fn run_hook(event: Event, input: &str, env: &Env, ledger: &dyn Fn(&str, &Path) -> String) -> Option<String> {
    // Not set up: silent, whatever the time-limit switch says. Set up without the switch and
    // without a node: the same silent fast path (ADV-N2).
    if !env.set_up {
        return None;
    }
    if env.deadline.is_none() {
        env.url.as_ref()?;
    }
    answer(event, input, env, None, ledger)
}

/// [`run_hook`] for a caller that has to search the network for the node: `find` puts its address in
/// the environment, and runs only once this event asks for a consult, not on every tool call.
pub fn run_hook_finding(event: Event, input: &str, env: &Env, find: &dyn Fn(&mut Env), ledger: &dyn Fn(&str, &Path) -> String) -> Option<String> {
    answer(event, input, env, Some(find), ledger)
}

fn answer(event: Event, input: &str, env: &Env, find: Option<&dyn Fn(&mut Env)>, ledger: &dyn Fn(&str, &Path) -> String) -> Option<String> {
    if env.level == Level::Off {
        return None;
    }
    let started = Instant::now();
    let mut found = env.clone();
    let data: Value = serde_json::from_str(input).ok()?;
    let session = data["session_id"].as_str().unwrap_or("session").to_string();
    if env.skip_by_session {
        // An agent that the session started has a thread of its own, which is the one on the screen.
        found.skip_file = session_skip_file(&env.skip_file, data["agent_id"].as_str().unwrap_or(&session));
        found.skip_before = None;
    }
    found.note_old_skip();
    let cwd = PathBuf::from(data["cwd"].as_str().unwrap_or("."));
    let store = Store::new(&env.home);
    let transcript = data["transcript_path"].as_str().map(Path::new);
    let private: Vec<_> = std::iter::once(env.home.as_path()).chain(transcript).collect();
    if matches!(event, Event::SessionStart | Event::UserPromptSubmit) {
        remember_start(event, &data, &session, &cwd, &store, env.collect_by, &private);
        return None;
    }
    if env.level == Level::Verdict && event == Event::PostToolUse {
        // Nothing is asked here; the review at the end of the turn needs the commit from before it.
        let _ = store.begin(&session, || git_head(&cwd, env.collect_by));
        return None;
    }
    let rollout_text = match rollout::read(Path::new(data["transcript_path"].as_str()?)) {
        Ok(text) => text,
        Err(rollout::ReadError::TooLarge) => {
            store.log_transcript_limit(&session);
            return None;
        }
        Err(rollout::ReadError::Unavailable) => return None,
    };
    let rollout = rollout::parse(&rollout_text);
    let items = &rollout.items;
    let state = match store.begin(&session, || git_head(&cwd, env.collect_by)) {
        Ok(state) => state,
        Err(why) => {
            // What was answered before is not known, and nothing can be saved: asking now would ask at every failure.
            store.log(&session, "state", "not-read", &why.to_string());
            return None;
        }
    };

    // Whether the retry after the last stuck consult passed. The hook that marks the watch records it. The
    // record follows the save: when that fails there is none, and the watch stays for the next hook.
    let passed = state.pending.as_ref().filter(|(_, key, at)| {
        items.iter().enumerate().skip(*at).any(|(index, item)| {
            item.exit_code() == Some(0)
                && item.key().map(|k| crate::store::slot(&k)).as_deref() == Some(key.as_str())
                && rollout.follows(index, key, &state)
        })
    });
    if passed.is_some_and(|watch| store.update(&session, &state.head, |saved| saved.take(watch)) == Some(true)) {
        store.record_retry(&session, "stuck", true);
    }

    // Codex runs this hook after every tool. Only the event of the failed command itself is about the
    // failure: a tool that succeeds after it neither searches for the node nor asks. The command need not
    // be the newest: the next call may be written before this one ends.
    let own_command = data["tool_use_id"].as_str().and_then(|id| rollout.command(id));
    let turn = data["turn_id"].as_str().filter(|id| !id.is_empty()).or(rollout.turn_id.as_deref());

    let captured_diff = std::cell::OnceCell::new();
    let baseline = state.tree_start.as_ref().filter(|_| {
        state.tree_turn.is_none() || state.tree_turn.as_deref() == data["turn_id"].as_str()
    });
    let diff = || captured_diff.get_or_init(|| git_diff(&cwd, &state.head, env.collect_by, &private, baseline,
        rollout.began.as_deref().filter(|_| baseline.is_none() || state.tracked_only)));
    let (kind, consult_kind, round, question, event_name) = match event {
        Event::SessionStart | Event::UserPromptSubmit => return None,
        Event::PostToolUse => match own_command.and_then(|own| gate::stuck(&rollout, own, &state)) {
            Some(Consult::Stuck { key, round, prior }) => {
                let question = packet::stuck_question(&key, prior.as_deref(), env.short_context);
                ("stuck", Consult::Stuck { key, round, prior }, round, question, "PostToolUse")
            }
            Some(Consult::Exhausted { key }) => {
                // Another run of the command may have ended at the same moment: one of them tells the user.
                let first = store.update(&session, &state.head, |saved| {
                    let due = matches!(own_command.and_then(|own| gate::stuck(&rollout, own, saved)), Some(Consult::Exhausted { .. }));
                    if due {
                        saved.commands.entry(crate::store::slot(&key)).or_default().told = true;
                    }
                    due
                });
                if first == Some(false) {
                    return None;
                }
                store.log(&session, "stuck", "exhausted", "two rounds spent on a failing command; the user is told");
                return Some(context_output(
                    "PostToolUse",
                    &format!("The advisor was consulted twice about `{key}` and it still fails. Stop trying new fixes: tell the user what fails and what you and the advisor tried."),
                ));
            }
            _ => return None,
        },
        Event::Stop => {
            let active = data["stop_hook_active"].as_bool().unwrap_or(false);
            if !data["agent_id"].is_string() && state.tree_turn.is_some() && state.tree_turn.as_deref() == data["turn_id"].as_str() {
                let current = diff();
                store.update(&session, &state.head, |saved| {
                    if saved.tree_turn == state.tree_turn {
                        saved.tree_stop = (!current.late).then(|| current.files.clone());
                    }
                });
            }
            // Bind an old index under the session lock. Later turns may share its message index.
            if let Some(id) = turn.filter(|_| !state.blocked_turns.is_empty()) {
                let index = rollout::newest_message(items);
                if state.blocked_turns.contains(&index) && store.update(&session, &state.head, |saved| {
                    if !saved.blocked_turns.contains(&index) {
                        return false;
                    }
                    saved.blocked_turns.retain(|blocked| *blocked != index);
                    if !saved.blocked_ids.iter().any(|blocked| blocked == id) {
                        saved.blocked_ids.push(id.to_owned());
                    }
                    true
                })? {
                    return None;
                }
            }
            // A turn that is not reviewed whatever the diff says does not wait for git.
            gate::verdict_for_turn(items, &state, active, true, turn).ok()?;
            let current = diff();
            // A diff that git did not finish may hold a change: the review is due, and ends below.
            // Without a mark from the session's start or an earlier consult, the files' times say which edits
            // the session found.
            let changed = current.late || (current.hash != state.diff_hash && !current.text.is_empty()
                && (current.untracked || !state.diff_hash.is_empty() || written_since(rollout.began.as_deref(), &cwd, &state.head, env.collect_by)));
            match gate::verdict_for_turn(items, &state, active, changed, turn) {
                Ok(c) => ("verdict", c, 1, packet::QUESTION_VERDICT.to_string(), "Stop"),
                Err(reason) => {
                    // A turn that is not reviewed is not logged as a skip: nothing was asked.
                    let _ = reason;
                    return None;
                }
            }
        }
    };

    if let Some(find) = find {
        let recent_miss = crate::store::now_ms().checked_sub(state.discovery_missed_ms)
            .is_some_and(|age| age < DISCOVERY_RETRY_MS);
        if recent_miss {
            // The inherited address has yet to be verified by discovery.
            found.url = None;
        } else {
            find(&mut found);
            if found.url.is_none() {
                let missed_ms = crate::store::now_ms();
                store.update(&session, &state.head, |saved| {
                    saved.discovery_missed_ms = saved.discovery_missed_ms.max(missed_ms);
                });
            }
        }
        // With no time limit a miss is silent, and discovery can resume without spending a consult.
        if found.deadline.is_none() && found.url.is_none() {
            return None;
        }
    }
    let env = &found;
    let collecting = Instant::now();
    let current_diff = diff();
    let ledger_text = if current_diff.late { String::new() } else { ledger(&rollout_text, &cwd) };
    // Git ran into the limit: the consult ends here, as one that got no answer.
    let in_git = current_diff.late || env.collect_by.is_some_and(|by| collecting < by && Instant::now() >= by);
    // Opened at the first words, after the packet's git commands: a child started while the preview is
    // open would hold its locks, and the terminal would miss the words for that long.
    let mut preview = None;
    let mut display = |text: &str| {
        if preview.is_none() {
            preview = store.preview(&session);
        }
        // Another process holds a lock: the words come later, or not at all.
        let Some(preview) = &mut preview else { return Err(io::ErrorKind::WouldBlock.into()) };
        // The preview only shows the answer; one that cannot be written does not end the question.
        let _ = preview.append(text);
        Ok(())
    };
    let (result, millis) = if in_git {
        let failure = if env.take_skip() { skipped_by_user() } else { Ended { in_git, ..ended("timeout", "git did not finish the diff and the ledger within the wait limit") } };
        (Err(failure), started.elapsed().as_millis())
    } else {
        consult_packet(env, items, &question, || packet::full_packet(&Inputs {
            items, ledger: &ledger_text, diff: &current_diff.text, question: &question, cap_chars: env.cap_chars,
        }), &mut display)
    };

    // What the answer leaves for later: the advice about a failing command, or that the turn was sent back.
    let (mut advised, mut blocked) = (None, false);
    let output = match result {
        Err(failure) => {
            store.log(&session, kind, failure.outcome, &failure.reason);
            store.record_call(&session, kind, round, failure.outcome, millis);
            let general = || (env.says_failures && !failure.user_skipped).then_some(NO_ANSWER);
            failure.notice(env).or_else(general).map(|message| json!({"systemMessage": message}).to_string())
        }
        Ok((mut answer, mut excerpts)) => {
            if let Consult::Stuck { key, prior, .. } = &consult_kind {
                let (command, advice) = packet::question_quotes(key, prior.as_deref(), env.short_context);
                excerpts.push(command.into_owned());
                excerpts.extend(advice.map(|text| text.into_owned()));
            }
            // Only a full packet includes the ledger and the diff.
            let (ledger, diff_files) = if env.short_context { ("", None) } else { (ledger_text.as_str(), Some(&current_diff.shown_files)) };
            related(&mut answer, &Shown { excerpts: &excerpts, ledger, diff_files, cwd: &cwd });
            let advice = answer.render();
            store.record_call(&session, kind, round, "answered", millis);
            match &consult_kind {
                Consult::Stuck { .. } if !advice.is_empty() => {
                    advised = Some(advice.chars().take(1_500).collect::<String>());
                    Some(context_output(event_name, &framed(&advice)))
                }
                Consult::Verdict if answer.verdict == Verdict::Revise && !advice.is_empty() => {
                    blocked = true;
                    Some(json!({"decision": "block", "reason": framed(&advice)}).to_string())
                }
                _ => {
                    store.log(&session, kind, "no-advice", &format!("verdict {:?}, nothing to pass on", answer.verdict));
                    None
                }
            }
        }
    };
    store.update(&session, &state.head, |saved| {
        // The consult counts as asked even when it failed: the same gate does not fire again at once. One that
        // was saved while this one waited and had seen more of the session stays the last one.
        if saved.consult_at == state.consult_at || saved.consult_at <= items.len() {
            saved.consult_at = items.len();
            if !current_diff.late {
                saved.diff_hash.clone_from(&current_diff.hash);
            }
        }
        if blocked {
            match turn {
                Some(id) => saved.blocked_ids.push(id.to_string()),
                None => saved.blocked_turns.push(rollout::newest_message(items)),
            }
        }
        let Consult::Stuck { key, .. } = &consult_kind else { return };
        let slot = crate::store::slot(key);
        // A failed or skipped consult must not leave the gate open to fire on the very next tool
        // call; a spent second round is told to the user on the next failure.
        let mut rounds = if advised.is_some() || round == 2 { round } else { 0 };
        let mut at = items.len();
        let entry = saved.commands.entry(slot.clone()).or_default();
        if entry.at_ms == state.commands.get(&slot).map_or(0, |command| command.at_ms) {
            entry.told = false;
        } else {
            // Another run of this command got its answer while this one waited: no round is given back.
            rounds = rounds.max(entry.rounds);
            at = at.max(entry.at);
        }
        entry.rounds = rounds;
        entry.at = at;
        entry.at_ms = crate::store::now_ms().max(entry.at_ms);
        if let Some(advice) = advised {
            entry.advice = advice;
            saved.pending = Some((data["tool_use_id"].as_str().unwrap_or_default().into(), slot, items.len()));
        }
    });
    output
}

/// `ragon advise "<question>"`: one manual consult about the current directory; returns the advice
/// text or the reason there is none.
pub fn ask(env: &Env, question: &str, cwd: &Path) -> Result<String, String> {
    ask_answer(env, question, cwd, |_| Ok(())).map(|answer| answer.render())
}

pub fn ask_answer(env: &Env, question: &str, cwd: &Path, mut display: impl FnMut(&str) -> io::Result<()>) -> Result<Answer, String> {
    let mut env = env.clone();
    env.note_old_skip();
    // Nothing ends a by-hand question from outside: only the time limit counts what came before it.
    env.collect_by = env.deadline;
    let env = &env;
    let store = Store::new(&env.home);
    let (result, millis) = consult_packet(env, &[], question, || packet::full_packet(&Inputs {
        items: &[Item::Parts { task: question.to_owned(), context: String::new() }], ledger: "", diff: &git_diff(cwd, "HEAD", env.deadline, &[&env.home], None, None).text, question, cap_chars: env.cap_chars,
    }), &mut display);
    match result {
        Ok((answer, _)) => {
            store.record_call("manual", "manual", 1, "answered", millis);
            Ok(answer)
        }
        Err(failure) => {
            store.log("manual", "manual", failure.outcome, &failure.reason);
            store.record_call("manual", "manual", 1, failure.outcome, millis);
            Err(failure.notice(env).map(str::to_owned).unwrap_or(failure.reason))
        }
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn advisor_time_limit_shares_ninety_seconds_and_rejects_late_answers() {
        let start = Instant::now();
        let home = std::env::temp_dir().join(format!("advisor-clock-{}", std::process::id()));
        let mut env = Env::new(&home);
        env.wait = Duration::from_secs(1200);
        env.set_time_limit(&"[features]\nadvisor_time_limit = true".parse().unwrap(), start);
        let deadline = env.deadline.unwrap();
        // Discovery and the probe have already spent part of a virtual second.
        // Leave a non-integral number of poll intervals, so oversleep is observable.
        for reply_at_deadline in [false, true] {
            let time = Cell::new(start + Duration::from_millis(413));
            let result = wait_for_answer(deadline, &env, || time.get(), |wait| {
                time.set(time.get() + wait);
                if reply_at_deadline && time.get() >= start + Duration::from_secs(90) {
                    Ok(Ok(schema::parse(crate::stub::ACCEPT).unwrap()))
                } else {
                    Err(mpsc::RecvTimeoutError::Timeout)
                }
            });
            assert_eq!(result.unwrap_err().outcome, "timeout");
            assert_eq!(time.get() - start, Duration::from_secs(90));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streamed_diff_matches_packet_clip_and_hashes_omitted_bytes() {
        let half = packet::DIFF_CAP_CHARS / 2;
        // The first UTF-8 character crosses the read boundary. Also exercise invalid UTF-8 and
        // an incomplete code point at EOF.
        let mut bytes = vec![b'a'; 8191];
        bytes.extend_from_slice("🦎".repeat(half).as_bytes());
        bytes.extend_from_slice(&[0xe2, b'x', 0xff]);
        let middle = bytes.len() - 2;
        bytes.extend_from_slice("é".repeat(half).as_bytes());
        bytes.extend_from_slice(&[0xf0, 0x9f]);

        let captured = capture_diff(bytes.as_slice()).unwrap();
        let decoded = String::from_utf8_lossy(&bytes);
        assert_eq!(captured.text, packet::clip(&decoded, packet::DIFF_CAP_CHARS));
        let old_hash = decoded.bytes().fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
        assert_eq!(captured.hash, format!("{old_hash:016x}"));

        bytes[middle] = b'y';
        let changed = capture_diff(bytes.as_slice()).unwrap();
        assert_eq!(changed.text, captured.text);
        assert_ne!(changed.hash, captured.hash);
    }

    #[test]
    fn a_cut_diff_names_each_file_and_no_line_of_a_file_does() {
        let text = "+diff --git a/quoted b/quoted\n".repeat(packet::DIFF_CAP_CHARS / 20);
        let part = |name: &str| format!("diff --git a/{name} b/{name}\nindex 1..2\n\n{text}");
        let captured = collect_sections([part("first"), part("middle "), part("last")].concat().as_bytes(), None).unwrap();
        assert!(!captured.text.contains("a/middle"));
        assert_eq!(captured.shown_files, ["first", "middle ", "last"].map(str::to_owned).into());
    }

    #[test]
    fn diff_at_the_collection_limit_is_kept_verbatim() {
        let text = "é".repeat(packet::DIFF_CAP_CHARS);
        assert_eq!(capture_diff(text.as_bytes()).unwrap().text, text);
    }
}
