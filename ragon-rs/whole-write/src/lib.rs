//! Writes a file so that a write that fails, on a full disk for example, leaves the text it had
//! (patch 0070, tracker #2060).
//!
//! The file is written in place, never replaced by a sibling: a link stays a link, and hard links,
//! mode, owner and extended attributes stay as they are, also in a folder or a sandbox where no
//! second file may be made. Nothing is cut off before the new text is written: the part that needs
//! new space goes first, then the old bytes are written over. What was written over is kept in memory and goes
//! back, into space the file already has, when a write fails.

use std::fs::File;
use std::fs::OpenOptions;
use std::io;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;

/// Writes `new` to `path`, following links, and makes the file when there is none.
pub fn write(path: &Path, new: &[u8]) -> io::Result<()> {
    match std::fs::metadata(path) {
        Ok(found) if found.is_file() => {
            let open = |read| OpenOptions::new().read(read).write(true).open(path);
            overwrite(path, new, path.parent(), open)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => create(path, new),
        // A device or a pipe has no text to keep; for the rest the write gives the error.
        _ => std::fs::write(path, new),
    }
}

fn create(path: &Path, new: &[u8]) -> io::Result<()> {
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut file) => {
            let written = file.write_all(new);
            drop(file);
            if written.is_err() {
                // Half of a new file is no file.
                let _ = std::fs::remove_file(path);
            }
            written
        }
        // A link to a file that is not there yet, or somebody was faster.
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let open = |read| {
                let mut options = OpenOptions::new();
                let options = options.read(read).write(true).create(true).truncate(false);
                options.open(path)
            };
            overwrite(path, new, path.parent(), open)
        }
        Err(error) => Err(error),
    }
}

/// Writes `new` over the regular file that `open` opens without cutting it, for reading too when
/// asked. A file that may be written but not read is written as well; its old text cannot come back.
/// `beside` is where the old text may be saved when it cannot go back, before the folder for
/// temporary files is tried.
pub fn overwrite(
    path: &Path,
    new: &[u8],
    beside: Option<&Path>,
    open: impl Fn(bool) -> io::Result<File>,
) -> io::Result<()> {
    let (mut file, readable) = match open(true) {
        Ok(file) => (file, true),
        Err(_) => (open(false)?, false),
    };
    let length = file.metadata()?.len();
    let folders = [beside.map(Path::to_path_buf), Some(std::env::temp_dir())];
    replace(&mut file, length, readable, new).map_err(|failure| {
        failure.explain(path, |old| {
            folders
                .iter()
                .flatten()
                .find_map(|folder| keep(folder, old))
        })
    })
}

/// What a file can do here; a stand-in in the tests fails on demand.
trait Content: Read + Write + Seek {
    fn set_length(&mut self, length: u64) -> io::Result<()>;
}

impl Content for File {
    fn set_length(&mut self, length: u64) -> io::Result<()> {
        self.set_len(length)
    }
}

/// A write that failed, and what became of the old text.
struct Failure {
    error: io::Error,
    state: State,
}

enum State {
    /// The file is as it was.
    Whole,
    /// It is not; this is the text it had, unless it could not be read.
    Damaged(Option<Vec<u8>>),
}

fn replace(
    file: &mut impl Content,
    mut length: u64,
    readable: bool,
    new: &[u8],
) -> Result<(), Failure> {
    let whole = |error| Failure {
        error,
        state: State::Whole,
    };
    let mut shared = usize::try_from(length).map_or(new.len(), |length| length.min(new.len()));
    let mut old = Vec::new();
    if readable {
        Read::by_ref(file)
            .take(shared as u64)
            .read_to_end(&mut old)
            .map_err(whole)?;
        if old.len() < shared {
            // Somebody has cut it since it was opened.
            shared = old.len();
            length = shared as u64;
        }
    }
    let mut over = 0;
    let written = write_at(file, length, &new[shared..], &mut 0)
        .and_then(|()| write_at(file, 0, &new[..shared], &mut over))
        .and_then(|()| file.set_length(new.len() as u64));
    let Err(error) = written else {
        return Ok(());
    };

    let grown = new.len() as u64 > length;
    let shortened = if grown {
        file.set_length(length)
    } else {
        Ok(())
    };
    if over == 0 && shortened.is_ok() {
        return Err(whole(error));
    }
    let state = if !readable {
        State::Damaged(None)
    } else if shortened.is_ok() && write_at(file, 0, &old[..over], &mut 0).is_ok() {
        State::Whole
    } else {
        // Behind the part that was written over, the file still holds its own text.
        let rest = file.seek(SeekFrom::Start(shared as u64)).and_then(|_| {
            Read::by_ref(file)
                .take(length - shared as u64)
                .read_to_end(&mut old)
        });
        let all = rest.is_ok() && old.len() as u64 == length;
        State::Damaged(all.then_some(old))
    };
    Err(Failure { error, state })
}

/// `write_all` from `start` on that counts in `done` what it has written.
fn write_at(file: &mut impl Content, start: u64, bytes: &[u8], done: &mut usize) -> io::Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    file.seek(SeekFrom::Start(start))?;
    while *done < bytes.len() {
        match file.write(&bytes[*done..]) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(count) => *done += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

impl Failure {
    /// The error to show. `keep` puts the old text into a file of its own and names it.
    fn explain(self, path: &Path, keep: impl FnOnce(&[u8]) -> Option<PathBuf>) -> io::Error {
        let State::Damaged(old) = self.state else {
            return self.error;
        };
        let kept = match old.as_deref().map(keep) {
            Some(Some(copy)) => format!("the text it had is in {}", copy.display()),
            Some(None) => "the text it had could not be saved anywhere else".to_string(),
            None => "the text it had could not be read".to_string(),
        };
        let (error, path) = (&self.error, path.display());
        io::Error::new(
            error.kind(),
            format!(
                "{error}; {path} is damaged: it is cut short or holds a mix of old and new text, \
                 and it could not be put back; {kept}"
            ),
        )
    }
}

/// Saves the old text in a new file in `folder` that only its owner may read.
fn keep(folder: &Path, old: &[u8]) -> Option<PathBuf> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let copy = folder.join(format!(".ragon-{}-{count}-old", std::process::id()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&copy).ok()?;
    let saved = file.write_all(old).and_then(|()| file.sync_all());
    drop(file);
    if saved.is_err() {
        let _ = std::fs::remove_file(&copy);
        return None;
    }
    Some(copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file in memory on a disk that fails: `writes` bytes go through, then `failures` writes fail.
    struct Disk {
        text: io::Cursor<Vec<u8>>,
        writes: usize,
        failures: usize,
        fails_to_cut: bool,
    }

    impl Disk {
        fn new(text: &str, writes: usize, failures: usize) -> Self {
            Self {
                text: io::Cursor::new(text.into()),
                writes,
                failures,
                fails_to_cut: false,
            }
        }

        fn replace(&mut self, readable: bool, new: &str) -> Result<(), Failure> {
            let length = self.text.get_ref().len() as u64;
            replace(self, length, readable, new.as_bytes())
        }

        fn text(&self) -> &str {
            std::str::from_utf8(self.text.get_ref()).unwrap()
        }
    }

    impl Read for Disk {
        fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
            self.text.read(into)
        }
    }

    impl Seek for Disk {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.text.seek(to)
        }
    }

    impl Write for Disk {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.writes == 0 && self.failures > 0 {
                self.failures -= 1;
                if self.failures == 0 {
                    self.writes = usize::MAX;
                }
                return Err(io::ErrorKind::StorageFull.into());
            }
            let count = bytes.len().min(self.writes);
            self.writes -= count;
            self.text.write(&bytes[..count])
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Content for Disk {
        fn set_length(&mut self, length: u64) -> io::Result<()> {
            if self.fails_to_cut {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            self.text.get_mut().resize(length as usize, 0);
            Ok(())
        }
    }

    const OLD: &str = "the old text";

    #[test]
    fn each_new_length_is_written_whole() {
        for new in ["", "short", "just as long", "a text that is longer"] {
            let mut disk = Disk::new(OLD, usize::MAX, 0);
            assert!(disk.replace(true, new).is_ok());
            assert_eq!(disk.text(), new);
        }
    }

    #[test]
    fn a_write_that_fails_at_any_byte_leaves_the_old_text() {
        for new in ["short", "just as long", "a text that is longer"] {
            for writes in 0..new.len() {
                let mut disk = Disk::new(OLD, writes, 1);
                let failure = disk.replace(true, new).unwrap_err();
                assert_eq!(disk.text(), OLD, "{new:?} fails after {writes} bytes");
                assert!(matches!(failure.state, State::Whole));
                let error = failure.explain(Path::new("a"), |_| panic!("nothing to save"));
                assert_eq!(error.kind(), io::ErrorKind::StorageFull);
            }
        }
    }

    #[test]
    fn a_file_that_cannot_be_cut_gets_its_old_text_back() {
        let mut disk = Disk::new(OLD, usize::MAX, 0);
        disk.fails_to_cut = true;
        assert!(matches!(
            disk.replace(true, "short").unwrap_err().state,
            State::Whole
        ));
        assert_eq!(disk.text(), OLD);
    }

    #[test]
    fn when_the_old_text_cannot_go_back_the_message_says_so_and_where_it_is() {
        for new in ["short", "just as long"] {
            let mut disk = Disk::new(OLD, 3, 2);
            let failure = disk.replace(true, new).unwrap_err();
            assert_ne!(disk.text(), OLD);

            let folder = tempfile::tempdir().unwrap();
            let error = failure.explain(Path::new("note.txt"), |old| keep(folder.path(), old));
            let copy = std::fs::read_dir(folder.path()).unwrap().next().unwrap();
            let copy = copy.unwrap().path();
            assert_eq!(std::fs::read_to_string(&copy).unwrap(), OLD);
            assert_eq!(error.kind(), io::ErrorKind::StorageFull);
            let message = error.to_string();
            assert!(
                message.contains("note.txt is damaged: it is cut short"),
                "{message}"
            );
            let place = format!("the text it had is in {}", copy.display());
            assert!(message.ends_with(&place), "{message}");
        }
    }

    #[test]
    fn old_text_that_is_lost_is_not_said_to_be_kept() {
        let message = |readable, keep: fn(&[u8]) -> Option<PathBuf>| {
            let failure = Disk::new(OLD, 3, 2).replace(readable, "just as long");
            failure
                .unwrap_err()
                .explain(Path::new("a"), keep)
                .to_string()
        };
        assert!(message(true, |_| None).ends_with("could not be saved anywhere else"));
        assert!(message(false, |_| panic!("not read")).ends_with("could not be read"));
    }

    #[test]
    fn a_file_that_grows_is_untouched_when_there_is_no_room_even_if_it_cannot_be_read() {
        let mut disk = Disk::new(OLD, 3, 9);
        let failure = disk.replace(false, "a text that is longer").unwrap_err();
        assert!(matches!(failure.state, State::Whole));
        assert_eq!(disk.text(), OLD);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_may_be_written_but_not_read_is_written() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("note.txt");
        std::fs::write(&path, OLD).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o200)).unwrap();
        write(&path, b"new").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_file_that_is_not_there_yet_makes_that_file() {
        let folder = tempfile::tempdir().unwrap();
        let link = folder.path().join("link");
        std::os::unix::fs::symlink("new.txt", &link).unwrap();
        write(&link, b"text").unwrap();
        assert!(link.is_symlink());
        assert_eq!(
            std::fs::read_to_string(folder.path().join("new.txt")).unwrap(),
            "text"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_file_that_another_program_has_open_is_written_in_place() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("note.txt");
        std::fs::write(&path, OLD).unwrap();
        let mut reader = File::open(&path).unwrap();
        write(&path, b"new").unwrap();
        let mut seen = String::new();
        reader.read_to_string(&mut seen).unwrap();
        assert_eq!(seen, "new");
    }
}
