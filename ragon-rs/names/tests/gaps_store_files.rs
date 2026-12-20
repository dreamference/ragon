//! The claim store's file handling: the size limits, what is not a regular file, and a failed
//! write leaving the table (and the file) as they were.

use ragon_names::store::{Record, Store};
use std::path::PathBuf;

fn dir(label: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("names-gap-files-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn rec(name: &str, pad: usize) -> Record {
    Record { name: name.into(), address: "8.8.8.8".into(), public_key: "ab".repeat(pad.max(1)), updated: 1 }
}

#[test]
fn a_store_file_over_eight_mebibytes_is_refused_and_left_alone() {
    let d = dir("big");
    let path = d.join("names.json");
    let junk = format!("[{}]", " ".repeat(8 * 1024 * 1024 + 1));
    std::fs::write(&path, &junk).unwrap();
    let error = Store::open(path.clone()).err().expect("an oversize store must not open");
    assert!(error.contains("too large"), "{error}");
    assert_eq!(std::fs::metadata(&path).unwrap().len(), junk.len() as u64);
    // Exactly at the limit is not oversize: it reaches the parser (blank array padding is valid JSON).
    let at_limit = format!("[{}]", " ".repeat(8 * 1024 * 1024 - 2));
    std::fs::write(&path, at_limit).unwrap();
    assert!(Store::open(path).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_put_that_would_outgrow_the_store_fails_and_rolls_back() {
    let d = dir("full");
    let path = d.join("names.json");
    let mut store = Store::open(path.clone()).unwrap();
    store.put(rec("small", 1)).unwrap();
    let before = std::fs::read(&path).unwrap();
    let error = store.put(rec("huge", 5 * 1024 * 1024)).unwrap_err();
    assert!(error.contains("full"), "{error}");
    assert!(store.get("huge").is_none());
    assert_eq!(store.len(), 1);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    // The table still works afterwards, and the file on disk is still the old one.
    store.put(rec("next", 1)).unwrap();
    assert_eq!(Store::open(path).unwrap().len(), 2);
    let _ = std::fs::remove_dir_all(&d);
}

#[cfg(unix)]
#[test]
fn a_store_path_that_is_a_symlink_or_a_directory_is_refused() {
    use std::os::unix::fs::symlink;
    let d = dir("links");
    let target = d.join("elsewhere.json");
    std::fs::write(&target, "[]").unwrap();
    let link = d.join("names.json");
    symlink(&target, &link).unwrap();
    assert!(Store::open(link).is_err(), "a symlinked store file must not be followed");
    let folder = d.join("folder.json");
    std::fs::create_dir(&folder).unwrap();
    assert!(Store::open(folder).is_err());
    let _ = std::fs::remove_dir_all(&d);
}

#[cfg(unix)]
#[test]
fn a_failed_write_to_an_unwritable_folder_rolls_back_a_put_and_a_remove() {
    use std::os::unix::fs::PermissionsExt;
    let d = dir("readonly");
    let sub = d.join("data");
    std::fs::create_dir(&sub).unwrap();
    let path = sub.join("names.json");
    let mut store = Store::open(path.clone()).unwrap();
    store.put(rec("kept", 1)).unwrap();
    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o500)).unwrap();
    // A superuser can write anyway; the rollback is only observable for everybody else.
    if std::fs::write(sub.join("probe"), "x").is_ok() {
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _ = std::fs::remove_dir_all(&d);
        return;
    }
    assert!(store.put(rec("lost", 1)).is_err());
    assert!(store.get("lost").is_none());
    assert!(store.remove("kept").is_err());
    assert!(store.get("kept").is_some());
    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(Store::open(path).unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&d);
}
