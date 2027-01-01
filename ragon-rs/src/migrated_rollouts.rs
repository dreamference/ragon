//! Repair only the session databases named in the original carry-over receipt.
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use codex_protocol::ThreadId;
use codex_rollout::WriterLockCoordinator;
use rusqlite::{Connection, ErrorCode, OpenFlags, TransactionBehavior, params};

const DONE: &str = ".migrated-rollout-paths-v1";

pub(super) fn repair(old: &Path, home: &Path, published: &Path) {
    if home.join(DONE).exists() || !home.join(super::MIGRATION_MARKER).is_file() {
        return;
    }
    let result = if home == published && home.is_symlink() {
        fs::canonicalize(home)
            .map_err(anyhow::Error::from)
            .and_then(|resolved| {
                if let Ok(source) = fs::canonicalize(old) {
                    ensure!(
                        !resolved.starts_with(source),
                        "home link points into the former home"
                    );
                }
                repair_databases(old, &resolved, &resolved)
            })
    } else {
        repair_databases(old, home, published)
    };
    if let Err(err) = result {
        eprintln!(
            "ragon: session path repair will retry for {}. {err}",
            old.display()
        );
    }
}

pub(super) fn repair_databases(old: &Path, home: &Path, published: &Path) -> Result<()> {
    check_directory(home)?;
    let receipt = home.join(super::MIGRATION_MARKER);
    check_file(&receipt)?;
    let mut lock = OpenOptions::new().read(true).write(true).open(receipt)?;
    lock.lock()?;
    if home.join(DONE).exists() {
        return Ok(());
    }
    let mut text = String::new();
    lock.read_to_string(&mut text)?;
    let mut lines = text.lines();
    if lines.next() != Some(format!("from {}", old.display()).as_str()) {
        mark_done(home)?;
        eprintln!("ragon: session paths unchanged: the recorded import source is unknown.");
        return Ok(());
    }
    let first_import = home != published;
    // Keep the receipt and stored path prefix as written. Resolve only the source root for
    // comparison, leaving all checks on directories and files below it in place.
    let resolved_source = if first_import && old.is_symlink() {
        fs::canonicalize(old).ok()
    } else {
        None
    };
    let source = resolved_source.as_deref().unwrap_or(old);
    let mut writer_busy = false;
    let writers = Arc::new(WriterLockCoordinator::new(home));
    for name in lines.filter(|s| s.starts_with("state_") && s.ends_with(".sqlite")) {
        ensure!(
            Path::new(name).file_name() == Some(name.as_ref()),
            "invalid database name"
        );
        let path = home.join(name);
        let files = database_files(home, name);
        if first_import && has_nonregular_file(&files)? {
            set_aside_database(home, &files, name, "database or journal is not a regular file")?;
            continue;
        }
        if !check_if_present(&path)? {
            continue;
        }
        for sidecar in &files[1..] {
            check_if_present(sidecar)?;
        }
        match repair_database(&path, old, source, home, published, &writers) {
            Ok(DatabaseRepair::Complete) => {}
            Ok(DatabaseRepair::WriterBusy) => writer_busy = true,
            Ok(DatabaseRepair::MissingThreads) if first_import => {
                set_aside_database(home, &files, name, "database has no threads table")?;
            }
            Ok(DatabaseRepair::MissingThreads) => anyhow::bail!("database has no threads table"),
            Err(err) if first_import && is_damaged_database(&err) => {
                set_aside_database(home, &files, name, &err.to_string())?;
            }
            Err(err) => return Err(err),
        }
    }
    if writer_busy {
        return Ok(());
    }
    mark_done(home)
}

fn database_files(home: &Path, name: &str) -> [PathBuf; 4] {
    ["", "-wal", "-shm", "-journal"].map(|suffix| home.join(format!("{name}{suffix}")))
}

fn has_nonregular_file(files: &[PathBuf]) -> Result<bool> {
    for file in files {
        match fs::symlink_metadata(file) {
            Ok(meta) if !meta.is_file() => return Ok(true),
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(false)
}

/// Work only on the private staging copy. Keep the whole family together and out of the
/// active database paths so startup can open healthy databases or create a fresh one.
fn set_aside_database(home: &Path, files: &[PathBuf], name: &str, reason: &str) -> Result<()> {
    let saved = home.join("unreadable-imported-databases");
    super::create_private_dir(&saved)?;
    for file in files {
        let destination = saved.join(file.file_name().context("missing database filename")?);
        match fs::rename(file, destination) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
    }
    eprintln!("ragon: kept imported database {name} in unreadable-imported-databases. {reason}");
    Ok(())
}

fn is_damaged_database(err: &anyhow::Error) -> bool {
    matches!(
        err.downcast_ref::<rusqlite::Error>()
            .and_then(rusqlite::Error::sqlite_error_code),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    )
}

enum DatabaseRepair {
    Complete,
    WriterBusy,
    MissingThreads,
}

fn repair_database(
    path: &Path,
    old: &Path,
    source: &Path,
    home: &Path,
    published: &Path,
    writers: &Arc<WriterLockCoordinator>,
) -> Result<DatabaseRepair> {
    let mut writer_busy = false;
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.busy_timeout(Duration::from_millis(250))?;
    let (has_threads, named): (bool, bool) = db.query_row(
        "SELECT count(*) > 0, coalesce(max(name='name'), 0) FROM pragma_table_info('threads')",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if !has_threads {
        return Ok(DatabaseRepair::MissingThreads);
    }
    let query = if named {
        "SELECT id, rollout_path, coalesce(nullif(name,''),title) FROM threads"
    } else {
        "SELECT id, rollout_path, title FROM threads"
    };
    let skipped: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='rollout_migration_skipped_rollouts')",
        [], |r| r.get(0),
    )?;
    let entries = db
        .prepare(query)?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, stored, title) in entries {
        let stored_path = Path::new(&stored);
        let Ok(relative) = stored_path
            .strip_prefix(old)
            .or_else(|_| stored_path.strip_prefix(source))
        else {
            continue;
        };
        if !matches!(relative.components().next(), Some(Component::Normal(root))
            if root == "sessions" || root == "archived_sessions")
        {
            continue;
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM threads WHERE id=?1 AND rollout_path=?2)",
            params![id, stored],
            |r| r.get(0),
        )?;
        if !current {
            continue;
        }
        let copied = published.join(relative);
        let result = if home == published {
            reconcile(old, home, relative, &id, writers).map(Some)
        } else {
            verify_first_copy(source, home, relative, &id).map(|()| None)
        };
        match result {
            Ok(_ownership) => {
                tx.execute(
                    "UPDATE threads SET rollout_path=?1 WHERE id=?2 AND rollout_path=?3",
                    params![
                        copied.to_str().context("non-Unicode rollout path")?,
                        id,
                        stored
                    ],
                )?;
                if skipped {
                    // Relative entries already resolve against the active home.
                    tx.execute(
                        "DELETE FROM rollout_migration_skipped_rollouts WHERE rollout_path=?1",
                        [&stored],
                    )?;
                }
                tx.commit()?;
            }
            Err(reason) => {
                if reason
                    .downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::WouldBlock)
                {
                    writer_busy = true;
                    continue;
                }
                if let Some(io) = reason.downcast_ref::<io::Error>()
                    && matches!(
                        io.kind(),
                        io::ErrorKind::StorageFull
                            | io::ErrorKind::FileTooLarge
                            | io::ErrorKind::Interrupted
                    )
                {
                    return Err(reason);
                }
                let advice = if old.exists() {
                    "; keep that folder"
                } else {
                    ""
                };
                eprintln!(
                    "ragon: session {title:?} ({id}) still uses {}{advice}. {reason}",
                    old.display()
                );
            }
        }
    }
    if writer_busy {
        Ok(DatabaseRepair::WriterBusy)
    } else {
        Ok(DatabaseRepair::Complete)
    }
}

fn mark_done(home: &Path) -> Result<()> {
    let _done = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(home.join(DONE))?;
    Ok(())
}

fn check_directory(path: &Path) -> Result<()> {
    ensure!(
        fs::symlink_metadata(path)?.is_dir(),
        "expected directory {}",
        path.display()
    );
    Ok(())
}

fn check_file(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(meta.is_file(), "expected regular file {}", path.display());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(meta.nlink() == 1, "shared file {}", path.display());
    }
    Ok(())
}

fn check_if_present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => {
            check_file(path)?;
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// A plain path in the database may refer to a rollout compressed since it was indexed.
fn representation(root: &Path, relative: &Path) -> Result<PathBuf> {
    check_directory(root)?;
    let mut path = root.to_owned();
    for component in relative
        .parent()
        .context("missing rollout directory")?
        .components()
    {
        let Component::Normal(name) = component else {
            anyhow::bail!("invalid rollout directory")
        };
        path.push(name);
        check_directory(&path)?;
    }
    path.push(relative.file_name().context("missing rollout filename")?);
    if path.extension().is_some_and(|ext| ext == "zst") {
        path.set_extension("");
    }
    ensure!(
        path.extension().is_some_and(|ext| ext == "jsonl"),
        "unknown rollout format"
    );
    if check_if_present(&path)? {
        return Ok(path);
    }
    path.set_extension("jsonl.zst");
    check_file(&path)?;
    Ok(path)
}

fn reader(path: &Path) -> Result<Box<dyn BufRead>> {
    let file = File::open(path)?;
    if path.extension().is_some_and(|ext| ext == "zst") {
        Ok(Box::new(BufReader::new(zstd::Decoder::new(file)?)))
    } else {
        Ok(Box::new(BufReader::new(file)))
    }
}

fn verify_id(path: &Path, id: &str) -> Result<()> {
    let mut line = Vec::new();
    reader(path)?.take(16 << 20).read_until(b'\n', &mut line)?;
    let meta: serde_json::Value = serde_json::from_slice(&line)?;
    ensure!(
        meta["type"] == "session_meta" && meta["payload"]["id"].as_str() == Some(id),
        "rollout does not identify this session"
    );
    Ok(())
}

/// Returns true for equality. On a strict prefix, the old reader still has the remaining bytes.
fn compare(old: &mut dyn BufRead, local: &mut dyn BufRead) -> Result<bool> {
    loop {
        let left = old.fill_buf()?;
        let right = local.fill_buf()?;
        if right.is_empty() {
            return Ok(left.is_empty());
        }
        let n = left.len().min(right.len());
        ensure!(n > 0 && left[..n] == right[..n], "the two histories differ");
        old.consume(n);
        local.consume(n);
    }
}

/// A first import may have stopped mid-file or raced a growing source.
fn verify_first_copy(old: &Path, home: &Path, relative: &Path, id: &str) -> Result<()> {
    let source = representation(old, relative)?;
    let dest = representation(home, relative)?;
    let before = stamp(&source)?;
    verify_id(&dest, id)?;
    let mut original = BufReader::new(File::open(&source)?);
    let mut copied = BufReader::new(File::open(&dest)?);
    ensure!(
        compare(&mut original, &mut copied)? && before == stamp(&source)?,
        "the first copy differs from its source"
    );
    Ok(())
}

fn stamp(path: &Path) -> io::Result<(u64, std::time::SystemTime)> {
    let meta = fs::metadata(path)?;
    Ok((meta.len(), meta.modified()?))
}

/// Keep existing source writers out while taking a snapshot. Opening their files read-only
/// avoids creating a lock directory or cleaning stale locks in the former home.
fn source_locks(old: &Path, thread: ThreadId) -> Result<Vec<File>> {
    let dir = old.join("thread-writer-locks");
    if !dir.try_exists()? {
        return Ok(Vec::new());
    }
    check_directory(&dir)?;
    let mut held = Vec::new();
    for path in [
        dir.join(".coordination.lock"),
        dir.join(format!("{thread}.lock")),
    ] {
        if check_if_present(&path)? {
            let file = File::open(path)?;
            file.try_lock().map_err(io::Error::from)?;
            held.push(file);
        }
    }
    Ok(held)
}

fn reconcile(
    old: &Path,
    home: &Path,
    relative: &Path,
    id: &str,
    writers: &Arc<WriterLockCoordinator>,
) -> Result<(codex_rollout::WriterLockGuard, Vec<File>)> {
    let thread = ThreadId::from_string(id)?;
    let source = representation(old, relative)?;
    let dest = representation(home, relative)?;
    let lock_dir = home.join("thread-writer-locks");
    if lock_dir.try_exists()? {
        check_directory(&lock_dir)?;
        check_if_present(&lock_dir.join(".coordination.lock"))?;
        check_if_present(&lock_dir.join(format!("{thread}.lock")))?;
    }
    let guard = writers.acquire(thread)?;
    let source_guards = source_locks(old, thread)?;
    let before = (stamp(&source)?, stamp(&dest)?);
    verify_id(&dest, id)?;
    verify_id(&source, id)?;
    let equal = compare(reader(&source)?.as_mut(), reader(&dest)?.as_mut())?;
    if !equal {
        let mut temporary = tempfile::NamedTempFile::new_in(dest.parent().context("no parent")?)?;
        let mut input = reader(&source)?;
        if dest.extension().is_some_and(|ext| ext == "zst") {
            let mut encoder = zstd::Encoder::new(temporary.as_file_mut(), 3)?;
            io::copy(&mut input, &mut encoder)?;
            encoder.finish()?;
        } else {
            io::copy(&mut input, temporary.as_file_mut())?;
        }
        temporary.flush()?;
        temporary.as_file().sync_all()?;
        ensure!(
            before == (stamp(&source)?, stamp(&dest)?),
            "history changed during repair"
        );
        temporary.persist(&dest)?;
        #[cfg(unix)]
        File::open(dest.parent().context("no parent")?)?.sync_all()?;
    } else {
        ensure!(
            before == (stamp(&source)?, stamp(&dest)?),
            "history changed during repair"
        );
    }
    Ok((guard, source_guards))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_first_copy_preserves_source_row() -> Result<()> {
        // Run the real repair in a child to count its user-facing notices over two starts.
        const FIXTURE: &str = "RAGON_TEST_FIRST_COPY";
        if let Some(root) = std::env::var_os(FIXTURE) {
            let root = PathBuf::from(root);
            let old = root.join("old");
            let stage = root.join("stage");
            let published = root.join("new");
            repair(&old, &stage, &published);
            fs::rename(stage, &published)?;
            repair(&old, &published, &published);
            return Ok(());
        }
        let mut failures = Vec::new();
        for growing in [false, true] {
            let temp = tempfile::tempdir()?;
            let old = temp.path().join("old");
            let stage = temp.path().join("stage");
            let id = ThreadId::new().to_string();
            let relative = PathBuf::from("sessions").join(format!("rollout-{id}.jsonl"));
            let source = old.join(&relative);
            let local = stage.join(&relative);
            fs::create_dir_all(source.parent().unwrap())?;
            fs::create_dir_all(local.parent().unwrap())?;
            let header = format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\"}}}}\n");
            let turn = b"{\"type\":\"event_msg\"}\n";
            fs::write(&source, &header)?;
            if growing {
                fs::copy(&source, &local)?;
                OpenOptions::new()
                    .append(true)
                    .open(&source)?
                    .write_all(turn)?;
            } else {
                OpenOptions::new()
                    .append(true)
                    .open(&source)?
                    .write_all(turn)?;
                let mut dest = File::create(&local)?;
                io::copy(
                    &mut File::open(&source)?.take(header.len() as u64 + 4),
                    &mut dest,
                )?;
            }
            let original = fs::read(&source)?;
            let partial = fs::read(&local)?;
            let db = Connection::open(stage.join("state_5.sqlite"))?;
            db.execute_batch(
                "CREATE TABLE threads(id TEXT PRIMARY KEY, title TEXT, rollout_path TEXT)",
            )?;
            db.execute(
                "INSERT INTO threads VALUES(?1,'partial copy',?2)",
                params![id, source.to_str()],
            )?;
            drop(db);
            fs::write(
                stage.join(super::super::MIGRATION_MARKER),
                format!("from {}\nstate_5.sqlite\n", old.display()),
            )?;
            let output = std::process::Command::new(std::env::current_exe()?)
                .args(["incomplete_first_copy_preserves_source_row", "--nocapture"])
                .env(FIXTURE, temp.path())
                .output()?;
            assert!(output.status.success());
            let notice = String::from_utf8(output.stderr)?;
            let published = temp.path().join("new");
            let db = Connection::open(published.join("state_5.sqlite"))?;
            let row: String = db.query_row("SELECT rollout_path FROM threads", [], |r| r.get(0))?;
            if Path::new(&row) != source
                || notice.matches(&id).count() != 1
                || !notice.contains("partial copy")
                || !notice.contains(old.to_str().unwrap())
                || fs::read(&source)? != original
                || fs::read(published.join(&relative))? != partial
            {
                failures.push((growing, row, notice));
            }
        }
        assert!(failures.is_empty(), "{failures:?}");
        Ok(())
    }

    #[test]
    fn archived_compressed_rollout_survives_a_failed_database_commit() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let old = temp.path().join("old");
        let home = temp.path().join("new");
        for root in [&old, &home] {
            fs::create_dir_all(root.join("archived_sessions"))?;
        }
        let id = ThreadId::new().to_string();
        let relative = PathBuf::from("archived_sessions").join(format!("rollout-{id}.jsonl"));
        let selected = old.join(&relative);
        let prefix = format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\"}}}}\n");
        let advanced = format!("{prefix}{{\"type\":\"event_msg\",\"payload\":{{}}}}\n");
        let original = zstd::encode_all(advanced.as_bytes(), 3)?;
        let local = home.join(&relative).with_extension("jsonl.zst");
        fs::write(selected.with_extension("jsonl.zst"), &original)?;
        fs::write(&local, zstd::encode_all(prefix.as_bytes(), 3)?)?;
        let db = Connection::open(home.join("state_5.sqlite"))?;
        db.execute_batch("CREATE TABLE threads(id TEXT PRIMARY KEY, title TEXT, rollout_path TEXT);
            CREATE TRIGGER interrupted BEFORE UPDATE ON threads BEGIN SELECT RAISE(ABORT,'stopped'); END;")?;
        db.execute(
            "INSERT INTO threads VALUES(?1,'archived',?2)",
            params![id, selected.to_str()],
        )?;
        fs::write(
            home.join(super::super::MIGRATION_MARKER),
            format!("from {}\nstate_5.sqlite\n", old.display()),
        )?;
        assert!(repair_databases(&old, &home, &home).is_err());
        assert_eq!(fs::read(selected.with_extension("jsonl.zst"))?, original);
        assert_eq!(zstd::decode_all(File::open(&local)?)?, advanced.as_bytes());
        let path = || {
            db.query_row("SELECT rollout_path FROM threads", [], |r| {
                r.get::<_, String>(0)
            })
        };
        assert_eq!(Path::new(&path()?), selected);
        assert!(!home.join(DONE).exists());
        db.execute_batch("DROP TRIGGER interrupted")?;
        repair_databases(&old, &home, &home)?;
        assert_eq!(Path::new(&path()?), home.join(relative));
        Ok(())
    }
}
