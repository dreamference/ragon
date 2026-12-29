//! `ragon-node-monitor notice-add`: puts one broadcast notice into the local outbox.
use ragon_node_monitor::store::Store;
use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ragon-node-monitor"))
        .arg("notice-add")
        .args(args)
        .env_remove("HOME")
        .env_remove("USERPROFILE") // the home folder on Windows
        .output()
        .unwrap()
}

#[test]
fn stores_one_notice_every_recipient_can_read() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("monitor.sqlite");
    let db_arg = db.to_str().unwrap();
    let out = run(&["--db", db_arg, "--text", "certificate expires", "--component", "web-cert"]);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let (batch, _) = Store::read_recipient_notices(&db, 0, "any-admin").unwrap();
    assert_eq!(batch.notices.len(), 1);
    let event = &batch.notices[0].events[0];
    assert_eq!(event.component, "web-cert");
    assert_eq!(event.reason, "certificate expires");
}

#[test]
fn strips_control_characters_and_caps_the_text_at_400_chars() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("monitor.sqlite");
    let long = format!("a\u{7}b\nc{}", "x".repeat(1000));
    let out = run(&["--db", db.to_str().unwrap(), "--text", &long]);
    assert_eq!(out.status.code(), Some(0));
    let (batch, _) = Store::read_recipient_notices(&db, 0, "admin").unwrap();
    let event = &batch.notices[0].events[0];
    assert_eq!(event.component, "public-web-certificate", "the default component");
    assert_eq!(event.reason.chars().count(), 400);
    assert!(event.reason.starts_with("abcxxx"), "control characters removed");
}

#[test]
fn bad_arguments_exit_2_and_store_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("monitor.sqlite");
    let db_arg = db.to_str().unwrap();
    for args in [
        vec!["--db", db_arg],
        vec!["--db", db_arg, "--text", "   "],
        vec!["--db", db_arg, "--text"],
        vec!["--db", db_arg, "--bogus", "x", "--text", "t"],
    ] {
        let out = run(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
    assert!(!db.exists(), "a refused call must not create the database");
    // no --db and no home folder: a named error, not a panic
    let out = run(&["--text", "t"]);
    assert_eq!(out.status.code(), Some(2));
}

/// #2973: where `HOME` and the profile folder differ, the store is in the one that every part of Ragon takes: the
/// profile on Windows (Git Bash sets a `HOME` of its own), `HOME` elsewhere. Without it, or with it empty, in the other.
#[test]
fn the_store_is_in_the_one_home_folder() {
    let (first, second) = if cfg!(windows) { ("USERPROFILE", "HOME") } else { ("HOME", "USERPROFILE") };
    for case in [Some("first"), Some(""), None] {
        let root = tempfile::tempdir().unwrap();
        // The monitor makes the store's folder, not this command.
        for home in ["first", "second"] {
            let store = root.path().join(home).join(ragon_node_monitor::store::DB_PATH);
            std::fs::create_dir_all(store.parent().unwrap()).unwrap();
        }
        let mut command = Command::new(env!("CARGO_BIN_EXE_ragon-node-monitor"));
        command.args(["notice-add", "--text", "t"]).env_remove(first).env(second, root.path().join("second"));
        match case {
            Some("") => _ = command.env(first, ""),
            Some(folder) => _ = command.env(first, root.path().join(folder)),
            None => {}
        }
        let out = command.output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{first}={case:?}: {}", String::from_utf8_lossy(&out.stderr));
        let stored = |folder: &str| root.path().join(folder).join(ragon_node_monitor::store::DB_PATH).exists();
        assert_eq!((stored("first"), stored("second")), if case == Some("first") { (true, false) } else { (false, true) }, "{first}={case:?}");
    }
}
