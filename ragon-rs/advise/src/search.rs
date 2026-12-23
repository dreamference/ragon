//! The searches for the advisor that run beside a session: one at a time per advisor folder, not
//! again at every start, and an older one never replaces what a newer one found.
use crate::store::{private_dir, private_file};
use serde_json::{Value, json};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How long a start does not search again after a search that found no advisor. A node paired since
/// then is searched for at once.
pub const RETRY_AFTER: Duration = Duration::from_secs(15 * 60);

/// Which search began last, which one's result is stored, and when a start last began one.
const RECORD: &str = "searches.json";
/// Held for the moment a record is read and written.
const RECORD_LOCK: &str = "searches.lock";
/// Held by the search beside a session for as long as it runs; the system releases it if it dies.
const RUNNING_LOCK: &str = "search.lock";

fn lock_file(home: &Path, name: &str) -> Option<File> {
    private_dir(home);
    OpenOptions::new().create(true).truncate(false).write(true).open(home.join(name)).ok()
}

fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

/// Changes the record under its lock. `None` when the folder cannot be written.
fn update<T>(home: &Path, change: impl FnOnce(&mut Value) -> T) -> Option<T> {
    let lock = lock_file(home, RECORD_LOCK)?;
    // A file system without locks still gets the record, only without the exclusion.
    let _ = lock.lock();
    let path = home.join(RECORD);
    let mut record = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let result = change(&mut record);
    private_file(&path, false)?.write_all(record.to_string().as_bytes()).ok()?;
    Some(result)
}

/// One search of the network. Begin it before looking, so that its result can be placed among those
/// of searches that ran at the same time.
pub struct Search {
    home: PathBuf,
    number: u64,
}

impl Search {
    pub fn begin(home: &Path) -> Search {
        let number = update(home, |record| {
            let number = record["begun"].as_u64().unwrap_or(0) + 1;
            record["begun"] = json!(number);
            number
        });
        Search { home: home.to_path_buf(), number: number.unwrap_or(0) }
    }

    /// Remembers the advisor's name for the next session, unless a search that began later has
    /// already stored one.
    pub fn remember(self, name: &str) {
        update(&self.home, |record| {
            if self.number > record["stored"].as_u64().unwrap_or(0) {
                record["stored"] = json!(self.number);
                crate::resolve::remember(&self.home, name);
            }
        });
    }
}

/// Whether a session's start should search beside the session: no such search is running, and none
/// began in the last [`RETRY_AFTER`] or since the newest pairing. True also records this one.
pub fn claim(home: &Path, newest_pairing: Option<SystemTime>, now: SystemTime) -> bool {
    if hold(home).is_none() {
        return false;
    }
    update(home, |record| {
        let now = millis(now);
        let recent = record["started_ms"].as_u64().is_some_and(|last| {
            // A clock set back counts as long ago.
            now.checked_sub(last).is_some_and(|age| age < RETRY_AFTER.as_millis() as u64)
                && newest_pairing.is_none_or(|paired| millis(paired) < last)
        });
        if !recent {
            record["started_ms"] = json!(now);
        }
        !recent
    })
    .unwrap_or(false)
}

/// The place of the one search beside a session, kept while the file is held; `None` when another
/// search has it.
pub fn hold(home: &Path) -> Option<File> {
    let file = lock_file(home, RUNNING_LOCK)?;
    match file.try_lock() {
        Err(TryLockError::WouldBlock) => None,
        Ok(()) | Err(TryLockError::Error(_)) => Some(file),
    }
}
