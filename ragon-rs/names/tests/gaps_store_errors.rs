//! The claim store's error paths: a failed write leaves the table as it was (put, replace and
//! remove), a store that outgrows its size cap is refused, an oversized or linked store file is not
//! read, and the file is private to its owner.

use ragon_names::store::{Record, Store};
use std::path::PathBuf;

fn dir(label: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("names-store-err-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn rec(name: &str, address: &str) -> Record {
    Record { name: name.into(), address: address.into(), public_key: "AB".into(), updated: 7 }
}

/// A store whose parent folder does not exist opens empty (no file yet) but cannot persist.
fn unwritable(d: &std::path::Path) -> Store {
    Store::open(d.join("gone").join("names.json")).unwrap()
}

#[test]
fn a_failed_write_of_a_new_name_leaves_the_table_empty() {
    let d = dir("put-new");
    let mut s = unwritable(&d);
    assert!(s.put(rec("alpha", "addr-one")).is_err());
    assert!(s.is_empty());
    assert!(s.get("alpha").is_none());
    assert_eq!(s.count_key("ab"), 0);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_failed_replace_and_a_failed_remove_restore_the_old_record() {
    let d = dir("replace");
    let path = d.join("names.json");
    let mut s = Store::open(path.clone()).unwrap();
    s.put(rec("alpha", "addr-one")).unwrap();
    // Make every later write fail: the folder goes away under the open store.
    std::fs::remove_dir_all(&d).unwrap();
    assert!(s.put(rec("alpha", "addr-two")).is_err());
    assert_eq!(s.get("alpha").unwrap().address, "addr-one");
    assert!(s.remove("alpha").is_err());
    assert_eq!(s.get("alpha").unwrap().address, "addr-one");
    assert_eq!(s.len(), 1);
    // Removing a name that is not there still persists the table, so it fails the same way.
    assert!(s.remove("nobody").is_err());
    assert_eq!(s.len(), 1);
}

#[test]
fn a_store_that_would_exceed_its_size_cap_is_refused_and_unchanged() {
    let d = dir("full");
    let path = d.join("names.json");
    let mut s = Store::open(path.clone()).unwrap();
    s.put(rec("alpha", "addr-one")).unwrap();
    let before = std::fs::read(&path).unwrap();
    let mut big = rec("bravo", "addr-one");
    big.address = "x".repeat(9 * 1024 * 1024);
    let err = s.put(big).unwrap_err();
    assert!(err.contains("full"), "{err}");
    assert!(s.get("bravo").is_none());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn an_oversized_store_file_is_an_error_not_an_empty_table() {
    let d = dir("oversize");
    let path = d.join("names.json");
    let pad = " ".repeat(8 * 1024 * 1024 + 1);
    std::fs::write(&path, format!("[]{pad}")).unwrap();
    let err = Store::open(path.clone()).err().expect("refused");
    assert!(err.contains("store file"), "{err}");
    // Exactly at the cap it is still read.
    let pad = " ".repeat(8 * 1024 * 1024 - 2);
    std::fs::write(&path, format!("[]{pad}")).unwrap();
    assert!(Store::open(path).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_store_path_that_is_a_folder_is_an_error() {
    let d = dir("folder");
    let path = d.join("names.json");
    std::fs::create_dir(&path).unwrap();
    assert!(Store::open(path).is_err());
    let _ = std::fs::remove_dir_all(&d);
}

#[cfg(unix)]
#[test]
fn a_linked_store_file_is_not_followed_and_the_written_file_is_private() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let d = dir("link");
    let real = d.join("real.json");
    std::fs::write(&real, "[]").unwrap();
    let link = d.join("names.json");
    symlink(&real, &link).unwrap();
    assert!(Store::open(link).is_err());
    let path = d.join("own.json");
    let mut s = Store::open(path.clone()).unwrap();
    s.put(rec("alpha", "addr-one")).unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    let _ = std::fs::remove_dir_all(&d);
}
