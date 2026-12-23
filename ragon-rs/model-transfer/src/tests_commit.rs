//! Receiver failure paths that leave the checkpoint resumable: a missing
//! commit, a corrupt stream, a linked checkpoint, a bad request list.
use super::*;
use std::io::Cursor;

const DATA: &[u8] = b"payload";

fn wanted() -> Vec<(String, String)> {
    vec![("org/weights".to_owned(), "revision".to_owned())]
}

fn hash() -> String {
    format!("{:x}", Sha256::digest(DATA))
}

fn source(store: &Path) -> io::Result<Source> {
    let dir = store.join("weights");
    fs::create_dir(&dir)?;
    fs::write(dir.join("part-0"), DATA)?;
    fs::write(
        dir.join(RECORD),
        format!("org/weights\trevision\npart-0\t{}\t{}\n", hash(), DATA.len()),
    )?;
    Source::adopted(store, &wanted())
}

fn header(source: &Source) -> io::Result<Vec<u8>> {
    Ok([serde_json::to_vec(&source.inventory)?, vec![b'\n']].concat())
}

fn run(input: Vec<u8>, checkpoint: &Path) -> io::Result<Received> {
    receive(&mut Cursor::new(input), &mut Vec::new(), checkpoint, &wanted(), 0, 0)
}

#[test]
fn receive_without_a_commit_fails_but_keeps_the_verified_blob_for_a_retry() -> io::Result<()> {
    let cache = tempfile::tempdir()?;
    let store = tempfile::tempdir()?;
    let source = source(store.path())?;
    for tail in [&b""[..], b"COMMIX\n", b"NOPE\n"] {
        let input = [header(&source)?, DATA.to_vec(), tail.to_vec()].concat();
        assert!(run(input, cache.path()).is_err(), "tail {tail:?} accepted");
        assert!(cache.path().join(hash()).is_file());
        assert!(!cache.path().join("incoming.part").exists());
    }
    // The blob survived, so a retry asks for nothing and commits.
    let retry = run([header(&source)?, b"COMMIT\n".to_vec()].concat(), cache.path())?;
    assert_eq!((retry.counts.received_files, retry.counts.reused_files), (0, 1));
    Ok(())
}

#[test]
fn receive_drops_a_corrupt_blob_and_the_partial_file() -> io::Result<()> {
    let cache = tempfile::tempdir()?;
    let store = tempfile::tempdir()?;
    let source = source(store.path())?;
    let input = [header(&source)?, b"PAYLOAD".to_vec(), b"COMMIT\n".to_vec()].concat();
    assert!(run(input, cache.path()).is_err());
    assert!(!cache.path().join(hash()).exists());
    assert!(!cache.path().join("incoming.part").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn receive_refuses_a_symlinked_checkpoint_and_a_symlinked_cached_blob() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = tempfile::tempdir()?;
    let source = source(store.path())?;
    let real = root.path().join("real");
    fs::create_dir(&real)?;
    let linked = root.path().join("linked");
    std::os::unix::fs::symlink(&real, &linked)?;
    let err = run(header(&source)?, &linked).err().map(|e| e.to_string());
    assert!(err.as_deref().is_some_and(|e| e.contains("link")), "{err:?}");
    assert!(!real.join("transfer.lock").exists());

    let target = root.path().join("outside");
    fs::write(&target, DATA)?;
    std::os::unix::fs::symlink(&target, real.join(hash()))?;
    let err = run([header(&source)?, b"COMMIT\n".to_vec()].concat(), &real)
        .err()
        .map(|e| e.to_string());
    assert!(err.as_deref().is_some_and(|e| e.contains("link")), "{err:?}");
    assert_eq!(fs::read(&target)?, DATA);
    Ok(())
}

#[test]
fn send_rejects_a_malformed_request_list_and_a_wrong_hello() -> io::Result<()> {
    let store = tempfile::tempdir()?;
    let source = source(store.path())?;
    let hello = format!("{HELLO}\n");
    for request in ["not json\n", "{\"a\":1}\n", ""] {
        let mut out = Vec::new();
        let input = format!("{hello}{request}");
        let result = source.send(&mut Cursor::new(input.into_bytes()), &mut out);
        assert!(result.is_err(), "request {request:?} accepted");
        assert!(!out.ends_with(b"COMMIT\n"));
    }
    let mut out = Vec::new();
    assert!(source.send(&mut Cursor::new(b"HELLO other\n".to_vec()), &mut out).is_err());
    assert!(out.is_empty());
    Ok(())
}
