//! A start permission shared with the public-page admin command. The service spends it durably
//! before binding. Only explicit enable or a clean shutdown can grant another start.

use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::Path;

#[derive(Debug)]
pub(crate) struct RestartPermit(File);

impl RestartPermit {
    pub(crate) fn open(settings: &Path) -> Result<Self, String> {
        #[cfg(windows)]
        if !switched_on(&settings.with_file_name("config.toml")) {
            return Err("the public page on Windows is off: set `public_web = true` under `[features]` in ~/.config/dreamference/config.toml first".into());
        }
        Self::open_locked(&settings.with_extension("resume")).map_err(|e| {
            format!("cannot authorize this public start ({e}); run `ragon-admin web public enable`")
        })
    }

    #[cfg(unix)]
    fn open_locked(path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let file = File::options()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let meta = file.metadata()?;
        // SAFETY: geteuid has no preconditions.
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o777 != 0o600
        {
            return Err(io::Error::other(
                "restart permission is not a private regular file",
            ));
        }
        Self::unspent(file)
    }

    /// The file only this process's own account can open.
    #[cfg(windows)]
    fn open_locked(path: &Path) -> io::Result<Self> {
        use crate::windows_access::{Readers, open};
        Self::unspent(open(path, Readers::Own)?)
    }

    /// Takes the lock, then reads the grant under it.
    #[cfg(any(unix, windows))]
    fn unspent(mut file: File) -> io::Result<Self> {
        file.try_lock()?;
        let mut ready = [0; 1];
        if file.metadata()?.len() != 1 || file.read_exact(&mut ready).is_err() || ready != *b"1" {
            return Err(io::Error::other(
                "the previous start permission is spent or invalid",
            ));
        }
        Ok(Self(file))
    }

    #[cfg(not(any(unix, windows)))]
    fn open_locked(_path: &Path) -> io::Result<Self> {
        Err(io::Error::other(
            "private restart permissions are unavailable on this platform",
        ))
    }

    pub(crate) fn spend(&self) -> Result<(), String> {
        self.0
            .set_len(0)
            .and_then(|()| self.0.sync_all())
            .map_err(|e| format!("cannot spend restart permission: {e}"))
    }

    pub(crate) fn restore(mut self) -> Result<(), String> {
        self.0
            .rewind()
            .and_then(|()| self.0.write_all(b"1"))
            .and_then(|()| self.0.sync_all())
            .map_err(|e| format!("cannot restore restart permission: {e}"))
    }
}

/// The node's own `[features] public_web` (`NodeSettings.public_web`): only a written `true` is on.
#[cfg(any(windows, test))]
fn switched_on(config: &Path) -> bool {
    std::fs::read_to_string(config)
        .ok()
        .and_then(|text| toml::from_str::<toml::Table>(&text).ok())
        .and_then(|table| table.get("features")?.get("public_web")?.as_bool())
        == Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[cfg(unix)]
    fn permit_file(dir: &Path, body: &[u8], mode: u32) -> std::path::PathBuf {
        let settings = dir.join("web.json");
        let path = settings.with_extension("resume");
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        settings
    }

    /// The file closed to all but this account (0o600), or with a read right for the Users group;
    /// the switch is on.
    #[cfg(windows)]
    fn permit_file(dir: &Path, body: &[u8], mode: u32) -> std::path::PathBuf {
        let settings = dir.join("web.json");
        std::fs::write(settings.with_file_name("config.toml"), "[features]\npublic_web = true\n").unwrap();
        let path = settings.with_extension("resume");
        // Closed as it is made: a plain write can leave entries of its own for the system and the
        // administrators, which taking the inherited ones away does not remove.
        ragon_supervisor::private_file::write(&path, body).unwrap();
        if mode != 0o600 {
            icacls(&path, &["/grant", "*S-1-5-32-545:R"]);
        }
        settings
    }

    #[cfg(windows)]
    fn icacls(path: &Path, args: &[&str]) {
        let done = std::process::Command::new("icacls").arg(path).args(args).output().unwrap();
        assert!(done.status.success(), "icacls {args:?}: {}", String::from_utf8_lossy(&done.stdout));
    }

    #[test]
    fn only_a_written_true_switches_the_windows_page_on() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        assert!(!switched_on(&config), "no file");
        for (text, on) in [
            ("[features]\npublic_web = true\n", true),
            ("[features]\npublic_web = false\n", false),
            ("[features]\npublic_web = \"true\"\n", false),
            ("public_web = true\n", false),
            ("[features\npublic_web = true\n", false),
        ] {
            std::fs::write(&config, text).unwrap();
            assert_eq!(switched_on(&config), on, "{text}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_good_permission_is_refused_while_the_switch_is_off() {
        let dir = tempfile::tempdir().unwrap();
        let settings = permit_file(dir.path(), b"1", 0o600);
        std::fs::remove_file(settings.with_file_name("config.toml")).unwrap();
        let err = RestartPermit::open(&settings).unwrap_err();
        assert!(err.contains("public_web = true"), "{err}");
        assert_eq!(body(&settings), b"1", "nothing was spent");
    }

    #[cfg(windows)]
    #[test]
    fn a_file_that_takes_its_access_from_the_folder_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let settings = permit_file(dir.path(), b"1", 0o600);
        // Back to what a plain write leaves: the system and the administrators are let in too.
        icacls(&settings.with_extension("resume"), &["/reset"]);
        let err = RestartPermit::open(&settings).unwrap_err();
        assert!(err.contains("has access to the file"), "{err}");
    }

    #[cfg(windows)]
    #[test]
    fn a_file_the_system_can_write_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let settings = permit_file(dir.path(), b"1", 0o600);
        icacls(&settings.with_extension("resume"), &["/grant", "*S-1-5-18:F"]);
        let err = RestartPermit::open(&settings).unwrap_err();
        assert!(err.contains("S-1-5-18 has access to the file"), "{err}");
    }

    /// Windows gives a new file the system's and the administrators' access as entries of its own
    /// when its folder hands none down; that failed on a hosted machine (#1832).
    #[cfg(windows)]
    #[test]
    fn a_private_file_opens_in_a_folder_that_hands_no_access_down() {
        let dir = tempfile::tempdir().unwrap();
        let me = ragon_supervisor::windows_service::current_user_sid().unwrap();
        icacls(dir.path(), &["/inheritance:r", "/grant:r", &format!("*{me}:F"), "*S-1-5-18:F"]);
        let settings = permit_file(dir.path(), b"1", 0o600);
        RestartPermit::open(&settings).unwrap();
    }

    fn body(path: &Path) -> Vec<u8> {
        std::fs::read(path.with_extension("resume")).unwrap()
    }

    #[test]
    fn spend_empties_the_file_and_a_second_open_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let settings = permit_file(dir.path(), b"1", 0o600);
        let permit = RestartPermit::open(&settings).unwrap();
        permit.spend().unwrap();
        // Before the read: on Windows the lock also keeps readers out.
        drop(permit);
        assert!(body(&settings).is_empty());
        let err = RestartPermit::open(&settings).unwrap_err();
        assert!(err.contains("ragon-admin web public enable"), "{err}");
    }

    #[test]
    fn restore_after_spend_grants_one_more_start() {
        let dir = tempfile::tempdir().unwrap();
        let settings = permit_file(dir.path(), b"1", 0o600);
        let permit = RestartPermit::open(&settings).unwrap();
        permit.spend().unwrap();
        permit.restore().unwrap();
        assert_eq!(body(&settings), b"1");
        // A child forked by a parallel test can hold the inherited descriptor, and so the lock,
        // until its exec; give the lock a moment to clear before judging the reopen.
        let mut reopened = RestartPermit::open(&settings);
        for _ in 0..100 {
            if reopened.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            reopened = RestartPermit::open(&settings);
        }
        assert!(reopened.is_ok(), "{reopened:?}");
    }

    #[test]
    fn open_refuses_missing_wrong_mode_wrong_content_and_a_held_lock() {
        let dir = tempfile::tempdir().unwrap();
        assert!(RestartPermit::open(&dir.path().join("web.json")).is_err());
        for (content, mode) in [(&b"1"[..], 0o644), (b"1", 0o660), (b"", 0o600), (b"0", 0o600), (b"11", 0o600)] {
            // One directory per case: a child forked by a parallel test may hold a lock taken on
            // an earlier case's descriptor until its exec, so the file must not be shared.
            let case = tempfile::tempdir().unwrap();
            let settings = permit_file(case.path(), content, mode);
            assert!(RestartPermit::open(&settings).is_err(), "{content:?} {mode:o}");
        }
        let settings = permit_file(dir.path(), b"1", 0o600);
        let _held = RestartPermit::open(&settings).unwrap();
        assert!(RestartPermit::open(&settings).is_err(), "a second holder must not get the permit");
    }

    #[cfg(windows)]
    #[test]
    fn open_refuses_a_hard_linked_file_and_one_in_use_cannot_be_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let settings = permit_file(dir.path(), b"1", 0o600);
        let path = settings.with_extension("resume");
        let held = RestartPermit::open(&settings).unwrap();
        assert!(std::fs::rename(&path, dir.path().join("elsewhere")).is_err());
        drop(held);
        std::fs::hard_link(&path, dir.path().join("second")).unwrap();
        let err = RestartPermit::open(&settings).unwrap_err();
        assert!(err.contains("more than one name"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn open_refuses_a_symlink_and_a_hard_linked_file() {
        let dir = tempfile::tempdir().unwrap();
        let settings = permit_file(dir.path(), b"1", 0o600);
        let real = settings.with_extension("resume");
        let moved = dir.path().join("elsewhere");
        std::fs::rename(&real, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &real).unwrap();
        assert!(RestartPermit::open(&settings).is_err());
        std::fs::remove_file(&real).unwrap();
        std::fs::hard_link(&moved, &real).unwrap();
        assert!(RestartPermit::open(&settings).is_err());
    }
}
