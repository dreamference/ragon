//! What the Admin page reads of the store (telemetry/view.rs, OBSERVABILITY O5), on a clock the
//! tests supply, and beside a writer that is slow, full, restarted or rotating.

use ragon_log::telemetry::{
    COUNTERS_FILE, Limits, Operation, Outcome, PRODUCER_QUEUE_MAX_RECORDS, Producer, Record,
    Severity, TraceContext, Writer, view,
};
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const DAY_MS: u64 = 86_400_000;
const LONG: Duration = Duration::from_secs(20);
const MIB: u64 = 1024 * 1024;

fn vector() -> Value {
    serde_json::from_str(include_str!("../../vectors/logging/trace-view.json")).unwrap()
}

/// Puts `records` into the segment the writer would have made at `first_ms`.
fn segment(dir: &Path, first_ms: u64, number: u64, text: &str) {
    std::fs::create_dir_all(dir.join("traces")).unwrap();
    let name = format!("{first_ms:013}-{number:06}.jsonl");
    std::fs::write(dir.join("traces").join(name), text).unwrap();
}

fn lines(records: &Value) -> String {
    let records = records.as_array().unwrap();
    records.iter().map(|r| format!("{r}\n")).collect()
}

fn op(component: &str, name: &str) -> Operation {
    Operation::registered(component, name).unwrap()
}

fn root(ts_ns: u64) -> (String, Record) {
    let span = TraceContext::root().unwrap();
    let record = Record::span(op("web", "web.submit"), &span, None, ts_ns, 5, Outcome::Ok);
    (span.trace_id(), record)
}

fn now_ms() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    now.as_millis() as u64
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + LONG;
    while !ready() {
        assert!(Instant::now() < end, "waited in vain for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_broken_trace_is_shown_with_its_missing_steps_waits_and_first_words() {
    let home = tempfile::tempdir().unwrap();
    let v = vector();
    let now = v["now_ms"].as_u64().unwrap();
    segment(home.path(), now - 60_000, 1, &lines(&v["records"]));
    let counters = json!({ "written": 8, "dropped": { "expired": 3, "queue_full": 2, "a name": 9 } });
    std::fs::write(home.path().join(COUNTERS_FILE), counters.to_string()).unwrap();
    let id = v["trace"]["id"].as_str().unwrap();
    assert_eq!(view::trace(home.path(), now, id).unwrap(), v["trace"]);
    assert_eq!(view::overview(home.path(), now, 1), v["overview"]);
}

#[test]
fn queue_wait_and_first_word_are_charted_by_their_own_time_and_only_in_the_period() {
    let home = tempfile::tempdir().unwrap();
    let now = 1_800_000_300_000u64;
    let bucket = DAY_MS / 120;
    let start = now - now % bucket;
    let span = TraceContext::root().unwrap();
    let wait = |ms: u64, secs: u64| {
        Record::span(
            op("gate", "gate.route"),
            &span.child().unwrap(),
            Some(&span),
            ms * 1_000_000,
            secs * 1_000_000_000,
            Outcome::Ok,
        )
    };
    let word = |ms: u64, secs: u64| {
        Record::event(op("web", "web.submit"), Severity::Info, ms * 1_000_000)
            .in_span(&span)
            .duration_ns(secs * 1_000_000_000)
    };
    let records = [
        wait(now - DAY_MS - 1, 100),
        wait(start - bucket, 1),
        wait(start - 1, 3),
        wait(start, 7),
        word(start, 2),
        word(start + 1, 4),
        // An end with a duration is no first word.
        word(start, 50).outcome(Outcome::Ok),
        // Neither is an event of another operation.
        Record::event(op("web", "web.turn"), Severity::Info, start * 1_000_000).duration_ns(9),
    ];
    let text: String = records.iter().map(|r| r.to_json() + "\n").collect();
    segment(home.path(), now - 2 * DAY_MS, 1, &text);
    let seen = view::overview(home.path(), now, 1);
    let points = |name: &str| seen["charts"][name]["points"].clone();
    assert_eq!(
        points("ragon.queue.wait"),
        json!([[start - bucket, 2.0], [start, 7.0]])
    );
    assert_eq!(points("ragon.client.first_word"), json!([[start, 3.0]]));
    let week = view::overview(home.path(), now, 7);
    let week = week["charts"]["ragon.queue.wait"]["points"].as_array().unwrap();
    assert!(week.iter().any(|p| p[1] == 100.0), "{week:?}");
}

#[test]
fn an_expired_segment_a_torn_line_and_foreign_text_are_not_shown() {
    let home = tempfile::tempdir().unwrap();
    let now = 1_800_000_000_000u64;
    let old = now - 14 * DAY_MS;
    let (gone, kept) = (root((old + 5) * 1_000_000), root(now * 1_000_000));
    let torn = root(now * 1_000_000);
    segment(home.path(), old, 1, &format!("{}\n", gone.1.to_json()));
    let text = format!(
        "{{\"message\":\"secret\"}}\n{}\n{}",
        kept.1.to_json(),
        torn.1.to_json()
    );
    segment(home.path(), old + 1, 2, &text);
    let ids = |days| {
        let seen = view::overview(home.path(), now, days);
        assert!(!seen.to_string().contains("secret"));
        let traces = seen["traces"].as_array().unwrap();
        traces.iter().map(|t| t["id"].clone()).collect::<Vec<_>>()
    };
    assert_eq!(ids(14), [json!(kept.0)]);
    assert!(view::trace(home.path(), now, &gone.0).is_none());
    assert!(view::trace(home.path(), now, &torn.0).is_none());
    // At the boundary the next segment goes too.
    assert!(view::trace(home.path(), now, &kept.0).is_some());
    assert!(view::trace(home.path(), now + 1, &kept.0).is_none());
}

#[test]
fn an_empty_store_no_trace_and_a_name_that_is_no_id_answer_plainly() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("none");
    let seen = view::overview(&dir, 5, 1);
    assert_eq!((&seen["traces"], &seen["total"]), (&json!([]), &json!(0)));
    for id in ["", "../../etc/passwd", "00", &"0".repeat(32), &"A".repeat(32), &"a".repeat(32)] {
        assert!(view::trace(&dir, 5, id).is_none(), "{id}");
    }
    assert!(!dir.exists());
}

#[test]
fn spans_that_name_each_other_or_share_an_id_are_all_shown_once() {
    let home = tempfile::tempdir().unwrap();
    let span = |id: &str, parent: &str| {
        json!({ "schema_version": 1, "ts": 1, "component": "web", "operation": "web.turn", "trace_id": "0af7651916cd43dd8448eb211c80319c",
            "span_id": id.repeat(8), "parent_span_id": parent.repeat(8), "outcome": "ok", "duration_ns": 1 })
    };
    let records = json!([span("01", "02"), span("02", "01"), span("03", "03"), span("01", "02")]);
    segment(home.path(), 1, 1, &lines(&records));
    let seen = view::trace(home.path(), 2, "0af7651916cd43dd8448eb211c80319c").unwrap();
    assert_eq!(seen["spans"].as_array().unwrap().len(), 4);
}

#[test]
fn a_full_disk_takes_the_oldest_traces_then_the_new_records_and_says_so() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("logs").join("telemetry");
    let now = now_ms();
    let writer = Writer::start(true, &dir).unwrap().unwrap();
    let producer = Producer::start(true, "web", &dir).unwrap();
    let (kept, record) = root(now * 1_000_000);
    assert!(producer.emit(&record) && producer.flush(LONG));
    wait_for("the record", || view::trace(&dir, now, &kept).is_some());
    drop(writer);
    // Other diagnostics fill the directory: the stored trace goes, and that is not room enough.
    let limits = Limits {
        diagnostics_bytes: MIB,
        ..Limits::default()
    };
    std::fs::write(home.path().join("logs").join("other.log"), vec![b'x'; MIB as usize]).unwrap();
    let _writer = Writer::with_limits(true, &dir, limits).unwrap().unwrap();
    let producer = Producer::start(true, "web", &dir).unwrap();
    let (lost, record) = root(now * 1_000_000);
    assert!(producer.emit(&record) && producer.flush(LONG));
    wait_for("the drop", || {
        view::overview(&dir, now, 1)["dropped"]["storage_full"] == 1
    });
    for id in [kept, lost] {
        assert!(view::trace(&dir, now, &id).is_none());
    }
    let seen = view::overview(&dir, now, 1);
    assert_eq!(seen["written"], 1);
    assert_eq!(seen["dropped"]["storage_evicted"], 1);
}

#[test]
fn a_slow_writer_costs_records_that_are_counted_when_it_works_again() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("telemetry");
    drop(Writer::start(true, &dir).unwrap());
    // An endpoint that takes a connection and reads nothing: the queue fills and the rest is dropped.
    #[cfg(unix)]
    let stalled = std::os::unix::net::UnixListener::bind(dir.join("web.sock")).unwrap();
    let producer = Producer::start(true, "web", &dir).unwrap();
    let many = PRODUCER_QUEUE_MAX_RECORDS * 40;
    let started = Instant::now();
    for _ in 0..many {
        producer.emit(&root(now_ms() * 1_000_000).1);
    }
    assert!(started.elapsed() < Duration::from_secs(5));
    let lost: u64 = producer.dropped().values().sum();
    assert!(lost > 0);
    #[cfg(unix)]
    {
        drop(stalled);
        let _ = std::fs::remove_file(dir.join("web.sock"));
    }
    let _writer = Writer::start(true, &dir).unwrap().unwrap();
    wait_for("the counted drops", || {
        producer.emit(&root(now_ms() * 1_000_000).1);
        let seen = view::overview(&dir, now_ms(), 1);
        let told: u64 = seen["dropped"]
            .as_object()
            .unwrap()
            .values()
            .filter_map(Value::as_u64)
            .sum();
        told >= lost && seen["total"].as_u64().unwrap() > 0
    });
}

fn unavailable(dir: &Path) -> Value {
    view::overview(dir, now_ms(), 1)["dropped"]["unavailable"].clone()
}

/// Tracker #1577: a report that went to a connection nobody read is told to the next writer.
#[cfg(unix)]
#[test]
fn drops_told_to_a_dead_connection_are_counted_once_by_the_writer_that_comes() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("telemetry");
    drop(Writer::start(true, &dir).unwrap());
    let producer = Producer::start(true, "web", &dir).unwrap();
    let emit = || {
        assert!(producer.emit(&root(now_ms() * 1_000_000).1));
        assert!(producer.flush(LONG));
        producer.dropped().values().sum::<u64>()
    };
    let lost = emit();
    assert_eq!(lost, 1, "no writer yet");
    let stalled = std::os::unix::net::UnixListener::bind(dir.join("web.sock")).unwrap();
    // The first record that is taken went behind the report, into a buffer nobody reads.
    let mut before = lost;
    wait_for("the dead end to be found", || {
        let now = emit();
        std::mem::replace(&mut before, now) == now
    });
    drop(stalled);
    std::fs::remove_file(dir.join("web.sock")).unwrap();

    let writer = Writer::start(true, &dir).unwrap().unwrap();
    wait_for("a record in the new writer", || {
        emit();
        view::overview(&dir, now_ms(), 1)["total"].as_u64() > Some(0)
    });
    drop(writer);
    assert_eq!(unavailable(&dir), json!(producer.dropped()["unavailable"]));
}

/// The other order: the first writer did read the report, so the second must not count it again.
#[test]
fn drops_a_stopped_writer_has_read_are_not_counted_again_by_the_next() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("telemetry");
    let producer = Producer::start(true, "web", &dir).unwrap();
    for _ in 0..3 {
        producer.emit(&root(now_ms() * 1_000_000).1);
    }
    assert!(producer.flush(LONG));
    for round in 1..=3 {
        let writer = Writer::start(true, &dir).unwrap().unwrap();
        let mut ids = Vec::new();
        wait_for("a record in this writer", || {
            let (id, record) = root(now_ms() * 1_000_000);
            ids.push(id);
            producer.emit(&record);
            assert!(producer.flush(LONG));
            ids.iter().any(|id| view::trace(&dir, now_ms(), id).is_some())
        });
        drop(writer);
        let lost = producer.dropped()["unavailable"];
        assert_eq!(unavailable(&dir), json!(lost), "round {round}");
    }
}

#[test]
fn a_restarted_writer_keeps_the_traces_and_the_counts() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("telemetry");
    let mut ids = Vec::new();
    for round in 1..=3u64 {
        let _writer = Writer::start(true, &dir).unwrap().unwrap();
        let producer = Producer::start(true, "web", &dir).unwrap();
        let (id, record) = root(now_ms() * 1_000_000);
        ids.push(id);
        assert!(producer.emit(&record) && producer.flush(LONG));
        wait_for("this round's record", || {
            view::overview(&dir, now_ms(), 1)["written"] == round
        });
    }
    let seen = view::overview(&dir, now_ms(), 1);
    assert_eq!(seen["total"], 3);
    for id in ids {
        assert!(view::trace(&dir, now_ms(), &id).is_some());
    }
}

#[test]
fn reading_goes_on_while_the_writer_rotates_and_evicts() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("telemetry");
    let limits = Limits {
        trace_bytes: 16 * 1024,
        segment_bytes: 2 * 1024,
        ..Limits::default()
    };
    let _writer = Writer::with_limits(true, &dir, limits).unwrap().unwrap();
    let theirs = dir.clone();
    let writing = std::thread::spawn(move || {
        let producer = Producer::start(true, "web", &theirs).unwrap();
        for _ in 0..40 {
            for _ in 0..50 {
                producer.emit(&root(now_ms() * 1_000_000).1);
            }
            assert!(producer.flush(LONG));
        }
    });
    let mut reads = 0;
    while !writing.is_finished() || reads == 0 {
        let seen = view::overview(&dir, now_ms(), 1);
        for listed in seen["traces"].as_array().unwrap() {
            assert_eq!((&listed["spans"], &listed["errors"]), (&json!(1), &json!(0)));
        }
        reads += 1;
    }
    writing.join().unwrap();
    wait_for("evictions", || {
        view::overview(&dir, now_ms(), 1)["dropped"]["storage_evicted"]
            .as_u64()
            .is_some_and(|n| n > 0)
    });
    let seen = view::overview(&dir, now_ms(), 1);
    assert!(seen["total"].as_u64().unwrap() > 0);
}

#[test]
#[ignore = "bug #5814"]
fn overview_filters_trace_rows_by_selected_period() {
    let home = tempfile::tempdir().unwrap();
    let now = 1_800_000_300_000;
    let (old_id, old) = root((now - 3 * DAY_MS) * 1_000_000);
    let (new_id, new) = root((now - 1_000) * 1_000_000);
    segment(home.path(), now - 3 * DAY_MS, 1, &(old.to_json() + "\n"));
    segment(home.path(), now - 1_000, 2, &(new.to_json() + "\n"));

    for (days, expected) in [(7, vec![&new_id, &old_id]), (1, vec![&new_id])] {
        let overview = view::overview(home.path(), now, days);
        let rows = overview["traces"].as_array().unwrap();
        let ids: Vec<_> = rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
        assert_eq!(ids, expected, "trace rows for {days} days");
        assert_eq!(overview["total"], expected.len(), "trace total for {days} days");
    }
}

#[test]
#[ignore = "bug #5814"]
fn detail_keeps_a_root_stored_after_the_span_cap() {
    let home = tempfile::tempdir().unwrap();
    let now = 1_800_000_300_000;
    let start = (now - 1_000) * 1_000_000;
    let root = TraceContext::root().unwrap();
    let mut records = String::new();
    for offset in 1..=view::SPANS_MAX {
        let child = root.child().unwrap();
        let span = Record::span(
            op("gate", "gate.route"),
            &child,
            Some(&root),
            start + offset as u64,
            1,
            Outcome::Ok,
        );
        records.push_str(&span.to_json());
        records.push('\n');
    }
    let root_span = Record::span(op("web", "web.submit"), &root, None, start, 1, Outcome::Ok);
    records.push_str(&root_span.to_json());
    records.push('\n');
    segment(home.path(), now - 1_000, 1, &records);

    let detail = view::trace(home.path(), now, &root.trace_id()).unwrap();
    let rows = detail["spans"].as_array().unwrap();
    assert_eq!(detail["total"], view::SPANS_MAX + 1);
    assert_eq!(rows[0]["span_id"], root.span_id());
    assert_eq!(rows[0]["operation"], "web.submit", "the stored root must be present");
    assert_eq!(rows.len(), view::SPANS_MAX);
    assert_eq!(rows[1]["depth"], 1);
}
