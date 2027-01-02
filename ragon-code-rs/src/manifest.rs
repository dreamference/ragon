//! The records of each snapshot: `scip/manifest.json` for the exact layer and `scip/graph.json` for
//! the universal one (spec §6.2). A snapshot's commit, dirty files and file hashes are what §7.3's
//! changed set is computed against.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// A file as it was when a snapshot was taken.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStamp {
    pub sha256: String,
    pub mtime_ns: i64,
    pub size: u64,
}

impl FileStamp {
    /// Stamps a file on disk; None for anything but a regular file (a tracked link to
    /// `/dev/zero` or a FIFO would be hashed forever).
    pub fn of(path: &Path) -> Option<FileStamp> {
        let meta = std::fs::metadata(path).ok()?;
        if !meta.is_file() {
            return None;
        }
        Some(FileStamp {
            sha256: sha256_file(path)?,
            mtime_ns: mtime_ns(&meta),
            size: meta.len(),
        })
    }
}

/// Nanoseconds since the epoch of a file's modification time.
#[cfg(unix)]
pub fn mtime_ns(meta: &std::fs::Metadata) -> i64 {
    use std::os::unix::fs::MetadataExt;
    meta.mtime() * 1_000_000_000 + meta.mtime_nsec()
}

/// Nanoseconds since the epoch of a file's modification time (0 when the system has none).
#[cfg(not(unix))]
pub fn mtime_ns(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos() as i64)
}

/// The hex SHA-256 of a file's content.
pub fn sha256_file(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 << 10];
    loop {
        let n = file.read(&mut buffer).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Some(hex(&hasher.finalize()))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether `text` is a full commit id: the 40 hex digits of SHA-1, or the 64 of SHA-256.
pub fn full_commit_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A commit read from an index file. An index records full ids: anything else is an unknown
/// commit, and the layer's files are then checked by `stat`.
fn stored_commit<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(from)?.filter(|commit| full_commit_id(commit)))
}

/// One exact-layer snapshot: an indexer run over one root.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RunEntry {
    /// `scip-python`, `rust-analyzer`, …
    pub indexer: String,
    /// The indexed root, relative to the repository (`dreamference`, `ragon-code-rs`).
    pub root: String,
    /// Prepended to the store's document paths to make them repository-relative.
    pub path_prefix: String,
    /// The indexer's version.
    #[serde(default)]
    pub version: String,
    /// HEAD when the run started, as a full id ([`full_commit_id`]).
    #[serde(default, deserialize_with = "stored_commit")]
    pub commit: Option<String>,
    /// Files that differed from `commit` when the run started.
    #[serde(default)]
    pub dirty_files: Vec<String>,
    /// Every file of the root as the run saw it, repository-relative.
    #[serde(default)]
    pub file_hashes: BTreeMap<String, FileStamp>,
    #[serde(default)]
    pub started: String,
    #[serde(default)]
    pub duration_s: f64,
    #[serde(default)]
    pub peak_rss_mb: u64,
    #[serde(default)]
    pub peak_cap_bounded: bool,
    #[serde(default)]
    pub cap_mb: u64,
    /// `ok`, `failed: <reason>`, `deferred: memory`, `deferred: busy`, `deferred: model-start`, `deferred: stopped`.
    pub status: String,
    /// The query store's file name in the scip directory, when `status` is `ok`.
    #[serde(default)]
    pub store: String,
    /// Changes on every successful run; pages of one answer must share it (§7.2's cursor).
    #[serde(default)]
    pub run_id: String,
}

/// `scip/manifest.json`: every exact-layer run, keyed by `<indexer>:<root>`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Manifest {
    pub runs: BTreeMap<String, RunEntry>,
}

impl Manifest {
    pub fn load(scip_dir: &Path) -> Manifest {
        Self::load_checked(scip_dir).unwrap_or_default()
    }

    /// Missing is a new index. A file that exists but cannot be decoded needs repair.
    pub fn load_checked(scip_dir: &Path) -> Result<Manifest> {
        let path = scip_dir.join("manifest.json");
        if let Some(text) = crate::paths::read_state_file(&path, crate::paths::STATE_READ_CAP) {
            return serde_json::from_str(&text)
                .context("manifest.json is invalid; re-index required");
        }
        match std::fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            _ => anyhow::bail!("manifest.json could not be read; re-index required"),
        }
    }

    /// The manifest as it is written. Refused past what [`Manifest::load`] reads: such a file
    /// would read back as no runs at all.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec_pretty(self)?;
        let cap = crate::paths::STATE_READ_CAP;
        anyhow::ensure!(
            bytes.len() as u64 <= cap,
            "the index manifest would be {} bytes, more than the {cap} that are read back",
            bytes.len()
        );
        Ok(bytes)
    }

    /// Writes the manifest atomically (temporary file, then rename).
    pub fn save(&self, scip_dir: &Path) -> Result<()> {
        write_atomic(&scip_dir.join("manifest.json"), &self.to_bytes()?)
    }
}

/// `scip/graph.json`: the universal layer's snapshot. codebase-memory records file hashes but no
/// commit, so the session process writes one after every run (spec §6.2).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GraphSnapshot {
    /// HEAD when the run started, as a full id ([`full_commit_id`]).
    #[serde(default, deserialize_with = "stored_commit")]
    pub commit: Option<String>,
    #[serde(default)]
    pub dirty_files: Vec<String>,
    #[serde(default)]
    pub finished: String,
    /// `ok` or `failed: <reason>` / `deferred: …`.
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub peak_rss_mb: u64,
    #[serde(default)]
    pub peak_cap_bounded: bool,
}

impl GraphSnapshot {
    pub fn load(scip_dir: &Path) -> Option<GraphSnapshot> {
        let text = crate::paths::read_state_file(
            &scip_dir.join("graph.json"),
            crate::paths::STATE_READ_CAP,
        )?;
        serde_json::from_str(&text).ok()
    }

    pub fn save(&self, scip_dir: &Path) -> Result<()> {
        write_atomic(
            &scip_dir.join("graph.json"),
            &serde_json::to_vec_pretty(self)?,
        )
    }
}

/// Writes `bytes` to `path` through a temporary file and a rename, so readers never see half.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("path has no parent")?;
    std::fs::create_dir_all(dir)?;
    let staging = dir.join(format!(
        ".{}.{}",
        path.file_name().unwrap().to_string_lossy(),
        std::process::id()
    ));
    let mut file = crate::paths::create_fresh(&staging)?;
    std::io::Write::write_all(&mut file, bytes)?;
    crate::paths::sync_file(&file, &staging)?;
    // Closed before the rename, which Windows refuses for a file still open without sharing.
    drop(file);
    // A rename replaces a symlink at `path` instead of writing through it.
    crate::paths::publish(&staging, path)?;
    crate::paths::sync_dir(dir);
    Ok(())
}

/// The current UTC time as RFC 3339, without a date library.
pub fn now_rfc3339() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = secs / 86_400;
    let (h, m, s) = ((secs % 86_400) / 3600, (secs % 3600) / 60, secs % 60);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(mo <= 2);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn an_atomic_write_replaces_a_planted_link_instead_of_writing_through_it() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        std::fs::write(&outside, "keep").unwrap();
        let path = dir.path().join("state/manifest.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        write_atomic(&path, b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
        assert!(std::fs::symlink_metadata(&path).unwrap().is_file());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
    }

    #[cfg(unix)]
    #[test]
    fn a_planted_manifest_or_graph_link_is_not_followed() {
        // A clone can commit `.dreamference/scip/` with links to anything, /dev/zero included.
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let mut planted = Manifest::default();
        planted
            .runs
            .insert("scip-python:.".into(), RunEntry::default());
        planted.save(&outside).unwrap();
        GraphSnapshot::default().save(&outside).unwrap();
        assert_eq!(Manifest::load(&outside).runs.len(), 1);
        let scip = dir.path().join("scip");
        std::fs::create_dir(&scip).unwrap();
        for name in ["manifest.json", "graph.json"] {
            std::os::unix::fs::symlink(outside.join(name), scip.join(name)).unwrap();
        }
        assert!(Manifest::load(&scip).runs.is_empty());
        assert!(GraphSnapshot::load(&scip).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_tracked_link_to_a_device_or_a_fifo_is_not_stamped() {
        // The supervisor stamps every file git knows before a run, outside the sandbox: a clone
        // that tracks `zero -> /dev/zero` had it hash forever.
        let dir = tempfile::tempdir().unwrap();
        let zero = dir.path().join("zero");
        std::os::unix::fs::symlink("/dev/zero", &zero).unwrap();
        assert!(FileStamp::of(&zero).is_none());
        let fifo = dir.path().join("fifo");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(FileStamp::of(&fifo).is_none());
    }

    #[test]
    fn file_stamp_and_sha256_record_file_metadata_and_digest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hello.txt");
        std::fs::write(&path, b"abc").unwrap();
        let stamp = FileStamp::of(&path).unwrap();
        assert_eq!(stamp.size, 3);
        assert_eq!(
            stamp.sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(stamp.mtime_ns > 0);
        assert!(FileStamp::of(&dir.path().join("missing")).is_none());
    }

    #[test]
    fn manifest_and_graph_snapshot_round_trip_atomically_and_tolerate_bad_json() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Manifest::load(dir.path()).runs.is_empty());
        assert!(GraphSnapshot::load(dir.path()).is_none());

        let mut manifest = Manifest::default();
        manifest.runs.insert(
            "scip-rust:.".into(),
            RunEntry {
                indexer: "scip-rust".into(),
                version: "1.0".into(),
                root: ".".into(),
                commit: Some("0123456789abcdef0123456789abcdef01234567".into()),
                status: "ok".into(),
                store: "scip-rust-root.db".into(),
                run_id: "1-2".into(),
                ..Default::default()
            },
        );
        manifest.save(dir.path()).unwrap();
        let loaded = Manifest::load(dir.path());
        assert_eq!(loaded.runs["scip-rust:."].store, "scip-rust-root.db");

        let snap = GraphSnapshot {
            commit: Some("0123456789abcdef0123456789abcdef01234567".into()),
            dirty_files: vec!["src/lib.rs".into()],
            finished: now_rfc3339(),
            status: "ok".into(),
            peak_rss_mb: 256,
            peak_cap_bounded: true,
        };
        assert!(snap.finished.ends_with('Z') && snap.finished.contains('T'));
        snap.save(dir.path()).unwrap();
        let loaded_snap = GraphSnapshot::load(dir.path()).unwrap();
        assert_eq!(
            loaded_snap.commit.as_deref(),
            Some("0123456789abcdef0123456789abcdef01234567")
        );
        assert_eq!(loaded_snap.dirty_files, vec!["src/lib.rs"]);
        assert_eq!(loaded_snap.peak_rss_mb, 256);

        // Corrupt files fall back cleanly rather than panicking.
        std::fs::write(dir.path().join("manifest.json"), "{not json").unwrap();
        std::fs::write(dir.path().join("graph.json"), "{not json").unwrap();
        assert!(Manifest::load(dir.path()).runs.is_empty());
        assert!(GraphSnapshot::load(dir.path()).is_none());
    }

    /// The staging file's name is predictable; a symlink planted there is not written through.
    #[cfg(unix)]
    #[test]
    fn write_atomic_never_writes_through_a_planted_staging_link() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("outside");
        std::fs::write(&target, "keep").unwrap();
        let path = dir.path().join("state/manifest.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let staging = path
            .parent()
            .unwrap()
            .join(format!(".manifest.json.{}", std::process::id()));
        std::os::unix::fs::symlink(&target, &staging).unwrap();
        write_atomic(&path, b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
    }

    #[test]
    fn write_atomic_and_copy_fresh_sync_before_rename() {
        use crate::paths::io_trace;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manifest.json");
        let staged = dir
            .path()
            .join(format!(".manifest.json.{}", std::process::id()));
        io_trace::take();
        write_atomic(&path, b"new").unwrap();
        let mut expected = vec![("sync", staged), ("rename", path.clone())];
        if cfg!(unix) {
            expected.push(("sync-dir", dir.path().to_path_buf()));
        }
        assert_eq!(io_trace::take(), expected, "bug #6755: write_atomic");

        let copy = dir.path().join("copy");
        crate::paths::copy_fresh(&path, &copy).unwrap();
        assert_eq!(
            io_trace::take(),
            vec![("sync", copy)],
            "bug #6755: copy_fresh"
        );
    }

    #[test]
    fn manifest_save_refuses_payload_above_state_read_cap() {
        let dir = tempfile::tempdir().unwrap();
        let mut manifest = Manifest::default();
        manifest.runs.insert("a:".into(), RunEntry::default());
        manifest.save(dir.path()).unwrap();
        // One field as long as the cap stands for the stamps of a very large repository.
        manifest.runs.get_mut("a:").unwrap().version =
            "x".repeat(crate::paths::STATE_READ_CAP as usize);
        assert!(
            manifest.save(dir.path()).is_err(),
            "bug #6756: a manifest that load cannot read was written"
        );
        assert_eq!(Manifest::load(dir.path()).runs.len(), 1);
    }
}
