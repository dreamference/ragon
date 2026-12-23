//! The local telemetry writer and its producers over the real endpoints (OBSERVABILITY O1, §3).

use ragon_log::telemetry::{
    COUNTERS_FILE, Limits, OPERATIONS, Operation, Outcome, PRODUCER_QUEUE_MAX_BYTES,
    PRODUCER_QUEUE_MAX_RECORDS, Producer, Record, Severity, TraceContext, Writer,
};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const LONG: Duration = Duration::from_secs(20);

struct Place {
    _home: tempfile::TempDir,
    dir: PathBuf,
}

fn place() -> Place {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("telemetry");
    Place { _home: home, dir }
}

fn op(component: &str, name: &str) -> Operation {
    Operation::registered(component, name).unwrap()
}

fn event(component: &str, name: &str, n: u64) -> Record {
    Record::event(op(component, name), Severity::Info, 1).count(n)
}

/// Every stored record, in order.
fn stored(dir: &Path) -> Vec<Value> {
    let Ok(entries) = std::fs::read_dir(dir.join("traces")) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries.map(|e| e.unwrap().path()).collect();
    files.sort();
    let mut out = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(file).unwrap();
        out.extend(text.lines().map(|l| serde_json::from_str(l).unwrap()));
    }
    out
}

fn counters(dir: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join(COUNTERS_FILE)).unwrap()).unwrap()
}

/// A turn that records as every producer will: many spans, and it must not wait for any of them.
fn turn(producer: &Producer, records: usize) -> Duration {
    let started = Instant::now();
    let root = TraceContext::root().unwrap();
    for _ in 0..records {
        let span = root.child().unwrap();
        producer.emit(&Record::span(
            op("web", "web.turn"),
            &span,
            Some(&root),
            1,
            2,
            Outcome::Ok,
        ));
    }
    started.elapsed()
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + LONG;
    while !ready() {
        assert!(Instant::now() < end, "waited in vain for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn with_the_switch_off_there_is_no_socket_no_file_and_no_record() {
    let p = place();
    assert!(Writer::start(false, &p.dir).unwrap().is_none());
    let producer = Producer::start(false, "web", &p.dir).unwrap();
    assert!(!producer.emit(&event("web", "web.turn", 1)));
    assert!(producer.flush(Duration::ZERO));
    assert!(producer.dropped().is_empty(), "off is not a drop");
    assert_eq!(std::fs::read_dir(p._home.path()).unwrap().count(), 0);
}

#[test]
fn with_the_switch_on_a_turns_records_are_stored_with_their_trace() {
    let p = place();
    let writer = Writer::start(true, &p.dir).unwrap().unwrap();
    let producer = Producer::start(true, "gate", &p.dir).unwrap();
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
    drop(writer);

    let records = stored(&p.dir);
    assert_eq!(records.len(), 2, "{records:?}");
    assert_eq!(records[0]["trace_id"], "1234567890abcdef1234567890abcdef");
    assert_eq!(records[0]["parent_span_id"], "1234567890abcdef");
    assert_eq!(records[0]["span_id"], Value::from(span.span_id()));
    assert_eq!(records[1]["count"], 3);
    let counts = counters(&p.dir);
    assert_eq!(counts["written"], 2);
    assert_eq!(counts["dropped"], serde_json::json!({}));
    #[cfg(unix)]
    assert!(!p.dir.join("gate.sock").exists());
}

#[test]
fn without_a_writer_a_turn_ends_in_time_and_every_record_is_counted() {
    let p = place();
    let producer = Producer::start(true, "web", &p.dir).unwrap();
    let took = turn(&producer, 2_000);
    assert!(took < Duration::from_secs(2), "{took:?}");
    assert!(producer.flush(LONG));
    let dropped = producer.dropped();
    assert_eq!(dropped.values().sum::<u64>(), 2_000, "{dropped:?}");
    assert!(dropped["unavailable"] > 0, "{dropped:?}");
    assert!(!p.dir.exists());

    // A writer that comes later is told, and stores what follows.
    let writer = Writer::start(true, &p.dir).unwrap().unwrap();
    wait_for("the producer to find the writer", || {
        producer.emit(&event("web", "web.turn", 1));
        producer.flush(LONG);
        !stored(&p.dir).is_empty()
    });
    let lost: u64 = producer.dropped().values().sum();
    drop(writer);
    let counts = counters(&p.dir);
    let told = counts["dropped"].as_object().unwrap().values();
    assert_eq!(told.map(|n| n.as_u64().unwrap()).sum::<u64>(), lost);
    let events = stored(&p.dir);
    let write: Vec<_> = events
        .iter()
        .filter(|r| r["operation"] == "telemetry.write")
        .collect();
    assert_eq!(write[0]["component"], "launcher");
    assert_eq!(write[0]["outcome"], "error");
}

/// A writer that accepts and never reads: the kernel's buffer fills, then the queue.
#[cfg(unix)]
#[test]
fn a_stalled_writer_never_blocks_a_turn_and_the_queue_keeps_its_caps() {
    let p = place();
    std::fs::create_dir(&p.dir).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(p.dir.join("web.sock")).unwrap();
    let held = std::thread::spawn(move || listener.accept().unwrap());
    let producer = Producer::start(true, "web", &p.dir).unwrap();
    assert!(producer.emit(&event("web", "web.turn", 1)));
    let _stream = held.join().unwrap();

    let took = turn(&producer, 50_000);
    assert!(took < Duration::from_secs(10), "{took:?}");
    let (bytes, records) = producer.queued();
    assert!(bytes <= PRODUCER_QUEUE_MAX_BYTES && records <= PRODUCER_QUEUE_MAX_RECORDS);
    let dropped = producer.dropped();
    assert!(dropped["queue_full"] > 10_000, "{dropped:?}");
}

#[test]
fn a_flood_of_one_component_costs_the_others_nothing() {
    let p = place();
    let writer = Writer::start(true, &p.dir).unwrap().unwrap();
    let web = Producer::start(true, "web", &p.dir).unwrap();
    let gate = Producer::start(true, "gate", &p.dir).unwrap();
    std::thread::scope(|scope| {
        let flood = scope.spawn(|| turn(&web, 50_000));
        for n in 0..50 {
            assert!(gate.emit(&event("gate", "gate.request", n)));
            let (bytes, records) = web.queued();
            assert!(bytes <= PRODUCER_QUEUE_MAX_BYTES && records <= PRODUCER_QUEUE_MAX_RECORDS);
            std::thread::sleep(Duration::from_millis(1));
        }
        flood.join().unwrap();
    });
    assert!(web.flush(LONG) && gate.flush(LONG));
    assert!(gate.dropped().is_empty());
    let lost: u64 = web.dropped().values().sum();
    drop(writer);

    let records = stored(&p.dir);
    let of = |component: &'static str| records.iter().filter(move |r| r["component"] == component);
    let counts: Vec<_> = of("gate").map(|r| r["count"].as_u64().unwrap()).collect();
    assert_eq!(counts, (0..50).collect::<Vec<_>>());
    assert_eq!(of("web").count() as u64, 50_000 - lost);
}

#[test]
fn the_storage_limit_holds_while_records_arrive() {
    let p = place();
    let limits = Limits {
        trace_bytes: 20_000,
        segment_bytes: 4_000,
        ..Limits::default()
    };
    let writer = Writer::with_limits(true, &p.dir, limits).unwrap();
    let producer = Producer::start(true, "web", &p.dir).unwrap();
    for n in 0..1_000 {
        producer.emit(&event("web", "web.turn", n));
        if n % 100 == 0 {
            producer.flush(LONG);
        }
    }
    producer.flush(LONG);
    drop(writer);
    let files = std::fs::read_dir(p.dir.join("traces")).unwrap();
    let bytes: u64 = files.map(|f| f.unwrap().metadata().unwrap().len()).sum();
    assert!(bytes > 10_000 && bytes <= 20_000, "{bytes}");
    assert!(counters(&p.dir)["dropped"]["storage_evicted"].as_u64() > Some(0));
}

#[test]
fn there_is_one_writer_and_a_producer_outlives_its_restart() {
    let p = place();
    let writer = Writer::start(true, &p.dir).unwrap();
    let second = Writer::start(true, &p.dir).map(|_| ()).unwrap_err();
    assert!(second.contains("another writer runs"), "{second}");
    let producer = Producer::start(true, "web", &p.dir).unwrap();
    producer.emit(&event("web", "web.turn", 1));
    assert!(producer.flush(LONG));
    drop(writer);
    assert_eq!(counters(&p.dir)["written"], 1);

    let writer = Writer::start(true, &p.dir).unwrap();
    wait_for("a record after the restart", || {
        producer.emit(&event("web", "web.turn", 2));
        producer.flush(LONG);
        stored(&p.dir).iter().any(|r| r["count"] == 2)
    });
    drop(writer);
    assert!(counters(&p.dir)["written"].as_u64() >= Some(2));
}

/// What a peer sends that is no record of its component is counted and never stored.
#[cfg(unix)]
#[test]
fn content_other_components_and_broken_frames_are_refused() {
    use std::io::Write;
    let p = place();
    let writer = Writer::start(true, &p.dir).unwrap();
    let send = |frames: &[&[u8]]| {
        let mut out = std::os::unix::net::UnixStream::connect(p.dir.join("web.sock")).unwrap();
        for payload in frames {
            out.write_all(&(payload.len() as u32).to_be_bytes())
                .unwrap();
            let _ = out.write_all(payload);
        }
    };
    let good = event("web", "web.turn", 7).to_json();
    let secret = good.replace("\"count\"", "\"message\":\"SENTINEL\",\"count\"");
    let gate = event("gate", "gate.request", 1).to_json();
    let forged = br#"{"dropped":{"SENTINEL":1}}"#;
    send(&[secret.as_bytes(), gate.as_bytes(), forged, good.as_bytes()]);
    send(&[&[b'x'; 5_000], good.as_bytes()]);
    drop(writer);

    let records = stored(&p.dir);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0]["count"], 7);
    let expected =
        serde_json::json!({"invalid_record": 2, "not_authorized": 1, "record_too_large": 1});
    assert_eq!(counters(&p.dir)["dropped"], expected);
}

#[test]
fn a_producer_sends_only_its_own_components_records() {
    let p = place();
    assert!(Producer::start(true, "nobody", &p.dir).is_err());
    let producer = Producer::start(true, "web", &p.dir).unwrap();
    assert!(!producer.emit(&event("gate", "gate.request", 1)));
    assert_eq!(producer.dropped()["not_authorized"], 1);
}

/// §2.1's table and the code name the same operations.
#[test]
fn the_operations_are_those_of_the_schema() {
    let spec =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../specs/DREAMFERENCE_OBSERVABILITY.md");
    // Only the crates are in the Codex export; the checkout has the spec beside them.
    let Ok(text) = std::fs::read_to_string(spec) else {
        return;
    };
    let table = text
        .split("| Component | Operation names |")
        .nth(1)
        .unwrap();
    let mut listed = Vec::new();
    for row in table.lines().skip(2).take_while(|l| l.starts_with('|')) {
        let cells: Vec<&str> = row.split('|').collect();
        let names = |cell: &str| -> Vec<String> {
            let words = cell.split('`').skip(1).step_by(2);
            words.map(str::to_string).collect()
        };
        for component in names(cells[1]) {
            listed.extend(names(cells[2]).into_iter().map(|n| (component.clone(), n)));
        }
    }
    let mut known: Vec<_> = OPERATIONS
        .iter()
        .map(|(c, n)| (c.to_string(), n.to_string()))
        .collect();
    listed.sort();
    known.sort();
    assert_eq!(known, listed);
}

#[test]
fn a_follower_gets_what_is_stored_from_then_on_and_never_holds_the_writer_up() {
    let p = place();
    let writer = Writer::start(true, &p.dir).unwrap().unwrap();
    let producer = Producer::start(true, "web", &p.dir).unwrap();
    producer.emit(&event("web", "web.turn", 1));
    wait_for("the first record", || stored(&p.dir).len() == 1);

    let first = writer.follow();
    let lines = writer.follow();
    assert!(first.recv().is_err(), "a second follower ends the first");
    producer.emit(&event("web", "web.turn", 2));
    let line: Value = serde_json::from_str(&lines.recv_timeout(LONG).unwrap()).unwrap();
    assert_eq!(line["count"], 2, "the record from before is not passed on");

    // Nobody reads: everything is stored all the same.
    let mut sent = 2;
    while sent < 3_000 {
        let more = PRODUCER_QUEUE_MAX_RECORDS / 2;
        assert!((0..more).all(|_| producer.emit(&event("web", "web.turn", 3))));
        sent += more;
        wait_for("the records", || stored(&p.dir).len() == sent);
    }
    assert!(lines.try_iter().count() < sent - 2, "the follower's queue has an end");
    drop(lines);
    producer.emit(&event("web", "web.turn", 4));
    wait_for("the last record", || stored(&p.dir).len() == sent + 1);
}
