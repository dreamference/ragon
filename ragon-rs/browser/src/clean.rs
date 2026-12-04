//! Owns a clean Chromium process and serializes access to its persistent profile.

use crate::devtools::DevToolsPipe;
use serde_json::json;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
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
/// browser and reaps its child process before releasing the profile for another session.
pub struct CleanBrowser {
    child: Child,
    pipe: Option<DevToolsPipe>,
    _profile: Profile,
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
        owned_dir(&profile.path, true, 0o077)?;
        let mut profile_arg = OsString::from("--user-data-dir=");
        profile_arg.push(&profile.path);
        let mut command = Command::new(executable);
        command
            .arg(profile_arg)
            .args([
                "--remote-debugging-pipe",
                "--enable-automation",
                "--no-first-run",
                "--no-default-browser-check",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if matches!(mode, Mode::Headless) {
            command.arg("--headless");
        }
        command.arg("about:blank");

        let (child, pipe) = DevToolsPipe::spawn(command)?;
        let mut browser = Self {
            child,
            pipe: Some(pipe),
            _profile: profile,
        };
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

    /// Checks whether Chromium is still running, reaping it if it exited on its own.
    pub fn is_running(&mut self) -> io::Result<bool> {
        Ok(self.child.try_wait()?.is_none())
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
        if let Some(mut pipe) = self.pipe.take() {
            let deadline = Instant::now() + timeout;
            // EOF also asks Chromium to quit. Closing both descriptors unblocks its pipe threads.
            let _ = pipe.send("Browser.close", json!({}), None, deadline);
            drop(pipe);
            while self.child.try_wait()?.is_none() {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    self.child.kill()?;
                    self.child.wait()?;
                    break;
                }
                thread::sleep(remaining.min(Duration::from_millis(20)));
            }
        }
        Ok(())
    }
}

impl Drop for CleanBrowser {
    fn drop(&mut self) {
        let _ = self.shutdown(CLOSE_TIMEOUT);
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Deletes only the dedicated clean profile. An active clean browser holds the same lock.
pub fn clear_profile(codex_home: &Path) -> io::Result<()> {
    if let Some(profile) = Profile::acquire(codex_home, false)?
        && owned_dir(&profile.path, false, 0o077)?
    {
        fs::remove_dir_all(&profile.path)?;
    }
    Ok(())
}

struct Profile {
    path: PathBuf,
    lock: File,
}

impl Profile {
    fn acquire(codex_home: &Path, create: bool) -> io::Result<Option<Self>> {
        if create {
            fs::create_dir_all(codex_home)?;
        }
        let root = match codex_home.canonicalize() {
            Ok(home) => home.join("browser"),
            Err(error) if !create && error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if !owned_dir(&root, create, 0o022)? {
            return Ok(None);
        }
        // Keep this file outside the deletable profile so clearing it cannot break the lock.
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(root.join("profile.lock"))?;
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
            path: root.join("profile"),
            lock,
        }))
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        // A concurrent fork can still hold a copy of this descriptor until exec closes it.
        // Release the lock explicitly so that copy cannot hold up the next session.
        let _ = self.lock.unlock();
    }
}

fn owned_dir(path: &Path, create: bool, forbidden_permissions: u32) -> io::Result<bool> {
    if create {
        match DirBuilder::new().mode(0o700).create(path) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
    }
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if !create && error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    // SAFETY: geteuid has no arguments or preconditions.
    let uid = unsafe { libc::geteuid() };
    if !metadata.is_dir() || metadata.uid() != uid || metadata.mode() & forbidden_permissions != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The browser data path must be a directory owned by the current account with restricted permissions",
        ));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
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
        --enable-automation|--no-first-run|--no-default-browser-check|about:blank) ;;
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
[[ "$profile" = */browser/profile && "$debugging_pipe" = true ]]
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
        let mut browser = CleanBrowser::launch(&executable, &scratch.0, Mode::Headless).unwrap();
        assert!(browser.is_running().unwrap());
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

        let browser = CleanBrowser::launch(&executable, &scratch.0, Mode::Headed).unwrap();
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
    fn unresponsive_browser_is_killed_and_reaped() {
        let scratch = Scratch::new();
        let executable = scratch.executable(
            r#"
IFS= read -r -d '' request <&3
printf '%s\0' '{"id":1,"result":{"protocolVersion":"1.3"}}' >&4
exec sleep 30
"#,
        );
        let mut browser = CleanBrowser::launch(&executable, &scratch.0, Mode::Headless).unwrap();
        browser.shutdown(Duration::from_millis(30)).unwrap();
        assert!(!browser.is_running().unwrap());
    }

    #[test]
    fn a_symlink_cannot_substitute_another_profile() {
        let scratch = Scratch::new();
        let other_profile = scratch.0.join("other");
        owned_dir(&other_profile, true, 0o077).unwrap();
        fs::write(other_profile.join("keep"), "keep").unwrap();
        owned_dir(&scratch.0.join("browser"), true, 0o022).unwrap();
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
