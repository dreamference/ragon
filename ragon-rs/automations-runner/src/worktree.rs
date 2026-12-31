//! The working copy of a run (§4.4 step 2) and what changed in it (steps 7 and 8).
//!
//! Every git command goes through `ragon-safegit`: the agent can write a checkout's config, and
//! the runner runs git outside the sandbox.

use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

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

    let clean = git_long(dest, &["status", "--porcelain", "--untracked-files=all", "--ignored=matching", "--ignore-submodules=none"])
        .is_ok_and(|out| out.status.success() && out.stdout.is_empty());
    let snapshot = format!("refs/ragon/snapshots/{checkout_id}");
    clean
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
