//! The monitor's history (specs/DREAMFERENCE_MONITORING.md §5.2): one sqlite file in WAL mode with
//! the raw samples (48 h), the 1-minute rollups (14 days) and the 1-hour rollups (400 days), capped
//! at 256 MiB. When the file passes the cap the oldest raw samples go first, then the oldest minute
//! rollups. Time is always a parameter (Unix seconds), so the tests need no clock.

use crate::{
    Item,
    fleet_alerts::{Alerts, EN_TABLE, Event, Kind, Notice, Urgency},
};
use crate::health_rules::Health;
use crate::health_state::{FRESH_SECS, NodeState};
use rusqlite::{Connection, ErrorCode, OpenFlags, params};
use serde::Serialize;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// The database path relative to the node user's home.
pub const DB_PATH: &str = ".local/share/dreamference/monitor/node/monitor.sqlite";

/// Raw samples are kept this long (§5.2).
pub const RAW_KEEP_SECS: i64 = 48 * 3600;
/// 1-minute rollups are kept this long.
pub const MINUTE_KEEP_SECS: i64 = 14 * 86400;
/// 1-hour rollups are kept this long.
pub const HOUR_KEEP_SECS: i64 = 400 * 86400;
/// The database is held under this size (§5.2, acceptance 14).
pub const CAP_BYTES: i64 = 256 * 1024 * 1024;

const OUTBOX_KEEP_SECS: i64 = 400 * 86400;
const OUTBOX_CAP_BYTES: i64 = 16 * 1024 * 1024;
const OUTBOX_BATCH_SIZE: i64 = 100;
const FLEET_WRITE_BUSY_LIMIT: Duration = Duration::from_secs(5);

/// One recipient's message and its durable delivery id.
#[derive(Serialize)]
pub struct StoredNotice {
    pub id: i64,
    pub ts: i64,
    pub recipient: String,
    pub text: String,
    pub severity: &'static str,
    pub node: String,
    pub link: &'static str,
    pub ring: bool,
    /// Typed message lines for rendering in the recipient's language.
    pub events: Vec<Event>,
}

#[derive(Default, Serialize)]
pub struct NoticeBatch {
    pub notices: Vec<StoredNotice>,
    /// The newest persisted id, for readers starting at the tail.
    /// Readers catching up advance by the last id they processed.
    pub latest: Option<i64>,
}

pub struct Store {
    conn: Connection,
    cap_bytes: i64,
}

fn err(e: rusqlite::Error) -> io::Error {
    io::Error::other(e.to_string())
}

#[cfg(unix)]
pub(crate) fn protect_database(path: &Path) -> io::Result<()> {
    use std::fs::{self, OpenOptions, Permissions};
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    if matches!(fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound) {
        // SQLite derives new sidecar modes from the main file. Set its mode at creation.
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
        {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        match fs::symlink_metadata(&file) {
            Ok(meta) if meta.is_file() => {
                if meta.permissions().mode() & 0o777 != 0o600 {
                    match fs::set_permissions(&file, Permissions::from_mode(0o600)) {
                        Err(error)
                            if error.kind() == io::ErrorKind::NotFound && !suffix.is_empty() => {}
                        result => result?,
                    }
                }
            }
            Ok(_) => {
                return Err(io::Error::other(
                    "monitor database path is not a regular file",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound && !suffix.is_empty() => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn outbox_bytes(conn: &Connection) -> io::Result<i64> {
    // The bundled SQLite exposes dbstat. Include overflow pages and the full deduplication index.
    conn.query_row(
        "SELECT COALESCE(SUM(pgsize), 0) FROM dbstat('main', 1)
         WHERE name IN ('notice_outbox', 'sqlite_autoindex_notice_outbox_1')",
        [],
        |row| row.get(0),
    )
    .map_err(err)
}

/// What is to be told now about one incident, marked as told.
fn repair_event(
    tx: &Connection,
    node: &str,
    service: &str,
    quiet: bool,
    incident: &crate::repair::Incident,
) -> io::Result<Option<Event>> {
    use crate::repair::{End, MAX_ATTEMPTS};
    use rusqlite::OptionalExtension;
    let told: Option<(i64, bool, bool, bool)> = tx
        .query_row(
            "SELECT generation, started, failed, ended FROM repair_told
             WHERE node = ?1 AND service = ?2",
            [node, service],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(err)?;
    let generation = incident.generation;
    if told.is_some_and(|told| told.0 > generation) {
        return Ok(None);
    }
    let (_, started, failed, ended) = told
        .filter(|told| told.0 == generation)
        .unwrap_or((generation, false, false, false));
    let failing = incident.repair_failed.is_some();
    let (mut event, urgency, marks) = match incident.ended {
        Some((at, End::Recovered)) if started && !ended => {
            let red = u64::try_from(at - incident.opened).unwrap_or(0);
            let event = Event::recovered(node, service, red);
            (event, Urgency::Waits, (true, failed, true))
        }
        Some(_) => return Ok(None),
        None if failing && !failed => {
            let reason = format!("repair failed after {MAX_ATTEMPTS} tries");
            let event = Event::notice(node, service, &reason);
            (event, Urgency::Now, (true, true, false))
        }
        None if !started => {
            let reason = match &incident.unrepairable {
                Some(reason) => format!("stopped working and is not restarted: {reason}"),
                None => "stopped working, Ragon restarts it".to_owned(),
            };
            let event = Event::notice(node, service, &reason);
            (event, Urgency::Waits, (true, false, false))
        }
        None => return Ok(None),
    };
    if quiet && urgency == Urgency::Waits {
        return Ok(None);
    }
    event.repair = Some(urgency);
    tx.execute(
        "INSERT OR REPLACE INTO repair_told(node, service, generation, started, failed, ended)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![node, service, generation, marks.0, marks.1, marks.2],
    )
    .map_err(err)?;
    Ok(Some(event))
}

/// The states of the primary's nodes that somebody still watches at `now`.
fn health_states(conn: &Connection, now: i64) -> io::Result<Vec<(String, NodeState)>> {
    let mut stmt = conn
        .prepare_cached("SELECT node, doc FROM health_state WHERE abs(?1 - at) <= ?2 ORDER BY node")
        .map_err(err)?;
    let rows = stmt
        .query_map([now, FRESH_SECS], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(err)?;
    // Only a later version writes a document that does not read here.
    rows.filter_map(|row| match row {
        Ok((node, doc)) => {
            let doc: String = doc;
            Some(Ok((node, serde_json::from_str(&doc).ok()?)))
        }
        Err(error) => Some(Err(err(error))),
    })
    .collect()
}

/// What is to be told now about a node's incident, marked as told. An incident that ended or
/// recovered before anybody was told is not told.
fn health_event(
    tx: &Connection,
    node: &str,
    state: &NodeState,
    quiet: bool,
) -> io::Result<Option<Event>> {
    use rusqlite::OptionalExtension;
    let Some(incident) = &state.incident else {
        return Ok(None);
    };
    let told: Option<(i64, bool, bool, bool)> = tx
        .query_row(
            "SELECT incident, started, urgent, ended FROM health_told WHERE node = ?1",
            [node],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(err)?;
    let (_, started, urgent, ended) = told
        .filter(|told| told.0 == incident.opened)
        .unwrap_or((incident.opened, false, false, false));
    let finding = &incident.finding;
    let (mut event, urgency, marks) = match incident.ended {
        Some(at) if started && !ended => {
            let red = u64::try_from(at - incident.opened).unwrap_or(0);
            let event = Event::recovered(node, finding.topic.as_str(), red);
            (event, Urgency::Waits, (true, urgent, true))
        }
        Some(_) => return Ok(None),
        None if state.health == Health::Healthy => return Ok(None),
        None if incident.urgent && !urgent => {
            let event = Event::notice(node, finding.topic.as_str(), &finding.reason);
            (event, Urgency::Now, (true, true, false))
        }
        None if !started => {
            let event = Event::notice(node, finding.topic.as_str(), &finding.reason);
            (event, Urgency::Waits, (true, false, false))
        }
        None => return Ok(None),
    };
    if quiet && urgency == Urgency::Waits {
        return Ok(None);
    }
    event.repair = Some(urgency);
    tx.execute(
        "INSERT OR REPLACE INTO health_told(node, incident, started, urgent, ended)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![node, incident.opened, marks.0, marks.1, marks.2],
    )
    .map_err(err)?;
    Ok(Some(event))
}

impl Store {
    /// Opens (creating) the database at `path`.
    pub fn open(path: &Path) -> io::Result<Store> {
        #[cfg(unix)]
        protect_database(path)?;
        let conn = Connection::open(path).map_err(err)?;
        Store::init(conn)
    }

    /// Opens an existing database for queries without initializing it or changing its settings.
    pub fn open_read_only(path: &Path) -> io::Result<Store> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(err)?;
        Ok(Store {
            conn,
            cap_bytes: CAP_BYTES,
        })
    }

    /// An in-memory database, for tests.
    pub fn in_memory() -> io::Result<Store> {
        Store::init(Connection::open_in_memory().map_err(err)?)
    }

    fn init(conn: Connection) -> io::Result<Store> {
        // SQLite can report BUSY immediately when changing journal modes, even with a busy timeout.
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match conn.execute_batch("PRAGMA auto_vacuum=INCREMENTAL; PRAGMA journal_mode=WAL;") {
                Ok(()) => break,
                Err(e)
                    if matches!(
                        e.sqlite_error_code(),
                        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
                    ) && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(err(e)),
            }
        }
        conn.execute_batch(
            "PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS samples(ts INTEGER NOT NULL, item TEXT NOT NULL,
                 state TEXT NOT NULL, rank INTEGER NOT NULL, detail TEXT NOT NULL, vals TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS samples_item_ts ON samples(item, ts);
             CREATE INDEX IF NOT EXISTS samples_ts ON samples(ts);
             CREATE TABLE IF NOT EXISTS rollup_1m(ts INTEGER NOT NULL, item TEXT NOT NULL,
                 n INTEGER NOT NULL, worst TEXT NOT NULL, rank INTEGER NOT NULL,
                 PRIMARY KEY(item, ts)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS rollup_1h(ts INTEGER NOT NULL, item TEXT NOT NULL,
                 n INTEGER NOT NULL, worst TEXT NOT NULL, rank INTEGER NOT NULL,
                 PRIMARY KEY(item, ts)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS fleet_alert_state(id INTEGER PRIMARY KEY CHECK(id = 1),
                 snapshot TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS fleet_model_reach(id INTEGER PRIMARY KEY CHECK(id = 1),
                 snapshot TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS health_pull(id INTEGER PRIMARY KEY CHECK(id = 1),
                 snapshot TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS repair_told(node TEXT NOT NULL, service TEXT NOT NULL,
                 generation INTEGER NOT NULL, started INTEGER NOT NULL, failed INTEGER NOT NULL,
                 ended INTEGER NOT NULL, PRIMARY KEY(node, service)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS health_state(node TEXT PRIMARY KEY, at INTEGER NOT NULL,
                 doc TEXT NOT NULL) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS health_told(node TEXT PRIMARY KEY, incident INTEGER NOT NULL,
                 started INTEGER NOT NULL, urgent INTEGER NOT NULL,
                 ended INTEGER NOT NULL) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS notice_outbox(
                 id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER NOT NULL,
                 recipient TEXT NOT NULL, events TEXT NOT NULL,
                 UNIQUE(ts, recipient, events));",
        )
        .map_err(err)?;
        conn.execute_batch(crate::metrics::SCHEMA).map_err(err)?;
        conn.execute_batch(crate::instruments::SCHEMA)
            .map_err(err)?;
        Ok(Store {
            conn,
            cap_bytes: CAP_BYTES,
        })
    }

    pub(crate) fn load_fleet_reach(&self, max_bytes: i64) -> io::Result<Option<String>> {
        self.load_checkpoint("fleet_model_reach", max_bytes)
    }

    /// The busy timeout the connection holds now, as the last write set it.
    #[cfg(test)]
    pub(crate) fn busy_timeout(&self) -> Duration {
        let millis: i64 = self
            .conn
            .pragma_query_value(None, "busy_timeout", |row| row.get(0))
            .unwrap();
        Duration::from_millis(millis as u64)
    }

    /// The fleet runner owns this connection and supplies the time left for every write.
    pub(crate) fn save_fleet_reach(
        &mut self,
        snapshot: &str,
        remaining: Duration,
    ) -> io::Result<()> {
        self.save_checkpoint("fleet_model_reach", snapshot, remaining)
    }

    /// The health pull's own row: addresses, lookup charges and the last sequence of each node.
    pub(crate) fn load_health_pull(&self, max_bytes: i64) -> io::Result<Option<String>> {
        self.load_checkpoint("health_pull", max_bytes)
    }

    pub(crate) fn save_health_pull(
        &mut self,
        snapshot: &str,
        remaining: Duration,
    ) -> io::Result<()> {
        self.save_checkpoint("health_pull", snapshot, remaining)
    }

    /// The states a primary left when it last ran, whatever their age.
    pub(crate) fn load_health_states(&self) -> io::Result<Vec<(String, NodeState)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT node, doc FROM health_state")
            .map_err(err)?;
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))
            .map_err(err)?;
        rows.filter_map(|row| match row {
            Ok((node, doc)) => Some(Ok((node, serde_json::from_str(&doc).ok()?))),
            Err(error) => Some(Err(err(error))),
        })
        .collect()
    }

    /// Replaces the states of all nodes. A node that is gone is forgotten.
    pub(crate) fn save_health_states<'a>(
        &mut self,
        at: i64,
        states: impl Iterator<Item = (&'a str, &'a NodeState)>,
    ) -> io::Result<()> {
        self.conn
            .busy_timeout(FLEET_WRITE_BUSY_LIMIT)
            .map_err(err)?;
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(err)?;
        tx.execute("DELETE FROM health_state", []).map_err(err)?;
        for (node, state) in states {
            let doc = serde_json::to_string(state).map_err(io::Error::other)?;
            tx.execute(
                "INSERT INTO health_state(node, at, doc) VALUES (?1, ?2, ?3)",
                params![node, at, doc],
            )
            .map_err(err)?;
        }
        tx.commit().map_err(err)
    }

    fn load_checkpoint(&self, table: &'static str, max_bytes: i64) -> io::Result<Option<String>> {
        use rusqlite::OptionalExtension;
        let snapshot = self
            .conn
            .query_row(
                &format!(
                    "SELECT CASE WHEN length(CAST(snapshot AS BLOB)) <= ?1 THEN snapshot END
             FROM {table} WHERE id = 1"
                ),
                [max_bytes],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .map_err(err)?;
        match snapshot {
            Some(None) => Err(io::Error::other(format!("{table} checkpoint too large"))),
            Some(Some(snapshot)) => Ok(Some(snapshot)),
            None => Ok(None),
        }
    }

    fn save_checkpoint(
        &mut self,
        table: &'static str,
        snapshot: &str,
        remaining: Duration,
    ) -> io::Result<()> {
        self.conn
            .busy_timeout(remaining.min(FLEET_WRITE_BUSY_LIMIT))
            .map_err(err)?;
        self.conn
            .execute(
                &format!(
                    "INSERT INTO {table}(id, snapshot) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET snapshot = excluded.snapshot"
                ),
                [snapshot],
            )
            .map_err(err)?;
        Ok(())
    }

    /// Resume fleet alert rules from their last checkpoint.
    pub fn load_fleet_alerts(
        &self,
        cfg: crate::fleet_alerts::Config,
    ) -> io::Result<crate::fleet_alerts::Alerts> {
        use rusqlite::OptionalExtension;
        let snapshot: Option<String> = self
            .conn
            .query_row(
                "SELECT snapshot FROM fleet_alert_state WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(err)?;
        match snapshot {
            Some(data) => serde_json::from_str(&data)
                .map(|state| crate::fleet_alerts::Alerts::restore(cfg, state))
                .map_err(io::Error::other),
            None => Ok(crate::fleet_alerts::Alerts::new(cfg)),
        }
    }

    /// Checkpoint the episodes and their delivery state together.
    pub fn save_fleet_alerts(&self, alerts: &Alerts) -> io::Result<()> {
        Self::write_fleet_snapshot(&self.conn, alerts)
    }

    /// Enqueues one notice outside an alert tick (the public page's certificate, PUBLIC_WEB PW-24).
    /// A full outbox refuses it, so the caller does not record it as sent.
    pub fn enqueue_notice(&mut self, ts: i64, notice: &Notice<'_>) -> io::Result<()> {
        if notice.events.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "notice has no message lines"));
        }
        let events = serde_json::to_string(&notice.events).map_err(io::Error::other)?;
        let tx = self.conn.transaction().map_err(err)?;
        let inserted = tx
            .execute(
                "INSERT INTO notice_outbox(ts, recipient, events) VALUES (?1, ?2, ?3)
                 ON CONFLICT(ts, recipient, events) DO NOTHING",
                params![ts, notice.recipient, events],
            )
            .map_err(err)?
            != 0;
        if inserted && outbox_bytes(&tx)? > OUTBOX_CAP_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::StorageFull,
                "monitor notice outbox is full",
            ));
        }
        tx.commit().map_err(err)
    }

    /// Tells the admins what is new about the incidents: that one began, that its repair failed and
    /// that the service recovered, each once. The marks and the messages are one transaction, so a
    /// restart neither repeats nor loses one and a second monitor does not tell it again. In quiet
    /// hours only what is urgent is told (a failed repair, a dead or unreachable node); what is still true when they end is told then, in one
    /// message. An incident seen only after it ended is not told. The incidents of the
    /// other nodes that the health pull stored are told with them, by the same rules.
    pub fn tell_repairs<'a>(
        &mut self,
        ts: i64,
        node: &str,
        quiet: bool,
        incidents: impl Iterator<Item = (&'a str, &'a crate::repair::Incident)>,
    ) -> io::Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(err)?;
        let (mut urgent, mut waiting) = (Vec::new(), Vec::new());
        for (service, incident) in incidents {
            match repair_event(&tx, node, service, quiet, incident)? {
                Some(event) if event.repair == Some(Urgency::Now) => urgent.push(vec![event]),
                Some(event) => waiting.push(event),
                None => {}
            }
        }
        for (node, state) in health_states(&tx, ts)? {
            match health_event(&tx, &node, &state, quiet)? {
                Some(event) if event.repair == Some(Urgency::Now) => urgent.push(vec![event]),
                Some(event) => waiting.push(event),
                None => {}
            }
        }
        urgent.extend((!waiting.is_empty()).then_some(waiting));
        if urgent.is_empty() {
            return Ok(());
        }
        for events in urgent {
            let events = serde_json::to_string(&events).map_err(io::Error::other)?;
            tx.execute(
                "INSERT INTO notice_outbox(ts, recipient, events) VALUES (?1, ?2, ?3)
                 ON CONFLICT(ts, recipient, events) DO NOTHING",
                params![ts, crate::fleet_alerts::BROADCAST, events],
            )
            .map_err(err)?;
        }
        if outbox_bytes(&tx)? > OUTBOX_CAP_BYTES {
            return Err(io::Error::new(io::ErrorKind::StorageFull, "monitor notice outbox is full"));
        }
        tx.commit().map_err(err)
    }

    /// Checkpoint an alert tick and enqueue the messages it produced in one transaction.
    /// Repeating the same tick's commit preserves the messages' original ids.
    /// Full outboxes reject new work with `StorageFull` and leave the checkpoint available for
    /// retry. A poll is read-only and does not acknowledge delivery.
    pub fn save_fleet_alerts_with_notices(
        &mut self,
        alerts: &Alerts,
        ts: i64,
        notices: &[Notice<'_>],
    ) -> io::Result<()> {
        let tx = self.conn.transaction().map_err(err)?;
        Self::write_fleet_snapshot(&tx, alerts)?;
        let mut inserted = false;
        {
            let mut insert = tx
                .prepare(
                    "INSERT INTO notice_outbox(ts, recipient, events) VALUES (?1, ?2, ?3)
                     ON CONFLICT(ts, recipient, events) DO NOTHING",
                )
                .map_err(err)?;
            for notice in notices {
                if notice.events.is_empty() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "notice has no message lines",
                    ));
                }
                let events = serde_json::to_string(&notice.events).map_err(io::Error::other)?;
                inserted |= insert
                    .execute(params![ts, notice.recipient, events])
                    .map_err(err)?
                    != 0;
            }
        }
        if inserted && outbox_bytes(&tx)? > OUTBOX_CAP_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::StorageFull,
                "monitor notice outbox is full; alert checkpoint was not advanced",
            ));
        }
        tx.commit().map_err(err)
    }

    fn write_fleet_snapshot(conn: &Connection, alerts: &Alerts) -> io::Result<()> {
        let snapshot = serde_json::to_string(&alerts.state).map_err(io::Error::other)?;
        conn.execute(
            "INSERT INTO fleet_alert_state(id, snapshot) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET snapshot = excluded.snapshot",
            [snapshot],
        )
        .map_err(err)?;
        Ok(())
    }

    /// Read one batch in delivery order from the existing database, without migrating it.
    pub fn read_notices(path: &Path, after: i64) -> io::Result<NoticeBatch> {
        Self::read_notice_batch(path, after, None).map(|(batch, _)| batch)
    }

    /// Read one recipient's batch and the last persisted monitor sample from one snapshot.
    pub fn read_recipient_notices(
        path: &Path,
        after: i64,
        recipient: &str,
    ) -> io::Result<(NoticeBatch, Option<u64>)> {
        Self::read_notice_batch(path, after, Some(recipient))
    }

    fn read_notice_batch(
        path: &Path,
        after: i64,
        recipient: Option<&str>,
    ) -> io::Result<(NoticeBatch, Option<u64>)> {
        if !path.try_exists()? {
            return Ok((NoticeBatch::default(), None));
        }
        let mut conn =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(err)?;
        conn.busy_timeout(Duration::from_millis(250)).map_err(err)?;
        let tx = conn.transaction().map_err(err)?;
        // The sampler records successful probe cycles here, even when it emits no notices.
        let mut last_sample = None;
        if recipient.is_some() {
            let has_samples: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'samples')",
                    [],
                    |row| row.get(0),
                )
                .map_err(err)?;
            if has_samples {
                let timestamp: Option<i64> = tx
                    .query_row("SELECT MAX(ts) FROM samples", [], |row| row.get(0))
                    .map_err(err)?;
                last_sample = timestamp.and_then(|ts| u64::try_from(ts).ok());
            }
        }
        let has_outbox: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'notice_outbox')",
                [],
                |row| row.get(0),
            )
            .map_err(err)?;
        if !has_outbox {
            return Ok((NoticeBatch::default(), last_sample));
        }
        let latest = tx
            .query_row(
                "SELECT MAX(id) FROM notice_outbox WHERE ?1 IS NULL OR recipient = ?1 OR recipient = '*'",
                [recipient],
                |row| row.get(0),
            )
            .map_err(err)?;
        let mut stmt = tx
            .prepare(
                "SELECT id, ts, recipient, events FROM notice_outbox
                 WHERE id > ?1 AND (?3 IS NULL OR recipient = ?3 OR recipient = '*') ORDER BY id LIMIT ?2",
            )
            .map_err(err)?;
        let mut rows = stmt.query(params![after, OUTBOX_BATCH_SIZE, recipient]).map_err(err)?;
        let table = serde_json::from_str(EN_TABLE).map_err(io::Error::other)?;
        let mut notices = Vec::new();
        while let Some(row) = rows.next().map_err(err)? {
            let recipient: String = row.get(2).map_err(err)?;
            let payload: String = row.get(3).map_err(err)?;
            let events: Vec<Event> = serde_json::from_str(&payload).map_err(io::Error::other)?;
            let notice = Notice {
                recipient: &recipient,
                events,
            };
            let first = notice.events.first().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "notice has no message lines")
            })?;
            let text = notice.render(&table).join("\n");
            let ring = notice.events.iter().any(|event| event.ring);
            let severity = if ring || notice.events.iter().any(|event| event.kind == Kind::Red) {
                "critical"
            } else {
                "notice"
            };
            notices.push(StoredNotice {
                id: row.get(0).map_err(err)?,
                ts: row.get(1).map_err(err)?,
                text,
                severity,
                node: first.node.clone(),
                link: "/status",
                ring,
                events: notice.events,
                recipient,
            });
        }
        Ok((NoticeBatch { notices, latest }, last_sample))
    }

    /// The connection, for the metrics history (`crate::metrics`), which shares the file.
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Replaces the size cap (tests).
    pub fn with_cap(mut self, bytes: i64) -> Store {
        self.cap_bytes = bytes;
        self
    }

    /// Writes one sample per item, all stamped `ts`.
    pub fn record(&mut self, ts: i64, items: &[Item]) -> io::Result<()> {
        let tx = self.conn.transaction().map_err(err)?;
        {
            let mut stmt = tx
                .prepare_cached("INSERT INTO samples VALUES(?1,?2,?3,?4,?5,?6)")
                .map_err(err)?;
            for item in items {
                stmt.execute(params![
                    ts,
                    item.name,
                    item.state.as_str(),
                    item.state.rank() as i64,
                    item.detail,
                    item.values.to_string()
                ])
                .map_err(err)?;
            }
        }
        tx.commit().map_err(err)
    }

    pub fn sample_count(&self) -> i64 {
        self.count("samples")
    }

    pub fn count(&self, table: &str) -> i64 {
        self.conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap_or(0)
    }

    /// Rolls the finished minutes (and then hours) up; the minute holding `now` is left for later.
    /// The worst state is looked up by a range of `ts`, which the index on (item, ts) answers; an
    /// expression over `ts` read every row the item has, once for each hour.
    pub fn rollup(&mut self, now: i64) -> io::Result<()> {
        let minute = now - now.rem_euclid(60);
        let hour = now - now.rem_euclid(3600);
        self.conn
            .execute(
                "INSERT OR REPLACE INTO rollup_1m
                 SELECT ts - ts % 60, item, COUNT(*), (SELECT s2.state FROM samples s2
                     WHERE s2.item = s.item AND s2.ts >= s.ts - s.ts % 60
                       AND s2.ts < s.ts - s.ts % 60 + 60
                     ORDER BY s2.rank DESC LIMIT 1), MAX(rank)
                 FROM samples s WHERE ts < ?1 AND ts >= COALESCE(
                     (SELECT MAX(ts) FROM rollup_1m), 0) GROUP BY item, ts - ts % 60",
                params![minute],
            )
            .map_err(err)?;
        self.conn
            .execute(
                "INSERT OR REPLACE INTO rollup_1h
                 SELECT ts - ts % 3600, item, SUM(n), (SELECT m2.worst FROM rollup_1m m2
                     WHERE m2.item = m.item AND m2.ts >= m.ts - m.ts % 3600
                       AND m2.ts < m.ts - m.ts % 3600 + 3600
                     ORDER BY m2.rank DESC LIMIT 1), MAX(rank)
                 FROM rollup_1m m WHERE ts < ?1 AND ts >= COALESCE(
                     (SELECT MAX(ts) FROM rollup_1h), 0) GROUP BY item, ts - ts % 3600",
                params![hour],
            )
            .map_err(err)?;
        Ok(())
    }

    fn size_bytes(&self) -> i64 {
        let q = |pragma: &str| -> i64 {
            self.conn
                .query_row(&format!("PRAGMA {pragma}"), [], |r| r.get(0))
                .unwrap_or(0)
        };
        (q("page_count") - q("freelist_count")) * q("page_size")
    }

    /// The hourly pass: rollups first (so nothing is lost to the pruning), then retention, then the
    /// size cap.
    pub fn maintain(&mut self, now: i64) -> io::Result<()> {
        self.rollup(now)?;
        let cut = |table: &str, keep: i64, this: &Connection| {
            this.execute(
                &format!("DELETE FROM {table} WHERE ts < ?1"),
                params![now - keep],
            )
        };
        cut("samples", RAW_KEEP_SECS, &self.conn).map_err(err)?;
        cut("rollup_1m", MINUTE_KEEP_SECS, &self.conn).map_err(err)?;
        cut("rollup_1h", HOUR_KEEP_SECS, &self.conn).map_err(err)?;
        cut("notice_outbox", OUTBOX_KEEP_SECS, &self.conn).map_err(err)?;
        crate::metrics::prune(&self.conn, now)?;
        crate::instruments::prune(&self.conn, now)?;
        // A pre-upgrade backlog can already exceed the outbox budget. Keep it through the normal
        // alert retention window and keep its excess from consuming the history budget.
        let legacy_excess = (outbox_bytes(&self.conn)? - OUTBOX_CAP_BYTES).max(0);
        // Over the cap: the oldest raw samples first, then the oldest minute rollups, a tenth of
        // the rows at a time.
        for (table, key, columns) in [
            ("samples", "rowid", "rowid"),
            ("rollup_1m", "(item, ts)", "item, ts"),
        ] {
            while self.size_bytes() - legacy_excess > self.cap_bytes && self.count(table) > 0 {
                let n = (self.count(table) / 10).max(1);
                self.conn
                    .execute(
                        &format!(
                            "DELETE FROM {table} WHERE {key} IN (SELECT {columns} FROM {table} ORDER BY ts LIMIT ?1)"
                        ),
                        params![n],
                    )
                    .map_err(err)?;
                // Freed pages count only after they are returned to the file.
                let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
                if self
                    .conn
                    .execute_batch("PRAGMA incremental_vacuum;")
                    .is_err()
                {
                    break;
                }
            }
        }
        Ok(())
    }

    /// `VACUUM`, run weekly when idle.
    pub fn vacuum(&mut self) -> io::Result<()> {
        self.conn.execute_batch("VACUUM;").map_err(err)
    }

    /// The raw samples in `[from, to)` as one series per item: the worst rank in each `bucket`-second
    /// span, as `(bucket start, rank)`, oldest first. Items sort by name.
    pub fn series(&self, from: i64, to: i64, bucket: i64) -> Vec<(String, Vec<(i64, i64)>)> {
        let bucket = bucket.max(1);
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT item, (ts/?3)*?3, MAX(rank) FROM samples WHERE ts>=?1 AND ts<?2
             GROUP BY item, ts/?3 ORDER BY item, ts/?3",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![from, to, bucket], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
        }) else {
            return Vec::new();
        };
        let mut out: Vec<(String, Vec<(i64, i64)>)> = Vec::new();
        for (item, ts, rank) in rows.flatten() {
            match out.last_mut() {
                Some((name, points)) if *name == item => points.push((ts, rank)),
                _ => out.push((item, vec![(ts, rank)])),
            }
        }
        out
    }

    /// The stored series in `[from, to)` as `(ts, item, state)`, oldest first; `item` filters to one.
    /// Raw samples serve a window within the raw retention, else the minute rollups (14 days), else
    /// the hour rollups.
    pub fn stored_series(
        &self,
        item: Option<&str>,
        from: i64,
        to: i64,
        now: i64,
    ) -> io::Result<Vec<(i64, String, String)>> {
        let age = now - from;
        let (table, state) = if age <= RAW_KEEP_SECS {
            ("samples", "state")
        } else if age <= MINUTE_KEEP_SECS {
            ("rollup_1m", "worst")
        } else {
            ("rollup_1h", "worst")
        };
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT ts, item, {state} FROM {table} WHERE ts>=?1 AND ts<?2
                 AND (?3 IS NULL OR item=?3) ORDER BY ts, item"
            ))
            .map_err(err)?;
        let rows = stmt
            .query_map(params![from, to, item], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(err)
    }

    /// The worst rank recorded for `item` in `[from, to)`, by raw samples (tests, `history`).
    pub fn samples_between(&self, item: &str, from: i64, to: i64) -> i64 {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM samples WHERE item=?1 AND ts>=?2 AND ts<?3",
                params![item, from, to],
                |r| r.get(0),
            )
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{State, Weight};

    use crate::fleet_alerts::{Class, Clock, Config, GROUP_SECS, Obs, Recipient, Timing};

    #[test]
    fn startup_waits_for_a_reader_before_switching_to_wal() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("monitor.sqlite");
        let reader = Connection::open(&db).unwrap();
        reader
            .execute_batch(
                "PRAGMA auto_vacuum=INCREMENTAL; CREATE TABLE fixture(id INTEGER);
                 BEGIN; SELECT id FROM fixture;",
            )
            .unwrap();
        let conn = Connection::open(&db).unwrap();
        // Exercise the immediate BUSY return, regardless of SQLite's default busy handler.
        conn.busy_timeout(Duration::ZERO).unwrap();

        let (result, opened) = std::sync::mpsc::channel();
        let opener = std::thread::spawn(move || {
            let mode = Store::init(conn).map(|store| {
                store
                    .conn()
                    .pragma_query_value(None, "journal_mode", |row| row.get::<_, String>(0))
                    .unwrap()
            });
            result.send(mode).unwrap();
        });
        let early = opened.recv_timeout(Duration::from_millis(350));
        drop(reader);
        opener.join().unwrap();
        let mode = early.unwrap_or_else(|_| opened.recv().unwrap());
        assert_eq!(mode.expect("opening the database after the reader exits"), "wal");
    }

    struct TestClock(u64);

    impl Clock for TestClock {
        fn now(&self) -> u64 {
            self.0
        }

        fn utc_offset_secs(&self) -> i64 {
            0
        }
    }

    fn red_backup() -> Obs {
        Obs {
            node: "node-b".into(),
            component: "backup".into(),
            red: true,
            class: Class::Critical,
            urgent: false,
            parent: None,
            reason: "backup overdue".into(),
        }
    }

    const ADMIN: Recipient<'static> = Recipient {
        id: "operator",
        timing: Timing::AtOnce,
    };

    #[test]
    fn a_broadcast_notice_reaches_every_recipient_and_a_full_outbox_refuses_it() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("monitor.sqlite");
        let mut store = Store::open(&db).unwrap();
        let notice = Notice {
            recipient: crate::fleet_alerts::BROADCAST,
            events: vec![crate::fleet_alerts::Event::notice("node", "public-web-certificate", "expired")],
        };
        store.enqueue_notice(100, &notice).unwrap();
        store.enqueue_notice(100, &notice).unwrap(); // same tick: one row
        for who in ["operator", "someone-else"] {
            let (batch, _) = Store::read_recipient_notices(&db, 0, who).unwrap();
            assert_eq!(batch.notices.len(), 1, "{who}");
            assert!(batch.notices[0].ring);
            assert_eq!(batch.notices[0].events[0].reason, "expired");
        }
        let empty = Notice { recipient: crate::fleet_alerts::BROADCAST, events: Vec::new() };
        assert!(store.enqueue_notice(101, &empty).is_err(), "a notice with no lines is refused");
    }

    #[test]
    fn a_full_outbox_refuses_a_broadcast_notice_and_keeps_nothing_of_it() {
        let mut store = Store::in_memory().unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO notice_outbox(ts, recipient, events) VALUES (1, 'filler', printf('%*s', ?1, ''))",
                [OUTBOX_CAP_BYTES + 4096],
            )
            .unwrap();
        assert_eq!(store.count("notice_outbox"), 1);
        let notice = Notice {
            recipient: crate::fleet_alerts::BROADCAST,
            events: vec![crate::fleet_alerts::Event::notice("node", "public-web-certificate", "expired")],
        };
        let refused = store.enqueue_notice(200, &notice).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::StorageFull);
        // The transaction was rolled back: the caller may retry once there is room.
        assert_eq!(store.count("notice_outbox"), 1);
    }

    #[test]
    fn a_notice_for_one_admin_is_not_read_by_another_but_a_broadcast_is_read_by_both() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("monitor.sqlite");
        let mut store = Store::open(&db).unwrap();
        let mine = Notice {
            recipient: "alice",
            events: vec![crate::fleet_alerts::Event::notice("node", "backup", "private")],
        };
        let all = Notice {
            recipient: crate::fleet_alerts::BROADCAST,
            events: vec![crate::fleet_alerts::Event::notice("node", "public-web-certificate", "shared")],
        };
        store.enqueue_notice(10, &mine).unwrap();
        store.enqueue_notice(11, &all).unwrap();
        let (alice, _) = Store::read_recipient_notices(&db, 0, "alice").unwrap();
        let reasons: Vec<_> = alice.notices.iter().map(|n| n.events[0].reason.as_str()).collect();
        assert_eq!(reasons, ["private", "shared"]);
        let (bob, _) = Store::read_recipient_notices(&db, 0, "bob").unwrap();
        let reasons: Vec<_> = bob.notices.iter().map(|n| n.events[0].reason.as_str()).collect();
        assert_eq!(reasons, ["shared"]);
    }

    #[test]
    fn a_private_notice_advances_only_its_recipients_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("monitor.sqlite");
        let mut store = Store::open(&db).unwrap();
        let notice = |recipient| Notice {
            recipient,
            events: vec![crate::fleet_alerts::Event::notice(
                "node", "backup", "complete",
            )],
        };
        store
            .enqueue_notice(1, &notice(crate::fleet_alerts::BROADCAST))
            .unwrap();
        let (shared, _) = Store::read_recipient_notices(&db, 0, "admin-b").unwrap();
        let shared_id = shared.latest.unwrap();
        store.enqueue_notice(2, &notice("admin-a")).unwrap();

        let (intended, _) = Store::read_recipient_notices(&db, shared_id, "admin-a").unwrap();
        assert_eq!(intended.notices.len(), 1);
        let private_id = intended.notices[0].id;
        assert!(private_id > shared_id);
        assert_eq!(intended.latest, Some(private_id));

        let (other, _) = Store::read_recipient_notices(&db, shared_id, "admin-b").unwrap();
        assert!(other.notices.is_empty());
        assert_eq!(other.latest, Some(shared_id));
    }

    #[cfg(unix)]
    #[test]
    fn new_and_upgraded_databases_keep_notice_files_owner_only() {
        use std::fs::{self, Permissions};
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), Permissions::from_mode(0o755)).unwrap();
        let db = dir.path().join("monitor.sqlite");
        let store = Store::open(&db).unwrap();
        let files = ["monitor.sqlite", "monitor.sqlite-wal", "monitor.sqlite-shm"];
        let mode = |file: &str| {
            fs::metadata(dir.path().join(file))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        for file in files {
            assert_eq!(mode(file), 0o600, "{file}");
            // Simulate an existing database and live sidecars made before the permission fix.
            fs::set_permissions(dir.path().join(file), Permissions::from_mode(0o644)).unwrap();
        }
        let reopened = Store::open(&db).unwrap();
        for file in files {
            assert_eq!(mode(file), 0o600, "{file}");
        }
        assert_eq!(reopened.count("notice_outbox"), 0);
        drop(store);
    }

    #[test]
    fn grouped_notice_rings_for_an_unacknowledged_red_after_an_acknowledged_red() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("monitor.sqlite");
        let mut store = Store::open(&db).unwrap();
        let mut alerts = Alerts::new(Config {
            enabled: true,
            ..Config::default()
        });
        let admins = [ADMIN];
        let noon = 12 * 3600;
        let red = [red_backup()];
        assert!(alerts.tick(&TestClock(noon), &red, &admins).is_empty());
        let tick = TestClock(noon + GROUP_SECS);
        let mut notices = alerts.tick(&tick, &[], &admins);
        let red = &mut notices[0].events;
        let mut lower_priority = red[0].clone();
        lower_priority.component = "registry".into();
        red[0].acked = true;
        red[0].ring = false;
        red.push(lower_priority);
        store
            .save_fleet_alerts_with_notices(&alerts, tick.0 as i64, &notices)
            .unwrap();

        let batch = Store::read_notices(&db, 0).unwrap();
        let notice = &batch.notices[0];
        assert!(notice.events[0].acked);
        assert!(!notice.events[0].ring);
        assert!(!notice.events[1].acked);
        assert!(notice.ring);
    }

    #[test]
    fn a_full_outbox_refuses_a_new_notice_and_keeps_what_it_holds() {
        let mut store = Store::in_memory().unwrap();
        let first = Notice {
            recipient: crate::fleet_alerts::BROADCAST,
            events: vec![crate::fleet_alerts::Event::notice("node", "public-web-certificate", "expiring")],
        };
        store.enqueue_notice(100, &first).unwrap();
        // A pre-upgrade backlog: the one stored row now fills the outbox past its cap.
        store
            .conn()
            .execute(
                "UPDATE notice_outbox SET events = events || printf('%*s', ?1, '')",
                [OUTBOX_CAP_BYTES * 3 / 4],
            )
            .unwrap();
        assert!(outbox_bytes(store.conn()).unwrap() > OUTBOX_CAP_BYTES);
        let second = Notice {
            recipient: crate::fleet_alerts::BROADCAST,
            events: vec![crate::fleet_alerts::Event::notice("node", "public-web-certificate", "expired")],
        };
        let error = store.enqueue_notice(200, &second).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::StorageFull);
        // The refused insert is rolled back: only the first row remains.
        assert_eq!(store.count("notice_outbox"), 1);
    }

    #[test]
    fn maintenance_protects_history_and_pending_notices_with_an_oversized_legacy_outbox() {
        let mut store = Store::in_memory()
            .unwrap()
            .with_cap(OUTBOX_CAP_BYTES + 1024 * 1024);
        let now = 12 * 3600;
        store
            .record(now - 120, &[item("backup", State::Ok)])
            .unwrap();
        let mut alerts = Alerts::new(Config {
            enabled: true,
            ..Config::default()
        });
        let admins = [ADMIN];
        assert!(
            alerts
                .tick(&TestClock(now as u64), &[red_backup()], &admins)
                .is_empty()
        );
        let tick = TestClock(now as u64 + GROUP_SECS);
        let notices = alerts.tick(&tick, &[], &admins);
        store
            .save_fleet_alerts_with_notices(&alerts, tick.0 as i64, &notices)
            .unwrap();
        let checkpoint = serde_json::to_string(&alerts.state).unwrap();
        // Simulate a pre-upgrade backlog. JSON permits trailing spaces and hence this remains
        // a readable pending notice. The index stores a copy of the large payload.
        store
            .conn()
            .execute(
                "UPDATE notice_outbox SET events = events || printf('%*s', ?1, '')",
                [OUTBOX_CAP_BYTES * 3 / 4],
            )
            .unwrap();
        assert!(outbox_bytes(store.conn()).unwrap() > store.cap_bytes);
        assert!(store.size_bytes() > store.cap_bytes);

        store.maintain(tick.0 as i64).unwrap();
        assert_eq!(store.sample_count(), 1);
        assert_eq!(store.count("rollup_1m"), 1);
        assert_eq!(store.count("notice_outbox"), 1);

        let morning = TestClock(86_400 + 8 * 3600);
        let digest = alerts.tick(&morning, &[red_backup()], &admins);
        assert_eq!(digest.len(), 1);
        assert_eq!(
            store
                .save_fleet_alerts_with_notices(&alerts, morning.0 as i64, &digest)
                .unwrap_err()
                .kind(),
            io::ErrorKind::StorageFull
        );
        assert_eq!(store.count("notice_outbox"), 1);
        let persisted = store
            .load_fleet_alerts(Config {
                enabled: true,
                ..Config::default()
            })
            .unwrap();
        assert_eq!(serde_json::to_string(&persisted.state).unwrap(), checkpoint);

        store
            .maintain(tick.0 as i64 + OUTBOX_KEEP_SECS + 1)
            .unwrap();
        assert_eq!(store.count("notice_outbox"), 0);
        store
            .save_fleet_alerts_with_notices(&alerts, morning.0 as i64, &digest)
            .unwrap();
        assert_eq!(store.count("notice_outbox"), 1);
    }

    #[test]
    fn notice_ids_stay_stable_across_restart() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("monitor.sqlite");
        let cfg = Config {
            enabled: true,
            ..Config::default()
        };
        let red = [red_backup()];
        let admins = [ADMIN];
        let noon = 12 * 3600;
        let first_page = TestClock(noon + GROUP_SECS);
        let mut store = Store::open(&db).unwrap();
        let mut alerts = store.load_fleet_alerts(cfg.clone()).unwrap();
        assert!(alerts.tick(&TestClock(noon), &red, &admins).is_empty());
        let notices = alerts.tick(&first_page, &[], &admins);
        assert_eq!(notices.len(), 1);
        store
            .save_fleet_alerts_with_notices(&alerts, first_page.0 as i64, &notices)
            .unwrap();
        let before = Store::read_notices(&db, 0).unwrap();
        assert_eq!(before.notices.len(), 1);
        let page_id = before.notices[0].id;
        assert_eq!(before.latest, Some(page_id));
        assert_eq!(before.notices[0].events[0].kind, Kind::Red);
        assert_eq!(before.notices[0].recipient, "operator");
        assert_eq!(before.notices[0].node, "node-b");
        assert_eq!(before.notices[0].severity, "critical");
        assert_eq!(before.notices[0].link, "/status");
        assert!(before.notices[0].text.contains("backup"));
        drop(store);

        let mut store = Store::open(&db).unwrap();
        let mut alerts = store.load_fleet_alerts(cfg).unwrap();
        assert!(alerts.tick(&first_page, &red, &admins).is_empty());
        // Retrying the committed write after reopening also keeps a single copy.
        store
            .save_fleet_alerts_with_notices(&alerts, first_page.0 as i64, &notices)
            .unwrap();
        let reopened = Store::read_notices(&db, 0).unwrap();
        assert_eq!(
            serde_json::to_value(reopened).unwrap(),
            serde_json::to_value(before).unwrap()
        );
        assert!(
            Store::read_notices(&db, page_id)
                .unwrap()
                .notices
                .is_empty()
        );

        let morning = TestClock(86_400 + 8 * 3600);
        let digest = alerts.tick(&morning, &red, &admins);
        assert_eq!(digest.len(), 1);
        store
            .save_fleet_alerts_with_notices(&alerts, morning.0 as i64, &digest)
            .unwrap();
        drop(store);

        let after = Store::read_notices(&db, page_id).unwrap();
        assert_eq!(after.notices.len(), 1);
        let digest = &after.notices[0];
        assert_eq!(digest.events[0].kind, Kind::MorningFirst);
        assert_eq!(digest.events[0].day, 2);
        assert!(digest.id > page_id);
        assert_eq!(after.latest, Some(digest.id));
        assert_eq!(Store::read_notices(&db, 0).unwrap().notices[0].id, page_id);
    }

    #[test]
    fn failed_enqueue_rolls_back_both_the_outbox_and_checkpoint() {
        let mut store = Store::in_memory().unwrap();
        let mut alerts = Alerts::new(Config {
            enabled: true,
            ..Config::default()
        });
        let admins = [ADMIN];
        let noon = 12 * 3600;
        assert!(
            alerts
                .tick(&TestClock(noon), &[red_backup()], &admins)
                .is_empty()
        );
        let tick = TestClock(noon + GROUP_SECS);
        let mut notices = alerts.tick(&tick, &[], &admins);
        assert_eq!(notices.len(), 1);
        notices.push(Notice {
            recipient: "second",
            events: Vec::new(),
        });

        assert!(
            store
                .save_fleet_alerts_with_notices(&alerts, tick.0 as i64, &notices)
                .is_err()
        );
        assert_eq!(store.count("notice_outbox"), 0);
        assert_eq!(store.count("fleet_alert_state"), 0);
    }

    #[test]
    fn notice_poll_leaves_missing_and_older_stores_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("monitor.sqlite");
        let empty = Store::read_notices(&db, 0).unwrap();
        assert!(empty.notices.is_empty());
        assert_eq!(empty.latest, None);
        assert!(!db.exists());

        let old_store = Connection::open(&db).unwrap();
        old_store
            .execute_batch(
                "CREATE TABLE fleet_alert_state(id INTEGER PRIMARY KEY, snapshot TEXT NOT NULL);",
            )
            .unwrap();
        assert!(Store::read_notices(&db, 0).unwrap().notices.is_empty());
        let schema_count: i64 = old_store
            .query_row("SELECT COUNT(*) FROM sqlite_schema", [], |row| row.get(0))
            .unwrap();
        assert_eq!(schema_count, 1);
    }

    #[test]
    fn notice_poll_waits_briefly_for_a_locked_store() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("monitor.sqlite");
        let writer = Connection::open(&db).unwrap();
        writer
            .execute_batch("CREATE TABLE fixture (id INTEGER); BEGIN EXCLUSIVE;")
            .unwrap();

        let start = std::time::Instant::now();
        let Err(error) = Store::read_recipient_notices(&db, 0, "7") else {
            panic!("an exclusive database lock must block the poll");
        };
        let elapsed = start.elapsed();
        assert!(error.to_string().contains("database is locked"), "{error}");
        assert!(elapsed >= Duration::from_millis(100), "returned after {elapsed:?}");
        assert!(elapsed < Duration::from_secs(3), "returned after {elapsed:?}");
    }

    fn item(name: &str, state: State) -> Item {
        Item::new(name, state, Weight::Item, "d")
    }

    #[test]
    fn series_gives_the_worst_rank_per_bucket_for_each_item() {
        let mut store = Store::in_memory().unwrap();
        store.record(100, &[item("a", State::Ok), item("b", State::Ok)]).unwrap();
        store.record(110, &[item("a", State::Down)]).unwrap();
        store.record(130, &[item("a", State::Ok)]).unwrap();
        let series = store.series(0, 1000, 60);
        assert_eq!(series.len(), 2);
        assert_eq!(series[0].0, "a");
        assert_eq!(series[0].1.len(), 2);
        assert!(series[0].1[0].1 > series[0].1[1].1, "the down sample wins its bucket");
        assert_eq!(series[1].1.len(), 1);
        assert!(store.series(2000, 3000, 60).is_empty());
    }

    #[test]
    fn raw_samples_older_than_48_hours_are_gone_after_maintain() {
        let mut s = Store::in_memory().unwrap();
        let now = 10 * 86400;
        s.record(now - RAW_KEEP_SECS - 10, &[item("a", State::Ok)])
            .unwrap();
        s.record(now - 60, &[item("a", State::Ok)]).unwrap();
        s.maintain(now).unwrap();
        assert_eq!(s.sample_count(), 1);
        // The old sample was rolled up before it was pruned.
        assert!(s.count("rollup_1m") >= 1);
    }

    #[test]
    fn rollup_keeps_the_worst_state_of_the_minute_and_hour() {
        let mut s = Store::in_memory().unwrap();
        let t = 7200;
        s.record(t + 1, &[item("a", State::Ok)]).unwrap();
        s.record(t + 20, &[item("a", State::Down)]).unwrap();
        s.record(t + 61, &[item("a", State::Degraded)]).unwrap();
        s.rollup(t + 7200).unwrap();
        let (n, worst): (i64, String) = s
            .conn
            .query_row("SELECT n, worst FROM rollup_1m WHERE ts=?1", [t], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((n, worst.as_str()), (2, "down"));
        let (n, worst): (i64, String) = s
            .conn
            .query_row("SELECT n, worst FROM rollup_1h WHERE ts=?1", [t], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((n, worst.as_str()), (3, "down"));
    }

    #[test]
    fn stored_series_returns_the_window_oldest_first_and_filters_by_item() {
        let mut s = Store::in_memory().unwrap();
        s.record(100, &[item("a", State::Ok), item("b", State::Down)])
            .unwrap();
        s.record(200, &[item("a", State::Degraded)]).unwrap();
        let all = s.stored_series(None, 0, 1000, 300).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].0, 100);
        let a = s.stored_series(Some("a"), 150, 1000, 300).unwrap();
        assert_eq!(a, vec![(200, "a".to_string(), "degraded".to_string())]);
    }

    #[test]
    fn the_current_minute_is_not_rolled_up_yet() {
        let mut s = Store::in_memory().unwrap();
        s.record(125, &[item("a", State::Ok)]).unwrap();
        s.rollup(130).unwrap();
        assert_eq!(s.count("rollup_1m"), 0);
        s.rollup(190).unwrap();
        assert_eq!(s.count("rollup_1m"), 1);
    }

    #[test]
    fn the_cap_drops_oldest_raw_samples_first() {
        let dir = std::env::temp_dir().join(format!("rnm-cap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Store::open(&dir.join("m.sqlite"))
            .unwrap()
            .with_cap(200 * 1024);
        let now = 100_000;
        for i in 0..3000 {
            s.record(
                now - 3000 + i,
                &[item("a", State::Ok), item("b", State::Ok)],
            )
            .unwrap();
        }
        s.maintain(now).unwrap();
        assert!(s.size_bytes() <= 200 * 1024, "{}", s.size_bytes());
        assert!(s.sample_count() < 6000);
        // The newest survive.
        assert_eq!(s.samples_between("a", now - 10, now), 10);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn thirty_days_at_the_section_3_intervals_stay_far_below_the_cap() {
        // 6 h of raw samples (a quarter of the 48 h kept, so the size is checked times four) at
        // 10/15/60/300 s for ~25 items, then 30 days of minute rollups for
        // the same items, generated in SQL (a real month of inserts would take hours).
        let dir = std::env::temp_dir().join(format!("rnm-size-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.sqlite");
        let mut s = Store::open(&path).unwrap();
        let now: i64 = 40 * 86400;
        let groups: [(i64, usize); 4] = [(15, 3), (10, 4), (60, 12), (300, 6)];
        for (every, count) in groups {
            let items: Vec<Item> = (0..count)
                .map(|i| item(&format!("g{every}_{i}"), State::Ok))
                .collect();
            let mut t = now - 6 * 3600;
            while t < now {
                s.record(t, &items).unwrap();
                t += every;
            }
        }
        s.conn
            .execute(
                "WITH RECURSIVE m(ts) AS (SELECT ?1 UNION ALL SELECT ts+60 FROM m WHERE ts < ?2),
                 k(k) AS (SELECT 1 UNION ALL SELECT k+1 FROM k WHERE k < 25)
                 INSERT OR REPLACE INTO rollup_1m SELECT ts, 'item' || k, 4, 'ok', 0 FROM m, k",
                params![now - 30 * 86400, now],
            )
            .unwrap();
        s.maintain(now).unwrap();
        s.conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
        let size = std::fs::metadata(&path).unwrap().len() as i64;
        let rollups = s.count("rollup_1m");
        assert!(rollups > 0);
        assert!(size * 4 < CAP_BYTES, "{size}");
        assert_eq!(s.samples_between("g15_0", 0, now - 6 * 3600), 0);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_full_outbox_refuses_a_new_notice_and_stores_nothing_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("monitor.sqlite");
        let mut store = Store::open(&db).unwrap();
        let first = Notice {
            recipient: crate::fleet_alerts::BROADCAST,
            events: vec![crate::fleet_alerts::Event::notice("node", "public-web-certificate", "expired")],
        };
        store.enqueue_notice(100, &first).unwrap();
        // A backlog of trailing spaces keeps the row valid JSON and fills the cap.
        store
            .conn()
            .execute(
                "UPDATE notice_outbox SET events = events || printf('%*s', ?1, '')",
                [OUTBOX_CAP_BYTES],
            )
            .unwrap();
        let second = Notice {
            recipient: crate::fleet_alerts::BROADCAST,
            events: vec![crate::fleet_alerts::Event::notice("node", "public-web-certificate", "renewed")],
        };
        let err = store.enqueue_notice(200, &second).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::StorageFull);
        assert_eq!(store.count("notice_outbox"), 1, "the refused notice was rolled back");
    }

    #[test]
    fn a_recipients_feed_skips_other_admins_notices_but_keeps_broadcasts_and_honours_the_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("monitor.sqlite");
        let mut store = Store::open(&db).unwrap();
        let note = |recipient, reason| Notice {
            recipient,
            events: vec![crate::fleet_alerts::Event::notice("node", "c", reason)],
        };
        store.enqueue_notice(1, &note("recipient-1", "for-recipient-1")).unwrap();
        store.enqueue_notice(2, &note(crate::fleet_alerts::BROADCAST, "for-all")).unwrap();
        store.enqueue_notice(3, &note("recipient-2", "for-recipient-2")).unwrap();
        let reasons = |who: &str, after: i64| -> Vec<String> {
            let (batch, _) = Store::read_recipient_notices(&db, after, who).unwrap();
            batch.notices.iter().map(|n| n.events[0].reason.clone()).collect()
        };
        assert_eq!(reasons("recipient-1", 0), ["for-recipient-1", "for-all"]);
        assert_eq!(reasons("recipient-2", 0), ["for-all", "for-recipient-2"]);
        assert_eq!(reasons("recipient-3", 0), ["for-all"]);
        // Row ids are 1, 2, 3: a cursor past the broadcast leaves only what follows it.
        assert_eq!(reasons("recipient-1", 2), Vec::<String>::new());
        assert_eq!(reasons("recipient-2", 2), ["for-recipient-2"]);
    }
}
