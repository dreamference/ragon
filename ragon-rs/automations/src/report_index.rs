//! The order in which run results are handed to the messenger bridges
//! (specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §4.7).
//!
//! `ragon-automations/.report-index` is one line of fixed-size places, written when a result that a
//! bridge may have is saved. A place names a run and its completion time, never what the run said,
//! and has a cursor: the completion time in milliseconds, or one more than the cursor before it when
//! that is later. So cursors only grow in the order results were saved: one saved late, or two of
//! the same millisecond, stand behind everything handed out before, and a poll finds where to go on
//! without opening an older run. Records from before the index say nothing about delivery and stay
//! local, so there is nothing to bring over. All of it happens under the store's lock.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::{
    AutomationError, AutomationStore, MAX_ID_LEN, Result, RunRecord, RunState,
    validate_automation_id,
};

/// Marks a place, and the version of its layout.
const TAG: &[u8; 6] = b"ragon1";
/// Cursor, completion time, two ids with their lengths, the tag.
const PLACE_BYTES: usize = 8 + 8 + 2 * (1 + MAX_ID_LEN) + TAG.len();
/// Runs looked at in one poll.
const PAGE: usize = 256;
/// The largest record that is handed to a bridge, and all that one poll reads.
pub(crate) const RECORD_BYTES: usize = 8 * 1024 * 1024;
const PAGE_BYTES: usize = 64 * 1024 * 1024;
/// The last millisecond of the year 9999; a completion after it is no time.
const LAST_STAMP_MS: i64 = 253_402_300_799_999;
/// Places of pruned runs are dropped this many at a time.
const PRUNE_PLACES: u64 = 1024;

/// What one poll of a bridge looks at.
#[derive(Debug, Default)]
pub struct ReportPage {
    /// The results found, each with its cursor, in cursor order.
    pub runs: Vec<(i64, RunRecord)>,
    /// The cursor to go on from.
    pub latest: i64,
    /// The newest cursor there is.
    pub head: i64,
}

struct Place {
    cursor: i64,
    stamp: i64,
    automation: String,
    run: String,
}

fn damaged(what: &str) -> AutomationError {
    AutomationError::Io(format!("report index: {what}"))
}

/// When the run completed, as every reader of the history counts it.
fn stamp(record: &RunRecord) -> i64 {
    record
        .ended_at_ms
        .or(record.started_at_ms)
        .unwrap_or(record.scheduled_at_ms)
}

fn reportable(record: &RunRecord) -> bool {
    record.report_eligible
        && matches!(
            record.state,
            RunState::Done
                | RunState::Failed
                | RunState::TimedOut
                | RunState::NeedsApproval
                | RunState::Skipped
        )
}

impl Place {
    fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(PLACE_BYTES);
        bytes.extend(self.cursor.to_le_bytes());
        bytes.extend(self.stamp.to_le_bytes());
        for id in [&self.automation, &self.run] {
            // `validate_automation_id` keeps ids within `MAX_ID_LEN` (128) bytes.
            bytes.push(u8::try_from(id.len()).unwrap_or(u8::MAX));
            bytes.extend(id.as_bytes());
            bytes.resize(bytes.len() + MAX_ID_LEN.saturating_sub(id.len()), 0);
        }
        bytes.extend(TAG);
        bytes
    }

    fn decode(bytes: &[u8]) -> Result<Place> {
        let number = |at: usize| {
            bytes
                .get(at..at + 8)
                .and_then(|part| part.try_into().ok())
                .map(i64::from_le_bytes)
                .ok_or_else(|| damaged("a place is cut short"))
        };
        let id = |at: usize| -> Result<String> {
            let text = bytes
                .get(at + 1..at + 1 + usize::from(bytes[at]).min(MAX_ID_LEN))
                .and_then(|part| std::str::from_utf8(part).ok())
                .ok_or_else(|| damaged("a place names no run"))?;
            validate_automation_id(text)?;
            Ok(text.to_owned())
        };
        if !bytes.ends_with(TAG) || bytes.len() != PLACE_BYTES {
            return Err(damaged("not a place"));
        }
        Ok(Place {
            cursor: number(0)?,
            stamp: number(8)?,
            automation: id(16)?,
            run: id(16 + 1 + MAX_ID_LEN)?,
        })
    }
}

/// Opens a file of the store that must be itself: no link in its place is followed.
fn open_regular(path: &Path, options: &mut OpenOptions) -> std::io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: a link is opened as itself, and is then no regular file.
        options.custom_flags(0x0020_0000);
    }
    let file = options.open(path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    Ok(file)
}

struct Index {
    file: File,
    places: u64,
}

impl Index {
    fn path(store: &AutomationStore) -> PathBuf {
        store.sidecars_root().join(".report-index")
    }

    /// Call it with the store's lock held. `None` when there is no index and none is to be made.
    fn open(store: &AutomationStore, create: bool) -> Result<Option<Index>> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(create);
        let file = match open_regular(&Self::path(store), &mut options) {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let meta = file.metadata()?;
        #[cfg(unix)]
        if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
            return Err(damaged("the file has a second name"));
        }
        // A write cut off by a power loss leaves part of a place, or one of zeros.
        let mut index = Index { places: meta.len() / PLACE_BYTES as u64, file };
        while index.places > 0 && index.bytes(index.places - 1, 1)?.iter().all(|byte| *byte == 0) {
            index.places -= 1;
        }
        Ok(Some(index))
    }

    fn bytes(&mut self, from: u64, count: u64) -> Result<Vec<u8>> {
        self.file.seek(SeekFrom::Start(from * PLACE_BYTES as u64))?;
        let mut bytes = Vec::new();
        let wanted = count * PLACE_BYTES as u64;
        (&mut self.file).take(wanted).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != wanted {
            return Err(damaged("a place is cut short"));
        }
        Ok(bytes)
    }

    fn read(&mut self, from: u64, count: u64) -> Result<Vec<Place>> {
        let bytes = self.bytes(from, count.min(self.places.saturating_sub(from)))?;
        bytes.chunks_exact(PLACE_BYTES).map(Place::decode).collect()
    }

    fn head(&mut self) -> Result<i64> {
        let last = self.places.saturating_sub(1);
        Ok(self.read(last, 1)?.first().map_or(0, |place| place.cursor))
    }

    /// The first place whose cursor is greater than `cursor`.
    fn first_after(&mut self, cursor: i64) -> Result<u64> {
        let (mut low, mut high) = (0, self.places);
        while low < high {
            let middle = low + (high - low) / 2;
            if self.read(middle, 1)?.first().is_some_and(|place| place.cursor > cursor) {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        Ok(low)
    }
}

/// Gives a result its place, before the record itself is written: a crash between the two leaves a
/// place whose run is missing or has another completion time, and is passed over. Saving the result
/// again (read, archived, pinned) keeps the place it has.
fn reserve(store: &AutomationStore, record: &RunRecord) -> Result<()> {
    let stamp = stamp(record);
    if !(1..=LAST_STAMP_MS).contains(&stamp) {
        return Err(damaged("completion time out of range"));
    }
    let Some(mut index) = Index::open(store, true)? else {
        return Err(damaged("missing"));
    };
    // A place is never before its completion time.
    let from = index.first_after(stamp - 1)?;
    let later = index.read(from, u64::MAX)?;
    if later.iter().any(|place| {
        place.stamp == stamp && place.automation == record.automation_id && place.run == record.run_id
    }) {
        return Ok(());
    }
    let place = Place {
        cursor: stamp.max(index.head()?.saturating_add(1)),
        stamp,
        automation: record.automation_id.clone(),
        run: record.run_id.clone(),
    };
    let end = index.places * PLACE_BYTES as u64;
    index.file.set_len(end)?;
    index.file.seek(SeekFrom::Start(end))?;
    index.file.write_all(&place.encode())?;
    index.file.sync_all()?;
    Ok(())
}

/// The bytes to write for `record`, with the store's lock held and `stored` what is on disk now. A
/// result that gets no place in the index (it is linked or damaged, the record too large, its time
/// none) is kept and stays local: a messenger never costs a run its record.
pub(crate) fn record_bytes(
    store: &AutomationStore,
    record: &mut RunRecord,
    stored: Option<&RunRecord>,
) -> Result<Vec<u8>> {
    let bytes = |record: &RunRecord| {
        serde_json::to_vec_pretty(record).map_err(|err| AutomationError::Json(err.to_string()))
    };
    let written = bytes(record)?;
    if !reportable(record) {
        return Ok(written);
    }
    let has_place = stored.is_some_and(|old| reportable(old) && stamp(old) == stamp(record));
    if written.len() <= RECORD_BYTES && (has_place || reserve(store, record).is_ok()) {
        return Ok(written);
    }
    record.report_eligible = false;
    bytes(record)
}

/// Drops the places of runs that completed before `cutoff_ms`, but never the newest: the cursors
/// after it must go on growing. Call it with the store's lock held.
pub(crate) fn prune(store: &AutomationStore, cutoff_ms: i64) -> Result<()> {
    let Some(mut index) = Index::open(store, false)? else {
        return Ok(());
    };
    let old = index.first_after(cutoff_ms)?.min(index.places.saturating_sub(1));
    if old < PRUNE_PLACES {
        return Ok(());
    }
    let kept = index.bytes(old, index.places - old)?;
    crate::engine::atomic_write(&Index::path(store), &kept)
}

/// One run's record, or `None` when it is gone. Neither its folders nor the file may be links.
fn read_record(store: &AutomationStore, place: &Place) -> Result<Option<(RunRecord, usize)>> {
    let gone = |err: &std::io::Error| err.kind() == ErrorKind::NotFound;
    for folder in [store.sidecar_dir(&place.automation), store.runs_dir(&place.automation)] {
        match std::fs::symlink_metadata(folder) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(damaged("a run folder is not a folder")),
            Err(err) if gone(&err) => return Ok(None),
            Err(err) => return Err(err.into()),
        }
    }
    let path = store.run_record_path(&place.automation, &place.run);
    let file = match open_regular(&path, OpenOptions::new().read(true)) {
        Ok(file) => file,
        Err(err) if gone(&err) => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let mut bytes = Vec::new();
    file.take(RECORD_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > RECORD_BYTES {
        return Err(damaged("a run record is too large"));
    }
    let record: RunRecord =
        serde_json::from_slice(&bytes).map_err(|err| AutomationError::Json(err.to_string()))?;
    if !crate::engine::run_record_matches(&record, &place.automation, &place.run) {
        return Err(damaged("a run record names another run"));
    }
    Ok(Some((record, bytes.len())))
}

impl AutomationStore {
    /// The results a bridge may have after the cursor `after`: a bounded number, read from the
    /// records as they are now.
    ///
    /// # Errors
    /// The index or one of these records could not be verified; nothing is handed out then.
    pub fn report_page(&self, after: i64) -> Result<ReportPage> {
        let mut page = ReportPage { latest: after, ..ReportPage::default() };
        let places = {
            // A writer holds the lock from the place to the record: what is read here is complete.
            let _lock = self.acquire_lock()?;
            let Some(mut index) = Index::open(self, false)? else {
                return Ok(page);
            };
            page.head = index.head()?;
            let from = index.first_after(after)?;
            index.read(from, PAGE as u64)?
        };
        let mut left = PAGE_BYTES;
        for place in places {
            if left < RECORD_BYTES {
                break;
            }
            if let Some((record, size)) = read_record(self, &place)? {
                left -= size;
                // A run saved since with another completion time has a place of its own for it.
                if reportable(&record) && stamp(&record) == place.stamp {
                    page.runs.push((place.cursor, record));
                }
            }
            page.latest = place.cursor;
        }
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, AutomationStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = AutomationStore::new(dir.path());
        std::fs::create_dir_all(store.runs_dir("a")).unwrap();
        (dir, store)
    }

    fn result(run: &str, ended: i64) -> RunRecord {
        let mut record = RunRecord::starting(run, "a", 1, 1, None);
        record.state = RunState::Done;
        record.ended_at_ms = Some(ended);
        record.report_eligible = true;
        record
    }

    fn cursors(store: &AutomationStore, after: i64) -> Vec<(i64, String)> {
        let page = store.report_page(after).unwrap();
        page.runs.into_iter().map(|(cursor, record)| (cursor, record.run_id)).collect()
    }

    #[test]
    fn a_write_cut_off_by_a_power_loss_is_passed_over_and_written_again() {
        for tail in [vec![7_u8; 13], vec![0_u8; PLACE_BYTES], vec![0_u8; PLACE_BYTES + 5]] {
            let (_dir, store) = store();
            store.save_run(&result("one", 100)).unwrap();
            let path = Index::path(&store);
            OpenOptions::new().append(true).open(&path).unwrap().write_all(&tail).unwrap();
            assert_eq!(cursors(&store, 0), [(100, "one".to_owned())]);
            store.save_run(&result("two", 200)).unwrap();
            assert_eq!(cursors(&store, 0), [(100, "one".to_owned()), (200, "two".to_owned())]);
            assert_eq!(std::fs::metadata(&path).unwrap().len(), 2 * PLACE_BYTES as u64);
        }
    }

    #[test]
    fn a_damaged_place_hands_out_nothing_and_costs_no_run_its_record() {
        let (_dir, store) = store();
        store.save_run(&result("one", 100)).unwrap();
        std::fs::write(Index::path(&store), vec![b'x'; PLACE_BYTES]).unwrap();
        assert!(store.report_page(0).is_err());
        store.save_run(&result("two", 200)).unwrap();
        let kept = store.load_run("a", "two").unwrap();
        assert_eq!(kept.state, RunState::Done);
        assert!(!kept.report_eligible);
    }

    #[test]
    fn pruning_drops_old_places_and_keeps_the_newest_cursor() {
        let (_dir, store) = store();
        let index = Index::path(&store);
        let mut bytes = Vec::new();
        for n in 1..=2_000_i64 {
            let place = Place { cursor: n, stamp: n, automation: "a".into(), run: format!("r{n}") };
            bytes.extend(place.encode());
        }
        std::fs::write(&index, &bytes).unwrap();
        prune(&store, 1_000).unwrap();
        assert_eq!(std::fs::metadata(&index).unwrap().len(), bytes.len() as u64);
        prune(&store, 1_500).unwrap();
        assert_eq!(std::fs::metadata(&index).unwrap().len(), 500 * PLACE_BYTES as u64);
        prune(&store, i64::MAX).unwrap();
        assert_eq!(store.report_page(0).unwrap().head, 2_000);
        store.save_run(&result("late", 50)).unwrap();
        assert_eq!(cursors(&store, 2_000), [(2_001, "late".to_owned())]);
    }
}
