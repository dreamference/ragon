//! What an updater that does not run through the record asks first (§1 of the spec).

mod support;

use ragon_update_rollback::before_update;
use std::fs;
use support::{Machine, N1};

fn refused(machine: &Machine) -> String {
    match before_update(&machine.layout) {
        Ok(_) => panic!("the update may go on"),
        Err(why) => why,
    }
}

/// The record as a crash in this state leaves it.
fn leave_in(machine: &Machine, state: &str) {
    let path = machine.layout.record();
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["state"] = state.into();
    let busy = ["claimed", "held", "checking"].contains(&state);
    record["operation"] = if busy {
        "update".into()
    } else {
        serde_json::Value::Null
    };
    record["target"] = if busy {
        record["installed"].clone()
    } else {
        serde_json::Value::Null
    };
    fs::write(path, record.to_string()).unwrap();
}

#[test]
fn a_machine_without_a_record_updates_as_before_and_gets_no_file() {
    let root = tempfile::tempdir().unwrap();
    let machine = Machine::open_at(root.path());
    assert!(before_update(&machine.layout).unwrap().is_none());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn an_unfinished_update_or_rollback_stops_it() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(root.path());
    machine.update(true, N1).unwrap();
    for (state, word) in [
        ("claimed", "unfinished"),
        ("held", "unfinished"),
        ("checking", "unfinished"),
        ("adopting", "restart this machine"),
        ("leaving", "restart this machine"),
        ("repair", "needs repair"),
        // Finished, but the old paths are closed: only `ragon-rescue` may update.
        ("stable", "set up on this machine"),
    ] {
        leave_in(&machine, state);
        let before = machine.files();
        let why = refused(&machine);
        assert!(why.contains(word), "{state}: {why}");
        assert_eq!(machine.files(), before, "{state}");
    }
    fs::write(machine.layout.record(), "{").unwrap();
    assert!(refused(&machine).contains("cannot be read"));
}

#[test]
fn one_update_at_a_time_where_the_set_up_was_undone() {
    let root = tempfile::tempdir().unwrap();
    let machine = Machine::open_at(root.path());
    fs::create_dir_all(&machine.layout.state).unwrap();
    let first = before_update(&machine.layout).unwrap();
    assert!(first.is_some());
    assert!(refused(&machine).contains("another update or rollback is running"));
    drop(first);
    assert!(before_update(&machine.layout).unwrap().is_some());
}

/// A client's user cannot open the lock that an administrator made. No record: the update goes on.
#[cfg(unix)]
#[test]
fn a_lock_that_this_user_may_not_open_does_not_stop_an_update() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let machine = Machine::open_at(root.path());
    fs::create_dir_all(&machine.layout.state).unwrap();
    let lock = machine.layout.state.join("update.lock");
    fs::write(&lock, "").unwrap();
    fs::set_permissions(&lock, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::OpenOptions::new().write(true).open(&lock).is_ok() {
        return; // root may open everything
    }
    assert!(before_update(&machine.layout).unwrap().is_none());
}
