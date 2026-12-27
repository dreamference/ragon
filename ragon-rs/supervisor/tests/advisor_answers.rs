//! The Advisor's requests to a native Windows node (tracker #2952), against the answers of the Unix
//! node: both run `ragon-rs/vectors/advisor/node-requests.json`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ragon_supervisor::advisor_answers::{OFFER, PAIR, STATE, STATE_KEPT, serve};
use ragon_supervisor::json::{self, Value};

const VECTORS: &str = include_str!("../../vectors/advisor/node-requests.json");
const PEER: &str = "0123456789abcdef";
const OTHER: &str = "fedcba9876543210";

/// How long the machine has been on.
const ON: Duration = Duration::from_secs(900);

struct TestBox(PathBuf);

impl TestBox {
    fn new(name: &str) -> TestBox {
        let root = std::env::temp_dir().join(format!("ragon-advisor-answers-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(PAIR)).unwrap();
        TestBox(root)
    }

    fn offer(&self, key: &str, peer: &str) {
        let offer = Value::Object(vec![("key".into(), Value::str(key)), ("peer".into(), Value::str(peer))]);
        std::fs::write(self.0.join(PAIR).join(OFFER), offer.to_json()).unwrap();
    }

    fn state(&self, half: u32, state: &str, at: Duration) {
        let at = at.as_millis();
        let text = format!(r#"{{"half":{half},"state":"{state}","build":"b1","manifest":"m1","split":"0-23/24-44","at":{at}}}"#);
        std::fs::write(self.0.join(PAIR).join(STATE), text).unwrap();
    }

    fn ask(&self, words: &[&str], tag: &str, now: Duration) -> (Option<i32>, Vec<u8>, String) {
        ask(&self.0, words, tag, now)
    }

    fn line(&self, word: &str, tag: &str, now: Duration) -> String {
        let (code, out, err) = self.ask(&[word], tag, now);
        assert_eq!((code, err.as_str()), (Some(0), ""), "{word}");
        String::from_utf8(out).unwrap()
    }
}

impl Drop for TestBox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn ask(folder: &Path, words: &[&str], tag: &str, now: Duration) -> (Option<i32>, Vec<u8>, String) {
    let words: Vec<String> = words.iter().map(ToString::to_string).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = serve(folder, &words, tag, &|| now, &mut out, &mut err);
    (code, out, String::from_utf8(err).unwrap())
}

fn vectors() -> Value {
    json::parse(VECTORS).unwrap()
}

fn cases(vectors: &Value) -> impl Iterator<Item = (&str, Vec<&str>, &Value)> {
    vectors.get("cases").unwrap().as_array().unwrap().iter().map(|case| {
        let words = case.get("request").unwrap().as_array().unwrap().iter().map(|word| word.as_str().unwrap()).collect();
        (case.get("name").unwrap().as_str().unwrap(), words, case)
    })
}

#[test]
fn a_box_with_an_offer_answers_as_the_unix_node_does() {
    let (vectors, here, now) = (vectors(), TestBox::new("vectors"), ON);
    here.state(0, "up", now); // the pair answers, and a node that is no half of it is not told so
    for (name, words, case) in cases(&vectors) {
        let key = vectors.get("key").unwrap().as_str().unwrap();
        here.offer(if case.get("no_key").is_some() { "" } else { key }, PEER);
        let (code, out, err) = here.ask(&words, OTHER, now);
        assert_eq!(code, case.get("exit").unwrap().as_f64().map(|code| code as i32), "{name}");
        assert_eq!(err, case.get("stderr").and_then(Value::as_str).unwrap_or(""), "{name}");
        match case.get("zeros").and_then(Value::as_u64) {
            Some(size) => assert!(out.len() as u64 == size && out.iter().all(|byte| *byte == 0), "{name}"),
            None => assert_eq!(out, case.get("stdout").and_then(Value::as_str).unwrap_or("").as_bytes(), "{name}"),
        }
    }
}

#[test]
fn a_box_without_an_offer_answers_nothing() {
    let (vectors, here, now) = (vectors(), TestBox::new("no-offer"), ON);
    here.state(0, "up", now); // the state alone, as a removal that was cut off leaves it
    for (name, words, _) in cases(&vectors) {
        assert_eq!(here.ask(&words, PEER, now), (None, Vec::new(), String::new()), "{name}");
        assert_eq!(ask(&here.0.join("missing"), &words, PEER, now).0, None, "{name}");
    }
    std::fs::write(here.0.join(PAIR).join(OFFER), "{").unwrap();
    assert_eq!(here.ask(&["advisor-key"], PEER, now).0, None);
}

#[test]
fn only_the_front_with_its_back_says_ready() {
    let (here, now) = (TestBox::new("ready"), ON);
    here.offer("", PEER);
    assert_eq!(here.line("advisor-status", PEER, now), "not ready\n"); // no service ever ran
    for (half, state, answer) in [
        (0, "up", "ready\n"),
        (0, "loading", "not ready\n"),
        (0, "loaded", "not ready\n"),
        (0, "down", "not ready\n"),
        (0, "stopped", "not ready\n"),
        (1, "up", "not ready\n"), // the back never says so, or two backs could ask each other
        (1, "listening", "not ready\n"),
        (7, "up", "not ready\n"),
    ] {
        here.state(half, state, now);
        assert_eq!(here.line("advisor-status", PEER, now), answer, "{half} {state}");
        assert_eq!(here.line("advisor-status", OTHER, now), "not ready\n", "{half} {state}");
    }
}

#[test]
fn the_record_is_of_a_half_that_serves() {
    let (vectors, here, now) = (vectors(), TestBox::new("record"), ON);
    here.offer("", PEER);
    let back = format!("{}\n", vectors.get("record_line").unwrap().as_str().unwrap());
    let front = back.replace("\"half\": 1", "\"half\": 0");
    for (half, state, answer) in [
        (1, "listening", back.as_str()),
        (1, "up", &back),
        (1, "down", &back),
        (1, "loaded", "not ready\n"), // it does not listen yet
        (1, "loading", "not ready\n"),
        (1, "stopped", "not ready\n"),
        (0, "loaded", &front),
        (0, "up", &front),
        (0, "down", &front),
        (0, "loading", "not ready\n"),
    ] {
        here.state(half, state, now);
        assert_eq!(here.line("advisor-record", PEER, now), answer, "{half} {state}");
        assert_eq!(here.line("advisor-record", OTHER, now), "not ready\n", "{half} {state}");
    }
}

#[test]
fn a_state_that_nobody_renews_counts_for_nothing() {
    let (here, now) = (TestBox::new("old"), ON);
    here.offer("", PEER);
    for (at, answer) in [
        (now - STATE_KEPT, "ready\n"),
        (now - STATE_KEPT - Duration::from_millis(1), "not ready\n"),
        (now + Duration::from_millis(1), "not ready\n"), // of another boot
    ] {
        here.state(0, "up", at);
        assert_eq!(here.line("advisor-status", PEER, now), answer);
    }
    std::fs::write(here.0.join(PAIR).join(STATE), "{\"half\":0,\"state\":\"up\"").unwrap();
    assert_eq!(here.line("advisor-status", PEER, now), "not ready\n");
}

#[test]
fn a_state_that_is_written_during_the_reading_is_not_of_the_future() {
    let here = TestBox::new("meanwhile");
    here.offer("", PEER);
    here.state(0, "up", ON);
    let now = || {
        here.state(0, "up", ON + Duration::from_secs(2));
        ON + Duration::from_secs(1)
    };
    let mut out = Vec::new();
    serve(&here.0, &["advisor-status".to_string()], PEER, &now, &mut out, &mut Vec::new());
    assert_eq!(String::from_utf8(out).unwrap(), "ready\n");
}

#[test]
fn a_key_without_a_tag_is_nobodys_peer() {
    let (here, now) = (TestBox::new("no-peer"), ON);
    here.offer("", ""); // the setup has not read the peer's key yet
    here.state(0, "up", now);
    assert_eq!(here.line("advisor-status", "", now), "not ready\n");
}
