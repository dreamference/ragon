//! The store's files: private, and replaced whole or appended to at a known length.

use std::fs;
use std::io;
use std::io::Read;
use std::io::Seek;
use std::io::Write;
use std::path::Path;

fn private(options: &mut fs::OpenOptions) -> &mut fs::OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

/// Makes `dir` for its owner alone.
pub(crate) fn private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Opens `path` to write, made for its owner alone; what it holds stays.
pub(crate) fn open_private(path: &Path) -> io::Result<fs::File> {
    private(fs::OpenOptions::new().write(true).create(true).truncate(false)).open(path)
}

/// Replaces `path` with `text`: a reader sees the old file or the new one.
pub(crate) fn replace(path: &Path, text: &str) -> io::Result<()> {
    let staging = path.with_extension("tmp");
    let mut file = private(fs::OpenOptions::new().write(true).create(true).truncate(true)).open(&staging)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&staging, path)
}

/// Writes `line` at `length`, over whatever a write cut short left behind it, and returns the new length.
pub(crate) fn append(path: &Path, length: u64, line: &str) -> io::Result<u64> {
    let mut file = open_private(path)?;
    if file.metadata()?.len() < length {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "the history is shorter than its index says"));
    }
    file.set_len(length)?;
    file.seek(io::SeekFrom::Start(length))?;
    file.write_all(line.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    Ok(length + line.len() as u64 + 1)
}

/// The first `length` bytes of `path`, which must be there.
pub(crate) fn read(path: &Path, length: u64) -> io::Result<String> {
    if length == 0 {
        return Ok(String::new());
    }
    let mut text = String::new();
    fs::File::open(path)?.take(length).read_to_string(&mut text)?;
    if (text.len() as u64) < length {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "the history is shorter than its index says"));
    }
    Ok(text)
}

/// Removes `path`; one that is not there is removed.
pub(crate) fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}
