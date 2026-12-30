//! The product's producers and the Admin page's reader with a store that runs, over the real endpoints.

#[path = "support/writer.rs"]
mod writer;

use ragon_log::telemetry::{
    COUNTERS_FILE, Operation, Outcome, PRODUCER_QUEUE_MAX_BYTES, PRODUCER_QUEUE_MAX_RECORDS,
    Producer, Record, Severity, TraceContext, view,
};
use ragon_telemetry_store::Limits;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use writer::{Store, records};

const LONG: Duration = Duration::from_secs(20);
const MIB: u64 = 1024 * 1024;

fn place() -> (tempfile::TempDir, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("logs").join("telemetry");
    (home, dir)
}

fn op(component: &str, name: &str) -> Operation {
    Operation::registered(component, name).unwrap()
}

fn event(component: &str, name: &str, n: u64) -> Record {
    Record::event(op(component, name), Severity::Info, 1).count(n)
}

fn now_ms() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    now.as_millis() as u64
}

/// The root span of a new trace, begun now, and the trace's id.
fn root() -> (String, Record) {
    let span = TraceContext::root().unwrap();
    let ts = now_ms() * 1_000_000;
    let record = Record::span(op("web", "web.submit"), &span, None, ts, 5, Outcome::Ok);
    (span.trace_id(), record)
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + LONG;
    while !ready() {
        assert!(Instant::now() < end, "waited in vain for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn counters(dir: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join(COUNTERS_FILE)).unwrap()).unwrap()
}

fn total(dropped: &Value) -> u64 {
    let counts = dropped.as_object().unwrap().values();
    counts.map(|n| n.as_u64().unwrap()).sum()
}

fn seen(dir: &Path) -> Value {
    view::overview(dir, now_ms(), 1)
}

#[test]
fn a_turns_records_are_stored_with_their_trace_and_told_to_the_owner() {
    let (_home, dir) = place();
    let store = Store::start(&dir);
    let producer = Producer::start(true, "gate", &dir).unwrap();
    let received = TraceContext::parse("00-1234567890abcdef1234567890abcdef-1234567890abcdef-01");
    let received = received.unwrap();
    let span = received.child().unwrap();
    let route = op("gate", "gate.route");
    assert!(producer.emit(&Record::span(
        route,
        &span,
        Some(&received),
        5,
        9,
        Outcome::Error
    )));
    assert!(producer.emit(&event("gate", "gate.request", 3).in_span(&span)));
    assert!(producer.flush(LONG));
    let told = store.lines.recv_timeout(LONG).unwrap();
    drop(store);

    let stored = records(&dir);
    assert_eq!(stored.len(), 2, "{stored:?}");
    assert_eq!(stored[0]["count"], 3);
    assert_eq!(stored[1]["trace_id"], "1234567890abcdef1234567890abcdef");
    assert_eq!(stored[1]["parent_span_id"], "1234567890abcdef");
    assert_eq!(stored[1]["span_id"], Value::from(span.span_id()));
    let counts = counters(&dir);
    assert_eq!(
        (&counts["written"], &counts["dropped"]),
        (&json!(2), &json!({}))
    );
    let files = std::fs::read_dir(dir.join("otlp")).unwrap();
    let mut texts = files.map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap());
    assert!(
        texts.any(|text| text.lines().any(|line| line == told)),
        "{told}"
    );
}

#[test]
fn a_store_that_comes_later_is_told_what_was_lost_before_it() {
    let (_home, dir) = place();
    let producer = Producer::start(true, "web", &dir).unwrap();
    for n in 0..100 {
        producer.emit(&event("web", "web.turn", n));
    }
    assert!(producer.flush(LONG));
    assert!(producer.dropped()["unavailable"] > 0);

    let store = Store::start(&dir);
    wait_for("the producer to find the store", || {
        producer.emit(&event("web", "web.turn", 1));
        producer.flush(LONG);
        !records(&dir).is_empty()
    });
    let lost: u64 = producer.dropped().values().sum();
    drop(store);
    assert_eq!(total(&counters(&dir)["dropped"]), lost);
    let stored = records(&dir);
    let loss = stored
        .iter()
        .find(|r| r["operation"] == "telemetry.write")
        .unwrap();
    assert_eq!(
        (&loss["component"], &loss["outcome"]),
        (&json!("launcher"), &json!("error"))
    );
}

#[test]
fn a_flood_of_one_component_costs_the_others_nothing() {
    let (_home, dir) = place();
    let store = Store::start(&dir);
    let web = Producer::start(true, "web", &dir).unwrap();
    let gate = Producer::start(true, "gate", &dir).unwrap();
    std::thread::scope(|scope| {
        let flood = scope.spawn(|| {
            for n in 0..50_000 {
                web.emit(&event("web", "web.turn", n));
            }
        });
        for n in 0..50 {
            assert!(gate.emit(&event("gate", "gate.request", n)));
            let (bytes, waiting) = web.queued();
            assert!(bytes <= PRODUCER_QUEUE_MAX_BYTES && waiting <= PRODUCER_QUEUE_MAX_RECORDS);
            std::thread::sleep(Duration::from_millis(1));
        }
        flood.join().unwrap();
    });
    assert!(web.flush(LONG) && gate.flush(LONG));
    assert!(gate.dropped().is_empty());
    let lost: u64 = web.dropped().values().sum();
    drop(store);

    let stored = records(&dir);
    let of = |name: &'static str| stored.iter().filter(move |r| r["operation"] == name);
    let counts: Vec<_> = of("gate.request")
        .map(|r| r["count"].as_u64().unwrap())
        .collect();
    assert_eq!(counts, (0..50).collect::<Vec<_>>());
    assert_eq!(of("web.turn").count() as u64, 50_000 - lost);
}

/// Words of a user can be in no record, and the size of a text is all that is stored of it.
#[test]
fn the_store_holds_the_sizes_of_a_text_and_none_of_its_words() {
    let texts = [
        "Sentinel words of a prompt",
        "/a/sentinel/path",
        "sentinel@words.test and more",
    ];
    let (_home, dir) = place();
    let store = Store::start(&dir);
    let producer = Producer::start(true, "web", &dir).unwrap();
    for text in texts {
        let record = root().1.bytes(text.len() as u64);
        for key in ["operation", "error_kind", "text"] {
            let mut leaky: Value = serde_json::from_str(&record.to_json()).unwrap();
            leaky[key] = json!(text);
            assert!(
                Record::from_json(leaky.to_string().as_bytes()).is_none(),
                "{key}"
            );
        }
        assert!(producer.emit(&record));
    }
    assert!(producer.flush(LONG));
    drop(store);
    let sizes: Vec<_> = records(&dir)
        .iter()
        .map(|r| r["bytes"].as_u64().unwrap())
        .collect();
    assert_eq!(sizes, texts.map(|text| text.len() as u64));
    for folder in [dir.clone(), dir.join("otlp")] {
        for file in std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().path())
        {
            let text = std::fs::read(&file).unwrap_or_default();
            let text = String::from_utf8_lossy(&text).to_lowercase();
            assert!(!text.contains("sentinel"), "{}", file.display());
        }
    }
}

#[test]
fn a_full_disk_takes_the_oldest_traces_then_the_new_records_and_says_so() {
    let (_home, dir) = place();
    let store = Store::start(&dir);
    let producer = Producer::start(true, "web", &dir).unwrap();
    let (kept, record) = root();
    assert!(producer.emit(&record) && producer.flush(LONG));
    drop(store);
    assert!(view::trace(&dir, now_ms(), &kept).is_some());
    // Other diagnostics fill the directory: the stored trace goes, and that is not room enough.
    let limits = Limits {
        diagnostics_bytes: MIB,
        ..Limits::default()
    };
    let other = dir.with_file_name("other.log");
    std::fs::write(other, vec![b'x'; MIB as usize]).unwrap();
    let _store = Store::with_limits(&dir, limits);
    let producer = Producer::start(true, "web", &dir).unwrap();
    let (lost, record) = root();
    assert!(producer.emit(&record) && producer.flush(LONG));
    wait_for("the drop", || seen(&dir)["dropped"]["storage_full"] == 1);
    for id in [kept, lost] {
        assert!(view::trace(&dir, now_ms(), &id).is_none());
    }
    let seen = seen(&dir);
    assert_eq!(
        (&seen["written"], &seen["dropped"]["storage_evicted"]),
        (&json!(1), &json!(1))
    );
}

fn unavailable(dir: &Path) -> Value {
    seen(dir)["dropped"]["unavailable"].clone()
}

/// A report that went to a connection nobody read is told to the next store.
#[cfg(unix)]
#[test]
fn drops_told_to_a_dead_connection_are_counted_once_by_the_store_that_comes() {
    let (_home, dir) = place();
    drop(Store::start(&dir));
    let producer = Producer::start(true, "web", &dir).unwrap();
    let emit = || {
        assert!(producer.emit(&root().1));
        assert!(producer.flush(LONG));
        producer.dropped().values().sum::<u64>()
    };
    let lost = emit();
    assert_eq!(lost, 1, "no store yet");
    let stalled = std::os::unix::net::UnixListener::bind(dir.join("web.sock")).unwrap();
    // The first record that is taken went behind the report, into a buffer nobody reads.
    let mut before = lost;
    wait_for("the dead end to be found", || {
        let now = emit();
        std::mem::replace(&mut before, now) == now
    });
    drop(stalled);
    std::fs::remove_file(dir.join("web.sock")).unwrap();

    let store = Store::start(&dir);
    wait_for("a record in the new store", || {
        emit();
        seen(&dir)["total"].as_u64() > Some(0)
    });
    drop(store);
    assert_eq!(unavailable(&dir), json!(producer.dropped()["unavailable"]));
}

/// The other order: the first store did read the report, so the second must not count it again.
#[test]
fn drops_a_stopped_store_has_read_are_not_counted_again_by_the_next() {
    let (_home, dir) = place();
    let producer = Producer::start(true, "web", &dir).unwrap();
    for _ in 0..3 {
        producer.emit(&root().1);
    }
    assert!(producer.flush(LONG));
    for round in 1..=3 {
        let store = Store::start(&dir);
        let mut ids = Vec::new();
        wait_for("a record in this store", || {
            let (id, record) = root();
            ids.push(id);
            producer.emit(&record);
            assert!(producer.flush(LONG));
            ids.iter()
                .any(|id| view::trace(&dir, now_ms(), id).is_some())
        });
        drop(store);
        let lost = producer.dropped()["unavailable"];
        assert_eq!(unavailable(&dir), json!(lost), "round {round}");
    }
}

#[test]
fn a_restarted_store_keeps_the_traces_and_the_counts() {
    let (_home, dir) = place();
    let mut ids = Vec::new();
    for round in 1..=3u64 {
        let store = Store::start(&dir);
        let producer = Producer::start(true, "web", &dir).unwrap();
        let (id, record) = root();
        ids.push(id);
        assert!(producer.emit(&record) && producer.flush(LONG));
        drop(store);
        assert_eq!(seen(&dir)["written"], round);
    }
    assert_eq!(seen(&dir)["total"], 3);
    for id in ids {
        assert!(view::trace(&dir, now_ms(), &id).is_some());
    }
}

#[test]
fn reading_goes_on_while_the_store_rotates_and_evicts() {
    let (_home, dir) = place();
    let limits = Limits {
        trace_bytes: 64 * 1024,
        segment_bytes: 8 * 1024,
        ..Limits::default()
    };
    let _store = Store::with_limits(&dir, limits);
    let theirs = dir.clone();
    let writing = std::thread::spawn(move || {
        let producer = Producer::start(true, "web", &theirs).unwrap();
        for _ in 0..40 {
            for _ in 0..50 {
                producer.emit(&root().1);
            }
            assert!(producer.flush(LONG));
        }
    });
    let mut reads = 0;
    while !writing.is_finished() || reads == 0 {
        for listed in seen(&dir)["traces"].as_array().unwrap() {
            assert_eq!(
                (&listed["spans"], &listed["errors"]),
                (&json!(1), &json!(0))
            );
        }
        reads += 1;
    }
    writing.join().unwrap();
    wait_for("evictions", || {
        seen(&dir)["dropped"]["storage_evicted"].as_u64() > Some(0)
    });
    assert!(seen(&dir)["total"].as_u64() > Some(0));
}
