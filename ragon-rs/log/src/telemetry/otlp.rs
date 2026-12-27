//! The records as OTLP JSON: a span is a span of `TracesData`, an event a log record of `LogsData`, and a
//! producer's report of what it lost is a sum of `MetricsData` (specs/DREAMFERENCE_OBSERVABILITY.md §2.1).
//!
//! The one encoder of senders, store and exporter, and the one decoder of the store and its readers. The
//! decoder is no general OTLP receiver. It reads a [`Record`] out of the message and takes the message only
//! if it is exactly how that record is written, in any order of keys, attributes and points: a name that
//! is not in the tables, free text, one field more or a field twice is refused. The shared cases are
//! `ragon-rs/vectors/logging/telemetry-otlp-v1.json`.

use super::context::is_producer_id;
use super::record::SCHEMA_VERSION;
use super::{Drops, Record, reason};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// The one metric that a producer sends.
pub const DROPPED: &str = "ragon.telemetry.dropped";

/// The fields of a span and of an event that are attributes; the others have a place of their own.
const SPAN: [&str; 6] = [
    "outcome",
    "error_kind",
    "bytes",
    "count",
    "attempt",
    "exportable",
];
const EVENT: [&str; 8] = [
    "outcome",
    "error_kind",
    "bytes",
    "count",
    "attempt",
    "operation",
    "duration_ns",
    "exportable",
];
/// The integers of OTLP have a sign. A reader drops the whole line that holds a larger one, so a larger one
/// is written as this, and refused when it is read.
const NUMBER_MAX: u64 = i64::MAX as u64;
const DELTA: u64 = 1;
const CUMULATIVE: u64 = 2;

/// What one message of a sender says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    Record(Record),
    /// What a producer dropped, by reason: since its start, under its name, or since its last report.
    Dropped {
        /// Set exactly when `cumulative` is.
        producer: Option<String>,
        totals: Drops,
        cumulative: bool,
    },
}

/// One message as one OTLP object, without a newline.
pub fn encode(message: &Message) -> String {
    match message {
        Message::Record(record) => {
            let (spans, events) = encode_batch(std::slice::from_ref(record));
            spans.or(events).unwrap_or_default()
        }
        Message::Dropped {
            producer,
            totals,
            cumulative,
        } => report(producer.as_deref(), totals, *cumulative).to_string(),
    }
}

/// The records as `(TracesData, LogsData)`, each without a newline and `None` without a record of its
/// kind. Records of one component keep their order.
///
/// A span has an end and no duration, so one that would end after the last time there is (in 2554) ends
/// at that time.
pub fn encode_batch(records: &[Record]) -> (Option<String>, Option<String>) {
    let of = |signal: &Signal| {
        let mut scopes: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
        for record in records.iter().filter(|r| r.is_span() != signal.events) {
            let one = if signal.events {
                event(record)
            } else {
                span(record)
            };
            scopes.entry(record.component()).or_default().push(one);
        }
        (!scopes.is_empty()).then(|| signal.envelope(scopes).to_string())
    };
    (of(&TRACES), of(&LOGS))
}

/// Reads one message, or refuses it: exactly one record or one report, and nothing else.
pub fn decode(text: &[u8]) -> Option<Message> {
    let value = parse(text)?;
    if value.get("resourceMetrics").is_some() {
        return read_report(value);
    }
    let mut records = read_records(value)?;
    let record = records.pop()?;
    records.is_empty().then_some(Message::Record(record))
}

/// Reads one line of a stored file: records of one kind, one or more.
pub fn decode_line(line: &[u8]) -> Option<Vec<Record>> {
    read_records(parse(line)?)
}

/// The JSON of a message or line, refused if an object has a member twice or a text an escape.
///
/// serde_json keeps the last of two members, so what it gives back then has fewer than the text has colons
/// outside its strings. No word of the tables needs an escape, and without one every quote mark begins or
/// ends a string.
fn parse(text: &[u8]) -> Option<Value> {
    let value = serde_json::from_slice(text).ok()?;
    let outside = text.split(|byte| *byte == b'"').step_by(2).flatten();
    let written = outside.filter(|byte| **byte == b':').count();
    (!text.contains(&b'\\') && written == members(&value)).then_some(value)
}

/// How many members the objects in it have, at every depth.
fn members(value: &Value) -> usize {
    match value {
        Value::Array(items) => items.iter().map(members).sum(),
        Value::Object(fields) => fields.len() + fields.values().map(members).sum::<usize>(),
        _ => 0,
    }
}

/// The names of one kind of record in the OTLP messages.
struct Signal {
    resources: &'static str,
    scopes: &'static str,
    records: &'static str,
    events: bool,
}

const TRACES: Signal = Signal {
    resources: "resourceSpans",
    scopes: "scopeSpans",
    records: "spans",
    events: false,
};
const LOGS: Signal = Signal {
    resources: "resourceLogs",
    scopes: "scopeLogs",
    records: "logRecords",
    events: true,
};

impl Signal {
    fn envelope(&self, scopes: BTreeMap<&str, Vec<Value>>) -> Value {
        let scopes: Vec<Value> = scopes
            .into_iter()
            .map(|(component, records)| {
                json!({"scope": scope(&format!("ragon.{component}")), (self.records): records})
            })
            .collect();
        json!({(self.resources): [{"resource": resource(None), (self.scopes): scopes}]})
    }
}

fn resource(producer: Option<&str>) -> Value {
    let mut attributes = vec![attribute("service.name", &"ragon".into())];
    attributes.extend(producer.map(|id| attribute("ragon.producer", &id.into())));
    json!({ "attributes": attributes })
}

/// The version of a scope is that of the records' schema.
fn scope(name: &str) -> Value {
    json!({"name": name, "version": SCHEMA_VERSION.to_string()})
}

fn attribute(key: &str, value: &Value) -> Value {
    let value = match value {
        Value::String(word) => json!({"stringValue": word}),
        Value::Bool(yes) => json!({"boolValue": yes}),
        // OTLP writes 64-bit integers as text.
        number => json!({"intValue": number.as_u64().unwrap_or(0).min(NUMBER_MAX).to_string()}),
    };
    json!({"key": key, "value": value})
}

fn attributes(fields: &Map<String, Value>, names: &[&str]) -> Vec<Value> {
    names
        .iter()
        .filter_map(|name| Some(attribute(&format!("ragon.{name}"), fields.get(*name)?)))
        .collect()
}

fn span(record: &Record) -> Value {
    let fields = record.fields();
    let end = record.ts.saturating_add(record.duration_ns.unwrap_or(0));
    let mut out = json!({
        "traceId": fields.get("trace_id"),
        "spanId": fields.get("span_id"),
        "name": fields.get("operation"),
        "kind": 1,
        "startTimeUnixNano": record.ts.to_string(),
        "endTimeUnixNano": end.to_string(),
        "attributes": attributes(&fields, &SPAN),
        // A cancelled turn is no error.
        "status": match fields.get("outcome").and_then(Value::as_str) {
            Some("ok") => json!({"code": 1}),
            Some("cancelled") => json!({}),
            _ => json!({"code": 2}),
        },
    });
    if let Some(parent) = fields.get("parent_span_id") {
        out["parentSpanId"] = parent.clone();
    }
    out
}

fn event(record: &Record) -> Value {
    let fields = record.fields();
    let severity = fields.get("severity").and_then(Value::as_str);
    let severity = severity.unwrap_or_default();
    let number = match severity {
        "trace" => 1,
        "debug" => 5,
        "info" => 9,
        "warn" => 13,
        _ => 17,
    };
    let mut out = json!({
        "timeUnixNano": record.ts.to_string(),
        "severityNumber": number,
        "severityText": severity.to_uppercase(),
        "body": {"stringValue": fields.get("operation")},
        "attributes": attributes(&fields, &EVENT),
    });
    if let (Some(trace), Some(span)) = (fields.get("trace_id"), fields.get("span_id")) {
        out["traceId"] = trace.clone();
        out["spanId"] = span.clone();
    }
    out
}

/// The times are left out, which OTLP reads as unknown: a report says how many, not when.
fn report(producer: Option<&str>, totals: &Drops, cumulative: bool) -> Value {
    let points: Vec<Value> = totals
        .iter()
        .map(|(why, n)| {
            json!({"attributes": [attribute("ragon.reason", &(*why).into())], "asInt": (*n).min(NUMBER_MAX).to_string()})
        })
        .collect();
    json!({"resourceMetrics": [{
        "resource": resource(producer),
        "scopeMetrics": [{"scope": scope("ragon"), "metrics": [{
            "name": DROPPED,
            "unit": "{record}",
            "sum": {
                "dataPoints": points,
                "aggregationTemporality": if cumulative { CUMULATIVE } else { DELTA },
                "isMonotonic": true,
            },
        }]}],
    }]})
}

fn read_report(value: Value) -> Option<Message> {
    let resource = value.pointer("/resourceMetrics/0")?;
    let mut named = read_attributes(resource.pointer("/resource/attributes")?)?;
    let producer = match named.remove("ragon.producer") {
        Some(Value::String(id)) if is_producer_id(&id) => Some(id),
        Some(_) => return None,
        None => None,
    };
    let mut totals = Drops::new();
    let points = "/scopeMetrics/0/metrics/0/sum/dataPoints";
    for point in resource.pointer(points)?.as_array()? {
        let why = read_attributes(point.get("attributes")?)?.remove("ragon.reason")?;
        let why = reason::PRODUCER.into_iter().find(|known| why == **known)?;
        totals.insert(why, point.get("asInt")?.as_str()?.parse().ok()?);
    }
    let cumulative = producer.is_some();
    let written = report(producer.as_deref(), &totals, cumulative);
    same(value, written).then_some(Message::Dropped {
        producer,
        totals,
        cumulative,
    })
}

fn read_records(value: Value) -> Option<Vec<Record>> {
    let signal = [TRACES, LOGS]
        .into_iter()
        .find(|signal| value.get(signal.resources).is_some())?;
    let mut records = Vec::new();
    for resource in value.get(signal.resources)?.as_array()? {
        for scope in resource.get(signal.scopes)?.as_array()? {
            let name = scope.pointer("/scope/name")?.as_str()?;
            let component = name.strip_prefix("ragon.")?;
            for record in scope.get(signal.records)?.as_array()? {
                records.push(read_record(component, record, signal.events)?);
            }
        }
    }
    let (spans, events) = encode_batch(&records);
    let written = serde_json::from_str(&spans.xor(events)?).ok()?;
    same(value, written).then_some(records)
}

fn read_record(component: &str, from: &Value, event: bool) -> Option<Record> {
    let time = |key: &str| from.get(key)?.as_str()?.parse::<u64>().ok();
    let mut fields = Map::new();
    for (key, value) in read_attributes(from.get("attributes")?)? {
        fields.insert(key.strip_prefix("ragon.")?.to_owned(), value);
    }
    let ts = if event {
        let word = from.get("severityText")?.as_str()?.to_lowercase();
        fields.insert("severity".into(), word.into());
        time("timeUnixNano")?
    } else {
        let start = time("startTimeUnixNano")?;
        let duration = time("endTimeUnixNano")?.checked_sub(start)?;
        fields.insert("duration_ns".into(), duration.into());
        fields.insert("operation".into(), from.get("name")?.clone());
        start
    };
    fields.insert("schema_version".into(), SCHEMA_VERSION.into());
    fields.insert("ts".into(), ts.into());
    fields.insert("component".into(), component.into());
    for (key, field) in [
        ("traceId", "trace_id"),
        ("spanId", "span_id"),
        ("parentSpanId", "parent_span_id"),
    ] {
        if let Some(id) = from.get(key) {
            fields.insert(field.into(), id.clone());
        }
    }
    Record::from_fields(&fields)
}

/// The attributes by name, with a number as a number.
fn read_attributes(from: &Value) -> Option<Map<String, Value>> {
    let mut out = Map::new();
    for one in from.as_array()? {
        let value = one.get("value")?;
        let value = match value.get("intValue") {
            Some(number) => number.as_str()?.parse::<u64>().ok()?.into(),
            None => value.get("stringValue").or(value.get("boolValue"))?.clone(),
        };
        out.insert(one.get("key")?.as_str()?.to_owned(), value);
    }
    Some(out)
}

/// Whether both say the same. The order of attributes and of points means nothing in OTLP.
fn same(mut a: Value, mut b: Value) -> bool {
    sort(&mut a);
    sort(&mut b);
    a == b
}

fn sort(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(sort),
        Value::Object(fields) => {
            for (key, value) in fields.iter_mut() {
                sort(value);
                let name = match key.as_str() {
                    "attributes" => "/key",
                    "dataPoints" => "/attributes/0/value/stringValue",
                    _ => continue,
                };
                if let Value::Array(items) = value {
                    let word =
                        |v: &Value| v.pointer(name).and_then(Value::as_str).map(str::to_owned);
                    items.sort_by_cached_key(word);
                }
            }
        }
        _ => {}
    }
}
