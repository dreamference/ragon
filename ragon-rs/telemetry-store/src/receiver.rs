//! The store's life: it takes the lock, opens the files and every endpoint, and stores what comes until it
//! is told to stop. A frame is four bytes of length and one message, together at most [`RECORD_MAX_BYTES`].
//!
//! One thread serves the endpoints and another owns the files, so a slow disk fills the queue and holds
//! nobody. A disk that hangs holds the end of this process, and its owner ends it. A panic in any part ends
//! the process, so no endpoint goes missing alone.

use crate::counters::REPORTS_MAX;
use crate::endpoint::{Conn, Endpoint};
use crate::files::now_ms;
use crate::tell::Teller;
use crate::{Batch, Config, FileWriter, Queue, READY, exit, fault};
use ragon_log::telemetry::otlp::{Message, decode, encode};
use ragon_log::telemetry::{
    CONNECTIONS_MAX, Drops, ErrorKind, Operation, Outcome, RECORD_MAX_BYTES, Record, Severity,
    components, private_dir, reason,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::runtime::Handle;
use tokio::sync::{oneshot, watch};
use tokio::task::{JoinError, JoinSet, yield_now};
use tokio::time::{interval, sleep};

/// The name that the writer before this one locks too, so the two never run in one folder.
const LOCK_FILE: &str = "writer.lock";
const WAITING_MAX_BYTES: usize = 1024 * 1024;
const WAITING_MAX_RECORDS: usize = 2048;
/// How often changed counters are saved, and how often old files are looked for.
const SAVE_EVERY: Duration = Duration::from_secs(1);
const EXPIRE_EVERY: Duration = Duration::from_secs(3600);
/// The pause after an endpoint could not take a peer.
const RETRY: Duration = Duration::from_secs(1);
/// How much one connection may still say at a stop. What a peer sent beyond that is neither stored nor
/// counted.
pub(crate) const LAST_BYTES: usize = 64 * 1024;
/// What waits for whoever reads the standard output: as much as one batch, so that with the batch that is
/// being stored it is two.
const TOLD_MAX_BYTES: usize = 60 * 1024;

/// Runs until it is told to stop, or says why it cannot. Returns one of [`exit`].
pub(crate) fn serve(
    config: Config,
    leash: impl Read + Send + 'static,
    owner: impl Write + Send + 'static,
) -> i32 {
    match life(&config, leash, owner) {
        Ok(()) => exit::STOPPED,
        Err((code, why)) => {
            fault(format_args!("{}: {why}", config.dir.display()));
            code
        }
    }
}

fn life(
    config: &Config,
    leash: impl Read + Send + 'static,
    owner: impl Write + Send + 'static,
) -> Result<(), (i32, String)> {
    let folder = |e: io::Error| (exit::FOLDER, e.to_string());
    let endpoint = |e: io::Error| (exit::ENDPOINT, e.to_string());
    // Held to the end: nobody else touches the endpoints and the files.
    let Some(_lock) = lock(&config.dir).map_err(folder)? else {
        return Err((exit::LOCKED, "another store runs".to_owned()));
    };
    let files = FileWriter::open(&config.dir, config.limits, now_ms()).map_err(folder)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(endpoint)?;
    runtime.block_on(async {
        let stopping = told_to_stop(leash).map_err(endpoint)?;
        let endpoints = components()
            .into_iter()
            .map(|component| Endpoint::bind(config, component))
            .collect::<io::Result<Vec<_>>>()
            .map_err(endpoint)?;
        if let Err(e) = store(endpoints, files, stopping, owner).await {
            fault(format_args!("the counters cannot be saved: {e}"));
        }
        Ok(())
    })
}

/// The folder's lock, or `None` when another store has it.
fn lock(dir: &Path) -> io::Result<Option<File>> {
    private_dir(dir)?;
    let file = OpenOptions::new()
        .create(true)
        // Windows refuses to lock a file opened only for append.
        .read(true)
        .append(true)
        .open(dir.join(LOCK_FILE))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// Turns true at the end of the leash and at a SIGTERM.
fn told_to_stop(mut leash: impl Read + Send + 'static) -> io::Result<watch::Receiver<bool>> {
    let (stop, stopping) = watch::channel(false);
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (stop, mut term) = (stop.clone(), signal(SignalKind::terminate())?);
        tokio::spawn(async move {
            term.recv().await;
            stop.send_replace(true);
        });
    }
    // A read of the leash cannot be given up, so it has a thread that ends with the process.
    std::thread::spawn(move || {
        let _ = io::copy(&mut leash, &mut io::sink());
        stop.send_replace(true);
    });
    Ok(stopping)
}

/// From the first record to the last one. An error is that of the counters: the records are stored.
async fn store(
    endpoints: Vec<Endpoint>,
    files: FileWriter,
    stopping: watch::Receiver<bool>,
    mut owner: impl Write + Send + 'static,
) -> io::Result<()> {
    // While this write is held nothing is taken from a peer, stored or removed, and the owner, which has not
    // heard it, may end this process at once. The reader may be gone: the store runs without one.
    let _ = owner
        .write_all(format!("{READY}\n").as_bytes())
        .and_then(|()| owner.flush());
    let intake = Arc::new(Intake {
        queue: Queue::new(WAITING_MAX_BYTES, WAITING_MAX_RECORDS),
        lost: Mutex::default(),
        stopping,
    });
    let mut open = JoinSet::new();
    for endpoint in endpoints {
        open.spawn(intake.clone().serve(endpoint));
    }
    let owner = Arc::new(Teller::new(owner, TOLD_MAX_BYTES));
    let (end, ended) = oneshot::channel();
    let (runtime, disk) = (
        Handle::current(),
        Disk {
            files,
            owner: owner.clone(),
        },
    );
    let from = intake.clone();
    std::thread::spawn(move || end.send(runtime.block_on(disk.write(&from))));
    let take = async {
        while let Some(ended) = open.join_next().await {
            pass_panic(ended);
        }
        intake.queue.close();
    };
    let written = async {
        ended
            .await
            .expect("the thread of the files ended by a panic")
    };
    let ((), saved) = tokio::join!(take, written);
    owner.finish();
    saved
}

fn pass_panic(ended: Result<(), JoinError>) {
    if let Err(e) = ended {
        std::panic::resume_unwind(e.into_panic());
    }
}

/// Whoever writes: it alone waits for the disk, on a thread of its own.
struct Disk {
    files: FileWriter,
    owner: Arc<Teller>,
}

impl Disk {
    /// Stores the batches until the queue is closed and empty.
    async fn write(mut self, intake: &Intake) -> io::Result<()> {
        let (mut save, mut expire) = (interval(SAVE_EVERY), interval(EXPIRE_EVERY));
        let mut unsaved = false;
        loop {
            tokio::select! {
                batch = intake.queue.next_batch() => match batch {
                    Some(batch) => self.store(&batch),
                    None => break,
                },
                _ = save.tick() => {
                    self.count(intake.lost());
                    let saved = self.files.save_counters();
                    if let Err(e) = &saved && !unsaved {
                        fault(format_args!("the counters cannot be saved: {e}"));
                    }
                    unsaved = saved.is_err();
                }
                _ = expire.tick() => self.files.expire(now_ms()),
            }
        }
        self.count(intake.lost());
        self.files.close()
    }

    fn store(&mut self, batch: &Batch) {
        for line in self.files.write(batch, now_ms()) {
            self.owner.tell(line);
        }
    }

    /// Counts what was lost, and stores what of it producers told of as events, where their traces have
    /// the gap.
    fn count(&mut self, lost: Lost) {
        for (reason, n) in lost.here {
            self.files.count(reason, n);
        }
        let mut new = Drops::new();
        for (producer, totals) in lost.reported {
            for (reason, n) in self.files.count_reported(producer, totals) {
                add(&mut new, reason, n);
            }
        }
        let records: Vec<Record> = new.into_iter().filter_map(loss_event).collect();
        if !records.is_empty() {
            self.store(&Batch { records });
        }
    }
}

/// The registered event of a loss that a producer told of.
fn loss_event((why, n): (&'static str, u64)) -> Option<Record> {
    let operation = Operation::registered("launcher", "telemetry.write")?;
    let kind = if why == reason::UNAVAILABLE {
        ErrorKind::Unavailable
    } else {
        ErrorKind::ResourceExhausted
    };
    let event = Record::event(
        operation,
        Severity::Warn,
        now_ms().saturating_mul(1_000_000),
    );
    Some(event.outcome(Outcome::Error).error_kind(kind).count(n))
}

fn add(drops: &mut Drops, reason: &'static str, n: u64) {
    let count = drops.entry(reason).or_default();
    *count = count.saturating_add(n);
}

/// What was lost and is not in the counters yet: here, and at the producers that told of it. Without a name
/// their losses are new ones and add up; with one they are totals, of which the highest counts.
#[derive(Default)]
struct Lost {
    here: Drops,
    reported: BTreeMap<Option<String>, Drops>,
}

/// Where every connection puts what it reads.
struct Intake {
    queue: Queue,
    lost: Mutex<Lost>,
    stopping: watch::Receiver<bool>,
}

impl Intake {
    fn losses(&self) -> MutexGuard<'_, Lost> {
        self.lost.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Hands over what was lost since the last time.
    fn lost(&self) -> Lost {
        std::mem::take(&mut self.losses())
    }

    fn count(&self, reason: &'static str) {
        add(&mut self.losses().here, reason, 1);
    }

    fn report(&self, producer: Option<String>, totals: Drops) {
        let mut lost = self.losses();
        if lost.reported.len() == REPORTS_MAX && !lost.reported.contains_key(&producer) {
            return add(&mut lost.here, reason::QUEUE_FULL, 1);
        }
        let named = producer.is_some();
        let before = lost.reported.entry(producer).or_default();
        for (reason, n) in totals {
            if named {
                let total = before.entry(reason).or_default();
                *total = n.max(*total);
            } else {
                add(before, reason, n);
            }
        }
    }

    async fn stopped(&self) {
        // An error would say that nobody can tell it to stop any more.
        let _ = self.stopping.clone().wait_for(|stop| *stop).await;
    }

    /// Takes the peers of one endpoint. A component's connections are its own: one that opens many shuts
    /// out no other.
    async fn serve(self: Arc<Self>, mut endpoint: Endpoint) {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                biased;
                () = self.stopped() => break,
                Some(ended) = connections.join_next() => pass_panic(ended),
                peer = endpoint.accept() => {
                    if let Err(e) = self.admit(peer, endpoint.component, &mut connections) {
                        fault(format_args!("endpoint {}: {e}", endpoint.component));
                        sleep(RETRY).await;
                    }
                }
            }
        }
        // Who came before the stop and was not looked at yet has sent its records in good faith.
        #[cfg(not(windows))]
        {
            for _ in 0..CONNECTIONS_MAX {
                let Some(peer) = at_once(endpoint.accept()).await else {
                    break;
                };
                let _ = self.admit(peer, endpoint.component, &mut connections);
            }
            drop(endpoint);
        }
        #[cfg(windows)]
        {
            let component = endpoint.component;
            let _ = self.admit(endpoint.last().await, component, &mut connections);
        }
        while let Some(ended) = connections.join_next().await {
            pass_panic(ended);
        }
    }

    fn admit(
        self: &Arc<Self>,
        peer: io::Result<Option<Conn>>,
        component: &'static str,
        connections: &mut JoinSet<()>,
    ) -> io::Result<()> {
        match peer? {
            None => self.count(reason::NOT_AUTHORIZED),
            Some(conn) if connections.len() < CONNECTIONS_MAX / components().len() => {
                connections.spawn(self.clone().read(component, conn));
            }
            // Turned away; its producer counts the rest itself.
            Some(_) => self.count(reason::UNAVAILABLE),
        }
        Ok(())
    }

    /// Reads a connection to its end. After a stop it takes what has arrived and no more.
    async fn read(self: Arc<Self>, component: &'static str, mut conn: Conn) {
        let mut buffer = [0; RECORD_MAX_BYTES];
        // The part of a frame that has come, and what was read since the stop.
        let (mut held, mut last) = (0, 0);
        while last < LAST_BYTES {
            let stopping = *self.stopping.borrow();
            #[cfg(windows)]
            if stopping {
                let mut tail = buffer[..held].to_vec();
                let result = conn.drain(&mut tail).await;
                let length = tail.len();
                let partial = self.take(component, &mut tail, length);
                if let Err(e) = result {
                    self.count(if e.kind() == io::ErrorKind::PermissionDenied {
                        reason::NOT_AUTHORIZED
                    } else {
                        reason::UNAVAILABLE
                    });
                } else if partial.is_some_and(|n| n != 0) {
                    self.count(reason::INVALID);
                }
                return;
            }
            let room = if stopping {
                LAST_BYTES - last
            } else {
                RECORD_MAX_BYTES
            };
            let end = RECORD_MAX_BYTES.min(held + room);
            let more = conn.read(&mut buffer[held..end]);
            let read = if stopping {
                let Some(read) = at_once(more).await else {
                    return;
                };
                read
            } else {
                tokio::select! {
                    () = self.stopped() => continue,
                    read = more => read,
                }
            };
            match read {
                Ok(n @ 1..) => {
                    if stopping {
                        last += n;
                    }
                    let Some(rest) = self.take(component, &mut buffer, held + n) else {
                        return;
                    };
                    held = rest;
                }
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                    return self.count(reason::NOT_AUTHORIZED);
                }
                Ok(0) | Err(_) => return,
            }
        }
    }

    /// Takes the whole frames of the first `held` bytes, moves the rest to the front and says how much
    /// that is. `None` when a length cannot be one of ours, after which no boundary can be trusted.
    fn take(&self, component: &str, buffer: &mut [u8], held: usize) -> Option<usize> {
        let mut from = 0;
        while let Some(length) = buffer[from..held].first_chunk::<4>() {
            let end = from + 4 + u32::from_be_bytes(*length) as usize;
            if end - from > RECORD_MAX_BYTES {
                self.count(reason::TOO_LARGE);
                return None;
            }
            let Some(payload) = buffer[..held].get(from + 4..end) else {
                break;
            };
            self.keep(component, payload);
            from = end;
        }
        buffer.copy_within(from..held, 0);
        Some(held - from)
    }

    fn keep(&self, component: &str, payload: &[u8]) {
        match decode(payload).or_else(|| decode_v1(payload)) {
            Some(Message::Record(record)) if record.component() != component => {
                self.count(reason::NOT_AUTHORIZED);
            }
            Some(Message::Record(record)) => {
                if self.queue.offer(record).is_err() {
                    self.count(reason::QUEUE_FULL);
                }
            }
            Some(Message::Dropped {
                producer, totals, ..
            }) => self.report(producer, totals),
            None => self.count(reason::INVALID),
        }
    }
}

/// What is there already, or `None`: nothing is waited for. The runtime looks for what has arrived first.
async fn at_once<T>(what: impl Future<Output = T>) -> Option<T> {
    yield_now().await;
    tokio::select! {
        biased;
        what = what => Some(what),
        () = std::future::ready(()) => None,
    }
}

/// A record or a loss report as senders wrote it before OTLP: the app, the engine and the node are updated
/// at different times. To be deleted in 0.9.14.
fn decode_v1(payload: &[u8]) -> Option<Message> {
    if let Some(record) = Record::from_json(payload) {
        return Some(Message::Record(record));
    }
    let Value::Object(mut fields) = serde_json::from_slice(payload).ok()? else {
        return None;
    };
    let mut totals = Drops::new();
    for (word, n) in fields.remove("dropped")?.as_object()? {
        let reason = reason::PRODUCER.into_iter().find(|known| known == word)?;
        totals.insert(reason, n.as_u64()?);
    }
    let producer = match fields.remove("producer") {
        Some(id) => Some(id.as_str()?.to_owned()),
        None => None,
    };
    if !fields.is_empty() {
        return None;
    }
    // The one decoder says whether the name is a producer's.
    let cumulative = producer.is_some();
    decode(
        encode(&Message::Dropped {
            producer,
            totals,
            cumulative,
        })
        .as_bytes(),
    )
}

// A socket of Linux holds all that is sent here, so nothing comes later.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use ragon_log::telemetry::Limits;
    use std::os::unix::net::UnixStream;

    #[tokio::test]
    async fn a_frame_that_ends_after_the_last_64_kib_is_not_taken() {
        let home = tempfile::tempdir().unwrap();
        let config = Config {
            dir: home.path().to_owned(),
            limits: Limits::default(),
            engine_peer_root: false,
        };
        let mut endpoint = Endpoint::bind(&config, "app").unwrap();
        let mut peer = UnixStream::connect(home.path().join("app.sock")).unwrap();
        let operation = Operation::registered("app", "desktop.send").unwrap();
        let record = Record::event(operation, Severity::Info, 1_700_000_000_000_000_000);
        let payload = encode(&Message::Record(record));
        // The last one ends 1,000 bytes after the 64 KiB.
        for size in [1000].into_iter().chain([RECORD_MAX_BYTES; 16]) {
            let length = size - 4;
            let frame = [
                &(length as u32).to_be_bytes(),
                format!("{payload:length$}").as_bytes(),
            ]
            .concat();
            peer.write_all(&frame).unwrap();
        }
        let conn = endpoint.accept().await.unwrap().unwrap();
        let (_stop, stopping) = watch::channel(true);
        let intake = Arc::new(Intake {
            queue: Queue::new(WAITING_MAX_BYTES, WAITING_MAX_RECORDS),
            lost: Mutex::default(),
            stopping,
        });
        intake.clone().read("app", conn).await;
        intake.queue.close();
        let mut taken = 0;
        while let Some(batch) = intake.queue.next_batch().await {
            taken += batch.records.len();
        }
        assert_eq!(taken, 16);
        assert!(intake.lost().here.is_empty());
    }
}

#[cfg(all(test, windows))]
#[tokio::test]
async fn stop_drains_writes_before_the_pipe_completion_is_dispatched() {
    use ragon_log::telemetry::{Limits, pipe_name};
    use std::task::{Context, Waker};

    let home = tempfile::tempdir().unwrap();
    let config = Config {
        dir: home.path().to_owned(),
        limits: Limits::default(),
        engine_peer_root: false,
    };
    let mut endpoint = Endpoint::bind(&config, "app").unwrap();
    let mut peer = OpenOptions::new()
        .write(true)
        .open(pipe_name(home.path(), "app"))
        .unwrap();
    let conn = endpoint.accept().await.unwrap().unwrap();
    let operation = Operation::registered("app", "desktop.send").unwrap();
    let payload = encode(&Message::Record(Record::event(
        operation,
        Severity::Info,
        1,
    )));
    let length = u32::try_from(payload.len()).unwrap().to_be_bytes();
    let frame = [&length[..], payload.as_bytes()].concat();
    let records = 8;
    peer.write_all(&frame.repeat(records)).unwrap();

    let (_stop, stopping) = watch::channel(true);
    let intake = Arc::new(Intake {
        queue: Queue::new(WAITING_MAX_BYTES, WAITING_MAX_RECORDS),
        lost: Mutex::default(),
        stopping,
    });
    let mut drain = Box::pin(intake.clone().read("app", conn));
    // The writes have returned, but this thread has not dispatched their completion.
    // Poll through the receiver's initial yield before letting the I/O driver run.
    let mut cx = Context::from_waker(Waker::noop());
    if drain.as_mut().poll(&mut cx).is_pending() && drain.as_mut().poll(&mut cx).is_pending() {
        tokio::time::timeout(Duration::from_secs(2), drain)
            .await
            .unwrap();
    }
    intake.queue.close();
    let mut taken = 0;
    while let Some(batch) = intake.queue.next_batch().await {
        taken += batch.records.len();
    }
    assert_eq!(taken, records);
}
