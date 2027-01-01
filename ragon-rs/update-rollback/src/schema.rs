//! The tables of a SQLite database, read without SQLite.
//!
//! The file belongs to a user and this program is an administrator: SQLite would follow a link there and
//! leave files of its own beside it. So the few pages that hold the definitions are read here, through
//! [`os::open_foreign`]. What is committed but still in the write-ahead log counts: Forgejo leaves half of
//! its tables there, also after it stopped. Anything that does not fit is an error, never a guess.
//! The layout is that of <https://www.sqlite.org/fileformat2.html>.

use crate::files::at;
use crate::{Result, os};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// A store may be written while the question is asked. During the hold nobody does.
const TRIES: u32 = 20;
const BETWEEN: Duration = Duration::from_millis(100);
/// More than any store has; a damaged file must not keep a hold waiting.
const MOST_PAGES: u32 = 20_000;
const MOST_TEXT: usize = 1 << 20;
/// The log is read from its start to the end of its last change. SQLite begins it anew after about 4 MB.
const MOST_LOG: u64 = 1 << 30;

const DAMAGED: &str = "is no database that this version can read";

/// The definition of every table, index, trigger and view, by its name.
pub(crate) fn definitions(path: &Path) -> Result<BTreeMap<String, String>> {
    for _ in 0..TRIES {
        let before = State::of(path)?;
        if !before.open {
            let found = read(path);
            if State::of(path)? == before {
                return found;
            }
        }
        std::thread::sleep(BETWEEN);
    }
    Err(at(path, "is being changed, or a change of it was cut off"))
}

/// Tells these definitions from any others. How their lines are broken does not count.
pub(crate) fn fingerprint<'a>(
    definitions: impl IntoIterator<Item = (&'a String, &'a String)>,
) -> String {
    let mut hash = Sha256::new();
    for (name, text) in definitions {
        let words: Vec<_> = text.split_ascii_whitespace().collect();
        hash.update(format!("{name}\0{}\0", words.join(" ")));
    }
    let digest = hash.finalize();
    digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(suffix);
    name.into()
}

/// The file, if there is one.
fn open(path: &Path) -> Result<Option<File>> {
    match os::open_foreign(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(at(path, error)),
        Ok(file) if file.metadata().is_ok_and(|data| data.is_file()) => Ok(Some(file)),
        Ok(_) => Err(at(path, "is no plain file")),
    }
}

/// Size, time of the last change, and the first bytes of a file, if it is there.
type Look = Option<(u64, Option<SystemTime>, Vec<u8>)>;

/// What a writer changes, so that two looks tell whether one was at work between them.
#[derive(PartialEq)]
struct State {
    files: [Look; 2],
    /// A rollback journal that counts: the database holds half of a change.
    open: bool,
}

impl State {
    fn of(path: &Path) -> Result<Self> {
        let look = |path: &Path, size: u64| -> Result<Look> {
            let Some(file) = open(path)? else {
                return Ok(None);
            };
            let data = file.metadata().map_err(|error| at(path, error))?;
            let mut start = Vec::new();
            file.take(size)
                .read_to_end(&mut start)
                .map_err(|error| at(path, error))?;
            Ok(Some((data.len(), data.modified().ok(), start)))
        };
        let journal = look(&beside(path, "-journal"), 8)?;
        Ok(Self {
            files: [look(path, 100)?, look(&beside(path, "-wal"), 32)?],
            open: journal.is_some_and(|(_, _, start)| {
                start == [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7]
            }),
        })
    }
}

fn read(path: &Path) -> Result<BTreeMap<String, String>> {
    let broken = |error: io::Error| at(path, error);
    let mut file = open(path)?.ok_or_else(|| at(path, "is gone"))?;
    let mut header = Vec::new();
    (&mut file)
        .take(100)
        .read_to_end(&mut header)
        .map_err(broken)?;
    let log = match open(&beside(path, "-wal"))? {
        Some(log) => Log::read(log, MOST_LOG).map_err(broken)?,
        None => None,
    };
    if header.is_empty() && log.is_none() {
        return Ok(BTreeMap::new());
    }
    // A new database may be in its log alone.
    if let Some(log) = log.as_ref().filter(|log| log.pages.contains_key(&1)) {
        header = log.start.clone();
    }
    let pages = Pages::new(file, log, &header).ok_or_else(|| at(path, DAMAGED))?;
    pages.definitions().map_err(broken)
}

fn damaged() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, DAMAGED)
}

fn slice(bytes: &[u8], from: usize, size: usize) -> io::Result<&[u8]> {
    let end = from.checked_add(size).ok_or_else(damaged)?;
    bytes.get(from..end).ok_or_else(damaged)
}

/// A big-endian number of up to eight bytes.
fn number(bytes: &[u8], from: usize, size: usize) -> io::Result<u64> {
    let bytes = slice(bytes, from, size)?;
    Ok(bytes
        .iter()
        .fold(0, |all, byte| all << 8 | u64::from(*byte)))
}

fn short(bytes: &[u8], from: usize) -> io::Result<usize> {
    Ok(number(bytes, from, 2)? as usize)
}

fn word(bytes: &[u8], from: usize) -> io::Result<u32> {
    Ok(number(bytes, from, 4)? as u32)
}

/// SQLite's number of one to nine bytes, and where it ends.
fn varint(bytes: &[u8], mut from: usize) -> io::Result<(usize, usize)> {
    let mut all: u64 = 0;
    for count in 1..=9 {
        let byte = slice(bytes, from, 1)?[0];
        from += 1;
        if count == 9 {
            all = all << 8 | u64::from(byte);
            break;
        }
        all = all << 7 | u64::from(byte & 0x7f);
        if byte < 0x80 {
            break;
        }
    }
    Ok((usize::try_from(all).map_err(|_| damaged())?, from))
}

/// The committed part of a write-ahead log.
struct Log {
    file: File,
    size: usize,
    /// Where the newest content of a page starts.
    pages: BTreeMap<u32, u64>,
    /// The first bytes of page 1, if it is in the log.
    start: Vec<u8>,
}

impl Log {
    /// `None` if nothing in it counts, as SQLite sees it.
    /// More than `most` bytes that count are an error.
    fn read(file: File, most: u64) -> io::Result<Option<Self>> {
        let mut from = BufReader::new(file);
        let mut head = [0; 32];
        if !filled(&mut from, &mut head)? {
            return Ok(None);
        }
        let big = match word(&head, 0)? {
            0x377f_0682 => false,
            0x377f_0683 => true,
            _ => return Ok(None),
        };
        let mut sums = check([0, 0], &head[..24], big);
        if sums != [word(&head, 24)?, word(&head, 28)?] {
            return Ok(None);
        }
        let size = word(&head, 8)? as usize;
        if word(&head, 4)? != 3_007_000 || !page_size(size) {
            return Err(damaged());
        }
        let (mut pages, mut start) = (BTreeMap::new(), Vec::new());
        let (mut open, mut open_start) = (BTreeMap::new(), None);
        let (mut frame, mut page) = ([0; 24], vec![0; size]);
        let mut place = 32;
        while filled(&mut from, &mut frame)? && filled(&mut from, &mut page)? {
            sums = check(check(sums, &frame[..8], big), &page, big);
            // What an earlier use of the log left behind ends it.
            if frame[8..16] != head[16..24] || sums != [word(&frame, 16)?, word(&frame, 20)?] {
                break;
            }
            if place + 24 + size as u64 > most {
                return Err(io::Error::other("has a log that is too long to read"));
            }
            let name = word(&frame, 0)?;
            open.insert(name, place + 24);
            if name == 1 {
                open_start = Some(page[..100].to_vec());
            }
            // Only the last frame of a change has the size of the database.
            if word(&frame, 4)? != 0 {
                pages.append(&mut open);
                start = open_start.take().unwrap_or(start);
            }
            place += 24 + size as u64;
        }
        let file = from.into_inner();
        Ok((!pages.is_empty()).then_some(Self {
            file,
            size,
            pages,
            start,
        }))
    }
}

/// Whether the file had enough left.
fn filled(from: &mut impl Read, into: &mut [u8]) -> io::Result<bool> {
    match from.read_exact(into) {
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        done => done.map(|()| true),
    }
}

/// The running sums of a write-ahead log.
fn check([mut one, mut two]: [u32; 2], bytes: &[u8], big: bool) -> [u32; 2] {
    let value = |bytes: [u8; 4]| {
        if big {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        }
    };
    for pair in bytes.as_chunks::<4>().0.as_chunks::<2>().0 {
        one = one.wrapping_add(value(pair[0])).wrapping_add(two);
        two = two.wrapping_add(value(pair[1])).wrapping_add(one);
    }
    [one, two]
}

fn page_size(size: usize) -> bool {
    size.is_power_of_two() && (512..=65536).contains(&size)
}

struct Pages {
    file: File,
    log: Option<Log>,
    size: usize,
    /// Without the bytes at the end of each page that are not SQLite's.
    usable: usize,
    left: u32,
}

impl Pages {
    fn new(file: File, log: Option<Log>, header: &[u8]) -> Option<Self> {
        let size = match short(header, 16).ok()? {
            1 => 65536,
            size => size,
        };
        let usable = size.checked_sub(usize::from(*header.get(20)?))?;
        // 0 in a database that never had a table, 1 is UTF-8.
        let text = word(header, 56).ok()?;
        (header.starts_with(b"SQLite format 3\0")
            && page_size(size)
            && usable >= 480
            && text <= 1
            && log.as_ref().is_none_or(|log| log.size == size))
        .then_some(Self {
            file,
            log,
            size,
            usable,
            left: MOST_PAGES,
        })
    }

    fn page(&mut self, name: u32) -> io::Result<Vec<u8>> {
        self.left = self.left.checked_sub(1).ok_or_else(damaged)?;
        let place = u64::from(name.checked_sub(1).ok_or_else(damaged)?) * self.size as u64;
        let (file, place) = match &mut self.log {
            Some(log) if log.pages.contains_key(&name) => (&mut log.file, log.pages[&name]),
            _ => (&mut self.file, place),
        };
        file.seek(SeekFrom::Start(place))?;
        let mut page = vec![0; self.size];
        if !filled(file, &mut page)? {
            return Err(damaged());
        }
        Ok(page)
    }

    /// The rows of `sqlite_schema`, the table whose first page is page 1.
    fn definitions(mut self) -> io::Result<BTreeMap<String, String>> {
        let mut found = BTreeMap::new();
        let mut waiting = vec![1];
        while let Some(name) = waiting.pop() {
            let page = self.page(name)?;
            let start = if name == 1 { 100 } else { 0 };
            let cells = short(&page, start + 3)?;
            let leaf = match slice(&page, start, 1)?[0] {
                13 => true,
                5 => false,
                _ => return Err(damaged()),
            };
            if !leaf {
                waiting.push(word(&page, start + 8)?);
            }
            let list = start + if leaf { 8 } else { 12 };
            for cell in 0..cells {
                let place = short(&page, list + 2 * cell)?;
                if !leaf {
                    waiting.push(word(&page, place)?);
                } else if let Some((name, text)) = row(&self.payload(&page, place)?)? {
                    found.insert(name, text);
                }
            }
        }
        Ok(found)
    }

    /// The content of one row, which goes on in pages of its own if it is long.
    fn payload(&mut self, page: &[u8], place: usize) -> io::Result<Vec<u8>> {
        let (size, place) = varint(page, place)?;
        let (_, place) = varint(page, place)?;
        if size > MOST_TEXT {
            return Err(damaged());
        }
        let most = self.usable - 35;
        if size <= most {
            return slice(page, place, size).map(<[u8]>::to_vec);
        }
        let least = (self.usable - 12) * 32 / 255 - 23;
        let here = least + (size - least) % (self.usable - 4);
        let here = if here <= most { here } else { least };
        let mut all = slice(page, place, here)?.to_vec();
        let mut next = word(page, place + here)?;
        while all.len() < size {
            let page = self.page(next)?;
            next = word(&page, 0)?;
            all.extend(slice(&page, 4, (size - all.len()).min(self.usable - 4))?);
        }
        Ok(all)
    }
}

/// Name and text of a row: type, name, table, first page, text. SQLite's own have no text or its name.
fn row(bytes: &[u8]) -> io::Result<Option<(String, String)>> {
    let (mut place, mut kind) = varint(bytes, 0)?;
    let mut columns = Vec::new();
    for _ in 0..5 {
        let (code, next) = varint(bytes, kind)?;
        kind = next;
        let size = match code {
            0 | 8 | 9 => 0,
            1..=4 => code,
            5 => 6,
            6 | 7 => 8,
            10 | 11 => return Err(damaged()),
            _ => (code - 12) / 2,
        };
        columns.push((code, slice(bytes, place, size)?));
        place += size;
    }
    let text = |(code, bytes): (usize, &[u8])| {
        let text = std::str::from_utf8(bytes)
            .ok()
            .filter(|_| code >= 13 && code % 2 == 1);
        text.map(str::to_owned).ok_or_else(damaged)
    };
    let name = text(columns[1])?;
    if columns[4].0 == 0 || name.starts_with("sqlite_") {
        return Ok(None);
    }
    Ok(Some((name, text(columns[4])?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_that_is_too_long_is_an_error_and_what_an_earlier_use_left_does_not_count() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("store.db");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE one (id); CREATE TABLE two (id)")
            .unwrap();
        let wal = beside(&path, "-wal");
        let read = |most| Log::read(File::open(&wal).unwrap(), most);
        let long = std::fs::metadata(&wal).unwrap().len();
        assert!(read(long).unwrap().is_some());
        let why = read(long - 1).err().unwrap().to_string();
        assert!(why.contains("too long"), "{why}");
        // The file keeps its length when SQLite begins it anew.
        db.execute_batch("PRAGMA wal_checkpoint(RESTART); CREATE TABLE three (id)")
            .unwrap();
        assert_eq!(std::fs::metadata(&wal).unwrap().len(), long);
        assert!(read(long - 1).unwrap().is_some());
    }
}
