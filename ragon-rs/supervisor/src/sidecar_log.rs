//! A sidecar's log (owner answer Q81; interface page I2): the supervisor reads the sidecar's
//! stdout and stderr and writes each line, stamped in UTC, to `ProgramData\Ragon\logs\<id>.log`.
//! The file is rotated at [`FILE_CAP`] or at the first line of a new UTC day, to
//! `<id>.<YYYYMMDD-HHMMSS>.log`; rotated files older than [`KEEP_DAYS`] days, and the oldest beyond
//! [`TOTAL_CAP`] per sidecar, are deleted. Nothing is sent anywhere. While `[features] telemetry`
//! is on when the log is made, a line holds the size of the sidecar's line instead of its text
//! (specs/DREAMFERENCE_OBSERVABILITY.md O4). The engine's `engine.log` is kept by this log too
//! while telemetry is on (src/process.rs).
//!
//! The rule takes the clock as an argument (seconds since the Unix epoch), so its tests run on
//! every platform without waiting a day.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::core::utc_timestamp;

/// The current file is rotated at this size.
pub const FILE_CAP: u64 = 10 << 20;
/// All of one sidecar's files together stay under this: the oldest rotated ones go first.
pub const TOTAL_CAP: u64 = 50 << 20;
/// Rotated files are kept this many days.
pub const KEEP_DAYS: u64 = 7;
/// A line longer than this is cut (a sidecar printing a binary blob does not fill the disk at once).
pub const LINE_CAP: usize = 16 << 10;

/// One sidecar's log.
pub struct Log {
    dir: PathBuf,
    id: String,
    file: Option<File>,
    size: u64,
    day: u64,
    file_cap: u64,
    total_cap: u64,
    content_free: bool,
}

/// A log the two reader threads (stdout, stderr) share.
pub type Shared = Arc<Mutex<Log>>;

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// `YYYYMMDD-HHMMSS` of a time.
fn stamp(unix: u64) -> String {
    utc_timestamp(unix).replace(['-', ':'], "").replace('T', "-").trim_end_matches('Z').to_string()
}

impl Log {
    pub fn new(dir: &Path, id: &str) -> Log {
        Log { dir: dir.to_path_buf(), id: id.to_string(), file: None, size: 0, day: 0, file_cap: FILE_CAP, total_cap: TOTAL_CAP, content_free: false }
    }

    /// Keeps the size of each line instead of its text.
    pub fn without_content(mut self, content_free: bool) -> Log {
        self.content_free = content_free;
        self
    }

    /// The caps, smaller in the tests.
    pub fn with_caps(mut self, file_cap: u64, total_cap: u64) -> Log {
        self.file_cap = file_cap;
        self.total_cap = total_cap;
        self
    }

    pub fn path(&self) -> PathBuf {
        self.dir.join(format!("{}.log", self.id))
    }

    /// Writes one line at `unix`, rotating and pruning first when due.
    pub fn line_at(&mut self, text: &[u8], unix: u64) -> io::Result<()> {
        let text = &text[..text.len().min(LINE_CAP)];
        let text = if self.content_free { format!("child output bytes={}", text.trim_ascii_end().len()).into() } else { String::from_utf8_lossy(text) };
        let line = format!("{} {}\n", utc_timestamp(unix), text.trim_end_matches(['\r', '\n']));
        if self.file.is_none() {
            std::fs::create_dir_all(&self.dir)?;
            let path = self.path();
            let meta = std::fs::metadata(&path).ok();
            self.size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            // A file left from before starts its day at its last change.
            self.day = meta
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() / 86_400)
                .unwrap_or(unix / 86_400);
            self.file = Some(OpenOptions::new().create(true).append(true).open(&path)?);
        }
        if self.size > 0 && (self.size + line.len() as u64 > self.file_cap || unix / 86_400 != self.day) {
            self.rotate(unix)?;
        }
        self.day = unix / 86_400;
        let file = self.file.as_mut().ok_or_else(|| io::Error::other("log not open"))?;
        file.write_all(line.as_bytes())?;
        self.size += line.len() as u64;
        Ok(())
    }

    /// Writes one line now.
    pub fn line(&mut self, text: &[u8]) -> io::Result<()> {
        self.line_at(text, now_unix())
    }

    fn rotate(&mut self, unix: u64) -> io::Result<()> {
        // Closed first: Windows renames no open file.
        self.file = None;
        let mut target = self.dir.join(format!("{}.{}.log", self.id, stamp(unix)));
        let mut n = 1;
        while target.exists() {
            target = self.dir.join(format!("{}.{}-{n}.log", self.id, stamp(unix)));
            n += 1;
        }
        std::fs::rename(self.path(), &target)?;
        self.prune(unix);
        self.size = 0;
        self.file = Some(OpenOptions::new().create(true).append(true).open(self.path())?);
        Ok(())
    }

    /// Deletes rotated files older than [`KEEP_DAYS`], then the oldest while the total is over the cap.
    pub fn prune(&self, unix: u64) {
        let prefix = format!("{}.", self.id);
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return };
        let mut rotated: Vec<(String, PathBuf, u64)> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_string();
                let rest = name.strip_prefix(&prefix)?.strip_suffix(".log")?;
                // `<YYYYMMDD-HHMMSS>[-n]` only: another sidecar's id with a dot is not ours.
                (rest.len() >= 15 && rest.as_bytes()[..8].iter().all(u8::is_ascii_digit)).then_some(())?;
                Some((rest.to_string(), e.path(), e.metadata().ok()?.len()))
            })
            .collect();
        rotated.sort();
        let oldest_kept = stamp(unix.saturating_sub(KEEP_DAYS * 86_400));
        let current = std::fs::metadata(self.path()).map(|m| m.len()).unwrap_or(0);
        let mut total: u64 = current + rotated.iter().map(|(_, _, len)| len).sum::<u64>();
        for (when, path, len) in rotated {
            if (when < oldest_kept || total > self.total_cap) && std::fs::remove_file(&path).is_ok() {
                total -= len;
            }
        }
    }
}

/// Reads one line (through its `\n`) into `buf`, keeping at most `cap` bytes of it and draining
/// the rest, so a line with no end does not grow the supervisor's memory. Returns the bytes taken
/// from the reader, 0 at its end.
pub fn read_line_capped<R: BufRead>(reader: &mut R, buf: &mut Vec<u8>, cap: usize) -> io::Result<usize> {
    let mut taken = 0;
    loop {
        let chunk = match reader.fill_buf() {
            Ok(chunk) => chunk,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if chunk.is_empty() {
            return Ok(taken);
        }
        let (part, done) = match chunk.iter().position(|&b| b == b'\n') {
            Some(i) => (&chunk[..=i], true),
            None => (chunk, false),
        };
        let room = cap.saturating_sub(buf.len());
        buf.extend_from_slice(&part[..part.len().min(room)]);
        let n = part.len();
        reader.consume(n);
        taken += n;
        if done {
            return Ok(taken);
        }
    }
}

/// Copies a pipe into the log, line by line, until the pipe closes (the process ended).
pub fn pump<R: Read + Send + 'static>(pipe: R, log: Shared) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(pipe);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match read_line_capped(&mut reader, &mut buf, LINE_CAP) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if let Ok(mut log) = log.lock() {
                        let _ = log.line(&buf);
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400;
    // 2025-12-15T10:00:00Z
    const T: u64 = 1_765_792_800;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sidecar-log-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn files(d: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn an_endless_line_is_kept_to_its_cap_and_the_next_line_still_comes() {
        let mut long = vec![b'x'; 100_000];
        long.extend_from_slice(b"\nnext\n");
        let mut reader = std::io::BufReader::with_capacity(1024, &long[..]);
        let mut buf = Vec::new();
        assert_eq!(read_line_capped(&mut reader, &mut buf, 64).unwrap(), 100_001);
        assert_eq!(buf, vec![b'x'; 64]);
        buf.clear();
        assert_eq!(read_line_capped(&mut reader, &mut buf, 64).unwrap(), 5);
        assert_eq!(buf, b"next\n");
        buf.clear();
        assert_eq!(read_line_capped(&mut reader, &mut buf, 64).unwrap(), 0);
    }

    /// Tracker #181: the sidecar's own words are in no file while telemetry is on, rotated or not.
    #[test]
    fn without_content_a_line_is_its_size() {
        let printed = b"O-A1 synthetic code maple\r\nsequoia\n";
        for content_free in [true, false] {
            let d = dir(if content_free { "sizes" } else { "text" });
            let log = Log::new(&d, "voice").with_caps(1, 1 << 20).without_content(content_free);
            let log: Shared = Arc::new(Mutex::new(log));
            pump(&printed[..], log).join().unwrap();
            let names = files(&d);
            assert_eq!(names.len(), 2, "{names:?}");
            let kept: String = names.iter().map(|name| std::fs::read_to_string(d.join(name)).unwrap()).collect();
            for word in ["maple", "sequoia"] {
                assert_eq!(kept.contains(word), !content_free, "{kept}");
            }
            assert_eq!(kept.contains(" child output bytes=25\n") && kept.contains(" child output bytes=7\n"), content_free, "{kept}");
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn lines_are_stamped_and_a_full_file_is_rotated() {
        let d = dir("cap");
        let mut log = Log::new(&d, "voice").with_caps(100, 1 << 20);
        log.line_at(b"first\r\n", T).unwrap();
        assert_eq!(std::fs::read_to_string(log.path()).unwrap(), "2025-12-15T10:00:00Z first\n");
        for i in 0..5 {
            log.line_at(format!("line {i} padding padding").as_bytes(), T + 1).unwrap();
        }
        let names = files(&d);
        assert!(names.contains(&"voice.log".to_string()));
        assert!(names.iter().any(|n| n.starts_with("voice.20251215-100001")), "{names:?}");
        assert!(std::fs::metadata(log.path()).unwrap().len() <= 100);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_new_day_rotates_and_files_older_than_seven_days_go() {
        let d = dir("days");
        let mut log = Log::new(&d, "search");
        for day in 0..10 {
            log.line_at(b"hello", T + day * DAY).unwrap();
        }
        // Named for the moment of rotation: the last 7 days' rotations, both ends kept.
        let rotated: Vec<String> = files(&d).into_iter().filter(|n| n != "search.log").collect();
        assert_eq!(rotated.len(), 8, "{rotated:?}");
        assert!(rotated[0].starts_with("search.20251217-100000"), "{rotated:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_total_stays_under_its_cap_and_other_ids_are_not_touched() {
        let d = dir("total");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("search.extra.log"), b"not ours").unwrap();
        std::fs::write(d.join("forge.20251201-000000.log"), b"not ours").unwrap();
        let mut log = Log::new(&d, "search").with_caps(60, 200);
        for i in 0..40 {
            log.line_at(format!("{i:02} xxxxxxxxxxxxxxxxxxxx").as_bytes(), T + i).unwrap();
        }
        let ours: u64 = files(&d)
            .iter()
            .filter(|n| n.starts_with("search.") && n.as_str() != "search.extra.log")
            .map(|n| std::fs::metadata(d.join(n)).unwrap().len())
            .sum();
        assert!(ours <= 200 + 60, "{ours}");
        assert!(d.join("search.extra.log").exists() && d.join("forge.20251201-000000.log").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_pipe_is_copied_line_by_line_until_it_closes() {
        let d = dir("pump");
        let log: Shared = Arc::new(Mutex::new(Log::new(&d, "web")));
        pump(io::Cursor::new(b"one\ntwo\nthree".to_vec()), log.clone()).join().unwrap();
        let text = std::fs::read_to_string(d.join("web.log")).unwrap();
        let lines: Vec<&str> = text.lines().map(|l| l.split_once(' ').unwrap().1).collect();
        assert_eq!(lines, ["one", "two", "three"]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
