use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

use super::*;

struct Fixture {
    _root: TempDir,
    user_home: PathBuf,
    ragon_home: PathBuf,
    folder: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = TempDir::new().expect("tempdir");
        // By its full name, as the store keeps the folder: a draft named by a short one (`RUNNER~1`
        // in TEMP on Windows) counts as outside it.
        let user_home = workspace::os::canonicalize(root.path()).expect("full name").join("home");
        let ragon_home = user_home.join(".ragon");
        let folder = user_home.join("Documents").join("DeskTask");
        fs::create_dir_all(&folder).expect("create desk folder");
        Self {
            _root: root,
            user_home,
            ragon_home,
            folder,
        }
    }

    fn store(&self) -> SnapshotStore {
        SnapshotStore::open_with_home_check(
            &self.ragon_home,
            &self.folder,
            Limits::default(),
            Some(&self.user_home),
        )
        .expect("open store")
    }

    fn cli(&self, args: &[&str]) -> (i32, String, String) {
        let argv: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_cli_with_io(
            &argv,
            Some(&self.folder),
            Some(self.ragon_home.as_os_str()),
            Some(&self.user_home),
            None,
            None,
            &mut out,
            &mut err,
        );
        (
            code,
            String::from_utf8_lossy(&out).into_owned(),
            String::from_utf8_lossy(&err).into_owned(),
        )
    }
}

#[test]
fn snapshot_recovers_after_interrupted_index_write() {
    let fixture = Fixture::new();
    let document = fixture.folder.join("document.txt");
    fs::write(&document, b"before").unwrap();
    let store = fixture.store();
    let before = store.snapshot(None).unwrap().snapshot;
    let interrupted = store.store_dir().join("index.lock");
    fs::write(&interrupted, b"partial index").unwrap();
    drop(store);

    let store = fixture.store();
    fs::write(&document, b"after").unwrap();
    let after = store.snapshot(None).expect("an interrupted Git index must not block a new snapshot").snapshot;

    assert_eq!(
        store.list().unwrap().iter().map(|record| record.id).collect::<Vec<_>>(),
        [before.id, after.id],
    );
    assert_eq!(fs::read(&interrupted).unwrap(), b"partial index");
    store.undo(UndoTarget::Change(before.id)).unwrap();
    assert_eq!(fs::read(&document).unwrap(), b"before");
}

/// A link to a directory: a symbolic link, or on Windows a junction, which every user may make.
pub(super) fn link_dir(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let line = format!("/d /c mklink /J \"{}\" \"{}\"", link.display(), target.display());
        let out = Command::new("cmd.exe").raw_arg(line).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
}

/// Removes what [`link_dir`] made, not what it leads to.
pub(super) fn unlink_dir(link: &Path) {
    #[cfg(unix)]
    fs::remove_file(link).unwrap();
    #[cfg(windows)]
    fs::remove_dir(link).unwrap();
}

fn is_confinement_refusal(err: &UndoError) -> bool {
    matches!(err, UndoError::UnsafeFolder(message)
        if message == "this system cannot confine the required undo move to the selected folder")
}

fn supports_nested_moves(store: &SnapshotStore) -> bool {
    match store.workspace.check_nested_move_confinement(store.store_dir()) {
        Ok(()) => true,
        Err(err) if is_confinement_refusal(&err) => false,
        Err(err) => panic!("checking nested move confinement: {err}"),
    }
}

fn assert_confinement_refusal<T: std::fmt::Debug>(result: Result<T, UndoError>) {
    let err = result.unwrap_err();
    assert!(is_confinement_refusal(&err), "{err}");
}

#[test]
fn spec_constants_match_q7() {
    assert_eq!(MAX_FILE_BYTES, 200 * 1024 * 1024);
    assert_eq!(MAX_STORE_BYTES, 2 * 1024 * 1024 * 1024);
    assert_eq!(MAX_AGE_SECS, 30 * 24 * 60 * 60);
}

#[test]
fn three_changes_undo_the_second_then_undo_the_undo() {
    let fx = Fixture::new();
    let store = fx.store();

    fs::write(fx.folder.join("report.txt"), "v0\n").unwrap();
    fs::write(fx.folder.join("keep.txt"), "untouched\n").unwrap();

    // Snapshot #1 before Change 1.
    let s1 = store.snapshot_at(Some("task-1"), None, 100).unwrap();
    assert_eq!(s1.snapshot.id, 1);
    fs::write(fx.folder.join("report.txt"), "v1\n").unwrap();
    fs::write(fx.folder.join("c1.txt"), "one\n").unwrap();

    // Snapshot #2 before Change 2.
    let s2 = store.snapshot_at(Some("task-1"), None, 110).unwrap();
    assert_eq!(s2.snapshot.id, 2);
    fs::write(fx.folder.join("report.txt"), "v2\n").unwrap();
    fs::write(fx.folder.join("c2.txt"), "two\n").unwrap();

    // Snapshot #3 before Change 3.
    let s3 = store.snapshot_at(Some("task-1"), None, 120).unwrap();
    assert_eq!(s3.snapshot.id, 3);
    fs::write(fx.folder.join("report.txt"), "v3\n").unwrap();
    fs::write(fx.folder.join("c3.txt"), "three\n").unwrap();

    // Undo the second change (`ragon desk undo --change 2`).
    let (code, stdout, stderr) = fx.cli(&["--change", "2"]);
    assert_eq!(code, 0, "stderr={stderr}");
    assert!(stdout.contains("snapshot #2"), "stdout={stdout}");
    assert_eq!(fs::read_to_string(fx.folder.join("report.txt")).unwrap(), "v1\n");
    assert_eq!(fs::read_to_string(fx.folder.join("c1.txt")).unwrap(), "one\n");
    assert!(!fx.folder.join("c2.txt").exists());
    assert!(!fx.folder.join("c3.txt").exists());
    assert_eq!(
        fs::read_to_string(fx.folder.join("keep.txt")).unwrap(),
        "untouched\n"
    );

    // Undo the undo (`ragon desk undo` with no flags restores the pre-undo snapshot #4).
    let (code2, stdout2, stderr2) = fx.cli(&[]);
    assert_eq!(code2, 0, "stderr={stderr2}");
    assert!(stdout2.contains("snapshot #4"), "stdout={stdout2}");
    assert_eq!(fs::read_to_string(fx.folder.join("report.txt")).unwrap(), "v3\n");
    assert_eq!(fs::read_to_string(fx.folder.join("c1.txt")).unwrap(), "one\n");
    assert_eq!(fs::read_to_string(fx.folder.join("c2.txt")).unwrap(), "two\n");
    assert_eq!(fs::read_to_string(fx.folder.join("c3.txt")).unwrap(), "three\n");
    assert_eq!(
        fs::read_to_string(fx.folder.join("keep.txt")).unwrap(),
        "untouched\n"
    );
}

/// The value of one extended attribute of a file, or `None` where the file does not have it.
#[cfg(any(target_os = "linux", target_vendor = "apple"))]
fn attribute(file: &Path, name: &str) -> Option<Vec<u8>> {
    let mut value = [0u8; 256];
    let length = rustix::fs::getxattr(file, name, &mut value[..]).ok()?;
    Some(value[..length].to_vec())
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
fn set_attribute(file: &Path, name: &str, value: &[u8]) {
    rustix::fs::setxattr(file, name, value, rustix::fs::XattrFlags::empty()).expect("set attribute");
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
#[test]
fn undo_brings_a_deleted_file_back_with_its_extended_attributes() {
    let fx = Fixture::new();
    let store = fx.store();
    // A `:` is an ordinary character of a name here, and of the name of an attribute.
    let file = fx.folder.join("plan: draft.txt");
    fs::write(&file, "text\n").unwrap();
    set_attribute(&file, "user.ragon:tags", b"red\0blue");
    set_attribute(&file, "user.ragon.empty", b"");
    // Longer than the first buffer it is read into.
    set_attribute(&file, "user.ragon.long", &[b'x'; 2000]);

    store.snapshot_at(Some("task"), None, 100).unwrap();
    fs::remove_file(&file).unwrap();
    store.undo_at(UndoTarget::Latest, 110).unwrap();

    assert_eq!(fs::read_to_string(&file).unwrap(), "text\n");
    assert_eq!(attribute(&file, "user.ragon:tags").as_deref(), Some(&b"red\0blue"[..]));
    assert_eq!(attribute(&file, "user.ragon.empty").as_deref(), Some(&b""[..]));
    let mut long = [0u8; 4096];
    let length = rustix::fs::getxattr(&file, "user.ragon.long", &mut long[..]).unwrap();
    assert_eq!(&long[..length], &[b'x'; 2000]);
}

// bug #4694: an attribute counts towards the size of its file, and is read no further than that.
#[cfg(any(target_os = "linux", target_vendor = "apple"))]
#[test]
fn a_file_with_an_attribute_over_the_limit_is_not_stored() {
    let fx = Fixture::new();
    let limits = Limits { max_file_bytes: 100, ..Limits::default() };
    let store = SnapshotStore::open_with_home_check(&fx.ragon_home, &fx.folder, limits, Some(&fx.user_home)).unwrap();
    let file = fx.folder.join("small.txt");
    fs::write(&file, "text\n").unwrap();
    set_attribute(&file, "user.ragon.long", &[b'x'; 2000]);

    let taken = store.snapshot_at(Some("task"), None, 100).unwrap();

    assert_eq!(taken.snapshot.oversized.len(), 1);
    assert_eq!(taken.snapshot.unkept_streams, ["small.txt"]);
}

// bug #4694: a change to an attribute alone is a change like any other.
#[cfg(any(target_os = "linux", target_vendor = "apple"))]
#[test]
fn undo_puts_a_changed_extended_attribute_back() {
    let fx = Fixture::new();
    let store = fx.store();
    let file = fx.folder.join("report.txt");
    fs::write(&file, "text\n").unwrap();
    set_attribute(&file, "user.ragon.tag", b"before");

    store.snapshot_at(Some("task"), None, 100).unwrap();
    set_attribute(&file, "user.ragon.tag", b"after");
    let outcome = store.undo_at(UndoTarget::Latest, 110).unwrap();

    assert_eq!(attribute(&file, "user.ragon.tag").as_deref(), Some(&b"before"[..]));
    assert!(outcome.unset_attributes.is_empty());
    store.undo_at(UndoTarget::Latest, 120).unwrap();
    assert_eq!(attribute(&file, "user.ragon.tag").as_deref(), Some(&b"after"[..]));
}

// bug #4694: a snapshot from before attributes were stored must not take them off a file.
#[cfg(any(target_os = "linux", target_vendor = "apple"))]
#[test]
fn a_snapshot_without_attributes_leaves_those_of_unchanged_files() {
    let fx = Fixture::new();
    let store = fx.store();
    let file = fx.folder.join("tagged.txt");
    let other = fx.folder.join("other.txt");
    fs::write(&file, "text\n").unwrap();
    fs::write(&other, "before\n").unwrap();
    store.snapshot_at(Some("task"), None, 100).unwrap();

    // As an earlier release wrote the list.
    let metadata = store.store_dir.join(METADATA_FILE);
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&metadata).unwrap()).unwrap();
    for record in json["snapshots"].as_array_mut().unwrap() {
        record.as_object_mut().unwrap().remove("attributes_read").expect("recorded");
    }
    fs::write(&metadata, serde_json::to_vec(&json).unwrap()).unwrap();
    set_attribute(&file, "user.ragon.tag", b"kept");
    assert!(matches!(store.undo_at(UndoTarget::Latest, 110), Err(UndoError::NoDifferentSnapshot)));

    fs::write(&other, "after\n").unwrap();
    store.undo_at(UndoTarget::Latest, 120).unwrap();
    assert_eq!(fs::read_to_string(&other).unwrap(), "before\n");
    assert_eq!(attribute(&file, "user.ragon.tag").as_deref(), Some(&b"kept"[..]));
}

// bug #5936: a different task can take a snapshot after the window chose an ID.
#[test]
fn numbered_restore_refuses_a_snapshot_chosen_before_another_task() {
    let fx = Fixture::new();
    let store = fx.store();
    let file = fx.folder.join("notes.txt");
    fs::write(&file, b"task A start").unwrap();
    let first = store.snapshot(Some("a")).unwrap().snapshot.id.to_string();
    fs::write(&file, b"task A work").unwrap();
    let recovery = store.undo(UndoTarget::Change(first.parse().unwrap()))
        .unwrap().saved_present.id.to_string();
    fs::write(&file, b"task B start").unwrap();
    store.snapshot(Some("b")).unwrap();
    fs::write(&file, b"task B work").unwrap();
    let count = store.list().unwrap().len();

    for id in [&first, &recovery] {
        let (code, _, err) = fx.cli(&["--change", id, "--for-task", "a", "--json"]);
        assert_eq!(code, 1, "{err}");
        assert!(err.contains("Nothing to undo"), "{err}");
        assert_eq!(fs::read(&file).unwrap(), b"task B work");
        assert_eq!(store.list().unwrap().len(), count);
    }
}

#[test]
fn undo_task_restores_start_of_latest_task_without_losing_earlier_tasks() {
    let fx = Fixture::new();
    let store = fx.store();

    fs::write(fx.folder.join("budget.csv"), "base\n").unwrap();

    // Earlier task A.
    store.snapshot_at(Some("task-a"), None, 100).unwrap();
    fs::write(fx.folder.join("budget.csv"), "after-a\n").unwrap();
    fs::write(fx.folder.join("from_a.txt"), "a\n").unwrap();

    // Current task B makes two changes.
    store.snapshot_at(Some("task-b"), None, 200).unwrap();
    fs::write(fx.folder.join("budget.csv"), "b-step-1\n").unwrap();
    fs::write(fx.folder.join("draft_b1.txt"), "b1\n").unwrap();

    store.snapshot_at(Some("task-b"), None, 210).unwrap();
    fs::write(fx.folder.join("budget.csv"), "b-step-2\n").unwrap();
    fs::remove_file(fx.folder.join("from_a.txt")).unwrap();
    fs::write(fx.folder.join("draft_b2.txt"), "b2\n").unwrap();

    let (code, _out, err) = fx.cli(&["--task"]);
    assert_eq!(code, 0, "err={err}");
    assert_eq!(
        fs::read_to_string(fx.folder.join("budget.csv")).unwrap(),
        "after-a\n"
    );
    assert_eq!(fs::read_to_string(fx.folder.join("from_a.txt")).unwrap(), "a\n");
    assert!(!fx.folder.join("draft_b1.txt").exists());
    assert!(!fx.folder.join("draft_b2.txt").exists());

    // Undo the task-undo itself.
    let (code_redo, _out2, err2) = fx.cli(&[]);
    assert_eq!(code_redo, 0, "err={err2}");
    assert_eq!(
        fs::read_to_string(fx.folder.join("budget.csv")).unwrap(),
        "b-step-2\n"
    );
    assert!(!fx.folder.join("from_a.txt").exists());
    assert_eq!(fs::read_to_string(fx.folder.join("draft_b2.txt")).unwrap(), "b2\n");
}

#[test]
fn unchanged_files_add_no_objects_and_duplicate_states_store_blob_once() {
    let fx = Fixture::new();
    let store = fx.store();

    let payload_a: Vec<u8> = (0..65_536u32)
        .map(|i| ((i.wrapping_mul(2654435761)) >> 24) as u8)
        .collect();
    let payload_b: Vec<u8> = (0..65_536u32)
        .map(|i| ((i.wrapping_mul(1597334677)) >> 24) as u8)
        .collect();

    fs::write(fx.folder.join("slides.pptx"), &payload_a).unwrap();
    fs::write(fx.folder.join("data.xlsx"), &payload_b).unwrap();

    let s1 = store.snapshot_at(Some("t"), None, 100).unwrap();
    let objects_after_1 = count_git_objects(store.store_dir());

    let s2 = store.snapshot_at(Some("t"), None, 101).unwrap();
    let s3 = store.snapshot_at(Some("t"), None, 102).unwrap();
    assert_eq!(s1.snapshot.tree, s2.snapshot.tree);
    assert_eq!(s2.snapshot.tree, s3.snapshot.tree);
    assert_eq!(count_git_objects(store.store_dir()), objects_after_1);

    // Change `slides.pptx` then change it back: the original blob is reused, not duplicated.
    fs::write(fx.folder.join("slides.pptx"), &payload_b).unwrap();
    let _ = store.snapshot_at(Some("t"), None, 103).unwrap();
    let objects_after_swap = count_git_objects(store.store_dir());

    fs::write(fx.folder.join("slides.pptx"), &payload_a).unwrap();
    let s5 = store.snapshot_at(Some("t"), None, 104).unwrap();
    assert_eq!(s5.snapshot.tree, s1.snapshot.tree);
    assert_eq!(count_git_objects(store.store_dir()), objects_after_swap);
}

fn count_git_objects(store_dir: &Path) -> usize {
    let mut count = 0;
    let obj_dir = store_dir.join("objects");
    if let Ok(entries) = fs::read_dir(&obj_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if s.len() == 2 && s.bytes().all(|b| b.is_ascii_hexdigit())
                && let Ok(sub) = fs::read_dir(entry.path())
            {
                count += sub.flatten().count();
            }
        }
    }
    count
}

#[test]
fn files_over_200_mib_are_not_stored_reported_and_preserved_across_undo() {
    let fx = Fixture::new();
    let store = fx.store();

    fs::write(fx.folder.join("letter.docx"), b"initial letter").unwrap();
    let huge_existing = fx.folder.join("recording.mp4");
    let f = fs::File::create(&huge_existing).unwrap();
    f.set_len(MAX_FILE_BYTES + 1).unwrap();
    drop(f);

    let snap = store.snapshot_at(Some("t1"), None, 500).unwrap();
    assert_eq!(snap.snapshot.oversized.len(), 1);
    assert_eq!(snap.snapshot.oversized[0].path, "recording.mp4");
    assert_eq!(snap.snapshot.oversized[0].bytes, MAX_FILE_BYTES + 1);
    assert_eq!(
        snap.notices(),
        vec!["recording.mp4 is over 200 MiB and is not stored for Undo."]
    );
    assert!(
        snap.store_bytes < 1024 * 1024,
        "200+ MiB sparse file must never be hashed into store (got {} bytes)",
        snap.store_bytes
    );

    // Task modifies `letter.docx`, creates a normal draft, and creates another >200 MiB file.
    fs::write(fx.folder.join("letter.docx"), b"edited letter").unwrap();
    fs::write(fx.folder.join("scratch.txt"), b"remove me on undo").unwrap();
    let huge_new = fx.folder.join("big_export.zip");
    let f2 = fs::File::create(&huge_new).unwrap();
    f2.set_len(MAX_FILE_BYTES + 5).unwrap();
    drop(f2);

    let (code, _stdout, stderr) = fx.cli(&[]);
    assert_eq!(code, 0, "stderr={stderr}");
    assert!(stderr.contains("big_export.zip is over 200 MiB"), "stderr={stderr}");
    assert_eq!(fs::read(fx.folder.join("letter.docx")).unwrap(), b"initial letter");
    assert!(!fx.folder.join("scratch.txt").exists());
    // Neither >200 MiB file may be deleted because >200 MiB files are not stored in snapshots.
    assert_eq!(fs::metadata(&huge_existing).unwrap().len(), MAX_FILE_BYTES + 1);
    assert_eq!(fs::metadata(&huge_new).unwrap().len(), MAX_FILE_BYTES + 5);
}

#[test]
fn a_stream_list_left_by_an_interrupted_snapshot_is_dropped() {
    let fx = Fixture::new();
    let store = fx.store();
    let doc = fx.folder.join("document.txt");
    fs::write(&doc, b"before").unwrap();
    let first = store.snapshot_at(Some("t"), None, 1).unwrap().snapshot;
    let interrupted_id = first.id + 1;
    let store_dir = store.store_dir();
    let mut captured = store
        .workspace
        .capture(store_dir, MAX_FILE_BYTES, SnapshotKind::BeforeChange)
        .unwrap();
    let rel = git_store::RelPath::from_bytes(b"document.txt").unwrap();
    let stream_oid = git_store::hash_blob(store_dir, io::Cursor::new(b"interrupted stream")).unwrap();
    // Seed the durable Git state left by a Windows capture before it saves metadata.
    captured
        .entries
        .get_mut(&rel)
        .unwrap()
        .streams
        .insert(b"note".to_vec(), stream_oid.clone());
    let stream_tree = write_streams(store_dir, interrupted_id, &captured.entries)
        .unwrap()
        .unwrap();
    let stream_ref = format!("refs/streams/{interrupted_id}");
    git_store::run_git_checked(store_dir, &["rev-parse", "--verify", &stream_ref], &[]).unwrap();

    drop(store);
    let store = fx.store();
    fs::write(&doc, b"after").unwrap();
    let retry = store.snapshot_at(Some("t"), None, 2).unwrap().snapshot;
    assert_eq!(retry.id, interrupted_id);
    assert_eq!(retry.streams, None);
    assert!(
        git_store::run_git_checked(store.store_dir(), &["rev-parse", "--verify", &stream_ref], &[]).is_err(),
        "a snapshot without streams keeps the interrupted stream ref of its id"
    );
    let retained = store.snapshot_at(Some("t"), None, MAX_AGE_SECS + 3).unwrap();
    assert!(retained.dropped_ids.contains(&interrupted_id));

    let store_dir = store.store_dir();
    let has_ref =
        git_store::run_git_checked(store_dir, &["rev-parse", "--verify", &stream_ref], &[]).is_ok();
    let has_object =
        |oid: &str| git_store::run_git_checked(store_dir, &["cat-file", "-e", oid], &[]).is_ok();
    assert_eq!(
        (has_ref, has_object(&stream_tree), has_object(&stream_oid)),
        (false, false, false),
        "expired snapshot still pins its interrupted stream ref, tree or blob"
    );
}

#[test]
fn a_stream_list_an_older_release_left_is_dropped_with_its_snapshot() {
    let fx = Fixture::new();
    let store = fx.store();
    let doc = fx.folder.join("document.txt");
    fs::write(&doc, b"before").unwrap();
    let first = store.snapshot_at(Some("t"), None, 1).unwrap().snapshot;
    assert_eq!((&first.streams, &first.attributes), (&None, &None));
    // An older release saved this record over the stream ref of an interrupted snapshot.
    let store_dir = store.store_dir();
    let stream_oid = git_store::hash_blob(store_dir, io::Cursor::new(b"interrupted stream")).unwrap();
    let stream_ref = format!("refs/streams/{}", first.id);
    git_store::run_git_checked(store_dir, &["update-ref", &stream_ref, &stream_oid], &[]).unwrap();

    fs::write(&doc, b"after").unwrap();
    let retained = store.snapshot_at(Some("t"), None, MAX_AGE_SECS + 2).unwrap();
    assert_eq!(retained.dropped_ids, vec![first.id]);
    let has_ref =
        git_store::run_git_checked(store_dir, &["rev-parse", "--verify", &stream_ref], &[]).is_ok();
    let has_object = git_store::run_git_checked(store_dir, &["cat-file", "-e", &stream_oid], &[]).is_ok();
    assert_eq!(
        (has_ref, has_object),
        (false, false),
        "dropped snapshot still pins the stream ref or blob its record does not name"
    );
}

#[test]
fn retention_drops_snapshots_past_30_days_and_caps_store_bytes_oldest_first() {
    let fx = Fixture::new();
    // Part 1: 30-day retention.
    let store = fx.store();
    fs::write(fx.folder.join("f.txt"), "day-0").unwrap();
    let s1 = store.snapshot_at(Some("t"), None, 1_000).unwrap();
    fs::write(fx.folder.join("f.txt"), "day-29").unwrap();
    let s2 = store
        .snapshot_at(Some("t"), None, 1_000 + MAX_AGE_SECS - 10)
        .unwrap();
    fs::write(fx.folder.join("f.txt"), "day-31").unwrap();
    let s3 = store
        .snapshot_at(Some("t"), None, 1_000 + MAX_AGE_SECS + 1)
        .unwrap();

    assert_eq!(s3.dropped_ids, vec![s1.snapshot.id]);
    let kept: Vec<u64> = store.list().unwrap().into_iter().map(|r| r.id).collect();
    assert_eq!(kept, vec![s2.snapshot.id, s3.snapshot.id]);
    assert!(matches!(
        store.undo_at(UndoTarget::Change(s1.snapshot.id), 1_000 + MAX_AGE_SECS + 2),
        Err(UndoError::SnapshotNotFound(1))
    ));

    // Part 2: per-folder store byte cap, oldest dropped first.
    let fx_cap = Fixture::new();
    let make_blob = |seed: u32, len: usize| -> Vec<u8> {
        let mut x = seed | 1;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x & 0xff) as u8
            })
            .collect()
    };
    // Cap store to ~240 KiB; each snapshot writes ~90 KiB of incompressible data.
    let capped_limits = Limits {
        max_file_bytes: MAX_FILE_BYTES,
        max_store_bytes: 240 * 1024,
        max_age_secs: MAX_AGE_SECS,
    };
    let capped = SnapshotStore::open_with_home_check(
        &fx_cap.ragon_home,
        &fx_cap.folder,
        capped_limits,
        Some(&fx_cap.user_home),
    )
    .unwrap();

    fs::write(fx_cap.folder.join("blob.bin"), make_blob(11, 90 * 1024)).unwrap();
    let c1 = capped.snapshot_at(Some("t"), None, 100).unwrap();
    let blob2 = make_blob(22, 90 * 1024);
    fs::write(fx_cap.folder.join("blob.bin"), &blob2).unwrap();
    let c2 = capped.snapshot_at(Some("t"), None, 101).unwrap();
    fs::write(fx_cap.folder.join("blob.bin"), make_blob(33, 90 * 1024)).unwrap();
    let c3 = capped.snapshot_at(Some("t"), None, 102).unwrap();

    assert!(c3.store_bytes <= capped_limits.max_store_bytes);
    assert!(c3.dropped_ids.contains(&c1.snapshot.id));
    let remaining: Vec<u64> = capped.list().unwrap().into_iter().map(|r| r.id).collect();
    assert!(!remaining.contains(&c1.snapshot.id));
    assert!(remaining.contains(&c2.snapshot.id));
    assert!(remaining.contains(&c3.snapshot.id));

    // Snapshot #2 is still intact and restorable.
    fs::write(fx_cap.folder.join("blob.bin"), b"after-3").unwrap();
    capped
        .undo_at(UndoTarget::Change(c2.snapshot.id), 103)
        .unwrap();
    assert_eq!(fs::read(fx_cap.folder.join("blob.bin")).unwrap(), blob2);

    // Single snapshot larger than `max_store_bytes` is refused and pruned back under the cap.
    fs::write(fx_cap.folder.join("blob.bin"), make_blob(99, 300 * 1024)).unwrap();
    let over = capped.snapshot_at(Some("t"), None, 104);
    assert!(matches!(over, Err(UndoError::StoreCapExceeded { .. })));
    let on_disk = git_store::directory_bytes(capped.store_dir()).unwrap();
    assert!(
        on_disk <= capped_limits.max_store_bytes,
        "store left over cap: {on_disk}"
    );
}

#[cfg(unix)]
#[test]
fn user_git_repo_and_hostile_config_hooks_attributes_and_gitignore_never_run_or_change() {

    let fx = Fixture::new();
    let tools = fx.user_home.join("evil-tools");
    fs::create_dir_all(&tools).unwrap();
    let marker = fx.user_home.join("ran-marker");

    let make_script = |dir: &Path, name: &str| -> String {
        let p = dir.join(name);
        crate::env::testing::write_script(&p, &format!("#!/bin/sh\necho {name} >> '{}'\ncat\n", marker.display()));
        p.display().to_string()
    };

    // Initialize user's own git repository in the desk folder AND a nested git repo in `sub/`.
    let git_init = |dir: &Path| {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["-c", "user.name=u", "-c", "user.email=u@example.invalid", "init", "-q"])
                .status()
                .unwrap()
                .success()
        );
    };
    git_init(&fx.folder);
    fs::write(fx.folder.join("tracked.txt"), "user-committed\n").unwrap();
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&fx.folder)
            .args(["add", "tracked.txt"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&fx.folder)
            .args([
                "-c",
                "user.name=u",
                "-c",
                "user.email=u@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                "user commit",
            ])
            .status()
            .unwrap()
            .success()
    );
    // Stage an uncommitted change in the user's own `.git/index` to verify it is untouched too.
    fs::write(fx.folder.join("tracked.txt"), "user-staged\n").unwrap();
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&fx.folder)
            .args(["add", "tracked.txt"])
            .status()
            .unwrap()
            .success()
    );

    let sub_repo = fx.folder.join("sub");
    fs::create_dir_all(&sub_repo).unwrap();
    git_init(&sub_repo);
    fs::write(sub_repo.join("nested.txt"), "nested-v1\r\n").unwrap();

    // Install hostile `.git/config`, `.git/hooks/*`, `.gitattributes`, `sub/.gitattributes`, `.gitignore`.
    let evil = make_script(&tools, "evil");
    let hooks_dir = fx.folder.join(".git").join("hooks");
    fs::create_dir_all(&hooks_dir).unwrap();
    for hook in ["pre-commit", "post-commit", "post-checkout", "reference-transaction"] {
        let _ = make_script(&hooks_dir, hook);
    }
    let hostile_cfg = format!(
        "[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n\tfsmonitor = {evil}\n\tpager = {evil}\n\
         [diff]\n\texternal = {evil}\n[filter \"evil\"]\n\tclean = {evil}\n\tsmudge = {evil}\n\trequired = true\n"
    );
    fs::write(fx.folder.join(".git").join("config"), &hostile_cfg).unwrap();
    fs::write(
        fx.folder.join(".gitattributes"),
        "* text eol=lf working-tree-encoding=UTF-16 filter=evil diff=evil\n",
    )
    .unwrap();
    fs::write(
        sub_repo.join(".gitattributes"),
        "* text eol=lf working-tree-encoding=UTF-16 filter=evil diff=evil\n",
    )
    .unwrap();
    fs::write(fx.folder.join(".gitignore"), "*\n").unwrap();

    let exact_bytes = b"PK\x03\x04office-zip\r\n\x00\xffend".to_vec();
    fs::write(fx.folder.join("ignored_budget.xlsx"), &exact_bytes).unwrap();

    let user_head_before = fs::read(fx.folder.join(".git").join("HEAD")).unwrap();
    let user_index_before = fs::read(fx.folder.join(".git").join("index")).unwrap();
    let user_config_before = fs::read(fx.folder.join(".git").join("config")).unwrap();

    let store = fx.store();
    store.snapshot_at(Some("t"), None, 100).unwrap();

    // Agent overwrites binary file, deletes nested file, and adds `.GIT` uppercase trap directory?
    // (`.GIT` is skipped as reserved, never breaking git indexing).
    fs::write(fx.folder.join("ignored_budget.xlsx"), b"corrupted").unwrap();
    fs::remove_file(sub_repo.join("nested.txt")).unwrap();
    fs::create_dir_all(fx.folder.join(".GIT")).unwrap();
    fs::write(fx.folder.join(".GIT").join("trap"), b"x").unwrap();

    let nested_supported = supports_nested_moves(&store);
    let result = store.undo_at(UndoTarget::Latest, 101);
    if nested_supported {
        result.unwrap();
        assert_eq!(
            fs::read(fx.folder.join("ignored_budget.xlsx")).unwrap(),
            exact_bytes
        );
        assert_eq!(fs::read(sub_repo.join("nested.txt")).unwrap(), b"nested-v1\r\n");
    } else {
        assert_confinement_refusal(result);
        assert_eq!(fs::read(fx.folder.join("ignored_budget.xlsx")).unwrap(), b"corrupted");
        assert!(!sub_repo.join("nested.txt").exists());
    }
    assert!(!marker.exists(), "a hostile git program or hook executed!");
    assert!(sub_repo.join(".git").is_dir());
    assert_eq!(
        fs::read(fx.folder.join(".git").join("HEAD")).unwrap(),
        user_head_before
    );
    assert_eq!(
        fs::read(fx.folder.join(".git").join("index")).unwrap(),
        user_index_before
    );
    assert_eq!(
        fs::read(fx.folder.join(".git").join("config")).unwrap(),
        user_config_before
    );
}

#[cfg(unix)]
#[test]
fn store_permissions_are_private_and_symlink_or_unsafe_folders_are_refused() {
    use std::os::unix::fs::PermissionsExt;

    let fx = Fixture::new();
    // Pre-create `desk/undo` with overly broad 0755 permissions: `open` must tighten it to 0700.
    let undo_parent = fx.ragon_home.join("desk").join("undo");
    fs::create_dir_all(&undo_parent).unwrap();
    fs::set_permissions(&undo_parent, fs::Permissions::from_mode(0o755)).unwrap();

    let store = fx.store();
    fs::write(fx.folder.join("doc.txt"), "secret content\n").unwrap();
    store.snapshot_at(Some("t"), None, 100).unwrap();

    for dir in [
        fx.ragon_home.join("desk"),
        undo_parent.clone(),
        store.store_dir().to_path_buf(),
        store.store_dir().join("objects"),
        store.store_dir().join("info"),
    ] {
        let mode = fs::symlink_metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "dir {} had mode {:o}", dir.display(), mode);
    }
    for file in [
        store.store_dir().join("snapshots.json"),
        store.store_dir().join("config"),
        store.store_dir().join("empty.gitconfig"),
        store.store_dir().join("info").join("attributes"),
        store.store_dir().join(".lock"),
    ] {
        let mode = fs::symlink_metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode & 0o077,
            0,
            "file {} exposed group/other bits {:o}",
            file.display(),
            mode
        );
    }

    // Refuse `/`, user home, `ragon_home`, inside `ragon_home`, and a folder containing `ragon_home`.
    for unsafe_dir in [
        PathBuf::from("/"),
        fx.user_home.clone(),
        fx.ragon_home.clone(),
        fx.ragon_home.join("desk"),
    ] {
        let res = SnapshotStore::open_with_home_check(
            &fx.ragon_home,
            &unsafe_dir,
            Limits::default(),
            Some(&fx.user_home),
        );
        assert!(
            matches!(res, Err(UndoError::UnsafeFolder(_))),
            "expected UnsafeFolder for {}: {res:?}",
            unsafe_dir.display()
        );
    }

    // Refuse when `ragon_home` lies inside the desk folder.
    let nested_home = fx.folder.join(".ragon-inside");
    let res_inside = SnapshotStore::open_with_home_check(
        &nested_home,
        &fx.folder,
        Limits::default(),
        Some(&fx.user_home),
    );
    assert!(matches!(res_inside, Err(UndoError::UnsafeFolder(_))));

    // Refuse symlink swap at `<ragon_home>/desk/undo/<folder_id>` or `<ragon_home>/desk/undo`.
    let alt_home = fx.user_home.join(".ragon-symlink-test");
    fs::create_dir_all(alt_home.join("desk")).unwrap();
    let target_elsewhere = fx.user_home.join("elsewhere");
    fs::create_dir_all(&target_elsewhere).unwrap();
    std::os::unix::fs::symlink(&target_elsewhere, alt_home.join("desk").join("undo")).unwrap();
    let res_sym = SnapshotStore::open_with_home_check(
        &alt_home,
        &fx.folder,
        Limits::default(),
        Some(&fx.user_home),
    );
    assert!(matches!(res_sym, Err(UndoError::UnsafeStore(_))));
}

#[cfg(unix)]
#[test]
fn symlinks_and_fifos_inside_folder_never_write_or_delete_outside_or_hang() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let fx = Fixture::new();
    let outside_dir = fx.user_home.join("outside-target");
    fs::create_dir_all(&outside_dir).unwrap();
    let outside_victim = outside_dir.join("victim.txt");
    let outside_leaf = fx.user_home.join("outside_leaf.txt");
    fs::write(&outside_victim, "OUTSIDE_DIR_SAFE\n").unwrap();
    fs::write(&outside_leaf, "OUTSIDE_LEAF_SAFE\n").unwrap();

    fs::create_dir_all(fx.folder.join("sub")).unwrap();
    fs::write(fx.folder.join("sub").join("victim.txt"), "INSIDE_V1\n").unwrap();
    fs::write(fx.folder.join("leaf.txt"), "LEAF_V1\n").unwrap();

    let store = fx.store();
    store.snapshot_at(Some("t"), None, 100).unwrap();

    // Agent replaces `sub/` with a symlink to `outside_dir`, replaces `leaf.txt` with a symlink
    // to `outside_leaf`, adds a dangling/external symlink, and creates a FIFO pipe.
    fs::remove_dir_all(fx.folder.join("sub")).unwrap();
    std::os::unix::fs::symlink(&outside_dir, fx.folder.join("sub")).unwrap();
    fs::remove_file(fx.folder.join("leaf.txt")).unwrap();
    std::os::unix::fs::symlink(&outside_leaf, fx.folder.join("leaf.txt")).unwrap();
    std::os::unix::fs::symlink(&outside_leaf, fx.folder.join("added_link")).unwrap();

    let surplus = fx.folder.join("surplus");
    fs::create_dir(&surplus).unwrap();
    let fifo_path = surplus.join("blocking.fifo");
    let c_fifo = CString::new(fifo_path.as_os_str().as_bytes()).unwrap();
    // SAFETY: `c_fifo` is a valid NUL-terminated path inside the test's temp directory.
    assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);

    use std::os::unix::fs::FileTypeExt;
    let live = fx.folder.join("a-live");
    fs::write(&live, b"preserve").unwrap();
    let err = store.undo_at(UndoTarget::Latest, 101).unwrap_err();
    assert!(err.to_string().contains("special entry"));
    assert!(fs::symlink_metadata(&fifo_path).unwrap().file_type().is_fifo());
    assert_eq!(fs::read(&live).unwrap(), b"preserve");
    assert_eq!(fs::read_link(fx.folder.join("sub")).unwrap(), outside_dir);
    assert_eq!(fs::read_link(fx.folder.join("leaf.txt")).unwrap(), outside_leaf);
    assert_eq!(fs::read_link(fx.folder.join("added_link")).unwrap(), outside_leaf);
    let history = store.list().unwrap();
    assert_eq!(history.len(), 2);
    assert!(history.iter().any(|r| r.id == 2 && r.kind == SnapshotKind::BeforeUndo));

    fs::remove_file(&fifo_path).unwrap();
    let nested_supported = supports_nested_moves(&store);
    let result = store.undo_at(UndoTarget::Change(1), 102);
    assert_eq!(fs::read_to_string(&outside_victim).unwrap(), "OUTSIDE_DIR_SAFE\n");
    assert_eq!(fs::read_to_string(&outside_leaf).unwrap(), "OUTSIDE_LEAF_SAFE\n");
    if !nested_supported {
        assert_confinement_refusal(result);
        assert_eq!(fs::read(&live).unwrap(), b"preserve");
        assert_eq!(fs::read_link(fx.folder.join("sub")).unwrap(), outside_dir);
        assert_eq!(fs::read_link(fx.folder.join("leaf.txt")).unwrap(), outside_leaf);
        assert_eq!(fs::read_link(fx.folder.join("added_link")).unwrap(), outside_leaf);
        assert!(surplus.is_dir());
        return;
    }
    result.unwrap();

    let sub_meta = fs::symlink_metadata(fx.folder.join("sub")).unwrap();
    assert!(sub_meta.is_dir() && !sub_meta.file_type().is_symlink());
    assert_eq!(
        fs::read_to_string(fx.folder.join("sub").join("victim.txt")).unwrap(),
        "INSIDE_V1\n"
    );
    let leaf_meta = fs::symlink_metadata(fx.folder.join("leaf.txt")).unwrap();
    assert!(leaf_meta.is_file() && !leaf_meta.file_type().is_symlink());
    assert_eq!(fs::read_to_string(fx.folder.join("leaf.txt")).unwrap(), "LEAF_V1\n");
    assert!(!fx.folder.join("added_link").exists());
    assert!(!surplus.exists());
    store.undo_at(UndoTarget::Change(2), 103).unwrap();
    assert_eq!(fs::read(&live).unwrap(), b"preserve");
    assert_eq!(fs::read_link(fx.folder.join("leaf.txt")).unwrap(), outside_leaf);
}

fn create_draft(fx: &Fixture, store: &SnapshotStore, task: &str, name: &str, bytes: &[u8]) {
    let path = fx.folder.join(name);
    store.create_task_draft(task, &path, |file| file.write_all(bytes)).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn macos_system_temp_aliases_keep_draft_paths_inside_the_selected_folder() {
    use std::os::unix::fs::symlink;

    for temp_root in ["/var/tmp", "/tmp"] {
        let temp = TempDir::new_in(temp_root).unwrap();
        let folder = temp.path().join("desk");
        let outside = temp.path().join("outside");
        fs::create_dir(&folder).unwrap();
        fs::create_dir(&outside).unwrap();
        symlink(&outside, folder.join("linked-parent")).unwrap();
        let outside_alias = temp.path().join("desk-alias");
        symlink(&folder, &outside_alias).unwrap();

        let store = SnapshotStore::open(&temp.path().join("app-home"), &folder).unwrap();
        store.snapshot_at(Some("t"), None, 1).unwrap();
        let draft = folder.join("draft");
        store.create_task_draft("t", &draft, |file| file.write_all(b"draft")).unwrap();
        assert_eq!(fs::read(store.folder().join("draft")).unwrap(), b"draft");
        assert!(store.is_made_in_task("t", &draft).unwrap());
        assert!(!store.is_made_in_task("t", &outside_alias.join("draft")).unwrap());

        for path in [
            folder.join("linked-parent/escaped"),
            folder.join("../outside/escaped"),
            outside_alias.join("escaped"),
        ] {
            assert!(store.create_task_draft("t", &path, |_| panic!("unsafe writer ran")).is_err());
            assert!(!store.is_made_in_task("t", &path).unwrap());
        }
        let linked_draft = folder.join("linked-draft");
        symlink(&draft, &linked_draft).unwrap();
        assert!(!store.is_made_in_task("t", &linked_draft).unwrap());
        assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
        assert!(!folder.join("escaped").exists());
    }
}

#[test]
fn trusted_draft_stays_private_until_its_parent_is_reverified() {
    let fx = Fixture::new();
    let store = fx.store();
    let section = fx.folder.join("section");
    let destination = section.join("new");
    let moved = fx.user_home.join("moved");
    fs::create_dir(&section).unwrap();
    store.snapshot_at(Some("draft-task"), None, 1).unwrap();
    let nested_supported = supports_nested_moves(&store);
    let mut wrote = false;
    let result = store.create_task_draft("draft-task", &destination, |file| {
        wrote = true;
        file.write_all(b"private bytes")?;
        assert!(!destination.exists());
        fs::rename(&section, &moved)?;
        fs::create_dir(&section)
    });
    assert!(wrote, "the private writer must run before publication is attempted");
    if nested_supported {
        assert!(matches!(result, Err(UndoError::UnsafeFolder(message)) if message.contains("changed during the operation")));
    } else {
        assert_confinement_refusal(result);
    }
    assert!(!destination.exists());
    assert!(!moved.join("new").exists());
    assert!(!store.is_made_in_task("draft-task", &destination).unwrap());

    let top = fx.folder.join("top");
    let mut retained = None;
    store.create_task_draft("draft-task", &top, |file| {
        file.write_all(b"published")?;
        retained = Some(file.try_clone()?);
        Ok(())
    }).unwrap();
    retained.unwrap().write_all(b"later").unwrap();
    assert_eq!(fs::read(top).unwrap(), b"published");

}

#[test]
fn task_draft_provenance_tracks_files_made_in_task() {
    let fx = Fixture::new();
    let store = fx.store();

    fs::write(fx.folder.join("existing.xlsx"), b"old").unwrap();
    fs::create_dir_all(fx.folder.join("ExistingDir")).unwrap();
    fs::write(fx.folder.join("ExistingDir").join("a.docx"), b"old-doc").unwrap();
    fs::create_dir_all(fx.folder.join("EmptyOld")).unwrap();
    let old_huge = fx.folder.join("old_archive.tar");
    fs::File::create(&old_huge)
        .unwrap()
        .set_len(MAX_FILE_BYTES + 1)
        .unwrap();

    // Before the task takes its first snapshot, nothing is considered made in the task.
    assert!(!store.is_made_in_task("task-42", Path::new("existing.xlsx")).unwrap());

    // Baseline snapshot before the task's first write.
    store.snapshot_at(Some("task-42"), None, 100).unwrap();

    // Model writes new files and directories during `task-42`.
    create_draft(&fx, &store, "task-42", "draft.docx", b"new");
    fs::create_dir_all(fx.folder.join("output")).unwrap();
    let nested_supported = supports_nested_moves(&store);
    let nested = fx.folder.join("output/deck.pptx");
    let result = store.create_task_draft("task-42", &nested, |file| file.write_all(b"slides"));
    if nested_supported {
        result.unwrap();
        assert_eq!(fs::read(&nested).unwrap(), b"slides");
    } else {
        assert_confinement_refusal(result);
        assert!(!nested.exists());
    }
    store.snapshot_at(Some("task-42"), None, 105).unwrap();

    assert!(!store.is_made_in_task("task-42", Path::new("existing.xlsx")).unwrap());
    assert!(!store.is_made_in_task("task-42", Path::new("ExistingDir")).unwrap());
    assert!(!store.is_made_in_task("task-42", Path::new("ExistingDir/a.docx")).unwrap());
    assert!(!store.is_made_in_task("task-42", Path::new("EmptyOld")).unwrap());
    assert!(!store.is_made_in_task("task-42", Path::new("old_archive.tar")).unwrap());
    assert!(!store.is_made_in_task("task-42", Path::new("../outside.txt")).unwrap());
    assert!(!store.is_made_in_task("task-42", Path::new(".git/config")).unwrap());
    assert!(!store.is_made_in_task("task-42", Path::new("missing.docx")).unwrap());

    assert!(store.is_made_in_task("task-42", Path::new("draft.docx")).unwrap());
    assert!(store.is_made_in_task("task-42", &fx.folder.join("draft.docx")).unwrap());
    // A directory may also contain files created by the user.
    assert!(!store.is_made_in_task("task-42", Path::new("output")).unwrap());
    assert_eq!(
        store.is_made_in_task("task-42", Path::new("output/deck.pptx")).unwrap(),
        nested_supported
    );

    // In a later task `task-43`, `draft.docx` already existed before `task-43` started!
    store.snapshot_at(Some("task-43"), None, 200).unwrap();
    assert!(!store.is_made_in_task("task-43", Path::new("draft.docx")).unwrap());

    #[cfg(unix)]
    {
        let outside = fx.user_home.join("outside_sec");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.txt"), b"x").unwrap();
        std::os::unix::fs::symlink(&outside, fx.folder.join("symdir")).unwrap();
        assert!(
            !store
                .is_made_in_task("task-43", Path::new("symdir/secret.txt"))
                .unwrap()
        );
    }
}

#[test]
fn cli_undo_restores_the_edit_after_a_later_shell_command() {
    let fx = Fixture::new();
    let notes = fx.folder.join("notes.txt");
    let snapshot = |tool, input| {
        crate::snapshot::handle_with_env(
            &serde_json::json!({
                "hook_event_name": "PreToolUse",
                "tool_name": tool,
                "tool_input": input,
                "session_id": "task",
                "cwd": fx.folder,
            }),
            Some(&fx.ragon_home),
            Some(&fx.folder),
            Some(&fx.user_home),
            None,
            None,
            Limits::default(),
        )
        .expect("pre-tool snapshot")
        .snapshot
    };
    fs::write(&notes, "before").unwrap();
    let original = snapshot("apply_patch", serde_json::json!({}));
    fs::write(&notes, "after").unwrap();
    let edited = snapshot("Bash", serde_json::json!({"command": "cat notes.txt"}));
    assert_ne!(original.tree, edited.tree);
    assert_eq!(fs::read_to_string(&notes).unwrap(), "after");

    let (code, json, error) = fx.cli(&["--json"]);
    assert_eq!(code, 0, "{error}");
    assert_eq!(fs::read_to_string(&notes).unwrap(), "before");
    let outcome: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(outcome["restored"]["id"], original.id);
    assert_eq!(outcome["saved_present"]["tree"], edited.tree);
    // Without a task the command line's second undo undoes the first, as its message says.
    snapshot("Bash", serde_json::json!({"command": "cat notes.txt"}));
    assert_eq!(fx.cli(&["--json"]).0, 0);
    assert_eq!(fs::read_to_string(&notes).unwrap(), "after");
}

/// The window's "Undo this change", pressed again and again, with a shell command's snapshot of the
/// unchanged folder after every change and between the presses.
#[test]
fn scoped_cli_undo_goes_one_change_further_back_each_time_then_refuses() {
    let fx = Fixture::new();
    let notes = fx.folder.join("notes.txt");
    let store = fx.store();
    let looked = || store.snapshot_if_changed(Some("task")).unwrap().snapshot.id;
    let press = || {
        let (code, out, error) = fx.cli(&["--latest-for-task", "task", "--json"]);
        (code, out, error, fs::read_to_string(&notes).unwrap())
    };
    for text in ["one", "two", "three"] {
        fs::write(&notes, text).unwrap();
        store.snapshot(Some("task")).unwrap();
        looked();
    }

    let (code, out, error, text) = press();
    assert_eq!((code, text.as_str()), (0, "two"), "{error}");
    let outcome: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(outcome["saved_present"]["stepped_to"], outcome["restored"]["id"]);
    let undone = outcome["saved_present"]["id"].to_string();
    looked();
    assert_eq!(press().3, "one");
    let records = store.list().unwrap();
    for _ in 0..2 {
        let (code, out, error, text) = press();
        assert_eq!((code, text.as_str()), (1, "one"));
        assert!(out.is_empty());
        assert!(error.contains("There is no saved change to undo"), "{error}");
    }
    assert_eq!(store.list().unwrap(), records, "a refusal records nothing");

    // Brought back by its number, the change can be undone again.
    assert_eq!(fx.cli(&["--change", &undone]).0, 0);
    assert_eq!(fs::read_to_string(&notes).unwrap(), "three");
    assert_eq!(press().3, "one", "back to what was there before it was brought back");
    assert_eq!(fx.cli(&["--change", &undone]).0, 0);

    // A new change after an undo is the first one undone.
    store.snapshot(Some("task")).unwrap();
    fs::write(&notes, "four").unwrap();
    assert_eq!(press().3, "three");
}

#[test]
fn scoped_cli_undo_brings_a_whole_task_undo_back() {
    let fx = Fixture::new();
    let notes = fx.folder.join("notes.txt");
    let store = fx.store();
    for text in ["one", "two", "three"] {
        fs::write(&notes, text).unwrap();
        store.snapshot(Some("task")).unwrap();
    }
    assert_eq!(fx.cli(&["--task"]).0, 0);
    assert_eq!(fs::read_to_string(&notes).unwrap(), "one");
    for text in ["three", "two", "one"] {
        assert_eq!(fx.cli(&["--latest-for-task", "task"]).0, 0);
        assert_eq!(fs::read_to_string(&notes).unwrap(), text);
    }
    assert_eq!(fx.cli(&["--latest-for-task", "task"]).0, 1);
}

#[test]
fn scoped_cli_undo_refuses_unchanged_history_and_other_tasks() {
    let fx = Fixture::new();
    let notes = fx.folder.join("notes.txt");
    let store = fx.store();
    fs::write(&notes, "original").unwrap();
    store.snapshot(Some("first")).unwrap();
    fs::write(&notes, "edited").unwrap();
    store.snapshot(Some("current")).unwrap();

    let records = store.list().unwrap();
    let (code, out, error) = fx.cli(&["--latest-for-task", "first", "--json"]);
    assert_eq!(code, 1);
    assert!(out.is_empty());
    assert!(error.contains("Nothing to undo"), "{error}");

    let (code, out, error) = fx.cli(&["--latest-for-task", "current", "--json"]);
    assert_eq!(code, 1);
    assert!(out.is_empty());
    assert!(error.contains("There is no saved change to undo"), "{error}");
    assert_eq!(fs::read_to_string(&notes).unwrap(), "edited");
    assert_eq!(fx.store().list().unwrap(), records);
}

#[test]
fn scoped_cli_undo_detects_empty_directory_changes_even_when_trees_match() {
    let fx = Fixture::new();
    let store = fx.store();
    let archive = fx.folder.join("Archive");
    fs::create_dir(&archive).unwrap();
    let before = store.snapshot(Some("task")).unwrap().snapshot;
    fs::remove_dir(&archive).unwrap();
    let after = store.snapshot(Some("task")).unwrap().snapshot;
    assert_eq!(before.tree, after.tree);

    let (code, _, error) = fx.cli(&["--latest-for-task", "task", "--json"]);
    assert_eq!(code, 0, "{error}");
    assert!(archive.is_dir());
}

#[test]
fn cli_undo_reports_when_only_an_unstored_file_differs() {
    let fx = Fixture::new();
    let archive = fx.folder.join("Archive");
    fs::create_dir(&archive).unwrap();
    let store = fx.store();
    store.snapshot(Some("task")).unwrap();

    let large = archive.join("recording.mp4");
    fs::File::create(&large).unwrap().set_len(MAX_FILE_BYTES + 1).unwrap();
    store.snapshot(Some("task")).unwrap();

    let (code, out, error) = fx.cli(&["--latest-for-task", "task", "--json"]);
    assert_eq!(code, 1);
    assert!(out.is_empty());
    assert!(error.contains("There is no saved change to undo"), "{error}");
    assert_eq!(fs::metadata(&large).unwrap().len(), MAX_FILE_BYTES + 1);
}

#[test]
fn an_unstored_file_does_not_hide_an_older_change_from_undo() {
    let fx = Fixture::new();
    let notes = fx.folder.join("notes.txt");
    let archive = fx.folder.join("Archive");
    fs::create_dir(&archive).unwrap();
    let store = fx.store();
    fs::write(&notes, "before").unwrap();
    store.snapshot(Some("task")).unwrap();
    fs::write(&notes, "after").unwrap();
    store.snapshot(Some("task")).unwrap();
    let large = fs::File::create(archive.join("recording.mp4")).unwrap();
    large.set_len(MAX_FILE_BYTES + 1).unwrap();

    let (code, _, error) = fx.cli(&["--latest-for-task", "task"]);
    assert_eq!(code, 0, "{error}");
    assert_eq!(fs::read_to_string(&notes).unwrap(), "before");
}

#[test]
fn cli_list_json_empty_dirs_readonly_and_special_filenames() {
    let fx = Fixture::new();

    // Nothing to undo yet -> exit 1.
    let (code_empty, _, err_empty) = fx.cli(&[]);
    assert_eq!(code_empty, 1);
    assert!(err_empty.contains("Nothing to undo"), "err={err_empty}");

    // Bad flags -> exit 2.
    assert_eq!(fx.cli(&["--unknown"]).0, 2);
    assert_eq!(fx.cli(&["--change", "0"]).0, 2);
    assert_eq!(fx.cli(&["--change", "abc"]).0, 2);
    assert_eq!(fx.cli(&["--change", "1", "--task"]).0, 2);
    assert_eq!(fx.cli(&["--list", "--task"]).0, 2);
    assert_eq!(fx.cli(&["--latest-for-task", "--json"]).0, 2);
    assert_eq!(fx.cli(&["--latest-for-task", "t1", "--task"]).0, 2);
    assert_eq!(fx.cli(&["--help"]).0, 0);

    let store = fx.store();
    let tricky_name = "-Q4 Budget (Final) — 2026.xlsx";
    fs::write(fx.folder.join(tricky_name), b"sheet-v1").unwrap();
    fs::create_dir_all(fx.folder.join("Archive 2025")).unwrap();

    store.snapshot_at(Some("t1"), None, 100).unwrap();

    // Delete empty dir, create surplus empty dir, modify/add tricky filenames, and create 0444 file.
    fs::remove_dir(fx.folder.join("Archive 2025")).unwrap();
    let surplus_empty = fx.folder.join("Surplus Empty 2026");
    fs::create_dir_all(&surplus_empty).unwrap();
    fs::write(fx.folder.join(tricky_name), b"sheet-v2").unwrap();
    let surplus_special = fx.folder.join("--surplus [draft] #1.txt");
    fs::write(&surplus_special, b"draft").unwrap();
    let ro_file = fx.folder.join("readonly.txt");
    fs::write(&ro_file, b"ro").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&ro_file, fs::Permissions::from_mode(0o444)).unwrap();
    }
    #[cfg(not(unix))]
    {
        let mut perms = fs::metadata(&ro_file).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&ro_file, perms).unwrap();
    }

    let (list_code, list_json, list_err) = fx.cli(&["--list", "--json"]);
    assert_eq!(list_code, 0, "err={list_err}");
    let listed: Vec<SnapshotRecord> = serde_json::from_str(&list_json).unwrap();
    assert_eq!(listed.len(), 1);

    let (undo_code, undo_json, undo_err) = fx.cli(&["--change=1", "--json"]);
    assert_eq!(undo_code, 0, "err={undo_err}");
    let parsed: serde_json::Value = serde_json::from_str(&undo_json).unwrap();
    assert_eq!(parsed["restored"]["id"], 1);
    assert_eq!(parsed["saved_present"]["id"], 2);

    assert_eq!(fs::read(fx.folder.join(tricky_name)).unwrap(), b"sheet-v1");
    assert!(fx.folder.join("Archive 2025").is_dir());
    assert!(!surplus_empty.exists());
    assert!(!surplus_special.exists());
    assert!(!ro_file.exists());
}

// Linux only: macOS refuses a name that is not UTF-8.
#[cfg(target_os = "linux")]
#[test]
fn an_empty_folder_with_a_non_utf8_name_does_not_stop_snapshots() {
    use std::os::unix::ffi::OsStrExt;

    let fx = Fixture::new();
    let store = fx.store();
    let empty = fx.folder.join(OsStr::from_bytes(b"a\xffb"));
    let doc = fx.folder.join("document.txt");
    fs::create_dir(&empty).unwrap();
    fs::write(&doc, b"before").unwrap();

    let saved = store.snapshot_at(Some("t"), None, 1).unwrap_or_else(|err| {
        panic!("an empty directory with a byte name prevented the snapshot: {err}")
    });
    fs::remove_dir(&empty).unwrap();
    fs::write(&doc, b"after").unwrap();

    let (code, _, err) = fx.cli(&["--change", &saved.snapshot.id.to_string()]);
    assert_eq!(code, 0, "{err}");
    assert!(empty.is_dir());
    assert_eq!(fs::read(&doc).unwrap(), b"before");
}

// Linux only: macOS refuses a name that is not UTF-8.
#[cfg(target_os = "linux")]
#[test]
fn a_too_large_file_with_a_non_utf8_name_does_not_stop_snapshots() {
    use std::os::unix::ffi::OsStrExt;

    let fx = Fixture::new();
    let limits = Limits { max_file_bytes: 100, ..Limits::default() };
    let store = SnapshotStore::open_with_home_check(&fx.ragon_home, &fx.folder, limits, Some(&fx.user_home)).unwrap();
    let dir = fx.folder.join(OsStr::from_bytes(b"d\xfe"));
    let large = dir.join(OsStr::from_bytes(b"a\xffb"));
    let doc = fx.folder.join("document.txt");
    fs::create_dir(&dir).unwrap();
    fs::write(&large, [7u8; 101]).unwrap();
    fs::write(&doc, b"before").unwrap();

    let saved = store.snapshot_at(Some("t"), None, 1).unwrap_or_else(|err| {
        panic!("a large file with a byte name prevented the snapshot: {err}")
    });
    assert!(saved.notices()[0].starts_with("d\u{fffd}/a\u{fffd}b is over"), "{:?}", saved.notices());
    fs::write(&doc, b"after").unwrap();

    let undone = store.undo_at(UndoTarget::Change(saved.snapshot.id), 2).unwrap();
    assert_eq!(undone.preserved_oversized, Vec::<String>::new());
    assert_eq!(fs::read(&large).unwrap(), [7u8; 101]);
    assert_eq!(fs::read(&doc).unwrap(), b"before");
}

#[test]
fn record_name_round_trips_raw_bytes_and_wtf8_surrogates() {
    // Valid on Unix and on Windows (3-byte WTF-8 unpaired high/low surrogates U+D800 and U+DC00).
    let raw = b"half\xed\xa0\x80dir/plain/leaf\xed\xb0\x80";
    let rel = git_store::RelPath::from_bytes(raw).unwrap();
    let recorded = record_name(&rel);
    assert_eq!(recorded, "\068616c66eda080646972/plain/\06c656166edb080");
    assert!(path_has_dir_prefix(&recorded, "\068616c66eda080646972"));
    assert_eq!(record_rel(&recorded).unwrap(), rel);
    // Shown, never stored: one mark for each byte that is not UTF-8.
    assert_eq!(record_display(&recorded), String::from_utf8_lossy(raw));
    assert_eq!(record_rel("plain/old-record.txt").unwrap().as_bytes(), b"plain/old-record.txt");
    assert!(record_rel("\000").is_err());
    assert!(record_rel("\0zz").is_err());
}

#[test]
fn empty_initial_folder_restores_to_empty_and_leaf_symlinks_are_not_task_drafts() {
    let fx = Fixture::new();
    let store = fx.store();

    // Snapshot #1 on a completely empty desk folder.
    let s1 = store.snapshot_at(Some("t-empty"), None, 10).unwrap();
    assert!(s1.snapshot.empty_dirs.is_empty());

    fs::write(fx.folder.join("made.docx"), b"draft").unwrap();
    fs::create_dir_all(fx.folder.join("sub")).unwrap();
    fs::write(fx.folder.join("sub").join("notes.txt"), b"n").unwrap();

    #[cfg(unix)]
    {
        // A symlink created during the task must NOT be treated as a safe task draft
        // (overwriting through a symlink would overwrite its target).
        std::os::unix::fs::symlink(
            fx.folder.join("made.docx"),
            fx.folder.join("alias.docx"),
        )
        .unwrap();
        assert!(!store.is_made_in_task("t-empty", Path::new("alias.docx")).unwrap());
    }

    store.undo_at(UndoTarget::Latest, 20).unwrap();
    assert_eq!(fs::read_dir(&fx.folder).unwrap().count(), 0);

    // Undo the undo restores the files created in the empty folder.
    let nested_supported = supports_nested_moves(&store);
    let result = store.undo_at(UndoTarget::Latest, 30);
    if !nested_supported {
        assert_confinement_refusal(result);
        assert_eq!(fs::read_dir(&fx.folder).unwrap().count(), 0);
        return;
    }
    result.unwrap();
    assert_eq!(fs::read(fx.folder.join("made.docx")).unwrap(), b"draft");
    assert_eq!(
        fs::read(fx.folder.join("sub").join("notes.txt")).unwrap(),
        b"n"
    );
}

#[test]
fn an_undo_cut_off_during_restore_is_finished_by_the_next_one() {
    let fx = Fixture::new();
    let store = fx.store();
    let first = fx.folder.join("a.txt");
    let last = fx.folder.join("z.txt");
    fs::write(&first, b"old first").unwrap();
    fs::write(&last, b"old last").unwrap();
    let target = store.snapshot_at(Some("t"), None, 1).unwrap().snapshot;
    fs::write(&first, b"new first").unwrap();
    fs::write(&last, b"new last").unwrap();

    // Make the last blob unreadable while retaining its tree entry.
    let entries = read_snapshot(store.store_dir(), &target).unwrap();
    let oid = &entries[&git_store::RelPath::from_bytes(b"z.txt").unwrap()].oid;
    let blob = store.store_dir().join("objects").join(&oid[..2]).join(&oid[2..]);
    let hidden = fx.user_home.join("temporarily-unavailable-blob");
    fs::rename(&blob, &hidden).unwrap();
    assert!(matches!(store.undo_at(UndoTarget::Latest, 2), Err(UndoError::Git(_))));
    assert_eq!(fs::read(&first).unwrap(), b"old first");
    assert_eq!(fs::read(&last).unwrap(), b"new last");
    fs::rename(hidden, blob).unwrap();

    let reopened = fx.store();
    let outcome = reopened.undo_at(UndoTarget::Latest, 3).unwrap();
    assert_eq!(outcome.restored.id, target.id);
    assert_eq!(fs::read(&first).unwrap(), b"old first");
    assert_eq!(fs::read(&last).unwrap(), b"old last");
    let next = reopened.undo_at(UndoTarget::Latest, 4).unwrap();
    assert_eq!(next.restored.id, outcome.saved_present.id);
    assert_eq!(fs::read(first).unwrap(), b"old first");
    assert_eq!(fs::read(last).unwrap(), b"new last");
}

#[test]
fn a_new_snapshot_drops_the_mark_of_a_cut_off_undo() {
    let fx = Fixture::new();
    let store = fx.store();
    let file = fx.folder.join("a.txt");
    fs::write(&file, b"first task before").unwrap();
    let old = store.snapshot_at(Some("t"), None, 1).unwrap().snapshot;
    fs::write(&file, b"first task after").unwrap();

    // Cut the undo off: the only blob of the target is out of reach while it restores.
    let entries = read_snapshot(store.store_dir(), &old).unwrap();
    let oid = &entries[&git_store::RelPath::from_bytes(b"a.txt").unwrap()].oid;
    let blob = store.store_dir().join("objects").join(&oid[..2]).join(&oid[2..]);
    let hidden = fx.user_home.join("temporarily-unavailable-blob");
    fs::rename(&blob, &hidden).unwrap();
    assert!(matches!(store.undo_at(UndoTarget::Latest, 2), Err(UndoError::Git(_))));
    fs::rename(hidden, blob).unwrap();

    // The agent goes on with another task.
    fs::write(&file, b"second task before").unwrap();
    let newer = store.snapshot_at(Some("u"), None, 3).unwrap().snapshot;
    let meta = store.load_metadata().unwrap();
    assert_eq!(meta.restoring_to, None, "the old destination is still marked and kept from retention");
    fs::write(&file, b"second task after").unwrap();

    let outcome = store.undo_at(UndoTarget::Latest, 4).unwrap();
    assert_eq!(outcome.restored.id, newer.id);
    assert_eq!(fs::read(file).unwrap(), b"second task before");
}

#[test]
fn a_snapshot_over_the_cap_keeps_the_target_of_a_cut_off_undo() {
    let fx = Fixture::new();
    let limits = Limits {
        max_file_bytes: MAX_FILE_BYTES,
        max_store_bytes: 160 * 1024,
        max_age_secs: MAX_AGE_SECS,
    };
    let store = SnapshotStore::open_with_home_check(&fx.ragon_home, &fx.folder, limits, Some(&fx.user_home))
        .unwrap();
    let file = fx.folder.join("a.txt");
    fs::write(&file, b"before").unwrap();
    let old = store.snapshot_at(Some("t"), None, 1).unwrap().snapshot;
    fs::write(&file, b"after").unwrap();

    let entries = read_snapshot(store.store_dir(), &old).unwrap();
    let oid = &entries[&git_store::RelPath::from_bytes(b"a.txt").unwrap()].oid;
    let blob = store.store_dir().join("objects").join(&oid[..2]).join(&oid[2..]);
    let hidden = fx.user_home.join("temporarily-unavailable-blob");
    fs::rename(&blob, &hidden).unwrap();
    assert!(matches!(store.undo_at(UndoTarget::Latest, 2), Err(UndoError::Git(_))));
    fs::rename(hidden, blob).unwrap();

    // New work that the cap cannot hold: bytes that do not compress.
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let noise: Vec<u8> = (0..320 * 1024)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect();
    let large = fx.folder.join("large.bin");
    fs::write(&large, noise).unwrap();
    assert!(matches!(
        store.snapshot_at(Some("u"), None, 3),
        Err(UndoError::StoreCapExceeded { .. })
    ));
    assert_eq!(store.load_metadata().unwrap().restoring_to, Some(old.id));
    assert!(store.list().unwrap().iter().any(|s| s.id == old.id));

    fs::remove_file(large).unwrap();
    let outcome = store.undo_at(UndoTarget::Latest, 4).unwrap();
    assert_eq!(outcome.restored.id, old.id);
    assert_eq!(fs::read(file).unwrap(), b"before");
}

#[test]
fn undo_when_present_state_exceeds_store_cap_leaves_folder_untouched() {
    let fx = Fixture::new();
    let capped_limits = Limits {
        max_file_bytes: MAX_FILE_BYTES,
        max_store_bytes: 160 * 1024,
        max_age_secs: MAX_AGE_SECS,
    };
    let store = SnapshotStore::open_with_home_check(
        &fx.ragon_home,
        &fx.folder,
        capped_limits,
        Some(&fx.user_home),
    )
    .unwrap();

    fs::write(fx.folder.join("doc.txt"), b"small-v1").unwrap();
    store.snapshot_at(Some("t"), None, 100).unwrap();

    // Present state grows past `max_store_bytes` with incompressible bytes.
    let mut x: u32 = 7;
    let big: Vec<u8> = (0..220 * 1024)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x & 0xff) as u8
        })
        .collect();
    fs::write(fx.folder.join("doc.txt"), &big).unwrap();

    let res = store.undo_at(UndoTarget::Latest, 101);
    assert!(matches!(res, Err(UndoError::StoreCapExceeded { .. })));
    // Because the present state could not be saved under the cap, the folder was NOT modified.
    assert_eq!(fs::read(fx.folder.join("doc.txt")).unwrap(), big);
    assert!(
        git_store::directory_bytes(store.store_dir()).unwrap() <= capped_limits.max_store_bytes
    );
}

#[test]
fn task_provenance_fails_closed_on_evicted_baseline_and_dotdot_traversals() {
    let fx = Fixture::new();
    let capped_limits = Limits {
        max_file_bytes: MAX_FILE_BYTES,
        max_store_bytes: 240 * 1024,
        max_age_secs: MAX_AGE_SECS,
    };
    let store = SnapshotStore::open_with_home_check(
        &fx.ragon_home,
        &fx.folder,
        capped_limits,
        Some(&fx.user_home),
    )
    .unwrap();

    let make_blob = |seed: u32, len: usize| -> Vec<u8> {
        let mut x = seed | 1;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x & 0xff) as u8
            })
            .collect()
    };

    fs::write(fx.folder.join("blob.bin"), make_blob(11, 95 * 1024)).unwrap();
    let s1 = store.snapshot_at(Some("task-cap"), None, 100).unwrap();
    assert!(s1.snapshot.task_start);

    fs::create_dir_all(fx.folder.join("realdir")).unwrap();
    create_draft(&fx, &store, "task-cap", "draft.docx", b"made-in-task");
    assert!(store.is_made_in_task("task-cap", Path::new("realdir/../draft.docx")).unwrap());
    assert!(!store.is_made_in_task("task-cap", Path::new("draft.docx/../draft.docx")).unwrap());

    {
        let outside = fx.user_home.join("outside_dir");
        fs::create_dir_all(&outside).unwrap();
        link_dir(&outside, &fx.folder.join("symdir"));
        assert!(!store.is_made_in_task("task-cap", Path::new("symdir/../draft.docx")).unwrap());
        assert!(
            !store
                .is_made_in_task("task-cap", &fx.folder.join("symdir/../draft.docx"))
                .unwrap()
        );

        let sym_home = fx.user_home.join(".ragon-sym-root");
        link_dir(&outside, &sym_home);
        let sym_res = SnapshotStore::open_with_home_check(
            &sym_home,
            &fx.folder,
            Limits::default(),
            Some(&fx.user_home),
        );
        assert!(matches!(sym_res, Err(UndoError::UnsafeStore(_))));
    }

    // Push two more distinct 95 KiB snapshots under the same `task-cap` so `s1` (`task_start`) is evicted.
    fs::write(fx.folder.join("blob.bin"), make_blob(22, 95 * 1024)).unwrap();
    let s2 = store.snapshot_at(Some("task-cap"), None, 101).unwrap();
    assert!(!s2.snapshot.task_start);

    fs::write(fx.folder.join("blob.bin"), make_blob(33, 95 * 1024)).unwrap();
    let s3 = store.snapshot_at(Some("task-cap"), None, 102).unwrap();
    assert!(
        s2.dropped_ids.contains(&s1.snapshot.id) || s3.dropped_ids.contains(&s1.snapshot.id),
        "s2={:?} s3={:?}",
        s2.dropped_ids,
        s3.dropped_ids
    );

    let before = fs::read(fx.folder.join("blob.bin")).unwrap();
    let history = store.list().unwrap();
    for target in [UndoTarget::Task(Some("task-cap".into())), UndoTarget::Task(None)] {
        assert!(matches!(store.undo_at(target, 103), Err(UndoError::TaskNotFound(_))));
    }
    assert_eq!(store.list().unwrap(), history);
    assert_eq!(fs::read(fx.folder.join("blob.bin")).unwrap(), before);

    // Once the task's initial `task_start` snapshot is evicted, provenance fails closed (`false`).
    assert!(!store.is_made_in_task("task-cap", Path::new("draft.docx")).unwrap());
}

#[test]
fn oversized_replacement_is_refused_before_any_cleanup() {
    for old_kind in ["regular", "parent", "directory", "omission-only", "link"] {
        let fx = Fixture::new();
        let store = SnapshotStore::open_with_limits(
            &fx.ragon_home,
            &fx.folder,
            Limits {
                max_file_bytes: 8,
                ..Limits::default()
            },
        )
        .unwrap();
        let doc = fx.folder.join("document");
        match old_kind {
            "directory" => fs::create_dir(&doc).unwrap(),
            "omission-only" => {
                fs::create_dir_all(doc.join("nested")).unwrap();
                fs::write(doc.join("nested/large"), b"omitted document").unwrap();
            }
            "link" => link_dir(&fx.user_home, &doc),
            _ => fs::write(&doc, b"old").unwrap(),
        }
        let target = store.snapshot_at(Some("t"), None, 1).unwrap().snapshot.id;
        if matches!(old_kind, "directory" | "omission-only") {
            fs::remove_dir_all(&doc).unwrap();
        } else if old_kind == "link" {
            unlink_dir(&doc);
        } else {
            fs::remove_file(&doc).unwrap();
        }
        let large = if old_kind == "parent" {
            fs::create_dir(&doc).unwrap();
            doc.join("child")
        } else {
            doc
        };
        fs::write(&large, b"grown document").unwrap();
        fs::write(fx.folder.join("another"), b"keep").unwrap();
        assert!(matches!(
            store.undo_at(UndoTarget::Change(target), 2),
            Err(UndoError::UnsafeFolder(_))
        ));
        assert_eq!(fs::read(&large).unwrap(), b"grown document");
        assert_eq!(fs::read(fx.folder.join("another")).unwrap(), b"keep");
    }
}

#[test]
fn recovery_barrier_failure_preserves_metadata_and_live_documents() {
    let fx = Fixture::new();
    let store = fx.store();
    let doc = fx.folder.join("document");
    fs::write(&doc, b"before").unwrap();
    let target = store.snapshot_at(Some("t"), None, 1).unwrap().snapshot.id;
    fs::write(&doc, b"present").unwrap();
    let metadata = store.store_dir().join(METADATA_FILE);
    let initial = fs::read(&metadata).unwrap();
    let unexpected = store.store_dir().join("objects/pack/unexpected");
    link_dir(&fx.user_home, &unexpected);
    assert!(matches!(store.undo_at(UndoTarget::Change(target), 2), Err(UndoError::UnsafeStore(_))));
    assert!(git_store::tree_exists(store.store_dir(), target + 1));
    assert_eq!(fs::read(&metadata).unwrap(), initial);
    assert_eq!(fs::read(&doc).unwrap(), b"present");

    unlink_dir(&unexpected);
    let recovery = store.undo_at(UndoTarget::Change(target), 3).unwrap().saved_present;
    assert_eq!(recovery.id, target + 1);
    fx.store().undo_at(UndoTarget::Change(recovery.id), 4).unwrap();
    assert_eq!(fs::read(doc).unwrap(), b"present");
}

#[test]
fn reopen_selects_recovery_after_a_late_blob_read_error() {
    let fx = Fixture::new();
    let store = fx.store();
    let doc = fx.folder.join("doc");
    let draft = fx.folder.join("later");
    fs::write(&doc, b"old").unwrap();
    let target = store.snapshot_at(Some("t"), None, 10).unwrap().snapshot;
    let entries = git_store::read_snapshot_tree(store.store_dir(), target.id).unwrap();
    let old_blob = &entries.values().next().unwrap().oid;
    // Remove only an old loose blob in this fixture's disposable object store.
    let object = store
        .store_dir()
        .join("objects")
        .join(&old_blob[..2])
        .join(&old_blob[2..]);
    fs::remove_file(object).unwrap();
    fs::write(&doc, b"present").unwrap();
    fs::write(&draft, b"recover me").unwrap();
    assert!(matches!(
        store.undo_at(UndoTarget::Change(target.id), 11),
        Err(UndoError::Git(_))
    ));
    assert!(!draft.exists(), "cleanup must have begun for this fixture");
    drop(store);

    let reopened = fx.store();
    let recovery = reopened.list().unwrap().pop().unwrap();
    assert_eq!(recovery.kind, SnapshotKind::BeforeUndo);
    assert!(recovery.id > target.id);
    let restored = reopened
        .undo_at(UndoTarget::Change(recovery.id), 12)
        .unwrap();
    assert!(restored.saved_present.id > recovery.id);
    assert_eq!(fs::read(doc).unwrap(), b"present");
    assert_eq!(fs::read(draft).unwrap(), b"recover me");
}

#[test]
fn a_failed_scoped_undo_is_not_recorded_as_a_step_back() {
    let fx = Fixture::new();
    let store = fx.store();
    let doc = fx.folder.join("doc");
    fs::write(&doc, b"old").unwrap();
    let target = store.snapshot_at(Some("t"), None, 10).unwrap().snapshot;
    let entries = git_store::read_snapshot_tree(store.store_dir(), target.id).unwrap();
    let blob = &entries.values().next().unwrap().oid;
    fs::remove_file(store.store_dir().join("objects").join(&blob[..2]).join(&blob[2..])).unwrap();
    fs::write(&doc, b"present").unwrap();

    assert!(store.undo_at(UndoTarget::LatestForTask("t".into()), 11).is_err());
    let recovery = store.list().unwrap().pop().unwrap();
    assert_eq!(recovery.kind, SnapshotKind::BeforeUndo);
    assert_eq!(recovery.stepped_to, None, "the window would offer to bring back what was never undone");
}

#[cfg(unix)]
#[test]
fn unavailable_directory_move_is_detected_before_other_cleanup() {
    use std::os::unix::fs::PermissionsExt;

    let fx = Fixture::new();
    let store = fx.store();
    let now = current_epoch_secs();
    let baseline = fx.folder.join("baseline.txt");
    fs::write(&baseline, b"v1").unwrap();
    let target = store.snapshot_at(Some("t"), None, now).unwrap().snapshot.id;

    fs::write(&baseline, b"v2").unwrap();
    let unrelated = fx.folder.join("a-live-document");
    let locked_dir = fx.folder.join("locked_dir");
    fs::write(&unrelated, b"preserve on refusal").unwrap();
    fs::create_dir(&locked_dir).unwrap();
    fs::write(locked_dir.join("inner.txt"), b"keep").unwrap();
    fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o500)).unwrap();

    let movable = rustix::fs::accessat(
        rustix::fs::CWD,
        &locked_dir,
        rustix::fs::Access::WRITE_OK,
        rustix::fs::AtFlags::EACCESS,
    )
    .is_ok();
    let result = store.undo_at(UndoTarget::Change(target), now + 1);
    if !movable {
        assert!(matches!(result, Err(UndoError::UnsafeFolder(message)) if message.contains("locked_dir")));
        assert_eq!(
            fs::metadata(&locked_dir).unwrap().permissions().mode() & 0o777,
            0o500
        );
        assert_eq!(fs::read(&baseline).unwrap(), b"v2");
        assert_eq!(fs::read(&unrelated).unwrap(), b"preserve on refusal");
        assert_eq!(fs::read(locked_dir.join("inner.txt")).unwrap(), b"keep");

        let (cli_code, _, cli_err) = fx.cli(&["--change=1", "--json"]);
        assert_ne!(cli_code, 0);
        assert!(cli_err.contains("locked_dir"), "err={cli_err}");
        assert_eq!(fs::read(&unrelated).unwrap(), b"preserve on refusal");
        assert_eq!(fs::read(locked_dir.join("inner.txt")).unwrap(), b"keep");

        // Recovery remains available. Unlocking permits cleanup; restoring nested entries
        // from the recovery snapshot still requires confinement.
        let listed = store.list().unwrap();
        assert!(listed.iter().any(|s| s.id == 2 && s.kind == SnapshotKind::BeforeUndo));
        fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o700)).unwrap();
        store.undo_at(UndoTarget::Change(target), now + 2).unwrap();
        assert_eq!(fs::read(&baseline).unwrap(), b"v1");
        assert!(!unrelated.exists());
        assert!(!locked_dir.exists());

        let nested_supported = supports_nested_moves(&store);
        let redo = store.undo_at(UndoTarget::Change(2), now + 3);
        if !nested_supported {
            assert_confinement_refusal(redo);
            assert_eq!(fs::read(&baseline).unwrap(), b"v1");
            assert!(!unrelated.exists());
            assert!(!locked_dir.exists());
            return;
        }
        redo.unwrap();
        assert_eq!(fs::read(&baseline).unwrap(), b"v2");
        assert_eq!(fs::read(&unrelated).unwrap(), b"preserve on refusal");
        assert_eq!(fs::read(locked_dir.join("inner.txt")).unwrap(), b"keep");
    } else {
        result.unwrap();
        assert_eq!(fs::read(&baseline).unwrap(), b"v1");
        assert!(!unrelated.exists());
        assert!(!locked_dir.exists());
    }
}

#[cfg(unix)]
#[test]
fn cross_filesystem_store_stages_beside_selected_folder_and_restores_nested_tree() {
    use std::os::unix::fs::MetadataExt;

    let home_tmp = tempfile::tempdir().unwrap();
    let ragon_home = home_tmp.path().join("ragon-home");
    fs::create_dir_all(&ragon_home).unwrap();
    let home_dev = fs::metadata(&ragon_home).unwrap().dev();

    let mut alt_tmp = None;
    for candidate in [Path::new("/dev/shm"), Path::new("/tmp"), Path::new("/var/tmp")] {
        if let Ok(meta) = fs::metadata(candidate)
            && meta.is_dir()
            && meta.dev() != home_dev
            && let Ok(dir) = tempfile::tempdir_in(candidate)
            && fs::metadata(dir.path()).is_ok_and(|m| m.dev() != home_dev)
        {
            alt_tmp = Some(dir);
            break;
        }
    }
    let used_cross_fs = alt_tmp.is_some();
    let workspace_parent_tmp = alt_tmp.unwrap_or_else(|| tempfile::tempdir().unwrap());
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(workspace_parent_tmp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let desk_folder = workspace_parent_tmp.path().join("desk-folder");
    fs::create_dir_all(desk_folder.join("sub/nested")).unwrap();
    fs::create_dir_all(desk_folder.join("sub/empty")).unwrap();
    fs::write(desk_folder.join("sub/nested/report.txt"), b"v1").unwrap();

    let store = SnapshotStore::open(&ragon_home, &desk_folder).unwrap();
    if used_cross_fs {
        assert_ne!(
            fs::metadata(store.store_dir()).unwrap().dev(),
            fs::metadata(&desk_folder).unwrap().dev()
        );
    }
    let snap1 = store.snapshot_at(Some("cross-fs"), None, 10).unwrap().snapshot.id;

    fs::write(desk_folder.join("sub/nested/report.txt"), b"v2").unwrap();
    fs::remove_dir(desk_folder.join("sub/empty")).unwrap();
    fs::create_dir_all(desk_folder.join("extra/deep")).unwrap();
    fs::write(desk_folder.join("extra/deep/draft.txt"), b"surplus").unwrap();

    let nested_supported = supports_nested_moves(&store);
    let result = store.undo_at(UndoTarget::Change(snap1), 20);

    // Staging directory beside `desk-folder` must be cleaned up completely.
    let parent_entries: Vec<_> = fs::read_dir(workspace_parent_tmp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(parent_entries, vec![OsStr::new("desk-folder")]);
    if !nested_supported {
        assert_confinement_refusal(result);
        assert_eq!(fs::read(desk_folder.join("sub/nested/report.txt")).unwrap(), b"v2");
        assert!(!desk_folder.join("sub/empty").exists());
        assert_eq!(fs::read(desk_folder.join("extra/deep/draft.txt")).unwrap(), b"surplus");
        assert!(store.list().unwrap().iter().any(|s| s.kind == SnapshotKind::BeforeUndo));
        return;
    }
    let outcome = result.unwrap();
    assert_eq!(fs::read(desk_folder.join("sub/nested/report.txt")).unwrap(), b"v1");
    assert!(desk_folder.join("sub/empty").is_dir());
    assert!(!desk_folder.join("extra").exists());

    store
        .undo_at(UndoTarget::Change(outcome.saved_present.id), 30)
        .unwrap();
    assert_eq!(fs::read(desk_folder.join("sub/nested/report.txt")).unwrap(), b"v2");
    assert_eq!(fs::read(desk_folder.join("extra/deep/draft.txt")).unwrap(), b"surplus");
}

#[test]
fn surplus_hardlinks_are_removed_without_losing_surviving_document_bytes() {
    let fx = Fixture::new();
    let store = fx.store();
    let doc = fx.folder.join("document");
    fs::write(&doc, b"keep").unwrap();
    let target = store.snapshot_at(Some("t"), None, 1).unwrap().snapshot.id;
    let section = fx.folder.join("surplus");
    fs::create_dir(&section).unwrap();
    let first = section.join("first");
    let second = fx.folder.join("second");
    fs::hard_link(&doc, &first).unwrap();
    fs::hard_link(&doc, &second).unwrap();
    store.undo_at(UndoTarget::Change(target), 2).unwrap();
    assert!(!section.exists());
    assert!(!second.exists());
    assert_eq!(fs::read(&doc).unwrap(), b"keep");
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::MetadataExt::nlink(&fs::metadata(doc).unwrap()), 1);
}

#[test]
fn changed_root_or_directory_identity_refuses_restore() {
    for replace_root in [false, true] {
        let fx = Fixture::new();
        let store = fx.store();
        let dir = fx.folder.join("section");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("notes"), b"old").unwrap();
        let target = store.snapshot_at(Some("t"), None, 1).unwrap().snapshot;
        fs::write(dir.join("notes"), b"present").unwrap();
        let scan = store.workspace.capture(store.store_dir(), 64, SnapshotKind::BeforeUndo).unwrap();
        let selected = if replace_root { &fx.folder } else { &dir };
        let original = fx.user_home.join("original");
        fs::rename(selected, &original).unwrap();
        fs::create_dir(selected).unwrap();
        fs::write(selected.join("marker"), b"new directory").unwrap();
        assert!(
            store
                .workspace
                .restore(store.store_dir(), &target, scan, 64)
                .is_err()
        );
        assert_eq!(fs::read(selected.join("marker")).unwrap(), b"new directory");
        let notes = if replace_root {
            original.join("section/notes")
        } else {
            original.join("notes")
        };
        assert_eq!(fs::read(notes).unwrap(), b"present");
    }
}

#[test]
fn provenance_requires_a_matching_task_creation_receipt_and_live_identity() {
    let fx = Fixture::new();
    let store = fx.store();
    let old = fx.folder.join("Budget.xlsx");
    fs::write(&old, b"baseline").unwrap();
    store.snapshot_at(Some("a"), None, 1).unwrap().snapshot;
    store.snapshot_at(Some("b"), None, 2).unwrap().snapshot;
    let from_user = fx.folder.join("user-added");
    fs::write(&from_user, b"user").unwrap();
    create_draft(&fx, &store, "b", "other-task", b"b");
    create_draft(&fx, &store, "a", "draft", b"a");
    let reopened = fx.store();
    assert!(reopened.is_made_in_task("a", Path::new("draft")).unwrap());
    let alias = fx.user_home.join("desk-alias");
    link_dir(&fx.folder, &alias);
    assert!(!reopened.is_made_in_task("a", &alias.join("draft")).unwrap());
    for name in ["user-added", "other-task", "budget.xlsx", "Budget.xlsx"] {
        assert!(!reopened.is_made_in_task("a", Path::new(name)).unwrap());
    }
    for existing in [&old, &from_user, &fx.folder.join("other-task")] {
        assert!(
            reopened
                .create_task_draft("a", existing, |_| panic!("existing file opened"))
                .is_err()
        );
    }
    assert_eq!(fs::read(from_user).unwrap(), b"user");
    let alternate = fx.folder.join("budget.xlsx");
    if !alternate.exists() {
        // On a case-sensitive filesystem give the second spelling the same filesystem identity.
        fs::hard_link(&old, &alternate).unwrap();
    }
    assert!(
        reopened
            .create_task_draft("a", &alternate, |_| panic!("alias opened"))
            .is_err()
    );
    assert!(!reopened.is_made_in_task("a", &alternate).unwrap());
    assert_eq!(fs::read(old).unwrap(), b"baseline");
    let interrupted = fx.folder.join("interrupted");
    assert!(reopened.create_task_draft("a", &interrupted, |f| {
        f.write_all(b"partial")?;
        Err(io::Error::other("fixture write interrupted"))
    }).is_err());
    assert!(!interrupted.exists());
    assert!(!reopened.is_made_in_task("a", &interrupted).unwrap());
    let replacement = fx.folder.join("replacement");
    fs::write(&replacement, b"new owner").unwrap();
    fs::rename(replacement, fx.folder.join("draft")).unwrap();
    assert!(!reopened.is_made_in_task("a", Path::new("draft")).unwrap());
}

#[cfg(unix)]
#[test]
fn changed_and_recreated_documents_keep_private_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    let store = fx.store();
    let private = fx.folder.join("private");
    let readonly = fx.folder.join("readonly");
    let absent = fx.folder.join("absent");
    let executable = fx.folder.join("executable");
    for path in [&private, &readonly, &absent, &executable] {
        fs::write(path, b"original").unwrap();
    }
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let target = store.snapshot_at(Some("t"), None, 1).unwrap().snapshot.id;
    for (p, mode) in [(&private, 0o600), (&readonly, 0o400)] {
        fs::write(p, b"changed").unwrap();
        fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
    }
    fs::remove_file(&executable).unwrap();
    fs::remove_file(&absent).unwrap();
    store.undo_at(UndoTarget::Change(target), 2).unwrap();
    for (p, mode) in [(&private, 0o600), (&readonly, 0o400), (&absent, 0o600), (&executable, 0o700)] {
        assert_eq!(fs::read(p).unwrap(), b"original");
        assert_eq!(fs::metadata(p).unwrap().permissions().mode() & 0o777, mode);
    }
}

#[test]
#[ignore = "bug #5482"]
fn undo_restores_or_explains_read_only_protection() {
    let fx = Fixture::new();
    let deleted = fx.folder.join("deleted.txt");
    let changed = fx.folder.join("changed.txt");
    fs::write(&deleted, b"document").unwrap();
    fs::write(&changed, b"document").unwrap();

    let writable = fs::metadata(&changed).unwrap().permissions();
    let mut read_only = writable.clone();
    read_only.set_readonly(true);
    for path in [&deleted, &changed] {
        fs::set_permissions(path, read_only.clone()).unwrap();
    }
    let saved = fx.store().snapshot(None).unwrap().snapshot;

    fs::set_permissions(&changed, writable.clone()).unwrap();
    let (change_code, _, change_err) = fx.cli(&[]);
    let changed_read_only = fs::metadata(&changed).unwrap().permissions().readonly();
    assert!(
        change_code == 0 || change_err.contains("There is no saved change to undo."),
        "unexpected result for a read-only-only change: {change_err}"
    );

    #[cfg(windows)]
    fs::set_permissions(&deleted, writable).unwrap();
    fs::remove_file(&deleted).unwrap();
    let (delete_code, _, delete_err) = fx.cli(&["--change", &saved.id.to_string()]);
    assert_eq!(delete_code, 0, "stderr={delete_err}");
    for path in [&deleted, &changed] {
        assert_eq!(fs::read(path).unwrap(), b"document");
    }
    let deleted_read_only = fs::metadata(&deleted).unwrap().permissions().readonly();

    #[cfg(windows)]
    for path in [&deleted, &changed] {
        let mut permissions = fs::metadata(path).unwrap().permissions();
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions).unwrap();
    }

    let notice = "Read-only protection is not stored for Undo.";
    assert!(
        (changed_read_only || change_err.contains(notice)) && (deleted_read_only || delete_err.contains(notice)),
        "Undo must restore or explain read-only protection. Attribute change: {change_err:?}. Deleted file: {delete_err:?}"
    );
}

#[test]
fn root_selection_refuses_git_admin_components_before_store_creation() {
    let fx = Fixture::new();
    for name in [".git", ".GiT", "git~1", ".git. "] {
        if cfg!(windows) && name.ends_with(' ') {
            // Only a path in the long form makes such a folder there.
            assert!(git_store::RelPath::from_bytes(name.as_bytes()).is_err());
            continue;
        }
        let admin = fx.folder.join(name);
        let nested = admin.join("objects");
        fs::create_dir_all(&nested).unwrap();
        for path in [&admin, &nested] {
            assert!(matches!(
                SnapshotStore::open(&fx.ragon_home, path),
                Err(UndoError::UnsafeFolder(_))
            ));
        }
    }
    assert!(!fx.ragon_home.exists());
}

#[test]
fn saturated_task_history_keeps_change_undo_without_granting_new_baselines() {
    let fx = Fixture::new();
    let store = fx.store();
    let mut meta = store.load_metadata().unwrap();
    meta.started_tasks = (0..MAX_TRACKED_TASKS).map(|id| id.to_string()).collect();
    store.save_metadata(&meta).unwrap();
    let s = store.snapshot_at(Some("later"), None, 1).unwrap().snapshot;
    assert!(!s.task_start);
    assert_eq!(store.load_metadata().unwrap().started_tasks, meta.started_tasks);
    fs::write(fx.folder.join("notes"), b"new").unwrap();
    assert!(matches!(store.undo_at(UndoTarget::Task(Some("later".into())), 2), Err(UndoError::TaskNotFound(_))));
    assert_eq!(fs::read(fx.folder.join("notes")).unwrap(), b"new");
    store.undo_at(UndoTarget::Change(s.id), 3).unwrap();
    assert!(!fx.folder.join("notes").exists());
}

#[test]
fn undo_restores_case_and_normalization_renamed_entries_and_protects_oversized_collisions() {
    let fx = Fixture::new();
    let store = fx.store();
    fs::write(fx.folder.join("report.docx"), b"v1").unwrap();
    fs::write(fx.folder.join("caf\u{00e9}.docx"), b"nfc-v1").unwrap();
    fs::create_dir(fx.folder.join("Drafts")).unwrap();
    let snap = store.snapshot_at(Some("t1"), None, 10).unwrap().snapshot.id;

    fs::rename(fx.folder.join("report.docx"), fx.folder.join("Report.docx")).unwrap();
    fs::write(fx.folder.join("Report.docx"), b"v2").unwrap();
    fs::rename(
        fx.folder.join("caf\u{00e9}.docx"),
        fx.folder.join("cafe\u{0301}.docx"),
    )
    .unwrap();
    fs::write(fx.folder.join("cafe\u{0301}.docx"), b"nfd-v2").unwrap();
    fs::remove_dir(fx.folder.join("Drafts")).unwrap();
    fs::create_dir(fx.folder.join("drafts")).unwrap();

    store.undo_at(UndoTarget::Change(snap), 20).unwrap();
    let mut names: Vec<String> = fs::read_dir(&fx.folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, vec!["Drafts", "caf\u{00e9}.docx", "report.docx"]);
    assert_eq!(fs::read(fx.folder.join("report.docx")).unwrap(), b"v1");
    assert_eq!(fs::read(fx.folder.join("caf\u{00e9}.docx")).unwrap(), b"nfc-v1");

    // On a case-insensitive volume, an oversized replacement differing only in case must not be clobbered.
    let fx_over = Fixture::new();
    let limits = Limits {
        max_file_bytes: 16,
        ..Limits::default()
    };
    let store_over =
        SnapshotStore::open_with_limits(&fx_over.ragon_home, &fx_over.folder, limits).unwrap();
    let lower = fx_over.folder.join("notes.txt");
    let upper = fx_over.folder.join("NOTES.TXT");
    fs::write(&lower, b"small").unwrap();
    let snap_over = store_over.snapshot_at(Some("t2"), None, 30).unwrap().snapshot.id;
    fs::remove_file(&lower).unwrap();
    let big = vec![b'X'; 64];
    fs::write(&upper, &big).unwrap();
    if !lower.exists() {
        // Simulate case-insensitive resolution on a case-sensitive filesystem.
        fs::hard_link(&upper, &lower).unwrap();
    }
    assert!(matches!(
        store_over.undo_at(UndoTarget::Change(snap_over), 40),
        Err(UndoError::UnsafeFolder(_))
    ));
    assert_eq!(fs::read(&upper).unwrap(), big);
}

#[test]
fn snapshot_if_changed_reuses_the_last_snapshot_only_for_the_same_task_and_state() {
    let fx = Fixture::new();
    let store = fx.store();
    fs::write(fx.folder.join("a.txt"), "one\n").unwrap();
    fs::create_dir(fx.folder.join("empty")).unwrap();

    let first = store.snapshot_if_changed_at(Some("t1"), None, 100).unwrap();
    // The same folder state and task: the very same record comes back, nothing is added.
    let again = store.snapshot_if_changed_at(Some("t1"), None, 101).unwrap();
    assert_eq!(again.snapshot.id, first.snapshot.id);
    assert_eq!(store.list().unwrap().len(), 1);

    // Another task id never reuses it, even with identical bytes.
    let other = store.snapshot_if_changed_at(Some("t2"), None, 102).unwrap();
    assert_ne!(other.snapshot.id, first.snapshot.id);

    // A changed file, a new empty directory: each takes a new snapshot.
    fs::write(fx.folder.join("a.txt"), "two\n").unwrap();
    let edited = store.snapshot_if_changed_at(Some("t2"), None, 103).unwrap();
    assert_ne!(edited.snapshot.id, other.snapshot.id);
    fs::create_dir(fx.folder.join("empty2")).unwrap();
    let dirs = store.snapshot_if_changed_at(Some("t2"), None, 104).unwrap();
    assert_ne!(dirs.snapshot.id, edited.snapshot.id);
    assert_eq!(store.list().unwrap().len(), 4);

    // The plain snapshot never deduplicates.
    let plain = store.snapshot_at(Some("t2"), None, 105).unwrap();
    assert_ne!(plain.snapshot.id, dirs.snapshot.id);
}

#[test]
fn snapshot_if_changed_takes_a_new_snapshot_after_an_undo() {
    let fx = Fixture::new();
    let store = fx.store();
    fs::write(fx.folder.join("a.txt"), "v0\n").unwrap();
    let before = store.snapshot_if_changed_at(Some("t"), None, 100).unwrap();
    fs::write(fx.folder.join("a.txt"), "v1\n").unwrap();
    store.undo_at(UndoTarget::Latest, 110).unwrap();
    assert_eq!(fs::read_to_string(fx.folder.join("a.txt")).unwrap(), "v0\n");
    // The folder equals the first snapshot again, but the latest record is the undo's own.
    let next = store.snapshot_if_changed_at(Some("t"), None, 120).unwrap();
    assert_ne!(next.snapshot.id, before.snapshot.id);
}

/// The plan for entries whose streams Windows reports, on every system: `windows_tests` has the streams.
#[test]
fn the_plan_keeps_a_surplus_folder_or_link_with_streams_and_never_replaces_one() {
    let fx = Fixture::new();
    let store = fx.store();
    if !supports_nested_moves(&store) {
        return;
    }
    let capture = |streamed: &[&str]| {
        let mut scan = store.workspace.capture(store.store_dir(), 64, SnapshotKind::BeforeUndo).unwrap();
        scan.streamed = streamed.iter().map(|p| git_store::RelPath::from_bytes(p.as_bytes()).unwrap()).collect();
        scan
    };
    let saved = store.snapshot_at(Some("t"), None, 1).unwrap().snapshot;
    let (section, link) = (fx.folder.join("section"), fx.folder.join("link"));
    fs::create_dir_all(section.join("added")).unwrap();
    fs::write(section.join("page"), b"page").unwrap();
    link_dir(&fx.user_home, &link);

    let done = store.workspace.restore(store.store_dir(), &saved, capture(&["link", "section/added"]), 64).unwrap();
    assert_eq!(done.streamed, ["link", "section/added"]);
    assert!(done.changed && section.join("added").is_dir() && !section.join("page").exists());
    assert!(fs::symlink_metadata(&link).is_ok());

    // Only they are left, so there is nothing to undo, and the user is told why.
    let snapshots = store.list().unwrap();
    let pick = |scan| select_target(store.store_dir(), &snapshots, &UndoTarget::Latest, &scan);
    let err = pick(capture(&["link", "section/added"])).unwrap_err().to_string();
    assert!(err.contains("link was left in place, because its named streams"), "{err}");
    assert_eq!(pick(capture(&["link"])).unwrap().id, saved.id);

    // A folder was where the link is now.
    let mut target = saved;
    target.empty_dirs = vec!["link".into()];
    let restored = store.workspace.restore(store.store_dir(), &target, capture(&["link"]), 64);
    assert!(restored.err().unwrap().to_string().contains("cannot replace link: its named streams"));
    assert!(section.join("added").is_dir() && fs::symlink_metadata(&link).is_ok());
}
