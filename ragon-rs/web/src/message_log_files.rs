//! Files shared by the primary's messenger bridge and admin message-log reader.
use std::fs::File;
use std::io;
use std::path::Path;

pub const NAME: &str = "message-log.jsonl";
const STAGE: &str = "message-log.jsonl.purge";
pub const MAX_LINE: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    ReadRole,
    Append,
    Create,
}

/// Open the chat directory once. Rotation, cleanup and opens are relative to that directory.
pub struct LogDir {
    #[cfg(unix)]
    directory: File,
    #[cfg(windows)]
    _pinned_directory: File,
    #[cfg(windows)]
    path: std::path::PathBuf,
}

impl LogDir {
    pub fn open(path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use rustix::fs::{Mode, OFlags, open};
            let directory: File = open(
                path,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
            )?
            .into();
            use std::os::unix::fs::MetadataExt;
            let meta = directory.metadata()?;
            if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o022 != 0 {
                return Err(io::Error::other("untrusted chat directory"));
            }
            Ok(Self { directory })
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            // Open the directory itself, pinning its name by denying delete sharing.
            let directory = File::options()
                .read(true)
                .share_mode(3)
                .custom_flags(0x02000000 | 0x00200000)
                .open(path)?;
            let meta = directory.metadata()?;
            if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
                return Err(io::Error::other("invalid chat directory"));
            }
            Ok(Self {
                _pinned_directory: directory,
                path: path.into(),
            })
        }
    }

    fn file(&self, name: &str, access: Access) -> io::Result<File> {
        #[cfg(unix)]
        let file: File = {
            use rustix::fs::{Mode, OFlags, openat};
            let access = if access == Access::Create {
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY
            } else if access == Access::Append {
                OFlags::APPEND | OFlags::CREATE | OFlags::RDWR
            } else {
                OFlags::RDONLY
            };
            openat(
                &self.directory,
                name,
                access | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
                Mode::from_bits_truncate(0o600),
            )?
            .into()
        };
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::OpenOptionsExt;
            let exclusive = access == Access::Create;
            let append = access == Access::Append;
            File::options()
                .read(!exclusive)
                .append(append)
                .create(append)
                .write(exclusive)
                .create_new(exclusive)
                .custom_flags(0x00200000)
                .open(self.path.join(name))?
        };
        let meta = file.metadata()?;
        #[cfg(unix)]
        let safe = {
            use std::os::unix::fs::MetadataExt;
            meta.nlink() == 1
                && meta.uid() == rustix::process::geteuid().as_raw()
                && meta.mode()
                    & (if access == Access::ReadRole {
                        0o022
                    } else {
                        0o077
                    })
                    == 0
        };
        #[cfg(windows)]
        let safe = std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 == 0
            && winapi_util::file::information(&file)?.number_of_links() == 1;
        if !meta.is_file() || !safe {
            return Err(io::Error::other("invalid message log file"));
        }
        Ok(file)
    }

    /// Compare the opened object with its directory entry before rotating or cleaning it up.
    fn matches(&self, name: &str, file: &File) -> io::Result<bool> {
        #[cfg(unix)]
        {
            use rustix::fs::{AtFlags, statat};
            use std::os::unix::fs::MetadataExt;
            let current = statat(&self.directory, name, AtFlags::SYMLINK_NOFOLLOW)?;
            let expected = file.metadata()?;
            Ok(current.st_dev as u64 == expected.dev() && current.st_ino as u64 == expected.ino())
        }
        #[cfg(windows)]
        {
            let current = winapi_util::file::information(self.file(name, Access::Read)?)?;
            let expected = winapi_util::file::information(file)?;
            Ok(
                current.volume_serial_number() == expected.volume_serial_number()
                    && current.file_index() == expected.file_index(),
            )
        }
    }

    /// Role advertisements can be publicly readable. Only their owner can modify them.
    pub fn role_advertisement(config: &Path) -> io::Result<Vec<u8>> {
        use std::io::Read;
        const MAX: u64 = 64 * 1024;
        let file = Self::open(config)?.file("node-advertise.json", Access::ReadRole)?;
        let mut bytes = Vec::new();
        file.take(MAX + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX {
            return Err(io::Error::other("oversized role advertisement"));
        }
        Ok(bytes)
    }

    pub fn read(&self) -> io::Result<File> {
        self.file(NAME, Access::Read)
    }
    pub fn append(&self) -> io::Result<File> {
        self.file(NAME, Access::Append)
    }

    /// The lock names stay in place across log rotations. Dropping the handle releases its lock.
    pub fn writer(&self) -> io::Result<File> {
        let lock = self.file("message-log.writer.lock", Access::Append)?;
        lock.lock()?;
        Ok(lock)
    }

    pub fn purge_lock(&self) -> io::Result<PurgeGuard<'_>> {
        let lock = self.file("message-log.purge.lock", Access::Append)?;
        lock.try_lock().map_err(io::Error::from)?;
        Ok(PurgeGuard {
            dir: self,
            _lock: lock,
        })
    }

    fn remove_stage(&self, file: &File) -> io::Result<()> {
        if !self.matches(STAGE, file)? {
            return Err(io::Error::other("message log stage replaced"));
        }
        #[cfg(unix)]
        rustix::fs::unlinkat(&self.directory, STAGE, rustix::fs::AtFlags::empty())?;
        #[cfg(windows)]
        std::fs::remove_file(self.path.join(STAGE))?;
        Ok(())
    }
}

pub struct PurgeGuard<'a> {
    dir: &'a LogDir,
    _lock: File,
}

impl PurgeGuard<'_> {
    /// Recover a private staging file left by process death. The stable purge lock
    /// rules out another active maintenance worker. Links and non-files fail closed.
    pub fn stage(&self) -> io::Result<StagedLog<'_>> {
        match self.dir.file(STAGE, Access::Read) {
            Ok(stale) => self.dir.remove_stage(&stale)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let file = self.dir.file(STAGE, Access::Create)?;
        Ok(StagedLog {
            file,
            dir: self.dir,
            published: false,
        })
    }
}

/// A private, exclusively created sibling. Only its creator owns cleanup.
pub struct StagedLog<'a> {
    pub file: File,
    dir: &'a LogDir,
    published: bool,
}

impl StagedLog<'_> {
    pub fn publish(&mut self, source: &File) -> io::Result<()> {
        if !self.dir.matches(NAME, source)? || !self.dir.matches(STAGE, &self.file)? {
            return Err(io::Error::other("message log replaced during purge"));
        }
        #[cfg(unix)]
        rustix::fs::renameat(&self.dir.directory, STAGE, &self.dir.directory, NAME)?;
        #[cfg(windows)]
        std::fs::rename(self.dir.path.join(STAGE), self.dir.path.join(NAME))?;
        self.published = true;
        Ok(())
    }
}

impl Drop for StagedLog<'_> {
    fn drop(&mut self) {
        if !self.published {
            let _ = self.dir.remove_stage(&self.file);
        }
    }
}
