//! Files the agent made in an Ask thread's folder, for a phone bridge to offer and send back
//! (specs/DREAMFERENCE_RAGON_CHAT.md §16.7; MOONSHOT §3.7): `/api/ask/files` lists what changed
//! since a time, `/api/ask/file` gives one file's bytes.
//!
//! Only the thread's own folder is read: names are relative, `..`, absolute paths and hidden
//! entries are refused, symbolic links are never followed, and only regular files are listed or
//! read. At a user-level `/airgapped on` nothing is given out: a file sent back would leave the
//! machine through the messenger.

use std::path::Path;
use std::path::PathBuf;
use std::time::UNIX_EPOCH;

use serde_json::Value;
use serde_json::json;

/// The most entries a listing returns, and how deep it looks.
pub const MAX_LISTED: usize = 50;
const MAX_DEPTH: usize = 3;
/// The largest file given out: the largest any messenger here takes (Signal, 100 MB).
pub const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;

pub(crate) fn modified_ms(metadata: &std::fs::Metadata) -> u64 {
    metadata.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// The regular files under `folder` changed at or after `since_ms`, newest first:
/// `[{name, bytes, modifiedMs}]`, `name` relative with `/` between parts.
pub fn changed_since(folder: &Path, since_ms: u64) -> Vec<Value> {
    let mut found = Vec::new();
    let mut pending = vec![(folder.to_path_buf(), String::new(), 0usize)];
    while let Some((dir, prefix, depth)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let Ok(metadata) = entry.path().symlink_metadata() else { continue };
            let relative = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            if metadata.is_dir() && depth + 1 < MAX_DEPTH {
                pending.push((entry.path(), relative, depth + 1));
            } else if metadata.is_file() && modified_ms(&metadata) >= since_ms {
                found.push((modified_ms(&metadata), relative, metadata.len()));
            }
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    found.truncate(MAX_LISTED);
    found.into_iter().map(|(at, name, bytes)| json!({ "name": name, "bytes": bytes, "modifiedMs": at })).collect()
}

/// The path of `name` inside `folder`, if it is a regular file there reached without a link.
pub fn file_in(folder: &Path, name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.starts_with('/') || name.contains('\\') || name.contains('\0') {
        return None;
    }
    let mut path = folder.to_path_buf();
    for part in name.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.starts_with('.') {
            return None;
        }
        path.push(part);
        let metadata = path.symlink_metadata().ok()?;
        if metadata.file_type().is_symlink() {
            return None;
        }
    }
    path.symlink_metadata().ok().filter(|m| m.is_file()).map(|_| path)
}

/// Reads a browser download by opening each component under its checked parent.
pub(crate) fn download(ask_root: &Path, thread: &str, name: &str) -> std::io::Result<Vec<u8>> {
    use std::io::{Error, ErrorKind, Read};

    let parts: Vec<_> = name.split('/').collect();
    if parts.iter().any(|part| part.is_empty() || part.starts_with('.') || part.contains(['\\', ':', '\0', '\r', '\n'])) {
        return Err(ErrorKind::NotFound.into());
    }
    let folder = crate::ask::folder_of(ask_root, thread).ok_or(ErrorKind::NotFound)?;
    let folder_name = folder.file_name().ok_or(ErrorKind::NotFound)?;
    let mut file = open_download(ask_root, folder_name, &parts)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || !has_one_link(&file)? {
        return Err(ErrorKind::NotFound.into());
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(Error::new(ErrorKind::FileTooLarge, "the file is too large to download"));
    }
    let mut bytes = Vec::new();
    file.by_ref().take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(Error::new(ErrorKind::FileTooLarge, "the file is too large to download"));
    }
    Ok(bytes)
}

#[cfg(unix)]
fn open_download(root: &Path, folder: &std::ffi::OsStr, parts: &[&str]) -> std::io::Result<std::fs::File> {
    use rustix::fs::{Mode, OFlags, open, openat};

    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let root = open(root.canonicalize()?, flags | OFlags::DIRECTORY, Mode::empty())?;
    let mut parent = openat(&root, folder, flags | OFlags::DIRECTORY, Mode::empty())?;
    let (leaf, dirs) = parts.split_last().ok_or(std::io::ErrorKind::NotFound)?;
    for dir in dirs {
        parent = openat(&parent, *dir, flags | OFlags::DIRECTORY, Mode::empty())?;
    }
    Ok(openat(&parent, *leaf, flags, Mode::empty())?.into())
}

#[cfg(unix)]
fn has_one_link(file: &std::fs::File) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    Ok(file.metadata()?.nlink() == 1)
}

#[cfg(windows)]
fn open_download(root: &Path, folder: &std::ffi::OsStr, parts: &[&str]) -> std::io::Result<std::fs::File> {
    use std::fs::OpenOptions;
    use std::io::ErrorKind;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    let open = |path: &Path, directory: bool| {
        let handle = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let metadata = handle.metadata()?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || !(if directory { metadata.is_dir() } else { metadata.is_file() })
        {
            return Err(ErrorKind::NotFound.into());
        }
        Ok(handle)
    };
    let (leaf, dirs) = parts.split_last().ok_or(ErrorKind::NotFound)?;
    let mut path = root.canonicalize()?;
    // Keep every parent open without delete sharing until the file itself is open.
    let mut parents = vec![open(&path, true)?];
    for dir in std::iter::once(folder).chain(dirs.iter().map(std::ffi::OsStr::new)) {
        path.push(dir);
        parents.push(open(&path, true)?);
    }
    open(&path.join(leaf), false)
}

#[cfg(windows)]
fn has_one_link(file: &std::fs::File) -> std::io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};

    let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: the file owns the live handle and the output has room for the documented structure.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, info.as_mut_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the API returned success and initialized the output.
    Ok(unsafe { info.assume_init() }.nNumberOfLinks == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_folders_own_regular_files_are_listed_and_given() {
        let dir = std::env::temp_dir().join(format!("ragon-web-ask-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("out/deeper/deepest")).unwrap();
        std::fs::write(dir.join("report.md"), "# r").unwrap();
        std::fs::write(dir.join("out/table.csv"), "a,b").unwrap();
        std::fs::write(dir.join("out/deeper/deepest/far.txt"), "x").unwrap();
        std::fs::write(dir.join(".hidden"), "x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/passwd", dir.join("passwd")).unwrap();
        let names: Vec<String> = changed_since(&dir, 0).iter().map(|f| f["name"].as_str().unwrap().to_string()).collect();
        assert!(names.contains(&"report.md".to_string()) && names.contains(&"out/table.csv".to_string()), "{names:?}");
        assert!(!names.iter().any(|n| n.contains("hidden") || n == "passwd" || n.contains("far.txt")), "{names:?}");
        assert!(changed_since(&dir, u64::MAX).is_empty());
        assert_eq!(file_in(&dir, "out/table.csv"), Some(dir.join("out/table.csv")));
        for refused in ["passwd", "../etc/passwd", "/etc/passwd", "out/../report.md", ".hidden", "out", "", "a\\b"] {
            assert_eq!(file_in(&dir, refused), None, "{refused}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
