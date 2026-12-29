//! The re-index request queue: `docs/requests` (spec §6).
//!
//! A query inside the agent's sandbox never indexes; `ragon docs reindex` and `add` (and a query
//! that finds a collection with no index yet, where it can write) append a line here, and the
//! session process outside the sandbox drains it. The file may be written from inside the
//! sandbox, so its content is untrusted: a line is `index`, `index <name>` or `rebuild <name>`
//! with a valid collection name, and anything else is ignored.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Result;

/// What a line asks for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Request {
    /// Every collection's change scan.
    All,
    /// One collection's.
    One(String),
    /// One collection's database dropped and built again.
    Rebuild(String),
}

impl Request {
    fn line(&self) -> String {
        match self {
            Request::All => "index".into(),
            Request::One(name) => format!("index {name}"),
            Request::Rebuild(name) => format!("rebuild {name}"),
        }
    }

    fn parse(line: &str) -> Option<Request> {
        let mut words = line.split(' ');
        let verb = words.next()?;
        let name = words.next();
        if words.next().is_some() {
            return None;
        }
        let valid = |n: &str| crate::collections::validate_name(n).is_ok();
        match (verb, name) {
            ("index", None) => Some(Request::All),
            ("index", Some(n)) if valid(n) => Some(Request::One(n.to_string())),
            ("rebuild", Some(n)) if valid(n) => Some(Request::Rebuild(n.to_string())),
            _ => None,
        }
    }
}

pub fn path(docs_dir: &Path) -> PathBuf {
    docs_dir.join("requests")
}

const MAX_QUEUE_BYTES: u64 = 1 << 20;

// Lock a stable inode across both opening the append descriptor and rotating the queue.
fn lock_queue(docs_dir: &Path) -> Result<File> {
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(docs_dir.join("requests.lock"))?;
    lock.lock()?;
    Ok(lock)
}

/// Appends a request. Fails where the directory is read-only (the agent's read-only sandbox).
pub fn append(docs_dir: &Path, request: &Request) -> Result<()> {
    crate::store::create_private_dir(docs_dir)?;
    let _lock = lock_queue(docs_dir)?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path(docs_dir))?;
    let line = format!("{}\n", request.line());
    anyhow::ensure!(
        file.metadata()?.len().saturating_add(line.len() as u64) <= MAX_QUEUE_BYTES,
        "document index request queue is full"
    );
    file.write_all(line.as_bytes())?;
    Ok(())
}

/// Takes every pending request, without duplicates, and empties the queue. A file that is not a
/// regular file (a symlink planted to make the session read elsewhere) or is over 1 MiB yields
/// nothing.
pub fn drain(docs_dir: &Path) -> Vec<Request> {
    let Ok(_lock) = lock_queue(docs_dir) else {
        return Vec::new();
    };
    let file = path(docs_dir);
    let Ok(meta) = std::fs::symlink_metadata(&file) else {
        return Vec::new();
    };
    if !meta.file_type().is_file() || meta.len() > MAX_QUEUE_BYTES {
        let _ = std::fs::remove_file(&file);
        return Vec::new();
    }
    let taken = docs_dir.join(format!("requests.{}", std::process::id()));
    if std::fs::rename(&file, &taken).is_err() {
        return Vec::new();
    }
    let text = std::fs::read_to_string(&taken).unwrap_or_default();
    let _ = std::fs::remove_file(&taken);
    let mut out: Vec<Request> = text.lines().filter_map(Request::parse).collect();
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn drain_keeps_concurrent_rebuild() {
        use std::collections::BTreeSet;
        use std::sync::{Barrier, mpsc};

        let dir = tempfile::tempdir().unwrap();
        let docs = dir.path();
        let expected: BTreeSet<_> = (0..4096)
            .map(|index| Request::Rebuild(format!("notes-{index}")))
            .collect();
        // Exercise the race across independent rounds without timing the file operations.
        for _ in 0..32 {
            let start = Barrier::new(2);
            let (writer_done, reader) = mpsc::channel::<()>();

            let received: BTreeSet<_> = std::thread::scope(|scope| {
                let start_writer = &start;
                let requests = &expected;
                scope.spawn(move || {
                    start_writer.wait();
                    for request in requests {
                        append(docs, request).unwrap();
                    }
                    drop(writer_done);
                });

                start.wait();
                let mut received = BTreeSet::new();
                while reader.try_recv() == Err(mpsc::TryRecvError::Empty) {
                    received.extend(drain(docs));
                    std::thread::yield_now();
                }
                received.extend(drain(docs));
                received
            });

            let missing: Vec<_> = expected.difference(&received).take(4).collect();
            assert!(
                missing.is_empty(),
                "acknowledged rebuilds were lost: {missing:?}; received {} of {}",
                received.len(),
                expected.len()
            );
        }
    }

    #[test]
    fn drain_keeps_rebuilds_of_concurrent_writers() {
        let dir = tempfile::tempdir().unwrap();
        append(dir.path(), &Request::All).unwrap();

        // Pause a writer after opening the queue, while it owns the writer lock.
        let lock = std::fs::File::create(dir.path().join("requests.lock")).unwrap();
        lock.lock().unwrap();
        let mut writer = std::fs::OpenOptions::new()
            .append(true)
            .open(path(dir.path()))
            .unwrap();
        std::thread::scope(|scope| {
            let (started, ready) = std::sync::mpsc::channel();
            let (finished, result) = std::sync::mpsc::channel();
            let queue = dir.path();
            scope.spawn(move || {
                started.send(()).unwrap();
                finished.send(drain(queue)).unwrap();
            });
            ready.recv().unwrap();
            let early = result.recv_timeout(std::time::Duration::from_secs(1));
            writeln!(writer, "rebuild documents").unwrap();
            drop(writer);
            drop(lock);
            let mut requests = early.unwrap_or_else(|_| result.recv().unwrap());
            requests.extend(drain(queue));
            assert_eq!(
                requests,
                [Request::All, Request::Rebuild("documents".into())]
            );
        });
    }

    #[test]
    fn append_waits_for_the_queue_lock() {
        use std::sync::mpsc::{channel, RecvTimeoutError};
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let lock = lock_queue(dir.path()).unwrap();
        let queue = dir.path();
        std::thread::scope(|scope| {
            let (started, ready) = channel();
            let (finished, result) = channel();
            scope.spawn(move || {
                started.send(()).unwrap();
                finished.send(append(queue, &Request::All)).unwrap();
            });
            ready.recv().unwrap();
            let early = result.recv_timeout(Duration::from_secs(1));
            drop(lock);
            assert!(matches!(early, Err(RecvTimeoutError::Timeout)));
            result
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
        });
        assert_eq!(drain(queue), [Request::All]);
    }

    #[test]
    fn only_fixed_words_and_valid_names_count() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            path(dir.path()),
            "rm -rf /\nindex ../../etc\nindex; curl x\nrebuild\n",
        )
        .unwrap();
        assert!(drain(dir.path()).is_empty());
        append(dir.path(), &Request::One("documents".into())).unwrap();
        append(dir.path(), &Request::One("documents".into())).unwrap();
        append(dir.path(), &Request::Rebuild("notes".into())).unwrap();
        append(dir.path(), &Request::All).unwrap();
        assert_eq!(
            drain(dir.path()),
            vec![
                Request::All,
                Request::One("documents".into()),
                Request::Rebuild("notes".into())
            ]
        );
        assert!(drain(dir.path()).is_empty());
    }

    #[test]
    fn a_queue_over_one_mebibyte_is_dropped_unread() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(path(dir.path()), "index\n".repeat((1 << 20) / 6 + 1)).unwrap();
        assert!(drain(dir.path()).is_empty());
        assert!(!path(dir.path()).exists());
    }

    // Unprivileged POSIX symlink creation is Unix-only; Windows CI runners lack SeCreateSymbolicLinkPrivilege.
    #[cfg(unix)]
    #[test]
    fn a_planted_symlink_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("elsewhere"), "index\n").unwrap();
        std::os::unix::fs::symlink(dir.path().join("elsewhere"), path(dir.path())).unwrap();
        assert!(drain(dir.path()).is_empty());
        assert!(dir.path().join("elsewhere").exists());
    }
}
