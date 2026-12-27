//! The files: `otlp/traces-<ms>-<number>.jsonl` and `otlp/logs-<ms>-<number>.jsonl`, one batch on each
//! line, and `counters.json`. The OTLP file format has one signal in a file, so spans and events are two
//! sets. The time in a name is the writer's clock when the segment was made.

use crate::{Batch, Limits};
use ragon_log::telemetry::Drops;
use std::io;
use std::path::Path;

/// The one writer of a folder; whoever makes it holds the folder's lock. A write that fails is counted
/// and does not end it: the next one tries again.
pub struct FileWriter {}

impl FileWriter {
    /// Reads the counters and the names of the segments. It removes nothing: [`FileWriter::expire`] does.
    pub fn open(_dir: &Path, _limits: Limits, _now_ms: u64) -> io::Result<FileWriter> {
        todo!("the files")
    }

    /// Stores the batch and gives back the lines that were stored, without their newline: at most one of
    /// spans and one of events. Records of a line that could not be stored are counted by the reason.
    pub fn write(&mut self, _batch: &Batch, _now_ms: u64) -> Vec<String> {
        todo!("the files")
    }

    /// Counts `n` records that were dropped before they came here.
    pub fn count(&mut self, _reason: &'static str, _n: u64) {
        todo!("the files")
    }

    /// Counts what a producer lost and gives back what of it was not counted before. With `producer` the
    /// totals are those since its start, without one they are new.
    pub fn count_reported(&mut self, _producer: Option<String>, _totals: Drops) -> Drops {
        todo!("the files")
    }

    /// Removes the segments whose records are older than the limit.
    pub fn expire(&mut self, _now_ms: u64) {
        todo!("the files")
    }

    /// Replaces `counters.json`, if a count changed since.
    pub fn save_counters(&mut self) -> io::Result<()> {
        todo!("the files")
    }

    /// Saves the counters and closes the segments.
    pub fn close(self) -> io::Result<()> {
        todo!("the files")
    }
}
