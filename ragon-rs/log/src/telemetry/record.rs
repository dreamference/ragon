//! The typed record (OBSERVABILITY §2.1, schema version 1). Every field is a number, a generated ID
//! or a word of a closed table, so a record cannot carry text of a user.

use super::context::{TraceContext, hex, id};
use serde_json::{Map, Value};

pub(super) const SCHEMA_VERSION: u64 = 1;

/// The registered `(component, operation)` pairs (§2.1).
pub const OPERATIONS: [(&str, &str); 24] = [
    ("app", "desktop.send"),
    ("app", "desktop.ipc"),
    ("web", "web.submit"),
    ("web", "web.turn"),
    ("app-server", "app-server.turn"),
    ("chat", "messenger.accept"),
    ("chat", "messenger.forward"),
    ("signal", "messenger.accept"),
    ("signal", "messenger.forward"),
    ("matrix", "messenger.accept"),
    ("matrix", "messenger.forward"),
    ("launcher", "cli.turn"),
    ("launcher", "cli.exec"),
    ("launcher", "provider.dispatch"),
    ("launcher", "provider.retry"),
    ("launcher", "tool.call"),
    ("launcher", "model.call"),
    ("launcher", "telemetry.write"),
    ("gate", "gate.request"),
    ("gate", "gate.route"),
    ("gate", "gate.forward"),
    ("admin", "admin.command"),
    ("engine", "engine.request"),
    ("sglang", "engine.request"),
];

/// One registered pair; there is no other way to name a component and an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Operation {
    component: &'static str,
    name: &'static str,
}

impl Operation {
    pub fn registered(component: &str, name: &str) -> Option<Operation> {
        OPERATIONS
            .iter()
            .find(|pair| **pair == (component, name))
            .map(|(component, name)| Operation { component, name })
    }

    pub fn component(&self) -> &'static str {
        self.component
    }

    pub fn name(&self) -> &'static str {
        self.name
    }
}

/// The components that have an operation, in table order: each has an endpoint.
pub fn components() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = OPERATIONS.iter().map(|(component, _)| *component).collect();
    out.dedup();
    out
}

macro_rules! words {
    ($(#[$doc:meta])* $name:ident { $($variant:ident = $word:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name { $($variant),+ }
        impl $name {
            pub fn word(self) -> &'static str {
                match self { $($name::$variant => $word),+ }
            }
            fn from_word(word: &str) -> Option<$name> {
                match word { $($word => Some($name::$variant),)+ _ => None }
            }
        }
    };
}

words! {
    /// How an attempt ended.
    Outcome {
        Ok = "ok", Error = "error", Cancelled = "cancelled", Disconnected = "disconnected",
        Refused = "refused", Timeout = "timeout",
    }
}
words! {
    /// Why it failed, when one of these applies.
    ErrorKind {
        InvalidRequest = "invalid_request", NotAuthorized = "not_authorized", Unavailable = "unavailable",
        ResourceExhausted = "resource_exhausted", UpstreamError = "upstream_error", Internal = "internal",
    }
}
words! {
    /// The level of a log event.
    Severity { Trace = "trace", Debug = "debug", Info = "info", Warn = "warn", Error = "error" }
}

/// One span or one log event. A span has a trace, a duration and an outcome; an event has a severity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub(super) ts: u64,
    pub(super) operation: Operation,
    pub(super) trace: Option<([u8; 16], [u8; 8])>,
    pub(super) parent: Option<[u8; 8]>,
    pub(super) outcome: Option<Outcome>,
    pub(super) error_kind: Option<ErrorKind>,
    pub(super) duration_ns: Option<u64>,
    pub(super) bytes: Option<u64>,
    pub(super) count: Option<u64>,
    pub(super) attempt: Option<u32>,
    pub(super) severity: Option<Severity>,
    pub(super) exportable: bool,
}

impl Record {
    fn new(operation: Operation, ts: u64) -> Record {
        Record {
            ts,
            operation,
            trace: None,
            parent: None,
            outcome: None,
            error_kind: None,
            duration_ns: None,
            bytes: None,
            count: None,
            attempt: None,
            severity: None,
            exportable: false,
        }
    }

    /// A span that has ended. `span` is its own context and `parent` the one it was a child of.
    /// `start_ns` is UTC Unix time, `duration_ns` elapsed time of a monotonic clock.
    pub fn span(
        operation: Operation,
        span: &TraceContext,
        parent: Option<&TraceContext>,
        start_ns: u64,
        duration_ns: u64,
        outcome: Outcome,
    ) -> Record {
        Record {
            trace: Some(span.ids()),
            parent: parent.map(|p| p.ids().1),
            outcome: Some(outcome),
            duration_ns: Some(duration_ns),
            ..Record::new(operation, start_ns)
        }
    }

    /// A log event, at UTC Unix time `ts_ns`.
    pub fn event(operation: Operation, severity: Severity, ts_ns: u64) -> Record {
        Record {
            severity: Some(severity),
            ..Record::new(operation, ts_ns)
        }
    }

    /// Ties an event to the span it happened in.
    pub fn in_span(mut self, span: &TraceContext) -> Record {
        self.trace = Some(span.ids());
        self
    }

    /// The outcome of a terminal event, or another one for a span.
    pub fn outcome(mut self, outcome: Outcome) -> Record {
        self.outcome = Some(outcome);
        self
    }

    /// Why it failed; left out of a record whose outcome is not a failure.
    pub fn error_kind(mut self, kind: ErrorKind) -> Record {
        self.error_kind = Some(kind);
        self
    }

    pub fn duration_ns(mut self, elapsed: u64) -> Record {
        self.duration_ns = Some(elapsed);
        self
    }

    pub fn bytes(mut self, bytes: u64) -> Record {
        self.bytes = Some(bytes);
        self
    }

    pub fn count(mut self, count: u64) -> Record {
        self.count = Some(count);
        self
    }

    /// The attempt number, from 1.
    pub fn attempt(mut self, attempt: u32) -> Record {
        self.attempt = Some(attempt.max(1));
        self
    }

    /// Says that the turn it is of may leave the machine: whoever makes the record knew the level of
    /// that turn's session and folder, and it was `off` all the time. Without it a record stays here.
    pub fn exportable(mut self, exportable: bool) -> Record {
        self.exportable = exportable;
        self
    }

    pub fn is_exportable(&self) -> bool {
        self.exportable
    }

    pub fn component(&self) -> &'static str {
        self.operation.component
    }

    /// A span, and not an event.
    pub fn is_span(&self) -> bool {
        self.severity.is_none()
    }

    fn failed(&self) -> bool {
        self.outcome.is_some_and(|o| o != Outcome::Ok)
    }

    /// The record as one line of JSON, without a newline.
    pub fn to_json(&self) -> String {
        Value::Object(self.fields()).to_string()
    }

    /// The record by the names of the schema.
    pub(super) fn fields(&self) -> Map<String, Value> {
        let mut out = Map::new();
        let mut put = |key: &str, value: Option<Value>| {
            if let Some(value) = value {
                out.insert(key.to_string(), value);
            }
        };
        put("schema_version", Some(SCHEMA_VERSION.into()));
        put("ts", Some(self.ts.into()));
        put("component", Some(self.operation.component.into()));
        put("operation", Some(self.operation.name.into()));
        put("trace_id", self.trace.map(|(t, _)| hex(&t).into()));
        put("span_id", self.trace.map(|(_, s)| hex(&s).into()));
        put("parent_span_id", self.parent.map(|p| hex(&p).into()));
        put("outcome", self.outcome.map(|o| o.word().into()));
        let kind = self.error_kind.filter(|_| self.failed());
        put("error_kind", kind.map(|k| k.word().into()));
        put("duration_ns", self.duration_ns.map(Into::into));
        put("bytes", self.bytes.map(Into::into));
        put("count", self.count.map(Into::into));
        put("attempt", self.attempt.map(Into::into));
        put("severity", self.severity.map(|s| s.word().into()));
        put("exportable", self.exportable.then_some(Value::Bool(true)));
        out
    }

    /// Reads a record, or refuses it: a field that is not in the schema, a value of another type or
    /// outside its table, or a set of fields that is neither a span nor an event.
    pub fn from_json(text: &[u8]) -> Option<Record> {
        let Ok(Value::Object(fields)) = serde_json::from_slice(text) else {
            return None;
        };
        Record::from_fields(&fields)
    }

    /// [`Record::from_json`] for fields that are read already.
    pub(super) fn from_fields(fields: &Map<String, Value>) -> Option<Record> {
        let word = |key: &str| fields.get(key)?.as_str();
        let operation = Operation::registered(word("component")?, word("operation")?)?;
        let mut out = Record::new(operation, fields.get("ts")?.as_u64()?);
        if fields.get("schema_version")?.as_u64()? != SCHEMA_VERSION {
            return None;
        }
        let (mut trace, mut span) = (None, None);
        for (key, value) in fields {
            match key.as_str() {
                "schema_version" | "ts" | "component" | "operation" => {}
                "trace_id" => trace = Some(id(value.as_str()?)?),
                "span_id" => span = Some(id(value.as_str()?)?),
                "parent_span_id" => out.parent = Some(id(value.as_str()?)?),
                "outcome" => out.outcome = Some(Outcome::from_word(value.as_str()?)?),
                "error_kind" => out.error_kind = Some(ErrorKind::from_word(value.as_str()?)?),
                "duration_ns" => out.duration_ns = Some(value.as_u64()?),
                "bytes" => out.bytes = Some(value.as_u64()?),
                "count" => out.count = Some(value.as_u64()?),
                "attempt" => {
                    let attempt = u32::try_from(value.as_u64()?).ok()?;
                    out.attempt = Some(attempt).filter(|n| *n > 0);
                    out.attempt?;
                }
                "severity" => out.severity = Some(Severity::from_word(value.as_str()?)?),
                "exportable" => out.exportable = value.as_bool()?,
                _ => return None,
            }
        }
        out.trace = match (trace, span) {
            (Some(trace), Some(span)) => Some((trace, span)),
            (None, None) => None,
            _ => return None,
        };
        let whole = if out.severity.is_some() {
            out.parent.is_none()
        } else {
            out.trace.is_some() && out.outcome.is_some() && out.duration_ns.is_some()
        };
        (whole && (out.error_kind.is_none() || out.failed())).then_some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(component: &str, name: &str) -> Operation {
        Operation::registered(component, name).unwrap()
    }

    #[test]
    fn every_registered_component_is_one_of_the_logs_components() {
        for component in components() {
            assert!(crate::components().contains(&component), "{component}");
        }
        assert_eq!(components().len(), 11);
        assert!(Operation::registered("gate", "web.turn").is_none());
    }

    #[test]
    fn a_span_and_an_event_read_back_as_they_were_written() {
        let root = TraceContext::root().unwrap();
        let child = root.child().unwrap();
        let span = Record::span(
            op("gate", "gate.route"),
            &child,
            Some(&root),
            7,
            9,
            Outcome::Timeout,
        )
        .error_kind(ErrorKind::Unavailable)
        .attempt(2)
        .bytes(u64::MAX);
        let event = Record::event(op("web", "web.turn"), Severity::Info, 7)
            .in_span(&root)
            .count(3)
            .exportable(true);
        for record in [span, event] {
            assert_eq!(Record::from_json(record.to_json().as_bytes()), Some(record));
        }
    }

    #[test]
    fn a_record_outside_the_schema_is_refused() {
        let good = r#"{"schema_version":1,"ts":1,"component":"web","operation":"web.turn","severity":"info"}"#;
        assert!(Record::from_json(good.as_bytes()).is_some());
        let with = |more: &str| good.replace("\"severity\"", &format!("{more},\"severity\""));
        for bad in [
            String::new(),
            "[]".into(),
            good.replace("1,\"ts\"", "2,\"ts\""),
            good.replace("\"web\"", "\"gate\""),
            good.replace("\"info\"", "\"loud\""),
            good.replace(",\"severity\":\"info\"", ""),
            with(r#""message":"secret""#),
            with(r#""instrument":"x""#),
            with(r#""bytes":"12""#),
            with(r#""bytes":-1"#),
            with(r#""count":1.5"#),
            with(r#""attempt":0"#),
            with(r#""exportable":"yes""#),
            with(r#""error_kind":"internal""#),
            with(r#""outcome":"ok","error_kind":"internal""#),
            with(r#""trace_id":"1234567890abcdef1234567890abcdef""#),
            with(r#""trace_id":"00000000000000000000000000000000","span_id":"1234567890abcdef""#),
        ] {
            assert_eq!(Record::from_json(bad.as_bytes()), None, "{bad}");
        }
    }
}
