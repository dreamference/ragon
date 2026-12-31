//! The file operations of the undo store on Linux and macOS: every name is one component, looked up
//! in a directory that is held open, and no link is followed. `os_windows.rs` is its twin.
use std::borrow::Cow;
use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};

pub(crate) use rustix::fs::FileType;
use rustix::fs::{
    self as at, AtFlags, Dir, Mode, OFlags, Stat, fstat, mkdirat, openat, readlinkat, statat,
    symlinkat, unlinkat,
};

use super::{Stamp, UndoError, changed, unavailable_stage};

pub(crate) type Ino = u64;

/// The longest stored link target that is put back.
pub(super) const MAX_LINK: usize = libc::PATH_MAX as usize;

/// The link count of a directory without subdirectories.
pub(super) const EMPTY_DIR_LINKS: u64 = 2;

impl From<Stat> for Stamp {
    fn from(s: Stat) -> Self {
        Self {
            dev: s.st_dev as u64,
            ino: s.st_ino as u64,
            mode: s.st_mode as u32,
            links: s.st_nlink as u64,
            size: s.st_size as u64,
            changed: s.st_ctime as i64,
            nanos: s.st_ctime_nsec as i64,
            modified: s.st_mtime as i64,
            modified_nanos: s.st_mtime_nsec as i64,
        }
    }
}

/// The name of an entry from the bytes a [`super::RelPath`] keeps.
pub(crate) fn name(bytes: &[u8]) -> Cow<'_, OsStr> {
    Cow::Borrowed(OsStr::from_bytes(bytes))
}

/// The bytes a [`super::RelPath`] keeps of a name.
pub(crate) fn name_bytes(name: &OsStr) -> Cow<'_, [u8]> {
    Cow::Borrowed(name.as_bytes())
}

/// The bytes of a path below the desk folder, `/` between its names.
pub(crate) fn path_bytes(path: &Path) -> Cow<'_, [u8]> {
    name_bytes(path.as_os_str())
}

/// Whether a name can be used here. Any byte but `/` and NUL can, and both are checked for all.
pub(crate) fn valid_name(_: &[u8]) -> bool {
    true
}

pub(crate) fn canonicalize(path: &Path) -> io::Result<std::path::PathBuf> {
    std::fs::canonicalize(path)
}

#[cfg(target_os = "linux")]
fn linux_mount(dir: &File, name: &OsStr, flags: AtFlags) -> Result<u64, UndoError> {
    let mask = at::StatxFlags::MNT_ID;
    let st = at::statx(dir, name, flags, mask).map_err(io::Error::from)?;
    (st.stx_mask & mask.bits() != 0)
        .then_some(st.stx_mnt_id)
        .ok_or_else(super::mount_error)
}

pub(super) fn mount_id(file: &File) -> Result<u64, UndoError> {
    #[cfg(target_os = "linux")]
    return linux_mount(file, OsStr::new(""), AtFlags::EMPTY_PATH);
    #[cfg(target_vendor = "apple")]
    {
        let fsid = at::fstatfs(file).map_err(io::Error::from)?.f_fsid;
        // SAFETY: Darwin's fsid_t contains exactly two initialized 32-bit integers.
        Ok(unsafe { std::mem::transmute::<libc::fsid_t, u64>(fsid) })
    }
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    {
        let _ = file;
        Err(super::mount_error())
    }
}

pub(super) fn entry_mount(dir: &File, name: &OsStr) -> Result<u64, UndoError> {
    #[cfg(target_os = "linux")]
    return linux_mount(dir, name, AtFlags::SYMLINK_NOFOLLOW);
    #[cfg(target_vendor = "apple")]
    {
        // O_SYMLINK opens the link itself. O_EVTONLY avoids data access.
        // Both come from libc: rustix 1.1.4 (the launcher's lockfile) has no symlink open flag.
        let flags = OFlags::from_bits_retain((libc::O_EVTONLY | libc::O_SYMLINK) as _)
            | OFlags::NONBLOCK
            | OFlags::CLOEXEC;
        mount_id(&File::from(
            openat(dir, name, flags, Mode::empty()).map_err(io::Error::from)?,
        ))
    }
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    {
        let _ = (dir, name);
        Err(super::mount_error())
    }
}

pub(super) fn directory(parent: &File, name: &OsStr) -> io::Result<File> {
    Ok(openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into())
}

pub(super) fn open_root(path: &Path) -> Result<File, UndoError> {
    let mut dir = File::open("/")?;
    for component in path.components() {
        match component {
            Component::RootDir => (),
            Component::Normal(name) => dir = directory(&dir, name)?,
            _ => return Err(changed()),
        }
    }
    Ok(dir)
}

pub(super) fn stat(file: &File) -> io::Result<Stamp> {
    Ok(fstat(file)?.into())
}

/// What `name` is, a link itself and not what it leads to.
pub(super) fn stat_at(dir: &File, name: &OsStr) -> io::Result<Stamp> {
    Ok(statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?.into())
}

/// The names in a directory, without `.` and `..`.
pub(super) fn names(dir: &File) -> io::Result<Vec<Vec<u8>>> {
    let mut found = Vec::new();
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        let bytes = entry.file_name().to_bytes();
        if !matches!(bytes, b"." | b"..") {
            found.push(bytes.to_vec());
        }
    }
    Ok(found)
}

/// Opens a file to read it, never a link.
pub(super) fn open_file(dir: &File, name: &OsStr) -> io::Result<File> {
    Ok(openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )?
    .into())
}

/// Makes a file that nothing had, for this user alone, open to write.
pub(super) fn create_file(dir: &File, name: &OsStr) -> io::Result<File> {
    Ok(openat(
        dir,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?
    .into())
}

// Named streams are a thing of Windows: no folder or link has one here. What a file has of the kind
// is its extended attributes.

pub(super) fn streams(_: &File) -> io::Result<Vec<(Vec<u8>, u64)>> {
    Ok(Vec::new())
}

pub(super) fn streams_at(_: &File, _: &OsStr) -> io::Result<Vec<(Vec<u8>, u64)>> {
    Ok(Vec::new())
}

/// Whether an extended attribute is the user's data, to be stored and put back. On Linux the other
/// name spaces hold rights (ACLs, capabilities, labels), which a restored file must not be given from a
/// store. macOS writes the two left out here itself.
#[cfg(any(target_os = "linux", target_vendor = "apple"))]
fn is_kept_attribute(name: &[u8]) -> bool {
    if cfg!(target_os = "linux") {
        name.starts_with(b"user.")
    } else {
        name != b"com.apple.provenance" && name != b"com.apple.macl"
    }
}

/// Reads a whole list or value, in a larger buffer until there is room to spare: a full buffer may
/// be a part of it (macOS reads a resource fork in parts). `None` for one longer than `max`.
#[cfg(any(target_os = "linux", target_vendor = "apple"))]
fn whole(max: u64, read: impl Fn(&mut [u8]) -> rustix::io::Result<usize>) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = vec![0; 1024];
    loop {
        match read(&mut bytes) {
            Ok(length) if length < bytes.len() => {
                bytes.truncate(length);
                return Ok((length as u64 <= max).then_some(bytes));
            }
            Ok(_) | Err(rustix::io::Errno::RANGE) if bytes.len() as u64 > max => return Ok(None),
            Ok(_) | Err(rustix::io::Errno::RANGE) => bytes.resize(bytes.len() * 2, 0),
            Err(err) => return Err(err.into()),
        }
    }
}

/// The extended attributes of a file that are stored, with the length of each, and whether one of
/// them could not be read. A value longer than `max` counts as one byte more than that, and is not
/// read on: its file is too large to store.
#[cfg(any(target_os = "linux", target_vendor = "apple"))]
pub(super) fn file_streams(file: &File, max: u64) -> io::Result<(Vec<(Vec<u8>, u64)>, bool)> {
    // Linux ends a list at 64 KiB, macOS soon after.
    let names = match whole(1 << 20, |bytes| at::flistxattr(file, bytes)) {
        Ok(names) => names.ok_or_else(|| io::Error::from(io::ErrorKind::FileTooLarge))?,
        // A volume without extended attributes has none to lose.
        Err(err) if err.raw_os_error() == Some(libc::ENOTSUP) => return Ok((Vec::new(), false)),
        Err(err) => return Err(err),
    };
    let (mut found, mut unread) = (Vec::new(), false);
    for name in names.split(|b| *b == 0).filter(|name| !name.is_empty() && is_kept_attribute(name)) {
        match whole(max, |bytes| at::fgetxattr(file, name, bytes)) {
            Ok(value) => {
                let length = value.map_or(max.saturating_add(1), |value| value.len() as u64);
                found.push((name.to_vec(), length));
            }
            Err(_) => unread = true,
        }
    }
    found.sort();
    Ok((found, unread))
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
pub(super) fn open_stream(file: &File, name: &[u8], size: u64) -> io::Result<io::Cursor<Vec<u8>>> {
    // One that grew since it was listed is found by the listing that follows.
    let value = whole(size, |bytes| at::fgetxattr(file, name, bytes))?;
    Ok(io::Cursor::new(value.unwrap_or_default()))
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
pub(super) fn set_attribute(file: &File, name: &[u8], value: &[u8]) -> io::Result<()> {
    // A store that was changed gets no right onto a file through this.
    if !is_kept_attribute(name) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(at::fsetxattr(file, name, value, at::XattrFlags::empty())?)
}

#[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
pub(super) fn file_streams(_: &File, _: u64) -> io::Result<(Vec<(Vec<u8>, u64)>, bool)> {
    Ok((Vec::new(), false))
}

#[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
pub(super) fn open_stream(_: &File, _: &[u8], _: u64) -> io::Result<File> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
pub(super) fn set_attribute(_: &File, _: &[u8], _: &[u8]) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Makes a directory that nothing had, for this user alone.
pub(super) fn make_private_dir(dir: &File, name: &OsStr) -> io::Result<()> {
    Ok(mkdirat(dir, name, Mode::RWXU)?)
}

/// What the store keeps of a link.
pub(super) fn read_link(dir: &File, name: &OsStr) -> io::Result<Vec<u8>> {
    Ok(readlinkat(dir, name, Vec::new())?.into_bytes())
}

/// Makes the link the store kept as `kept`.
pub(super) fn make_link(dir: &File, name: &OsStr, kept: &[u8]) -> io::Result<()> {
    Ok(symlinkat(OsStr::from_bytes(kept), dir, name)?)
}

/// Removes a file or a link.
pub(super) fn unlink(dir: &File, name: &OsStr) -> io::Result<()> {
    Ok(unlinkat(dir, name, AtFlags::empty())?)
}

/// Removes one of several names of a file and says what the file is then.
pub(super) fn unlink_shared(dir: &File, name: &OsStr, _: Stamp) -> io::Result<Stamp> {
    let file = open_file(dir, name)?;
    unlink(dir, name)?;
    stat(&file)
}

pub(super) fn remove_dir(dir: &File, name: &OsStr) -> io::Result<()> {
    Ok(unlinkat(dir, name, AtFlags::REMOVEDIR)?)
}

/// Moves an entry to a name that nothing has.
pub(super) fn move_exclusive(
    from: &File,
    old: &OsStr,
    to: &File,
    new: &OsStr,
) -> Result<(), UndoError> {
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    {
        at::renameat_with(from, old, to, new, at::RenameFlags::NOREPLACE)
            .map_err(io::Error::from)?;
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    {
        let _ = (from, old, to, new);
        Err(UndoError::UnsafeFolder(
            "exclusive undo moves are unavailable".into(),
        ))
    }
}

pub(super) fn set_mode(file: &File, mode: u32) -> io::Result<()> {
    Ok(at::fchmod(file, Mode::from_raw_mode(mode as _))?)
}

pub(super) fn sync_dir(dir: &File) -> io::Result<()> {
    dir.sync_all()
}

/// Whether [`check_movable`] has a question about entries of this kind.
pub(super) fn asks_before_move(kind: FileType) -> bool {
    kind == FileType::Directory
}

/// A cross-parent directory move may require write access to change "..".
pub(super) fn check_movable(parent: &File, name: &OsStr) -> io::Result<()> {
    let dir = directory(parent, name)?;
    Ok(at::accessat(
        &dir,
        ".",
        at::Access::WRITE_OK,
        AtFlags::EACCESS,
    )?)
}

/// The mode a file is stored with.
pub(super) fn stored_mode(stamp: Stamp, _: &File, _: &File, _: bool) -> io::Result<&'static str> {
    Ok(if stamp.mode & 0o100 != 0 {
        "100755"
    } else {
        "100644"
    })
}

/// Whether a directory has only the rights of the folder above it: a question of Windows.
pub(super) fn has_folder_rights(_: &File, _: &File) -> io::Result<bool> {
    Ok(true)
}

/// A file made here has its mode for that.
pub(super) fn set_private(_: &File) -> io::Result<()> {
    Ok(())
}

/// Here a new file or directory stays its owner's alone.
pub(super) fn take_folder_rights(_: &File, _: &OsStr, _: Stamp) -> io::Result<()> {
    Ok(())
}

// Darwin ACLs can grant write/delete-child independently of the Unix mode bits.
// Require an absent or empty ACL on the stage and its enclosing namespace.
#[cfg(target_vendor = "apple")]
fn require_mode_only(dir: &File) -> Result<(), UndoError> {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn acl_get_fd(fd: libc::c_int) -> *mut libc::c_void;
        fn acl_get_entry(
            acl: *mut libc::c_void,
            index: libc::c_int,
            entry: *mut *mut libc::c_void,
        ) -> libc::c_int;
        fn acl_free(acl: *mut libc::c_void) -> libc::c_int;
    }
    // SAFETY: the File owns the fd. A non-null acl_get_fd result belongs to the caller.
    let acl = unsafe { acl_get_fd(dir.as_raw_fd()) };
    if acl.is_null() && io::Error::last_os_error().raw_os_error() == Some(libc::ENOENT) {
        return Ok(());
    }
    if !acl.is_null() {
        let mut first = std::ptr::null_mut();
        // Darwin returns EINVAL when index zero is past the end of a valid, empty ACL.
        let empty = unsafe { acl_get_entry(acl, 0, &mut first) } == -1
            && io::Error::last_os_error().raw_os_error() == Some(libc::EINVAL);
        unsafe { acl_free(acl) };
        if empty {
            return Ok(());
        }
    }
    Err(unavailable_stage())
}

/// The directory that gets the stage is this user's, and nobody else can write in it.
pub(super) fn verify_stage_parent(parent: &File) -> Result<(), UndoError> {
    #[cfg(target_vendor = "apple")]
    require_mode_only(parent)?;
    let st = fstat(parent).map_err(io::Error::from)?;
    // SAFETY: geteuid has no preconditions.
    if st.st_uid != unsafe { libc::geteuid() } || st.st_mode & 0o022 != 0 {
        return Err(unavailable_stage());
    }
    Ok(())
}

/// The stage is this user's. Its mode is in its [`Stamp`], which the caller compares.
pub(super) fn verify_stage(dir: &File) -> Result<(), UndoError> {
    #[cfg(target_vendor = "apple")]
    require_mode_only(dir)?;
    // SAFETY: geteuid has no preconditions.
    if fstat(dir).map_err(io::Error::from)?.st_uid != unsafe { libc::geteuid() } {
        return Err(unavailable_stage());
    }
    Ok(())
}
