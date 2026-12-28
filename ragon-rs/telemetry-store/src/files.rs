//! The files: `otlp/traces-<ms>-<number>.jsonl` and `otlp/logs-<ms>-<number>.jsonl`, one batch on each
//! line, and `counters.json`. The OTLP file format has one signal in a file, so spans and events are two
//! sets. The time in a name is the writer's clock when the segment was begun.
//!
//! Room is made before a write: expired segments go first, then the oldest, open ones and those in
//! `traces/` of the writer before this one among them. What still does not fit is dropped, not the limit.

use crate::counters::Counters;
use crate::{Batch, Limits, fault};
use ragon_log::telemetry::otlp::encode_batch;
use ragon_log::telemetry::view::{FOLDER, SIGNALS, Segment, segments};
use ragon_log::telemetry::{Drops, private_dir, reason};
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How often the diagnostics directory is measured again: others write there too.
const MEASURE_MS: u64 = 60_000;

pub(crate) fn now_ms() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The one writer of a folder; whoever makes it holds the folder's lock. A write that fails is counted
/// and does not end it: the next one tries again. Every method waits for the disk.
pub struct FileWriter {
    dir: PathBuf,
    limits: Limits,
    counters: Counters,
    /// The open segment of spans and that of events.
    open: [Option<(File, Segment)>; 2],
    /// The other segments, the oldest first.
    closed: Vec<Segment>,
    /// The number of the next segment. Those of one life never repeat, also when every file is gone.
    next: u64,
    /// The diagnostics directory without the segments, when last measured.
    others: u64,
    measured_ms: Option<u64>,
}

impl FileWriter {
    /// Reads the counters and the names of the segments. It removes nothing: [`FileWriter::expire`] does.
    pub fn open(dir: &Path, limits: Limits, _now_ms: u64) -> io::Result<FileWriter> {
        private_dir(&dir.join(FOLDER))?;
        let closed = segments(dir)?;
        let last = closed.iter().map(|s| s.number).max().unwrap_or(0);
        Ok(FileWriter {
            dir: dir.to_path_buf(),
            limits,
            counters: Counters::open(dir)?,
            open: [None, None],
            closed,
            next: last.saturating_add(1),
            others: 0,
            measured_ms: None,
        })
    }

    /// Stores the batch and gives back the lines that were stored, without their newline: at most one of
    /// spans and one of events. Records of a line that could not be stored are counted by the reason.
    pub fn write(&mut self, batch: &Batch, now_ms: u64) -> Vec<String> {
        let (spans, events) = encode_batch(&batch.records);
        let span_count = batch.records.iter().filter(|r| r.is_span()).count();
        let counts = [span_count, batch.records.len() - span_count];
        let mut stored = Vec::new();
        for (kind, line) in [spans, events].into_iter().enumerate() {
            let Some(mut line) = line else { continue };
            line.push('\n');
            let records = counts[kind] as u64;
            match self.append(kind, line.as_bytes(), now_ms) {
                Ok(true) => {
                    self.counters.wrote(records);
                    line.pop();
                    stored.push(line);
                }
                Ok(false) => self.count(reason::STORAGE_FULL, records),
                Err(e) => {
                    fault(format_args!("{}: {e}", self.dir.display()));
                    // Half the line may be on the disk, so the next one gets a new segment.
                    self.close_segment(kind);
                    self.count(reason::STORAGE_ERROR, records);
                }
            }
        }
        stored
    }

    /// Stores one line in one write; `false` when there is no room for it.
    fn append(&mut self, kind: usize, line: &[u8], now_ms: u64) -> io::Result<bool> {
        let needed = line.len() as u64;
        self.close_full(kind, needed, now_ms);
        if !self.make_room(needed, now_ms)? {
            return Ok(false);
        }
        if self.open[kind].is_none() {
            self.open[kind] = Some(self.begin(SIGNALS[kind], now_ms)?);
        }
        if let Some((file, segment)) = &mut self.open[kind] {
            file.write_all(line)?;
            segment.bytes += needed;
        }
        Ok(true)
    }

    fn begin(&mut self, signal: &str, now_ms: u64) -> io::Result<(File, Segment)> {
        let number = self.next;
        let name = format!("{signal}-{now_ms:013}-{number:06}.jsonl");
        let segment = Segment {
            first_ms: now_ms,
            number,
            path: self.dir.join(FOLDER).join(name),
            bytes: 0,
        };
        let mut options = OpenOptions::new();
        options.append(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(&segment.path)?;
        self.next = number.saturating_add(1);
        Ok((file, segment))
    }

    /// Closes the open segment, at the size it has on the disk. An empty one is removed: a full disk would
    /// leave one for every batch.
    fn close_segment(&mut self, kind: usize) {
        let Some((file, mut segment)) = self.open[kind].take() else {
            return;
        };
        drop(file);
        segment.bytes = fs::metadata(&segment.path).map_or(segment.bytes, |m| m.len());
        if segment.bytes > 0 || fs::remove_file(&segment.path).is_err() {
            self.closed.push(segment);
            self.closed.sort();
        }
    }

    /// Closes the open segment if `needed` bytes more are too many for it, or it is old enough.
    fn close_full(&mut self, kind: usize, needed: u64, now_ms: u64) {
        let full = self.open[kind].as_ref().is_some_and(|(_, segment)| {
            let age = Duration::from_millis(now_ms.saturating_sub(segment.first_ms));
            segment.bytes + needed > self.limits.segment_bytes || age >= self.limits.segment_age
        });
        if full {
            self.close_segment(kind);
        }
    }

    /// Makes room for `needed` bytes under both limits; `false` when it cannot. An error is a segment that
    /// has to go and stays.
    fn make_room(&mut self, needed: u64, now_ms: u64) -> io::Result<bool> {
        let due = |at| now_ms < at || now_ms - at >= MEASURE_MS;
        if self.measured_ms.is_none_or(due) {
            self.measured_ms = Some(now_ms);
            // `dir` is a folder of the diagnostics directory.
            let all = size_of_tree(self.dir.parent().unwrap_or(&self.dir));
            self.others = all.saturating_sub(self.bytes());
        }
        self.remove_expired(now_ms)?;
        loop {
            let bytes = self.bytes() + needed;
            if bytes <= self.limits.trace_bytes
                && self.others + bytes <= self.limits.diagnostics_bytes
            {
                return Ok(true);
            }
            if let Some(kind) = self.oldest_open() {
                self.close_segment(kind);
            }
            if self.closed.is_empty() {
                return Ok(false);
            }
            self.remove_oldest(reason::EVICTED)?;
        }
    }

    /// The kind of the open segment that is older than every other one, if one is.
    fn oldest_open(&self) -> Option<usize> {
        let open = |kind: &usize| self.open[*kind].as_ref().map(|(_, segment)| segment);
        let kind = (0..self.open.len())
            .filter(|kind| open(kind).is_some())
            .min_by_key(open)?;
        let closed = self.closed.first();
        closed
            .is_none_or(|first| open(&kind) < Some(first))
            .then_some(kind)
    }

    /// What the segments have, the old ones in `traces/` included.
    fn bytes(&self) -> u64 {
        let open = self.open.iter().flatten().map(|(_, segment)| segment);
        open.chain(&self.closed).map(|segment| segment.bytes).sum()
    }

    fn remove_expired(&mut self, now_ms: u64) -> io::Result<()> {
        let age = u64::try_from(self.limits.max_age.as_millis()).unwrap_or(u64::MAX);
        let cutoff = now_ms.saturating_sub(age);
        while self.closed.first().is_some_and(|s| s.first_ms <= cutoff) {
            self.remove_oldest(reason::EXPIRED)?;
        }
        Ok(())
    }

    fn remove_oldest(&mut self, reason: &'static str) -> io::Result<()> {
        let segment = &self.closed[0];
        let mut records = 0;
        segment.read(u64::MAX, |_| records += 1);
        match fs::remove_file(&segment.path) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        self.closed.remove(0);
        self.count(reason, records);
        Ok(())
    }

    /// Counts `n` records that were dropped before they came here.
    pub fn count(&mut self, reason: &'static str, n: u64) {
        self.counters.count(reason, n);
    }

    /// Counts what a producer lost and gives back what of it was not counted before. With `producer` the
    /// totals are those since its start, without one they are new.
    pub fn count_reported(&mut self, producer: Option<String>, totals: Drops) -> Drops {
        self.counters.count_reported(producer, totals)
    }

    /// Removes the segments whose records are older than the limit.
    pub fn expire(&mut self, now_ms: u64) {
        for kind in 0..self.open.len() {
            self.close_full(kind, 0, now_ms);
        }
        if let Err(e) = self.remove_expired(now_ms) {
            fault(format_args!("{}: {e}", self.dir.display()));
        }
    }

    /// Replaces `counters.json`, if a count changed since.
    pub fn save_counters(&mut self) -> io::Result<()> {
        self.counters.save()
    }

    /// Saves the counters and closes the segments.
    pub fn close(mut self) -> io::Result<()> {
        self.save_counters()
    }
}

/// The bytes of the files below `dir`; links are not followed.
fn size_of_tree(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(m) if m.is_dir() => size_of_tree(&entry.path()),
            Ok(m) if m.is_file() => m.len(),
            _ => 0,
        })
        .sum()
}
