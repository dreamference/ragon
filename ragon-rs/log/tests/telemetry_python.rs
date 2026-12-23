//! The model gate's and `ragon-admin`'s records (tests/test_telemetry_producer.py writes exactly this
//! fixture with the Python producer) are read by the writer as they were meant, field for field.

use ragon_log::telemetry::Record;
use serde_json::Value;

#[test]
fn the_python_spans_are_read_whole() {
    let spans: Vec<Value> =
        serde_json::from_str(include_str!("../../vectors/logging/python-spans.json")).unwrap();
    assert_eq!(spans.len(), 8);
    for span in spans {
        let record = Record::from_json(span.to_string().as_bytes()).expect("a valid record");
        assert_eq!(serde_json::from_str::<Value>(&record.to_json()).unwrap(), span);
    }
}
