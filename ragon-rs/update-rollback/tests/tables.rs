//! The stores that have no number for their format: a fingerprint of their tables says whether a version
//! reads them (§6 of the spec, tracker #6909). The databases here are SQLite's own.

mod support;

use ragon_update_rollback::{Outcome, Result, known_stores, live_stores};
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use support::{Machine, N, N1, at_every_point};

const ACCOUNTS: &str = ".local/share/dreamference/accounts/accounts.db";
const FORGE: &str = ".local/share/dreamference/forge/data/data/forgejo.db";
/// Two of the product's tables, as `dreamference/accounts` makes them, and the older form of the second.
const CUTOFFS: &str =
    "CREATE TABLE IF NOT EXISTS enterprise_cutoffs (user_id TEXT PRIMARY KEY, at REAL NOT NULL);";
const AUDIT: &str = "CREATE TABLE IF NOT EXISTS pairing_audit_due (
    id TEXT PRIMARY KEY, tried INTEGER NOT NULL DEFAULT 0
);";
const OLD_AUDIT: &str = "CREATE TABLE IF NOT EXISTS pairing_audit_due (id TEXT PRIMARY KEY);";

fn store(home: &Path, file: &str) -> (PathBuf, Connection) {
    let path = home.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = Connection::open(&path).unwrap();
    (path, db)
}

fn live(home: &Path) -> Result<BTreeMap<String, Vec<String>>> {
    live_stores(&[home.to_path_buf()], &[])
}

/// The stores that this version does not read.
fn unread(home: &Path) -> Vec<String> {
    let known = known_stores();
    let found = live(home).unwrap();
    let unread = found.into_iter().filter(|(name, live)| {
        !known
            .get(name)
            .is_some_and(|forms| live.iter().all(|form| forms.contains(form)))
    });
    unread.map(|(name, _)| name).collect()
}

fn home() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    // A Mac's folder for temporary files is behind a link.
    let home = root.path().canonicalize().unwrap();
    (root, home)
}

#[test]
fn a_node_with_accounts_goes_back_while_the_older_version_reads_them() {
    let (_root, home) = home();
    let (_, db) = store(&home, ACCOUNTS);
    // An update finds the older form, and the newer version brings it to its own.
    db.execute_batch(&format!("{CUTOFFS}{OLD_AUDIT}")).unwrap();
    let mut machine = Machine::new(&home.join("machine"));
    machine.stores = live(&home);
    assert_eq!(machine.stores.as_ref().unwrap().len(), 2);
    assert_eq!(machine.update(true, N1).unwrap(), Outcome::Done);
    db.execute_batch("ALTER TABLE pairing_audit_due ADD COLUMN tried INTEGER NOT NULL DEFAULT 1")
        .unwrap();
    machine.stores = live(&home);
    assert_eq!(machine.rollback().unwrap(), Outcome::Done);

    assert_eq!(machine.update(true, N1).unwrap(), Outcome::Done);
    for (change, words) in [
        (
            "ALTER TABLE enterprise_cutoffs ADD COLUMN later TEXT",
            "cannot read accounts/enterprise_cutoffs in the format",
        ),
        (
            "DROP TABLE enterprise_cutoffs; CREATE TABLE later (id TEXT)",
            "does not know the store accounts/later",
        ),
    ] {
        db.execute_batch(change).unwrap();
        machine.stores = live(&home);
        machine.log.clear();
        let why = machine.rollback().unwrap_err();
        assert!(why.contains(words), "{why}");
        machine.assert_installed(N1, &[N, N1]);
        assert!(machine.log.is_empty(), "{:?}", machine.log);
    }
}

/// The answer of `ragon-rescue --stores` of 0.9.12, which an update finds in the kept version's manifest.
const LIST_OF_0_9_12: &str = include_str!("earlier/stores-0.9.12.json");

/// The accounts and the forge of a real node.
fn node(home: &Path) -> Connection {
    let (_, db) = store(home, ACCOUNTS);
    db.execute_batch(&format!("{CUTOFFS}{OLD_AUDIT}")).unwrap();
    let (_, forge) = store(home, FORGE);
    forge
        .execute_batch("CREATE TABLE version (id INTEGER)")
        .unwrap();
    db
}

/// 0.9.12, set up. It makes the update itself, and it has a name for each of the two stores and no form.
fn machine_of_0_9_12(root: &Path) -> Machine {
    let mut machine = Machine::before_set_up(root);
    machine.reads = serde_json::from_str(LIST_OF_0_9_12).unwrap();
    machine.set_up();
    let stores = ["accounts", "forge"].map(|name| (name.into(), vec!["without a number".into()]));
    machine.stores = Ok(stores.into());
    machine
}

/// Its manifest knows none of the new names. Only the way back by hand asks it.
#[test]
fn an_update_of_0_9_12_that_fails_or_is_cut_off_goes_back_by_itself() {
    let (_root, home) = self::home();
    let mut machine = machine_of_0_9_12(&home);
    machine.sick.insert(N1.into());
    let failed = machine.update(true, N1).unwrap();
    assert!(
        matches!(&failed, Outcome::Returned(why) if why.contains("health check")),
        "{failed:?}"
    );
    machine.assert_installed(N, &[N]);

    // After the cut the new version's `ragon-rescue` goes on, and sees what the new version made.
    node(&home)
        .execute_batch("ALTER TABLE enterprise_cutoffs ADD COLUMN later TEXT")
        .unwrap();
    let points = at_every_point(
        machine_of_0_9_12,
        |machine| machine.update(true, N1),
        |machine, point| {
            let committed = machine.record().installed.version == N1;
            machine.stores = live(&home);
            machine
                .resume()
                .unwrap_or_else(|why| panic!("point {point}: {why}"));
            if committed {
                machine.assert_installed(N1, &[N, N1]);
            } else {
                machine.assert_installed(N, &[N]);
            }
        },
    );
    assert!(points > 15, "only {points} points");
}

#[test]
fn an_update_of_0_9_12_succeeds_and_the_way_back_by_hand_is_refused_before_anything_stops() {
    let (_root, home) = home();
    let _db = node(&home);
    let mut machine = machine_of_0_9_12(&home.join("machine"));
    assert_eq!(machine.update(true, N1), Ok(Outcome::Done));
    machine.stores = live(&home);
    machine.log.clear();
    let why = machine.rollback().unwrap_err();
    assert!(
        why.contains("does not know the store accounts/enterprise_cutoffs"),
        "{why}"
    );
    machine.assert_installed(N1, &[N, N1]);
    assert!(machine.log.is_empty(), "{:?}", machine.log);
}

/// The services of a Mac or Windows node may run as accounts with home folders of their own.
#[test]
fn two_homes_count_each_with_its_own_form() {
    let (_root, root) = home();
    let homes = [root.join("one"), root.join("two")];
    let (_, one) = store(&homes[0], ACCOUNTS);
    let (_, two) = store(&homes[1], ACCOUNTS);
    one.execute_batch(AUDIT).unwrap();
    two.execute_batch(OLD_AUDIT).unwrap();
    let mut machine = Machine::new(&root.join("machine"));
    machine.stores = live_stores(&homes, &[]);
    assert_eq!(
        machine.stores.as_ref().unwrap()["accounts/pairing_audit_due"].len(),
        2
    );
    assert_eq!(machine.update(true, N1), Ok(Outcome::Done));
    assert_eq!(machine.rollback(), Ok(Outcome::Done));

    assert_eq!(machine.update(true, N1), Ok(Outcome::Done));
    for db in [&one, &two] {
        db.execute_batch("ALTER TABLE pairing_audit_due ADD COLUMN later TEXT")
            .unwrap();
        machine.stores = live_stores(&homes, &[]);
        let why = machine.rollback().unwrap_err();
        assert!(
            why.contains("cannot read accounts/pairing_audit_due"),
            "{why}"
        );
        machine.assert_installed(N1, &[N, N1]);
        db.execute_batch("ALTER TABLE pairing_audit_due DROP COLUMN later")
            .unwrap();
    }
}

#[test]
fn a_change_of_a_table_an_index_or_a_trigger_is_seen() {
    let (_root, home) = home();
    let (_, db) = store(&home, ACCOUNTS);
    assert_eq!(unread(&home), [""; 0]);
    db.execute_batch(&format!("{CUTOFFS}{AUDIT}")).unwrap();
    assert_eq!(unread(&home), [""; 0]);
    db.execute_batch(
        "CREATE UNIQUE INDEX later_index ON enterprise_cutoffs(at);
         CREATE TRIGGER later_trigger AFTER DELETE ON enterprise_cutoffs BEGIN SELECT 1; END;",
    )
    .unwrap();
    assert_eq!(
        unread(&home),
        ["accounts/later_index", "accounts/later_trigger"]
    );

    let (_, forge) = store(&home, FORGE);
    forge
        .execute_batch("CREATE TABLE version (id INTEGER)")
        .unwrap();
    let before = live(&home).unwrap()["forge/tables"].clone();
    assert!(unread(&home).contains(&"forge/tables".into()));
    forge
        .execute_batch("ALTER TABLE version ADD COLUMN version INTEGER")
        .unwrap();
    assert_ne!(live(&home).unwrap()["forge/tables"], before);
}

/// Forgejo keeps its tables in the write-ahead log, also after it stopped.
#[test]
fn what_is_only_in_the_write_ahead_log_counts_and_nothing_is_written() {
    let (_root, home) = home();
    let (path, db) = store(&home, ACCOUNTS);
    db.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0; PRAGMA cache_size = 2",
    )
    .unwrap();
    let many = |name: &str| {
        for table in 0..40 {
            let text = format!(
                "CREATE TABLE {name}_{table} (id TEXT DEFAULT '{}')",
                "x".repeat(300)
            );
            db.execute_batch(&text).unwrap();
        }
    };
    let has = |path: &Path, text: &[u8]| {
        let bytes = fs::read(path).unwrap();
        bytes.windows(text.len()).any(|part| part == text)
    };
    let log = path.with_file_name("accounts.db-wal");
    many("first");
    db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); CREATE TABLE later (id TEXT)")
        .unwrap();
    assert!(has(&path, b"TABLE first_39") && !has(&path, b"TABLE later"));
    let before = live(&home).unwrap();
    assert_eq!(before.len(), 41);
    assert!(before.contains_key("accounts/later"));

    // A change that is not committed is in the log too, and does not count.
    db.execute_batch("BEGIN").unwrap();
    many("open");
    assert!(has(&log, b"TABLE open_"));
    assert_eq!(live(&home).unwrap(), before);

    // Only the files, as after a power cut: nothing is mended and no file appears.
    let (_copy, other) = self::home();
    let to = other.join(ACCOUNTS);
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    fs::copy(&path, &to).unwrap();
    fs::copy(&log, to.with_file_name("accounts.db-wal")).unwrap();
    assert_eq!(live(&other).unwrap(), before);
    assert_eq!(fs::read_dir(to.parent().unwrap()).unwrap().count(), 2);
    assert_eq!(fs::read(&to).unwrap(), fs::read(&path).unwrap());
}

#[test]
fn every_definition_of_a_large_store_is_found() {
    for size in [512, 4096, 65536] {
        for mode in ["DELETE", "WAL"] {
            let (_root, home) = home();
            let (_, db) = store(&home, ACCOUNTS);
            db.execute_batch(&format!(
                "PRAGMA page_size = {size}; PRAGMA journal_mode = {mode}"
            ))
            .unwrap();
            for table in 0..150 {
                // From some that fit into a page to some that need several more.
                let columns: Vec<_> = (0..=table)
                    .map(|one| format!("column_{one} TEXT"))
                    .collect();
                db.execute_batch(&format!(
                    "CREATE TABLE table_{table} ({}); CREATE INDEX index_{table} ON table_{table}(column_0)",
                    columns.join(", ")
                ))
                .unwrap();
            }
            db.execute_batch("DROP TABLE table_7; DROP TABLE table_140")
                .unwrap();
            let found: Vec<_> = live(&home).unwrap().into_keys().collect();
            let mut names = db
                .prepare("SELECT 'accounts/' || name FROM sqlite_master ORDER BY name")
                .unwrap();
            let names = names.query_map([], |row| row.get(0)).unwrap();
            let names: Vec<String> = names.map(|name| name.unwrap()).collect();
            assert_eq!(found, names, "{size} {mode}");
            assert_eq!(names.len(), 296);
        }
    }
}

#[test]
fn a_store_that_is_half_written_or_damaged_is_an_error() {
    let (_root, home) = home();
    let (path, db) = store(&home, ACCOUNTS);
    db.execute_batch(&format!(
        "PRAGMA cache_size = 2; {CUTOFFS} CREATE TABLE text (id TEXT)"
    ))
    .unwrap();
    db.execute_batch("BEGIN").unwrap();
    for _ in 0..200 {
        db.execute("INSERT INTO text VALUES (hex(randomblob(2000)))", [])
            .unwrap();
    }
    assert!(path.with_file_name("accounts.db-journal").exists());
    let why = live(&home).unwrap_err();
    assert!(
        why.contains("accounts.db") && why.contains("cut off"),
        "{why}"
    );
    db.execute_batch("ROLLBACK").unwrap();
    live(&home).unwrap();
    drop(db);

    let good = fs::read(&path).unwrap();
    let mut ring = good.clone();
    // An inner page whose only child is itself.
    ring[100] = 5;
    ring[103..105].copy_from_slice(&[0, 0]);
    ring[108..112].copy_from_slice(&1u32.to_be_bytes());
    for bytes in [
        good[..50].to_vec(),
        good[..1000].to_vec(),
        vec![b'x'; 4096],
        ring,
    ] {
        fs::write(&path, bytes).unwrap();
        let why = live(&home).unwrap_err();
        assert!(why.contains("accounts.db"), "{why}");
    }
    // Whatever one byte says, it is an answer or an error.
    for place in (0..112).chain(good.len().min(4096) - 300..good.len().min(4096)) {
        let mut bytes = good.clone();
        bytes[place] = 0xff;
        fs::write(&path, bytes).unwrap();
        let _ = live(&home);
    }
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    live(&home).unwrap_err();
}

#[cfg(unix)]
#[test]
fn a_link_in_the_place_of_a_store_is_not_followed() {
    let (_root, home) = home();
    let (path, db) = store(&home, ACCOUNTS);
    db.execute_batch(CUTOFFS).unwrap();
    drop(db);
    let away = home.join("away");
    for name in ["accounts.db", "accounts.db-wal"] {
        let _ = fs::rename(path.with_file_name(name), &away);
        std::os::unix::fs::symlink(&away, path.with_file_name(name)).unwrap();
        live(&home).unwrap_err();
        fs::remove_file(path.with_file_name(name)).unwrap();
        fs::copy(&away, &path).unwrap();
    }
    live(&home).unwrap();
}
