//! The file operations of the undo store on Windows, the twin of `os_unix.rs`.
//!
//! Every name is one component that `NtCreateFile` looks up in a folder held open by handle, with
//! `FILE_OPEN_REPARSE_POINT`: a junction or symbolic link is opened itself and never followed. A
//! folder pinned without delete sharing cannot be moved, renamed or replaced while the handle lives.
//! The store and the staging folder have an access list of their own, for this user and the system.
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString, c_void};
use std::fs::File;
use std::io::{self, Error, ErrorKind, Result};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::{null, null_mut};
use std::time::Duration;

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT,
    FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile, NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_HANDLE_EOF, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER,
    ERROR_MORE_DATA, ERROR_NO_MORE_FILES,
    ERROR_NOT_SUPPORTED, ERROR_SHARING_VIOLATION, GENERIC_ALL, GENERIC_EXECUTE, GENERIC_READ,
    GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, LocalFree, PSID, RtlNtStatusToDosError,
    UNICODE_STRING,
};
use windows_sys::Win32::Security::Authorization::{
    GetSecurityInfo, SE_FILE_OBJECT, SetSecurityInfo,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_REVISION, AddAccessAllowedAceEx,
    AddAccessDeniedAceEx,
    CONTAINER_INHERIT_ACE, CreateWellKnownSid, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
    GetSecurityDescriptorControl, GetTokenInformation, InitializeAcl,
    InitializeSecurityDescriptor, IsWellKnownSid, OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, SE_DACL_PROTECTED, SECURITY_DESCRIPTOR,
    SetSecurityDescriptorControl, SetSecurityDescriptorDacl, SetSecurityDescriptorOwner,
    TOKEN_QUERY, TOKEN_USER, TokenUser, UNPROTECTED_DACL_SECURITY_INFORMATION,
    WinBuiltinAdministratorsSid, WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_ALL_ACCESS, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_TAG_INFO, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_FULL_DIR_INFO, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    ExtendedFileIdType, FILE_ID_128, FILE_ID_DESCRIPTOR, FILE_ID_DESCRIPTOR_0, FILE_ID_INFO,
    FILE_INFO_BY_HANDLE_CLASS, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
    FILE_REMOTE_PROTOCOL_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_STANDARD_INFO, FILE_STREAM_INFO, FILE_TRAVERSE, FILE_WRITE_ATTRIBUTES, FileAttributeTagInfo, FileBasicInfo,
    FileFullDirectoryInfo, FileFullDirectoryRestartInfo, FileIdInfo, FileRemoteProtocolInfo,
    FileStandardInfo, FileStreamInfo, GetFileInformationByHandleEx, OpenFileById, MAXIMUM_REPARSE_DATA_BUFFER_SIZE, READ_CONTROL,
    SYNCHRONIZE, WRITE_DAC,
};
use windows_sys::Win32::System::IO::{DeviceIoControl, IO_STATUS_BLOCK};
use windows_sys::Win32::System::Ioctl::{FSCTL_GET_REPARSE_POINT, FSCTL_SET_REPARSE_POINT};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::{Stamp, UndoError, changed, mount_error, unavailable_stage};

/// A file number is 128 bits wide on ReFS.
pub(crate) type Ino = u128;

/// The longest stored link that is put back: the header and the largest reparse data.
pub(super) const MAX_LINK: usize =
    LINK_TO_FOLDER.len() + MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize;

/// A folder has one name.
pub(super) const EMPTY_DIR_LINKS: u64 = 1;

/// The kinds of `FileType` in the bits Unix keeps them in, so that a [`Stamp`] is one type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileType {
    Directory,
    RegularFile,
    Symlink,
    /// A reparse point that is neither a link nor a cloud file. Never opened, never moved.
    Other,
}

const KIND: u32 = 0o170_000;
const DIRECTORY: u32 = 0o040_000;
const REGULAR: u32 = 0o100_000;
const LINK: u32 = 0o120_000;
const OTHER: u32 = 0o010_000;

impl FileType {
    pub(super) fn from_raw_mode(mode: u32) -> Self {
        match mode & KIND {
            DIRECTORY => Self::Directory,
            REGULAR => Self::RegularFile,
            LINK => Self::Symlink,
            _ => Self::Other,
        }
    }
}

/// `FILE_INFORMATION_CLASS`: rename, and the two that remove a name.
const RENAME: i32 = 10;
const DISPOSITION: i32 = 13;
const DISPOSITION_EX: i32 = 64;
/// `FILE_DISPOSITION_DELETE | _POSIX_SEMANTICS | _IGNORE_READONLY_ATTRIBUTE`: the name is gone when
/// the call is back, whoever still reads the file.
const REMOVE_NOW: u32 = 0x1 | 0x2 | 0x10;

/// `OBJ_CASE_INSENSITIVE`: names are compared as every program here compares them.
const ANY_CASE: u32 = 0x40;
/// Without delete sharing: while the handle lives nobody moves, renames or removes the entry.
const PINNED: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
const SHARED: u32 = PINNED | FILE_SHARE_DELETE;
const FOLDER: u32 = FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | READ_CONTROL;

/// `IsReparseTagNameSurrogate`: the entry stands for another one (symbolic link, junction, mount point).
const SURROGATE: u32 = 0x2000_0000;
const SYMLINK_TAG: u32 = 0xA000_000C;
const MOUNT_POINT_TAG: u32 = 0xA000_0003;
/// `IO_REPARSE_TAG_CLOUD` to `_CLOUD_F`: a file of OneDrive and the like, which Windows usually
/// shows to a program without any tag.
const CLOUD_TAG: u32 = 0x9000_001A;
const CLOUD_MASK: u32 = 0xFFFF_0FFF;

/// What the store keeps before the reparse data of a link: Windows has two kinds.
const LINK_TO_FOLDER: &[u8] = b"windows link, folder\n";
const LINK_TO_FILE: &[u8] = b"windows link, file__\n";

fn done(status: i32) -> Result<()> {
    if status >= 0 {
        return Ok(());
    }
    // SAFETY: a plain conversion of a number.
    Err(Error::from_raw_os_error(
        unsafe { RtlNtStatusToDosError(status) } as i32,
    ))
}

fn raw(file: &File) -> HANDLE {
    file.as_raw_handle() as HANDLE
}

fn is_error(e: &Error, code: u32) -> bool {
    e.raw_os_error() == Some(code as i32)
}

// Names. The store keeps them as UTF-8. A name with half a surrogate pair, which NTFS allows, is kept
// in the same scheme with three bytes for the half (WTF-8), so that it comes back as it was.

fn encode(wide: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(wide.len());
    for unit in char::decode_utf16(wide.iter().copied()) {
        match unit {
            Ok(c) => out.extend(c.encode_utf8(&mut [0; 4]).as_bytes()),
            Err(half) => {
                let half = half.unpaired_surrogate();
                out.extend([
                    0xE0 | (half >> 12) as u8,
                    0x80 | (half >> 6 & 0x3F) as u8,
                    0x80 | (half & 0x3F) as u8,
                ]);
            }
        }
    }
    out
}

/// `None` for bytes that [`encode`] never writes.
fn decode(bytes: &[u8]) -> Option<Vec<u16>> {
    let mut wide = Vec::with_capacity(bytes.len());
    let mut rest = bytes;
    while !rest.is_empty() {
        let (good, bad) = match std::str::from_utf8(rest) {
            Ok(text) => (text, &[][..]),
            Err(e) => {
                let (good, bad) = rest.split_at(e.valid_up_to());
                (std::str::from_utf8(good).ok()?, bad)
            }
        };
        wide.extend(good.encode_utf16());
        let Some((half, after)) = bad.split_first_chunk::<3>() else {
            if bad.is_empty() {
                break;
            }
            return None;
        };
        let [0xED, b @ 0xA0..=0xBF, c @ 0x80..=0xBF] = *half else {
            return None;
        };
        wide.push(0xD000 | u16::from(b & 0x3F) << 6 | u16::from(c & 0x3F));
        rest = after;
    }
    // Two halves side by side are one character, which is written in one way only.
    (encode(&wide) == bytes).then_some(wide)
}

pub(crate) fn name(bytes: &[u8]) -> Cow<'_, OsStr> {
    // Names are checked when a path is made, and an empty one opens nothing.
    Cow::Owned(OsString::from_wide(&decode(bytes).unwrap_or_default()))
}

pub(crate) fn name_bytes(name: &OsStr) -> Cow<'_, [u8]> {
    Cow::Owned(encode(&name.encode_wide().collect::<Vec<_>>()))
}

/// The bytes of a path below the desk folder, `/` between its names.
pub(crate) fn path_bytes(path: &Path) -> Cow<'_, [u8]> {
    let parts: Vec<_> = path
        .components()
        .map(|part| name_bytes(part.as_os_str()).into_owned())
        .collect();
    Cow::Owned(parts.join(&b'/'))
}

/// One name of one entry: no separator, and no `:`, which names a stream of a file.
pub(crate) fn valid_name(bytes: &[u8]) -> bool {
    !bytes.iter().any(|b| matches!(b, b'\\' | b'/' | b':' | 0)) && decode(bytes).is_some()
}

fn single(name: &OsStr) -> Result<Vec<u16>> {
    let wide: Vec<u16> = name.encode_wide().collect();
    let separates = |unit: &u16| [b'\\', b'/', b':', 0].iter().any(|b| *unit == u16::from(*b));
    let dots = wide.len() <= 2 && wide.iter().all(|unit| *unit == u16::from(b'.'));
    if dots || wide.iter().any(separates) {
        return Err(Error::from(ErrorKind::InvalidFilename));
    }
    Ok(wide)
}

/// The real path, in the plain form (`C:\…`) where that names the same entry: Git does not take the
/// `\\?\` form for its folders.
pub(crate) fn canonicalize(path: &Path) -> Result<PathBuf> {
    let real = std::fs::canonicalize(path)?;
    let mut parts = real.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Ok(real);
    };
    let Prefix::VerbatimDisk(letter) = prefix.kind() else {
        return Ok(real);
    };
    let mut plain = PathBuf::from(format!("{}:\\", char::from(letter)));
    for part in parts {
        match part {
            Component::RootDir => {}
            // A trailing dot or space is dropped from the plain form.
            Component::Normal(name)
                if !matches!(name.as_encoded_bytes().last(), Some(b'.' | b' ')) =>
            {
                plain.push(name);
            }
            _ => return Ok(real),
        }
    }
    Ok(plain)
}

/// The letter of a drive, in either form.
pub(crate) fn drive(prefix: std::path::PrefixComponent) -> Option<u8> {
    match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => Some(letter.to_ascii_uppercase()),
        _ => None,
    }
}

/// Opens or makes the entry `name` of `dir` itself, never what it leads to.
fn entry(dir: &File, name: &OsStr, access: u32, share: u32, make: u32, how: u32) -> Result<File> {
    entry_with(dir, name, access, share, make, how, null())
}

fn entry_with(
    dir: &File,
    name: &OsStr,
    access: u32,
    share: u32,
    make: u32,
    how: u32,
    rights: *const SECURITY_DESCRIPTOR,
) -> Result<File> {
    open_in(dir, &mut single(name)?, access, share, make, how, rights)
}

/// Opens `wide` relative to an open folder, or a stream of an open file by `:name:type`.
fn open_in(
    base: &File,
    wide: &mut [u16],
    access: u32,
    share: u32,
    make: u32,
    how: u32,
    rights: *const SECURITY_DESCRIPTOR,
) -> Result<File> {
    let bytes =
        u16::try_from(wide.len() * 2).map_err(|_| Error::from(ErrorKind::InvalidFilename))?;
    if bytes == 0 {
        // An empty name would open the folder itself again.
        return Err(Error::from(ErrorKind::InvalidFilename));
    }
    let unicode = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: wide.as_mut_ptr(),
    };
    let what = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: raw(base),
        ObjectName: &unicode,
        Attributes: ANY_CASE,
        SecurityDescriptor: rights.cast(),
        SecurityQualityOfService: null(),
    };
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
            FILE_ATTRIBUTE_NORMAL,
            share,
            make,
            how | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            null(),
            0,
        ))?;
        Ok(File::from_raw_handle(handle as *mut c_void))
    }
}

/// Tries again for half a second what a scanner or an indexer may be in the way of.
fn patient<T>(mut work: impl FnMut() -> Result<T>) -> Result<T> {
    for _ in 0..10 {
        match work() {
            Err(e) if is_error(&e, ERROR_SHARING_VIOLATION) || is_error(&e, ERROR_ACCESS_DENIED) => {
                std::thread::sleep(Duration::from_millis(50));
            }
            other => return other,
        }
    }
    work()
}

/// Windows fills some classes only on an 8-byte boundary, also where their structure asks for 4.
#[repr(C, align(8))]
struct Answer<T>(T);

fn info<T>(file: &File, class: FILE_INFO_BY_HANDLE_CLASS) -> Result<T> {
    // SAFETY: only called with the plain structure of `class`, which the system fills.
    unsafe {
        let mut found: Answer<T> = std::mem::zeroed();
        let size = size_of::<T>() as u32;
        if GetFileInformationByHandleEx(raw(file), class, (&raw mut found.0).cast(), size) == 0 {
            return Err(Error::last_os_error());
        }
        Ok(found.0)
    }
}

fn is_link(tag: u32) -> bool {
    tag & SURROGATE != 0
}

/// Seconds and nanoseconds of a time in steps of 100 ns.
fn time(steps: i64) -> (i64, i64) {
    (
        steps.div_euclid(10_000_000),
        steps.rem_euclid(10_000_000) * 100,
    )
}

pub(super) fn stat(file: &File) -> Result<Stamp> {
    let basic: FILE_BASIC_INFO = info(file, FileBasicInfo)?;
    let standard: FILE_STANDARD_INFO = info(file, FileStandardInfo)?;
    let id: FILE_ID_INFO = info(file, FileIdInfo)?;
    let folder = basic.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    let mut kind = if folder { DIRECTORY } else { REGULAR };
    if basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        let tag = info::<FILE_ATTRIBUTE_TAG_INFO>(file, FileAttributeTagInfo)?.ReparseTag;
        if tag == SYMLINK_TAG || tag == MOUNT_POINT_TAG {
            kind = LINK;
        } else if is_link(tag) || tag & CLOUD_MASK != CLOUD_TAG {
            kind = OTHER;
        }
    }
    // On a folder the attribute is a hint for the shell and forbids nothing.
    let mode = match kind {
        DIRECTORY => 0o700,
        _ if basic.FileAttributes & FILE_ATTRIBUTE_READONLY != 0 => 0o400,
        _ => 0o600,
    };
    let ((changed, nanos), (modified, modified_nanos)) =
        (time(basic.ChangeTime), time(basic.LastWriteTime));
    Ok(Stamp {
        dev: id.VolumeSerialNumber,
        ino: u128::from_le_bytes(id.FileId.Identifier),
        mode: kind | mode,
        links: u64::from(standard.NumberOfLinks),
        // NTFS changes the size of a folder's index when it likes.
        size: if folder { 0 } else { standard.EndOfFile as u64 },
        changed,
        nanos,
        modified,
        modified_nanos,
    })
}

/// What `name` is, a link itself and not what it leads to.
pub(super) fn stat_at(dir: &File, name: &OsStr) -> Result<Stamp> {
    stat(&entry(dir, name, FILE_READ_ATTRIBUTES, SHARED, FILE_OPEN, 0)?)
}

/// The volume of an open file. A volume of another computer is refused: what a handle promises here
/// is not known of its server.
pub(super) fn mount_id(file: &File) -> std::result::Result<u64, UndoError> {
    match info::<FILE_REMOTE_PROTOCOL_INFO>(file, FileRemoteProtocolInfo) {
        Ok(_) => return Err(mount_error()),
        Err(e)
            if [ERROR_INVALID_PARAMETER, ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED]
                .iter()
                .any(|code| is_error(&e, *code)) => {}
        Err(e) => return Err(e.into()),
    }
    Ok(info::<FILE_ID_INFO>(file, FileIdInfo)?.VolumeSerialNumber)
}

pub(super) fn entry_mount(dir: &File, name: &OsStr) -> std::result::Result<u64, UndoError> {
    mount_id(&entry(dir, name, FILE_READ_ATTRIBUTES, SHARED, FILE_OPEN, 0)?)
}

fn folder(dir: &File, name: &OsStr, access: u32, share: u32) -> Result<File> {
    let found = entry(dir, name, access, share, FILE_OPEN, FILE_DIRECTORY_FILE)?;
    if stat(&found)?.kind() != FileType::Directory {
        return Err(Error::other("a link, not a folder"));
    }
    Ok(found)
}

pub(super) fn directory(parent: &File, name: &OsStr) -> Result<File> {
    folder(parent, name, FOLDER, SHARED)
}

/// As [`directory`], and the folder stays where it is while the handle lives.
pub(super) fn pin_directory(parent: &File, name: &OsStr) -> Result<File> {
    patient(|| folder(parent, name, FOLDER, PINNED))
}

fn open_path(path: &Path, share: u32) -> std::result::Result<File, UndoError> {
    let mut parts = path.components().peekable();
    let letter = match parts.next() {
        Some(Component::Prefix(prefix)) => drive(prefix).ok_or_else(mount_error)?,
        _ => return Err(changed()),
    };
    if parts.next() != Some(Component::RootDir) {
        return Err(changed());
    }
    let last = parts.peek().is_none();
    let mut dir = File::options()
        .access_mode(if last { FOLDER } else { FILE_READ_ATTRIBUTES })
        .share_mode(share)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(format!(r"\\?\{}:\", char::from(letter)))?;
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(changed());
        };
        // A user may not list every folder above their own.
        dir = if parts.peek().is_none() {
            folder(&dir, name, FOLDER, share)?
        } else {
            folder(&dir, name, FILE_READ_ATTRIBUTES, SHARED)?
        };
    }
    Ok(dir)
}

/// Opens a folder by its whole path, name by name from the root of its drive, through no link.
pub(super) fn open_root(path: &Path) -> std::result::Result<File, UndoError> {
    open_path(path, SHARED)
}

pub(super) fn pin_root(path: &Path) -> std::result::Result<File, UndoError> {
    open_path(path, PINNED)
}

/// The names in a folder, without `.` and `..`.
pub(super) fn names(dir: &File) -> Result<Vec<Vec<u8>>> {
    let mut found = Vec::new();
    let mut buffer = vec![0u64; 8 * 1024];
    let size = size_of_val(&buffer[..]) as u32;
    let mut class = FileFullDirectoryRestartInfo;
    loop {
        // SAFETY: the buffer is as long as said and aligned as the entries ask.
        if unsafe { GetFileInformationByHandleEx(raw(dir), class, buffer.as_mut_ptr().cast(), size) }
            == 0
        {
            let e = Error::last_os_error();
            return if is_error(&e, ERROR_NO_MORE_FILES) {
                Ok(found)
            } else {
                Err(e)
            };
        }
        class = FileFullDirectoryInfo;
        let mut at = buffer.as_ptr().cast::<u8>();
        loop {
            // SAFETY: the system wrote whole entries, each saying where the next one starts and how
            // long its name is.
            let (next, wide) = unsafe {
                let one = at.cast::<FILE_FULL_DIR_INFO>();
                let letters = (&raw const (*one).FileName).cast::<u16>();
                let length = (*one).FileNameLength as usize / 2;
                (
                    (*one).NextEntryOffset as usize,
                    std::slice::from_raw_parts(letters, length),
                )
            };
            let name = encode(wide);
            if !matches!(&name[..], b"." | b"..") {
                found.push(name);
            }
            if next == 0 {
                break;
            }
            // SAFETY: as above.
            at = unsafe { at.add(next) };
        }
    }
}

/// Opens a file to read it, never a link.
pub(super) fn open_file(dir: &File, name: &OsStr) -> Result<File> {
    let how = FILE_NON_DIRECTORY_FILE;
    let file = entry(dir, name, FILE_GENERIC_READ, SHARED, FILE_OPEN, how)?;
    if stat(&file)?.kind() != FileType::RegularFile {
        return Err(Error::other("a link, not a file"));
    }
    Ok(file)
}

/// Makes a file that nothing had, open to write. Its rights come from the folder: every caller's is
/// the private staging folder.
pub(super) fn create_file(dir: &File, name: &OsStr) -> Result<File> {
    let access = FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES | WRITE_DAC;
    entry(dir, name, access, SHARED, FILE_CREATE, FILE_NON_DIRECTORY_FILE)
}

// Named streams. A file can have more data than what a program reads by its name: the mark of a
// download (`Zone.Identifier`), and what other programs keep beside the text. A stream is listed and
// opened by the handle of its file, so its name leads to no other entry.

/// The type every stream here has, behind its name.
const DATA: &str = ":$DATA";

/// Ask the volume containing this open entry, including when the entry is a reparse point.
fn volume_has_named_streams(file: &File) -> Result<bool> {
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationByHandleW;
    use windows_sys::Win32::System::SystemServices::FILE_NAMED_STREAMS;

    let mut flags = 0;
    // SAFETY: file owns the handle, flags is writable, and all unused outputs are null.
    let read = unsafe {
        GetVolumeInformationByHandleW(
            raw(file), null_mut(), 0, null_mut(), null_mut(), &mut flags, null_mut(), 0,
        )
    };
    if read == 0 {
        return Err(Error::last_os_error());
    }
    Ok(flags & FILE_NAMED_STREAMS != 0)
}

fn query_stream_info(file: &File, buffer: &mut [u64]) -> Result<()> {
    #[cfg(test)]
    if let Some(code) = crate::snapshot::STREAM_QUERY_ERROR.get() {
        return Err(Error::from_raw_os_error(code));
    }
    let size = size_of_val(buffer) as u32;
    // SAFETY: the aligned buffer is writable for exactly size bytes.
    let read = unsafe {
        GetFileInformationByHandleEx(raw(file), FileStreamInfo, buffer.as_mut_ptr().cast(), size)
    };
    if read == 0 { Err(Error::last_os_error()) } else { Ok(()) }
}

/// The named streams of an open file, folder or link, each with its length.
pub(super) fn streams(file: &File) -> Result<Vec<(Vec<u8>, u64)>> {
    let mut buffer = vec![0u64; 512];
    loop {
        let e = match query_stream_info(file, &mut buffer) {
            Ok(()) => break,
            Err(error) => error,
        };
        if is_error(&e, ERROR_MORE_DATA) {
            buffer = vec![0; buffer.len() * 2];
            continue;
        }
        let unsupported = [ERROR_INVALID_PARAMETER, ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED]
            .iter()
            .any(|code| is_error(&e, *code));
        if is_error(&e, ERROR_HANDLE_EOF) || (unsupported && !volume_has_named_streams(file)?) {
            return Ok(Vec::new());
        }
        return Err(e);
    }
    let mut found = Vec::new();
    let mut at = buffer.as_ptr().cast::<u8>();
    loop {
        // SAFETY: the system wrote whole entries, each saying where the next one starts and how long
        // its name is.
        let (next, size, wide) = unsafe {
            let one = at.cast::<FILE_STREAM_INFO>();
            let letters = (&raw const (*one).StreamName).cast::<u16>();
            let length = (*one).StreamNameLength as usize / 2;
            (
                (*one).NextEntryOffset as usize,
                (*one).StreamSize as u64,
                std::slice::from_raw_parts(letters, length),
            )
        };
        let full = encode(wide);
        let name = full
            .strip_prefix(b":")
            .and_then(|rest| rest.strip_suffix(DATA.as_bytes()))
            .ok_or_else(|| Error::new(ErrorKind::InvalidData, "a stream of an unknown type"))?;
        // The one without a name is what every program reads.
        if !name.is_empty() {
            found.push((name.to_vec(), size));
        }
        if next == 0 {
            found.sort();
            return Ok(found);
        }
        // SAFETY: as above.
        at = unsafe { at.add(next) };
    }
}

/// [`streams`] of the entry `name` itself, a link and not what it leads to.
/// The named streams of a file, and whether one of them could not be read, which here is an error.
pub(super) fn file_streams(file: &File, _: u64) -> Result<(Vec<(Vec<u8>, u64)>, bool)> {
    Ok((streams(file)?, false))
}

pub(super) fn streams_at(dir: &File, name: &OsStr) -> Result<Vec<(Vec<u8>, u64)>> {
    streams(&entry(dir, name, FILE_READ_ATTRIBUTES, SHARED, FILE_OPEN, 0)?)
}

fn stream(file: &File, name: &[u8], access: u32, make: u32) -> Result<File> {
    if name.is_empty() || !valid_name(name) {
        return Err(Error::from(ErrorKind::InvalidFilename));
    }
    let name = decode(name).ok_or_else(|| Error::from(ErrorKind::InvalidFilename))?;
    let mut wide = vec![u16::from(b':')];
    wide.extend(name);
    wide.extend(DATA.encode_utf16());
    open_in(file, &mut wide, access, SHARED, make, FILE_NON_DIRECTORY_FILE, null())
}

/// Opens a named stream of an open file to read it.
pub(super) fn open_stream(file: &File, name: &[u8], _: u64) -> Result<File> {
    patient(|| stream(file, name, FILE_GENERIC_READ, FILE_OPEN))
}

/// Makes a named stream that the open file did not have, open to write.
pub(super) fn create_stream(file: &File, name: &[u8]) -> Result<File> {
    stream(file, name, FILE_GENERIC_WRITE, FILE_CREATE)
}

/// Makes a folder that nothing had, for this user alone.
pub(super) fn make_private_dir(dir: &File, name: &OsStr) -> Result<()> {
    make_private(dir, name, SHARED).map(drop)
}

/// Reads the reparse data of a link and puts its kind before it.
pub(super) fn read_link(dir: &File, name: &OsStr) -> Result<Vec<u8>> {
    let link = entry(dir, name, FILE_READ_ATTRIBUTES, SHARED, FILE_OPEN, 0)?;
    if stat(&link)?.kind() != FileType::Symlink {
        return Err(Error::other("no link"));
    }
    let folder = info::<FILE_BASIC_INFO>(&link, FileBasicInfo)?.FileAttributes
        & FILE_ATTRIBUTE_DIRECTORY
        != 0;
    let mut data = vec![0u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize];
    let mut got = 0u32;
    // SAFETY: the handle is open and the buffer as long as said.
    let read = unsafe {
        DeviceIoControl(
            raw(&link),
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
    let kind = if folder { LINK_TO_FOLDER } else { LINK_TO_FILE };
    Ok([kind, &data[..]].concat())
}

/// Makes the link the store kept as `kept`. Windows lets an ordinary user make a junction. A
/// symbolic link needs Developer Mode or the right to make one, and is an error without it.
pub(super) fn make_link(dir: &File, name: &OsStr, kept: &[u8]) -> Result<()> {
    let invalid = || Error::new(ErrorKind::InvalidData, "a stored link of an unknown kind");
    let (how, data) = match (
        kept.strip_prefix(LINK_TO_FOLDER),
        kept.strip_prefix(LINK_TO_FILE),
    ) {
        (Some(data), _) => (FILE_DIRECTORY_FILE, data),
        (_, Some(data)) => (FILE_NON_DIRECTORY_FILE, data),
        _ => return Err(invalid()),
    };
    let tag = data.first_chunk::<4>().map(|tag| u32::from_le_bytes(*tag));
    if !matches!(tag, Some(SYMLINK_TAG | MOUNT_POINT_TAG)) {
        return Err(invalid());
    }
    let access = FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | DELETE;
    let link = entry(dir, name, access, 0, FILE_CREATE, how)?;
    let mut got = 0u32;
    // SAFETY: the handle is open and the buffer as long as said.
    let made = unsafe {
        DeviceIoControl(
            raw(&link),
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
        remove(&link)?;
        return Err(e);
    }
    Ok(())
}

fn set(file: &File, class: i32, info: *const c_void, size: usize) -> Result<()> {
    // SAFETY: a plain structure the system fills.
    let mut answer: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is open, and `info` holds `size` bytes of the class.
    done(unsafe { NtSetInformationFile(raw(file), &mut answer, info, size as u32, class) })
}

/// Removes the name `file` was opened by.
fn remove(file: &File) -> Result<()> {
    let now = REMOVE_NOW;
    match set(file, DISPOSITION_EX, (&raw const now).cast(), size_of::<u32>()) {
        // A file system without it: the name goes when the last handle does.
        Err(e)
            if [ERROR_INVALID_PARAMETER, ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED]
                .iter()
                .any(|code| is_error(&e, *code)) =>
        {
            let yes = 1u8;
            set(file, DISPOSITION, (&raw const yes).cast(), 1)
        }
        other => other,
    }
}

/// Removes a file or a link.
pub(super) fn unlink(dir: &File, name: &OsStr) -> Result<()> {
    patient(|| {
        let access = DELETE | FILE_READ_ATTRIBUTES;
        let found = entry(dir, name, access, SHARED, FILE_OPEN, 0)?;
        if stat(&found)?.kind() == FileType::Directory {
            return Err(Error::from(ErrorKind::IsADirectory));
        }
        remove(&found)
    })
}

/// Removes one of several names of a file and says what the file is then. While a handle that was
/// opened by the removed name lives, NTFS still counts the name, so the file is found by its number.
pub(super) fn unlink_shared(dir: &File, name: &OsStr, file: Stamp) -> Result<Stamp> {
    unlink(dir, name)?;
    let id = FILE_ID_DESCRIPTOR {
        dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
        Type: ExtendedFileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 {
            ExtendedFileId: FILE_ID_128 {
                Identifier: file.ino.to_le_bytes(),
            },
        },
    };
    let how = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    // SAFETY: `dir` only names the volume, and the new handle has one owner.
    unsafe {
        let found = OpenFileById(raw(dir), &id, FILE_READ_ATTRIBUTES, SHARED, null(), how);
        if found == INVALID_HANDLE_VALUE {
            return Err(Error::last_os_error());
        }
        stat(&File::from_raw_handle(found as *mut c_void))
    }
}

/// Removes an empty folder.
pub(super) fn remove_dir(dir: &File, name: &OsStr) -> Result<()> {
    patient(|| remove(&folder(dir, name, DELETE | FILE_READ_ATTRIBUTES, SHARED)?))
}

/// Moves an entry to a name that nothing has. The entry is opened itself and named by handle, the
/// place it goes to by the handle of its folder.
pub(super) fn move_exclusive(
    from: &File,
    old: &OsStr,
    to: &File,
    new: &OsStr,
) -> std::result::Result<(), UndoError> {
    let new = single(new)?;
    let word = size_of::<usize>();
    // `FILE_RENAME_INFORMATION`: no replacing, the folder, the length of the name and the name.
    let mut info = vec![0usize; 3 + new.len().div_ceil(word / 2)];
    info[1] = raw(to) as usize;
    let start = info.as_mut_ptr().cast::<u8>();
    // SAFETY: the buffer has room for the length after two words and for the name behind it.
    unsafe {
        let length = start.add(2 * word);
        length.cast::<u32>().write((new.len() * 2) as u32);
        std::ptr::copy_nonoverlapping(new.as_ptr(), length.add(4).cast::<u16>(), new.len());
    }
    let size = (2 * word + 4 + new.len() * 2).max(3 * word);
    patient(|| {
        let access = DELETE | FILE_READ_ATTRIBUTES;
        let moved = entry(from, old, access, SHARED, FILE_OPEN, 0)?;
        set(&moved, RENAME, info.as_ptr().cast(), size)
    })?;
    Ok(())
}

/// Read-only or not: the one thing of a Unix mode that Windows has.
pub(super) fn set_mode(file: &File, mode: u32) -> Result<()> {
    let mut rights = file.metadata()?.permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    rights.set_readonly(mode & 0o200 == 0);
    file.set_permissions(rights)
}

/// Windows has no call for a folder. NTFS writes a new name to its journal before anything later,
/// and flushing any file writes the journal out.
pub(super) fn sync_dir(_: &File) -> Result<()> {
    Ok(())
}

/// Whether [`check_movable`] has a question about entries of this kind: here a program that has a
/// document open can forbid its move.
pub(super) fn asks_before_move(_: FileType) -> bool {
    true
}

/// An error when the entry could not be moved away now.
pub(super) fn check_movable(parent: &File, name: &OsStr) -> Result<()> {
    patient(|| entry(parent, name, DELETE, SHARED, FILE_OPEN, 0)).map(drop)
}

// Rights. Git's executable bit means nothing here, so the store uses it for the one thing it must
// know to give a file back as it was: whether the file had only the rights of its folder. Such a file
// takes the folder's again. Any other stays with this user and the system, never with more.

/// The mode a file of `dir` is stored with. `folders` says whether every folder from `dir` up to the
/// desk folder has only the rights of the one above.
pub(super) fn stored_mode(
    _: Stamp,
    dir: &File,
    file: &File,
    folders: bool,
) -> Result<&'static str> {
    Ok(if folders && has_folder_rights(dir, file)? {
        "100755"
    } else {
        "100644"
    })
}

/// Whether the access list of `child` is what a new entry of `dir` gets, no more and no less. A file
/// that was moved here keeps the list of the folder it was made in, so its flags alone do not tell.
pub(super) fn has_folder_rights(dir: &File, child: &File) -> Result<bool> {
    let access = Access::of(child)?;
    let above = Access::of(dir)?;
    let (Some(own), Some(given)) = (access.entries()?, above.entries()?) else {
        return Ok(false);
    };
    if access.is_protected()? || own.is_empty() || own.iter().any(|e| e.flags & INHERITED == 0) {
        return Ok(false);
    }
    let here = |list: &[Entry]| rights(list, |flags| flags & INHERIT_ONLY == 0);
    let to_files = |list: &[Entry]| rights(list, |flags| flags & TO_FILES != 0);
    let to_folders = |list: &[Entry]| rights(list, |flags| flags & TO_FOLDERS != 0);
    Ok(if stat(child)?.kind() == FileType::Directory {
        here(&own) == to_folders(&given)
            && to_folders(&own) == to_folders(&given)
            && to_files(&own) == to_files(&given)
    } else {
        here(&own) == to_files(&given)
    })
}

/// The entries that `which` picks by their flags: the kind, the rights and the account of each.
fn rights(list: &[Entry], which: impl Fn(u8) -> bool) -> BTreeSet<(u8, u32, Vec<u8>)> {
    list.iter()
        .filter(|entry| which(entry.flags))
        .map(|entry| (entry.kind, plain_rights(entry.rights), entry.who_bytes.clone()))
        .collect()
}

/// `MapGenericMask` for a file.
fn plain_rights(rights: u32) -> u32 {
    let mut plain = rights & !(GENERIC_ALL | GENERIC_READ | GENERIC_WRITE | GENERIC_EXECUTE);
    for (generic, means) in [
        (GENERIC_ALL, FILE_ALL_ACCESS),
        (GENERIC_READ, FILE_GENERIC_READ),
        (GENERIC_WRITE, FILE_GENERIC_WRITE),
        (GENERIC_EXECUTE, FILE_GENERIC_EXECUTE),
    ] {
        if rights & generic != 0 {
            plain |= means;
        }
    }
    plain
}

/// Gives a file of the staging folder the private list as its own. What it only inherits there would
/// pass for the rights of a folder once it has moved.
pub(super) fn set_private(file: &File) -> Result<()> {
    AccessList::private(&Account::current()?)?.give(file, PROTECTED_DACL_SECURITY_INFORMATION)
}

/// Gives a file or folder that was made in the staging folder the rights of the folder it is in now.
pub(super) fn take_folder_rights(dir: &File, name: &OsStr, expected: Stamp) -> Result<()> {
    let access = FILE_READ_ATTRIBUTES | READ_CONTROL | WRITE_DAC;
    let file = entry(dir, name, access, SHARED, FILE_OPEN, 0)?;
    let found = stat(&file)?;
    if (found.dev, found.ino) != (expected.dev, expected.ino) {
        return Err(Error::other("another entry has the name"));
    }
    let taken = AccessList::new()?
        .give(&file, UNPROTECTED_DACL_SECURITY_INFORMATION)
        .and_then(|()| has_folder_rights(dir, &file));
    if !matches!(taken, Ok(true)) {
        // Nobody could open it with an empty list, and any other is not what was meant.
        set_private(&file)?;
    }
    taken.map(drop)
}

/// `INHERITED_ACE`.
const INHERITED: u8 = 0x10;
/// `INHERIT_ONLY_ACE`: for what is made in the folder, not for the folder.
const INHERIT_ONLY: u8 = 0x08;
const TO_FILES: u8 = OBJECT_INHERIT_ACE as u8;
const TO_FOLDERS: u8 = CONTAINER_INHERIT_ACE as u8;
const ALLOWS: u8 = 0;
const DENIES: u8 = 1;
/// `INHERITED_ACE`: the entry came from the folder above.
const FROM_ABOVE: u8 = 0x10;
/// What an account may have that looks and starts programs, but changes nothing.
const LOOK: u32 = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE | GENERIC_READ | GENERIC_EXECUTE;

struct Entry {
    kind: u8,
    flags: u8,
    rights: u32,
    who: PSID,
    /// All of the entry behind its rights, to compare entries with.
    who_bytes: Vec<u8>,
}

/// The owner and the access list of an open file.
struct Access {
    owner: PSID,
    list: *mut ACL,
    /// What the two lead into.
    all: Freed,
}

/// Memory the system gave, given back.
struct Freed(*mut c_void);

impl Drop for Freed {
    fn drop(&mut self) {
        // SAFETY: it came from the system and is given back once.
        unsafe { LocalFree(self.0) };
    }
}

impl Access {
    fn of(file: &File) -> Result<Self> {
        let (mut owner, mut list, mut all) = (null_mut(), null_mut(), null_mut());
        // SAFETY: `owner` and `list` lead into `all`, which is kept with them.
        let said = unsafe {
            GetSecurityInfo(
                raw(file),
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

    fn is_protected(&self) -> Result<bool> {
        let (mut control, mut revision) = (0, 0);
        // SAFETY: the descriptor is valid while `all` is kept.
        if unsafe { GetSecurityDescriptorControl(self.all.0, &mut control, &mut revision) } == 0 {
            return Err(Error::last_os_error());
        }
        Ok(control & SE_DACL_PROTECTED != 0)
    }

    /// `None` without a list, which allows everything to everyone. `who` means something only in an
    /// entry that [`ALLOWS`].
    fn entries(&self) -> Result<Option<Vec<Entry>>> {
        if self.list.is_null() {
            return Ok(None);
        }
        let mut found = Vec::new();
        // SAFETY: the list is valid while `all` is kept, and every entry leads into it.
        unsafe {
            for at in 0..u32::from((*self.list).AceCount) {
                let mut entry = null_mut();
                if GetAce(self.list, at, &mut entry) == 0 {
                    return Err(Error::last_os_error());
                }
                let head = entry.cast::<ACE_HEADER>();
                let size = usize::from((*head).AceSize);
                let before = std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart);
                let who = entry.cast::<u8>().cast_const().add(before);
                let who_bytes = std::slice::from_raw_parts(who, size.saturating_sub(before));
                let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
                found.push(Entry {
                    kind: (*head).AceType,
                    flags: (*head).AceFlags,
                    rights: (*entry).Mask,
                    who: (&raw mut (*entry).SidStart).cast(),
                    who_bytes: who_bytes.to_vec(),
                });
            }
        }
        Ok(Some(found))
    }

    /// This user, the system or the administrators own it.
    fn is_trusted(&self, me: &Account) -> bool {
        !self.owner.is_null() && trusts(me, self.owner)
    }

    /// Only this user, the system and the administrators may change it or what it holds.
    fn others_only_look(&self, me: &Account) -> Result<bool> {
        Ok(self.entries()?.is_some_and(|entries| {
            entries.iter().all(|e| {
                e.kind == DENIES || (e.kind == ALLOWS && (e.rights & !LOOK == 0 || trusts(me, e.who)))
            })
        }))
    }

    /// This user owns it, nothing comes from the folder above, and the list names only this user and
    /// the system.
    fn is_private(&self, me: &Account) -> Result<bool> {
        if !me.is(self.owner) || !self.is_protected()? {
            return Ok(false);
        }
        let Some(entries) = self.entries()? else {
            return Ok(false);
        };
        let mine = |e: &Entry| e.kind == ALLOWS && e.rights == FILE_ALL_ACCESS && me.is(e.who);
        Ok(entries.iter().any(mine)
            && entries
                .iter()
                .all(|e| e.kind == ALLOWS && (me.is(e.who) || is_known(e.who, WinLocalSystemSid))))
    }
}

/// This user, the system or the administrators.
fn trusts(me: &Account, who: PSID) -> bool {
    me.is(who) || is_known(who, WinLocalSystemSid) || is_known(who, WinBuiltinAdministratorsSid)
}

fn is_known(who: PSID, known: i32) -> bool {
    // SAFETY: `who` is valid while its descriptor is kept.
    unsafe { IsWellKnownSid(who, known) != 0 }
}

/// The account this process runs as: a `TOKEN_USER` and the name it leads to.
struct Account(Box<[u64; 32]>);

impl Account {
    fn current() -> Result<Self> {
        let mut token: HANDLE = 0;
        let mut user = Box::new([0u64; 32]);
        // SAFETY: plain system calls; the token is closed by `File`, and the answer is as aligned as
        // the structure at its start asks.
        unsafe {
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(Error::last_os_error());
            }
            let _token = File::from_raw_handle(token as *mut c_void);
            let (to, size) = (user.as_mut_ptr().cast(), size_of_val(&*user) as u32);
            let mut used = 0;
            if GetTokenInformation(token, TokenUser, to, size, &mut used) == 0 {
                return Err(Error::last_os_error());
            }
        }
        Ok(Self(user))
    }

    fn sid(&self) -> PSID {
        // SAFETY: `current` filled it, and the name lies within the box, which does not move.
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    fn is(&self, who: PSID) -> bool {
        // SAFETY: `who` is valid while its descriptor is kept.
        !who.is_null() && unsafe { EqualSid(who, self.sid()) } != 0
    }
}

struct AccessList([u64; 128]);

impl AccessList {
    fn new() -> Result<Self> {
        let mut list = Self([0; 128]);
        let size = size_of_val(&list.0) as u32;
        // SAFETY: the buffer is as long as said.
        if unsafe { InitializeAcl(list.acl(), size, ACL_REVISION) } == 0 {
            return Err(Error::last_os_error());
        }
        Ok(list)
    }

    fn acl(&mut self) -> *mut ACL {
        self.0.as_mut_ptr().cast()
    }

    /// This user and the system, for the entry and all that is made in it.
    fn private(me: &Account) -> Result<Self> {
        let mut list = Self::new()?;
        let mut system = [0u64; 9];
        let mut size = size_of_val(&system) as u32;
        let below = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;
        // SAFETY: both accounts live until they are copied into the list, which has room for them.
        unsafe {
            let to = system.as_mut_ptr().cast();
            if CreateWellKnownSid(WinLocalSystemSid, null_mut(), to, &mut size) == 0 {
                return Err(Error::last_os_error());
            }
            for who in [me.sid(), to] {
                if AddAccessAllowedAceEx(list.acl(), ACL_REVISION, below, FILE_ALL_ACCESS, who) == 0
                {
                    return Err(Error::last_os_error());
                }
            }
        }
        Ok(list)
    }

    /// The list `now` without the right to change anything for others: they keep what they may read.
    fn others_look(now: &Access, me: &Account) -> Result<Self> {
        let entries = now.entries()?.unwrap_or_default();
        let mut list = Self::new()?;
        let (add, deny) = (AddAccessAllowedAceEx, AddAccessDeniedAceEx);
        let below = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;
        // SAFETY: every account leads into `now` or `me`, which outlive the calls, and the calls
        // refuse an entry the list has no room for.
        let full = unsafe {
            entries.iter().filter(|e| e.kind == DENIES).all(|e| {
                deny(list.acl(), ACL_REVISION, u32::from(e.flags & !FROM_ABOVE), e.rights, e.who) != 0
            }) && add(list.acl(), ACL_REVISION, below, FILE_ALL_ACCESS, me.sid()) != 0
                && entries.iter().filter(|e| e.kind == ALLOWS && !me.is(e.who)).all(|e| {
                    let rights = if trusts(me, e.who) { e.rights } else { e.rights & LOOK };
                    let flags = u32::from(e.flags & !FROM_ABOVE);
                    rights == 0 || add(list.acl(), ACL_REVISION, flags, rights, e.who) != 0
                })
        };
        if full { Ok(list) } else { Err(Error::last_os_error()) }
    }

    fn give(&mut self, file: &File, inherit: u32) -> Result<()> {
        let what = DACL_SECURITY_INFORMATION | inherit;
        // SAFETY: the handle is open and the list valid.
        let said = unsafe {
            SetSecurityInfo(
                raw(file),
                SE_FILE_OBJECT,
                what,
                null_mut(),
                null_mut(),
                self.acl(),
                null_mut(),
            )
        };
        if said == 0 {
            Ok(())
        } else {
            Err(Error::from_raw_os_error(said as i32))
        }
    }
}

/// Makes a folder with its private list from the first moment.
fn make_private(dir: &File, name: &OsStr, share: u32) -> Result<File> {
    const REVISION: u32 = 1;
    let me = Account::current()?;
    let mut list = AccessList::private(&me)?;
    // SAFETY: plain structures the system fills. The list, the account and the descriptor that names
    // them live until the folder is made.
    unsafe {
        let mut rights: SECURITY_DESCRIPTOR = std::mem::zeroed();
        let to = (&raw mut rights).cast();
        let only = SE_DACL_PROTECTED;
        if InitializeSecurityDescriptor(to, REVISION) == 0
            || SetSecurityDescriptorOwner(to, me.sid(), 0) == 0
            || SetSecurityDescriptorDacl(to, 1, list.acl(), 0) == 0
            || SetSecurityDescriptorControl(to, only, only) == 0
        {
            return Err(Error::last_os_error());
        }
        let access = FOLDER | FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY;
        entry_with(dir, name, access, share, FILE_CREATE, FILE_DIRECTORY_FILE, &rights)
    }
}

/// The folder that gets the stage may be one that others write in, as the root of a second drive is:
/// the stage has its own access list from the first moment, and its pin keeps it in its place.
pub(super) fn verify_stage_parent(_: &File) -> std::result::Result<(), UndoError> {
    Ok(())
}

pub(super) fn verify_stage(dir: &File) -> std::result::Result<(), UndoError> {
    if Access::of(dir)?.is_private(&Account::current()?)? {
        Ok(())
    } else {
        Err(unavailable_stage())
    }
}

fn unsafe_store(path: &Path, why: &str) -> UndoError {
    UndoError::UnsafeStore(format!("store path {} {why}", path.display()))
}

/// Opens or makes `<home>\desk\undo\<folder id>`. `undo` and what is below it get an access list for
/// this user and the system. In `desk` others may read, because sandboxed commands of other accounts
/// use the tools in it, but not write: between two runs they could put a folder of this user that they
/// may fill in the place of the store. All four stay pinned while the answer lives, so that no account that may write in
/// the upper two can put another folder in the place of the store.
pub(crate) fn private_store(
    home: &Path,
    folder_id: &str,
) -> std::result::Result<(PathBuf, Vec<File>), UndoError> {
    let me = Account::current()?;
    let refuse_link = |path: &Path, e: Error| match std::fs::symlink_metadata(path) {
        Ok(found) if found.is_symlink() => unsafe_store(path, "is a link"),
        Ok(found) if !found.is_dir() => unsafe_store(path, "is not a directory"),
        _ => UndoError::Io(e),
    };
    std::fs::create_dir_all(home).map_err(|e| refuse_link(home, e))?;
    let mut path = home.to_path_buf();
    let mut held = vec![pin_root(home)?];
    // An installer that runs as administrator leaves the folder to the administrators.
    let trusted = |dir: &File| -> Result<bool> { Ok(Access::of(dir)?.is_trusted(&me)) };
    if !trusted(&held[0])? {
        return Err(unsafe_store(home, "is owned by another user"));
    }
    for (name, private) in [("desk", false), ("undo", true), (folder_id, true)] {
        path.push(name);
        let name = OsStr::new(name);
        let above = &held[held.len() - 1];
        let made = if private {
            make_private(above, name, PINNED)
        } else {
            entry(above, name, FOLDER, PINNED, FILE_CREATE, FILE_DIRECTORY_FILE)
        };
        let dir = match made {
            Ok(dir) => dir,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                let access = if private { FOLDER | WRITE_DAC } else { FOLDER };
                patient(|| folder(above, name, access, PINNED)).map_err(|e| refuse_link(&path, e))?
            }
            Err(e) => return Err(e.into()),
        };
        if !private {
            if !trusted(&dir)? {
                return Err(unsafe_store(&path, "is owned by another user"));
            }
            if !Access::of(&dir)?.others_only_look(&me)? {
                folder(above, name, FOLDER | WRITE_DAC, PINNED)
                    .and_then(|dir| {
                        let mut list = AccessList::others_look(&Access::of(&dir)?, &me)?;
                        list.give(&dir, PROTECTED_DACL_SECURITY_INFORMATION)
                    })
                    .map_err(|_| unsafe_store(&path, "can be changed by other users"))?;
                if !Access::of(&dir)?.others_only_look(&me)? {
                    return Err(unsafe_store(&path, "can be changed by other users"));
                }
            }
        } else if !Access::of(&dir)?.is_private(&me)? {
            if !me.is(Access::of(&dir)?.owner) {
                return Err(unsafe_store(&path, "is owned by another user"));
            }
            AccessList::private(&me)?.give(&dir, PROTECTED_DACL_SECURITY_INFORMATION)?;
            if !Access::of(&dir)?.is_private(&me)? {
                return Err(unsafe_store(&path, "could not be made private"));
            }
        }
        held.push(dir);
    }
    Ok((path, held))
}

/// Opens the lock file of the store, never through a link.
pub(crate) fn open_lock(path: &Path) -> io::Result<File> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if stat(&file)?.kind() != FileType::RegularFile {
        return Err(Error::other("the lock of the undo store is a link"));
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::Foundation::ERROR_NOACCESS;

    use super::*;

    /// Windows answers 998 for this class where the buffer is off an 8-byte boundary. Where a build puts a
    /// value that asks for less is up to its stack, so buffers of bytes of sixteen sizes are asked with too.
    #[test]
    fn a_local_volume_is_recognised_wherever_the_stack_puts_the_answer() {
        let root = tempfile::tempdir().unwrap();
        let file = File::create(root.path().join("document.txt")).unwrap();
        let mut refused = Vec::new();
        macro_rules! ask {
            ($($bytes:literal)*) => {$(
                if let Err(e) = info::<[u8; $bytes]>(&file, FileRemoteProtocolInfo) {
                    if is_error(&e, ERROR_NOACCESS) {
                        refused.push($bytes);
                    }
                }
            )*};
        }
        ask!(116 117 118 119 120 121 122 123 124 125 126 127 128 129 130 131);
        let volume = mount_id(&file).map_err(|e| e.to_string());
        assert_eq!((refused, volume), (vec![], Ok(stat(&file).unwrap().dev)));
    }
}
