//! No text from outside in any store of the Rust writer while telemetry is on (OBSERVABILITY O4,
//! tracker #181). The cases are Python's (`tests/test_log_content_free.py`); the sentinels are the
//! prompt, the code and the file of `telemetry-v1.json`.

use ragon_log::telemetry::{Operation, Outcome, Producer, Record, TraceContext, Writer};
use ragon_log::{
    ContentFree, Env, Field, FileSink, Formatter, Kind, Level, Logger, Rotation, Sink, Value, content_free,
    output_line,
};
use serde_json::Value as Json;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const LONG: Duration = Duration::from_secs(20);
const EPOCH_MS: u64 = 1_794_408_000_123;
/// Each sentinel's own word.
const WORDS: [&str; 3] = ["marigold", "maple", "sequoia"];

fn cases() -> Json {
    serde_json::from_str(include_str!("../../vectors/logging/content-free.json")).unwrap()
}

fn sentinels() -> Vec<String> {
    let vectors: Json = serde_json::from_str(include_str!("../../vectors/logging/telemetry-v1.json")).unwrap();
    vectors["content"].as_array().unwrap().iter().map(|c| c["input"].as_str().unwrap().to_string()).collect()
}

fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

/// A sentinel as it is, as JSON, quoted by a log, in escapes, in hex and in percent escapes.
fn forms(text: &str) -> Vec<String> {
    vec![
        text.to_string(),
        serde_json::json!({ "text": text }).to_string(),
        ragon_log::quote(text),
        text.chars().map(|c| format!("\\u{:04x}", c as u32)).collect(),
        hex(text),
        text.bytes().map(|b| format!("%{b:02x}")).collect(),
        text.to_uppercase(),
    ]
}

/// The words of the sentinels a store holds in any of the [`forms`].
fn leaks(text: &str) -> Vec<&'static str> {
    let text = text.to_lowercase();
    let held = |word: &str| forms(word).iter().any(|form| text.contains(&form.to_lowercase()));
    WORDS.into_iter().filter(|word| held(word)).collect()
}

/// Every file below a folder, unpacked.
fn files(dir: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(files(&path));
        } else if path.is_file() {
            let mut data = std::fs::read(&path).unwrap();
            if data.starts_with(&[0x1f, 0x8b]) {
                let packed = std::mem::take(&mut data);
                flate2::read::GzDecoder::new(packed.as_slice()).read_to_end(&mut data).unwrap();
            }
            out.push((path.file_name().unwrap().to_string_lossy().into_owned(), String::from_utf8_lossy(&data).into_owned()));
        }
    }
    out.sort();
    out
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn field(spec: &Json) -> Field {
    let (kind, key, v) = (spec["type"].as_str().unwrap(), spec["key"].as_str().unwrap(), &spec["value"]);
    let value = match v {
        Json::Number(n) => n.as_i64().map_or_else(|| Value::Float(n.as_f64().unwrap()), Value::Int),
        Json::String(s) => Value::Text(s.clone()),
        _ => {
            let message = v["hex"].as_str().map_or_else(|| v["message"].as_str().unwrap().as_bytes().to_vec(), unhex);
            return Field::error(key, v["class"].as_str().unwrap(), message);
        }
    };
    let allowed = spec["allowed"].as_array().into_iter().flatten().map(|a| a.as_str().unwrap().to_string()).collect();
    Field { allowed, ..Field::new(Kind::from_name(kind), key, value) }
}

#[test]
fn a_field_is_written_without_content() {
    let formatter = Formatter::new(Env::default(), b"").without_content();
    let cases = cases();
    let cases = cases["fields"].as_array().unwrap();
    assert!(cases.len() >= 20);
    for case in cases {
        let s = |k: &str| case[k].as_str().unwrap();
        let level = Level::from_word(s("level")).flatten().unwrap();
        let fields: Vec<Field> = case["fields"].as_array().unwrap().iter().map(field).collect();
        let line = formatter.line(EPOCH_MS, s("component"), level, s("message"), &fields);
        assert_eq!(line.split_once(' ').unwrap().1, s("expected"), "{}", s("name"));
        assert!(content_free(&line), "{line}");
    }
}

#[test]
fn a_line_is_judged_as_python_judges_it() {
    for case in cases()["lines"].as_array().unwrap() {
        let line = case["line"].as_str().unwrap();
        assert_eq!(content_free(line), case["allowed"].as_bool().unwrap(), "{}", case["name"]);
    }
    assert!(content_free(&output_line(EPOCH_MS, "app-server", 42)));
}

/// Every kind of field with every form of a sentinel in it, as a failure would log it.
fn log_all(logger: &Logger) -> usize {
    let mut lines = 0;
    for text in sentinels() {
        for form in forms(&text) {
            let form = form.as_str();
            for fields in [
                vec![Field::quoted("note", form), Field::path("path", form)],
                vec![Field::url("url", format!("https://h/{form}")), Field::pseudo("who", form)],
                vec![Field::version("version", form), Field::id("session", form), Field::addr("client", form)],
                vec![Field::count("count", form), Field::enumeration("finish", form, &["stop"])],
                vec![Field::error("error", "Error", form), Field::error("cause", form, form)],
                vec![Field::new(Kind::Unknown, "text", form), Field::size_of("bytes", form)],
            ] {
                logger.error("request failed", &fields);
                assert!(logger.flush(LONG));
                lines += 1;
            }
        }
    }
    lines
}

fn rotation(max_bytes: u64) -> Rotation {
    Rotation { max_bytes, ..Rotation::default() }
}

#[test]
fn no_file_nor_compressed_rotation_holds_content() {
    let dir = tempfile::tempdir().unwrap();
    // The size is looked at once a second, or by a new writer: one after the other rotates.
    for _ in 0..4 {
        let sink = FileSink::new(dir.path(), "web", rotation(1));
        let logger = Logger::without_content("web", Some(Level::Trace), Box::new(sink));
        assert!(log_all(&logger) > 100);
    }
    let files = files(dir.path());
    let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    assert!(names.contains(&"web.log") && names.contains(&"web.1.log") && names.contains(&"web.2.log.gz"), "{names:?}");
    for (name, text) in &files {
        assert!(leaks(text).is_empty(), "{name} holds {:?}", leaks(text));
        assert!(text.lines().all(content_free), "{name}");
    }
    let (_, first) = files.iter().find(|(name, _)| name == "web.2.log.gz").unwrap();
    assert!(first.contains("request failed note_bytes=42 path_bytes=42"), "{first}");
}

/// Collects the lines a sink gets.
#[derive(Clone, Default)]
struct Collect(Arc<Mutex<Vec<String>>>);
impl Sink for Collect {
    fn write(&mut self, _level: Level, line: &str, _now_ms: u64) -> bool {
        self.0.lock().unwrap().push(line.to_string());
        true
    }
}

#[test]
fn a_line_past_the_formatter_is_replaced_by_its_size() {
    let lines = Collect::default();
    let mut sink = ContentFree::new("web", Box::new(lines.clone()));
    for text in sentinels() {
        for form in forms(&text) {
            assert!(sink.write(Level::Info, &form, EPOCH_MS));
        }
    }
    let lines = lines.0.lock().unwrap();
    assert_eq!(lines.len(), 21);
    assert!(lines[0].ends_with(" web WARN log line refused reason=content bytes=42"), "{}", lines[0]);
    assert!(lines.iter().all(|line| content_free(line)));
    assert!(leaks(&lines.join("\n")).is_empty());
}

/// The suppression notes of the sampler pass the check in front of the sink.
#[test]
fn the_writers_own_notes_are_not_refused() {
    let lines = Collect::default();
    let logger = Logger::without_content("web", Some(Level::Info), Box::new(lines.clone()));
    for _ in 0..200 {
        logger.warn("queue is full", &[]);
    }
    std::thread::sleep(Duration::from_millis(1100));
    logger.info("turn done", &[Field::ms("ms", 3)]);
    assert!(logger.flush(LONG));
    let text = lines.0.lock().unwrap().join("\n");
    assert!(text.contains("log lines suppressed site=\"queue is full\" count="), "{text}");
    assert!(!text.contains("refused"), "{text}");
}

/// The store of the traces: sizes of the content, and a producer that puts it in is not admitted.
#[test]
fn the_trace_store_holds_no_content() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("telemetry");
    let writer = Writer::start(true, &dir).unwrap().unwrap();
    let producer = Producer::start(true, "web", &dir).unwrap();
    let operation = Operation::registered("web", "web.turn").unwrap();
    for text in sentinels() {
        let span = TraceContext::root().unwrap();
        let record = Record::span(operation, &span, None, 1, 2, Outcome::Error).bytes(text.len() as u64);
        for key in ["operation", "error_kind", "text"] {
            let mut leaky: Json = serde_json::from_str(&record.to_json()).unwrap();
            leaky[key] = Json::from(text.as_str());
            assert!(Record::from_json(leaky.to_string().as_bytes()).is_none(), "{key}");
        }
        assert!(producer.emit(&record));
    }
    assert!(producer.flush(LONG));
    let end = std::time::Instant::now() + LONG;
    let stored = |dir: &Path| files(&dir.join("traces")).into_iter().map(|(_, text)| text).collect::<String>();
    while stored(&dir).lines().count() < 3 {
        assert!(std::time::Instant::now() < end, "the records were not stored");
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(writer);
    for size in ["\"bytes\":42", "\"bytes\":34", "\"bytes\":30"] {
        assert!(stored(&dir).contains(size), "{size}");
    }
    for (name, text) in files(&dir) {
        assert!(leaks(&text).is_empty(), "{name}");
    }
}

/// A deliberately leaky emitter: the scan the tests above pass finds every sentinel in every form.
#[test]
fn the_scan_finds_a_leak_in_a_file_and_in_a_compressed_rotation() {
    for form in 0..forms("x").len() {
        let dir = tempfile::tempdir().unwrap();
        for round in 0..3 {
            let mut sink = FileSink::new(dir.path(), "web", rotation(1));
            for text in sentinels() {
                assert!(sink.write(Level::Info, &forms(&text)[form], EPOCH_MS + round));
            }
        }
        for name in ["web.log", "web.1.log", "web.2.log.gz"] {
            let files = files(dir.path());
            let (_, text) = files.iter().find(|(n, _)| n == name).unwrap();
            assert_eq!(leaks(text), WORDS, "{name}, form {form}");
        }
    }
}
