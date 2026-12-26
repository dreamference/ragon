use crate::record::{Generation, check_id};
use crate::{Layout, Old, Result, os};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const MANIFEST: &str = "manifest.json";
/// Belongs to the updater, not to a version.
const INSTALL_LOCK: &str = ".install.lock";

/// What a start after a rollback uses instead of asking a registry or a model hub.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    /// Container name to local image ID.
    pub images: BTreeMap<String, String>,
    pub models: Vec<Model>,
    pub arguments: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub name: String,
    pub revision: String,
    pub snapshot: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub generation: String,
    pub version: String,
    files: BTreeMap<String, Entry>,
    pub launch: Launch,
    /// Every store this version knows, with the formats it reads.
    pub stores: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Entry {
    File { sha256: String, access: String },
    Folder { access: String },
    Link { to: PathBuf },
}

/// A file outside the generations that an update changes. `None` removes it.
#[derive(Clone, Debug)]
pub struct Change {
    pub path: PathBuf,
    pub content: Option<Vec<u8>>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    path: PathBuf,
    /// `None`: the file did not exist, so a restore removes it.
    file: Option<SavedFile>,
}

#[derive(Serialize, Deserialize)]
struct SavedFile {
    sha256: String,
    /// Mode and owner, or the access list on Windows.
    access: String,
}

pub(crate) fn at(path: &Path, error: impl std::fmt::Display) -> String {
    format!("{}: {error}", path.display())
}

/// Write beside `path`, flush, rename and flush the folder. Everybody can read the file.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    put(path, bytes, os::publish)
}

/// As [`atomic_write`], for what only the administrator may read.
#[cfg(target_os = "linux")]
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    put(path, bytes, |_| Ok(()))
}

/// To read the file at `parts` below `root`, which a user can write. `root` itself can be a link to another disk.
/// Below it no link is followed, so what is read is always in there. A pipe is not waited for, and it is refused
/// as all that is no file.
#[cfg(target_os = "linux")]
pub(crate) fn open_below(root: &Path, parts: &[&str]) -> io::Result<File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::fs::OpenOptionsExt;
    let mut now = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(root)?;
    for part in parts {
        let name = std::ffi::CString::new(*part)?;
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        // SAFETY: the folder is open and the name ends with a zero for as long as the call takes.
        let next = unsafe { libc::openat(now.as_raw_fd(), name.as_ptr(), flags) };
        if next < 0 {
            let error = io::Error::last_os_error();
            return Err(match error.raw_os_error() {
                Some(libc::ELOOP) => io::Error::other("a link in the path"),
                _ => error,
            });
        }
        // SAFETY: the call has just opened it, and nothing else has it.
        now = unsafe { File::from_raw_fd(next) };
    }
    if !now.metadata()?.is_file() {
        return Err(io::Error::other("not a file"));
    }
    Ok(now)
}

/// The text of a file that a user can write, read as root or SYSTEM: only a plain file of at most
/// `limit` bytes, and no link in its path is followed.
pub(crate) fn read_foreign(path: &Path, limit: u64) -> io::Result<String> {
    for folder in path.ancestors() {
        if fs::symlink_metadata(folder)?.is_symlink() {
            return Err(io::Error::other("a link in the path"));
        }
    }
    let file = os::open_foreign(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a file"));
    }
    let mut text = String::new();
    if file.take(limit + 1).read_to_string(&mut text)? as u64 > limit {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(text)
}

/// As [`atomic_write`], for a program that everybody can start.
pub(crate) fn install_program(path: &Path, bytes: &[u8]) -> io::Result<()> {
    put(path, bytes, os::publish_program)
}

/// As [`atomic_write`]; `rights` sets who can use the new file before it gets its name.
fn put(path: &Path, bytes: &[u8], rights: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut name = path
        .file_name()
        .ok_or(io::ErrorKind::InvalidInput)?
        .to_os_string();
    name.push(".new");
    let new = folder.join(name);
    // A leftover of a crash, or a link somebody put there: replaced, never followed.
    match fs::remove_file(&new) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut file = os::private(OpenOptions::new().write(true).create_new(true)).open(&new)?;
    file.write_all(bytes)?;
    rights(&new)?;
    file.sync_all()?;
    drop(file);
    os::replace(&new, path)
}

fn hash_file(path: &Path) -> io::Result<String> {
    let mut file = os::open_not_followed(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(format!("{:x}", hash.finalize())),
            read => hash.update(&buffer[..read]),
        }
    }
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The entries below `root`, by relative path, parents first.
fn walk(root: &Path) -> io::Result<Vec<(String, fs::Metadata)>> {
    let mut found = Vec::new();
    let mut folders = vec![PathBuf::new()];
    while let Some(folder) = folders.pop() {
        for item in fs::read_dir(root.join(&folder))? {
            let relative = folder.join(item?.file_name());
            let data = fs::symlink_metadata(root.join(&relative))?;
            if data.is_dir() {
                folders.push(relative.clone());
            }
            let name = relative
                .to_str()
                .ok_or_else(|| io::Error::other("a file name is not UTF-8"))?;
            found.push((name.to_owned(), data));
        }
    }
    found.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(found)
}

pub(crate) fn tree_bytes(root: &Path) -> Result<u64> {
    let data = fs::metadata(root).map_err(|error| at(root, error))?;
    if data.is_file() {
        return Ok(os::bytes_on_disk(&data));
    }
    let files = walk(root).map_err(|error| at(root, error))?;
    Ok(files
        .iter()
        .filter(|(_, data)| data.is_file())
        .map(|(_, data)| os::bytes_on_disk(data))
        .sum())
}

fn describe(path: &Path) -> io::Result<Entry> {
    let data = fs::symlink_metadata(path)?;
    if data.is_symlink() {
        Ok(Entry::Link {
            to: fs::read_link(path)?,
        })
    } else if data.is_dir() {
        Ok(Entry::Folder {
            access: os::access(path, &data)?,
        })
    } else if data.is_file() {
        Ok(Entry::File {
            sha256: hash_file(path)?,
            access: os::access(path, &data)?,
        })
    } else {
        Err(io::Error::other("not a file, a folder or a link"))
    }
}

/// Copy the unpacked release in `source` to its final generation folder and seal it. The manifest is
/// written last, so a folder without one was never finished.
pub fn build(
    layout: &Layout,
    id: &str,
    version: &str,
    source: &Path,
    launch: &Launch,
    stores: &BTreeMap<String, Vec<String>>,
) -> Result<Generation> {
    let entries = walk(source)
        .map_err(|error| at(source, error))?
        .into_iter()
        .filter(|(name, _)| Path::new(name).file_name() != Some(INSTALL_LOCK.as_ref()))
        .map(|(name, data)| (source.join(&name), name, data))
        .collect();
    build_entries(layout, id, version, entries, launch, stores)
}

/// Make `folder` hold the files of `generation` without its manifest. Files are links to the sealed ones,
/// so an updater must replace them, never write into them.
pub(crate) fn stage(layout: &Layout, generation: &Generation, folder: &Path) -> Result<()> {
    let root = layout.generation(&generation.id);
    fs::create_dir(folder).map_err(|error| at(folder, error))?;
    for (name, data) in walk(&root).map_err(|error| at(&root, error))? {
        let (from, to) = (root.join(&name), folder.join(&name));
        let made = if name == MANIFEST {
            Ok(())
        } else if data.is_symlink() {
            fs::read_link(&from).and_then(|link| os::link(&link, &to))
        } else if data.is_dir() {
            fs::create_dir(&to).and_then(|()| os::seal(&to, &data))
        } else {
            // Not every file system has such links.
            fs::hard_link(&from, &to).or_else(|_| fs::copy(&from, &to).map(|_| ()))
        };
        made.map_err(|error| at(&from, error))?;
    }
    Ok(())
}

/// As [`build`], from the old paths.
pub(crate) fn build_from_old(
    layout: &Layout,
    id: &str,
    version: &str,
    launch: &Launch,
    stores: &BTreeMap<String, Vec<String>>,
) -> Result<Generation> {
    build_entries(layout, id, version, all_old(layout)?, launch, stores)
}

/// The source, the name in the generation and the metadata of a file or a folder.
type Source = (PathBuf, String, fs::Metadata);

/// Everything at the old paths, a folder before what is in it.
fn all_old(layout: &Layout) -> Result<Vec<Source>> {
    let mut found: Vec<Source> = Vec::new();
    for old in &layout.old {
        // Of the folder around such a part nothing else belongs to a version.
        let around = Path::new(&old.name).parent().and_then(Path::to_str);
        let around = around.filter(|name| !name.is_empty());
        if let (Some(name), Some(folder)) = (around, old.path.parent())
            && !found.iter().any(|(_, known, _)| known == name)
        {
            let data = fs::metadata(folder).map_err(|error| at(folder, error))?;
            found.push((folder.into(), name.into(), data));
        }
        found.extend(walk_old(old).map_err(|error| at(&old.path, error))?);
    }
    Ok(found)
}

fn walk_old(old: &Old) -> io::Result<Vec<Source>> {
    // The path itself may be a link, as the one to the Mac engine.
    let root = fs::canonicalize(&old.path)?;
    let data = fs::metadata(&root)?;
    let below = if data.is_dir() { walk(&root)? } else { vec![] };
    let mut found = vec![(root.clone(), old.name.clone(), data)];
    for (name, data) in below {
        let inside = Path::new(&old.name).join(&name);
        if name != INSTALL_LOCK {
            found.push((
                root.join(&name),
                inside.to_string_lossy().into_owned(),
                data,
            ));
        }
    }
    Ok(found)
}

/// The old paths hold the files of the first generation, with the same content, and no others.
pub(crate) fn compare_old(layout: &Layout, generation: &Generation) -> Result<()> {
    let mut expected = manifest(layout, generation)?.files;
    for (path, name, _) in all_old(layout)? {
        let found = describe(&path).map_err(|error| at(&path, error))?;
        let same = match (expected.remove(&name), found) {
            (Some(Entry::File { sha256: left, .. }), Entry::File { sha256: right, .. }) => {
                left == right
            }
            (Some(Entry::Folder { .. }), Entry::Folder { .. }) => true,
            (Some(left @ Entry::Link { .. }), right) => left == right,
            _ => false,
        };
        if !same {
            return Err(changed(&path));
        }
    }
    expected
        .keys()
        .next()
        .map_or(Ok(()), |name| Err(changed(Path::new(name))))
}

fn changed(path: &Path) -> String {
    format!(
        "{} was changed by another program while rollback was set up",
        path.display()
    )
}

fn build_entries(
    layout: &Layout,
    id: &str,
    version: &str,
    entries: Vec<Source>,
    launch: &Launch,
    stores: &BTreeMap<String, Vec<String>>,
) -> Result<Generation> {
    check_id(id)?;
    let folder = layout.generation(id);
    fs::create_dir(&folder).map_err(|error| at(&folder, error))?;
    let mut files = BTreeMap::new();
    let mut folders = vec![folder.clone()];
    for (from, name, data) in entries {
        let to = folder.join(&name);
        let copy = || -> io::Result<Entry> {
            if name == MANIFEST {
                return Err(io::Error::other(
                    "the release may not bring its own manifest",
                ));
            }
            if data.is_symlink() {
                os::link(&fs::read_link(&from)?, &to)?;
            } else if data.is_dir() {
                fs::create_dir(&to)?;
                os::seal(&to, &data)?;
            } else if data.is_file() {
                fs::copy(&from, &to)?;
                os::seal(&to, &data)?;
                os::flush(&to)?;
            }
            describe(&to)
        };
        let entry = copy().map_err(|error| at(&from, error))?;
        if matches!(entry, Entry::Folder { .. }) {
            folders.push(to);
        }
        files.insert(name, entry);
    }
    let manifest = Manifest {
        generation: id.into(),
        version: version.into(),
        files,
        launch: launch.clone(),
        stores: stores.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&manifest).map_err(|error| error.to_string())?;
    let seal = || -> io::Result<()> {
        folders.iter().try_for_each(|path| os::sync_folder(path))?;
        atomic_write(&folder.join(MANIFEST), &bytes)?;
        os::sync_folder(&layout.generations)
    };
    seal().map_err(|error| at(&folder, error))?;
    Ok(Generation {
        id: id.into(),
        version: version.into(),
        manifest: hash(&bytes),
    })
}

/// The manifest, if it is the one the record names.
pub(crate) fn manifest(layout: &Layout, generation: &Generation) -> Result<Manifest> {
    let path = layout.generation(&generation.id).join(MANIFEST);
    let refuse = |what: String| format!("version {} cannot be used: {what}", generation.version);
    let bytes = fs::read(&path).map_err(|error| refuse(at(&path, error)))?;
    if hash(&bytes) != generation.manifest {
        return Err(refuse(format!("{} was changed", path.display())));
    }
    serde_json::from_slice(&bytes).map_err(|error| refuse(at(&path, error)))
}

/// Compare every file of the generation with its manifest.
pub(crate) fn verify(layout: &Layout, generation: &Generation) -> Result<Manifest> {
    let manifest = manifest(layout, generation)?;
    let folder = layout.generation(&generation.id);
    let refuse = |what: String| format!("version {} cannot be used: {what}", generation.version);
    let mut expected = manifest.files.clone();
    for (name, _) in walk(&folder).map_err(|error| refuse(at(&folder, error)))? {
        if name == MANIFEST {
            continue;
        }
        let path = folder.join(&name);
        let found = describe(&path).map_err(|error| refuse(at(&path, error)))?;
        match expected.remove(&name) {
            Some(entry) if entry == found => {}
            Some(_) => return Err(refuse(format!("{} was changed", path.display()))),
            None => return Err(refuse(format!("{} was added", path.display()))),
        }
    }
    match expected.keys().next() {
        Some(name) => Err(refuse(format!(
            "{} is missing",
            folder.join(name).display()
        ))),
        None => Ok(manifest),
    }
}

/// Every file of a model snapshot is there. A snapshot holds links into the model cache.
pub(crate) fn check_snapshot(model: &Model) -> Result<()> {
    let missing = |path: &Path| {
        format!(
            "model {} revision {} is not complete: {} is missing",
            model.name,
            model.revision,
            path.display()
        )
    };
    // Without the revision: as long as no folder has its name, it can be what a user has written into the cache.
    let files = walk(&model.snapshot).map_err(|_| {
        format!(
            "model {} is not complete: the folder of its revision cannot be read",
            model.name
        )
    })?;
    if files.is_empty() {
        return Err(missing(&model.snapshot));
    }
    for (name, _) in files {
        let path = model.snapshot.join(name);
        fs::metadata(&path).map_err(|_| missing(&path))?;
    }
    Ok(())
}

/// Copy the present state of `paths` into `folder`. The index is written last.
pub(crate) fn save(folder: &Path, paths: &[PathBuf]) -> Result<()> {
    remove_tree(folder)?;
    let work = || -> io::Result<()> {
        fs::create_dir_all(folder)?;
        let mut index = Vec::new();
        for (number, path) in paths.iter().enumerate() {
            let file = match fs::symlink_metadata(path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
                Ok(data) if !data.is_file() => {
                    return Err(io::Error::other(format!(
                        "{} is not a plain file",
                        path.display()
                    )));
                }
                Ok(data) => {
                    let bytes = fs::read(path)?;
                    put(&folder.join(number.to_string()), &bytes, |_| Ok(()))?;
                    Some(SavedFile {
                        sha256: hash(&bytes),
                        access: os::access(path, &data)?,
                    })
                }
            };
            index.push(Saved {
                path: path.clone(),
                file,
            });
        }
        put(
            &folder.join("index.json"),
            &serde_json::to_vec_pretty(&index)?,
            |_| Ok(()),
        )?;
        folder.parent().map_or(Ok(()), os::sync_folder)
    };
    work().map_err(|error| at(folder, error))
}

/// Every committed update saves an index, even an empty one, so a missing one is an error.
fn read_index(folder: &Path) -> io::Result<Vec<Saved>> {
    Ok(serde_json::from_slice(&fs::read(
        folder.join("index.json"),
    )?)?)
}

pub(crate) fn saved_paths(folder: &Path) -> Result<Vec<PathBuf>> {
    let index = read_index(folder).map_err(|error| at(folder, error))?;
    Ok(index.into_iter().map(|saved| saved.path).collect())
}

/// Put the saved copies back. Safe to repeat.
pub(crate) fn restore(folder: &Path) -> io::Result<()> {
    for (number, saved) in read_index(folder)?.into_iter().enumerate() {
        let Some(file) = saved.file else {
            remove_file(&saved.path)?;
            continue;
        };
        let bytes = fs::read(folder.join(number.to_string()))?;
        if hash(&bytes) != file.sha256 {
            return Err(io::Error::other(format!(
                "the saved copy of {} was changed",
                saved.path.display()
            )));
        }
        put(&saved.path, &bytes, |new| os::set_access(new, &file.access))?;
    }
    Ok(())
}

pub(crate) fn apply(change: &Change) -> io::Result<()> {
    match &change.content {
        None => remove_file(&change.path),
        Some(bytes) => {
            let old = match fs::symlink_metadata(&change.path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                found => Some(os::access(&change.path, &found?)?),
            };
            match old {
                Some(access) => put(&change.path, bytes, |new| os::set_access(new, &access)),
                None => atomic_write(&change.path, bytes),
            }
        }
    }
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        Err(_) => Ok(()),
        Ok(()) => path.parent().map_or(Ok(()), os::sync_folder),
    }
}

pub(crate) fn remove_tree(path: &Path) -> Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(at(path, error)),
        _ => Ok(()),
    }
}

/// [`remove_file`] with a message that names the file.
pub(crate) fn forget(path: &Path) -> Result<()> {
    remove_file(path).map_err(|error| at(path, error))
}

pub(crate) fn create_folders<const N: usize>(folders: [&PathBuf; N]) -> Result<()> {
    folders
        .into_iter()
        .try_for_each(|folder| fs::create_dir_all(folder).map_err(|error| at(folder, error)))
}

/// Nothing has this name any more. A path that cannot be looked at is not gone, nor is a link to nothing.
pub(crate) fn is_gone(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

/// A held lock. It is released explicitly: a service started meanwhile may have inherited the file.
pub(crate) struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Take a lock without waiting.
pub(crate) fn lock(path: &Path) -> Result<Lock> {
    take(open_lock(path).map_err(|error| at(path, error))?, path)
}

/// The file of a lock, made if it is not there. What somebody has put there before the folder was closed is
/// refused: a link is not followed, and a pipe is not waited for.
pub(crate) fn open_lock(path: &Path) -> io::Result<File> {
    let file = os::open_or_make_not_followed(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a plain file"));
    }
    Ok(file)
}

/// The lock at `path`, when whoever has it is done. After `patience` it refuses and names that program by the
/// number of [`Lock::sign`]. The file stays as it is.
#[cfg(target_os = "linux")]
pub(crate) fn wait(path: &Path, patience: std::time::Duration) -> Result<Lock> {
    let file = open_lock(path).map_err(|error| at(path, error))?;
    // The number is written into it, and by another name it can be anybody's file.
    let names = file
        .metadata()
        .map(|data| std::os::unix::fs::MetadataExt::nlink(&data));
    if names.map_err(|error| at(path, error))? != 1 {
        return Err(at(path, "is another file as well"));
    }
    let end = std::time::Instant::now() + patience;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Lock(file)),
            Err(TryLockError::Error(error)) => return Err(at(path, error)),
            Err(TryLockError::WouldBlock) if std::time::Instant::now() >= end => {
                let mut who = String::new();
                let _ = file.take(20).read_to_string(&mut who);
                return Err(format!(
                    "another ragon-rescue is at work on the containers (process {}). Nothing was changed; try again when it is done",
                    who.trim()
                ));
            }
            Err(TryLockError::WouldBlock) => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl Lock {
    /// Write the number of this program into the file, for whoever waits. Only when all that is read beside
    /// it is known to be ours.
    pub(crate) fn sign(&mut self, path: &Path) -> Result<()> {
        let who = std::process::id().to_string();
        self.0
            .set_len(0)
            .and_then(|()| self.0.write_all(who.as_bytes()))
            .map_err(|error| at(path, error))
    }
}

pub(crate) fn take(file: File, path: &Path) -> Result<Lock> {
    match file.try_lock() {
        Ok(()) => Ok(Lock(file)),
        Err(TryLockError::WouldBlock) => {
            Err("another update or rollback is running; nothing was changed".into())
        }
        Err(TryLockError::Error(error)) => Err(at(path, error)),
    }
}

/// Allocate `bytes` on disk, so that they can be given back when the disk is full. The file is always a new one:
/// a link or a second name that somebody has put there before the folder was closed goes, and the file behind it
/// stays as it is.
pub(crate) fn preallocate(path: &Path, bytes: u64) -> Result<()> {
    let work = || -> io::Result<()> {
        remove_file(path)?;
        let file = os::private(OpenOptions::new().create_new(true).write(true)).open(path)?;
        os::allocate(&file, bytes)?;
        file.sync_all()
    };
    work().map_err(|error| at(path, error))
}

/// Run `write`; on a full disk give the preallocated part back and run it once more.
pub(crate) fn with_room<T>(
    reserve: &Path,
    mut write: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    match write() {
        Err(error) if error.kind() == io::ErrorKind::StorageFull => {
            remove_file(reserve)?;
            write()
        }
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_disk_gives_the_preallocated_part_back() {
        let folder = tempfile::tempdir().unwrap();
        let reserve = folder.path().join("reserve");
        preallocate(&reserve, 8192).unwrap();
        assert!(os::bytes_on_disk(&fs::metadata(&reserve).unwrap()) >= 8192);
        assert_eq!(fs::metadata(&reserve).unwrap().len(), 8192);
        let written = with_room(&reserve, || {
            if reserve.exists() {
                Err(io::ErrorKind::StorageFull.into())
            } else {
                Ok(())
            }
        });
        written.unwrap();
        assert!(!reserve.exists());
    }

    /// Tracker #1957.
    #[test]
    fn the_preallocated_part_is_never_the_file_of_somebody_else() {
        let folder = tempfile::tempdir().unwrap();
        let [reserve, other] = ["reserve", "other"].map(|name| folder.path().join(name));
        fs::write(&other, "theirs").unwrap();
        fs::hard_link(&other, &reserve).unwrap();
        preallocate(&reserve, 8192).unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), "theirs");
        assert_eq!(fs::metadata(&reserve).unwrap().len(), 8192);
        // Once more, now that it is ours.
        preallocate(&reserve, 4096).unwrap();
        assert_eq!(fs::metadata(&reserve).unwrap().len(), 4096);
        // What cannot be a reserve is refused and kept.
        fs::remove_file(&reserve).unwrap();
        fs::create_dir(&reserve).unwrap();
        preallocate(&reserve, 8192).unwrap_err();
        assert!(reserve.is_dir());
    }

    #[test]
    fn another_error_keeps_the_preallocated_part() {
        let folder = tempfile::tempdir().unwrap();
        let reserve = folder.path().join("reserve");
        preallocate(&reserve, 8192).unwrap();
        with_room(&reserve, || {
            Err::<(), _>(io::ErrorKind::PermissionDenied.into())
        })
        .unwrap_err();
        assert!(reserve.exists());
    }

    /// Only on macOS, where the call takes all blocks or none: a Linux file system may fill up first.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_reserve_the_disk_cannot_hold_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let reserve = folder.path().join("reserve");
        preallocate(&reserve, 1 << 60).unwrap_err();
        assert_eq!(fs::metadata(&reserve).unwrap().len(), 0);
    }

    #[test]
    fn a_change_and_a_restore_keep_who_may_use_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("bridge.json");
        let rights = || os::access(&path, &fs::symlink_metadata(&path).unwrap()).unwrap();
        fs::write(&path, "old").unwrap();
        #[cfg(unix)]
        let own = {
            let data = fs::symlink_metadata(&path).unwrap();
            use std::os::unix::fs::MetadataExt;
            format!("0640 {} {}", data.uid(), data.gid())
        };
        // The present owner and group, and full access for administrators and the owner alone.
        #[cfg(windows)]
        let own = {
            let now = rights();
            format!(
                "{}D:P(A;;FA;;;BA)(A;;FA;;;OW)",
                &now[..now.find("D:").unwrap()]
            )
        };
        assert_ne!(rights(), own);
        os::set_access(&path, &own).unwrap();
        let own = rights();

        let saved = folder.path().join("saved");
        save(&saved, std::slice::from_ref(&path)).unwrap();
        let change = Change {
            path: path.clone(),
            content: Some("new".into()),
        };
        apply(&change).unwrap();
        assert_eq!(
            (fs::read_to_string(&path).unwrap(), rights()),
            ("new".into(), own.clone())
        );
        fs::remove_file(&path).unwrap();
        restore(&saved).unwrap();
        assert_eq!(
            (fs::read_to_string(&path).unwrap(), rights()),
            ("old".into(), own)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_leftover_link_beside_the_record_is_replaced_not_followed() {
        let folder = tempfile::tempdir().unwrap();
        let (victim, record) = (
            folder.path().join("victim"),
            folder.path().join("record.json"),
        );
        fs::write(&victim, "kept").unwrap();
        std::os::unix::fs::symlink(&victim, folder.path().join("record.json.new")).unwrap();
        atomic_write(&record, b"new").unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "kept");
        assert_eq!(fs::read_to_string(&record).unwrap(), "new");
    }

    #[cfg(unix)]
    #[test]
    fn only_a_name_that_is_not_there_is_gone() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("record.json");
        assert!(is_gone(&path));
        std::os::unix::fs::symlink("nothing", &path).unwrap();
        assert!(!is_gone(&path), "a link to nothing");
        fs::remove_file(&path).unwrap();
        fs::write(&path, "{}").unwrap();
        assert!(!is_gone(&path));
        assert!(!is_gone(&path.join("below")), "not looked at");
    }

    /// Each lock is opened this way, also `update.lock` and those of the services.
    #[cfg(unix)]
    #[test]
    fn a_lock_is_a_plain_file_or_refused() {
        let folder = tempfile::tempdir().unwrap();
        let (other, path) = (folder.path().join("other"), folder.path().join("lock"));
        std::os::unix::fs::symlink(&other, &path).unwrap();
        open_lock(&path).unwrap_err();
        assert!(!other.exists(), "made through the link");
        fs::write(&other, "kept").unwrap();
        lock(&path).map(drop).unwrap_err();
        assert_eq!(fs::read_to_string(&other).unwrap(), "kept");
        fs::remove_file(&path).unwrap();
        let pipe = std::process::Command::new("mkfifo").arg(&path).status();
        assert!(pipe.unwrap().success());
        open_lock(&path).unwrap_err();
        // Also when somebody reads from it.
        let _reader = os::open_foreign(&path).unwrap();
        open_lock(&path).unwrap_err();
        fs::remove_file(&path).unwrap();
        drop(lock(&path).unwrap());
        drop(lock(&path).unwrap());
    }
}
