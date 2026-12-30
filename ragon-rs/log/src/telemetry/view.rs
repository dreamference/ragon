//! Reads the writer's store for the Admin page (specs/DREAMFERENCE_OBSERVABILITY.md O5). It never
//! writes or deletes. It runs beside the writer: a segment removed meanwhile is skipped, and so is
//! a last line that is still being written. Expired segments are not shown, also when the writer
//! has not removed them yet. What it gives out is made of [`Record`]s, so it cannot carry text.
//!
//! The store is in two folders: `otlp/`, with a batch of records as OTLP JSON on each line, and `traces/`
//! of the writer before it, with one record on each line. `traces/` is read until 0.9.14, when none of it
//! can be left.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::context::hex;
use super::otlp::decode_line;
use super::storage::{COUNTERS_FILE, read_counters};
use super::{Limits, Outcome, Record, instrument};

/// The folder of the segments with OTLP lines.
pub const FOLDER: &str = "otlp";
/// How the names of its segments begin: those of spans and those of events.
pub const SIGNALS: [&str; 2] = ["traces", "logs"];
const OLD_FOLDER: &str = "traces";
/// The longest line, with its newline: the store's queue closes a batch at 60 KiB.
const LINE_MAX_BYTES: u64 = 60 * 1024 + 1;
/// Segments the view holds, the newest. The writer begins one for each signal at a start, after a day and
/// after 4 MiB, and keeps them for 14 days.
const SEGMENTS_MAX: usize = 4096;

/// Traces listed, the newest first.
pub const LIST_MAX: usize = 100;
/// Spans of one trace shown.
pub const SPANS_MAX: usize = 1000;
/// Points of a chart.
const POINTS: u64 = 120;
const NS: f64 = 1e9;
/// Operations at which a person's request enters: an event of one with a duration is its first word.
const ENTRIES: [&str; 5] = [
    "desktop.send",
    "web.submit",
    "messenger.accept",
    "cli.turn",
    "cli.exec",
];
const ENGINE: &str = "engine.request";
const QUEUE: &str = "gate.route";

/// One file of the store, `<signal>-<ms>-<number>.jsonl` in `otlp/` and `<ms>-<number>.jsonl` in `traces/`.
/// Their order is the order in which they were begun.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Segment {
    /// The writer's clock when the segment was begun.
    pub first_ms: u64,
    pub number: u64,
    pub path: PathBuf,
    pub bytes: u64,
}

impl Segment {
    fn find(entry: &fs::DirEntry, folder: &str) -> Option<Segment> {
        let name = entry.file_name().into_string().ok()?;
        let mut stem = name.strip_suffix(".jsonl")?;
        if folder == FOLDER {
            let (signal, rest) = stem.split_once('-')?;
            stem = SIGNALS.contains(&signal).then_some(rest)?;
        }
        let (first, number) = stem.split_once('-')?;
        Some(Segment {
            first_ms: first.parse().ok()?,
            number: number.parse().ok()?,
            path: entry.path(),
            bytes: entry.metadata().ok().filter(fs::Metadata::is_file)?.len(),
        })
    }

    /// Gives the records of the whole lines within the first `most` bytes to `take`, and gives back how
    /// long those lines are. A line that is not the writer's is skipped.
    pub fn read(&self, most: u64, mut take: impl FnMut(Record)) -> u64 {
        let Ok(file) = File::open(&self.path) else {
            return 0;
        };
        let old = self
            .path
            .parent()
            .is_some_and(|dir| dir.ends_with(OLD_FOLDER));
        let mut file = BufReader::new(file.take(most));
        let (mut line, mut read) = (Vec::new(), 0);
        loop {
            line.clear();
            match file
                .by_ref()
                .take(LINE_MAX_BYTES)
                .read_until(b'\n', &mut line)
            {
                Ok(1..) if line.ends_with(b"\n") => {}
                // The end, a line still being written, or a file that is not the writer's.
                _ => return read,
            }
            read += line.len() as u64;
            if old {
                Record::from_json(&line).into_iter().for_each(&mut take);
            } else {
                decode_line(&line).into_iter().flatten().for_each(&mut take);
            }
        }
    }
}

/// The segments of the store in `dir`, the oldest first; none when there is no store.
pub fn segments(dir: &Path) -> io::Result<Vec<Segment>> {
    let mut found = Vec::new();
    find_segments(dir, |segment| found.push(segment))?;
    found.sort();
    Ok(found)
}

/// Gives the segments of the store in `dir` to `take`, in no order.
fn find_segments(dir: &Path, mut take: impl FnMut(Segment)) -> io::Result<()> {
    for folder in [FOLDER, OLD_FOLDER] {
        match fs::read_dir(dir.join(folder)) {
            Ok(entries) => {
                let found = entries.filter_map(|entry| Segment::find(&entry.ok()?, folder));
                found.for_each(&mut take);
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Gives every unexpired record of the store in `dir` to `take`, oldest segment first.
fn each(dir: &Path, limits: Limits, now_ms: u64, mut take: impl FnMut(Record)) {
    let age = u64::try_from(limits.max_age.as_millis()).unwrap_or(u64::MAX);
    let cutoff = now_ms.saturating_sub(age);
    let mut left = limits.trace_bytes;
    let mut newest = BTreeSet::new();
    let found = find_segments(dir, |segment| {
        newest.insert(segment);
        if newest.len() > SEGMENTS_MAX {
            newest.pop_first();
        }
    });
    if found.is_err() {
        return;
    }
    for segment in newest {
        if segment.first_ms > cutoff {
            left -= segment.read(left, &mut take);
        }
    }
}

/// The duration of a first word or a first token, if the record is that event.
fn first(record: &Record, operations: &[&str]) -> Option<u64> {
    let event = record.severity.is_some() && record.outcome.is_none();
    (event && operations.contains(&record.operation.name()))
        .then_some(record.duration_ns)
        .flatten()
}

fn failed(record: &Record) -> bool {
    !matches!(record.outcome, None | Some(Outcome::Ok | Outcome::Cancelled))
}

#[derive(Default)]
struct Summary {
    start: u64,
    /// The root: its operation and duration, the outcome and the error kind.
    root: Option<Value>,
    spans: u64,
    errors: u64,
    retries: u64,
    first_word: Option<u64>,
}

#[derive(Default)]
struct Mean {
    sum: f64,
    count: u64,
}

impl Mean {
    fn add(&mut self, ns: u64) {
        self.sum += ns as f64 / NS;
        self.count += 1;
    }
}

fn chart(points: &BTreeMap<u64, Mean>) -> Vec<Value> {
    points
        .iter()
        .map(|(at, mean)| json!([at, mean.sum / mean.count as f64]))
        .collect()
}

/// The newest traces, the charts of the last `days` that come from records, and the writer's
/// counters. Times are UTC milliseconds, durations nanoseconds, chart values in the unit of the
/// instrument.
pub fn overview(dir: &Path, now_ms: u64, days: u64) -> Value {
    overview_with(dir, Limits::default(), now_ms, days)
}

/// [`overview`] with the limits of the tests.
pub fn overview_with(dir: &Path, limits: Limits, now_ms: u64, days: u64) -> Value {
    let span = Duration::from_secs(days.clamp(1, 14) * 86_400).as_millis() as u64;
    let from = now_ms.saturating_sub(span);
    let bucket = span / POINTS;
    let mut traces: HashMap<[u8; 16], Summary> = HashMap::new();
    let (mut wait, mut word) = (BTreeMap::new(), BTreeMap::new());
    let mut errors: BTreeMap<u64, u64> = BTreeMap::new();
    let mut kinds: BTreeMap<(&str, &str, &str), u64> = BTreeMap::new();
    each(dir, limits, now_ms, |record| {
        let ms = record.ts / 1_000_000;
        let at = ms - ms % bucket;
        let shown = (from..=now_ms).contains(&ms);
        let is_span = record.severity.is_none();
        let first_word = first(&record, &ENTRIES);
        if shown {
            if let Some(ns) = first_word {
                word.entry(at).or_insert_with(Mean::default).add(ns);
            }
            if let (true, QUEUE, Some(ns)) =
                (is_span, record.operation.name(), record.duration_ns)
            {
                wait.entry(at).or_insert_with(Mean::default).add(ns);
            }
            if is_span && failed(&record) {
                *errors.entry(at).or_default() += 1;
                let key = (
                    record.component(),
                    record.outcome.map_or("", |o| o.word()),
                    record.error_kind.map_or("", |k| k.word()),
                );
                *kinds.entry(key).or_default() += 1;
            }
        }
        let Some((trace, _)) = record.trace else {
            return;
        };
        let summary = traces.entry(trace).or_default();
        summary.first_word = summary.first_word.or(first_word);
        if !is_span {
            return;
        }
        if summary.spans == 0 || record.ts < summary.start {
            summary.start = record.ts;
        }
        summary.spans += 1;
        summary.errors += u64::from(failed(&record));
        summary.retries += u64::from(record.attempt.is_some_and(|n| n > 1));
        if record.parent.is_none() {
            summary.root = Some(json!({
                "component": record.component(),
                "operation": record.operation.name(),
                "duration_ns": record.duration_ns,
                "outcome": record.outcome.map(|o| o.word()),
                "error_kind": record.error_kind.map(|k| k.word()),
            }));
        }
    });
    let mut list: Vec<_> = traces
        .into_iter()
        .filter(|(_, s)| s.spans > 0 && (from..=now_ms).contains(&(s.start / 1_000_000)))
        .collect();
    let total = list.len();
    list.sort_unstable_by(|a, b| (b.1.start, b.0).cmp(&(a.1.start, a.0)));
    list.truncate(LIST_MAX);
    let list: Vec<Value> = list
        .into_iter()
        .map(|(trace, s)| {
            json!({
                "id": hex(&trace),
                "start_ms": s.start / 1_000_000,
                "root": s.root,
                "spans": s.spans,
                "errors": s.errors,
                "retries": s.retries,
                "first_word_ns": s.first_word,
            })
        })
        .collect();
    let (written, dropped) = read_counters(&dir.join(COUNTERS_FILE));
    let of = |i: instrument::Instrument, points: Vec<Value>| json!({ "unit": i.unit, "kind": i.kind.word(), "points": points });
    json!({
        "traces": list,
        "total": total,
        "charts": {
            instrument::QUEUE_WAIT.name: of(instrument::QUEUE_WAIT, chart(&wait)),
            instrument::CLIENT_FIRST_WORD.name: of(instrument::CLIENT_FIRST_WORD, chart(&word)),
            instrument::ERRORS.name: of(
                instrument::ERRORS,
                errors.iter().map(|(at, n)| json!([at, n])).collect(),
            ),
        },
        "errors": kinds.iter().map(|((component, outcome, kind), n)| json!({
            "component": component,
            "outcome": outcome,
            "error_kind": Some(kind).filter(|k| !k.is_empty()),
            "count": n,
        })).collect::<Vec<_>>(),
        "written": written,
        "dropped": dropped,
    })
}

/// One trace as the rows of its tree, a parent before its children; `None` when the store has no
/// span of it. A span whose parent was never stored hangs below a row with `missing`.
pub fn trace(dir: &Path, now_ms: u64, id: &str) -> Option<Value> {
    trace_with(dir, Limits::default(), now_ms, id)
}

/// [`trace`] with the limits of the tests.
pub fn trace_with(dir: &Path, limits: Limits, now_ms: u64, id: &str) -> Option<Value> {
    let wanted: [u8; 16] = super::context::id(id)?;
    let mut spans: Vec<Record> = Vec::new();
    let mut total = 0usize;
    let (mut first_word, mut first_token) = (None, None);
    each(dir, limits, now_ms, |record| {
        if record.trace.is_none_or(|(trace, _)| trace != wanted) {
            return;
        }
        first_word = first_word.or(first(&record, &ENTRIES));
        first_token = first_token.or(first(&record, &[ENGINE]));
        if record.severity.is_none() {
            total += 1;
            if spans.len() < SPANS_MAX {
                spans.push(record);
            } else if record.parent.is_none() && spans.iter().all(|span| span.parent.is_some()) {
                // Keep the stored root even when children filled the detail view first.
                spans[SPANS_MAX - 1] = record;
            }
        }
    });
    spans.sort_by_key(|s| s.ts);
    let start = spans.first()?.ts;
    let own = |s: &Record| s.trace.map(|(_, span)| span).unwrap_or_default();
    let mut by_id: HashMap<[u8; 8], usize> = HashMap::new();
    for (at, span) in spans.iter().enumerate() {
        by_id.entry(own(span)).or_insert(at);
    }
    // The children of a stored span by its index, and of a missing one by its ID, in order of start.
    let mut below: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut lost: Vec<([u8; 8], Vec<usize>)> = Vec::new();
    let mut tops: Vec<Result<usize, usize>> = Vec::new();
    for (at, span) in spans.iter().enumerate() {
        match span.parent {
            None => tops.push(Ok(at)),
            Some(parent) => match by_id.get(&parent) {
                Some(up) => below.entry(*up).or_default().push(at),
                None => match lost.iter_mut().find(|(id, _)| *id == parent) {
                    Some((_, children)) => children.push(at),
                    None => {
                        tops.push(Err(lost.len()));
                        lost.push((parent, vec![at]));
                    }
                },
            },
        }
    }
    let mut rows = Vec::new();
    let mut seen = vec![false; spans.len()];
    let mut walk = |from: usize, depth: usize, rows: &mut Vec<Value>| {
        let mut stack = vec![(from, depth)];
        while let Some((at, depth)) = stack.pop() {
            if std::mem::replace(&mut seen[at], true) {
                continue;
            }
            rows.push(row(&spans[at], start, depth));
            let children = below.get(&at).map(Vec::as_slice).unwrap_or_default();
            stack.extend(children.iter().rev().map(|child| (*child, depth + 1)));
        }
    };
    for top in tops {
        match top {
            Ok(at) => walk(at, 0, &mut rows),
            Err(gone) => {
                rows.push(json!({ "missing": true, "depth": 0, "span_id": hex(&lost[gone].0) }));
                for child in &lost[gone].1 {
                    walk(*child, 1, &mut rows);
                }
            }
        }
    }
    // Spans that name each other as parents hang below nothing; they are shown all the same.
    for at in 0..spans.len() {
        walk(at, 0, &mut rows);
    }
    let waits: Vec<u64> = spans
        .iter()
        .filter(|s| s.operation.name() == QUEUE)
        .filter_map(|s| s.duration_ns)
        .collect();
    let wait = waits.iter().fold(0u64, |sum, ns| sum.saturating_add(*ns));
    Some(json!({
        "id": hex(&wanted),
        "start_ms": start / 1_000_000,
        "spans": rows,
        "total": total,
        "first_word_ns": first_word,
        "engine_first_token_ns": first_token,
        "queue_wait_ns": (!waits.is_empty()).then_some(wait),
    }))
}

fn row(span: &Record, start: u64, depth: usize) -> Value {
    json!({
        "depth": depth,
        "span_id": span.trace.map(|(_, id)| hex(&id)),
        "component": span.component(),
        "operation": span.operation.name(),
        "offset_ns": span.ts - start,
        "duration_ns": span.duration_ns,
        "outcome": span.outcome.map(|o| o.word()),
        "error_kind": span.error_kind.map(|k| k.word()),
        "attempt": span.attempt,
        "bytes": span.bytes,
        "count": span.count,
    })
}
