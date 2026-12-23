//! Hugging Face cache translation on Unix nodes: ref resolution, link and
//! digest checks when reading, conflict checks and ref publishing when installing.
use super::*;
use std::os::unix::fs::symlink;

const DATA: &[u8] = b"payload";
const COMMIT: &str = "1234567890123456789012345678901234567890";

fn digest_of(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn wanted(revision: &str) -> Vec<(String, String)> {
    vec![("org/weights".to_owned(), revision.to_owned())]
}

fn repo(hub: &Path) -> PathBuf {
    hub.join("models--org--weights")
}

/// A cache holding one blob linked from `nested/part-0` of snapshot COMMIT.
fn cache(hub: &Path) -> io::Result<()> {
    let root = repo(hub);
    let snap = root.join("snapshots").join(COMMIT).join("nested");
    fs::create_dir_all(&snap)?;
    fs::create_dir_all(root.join("blobs"))?;
    fs::create_dir_all(root.join("refs"))?;
    let hash = digest_of(DATA);
    fs::write(root.join("blobs").join(&hash), DATA)?;
    symlink(format!("../../../blobs/{hash}"), snap.join("part-0"))
}

fn message(r: io::Result<impl Sized>) -> String {
    r.err().expect("expected an error").to_string()
}

#[test]
fn hub_resolves_a_branch_ref_and_reads_linked_blobs() -> io::Result<()> {
    let hub = tempfile::tempdir()?;
    cache(hub.path())?;
    fs::write(repo(hub.path()).join("refs/main"), format!("{COMMIT}\n"))?;
    let source = Source::hub(hub.path(), &wanted("main"))?;
    let folder = &source.inventory.folders[0];
    assert_eq!(
        (folder.revision.as_str(), folder.snapshot.as_str()),
        ("main", COMMIT)
    );
    assert_eq!(folder.files[0].path, "nested/part-0");
    assert_eq!(folder.files[0].hash, digest_of(DATA));
    assert_eq!(folder.files[0].size, DATA.len() as u64);
    Ok(())
}

#[test]
fn hub_rejects_a_missing_or_malformed_ref() -> io::Result<()> {
    let hub = tempfile::tempdir()?;
    cache(hub.path())?;
    let missing = Source::hub(hub.path(), &wanted("main")).err().unwrap();
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    for bad in [
        "not-a-commit",
        "ABCDEFABCDEFABCDEFABCDEFABCDEFABCDEFABCD",
        &COMMIT[..39],
    ] {
        fs::write(repo(hub.path()).join("refs/main"), bad)?;
        assert!(
            message(Source::hub(hub.path(), &wanted("main"))).contains("invalid snapshot ref"),
            "{bad}"
        );
    }
    Ok(())
}

#[test]
fn hub_digests_a_regular_file_and_refuses_links_that_leave_the_blobs() -> io::Result<()> {
    let hub = tempfile::tempdir()?;
    cache(hub.path())?;
    let snap = repo(hub.path()).join("snapshots").join(COMMIT);
    fs::write(snap.join("config.json"), b"{}")?;
    let source = Source::hub(hub.path(), &wanted(COMMIT))?;
    let config = source.inventory.folders[0]
        .files
        .iter()
        .find(|f| f.path == "config.json")
        .unwrap();
    assert_eq!((config.hash.clone(), config.size), (digest_of(b"{}"), 2));
    fs::remove_file(snap.join("config.json"))?;

    let outside = hub.path().join("outside");
    fs::write(&outside, DATA)?;
    symlink(&outside, snap.join("escape"))?;
    assert!(
        message(Source::hub(hub.path(), &wanted(COMMIT))).contains("leaves the repository's blobs")
    );
    fs::remove_file(snap.join("escape"))?;

    let odd = repo(hub.path()).join("blobs/NotAHash");
    fs::write(&odd, DATA)?;
    symlink("../../blobs/NotAHash", snap.join("odd"))?;
    assert!(message(Source::hub(hub.path(), &wanted(COMMIT))).contains("invalid blob digest"));
    Ok(())
}

#[test]
fn install_hub_publishes_the_branch_ref_and_is_idempotent() -> io::Result<()> {
    let from = tempfile::tempdir()?;
    cache(from.path())?;
    fs::write(repo(from.path()).join("refs/main"), COMMIT)?;
    let source = Source::hub(from.path(), &wanted("main"))?;
    let to = tempfile::tempdir()?;
    source.install_hub(to.path())?;
    let root = repo(to.path());
    assert_eq!(fs::read_to_string(root.join("refs/main"))?, COMMIT);
    let link = root.join("snapshots").join(COMMIT).join("nested/part-0");
    assert_eq!(fs::read(&link)?, DATA);
    assert!(fs::symlink_metadata(&link)?.is_symlink());
    // A second install over the finished cache succeeds and leaves no staging directory.
    source.install_hub(to.path())?;
    let names: Vec<_> = fs::read_dir(root.join("snapshots"))?
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, [COMMIT]);
    Ok(())
}

#[test]
fn install_hub_refuses_a_conflicting_blob_and_leaves_no_snapshot() -> io::Result<()> {
    let from = tempfile::tempdir()?;
    cache(from.path())?;
    let source = Source::hub(from.path(), &wanted(COMMIT))?;
    let to = tempfile::tempdir()?;
    fs::create_dir_all(repo(to.path()).join("blobs"))?;
    fs::write(
        repo(to.path()).join("blobs").join(digest_of(DATA)),
        b"short",
    )?;
    assert!(message(source.install_hub(to.path())).contains("existing cache blob differs"));
    let snapshots = repo(to.path()).join("snapshots");
    assert_eq!(
        fs::read_dir(&snapshots)?.count(),
        0,
        "staging is removed on failure"
    );
    // Same size but other content fails the digest check.
    fs::write(
        repo(to.path()).join("blobs").join(digest_of(DATA)),
        b"payloaX",
    )?;
    assert!(source.install_hub(to.path()).is_err());
    assert_eq!(fs::read_dir(&snapshots)?.count(), 0);
    Ok(())
}

#[test]
fn install_hub_refuses_to_replace_a_differing_file_in_an_existing_snapshot() -> io::Result<()> {
    let from = tempfile::tempdir()?;
    cache(from.path())?;
    let source = Source::hub(from.path(), &wanted(COMMIT))?;
    let to = tempfile::tempdir()?;
    let nested = repo(to.path())
        .join("snapshots")
        .join(COMMIT)
        .join("nested");
    fs::create_dir_all(&nested)?;
    fs::write(nested.join("part-0"), b"other")?;
    assert!(message(source.install_hub(to.path())).contains("existing snapshot differs"));
    assert_eq!(fs::read(nested.join("part-0"))?, b"other", "never replaced");
    // A regular file with the right bytes is accepted as already present.
    fs::write(nested.join("part-0"), DATA)?;
    source.install_hub(to.path())?;
    // A snapshot path that is a file, not a directory, is refused.
    let other = tempfile::tempdir()?;
    fs::create_dir_all(repo(other.path()).join("snapshots"))?;
    fs::write(repo(other.path()).join("snapshots").join(COMMIT), b"x")?;
    assert!(message(source.install_hub(other.path())).contains("invalid snapshot directory"));
    Ok(())
}
