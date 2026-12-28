//! Contract tests for the Admin telemetry reader (`ragon_log::telemetry::view`, plan part C,
//! tracker #4850) over OTLP JSON-lines files in `otlp/`, legacy `traces/` files, and mixed
//! directories.

use ragon_log::telemetry::otlp::{Message, encode, encode_batch};
use ragon_log::telemetry::{
    COUNTERS_FILE, ErrorKind, Operation, Outcome, RECORD_MAX_BYTES, Record, Severity, TraceContext,
    view,
};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

const DAY_MS: u64 = 86_400_000;
const WORDS: [&str; 3] = ["marigold", "maple", "sequoia"];

fn op(component: &str, name: &str) -> Operation {
    Operation::registered(component, name).unwrap()
}

fn trace_view_vector() -> Value {
    serde_json::from_str(include_str!("../../vectors/logging/trace-view.json")).unwrap()
}

fn write_legacy(dir: &Path, first_ms: u64, number: u64, records: &[Record]) {
    let traces = dir.join("traces");
    fs::create_dir_all(&traces).unwrap();
    let text: String = records.iter().map(|r| format!("{}\n", r.to_json())).collect();
    fs::write(traces.join(format!("{first_ms:013}-{number:06}.jsonl")), text).unwrap();
}

fn write_otlp_raw(dir: &Path, signal: &str, first_ms: u64, number: u64, raw: &str) {
    let otlp = dir.join("otlp");
    fs::create_dir_all(&otlp).unwrap();
    // Pad odd numbers and leave even numbers unpadded: plan §12 requires readers to accept
    // decimal timestamps and segment numbers with or without zero-padding.
    let name = if number & 1 == 1 {
        format!("{signal}-{first_ms:013}-{number:06}.jsonl")
    } else {
        format!("{signal}-{first_ms}-{number}.jsonl")
    };
    fs::write(otlp.join(name), raw).unwrap();
}

fn write_otlp_batches(dir: &Path, first_ms: u64, number: u64, batches: &[Vec<Record>]) {
    let mut trace_lines = String::new();
    let mut log_lines = String::new();
    for batch in batches {
        let (spans, logs) = encode_batch(batch);
        if let Some(line) = spans {
            trace_lines.push_str(&line);
            trace_lines.push('\n');
        }
        if let Some(line) = logs {
            log_lines.push_str(&line);
            log_lines.push('\n');
        }
    }
    if !trace_lines.is_empty() {
        write_otlp_raw(dir, "traces", first_ms, number, &trace_lines);
    }
    if !log_lines.is_empty() {
        write_otlp_raw(dir, "logs", first_ms, number, &log_lines);
    }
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

/// Scope 8: the Admin view gives the same overview and trace for the same records stored in the
/// old and the new form, and for a folder with both.
#[test]
fn overview_and_trace_match_across_old_new_and_mixed_stores() {
    // 1. Exact agreement with the shared trace-view.json vector when stored as batched OTLP files.
    let v = trace_view_vector();
    let now = v["now_ms"].as_u64().unwrap();
    let vector_records: Vec<Record> = v["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| Record::from_json(r.to_string().as_bytes()).unwrap())
        .collect();
    let counters = json!({
        "written": 8,
        "dropped": { "expired": 3, "queue_full": 2, "a name": 9 }
    });

    let vector_otlp = tempfile::tempdir().unwrap();
    write_otlp_batches(
        vector_otlp.path(),
        now - 60_000,
        1,
        &[vector_records[..4].to_vec(), vector_records[4..].to_vec()],
    );
    fs::write(vector_otlp.path().join(COUNTERS_FILE), counters.to_string()).unwrap();
    let vec_trace_id = v["trace"]["id"].as_str().unwrap();
    assert_eq!(view::trace(vector_otlp.path(), now, vec_trace_id), Some(v["trace"].clone()));
    assert_eq!(view::overview(vector_otlp.path(), now, 1), v["overview"]);

    // 2. Add a second multi-component trace so multi-trace sorting, charts, retries, first-word,
    // first-token, and error tables are compared across old-only, new-only, and mixed folders.
    let root2 = TraceContext::root().unwrap();
    let route2 = root2.child().unwrap();
    let eng2 = route2.child().unwrap();
    let base_ns = (now - 30_000) * 1_000_000;
    let second_trace_records = vec![
        Record::span(
            op("launcher", "cli.turn"),
            &root2,
            None,
            base_ns,
            3_000_000_000,
            Outcome::Error,
        )
        .error_kind(ErrorKind::Internal)
        .bytes(1024),
        Record::event(op("launcher", "cli.turn"), Severity::Info, base_ns + 400_000_000)
            .in_span(&root2)
            .duration_ns(400_000_000),
        Record::span(
            op("gate", "gate.route"),
            &route2,
            Some(&root2),
            base_ns + 10_000_000,
            150_000_000,
            Outcome::Ok,
        ),
        Record::span(
            op("engine", "engine.request"),
            &eng2,
            Some(&route2),
            base_ns + 200_000_000,
            2_500_000_000,
            Outcome::Timeout,
        )
        .error_kind(ErrorKind::Unavailable)
        .attempt(2),
        Record::event(
            op("engine", "engine.request"),
            Severity::Info,
            base_ns + 350_000_000,
        )
        .in_span(&eng2)
        .duration_ns(150_000_000),
    ];

    let mut all_records = vector_records;
    all_records.extend(second_trace_records);
    let trace2_id = root2.trace_id();

    let dir_old = tempfile::tempdir().unwrap();
    let dir_new = tempfile::tempdir().unwrap();
    let dir_both = tempfile::tempdir().unwrap();
    for dir in [dir_old.path(), dir_new.path(), dir_both.path()] {
        fs::write(dir.join(COUNTERS_FILE), counters.to_string()).unwrap();
    }

    // Old format only (`traces/`).
    write_legacy(dir_old.path(), now - 60_000, 1, &all_records[..6]);
    write_legacy(dir_old.path(), now - 30_000, 2, &all_records[6..]);

    // New OTLP format only (`otlp/traces-*` and `otlp/logs-*`, multiple batches and segments).
    write_otlp_batches(
        dir_new.path(),
        now - 60_000,
        1,
        &[all_records[..3].to_vec(), all_records[3..7].to_vec()],
    );
    write_otlp_batches(
        dir_new.path(),
        now - 30_000,
        2,
        &[all_records[7..10].to_vec(), all_records[10..].to_vec()],
    );

    // Mixed folder holding BOTH legacy `traces/*.jsonl` and new `otlp/*.jsonl` segments, even
    // splitting a single trace's spans and events across the old and new formats.
    write_legacy(dir_both.path(), now - 60_000, 1, &all_records[..5]);
    write_otlp_batches(
        dir_both.path(),
        now - 45_000,
        1,
        &[all_records[5..9].to_vec()],
    );
    write_otlp_batches(
        dir_both.path(),
        now - 30_000,
        2,
        &[all_records[9..].to_vec()],
    );

    let expected_overview = view::overview(dir_old.path(), now, 1);
    assert_eq!(expected_overview["total"], 2);
    assert_eq!(view::overview(dir_new.path(), now, 1), expected_overview);
    assert_eq!(view::overview(dir_both.path(), now, 1), expected_overview);

    for id in [vec_trace_id, trace2_id.as_str()] {
        let expected_trace = view::trace(dir_old.path(), now, id);
        assert!(expected_trace.is_some(), "expected trace {id}");
        assert_eq!(view::trace(dir_new.path(), now, id), expected_trace, "new {id}");
        assert_eq!(view::trace(dir_both.path(), now, id), expected_trace, "both {id}");
    }
}

/// Scope 8: expired `otlp/` and legacy segments are not shown, including at the exact 14-day cutoff.
#[test]
fn expired_otlp_and_legacy_segments_are_hidden_at_the_cutoff() {
    let dir = tempfile::tempdir().unwrap();
    let now = 1_800_000_000_000u64;
    let cutoff = now - 14 * DAY_MS;

    let exp_otlp_ctx = TraceContext::root().unwrap();
    let exp_legacy_ctx = TraceContext::root().unwrap();
    let kept_ctx = TraceContext::root().unwrap();

    // Expired OTLP traces segment at `cutoff`, plus an expired OTLP logs segment that tries to
    // attach a bogus first_word_ns to the kept trace.
    let exp_span = Record::span(
        op("gate", "gate.route"),
        &exp_otlp_ctx,
        None,
        (cutoff + 1_000) * 1_000_000,
        500_000_000,
        Outcome::Error,
    )
    .error_kind(ErrorKind::Unavailable);
    let exp_event_for_kept = Record::event(
        op("web", "web.submit"),
        Severity::Info,
        (now - 1_000) * 1_000_000,
    )
    .in_span(&kept_ctx)
    .duration_ns(999_000_000);
    write_otlp_batches(dir.path(), cutoff, 1, &[vec![exp_span, exp_event_for_kept]]);

    // Expired legacy segment at `cutoff`.
    let exp_legacy = Record::span(
        op("web", "web.turn"),
        &exp_legacy_ctx,
        None,
        (cutoff + 1_000) * 1_000_000,
        10_000_000,
        Outcome::Ok,
    );
    write_legacy(dir.path(), cutoff, 1, &[exp_legacy]);

    // Unexpired OTLP segment at `cutoff + 1`: visible at `now`, expired at `now + 1`.
    let kept_span = Record::span(
        op("web", "web.submit"),
        &kept_ctx,
        None,
        now * 1_000_000,
        40_000_000,
        Outcome::Ok,
    );
    write_otlp_batches(dir.path(), cutoff + 1, 2, &[vec![kept_span]]);

    let seen = view::overview(dir.path(), now, 14);
    assert_eq!(seen["total"], 1);
    assert_eq!(seen["traces"][0]["id"], kept_ctx.trace_id());
    assert_eq!(
        seen["traces"][0]["first_word_ns"],
        Value::Null,
        "expired logs-* segment must not contribute first_word_ns"
    );
    assert_eq!(seen["errors"], json!([]));
    assert!(view::trace(dir.path(), now, &exp_otlp_ctx.trace_id()).is_none());
    assert!(view::trace(dir.path(), now, &exp_legacy_ctx.trace_id()).is_none());
    assert!(view::trace(dir.path(), now, &kept_ctx.trace_id()).is_some());

    // Advancing 1 ms pushes `cutoff + 1` onto the boundary so it hides too, without deleting files.
    assert!(view::trace(dir.path(), now + 1, &kept_ctx.trace_id()).is_none());
    assert_eq!(view::overview(dir.path(), now + 1, 14)["total"], 0);
    assert_eq!(fs::read_dir(dir.path().join("otlp")).unwrap().count(), 3);
}

/// Plan §5 & Scope 8: `view.rs` raises its line limit from `RECORD_MAX_BYTES` (4 KiB) to a full
/// 64-record / 60 KiB OTLP batch line.
#[test]
fn a_full_batch_line_above_the_single_record_frame_limit_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let now = 1_800_000_000_000u64;
    let mut spans = Vec::new();
    let mut events = Vec::new();
    let mut ids = Vec::new();
    for i in 0..64u64 {
        let ctx = TraceContext::root().unwrap();
        ids.push(ctx.trace_id());
        spans.push(
            Record::span(
                op("web", "web.submit"),
                &ctx,
                None,
                (now - 1_000 + i) * 1_000_000,
                20_000_000,
                Outcome::Ok,
            )
            .bytes(1024 + i)
            .count(1)
            .exportable(true),
        );
        events.push(
            Record::event(
                op("web", "web.submit"),
                Severity::Info,
                (now - 1_000 + i) * 1_000_000 + 5_000,
            )
            .in_span(&ctx)
            .duration_ns(10_000_000)
            .exportable(true),
        );
    }
    let span_line = encode_batch(&spans).0.unwrap();
    let log_line = encode_batch(&events).1.unwrap();
    assert!(
        span_line.len() > RECORD_MAX_BYTES && log_line.len() > RECORD_MAX_BYTES,
        "64-record OTLP batch lines must exceed 4 KiB ({}, {})",
        span_line.len(),
        log_line.len()
    );
    assert!(span_line.len() <= 60 * 1024 && log_line.len() <= 60 * 1024);

    write_otlp_raw(dir.path(), "traces", now - 2_000, 1, &format!("{span_line}\n"));
    write_otlp_raw(dir.path(), "logs", now - 2_000, 1, &format!("{log_line}\n"));

    let overview = view::overview(dir.path(), now, 1);
    assert_eq!(overview["total"], 64);
    for id in [&ids[0], &ids[63]] {
        let tr = view::trace(dir.path(), now, id).expect("trace from 64-record batch line");
        assert_eq!(tr["first_word_ns"], 10_000_000);
    }
}

/// Scope 6 & 8: a cut-off OTLP line at the end of a killed writer's segment is skipped without
/// spoiling earlier lines in that file or later segments.
#[test]
fn a_cut_off_otlp_line_is_skipped_without_losing_earlier_lines_or_later_segments() {
    let dir = tempfile::tempdir().unwrap();
    let now = 1_800_000_000_000u64;
    let c1 = TraceContext::root().unwrap();
    let c2 = TraceContext::root().unwrap();
    let c_cut = TraceContext::root().unwrap();
    let c3 = TraceContext::root().unwrap();

    let good_batch1 = encode_batch(&[
        Record::span(op("web", "web.submit"), &c1, None, now * 1_000_000, 100, Outcome::Ok),
        Record::span(op("web", "web.turn"), &c2, None, now * 1_000_000 + 10, 100, Outcome::Ok),
    ])
    .0
    .unwrap();
    let cut_batch = encode_batch(&[Record::span(
        op("engine", "engine.request"),
        &c_cut,
        None,
        now * 1_000_000 + 20,
        100,
        Outcome::Ok,
    )])
    .0
    .unwrap();
    let half_cut = &cut_batch[..cut_batch.len() / 2];
    write_otlp_raw(
        dir.path(),
        "traces",
        now - 5_000,
        1,
        &format!("{good_batch1}\n{half_cut}"),
    );

    let good_logs = encode_batch(&[Record::event(
        op("web", "web.submit"),
        Severity::Info,
        now * 1_000_000 + 5,
    )
    .in_span(&c1)
    .duration_ns(55_000_000)])
    .1
    .unwrap();
    write_otlp_raw(
        dir.path(),
        "logs",
        now - 5_000,
        1,
        &format!("{good_logs}\n{{\"resourceLogs\":["),
    );

    // Next segment written after restart.
    let good_batch2 = encode_batch(&[Record::span(
        op("gate", "gate.route"),
        &c3,
        None,
        (now + 100) * 1_000_000,
        200,
        Outcome::Ok,
    )])
    .0
    .unwrap();
    write_otlp_raw(
        dir.path(),
        "traces",
        now + 100,
        2,
        &format!("{good_batch2}\n"),
    );

    let overview = view::overview(dir.path(), now + 100, 1);
    assert_eq!(overview["total"], 3);
    assert_eq!(
        view::trace(dir.path(), now + 100, &c1.trace_id()).unwrap()["first_word_ns"],
        55_000_000
    );
    assert!(view::trace(dir.path(), now + 100, &c2.trace_id()).is_some());
    assert!(view::trace(dir.path(), now + 100, &c3.trace_id()).is_some());
    assert!(view::trace(dir.path(), now + 100, &c_cut.trace_id()).is_none());
}

/// Scope 9 & 8: sentinel text injected into OTLP files in any form is refused and never appears
/// in `view::overview` or `view::trace`.
#[test]
fn sentinel_text_in_otlp_files_never_reaches_the_admin_view() {
    let dir = tempfile::tempdir().unwrap();
    let now = 1_800_000_000_000u64;
    let root = TraceContext::root().unwrap();

    let mut trace_lines = Vec::new();
    let mut log_lines = Vec::new();
    let mut valid_records = Vec::new();

    for (i, text) in sentinels().iter().enumerate() {
        let child = if i == 0 { root } else { root.child().unwrap() };
        let parent = (i > 0).then_some(&root);
        let good_span = Record::span(
            op("web", "web.turn"),
            &child,
            parent,
            (now * 1_000_000) + i as u64 * 1_000,
            10_000,
            Outcome::Ok,
        )
        .bytes(text.len() as u64);
        let good_log = Record::event(
            op("web", "web.submit"),
            Severity::Info,
            (now * 1_000_000) + i as u64 * 1_000 + 500,
        )
        .in_span(&root)
        .bytes(text.len() as u64);

        let base_span: Value =
            serde_json::from_str(&encode(&Message::Record(good_span.clone()))).unwrap();
        let base_log: Value =
            serde_json::from_str(&encode(&Message::Record(good_log.clone()))).unwrap();

        for form in forms(text) {
            assert!(!leaks(&form).is_empty());
            let mut bad_span = base_span.clone();
            bad_span["resourceSpans"][0]["scopeSpans"][0]["spans"][0]["name"] = json!(form);
            trace_lines.push(bad_span.to_string());

            let mut extra_attr = base_span.clone();
            extra_attr["resourceSpans"][0]["scopeSpans"][0]["spans"][0]["attributes"]
                .as_array_mut()
                .unwrap()
                .push(json!({"key": "ragon.note", "value": {"stringValue": form}}));
            trace_lines.push(extra_attr.to_string());

            let mut bad_log = base_log.clone();
            bad_log["resourceLogs"][0]["scopeLogs"][0]["logRecords"][0]["body"]["stringValue"] =
                json!(form);
            log_lines.push(bad_log.to_string());
        }

        valid_records.push(good_span);
        valid_records.push(good_log);
    }

    let (valid_spans, valid_logs) = encode_batch(&valid_records);
    trace_lines.push(valid_spans.unwrap());
    log_lines.push(valid_logs.unwrap());

    write_otlp_raw(
        dir.path(),
        "traces",
        now - 1_000,
        1,
        &trace_lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
    );
    write_otlp_raw(
        dir.path(),
        "logs",
        now - 1_000,
        1,
        &log_lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
    );

    let overview = view::overview(dir.path(), now, 1);
    let trace = view::trace(dir.path(), now, &root.trace_id()).unwrap();
    assert!(leaks(&overview.to_string()).is_empty());
    assert!(leaks(&trace.to_string()).is_empty());
    assert_eq!(overview["total"], 1);
    let recorded_bytes: Vec<u64> = trace["spans"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["bytes"].as_u64().unwrap())
        .collect();
    assert_eq!(recorded_bytes, vec![42, 34, 30]);
}

/// Any number of files can lie in the folders, empty ones too; the view holds the newest of them.
#[test]
fn the_view_holds_a_limited_number_of_segments_the_newest_ones() {
    const MOST: u64 = 4096;
    let dir = tempfile::tempdir().unwrap();
    let now = 1_800_000_000_000u64;
    let root = TraceContext::root().unwrap();
    let span =
        Record::span(op("web", "web.turn"), &root, None, now * 1_000_000, 1_000, Outcome::Ok);
    write_otlp_batches(dir.path(), now - 10, 1, &[vec![span]]);
    for number in 2..=MOST {
        let (folder, signal) = if number % 2 == 0 { ("otlp", "logs-") } else { ("traces", "") };
        fs::create_dir_all(dir.path().join(folder)).unwrap();
        let name = format!("{signal}{}-{number}.jsonl", now - 9);
        fs::write(dir.path().join(folder).join(name), "").unwrap();
    }
    let total = || view::overview(dir.path(), now, 1)["total"].clone();
    assert_eq!(total(), 1);
    write_otlp_raw(dir.path(), "logs", now - 9, MOST + 1, "");
    assert_eq!(total(), 0);
}

/// A counters file longer than any the store writes is not read to its end; it counts as a damaged one.
#[test]
fn the_view_does_not_read_a_counters_file_over_its_size_limit() {
    let dir = tempfile::tempdir().unwrap();
    for (bytes, written) in [(1 << 20, 5), ((1 << 20) + 1, 0)] {
        // Padded by hand: a format width may be at most 65535.
        let text = r#"{"schema_version":1,"written":5}"#;
        let saved = format!("{text}{}", " ".repeat(bytes - text.len()));
        fs::write(dir.path().join(COUNTERS_FILE), saved).unwrap();
        let overview = view::overview(dir.path(), 1_800_000_000_000, 1);
        assert_eq!(overview["written"], written, "{bytes} bytes");
    }
}
