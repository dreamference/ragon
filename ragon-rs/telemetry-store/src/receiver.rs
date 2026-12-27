//! The endpoints: one for each component, for this account only. A frame is four bytes of length and one
//! OTLP JSON message, together at most [`RECORD_MAX_BYTES`].
//!
//! One thread serves them all and writes the files: a disk that hangs holds this process and no other, and
//! its owner ends it.

#[cfg(unix)]
pub(crate) use unix::serve;

/// The named pipes of Windows are not here yet: the store says so and leaves.
#[cfg(not(unix))]
pub(crate) fn serve(_config: crate::Config) -> i32 {
    eprintln!("telemetry-store: no endpoints on this system yet");
    crate::exit::ENDPOINT
}

#[cfg(unix)]
mod unix {
    use crate::files::now_ms;
    use crate::{Batch, Config, FileWriter, READY, exit};
    use ragon_log::telemetry::otlp::{Message, decode};
    use ragon_log::telemetry::{
        CONNECTIONS_MAX, Drops, RECORD_MAX_BYTES, Record, components, private_dir, reason,
    };
    use std::fs::{self, File, OpenOptions, Permissions, TryLockError};
    use std::io::{self, ErrorKind, Read, Write};
    use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::{SyncSender, sync_channel};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Duration;
    use tokio::io::AsyncReadExt;
    use tokio::net::{UnixListener, UnixStream};
    use tokio::signal::unix::{SignalKind, signal};
    use tokio::sync::{Semaphore, mpsc, watch};
    use tokio::time::{Instant, timeout_at};

    /// The name of the writer before this one, so that the two never run in one folder.
    const LOCK_FILE: &str = "writer.lock";
    const ENGINE: &str = "engine";
    /// Records between the endpoints and the files.
    const WAITING_MAX: usize = 2048;
    const BATCH_MAX: usize = 64;
    const BATCH_AGE: Duration = Duration::from_secs(1);
    /// What one open connection may still have read at a stop.
    const LAST_BYTES: usize = 64 * 1024;
    /// Lines that wait for whoever reads the standard output.
    const TOLD_MAX: usize = 4;

    pub(crate) fn serve(config: Config) -> i32 {
        let failed = |code: i32, what: &dyn std::fmt::Display| {
            eprintln!("telemetry-store: {}: {what}", config.dir.display());
            code
        };
        let lock = match lock(&config.dir) {
            Ok(Some(lock)) => lock,
            Ok(None) => return failed(exit::LOCKED, &"another store runs"),
            Err(e) => return failed(exit::FOLDER, &e),
        };
        let files = match FileWriter::open(&config.dir, config.limits, now_ms()) {
            Ok(files) => files,
            Err(e) => return failed(exit::FOLDER, &e),
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let ended = match runtime {
            Ok(runtime) => runtime.block_on(live(&config, files)),
            Err(e) => Err(e.to_string()),
        };
        drop(lock);
        match ended {
            Ok(()) => exit::STOPPED,
            Err(e) => failed(exit::ENDPOINT, &e),
        }
    }

    /// The folder's lock, or `None` when another store has it.
    fn lock(dir: &Path) -> io::Result<Option<File>> {
        private_dir(dir)?;
        let mut options = OpenOptions::new();
        let file = options
            .create(true)
            .append(true)
            .open(dir.join(LOCK_FILE))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }

    /// From the first endpoint to the last record. An error is an endpoint that cannot be had; those made
    /// before it are gone again.
    async fn live(config: &Config, mut files: FileWriter) -> Result<(), String> {
        let mut term = signal(SignalKind::terminate()).map_err(|e| e.to_string())?;
        let mut endpoints = Vec::new();
        for component in components() {
            let endpoint = Endpoint::bind(&config.dir, component);
            endpoints.push(endpoint.map_err(|e| format!("endpoint {component}: {e}"))?);
        }
        let (stop, stopping) = watch::channel(false);
        let (give, mut records) = mpsc::channel(WAITING_MAX);
        let dropped = Arc::new(Mutex::new(Drops::new()));
        for endpoint in endpoints {
            let root = config.engine_peer_root && endpoint.component == ENGINE;
            tokio::spawn(endpoint.serve(Taker {
                own: private_uid(&config.dir).map_err(|e| e.to_string())?,
                root,
                give: give.clone(),
                dropped: dropped.clone(),
                stopping: stopping.clone(),
            }));
        }
        drop((give, stopping));
        let stop = Arc::new(stop);
        let leash = stop.clone();
        std::thread::spawn(move || {
            let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
            leash.send_replace(true);
        });
        tokio::spawn(async move {
            term.recv().await;
            stop.send_replace(true);
        });
        let tell = teller();
        let _ = tell.try_send(READY.to_owned());
        // Ends when every endpoint and connection has given back its end of the channel.
        while let Some(batch) = next_batch(&mut records).await {
            for line in files.write(&batch, now_ms()) {
                let _ = tell.try_send(line);
            }
        }
        let dropped = std::mem::take(&mut *dropped.lock().unwrap_or_else(PoisonError::into_inner));
        for (why, n) in dropped {
            files.count(why, n);
        }
        if let Err(e) = files.close() {
            eprintln!("telemetry-store: {}: {e}", config.dir.display());
        }
        Ok(())
    }

    /// Up to [`BATCH_MAX`] records, or those that came within [`BATCH_AGE`] of the first one.
    async fn next_batch(from: &mut mpsc::Receiver<Record>) -> Option<Batch> {
        let mut records = vec![from.recv().await?];
        let end = Instant::now() + BATCH_AGE;
        while records.len() < BATCH_MAX {
            let room = BATCH_MAX - records.len();
            match timeout_at(end, from.recv_many(&mut records, room)).await {
                Ok(1..) => {}
                Ok(0) | Err(_) => break,
            }
        }
        Some(Batch { records })
    }

    /// Writes lines to the standard output from a thread of its own, so nobody who reads slowly holds
    /// the store. It ends when the other end is gone.
    fn teller() -> SyncSender<String> {
        let (tell, lines) = sync_channel::<String>(TOLD_MAX);
        std::thread::spawn(move || {
            let mut out = io::stdout();
            for mut line in lines {
                line.push('\n');
                if out
                    .write_all(line.as_bytes())
                    .and_then(|()| out.flush())
                    .is_err()
                {
                    return;
                }
            }
        });
        tell
    }

    async fn stopped(stopping: &mut watch::Receiver<bool>) {
        let _ = stopping.wait_for(|stop| *stop).await;
    }

    /// The account of the folder, which [`private_dir`] found to be this one's.
    fn private_uid(dir: &Path) -> io::Result<u32> {
        Ok(fs::metadata(dir)?.uid())
    }

    /// A socket that listens. Dropping it removes the socket, if it is still the one made here.
    struct Endpoint {
        component: &'static str,
        listener: UnixListener,
        path: PathBuf,
        made: (u64, u64),
    }

    impl Endpoint {
        /// The caller holds the lock, so a socket that is there is a dead store's. Anything else there
        /// is not ours and stays.
        fn bind(dir: &Path, component: &'static str) -> io::Result<Endpoint> {
            let path = dir.join(format!("{component}.sock"));
            match fs::symlink_metadata(&path) {
                Ok(found) if found.file_type().is_socket() => fs::remove_file(&path)?,
                Ok(_) => return Err(io::Error::other("something else is in its place")),
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            let listener = UnixListener::bind(&path)?;
            let found = fs::symlink_metadata(&path)?;
            let endpoint = Endpoint {
                component,
                listener,
                path,
                made: (found.dev(), found.ino()),
            };
            fs::set_permissions(&endpoint.path, Permissions::from_mode(0o600))?;
            Ok(endpoint)
        }

        async fn serve(self, taker: Taker) {
            // A component's connections are its own: one that opens many shuts out no other.
            let room = Arc::new(Semaphore::new(CONNECTIONS_MAX / components().len()));
            let mut stopping = taker.stopping.clone();
            loop {
                let stream = tokio::select! {
                    () = stopped(&mut stopping) => return,
                    accepted = self.listener.accept() => match accepted {
                        Ok((stream, _)) => stream,
                        Err(e) => {
                            eprintln!("telemetry-store: endpoint {}: {e}", self.component);
                            tokio::time::sleep(BATCH_AGE).await;
                            continue;
                        }
                    },
                };
                let peer = stream.peer_cred().map(|peer| peer.uid());
                if !peer.is_ok_and(|uid| uid == taker.own || taker.root && uid == 0) {
                    taker.drop_one(reason::NOT_AUTHORIZED);
                } else if let Ok(place) = room.clone().try_acquire_owned() {
                    let (component, taker) = (self.component, taker.clone());
                    tokio::spawn(async move {
                        taker.read(component, stream).await;
                        drop(place);
                    });
                } else {
                    taker.drop_one(reason::UNAVAILABLE);
                }
            }
        }
    }

    impl Drop for Endpoint {
        fn drop(&mut self) {
            let found = fs::symlink_metadata(&self.path);
            if found.is_ok_and(|found| (found.dev(), found.ino()) == self.made) {
                let _ = fs::remove_file(&self.path);
            }
        }
    }

    /// What every connection needs.
    #[derive(Clone)]
    struct Taker {
        own: u32,
        /// Whether root may write here too.
        root: bool,
        give: mpsc::Sender<Record>,
        dropped: Arc<Mutex<Drops>>,
        stopping: watch::Receiver<bool>,
    }

    impl Taker {
        fn drop_one(&self, why: &'static str) {
            let mut dropped = self.dropped.lock().unwrap_or_else(PoisonError::into_inner);
            *dropped.entry(why).or_default() += 1;
        }

        /// Reads a connection to its end. At a stop it takes what has arrived and no more.
        async fn read(mut self, component: &str, mut stream: UnixStream) {
            let mut partial = Vec::new();
            let mut buffer = [0; RECORD_MAX_BYTES];
            loop {
                let read = tokio::select! {
                    biased;
                    () = stopped(&mut self.stopping) => break,
                    read = stream.read(&mut buffer) => read,
                };
                match read {
                    Ok(n @ 1..) if self.take(component, &mut partial, &buffer[..n]) => {}
                    _ => return,
                }
            }
            // Asked of the system itself: the runtime may not have heard yet of what came last.
            let Ok(mut stream) = stream.into_std() else {
                return;
            };
            let mut taken = 0;
            while taken < LAST_BYTES {
                match stream.read(&mut buffer) {
                    Ok(n @ 1..) if self.take(component, &mut partial, &buffer[..n]) => taken += n,
                    _ => return,
                }
            }
        }

        /// Takes the whole frames; `false` when a length cannot be one of ours, after which no boundary
        /// in the stream can be trusted.
        fn take(&self, component: &str, partial: &mut Vec<u8>, read: &[u8]) -> bool {
            partial.extend_from_slice(read);
            let mut from = 0;
            while let Some(length) = partial[from..].first_chunk::<4>() {
                let end = from + 4 + u32::from_be_bytes(*length) as usize;
                if end - from > RECORD_MAX_BYTES {
                    self.drop_one(reason::TOO_LARGE);
                    return false;
                }
                let Some(payload) = partial.get(from + 4..end) else {
                    break;
                };
                self.store(component, payload);
                from = end;
            }
            partial.drain(..from);
            true
        }

        fn store(&self, component: &str, payload: &[u8]) {
            match decode(payload) {
                Some(Message::Record(record)) if record.component() != component => {
                    self.drop_one(reason::NOT_AUTHORIZED);
                }
                Some(Message::Record(record)) => {
                    if self.give.try_send(record).is_err() {
                        self.drop_one(reason::QUEUE_FULL);
                    }
                }
                Some(Message::Dropped { totals, .. }) => {
                    let mut dropped = self.dropped.lock().unwrap_or_else(PoisonError::into_inner);
                    for (why, n) in totals {
                        *dropped.entry(why).or_default() += n;
                    }
                }
                None => self.drop_one(reason::INVALID),
            }
        }
    }
}

/// Whether kernel credentials permit this peer on the component's endpoint.
#[cfg(target_os = "linux")]
pub fn peer_allowed(
    _store_uid: u32,
    _peer_uid: Option<u32>,
    _component: &str,
    _engine_peer_root: bool,
) -> bool {
    todo!("peer UID policy")
}
