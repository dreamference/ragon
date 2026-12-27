//! The records as OTLP JSON: a span is a span of `TracesData`, an event a log record of `LogsData`, and a
//! producer's report of what it lost is a sum of `MetricsData` (specs/DREAMFERENCE_OBSERVABILITY.md §2.1).
//!
//! The one encoder of senders, store and exporter, and the one decoder of the store and its readers. The
//! decoder is no general OTLP receiver. It reads a [`Record`] out of the message and takes the message only
//! if it is exactly how that record is written, in any order of keys, attributes and points: a name that
//! is not in the tables, free text or one field more is refused. The shared cases are
//! `ragon-rs/vectors/logging/telemetry-otlp-v1.json`.

use super::{Drops, Record};

/// The one metric that a producer sends.
pub const DROPPED: &str = "ragon.telemetry.dropped";

/// What one message of a sender says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    Record(Record),
    /// What a producer dropped, by reason: since its start, under its name, or since its last report.
    Dropped {
        /// Set exactly when `cumulative` is.
        producer: Option<String>,
        totals: Drops,
        cumulative: bool,
    },
}

/// One message as one OTLP object, without a newline.
pub fn encode(_message: &Message) -> String {
    todo!("the encoding")
}

/// The records as `(TracesData, LogsData)`, each without a newline and `None` without a record of its
/// kind. Records of one component keep their order.
///
/// A span has an end and no duration, so one that would end after the last time there is (in 2554) ends
/// at that time.
pub fn encode_batch(_records: &[Record]) -> (Option<String>, Option<String>) {
    todo!("the encoding")
}

/// Reads one message, or refuses it: exactly one record or one report, and nothing else.
pub fn decode(_text: &[u8]) -> Option<Message> {
    todo!("the encoding")
}

/// Reads one line of a stored file: records of one kind, one or more.
pub fn decode_line(_line: &[u8]) -> Option<Vec<Record>> {
    todo!("the encoding")
}

