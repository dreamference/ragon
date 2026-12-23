//! The read denials the elevated Windows sandbox puts on files and folders.
//!
//! A permission profile can deny reading a path. The setup helper then adds a denial for the
//! sandbox's group to that object, and commands of every profile share the group. So a denial has
//! to come off once no profile and no running command needs it, and only if Ragon added it:
//!
//! - The ledger records what was added, before it is added: the object's identity, not just its
//!   path. A denial that was already there is used and never recorded.
//! - A denial no longer asked for stays while a command that may need it is starting ([`hold`]) or
//!   running (a process of the group that was not there when the denial was added).
//! - A removal that fails stays in the ledger, and the next command tries again.
//!
//! The ledger is in `.sandbox-secrets`: the sandbox's group can write to `.sandbox`.

use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeMap;
use std::collections::HashSet;
use std::fs::File;
use std::fs::TryLockError;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::sync;

const LEDGER: &str = "deny-read.json";
const HELD: &str = "deny-read-held";
/// Codex's own list. It does not say which denials were there before, so it is only read.
const OLD_LEDGER: &str = ".sandbox/deny_read_acl_state.json";
const LOCK_WAIT: Duration = Duration::from_secs(30);
/// A command's processes end a moment after its result arrives.
const EXIT_WAIT: Duration = Duration::from_secs(2);

/// How an object refuses reads to the sandbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Denied {
    No,
    /// By an entry of a folder above it, which can go away with that folder's own denial.
    Inherited,
    Explicit,
}

/// A running process. `started` is 0 when the system does not say.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Process {
    pub pid: u32,
    pub started: u64,
    pub name: String,
}

/// The system calls, for one sandbox principal.
pub trait Os {
    type Object;
    /// Opens the object a path leads to; everything else goes through what this returns.
    fn open(&self, path: &Path) -> io::Result<Self::Object>;
    /// Names the object on this machine, whatever its path.
    fn identity(&self, object: &Self::Object) -> io::Result<String>;
    fn denied(&self, object: &Self::Object) -> io::Result<Denied>;
    /// Adds one entry and changes no other.
    fn add(&self, object: &Self::Object) -> io::Result<()>;
    /// Takes off one entry exactly as [`Os::add`] writes it; false if there is none.
    fn remove(&self, object: &Self::Object) -> io::Result<bool>;
    /// The processes that run as the principal, or that do not let themselves be asked.
    fn processes(&self) -> io::Result<Vec<Process>>;
}

#[derive(Default, Deserialize, Serialize)]
struct Ledger {
    added: Vec<Added>,
    /// Paths of the old list the user was already told about.
    #[serde(default)]
    told: Vec<PathBuf>,
}

#[derive(Deserialize, Serialize)]
struct Added {
    sid: String,
    path: PathBuf,
    identity: String,
    /// Processes older than the denial: they cannot need it.
    before: Vec<Process>,
    /// Asked for by the last command.
    wanted: bool,
}

/// Keeps the denials of `paths` in place until the returned file is closed: from before the setup
/// helper runs until the command's process is there to be seen.
pub fn hold(codex_home: &Path, paths: &[PathBuf]) -> io::Result<Option<File>> {
    if paths.is_empty() {
        return Ok(None);
    }
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let folder = codex_home.join(".sandbox-secrets").join(HELD);
    std::fs::create_dir_all(&folder)?;
    loop {
        let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut file = match held::create(&folder.join(format!("{}-{next}", std::process::id()))) {
            Ok(file) => file,
            // Left by a crash, or by an earlier process with this number.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        io::Write::write_all(&mut file, &serde_json::to_vec(paths)?)?;
        return Ok(Some(file));
    }
}

/// Puts the denials of `paths` in place and takes off the ones Ragon added that nothing needs any
/// more. `sid` names the principal in the ledger. An error means the command must not run.
pub fn sync_with<O: Os>(
    os: &O,
    codex_home: &Path,
    sid: &str,
    paths: &[PathBuf],
    note: &dyn Fn(&str),
) -> io::Result<Vec<PathBuf>> {
    let folder = codex_home.join(".sandbox-secrets");
    std::fs::create_dir_all(&folder)?;
    let _lock = lock(&folder.join("deny-read.lock"))?;
    let ledger_path = folder.join(LEDGER);
    let mut ledger = load(&ledger_path, note)?;

    let mut wanted = HashSet::new();
    let mut missing = Vec::new();
    let mut objects = Vec::new();
    for path in paths {
        if !path.exists() {
            // Otherwise the command could make it and read it.
            std::fs::create_dir_all(path).map_err(|error| at("create", path, error))?;
        }
        let object = os.open(path).map_err(|error| at("open", path, error))?;
        let identity = os
            .identity(&object)
            .map_err(|error| at("identify", path, error))?;
        if wanted.insert(identity.clone()) {
            if os
                .denied(&object)
                .map_err(|error| at("read the permissions of", path, error))?
                != Denied::Explicit
            {
                missing.push(objects.len());
            }
            objects.push((path, object, identity));
        }
    }
    let mine = |added: &Added, identity: &str| added.sid == sid && added.identity == identity;
    let before = if missing.is_empty() {
        Vec::new()
    } else {
        os.processes()?
    };
    for (path, _, identity) in missing.iter().map(|&index| &objects[index]) {
        if !ledger.added.iter().any(|added| mine(added, identity)) {
            ledger.added.push(Added {
                sid: sid.to_owned(),
                path: std::fs::canonicalize(path)?,
                identity: identity.clone(),
                before: before.clone(),
                wanted: true,
            });
        }
    }
    let mut just_dropped = false;
    for added in ledger.added.iter_mut().filter(|added| added.sid == sid) {
        let now = wanted.contains(&added.identity);
        just_dropped |= added.wanted && !now;
        added.wanted = now;
    }
    // Recorded first: if this stops half way, the next command still knows what to take off.
    store(&ledger_path, &ledger)?;
    for (path, object, _) in missing.iter().map(|&index| &objects[index]) {
        if let Err(error) = os.add(object)
            && os.denied(object)? == Denied::No
        {
            return Err(at("deny reads of", path, error));
        }
    }

    if ledger
        .added
        .iter()
        .any(|added| added.sid == sid && !added.wanted)
    {
        lift(os, sid, &mut ledger, &folder.join(HELD), just_dropped, note);
        store(&ledger_path, &ledger)?;
    }
    for (path, object, _) in &objects {
        if os.denied(object)? == Denied::No {
            return Err(at(
                "deny reads of",
                path,
                io::Error::other("the denial is gone"),
            ));
        }
    }
    name_old_denials(
        os,
        codex_home,
        sid,
        &wanted,
        &mut ledger,
        &ledger_path,
        note,
    )?;
    Ok(objects.into_iter().map(|(path, ..)| path.clone()).collect())
}

/// Takes off every denial of the ledger that is not wanted and that no command can need.
fn lift<O: Os>(
    os: &O,
    sid: &str,
    ledger: &mut Ledger,
    held: &Path,
    wait: bool,
    note: &dyn Fn(&str),
) {
    let end = Instant::now() + if wait { EXIT_WAIT } else { Duration::ZERO };
    let needed = |added: &Added| -> io::Result<bool> {
        // A starting command first: when it lets go, its process is already running.
        Ok(held::names(held, |path| {
            match os.open(path).and_then(|object| os.identity(&object)) {
                Ok(identity) => identity == added.identity,
                Err(error) => error.kind() != io::ErrorKind::NotFound,
            }
        })? || os
            .processes()?
            .iter()
            .any(|process| !added.before.contains(process)))
    };
    ledger.added.retain(|added| {
        if added.sid != sid || added.wanted {
            return true;
        }
        let path = added.path.display();
        loop {
            match needed(added) {
                Ok(false) => break,
                Ok(true) if Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
                Ok(true) => {
                    note(&format!("reads of {path} stay denied: a sandboxed command is still running"));
                    return true;
                }
                Err(error) => {
                    note(&format!("reads of {path} stay denied: could not look for running commands: {error}"));
                    return true;
                }
            }
        }
        let removed = os.open(&added.path).and_then(|object| {
            if os.identity(&object)? != added.identity {
                return Ok(None);
            }
            os.remove(&object).map(Some)
        });
        match removed {
            Ok(Some(true)) => false,
            Ok(Some(false)) => {
                note(&format!("the read denial Ragon added to {path} was changed or taken off by someone else"));
                false
            }
            Ok(None) => {
                note(&format!("{path} is another object now; if the old one was moved, it still denies reads to {sid}"));
                false
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => {
                note(&format!("reads of {path} stay denied, to be tried again: {error}"));
                true
            }
        }
    });
}

/// Names the denials only Codex's old list knows, once: whether the sandbox added them is unknown.
fn name_old_denials<O: Os>(
    os: &O,
    codex_home: &Path,
    sid: &str,
    wanted: &HashSet<String>,
    ledger: &mut Ledger,
    ledger_path: &Path,
    note: &dyn Fn(&str),
) -> io::Result<()> {
    #[derive(Deserialize)]
    struct Old {
        principals: BTreeMap<String, Vec<PathBuf>>,
    }
    let Some(mut old) = std::fs::read(codex_home.join(OLD_LEDGER))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Old>(&bytes).ok())
    else {
        return Ok(());
    };
    let told = ledger.told.len();
    for path in old.principals.remove(sid).unwrap_or_default() {
        if ledger.told.contains(&path) {
            continue;
        }
        let Ok(object) = os.open(&path) else { continue };
        let identity = os.identity(&object)?;
        if wanted.contains(&identity)
            || ledger
                .added
                .iter()
                .any(|added| added.sid == sid && added.identity == identity)
            || os.denied(&object)? != Denied::Explicit
        {
            continue;
        }
        note(&format!(
            "{0} still denies reads to the sandbox and may be left from an earlier version. If you did not \
             set this yourself, run: icacls \"{0}\" /remove:d *{sid}",
            path.display()
        ));
        ledger.told.push(path);
    }
    if ledger.told.len() > told {
        store(ledger_path, ledger)?;
    }
    Ok(())
}

fn at(what: &str, path: &Path, error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!("could not {what} {}: {error}", path.display()),
    )
}

fn lock(path: &Path) -> io::Result<File> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    let end = Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(20))
            }
            Err(TryLockError::WouldBlock) => {
                return Err(at("lock", path, io::ErrorKind::TimedOut.into()));
            }
            Err(TryLockError::Error(error)) => return Err(at("lock", path, error)),
        }
    }
}

fn load(path: &Path, note: &dyn Fn(&str)) -> io::Result<Ledger> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Ledger::default()),
        Err(error) => return Err(at("read", path, error)),
    };
    serde_json::from_slice(&bytes).or_else(|error| {
        // Its denials stay in place; what it still says is kept for the user.
        let aside = path.with_extension("unreadable.json");
        std::fs::rename(path, &aside).map_err(|error| at("set aside", path, error))?;
        note(&format!(
            "the list of read denials was not readable ({error}); it is now {}",
            aside.display()
        ));
        Ok(Ledger::default())
    })
}

fn store(path: &Path, ledger: &Ledger) -> io::Result<()> {
    let new = path.with_extension("new");
    let mut file = File::create(&new)?;
    io::Write::write_all(&mut file, &serde_json::to_vec_pretty(ledger)?)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&new, path).map_err(|error| at("write", path, error))
}

/// The files of starting commands. One is in use while its process has it open.
mod held {
    use super::*;

    /// Whether `is_it` holds for a path that a starting command needs denied.
    pub fn names(folder: &Path, is_it: impl Fn(&Path) -> bool) -> io::Result<bool> {
        let files = match std::fs::read_dir(folder) {
            Ok(files) => files,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        for file in files {
            let file = file?.path();
            if !in_use(&file)? {
                let _ = std::fs::remove_file(&file);
                continue;
            }
            let paths = std::fs::read(&file)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Vec<PathBuf>>(&bytes).ok());
            // Not written to the end yet: it may name anything.
            if paths.is_none_or(|paths| paths.iter().any(|path| is_it(path))) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    #[cfg(windows)]
    pub fn create(path: &Path) -> io::Result<File> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_DELETE, FILE_SHARE_READ,
        };
        File::options()
            .write(true)
            .create_new(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
            .open(path)
    }

    #[cfg(windows)]
    fn in_use(path: &Path) -> io::Result<bool> {
        use std::os::windows::fs::OpenOptionsExt;
        // Asking to write clashes with the owner's sharing; reading, as other checks do, does not.
        match File::options().write(true).share_mode(7).open(path) {
            Ok(_) => Ok(false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            // A sharing violation, or a file about to disappear: its owner was there a moment ago.
            Err(_) => Ok(true),
        }
    }

    #[cfg(not(windows))]
    pub fn create(path: &Path) -> io::Result<File> {
        let file = File::options().write(true).create_new(true).open(path)?;
        file.lock()?;
        Ok(file)
    }

    #[cfg(not(windows))]
    fn in_use(path: &Path) -> io::Result<bool> {
        match File::open(path) {
            Ok(file) => Ok(matches!(file.try_lock(), Err(TryLockError::WouldBlock))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}
