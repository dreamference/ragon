//! Installing a finished exact-layer run: post-process the converted store, move it and its
//! `.scip` into place atomically, and record the snapshot in the manifest (spec §6.2, §7.5).
//!
//! Nothing here runs inside the indexing sandbox. The indexer writes only its scratch directory;
//! this code, in the supervisor outside the sandbox, checks the output and moves it into
//! `<repo>/.dreamference/scip/`, so a run killed half-way leaves the last good store in place.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

use crate::changed::GitView;
use crate::manifest::{now_rfc3339, FileStamp, Manifest, RunEntry};
use crate::paths::Repo;
use crate::scip_store;

/// The file-name stem of a run's store: `scip-python-shapes`.
pub fn slug(indexer: &str, root: &str) -> String {
    let root = if root.is_empty() {
        "root".to_string()
    } else {
        root.replace(['/', ' '], "-")
    };
    format!("{indexer}-{root}")
}

/// A bounded filename, derived from the exact root spelling, in a namespace separate from old stores.
fn store_stem(indexer: &str, root: &str) -> String {
    format!("v2-{indexer}-{:x}", Sha256::digest(root.as_bytes()))
}

/// The manifest key of a run: `scip-python:shapes`.
pub fn key(indexer: &str, root: &str) -> String {
    format!("{indexer}:{root}")
}

/// Stamps every file under `prefix` that git knows (tracked, or untracked and not ignored).
pub fn stamp_root(repo: &Repo, prefix: &str) -> BTreeMap<String, FileStamp> {
    let mut git = GitView::new(repo);
    let files: Vec<String> = if repo.is_git {
        git.all_files()
            .iter()
            .filter(|f| f.starts_with(prefix))
            .cloned()
            .collect()
    } else {
        walk(&repo.root.join(prefix), prefix)
    };
    files
        .into_iter()
        .filter_map(|f| FileStamp::of(&repo.abs(&f)).map(|s| (f, s)))
        .collect()
}

fn walk(dir: &Path, prefix: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name == "target" || name == "node_modules" {
            continue;
        }
        let rel = format!("{prefix}{name}");
        match entry.file_type() {
            Ok(t) if t.is_dir() => out.extend(walk(&entry.path(), &format!("{rel}/"))),
            Ok(t) if t.is_file() => out.push(rel),
            _ => {}
        }
    }
    out
}

/// The working tree's changes at the start of a run, if Git could report all of them.
pub fn dirty_files(repo: &Repo) -> Option<Vec<String>> {
    let mut git = GitView::new(repo);
    Some(git.complete_status()?.iter().cloned().collect())
}

/// Installs a converted store and its `.scip` for `entry`, and records it in the manifest.
///
/// Args:
/// - `converted`: `expt-convert`'s output, anywhere (it is post-processed there, then moved);
/// - `scip_file`: the index it was converted from;
/// - `entry`: the run, with its snapshot fields (commit, dirty files, hashes) already filled.
pub fn install(
    repo: &Repo,
    mut entry: RunEntry,
    converted: &Path,
    scip_file: &Path,
) -> Result<RunEntry> {
    let dir = repo.scip_dir();
    std::fs::create_dir_all(&dir)?;
    scip_store::postprocess(converted, scip_file).context("post-processing the converted store")?;
    let stem = store_stem(&entry.indexer, &entry.root);
    let staged_db = dir.join(format!(".{stem}.db.new"));
    let staged_scip = dir.join(format!(".{stem}.scip.new"));
    // Fresh copies: the staging names are predictable, and a planted symlink is not followed.
    crate::paths::copy_fresh(converted, &staged_db)?;
    crate::paths::copy_fresh(scip_file, &staged_scip)?;
    entry.store = format!("{stem}.db");
    entry.status = "ok".to_string();
    entry.run_id = format!("{}-{}", now_rfc3339(), std::process::id());
    let mut manifest = Manifest::load(&dir);
    let key = key(&entry.indexer, &entry.root);
    if let Some(old) = manifest.runs.get(&key).map(|run| run.store.clone()) {
        // A legacy store shared by two roots contains only the last one's data.
        for (other_key, run) in &mut manifest.runs {
            if *other_key != key && !old.is_empty() && run.store == old {
                run.store.clear();
                run.status = "deferred: legacy store name collision".into();
            }
        }
    }
    manifest.runs.insert(key, entry.clone());
    // Before the store is replaced: a manifest too large to read back leaves the last good one.
    manifest.to_bytes()?;
    crate::paths::publish(&staged_scip, &dir.join(format!("{stem}.scip")))?;
    // A journal left beside the old store must not meet the new one.
    for suffix in ["-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(dir.join(format!("{stem}.db{suffix}")));
    }
    crate::paths::publish(&staged_db, &dir.join(format!("{stem}.db")))?;
    manifest.save(&dir)?;
    Ok(entry)
}

/// Records a run that produced no store (failed or deferred), keeping the last good snapshot's
/// fields so queries keep answering from it.
pub fn record_outcome(
    repo: &Repo,
    indexer: &str,
    root: &str,
    status: &str,
    update: impl FnOnce(&mut RunEntry),
) -> Result<()> {
    let dir = repo.scip_dir();
    let mut manifest = Manifest::load(&dir);
    let entry = manifest
        .runs
        .entry(key(indexer, root))
        .or_insert_with(|| RunEntry {
            indexer: indexer.to_string(),
            root: root.to_string(),
            path_prefix: if root.is_empty() {
                String::new()
            } else {
                format!("{root}/")
            },
            ..RunEntry::default()
        });
    entry.status = status.to_string();
    update(entry);
    manifest.save(&dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The staging names are predictable: a symlink planted under one is replaced, not written
    /// through.
    #[cfg(unix)]
    #[test]
    fn an_install_never_writes_through_a_planted_staging_link() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let repo = Repo {
            root: root.clone(),
            main_root: root,
            is_git: false,
        };
        let converted = dir.path().join("converted.db");
        rusqlite::Connection::open(&converted)
            .unwrap()
            .execute_batch("CREATE TABLE global_symbols (id INTEGER PRIMARY KEY, symbol TEXT);")
            .unwrap();
        let scip_file = dir.path().join("index.scip");
        std::fs::write(&scip_file, b"").unwrap();
        let outside = dir.path().join("outside");
        std::fs::write(&outside, "keep").unwrap();
        let scip_dir = repo.scip_dir();
        std::fs::create_dir_all(&scip_dir).unwrap();
        let stem = store_stem("scip-python", "pkg");
        std::os::unix::fs::symlink(&outside, scip_dir.join(format!(".{stem}.db.new"))).unwrap();
        let entry = RunEntry {
            indexer: "scip-python".into(),
            root: "pkg".into(),
            ..Default::default()
        };
        let entry = install(&repo, entry, &converted, &scip_file).unwrap();
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
        assert!(std::fs::symlink_metadata(scip_dir.join(&entry.store))
            .unwrap()
            .is_file());
    }

    #[test]
    fn colliding_root_names_keep_both_stores() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repo {
            root: dir.path().to_path_buf(),
            main_root: dir.path().to_path_buf(),
            is_git: false,
        };
        let scip = dir.path().join("input.scip");
        std::fs::write(&scip, b"").unwrap();
        for (root, symbol) in [("part one", "first"), ("part-one", "second")] {
            let input = dir.path().join(format!("{symbol}.db"));
            let db = rusqlite::Connection::open(&input).unwrap();
            db.execute_batch("CREATE TABLE global_symbols (id INTEGER PRIMARY KEY, symbol TEXT);")
                .unwrap();
            db.execute("INSERT INTO global_symbols VALUES (1, ?1)", [symbol])
                .unwrap();
            drop(db);
            install(
                &repo,
                RunEntry {
                    indexer: "scip-python".into(),
                    root: root.into(),
                    ..Default::default()
                },
                &input,
                &scip,
            )
            .unwrap();
        }
        let manifest = Manifest::load(&repo.scip_dir());
        for (root, expected) in [("part one", "first"), ("part-one", "second")] {
            let run = &manifest.runs[&key("scip-python", root)];
            let db = rusqlite::Connection::open(repo.scip_dir().join(&run.store)).unwrap();
            let symbol: String = db
                .query_row("SELECT symbol FROM global_symbols", [], |row| row.get(0))
                .unwrap();
            assert_eq!(symbol, expected);
        }
    }

    #[test]
    fn slug_and_key_format_root_names() {
        assert_eq!(slug("rust-analyzer", ""), "rust-analyzer-root");
        assert_eq!(
            slug("scip-python", "pkg/sub dir"),
            "scip-python-pkg-sub-dir"
        );
        assert_eq!(key("scip-python", "pkg"), "scip-python:pkg");
    }

    #[test]
    fn stamp_root_walks_non_git_tree_skipping_hidden_target_and_node_modules() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repo {
            root: dir.path().to_path_buf(),
            main_root: dir.path().to_path_buf(),
            is_git: false,
        };
        for d in ["src", ".git", "target/debug", "node_modules/pkg"] {
            std::fs::create_dir_all(dir.path().join(d)).unwrap();
        }
        std::fs::write(dir.path().join("src/lib.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(dir.path().join(".hidden"), "x").unwrap();
        std::fs::write(dir.path().join("target/debug/out"), "x").unwrap();
        std::fs::write(dir.path().join("node_modules/pkg/index.js"), "x").unwrap();

        let stamps = stamp_root(&repo, "");
        assert_eq!(
            stamps.keys().cloned().collect::<Vec<_>>(),
            vec!["src/lib.rs".to_string()]
        );
    }

    #[test]
    fn record_outcome_initializes_and_preserves_previous_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repo {
            root: dir.path().to_path_buf(),
            main_root: dir.path().to_path_buf(),
            is_git: false,
        };
        record_outcome(&repo, "scip-python", "pkg", "ok", |e| {
            e.commit = Some("0123456789abcdef0123456789abcdef01234567".into());
            e.store = "scip-python-pkg.db".into();
        })
        .unwrap();
        record_outcome(&repo, "scip-python", "pkg", "deferred: memory", |e| {
            e.peak_rss_mb = 512;
        })
        .unwrap();
        let manifest = Manifest::load(&repo.scip_dir());
        let entry = &manifest.runs["scip-python:pkg"];
        assert_eq!(entry.status, "deferred: memory");
        assert_eq!(
            entry.commit.as_deref(),
            Some("0123456789abcdef0123456789abcdef01234567"),
            "last good commit preserved"
        );
        assert_eq!(
            entry.store, "scip-python-pkg.db",
            "last good store preserved"
        );
        assert_eq!(entry.path_prefix, "pkg/");
        assert_eq!(entry.peak_rss_mb, 512);
    }

    #[test]
    fn an_install_whose_manifest_is_too_large_keeps_the_previous_store() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repo {
            root: dir.path().to_path_buf(),
            main_root: dir.path().to_path_buf(),
            is_git: false,
        };
        let scip = dir.path().join("input.scip");
        std::fs::write(&scip, b"").unwrap();
        let converted = |symbol: &str| {
            let input = dir.path().join(format!("{symbol}.db"));
            let db = rusqlite::Connection::open(&input).unwrap();
            db.execute_batch("CREATE TABLE global_symbols (id INTEGER PRIMARY KEY, symbol TEXT);")
                .unwrap();
            db.execute("INSERT INTO global_symbols VALUES (1, ?1)", [symbol])
                .unwrap();
            input
        };
        let entry = RunEntry {
            indexer: "scip-python".into(),
            root: "pkg".into(),
            ..Default::default()
        };
        let first = install(&repo, entry.clone(), &converted("first"), &scip).unwrap();

        let huge = RunEntry {
            version: "x".repeat(crate::paths::STATE_READ_CAP as usize),
            ..entry
        };
        let refused = install(&repo, huge, &converted("second"), &scip).is_err();
        let db = rusqlite::Connection::open(repo.scip_dir().join(&first.store)).unwrap();
        let symbol: String = db
            .query_row("SELECT symbol FROM global_symbols", [], |row| row.get(0))
            .unwrap();
        assert!(
            refused && symbol == "first",
            "bug #6756: refused {refused}, the store holds {symbol}"
        );
        assert_eq!(
            Manifest::load(&repo.scip_dir()).runs["scip-python:pkg"].run_id,
            first.run_id
        );
    }
}
