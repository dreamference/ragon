//! The private endpoints (OBSERVABILITY O1): one per component, for the writer's own account only.
//!
//! Unix: `<component>.sock`, mode 0600, in a directory of mode 0700, and the peer's uid is read from
//! the kernel. On Linux the engine's endpoint also takes root: the engine runs as root in its container.
//! Windows: a named pipe whose DACL names this account only, that refuses remote clients
//! and whose client's SID is read from its token. A peer that cannot be verified is refused.
//! Both sides never block the writer: accept and read say `WouldBlock`.

#[cfg(unix)]
pub(super) use unix::{Conn, Listener, connect, private_dir, remove_dead};
#[cfg(windows)]
pub(super) use windows::{Conn, Listener, connect, only_this_account, private_dir, remove_dead};

#[cfg(unix)]
mod unix {
    use std::fs::{self, DirBuilder, Permissions};
    use std::io::{self, ErrorKind, Read, Write};
    use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    /// A writer that takes nothing for this long is given up; the producer's queue fills meanwhile.
    const STALLED: Duration = Duration::from_secs(1);

    const ROOT: u32 = 0;
    /// The one component that may be another account: a Linux node starts the engine's container without
    /// `--user`. Root reads every file of this account anyway, so letting it in gives it nothing more.
    const RUNS_AS_ROOT: &str = "engine";

    fn own_uid() -> u32 {
        // SAFETY: no arguments, cannot fail.
        unsafe { libc::geteuid() }
    }

    #[cfg(target_os = "linux")]
    fn peer_uid(stream: &UnixStream) -> Option<u32> {
        use std::os::fd::AsRawFd;
        let mut cred = libc::ucred {
            pid: 0,
            uid: u32::MAX,
            gid: u32::MAX,
        };
        let mut len = size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: a valid descriptor and an out-pointer of the size stated.
        let rc = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut cred).cast(),
                &mut len,
            )
        };
        (rc == 0).then_some(cred.uid)
    }

    #[cfg(not(target_os = "linux"))]
    fn peer_uid(stream: &UnixStream) -> Option<u32> {
        use std::os::fd::AsRawFd;
        let (mut uid, mut gid) = (u32::MAX, u32::MAX);
        // SAFETY: a valid descriptor and two out-pointers.
        let rc = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
        (rc == 0).then_some(uid)
    }

    /// Makes `dir` this account's own directory of mode 0700, or says why it is not. Each step may wait
    /// for the disk, so `wanted` is asked after each; `false` once it says no.
    pub fn private_dir(dir: &Path, wanted: &dyn Fn() -> bool) -> io::Result<bool> {
        if !make(dir, wanted)? {
            return Ok(false);
        }
        let found = fs::symlink_metadata(dir)?;
        if !found.is_dir() || found.uid() != own_uid() {
            return Err(io::Error::other(format!(
                "{} is not this account's own directory",
                dir.display()
            )));
        }
        if !wanted() {
            return Ok(false);
        }
        fs::set_permissions(dir, Permissions::from_mode(0o700))?;
        Ok(wanted())
    }

    /// Makes `dir` and the folders above it that are missing, one at a time.
    fn make(dir: &Path, wanted: &dyn Fn() -> bool) -> io::Result<bool> {
        let one = || match DirBuilder::new().mode(0o700).create(dir) {
            // Whatever is there is looked at in the next step.
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
            made => made,
        };
        match (one(), dir.parent()) {
            (Err(e), Some(above)) if e.kind() == ErrorKind::NotFound => {
                if !wanted() || !make(above, wanted)? {
                    return Ok(false);
                }
                one()?;
            }
            (made, _) => made?,
        }
        Ok(wanted())
    }

    fn socket(dir: &Path, component: &str) -> PathBuf {
        dir.join(format!("{component}.sock"))
    }

    /// Removes the socket a dead writer left; the caller holds the writer's lock, so no other is alive.
    /// `false` when `wanted`, asked after each step, says no.
    pub fn remove_dead(dir: &Path, component: &str, wanted: &dyn Fn() -> bool) -> io::Result<bool> {
        let path = socket(dir, component);
        let dead = fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_socket());
        if dead && wanted() {
            fs::remove_file(&path)?;
        }
        Ok(wanted())
    }

    pub struct Listener {
        inner: UnixListener,
        path: PathBuf,
        /// Device and inode of the socket made at `path`.
        made: (u64, u64),
        allowed: u32,
        takes_root: bool,
    }

    impl Listener {
        /// Makes the endpoint, after [`remove_dead`]. Each step may wait for the disk, so `wanted` is
        /// asked after each; `None` once it says no, with the endpoint removed. A `bind` that is already
        /// in the kernel by then still makes its endpoint, for as long as it takes to remove it.
        pub fn bind(
            dir: &Path,
            component: &str,
            wanted: &dyn Fn() -> bool,
        ) -> io::Result<Option<Listener>> {
            let path = socket(dir, component);
            let inner = UnixListener::bind(&path)?;
            if !wanted() {
                fs::remove_file(&path)?;
                return Ok(None);
            }
            let made = fs::symlink_metadata(&path)?;
            let listener = Listener {
                inner,
                path,
                made: (made.dev(), made.ino()),
                allowed: own_uid(),
                takes_root: cfg!(target_os = "linux") && component == RUNS_AS_ROOT,
            };
            if !wanted() {
                return Ok(None);
            }
            fs::set_permissions(&listener.path, Permissions::from_mode(0o600))?;
            listener.inner.set_nonblocking(true)?;
            Ok(wanted().then_some(listener))
        }

        /// The next peer, `None` when nobody waits, `PermissionDenied` for another account's.
        pub fn accept(&mut self) -> io::Result<Option<Conn>> {
            let stream = match self.inner.accept() {
                Ok((stream, _)) => stream,
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(None),
                Err(e) => return Err(e),
            };
            if !peer_uid(&stream).is_some_and(|uid| self.admits(uid)) {
                return Err(ErrorKind::PermissionDenied.into());
            }
            stream.set_nonblocking(true)?;
            Ok(Some(Conn(stream)))
        }

        /// Whoever connects from now on is refused. No step for the disk: the socket's file stays.
        #[cfg(target_os = "linux")]
        pub fn refuse_new(&self) {
            use std::os::fd::AsRawFd;
            // SAFETY: an open descriptor. It cannot fail on a socket that listens.
            unsafe { libc::shutdown(self.inner.as_raw_fd(), libc::SHUT_RD) };
        }

        fn admits(&self, uid: u32) -> bool {
            uid == self.allowed || (self.takes_root && uid == ROOT)
        }

        #[cfg(test)]
        pub fn allow_only(&mut self, uid: u32) {
            self.allowed = uid;
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            // What took the socket's place since is not this writer's to remove.
            if fs::symlink_metadata(&self.path).is_ok_and(|m| (m.dev(), m.ino()) == self.made) {
                let _ = fs::remove_file(&self.path);
            }
        }
    }

    pub struct Conn(UnixStream);

    impl Conn {
        /// What was sent up to now can still be read, and nothing after it: the peer's next write fails.
        /// Of Linux only: elsewhere a shutdown also discards what waits to be read.
        #[cfg(target_os = "linux")]
        pub fn take_no_more(&self) {
            // Fails only when the peer is gone already.
            let _ = self.0.shutdown(std::net::Shutdown::Read);
        }
    }

    impl Read for Conn {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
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
        fn another_accounts_peer_is_refused_and_the_endpoint_is_private() {
            let home = tempfile::tempdir().unwrap();
            let dir = home.path().join("telemetry");
            private_dir(&dir, &|| true).unwrap();
            let mut listener = Listener::bind(&dir, "web", &|| true).unwrap().unwrap();
            let mode = |p: &Path| fs::metadata(p).unwrap().mode() & 0o777;
            assert_eq!((mode(&dir), mode(&dir.join("web.sock"))), (0o700, 0o600));

            let _own = connect(&dir, "web").unwrap();
            assert!(listener.accept().unwrap().is_some());
            listener.allow_only(own_uid().wrapping_add(1));
            let _other = connect(&dir, "web").unwrap();
            let refused = listener.accept().map(|_| ()).unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::PermissionDenied);
        }

        #[test]
        fn an_endpoint_that_ends_removes_its_own_socket_and_nothing_that_took_its_place() {
            let home = tempfile::tempdir().unwrap();
            let path = socket(home.path(), "web");
            drop(
                Listener::bind(home.path(), "web", &|| true)
                    .unwrap()
                    .unwrap(),
            );
            assert!(!path.exists());

            let listener = Listener::bind(home.path(), "web", &|| true)
                .unwrap()
                .unwrap();
            fs::remove_file(&path).unwrap();
            fs::write(&path, "another's").unwrap();
            drop(listener);
            assert_eq!(fs::read_to_string(&path).unwrap(), "another's");
        }

        /// #1800: the engine of a Linux node runs as root in its container.
        #[test]
        fn root_is_let_in_at_the_engines_endpoint_of_linux_and_nobody_else_anywhere() {
            let home = tempfile::tempdir().unwrap();
            let dir = home.path().join("telemetry");
            private_dir(&dir, &|| true).unwrap();
            // The writer's own account is not root here, also when the test itself runs as root.
            let (own, other) = (1000, 1001);
            for component in super::super::super::record::components() {
                let mut listener = Listener::bind(&dir, component, &|| true).unwrap().unwrap();
                listener.allow_only(own);
                let engine = cfg!(target_os = "linux") && component == "engine";
                assert!(listener.admits(own), "{component}");
                assert_eq!(listener.admits(0), engine, "{component}");
                assert!(!listener.admits(other), "{component}");
            }
        }

        #[test]
        fn a_link_in_the_directorys_place_is_refused() {
            let home = tempfile::tempdir().unwrap();
            let (real, link) = (home.path().join("real"), home.path().join("telemetry"));
            fs::create_dir(&real).unwrap();
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(private_dir(&link, &|| true).is_err());
        }
    }
}

#[cfg(windows)]
mod windows {
    use sha2::{Digest, Sha256};
    use std::fs::OpenOptions;
    use std::io::{self, ErrorKind, Read, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::null_mut;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
        HANDLE, INVALID_HANDLE_VALUE, LocalFree, PSID,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce,
        GetTokenInformation, INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        RevertToSelf, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_INBOUND, ReadFile,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, ImpersonateNamedPipeClient, PIPE_NOWAIT,
        PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken,
    };

    const PIPE_BUFFER: u32 = 64 * 1024;

    struct Handle(HANDLE);
    // SAFETY: a kernel handle may be used from any thread; this type owns it.
    unsafe impl Send for Handle {}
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

    fn own_sid() -> io::Result<String> {
        let mut token = Handle(0 as HANDLE);
        // SAFETY: the pseudo handle of this process and an out-pointer.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token.0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        sid(&token)
    }

    /// The account at the other end. Windows allows it only once something was read from the pipe.
    fn client_sid(pipe: &Handle) -> io::Result<String> {
        // SAFETY: a connected server end; the thread takes its own identity back before going on,
        // and does not go on when it cannot.
        unsafe {
            if ImpersonateNamedPipeClient(pipe.0) == 0 {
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

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// The pipe's name carries a digest of the directory, so two of them do not share an endpoint.
    fn pipe(dir: &Path, component: &str) -> String {
        let mut digest = Sha256::new();
        for unit in dir.as_os_str().encode_wide() {
            digest.update(unit.to_le_bytes());
        }
        let id = super::super::context::hex(&digest.finalize()[..16]);
        format!(r"\\.\pipe\ragon-telemetry-{id}-{component}")
    }

    /// Below the user's own `%LOCALAPPDATA%`, whose inherited rights are already private.
    pub fn private_dir(dir: &Path, wanted: &dyn Fn() -> bool) -> io::Result<bool> {
        std::fs::create_dir_all(dir)?;
        Ok(wanted())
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
            let private = lets_in_only(&me, owner, list);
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
    unsafe fn lets_in_only(me: &str, owner: PSID, list: *const ACL) -> io::Result<bool> {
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
                let sid = (&raw mut (*entry.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast();
                let sid = sid_text(sid)?;
                let to_children = u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0;
                if !(fine(&sid) || to_children && sid == CREATOR) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// A pipe ends with its process: a dead writer leaves none.
    pub fn remove_dead(
        _dir: &Path,
        _component: &str,
        wanted: &dyn Fn() -> bool,
    ) -> io::Result<bool> {
        Ok(wanted())
    }

    pub struct Listener {
        name: Vec<u16>,
        sid: String,
        waiting: Handle,
    }

    impl Listener {
        /// `None` when `wanted` says no after the pipe is made; it is closed then.
        pub fn bind(
            dir: &Path,
            component: &str,
            wanted: &dyn Fn() -> bool,
        ) -> io::Result<Option<Listener>> {
            let (name, sid) = (wide(&pipe(dir, component)), own_sid()?);
            let waiting = Self::instance(&name, &sid, FILE_FLAG_FIRST_PIPE_INSTANCE)?;
            Ok(wanted().then_some(Listener { name, sid, waiting }))
        }

        /// One instance of the pipe: this account and nobody else, no remote client.
        fn instance(name: &[u16], sid: &str, flags: u32) -> io::Result<Handle> {
            let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
            // SAFETY: NUL-terminated names, and a descriptor that lives until the pipe is made.
            unsafe {
                let sddl = wide(&format!("D:P(A;;GA;;;{sid})"));
                if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    null_mut(),
                ) == 0
                {
                    return Err(io::Error::last_os_error());
                }
                let attributes = SECURITY_ATTRIBUTES {
                    nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: descriptor,
                    bInheritHandle: 0,
                };
                let handle = CreateNamedPipeW(
                    name.as_ptr(),
                    PIPE_ACCESS_INBOUND | flags,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    PIPE_UNLIMITED_INSTANCES,
                    0,
                    PIPE_BUFFER,
                    0,
                    &attributes,
                );
                let error = io::Error::last_os_error();
                LocalFree(descriptor.cast());
                if handle == INVALID_HANDLE_VALUE {
                    return Err(error);
                }
                Ok(Handle(handle))
            }
        }

        pub fn accept(&mut self) -> io::Result<Option<Conn>> {
            // SAFETY: an open server end; with PIPE_NOWAIT the call returns at once.
            if unsafe { ConnectNamedPipe(self.waiting.0, null_mut()) } != 0 {
                return Ok(None);
            }
            // NO_DATA: the client came, wrote and left; what it wrote can still be read.
            let code = io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32;
            if code != ERROR_PIPE_CONNECTED && code != ERROR_NO_DATA {
                return Ok(None);
            }
            let next = Self::instance(&self.name, &self.sid, 0)?;
            Ok(Some(Conn {
                pipe: std::mem::replace(&mut self.waiting, next),
                sid: Some(self.sid.clone()),
            }))
        }
    }

    pub struct Conn {
        pipe: Handle,
        /// The account to find at the other end; `None` once it was found there.
        sid: Option<String>,
    }

    impl Read for Conn {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut read = 0;
            // SAFETY: an open handle and a buffer of the length given.
            let ok = unsafe {
                ReadFile(
                    self.pipe.0,
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    &mut read,
                    null_mut(),
                )
            };
            if ok == 0 {
                let error = io::Error::last_os_error();
                return match error.raw_os_error().unwrap_or(0) as u32 {
                    ERROR_NO_DATA => Err(ErrorKind::WouldBlock.into()),
                    ERROR_BROKEN_PIPE => Ok(0),
                    _ => Err(error),
                };
            }
            if let Some(sid) = &self.sid {
                if client_sid(&self.pipe).ok().as_ref() != Some(sid) {
                    return Err(ErrorKind::PermissionDenied.into());
                }
                self.sid = None;
            }
            Ok(read as usize)
        }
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
