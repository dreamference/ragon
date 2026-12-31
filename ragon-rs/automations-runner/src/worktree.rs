//! The working copy of a run (§4.4 step 2) and what changed in it (steps 7 and 8).
//!
//! Every git command goes through `ragon-safegit`: the agent can write a checkout's config, and
//! the runner runs git outside the sandbox.

use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use ragon_automations::{AutomationStore, RunRecord, RunState};

fn git(dir: &Path, args: &[&str]) -> Result<Output, String> {
    ragon_safegit::output(dir, args).map_err(|e| format!("git {}: {e}", args.first().unwrap_or(&"")))
}

fn text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Whether `dir` is inside a Git work tree.
pub fn is_git_repo(dir: &Path) -> bool {
    git(dir, &["rev-parse", "--is-inside-work-tree"])
        .map(|o| o.status.success() && text(&o).trim() == "true")
        .unwrap_or(false)
}

/// Where a run's managed worktree lives: `$CODEX_HOME/session-worktrees/<run>`.
pub fn worktree_path(codex_home: &Path, run_id: &str) -> PathBuf {
    codex_home.join("session-worktrees").join(run_id)
}

/// The branch of a run: `automation/<id>/<run>`.
pub fn branch_name(automation_id: &str, run_id: &str) -> String {
    format!("automation/{automation_id}/{run_id}")
}

/// How long a checkout or a snapshot of a large repository may take.
pub const LONG_TIMEOUT: Duration = Duration::from_secs(300);

fn git_long(dir: &Path, args: &[&str]) -> Result<Output, String> {
    ragon_safegit::command(dir, args).and_then(|cmd| ragon_safegit::run(cmd, LONG_TIMEOUT))
        .map_err(|e| format!("git {}: {e}", args.iter().find(|a| !a.starts_with('-') && !a.contains('=')).unwrap_or(&"")))
}

/// Whether a worktree folder or a branch of this name is already there: another run's, which this
/// run must neither use nor remove.
pub fn exists(project: &Path, dest: &Path, branch: &str) -> bool {
    dest.exists()
        || git(project, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")])
            .map(|o| o.status.success())
            .unwrap_or(true)
}

/// A commit at HEAD, or an unborn branch whose target ref has yet to be created.
pub(crate) fn head(dir: &Path) -> Result<Option<String>, String> {
    let head = git(dir, &["rev-parse", "--verify", "--quiet", "HEAD"])?;
    if head.status.success() {
        return Ok(Some(text(&head)));
    }
    if head.status.code() == Some(1) {
        let branch = git(dir, &["symbolic-ref", "--quiet", "HEAD"])?;
        if branch.status.success()
            && git(dir, &["show-ref", "--verify", "--quiet", text(&branch).trim()])?
                .status.code() == Some(1)
        {
            return Ok(None);
        }
    }
    Err("cannot resolve HEAD".to_string())
}

/// `git worktree add <dest> -b <branch> HEAD` in `project`.
pub fn add(project: &Path, dest: &Path, branch: &str) -> Result<(), String> {
    if matches!(head(project), Ok(None)) {
        return Err("create an initial commit before running an automation in a worktree".to_string());
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let dest_arg = dest.to_string_lossy();
    // No repository hook runs: a hook the agent wrote in an earlier run would otherwise execute
    // here, outside the sandbox and the scope, with nobody watching.
    let out = git_long(
        project,
        &["-c", "core.hooksPath=/dev/null", "worktree", "add", &dest_arg, "-b", branch, "HEAD"],
    )?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "git worktree add failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// `git status --porcelain`, the snapshot compared before and after a local run.
pub fn porcelain(dir: &Path) -> String {
    git(dir, &["status", "--porcelain"])
        .map(|o| text(&o))
        .unwrap_or_default()
}

/// The diff stat of the run's changes: tracked changes against HEAD, plus a count of new files.
pub fn diff_stat(dir: &Path) -> String {
    let mut stat = git(dir, &["diff", "--stat", "HEAD"])
        .map(|o| text(&o).trim().to_owned())
        .unwrap_or_default();
    let untracked = porcelain(dir).lines().filter(|l| l.starts_with("??")).count();
    if untracked > 0 {
        if !stat.is_empty() {
            stat.push('\n');
        }
        stat.push_str(&format!("{untracked} untracked file(s)"));
    }
    stat
}

/// Removes a managed worktree and its branch (a run skipped after the worktree was made).
pub fn remove(project: &Path, dest: &Path, branch: &str) {
    let dest_arg = dest.to_string_lossy();
    let _ = git(project, &["worktree", "remove", "--force", &dest_arg]);
    let _ = git(project, &["branch", "-D", branch]);
}

/// Nothing staged, changed, untracked or ignored, and Git could tell.
fn is_clean(dir: &Path) -> bool {
    git_long(dir, &["status", "--porcelain", "--untracked-files=all", "--ignored=matching", "--ignore-submodules=none"])
        .is_ok_and(|out| out.status.success() && out.stdout.is_empty())
}

/// Removes the run checkouts beyond the `keep` newest ones. A pinned or unfinished run keeps its
/// own, and so does a checkout with anything only it holds; the count then stays above `keep`.
pub(crate) fn enforce_cap(store: &AutomationStore, keep: usize) {
    let Ok(records) = store.list_runs(None, None) else { return };
    let root = store.codex_home().join("session-worktrees");
    let mut kept: Vec<(i64, i64, &RunRecord, u32, &str, Option<&str>)> = Vec::new();
    for rec in &records {
        let ended = rec.ended_at_ms.or(rec.started_at_ms).unwrap_or(rec.scheduled_at_ms);
        let current = (u32::MAX, rec.worktree.as_deref(), rec.branch.as_deref());
        let earlier = rec.earlier_attempts.iter().map(|a| (a.attempt, a.worktree.as_deref(), a.branch.as_deref()));
        for (attempt, path, branch) in earlier.chain([current]) {
            // Only a folder the runner made: never a link, never a Night Shift checkout.
            if let Some(path) = path
                && Path::new(path).parent() == Some(root.as_path())
                && std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
            {
                kept.push((ended, rec.scheduled_at_ms, rec, attempt, path, branch));
            }
        }
    }
    kept.sort_by(|a, b| (b.0, b.1, &b.2.run_id, b.3).cmp(&(a.0, a.1, &a.2.run_id, a.3)));
    for &(_, _, rec, attempt, path, branch) in kept.iter().skip(keep) {
        let Some(branch) = branch else { continue };
        // Looked at before the store is locked: a kept checkout with work in it stays for good,
        // and other runs must not wait while Git reads each of them. Nor is Git run in the
        // checkout of an unfinished run.
        let unfinished = matches!(rec.state, RunState::Starting | RunState::Running | RunState::NeedsApproval);
        if rec.pinned || unfinished || !evictable(Path::new(path), branch) {
            continue;
        }
        let _ = store.update_ended_run(&rec.automation_id, &rec.run_id, |stored| {
            let (worktree, stored_branch) = if attempt == u32::MAX {
                (&mut stored.worktree, &mut stored.branch)
            } else {
                let Some(earlier) = stored.earlier_attempts.iter_mut().find(|a| a.attempt == attempt) else {
                    return false;
                };
                (&mut earlier.worktree, &mut earlier.branch)
            };
            if worktree.as_deref() != Some(path) || stored_branch.as_deref() != Some(branch) {
                return false;
            }
            let Some(branch_deleted) = evict(Path::new(path), branch) else { return false };
            *worktree = None;
            if branch_deleted {
                *stored_branch = None;
            }
            true
        });
    }
}

/// The checkout is on the run's own branch and holds nothing unsaved.
fn evictable(dest: &Path, branch: &str) -> bool {
    git(dest, &["symbolic-ref", "--quiet", "HEAD"])
        .is_ok_and(|out| out.status.success() && text(&out).trim() == format!("refs/heads/{branch}"))
        && is_clean(dest)
}

/// Removes an older run's checkout when it is on its own branch with nothing unsaved, after saving
/// its `HEAD` as a snapshot. `None`: the checkout stays; else whether the branch went too.
fn evict(dest: &Path, branch: &str) -> Option<bool> {
    let line = |args: &[&str]| {
        git(dest, args).ok().filter(|out| out.status.success()).map(|out| text(&out).trim().to_owned())
    };
    // Again, now that the store is locked: it may have changed since the first look.
    if !evictable(dest, branch) {
        return None;
    }
    let commit = head(dest).ok()??;
    let commit = commit.trim();
    let repository = PathBuf::from(line(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?);
    let snapshot = format!("refs/ragon/snapshots/{}", dest.file_name()?.to_str()?);
    // Create only: an older snapshot of this name is never overwritten.
    let saved = git(&repository, &["update-ref", &snapshot, commit, ""]).is_ok_and(|out| out.status.success())
        || line(&["rev-parse", "--verify", "--quiet", &snapshot]).as_deref() == Some(commit);
    let removed = saved
        && git_long(&repository, &["-c", "core.hooksPath=/dev/null", "worktree", "remove", "--", &dest.to_string_lossy()])
            .is_ok_and(|out| out.status.success());
    removed.then(|| delete_merged_branch(&repository, branch))
}

/// Remove a quiet checkout only while its original branch and clean tree are still there.
pub(crate) fn remove_quiet(
    project: &Path,
    dest: &Path,
    branch: &str,
    original_head: &str,
    checkout_id: &str,
) -> bool {
    let branch_ref = format!("refs/heads/{branch}");
    let on_branch = git(dest, &["symbolic-ref", "--quiet", "HEAD"])
        .is_ok_and(|out| out.status.success() && text(&out).trim() == branch_ref);
    if !on_branch || !matches!(head(dest), Ok(Some(oid)) if oid.trim() == original_head.trim()) {
        return false;
    }

    let snapshot = format!("refs/ragon/snapshots/{checkout_id}");
    is_clean(dest)
        && git(project, &["update-ref", &snapshot, original_head.trim(), ""])
            .is_ok_and(|out| out.status.success())
        && git_long(project, &["-c", "core.hooksPath=/dev/null", "worktree", "remove", "--", &dest.to_string_lossy()])
            .is_ok_and(|out| out.status.success())
}

pub(crate) fn delete_merged_branch(project: &Path, branch: &str) -> bool {
    git(project, &["branch", "-d", "--", branch]).is_ok_and(|out| out.status.success())
}

/// The folder of `dir` inside its repository (`git rev-parse --show-prefix`), empty at the root.
pub fn prefix(dir: &Path) -> PathBuf {
    git(dir, &["rev-parse", "--show-prefix"])
        .map(|o| PathBuf::from(text(&o).trim().trim_end_matches('/')))
        .unwrap_or_default()
}

/// What a run is compared against: the status, the tracked diff (so an edit to a file that was
/// already dirty shows) and `HEAD` (so a commit shows). `None` when git failed or timed out: the
/// caller must not read that as "nothing changed".
pub fn snapshot(dir: &Path) -> Option<String> {
    let status = git_long(dir, &["status", "--porcelain"]).ok().filter(|o| o.status.success())?;
    let head = head(dir).ok()?;
    let diff_against = if head.is_some() { "HEAD" } else { "--cached" };
    let diff = git_long(dir, &["diff", diff_against]).ok().filter(|o| o.status.success())?;
    let Some(head) = head else {
        let unstaged = git_long(dir, &["diff"]).ok().filter(|o| o.status.success())?;
        return Some(format!("{}\n--\n{}\n--\n{}", text(&status), text(&diff), text(&unstaged)));
    };
    Some(format!("{}\n--\n{}\n--\n{head}", text(&status), text(&diff)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unborn_repo_has_a_local_baseline() {
        let project = tempfile::tempdir().unwrap();
        let dir = project.path();
        assert!(git(dir, &["init", "--initial-branch=main"]).unwrap().status.success());
        let before = snapshot(dir).expect("an unborn repository has a baseline");
        assert_eq!(snapshot(dir).as_deref(), Some(before.as_str()));
        std::fs::write(dir.join("notes.txt"), "new").unwrap();
        assert_ne!(snapshot(dir).as_deref(), Some(before.as_str()));
    }

    #[test]
    fn unborn_repo_cannot_create_an_automation_worktree() {
        let project = tempfile::tempdir().unwrap();
        let dir = project.path();
        assert!(git(dir, &["init", "--initial-branch=main"]).unwrap().status.success());
        let dest = dir.join("checkout");
        let err = add(dir, &dest, "automation/test/run").unwrap_err();
        assert!(err.contains("initial commit"), "{err}");
        assert!(!dest.exists());
    }
}
