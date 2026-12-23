//! What differs between Unix and Windows: flushing, access rights, links and reserved space.

use std::fs::{self, File, Metadata};
use std::io;
use std::path::Path;

#[cfg(unix)]
pub(crate) use unix::*;
#[cfg(windows)]
pub(crate) use windows::*;

/// Replace `path` with `new`. Returns only when the new name survives loss of power.
pub(crate) fn replace(new: &Path, path: &Path) -> io::Result<()> {
    rename(new, path)?;
    path.parent().map_or(Ok(()), sync_folder)
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::fs::{OpenOptions, Permissions};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

    pub(crate) fn rename(new: &Path, path: &Path) -> io::Result<()> {
        fs::rename(new, path)
    }

    pub(crate) fn sync_folder(path: &Path) -> io::Result<()> {
        File::open(path)?.sync_all()
    }

    pub(crate) fn flush(path: &Path) -> io::Result<()> {
        File::open(path)?.sync_all()
    }

    /// Options for a new file that nobody else can read before it gets its rights.
    pub(crate) fn private(options: &mut OpenOptions) -> &mut OpenOptions {
        options.mode(0o600)
    }

    pub(crate) fn open_not_followed(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
    }

    /// Mode, owner and group.
    pub(crate) fn access(_path: &Path, data: &Metadata) -> io::Result<String> {
        Ok(format!(
            "{:04o} {} {}",
            data.mode() & 0o7777,
            data.uid(),
            data.gid()
        ))
    }

    pub(crate) fn set_access(path: &Path, access: &str) -> io::Result<()> {
        let mut parts = access.split(' ');
        let mut number = |radix| {
            parts
                .next()
                .and_then(|part| u32::from_str_radix(part, radix).ok())
                .ok_or_else(|| io::Error::other("the saved access rights cannot be read"))
        };
        let (mode, owner, group) = (number(8)?, number(10)?, number(10)?);
        // The owner first: changing it clears the set-user-id bit.
        std::os::unix::fs::chown(path, Some(owner), Some(group))?;
        fs::set_permissions(path, Permissions::from_mode(mode))
    }

    /// Readable by everybody, for a file that is new.
    pub(crate) fn publish(path: &Path) -> io::Result<()> {
        fs::set_permissions(path, Permissions::from_mode(0o644))
    }

    /// A sealed copy has the mode of its source, without write access for others.
    pub(crate) fn seal(path: &Path, source: &Metadata) -> io::Result<()> {
        fs::set_permissions(path, Permissions::from_mode(source.mode() & 0o755))
    }

    pub(crate) fn link(to: &Path, path: &Path) -> io::Result<()> {
        std::os::unix::fs::symlink(to, path)
    }

    pub(crate) fn bytes_on_disk(data: &Metadata) -> u64 {
        data.blocks() * 512
    }

    /// Give the empty `file` `length` bytes that have blocks on disk, or fail.
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn allocate(file: &File, length: u64) -> io::Result<()> {
        let length = libc::off_t::try_from(length).map_err(io::Error::other)?;
        // SAFETY: `file` owns a live descriptor.
        match unsafe { libc::posix_fallocate(file.as_raw_fd(), 0, length) } {
            0 => Ok(()),
            code => Err(io::Error::from_raw_os_error(code)),
        }
    }

    /// Give the empty `file` `length` bytes that have blocks on disk, or fail. macOS has no
    /// `posix_fallocate`: `F_PREALLOCATE` takes the blocks (all or none) and leaves the size at zero.
    #[cfg(target_os = "macos")]
    pub(crate) fn allocate(file: &File, length: u64) -> io::Result<()> {
        let wanted = libc::off_t::try_from(length).map_err(io::Error::other)?;
        let mut store = libc::fstore_t {
            fst_flags: libc::F_ALLOCATEALL,
            fst_posmode: libc::F_PEOFPOSMODE,
            fst_offset: 0,
            fst_length: wanted,
            fst_bytesalloc: 0,
        };
        // SAFETY: `file` owns a live descriptor and `store` lives through the call.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_PREALLOCATE, &raw mut store) } == -1 {
            return Err(io::Error::last_os_error());
        }
        if store.fst_bytesalloc < wanted {
            return Err(io::ErrorKind::StorageFull.into());
        }
        file.set_len(length)
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::fs::OpenOptions;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::OpenOptionsExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW,
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, GetFileSecurityW,
        OWNER_SECURITY_INFORMATION, SetFileSecurityW,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_OPEN_REPARSE_POINT, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        MoveFileExW,
    };

    const RIGHTS: u32 =
        OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;

    fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
        text.encode_wide().chain([0]).collect()
    }

    fn done(result: i32) -> io::Result<()> {
        if result == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    pub(crate) fn rename(new: &Path, path: &Path) -> io::Result<()> {
        let (new, path) = (wide(new.as_os_str()), wide(path.as_os_str()));
        // SAFETY: both names end with a zero and live through the call.
        done(unsafe {
            MoveFileExW(
                new.as_ptr(),
                path.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        })
    }

    /// Windows has no flush for a folder: NTFS journals its names, and [`rename`] writes through.
    #[expect(clippy::unnecessary_wraps, reason = "the Unix version can fail")]
    pub(crate) fn sync_folder(_path: &Path) -> io::Result<()> {
        Ok(())
    }

    /// Only a handle that can write can flush.
    pub(crate) fn flush(path: &Path) -> io::Result<()> {
        OpenOptions::new().write(true).open(path)?.sync_all()
    }

    /// The state folder is closed to users, and a new file inherits that.
    pub(crate) fn private(options: &mut OpenOptions) -> &mut OpenOptions {
        options
    }

    pub(crate) fn open_not_followed(path: &Path) -> io::Result<File> {
        if fs::symlink_metadata(path)?.is_symlink() {
            return Err(io::Error::other("a link, not a file"));
        }
        OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    /// Owner, group and access list as text (SDDL).
    pub(crate) fn access(path: &Path, _data: &Metadata) -> io::Result<String> {
        let path = wide(path.as_os_str());
        let mut needed = 0;
        // SAFETY: the first call has no buffer and only asks for the size.
        unsafe { GetFileSecurityW(path.as_ptr(), RIGHTS, null_mut(), 0, &raw mut needed) };
        // Eight-byte words: a security descriptor has to be aligned.
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
        let descriptor = buffer.as_mut_ptr().cast();
        // SAFETY: `buffer` holds at least `needed` bytes.
        done(unsafe {
            GetFileSecurityW(path.as_ptr(), RIGHTS, descriptor, needed, &raw mut needed)
        })?;
        let (mut text, mut length) = (null_mut::<u16>(), 0);
        // SAFETY: `descriptor` was filled above; the call allocates `text`.
        done(unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                RIGHTS,
                &raw mut text,
                &raw mut length,
            )
        })?;
        // SAFETY: `text` holds `length` characters, the final zero included, and is freed once.
        let shown = unsafe {
            let shown = std::slice::from_raw_parts(text, length as usize).to_vec();
            LocalFree(text.cast());
            shown
        };
        let end = shown.iter().position(|unit| *unit == 0);
        std::ffi::OsString::from_wide(&shown[..end.unwrap_or(shown.len())])
            .into_string()
            .map_err(|_| io::Error::other("the access list is not text"))
    }

    pub(crate) fn set_access(path: &Path, access: &str) -> io::Result<()> {
        let (path, access) = (wide(path.as_os_str()), wide(access.as_ref()));
        let mut descriptor = null_mut();
        // SAFETY: `access` ends with a zero; the call allocates `descriptor`.
        done(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                access.as_ptr(),
                SDDL_REVISION_1,
                &raw mut descriptor,
                null::<u32>().cast_mut(),
            )
        })?;
        // SAFETY: `descriptor` was allocated above and is freed once.
        let set = unsafe { SetFileSecurityW(path.as_ptr(), RIGHTS, descriptor) };
        let result = done(set);
        // SAFETY: as above.
        unsafe { LocalFree(descriptor) };
        result
    }

    /// A new file has the rights of its folder.
    #[expect(clippy::unnecessary_wraps, reason = "the Unix version can fail")]
    pub(crate) fn publish(_path: &Path) -> io::Result<()> {
        Ok(())
    }

    /// A sealed copy has the rights of the generations folder, which is closed to users.
    #[expect(clippy::unnecessary_wraps, reason = "the Unix version can fail")]
    pub(crate) fn seal(_path: &Path, _source: &Metadata) -> io::Result<()> {
        Ok(())
    }

    pub(crate) fn link(_to: &Path, _path: &Path) -> io::Result<()> {
        Err(io::Error::other("a Windows release has no links"))
    }

    pub(crate) fn bytes_on_disk(data: &Metadata) -> u64 {
        data.len().next_multiple_of(4096)
    }

    /// A file that is not sparse gets its clusters with its size.
    pub(crate) fn allocate(file: &File, length: u64) -> io::Result<()> {
        file.set_len(length)
    }
}
