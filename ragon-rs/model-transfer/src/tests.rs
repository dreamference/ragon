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

const COMMIT: &str = "1234567890123456789012345678901234567890";

fn digest256(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

/// A source over staged blobs: each file is `(path, bytes)` in the one wanted folder.
fn staged(dir: &Path, snapshot: &str, files: &[(&str, &[u8])]) -> Source {
    let mut blobs = BTreeMap::new();
    let mut members = Vec::new();
    for (path, data) in files {
        let hash = digest256(data);
        let file = dir.join(&hash);
        fs::write(&file, data).unwrap();
        blobs.insert(hash.clone(), (file, data.len() as u64));
        members.push((path.to_string(), hash, data.len() as u64));
    }
    let refs: Vec<(&str, &str, u64)> = members
        .iter()
        .map(|(p, h, s)| (p.as_str(), h.as_str(), *s))
        .collect();
    Source {
        inventory: Inventory {
            folders: vec![folder("org/weights", "main", snapshot, &refs)],
        },
        blobs,
    }
}

fn entries(archive: Vec<u8>) -> Vec<(String, Option<String>, Vec<u8>)> {
    let mut out = Vec::new();
    for entry in tar::Archive::new(Cursor::new(archive)).entries().unwrap() {
        let mut entry = entry.unwrap();
        let name = entry.path().unwrap().to_string_lossy().into_owned();
        let link = entry
            .link_name()
            .unwrap()
            .map(|l| l.to_string_lossy().into_owned());
        let mut body = Vec::new();
        entry.read_to_end(&mut body).unwrap();
        out.push((name, link, body));
    }
    out
}

#[test]
fn archive_shapes_and_byte_counts_follow_the_snapshot_and_dedupe_shared_blobs() {
    let dir = tempfile::tempdir().unwrap();
    let source = staged(
        dir.path(),
        COMMIT,
        &[("a/x.bin", b"one"), ("y.bin", b"one"), ("z.bin", b"second")],
    );
    let one = digest256(b"one");
    let origin = format!("org/weights\tmain\t{COMMIT}\n");
    // Unique blobs (3 + 6) plus the ref file text, which holds the commit.
    assert_eq!(source.archive_bytes(), 9 + 40);
    assert_eq!(source.adoption_bytes(), 9 + 40 + origin.len() as u64);

    let mut plain = Vec::new();
    source.archive(&mut plain).unwrap();
    let plain = entries(plain);
    let names: Vec<&str> = plain.iter().map(|e| e.0.as_str()).collect();
    assert_eq!(plain.len(), 2 + 3 + 1, "{names:?}");
    assert!(names.contains(&"models--org--weights/refs/main"));
    assert!(!names.iter().any(|n| n.ends_with(ORIGIN)));
    let link = plain
        .iter()
        .find(|e| e.0 == format!("models--org--weights/snapshots/{COMMIT}/a/x.bin"))
        .unwrap();
    assert_eq!(link.1.as_deref(), Some(format!("../../../blobs/{one}").as_str()));
    let blob = plain
        .iter()
        .find(|e| e.0 == format!("models--org--weights/blobs/{one}"))
        .unwrap();
    assert_eq!(blob.2, b"one");
    let refs = plain.iter().find(|e| e.0.ends_with("refs/main")).unwrap();
    assert_eq!(refs.2, COMMIT.as_bytes());

    let mut adoption = Vec::new();
    source.adoption_archive(&mut adoption).unwrap();
    let adoption = entries(adoption);
    assert_eq!(adoption.len(), plain.len() + 1);
    let record = adoption
        .iter()
        .find(|e| e.0.ends_with(ORIGIN))
        .expect("origin record");
    assert_eq!(record.2, origin.as_bytes());

    // A snapshot named like its revision has no ref and no origin record.
    let direct = staged(dir.path(), "main", &[("x.bin", b"one")]);
    assert_eq!(direct.archive_bytes(), 3);
    assert_eq!(direct.adoption_bytes(), 3);
    let mut out = Vec::new();
    direct.adoption_archive(&mut out).unwrap();
    assert_eq!(entries(out).len(), 2);
}

#[test]
fn send_refuses_a_foreign_peer_an_unknown_blob_and_a_repeated_request() {
    let dir = tempfile::tempdir().unwrap();
    let source = staged(dir.path(), "main", &[("x.bin", b"one")]);
    let hash = digest256(b"one");
    let send = |input: String| {
        let mut out = Vec::new();
        let result = source.send(&mut Cursor::new(input.into_bytes()), &mut out);
        (result, out)
    };

    let (result, out) = send("HELLO\n".to_owned());
    assert!(result.unwrap_err().to_string().contains("resumable"));
    assert!(out.is_empty(), "nothing is sent to an unknown peer");

    let unknown = format!("{HELLO}\n[\"{}\"]\n", "f".repeat(64));
    let (result, _) = send(unknown);
    assert!(result.unwrap_err().to_string().contains("unknown blob"));

    let twice = format!("{HELLO}\n[\"{hash}\",\"{hash}\"]\n");
    let (result, _) = send(twice);
    assert!(result.unwrap_err().to_string().contains("twice"));

    // Nothing missing: the manifest and the commit line only.
    let (result, out) = send(format!("{HELLO}\n[]\n"));
    result.unwrap();
    assert!(out.ends_with(b"\nCOMMIT\n"));
    let manifest: Inventory = serde_json::from_slice(out.split(|b| *b == b'\n').next().unwrap()).unwrap();
    assert_eq!(manifest.folders[0].files[0].hash, hash);
}

#[test]
fn receive_cleans_stale_checkpoint_files_and_refuses_a_missing_commit_or_too_little_space() {
    let dir = tempfile::tempdir().unwrap();
    let source = staged(dir.path(), "main", &[("x.bin", b"one")]);
    let hash = digest256(b"one");
    let header = [serde_json::to_vec(&source.inventory).unwrap(), vec![b'\n']].concat();
    let wanted = wanted();

    let cache = tempfile::tempdir().unwrap();
    let stale = cache.path().join("c".repeat(64));
    fs::write(&stale, b"left over from another model").unwrap();
    fs::write(cache.path().join("incoming.part"), b"half").unwrap();
    fs::write(cache.path().join("notes.txt"), b"keep").unwrap();

    // No COMMIT line: the copy is refused, but the verified blob stays for a retry.
    let missing_commit = [header.as_slice(), b"one"].concat();
    let err = receive(
        &mut Cursor::new(missing_commit),
        &mut Vec::new(),
        cache.path(),
        &wanted,
        0,
        0,
    )
    .err()
    .unwrap();
    assert!(err.to_string().contains("incomplete"));
    assert!(!stale.exists());
    assert!(!cache.path().join("incoming.part").exists());
    assert!(cache.path().join("notes.txt").exists());
    assert_eq!(fs::read(cache.path().join(&hash)).unwrap(), b"one");

    // A line other than COMMIT after the blobs is refused by name.
    let wrong = [header.as_slice(), b"one", b"ABORT\n"].concat();
    let err = receive(
        &mut Cursor::new(wrong),
        &mut Vec::new(),
        cache.path(),
        &wanted,
        0,
        0,
    )
    .err()
    .unwrap();
    assert!(err.to_string().contains("did not commit"));

    // A reserve no disk can meet is refused before the peer is asked for any blob.
    let fresh = tempfile::tempdir().unwrap();
    let mut reply = Vec::new();
    let err = receive(
        &mut Cursor::new(header.clone()),
        &mut reply,
        fresh.path(),
        &wanted,
        u64::MAX / 2,
        0,
    )
    .err()
    .unwrap();
    assert!(err.to_string().contains("insufficient space"));
    assert_eq!(reply, format!("{HELLO}\n").as_bytes());

    // An overflowing disk need is an error, not a wrap-around.
    let err = receive(
        &mut Cursor::new(header.clone()),
        &mut Vec::new(),
        fresh.path(),
        &wanted,
        u64::MAX,
        0,
    )
    .err()
    .unwrap();
    assert!(err.to_string().contains("disk limit"));

    // A manifest for other folders than the ones wanted is refused.
    let other = vec![("org/other".to_owned(), "main".to_owned())];
    assert!(
        receive(
            &mut Cursor::new(header),
            &mut Vec::new(),
            fresh.path(),
            &other,
            0,
            0
        )
        .is_err()
    );
}

#[cfg(unix)]
#[test]
fn hub_reads_follow_a_ref_and_install_refuses_to_replace_a_differing_blob() {
    let dir = tempfile::tempdir().unwrap();
    let source = staged(dir.path(), COMMIT, &[("sub/x.bin", b"one")]);
    let hub = tempfile::tempdir().unwrap();
    source.install_hub(hub.path()).unwrap();
    let root = hub.path().join("models--org--weights");
    assert_eq!(fs::read_to_string(root.join("refs/main")).unwrap(), COMMIT);
    // Installing the same thing again is a no-op, not a conflict.
    source.install_hub(hub.path()).unwrap();

    let read = Source::hub(hub.path(), &wanted()).unwrap();
    assert_eq!(read.inventory.folders[0].snapshot, COMMIT);
    assert_eq!(read.inventory.folders[0].files[0].path, "sub/x.bin");
    read.verify().unwrap();

    // A ref that is not a commit hash is refused.
    fs::write(root.join("refs/main"), "not-a-commit").unwrap();
    let err = Source::hub(hub.path(), &wanted()).err().unwrap();
    assert!(err.to_string().contains("invalid snapshot ref"));
    fs::write(root.join("refs/main"), COMMIT).unwrap();

    // A cache blob of the wrong size, and one of the right size with other bytes, are both refused.
    let blob = root.join("blobs").join(digest256(b"one"));
    fs::remove_file(&blob).unwrap();
    fs::write(&blob, b"longer than expected").unwrap();
    let err = source.install_hub(hub.path()).unwrap_err();
    assert!(err.to_string().contains("differs"));
    fs::write(&blob, b"two").unwrap();
    assert!(source.install_hub(hub.path()).is_err());
    assert_eq!(fs::read(&blob).unwrap(), b"two", "a serving blob is never replaced");
}
