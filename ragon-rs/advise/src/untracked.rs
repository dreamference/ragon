//! Untracked inputs to the advisor diff. Git selects paths, but never opens their contents.
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use std::time::Instant;

static REDACT: LazyLock<ragon_log::Redactor> =
    LazyLock::new(|| ragon_log::Redactor::new(ragon_log::SECRETS_TXT, ragon_log::Env::default()));

pub(crate) fn read(
    root: &Path,
    private: &[PathBuf],
    deadline: Instant,
    names: impl Read,
    eligible: impl Fn(&Path) -> bool,
    mut include: impl FnMut(&str, &str, &str) -> io::Result<()>,
) -> io::Result<()> {
    let mut names = BufReader::new(names);
    let mut name = Vec::new();
    while names.read_until(0, &mut name)? != 0 {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let bytes = name.strip_suffix(&[0]).unwrap_or(&name);
        if let Some(path) = relative_path(bytes)
            && !private
                .iter()
                .any(|entry| root.join(path).starts_with(entry))
            && eligible(&root.join(path))
            && let Some(mut file) = open_file(root, path)
        {
            let label = format!("{:?}", String::from_utf8_lossy(bytes));
            let (hash, text) = content(&mut file, deadline)?;
            include(&label, &hash, &text)?;
        }
        name.clear();
    }
    Ok(())
}

fn relative_path(bytes: &[u8]) -> Option<&Path> {
    #[cfg(unix)]
    let path = Path::new(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes));
    #[cfg(not(unix))]
    let path = Path::new(std::str::from_utf8(bytes).ok()?);
    (!path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(name) if name != ".git")))
    .then_some(path)
}

fn content(file: &mut File, deadline: Instant) -> io::Result<(String, String)> {
    let mut hash = Sha256::new();
    let mut candidate = Some(Vec::new());
    let mut chunk = [0; 8192];
    loop {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let count = file.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        hash.update(&chunk[..count]);
        if let Some(bytes) = &mut candidate {
            if bytes.len() + count <= crate::packet::DIFF_CAP_CHARS {
                bytes.extend_from_slice(&chunk[..count]);
            } else {
                candidate = None;
            }
        }
    }
    // Redact the complete text before formatting or clipping it, including multiline key blocks.
    let text = candidate
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .filter(|text| !text.contains('\0'))
        .map_or_else(
            || "[binary or oversized file contents omitted]\n".to_string(),
            |text| {
                let redacted = REDACT.redact(&text, false);
                redacted.lines().map(|line| format!("+{line}\n")).collect()
            },
        );
    Ok((format!("{:x}", hash.finalize()), text))
}

#[cfg(unix)]
fn open_file(root: &Path, path: &Path) -> Option<File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;

    let mut parent = File::open(root).ok()?;
    let mut parts = path.components().peekable();
    while let Some(Component::Normal(name)) = parts.next() {
        let name = std::ffi::CString::new(name.as_bytes()).ok()?;
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        let flags = if parts.peek().is_some() {
            flags | libc::O_DIRECTORY
        } else {
            flags
        };
        // Each component is opened relative to its already opened parent without following links.
        let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return None;
        }
        // SAFETY: openat returned a new descriptor owned by this invocation.
        parent = unsafe { File::from_raw_fd(fd) };
    }
    parent.metadata().ok()?.is_file().then_some(parent)
}

#[cfg(windows)]
fn open_file(root: &Path, path: &Path) -> Option<File> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_OPEN_REPARSE_POINT, GetFinalPathNameByHandleW,
    };

    let expected = root.join(path);
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&expected)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    // Check the opened handle before reading. An ancestor may have been replaced by a junction.
    let mut buf = vec![0; 32768];
    let length = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle() as _,
            buf.as_mut_ptr(),
            buf.len() as u32,
            0,
        )
    } as usize;
    if length == 0 || length >= buf.len() {
        return None;
    }
    let final_path = String::from_utf16(&buf[..length]).ok()?;
    final_path
        .eq_ignore_ascii_case(&expected.to_string_lossy())
        .then_some(file)
}
