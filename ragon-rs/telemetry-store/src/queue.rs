//! The queue between the endpoints and the files, and the batches it gives out.

use ragon_log::telemetry::Record;

/// The records of one write: at most 64, or 60 KiB of lines, or what came within a second.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Batch {
    pub records: Vec<Record>,
}

/// The queue has no room for the record that was offered. It was not taken; the caller counts it as
/// `queue_full`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Full;

/// A queue of records, bounded in bytes and in number. A record weighs what it has as one OTLP message
/// ([`ragon_log::telemetry::otlp::encode`]). Every method takes `&self`: the endpoints offer while the
/// writer waits.
pub struct Queue {}

impl Queue {
    pub fn new(_max_bytes: usize, _max_records: usize) -> Queue {
        todo!("the queue")
    }

    /// Like [`Queue::new`], with the batch limits given instead of 60 KiB and 64 records.
    pub fn with_batch_limits(
        _max_bytes: usize,
        _max_records: usize,
        _batch_max_bytes: usize,
        _batch_max_records: usize,
    ) -> Queue {
        todo!("the queue")
    }

    /// Takes the record, or refuses it at once. Nothing waits here and nothing older is thrown out. A
    /// closed queue is full.
    pub fn offer(&self, _record: Record) -> Result<(), Full> {
        todo!("the queue")
    }

    /// The next batch, in the order of the offers: when it is whole, or a second after its first record
    /// was offered. After [`Queue::close`] what is left comes at once, then `None`.
    pub async fn next_batch(&self) -> Option<Batch> {
        todo!("the queue")
    }

    /// Takes no more records.
    pub fn close(&self) {
        todo!("the queue")
    }
}
