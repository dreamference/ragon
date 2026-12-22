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
use std::collections::VecDeque;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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
}

impl Env {
    pub fn new(home: &Path) -> Env {
        Env {
            home: home.to_path_buf(),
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
        }
    }

    pub fn from_process() -> Env {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        let home = var("RAGON_ADVISOR_HOME").map(PathBuf::from).unwrap_or_else(|| {
            let codex = var("CODEX_HOME").map(PathBuf::from).or_else(|| var("HOME").map(|h| PathBuf::from(h).join(".codex")));
            codex.unwrap_or_else(|| PathBuf::from(".codex")).join("advisor")
        });
        let mut env = Env::new(&home);
        env.url = var("RAGON_ADVISOR_URL");
        env.token = var("RAGON_ADVISOR_TOKEN");
        // `paired` and `ca_file` are never read from the environment: the launcher derives them,
        // with the address, from one trusted record of a paired node (src/advise.rs; AD1 F3).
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
fn consult(env: &Env, system: &str, user: &str) -> Result<Answer, Ended> {
    let url = env.url.as_deref().ok_or_else(|| ended("skipped", "no advisor node"))?;
    if env.airgap && !env.paired {
        return Err(ended("skipped", "air-gap is on: only the paired local node is consulted"));
    }
    let mut endpoint: Endpoint = client::parse_url(url, env.token.clone()).ok_or_else(|| ended("skipped", "advisor address is not an http(s) node address"))?;
    endpoint.ca_pem = env.ca_file.as_ref().and_then(|path| std::fs::read_to_string(path).ok());
    if let Err(why) = client::check(&endpoint) {
        return Err(ended("skipped", why));
    }
    let model = match client::probe(&endpoint, env.probe_timeout) {
        Probe::Ready(model) => model,
        Probe::NotReady(state) => return Err(ended("skipped", format!("advisor model not ready ({state})"))),
        Probe::Down(why) => return Err(ended("skipped", format!("advisor not answering the probe: {why}"))),
    };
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

fn git_head(cwd: &Path) -> String {
    Command::new("git").args(["rev-parse", "HEAD"]).current_dir(cwd).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

#[derive(Default)]
struct Diff {
    text: String,
    hash: String,
}

/// Keep just the two ends of the diff. Hash the whole decoded stream so changes in the omitted
/// middle still trigger a verdict and existing gate fingerprints remain valid.
fn capture_diff(mut reader: impl Read) -> io::Result<Diff> {
    let half = packet::DIFF_CAP_CHARS / 2;
    let mut head = String::new();
    let mut tail = VecDeque::new();
    let mut chars = 0;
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
                for ch in text.chars() {
                    if chars < half {
                        head.push(ch);
                    } else {
                        if tail.len() == half {
                            tail.pop_front();
                        }
                        tail.push_back(ch);
                    }
                    chars += 1;
                }
            }
        }
        if read == 0 {
            break;
        }
        let end = bytes.len();
        buf.copy_within(end - pending..end, 0);
    }
    if chars > packet::DIFF_CAP_CHARS {
        head.push_str(&packet::cut_marker(chars - packet::DIFF_CAP_CHARS));
    }
    head.extend(tail);
    Ok(Diff { text: head, hash: format!("{hash:016x}") })
}

fn git_diff(cwd: &Path, head: &str) -> Diff {
    let mut command = Command::new("git");
    command.arg("diff");
    if !head.is_empty() {
        command.arg(head);
    }
    let Ok(mut child) = command.current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else {
        return Diff::default();
    };
    let captured = capture_diff(child.stdout.take().expect("piped git stdout"));
    if captured.is_err() {
        let _ = child.kill();
    }
    if child.wait().is_ok_and(|status| status.success()) {
        captured.unwrap_or_default()
    } else {
        Diff::default()
    }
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
    if env.level == Level::Off || (env.level == Level::Verdict && event == Event::PostToolUse) {
        return None;
    }
    let data: Value = serde_json::from_str(input).ok()?;
    let session = data["session_id"].as_str().unwrap_or("session").to_string();
    let cwd = PathBuf::from(data["cwd"].as_str().unwrap_or("."));
    let rollout_text = rollout::read(Path::new(data["transcript_path"].as_str()?))?;
    let items = rollout::parse(&rollout_text);
    let store = Store::new(&env.home);
    let mut state = store.load(&session).unwrap_or_else(|| State { head: git_head(&cwd), ..State::default() });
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

    let captured_diff = std::cell::OnceCell::new();
    let diff = || captured_diff.get_or_init(|| git_diff(&cwd, &state.head));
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
            let changed = current.hash != state.diff_hash && !current.text.is_empty();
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
    let Some(user) = packet::build(&Inputs { items: &items, ledger: &ledger_text, diff: &current_diff.text, question: &question, cap_chars: env.cap_chars }) else {
        if state != initial {
            store.save(&session, &state);
        }
        return None;
    };
    let started = Instant::now();
    let result = consult(env, packet::SYSTEM_PROMPT, &user);
    let millis = started.elapsed().as_millis();

    // The consult counts as asked even when it failed: the same gate does not fire again at once.
    state.consult_at = items.len();
    state.diff_hash.clone_from(&current_diff.hash);
    let key = if let Consult::Stuck { key, .. } = &consult_kind { Some(key.clone()) } else { None };
    let output = match result {
        Err(Ended { outcome, reason }) => {
            store.log(&session, kind, outcome, &reason);
            store.record_call(&session, kind, round, outcome, millis);
            None
        }
        Ok(mut answer) => {
            related(&mut answer, &items, &current_diff.text);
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
    let store = Store::new(&env.home);
    let diff = git_diff(cwd, "HEAD");
    let user = packet::build(&Inputs { items: &[Item::User(question.to_string())], ledger: "", diff: &diff.text, question, cap_chars: env.cap_chars })
        .ok_or_else(|| "advisor packet exceeds the size limit".to_string())?;
    let started = Instant::now();
    let result = consult(env, packet::SYSTEM_PROMPT, &user);
    let millis = started.elapsed().as_millis();
    match result {
        Ok(answer) => {
            store.record_call("manual", "manual", 1, "answered", millis);
            Ok(answer.render())
        }
        Err(Ended { outcome, reason }) => {
            store.log("manual", "manual", outcome, &reason);
            store.record_call("manual", "manual", 1, outcome, millis);
            Err(reason)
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
    fn diff_at_the_collection_limit_is_kept_verbatim() {
        let text = "é".repeat(packet::DIFF_CAP_CHARS);
        assert_eq!(capture_diff(text.as_bytes()).unwrap().text, text);
    }
}
