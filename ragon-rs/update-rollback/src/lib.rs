//! Update rollback on Linux (specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md, tracker #216).
//!
//! A version lives in a sealed generation folder. One record names the installed generation; an
//! update or a rollback changes the record, not the programs. [`Engine`] runs both and finishes or
//! reverses an interrupted one, [`entry`] tells a guarded entry what it may start, and [`cli`] is the
//! command line of `ragon-rescue`. Everything that touches services, images or stores goes through
//! [`Host`].
//!
//! There is no function here that creates the first record: turning the switch on is blocked by R1 of
//! the spec's §8. Without a record an update works as it did before and a rollback is refused.

pub mod cli;
mod engine;
mod files;
mod record;

pub use engine::{Engine, Outcome, Plan, Update};
pub use files::{Change, Launch, Manifest, Model, atomic_write, build};
pub use record::{FORMAT, Generation, Operation, Record, State, entry};

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// Kept free, and preallocated, so that a full disk cannot stop the record or a restore (§4).
pub const RESERVE_BYTES: u64 = 2_000_000_000;

/// A message for the person who asked.
pub type Result<T> = std::result::Result<T, String>;

/// Where one installation keeps its generations and its record.
#[derive(Clone, Debug)]
pub struct Layout {
    pub generations: PathBuf,
    /// The record, the lock, the saved copies and the preallocated file.
    pub state: PathBuf,
    /// The lock of today's updater, held together with the shared one.
    pub install_lock: PathBuf,
    pub reserve_bytes: u64,
}

impl Layout {
    pub fn generation(&self, id: &str) -> PathBuf {
        self.generations.join(id)
    }

    pub fn record(&self) -> PathBuf {
        self.state.join("record.json")
    }

    fn lock(&self) -> PathBuf {
        self.state.join("update.lock")
    }

    fn reserve(&self) -> PathBuf {
        self.state.join("reserve")
    }

    fn saved(&self, id: &str) -> PathBuf {
        self.state.join("saved").join(id)
    }
}

/// The machine under the transaction.
pub trait Host {
    /// Free bytes on the volume of `path`, and the name to show for that volume.
    fn free_space(&self, path: &Path) -> io::Result<(String, u64)>;
    /// The names of the services that stop, for the question.
    fn services(&self) -> Vec<String>;
    fn model_loads(&self, launch: &Launch) -> bool;
    fn needs_administrator(&self) -> bool;
    /// Every service starts through its guarded entry, boot recovery is enabled, and no container
    /// restarts on its own (§7). An error refuses before the first hold.
    fn guards(&self) -> Result<()>;
    /// Whether the image with this local ID is present. Never pulls.
    fn image_present(&self, id: &str) -> bool;
    /// Every live store and its format, opened read-only. An unreadable store is an error.
    fn stores(&self) -> Result<BTreeMap<String, String>>;
    /// Refuse new work. An error names the running job or open session.
    fn hold(&mut self) -> Result<()>;
    /// Stop every service and prove it by its lock.
    fn stop(&mut self) -> Result<()>;
    /// Start the services of the generation in `folder`, closed to work, from its launch record.
    fn start(&mut self, folder: &Path, launch: &Launch) -> Result<()>;
    fn healthy(&mut self) -> bool;
    /// Open the running services to work.
    fn open(&mut self);
    fn alert(&mut self, message: &str);
    /// Replace the record. Returns only when the new one survives loss of power.
    fn write_record(&mut self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        atomic_write(path, bytes, 0o644)
    }
}
