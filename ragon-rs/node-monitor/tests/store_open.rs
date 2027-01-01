use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use ragon_node_monitor::store::Store;
use rusqlite::Connection;

fn journal_mode(conn: &Connection) -> String {
    conn.pragma_query_value(None, "journal_mode", |row| row.get(0))
        .unwrap()
}

fn hold_rollback_journal_reader(db: &Path) -> Connection {
    let reader = Connection::open(db).unwrap();
    reader
        .execute_batch("BEGIN; SELECT name FROM sqlite_schema;")
        .unwrap();
    assert_eq!(journal_mode(&reader), "delete");
    reader
}

#[test]
#[ignore = "bug #6952: the history commands try switching the database to WAL"]
fn history_commands_read_without_switching_the_database_to_wal() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("monitor.sqlite");
    let store = Store::open(&db).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    store
        .conn()
        .execute(
            "INSERT INTO samples VALUES (?1, 'fixture', 'ok', 0, '', '{}')",
            [now],
        )
        .unwrap();
    drop(store);
    Connection::open(&db)
        .unwrap()
        .pragma_update(None, "journal_mode", "DELETE")
        .unwrap();
    let reader = hold_rollback_journal_reader(&db);

    let cases: &[(&[&str], &str)] = &[
        (&["history", "--hours", "1"], "\"name\":\"fixture\""),
        (&["history", "--window", "30m"], "fixture ok"),
        (&["metrics", "--days", "1"], "\"energy_per_day\""),
        (&["instruments", "--days", "1"], "{"),
    ];
    let mut failures = Vec::new();
    for &(args, expected) in cases {
        let output = Command::new(env!("CARGO_BIN_EXE_ragon-node-monitor"))
            .args(args)
            .arg("--db")
            .arg(&db)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        if !output.status.success() || !stdout.contains(expected) {
            failures.push(format!(
                "{args:?}: {} {stdout:?} {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert_eq!(journal_mode(&reader), "delete");
}
