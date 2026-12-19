//! Owns a clean Chromium process and serializes access to its persistent profile.

use crate::devtools::DevToolsPipe;
use rustix::fs::{
    AtFlags, Dir, Mode as FileMode, OFlags, mkdirat, open, openat, renameat, unlinkat,
};
use rustix::io::Errno;
use serde_json::{Value, json};
use std::ffi::{CStr, OsString};
use std::fs::{self, File, TryLockError};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// A client with a display uses a visible window. Nodes use headless Chromium.
#[derive(Clone, Copy)]
pub enum Mode {
    Headed,
    Headless,
}

/// Runs one Chromium instance against the Ragon-owned profile. Dropping this handle closes the
/// browser process group before releasing the profile for another session.
pub struct CleanBrowser {
    child: Option<Child>,
    pipe: Option<DevToolsPipe>,
    profile: Option<Profile>,
}

impl CleanBrowser {
    /// Starts a trusted Chromium executable and waits for a DevTools response.
    pub fn launch(executable: &Path, codex_home: &Path, mode: Mode) -> io::Result<Self> {
        if !executable.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "An absolute Chromium executable path is required",
            ));
        }
        let profile = Profile::acquire(codex_home, true)?.expect("profile creation requested");
        let profile_dir = profile.prepare()?;
        profile.verify_path(&profile_dir)?;
        // Chromium starts inside the directory that prepare() verified and locked, so a rename
        // of any ancestor after this point cannot select a different profile.
        let profile_fd = profile_dir.as_raw_fd();
        let profile_arg = OsString::from("--user-data-dir=.");
        let mut command = Command::new(executable);
        command
            .arg(profile_arg)
            .args([
                "--remote-debugging-pipe",
                "--enable-automation",
                "--profile-directory=Default",
                "--no-first-run",
                "--no-default-browser-check",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // Linux Chromium can start a Crashpad helper in a separate session.
        #[cfg(target_os = "linux")]
        command.arg("--disable-crashpad-for-testing");
        if matches!(mode, Mode::Headless) {
            command.arg("--headless");
        }
        command.arg("about:blank");

        // SAFETY: setsid is async-signal-safe. The fresh child is not a process group leader.
        unsafe {
            command.pre_exec(move || {
                if libc::fchdir(profile_fd) == -1 || libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let (child, pipe) = DevToolsPipe::spawn(command)?;
        let mut browser = Self {
            child: Some(child),
            pipe: Some(pipe),
            profile: Some(profile),
        };
        drop(profile_dir);
        browser.wait_for_devtools(Instant::now() + STARTUP_TIMEOUT).map_err(|error| {
            io::Error::new(error.kind(), format!(
                "Clean Chromium failed to start its DevTools pipe ({error}). If the browser sandbox failed to start, run `ragon-admin host setup`."
            ))
        })?;
        Ok(browser)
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
            // On Darwin/XNU `killpg` returns `EPERM` when only the unreaped zombie leader
            // remains in `group`; `wait_for_group_exit` below still verifies the group is empty.
            #[cfg(target_os = "macos")]
            let group_gone = matches!(error.raw_os_error(), Some(libc::ESRCH | libc::EPERM));
            #[cfg(not(target_os = "macos"))]
            let group_gone = error.raw_os_error() == Some(libc::ESRCH);
            if !group_gone {
                return Err(error);
            }
        }
        wait_for_group_exit(group, Instant::now() + CLOSE_TIMEOUT)?;
        child.wait()?;
        self.child = None;
        Ok(())
    }
}

impl Drop for CleanBrowser {
    fn drop(&mut self) {
        if self.shutdown(CLOSE_TIMEOUT).is_err()
            && let Some(profile) = self.profile.take()
        {
            // If shutdown cannot be verified, keep this profile locked for this server process.
            std::mem::forget(profile);
        }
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

/// Deletes only the dedicated clean profile. An active clean browser holds the same lock.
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
    path: PathBuf,
    root: File,
    lock: File,
}

impl Profile {
    fn acquire(codex_home: &Path, create: bool) -> io::Result<Option<Self>> {
        let home_path = std::path::absolute(codex_home)?;
        if create {
            fs::create_dir_all(&home_path)?;
        }
        // Open the configured home once. The browser root, lock and profile operations
        // below depend on open directories, even if a pathname is replaced afterwards.
        let home = match open(&home_path, DIRECTORY - OFlags::NOFOLLOW, FileMode::empty()) {
            Ok(home) => home,
            Err(Errno::NOENT) if !create => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let home = File::from(home);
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
        if !lock.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The browser profile lock must be a regular file",
            ));
        }
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => io::Error::new(
                io::ErrorKind::WouldBlock,
                "The clean browser profile is in use by another session",
            ),
            TryLockError::Error(error) => error,
        })?;
        Ok(Some(Self {
            path: home_path.join("browser/profile"),
            root,
            lock,
        }))
    }

    /// Fails when the profile pathname no longer names the directory held open here.
    fn verify_path(&self, profile_dir: &File) -> io::Result<()> {
        let held = profile_dir.metadata()?;
        let named = fs::symlink_metadata(&self.path)?;
        if (held.dev(), held.ino()) != (named.dev(), named.ino()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The browser profile was replaced after it was prepared",
            ));
        }
        Ok(())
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

fn owned_dir(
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
    use std::fs::DirBuilder;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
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
        --enable-automation|--disable-crashpad-for-testing|--no-first-run|--no-default-browser-check|about:blank) ;;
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
[[ "$profile" = . && "$(pwd -P)" = */browser/profile && "$debugging_pipe" = true && "$default_profile" = true ]]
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
    fn clearing_after_an_ancestor_swap_stays_in_the_locked_directory() {
        let scratch = Scratch::new();
        let ancestor = scratch.0.join("ancestor");
        let home = ancestor.join("home");
        let replacement = scratch.0.join("replacement");
        let replacement_home = replacement.join("home");
        let original = Profile::acquire(&home, true).unwrap().unwrap();
        original.prepare().unwrap();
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
        original.clear().unwrap();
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
    fn a_profile_replaced_before_spawn_is_refused() {
        let scratch = Scratch::new();
        let home = scratch.0.join("home");
        let profile = Profile::acquire(&home, true).unwrap().unwrap();
        let held = profile.prepare().unwrap();
        profile.verify_path(&held).unwrap();

        // An ancestor is swapped for a private fixture with its own profile directory.
        let moved = scratch.0.join("moved");
        fs::rename(home.join("browser"), &moved).unwrap();
        DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(home.join("browser/profile"))
            .unwrap();
        assert_eq!(
            profile.verify_path(&held).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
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
}
