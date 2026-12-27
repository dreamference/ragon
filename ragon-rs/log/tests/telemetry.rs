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
    listener.set_nonblocking(true).unwrap();
    let producer = Producer::start(true, "web", &p.dir).unwrap();
    assert!(producer.emit(&event("web", "web.turn", 1)));
    let _stream = sender_wire::accept(&listener, || {});

    let (results, done) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let took = turn(&producer, 50_000);
        results
            .send((took, producer.queued(), producer.dropped()))
            .ok();
    });
    let (took, (bytes, records), dropped) = done
        .recv_timeout(Duration::from_secs(10))
        .expect("emit must finish while the writer never reads");
    assert!(took < Duration::from_secs(10), "{took:?}");
    assert!(bytes <= 64 * 1024 && records <= 256);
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
    assert!(
        lines.try_iter().count() < sent - 2,
        "the follower's queue has an end"
    );
    drop(lines);
    producer.emit(&event("web", "web.turn", 4));
    wait_for("the last record", || stored(&p.dir).len() == sent + 1);
}

#[cfg(unix)]
mod sender_wire {
    use super::*;
    use std::io::{BufReader, Read};
    use std::os::unix::net::{UnixListener, UnixStream};

    fn vectors() -> Value {
        serde_json::from_str(include_str!("../../vectors/logging/telemetry-otlp-v1.json")).unwrap()
    }

    fn listen(p: &Place, component: &str) -> UnixListener {
        std::fs::create_dir_all(&p.dir).unwrap();
        let listener = UnixListener::bind(p.dir.join(format!("{component}.sock"))).unwrap();
        listener.set_nonblocking(true).unwrap();
        listener
    }

    pub(super) fn accept(listener: &UnixListener, mut send: impl FnMut()) -> BufReader<UnixStream> {
        let mut stream = None;
        wait_for("the producer's connection", || match listener.accept() {
            Ok((wire, _)) => {
                stream = Some(wire);
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                send();
                false
            }
            Err(error) => panic!("accept: {error}"),
        });
        let stream = stream.unwrap();
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        BufReader::new(stream)
    }

    fn frame(wire: &mut impl Read) -> Value {
        let mut length = [0; 4];
        wire.read_exact(&mut length).expect("one frame header");
        let length = u32::from_be_bytes(length) as usize;
        assert!(length + 4 <= 4096, "oversize frame: {}", length + 4);
        let mut payload = vec![0; length];
        wire.read_exact(&mut payload).expect("one complete frame");
        serde_json::from_slice(&payload).expect("one JSON object")
    }

    fn case_for(name: &str) -> Value {
        vectors()["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == name)
            .unwrap()
            .clone()
    }

    #[test]
    fn the_rust_producer_sends_the_shared_otlp_span_and_event_in_separate_frames() {
        for (case_name, time_field) in [
            ("a span with every field", "startTimeUnixNano"),
            ("an event with every field", "timeUnixNano"),
        ] {
            let case = case_for(case_name);
            let mut input = case["record"].clone();
            input["ts"] = i64::MAX.into();
            let component = input["component"].as_str().unwrap();
            let mut expected = case["payload"].clone();
            let leaf = if time_field == "startTimeUnixNano" {
                &mut expected["resourceSpans"][0]["scopeSpans"][0]["spans"][0]
            } else {
                &mut expected["resourceLogs"][0]["scopeLogs"][0]["logRecords"][0]
            };
            leaf[time_field] = i64::MAX.to_string().into();
            if time_field == "startTimeUnixNano" {
                // A time has no sign in OTLP, so an end may lie beyond the largest of its other numbers.
                let end = i64::MAX as u64 + input["duration_ns"].as_u64().unwrap();
                leaf["endTimeUnixNano"] = end.to_string().into();
            }
            let p = place();
            let listener = listen(&p, component);
            let producer = Producer::start(true, component, &p.dir).unwrap();
            let record = Record::from_json(input.to_string().as_bytes()).unwrap();
            assert!(producer.emit(&record) && producer.emit(&record));
            assert!(producer.flush(Duration::from_secs(3)));
            let mut wire = accept(&listener, || {});
            let first = frame(&mut wire);
            let second = frame(&mut wire);
            assert_eq!(
                first, expected,
                "{case_name}: first frame must equal the OTLP vector"
            );
            assert_eq!(
                second, expected,
                "{case_name}: second frame must be independent"
            );
            drop(producer);
            assert_eq!(wire.read(&mut [0]).unwrap(), 0, "unexpected trailing data");
        }
    }

    #[test]
    fn the_rust_producer_sends_the_largest_otlp_number_for_a_larger_one() {
        let vectors = vectors();
        let cases = vectors["clamped"].as_array().unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let component = case["record"]["component"].as_str().unwrap();
            let p = place();
            let listener = listen(&p, component);
            let producer = Producer::start(true, component, &p.dir).unwrap();
            let record = Record::from_json(case["record"].to_string().as_bytes()).unwrap();
            assert!(producer.emit(&record));
            assert!(producer.flush(Duration::from_secs(3)));
            let mut wire = accept(&listener, || {});
            assert_eq!(frame(&mut wire), case["payload"], "{}", case["name"]);
        }
    }

    fn expected_loss(actual: &Value, unavailable: u64) -> String {
        let mut expected = vectors()["dropped"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["cumulative"] == true && case["totals"]["unavailable"] == 5)
            .unwrap()["payload"]
            .clone();
        assert!(
            actual.get("resourceMetrics").is_some(),
            "first frame on the connection must be MetricsData: {actual}"
        );
        let id = actual["resourceMetrics"][0]["resource"]["attributes"][1]["value"]["stringValue"]
            .as_str()
            .unwrap();
        assert_eq!(id.len(), 16);
        assert!(
            id.bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        );
        let resource = &mut expected["resourceMetrics"][0];
        resource["resource"]["attributes"][1]["value"]["stringValue"] = id.into();
        resource["scopeMetrics"][0]["metrics"][0]["sum"]["dataPoints"][0]["asInt"] =
            unavailable.to_string().into();
        assert_eq!(actual, &expected);
        id.to_owned()
    }

    #[test]
    fn the_rust_producer_repeats_cumulative_otlp_losses_first_on_reconnect() {
        let p = place();
        let producer = Producer::start(true, "web", &p.dir).unwrap();
        let record = event("web", "web.turn", 1);
        assert!(producer.emit(&record));
        assert!(producer.flush(Duration::from_secs(3)));
        assert_eq!(producer.dropped()["unavailable"], 1);

        let listener = listen(&p, "web");
        let mut first_told = None;
        for _ in 0..2 {
            let mut wire = accept(&listener, || {
                assert!(producer.emit(&record));
                assert!(producer.flush(Duration::from_secs(1)));
            });
            assert!(producer.flush(Duration::from_secs(3)));
            // A successful delivery does not increment the reported total.
            let report = frame(&mut wire);
            let lost = producer.dropped()["unavailable"];
            let told = (expected_loss(&report, lost), lost);
            assert!(frame(&mut wire).get("resourceLogs").is_some());
            // Nothing was lost in between: the second connection is told only because it is a new one.
            assert_eq!(&told, first_told.get_or_insert(told.clone()));
            // By now the producer may connect again at once, so the next record is not lost.
            std::thread::sleep(Duration::from_millis(1_100));
            wire.get_ref().shutdown(std::net::Shutdown::Both).unwrap();
        }
    }

    #[test]
    fn the_rust_sender_refuses_content_before_it_reaches_the_wire() {
        let p = place();
        let listener = listen(&p, "web");
        let producer = Producer::start(true, "web", &p.dir).unwrap();
        let case = case_for("a span that is a root");
        let sentinels: Value =
            serde_json::from_str(include_str!("../../vectors/logging/telemetry-v1.json")).unwrap();
        for sentinel in sentinels["content"].as_array().unwrap() {
            let mut input = case["record"].clone();
            input["prompt"] = sentinel["input"].clone();
            assert!(Record::from_json(input.to_string().as_bytes()).is_none());
            assert!(Operation::registered("web", sentinel["input"].as_str().unwrap()).is_none());
        }
        let record = Record::from_json(case["record"].to_string().as_bytes()).unwrap();
        assert!(producer.emit(&record));
        assert!(producer.flush(Duration::from_secs(3)));
        let mut wire = accept(&listener, || {});
        assert_eq!(
            frame(&mut wire),
            case["payload"],
            "only the closed schema goes on the wire"
        );
        drop(producer);
        assert_eq!(wire.read(&mut [0]).unwrap(), 0, "unexpected trailing data");
    }
}

#[test]
#[ignore = "the cross-language test starts the telemetry-store child and supplies its directory"]
fn send_one_span_to_the_prototype() {
    let dir = std::env::var_os("RAGON_TELEMETRY_SEND_TEST_DIR").expect("test store directory");
    let producer = Producer::start(true, "web", Path::new(&dir)).unwrap();
    let trace =
        TraceContext::parse("00-11111111111111111111111111111111-1111111111111111-01").unwrap();
    assert!(producer.emit(&Record::span(
        op("web", "web.turn"),
        &trace,
        None,
        7,
        9,
        Outcome::Ok,
    )));
    assert!(producer.flush(Duration::from_secs(3)));
    assert!(producer.dropped().is_empty());
}
