//! Which paths a command relies on being denied, from before it starts until its last process is gone.
//!
//! An ordinary user cannot list the processes of the sandbox's accounts, so nobody is asked about
//! them. Every process of a command is in a job object instead ([`Crew`]), which none of them can
//! leave, and whoever started the command looks at the job. A lease is a file that its owner keeps
//! open: the owner takes it away once the job is empty. An owner that dies leaves the file behind
//! without anybody holding it. Its command may live on then, so the paths stay denied until the
//! machine has certainly been restarted.
//!
//! The files are in a folder of their own in `.sandbox-secrets` ([`Records`]). The sandbox can write
//! neither, and that is looked at each time before a lease is believed.

use std::fs::File;
#[cfg(not(windows))]
use std::fs::TryLockError;
use std::io;
use std::io::Seek;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use serde::Deserialize;
use serde::Serialize;

use crate::Kind;
use crate::Os;

const FOLDER: &str = "deny-read-leases";
/// A command's last processes end a moment after its result.
const END_WAIT: Duration = Duration::from_secs(1);
/// The first byte of a lease: whether a process of its command was ever let run.
const NOT_YET: u8 = b'0';
const RUNS: u8 = b'1';

/// All processes of one command.
pub trait Crew: Send {
    /// Whether none is left. An answer that cannot be had is a "no".
    fn gone(&self) -> bool;
}

#[derive(Deserialize, Serialize)]
struct Text {
    /// Empty for a command nobody knows the paths of.
    paths: Vec<PathBuf>,
    /// How long the machine had been running when the lease was last looked at, in milliseconds.
    uptime: u64,
}

/// Keeps the denials of a command's paths in place. Dropping it ends the lease when the command's
/// processes are gone, else a thread waits for them.
pub struct Lease(Option<Inner>);

struct Inner {
    path: PathBuf,
    file: Mutex<File>,
    crews: Mutex<Vec<Box<dyn Crew>>>,
}

impl Lease {
    /// Before the setup puts the denials of `paths` in place. `None` for a command without any.
    pub fn begin_at(codex_home: &Path, paths: &[PathBuf], uptime: u64) -> io::Result<Option<Self>> {
        if paths.is_empty() {
            return Ok(None);
        }
        let (path, file) = create(&folder(codex_home), paths, uptime)?;
        Ok(Some(Self(Some(Inner { path, file: Mutex::new(file), crews: Mutex::default() }))))
    }

    /// Just before the first process of `crew` is let run.
    pub fn runs(&self, crew: Box<dyn Crew>) -> io::Result<()> {
        let Some(inner) = &self.0 else { return Err(io::ErrorKind::NotFound.into()) };
        // Asked of first: a crew that could not be noted is not let run, and is gone then.
        inner.crews.lock().map_err(|_| io::Error::other("a lease is broken"))?.push(crew);
        let mut file = inner.file.lock().map_err(|_| io::Error::other("a lease is broken"))?;
        file.rewind()?;
        file.write_all(&[RUNS])
    }
}

impl Inner {
    fn gone(&self) -> bool {
        self.crews.lock().is_ok_and(|crews| crews.iter().all(|crew| crew.gone()))
    }

    /// Takes the file away while it is still held. One that stays is in doubt, which is safe.
    fn end(self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let Some(inner) = self.0.take() else { return };
        let end = Instant::now() + END_WAIT;
        while !inner.gone() {
            if Instant::now() >= end {
                let _ = std::thread::Builder::new().name("deny-read-lease".into()).spawn(move || {
                    while !inner.gone() {
                        std::thread::sleep(Duration::from_millis(500));
                    }
                    inner.end();
                });
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        inner.end();
    }
}

fn folder(codex_home: &Path) -> PathBuf {
    codex_home.join(".sandbox-secrets").join(FOLDER)
}

fn create(folder: &Path, paths: &[PathBuf], uptime: u64) -> io::Result<(PathBuf, File)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(folder)?;
    let text = serde_json::to_vec(&Text { paths: paths.to_vec(), uptime })?;
    loop {
        let path = folder.join(format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let mut file = match open_new(&path) {
            Ok(file) => file,
            // Left by an earlier process with this number.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        file.write_all(&[&[NOT_YET], text.as_slice()].concat())?;
        return Ok((path, file));
    }
}

/// Writes a lease that nobody holds, whole or not at all.
fn renew(path: &Path, paths: Vec<PathBuf>, uptime: u64) -> io::Result<()> {
    let text = serde_json::to_vec(&Text { paths, uptime })?;
    crate::replace(path, &[&[RUNS], text.as_slice()].concat())
}

/// What the commands of all leases rely on.
#[derive(Default)]
pub(crate) struct Needs {
    pub paths: Vec<PathBuf>,
    /// A command that may rely on any path.
    pub anything: bool,
}

pub(crate) fn may_write<T>(path: &Path) -> io::Result<T> {
    Err(io::Error::other(format!("the sandbox may write in {}", path.display())))
}

/// The folder of the leases and the one it is in, both open: neither can be moved or replaced meanwhile,
/// so the paths below lead to what was looked at.
pub(crate) struct Records<T> {
    parent: T,
    parent_path: PathBuf,
    folder: T,
    path: PathBuf,
}

impl<T> Records<T> {
    /// Opens the folder, makes it if it is missing, and gives it an entry against the sandbox if it has
    /// none. A folder without one says nothing about commands that ran before, and neither does a new one
    /// in the place of one that was lost: `in_doubt` writes that down, outside the folder, before the
    /// entry is there. After it nothing else tells of the doubt, and before it the sandbox could have
    /// prepared any name in the folder, so nothing is written there.
    pub(crate) fn prepare<O: Os<Object = T>>(
        os: &O,
        parent: &Path,
        in_doubt: impl FnOnce(&T) -> io::Result<()>,
    ) -> io::Result<Self> {
        let path = parent.join(FOLDER);
        let parent_path = parent.to_owned();
        let parent = os.open_record(parent, Kind::Folder, None)?;
        match std::fs::create_dir(&path) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        let folder = os.open_record(&path, Kind::Folder, Some(&parent))?;
        let records = Self { parent, parent_path, folder, path };
        if !os.protected(&records.folder)? {
            in_doubt(&records.parent)?;
            os.protect(&records.folder)?;
            // An entry is not enough in a folder that the sandbox owns.
            if !os.protected(&records.folder)? {
                return may_write(&records.path);
            }
        }
        Ok(records)
    }

    /// A lease of commands that nobody can tell anything about: every denial stays until a restart. It
    /// counts once it is seen to be a file of this folder that the sandbox cannot write.
    pub(crate) fn doubt_everything<O: Os<Object = T>>(&self, os: &O, uptime: u64) -> io::Result<()> {
        let path = self.path.join("earlier-version");
        renew(&path, Vec::new(), uptime).map_err(|error| crate::at("write", &path, error))?;
        let doubt = os.open_record(&path, Kind::File, Some(&self.folder))?;
        if os.protected(&doubt)? { Ok(()) } else { may_write(&path) }
    }

    /// Reads the leases, and takes away those no command can rely on. The caller holds the ledger's lock.
    /// Nothing is read or taken away unless the sandbox can write none of it.
    pub(crate) fn needs<O: Os<Object = T>>(&self, os: &O, uptime: u64) -> io::Result<Needs> {
        if !os.guarded(&self.parent)? {
            return may_write(&self.parent_path);
        }
        if !os.protected(&self.folder)? {
            return may_write(&self.path);
        }
        let mut leases = Vec::new();
        for name in os.names(&self.folder)? {
            let path = self.path.join(name);
            let lease = match os.open_record(&path, Kind::File, Some(&self.folder)) {
                Ok(lease) => lease,
                // Its owner has just ended it.
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(crate::at("open", &path, error)),
            };
            if !os.protected(&lease)? {
                return may_write(&path);
            }
            leases.push(path);
        }
        let mut needs = Needs::default();
        for path in leases {
            if path.extension().is_some() {
                // Half of a renewal, below; the lease itself is still there.
                std::fs::remove_file(&path)?;
                continue;
            }
            // Asked first: once nobody holds it, nobody writes it either.
            let Some(held) = held(&path)? else { continue };
            let bytes = match std::fs::read(&path) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            let text = bytes.get(1..).and_then(|text| serde_json::from_slice::<Text>(text).ok());
            if !held {
                // Nobody holds it, and nothing of its command ever ran, or the machine has restarted.
                if bytes.first().is_none_or(|state| *state == NOT_YET)
                    || text.as_ref().is_some_and(|text| uptime < text.uptime)
                {
                    std::fs::remove_file(&path)?;
                    continue;
                }
                // The longer a machine is known to have run, the sooner its next restart is noticed.
                if let Some(text) = &text {
                    renew(&path, text.paths.clone(), uptime)?;
                }
            }
            match text {
                Some(text) if !text.paths.is_empty() => needs.paths.extend(text.paths),
                // Not written to the end yet, not readable, or not known: it may rely on anything.
                _ => needs.anything = true,
            }
        }
        Ok(needs)
    }
}

#[cfg(windows)]
fn open_new(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_DELETE;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    File::options().write(true).create_new(true).share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE).open(path)
}

/// Whether the owner of a lease still has it open; `None` for one that is gone.
#[cfg(windows)]
fn held(path: &Path) -> io::Result<Option<bool>> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
    // Asking to write clashes with the owner's sharing; reading, as other programs do, does not.
    match File::options().write(true).share_mode(7).open(path) {
        Ok(_) => Ok(Some(false)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => Ok(Some(true)),
        Err(error) => Err(error),
    }
}

#[cfg(not(windows))]
fn open_new(path: &Path) -> io::Result<File> {
    let file = File::options().write(true).create_new(true).open(path)?;
    file.lock()?;
    Ok(file)
}

#[cfg(not(windows))]
fn held(path: &Path) -> io::Result<Option<bool>> {
    match File::open(path) {
        Ok(file) => match file.try_lock() {
            Ok(()) => Ok(Some(false)),
            Err(TryLockError::WouldBlock) => Ok(Some(true)),
            Err(TryLockError::Error(error)) => Err(error),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}
