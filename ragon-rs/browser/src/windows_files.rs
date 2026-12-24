//! Opening a browser's user-data directory and its files on Windows with the checks `attach`
//! makes on Unix with `O_NOFOLLOW` and `fstat` (`BX7`): no reparse point (a symlink or a
//! junction), the right kind of object, owned by this session's user, not writable by everyone.

use crate::windows_policy::{
    Unjudged, ace_grants_write_to_everyone, plain_name, profile_root_and_names,
};
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
use std::path::Path;
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT,
    FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree, PSID, UNICODE_STRING};
use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetLengthSid,
    GetTokenInformation, IsValidSid, IsWellKnownSid, OWNER_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER, TokenOwner, TokenUser,
    WinAnonymousSid, WinAuthenticatedUserSid, WinBuiltinUsersSid, WinInteractiveSid, WinWorldSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, READ_CONTROL,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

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
    Unanchored,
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
            Self::Unanchored => "is not directly inside the verified directory",
            Self::WrongKind { directory: true } => "is not a directory",
            Self::WrongKind { directory: false } => "is not a regular file",
            Self::Foreign => "is owned by another user",
            Self::WorldWritable => "is writable by everyone",
        })
    }
}

/// A user-data directory held open together with every ancestor below the volume or share
/// root, none shared for delete, so no component of its path can be renamed or replaced while
/// files are opened relative to `directory`.
pub(crate) struct Held {
    pub(crate) directory: File,
    _ancestors: Vec<File>,
}

/// Opens `path` one component at a time, each opened relative to the handle of the one before
/// with reparse traversal disabled (the root of a drive or share is opened by its verbatim
/// path), and refuses a reparse point at any level. Every handle is kept in the result. The
/// last directory gets the owner and DACL checks. Windows' `openat`: no pathname is ever
/// resolved as a whole, so a link in an ancestor, or a directory swapped for another, cannot
/// redirect the open.
pub(crate) fn open_directory_chain(path: &Path) -> Result<Held, Problem> {
    let text = path.to_str().ok_or(Problem::CannotOpen)?;
    let (root, names) = profile_root_and_names(text).map_err(|_| Problem::Unanchored)?;
    let mut held: Vec<File> = Vec::with_capacity(names.len() + 1);
    let mut current = open_root(&root)?;
    for name in &names {
        let next = open_relative(&current, name, true)?;
        // A reparse point at any level is refused, not only at the last.
        let (next, _) = examine(next, true, false)?;
        held.push(current);
        current = next;
    }
    let (directory, _) = examine(current, true, true)?;
    Ok(Held {
        directory,
        _ancestors: held,
    })
}

/// Opens `name` (one plain component) directly inside the held directory, relative to its
/// handle, without following a reparse point, and checks it. Returns the size too.
pub(crate) fn open_child(directory: &File, name: &str) -> Result<(File, u64), Problem> {
    if !plain_name(name) {
        return Err(Problem::Unanchored);
    }
    let file = open_relative(directory, name, false)?;
    examine(file, false, true)
}

/// The root of a drive or share, by its verbatim path, held without delete sharing.
fn open_root(root: &str) -> Result<File, Problem> {
    let file = OpenOptions::new()
        .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(root)
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => Problem::Absent,
            _ => Problem::CannotOpen,
        })?;
    Ok(file)
}

// NTSTATUS values `open_relative` tells apart (the unsigned codes, as i32).
const STATUS_OBJECT_NAME_NOT_FOUND: i32 = 0xC000_0034_u32 as i32;
const STATUS_OBJECT_PATH_NOT_FOUND: i32 = 0xC000_003A_u32 as i32;
const STATUS_NOT_A_DIRECTORY: i32 = 0xC000_0103_u32 as i32;
const STATUS_FILE_IS_A_DIRECTORY: i32 = 0xC000_00BA_u32 as i32;
const OBJ_CASE_INSENSITIVE: u32 = 0x40;
const SYNCHRONIZE: u32 = 0x0010_0000;
const FILE_LIST_DIRECTORY: u32 = 0x1;
const GENERIC_READ: u32 = 0x8000_0000;

/// Opens `name` relative to the handle `parent` with `NtCreateFile` and `FILE_OPEN_REPARSE_POINT`:
/// the name is one component, resolved by the file system inside that directory, and a reparse
/// point is opened itself, never followed. A directory is held without delete sharing.
fn open_relative(parent: &File, name: &str, directory: bool) -> Result<File, Problem> {
    let wide: Vec<u16> = name.encode_utf16().collect();
    let bytes = u16::try_from(wide.len() * 2).map_err(|_| Problem::Unanchored)?;
    let unicode = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: wide.as_ptr() as *mut u16,
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle() as HANDLE,
        ObjectName: &unicode,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: std::ptr::null(),
        SecurityQualityOfService: std::ptr::null(),
    };
    let (access, share, kind) = if directory {
        (
            READ_CONTROL | FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            FILE_DIRECTORY_FILE,
        )
    } else {
        // GENERIC_READ includes READ_CONTROL, which the owner and DACL checks need.
        (
            GENERIC_READ | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_NON_DIRECTORY_FILE,
        )
    };
    let mut handle: HANDLE = 0;
    // SAFETY: IO_STATUS_BLOCK is plain data; zeroed is a valid initial value.
    let mut status_block: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    // SAFETY: every pointer is valid for the call (`wide` and `unicode` outlive it), the parent
    // handle is open, and the new handle is taken over by `File` below.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access,
            &attributes,
            &mut status_block,
            std::ptr::null(),
            0,
            share,
            FILE_OPEN,
            kind | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            std::ptr::null(),
            0,
        )
    };
    if status < 0 {
        return Err(match status {
            STATUS_OBJECT_NAME_NOT_FOUND | STATUS_OBJECT_PATH_NOT_FOUND => Problem::Absent,
            STATUS_NOT_A_DIRECTORY | STATUS_FILE_IS_A_DIRECTORY => Problem::WrongKind { directory },
            _ => Problem::CannotOpen,
        });
    }
    // SAFETY: NtCreateFile succeeded, so `handle` is a new open handle that nothing else owns.
    Ok(unsafe { File::from_raw_handle(handle as RawHandle) })
}

/// Checks an opened object: no reparse point, the expected kind, owned by this session's user,
/// not writable by everyone. `inspect_security` is false only for a root, which has no owner
/// the session could have created.
fn examine(file: File, directory: bool, inspect_security: bool) -> Result<(File, u64), Problem> {
    let metadata = file.metadata().map_err(|_| Problem::CannotExamine)?;
    let attributes = metadata.file_attributes();
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(Problem::Link);
    }
    if (attributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory {
        return Err(Problem::WrongKind { directory });
    }
    if inspect_security {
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

    /// Whether an allow entry of any grant type that applies to this object gives one of the
    /// everyone groups a write right; an entry it cannot judge is an error. A missing DACL allows everything to everyone.
    fn writable_by_everyone(&self) -> io::Result<bool> {
        if self.dacl.is_null() {
            return Ok(true);
        }
        // SAFETY: dacl points to a valid ACL inside the descriptor; GetAce returns pointers to
        // ACEs inside it, each starting with an ACE_HEADER, and each is judged by its type.
        unsafe {
            for index in 0..u32::from((*self.dacl).AceCount) {
                let mut ace = std::ptr::null_mut();
                if GetAce(self.dacl, index, &mut ace) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let header = &*(ace as *const ACE_HEADER);
                let size = usize::from(header.AceSize);
                // The entry must lie inside the ACL it came from.
                let start = ace as usize - self.dacl as usize;
                if size < 4 || start + size > usize::from((*self.dacl).AclSize) {
                    return Err(io::Error::other("an access entry lies outside its list"));
                }
                let bytes = std::slice::from_raw_parts(ace as *const u8, size);
                // A SID that does not validate is judged an everyone group: fail closed.
                // The slice is exactly the SID its header declares (`sid_bytes`).
                let is_everyone = |sid: &[u8]| {
                    let sid = sid.as_ptr() as PSID;
                    IsValidSid(sid) == 0
                        || GetLengthSid(sid) as usize > size
                        || EVERYONE.iter().any(|kind| IsWellKnownSid(sid, *kind) != 0)
                };
                match ace_grants_write_to_everyone(bytes, is_everyone) {
                    Ok(true) => return Ok(true),
                    Ok(false) => {}
                    Err(Unjudged::Entry | Unjudged::Name) => {
                        return Err(io::Error::other("an access entry cannot be judged"));
                    }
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

/// Opens against a real file system: needs Windows (a junction is made with `mklink /J`).
#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn junction(link: &Path, target: &Path) {
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .expect("cmd runs")
            .status;
        assert!(status.success(), "mklink /J failed");
    }

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().expect("a temp dir")
    }

    #[test]
    fn a_plain_directory_and_its_child_open() {
        let tmp = dir();
        let data = tmp.path().join("Data");
        std::fs::create_dir(&data).unwrap();
        std::fs::write(data.join("Local State"), b"{}").unwrap();
        let held = open_directory_chain(&data).expect("the directory opens");
        let (mut file, size) = open_child(&held.directory, "Local State").expect("the child opens");
        assert_eq!(size, 2);
        let mut text = String::new();
        io::Read::read_to_string(&mut file, &mut text).unwrap();
        assert_eq!(text, "{}");
        assert!(matches!(
            open_child(&held.directory, "missing"),
            Err(Problem::Absent)
        ));
    }

    #[test]
    fn a_junction_in_an_ancestor_is_refused() {
        let tmp = dir();
        let real = tmp.path().join("real");
        std::fs::create_dir_all(real.join("Data")).unwrap();
        let link = tmp.path().join("link");
        junction(&link, &real);
        assert!(matches!(
            open_directory_chain(&link.join("Data")),
            Err(Problem::Link)
        ));
        assert!(matches!(open_directory_chain(&link), Err(Problem::Link)));
    }

    #[test]
    fn a_child_that_is_a_junction_or_a_wrong_kind_is_refused() {
        let tmp = dir();
        let data = tmp.path().join("Data");
        let other = tmp.path().join("Other");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        junction(&data.join("DevToolsActivePort"), &other);
        std::fs::create_dir(data.join("Local State")).unwrap();
        let held = open_directory_chain(&data).unwrap();
        assert!(matches!(
            open_child(&held.directory, "DevToolsActivePort"),
            Err(Problem::WrongKind { .. } | Problem::Link)
        ));
        assert!(matches!(
            open_child(&held.directory, "Local State"),
            Err(Problem::WrongKind { .. })
        ));
        for bad in ["..\\x", "a\\b", "x:y", ""] {
            assert!(
                matches!(open_child(&held.directory, bad), Err(Problem::Unanchored)),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_held_directory_cannot_be_swapped_for_a_junction() {
        let tmp = dir();
        let parent = tmp.path().join("Parent");
        let data = parent.join("Data");
        let evil = tmp.path().join("Evil");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(evil.join("Data")).unwrap();
        std::fs::write(data.join("Local State"), b"good").unwrap();
        std::fs::write(evil.join("Data").join("Local State"), b"evil").unwrap();
        let held = open_directory_chain(&data).unwrap();
        // Renaming the held directory, its parent (an intermediate directory) or replacing
        // the parent with a junction is refused while the handles are held, and the open
        // goes by handle, so nothing put at the old path is ever read.
        assert!(std::fs::rename(&data, tmp.path().join("Moved")).is_err());
        assert!(std::fs::rename(&parent, tmp.path().join("MovedParent")).is_err());
        let (mut file, _) = open_child(&held.directory, "Local State").unwrap();
        let mut text = String::new();
        io::Read::read_to_string(&mut file, &mut text).unwrap();
        assert_eq!(text, "good");
        // Last: it empties the held directory before it fails to remove it.
        assert!(std::fs::remove_dir_all(&parent).is_err());
        assert!(parent.join("Data").exists());
    }

    #[test]
    fn a_drive_or_share_root_is_refused_as_a_profile_directory() {
        for root in [r"C:\", r"\\?\C:\", r"\\localhost\C$", r"\\localhost\C$\"] {
            assert!(
                matches!(
                    open_directory_chain(Path::new(root)),
                    Err(Problem::Unanchored)
                ),
                "{root}"
            );
        }
    }

    #[test]
    fn a_relative_or_device_path_is_refused() {
        for bad in ["Data", r"\\.\PhysicalDrive0", r"C:Data"] {
            assert!(
                matches!(
                    open_directory_chain(Path::new(bad)),
                    Err(Problem::Unanchored)
                ),
                "{bad}"
            );
        }
    }
}
