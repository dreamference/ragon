use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::WaitCode;

const RECORD: &str = "sign-in-wait.json";
const MIRROR: &str = "sign-in-wait.json.bak";
const HOUR: u64 = 3600;

/// The current account and pairing identity. The raw key is never retained.
pub struct Pairing {
    user_id: String,
    pairing_hash: String,
}

impl Pairing {
    pub fn new(user_id: &str, key: &[u8]) -> Self {
        Self {
            user_id: user_id.to_owned(),
            pairing_hash: format!("{:x}", Sha256::digest(key)),
        }
    }
}

/// An unacknowledged recovery attempt. Dropping it leaves the row for retry.
pub struct Recovery {
    row: Row,
    _delivery_lock: File,
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Row {
    conversation_id: String,
    user_id: String,
    pairing_hash: String,
    code: WaitCode,
    time: u64,
}

impl Row {
    fn belongs_to(&self, conversation_id: &str, pairing: &Pairing) -> bool {
        self.conversation_id == conversation_id
            && self.user_id == pairing.user_id
            && self.pairing_hash == pairing.pairing_hash
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    waiting: Vec<Row>,
    // Acknowledged private notices and generic group notices need no recovery.
    // They still suppress another wait until the reserved hour has elapsed.
    cooldown: Vec<Row>,
}

/// Reservations in one bridge state folder. All workers must use that same folder.
pub struct WaitStore {
    state_dir: PathBuf,
}

impl WaitStore {
    pub fn new(state_dir: &Path) -> Self {
        Self {
            state_dir: state_dir.to_owned(),
        }
    }

    /// Reserve a send for this conversation before contacting the messenger.
    ///
    /// The caller checks the live pairing and sender authorization first. Pass Unix
    /// time in seconds.
    pub fn reserve(
        &self,
        conversation_id: &str,
        pairing: &Pairing,
        code: WaitCode,
        now: u64,
    ) -> io::Result<bool> {
        self.reserve_line(conversation_id, pairing, code, now, true)
    }

    /// Reserve the same hour for a generic group line, without queuing a recovery line.
    pub fn reserve_group(
        &self,
        conversation_id: &str,
        pairing: &Pairing,
        code: WaitCode,
        now: u64,
    ) -> io::Result<bool> {
        self.reserve_line(conversation_id, pairing, code, now, false)
    }

    fn reserve_line(
        &self,
        conversation_id: &str,
        pairing: &Pairing,
        code: WaitCode,
        now: u64,
        private: bool,
    ) -> io::Result<bool> {
        let _lock = self.lock()?;
        let mut record = self.read()?;
        if let Some(row) = record
            .waiting
            .iter_mut()
            .chain(&mut record.cooldown)
            .find(|row| row.belongs_to(conversation_id, pairing))
        {
            if now < row.time {
                // Keep the reservation but bound suppression to one hour on the new clock.
                row.time = now;
                self.write(&record)?;
                return Ok(false);
            }
            if now - row.time < HOUR {
                return Ok(false);
            }
        }
        record
            .waiting
            .retain(|row| row.conversation_id != conversation_id);
        record.cooldown.retain(|row| {
            row.conversation_id != conversation_id && now.saturating_sub(row.time) < HOUR
        });
        let row = Row {
            conversation_id: conversation_id.to_owned(),
            user_id: pairing.user_id.clone(),
            pairing_hash: pairing.pairing_hash.clone(),
            code,
            time: now,
        };
        if private {
            record.waiting.push(row);
        } else {
            record.cooldown.push(row);
        }
        self.write(&record)?;
        Ok(true)
    }

    /// Begin a recovery send after the route is OK and the conversation is still
    /// private and authorized for this pairing.
    ///
    /// An existing recovery send in this state folder returns `WouldBlock`. The
    /// caller can retry before answering rather than treating the line as absent.
    pub fn pending(
        &self,
        conversation_id: &str,
        pairing: &Pairing,
    ) -> io::Result<Option<Recovery>> {
        let _lock = self.lock()?;
        let mut record = self.read()?;
        let Some(index) = record
            .waiting
            .iter()
            .position(|row| row.belongs_to(conversation_id, pairing))
        else {
            return Ok(None);
        };
        let delivery_lock = open_lock(&self.state_dir.join("sign-in-wait-delivery.lock"))?;
        match delivery_lock.try_lock() {
            Ok(()) => {
                // Check that the recovery can be acknowledged before handing it out.
                self.write(&record)?;
                Ok(Some(Recovery {
                    row: record.waiting.swap_remove(index),
                    _delivery_lock: delivery_lock,
                }))
            }
            Err(TryLockError::WouldBlock) => Err(io::ErrorKind::WouldBlock.into()),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }

    /// Acknowledge the exact row the messenger accepted, keeping only its cooldown.
    pub fn delivered(&self, recovery: Recovery) -> io::Result<()> {
        let _lock = self.lock()?;
        let mut record = self.read()?;
        if let Some(index) = record.waiting.iter().position(|row| *row == recovery.row) {
            record.cooldown.push(record.waiting.remove(index));
            self.write(&record)?;
        }
        Ok(())
    }

    /// Remove recovery and cooldown on unpairing or account/primary change.
    /// A stale caller cannot remove a new pairing's row.
    pub fn discard(&self, conversation_id: &str, pairing: &Pairing) -> io::Result<()> {
        let _lock = self.lock()?;
        let mut record = self.read()?;
        let previous_count = record.waiting.len() + record.cooldown.len();
        record
            .waiting
            .retain(|row| !row.belongs_to(conversation_id, pairing));
        record
            .cooldown
            .retain(|row| !row.belongs_to(conversation_id, pairing));
        if record.waiting.len() + record.cooldown.len() != previous_count {
            self.write(&record)?;
        }
        Ok(())
    }

    fn lock(&self) -> io::Result<File> {
        fs::create_dir_all(&self.state_dir)?;
        // Lock a stable file: replacing the JSON must not change the inode workers lock.
        let lock = open_lock(&self.state_dir.join("sign-in-wait.lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    fn read(&self) -> io::Result<Record> {
        if let Some(record) = read_record(&self.state_dir.join(RECORD))? {
            return Ok(record);
        }
        Ok(read_record(&self.state_dir.join(MIRROR))?.unwrap_or_default())
    }

    fn write(&self, record: &Record) -> io::Result<()> {
        let bytes = serde_json::to_vec(record)?;
        // Commit the record first. A single damaged file can be recovered from
        // the mirror, which can trail one state change if a write stops partway.
        for name in [RECORD, MIRROR] {
            let mut temporary = tempfile::NamedTempFile::new_in(&self.state_dir)?;
            temporary.write_all(&bytes)?;
            temporary.as_file().sync_all()?;
            temporary
                .persist(self.state_dir.join(name))
                .map_err(|error| error.error)?;
        }
        #[cfg(unix)]
        File::open(&self.state_dir)?.sync_all()?;
        Ok(())
    }
}

fn open_lock(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)
}

fn read_record(path: &Path) -> io::Result<Option<Record>> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}
