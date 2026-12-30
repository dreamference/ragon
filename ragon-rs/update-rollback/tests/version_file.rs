//! The `VERSION` file that install.sh leaves beside the client, on a machine that keeps its previous version:
//! it names the version that runs (tracker #2454), and only when it is Ragon's own file.
#![cfg(unix)]

mod support;

use ragon_update_rollback::{Engine, Layout, Old, Outcome};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use support::{Machine, N, N1, N2};

const OWN: &str = "home/dreamference/ragon";

/// Version N as install.sh leaves it in `folder`, not set up yet.
fn installed(root: &Path, folder: &str) -> (Machine, PathBuf) {
    let root = root.canonicalize().unwrap();
    let bin = root.join(folder).join("bin");
    fs::create_dir_all(&bin).unwrap();
    let layout = Layout {
        generations: root.join("generations"),
        state: root.join("state"),
        install_lock: bin.join(".install.lock"),
        reserve_bytes: 1 << 20,
        old: vec![Old::new(bin.clone(), "client")],
    };
    let mut machine = Machine::with_layout(&root, layout, &["client/ragon"]);
    machine.install_programs(N);
    (machine, bin.with_file_name("VERSION"))
}

fn undo(machine: &mut Machine) {
    let layout = machine.layout.clone();
    let mut engine = Engine {
        layout: &layout,
        host: machine,
        enabled: true,
    };
    assert_eq!(engine.undo(), Ok(Outcome::Returned("it was undone".into())));
}

fn text(file: &Path) -> String {
    fs::read_to_string(file).unwrap()
}

#[test]
fn it_names_the_version_that_runs_after_every_change() {
    let root = tempfile::tempdir().unwrap();
    let (mut machine, version) = installed(root.path(), OWN);
    // As a person or an old installer may have left it: the undo gives these bytes back.
    let first = N.to_string();
    fs::write(&version, &first).unwrap();
    // A mode that no umask gives a new file: the file that replaces this one has to take it over.
    fs::set_permissions(&version, fs::Permissions::from_mode(0o640)).unwrap();
    machine.set_up();
    assert_eq!(machine.update(true, N1).unwrap(), Outcome::Done);
    assert_eq!(text(&version), format!("v{N1}\n"));
    let mode = fs::metadata(&version).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o640);
    machine.update(true, N2).unwrap();
    assert_eq!(text(&version), format!("v{N2}\n"));
    machine.rollback().unwrap();
    assert_eq!(text(&version), format!("v{N1}\n"));
    let beside = fs::read_dir(version.parent().unwrap()).unwrap().count();
    assert_eq!(beside, 2, "only `bin` and `VERSION`");
    undo(&mut machine);
    // The programs at the old path are those of the set-up again.
    assert_eq!(text(&version), first);
    assert_eq!(machine.old_versions(), [N]);
}

/// A change that lost power before the file was written, or one by a program that did not know it.
#[test]
fn the_next_start_mends_one_that_names_another_version() {
    let root = tempfile::tempdir().unwrap();
    let (mut machine, version) = installed(root.path(), OWN);
    fs::write(&version, format!("v{N}\n")).unwrap();
    machine.set_up();
    machine.update(true, N1).unwrap();
    fs::write(&version, format!("v{N}\n")).unwrap();
    assert_eq!(machine.resume().unwrap(), Outcome::Nothing);
    assert_eq!(text(&version), format!("v{N1}\n"));
}

/// Outside install.sh's own place only the install record says whose the file is.
#[test]
fn a_recorded_client_elsewhere_is_named_too() {
    for line in ["file\taa\tVERSION\n", "older\t-\t-\n"] {
        let root = tempfile::tempdir().unwrap();
        let (mut machine, version) = installed(root.path(), "opt/ragon");
        fs::write(&version, format!("v{N}\n")).unwrap();
        let record = version.with_file_name("ragon-install-record");
        fs::write(&record, format!("ragon-install-record\t1\n{line}")).unwrap();
        machine.set_up();
        machine.update(true, N1).unwrap();
        assert_eq!(text(&version), format!("v{N1}\n"), "{line}");
    }
}

#[test]
fn what_is_not_ragons_stays_as_it_is() {
    let foreign = "ragon-install-record\t1\nfile\taa\tbin/ragon\n";
    let own = "ragon-install-record\t1\nfile\taa\tVERSION\n";
    for (folder, content, record) in [
        // Another package's folder, with no record or with one that does not name the file.
        ("opt/pkg", "4.2.0\n", None),
        ("opt/pkg", "4.2.0\n", Some(foreign)),
        ("opt/pkg", "4.2.0\n", Some("another package's\n")),
        // Not what install.sh writes.
        (OWN, "another package 4.2\n", None),
    ] {
        let root = tempfile::tempdir().unwrap();
        let (mut machine, version) = installed(root.path(), folder);
        fs::write(&version, content).unwrap();
        if let Some(record) = record {
            fs::write(version.with_file_name("ragon-install-record"), record).unwrap();
        }
        machine.set_up();
        machine.update(true, N1).unwrap();
        machine.rollback().unwrap();
        undo(&mut machine);
        assert_eq!(text(&version), content, "{folder} {record:?}");
    }

    // No file: none is made. A link is not followed, nor is one at the record's name.
    for (folder, linked) in [
        (OWN, ""),
        (OWN, "VERSION"),
        ("opt/pkg", "ragon-install-record"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let (mut machine, version) = installed(root.path(), folder);
        let theirs = root.path().join("theirs");
        if linked == "VERSION" {
            fs::write(&theirs, format!("v{N}\n")).unwrap();
            symlink(&theirs, &version).unwrap();
        } else if !linked.is_empty() {
            fs::write(&version, format!("v{N}\n")).unwrap();
            fs::write(&theirs, own).unwrap();
            symlink(&theirs, version.with_file_name(linked)).unwrap();
        }
        let before = fs::read(&version).ok();
        machine.set_up();
        assert_eq!(machine.update(true, N1).unwrap(), Outcome::Done);
        assert_eq!(machine.running.as_deref(), Some(N1));
        assert_eq!(fs::read(&version).ok(), before, "{folder} {linked}");
        assert_eq!(version.is_symlink(), linked == "VERSION");
    }
}

/// The version runs already, so a file that cannot be written ends nothing.
#[test]
fn one_that_cannot_be_written_stops_no_update() {
    let root = tempfile::tempdir().unwrap();
    let (mut machine, version) = installed(root.path(), OWN);
    fs::write(&version, format!("v{N}\n")).unwrap();
    machine.set_up();
    let folder = version.parent().unwrap();
    let mode = |mode| fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o555);
    let updated = machine.update(true, N1);
    mode(0o755);
    assert_eq!(updated.unwrap(), Outcome::Done);
    assert_eq!(machine.running.as_deref(), Some(N1));
    // The next start writes it.
    machine.resume().unwrap();
    assert_eq!(text(&version), format!("v{N1}\n"));
}

#[test]
#[ignore = "bug #6308: undo forgets the saved VERSION even when the write fails"]
fn a_failed_give_back_keeps_the_saved_version() {
    let root = tempfile::tempdir().unwrap();
    let (mut machine, version) = installed(root.path(), OWN);
    fs::write(&version, N).unwrap();
    machine.set_up();
    assert_eq!(machine.update(true, N1).unwrap(), Outcome::Done);
    let backup = machine.layout.state.join("version-before");
    assert_eq!(text(&backup), N);
    let folder = version.parent().unwrap();
    let mode = |mode| fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();

    mode(0o555);
    let layout = machine.layout.clone();
    let result = Engine {
        layout: &layout,
        host: &mut machine,
        enabled: true,
    }
    .undo();
    mode(0o755);

    assert_eq!(text(&version), format!("v{N1}\n"));
    assert!(backup.is_file(), "undo deleted the saved VERSION: {result:?}");
    assert!(result.is_err(), "{result:?}");
    machine.resume().unwrap();
    assert_eq!(text(&version), N);
    assert!(!backup.exists());
}
