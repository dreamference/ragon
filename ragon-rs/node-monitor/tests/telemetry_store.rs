//! The telemetry store as the program its owner starts: `ragon-node-monitor telemetry-store --dir DIR`,
//! driven from outside by the contract of `ragon-rs/telemetry-store/src/lib.rs`.
#![cfg(unix)]

use ragon_log::telemetry::otlp::{Message, decode_line, encode};
use ragon_log::telemetry::{Operation, Outcome, Record, Severity, TraceContext, components};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};

struct Store {
    child: Child,
    out: BufReader<ChildStdout>,
}

fn start(dir: &Path) -> Store {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ragon-node-monitor"))
        .args(["telemetry-store", "--dir"])
        .arg(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = BufReader::new(child.stdout.take().unwrap());
    Store { child, out }
}

impl Store {
    /// The next line of the standard output; empty at its end.
    fn line(&mut self) -> String {
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        line.trim_end().to_owned()
    }

    /// Waits for its end: the exit code and what it said on the standard error.
    fn end(mut self) -> (Option<i32>, String) {
        let mut said = String::new();
        self.child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut said)
            .unwrap();
        (self.child.wait().unwrap().code(), said)
    }

    /// Lets go of the leash.
    fn stop(mut self) -> (Option<i32>, String) {
        drop(self.child.stdin.take());
        self.end()
    }
}

fn home() -> (tempfile::TempDir, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("telemetry");
    (home, dir)
}

fn send(dir: &Path, component: &str, payloads: &[String]) {
    let mut wire = UnixStream::connect(dir.join(format!("{component}.sock"))).unwrap();
    for payload in payloads {
        wire.write_all(&(payload.len() as u32).to_be_bytes())
            .unwrap();
        wire.write_all(payload.as_bytes()).unwrap();
    }
}

fn records() -> [Record; 2] {
    let operation = Operation::registered("gate", "gate.route").unwrap();
    let root = TraceContext::root().unwrap();
    [
        Record::span(
            operation,
            &root,
            None,
            1_700_000_000_000_000_000,
            5,
            Outcome::Ok,
        )
        .bytes(9),
        Record::event(operation, Severity::Warn, 1_700_000_000_000_000_001).in_span(&root),
    ]
}

/// The records in the files of one signal, by the names of the files.
fn stored(dir: &Path, signal: &str) -> Vec<Record> {
    let mut names: Vec<PathBuf> = fs::read_dir(dir.join("otlp"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(signal)
        })
        .collect();
    names.sort();
    let mut out = Vec::new();
    for path in names {
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        for line in fs::read_to_string(&path).unwrap().lines() {
            out.extend(decode_line(line.as_bytes()).unwrap());
        }
    }
    out
}

fn sockets(dir: &Path) -> usize {
    let names = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name());
    names
        .filter(|name| name.to_str().unwrap().ends_with(".sock"))
        .count()
}

#[test]
fn records_go_through_the_socket_into_the_files_and_to_the_owner() {
    let (_home, dir) = home();
    let mut store = start(&dir);
    assert_eq!(store.line(), "ready");
    assert_eq!(sockets(&dir), components().len());
    let [span, event] = records();
    let sent = [&span, &event].map(|record| encode(&Message::Record(record.clone())));
    send(&dir, "gate", &sent);
    let told = [store.line(), store.line()].map(|line| decode_line(line.as_bytes()).unwrap());
    assert_eq!(told, [vec![span.clone()], vec![event.clone()]]);
    assert_eq!(store.stop(), (Some(0), String::new()));
    assert_eq!(stored(&dir, "traces"), [span]);
    assert_eq!(stored(&dir, "logs"), [event]);
    assert_eq!(sockets(&dir), 0);
}

#[test]
fn what_had_arrived_before_a_sigterm_is_stored() {
    let (_home, dir) = home();
    let mut store = start(&dir);
    assert_eq!(store.line(), "ready");
    let [span, _] = records();
    let sent = vec![encode(&Message::Record(span.clone())); 24];
    send(&dir, "gate", &sent[..1]);
    // The first one is stored, so the connection that follows is the only thing under way.
    assert!(decode_line(store.line().as_bytes()).is_some());
    let mut wire = UnixStream::connect(dir.join("gate.sock")).unwrap();
    let frame = |payload: &String| {
        [
            &(payload.len() as u32).to_be_bytes()[..],
            payload.as_bytes(),
        ]
        .concat()
    };
    wire.write_all(&frame(&sent[0])).unwrap();
    assert!(decode_line(store.line().as_bytes()).is_some());
    let rest: Vec<u8> = sent[2..].iter().flat_map(frame).collect();
    wire.write_all(&rest).unwrap();
    let term = Command::new("kill")
        .arg(store.child.id().to_string())
        .status()
        .unwrap();
    assert!(term.success());
    assert_eq!(store.end().0, Some(0));
    assert_eq!(stored(&dir, "traces"), vec![span; 24]);
}

#[test]
fn what_is_not_a_record_of_the_endpoint_is_counted_and_never_stored() {
    let (_home, dir) = home();
    let mut store = start(&dir);
    assert_eq!(store.line(), "ready");
    let [span, _] = records();
    let good = encode(&Message::Record(span.clone()));
    let texts = [good.replacen("gate.route", "secret", 1), "secret".into()];
    send(&dir, "web", std::slice::from_ref(&good));
    send(
        &dir,
        "gate",
        &[&texts[..], std::slice::from_ref(&good)].concat(),
    );
    assert!(decode_line(store.line().as_bytes()).is_some());
    let (code, said) = store.stop();
    assert_eq!((code, said), (Some(0), String::new()));
    let counters = fs::read_to_string(dir.join("counters.json")).unwrap();
    assert!(counters.contains("\"invalid_record\":2"), "{counters}");
    assert!(counters.contains("\"not_authorized\":1"), "{counters}");
    assert!(!counters.contains("secret"), "{counters}");
    assert_eq!(stored(&dir, "traces"), [span]);
}

#[test]
fn a_second_store_leaves_and_the_first_one_goes_on() {
    let (_home, dir) = home();
    let mut store = start(&dir);
    assert_eq!(store.line(), "ready");
    let (code, said) = start(&dir).end();
    assert_eq!(code, Some(3), "{said}");
    assert_eq!(said.lines().count(), 1, "{said}");
    assert_eq!(sockets(&dir), components().len());
    assert_eq!(store.stop().0, Some(0));
}

#[test]
fn a_file_in_the_place_of_an_endpoint_stays_and_no_endpoint_is_left() {
    let (_home, dir) = home();
    fs::create_dir(&dir).unwrap();
    let last = components().pop().unwrap();
    let file = dir.join(format!("{last}.sock"));
    fs::write(&file, "somebody's").unwrap();
    let (code, said) = start(&dir).end();
    assert_eq!(code, Some(4), "{said}");
    assert!(said.contains(last), "{said}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "somebody's");
    assert_eq!(sockets(&dir), 1);
}

/// A store that was ended by force leaves its sockets; the next one takes their places.
#[test]
fn the_sockets_of_a_dead_store_are_replaced() {
    let (_home, dir) = home();
    let mut store = start(&dir);
    assert_eq!(store.line(), "ready");
    store.child.kill().unwrap();
    store.child.wait().unwrap();
    assert_eq!(sockets(&dir), components().len());
    let mut store = start(&dir);
    assert_eq!(store.line(), "ready");
    assert_eq!(store.stop().0, Some(0));
}

#[test]
fn a_folder_that_is_not_ours_and_other_arguments_are_refused() {
    let (home, dir) = home();
    let real = home.path().join("real");
    fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &dir).unwrap();
    assert_eq!(start(&dir).end().0, Some(5));
    let mut command = Command::new(env!("CARGO_BIN_EXE_ragon-node-monitor"));
    let output = command
        .args(["telemetry-store", "--config", "x"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}
