//! `Source::adopted`: the refusals for a store whose records or files do not match the registry.
use super::*;

const DATA: &[u8] = b"payload";

fn wanted() -> Vec<(String, String)> {
    vec![("org/weights".to_owned(), "revision".to_owned())]
}

fn hash() -> String {
    format!("{:x}", Sha256::digest(DATA))
}

fn sha1_hex(data: &[u8]) -> String {
    use sha1::Digest as _;
    format!("{:x}", sha1::Sha1::digest(data))
}

/// A flat store with one folder holding `part-0` and the given record text.
fn store_with(record: &str) -> io::Result<tempfile::TempDir> {
    let store = tempfile::tempdir()?;
    let dir = store.path().join("weights");
    fs::create_dir(&dir)?;
    fs::write(dir.join("part-0"), DATA)?;
    fs::write(dir.join(RECORD), record)?;
    Ok(store)
}

fn good_record() -> String {
    format!("org/weights\trevision\npart-0\t{}\t{}\n", hash(), DATA.len())
}

fn refusal(store: &Path) -> String {
    Source::adopted(store, &wanted())
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default()
}

#[test]
fn adopted_accepts_a_matching_record_and_exposes_the_blob() -> io::Result<()> {
    let store = store_with(&good_record())?;
    let source = Source::adopted(store.path(), &wanted())?;
    let folder = &source.inventory.folders[0];
    assert_eq!(folder.snapshot, "revision");
    assert_eq!(folder.files.len(), 1);
    assert!(source.blobs.contains_key(&hash()));
    Ok(())
}

#[test]
fn adopted_refuses_a_record_for_another_origin_or_revision() -> io::Result<()> {
    for first in ["org/other\trevision", "org/weights\tother", "org/weights"] {
        let store = store_with(&format!("{first}\npart-0\t{}\t7\n", hash()))?;
        assert!(
            refusal(store.path()).contains("differs from the registry"),
            "{first}"
        );
    }
    Ok(())
}

#[test]
fn adopted_refuses_malformed_file_lines_and_sizes() -> io::Result<()> {
    let head = "org/weights\trevision\n";
    let cases = [
        (format!("{head}part-0\t{}\n", hash()), "invalid adopted file record"),
        (
            format!("{head}part-0\t{}\t7\textra\n", hash()),
            "invalid adopted file record",
        ),
        (format!("{head}part-0\t{}\tseven\n", hash()), "invalid recorded size"),
        (format!("{head}part-0\t{}\t8\n", hash()), "differs from its record"),
        (format!("{head}../part-0\t{}\t7\n", hash()), "invalid adopted path"),
        (format!("{head}part-0\tnothex\t7\n"), "invalid or duplicate model file"),
        (head.to_owned(), "unexpected repository or snapshot"),
    ];
    for (record, want) in cases {
        let store = store_with(&record)?;
        let got = refusal(store.path());
        assert!(got.contains(want), "{record:?}: got {got:?}");
    }
    Ok(())
}

#[test]
fn adopted_refuses_a_recorded_file_that_is_missing() -> io::Result<()> {
    let store = store_with(&format!("org/weights\trevision\nmissing\t{}\t7\n", hash()))?;
    let error = Source::adopted(store.path(), &wanted()).err().map(|e| e.kind());
    assert_eq!(error, Some(io::ErrorKind::NotFound));
    Ok(())
}

#[test]
fn adopted_refuses_an_oversized_or_non_file_record() -> io::Result<()> {
    let store = store_with(&good_record())?;
    let record = store.path().join("weights").join(RECORD);
    fs::write(&record, vec![b'x'; LIMIT as usize + 1])?;
    assert!(refusal(store.path()).contains("invalid adopted model record"));
    fs::remove_file(&record)?;
    fs::create_dir(&record)?;
    assert!(refusal(store.path()).contains("invalid adopted model record"));
    Ok(())
}

#[cfg(unix)]
#[test]
fn adopted_refuses_links_in_the_store() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    let store = store_with(&good_record())?;
    let file = store.path().join("weights").join("part-0");
    fs::rename(&file, store.path().join("real"))?;
    symlink(store.path().join("real"), &file)?;
    assert!(refusal(store.path()).contains("link in adopted model"));

    let store = store_with(&good_record())?;
    let moved = store.path().join("elsewhere");
    fs::rename(store.path().join("weights"), &moved)?;
    symlink(&moved, store.path().join("weights"))?;
    assert!(refusal(store.path()).contains("link in adopted model"));

    let store = store_with(&good_record())?;
    let link = store.path().join("store-link");
    symlink(store.path(), &link)?;
    assert!(Source::adopted(&link, &wanted()).is_err());
    Ok(())
}

#[test]
fn adopted_origin_record_resolves_the_snapshot_and_rejects_bad_ones() -> io::Result<()> {
    let commit = sha1_hex(b"commit");
    let origin_line = |text: &str| -> io::Result<tempfile::TempDir> {
        let store = store_with("")?;
        let dir = store.path().join("weights");
        fs::write(dir.join(ORIGIN), text)?;
        fs::write(
            dir.join(RECORD),
            format!(
                "org/weights\trevision\npart-0\t{}\t7\n{ORIGIN}\t{}\t{}\n",
                hash(),
                format!("{:x}", Sha256::digest(text.as_bytes())),
                text.len()
            ),
        )?;
        Ok(store)
    };
    let store = origin_line(&format!("org/weights\trevision\t{commit}\n"))?;
    let source = Source::adopted(store.path(), &wanted())?;
    assert_eq!(source.inventory.folders[0].snapshot, commit);
    assert_eq!(source.inventory.folders[0].files.len(), 1, "origin is not a model file");

    for (text, want) in [
        (format!("org/other\trevision\t{commit}\n"), "different snapshot"),
        (format!("org/weights\tother\t{commit}\n"), "different snapshot"),
        ("org/weights\trevision\tshort\n".to_owned(), "invalid origin commit"),
        ("org/weights\trevision\n".to_owned(), "invalid origin commit"),
        (format!("org/weights\trevision\t{commit}\textra\n"), "invalid origin fields"),
    ] {
        let store = origin_line(&text)?;
        let got = refusal(store.path());
        assert!(got.contains(want), "{text:?}: got {got:?}");
    }
    Ok(())
}

#[test]
fn adopted_refuses_an_origin_whose_bytes_differ_from_the_recorded_hash() -> io::Result<()> {
    // Only the commit differs, so no other check can refuse this store.
    let text = format!("org/weights\trevision\t{}\n", sha1_hex(b"commit"));
    let other = format!("org/weights\trevision\t{}\n", sha1_hex(b"other"));
    let store = store_with(&format!(
        "{}{ORIGIN}\t{:x}\t{}\n",
        good_record(),
        Sha256::digest(text.as_bytes()),
        text.len()
    ))?;
    fs::write(store.path().join("weights").join(ORIGIN), other)?;
    assert_eq!(refusal(store.path()), "model blob checksum mismatch");
    Ok(())
}

#[test]
fn adopted_refuses_an_invalid_registry_repository() -> io::Result<()> {
    // The record names the same repository, so only the name itself is wrong.
    for repo in ["noslash", "a/b/weights", "/weights", "org name:/weights"] {
        let store = store_with(&format!("{repo}\trevision\npart-0\t{}\t7\n", hash()))?;
        let got = Source::adopted(store.path(), &[(repo.to_owned(), "revision".to_owned())])
            .err()
            .map(|e| e.to_string());
        assert_eq!(got.as_deref(), Some("invalid registry repository"), "{repo}");
    }
    Ok(())
}
