//! A file the user keeps, such as `config.toml`, which may be a link into a dotfiles folder.

use std::io;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;

/// A kept file, found once so that the file read is the file written.
pub struct Kept {
    target: PathBuf,
    linked: bool,
}

impl Kept {
    /// The file `path` names. A link that leads nowhere is an error: writing would replace it.
    pub fn find(path: &Path) -> io::Result<Kept> {
        let linked = path.is_symlink();
        let target = match std::fs::canonicalize(path) {
            Ok(target) => target,
            Err(error) if linked => return Err(error),
            Err(_) => path.to_path_buf(),
        };
        Ok(Kept { target, linked })
    }

    pub fn read(&self) -> io::Result<String> {
        std::fs::read_to_string(&self.target)
    }

    /// The text to change, empty for a file that is not there yet. Any other failure is an error, so
    /// a file that cannot be read is not replaced.
    pub fn read_for_update(&self) -> io::Result<String> {
        match self.read() {
            Err(error) if error.kind() == io::ErrorKind::NotFound && !self.linked => Ok(String::new()),
            result => result,
        }
    }

    /// Replaces the file whole, so a session starting meanwhile reads the old text or the new one.
    /// Through a link the new file also takes the old one's access list, owner and attributes.
    pub fn write(&self, contents: &[u8]) -> io::Result<()> {
        if !self.linked {
            return crate::write_atomically(&self.target, contents);
        }
        let name = self.target.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let staging = self.target.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
        replace_keeping_access(&self.target, &staging, contents).inspect_err(|_| {
            let _ = std::fs::remove_file(&staging);
        })
    }
}

#[cfg(unix)]
fn replace_keeping_access(target: &Path, staging: &Path, contents: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let old = std::fs::File::open(target)?;
    // Readable by nobody else until it carries the old file's access.
    let mut new = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(staging)?;
    keep_access(&old, &new)?;
    new.write_all(contents)?;
    std::fs::rename(staging, target)
}

/// `ReplaceFileW` gives the new file the replaced one's access list and attributes.
#[cfg(windows)]
fn replace_keeping_access(target: &Path, staging: &Path, contents: &[u8]) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    // Declared here: one call does not warrant another dependency.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn ReplaceFileW(
            replaced: *const u16,
            replacement: *const u16,
            backup: *const u16,
            flags: u32,
            exclude: *const std::ffi::c_void,
            reserved: *const std::ffi::c_void,
        ) -> i32;
    }
    std::fs::File::create(staging)?.write_all(contents)?;
    let wide = |path: &Path| path.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    let (replaced, replacement) = (wide(target), wide(staging));
    // SAFETY: both names end in a zero and live through the call; the other pointers may be null.
    let done = unsafe {
        ReplaceFileW(replaced.as_ptr(), replacement.as_ptr(), std::ptr::null(), 0, std::ptr::null(), std::ptr::null())
    };
    if done == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// Owner, mode, then every attribute, the access list among them.
#[cfg(unix)]
fn keep_access(old: &std::fs::File, new: &std::fs::File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    let meta = old.metadata()?;
    keep_owner(new, meta.uid(), meta.gid())?;
    new.set_permissions(meta.permissions())?;
    copy_attributes(old.as_raw_fd(), new.as_raw_fd())
}

#[cfg(unix)]
fn keep_owner(file: &std::fs::File, uid: u32, gid: u32) -> io::Result<()> {
    let _ = std::os::unix::fs::fchown(file, Some(uid), Some(gid));
    Ok(())
}

#[cfg(target_os = "macos")]
fn copy_attributes(old: i32, new: i32) -> io::Result<()> {
    // SAFETY: both descriptors are open for the whole call, and no state object is passed.
    let copied = unsafe { libc::fcopyfile(old, new, std::ptr::null_mut(), libc::COPYFILE_ACL | libc::COPYFILE_XATTR) };
    if copied == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// The POSIX access list is the attribute that restricts access: losing it fails the write. A
/// label the kernel does not let a user set stays the new file's own.
#[cfg(target_os = "linux")]
fn copy_attributes(old: i32, new: i32) -> io::Result<()> {
    const ACL: &std::ffi::CStr = c"system.posix_acl_access";
    // SAFETY: the buffer is as long as said; a length of zero only asks for the size.
    let names = sized(|buffer, size| unsafe { libc::flistxattr(old, buffer.cast(), size) })?;
    let mut listed_acl = false;
    for name in names.split_inclusive(|byte| *byte == 0) {
        let Ok(name) = std::ffi::CStr::from_bytes_with_nul(name) else { continue };
        // SAFETY: the name ends in a zero, and the buffer is as long as said.
        let value = sized(|buffer, size| unsafe { libc::fgetxattr(old, name.as_ptr(), buffer.cast(), size) })?;
        // SAFETY: the name ends in a zero and the value is as long as said.
        let set = unsafe { libc::fsetxattr(new, name.as_ptr(), value.as_ptr().cast(), value.len(), 0) };
        listed_acl |= name == ACL;
        if set != 0 && name == ACL {
            return Err(io::Error::last_os_error());
        }
    }
    if !listed_acl {
        // A folder's default list would otherwise give the new file one the old file did not have.
        // SAFETY: the name ends in a zero. That there is none to remove is the usual answer.
        let _ = unsafe { libc::fremovexattr(new, ACL.as_ptr()) };
    }
    Ok(())
}

/// Asks for a length, then for that many bytes. A file system without attributes has none.
#[cfg(target_os = "linux")]
fn sized(call: impl Fn(*mut u8, usize) -> isize) -> io::Result<Vec<u8>> {
    let size = call(std::ptr::null_mut(), 0);
    let mut buffer = vec![0u8; usize::try_from(size).unwrap_or(0)];
    let read = if size > 0 { call(buffer.as_mut_ptr(), buffer.len()) } else { size };
    match usize::try_from(read) {
        Ok(read) => {
            buffer.truncate(read);
            Ok(buffer)
        }
        Err(_) => match io::Error::last_os_error() {
            error if error.raw_os_error() == Some(libc::ENOTSUP) => Ok(Vec::new()),
            error => Err(error),
        },
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn copy_attributes(_old: i32, _new: i32) -> io::Result<()> {
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::testing::scratch;
    use std::os::unix::fs::symlink;

    fn linked(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let dir = scratch(name);
        let (target, link) = (dir.join("mine.toml"), dir.join("config.toml"));
        std::fs::write(&target, "model = \"a longer old value\"\n").unwrap();
        symlink(&target, &link).unwrap();
        (dir, target, link)
    }

    fn writers_use_private_staging_files(linked_config: bool) {
        let (dir, target, link) = linked("kept-staging");
        let path = if linked_config { &link } else { &target };
        let reserved = dir.join(format!(".mine.toml.{}.tmp", std::process::id()));
        std::fs::write(&reserved, b"another writer").unwrap();
        let start = std::sync::Barrier::new(4);
        let values = [b"one".repeat(4096), b"two".repeat(4096), b"three".repeat(4096), b"four".repeat(4096)];
        std::thread::scope(|scope| {
            for value in &values {
                let start = &start;
                scope.spawn(move || {
                    let kept = Kept::find(path).unwrap();
                    start.wait();
                    kept.write(value).unwrap();
                });
            }
        });
        assert!(values.contains(&std::fs::read(&target).unwrap()));
        assert_eq!(std::fs::read(&reserved).unwrap(), b"another writer");
    }

    #[test]
    fn plain_writers_use_private_staging_files() {
        writers_use_private_staging_files(false);
    }

    #[test]
    fn linked_writers_use_private_staging_files() {
        writers_use_private_staging_files(true);
    }

    #[test]
    fn keeping_an_owner_either_sets_it_or_reports_denial() {
        use std::os::unix::fs::MetadataExt;
        let dir = scratch("kept-owner");
        let file = std::fs::File::create(dir.join("staging")).unwrap();
        let initial = file.metadata().unwrap();
        let requested_uid = initial.uid() ^ 1;
        match keep_owner(&file, requested_uid, initial.gid()) {
            Ok(()) => assert_eq!(file.metadata().unwrap().uid(), requested_uid),
            Err(error) => {
                assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
                assert_eq!(file.metadata().unwrap().uid(), initial.uid());
            }
        }
    }

    /// #6204: a linked file is replaced whole and keeps its access list and attributes.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_linked_file_keeps_its_access_list() {
        use std::io::Read;
        let (_, target, link) = linked("kept-access");
        let path = std::ffi::CString::new(target.as_os_str().as_encoded_bytes()).unwrap();
        // Owner rw, user 65534 r, group none, mask r, others none.
        let entries: [(u16, u16, u32); 5] = [(1, 6, u32::MAX), (2, 4, 65534), (4, 0, u32::MAX), (16, 4, u32::MAX), (32, 0, u32::MAX)];
        let mut acl = 2u32.to_le_bytes().to_vec();
        for (tag, perm, id) in entries {
            acl.extend([&tag.to_le_bytes()[..], &perm.to_le_bytes(), &id.to_le_bytes()].concat());
        }
        let set = |name: &std::ffi::CStr, value: &[u8]| {
            // SAFETY: both strings end in a zero and the value is as long as said.
            assert_eq!(unsafe { libc::setxattr(path.as_ptr(), name.as_ptr(), value.as_ptr().cast(), value.len(), 0) }, 0);
        };
        let get = |name: &std::ffi::CStr| {
            let mut value = vec![0u8; 256];
            // SAFETY: both strings end in a zero and the buffer is as long as said.
            let read = unsafe { libc::getxattr(path.as_ptr(), name.as_ptr(), value.as_mut_ptr().cast(), value.len()) };
            value.truncate(usize::try_from(read).unwrap_or(0));
            value
        };
        set(c"system.posix_acl_access", &acl);
        set(c"user.ragon-test", b"kept");
        let mut before = std::fs::File::open(&link).unwrap();
        Kept::find(&link).unwrap().write(b"model = \"m\"\n").unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "model = \"m\"\n");
        assert_eq!(get(c"system.posix_acl_access"), acl, "the access list was lost");
        assert_eq!(get(c"user.ragon-test"), b"kept");
        // A reader that opened the file before still sees the old one, whole.
        let mut old = String::new();
        before.read_to_string(&mut old).unwrap();
        assert_eq!(old, "model = \"a longer old value\"\n");
    }

    /// #6204: the same on macOS, where the list is not an attribute.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_linked_file_keeps_its_mac_access_list() {
        let (_, target, link) = linked("kept-mac-access");
        let run = |program: &str, args: &[&str]| std::process::Command::new(program).args(args).arg(&target).output().unwrap();
        assert!(run("/bin/chmod", &["+a", "user:nobody allow read"]).status.success());
        Kept::find(&link).unwrap().write(b"model = \"m\"\n").unwrap();
        let listed = String::from_utf8_lossy(&run("/bin/ls", &["-le"]).stdout).into_owned();
        assert!(listed.contains("allow read"), "the access list was lost: {listed}");
    }

    /// #6204: a link moved between the read and the write does not move the write.
    #[test]
    fn the_file_read_is_the_file_written() {
        let (dir, target, link) = linked("kept-retargeted");
        let other = dir.join("other.toml");
        std::fs::write(&other, "other = 1\n").unwrap();
        let kept = Kept::find(&link).unwrap();
        let read = kept.read().unwrap();
        std::fs::remove_file(&link).unwrap();
        symlink(&other, &link).unwrap();
        kept.write(format!("{read}added = 1\n").as_bytes()).unwrap();
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "other = 1\n");
        assert!(std::fs::read_to_string(&target).unwrap().ends_with("added = 1\n"));
    }
}
