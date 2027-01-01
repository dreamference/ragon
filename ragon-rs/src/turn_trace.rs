//! The spans of a turn in the process that runs it (specs/DREAMFERENCE_OBSERVABILITY.md O2, O3, §2.1).
//!
//! In the app-server a turn is recorded when its `turn/start` request names a trace: the desktop app's
//! main process and `ragon web` do, in the request's `trace` field. The span is `app-server.turn`, a
//! child of the one the request names. In the terminal app and `ragon exec` ([`configure`]) every turn
//! is taken in here, so it gets a trace of its own, with the root `cli.turn` or `cli.exec`.
//!
//! Patch 0056 calls this file at three places of the app-server code, which the terminal app and
//! `exec` run too: when the request is about to be submitted ([`received`]), when the turn has its id
//! ([`Received::started`]) and when the turn ends ([`ended`]). In between, `turn_trace_hooks.rs`
//! reports the turn's model requests and tool calls. A span holds the outcome and a word for the kind
//! of error, never a message, a name of a tool or a model.
//!
//! The trace stays in this process: no request header, environment variable or child process gets it.
//! `[features] telemetry` of the user's configuration is read when a turn is taken in; off, nothing is
//! made. The app-server's peer is a process of the same account or an authenticated Ragon service, so
//! its trace may be continued.
//!
//! A record says that it may leave the machine ([`Record::exportable`]) only when this process knew the
//! air gap of its turn, in every folder the turn may work in, and it was off from before the turn was
//! submitted until the record is made ([`Received::works_in`]). Otherwise the record stays local.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ragon_airgapped::Open;
use ragon_log::telemetry::{
    self, ErrorKind, Operation, Outcome, Producer, Record, TraceContext,
};
use serde_json::Value;

/// Turns followed at once; the oldest is let go beyond it.
const OPEN_MAX: usize = 256;
/// Model requests, and tool calls, followed at once in one turn; more are not recorded.
const CALLS_MAX: usize = 256;
/// How long the end of an `exec` turn waits for the writer: the process ends right after it.
const LAST_FLUSH: Duration = Duration::from_millis(250);

pub(crate) type Ending = (Outcome, Option<ErrorKind>);

struct Span {
    own: TraceContext,
    ts: u64,
    start: Instant,
}

/// One answer the turn waits for from the model, with every attempt at it.
struct Call {
    span: Span,
    attempts: u32,
    /// The attempt under way, by its number in [`State::next`].
    running: Option<(u64, Span)>,
    /// An attempt that ended without a word, and after how long. What comes next says why: a new
    /// attempt, or the end of the turn.
    lost: Option<(Span, u64)>,
}

struct Turn {
    ticket: u64,
    thread: String,
    /// `None` until the submitted request has its answer. A message that steers a running turn has a
    /// span of its own under that turn's id.
    id: Option<String>,
    operation: (&'static str, &'static str),
    parent: Option<TraceContext>,
    span: Span,
    calls: Vec<Call>,
    tools: Vec<(String, Span)>,
    /// The air gap where the turn works, at each time it was asked; `None` where it was not off.
    open: Vec<Option<Open>>,
}

impl Turn {
    /// Asked with an id only: by then the folder is the one the turn itself brought along.
    fn may_leave(&self) -> bool {
        let still = |open: &Option<Open>| open.as_ref().is_some_and(Open::still);
        self.id.is_some() && !self.open.is_empty() && self.open.iter().all(still)
    }
}

#[derive(Default)]
struct State {
    producers: Vec<(&'static str, Producer)>,
    next: u64,
    turns: VecDeque<Turn>,
    /// The turns that ended while a request had no answer yet.
    ended: Vec<(String, Ending)>,
}

pub(crate) struct Tracer {
    /// The config file and the writer's directory; `None` for an account without a home.
    place: Option<(PathBuf, PathBuf)>,
    /// The root operation of a process whose user types the turns.
    root: OnceLock<&'static str>,
    state: Mutex<State>,
}

pub(crate) static TRACER: LazyLock<Tracer> =
    LazyLock::new(|| Tracer::new(telemetry::default_config().zip(telemetry::default_dir())));

/// A turn about to be submitted; dropped without an id, it ended in an error of this process.
pub struct Received<'a> {
    tracer: &'a Tracer,
    ticket: Option<u64>,
}

/// Says that this process takes its turns from the terminal (`cli.turn`) or as `exec` (`cli.exec`).
/// Not called for the app-server, whose turns come from another program.
pub(crate) fn configure(root: &'static str) {
    let _ = TRACER.root.set(root);
}

/// Starts the span of a turn of `thread` whose request names the trace `traceparent`.
pub fn received(thread: &str, traceparent: Option<&str>) -> Received<'static> {
    TRACER.received(thread, traceparent)
}

/// The turn `id` ended. `how` gives its status and Codex's error code, `[status, code]`, as the
/// protocol writes them; it is asked only while a turn is traced.
pub fn ended(id: &str, how: impl FnOnce() -> Value) {
    TRACER.ended(id, how);
}

impl Received<'_> {
    /// Notes the air gap in the folders of the turn's thread. Called before the turn is submitted and
    /// again when it has started, because its request may have named another folder.
    pub fn works_in(self, thread: &codex_core::ThreadConfigSnapshot) -> Self {
        // One environment works in the folder below; with more of them the others are not known here.
        let known = thread.environment_selections().len() <= 1;
        let parent = thread.parent_thread_id.map(|id| id.to_string());
        self.works_at(known.then(|| thread.cwd().as_path()), parent.as_deref())
    }

    fn works_at(self, folder: Option<&Path>, parent: Option<&str>) -> Self {
        if let Some(ticket) = self.ticket {
            self.tracer.works_at(ticket, folder, parent);
        }
        self
    }

    pub fn started(mut self, id: &str) {
        if let Some(ticket) = self.ticket.take() {
            self.tracer.state().started(ticket, id);
        }
    }
}

impl Drop for Received<'_> {
    fn drop(&mut self) {
        if let Some(ticket) = self.ticket.take() {
            let how = (Outcome::Error, Some(ErrorKind::Internal));
            self.tracer.state().finish(|turn| turn.ticket == ticket, how);
        }
    }
}

impl Span {
    fn new(own: std::io::Result<TraceContext>) -> Option<Span> {
        Some(Span {
            own: own.ok()?,
            ts: SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_nanos() as u64,
            start: Instant::now(),
        })
    }

    fn elapsed(&self) -> u64 {
        self.start.elapsed().as_nanos() as u64
    }
}

impl Tracer {
    pub(crate) fn new(place: Option<(PathBuf, PathBuf)>) -> Tracer {
        Tracer {
            place,
            root: OnceLock::new(),
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn received(&self, thread: &str, traceparent: Option<&str>) -> Received<'_> {
        // An untraced turn of the app-server touches neither the file nor the lock.
        let (operation, parent) = match self.root.get() {
            // The user's own program: a trace that something else put on the request is not taken.
            Some(root) => (("launcher", *root), None),
            None => (
                ("app-server", "app-server.turn"),
                traceparent.and_then(TraceContext::parse),
            ),
        };
        let traced = operation.0 == "launcher" || parent.is_some();
        Received {
            tracer: self,
            ticket: traced.then(|| self.begin(thread, operation, parent)).flatten(),
        }
    }

    fn begin(
        &self,
        thread: &str,
        operation: (&'static str, &'static str),
        parent: Option<TraceContext>,
    ) -> Option<u64> {
        let (config, dir) = self.place.as_ref()?;
        let on = telemetry::enabled_in(config);
        let mut state = self.state();
        if !on {
            state.producers.clear();
            state.turns.clear();
            state.ended.clear();
            return None;
        }
        // Model requests and tool calls are the launcher's operations, in the app-server too.
        for component in ["launcher", operation.0] {
            if state.producers.iter().all(|(name, _)| *name != component) {
                state.producers.push((component, Producer::start(true, component, dir).ok()?));
            }
        }
        let span = Span::new(parent.map_or_else(TraceContext::root, |parent| parent.child()))?;
        let ticket = state.number();
        state.turns.push_back(Turn {
            ticket,
            thread: thread.to_string(),
            id: None,
            operation,
            parent,
            span,
            calls: Vec::new(),
            tools: Vec::new(),
            open: Vec::new(),
        });
        if state.turns.len() > OPEN_MAX {
            state.turns.pop_front();
        }
        Some(ticket)
    }

    fn works_at(&self, ticket: u64, folder: Option<&Path>, parent: Option<&str>) {
        // Read only for an export that is switched on; without it no record is marked.
        let export = self.place.as_ref().is_some_and(|(config, _)| telemetry::export_enabled_in(config));
        let mut state = self.state();
        if let Some(turn) = state.turns.iter_mut().find(|turn| turn.ticket == ticket) {
            let ids: Vec<&str> = std::iter::once(turn.thread.as_str()).chain(parent).collect();
            let known = folder.filter(|_| export && crate::airgapped::open_at_launch());
            turn.open.push(known.and_then(|folder| Open::now(&ids, &[folder])));
        }
    }

    pub(crate) fn ended(&self, id: &str, how: impl FnOnce() -> Value) {
        let mut state = self.state();
        if state.turns.is_empty() {
            return;
        }
        let how = ending(&how());
        if state.turns.iter().any(|turn| turn.id.is_none()) {
            state.ended.push((id.to_string(), how));
        }
        state.finish(|turn| turn.id.as_deref() == Some(id), how);
        if self.root.get() == Some(&"cli.exec") {
            for (_, producer) in &state.producers {
                producer.flush(LAST_FLUSH);
            }
        }
    }

    /// An attempt at a model answer in `thread` begins. Its number, if its turn is traced.
    pub(crate) fn asked(&self, thread: &str) -> Option<u64> {
        let mut state = self.state();
        let number = state.number();
        let turn = state.turn(thread)?;
        let (turn_span, may) = (turn.span.own, turn.may_leave());
        // A call without an attempt under way is one whose last attempt failed: this is its retry.
        let at = match turn.calls.iter().position(|call| call.running.is_none()) {
            Some(at) => at,
            None if turn.calls.len() >= CALLS_MAX => return None,
            None => {
                turn.calls.push(Call {
                    span: Span::new(turn_span.child())?,
                    attempts: 0,
                    running: None,
                    lost: None,
                });
                turn.calls.len() - 1
            }
        };
        let call = &mut turn.calls[at];
        let attempt = Span::new(call.span.own.child())?;
        let (parent, before) = (call.span.own, call.attempts);
        call.attempts += 1;
        call.running = Some((number, attempt));
        if let Some((span, elapsed)) = call.lost.take() {
            state.attempt(&parent, &span, before, elapsed, (Outcome::Error, None), may);
        }
        Some(number)
    }

    /// The attempt `number` ended. `None`: nobody said how. `last`: no other attempt follows it.
    pub(crate) fn answered(&self, number: u64, how: Option<Ending>, last: bool) {
        let mut state = self.state();
        let is_it = |call: &Call| call.running.as_ref().is_some_and(|(n, _)| *n == number);
        let Some((turn, at)) = state
            .turns
            .iter_mut()
            .find_map(|turn| turn.calls.iter().position(is_it).map(|at| (turn, at)))
        else {
            return;
        };
        let call = &mut turn.calls[at];
        let Some((_, span)) = call.running.take() else {
            return;
        };
        let (elapsed, parent, attempts) = (span.elapsed(), call.span.own, call.attempts);
        let Some(how) = how else {
            call.lost = Some((span, elapsed));
            return;
        };
        let over = last.then(|| (turn.span.own, turn.calls.remove(at)));
        let may = turn.may_leave();
        state.attempt(&parent, &span, attempts, elapsed, how, may);
        if let Some((turn, call)) = over {
            state.record(("launcher", "model.call"), Some(&turn), &call.span, call.span.elapsed(), None, how, may);
        }
    }

    /// The tool call `id` of `thread` begins; a second word about the same call changes nothing.
    pub(crate) fn tool_begins(&self, thread: &str, id: &str) {
        let mut state = self.state();
        let Some(turn) = state.turn(thread) else {
            return;
        };
        if turn.tools.len() < CALLS_MAX
            && turn.tools.iter().all(|(known, _)| known != id)
            && let Some(span) = Span::new(turn.span.own.child())
        {
            turn.tools.push((id.to_string(), span));
        }
    }

    pub(crate) fn tool_ends(&self, thread: &str, id: &str, how: Ending) {
        let mut state = self.state();
        let Some(turn) = state.turn(thread) else {
            return;
        };
        if let Some(at) = turn.tools.iter().position(|(known, _)| known == id) {
            let (parent, may, (_, span)) = (turn.span.own, turn.may_leave(), turn.tools.remove(at));
            state.record(("launcher", "tool.call"), Some(&parent), &span, span.elapsed(), None, how, may);
        }
    }
}

impl State {
    fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// The traced turn `thread` is in: the oldest one, whose id a steering message shares.
    fn turn(&mut self, thread: &str) -> Option<&mut Turn> {
        self.turns.iter_mut().find(|turn| turn.thread == thread)
    }

    fn started(&mut self, ticket: u64, id: &str) {
        if let Some(turn) = self.turns.iter_mut().find(|turn| turn.ticket == ticket) {
            turn.id = Some(id.to_string());
        }
        if let Some((_, how)) = self.ended.iter().find(|(turn, _)| turn == id) {
            let how = *how;
            self.finish(|turn| turn.ticket == ticket, how);
        }
        self.forget_endings();
    }

    /// The early endings are kept while a request has no answer.
    fn forget_endings(&mut self) {
        if self.turns.iter().all(|turn| turn.id.is_some()) {
            self.ended.clear();
        }
    }

    /// Ends the turns `which` picks, with everything in them that is still open.
    fn finish(&mut self, which: impl Fn(&Turn) -> bool, how: Ending) {
        let (over, open): (VecDeque<_>, VecDeque<_>) =
            std::mem::take(&mut self.turns).into_iter().partition(which);
        self.turns = open;
        // What a completed turn left behind was given up by it.
        let rest = if how.0 == Outcome::Ok { (Outcome::Cancelled, None) } else { how };
        for turn in over {
            let (own, may) = (turn.span.own, turn.may_leave());
            for call in turn.calls {
                let running = call.running.map(|(_, span)| (span.elapsed(), span));
                let lost = call.lost.map(|(span, elapsed)| (elapsed, span));
                for (elapsed, span) in running.into_iter().chain(lost) {
                    self.attempt(&call.span.own, &span, call.attempts, elapsed, rest, may);
                }
                let elapsed = call.span.elapsed();
                self.record(("launcher", "model.call"), Some(&own), &call.span, elapsed, None, rest, may);
            }
            for (_, span) in turn.tools {
                self.record(("launcher", "tool.call"), Some(&own), &span, span.elapsed(), None, rest, may);
            }
            let elapsed = turn.span.elapsed();
            self.record(turn.operation, turn.parent.as_ref(), &turn.span, elapsed, None, how, may);
        }
        self.forget_endings();
    }

    fn attempt(&self, parent: &TraceContext, span: &Span, attempt: u32, elapsed: u64, how: Ending, may: bool) {
        let operation = if attempt > 1 { "provider.retry" } else { "provider.dispatch" };
        self.record(("launcher", operation), Some(parent), span, elapsed, Some(attempt), how, may);
    }

    #[allow(clippy::too_many_arguments)]
    fn record(
        &self,
        (component, operation): (&str, &str),
        parent: Option<&TraceContext>,
        span: &Span,
        elapsed: u64,
        attempt: Option<u32>,
        (outcome, kind): Ending,
        may_leave: bool,
    ) {
        let (Some((_, producer)), Some(operation)) = (
            self.producers.iter().find(|(name, _)| *name == component),
            Operation::registered(component, operation),
        ) else {
            return;
        };
        let mut record = Record::span(operation, &span.own, parent, span.ts, elapsed, outcome).exportable(may_leave);
        if let Some(attempt) = attempt {
            record = record.attempt(attempt);
        }
        if let Some(kind) = kind {
            record = record.error_kind(kind);
        }
        producer.emit(&record);
    }
}

/// The outcome for `[status, code]`. The code is a word, or an object with that word as its key; what
/// this table does not know is `internal`.
fn ending(how: &Value) -> Ending {
    let code = &how[1];
    let code = code
        .as_str()
        .or_else(|| code.as_object()?.keys().next().map(String::as_str))
        .unwrap_or_default();
    match how[0].as_str() {
        Some("completed") => return (Outcome::Ok, None),
        Some("interrupted") => return (Outcome::Cancelled, None),
        _ => {}
    }
    let kind = match code {
        "contextWindowExceeded" | "sessionBudgetExceeded" | "usageLimitExceeded"
        | "rateLimitExceeded" | "serverOverloaded" => ErrorKind::ResourceExhausted,
        "httpConnectionFailed" | "responseStreamConnectionFailed" | "flexUnavailable" => {
            ErrorKind::Unavailable
        }
        "internalServerError" | "responseStreamDisconnected" | "responseTooManyFailedAttempts" => {
            ErrorKind::UpstreamError
        }
        "unauthorized" => ErrorKind::NotAuthorized,
        "badRequest" => ErrorKind::InvalidRequest,
        _ => ErrorKind::Internal,
    };
    (Outcome::Error, Some(kind))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry_store::{Store, records};
    use serde_json::json;
    use std::path::Path;

    const IPC: &str = "00-01010101010101010101010101010101-0303030303030303-01";

    fn tracer(home: &Path, on: bool) -> Tracer {
        let config = home.join("config.toml");
        std::fs::write(&config, format!("[features]\ntelemetry = {on}\n")).unwrap();
        Tracer::new(Some((config, home.join("t"))))
    }

    /// The records the real store holds, once there are `n`.
    fn stored(home: &Path, n: usize) -> Vec<Value> {
        for _ in 0..200 {
            let found = records(&home.join("t"));
            if found.len() >= n {
                return found;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the store does not hold {n} records");
    }

    /// Whether the level was known to be off at each time the turn `id` said where it works.
    fn looks(tracer: &Tracer, id: &str) -> Vec<bool> {
        let state = tracer.state();
        let turn = state.turns.iter().find(|turn| turn.id.as_deref() == Some(id)).unwrap();
        turn.open.iter().map(Option::is_some).collect()
    }

    #[test]
    fn only_a_turn_whose_folder_was_never_air_gapped_says_that_it_may_leave() {
        if !crate::launcher_test_home::in_quiet_child(&crate::quiet_folder::quiet_base()) {
            return;
        }
        crate::airgapped::note_launch_level(ragon_airgapped::Level::Off);
        let home = tempfile::tempdir().unwrap();
        let _writer = Store::start(&home.path().join("t"));
        let tracer = tracer(home.path(), true);
        std::fs::write(home.path().join("config.toml"), "[features]\ntelemetry = true\ntelemetry_export = true\n").unwrap();
        let folder = |name: &str, level: &str| {
            let folder = home.path().join(name);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("dreamference.toml"), format!("ragon_airgapped = \"{level}\"\n")).unwrap();
            folder
        };
        let (off, on, changes) = (folder("off", "off"), folder("on", "on"), folder("changes", "off"));
        let marked = |n: usize| stored(home.path(), n)[n - 1].get("exportable").is_some();
        let turn = |id: &str, places: [Option<&Path>; 2]| {
            let [before, after] = places;
            tracer.received("t1", Some(IPC)).works_at(before, None).works_at(after, None).started(id);
        };
        let end = |id: &str| tracer.ended(id, || json!(["completed", null]));

        turn("u1", [Some(&off), Some(&off)]);
        end("u1");
        assert!(marked(1), "the completed open turn is exportable");
        // The request brought another folder; one nobody knows; one that changed for a moment. What keeps
        // each of them local is that alone: every other look knew that the level was off.
        turn("u2", [Some(&off), Some(&on)]);
        assert_eq!(looks(&tracer, "u2"), [true, false]);
        end("u2");
        assert!(!marked(2));
        turn("u3", [Some(&off), None]);
        assert_eq!(looks(&tracer, "u3"), [true, false]);
        end("u3");
        assert!(!marked(3));
        turn("u4", [Some(&changes), Some(&changes)]);
        assert_eq!(looks(&tracer, "u4"), [true, true]);
        folder("changes", "on");
        std::thread::sleep(Duration::from_millis(20));
        folder("changes", "off");
        end("u4");
        assert!(!marked(4));
        tracer.received("t1", Some(IPC)).started("u5");
        end("u5");
        assert!(!marked(5), "nobody said where it works");
    }

    /// #6560: a look that does not settle says nothing, so its turn stays local, whatever the level is.
    #[test]
    fn a_turn_whose_look_does_not_settle_stays_local() {
        if !crate::launcher_test_home::in_quiet_child(&crate::quiet_folder::quiet_base()) {
            return;
        }
        crate::airgapped::note_launch_level(ragon_airgapped::Level::Off);
        let home = tempfile::tempdir().unwrap();
        let _writer = Store::start(&home.path().join("t"));
        let tracer = tracer(home.path(), true);
        std::fs::write(home.path().join("config.toml"), "[features]\ntelemetry = true\ntelemetry_export = true\n").unwrap();
        let busy = home.path().join("busy");
        let folder = busy.join("works-here");
        std::fs::create_dir_all(&folder).unwrap();
        let turn = |n: usize| {
            let id = format!("u{n}");
            tracer.received("t1", Some(IPC)).works_at(Some(&folder), None).started(&id);
            let settled = looks(&tracer, &id) == [true];
            tracer.ended(&id, || json!(["completed", null]));
            (settled, stored(home.path(), n)[n - 1].get("exportable").is_some())
        };
        assert_eq!(turn(1), (true, true), "nothing else is in the way");
        crate::quiet_folder::beside_a_busy_program(&busy, || {
            // A look between two of the other program's changes settles, and that turn may leave.
            let unsettled = (2..200).map(turn).find(|(settled, _)| !settled);
            assert_eq!(unsettled, Some((false, false)));
        });
    }

    /// #6560: whatever other programs do in the temporary folder, and without a pause.
    #[test]
    fn a_busy_temporary_folder_keeps_no_open_turn_from_its_mark() {
        let temporary = std::env::temp_dir();
        crate::quiet_folder::beside_a_busy_program(&temporary, || {
            for case in [
                "only_a_turn_whose_folder_was_never_air_gapped_says_that_it_may_leave",
                "a_user_level_air_gap_that_came_and_went_in_a_turn_keeps_the_turn_local",
            ] {
                let name = format!("turn_trace::tests::{case}");
                crate::launcher_test_home::start(&name, &temporary, Duration::from_secs(120), false);
            }
        });
    }

    /// #1703. Each test here has a home folder of its own (`test_home.rs`), with no user-level file.
    #[test]
    fn a_user_level_air_gap_that_came_and_went_in_a_turn_keeps_the_turn_local() {
        if !crate::launcher_test_home::in_quiet_child(&crate::quiet_folder::quiet_base()) {
            return;
        }
        crate::airgapped::note_launch_level(ragon_airgapped::Level::Off);
        let home = tempfile::tempdir().unwrap();
        let _writer = Store::start(&home.path().join("t"));
        let tracer = tracer(home.path(), true);
        std::fs::write(home.path().join("config.toml"), "[features]\ntelemetry = true\ntelemetry_export = true\n").unwrap();
        let folder = home.path().join("works-here");
        std::fs::create_dir_all(&folder).unwrap();
        let policy = ragon_airgapped::user_config_file().unwrap();
        assert!(!policy.exists());
        std::fs::create_dir_all(policy.parent().unwrap()).unwrap();

        for (n, air_gapped) in [(1, false), (2, true), (3, false)] {
            let id = format!("u{n}");
            tracer.received("t1", Some(IPC)).works_at(Some(&folder), None).works_at(Some(&folder), None).started(&id);
            assert_eq!(looks(&tracer, &id), [true, true], "turn {n}");
            std::thread::sleep(Duration::from_millis(20));
            if air_gapped {
                std::fs::write(&policy, "ragon_airgapped = \"on\"\n").unwrap();
                std::fs::remove_file(&policy).unwrap();
            }
            tracer.ended(&id, || json!(["completed", null]));
            let marked = stored(home.path(), n)[n - 1].get("exportable").is_some();
            assert_eq!(marked, !air_gapped, "turn {n}");
        }
    }

    #[test]
    fn a_traced_turn_is_a_child_of_the_span_its_request_names() {
        let home = tempfile::tempdir().unwrap();
        let _writer = Store::start(&home.path().join("t"));
        let tracer = tracer(home.path(), true);
        tracer.received("t1", Some(IPC)).started("u1");
        tracer.ended("another", || json!(["completed", null]));
        tracer.ended("u1", || json!(["completed", null]));
        let early = tracer.received("t1", Some(IPC));
        tracer.ended("u2", || json!(["failed", { "httpConnectionFailed": { "httpStatusCode": null } }]));
        early.started("u2");
        tracer.received("t1", Some(IPC)).started("u3");
        tracer.ended("u3", || json!(["interrupted", null]));
        drop(tracer.received("t1", Some(IPC)));

        let records = stored(home.path(), 4);
        let short = |r: &Value| [r["outcome"].clone(), r["error_kind"].clone()];
        assert_eq!(
            records.iter().map(short).collect::<Vec<_>>(),
            [
                [json!("ok"), Value::Null],
                [json!("error"), json!("unavailable")],
                [json!("cancelled"), Value::Null],
                [json!("error"), json!("internal")],
            ]
        );
        for record in &records {
            assert_eq!(record["operation"], "app-server.turn");
            assert_eq!(record["trace_id"], "01010101010101010101010101010101");
            assert_eq!(record["parent_span_id"], "0303030303030303");
            assert_ne!(record["span_id"], record["parent_span_id"]);
        }
        let state = tracer.state();
        assert_eq!((state.turns.len(), state.ended.len()), (0, 0));
    }

    #[test]
    fn a_turn_without_a_trace_or_with_the_switch_off_leaves_nothing() {
        let home = tempfile::tempdir().unwrap();
        for (on, header) in [(true, None), (true, Some("00-0-0-01")), (false, Some(IPC))] {
            let tracer = tracer(home.path(), on);
            tracer.received("t1", header).started("u1");
            tracer.ended("u1", || panic!("nothing is traced"));
            assert!(tracer.asked("t1").is_none());
            assert!(tracer.state().producers.is_empty());
        }
        assert!(!home.path().join("t").exists());
    }

    /// A tracer of a process whose turns are `root`'s.
    fn entry(home: &Path, on: bool, root: &'static str) -> Tracer {
        let tracer = tracer(home, on);
        tracer.root.set(root).unwrap();
        tracer
    }

    fn of<'a>(records: &'a [Value], operation: &str) -> Vec<&'a Value> {
        records.iter().filter(|r| r["operation"] == operation).collect()
    }

    const OK: Ending = (Outcome::Ok, None);

    #[test]
    fn an_exec_turn_is_one_trace_with_its_retry_as_a_child_span_of_its_own() {
        let home = tempfile::tempdir().unwrap();
        let _writer = Store::start(&home.path().join("t"));
        let tracer = entry(home.path(), true, "cli.exec");
        // The trace of something else on the request does not name this one.
        tracer.received("t1", Some(IPC)).started("u1");
        let failed = tracer.asked("t1").unwrap();
        let how = (Outcome::Error, Some(ErrorKind::UpstreamError));
        tracer.answered(failed, Some(how), false);
        let silent = tracer.asked("t1").unwrap();
        tracer.answered(silent, None, false);
        let good = tracer.asked("t1").unwrap();
        tracer.answered(good, Some(OK), true);
        for _ in 0..2 {
            tracer.tool_begins("t1", "call-1");
        }
        tracer.tool_ends("t1", "call-1", (Outcome::Refused, None));
        let next = tracer.asked("t1").unwrap();
        tracer.answered(next, Some(OK), true);
        assert!(tracer.asked("another thread").is_none());

        // No child process learns of the trace.
        let trace = tracer.state().turns[0].span.own.trace_id();
        let printer = if cfg!(windows) { ("cmd", vec!["/C", "set"]) } else { ("env", vec![]) };
        let child = std::process::Command::new(printer.0).args(printer.1).output().unwrap();
        let child = String::from_utf8_lossy(&child.stdout).to_ascii_uppercase();
        assert!(child.contains("PATH="));
        assert!(!child.contains("TRACEPARENT") && !child.contains(&trace.to_ascii_uppercase()));

        tracer.ended("u1", || json!(["completed", null]));
        // The end of an `exec` turn has waited for the store: the process may exit now.
        assert!(tracer.state().producers.iter().all(|(_, p)| p.queued() == (0, 0)));

        let records = stored(home.path(), 8);
        assert_eq!(records.len(), 8);
        assert!(records.iter().all(|r| r["trace_id"] == trace.as_str() && r["component"] == "launcher"));
        let root = of(&records, "cli.exec")[0];
        assert_eq!((&root["parent_span_id"], &root["outcome"]), (&Value::Null, &json!("ok")));
        let calls = of(&records, "model.call");
        assert_eq!(calls.len(), 2);
        let tools = of(&records, "tool.call");
        assert_eq!((tools.len(), &tools[0]["outcome"]), (1, &json!("refused")));
        assert!(calls.iter().chain(&tools).all(|r| r["parent_span_id"] == root["span_id"]));
        let first = of(&records, "provider.dispatch");
        assert_eq!(first.len(), 2);
        assert_eq!((&first[0]["outcome"], &first[0]["error_kind"]), (&json!("error"), &json!("upstream_error")));
        assert_eq!((&first[1]["outcome"], &first[1]["attempt"]), (&json!("ok"), &json!(1)));
        let again = of(&records, "provider.retry");
        let short = |r: &&Value| (r["attempt"].clone(), r["outcome"].clone());
        assert_eq!(
            again.iter().map(short).collect::<Vec<_>>(),
            [(json!(2), json!("error")), (json!(3), json!("ok"))]
        );
        for attempt in first[..1].iter().chain(&again) {
            assert_eq!(attempt["parent_span_id"], calls[0]["span_id"]);
        }
        let ids: std::collections::HashSet<_> = records.iter().map(|r| r["span_id"].as_str()).collect();
        assert_eq!(ids.len(), 8);
    }

    #[test]
    fn a_cancelled_turn_ends_everything_in_it_as_cancelled() {
        let home = tempfile::tempdir().unwrap();
        let _writer = Store::start(&home.path().join("t"));
        for (root, turn) in [("cli.exec", "u1"), ("cli.turn", "u2")] {
            let tracer = entry(home.path(), true, root);
            tracer.received("t1", None).started(turn);
            let lost = tracer.asked("t1").unwrap();
            tracer.tool_begins("t1", "call-1");
            // The stream is dropped before the turn says that it was interrupted.
            tracer.answered(lost, None, false);
            tracer.ended(turn, || json!(["interrupted", null]));
            // What the turn's tasks still say afterwards adds nothing.
            tracer.tool_ends("t1", "call-1", (Outcome::Cancelled, None));
            tracer.answered(lost, Some(OK), true);
            assert!(tracer.state().turns.is_empty());
            // Of `cli.turn` nothing waits for the store; its producer goes with its queue sent.
            tracer.state().producers[0].1.flush(Duration::from_secs(5));
        }
        let records = stored(home.path(), 8);
        assert_eq!(records.len(), 8);
        assert!(records.iter().all(|r| r["outcome"] == "cancelled"));
        for operation in ["cli.exec", "cli.turn"] {
            assert_eq!(of(&records, operation).len(), 1);
        }
        for operation in ["model.call", "provider.dispatch", "tool.call"] {
            assert_eq!(of(&records, operation).len(), 2);
        }
    }

    #[test]
    fn a_turn_of_the_app_server_has_the_same_spans_below_its_own() {
        let home = tempfile::tempdir().unwrap();
        let _writer = Store::start(&home.path().join("t"));
        let tracer = tracer(home.path(), true);
        tracer.received("t1", Some(IPC)).started("u1");
        let number = tracer.asked("t1").unwrap();
        tracer.answered(number, Some(OK), true);
        tracer.ended("u1", || json!(["completed", null]));
        let records = stored(home.path(), 3);
        let turn = of(&records, "app-server.turn")[0];
        assert_eq!(turn["component"], "app-server");
        assert_eq!(turn["parent_span_id"], "0303030303030303");
        let call = of(&records, "model.call")[0];
        assert_eq!((&call["component"], &call["parent_span_id"]), (&json!("launcher"), &turn["span_id"]));
        assert_eq!(of(&records, "provider.dispatch")[0]["parent_span_id"], call["span_id"]);
    }

    #[test]
    fn with_telemetry_off_a_terminal_turn_makes_no_trace_no_thread_and_no_file() {
        let home = tempfile::tempdir().unwrap();
        for root in ["cli.exec", "cli.turn"] {
            let tracer = entry(home.path(), false, root);
            tracer.received("t1", None).started("u1");
            assert!(tracer.asked("t1").is_none());
            tracer.tool_begins("t1", "call-1");
            tracer.ended("u1", || panic!("nothing is traced"));
            assert!(tracer.state().producers.is_empty());
        }
        assert!(!home.path().join("t").exists());
    }

    /// Without a writer the end of an `exec` turn does not hang.
    #[test]
    fn an_exec_turn_ends_soon_when_no_writer_runs() {
        let home = tempfile::tempdir().unwrap();
        let tracer = entry(home.path(), true, "cli.exec");
        tracer.received("t1", None).started("u1");
        let before = Instant::now();
        tracer.ended("u1", || json!(["completed", null]));
        assert!(before.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn every_error_code_has_one_kind_and_its_text_is_not_read() {
        let kind = |code: Value| ending(&json!(["failed", code])).1.unwrap().word();
        assert_eq!(kind(json!("usageLimitExceeded")), "resource_exhausted");
        assert_eq!(kind(json!({ "responseStreamDisconnected": { "httpStatusCode": 500 } })), "upstream_error");
        assert_eq!(kind(json!("unauthorized")), "not_authorized");
        assert_eq!(kind(json!("badRequest")), "invalid_request");
        for other in [Value::Null, json!("other"), json!({}), json!("a prompt of the user")] {
            assert_eq!(kind(other), "internal");
        }
    }
}
