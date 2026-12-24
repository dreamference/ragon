//! The searches for the advisor node that remember what they find: two can run at the same time, and an
//! older one never replaces what a newer one found.
use crate::store::{private_dir, private_file};
use serde_json::{Value, json};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Which search began last, and which one's result is stored.
const RECORD: &str = "searches.json";
/// Held for the moment a record is read and written.
const RECORD_LOCK: &str = "searches.lock";

fn lock_file(home: &Path, name: &str) -> Option<File> {
    private_dir(home);
    OpenOptions::new().create(true).truncate(false).write(true).open(home.join(name)).ok()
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
