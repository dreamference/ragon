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
//! - Nothing is taken off unless the sandbox is kept from writing these records: not in their folder,
//!   and in no lease either. The leases' own folder and every file in it are asked, not a path to them.
//! - Leases that were lost, or that anybody could write until now, say nothing about the denials that are
//!   already there. Those stay until a restart.
//!
//! The ledger is in `.sandbox-secrets`: the sandbox's group can write to `.sandbox`.

use std::collections::BTreeMap;
use std::ffi::OsString;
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
use lease::Records;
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

/// What a record has to be: nothing that leads elsewhere passes for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File,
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
    /// Opens a record itself: a link is an error, and so is one that is not directly in `inside`. While
    /// a folder is open it cannot be moved or replaced.
    fn open_record(&self, path: &Path, kind: Kind, inside: Option<&Self::Object>) -> io::Result<Self::Object>;
    /// The names in an open folder, whatever its path leads to now.
    fn names(&self, folder: &Self::Object) -> io::Result<Vec<OsString>>;
    /// Whether the principal is kept from writing in this folder or this file, by whatever entry.
    fn guarded(&self, record: &Self::Object) -> io::Result<bool>;
    /// Whether nobody of the principal can change this record, take it away or give out rights to it. A
    /// folder needs an entry of its own for that, which holds for what is in it too.
    fn protected(&self, record: &Self::Object) -> io::Result<bool>;
    /// Gives a folder that entry, unless it has it.
    fn protect(&self, folder: &Self::Object) -> io::Result<()>;
    /// How long the machine has been running, in milliseconds.
    fn uptime(&self) -> u64;
}

#[derive(Default, Deserialize, Serialize)]
struct Ledger {
    added: Vec<Added>,
    /// Paths of the old list that the user was not told about yet.
    #[serde(default)]
    old: Vec<PathBuf>,
    /// The folder of the leases was not protected, and has no lease yet that says so. Kept here because
    /// a ledger that is lost takes nothing off either.
    #[serde(default)]
    doubt: bool,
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
    let folder = codex_home.join(".sandbox-secrets");
    std::fs::create_dir_all(&folder)?;
    let _lock = lock(&folder.join("deny-read.lock"))?;
    let ledger_path = folder.join(LEDGER);
    let mut ledger = load(&ledger_path, note)?;
    // Open until the leases are read, so that every look at them is at the same folder. Without them
    // nothing is taken off, and the old list waits: its doubt could not be written down.
    let mut records = open_records(os, &folder, &mut ledger, &ledger_path);
    if let Ok(opened) = &records
        && let Some(error) = take_over_old_list(os, codex_home, sid, &mut ledger, &ledger_path, opened, note)?
    {
        records = Err(error);
    }

    let mut objects: Vec<Wanted<O::Object>> = Vec::new();
    for path in paths {
        if !path.exists() {
            // Otherwise the command could make it and read it.
            std::fs::create_dir_all(path).map_err(|error| at("create", path, error))?;
        }
        let object = os.open(path).map_err(|error| at("open", path, error))?;
        let identity = os.identity(&object).map_err(|error| at("identify", path, error))?;
        let names = [path.clone(), std::fs::canonicalize(path)?];
        match objects.iter_mut().find(|wanted| wanted.identity == identity) {
            Some(wanted) => wanted.names.extend(names),
            None => objects.push(Wanted { object, identity, names: names.into(), missing: false }),
        }
    }
    for wanted in &mut objects {
        let path = &wanted.names[0];
        let denial = os.denial(&wanted.object).map_err(|error| at("read the permissions of", path, error))?;
        let known = ledger.added.iter().position(|added| added.sid == sid && added.identity == wanted.identity);
        if let Some(index) = known {
            let entry = &mut ledger.added[index];
            if entry.certain && denial.ours > 0 {
                for name in &wanted.names {
                    if !entry.names.contains(name) {
                        entry.names.push(name.clone());
                    }
                }
                continue;
            }
            if !entry.certain && denial.ours > 0 {
                look_at(note, path, sid, "Ragon was stopped while it added or took off a read denial here");
            }
            ledger.added.remove(index);
        }
        if denial.by_others {
            continue;
        }
        wanted.missing = true;
        ledger.added.push(Added {
            sid: sid.to_owned(),
            identity: wanted.identity.clone(),
            names: wanted.names.clone(),
            certain: false,
        });
    }
    // Written first: a denial that is added after this and never confirmed is not taken for ours.
    store(&ledger_path, &ledger)?;
    for wanted in objects.iter().filter(|wanted| wanted.missing) {
        let path = &wanted.names[0];
        os.add(&wanted.object).map_err(|error| at("deny reads of", path, error))?;
        let there = os.denial(&wanted.object).map_err(|error| at("read the permissions of", path, error))?;
        let entry = ledger.added.iter_mut().find(|added| added.sid == sid && added.identity == wanted.identity);
        if let Some(entry) = entry.filter(|_| there.ours > 0) {
            entry.certain = true;
        }
    }
    if objects.iter().any(|wanted| wanted.missing) {
        store(&ledger_path, &ledger)?;
    }

    lift(os, records, sid, &objects, &mut ledger, &ledger_path, note)?;
    name_old_denials(os, sid, &objects, &mut ledger, &ledger_path, note)?;
    for wanted in &objects {
        let path = &wanted.names[0];
        if !os.denial(&wanted.object).map_err(|error| at("read the permissions of", path, error))?.complete {
            return Err(at(
                "deny reads of",
                path,
                io::Error::other("the denial is not in force; look at its permissions with icacls"),
            ));
        }
    }
    Ok(objects.into_iter().map(|wanted| wanted.names[0].clone()).collect())
}
/// An object the command must not read.
struct Wanted<T> {
    object: T,
    identity: String,
    names: Vec<PathBuf>,
    missing: bool,
}

/// The leases, in a folder that is protected. If it was not until now, every denial that somebody may
/// rely on is in doubt. The ledger says so from before the folder gets its entry until the folder does.
fn open_records<O: Os>(
    os: &O,
    folder: &Path,
    ledger: &mut Ledger,
    ledger_path: &Path,
) -> io::Result<Records<O::Object>> {
    let records = Records::prepare(os, folder, |parent| {
        if ledger.added.is_empty() || ledger.doubt {
            return Ok(());
        }
        // Or the sandbox could take the doubt out again. The new file is looked at too.
        if !os.guarded(parent)? {
            return lease::may_write(folder);
        }
        ledger.doubt = true;
        store(ledger_path, ledger)?;
        let noted = os.open_record(ledger_path, Kind::File, Some(parent))?;
        if os.guarded(&noted)? { Ok(()) } else { lease::may_write(ledger_path) }
    })?;
    if ledger.doubt {
        records.doubt_everything(os, os.uptime())?;
        ledger.doubt = false;
        store(ledger_path, ledger)?;
    }
    Ok(records)
}

/// Takes off every denial of the ledger that is not wanted and that nothing can rely on.
fn lift<O: Os>(
    os: &O,
    records: io::Result<Records<O::Object>>,
    sid: &str,
    wanted: &[Wanted<O::Object>],
    ledger: &mut Ledger,
    ledger_path: &Path,
    note: &dyn Fn(&str),
) -> io::Result<()> {
    let idle = |added: &Added| added.sid == sid && !wanted.iter().any(|wanted| wanted.identity == added.identity);
    if !ledger.added.iter().any(idle) {
        return Ok(());
    }
    let needs = match records.and_then(|records| records.needs(os, os.uptime())) {
        Ok(needs) => needs,
        Err(error) => {
            note(&format!("read denials that no profile asks for stay: who relies on them cannot be told: {error}"));
            return Ok(());
        }
    };
    for index in (0..ledger.added.len()).rev() {
        let entry = &ledger.added[index];
        if !idle(entry) {
            continue;
        }
        let path = entry.names[0].clone();
        if relied_on(os, entry, &needs) {
            note(&format!(
                "reads of {} stay denied: a sandboxed command that needs this may still run",
                path.display()
            ));
            continue;
        }
        let object = match find(os, entry) {
            Ok(Some(object)) => object,
            Ok(None) => {
                look_at(
                    note,
                    &path,
                    sid,
                    "this is no longer the object Ragon denied reads of. If that was moved, it still denies them",
                );
                ledger.added.remove(index);
                continue;
            }
            Err(error) => {
                note(&format!("reads of {} stay denied, to be tried again: {error}", path.display()));
                continue;
            }
        };
        let ours = match os.denial(&object) {
            Ok(denial) => denial.ours,
            Err(error) => {
                note(&format!("reads of {} stay denied, to be tried again: {error}", path.display()));
                continue;
            }
        };
        if ours == 0 {
            ledger.added.remove(index);
            continue;
        }
        if !entry.certain {
            look_at(note, &path, sid, "Ragon was stopped while it added or took off a read denial here");
            ledger.added.remove(index);
            continue;
        }
        // Written first: a removal that is not confirmed is not tried again on another home's entry.
        ledger.added[index].certain = false;
        store(ledger_path, ledger)?;
        match os.remove(&object) {
            Ok(()) => {
                ledger.added.remove(index);
            }
            Err(error) => {
                // Certain again only when the entry is certainly still there.
                ledger.added[index].certain = os.denial(&object).is_ok_and(|denial| denial.ours >= ours);
                note(&format!("reads of {} stay denied, to be tried again: {error}", path.display()));
            }
        }
    }
    store(ledger_path, ledger)
}

/// Whether the command of a lease may rely on this denial. In doubt it does.
fn relied_on<O: Os>(os: &O, entry: &Added, needs: &lease::Needs) -> bool {
    needs.anything
        || needs.paths.iter().any(|path| {
            entry.names.iter().any(|name| same_name(name, path))
                || match os.open(path).and_then(|object| os.identity(&object)) {
                    Ok(identity) => identity == entry.identity,
                    Err(error) => error.kind() != io::ErrorKind::NotFound,
                }
        })
}

fn same_name(a: &Path, b: &Path) -> bool {
    let key = |path: &Path| path.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase();
    key(a) == key(b)
}

/// The object of an entry under one of its names, or `None` when none of them leads to it now.
fn find<O: Os>(os: &O, entry: &Added) -> io::Result<Option<O::Object>> {
    for name in &entry.names {
        match os.open(name) {
            Ok(object) if os.identity(&object)? == entry.identity => return Ok(Some(object)),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

/// Tells the user of a denial that Ragon cannot take off. What to do begins with a look: other
/// entries for the same group may be somebody's own, and a command that removes them all is no advice.
fn look_at(note: &dyn Fn(&str), path: &Path, sid: &str, why: &str) {
    note(&format!(
        "{0}: {why}. Look at its entries first: icacls \"{0}\". One for {sid} (the sandbox's group) with DENY that you \
         did not set can be taken off alone under Properties, Security, Advanced, while no sandboxed command runs",
        path.display()
    ));
}

/// Codex's own list names this principal after a version before this one ran a command with denials.
/// That version's commands have no lease, so every denial stays until a restart. The paths are taken
/// over, to be named once, and the principal goes from the list: when it is there again, so was that
/// version. While the doubt cannot be written down the list stays as it is, and why is returned.
fn take_over_old_list<O: Os>(
    os: &O,
    codex_home: &Path,
    sid: &str,
    ledger: &mut Ledger,
    ledger_path: &Path,
    records: &Records<O::Object>,
    note: &dyn Fn(&str),
) -> io::Result<Option<io::Error>> {
    #[derive(Deserialize, Serialize)]
    struct Old {
        principals: BTreeMap<String, Vec<PathBuf>>,
    }
    let path = codex_home.join(OLD_LEDGER);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(at("read", &path, error)),
    };
    let Ok(mut old) = serde_json::from_slice::<Old>(&bytes) else {
        note(&format!("{} cannot be read; every read denial stays until this PC is restarted", path.display()));
        if let Err(error) = records.doubt_everything(os, os.uptime()) {
            return Ok(Some(error));
        }
        return std::fs::rename(&path, path.with_extension("unreadable.json"))
            .map(|()| None)
            .map_err(|error| at("set aside", &path, error));
    };
    let Some(paths) = old.principals.remove(sid) else { return Ok(None) };
    if let Err(error) = records.doubt_everything(os, os.uptime()) {
        return Ok(Some(error));
    }
    for old in paths {
        if !ledger.old.contains(&old) {
            ledger.old.push(old);
        }
    }
    store(ledger_path, ledger)?;
    // The sandbox can write in the folder of this list.
    replace(&path, &serde_json::to_vec_pretty(&old)?).map_err(|error| at("write", &path, error))?;
    Ok(None)
}

/// Names each denial that only the old list knows, once no profile asks for it: whether the sandbox
/// added it is unknown.
fn name_old_denials<O: Os>(
    os: &O,
    sid: &str,
    wanted: &[Wanted<O::Object>],
    ledger: &mut Ledger,
    ledger_path: &Path,
    note: &dyn Fn(&str),
) -> io::Result<()> {
    let before = ledger.old.len();
    ledger.old.retain(|path| {
        let object = match os.open(path) {
            Ok(object) => object,
            Err(error) => return error.kind() != io::ErrorKind::NotFound,
        };
        let Ok(identity) = os.identity(&object) else { return true };
        if wanted.iter().any(|wanted| wanted.identity == identity) {
            return true;
        }
        if os.denial(&object).is_ok_and(|denial| denial.by_others) {
            look_at(note, path, sid, "reads are still denied to the sandbox, perhaps by an earlier version of Ragon");
        }
        false
    });
    if ledger.old.len() == before { Ok(()) } else { store(ledger_path, ledger) }
}

fn load(path: &Path, note: &dyn Fn(&str)) -> io::Result<Ledger> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Ledger::default()),
        Err(error) => return Err(at("read", path, error)),
    };
    let read = serde_json::from_slice::<Ledger>(&bytes).ok();
    if let Some(ledger) = read.filter(|ledger| ledger.added.iter().all(|added| !added.names.is_empty())) {
        return Ok(ledger);
    }
    // Its denials stay in place; what it still says is kept for the user.
    let aside = path.with_extension("unreadable.json");
    std::fs::rename(path, &aside).map_err(|error| at("set aside", path, error))?;
    note(&format!("the list of read denials cannot be read, so they stay; it is now {}", aside.display()));
    Ok(Ledger::default())
}

fn store(path: &Path, ledger: &Ledger) -> io::Result<()> {
    replace(path, &serde_json::to_vec_pretty(ledger)?).map_err(|error| at("write", path, error))
}

/// Writes a file whole or not at all, and always a new one: whatever has its name, or the name it has
/// while it is written, may be a link or a file that somebody else prepared.
fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let new = path.with_extension("new");
    match std::fs::remove_file(&new) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut file = File::options().write(true).create_new(true).open(&new)?;
    io::Write::write_all(&mut file, bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&new, path)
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
