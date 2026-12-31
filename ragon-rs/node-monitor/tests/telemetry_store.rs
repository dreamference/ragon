//! The telemetry store as the program its owner starts: `ragon-node-monitor telemetry-store --dir DIR`,
//! driven from outside by the contract of `ragon-rs/telemetry-store/src/lib.rs`.
#![cfg(unix)]

use ragon_log::telemetry::otlp::{Message, decode_line, encode, encode_batch};
use ragon_log::telemetry::{
    COUNTERS_FILE, Limits, Operation, Outcome, Record, Severity, TraceContext, components, view,
};
use ragon_telemetry_store::{Batch, FileWriter};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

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

#[test]
fn the_view_reads_all_segments_a_rotated_set_a_half_written_last_line_and_0912_files() {
    let (home, dir) = home();
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let old1_ms = now_ms - 120_000;
    let old2_ms = now_ms - 60_000;

    let web_submit = Operation::registered("web", "web.submit").unwrap();
    let web_turn = Operation::registered("web", "web.turn").unwrap();
    let gate_route = Operation::registered("gate", "gate.route").unwrap();
    let engine_req = Operation::registered("engine", "engine.request").unwrap();

    // 1. Files written by 0.9.12 in `traces/<ms>-<number>.jsonl` and `counters.json`:
    //    - segment 1: one standalone 0.9.12 trace and the root span of a trace whose child span
    //      and first-word event arrive later in 0.9.13 `otlp/` segments;
    //    - segment 2: one complete 0.9.12 trace followed by a half-written 0.9.12 last line.
    let old_only = TraceContext::root().unwrap();
    let split_root = TraceContext::root().unwrap();
    let split_child = split_root.child().unwrap();
    let old_second = TraceContext::root().unwrap();
    let old_torn = TraceContext::root().unwrap();

    let rec_old_only = Record::span(
        web_turn,
        &old_only,
        None,
        old1_ms * 1_000_000,
        12_000_000,
        Outcome::Ok,
    );
    let rec_split_root = Record::span(
        web_submit,
        &split_root,
        None,
        (old1_ms + 100) * 1_000_000,
        90_000_000,
        Outcome::Ok,
    );
    let rec_old_second = Record::span(
        gate_route,
        &old_second,
        None,
        old2_ms * 1_000_000,
        20_000_000,
        Outcome::Ok,
    );
    let rec_old_torn = Record::span(
        web_turn,
        &old_torn,
        None,
        (old2_ms + 50) * 1_000_000,
        10_000_000,
        Outcome::Ok,
    )
    .to_json();

    let traces_dir = dir.join("traces");
    fs::create_dir_all(&traces_dir).unwrap();
    let legacy_seg1 = traces_dir.join(format!("{old1_ms:013}-000001.jsonl"));
    let legacy_seg2 = traces_dir.join(format!("{old2_ms:013}-000002.jsonl"));
    fs::write(
        &legacy_seg1,
        format!("{}\n{}\n", rec_old_only.to_json(), rec_split_root.to_json()),
    )
    .unwrap();
    fs::write(
        &legacy_seg2,
        format!(
            "{}\n{}",
            rec_old_second.to_json(),
            &rec_old_torn[..rec_old_torn.len() / 2]
        ),
    )
    .unwrap();
    fs::write(
        dir.join(COUNTERS_FILE),
        format!(
            "{}\n",
            json!({
                "schema_version": 1,
                "written": 3,
                "dropped": { "queue_full": 2 },
                "reported": []
            })
        ),
    )
    .unwrap();

    // `ragon-node-monitor instruments` reads its SQLite database, never `traces/` or `otlp/`.
    let db_path = home.path().join("monitor.db");
    let instruments_out = Command::new(env!("CARGO_BIN_EXE_ragon-node-monitor"))
        .args(["instruments", "--days", "1", "--db"])
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(instruments_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&instruments_out.stdout).trim(),
        "{}"
    );
    assert!(!dir.join("otlp").exists());

    // 2. First 0.9.13 `telemetry-store` run: writes both `otlp/traces-*` and `otlp/logs-*`
    //    continuing segment numbers after 0.9.12's `000002`, then we append a half-written last
    //    line to each before starting a second rotated run.
    let otlp_first = TraceContext::root().unwrap();
    let torn_otlp = TraceContext::root().unwrap();
    let mut store1 = start(&dir);
    assert_eq!(store1.line(), "ready");
    send(
        &dir,
        "gate",
        &[encode(&Message::Record(Record::span(
            gate_route,
            &split_child,
            Some(&split_root),
            (now_ms - 5_000) * 1_000_000,
            40_000_000,
            Outcome::Ok,
        )))],
    );
    send(
        &dir,
        "web",
        &[
            encode(&Message::Record(
                Record::event(web_submit, Severity::Info, (now_ms - 4_900) * 1_000_000)
                    .in_span(&split_root)
                    .duration_ns(15_000_000),
            )),
            encode(&Message::Record(Record::span(
                web_submit,
                &otlp_first,
                None,
                (now_ms - 4_000) * 1_000_000,
                30_000_000,
                Outcome::Ok,
            ))),
        ],
    );
    let mut got1 = 0;
    while got1 < 3 {
        let line = store1.line();
        got1 += decode_line(line.as_bytes()).unwrap().len();
    }
    assert_eq!(store1.stop(), (Some(0), String::new()));

    let first_otlp: Vec<PathBuf> = fs::read_dir(dir.join("otlp"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(first_otlp.len(), 2);
    for path in &first_otlp {
        let name = path.file_name().unwrap().to_str().unwrap();
        let torn = if name.starts_with("traces-") {
            let line = encode_batch(&[Record::span(
                engine_req,
                &torn_otlp,
                None,
                now_ms * 1_000_000,
                10_000,
                Outcome::Ok,
            )])
            .0
            .unwrap();
            line[..line.len() / 2].to_owned()
        } else {
            let line =
                encode_batch(&[
                    Record::event(web_submit, Severity::Info, now_ms * 1_000_000)
                        .in_span(&otlp_first)
                        .duration_ns(999_000_000),
                ])
                .1
                .unwrap();
            line[..line.len() / 2].to_owned()
        };
        fs::OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(torn.as_bytes())
            .unwrap();
    }

    // 3. Second 0.9.13 `telemetry-store` run: opens a new rotated segment pair in `otlp/`
    //    (including a 0.9.12 v1 wire record on `engine.sock`), leaving the torn segments and
    //    0.9.12 `traces/` files in place.
    let otlp_second = TraceContext::root().unwrap();
    let v1_wire = TraceContext::root().unwrap();
    let mut store2 = start(&dir);
    assert_eq!(store2.line(), "ready");
    send(
        &dir,
        "web",
        &[
            encode(&Message::Record(Record::span(
                web_submit,
                &otlp_second,
                None,
                now_ms * 1_000_000,
                50_000_000,
                Outcome::Ok,
            ))),
            encode(&Message::Record(
                Record::event(web_submit, Severity::Info, now_ms * 1_000_000 + 1_000)
                    .in_span(&otlp_second)
                    .duration_ns(22_000_000),
            )),
        ],
    );
    send(
        &dir,
        "engine",
        &[Record::span(
            engine_req,
            &v1_wire,
            None,
            (now_ms + 10) * 1_000_000,
            18_000_000,
            Outcome::Ok,
        )
        .to_json()],
    );
    let mut got2 = 0;
    while got2 < 3 {
        let line = store2.line();
        got2 += decode_line(line.as_bytes()).unwrap().len();
    }
    assert_eq!(store2.stop(), (Some(0), String::new()));

    // Both 0.9.12 `traces/*.jsonl` files stay untouched on disk (readable in place, not rewritten),
    // and `otlp/` holds 4 segments numbered 000003..=000006.
    assert!(legacy_seg1.exists() && legacy_seg2.exists());
    let mut numbers: Vec<u64> = view::segments(&dir)
        .unwrap()
        .into_iter()
        .map(|s| s.number)
        .collect();
    numbers.sort_unstable();
    assert_eq!(numbers, vec![1, 2, 3, 4, 5, 6]);

    let read_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 1_000;
    let overview = view::overview(&dir, read_ms, 1);
    assert_eq!(overview["total"], 6);
    assert_eq!(overview["written"], 9);
    assert_eq!(overview["dropped"]["queue_full"], 2);

    for present in [
        &old_only,
        &old_second,
        &split_root,
        &otlp_first,
        &otlp_second,
        &v1_wire,
    ] {
        assert!(
            view::trace(&dir, read_ms, &present.trace_id()).is_some(),
            "missing trace {}",
            present.trace_id()
        );
    }
    for cut in [&old_torn, &torn_otlp] {
        assert!(
            view::trace(&dir, read_ms, &cut.trace_id()).is_none(),
            "half-written trace must be skipped: {}",
            cut.trace_id()
        );
    }
    let joined = view::trace(&dir, read_ms, &split_root.trace_id()).unwrap();
    assert_eq!(joined["total"], 2);
    assert_eq!(joined["first_word_ns"], 15_000_000);
    assert_eq!(joined["queue_wait_ns"], 40_000_000);
    assert_eq!(
        view::trace(&dir, read_ms, &otlp_first.trace_id()).unwrap()["first_word_ns"],
        Value::Null
    );
    assert_eq!(
        view::trace(&dir, read_ms, &otlp_second.trace_id()).unwrap()["first_word_ns"],
        22_000_000
    );

    // 4. Size-rotated and partially evicted set across `otlp/traces-*` and `otlp/logs-*`:
    //    `view` reads the surviving rotated set as a whole.
    let rotated_dir = home.path().join("rotated").join("telemetry");
    fs::create_dir_all(&rotated_dir).unwrap();
    let sample_ctx = TraceContext::root().unwrap();
    let sample_ts = (now_ms + 9) * 1_000_000;
    let sample_span = Record::span(
        web_submit,
        &sample_ctx,
        None,
        sample_ts,
        10_000_000,
        Outcome::Ok,
    );
    let sample_ev = Record::event(web_submit, Severity::Info, sample_ts + 100)
        .in_span(&sample_ctx)
        .duration_ns(9_000_000);
    let (s_line, e_line) = encode_batch(&[sample_span, sample_ev]);
    let pair_bytes = (s_line.unwrap().len() + e_line.unwrap().len() + 2) as u64;
    let one_max = s_line_len(&web_submit) + 1;
    let limits = Limits {
        segment_bytes: one_max + 16,
        trace_bytes: 3 * pair_bytes + 32,
        ..Limits::default()
    };
    let mut writer = FileWriter::open(&rotated_dir, limits, now_ms).unwrap();
    let mut rotated_ids = Vec::new();
    for step in 0..5u64 {
        let ctx = TraceContext::root().unwrap();
        rotated_ids.push(ctx.trace_id());
        let ts_ns = (now_ms + step) * 1_000_000;
        let span = Record::span(web_submit, &ctx, None, ts_ns, 10_000_000, Outcome::Ok);
        let ev = Record::event(web_submit, Severity::Info, ts_ns + 100)
            .in_span(&ctx)
            .duration_ns((step + 1) * 1_000_000);
        assert_eq!(
            writer
                .write(
                    &Batch {
                        records: vec![span, ev]
                    },
                    now_ms + step
                )
                .len(),
            2
        );
    }
    writer.close().unwrap();

    let rot_overview = view::overview_with(&rotated_dir, limits, now_ms + 10, 1);
    assert_eq!(rot_overview["total"], 3);
    assert!(rot_overview["dropped"]["storage_evicted"].as_u64().unwrap() >= 4);
    for evicted in &rotated_ids[..2] {
        assert!(view::trace_with(&rotated_dir, limits, now_ms + 10, evicted).is_none());
    }
    for (idx, kept) in rotated_ids[2..].iter().enumerate() {
        let tr = view::trace_with(&rotated_dir, limits, now_ms + 10, kept).unwrap();
        assert_eq!(tr["first_word_ns"], ((idx as u64 + 3) * 1_000_000));
    }
}

fn s_line_len(op: &Operation) -> u64 {
    let ctx = TraceContext::root().unwrap();
    let span = Record::span(
        *op,
        &ctx,
        None,
        1_000_000_000_000_000_000,
        10_000_000,
        Outcome::Ok,
    );
    let ev = Record::event(*op, Severity::Info, 1_000_000_000_000_000_100)
        .in_span(&ctx)
        .duration_ns(9_000_000);
    let (s, e) = encode_batch(&[span, ev]);
    s.unwrap().len().max(e.unwrap().len()) as u64
}

#[cfg(target_os = "linux")]
mod linux_sockets {
    use super::*;
    use ragon_log::telemetry::Producer;
    use std::collections::{BTreeMap, BTreeSet};
    use std::io;
    use std::net::{TcpListener, UdpSocket};
    use std::os::unix::net::UnixListener;
    use std::process::ChildStdin;
    use std::time::Duration;

    const HOLD_SPEC_ENV: &str = "RAGON_TEST_SENDER_HOLD_SPEC";
    const HOLD_DIR_ENV: &str = "RAGON_TEST_SENDER_HOLD_DIR";

    #[derive(Debug)]
    struct UnixEntry {
        flags: u32,
        sock_type: u32,
        state: u32,
        path: String,
    }

    pub(super) struct LiveSender {
        pub(super) child: Child,
        stdin: Option<ChildStdin>,
        _stdout: BufReader<ChildStdout>,
    }

    impl LiveSender {
        fn stop(mut self) {
            drop(self.stdin.take());
            let status = self.child.wait().unwrap();
            assert!(status.success(), "sender exited with {status}");
        }
    }

    pub(super) fn maybe_run_held_sender() -> bool {
        let Some(spec) = std::env::var_os(HOLD_SPEC_ENV) else {
            return false;
        };
        let spec = spec.into_string().unwrap();
        let dir = PathBuf::from(std::env::var_os(HOLD_DIR_ENV).unwrap());
        let (component, extra) = match spec.split_once('+') {
            Some((c, e)) => (c, Some(e)),
            None => (spec.as_str(), None),
        };
        let op_name = match component {
            "web" => "web.turn",
            "launcher" => "cli.turn",
            _ => panic!("unexpected test sender component {component}"),
        };
        let producer = Producer::start(true, component, &dir).unwrap();
        let ctx = TraceContext::root().unwrap();
        let op = Operation::registered(component, op_name).unwrap();
        let now_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64;
        assert!(producer.emit(&Record::span(op, &ctx, None, now_ns, 5_000, Outcome::Ok)));
        assert!(producer.flush(Duration::from_secs(5)));
        assert!(producer.dropped().is_empty());

        let _udp = (extra == Some("udp")).then(|| UdpSocket::bind("127.0.0.1:0").unwrap());
        let _tcp = (extra == Some("tcp")).then(|| TcpListener::bind("127.0.0.1:0").unwrap());
        let extra_unix_path = dir.parent().unwrap().join("deliberate-extra.sock");
        let _unix = (extra == Some("unix")).then(|| {
            let _ = fs::remove_file(&extra_unix_path);
            UnixListener::bind(&extra_unix_path).unwrap()
        });

        io::stdout().write_all(b"connected\n").unwrap();
        io::stdout().flush().unwrap();
        let _ = io::copy(&mut io::stdin(), &mut io::sink());
        drop(producer);
        let _ = fs::remove_file(&extra_unix_path);
        true
    }

    pub(super) fn spawn_rust_sender(dir: &Path, spec: &str) -> LiveSender {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "the_store_and_the_senders_open_only_local_sockets_and_a_second_socket_fails",
                "--nocapture",
            ])
            .env(HOLD_SPEC_ENV, spec)
            .env(HOLD_DIR_ENV, dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = wait_connected(&mut child);
        let stdin = child.stdin.take();
        LiveSender {
            child,
            stdin,
            _stdout: stdout,
        }
    }

    pub(super) fn maybe_spawn_python_sender(dir: &Path) -> Option<LiveSender> {
        // The export holds no Python: the two Rust senders remain. A checkout named by the variable must hold it.
        let named = std::env::var_os("RAGON_REPO_ROOT");
        let required = named.is_some();
        let root = named.map_or_else(
            || Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(".."),
            PathBuf::from,
        );
        let py_mod = root.join("dreamference/config/telemetry_producer.py");
        if !py_mod.is_file() {
            assert!(!required, "RAGON_REPO_ROOT holds no {}", py_mod.display());
            eprintln!("no {}: the Python sender is left out", py_mod.display());
            return None;
        }
        let py_dir = py_mod.parent().unwrap();
        let script = concat!(
            "import sys\n",
            "from pathlib import Path\n",
            "sys.path.insert(0, sys.argv[1])\n",
            "import telemetry_producer as tp\n",
            "p = tp.TelemetryProducer('gate', Path(sys.argv[2]))\n",
            "ctx = p.context()\n",
            "assert p.span('gate.forward', (ctx, None), (1_800_000_000_000_000_000, 9_000), ('ok', None))\n",
            "assert p.flush(5) and not p.dropped\n",
            "sys.stdout.write('connected\\n')\n",
            "sys.stdout.flush()\n",
            "sys.stdin.read()\n",
        );
        let mut child = Command::new("python3")
            .args(["-I", "-S", "-c", script])
            .arg(py_dir)
            .arg(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .ok()?;
        let stdout = wait_connected(&mut child);
        let stdin = child.stdin.take();
        Some(LiveSender {
            child,
            stdin,
            _stdout: stdout,
        })
    }

    fn wait_connected(child: &mut Child) -> BufReader<ChildStdout> {
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut seen = String::new();
        loop {
            let mut line = String::new();
            let n = out.read_line(&mut line).unwrap();
            if line.trim() == "connected" {
                return out;
            }
            seen.push_str(&line);
            if n == 0 {
                let mut err = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    let _ = stderr.read_to_string(&mut err);
                }
                panic!("sender did not report connected: stdout={seen:?} stderr={err}");
            }
        }
    }

    fn socket_inodes(pid: u32) -> Result<Vec<(String, u64)>, String> {
        let fd_dir = format!("/proc/{pid}/fd");
        let entries = fs::read_dir(&fd_dir).map_err(|e| format!("{fd_dir}: {e}"))?;
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let Ok(target) = fs::read_link(entry.path()) else {
                continue;
            };
            let text = target.to_string_lossy();
            if let Some(inode) = text
                .strip_prefix("socket:[")
                .and_then(|s| s.strip_suffix(']'))
            {
                let inode: u64 = inode
                    .parse()
                    .map_err(|e| format!("pid {pid} bad socket link {text}: {e}"))?;
                let fd_name = entry.file_name().to_string_lossy().into_owned();
                out.push((fd_name, inode));
            }
        }
        if out.is_empty() {
            return Err(format!("pid {pid} has no open sockets in {fd_dir}"));
        }
        Ok(out)
    }

    fn unix_table(pid: u32) -> Result<BTreeMap<u64, UnixEntry>, String> {
        let path = format!("/proc/{pid}/net/unix");
        let raw = fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
        let mut map = BTreeMap::new();
        for line in raw.lines().skip(1) {
            let mut parts = line.split_whitespace();
            let (
                Some(_num),
                Some(_refc),
                Some(_proto),
                Some(flags),
                Some(kind),
                Some(st),
                Some(ino),
            ) = (
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
            )
            else {
                continue;
            };
            let Ok(inode) = ino.parse::<u64>() else {
                continue;
            };
            let bound = parts.collect::<Vec<_>>().join(" ");
            map.insert(
                inode,
                UnixEntry {
                    flags: u32::from_str_radix(flags, 16).unwrap_or(0),
                    sock_type: u32::from_str_radix(kind, 16).unwrap_or(0),
                    state: u32::from_str_radix(st, 16).unwrap_or(0),
                    path: bound,
                },
            );
        }
        Ok(map)
    }

    fn ip_table(pid: u32) -> BTreeMap<u64, &'static str> {
        let mut map = BTreeMap::new();
        for proto in ["tcp", "tcp6", "udp", "udp6", "raw", "raw6"] {
            let Ok(raw) = fs::read_to_string(format!("/proc/{pid}/net/{proto}")) else {
                continue;
            };
            for line in raw.lines().skip(1) {
                if let Some(ino) = line.split_whitespace().nth(9)
                    && let Ok(inode) = ino.parse::<u64>()
                    && inode != 0
                {
                    map.insert(inode, proto);
                }
            }
        }
        map
    }

    pub(super) fn audit_local_sockets(
        dir: &Path,
        store_pid: u32,
        sender_pids: &[u32],
    ) -> Result<(), String> {
        let canonical = fs::canonicalize(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let allowed_paths: BTreeSet<String> = components()
            .into_iter()
            .map(|c| {
                canonical
                    .join(format!("{c}.sock"))
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();

        // 1. Audit every sender process: must hold strictly its single local AF_UNIX stream socket.
        for &pid in sender_pids {
            let fds = socket_inodes(pid)?;
            let unix = unix_table(pid)?;
            let ip = ip_table(pid);
            for (fd, inode) in &fds {
                if let Some(proto) = ip.get(inode) {
                    return Err(format!(
                        "sender pid {pid} fd {fd} opened non-local {proto} socket inode {inode}"
                    ));
                }
                let Some(entry) = unix.get(inode) else {
                    return Err(format!(
                        "sender pid {pid} fd {fd} opened non-Unix socket inode {inode}"
                    ));
                };
                if entry.sock_type != 1 || entry.state != 3 || !entry.path.is_empty() {
                    return Err(format!(
                        "sender pid {pid} fd {fd} unexpected Unix socket: {entry:?}"
                    ));
                }
            }
            if fds.len() != 1 {
                return Err(format!(
                    "sender pid {pid} expected 1 local socket, found {}: {fds:?}",
                    fds.len()
                ));
            }
        }

        // 2. Audit the store process: only its 11 `<component>.sock` listeners, accepted peer
        //    streams on those paths, and tokio's single internal AF_UNIX signal pair.
        let store_fds = socket_inodes(store_pid)?;
        let unix = unix_table(store_pid)?;
        let ip = ip_table(store_pid);
        let mut listening = BTreeSet::new();
        let mut accepted = 0usize;
        let mut unnamed_inodes = BTreeSet::new();

        for (fd, inode) in &store_fds {
            if let Some(proto) = ip.get(inode) {
                return Err(format!(
                    "store pid {store_pid} fd {fd} opened non-local {proto} socket inode {inode}"
                ));
            }
            let Some(entry) = unix.get(inode) else {
                return Err(format!(
                    "store pid {store_pid} fd {fd} opened non-Unix socket inode {inode}"
                ));
            };
            if entry.sock_type != 1 {
                return Err(format!(
                    "store pid {store_pid} fd {fd} non-stream Unix socket: {entry:?}"
                ));
            }
            if entry.flags & 0x10000 != 0 {
                if !allowed_paths.contains(&entry.path) {
                    return Err(format!(
                        "store pid {store_pid} fd {fd} unexpected listener path {:?}",
                        entry.path
                    ));
                }
                listening.insert(entry.path.clone());
            } else if entry.state == 3 && !entry.path.is_empty() {
                if !allowed_paths.contains(&entry.path) {
                    return Err(format!(
                        "store pid {store_pid} fd {fd} unexpected accepted path {:?}",
                        entry.path
                    ));
                }
                accepted += 1;
            } else if entry.state == 3 && entry.path.is_empty() {
                unnamed_inodes.insert(*inode);
            } else {
                return Err(format!(
                    "store pid {store_pid} fd {fd} unexpected Unix socket state: {entry:?}"
                ));
            }
        }

        if listening != allowed_paths {
            return Err(format!(
                "store pid {store_pid} listeners {listening:?} != expected {allowed_paths:?}"
            ));
        }
        if accepted < sender_pids.len() {
            return Err(format!(
                "store pid {store_pid} accepted {accepted} streams, expected at least {}",
                sender_pids.len()
            ));
        }
        if !unnamed_inodes.is_empty() && unnamed_inodes.len() != 2 {
            return Err(format!(
                "store pid {store_pid} unexpected unnamed Unix stream inodes {unnamed_inodes:?}"
            ));
        }
        Ok(())
    }

    pub(super) fn finish_all(senders: Vec<LiveSender>) {
        for sender in senders {
            sender.stop();
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_store_and_the_senders_open_only_local_sockets_and_a_second_socket_fails() {
    if linux_sockets::maybe_run_held_sender() {
        return;
    }

    let (_home, dir) = home();
    let mut store = start(&dir);
    assert_eq!(store.line(), "ready");

    let mut senders = vec![
        linux_sockets::spawn_rust_sender(&dir, "web"),
        linux_sockets::spawn_rust_sender(&dir, "launcher"),
    ];
    if let Some(py_sender) = linux_sockets::maybe_spawn_python_sender(&dir) {
        senders.push(py_sender);
    }

    // Wait until every sender's OTLP span has reached the store over its Unix socket and been stored.
    let mut stored_records = 0usize;
    while stored_records < senders.len() {
        let line = store.line();
        stored_records += decode_line(line.as_bytes()).unwrap().len();
    }

    let sender_pids: Vec<u32> = senders.iter().map(|s| s.child.id()).collect();
    assert_eq!(
        linux_sockets::audit_local_sockets(&dir, store.child.id(), &sender_pids),
        Ok(())
    );

    // Deliberate second sockets (UDP 127.0.0.1:0, TCP 127.0.0.1:0, and a second Unix listener)
    // must each make the run-time socket check fail immediately.
    for (spec, needle) in [
        ("web+udp", "udp"),
        ("web+tcp", "tcp"),
        ("web+unix", "unexpected Unix socket"),
    ] {
        let bad = linux_sockets::spawn_rust_sender(&dir, spec);
        let mut seen = 0usize;
        while seen < 1 {
            let line = store.line();
            seen += decode_line(line.as_bytes()).unwrap().len();
        }
        let mut pids = sender_pids.clone();
        pids.push(bad.child.id());
        let err = linux_sockets::audit_local_sockets(&dir, store.child.id(), &pids)
            .expect_err("deliberate second socket must fail the socket audit");
        assert!(
            err.contains(needle),
            "expected {needle:?} in failure for {spec}, got: {err}"
        );
        linux_sockets::finish_all(vec![bad]);
    }

    linux_sockets::finish_all(senders);
    assert_eq!(store.stop(), (Some(0), String::new()));
}

fn run_monitor_traces(home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ragon-node-monitor"))
        .arg("traces")
        .args(args)
        .env("HOME", home)
        .env_remove("XDG_STATE_HOME")
        .output()
        .unwrap()
}

fn snapshot_tree(root: &Path) -> Vec<(String, u64)> {
    let mut entries = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(current) = dirs.pop() {
        for entry in fs::read_dir(&current).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            assert!(
                !rel.ends_with(".sock") && rel != "writer.lock",
                "unexpected socket or lock file in telemetry tree: {rel}"
            );
            if meta.is_dir() {
                dirs.push(path);
            } else {
                entries.push((rel, meta.len()));
            }
        }
    }
    entries.sort();
    entries
}

fn set_tree_readonly(root: &Path, readonly: bool) {
    let (dir_mode, file_mode) = if readonly {
        (0o500, 0o400)
    } else {
        (0o700, 0o600)
    };
    if !readonly {
        fs::set_permissions(root, fs::Permissions::from_mode(dir_mode)).unwrap();
    }
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if fs::symlink_metadata(&path).unwrap().is_dir() {
            set_tree_readonly(&path, readonly);
        } else {
            fs::set_permissions(&path, fs::Permissions::from_mode(file_mode)).unwrap();
        }
    }
    if readonly {
        fs::set_permissions(root, fs::Permissions::from_mode(dir_mode)).unwrap();
    }
}

#[test]
fn the_monitor_query_command_reads_a_rotated_set_a_half_written_last_line_and_0912_files() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join(".local/state/dreamference/logs/telemetry");
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let old1_ms = now_ms - 120_000;
    let old2_ms = now_ms - 60_000;

    let web_submit = Operation::registered("web", "web.submit").unwrap();
    let web_turn = Operation::registered("web", "web.turn").unwrap();
    let gate_route = Operation::registered("gate", "gate.route").unwrap();
    let engine_req = Operation::registered("engine", "engine.request").unwrap();

    // 1. 0.9.12 `traces/<ms>-<number>.jsonl` segments and `counters.json`, with a half-written
    //    last line in segment 2 and a root span whose child span + first-word event land in
    //    rotated 0.9.13 `otlp/` segments. No socket or store daemon is started.
    let old_only = TraceContext::root().unwrap();
    let split_root = TraceContext::root().unwrap();
    let split_child = split_root.child().unwrap();
    let old_second = TraceContext::root().unwrap();
    let old_torn = TraceContext::root().unwrap();

    let rec_old_only = Record::span(
        web_turn,
        &old_only,
        None,
        old1_ms * 1_000_000,
        12_000_000,
        Outcome::Ok,
    );
    let rec_split_root = Record::span(
        web_submit,
        &split_root,
        None,
        (old1_ms + 100) * 1_000_000,
        90_000_000,
        Outcome::Ok,
    );
    let rec_old_second = Record::span(
        gate_route,
        &old_second,
        None,
        old2_ms * 1_000_000,
        20_000_000,
        Outcome::Ok,
    );
    let rec_old_torn = Record::span(
        web_turn,
        &old_torn,
        None,
        (old2_ms + 50) * 1_000_000,
        10_000_000,
        Outcome::Ok,
    )
    .to_json();

    let traces_dir = dir.join("traces");
    fs::create_dir_all(&traces_dir).unwrap();
    fs::write(
        traces_dir.join(format!("{old1_ms:013}-000001.jsonl")),
        format!("{}\n{}\n", rec_old_only.to_json(), rec_split_root.to_json()),
    )
    .unwrap();
    fs::write(
        traces_dir.join(format!("{old2_ms:013}-000002.jsonl")),
        format!(
            "{}\n{}",
            rec_old_second.to_json(),
            &rec_old_torn[..rec_old_torn.len() / 2]
        ),
    )
    .unwrap();
    fs::write(
        dir.join(COUNTERS_FILE),
        format!(
            "{}\n",
            json!({
                "schema_version": 1,
                "written": 3,
                "dropped": { "queue_full": 2 },
                "reported": []
            })
        ),
    )
    .unwrap();

    // 2. Rotated 0.9.13 `otlp/traces-*` and `otlp/logs-*` segment set written directly on disk
    //    (continuing numbering at `000003..`), followed by half-written last lines on both
    //    newest OTLP signal segments.
    let otlp_first = TraceContext::root().unwrap();
    let otlp_second = TraceContext::root().unwrap();
    let torn_otlp = TraceContext::root().unwrap();
    let one_max = s_line_len(&web_submit) + 1;
    let rot_limits = Limits {
        segment_bytes: one_max + 16,
        ..Limits::default()
    };
    let mut writer = FileWriter::open(&dir, rot_limits, now_ms - 5_000).unwrap();
    assert_eq!(
        writer
            .write(
                &Batch {
                    records: vec![
                        Record::span(
                            gate_route,
                            &split_child,
                            Some(&split_root),
                            (now_ms - 5_000) * 1_000_000,
                            40_000_000,
                            Outcome::Ok,
                        ),
                        Record::event(web_submit, Severity::Info, (now_ms - 4_900) * 1_000_000)
                            .in_span(&split_root)
                            .duration_ns(15_000_000),
                    ],
                },
                now_ms - 5_000,
            )
            .len(),
        2
    );
    assert_eq!(
        writer
            .write(
                &Batch {
                    records: vec![
                        Record::span(
                            web_submit,
                            &otlp_first,
                            None,
                            (now_ms - 4_000) * 1_000_000,
                            30_000_000,
                            Outcome::Ok,
                        ),
                        Record::event(gate_route, Severity::Warn, (now_ms - 3_900) * 1_000_000)
                            .in_span(&otlp_first)
                            .duration_ns(1_000),
                    ],
                },
                now_ms - 4_000,
            )
            .len(),
        2
    );
    assert_eq!(
        writer
            .write(
                &Batch {
                    records: vec![
                        Record::span(
                            web_submit,
                            &otlp_second,
                            None,
                            (now_ms - 3_000) * 1_000_000,
                            50_000_000,
                            Outcome::Timeout,
                        ),
                        Record::event(web_submit, Severity::Info, (now_ms - 2_900) * 1_000_000)
                            .in_span(&otlp_second)
                            .duration_ns(22_000_000),
                    ],
                },
                now_ms - 3_000,
            )
            .len(),
        2
    );
    writer.close().unwrap();
    let _ = fs::remove_file(dir.join("writer.lock"));

    let mut otlp_traces: Vec<PathBuf> = Vec::new();
    let mut otlp_logs: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(dir.join("otlp")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        if name.starts_with("traces-") {
            otlp_traces.push(path);
        } else if name.starts_with("logs-") {
            otlp_logs.push(path);
        }
    }
    otlp_traces.sort();
    otlp_logs.sort();
    assert!(
        otlp_traces.len() >= 3 && otlp_logs.len() >= 3,
        "expected rotated OTLP trace and log segments, got traces={otlp_traces:?} logs={otlp_logs:?}"
    );

    let torn_span_line = encode_batch(&[Record::span(
        engine_req,
        &torn_otlp,
        None,
        (now_ms - 2_000) * 1_000_000,
        10_000,
        Outcome::Ok,
    )])
    .0
    .unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(otlp_traces.last().unwrap())
        .unwrap()
        .write_all(&torn_span_line.as_bytes()[..torn_span_line.len() / 2])
        .unwrap();

    let torn_log_line =
        encode_batch(&[
            Record::event(web_submit, Severity::Info, (now_ms - 2_000) * 1_000_000)
                .in_span(&otlp_first)
                .duration_ns(999_000_000),
        ])
        .1
        .unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(otlp_logs.last().unwrap())
        .unwrap()
        .write_all(&torn_log_line.as_bytes()[..torn_log_line.len() / 2])
        .unwrap();

    let before = snapshot_tree(&dir);
    set_tree_readonly(&dir, true);

    // 3. Query exclusively through `ragon-node-monitor traces` (both default HOME resolution
    //    and explicit `--dir`), with the tree read-only and zero sockets anywhere.
    let default_out = run_monitor_traces(home.path(), &["--days", "1"]);
    assert!(
        default_out.status.success(),
        "ragon-node-monitor traces failed: status={} stderr={}",
        default_out.status,
        String::from_utf8_lossy(&default_out.stderr)
    );
    assert!(default_out.stderr.is_empty());
    let default_overview: Value = serde_json::from_slice(&default_out.stdout).unwrap();

    let dir_str = dir.to_str().unwrap();
    let dir_out = run_monitor_traces(home.path(), &["--days", "1", "--dir", dir_str]);
    assert!(dir_out.status.success());
    let overview: Value = serde_json::from_slice(&dir_out.stdout).unwrap();
    assert_eq!(default_overview["total"], overview["total"]);
    assert_eq!(default_overview["traces"], overview["traces"]);

    assert_eq!(overview["total"], 5);
    assert_eq!(overview["written"], 9);
    assert_eq!(overview["dropped"]["queue_full"], 2);
    assert!(
        !overview["charts"]["ragon.client.first_word"]["points"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        !overview["charts"]["ragon.queue.wait"]["points"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        !overview["charts"]["ragon.operation.errors"]["points"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let listed = overview["traces"].as_array().unwrap();
    let find_listed = |id: &str| listed.iter().find(|item| item["id"] == id);
    for present in [
        &old_only,
        &old_second,
        &split_root,
        &otlp_first,
        &otlp_second,
    ] {
        assert!(
            find_listed(&present.trace_id()).is_some(),
            "monitor overview missing trace {}",
            present.trace_id()
        );
        let one = run_monitor_traces(
            home.path(),
            &["--trace", &present.trace_id(), "--dir", dir_str],
        );
        assert!(
            one.status.success(),
            "monitor --trace failed for {}: {}",
            present.trace_id(),
            String::from_utf8_lossy(&one.stderr)
        );
        let doc: Value = serde_json::from_slice(&one.stdout).unwrap();
        assert_eq!(doc["id"], present.trace_id());
    }
    for cut in [&old_torn, &torn_otlp] {
        assert!(
            find_listed(&cut.trace_id()).is_none(),
            "half-written trace must be skipped in overview: {}",
            cut.trace_id()
        );
        let one = run_monitor_traces(home.path(), &["--trace", &cut.trace_id(), "--dir", dir_str]);
        assert_eq!(one.status.code(), Some(1));
        assert!(one.stdout.is_empty());
    }

    let split_out = run_monitor_traces(
        home.path(),
        &["--trace", &split_root.trace_id(), "--dir", dir_str],
    );
    let joined: Value = serde_json::from_slice(&split_out.stdout).unwrap();
    assert_eq!(joined["total"], 2);
    assert_eq!(joined["spans"].as_array().unwrap().len(), 2);
    assert_eq!(joined["first_word_ns"], 15_000_000);
    assert_eq!(joined["queue_wait_ns"], 40_000_000);

    let first_out = run_monitor_traces(
        home.path(),
        &["--trace", &otlp_first.trace_id(), "--dir", dir_str],
    );
    let first_doc: Value = serde_json::from_slice(&first_out.stdout).unwrap();
    assert_eq!(first_doc["first_word_ns"], Value::Null);

    let second_out = run_monitor_traces(
        home.path(),
        &["--trace", &otlp_second.trace_id(), "--dir", dir_str],
    );
    let second_doc: Value = serde_json::from_slice(&second_out.stdout).unwrap();
    assert_eq!(second_doc["first_word_ns"], 22_000_000);
    assert_eq!(find_listed(&otlp_second.trace_id()).unwrap()["errors"], 1);

    set_tree_readonly(&dir, false);
    assert_eq!(snapshot_tree(&dir), before);

    // 4. Size-rotated and partially evicted OTLP set queried via `ragon-node-monitor traces`.
    let rotated_dir = home.path().join("rotated-monitor");
    fs::create_dir_all(&rotated_dir).unwrap();
    let sample_ctx = TraceContext::root().unwrap();
    let sample_ts = (now_ms - 1_000) * 1_000_000;
    let (s_line, e_line) = encode_batch(&[
        Record::span(
            web_submit,
            &sample_ctx,
            None,
            sample_ts,
            10_000_000,
            Outcome::Ok,
        ),
        Record::event(web_submit, Severity::Info, sample_ts + 100)
            .in_span(&sample_ctx)
            .duration_ns(9_000_000),
    ]);
    let pair_bytes = (s_line.unwrap().len() + e_line.unwrap().len() + 2) as u64;
    let evict_limits = Limits {
        segment_bytes: one_max + 16,
        trace_bytes: 3 * pair_bytes + 32,
        ..Limits::default()
    };
    let mut rot_writer = FileWriter::open(&rotated_dir, evict_limits, now_ms - 1_000).unwrap();
    let mut rotated_ids = Vec::new();
    for step in 0..5u64 {
        let ctx = TraceContext::root().unwrap();
        rotated_ids.push(ctx.trace_id());
        let ts_ns = (now_ms - 1_000 + step) * 1_000_000;
        let span = Record::span(web_submit, &ctx, None, ts_ns, 10_000_000, Outcome::Ok);
        let ev = Record::event(web_submit, Severity::Info, ts_ns + 100)
            .in_span(&ctx)
            .duration_ns((step + 1) * 1_000_000);
        assert_eq!(
            rot_writer
                .write(
                    &Batch {
                        records: vec![span, ev]
                    },
                    now_ms - 1_000 + step,
                )
                .len(),
            2
        );
    }
    rot_writer.close().unwrap();
    let _ = fs::remove_file(rotated_dir.join("writer.lock"));

    let rot_str = rotated_dir.to_str().unwrap();
    let rot_out = run_monitor_traces(home.path(), &["--days", "1", "--dir", rot_str]);
    assert!(rot_out.status.success());
    let rot_overview: Value = serde_json::from_slice(&rot_out.stdout).unwrap();
    assert_eq!(rot_overview["total"], 3);
    assert!(rot_overview["dropped"]["storage_evicted"].as_u64().unwrap() >= 4);
    for evicted in &rotated_ids[..2] {
        let miss = run_monitor_traces(home.path(), &["--trace", evicted, "--dir", rot_str]);
        assert_eq!(miss.status.code(), Some(1));
    }
    for (idx, kept) in rotated_ids[2..].iter().enumerate() {
        let hit = run_monitor_traces(home.path(), &["--trace", kept, "--dir", rot_str]);
        assert!(hit.status.success());
        let doc: Value = serde_json::from_slice(&hit.stdout).unwrap();
        assert_eq!(doc["first_word_ns"], (idx as u64 + 3) * 1_000_000);
    }

    // 5. Missing store directory returns an empty overview (exit 0); invalid flags exit 2.
    let missing_dir = home.path().join("missing-telemetry");
    let missing_out = run_monitor_traces(home.path(), &["--dir", missing_dir.to_str().unwrap()]);
    assert!(missing_out.status.success());
    let missing_doc: Value = serde_json::from_slice(&missing_out.stdout).unwrap();
    assert_eq!(missing_doc["total"], 0);
    assert_eq!(missing_doc["traces"], json!([]));

    let valid_id = old_only.trace_id();
    for bad in [
        &["--days", "0"][..],
        &["--days", "15"][..],
        &["--trace", "not-a-trace-id"][..],
        &["--days", "1", "--trace", &valid_id][..],
        &["--unknown"][..],
    ] {
        assert_eq!(run_monitor_traces(home.path(), bad).status.code(), Some(2));
    }
}
