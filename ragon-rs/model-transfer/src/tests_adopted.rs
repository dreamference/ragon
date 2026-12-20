//! Source construction from a flat adopted store and from a hub cache: the
//! refusals for a store whose records or files do not match the registry.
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
        (format!("{head}missing\t{}\t7\n", hash()), "No such file"),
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
    let commit = sha1_hex(b"commit");
    let text = format!("org/weights\trevision\t{commit}\n");
    let store = store_with("")?;
    let dir = store.path().join("weights");
    fs::write(dir.join(ORIGIN), text.replace("revision", "revisioX"))?;
    fs::write(
        dir.join(RECORD),
        format!(
            "org/weights\trevision\n{ORIGIN}\t{}\t{}\n",
            format!("{:x}", Sha256::digest(text.as_bytes())),
            text.len()
        ),
    )?;
    assert!(Source::adopted(store.path(), &wanted()).is_err());
    Ok(())
}

#[test]
fn adopted_refuses_an_invalid_registry_repository() -> io::Result<()> {
    let store = store_with(&good_record())?;
    for repo in ["noslash", "a/b/c", "/weights", "org/", "org/CON"] {
        let err = Source::adopted(store.path(), &[(repo.to_owned(), "revision".to_owned())])
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(!err.is_empty(), "{repo} accepted");
    }
    Ok(())
}

/// A hub cache with one snapshot dir `name` holding `a.bin` backed by a blob.
#[cfg(unix)]
fn hub_with(name: &str) -> io::Result<tempfile::TempDir> {
    let hub = tempfile::tempdir()?;
    let root = hub.path().join("models--org--weights");
    fs::create_dir_all(root.join("blobs"))?;
    fs::create_dir_all(root.join("snapshots").join(name))?;
    fs::create_dir_all(root.join("refs"))?;
    fs::write(root.join("blobs").join(hash()), DATA)?;
    std::os::unix::fs::symlink(
        format!("../../blobs/{}", hash()),
        root.join("snapshots").join(name).join("a.bin"),
    )?;
    Ok(hub)
}

#[cfg(unix)]
#[test]
fn hub_reads_a_snapshot_by_revision_and_by_ref() -> io::Result<()> {
    let commit = sha1_hex(b"commit");
    let hub = hub_with(&commit)?;
    let root = hub.path().join("models--org--weights");
    fs::write(root.join("refs").join("main"), format!("{commit}\n"))?;
    let by_ref = Source::hub(hub.path(), &[("org/weights".into(), "main".into())])?;
    let folder = &by_ref.inventory.folders[0];
    assert_eq!((folder.revision.as_str(), folder.snapshot.as_str()), ("main", commit.as_str()));
    assert_eq!(folder.files[0].path, "a.bin");
    assert_eq!(folder.files[0].hash, hash());

    let by_sha = Source::hub(hub.path(), &[("org/weights".into(), commit.clone())])?;
    assert_eq!(by_sha.inventory.folders[0].snapshot, commit);
    Ok(())
}

#[cfg(unix)]
#[test]
fn hub_refuses_a_bad_ref_a_missing_ref_and_a_link_leaving_the_blobs() -> io::Result<()> {
    let commit = sha1_hex(b"commit");
    let want = [("org/weights".to_owned(), "main".to_owned())];
    let hub = hub_with(&commit)?;
    let root = hub.path().join("models--org--weights");
    assert!(Source::hub(hub.path(), &want).is_err(), "missing ref");
    fs::write(root.join("refs").join("main"), "not-a-commit\n")?;
    let err = Source::hub(hub.path(), &want).err().map(|e| e.to_string());
    assert_eq!(err.as_deref(), Some("invalid snapshot ref"));

    fs::write(root.join("refs").join("main"), format!("{commit}\n"))?;
    let link = root.join("snapshots").join(&commit).join("a.bin");
    fs::remove_file(&link)?;
    fs::write(hub.path().join("outside"), DATA)?;
    std::os::unix::fs::symlink(hub.path().join("outside"), &link)?;
    let err = Source::hub(hub.path(), &want).err().map(|e| e.to_string());
    assert_eq!(err.as_deref(), Some("snapshot link leaves the repository's blobs"));

    fs::remove_file(&link)?;
    fs::write(root.join("blobs").join("notahash"), DATA)?;
    std::os::unix::fs::symlink("../../blobs/notahash", &link)?;
    let err = Source::hub(hub.path(), &want).err().map(|e| e.to_string());
    assert_eq!(err.as_deref(), Some("invalid blob digest"));
    Ok(())
}

#[cfg(unix)]
#[test]
fn hub_hashes_a_regular_file_in_a_snapshot_without_a_blob_link() -> io::Result<()> {
    let hub = hub_with("revision")?;
    let dir = hub.path().join("models--org--weights/snapshots/revision");
    fs::remove_file(dir.join("a.bin"))?;
    fs::create_dir(dir.join("sub"))?;
    fs::write(dir.join("sub").join("b.bin"), DATA)?;
    let source = Source::hub(hub.path(), &wanted())?;
    let files = &source.inventory.folders[0].files;
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "sub/b.bin");
    assert_eq!(files[0].hash, hash());
    assert_eq!(files[0].size, 7);
    Ok(())
}
