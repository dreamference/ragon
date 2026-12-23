//! Reading and installing the Hugging Face cache layout (Unix only).
use super::*;
use std::os::unix::fs::symlink;

const DATA: &[u8] = b"payload";
const SNAP: &str = "cccccccccccccccccccccccccccccccccccccccc";

fn wanted() -> Vec<(String, String)> {
    vec![("org/weights".to_owned(), "main".to_owned())]
}

fn blob_hash() -> String {
    format!("{:x}", Sha256::digest(DATA))
}

/// A cache with one linked blob (nested path), one plain config file and a `main` ref.
fn cache(hub: &Path) -> io::Result<PathBuf> {
    let root = hub.join("models--org--weights");
    let snap = root.join("snapshots").join(SNAP);
    fs::create_dir_all(root.join("blobs"))?;
    fs::create_dir_all(root.join("refs"))?;
    fs::create_dir_all(snap.join("sub"))?;
    fs::write(root.join("blobs").join(blob_hash()), DATA)?;
    symlink(
        format!("../../../blobs/{}", blob_hash()),
        snap.join("sub").join("model.bin"),
    )?;
    fs::write(snap.join("config.json"), b"{}")?;
    fs::write(root.join("refs").join("main"), format!("{SNAP}\n"))?;
    Ok(root)
}

#[test]
fn hub_resolves_the_ref_and_lists_links_by_blob_and_plain_files_by_content() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    cache(dir.path())?;
    let source = Source::hub(dir.path(), &wanted())?;
    let folder = &source.inventory.folders[0];
    assert_eq!((folder.revision.as_str(), folder.snapshot.as_str()), ("main", SNAP));
    let files: Vec<_> = folder
        .files
        .iter()
        .map(|m| (m.path.as_str(), m.hash.clone(), m.size))
        .collect();
    assert_eq!(
        files,
        vec![
            ("config.json", format!("{:x}", Sha256::digest(b"{}")), 2),
            ("sub/model.bin", blob_hash(), DATA.len() as u64),
        ]
    );
    source.verify()
}

#[test]
fn hub_rejects_a_bad_ref_a_missing_ref_and_a_link_out_of_the_blobs() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = cache(dir.path())?;
    let snap = root.join("snapshots").join(SNAP);

    fs::write(root.join("refs/main"), "not-a-snapshot")?;
    let err = Source::hub(dir.path(), &wanted()).err().expect("bad ref");
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    fs::remove_file(root.join("refs/main"))?;
    let err = Source::hub(dir.path(), &wanted()).err().expect("missing ref");
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    fs::write(root.join("refs/main"), SNAP)?;

    // A link to a file outside blobs/ is refused even though the file exists.
    fs::write(root.join("elsewhere"), DATA)?;
    fs::remove_file(snap.join("sub/model.bin"))?;
    symlink("../../../elsewhere", snap.join("sub/model.bin"))?;
    let err = Source::hub(dir.path(), &wanted()).err().expect("escape");
    assert!(err.to_string().contains("leaves the repository's blobs"), "{err}");

    // A link into blobs/ whose name is not a digest is refused too.
    fs::write(root.join("blobs/Not-A-Digest"), DATA)?;
    fs::remove_file(snap.join("sub/model.bin"))?;
    symlink("../../../blobs/Not-A-Digest", snap.join("sub/model.bin"))?;
    let err = Source::hub(dir.path(), &wanted()).err().expect("name");
    assert!(err.to_string().contains("invalid blob digest"), "{err}");
    Ok(())
}

#[test]
fn install_hub_builds_the_layout_is_repeatable_and_leaves_no_staging() -> io::Result<()> {
    let from = tempfile::tempdir()?;
    cache(from.path())?;
    let source = Source::hub(from.path(), &wanted())?;
    let to = tempfile::tempdir()?;
    source.install_hub(to.path())?;
    source.install_hub(to.path())?;

    let root = to.path().join("models--org--weights");
    assert_eq!(fs::read_to_string(root.join("refs/main"))?, SNAP);
    let link = root.join("snapshots").join(SNAP).join("sub/model.bin");
    assert_eq!(
        fs::read_link(&link)?,
        Path::new(&format!("../../../blobs/{}", blob_hash()))
    );
    assert_eq!(fs::read(&link)?, DATA);
    let names: Vec<_> = fs::read_dir(root.join("snapshots"))?
        .map(|e| e.map(|e| e.file_name()))
        .collect::<io::Result<_>>()?;
    assert_eq!(names, vec![std::ffi::OsString::from(SNAP)]);
    Source::hub(to.path(), &wanted())?.verify()
}

#[test]
fn install_hub_refuses_a_conflicting_blob_or_snapshot_and_removes_its_staging() -> io::Result<()> {
    let from = tempfile::tempdir()?;
    cache(from.path())?;
    let source = Source::hub(from.path(), &wanted())?;

    // A blob of the same name but another size.
    let to = tempfile::tempdir()?;
    let blobs = to.path().join("models--org--weights/blobs");
    fs::create_dir_all(&blobs)?;
    fs::write(blobs.join(blob_hash()), b"short")?;
    let err = source.install_hub(to.path()).err().expect("size conflict");
    assert!(err.to_string().contains("differs from the verified copy"), "{err}");
    let snaps = to.path().join("models--org--weights/snapshots");
    assert_eq!(fs::read_dir(&snaps)?.count(), 0, "staging dir left behind");
    assert!(!to.path().join("models--org--weights/refs/main").exists());

    // A blob of the same size but other bytes fails the digest check.
    fs::write(blobs.join(blob_hash()), b"payloaX")?;
    assert!(source.install_hub(to.path()).is_err());
    assert_eq!(fs::read_dir(&snaps)?.count(), 0);

    // An existing snapshot file that is not the verified one is never replaced.
    let to = tempfile::tempdir()?;
    source.install_hub(to.path())?;
    let config = to
        .path()
        .join("models--org--weights/snapshots")
        .join(SNAP)
        .join("config.json");
    fs::remove_file(&config)?;
    fs::write(&config, b"{ }!")?;
    let err = source.install_hub(to.path()).err().expect("snapshot conflict");
    assert!(err.to_string().contains("existing snapshot differs"), "{err}");
    assert_eq!(fs::read(&config)?, b"{ }!");
    Ok(())
}
