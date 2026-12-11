//! Seekable bridge cursors. The index contains identities, never report text or permission.
//! A poll reopens the authoritative run and policy through directory handles.
use std::io;
use std::ops::Bound::{Excluded, Unbounded};
use std::path::Path;

use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use redb::{Database, ReadableTable, TableDefinition, WriteTransaction};

use crate::result_store::{RECORD_BYTES, private_file, read_regular};
use crate::{
    AutomationError, AutomationStore, Result, RunRecord, RunState, validate_automation_id,
};

type Identity<'a> = (i64, &'a str, &'a str);
const CURSORS: TableDefinition<i64, Identity> = TableDefinition::new("cursor");
const IDENTITIES: TableDefinition<Identity, i64> = TableDefinition::new("completion");
const META: TableDefinition<&str, i64> = TableDefinition::new("meta");
pub(crate) const PAGE: usize = 256;

fn index_error(error: impl std::fmt::Display) -> AutomationError {
    AutomationError::Io(format!("report index: {error}"))
}

fn open(root: &Dir, create: bool) -> Result<Database> {
    let file = root
        .open_with(".report-index", private_file().read(true).create(create))?
        .into_std();
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(index_error("expected a regular file"));
    }
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
        return Err(index_error("linked index"));
    }
    let mut builder = Database::builder();
    if !create {
        // Recovery can walk the whole database. Only the startup/writer paths may repair it.
        builder.set_repair_callback(|repair| repair.abort());
    }
    builder
        .set_cache_size(4 << 20)
        .create_file(file)
        .map_err(index_error)
}

pub(crate) fn stamp(r: &RunRecord) -> i64 {
    r.ended_at_ms
        .or(r.started_at_ms)
        .unwrap_or(r.scheduled_at_ms)
}

fn terminal(r: &RunRecord) -> bool {
    matches!(
        r.state,
        RunState::Done
            | RunState::Failed
            | RunState::TimedOut
            | RunState::NeedsApproval
            | RunState::Skipped
    )
}

fn insert(tx: &WriteTransaction, record: &RunRecord) -> Result<()> {
    let stamp = stamp(record);
    if stamp <= 0 {
        return Ok(());
    }
    // Leave room for collision cursors beyond the range of four-digit calendar dates.
    if stamp > 253_402_300_799_999 {
        return Err(index_error("completion time out of range"));
    }
    let key = (stamp, record.automation_id.as_str(), record.run_id.as_str());
    let mut ids = tx.open_table(IDENTITIES).map_err(index_error)?;
    if ids.get(key).map_err(index_error)?.is_some() {
        return Ok(());
    }
    let mut cursors = tx.open_table(CURSORS).map_err(index_error)?;
    let issued = tx
        .open_table(META)
        .map_err(index_error)?
        .get("issued")
        .map_err(index_error)?
        .map_or(0, |v| v.value());
    // Retain millisecond cursors where possible. Ties and late writes need a distinct
    // position beyond any cursor already handed to a bridge.
    let cursor = if stamp > issued && cursors.get(stamp).map_err(index_error)?.is_none() {
        stamp
    } else {
        cursors
            .last()
            .map_err(index_error)?
            .map_or(issued, |(k, _)| k.value().max(issued))
            .checked_add(1)
            .ok_or_else(|| index_error("cursor exhausted"))?
    };
    cursors.insert(cursor, key).map_err(index_error)?;
    ids.insert(key, cursor).map_err(index_error)?;
    Ok(())
}

// The caller holds the store lock. Reserve the identity before publishing the run. A crash
// between these commits leaves a pointer whose missing or mismatched record cannot be sent.
pub(crate) fn reserve(root: &Dir, record: &RunRecord) -> Result<()> {
    if terminal(record) {
        let db = open(root, true)?;
        let tx = db.begin_write().map_err(index_error)?;
        insert(&tx, record)?;
        tx.commit().map_err(index_error)?;
    }
    Ok(())
}

impl AutomationStore {
    /// Backfill pre-index stores once at service startup. Commit in bounded chunks so a
    /// restart can repeat the migration. Readers require its committed completion marker.
    pub fn prepare_report_index(&self) -> Result<()> {
        let _lock = self.acquire_lock()?;
        let home = Dir::open_ambient_dir(self.codex_home(), cap_std::ambient_authority())?;
        let root = home.open_dir_nofollow("ragon-automations")?;
        let db = open(&root, true)?;
        let mut tx = db.begin_write().map_err(index_error)?;
        if tx
            .open_table(META)
            .map_err(index_error)?
            .get("ready")
            .map_err(index_error)?
            .is_some()
        {
            return Ok(());
        }
        let mut pending = 0;
        for entry in root.entries()? {
            let entry = entry?;
            let Ok(id) = entry.file_name().into_string() else {
                continue;
            };
            if validate_automation_id(&id).is_err() || !entry.file_type()?.is_dir() {
                continue;
            }
            let dir = root.open_dir_nofollow(&id)?;
            let runs = match dir.open_dir_nofollow("runs") {
                Ok(runs) => runs,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            for entry in runs.entries()? {
                let name = entry?.file_name();
                let path = Path::new(&name);
                if path.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                let bytes = read_regular(&runs, path, RECORD_BYTES)?;
                let record: RunRecord = serde_json::from_slice(&bytes).map_err(index_error)?;
                if !crate::engine::run_record_matches(
                    &record,
                    &id,
                    path.file_stem().and_then(|s| s.to_str()).unwrap_or(""),
                ) {
                    return Err(index_error("mismatched run identity"));
                }
                if terminal(&record) {
                    insert(&tx, &record)?;
                    pending += 1;
                    if pending == PAGE {
                        tx.commit().map_err(index_error)?;
                        tx = db.begin_write().map_err(index_error)?;
                        pending = 0;
                    }
                }
            }
        }
        tx.open_table(CURSORS).map_err(index_error)?;
        tx.open_table(META)
            .map_err(index_error)?
            .insert("ready", 1)
            .map_err(index_error)?;
        tx.commit().map_err(index_error)?;
        Ok(())
    }
}

pub(crate) struct Position {
    pub cursor: i64,
    pub stamp: i64,
    pub automation: String,
    pub run: String,
}

pub(crate) fn page(root: &Dir, after: i64) -> Result<(Vec<Position>, i64)> {
    let db = open(root, false)?;
    let tx = db.begin_write().map_err(index_error)?;
    let mut meta = tx.open_table(META).map_err(index_error)?;
    if meta.get("ready").map_err(index_error)?.is_none() {
        return Err(index_error("migration incomplete"));
    }
    let cursors = tx.open_table(CURSORS).map_err(index_error)?;
    let head = cursors
        .last()
        .map_err(index_error)?
        .map_or(0, |(k, _)| k.value());
    let mut positions = Vec::new();
    for item in cursors
        .range((Excluded(after), Unbounded))
        .map_err(index_error)?
        .take(PAGE + 1)
    {
        let (key, value) = item.map_err(index_error)?;
        let (stamp, id, run) = value.value();
        validate_automation_id(id)?;
        validate_automation_id(run)?;
        positions.push(Position {
            cursor: key.value(),
            stamp,
            automation: id.into(),
            run: run.into(),
        });
    }
    // A first-look caller can adopt the tail without fetching every page.
    let issued = if after == 0 {
        head
    } else {
        positions.last().map_or(0, |p| p.cursor)
    };
    if issued
        > meta
            .get("issued")
            .map_err(index_error)?
            .map_or(0, |v| v.value())
    {
        meta.insert("issued", issued).map_err(index_error)?;
        drop(meta);
        drop(cursors);
        tx.commit().map_err(index_error)?;
    }
    Ok((positions, head))
}
