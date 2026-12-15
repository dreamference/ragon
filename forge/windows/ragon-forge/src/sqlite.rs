//! The database snapshot in a backup set: SQLite's own backup API reads a consistent copy while
//! Forgejo keeps writing in WAL mode (the Linux nodes do the same with Python's `Connection.backup`).

use std::ffi::CString;
use std::path::Path;
use std::ptr;

use libsqlite3_sys as ffi;

struct Db(*mut ffi::sqlite3);

impl Drop for Db {
    fn drop(&mut self) {
        // SAFETY: the handle came from sqlite3_open_v2 and is closed once.
        unsafe {
            ffi::sqlite3_close(self.0);
        }
    }
}

fn open(path: &Path, flags: i32) -> Result<Db, String> {
    let name = CString::new(path.to_string_lossy().as_bytes()).map_err(|_| "a NUL in the database path".to_string())?;
    let mut handle = ptr::null_mut();
    // SAFETY: valid C string and out-pointer; the handle is wrapped at once so it is always closed.
    let rc = unsafe { ffi::sqlite3_open_v2(name.as_ptr(), &mut handle, flags, ptr::null()) };
    let db = Db(handle);
    if rc != ffi::SQLITE_OK {
        return Err(format!("cannot open {}: SQLite error {rc}", path.display()));
    }
    Ok(db)
}

/// Copies the live database at `source` into a new file `target`. On failure no target is left.
pub fn snapshot(source: &Path, target: &Path) -> Result<(), String> {
    let result = (|| {
        let live = open(source, ffi::SQLITE_OPEN_READONLY)?;
        let copy = open(target, ffi::SQLITE_OPEN_READWRITE | ffi::SQLITE_OPEN_CREATE)?;
        let main = c"main";
        // SAFETY: both handles are open; the backup object is finished before they close.
        unsafe {
            let backup = ffi::sqlite3_backup_init(copy.0, main.as_ptr(), live.0, main.as_ptr());
            if backup.is_null() {
                return Err(format!("the snapshot could not start: SQLite error {}", ffi::sqlite3_errcode(copy.0)));
            }
            let step = ffi::sqlite3_backup_step(backup, -1);
            let finish = ffi::sqlite3_backup_finish(backup);
            if step != ffi::SQLITE_DONE || finish != ffi::SQLITE_OK {
                return Err(format!("the snapshot failed: SQLite step {step}, finish {finish}"));
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(target);
    }
    result
}

/// Runs SQL on a database (tests, and checks that a restored database opens).
pub fn execute(database: &Path, sql: &str) -> Result<(), String> {
    let db = open(database, ffi::SQLITE_OPEN_READWRITE | ffi::SQLITE_OPEN_CREATE)?;
    let text = CString::new(sql).map_err(|_| "a NUL in the SQL".to_string())?;
    // SAFETY: open handle, valid C string, no callback.
    let rc = unsafe { ffi::sqlite3_exec(db.0, text.as_ptr(), None, ptr::null_mut(), ptr::null_mut()) };
    if rc == ffi::SQLITE_OK { Ok(()) } else { Err(format!("SQLite error {rc}")) }
}

/// The integrity check's verdict ("ok" for a sound database).
pub fn integrity(database: &Path) -> Result<String, String> {
    let db = open(database, ffi::SQLITE_OPEN_READONLY)?;
    let sql = c"PRAGMA integrity_check";
    let mut stmt = ptr::null_mut();
    // SAFETY: open handle; the statement is finalized before returning.
    unsafe {
        if ffi::sqlite3_prepare_v2(db.0, sql.as_ptr(), -1, &mut stmt, ptr::null_mut()) != ffi::SQLITE_OK {
            return Err("the integrity check could not run".into());
        }
        let verdict = if ffi::sqlite3_step(stmt) == ffi::SQLITE_ROW {
            let text = ffi::sqlite3_column_text(stmt, 0);
            if text.is_null() {
                String::new()
            } else {
                std::ffi::CStr::from_ptr(text.cast()).to_string_lossy().into_owned()
            }
        } else {
            String::new()
        };
        ffi::sqlite3_finalize(stmt);
        Ok(verdict)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_of_a_wal_database_is_whole_and_sound() {
        let dir = tempfile::tempdir().unwrap();
        let live = dir.path().join("forgejo.db");
        execute(&live, "PRAGMA journal_mode=WAL; CREATE TABLE repository(id INTEGER, name TEXT); INSERT INTO repository VALUES (1,'a'),(2,'b');").unwrap();
        let copy = dir.path().join("copy.db");
        snapshot(&live, &copy).unwrap();
        assert_eq!(integrity(&copy).unwrap(), "ok");
        execute(&copy, "INSERT INTO repository VALUES (3,'c')").unwrap();
    }

    #[test]
    fn a_failed_snapshot_leaves_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().join("copy.db");
        assert!(snapshot(&dir.path().join("absent.db"), &copy).is_err());
        assert!(!copy.exists());
    }
}
