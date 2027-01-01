//! The desktop app's record beside the install folder: what an update and a set-up take from it.

use super::*;

/// An install folder `<root>/client/bin` with the record's place beside it.
struct Client {
    _root: tempfile::TempDir,
    root: PathBuf,
    bin: PathBuf,
    record: PathBuf,
}

fn client() -> Client {
    let held = tempfile::tempdir().unwrap();
    let root = held.path().canonicalize().unwrap();
    let bin = root.join("client").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let record = root.join("client").join(APP_RECORD);
    Client { _root: held, root, bin, record }
}

fn naming(app: &Path) -> String {
    format_app_record(&AppRecord { path: app.to_path_buf(), version: "v0.9.10".into() })
}

/// Tracker #4388: only an app that is not there ends its updates. A record that names no place, or an app that
/// cannot be looked at, leaves the record where it is.
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
#[test]
fn a_record_or_an_app_that_cannot_be_looked_at_stays() {
    let at = client();
    let mut wrong = Vec::new();
    let mut stays = |what: &str| {
        if let Some(found) = installed_app_with(&at.bin, None) {
            wrong.push(format!("{what}: {found:?} was found"));
        }
        if at.record.symlink_metadata().is_err() {
            wrong.push(format!("{what}: the record was removed"));
        }
    };

    std::fs::create_dir(&at.record).unwrap();
    stays("a record that cannot be read");
    std::fs::remove_dir(&at.record).unwrap();
    for (what, text) in [
        ("an empty record", b"".to_vec()),
        ("a record without a path", b"version=v0.9.10\n".to_vec()),
        ("a record that is no text", b"path=\xff\xfe\n".to_vec()),
        ("a path from nowhere", b"path=Ragon.app\nversion=v0.9.10\n".to_vec()),
    ] {
        std::fs::write(&at.record, text).unwrap();
        stays(what);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let circle = at.root.join("circle");
        symlink(&circle, &circle).unwrap();
        let file = at.root.join("file");
        std::fs::write(&file, "").unwrap();
        let nowhere = at.root.join("nowhere");
        symlink("gone", &nowhere).unwrap();
        for (what, app) in [
            ("an app behind a link to itself", circle.join("Ragon.app")),
            ("an app below a file", file.join("Ragon.app")),
            ("an app that is a link to nothing", nowhere),
        ] {
            std::fs::write(&at.record, naming(&app)).unwrap();
            stays(what);
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The other half of tracker #4388: an app that is gone still takes its record with it.
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
#[test]
fn an_app_that_is_gone_still_takes_its_record_with_it() {
    let at = client();
    assert_eq!(installed_app_with(&at.bin, None), None, "no record");
    let app = at.root.join("Ragon.app");
    std::fs::write(&at.record, naming(&app)).unwrap();
    assert_eq!(installed_app_with(&at.bin, None), None, "the app was removed");
    assert!(!at.record.exists(), "its record goes with it");
    std::fs::create_dir(&app).unwrap();
    std::fs::write(&at.record, naming(&app)).unwrap();
    let (file, record) = installed_app_with(&at.bin, None).unwrap();
    assert_eq!((file, record.path), (at.record.clone(), app));
}

/// Tracker #4195: with an administrator's rights a setup is started only from a place that ordinary users
/// cannot change. Elsewhere another file can have taken its name since it was compared.
#[test]
fn an_administrator_starts_no_setup_that_others_can_exchange() {
    let at = client();
    let ran = at.bin.join("ran");
    #[cfg(unix)]
    let setup = {
        use std::os::unix::fs::PermissionsExt;
        let setup = at.bin.join("Ragon-Setup-0.9.13-x64.exe");
        std::fs::write(&setup, format!("#!/bin/sh\necho \"$1\" > '{}'\n", ran.display())).unwrap();
        std::fs::set_permissions(&setup, std::fs::Permissions::from_mode(0o777)).unwrap();
        setup
    };
    // In the user's temporary folder, as the real one was: its access list lets the user change it.
    #[cfg(windows)]
    let setup = {
        let setup = at.bin.join("Ragon-Setup-0.9.13-x64.cmd");
        std::fs::write(&setup, "@echo off\r\n(echo %~1)>\"%~dp0ran\"\r\n").unwrap();
        setup
    };
    let refused = run_app_setup(&setup, true, ragon_update_rollback::only_administrators_write);
    assert!(!ran.exists(), "the setup ran with an administrator's rights");
    let why = format!("{:#}", refused.unwrap_err());
    assert!(why.contains("can be changed without administrator rights"), "{why}");
    assert!(why.contains("from an ordinary terminal"), "{why}");

    // The user's own start, and a place that only administrators change.
    let anyone: Judge = |_| Err("not asked without an administrator's rights".into());
    let administrators: Judge = |_| Ok(());
    for (administrator, trusted) in [(false, anyone), (true, administrators)] {
        run_app_setup(&setup, administrator, trusted).unwrap();
        assert_eq!(std::fs::read_to_string(&ran).unwrap().trim_end(), "/S");
        std::fs::remove_file(&ran).unwrap();
    }
}
