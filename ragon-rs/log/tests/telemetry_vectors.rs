//! Conformance of the O-A1 reference carrier and the typed log size projection.

use ragon_log::telemetry::TraceContext;
use ragon_log::{Env, Field, Formatter, Level};
use regex::Regex;
use serde_json::{Value, json};

const VECTORS: &str = include_str!("../../vectors/logging/telemetry-v1.json");

fn parse_traceparent<'a>(pattern: &Regex, input: &'a str) -> Option<(&'a str, &'a str, u8)> {
    let parts = pattern.captures(input)?;
    let trace_id = parts.get(1)?.as_str();
    let parent_id = parts.get(2)?.as_str();
    if trace_id == "00000000000000000000000000000000" || parent_id == "0000000000000000" {
        return None;
    }
    let flags = u8::from_str_radix(parts.get(3)?.as_str(), 16).ok()?;
    Some((trace_id, parent_id, flags))
}

#[test]
fn traceparent_vectors() {
    let vectors: Value = serde_json::from_str(VECTORS).unwrap();
    let pattern = Regex::new(r"\A00-([0-9a-f]{32})-([0-9a-f]{16})-([0-9a-f]{2})\z").unwrap();
    let cases = vectors["traceparent"].as_array().unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let got = parse_traceparent(&pattern, case["input"].as_str().unwrap());
        assert_eq!(json!(got), case["expected"], "{}", case["name"]);
    }
}

/// The product's own carrier reads every shared case as the reference parser does, and what it
/// sends on is version 00 with the reserved flag bits cleared.
#[test]
fn the_carrier_reads_the_traceparent_vectors() {
    let vectors: Value = serde_json::from_str(VECTORS).unwrap();
    for case in vectors["traceparent"].as_array().unwrap() {
        let input = case["input"].as_str().unwrap();
        let context = TraceContext::parse(input);
        let got = context.map(|c| (c.trace_id(), c.span_id(), c.flags()));
        assert_eq!(json!(got), case["expected"], "{}", case["name"]);
        if let Some(context) = context {
            let sampled = u8::from(context.sampled());
            assert_eq!(context.header(), format!("{}{sampled:02x}", &input[..53]));
            let child = context.child().unwrap();
            assert_eq!(child.trace_id(), context.trace_id());
            assert_ne!(child.span_id(), context.span_id());
        }
    }
}

#[test]
fn content_vectors() {
    let vectors: Value = serde_json::from_str(VECTORS).unwrap();
    let formatter = Formatter::new(Env::new("", "", ""), b"");
    let cases = vectors["content"].as_array().unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let fields = [Field::size_of("bytes", case["input"].as_str().unwrap())];
        let line = formatter.line(0, "gate", Level::Info, "request done", &fields);
        let expected = format!("gate INFO request done bytes={}", case["expected_bytes"]);
        assert_eq!(
            line.split_once(' ').unwrap().1,
            expected,
            "{}",
            case["name"]
        );
    }
}
