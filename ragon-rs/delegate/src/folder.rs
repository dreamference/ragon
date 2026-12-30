//! A folder held open, and what stands in it.
//!
//! A path that was checked and is looked up again may lead elsewhere the second time. A [`Folder`]
//! is looked up once: every call names one entry of the folder that is open, follows no link, and
//! replaces nothing. Unix has the `…at` calls for it; Windows opens relative to a handle, and while
//! the handle is open the folder can be neither moved nor removed.

use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::path::Path;

/// What an entry of a folder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File,
    /// On Windows a junction too.
    Link,
    /// A pipe, a device, a socket.
    Other,
}

/// Which folder it is, however it is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Id(u64, u64);

#[derive(Debug)]
pub struct Folder(File);

/// `name` when it is the name of one entry: no path, not the folder itself or the one above.
fn single(name: &str) -> Result<&str> {
    let of_a_path = |c: char| c == '/' || c == '\0' || cfg!(windows) && matches!(c, '\\' | ':');
    if matches!(name, "" | "." | "..") || name.contains(of_a_path) {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "not the name of an entry",
        ));
    }
    Ok(name)
}

fn kind_of(meta: &std::fs::Metadata) -> Kind {
    let kind = meta.file_type();
    if kind.is_symlink() {
        Kind::Link
    } else if kind.is_dir() {
        Kind::Folder
    } else if kind.is_file() {
        Kind::File
    } else {
        Kind::Other
    }
}

/// Which folder stands at `path`; links are followed.
pub fn id_of(path: &Path) -> Result<Id> {
    system::id_of(path)
}

/// `None` for an entry that is not there. Any other failure stays one.
fn there<T>(found: Result<T>) -> Result<Option<T>> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

impl Folder {
    /// The folder at `path`, which is no link itself.
    pub fn open(path: &Path) -> Result<Self> {
        let file = system::open(path)?;
        if kind_of(&file.metadata()?) != Kind::Folder {
            return Err(Error::new(ErrorKind::NotADirectory, "not a folder"));
        }
        Ok(Self(file))
    }

    pub fn again(&self) -> Result<Self> {
        self.0.try_clone().map(Self)
    }

    pub fn meta(&self) -> Result<std::fs::Metadata> {
        self.0.metadata()
    }

    /// The folder that holds the entry `path` (names joined by `/`) names below this one, and that
    /// entry's own name. `None` when a folder on the way is not there or is a file, so that nothing
    /// stands at `path`. A link on the way is an error.
    pub fn above<'a>(&self, path: &'a str) -> Result<Option<(Self, &'a str)>> {
        let (way, name) = path.rsplit_once('/').unwrap_or(("", path));
        let mut at = self.again()?;
        for part in way.split('/').filter(|part| !part.is_empty()) {
            at = match at.kind(part)? {
                None | Some(Kind::File | Kind::Other) => return Ok(None),
                Some(Kind::Link) => {
                    let why = format!("{part} is a link, not a folder");
                    return Err(Error::other(why));
                }
                Some(Kind::Folder) => at.folder(part)?,
            };
        }
        Ok(Some((at, name)))
    }
}

/// Lets a test stand for a file system that cannot move without replacing.
#[cfg(test)]
pub(crate) mod refused {
    thread_local! {
        pub static RENAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    pub fn rename() -> std::io::Result<()> {
        if RENAME.get() {
            return Err(std::io::ErrorKind::Unsupported.into());
        }
        Ok(())
    }
}

#[cfg(unix)]
mod system {
    use std::ffi::{CStr, CString};
    use std::fs::{File, Permissions};
    use std::io::{Error, Result};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::path::{Path, PathBuf};

    use super::{Folder, Id, Kind, single, there};

    const FOLDER: i32 = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

    pub fn open(path: &Path) -> Result<File> {
        let mut how = File::options();
        how.read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW);
        how.open(path)
    }

    pub fn id_of(path: &Path) -> Result<Id> {
        let meta = std::fs::metadata(path)?;
        Ok(Id(meta.dev(), meta.ino()))
    }

    fn done(answer: i32) -> Result<i32> {
        if answer < 0 {
            Err(Error::last_os_error())
        } else {
            Ok(answer)
        }
    }

    fn text(name: &str) -> Result<CString> {
        Ok(CString::new(single(name)?)?)
    }

    impl Folder {
        fn fd(&self) -> i32 {
            self.0.as_raw_fd()
        }

        pub fn id(&self) -> Result<Id> {
            let meta = self.0.metadata()?;
            Ok(Id(meta.dev(), meta.ino()))
        }

        fn openat(&self, name: &CStr, flags: i32) -> Result<File> {
            // SAFETY: the folder is open, `name` ends in a zero, and the new descriptor has one owner.
            unsafe {
                let mode: libc::c_uint = 0o666;
                let fd = done(libc::openat(self.fd(), name.as_ptr(), flags, mode))?;
                Ok(File::from_raw_fd(fd))
            }
        }

        fn stat(&self, name: &str) -> Result<Option<libc::stat>> {
            let name = text(name)?;
            // SAFETY: a plain structure the system fills.
            let mut found: libc::stat = unsafe { std::mem::zeroed() };
            let how = libc::AT_SYMLINK_NOFOLLOW;
            // SAFETY: as above, and as in `openat`.
            let got = unsafe { libc::fstatat(self.fd(), name.as_ptr(), &mut found, how) };
            there(done(got).map(|_| found))
        }

        pub fn kind(&self, name: &str) -> Result<Option<Kind>> {
            Ok(self.stat(name)?.map(|s| match s.st_mode & libc::S_IFMT {
                libc::S_IFDIR => Kind::Folder,
                libc::S_IFREG => Kind::File,
                libc::S_IFLNK => Kind::Link,
                _ => Kind::Other,
            }))
        }

        pub fn folder(&self, name: &str) -> Result<Folder> {
            self.openat(&text(name)?, FOLDER).map(Folder)
        }

        /// The file `name`, to read. Never waits for a pipe's other end.
        pub fn file(&self, name: &str) -> Result<File> {
            let how = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
            self.openat(&text(name)?, how)
        }

        /// Makes the folder `name`, which nothing had; `own` when no other user may look in.
        pub fn make_folder(&self, name: &str, own: bool) -> Result<Folder> {
            let mode = if own { 0o700 } else { 0o777 };
            // SAFETY: as in `openat`.
            done(unsafe { libc::mkdirat(self.fd(), text(name)?.as_ptr(), mode) })?;
            self.folder(name)
        }

        /// Makes the folder `name`, which nothing had, for this account alone. Whether it became so
        /// [`Folder::is_private`] says.
        pub fn make_private(&self, name: &str) -> Result<Folder> {
            self.make_folder(name, true)
        }

        /// An error unless this account alone may use this folder. A file system may keep other
        /// rights than it was told, and macOS has lists a new folder takes from the one above.
        pub fn is_private(&self) -> Result<()> {
            let meta = self.0.metadata()?;
            // SAFETY: a plain system call.
            let me = unsafe { libc::geteuid() };
            let open = meta.permissions().mode() & 0o077 != 0;
            #[cfg(target_os = "macos")]
            let open = open || self.has_list()?;
            if meta.uid() != me || open {
                return Err(Error::other("others may use it"));
            }
            Ok(())
        }

        /// Whether it has an access list beside its mode.
        #[cfg(target_os = "macos")]
        fn has_list(&self) -> Result<bool> {
            unsafe extern "C" {
                fn acl_get_fd_np(fd: i32, kind: i32) -> *mut libc::c_void;
                fn acl_free(list: *mut libc::c_void) -> i32;
            }
            const ACL_TYPE_EXTENDED: i32 = 0x100;
            // SAFETY: the folder is open; the list is given back once.
            unsafe {
                let list = acl_get_fd_np(self.fd(), ACL_TYPE_EXTENDED);
                if list.is_null() {
                    let e = Error::last_os_error();
                    // None, or a file system that knows none.
                    let none = matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ENOTSUP));
                    return if none { Ok(false) } else { Err(e) };
                }
                acl_free(list);
                Ok(true)
            }
        }

        /// Keeps others from writing the entry `name` while the answer lives, where the system can.
        pub fn hold(&self, _name: &str) -> Result<Option<File>> {
            Ok(None)
        }

        /// Makes the file `name`, which nothing had, to write.
        pub fn make_file(&self, name: &str) -> Result<File> {
            let how = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW;
            self.openat(&text(name)?, how | libc::O_CLOEXEC)
        }

        /// Makes the link `name`, which nothing had.
        pub fn make_link(&self, name: &str, to: &Path, _folder: bool) -> Result<()> {
            let to = CString::new(to.as_os_str().as_bytes())?;
            // SAFETY: as in `openat`.
            done(unsafe { libc::symlinkat(to.as_ptr(), self.fd(), text(name)?.as_ptr()) })?;
            Ok(())
        }

        pub fn read_link(&self, name: &str) -> Result<PathBuf> {
            let name = text(name)?;
            let mut to = vec![0u8; 64 * 1024];
            // SAFETY: as in `openat`; the buffer is as long as said.
            let n = unsafe {
                libc::readlinkat(self.fd(), name.as_ptr(), to.as_mut_ptr().cast(), to.len())
            };
            let n = usize::try_from(n).map_err(|_| Error::last_os_error())?;
            if n == to.len() {
                return Err(Error::other("the target of the link is too long"));
            }
            to.truncate(n);
            Ok(PathBuf::from(std::ffi::OsString::from_vec(to)))
        }

        /// Moves the entry `name` to `folder`, where nothing is called `to` yet. What the file system
        /// cannot do in one step without replacing is an error.
        pub fn rename(&self, name: &str, folder: &Folder, to: &str) -> Result<()> {
            #[cfg(test)]
            super::refused::rename()?;
            let (name, to) = (text(name)?, text(to)?);
            let (from, name, into, to) = (self.fd(), name.as_ptr(), folder.fd(), to.as_ptr());
            // SAFETY: both folders are open and both names end in a zero.
            #[cfg(target_os = "linux")]
            let moved = unsafe {
                let how = libc::RENAME_NOREPLACE;
                libc::syscall(libc::SYS_renameat2, from, name, into, to, how)
            };
            // SAFETY: as above.
            #[cfg(target_os = "macos")]
            let moved = unsafe { libc::renameatx_np(from, name, into, to, libc::RENAME_EXCL) };
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            let moved = {
                let _ = (from, name, into, to);
                return Err(Error::from(std::io::ErrorKind::Unsupported));
            };
            done(moved as i32).map(|_| ())
        }

        /// Removes the file or link `name`.
        pub fn remove(&self, name: &str) -> Result<()> {
            // SAFETY: as in `openat`.
            done(unsafe { libc::unlinkat(self.fd(), text(name)?.as_ptr(), 0) }).map(|_| ())
        }

        /// Removes the folder `name` if it is empty; `false` when it is not.
        pub fn remove_folder(&self, name: &str) -> Result<bool> {
            let name = text(name)?;
            // SAFETY: as in `openat`.
            match done(unsafe { libc::unlinkat(self.fd(), name.as_ptr(), libc::AT_REMOVEDIR) }) {
                Ok(_) => Ok(true),
                Err(e) if matches!(e.raw_os_error(), Some(libc::ENOTEMPTY | libc::EEXIST)) => {
                    Ok(false)
                }
                Err(e) => Err(e),
            }
        }

        /// Gives this folder the rights `like` had.
        pub fn allow(&self, like: Permissions) -> Result<()> {
            self.0.set_permissions(like)
        }

        /// An error unless this folder is this user's own and not every user's to write.
        pub fn is_own(&self) -> Result<()> {
            let meta = self.0.metadata()?;
            // SAFETY: a plain system call.
            let me = unsafe { libc::geteuid() };
            if meta.uid() != me && meta.uid() != 0 {
                return Err(Error::other("it belongs to another user"));
            }
            if meta.permissions().mode() & 0o002 != 0 {
                return Err(Error::other("every user may write in it"));
            }
            Ok(())
        }
    }
}

#[cfg(windows)]
mod system {
    use std::ffi::c_void;
    use std::fs::{File, Permissions};
    use std::hash::{BuildHasher, RandomState};
    use std::io::{Error, Result};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::path::{Component, Path, PathBuf};
    use std::ptr::{null, null_mut};

    use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
    use windows_sys::Wdk::Storage::FileSystem::{
        FILE_CREATE, FILE_DELETE_ON_CLOSE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
        FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile, NtSetInformationFile,
    };
    use windows_sys::Win32::Foundation::{
        GENERIC_ALL, GENERIC_WRITE, HANDLE, LUID, LocalFree, PSID, RtlNtStatusToDosError,
        STATUS_DIRECTORY_NOT_EMPTY, UNICODE_STRING,
    };
    use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_REVISION, AddAccessAllowedAceEx,
        AdjustTokenPrivileges, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
        GetSecurityDescriptorControl, GetTokenInformation, ImpersonateSelf, InitializeAcl,
        InitializeSecurityDescriptor, IsWellKnownSid, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
        OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION, RevertToSelf, SE_CREATE_SYMBOLIC_LINK_NAME,
        SE_DACL_PROTECTED, SE_PRIVILEGE_ENABLED, SECURITY_DESCRIPTOR, SecurityImpersonation,
        SetSecurityDescriptorControl, SetSecurityDescriptorDacl, SetSecurityDescriptorOwner,
        TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER, TokenUser,
        WinAnonymousSid, WinAuthenticatedUserSid, WinBuiltinAdministratorsSid, WinBuiltinGuestsSid,
        WinBuiltinUsersSid, WinInteractiveSid, WinLocalSystemSid, WinWorldSid,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_ALL_ACCESS,
        FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FILE_WRITE_ATTRIBUTES,
        GetFileInformationByHandle, MAXIMUM_REPARSE_DATA_BUFFER_SIZE, READ_CONTROL, SYNCHRONIZE,
        WRITE_DAC, WRITE_OWNER,
    };
    use windows_sys::Win32::System::IO::{DeviceIoControl, IO_STATUS_BLOCK};
    use windows_sys::Win32::System::Ioctl::{FSCTL_GET_REPARSE_POINT, FSCTL_SET_REPARSE_POINT};
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken,
    };

    use super::{Folder, Id, Kind, kind_of, single, there};

    /// Rename, hard link and disposition classes of `FILE_INFORMATION_CLASS`.
    const RENAME: i32 = 10;
    const LINK: i32 = 11;
    const DISPOSITION: i32 = 13;
    /// `OBJ_CASE_INSENSITIVE`: names are compared as every program here compares them.
    const ANY_CASE: u32 = 0x40;
    const NORMAL: u32 = 0x80;

    const FOLDER: u32 = FILE_LIST_DIRECTORY
        | FILE_TRAVERSE
        | FILE_ADD_FILE
        | FILE_ADD_SUBDIRECTORY
        | FILE_READ_ATTRIBUTES
        | FILE_WRITE_ATTRIBUTES
        | READ_CONTROL
        | SYNCHRONIZE;
    /// Without the right to delete: while a folder is open it stays where it is.
    const STAYS: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
    const ANY: u32 = STAYS | FILE_SHARE_DELETE;

    pub fn open(path: &Path) -> Result<File> {
        use std::os::windows::fs::OpenOptionsExt;
        File::options()
            .access_mode(FOLDER)
            .share_mode(STAYS)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    pub fn id_of(path: &Path) -> Result<Id> {
        use std::os::windows::fs::OpenOptionsExt;
        File::options()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .and_then(|folder| Folder(folder).id())
    }

    fn done(status: i32) -> Result<()> {
        if status >= 0 {
            return Ok(());
        }
        // SAFETY: a plain conversion of a number.
        let code = unsafe { RtlNtStatusToDosError(status) };
        Err(Error::from_raw_os_error(code as i32))
    }

    fn wide(name: &str) -> Result<Vec<u16>> {
        Ok(single(name)?.encode_utf16().collect())
    }

    impl Folder {
        fn handle(&self) -> HANDLE {
            self.0.as_raw_handle() as HANDLE
        }

        pub fn id(&self) -> Result<Id> {
            // SAFETY: a plain structure the system fills.
            let mut found: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: the handle is open.
            if unsafe { GetFileInformationByHandle(self.handle(), &mut found) } == 0 {
                return Err(Error::last_os_error());
            }
            let number = u64::from(found.nFileIndexHigh) << 32 | u64::from(found.nFileIndexLow);
            Ok(Id(u64::from(found.dwVolumeSerialNumber), number))
        }

        /// Opens the entry `name` of this folder, never what it links to.
        fn entry(&self, name: &str, access: u32, share: u32, make: u32, how: u32) -> Result<File> {
            self.entry_with(name, access, share, make, how, null())
        }

        /// As [`Folder::entry`]; what it makes has the owner and the access list `rights`.
        fn entry_with(
            &self,
            name: &str,
            access: u32,
            share: u32,
            make: u32,
            how: u32,
            rights: *const SECURITY_DESCRIPTOR,
        ) -> Result<File> {
            let mut name = wide(name)?;
            let bytes = u16::try_from(name.len() * 2)
                .map_err(|_| Error::from(std::io::ErrorKind::InvalidFilename))?;
            let name = UNICODE_STRING {
                Length: bytes,
                MaximumLength: bytes,
                Buffer: name.as_mut_ptr(),
            };
            let what = OBJECT_ATTRIBUTES {
                Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
                RootDirectory: self.handle(),
                ObjectName: &name,
                Attributes: ANY_CASE,
                SecurityDescriptor: rights.cast(),
                SecurityQualityOfService: null(),
            };
            let how = how | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
            let mut handle: HANDLE = 0;
            // SAFETY: a plain structure the system fills.
            let mut answer: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
            // SAFETY: everything pointed to lives until the call is back; the new handle has one owner.
            unsafe {
                done(NtCreateFile(
                    &mut handle,
                    access | SYNCHRONIZE,
                    &what,
                    &mut answer,
                    null(),
                    NORMAL,
                    share,
                    make,
                    how,
                    null(),
                    0,
                ))?;
                Ok(File::from_raw_handle(handle as *mut c_void))
            }
        }

        pub fn kind(&self, name: &str) -> Result<Option<Kind>> {
            match there(self.entry(name, FILE_READ_ATTRIBUTES, ANY, FILE_OPEN, 0))? {
                Some(entry) => Ok(Some(kind_of(&entry.metadata()?))),
                None => Ok(None),
            }
        }

        pub fn folder(&self, name: &str) -> Result<Folder> {
            let folder = self.entry(name, FOLDER, STAYS, FILE_OPEN, FILE_DIRECTORY_FILE)?;
            if kind_of(&folder.metadata()?) != Kind::Folder {
                return Err(Error::other("a link, not a folder"));
            }
            Ok(Folder(folder))
        }

        /// The file `name`, to read.
        pub fn file(&self, name: &str) -> Result<File> {
            let how = FILE_NON_DIRECTORY_FILE;
            self.entry(name, FILE_GENERIC_READ, ANY, FILE_OPEN, how)
        }

        /// Makes the folder `name`, which nothing had. Its rights come from this folder, also when it
        /// is to be `_own`: what no other user may look in is made by [`Folder::make_private`].
        pub fn make_folder(&self, name: &str, _own: bool) -> Result<Folder> {
            self.entry(name, FOLDER, STAYS, FILE_CREATE, FILE_DIRECTORY_FILE)
                .map(Folder)
        }

        /// Makes the folder `name`, which nothing had, for this account alone: with an access list
        /// of its own, which takes nothing from the folder above. Whether it became so
        /// [`Folder::is_private`] says.
        pub fn make_private(&self, name: &str) -> Result<Folder> {
            const REVISION: u32 = 1;
            let me = Me::now()?;
            let mut list = [0u64; 64];
            let size = size_of_val(&list) as u32;
            let list = list.as_mut_ptr().cast::<ACL>();
            // SAFETY: plain structures the system fills. The list, the account and the descriptor
            // that names them live until the folder is made.
            unsafe {
                let mut rights: SECURITY_DESCRIPTOR = std::mem::zeroed();
                let to = (&raw mut rights).cast();
                let below = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;
                let only = SE_DACL_PROTECTED;
                if InitializeAcl(list, size, ACL_REVISION) == 0
                    || AddAccessAllowedAceEx(list, ACL_REVISION, below, FILE_ALL_ACCESS, me.sid())
                        == 0
                    || InitializeSecurityDescriptor(to, REVISION) == 0
                    || SetSecurityDescriptorOwner(to, me.sid(), 0) == 0
                    || SetSecurityDescriptorDacl(to, 1, list, 0) == 0
                    || SetSecurityDescriptorControl(to, only, only) == 0
                {
                    return Err(Error::last_os_error());
                }
                let how = FILE_DIRECTORY_FILE;
                self.entry_with(name, FOLDER, STAYS, FILE_CREATE, how, &rights)
                    .map(Folder)
            }
        }

        /// An error unless this account owns this folder and its list names no other, with nothing
        /// taken from the folder above.
        pub fn is_private(&self) -> Result<()> {
            let open = || Error::other("others may use it");
            let access = Access::of(&self.0)?;
            let me = Me::now()?;
            let (mut control, mut revision) = (0, 0);
            // SAFETY: the descriptor is valid while `access` lives.
            if unsafe { GetSecurityDescriptorControl(access.all.0, &mut control, &mut revision) }
                == 0
            {
                return Err(Error::last_os_error());
            }
            if !me.is(access.owner) || control & SE_DACL_PROTECTED == 0 {
                return Err(open());
            }
            let entries = access.entries()?.ok_or_else(open)?;
            let mine = |&(kind, mask, who): &(u8, u32, PSID)| {
                kind == ALLOWS && mask == FILE_ALL_ACCESS && me.is(who)
            };
            if entries.len() == 1 && entries.iter().all(mine) {
                Ok(())
            } else {
                Err(open())
            }
        }

        /// Keeps others from writing, moving or removing the entry `name` while the answer lives; an
        /// error when one has it open for that. The folder alone does not: Windows lets an account
        /// open a file by its full path past a folder that is closed to it.
        pub fn hold(&self, name: &str) -> Result<Option<File>> {
            self.entry(name, FILE_GENERIC_READ, FILE_SHARE_READ, FILE_OPEN, 0)
                .map(Some)
        }

        /// Makes the file `name`, which nothing had, to write. Nobody else opens it until it is
        /// closed.
        pub fn make_file(&self, name: &str) -> Result<File> {
            let access = FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES | DELETE;
            self.entry(name, access, 0, FILE_CREATE, FILE_NON_DIRECTORY_FILE)
        }

        /// Gives a completed file its final name without replacing an existing entry.
        /// The temporary name inherits this folder's ACL and disappears on handle close,
        /// including when the writer is terminated. Both names refer to the same file.
        pub fn publish_file(
            &self,
            name: &str,
            fill: impl FnOnce(&mut File) -> Result<()>,
        ) -> Result<()> {
            // An 8.3 name has no separate short alias. The numeric extension differs from
            // the destination even on a case-insensitive filesystem.
            let extension = if name.ends_with(".0") { 1 } else { 0 };
            let random = RandomState::new().hash_one(0) as u32;
            let temporary = format!("{random:08X}.{extension}");
            let access = FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES | DELETE;
            let mut file = self.entry(
                &temporary,
                access,
                0,
                FILE_CREATE,
                FILE_NON_DIRECTORY_FILE | FILE_DELETE_ON_CLOSE,
            )?;
            fill(&mut file)?;
            self.name_entry(&file, LINK, name)
        }

        /// Removes the open file or link `made`, wherever it is.
        pub fn unmake(&self, made: &File) -> Result<()> {
            self.set(made, DISPOSITION, (&raw const REMOVED).cast(), 1)
        }

        /// Makes the link `name`, which nothing had, with the target `to`, a path from its folder;
        /// `folder` when it leads to one (Windows has two kinds).
        pub fn make_link(&self, name: &str, to: &Path, folder: bool) -> Result<()> {
            let data = link_data(to)?;
            let _right = LinkRight::take()?;
            let how = if folder {
                FILE_DIRECTORY_FILE
            } else {
                FILE_NON_DIRECTORY_FILE
            };
            let access = FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | DELETE;
            let link = self.entry(name, access, 0, FILE_CREATE, how)?;
            let mut got = 0u32;
            // SAFETY: the handle is open and the buffer as long as said.
            let made = unsafe {
                DeviceIoControl(
                    link.as_raw_handle() as HANDLE,
                    FSCTL_SET_REPARSE_POINT,
                    data.as_ptr().cast(),
                    data.len() as u32,
                    null_mut(),
                    0,
                    &mut got,
                    null_mut(),
                )
            };
            if made == 0 {
                let e = Error::last_os_error();
                self.unmake(&link)?;
                return Err(e);
            }
            Ok(())
        }

        pub fn read_link(&self, name: &str) -> Result<PathBuf> {
            let link = self.entry(name, FILE_READ_ATTRIBUTES, ANY, FILE_OPEN, 0)?;
            let mut data = vec![0u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize];
            let mut got = 0u32;
            // SAFETY: the handle is open and the buffer as long as said.
            let read = unsafe {
                DeviceIoControl(
                    link.as_raw_handle() as HANDLE,
                    FSCTL_GET_REPARSE_POINT,
                    null(),
                    0,
                    data.as_mut_ptr().cast(),
                    data.len() as u32,
                    &mut got,
                    null_mut(),
                )
            };
            if read == 0 {
                return Err(Error::last_os_error());
            }
            data.truncate(got as usize);
            target(&data).ok_or_else(|| Error::other("a link of an unknown kind"))
        }

        /// Moves the entry `name` to `folder`, where nothing is called `to` yet.
        pub fn rename(&self, name: &str, folder: &Folder, to: &str) -> Result<()> {
            #[cfg(test)]
            super::refused::rename()?;
            let entry = self.entry(name, DELETE | FILE_READ_ATTRIBUTES, ANY, FILE_OPEN, 0)?;
            folder.name_entry(&entry, RENAME, to)
        }

        /// Both NT information classes take the same layout: a zero replace flag, this
        /// directory's handle, the byte length and the UTF-16 destination name.
        fn name_entry(&self, entry: &File, class: i32, to: &str) -> Result<()> {
            let to = wide(to)?;
            let word = size_of::<usize>();
            let mut info = vec![0usize; 3 + to.len().div_ceil(word / 2)];
            info[1] = self.handle() as usize;
            let start = info.as_mut_ptr().cast::<u8>();
            // SAFETY: the buffer has room for the length after two words and for the name behind it.
            unsafe {
                let length = start.add(2 * word);
                length.cast::<u32>().write((to.len() * 2) as u32);
                let place = length.add(4).cast::<u16>();
                std::ptr::copy_nonoverlapping(to.as_ptr(), place, to.len());
            }
            // At least the size of the structure, which ends in one letter and padding.
            let size = (2 * word + 4 + to.len() * 2).max(3 * word);
            self.set(entry, class, start.cast(), size)
        }

        fn set(&self, entry: &File, class: i32, info: *const c_void, size: usize) -> Result<()> {
            // SAFETY: a plain structure the system fills.
            let mut answer: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
            let handle = entry.as_raw_handle() as HANDLE;
            // SAFETY: the handle is open, and `info` holds `size` bytes of the class.
            done(unsafe { NtSetInformationFile(handle, &mut answer, info, size as u32, class) })
        }

        /// Removes the file or link `name`.
        pub fn remove(&self, name: &str) -> Result<()> {
            let access = DELETE | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES;
            let entry = self.entry(name, access, ANY, FILE_OPEN, 0)?;
            let meta = entry.metadata()?;
            if kind_of(&meta) == Kind::Folder {
                return Err(Error::other("a folder"));
            }
            let mut rights = meta.permissions();
            if rights.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                rights.set_readonly(false);
                entry.set_permissions(rights)?;
            }
            self.set(&entry, DISPOSITION, (&raw const REMOVED).cast(), 1)
        }

        /// Removes the folder `name` if it is empty; `false` when it is not.
        pub fn remove_folder(&self, name: &str) -> Result<bool> {
            let access = DELETE | FILE_READ_ATTRIBUTES;
            let entry = self.entry(name, access, ANY, FILE_OPEN, FILE_DIRECTORY_FILE)?;
            if kind_of(&entry.metadata()?) != Kind::Folder {
                return Err(Error::other("a link, not a folder"));
            }
            let empty = |e: &Error| e.raw_os_error() != Some(not_empty());
            match self.set(&entry, DISPOSITION, (&raw const REMOVED).cast(), 1) {
                Ok(()) => Ok(true),
                Err(e) if !empty(&e) => Ok(false),
                Err(e) => Err(e),
            }
        }

        /// Gives this folder the rights `like` had.
        pub fn allow(&self, like: Permissions) -> Result<()> {
            self.0.set_permissions(like)
        }

        /// Whether it is this user's (or the system's) and not every user's to write.
        pub fn is_own(&self) -> Result<()> {
            let access = Access::of(&self.0)?;
            let system = [WinLocalSystemSid, WinBuiltinAdministratorsSid];
            let owner = access.owner;
            if owner.is_null() || !(is_one_of(owner, &system) || Me::now()?.is(owner)) {
                return Err(Error::other("it belongs to another user"));
            }
            // Without a list everything is allowed to everyone.
            let everyone = || Error::other("every user may write in it");
            for (kind, mask, who) in access.entries()?.ok_or_else(everyone)? {
                match kind {
                    ALLOWS | ALLOWS_IF if mask & WRITES != 0 && is_one_of(who, &EVERYONE) => {
                        return Err(everyone());
                    }
                    ALLOWS | ALLOWS_IF | DENIES | DENIES_IF => {}
                    _ => return Err(Error::other("who may write in it cannot be told")),
                }
            }
            Ok(())
        }
    }

    /// The owner and the access list of an open file.
    struct Access {
        owner: PSID,
        list: *mut ACL,
        /// What the two lead into.
        all: Freed,
    }

    impl Access {
        fn of(file: &File) -> Result<Self> {
            let (mut owner, mut list) = (null_mut(), null_mut());
            let mut all = null_mut();
            // SAFETY: `owner` and `list` lead into `all`, which is kept with them.
            let said = unsafe {
                GetSecurityInfo(
                    file.as_raw_handle() as HANDLE,
                    SE_FILE_OBJECT,
                    OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                    &mut owner,
                    null_mut(),
                    &mut list,
                    null_mut(),
                    &mut all,
                )
            };
            if said != 0 {
                return Err(Error::from_raw_os_error(said as i32));
            }
            let all = Freed(all);
            Ok(Self { owner, list, all })
        }

        /// The kind, the rights and the account of each entry; the account means nothing for a kind
        /// other than those that allow or deny. `None` without a list.
        fn entries(&self) -> Result<Option<Vec<(u8, u32, PSID)>>> {
            if self.list.is_null() {
                return Ok(None);
            }
            let mut found = Vec::new();
            // SAFETY: the list is valid while `all` is kept, and every entry leads into it. The
            // account of an entry is only pointed to.
            unsafe {
                for at in 0..u32::from((*self.list).AceCount) {
                    let mut entry = null_mut();
                    if GetAce(self.list, at, &mut entry) == 0 {
                        return Err(Error::last_os_error());
                    }
                    let kind = (*entry.cast::<ACE_HEADER>()).AceType;
                    let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
                    let who = (&raw mut (*entry).SidStart).cast();
                    found.push((kind, (*entry).Mask, who));
                }
            }
            Ok(Some(found))
        }
    }

    const ALLOWS: u8 = 0;
    const DENIES: u8 = 1;
    const ALLOWS_IF: u8 = 9;
    const DENIES_IF: u8 = 10;
    /// Every right that changes what is in a folder, or who may.
    const WRITES: u32 = FILE_ADD_FILE
        | FILE_ADD_SUBDIRECTORY
        | FILE_DELETE_CHILD
        | DELETE
        | WRITE_DAC
        | WRITE_OWNER
        | GENERIC_WRITE
        | GENERIC_ALL;
    /// The groups every user is in.
    const EVERYONE: [i32; 6] = [
        WinWorldSid,
        WinAuthenticatedUserSid,
        WinBuiltinUsersSid,
        WinInteractiveSid,
        WinBuiltinGuestsSid,
        WinAnonymousSid,
    ];

    /// Memory the system gave, given back.
    struct Freed(*mut c_void);

    impl Drop for Freed {
        fn drop(&mut self) {
            // SAFETY: it came from the system and is given back once.
            unsafe { LocalFree(self.0) };
        }
    }

    fn is_one_of(who: PSID, known: &[i32]) -> bool {
        // SAFETY: `who` is valid while its descriptor is kept.
        known
            .iter()
            .any(|kind| unsafe { IsWellKnownSid(who, *kind) } != 0)
    }

    /// The account this process runs as: a `TOKEN_USER` and the name it leads to.
    struct Me(Box<[u64; 32]>);

    impl Me {
        fn now() -> Result<Self> {
            let mut token: HANDLE = 0;
            let mut user = Box::new([0u64; 32]);
            // SAFETY: plain system calls; the token is closed by `File`, and the answer is as
            // aligned as the structure at its start asks.
            unsafe {
                if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                    return Err(Error::last_os_error());
                }
                let _token = File::from_raw_handle(token as _);
                let (to, size) = (user.as_mut_ptr().cast(), size_of_val(&*user) as u32);
                let mut used = 0;
                if GetTokenInformation(token, TokenUser, to, size, &mut used) == 0 {
                    return Err(Error::last_os_error());
                }
            }
            Ok(Self(user))
        }

        fn sid(&self) -> PSID {
            // SAFETY: `now` filled it, and the name lies within the box, which does not move.
            unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
        }

        fn is(&self, who: PSID) -> bool {
            // SAFETY: `who` is valid while its descriptor is kept.
            !who.is_null() && unsafe { EqualSid(who, self.sid()) } != 0
        }
    }

    /// The right to make links, used by this thread alone while it lives. An administrator has it
    /// turned off; an account without it makes links only where the system lets every account.
    struct LinkRight;

    impl LinkRight {
        fn take() -> Result<Self> {
            // SAFETY: plain system calls on structures that live long enough; the token is closed
            // by `File`.
            unsafe {
                if ImpersonateSelf(SecurityImpersonation) == 0 {
                    return Err(Error::last_os_error());
                }
                let right = Self;
                let mut token: HANDLE = 0;
                let access = TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY;
                if OpenThreadToken(GetCurrentThread(), access, 1, &mut token) == 0 {
                    return Err(Error::last_os_error());
                }
                let _token = File::from_raw_handle(token as _);
                let mut which: LUID = std::mem::zeroed();
                if LookupPrivilegeValueW(null(), SE_CREATE_SYMBOLIC_LINK_NAME, &mut which) == 0 {
                    return Err(Error::last_os_error());
                }
                let on = TOKEN_PRIVILEGES {
                    PrivilegeCount: 1,
                    Privileges: [LUID_AND_ATTRIBUTES {
                        Luid: which,
                        Attributes: SE_PRIVILEGE_ENABLED,
                    }],
                };
                // Without it the making of the link says so.
                AdjustTokenPrivileges(token, 0, &on, 0, null_mut(), null_mut());
                Ok(right)
            }
        }
    }

    impl Drop for LinkRight {
        fn drop(&mut self) {
            // SAFETY: a plain system call. A thread that stayed another would be wrong everywhere.
            if unsafe { RevertToSelf() } == 0 {
                std::process::abort();
            }
        }
    }

    /// `FILE_DISPOSITION_INFORMATION` that removes.
    static REMOVED: u8 = 1;

    fn not_empty() -> i32 {
        // SAFETY: a plain conversion of a number.
        unsafe { RtlNtStatusToDosError(STATUS_DIRECTORY_NOT_EMPTY) as i32 }
    }

    const SYMLINK: u32 = 0xA000_000C;

    /// The `REPARSE_DATA_BUFFER` of a symbolic link to `to`, a path from the link's folder. Only
    /// such a link stays in the worktree.
    fn link_data(to: &Path) -> Result<Vec<u8>> {
        const RELATIVE: u32 = 1;
        let own = |part: Component| matches!(part, Component::Prefix(_) | Component::RootDir);
        if to.as_os_str().is_empty() || to.components().any(own) {
            return Err(Error::other("the target is no path from the link's folder"));
        }
        let text: Vec<u8> = to
            .as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect();
        let too_long = |_| Error::from(std::io::ErrorKind::InvalidFilename);
        let long = u16::try_from(text.len()).map_err(too_long)?;
        // Four numbers and the flags, then the target twice: to follow and to show.
        let all = u16::try_from(12 + 2 * text.len()).map_err(too_long)?;
        if usize::from(all) + 8 > MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize {
            return Err(Error::from(std::io::ErrorKind::InvalidFilename));
        }
        let mut data = SYMLINK.to_le_bytes().to_vec();
        for number in [all, 0, 0, long, long, long] {
            data.extend(number.to_le_bytes());
        }
        data.extend(RELATIVE.to_le_bytes());
        data.extend(&text);
        data.extend(&text);
        Ok(data)
    }

    /// The target in the `REPARSE_DATA_BUFFER` of a symbolic link or a junction.
    fn target(data: &[u8]) -> Option<PathBuf> {
        const JUNCTION: u32 = 0xA000_0003;
        let short = |at: usize| Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?));
        let names = match u32::from_le_bytes(data.get(..4)?.try_into().ok()?) {
            JUNCTION => 16,
            // It has a word of flags before its names.
            SYMLINK => 20,
            _ => return None,
        };
        let start = names + usize::from(short(8)?);
        let text = data.get(start..start + usize::from(short(10)?))?;
        let text: Vec<u16> = text
            .as_chunks()
            .0
            .iter()
            .map(|letter| u16::from_le_bytes(*letter))
            .collect();
        // The kernel's own form of a full path.
        let kernel: Vec<u16> = r"\??\".encode_utf16().collect();
        let text = match text.strip_prefix(kernel.as_slice()) {
            Some(rest) => Path::new(r"\\?\")
                .as_os_str()
                .encode_wide()
                .chain(rest.iter().copied())
                .collect(),
            None => text,
        };
        Some(PathBuf::from(std::ffi::OsString::from_wide(&text)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::path::PathBuf;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-folder-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    #[test]
    fn a_folder_that_is_open_makes_moves_and_removes_its_own_entries_only() {
        let dir = scratch("own");
        let at = Folder::open(&dir).unwrap();
        assert_eq!(at.kind("a").unwrap(), None);
        at.make_file("a").unwrap().write_all(b"one").unwrap();
        assert_eq!(at.kind("a").unwrap(), Some(Kind::File));
        assert!(at.make_file("a").is_err(), "it is there");
        let below = at.make_folder("below", true).unwrap();
        assert!(at.make_folder("below", true).is_err(), "it is there");
        assert_eq!(at.kind("below").unwrap(), Some(Kind::Folder));
        below.make_file("a").unwrap().write_all(b"two").unwrap();
        assert!(at.rename("a", &below, "a").is_err(), "it replaces nothing");
        at.rename("a", &below, "b").unwrap();
        let text = |name: &str| {
            let mut text = String::new();
            below.file(name).unwrap().read_to_string(&mut text).unwrap();
            text
        };
        assert_eq!((text("a"), text("b")), ("two".into(), "one".into()));
        assert_eq!(at.kind("a").unwrap(), None);
        below.remove("a").unwrap();
        // A folder that is held open stays, on Windows.
        drop(below);
        assert!(!at.remove_folder("below").unwrap(), "not empty");
        at.folder("below").unwrap().remove("b").unwrap();
        assert!(at.remove_folder("below").unwrap());
        assert!(!dir.join("below").exists());
        for name in ["", ".", "..", "a/b", "/a", "a\0"] {
            assert!(at.kind(name).is_err(), "{name:?}");
        }
        assert!(at.kind(&"a".repeat(5000)).is_err(), "no name for nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_every_user_may_write_is_not_ones_own() {
        let dir = scratch("everyone");
        let at = Folder::open(&dir).unwrap();
        at.is_own().unwrap();
        at.make_folder("below", true).unwrap().is_own().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, PermissionsExt::from_mode(0o777)).unwrap();
        }
        #[cfg(windows)]
        {
            let everyone = "*S-1-1-0:(M)";
            let mut icacls = std::process::Command::new("icacls");
            let out = icacls.arg(&dir).args(["/grant", everyone]).output();
            assert!(out.unwrap().status.success());
        }
        let e = Folder::open(&dir).unwrap().is_own().unwrap_err();
        assert!(e.to_string().contains("every user"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_made_for_this_account_is_shown_to_be_private() {
        let dir = scratch("private");
        let at = Folder::open(&dir).unwrap();
        at.make_private("own").unwrap().is_private().unwrap();
        assert!(at.make_private("own").is_err(), "it is there");
        crate::task::tests::let_everyone_in(&dir.join("own"));
        assert!(at.folder("own").unwrap().is_private().is_err());
        at.make_folder("plain", false).unwrap();
        crate::task::tests::let_everyone_in(&dir.join("plain"));
        assert!(at.folder("plain").unwrap().is_private().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_link_is_made_in_the_folder_that_is_open() {
        let dir = scratch("make-link");
        std::fs::create_dir_all(dir.join("real/deep")).unwrap();
        std::fs::write(dir.join("real/file"), "x").unwrap();
        if !crate::task::tests::links_can_be_made(&dir) {
            return;
        }
        let at = Folder::open(&dir).unwrap().folder("real").unwrap();
        at.make_link("to-file", Path::new("file"), false).unwrap();
        at.make_link("to-deep", Path::new("deep"), true).unwrap();
        assert!(at.make_link("file", Path::new("deep"), true).is_err());
        assert!(at.make_link("to-deep", Path::new("file"), false).is_err());
        let to = |name: &str| std::fs::read_link(dir.join("real").join(name)).unwrap();
        assert_eq!(
            (to("to-file"), to("to-deep")),
            ("file".into(), "deep".into())
        );
        assert_eq!(at.read_link("to-file").unwrap(), Path::new("file"));
        assert_eq!(std::fs::read(dir.join("real/to-file")).unwrap(), b"x");
        assert!(dir.join("real/to-deep").is_dir());
        #[cfg(windows)]
        for away in [r"C:\x", r"\x", r"C:x", ""] {
            assert!(at.make_link("away", Path::new(away), false).is_err());
            assert_eq!(at.kind("away").unwrap(), None, "{away}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_link_is_never_the_folder_it_leads_to() {
        let dir = scratch("link");
        std::fs::create_dir_all(dir.join("real/deep")).unwrap();
        std::fs::write(dir.join("file"), "x").unwrap();
        crate::tools::tests::link_folder(&dir.join("real"), &dir.join("link"));
        let at = Folder::open(&dir).unwrap();
        assert_eq!(at.kind("link").unwrap(), Some(Kind::Link));
        assert!(at.folder("link").is_err() && Folder::open(&dir.join("link")).is_err());
        assert!(at.above("link/deep").is_err());
        assert!(at.above("none/deep").unwrap().is_none());
        assert!(at.above("file/deep").unwrap().is_none());
        let (above, name) = at.above("real/deep").unwrap().unwrap();
        assert_eq!(
            (above.kind(name).unwrap(), name),
            (Some(Kind::Folder), "deep")
        );
        let to = at.read_link("link").unwrap();
        assert_eq!(to.canonicalize().unwrap(), dir.join("real"));
        at.remove("link").unwrap();
        assert!(dir.join("real/deep").is_dir() && !dir.join("link").exists());
        drop((at, above));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
