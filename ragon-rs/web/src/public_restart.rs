//! A start permission shared with the public-page admin command. The service spends it durably
//! before binding. Only explicit enable or a clean shutdown can grant another start.

use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::Path;

#[derive(Debug)]
pub(crate) struct RestartPermit(File);

impl RestartPermit {
    pub(crate) fn open(settings: &Path) -> Result<Self, String> {
        Self::open_locked(&settings.with_extension("resume")).map_err(|e| {
            format!("cannot authorize this public start ({e}); run `ragon-admin web public enable`")
        })
    }

    #[cfg(unix)]
    fn open_locked(path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let mut file = File::options()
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
        file.try_lock()?;
        let mut ready = [0; 1];
        if file.metadata()?.len() != 1 || file.read_exact(&mut ready).is_err() || ready != *b"1" {
            return Err(io::Error::other(
                "the previous start permission is spent or invalid",
            ));
        }
        Ok(Self(file))
    }

    #[cfg(not(unix))]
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn permit_file(dir: &Path, body: &[u8], mode: u32) -> std::path::PathBuf {
        let settings = dir.join("web.json");
        let path = settings.with_extension("resume");
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        settings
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
        assert!(body(&settings).is_empty());
        drop(permit);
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
