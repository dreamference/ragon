//! A request is created and named relative to the same open inbox.
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub struct Directory {
    pub(crate) handle: File,
    path: PathBuf,
}

impl Directory {
    /// Opens a plain directory without following its final component.
    pub fn open(path: &Path) -> io::Result<Self> {
        let path = std::path::absolute(path)?;
        Ok(Self {
            handle: platform::directory(&path)?,
            path,
        })
    }

    /// Confirms that the installed inbox still names this directory.
    pub(super) fn check_location(&self) -> io::Result<()> {
        if platform::identity(&self.handle)?
            == platform::identity(&platform::directory(&self.path).map_err(io::Error::other)?)?
        {
            Ok(())
        } else {
            Err(io::Error::other("the night inbox moved"))
        }
    }

    /// Confirms that the installer can discard the remaining entries. Open every one in
    /// the held directory, including names a worker ignores or has not finished writing.
    pub fn drained(&self, owners: &[String]) -> io::Result<()> {
        for entry in std::fs::read_dir(&self.path)? {
            let name = entry?.file_name();
            let name = name
                .to_str()
                .ok_or_else(|| io::Error::other("unreadable inbox entry name"))?;
            let file = platform::child(&self.handle, name, false)?;
            if super::matches_writer(&file, owners)? {
                return Err(io::Error::other("a request still waits in the night inbox"));
            }
        }
        self.check_location()
    }

    fn name(id: &str, kind: &str) -> io::Result<String> {
        if !crate::jobs::is_job_id(id) || !matches!(kind, "submit.json" | "cancel" | "fetched") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid request name",
            ));
        }
        Ok(format!("{id}.{kind}"))
    }

    /// Reads a request from this directory after checking the opened file.
    pub fn read(&self, id: &str, kind: &str, owners: &[String]) -> io::Result<File> {
        let opened = platform::child(&self.handle, &Self::name(id, kind)?, false);
        self.check_location()?;
        let file = opened?;
        super::verify(&file, owners)?;
        Ok(file)
    }

    /// Publishes a complete, verified file, without replacing an earlier request.
    pub fn publish(
        &self,
        id: &str,
        kind: &str,
        owners: &[String],
        write: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<()> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name = Self::name(id, kind)?;
        // A retry can find the request before a fresh file is needed.
        match platform::child(&self.handle, &name, false) {
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let (stage, mut file) = loop {
            let stage = format!(
                "{id}-partial-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            match platform::child(&self.handle, &stage, true) {
                Ok(file) => break (stage, file),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        };
        let result = write(&mut file)
            .and_then(|()| super::verify(&file, owners))
            .and_then(|()| self.check_location())
            .map_err(io::Error::other)
            .and_then(|()| platform::publish(&self.handle, &stage, &file, &name));
        if result.is_err() {
            platform::discard(&self.handle, &stage, &file);
        }
        result?;
        drop(file);
        self.check_location()
    }
}

#[cfg(unix)]
mod platform {
    use super::*;
    use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags, open, openat, renameat_with, unlinkat};
    use std::os::unix::fs::MetadataExt;

    pub fn directory(path: &Path) -> io::Result<File> {
        Ok(open(
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?
        .into())
    }

    pub fn identity(file: &File) -> io::Result<(u64, u64)> {
        let meta = file.metadata()?;
        Ok((meta.dev(), meta.ino()))
    }

    pub fn child(dir: &File, name: &str, create: bool) -> io::Result<File> {
        let access = if create {
            OFlags::RDWR | OFlags::CREATE | OFlags::EXCL
        } else {
            OFlags::RDONLY
        };
        Ok(openat(
            dir,
            name,
            access | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::from_bits_truncate(0o666),
        )?
        .into())
    }

    pub fn publish(dir: &File, stage: &str, _: &File, name: &str) -> io::Result<()> {
        Ok(renameat_with(
            dir,
            stage,
            dir,
            name,
            RenameFlags::NOREPLACE,
        )?)
    }

    pub fn discard(dir: &File, stage: &str, _: &File) {
        let _ = unlinkat(dir, stage, AtFlags::empty());
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::fs::OpenOptions;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
    use windows_sys::Wdk::Storage::FileSystem::{
        FILE_CREATE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT,
        FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile, NtSetInformationFile,
    };
    use windows_sys::Win32::Foundation::{HANDLE, RtlNtStatusToDosError, UNICODE_STRING};
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_ID_INFO,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
        FileDispositionInfo, FileIdInfo, GetFileInformationByHandleEx, READ_CONTROL,
        SetFileInformationByHandle,
    };
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

    pub fn directory(path: &Path) -> io::Result<File> {
        let file = OpenOptions::new()
            .access_mode(FILE_TRAVERSE | FILE_READ_ATTRIBUTES | READ_CONTROL)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let meta = file.metadata()?;
        if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other(
                "the night inbox must be a plain directory",
            ));
        }
        Ok(file)
    }

    pub fn identity(file: &File) -> io::Result<(u64, [u8; 16])> {
        // SAFETY: the live handle and a complete FILE_ID_INFO buffer outlive the call.
        unsafe {
            let mut info: FILE_ID_INFO = std::mem::zeroed();
            if GetFileInformationByHandleEx(
                file.as_raw_handle() as HANDLE,
                FileIdInfo,
                (&raw mut info).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok((info.VolumeSerialNumber, info.FileId.Identifier))
        }
    }

    fn checked(status: i32) -> io::Result<()> {
        if status >= 0 {
            return Ok(());
        }
        // SAFETY: a status returned by an NT system call.
        Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(status) } as i32,
        ))
    }

    pub fn child(dir: &File, name: &str, create: bool) -> io::Result<File> {
        let mut wide: Vec<u16> = name.encode_utf16().collect();
        let bytes = u16::try_from(wide.len() * 2).map_err(io::Error::other)?;
        let unicode = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: wide.as_mut_ptr(),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: dir.as_raw_handle() as HANDLE,
            ObjectName: &unicode,
            Attributes: 0x40, // OBJ_CASE_INSENSITIVE
            SecurityDescriptor: std::ptr::null(),
            SecurityQualityOfService: std::ptr::null(),
        };
        let (rights, share, disposition) = if create {
            (
                FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE,
                FILE_SHARE_READ,
                FILE_CREATE,
            )
        } else {
            (
                FILE_GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                FILE_OPEN,
            )
        };
        let mut handle = 0;
        // SAFETY: one validated component relative to the live directory. The name and output
        // buffers outlive the call. On success the new handle is owned by the returned File.
        unsafe {
            let mut status: IO_STATUS_BLOCK = std::mem::zeroed();
            checked(NtCreateFile(
                &mut handle,
                rights,
                &attributes,
                &mut status,
                std::ptr::null(),
                0,
                share,
                disposition,
                FILE_OPEN_REPARSE_POINT | FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
                std::ptr::null(),
                0,
            ))?;
            Ok(File::from_raw_handle(handle as _))
        }
    }

    pub fn publish(dir: &File, _: &str, file: &File, name: &str) -> io::Result<()> {
        // FILE_RENAME_INFORMATION with room for a complete validated request name.
        #[repr(C)]
        struct Rename {
            flags: u32,
            parent: HANDLE,
            bytes: u32,
            name: [u16; 64],
        }
        const FILE_RENAME_INFORMATION_CLASS: i32 = 10;
        let mut rename = Rename {
            flags: 0,
            parent: dir.as_raw_handle() as HANDLE,
            bytes: 0,
            name: [0; 64],
        };
        let wide: Vec<u16> = name.encode_utf16().collect();
        let out = rename
            .name
            .get_mut(..wide.len())
            .ok_or(io::ErrorKind::InvalidInput)?;
        out.copy_from_slice(&wide);
        rename.bytes = (wide.len() * 2) as u32;
        // SAFETY: a live source handle with DELETE rights, a live target directory handle and an
        // aligned FILE_RENAME_INFORMATION. Zero flags forbid replacing an existing final name.
        unsafe {
            let mut status: IO_STATUS_BLOCK = std::mem::zeroed();
            checked(NtSetInformationFile(
                file.as_raw_handle() as HANDLE,
                &mut status,
                (&raw const rename).cast(),
                size_of::<Rename>() as u32,
                FILE_RENAME_INFORMATION_CLASS,
            ))
        }
    }

    pub fn discard(_: &File, _: &str, file: &File) {
        let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        // SAFETY: only the staging handle we created is marked for removal on close.
        unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle() as HANDLE,
                FileDispositionInfo,
                (&raw const info).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            );
        }
    }
}
