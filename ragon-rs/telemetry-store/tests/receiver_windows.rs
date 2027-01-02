#![cfg(windows)]

//! The store behind its named pipes: a record of this account comes in through its own endpoint, and a
//! second store does not get them.

use ragon_log::telemetry::otlp::{Message, decode_line, encode};
use ragon_log::telemetry::{Operation, Record, Severity, components, pipe_name};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[test]
#[ignore = "the store itself, started by the test"]
fn store_child() {
    let dir = std::env::var_os("RAGON_TEST_STORE_DIR").unwrap();
    let args = [OsString::from("--dir"), dir];
    std::process::exit(ragon_telemetry_store::main(args.into_iter()));
}

fn start(dir: &Path) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "store_child", "--nocapture"])
        .env("RAGON_TEST_STORE_DIR", dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
}

/// Every instance is taken for the moment until the store makes the next one.
fn connect(dir: &Path, component: &str) -> File {
    let name = pipe_name(dir, component);
    for _ in 0..500 {
        if let Ok(pipe) = OpenOptions::new().write(true).open(&name) {
            return pipe;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("no pipe {name}");
}

#[test]
fn a_record_goes_through_every_pipe_into_the_files() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("telemetry");
    let mut store = start(&dir);
    let mut out = BufReader::new(store.stdout.take().unwrap()).lines();
    assert!(out.any(|line| line.unwrap() == "ready"));
    assert_eq!(start(&dir).wait().unwrap().code(), Some(3));

    let operation = Operation::registered("gate", "gate.route").unwrap();
    // The store removes what is older than its limit, also right after its start.
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = u64::try_from(now.as_nanos()).unwrap();
    let sent = Record::event(operation, Severity::Info, now);
    let payload = encode(&Message::Record(sent.clone()));
    let length = u32::try_from(payload.len()).unwrap().to_be_bytes();
    for component in components() {
        let mut pipe = connect(&dir, component);
        pipe.write_all(&[&length[..], payload.as_bytes()].concat())
            .unwrap();
    }
    drop(store.stdin.take());
    assert_eq!(store.wait().unwrap().code(), Some(0));

    let files: Vec<_> = fs::read_dir(dir.join("otlp")).unwrap().collect();
    assert_eq!(files.len(), 1);
    let text = fs::read_to_string(files[0].as_ref().unwrap().path()).unwrap();
    assert_eq!(decode_line(text.trim_end().as_bytes()).unwrap(), [sent]);
    let saved = fs::read(dir.join("counters.json")).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    let others = components().len() - 1;
    assert_eq!(
        saved["dropped"],
        serde_json::json!({"not_authorized": others})
    );
}
