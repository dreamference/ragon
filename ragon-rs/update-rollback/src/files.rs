use crate::record::{Generation, check_id};
use crate::{Layout, Old, Result, os};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const MANIFEST: &str = "manifest.json";
/// Said of a file that would change under its other name too.
pub(crate) const OTHER_NAME: &str = "is another file as well";
/// Belongs to the updater, not to a version.
pub(crate) const INSTALL_LOCK: &str = ".install.lock";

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
    if let Err(error) = os::replace(&new, path) {
        let _ = fs::remove_file(&new);
        return Err(error);
    }
    Ok(())
}

pub(crate) fn hash_file(path: &Path) -> io::Result<String> {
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

pub(crate) fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The entries below `root`, by relative path, parents first.
pub(crate) fn walk(root: &Path) -> io::Result<Vec<(String, fs::Metadata)>> {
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
    build_entries(layout, id, version, entries, launch, stores, |_| Ok(()))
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

/// As [`build`], from the old paths. `check` gets the finished copy before it is sealed: the old paths
/// themselves may change after every look at them.
pub(crate) fn build_from_old(
    layout: &Layout,
    id: &str,
    version: &str,
    launch: &Launch,
    stores: &BTreeMap<String, Vec<String>>,
    check: impl FnOnce(&Path) -> Result<()>,
) -> Result<Generation> {
    build_entries(layout, id, version, all_old(layout)?, launch, stores, check)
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

/// A digest of the content at the old paths, without the access rights, which a fence changes.
pub(crate) fn digest_old(layout: &Layout) -> Result<String> {
    let mut found = BTreeMap::new();
    for old in &layout.old {
        for (path, name, _) in walk_old(old).map_err(|error| at(&old.path, error))? {
            let content = match describe(&path).map_err(|error| at(&path, error))? {
                Entry::File { sha256, .. } => sha256,
                Entry::Folder { .. } => "folder".into(),
                Entry::Link { to } => format!("link {}", to.display()),
            };
            found.insert(name, content);
        }
    }
    let found = serde_json::to_vec(&found).map_err(|error| error.to_string())?;
    Ok(hash(&found))
}

/// The generation in this folder, if it was finished and still is whole. For a set-up that stopped
/// before the record had its hash.
pub(crate) fn sealed(layout: &Layout, id: &str, version: &str) -> Result<Generation> {
    let path = layout.generation(id).join(MANIFEST);
    let bytes = fs::read(&path).map_err(|error| at(&path, error))?;
    let generation = Generation {
        id: id.into(),
        version: version.into(),
        manifest: hash(&bytes),
    };
    verify(layout, &generation)?;
    Ok(generation)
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
    check: impl FnOnce(&Path) -> Result<()>,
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
    check(&folder)?;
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

/// Only a missing name makes a file operation optional.
fn if_present<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        result => result.map(Some),
    }
}

/// Copy the present state of `paths` into `folder`. The index is written last.
pub(crate) fn save(folder: &Path, paths: &[PathBuf]) -> Result<()> {
    remove_tree(folder)?;
    let work = || -> io::Result<()> {
        if let Some(all) = folder.parent() {
            make_folder(all)?;
        }
        make_folder(folder)?;
        let mut index = Vec::new();
        for (number, path) in paths.iter().enumerate() {
            let file = match if_present(fs::symlink_metadata(path))? {
                None => None,
                Some(data) if !data.is_file() => {
                    return Err(io::Error::other(format!(
                        "{} is not a plain file",
                        path.display()
                    )));
                }
                Some(data) => {
                    let bytes = fs::read(path)?;
                    put(&folder.join(number.to_string()), &bytes, os::own)?;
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
            os::own,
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

/// The bytes of a saved file, and who may use it.
type Content = (Vec<u8>, String);

/// The path of every saved file, and what [`restore`] writes there. Whatever is wrong with a copy is found
/// here, before the first of them is put back.
fn read_saved(folder: &Path) -> io::Result<Vec<(PathBuf, Option<Content>)>> {
    let mut found = Vec::new();
    for (number, saved) in read_index(folder)?.into_iter().enumerate() {
        let content = match saved.file {
            None => None,
            Some(file) => {
                let copy = folder.join(number.to_string());
                let bytes = fs::read(&copy)
                    .map_err(|error| io::Error::new(error.kind(), at(&copy, error)))?;
                if hash(&bytes) != file.sha256 {
                    return Err(io::Error::other(format!(
                        "the saved copy of {} was changed",
                        saved.path.display()
                    )));
                }
                os::check_access(&file.access)?;
                Some((bytes, file.access))
            }
        };
        if if_present(fs::symlink_metadata(&saved.path))?.is_some_and(|data| data.is_dir()) {
            return Err(io::Error::other(at(&saved.path, "is a folder now")));
        }
        if content.is_some() && !saved.path.parent().is_some_and(Path::is_dir) {
            return Err(io::Error::other(at(&saved.path, "its folder is gone")));
        }
        found.push((saved.path, content));
    }
    Ok(found)
}

/// The files that [`restore`] writes or removes. Every copy is read, so that a stop can wait for the answer.
pub(crate) fn saved_paths(folder: &Path) -> Result<Vec<PathBuf>> {
    let saved = read_saved(folder).map_err(|error| at(folder, error))?;
    Ok(saved.into_iter().map(|(path, _)| path).collect())
}

/// Put the saved copies back. Safe to repeat.
pub(crate) fn restore(folder: &Path) -> io::Result<()> {
    for (path, content) in read_saved(folder)? {
        match content {
            None => remove_file(&path)?,
            Some((bytes, access)) => put(&path, &bytes, |new| os::set_access(new, &access))?,
        }
    }
    Ok(())
}

pub(crate) fn apply(change: &Change) -> io::Result<()> {
    match &change.content {
        None => remove_file(&change.path),
        Some(bytes) => match if_present(fs::symlink_metadata(&change.path))? {
            Some(data) => {
                let access = os::access(&change.path, &data)?;
                put(&change.path, bytes, |new| os::set_access(new, &access))
            }
            None => atomic_write(&change.path, bytes),
        },
    }
}

fn remove_file(path: &Path) -> io::Result<()> {
    match if_present(fs::remove_file(path))? {
        None => Ok(()),
        Some(()) => path.parent().map_or(Ok(()), os::sync_folder),
    }
}

pub(crate) fn remove_tree(path: &Path) -> Result<()> {
    let removed = match fs::remove_dir_all(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(()) => path.parent().map_or(Ok(()), os::sync_folder),
    };
    removed.map_err(|error| at(path, error))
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

/// Make a folder that only administrators can write, unless it is there.
pub(crate) fn make_folder(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    match os::make_closed_folder(path) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        Err(_) if !fs::symlink_metadata(path)?.is_dir() => Err(io::Error::other("not a folder")),
        _ => Ok(()),
    }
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
    let is_new = is_gone(path);
    let file = os::open_or_make_not_followed(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a plain file"));
    }
    if is_new {
        os::own(path)?;
    }
    Ok(file)
}

/// The file at `path`, made if it is not there, for whoever changes its rights so that a service may use it:
/// a plain file, and no other one as well, whose rights would change with it. The rights are changed on the
/// returned file: whatever gets the name meanwhile keeps its own.
pub(crate) fn open_to_give(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    let file = open_lock(path)?;
    // A service that runs has its lock open, and nobody else can open the content then.
    #[cfg(windows)]
    let file = {
        if is_gone(path) {
            open_lock(path)?;
        }
        os::open_for_rights(path)?
    };
    only_name(&file)?;
    Ok(file)
}

/// Refuses all but a plain file with one name.
pub(crate) fn only_name(file: &File) -> io::Result<()> {
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a plain file"));
    }
    if os::names(file)? != 1 {
        return Err(io::Error::other(OTHER_NAME));
    }
    Ok(())
}

/// The lock at `path`, when whoever has it is done. After `patience` it refuses and names that program by the
/// number of [`Lock::sign`]. The file stays as it is.
#[cfg(target_os = "linux")]
pub(crate) fn wait(path: &Path, patience: std::time::Duration) -> Result<Lock> {
    let file = open_lock(path).map_err(|error| at(path, error))?;
    // The number is written into it, and by another name it can be anybody's file.
    only_name(&file).map_err(|error| at(path, error))?;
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

/// Whether the open `file` is still the one at `path`.
#[cfg(unix)]
fn is_at(file: &File, path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let held = file.metadata()?;
    Ok(if_present(fs::symlink_metadata(path))?
        .is_some_and(|there| (there.dev(), there.ino()) == (held.dev(), held.ino())))
}

/// Take the lock of the open `file`. One that an uninstall has removed or replaced at `path` meanwhile is
/// refused: nobody else would see it.
pub(crate) fn take(file: File, path: &Path) -> Result<Lock> {
    match file.try_lock() {
        Ok(()) => {
            let lock = Lock(file);
            #[cfg(unix)]
            if !is_at(&lock.0, path).map_err(|error| at(path, error))? {
                return Err(at(
                    path,
                    "the lock file was removed or replaced meanwhile; nothing was changed, run this again",
                ));
            }
            Ok(lock)
        }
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
        // One that is there is not written into: by another name it can be anybody's file.
        remove_file(path)?;
        let file = os::private(OpenOptions::new().create_new(true).write(true)).open(path)?;
        os::own(path)?;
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

/// Tracker #3867, for each place that hands a file to a service, without the look at the whole folder that
/// comes before it: `give` refuses `file` while it is another file as well, and that one stays as it is.
#[cfg(test)]
pub(crate) fn only_one_name_is_given(file: &Path, give: impl Fn() -> Result<()>) {
    let other = file.with_file_name("of somebody else");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&other, "stays").unwrap();
    #[cfg(unix)]
    let rights = || {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(&other).unwrap().permissions().mode() & 0o777
    };
    #[cfg(unix)]
    fs::set_permissions(&other, std::os::unix::fs::PermissionsExt::from_mode(0o640)).unwrap();
    fs::hard_link(&other, file).unwrap();
    let why = give().expect_err("a file with another name was given away");
    assert!(why.contains(OTHER_NAME), "{why}");
    assert!(why.contains(&*file.to_string_lossy()), "{why}");
    #[cfg(unix)]
    assert_eq!(rights(), 0o640);
    assert_eq!(fs::read_to_string(&other).unwrap(), "stays");
    fs::remove_file(&other).unwrap();
    give().unwrap();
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

    #[cfg(unix)]
    #[test]
    fn taking_a_lock_refuses_a_replaced_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().canonicalize().unwrap().join("lock");
        let file = open_lock(&path).unwrap();
        fs::remove_file(&path).unwrap();
        let current = lock(&path).unwrap();

        assert!(
            take(file, &path).is_err(),
            "a stale file was accepted while the current lock was held"
        );
        drop(current);
        assert!(lock(&path).is_ok());
    }

    /// Each lock is opened this way, also `update.lock` and those of the services.
    #[cfg(unix)]
    #[test]
    fn a_lock_is_a_plain_file_or_refused() {
        let folder = tempfile::tempdir().unwrap();
        // The real path: a Mac refuses every link in the path, and its temporary folder is one.
        let folder = folder.path().canonicalize().unwrap();
        let (other, path) = (folder.join("other"), folder.join("lock"));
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

    /// Tracker #3867: the rights change on the file that was looked at, not on what has its name by then.
    #[cfg(unix)]
    #[test]
    fn a_service_is_given_the_file_that_was_looked_at() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let (other, path) = (folder.path().join("other"), folder.path().join("x.lock"));
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        fs::write(&other, "stays").unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o640)).unwrap();
        let file = open_to_give(&path).unwrap();
        fs::rename(&path, folder.path().join("moved")).unwrap();
        fs::hard_link(&other, &path).unwrap();
        for (anybody, wanted) in [(true, 0o644), (false, 0o600)] {
            os::lock_belongs_to(&file, None, anybody).unwrap();
            assert_eq!(mode(&folder.path().join("moved")), wanted);
            assert_eq!(mode(&other), 0o640);
        }
        // The next look finds the other name, and a link or a pipe is no plain file.
        let why = open_to_give(&path).unwrap_err().to_string();
        assert!(why.contains("is another file as well"), "{why}");
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        open_to_give(&path).unwrap_err();
        assert_eq!(mode(&other), 0o640);
        assert_eq!(fs::read_to_string(&other).unwrap(), "stays");
    }

    /// Whatever [`restore`] would refuse is found by [`saved_paths`], and before the first file is written.
    #[test]
    fn a_saved_copy_that_cannot_be_put_back_is_found_before_the_first_is() {
        let folder = tempfile::tempdir().unwrap();
        let [first, second, saved] =
            ["first", "below/second", "saved"].map(|x| folder.path().join(x));
        fs::create_dir(folder.path().join("below")).unwrap();
        fs::write(&first, "old").unwrap();
        fs::write(&second, "old").unwrap();
        let refused = |spoil: &dyn Fn()| {
            save(&saved, &[first.clone(), second.clone()]).unwrap();
            fs::write(&first, "new").unwrap();
            spoil();
            assert!(saved_paths(&saved).is_err() && restore(&saved).is_err());
            assert_eq!(fs::read_to_string(&first).unwrap(), "new");
            fs::write(&first, "old").unwrap();
        };
        refused(&|| fs::write(saved.join("1"), "changed").unwrap());
        refused(&|| fs::remove_file(saved.join("1")).unwrap());
        refused(&|| fs::write(saved.join("index.json"), "[").unwrap());
        refused(&|| {
            let index = saved.join("index.json");
            let mut text: serde_json::Value =
                serde_json::from_slice(&fs::read(&index).unwrap()).unwrap();
            text[1]["file"]["access"] = "nobody knows".into();
            fs::write(index, text.to_string()).unwrap();
        });
        refused(&|| {
            fs::remove_file(&second).unwrap();
            fs::create_dir(&second).unwrap();
        });
        fs::remove_dir(&second).unwrap();
        fs::write(&second, "old").unwrap();
        refused(&|| fs::remove_dir_all(second.parent().unwrap()).unwrap());
    }
}
