//! The re-index request queue: `<state>/code_index.requests` (spec §4).
//!
//! A query inside Codex's sandbox cannot start an indexer, so it appends one line here when it can
//! write the directory, and the session process, outside the sandbox, drains it. The file is
//! written from inside the sandbox, so its content is untrusted: a line is one of two fixed words
//! and anything else is ignored.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Result;

/// What a line may ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Request {
    /// The universal layer and the static exact layers.
    Index,
    /// Also the executing exact layers, where the repository is trusted and admission allows.
    IndexExact,
}

impl Request {
    fn word(self) -> &'static str {
        match self {
            Request::Index => "index",
            Request::IndexExact => "index-exact",
        }
    }
}

const LOCK_FILE: &str = "code_index.requests.lock";

pub fn path(state_dir: &Path) -> PathBuf {
    state_dir.join("code_index.requests")
}

/// Appends a request line. Fails where the directory is read-only (the `read-only` sandbox).
pub fn append(state_dir: &Path, request: Request) -> Result<()> {
    append_with(state_dir, request, || {})
}

fn append_with(state_dir: &Path, request: Request, before_write: impl FnOnce()) -> Result<()> {
    // A drain renames the queue. Lock a separate inode that survives that rename.
    let lock = crate::paths::state_file_in(state_dir, LOCK_FILE)?;
    lock.lock()?;
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    // Never through a planted symlink, and no blocking on a FIFO.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    let mut file = options.open(path(state_dir))?;
    before_write();
    writeln!(file, "{}", request.word())?;
    // Closing alone leaves the lock with a program another thread is just starting (fork copies it).
    lock.unlock()?;
    Ok(())
}

/// Takes every pending request, coalesced to the strongest one, and empties the queue.
///
/// Only the exact words count; a file of any other content, or one that is not a regular file
/// (a symlink planted to make the session read elsewhere), yields nothing.
pub fn drain(state_dir: &Path) -> Option<Request> {
    let file = path(state_dir);
    std::fs::symlink_metadata(&file).ok()?;
    // A busy writer will be picked up by the next session tick.
    let lock = crate::paths::state_file_in(state_dir, LOCK_FILE).ok()?;
    lock.try_lock().ok()?;
    let meta = std::fs::symlink_metadata(&file).ok()?;
    if !meta.file_type().is_file() || meta.len() > 1 << 20 {
        let _ = std::fs::remove_file(&file);
        return None;
    }
    let taken = state_dir.join(format!("code_index.requests.{}", std::process::id()));
    std::fs::rename(&file, &taken).ok()?;
    let text = std::fs::read_to_string(&taken).unwrap_or_default();
    let _ = std::fs::remove_file(&taken);
    text.lines()
        .filter_map(|line| match line {
            "index" => Some(Request::Index),
            "index-exact" => Some(Request::IndexExact),
            _ => None,
        })
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acknowledged_exact_survives_drain() {
        let state = tempfile::tempdir().unwrap();
        append(state.path(), Request::Index).unwrap();
        // Drain after the second writer opens the queue, before it publishes its request.
        let mut first = None;
        append_with(state.path(), Request::IndexExact, || {
            first = drain(state.path())
        })
        .unwrap();
        assert_eq!(first.max(drain(state.path())), Some(Request::IndexExact));
        assert_eq!(drain(state.path()), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_starts_during_an_append_does_not_keep_the_queue_locked() {
        use std::io::Read;
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        let state = tempfile::tempdir().unwrap();
        let (mut forked, tell) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut starter = None;
        append_with(state.path(), Request::Index, || {
            // Between fork and exec the child holds a copy of every descriptor, the lock's too.
            starter = Some(std::thread::spawn(move || {
                let mut command = std::process::Command::new("true");
                unsafe {
                    command.pre_exec(move || {
                        libc::write(tell.as_raw_fd(), b"x".as_ptr().cast(), 1);
                        libc::sleep(2);
                        Ok(())
                    })
                };
                command.status()
            }));
            forked.read_exact(&mut [0]).unwrap();
        })
        .unwrap();
        assert_eq!(drain(state.path()), Some(Request::Index));
        assert!(starter.unwrap().join().unwrap().unwrap().success());
    }

    #[test]
    fn only_fixed_words_count() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(path(dir.path()), "rm -rf /\nindex; curl x\n").unwrap();
        assert_eq!(drain(dir.path()), None);
        for _ in 0..10 {
            append(dir.path(), Request::Index).unwrap();
        }
        assert_eq!(drain(dir.path()), Some(Request::Index));
        assert_eq!(drain(dir.path()), None);
        append(dir.path(), Request::Index).unwrap();
        append(dir.path(), Request::IndexExact).unwrap();
        assert_eq!(drain(dir.path()), Some(Request::IndexExact));
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_without_a_reader_is_refused_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir(&state).unwrap();
        let fifo = path(&state);
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        let queued = state.clone();
        std::thread::spawn(move || {
            let _ = tx.send(append(&queued, Request::IndexExact).is_err());
        });
        match rx.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(refused) => assert!(refused),
            Err(_) => {
                // Release the blocked open before failing.
                let _reader = std::fs::File::open(&fifo);
                panic!("queueing into a FIFO without a reader blocked");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_planted_symlink_is_neither_read_nor_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        std::fs::write(&outside, "index\n").unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir(&state).unwrap();
        std::os::unix::fs::symlink(&outside, path(&state)).unwrap();
        assert!(append(&state, Request::IndexExact).is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "index\n");
        assert_eq!(drain(&state), None);
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "index\n");
    }

    #[test]
    fn a_queue_past_a_mebibyte_is_dropped_unread() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(path(dir.path()), "index\n".repeat(200_000)).unwrap();
        assert_eq!(drain(dir.path()), None);
        assert!(!path(dir.path()).exists());
    }
}
