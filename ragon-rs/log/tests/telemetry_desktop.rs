//! The desktop app's records (desktop/electron/src/telemetry.ts writes exactly this fixture in its own
//! test) are read by the writer as they were meant, field for field.

use ragon_log::telemetry::Record;
use serde_json::Value;

#[test]
fn the_desktops_spans_are_read_whole() {
    let spans: Vec<Value> =
        serde_json::from_str(include_str!("../../vectors/logging/desktop-spans.json")).unwrap();
    assert_eq!(spans.len(), 6);
    for span in spans {
        let record = Record::from_json(span.to_string().as_bytes()).expect("a valid record");
        assert_eq!(serde_json::from_str::<Value>(&record.to_json()).unwrap(), span);
    }
}

#[test]
fn the_desktops_first_word_is_read_whole() {
    let words: Vec<Value> =
        serde_json::from_str(include_str!("../../vectors/logging/desktop-first-word.json"))
            .unwrap();
    assert_eq!(words.len(), 1);
    let record = Record::from_json(words[0].to_string().as_bytes()).expect("a valid record");
    assert_eq!(
        serde_json::from_str::<Value>(&record.to_json()).unwrap(),
        words[0]
    );
}
