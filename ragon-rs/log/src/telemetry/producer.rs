//! The producer's side: a bounded queue and one thread that sends it. [`Producer::emit`] takes a
//! lock that is never held over I/O, and returns; a full queue or an absent writer drops and counts.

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
    /// Drops the writer has not been told of.
    unreported: Drops,
}

impl State {
    fn drop_record(&mut self, reason: &'static str) {
        *self.dropped.entry(reason).or_default() += 1;
        *self.unreported.entry(reason).or_default() += 1;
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
        std::thread::Builder::new()
            .name("telemetry-send".into())
            .spawn(move || send(&theirs, component, &dir))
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
        let framed = frame(record.to_json().as_bytes());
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

/// The frame that tells the writer what was dropped here.
fn report(drops: &Drops) -> Option<Vec<u8>> {
    let known = drops.iter().filter(|(r, _)| reason::PRODUCER.contains(r));
    let counts: serde_json::Map<_, _> = known.map(|(r, n)| (r.to_string(), (*n).into())).collect();
    if counts.is_empty() {
        return None;
    }
    frame(
        serde_json::json!({ "dropped": counts })
            .to_string()
            .as_bytes(),
    )
}

/// The connection of the sending thread.
struct Line<'a> {
    shared: &'a Shared,
    component: &'a str,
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
        let drops = std::mem::take(&mut self.shared.state().unreported);
        if let Some(frame) = report(&drops)
            && let Err(e) = out.write_all(&frame)
        {
            let mut state = self.shared.state();
            for (reason, n) in drops {
                *state.unreported.entry(reason).or_default() += n;
            }
            return Err(e);
        }
        next.map_or(Ok(()), |frame| out.write_all(frame))
    }
}

fn send(shared: &Shared, component: &str, dir: &Path) {
    let mut line = Line {
        shared,
        component,
        dir,
        wire: None,
        retry_at: Instant::now(),
    };
    loop {
        let mut state = shared.state();
        while state.queue.is_empty()
            && !state.closed
            && (line.wire.is_none() || state.unreported.is_empty())
        {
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
