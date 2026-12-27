//! The writer's store: closed segments of JSON lines under `traces/` and the counters Admin shows.
//! Its rules are those of `dreamference/config/trace_storage_budget.py`: room is made before a
//! write, expired segments go first, then the oldest; what does not fit is dropped, not the old limit.

use super::context::is_producer_id;
use super::{CONNECTIONS_MAX, Drops, RECORD_MAX_BYTES, reason};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Records written and dropped, by reason, since the store was made.
pub const COUNTERS_FILE: &str = "counters.json";
/// The producers whose reports the store remembers, the last ones heard. Ones that lost nothing are
/// not among them; one that is forgotten and still runs is counted again on its next connection.
const REPORTS_MAX: usize = 4 * CONNECTIONS_MAX;
const TRACES: &str = "traces";
/// How often the diagnostics directory is measured again: others write there too.
const MEASURE_MS: u64 = 60_000;

/// The storage limits (§3 Storage budgets).
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The diagnostics directory as a whole, this store included.
    pub diagnostics_bytes: u64,
    pub trace_bytes: u64,
    pub max_age: Duration,
    /// A segment is closed at this size, or when its first record is `segment_age` old.
    pub segment_bytes: u64,
    pub segment_age: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            diagnostics_bytes: 256 * 1024 * 1024,
            trace_bytes: 64 * 1024 * 1024,
            max_age: Duration::from_secs(14 * 86_400),
            segment_bytes: 4 * 1024 * 1024,
            segment_age: Duration::from_secs(86_400),
        }
    }
}

/// `traces/<first record's time>-<number>.jsonl`; the time is the writer's clock at recording.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Segment {
    first_ms: u64,
    number: u64,
    bytes: u64,
}

impl Segment {
    fn read(entry: &fs::DirEntry) -> Option<Segment> {
        let name = entry.file_name().into_string().ok()?;
        let (first, number) = name.strip_suffix(".jsonl")?.split_once('-')?;
        Some(Segment {
            first_ms: first.parse().ok()?,
            number: number.parse().ok()?,
            bytes: entry.metadata().ok().filter(fs::Metadata::is_file)?.len(),
        })
    }

    fn path(&self, dir: &Path) -> PathBuf {
        let name = format!("{:013}-{:06}.jsonl", self.first_ms, self.number);
        dir.join(TRACES).join(name)
    }
}

pub struct Store {
    dir: PathBuf,
    limits: Limits,
    /// Oldest first.
    closed: Vec<Segment>,
    open: Option<(File, Segment)>,
    /// The diagnostics directory without this store's segments, when last measured.
    others: u64,
    measured_ms: Option<u64>,
    pub written: u64,
    pub dropped: Drops,
    /// What each producer had dropped when it last reported, and is part of `dropped`; oldest report
    /// first. Saved in the same step as `dropped`, so a report is counted once over a restart too.
    reported: Vec<(String, Drops)>,
}

impl Store {
    /// Opens the store in `dir`, which exists; segments of an earlier writer are closed ones. Each step
    /// may wait for the disk, so `wanted` is asked before the next one; `None` once it says no.
    pub fn open(
        dir: &Path,
        limits: Limits,
        now_ms: u64,
        wanted: &dyn Fn() -> bool,
    ) -> io::Result<Option<Store>> {
        let traces = dir.join(TRACES);
        match fs::create_dir(&traces) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
            _ if !wanted() => return Ok(None),
            _ => {}
        }
        let Some(closed) = list(&traces, wanted)? else {
            return Ok(None);
        };
        let Some(saved) = read_saved(&dir.join(COUNTERS_FILE), wanted) else {
            return Ok(None);
        };
        let (written, dropped) = counts(&saved);
        let mut store = Store {
            dir: dir.to_path_buf(),
            limits,
            closed,
            open: None,
            others: 0,
            measured_ms: None,
            written,
            dropped,
            reported: reports(&saved),
        };
        let before = store.dropped.clone();
        store.expire_while(now_ms, wanted);
        if store.dropped != before {
            // At once, whatever the switch says: the records are gone, and a start that ends early
            // saves nothing later. One that goes on serves without it, as with any save that fails.
            let _ = store.save_counters();
        }
        Ok(wanted().then_some(store))
    }

    pub fn count(&mut self, reason: &'static str, n: u64) {
        let count = self.dropped.entry(reason).or_default();
        *count = count.saturating_add(n);
    }

    /// What of a producer's `totals` was not reported before; it is from now on.
    pub fn new_drops(&mut self, producer: String, totals: Drops) -> Drops {
        let at = self.reported.iter().position(|(id, _)| *id == producer);
        let mut before = at.map_or_else(Drops::new, |at| self.reported.remove(at).1);
        let mut new = Drops::new();
        for (reason, total) in totals {
            let seen = before.entry(reason).or_default();
            if total > *seen {
                new.insert(reason, total - *seen);
                *seen = total;
            }
        }
        self.reported.push((producer, before));
        if self.reported.len() > REPORTS_MAX {
            self.reported.remove(0);
        }
        new
    }

    /// Writes one line, or counts why it was dropped.
    pub fn append(&mut self, line: &str, now_ms: u64) {
        let needed = line.len() as u64 + 1;
        // The JSON came in a frame, whose 4 bytes of length count too.
        if line.len() + 4 > RECORD_MAX_BYTES {
            return self.count(reason::TOO_LARGE, 1);
        }
        self.close_full(needed, now_ms);
        if let Err(reason) = self.reserve(needed, now_ms) {
            return self.count(reason, 1);
        }
        match self.write(line, needed, now_ms) {
            Ok(()) => self.written += 1,
            Err(_) => {
                // Part of the line may be there: nothing more goes into this segment.
                self.close();
                self.count(reason::STORAGE_ERROR, 1);
            }
        }
    }

    fn write(&mut self, line: &str, needed: u64, now_ms: u64) -> io::Result<()> {
        if self.open.is_none() {
            let last = self.closed.iter().map(|s| s.number).max().unwrap_or(0);
            let segment = Segment {
                first_ms: now_ms,
                number: last + 1,
                bytes: 0,
            };
            let mut options = OpenOptions::new();
            options.create_new(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            self.open = Some((options.open(segment.path(&self.dir))?, segment));
        }
        let Some((file, segment)) = &mut self.open else {
            return Err(io::Error::other("no segment"));
        };
        file.write_all(format!("{line}\n").as_bytes())?;
        segment.bytes += needed;
        Ok(())
    }

    /// Closes the open segment, at the size it has on disk.
    fn close(&mut self) {
        if let Some((file, mut segment)) = self.open.take() {
            segment.bytes = file.metadata().map_or(segment.bytes, |m| m.len());
            self.closed.push(segment);
            self.closed.sort();
        }
    }

    fn close_full(&mut self, needed: u64, now_ms: u64) {
        let full = self.open.as_ref().is_some_and(|(_, s)| {
            let age = Duration::from_millis(now_ms.saturating_sub(s.first_ms));
            s.bytes + needed > self.limits.segment_bytes || age >= self.limits.segment_age
        });
        if full {
            self.close();
        }
    }

    fn trace_bytes(&self) -> u64 {
        let open = self.open.as_ref().map_or(0, |(_, s)| s.bytes);
        open + self.closed.iter().map(|s| s.bytes).sum::<u64>()
    }

    /// Makes room for `needed` bytes under both limits, or says why it cannot.
    fn reserve(&mut self, needed: u64, now_ms: u64) -> Result<(), &'static str> {
        let due = self
            .measured_ms
            .is_none_or(|at| now_ms.saturating_sub(at) >= MEASURE_MS || now_ms < at);
        if due {
            self.measured_ms = Some(now_ms);
            // `dir` is a folder of the diagnostics directory; its parent is measured with it.
            let all = size_of_tree(self.dir.parent().unwrap_or(&self.dir));
            self.others = all.saturating_sub(self.trace_bytes());
        }
        if !self.expire(now_ms) {
            return Err(reason::STORAGE_ERROR);
        }
        loop {
            let traces = self.trace_bytes() + needed;
            if traces <= self.limits.trace_bytes
                && self.others + traces <= self.limits.diagnostics_bytes
            {
                return Ok(());
            }
            if self.closed.is_empty() {
                return Err(reason::STORAGE_FULL);
            }
            if !self.remove_oldest(reason::EVICTED) {
                return Err(reason::STORAGE_ERROR);
            }
        }
    }

    /// Removes the closed segments whose first record is past its time; `false` when one stays.
    pub fn expire(&mut self, now_ms: u64) -> bool {
        self.expire_while(now_ms, &|| true)
    }

    /// As [`Store::expire`], and `false` too when `wanted` said no before the last one.
    fn expire_while(&mut self, now_ms: u64, wanted: &dyn Fn() -> bool) -> bool {
        self.close_full(0, now_ms);
        let age = u64::try_from(self.limits.max_age.as_millis()).unwrap_or(u64::MAX);
        let cutoff = now_ms.saturating_sub(age);
        while self.closed.first().is_some_and(|s| s.first_ms <= cutoff) {
            if !wanted() || !self.remove_oldest(reason::EXPIRED) {
                return false;
            }
        }
        true
    }

    fn remove_oldest(&mut self, reason: &'static str) -> bool {
        let path = self.closed[0].path(&self.dir);
        let records = fs::read(&path).map_or(0, |b| b.iter().filter(|b| **b == b'\n').count());
        match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return false,
            _ => {}
        }
        self.closed.remove(0);
        self.count(reason, records as u64);
        true
    }

    /// Replaces the counters file in one step.
    pub fn save_counters(&self) -> io::Result<()> {
        let text = serde_json::json!({
            "schema_version": 1,
            "written": self.written,
            "dropped": self.dropped,
            "reported": self.reported,
        });
        let path = self.dir.join(COUNTERS_FILE);
        let new = path.with_extension("json.new");
        fs::write(&new, format!("{text}\n"))?;
        fs::rename(&new, &path)
    }
}

/// The segments in `traces`, oldest first; `None` once `wanted`, asked after each step, says no.
fn list(traces: &Path, wanted: &dyn Fn() -> bool) -> io::Result<Option<Vec<Segment>>> {
    let mut entries = fs::read_dir(traces)?;
    let mut found = Vec::new();
    while wanted() {
        let Some(entry) = entries.next() else {
            found.sort();
            return Ok(Some(found));
        };
        if !wanted() {
            break;
        }
        found.extend(entry.ok().as_ref().and_then(Segment::read));
    }
    Ok(None)
}

/// The segments of the store in `dir` for a reader: the time of the first record in milliseconds
/// and the file, oldest first. None when there is no store.
pub(super) fn segments(dir: &Path) -> Vec<(u64, PathBuf)> {
    let found = list(&dir.join(TRACES), &|| true).ok().flatten();
    let found = found.unwrap_or_default();
    found.iter().map(|s| (s.first_ms, s.path(dir))).collect()
}

/// The counters file, null when there is none that can be read; `None` when `wanted` says no after a step.
fn read_saved(path: &Path, wanted: &dyn Fn() -> bool) -> Option<serde_json::Value> {
    let file = File::open(path);
    if !wanted() {
        return None;
    }
    let mut text = Vec::new();
    let read = file.and_then(|mut file| file.read_to_end(&mut text));
    let saved = read.ok().and_then(|_| serde_json::from_slice(&text).ok());
    wanted().then(|| saved.unwrap_or_default())
}

fn counts(saved: &serde_json::Value) -> (u64, Drops) {
    let count = |reason: &'static str| Some((reason, saved["dropped"][reason].as_u64()?));
    (
        saved["written"].as_u64().unwrap_or(0),
        reason::ALL.into_iter().filter_map(count).collect(),
    )
}

pub(super) fn read_counters(path: &Path) -> (u64, Drops) {
    counts(&read_saved(path, &|| true).unwrap_or_default())
}

fn reports(saved: &serde_json::Value) -> Vec<(String, Drops)> {
    let one = |entry: &serde_json::Value| {
        let id = entry[0].as_str().filter(|id| is_producer_id(id))?;
        let count = |reason: &'static str| Some((reason, entry[1][reason].as_u64()?));
        let drops = reason::PRODUCER.into_iter().filter_map(count).collect();
        Some((id.to_owned(), drops))
    };
    let entries = saved["reported"].as_array().into_iter().flatten();
    entries.filter_map(one).collect()
}

/// The bytes of the files below `dir`; links are not followed.
fn size_of_tree(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(m) if m.is_dir() => size_of_tree(&entry.path()),
            Ok(m) if m.is_file() => m.len(),
            _ => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY_MS: u64 = 86_400_000;

    fn open(dir: &Path, limits: Limits, now_ms: u64) -> Store {
        Store::open(dir, limits, now_ms, &|| true).unwrap().unwrap()
    }

    fn line(n: usize) -> String {
        format!("{n:099}")
    }

    fn small(trace_bytes: u64, diagnostics_bytes: u64) -> Limits {
        Limits {
            diagnostics_bytes,
            trace_bytes,
            segment_bytes: 200,
            ..Limits::default()
        }
    }

    fn lines(dir: &Path) -> Vec<String> {
        let mut files: Vec<_> = fs::read_dir(dir.join(TRACES))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        files.sort();
        files
            .iter()
            .flat_map(|f| {
                let text = fs::read_to_string(f).unwrap();
                text.lines().map(str::to_string).collect::<Vec<_>>()
            })
            .collect()
    }

    fn store_dir() -> (tempfile::TempDir, PathBuf) {
        let logs = tempfile::tempdir().unwrap();
        let dir = logs.path().join("telemetry");
        fs::create_dir(&dir).unwrap();
        (logs, dir)
    }

    #[test]
    fn the_oldest_segments_make_room_and_are_counted() {
        let (_logs, dir) = store_dir();
        let mut store = open(&dir, small(500, 10_000), DAY_MS);
        for n in 0..9 {
            store.append(&line(n), DAY_MS + n as u64);
            assert!(store.trace_bytes() <= 500);
        }
        assert_eq!(lines(&dir), (4..9).map(line).collect::<Vec<_>>());
        assert_eq!(store.dropped, Drops::from([(reason::EVICTED, 4)]));
        assert_eq!(store.written, 9);
    }

    #[test]
    fn other_diagnostics_leave_less_room_and_a_full_directory_drops_the_new_record() {
        let (logs, dir) = store_dir();
        fs::write(logs.path().join("gate.log"), [b'x'; 950]).unwrap();
        let mut store = open(&dir, small(500, 1_000), DAY_MS);
        store.append(&line(1), DAY_MS);
        assert_eq!(store.dropped, Drops::from([(reason::STORAGE_FULL, 1)]));
        assert!(lines(&dir).is_empty());
        fs::remove_file(logs.path().join("gate.log")).unwrap();
        store.append(&line(2), DAY_MS + MEASURE_MS);
        assert_eq!(lines(&dir), [line(2)]);
    }

    #[test]
    fn a_record_expires_after_fourteen_days_at_a_restart_and_in_a_running_writer() {
        let (_logs, dir) = store_dir();
        let mut store = open(&dir, Limits::default(), DAY_MS);
        store.append(&line(1), DAY_MS);
        store.save_counters().unwrap();
        drop(store);
        let mut store = open(&dir, Limits::default(), 15 * DAY_MS - 1);
        assert_eq!(lines(&dir), [line(1)]);
        assert!(store.expire(15 * DAY_MS));
        assert!(lines(&dir).is_empty());
        assert_eq!((store.written, store.dropped[reason::EXPIRED]), (1, 1));

        store.append(&line(2), 15 * DAY_MS);
        drop(store);
        let store = open(&dir, Limits::default(), 29 * DAY_MS);
        assert!(lines(&dir).is_empty());
        assert_eq!(store.dropped[reason::EXPIRED], 1);
    }

    #[test]
    fn a_store_that_cannot_be_written_counts_and_works_again_later() {
        let (_logs, dir) = store_dir();
        let mut store = open(&dir, Limits::default(), DAY_MS);
        fs::remove_dir(dir.join(TRACES)).unwrap();
        store.append(&line(1), DAY_MS);
        assert_eq!(store.dropped, Drops::from([(reason::STORAGE_ERROR, 1)]));
        fs::create_dir(dir.join(TRACES)).unwrap();
        store.append(&line(2), DAY_MS);
        assert_eq!(lines(&dir), [line(2)]);
    }

    #[test]
    fn a_producers_totals_are_counted_once_also_over_a_restart_and_for_a_bounded_number() {
        let home = tempfile::tempdir().unwrap();
        let open = || open(home.path(), Limits::default(), DAY_MS);
        let id = |n: usize| format!("{n:016x}");
        let full = |n: u64| Drops::from([(reason::QUEUE_FULL, n)]);
        let mut store = open();
        assert_eq!(store.new_drops(id(1), full(3)), full(3));
        assert_eq!(store.new_drops(id(1), full(3)), Drops::new());
        assert_eq!(store.new_drops(id(2), full(3)), full(3));
        store.save_counters().unwrap();
        let mut store = open();
        let more = Drops::from([(reason::QUEUE_FULL, 5), (reason::UNAVAILABLE, 1)]);
        let new = Drops::from([(reason::QUEUE_FULL, 2), (reason::UNAVAILABLE, 1)]);
        assert_eq!(store.new_drops(id(1), more), new);
        for n in 3..=REPORTS_MAX + 1 {
            store.new_drops(id(n), full(1));
        }
        assert_eq!(store.reported.len(), REPORTS_MAX);
        // The one heard longest ago went, not the first one ever heard.
        assert_eq!(store.new_drops(id(1), full(5)), Drops::new());
        assert_eq!(store.new_drops(id(2), full(3)), full(3));
    }
}
