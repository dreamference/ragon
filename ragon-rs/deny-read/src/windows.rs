//! The Windows calls behind the decisions in lib.rs. Every change goes through one open handle, so it
//! reaches the object whose identity was checked even if its path is replaced meanwhile.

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
use std::ptr::null;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::GENERIC_ALL;
use windows_sys::Win32::Foundation::GENERIC_READ;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Foundation::WAIT_ABANDONED;
use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
use windows_sys::Win32::Security::ACCESS_DENIED_ACE;
use windows_sys::Win32::Security::ACL;
use windows_sys::Win32::Security::ACL_SIZE_INFORMATION;
use windows_sys::Win32::Security::AclSizeInformation;
use windows_sys::Win32::Security::AddAccessDeniedAceEx;
use windows_sys::Win32::Security::AddAce;
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows_sys::Win32::Security::Authorization::GetSecurityInfo;
use windows_sys::Win32::Security::Authorization::SE_FILE_OBJECT;
use windows_sys::Win32::Security::Authorization::SetSecurityInfo;
use windows_sys::Win32::Security::CONTAINER_INHERIT_ACE;
use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
use windows_sys::Win32::Security::DeleteAce;
use windows_sys::Win32::Security::EqualSid;
use windows_sys::Win32::Security::GetAce;
use windows_sys::Win32::Security::GetAclInformation;
use windows_sys::Win32::Security::GetLengthSid;
use windows_sys::Win32::Security::INHERIT_ONLY_ACE;
use windows_sys::Win32::Security::INHERITED_ACE;
use windows_sys::Win32::Security::InitializeAcl;
use windows_sys::Win32::Security::NO_PROPAGATE_INHERIT_ACE;
use windows_sys::Win32::Security::OBJECT_INHERIT_ACE;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION;
use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
use windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_READ;
use windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_WRITE;
use windows_sys::Win32::Storage::FileSystem::FILE_ID_INFO;
use windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::FILE_READ_DATA;
use windows_sys::Win32::Storage::FileSystem::FileIdInfo;
use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;
use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandleEx;
use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
use windows_sys::Win32::Storage::FileSystem::READ_CONTROL;
use windows_sys::Win32::Storage::FileSystem::VOLUME_NAME_NONE;
use windows_sys::Win32::Storage::FileSystem::WRITE_DAC;
use windows_sys::Win32::Storage::FileSystem::WRITE_OWNER;
use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
use windows_sys::Win32::System::JobObjects::CreateJobObjectW;
use windows_sys::Win32::System::JobObjects::JOBOBJECT_BASIC_ACCOUNTING_INFORMATION;
use windows_sys::Win32::System::JobObjects::JobObjectBasicAccountingInformation;
use windows_sys::Win32::System::JobObjects::QueryInformationJobObject;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::CreateMutexExW;
use windows_sys::Win32::System::Threading::ReleaseMutex;
use windows_sys::Win32::System::Threading::ResumeThread;
use windows_sys::Win32::System::Threading::WaitForSingleObject;

use crate::Crew;
use crate::Denial;
use crate::Lease;
use crate::Os;

const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
const ACCESS_DENIED_ACE_TYPE: u8 = 1;
const ACCESS_DENIED_OBJECT_ACE_TYPE: u8 = 6;
const ACCESS_DENIED_CALLBACK_ACE_TYPE: u8 = 10;
const ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE: u8 = 12;
/// What Ragon denies: reads, and taking ownership. `icacls`, Explorer and Codex deny reads without
/// the second, so an entry with exactly these rights is Ragon's.
const OURS: u32 = FILE_GENERIC_READ | WRITE_OWNER;
/// Held for each change of an access list, by every home and user of this PC: two of them that read
/// and write one list at the same time would lose an entry.
const CHANGING: &str = r"Global\RagonDenyRead";
const CHANGING_WAIT_MS: u32 = 30_000;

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

fn uptime() -> u64 {
    // SAFETY: no arguments.
    unsafe { GetTickCount64() }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// A job object that no process in it can leave: it gives none the right to.
struct Job(OwnedHandle);

impl Crew for Job {
    fn gone(&self) -> bool {
        // SAFETY: plain data of the size given, for an open job.
        unsafe {
            let mut now: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = zeroed();
            QueryInformationJobObject(
                self.0.as_raw_handle() as HANDLE,
                JobObjectBasicAccountingInformation,
                (&raw mut now).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                null_mut(),
            ) != 0
                && now.ActiveProcesses == 0
        }
    }
}

impl Lease {
    /// [`Lease::begin_at`] on this machine.
    pub fn begin(codex_home: &Path, paths: &[PathBuf]) -> io::Result<Option<Self>> {
        Self::begin_at(codex_home, paths, uptime())
    }

    /// Puts a process that was made suspended into a job of its own and lets it run: from here on
    /// everything it starts is known. On an error it has not run, and the caller ends it.
    ///
    /// The handles are the ones `CreateProcess…` returned.
    pub fn contain(&self, process: HANDLE, thread: HANDLE) -> io::Result<()> {
        // SAFETY: no attributes and no name; the handle is owned as soon as it is there.
        let job = unsafe {
            let job = CreateJobObjectW(null(), null());
            if job == 0 {
                return Err(io::Error::last_os_error());
            }
            OwnedHandle::from_raw_handle(job as _)
        };
        // SAFETY: two open handles.
        check(unsafe { AssignProcessToJobObject(job.as_raw_handle() as HANDLE, process) })?;
        self.runs(Box::new(Job(job)))?;
        // SAFETY: an open thread.
        if unsafe { ResumeThread(thread) } == u32::MAX { Err(io::Error::last_os_error()) } else { Ok(()) }
    }
}

struct Windows {
    psid: *mut c_void,
}

struct Object {
    file: File,
    folder: bool,
}

/// An entry of an access list. Whom it is for is told for a plain entry only.
struct Entry {
    index: u32,
    denies: bool,
    for_us: bool,
    flags: u32,
    mask: u32,
}

/// An access list in memory of our own, aligned as Windows wants it.
#[derive(Clone, PartialEq)]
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

    /// Writes this list in the place of `old`, unless somebody changed that meanwhile.
    fn replace(&mut self, old: &List, object: &Object) -> io::Result<()> {
        if List::read(object)? != *old {
            return Err(io::Error::other("its permissions are being changed by another program"));
        }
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
        if code == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(code as i32)) }
    }

    /// The entries that apply to the object itself, in their order.
    fn entries(&mut self, psid: *mut c_void) -> io::Result<Vec<Entry>> {
        let mut found = Vec::new();
        // SAFETY: GetAce checks the index. Every entry has a header and, for those of a file, a mask at
        // the same place; the SID is looked at only where the type says that it follows the mask.
        unsafe {
            for index in 0..u32::from((*self.acl()).AceCount) {
                let mut entry = null_mut();
                check(GetAce(self.acl(), index, &mut entry))?;
                let entry = entry.cast::<ACCESS_DENIED_ACE>();
                let kind = (*entry).Header.AceType;
                let flags = u32::from((*entry).Header.AceFlags);
                if flags & INHERIT_ONLY_ACE != 0 {
                    continue;
                }
                let plain = kind == ACCESS_DENIED_ACE_TYPE || kind == ACCESS_ALLOWED_ACE_TYPE;
                found.push(Entry {
                    index,
                    denies: matches!(
                        kind,
                        ACCESS_DENIED_ACE_TYPE
                            | ACCESS_DENIED_OBJECT_ACE_TYPE
                            | ACCESS_DENIED_CALLBACK_ACE_TYPE
                            | ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE
                    ),
                    for_us: plain && EqualSid(std::ptr::addr_of_mut!((*entry).SidStart).cast(), psid) != 0,
                    flags,
                    mask: (*entry).Mask,
                });
            }
        }
        Ok(found)
    }
}

impl Object {
    /// The flags of the entry: on a folder it also covers what is made in it later.
    fn flags(&self) -> u32 {
        if self.folder { OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE } else { 0 }
    }
}

/// The one place at a time where an access list is changed. Freed with its thread at the latest.
struct Changing(OwnedHandle);

impl Drop for Changing {
    fn drop(&mut self) {
        // SAFETY: the mutex is open and this thread has it.
        unsafe { ReleaseMutex(self.0.as_raw_handle() as HANDLE) };
    }
}

impl Windows {
    /// Waits until no other Ragon of this PC changes an access list. The sandbox may not have the lock.
    fn changing(&self) -> io::Result<Changing> {
        let mut text = null_mut();
        let mut descriptor = null_mut();
        // SAFETY: Windows allocates both, and both are freed after their last use.
        let mutex = unsafe {
            check(ConvertSidToStringSidW(self.psid, &mut text))?;
            let length = (0..).take_while(|at| *text.add(*at) != 0).count();
            let sandbox = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text as _);
            // To wait for it and to release it, for whoever is logged on but the sandbox.
            let rights = wide(&format!("D:P(D;;GA;;;{sandbox})(A;;0x100001;;;AU)(A;;GA;;;SY)(A;;GA;;;BA)"));
            check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                rights.as_ptr(),
                1,
                &mut descriptor,
                null_mut(),
            ))?;
            let attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let mutex = CreateMutexExW(&attributes, wide(CHANGING).as_ptr(), 0, 0x0010_0001);
            let error = io::Error::last_os_error();
            LocalFree(descriptor as _);
            if mutex == 0 {
                return Err(error);
            }
            OwnedHandle::from_raw_handle(mutex as _)
        };
        // SAFETY: an open mutex.
        match unsafe { WaitForSingleObject(mutex.as_raw_handle() as HANDLE, CHANGING_WAIT_MS) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Changing(mutex)),
            WAIT_TIMEOUT => Err(io::ErrorKind::TimedOut.into()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    /// Whether this is an entry as [`Os::add`] makes it.
    fn ours(object: &Object, entry: &Entry) -> bool {
        entry.denies && entry.for_us && entry.flags == object.flags() && entry.mask == OURS
    }
}

impl Os for Windows {
    type Object = Object;

    fn open(&self, path: &Path) -> io::Result<Object> {
        let open = |access| File::options().access_mode(access).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path);
        // Read-only is enough for a denial that is already there.
        let file = open(READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES)
            .or_else(|_| open(READ_CONTROL | FILE_READ_ATTRIBUTES))?;
        let mut buffer = [0_u16; 2];
        // SAFETY: the handle is open and the buffer has the length given.
        let length = unsafe {
            GetFinalPathNameByHandleW(file.as_raw_handle() as HANDLE, buffer.as_mut_ptr(), 2, VOLUME_NAME_NONE)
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
                return Ok(format!("{:x}:{:x}", id.VolumeSerialNumber, u128::from_le_bytes(id.FileId.Identifier)));
            }
            // File systems without the long number.
            let mut old: BY_HANDLE_FILE_INFORMATION = zeroed();
            check(GetFileInformationByHandle(handle, &mut old))?;
            Ok(format!("{:x}:{:x}:{:x}", old.dwVolumeSerialNumber, old.nFileIndexHigh, old.nFileIndexLow))
        }
    }

    fn denial(&self, object: &Object) -> io::Result<Denial> {
        let mut found = Denial::default();
        let mut allowed = false;
        for entry in List::read(object)?.entries(self.psid)? {
            let ours = Self::ours(object, &entry);
            found.ours += usize::from(ours);
            if !entry.denies {
                // For whom does not matter: Windows stops at the first entry that decides.
                allowed = true;
            } else if !allowed
                && entry.for_us
                && entry.flags & (INHERITED_ACE | NO_PROPAGATE_INHERIT_ACE) == 0
                && entry.flags & object.flags() == object.flags()
                && entry.mask & (FILE_READ_DATA | GENERIC_READ | GENERIC_ALL) != 0
            {
                found.complete = true;
                found.by_others |= !ours;
            }
        }
        Ok(found)
    }

    fn add(&self, object: &Object) -> io::Result<()> {
        let _changing = self.changing()?;
        let mut old = List::read(object)?;
        let before = old.clone();
        // SAFETY: the new list has room for the old entries and one more, whose SID is valid.
        unsafe {
            let mut size: ACL_SIZE_INFORMATION = zeroed();
            let info = size_of::<ACL_SIZE_INFORMATION>() as u32;
            check(GetAclInformation(old.acl(), (&raw mut size).cast(), info, AclSizeInformation))?;
            let entry = size_of::<ACCESS_DENIED_ACE>() - size_of::<u32>() + GetLengthSid(self.psid) as usize;
            let mut new = List::new(size.AclBytesInUse as usize + entry);
            let bytes = (new.0.len() * 4) as u32;
            let revision = u32::from((*old.acl()).AclRevision);
            check(InitializeAcl(new.acl(), bytes, revision))?;
            // First, where Windows wants denials, and not merged into another entry: SetEntriesInAclW
            // may do that, and then the entry could not be taken off on its own.
            check(AddAccessDeniedAceEx(new.acl(), revision, object.flags(), OURS, self.psid))?;
            let entries = size.AclBytesInUse - size_of::<ACL>() as u32;
            if entries > 0 {
                let first = old.acl().add(1).cast::<c_void>();
                check(AddAce(new.acl(), revision, u32::MAX, first, entries))?;
            }
            new.replace(&before, object)
        }
    }

    fn remove(&self, object: &Object) -> io::Result<()> {
        let _changing = self.changing()?;
        let mut list = List::read(object)?;
        let before = list.clone();
        let Some(entry) = list.entries(self.psid)?.into_iter().find(|entry| Self::ours(object, entry)) else {
            return Err(io::Error::other("its entry is gone"));
        };
        // SAFETY: the index comes from this list.
        check(unsafe { DeleteAce(list.acl(), entry.index) })?;
        list.replace(&before, object)
    }

    fn guarded(&self, folder: &Path) -> io::Result<bool> {
        let mut allowed = false;
        for entry in List::read(&self.open(folder)?)?.entries(self.psid)? {
            allowed |= !entry.denies;
            if !allowed && entry.denies && entry.for_us && entry.mask & FILE_GENERIC_WRITE == FILE_GENERIC_WRITE {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn uptime(&self) -> u64 {
        uptime()
    }
}

#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;
