use crate::record::{Generation, check_id};
use crate::{Layout, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

const MANIFEST: &str = "manifest.json";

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
    File {
        sha256: String,
        mode: u32,
        uid: u32,
        gid: u32,
    },
    Folder {
        mode: u32,
        uid: u32,
        gid: u32,
    },
    Link {
        to: PathBuf,
    },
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
    mode: u32,
    uid: u32,
    gid: u32,
}

fn at(path: &Path, error: impl std::fmt::Display) -> String {
    format!("{}: {error}", path.display())
}

fn sync_folder(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

/// Write beside `path`, flush, rename and flush the folder.
pub fn atomic_write(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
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
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new)?;
    file.write_all(bytes)?;
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    file.sync_all()?;
    fs::rename(&new, path)?;
    sync_folder(folder)
}

fn hash_file(path: &Path) -> io::Result<String> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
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
    let files = walk(root).map_err(|error| at(root, error))?;
    Ok(files
        .iter()
        .filter(|(_, data)| data.is_file())
        .map(|(_, data)| data.blocks() * 512)
        .sum())
}

fn describe(path: &Path) -> io::Result<Entry> {
    let data = fs::symlink_metadata(path)?;
    let (mode, uid, gid) = (data.mode() & 0o7777, data.uid(), data.gid());
    if data.is_symlink() {
        Ok(Entry::Link {
            to: fs::read_link(path)?,
        })
    } else if data.is_dir() {
        Ok(Entry::Folder { mode, uid, gid })
    } else if data.is_file() {
        Ok(Entry::File {
            sha256: hash_file(path)?,
            mode,
            uid,
            gid,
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
    check_id(id)?;
    let folder = layout.generation(id);
    fs::create_dir(&folder).map_err(|error| at(&folder, error))?;
    let mut files = BTreeMap::new();
    let mut folders = vec![folder.clone()];
    let entries = walk(source).map_err(|error| at(source, error))?;
    for (name, data) in entries {
        let (from, to) = (source.join(&name), folder.join(&name));
        let copy = || -> io::Result<Entry> {
            if name == MANIFEST {
                return Err(io::Error::other(
                    "the release may not bring its own manifest",
                ));
            }
            if data.is_symlink() {
                std::os::unix::fs::symlink(fs::read_link(&from)?, &to)?;
            } else if data.is_dir() {
                fs::create_dir(&to)?;
                fs::set_permissions(&to, fs::Permissions::from_mode(data.mode() & 0o755))?;
            } else if data.is_file() {
                fs::copy(&from, &to)?;
                fs::set_permissions(&to, fs::Permissions::from_mode(data.mode() & 0o755))?;
                File::open(&to)?.sync_all()?;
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
        folders.iter().try_for_each(|path| sync_folder(path))?;
        atomic_write(&folder.join(MANIFEST), &bytes, 0o644)?;
        sync_folder(&layout.generations)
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
    let files = walk(&model.snapshot).map_err(|_| missing(&model.snapshot))?;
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
                    atomic_write(&folder.join(number.to_string()), &bytes, 0o600)?;
                    Some(SavedFile {
                        sha256: hash(&bytes),
                        mode: data.mode() & 0o7777,
                        uid: data.uid(),
                        gid: data.gid(),
                    })
                }
            };
            index.push(Saved {
                path: path.clone(),
                file,
            });
        }
        atomic_write(
            &folder.join("index.json"),
            &serde_json::to_vec_pretty(&index)?,
            0o600,
        )?;
        folder.parent().map_or(Ok(()), sync_folder)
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
        atomic_write(&saved.path, &bytes, file.mode)?;
        std::os::unix::fs::chown(&saved.path, Some(file.uid), Some(file.gid))?;
    }
    Ok(())
}

pub(crate) fn apply(change: &Change) -> io::Result<()> {
    match &change.content {
        None => remove_file(&change.path),
        Some(bytes) => {
            let old = fs::symlink_metadata(&change.path).ok();
            atomic_write(
                &change.path,
                bytes,
                old.as_ref().map_or(0o644, |data| data.mode() & 0o7777),
            )?;
            match old {
                Some(data) => {
                    std::os::unix::fs::chown(&change.path, Some(data.uid()), Some(data.gid()))
                }
                None => Ok(()),
            }
        }
    }
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        Err(_) => Ok(()),
        Ok(()) => path.parent().map_or(Ok(()), sync_folder),
    }
}

pub(crate) fn remove_tree(path: &Path) -> Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(at(path, error)),
        _ => Ok(()),
    }
}

/// A held lock. It is released explicitly: a service started meanwhile may have inherited the file.
pub(crate) struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        // SAFETY: the file owns a live descriptor.
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// Take a lock without waiting.
pub(crate) fn lock(path: &Path) -> Result<Lock> {
    use std::os::fd::AsRawFd;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path)
        .map_err(|error| at(path, error))?;
    // SAFETY: `file` owns a live descriptor; the lock ends when it is closed.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(Lock(file));
    }
    match io::Error::last_os_error() {
        error if error.kind() == io::ErrorKind::WouldBlock => {
            Err("another update or rollback is running; nothing was changed".into())
        }
        error => Err(at(path, error)),
    }
}

/// Allocate `bytes` on disk, so that they can be given back when the disk is full.
pub(crate) fn preallocate(path: &Path, bytes: u64) -> Result<()> {
    let work = || -> io::Result<()> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(path)?;
        allocate(
            &file,
            libc::off_t::try_from(bytes).map_err(io::Error::other)?,
        )?;
        file.sync_all()
    };
    work().map_err(|error| at(path, error))
}

/// Give the empty `file` `length` bytes that have blocks on disk, or fail.
#[cfg(not(target_os = "macos"))]
fn allocate(file: &File, length: libc::off_t) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: `file` owns a live descriptor.
    match unsafe { libc::posix_fallocate(file.as_raw_fd(), 0, length) } {
        0 => Ok(()),
        code => Err(io::Error::from_raw_os_error(code)),
    }
}

/// Give the empty `file` `length` bytes that have blocks on disk, or fail. macOS has no
/// `posix_fallocate`: `F_PREALLOCATE` takes the blocks (all or none) and leaves the size at zero.
#[cfg(target_os = "macos")]
fn allocate(file: &File, length: libc::off_t) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let mut store = libc::fstore_t {
        fst_flags: libc::F_ALLOCATEALL,
        fst_posmode: libc::F_PEOFPOSMODE,
        fst_offset: 0,
        fst_length: length,
        fst_bytesalloc: 0,
    };
    // SAFETY: `file` owns a live descriptor and `store` lives through the call.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_PREALLOCATE, &raw mut store) } == -1 {
        return Err(io::Error::last_os_error());
    }
    if store.fst_bytesalloc < length {
        return Err(io::ErrorKind::StorageFull.into());
    }
    file.set_len(length.unsigned_abs())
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
        assert!(fs::metadata(&reserve).unwrap().blocks() * 512 >= 8192);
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
    fn a_leftover_link_beside_the_record_is_replaced_not_followed() {
        let folder = tempfile::tempdir().unwrap();
        let (victim, record) = (
            folder.path().join("victim"),
            folder.path().join("record.json"),
        );
        fs::write(&victim, "kept").unwrap();
        std::os::unix::fs::symlink(&victim, folder.path().join("record.json.new")).unwrap();
        atomic_write(&record, b"new", 0o644).unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "kept");
        assert_eq!(fs::read_to_string(&record).unwrap(), "new");
    }
}
