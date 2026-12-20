//! Error paths of the resumable transfer: sender protocol checks, receiver
//! cleanup, lock contention, space and commit checks, archive contents.
use super::*;
use std::io::Cursor;

const DATA: &[u8] = b"payload";

fn wanted() -> Vec<(String, String)> {
    vec![("org/weights".to_owned(), "revision".to_owned())]
}

fn hash() -> String {
    format!("{:x}", Sha256::digest(DATA))
}

/// A sender-side source with one 7-byte file adopted from a flat store.
fn source(store: &Path) -> io::Result<Source> {
    let dir = store.join("weights");
    fs::create_dir(&dir)?;
    fs::write(dir.join("part-0"), DATA)?;
    fs::write(
        dir.join(RECORD),
        format!(
            "org/weights\trevision\npart-0\t{}\t{}\n",
            hash(),
            DATA.len()
        ),
    )?;
    Source::adopted(store, &wanted())
}

fn header(source: &Source) -> io::Result<Vec<u8>> {
    Ok([serde_json::to_vec(&source.inventory)?, vec![b'\n']].concat())
}

fn kind(result: io::Result<impl Sized>) -> String {
    result.err().map(|e| e.to_string()).unwrap_or_default()
}

#[test]
fn send_rejects_a_peer_without_hello_an_unknown_blob_and_a_repeated_blob() -> io::Result<()> {
    let store = tempfile::tempdir()?;
    let source = source(store.path())?;
    let mut out = Vec::new();
    let err = kind(source.send(&mut Cursor::new(b"HELLO-OTHER\n".to_vec()), &mut out));
    assert!(err.contains("does not support resumable"), "{err}");
    assert!(out.is_empty(), "nothing is written to an unsupported peer");

    let ask = |list: String| {
        let input = format!("{HELLO}\n{list}\n").into_bytes();
        let mut out = Vec::new();
        let result = source.send(&mut Cursor::new(input), &mut out);
        (kind(result), out)
    };
    let (err, _) = ask(serde_json::to_string(&[&"0".repeat(64)])?);
    assert!(err.contains("unknown blob"), "{err}");
    let (err, out) = ask(serde_json::to_string(&[hash(), hash()])?);
    assert!(err.contains("twice"), "{err}");
    assert!(
        out.ends_with(DATA) && !out.ends_with(b"COMMIT\n"),
        "first copy streams, but the transfer is never committed"
    );
    let (err, out) = ask("[]".to_owned());
    assert_eq!(err, "");
    assert!(out.ends_with(b"COMMIT\n"));
    Ok(())
}

#[test]
fn verify_fails_when_a_source_blob_changes_or_shrinks() -> io::Result<()> {
    let store = tempfile::tempdir()?;
    let source = source(store.path())?;
    source.verify()?;
    let path = store.path().join("weights/part-0");
    fs::write(&path, b"payloaX")?;
    assert!(kind(source.verify()).contains("checksum mismatch"));
    fs::write(&path, b"pay")?;
    let err = source.verify().unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    Ok(())
}

#[test]
fn receive_rejects_a_second_transfer_on_the_same_checkpoint() -> io::Result<()> {
    let cache = tempfile::tempdir()?;
    let store = tempfile::tempdir()?;
    let source = source(store.path())?;
    let first = receive(
        &mut Cursor::new([header(&source)?, DATA.to_vec(), b"COMMIT\n".to_vec()].concat()),
        &mut Vec::new(),
        cache.path(),
        &wanted(),
        0,
        0,
    )?;
    let err = kind(receive(
        &mut Cursor::new(header(&source)?),
        &mut Vec::new(),
        cache.path(),
        &wanted(),
        0,
        0,
    ));
    assert!(err.contains("another transfer holds"), "{err}");
    drop(first);
    receive(
        &mut Cursor::new([header(&source)?, b"COMMIT\n".to_vec()].concat()),
        &mut Vec::new(),
        cache.path(),
        &wanted(),
        0,
        0,
    )?;
    Ok(())
}

#[test]
fn receive_clears_stale_files_and_replaces_a_corrupt_cached_blob() -> io::Result<()> {
    let cache = tempfile::tempdir()?;
    let store = tempfile::tempdir()?;
    let source = source(store.path())?;
    let stale = "a".repeat(64);
    fs::write(cache.path().join(&stale), b"old")?;
    fs::write(cache.path().join("incoming.part"), b"half")?;
    fs::write(cache.path().join("notes.txt"), b"keep")?;
    fs::write(cache.path().join(hash()), b"payloaX")?; // right size, wrong digest
    let mut reply = Vec::new();
    let input = [header(&source)?, DATA.to_vec(), b"COMMIT\n".to_vec()].concat();
    let received = receive(
        &mut Cursor::new(input),
        &mut reply,
        cache.path(),
        &wanted(),
        0,
        0,
    )?;
    assert!(!cache.path().join(&stale).exists());
    assert!(!cache.path().join("incoming.part").exists());
    assert_eq!(fs::read(cache.path().join("notes.txt"))?, b"keep");
    assert_eq!(fs::read(cache.path().join(hash()))?, DATA);
    assert_eq!(received.counts.received_files, 1);
    assert_eq!(received.counts.reused_files, 0);
    assert_eq!(received.counts.received_bytes, DATA.len() as u64);
    // adoption confirmed: staging bytes are released
    received.adopted()?;
    assert!(!cache.path().join(hash()).exists());
    Ok(())
}

#[test]
fn receive_refuses_without_space_on_overflow_and_without_commit() -> io::Result<()> {
    let store = tempfile::tempdir()?;
    let source = source(store.path())?;
    let run = |input: Vec<u8>, reserve: u64, copies: u64| {
        let cache = tempfile::tempdir().unwrap();
        let mut out = Vec::new();
        let result = receive(
            &mut Cursor::new(input),
            &mut out,
            cache.path(),
            &wanted(),
            reserve,
            copies,
        );
        (kind(result), out)
    };
    let (err, out) = run(header(&source)?, u64::MAX / 2, 0);
    assert!(err.contains("insufficient space"), "{err}");
    assert_eq!(out, format!("{HELLO}\n").into_bytes(), "no request is sent");
    let (err, _) = run(header(&source)?, u64::MAX, 1);
    assert!(err.contains("exceeds the disk limit"), "{err}");
    let (err, _) = run(header(&source)?, 1, u64::MAX);
    assert!(err.contains("exceeds the disk limit"), "{err}");
    let ok = [header(&source)?, DATA.to_vec()].concat();
    let (err, _) = run([ok.clone(), b"NOPE\n".to_vec()].concat(), 0, 0);
    assert!(err.contains("did not commit"), "{err}");
    let (err, _) = run(ok, 0, 0);
    assert!(err.contains("incomplete or oversized"), "{err}");
    Ok(())
}

#[test]
fn receive_keeps_a_valid_cached_blob_and_requests_nothing() -> io::Result<()> {
    let cache = tempfile::tempdir()?;
    let store = tempfile::tempdir()?;
    let source = source(store.path())?;
    fs::write(cache.path().join(hash()), DATA)?;
    let mut reply = Vec::new();
    let input = [header(&source)?, b"COMMIT\n".to_vec()].concat();
    let received = receive(
        &mut Cursor::new(input),
        &mut reply,
        cache.path(),
        &wanted(),
        0,
        0,
    )?;
    assert_eq!(reply, format!("{HELLO}\n[]\n").into_bytes());
    assert_eq!(received.counts.reused_files, 1);
    assert_eq!(received.counts.reused_bytes, DATA.len() as u64);
    assert_eq!(received.counts.received_files, 0);
    Ok(())
}

#[test]
fn archives_hold_blob_link_and_for_adoption_only_the_origin_record() -> io::Result<()> {
    let store = tempfile::tempdir()?;
    let dir = store.path().join("weights");
    fs::create_dir(&dir)?;
    fs::write(dir.join("part-0"), DATA)?;
    let commit = "1234567890123456789012345678901234567890";
    let origin = format!("org/weights\trevision\t{commit}\n");
    fs::write(dir.join(ORIGIN), &origin)?;
    fs::write(
        dir.join(RECORD),
        format!(
            "org/weights\trevision\npart-0\t{}\t{}\n{ORIGIN}\t{:x}\t{}\n",
            hash(),
            DATA.len(),
            Sha256::digest(origin.as_bytes()),
            origin.len()
        ),
    )?;
    let source = Source::adopted(store.path(), &wanted())?;
    let names = |adoption: bool| -> io::Result<Vec<(String, Vec<u8>)>> {
        let mut bytes = Vec::new();
        if adoption {
            source.adoption_archive(&mut bytes)?;
        } else {
            source.archive(&mut bytes)?;
        }
        let mut out = Vec::new();
        for entry in tar::Archive::new(Cursor::new(bytes)).entries()? {
            let mut entry = entry?;
            let mut body = Vec::new();
            entry.read_to_end(&mut body)?;
            let name = entry.path()?.to_string_lossy().into_owned();
            let name = match entry.link_name()? {
                Some(link) => format!("{name} -> {}", link.to_string_lossy()),
                None => name,
            };
            out.push((name, body));
        }
        Ok(out)
    };
    let plain = names(false)?;
    let adoption = names(true)?;
    let snap = format!("models--org--weights/snapshots/{commit}");
    assert!(
        plain
            .iter()
            .any(|(n, b)| *n == format!("models--org--weights/blobs/{}", hash()) && b == DATA)
    );
    assert!(
        plain
            .iter()
            .any(|(n, _)| *n == format!("{snap}/part-0 -> ../../blobs/{}", hash()))
    );
    assert!(
        plain
            .iter()
            .any(|(n, b)| n == "models--org--weights/refs/revision" && b == commit.as_bytes())
    );
    assert!(
        !plain
            .iter()
            .any(|(n, _)| n.ends_with(ORIGIN) && !n.contains("->"))
    );
    assert_eq!(adoption.len(), plain.len() + 1);
    assert!(
        adoption
            .iter()
            .any(|(n, b)| *n == format!("{snap}/{ORIGIN}") && b == origin.as_bytes())
    );
    Ok(())
}
