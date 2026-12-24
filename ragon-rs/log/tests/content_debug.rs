//! The private record of a turn's text (OBSERVABILITY O4): its switch, its quota and its deletion.

use ragon_log::content_debug::{DIRECTORY, QUOTA_BYTES, Store};
use serde_json::{Value, json};
use std::path::Path;

const NOW: u64 = 1_798_000_000_000;

fn files(home: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(home.join(DIRECTORY)) else { return Vec::new() };
    let mut names: Vec<_> = entries.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

#[test]
fn it_is_off_until_the_user_switches_it_on_and_then_leaves_nothing_behind() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    assert_eq!((store.is_on(), store.quota()), (false, QUOTA_BYTES));
    assert!(store.begin(NOW).is_none());
    assert!(files(home.path()).is_empty(), "off makes no directory");
    // A directory or a link in the switch's place is not the user's choice.
    std::fs::create_dir_all(home.path().join(DIRECTORY).join("on")).unwrap();
    assert!(!store.is_on());
    std::fs::remove_dir(home.path().join(DIRECTORY).join("on")).unwrap();
    store.switch(true).unwrap();
    store.switch(true).unwrap();
    assert!(store.is_on());
    store.switch(false).unwrap();
    store.switch(false).unwrap();
    assert!(!store.is_on() && store.begin(NOW).is_none());
}

#[test]
fn a_record_outlives_the_session_and_the_switch_until_the_user_deletes_it() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    store.switch(true).unwrap();
    let record = store.begin(NOW).unwrap();
    assert!(record.add(NOW + 1, "prompt", &json!("the harbour plan")));
    assert!(record.add(NOW + 2, "answer", &json!({ "text": "line one\nline two" })));
    let id = record.id().to_string();
    drop(record);

    // Another process, long after, with the switch off.
    let later = Store::new(home.path());
    later.switch(false).unwrap();
    let found = later.list();
    assert_eq!(found.len(), 1);
    let text = std::fs::read_to_string(later.dir().join(format!("{id}.jsonl"))).unwrap();
    assert_eq!((found[0].id.as_str(), found[0].started_ms, found[0].bytes), (id.as_str(), NOW, text.len() as u64));
    let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines[0], json!({ "ts_ms": NOW + 1, "kind": "prompt", "content": "the harbour plan" }));
    assert_eq!(lines[1]["content"]["text"], "line one\nline two");

    for no_record in ["", "on", "lock", "../on", "1798000000000-0000000g", "1798000000000-00000000"] {
        assert!(!later.delete(no_record).unwrap(), "{no_record}");
    }
    assert_eq!(later.list().len(), 1);
    assert!(later.delete(&id).unwrap());
    assert!(later.list().is_empty() && !later.delete(&id).unwrap());
}

#[test]
fn a_turn_still_running_does_not_bring_back_a_deleted_record_nor_write_after_off() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    store.switch(true).unwrap();
    let (deleted, stopped) = (store.begin(NOW).unwrap(), store.begin(NOW + 1).unwrap());
    assert!(store.delete(deleted.id()).unwrap());
    assert!(!deleted.add(NOW, "answer", &json!("late")));
    assert_eq!((store.list().len(), store.refused()), (1, 0));
    store.switch(false).unwrap();
    assert!(!stopped.add(NOW, "answer", &json!("late")));
    assert_eq!(store.list()[0].bytes, 0);
}

#[test]
fn a_full_store_refuses_new_text_says_so_and_keeps_what_it_has() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::with_quota(home.path(), 300);
    store.switch(true).unwrap();
    let first = store.begin(NOW).unwrap();
    assert!(first.add(NOW, "prompt", &json!("a".repeat(150))));
    let kept = std::fs::read(first.path()).unwrap();
    let second = store.begin(NOW + 1).unwrap();
    assert!(!second.add(NOW, "prompt", &json!("b".repeat(150))));
    assert!(!first.add(NOW, "answer", &json!("c".repeat(150))));
    assert_eq!(std::fs::read(first.path()).unwrap(), kept);
    assert_eq!(store.refused(), 2);
    assert!(store.list().iter().map(|e| e.bytes).sum::<u64>() <= 300);
    // The user makes room.
    assert!(store.delete(first.id()).unwrap());
    assert_eq!(store.refused(), 0);
    assert!(second.add(NOW, "prompt", &json!("b".repeat(150))));
}

#[test]
fn a_write_error_that_is_not_the_quota_is_a_failed_record_and_not_a_full_store() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    store.switch(true).unwrap();
    let record = store.begin(NOW).unwrap();
    assert!(!store.failed());
    // A directory in the record's place cannot be written, by any account.
    std::fs::remove_file(record.path()).unwrap();
    std::fs::create_dir(record.path()).unwrap();
    assert!(!record.add(NOW, "answer", &json!("lost")));
    assert_eq!(store.refused(), 0, "the store is not full");
    assert!(Store::new(home.path()).failed(), "another process sees it");
    store.switch(true).unwrap();
    assert!(!store.failed());
}

#[test]
fn a_refused_text_that_cannot_be_counted_is_a_failed_record() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::with_quota(home.path(), 10);
    store.switch(true).unwrap();
    let record = store.begin(NOW).unwrap();
    std::fs::create_dir(store.dir().join("refused")).unwrap();
    assert!(!record.add(NOW, "answer", &json!("too long for it")));
    assert!(store.failed());
}

#[test]
fn a_store_that_cannot_be_written_says_so_only_when_asked() {
    const CHILD: &str = "RAGON_CONTENT_DEBUG_TEST_HOME";
    if let Some(home) = std::env::var_os(CHILD) {
        assert!(Store::new(Path::new(&home)).begin(NOW).is_none());
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    store.switch(true).unwrap();
    // Neither the lock nor the marker of the failure can be written.
    for name in ["lock", "start-failed"] {
        std::fs::create_dir(store.dir().join(name)).unwrap();
    }
    let ran = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_store_that_cannot_be_written_says_so_only_when_asked", "--nocapture"])
        .env(CHILD, home.path())
        .output()
        .unwrap();
    assert!(ran.status.success() && String::from_utf8_lossy(&ran.stdout).contains("1 passed"));
    // The terminal app is on the screen: a line on stderr would be drawn over it.
    assert_eq!(String::from_utf8_lossy(&ran.stderr), "");
    assert!(store.failed());
    // Without any marker the broken store is seen all the same, while it is on.
    std::fs::remove_dir(store.dir().join("start-failed")).unwrap();
    assert!(store.failed());
    store.switch(false).unwrap();
    assert!(!store.failed());
}

#[test]
fn processes_writing_at_once_stay_within_the_quota_and_leave_whole_lines() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::with_quota(home.path(), 20_000);
    store.switch(true).unwrap();
    let kept: usize = std::thread::scope(|scope| {
        let runs: Vec<_> = (0..4)
            .map(|n| {
                let store = Store::with_quota(home.path(), 20_000);
                scope.spawn(move || {
                    let record = store.begin(NOW + n).unwrap();
                    (0..100).filter(|_| record.add(NOW, "answer", &json!("x".repeat(100)))).count()
                })
            })
            .collect();
        runs.into_iter().map(|run| run.join().unwrap()).sum()
    });
    let list = store.list();
    let used: u64 = list.iter().map(|e| e.bytes).sum();
    assert!(used <= 20_000 && used > 19_000, "{used}");
    assert_eq!(store.refused(), 400 - kept as u64);
    for entry in list {
        let text = std::fs::read_to_string(store.dir().join(format!("{}.jsonl", entry.id))).unwrap();
        assert!(text.lines().all(|line| serde_json::from_str::<Value>(line).is_ok()));
    }
}

#[cfg(unix)]
#[test]
fn only_the_users_account_can_read_it_and_a_link_is_not_followed() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    store.switch(true).unwrap();
    let record = store.begin(NOW).unwrap();
    record.add(NOW, "prompt", &json!("x"));
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(store.dir()), mode(&record.path())), (0o700, 0o600));

    let (other, elsewhere) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    symlink(elsewhere.path(), other.path().join(DIRECTORY)).unwrap();
    assert!(Store::new(other.path()).switch(true).is_err());
    assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0);
}
