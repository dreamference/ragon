//! Private chat files. Keep directory handles across creation, publication and cleanup.
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

pub(crate) const MAX_BYTES: usize = 1024 * 1024;

#[derive(Clone)]
pub(crate) struct Directory {
    #[cfg(unix)]
    fd: std::sync::Arc<File>,
    #[cfg(windows)]
    _parents: std::sync::Arc<Vec<File>>,
    path: PathBuf,
}

/// Resolve the existing config prefix once. First setup can have missing parents, so
/// leave them and the final chat directory for the private, no-follow walk below.
fn chat_path(path: &Path) -> io::Result<PathBuf> {
    if path.components().any(|c| c == Component::ParentDir) {
        return Err(io::Error::other("invalid chat directory"));
    }
    let path = std::path::absolute(path)?;
    for ancestor in path.ancestors().skip(1) {
        match ancestor.canonicalize() {
            Ok(resolved) => {
                let suffix = path.strip_prefix(ancestor).expect("ancestor of chat path");
                return Ok(resolved.join(suffix));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(path)
}

impl Directory {
    pub(crate) fn open(path: &Path, create: bool) -> io::Result<Self> {
        let path = chat_path(path)?;
        #[cfg(unix)]
        {
            use rustix::fs::{Mode, OFlags, mkdirat, open, openat};
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let mut fd = open("/", flags, Mode::empty())?;
            for component in path.components() {
                let name = match component {
                    Component::RootDir | Component::CurDir => continue,
                    Component::Normal(name) => name,
                    _ => return Err(io::Error::other("invalid chat directory")),
                };
                fd = match openat(&fd, name, flags, Mode::empty()) {
                    Err(rustix::io::Errno::NOENT) if create => {
                        match mkdirat(&fd, name, Mode::RWXU) {
                            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                            Err(err) => return Err(err.into()),
                        }
                        openat(&fd, name, flags, Mode::empty())?
                    }
                    result => result?,
                };
            }
            if create && rustix::fs::fstat(&fd)?.st_mode & 0o077 != 0 {
                rustix::fs::fchmod(&fd, Mode::RWXU)?;
            }
            Ok(Self {
                fd: std::sync::Arc::new(File::from(fd)),
                path,
            })
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            let mut current = PathBuf::new();
            let mut parents = Vec::new();
            for component in path.components() {
                if component == Component::ParentDir {
                    return Err(io::Error::other("invalid chat directory"));
                }
                current.push(component.as_os_str());
                if !matches!(component, Component::Normal(_)) {
                    continue;
                }
                if create {
                    match std::fs::create_dir(&current) {
                        Ok(()) => {}
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(e) => return Err(e),
                    }
                }
                // BACKUP_SEMANTICS | OPEN_REPARSE_POINT. Deny delete sharing while the handle lives.
                let dir = File::options()
                    .read(true)
                    .share_mode(3)
                    .custom_flags(0x02200000)
                    .open(&current)?;
                let meta = dir.metadata()?;
                if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
                    return Err(io::Error::other("invalid chat directory"));
                }
                parents.push(dir);
            }
            Ok(Self {
                _parents: parents.into(),
                path,
            })
        }
    }

    fn file(&self, name: &str, create: bool) -> io::Result<File> {
        #[cfg(unix)]
        {
            use rustix::fs::{Mode, OFlags, openat};
            let access = if create {
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY
            } else {
                OFlags::RDONLY | OFlags::NONBLOCK
            };
            Ok(openat(
                &self.fd,
                name,
                access | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::RUSR | Mode::WUSR,
            )?
            .into())
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            let file = File::options()
                .read(!create)
                .write(create)
                .create_new(create)
                .custom_flags(0x00200000)
                .open(self.path.join(name))?;
            if file.metadata()?.file_attributes() & 0x400 != 0 {
                return Err(io::Error::other("invalid chat file"));
            }
            Ok(file)
        }
    }

    /// One writer at a time across bridge and CLI processes. A competing writer can retry.
    pub(crate) fn lock_bindings(&self) -> io::Result<File> {
        #[cfg(unix)]
        let file = {
            use rustix::fs::{Mode, OFlags, openat};
            File::from(openat(
                &self.fd,
                ".",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )?)
        };
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            let file = File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(3)
                .custom_flags(0x00200000)
                .open(self.path.join("bindings.lock"))?;
            if !file.metadata()?.is_file() || file.metadata()?.file_attributes() & 0x400 != 0 {
                return Err(io::Error::other("invalid bindings lock"));
            }
            file
        };
        file.try_lock()?;
        Ok(file)
    }

    pub(crate) fn remove(&self, name: &str) -> io::Result<()> {
        #[cfg(unix)]
        {
            Ok(rustix::fs::unlinkat(
                &self.fd,
                name,
                rustix::fs::AtFlags::empty(),
            )?)
        }
        #[cfg(windows)]
        {
            std::fs::remove_file(self.path.join(name))
        }
    }

    pub(crate) fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        let file = self.file(name, false)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("expected a regular chat file"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "chat file too large",
            ));
        }
        Ok(bytes)
    }
}

/// A uniquely named 0600 file. Only a completed write is published or reported to the user.
pub(crate) struct PrivateFile {
    dir: Directory,
    name: String,
}

impl PrivateFile {
    pub(crate) fn write(dir: Directory, suffix: &str, bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > MAX_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "chat file too large",
            ));
        }
        let name = format!("wechat-{}.{suffix}", ragon_web_server::auth::random_hex(16));
        let mut file = dir.file(&name, true)?;
        let staged = Self { dir, name };
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(staged)
    }

    pub(crate) fn path(&self) -> PathBuf {
        self.dir.path.join(&self.name)
    }

    pub(crate) fn publish(mut self, name: &str) -> io::Result<()> {
        #[cfg(unix)]
        rustix::fs::renameat(&self.dir.fd, self.name.as_str(), &self.dir.fd, name)?;
        #[cfg(windows)]
        std::fs::rename(self.path(), self.dir.path.join(name))?;
        self.name.clear();
        Ok(())
    }
}

impl Drop for PrivateFile {
    fn drop(&mut self) {
        if !self.name.is_empty() {
            let _ = self.dir.remove(&self.name);
        }
    }
}
