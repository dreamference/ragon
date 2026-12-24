//! Snapshot store (`~/.ragon/desk/undo/<folder id>/`) and `ragon desk undo`
//! (`specs/DREAMFERENCE_RAGON_DESK_WORK.md` §7.2–§7.3, §13, Q7).
//!
//! Before every tool call that can write in a desk thread, a snapshot of the chosen folder is
//! recorded in a private bare git object store outside the folder (`$CODEX_HOME/desk/undo/<id>/`).
//! Unchanged files share the same Git objects, changed files are stored once by
//! content hash, files strictly larger than 200 MiB are omitted and reported, snapshots older than
//! 30 days are dropped, and each folder's store is capped at 2 GiB (oldest dropped first). The
//! user's own `.git` inside the folder, if any, is never read or modified.

#[cfg(unix)]
mod git_store;
#[cfg(unix)]
mod workspace;
#[cfg(all(test, unix))]
mod tests;

#[cfg(unix)]
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[cfg(unix)]
use git_store::{
    StoreLock, delete_snapshot_ref, directory_bytes, ensure_bare_repo,
    ensure_private_store_hierarchy, prune_unreachable_objects,
    read_private_file, read_snapshot_tree, reset_index_empty, resolve_candidate_inside_folder,
    sync_index_to_snapshot, tree_exists,
    write_private_file_atomic, write_snapshot_tree,
};

/// Files strictly larger than 200 MiB are not stored in the snapshot store (§7.3, Q7).
pub const MAX_FILE_BYTES: u64 = 200 * 1024 * 1024;

/// Maximum on-disk size of one folder's snapshot store: 2 GiB (§7.3, Q7).
pub const MAX_STORE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Maximum age of kept snapshots: 30 days (§7.3, Q7).
pub const MAX_AGE_SECS: u64 = 30 * 24 * 60 * 60;

/// Environment variable naming a desk thread's working folder when set.
pub const DESK_FOLDER_ENV: &str = "RAGON_DESK_FOLDER";

/// Environment variable naming the active desk task/session id when set.
pub const DESK_TASK_ENV: &str = "RAGON_DESK_TASK";

/// Fallback task identifier when a caller does not supply one.
pub const DEFAULT_TASK_ID: &str = "default";

#[cfg(unix)]
const METADATA_FILE: &str = "snapshots.json";
#[cfg(unix)]
const METADATA_VERSION: u32 = 1;

// Once full, keep recording individual changes but grant no new task baselines. Dropping
// a remembered task here could make a later change look like its original state.
#[cfg(unix)]
const MAX_TRACKED_TASKS: usize = 4096;
const CLI_USAGE: &str =
    "Usage: ragon desk undo [-C <folder> | --folder <folder>] [--change <N> | --task | --latest-for-task <ID>] [--list] [--json]";

/// Size and retention bounds for a folder's snapshot store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_file_bytes: u64,
    pub max_store_bytes: u64,
    pub max_age_secs: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_file_bytes: MAX_FILE_BYTES,
            max_store_bytes: MAX_STORE_BYTES,
            max_age_secs: MAX_AGE_SECS,
        }
    }
}

/// Why a snapshot was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotKind {
    /// Taken before a tool call that can write (§7.3).
    BeforeChange,
    /// Taken immediately before `ragon desk undo` restores an earlier snapshot, so the undo can be undone.
    BeforeUndo,
}

/// A file inside the desk folder that exceeded `max_file_bytes` (200 MiB) and was not stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OversizedFile {
    pub path: String,
    pub bytes: u64,
}

/// Metadata for one recorded snapshot in `~/.ragon/desk/undo/<folder id>/snapshots.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRecord {
    pub id: u64,
    pub tree: String,
    pub created_at: u64,
    pub task_id: String,
    pub kind: SnapshotKind,
    #[serde(default)]
    pub task_start: bool,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub empty_dirs: Vec<String>,
    #[serde(default)]
    pub oversized: Vec<OversizedFile>,
    /// Set when a `--latest-for-task` undo took this snapshot: the snapshot it went back to. The next
    /// one goes on from there, one change further back, instead of bringing this state back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stepped_to: Option<u64>,
}

/// Result of recording a snapshot before a tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotOutcome {
    pub snapshot: SnapshotRecord,
    pub store_bytes: u64,
    pub dropped_ids: Vec<u64>,
}

impl SnapshotOutcome {
    /// User-facing warning lines for files over the per-file limit (200 MiB) that were not stored.
    pub fn oversized_notices(&self) -> Vec<String> {
        self.snapshot
            .oversized
            .iter()
            .map(|f| {
                format!(
                    "{} is over 200 MiB and is not stored for Undo.",
                    printable(&f.path)
                )
            })
            .collect()
    }
}

/// Which snapshot `ragon desk undo` restores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UndoTarget {
    /// Restore the latest task's newest snapshot that differs from the folder (`ragon desk undo`).
    /// Run again, it brings the undone state back.
    Latest,
    /// Go one change further back in this task on every call, only while it owns the newest history
    /// (`--latest-for-task <ID>`, the Work view's "Undo this change").
    LatestForTask(String),
    /// Restore snapshot `N` (`ragon desk undo --change N`).
    Change(u64),
    /// Restore the initial snapshot of the current/latest task, or of a specific task id (`--task`).
    Task(Option<String>),
}

/// Result of `ragon desk undo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UndoOutcome {
    /// Snapshot whose files were restored into the folder.
    pub restored: SnapshotRecord,
    /// Snapshot of the folder's state immediately before the undo, allowing the undo itself to be undone.
    pub saved_present: SnapshotRecord,
    /// Files over 200 MiB left untouched on disk because they cannot be stored in snapshots.
    pub preserved_oversized: Vec<String>,
}

/// Errors produced by snapshot and undo operations.
#[derive(Debug)]
pub enum UndoError {
    Io(io::Error),
    Json(serde_json::Error),
    UnsafeFolder(String),
    UnsafeStore(String),
    InvalidPath(String),
    Git(String),
    NothingToUndo,
    NoDifferentSnapshot,
    SnapshotNotFound(u64),
    TaskNotFound(String),
    StoreCapExceeded { bytes: u64, max_bytes: u64 },
}

impl fmt::Display for UndoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "{err}"),
            Self::Json(err) => write!(f, "corrupt undo metadata: {err}"),
            Self::UnsafeFolder(msg) | Self::UnsafeStore(msg) | Self::InvalidPath(msg) => {
                write!(f, "{msg}")
            }
            Self::Git(msg) => write!(f, "{msg}"),
            Self::NothingToUndo => write!(f, "Nothing to undo in this folder yet."),
            Self::NoDifferentSnapshot => write!(f, "There is no saved change to undo."),
            Self::SnapshotNotFound(id) => write!(
                f,
                "Snapshot #{id} is not available in this folder's undo history."
            ),
            Self::TaskNotFound(task) => write!(
                f,
                "Initial snapshot unavailable for task '{}' in this folder's undo history.",
                printable(task)
            ),
            Self::StoreCapExceeded { max_bytes, .. } => write!(
                f,
                "Folder exceeds the {} MiB Undo store limit; snapshot could not be stored.",
                max_bytes / (1024 * 1024)
            ),
        }
    }
}

impl std::error::Error for UndoError {}

impl From<io::Error> for UndoError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<serde_json::Error> for UndoError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

#[cfg(unix)]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoreMetadata {
    version: u32,
    folder: String,
    next_id: u64,
    snapshots: Vec<SnapshotRecord>,
    #[serde(default)]
    started_tasks: Vec<String>,
    #[cfg(unix)]
    #[serde(default)]
    drafts: Vec<DraftReceipt>,
}

#[cfg(unix)]
#[derive(Debug, Clone, Serialize, Deserialize)]
struct DraftReceipt {
    baseline: u64,
    path: Vec<u8>,
    stamp: workspace::Stamp,
}

/// Said by `ragon desk undo` and by the snapshot hook. Windows is the only target without a store:
/// it needs one that is private by ACL and reaches the folder by handle, so that a link or junction
/// cannot lead it outside.
#[cfg(any(test, not(unix)))]
const NO_UNDO_HERE: &str = "Undo is not available on Windows yet: Ragon keeps no earlier versions of your files there.";

#[cfg(any(test, not(unix)))]
fn unsupported_store() -> UndoError {
    UndoError::UnsafeStore(NO_UNDO_HERE.into())
}

/// Private bare-git snapshot store for one desk folder (`~/.ragon/desk/undo/<folder id>/`).
#[derive(Debug, Clone)]
pub struct SnapshotStore {
    #[cfg(unix)]
    workspace: workspace::Workspace,
    folder: PathBuf,
    folder_id: String,
    store_dir: PathBuf,
    #[cfg(unix)]
    limits: Limits,
}

impl SnapshotStore {
    /// Opens (or initializes) the snapshot store for `folder` under `<ragon_home>/desk/undo/<folder id>/`.
    pub fn open(ragon_home: &Path, folder: &Path) -> Result<Self, UndoError> {
        Self::open_with_limits(ragon_home, folder, Limits::default())
    }

    /// Opens (or initializes) the snapshot store with custom size/age bounds.
    pub fn open_with_limits(
        ragon_home: &Path,
        folder: &Path,
        limits: Limits,
    ) -> Result<Self, UndoError> {
        Self::open_with_home_check(ragon_home, folder, limits, user_home_dir().as_deref())
    }

    #[cfg(unix)]
    pub(crate) fn open_with_home_check(
        ragon_home: &Path,
        folder: &Path,
        limits: Limits,
        system_home: Option<&Path>,
    ) -> Result<Self, UndoError> {
        if ragon_home.as_os_str().is_empty() {
            return Err(UndoError::UnsafeStore("Ragon home path is empty".into()));
        }
        let canonical_folder =
            fs::canonicalize(folder).map_err(|err| {
                UndoError::UnsafeFolder(format!(
                    "desk folder {} cannot be opened: {err}",
                    folder.display()
                ))
            })?;
        for part in canonical_folder.components() {
            if git_store::is_git_reserved_name(part.as_os_str().as_encoded_bytes()) {
                return Err(UndoError::UnsafeFolder(
                    "refusing a Git administrative directory as the desk folder".into(),
                ));
            }
        }
        let workspace = workspace::Workspace::open(&canonical_folder)?;
        if !fs::metadata(&canonical_folder)?.is_dir() {
            return Err(UndoError::UnsafeFolder(format!(
                "{} is not a directory",
                canonical_folder.display()
            )));
        }
        if canonical_folder.parent().is_none() {
            return Err(UndoError::UnsafeFolder(
                "refusing filesystem root as a desk folder".into(),
            ));
        }
        if let Some(home) = system_home
            && let Ok(canon_home) = fs::canonicalize(home)
            && canon_home == canonical_folder
        {
            return Err(UndoError::UnsafeFolder(
                "refusing home directory as a desk folder".into(),
            ));
        }

        let resolved_ragon_home = resolve_nonexistent_path(ragon_home)?;
        let folder_id = Self::folder_id(&canonical_folder);
        let prospective_undo = resolved_ragon_home.join("desk").join("undo");
        if prospective_undo.starts_with(&canonical_folder)
            || canonical_folder.starts_with(&resolved_ragon_home)
        {
            return Err(UndoError::UnsafeFolder(
                "the undo store must be outside the desk folder".into(),
            ));
        }

        let store_dir = ensure_private_store_hierarchy(&resolved_ragon_home, &folder_id)?;
        let canonical_ragon_home =
            fs::canonicalize(&resolved_ragon_home)?;
        let canonical_store_dir = fs::canonicalize(&store_dir)?;
        if canonical_folder.starts_with(&canonical_ragon_home)
            || canonical_store_dir.starts_with(&canonical_folder)
        {
            return Err(UndoError::UnsafeFolder(
                "the undo store must be outside the desk folder".into(),
            ));
        }

        Ok(Self {
            workspace,
            folder: canonical_folder,
            folder_id,
            store_dir,
            limits,
        })
    }

    /// Deterministic 64-hex SHA-256 identifier of a canonical desk folder path.
    pub fn folder_id(canonical_folder: &Path) -> String {
        let mut hasher = Sha256::new();
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            hasher.update(canonical_folder.as_os_str().as_bytes());
        }
        #[cfg(not(unix))]
        {
            hasher.update(canonical_folder.to_string_lossy().as_bytes());
        }
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(64);
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{byte:02x}");
        }
        hex
    }

    /// Resolves Ragon's home folder (`$CODEX_HOME` when set, otherwise `~/.ragon`).
    pub fn resolve_ragon_home(
        codex_home_env: Option<&OsStr>,
        user_home: Option<&Path>,
    ) -> Result<PathBuf, UndoError> {
        if let Some(val) = codex_home_env
            && !val.is_empty()
        {
            return Ok(PathBuf::from(val));
        }
        let home = user_home.ok_or_else(|| {
            UndoError::UnsafeStore("could not determine CODEX_HOME or HOME".into())
        })?;
        Ok(home.join(".ragon"))
    }

    /// Canonical desk folder path managed by this store.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Deterministic `<folder id>` directory name under `~/.ragon/desk/undo/`.
    pub fn id(&self) -> &str {
        &self.folder_id
    }

    /// Path to `~/.ragon/desk/undo/<folder id>/`.
    pub fn store_dir(&self) -> &Path {
        &self.store_dir
    }

    /// Takes a pre-tool-call snapshot of the folder (`SnapshotKind::BeforeChange`).
    pub fn snapshot(&self, task_id: Option<&str>) -> Result<SnapshotOutcome, UndoError> {
        self.snapshot_at(task_id, None, current_epoch_secs())
    }

    /// Takes a pre-tool-call snapshot unless the latest snapshot already records the exact same
    /// folder state as a `BeforeChange` snapshot for the same `task_id`.
    pub fn snapshot_if_changed(&self, task_id: Option<&str>) -> Result<SnapshotOutcome, UndoError> {
        self.snapshot_if_changed_at(task_id, None, current_epoch_secs())
    }

    /// Takes a `BeforeChange` snapshot with an explicit timestamp and optional human-readable label.
    #[cfg(unix)]
    pub fn snapshot_at(
        &self,
        task_id: Option<&str>,
        label: Option<&str>,
        now_secs: u64,
    ) -> Result<SnapshotOutcome, UndoError> {
        self.snapshot_inner(task_id, label, now_secs, false)
    }

    /// Like [`Self::snapshot_if_changed`], with an explicit Unix timestamp and optional label.
    #[cfg(unix)]
    pub fn snapshot_if_changed_at(
        &self,
        task_id: Option<&str>,
        label: Option<&str>,
        now_secs: u64,
    ) -> Result<SnapshotOutcome, UndoError> {
        self.snapshot_inner(task_id, label, now_secs, true)
    }

    #[cfg(unix)]
    fn snapshot_inner(
        &self,
        task_id: Option<&str>,
        label: Option<&str>,
        now_secs: u64,
        dedup_consecutive: bool,
    ) -> Result<SnapshotOutcome, UndoError> {
        let _lock = StoreLock::acquire(&self.store_dir)?;
        ensure_bare_repo(&self.store_dir)?;
        let mut meta = self.load_metadata()?;

        let walk = self
            .workspace
            .capture(&self.store_dir, self.limits.max_file_bytes, SnapshotKind::BeforeChange)?;
        let task = normalize_task_id(task_id);
        if dedup_consecutive
            && let Some(last) = meta.snapshots.last()
            && last.kind == SnapshotKind::BeforeChange
            && last.task_id == task
            && last.empty_dirs == walk.empty_dirs
            && last.oversized == walk.oversized
            && tree_exists(&self.store_dir, last.id)
            && read_snapshot_tree(&self.store_dir, last.id).is_ok_and(|prev| prev == walk.entries)
        {
            return Ok(SnapshotOutcome {
                snapshot: last.clone(),
                store_bytes: directory_bytes(&self.store_dir)?,
                dropped_ids: Vec::new(),
            });
        }

        let id = meta.next_id;
        meta.next_id = id_after(meta.next_id)?;
        let tree = write_snapshot_tree(&self.store_dir, id, &walk.entries)?;

        let task_start = meta.started_tasks.len() < MAX_TRACKED_TASKS
            && !meta.started_tasks.iter().any(|t| t == &task)
            && !meta.snapshots.iter().any(|s| s.task_id == task);
        if task_start {
            meta.started_tasks.push(task.clone());
        }
        let record = SnapshotRecord {
            id,
            tree,
            created_at: now_secs,
            task_id: task,
            kind: SnapshotKind::BeforeChange,
            task_start,
            label: label.map(printable),
            empty_dirs: walk.empty_dirs,
            oversized: walk.oversized,
            stepped_to: None,
        };
        meta.snapshots.push(record.clone());

        let (store_bytes, dropped_ids) =
            match enforce_retention(&self.store_dir, &mut meta, self.limits, now_secs, None) {
                Ok(res) => res,
                Err(err) => {
                    self.save_metadata(&meta)?;
                    return Err(err);
                }
            };
        self.save_metadata(&meta)?;

        Ok(SnapshotOutcome {
            snapshot: record,
            store_bytes,
            dropped_ids,
        })
    }

    /// Lists kept snapshots for this folder in chronological order (oldest to newest).
    #[cfg(unix)]
    pub fn list(&self) -> Result<Vec<SnapshotRecord>, UndoError> {
        if !self.store_dir.join(METADATA_FILE).exists() {
            return Ok(Vec::new());
        }
        let _lock = StoreLock::acquire(&self.store_dir)?;
        Ok(self.load_metadata()?.snapshots)
    }

    /// Restores the folder's files to `target`, taking a snapshot of the present state first so the
    /// undo can itself be undone (§7.3).
    pub fn undo(&self, target: UndoTarget) -> Result<UndoOutcome, UndoError> {
        self.undo_at(target, current_epoch_secs())
    }

    /// Like [`Self::undo`], with an explicit Unix timestamp for deterministic retention testing.
    #[cfg(unix)]
    pub fn undo_at(&self, target: UndoTarget, now_secs: u64) -> Result<UndoOutcome, UndoError> {
        let _lock = StoreLock::acquire(&self.store_dir)?;
        ensure_bare_repo(&self.store_dir)?;
        let mut meta = self.load_metadata()?;
        let latest_task = &meta.snapshots.last().ok_or(UndoError::NothingToUndo)?.task_id;
        if let UndoTarget::LatestForTask(task) = &target
            && task != latest_task
        {
            return Err(UndoError::NothingToUndo);
        }

        // Select against the same captured state that will be saved for redo, under the store lock.
        let present_walk = self
            .workspace
            .capture(&self.store_dir, self.limits.max_file_bytes, SnapshotKind::BeforeUndo)?;
        let target_record = select_target(&self.store_dir, &meta.snapshots, &target, &present_walk)?;
        if !tree_exists(&self.store_dir, target_record.id) {
            return Err(UndoError::SnapshotNotFound(target_record.id));
        }
        let present_id = meta.next_id;
        meta.next_id = id_after(meta.next_id)?;
        let present_tree = write_snapshot_tree(&self.store_dir, present_id, &present_walk.entries)?;

        git_store::sync_recovery(&self.store_dir, present_id)?;

        let mut saved_present = SnapshotRecord {
            id: present_id,
            tree: present_tree,
            created_at: now_secs,
            task_id: target_record.task_id.clone(),
            kind: SnapshotKind::BeforeUndo,
            task_start: false,
            label: Some(format!("before undo to #{}", target_record.id)),
            empty_dirs: present_walk.empty_dirs.clone(),
            oversized: present_walk.oversized.clone(),
            stepped_to: None,
        };

        meta.snapshots.push(saved_present.clone());
        if let Err(err) = enforce_retention(
            &self.store_dir,
            &mut meta,
            self.limits,
            now_secs,
            Some(target_record.id),
        ) {
            if let Some(last) = meta.snapshots.last() {
                let _ = sync_index_to_snapshot(&self.store_dir, last.id);
            }
            self.save_metadata(&meta)?;
            return Err(err);
        }

        // A recovery ID must be selectable after reopening even if cleanup or blob I/O fails.
        self.save_metadata(&meta)?;
        let (preserved_oversized, changed) = self.workspace.restore(
            &self.store_dir,
            &target_record,
            present_walk,
            self.limits.max_file_bytes,
        )?;
        let _ = sync_index_to_snapshot(&self.store_dir, target_record.id);
        if !changed && matches!(target, UndoTarget::Latest | UndoTarget::LatestForTask(_)) {
            return Err(UndoError::NoDifferentSnapshot);
        }
        // Only a restore that worked is a step: a failed one must not offer to bring anything back.
        if matches!(target, UndoTarget::LatestForTask(_)) {
            saved_present.stepped_to = Some(target_record.id);
            if let Some(last) = meta.snapshots.last_mut() {
                last.stepped_to = saved_present.stepped_to;
            }
            self.save_metadata(&meta)?;
        }

        Ok(UndoOutcome {
            restored: target_record,
            saved_present,
            preserved_oversized,
        })
    }

    /// Optional seam for a trusted writer after the guard's pre-write snapshot. Register only
    /// a file this call creates exclusively. On a write error the file remains subject to approval.
    /// No post-hoc observation of a tool or shell write can mint a receipt.
    #[cfg(unix)]
    pub fn create_task_draft(
        &self,
        task_id: &str,
        candidate: &Path,
        write: impl FnOnce(&mut fs::File) -> io::Result<()>,
    ) -> Result<(), UndoError> {
        use std::os::unix::ffi::OsStrExt;
        let path = git_store::candidate_relative(&self.folder, candidate).ok_or_else(|| {
            UndoError::InvalidPath("draft must be inside the desk folder".into())
        })?;
        let rel = git_store::RelPath::from_bytes(path.as_os_str().as_bytes())?;
        let _lock = StoreLock::acquire(&self.store_dir)?;
        let mut meta = self.load_metadata()?;
        let id = self.draft_baseline(&meta, task_id, &rel)?.ok_or_else(|| {
            UndoError::UnsafeFolder("draft needs an available task baseline and a new path".into())
        })?;
        let stamp = self.workspace.create_draft(&self.store_dir, &rel, write)?;
        meta.drafts.retain(|d| d.path != rel.as_bytes());
        meta.drafts.push(DraftReceipt {
            baseline: id,
            path: rel.as_bytes().into(),
            stamp,
        });
        self.save_metadata(&meta)
    }

    /// Only a live creation receipt for this file, baseline and task grants the draft exemption.
    #[cfg(unix)]
    pub fn is_made_in_task(&self, task_id: &str, candidate: &Path) -> Result<bool, UndoError> {
        let _lock = StoreLock::acquire(&self.store_dir)?;
        let meta = self.load_metadata()?;
        let Some((rel, _)) = resolve_candidate_inside_folder(&self.folder, candidate)? else {
            return Ok(false);
        };
        let Some(receipt) = meta.drafts.iter().find(|d| d.path == rel.as_bytes()) else {
            return Ok(false);
        };
        let task = normalize_task_id(Some(task_id));
        if task == DEFAULT_TASK_ID {
            return Ok(false);
        }
        let active = meta.snapshots.iter().any(|s| {
            s.id == receipt.baseline
                && s.task_start
                && s.task_id == task
                && s.kind == SnapshotKind::BeforeChange
        });
        if !active || !tree_exists(&self.store_dir, receipt.baseline) {
            return Ok(false);
        }
        Ok(self.workspace.draft_stamp(&rel)? == Some(receipt.stamp))
    }

    #[cfg(unix)]
    fn draft_baseline(
        &self,
        meta: &StoreMetadata,
        task_id: &str,
        rel: &git_store::RelPath,
    ) -> Result<Option<u64>, UndoError> {
        let task = normalize_task_id(Some(task_id));
        if task == DEFAULT_TASK_ID {
            return Ok(None);
        }
        let Some(baseline) = meta
            .snapshots
            .iter()
            .find(|s| s.task_id == task && s.kind == SnapshotKind::BeforeChange && s.task_start)
        else {
            return Ok(None);
        };
        if !tree_exists(&self.store_dir, baseline.id) {
            return Ok(None);
        }

        let rel_str = rel.display_lossy();
        if baseline
            .oversized
            .iter()
            .any(|o| o.path == rel_str || path_has_dir_prefix(&o.path, &rel_str))
        {
            return Ok(None);
        }
        if baseline
            .empty_dirs
            .iter()
            .any(|d| *d == rel_str || path_has_dir_prefix(d, &rel_str))
        {
            return Ok(None);
        }

        let tree_entries = read_snapshot_tree(&self.store_dir, baseline.id)?;
        if tree_entries.contains_key(rel) {
            return Ok(None);
        }
        if tree_entries.keys().any(|entry| entry.starts_with_dir(rel)) {
            return Ok(None);
        }
        Ok(Some(baseline.id))
    }

    #[cfg(unix)]
    fn load_metadata(&self) -> Result<StoreMetadata, UndoError> {
        let path = self.store_dir.join(METADATA_FILE);
        match read_private_file(&path)? {
            Some(bytes) => {
                let mut meta: StoreMetadata = serde_json::from_slice(&bytes)?;
                if meta.next_id == 0 {
                    meta.next_id = meta
                        .snapshots
                        .iter()
                        .map(|s| s.id)
                        .max()
                        .unwrap_or(0)
                        .saturating_add(1);
                }
                Ok(meta)
            }
            None => Ok(StoreMetadata {
                version: METADATA_VERSION,
                folder: self.folder.display().to_string(),
                next_id: 1,
                snapshots: Vec::new(),
                started_tasks: Vec::new(),
                #[cfg(unix)]
                drafts: Vec::new(),
            }),
        }
    }

    #[cfg(unix)]
    fn save_metadata(&self, meta: &StoreMetadata) -> Result<(), UndoError> {
        let mut bytes = serde_json::to_vec_pretty(meta)?;
        bytes.push(b'\n');
        write_private_file_atomic(&self.store_dir.join(METADATA_FILE), &bytes)
    }
}

#[cfg(any(test, not(unix)))]
fn refuse_unverified_store(_: &Path, _: &Path, _: Limits, _: Option<&Path>) -> Result<SnapshotStore, UndoError> {
    Err(unsupported_store())
}

// These targets refuse open before creating any private-store path.
#[cfg(not(unix))]
impl SnapshotStore {
    pub(crate) fn open_with_home_check(home: &Path, folder: &Path, limits: Limits, system_home: Option<&Path>) -> Result<Self, UndoError> {
        refuse_unverified_store(home, folder, limits, system_home)
    }
    pub fn list(&self) -> Result<Vec<SnapshotRecord>, UndoError> { Err(unsupported_store()) }

    pub fn snapshot_at(
        &self,
        _: Option<&str>,
        _: Option<&str>,
        _: u64,
    ) -> Result<SnapshotOutcome, UndoError> {
        Err(unsupported_store())
    }
    pub fn snapshot_if_changed_at(
        &self,
        _: Option<&str>,
        _: Option<&str>,
        _: u64,
    ) -> Result<SnapshotOutcome, UndoError> {
        Err(unsupported_store())
    }
    pub fn undo_at(&self, _: UndoTarget, _: u64) -> Result<UndoOutcome, UndoError> {
        Err(unsupported_store())
    }
    pub fn create_task_draft(
        &self,
        _: &str,
        _: &Path,
        _: impl FnOnce(&mut fs::File) -> io::Result<()>,
    ) -> Result<(), UndoError> {
        Err(unsupported_store())
    }
    pub fn is_made_in_task(&self, _: &str, _: &Path) -> Result<bool, UndoError> {
        Ok(false)
    }
}

#[cfg(unix)]
fn id_after(id: u64) -> Result<u64, UndoError> {
    id.checked_add(1)
        .ok_or_else(|| UndoError::UnsafeStore("undo snapshot IDs exhausted".into()))
}

#[cfg(unix)]
fn path_has_dir_prefix(path: &str, dir: &str) -> bool {
    path.len() > dir.len()
        && path.starts_with(dir)
        && path.as_bytes().get(dir.len()) == Some(&b'/')
}

#[cfg(unix)]
fn normalize_task_id(task_id: Option<&str>) -> String {
    match task_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(t) => t.to_string(),
        None => DEFAULT_TASK_ID.to_string(),
    }
}

#[cfg(unix)]
fn select_target(
    store_dir: &Path,
    snapshots: &[SnapshotRecord],
    target: &UndoTarget,
    present: &workspace::Scan,
) -> Result<SnapshotRecord, UndoError> {
    match target {
        UndoTarget::Latest | UndoTarget::LatestForTask(_) => {
            let latest = snapshots.last().ok_or(UndoError::NothingToUndo)?;
            let stepping = matches!(target, UndoTarget::LatestForTask(_));
            let mut newest = u64::MAX;
            // Stop at the task boundary: restoring an older state would roll back another task.
            for record in snapshots.iter().rev().take_while(|r| r.task_id == latest.task_id) {
                if record.id > newest {
                    continue;
                }
                // An earlier step left the folder at `id`: what came after it is already undone.
                if let Some(id) = record.stepped_to.filter(|_| stepping) {
                    newest = id;
                    continue;
                }
                if !tree_exists(store_dir, record.id) {
                    return Err(UndoError::SnapshotNotFound(record.id));
                }
                if read_snapshot_tree(store_dir, record.id)? != present.entries
                    || present.folders_differ(record)?
                {
                    return Ok(record.clone());
                }
            }
            Err(UndoError::NoDifferentSnapshot)
        }
        UndoTarget::Change(id) => snapshots
            .iter()
            .find(|s| s.id == *id)
            .cloned()
            .ok_or(UndoError::SnapshotNotFound(*id)),
        UndoTarget::Task(explicit_task) => {
            let task_id = match explicit_task.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(t) => t.to_string(),
                None => snapshots
                    .iter()
                    .rev()
                    .find(|s| s.kind == SnapshotKind::BeforeChange)
                    .or_else(|| snapshots.last())
                    .map(|s| s.task_id.clone())
                    .ok_or(UndoError::NothingToUndo)?,
            };
            snapshots
                .iter()
                .find(|s| s.task_id == task_id && s.kind == SnapshotKind::BeforeChange && s.task_start)
                .cloned()
                .ok_or(UndoError::TaskNotFound(task_id))
        }
    }
}

#[cfg(unix)]
fn enforce_retention(
    store_dir: &Path,
    meta: &mut StoreMetadata,
    limits: Limits,
    now_secs: u64,
    pinned_id: Option<u64>,
) -> Result<(u64, Vec<u64>), UndoError> {
    let mut dropped_ids = Vec::new();

    // 1. Age limit (30 days by default), oldest first.
    let mut kept = Vec::with_capacity(meta.snapshots.len());
    for snap in meta.snapshots.drain(..) {
        let expired = now_secs.saturating_sub(snap.created_at) > limits.max_age_secs;
        if expired && Some(snap.id) != pinned_id {
            let _ = delete_snapshot_ref(store_dir, snap.id);
            dropped_ids.push(snap.id);
        } else {
            kept.push(snap);
        }
    }
    meta.snapshots = kept;

    if !dropped_ids.is_empty() {
        if meta.snapshots.is_empty() {
            reset_index_empty(store_dir)?;
        }
        prune_unreachable_objects(store_dir)?;
    }

    // 2. Per-folder byte cap (2 GiB by default), oldest dropped first.
    let had_unpinned = meta.snapshots.iter().any(|s| Some(s.id) != pinned_id);
    let mut bytes = directory_bytes(store_dir)?;
    let over_cap_bytes = bytes;
    let mut index_cleared_for_cap = false;
    while bytes > limits.max_store_bytes {
        let Some(pos) = meta.snapshots.iter().position(|s| Some(s.id) != pinned_id) else {
            break;
        };
        let removed = meta.snapshots.remove(pos);
        let _ = delete_snapshot_ref(store_dir, removed.id);
        dropped_ids.push(removed.id);
        if !index_cleared_for_cap {
            reset_index_empty(store_dir)?;
            index_cleared_for_cap = true;
        }
        prune_unreachable_objects(store_dir)?;
        bytes = directory_bytes(store_dir)?;
    }

    let all_unpinned_evicted =
        had_unpinned && meta.snapshots.iter().all(|s| Some(s.id) == pinned_id);
    if bytes > limits.max_store_bytes || (index_cleared_for_cap && all_unpinned_evicted) {
        return Err(UndoError::StoreCapExceeded {
            bytes: over_cap_bytes.max(bytes),
            max_bytes: limits.max_store_bytes,
        });
    }

    let kept_ids: BTreeSet<u64> = meta.snapshots.iter().map(|s| s.id).collect();
    #[cfg(unix)]
    meta.drafts.retain(|d| kept_ids.contains(&d.baseline));
    if index_cleared_for_cap
        && let Some(last) = meta.snapshots.last()
        && kept_ids.contains(&last.id)
    {
        let _ = git_store::sync_index_to_snapshot(store_dir, last.id);
        bytes = directory_bytes(store_dir)?;
        if bytes > limits.max_store_bytes {
            reset_index_empty(store_dir)?;
            bytes = directory_bytes(store_dir)?;
        }
    }

    Ok((bytes, dropped_ids))
}

#[cfg(unix)]
fn resolve_nonexistent_path(path: &Path) -> Result<PathBuf, UndoError> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    if let Ok(meta) = fs::symlink_metadata(&abs) {
        if meta.file_type().is_symlink() {
            return Err(UndoError::UnsafeStore(format!(
                "refusing symbolic link at {}",
                abs.display()
            )));
        }
        return Ok(fs::canonicalize(&abs)?);
    }

    let mut suffix = Vec::new();
    let mut cur: &Path = &abs;
    loop {
        if let Ok(canon) = fs::canonicalize(cur) {
            let mut out = canon;
            for part in suffix.iter().rev() {
                out.push(part);
            }
            return Ok(out);
        }
        let Some(parent) = cur.parent() else {
            return Err(UndoError::UnsafeStore(format!(
                "cannot resolve store base directory for {}",
                path.display()
            )));
        };
        match cur.components().next_back() {
            Some(std::path::Component::Normal(name)) => suffix.push(name.to_os_string()),
            Some(std::path::Component::CurDir) => {}
            Some(std::path::Component::ParentDir) => {
                return Err(UndoError::UnsafeStore(format!(
                    "refusing '..' in non-existent store path {}",
                    path.display()
                )));
            }
            _ => {}
        }
        cur = parent;
    }
}

fn current_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
}

/// Strips ASCII/Unicode control characters (except space) before printing untrusted file names.
pub fn printable(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CliAction {
    Help,
    List {
        folder: Option<PathBuf>,
        json: bool,
    },
    Undo {
        folder: Option<PathBuf>,
        target: UndoTarget,
        json: bool,
    },
}

fn parse_cli_args(args: &[String]) -> Result<CliAction, String> {
    let mut folder: Option<PathBuf> = None;
    let mut change: Option<u64> = None;
    let mut task = false;
    let mut latest_for_task = None;
    let mut list = false;
    let mut json = false;
    let mut i = 0;

    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => return Ok(CliAction::Help),
            "--json" => json = true,
            "--list" => list = true,
            "--task" => task = true,
            "--latest-for-task" => {
                i += 1;
                let Some(id) = args.get(i).filter(|id| !id.trim().is_empty() && !id.starts_with('-')) else {
                    return Err(format!("missing task id after '{arg}'\n{CLI_USAGE}"));
                };
                latest_for_task = Some(id.clone());
            }
            "-C" | "--folder" => {
                i += 1;
                let Some(val) = args.get(i).filter(|v| !v.is_empty()) else {
                    return Err(format!("missing folder path after '{arg}'\n{CLI_USAGE}"));
                };
                folder = Some(PathBuf::from(val));
            }
            "--change" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    return Err(format!("missing snapshot number after '--change'\n{CLI_USAGE}"));
                };
                change = Some(parse_change_id(val)?);
            }
            _ if arg.starts_with("--folder=") => {
                let val = &arg["--folder=".len()..];
                if val.is_empty() {
                    return Err(format!("empty folder path in '{arg}'\n{CLI_USAGE}"));
                }
                folder = Some(PathBuf::from(val));
            }
            _ if arg.starts_with("--change=") => {
                let val = &arg["--change=".len()..];
                change = Some(parse_change_id(val)?);
            }
            _ => {
                return Err(format!(
                    "unknown argument '{}'\n{CLI_USAGE}",
                    printable(arg)
                ));
            }
        }
        i += 1;
    }

    if latest_for_task.is_some() && (list || change.is_some() || task) {
        return Err(format!(
            "'--latest-for-task' cannot be combined with '--list', '--change' or '--task'\n{CLI_USAGE}"
        ));
    }
    if list && (change.is_some() || task) {
        return Err(format!(
            "'--list' cannot be combined with '--change' or '--task'\n{CLI_USAGE}"
        ));
    }
    if change.is_some() && task {
        return Err(format!(
            "'--change' and '--task' cannot be used together\n{CLI_USAGE}"
        ));
    }
    if list {
        return Ok(CliAction::List { folder, json });
    }
    let target = if let Some(id) = latest_for_task {
        UndoTarget::LatestForTask(id)
    } else if let Some(id) = change {
        UndoTarget::Change(id)
    } else if task {
        UndoTarget::Task(None)
    } else {
        UndoTarget::Latest
    };
    Ok(CliAction::Undo {
        folder,
        target,
        json,
    })
}

fn parse_change_id(raw: &str) -> Result<u64, String> {
    match raw.parse::<u64>() {
        Ok(id) if id >= 1 => Ok(id),
        _ => Err(format!(
            "invalid change number '{}' (expected a positive integer)\n{CLI_USAGE}",
            printable(raw)
        )),
    }
}

/// Entry point for `ragon desk undo …`.
pub fn run_cli(args: &[String]) -> i32 {
    let cwd = std::env::current_dir().ok();
    let codex_home = std::env::var_os("CODEX_HOME");
    let user_home = user_home_dir();
    let desk_folder = std::env::var_os(DESK_FOLDER_ENV);
    let desk_task = std::env::var(DESK_TASK_ENV).ok();
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();
    run_cli_with_io(
        args,
        cwd.as_deref(),
        codex_home.as_deref(),
        user_home.as_deref(),
        desk_folder.as_deref(),
        desk_task.as_deref(),
        &mut stdout,
        &mut stderr,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_cli_with_io(
    args: &[String],
    cwd: Option<&Path>,
    codex_home: Option<&OsStr>,
    user_home: Option<&Path>,
    desk_folder_env: Option<&OsStr>,
    desk_task_env: Option<&str>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let action = match parse_cli_args(args) {
        Ok(a) => a,
        Err(msg) => {
            let _ = writeln!(stderr, "{msg}");
            return 2;
        }
    };

    if matches!(action, CliAction::Help) {
        let _ = writeln!(stdout, "{CLI_USAGE}");
        return 0;
    }

    let ragon_home = match SnapshotStore::resolve_ragon_home(codex_home, user_home) {
        Ok(p) => p,
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return 1;
        }
    };

    let pick_folder = |explicit: Option<PathBuf>| -> Result<PathBuf, String> {
        if let Some(p) = explicit {
            return Ok(p);
        }
        if let Some(env_dir) = desk_folder_env
            && !env_dir.is_empty()
        {
            return Ok(PathBuf::from(env_dir));
        }
        cwd.map(Path::to_path_buf)
            .ok_or_else(|| "could not determine working folder".to_string())
    };

    match action {
        CliAction::Help => 0,
        CliAction::List { folder, json } => {
            let folder_path = match pick_folder(folder) {
                Ok(p) => p,
                Err(msg) => {
                    let _ = writeln!(stderr, "{msg}");
                    return 1;
                }
            };
            let store = match SnapshotStore::open_with_home_check(
                &ragon_home,
                &folder_path,
                Limits::default(),
                user_home,
            ) {
                Ok(s) => s,
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    return 1;
                }
            };
            let records = match store.list() {
                Ok(r) => r,
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    return 1;
                }
            };
            if json {
                match serde_json::to_string_pretty(&records) {
                    Ok(s) => {
                        let _ = writeln!(stdout, "{s}");
                    }
                    Err(err) => {
                        let _ = writeln!(stderr, "{err}");
                        return 1;
                    }
                }
            } else if records.is_empty() {
                let _ = writeln!(stdout, "No snapshots recorded for this folder.");
            } else {
                for r in &records {
                    let kind = match r.kind {
                        SnapshotKind::BeforeChange => "change",
                        SnapshotKind::BeforeUndo => "undo",
                    };
                    let _ = writeln!(
                        stdout,
                        "#{}  {}  task={}  at={}",
                        r.id,
                        kind,
                        printable(&r.task_id),
                        r.created_at
                    );
                }
            }
            0
        }
        CliAction::Undo {
            folder,
            mut target,
            json,
        } => {
            let folder_path = match pick_folder(folder) {
                Ok(p) => p,
                Err(msg) => {
                    let _ = writeln!(stderr, "{msg}");
                    return 1;
                }
            };
            let store = match SnapshotStore::open_with_home_check(
                &ragon_home,
                &folder_path,
                Limits::default(),
                user_home,
            ) {
                Ok(s) => s,
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    return 1;
                }
            };
            if let UndoTarget::Task(None) = &target
                && let Some(env_task) = desk_task_env.map(str::trim).filter(|s| !s.is_empty())
                && let Ok(records) = store.list()
                && records.iter().any(|r| r.task_id == env_task)
            {
                target = UndoTarget::Task(Some(env_task.to_string()));
            }
            let outcome = match store.undo(target) {
                Ok(o) => o,
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    return 1;
                }
            };
            for f in &outcome.saved_present.oversized {
                let _ = writeln!(
                    stderr,
                    "Note: {} is over 200 MiB and was not stored for Undo.",
                    printable(&f.path)
                );
            }
            for path in &outcome.preserved_oversized {
                let _ = writeln!(
                    stderr,
                    "Note: {} is over 200 MiB and was left in place.",
                    printable(path)
                );
            }
            if json {
                match serde_json::to_string_pretty(&outcome) {
                    Ok(s) => {
                        let _ = writeln!(stdout, "{s}");
                    }
                    Err(err) => {
                        let _ = writeln!(stderr, "{err}");
                        return 1;
                    }
                }
            } else {
                let _ = writeln!(
                    stdout,
                    "Restored {} to snapshot #{} (present state saved as snapshot #{}; run 'ragon desk undo' to undo this undo).",
                    printable(&store.folder().display().to_string()),
                    outcome.restored.id,
                    outcome.saved_present.id
                );
            }
            0
        }
    }
}

#[cfg(test)]
mod private_store_gate {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_public_store_refuses_before_filesystem_access() {
        // Even invalid inputs receive the platform refusal before any path lookup.
        let home = Path::new("");
        let documents = Path::new("");
        let result = SnapshotStore::open(home, documents);
        assert!(
            matches!(result, Err(UndoError::UnsafeStore(message)) if message == NO_UNDO_HERE)
        );
    }

    /// The command as typed, for the restore and for the list: the plain sentence and exit 1.
    #[cfg(windows)]
    #[test]
    fn the_undo_command_says_that_windows_has_no_undo() {
        let temp = tempfile::tempdir().unwrap();
        for args in [vec![], vec!["--list".to_string()], vec!["--task".to_string()]] {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = run_cli_with_io(
                &args, Some(temp.path()), None, Some(temp.path()), None, Some("t1"), &mut out, &mut err,
            );
            assert_eq!(code, 1, "{args:?}");
            assert!(out.is_empty());
            assert_eq!(String::from_utf8(err).unwrap().trim_end(), NO_UNDO_HERE);
        }
    }

    #[test]
    fn unverified_platform_refuses_new_and_existing_homes_before_store_io() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("desk");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("document"), b"private").unwrap();
        let home = temp.path().join("app-home");
        for existing in [false, true] {
            if existing {
                fs::create_dir(&home).unwrap();
            }
            let result = refuse_unverified_store(&home, &folder, Limits::default(), None);
            let error = result.unwrap_err();
            assert!(matches!(error, UndoError::UnsafeStore(_)));
            assert_eq!(error.to_string(), "Undo is not available on Windows yet: Ragon keeps no earlier versions of your files there.");
            #[cfg(not(unix))]
            assert!(matches!(
                SnapshotStore::open(&home, &folder),
                Err(UndoError::UnsafeStore(_))
            ));
            assert_eq!(home.exists(), existing);
            assert!(!home.join("desk").exists());
            assert_eq!(fs::read(folder.join("document")).unwrap(), b"private");
        }
    }
}
