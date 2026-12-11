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
