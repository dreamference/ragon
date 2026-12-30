//! Contract tests for `FileWriter` (plan part C, tracker #4850): OTLP JSON-lines segments under
//! `otlp/`, rotation by size and age, 64 MiB / 256 MiB budgets across new and legacy files,
//! record-accurate removal counts, `counters.json` lifecycle, torn lines, failed writes,
//! content-free sentinel enforcement, and no deletion during `open`.

use ragon_log::telemetry::otlp::{Message, decode, decode_line, encode, encode_batch};
use ragon_log::telemetry::{
    COUNTERS_FILE, Drops, ErrorKind, Limits, Operation, Outcome, Record, Severity, TraceContext,
    reason, view,
};
use ragon_telemetry_store::{Batch, FileWriter};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const DAY_MS: u64 = 86_400_000;
const T0: u64 = 1_800_000_000_000;
const CHILD_TIMEOUT: Duration = Duration::from_secs(15);
const WORDS: [&str; 3] = ["marigold", "maple", "sequoia"];

fn op(component: &str, name: &str) -> Operation {
    Operation::registered(component, name).unwrap()
}

fn make_span(component: &str, name: &str, ts_ns: u64) -> (String, Record) {
    let ctx = TraceContext::root().unwrap();
    let rec = Record::span(op(component, name), &ctx, None, ts_ns, 25_000_000, Outcome::Ok);
    (ctx.trace_id(), rec)
}

fn make_event(component: &str, name: &str, ts_ns: u64, severity: Severity) -> Record {
    Record::event(op(component, name), severity, ts_ns)
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct OtlpSegment {
    signal: String,
    number: u64,
    first_ms: u64,
    path: PathBuf,
    bytes: u64,
}

fn parse_otlp_name(name: &str) -> Option<(String, u64, u64)> {
    let stem = name.strip_suffix(".jsonl")?;
    let (signal, rest) = stem.split_once('-')?;
    if signal != "traces" && signal != "logs" {
        return None;
    }
    let (first_ms, number) = rest.split_once('-')?;
    Some((signal.to_owned(), first_ms.parse().ok()?, number.parse().ok()?))
}

fn otlp_segments(dir: &Path) -> Vec<OtlpSegment> {
    let otlp = dir.join("otlp");
    if !otlp.exists() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(&otlp).unwrap() {
        let entry = entry.unwrap();
        let meta = entry.metadata().unwrap();
        if !meta.is_file() {
            continue;
        }
        let name = entry.file_name().into_string().unwrap();
        let (signal, first_ms, number) = parse_otlp_name(&name)
            .unwrap_or_else(|| panic!("unexpected file name in otlp/: {name}"));
        out.push(OtlpSegment {
            signal,
            number,
            first_ms,
            path: entry.path(),
            bytes: meta.len(),
        });
    }
    out.sort();
    out
}

fn segments_for(all: &[OtlpSegment], signal: &str) -> Vec<OtlpSegment> {
    all.iter().filter(|s| s.signal == signal).cloned().collect()
}

fn record_bytes_on_disk(dir: &Path) -> u64 {
    let mut total = 0u64;
    for sub in ["otlp", "traces"] {
        let folder = dir.join(sub);
        if let Ok(entries) = fs::read_dir(folder) {
            for entry in entries.flatten() {
                if let Ok(meta) = entry.metadata()
                    && meta.is_file()
                {
                    total += meta.len();
                }
            }
        }
    }
    total
}

fn tree_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(m) if m.is_dir() => tree_bytes(&entry.path()),
            Ok(m) if m.is_file() => m.len(),
            _ => 0,
        })
        .sum()
}

fn counters_json(dir: &Path) -> Value {
    let raw = fs::read_to_string(dir.join(COUNTERS_FILE)).unwrap();
    serde_json::from_str(&raw).unwrap()
}

fn store_dir() -> (tempfile::TempDir, PathBuf) {
    let logs = tempfile::tempdir().unwrap();
    let dir = logs.path().join("telemetry");
    fs::create_dir_all(&dir).unwrap();
    (logs, dir)
}

fn write_legacy_segment(dir: &Path, first_ms: u64, number: u64, records: &[Record]) -> PathBuf {
    let traces = dir.join("traces");
    fs::create_dir_all(&traces).unwrap();
    let path = traces.join(format!("{first_ms:013}-{number:06}.jsonl"));
    let body: String = records.iter().map(|r| format!("{}\n", r.to_json())).collect();
    fs::write(&path, body).unwrap();
    path
}

fn write_otlp_segment(
    dir: &Path,
    signal: &str,
    first_ms: u64,
    number: u64,
    lines: &[String],
) -> PathBuf {
    let otlp = dir.join("otlp");
    fs::create_dir_all(&otlp).unwrap();
    let path = otlp.join(format!("{signal}-{first_ms:013}-{number:06}.jsonl"));
    let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
    fs::write(&path, body).unwrap();
    path
}

fn run_self_with_env(test_name: &str, env_key: &str, env_val: &Path) -> (ExitStatus, String, String) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test_name, "--quiet", "--nocapture"])
        .env(env_key, env_val)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out_pipe = child.stdout.take().unwrap();
    let mut err_pipe = child.stderr.take().unwrap();
    let out_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = out_pipe.read_to_string(&mut buf);
        buf
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = err_pipe.read_to_string(&mut buf);
        buf
    });
    let deadline = Instant::now() + CHILD_TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "child {test_name} timed out after {CHILD_TIMEOUT:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    (status, out_handle.join().unwrap(), err_handle.join().unwrap())
}

fn sentinels() -> Vec<String> {
    let vectors: Value =
        serde_json::from_str(include_str!("../../vectors/logging/telemetry-v1.json")).unwrap();
    vectors["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["input"].as_str().unwrap().to_owned())
        .collect()
}

fn forms(text: &str) -> Vec<String> {
    let hex_bytes: String = text.bytes().map(|b| format!("{b:02x}")).collect();
    let pct_bytes: String = text.bytes().map(|b| format!("%{b:02x}")).collect();
    let uni: String = text.chars().map(|c| format!("\\u{:04x}", c as u32)).collect();
    vec![
        text.to_owned(),
        json!({ "text": text }).to_string(),
        ragon_log::quote(text),
        uni,
        hex_bytes,
        pct_bytes,
        text.to_uppercase(),
    ]
}

fn leaks(text: &str) -> Vec<&'static str> {
    let lower = text.to_lowercase();
    let held = |word: &str| {
        forms(word)
            .iter()
            .any(|form| lower.contains(&form.to_lowercase()))
    };
    WORDS.into_iter().filter(|word| held(word)).collect()
}

fn all_files(dir: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(all_files(&path));
        } else if path.is_file() {
            let bytes = fs::read(&path).unwrap();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            out.push((name, String::from_utf8_lossy(&bytes).into_owned()));
        }
    }
    out.sort();
    out
}

/// Scope 1 (and Plan §3 cost measurement): a mixed batch gives one line in a traces file and one
/// in a logs file; every line is one top-level object; each file holds one signal; mode 0600.
#[test]
fn a_mixed_batch_writes_one_object_line_per_signal_in_private_files() {
    let (_logs, dir) = store_dir();
    let root = TraceContext::root().unwrap();
    let child = root.child().unwrap();
    let span1 = Record::span(
        op("web", "web.submit"),
        &root,
        None,
        T0 * 1_000_000,
        45_000_000,
        Outcome::Ok,
    )
    .bytes(512)
    .count(1)
    .exportable(true);
    let span2 = Record::span(
        op("gate", "gate.forward"),
        &child,
        Some(&root),
        T0 * 1_000_000 + 1_000,
        20_000_000,
        Outcome::Error,
    )
    .error_kind(ErrorKind::UpstreamError)
    .attempt(2);
    let ev1 = Record::event(op("web", "web.submit"), Severity::Info, T0 * 1_000_000 + 500)
        .in_span(&root)
        .duration_ns(12_000_000)
        .exportable(true);
    let ev2 = Record::event(
        op("launcher", "telemetry.write"),
        Severity::Warn,
        T0 * 1_000_000 + 900,
    )
    .outcome(Outcome::Error)
    .error_kind(ErrorKind::ResourceExhausted)
    .count(3);

    let mixed = Batch {
        records: vec![span1.clone(), ev1.clone(), span2.clone(), ev2.clone()],
    };
    let mut writer = FileWriter::open(&dir, Limits::default(), T0).unwrap();
    let stored = writer.write(&mixed, T0);
    assert_eq!(stored.len(), 2, "one stored line for spans and one for events");
    assert!(stored.iter().all(|line| !line.contains('\n')));

    // Single-signal batches touch only their own signal's file.
    let extra_span = make_span("engine", "engine.request", (T0 + 10) * 1_000_000).1;
    let only_spans = writer.write(
        &Batch {
            records: vec![extra_span.clone()],
        },
        T0 + 10,
    );
    assert_eq!(only_spans.len(), 1);

    let extra_event = make_event("admin", "admin.command", (T0 + 20) * 1_000_000, Severity::Info);
    let only_events = writer.write(
        &Batch {
            records: vec![extra_event.clone()],
        },
        T0 + 20,
    );
    assert_eq!(only_events.len(), 1);
    writer.close().unwrap();

    let found = otlp_segments(&dir);
    let trace_files = segments_for(&found, "traces");
    let log_files = segments_for(&found, "logs");
    assert_eq!(trace_files.len(), 1);
    assert_eq!(log_files.len(), 1);
    assert_eq!(trace_files[0].first_ms, T0);
    assert_eq!(log_files[0].first_ms, T0);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for seg in [&trace_files[0], &log_files[0]] {
            let mode = fs::metadata(&seg.path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "segment {:?} must have mode 0600", seg.path);
        }
    }

    let trace_raw = fs::read_to_string(&trace_files[0].path).unwrap();
    assert!(trace_raw.ends_with('\n'));
    let trace_lines: Vec<&str> = trace_raw.lines().collect();
    assert_eq!(trace_lines.len(), 2);
    for line in &trace_lines {
        let obj: Value = serde_json::from_str(line).unwrap();
        assert!(obj.is_object(), "each line must be one top-level JSON object");
        assert!(obj.get("resourceSpans").is_some(), "traces file must hold TracesData");
        assert!(obj.get("resourceLogs").is_none(), "traces file must not hold LogsData");
        assert!(obj.get("resourceMetrics").is_none(), "traces file must not hold MetricsData");
    }
    // The encoder groups a line by component, in the order of their names; within one the order is the batch's.
    assert_eq!(
        decode_line(trace_lines[0].as_bytes()),
        Some(vec![span2.clone(), span1.clone()])
    );
    assert_eq!(decode_line(trace_lines[1].as_bytes()), Some(vec![extra_span]));

    let log_raw = fs::read_to_string(&log_files[0].path).unwrap();
    assert!(log_raw.ends_with('\n'));
    let log_lines: Vec<&str> = log_raw.lines().collect();
    assert_eq!(log_lines.len(), 2);
    for line in &log_lines {
        let obj: Value = serde_json::from_str(line).unwrap();
        assert!(obj.is_object(), "each line must be one top-level JSON object");
        assert!(obj.get("resourceLogs").is_some(), "logs file must hold LogsData");
        assert!(obj.get("resourceSpans").is_none(), "logs file must not hold TracesData");
        assert!(obj.get("resourceMetrics").is_none(), "logs file must not hold MetricsData");
    }
    assert_eq!(
        decode_line(log_lines[0].as_bytes()),
        Some(vec![ev2, ev1])
    );
    assert_eq!(decode_line(log_lines[1].as_bytes()), Some(vec![extra_event]));
    assert!(stored.contains(&trace_lines[0].to_owned()));
    assert!(stored.contains(&log_lines[0].to_owned()));
    assert_eq!(counters_json(&dir)["written"], 6);

    // Plan §3: measure bytes per record alone vs in a 64-record batch and report 64 MiB share.
    let (_m_logs1, dir_single) = store_dir();
    let (_m_logs2, dir_batched) = store_dir();
    let sample: Vec<Record> = (0..64)
        .map(|i| make_span("web", "web.turn", (T0 + i) * 1_000_000).1)
        .collect();
    let mut w_single = FileWriter::open(&dir_single, Limits::default(), T0).unwrap();
    for rec in &sample {
        w_single.write(
            &Batch {
                records: vec![rec.clone()],
            },
            T0,
        );
    }
    w_single.close().unwrap();
    let mut w_batched = FileWriter::open(&dir_batched, Limits::default(), T0).unwrap();
    w_batched.write(
        &Batch {
            records: sample.clone(),
        },
        T0,
    );
    w_batched.close().unwrap();
    let single_bpr = record_bytes_on_disk(&dir_single) / 64;
    let batched_bpr = record_bytes_on_disk(&dir_batched) / 64;
    assert!(
        batched_bpr < single_bpr,
        "batching must share the OTLP envelope ({batched_bpr} vs {single_bpr} B/record)"
    );
    let capacity_64mib = (64 * 1024 * 1024) / batched_bpr.max(1);
    println!(
        "otlp bytes/record: single={single_bpr}, batch64={batched_bpr}, 64MiB_records={capacity_64mib}"
    );
}

/// Scope 2: segments close at the size and age limit; numbers never repeat after a restart.
#[test]
fn segments_close_at_the_size_and_age_limits_and_numbers_never_repeat() {
    // 1. Size limit: two batch lines fit in one segment, the third opens a new segment.
    let (_logs, dir_size) = store_dir();
    let two_spans = vec![
        make_span("web", "web.turn", T0 * 1_000_000).1,
        make_span("gate", "gate.route", T0 * 1_000_000 + 1).1,
    ];
    let two_events = vec![
        make_event("web", "web.submit", T0 * 1_000_000, Severity::Info),
        make_event("admin", "admin.command", T0 * 1_000_000 + 1, Severity::Info),
    ];
    let (span_line, event_line) = encode_batch(&[
        two_spans[0].clone(),
        two_spans[1].clone(),
        two_events[0].clone(),
        two_events[1].clone(),
    ]);
    let line_bytes = span_line.unwrap().len().max(event_line.unwrap().len()) as u64 + 1;
    let min_line = encode_batch(&two_spans)
        .0
        .unwrap()
        .len()
        .min(encode_batch(&two_events).1.unwrap().len()) as u64
        + 1;
    assert!(
        2 * line_bytes + 16 < 3 * min_line,
        "2 max lines must fit while 3 min lines exceed segment_bytes"
    );
    let size_limits = Limits {
        segment_bytes: 2 * line_bytes + 16,
        ..Limits::default()
    };
    let mut writer = FileWriter::open(&dir_size, size_limits, T0).unwrap();
    let mixed = Batch {
        records: vec![
            two_spans[0].clone(),
            two_spans[1].clone(),
            two_events[0].clone(),
            two_events[1].clone(),
        ],
    };
    writer.write(&mixed, T0);
    writer.write(&mixed, T0 + 1);
    assert_eq!(segments_for(&otlp_segments(&dir_size), "traces").len(), 1);
    assert_eq!(segments_for(&otlp_segments(&dir_size), "logs").len(), 1);

    writer.write(&mixed, T0 + 2);
    writer.close().unwrap();

    let all_size = otlp_segments(&dir_size);
    for signal in ["traces", "logs"] {
        let segs = segments_for(&all_size, signal);
        assert_eq!(segs.len(), 2, "{signal} must rotate on the third batch");
        assert!(segs[0].bytes <= size_limits.segment_bytes);
        assert!(segs[0].number < segs[1].number);
        assert_eq!(
            fs::read_to_string(&segs[0].path).unwrap().lines().count(),
            2
        );
        assert_eq!(
            fs::read_to_string(&segs[1].path).unwrap().lines().count(),
            1
        );
    }

    // 2. Age limit: one millisecond before segment_age stays open; at segment_age closes and opens new.
    let (_logs2, dir_age) = store_dir();
    let age_limits = Limits {
        segment_age: Duration::from_secs(86_400),
        ..Limits::default()
    };
    let one_span = Batch {
        records: vec![make_span("web", "web.turn", T0 * 1_000_000).1],
    };
    let mut writer = FileWriter::open(&dir_age, age_limits, T0).unwrap();
    writer.write(&one_span, T0);
    writer.write(&one_span, T0 + DAY_MS - 1);
    assert_eq!(segments_for(&otlp_segments(&dir_age), "traces").len(), 1);

    writer.write(&one_span, T0 + DAY_MS);
    writer.close().unwrap();
    let age_segs = segments_for(&otlp_segments(&dir_age), "traces");
    assert_eq!(age_segs.len(), 2);
    assert_eq!(age_segs[0].first_ms, T0);
    assert_eq!(age_segs[1].first_ms, T0 + DAY_MS);
    assert!(age_segs[0].number < age_segs[1].number);

    // 3. Numbers never repeat after a restart, even when earlier segments were evicted.
    let (_logs3, dir_restart) = store_dir();
    let one_bytes = encode_batch(&one_span.records).0.unwrap().len() as u64 + 1;
    let tight = Limits {
        segment_bytes: one_bytes + 8,
        trace_bytes: 2 * one_bytes + 16,
        ..Limits::default()
    };
    let mut w1 = FileWriter::open(&dir_restart, tight, T0).unwrap();
    w1.write(&one_span, T0);
    w1.write(&one_span, T0 + 1);
    w1.write(&one_span, T0 + 2); // evicts segment 1, leaving two higher-numbered segments
    w1.close().unwrap();

    let before_restart: Vec<u64> = segments_for(&otlp_segments(&dir_restart), "traces")
        .into_iter()
        .map(|s| s.number)
        .collect();
    assert_eq!(before_restart.len(), 2);
    let max_before = *before_restart.iter().max().unwrap();
    assert!(
        before_restart[0] > 1,
        "first segment should have been evicted: {before_restart:?}"
    );

    // Restart at the exact same clock value as the newest segment to catch timestamp/number collisions.
    let mut w2 = FileWriter::open(&dir_restart, tight, T0 + 2).unwrap();
    w2.write(&one_span, T0 + 2);
    w2.close().unwrap();

    let after_restart: Vec<u64> = segments_for(&otlp_segments(&dir_restart), "traces")
        .into_iter()
        .map(|s| s.number)
        .collect();
    let newest = *after_restart.iter().max().unwrap();
    assert!(
        newest > max_before,
        "segment number after restart ({newest}) must exceed previous max ({max_before})"
    );
}

/// Scope 3: budgets of 64 MiB and 256 MiB (using small Limits): room is made before the write,
/// expired first, then oldest, old `traces/*.jsonl` counted and removed by the same rule; what
/// does not fit is counted `storage_full`.
#[test]
fn budgets_make_room_expired_first_then_oldest_across_old_and_new_files_or_count_storage_full() {
    let (logs, dir) = store_dir();
    let now = 20 * DAY_MS;

    // Pre-existing closed segments (cutoff = 20d - 14d = 6d):
    // Expired: legacy traces at 5d (2 records), otlp logs at 6d (2 records).
    // Unexpired: legacy traces at 10d (2 records), otlp logs at 12d (2 records), otlp traces at 15d (2 records).
    let legacy_recs = |ts: u64| {
        vec![
            make_span("web", "web.turn", ts * 1_000_000).1,
            make_span("gate", "gate.route", ts * 1_000_000 + 1).1,
        ]
    };
    let otlp_event_line = |ts: u64| {
        let root = TraceContext::root().unwrap();
        let evs = vec![
            make_event("web", "web.submit", ts * 1_000_000, Severity::Info)
                .in_span(&root)
                .duration_ns(9_000_000)
                .bytes(128)
                .count(2),
            make_event("admin", "admin.command", ts * 1_000_000 + 1, Severity::Warn)
                .in_span(&root)
                .outcome(Outcome::Error)
                .error_kind(ErrorKind::Unavailable)
                .bytes(256)
                .count(4),
        ];
        encode_batch(&evs).1.unwrap()
    };
    let otlp_span_line = |ts: u64| {
        let spans = vec![
            make_span("web", "web.turn", ts * 1_000_000).1,
            make_span("engine", "engine.request", ts * 1_000_000 + 1).1,
        ];
        encode_batch(&spans).0.unwrap()
    };

    let p_exp_legacy = write_legacy_segment(&dir, 5 * DAY_MS, 1, &legacy_recs(5 * DAY_MS));
    let p_exp_otlp = write_otlp_segment(&dir, "logs", 6 * DAY_MS, 1, &[otlp_event_line(6 * DAY_MS)]);
    let p_old_legacy = write_legacy_segment(&dir, 10 * DAY_MS, 2, &legacy_recs(10 * DAY_MS));
    let p_mid_otlp =
        write_otlp_segment(&dir, "logs", 12 * DAY_MS, 2, &[otlp_event_line(12 * DAY_MS)]);
    let p_new_otlp =
        write_otlp_segment(&dir, "traces", 15 * DAY_MS, 3, &[otlp_span_line(15 * DAY_MS)]);

    let b_exp_legacy = fs::metadata(&p_exp_legacy).unwrap().len();
    let b_exp_otlp = fs::metadata(&p_exp_otlp).unwrap().len();
    let b_old_legacy = fs::metadata(&p_old_legacy).unwrap().len();
    let b_mid_otlp = fs::metadata(&p_mid_otlp).unwrap().len();
    let b_new_otlp = fs::metadata(&p_new_otlp).unwrap().len();

    let incoming = Batch {
        records: vec![
            make_span("web", "web.turn", now * 1_000_000).1,
            make_span("engine", "engine.request", now * 1_000_000 + 1).1,
        ],
    };
    let b_write = encode_batch(&incoming.records).0.unwrap().len() as u64 + 1;
    assert!(
        b_mid_otlp >= b_write && b_old_legacy > 32,
        "event segment ({b_mid_otlp}) must cover incoming span batch ({b_write})"
    );

    // Step 1: expired segments go first; removing both expired files makes exact room for `incoming`.
    let unexpired_bytes = b_old_legacy + b_mid_otlp + b_new_otlp;
    assert!(b_exp_legacy > 32 && b_exp_otlp > 32);
    let limits_step1 = Limits {
        trace_bytes: unexpired_bytes + b_write + 16,
        ..Limits::default()
    };
    let mut writer = FileWriter::open(&dir, limits_step1, now).unwrap();
    assert_eq!(writer.write(&incoming, now).len(), 1);
    assert!(record_bytes_on_disk(&dir) <= limits_step1.trace_bytes);
    writer.close().unwrap();

    assert!(!p_exp_legacy.exists(), "expired legacy traces/*.jsonl must be removed");
    assert!(!p_exp_otlp.exists(), "expired otlp/*.jsonl must be removed");
    assert!(p_old_legacy.exists(), "unexpired legacy file must survive when expired freed enough");
    assert!(p_mid_otlp.exists(), "unexpired otlp logs must survive");
    assert!(p_new_otlp.exists(), "unexpired otlp traces must survive");
    let c1 = counters_json(&dir);
    assert_eq!(c1["dropped"]["expired"], 4);
    assert!(c1["dropped"].get("storage_evicted").is_none());

    // Step 2: oldest unexpired goes first — legacy `traces/*.jsonl` at 10d before `otlp/` at 12d and 15d.
    let on_disk_now = record_bytes_on_disk(&dir);
    let limits_step2 = Limits {
        trace_bytes: (on_disk_now - b_old_legacy) + b_write + 16,
        segment_bytes: b_write + 8,
        ..Limits::default()
    };
    let mut writer = FileWriter::open(&dir, limits_step2, now + 10).unwrap();
    assert_eq!(writer.write(&incoming, now + 10).len(), 1);
    assert!(record_bytes_on_disk(&dir) <= limits_step2.trace_bytes);
    assert!(!p_old_legacy.exists(), "oldest segment (legacy traces/*.jsonl) must be evicted first");
    assert!(p_mid_otlp.exists(), "newer otlp logs at 12d must remain");
    assert!(p_new_otlp.exists(), "newer otlp traces at 15d must remain");
    writer.save_counters().unwrap();
    assert_eq!(counters_json(&dir)["dropped"]["storage_evicted"], 2);

    // One more write evicts `p_mid_otlp` (12d) next while keeping `p_new_otlp` (15d).
    assert_eq!(writer.write(&incoming, now + 20).len(), 1);
    assert!(record_bytes_on_disk(&dir) <= limits_step2.trace_bytes);
    assert!(!p_mid_otlp.exists(), "next oldest segment (otlp logs at 12d) must be evicted");
    assert!(p_new_otlp.exists(), "newest pre-existing segment (15d) must still survive");
    writer.close().unwrap();
    assert_eq!(counters_json(&dir)["dropped"]["storage_evicted"], 4);

    // Step 3: diagnostics_bytes (256 MiB rule) — sibling diagnostics files fill the parent folder;
    // closed segments are evicted trying to make room, and what still cannot fit is counted storage_full.
    let blocker = logs.path().join("gate.log");
    fs::write(&blocker, vec![b'x'; 32_768]).unwrap();
    let non_records = tree_bytes(logs.path()) - record_bytes_on_disk(&dir);
    let three_spans = Batch {
        records: vec![
            make_span("web", "web.turn", (now + 90_000) * 1_000_000).1,
            make_span("web", "web.turn", (now + 90_000) * 1_000_000 + 1).1,
            make_span("web", "web.turn", (now + 90_000) * 1_000_000 + 2).1,
        ],
    };
    let limits_diag_full = Limits {
        trace_bytes: 1024 * 1024,
        diagnostics_bytes: non_records + 64,
        ..Limits::default()
    };
    let written_before = counters_json(&dir)["written"].as_u64().unwrap();
    let mut writer = FileWriter::open(&dir, limits_diag_full, now + 90_000).unwrap();
    let stored = writer.write(&three_spans, now + 90_000);
    assert!(stored.is_empty(), "batch exceeding diagnostics budget must be dropped");
    assert!(tree_bytes(logs.path()) <= limits_diag_full.diagnostics_bytes);
    assert_eq!(record_bytes_on_disk(&dir), 0, "closed segments were evicted trying to make room");

    // Removing the sibling diagnostics file and advancing >= 60 s lets writes succeed again.
    fs::remove_file(&blocker).unwrap();
    let one_more = Batch {
        records: vec![make_span("web", "web.turn", (now + 180_000) * 1_000_000).1],
    };
    assert_eq!(writer.write(&one_more, now + 180_000).len(), 1);
    writer.close().unwrap();

    let c3 = counters_json(&dir);
    assert_eq!(c3["dropped"]["storage_full"], 3);
    assert_eq!(c3["written"], written_before + 1);
}

/// Scope 4: counting on removal equals the number of RECORDS, not lines.
#[test]
fn removal_counts_records_in_batched_lines_not_newlines() {
    let (_logs, dir) = store_dir();
    let t1 = DAY_MS;
    let t2 = 3 * DAY_MS;

    let spans_3: Vec<Record> = (0..3)
        .map(|i| make_span("web", "web.turn", (t1 + i) * 1_000_000).1)
        .collect();
    let spans_4: Vec<Record> = (0..4)
        .map(|i| make_span("gate", "gate.route", (t1 + 10 + i) * 1_000_000).1)
        .collect();
    let events_5: Vec<Record> = (0..5)
        .map(|i| make_event("web", "web.submit", (t1 + i) * 1_000_000, Severity::Info))
        .collect();
    let spans_6: Vec<Record> = (0..6)
        .map(|i| make_span("engine", "engine.request", (t2 + i) * 1_000_000).1)
        .collect();

    let mut writer = FileWriter::open(&dir, Limits::default(), t1).unwrap();
    // Segment set at t1: 2 lines in traces (3 + 4 = 7 records), 1 line in logs (5 records).
    writer.write(
        &Batch {
            records: [spans_3.as_slice(), events_5.as_slice()].concat(),
        },
        t1,
    );
    writer.write(&Batch { records: spans_4 }, t1 + 100);

    // Advance past 1-day segment_age so t2 opens a second traces segment: 1 line of 6 records.
    writer.write(&Batch { records: spans_6.clone() }, t2);

    // Expire at t1 + 14 days (15 * DAY_MS): t1 segments (7 + 5 = 12 records across 3 lines) expire;
    // t2 segment (3 * DAY_MS > 1 * DAY_MS cutoff) stays.
    writer.expire(15 * DAY_MS);
    writer.save_counters().unwrap();
    assert_eq!(
        counters_json(&dir)["dropped"]["expired"],
        12,
        "expired must count 12 decoded records, not 3 lines"
    );
    writer.close().unwrap();

    // Now force eviction of the remaining t2 segment (1 line holding 6 records).
    let two_new: Vec<Record> = (0..2)
        .map(|i| make_span("web", "web.turn", (15 * DAY_MS + i) * 1_000_000).1)
        .collect();
    let new_bytes = encode_batch(&two_new).0.unwrap().len() as u64 + 1;
    let t2_bytes = record_bytes_on_disk(&dir);
    assert!(t2_bytes > new_bytes);
    let evict_limits = Limits {
        trace_bytes: new_bytes + 32,
        ..Limits::default()
    };
    let mut writer = FileWriter::open(&dir, evict_limits, 15 * DAY_MS + 1).unwrap();
    assert_eq!(writer.write(&Batch { records: two_new }, 15 * DAY_MS + 1).len(), 1);
    writer.close().unwrap();

    let c = counters_json(&dir);
    assert_eq!(
        c["dropped"]["storage_evicted"],
        6,
        "eviction must count 6 decoded records, not 1 line"
    );
    assert_eq!(c["written"], 12 + 6 + 2);
}

/// Scope 5 (part 1): `counters.json` keeps the same form as today, is read once at open, and is
/// replaced by rename.
#[test]
fn counters_keep_their_form_are_read_once_at_open_and_are_replaced_by_rename() {
    let (_logs, dir) = store_dir();
    let counters_path = dir.join(COUNTERS_FILE);
    let initial = json!({
        "schema_version": 1,
        "written": 11,
        "dropped": {
            "unavailable": 4,
            "expired": 2
        },
        "reported": [
            ["0123456789abcdef", { "unavailable": 4 }]
        ]
    });
    let initial_text = format!("{initial}\n");
    fs::write(&counters_path, &initial_text).unwrap();

    #[cfg(target_os = "linux")]
    let open_watch = LinuxWatch::new(&counters_path, libc::IN_OPEN);

    let mut writer = FileWriter::open(&dir, Limits::default(), T0).unwrap();

    #[cfg(target_os = "linux")]
    {
        let opens = open_watch.count(libc::IN_OPEN, None);
        assert_eq!(
            opens, 1,
            "counters.json must be opened and read once at FileWriter::open, got {opens} opens"
        );
    }

    // Cumulative producer drops already recorded before the restart are not double-counted.
    let dup = writer.count_reported(
        Some("0123456789abcdef".into()),
        Drops::from([(reason::UNAVAILABLE, 4)]),
    );
    assert!(dup.is_empty());
    let delta_cum = writer.count_reported(
        Some("0123456789abcdef".into()),
        Drops::from([(reason::UNAVAILABLE, 6), (reason::QUEUE_FULL, 1)]),
    );
    assert_eq!(
        delta_cum,
        Drops::from([(reason::UNAVAILABLE, 2), (reason::QUEUE_FULL, 1)])
    );
    // Stateless delta report (no producer id) adds directly.
    let delta_anon = writer.count_reported(None, Drops::from([(reason::QUEUE_FULL, 3)]));
    assert_eq!(delta_anon, Drops::from([(reason::QUEUE_FULL, 3)]));
    writer.count(reason::INVALID, 2);

    let two_spans = Batch {
        records: vec![
            make_span("web", "web.turn", T0 * 1_000_000).1,
            make_span("web", "web.turn", T0 * 1_000_000 + 1).1,
        ],
    };
    assert_eq!(writer.write(&two_spans, T0).len(), 1);

    // Keep an open handle to the old counters.json inode before save_counters() runs.
    let mut old_handle = File::open(&counters_path).unwrap();
    #[cfg(unix)]
    let old_ino = {
        use std::os::unix::fs::MetadataExt;
        old_handle.metadata().unwrap().ino()
    };
    #[cfg(target_os = "linux")]
    let rename_watch = LinuxWatch::new(&dir, libc::IN_MOVED_TO);

    writer.save_counters().unwrap();

    #[cfg(target_os = "linux")]
    {
        let moved = rename_watch.count(libc::IN_MOVED_TO, Some(COUNTERS_FILE));
        assert_eq!(moved, 1, "counters.json must be replaced by rename");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let new_ino = fs::metadata(&counters_path).unwrap().ino();
        assert_ne!(new_ino, old_ino, "replaced counters.json must have a new inode");
    }
    let mut old_contents = String::new();
    old_handle.seek(SeekFrom::Start(0)).unwrap();
    old_handle.read_to_string(&mut old_contents).unwrap();
    assert_eq!(
        old_contents, initial_text,
        "existing open descriptor must still see old counters text (no in-place overwrite)"
    );

    // No temporary file left beside counters.json.
    let top_files: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| {
            let e = e.ok()?;
            e.metadata().ok()?.is_file().then(|| e.file_name().into_string().unwrap())
        })
        .collect();
    assert_eq!(top_files, vec![COUNTERS_FILE.to_owned()]);

    let saved = counters_json(&dir);
    assert_eq!(saved["schema_version"], 1);
    assert_eq!(saved["written"], 13);
    assert_eq!(
        saved["dropped"],
        json!({
            "expired": 2,
            "invalid_record": 2,
            "queue_full": 4,
            "unavailable": 6
        })
    );
    assert_eq!(
        saved["reported"],
        json!([["0123456789abcdef", { "queue_full": 1, "unavailable": 6 }]])
    );
    let seen = view::overview(&dir, T0, 1);
    assert_eq!(seen["written"], 13);
    assert_eq!(seen["dropped"], saved["dropped"]);
    writer.close().unwrap();
}

#[cfg(target_os = "linux")]
struct LinuxWatch {
    fd: std::os::fd::OwnedFd,
}

#[cfg(target_os = "linux")]
impl LinuxWatch {
    fn new(path: &Path, mask: u32) -> Self {
        use std::ffi::CString;
        use std::os::fd::FromRawFd;
        use std::os::unix::ffi::OsStrExt;
        // SAFETY: valid flags, return value checked before wrapping in OwnedFd.
        let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        assert!(raw >= 0, "inotify_init1 failed: {}", std::io::Error::last_os_error());
        let fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(raw) };
        let c_path = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: valid inotify fd and NUL-terminated path.
        let wd = unsafe { libc::inotify_add_watch(raw, c_path.as_ptr(), mask) };
        assert!(wd >= 0, "inotify_add_watch failed: {}", std::io::Error::last_os_error());
        Self { fd }
    }

    fn count(&self, wanted_mask: u32, wanted_name: Option<&str>) -> usize {
        use std::ffi::CStr;
        use std::os::fd::AsRawFd;
        let mut aligned = [0u64; 512];
        let buf: &mut [u8] = unsafe {
            std::slice::from_raw_parts_mut(
                aligned.as_mut_ptr().cast::<u8>(),
                size_of_val(&aligned),
            )
        };
        let mut matches = 0;
        loop {
            // SAFETY: valid fd and mutable byte slice.
            let n = unsafe { libc::read(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
            let n = n as usize;
            let mut offset = 0;
            while offset + size_of::<libc::inotify_event>() <= n {
                // SAFETY: bounds checked above; read_unaligned handles any byte offset.
                let ev = unsafe {
                    std::ptr::read_unaligned(buf[offset..].as_ptr().cast::<libc::inotify_event>())
                };
                let name_start = offset + size_of::<libc::inotify_event>();
                let name_end = (name_start + ev.len as usize).min(n);
                let name_ok = match wanted_name {
                    None => true,
                    Some(expected) => {
                        ev.len > 0
                            && CStr::from_bytes_until_nul(&buf[name_start..name_end])
                                .ok()
                                .and_then(|c| c.to_str().ok())
                                == Some(expected)
                    }
                };
                if ev.mask & wanted_mask != 0 && name_ok {
                    matches += 1;
                }
                offset = name_end;
            }
        }
        matches
    }
}

/// Scope 5 (part 2): a damaged `counters.json` starts from zero with one clear message and is not fatal.
#[test]
fn a_damaged_counters_file_starts_from_zero_with_one_message_and_is_not_fatal() {
    const ENV: &str = "RAGON_TEST_DAMAGED_COUNTERS_DIR";
    if let Some(dir) = std::env::var_os(ENV) {
        let dir = PathBuf::from(dir);
        let mut writer = FileWriter::open(&dir, Limits::default(), T0)
            .expect("damaged counters.json must not be fatal");
        let batch = Batch {
            records: vec![
                make_span("web", "web.turn", T0 * 1_000_000).1,
                make_span("web", "web.turn", T0 * 1_000_000 + 1).1,
            ],
        };
        assert_eq!(writer.write(&batch, T0).len(), 1);
        writer.close().unwrap();
        // A thread of its own writes the fault line (tell.rs), and `exit` does not wait for it.
        std::thread::sleep(Duration::from_millis(500));
        std::process::exit(0);
    }

    // First: an absent counters.json on a brand-new folder is normal and emits no fault message.
    let (_logs_clean, dir_clean) = store_dir();
    let (clean_status, _, clean_err) = run_self_with_env(
        "a_damaged_counters_file_starts_from_zero_with_one_message_and_is_not_fatal",
        ENV,
        &dir_clean,
    );
    assert!(clean_status.success(), "clean start failed: {clean_err}");
    assert!(
        clean_err.trim().is_empty(),
        "missing counters.json on first open is not a fault, got stderr: {clean_err:?}"
    );

    // Second: a damaged counters.json with non-zero fields before the corruption resets to zero
    // and prints one clear fault line to stderr.
    let (_logs_bad, dir_bad) = store_dir();
    fs::write(
        dir_bad.join(COUNTERS_FILE),
        br#"{"schema_version":1,"written":99,"dropped":{"expired":7"#,
    )
    .unwrap();
    let (status, _, stderr) = run_self_with_env(
        "a_damaged_counters_file_starts_from_zero_with_one_message_and_is_not_fatal",
        ENV,
        &dir_bad,
    );
    assert!(status.success(), "damaged counters.json failed open: {stderr}");
    let err_lines: Vec<&str> = stderr.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(
        err_lines.len(),
        1,
        "expected exactly one clear fault line on stderr, got: {stderr:?}"
    );
    assert!(
        err_lines[0].len() >= 8,
        "fault message on stderr must be clear, got: {:?}",
        err_lines[0]
    );

    let saved = counters_json(&dir_bad);
    assert_eq!(saved["written"], 2, "must start from zero, not salvage partial counts");
    assert_eq!(saved["dropped"], json!({}));
    assert_eq!(saved["reported"], json!([]));
}

/// Scope 6: a line cut off by a kill does not spoil the file: the next start writes to a new
/// segment and the reader skips only that line.
#[test]
fn a_cut_off_line_from_a_kill_leaves_existing_records_intact_and_restarts_in_a_new_segment() {
    let (_logs, dir) = store_dir();
    let (id_a1, span_a1) = make_span("web", "web.submit", T0 * 1_000_000);
    let (id_a2, span_a2) = make_span("gate", "gate.route", T0 * 1_000_000 + 1_000);
    let (id_cut, span_cut) = make_span("engine", "engine.request", T0 * 1_000_000 + 2_000);
    let (id_c, span_c) = make_span("web", "web.turn", (T0 + 500) * 1_000_000);

    // Simulate SIGKILL mid-write of a second batch: end w1's scope without close() and leave half
    // a line (without trailing newline) at the tail of segment 1.
    let seg1 = {
        let mut w1 = FileWriter::open(&dir, Limits::default(), T0).unwrap();
        assert_eq!(
            w1.write(
                &Batch {
                    records: vec![span_a1, span_a2],
                },
                T0,
            )
            .len(),
            1
        );
        let first_segs = otlp_segments(&dir);
        segments_for(&first_segs, "traces").remove(0)
    };
    let full_cut = encode_batch(&[span_cut]).0.unwrap();
    let half_cut = &full_cut.as_bytes()[..full_cut.len() / 2];
    fs::OpenOptions::new()
        .append(true)
        .open(&seg1.path)
        .unwrap()
        .write_all(half_cut)
        .unwrap();
    let seg1_torn_len = fs::metadata(&seg1.path).unwrap().len();

    // Next start opens the same directory and writes to a new segment, leaving segment 1 untouched.
    let mut w2 = FileWriter::open(&dir, Limits::default(), T0 + 500).unwrap();
    assert_eq!(
        w2.write(&Batch { records: vec![span_c] }, T0 + 500).len(),
        1
    );
    w2.close().unwrap();

    let after = otlp_segments(&dir);
    let trace_segs = segments_for(&after, "traces");
    assert_eq!(trace_segs.len(), 2, "next start must write to a new segment");
    assert!(trace_segs[1].number > seg1.number);
    assert_eq!(
        fs::metadata(&seg1.path).unwrap().len(),
        seg1_torn_len,
        "killed writer's segment must not be appended to"
    );

    // Reader sees the two traces before the cut-off line and the trace in the new segment,
    // skipping only the cut-off line.
    let overview = view::overview(&dir, T0 + 500, 1);
    assert_eq!(overview["total"], 3);
    for kept in [&id_a1, &id_a2, &id_c] {
        assert!(view::trace(&dir, T0 + 500, kept).is_some(), "missing {kept}");
    }
    assert!(
        view::trace(&dir, T0 + 500, &id_cut).is_none(),
        "cut-off line must be skipped"
    );
}

/// Scope 7: a write that fails (full disk by a small quota or a closed descriptor) counts
/// `storage_error` for every record of the batch and the next batch goes to a new segment.
#[cfg(unix)]
#[test]
fn a_failed_write_counts_storage_error_for_every_record_and_rotates_the_next_batch() {
    const ENV: &str = "RAGON_TEST_FAILED_WRITE_DIR";
    if let Some(base) = std::env::var_os(ENV) {
        let base = PathBuf::from(base);

        // Case A: small file-size quota (RLIMIT_FSIZE) causes partial write + EFBIG mid-batch.
        let dir_quota = base.join("quota").join("telemetry");
        fs::create_dir_all(&dir_quota).unwrap();
        let mut writer = FileWriter::open(&dir_quota, Limits::default(), T0).unwrap();
        let b1: Vec<Record> = (0..2)
            .map(|i| make_span("web", "web.turn", (T0 + i) * 1_000_000).1)
            .collect();
        assert_eq!(writer.write(&Batch { records: b1 }, T0).len(), 1);
        let seg1 = segments_for(&otlp_segments(&dir_quota), "traces").remove(0);

        // Ignore SIGXFSZ so write(2) returns EFBIG cleanly instead of terminating the process.
        // SAFETY: SIG_IGN is valid for SIGXFSZ; rlimits are restored immediately after write.
        unsafe {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
        }
        let mut orig = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_FSIZE, &mut orig) }, 0);
        let capped = libc::rlimit {
            rlim_cur: libc::rlim_t::try_from(seg1.bytes + 48).unwrap(),
            rlim_max: orig.rlim_max,
        };
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_FSIZE, &capped) }, 0);

        let b2_five: Vec<Record> = (0..5)
            .map(|i| make_span("gate", "gate.route", (T0 + 10 + i) * 1_000_000).1)
            .collect();
        let failed = writer.write(&Batch { records: b2_five }, T0 + 10);
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_FSIZE, &orig) }, 0);
        assert!(failed.is_empty(), "failed write must report no stored line");

        let b3_three: Vec<Record> = (0..3)
            .map(|i| make_span("engine", "engine.request", (T0 + 20 + i) * 1_000_000).1)
            .collect();
        assert_eq!(writer.write(&Batch { records: b3_three }, T0 + 20).len(), 1);
        writer.close().unwrap();

        // Case B (Linux): if FileWriter holds an open fd to the active segment, invalidate that
        // descriptor with a read-only fd (EBADF on write) and verify the same contract.
        #[cfg(target_os = "linux")]
        {
            let dir_fd = base.join("badfd").join("telemetry");
            fs::create_dir_all(&dir_fd).unwrap();
            let mut w_fd = FileWriter::open(&dir_fd, Limits::default(), T0).unwrap();
            let first_two: Vec<Record> = (0..2)
                .map(|i| make_span("web", "web.turn", (T0 + i) * 1_000_000).1)
                .collect();
            assert_eq!(w_fd.write(&Batch { records: first_two }, T0).len(), 1);
            if let Some(open_fd) = find_open_segment_fd(&dir_fd.join("otlp")) {
                use std::os::fd::AsRawFd;
                let devnull = File::open("/dev/null").unwrap();
                // SAFETY: replaces open_fd atomically with a read-only descriptor so write fails
                // with EBADF and File::drop closes it cleanly without double-closing.
                assert!(unsafe { libc::dup2(devnull.as_raw_fd(), open_fd) } >= 0);
                let four_spans: Vec<Record> = (0..4)
                    .map(|i| make_span("gate", "gate.route", (T0 + 10 + i) * 1_000_000).1)
                    .collect();
                assert!(w_fd.write(&Batch { records: four_spans }, T0 + 10).is_empty());
                let next_two: Vec<Record> = (0..2)
                    .map(|i| make_span("web", "web.turn", (T0 + 20 + i) * 1_000_000).1)
                    .collect();
                assert_eq!(w_fd.write(&Batch { records: next_two }, T0 + 20).len(), 1);
                w_fd.close().unwrap();

                let segs_fd = segments_for(&otlp_segments(&dir_fd), "traces");
                assert_eq!(segs_fd.len(), 2, "next batch after bad fd must open a new segment");
                assert!(segs_fd[1].number > segs_fd[0].number);
                let c_fd = counters_json(&dir_fd);
                assert_eq!(c_fd["written"], 4);
                assert_eq!(c_fd["dropped"]["storage_error"], 4);
            }
        }

        std::process::exit(0);
    }

    let temp = tempfile::tempdir().unwrap();
    let (status, _, stderr) = run_self_with_env(
        "a_failed_write_counts_storage_error_for_every_record_and_rotates_the_next_batch",
        ENV,
        temp.path(),
    );
    assert!(status.success(), "failed-write child failed: {stderr}");

    let dir_quota = temp.path().join("quota").join("telemetry");
    let segs = segments_for(&otlp_segments(&dir_quota), "traces");
    assert_eq!(segs.len(), 2, "next batch after failed write must go to a new segment");
    assert!(segs[1].number > segs[0].number);

    let c = counters_json(&dir_quota);
    assert_eq!(c["written"], 5, "only batch 1 (2) and batch 3 (3) were stored");
    assert_eq!(
        c["dropped"]["storage_error"],
        5,
        "every record of the failed 5-record batch must be counted storage_error"
    );
    // Batch 3 starts at T0 + 20, 21 and 22, and the list ends at the time it is asked for.
    assert_eq!(
        view::overview(&dir_quota, T0 + 22, 1)["total"],
        5,
        "reader skips any partial bytes in segment 1 and reads batch 1 + batch 3"
    );
}

#[cfg(target_os = "linux")]
fn find_open_segment_fd(otlp_dir: &Path) -> Option<i32> {
    let canonical = fs::canonicalize(otlp_dir).ok()?;
    for entry in fs::read_dir("/proc/self/fd").ok()?.flatten() {
        let fd: i32 = entry.file_name().to_str()?.parse().ok()?;
        if let Ok(target) = fs::read_link(entry.path())
            && target.starts_with(&canonical)
        {
            return Some(fd);
        }
    }
    None
}

/// Scope 9: no text can get in — the sentinel check of `ragon-rs/log/tests/content_free.rs`,
/// applied to the new files.
#[test]
fn no_sentinel_text_reaches_any_stored_file() {
    // Positive self-check of the scanner: every sentinel in every form is caught.
    for text in sentinels() {
        for (idx, form) in forms(&text).iter().enumerate() {
            assert!(
                !leaks(form).is_empty(),
                "scanner must detect form {idx} of sentinel"
            );
        }
    }

    let (_logs, dir) = store_dir();
    let limits = Limits {
        segment_bytes: 700,
        ..Limits::default()
    };
    let mut writer = FileWriter::open(&dir, limits, T0).unwrap();

    for (i, text) in sentinels().iter().enumerate() {
        let root = TraceContext::root().unwrap();
        let valid_span = Record::span(
            op("web", "web.turn"),
            &root,
            None,
            (T0 + i as u64) * 1_000_000,
            10_000,
            Outcome::Error,
        )
        .error_kind(ErrorKind::Internal)
        .bytes(text.len() as u64);
        let valid_event = Record::event(
            op("web", "web.submit"),
            Severity::Warn,
            (T0 + i as u64) * 1_000_000 + 1,
        )
        .in_span(&root)
        .bytes(text.len() as u64);

        // Tampered OTLP payloads carrying any form of the sentinel must be refused by decode and decode_line.
        let base_span: Value = serde_json::from_str(&encode(&Message::Record(valid_span.clone()))).unwrap();
        let base_log: Value = serde_json::from_str(&encode(&Message::Record(valid_event.clone()))).unwrap();
        for form in forms(text) {
            let mut bad_name = base_span.clone();
            bad_name["resourceSpans"][0]["scopeSpans"][0]["spans"][0]["name"] = json!(form);
            let mut bad_attr = base_span.clone();
            bad_attr["resourceSpans"][0]["scopeSpans"][0]["spans"][0]["attributes"]
                .as_array_mut()
                .unwrap()
                .push(json!({"key": "ragon.message", "value": {"stringValue": form}}));
            let mut bad_status = base_span.clone();
            bad_status["resourceSpans"][0]["scopeSpans"][0]["spans"][0]["status"]["message"] =
                json!(form);
            let mut bad_scope = base_span.clone();
            bad_scope["resourceSpans"][0]["scopeSpans"][0]["scope"]["name"] = json!(form);
            let mut bad_body = base_log.clone();
            bad_body["resourceLogs"][0]["scopeLogs"][0]["logRecords"][0]["body"]["stringValue"] =
                json!(form);

            for bad in [bad_name, bad_attr, bad_status, bad_scope, bad_body] {
                let bytes = bad.to_string().into_bytes();
                assert_eq!(decode(&bytes), None, "decode accepted sentinel payload");
                assert_eq!(decode_line(&bytes), None, "decode_line accepted sentinel payload");
            }
        }

        writer.write(
            &Batch {
                records: vec![valid_span, valid_event],
            },
            T0 + i as u64,
        );
    }
    writer.count(reason::INVALID, 3);
    writer.close().unwrap();

    let stored_files = all_files(&dir);
    assert!(
        stored_files.len() >= 3,
        "expected rotated otlp files and counters.json"
    );
    let mut combined_otlp = String::new();
    for (name, content) in &stored_files {
        assert!(
            leaks(content).is_empty(),
            "{name} leaked sentinel words: {:?}",
            leaks(content)
        );
        if name.ends_with(".jsonl") {
            combined_otlp.push_str(content);
        }
    }
    for expected_len in ["\"42\"", "\"34\"", "\"30\""] {
        assert!(
            combined_otlp.contains(expected_len),
            "expected byte size {expected_len} in stored OTLP records"
        );
    }
}

/// Scope 10: `open` does no removal — expiry happens only on `expire()`.
#[test]
fn open_removes_nothing_and_expiry_runs_only_on_expire() {
    let (_logs, dir) = store_dir();
    let now = 20 * DAY_MS;

    let legacy_1d = write_legacy_segment(
        &dir,
        DAY_MS,
        1,
        &[
            make_span("web", "web.turn", DAY_MS * 1_000_000).1,
            make_span("web", "web.turn", DAY_MS * 1_000_000 + 1).1,
        ],
    );
    let spans_2d: Vec<Record> = (0..3)
        .map(|i| make_span("gate", "gate.route", (2 * DAY_MS + i) * 1_000_000).1)
        .collect();
    let events_2d: Vec<Record> = (0..2)
        .map(|i| make_event("web", "web.submit", (2 * DAY_MS + i) * 1_000_000, Severity::Info))
        .collect();
    let otlp_traces_2d = write_otlp_segment(
        &dir,
        "traces",
        2 * DAY_MS,
        1,
        &[encode_batch(&spans_2d).0.unwrap()],
    );
    let otlp_logs_2d = write_otlp_segment(
        &dir,
        "logs",
        2 * DAY_MS,
        2,
        &[encode_batch(&events_2d).1.unwrap()],
    );
    let otlp_fresh = write_otlp_segment(
        &dir,
        "traces",
        19 * DAY_MS,
        3,
        &[encode_batch(&[make_span("web", "web.turn", 19 * DAY_MS * 1_000_000).1])
            .0
            .unwrap()],
    );
    fs::write(
        dir.join(COUNTERS_FILE),
        format!("{}\n", json!({"schema_version": 1, "written": 8, "dropped": {}, "reported": []})),
    )
    .unwrap();

    // Open at 20 * DAY_MS (14-day cutoff = 6 * DAY_MS): open itself must remove NOTHING.
    let mut writer = FileWriter::open(&dir, Limits::default(), now).unwrap();
    for path in [&legacy_1d, &otlp_traces_2d, &otlp_logs_2d, &otlp_fresh] {
        assert!(path.exists(), "FileWriter::open must not remove {:?}", path);
    }
    assert_eq!(counters_json(&dir)["dropped"], json!({}));

    // One millisecond before the 14-day boundary for DAY_MS: still nothing expires.
    writer.expire(15 * DAY_MS - 1);
    for path in [&legacy_1d, &otlp_traces_2d, &otlp_logs_2d, &otlp_fresh] {
        assert!(path.exists(), "before cutoff nothing should expire: {:?}", path);
    }

    // At 15 * DAY_MS (cutoff = DAY_MS): only the 1d legacy file (2 records) expires.
    writer.expire(15 * DAY_MS);
    assert!(!legacy_1d.exists(), "1d legacy segment must expire at 15d");
    assert!(otlp_traces_2d.exists() && otlp_logs_2d.exists());

    // At 16 * DAY_MS (cutoff = 2 * DAY_MS): both 2d OTLP segments (3 + 2 = 5 records) expire;
    // the 19d segment remains.
    writer.expire(16 * DAY_MS);
    writer.save_counters().unwrap();
    assert!(!otlp_traces_2d.exists());
    assert!(!otlp_logs_2d.exists());
    assert!(otlp_fresh.exists());
    assert_eq!(counters_json(&dir)["dropped"]["expired"], 2 + 3 + 2);
    writer.close().unwrap();
}
