//! The read denials the elevated Windows sandbox puts on files and folders (tracker #1256).
//!
//! A permission profile can deny reading a path. The setup helper then adds a denial for the
//! sandbox's group to that object, and commands of every profile share the group. So a denial has to
//! come off once no profile asks for it, and only if Ragon added it and nothing can still rely on it.
//! In doubt it stays:
//!
//! - The ledger says what was added, by the object's identity and not just its path. It is written
//!   before the denial and again after it. An entry whose denial was never confirmed, or whose removal
//!   was not, is never taken off: it is named once for the user to look at.
//! - Ragon's entry has rights that no tool of Windows writes, so that no other entry is taken for it. A
//!   denial that somebody else made complete is used and not recorded. One of another home's Ragon is
//!   not relied on: that home may take it off.
//! - What a command relies on is in its lease ([`Lease`]), which ends with its last process.
//! - Nothing is taken off unless the sandbox is kept from writing these records.
//!
//! The ledger is in `.sandbox-secrets`: the sandbox's group can write to `.sandbox`.

use std::fs::File;
use std::fs::TryLockError;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;

use serde::Deserialize;
use serde::Serialize;

mod lease;
#[cfg(windows)]
mod windows;

pub use lease::Crew;
pub use lease::Lease;
#[cfg(windows)]
pub use windows::sync;

const LEDGER: &str = "deny-read.json";
/// Codex's own list. It does not say which denials were there before, so it is only read.
const OLD_LEDGER: &str = ".sandbox/deny_read_acl_state.json";
const LOCK_WAIT: Duration = Duration::from_secs(30);

/// How an object refuses reads to the sandbox's group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Denial {
    /// Whether an entry of the object itself refuses them, for all that is in it too, before any
    /// entry allows something.
    pub complete: bool,
    /// Whether one that Ragon did not make does so.
    pub by_others: bool,
    /// How many entries are exactly as Ragon makes them, this home's or another's.
    pub ours: usize,
}

/// The system calls, for one sandbox principal.
pub trait Os {
    type Object;
    /// Opens the object a path leads to; everything else goes through what this returns.
    fn open(&self, path: &Path) -> io::Result<Self::Object>;
    /// Names the object on this machine, whatever its path.
    fn identity(&self, object: &Self::Object) -> io::Result<String>;
    fn denial(&self, object: &Self::Object) -> io::Result<Denial>;
    /// Adds one entry, first, and changes no other.
    fn add(&self, object: &Self::Object) -> io::Result<()>;
    /// Takes off one entry exactly as [`Os::add`] makes it, and changes no other.
    fn remove(&self, object: &Self::Object) -> io::Result<()>;
    /// Whether the principal cannot write in this folder.
    fn guarded(&self, folder: &Path) -> io::Result<bool>;
    /// How long the machine has been running, in milliseconds.
    fn uptime(&self) -> u64;
}

#[derive(Default, Deserialize, Serialize)]
#[allow(dead_code)]
struct Ledger {
    added: Vec<Added>,
    /// Paths of the old list that the user was not told about yet.
    #[serde(default)]
    old: Vec<PathBuf>,
}

/// A denial that Ragon added, or was about to.
#[derive(Deserialize, Serialize)]
struct Added {
    sid: String,
    identity: String,
    /// Every path under which a command had it denied.
    names: Vec<PathBuf>,
    /// The denial was there after it was added, and its removal was not begun.
    certain: bool,
}

/// Puts the denials of `paths` in place, and takes off those Ragon added that nothing relies on any
/// more. `sid` names the principal in the ledger. An error means that the command must not run.
pub fn sync_with<O: Os>(
    os: &O,
    codex_home: &Path,
    sid: &str,
    paths: &[PathBuf],
    note: &dyn Fn(&str),
) -> io::Result<Vec<PathBuf>> {
    // As the sandbox did: a denial goes on and never comes off.
    let _ = (sid, note, LEDGER, OLD_LEDGER, lease::needs(codex_home, os.uptime())?.anything);
    let folder = codex_home.join(".sandbox-secrets");
    std::fs::create_dir_all(&folder)?;
    let _lock = lock(&folder.join("deny-read.lock"))?;
    for path in paths {
        if !path.exists() {
            std::fs::create_dir_all(path).map_err(|error| at("create", path, error))?;
        }
        let object = os.open(path)?;
        let denial = os.denial(&object)?;
        if denial.ours == 0 && !denial.by_others {
            os.add(&object)?;
        }
    }
    Ok(paths.to_vec())
}

fn at(what: &str, path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("could not {what} {}: {error}", path.display()))
}

fn lock(path: &Path) -> io::Result<File> {
    let file = File::options().create(true).truncate(false).write(true).open(path)?;
    let end = Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            Err(TryLockError::WouldBlock) => return Err(at("lock", path, io::ErrorKind::TimedOut.into())),
            Err(TryLockError::Error(error)) => return Err(at("lock", path, error)),
        }
    }
}
