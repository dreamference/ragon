//! The files: `otlp/traces-<ms>-<number>.jsonl` and `otlp/logs-<ms>-<number>.jsonl`, one batch on each
//! line, and `counters.json`. The OTLP file format has one signal in a file, so spans and events are two
//! sets. The time in a name is the writer's clock when the segment was made.

use crate::counters::Counters;
use crate::{Batch, Limits, fault};
use ragon_log::telemetry::otlp::encode_batch;
use ragon_log::telemetry::{Drops, Record, private_dir, reason};
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const FOLDER: &str = "otlp";
const TRACES: usize = 0;
const NAMES: [&str; 2] = ["traces", "logs"];

pub(crate) fn now_ms() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The one writer of a folder; whoever makes it holds the folder's lock. A write that fails is counted
/// and does not end it: the next one tries again.
pub struct FileWriter {
    folder: PathBuf,
    /// The open segment of spans and that of events.
    open: [Option<File>; 2],
    counters: Counters,
}

impl FileWriter {
    /// Reads the counters and the names of the segments. It removes nothing: [`FileWriter::expire`] does.
    pub fn open(dir: &Path, _limits: Limits, _now_ms: u64) -> io::Result<FileWriter> {
        let folder = dir.join(FOLDER);
        private_dir(&folder)?;
        Ok(FileWriter {
            folder,
            open: [None, None],
            counters: Counters::open(dir)?,
        })
    }

    /// Stores the batch and gives back the lines that were stored, without their newline: at most one of
    /// spans and one of events. Records of a line that could not be stored are counted by the reason.
    pub fn write(&mut self, batch: &Batch, now_ms: u64) -> Vec<String> {
        let (spans, events) = encode_batch(&batch.records);
        let mut stored = Vec::new();
        for (kind, line) in [spans, events].into_iter().enumerate() {
            let Some(mut line) = line else { continue };
            let of_kind = |r: &&Record| r.is_span() == (kind == TRACES);
            let records = batch.records.iter().filter(of_kind).count() as u64;
            line.push('\n');
            if let Err(e) = self.append(kind, line.as_bytes(), now_ms) {
                fault(format_args!("{}: {e}", self.folder.display()));
                // What is on the disk of it may be half a line, so the next one gets a new file.
                self.open[kind] = None;
                self.count(reason::STORAGE_ERROR, records);
                continue;
            }
            self.counters.wrote(records);
            line.pop();
            stored.push(line);
        }
        stored
    }

    /// One write for each line.
    fn append(&mut self, kind: usize, line: &[u8], now_ms: u64) -> io::Result<()> {
        if self.open[kind].is_none() {
            self.open[kind] = Some(self.segment(NAMES[kind], now_ms)?);
        }
        self.open[kind]
            .as_mut()
            .map_or(Ok(()), |file| file.write_all(line))
    }

    /// A new file, never one that is there.
    fn segment(&self, name: &str, now_ms: u64) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.append(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut number = 0;
        loop {
            let path = self
                .folder
                .join(format!("{name}-{now_ms:013}-{number:06}.jsonl"));
            match options.open(path) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => number += 1,
                opened => return opened,
            }
        }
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

    /// Removes the segments whose records are older than the limit. Not written yet: nothing is removed.
    pub fn expire(&mut self, _now_ms: u64) {}

    /// Replaces `counters.json`, if a count changed since.
    pub fn save_counters(&mut self) -> io::Result<()> {
        self.counters.save()
    }

    /// Saves the counters and closes the segments.
    pub fn close(mut self) -> io::Result<()> {
        self.save_counters()
    }
}
