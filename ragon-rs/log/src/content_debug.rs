//! The private record of what was said in a turn, for the user who wants to look into it
//! (specs/DREAMFERENCE_OBSERVABILITY.md O4 and §2.4).
//!
//! Off by default. The switch is the file `on` in the store's own directory, `content-debug` in the
//! user's Ragon home: no log level, project or imported configuration sets it. A record is one file,
//! kept until the user deletes it. When the store is full new text is refused and counted; nothing
//! that is there makes room. The logs, the trace store, the Admin pages and the exporter do not know
//! this directory, and a support bundle takes a record only when the user names it.

use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// The directory in the Ragon home.
pub const DIRECTORY: &str = "content-debug";
/// What all records together may take.
pub const QUOTA_BYTES: u64 = 256 * 1024 * 1024;
const SWITCH: &str = "on";
const LOCK: &str = "lock";
const REFUSED: &str = "refused";

#[derive(Clone, Debug)]
pub struct Store {
    dir: PathBuf,
    quota: u64,
}

/// One turn's record.
#[derive(Clone, Debug)]
pub struct Record {
    store: Store,
    id: String,
}

/// What the user sees of a record: never its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub started_ms: u64,
    pub bytes: u64,
}

/// Whether `id` has the form of a record's name, `<milliseconds>-<8 hex digits>`.
fn started_ms(id: &str) -> Option<u64> {
    let (ms, tail) = id.split_once('-')?;
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    (ms.len() == 13 && ms.bytes().all(|b| b.is_ascii_digit()) && tail.len() == 8 && tail.bytes().all(hex))
        .then(|| ms.parse().ok())?
}

impl Store {
    /// The store of the Ragon home `home`.
    pub fn new(home: &Path) -> Store {
        Store::with_quota(home, QUOTA_BYTES)
    }

    pub fn with_quota(home: &Path, quota: u64) -> Store {
        Store { dir: home.join(DIRECTORY), quota }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn quota(&self) -> u64 {
        self.quota
    }

    /// Whether the user switched it on. Anything but a plain file is off.
    pub fn is_on(&self) -> bool {
        fs::symlink_metadata(self.dir.join(SWITCH)).is_ok_and(|m| m.is_file())
    }

    pub fn switch(&self, on: bool) -> io::Result<()> {
        let path = self.dir.join(SWITCH);
        if on {
            crate::telemetry::private_dir(&self.dir)?;
            private_file(OpenOptions::new().append(true).create(true), &path).map(drop)
        } else {
            absent_is_ok(fs::remove_file(path))
        }
    }

    /// Starts the record of a turn; `None` while the switch is off or when the store takes no more.
    pub fn begin(&self, now_ms: u64) -> Option<Record> {
        if !self.is_on() {
            return None;
        }
        let mut tail = [0; 4];
        getrandom::getrandom(&mut tail).ok()?;
        let id = format!("{now_ms:013}-{:08x}", u32::from_be_bytes(tail));
        let record = Record { store: self.clone(), id };
        let made = self.locked(|| {
            private_file(OpenOptions::new().append(true).create_new(true), &record.path()).map(drop)
        });
        if made.is_err() {
            self.refuse();
            return None;
        }
        Some(record)
    }

    /// The records, oldest first.
    pub fn list(&self) -> Vec<Entry> {
        let Ok(entries) = fs::read_dir(&self.dir) else { return Vec::new() };
        let mut found: Vec<Entry> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let id = name.strip_suffix(".jsonl")?;
                let bytes = entry.metadata().ok().filter(fs::Metadata::is_file)?.len();
                Some(Entry { id: id.to_string(), started_ms: started_ms(id)?, bytes })
            })
            .collect();
        found.sort_by(|a, b| a.id.cmp(&b.id));
        found
    }

    /// How many texts were refused since the user last deleted a record.
    pub fn refused(&self) -> u64 {
        fs::read_to_string(self.dir.join(REFUSED)).ok().and_then(|n| n.trim().parse().ok()).unwrap_or(0)
    }

    /// Deletes one record; `false` when there is none of that name.
    pub fn delete(&self, id: &str) -> io::Result<bool> {
        if started_ms(id).is_none() {
            return Ok(false);
        }
        self.locked(|| match fs::remove_file(self.path(id)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            other => {
                other?;
                absent_is_ok(fs::remove_file(self.dir.join(REFUSED)))?;
                Ok(true)
            }
        })
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.jsonl"))
    }

    /// Runs `f` while no other process of this account changes the store.
    fn locked<T>(&self, f: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        crate::telemetry::private_dir(&self.dir)?;
        // Readable too: Windows refuses to lock a file opened only for append.
        let lock = private_file(OpenOptions::new().read(true).append(true).create(true), &self.dir.join(LOCK))?;
        lock.lock()?;
        f()
    }

    fn refuse(&self) {
        let count = || fs::write(self.dir.join(REFUSED), (self.refused() + 1).to_string());
        let _ = self.locked(count);
    }
}

impl Record {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn path(&self) -> PathBuf {
        self.store.path(&self.id)
    }

    /// Adds one text as a line. `false` when it is not kept: the store is full, was switched off, or
    /// the user has deleted the record.
    pub fn add(&self, now_ms: u64, kind: &str, content: &Value) -> bool {
        if !self.store.is_on() || !self.path().exists() {
            return false;
        }
        let mut line = json!({ "ts_ms": now_ms, "kind": kind, "content": content }).to_string();
        line.push('\n');
        let added = self.store.locked(|| {
            let used: u64 = self.store.list().iter().map(|e| e.bytes).sum();
            if used + line.len() as u64 > self.store.quota {
                return Err(io::Error::from(io::ErrorKind::QuotaExceeded));
            }
            // Not created again: the user may have deleted it by now.
            let mut file = OpenOptions::new().write(true).open(self.path())?;
            let before = file.seek(SeekFrom::End(0))?;
            // A full disk leaves no half line.
            file.write_all(line.as_bytes()).inspect_err(|_| drop(file.set_len(before)))
        });
        match added {
            Ok(()) => true,
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    self.store.refuse();
                }
                false
            }
        }
    }
}

fn absent_is_ok(result: io::Result<()>) -> io::Result<()> {
    result.or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
}

/// Opens a file only this account can read; the directory is its own, see `private_dir`.
fn private_file(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path)
}
