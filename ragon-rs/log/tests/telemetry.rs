//! A producer without a store, and what it sends over the real endpoints (OBSERVABILITY O1, §3). The ones
//! with a store that runs are in `telemetry-store/tests/producer.rs`.

use ragon_log::telemetry::{
    OPERATIONS, Operation, Outcome, Producer, Record, Severity, TraceContext,
};
#[cfg(unix)]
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

#[cfg(unix)]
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
    let producer = Producer::start(false, "web", &p.dir).unwrap();
    assert!(!producer.emit(&event("web", "web.turn", 1)));
    assert!(producer.flush(Duration::ZERO));
    assert!(producer.dropped().is_empty(), "off is not a drop");
    assert_eq!(std::fs::read_dir(p._home.path()).unwrap().count(), 0);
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
