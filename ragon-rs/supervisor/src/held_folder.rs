//! A folder held open, for what root does below a folder that another account may change. A path
//! looked up a second time can lead elsewhere by then; an open folder stays the one that was
//! checked. It is reached level by level, no link is followed, and every operation on a file in it
//! goes through it.

use std::ffi::{CString, c_char};
use std::fs::{File, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path};
use std::sync::atomic::{AtomicU64, Ordering};

static STAGED: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
pub struct Folder(File);

impl Folder {
    /// Opens the folder at `path`, from the root down.
    ///
    /// # Errors
    /// A level is missing, is a link or is no folder.
    pub fn open(path: &Path) -> io::Result<Folder> {
        Folder::walk(path, false)
    }

    /// Opens by its name a folder whose path only root can change, links on it included.
    ///
    /// # Errors
    /// It could not be opened.
    pub fn of_root(path: &Path) -> io::Result<Folder> {
        File::open(path).map(Folder)
    }

    /// As [`Folder::open`], and makes the levels that are missing.
    ///
    /// # Errors
    /// A level is a link or no folder, or could not be made.
    pub fn create(path: &Path) -> io::Result<Folder> {
        Folder::walk(path, true)
    }

    fn walk(path: &Path, make: bool) -> io::Result<Folder> {
        let mut folder = Folder(File::open("/")?);
        for part in std::path::absolute(path)?.components() {
            let name = match part {
                Component::Normal(name) => name.as_encoded_bytes(),
                Component::ParentDir => b"..",
                _ => continue,
            };
            let name = c_name(name)?;
            if make {
                // SAFETY: the folder is open and the name ends with a zero byte.
                if unsafe { mkdirat(folder.0.as_raw_fd(), name.as_ptr(), 0o755) } != 0 {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::AlreadyExists {
                        return Err(error);
                    }
                }
            }
            folder = Folder(folder.at(&name, O_DIRECTORY, 0)?);
        }
        Ok(folder)
    }

    /// The folder `name` in this one.
    ///
    /// # Errors
    /// It is missing, is a link or is no folder.
    pub fn folder(&self, name: &str) -> io::Result<Folder> {
        Ok(Folder(self.at(&c_name(name.as_bytes())?, O_DIRECTORY, 0)?))
    }

    fn at(&self, name: &CString, flags: i32, mode: u32) -> io::Result<File> {
        // SAFETY: the folder is open and the name ends with a zero byte.
        let opened = unsafe { openat(self.0.as_raw_fd(), name.as_ptr(), flags | O_NOFOLLOW | O_CLOEXEC, mode) };
        if opened < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `openat` just returned it and nothing else has it.
        Ok(unsafe { File::from_raw_fd(opened) })
    }

    /// Which folder this is: its volume and its number there.
    ///
    /// # Errors
    /// It cannot be looked at.
    pub fn id(&self) -> io::Result<(u64, u64)> {
        self.0.metadata().map(|data| (data.dev(), data.ino()))
    }

    /// The open folder itself, for its mode, its owner and a program that is to work in it.
    pub fn file(&self) -> &File {
        &self.0
    }

    /// The file `name`, open, and who owns it; `None` when there is no file of that name, a link,
    /// a socket and a pipe included, which is not waited for.
    fn file_at(&self, name: &str) -> io::Result<Option<(File, u32)>> {
        let name = c_name(name.as_bytes())?;
        let file = match self.at(&name, O_NONBLOCK, 0) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound || e.raw_os_error().is_some_and(|code| code == ELOOP || NOT_OPENED.contains(&code)) => {
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        let data = file.metadata()?;
        Ok(data.is_file().then(|| (file, data.uid())))
    }

    pub(crate) fn open_lock(&self, name: &str, write: bool, create: bool) -> io::Result<File> {
        let flags = O_NONBLOCK | if write { O_RDWR } else { 0 } | if create { O_CREAT } else { 0 };
        let file = self.at(&c_name(name.as_bytes())?, flags, 0o644)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "lock is not a regular file"));
        }
        Ok(file)
    }

    /// The text of the file `name` and who owns it; `None` as [`Folder::file_at`] has it.
    ///
    /// # Errors
    /// It could not be opened or read, or is no text.
    pub fn read(&self, name: &str) -> io::Result<Option<(String, u32)>> {
        let Some((mut file, owner)) = self.file_at(name)? else { return Ok(None) };
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        Ok(Some((text, owner)))
    }

    /// The bytes of the file `name` when `writer` owns it. Who owns the open file is asked first:
    /// what another account put there is not read, so nothing in it can stop the reader.
    ///
    /// # Errors
    /// It could not be opened or read.
    pub fn read_of(&self, name: &str, writer: u32) -> io::Result<Option<Vec<u8>>> {
        let Some((mut file, _)) = self.file_at(name)?.filter(|(_, owner)| *owner == writer) else { return Ok(None) };
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    }

    /// Replaces the file `name` with `bytes`, readable by every account, in one rename: what was at
    /// that name, a link too, is replaced and never written through.
    ///
    /// # Errors
    /// It could not be written.
    pub fn write_public(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        let count = STAGED.fetch_add(1, Ordering::Relaxed);
        let staging = c_name(format!(".{name}.{}.{count}.tmp", std::process::id()).as_bytes())?;
        let name = c_name(name.as_bytes())?;
        let mut file = self.at(&staging, O_WRONLY | O_CREAT | O_EXCL, 0o600)?;
        let written = file
            .write_all(bytes)
            // Not by the mode at creation: the umask would take from it.
            .and_then(|()| file.set_permissions(Permissions::from_mode(0o644)))
            .and_then(|()| file.sync_all())
            .and_then(|()| {
                // SAFETY: the folder is open and both names end with a zero byte.
                let renamed = unsafe { renameat(self.0.as_raw_fd(), staging.as_ptr(), self.0.as_raw_fd(), name.as_ptr()) };
                if renamed == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
            });
        if written.is_err() {
            // SAFETY: as above.
            unsafe { unlinkat(self.0.as_raw_fd(), staging.as_ptr(), 0) };
        }
        written
    }

    /// Renames a folder at `name` to a name of no meaning, what is in it unread, so that a file can
    /// take `name`. Anything else there stays.
    ///
    /// # Errors
    /// The folder could not be renamed.
    pub fn move_folder_aside(&self, name: &str) -> io::Result<()> {
        let at = c_name(name.as_bytes())?;
        if self.at(&at, O_DIRECTORY | O_NONBLOCK, 0).is_err() {
            return Ok(());
        }
        let count = STAGED.fetch_add(1, Ordering::Relaxed);
        let aside = c_name(format!(".{name}.{}.{count}.aside", std::process::id()).as_bytes())?;
        // SAFETY: the folder is open and both names end with a zero byte.
        let renamed = unsafe { renameat(self.0.as_raw_fd(), at.as_ptr(), self.0.as_raw_fd(), aside.as_ptr()) };
        if renamed == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
    }

    /// Deletes the file or link `name`, never a folder.
    ///
    /// # Errors
    /// It is not there or could not be deleted.
    pub fn remove(&self, name: &str) -> io::Result<()> {
        let name = c_name(name.as_bytes())?;
        // SAFETY: the folder is open and the name ends with a zero byte.
        if unsafe { unlinkat(self.0.as_raw_fd(), name.as_ptr(), 0) } == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
    }
}

/// Whether [`Folder::folder`] found nothing that can be entered there: nothing, or a link or a file.
pub fn nothing_to_enter(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) || error.raw_os_error() == Some(ELOOP)
}

fn c_name(name: &[u8]) -> io::Result<CString> {
    CString::new(name).map_err(io::Error::from)
}

unsafe extern "C" {
    fn openat(folder: i32, name: *const c_char, flags: i32, ...) -> i32;
    // Not variadic, unlike `openat`: on Apple silicon the two are called differently.
    fn mkdirat(folder: i32, name: *const c_char, mode: u32) -> i32;
    fn renameat(from: i32, name: *const c_char, to: i32, new: *const c_char) -> i32;
    fn unlinkat(folder: i32, name: *const c_char, flags: i32) -> i32;
}

// This crate has no libc; the numbers are the systems' own.
const O_WRONLY: i32 = 1;
const O_RDWR: i32 = 2;
#[cfg(target_os = "macos")]
mod numbers {
    pub const O_NONBLOCK: i32 = 0x4;
    pub const O_NOFOLLOW: i32 = 0x100;
    pub const O_CREAT: i32 = 0x200;
    pub const O_EXCL: i32 = 0x800;
    pub const O_DIRECTORY: i32 = 0x10_0000;
    pub const O_CLOEXEC: i32 = 0x100_0000;
    pub const ELOOP: i32 = 62;
    /// What `open` answers for a socket (ENXIO, EOPNOTSUPP): no file.
    pub const NOT_OPENED: [i32; 2] = [6, 102];
}
#[cfg(not(target_os = "macos"))]
mod numbers {
    pub const O_CREAT: i32 = 0o100;
    pub const O_EXCL: i32 = 0o200;
    pub const O_NONBLOCK: i32 = 0o4000;
    #[cfg(target_arch = "aarch64")]
    pub const O_DIRECTORY: i32 = 0o4_0000;
    #[cfg(target_arch = "aarch64")]
    pub const O_NOFOLLOW: i32 = 0o10_0000;
    #[cfg(not(target_arch = "aarch64"))]
    pub const O_DIRECTORY: i32 = 0o20_0000;
    #[cfg(not(target_arch = "aarch64"))]
    pub const O_NOFOLLOW: i32 = 0o40_0000;
    pub const O_CLOEXEC: i32 = 0o200_0000;
    pub const ELOOP: i32 = 40;
    /// What `open` answers for a socket (ENXIO): no file.
    pub const NOT_OPENED: [i32; 1] = [6];
}
use numbers::*;
