//! Seven days of the nodes' measurements on the primary (specs/DREAMFERENCE_NODE_HEALTH.md N9), in a
//! database of their own beside the monitor's. All files of that folder together stay under one
//! limit: when room is short the oldest rows go early, and `horizon` says how far back the rest goes.

use crate::health::{MEASUREMENTS, Measurement, Snapshot};
use crate::health_rules::Health;
use rusqlite::{Connection, ErrorCode, params};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const FILE: &str = "health-history.sqlite";
pub const KEEP_SECS: i64 = 7 * 86400;
/// The columns of a row's values are `MEASUREMENTS` in their order. Another order is another layout.
const LAYOUT: i64 = 1;
const SHARE: i64 = 20;

/// Limits in bytes.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Everything in the folder.
    pub folder: u64,
    /// What stays free in it for the other files: the monitor's database with its outbox, its log
    /// and one rewrite of it.
    pub others: u64,
    /// This database with its log.
    pub own: u64,
    /// The write-ahead log. A reader that does not end can hold it back from being emptied.
    pub log: u64,
    /// With less free space than this on the disk the database does not grow.
    pub disk_free: u64,
}

pub const LIMITS: Limits = Limits {
    folder: 1_000_000_000,
    others: 600_000_000,
    own: 400_000_000,
    log: 32 * 1024 * 1024,
    disk_free: 15 * 1024 * 1024 * 1024,
};

/// One round of one node.
#[derive(Clone, Debug)]
pub struct Row {
    node: String,
    at: i64,
    health: Health,
    values: String,
}

impl Row {
    /// Without a fresh report the values are empty: a gap, never the reading before.
    pub fn new(node: &str, at: i64, health: Health, snapshot: Option<&Snapshot>) -> Self {
        let values = snapshot.map_or(String::new(), |snapshot| {
            let read = |(item, key, _): &(&str, &str, &str)| match snapshot
                .measurement(&format!("{item}.{key}"))
            {
                Measurement::Value { value, .. } => Some(value),
                _ => None,
            };
            let values: Vec<Option<f64>> = MEASUREMENTS.iter().map(read).collect();
            serde_json::to_string(&values).unwrap_or_default()
        });
        Self {
            node: node.to_owned(),
            at,
            health,
            values,
        }
    }
}

pub struct History {
    conn: Connection,
    dir: PathBuf,
    limits: Limits,
    page: u64,
}

fn err(error: rusqlite::Error) -> io::Error {
    io::Error::other(error.to_string())
}

fn is_full(error: &rusqlite::Error) -> bool {
    error.sqlite_error_code() == Some(ErrorCode::DiskFull)
}

/// The bytes of the files in `dir`, those of this database apart.
pub fn folder_bytes(dir: &Path) -> io::Result<(u64, u64)> {
    let (mut own, mut others) = (0, 0);
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        // SQLite removes its own files at any time.
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_file() {
            let mine = entry.file_name().to_string_lossy().starts_with(FILE);
            *(if mine { &mut own } else { &mut others }) += meta.len();
        }
    }
    Ok((own, others))
}

impl History {
    pub fn open(dir: &Path) -> io::Result<Self> {
        Self::with_limits(dir, LIMITS)
    }

    pub fn with_limits(dir: &Path, limits: Limits) -> io::Result<Self> {
        let path = dir.join(FILE);
        #[cfg(unix)]
        crate::store::protect_database(&path)?;
        let conn = Connection::open(&path).map_err(err)?;
        conn.busy_timeout(Duration::from_secs(1)).map_err(err)?;
        // Sorting and other work space is in memory, so the folder holds these files only.
        conn.execute_batch(
            "PRAGMA auto_vacuum=INCREMENTAL; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
             PRAGMA temp_store=MEMORY; PRAGMA wal_autocheckpoint=256;
             CREATE TABLE IF NOT EXISTS nodes(id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
             CREATE TABLE IF NOT EXISTS rounds(ts INTEGER NOT NULL, node INTEGER NOT NULL,
                 layout INTEGER NOT NULL, health INTEGER NOT NULL, vals TEXT NOT NULL,
                 PRIMARY KEY(ts, node)) WITHOUT ROWID;",
        )
        .map_err(err)?;
        let page = conn
            .pragma_query_value(None, "page_size", |row| row.get::<_, i64>(0))
            .map_err(err)?;
        Ok(Self {
            conn,
            dir: dir.to_owned(),
            limits,
            page: u64::try_from(page).unwrap_or(4096),
        })
    }

    fn pages(&self, pragma: &str) -> io::Result<u64> {
        self.conn
            .pragma_query_value(None, pragma, |row| row.get::<_, i64>(0))
            .map(|n| u64::try_from(n).unwrap_or(0))
            .map_err(err)
    }

    /// Adds the rows of one save. `free` is what the disk has left, when that can be read.
    pub fn record(&mut self, now: i64, rows: &[Row], free: Option<u64>) -> io::Result<()> {
        // Dropping rows writes to the log as well.
        self.hold_log()?;
        self.conn
            .execute("DELETE FROM rounds WHERE ts < ?1", [now - KEEP_SECS])
            .map_err(err)?;
        self.hold_log()?;
        let most = self.allowed_pages(free)?;
        self.shrink(most)?;
        self.conn
            .pragma_update(None, "max_page_count", most.max(1) as i64)
            .map_err(err)?;
        // Twice at most: the rows that go first make more room than one save needs.
        for last in [false, true] {
            match self.insert(rows) {
                Err(error) if is_full(&error) && !last => self.evict()?,
                result => return result.map_err(err),
            }
        }
        Ok(())
    }

    /// The log is emptied only while no reader is in it. One that stays holds back the writes, not
    /// the limit.
    fn hold_log(&self) -> io::Result<()> {
        let log =
            || std::fs::metadata(self.dir.join(format!("{FILE}-wal"))).map_or(0, |meta| meta.len());
        if log() * 2 <= self.limits.log {
            return Ok(());
        }
        self.conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .map_err(err)?;
        if log() * 2 > self.limits.log {
            return Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                "a reader holds the health history",
            ));
        }
        Ok(())
    }

    fn allowed_pages(&self, free: Option<u64>) -> io::Result<u64> {
        let (_, others) = folder_bytes(&self.dir)?;
        let left = self
            .limits
            .folder
            .saturating_sub(others.max(self.limits.others));
        let own = left.min(self.limits.own);
        // The log's index takes a hundredth of the log and never less than one step of 32 KiB.
        let room = own.saturating_sub(self.limits.log + self.limits.log / 100 + 65_536);
        let most = room / self.page;
        if free.is_some_and(|free| free < self.limits.disk_free) {
            return Ok(most.min(self.pages("page_count")?));
        }
        Ok(most)
    }

    /// Gives pages back when the limit has come down below the file: the other files have grown.
    fn shrink(&mut self, most: u64) -> io::Result<()> {
        while self.pages("page_count")? > most {
            let before = self.pages("page_count")?;
            if self.pages("freelist_count")? < before - most {
                self.evict()?;
            }
            // Row by row: the statement frees one page at each step.
            let mut stmt = self
                .conn
                .prepare("PRAGMA incremental_vacuum(256)")
                .map_err(err)?;
            let mut rows = stmt.query([]).map_err(err)?;
            while rows.next().map_err(err)?.is_some() {}
            drop(rows);
            drop(stmt);
            self.hold_log()?;
            if self.pages("page_count")? == before {
                break;
            }
        }
        Ok(())
    }

    /// Drops the oldest twentieth of the time that is stored.
    fn evict(&self) -> io::Result<()> {
        let span: Option<(i64, i64)> = self
            .conn
            .query_row("SELECT MIN(ts), MAX(ts) FROM rounds", [], |row| {
                Ok(row.get::<_, Option<i64>>(0)?.zip(row.get(1)?))
            })
            .map_err(err)?;
        if let Some((first, last)) = span {
            let until = first + (last - first) / SHARE;
            self.conn
                .execute("DELETE FROM rounds WHERE ts <= ?1", [until])
                .map_err(err)?;
        }
        Ok(())
    }

    fn insert(&mut self, rows: &[Row]) -> rusqlite::Result<()> {
        let tx = self.conn.transaction()?;
        for row in rows {
            tx.prepare_cached("INSERT OR IGNORE INTO nodes(name) VALUES (?1)")?
                .execute([&row.node])?;
            tx.prepare_cached(
                "INSERT OR REPLACE INTO rounds(ts, node, layout, health, vals)
                 VALUES (?1, (SELECT id FROM nodes WHERE name = ?2), ?3, ?4, ?5)",
            )?
            .execute(params![
                row.at,
                row.node,
                LAYOUT,
                row.health as i64,
                row.values
            ])?;
        }
        tx.commit()
    }

    /// The time of the oldest round of a node: how far back its history really goes.
    pub fn horizon(&self, node: &str) -> io::Result<Option<i64>> {
        use rusqlite::OptionalExtension;
        self.conn
            .query_row(
                "SELECT ts FROM rounds WHERE node = (SELECT id FROM nodes WHERE name = ?1)
                 ORDER BY ts LIMIT 1",
                [node],
                |row| row.get(0),
            )
            .optional()
            .map_err(err)
    }
}

#[cfg(test)]
#[path = "tests/health_history_tests.rs"]
mod tests;
