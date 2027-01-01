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

    /// The lock every writer of the file takes: a file of its own beside the target, since a write
    /// replaces the target. Closing it, or the process ending, lets it go.
    pub fn lock(&self) -> io::Result<std::fs::File> {
        let name = self.target.file_name().unwrap_or_default().to_string_lossy();
        let file = std::fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.target.with_file_name(format!(".{name}.lock")))?;
        file.lock()?;
        Ok(file)
    }

    /// Replaces the file whole, so a session starting meanwhile reads the old text or the new one.
    /// Through a link the new file also takes the old one's access list, owner and attributes.
    pub fn write(&self, contents: &[u8]) -> io::Result<()> {
        if !self.linked {
            return crate::write_atomically(&self.target, contents);
        }
        #[cfg(windows)]
        {
            let (staging, backup, file) = reserve(&self.target)?;
            replace_with_backup(&self.target, &staging, &backup, file, contents, replace_file)
        }
        #[cfg(not(windows))]
        {
            let (staging, file) = crate::open_staging(&self.target, 0o600)?;
            replace_keeping_access(&self.target, &staging, file, contents)
        }
    }
}

#[cfg(unix)]
fn replace_keeping_access(target: &Path, staging: &Path, mut new: std::fs::File, contents: &[u8]) -> io::Result<()> {
    let result = (|| {
        let old = std::fs::File::open(target)?;
        keep_access(&old, &new)?;
        new.write_all(contents)?;
        std::fs::rename(staging, target)
    })();
    result.inspect_err(|_| {
        let _ = std::fs::remove_file(staging);
    })
}

/// The new file and the name the old one gets while it is replaced. Nobody else makes that name
/// while the new file is there; one left from an interrupted write is the user's text, so it is
/// passed over.
#[cfg(any(windows, test))]
fn reserve(target: &Path) -> io::Result<(PathBuf, PathBuf, std::fs::File)> {
    loop {
        let (staging, file) = crate::open_staging(target, 0o600)?;
        let backup = staging.with_extension("old");
        let taken = match std::fs::symlink_metadata(&backup) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((staging, backup, file)),
            taken => taken,
        };
        drop(file);
        let _ = std::fs::remove_file(&staging);
        taken?;
    }
}

/// Writes the new file, then `replace` (target, staging, backup) puts it in the old one's place.
#[cfg(any(windows, test))]
fn replace_with_backup(
    target: &Path,
    staging: &Path,
    backup: &Path,
    mut new: std::fs::File,
    contents: &[u8],
    replace: impl FnOnce(&Path, &Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let written = new.write_all(contents);
    drop(new);
    written.inspect_err(|_| {
        let _ = std::fs::remove_file(staging);
    })?;
    replace(target, staging, backup).map_err(|error| after_failure(target, staging, backup, error, put_back))?;
    let _ = std::fs::remove_file(backup);
    Ok(())
}

/// Gives the old file its name again, and fails when another file has it by now: a plain rename
/// would replace that file.
#[cfg(windows)]
fn put_back(backup: &Path, target: &Path) -> io::Result<()> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }
    let (from, to) = (wide(backup), wide(target));
    // SAFETY: both names end in a zero and live through the call. No flag: it does not replace.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// The same for the tests of the recovery on Unix, where a second name never replaces a file.
#[cfg(all(test, not(windows)))]
fn put_back(backup: &Path, target: &Path) -> io::Result<()> {
    std::fs::hard_link(backup, target)?;
    std::fs::remove_file(backup)
}

#[cfg(windows)]
fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// `ReplaceFileW` gives the new file the replaced one's access list and attributes.
/// Without a backup name it can fail with the old file already gone.
#[cfg(windows)]
fn replace_file(target: &Path, staging: &Path, backup: &Path) -> io::Result<()> {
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
    let (replaced, replacement, backup) = (wide(target), wide(staging), wide(backup));
    // SAFETY: the names end in a zero and live through the call; the other pointers may be null.
    let done = unsafe {
        ReplaceFileW(replaced.as_ptr(), replacement.as_ptr(), backup.as_ptr(), 0, std::ptr::null(), std::ptr::null())
    };
    if done == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// Puts the old file back when it only has the backup name, and removes the new one. Where that is
/// not possible both stay, and the error names them.
#[cfg(any(windows, test))]
fn after_failure(
    target: &Path,
    staging: &Path,
    backup: &Path,
    error: io::Error,
    put_back: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Error {
    // Not asked first whether the name is free: another program could take it after the answer.
    let old_in_place = if backup.exists() { put_back(backup, target).is_ok() } else { target.exists() };
    if old_in_place {
        let _ = std::fs::remove_file(staging);
        return error;
    }
    let left: Vec<String> =
        [backup, staging].iter().filter(|path| path.exists()).map(|path| path.display().to_string()).collect();
    io::Error::new(error.kind(), format!("{error}; the text is kept in {}", left.join(" and ")))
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
    use std::os::unix::fs::MetadataExt;
    let current = file.metadata()?;
    if (current.uid(), current.gid()) != (uid, gid) {
        std::os::unix::fs::fchown(file, Some(uid), Some(gid))?;
    }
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
        let name = if linked_config { "kept-staging-linked" } else { "kept-staging-plain" };
        let (dir, target, link) = linked(name);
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

/// #6204: `ReplaceFileW` can fail with the old file moved to the backup name and the new one not yet
/// in its place (its error 1177).
#[cfg(test)]
mod recovery_tests {
    use super::*;
    use crate::testing::scratch;

    fn half_replaced(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let dir = scratch(name);
        let (staging, backup) = (dir.join(".mine.toml.1.0.tmp"), dir.join(".mine.toml.1.0.old"));
        std::fs::write(&staging, "new").unwrap();
        std::fs::write(&backup, "old").unwrap();
        (dir.join("mine.toml"), staging, backup)
    }

    fn failure() -> io::Error {
        io::Error::other("the replacement failed")
    }

    #[test]
    fn a_half_done_replacement_puts_the_old_file_back() {
        let (target, staging, backup) = half_replaced("kept-half-done");
        let error = after_failure(&target, &staging, &backup, failure(), put_back);
        assert_eq!(std::fs::read_to_string(&target).ok().as_deref(), Some("old"), "the old file is gone");
        assert!(!staging.exists() && !backup.exists());
        assert_eq!(error.to_string(), "the replacement failed");
    }

    #[test]
    fn a_half_done_replacement_keeps_both_when_another_file_took_the_name() {
        let (target, staging, backup) = half_replaced("kept-name-taken");
        std::fs::write(&target, "another writer").unwrap();
        let error = after_failure(&target, &staging, &backup, failure(), put_back).to_string();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "another writer");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(&staging).ok().as_deref(), Some("new"), "the new text is gone");
        for path in [&staging, &backup] {
            assert!(error.contains(&*path.to_string_lossy()), "{error}");
        }
    }

    /// Another program saves its own file just before the old one is put back.
    #[test]
    fn a_file_saved_just_before_the_old_one_is_put_back_stays() {
        let (target, staging, backup) = half_replaced("kept-saved-meanwhile");
        let error = after_failure(&target, &staging, &backup, failure(), |backup, target| {
            std::fs::write(target, "another writer").unwrap();
            put_back(backup, target)
        })
        .to_string();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "another writer", "the other file was replaced");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(&staging).unwrap(), "new");
        for path in [&staging, &backup] {
            assert!(error.contains(&*path.to_string_lossy()), "{error}");
        }
    }

    /// The new text could not be written: nothing was replaced, so there is nothing to put back.
    #[test]
    fn a_failed_write_of_the_new_file_puts_nothing_back() {
        let (target, staging, backup) = half_replaced("kept-write-failed");
        // Opened for reading, so that writing to it fails.
        let new = std::fs::File::open(&staging).unwrap();
        let replaced = replace_with_backup(&target, &staging, &backup, new, b"new", |_, _, _| panic!("nothing to replace with"));
        assert!(replaced.is_err());
        assert!(!target.exists(), "a file left from another time was put in place");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "old");
        assert!(!staging.exists(), "a half-written file stayed");
    }

    /// An earlier process with the same number ended halfway and left the user's text.
    #[test]
    fn a_backup_left_from_another_time_is_not_used_again() {
        let dir = scratch("kept-left-backup");
        let target = dir.join("mine.toml");
        std::fs::write(&target, "old").unwrap();
        let (probe, _) = crate::open_staging(&target, 0o600).unwrap();
        std::fs::remove_file(&probe).unwrap();
        let next: u64 = probe.to_str().unwrap().rsplit('.').nth(1).unwrap().parse().unwrap();
        let left: Vec<PathBuf> =
            (next..next + 200).map(|seq| dir.join(format!(".mine.toml.{}.{seq}.old", std::process::id()))).collect();
        for path in &left {
            std::fs::write(path, "left").unwrap();
        }
        let (staging, backup, file) = reserve(&target).unwrap();
        // As `ReplaceFileW` does when it succeeds.
        replace_with_backup(&target, &staging, &backup, file, b"new", |target, staging, backup| {
            std::fs::rename(target, backup)?;
            std::fs::rename(staging, target)
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        for path in &left {
            assert_eq!(std::fs::read_to_string(path).ok().as_deref(), Some("left"), "{} was used", path.display());
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), left.len() + 1, "a file of this write stayed");
    }

    #[test]
    fn a_replacement_that_moved_nothing_leaves_only_the_old_file() {
        let (target, staging, backup) = half_replaced("kept-nothing-moved");
        std::fs::rename(&backup, &target).unwrap();
        after_failure(&target, &staging, &backup, failure(), put_back);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        assert!(!staging.exists());
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use crate::testing::scratch;
    use std::os::windows::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    /// As `find` gives it for a link. Making the link itself would need a privilege.
    fn linked(target: &Path) -> Kept {
        Kept { target: target.to_path_buf(), linked: true }
    }

    /// #6204: the access list the user gave the file, and no entry of the folder's, is on the new one.
    #[test]
    fn a_linked_file_keeps_its_windows_access_list() {
        let dir = scratch("kept-windows-access");
        let target = dir.join("mine.toml");
        let config = dir.join("config.toml");
        std::fs::write(&target, "old").unwrap();
        std::os::windows::fs::symlink_file(&target, &config).expect("proof runner must allow file symlinks");
        let icacls = |args: &[&str]| {
            let output = std::process::Command::new("icacls.exe").arg(&target).args(args).output().unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        let folder_list = icacls(&[]);
        // Nothing inherited; everyone (S-1-1-0) has full access but guests (S-1-5-32-546) may not write.
        icacls(&["/inheritance:r", "/grant:r", "*S-1-1-0:F", "/deny", "*S-1-5-32-546:(W)"]);
        let before = icacls(&[]);
        assert_ne!(before, folder_list);
        Kept::find(&config).unwrap().write(b"new").unwrap();
        assert!(config.is_symlink(), "the config link was replaced");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(icacls(&[]), before, "the access list was lost");
    }

    /// #6204: the real replacement keeps the old file under the backup name, which the recovery needs.
    #[test]
    fn the_windows_replacement_keeps_the_old_file_as_the_backup() {
        let target = scratch("kept-windows-backup").join("mine.toml");
        std::fs::write(&target, "old").unwrap();
        let (staging, backup, mut file) = reserve(&target).unwrap();
        file.write_all(b"new").unwrap();
        drop(file);
        replace_file(&target, &staging, &backup).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(&backup).ok().as_deref(), Some("old"), "no backup was kept");
        assert!(!staging.exists());
    }

    /// #6204: another program takes the file's name in the moment it is free, so `ReplaceFileW` fails
    /// half done. The old text must still be somewhere.
    #[test]
    #[ignore = "a probe: it has to win a race for the name, run it by hand"]
    fn a_name_taken_halfway_loses_no_text() {
        let dir = scratch("kept-taken-halfway");
        let target = dir.join("mine.toml");
        std::fs::write(&target, "turn = 0\n").unwrap();
        let (stop, taken) = (AtomicBool::new(false), AtomicBool::new(false));
        let (old, new, error) = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(Ordering::Acquire) {
                    // Nobody else may open or replace the file while this one is open.
                    let file = std::fs::OpenOptions::new().write(true).create_new(true).share_mode(0).open(&target);
                    if file.is_ok() {
                        taken.store(true, Ordering::Release);
                        while !stop.load(Ordering::Acquire) {
                            std::thread::yield_now();
                        }
                    }
                }
            });
            let end = Instant::now() + Duration::from_secs(60);
            let (mut old, mut turn, mut failed) = ("turn = 0\n".to_string(), 0u64, None);
            while failed.is_none() && Instant::now() < end {
                turn += 1;
                let new = format!("turn = {turn}\n");
                match linked(&target).write(new.as_bytes()) {
                    Ok(()) => old = new,
                    Err(error) if taken.load(Ordering::Acquire) => failed = Some((new, error.to_string())),
                    Err(_) => {}
                }
            }
            // Before any panic, or the thread would never end.
            stop.store(true, Ordering::Release);
            let (new, error) = failed.expect("the name was never taken halfway, so nothing was shown");
            (old, new, error)
        });
        let files: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().path()).collect();
        for text in [&old, &new] {
            let kept = files.iter().find(|path| std::fs::read_to_string(path).is_ok_and(|read| read == *text));
            let kept = kept.unwrap_or_else(|| panic!("{text:?} is in none of {files:?}: {error}"));
            assert!(error.contains(&*kept.to_string_lossy()), "{error}");
        }
    }
}
