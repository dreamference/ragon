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

fn folder(repo: &str, revision: &str, snapshot: &str, files: &[(&str, &str, u64)]) -> Snapshot {
    Snapshot {
        repo: repo.to_owned(),
        revision: revision.to_owned(),
        snapshot: snapshot.to_owned(),
        files: files
            .iter()
            .map(|(path, hash, size)| Member {
                path: (*path).to_owned(),
                hash: (*hash).to_owned(),
                size: *size,
            })
            .collect(),
    }
}

fn wanted() -> Vec<(String, String)> {
    vec![("org/weights".to_owned(), "main".to_owned())]
}

fn one(files: &[(&str, &str, u64)]) -> Inventory {
    Inventory {
        folders: vec![folder("org/weights", "main", "main", files)],
    }
}

const H1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const H2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[test]
fn component_rejects_unsafe_and_windows_reserved_names() {
    for good in [
        "weights",
        "a b",
        "model.safetensors",
        "COM",
        "COMX",
        "LPT10",
        "x.NUL.y",
    ] {
        assert!(component(good), "{good}");
    }
    for bad in [
        "",
        ".",
        "..",
        "a.",
        "a ",
        "a/b",
        "a\\b",
        "c:",
        "a*",
        "a?",
        "a\"",
        "a<",
        "a>",
        "a|",
        "NUL",
        "nul.txt",
        "Con",
        "aux.tar.gz",
        "PRN",
        "COM1",
        "lpt9.bin",
        "CONOUT$",
        "CONIN$",
        "tab\there",
        "caf\u{e9}",
    ] {
        assert!(!component(bad), "{bad:?}");
    }
    assert!(component(&"a".repeat(200)));
    assert!(!component(&"a".repeat(201)));
}

#[test]
fn hash_name_accepts_only_lowercase_hex_of_sha1_or_sha256_length() {
    assert!(hash_name(H1));
    assert!(hash_name(&"0f".repeat(32)));
    assert!(!hash_name(&"a".repeat(39)));
    assert!(!hash_name(&"A".repeat(40)));
    assert!(!hash_name(&format!("{}g", "a".repeat(39))));
    assert!(!hash_name(""));
}

#[test]
fn validate_accepts_a_well_formed_inventory() {
    one(&[("config.json", H1, 3), ("sub/dir/w.bin", H2, 9)])
        .validate(&wanted())
        .unwrap();
}

#[test]
fn validate_rejects_a_wrong_set_of_folders() {
    assert!(one(&[("a", H1, 1)]).validate(&[]).is_err());
    assert!(Inventory { folders: vec![] }.validate(&[]).is_err());
    let other = vec![("org/other".to_owned(), "main".to_owned())];
    assert!(one(&[("a", H1, 1)]).validate(&other).is_err());
    let mut twice = wanted();
    twice.push(twice[0].clone());
    let dup = Inventory {
        folders: vec![
            folder("org/weights", "main", "main", &[("a", H1, 1)]),
            folder("org/weights", "main", "main", &[("a", H1, 1)]),
        ],
    };
    assert!(dup.validate(&twice).is_err());
    assert!(
        Inventory {
            folders: vec![folder("org/weights", "main", "main", &[])]
        }
        .validate(&wanted())
        .is_err()
    );
}

#[test]
fn validate_checks_repo_and_snapshot_shape() {
    let deep = vec![("a/b/c".to_owned(), "main".to_owned())];
    let inv = Inventory {
        folders: vec![folder("a/b/c", "main", "main", &[("a", H1, 1)])],
    };
    assert!(inv.validate(&deep).is_err());
    // A commit-hash revision must be its own snapshot; a named revision resolves to a hash.
    let pinned = vec![("org/weights".to_owned(), H1.to_owned())];
    let same = Inventory {
        folders: vec![folder("org/weights", H1, H1, &[("a", H2, 1)])],
    };
    same.validate(&pinned).unwrap();
    let moved = Inventory {
        folders: vec![folder("org/weights", H1, H2, &[("a", H2, 1)])],
    };
    assert!(moved.validate(&pinned).is_err());
    let resolved = Inventory {
        folders: vec![folder("org/weights", "main", H2, &[("a", H1, 1)])],
    };
    resolved.validate(&wanted()).unwrap();
    let junk = Inventory {
        folders: vec![folder("org/weights", "main", "dev", &[("a", H1, 1)])],
    };
    assert!(junk.validate(&wanted()).is_err());
}

#[test]
fn validate_rejects_bad_member_files() {
    let bad: [&[(&str, &str, u64)]; 7] = [
        &[("../x", H1, 1)],
        &[("a//b", H1, 1)],
        &[("a", "XYZ", 1)],
        &[("a", H1, 1), ("A", H2, 1)],
        &[("a", H1, 1), ("b", H1, 2)],
        &[("a", H1, 1), ("a/b", H2, 1)],
        &[(".ragon-model-origin.tsv", H1, 1)],
    ];
    for files in bad {
        assert!(one(files).validate(&wanted()).is_err(), "{files:?}");
    }
    assert!(one(&[(RECORD, H1, 1)]).validate(&wanted()).is_err());
    // The same blob under two names with one size is a legitimate dedupe.
    one(&[("a", H1, 4), ("b", H1, 4)])
        .validate(&wanted())
        .unwrap();
}

#[test]
fn validate_bounds_total_size_without_overflow() {
    one(&[("a", H1, MAX_BYTES)]).validate(&wanted()).unwrap();
    assert!(
        one(&[("a", H1, MAX_BYTES + 1)])
            .validate(&wanted())
            .is_err()
    );
    assert!(
        one(&[("a", H1, MAX_BYTES), ("b", H2, 1)])
            .validate(&wanted())
            .is_err()
    );
    assert!(
        one(&[("a", H1, u64::MAX), ("b", H2, u64::MAX)])
            .validate(&wanted())
            .is_err()
    );
}

#[test]
fn read_line_returns_a_header_and_rejects_short_or_oversized_ones() {
    let mut ok = Cursor::new(b"hello\nrest".to_vec());
    assert_eq!(read_line(&mut ok, 16).unwrap(), b"hello");
    assert_eq!(
        read_line(&mut ok, 16).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    let mut long = Cursor::new(b"0123456789\n".to_vec());
    assert!(read_line(&mut long, 5).is_err());
    assert!(read_line(&mut Cursor::new(Vec::new()), 5).is_err());
    // A header exactly at the limit, newline included, is accepted.
    assert_eq!(
        read_line(&mut Cursor::new(b"abcd\n".to_vec()), 5).unwrap(),
        b"abcd"
    );
}

#[test]
fn copy_verified_checks_both_hash_kinds_and_truncation() {
    let sha1 = format!("{:x}", sha1::Sha1::digest(b"blob 3\0one"));
    let sha256 = format!("{:x}", Sha256::digest(b"one"));
    for hash in [&sha1, &sha256] {
        let mut out = Vec::new();
        copy_verified(&b"one"[..], &mut out, hash, 3).unwrap();
        assert_eq!(out, b"one");
        let err = copy_verified(&b"two"[..], Vec::new(), hash, 3).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let err = copy_verified(&b"on"[..], Vec::new(), hash, 3).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }
    // Bytes after `size` are never consumed.
    let mut src = Cursor::new(b"onextra".to_vec());
    copy_verified(&mut src, Vec::new(), &sha256, 3).unwrap();
    assert_eq!(src.position(), 3);
}

#[cfg(unix)]
mod hub_cache {
    use super::*;

    const COMMIT: &str = "cccccccccccccccccccccccccccccccccccccccc";

    fn sha(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    /// A hub cache holding `org/weights` at `COMMIT`, with a `main` ref, one
    /// blob-linked file in a subfolder and one plain file.
    fn cache(hub: &Path) -> io::Result<String> {
        let root = hub.join("models--org--weights");
        let snap = root.join("snapshots").join(COMMIT);
        fs::create_dir_all(root.join("blobs"))?;
        fs::create_dir_all(root.join("refs"))?;
        fs::create_dir_all(snap.join("sub"))?;
        let blob = sha(b"linked");
        fs::write(root.join("blobs").join(&blob), b"linked")?;
        std::os::unix::fs::symlink(format!("../../../blobs/{blob}"), snap.join("sub/a.bin"))?;
        fs::write(snap.join("b.txt"), b"plain")?;
        fs::write(root.join("refs/main"), format!("{COMMIT}\n"))?;
        Ok(blob)
    }

    fn want() -> Vec<(String, String)> {
        vec![("org/weights".to_owned(), "main".to_owned())]
    }

    #[test]
    fn hub_resolves_a_ref_and_inventories_linked_and_plain_files() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let blob = cache(dir.path())?;
        let source = Source::hub(dir.path(), &want())?;
        let folder = &source.inventory.folders[0];
        assert_eq!(
            (folder.revision.as_str(), folder.snapshot.as_str()),
            ("main", COMMIT)
        );
        let files: Vec<_> = folder
            .files
            .iter()
            .map(|m| (m.path.as_str(), m.hash.clone(), m.size))
            .collect();
        assert_eq!(
            files,
            vec![("b.txt", sha(b"plain"), 5), ("sub/a.bin", blob, 6)]
        );
        // the revision differs from the snapshot: the ref name travels too
        assert_eq!(source.archive_bytes(), 5 + 6 + COMMIT.len() as u64);
        Ok(())
    }

    #[test]
    fn hub_rejects_a_bad_ref_and_a_link_that_leaves_the_blobs() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        cache(dir.path())?;
        let root = dir.path().join("models--org--weights");
        fs::write(root.join("refs/main"), "not-a-commit\n")?;
        let err = Source::hub(dir.path(), &want()).err().expect("bad ref");
        assert!(err.to_string().contains("invalid snapshot ref"), "{err}");

        fs::write(root.join("refs/main"), COMMIT)?;
        let snap = root.join("snapshots").join(COMMIT);
        fs::write(dir.path().join(sha(b"x")), b"x")?;
        std::os::unix::fs::symlink(dir.path().join(sha(b"x")), snap.join("evil"))?;
        let err = Source::hub(dir.path(), &want())
            .err()
            .expect("escaping link");
        assert!(err.to_string().contains("leaves the repository"), "{err}");
        Ok(())
    }

    #[test]
    fn install_hub_publishes_links_and_a_ref_and_is_idempotent() -> io::Result<()> {
        let from = tempfile::tempdir()?;
        let blob = cache(from.path())?;
        let source = Source::hub(from.path(), &want())?;
        let to = tempfile::tempdir()?;
        source.install_hub(to.path())?;
        source.install_hub(to.path())?; // a second install changes nothing
        let root = to.path().join("models--org--weights");
        assert_eq!(fs::read_to_string(root.join("refs/main"))?, COMMIT);
        let snap = root.join("snapshots").join(COMMIT);
        assert_eq!(
            fs::read_link(snap.join("sub/a.bin"))?,
            Path::new(&format!("../../../blobs/{blob}"))
        );
        assert_eq!(fs::read(snap.join("sub/a.bin"))?, b"linked");
        assert_eq!(fs::read(snap.join("b.txt"))?, b"plain");
        let leftovers = fs::read_dir(root.join("snapshots"))?.count();
        assert_eq!(leftovers, 1, "no staging directory remains");
        Ok(())
    }

    #[test]
    fn install_hub_refuses_a_conflicting_cached_blob_and_keeps_it() -> io::Result<()> {
        let from = tempfile::tempdir()?;
        let blob = cache(from.path())?;
        let source = Source::hub(from.path(), &want())?;
        let to = tempfile::tempdir()?;
        let blobs = to.path().join("models--org--weights/blobs");
        fs::create_dir_all(&blobs)?;
        fs::write(blobs.join(&blob), b"LINKED")?; // right size, wrong bytes
        assert!(source.install_hub(to.path()).is_err());
        assert_eq!(fs::read(blobs.join(&blob))?, b"LINKED");
        assert!(!to.path().join("models--org--weights/refs/main").exists());
        // a different size is caught before the bytes are read
        fs::write(blobs.join(&blob), b"short")?;
        let err = source.install_hub(to.path()).err().expect("size conflict");
        assert!(err.to_string().contains("differs"), "{err}");
        Ok(())
    }
}

#[test]
fn archive_and_adoption_bytes_count_shared_blobs_once_and_add_the_ref_origin() {
    let inventory = Inventory {
        folders: vec![
            folder(
                "org/weights",
                "main",
                H1,
                &[("a", H2, 10), ("b", H2, 10), ("c", H1, 7)],
            ),
            folder("org/other", H1, H1, &[("d", H2, 3)]),
        ],
    };
    let source = Source {
        inventory,
        blobs: BTreeMap::new(),
    };
    // first folder: blobs 10 + 7 once each, plus the 40-byte snapshot id; second: 3
    assert_eq!(source.archive_bytes(), 17 + 40 + 3);
    let origin = format!("org/weights\tmain\t{H1}\n").len() as u64;
    assert_eq!(source.adoption_bytes(), 60 + origin);
}
