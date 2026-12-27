//! What only Windows has to prove: access lists, junctions, and names and folders held by handle.

use std::fs;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::git_store::RelPath;
use super::tests::{link_dir, unlink_dir};
use super::*;

const EVERYONE: &str = "*S-1-1-0";

struct Fixture {
    root: tempfile::TempDir,
    home: PathBuf,
    folder: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("user").join(".ragon");
        let folder = root.path().join("user").join("Documents").join("Ragon");
        fs::create_dir_all(&folder).unwrap();
        Self { root, home, folder }
    }

    fn open(&self) -> Result<SnapshotStore, UndoError> {
        SnapshotStore::open_with_home_check(&self.home, &self.folder, Limits::default(), None)
    }

    /// `desk` with two entries: all rights for this user, and these for everyone.
    fn desk_for_everyone(&self, rights: &str) {
        let desk = self.home.join("desk");
        fs::create_dir_all(&desk).unwrap();
        let (mine, all) = (format!("{}:(OI)(CI)(F)", me()), format!("{EVERYONE}:(OI)(CI)({rights})"));
        icacls(&desk, &["/inheritance:r", "/grant:r", &mine, &all]);
    }

    fn outside(&self) -> PathBuf {
        let outside = self.root.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        outside
    }
}

fn icacls(path: &Path, args: &[&str]) -> String {
    let out = Command::new("icacls.exe").arg(path).args(args).output().unwrap();
    assert!(out.status.success(), "icacls {} {args:?}: {out:?}", path.display());
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The entries of the access list, as `icacls` prints them: `account:(flags)(rights)`.
fn access(path: &Path) -> Vec<String> {
    let text = icacls(path, &[]);
    let text = text.strip_prefix(&path.display().to_string()).unwrap();
    let mut entries: Vec<String> = text
        .lines()
        .take_while(|line| !line.trim().is_empty())
        .map(|line| line.trim().to_string())
        .collect();
    entries.sort();
    entries
}

fn me() -> String {
    let out = Command::new("whoami.exe").output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// Two entries, this user's and the system's, both full, neither from the folder above.
fn assert_private(path: &Path) {
    let entries = access(path);
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert!(entries.iter().all(|e| e.ends_with("(OI)(CI)(F)")), "{entries:?}");
    let me = format!("{}:", me()).to_lowercase();
    assert!(entries.iter().any(|e| e.to_lowercase().starts_with(&me)), "{entries:?}");
}

#[test]
fn a_new_store_is_private_and_others_may_still_read_the_desk_folder() {
    let fx = Fixture::new();
    fx.desk_for_everyone("RX");
    let before = access(&fx.home.join("desk"));

    let store = fx.open().unwrap();
    fs::write(fx.folder.join("a"), b"1").unwrap();
    store.snapshot(Some("t")).unwrap();

    assert_eq!(access(&fx.home.join("desk")), before);
    assert_private(&fx.home.join("desk").join("undo"));
    assert_private(store.store_dir());
    // What Git and Ragon wrote in it names nobody else.
    for name in ["snapshots.json", "HEAD", "objects"] {
        assert_eq!(access(&store.store_dir().join(name)).len(), 2, "{name}");
    }
}

/// Who may write in `desk` could put a folder of this user, filled by others, in the store's place.
#[test]
fn others_can_no_longer_write_in_the_desk_folder() {
    let fx = Fixture::new();
    let desk = fx.home.join("desk");
    fx.desk_for_everyone("M");
    let before = access(&desk);
    assert!(before.iter().any(|e| e.ends_with("(OI)(CI)(M)")), "{before:?}");

    fx.open().unwrap();
    let after = access(&desk);
    assert_eq!(after.len(), 2, "{after:?}");
    assert!(after.iter().any(|e| e.ends_with("(OI)(CI)(RX)")), "{after:?}");
    let me = format!("{}:(OI)(CI)(F)", me()).to_lowercase();
    assert!(after.iter().any(|e| e.to_lowercase() == me), "{after:?}");
    fx.open().unwrap();
    assert_eq!(access(&desk), after);

    // Also when the rights come from the folder above, as they do on a second drive.
    icacls(&fx.home, &["/grant", &format!("{EVERYONE}:(OI)(CI)(M)")]);
    icacls(&desk, &["/reset"]);
    assert!(access(&desk).iter().any(|e| e.ends_with("(I)(OI)(CI)(M)")), "{:?}", access(&desk));
    fx.open().unwrap();
    let after = access(&desk);
    assert!(!after.iter().any(|e| e.contains("(M)") || e.contains("(I)")), "{after:?}");
    assert!(after.iter().any(|e| e.to_lowercase() == me), "{after:?}");
}

#[test]
fn a_store_others_were_let_into_is_made_private_again() {
    let fx = Fixture::new();
    let dir = fx.open().unwrap().store_dir().to_path_buf();
    let undo = dir.parent().unwrap().to_path_buf();
    for open in [&undo, &dir] {
        icacls(open, &["/inheritance:e", "/grant", &format!("{EVERYONE}:(OI)(CI)(F)")]);
        assert!(access(open).len() > 2);
    }
    fx.open().unwrap();
    assert_private(&undo);
    assert_private(&dir);
}

#[test]
fn a_junction_in_the_path_of_the_store_is_refused() {
    let fx = Fixture::new();
    let id = fx.open().unwrap().id().to_string();
    let desk = fx.home.join("desk");
    for link in [desk.join("undo").join(&id), desk.join("undo"), desk.clone(), fx.home.clone()] {
        let outside = fx.outside();
        fs::remove_dir_all(&link).unwrap();
        link_dir(&outside, &link);
        let result = fx.open();
        assert!(matches!(result, Err(UndoError::UnsafeStore(_))), "{}: {result:?}", link.display());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0, "{}", link.display());
        unlink_dir(&link);
        fs::create_dir_all(&link).unwrap();
    }
}

#[test]
fn nobody_replaces_the_store_or_a_folder_above_it_while_it_is_open() {
    let fx = Fixture::new();
    let store = fx.open().unwrap();
    let desk = fx.home.join("desk");
    let away = fx.root.path().join("away");
    for held in [store.store_dir(), &desk.join("undo"), &desk, &fx.home] {
        assert!(fs::rename(held, &away).is_err(), "{}", held.display());
    }
    drop(store);
    fs::rename(&fx.home, &away).unwrap();
}

#[test]
fn a_junction_in_the_folder_is_kept_as_a_junction_and_never_followed() {
    let fx = Fixture::new();
    let outside = fx.outside();
    fs::write(outside.join("theirs"), b"outside").unwrap();
    let sub = fx.folder.join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join("mine"), b"inside").unwrap();
    let store = fx.open().unwrap();
    store.snapshot_at(Some("t"), None, 1).unwrap();

    // A tool call puts a junction in the place of the folder.
    fs::remove_dir_all(&sub).unwrap();
    link_dir(&outside, &sub);
    let undone = store.undo_at(UndoTarget::Latest, 2).unwrap();
    assert!(!fs::symlink_metadata(&sub).unwrap().is_symlink());
    assert_eq!(fs::read(sub.join("mine")).unwrap(), b"inside");
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);

    // Nothing behind the junction is in the store, and it comes back as what it was.
    let kept = git_store::read_snapshot_tree(store.store_dir(), undone.saved_present.id).unwrap();
    let kept: Vec<_> = kept.iter().map(|(rel, e)| (rel.display_lossy(), e.mode.as_str())).collect();
    assert_eq!(kept, [("sub".to_string(), "120000")]);
    store.undo_at(UndoTarget::Change(undone.saved_present.id), 3).unwrap();
    assert!(fs::symlink_metadata(&sub).unwrap().is_symlink());
    assert_eq!(fs::read(sub.join("theirs")).unwrap(), b"outside");
    assert!(!outside.join("mine").exists());
}

#[test]
fn a_folder_above_a_document_cannot_be_moved_while_the_document_is_put_back() {
    let fx = Fixture::new();
    let deep = fx.folder.join("a").join("b");
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("doc"), b"1").unwrap();
    let store = fx.open().unwrap();
    store.snapshot_at(Some("t"), None, 1).unwrap();
    let scan = store
        .workspace
        .capture(store.store_dir(), MAX_FILE_BYTES, SnapshotKind::BeforeUndo)
        .unwrap();
    let rel = RelPath::from_bytes(b"a/b/doc").unwrap();
    let away = fx.outside().join("away");

    let parent = store.workspace.verified_parent(&rel, &scan).unwrap();
    for held in [&deep, &fx.folder.join("a"), &fx.folder] {
        assert!(fs::rename(held, &away).is_err(), "{}", held.display());
    }
    store.workspace.verify_after_move(&parent).unwrap();
    drop(parent);

    // Without the pins it moves, and a junction in its place is not entered.
    fs::rename(fx.folder.join("a"), &away).unwrap();
    link_dir(&away, &fx.folder.join("a"));
    assert!(store.workspace.verified_parent(&rel, &scan).is_err());
}

#[test]
fn a_document_open_in_another_program_stops_the_undo_before_any_change() {
    let fx = Fixture::new();
    let doc = fx.folder.join("report.docx");
    fs::write(&doc, b"before").unwrap();
    let store = fx.open().unwrap();
    store.snapshot_at(Some("t"), None, 1).unwrap();
    fs::write(&doc, b"after").unwrap();
    // Sorts before the document, so it would be removed first.
    let surplus = fx.folder.join("a-surplus");
    fs::write(&surplus, b"made by the tool").unwrap();

    const SHARE_READ_WRITE: u32 = 3;
    let open = fs::OpenOptions::new().read(true).share_mode(SHARE_READ_WRITE).open(&doc).unwrap();
    let refused = store.undo_at(UndoTarget::Latest, 2).unwrap_err().to_string();
    assert!(refused.contains("report.docx"), "{refused}");
    assert_eq!(fs::read(&doc).unwrap(), b"after");
    assert_eq!(fs::read(&surplus).unwrap(), b"made by the tool");

    drop(open);
    store.undo_at(UndoTarget::Change(1), 3).unwrap();
    assert_eq!(fs::read(&doc).unwrap(), b"before");
    assert!(!surplus.exists());
}

/// A document gets back the rights of its folder only when it had just those.
#[test]
fn a_document_comes_back_with_no_more_rights_than_it_had() {
    let fx = Fixture::new();
    let sub = fx.folder.join("sub");
    let elsewhere = fx.outside();
    fs::write(elsewhere.join("moved"), b"moved").unwrap();
    icacls(&fx.folder, &["/grant", &format!("{EVERYONE}:(OI)(CI)(R)")]);
    fs::create_dir(&sub).unwrap();
    for name in ["shared", "secret"] {
        fs::write(sub.join(name), name).unwrap();
    }
    let only_me = format!("{}:(F)", me());
    icacls(&sub.join("secret"), &["/inheritance:r", "/grant:r", &only_me]);
    // A move keeps the list of the folder the file was made in, marked as taken from above.
    fs::rename(elsewhere.join("moved"), sub.join("moved")).unwrap();
    let (folder_before, before) = (access(&sub), access(&sub.join("shared")));
    assert!(before.iter().any(|e| e.ends_with("(I)(R)")), "{before:?}");

    let store = fx.open().unwrap();
    store.snapshot_at(Some("t"), None, 1).unwrap();
    fs::remove_dir_all(&sub).unwrap();
    store.undo_at(UndoTarget::Latest, 2).unwrap();

    assert_eq!(access(&sub), folder_before);
    assert_eq!(access(&sub.join("shared")), before);
    for name in ["secret", "moved"] {
        let entries = access(&sub.join(name));
        assert_eq!(entries.len(), 2, "{name}: {entries:?}");
        assert!(entries.iter().all(|e| !e.contains("(I)")), "{name}: {entries:?}");
        assert_eq!(fs::read(sub.join(name)).unwrap(), name.as_bytes());
    }
}

#[test]
fn a_name_that_leads_elsewhere_is_refused() {
    for bad in ["a\\b", "..\\b", "a:b", "sub/doc:stream", "C:", "sub/..", "\\\\server"] {
        assert!(RelPath::from_bytes(bad.as_bytes()).is_err(), "{bad}");
    }
    assert!(RelPath::from_bytes(&[b'a', 0xED, 0x20]).is_err());
    assert!(RelPath::from_bytes("sub/doc".as_bytes()).is_ok());
}

#[test]
fn odd_names_and_long_paths_come_back() {
    let fx = Fixture::new();
    // Half a surrogate pair, which NTFS allows and no UTF-8 has.
    let half = std::ffi::OsString::from_wide(&[0x61, 0xD83D, 0x62]);
    let mut deep = fs::canonicalize(&fx.folder).unwrap();
    for _ in 0..8 {
        deep.push("a folder with a rather long name, forty");
    }
    fs::create_dir_all(&deep).unwrap();
    let docs = [fx.folder.join(half), deep.join("doc"), fx.folder.join("Größe 😀.txt")];
    for doc in &docs {
        fs::write(doc, b"before").unwrap();
    }
    let store = fx.open().unwrap();
    store.snapshot_at(Some("t"), None, 1).unwrap();
    for doc in &docs {
        fs::remove_file(doc).unwrap();
    }
    store.undo_at(UndoTarget::Latest, 2).unwrap();
    for doc in &docs {
        assert_eq!(fs::read(doc).unwrap(), b"before", "{}", doc.display());
    }
}
