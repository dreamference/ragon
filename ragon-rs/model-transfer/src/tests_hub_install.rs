//! Installing a verified transfer into a Hugging Face cache: refs, conflicts with
//! existing immutable paths, repeat installs, and release of staged bytes.
#![cfg(unix)]
use super::*;

const DATA: &[u8] = b"payload";
const COMMIT: &str = "1234567890123456789012345678901234567890";

fn wanted() -> Vec<(String, String)> {
    vec![("org/weights".to_owned(), "main".to_owned())]
}

fn hash() -> String {
    format!("{:x}", Sha256::digest(DATA))
}

/// A source holding one file; with `commit` the origin record resolves the revision.
fn source(store: &Path, commit: bool) -> io::Result<Source> {
    let dir = store.join("weights");
    fs::create_dir(&dir)?;
    fs::write(dir.join("part-0"), DATA)?;
    let mut record = format!(
        "org/weights\tmain\npart-0\t{}\t{}\n",
        hash(),
        DATA.len()
    );
    if commit {
        let origin = format!("org/weights\tmain\t{COMMIT}\n");
        fs::write(dir.join(ORIGIN), &origin)?;
        record += &format!(
            "{ORIGIN}\t{:x}\t{}\n",
            Sha256::digest(origin.as_bytes()),
            origin.len()
        );
    }
    fs::write(dir.join(RECORD), record)?;
    Source::adopted(store, &wanted())
}

fn root(hub: &Path) -> PathBuf {
    hub.join("models--org--weights")
}

#[test]
fn install_hub_links_the_snapshot_to_the_blob_and_writes_a_ref_only_for_a_resolved_revision(
) -> io::Result<()> {
    let store = tempfile::tempdir()?;
    let hub = tempfile::tempdir()?;
    source(store.path(), true)?.install_hub(hub.path())?;
    let root = root(hub.path());
    assert_eq!(fs::read(root.join("blobs").join(hash()))?, DATA);
    let link = root.join("snapshots").join(COMMIT).join("part-0");
    assert_eq!(
        fs::read_link(&link)?,
        Path::new(&format!("../../blobs/{}", hash()))
    );
    assert_eq!(fs::read(&link)?, DATA);
    assert_eq!(fs::read_to_string(root.join("refs/main"))?, COMMIT);

    let plain_store = tempfile::tempdir()?;
    let plain_hub = tempfile::tempdir()?;
    source(plain_store.path(), false)?.install_hub(plain_hub.path())?;
    assert!(!self::root(plain_hub.path()).join("refs").exists());
    assert!(self::root(plain_hub.path())
        .join("snapshots/main/part-0")
        .exists());
    Ok(())
}

#[test]
fn install_hub_twice_is_a_no_op_and_leaves_no_staging_directory() -> io::Result<()> {
    let store = tempfile::tempdir()?;
    let hub = tempfile::tempdir()?;
    let source = source(store.path(), true)?;
    source.install_hub(hub.path())?;
    source.install_hub(hub.path())?;
    let names: Vec<_> = fs::read_dir(root(hub.path()).join("snapshots"))?
        .map(|e| e.map(|e| e.file_name()))
        .collect::<io::Result<_>>()?;
    assert_eq!(names, [std::ffi::OsString::from(COMMIT)]);
    assert_eq!(
        fs::read_to_string(root(hub.path()).join("refs/main"))?,
        COMMIT
    );
    Ok(())
}

#[test]
fn install_hub_refuses_an_existing_blob_that_differs_and_publishes_no_snapshot() -> io::Result<()> {
    for content in [b"short".to_vec(), b"PAYLOAD".to_vec()] {
        let store = tempfile::tempdir()?;
        let hub = tempfile::tempdir()?;
        let blobs = root(hub.path()).join("blobs");
        fs::create_dir_all(&blobs)?;
        fs::write(blobs.join(hash()), &content)?;
        let err = source(store.path(), true)?
            .install_hub(hub.path())
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
        assert_eq!(fs::read(blobs.join(hash()))?, content, "never overwritten");
        let snapshots = root(hub.path()).join("snapshots");
        assert_eq!(fs::read_dir(snapshots)?.count(), 0);
        assert!(!root(hub.path()).join("refs").exists());
    }
    Ok(())
}

#[test]
fn install_hub_checks_an_existing_snapshot_file_against_the_inventory() -> io::Result<()> {
    let store = tempfile::tempdir()?;
    let hub = tempfile::tempdir()?;
    let snapshot = root(hub.path()).join("snapshots").join(COMMIT);
    fs::create_dir_all(&snapshot)?;
    fs::write(snapshot.join("part-0"), b"different length")?;
    let source = source(store.path(), true)?;
    let err = source.install_hub(hub.path()).unwrap_err();
    assert!(err.to_string().contains("existing snapshot differs"), "{err}");
    assert_eq!(fs::read(snapshot.join("part-0"))?, b"different length");
    // A regular file with the verified bytes is accepted as already installed.
    fs::write(snapshot.join("part-0"), DATA)?;
    source.install_hub(hub.path())?;
    // The same size but other bytes fails the digest check.
    fs::write(snapshot.join("part-0"), b"PAYLOAD")?;
    assert!(source.install_hub(hub.path()).is_err());
    Ok(())
}

#[test]
fn install_hub_refuses_a_repository_directory_that_is_a_link() -> io::Result<()> {
    let store = tempfile::tempdir()?;
    let hub = tempfile::tempdir()?;
    let elsewhere = tempfile::tempdir()?;
    std::os::unix::fs::symlink(elsewhere.path(), root(hub.path()))?;
    assert!(source(store.path(), true)?.install_hub(hub.path()).is_err());
    assert_eq!(fs::read_dir(elsewhere.path())?.count(), 0);
    Ok(())
}

#[test]
fn received_adopted_releases_the_staged_blobs_and_reports_a_missing_one() -> io::Result<()> {
    let store = tempfile::tempdir()?;
    let cache = tempfile::tempdir()?;
    let source = source(store.path(), false)?;
    let header = [serde_json::to_vec(&source.inventory)?, vec![b'\n']].concat();
    let input = [header, DATA.to_vec(), b"COMMIT\n".to_vec()].concat();
    let received = receive(
        &mut io::Cursor::new(input.clone()),
        &mut Vec::new(),
        cache.path(),
        &wanted(),
        0,
        0,
    )?;
    let staged = cache.path().join(hash());
    assert!(staged.exists());
    received.adopted()?;
    assert!(!staged.exists());

    let again = receive(
        &mut io::Cursor::new(input),
        &mut Vec::new(),
        cache.path(),
        &wanted(),
        0,
        0,
    )?;
    fs::remove_file(&staged)?;
    assert_eq!(
        again.adopted().unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    Ok(())
}
