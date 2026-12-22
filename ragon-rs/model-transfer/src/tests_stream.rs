//! Stream-level error paths: corrupt payload mid-transfer, malformed headers
//! and requests, an inventory that differs from the wanted models.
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

fn err_of<T>(result: io::Result<T>) -> String {
    match result {
        Ok(_) => String::new(),
        Err(e) => e.to_string(),
    }
}

#[test]
fn receive_drops_a_corrupt_payload_and_leaves_no_partial_or_blob() -> io::Result<()> {
    let cache = tempfile::tempdir()?;
    let store = tempfile::tempdir()?;
    let source = source(store.path())?;
    let input = [header(&source)?, b"payloaX".to_vec(), b"COMMIT\n".to_vec()].concat();
    let result = receive(&mut Cursor::new(input), &mut Vec::new(), cache.path(), &wanted(), 0, 0);
    assert!(result.is_err(), "wrong bytes of the right size must be refused");
    assert!(!cache.path().join("incoming.part").exists());
    assert!(!cache.path().join(hash()).exists());
    // the lock is released with the failed attempt: a retry succeeds
    let retry = [header(&source)?, DATA.to_vec(), b"COMMIT\n".to_vec()].concat();
    let ok = receive(&mut Cursor::new(retry), &mut Vec::new(), cache.path(), &wanted(), 0, 0)?;
    assert_eq!(ok.counts.received_files, 1);
    assert_eq!(fs::read(cache.path().join(hash()))?, DATA);
    Ok(())
}

#[test]
fn receive_rejects_a_malformed_or_foreign_inventory_before_requesting() -> io::Result<()> {
    let cache = tempfile::tempdir()?;
    let store = tempfile::tempdir()?;
    let source = source(store.path())?;
    let mut out = Vec::new();
    let r = receive(&mut Cursor::new(b"not json\n".to_vec()), &mut out, cache.path(), &wanted(), 0, 0);
    assert!(r.is_err());
    let other = vec![("org/other".to_owned(), "revision".to_owned())];
    let r = receive(&mut Cursor::new(header(&source)?), &mut out, cache.path(), &other, 0, 0);
    assert!(r.is_err(), "inventory for another model must be refused");
    assert_eq!(
        out,
        format!("{HELLO}\n{HELLO}\n").into_bytes(),
        "only the hello is written; no blob request"
    );
    Ok(())
}

#[test]
fn send_rejects_a_wrong_hello_and_a_malformed_or_unterminated_request() -> io::Result<()> {
    let store = tempfile::tempdir()?;
    let source = source(store.path())?;
    let mut out = Vec::new();
    let e = err_of(source.send(&mut Cursor::new(b"HELLO other\n".to_vec()), &mut out));
    assert!(e.contains("does not support"), "{e}");
    assert!(out.is_empty(), "nothing is sent to an unsupported peer");
    let hello = format!("{HELLO}\n").into_bytes();
    let bad = [hello.clone(), b"{\"x\":1}\n".to_vec()].concat();
    assert!(source.send(&mut Cursor::new(bad), &mut Vec::new()).is_err());
    let cut = [hello, b"[]".to_vec()].concat();
    let e = err_of(source.send(&mut Cursor::new(cut), &mut Vec::new()));
    assert!(e.contains("incomplete"), "{e}");
    Ok(())
}
