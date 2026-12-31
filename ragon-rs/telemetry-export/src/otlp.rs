//! The bodies of OTLP/HTTP JSON: spans are traces and events are logs, as [`ragon_log::telemetry::otlp`]
//! writes them everywhere, and the three instruments that come from spans and events are metrics
//! (specs/DREAMFERENCE_OBSERVABILITY.md §2.1 and §2.3).

use std::collections::BTreeMap;

use ragon_log::telemetry::Record;
use ragon_log::telemetry::instrument::{self, Instrument};
use ragon_log::telemetry::otlp::{decode_line, encode_batch};
use serde_json::{Map, Value, json};

/// The operations whose `duration_ns` event is a client's first word (`ragon telemetry` uses the same).
const FIRST_WORD: [&str; 5] = [
    "desktop.send",
    "web.submit",
    "messenger.accept",
    "cli.turn",
    "cli.exec",
];
const QUEUE: &str = "gate.route";
/// In seconds.
const BOUNDS: [f64; 14] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0,
];

/// A record of the schema and nothing else, with its fields as they were written.
pub struct Item {
    record: Record,
    fields: Map<String, Value>,
    pub ts: u64,
    /// Its turn may leave the machine. Nothing sends an item without it ([`crate::export`]).
    pub exportable: bool,
}

impl Item {
    /// The records of a line of the store; `None` for a line that is none of its own.
    pub fn read(line: &[u8]) -> Option<Vec<Item>> {
        // The schema is the filter: a record holds words of fixed tables, ids and numbers only.
        decode_line(line)?.into_iter().map(Item::of).collect()
    }

    fn of(record: Record) -> Option<Item> {
        let Ok(Value::Object(fields)) = serde_json::from_str(&record.to_json()) else {
            return None;
        };
        let ts = fields.get("ts")?.as_u64()?;
        let exportable = record.is_exportable();
        Some(Item {
            record,
            fields,
            ts,
            exportable,
        })
    }

    fn word(&self, key: &str) -> Option<&str> {
        self.fields.get(key)?.as_str()
    }

    fn number(&self, key: &str) -> Option<u64> {
        self.fields.get(key)?.as_u64()
    }

    fn is_span(&self) -> bool {
        !self.fields.contains_key("severity")
    }
}

/// What was measured since the generation began, by the values of the instrument's dimensions.
#[derive(Default)]
struct Series {
    count: u64,
    sum: f64,
    buckets: [u64; BOUNDS.len() + 1],
}

/// The names and values of an instrument's dimensions.
type Dimensions = Vec<(&'static str, String)>;

/// The counters and histograms of one generation. Bounded: a dimension's values are a fixed table.
pub struct Metrics {
    since: u64,
    dirty: bool,
    series: BTreeMap<(&'static str, Dimensions), Series>,
}

impl Metrics {
    pub fn new(since: u64) -> Metrics {
        Metrics {
            since,
            dirty: false,
            series: BTreeMap::new(),
        }
    }

    pub(crate) fn acknowledge(&mut self) {
        self.dirty = false;
    }

    fn add(&mut self, of: Instrument, item: &Item, seconds: f64) {
        let dimensions = of
            .dimensions
            .iter()
            .filter_map(|d| Some((*d, item.word(d)?.to_string())))
            .collect();
        let series = self.series.entry((of.name, dimensions)).or_default();
        self.dirty = true;
        series.count += 1;
        series.sum += seconds;
        let bucket = BOUNDS.partition_point(|bound| *bound < seconds);
        series.buckets[bucket] += 1;
    }

    fn take(&mut self, item: &Item) {
        let operation = item.word("operation").unwrap_or_default();
        let outcome = item.word("outcome");
        let seconds = item.number("duration_ns").map(|ns| ns as f64 / 1e9);
        if item.is_span() {
            if let Some(seconds) = seconds.filter(|_| operation == QUEUE) {
                self.add(instrument::QUEUE_WAIT, item, seconds);
            }
            if !matches!(outcome, Some("ok" | "cancelled")) {
                self.add(instrument::ERRORS, item, 0.0);
            }
        } else if let Some(seconds) = seconds
            && outcome.is_none()
            && FIRST_WORD.contains(&operation)
        {
            self.add(instrument::CLIENT_FIRST_WORD, item, seconds);
        }
    }

    fn points(&self, of: Instrument, now: u64) -> Vec<Value> {
        self.series
            .iter()
            .filter(|((name, _), _)| *name == of.name)
            .map(|((_, dimensions), series)| {
                let attributes: Vec<Value> = dimensions
                    .iter()
                    .map(|(key, word)| {
                        json!({"key": format!("ragon.{key}"), "value": {"stringValue": word}})
                    })
                    .collect();
                let mut point = json!({
                    "attributes": attributes,
                    "startTimeUnixNano": self.since.to_string(),
                    "timeUnixNano": now.to_string(),
                });
                if of.kind == instrument::Kind::Histogram {
                    point["count"] = series.count.to_string().into();
                    point["sum"] = series.sum.into();
                    point["explicitBounds"] = json!(BOUNDS);
                    point["bucketCounts"] = series.buckets.iter().map(u64::to_string).collect();
                } else {
                    point["asInt"] = series.count.to_string().into();
                }
                point
            })
            .collect()
    }

    fn body(&self, now: u64) -> Option<Vec<u8>> {
        let mut metrics = Vec::new();
        for of in [
            instrument::QUEUE_WAIT,
            instrument::CLIENT_FIRST_WORD,
            instrument::ERRORS,
        ] {
            let points = self.points(of, now);
            if points.is_empty() {
                continue;
            }
            // 2: since `startTimeUnixNano`, so a batch that was lost costs no count.
            let mut data = json!({"dataPoints": points, "aggregationTemporality": 2});
            if of.kind == instrument::Kind::Counter {
                data["isMonotonic"] = true.into();
            }
            let mut metric = json!({"name": of.name, "unit": of.unit});
            let kind = match of.kind {
                instrument::Kind::Counter => "sum",
                _ => of.kind.word(),
            };
            metric[kind] = data;
            metrics.push(metric);
        }
        let body = json!({"resourceMetrics": [{
            "resource": {"attributes": [{"key": "service.name", "value": {"stringValue": "ragon"}}]},
            "scopeMetrics": [{"scope": {"name": "ragon"}, "metrics": metrics}],
        }]});
        (!metrics.is_empty()).then(|| body.to_string().into_bytes())
    }
}

/// The bodies of one batch by signal; a signal without a value has none.
pub fn bodies(items: &[Item], metrics: &mut Metrics, now: u64) -> Vec<(&'static str, Vec<u8>)> {
    for item in items {
        metrics.take(item);
    }
    let records: Vec<Record> = items.iter().map(|item| item.record.clone()).collect();
    let (traces, logs) = encode_batch(&records);
    let mut out = Vec::new();
    out.extend(traces.map(|body| ("traces", body.into_bytes())));
    if metrics.dirty
        && let Some(body) = metrics.body(now)
    {
        out.push(("metrics", body));
    }
    out.extend(logs.map(|body| ("logs", body.into_bytes())));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ragon_log::telemetry::TraceContext;
    use ragon_log::telemetry::{ErrorKind, Operation, Outcome, Severity};

    fn op(component: &str, name: &str) -> Operation {
        Operation::registered(component, name).unwrap()
    }

    fn item(record: Record) -> Item {
        Item::of(record).unwrap()
    }

    #[test]
    fn a_line_outside_the_schema_is_not_an_item() {
        for line in [
            "",
            "{}",
            r#"{"schema_version":1,"ts":1,"component":"web","operation":"web.turn","severity":"info"}"#,
            r#"{"resourceLogs":[{"message":"secret"}]}"#,
        ] {
            assert!(Item::read(line.as_bytes()).is_none(), "{line}");
        }
    }

    #[test]
    fn spans_events_and_instruments_become_the_three_signals() {
        let root = TraceContext::root().unwrap();
        let child = root.child().unwrap();
        let route = op("gate", "gate.route");
        let items = [
            item(
                Record::span(
                    route,
                    &child,
                    Some(&root),
                    1_000,
                    2_000_000_000,
                    Outcome::Timeout,
                )
                .error_kind(ErrorKind::Unavailable)
                .bytes(u64::MAX),
            ),
            item(Record::span(
                route,
                &root,
                None,
                1_000,
                30_000_000,
                Outcome::Cancelled,
            )),
            item(
                Record::event(op("web", "web.submit"), Severity::Info, 5)
                    .in_span(&root)
                    .duration_ns(500_000_000),
            ),
        ];
        let mut metrics = Metrics::new(7);
        let bodies = bodies(&items, &mut metrics, 9);
        let of = |signal: &str| -> Value {
            let body = &bodies.iter().find(|(s, _)| *s == signal).unwrap().1;
            serde_json::from_slice(body).unwrap()
        };
        assert_eq!(bodies.len(), 3);

        let traces = of("traces");
        let scope = &traces["resourceSpans"][0]["scopeSpans"][0];
        assert_eq!(scope["scope"]["name"], "ragon.gate");
        let span = &scope["spans"][0];
        assert_eq!(span["traceId"].as_str().unwrap().len(), 32);
        assert_eq!(span["parentSpanId"], scope["spans"][1]["spanId"]);
        assert_eq!(span["startTimeUnixNano"], "1000");
        assert_eq!(span["endTimeUnixNano"], "2000001000");
        assert_eq!(span["status"]["code"], 2);
        assert_eq!(scope["spans"][1]["status"], json!({}));
        // The largest number that OTLP has, in the place of a larger one.
        assert!(
            span["attributes"].as_array().unwrap().contains(
                &json!({"key": "ragon.bytes", "value": {"intValue": i64::MAX.to_string()}})
            )
        );

        let logs = of("logs");
        let log = &logs["resourceLogs"][0]["scopeLogs"][0]["logRecords"][0];
        assert_eq!(log["severityNumber"], 9);
        assert_eq!(log["body"]["stringValue"], "web.submit");

        let metrics_body = of("metrics");
        let shown = &metrics_body["resourceMetrics"][0]["scopeMetrics"][0]["metrics"];
        assert_eq!(shown[0]["name"], "ragon.queue.wait");
        let points = shown[0]["histogram"]["dataPoints"].as_array().unwrap();
        assert_eq!(points.len(), 2, "one for each outcome");
        for point in points {
            assert_eq!(point["count"], "1");
            assert_eq!(point["startTimeUnixNano"], "7");
            assert_eq!(
                point["bucketCounts"].as_array().unwrap().len(),
                BOUNDS.len() + 1
            );
        }
        assert_eq!(shown[1]["name"], "ragon.client.first_word");
        assert_eq!(shown[1]["histogram"]["dataPoints"][0]["sum"], 0.5);
        assert_eq!(shown[2]["name"], "ragon.operation.errors");
        let errors = &shown[2]["sum"];
        assert_eq!(errors["isMonotonic"], true);
        assert_eq!(
            errors["dataPoints"].as_array().unwrap().len(),
            1,
            "a cancelled span is none"
        );
        assert_eq!(errors["dataPoints"][0]["asInt"], "1");
    }

    #[test]
    fn counts_go_on_from_batch_to_batch_and_are_sent_only_when_they_change() {
        let span = TraceContext::root().unwrap();
        let wait = || {
            item(Record::span(
                op("gate", "gate.route"),
                &span,
                None,
                1,
                1,
                Outcome::Ok,
            ))
        };
        let turn = item(Record::span(
            op("web", "web.turn"),
            &span,
            None,
            1,
            1,
            Outcome::Ok,
        ));
        let mut metrics = Metrics::new(1);
        bodies(&[wait()], &mut metrics, 2);
        let second = bodies(&[wait()], &mut metrics, 3);
        let body: Value = serde_json::from_slice(&second[1].1).unwrap();
        let metric = &body["resourceMetrics"][0]["scopeMetrics"][0]["metrics"][0];
        assert_eq!(metric["histogram"]["dataPoints"][0]["count"], "2");
        metrics.acknowledge();
        let quiet: Vec<_> = bodies(&[turn], &mut metrics, 4)
            .iter()
            .map(|b| b.0)
            .collect();
        assert_eq!(quiet, ["traces"]);
    }
}
