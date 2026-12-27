//! The producer's side: a bounded queue and one thread that sends it. [`Producer::emit`] takes a
//! lock that is never held over I/O, and returns; a full queue or an absent writer drops and counts.

use super::context::producer_id;
use super::otlp::{Message, encode};
use super::record::Record;
use super::{Drops, PRODUCER_QUEUE_MAX_BYTES, PRODUCER_QUEUE_MAX_RECORDS, frame, ipc, reason};
use std::collections::VecDeque;
use std::io::{self, ErrorKind, Write};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long an absent writer is left alone before the next attempt.
const RETRY: Duration = Duration::from_secs(1);

#[derive(Default)]
struct State {
    queue: VecDeque<Vec<u8>>,
    /// Bytes of the queue and of the record being sent.
    bytes: usize,
    sending: bool,
    closed: bool,
    dropped: Drops,
    /// Whether `dropped` holds more than the present connection was told.
    untold: bool,
}

impl State {
    fn drop_record(&mut self, reason: &'static str) {
        *self.dropped.entry(reason).or_default() += 1;
        self.untold = true;
    }
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// One component's way to the writer. With telemetry off it does nothing and owns nothing.
pub struct Producer {
    component: &'static str,
    shared: Option<Arc<Shared>>,
}

impl Producer {
    /// A producer for one component of [`super::OPERATIONS`]. `enabled` is the switch
    /// ([`super::enabled`]); `dir` is the writer's directory ([`super::default_dir`]).
    pub fn start(enabled: bool, component: &str, dir: &Path) -> Result<Producer, String> {
        let component = super::record::components()
            .into_iter()
            .find(|known| *known == component)
            .ok_or_else(|| format!("no telemetry is registered for component {component}"))?;
        if !enabled {
            return Ok(Producer {
                component,
                shared: None,
            });
        }
        let shared = Arc::new(Shared::default());
        let (theirs, dir) = (shared.clone(), dir.to_path_buf());
        let id = producer_id().map_err(|e| format!("telemetry: {e}"))?;
        std::thread::Builder::new()
            .name("telemetry-send".into())
            .spawn(move || send(&theirs, component, id, &dir))
            .map_err(|e| format!("telemetry: {e}"))?;
        Ok(Producer {
            component,
            shared: Some(shared),
        })
    }

    /// Queues one record and returns at once. `false`: telemetry is off, or it was dropped and
    /// counted. A record of another component is a mistake of the caller and is dropped too.
    pub fn emit(&self, record: &Record) -> bool {
        let Some(shared) = &self.shared else {
            return false;
        };
        let framed = frame(encode(&Message::Record(record.clone())).as_bytes());
        let mut state = shared.state();
        let refused = match &framed {
            _ if record.component() != self.component => Some(reason::NOT_AUTHORIZED),
            None => Some(reason::TOO_LARGE),
            Some(framed) => (state.queue.len() >= PRODUCER_QUEUE_MAX_RECORDS
                || state.bytes + framed.len() > PRODUCER_QUEUE_MAX_BYTES)
                .then_some(reason::QUEUE_FULL),
        };
        if let Some(reason) = refused {
            state.drop_record(reason);
        } else if let Some(framed) = framed {
            state.bytes += framed.len();
            state.queue.push_back(framed);
        }
        drop(state);
        shared.changed.notify_all();
        refused.is_none()
    }

    /// Records dropped here since the start, by reason.
    pub fn dropped(&self) -> Drops {
        self.shared
            .as_ref()
            .map(|shared| shared.state().dropped.clone())
            .unwrap_or_default()
    }

    /// Bytes and records waiting to be sent.
    pub fn queued(&self) -> (usize, usize) {
        self.shared.as_ref().map_or((0, 0), |shared| {
            let state = shared.state();
            (state.bytes, state.queue.len())
        })
    }

    /// Waits until the queue was sent or dropped, for at most `timeout`: for the end of a process,
    /// never inside a turn.
    pub fn flush(&self, timeout: Duration) -> bool {
        let Some(shared) = &self.shared else {
            return true;
        };
        let (_state, waited) = shared
            .changed
            .wait_timeout_while(shared.state(), timeout, |s| {
                s.sending || !s.queue.is_empty()
            })
            .unwrap_or_else(|e| e.into_inner());
        !waited.timed_out()
    }
}

impl Drop for Producer {
    /// Lets the thread go once it has sent what is queued; does not wait for it.
    fn drop(&mut self) {
        if let Some(shared) = &self.shared {
            shared.state().closed = true;
            shared.changed.notify_all();
        }
    }
}

type Wire = Option<Box<dyn Write + Send>>;

/// The frame that tells the writer what `producer` has dropped since its start. Totals under a name
/// of its own, so that they can be told to each connection again: whether the last one was read, or
/// died with them in its buffer, cannot be seen from here (tracker #1577).
fn report(producer: &str, drops: &Drops) -> Option<Vec<u8>> {
    let mut totals = drops.clone();
    totals.retain(|reason, _| reason::PRODUCER.contains(reason));
    if totals.is_empty() {
        return None;
    }
    let report = Message::Dropped {
        producer: Some(producer.to_owned()),
        totals,
        cumulative: true,
    };
    frame(encode(&report).as_bytes())
}

/// The connection of the sending thread.
struct Line<'a> {
    shared: &'a Shared,
    component: &'a str,
    /// Names this producer in its reports.
    id: String,
    dir: &'a Path,
    wire: Wire,
    retry_at: Instant,
}

impl Line<'_> {
    /// Sends the drop counts and then `next`. A connection the writer has closed since (it was
    /// restarted) is replaced once; one that stalled is given up.
    fn deliver(&mut self, next: Option<&[u8]>) -> bool {
        for _ in 0..2 {
            if self.wire.is_none() && Instant::now() >= self.retry_at {
                self.wire = ipc::connect(self.dir, self.component).ok();
                self.shared.state().untold = true;
                self.retry_at = Instant::now() + RETRY;
            }
            match self.write(next) {
                Ok(()) => return true,
                // Part of a record may be on the wire: only a new connection starts at a boundary.
                Err(e) => {
                    self.wire = None;
                    if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) {
                        return false;
                    }
                }
            }
        }
        false
    }

    fn write(&mut self, next: Option<&[u8]>) -> io::Result<()> {
        let out = self.wire.as_mut().ok_or(ErrorKind::NotConnected)?;
        let drops = {
            let mut state = self.shared.state();
            std::mem::take(&mut state.untold).then(|| state.dropped.clone())
        };
        // An error costs this connection, and the next one is told everything again.
        if let Some(frame) = drops.and_then(|drops| report(&self.id, &drops)) {
            out.write_all(&frame)?;
        }
        next.map_or(Ok(()), |frame| out.write_all(frame))
    }
}

fn send(shared: &Shared, component: &str, id: String, dir: &Path) {
    let mut line = Line {
        shared,
        component,
        id,
        dir,
        wire: None,
        retry_at: Instant::now(),
    };
    loop {
        let mut state = shared.state();
        while state.queue.is_empty() && !state.closed && (line.wire.is_none() || !state.untold) {
            state = shared
                .changed
                .wait(state)
                .unwrap_or_else(|e| e.into_inner());
        }
        let next = state.queue.pop_front();
        if next.is_none() && state.closed {
            return;
        }
        state.sending = true;
        drop(state);

        let sent = line.deliver(next.as_deref());

        let mut state = shared.state();
        state.sending = false;
        if let Some(frame) = next {
            state.bytes -= frame.len();
            if !sent {
                state.drop_record(reason::UNAVAILABLE);
            }
        }
        drop(state);
        shared.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::io::Read;

    /// The store, the Python producer and the desktop app read the same file.
    #[test]
    fn a_connection_is_told_the_shared_drop_reports() {
        let vectors: Value = serde_json::from_str(include_str!(
            "../../../vectors/logging/telemetry-otlp-v1.json"
        ))
        .unwrap();
        let mut reports = vectors["dropped"].as_array().unwrap().clone();
        // A producer tells its totals only, never what is new since a report.
        reports.retain(|report| report["cumulative"] == true);
        assert!(!reports.is_empty());
        for wanted in reports {
            let count = |reason: &'static str| Some((reason, wanted["totals"][reason].as_u64()?));
            let shared = Shared::default();
            shared.state().dropped = reason::PRODUCER.into_iter().filter_map(count).collect();
            shared.state().untold = true;
            let (mut told, wire) = io::pipe().unwrap();
            let mut line = Line {
                shared: &shared,
                component: "gate",
                id: wanted["producer"].as_str().unwrap().to_owned(),
                dir: Path::new(""),
                wire: Some(Box::new(wire)),
                retry_at: Instant::now(),
            };
            assert!(line.deliver(None));
            drop(line);
            let mut bytes = Vec::new();
            told.read_to_end(&mut bytes).unwrap();
            let (length, payload) = bytes.split_first_chunk().unwrap();
            assert_eq!(u32::from_be_bytes(*length) as usize, payload.len());
            assert_eq!(
                serde_json::from_slice::<Value>(payload).unwrap(),
                wanted["payload"]
            );
        }
    }
}
