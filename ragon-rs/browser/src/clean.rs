//! Owns a clean Chromium process and serializes access to its persistent profile.

use crate::devtools::DevToolsPipe;
use crate::guard::{CapStatus, MemoryCap};
use rustix::fs::{
    AtFlags, Dir, Mode as FileMode, OFlags, mkdirat, open, openat, renameat, unlinkat,
};
use rustix::io::Errno;
use serde_json::{Value, json};
use std::ffi::CStr;
#[cfg(target_os = "linux")]
use std::fs;
use std::fs::{File, Metadata, TryLockError};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// A client with a display uses a visible window. Nodes use headless Chromium.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Headed,
    Headless,
}

/// Runs one Chromium instance against the Ragon-owned profile. Dropping this handle attempts
/// to close the browser group. The profile remains reserved if the group outlives the server.
pub struct CleanBrowser {
    child: Option<Child>,
    pipe: Option<DevToolsPipe>,
    profile: Profile,
    mode: Mode,
    cap: CapStatus,
    kill: KillSwitch,
}

/// Ends a clean browser from another thread, without waiting for the call that holds it, and
/// keeps a new one from starting while it is engaged.
#[derive(Clone, Default)]
pub struct KillSwitch(Arc<Mutex<KillState>>);

#[derive(Default)]
struct KillState {
    /// The browser's process group, until its leader is reaped.
    group: Option<libc::pid_t>,
    engaged: bool,
}

impl KillSwitch {
    /// Kills the whole browser process group, and any that starts before [`Self::release`].
    pub fn engage(&self) {
        let mut state = self.lock();
        state.engaged = true;
        state.kill();
    }

    /// Lets the next browser start.
    pub fn release(&self) {
        self.lock().engaged = false;
    }

    /// Whether a browser started with this switch is not yet known to be gone.
    pub fn holds_browser(&self) -> bool {
        self.lock().group.is_some()
    }

    fn engaged(&self) -> bool {
        self.lock().engaged
    }

    fn started(&self, group: libc::pid_t) {
        let mut state = self.lock();
        state.group = Some(group);
        if state.engaged {
            state.kill();
        }
    }

    fn ended(&self) {
        self.lock().group = None;
    }

    fn lock(&self) -> MutexGuard<'_, KillState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl KillState {
    fn kill(&self) {
        if let Some(group) = self.group {
            // SAFETY: the group is cleared, under this lock, before its leader is reaped, so
            // the ID still names this browser's private process group.
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
    }
}

impl CleanBrowser {
    /// Starts a trusted Chromium executable and waits for a DevTools response.
    pub fn launch(executable: &Path, codex_home: &Path, mode: Mode) -> io::Result<Self> {
        Self::launch_with(executable, codex_home, mode, &KillSwitch::default())
    }

    /// Starts a browser with a switch that can end it from its first moment.
    pub fn launch_with(
        executable: &Path,
        codex_home: &Path,
        mode: Mode,
        kill: &KillSwitch,
    ) -> io::Result<Self> {
        Self::launch_capped(executable, codex_home, mode, None, kill)
    }

    /// Starts inside a memory scope when possible. The switch can end the browser whether
    /// the cap succeeds or the browser falls back to running uncapped.
    pub fn launch_capped(
        executable: &Path,
        codex_home: &Path,
        mode: Mode,
        cap: Option<&MemoryCap>,
        kill: &KillSwitch,
    ) -> io::Result<Self> {
        if !executable.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "An absolute Chromium executable path is required",
            ));
        }
        let profile = Profile::acquire(codex_home, true)?.expect("profile creation requested");
        let directory = profile.prepare()?;
        Self::launch_prepared(executable, profile, &directory, mode, cap, kill)
    }

    fn launch_prepared(
        executable: &Path,
        profile: Profile,
        directory: &File,
        mode: Mode,
        cap: Option<&MemoryCap>,
        kill: &KillSwitch,
    ) -> io::Result<Self> {
        // Chromium resolves "." to an absolute path for subsequent profile access.
        require_trusted_ancestry(directory)?;
        let (mut command, cap_status) = match cap {
            Some(cap) => cap.command(executable),
            None => (Command::new(executable), CapStatus::NotApplicable),
        };
        command
            .arg("--user-data-dir=.")
            .args([
                "--remote-debugging-pipe",
                "--enable-automation",
                "--profile-directory=Default",
                "--no-first-run",
                "--no-default-browser-check",
                // A page's request for a permission is denied without a prompt (§6.2, `BU18`).
                "--deny-permission-prompts",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // Linux Chromium can start a Crashpad helper in a separate session.
        #[cfg(target_os = "linux")]
        command.arg("--disable-breakpad");
        if matches!(mode, Mode::Headless) {
            command.arg("--headless");
        }
        command.arg("about:blank");

        let directory_fd = directory.as_raw_fd();
        let lock_fd = profile.lock.as_raw_fd();
        // SAFETY: Both descriptors stay open through spawn. These syscalls are
        // async-signal-safe, and the fresh child is not a process group leader.
        unsafe {
            command.pre_exec(move || {
                if libc::fchdir(directory_fd) == -1 {
                    return Err(io::Error::last_os_error());
                }
                let group = libc::setsid();
                if group == -1 {
                    return Err(io::Error::last_os_error());
                }
                // Publish ownership before exec, even if the server exits while spawning.
                // This child still shares the flock until exec closes its copy of the fd.
                let bytes = group.to_ne_bytes();
                let written = libc::pwrite(lock_fd, bytes.as_ptr().cast(), bytes.len(), 0);
                if written == -1 {
                    return Err(io::Error::last_os_error());
                }
                if written as usize != bytes.len() {
                    return Err(io::Error::from(io::ErrorKind::WriteZero));
                }
                Ok(())
            });
        }
        if kill.engaged() {
            return Err(io::Error::other("the browser is switched off"));
        }
        let (child, pipe) = DevToolsPipe::spawn(command)?;
        kill.started(child.id() as libc::pid_t);
        let mut browser = Self {
            child: Some(child),
            pipe: Some(pipe),
            profile,
            mode,
            cap: cap_status,
            kill: kill.clone(),
        };
        browser.wait_for_devtools(Instant::now() + STARTUP_TIMEOUT).map_err(|error| {
            io::Error::new(error.kind(), format!(
                "Clean Chromium failed to start its DevTools pipe ({error}). If the browser sandbox failed to start, run `ragon-admin host setup`."
            ))
        })?;
        Ok(browser)
    }

    /// Whether the browser runs inside a memory scope, and if not, why (`BU29`).
    pub const fn cap_status(&self) -> &CapStatus {
        &self.cap
    }

    /// Returns whether this clean browser was started headed or headless.
    pub const fn mode(&self) -> Mode {
        self.mode
    }

    /// Accesses the transport while this handle owns the process.
    pub fn devtools(&mut self) -> &mut DevToolsPipe {
        self.pipe
            .as_mut()
            .expect("pipe remains owned until shutdown")
    }

    /// Checks whether any process in the owned Chromium group is still running.
    pub fn is_running(&self) -> io::Result<bool> {
        match &self.child {
            Some(child) => group_has_live_processes(child.id() as libc::pid_t),
            None => Ok(false),
        }
    }

    /// Ends the clean browser while keeping its profile for the next session.
    pub fn close(mut self) -> io::Result<()> {
        self.shutdown(CLOSE_TIMEOUT)
    }

    fn wait_for_devtools(&mut self, deadline: Instant) -> io::Result<()> {
        let pipe = self.devtools();
        let id = pipe.send("Browser.getVersion", json!({}), None, deadline)?;
        loop {
            let message = pipe.receive(deadline)?;
            if message["id"].as_u64() == Some(id) {
                if message["result"]["protocolVersion"].as_str().is_some() {
                    return Ok(());
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "DevTools rejected the startup command",
                ));
            }
        }
    }

    fn shutdown(&mut self, timeout: Duration) -> io::Result<()> {
        let Some(child) = self.child.as_mut() else {
            return Ok(());
        };
        // Leave the leader unreaped until after the final signal. Even if a wrapper exits
        // early, its PID cannot be reused as the ID of an unrelated process group.
        let group = child.id() as libc::pid_t;
        if let Some(mut pipe) = self.pipe.take() {
            let deadline = Instant::now() + timeout;
            // EOF also asks Chromium to quit. Closing both descriptors unblocks its pipe threads.
            let _ = pipe.send("Browser.close", json!({}), None, deadline);
            drop(pipe);
            let _ = wait_for_group_exit(group, deadline);
        }
        // Confirm shutdown after signalling the whole group. In particular, a process could
        // have handed work to another group member while the graceful check enumerated PIDs.
        // SAFETY: The unreaped child reserves this positive, private process group ID.
        if unsafe { libc::killpg(group, libc::SIGKILL) } == -1 {
            let error = io::Error::last_os_error();
            // XNU answers EPERM, not ESRCH, when the unreaped leader is a zombie and every other
            // member is gone: nothing is left to signal. The group probe below decides.
            let gone = matches!(error.raw_os_error(), Some(libc::ESRCH))
                || (cfg!(target_os = "macos") && error.raw_os_error() == Some(libc::EPERM));
            if !gone {
                return Err(error);
            }
        }
        wait_for_group_exit(group, Instant::now() + CLOSE_TIMEOUT)?;
        self.kill.ended();
        child.wait()?;
        self.child = None;
        self.profile.lock.set_len(0)
    }
}

impl Drop for CleanBrowser {
    fn drop(&mut self) {
        let _ = self.shutdown(CLOSE_TIMEOUT);
    }
}

fn wait_for_group_exit(group: libc::pid_t, deadline: Instant) -> io::Result<()> {
    while group_has_live_processes(group)? {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The clean Chromium process group is still running",
            ));
        }
        thread::sleep(remaining.min(Duration::from_millis(20)));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn group_has_live_processes(group: libc::pid_t) -> io::Result<bool> {
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        if !entry
            .file_name()
            .as_encoded_bytes()
            .iter()
            .all(u8::is_ascii_digit)
        {
            continue;
        }
        let stat = match fs::read(entry.path().join("stat")) {
            Ok(stat) => stat,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                ) =>
            {
                continue;
            }
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => continue,
            Err(error) => return Err(error),
        };
        // comm can contain spaces and parentheses. The fields after its final ')' are
        // state, parent PID, and process group ID. The thread count is field 20.
        let Some(end_of_comm) = stat.iter().rposition(|&byte| byte == b')') else {
            continue;
        };
        let mut fields = stat[end_of_comm + 1..].split(|&byte| byte == b' ').skip(1);
        let state = fields.next();
        let process_group = fields
            .nth(1)
            .and_then(|field| std::str::from_utf8(field).ok())
            .and_then(|field| field.parse::<libc::pid_t>().ok());
        if process_group == Some(group) {
            // A Linux thread-group leader can be a zombie while its other threads still run.
            let has_other_threads = fields.nth(14).is_some_and(|count| count != b"1");
            if !matches!(state, Some(b"Z" | b"X")) || has_other_threads {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[cfg(target_os = "macos")]
fn group_has_live_processes(group: libc::pid_t) -> io::Result<bool> {
    const PROC_PGRP_ONLY: u32 = 2;
    let mut pids = vec![0 as libc::pid_t; 32];
    loop {
        let capacity = std::mem::size_of_val(pids.as_slice()) as libc::c_int;
        // SAFETY: The buffer is writable for exactly capacity bytes. libproc returns zero
        // both for an empty list and on error, so clear the calling thread's errno first.
        let count = unsafe {
            *libc::__error() = 0;
            libc::proc_listpids(
                PROC_PGRP_ONLY,
                group as u32,
                pids.as_mut_ptr().cast(),
                capacity,
            )
        };
        if count == 0 {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(0) => Ok(false),
                _ => Err(error),
            };
        }
        if count < capacity {
            pids.truncate(count as usize / std::mem::size_of::<libc::pid_t>());
            break;
        }
        pids.resize(pids.len() * 2, 0);
    }
    for pid in pids {
        if pid <= 0 {
            continue;
        }
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        // SAFETY: info is writable for size bytes and is read only after libproc fills it.
        let count = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            )
        };
        if count == size {
            // SAFETY: libproc returned the full size of this structure.
            let info = unsafe { info.assume_init() };
            if info.pbi_pgid == group as u32 && info.pbi_status != libc::SZOMB {
                return Ok(true);
            }
        } else {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
    }
    Ok(false)
}

/// Deletes only the dedicated clean profile once its browser group has stopped.
pub fn clear_profile(codex_home: &Path) -> io::Result<()> {
    if let Some(profile) = Profile::acquire(codex_home, false)? {
        profile.clear()?;
    }
    Ok(())
}

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const FILE_FLAGS: OFlags = OFlags::CLOEXEC
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);
const PRIVATE_DIR: FileMode = FileMode::from_bits_truncate(0o700);
const PRIVATE_FILE: FileMode = FileMode::from_bits_truncate(0o600);
const DISABLED_PREFERENCES: &[&[&str]] = &[
    &["credentials_enable_service"],
    &["credentials_enable_autosignin"],
    &["profile", "password_manager_enabled"],
    &["autofill", "profile_enabled"],
    &["autofill", "credit_card_enabled"],
];

struct Profile {
    root: File,
    lock: File,
}

impl Profile {
    fn acquire(codex_home: &Path, create: bool) -> io::Result<Option<Self>> {
        let Some(home) = open_browser_home(codex_home, create)? else {
            return Ok(None);
        };
        let Some(root) = owned_dir(&home, "browser", create, 0o022)? else {
            return Ok(None);
        };
        // Keep this file outside the deletable profile so clearing it cannot break the lock.
        let lock = File::from(openat(
            &root,
            "profile.lock",
            FILE_FLAGS | OFlags::RDWR | OFlags::CREATE,
            PRIVATE_FILE,
        )?);
        let metadata = lock.metadata()?;
        // SAFETY: geteuid has no arguments or preconditions.
        if !metadata.is_file()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o022 != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The browser profile lock must be a regular file owned by the current account with restricted permissions",
            ));
        }
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => profile_in_use(),
            TryLockError::Error(error) => error,
        })?;
        let profile = Self { root, lock };
        profile.check_previous_browser()?;
        Ok(Some(profile))
    }

    fn check_previous_browser(&self) -> io::Result<()> {
        let length = self.lock.metadata()?.len();
        if length == 0 {
            return Ok(());
        }
        let mut bytes = [0; size_of::<libc::pid_t>()];
        if length != bytes.len() as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid clean Chromium process group record",
            ));
        }
        self.lock.read_exact_at(&mut bytes, 0)?;
        let group = libc::pid_t::from_ne_bytes(bytes);
        if group <= 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid clean Chromium process group record",
            ));
        }
        // A kernel group probe still finds descendants after the leader and server exit.
        // Treat an occupied, recycled group ID as busy too. Never signal that group.
        // SAFETY: group is positive and signal zero only checks whether it exists.
        if unsafe { libc::killpg(group, 0) } == 0 {
            return Err(profile_in_use());
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::ESRCH) => self.lock.set_len(0),
            // XNU answers EPERM for a group whose only members are zombies; the process listing
            // tells that apart from a live group the probe may not signal.
            #[cfg(target_os = "macos")]
            Some(libc::EPERM) if !group_has_live_processes(group)? => self.lock.set_len(0),
            Some(libc::EPERM) => Err(profile_in_use()),
            _ => Err(error),
        }
    }

    fn prepare(&self) -> io::Result<File> {
        let profile =
            owned_dir(&self.root, "profile", true, 0o077)?.expect("profile creation requested");
        let default = owned_dir(&profile, "Default", true, 0o022)?
            .expect("Chromium Default creation requested");
        let mut preferences = read_preferences(&default)?.unwrap_or_else(|| json!({}));
        for keys in DISABLED_PREFERENCES {
            let (last, parents) = keys.split_last().expect("nonempty preference path");
            let mut section = &mut preferences;
            for key in parents {
                section = preference_object(section)?
                    .entry(*key)
                    .or_insert_with(|| json!({}));
            }
            preference_object(section)?.insert((*last).to_owned(), Value::Bool(false));
        }
        write_preferences(&default, &preferences)?;
        let verified = read_preferences(&default)?.unwrap_or(Value::Null);
        if DISABLED_PREFERENCES.iter().any(|keys| {
            keys.iter().fold(&verified, |value, key| &value[*key]) != &Value::Bool(false)
        }) {
            return Err(io::Error::other(
                "Could not verify clean Chromium preferences",
            ));
        }
        Ok(profile)
    }

    fn clear(&self) -> io::Result<()> {
        if let Some(profile) = owned_dir(&self.root, "profile", false, 0o077)? {
            remove_contents(&profile)?;
            unlinkat(&self.root, "profile", AtFlags::REMOVEDIR)?;
        }
        Ok(())
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        // A concurrent fork can still hold a copy of this descriptor until exec closes it.
        // Release the lock explicitly so that copy cannot hold up the next session.
        let _ = self.lock.unlock();
    }
}

fn profile_in_use() -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        "The clean browser profile is in use by another session",
    )
}

pub(crate) fn open_browser_home(path: &Path, create: bool) -> io::Result<Option<File>> {
    let path = std::path::absolute(path)?;
    let mut directory = File::from(open("/", DIRECTORY, FileMode::empty())?);
    require_trusted_directory(&directory.metadata()?)?;
    // Validate each parent before using it, and keep the verified home open for acquisition.
    // Resolving symlinks up front could hide a writable component of the configured path.
    for component in path.components() {
        let name = match component {
            Component::RootDir | Component::CurDir => continue,
            Component::Normal(name) => name,
            Component::ParentDir | Component::Prefix(_) => return Err(untrusted_directory()),
        };
        directory = match openat(&directory, name, DIRECTORY, FileMode::empty()) {
            Ok(child) => File::from(child),
            Err(Errno::NOENT) if !create => return Ok(None),
            Err(Errno::NOENT) => {
                match mkdirat(&directory, name, PRIVATE_DIR) {
                    Ok(()) | Err(Errno::EXIST) => (),
                    Err(error) => return Err(error.into()),
                }
                File::from(openat(&directory, name, DIRECTORY, FileMode::empty())?)
            }
            Err(Errno::LOOP | Errno::NOTDIR) => return Err(untrusted_directory()),
            Err(error) => return Err(error.into()),
        };
        require_trusted_directory(&directory.metadata()?)?;
    }
    Ok(Some(directory))
}

fn require_trusted_directory(metadata: &Metadata) -> io::Result<()> {
    // SAFETY: geteuid has no arguments or preconditions.
    let uid = unsafe { libc::geteuid() };
    // Sticky directories owned by root or this user protect trusted children from replacement.
    if (metadata.uid() != 0 && metadata.uid() != uid)
        || (metadata.mode() & 0o022 != 0 && metadata.mode() & 0o1000 == 0)
    {
        return Err(untrusted_directory());
    }
    Ok(())
}

fn require_trusted_ancestry(directory: &File) -> io::Result<()> {
    let mut directory = directory.try_clone()?;
    loop {
        let metadata = directory.metadata()?;
        require_trusted_directory(&metadata)?;
        let parent = File::from(openat(&directory, "..", DIRECTORY, FileMode::empty())?);
        let parent_metadata = parent.metadata()?;
        if metadata.ino() == parent_metadata.ino() && metadata.dev() == parent_metadata.dev() {
            return Ok(());
        }
        directory = parent;
    }
}

fn preference_object(value: &mut Value) -> io::Result<&mut serde_json::Map<String, Value>> {
    value.as_object_mut().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Expected an object in clean Chromium preferences",
        )
    })
}

fn read_preferences(dir: &File) -> io::Result<Option<Value>> {
    let file = match openat(
        dir,
        "Preferences",
        FILE_FLAGS | OFlags::RDONLY,
        FileMode::empty(),
    ) {
        Ok(file) => File::from(file),
        Err(Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Chromium Preferences must be a regular file",
        ));
    }
    Ok(Some(serde_json::from_reader(io::BufReader::new(file))?))
}

fn write_preferences(dir: &File, preferences: &Value) -> io::Result<()> {
    const TEMP: &str = "Preferences.ragon-tmp";
    // Only the profile lock owner writes this file. Remove a stale temporary file from an
    // interrupted launch without following it or modifying the existing Preferences.
    match unlinkat(dir, TEMP, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => (),
        Err(error) => return Err(error.into()),
    }
    let file = File::from(openat(
        dir,
        TEMP,
        FILE_FLAGS | OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
        PRIVATE_FILE,
    )?);
    serde_json::to_writer(&file, preferences)?;
    file.sync_all()?;
    renameat(dir, TEMP, dir, "Preferences")?;
    Ok(())
}

pub(crate) fn owned_dir(
    parent: &File,
    name: &str,
    create: bool,
    forbidden_permissions: u32,
) -> io::Result<Option<File>> {
    if create {
        match mkdirat(parent, name, PRIVATE_DIR) {
            Ok(()) | Err(Errno::EXIST) => (),
            Err(error) => return Err(error.into()),
        }
    }
    let dir = match openat(parent, name, DIRECTORY, FileMode::empty()) {
        Ok(dir) => File::from(dir),
        Err(Errno::NOENT) if !create => return Ok(None),
        Err(Errno::LOOP | Errno::NOTDIR) => return Err(untrusted_directory()),
        Err(error) => return Err(error.into()),
    };
    let metadata = dir.metadata()?;
    // SAFETY: geteuid has no arguments or preconditions.
    let uid = unsafe { libc::geteuid() };
    if metadata.uid() != uid || metadata.mode() & forbidden_permissions != 0 {
        return Err(untrusted_directory());
    }
    Ok(Some(dir))
}

fn untrusted_directory() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "The browser data path must be a directory owned by the current account with restricted permissions",
    )
}

fn remove_contents(parent: &File) -> io::Result<()> {
    for entry in Dir::read_from(parent)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == c"." || name == c".." {
            continue;
        }
        remove_entry(parent, name)?;
    }
    Ok(())
}

fn remove_entry(parent: &File, name: &CStr) -> io::Result<()> {
    match openat(parent, name, DIRECTORY, FileMode::empty()) {
        Ok(dir) => {
            remove_contents(&File::from(dir))?;
            unlinkat(parent, name, AtFlags::REMOVEDIR)?;
        }
        Err(Errno::LOOP | Errno::NOTDIR) => unlinkat(parent, name, AtFlags::empty())?,
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    use crate::guard::CLEAN_MEMORY_CAP_MIB;
    use std::fs::{self, DirBuilder};
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().canonicalize().unwrap().join(format!(
                "ragon-browser-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            DirBuilder::new().mode(0o700).create(&dir).unwrap();
            Self(dir)
        }

        fn executable(&self, script: &str) -> PathBuf {
            let path = self.0.join("chromium");
            fs::write(&path, format!("#!/bin/bash\nset -eu\n{script}")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const BROWSER: &str = r#"
profile=""
for arg in "$@"; do
    case "$arg" in
        --user-data-dir=*) profile=${arg#--user-data-dir=} ;;
        --remote-debugging-pipe) debugging_pipe=true ;;
        --headless) headless=true ;;
        --profile-directory=Default) default_profile=true ;;
        --enable-automation|--disable-breakpad|--no-first-run|--no-default-browser-check|--deny-permission-prompts|about:blank) ;;
        *) exit 20 ;;
    esac
done
"#;

    #[test]
    fn closes_and_reopens_a_persistent_profile() {
        let scratch = Scratch::new();
        let executable = scratch.executable(&format!(
            "{BROWSER}{}",
            r#"
[[ "$profile" = . && "$debugging_pipe" = true && "$default_profile" = true ]]
# Capture the file before the first DevTools request, as Chromium would read it on startup.
cp "$profile/Default/Preferences" "$profile/launch-preferences"
printf '%s\n' "${headless:-false}" > "$profile/headless"
IFS= read -r -d '' request <&3
[[ "$request" = *'"method":"Browser.getVersion"'* ]]
printf '%s\0' '{"method":"Target.targetCreated","params":{}}' >&4
printf '%s\0' '{"id":1,"result":{"protocolVersion":"1.3"}}' >&4
IFS= read -r -d '' request <&3
[[ "$request" = *'"method":"Browser.close"'* ]]
printf 'closed\n' >> "$profile/session"
"#
        ));
        let root = scratch.0.join("browser");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        let profile = root.join("profile");
        let browser = CleanBrowser::launch(&executable, &scratch.0, Mode::Headless).unwrap();
        assert!(browser.is_running().unwrap());
        assert_eq!(
            launch_preferences(&profile),
            json!({
                "credentials_enable_service": false,
                "credentials_enable_autosignin": false,
                "profile": {"password_manager_enabled": false},
                "autofill": {"profile_enabled": false, "credit_card_enabled": false},
            })
        );
        assert_eq!(
            fs::read_to_string(profile.join("headless")).unwrap(),
            "true\n"
        );
        assert!(matches!(
            CleanBrowser::launch(&executable, &scratch.0, Mode::Headless),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock
        ));
        assert_eq!(
            clear_profile(&scratch.0).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );

        browser.close().unwrap();
        assert_eq!(
            fs::read_to_string(profile.join("session")).unwrap(),
            "closed\n"
        );

        fs::write(
            profile.join("Default/Preferences"),
            json!({
                "credentials_enable_service": true,
                "credentials_enable_autosignin": true,
                "profile": {"password_manager_enabled": true, "name": "Agent"},
                "autofill": {"profile_enabled": true, "credit_card_enabled": true},
                "session": {"restore_on_startup": 1},
            })
            .to_string(),
        )
        .unwrap();
        let browser = CleanBrowser::launch(&executable, &scratch.0, Mode::Headed).unwrap();
        assert_eq!(
            launch_preferences(&profile),
            json!({
                "credentials_enable_service": false,
                "credentials_enable_autosignin": false,
                "profile": {"password_manager_enabled": false, "name": "Agent"},
                "autofill": {"profile_enabled": false, "credit_card_enabled": false},
                "session": {"restore_on_startup": 1},
            })
        );
        assert_eq!(
            fs::read_to_string(profile.join("headless")).unwrap(),
            "false\n"
        );
        drop(browser);
        assert_eq!(
            fs::read_to_string(profile.join("session")).unwrap(),
            "closed\nclosed\n"
        );

        fs::write(scratch.0.join("browser/other-data"), "keep").unwrap();
        clear_profile(&scratch.0).unwrap();
        clear_profile(&scratch.0).unwrap();
        assert!(!profile.exists());
        assert!(scratch.0.join("browser/other-data").exists());
    }

    #[test]
    fn launch_denies_permission_prompts_and_reports_its_mode() {
        let scratch = Scratch::new();
        let executable = scratch.executable(&format!(
            "{BROWSER}{}",
            r#"
args=" $* "
[[ "$args" = *" --deny-permission-prompts "* ]]
printf '%s\n' "${headless:-false}" > "$profile/headless"
IFS= read -r -d '' request <&3
printf '%s\0' '{"id":1,"result":{"protocolVersion":"1.3"}}' >&4
IFS= read -r -d '' request <&3
"#
        ));
        for mode in [Mode::Headed, Mode::Headless] {
            let browser = CleanBrowser::launch(&executable, &scratch.0, mode).unwrap();
            assert_eq!(browser.mode(), mode);
            let expected = if mode == Mode::Headless { "true\n" } else { "false\n" };
            assert_eq!(
                fs::read_to_string(scratch.0.join("browser/profile/headless")).unwrap(),
                expected
            );
            browser.close().unwrap();
        }
    }

    #[test]
    fn an_engaged_kill_switch_ends_a_browser_that_is_starting_and_lets_no_other_start() {
        let scratch = Scratch::new();
        // Never answers the startup command.
        let executable = scratch.executable(r#"touch "$0-launched"; exec sleep 60"#);
        let launched = scratch.0.join("chromium-launched");
        let kill = KillSwitch::default();
        let started = Instant::now();
        thread::scope(|scope| {
            let launch = scope.spawn(|| {
                CleanBrowser::launch_with(&executable, &scratch.0, Mode::Headless, &kill).is_err()
            });
            while !launched.exists() {
                assert!(started.elapsed() < STARTUP_TIMEOUT / 2, "no launch");
                thread::sleep(Duration::from_millis(10));
            }
            kill.engage();
            assert!(launch.join().unwrap());
        });
        assert!(started.elapsed() < STARTUP_TIMEOUT, "{:?}", started.elapsed());
        assert!(!kill.holds_browser());

        fs::remove_file(&launched).unwrap();
        assert!(CleanBrowser::launch_with(&executable, &scratch.0, Mode::Headless, &kill).is_err());
        assert!(!launched.exists());
    }

    fn launch_preferences(profile: &Path) -> Value {
        serde_json::from_slice(&fs::read(profile.join("launch-preferences")).unwrap()).unwrap()
    }

    #[test]
    fn malformed_preferences_prevent_launch() {
        let scratch = Scratch::new();
        let profile = scratch.0.join("browser/profile/Default");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&profile)
            .unwrap();
        let preferences = profile.join("Preferences");
        fs::write(&preferences, b"{").unwrap();
        let executable = scratch.executable(r#"touch "$0-launched""#);
        assert!(CleanBrowser::launch(&executable, &scratch.0, Mode::Headless).is_err());
        assert!(!scratch.0.join("chromium-launched").exists());
        assert_eq!(fs::read(&preferences).unwrap(), b"{");
    }

    #[test]
    fn releasing_the_profile_unlocks_even_with_an_inherited_descriptor() {
        let scratch = Scratch::new();
        let profile = Profile::acquire(&scratch.0, true).unwrap().unwrap();
        let inherited_descriptor = profile.lock.try_clone().unwrap();
        drop(profile);
        assert!(Profile::acquire(&scratch.0, false).unwrap().is_some());
        drop(inherited_descriptor);
    }

    #[test]
    fn failed_start_releases_profile_and_reports_sandbox_setup() {
        let scratch = Scratch::new();
        let executable = scratch.executable("exit 83");
        let Err(error) = CleanBrowser::launch(&executable, &scratch.0, Mode::Headless) else {
            panic!("a child which exits during startup must fail");
        };
        assert!(error.to_string().contains("ragon-admin host setup"));
        clear_profile(&scratch.0).unwrap();
    }

    #[test]
    fn shutdown_kills_the_descendant_left_by_an_exiting_wrapper() {
        let scratch = Scratch::new();
        let executable = scratch.executable(
            r#"
IFS= read -r -d '' request <&3
sleep 30 3<&- 4>&- &
printf '%s\0' '{"id":1,"result":{"protocolVersion":"1.3"}}' >&4
IFS= read -r -d '' request <&3
[[ "$request" = *'"method":"Browser.close"'* ]]
exit 0
"#,
        );
        let mut browser = CleanBrowser::launch(&executable, &scratch.0, Mode::Headless).unwrap();
        let group = browser.child.as_ref().unwrap().id() as libc::pid_t;
        assert!(browser.is_running().unwrap());
        assert_eq!(
            clear_profile(&scratch.0).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        browser.shutdown(Duration::from_millis(100)).unwrap();
        assert!(!group_has_live_processes(group).unwrap());
        drop(browser);
        clear_profile(&scratch.0).unwrap();
    }

    #[test]
    fn profile_cannot_be_cleared_after_server_exit_with_a_live_descendant() {
        const SERVER_HOME: &str = "RAGON_TEST_ORPHANED_BROWSER_HOME";
        if let Some(home) = std::env::var_os(SERVER_HOME) {
            let home = Path::new(&home);
            let mut browser =
                CleanBrowser::launch(&home.join("chromium"), home, Mode::Headless).unwrap();
            // The browser wrapper has exited and been reaped. Only its descendant remains.
            assert!(browser.child.as_mut().unwrap().wait().unwrap().success());
            assert!(browser.is_running().unwrap());
            // Model a server exit without any browser shutdown or Rust destructor.
            std::process::exit(0);
        }

        let scratch = Scratch::new();
        let executable = scratch.executable(
            r#"
IFS= read -r -d '' request <&3
sleep 30 3<&- 4>&- &
printf '%s\n' "$$" > "$0-group"
printf '%s\0' '{"id":1,"result":{"protocolVersion":"1.3"}}' >&4
"#,
        );
        let server = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "clean::tests::profile_cannot_be_cleared_after_server_exit_with_a_live_descendant",
            ])
            .env(SERVER_HOME, &scratch.0)
            .status()
            .unwrap();
        let group: libc::pid_t = fs::read_to_string(executable.with_file_name("chromium-group"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let live = group_has_live_processes(group).unwrap();
        let clear = clear_profile(&scratch.0);
        // SAFETY: The fixture owns this private group and its sleeping descendant is still live.
        if live {
            assert_eq!(unsafe { libc::killpg(group, libc::SIGKILL) }, 0);
        }
        assert!(server.success());
        assert!(live);
        assert_eq!(clear.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert!(
            scratch
                .0
                .join("browser/profile/Default/Preferences")
                .is_file()
        );
    }

    #[test]
    fn launch_and_clear_after_an_ancestor_swap_stay_in_the_locked_directory() {
        let scratch = Scratch::new();
        let ancestor = scratch.0.join("ancestor");
        let home = ancestor.join("home");
        let replacement = scratch.0.join("replacement");
        let replacement_home = replacement.join("home");
        let original = Profile::acquire(&home, true).unwrap().unwrap();
        let directory = original.prepare().unwrap();
        let other = Profile::acquire(&replacement_home, true).unwrap().unwrap();
        other.prepare().unwrap();
        let sentinel = replacement_home.join("browser/profile/keep");
        fs::write(&sentinel, "keep").unwrap();
        let outside = scratch.0.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep"), "outside").unwrap();
        symlink(&outside, home.join("browser/profile/link")).unwrap();

        let moved = scratch.0.join("moved");
        fs::rename(&ancestor, &moved).unwrap();
        fs::rename(&replacement, &ancestor).unwrap();

        let executable = scratch.executable(&format!(
            "{BROWSER}{}",
            r#"
profile=$(cd "$profile" && pwd -P)
[[ -f "$profile/Default/Preferences" && ! -e "$profile/keep" ]]
printf 'launched\n' > "$profile/launch-marker"
IFS= read -r -d '' request <&3
printf '%s\0' '{"id":1,"result":{"protocolVersion":"1.3"}}' >&4
IFS= read -r -d '' request <&3
"#,
        ));
        let mut browser = CleanBrowser::launch_prepared(
            &executable,
            original,
            &directory,
            Mode::Headless,
            None,
            &KillSwitch::default(),
        )
        .unwrap();
        assert!(moved.join("home/browser/profile/launch-marker").is_file());
        assert!(!home.join("browser/profile/launch-marker").exists());
        browser.shutdown(CLOSE_TIMEOUT).unwrap();
        browser.profile.clear().unwrap();
        assert!(!moved.join("home/browser/profile").exists());
        assert_eq!(fs::read_to_string(outside.join("keep")).unwrap(), "outside");
        assert_eq!(
            fs::read_to_string(home.join("browser/profile/keep")).unwrap(),
            "keep"
        );
        assert_eq!(
            clear_profile(&home).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn launch_refuses_a_writable_ancestor() {
        let scratch = Scratch::new();
        let ancestor = scratch.0.join("ancestor");
        fs::create_dir(&ancestor).unwrap();
        fs::set_permissions(&ancestor, fs::Permissions::from_mode(0o777)).unwrap();
        let home = ancestor.join("home");
        let executable = scratch.executable(r#"touch "$0-launched""#);
        assert!(matches!(
            CleanBrowser::launch(&executable, &home, Mode::Headless),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied
        ));
        assert!(!home.exists());
        assert!(!scratch.0.join("chromium-launched").exists());
    }

    #[test]
    fn fresh_clear_refuses_an_unlocked_replacement() {
        const CLEAR_CHILD: &str = "RAGON_TEST_BROWSER_CLEAR_CHILD";
        if std::env::var_os(CLEAR_CHILD).is_some() {
            std::process::exit(crate::mcp::run_cli(&["clear".to_owned()]));
        }

        let scratch = Scratch::new();
        let replacement = scratch.0.join("replacement");
        let profile = Profile::acquire(&replacement, true).unwrap().unwrap();
        profile.prepare().unwrap();
        drop(profile);
        let sentinel = replacement.join("browser/profile/keep");
        fs::write(&sentinel, "keep").unwrap();
        let lock = replacement.join("browser/profile.lock");
        fs::remove_file(&lock).unwrap();

        let ancestor = scratch.0.join("ancestor");
        fs::create_dir(&ancestor).unwrap();
        fs::set_permissions(&ancestor, fs::Permissions::from_mode(0o777)).unwrap();
        let home = ancestor.join("home");
        symlink(&replacement, &home).unwrap();

        let clear = Command::new(std::env::current_exe().unwrap())
            .args([
                "--nocapture",
                "--exact",
                "clean::tests::fresh_clear_refuses_an_unlocked_replacement",
            ])
            .env(CLEAR_CHILD, "1")
            .env("CODEX_HOME", &home)
            .output()
            .unwrap();
        assert_eq!(clear.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&clear.stderr).contains("restricted permissions"));
        assert_eq!(fs::read_to_string(&sentinel).unwrap(), "keep");
        assert!(!lock.exists());

        // A directory replacement under the writable ancestor must be refused too.
        fs::remove_file(&home).unwrap();
        fs::rename(&replacement, &home).unwrap();
        assert_eq!(
            clear_profile(&home).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            fs::read_to_string(home.join("browser/profile/keep")).unwrap(),
            "keep"
        );
        assert!(!home.join("browser/profile.lock").exists());
    }

    #[test]
    fn a_symlink_cannot_substitute_another_profile() {
        let scratch = Scratch::new();
        let other_profile = scratch.0.join("other");
        DirBuilder::new()
            .mode(0o700)
            .create(&other_profile)
            .unwrap();
        fs::write(other_profile.join("keep"), "keep").unwrap();
        let profile = Profile::acquire(&scratch.0, true).unwrap().unwrap();
        drop(profile);
        symlink(&other_profile, scratch.0.join("browser/profile")).unwrap();

        let executable = scratch.executable("exit 83");
        assert!(matches!(
            CleanBrowser::launch(&executable, &scratch.0, Mode::Headless),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied
        ));
        assert_eq!(
            clear_profile(&scratch.0).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(other_profile.join("keep").exists());
    }

    /// A browser that answers the start-up handshake and then waits for `Browser.close`.
    const HANDSHAKE_BROWSER: &str = r#"
IFS= read -r -d '' request <&3
[[ "$request" = *'"method":"Browser.getVersion"'* ]]
printf '%s\0' '{"id":1,"result":{"protocolVersion":"1.3"}}' >&4
IFS= read -r -d '' request <&3
"#;

    fn prepare_browser_root(scratch: &Scratch) {
        let root = scratch.0.join("browser");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A stand-in for `systemd-run` that logs what it was given and, like the real one in scope
    /// mode, replaces itself with the command after `--`.
    fn fake_systemd_run(scratch: &Scratch) -> PathBuf {
        let path = scratch.0.join("systemd-run");
        let log = scratch.0.join("systemd-run.log");
        fs::write(
            &path,
            format!(
                "#!/bin/bash\nprintf '%s\\n' \"$*\" >> '{}'\nwhile [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n",
                log.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[test]
    fn a_capped_launch_runs_the_browser_inside_the_scope_wrapper() {
        let scratch = Scratch::new();
        prepare_browser_root(&scratch);
        let executable = scratch.executable(&format!("{BROWSER}{HANDSHAKE_BROWSER}"));
        let cap = MemoryCap {
            systemd_run: fake_systemd_run(&scratch),
            memory_max_mib: 2560,
        };
        let browser =
            CleanBrowser::launch_capped(
            &executable,
            &scratch.0,
            Mode::Headless,
            Some(&cap),
            &KillSwitch::default(),
        )
        .unwrap();
        assert_eq!(browser.cap_status(), &CapStatus::Capped(2560));
        // The wrapper's process is the browser's own: the group the server kills is the browser's.
        assert!(browser.is_running().unwrap());
        browser.close().unwrap();
        let log = fs::read_to_string(scratch.0.join("systemd-run.log")).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), 2, "{log}");
        assert_eq!(
            lines[0],
            "--user --scope --quiet -p MemoryMax=2560M -p MemorySwapMax=0 -- true"
        );
        assert!(
            lines[1]
                .starts_with("--user --scope --quiet -p MemoryMax=2560M -p MemorySwapMax=0 -- ")
                && lines[1].contains("chromium --user-data-dir=. --remote-debugging-pipe"),
            "{log}"
        );
    }

    #[test]
    fn the_kill_switch_ends_a_capped_browser() {
        let scratch = Scratch::new();
        prepare_browser_root(&scratch);
        let executable = scratch.executable(&format!("{BROWSER}{HANDSHAKE_BROWSER}"));
        let cap = MemoryCap {
            systemd_run: fake_systemd_run(&scratch),
            memory_max_mib: 2560,
        };
        let kill = KillSwitch::default();
        let browser =
            CleanBrowser::launch_capped(&executable, &scratch.0, Mode::Headless, Some(&cap), &kill)
                .unwrap();
        assert_eq!(browser.cap_status(), &CapStatus::Capped(2560));
        assert!(browser.is_running().unwrap());

        kill.engage();
        let group = browser.child.as_ref().unwrap().id() as libc::pid_t;
        wait_for_group_exit(group, Instant::now() + CLOSE_TIMEOUT).unwrap();
        browser.close().unwrap();
        assert!(!kill.holds_browser());
    }

    #[test]
    fn a_launch_without_systemd_runs_uncapped_and_says_why() {
        let scratch = Scratch::new();
        prepare_browser_root(&scratch);
        let executable = scratch.executable(&format!("{BROWSER}{HANDSHAKE_BROWSER}"));
        let cap = MemoryCap {
            systemd_run: scratch.0.join("no-such-systemd-run"),
            memory_max_mib: 2560,
        };
        let browser =
            CleanBrowser::launch_capped(
            &executable,
            &scratch.0,
            Mode::Headless,
            Some(&cap),
            &KillSwitch::default(),
        )
        .unwrap();
        assert_eq!(
            browser.cap_status(),
            &CapStatus::Failed("systemd-run is not installed".into())
        );
        assert!(browser.cap_status().notice().is_some());
        assert!(browser.is_running().unwrap());
        browser.close().unwrap();
    }

    /// The real thing, where the user's systemd can make a scope: the browser lands in its own
    /// `.scope` unit whose `memory.max` is the cap and whose swap is off. Skipped elsewhere.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_real_scope_caps_the_browsers_memory_and_swap() {
        let Some(cap) = MemoryCap::system_default() else {
            return;
        };
        if Command::new(&cap.systemd_run)
            .args(["--user", "--scope", "--quiet", "--", "true"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| !status.success())
            .unwrap_or(true)
        {
            eprintln!("skipped: this host has no user systemd scope");
            return;
        }
        let scratch = Scratch::new();
        prepare_browser_root(&scratch);
        let executable = scratch.executable(&format!(
            "{BROWSER}{}{HANDSHAKE_BROWSER}",
            r#"
path=$(cut -d: -f3 /proc/self/cgroup)
cat "/sys/fs/cgroup$path/memory.max" > ./memory-max
cat "/sys/fs/cgroup$path/memory.swap.max" > ./swap-max
echo "$path" > ./cgroup-path
"#
        ));
        let browser =
            CleanBrowser::launch_capped(
            &executable,
            &scratch.0,
            Mode::Headless,
            Some(&cap),
            &KillSwitch::default(),
        )
        .unwrap();
        assert_eq!(
            browser.cap_status(),
            &CapStatus::Capped(CLEAN_MEMORY_CAP_MIB)
        );
        let profile = scratch.0.join("browser/profile");
        assert_eq!(
            fs::read_to_string(profile.join("memory-max"))
                .unwrap()
                .trim(),
            (CLEAN_MEMORY_CAP_MIB * 1024 * 1024).to_string()
        );
        assert_eq!(
            fs::read_to_string(profile.join("swap-max")).unwrap().trim(),
            "0"
        );
        assert!(
            fs::read_to_string(profile.join("cgroup-path"))
                .unwrap()
                .trim()
                .ends_with(".scope")
        );
        browser.close().unwrap();
    }

    #[test]
    fn an_uncapped_launch_is_not_a_failed_cap() {
        let scratch = Scratch::new();
        prepare_browser_root(&scratch);
        let executable = scratch.executable(&format!("{BROWSER}{HANDSHAKE_BROWSER}"));
        let browser = CleanBrowser::launch(&executable, &scratch.0, Mode::Headless).unwrap();
        assert_eq!(browser.cap_status(), &CapStatus::NotApplicable);
        browser.close().unwrap();
    }
}
