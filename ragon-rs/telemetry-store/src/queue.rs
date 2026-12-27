// Copyright The OpenTelemetry Authors
// SPDX-License-Identifier: Apache-2.0
//
// Changed: translated to Rust and reduced from the OpenTelemetry Collector's `memory_queue.go` and
// `partition_batcher.go` (see THIRD_PARTY_NOTICES.md beside this crate's Cargo.toml). The queue and the
// batcher are one structure here, and a batch is cut from the queue only when it is handed over.

//! The queue between the endpoints and the files, and the batches it gives out.

use ragon_log::telemetry::Record;
use ragon_log::telemetry::otlp::{Message, encode};
use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::{Instant, timeout_at};

const BATCH_MAX_BYTES: usize = 60 * 1024;
const BATCH_MAX_RECORDS: usize = 64;
/// The longest a record waits for others to share its write.
const BATCH_WINDOW: Duration = Duration::from_secs(1);

/// The records of one write: at most 64, or 60 KiB as the queue weighs them, or what came within a
/// second.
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
/// writer waits. There is one writer: only one [`Queue::next_batch`] waits at a time.
pub struct Queue {
    max_bytes: usize,
    max_records: usize,
    batch_max_bytes: usize,
    batch_max_records: usize,
    state: Mutex<State>,
    /// A record came, or the queue was closed.
    changed: Notify,
}

#[derive(Default)]
struct State {
    waiting: VecDeque<Waiting>,
    /// What the waiting records weigh together.
    bytes: usize,
    closed: bool,
}

struct Waiting {
    record: Record,
    bytes: usize,
    since: Instant,
}

impl Queue {
    pub fn new(max_bytes: usize, max_records: usize) -> Queue {
        Queue::with_batch_limits(max_bytes, max_records, BATCH_MAX_BYTES, BATCH_MAX_RECORDS)
    }

    /// Like [`Queue::new`], with the batch limits given instead of 60 KiB and 64 records.
    ///
    /// # Panics
    /// If a batch limit is zero: every batch would be empty.
    pub fn with_batch_limits(
        max_bytes: usize,
        max_records: usize,
        batch_max_bytes: usize,
        batch_max_records: usize,
    ) -> Queue {
        assert!(batch_max_bytes > 0 && batch_max_records > 0);
        Queue {
            max_bytes,
            max_records,
            batch_max_bytes,
            batch_max_records,
            state: Mutex::default(),
            changed: Notify::new(),
        }
    }

    /// Takes the record, or refuses it at once. Nothing waits here and nothing older is thrown out. A
    /// closed queue is full.
    pub fn offer(&self, record: Record) -> Result<(), Full> {
        let message = Message::Record(record.clone());
        let bytes = encode(&message).len();
        let mut state = self.state();
        if state.closed
            || state.waiting.len() >= self.max_records
            || state.bytes + bytes > self.max_bytes
        {
            return Err(Full);
        }
        state.bytes += bytes;
        state.waiting.push_back(Waiting {
            record,
            bytes,
            since: Instant::now(),
        });
        drop(state);
        self.changed.notify_one();
        Ok(())
    }

    /// The next batch, in the order of the offers: when it is whole, or a second after its first record
    /// was offered. After [`Queue::close`] what is left comes at once, then `None`. The records leave the
    /// queue only with the answer, so a caller that stops waiting loses none.
    pub async fn next_batch(&self) -> Option<Batch> {
        loop {
            let due = {
                let mut state = self.state();
                let due = state.waiting.front().map(Waiting::due);
                let (records, whole) = self.first_batch(&state);
                if whole || state.closed || due.is_some_and(|due| due <= Instant::now()) {
                    return state.take(records);
                }
                due
            };
            // What came since the look above has left its notice, so this returns at once.
            match due {
                Some(due) => _ = timeout_at(due, self.changed.notified()).await,
                None => self.changed.notified().await,
            }
        }
    }

    /// Takes no more records.
    pub fn close(&self) {
        self.state().closed = true;
        self.changed.notify_one();
    }

    /// How many of the waiting records make the next batch, and whether no other can join them. A batch
    /// ends with the second of its first record, however late it is taken. A record that is over the byte
    /// limit by itself is a batch of its own.
    fn first_batch(&self, state: &State) -> (usize, bool) {
        let mut bytes = 0;
        for (records, next) in state.waiting.iter().enumerate() {
            bytes += next.bytes;
            let late = next.since >= state.waiting[0].due();
            let heavy = records > 0 && bytes > self.batch_max_bytes;
            if records == self.batch_max_records || heavy || late {
                return (records, true);
            }
        }
        let records = state.waiting.len();
        let whole = records == self.batch_max_records || bytes >= self.batch_max_bytes;
        (records, whole)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Waiting {
    /// When the batch that begins with this record ends.
    fn due(&self) -> Instant {
        self.since + BATCH_WINDOW
    }
}

impl State {
    /// Takes the first `records` out; `None` when that is none.
    fn take(&mut self, records: usize) -> Option<Batch> {
        let taken: Vec<Waiting> = self.waiting.drain(..records).collect();
        self.bytes -= taken.iter().map(|w| w.bytes).sum::<usize>();
        let records: Vec<Record> = taken.into_iter().map(|w| w.record).collect();
        (!records.is_empty()).then_some(Batch { records })
    }
}
