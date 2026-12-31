//! Writes a file so that a write that fails, on a full disk for example, leaves the text it had
//! (patch 0070, tracker #2060), and copies one the same way (patch 0077, tracker #2635).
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

/// The most old text that [`copy`] keeps in memory to put it back.
const MOST_KEPT: usize = 64 * 1024 * 1024;

/// `std::fs::copy` that leaves the text of a file already at `target` when the copy fails, and no
/// half of a new file. A file with more than [`MOST_KEPT`] bytes to write over is safe from a full
/// disk too, unless its file system needs new space to write over old bytes; the error then says
/// that the file is damaged.
pub fn copy(source: &Path, target: &Path) -> io::Result<()> {
    copy_with(source, target, cfg!(windows))
}

/// `marked`: with the mark of a file from the internet. The tests ask for it everywhere: where a
/// file has no streams, a file beside it with the stream's name stands in.
fn copy_with(source: &Path, target: &Path, marked: bool) -> io::Result<()> {
    match std::fs::metadata(target) {
        Ok(found) if found.is_file() => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            #[cfg(test)]
            BEFORE_NEW_COPY.with(|hook| {
                if let Some(hook) = hook.take() {
                    hook();
                }
            });
            match copy_new(source, target) {
                // A concurrent writer published first. Use the existing-file copy path.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                result => return result,
            }
        }
        // A device or a pipe has no text to keep; for the rest the copy gives the error.
        _ => return std::fs::copy(source, target).map(|_| ()),
    }

    let mut from = File::open(source)?;
    let open = |read| OpenOptions::new().read(read).write(true).open(target);
    let (mut file, readable) = match open(true) {
        Ok(file) => (file, true),
        Err(_) => (open(false)?, false),
    };
    let before = file.metadata()?;
    let permissions = from.metadata()?.permissions();
    // The mark goes first: when it cannot be written nothing else has changed, and text from the
    // internet is never there without it, save on a file system that has no place for a mark, as
    // with `std::fs::copy`. A read-only file would not take it any more.
    let mark = if marked { read_mark(source)? } else { None };
    let old_mark = mark.as_ref().map(|_| read_mark(target));
    if let Some(mark) = &mark
        && let Err(error) = write(&mark_of(target), mark)
        && !no_streams(&error)
    {
        return Err(error);
    }
    // As `std::fs::copy`: the copy gets the source's permissions, and has them before its text.
    let copied = file
        .set_permissions(permissions)
        .map_err(|error| Failure {
            error,
            state: State::Whole,
        })
        .and_then(|()| replace_from(&mut file, before.len(), readable, &mut from, MOST_KEPT));
    if let Err(failure) = &copied {
        let _ = file.set_permissions(before.permissions());
        // A damaged file may hold new text and keeps the new mark. So does a file whose old mark
        // cannot be read or put back: a mark too many does no harm.
        if matches!(failure.state, State::Whole) {
            let _ = match old_mark {
                Some(Ok(Some(old))) => write(&mark_of(target), &old),
                Some(Ok(None)) => std::fs::remove_file(mark_of(target)),
                Some(Err(_)) | None => Ok(()),
            };
        }
    }
    copied.map_err(|failure| {
        let folders = [
            target.parent().map(Path::to_path_buf),
            Some(std::env::temp_dir()),
        ];
        failure.explain(target, |old| {
            folders
                .iter()
                .flatten()
                .find_map(|folder| keep(folder, old))
        })
    })
}

/// Stage a new copy beside the destination, then publish it without replacing an existing file.
fn copy_new(source: &Path, target: &Path) -> io::Result<()> {
    // Follow dangling links as std::fs::copy would. The link itself is never replaced.
    let mut place = target.to_path_buf();
    for _ in 0..40 {
        match (std::fs::read_link(&place), place.parent()) {
            (Ok(link), Some(parent)) => place = parent.join(link),
            _ => break,
        }
    }

    let parent = place
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stage = tempfile::Builder::new()
        .prefix(".ragon-copy-")
        .tempdir_in(parent)?;
    let file = stage.path().join("copy");
    std::fs::copy(source, &file)?;
    match publish_new(&file, &place) {
        // macOS on exFAT or SMB, and some CIFS and FUSE mounts, cannot rename without replacing.
        #[cfg(not(windows))]
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => copy_into_new(&file, &place),
        result => result,
    }
}

/// Moves `staged` to `place`, or answers `AlreadyExists` when something is there.
#[cfg(not(windows))]
fn publish_new(staged: &Path, place: &Path) -> io::Result<()> {
    #[cfg(test)]
    if let Some(hook) = REFUSE_PUBLISH.with(|hook| hook.take()) {
        hook(staged);
        return Err(io::ErrorKind::Unsupported.into());
    }
    tempfile::TempPath::try_from_path(staged)?
        .persist_noclobber(place)
        .map_err(|failed| {
            // The staged file is still wanted; its folder goes away with it.
            let _ = failed.path.keep();
            failed.error
        })
}

/// As above. Not tempfile's way: it resets the attributes to "normal" before the move, and the
/// read-only, hidden and system ones that `CopyFileExW` carried over are lost.
#[cfg(windows)]
fn publish_new(staged: &Path, place: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    unsafe extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }
    // A canonical path is a `\\?\` one, which has no length limit.
    let wide = |path: &Path| -> Vec<u16> {
        let name = path.file_name().unwrap_or_default();
        let folder = path.parent().filter(|path| !path.as_os_str().is_empty());
        let folder = folder.unwrap_or_else(|| Path::new("."));
        let full = match folder.canonicalize() {
            Ok(folder) => folder.join(name),
            Err(_) => path.to_path_buf(),
        };
        full.as_os_str().encode_wide().chain(Some(0)).collect()
    };
    let (from, to) = (wide(staged), wide(place));
    // SAFETY: both names are NUL-terminated and live until the call returns.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// For where [`publish_new`] cannot work: the name is taken first, so that no other writer's file is
/// taken for a new one, and it goes again when the copy fails.
#[cfg(not(windows))]
fn copy_into_new(staged: &Path, place: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let reserved = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(place)?;
    #[cfg(test)]
    if let Some(hook) = AFTER_RESERVE.with(|hook| hook.take()) {
        hook(staged);
    }
    let copied = std::fs::copy(staged, place);
    if copied.is_err() {
        // Only the file made here goes: another writer may have renamed one of their own over it.
        let identity = |file: std::fs::Metadata| (file.dev(), file.ino());
        let made = reserved.metadata().map(identity);
        let there = std::fs::symlink_metadata(place).map(identity);
        if matches!((made, there), (Ok(made), Ok(there)) if made == there) {
            let _ = std::fs::remove_file(place);
        }
    }
    copied.map(|_| ())
}

/// Where Windows keeps the mark of a file from the internet. `CopyFileExW`, which `std::fs::copy`
/// calls, copies it too.
fn mark_of(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(":Zone.Identifier");
    PathBuf::from(name)
}

/// What a file system without streams answers when asked for a file's mark.
fn no_streams(error: &io::Error) -> bool {
    use io::ErrorKind::InvalidFilename;
    use io::ErrorKind::InvalidInput;
    use io::ErrorKind::Unsupported;
    matches!(error.kind(), InvalidFilename | InvalidInput | Unsupported)
}

/// The mark of the file at `path`; none too on a file system without streams.
fn read_mark(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match std::fs::read(mark_of(path)) {
        Ok(mark) => Ok(Some(mark)),
        Err(error) if error.kind() == io::ErrorKind::NotFound || no_streams(&error) => Ok(None),
        Err(error) => Err(error),
    }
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
    /// It is not; this is the text it had, unless it could not be read or was too long to keep.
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
    Err(put_back(
        file, length, grown, readable, old, over, MOST_KEPT, error,
    ))
}

/// As [`replace`], with the new text read from `source` piece by piece.
fn replace_from(
    file: &mut impl Content,
    length: u64,
    mut readable: bool,
    source: &mut (impl Read + Seek),
    most_kept: usize,
) -> Result<(), Failure> {
    let mut piece = vec![0; 64 * 1024];
    let mut old = Vec::new();
    let mut end = length;
    let mut over = 0;
    let written = (|| {
        // What goes behind the old text needs new space, so it goes first.
        source.seek(SeekFrom::Start(length))?;
        loop {
            let count = fill(source, &mut piece)?;
            if count == 0 {
                break;
            }
            let mut done = 0;
            let piece_written = write_at(file, end, &piece[..count], &mut done);
            end += done as u64;
            piece_written?;
        }
        source.seek(SeekFrom::Start(0))?;
        let mut at = 0;
        while at < length {
            let most =
                usize::try_from(length - at).map_or(piece.len(), |left| left.min(piece.len()));
            let count = fill(source, &mut piece[..most])?;
            if count == 0 {
                break;
            }
            readable = readable && old.len() + count <= most_kept;
            if readable {
                file.seek(SeekFrom::Start(at))?;
                let kept = old.len();
                old.resize(kept + count, 0);
                if let Err(error) = file.read_exact(&mut old[kept..]) {
                    old.truncate(kept);
                    return Err(error);
                }
            }
            let mut done = 0;
            let piece_written = write_at(file, at, &piece[..count], &mut done);
            over += done;
            piece_written?;
            at += count as u64;
        }
        file.set_length(if end > length { end } else { at })
    })();
    let Err(error) = written else {
        return Ok(());
    };
    let grown = end > length;
    Err(put_back(
        file, length, grown, readable, old, over, most_kept, error,
    ))
}

/// Reads until `into` is full or the text ends.
fn fill(source: &mut impl Read, into: &mut [u8]) -> io::Result<usize> {
    let mut count = 0;
    while count < into.len() {
        match source.read(&mut into[count..]) {
            Ok(0) => break,
            Ok(more) => count += more,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(count)
}

/// After a write that failed: the file gets its `length` and the first `over` bytes of `old` again.
/// `old` is the start of the old text, as far as it may be written over, when it is `readable`.
/// The rest of a text longer than `most_kept` is not read to save a copy of it.
#[allow(clippy::too_many_arguments)]
fn put_back(
    file: &mut impl Content,
    length: u64,
    grown: bool,
    readable: bool,
    mut old: Vec<u8>,
    over: usize,
    most_kept: usize,
    error: io::Error,
) -> Failure {
    let shortened = if grown {
        file.set_length(length)
    } else {
        Ok(())
    };
    if over == 0 && shortened.is_ok() {
        return Failure {
            error,
            state: State::Whole,
        };
    }
    let state = if !readable {
        State::Damaged(None)
    } else if shortened.is_ok() && write_at(file, 0, &old[..over], &mut 0).is_ok() {
        State::Whole
    } else {
        // Behind the part that was written over, the file still holds its own text.
        let known = old.len() as u64;
        let all = (known == length || length <= most_kept as u64)
            && file
                .seek(SeekFrom::Start(known))
                .and_then(|_| {
                    Read::by_ref(file)
                        .take(length - known)
                        .read_to_end(&mut old)
                })
                .is_ok()
            && old.len() as u64 == length;
        State::Damaged(all.then_some(old))
    };
    Failure { error, state }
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
            None => "the text it had could not be read or kept".to_string(),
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
thread_local! {
    static BEFORE_NEW_COPY: std::cell::Cell<Option<Box<dyn FnOnce()>>> = std::cell::Cell::new(None);
    /// Runs with the staged file; the publish step then answers as macOS does on exFAT or SMB.
    #[cfg(not(windows))]
    static REFUSE_PUBLISH: std::cell::Cell<Option<Box<dyn FnOnce(&Path)>>> = std::cell::Cell::new(None);
    /// Runs with the staged file, once the target's name is taken and before the copy into it.
    #[cfg(not(windows))]
    static AFTER_RESERVE: std::cell::Cell<Option<Box<dyn FnOnce(&Path)>>> = std::cell::Cell::new(None);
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
        assert!(message(false, |_| panic!("not read")).ends_with("could not be read or kept"));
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

    impl Disk {
        fn copy(&mut self, new: &str, most_kept: usize) -> Result<(), Failure> {
            let length = self.text.get_ref().len() as u64;
            replace_from(self, length, true, &mut io::Cursor::new(new), most_kept)
        }
    }

    #[test]
    fn a_copy_that_fails_at_any_byte_leaves_the_old_text() {
        for new in ["", "short", "just as long", "a text that is longer"] {
            for writes in 0..new.len() {
                let mut disk = Disk::new(OLD, writes, 1);
                let failure = disk.copy(new, MOST_KEPT).unwrap_err();
                assert_eq!(disk.text(), OLD, "{new:?} fails after {writes} bytes");
                assert!(matches!(failure.state, State::Whole));
            }
            let mut disk = Disk::new(OLD, usize::MAX, 0);
            assert!(disk.copy(new, MOST_KEPT).is_ok());
            assert_eq!(disk.text(), new);
        }
    }

    #[test]
    fn a_copy_over_more_than_is_kept_is_safe_from_a_full_disk_and_else_says_so() {
        let longer = "a text that is longer";
        for writes in 0..longer.len() - OLD.len() {
            let mut disk = Disk::new(OLD, writes, 9);
            assert!(matches!(
                disk.copy(longer, 4).unwrap_err().state,
                State::Whole
            ));
            assert_eq!(disk.text(), OLD);
        }
        let failure = Disk::new(OLD, 3, 1).copy("just as long", 4).unwrap_err();
        assert!(matches!(failure.state, State::Damaged(None)));
    }

    #[test]
    fn a_put_back_failure_keeps_no_more_than_the_limit() {
        // Writing over the start fails, and putting it back fails too.
        let mut disk = Disk::new(OLD, 3, 2);
        let failure = disk.copy("tiny", 4).unwrap_err();
        assert!(matches!(failure.state, State::Damaged(None)));
        // The rest of the old text, behind what was written, was not read.
        assert!(disk.text.position() < OLD.len() as u64);
    }

    #[test]
    fn a_long_file_is_copied_whole_over_a_shorter_and_a_longer_one_and_over_itself() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("source");
        let text: Vec<u8> = (0..200_000_u32).map(|n| (n % 251) as u8).collect();
        std::fs::write(&source, &text).unwrap();
        for length in [0, 70_000, 200_000, 300_000] {
            let target = folder.path().join("target");
            std::fs::write(&target, vec![b'x'; length]).unwrap();
            copy(&source, &target).unwrap();
            assert!(
                std::fs::read(&target).unwrap() == text,
                "over {length} bytes"
            );
        }
        copy(&source, &source).unwrap();
        assert!(std::fs::read(&source).unwrap() == text);
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_keeps_the_link_and_takes_the_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let [source, target, link] =
            ["source", "target", "link"].map(|name| folder.path().join(name));
        std::fs::write(&source, "new").unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o750)).unwrap();
        std::fs::write(&target, OLD).unwrap();
        std::os::unix::fs::symlink("target", &link).unwrap();
        copy(&source, &link).unwrap();
        assert!(link.is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o750
        );
    }

    #[test]
    fn a_failed_copy_leaves_a_file_it_did_not_create() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("source");
        let target = folder.path().join("target");
        std::fs::write(&source, "source").unwrap();
        let competing_writer = target.clone();
        let disappearing_source = source.clone();
        BEFORE_NEW_COPY.set(Some(Box::new(move || {
            std::fs::write(competing_writer, OLD).unwrap();
            std::fs::remove_file(disappearing_source).unwrap();
        })));

        assert_eq!(
            copy(&source, &target).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(std::fs::read_to_string(target).ok().as_deref(), Some(OLD));
    }

    #[cfg(not(windows))]
    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[cfg(not(windows))]
    #[test]
    fn a_new_copy_is_made_where_a_file_cannot_be_published_by_rename() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("source");
        let target = folder.path().join("target");
        std::fs::write(&source, "source").unwrap();
        let mut permissions = std::fs::metadata(&source).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&source, permissions.clone()).unwrap();
        REFUSE_PUBLISH.set(Some(Box::new(|_| {})));

        copy(&source, &target).unwrap();

        assert_eq!(std::fs::read_to_string(&target).unwrap(), "source");
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions(),
            permissions
        );
        assert_eq!(names(folder.path()), ["source", "target"]);
    }

    #[cfg(not(windows))]
    #[test]
    fn a_copy_that_fails_without_rename_leaves_no_file() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("source");
        let target = folder.path().join("target");
        std::fs::write(&source, "source").unwrap();
        // The staged file goes away, so the copy into the reserved target fails.
        REFUSE_PUBLISH.set(Some(Box::new(|staged| {
            std::fs::remove_file(staged).unwrap()
        })));

        assert_eq!(
            copy(&source, &target).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(names(folder.path()), ["source"]);
    }

    #[cfg(not(windows))]
    #[test]
    fn a_file_made_while_publishing_is_refused_is_copied_over_and_kept() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("source");
        let target = folder.path().join("target");
        std::fs::write(&source, "source").unwrap();
        let other = target.clone();
        REFUSE_PUBLISH.set(Some(Box::new(move |_| std::fs::write(other, OLD).unwrap())));

        copy(&source, &target).unwrap();

        assert_eq!(std::fs::read_to_string(&target).unwrap(), "source");
        assert_eq!(names(folder.path()), ["source", "target"]);
    }

    #[cfg(not(windows))]
    #[test]
    fn a_failed_copy_into_a_reserved_name_leaves_a_file_renamed_over_it() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("source");
        let target = folder.path().join("target");
        std::fs::write(&source, "source").unwrap();
        let theirs = folder.path().join("theirs");
        std::fs::write(&theirs, OLD).unwrap();
        let taken = target.clone();
        REFUSE_PUBLISH.set(Some(Box::new(|_| {})));
        AFTER_RESERVE.set(Some(Box::new(move |staged| {
            std::fs::rename(theirs, taken).unwrap();
            std::fs::remove_file(staged).unwrap();
        })));

        assert_eq!(
            copy(&source, &target).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(std::fs::read_to_string(&target).ok().as_deref(), Some(OLD));
    }

    #[cfg(windows)]
    #[test]
    fn a_new_copy_keeps_the_attributes_of_its_source() {
        use std::os::windows::fs::MetadataExt;
        const READONLY_HIDDEN_SYSTEM: u32 = 0x1 | 0x2 | 0x4;
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("source");
        let target = folder.path().join("target");
        std::fs::write(&source, "source").unwrap();
        let attrib = std::process::Command::new("attrib")
            .args(["+r", "+h", "+s"])
            .arg(&source)
            .status()
            .unwrap();
        assert!(attrib.success());

        copy(&source, &target).unwrap();

        let attributes = std::fs::metadata(&target).unwrap().file_attributes();
        assert_eq!(attributes & READONLY_HIDDEN_SYSTEM, READONLY_HIDDEN_SYSTEM);
    }

    const MARK: &str = "[ZoneTransfer]";

    /// A read-only file from the internet, an ordinary file to copy it over, and their marks.
    fn from_the_internet(folder: &Path) -> [PathBuf; 4] {
        let paths = [
            "source",
            "target",
            "source:Zone.Identifier",
            "target:Zone.Identifier",
        ]
        .map(|name| folder.join(name));
        std::fs::write(&paths[0], "new").unwrap();
        std::fs::write(&paths[2], MARK).unwrap();
        std::fs::write(&paths[1], OLD).unwrap();
        let mut permissions = std::fs::metadata(&paths[0]).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&paths[0], permissions).unwrap();
        paths
    }

    fn is_read_only(path: &Path) -> bool {
        std::fs::metadata(path).unwrap().permissions().readonly()
    }

    #[cfg(windows)]
    #[test]
    fn a_copy_takes_the_mark_of_a_file_from_the_internet() {
        let folder = tempfile::tempdir().unwrap();
        let [source, target] = ["source", "target"].map(|name| folder.path().join(name));
        std::fs::write(&source, "new").unwrap();
        std::fs::write(folder.path().join("source:Zone.Identifier"), MARK).unwrap();
        std::fs::write(&target, OLD).unwrap();
        copy(&source, &target).unwrap();
        let mark = std::fs::read_to_string(folder.path().join("target:Zone.Identifier")).unwrap();
        assert_eq!(mark, MARK);
    }

    #[test]
    fn a_copy_takes_the_mark_of_a_read_only_file_too() {
        let folder = tempfile::tempdir().unwrap();
        let [source, target, _, target_mark] = from_the_internet(folder.path());
        copy_with(&source, &target, true).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(&target_mark).unwrap(), MARK);
        assert!(is_read_only(&target));
    }

    #[test]
    fn a_copy_whose_mark_cannot_be_written_leaves_the_target_as_it_was() {
        let folder = tempfile::tempdir().unwrap();
        let [source, target, _, target_mark] = from_the_internet(folder.path());
        #[cfg(windows)]
        let held = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::write(&target_mark, "old mark").unwrap();
            // Nobody else may open the mark while this is open; the text of the file is free.
            let mut options = OpenOptions::new();
            options.read(true).share_mode(0).open(&target_mark).unwrap()
        };
        #[cfg(not(windows))]
        std::fs::create_dir(&target_mark).unwrap();

        assert!(copy_with(&source, &target, true).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), OLD);
        assert!(!is_read_only(&target));
        #[cfg(windows)]
        {
            drop(held);
            assert_eq!(std::fs::read_to_string(&target_mark).unwrap(), "old mark");
        }
    }

    /// Where the target's path leaves no room for a stream (`InvalidFilename`, raw error 123 on
    /// Windows as on FAT32 or exFAT), the copy goes on without the mark.
    #[test]
    fn a_copy_to_a_volume_without_streams_succeeds() {
        let folder = tempfile::tempdir().unwrap();
        let [source, _, _, _] = from_the_internet(folder.path());
        #[cfg(windows)]
        let target = {
            assert_eq!(
                io::Error::from_raw_os_error(123).kind(),
                io::ErrorKind::InvalidFilename
            );
            assert!(!no_streams(&io::Error::from_raw_os_error(5)));
            folder.path().join("target::$DATA")
        };
        #[cfg(not(windows))]
        let target = {
            let long = folder.path().join("t".repeat(250));
            std::fs::write(&long, OLD).unwrap();
            long
        };
        let refused = std::fs::metadata(mark_of(&target)).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidFilename);

        copy_with(&source, &target, true).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn a_copy_that_fails_after_the_mark_puts_the_old_mark_back() {
        for old_mark in [None, Some("old mark")] {
            let folder = tempfile::tempdir().unwrap();
            let [source, target, _, target_mark] = from_the_internet(folder.path());
            if let Some(old_mark) = old_mark {
                std::fs::write(&target_mark, old_mark).unwrap();
            }
            // A source that opens but cannot be read.
            #[cfg(windows)]
            let locked = File::open(&source).unwrap();
            #[cfg(windows)]
            locked.lock().unwrap();
            #[cfg(target_os = "linux")]
            {
                std::fs::remove_file(&source).unwrap();
                std::os::unix::fs::symlink("/proc/self/mem", &source).unwrap();
            }

            assert!(copy_with(&source, &target, true).is_err());
            assert_eq!(std::fs::read_to_string(&target).unwrap(), OLD);
            assert!(!is_read_only(&target));
            let mark = std::fs::read_to_string(&target_mark).ok();
            assert_eq!(mark.as_deref(), old_mark);
        }
    }
}
