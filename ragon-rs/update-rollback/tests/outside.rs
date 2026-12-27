//! What an updater that does not run through the record asks first (§1 of the spec).

mod support;

#[cfg(unix)]
use ragon_update_rollback::open_owned_file;
use ragon_update_rollback::{before_update, ignored, only_administrators_write};
use std::fs;
#[cfg(unix)]
use std::path::Path;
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

/// Tracker #1327: what somebody without administrator rights can write counts for nothing.
#[test]
fn a_folder_or_a_record_that_a_user_can_write_is_ignored() {
    let root = tempfile::tempdir().unwrap();
    let machine = Machine::open_at(&root.path().canonicalize().unwrap());
    let layout = &machine.layout;
    assert_eq!(ignored(layout, only_administrators_write), Ok(None));
    fs::create_dir_all(&layout.state).unwrap();
    fs::write(layout.record(), "x").unwrap();
    let why = ignored(layout, only_administrators_write).unwrap().unwrap();
    assert!(why.contains("without administrator rights"), "{why}");
    assert_eq!(ignored(layout, |_| Ok(())), Ok(None));
    // A user's own record in a folder that was closed later.
    let why = ignored(layout, |path| {
        if path.ends_with("record.json") {
            Err("the record".into())
        } else {
            Ok(())
        }
    });
    assert_eq!(why, Ok(Some("the record".into())));
    // Tracker #1867: all but the file beside the record is an administrator's. That is an installation, and
    // what its record means is not known.
    let more = |path: &std::path::Path| {
        if path.ends_with("record-more.json") {
            Err("the file beside it".into())
        } else {
            Ok(())
        }
    };
    assert_eq!(ignored(layout, more), Ok(None), "there is no such file");
    fs::write(layout.record_more(), "[]").unwrap();
    assert_eq!(ignored(layout, more), Err("the file beside it".into()));
    // A folder of a user is still nobody's installation.
    let nobody = |_: &std::path::Path| Err("the folder".into());
    assert_eq!(ignored(layout, nobody), Ok(Some("the folder".into())));
    fs::remove_file(layout.record()).unwrap();
    assert_eq!(ignored(layout, more), Ok(None), "without a record");
    fs::remove_file(layout.record_more()).unwrap();
    // Tracker #2497: programs are started from the other folder, with or without a state folder.
    let generations = |path: &std::path::Path| {
        if path.ends_with("generations") {
            Err("the generations".into())
        } else {
            Ok(())
        }
    };
    assert_eq!(
        ignored(layout, generations),
        Ok(None),
        "there is no such folder"
    );
    fs::create_dir_all(&layout.generations).unwrap();
    assert_eq!(
        ignored(layout, generations),
        Ok(Some("the generations".into()))
    );
    fs::remove_dir_all(&layout.state).unwrap();
    assert!(
        ignored(layout, only_administrators_write)
            .unwrap()
            .is_some()
    );
}

/// Tracker #1327: a sandbox on Linux is a user namespace, where root's folders show the overflow owner.
/// The test runs itself again in such a namespace.
#[cfg(target_os = "linux")]
#[test]
fn what_root_owns_counts_inside_a_user_namespace() {
    use std::process::Command;
    const INSIDE: &str = "RAGON_TEST_INSIDE_A_USER_NAMESPACE";
    let name = "what_root_owns_counts_inside_a_user_namespace";
    if let Some(users) = std::env::var_os(INSIDE) {
        let bin = fs::canonicalize("/usr/bin").unwrap();
        assert_eq!(only_administrators_write(&bin), Ok(()));
        // With no user mapped, the folder of the test looks like root's too: the kernel tells no more.
        if users == "own" {
            let own = tempfile::tempdir_in("/var/tmp").unwrap();
            assert!(only_administrators_write(own.path()).is_err());
        }
        return;
    }
    let inside = |users: &str, arguments: &[&str]| {
        Command::new("unshare")
            .args(arguments)
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env(INSIDE, users)
            .output()
            .unwrap()
    };
    let done = inside("none", &["--user"]);
    assert!(done.status.success(), "{done:?}");
    // Ubuntu may allow a namespace and forbid to map a user into it.
    let mapped = ["--user", "--map-current-user"];
    let allowed = Command::new("unshare").args(mapped).arg("true").status();
    if allowed.is_ok_and(|status| status.success()) {
        let done = inside("own", &mapped);
        assert!(done.status.success(), "{done:?}");
    }
}

/// The same with the access lists of the real `C:\ProgramData`, where every user may add a folder.
#[cfg(windows)]
#[test]
fn a_new_folder_in_program_data_is_ignored_until_an_administrator_closes_it() {
    let data = std::env::var_os("ProgramData").unwrap();
    let root = tempfile::Builder::new()
        .prefix("ragon-test-")
        .tempdir_in(data)
        .unwrap();
    let machine = Machine::open_at(root.path());
    let layout = &machine.layout;
    fs::create_dir_all(&layout.state).unwrap();
    fs::write(layout.record(), "x").unwrap();
    assert!(
        ignored(layout, only_administrators_write)
            .unwrap()
            .is_some()
    );
    let icacls = |rights: &[&str]| {
        std::process::Command::new("icacls")
            .arg(root.path())
            .args(rights)
            .output()
            .is_ok_and(|done| done.status.success())
    };
    // S-1-5-32-544: Administrators. Only an administrator can give a folder to them. What is inside
    // inherits the new rights.
    let administrators = "*S-1-5-32-544:(OI)(CI)F";
    if icacls(&["/setowner", "*S-1-5-32-544", "/T"])
        && icacls(&["/inheritance:r", "/grant:r", administrators])
    {
        assert_eq!(ignored(layout, only_administrators_write), Ok(None));
        assert!(refused(&machine).contains("cannot be read"));
    }
}

#[cfg(unix)]
#[test]
fn a_user_is_told_that_only_an_administrator_can_update() {
    use ragon_update_rollback::{Folders, Installed, Layout, may_change};
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let client = root.path().join("client");
    fs::create_dir_all(&client).unwrap();
    let folders = Folders {
        generations: root.path().join("generations"),
        state: root.path().join("state"),
    };
    let installed = Installed {
        client: Some(client),
        ..Installed::default()
    };
    let layout = Layout::unix(&folders, &installed);
    fs::create_dir_all(&layout.state).unwrap();
    may_change(&layout).unwrap();
    let lock = layout.state.join("update.lock");
    fs::set_permissions(&lock, fs::Permissions::from_mode(0o400)).unwrap();
    // Root may open everything.
    if fs::OpenOptions::new().write(true).open(&lock).is_err() {
        assert!(
            may_change(&layout)
                .unwrap_err()
                .contains("sudo ragon update")
        );
    }
}

/// macOS keeps an access list beside the mode, which stays as it was.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs root: only root's files can be closed to everybody else"]
fn a_folder_of_root_that_an_access_list_opens_is_not_closed() {
    let above = tempfile::tempdir_in("/private/var").unwrap();
    let itself = above.path().join("inside");
    std::fs::create_dir(&itself).unwrap();
    let chmod = |arguments: &[&str]| {
        let mut command = std::process::Command::new("/bin/chmod");
        let done = command.args(arguments).status().unwrap();
        assert!(done.success());
    };
    for folder in [above.path(), &itself] {
        let folder = folder.to_str().unwrap();
        chmod(&["755", folder]);
    }
    assert_eq!(only_administrators_write(&itself), Ok(()));
    for folder in [above.path(), &itself] {
        let folder = folder.to_str().unwrap();
        chmod(&["+a", "everyone allow add_file", folder]);
        let why = only_administrators_write(&itself).unwrap_err();
        assert!(why.starts_with(folder), "{why}");
        chmod(&["-N", folder]);
        chmod(&["+a", "everyone deny delete", folder]);
        assert_eq!(only_administrators_write(&itself), Ok(()));
    }
}

/// What an update with root's rights reads and writes in a folder that may be a user's. The owner that
/// counts beside root is this test's user.
#[cfg(unix)]
#[test]
fn a_file_is_opened_only_where_nobody_else_can_have_put_it() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    let top = tempfile::tempdir().unwrap();
    let top = top.path().canonicalize().unwrap();
    let mode =
        |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    let folder = top.join("folder");
    let file = folder.join("file");
    std::fs::create_dir(&folder).unwrap();
    fs::write(&file, "text").unwrap();
    for (path, closed) in [(&top, 0o755), (&folder, 0o755), (&file, 0o644)] {
        mode(path, closed);
    }
    let me = fs::metadata(&file).unwrap().uid();
    let opens = |path: &Path| open_owned_file(path, me, false).is_ok();
    assert!(opens(&file) && open_owned_file(&file, me, true).is_ok());
    if me != 0 {
        assert!(
            open_owned_file(&file, me + 1, false).is_err(),
            "somebody else's"
        );
    }

    // Others may add to `top` as to `/tmp`; they cannot move the folder in it. The file's own folder is closed.
    for (path, open, counts) in [
        (&top, 0o1777, true),
        (&top, 0o777, false),
        (&top, 0o775, false),
        (&folder, 0o1777, false),
        (&folder, 0o775, false),
        (&file, 0o666, false),
        (&file, 0o664, false),
        (&file, 0o1666, false),
    ] {
        let before = fs::metadata(path).unwrap().mode() & 0o7777;
        mode(path, open);
        assert_eq!(opens(&file), counts, "{} {open:o}", path.display());
        mode(path, before);
        assert!(opens(&file));
    }

    symlink(&folder, top.join("link")).unwrap();
    symlink(&file, folder.join("link")).unwrap();
    std::fs::create_dir(folder.join("inside")).unwrap();
    let pipe = folder.join("pipe");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    for other in [
        top.join("link/file"),
        folder.join("link"),
        folder.join("inside"),
        folder.join("inside/../file"),
        folder.join("gone"),
        pipe,
        "file".into(),
    ] {
        assert!(!opens(&other), "{}", other.display());
        assert!(open_owned_file(&other, me, true).is_err());
    }
    // A folder that cannot be looked into says nothing about the file, which is a no.
    mode(&folder, 0o000);
    if fs::metadata(&file).is_err() {
        assert!(!opens(&file));
    }
    mode(&folder, 0o755);

    #[cfg(target_os = "macos")]
    for path in [&top, &folder, &file] {
        let chmod = |arguments: &[&str]| {
            let mut command = std::process::Command::new("/bin/chmod");
            assert!(
                command
                    .args(arguments)
                    .arg(path)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        chmod(&["+a", "everyone allow write"]);
        assert!(!opens(&file), "{}", path.display());
        chmod(&["-N"]);
        chmod(&["+a", "everyone deny delete"]);
        assert!(opens(&file), "{}", path.display());
        chmod(&["-N"]);
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), "text");
}
