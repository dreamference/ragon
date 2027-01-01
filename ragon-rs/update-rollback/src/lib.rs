//! Update rollback (specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md, trackers #216 and #217).
//!
//! A version lives in a sealed generation folder. One record names the installed generation; an
//! update or a rollback changes the record, not the programs. [`Engine`] runs both and finishes or
//! reverses an interrupted one, [`program`] tells a guarded entry what it may start, and [`cli`] is the
//! command line of the program `ragon-rescue` ([`rescue`]). Everything that touches services, images or
//! stores goes through [`Host`]; [`machine`] is the real one.
//!
//! The launcher reads the record: `ragon update --rollback` answers from it, and `ragon update` asks
//! [`before_update`] first. It updates a machine that is set up through [`Engine::stage_update`] and
//! [`Engine::install`]. [`Engine::adopt`] creates the first record; only the set-up command
//! ([`set_up`]) calls it. Without a record an update works as it did before and a rollback is refused.

mod adopt;
mod boot;
pub mod cli;
#[cfg(any(windows, test))]
mod command_line;
#[cfg(target_os = "linux")]
mod containers;
mod engine;
#[cfg(unix)]
mod entries;
mod fence;
mod files;
#[cfg(any(windows, test))]
mod firewall;
#[cfg(unix)]
mod launchd;
/// The watchdog's own file: one reader of a Mac's access lists for both, and no dependency between the two.
#[cfg(any(target_os = "macos", test))]
#[path = "../../watchdog/src/mac_acl.rs"]
mod mac_acl;
pub mod machine;
#[cfg(windows)]
mod manager;
mod os;
mod ours;
mod outside;
mod platform;
mod record;
mod release;
pub mod rescue;
mod schema;
#[cfg(any(windows, test))]
mod sddl;
#[cfg(windows)]
mod services;
mod stopping;
mod stores;
mod typed;
#[cfg(target_os = "linux")]
pub mod units;
#[cfg(unix)]
mod version_file;

pub use adopt::{Adopt, set_up};
pub use engine::{Engine, NOT_SET_UP, OFF, Outcome, Plan, Stage, Update, WATCHDOG_WINDOW_S};
pub use files::{Change, Launch, Manifest, Model, atomic_write, build};
#[cfg(unix)]
pub use os::open_owned_file;
pub use os::{is_administrator, only_administrators_write};
pub use outside::{UpdateLock, before_update, ignored, is_set_up, may_change, open_paths};
pub use platform::{Folders, Installed, SIDECAR_MODELS, sidecar_models};
pub use record::{
    Attempt, Entry, FORMAT, FirstCopy, Generation, Moment, Operation, Record, State, entry,
    hand_over, program,
};
pub use release::Release;
pub use stores::{known_stores, live as live_stores};

pub use typed::{hand_over_at_start, hand_over_in};

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// Kept free, and preallocated, so that a full disk cannot stop the record or a restore (§4).
pub const RESERVE_BYTES: u64 = 2_000_000_000;

const RECORD: &str = "record.json";
const RECORD_MORE: &str = "record-more.json";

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
    /// The paths of before the first generation. Nothing here ever writes to them.
    pub old: Vec<Old>,
}

/// One old path, a file or a folder, and its name in a generation folder.
#[derive(Clone, Debug)]
pub struct Old {
    pub path: PathBuf,
    pub name: String,
}

impl Old {
    pub fn new(path: PathBuf, name: &str) -> Self {
        Self {
            path,
            name: name.into(),
        }
    }
}

impl Layout {
    pub fn generation(&self, id: &str) -> PathBuf {
        self.generations.join(id)
    }

    /// Where a version has its part `name`; `None` if it has no such part.
    pub(crate) fn part(&self, entry: &Entry, name: &str) -> Option<PathBuf> {
        let path = match entry {
            Entry::Old => self.old.iter().find(|old| old.name == name)?.path.clone(),
            Entry::Generation(folder) => folder.join(name),
        };
        path.exists().then_some(path)
    }

    pub fn record(&self) -> PathBuf {
        self.state.join(RECORD)
    }

    /// What the first version of the record did not have, and what its programs refuse to read.
    pub fn record_more(&self) -> PathBuf {
        self.state.join(RECORD_MORE)
    }

    /// What the last check at a boot found open after the set-up; no file when all was closed.
    pub fn open_report(&self) -> PathBuf {
        self.state.join("open-paths")
    }

    /// How the last rollback that an Admin job asked for ended.
    fn answer(&self) -> PathBuf {
        self.state.join("rollback-answer.json")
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
    /// Whether nobody but an administrator can change `path`; an error says why. Asked for a file in the
    /// state folder before it is told to a person: a user's own file stays theirs in a folder that was
    /// closed later.
    fn trusted(&self, path: &Path) -> Result<()>;
    /// Every service starts through its guarded entry, boot recovery is enabled, and no container
    /// restarts on its own (§7). An error refuses before the first hold.
    fn guards(&self) -> Result<()>;
    /// Everything that [`Engine::adopt`] and its undo need is there, and this user may use it. Asked
    /// before the first write: a set-up that cannot be undone would leave its record behind, and a
    /// record stops every update.
    fn can_set_up(&self) -> Result<()>;
    /// Make the folders of `layout` that are missing. One that was there before is used only if nobody but an
    /// administrator can have written it and what lies in the state folder; an error says why not. Called
    /// before anything else is written.
    fn take_folders(&mut self, layout: &Layout) -> Result<()> {
        files::create_folders([&layout.state, &layout.generations])
    }
    /// Put `ragon-rescue` at its fixed path, with what it needs to find this installation. Called before
    /// the first record, because only that program can finish or undo a set-up. Repeatable; the undo
    /// leaves it there, and without a record it does nothing.
    fn prepare_rescue(&mut self, layout: &Layout) -> Result<()>;
    /// Put the `ragon-rescue` of the generation `folder` at the fixed path. It reads the records of that
    /// version and of older ones, so a rollback leaves it there. Called while every service is stopped: on
    /// Windows a service that runs keeps the program in use. Repeatable.
    fn replace_rescue(&mut self, _folder: &Path) -> Result<()> {
        Ok(())
    }
    /// Make every service start through its guarded entry, enable the boot job and give the containers
    /// in scope the restart policy `no`; or, with `on` false, put back what was there, but for the
    /// containers. Repeatable.
    fn guard_starts(&mut self, on: bool) -> Result<()>;
    /// Whatever the firewall says about a program of the generation `from`, or at an old path, it says about
    /// the same program of the new generation `to` as well (§7). Asked before anything stops. Repeatable.
    fn open_firewall(&mut self, _from: Option<&Path>, _to: &Path) -> Result<()> {
        Ok(())
    }
    /// The generations `gone` are removed next, so the firewall forgets them. A rule that is nobody's copy
    /// goes to the generation `to`, or to the old path. Repeatable.
    fn close_firewall(&mut self, _gone: &[PathBuf], _to: Option<&Path>) -> Result<()> {
        Ok(())
    }
    /// The undo has removed the record, so what is made from now on is as it was before the set-up. Give
    /// the containers back. If this is cut off, their service does it.
    fn left(&mut self) -> Result<()> {
        Ok(())
    }
    /// Close the old paths of `layout` to every writer, administrators included, or open them again.
    /// The updater's lock file stays writable. Repeatable, and durable when it returns.
    fn fence(&mut self, layout: &Layout, on: bool) -> Result<()>;
    /// Every program in `folder`, a copy of the old paths under their names in a generation, is of the
    /// release `version`. Asked before the copy is sealed; an error names what is not. [`Host::can_set_up`]
    /// asks the same of the old paths, but those can change after every look.
    fn one_version(&self, folder: &Path, version: &str) -> Result<()>;
    /// Every old path is closed.
    fn fenced(&self, layout: &Layout) -> Result<()>;
    /// Seconds since 1970, or `None` when they are not known. Only shown to people: this clock can be
    /// set, so nothing is decided by it.
    fn now(&self) -> Option<u64>;
    /// Milliseconds on a clock that counts the time the machine is suspended and that nobody can set, or
    /// `None` without a reading. It compares only within one [`Host::boot`].
    fn elapsed_ms(&self) -> Option<u64>;
    /// A name for the present boot of the machine; another one after every restart.
    fn boot(&self) -> Result<String>;
    /// Whether the image with this local ID is present. Never pulls.
    fn image_present(&self, id: &str) -> bool;
    /// Write down how the containers of `generation` run, before that version is left (§3). Called when
    /// the folder of its saved copies is there.
    fn keep_containers(&mut self, _layout: &Layout, _generation: &Generation) -> Result<()> {
        Ok(())
    }
    /// What was written down; `None` if this version was never left, or has no containers.
    fn kept_launch(&self, _layout: &Layout, _generation: &Generation) -> Result<Option<Launch>> {
        Ok(None)
    }
    /// Give up what is held for the containers of every version but `previous`.
    fn forget_containers(&mut self, _layout: &Layout, _previous: Option<&Generation>) {}
    /// Every live store and its formats, opened read-only: several if two home folders differ. An
    /// unreadable store is an error.
    fn stores(&self) -> Result<BTreeMap<String, Vec<String>>>;
    /// An error names the running job or open session that [`Host::hold`] would refuse for. Asked before
    /// a download and before the question; it changes nothing.
    fn busy(&self) -> Result<()> {
        Ok(())
    }
    /// Refuse new work. An error names the running job or open session.
    fn hold(&mut self) -> Result<()>;
    /// Stop every service and prove it by its lock.
    fn stop(&mut self) -> Result<()>;
    /// Write down, so that it survives loss of power, that the containers of `to` run from now on (§3). Called
    /// before [`Host::start`]. After an error nothing of that version has been started, and the operation does
    /// not end on it. Repeatable.
    fn hand_over(&mut self, _layout: &Layout, _to: &Generation) -> Result<()> {
        Ok(())
    }
    /// Start the services of the generation in `folder`, closed to work, from its launch record.
    fn start(&mut self, folder: &Path, launch: &Launch) -> Result<()>;
    /// Start the services from the old paths as they were started before the set-up, closed to work.
    fn start_old(&mut self) -> Result<()>;
    /// Whether every service runs and answers its health check; it waits for one that is starting. A
    /// part without a service, as in a client-only installation, counts if its programs start.
    fn healthy(&mut self) -> bool;
    /// Open the running services to work.
    fn open(&mut self);
    fn alert(&mut self, message: &str);
    /// Replace the record. Returns only when the new one survives loss of power.
    fn write_record(&mut self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        atomic_write(path, bytes)
    }
}
