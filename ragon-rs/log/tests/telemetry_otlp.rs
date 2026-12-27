//! The records as OTLP JSON, by the shared cases that every sender and reader is held to.

use ragon_log::telemetry::otlp::{Message, decode, decode_line, encode, encode_batch};
use ragon_log::telemetry::{
    Drops, ErrorKind, OPERATIONS, Operation, Outcome, RECORD_MAX_BYTES, Record, Severity,
    TraceContext, reason,
};
use serde_json::Value;

const NUMBER_MAX: u64 = i64::MAX as u64;
const VECTORS: &str = include_str!("../../vectors/logging/telemetry-otlp-v1.json");

/// The cases of one kind, each with its name; never none.
fn cases(kind: &str) -> Vec<(String, Value)> {
    let vectors: Value = serde_json::from_str(VECTORS).unwrap();
    let cases = vectors[kind].as_array().unwrap();
    assert!(!cases.is_empty(), "{kind}");
    let named = |case: &Value| (case["name"].as_str().unwrap().to_owned(), case.clone());
    cases.iter().map(named).collect()
}

fn value(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn record(from: &Value) -> Record {
    Record::from_json(from.to_string().as_bytes()).unwrap()
}

/// Turns every list of attributes and of points round.
fn turned(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(turned),
        Value::Object(fields) => {
            for (key, value) in fields {
                turned(value);
                if let ("attributes" | "dataPoints", Value::Array(items)) = (key.as_str(), value) {
                    items.reverse();
                }
            }
        }
        _ => {}
    }
}

#[test]
fn every_kind_of_record_is_written_and_read_as_the_shared_cases_say() {
    for (name, case) in cases("records") {
        let message = Message::Record(record(&case["record"]));
        assert_eq!(value(&encode(&message)), case["payload"], "{name}");
        let payload = case["payload"].to_string();
        assert_eq!(decode(payload.as_bytes()), Some(message.clone()), "{name}");
        let mut other = case["payload"].clone();
        turned(&mut other);
        assert_eq!(
            decode(other.to_string().as_bytes()),
            Some(message),
            "{name}, turned round"
        );
    }
}

/// The integers of OTLP have a sign, and a reader drops the whole line that holds a larger one.
#[test]
fn a_number_that_otlp_cannot_hold_is_written_as_the_largest_one() {
    for (name, case) in cases("clamped") {
        let text = encode(&Message::Record(record(&case["record"])));
        assert_eq!(value(&text), case["payload"], "{name}");
        assert!(decode(text.as_bytes()).is_some(), "{name}");
    }
    let report = |n: u64| Message::Dropped {
        producer: None,
        totals: Drops::from([(reason::UNAVAILABLE, n)]),
        cumulative: false,
    };
    assert_eq!(encode(&report(u64::MAX)), encode(&report(NUMBER_MAX)));
}

#[test]
fn a_loss_report_is_written_and_read_as_the_shared_cases_say() {
    for (name, case) in cases("dropped") {
        let totals = case["totals"].as_object().unwrap().iter().map(|(word, n)| {
            let why = reason::ALL.into_iter().find(|known| known == word).unwrap();
            (why, n.as_u64().unwrap())
        });
        let message = Message::Dropped {
            producer: case["producer"].as_str().map(str::to_owned),
            totals: totals.collect::<Drops>(),
            cumulative: case["cumulative"].as_bool().unwrap(),
        };
        assert_eq!(value(&encode(&message)), case["payload"], "{name}");
        let mut other = case["payload"].clone();
        turned(&mut other);
        for payload in [&case["payload"], &other] {
            let read = decode(payload.to_string().as_bytes());
            assert_eq!(read, Some(message.clone()), "{name}");
        }
    }
}

#[test]
fn everything_else_is_refused() {
    for (name, case) in cases("refused") {
        // A case that is no JSON is text.
        let payload = match &case["payload"] {
            Value::String(text) => text.clone(),
            value => value.to_string(),
        };
        assert_eq!(decode(payload.as_bytes()), None, "{name}");
    }
}

/// The message as text. Of its members, counted from the outside in, `twice` writes the one at `left`.
fn written(value: &Value, left: &mut usize, twice: fn(&str, &str) -> String) -> String {
    match value {
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(|v| written(v, left, twice)).collect();
            format!("[{}]", items.join(","))
        }
        Value::Object(fields) => {
            let mut members = Vec::new();
            for (key, value) in fields {
                let this = *left == 0;
                *left = left.wrapping_sub(1);
                let value = written(value, left, twice);
                members.push(if this {
                    twice(key, &value)
                } else {
                    format!("\"{key}\":{value}")
                });
            }
            format!("{{{}}}", members.join(","))
        }
        other => other.to_string(),
    }
}

/// The message as often as it has members, each time with another one written twice.
fn repeated(message: &Value) -> Vec<String> {
    let twice: [fn(&str, &str) -> String; 4] = [
        |key, value| format!("\"{key}\":\"free text\",\"{key}\":{value}"),
        |key, value| format!("\"{key}\":{value},\"{key}\":\"free text\""),
        |key, value| format!("\"{key}\":{value},\"{key}\":{value}"),
        |key, value| {
            let first = key.as_bytes()[0];
            format!(
                "\"\\u{first:04x}{}\":\"free text\",\"{key}\":{value}",
                &key[1..]
            )
        },
    ];
    let mut left = usize::MAX;
    assert_eq!(value(&written(message, &mut left, twice[0])), *message);
    let members = usize::MAX - left;
    assert!(members > 10, "{members}");
    let texts = twice.map(|twice| (0..members).map(move |n| written(message, &mut { n }, twice)));
    texts.into_iter().flatten().collect()
}

/// A JSON reader that keeps the last of two members hides what the other one said.
#[test]
fn a_record_with_a_member_twice_is_refused_wherever_it_is() {
    for (name, case) in cases("records") {
        for text in repeated(&case["payload"]) {
            assert_eq!(decode(text.as_bytes()), None, "{name}: {text}");
            assert_eq!(decode_line(text.as_bytes()), None, "{name}: {text}");
        }
    }
    for (name, case) in cases("lines") {
        for text in repeated(&case["line"]) {
            assert_eq!(decode_line(text.as_bytes()), None, "{name}: {text}");
        }
    }
}

#[test]
fn a_loss_report_with_a_member_twice_is_refused_wherever_it_is() {
    for (name, case) in cases("dropped") {
        for text in repeated(&case["payload"]) {
            assert_eq!(decode(text.as_bytes()), None, "{name}: {text}");
        }
    }
}

/// No word of the tables needs an escape. The last case is how serde_json, built with `raw_value`, takes
/// JSON out of a string, where a member could stand twice unseen.
#[test]
fn a_message_with_an_escape_is_refused() {
    let text = cases("records")[0].1["payload"].to_string();
    assert!(decode(text.as_bytes()).is_some());
    let inside = text.replacen("\"kind\":1", "\"kind\":2,\"kind\":1", 1);
    let inside = serde_json::json!({"$serde_json::private::RawValue": inside});
    for other in [
        text.replacen("\"kind\"", "\"k\\u0069nd\"", 1),
        text.replacen("ragon", "r\\u0061gon", 1),
        inside.to_string(),
    ] {
        assert_ne!(other, text);
        assert_eq!(decode(other.as_bytes()), None, "{other}");
        assert_eq!(decode_line(other.as_bytes()), None, "{other}");
    }
}

#[test]
fn a_line_of_a_file_holds_a_batch_and_a_damaged_one_holds_nothing() {
    for (name, case) in cases("lines") {
        let records: Vec<Record> = case["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(record)
            .collect();
        let (spans, events) = encode_batch(&records);
        let line = spans.xor(events).unwrap();
        assert_eq!(value(&line), case["line"], "{name}");
        assert!(!line.contains('\n'), "{name}");
        assert_eq!(decode_line(line.as_bytes()), Some(records), "{name}");
        assert_eq!(
            decode_line(&line.as_bytes()[..line.len() - 1]),
            None,
            "{name}"
        );
        assert_eq!(
            decode_line(line.replacen("1700", "17x0", 1).as_bytes()),
            None,
            "{name}"
        );
    }
    assert_eq!(encode_batch(&[]), (None, None));
}

#[test]
fn a_batch_of_both_kinds_is_two_lines_that_lose_nothing() {
    let records: Vec<Record> = cases("records")
        .iter()
        .map(|(_, c)| record(&c["record"]))
        .collect();
    let (spans, events) = encode_batch(&records);
    let read = [spans, events].map(|line| decode_line(line.unwrap().as_bytes()).unwrap());
    let read = read.concat();
    assert_eq!(read.len(), records.len());
    for record in &records {
        let times = |of: &[Record]| of.iter().filter(|r| *r == record).count();
        assert_eq!(times(&read), times(&records), "{}", record.to_json());
    }
}

/// A message has to fit in a frame whatever its record says.
#[test]
fn the_longest_record_of_every_operation_fits_in_a_frame() {
    let root = TraceContext::root().unwrap();
    let mut longest = 0;
    for (component, name) in OPERATIONS {
        let operation = Operation::registered(component, name).unwrap();
        // The last start with this duration; any longer time has as many digits.
        let (duration, start) = (10_u64.pow(19), u64::MAX - 10_u64.pow(19));
        for record in [
            Record::span(
                operation,
                &root,
                Some(&root),
                start,
                duration,
                Outcome::Disconnected,
            ),
            Record::event(operation, Severity::Error, u64::MAX)
                .in_span(&root)
                .outcome(Outcome::Disconnected)
                .duration_ns(NUMBER_MAX),
        ] {
            let record = record
                .error_kind(ErrorKind::ResourceExhausted)
                .bytes(NUMBER_MAX)
                .count(NUMBER_MAX)
                .attempt(u32::MAX)
                .exportable(true);
            let text = encode(&Message::Record(record.clone()));
            assert_eq!(decode(text.as_bytes()), Some(Message::Record(record)));
            longest = longest.max(text.len());
        }
    }
    println!("the longest record has {longest} bytes");
    assert!(longest + 4 <= RECORD_MAX_BYTES, "{longest}");
}
