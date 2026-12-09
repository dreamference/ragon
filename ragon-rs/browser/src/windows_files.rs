//! Opening a browser's user-data directory and its files on Windows with the checks `attach`
//! makes on Unix with `O_NOFOLLOW` and `fstat` (`BX7`): no reparse point (a symlink or a
//! junction), the right kind of object, owned by this session's user, not writable by everyone.

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree, PSID};
use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
    GetTokenInformation, INHERIT_ONLY_ACE, IsWellKnownSid, OWNER_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER, TokenOwner, TokenUser,
    WinAnonymousSid, WinAuthenticatedUserSid, WinBuiltinUsersSid, WinInteractiveSid, WinWorldSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, READ_CONTROL,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// `ACCESS_ALLOWED_ACE_TYPE`.
const ACCESS_ALLOWED: u8 = 0;

/// Rights that let a holder change an object or what it names: write or append data, add or
/// delete children, delete, change the permissions or the owner, and the generic forms.
const WRITE_RIGHTS: u32 = 0x0000_0002 // FILE_WRITE_DATA, FILE_ADD_FILE
    | 0x0000_0004 // FILE_APPEND_DATA, FILE_ADD_SUBDIRECTORY
    | 0x0000_0040 // FILE_DELETE_CHILD
    | 0x0001_0000 // DELETE
    | 0x0004_0000 // WRITE_DAC
    | 0x0008_0000 // WRITE_OWNER
    | 0x1000_0000 // GENERIC_ALL
    | 0x4000_0000; // GENERIC_WRITE

/// Groups that stand for "everyone" on a machine: an allow ACE with write rights for one of
/// them is the Windows form of a world-writable mode bit.
const EVERYONE: [i32; 5] = [
    WinWorldSid,
    WinAuthenticatedUserSid,
    WinBuiltinUsersSid,
    WinInteractiveSid,
    WinAnonymousSid,
];

/// Why a path was not opened.
#[derive(Debug)]
pub(crate) enum Problem {
    Absent,
    CannotOpen,
    CannotExamine,
    Link,
    WrongKind { directory: bool },
    Foreign,
    WorldWritable,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Absent => "does not exist",
            Self::CannotOpen => "is a link or cannot be opened",
            Self::CannotExamine => "cannot be examined",
            Self::Link => "is a link (a symlink or a junction)",
            Self::WrongKind { directory: true } => "is not a directory",
            Self::WrongKind { directory: false } => "is not a regular file",
            Self::Foreign => "is owned by another user",
            Self::WorldWritable => "is writable by everyone",
        })
    }
}

/// Opens `path` without following a final reparse point and checks it. A directory is held
/// without delete sharing, so it cannot be renamed or replaced while files in it are opened by
/// path (Windows has no `openat`); a file is opened for reading. Returns the size too.
pub(crate) fn open_checked(path: &Path, directory: bool) -> Result<(File, u64), Problem> {
    let mut options = OpenOptions::new();
    if directory {
        options
            .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    } else {
        // GENERIC_READ includes READ_CONTROL, which the owner and DACL checks need.
        options
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(Problem::Absent),
        Err(_) => return Err(Problem::CannotOpen),
    };
    let metadata = file.metadata().map_err(|_| Problem::CannotExamine)?;
    let attributes = metadata.file_attributes();
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(Problem::Link);
    }
    if (attributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory {
        return Err(Problem::WrongKind { directory });
    }
    let security = Security::of(&file).map_err(|_| Problem::CannotExamine)?;
    if !security
        .owned_by_this_session()
        .map_err(|_| Problem::CannotExamine)?
    {
        return Err(Problem::Foreign);
    }
    if security
        .writable_by_everyone()
        .map_err(|_| Problem::CannotExamine)?
    {
        return Err(Problem::WorldWritable);
    }
    Ok((file, metadata.len()))
}

/// An object's owner and DACL, freed on drop.
struct Security {
    owner: PSID,
    dacl: *mut ACL,
    descriptor: PSECURITY_DESCRIPTOR,
}

impl Security {
    fn of(file: &File) -> io::Result<Self> {
        let mut security = Self {
            owner: std::ptr::null_mut(),
            dacl: std::ptr::null_mut(),
            descriptor: std::ptr::null_mut(),
        };
        // SAFETY: the handle is open for READ_CONTROL; every out pointer is valid. The
        // descriptor the call allocates is freed by Drop, and owner and dacl point into it.
        let status = unsafe {
            GetSecurityInfo(
                file.as_raw_handle() as HANDLE,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut security.owner,
                std::ptr::null_mut(),
                &mut security.dacl,
                std::ptr::null_mut(),
                &mut security.descriptor,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        if security.owner.is_null() {
            return Err(io::Error::other("the object has no owner"));
        }
        Ok(security)
    }

    /// Whether the owner is this session's user, or the owner the session gives new objects
    /// (the Administrators group in an elevated session, the user otherwise).
    fn owned_by_this_session(&self) -> io::Result<bool> {
        let token = Token::open()?;
        let user = token.information(TokenUser)?;
        let default_owner = token.information(TokenOwner)?;
        // SAFETY: the buffers hold TOKEN_USER and TOKEN_OWNER as the calls returned them, and
        // live until the end of this function; both SIDs and the owner are valid SIDs.
        unsafe {
            let user_sid = (*(user.as_ptr() as *const TOKEN_USER)).User.Sid;
            let owner_sid = (*(default_owner.as_ptr() as *const TOKEN_OWNER)).Owner;
            Ok(EqualSid(self.owner, user_sid) != 0 || EqualSid(self.owner, owner_sid) != 0)
        }
    }

    /// Whether an allow ACE that applies to this object gives one of the everyone groups a
    /// write right. A missing DACL allows everything to everyone.
    fn writable_by_everyone(&self) -> io::Result<bool> {
        if self.dacl.is_null() {
            return Ok(true);
        }
        // SAFETY: dacl points to a valid ACL inside the descriptor; GetAce returns pointers to
        // ACEs inside it, each starting with an ACE_HEADER, and an ACCESS_ALLOWED_ACE's SID
        // starts at SidStart.
        unsafe {
            for index in 0..u32::from((*self.dacl).AceCount) {
                let mut ace = std::ptr::null_mut();
                if GetAce(self.dacl, index, &mut ace) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let header = &*(ace as *const ACE_HEADER);
                if header.AceType != ACCESS_ALLOWED
                    || u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0
                {
                    continue;
                }
                let allowed = &*(ace as *const ACCESS_ALLOWED_ACE);
                if allowed.Mask & WRITE_RIGHTS == 0 {
                    continue;
                }
                let sid = std::ptr::addr_of!(allowed.SidStart) as PSID;
                if EVERYONE.iter().any(|kind| IsWellKnownSid(sid, *kind) != 0) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

impl Drop for Security {
    fn drop(&mut self) {
        // SAFETY: the descriptor was allocated by GetSecurityInfo and is freed once.
        unsafe { LocalFree(self.descriptor) };
    }
}

/// This process's access token, closed on drop.
struct Token(HANDLE);

impl Token {
    fn open() -> io::Result<Self> {
        let mut token: HANDLE = 0;
        // SAFETY: GetCurrentProcess returns a pseudo handle; token is a valid out pointer.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(token))
    }

    /// One information class, in a buffer aligned for the structures it holds.
    fn information(&self, class: i32) -> io::Result<Vec<u64>> {
        let mut needed = 0u32;
        // SAFETY: a zero-length query only reports the size it needs.
        unsafe { GetTokenInformation(self.0, class, std::ptr::null_mut(), 0, &mut needed) };
        if needed == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
        // SAFETY: buffer has room for `needed` bytes.
        let ok = unsafe {
            GetTokenInformation(
                self.0,
                class,
                buffer.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(buffer)
    }
}

impl Drop for Token {
    fn drop(&mut self) {
        // SAFETY: the handle came from OpenProcessToken and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}
