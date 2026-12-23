//! Hub cache edge cases: bad refs, links leaving the blobs, and re-installing over a served snapshot.
use super::*;

const COMMIT: &str = "1234567890123456789012345678901234567890";

fn sha256(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn wanted(revision: &str) -> Vec<(String, String)> {
    vec![("org/weights".to_owned(), revision.to_owned())]
}

/// A one-file hub cache: `models--org--weights/{blobs,snapshots/COMMIT,refs}`.
fn cache(data: &[u8]) -> io::Result<(tempfile::TempDir, PathBuf, String)> {
    let hub = tempfile::tempdir()?;
    let root = hub.path().join("models--org--weights");
    let hash = sha256(data);
    fs::create_dir_all(root.join("blobs"))?;
    fs::create_dir_all(root.join("refs"))?;
    fs::create_dir_all(root.join("snapshots").join(COMMIT))?;
    fs::write(root.join("blobs").join(&hash), data)?;
    std::os::unix::fs::symlink(
        format!("../../blobs/{hash}"),
        root.join("snapshots").join(COMMIT).join("model.bin"),
    )?;
    Ok((hub, root, hash))
}

#[test]
fn a_ref_must_name_a_forty_character_hex_commit() -> io::Result<()> {
    let (hub, root, _) = cache(b"weights")?;
    for bad in ["", "abc", &"g".repeat(40), &"A".repeat(40), &format!("{COMMIT}0")] {
        fs::write(root.join("refs/main"), bad)?;
        let err = Source::hub(hub.path(), &wanted("main")).err().expect(bad);
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "ref {bad:?}");
    }
    // A missing ref (and no snapshot of that name) is the plain not-found error.
    fs::remove_file(root.join("refs/main"))?;
    let err = Source::hub(hub.path(), &wanted("main")).err().unwrap();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    // Surrounding whitespace is trimmed; a valid ref resolves to the commit.
    fs::write(root.join("refs/main"), format!("{COMMIT}\n"))?;
    let source = Source::hub(hub.path(), &wanted("main"))?;
    assert_eq!(source.inventory.folders[0].snapshot, COMMIT);
    assert_eq!(source.inventory.folders[0].revision, "main");
    Ok(())
}

#[test]
fn a_snapshot_named_by_revision_needs_no_ref() -> io::Result<()> {
    let (hub, _root, hash) = cache(b"weights")?;
    let source = Source::hub(hub.path(), &wanted(COMMIT))?;
    let folder = &source.inventory.folders[0];
    assert_eq!((folder.revision.as_str(), folder.snapshot.as_str()), (COMMIT, COMMIT));
    assert_eq!(folder.files.len(), 1);
    assert_eq!(folder.files[0].path, "model.bin");
    assert_eq!(folder.files[0].hash, hash);
    assert_eq!(folder.files[0].size, 7);
    Ok(())
}

#[test]
fn a_snapshot_link_that_leaves_the_blobs_folder_is_refused() -> io::Result<()> {
    let (hub, root, _) = cache(b"weights")?;
    let outside = hub.path().join(sha256(b"elsewhere"));
    fs::write(&outside, b"elsewhere")?;
    let link = root.join("snapshots").join(COMMIT).join("evil.bin");
    std::os::unix::fs::symlink(&outside, &link)?;
    let err = Source::hub(hub.path(), &wanted(COMMIT)).err().unwrap();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    fs::remove_file(&link)?;
    // A link into blobs whose name is not a digest is refused too.
    fs::write(root.join("blobs/notes.txt"), b"x")?;
    std::os::unix::fs::symlink("../../blobs/notes.txt", &link)?;
    let err = Source::hub(hub.path(), &wanted(COMMIT)).err().unwrap();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    Ok(())
}

#[test]
fn install_into_an_equal_snapshot_is_idempotent_and_writes_the_ref_atomically() -> io::Result<()> {
    let (hub, _, _) = cache(b"weights")?;
    fs::write(hub.path().join("models--org--weights/refs/main"), COMMIT)?;
    let source = Source::hub(hub.path(), &wanted("main"))?;
    let target = tempfile::tempdir()?;
    source.install_hub(target.path())?;
    source.install_hub(target.path())?;
    let root = target.path().join("models--org--weights");
    assert_eq!(fs::read_to_string(root.join("refs/main"))?, COMMIT);
    assert_eq!(
        fs::read(root.join("snapshots").join(COMMIT).join("model.bin"))?,
        b"weights"
    );
    // No staging folder or temporary ref is left behind.
    let leftovers: Vec<_> = fs::read_dir(root.join("snapshots"))?
        .chain(fs::read_dir(root.join("refs"))?)
        .map(|e| e.map(|e| e.file_name()))
        .collect::<io::Result<_>>()?;
    assert_eq!(leftovers.len(), 2, "{leftovers:?}");
    assert!(Source::hub(target.path(), &wanted("main")).is_ok());
    Ok(())
}

#[test]
fn install_refuses_a_served_snapshot_whose_file_differs_and_leaves_it_alone() -> io::Result<()> {
    let (hub, _, _) = cache(b"weights")?;
    let source = Source::hub(hub.path(), &wanted(COMMIT))?;
    let target = tempfile::tempdir()?;
    let root = target.path().join("models--org--weights");
    let served = root.join("snapshots").join(COMMIT);
    fs::create_dir_all(&served)?;
    fs::create_dir_all(root.join("blobs"))?;
    // A different-sized regular file where the model link belongs.
    fs::write(served.join("model.bin"), b"other")?;
    let err = source.install_hub(target.path()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert_eq!(fs::read(served.join("model.bin"))?, b"other");
    // A link to some other blob is also a conflict and is not replaced.
    fs::remove_file(served.join("model.bin"))?;
    std::os::unix::fs::symlink("../../blobs/elsewhere", served.join("model.bin"))?;
    let err = source.install_hub(target.path()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert_eq!(
        fs::read_link(served.join("model.bin"))?,
        Path::new("../../blobs/elsewhere")
    );
    Ok(())
}

#[test]
fn install_refuses_a_regular_file_in_place_of_the_repository_folders() -> io::Result<()> {
    let (hub, _, _) = cache(b"weights")?;
    let source = Source::hub(hub.path(), &wanted(COMMIT))?;
    let target = tempfile::tempdir()?;
    fs::write(target.path().join("models--org--weights"), b"not a folder")?;
    assert!(source.install_hub(target.path()).is_err());
    assert_eq!(
        fs::read(target.path().join("models--org--weights"))?,
        b"not a folder"
    );
    Ok(())
}
