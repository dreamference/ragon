use std::fs::File;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{GENERIC_ALL, GENERIC_READ, GENERIC_WRITE, LocalFree, PSID};
use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
    GetTokenInformation, INHERIT_ONLY_ACE, IsValidSid, IsWellKnownSid, OWNER_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, SID, TOKEN_QUERY, TOKEN_USER, TokenUser, WinBuiltinAdministratorsSid,
    WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_APPEND_DATA, FILE_READ_DATA, FILE_WRITE_DATA, WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: this is the buffer allocated by GetSecurityInfo, or null.
        unsafe { LocalFree(self.0.cast()) };
    }
}

fn current_user() -> io::Result<Vec<usize>> {
    let mut token = 0;
    // SAFETY: the pseudo handle refers to this process and token is a valid out pointer.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcessToken returned a handle that must be closed.
    let token = unsafe { OwnedHandle::from_raw_handle(token as _) };
    let mut size = 0;
    let handle = token.as_raw_handle() as _;
    // SAFETY: a zero-length query reports the required buffer size.
    unsafe { GetTokenInformation(handle, TokenUser, null_mut(), 0, &mut size) };
    if (size as usize) < std::mem::size_of::<TOKEN_USER>() {
        return Err(io::Error::last_os_error());
    }
    let mut user = vec![0usize; (size as usize).div_ceil(std::mem::size_of::<usize>())];
    // SAFETY: the pointer-aligned buffer has room for size bytes.
    if unsafe { GetTokenInformation(handle, TokenUser, user.as_mut_ptr().cast(), size, &mut size) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(user)
}

/// Only the process user, SYSTEM, and Administrators may read, write, delete, or control this file.
pub(super) fn check_private(file: &File) -> io::Result<()> {
    let user = current_user()?;
    let mut descriptor = Descriptor(null_mut());
    let mut owner = null_mut();
    let mut acl: *mut ACL = null_mut();
    // SAFETY: the file handle was opened for reading (including READ_CONTROL). The owner and
    // ACL are views into the returned descriptor, which remains live throughout this function.
    let status = unsafe {
        GetSecurityInfo(
            file.as_raw_handle() as _,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor.0,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    if acl.is_null() || owner.is_null() {
        return Err(io::Error::other(
            "missing owner or discretionary access list",
        ));
    }

    // SAFETY: these SIDs and ACEs come from the live TokenUser and GetSecurityInfo buffers.
    // The ACE header identifies entries with the ACCESS_ALLOWED_ACE layout.
    unsafe {
        let user_sid = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let trusted = |sid: PSID| {
            EqualSid(sid, user_sid) != 0
                || IsWellKnownSid(sid, WinLocalSystemSid) != 0
                || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
        };
        if !trusted(owner) {
            return Err(io::Error::other("file has an untrusted owner"));
        }
        for index in 0..u32::from((*acl).AceCount) {
            let mut ace = null_mut();
            if GetAce(acl, index, &mut ace) == 0 {
                return Err(io::Error::last_os_error());
            }
            let header = &*ace.cast::<ACE_HEADER>();
            let kind = u32::from(header.AceType);
            if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 || kind == ACCESS_DENIED_ACE_TYPE
            {
                continue;
            }
            if kind != ACCESS_ALLOWED_ACE_TYPE {
                return Err(io::Error::other("unsupported access list entry"));
            }
            let sid_offset = std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart);
            let sid_header_size = std::mem::offset_of!(SID, SubAuthority);
            let size = usize::from(header.AceSize);
            if size < sid_offset + sid_header_size {
                return Err(io::Error::other("truncated access list entry"));
            }
            let grant = &*ace.cast::<ACCESS_ALLOWED_ACE>();
            let sid = (&raw const grant.SidStart).cast_mut();
            let sub_authorities =
                usize::from((&raw const (*sid.cast::<SID>()).SubAuthorityCount).read());
            if size < sid_offset + sid_header_size + sub_authorities * size_of::<u32>()
                || IsValidSid(sid.cast()) == 0
            {
                return Err(io::Error::other("invalid trustee in access list"));
            }
            let sensitive = FILE_READ_DATA
                | FILE_WRITE_DATA
                | FILE_APPEND_DATA
                | GENERIC_READ
                | GENERIC_WRITE
                | GENERIC_ALL
                | DELETE
                | WRITE_DAC
                | WRITE_OWNER;
            if grant.Mask & sensitive != 0 && !trusted(sid.cast()) {
                return Err(io::Error::other(
                    "access list grants another account read, write, delete, or control access",
                ));
            }
        }
    }
    Ok(())
}
