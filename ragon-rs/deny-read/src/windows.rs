//! The Windows calls behind [`crate::sync_with`]. Every change goes through one open handle, so it
//! reaches the object whose identity was checked even if its path is replaced meanwhile.

use crate::Denied;
use crate::Os;
use crate::Process;
use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::mem::size_of;
use std::mem::zeroed;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::io::FromRawHandle;
use std::os::windows::io::OwnedHandle;
use std::path::Path;
use std::path::PathBuf;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER;
use windows_sys::Win32::Foundation::ERROR_NO_MORE_FILES;
use windows_sys::Win32::Foundation::GENERIC_ALL;
use windows_sys::Win32::Foundation::GENERIC_READ;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Foundation::STILL_ACTIVE;
use windows_sys::Win32::Security::Authorization::GetSecurityInfo;
use windows_sys::Win32::Security::Authorization::SE_FILE_OBJECT;
use windows_sys::Win32::Security::Authorization::SetSecurityInfo;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::*;

const ACCESS_DENIED_ACE_TYPE: u8 = 1;

/// [`crate::sync_with`] on this machine.
///
/// # Safety
/// `psid` must point to a valid SID, the one `sid` spells out.
pub unsafe fn sync(
    codex_home: &Path,
    sid: &str,
    paths: &[PathBuf],
    psid: *mut c_void,
    note: &dyn Fn(&str),
) -> io::Result<Vec<PathBuf>> {
    crate::sync_with(&Windows { psid }, codex_home, sid, paths, note)
}

struct Windows {
    psid: *mut c_void,
}

struct Object {
    file: File,
    folder: bool,
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// An access list in memory of our own, aligned as Windows wants it.
struct List(Vec<u32>);

impl List {
    fn new(bytes: usize) -> Self {
        Self(vec![0; bytes.div_ceil(4)])
    }

    fn acl(&mut self) -> *mut ACL {
        self.0.as_mut_ptr().cast()
    }

    fn read(object: &Object) -> io::Result<Self> {
        let (mut acl, mut descriptor) = (null_mut(), null_mut());
        // SAFETY: the handle is open; the list is copied before its descriptor is freed.
        unsafe {
            let code = GetSecurityInfo(
                object.file.as_raw_handle() as HANDLE,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                &mut acl,
                null_mut(),
                &mut descriptor,
            );
            if code != 0 {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            let result = if acl.is_null() {
                // Everybody may do everything. A list with one denial in it would lock everybody out.
                Err(io::Error::other("it has no access list"))
            } else {
                let bytes = usize::from((*acl).AclSize);
                let mut list = Self::new(bytes);
                std::ptr::copy_nonoverlapping(acl.cast::<u8>(), list.acl().cast::<u8>(), bytes);
                Ok(list)
            };
            LocalFree(descriptor as _);
            result
        }
    }

    fn write(&mut self, object: &Object) -> io::Result<()> {
        // SAFETY: the handle is open and the list is valid; Windows updates what inherits from it.
        let code = unsafe {
            SetSecurityInfo(
                object.file.as_raw_handle() as HANDLE,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                self.acl(),
                null_mut(),
            )
        };
        if code == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(code as i32))
        }
    }

    /// The denials for `psid`: index, flags and mask.
    fn denials(&mut self, psid: *mut c_void) -> io::Result<Vec<(u32, u32, u32)>> {
        let mut found = Vec::new();
        // SAFETY: GetAce checks the index, and the type says which entry it is.
        unsafe {
            for index in 0..u32::from((*self.acl()).AceCount) {
                let mut entry = null_mut();
                check(GetAce(self.acl(), index, &mut entry))?;
                let entry = entry.cast::<ACCESS_DENIED_ACE>();
                if (*entry).Header.AceType == ACCESS_DENIED_ACE_TYPE
                    && EqualSid(std::ptr::addr_of_mut!((*entry).SidStart).cast(), psid) != 0
                {
                    found.push((index, u32::from((*entry).Header.AceFlags), (*entry).Mask));
                }
            }
        }
        Ok(found)
    }
}

impl Object {
    /// The flags of the entry: on a folder it also covers what is made in it later.
    fn flags(&self) -> u32 {
        if self.folder {
            OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
        } else {
            0
        }
    }
}

impl Os for Windows {
    type Object = Object;

    fn open(&self, path: &Path) -> io::Result<Object> {
        let open = |access| {
            File::options()
                .access_mode(access)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(path)
        };
        // Read-only is enough for a denial that is already there.
        let file = open(READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES)
            .or_else(|_| open(READ_CONTROL | FILE_READ_ATTRIBUTES))?;
        let mut buffer = [0_u16; 2];
        // SAFETY: the handle is open and the buffer has the length given.
        let length = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle() as HANDLE,
                buffer.as_mut_ptr(),
                2,
                VOLUME_NAME_NONE,
            )
        };
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        if length == 1 && buffer[0] == u16::from(b'\\') {
            return Err(io::Error::other("reads of a whole drive cannot be denied"));
        }
        let folder = file.metadata()?.is_dir();
        Ok(Object { file, folder })
    }

    fn identity(&self, object: &Object) -> io::Result<String> {
        let handle = object.file.as_raw_handle() as HANDLE;
        // SAFETY: the handle is open and both structures are plain data of the size given.
        unsafe {
            let mut id: FILE_ID_INFO = zeroed();
            let size = size_of::<FILE_ID_INFO>() as u32;
            if GetFileInformationByHandleEx(handle, FileIdInfo, (&raw mut id).cast(), size) != 0 {
                return Ok(format!(
                    "{:x}:{:x}",
                    id.VolumeSerialNumber,
                    u128::from_le_bytes(id.FileId.Identifier)
                ));
            }
            // File systems without the long number.
            let mut old: BY_HANDLE_FILE_INFORMATION = zeroed();
            check(GetFileInformationByHandle(handle, &mut old))?;
            Ok(format!(
                "{:x}:{:x}:{:x}",
                old.dwVolumeSerialNumber, old.nFileIndexHigh, old.nFileIndexLow
            ))
        }
    }

    fn denied(&self, object: &Object) -> io::Result<Denied> {
        let mut denied = Denied::No;
        for (_, flags, mask) in List::read(object)?.denials(self.psid)? {
            if flags & INHERIT_ONLY_ACE != 0
                || mask & (FILE_READ_DATA | GENERIC_READ | GENERIC_ALL) == 0
            {
                continue;
            }
            if flags & INHERITED_ACE == 0 && flags & object.flags() == object.flags() {
                return Ok(Denied::Explicit);
            }
            denied = Denied::Inherited;
        }
        Ok(denied)
    }

    fn add(&self, object: &Object) -> io::Result<()> {
        let mut old = List::read(object)?;
        // SAFETY: the new list has room for the old entries and one more, whose SID is valid.
        unsafe {
            let mut size: ACL_SIZE_INFORMATION = zeroed();
            let info = size_of::<ACL_SIZE_INFORMATION>() as u32;
            check(GetAclInformation(
                old.acl(),
                (&raw mut size).cast(),
                info,
                AclSizeInformation,
            ))?;
            let entry = size_of::<ACCESS_DENIED_ACE>() - size_of::<u32>()
                + GetLengthSid(self.psid) as usize;
            let mut new = List::new(size.AclBytesInUse as usize + entry);
            let bytes = (new.0.len() * 4) as u32;
            let revision = u32::from((*old.acl()).AclRevision);
            check(InitializeAcl(new.acl(), bytes, revision))?;
            // First, where Windows wants denials, and not merged into another entry: SetEntriesInAclW
            // may do that, and then the entry could not be taken off on its own.
            check(AddAccessDeniedAceEx(
                new.acl(),
                revision,
                object.flags(),
                FILE_GENERIC_READ,
                self.psid,
            ))?;
            let entries = size.AclBytesInUse - size_of::<ACL>() as u32;
            if entries > 0 {
                let first = old.acl().add(1).cast::<c_void>();
                check(AddAce(new.acl(), revision, u32::MAX, first, entries))?;
            }
            new.write(object)
        }
    }

    fn remove(&self, object: &Object) -> io::Result<bool> {
        let mut list = List::read(object)?;
        let ours = |&(_, flags, mask): &(u32, u32, u32)| {
            flags == object.flags() && mask == FILE_GENERIC_READ
        };
        let Some((index, ..)) = list.denials(self.psid)?.into_iter().find(ours) else {
            return Ok(false);
        };
        // SAFETY: the index comes from this list.
        check(unsafe { DeleteAce(list.acl(), index) })?;
        list.write(object)?;
        Ok(true)
    }

    fn processes(&self) -> io::Result<Vec<Process>> {
        // A process that ends between the listing and the question may have started another one that
        // the listing does not have, so the listing is taken again.
        for _ in 0..20 {
            if let Some(found) = self.listed()? {
                return Ok(found);
            }
        }
        Err(io::Error::other(
            "processes keep ending while they are listed",
        ))
    }
}

enum Answer {
    Runs(u64),
    Other,
    Ended,
    Refused,
}

impl Windows {
    fn listed(&self) -> io::Result<Option<Vec<Process>>> {
        let session = |pid| {
            let mut session = 0;
            // SAFETY: only writes the number.
            check(unsafe { ProcessIdToSessionId(pid, &mut session) }).map(|()| session)
        };
        let own = session(std::process::id())?;
        let mut found = Vec::new();
        // SAFETY: the snapshot stays open through the loop and the entry has its size set.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let _snapshot = OwnedHandle::from_raw_handle(snapshot as _);
            let mut entry: PROCESSENTRY32W = zeroed();
            entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            check(Process32FirstW(snapshot, &mut entry))?;
            loop {
                let pid = entry.th32ProcessID;
                let started = match self.ask(pid)? {
                    _ if pid == 0 => None,
                    Answer::Runs(started) => Some(started),
                    Answer::Other => None,
                    Answer::Ended => return Ok(None),
                    // Sandboxed commands start in the session of the program that starts them.
                    Answer::Refused => session(pid).map_or(true, |its| its == own).then_some(0),
                };
                if let Some(started) = started {
                    let end = entry
                        .szExeFile
                        .iter()
                        .position(|&unit| unit == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                    found.push(Process { pid, started, name });
                }
                if Process32NextW(snapshot, &mut entry) == 0 {
                    let error = io::Error::last_os_error();
                    return match error.raw_os_error() {
                        Some(code) if code == ERROR_NO_MORE_FILES as i32 => Ok(Some(found)),
                        _ => Err(error),
                    };
                }
            }
        }
    }

    /// Whether a process has the principal in its token.
    fn ask(&self, pid: u32) -> io::Result<Answer> {
        if pid == 0 {
            return Ok(Answer::Other);
        }
        // SAFETY: each handle is owned as soon as it is there; every structure has its size given.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process == 0 {
                let error = io::Error::last_os_error();
                return match error.raw_os_error().map(|code| code as u32) {
                    Some(ERROR_INVALID_PARAMETER) => Ok(Answer::Ended),
                    Some(ERROR_ACCESS_DENIED) => Ok(Answer::Refused),
                    _ => Err(error),
                };
            }
            let _process = OwnedHandle::from_raw_handle(process as _);
            let mut code = 0;
            if GetExitCodeProcess(process, &mut code) != 0 && code != STILL_ACTIVE as u32 {
                return Ok(Answer::Other);
            }
            let mut times = [zeroed(); 4];
            let [created, exited, kernel, user] = &mut times;
            check(GetProcessTimes(process, created, exited, kernel, user))?;
            let started =
                u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime);
            let mut token = 0;
            if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
                return Ok(Answer::Refused);
            }
            let _token = OwnedHandle::from_raw_handle(token as _);
            for class in [TokenUser, TokenGroups, TokenRestrictedSids] {
                let mut bytes = 0;
                GetTokenInformation(token, class, null_mut(), 0, &mut bytes);
                let mut buffer = vec![0_u64; (bytes as usize).div_ceil(8).max(1)];
                let room = (buffer.len() * 8) as u32;
                if GetTokenInformation(token, class, buffer.as_mut_ptr().cast(), room, &mut bytes)
                    == 0
                {
                    return Ok(Answer::Refused);
                }
                let has = if class == TokenUser {
                    EqualSid((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid, self.psid) != 0
                } else {
                    let groups = buffer.as_ptr().cast::<TOKEN_GROUPS>();
                    let first = std::ptr::addr_of!((*groups).Groups).cast::<SID_AND_ATTRIBUTES>();
                    (0..(*groups).GroupCount as usize)
                        .any(|at| EqualSid((*first.add(at)).Sid, self.psid) != 0)
                };
                if has {
                    return Ok(Answer::Runs(started));
                }
            }
            Ok(Answer::Other)
        }
    }
}

#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;
