//! The one local writer: a thread that takes records from the endpoints and stores them.
//!
//! It never waits for a peer. Each round it accepts who is waiting and reads at most
//! [`ROUND_BYTES`] from every connection, so its memory is one partial record per connection and
//! the queues stay with the producers.

use super::context::is_producer_id;
use super::record::{ErrorKind, Operation, Outcome, Record, Severity, components};
use super::storage::{Limits, Store};
use super::{CONNECTIONS_MAX, Drops, RECORD_MAX_BYTES, ipc, reason};
use crate::time::now_ms;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const LOCK_FILE: &str = "writer.lock";
/// What one connection may have read in one round.
const ROUND_BYTES: usize = 64 * 1024;
/// The pause after a round with records, and after one without.
const BUSY: Duration = Duration::from_millis(2);
const IDLE: Duration = Duration::from_millis(50);
/// How often changed counters are saved, and how often old segments are looked for.
const SAVE_EVERY: Duration = Duration::from_secs(1);
const HOUSEKEEPING: Duration = Duration::from_secs(3600);
/// How long a stop goes on reading a producer that keeps sending.
const LAST_ROUNDS: Duration = Duration::from_millis(500);
/// Records that may wait for the follower of [`Writer::follow`]; the rest pass it by.
const FOLLOWER_MAX: usize = 1024;

type Follower = Arc<Mutex<Option<SyncSender<String>>>>;

/// The time from one switch-on to the next switch-off, and the endpoints served in it. It ends once and
/// for good: a switch that goes on again begins another, with a writer of its own, so whatever the
/// disk held meanwhile cannot take the new period for its own.
#[derive(Default)]
pub struct Period {
    ended: AtomicBool,
    /// Never locked over a step that can wait for the disk.
    endpoints: Mutex<Vec<Endpoint>>,
}

impl Period {
    /// Ends it without waiting for the disk. What was sent up to now is still stored by its writer, once
    /// that is dropped; nothing that is sent later is.
    #[cfg(target_os = "linux")]
    pub fn end(&self) {
        self.ended.store(true, Ordering::SeqCst);
        let mut endpoints = self.endpoints();
        let share = share(endpoints.len());
        for endpoint in &mut *endpoints {
            endpoint.listener.refuse_new();
            // Those who wait at the door may have sent already.
            endpoint.admit(share);
            endpoint.peers.iter().for_each(|p| p.conn.take_no_more());
        }
    }

    pub fn lasts(&self) -> bool {
        !self.ended.load(Ordering::SeqCst)
    }

    fn endpoints(&self) -> MutexGuard<'_, Vec<Endpoint>> {
        self.endpoints
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// The running writer; dropping it stores what has arrived and removes the endpoints.
pub struct Writer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    follower: Follower,
}

impl Writer {
    /// Starts the writer in `dir`. `Ok(None)` with telemetry off, and then nothing is created; an
    /// error when another writer runs there or the endpoints cannot be made private.
    pub fn start(enabled: bool, dir: &Path) -> Result<Option<Writer>, String> {
        Self::with_limits(enabled, dir, Limits::default())
    }

    /// As [`Writer::start`], for a switch that may go off while a slow disk holds the start: whether
    /// `period` lasts is asked after each step that can wait for the disk, before the next one. `Ok(None)`
    /// once it has ended: what the store has on the disk stays, the endpoints made so far are removed and
    /// none was served.
    pub fn start_in(period: &Arc<Period>, dir: &Path) -> Result<Option<Writer>, String> {
        Self::open(&|| period.lasts(), period, dir, Limits::default())
    }

    pub fn with_limits(
        enabled: bool,
        dir: &Path,
        limits: Limits,
    ) -> Result<Option<Writer>, String> {
        if !enabled {
            return Ok(None);
        }
        Self::open(&|| true, &Arc::default(), dir, limits)
    }

    fn open(
        wanted: &dyn Fn() -> bool,
        period: &Arc<Period>,
        dir: &Path,
        limits: Limits,
    ) -> Result<Option<Writer>, String> {
        let failed = |e: io::Error| format!("telemetry in {}: {e}", dir.display());
        if !ipc::private_dir(dir, wanted).map_err(failed)? {
            return Ok(None);
        }
        let lock = OpenOptions::new()
            .create(true)
            // Windows refuses to lock a file opened only for append.
            .read(true)
            .append(true)
            .open(dir.join(LOCK_FILE))
            .map_err(failed)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(format!(
                    "telemetry in {}: another writer runs",
                    dir.display()
                ));
            }
            Err(TryLockError::Error(e)) => return Err(failed(e)),
        }
        // Before the store and the endpoints, so it is freed after them on every way out.
        let lock = WriterLock(lock);
        if !wanted() {
            return Ok(None);
        }
        let Some(store) = Store::open(dir, limits, now_ms(), wanted).map_err(failed)? else {
            return Ok(None);
        };
        let at =
            |component, e: io::Error| failed(io::Error::new(e.kind(), format!("{component}: {e}")));
        // All of them first, so that nothing but the question stands before the first is made.
        for component in components() {
            if !ipc::remove_dead(dir, component, wanted).map_err(|e| at(component, e))? {
                return Ok(None);
            }
        }
        let mut endpoints = Vec::new();
        for component in components() {
            let made = ipc::Listener::bind(dir, component, wanted);
            let Some(listener) = made.map_err(|e| at(component, e))? else {
                return Ok(None);
            };
            endpoints.push(Endpoint {
                component,
                listener,
                peers: Vec::new(),
                refused: Vec::new(),
            });
        }
        {
            let mut served = period.endpoints();
            // Asked under the lock: an end that comes later finds them there.
            if !period.lasts() {
                return Ok(None);
            }
            *served = endpoints;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let mut serving = Serving {
            store,
            endpoints: Served(period.clone()),
            unavailable: 0,
            exhausted: 0,
            follower: Follower::default(),
            _lock: lock,
        };
        let theirs = stop.clone();
        let follower = serving.follower.clone();
        let thread = std::thread::Builder::new()
            .name("telemetry-write".into())
            .spawn(move || serving.run(&theirs))
            .map_err(failed)?;
        Ok(Some(Writer {
            stop,
            thread: Some(thread),
            follower,
        }))
    }

    /// The records stored from now on, as lines of JSON; never one from before. There is one
    /// follower: a second call ends the first. The writer does not wait for it, so what it does not
    /// take in time is only stored.
    pub fn follow(&self) -> Receiver<String> {
        let (give, lines) = sync_channel(FOLLOWER_MAX);
        *self.follower.lock().unwrap_or_else(PoisonError::into_inner) = Some(give);
        lines
    }

    /// Whether its thread still runs.
    pub fn running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Endpoint {
    component: &'static str,
    listener: ipc::Listener,
    peers: Vec<Peer>,
    /// Why others were not let in, for the store to count.
    refused: Vec<&'static str>,
}

/// What one component may have of [`CONNECTIONS_MAX`].
fn share(endpoints: usize) -> usize {
    CONNECTIONS_MAX / endpoints.max(1)
}

impl Endpoint {
    /// Lets in who waits, up to `share`.
    fn admit(&mut self, share: usize) {
        loop {
            match self.listener.accept() {
                // A component's connections are its own: one that opens many shuts out no other.
                Ok(Some(conn)) if self.peers.len() < share => self.peers.push(Peer {
                    conn,
                    partial: Vec::new(),
                }),
                // Turned away; its producer counts the rest itself.
                Ok(Some(_)) => self.refused.push(reason::UNAVAILABLE),
                Ok(None) => return,
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                    self.refused.push(reason::NOT_AUTHORIZED);
                }
                Err(_) => return,
            }
        }
    }
}

struct Peer {
    conn: ipc::Conn,
    /// Read and not yet a whole record.
    partial: Vec<u8>,
}

/// What one frame of a peer says.
enum Said {
    Record(Record),
    /// Drops not reported before.
    Dropped(Drops),
    /// All drops of one producer since its start; those told before are among them.
    DroppedSince(String, Drops),
}

/// The endpoints of a period while its writer runs; they are removed with it.
struct Served(Arc<Period>);

impl Drop for Served {
    fn drop(&mut self) {
        // Removed after the lock is free: the disk may hold that.
        let endpoints = std::mem::take(&mut *self.0.endpoints());
        drop(endpoints);
    }
}

struct Serving {
    store: Store,
    endpoints: Served,
    /// Drops the producers reported and no `telemetry.write` event has told of yet.
    unavailable: u64,
    exhausted: u64,
    follower: Follower,
    // Last, so it is freed after the endpoints are gone.
    _lock: WriterLock,
}

/// The lock on [`LOCK_FILE`] that this writer took.
struct WriterLock(File);

impl Drop for WriterLock {
    fn drop(&mut self) {
        // Unlocked and not only closed: a program that this process starts just now holds a copy
        // of the file until it has begun, and the lock with it, so the next writer would be refused.
        let _ = self.0.unlock();
    }
}

impl Serving {
    fn run(&mut self, stop: &AtomicBool) {
        let mut counted = (self.store.written, self.store.dropped.clone());
        let (mut saved_at, mut kept_at) = (Instant::now(), Instant::now());
        loop {
            // Read before the round: what arrived before the stop is stored.
            let stopping = stop.load(Ordering::SeqCst);
            let mut busy = self.round();
            let last = Instant::now() + LAST_ROUNDS;
            while stopping && busy && Instant::now() < last {
                busy = self.round();
            }
            if kept_at.elapsed() >= HOUSEKEEPING {
                kept_at = Instant::now();
                self.store.expire(now_ms());
            }
            if stopping || saved_at.elapsed() >= SAVE_EVERY {
                saved_at = Instant::now();
                self.tell_drops();
                let now = (self.store.written, self.store.dropped.clone());
                // Tried again next time when it fails; the counts themselves are not lost.
                if now != counted && self.store.save_counters().is_ok() {
                    counted = now;
                }
            }
            if stopping {
                return;
            }
            std::thread::sleep(if busy { BUSY } else { IDLE });
        }
    }

    /// Accepts and reads once from everyone; `true` when something arrived.
    fn round(&mut self) -> bool {
        let period = self.endpoints.0.clone();
        let components = period.endpoints().len();
        let mut busy = false;
        let mut lost = Vec::new();
        for at in 0..components {
            let (component, refused, said) = {
                let mut endpoints = period.endpoints();
                let endpoint = &mut endpoints[at];
                // The end of the period has let in the last ones.
                if period.lasts() {
                    endpoint.admit(share(components));
                }
                let mut said = Vec::new();
                endpoint.peers.retain_mut(|peer| {
                    let before = said.len();
                    let stays = peer.read(&mut said);
                    busy |= said.len() > before;
                    stays
                });
                (
                    endpoint.component,
                    std::mem::take(&mut endpoint.refused),
                    said,
                )
            };
            // From here on the disk may hold it, and the period can end meanwhile.
            for why in refused {
                self.store.count(why, 1);
            }
            for frame in said {
                match frame {
                    Err(why) => self.store.count(why, 1),
                    Ok(Said::Record(r)) if r.component() != component => {
                        self.store.count(reason::NOT_AUTHORIZED, 1);
                    }
                    Ok(Said::Record(r)) => {
                        let line = r.to_json();
                        self.store.append(&line, now_ms());
                        pass_on(&self.follower, line);
                    }
                    Ok(Said::Dropped(drops)) => lost.push(drops),
                    Ok(Said::DroppedSince(producer, totals)) => {
                        lost.push(self.store.new_drops(producer, totals));
                    }
                }
            }
        }
        lost.into_iter().for_each(|drops| self.lost(drops));
        busy
    }

    /// Counts what a producer lost.
    fn lost(&mut self, drops: Drops) {
        for (why, n) in drops {
            self.store.count(why, n);
            let sum = if why == reason::UNAVAILABLE {
                &mut self.unavailable
            } else {
                &mut self.exhausted
            };
            *sum = sum.saturating_add(n);
        }
    }

    /// Puts what the producers lost into the record itself, at most once per [`SAVE_EVERY`].
    fn tell_drops(&mut self) {
        let Some(operation) = Operation::registered("launcher", "telemetry.write") else {
            return;
        };
        let lost = [
            (
                std::mem::take(&mut self.unavailable),
                ErrorKind::Unavailable,
            ),
            (
                std::mem::take(&mut self.exhausted),
                ErrorKind::ResourceExhausted,
            ),
        ];
        for (n, kind) in lost.into_iter().filter(|(n, _)| *n > 0) {
            let now = now_ms();
            let event = Record::event(operation, Severity::Warn, now.saturating_mul(1_000_000))
                .outcome(Outcome::Error)
                .error_kind(kind)
                .count(n);
            let line = event.to_json();
            self.store.append(&line, now);
            pass_on(&self.follower, line);
        }
    }
}

fn pass_on(follower: &Follower, line: String) {
    let mut follower = follower.lock().unwrap_or_else(PoisonError::into_inner);
    let sent = follower.as_ref().map(|give| give.try_send(line));
    if let Some(Err(TrySendError::Disconnected(_))) = sent {
        *follower = None;
    }
}

impl Peer {
    /// Reads what is there, up to a round's share. `false`: the connection is over.
    fn read(&mut self, said: &mut Vec<Result<Said, &'static str>>) -> bool {
        let mut buffer = [0; RECORD_MAX_BYTES];
        let mut taken = 0;
        while taken < ROUND_BYTES {
            match self.conn.read(&mut buffer) {
                Ok(0) => return false,
                Ok(n) => {
                    taken += n;
                    self.partial.extend_from_slice(&buffer[..n]);
                    if !self.frames(said) {
                        return false;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return true,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    if e.kind() == io::ErrorKind::PermissionDenied {
                        said.push(Err(reason::NOT_AUTHORIZED));
                    }
                    return false;
                }
            }
        }
        true
    }

    /// Takes the whole frames out of `partial`; `false` when a length cannot be one of ours, after
    /// which no boundary in the stream can be trusted.
    fn frames(&mut self, said: &mut Vec<Result<Said, &'static str>>) -> bool {
        let mut from = 0;
        while let Some(length) = self.partial[from..].first_chunk::<4>() {
            let end = from + 4 + u32::from_be_bytes(*length) as usize;
            if end - from > RECORD_MAX_BYTES {
                said.push(Err(reason::TOO_LARGE));
                return false;
            }
            let Some(payload) = self.partial.get(from + 4..end) else {
                break;
            };
            said.push(read_frame(payload).ok_or(reason::INVALID));
            from = end;
        }
        self.partial.drain(..from);
        true
    }
}

fn read_frame(payload: &[u8]) -> Option<Said> {
    if let Some(record) = Record::from_json(payload) {
        return Some(Said::Record(record));
    }
    let value: serde_json::Value = serde_json::from_slice(payload).ok()?;
    let fields = value.as_object()?;
    let mut drops = Drops::new();
    for (word, n) in fields.get("dropped")?.as_object()? {
        let reason = reason::PRODUCER.into_iter().find(|known| known == word)?;
        drops.insert(reason, n.as_u64()?);
    }
    match (fields.len(), fields.get("producer")) {
        (1, _) => Some(Said::Dropped(drops)),
        (2, Some(id)) => {
            let id = id.as_str().filter(|id| is_producer_id(id))?;
            Some(Said::DroppedSince(id.to_owned(), drops))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cumulative_drop_reports_are_counted_once_by_the_writer() {
        for component in ["admin", "app"] {
            let home = tempfile::tempdir().unwrap();
            let directory = home.path().join("telemetry");
            let dir = directory.as_path();
            let report = |value: serde_json::Value| {
                let frame = super::super::frame(value.to_string().as_bytes()).unwrap();
                ipc::connect(dir, component)
                    .unwrap()
                    .write_all(&frame)
                    .unwrap();
            };
            let totals =
                |count| json!({"producer": "0123456789abcdef", "dropped": {"unavailable": count}});
            let dropped = || super::super::view::overview(dir, now_ms(), 1)["dropped"].clone();

            let writer = Writer::start(true, dir).unwrap().unwrap();
            report(totals(5));
            drop(writer);
            assert_eq!(dropped(), json!({"unavailable": 5}), "{component}");

            let writer = Writer::start(true, dir).unwrap().unwrap();
            report(totals(5));
            report(totals(7));
            report(totals(7));
            drop(writer);
            assert_eq!(dropped(), json!({"unavailable": 7}), "{component}");

            let writer = Writer::start(true, dir).unwrap().unwrap();
            report(json!({"dropped": {"unavailable": 1}}));
            report(json!({"producer": "invalid", "dropped": {"unavailable": 99}}));
            drop(writer);
            assert_eq!(
                dropped(),
                json!({"unavailable": 8, "invalid_record": 1}),
                "{component}"
            );
        }
    }

    fn start_while(wanted: impl Fn() -> bool, dir: &Path) -> Option<Writer> {
        Writer::open(&wanted, &Arc::default(), dir, Limits::default()).unwrap()
    }

    /// One no is enough, whatever the next answer would be.
    #[test]
    fn a_start_told_no_at_any_question_leaves_no_endpoint_and_frees_the_lock() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("telemetry");
        for yes in 0.. {
            let asked = std::cell::Cell::new(0);
            let wanted = || {
                asked.set(asked.get() + 1);
                asked.get() != yes + 1
            };
            let writer = start_while(wanted, &dir);
            if asked.get() <= yes {
                assert!(writer.is_some());
                // The disk may hold each endpoint's own start.
                assert!(yes >= components().len());
                break;
            }
            assert!(writer.is_none(), "served after a no, question {yes}");
            for file in std::fs::read_dir(&dir).into_iter().flatten() {
                let file = file.unwrap().path();
                assert!(file.extension() != Some("sock".as_ref()), "{file:?}");
            }
        }
    }

    /// The switch goes off while an endpoint is being made, and a producer is quick enough to send.
    #[cfg(unix)]
    #[test]
    fn what_reaches_an_endpoint_made_while_the_switch_goes_off_is_not_stored() {
        for component in components() {
            let home = tempfile::tempdir().unwrap();
            let dir = home.path().join("telemetry");
            let wire = std::cell::RefCell::new(None);
            let wanted = || {
                if wire.borrow().is_none()
                    && let Ok(mut producer) = ipc::connect(&dir, component)
                {
                    let report = super::super::frame(br#"{"dropped":{"unavailable":1}}"#).unwrap();
                    producer.write_all(&report).unwrap();
                    *wire.borrow_mut() = Some(producer);
                }
                wire.borrow().is_none()
            };
            let writer = start_while(wanted, &dir);
            assert!(wire.borrow().is_some(), "{component}");
            assert!(writer.is_none(), "{component} is served after a no");
            assert!(!dir.join(format!("{component}.sock")).exists());
            assert!(!dir.join("counters.json").exists());
        }
    }

    /// What was sent before the end is stored, also by one who still waited at the door; nothing later is.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_period_that_ends_takes_what_was_sent_and_nothing_more() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("telemetry");
        let period = Arc::new(Period::default());
        let writer = Writer::start_in(&period, &dir).unwrap().unwrap();
        let report = |n| {
            let report = format!(r#"{{"dropped":{{"unavailable":{n}}}}}"#);
            super::super::frame(report.as_bytes()).unwrap()
        };
        let mut wires = Vec::new();
        for component in components() {
            let mut wire = ipc::connect(&dir, component).unwrap();
            wire.write_all(&report(1)).unwrap();
            wires.push(wire);
        }
        period.end();
        for wire in &mut wires {
            assert!(wire.write_all(&report(100)).is_err());
        }
        for component in components() {
            assert!(ipc::connect(&dir, component).is_err(), "{component}");
        }
        assert!(Writer::start_in(&period, &dir).unwrap().is_none());
        drop(writer);
        let overview = super::super::view::overview(&dir, now_ms(), 1);
        assert_eq!(
            overview["dropped"],
            json!({"unavailable": components().len()})
        );
    }

    /// The Rust, the Python and the desktop producer are held to the `totals` of the same file.
    #[test]
    fn the_shared_drop_reports_are_counted_or_refused_as_the_file_says() {
        let vectors: serde_json::Value =
            serde_json::from_str(include_str!("../../../vectors/logging/drop-reports.json"))
                .unwrap();
        let reports = |kind: &str| vectors[kind].as_array().unwrap().clone();
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("telemetry");
        let writer = Writer::start(true, &dir).unwrap().unwrap();
        let mut wire = ipc::connect(&dir, "gate").unwrap();
        let mut wanted = std::collections::BTreeMap::<String, u64>::new();
        for kind in ["totals", "new", "refused"] {
            assert!(!reports(kind).is_empty(), "{kind}");
            for report in reports(kind) {
                let frame = super::super::frame(report.to_string().as_bytes()).unwrap();
                wire.write_all(&frame).unwrap();
                if kind == "refused" {
                    *wanted.entry(reason::INVALID.to_owned()).or_default() += 1;
                    continue;
                }
                for (reason, n) in report["dropped"].as_object().unwrap() {
                    *wanted.entry(reason.clone()).or_default() += n.as_u64().unwrap();
                }
            }
        }
        drop(wire);
        drop(writer);
        let overview = super::super::view::overview(&dir, now_ms(), 1);
        assert_eq!(overview["dropped"], json!(wanted));
    }

    #[test]
    fn a_dropped_lock_is_free_while_a_copy_of_the_file_is_open() {
        let path = std::env::temp_dir().join(format!("ragon-writer-lock-{}", std::process::id()));
        let open = || {
            let mut options = OpenOptions::new();
            options.create(true).read(true).append(true).open(&path).unwrap()
        };
        let file = open();
        file.try_lock().unwrap();
        // What a program holds between its start as a copy of this one and its own beginning.
        let copy = file.try_clone().unwrap();
        let lock = WriterLock(file);
        assert!(matches!(open().try_lock(), Err(TryLockError::WouldBlock)));
        drop(lock);
        let next = open().try_lock();
        drop(copy);
        let _ = std::fs::remove_file(&path);
        assert!(next.is_ok(), "{next:?}");
    }
}
