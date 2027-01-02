//! The private endpoints (OBSERVABILITY O1): one per component, for the writer's own account only.
//!
//! Unix: `<component>.sock`, mode 0600, in a directory of mode 0700, and the peer's uid is read from
//! the kernel. Windows: a named pipe whose DACL names this account only, that refuses remote clients
//! and whose client's SID is read from its token. A peer that cannot be verified is refused.
//! Both sides never block the writer: accept and read say `WouldBlock`.

#[cfg(unix)]
pub(super) use unix::{connect, private_dir};
#[cfg(windows)]
pub(super) use windows::{
    client_sid, connect, only_this_account, only_this_account_writes, own_sid, pipe, private_dir,
};

#[cfg(unix)]
mod unix {
    use std::fs::{self, DirBuilder, Permissions};
    use std::io::{self, Write};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    /// A writer that takes nothing for this long is given up; the producer's queue fills meanwhile.
    const STALLED: Duration = Duration::from_secs(1);

    fn own_uid() -> u32 {
        // SAFETY: no arguments, cannot fail.
        unsafe { libc::geteuid() }
    }

    /// Makes `dir` this account's own directory of mode 0700, or says why it is not.
    pub fn private_dir(dir: &Path) -> io::Result<()> {
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        let found = fs::symlink_metadata(dir)?;
        if !found.is_dir() || found.uid() != own_uid() {
            return Err(io::Error::other(format!(
                "{} is not this account's own directory",
                dir.display()
            )));
        }
        fs::set_permissions(dir, Permissions::from_mode(0o700))
    }

    fn socket(dir: &Path, component: &str) -> PathBuf {
        dir.join(format!("{component}.sock"))
    }

    pub fn connect(dir: &Path, component: &str) -> io::Result<Box<dyn Write + Send>> {
        let stream = UnixStream::connect(socket(dir, component))?;
        stream.set_write_timeout(Some(STALLED))?;
        Ok(Box::new(stream))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_link_in_the_directorys_place_is_refused() {
            let home = tempfile::tempdir().unwrap();
            let (real, link) = (home.path().join("real"), home.path().join("telemetry"));
            fs::create_dir(&real).unwrap();
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(private_dir(&link).is_err());
        }
    }
}

#[cfg(windows)]
mod windows {
    use sha2::{Digest, Sha256};
    use std::fs::OpenOptions;
    use std::io::{self, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, BorrowedHandle};
    use std::path::Path;
    use std::ptr::null_mut;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_PIPE_BUSY, GENERIC_EXECUTE, GENERIC_READ, HANDLE, LocalFree, PSID,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce,
        GetTokenInformation, INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        RevertToSelf, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::{FILE_GENERIC_EXECUTE, FILE_GENERIC_READ};
    use windows_sys::Win32::System::Pipes::ImpersonateNamedPipeClient;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken,
    };

    struct Handle(HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: an open handle this type owns.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// The SID of the account a token stands for, as text.
    fn sid(token: &Handle) -> io::Result<String> {
        // u64 so the buffer has TOKEN_USER's alignment; a SID is at most 68 bytes.
        let mut buffer = [0u64; 16];
        let mut len = 0;
        // SAFETY: the buffer is aligned, of the size stated, and outlives the pointer read from it.
        unsafe {
            let size = size_of_val(&buffer) as u32;
            if GetTokenInformation(
                token.0,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                size,
                &mut len,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
            sid_text(user.User.Sid)
        }
    }

    /// # Safety
    /// `sid` points to a valid SID.
    unsafe fn sid_text(sid: PSID) -> io::Result<String> {
        let mut text = null_mut();
        // SAFETY: a valid SID; the text is NUL-terminated and freed once.
        unsafe {
            if ConvertSidToStringSidW(sid, &mut text) == 0 {
                return Err(io::Error::last_os_error());
            }
            let chars = (0..).take_while(|&i| *text.add(i) != 0).count();
            let out = String::from_utf16_lossy(std::slice::from_raw_parts(text, chars));
            LocalFree(text.cast());
            Ok(out)
        }
    }

    pub fn own_sid() -> io::Result<String> {
        let mut token = Handle(0 as HANDLE);
        // SAFETY: the pseudo handle of this process and an out-pointer.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token.0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        sid(&token)
    }

    /// The account at the other end. Windows allows it only once something was read from the pipe.
    pub fn client_sid(pipe: BorrowedHandle<'_>) -> io::Result<String> {
        // SAFETY: a connected server end; the thread takes its own identity back before going on,
        // and does not go on when it cannot.
        unsafe {
            if ImpersonateNamedPipeClient(pipe.as_raw_handle() as HANDLE) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut token = Handle(0 as HANDLE);
            let opened = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token.0);
            let error = io::Error::last_os_error();
            assert!(RevertToSelf() != 0, "still the pipe client's identity");
            if opened == 0 {
                return Err(error);
            }
            sid(&token)
        }
    }

    /// The pipe's name carries a digest of the directory, so two of them do not share an endpoint.
    pub fn pipe(dir: &Path, component: &str) -> String {
        let mut digest = Sha256::new();
        for unit in dir.as_os_str().encode_wide() {
            digest.update(unit.to_le_bytes());
        }
        let id = super::super::context::hex(&digest.finalize()[..16]);
        format!(r"\\.\pipe\ragon-telemetry-{id}-{component}")
    }

    /// Below the user's own `%LOCALAPPDATA%`, whose inherited rights are already private.
    pub fn private_dir(dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(dir)
    }

    /// The system, the administrators' group and the rights of whoever owns the file: all of them may
    /// read every file of the account anyway.
    const ALWAYS: [&str; 3] = ["S-1-5-18", "S-1-5-32-544", "S-1-3-4"];
    /// Stands for the account that makes a file in the folder.
    const CREATOR: &str = "S-1-3-0";
    const ALLOWED: u8 = 0;
    const DENIED: u8 = 1;

    /// Whether the access list in force on `path`, inherited entries included, lets in this account,
    /// the system and the administrators and nobody else; an error if not, or if it cannot be read.
    pub fn only_this_account(path: &Path) -> io::Result<()> {
        judge(path, |_| false)
    }

    /// As [`only_this_account`], but another account may hold rights that only read.
    pub fn only_this_account_writes(path: &Path) -> io::Result<()> {
        // What is not known to only read counts as writing.
        const READS: u32 =
            FILE_GENERIC_READ | FILE_GENERIC_EXECUTE | GENERIC_READ | GENERIC_EXECUTE;
        judge(path, |rights| rights & !READS == 0)
    }

    /// `others_may` says which rights an account that is not one of ours may hold.
    fn judge(path: &Path, others_may: impl Fn(u32) -> bool) -> io::Result<()> {
        let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let me = own_sid()?;
        let (mut owner, mut list): (PSID, *mut ACL) = (null_mut(), null_mut());
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: a NUL-terminated name and out-pointers; the owner and the list point into the
        // descriptor, which is freed after their last use.
        unsafe {
            let failed = GetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut list,
                null_mut(),
                &mut descriptor,
            );
            if failed != 0 {
                return Err(io::Error::from_raw_os_error(failed as i32));
            }
            let private = lets_in_only(&me, owner, list, others_may);
            LocalFree(descriptor.cast());
            if private? {
                return Ok(());
            }
        }
        Err(io::Error::other(
            "other accounts of this machine have access to it",
        ))
    }

    /// # Safety
    /// `owner` and `list` are those of a security descriptor that is still allocated.
    unsafe fn lets_in_only(
        me: &str,
        owner: PSID,
        list: *const ACL,
        others_may: impl Fn(u32) -> bool,
    ) -> io::Result<bool> {
        // Without a list everybody has access.
        if owner.is_null() || list.is_null() {
            return Ok(false);
        }
        let fine = |sid: &str| sid == me || ALWAYS.contains(&sid);
        // SAFETY: as the caller promises; each entry lies in the list and says its own type.
        unsafe {
            if !fine(&sid_text(owner)?) {
                return Ok(false);
            }
            for at in 0..u32::from((*list).AceCount) {
                let mut entry = null_mut();
                if GetAce(list, at, &mut entry) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let header = &*entry.cast::<ACE_HEADER>();
                match header.AceType {
                    DENIED => continue,
                    ALLOWED => {}
                    // A kind this does not know may let anybody in.
                    _ => return Ok(false),
                }
                let rights = (*entry.cast::<ACCESS_ALLOWED_ACE>()).Mask;
                let sid = (&raw mut (*entry.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast();
                let sid = sid_text(sid)?;
                let to_children = u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0;
                if !(fine(&sid) || to_children && sid == CREATOR || others_may(rights)) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    #[test]
    fn the_pipes_name_is_the_one_other_languages_compute() {
        let shared = include_str!("../../../vectors/logging/telemetry-pipe.json");
        let shared: serde_json::Value = serde_json::from_str(shared).unwrap();
        let dir = Path::new(shared["dir"].as_str().unwrap());
        assert_eq!(shared["app"], pipe(dir, "app"));
    }

    pub fn connect(dir: &Path, component: &str) -> io::Result<Box<dyn Write + Send>> {
        let name = pipe(dir, component);
        let mut tries = 0;
        loop {
            match OpenOptions::new().write(true).open(&name) {
                Ok(file) => return Ok(Box::new(file)),
                // Every instance is taken until the writer's next round makes one.
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && tries < 20 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => return Err(e),
            }
        }
    }
}
