//! Whether removing a git worktree would delete another repository with it. A snapshot commit holds a
//! repository inside the worktree only as a commit id, or not at all when its folder is ignored.

use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

/// The first folder in the worktree `wt`, or in the git data that is removed with it, that belongs to
/// another repository: a clone, a submodule that was checked out, or files in the folder of one that
/// was not. Answers its name and where it is. `tree` is the snapshot's, or a commit whose submodules
/// count. The desktop app's check (`nestedWork` in worktree.ts) also lets a clone go when a repository
/// on this machine has all its commits; this one does not.
pub fn nested_repository(wt: &Path, tree: &str) -> Result<Option<(String, PathBuf)>, String> {
    let links: Vec<PathBuf> = git(wt, &["ls-tree", "-r", "-d", "-z", "--full-tree", tree])?
        .split('\0')
        .filter(|line| line.starts_with("160000 "))
        .filter_map(|line| line.split_once('\t'))
        .map(|(_, path)| wt.join(path))
        .collect();
    for link in links {
        let held = match std::fs::symlink_metadata(&link) {
            Ok(meta) if meta.is_dir() => entries(&link)?.next().is_some(),
            Ok(_) => true,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
            Err(err) => return Err(format!("{}: {err}", link.display())),
        };
        if held {
            return Ok(Some((shown(&link, wt), link)));
        }
    }
    let git_dir = PathBuf::from(git(wt, &["rev-parse", "--path-format=absolute", "--git-dir"])?.trim_end());
    // Where the worktree's own submodules keep their commits, also after `git submodule deinit`.
    let modules = git_dir.join("modules");
    if let Some(found) = repository_under(wt)? {
        return Ok(Some((shown(&found, wt), found)));
    }
    match std::fs::symlink_metadata(&modules) {
        Ok(_) => Ok(repository_under(&modules)?.map(|found| (shown(&found, &modules), found))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("{}: {err}", modules.display())),
    }
}

fn shown(path: &Path, root: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

fn entries(dir: &Path) -> Result<std::fs::ReadDir, String> {
    std::fs::read_dir(dir).map_err(|err| format!("{}: {err}", dir.display()))
}

/// The first folder below `root` that is a repository, with a work tree or bare. Links are not followed.
fn repository_under(root: &Path) -> Result<Option<PathBuf>, String> {
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let (mut dot_git, mut head, mut refs, mut objects) = (false, false, false, false);
        for entry in entries(&dir)? {
            let entry = entry.map_err(|err| format!("{}: {err}", dir.display()))?;
            let name = entry.file_name();
            // The file systems of Windows and macOS find `.git` under any case.
            dot_git |= name.eq_ignore_ascii_case(".git");
            head |= name == "HEAD";
            refs |= name == "refs";
            objects |= name == "objects";
            if entry.file_type().map_err(|err| format!("{}: {err}", entry.path().display()))?.is_dir() {
                pending.push(entry.path());
            }
        }
        if dir != root && (dot_git || (objects && (head || refs))) {
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let output = crate::command(dir, args).and_then(|cmd| crate::run(cmd, Duration::from_secs(60))).map_err(|err| err.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q", "-b", "main"]).unwrap();
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        std::fs::write(dir.join(".gitignore"), "build/\n").unwrap();
        git(dir, &["add", "-A"]).unwrap();
        git(dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "init"]).unwrap();
    }

    #[test]
    fn a_clone_and_a_bare_mirror_are_found_and_build_output_is_not() {
        let root = std::env::temp_dir().join(format!("ragon-safegit-nested-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (repo, wt) = (root.join("repo"), root.join("wt"));
        repository(&repo);
        git(&repo, &["worktree", "add", "-q", "--detach", &wt.to_string_lossy(), "HEAD"]).unwrap();
        std::fs::create_dir_all(wt.join("build/objects")).unwrap();
        assert_eq!(nested_repository(&wt, "HEAD"), Ok(None));
        for (folder, kind) in [("build/clone", "--no-hardlinks"), ("build/mirror.git", "--mirror")] {
            let held = wt.join(folder);
            git(&root, &["clone", "-q", kind, &repo.to_string_lossy(), &held.to_string_lossy()]).unwrap();
            assert_eq!(nested_repository(&wt, "HEAD"), Ok(Some((folder.to_string(), held.clone()))));
            std::fs::remove_dir_all(&held).unwrap();
        }
        assert!(nested_repository(&wt, "no-such-commit").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
