//! One generation: the queue, the sender, and the watch that ends it.

use std::collections::VecDeque;
use std::io::{BufRead, Read};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ragon_log::telemetry::LINE_MAX_BYTES;

use crate::Refusal;
use crate::net::Net;
use crate::otlp::{Item, Metrics, bodies};
use crate::policy::{Policy, Stamp};
use crate::settings::Settings;
use crate::wire::{Guard, MOVED, post, tls_config};

/// How often the policy is read while a generation runs.
pub const WATCH: Duration = Duration::from_millis(100);
/// How long records are gathered into one batch.
pub const GATHER: Duration = Duration::from_secs(5);
/// The longest pause after a refusal.
const PAUSE_MAX: Duration = Duration::from_secs(300);
pub const QUEUE_MAX: usize = 4096;
const BATCH_MAX: usize = 512;
/// A clock that went back further than this makes every time uncertain.
const CLOCK_BACK: Duration = Duration::from_secs(1);
/// How long a cut waits for the sender to let go of the socket.
const CLOSE_MAX: Duration = Duration::from_secs(1);

pub fn now_ns() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

/// The next line of the store, or `None` when it went away. A longer one than the store writes comes in
/// pieces, which are no records.
pub fn next_line(from: &mut impl BufRead) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    let read = from
        .by_ref()
        .take(LINE_MAX_BYTES)
        .read_until(b'\n', &mut line);
    if line.ends_with(b"\n") {
        line.pop();
    }
    read.ok().filter(|n| *n > 0).map(|_| line)
}

#[derive(Default)]
struct State {
    /// Why the generation ended; once set it stays.
    ended: Option<String>,
    queue: VecDeque<Item>,
    /// The socket of the send that is running.
    socket: Option<TcpStream>,
    counts: Counts,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Records in batches of which the collector took every signal.
    pub sent: u64,
    /// Records of a batch that was refused, or that found the queue full.
    pub dropped: u64,
    /// Lines that are no records, records that do not say that their turn may leave, and records
    /// from before this generation.
    pub not_admitted: u64,
}

pub struct Generation {
    pub settings: Settings,
    stamp: Stamp,
    /// UTC Unix time; no record from before it is taken.
    since: u64,
    started: Instant,
    state: Mutex<State>,
    changed: Condvar,
}

impl Generation {
    pub fn begin(settings: Settings, stamp: Stamp) -> Arc<Generation> {
        Arc::new(Generation {
            settings,
            stamp,
            since: now_ns(),
            started: Instant::now(),
            state: Mutex::default(),
            changed: Condvar::new(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn counts(&self) -> Counts {
        self.state().counts
    }

    pub fn queued(&self) -> usize {
        self.state().queue.len()
    }

    pub fn ended(&self) -> Option<String> {
        self.state().ended.clone()
    }

    /// Ends the generation: the open connection is reset, the queue is gone, and neither can come
    /// back. When this returns, nothing more is sent.
    pub fn cut(&self, why: &str) {
        let mut state = self.state();
        state.ended.get_or_insert_with(|| why.to_string());
        state.counts.dropped += state.queue.len() as u64;
        state.queue = VecDeque::new();
        if let Some(socket) = &state.socket {
            let _ = socket.shutdown(Shutdown::Both);
        }
        self.changed.notify_all();
        // The sender wakes and closes the socket, which throws away what the kernel still held.
        let _ = self
            .changed
            .wait_timeout_while(state, CLOSE_MAX, |s| s.socket.is_some());
    }

    /// Takes the records of one line of the store.
    pub fn take(&self, line: &[u8]) {
        let now = now_ns();
        let items = Item::read(line);
        let mut state = self.state();
        if state.ended.is_some() {
            return;
        }
        let Some(items) = items else {
            state.counts.not_admitted += 1;
            return;
        };
        for item in items {
            if !(item.exportable && (self.since..=now).contains(&item.ts)) {
                state.counts.not_admitted += 1;
                continue;
            }
            if state.queue.len() >= QUEUE_MAX {
                state.queue.pop_front();
                state.counts.dropped += 1;
            }
            state.queue.push_back(item);
        }
    }

    /// Takes lines until the store goes away, which ends the generation.
    pub fn read_from(&self, mut from: impl BufRead) {
        while let Some(line) = next_line(&mut from) {
            self.take(&line);
        }
        self.cut("the telemetry writer ended");
    }

    /// Whether the permission this generation began with still stands; ends it if not.
    fn permitted(&self, policy: &dyn Policy) -> bool {
        let why = match policy.read() {
            Err(closed) => closed.to_string(),
            Ok((settings, stamp)) if settings != self.settings || stamp != self.stamp => {
                "the configuration changed".to_string()
            }
            Ok(_) if self.clock_went_back() => "the clock was set back".to_string(),
            Ok(_) => return self.ended().is_none(),
        };
        self.cut(&why);
        false
    }

    fn clock_went_back(&self) -> bool {
        let elapsed = u64::try_from(self.started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let expected = self.since.saturating_add(elapsed);
        now_ns().saturating_add(CLOCK_BACK.as_nanos() as u64) < expected
    }

    /// Reads the policy every [`WATCH`] until the generation ends.
    pub fn watch(&self, policy: &dyn Policy) {
        while self.permitted(policy) {
            self.sleep(WATCH);
        }
    }

    /// Waits, but not beyond the end of the generation.
    fn sleep(&self, time: Duration) {
        let state = self.state();
        let _ = self
            .changed
            .wait_timeout_while(state, time, |s| s.ended.is_none());
    }

    /// Sends a batch every `gather` until the generation ends. `say` is told of each change.
    pub fn send(&self, net: &dyn Net, policy: &dyn Policy, gather: Duration, say: &dyn Fn(&str)) {
        let tls = match tls_config(&self.settings) {
            Ok(tls) => tls,
            Err(why) => return self.cut(&why),
        };
        let mut metrics = Metrics::new(self.since);
        let mut last: Option<Result<(), Refusal>> = None;
        let mut pause = gather;
        loop {
            self.sleep(pause);
            let batch: Vec<Item> = {
                let mut state = self.state();
                if state.ended.is_some() {
                    return;
                }
                let n = state.queue.len().min(BATCH_MAX);
                state.queue.drain(..n).collect()
            };
            if batch.is_empty() {
                continue;
            }
            let mut result = Ok(());
            for (signal, body) in bodies(&batch, &mut metrics, now_ns()) {
                if !self.permitted(policy) {
                    self.state().counts.dropped += batch.len() as u64;
                    return;
                }
                result = post(net, self, &tls, &self.settings, signal, &body);
                if result.is_err() {
                    break;
                }
                if signal == "metrics" {
                    metrics.acknowledge();
                }
            }
            if result == Err(Refusal::Moved) {
                policy.moved(&self.settings);
                self.cut(MOVED);
            }
            let mut state = self.state();
            if state.ended.is_some() {
                state.counts.dropped += batch.len() as u64;
                return;
            }
            // Drained records are tried once. Only the cumulative metric state can carry over.
            match result {
                Ok(()) => {
                    state.counts.sent += batch.len() as u64;
                    let more = state.queue.len() >= BATCH_MAX;
                    pause = if more { Duration::ZERO } else { gather };
                }
                Err(_) => {
                    state.counts.dropped += batch.len() as u64;
                    pause = (pause.max(gather) * 2).min(PAUSE_MAX);
                }
            }
            drop(state);
            if last.as_ref() != Some(&result) {
                match &result {
                    Ok(()) => say("sending"),
                    Err(why) => say(&format!("refused: {why}")),
                }
                last = Some(result);
            }
        }
    }
}

impl Guard for Generation {
    fn stands(&self) -> bool {
        self.state().ended.is_none()
    }

    fn open(&self, stream: &TcpStream) -> bool {
        let mut state = self.state();
        if state.ended.is_some() {
            return false;
        }
        // Without a second handle a cut could not reach the connection, so it is not used.
        state.socket = stream.try_clone().ok();
        state.socket.is_some()
    }

    fn close(&self) {
        self.state().socket = None;
        self.changed.notify_all();
    }
}
