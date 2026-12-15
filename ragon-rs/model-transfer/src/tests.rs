use super::*;
use std::io::Cursor;

#[test]
fn retry_keeps_only_verified_files_and_rebuilds_an_adopted_snapshot() -> io::Result<()> {
    let store = tempfile::tempdir()?;
    let dir = store.path().join("weights");
    fs::create_dir(&dir)?;
    let wanted = vec![("org/weights".to_owned(), "revision".to_owned())];
    let mut blobs = [
        (
            format!("{:x}", sha1::Sha1::digest(b"blob 3\0one")),
            b"one".as_slice(),
        ),
        (
            format!("{:x}", Sha256::digest(b"second")),
            b"second".as_slice(),
        ),
    ];
    blobs.sort_by_key(|(hash, _)| hash.clone());
    let mut record = String::from("org/weights\trevision\n");
    for (n, (hash, data)) in blobs.iter().enumerate() {
        let path = format!("part-{n}");
        fs::write(dir.join(&path), data)?;
        record += &format!("{path}\t{hash}\t{}\n", data.len());
    }
    fs::write(dir.join(RECORD), &record)?;
    assert_eq!(
        Source::adopted(store.path(), &wanted)?.inventory.folders[0].snapshot,
        "revision"
    );
    let commit = "1234567890123456789012345678901234567890";
    let origin = format!("org/weights\trevision\t{commit}\n");
    fs::write(dir.join(ORIGIN), &origin)?;
    record += &format!(
        "{ORIGIN}\t{:x}\t{}\n",
        Sha256::digest(origin.as_bytes()),
        origin.len()
    );
    fs::write(dir.join(RECORD), record)?;
    let source = Source::adopted(store.path(), &wanted)?;
    let header = [serde_json::to_vec(&source.inventory)?, vec![b'\n']].concat();
    let cache = tempfile::tempdir()?;
    let transfer = |input: Vec<u8>, out: &mut Vec<u8>| {
        receive(&mut Cursor::new(input), out, cache.path(), &wanted, 0, 0)
    };
    let truncated = [header.as_slice(), blobs[0].1, &blobs[1].1[..1]].concat();
    assert!(transfer(truncated, &mut Vec::new()).is_err());
    assert_eq!(fs::read(cache.path().join(&blobs[0].0))?, blobs[0].1);
    assert!(!cache.path().join(&blobs[1].0).exists());
    let retry = [header.as_slice(), blobs[1].1, b"COMMIT\n"].concat();
    let mut reply = Vec::new();
    let received = transfer(retry.clone(), &mut reply)?;
    let expected = format!("{HELLO}\n{}\n", serde_json::to_string(&[&blobs[1].0])?);
    assert_eq!(reply, expected.as_bytes());
    let mut sent = Vec::new();
    source.send(&mut Cursor::new(reply), &mut sent)?;
    assert_eq!(sent, retry);
    assert!(
        transfer(sent, &mut Vec::new()).is_err(),
        "another receiver cannot own this checkpoint"
    );
    let mut archive = Vec::new();
    received.source.archive(&mut archive)?;
    assert_eq!(
        tar::Archive::new(Cursor::new(archive)).entries()?.count(),
        5
    );
    #[cfg(unix)]
    {
        let hub = tempfile::tempdir()?;
        received.source.install_hub(hub.path())?;
        let source = Source::hub(hub.path(), &wanted)?;
        assert_eq!(source.blobs.len(), 2);
        assert_eq!(source.inventory.folders[0].snapshot, commit);
    }
    drop(received);
    fs::write(cache.path().join(&blobs[0].0), vec![0; blobs[0].1.len()])?;
    let mut reply = Vec::new();
    let repaired = transfer(
        [header.as_slice(), blobs[0].1, b"COMMIT\n"].concat(),
        &mut reply,
    )?;
    assert_eq!(
        String::from_utf8(reply).unwrap().lines().nth(1).unwrap(),
        serde_json::to_string(&[&blobs[0].0])?
    );
    repaired.adopted()
}
