//! `ragon advise --hook <event>`: the gate, the packet, one bounded call, the answer as hook output.
//! Every path ends in "no output, exit 0" when anything is wrong (fail-open): a consult may add
//! advice, never an error and never a wait beyond the limit.
use crate::client::{self, CallError, Endpoint, Probe};
use crate::gate::{self, Consult};
use crate::packet::{self, Inputs};
use crate::rollout::{self, Item};
use crate::schema::{self, Answer, Verdict};
use crate::store::{State, Store};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    PostToolUse,
    Stop,
}

impl Event {
    pub fn parse(name: &str) -> Option<Event> {
        match name.to_lowercase().replace(['-', '_'], "").as_str() {
            "posttooluse" => Some(Event::PostToolUse),
            "stop" => Some(Event::Stop),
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
    /// The setup state says the advisor is installed. Without it nothing is consulted, whatever the
    /// variables say. `Env::new` is true (callers that build an `Env` by hand mean to consult);
    /// `from_process` reads the state.
    pub set_up: bool,
    pub url: Option<String>,
    pub token: Option<String>,
    /// The paired node's pinned CA (a PEM file the launcher exports); an `https` address is called
    /// only with it, and trusts nothing else.
    pub ca_file: Option<PathBuf>,
    pub level: Level,
    /// Air-gap is `on` for this session (the launcher resolves it): the request goes to the paired
    /// local node only, never to an address that is merely reachable (AD1 F3).
    pub airgap: bool,
    /// The address is a paired node's: the launcher took it from the paired list (the node channel's
    /// pinned identity), not from an advertisement or a hand-set variable.
    pub paired: bool,
    /// The wait limit: 3 minutes interactive, 20 minutes for a background task (rulings 76, 77).
    pub wait: Duration,
    /// How long to wait behind another consult before skipping.
    pub queue_wait: Duration,
    pub probe_timeout: Duration,
    /// The launcher creates this file when the user presses the skip key.
    pub skip_file: PathBuf,
    pub cap_chars: usize,
    pub stream: bool,
}

pub fn advisor_home(var: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    var("RAGON_ADVISOR_HOME").map(PathBuf::from).unwrap_or_else(|| {
        let codex = var("CODEX_HOME").map(PathBuf::from).or_else(|| var("HOME").map(|h| PathBuf::from(h).join(".codex")));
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
            level: Level::Auto,
            airgap: false,
            paired: false,
            wait: Duration::from_secs(180),
            queue_wait: Duration::from_secs(60),
            probe_timeout: Duration::from_secs(2),
            skip_file: home.join("skip"),
            cap_chars: packet::DEFAULT_CAP_CHARS,
            stream: false,
        }
    }

    pub fn from_process() -> Env {
        let setup = crate::setup::state_dir().map(|dir| crate::setup::read(&dir));
        Env::from_vars(setup, &|name: &str| std::env::var(name).ok())
    }

    /// The environment from the verified setup state and a variable lookup. The advisor is set up
    /// only when the state is installed and its pairing binding verifies and the address and CA
    /// handed to the session are the recorded ones (AD1 F1, F2); the address, the CA and `paired`
    /// the consult uses come from the launcher's one trusted record, never from the variables.
    pub fn from_vars(setup: Option<crate::setup::Setup>, lookup: &dyn Fn(&str) -> Option<String>) -> Env {
        let var = |name: &str| lookup(name).filter(|v| !v.is_empty());
        let home = advisor_home(&var);
        let mut env = Env::new(&home);
        env.url = var("RAGON_ADVISOR_URL");
        env.token = var("RAGON_ADVISOR_TOKEN");
        // `paired` and `ca_file` are never read from the environment: the launcher derives them,
        // with the address, from one trusted record of a paired node (src/advise.rs; AD1 F3).
        // The advisor is set up only when the state is installed, its pairing binding verifies
        // (`setup::read`) and the address and CA the session was handed are the ones the state
        // records (AD1 F1, F2). The CA variable is only compared here, never used as the CA.
        let handed_ca = var("RAGON_ADVISOR_CA").map(PathBuf::from);
        env.set_up = setup.is_some_and(|s| {
            let recorded_ca = (!s.ca_file.is_empty()).then(|| PathBuf::from(&s.ca_file));
            s.installed && s.paired && env.url.as_deref() == Some(s.url.as_str()) && handed_ca == recorded_ca
        });
        env.level = match var("RAGON_ADVISOR_LEVEL").as_deref() {
            Some("off") => Level::Off,
            Some("verdict") => Level::Verdict,
            _ => Level::Auto,
        };
        if var("RAGON_ADVISOR_BACKGROUND").as_deref() == Some("1") {
            env.wait = Duration::from_secs(20 * 60);
        }
        let millis = |name: &str| var(name).and_then(|v| v.parse::<u64>().ok()).map(Duration::from_millis);
        env.wait = millis("RAGON_ADVISOR_WAIT_MS").unwrap_or(env.wait);
        env.queue_wait = millis("RAGON_ADVISOR_QUEUE_WAIT_MS").unwrap_or(env.queue_wait);
        if let Some(path) = var("RAGON_ADVISOR_SKIP_FILE") {
            env.skip_file = PathBuf::from(path);
        }
        env
    }

    /// The hook's `timeout_sec`: the wait limit plus the probe and the slack of ADV-T1.
    pub fn hook_timeout_secs(&self) -> u64 {
        self.wait.as_secs() + 30
    }
}

/// How a consult ended when it gave no answer.
struct Ended {
    outcome: &'static str,
    reason: String,
}

fn ended(outcome: &'static str, reason: impl Into<String>) -> Ended {
    Ended { outcome, reason: reason.into() }
}

/// The probe, then one worker thread that waits its turn, calls and validates (one retry on an
/// invalid answer); this thread watches the deadline and the skip file.
fn consult(env: &Env, system: &str, user: &str, display: &mut (impl FnMut(&str) -> std::io::Result<()> + Send)) -> Result<Answer, Ended> {
    if !env.set_up {
        return Err(ended("skipped", "advisor is not set up"));
    }
    let url = env.url.as_deref().ok_or_else(|| ended("skipped", "no advisor node"))?;
    if env.airgap && !env.paired {
        return Err(ended("skipped", "air-gap is on: only the paired local node is consulted"));
    }
    let mut endpoint: Endpoint = client::parse_url(url, env.token.clone()).ok_or_else(|| ended("skipped", "advisor address is not an http(s) node address"))?;
    endpoint.ca_pem = env.ca_file.as_ref().and_then(|path| std::fs::read_to_string(path).ok());
    if let Err(why) = client::check(&endpoint) {
        return Err(ended("skipped", why));
    }
    if env.stream { let _ = std::fs::remove_file(&env.skip_file); }
    let model = match client::probe(&endpoint, env.probe_timeout) {
        Probe::Ready(model) => model,
        Probe::NotReady(state) => return Err(ended("skipped", format!("advisor model not ready ({state})"))),
        Probe::Down(why) => return Err(ended("skipped", format!("advisor not answering the probe: {why}"))),
    };
    if env.stream {
        let result = crate::stream::consult(&endpoint, &model, user, env, display);
        return result.map_err(|error| match error {
            crate::stream::Error::Cancelled => {
                let _ = std::fs::remove_file(&env.skip_file);
                ended("skipped", "skipped by the user")
            }
            crate::stream::Error::Busy => ended("skipped", "advisor busy: queue wait limit reached"),
            crate::stream::Error::Failed => ended("error", crate::stream::NO_ANSWER),
        });
    }
    let _ = std::fs::remove_file(&env.skip_file);
    let deadline = Instant::now() + env.wait;
    let (tx, rx) = mpsc::channel();
    let (system_owned, user_owned, queue_wait) = (system.to_string(), user.to_string(), env.queue_wait);
    std::thread::spawn(move || {
        let poll = (queue_wait / 10).clamp(Duration::from_millis(10), Duration::from_secs(1));
        let queue_deadline = Instant::now() + queue_wait;
        let mut user_text = user_owned;
        let mut last_raw = String::new();
        for attempt in 0..2 {
            let content = loop {
                match client::complete(&endpoint, &model, &system_owned, &user_text, 700) {
                    Ok(content) => break content,
                    Err(CallError::Busy) if Instant::now() < queue_deadline => std::thread::sleep(poll),
                    Err(CallError::Busy) => {
                        let _ = tx.send(Err(ended("skipped", "advisor busy: queue wait limit reached")));
                        return;
                    }
                    Err(CallError::Failed(why)) => {
                        let _ = tx.send(Err(ended("error", format!("engine error: {why}"))));
                        return;
                    }
                }
            };
            match schema::parse(&content) {
                Ok(answer) => {
                    let _ = tx.send(Ok(answer));
                    return;
                }
                Err(why) => {
                    last_raw = content;
                    if attempt == 0 {
                        user_text.push_str(&format!("\n\nYour last answer was invalid ({why}). Reply with the JSON object only."));
                    }
                }
            }
        }
        let _ = tx.send(Err(ended("invalid", format!("invalid answer after one retry: {last_raw}"))));
    });
    loop {
        match rx.recv_timeout(Duration::from_millis(25)) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(ended("error", "consult worker ended without an answer")),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if env.skip_file.exists() {
            let _ = std::fs::remove_file(&env.skip_file);
            return Err(ended("skipped", "skipped by the user"));
        }
        if Instant::now() >= deadline {
            return Err(ended("timeout", format!("no answer within the wait limit of {} s", env.wait.as_secs())));
        }
    }
}

fn git(cwd: &Path, args: &[&str]) -> String {
    Command::new("git").args(args).current_dir(cwd).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default()
}

fn fnv(text: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in text.bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

/// Advice that asks for work on a file the session never touched or mentioned is dropped.
fn related(answer: &mut Answer, items: &[Item], diff: &str) {
    let mut haystack = String::from(diff);
    for item in items {
        match item {
            Item::User(t) | Item::Assistant(t) => haystack.push_str(t),
            Item::Patch { text } => haystack.push_str(text),
            Item::Command { command, output, .. } => {
                haystack.push_str(command);
                haystack.push_str(output.as_deref().unwrap_or_default());
            }
        }
    }
    let before = answer.findings.len();
    answer.findings.retain(|f| f.file.is_empty() || haystack.contains(&f.file));
    if before > 0 && answer.findings.is_empty() {
        // The next step answered the dropped findings.
        answer.next_step.clear();
    }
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
    // No node, or the user turned it off: nothing is read, nothing is spawned (ADV-N2).
    env.url.as_ref()?;
    if !env.set_up {
        return None;
    }
    if env.level == Level::Off || (env.level == Level::Verdict && event == Event::PostToolUse) {
        return None;
    }
    let data: Value = serde_json::from_str(input).ok()?;
    let session = data["session_id"].as_str().unwrap_or("session").to_string();
    let cwd = PathBuf::from(data["cwd"].as_str().unwrap_or("."));
    let rollout_text = std::fs::read_to_string(data["transcript_path"].as_str()?).ok()?;
    let items = rollout::parse(&rollout_text);
    let store = Store::new(&env.home);
    let mut state = store.load(&session).unwrap_or_else(|| State { head: git(&cwd, &["rev-parse", "HEAD"]).trim().to_string(), ..State::default() });
    let initial = state.clone();

    // Whether the retry after the last stuck consult passed.
    if let Some((_, key, at)) = state.pending.clone()
        && items.iter().skip(at).any(|i| i.key().map(|k| crate::store::slot(&k)).as_deref() == Some(key.as_str()) && i.exit_code() == Some(0))
    {
        store.record_retry(&session, "stuck", true);
        state.pending = None;
        // It passed: the next failure of this command is a first failure again, not a second round.
        state.commands.remove(&key);
    }

    let diff = || {
        if state.head.is_empty() { git(&cwd, &["diff"]) } else { git(&cwd, &["diff", &state.head]) }
    };
    let (kind, consult_kind, round, question, event_name) = match event {
        Event::PostToolUse => match gate::stuck(&items, &state) {
            Some(Consult::Stuck { key, round, prior }) => {
                let question = match &prior {
                    Some(advice) => format!("{} Your earlier advice was followed and the command `{key}` still fails. Your earlier advice was:\n{advice}\nWhat did it miss?", packet::QUESTION_STUCK),
                    None => format!("{} The command `{key}` has failed three times.", packet::QUESTION_STUCK),
                };
                ("stuck", Consult::Stuck { key, round, prior }, round, question, "PostToolUse")
            }
            Some(Consult::Exhausted { key }) => {
                state.commands.entry(crate::store::slot(&key)).or_default().told = true;
                store.log(&session, "stuck", "exhausted", "two rounds spent on a failing command; the user is told");
                store.save(&session, &state);
                return Some(context_output(
                    "PostToolUse",
                    &format!("The advisor was consulted twice about `{key}` and it still fails. Stop trying new fixes: tell the user what fails and what you and the advisor tried."),
                ));
            }
            _ => {
                if state != initial {
                    store.save(&session, &state);
                }
                return None;
            }
        },
        Event::Stop => {
            let current = diff();
            let changed = fnv(&current) != state.diff_hash && !current.is_empty();
            let active = data["stop_hook_active"].as_bool().unwrap_or(false);
            match gate::verdict(&items, &state, active, changed) {
                Ok(c) => ("verdict", c, 1, packet::QUESTION_VERDICT.to_string(), "Stop"),
                Err(reason) => {
                    // A turn that is not reviewed is not logged as a skip: nothing was asked.
                    let _ = reason;
                    if state != initial {
                        store.save(&session, &state);
                    }
                    return None;
                }
            }
        }
    };

    let current_diff = diff();
    let ledger_text = ledger(&rollout_text, &cwd);
    let user = packet::build(&Inputs { items: &items, ledger: &ledger_text, diff: &current_diff, question: &question, cap_chars: env.cap_chars });
    let started = Instant::now();
    let mut preview = env.stream.then(|| store.preview(&session)).flatten();
    let mut display = |text: &str| {
        if let Some(preview) = &mut preview { preview.append(text)?; }
        Ok(())
    };
    let result = consult(env, packet::SYSTEM_PROMPT, &user, &mut display);
    let millis = started.elapsed().as_millis();

    // The consult counts as asked even when it failed: the same gate does not fire again at once.
    state.consult_at = items.len();
    state.diff_hash = fnv(&current_diff);
    let key = if let Consult::Stuck { key, .. } = &consult_kind { Some(key.clone()) } else { None };
    let output = match result {
        Err(Ended { outcome, reason }) => {
            store.log(&session, kind, outcome, &reason);
            store.record_call(&session, kind, round, outcome, millis);
            (env.stream && reason == crate::stream::NO_ANSWER).then(|| json!({"systemMessage": reason}).to_string())
        }
        Ok(mut answer) => {
            related(&mut answer, &items, &current_diff);
            let advice = answer.render();
            store.record_call(&session, kind, round, "answered", millis);
            match consult_kind {
                Consult::Stuck { .. } if !advice.is_empty() => {
                    let key = key.clone().unwrap_or_default();
                    let entry = state.commands.entry(crate::store::slot(&key)).or_default();
                    entry.rounds = round;
                    entry.at = items.len();
                    entry.advice = advice.chars().take(1_500).collect();
                    state.pending = Some((String::new(), crate::store::slot(&key), items.len()));
                    Some(context_output(event_name, &framed(&advice)))
                }
                Consult::Verdict if answer.verdict == Verdict::Revise && !advice.is_empty() => {
                    state.blocked_turns.push(rollout::turn_start(&items));
                    Some(json!({"decision": "block", "reason": framed(&advice)}).to_string())
                }
                _ => {
                    store.log(&session, kind, "no-advice", &format!("verdict {:?}, nothing to pass on", answer.verdict));
                    None
                }
            }
        }
    };
    if let Some(key) = key {
        // A failed or skipped consult must not leave the gate open to fire on the very next tool
        // call; a spent second round is told to the user on the next failure.
        let entry = state.commands.entry(crate::store::slot(&key)).or_default();
        entry.at = items.len();
        if round == 2 {
            entry.rounds = 2;
        }
    }
    store.save(&session, &state);
    output
}

/// `ragon advise "<question>"`: one manual consult about the current directory; returns the advice
/// text or the reason there is none.
pub fn ask(env: &Env, question: &str, cwd: &Path) -> Result<String, String> {
    ask_answer(env, question, cwd, |_| Ok(())).map(|answer| answer.render())
}

pub fn ask_answer(env: &Env, question: &str, cwd: &Path, mut display: impl FnMut(&str) -> std::io::Result<()> + Send) -> Result<Answer, String> {
    let store = Store::new(&env.home);
    let diff = git(cwd, &["diff", "HEAD"]);
    let user = packet::build(&Inputs { items: &[Item::User(question.to_string())], ledger: "", diff: &diff, question, cap_chars: env.cap_chars });
    let started = Instant::now();
    let result = consult(env, packet::SYSTEM_PROMPT, &user, &mut display);
    let millis = started.elapsed().as_millis();
    match result {
        Ok(answer) => {
            store.record_call("manual", "manual", 1, "answered", millis);
            Ok(answer)
        }
        Err(Ended { outcome, reason }) => {
            store.log("manual", "manual", outcome, &reason);
            store.record_call("manual", "manual", 1, outcome, millis);
            Err(reason)
        }
    }
}
