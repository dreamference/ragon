#![cfg(unix)]

//! The rules of the receiver at its edges: a stop with records under way, a full queue, an owner that reads
//! nothing or is gone, the old loss reports, and whose sockets are removed.

use ragon_log::telemetry::otlp::{Message, decode_line, encode};
use ragon_log::telemetry::{Operation, Outcome, Record, Severity, TraceContext, components};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(20);
/// The producers of which the store remembers a report.
const REPORTS_MAX: usize = 4 * 128;

#[test]
#[ignore = "the store itself, started by the tests"]
fn store_child() {
    let dir = std::env::var_os("RAGON_TEST_STORE_DIR").unwrap();
    let args = [OsString::from("--dir"), dir];
    std::process::exit(ragon_telemetry_store::main(args.into_iter()));
}

/// Kills the store when a test fails.
struct Store(Child);

impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Store {
    /// Nobody reads its standard output or its standard error.
    fn start(dir: &Path) -> Store {
        let program = Command::new(std::env::current_exe().unwrap());
        Store::of(program, dir, Stdio::piped())
    }

    fn of(mut program: Command, dir: &Path, stderr: Stdio) -> Store {
        let child = program
            .args(["--ignored", "--exact", "store_child", "--nocapture"])
            .env("RAGON_TEST_STORE_DIR", dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .unwrap();
        Store(child)
    }

    fn signal(&self, name: &str) {
        let pid = self.0.id().to_string();
        let sent = Command::new("kill").args([name, &pid]).status().unwrap();
        assert!(sent.success());
    }

    fn stop(&mut self) {
        drop(self.0.stdin.take());
        assert_eq!(self.end(), Some(0));
    }

    fn end(&mut self) -> Option<i32> {
        until("the end of the store", || self.0.try_wait().unwrap()).code()
    }
}

fn until<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + WAIT;
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(Instant::now() < end, "no {what} in time");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A store whose last endpoint listens, so all do.
fn running() -> (TempDir, PathBuf, Store) {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("telemetry");
    let store = Store::start(&dir);
    let last = components().pop().unwrap();
    until("endpoint", || UnixStream::connect(socket(&dir, last)).ok());
    (home, dir, store)
}

fn socket(dir: &Path, component: &str) -> PathBuf {
    dir.join(format!("{component}.sock"))
}

fn event(component: &str, operation: &str) -> Record {
    let operation = Operation::registered(component, operation).unwrap();
    Record::event(operation, Severity::Info, 1_700_000_000_000_000_000)
}

fn frame(payload: &str) -> Vec<u8> {
    let length = u32::try_from(payload.len()).unwrap().to_be_bytes();
    [&length[..], payload.as_bytes()].concat()
}

fn frames(record: &Record, times: usize) -> Vec<u8> {
    frame(&encode(&Message::Record(record.clone()))).repeat(times)
}

/// The records of the finished lines.
fn stored(dir: &Path) -> Vec<Record> {
    let mut out = Vec::new();
    for file in fs::read_dir(dir.join("otlp")).unwrap() {
        let text = fs::read_to_string(file.unwrap().path()).unwrap();
        for line in text.split_inclusive('\n').filter(|l| l.ends_with('\n')) {
            out.extend(decode_line(line.trim_end().as_bytes()).unwrap());
        }
    }
    out
}

fn counters(dir: &Path) -> Value {
    let text = fs::read(dir.join("counters.json")).unwrap_or_default();
    serde_json::from_slice(&text).unwrap_or_default()
}

#[test]
fn a_peer_that_came_just_before_the_stop_is_heard() {
    for sign in ["the leash", "SIGTERM"] {
        let (_home, dir, mut store) = running();
        let sent = event("app", "desktop.send");
        // Held still, so that every peer waits at the door when the stop comes.
        store.signal("-STOP");
        for _ in 0..8 {
            let mut peer = UnixStream::connect(socket(&dir, "app")).unwrap();
            peer.write_all(&frames(&sent, 3)).unwrap();
        }
        if sign == "SIGTERM" {
            store.signal("-TERM");
        } else {
            drop(store.0.stdin.take());
        }
        store.signal("-CONT");
        assert_eq!(store.end(), Some(0), "{sign}");
        assert_eq!(stored(&dir), vec![sent; 24], "{sign}");
    }
}

/// Every 5 ms an open connection says one more record and one more peer comes, so a store that waits for
/// more always gets it.
#[test]
fn who_goes_on_after_the_sign_is_not_waited_for() {
    for sign in ["the leash", "SIGTERM"] {
        let (_home, dir, mut store) = running();
        let (pending, late) = (event("app", "desktop.send"), event("app", "desktop.ipc"));
        let mut open = UnixStream::connect(socket(&dir, "app")).unwrap();
        open.write_all(&frames(&pending, 1)).unwrap();
        until("stored record", || (stored(&dir).len() == 1).then_some(()));
        store.signal("-STOP");
        open.write_all(&frames(&pending, 1)).unwrap();
        if sign == "SIGTERM" {
            store.signal("-TERM");
        } else {
            drop(store.0.stdin.take());
        }
        store.signal("-CONT");
        let late_frame = frames(&late, 1);
        let mut came = 0;
        loop {
            let said = open.write_all(&late_frame).is_ok();
            let peer = UnixStream::connect(socket(&dir, "app"));
            if !said && peer.is_err() {
                break;
            }
            if let Ok(mut peer) = peer {
                came += 1;
                let _ = peer.write_all(&late_frame);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(store.end(), Some(0), "{sign}");
        let records = stored(&dir);
        let of = |wanted: &Record| records.iter().filter(|r| *r == wanted).count();
        assert_eq!(of(&pending), 2, "{sign}");
        // A quarter of a second for a busy machine to see the sign.
        assert!(came < 50, "{sign}: {came} peers came");
        assert!(of(&late) < 50, "{sign}: {} late records", of(&late));
    }
}

#[test]
fn a_peer_that_never_stops_sending_does_not_hold_the_stop() {
    let (_home, dir, mut store) = running();
    let mut peer = UnixStream::connect(socket(&dir, "app")).unwrap();
    let sent = frames(&event("app", "desktop.send"), 50);
    let sender = std::thread::spawn(move || while peer.write_all(&sent).is_ok() {});
    until("stored record", || (!stored(&dir).is_empty()).then_some(()));
    let asked = Instant::now();
    store.stop();
    // What the owner gives it before it ends it by force.
    assert!(
        asked.elapsed() < Duration::from_secs(2),
        "{:?}",
        asked.elapsed()
    );
    sender.join().unwrap();
}

/// The disk is held by a pipe in the place of the file that replaces the counters: whoever opens it to write
/// waits until somebody reads it.
#[test]
fn a_disk_that_hangs_does_not_hold_the_endpoints_and_what_does_not_fit_is_counted() {
    let (_home, dir, mut store) = running();
    let disk = dir.join("counters.json.new");
    assert!(
        Command::new("mkfifo")
            .arg(&disk)
            .status()
            .unwrap()
            .success()
    );
    // A count that changed is saved within a second, and that save hangs.
    let mut peer = UnixStream::connect(socket(&dir, "app")).unwrap();
    peer.set_write_timeout(Some(WAIT)).unwrap();
    peer.write_all(&frame("{}")).unwrap();
    std::thread::sleep(Duration::from_millis(2500));
    // More producers than are remembered, then three times what the queue takes. That is far more than the
    // socket holds, so it is read while the disk hangs.
    for producer in 0..REPORTS_MAX + 8 {
        let report = Message::Dropped {
            producer: Some(format!("{producer:016x}")),
            totals: [("unavailable", 1)].into(),
            cumulative: true,
        };
        peer.write_all(&frame(&encode(&report))).unwrap();
    }
    let sent = event("app", "desktop.send");
    peer.write_all(&frames(&sent, 6000)).unwrap();
    drop(peer);
    assert!(stored(&dir).is_empty(), "the disk did not hang");
    fs::read(&disk).unwrap();
    let kept = || {
        let records = stored(&dir);
        records.iter().filter(|r| r.component() == "app").count()
    };
    // The socket still holds frames, and of those a stop takes only the first 64 KiB.
    until("count of every frame", || {
        // For a moment the pipe has the name of the counters, and a read of it would not return.
        let file = fs::metadata(dir.join("counters.json")).is_ok_and(|found| found.is_file());
        let refused = || counters(&dir)["dropped"]["queue_full"].as_u64();
        (file && kept() as u64 + refused().unwrap_or(0) == 6000 + 8).then_some(())
    });
    store.stop();
    let kept = kept();
    assert!((1..6000).contains(&kept), "{kept}");
    assert_eq!(
        counters(&dir)["dropped"],
        json!({"invalid_record": 1, "unavailable": REPORTS_MAX, "queue_full": 6000 - kept + 8})
    );
}

#[test]
fn an_owner_that_reads_nothing_holds_nothing() {
    let (_home, dir, mut store) = running();
    let sent = event("app", "desktop.send");
    let mut peer = UnixStream::connect(socket(&dir, "app")).unwrap();
    // Far more than the pipe and the lines that wait for it hold.
    for round in 1..=20 {
        peer.write_all(&frames(&sent, 64)).unwrap();
        until("stored round", || {
            (stored(&dir).len() == round * 64).then_some(())
        });
    }
    drop(peer);
    store.stop();
    assert_eq!(counters(&dir)["dropped"], json!({}));
}

#[test]
fn what_waits_for_an_owner_that_reads_nothing_is_one_batch_at_most() {
    let (_home, dir, mut store) = running();
    let context =
        TraceContext::parse("00-1234567890abcdef1234567890abcdef-1234567890abcdef-01").unwrap();
    let operation = Operation::registered("app", "desktop.send").unwrap();
    let start = 1_700_000_000_000_000_000;
    let sent = Record::span(operation, &context, None, start, 11, Outcome::Ok);
    let mut peer = UnixStream::connect(socket(&dir, "app")).unwrap();
    for round in 1..=20 {
        peer.write_all(&frames(&sent, 64)).unwrap();
        until("stored round", || {
            (stored(&dir).len() == round * 64).then_some(())
        });
    }
    // The last line is handed over after it was stored.
    std::thread::sleep(Duration::from_millis(300));
    let mut out = store.0.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        out.read_to_string(&mut text).unwrap();
        text
    });
    store.stop();
    let text = reader.join().unwrap();
    let told = text.lines().filter(|line| line.starts_with('{'));
    let told: usize = told.map(|line| line.len() + 1).sum();
    // The pipe holds 64 KiB at most, and the store the rest.
    assert!(told > 0);
    assert!(told <= (64 + 60) * 1024, "{told} bytes");
}

/// A stream that takes nothing more, and the end that reads it.
fn full() -> (UnixStream, OwnedFd) {
    let (reads, mut writes) = UnixStream::pair().unwrap();
    writes.set_nonblocking(true).unwrap();
    while writes.write(b".").is_ok() {}
    writes.set_nonblocking(false).unwrap();
    (reads, writes.into())
}

/// The store has few files, so an endpoint cannot take a peer, and it says so once a second.
#[test]
fn an_owner_that_does_not_read_the_faults_holds_nothing() {
    for read_at_last in [true, false] {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("telemetry");
        let mut program = Command::new("sh");
        program
            .args(["-c", "ulimit -n 40; exec \"$0\" \"$@\""])
            .arg(std::env::current_exe().unwrap());
        let (mut faults, stderr) = full();
        let mut store = Store::of(program, &dir, stderr.into());
        let last = components().pop().unwrap();
        until("endpoint", || UnixStream::connect(socket(&dir, last)).ok());
        let mut peer = UnixStream::connect(socket(&dir, "gate")).unwrap();
        let mut crowd = Vec::new();
        for round in 1..=4 {
            peer.write_all(&frames(&event("gate", "gate.route"), 1))
                .unwrap();
            until("stored record", || {
                (stored(&dir).len() == round).then_some(())
            });
            if round == 1 {
                for component in ["app", "web", "chat", "signal"].repeat(11) {
                    crowd.push(UnixStream::connect(socket(&dir, component)).unwrap());
                }
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        if read_at_last {
            faults.set_read_timeout(Some(WAIT)).unwrap();
            let (mut said, mut some) = (Vec::new(), [0; 4096]);
            while !String::from_utf8_lossy(&said).contains("telemetry-store: endpoint ") {
                let n = faults.read(&mut some).unwrap();
                assert!(n > 0, "the store ended without a word");
                said.extend_from_slice(&some[..n]);
            }
        }
        drop(crowd);
        // The endpoints try again, so the stop below has to wait for the faults only.
        std::thread::sleep(Duration::from_millis(1200));
        let asked = Instant::now();
        store.stop();
        assert!(
            asked.elapsed() < Duration::from_secs(2),
            "{:?}",
            asked.elapsed()
        );
    }
}

#[test]
fn a_fault_that_nobody_can_read_does_not_change_the_end() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("telemetry");
    fs::create_dir(&dir).unwrap();
    fs::write(socket(&dir, "app"), "somebody's").unwrap();
    let mut store = Store::start(&dir);
    drop(store.0.stderr.take());
    assert_eq!(store.end(), Some(4));
}

/// The senders of 0.9.12 are held to the same file.
#[test]
fn the_loss_reports_of_old_senders_are_counted_or_refused_as_the_shared_file_says() {
    let vectors = include_str!("../../vectors/logging/drop-reports.json");
    let vectors: Value = serde_json::from_str(vectors).unwrap();
    let (_home, dir, mut store) = running();
    let mut wanted = serde_json::Map::new();
    let mut add = |reason: &str, n: u64| {
        let before = wanted.get(reason).and_then(Value::as_u64).unwrap_or(0);
        wanted.insert(reason.to_owned(), (before + n).into());
    };
    let mut peer = UnixStream::connect(socket(&dir, "gate")).unwrap();
    for kind in ["totals", "new", "refused"] {
        let reports = vectors[kind].as_array().unwrap();
        assert!(!reports.is_empty(), "{kind}");
        for report in reports {
            peer.write_all(&frame(&report.to_string())).unwrap();
            if kind == "refused" {
                add("invalid_record", 1);
                continue;
            }
            for (reason, n) in report["dropped"].as_object().unwrap() {
                add(reason, n.as_u64().unwrap());
            }
        }
    }
    // Totals that were told before are not new, and losses without a producer's name are each time.
    for report in [&vectors["totals"][0], &vectors["new"][0]] {
        peer.write_all(&frame(&report.to_string())).unwrap();
    }
    add("unavailable", 1);
    drop(peer);
    store.stop();
    assert_eq!(counters(&dir)["dropped"], Value::Object(wanted));
}

#[test]
fn what_a_producer_told_before_a_save_is_not_counted_again_after_it() {
    let (_home, dir, mut store) = running();
    let mut peer = UnixStream::connect(socket(&dir, "gate")).unwrap();
    let mut wanted = 0;
    // A total of 5 and a loss of 1, then a total of 7 and a loss of 1.
    for (total, new) in [(5, 6), (7, 3)] {
        for (producer, unavailable) in [(Some("0123456789abcdef".into()), total), (None, 1)] {
            let report = Message::Dropped {
                cumulative: producer.is_some(),
                producer,
                totals: [("unavailable", unavailable)].into(),
            };
            peer.write_all(&frame(&encode(&report))).unwrap();
        }
        wanted += new;
        until("saved count", || {
            (counters(&dir)["dropped"] == json!({"unavailable": wanted})).then_some(())
        });
    }
    drop(peer);
    store.stop();
    assert_eq!(counters(&dir)["dropped"], json!({"unavailable": wanted}));
}

/// The registered event `telemetry.write`: the traces show the gap where it is.
#[test]
fn what_a_producer_lost_is_an_event_among_the_records_once() {
    let (_home, dir, mut store) = running();
    let report = frame(&encode(&Message::Dropped {
        producer: Some("0123456789abcdef".into()),
        totals: [("unavailable", 5), ("queue_full", 2)].into(),
        cumulative: true,
    }));
    let mut peer = UnixStream::connect(socket(&dir, "gate")).unwrap();
    peer.write_all(&report.repeat(2)).unwrap();
    drop(peer);
    store.stop();
    let mut told: Vec<Value> = stored(&dir)
        .iter()
        .map(|record| serde_json::from_str(&record.to_json()).unwrap())
        .collect();
    told.sort_by_key(|event| event["count"].as_u64());
    for event in &mut told {
        assert!(event.as_object_mut().unwrap().remove("ts").is_some());
    }
    let wanted = |kind: &str, count: u64| {
        json!({"schema_version": 1, "component": "launcher", "operation": "telemetry.write",
            "severity": "warn", "outcome": "error", "error_kind": kind, "count": count})
    };
    assert_eq!(
        told,
        [wanted("resource_exhausted", 2), wanted("unavailable", 5)]
    );
}

#[test]
fn the_endpoints_are_private_and_one_that_was_replaced_is_left_alone() {
    let (_home, dir, mut store) = running();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&dir), 0o700);
    for component in components() {
        assert_eq!(mode(&socket(&dir, component)), 0o600, "{component}");
    }
    let replaced = socket(&dir, "web");
    fs::remove_file(&replaced).unwrap();
    fs::write(&replaced, "somebody's").unwrap();
    store.stop();
    for component in components() {
        assert_eq!(
            socket(&dir, component).exists(),
            component == "web",
            "{component}"
        );
    }
    assert_eq!(fs::read_to_string(&replaced).unwrap(), "somebody's");
}
