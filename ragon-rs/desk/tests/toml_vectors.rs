//! The Python and the Rust parts read a configuration file alike, as TOML 1.1 (tracker issue 1225).
//! `tests/test_toml_reader.py` reads the same cases with the Python reader.

use serde_json::Value as Json;

const CASES: &str = include_str!("../../vectors/toml-1-1.json");

/// The value as the case file writes it: a date or a time is its text, with seconds.
fn plain(value: toml::Value) -> Json {
    match value {
        toml::Value::String(text) => Json::from(text),
        toml::Value::Integer(number) => Json::from(number),
        toml::Value::Float(number) => Json::from(number),
        toml::Value::Boolean(on) => Json::from(on),
        toml::Value::Datetime(date) => {
            let text = date.to_string();
            Json::from(if text.matches(':').count() == 1 { format!("{text}:00") } else { text })
        }
        toml::Value::Array(items) => items.into_iter().map(plain).collect(),
        toml::Value::Table(table) => {
            Json::Object(table.into_iter().map(|(key, item)| (key, plain(item))).collect())
        }
    }
}

fn cases(kind: &str) -> Vec<Json> {
    let all: Json = serde_json::from_str(CASES).unwrap();
    all[kind].as_array().unwrap().clone()
}

#[test]
fn a_valid_text_has_the_values_of_the_case() {
    for case in cases("valid") {
        let table: toml::Table = case["toml"].as_str().unwrap().parse().unwrap_or_else(|err| {
            panic!("{}: {err}", case["name"]);
        });
        assert_eq!(plain(toml::Value::Table(table)), case["values"], "{}", case["name"]);
    }
}

#[test]
fn an_invalid_text_is_refused() {
    for case in cases("invalid") {
        let read = case["toml"].as_str().unwrap().parse::<toml::Table>();
        assert!(read.is_err(), "{}: {read:?}", case["name"]);
    }
}
