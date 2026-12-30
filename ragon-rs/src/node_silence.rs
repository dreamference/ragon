//! A turn whose model node goes away ends in bounded time, and the user is told (docs/dev/launcher.md).
//!
//! Codex has no limit on two waits: for the head of an answer once a request is sent, and, with
//! `unbounded_connection_retries` (on by default), for a node that refuses connections. This watch sits
//! above Codex's retries, through its extension API: it sees each request start, fail, answer and end.
//!
//! - After [`NOTICE`] without an event from the node, one line per turn says who is waited for, on
//!   every surface.
//! - A turn ends as Ctrl-C ends it, so nothing runs twice and `ragon resume` goes on from there, when
//!   a request has had no answer for the provider's `stream_idle_timeout_ms`, and when twice that time
//!   brought no event whatever was retried. The terminal, web and desktop apps stay open: only the
//!   turn is interrupted, through Codex's thread manager ([`register`]). `ragon exec` exits 1.
//!   In those apps only the turns on Ragon's own provider end so; another provider's waits are
//!   Codex's, as they were.
//! - `ragon exec`, where nobody may be watching, also ends when the node could not be reached for
//!   [`NETWORK_WAIT_ENV`] / `ragon_network_wait_seconds` (10 minutes; `0` is no limit). Elsewhere
//!   Codex shows that it waits for the network, and ending that stays with the person.
//! - A connection that is taken and then cut is no refusal: Codex gives up after its few retries. When
//!   none of them brought an answer, `ragon exec` ends that turn with the same line (tracker #1948).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::OnceLock;
use std::sync::PoisonError;
use std::sync::Weak;
use std::time::Duration;

use codex_core::ThreadManager;
use codex_core::config::Config;
use codex_extension_api::ExtensionEventSink;
use codex_extension_api::ExtensionFuture;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_extension_api::ExtensionWarning;
use codex_extension_api::ModelRequestContributor;
use codex_extension_api::ModelRequestInput;
use codex_extension_api::ModelRequestKind;
use codex_extension_api::ModelResponseInterceptor;
use codex_extension_api::ModelResponseStream;
use codex_extension_api::ResponseEvent;
use codex_extension_api::ThreadLifecycleContributor;
use codex_extension_api::ThreadStartInput;
use codex_extension_api::ThreadStopInput;
use codex_extension_api::TurnAbortInput;
use codex_extension_api::TurnErrorInput;
use codex_extension_api::TurnLifecycleContributor;
use codex_extension_api::TurnStopInput;
use codex_protocol::ThreadId;
use codex_protocol::protocol::CodexErrorInfo;
use codex_protocol::protocol::Op;
use futures::StreamExt;
use tokio::time::Instant;

use crate::loop_guard::Process;

/// Seconds `ragon exec` waits for a node it cannot reach; `0` waits for ever.
pub const NETWORK_WAIT_ENV: &str = "DREAMFERENCE_RAGON_NETWORK_WAIT";
/// The same in the user's Dreamference TOML file.
pub const NETWORK_WAIT_SETTING: &str = "ragon_network_wait_seconds";
const NETWORK_WAIT: Duration = Duration::from_secs(600);
const NOTICE: Duration = Duration::from_secs(30);
const TICK: Duration = Duration::from_secs(1);
/// A tick this late means the computer slept: that time does not count.
const SLEPT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Limits {
    /// The wait for an answer to start: the provider's idle timeout; `None` ends nothing.
    answer: Option<Duration>,
    /// The wait for a node that cannot be reached.
    network: Option<Duration>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    /// Nothing is asked of the node (a tool runs, or the turn is over).
    Idle,
    Sent(Instant),
    Answering,
    /// The last request failed; Codex tries again.
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Due {
    Nothing,
    Notice,
    Silent(Duration),
    Unreachable(Duration),
}

/// What one thread waits for.
#[derive(Debug)]
struct Wait {
    phase: Phase,
    /// The node's last event, or the first request since.
    heard: Instant,
    /// The first of the failures in a row that no answer has ended.
    failing: Option<Instant>,
    /// Tries in a row that ended before an answer's head.
    unanswered: u32,
    noticed: bool,
    ticked: Instant,
}

impl Wait {
    fn new(now: Instant) -> Self {
        Wait {
            phase: Phase::Idle,
            heard: now,
            failing: None,
            unanswered: 0,
            noticed: false,
            ticked: now,
        }
    }

    /// A request goes out: the first since a rest, or one more try.
    fn sent(&mut self, now: Instant) {
        if self.phase == Phase::Idle {
            (self.heard, self.ticked, self.failing, self.unanswered) = (now, now, None, 0);
        }
        self.phase = Phase::Sent(now);
    }

    fn failed(&mut self, now: Instant) {
        self.unanswered = if matches!(self.phase, Phase::Sent(_)) { self.unanswered + 1 } else { 0 };
        self.phase = Phase::Failed;
        self.failing.get_or_insert(now);
    }

    fn answering(&mut self) {
        self.phase = Phase::Answering;
        self.failing = None;
        self.unanswered = 0;
    }

    /// How long the node has been away when Codex gives the turn up with `error`; `None` when the node
    /// may have said why, which Codex then shows. What a node rejects is not tried again, so one failed
    /// try is no lost node; `Other` is also Codex's kind for a connection that was cut.
    fn given_up(&self, now: Instant, error: &CodexErrorInfo) -> Option<Duration> {
        let lost = matches!(
            error,
            CodexErrorInfo::Other
                | CodexErrorInfo::HttpConnectionFailed { http_status_code: None }
                | CodexErrorInfo::ResponseStreamConnectionFailed { http_status_code: None }
                | CodexErrorInfo::ResponseStreamDisconnected { http_status_code: None }
        );
        (lost && self.phase == Phase::Failed && self.unanswered >= 2)
            .then(|| now.saturating_duration_since(self.heard))
    }

    fn event(&mut self, now: Instant, last: bool) {
        self.heard = now;
        if last {
            self.phase = Phase::Idle;
        }
    }

    fn due(&mut self, now: Instant, limits: &Limits, queued: bool) -> Due {
        let gap = now - self.ticked;
        self.ticked = now;
        if gap > SLEPT {
            self.heard += gap;
            self.failing = self.failing.map(|at| at + gap);
            if let Phase::Sent(at) = self.phase {
                self.phase = Phase::Sent(at + gap);
            }
            return Due::Nothing;
        }
        // FrontDoor holds the request before the headers, so Codex's own SSE idle timer
        // has not started yet. Charge this interval only to the queue's deadline.
        if queued && let Phase::Sent(at) = self.phase {
            let pause = gap.min(now.saturating_duration_since(at));
            self.phase = Phase::Sent(at + pause);
            self.heard += pause;
            return Due::Nothing;
        }
        let since = |at: Instant| now.saturating_duration_since(at);
        let quiet = since(self.heard);
        if let (Phase::Failed, Some(limit), Some(at)) = (self.phase, limits.network, self.failing)
            && since(at) >= limit
        {
            return Due::Unreachable(quiet);
        }
        let silent = limits.answer.is_some_and(|limit| match self.phase {
            Phase::Sent(at) => since(at) >= limit,
            Phase::Answering => quiet >= limit * 2,
            Phase::Idle | Phase::Failed => false,
        });
        if silent {
            return Due::Silent(quiet);
        }
        if !self.noticed && quiet >= NOTICE {
            self.noticed = true;
            return Due::Notice;
        }
        Due::Nothing
    }
}

struct Thread {
    limits: Limits,
    node: String,
    /// The conversation a sub-agent's thread belongs to: what is shown, and what can be resumed.
    session: String,
    wait: Wait,
    /// A watcher runs; it outlives the short rests between a turn's requests.
    watched: bool,
}

struct Silence {
    sink: Arc<dyn ExtensionEventSink>,
    threads: Mutex<HashMap<String, Thread>>,
}

impl std::fmt::Debug for Silence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Silence")
    }
}

static PROCESS: OnceLock<Process> = OnceLock::new();
static MANAGERS: Mutex<Vec<Weak<ThreadManager>>> = Mutex::new(Vec::new());

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Says which surface this process is; one that is not told is taken for an app server.
pub(crate) fn configure(process: Process) {
    let _ = PROCESS.set(process);
}

/// Registers the app server's threads, so that a turn can be ended.
pub(crate) fn register(manager: &Weak<ThreadManager>) {
    let mut managers = locked(&MANAGERS);
    managers.retain(|known| known.strong_count() > 0);
    managers.push(manager.clone());
}

pub(crate) fn install(registry: &mut ExtensionRegistryBuilder<Config>) {
    let silence = Arc::new(Silence {
        sink: registry.event_sink(),
        threads: Mutex::default(),
    });
    registry.thread_lifecycle_contributor(silence.clone());
    registry.turn_lifecycle_contributor(silence.clone());
    registry.model_request_contributor(Arc::new(Requests(silence)));
}

/// The variable, else the file, else ten minutes; a value that is no number counts as absent.
fn network_wait(env: Option<&str>, file: Option<&toml::Table>) -> Option<Duration> {
    let seconds = env
        .and_then(|value| value.trim().parse::<u64>().ok())
        .or_else(|| file?.get(NETWORK_WAIT_SETTING)?.as_integer()?.try_into().ok())
        .unwrap_or(NETWORK_WAIT.as_secs());
    (seconds > 0).then(|| Duration::from_secs(seconds))
}

fn words(time: Duration) -> String {
    match time.as_secs() {
        seconds @ 0..120 => format!("{seconds} seconds"),
        seconds => format!("{} minutes", seconds / 60),
    }
}

const WAITING: &str = "Waiting for ";
const STOPPED: &str = "The turn was stopped: ";

/// Whether the terminal app prints this warning in the conversation (patch 0063). It only counts
/// the others in its bottom line, and the user would not learn why the turn waits or ended.
pub fn shown(warning: &str) -> bool {
    warning.starts_with(STOPPED) || (warning.starts_with(WAITING) && warning.contains(": nothing received for "))
}

/// The line for the user; extension warnings are cut at 256 bytes, so the command comes early.
fn line(due: Due, node: &str, session: &str) -> String {
    let node: String = node.chars().take(60).collect();
    match due {
        Due::Nothing => String::new(),
        Due::Notice => format!(
            "{WAITING}{node}: nothing received for {}. It may be busy with a long prompt or be gone.{}",
            words(NOTICE),
            // The web UI and the desktop app have their own button.
            if matches!(PROCESS.get(), Some(Process::Tui | Process::Exec)) {
                " Ctrl-C stops the turn."
            } else {
                ""
            }
        ),
        Due::Silent(time) => format!(
            "{STOPPED}{node} sent nothing for {}. When it is back: ragon resume {session}",
            words(time)
        ),
        Due::Unreachable(time) => format!(
            "{STOPPED}{node} could not be reached for {}. When it is back: ragon resume {session}",
            words(time)
        ),
    }
}

impl Silence {
    fn with(&self, thread: &str, change: impl FnOnce(&mut Wait)) {
        if let Some(entry) = locked(&self.threads).get_mut(thread) {
            change(&mut entry.wait);
        }
    }

    fn rest(&self, thread: &str) {
        self.with(thread, |wait| *wait = Wait::new(Instant::now()));
    }

    /// What is due for `thread`, with its node, its conversation and the threads whose turns end;
    /// `None` once it asks nothing of the node.
    ///
    /// A sub-agent's silence ends the whole turn, as in `exec`. The watcher that finds it puts every
    /// thread of the conversation to rest before it lets go of the lock, so no other one, a silent
    /// sibling's above all, says or ends the same again.
    fn look(&self, thread: &str) -> Option<(Due, String, String, Vec<String>)> {
        let mut threads = locked(&self.threads);
        let entry = threads.get_mut(thread)?;
        if entry.wait.phase == Phase::Idle {
            entry.watched = false;
            return None;
        }
        let now = Instant::now();
        let queued = matches!(entry.wait.phase, Phase::Sent(_)) && ragon_queue::is_waiting(thread, now);
        let due = entry.wait.due(now, &entry.limits, queued);
        let (node, session) = (entry.node.clone(), entry.session.clone());
        let mut members = Vec::new();
        if matches!(due, Due::Silent(_) | Due::Unreachable(_)) {
            for (id, entry) in threads.iter_mut().filter(|(_, entry)| entry.session == session) {
                entry.wait = Wait::new(Instant::now());
                members.push(id.clone());
            }
        }
        Some((due, node, session, members))
    }

    /// The last line for a turn of `ragon exec` that Codex gives up because the node never answered. A
    /// sub-agent's lost turn is its parent's to handle, and the parent asks the same node next.
    fn given_up(&self, thread: &str, error: &CodexErrorInfo) -> Option<String> {
        let threads = locked(&self.threads);
        let entry = threads.get(thread).filter(|entry| is_exec() && entry.session == thread)?;
        let time = entry.wait.given_up(Instant::now(), error)?;
        Some(line(Due::Unreachable(time), &entry.node, &entry.session))
    }

    /// Looks once a second until the thread asks nothing of the node any more.
    async fn watch(self: Arc<Self>, thread: String) {
        loop {
            tokio::time::sleep(TICK).await;
            let Some((due, node, session, members)) = self.look(&thread) else { return };
            let ends = !members.is_empty();
            // A program reading `exec --json` would take the notice for an error.
            if ends || (due == Due::Notice && !json_output()) {
                self.sink.emit_warning(ExtensionWarning {
                    message: line(due, &node, &session),
                    thread_id: session.clone(),
                    turn_id: None,
                });
            }
            if ends {
                if is_exec() {
                    interrupt().await;
                } else {
                    end_turns(&members).await;
                }
            }
        }
    }
}

fn is_exec() -> bool {
    PROCESS.get() == Some(&Process::Exec)
}

fn json_output() -> bool {
    is_exec() && std::env::args_os().any(|arg| arg == "--json" || arg == "--experimental-json")
}

/// Interrupts the running turn of each thread, as the user's own interrupt does.
async fn end_turns(threads: &[String]) {
    let managers: Vec<_> = locked(&MANAGERS).iter().filter_map(Weak::upgrade).collect();
    for id in threads.iter().filter_map(|id| ThreadId::from_string(id).ok()) {
        for manager in &managers {
            // Either fails only for a thread that is gone, and its turn with it.
            if let Ok(thread) = manager.get_thread(id).await {
                let _ = thread.submit(Op::Interrupt).await;
            }
        }
    }
}

/// Ends the turn of `ragon exec` the way Ctrl-C does: Codex interrupts it, keeps the session, exits 1.
#[cfg(unix)]
async fn interrupt() {
    // SAFETY: `raise` takes no pointer and fails only for a signal that does not exist; `exec` has its
    // Ctrl-C handler in place before a turn.
    let _ = unsafe { libc::raise(libc::SIGINT) };
}

/// Windows can send Ctrl-C only to a whole console, so there the process ends itself; the pause lets
/// the last line out.
#[cfg(not(unix))]
async fn interrupt() {
    tokio::time::sleep(TICK).await;
    std::process::exit(1);
}

impl ThreadLifecycleContributor<Config> for Silence {
    fn on_thread_start<'a>(&'a self, input: ThreadStartInput<'a, Config>) -> ExtensionFuture<'a, ()> {
        Box::pin(async move {
            let provider = &input.config.model_provider;
            let network = is_exec().then(|| {
                let file = crate::config_file()
                    .and_then(|path| std::fs::read_to_string(path).ok())
                    .and_then(|text| text.parse::<toml::Table>().ok());
                network_wait(std::env::var(NETWORK_WAIT_ENV).ok().as_deref(), file.as_ref())
            });
            let entry = Thread {
                limits: Limits {
                    answer: (is_exec() || input.config.model_provider_id == crate::PROVIDER)
                        .then(|| provider.stream_idle_timeout()),
                    network: network.flatten(),
                },
                node: crate::auth::node_label(provider.base_url.as_deref().unwrap_or_default()),
                session: input.session_store.level_id().to_string(),
                wait: Wait::new(Instant::now()),
                watched: false,
            };
            locked(&self.threads).insert(input.thread_store.level_id().to_string(), entry);
        })
    }

    fn on_thread_stop<'a>(&'a self, input: ThreadStopInput<'a>) -> ExtensionFuture<'a, ()> {
        locked(&self.threads).remove(input.thread_store.level_id());
        Box::pin(async {})
    }
}

impl TurnLifecycleContributor for Silence {
    fn on_turn_stop<'a>(&'a self, input: TurnStopInput<'a>) -> ExtensionFuture<'a, ()> {
        self.rest(input.thread_store.level_id());
        Box::pin(async {})
    }

    fn on_turn_abort<'a>(&'a self, input: TurnAbortInput<'a>) -> ExtensionFuture<'a, ()> {
        self.rest(input.thread_store.level_id());
        Box::pin(async {})
    }

    fn on_turn_error<'a>(&'a self, input: TurnErrorInput<'a>) -> ExtensionFuture<'a, ()> {
        let thread = input.thread_store.level_id();
        let message = self.given_up(thread, &input.error);
        self.rest(thread);
        Box::pin(async move {
            let Some(message) = message else { return };
            self.sink.emit_warning(ExtensionWarning {
                message,
                thread_id: thread.to_string(),
                turn_id: None,
            });
            // Codex would print its own error twice after this line. A program reading `--json` gets
            // the failed turn it knows.
            if !json_output() {
                interrupt().await;
                // The interrupt ends this turn here; should it not, Codex's error follows after all.
                tokio::time::sleep(TICK * 5).await;
            }
        })
    }
}

#[derive(Debug)]
struct Requests(Arc<Silence>);

impl ModelRequestContributor for Requests {
    fn request(&self, input: ModelRequestInput<'_>) -> Option<Box<dyn ModelResponseInterceptor>> {
        if input.kind != ModelRequestKind::Generation {
            return None;
        }
        let runtime = tokio::runtime::Handle::try_current().ok()?;
        let thread = input.thread_id.to_string();
        let start = {
            let mut threads = locked(&self.0.threads);
            let entry = threads.get_mut(&thread)?;
            entry.wait.sent(Instant::now());
            !std::mem::replace(&mut entry.watched, true)
        };
        if start {
            runtime.spawn(self.0.clone().watch(thread.clone()));
        }
        Some(Box::new(Attempt {
            silence: self.0.clone(),
            thread,
            open: true,
        }))
    }
}

/// What Codex makes of the answer's headers by itself, before the node has sent a byte of the answer:
/// every retry brings these, so they are no sign of life.
fn from_headers(event: &ResponseEvent) -> bool {
    matches!(
        event,
        ResponseEvent::ServerModel(_)
            | ResponseEvent::RateLimits(_)
            | ResponseEvent::ModelsEtag(_)
            | ResponseEvent::ServerReasoningIncluded(_)
    )
}

/// One request; dropped before its answer is complete, it has failed.
struct Attempt {
    silence: Arc<Silence>,
    thread: String,
    open: bool,
}

impl Drop for Attempt {
    fn drop(&mut self) {
        if self.open {
            self.silence.with(&self.thread, |wait| {
                // Not after the turn's end, which has put the wait to rest already.
                if wait.phase != Phase::Idle {
                    wait.failed(Instant::now());
                }
            });
        }
    }
}

impl ModelResponseInterceptor for Attempt {
    fn intercept(mut self: Box<Self>, stream: ModelResponseStream) -> ModelResponseStream {
        self.silence.with(&self.thread, Wait::answering);
        stream
            .inspect(move |event| {
                let last = match event {
                    Ok(event) if !from_headers(event) => {
                        matches!(event, ResponseEvent::Completed { .. })
                    }
                    _ => return,
                };
                self.open &= !last;
                self.silence.with(&self.thread, |wait| wait.event(Instant::now(), last));
            })
            .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits {
        answer: Some(Duration::from_secs(900)),
        network: Some(Duration::from_secs(600)),
    };

    /// Ticks once a second for `seconds` and returns what came due, with the second it did.
    fn run(wait: &mut Wait, from: Instant, seconds: std::ops::RangeInclusive<u64>, limits: &Limits) -> Vec<(u64, Due)> {
        seconds
            .map(|s| (s, wait.due(from + Duration::from_secs(s), limits, false)))
            .filter(|(_, due)| *due != Due::Nothing)
            .collect()
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn a_request_without_an_answer_is_noticed_once_and_ended_at_the_idle_timeout() {
        let t = Instant::now();
        let mut wait = Wait::new(t);
        wait.sent(t);
        assert_eq!(
            run(&mut wait, t, 1..=900, &LIMITS),
            [(30, Due::Notice), (900, Due::Silent(secs(900)))]
        );
    }

    #[test]
    fn without_a_limit_for_the_answer_a_silent_node_is_only_noticed() {
        let limits = Limits { answer: None, network: None };
        let t = Instant::now();
        let mut wait = Wait::new(t);
        wait.sent(t);
        assert_eq!(run(&mut wait, t, 1..=2000, &limits), [(30, Due::Notice)]);
        wait.answering();
        assert_eq!(run(&mut wait, t, 2001..=4000, &limits), []);
    }

    #[test]
    fn a_slow_first_event_inside_the_limit_ends_nothing() {
        let t = Instant::now();
        let mut wait = Wait::new(t);
        wait.sent(t);
        assert_eq!(run(&mut wait, t, 1..=890, &LIMITS), [(30, Due::Notice)]);
        wait.answering();
        wait.event(t + secs(890), false);
        assert_eq!(run(&mut wait, t, 891..=1700, &LIMITS), []);
        wait.event(t + secs(1700), true);
        assert_eq!(wait.phase, Phase::Idle);
    }

    #[test]
    fn an_answer_that_falls_silent_ends_across_codexs_own_retries() {
        let t = Instant::now();
        let mut wait = Wait::new(t);
        wait.sent(t);
        wait.answering();
        wait.event(t, false);
        run(&mut wait, t, 1..=900, &LIMITS);
        // Codex's idle timer fires and it asks again; the node takes the request and says nothing.
        wait.failed(t + secs(900));
        wait.sent(t + secs(901));
        wait.answering();
        assert_eq!(
            run(&mut wait, t, 901..=1800, &LIMITS),
            [(1800, Due::Silent(secs(1800)))]
        );
    }

    #[test]
    fn a_node_that_refuses_ends_the_turn_at_its_limit_and_never_without_one() {
        for (network, expected) in [
            (
                LIMITS.network,
                vec![(30, Due::Notice), (601, Due::Unreachable(secs(601)))],
            ),
            (None, vec![(30, Due::Notice)]),
        ] {
            let limits = Limits { network, ..LIMITS };
            let t = Instant::now();
            let mut wait = Wait::new(t);
            let mut seen = Vec::new();
            for s in 1..=601 {
                // Every minute one more try, refused at once.
                if s % 60 == 1 {
                    wait.sent(t + secs(s - 1));
                    wait.failed(t + secs(s));
                }
                seen.extend(run(&mut wait, t, s..=s, &limits));
            }
            assert_eq!(seen, expected);
        }
    }

    #[test]
    fn a_turn_given_up_after_unanswered_tries_only_is_a_lost_node() {
        let start = Instant::now();
        let cut = CodexErrorInfo::Other;
        let mut wait = Wait::new(start);
        wait.sent(start);
        wait.failed(start + secs(1));
        assert_eq!(wait.given_up(start + secs(1), &cut), None, "a rejected request is not tried again");
        wait.sent(start + secs(2));
        wait.failed(start + secs(3));
        assert_eq!(wait.given_up(start + secs(3), &cut), Some(secs(3)));
        let status = CodexErrorInfo::HttpConnectionFailed { http_status_code: Some(502) };
        assert_eq!(wait.given_up(start + secs(3), &status), None, "the node's own answer is shown");
        wait.sent(start + secs(4));
        wait.answering();
        wait.failed(start + secs(5));
        assert_eq!(wait.given_up(start + secs(5), &cut), None, "the last try was answered");
    }

    #[test]
    fn a_sub_agents_silence_ends_its_whole_conversation_and_no_other() {
        let thread = |session: &str| {
            let mut wait = Wait::new(Instant::now());
            wait.sent(Instant::now());
            let (session, node) = (session.to_string(), String::new());
            let limits = Limits { answer: Some(Duration::ZERO), network: None };
            Thread { limits, node, session, wait, watched: true }
        };
        let silence = Silence {
            sink: Arc::new(codex_extension_api::NoopExtensionEventSink),
            threads: Mutex::new(HashMap::from([
                ("root".to_string(), thread("root")),
                ("agent".to_string(), thread("root")),
                ("other".to_string(), thread("other")),
            ])),
        };
        let (due, _, session, mut ended) = silence.look("agent").unwrap();
        assert!(matches!(due, Due::Silent(_)) && session == "root");
        ended.sort();
        assert_eq!(ended, ["agent", "root"]);
        let threads = locked(&silence.threads);
        assert_eq!(threads["agent"].wait.phase, Phase::Idle);
        assert!(matches!(threads["other"].wait.phase, Phase::Sent(_)));
    }

    /// Keeps what is said, and takes longer over each line than the other watcher's next look.
    #[derive(Default)]
    struct SlowSink(Mutex<Vec<String>>);

    impl ExtensionEventSink for SlowSink {
        fn emit(&self, _event: codex_protocol::protocol::Event) {}

        fn emit_warning(&self, warning: ExtensionWarning) {
            locked(&self.0).push(warning.message);
            std::thread::sleep(TICK * 3);
        }
    }

    #[test]
    fn two_sub_agents_that_fall_silent_together_end_their_conversation_once() {
        let thread = || {
            let mut wait = Wait::new(Instant::now());
            wait.sent(Instant::now());
            let (session, node) = ("root".to_string(), "box".to_string());
            let limits = Limits { answer: Some(Duration::ZERO), network: None };
            Thread { limits, node, session, wait, watched: true }
        };
        let sink = Arc::new(SlowSink::default());
        let silence = Arc::new(Silence {
            sink: sink.clone(),
            threads: Mutex::new(HashMap::from([("one".to_string(), thread()), ("two".to_string(), thread())])),
        });
        // Each watcher on a thread of its own, so that one looks while the other speaks.
        let watchers = ["one", "two"].map(|id| {
            let silence = silence.clone();
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
                runtime.block_on(silence.watch(id.to_string()));
            })
        });
        for watcher in watchers {
            watcher.join().unwrap();
        }
        let said = locked(&sink.0);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(shown(&said[0]), "{said:?}");
    }

    #[test]
    fn time_asleep_does_not_count() {
        let t = Instant::now();
        let mut wait = Wait::new(t);
        wait.sent(t);
        run(&mut wait, t, 1..=5, &LIMITS);
        assert_eq!(run(&mut wait, t, 5000..=5024, &LIMITS), []);
        assert_eq!(run(&mut wait, t, 5025..=5025, &LIMITS), [(5025, Due::Notice)]);
    }

    #[test]
    fn the_limit_for_exec_comes_from_the_variable_then_the_file_then_ten_minutes() {
        let file: toml::Table = "ragon_network_wait_seconds = 90".parse().unwrap();
        assert_eq!(network_wait(Some("5"), Some(&file)), Some(secs(5)));
        assert_eq!(network_wait(Some("soon"), Some(&file)), Some(secs(90)));
        assert_eq!(network_wait(None, None), Some(secs(600)));
        assert_eq!(network_wait(Some("0"), Some(&file)), None);
    }

    #[test]
    fn the_last_line_names_the_node_and_the_way_back_within_codexs_cut() {
        let thread = "0199b3f2-0000-7000-8000-000000000000";
        for due in [Due::Silent(secs(1800)), Due::Unreachable(secs(600)), Due::Notice] {
            let text = line(due, &"n".repeat(300), thread);
            assert!(text.len() <= 256, "{text}");
            assert!(shown(&text), "{text}");
            assert!(
                due == Due::Notice || text.ends_with(&format!("ragon resume {thread}")),
                "{text}"
            );
        }
        assert!(line(Due::Unreachable(secs(600)), "box", "id").contains("box could not be reached for 10 minutes"));
        assert!(!shown("Waiting for a skill to load"));
    }
}
