//! The app-server's span of a traced turn (specs/DREAMFERENCE_OBSERVABILITY.md O2, O3, §2.1).
//!
//! The desktop app's main process (and `ragon web`) names a turn's trace in the `trace` field of the
//! `turn/start` request. Patch 0056 calls this file at three places of the app-server: when such a
//! request is about to be submitted ([`received`]), when the turn has its id ([`Received::started`]) and
//! when the turn ends ([`ended`]). The span lasts from the first to the last and is a child of the one
//! the request names. It holds the outcome and a word for the kind of error, never a message.
//!
//! Only a request with a well-formed trace is recorded, and only while `[features] telemetry` is on in
//! the user's configuration, read at that moment; else nothing is made. The app-server's peer is a
//! process of the same account or an authenticated Ragon service, so its trace may be continued.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use ragon_log::telemetry::{
    self, ErrorKind, Operation, Outcome, Producer, Record, TraceContext,
};
use serde_json::Value;

/// Turns followed at once; the oldest is let go beyond it.
const OPEN_MAX: usize = 256;

type Ending = (Outcome, Option<ErrorKind>);

struct Span {
    parent: TraceContext,
    own: TraceContext,
    ts: u64,
    start: Instant,
}

#[derive(Default)]
struct State {
    producer: Option<Producer>,
    /// The running turns by id. A message that steers a running turn has a span of its own under that id.
    open: VecDeque<(String, Span)>,
    /// Submitted requests whose turn has no id yet, and the turns that ended meanwhile.
    waiting: usize,
    ended: Vec<(String, Ending)>,
}

struct Tracer {
    /// The config file and the writer's directory; `None` for an account without a home.
    place: Option<(PathBuf, PathBuf)>,
    state: Mutex<State>,
}

static TRACER: LazyLock<Tracer> =
    LazyLock::new(|| Tracer::new(telemetry::default_config().zip(telemetry::default_dir())));

/// A turn about to be submitted; dropped without an id, it ended in an error of this process.
pub struct Received<'a> {
    tracer: &'a Tracer,
    span: Option<Span>,
}

/// Starts the span of a turn whose request names the trace `traceparent`.
pub fn received(traceparent: Option<&str>) -> Received<'static> {
    // An untraced turn, every turn while telemetry is off, touches neither the file nor the lock.
    TRACER.received(traceparent.and_then(TraceContext::parse))
}

/// The turn `id` ended. `how` gives its status and Codex's error code, `[status, code]`, as the
/// protocol writes them; it is asked only while a turn is traced.
pub fn ended(id: &str, how: impl FnOnce() -> Value) {
    TRACER.ended(id, how);
}

impl Received<'_> {
    pub fn started(mut self, id: &str) {
        if let Some(span) = self.span.take() {
            self.tracer.started(id, span);
        }
    }
}

impl Drop for Received<'_> {
    fn drop(&mut self) {
        if let Some(span) = self.span.take() {
            let mut state = self.tracer.state();
            state.settle_one();
            state.record(&span, (Outcome::Error, Some(ErrorKind::Internal)));
        }
    }
}

impl Tracer {
    fn new(place: Option<(PathBuf, PathBuf)>) -> Tracer {
        Tracer {
            place,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn received(&self, parent: Option<TraceContext>) -> Received<'_> {
        Received {
            tracer: self,
            span: parent.and_then(|parent| self.begin(parent)),
        }
    }

    fn begin(&self, parent: TraceContext) -> Option<Span> {
        let (config, dir) = self.place.as_ref()?;
        let on = telemetry::enabled_in(config);
        let mut state = self.state();
        if !on {
            state.producer = None;
            return None;
        }
        if state.producer.is_none() {
            state.producer = Producer::start(true, "app-server", dir).ok();
        }
        let span = Span {
            parent,
            own: parent.child().ok()?,
            ts: SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_nanos() as u64,
            start: Instant::now(),
        };
        state.waiting += 1;
        Some(span)
    }

    fn started(&self, id: &str, span: Span) {
        let mut state = self.state();
        let early = state.ended.iter().find(|(turn, _)| turn == id).map(|(_, how)| *how);
        state.settle_one();
        if let Some(how) = early {
            state.record(&span, how);
            return;
        }
        state.open.push_back((id.to_string(), span));
        if state.open.len() > OPEN_MAX {
            state.open.pop_front();
        }
    }

    fn ended(&self, id: &str, how: impl FnOnce() -> Value) {
        let mut state = self.state();
        if state.waiting == 0 && state.open.is_empty() {
            return;
        }
        let how = ending(&how());
        if state.waiting > 0 {
            state.ended.push((id.to_string(), how));
        }
        let (over, open): (VecDeque<_>, VecDeque<_>) =
            std::mem::take(&mut state.open).into_iter().partition(|(turn, _)| turn == id);
        state.open = open;
        for (_, span) in &over {
            state.record(span, how);
        }
    }
}

impl State {
    /// One waiting request has its answer; the early endings are kept while another waits.
    fn settle_one(&mut self) {
        self.waiting = self.waiting.saturating_sub(1);
        if self.waiting == 0 {
            self.ended.clear();
        }
    }

    fn record(&self, span: &Span, (outcome, kind): Ending) {
        let (Some(producer), Some(operation)) = (
            &self.producer,
            Operation::registered("app-server", "app-server.turn"),
        ) else {
            return;
        };
        let elapsed = span.start.elapsed().as_nanos() as u64;
        let record = Record::span(operation, &span.own, Some(&span.parent), span.ts, elapsed, outcome);
        producer.emit(&match kind {
            Some(kind) => record.error_kind(kind),
            None => record,
        });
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
    use ragon_log::telemetry::Writer;
    use serde_json::json;
    use std::path::Path;
    use std::time::Duration;

    const IPC: &str = "00-01010101010101010101010101010101-0303030303030303-01";

    fn tracer(home: &Path, on: bool) -> Tracer {
        let config = home.join("config.toml");
        std::fs::write(&config, format!("[features]\ntelemetry = {on}\n")).unwrap();
        Tracer::new(Some((config, home.join("t"))))
    }

    /// The records the real writer stored, once there are `n`.
    fn stored(home: &Path, n: usize) -> Vec<Value> {
        for _ in 0..200 {
            let mut found = Vec::new();
            for entry in std::fs::read_dir(home.join("t/traces")).into_iter().flatten().flatten() {
                if entry.path().extension().is_some_and(|e| e == "jsonl") {
                    let text = std::fs::read_to_string(entry.path()).unwrap();
                    found.extend(text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()));
                }
            }
            if found.len() >= n {
                return found;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the writer did not store {n} records");
    }

    #[test]
    fn a_traced_turn_is_a_child_of_the_span_its_request_names() {
        let home = tempfile::tempdir().unwrap();
        let _writer = Writer::start(true, &home.path().join("t")).unwrap();
        let tracer = tracer(home.path(), true);
        let parent = || TraceContext::parse(IPC);
        tracer.received(parent()).started("u1");
        tracer.ended("another", || json!(["completed", null]));
        tracer.ended("u1", || json!(["completed", null]));
        let early = tracer.received(parent());
        tracer.ended("u2", || json!(["failed", { "httpConnectionFailed": { "httpStatusCode": null } }]));
        early.started("u2");
        tracer.received(parent()).started("u3");
        tracer.ended("u3", || json!(["interrupted", null]));
        drop(tracer.received(parent()));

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
        assert_eq!((state.waiting, state.open.len(), state.ended.len()), (0, 0, 0));
    }

    #[test]
    fn a_turn_without_a_trace_or_with_the_switch_off_leaves_nothing() {
        let home = tempfile::tempdir().unwrap();
        for (on, header) in [(true, None), (true, Some("00-0-0-01")), (false, Some(IPC))] {
            let tracer = tracer(home.path(), on);
            tracer.received(header.and_then(TraceContext::parse)).started("u1");
            tracer.ended("u1", || panic!("nothing is traced"));
            assert!(tracer.state().producer.is_none());
        }
        assert!(!home.path().join("t").exists());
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
