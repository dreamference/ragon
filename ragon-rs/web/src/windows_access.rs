//! Who can open one of the public page's own files on Windows: the form there of the owner and mode
//! checks made on unix. The owner and the access list are read from the opened handle, never from a
//! path, and an entry that cannot be judged refuses the file.

/// The local Administrators group and the system account, who can take any file on the machine.
const MACHINE: [&str; 2] = ["S-1-5-32-544", "S-1-5-18"];
/// `ACCESS_ALLOWED_ACE_TYPE`.
const ALLOW: u8 = 0;

/// Who may stand in a file's access list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Readers {
    /// This process's account alone.
    Own,
    /// This account, the administrators and the system.
    OwnAndMachine,
}

/// A file's owner, its access list as (entry type, account) and its number of names.
#[derive(Debug)]
struct Access {
    owner: String,
    /// None is a missing list: Windows lets everyone in.
    entries: Option<Vec<(u8, String)>>,
    links: u32,
}

/// `Err` with the reason when somebody `readers` does not name can open or own the file.
fn judge(access: &Access, account: &str, readers: Readers) -> Result<(), String> {
    let trusted = |sid: &str| sid == account || (readers == Readers::OwnAndMachine && MACHINE.contains(&sid));
    if access.links != 1 {
        return Err("the file has more than one name".into());
    }
    if !trusted(&access.owner) {
        return Err(format!("the file is owned by {}", access.owner));
    }
    let Some(entries) = &access.entries else { return Err("the file has no access list".into()) };
    for (kind, sid) in entries {
        if *kind != ALLOW {
            return Err(format!("an entry of type {kind} in the file's access list cannot be judged"));
        }
        if !trusted(sid) {
            return Err(format!("{sid} has access to the file"));
        }
    }
    Ok(())
}

/// Opens an existing file for reading and writing, changing nothing: opened itself when it is a link
/// (then refused), refused unless `readers` alone can open it, and not shared for delete, so that
/// nobody replaces it before the handle is dropped.
#[cfg(windows)]
pub(crate) fn open(path: &std::path::Path, readers: Readers) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(std::io::Error::other("not a private regular file"));
    }
    check(&file, readers)?;
    Ok(file)
}

/// Refuses `file` unless only `readers` own it and stand in its access list.
#[cfg(windows)]
pub(crate) fn check(file: &std::fs::File, readers: Readers) -> std::io::Result<()> {
    let access = system::access(file)?;
    judge(&access, &system::account()?, readers).map_err(std::io::Error::other)
}

#[cfg(windows)]
mod system {
    use std::fs::File;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree, PSID};
    use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, GetSecurityInfo, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, GetTokenInformation,
        OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    use super::{ALLOW, Access};

    /// The account as `S-1-…`.
    ///
    /// # Safety
    /// `sid` points to a valid SID.
    unsafe fn text(sid: PSID) -> io::Result<String> {
        let mut wide: *mut u16 = null_mut();
        // SAFETY: the caller's SID is valid; the text is NUL-terminated, read once and freed once.
        unsafe {
            if ConvertSidToStringSidW(sid, &mut wide) == 0 {
                return Err(io::Error::last_os_error());
            }
            let length = (0..).take_while(|&at| *wide.add(at) != 0).count();
            let value = String::from_utf16_lossy(std::slice::from_raw_parts(wide, length));
            LocalFree(wide.cast());
            Ok(value)
        }
    }

    struct Descriptor(PSECURITY_DESCRIPTOR);
    impl Drop for Descriptor {
        fn drop(&mut self) {
            // SAFETY: allocated by GetSecurityInfo (or null), freed once.
            unsafe { LocalFree(self.0) };
        }
    }

    pub(super) fn access(file: &File) -> io::Result<Access> {
        let handle = file.as_raw_handle() as HANDLE;
        // SAFETY: plain data, for which zero is a valid value.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: the handle is open and `info` is valid for the call.
        if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let (mut owner, mut list): (PSID, *mut ACL) = (null_mut(), null_mut());
        let mut descriptor = Descriptor(null_mut());
        // SAFETY: every out pointer is valid; `owner` and `list` point into the descriptor, which
        // lives to the end of this function.
        let status = unsafe {
            GetSecurityInfo(
                handle,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut list,
                null_mut(),
                &mut descriptor.0,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        if owner.is_null() {
            return Err(io::Error::other("the file has no owner"));
        }
        // SAFETY: the owner is a valid SID inside the descriptor.
        let owner = unsafe { text(owner)? };
        if list.is_null() {
            return Ok(Access { owner, entries: None, links: info.nNumberOfLinks });
        }
        let mut entries = Vec::new();
        // SAFETY: the system returned a valid list. GetAce gives an entry inside it, whose header
        // tells its type; an allow entry holds a valid SID at `SidStart`. Others are not read.
        unsafe {
            for index in 0..u32::from((*list).AceCount) {
                let mut entry = null_mut();
                if GetAce(list, index, &mut entry) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let kind = (*entry.cast::<ACE_HEADER>()).AceType;
                let sid = if kind == ALLOW {
                    text(std::ptr::addr_of_mut!((*entry.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast())?
                } else {
                    String::new()
                };
                entries.push((kind, sid));
            }
        }
        Ok(Access { owner, entries: Some(entries), links: info.nNumberOfLinks })
    }

    /// The account this process runs as.
    pub(super) fn account() -> io::Result<String> {
        struct Token(HANDLE);
        impl Drop for Token {
            fn drop(&mut self) {
                // SAFETY: opened by OpenProcessToken, closed once.
                unsafe { CloseHandle(self.0) };
            }
        }
        let mut token = Token(0);
        // SAFETY: the process's pseudo handle needs no closing; `token` is a valid out pointer.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token.0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // A TOKEN_USER and the longest SID (68 bytes) fit; u64 keeps the structure aligned.
        let mut buffer = [0u64; 32];
        let mut used = 0;
        // SAFETY: the buffer has the length given; on success it holds a TOKEN_USER whose SID
        // points into it.
        unsafe {
            let size = std::mem::size_of_val(&buffer) as u32;
            if GetTokenInformation(token.0, TokenUser, buffer.as_mut_ptr().cast(), size, &mut used) == 0 {
                return Err(io::Error::last_os_error());
            }
            text((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "S-1-5-80-1-2-3-4-5";
    const USERS: &str = "S-1-5-32-545";

    fn access(owner: &str, accounts: &[&str]) -> Access {
        Access { owner: owner.into(), entries: Some(accounts.iter().map(|sid| (ALLOW, sid.to_string())).collect()), links: 1 }
    }

    #[test]
    fn a_file_of_this_account_alone_passes_for_both() {
        for readers in [Readers::Own, Readers::OwnAndMachine] {
            judge(&access(ME, &[ME]), ME, readers).unwrap();
        }
    }

    #[test]
    fn the_machines_accounts_pass_only_where_they_are_named() {
        for file in [access(ME, &[ME, MACHINE[0], MACHINE[1]]), access(MACHINE[0], &[ME])] {
            judge(&file, ME, Readers::OwnAndMachine).unwrap();
            assert!(judge(&file, ME, Readers::Own).is_err(), "{file:?}");
        }
    }

    #[test]
    fn a_foreign_account_an_odd_entry_a_missing_list_and_a_second_name_are_refused() {
        let odd = Access { entries: Some(vec![(ALLOW, ME.into()), (9, String::new())]), ..access(ME, &[]) };
        let open = Access { entries: None, ..access(ME, &[]) };
        let linked = Access { links: 2, ..access(ME, &[ME]) };
        for file in [access(ME, &[ME, USERS]), access(USERS, &[ME]), odd, open, linked] {
            for readers in [Readers::Own, Readers::OwnAndMachine] {
                assert!(judge(&file, ME, readers).is_err(), "{file:?}");
            }
        }
    }
}
