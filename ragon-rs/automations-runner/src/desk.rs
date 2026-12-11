//! Scheduled desk tasks (DK-6, `specs/DREAMFERENCE_RAGON_DESK_WORK.md` §18): a run whose folder is a
//! desk folder is an ordinary automation, plus the same undo snapshot a live desk task has (§7.3).
//!
//! The snapshot is taken by the runner itself before the thread starts, under the run id as the
//! task id, so `ragon desk undo -C <folder> --task <run id>` puts the folder back as it was before
//! the run. It does not wait for the app-server's `PreToolUse` hook: that hook may not be loaded
//! in an unattended thread, and a run that cannot be undone must not start (the run fails).

use std::fs;
use std::path::Path;

use ragon_desk::undo::SnapshotStore;

/// Top-level entries that make a folder a code project (§6.1). Kept in sync with
/// `PROJECT_FILES` in `ragon-rs/desk/src/snapshot.rs`; entries starting with `*.` match by suffix.
pub const PROJECT_FILES: &[&str] = &[
    ".git", "package.json", "Cargo.toml", "pyproject.toml", "setup.py", "setup.cfg", "Pipfile",
    "go.mod", "go.work", "pom.xml", "build.gradle", "build.gradle.kts", "settings.gradle",
    "settings.gradle.kts", "build.sbt", "CMakeLists.txt", "Makefile", "GNUmakefile", "meson.build",
    "BUILD", "BUILD.bazel", "WORKSPACE", "WORKSPACE.bazel", "flake.nix", "Gemfile", "composer.json",
    "mix.exs", "pubspec.yaml", "Package.swift", "deno.json", "deno.jsonc", "tsconfig.json",
    "*.sln", "*.csproj", "*.fsproj", "*.vbproj", "*.xcodeproj", "*.xcworkspace",
];

fn is_marker(lower: &str) -> bool {
    lower == "git~1"
        || PROJECT_FILES.iter().any(|m| match m.strip_prefix('*') {
            Some(suffix) => {
                let suffix = suffix.to_ascii_lowercase();
                lower.len() > suffix.len() && lower.ends_with(&suffix)
            }
            None => lower == m.to_ascii_lowercase(),
        })
}

/// Whether `folder` is a desk folder: an existing directory that is not the filesystem root or the
/// user's home and carries none of [`PROJECT_FILES`] at its top level. The caller has already
/// ruled out a Git work tree.
pub fn is_desk_folder(folder: &Path, user_home: Option<&Path>) -> bool {
    let Ok(canonical) = fs::canonicalize(folder) else { return false };
    if !canonical.is_dir() || canonical.parent().is_none() {
        return false;
    }
    if let Some(home) = user_home.and_then(|h| fs::canonicalize(h).ok())
        && home == canonical
    {
        return false;
    }
    let Ok(entries) = fs::read_dir(&canonical) else { return false };
    for entry in entries {
        // An entry that cannot be read is unknown: not a desk folder (the safer answer is no
        // automatic claim, and the run keeps its ordinary behaviour).
        let Ok(entry) = entry else { return false };
        if is_marker(&entry.file_name().to_string_lossy().to_ascii_lowercase()) {
            return false;
        }
    }
    true
}

/// Takes the run's undo snapshot of `folder` under `codex_home`, task id = `run_id`.
pub fn snapshot_before_run(codex_home: &Path, folder: &Path, run_id: &str) -> Result<Vec<String>, String> {
    let store = SnapshotStore::open(codex_home, folder).map_err(|e| e.to_string())?;
    let outcome = store.snapshot(Some(run_id)).map_err(|e| e.to_string())?;
    // A retry can reuse the retained task start. A saturated or pruned history
    // can still accept another change snapshot without granting task-level undo.
    let retained = store.list().map_err(|error| error.to_string())?;
    if !retained.iter().any(|entry| entry.task_start && entry.task_id == run_id && entry.kind == ragon_desk::undo::SnapshotKind::BeforeChange) {
        return Err("no retained undo baseline for this run".into());
    }
    if outcome.snapshot.oversized.len() > 32 {
        return Err("more than 32 files are excluded from undo; inspect the folder before running".into());
    }
    Ok(outcome.oversized_notices())
}
