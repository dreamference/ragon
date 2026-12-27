//! Two fixed-size, checksummed records. A torn or unreadable slot fails closed.

use crate::{History, Store, policy::Record};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

const SLOT_BYTES: usize = 1024;
const SLOT_COUNT: u64 = 2;
const MAGIC: &[u8; 8] = b"RAGONWD1";
const HEADER_BYTES: usize = 12;
const FILE_BYTES: u64 = SLOT_BYTES as u64 * SLOT_COUNT;

#[derive(Serialize, Deserialize)]
struct Frame {
    generation: u64,
    record: Record,
}

/// A locked ledger in a protected machine-state directory. Keep the file in place
/// throughout the installation, including upgrades, rollbacks and concurrent readers.
pub struct FileLedger {
    file: Lease,
    frame: Frame,
    #[cfg(unix)]
    path: std::path::PathBuf,
}

/// The ledger's file with its lock. Closing the file is not enough to give the lock back: a program that
/// another thread starts at that moment has a copy of every open file until it runs.
struct Lease(File);

impl Lease {
    fn take(file: File) -> io::Result<Self> {
        lock(&file)?;
        Ok(Self(file))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // Without an answer the lock goes when the last copy closes.
        let _ = self.0.unlock();
    }
}

impl FileLedger {
    /// Provision in an existing protected directory after verifying this is a fresh
    /// installation. Never call this in response to a missing runtime ledger.
    /// On Windows the file inherits the protected directory's permissions.
    pub fn initialize_verified_install(path: &Path) -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut lease = Lease::take(options.open(path)?)?;
        let file = &mut lease.0;
        let record = Record::default();
        for generation in 1..=SLOT_COUNT {
            write_frame(file, &Frame { generation, record })?;
        }
        file.sync_all()?;
        #[cfg(unix)]
        sync_parent(path)?;
        Ok(())
    }

    /// Take the exclusive lease without waiting. Existing ledger corruption is an error
    /// even if one of the slots still passes its checksum.
    pub fn try_open(path: &Path) -> io::Result<Self> {
        let mut lease = Lease::take(OpenOptions::new().read(true).write(true).open(path)?)?;
        let file = &mut lease.0;
        if file.metadata()?.len() != FILE_BYTES {
            return Err(invalid());
        }
        let even = read_frame(file, 0)?;
        let odd = read_frame(file, 1)?;
        if even.generation.abs_diff(odd.generation) != 1 {
            return Err(invalid());
        }
        let frame = if even.generation > odd.generation {
            even
        } else {
            odd
        };
        Ok(Self {
            file: lease,
            frame,
            #[cfg(unix)]
            path: path.to_owned(),
        })
    }

    /// What the status page may show. Take it between ticks: the ledger is the repair lease.
    pub fn history(&self) -> History {
        self.frame.record.history()
    }
}

impl Store for FileLedger {
    fn record(&self) -> Record {
        self.frame.record
    }

    fn persist(&mut self, record: Record) -> io::Result<()> {
        // Provisioning might have stopped after writing both initial slots and
        // before flushing the directory entry. Check it before the first change.
        #[cfg(unix)]
        if self.frame.generation == SLOT_COUNT {
            sync_parent(&self.path)?;
        }
        let generation = self.frame.generation.checked_add(1).ok_or_else(invalid)?;
        let frame = Frame { generation, record };
        write_frame(&mut self.file.0, &frame)?;
        self.file.0.sync_all()?;
        self.frame = frame;
        Ok(())
    }
}

#[cfg(unix)]
pub(crate) fn sync_parent(path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    File::open(parent.unwrap_or_else(|| Path::new(".")))?.sync_all()
}

fn lock(file: &File) -> io::Result<()> {
    use std::fs::TryLockError;
    file.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => io::ErrorKind::WouldBlock.into(),
        TryLockError::Error(error) => error,
    })
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid watchdog ledger")
}

fn write_frame(file: &mut File, frame: &Frame) -> io::Result<()> {
    let mut bytes = [0; SLOT_BYTES];
    bytes[..MAGIC.len()].copy_from_slice(MAGIC);
    let payload = serde_json::to_vec(frame).map_err(io::Error::other)?;
    if payload.len() >= SLOT_BYTES - HEADER_BYTES {
        return Err(invalid());
    }
    bytes[HEADER_BYTES..HEADER_BYTES + payload.len()].copy_from_slice(&payload);
    let checksum = crc32fast::hash(&bytes[HEADER_BYTES..]);
    bytes[MAGIC.len()..HEADER_BYTES].copy_from_slice(&checksum.to_le_bytes());
    file.seek(SeekFrom::Start(
        frame.generation % SLOT_COUNT * SLOT_BYTES as u64,
    ))?;
    file.write_all(&bytes)
}

fn read_frame(file: &mut File, slot: u64) -> io::Result<Frame> {
    let mut bytes = [0; SLOT_BYTES];
    file.seek(SeekFrom::Start(slot * SLOT_BYTES as u64))?;
    file.read_exact(&mut bytes)?;
    let checksum = crc32fast::hash(&bytes[HEADER_BYTES..]).to_le_bytes();
    if bytes[..MAGIC.len()] != *MAGIC || bytes[MAGIC.len()..HEADER_BYTES] != checksum {
        return Err(invalid());
    }
    let payload = &bytes[HEADER_BYTES..];
    let end = payload
        .iter()
        .position(|byte| *byte == 0)
        .ok_or_else(invalid)?;
    let frame: Frame = serde_json::from_slice(&payload[..end]).map_err(|_| invalid())?;
    if frame.generation == 0 || frame.generation % SLOT_COUNT != slot {
        return Err(invalid());
    }
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a program started by another thread has until it runs: a copy of the open file.
    #[test]
    fn a_ledger_given_back_is_free_although_a_starting_program_has_a_copy_of_its_file() {
        let (_directory, path) = crate::tests::ledger();
        let ledger = FileLedger::try_open(&path).unwrap();
        let copy = ledger.file.0.try_clone().unwrap();
        let refused = FileLedger::try_open(&path).err().unwrap();
        assert_eq!(refused.kind(), io::ErrorKind::WouldBlock);
        drop(ledger);
        FileLedger::try_open(&path).unwrap();
        drop(copy);
    }
}
