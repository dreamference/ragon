//! The revocation journal of the public sign-in (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md PW-30,
//! PW-31): the refresh token of every internet session the node holds, until the primary has
//! confirmed its revocation. Sessions are in memory only and a refresh token does not expire, so
//! without it a restart or a crash (`disable` restarts the web server) would leave the tokens of the
//! sessions it ended alive at the primary.
//!
//! `revocations.json` in the node's `web-public` folder, mode 0600, replaced whole. It holds
//! secrets: nothing here is printed or logged. One process at a time holds it (`revocations.lock`),
//! so a second web server never revokes the sessions of the one that serves the page.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::PoisonError;

const FILE: &str = "revocations.json";
const LOCK: &str = "revocations.lock";
/// A journal above this is not one this node wrote.
const MAX_FILE: u64 = 1 << 20;
/// How long a restart waits for the server it replaces to let go.
const LOCK_TRIES: u32 = 50;
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_millis(100);

#[derive(Default)]
struct State {
    held: BTreeSet<String>,
    lock: Option<std::fs::File>,
}

pub struct Journal {
    folder: PathBuf,
    state: Mutex<State>,
}

impl Journal {
    /// The journal in `folder`, and the refresh tokens a server before this one left unrevoked.
    /// Err when it is there and cannot be read or another server holds it: fail closed. Nothing is
    /// made on a node that never held a session.
    pub fn open(folder: &Path) -> Result<(Journal, Vec<String>), String> {
        let mut state = State::default();
        if folder.join(FILE).exists() {
            state.lock = Some(lock(folder)?);
            state.held = read(&folder.join(FILE))?;
        }
        let left = state.held.iter().cloned().collect();
        Ok((Journal { folder: folder.to_path_buf(), state: Mutex::new(state) }, left))
    }

    /// Records a token the node now holds. Err means it is not on disk.
    pub fn add(&self, token: &str) -> Result<(), String> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.lock.is_none() {
            state.lock = Some(lock(&self.folder)?);
            let found = read(&self.folder.join(FILE))?;
            state.held.extend(found);
        }
        if !state.held.insert(token.to_string()) {
            return Ok(());
        }
        let written = write(&self.folder, &state.held);
        if written.is_err() {
            state.held.remove(token);
        }
        written
    }

    /// Forgets a token the primary confirmed as revoked. A write that fails leaves it on disk,
    /// where the next start revokes it once more.
    pub fn remove(&self, token: &str) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.held.remove(token) && write(&self.folder, &state.held).is_err() {
            eprintln!("public sign-in: the revocation journal could not be updated");
        }
    }

    pub fn is_empty(&self) -> bool {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).held.is_empty()
    }
}

fn lock(folder: &Path) -> Result<std::fs::File, String> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(folder).map_err(|error| format!("{}: {error}", folder.display()))?;
    let path = folder.join(LOCK);
    let mut options = std::fs::OpenOptions::new();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    for _ in 0..LOCK_TRIES {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(LOCK_WAIT),
            Err(std::fs::TryLockError::Error(error)) => return Err(format!("{}: {error}", path.display())),
        }
    }
    Err("another web server holds the revocation journal".to_string())
}

fn read(path: &Path) -> Result<BTreeSet<String>, String> {
    #[derive(serde::Deserialize)]
    struct Record {
        refresh: BTreeSet<String>,
    }
    let bad = |error: String| format!("{}: {error}", path.display());
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(error) => return Err(bad(error.to_string())),
    };
    if !meta.is_file() || meta.len() > MAX_FILE {
        return Err(bad("not a plain, small file".to_string()));
    }
    let bytes = std::fs::read(path).map_err(|error| bad(error.to_string()))?;
    // The parser's words can quote the file, which holds tokens: they are not passed on.
    serde_json::from_slice::<Record>(&bytes).map(|record| record.refresh).map_err(|_| bad("not a journal".to_string()))
}

fn write(folder: &Path, held: &BTreeSet<String>) -> Result<(), String> {
    let text = serde_json::json!({ "refresh": held }).to_string();
    if text.len() as u64 > MAX_FILE {
        return Err(format!("{}: revocation journal is full", folder.display()));
    }
    let temporary = folder.join(format!(".revocations-{}-{}", std::process::id(), rand::random::<u64>()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let written = options
        .open(&temporary)
        .and_then(|mut file| file.write_all(text.as_bytes()).and_then(|()| file.sync_all()))
        .and_then(|()| std::fs::rename(&temporary, folder.join(FILE)));
    #[cfg(unix)]
    let written = written.and_then(|()| std::fs::File::open(folder)?.sync_all());
    written.map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        format!("{}: {error}", folder.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_journal_keeps_every_record_it_can_reopen() {
        let folder = tempfile::tempdir().unwrap();
        let token = |n: u64| format!("{n:043}");
        let limit = (MAX_FILE - 14) / 46;
        let before: BTreeSet<_> = (0..limit).map(token).collect();
        write(folder.path(), &before).unwrap();

        let (journal, _) = Journal::open(folder.path()).unwrap();
        assert!(journal.add(&token(limit)).is_err(), "a full journal must refuse the next record");
        drop(journal);

        let (_, reopened) = Journal::open(folder.path()).unwrap();
        assert_eq!(reopened.into_iter().collect::<BTreeSet<_>>(), before);
    }
}
