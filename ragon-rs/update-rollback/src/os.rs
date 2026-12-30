//! What differs between Unix and Windows: flushing, access rights, links and reserved space.

use std::fs::{self, File, Metadata};
use std::io;
#[cfg(unix)]
use std::path::Component;
use std::path::Path;

#[cfg(unix)]
pub use unix::is_administrator;
#[cfg(unix)]
pub(crate) use unix::*;
#[cfg(windows)]
pub use windows::is_administrator;
#[cfg(windows)]
pub(crate) use windows::*;

/// Nobody but an administrator can change `path` or put another folder in its place.
pub fn only_administrators_write(itself: &Path) -> crate::Result<()> {
    for path in itself.ancestors() {
        let data = fs::symlink_metadata(path).map_err(|error| crate::files::at(path, error))?;
        if data.is_symlink() || !administrators_own(path, &data, path != itself).unwrap_or(false) {
            return Err(format!(
                "{} can be changed without administrator rights, so Ragon does not use it",
                path.display()
            ));
        }
    }
    Ok(())
}

/// Open the plain file `itself` when nobody but `owner` (root, or a test's own user) and root can have
/// changed it, or put it or a folder above it there. The way is judged from `/` down and leads through no
/// link. Others may add to a folder further up when only its owner removes (`/tmp`), not to the file's own.
#[cfg(unix)]
pub fn open_owned_file(itself: &Path, owner: u32, write: bool) -> crate::Result<File> {
    use std::os::unix::fs::MetadataExt;
    let refused = |path: &Path| {
        format!(
            "{} can be changed without administrator rights, so Ragon does not use it",
            path.display()
        )
    };
    let plain = |part| matches!(part, Component::RootDir | Component::Normal(_));
    if !itself.is_absolute() || !itself.components().all(plain) {
        return Err(refused(itself));
    }
    let way: Vec<&Path> = itself.ancestors().collect();
    for (above, path) in way.iter().enumerate().rev() {
        let data = fs::symlink_metadata(path).map_err(|error| crate::files::at(path, error))?;
        let kind = if above == 0 {
            data.is_file()
        } else {
            data.is_dir()
        };
        if !kind || !owned_by(path, &data, owner, above > 1) {
            return Err(refused(path));
        }
    }
    let seen = fs::symlink_metadata(itself).map_err(|error| crate::files::at(itself, error))?;
    let file = open_plain(itself, write).map_err(|error| crate::files::at(itself, error))?;
    let opened = file
        .metadata()
        .map_err(|error| crate::files::at(itself, error))?;
    if !opened.is_file() || (opened.dev(), opened.ino()) != (seen.dev(), seen.ino()) {
        return Err(refused(itself));
    }
    Ok(file)
}

/// Replace `path` with `new`. Returns only when the new name survives loss of power.
pub(crate) fn replace(new: &Path, path: &Path) -> io::Result<()> {
    rename(new, path)?;
    path.parent().map_or(Ok(()), sync_folder)
}

/// An account of this machine.
#[cfg(unix)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Clone, Debug)]
pub struct Account {
    pub name: String,
    pub user: u32,
    pub group: u32,
    pub home: std::path::PathBuf,
}

/// A running program.
pub(crate) struct Program {
    pub id: u32,
    pub parent: u32,
    pub path: std::path::PathBuf,
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::fs::{OpenOptions, Permissions};
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

    pub(crate) fn rename(new: &Path, path: &Path) -> io::Result<()> {
        fs::rename(new, path)
    }

    pub(crate) fn sync_folder(path: &Path) -> io::Result<()> {
        File::open(path)?.sync_all()
    }

    pub(crate) fn flush(path: &Path) -> io::Result<()> {
        File::open(path)?.sync_all()
    }

    /// Options for a new file that nobody else can read before it gets its rights.
    pub(crate) fn private(options: &mut OpenOptions) -> &mut OpenOptions {
        options.mode(0o600)
    }

    pub(crate) fn open_not_followed(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
    }

    /// As [`open_not_followed`], to write as well if `write`. A pipe does not wait for its other end.
    pub(super) fn open_plain(path: &Path, write: bool) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .write(write)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
    }

    /// To read and write, and made if it is not there. A pipe does not wait for its other end.
    pub(crate) fn open_or_make_not_followed(path: &Path) -> io::Result<File> {
        private(
            OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .read(true),
        )
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    }

    /// As [`open_not_followed`], for a path whose folders belong to a user: on a Mac no link in it is
    /// followed, and a pipe does not wait for its other end.
    pub(crate) fn open_foreign(path: &Path) -> io::Result<File> {
        #[cfg(target_os = "macos")]
        let links = libc::O_NOFOLLOW_ANY;
        #[cfg(not(target_os = "macos"))]
        let links = libc::O_NOFOLLOW;
        OpenOptions::new()
            .read(true)
            .custom_flags(links | libc::O_NONBLOCK)
            .open(path)
    }

    /// Mode, owner and group.
    pub(crate) fn access(_path: &Path, data: &Metadata) -> io::Result<String> {
        Ok(format!(
            "{:04o} {} {}",
            data.mode() & 0o7777,
            data.uid(),
            data.gid()
        ))
    }

    pub(crate) fn set_access(path: &Path, access: &str) -> io::Result<()> {
        let (mode, owner, group) = read_access(access)?;
        // The owner first: changing it clears the set-user-id bit.
        std::os::unix::fs::chown(path, Some(owner), Some(group))?;
        fs::set_permissions(path, Permissions::from_mode(mode))
    }

    /// Whether [`set_access`] understands `access`.
    pub(crate) fn check_access(access: &str) -> io::Result<()> {
        read_access(access).map(|_| ())
    }

    fn read_access(access: &str) -> io::Result<(u32, u32, u32)> {
        let mut parts = access.split(' ');
        let mut number = |radix| {
            parts
                .next()
                .and_then(|part| u32::from_str_radix(part, radix).ok())
                .ok_or_else(|| io::Error::other("the saved access rights cannot be read"))
        };
        Ok((number(8)?, number(10)?, number(10)?))
    }

    /// How many names this file has.
    pub(crate) fn names(file: &File) -> io::Result<u64> {
        Ok(file.metadata()?.nlink())
    }

    /// The same for the file at `path`, which need not be open to this account.
    pub(crate) fn names_at(path: &Path) -> io::Result<u64> {
        Ok(fs::symlink_metadata(path)?.nlink())
    }

    /// Readable by everybody, for a file that is new.
    pub(crate) fn publish(path: &Path) -> io::Result<()> {
        fs::set_permissions(path, Permissions::from_mode(0o644))
    }

    /// The flag of the file system that closes a file.
    #[derive(Clone, Copy)]
    pub(crate) struct Fence {
        flag: u32,
        /// A closed file cannot be renamed or removed, so its folder needs no rule.
        pub parents: bool,
    }

    /// `SF_IMMUTABLE`, on Linux `FS_IMMUTABLE_FL`: not even root writes, and only root takes it away.
    pub(crate) const FENCE: Fence = Fence {
        flag: if cfg!(target_os = "linux") {
            0x10
        } else {
            0x2_0000
        },
        parents: false,
    };
    /// `UF_IMMUTABLE` does the same for the owner, who may set it without being root.
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) const TEST_FENCE: Fence = Fence {
        flag: 0x2,
        parents: false,
    };
    /// `FS_NODUMP_FL`: the owner may set it. It closes nothing, so it shows only that every file has it.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) const TEST_FENCE: Fence = Fence {
        flag: 0x40,
        parents: false,
    };

    #[cfg(target_os = "macos")]
    fn open_itself(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_SYMLINK | libc::O_NONBLOCK)
            .open(path)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn is_fenced(path: &Path, fence: Fence, _whole: bool) -> io::Result<bool> {
        use std::os::macos::fs::MetadataExt;
        Ok(fs::symlink_metadata(path)?.st_flags() & fence.flag != 0)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn fence(path: &Path, fence: Fence, _whole: bool, on: bool) -> io::Result<()> {
        use std::os::macos::fs::MetadataExt;
        let file = open_itself(path)?;
        let now = file.metadata()?.st_flags();
        let wanted = if on {
            now | fence.flag
        } else {
            now & !fence.flag
        };
        // SAFETY: the descriptor is open for as long as `file` lives.
        if wanted != now && unsafe { libc::fchflags(file.as_raw_fd(), wanted) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Only the file systems of a Mac's own disks keep the flag, and only while they can be written.
    #[cfg(target_os = "macos")]
    pub(crate) fn can_fence(path: &Path) -> io::Result<bool> {
        let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: a zeroed `statfs` is valid, and the call fills it.
        let mut data: libc::statfs = unsafe { std::mem::zeroed() };
        // SAFETY: `path` ends with a zero and both live through the call.
        if unsafe { libc::statfs(path.as_ptr(), &raw mut data) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the kernel ends the name with a zero.
        let kind = unsafe { std::ffi::CStr::from_ptr(data.f_fstypename.as_ptr()) };
        let own = data.f_flags & libc::MNT_LOCAL as u32 != 0
            && data.f_flags & libc::MNT_RDONLY as u32 == 0;
        Ok(own && matches!(kind.to_bytes(), b"apfs" | b"hfs"))
    }

    /// Returns when everything written to the volume of `path` survives loss of power.
    #[cfg(target_os = "macos")]
    pub(crate) fn sync_volume(path: &Path) -> io::Result<()> {
        unsafe extern "C" {
            fn sync_volume_np(path: *const libc::c_char, flags: libc::c_int) -> libc::c_int;
        }
        const FULLSYNC: libc::c_int = 1;
        const WAIT: libc::c_int = 2;
        let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: `path` ends with a zero and lives through the call.
        if unsafe { sync_volume_np(path.as_ptr(), FULLSYNC | WAIT) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(crate) use linux::*;
    #[cfg(target_os = "linux")]
    mod linux {
        use super::*;

        /// Itself and not what a link leads to. `None`: the kernel keeps no flags for it, as for a link.
        fn open_itself(path: &Path) -> io::Result<Option<File>> {
            let kind = fs::symlink_metadata(path)?;
            if !kind.is_file() && !kind.is_dir() {
                return Ok(None);
            }
            let mut options = OpenOptions::new();
            options
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            options.open(path).map(Some)
        }

        fn flags(file: &File) -> io::Result<u32> {
            let mut flags: libc::c_uint = 0;
            // SAFETY: the kernel writes one `int` to `flags`, which lives through the call.
            match unsafe { libc::ioctl(file.as_raw_fd(), libc::FS_IOC_GETFLAGS, &raw mut flags) } {
                0 => Ok(flags),
                _ => Err(io::Error::last_os_error()),
            }
        }

        /// Nobody can replace a link in a closed folder, so there it is closed as well.
        pub(crate) fn is_fenced(path: &Path, fence: Fence, _whole: bool) -> io::Result<bool> {
            match (open_itself(path)?, path.parent()) {
                (Some(file), _) => Ok(flags(&file)? & fence.flag != 0),
                (None, Some(folder)) => is_fenced(folder, fence, true),
                (None, None) => Ok(false),
            }
        }

        pub(crate) fn fence(path: &Path, fence: Fence, whole: bool, on: bool) -> io::Result<()> {
            let Some(file) = open_itself(path)? else {
                return if on && !is_fenced(path, fence, whole)? {
                    Err(io::Error::other("is a link in an open folder"))
                } else {
                    Ok(())
                };
            };
            let now = flags(&file)?;
            let wanted = if on {
                now | fence.flag
            } else {
                now & !fence.flag
            };
            // SAFETY: the kernel reads one `int` from `wanted`, which lives through the call.
            if wanted != now
                && unsafe {
                    libc::ioctl(file.as_raw_fd(), libc::FS_IOC_SETFLAGS, &raw const wanted)
                } != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        /// The file systems that keep the flag, while they can be written.
        pub(crate) fn can_fence(path: &Path) -> io::Result<bool> {
            const F2FS: u32 = 0xF2F5_2010;
            const KEEP: [u32; 4] = [
                libc::EXT4_SUPER_MAGIC as u32,
                libc::XFS_SUPER_MAGIC as u32,
                libc::BTRFS_SUPER_MAGIC as u32,
                F2FS,
            ];
            let Some(file) = open_itself(path)? else {
                return Ok(false);
            };
            // SAFETY: zeroed ones are valid, and the calls fill them.
            let (mut data, mut mount): (libc::statfs, libc::statvfs) =
                unsafe { std::mem::zeroed() };
            // SAFETY: the descriptor is open for as long as `file` lives.
            if unsafe { libc::fstatfs(file.as_raw_fd(), &raw mut data) } != 0
                || unsafe { libc::fstatvfs(file.as_raw_fd(), &raw mut mount) } != 0
            {
                return Err(io::Error::last_os_error());
            }
            let open = mount.f_flag & libc::ST_RDONLY == 0;
            Ok(open && KEEP.contains(&(data.f_type as u32)))
        }

        /// Returns when everything written to the volume of `path` survives loss of power.
        pub(crate) fn sync_volume(path: &Path) -> io::Result<()> {
            let file = File::open(path)?;
            // SAFETY: the descriptor is open for as long as `file` lives.
            match unsafe { libc::syncfs(file.as_raw_fd()) } {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            }
        }
    }

    pub fn is_administrator() -> bool {
        // SAFETY: it has no arguments and cannot fail.
        unsafe { libc::geteuid() == 0 }
    }

    /// The name that the kernel gives to each boot.
    #[cfg(target_os = "macos")]
    pub(crate) fn boot() -> io::Result<String> {
        let mut name = [0u8; 64];
        let mut length = name.len();
        // SAFETY: the name ends with a zero, and `length` is the size of the buffer.
        let result = unsafe {
            libc::sysctlbyname(
                c"kern.bootsessionuuid".as_ptr(),
                name.as_mut_ptr().cast(),
                &raw mut length,
                std::ptr::null_mut(),
                0,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        let name = String::from_utf8_lossy(&name[..length]);
        Ok(name.trim_end_matches('\0').into())
    }

    #[cfg(not(target_os = "macos"))]
    pub(crate) fn boot() -> io::Result<String> {
        Ok(fs::read_to_string("/proc/sys/kernel/random/boot_id")?
            .trim()
            .into())
    }

    /// The clock of [`crate::Host::elapsed_ms`]: `CLOCK_BOOTTIME` goes on while the machine is suspended.
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn elapsed_ms() -> io::Result<u64> {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `time` lives through the call, which fills it.
        if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &raw mut time) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let time = std::time::Duration::new(
            u64::try_from(time.tv_sec).map_err(io::Error::other)?,
            u32::try_from(time.tv_nsec).map_err(io::Error::other)?,
        );
        u64::try_from(time.as_millis()).map_err(io::Error::other)
    }

    /// The clock of [`crate::Host::elapsed_ms`]: this one goes on while the Mac sleeps.
    #[cfg(target_os = "macos")]
    pub(crate) fn elapsed_ms() -> io::Result<u64> {
        #[repr(C)]
        struct Timebase {
            numer: u32,
            denom: u32,
        }
        unsafe extern "C" {
            fn mach_continuous_time() -> u64;
            fn mach_timebase_info(info: *mut Timebase) -> i32;
        }
        let mut base = Timebase { numer: 0, denom: 0 };
        // SAFETY: `base` has the layout of `mach_timebase_info_data_t` and lives through the call.
        if unsafe { mach_timebase_info(&raw mut base) } != 0 || base.denom == 0 {
            return Err(io::Error::other("the unit of the clock is not known"));
        }
        // SAFETY: it has no arguments and cannot fail.
        let ticks = u128::from(unsafe { mach_continuous_time() });
        let ms = ticks * u128::from(base.numer) / u128::from(base.denom) / 1_000_000;
        u64::try_from(ms).map_err(io::Error::other)
    }

    /// Only `account`, root without one, may open the lock of its service; `anybody` opens it to all. The
    /// rights are changed on the open file, whatever has its name by now.
    pub(crate) fn lock_belongs_to(
        lock: &File,
        account: Option<&str>,
        anybody: bool,
    ) -> io::Result<()> {
        if anybody {
            return lock.set_permissions(Permissions::from_mode(0o644));
        }
        if let Some(account) = account {
            let name = std::ffi::CString::new(account)?;
            // SAFETY: `name` ends with a zero, and the rest is as `account` asks.
            let user = self::account(|found, text, size, result| unsafe {
                libc::getpwnam_r(name.as_ptr(), found, text, size, result)
            })?
            .ok_or_else(|| io::Error::other(format!("no account {account}")))?;
            std::os::unix::fs::fchown(lock, Some(user.user), None)?;
        }
        lock.set_permissions(Permissions::from_mode(0o600))
    }

    /// The account that owns `path`.
    #[cfg(target_os = "linux")]
    pub(crate) fn account_of(path: &Path) -> io::Result<Account> {
        let user = fs::metadata(path)?.uid();
        // SAFETY: as `account` asks.
        account(|found, text, size, result| unsafe {
            libc::getpwuid_r(user, found, text, size, result)
        })?
        .ok_or_else(|| io::Error::other("its owner has no account"))
    }

    /// The account that `look` finds. The plain calls answer in one place for the whole process, so
    /// another thread could put a different account there before it is read.
    fn account(
        look: impl Fn(
            *mut libc::passwd,
            *mut libc::c_char,
            libc::size_t,
            *mut *mut libc::passwd,
        ) -> libc::c_int,
    ) -> io::Result<Option<Account>> {
        let mut size = 4096;
        loop {
            let mut text = vec![0; size];
            // SAFETY: a zeroed `passwd` is valid, and the call fills it.
            let mut found: libc::passwd = unsafe { std::mem::zeroed() };
            let mut result = std::ptr::null_mut();
            match look(&raw mut found, text.as_mut_ptr(), size, &raw mut result) {
                0 if result.is_null() => return Ok(None),
                0 => {}
                libc::ERANGE if size < 1 << 20 => {
                    size *= 2;
                    continue;
                }
                error => return Err(io::Error::from_raw_os_error(error)),
            }
            // SAFETY: both end with a zero and are in `text`.
            let read = |text| unsafe { std::ffi::CStr::from_ptr(text) }.to_bytes();
            return Ok(Some(Account {
                name: String::from_utf8_lossy(read(found.pw_name)).into_owned(),
                user: found.pw_uid,
                group: found.pw_gid,
                home: std::ffi::OsStr::from_bytes(read(found.pw_dir)).into(),
            }));
        }
    }

    /// Reach files with the rights of `account`, so that a link it has made in its folders leads this
    /// program nowhere the account could not go itself. The rest of the process keeps its rights.
    #[cfg(target_os = "linux")]
    pub(crate) fn as_account<T>(account: &Account, work: impl FnOnce() -> T) -> io::Result<T> {
        struct Back(libc::c_int, libc::c_int);
        impl Drop for Back {
            fn drop(&mut self) {
                // SAFETY: both take a number and change this thread only.
                unsafe {
                    libc::setfsuid(self.0.cast_unsigned());
                    libc::setfsgid(self.1.cast_unsigned());
                }
            }
        }
        // The group first: without root's rights it cannot be changed. Both return what was there.
        // SAFETY: as above.
        let _back = unsafe {
            let group = libc::setfsgid(account.group);
            Back(libc::setfsuid(account.user), group)
        };
        // They report no failure; an impossible number changes nothing and shows what is there.
        // SAFETY: as above.
        let now = unsafe { (libc::setfsuid(u32::MAX), libc::setfsgid(u32::MAX)) };
        if now != (account.user.cast_signed(), account.group.cast_signed()) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(work())
    }

    /// The home folder of an account.
    pub(crate) fn home_of(account: &str) -> io::Result<std::path::PathBuf> {
        let name = std::ffi::CString::new(account)?;
        // SAFETY: `name` ends with a zero, and the rest is as `account` asks.
        let found = self::account(|found, text, size, result| unsafe {
            libc::getpwnam_r(name.as_ptr(), found, text, size, result)
        })?;
        found
            .map(|account| account.home)
            .ok_or_else(|| io::Error::other(format!("no account {account}")))
    }

    /// A new file with `text`, which [`read_held`] finds for as long as the returned one is open.
    pub(crate) fn write_held(path: &Path, text: &[u8]) -> io::Result<File> {
        let mut file = File::create_new(path)?;
        file.lock()?;
        std::io::Write::write_all(&mut file, text)?;
        Ok(file)
    }

    /// The text of a file of [`write_held`]; `None` when the program that wrote it is gone.
    pub(crate) fn read_held(path: &Path) -> io::Result<Option<String>> {
        let file = open_not_followed(path)?;
        match file.try_lock_shared() {
            Err(std::fs::TryLockError::WouldBlock) => io::read_to_string(file).map(Some),
            _ => Ok(None),
        }
    }

    /// The user in front of this machine; `None` at the login window.
    pub(crate) fn signed_in() -> Option<u32> {
        let user = fs::metadata("/dev/console").ok()?.uid();
        (user != 0).then_some(user)
    }

    /// Every running program that this account may look at: root sees all.
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn programs() -> io::Result<Vec<Program>> {
        let mut found = Vec::new();
        for item in fs::read_dir("/proc")? {
            let folder = item?.path();
            let id = folder
                .file_name()
                .and_then(|name| name.to_str()?.parse().ok());
            // One that ends meanwhile is none.
            let (Some(id), Ok(path), Ok(state)) = (
                id,
                fs::read_link(folder.join("exe")),
                fs::read_to_string(folder.join("stat")),
            ) else {
                continue;
            };
            // <id> (<name>) <state> <parent>, and the name can hold anything.
            let parent = state
                .rsplit_once(')')
                .and_then(|(_, rest)| rest.split_whitespace().nth(1)?.parse().ok());
            found.extend(parent.map(|parent| Program { id, parent, path }));
        }
        Ok(found)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn programs() -> io::Result<Vec<Program>> {
        // SAFETY: without a place to write it answers with the number of processes.
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        let count = usize::try_from(count).map_err(|_| io::Error::last_os_error())?;
        // Room for those that start meanwhile.
        let mut ids: Vec<libc::pid_t> = vec![0; count + 256];
        let size = libc::c_int::try_from(size_of_val(&ids[..])).map_err(io::Error::other)?;
        // SAFETY: `ids` has room for `size` bytes.
        let count = unsafe { libc::proc_listallpids(ids.as_mut_ptr().cast(), size) };
        ids.truncate(usize::try_from(count).map_err(|_| io::Error::last_os_error())?);
        let mut found = Vec::new();
        for id in ids {
            // SAFETY: a zeroed `proc_bsdinfo` is valid, and the call fills it.
            let mut data: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
            let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
            let place = (&raw mut data).cast();
            // SAFETY: `data` has room for `size` bytes.
            let read = unsafe { libc::proc_pidinfo(id, libc::PROC_PIDTBSDINFO, 0, place, size) };
            let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
            // SAFETY: `path` has room for as many bytes as are named.
            let length = unsafe {
                libc::proc_pidpath(
                    id,
                    path.as_mut_ptr().cast(),
                    libc::PROC_PIDPATHINFO_MAXSIZE as u32,
                )
            };
            // One that ends meanwhile is none.
            let (true, Ok(length @ 1..)) = (read == size, usize::try_from(length)) else {
                continue;
            };
            found.push(Program {
                id: data.pbi_pid,
                parent: data.pbi_ppid,
                path: std::ffi::OsStr::from_bytes(&path[..length]).into(),
            });
        }
        Ok(found)
    }

    /// Hand an open file, and the lock on it, to the program that this process becomes.
    pub(crate) fn keep_over_exec(file: &File) -> io::Result<()> {
        // SAFETY: the descriptor is open for as long as `file` lives.
        match unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFD, 0) } {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    }

    /// Readable and executable by everybody, for a file that is new.
    pub(crate) fn publish_program(path: &Path) -> io::Result<()> {
        fs::set_permissions(path, Permissions::from_mode(0o755))
    }

    /// Close a folder that the set-up has made: everybody reads, only its owner writes.
    pub(crate) fn close_folder(path: &Path) -> io::Result<()> {
        fs::set_permissions(path, Permissions::from_mode(0o755))
    }

    /// What root makes is root's.
    #[expect(clippy::unnecessary_wraps, reason = "the Windows version can fail")]
    pub(crate) fn own(_path: &Path) -> io::Result<()> {
        Ok(())
    }

    /// A new folder that everybody reads and only its owner writes, whatever the mask of this process is.
    pub(crate) fn make_closed_folder(path: &Path) -> io::Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o755).create(path)?;
        close_folder(path)
    }

    /// Nobody but the owner of this file and root can write it, and it has no other name.
    pub(crate) fn is_only_its_owners(path: &Path) -> io::Result<bool> {
        let data = fs::symlink_metadata(path)?;
        Ok(data.nlink() == 1 && data.mode() & 0o022 == 0 && no_list_opens(path))
    }

    #[expect(clippy::unnecessary_wraps, reason = "the Windows version can fail")]
    pub(crate) fn administrators_own(
        path: &Path,
        data: &Metadata,
        _above: bool,
    ) -> io::Result<bool> {
        Ok(owned_by(path, data, root(), false))
    }

    /// Root's or `owner`'s, and nobody else may write; with `shared` others may add to a folder in which
    /// each can move only what is their own.
    pub(super) fn owned_by(path: &Path, data: &Metadata, owner: u32, shared: bool) -> bool {
        let closed = data.mode() & 0o022 == 0 || (shared && data.mode() & 0o1000 != 0);
        (data.uid() == root() || data.uid() == owner) && closed && no_list_opens(path)
    }

    /// Whether no access list lets another account change this; a Mac keeps one beside the mode.
    #[cfg(target_os = "macos")]
    fn no_list_opens(path: &Path) -> bool {
        crate::mac_acl::keeps_others_out(path, false)
    }

    /// On Linux the mode tells it: with an access list, its group bits are the most that the list gives.
    #[cfg(not(target_os = "macos"))]
    fn no_list_opens(_path: &Path) -> bool {
        true
    }

    /// The owner that this process sees on what root owns. A user namespace without root, as a sandbox on
    /// Linux makes one, shows the overflow owner there, and 0 is then a user of the namespace.
    fn root() -> u32 {
        #[cfg(target_os = "linux")]
        {
            let read = |name: &str| fs::read_to_string(name).unwrap_or_default();
            let top = fs::symlink_metadata("/").map_or(0, |data| data.uid());
            root_shows_as(
                top,
                &read("/proc/sys/kernel/overflowuid"),
                &read("/proc/self/uid_map"),
            )
        }
        #[cfg(not(target_os = "linux"))]
        0
    }

    /// `top` owns `/`; the other two are the kernel's files. Other users that the namespace does not map
    /// show the overflow owner as well. Only a folder that root gave to such a user could pass for root's.
    #[cfg(target_os = "linux")]
    fn root_shows_as(top: u32, overflow: &str, map: &str) -> u32 {
        let everybody = map.split_whitespace().eq(["0", "0", "4294967295"]);
        match overflow.trim().parse() {
            Ok(overflow) if !everybody && top == overflow => overflow,
            _ => 0,
        }
    }

    #[cfg(all(test, target_os = "linux"))]
    #[test]
    fn root_is_the_overflow_owner_only_where_a_namespace_hides_it() {
        let everybody = "         0          0 4294967295\n";
        let sandbox = "      1000       1000          1\n";
        assert_eq!(root_shows_as(0, "65534\n", everybody), 0);
        assert_eq!(root_shows_as(65534, "65534\n", sandbox), 65534);
        assert_eq!(root_shows_as(65534, "65534\n", ""), 65534);
        // The real `nobody`, a sandbox with a `/` of its user, and a kernel that does not say.
        assert_eq!(root_shows_as(65534, "65534\n", everybody), 0);
        assert_eq!(root_shows_as(1000, "65534\n", sandbox), 0);
        assert_eq!(root_shows_as(65534, "", sandbox), 0);
    }

    /// What a user without special rights can still write on the volume of `path`.
    pub(crate) fn free_bytes(path: &Path) -> io::Result<u64> {
        let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: a zeroed `statvfs` is valid, and the call fills it.
        let mut data: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: `path` ends with a zero and both live through the call.
        if unsafe { libc::statvfs(path.as_ptr(), &raw mut data) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // The field types differ between Linux and macOS.
        #[allow(clippy::unnecessary_cast, clippy::useless_conversion)]
        Ok(u64::from(data.f_bavail) * data.f_frsize as u64)
    }

    /// A sealed copy has the mode of its source, without write access for others.
    pub(crate) fn seal(path: &Path, source: &Metadata) -> io::Result<()> {
        fs::set_permissions(path, Permissions::from_mode(source.mode() & 0o755))
    }

    pub(crate) fn link(to: &Path, path: &Path) -> io::Result<()> {
        std::os::unix::fs::symlink(to, path)
    }

    pub(crate) fn bytes_on_disk(data: &Metadata) -> u64 {
        data.blocks() * 512
    }

    /// Give the empty `file` `length` bytes that have blocks on disk, or fail.
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn allocate(file: &File, length: u64) -> io::Result<()> {
        let length = libc::off_t::try_from(length).map_err(io::Error::other)?;
        // SAFETY: `file` owns a live descriptor.
        match unsafe { libc::posix_fallocate(file.as_raw_fd(), 0, length) } {
            0 => Ok(()),
            code => Err(io::Error::from_raw_os_error(code)),
        }
    }

    /// Give the empty `file` `length` bytes that have blocks on disk, or fail. macOS has no
    /// `posix_fallocate`: `F_PREALLOCATE` takes the blocks (all or none) and leaves the size at zero.
    #[cfg(target_os = "macos")]
    pub(crate) fn allocate(file: &File, length: u64) -> io::Result<()> {
        let wanted = libc::off_t::try_from(length).map_err(io::Error::other)?;
        let mut store = libc::fstore_t {
            fst_flags: libc::F_ALLOCATEALL,
            fst_posmode: libc::F_PEOFPOSMODE,
            fst_offset: 0,
            fst_length: wanted,
            fst_bytesalloc: 0,
        };
        // SAFETY: `file` owns a live descriptor and `store` lives through the call.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_PREALLOCATE, &raw mut store) } == -1 {
            return Err(io::Error::last_os_error());
        }
        if store.fst_bytesalloc < wanted {
            return Err(io::ErrorKind::StorageFull.into());
        }
        file.set_len(length)
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use crate::machine::{Running, Service, Services};
    use crate::sddl;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::PathBuf;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_NO_MORE_ITEMS, ERROR_SERVICE_ALREADY_RUNNING,
        ERROR_SERVICE_NEVER_STARTED, ERROR_SERVICE_NOT_ACTIVE, ERROR_SHARING_VIOLATION,
        HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, LocalFree, NO_ERROR, SetHandleInformation,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, GetFileSecurityW,
        LookupAccountNameW, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        SetFileSecurityW, SetKernelObjectSecurity,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateDirectoryW, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, GetDiskFreeSpaceExW,
        GetDriveTypeW, GetFileInformationByHandle, GetVolumeInformationW,
        GetVolumeNameForVolumeMountPointW, GetVolumePathNameW, MOVEFILE_REPLACE_EXISTING,
        MOVEFILE_WRITE_THROUGH, MoveFileExW, WRITE_DAC,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
    use windows_sys::Win32::System::EventLog::{
        DeregisterEventSource, EVENTLOG_ERROR_TYPE, RegisterEventSourceW, ReportEventW,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_NOEXPAND, RRF_RT_REG_DWORD, RRF_RT_REG_EXPAND_SZ,
        RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegFlushKey, RegGetValueW, RegOpenKeyExW,
    };
    use windows_sys::Win32::System::Services::{
        ChangeServiceConfigW, CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW,
        QueryServiceStatusEx, SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_CHANGE_CONFIG,
        SERVICE_CONTROL_STOP, SERVICE_DISABLED, SERVICE_NO_CHANGE, SERVICE_QUERY_STATUS,
        SERVICE_RUNNING, SERVICE_START, SERVICE_STATUS, SERVICE_STATUS_PROCESS, SERVICE_STOP,
        SERVICE_STOPPED, SERVICE_WIN32_OWN_PROCESS, SERVICE_WIN32_SHARE_PROCESS, StartServiceW,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::System::WindowsProgramming::QueryInterruptTimePrecise;
    use windows_sys::Win32::UI::Shell::IsUserAnAdmin;

    const RIGHTS: u32 =
        OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;

    fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
        text.encode_wide().chain([0]).collect()
    }

    fn done(result: i32) -> io::Result<()> {
        if result == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    pub(crate) fn rename(new: &Path, path: &Path) -> io::Result<()> {
        let (new, path) = (wide(new.as_os_str()), wide(path.as_os_str()));
        let rename = || {
            // SAFETY: both names end with a zero and live through the call.
            done(unsafe {
                MoveFileExW(
                    new.as_ptr(),
                    path.as_ptr(),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            })
        };
        // A concurrent reader or scanner can briefly deny deletion on Windows.
        for _ in 0..40 {
            match rename() {
                Err(error) if is_error(&error, ERROR_ACCESS_DENIED) || is_in_use(&error) => {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                result => return result,
            }
        }
        rename()
    }

    /// Windows has no flush for a folder: NTFS journals its names, and [`rename`] writes through.
    #[expect(clippy::unnecessary_wraps, reason = "the Unix version can fail")]
    pub(crate) fn sync_folder(_path: &Path) -> io::Result<()> {
        Ok(())
    }

    /// Only a handle that can write can flush.
    pub(crate) fn flush(path: &Path) -> io::Result<()> {
        OpenOptions::new().write(true).open(path)?.sync_all()
    }

    /// The state folder is closed to users, and a new file inherits that.
    pub(crate) fn private(options: &mut OpenOptions) -> &mut OpenOptions {
        options
    }

    pub(crate) fn open_not_followed(path: &Path) -> io::Result<File> {
        if fs::symlink_metadata(path)?.is_symlink() {
            return Err(io::Error::other("a link, not a file"));
        }
        OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    pub(crate) use open_not_followed as open_foreign;

    /// To write, and made if it is not there. A link is opened itself, and that is no plain file.
    pub(crate) fn open_or_make_not_followed(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    /// Owner, group and access list as text (SDDL).
    pub(crate) fn access(path: &Path, _data: &Metadata) -> io::Result<String> {
        let path = wide(path.as_os_str());
        let mut needed = 0;
        // SAFETY: the first call has no buffer and only asks for the size.
        unsafe { GetFileSecurityW(path.as_ptr(), RIGHTS, null_mut(), 0, &raw mut needed) };
        // Eight-byte words: a security descriptor has to be aligned.
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
        let descriptor = buffer.as_mut_ptr().cast();
        // SAFETY: `buffer` holds at least `needed` bytes.
        done(unsafe {
            GetFileSecurityW(path.as_ptr(), RIGHTS, descriptor, needed, &raw mut needed)
        })?;
        let (mut text, mut length) = (null_mut::<u16>(), 0);
        // SAFETY: `descriptor` was filled above; the call allocates `text`.
        done(unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                RIGHTS,
                &raw mut text,
                &raw mut length,
            )
        })?;
        // SAFETY: `text` holds `length` characters, the final zero included, and is freed once.
        let shown = unsafe {
            let shown = std::slice::from_raw_parts(text, length as usize).to_vec();
            LocalFree(text.cast());
            shown
        };
        let end = shown.iter().position(|unit| *unit == 0);
        std::ffi::OsString::from_wide(&shown[..end.unwrap_or(shown.len())])
            .into_string()
            .map_err(|_| io::Error::other("the access list is not text"))
    }

    pub(crate) fn set_access(path: &Path, access: &str) -> io::Result<()> {
        set_rights(path, access, RIGHTS)
    }

    /// Whether [`set_access`] understands `access`.
    pub(crate) fn check_access(access: &str) -> io::Result<()> {
        with_descriptor(access, |_| 1)
    }

    /// Only the parts that `parts` names are changed, and nothing below a folder.
    fn set_rights(path: &Path, access: &str, parts: u32) -> io::Result<()> {
        let path = wide(path.as_os_str());
        with_descriptor(access, |descriptor| {
            // SAFETY: `path` ends with a zero, and `descriptor` lives through the call.
            unsafe { SetFileSecurityW(path.as_ptr(), parts, descriptor) }
        })
    }

    /// Ask Windows something with the access list `access`.
    fn with_descriptor(
        access: &str,
        ask: impl FnOnce(PSECURITY_DESCRIPTOR) -> i32,
    ) -> io::Result<()> {
        let access = wide(access.as_ref());
        let mut descriptor = null_mut();
        // SAFETY: `access` ends with a zero; the call allocates `descriptor`.
        done(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                access.as_ptr(),
                SDDL_REVISION_1,
                &raw mut descriptor,
                null::<u32>().cast_mut(),
            )
        })?;
        let result = done(ask(descriptor));
        // SAFETY: `descriptor` was allocated above and is freed once.
        unsafe { LocalFree(descriptor) };
        result
    }

    /// The rights that a closed file or folder denies to everybody.
    #[derive(Clone, Copy)]
    pub(crate) struct Fence {
        /// Write, append, attributes, delete, and delete what is inside.
        whole: u32,
        /// Delete, and delete what is inside: for the folder above an old path, and for the lock file,
        /// which nobody could make again in its closed folder.
        stays: u32,
        pub parents: bool,
    }

    pub(crate) const FENCE: Fence = Fence {
        whole: 0x1_0156,
        stays: 0x1_0040,
        parents: true,
    };
    #[cfg(test)]
    pub(crate) const TEST_FENCE: Fence = FENCE;

    impl Fence {
        fn mask(self, whole: bool) -> u32 {
            if whole { self.whole } else { self.stays }
        }
    }

    pub(crate) fn is_fenced(path: &Path, fence: Fence, whole: bool) -> io::Result<bool> {
        let access = access(path, &fs::symlink_metadata(path)?)?;
        Ok(sddl::is_denied(&access, fence.mask(whole)))
    }

    pub(crate) fn fence(path: &Path, fence: Fence, whole: bool, on: bool) -> io::Result<()> {
        let access = access(path, &fs::symlink_metadata(path)?)?;
        let mask = fence.mask(whole);
        let wanted = if on {
            sddl::denied(&access, mask)
        } else {
            sddl::allowed_again(&access, mask)
        };
        wanted?.map_or(Ok(()), |wanted| {
            set_rights(path, &wanted, DACL_SECURITY_INFORMATION)
        })
    }

    /// Turns the right to restore files on or off for the calling thread alone. An administrator's console
    /// has it off, a session over ssh has it on; with it Windows lets a rename pass every access list.
    #[cfg(test)]
    pub(crate) fn restore_right(on: bool) {
        use windows_sys::Win32::Security::{
            AdjustTokenPrivileges, ImpersonateSelf, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
            SE_PRIVILEGE_ENABLED, SecurityImpersonation, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES,
        };
        use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};
        // SAFETY: no pointers. Once only: each call copies the rights of the process again.
        unsafe { done(ImpersonateSelf(SecurityImpersonation)).unwrap() };
        for name in ["SeRestorePrivilege", "SeBackupPrivilege"] {
            let name = wide(name.as_ref());
            let mut wanted = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: windows_sys::Win32::Foundation::LUID {
                        LowPart: 0,
                        HighPart: 0,
                    },
                    Attributes: if on { SE_PRIVILEGE_ENABLED } else { 0 },
                }],
            };
            let mut token = 0;
            // SAFETY: the names end with a zero and every place lives through its call; the token is closed.
            unsafe {
                done(LookupPrivilegeValueW(
                    std::ptr::null(),
                    name.as_ptr(),
                    &raw mut wanted.Privileges[0].Luid,
                ))
                .unwrap();
                done(OpenThreadToken(
                    GetCurrentThread(),
                    TOKEN_ADJUST_PRIVILEGES,
                    1,
                    &raw mut token,
                ))
                .unwrap();
                let set =
                    AdjustTokenPrivileges(token, 0, &raw const wanted, 0, null_mut(), null_mut());
                windows_sys::Win32::Foundation::CloseHandle(token);
                done(set).unwrap();
            }
        }
    }

    /// A disk of this machine, whose file system has access lists.
    pub(crate) fn can_fence(path: &Path) -> io::Result<bool> {
        let path = wide(path.as_os_str());
        let mut root = [0u16; 261];
        let mut flags = 0;
        // SAFETY: `path` ends with a zero, and the buffer has the length that is given.
        done(unsafe { GetVolumePathNameW(path.as_ptr(), root.as_mut_ptr(), 261) })?;
        // SAFETY: `root` ends with a zero; the call fills `flags` and accepts no place for the rest.
        done(unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                &raw mut flags,
                null_mut(),
                0,
            )
        })?;
        // SAFETY: `root` ends with a zero.
        let fixed = unsafe { GetDriveTypeW(root.as_ptr()) } == 3;
        Ok(fixed && flags & FILE_PERSISTENT_ACLS != 0 && flags & FILE_READ_ONLY_VOLUME == 0)
    }

    const FILE_PERSISTENT_ACLS: u32 = 0x8;
    const FILE_READ_ONLY_VOLUME: u32 = 0x8_0000;

    /// Flushes the journal of the volume, which holds the access lists. Needs an administrator.
    pub(crate) fn sync_volume(path: &Path) -> io::Result<()> {
        let path = wide(path.as_os_str());
        let (mut root, mut name) = ([0u16; 261], [0u16; 64]);
        // SAFETY: `path` ends with a zero, and the buffer has the length that is given.
        done(unsafe { GetVolumePathNameW(path.as_ptr(), root.as_mut_ptr(), 261) })?;
        // SAFETY: as above, for `root`.
        done(unsafe { GetVolumeNameForVolumeMountPointW(root.as_ptr(), name.as_mut_ptr(), 64) })?;
        // Without its last backslash the name is the volume, not its first folder.
        let end = name.iter().position(|unit| *unit == 0).unwrap_or(1);
        let volume = std::ffi::OsString::from_wide(&name[..end.saturating_sub(1)]);
        OpenOptions::new().write(true).open(volume)?.sync_all()
    }

    pub fn is_administrator() -> bool {
        // SAFETY: it has no arguments and cannot fail.
        unsafe { IsUserAnAdmin() != 0 }
    }

    /// The number that Windows counts up at each boot. Should a fast start-up keep it, the set-up goes on
    /// waiting for a restart, and that is right: the services of the old session live on in it.
    pub(crate) fn boot() -> io::Result<String> {
        const KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters";
        let (key, name) = (wide(KEY.as_ref()), wide("BootId".as_ref()));
        let (mut number, mut size) = (0u32, 4u32);
        // SAFETY: the names end with a zero, and `size` is the size of `number`.
        let result = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_DWORD,
                null_mut(),
                (&raw mut number).cast(),
                &raw mut size,
            )
        };
        match result {
            0 => Ok(number.to_string()),
            error => Err(io::Error::from_raw_os_error(error as i32)),
        }
    }

    /// The clock of [`crate::Host::elapsed_ms`]: the interrupt time counts sleep and hibernation.
    #[expect(clippy::unnecessary_wraps, reason = "the Unix version can fail")]
    pub(crate) fn elapsed_ms() -> io::Result<u64> {
        let mut time = 0;
        // SAFETY: `time` lives through the call, which fills it and cannot fail.
        unsafe { QueryInterruptTimePrecise(&raw mut time) };
        // In units of 100 ns.
        Ok(time / 10_000)
    }

    /// A new file has the rights of its folder. But its owner may be the account of the administrator who
    /// made it, and only the administrators as a group are trusted at the next start.
    pub(crate) fn own(path: &Path) -> io::Result<()> {
        if is_administrator() {
            set_rights(path, "O:BA", OWNER_SECURITY_INFORMATION)?;
        }
        Ok(())
    }

    pub(crate) use own as publish;

    pub(crate) fn publish_program(path: &Path) -> io::Result<()> {
        publish(path)
    }

    /// Owned by the administrators, the system or its installer, and no other account may write.
    pub(crate) fn administrators_own(
        path: &Path,
        data: &Metadata,
        above: bool,
    ) -> io::Result<bool> {
        Ok(sddl::administrators_alone_write(
            &access(path, data)?,
            above,
        ))
    }

    /// Close a folder that the set-up has made: users read, administrators and the system write.
    pub(crate) fn close_folder(path: &Path) -> io::Result<()> {
        set_access(path, CLOSED)
    }

    const CLOSED: &str = "O:BAG:BAD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";

    /// A new folder that is closed from its first moment. Only an administrator can give it that owner;
    /// anybody else, who no part of the set-up is for, gets the rights of the folder above.
    pub(crate) fn make_closed_folder(path: &Path) -> io::Result<()> {
        if !is_administrator() {
            return fs::create_dir(path);
        }
        let path = wide(path.as_os_str());
        with_descriptor(CLOSED, |descriptor| {
            let rights = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            // SAFETY: `path` ends with a zero, and `rights` and its descriptor live through the call.
            unsafe { CreateDirectoryW(path.as_ptr(), &raw const rights) }
        })
    }

    /// An administrator owns this file, nobody else can remove it or change its rights, and it has no
    /// other name. Another account may write into it, as [`lock_belongs_to`] lets that of a service.
    pub(crate) fn is_only_its_owners(path: &Path) -> io::Result<bool> {
        let file = open_to_look(path)?;
        let access = access(path, &file.metadata()?)?;
        Ok(names(&file)? == 1 && sddl::administrators_alone_write(&access, true))
    }

    /// It asks for no right to the content, so it opens also what a service holds alone.
    fn open_to_look(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    /// How many names the file at `path` has.
    pub(crate) fn names_at(path: &Path) -> io::Result<u64> {
        names(&open_to_look(path)?)
    }

    /// The same for an open file.
    pub(crate) fn names(file: &File) -> io::Result<u64> {
        // SAFETY: a zeroed structure of numbers is valid, and the call fills it.
        let mut data: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `file` owns a live handle, and `data` lives through the call.
        done(unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &raw mut data) })?;
        Ok(data.nNumberOfLinks.into())
    }

    /// As [`open_to_look`], to change who may use the file too. A link is opened itself, and that is no plain
    /// file.
    pub(crate) fn open_for_rights(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES | WRITE_DAC)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    /// Only `account`, the administrators and the system may open the lock of a service. `account` may
    /// also write into it: whoever may only read a file cannot keep others from reading it. The rights are
    /// changed on the open file of [`open_for_rights`], whatever has its name by now.
    pub(crate) fn lock_belongs_to(lock: &File, account: &str) -> io::Result<()> {
        let account = match account.to_lowercase().as_str() {
            "" | "localsystem" | r"nt authority\system" => None,
            r"nt authority\localservice" => Some("LS".into()),
            r"nt authority\networkservice" => Some("NS".into()),
            _ => Some(sid_of(account.strip_prefix(r".\").unwrap_or(account))?),
        };
        let account = account.map_or_else(String::new, |sid| format!("(A;;FRFW;;;{sid})"));
        let access = format!("D:P(A;;FA;;;SY)(A;;FA;;;BA){account}");
        with_descriptor(&access, |descriptor| {
            // SAFETY: `lock` owns a live handle, and `descriptor` lives through the call.
            unsafe {
                SetKernelObjectSecurity(
                    lock.as_raw_handle() as _,
                    DACL_SECURITY_INFORMATION,
                    descriptor,
                )
            }
        })
    }

    fn sid_of(account: &str) -> io::Result<String> {
        let account = wide(account.as_ref());
        // The longest identifier has 68 bytes, and eight-byte words align it.
        let mut sid = [0u64; 9];
        let mut domain = [0u16; 256];
        let (mut size, mut length, mut kind) = (72, 256, 0);
        // SAFETY: the name ends with a zero, and both buffers have the sizes that are given.
        done(unsafe {
            LookupAccountNameW(
                null(),
                account.as_ptr(),
                sid.as_mut_ptr().cast(),
                &raw mut size,
                domain.as_mut_ptr(),
                &raw mut length,
                &raw mut kind,
            )
        })?;
        let mut text = null_mut::<u16>();
        // SAFETY: `sid` was filled above; the call allocates `text`.
        done(unsafe { ConvertSidToStringSidW(sid.as_mut_ptr().cast(), &raw mut text) })?;
        // SAFETY: `text` ends with a zero, and is freed once.
        unsafe {
            let length = (0..).take_while(|&at| *text.add(at) != 0).count();
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text.cast());
            Ok(sid)
        }
    }

    /// Opens a file that nobody else can open for as long as this handle or an inherited one lives.
    pub(crate) fn open_alone(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    /// The answer to opening a file that somebody has open with [`open_alone`].
    pub(crate) fn is_in_use(error: &io::Error) -> bool {
        is_error(error, ERROR_SHARING_VIOLATION)
    }

    fn is_error(error: &io::Error, code: u32) -> bool {
        error.raw_os_error() == Some(code as i32)
    }

    /// A new file with `text`, which [`read_held`] finds for as long as the returned one is open. A lock
    /// would keep every other program from reading it.
    pub(crate) fn write_held(path: &Path, text: &[u8]) -> io::Result<File> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(path)?;
        file.write_all(text)?;
        Ok(file)
    }

    /// The text of a file of [`write_held`]; `None` when the program that wrote it is gone: only then can
    /// it be opened by someone who lets nobody write.
    pub(crate) fn read_held(path: &Path) -> io::Result<Option<String>> {
        let alone = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path);
        match alone {
            Ok(_) => Ok(None),
            Err(error) if is_in_use(&error) => {
                io::read_to_string(open_not_followed(path)?).map(Some)
            }
            Err(error) => Err(error),
        }
    }

    /// Every running program that this account may look at: an administrator sees all.
    pub(crate) fn programs() -> io::Result<Vec<Program>> {
        let mut found = Vec::new();
        // SAFETY: zero is a valid value of every field; the size is set before the first call, and both
        // handles are closed once.
        unsafe {
            let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if all == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let mut one: PROCESSENTRY32W = std::mem::zeroed();
            one.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(all, &raw mut one);
            while more != 0 {
                found.extend(path_of(one.th32ProcessID).map(|path| Program {
                    id: one.th32ProcessID,
                    parent: one.th32ParentProcessID,
                    path,
                }));
                more = Process32NextW(all, &raw mut one);
            }
            CloseHandle(all);
        }
        Ok(found)
    }

    /// `None` for one that ended meanwhile, and for one that is not ours to look at.
    fn path_of(id: u32) -> Option<PathBuf> {
        // The longest path that Windows has.
        let mut path = vec![0u16; 1 << 15];
        let mut length = path.len() as u32;
        // SAFETY: `path` has room for `length` letters, and the handle is closed once.
        let read = unsafe {
            let program = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
            if program == 0 {
                return None;
            }
            let read = QueryFullProcessImageNameW(program, 0, path.as_mut_ptr(), &raw mut length);
            CloseHandle(program);
            read
        };
        (read != 0).then(|| String::from_utf16_lossy(&path[..length as usize]).into())
    }

    fn home_of(account: &str) -> io::Result<Option<PathBuf>> {
        let sid = match account.to_lowercase().as_str() {
            "" | "localsystem" | r"nt authority\system" => "S-1-5-18".into(),
            r"nt authority\localservice" => "S-1-5-19".into(),
            r"nt authority\networkservice" => "S-1-5-20".into(),
            _ => sid_of(account.strip_prefix(r".\").unwrap_or(account))?,
        };
        let home = Key::open(PROFILES).and_then(|key| key.text(&sid, "ProfileImagePath"));
        match home {
            Ok(home) => Ok(home.map(|home| expanded(&home).into())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Every program started from now on has this file open too.
    pub(crate) fn inherit(file: &File) -> io::Result<()> {
        // SAFETY: the handle is open for as long as `file` lives.
        done(unsafe {
            SetHandleInformation(
                file.as_raw_handle() as isize,
                HANDLE_FLAG_INHERIT,
                HANDLE_FLAG_INHERIT,
            )
        })
    }

    /// However this program ends, Windows then ends every program that it started.
    pub(crate) fn end_with_this_program() -> io::Result<()> {
        // SAFETY: both pointers may be null: a job without a name that nobody inherits.
        let job = unsafe { CreateJobObjectW(null(), null()) };
        if job == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: zero is a valid value of every field.
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        // A program may still start one that it wants to outlive it, as without this job.
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        // SAFETY: `job` was made above and `limits` has the size that is given. The job is never closed
        // here: Windows does that when this program ends.
        unsafe {
            done(SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            ))?;
            done(AssignProcessToJobObject(job, GetCurrentProcess()))
        }
    }

    /// One line in the application log of this machine.
    pub(crate) fn log_error(text: &str) {
        let (source, text) = (wide("Ragon".as_ref()), wide(text.as_ref()));
        // SAFETY: all names end with a zero and live through the calls. Nothing can be done on failure.
        unsafe {
            let log = RegisterEventSourceW(null(), source.as_ptr());
            if log != 0 {
                ReportEventW(
                    log,
                    EVENTLOG_ERROR_TYPE,
                    0,
                    1,
                    null_mut(),
                    1,
                    0,
                    &text.as_ptr(),
                    null(),
                );
                DeregisterEventSource(log);
            }
        }
    }

    /// The text with every `%name%` replaced.
    pub(crate) fn expanded(text: &str) -> String {
        let from = wide(text.as_ref());
        // SAFETY: `from` ends with a zero; without a buffer the call only asks for the size.
        let size = unsafe { ExpandEnvironmentStringsW(from.as_ptr(), null_mut(), 0) };
        let mut to = vec![0u16; size as usize];
        // SAFETY: as above, and the buffer has the size that is given.
        let size = unsafe { ExpandEnvironmentStringsW(from.as_ptr(), to.as_mut_ptr(), size) };
        to.truncate((size as usize).saturating_sub(1));
        String::from_utf16_lossy(&to)
    }

    /// The service manager of this machine.
    pub(crate) struct ServiceManager;

    const SERVICES: &str = r"SYSTEM\CurrentControlSet\Services";
    const PROFILES: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList";

    /// Work with one service, opened with these rights.
    fn with_service<T>(
        name: &str,
        rights: u32,
        work: impl FnOnce(isize) -> io::Result<T>,
    ) -> io::Result<T> {
        let name = wide(name.as_ref());
        // SAFETY: the name ends with a zero and lives through the call, null is this machine and its list
        // of services, and each handle is closed once.
        unsafe {
            let manager = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
            if manager == 0 {
                return Err(io::Error::last_os_error());
            }
            let service = OpenServiceW(manager, name.as_ptr(), rights);
            let done = if service == 0 {
                Err(io::Error::last_os_error())
            } else {
                let done = work(service);
                CloseServiceHandle(service);
                done
            };
            CloseServiceHandle(manager);
            done
        }
    }

    struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: opened by `Key::open` and closed once.
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn registry(result: u32) -> io::Result<()> {
        match result {
            0 => Ok(()),
            error => Err(io::Error::from_raw_os_error(error as i32)),
        }
    }

    impl Key {
        fn open(name: &str) -> io::Result<Self> {
            let (name, mut key) = (wide(name.as_ref()), 0);
            // SAFETY: `name` ends with a zero, and the call fills `key`.
            registry(unsafe {
                RegOpenKeyExW(HKEY_LOCAL_MACHINE, name.as_ptr(), 0, KEY_READ, &raw mut key)
            })?;
            Ok(Self(key))
        }

        fn names(&self) -> io::Result<Vec<String>> {
            let mut names = Vec::new();
            loop {
                // No name of a key is longer.
                let mut name = [0u16; 256];
                let mut length = 256;
                // SAFETY: the buffer has the length that is given; the rest may be null.
                let result = unsafe {
                    RegEnumKeyExW(
                        self.0,
                        names.len() as u32,
                        name.as_mut_ptr(),
                        &raw mut length,
                        null(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                    )
                };
                if result == ERROR_NO_MORE_ITEMS {
                    return Ok(names);
                }
                registry(result)?;
                names.push(String::from_utf16_lossy(&name[..length as usize]));
            }
        }

        /// A text value as it is stored; `None` when there is none.
        fn text(&self, service: &str, value: &str) -> io::Result<Option<String>> {
            let (service, value) = (wide(service.as_ref()), wide(value.as_ref()));
            let read = |buffer: *mut u16, size: &mut u32| {
                // SAFETY: the names end with a zero, and `size` is the size of `buffer`, which may be null.
                registry(unsafe {
                    RegGetValueW(
                        self.0,
                        service.as_ptr(),
                        value.as_ptr(),
                        RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
                        null_mut(),
                        buffer.cast(),
                        size,
                    )
                })
            };
            let mut size = 0;
            match read(null_mut(), &mut size) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                other => other?,
            }
            let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
            read(buffer.as_mut_ptr(), &mut size)?;
            let end = buffer.iter().position(|unit| *unit == 0);
            buffer.truncate(end.unwrap_or(buffer.len()));
            String::from_utf16(&buffer)
                .map(Some)
                .map_err(|_| io::Error::other("the command line is not text"))
        }

        fn number(&self, service: &str, value: &str) -> io::Result<u32> {
            let (service, value) = (wide(service.as_ref()), wide(value.as_ref()));
            let (mut number, mut size) = (0u32, 4u32);
            // SAFETY: the names end with a zero, and `size` is the size of `number`.
            registry(unsafe {
                RegGetValueW(
                    self.0,
                    service.as_ptr(),
                    value.as_ptr(),
                    RRF_RT_REG_DWORD,
                    null_mut(),
                    (&raw mut number).cast(),
                    &raw mut size,
                )
            })?;
            Ok(number)
        }
    }

    impl Services for ServiceManager {
        fn all(&self) -> crate::Result<Vec<Service>> {
            let read = || -> io::Result<Vec<Service>> {
                let key = Key::open(SERVICES)?;
                let mut found = Vec::new();
                for name in key.names()? {
                    let one = || -> io::Result<Option<Service>> {
                        let kind = key.number(&name, "Type")?;
                        let Some(command) = key.text(&name, "ImagePath")? else {
                            return Ok(None);
                        };
                        // The rest are drivers.
                        let program =
                            kind & (SERVICE_WIN32_OWN_PROCESS | SERVICE_WIN32_SHARE_PROCESS);
                        Ok((program != 0).then_some(Service {
                            account: key.text(&name, "ObjectName")?.unwrap_or_default(),
                            alone: kind & SERVICE_WIN32_SHARE_PROCESS == 0,
                            disabled: key.number(&name, "Start")? == SERVICE_DISABLED,
                            name: name.clone(),
                            command,
                        }))
                    };
                    match one() {
                        Ok(service) => found.extend(service),
                        // Removed just now, no service at all, or one that hides itself from administrators.
                        Err(error)
                            if matches!(
                                error.kind(),
                                io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                            ) => {}
                        Err(error) => return Err(io::Error::other(format!("{name}: {error}"))),
                    }
                }
                Ok(found)
            };
            read().map_err(|error| format!("the services of this machine cannot be read: {error}"))
        }

        fn set(&self, name: &str, command: &str) -> crate::Result<()> {
            let change = || -> io::Result<()> {
                let command = wide(command.as_ref());
                with_service(name, SERVICE_CHANGE_CONFIG, |service| {
                    // SAFETY: the service is open, the command line ends with a zero and lives through the
                    // call, and null leaves a value as it is.
                    done(unsafe {
                        ChangeServiceConfigW(
                            service,
                            SERVICE_NO_CHANGE,
                            SERVICE_NO_CHANGE,
                            SERVICE_NO_CHANGE,
                            command.as_ptr(),
                            null(),
                            null_mut(),
                            null(),
                            null(),
                            null(),
                            null(),
                        )
                    })
                })?;
                let key = Key::open(&format!(r"{SERVICES}\{name}"))?;
                // SAFETY: the key is open.
                registry(unsafe { RegFlushKey(key.0) })
            };
            change().map_err(|error| format!("the service {name} cannot be changed: {error}"))
        }

        fn home(&self, account: &str) -> crate::Result<Option<PathBuf>> {
            home_of(account).map_err(|error| format!("the home folder of {account}: {error}"))
        }

        fn running(&self, name: &str) -> crate::Result<Running> {
            let status = with_service(name, SERVICE_QUERY_STATUS, |service| {
                // SAFETY: zero is a valid value of every field, and `status` has the size that is given.
                unsafe {
                    let mut status: SERVICE_STATUS_PROCESS = std::mem::zeroed();
                    let mut size = 0;
                    done(QueryServiceStatusEx(
                        service,
                        SC_STATUS_PROCESS_INFO,
                        (&raw mut status).cast(),
                        size_of_val(&status) as u32,
                        &raw mut size,
                    ))?;
                    Ok(status)
                }
            })
            .map_err(|error| format!("the state of the service {name}: {error}"))?;
            Ok(match (status.dwCurrentState, status.dwWin32ExitCode) {
                (SERVICE_RUNNING, _) => Running::Yes(status.dwProcessId),
                (SERVICE_STOPPED, NO_ERROR | ERROR_SERVICE_NEVER_STARTED) => Running::No,
                (SERVICE_STOPPED, _) => Running::Failed,
                _ => Running::Changing,
            })
        }

        fn start(&self, name: &str) -> crate::Result<()> {
            // SAFETY: the service is open, and it gets no arguments.
            let started = with_service(name, SERVICE_START, |service| {
                done(unsafe { StartServiceW(service, 0, null()) })
            });
            match started {
                Err(error) if is_error(&error, ERROR_SERVICE_ALREADY_RUNNING) => Ok(()),
                started => started.map_err(|error| error.to_string()),
            }
        }

        fn stop(&self, name: &str) -> crate::Result<()> {
            // SAFETY: zero is a valid value of every field; the service is open and `status` is filled.
            let stopped = with_service(name, SERVICE_STOP, |service| unsafe {
                let mut status: SERVICE_STATUS = std::mem::zeroed();
                done(ControlService(
                    service,
                    SERVICE_CONTROL_STOP,
                    &raw mut status,
                ))
            });
            match stopped {
                Err(error) if is_error(&error, ERROR_SERVICE_NOT_ACTIVE) => Ok(()),
                stopped => stopped.map_err(|error| error.to_string()),
            }
        }
    }

    /// What this user can still write on the volume of `path`.
    pub(crate) fn free_bytes(path: &Path) -> io::Result<u64> {
        let path = wide(path.as_os_str());
        let mut free = 0;
        // SAFETY: `path` ends with a zero; the call fills `free` and accepts no place for the rest.
        done(unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &raw mut free, null_mut(), null_mut()) })?;
        Ok(free)
    }

    /// A sealed copy has the rights of the generations folder, which is closed to users.
    #[expect(clippy::unnecessary_wraps, reason = "the Unix version can fail")]
    pub(crate) fn seal(_path: &Path, _source: &Metadata) -> io::Result<()> {
        Ok(())
    }

    pub(crate) fn link(_to: &Path, _path: &Path) -> io::Result<()> {
        Err(io::Error::other("a Windows release has no links"))
    }

    pub(crate) fn bytes_on_disk(data: &Metadata) -> u64 {
        data.len().next_multiple_of(4096)
    }

    /// A file that is not sparse gets its clusters with its size.
    pub(crate) fn allocate(file: &File, length: u64) -> io::Result<()> {
        file.set_len(length)
    }
}
