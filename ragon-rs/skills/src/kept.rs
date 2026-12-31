//! A file the user keeps, such as `config.toml`, which may be a link into a dotfiles folder.

use std::io;
use std::io::Seek;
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

    /// Replaces the file whole. A file reached through a link is written in place instead: a new
    /// file would not carry its access list, owner or attributes.
    pub fn write(&self, contents: &[u8]) -> io::Result<()> {
        if self.linked {
            write_in_place(&self.target, contents)
        } else {
            crate::write_atomically(&self.target, contents)
        }
    }
}

/// Never truncates first. The new text is padded with line ends to the old length and written in one
/// call, so a session starting meanwhile does not read an empty file or the old one's tail; both
/// states are valid TOML. A write that fails puts the old text back.
fn write_in_place(target: &Path, contents: &[u8]) -> io::Result<()> {
    let old = std::fs::read(target)?;
    let mut padded = contents.to_vec();
    padded.resize(old.len().max(contents.len()), b'\n');
    let mut file = std::fs::OpenOptions::new().write(true).open(target)?;
    let written = file.write_all(&padded).and_then(|()| file.set_len(contents.len() as u64));
    if written.is_err() {
        // The first error is the one to report.
        let _ = file
            .rewind()
            .and_then(|()| file.write_all(&old))
            .and_then(|()| file.set_len(old.len() as u64));
    }
    written
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::testing::scratch;
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::fs::symlink;

    fn linked(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let dir = scratch(name);
        let (target, link) = (dir.join("mine.toml"), dir.join("config.toml"));
        std::fs::write(&target, "model = \"a longer old value\"\n").unwrap();
        symlink(&target, &link).unwrap();
        (dir, target, link)
    }

    /// #6204: the linked file stays the same file, so its access list, owner and attributes stay.
    #[test]
    fn a_linked_file_is_written_in_place() {
        let (_, target, link) = linked("kept-in-place");
        let before = std::fs::metadata(&target).unwrap().ino();
        #[cfg(target_os = "linux")]
        let name = std::ffi::CString::new("user.ragon-test").unwrap();
        #[cfg(target_os = "linux")]
        let path = std::ffi::CString::new(target.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: both strings end in a zero byte and the value is four bytes long.
        #[cfg(target_os = "linux")]
        assert_eq!(unsafe { libc::setxattr(path.as_ptr(), name.as_ptr(), b"kept".as_ptr().cast(), 4, 0) }, 0);
        Kept::find(&link).unwrap().write(b"model = \"m\"\n").unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "model = \"m\"\n");
        assert_eq!(std::fs::metadata(&target).unwrap().ino(), before, "the file was replaced");
        #[cfg(target_os = "linux")]
        {
            let mut value = [0u8; 4];
            // SAFETY: both strings end in a zero byte and the buffer is as long as said.
            let read = unsafe { libc::getxattr(path.as_ptr(), name.as_ptr(), value.as_mut_ptr().cast(), 4) };
            assert_eq!((read, &value), (4, b"kept"), "the attribute was lost");
        }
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
