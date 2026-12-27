//! The spans a service on a turn's way makes of it (specs/DREAMFERENCE_OBSERVABILITY.md O2, O3, §2.1).
//!
//! Each turn the service takes in gets a trace of its own and two spans of it: the root, from the
//! moment it was sent or accepted to the end of the turn, and its child, from here to the app-server's
//! answer. The service names the child as the parent in what it passes on. A turn that came with the
//! trace of a trusted service keeps it: then only the child is made. It hands over the
//! JSON-RPC messages it relays anyway; from them only IDs, statuses and sizes are read.
//!
//! With telemetry off there is no [`TurnTraces`]: no ID, no thread and no field on a message.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::{ErrorKind, Operation, Outcome, Producer, Record, Severity, TraceContext};

/// Turns followed at once on one connection; the oldest is let go beyond it.
const OPEN_MAX: usize = 256;

type Ending = (Outcome, Option<ErrorKind>);

/// Whether what is known of a turn may leave the machine, asked at each of its records.
type Exportable = Box<dyn Fn() -> bool + Send + Sync>;

/// One component's way to the writer, open while telemetry is on and shared by its connections.
pub struct Channel {
    component: &'static str,
    config: Option<PathBuf>,
    /// The writer's folder in tests; else [`super::default_dir`].
    dir: OnceLock<PathBuf>,
    producer: Mutex<Option<Arc<Producer>>>,
}

impl Channel {
    /// `config` is the `config.toml` with the switch ([`super::default_config`]).
    pub fn new(component: &'static str, config: Option<PathBuf>) -> Channel {
        Channel {
            component,
            config,
            dir: OnceLock::new(),
            producer: Mutex::new(None),
        }
    }

    /// Sends the records to the writer of another folder (tests).
    pub fn set_dir(&self, dir: PathBuf) {
        let _ = self.dir.set(dir);
    }

    pub fn component(&self) -> &'static str {
        self.component
    }

    /// The writer's folder, while telemetry is on.
    pub fn store(&self) -> Option<PathBuf> {
        let on = self.config.as_deref().is_some_and(super::enabled_in);
        on.then(|| self.dir.get().cloned().or_else(super::default_dir))?
    }

    /// What follows one connection's turns, if telemetry is on now. `root` and `child` are this
    /// component's operations.
    pub fn turns(&self, root: &str, child: &str) -> Option<TurnTraces> {
        let on = self.config.as_deref().is_some_and(super::enabled_in);
        let mut producer = self.producer.lock().unwrap_or_else(|p| p.into_inner());
        if !on {
            *producer = None;
            return None;
        }
        if producer.is_none() {
            let dir = self.dir.get().cloned().or_else(super::default_dir)?;
            *producer = Producer::start(true, self.component, &dir)
                .ok()
                .map(Arc::new);
        }
        Some(TurnTraces {
            root: Operation::registered(self.component, root)?,
            child: Operation::registered(self.component, child)?,
            sizes: true,
            producer: producer.clone()?,
            open: VecDeque::new(),
            ended: HashMap::new(),
        })
    }
}

struct Turn {
    /// The span before the child: the root made here, or one of the service the turn came from.
    parent: TraceContext,
    inherited: bool,
    child: TraceContext,
    /// How long it was on its way or held before it came here.
    before: Duration,
    /// When it came here: UTC, and the monotonic clock.
    ts: Duration,
    at: Instant,
    bytes: u64,
    count: u64,
    thread: Option<String>,
    /// The request's id until it is answered, then the turn's.
    request: Option<String>,
    id: Option<String>,
    /// Whether the first word of its answer was seen.
    spoken: bool,
    /// `None`: nobody said it, so the records stay here.
    exportable: Option<Exportable>,
}

impl Turn {
    fn may_leave(&self) -> bool {
        self.exportable.as_ref().is_some_and(|may| may())
    }
}

/// Follows the turns one connection passes on, to their end.
pub struct TurnTraces {
    root: Operation,
    child: Operation,
    /// Whether the root says how large the turn's input was.
    sizes: bool,
    producer: Arc<Producer>,
    open: VecDeque<Turn>,
    /// Turns that ended before the answer that names them came, while a request waits.
    ended: HashMap<String, Ending>,
}

fn text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_string)
}

impl TurnTraces {
    /// A message about to be passed on. A turn's request gets a trace; the span to name in it as the
    /// parent is returned. `before`: how long ago the turn was sent or accepted. `parent`: the trace
    /// it came with, only from a service this one authenticated for the same account.
    pub fn begin(
        &mut self,
        message: &Value,
        before: Duration,
        parent: Option<TraceContext>,
    ) -> Option<TraceContext> {
        if message.get("method").and_then(Value::as_str) != Some("turn/start") {
            return None;
        }
        let request = message.get("id")?.to_string();
        let inherited = parent.is_some();
        let parent = parent.or_else(|| TraceContext::root().ok())?;
        let child = parent.child().ok()?;
        let input = message
            .pointer("/params/input")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        self.open.push_back(Turn {
            parent,
            inherited,
            child,
            before,
            ts: SystemTime::now().duration_since(UNIX_EPOCH).ok()?,
            at: Instant::now(),
            bytes: input
                .iter()
                .filter_map(|item| item.get("text")?.as_str())
                .map(|text| text.len() as u64)
                .sum(),
            count: input.len() as u64,
            thread: text(message.pointer("/params/threadId")),
            request: Some(request),
            id: None,
            spoken: false,
            exportable: None,
        });
        if self.open.len() > OPEN_MAX {
            self.open.pop_front();
        }
        Some(child)
    }

    /// Says of the turn that [`TurnTraces::begin`] took in last when its records may leave.
    pub fn exportable_while(&mut self, may: impl Fn() -> bool + Send + Sync + 'static) {
        if let Some(turn) = self.open.back_mut() {
            turn.exportable = Some(Box::new(may));
        }
    }

    /// Records nothing about the turns' input (a messenger's).
    pub fn without_sizes(mut self) -> TurnTraces {
        self.sizes = false;
        self
    }

    /// Any message of the app-server, for a service that does not sort them itself.
    pub fn message(&mut self, message: &Value) {
        match message.get("method").and_then(Value::as_str) {
            Some(method) => self.notification(method, message.get("params")),
            None => self.response(message),
        }
    }

    /// An answer of the app-server.
    pub fn response(&mut self, answer: &Value) {
        let id = answer.get("id").unwrap_or(&Value::Null);
        match answer.get("error") {
            None => self.answered(
                id,
                (Outcome::Ok, None),
                text(answer.pointer("/result/turn/id")),
            ),
            Some(error) => {
                let refused = matches!(
                    error.get("code").and_then(Value::as_i64),
                    Some(-32600 | -32602)
                );
                let kind = if refused {
                    ErrorKind::InvalidRequest
                } else {
                    ErrorKind::Internal
                };
                self.answered(id, (Outcome::Error, Some(kind)), None);
            }
        }
    }

    /// The request could not be written to the app-server.
    pub fn unsent(&mut self, id: &Value) {
        self.answered(
            id,
            (Outcome::Disconnected, Some(ErrorKind::Unavailable)),
            None,
        );
    }

    /// The next service refused the request.
    pub fn refused(&mut self, id: &Value) {
        self.answered(id, (Outcome::Refused, None), None);
    }

    /// The first piece of an answer's text: an event of the root span says how long it took. Of the
    /// text only whether there is any is read.
    fn first_word(&mut self, params: &Value) {
        let any = |delta: &Value| delta.as_str().is_some_and(|delta| !delta.is_empty());
        if self.open.iter().all(|turn| turn.spoken) || !params.get("delta").is_some_and(any) {
            return;
        }
        let (thread, id) = (text(params.get("threadId")), text(params.get("turnId")));
        // The words may come before the answer that names the turn.
        let named = self
            .open
            .iter()
            .position(|turn| turn.id.is_some() && turn.id == id);
        let at = named.or_else(|| {
            let waits = |turn: &Turn| turn.id.is_none() && turn.thread.is_some();
            self.open
                .iter()
                .position(|turn| waits(turn) && turn.thread == thread)
        });
        let Some(turn) = at.map(|at| &mut self.open[at]).filter(|t| !t.spoken) else {
            return;
        };
        turn.spoken = true;
        // The service that made the root tells; it sees the same words later.
        if turn.inherited {
            return;
        }
        let elapsed = (turn.before + turn.at.elapsed()).as_nanos() as u64;
        let now = (turn.ts + turn.at.elapsed()).as_nanos() as u64;
        let event = Record::event(self.root, Severity::Info, now)
            .in_span(&turn.parent)
            .duration_ns(elapsed)
            .exportable(turn.may_leave());
        self.producer.emit(&event);
    }

    /// A notification of the app-server: `turn/completed` ends a turn.
    pub fn notification(&mut self, method: &str, params: Option<&Value>) {
        if let (Some(params), "item/agentMessage/delta", false) =
            (params, method, self.open.is_empty())
        {
            return self.first_word(params);
        }
        let (Some(params), "turn/completed", false) = (params, method, self.open.is_empty()) else {
            return;
        };
        let Some(id) = text(params.pointer("/turn/id")) else {
            return;
        };
        let outcome = match params.pointer("/turn/status").and_then(Value::as_str) {
            Some("completed") => Outcome::Ok,
            Some("interrupted") => Outcome::Cancelled,
            Some("failed") => Outcome::Error,
            _ => return,
        };
        let thread = text(params.get("threadId"));
        if self
            .open
            .iter()
            .any(|turn| turn.request.is_some() && turn.thread == thread)
        {
            self.ended.insert(id.clone(), (outcome, None));
        }
        self.finish(|turn| turn.id.as_ref() == Some(&id), (outcome, None));
    }

    /// The connection is gone; what its open turns come to is not seen here.
    pub fn disconnected(&mut self) {
        for turn in self.open.iter().filter(|turn| turn.request.is_some()) {
            self.record_child(turn, (Outcome::Disconnected, None));
        }
        self.finish(|_| true, (Outcome::Disconnected, None));
        self.ended.clear();
    }

    fn answered(&mut self, id: &Value, how: Ending, turn_id: Option<String>) {
        let key = Some(id.to_string());
        let Some(at) = self.open.iter().position(|turn| turn.request == key) else {
            return;
        };
        self.record_child(&self.open[at], how);
        let early = turn_id.as_ref().and_then(|id| self.ended.get(id).copied());
        let over = if how.0 == Outcome::Ok {
            early
        } else {
            Some(how)
        };
        match over {
            Some(how) => {
                if let Some(turn) = self.open.remove(at) {
                    self.record_root(&turn, how);
                }
            }
            None => {
                self.open[at].request = None;
                self.open[at].id = turn_id;
            }
        }
        if self.open.iter().all(|turn| turn.request.is_none()) {
            self.ended.clear();
        }
    }

    fn finish(&mut self, which: impl Fn(&Turn) -> bool, how: Ending) {
        let (over, open): (VecDeque<Turn>, VecDeque<Turn>) =
            std::mem::take(&mut self.open).into_iter().partition(which);
        self.open = open;
        for turn in &over {
            self.record_root(turn, how);
        }
    }

    fn record_root(&self, turn: &Turn, how: Ending) {
        if turn.inherited {
            return;
        }
        let ts = turn.ts.saturating_sub(turn.before).as_nanos() as u64;
        let elapsed = (turn.before + turn.at.elapsed()).as_nanos() as u64;
        let span = Record::span(self.root, &turn.parent, None, ts, elapsed, how.0);
        let span = if self.sizes {
            span.bytes(turn.bytes).count(turn.count)
        } else {
            span
        };
        self.record(span.exportable(turn.may_leave()), how.1);
    }

    fn record_child(&self, turn: &Turn, how: Ending) {
        let ts = turn.ts.as_nanos() as u64;
        let elapsed = turn.at.elapsed().as_nanos() as u64;
        let span = Record::span(
            self.child,
            &turn.child,
            Some(&turn.parent),
            ts,
            elapsed,
            how.0,
        );
        self.record(span.exportable(turn.may_leave()), how.1);
    }

    fn record(&self, span: Record, kind: Option<ErrorKind>) {
        self.producer.emit(&match kind {
            Some(kind) => span.error_kind(kind),
            None => span,
        });
    }
}

/// A connection that goes away takes its open turns with it.
impl Drop for TurnTraces {
    fn drop(&mut self) {
        self.disconnected();
    }
}
