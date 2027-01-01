//! Whether removing a git worktree would delete another repository with it. A snapshot commit holds a
//! repository inside the worktree only as a commit id, or not at all when its folder is ignored.

use std::io::ErrorKind;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

/// The folders in the worktree `wt`, and in the git data that is removed with it, that belong to
/// another repository: a clone, a submodule that was checked out (its folder and its git data), or
/// files in the folder of one that was not. Answers the name and the place of each. `tree` is the
/// snapshot's, or a commit whose submodules count. The desktop app's check (`nestedWork` in
/// worktree.ts) also lets a clone go when a repository on this machine has all its commits; this one
/// does not.
pub fn nested_repositories(wt: &Path, tree: &str) -> Result<Vec<(String, PathBuf)>, String> {
    let mut found = Vec::new();
    let listed = git(wt, &["ls-tree", "-r", "-d", "-z", "--full-tree", tree])?;
    for line in listed.split(|byte| *byte == 0).filter(|line| line.starts_with(b"160000 ")) {
        let tab = line.iter().position(|byte| *byte == b'\t').ok_or("git ls-tree wrote a line without a name")?;
        let link = wt.join(git_path(&line[tab + 1..])?);
        let held = match std::fs::symlink_metadata(&link) {
            Ok(meta) if meta.is_dir() => entries(&link)?.next().is_some(),
            Ok(_) => true,
            Err(err) if err.kind() == ErrorKind::NotFound => false,
            Err(err) => return Err(format!("{}: {err}", link.display())),
        };
        if held {
            found.push(link);
        }
    }
    repositories_under(wt, &mut found)?;
    let git_dir = git_line(wt, &["rev-parse", "--path-format=absolute", "--git-dir"])?;
    let mut named: Vec<_> = found.into_iter().map(|place| (shown(&place, wt), place)).collect();
    named.extend(in_git_data(&git_dir)?);
    Ok(named)
}

/// The same for a worktree of `source` whose folder `wt` is gone: moved or deleted by hand. The git
/// data it leaves behind still has its submodules' commits.
pub fn repositories_left_by(source: &Path, wt: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let worktrees = git_line(source, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?.join("worktrees");
    let mut found = Vec::new();
    if missing(&worktrees)? {
        return Ok(found);
    }
    for entry in entries(&worktrees)? {
        let git_dir = entry.map_err(|err| format!("{}: {err}", worktrees.display()))?.path();
        // Where the worktree's `.git` is, as git last saw it; relative to this folder if so configured.
        let link = git_dir.join("gitdir");
        let dot_git = match std::fs::read(&link) {
            Ok(text) => git_dir.join(git_path(text.trim_ascii_end())?),
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => continue,
            Err(err) => return Err(format!("{}: {err}", link.display())),
        };
        if dot_git.parent().map(resolved) == Some(resolved(wt)) {
            found.extend(in_git_data(&git_dir)?);
        }
    }
    Ok(found)
}

/// `path` with the links in the folder that holds it followed: the last part need not exist.
fn resolved(path: &Path) -> PathBuf {
    match (path.parent().and_then(|parent| parent.canonicalize().ok()), path.file_name()) {
        (Some(parent), Some(name)) => parent.join(name),
        _ => path.to_path_buf(),
    }
}

/// Where a worktree's own submodules keep their commits, also after `git submodule deinit`.
fn in_git_data(git_dir: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let modules = git_dir.join("modules");
    let mut found = Vec::new();
    if !missing(&modules)? {
        repositories_under(&modules, &mut found)?;
    }
    Ok(found.into_iter().map(|place| (shown(&place, &modules), place)).collect())
}

fn missing(path: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(true),
        Err(err) => Err(format!("{}: {err}", path.display())),
    }
}

fn shown(path: &Path, root: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

fn entries(dir: &Path) -> Result<std::fs::ReadDir, String> {
    std::fs::read_dir(dir).map_err(|err| format!("{}: {err}", dir.display()))
}

/// Adds the folders below `root` that are a repository, with a work tree or bare. Does not look inside
/// one, nor inside those `found` has already. Links are not followed.
fn repositories_under(root: &Path, found: &mut Vec<PathBuf>) -> Result<(), String> {
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let (mut dot_git, mut store, mut below) = (false, false, Vec::new());
        for entry in entries(&dir)? {
            let entry = entry.map_err(|err| format!("{}: {err}", dir.display()))?;
            let name = entry.file_name();
            // Git can find repository entries under any case on case-insensitive disks.
            dot_git |= name.eq_ignore_ascii_case(".git");
            store |= name.eq_ignore_ascii_case("objects") && holds_objects(&entry.path())?;
            store |= name.eq_ignore_ascii_case("refs")
                && ["heads", "tags", "remotes"].iter().any(|kind| entry.path().join(kind).is_dir());
            if entry.file_type().map_err(|err| format!("{}: {err}", entry.path().display()))?.is_dir() {
                below.push(entry.path());
            }
        }
        if dir != root && (dot_git || store) {
            found.push(dir);
        } else {
            pending.extend(below.into_iter().filter(|dir| !found.contains(dir)));
        }
    }
    Ok(())
}

/// Whether `objects` is git's own store and not a folder or a file of that name: it has a pack folder,
/// borrows from another store, or has an object in a file of its own. HEAD does not count: a
/// repository that lost it still has its commits.
fn holds_objects(objects: &Path) -> Result<bool, String> {
    let hex = |name: &std::ffi::OsStr, lengths: &[usize]| {
        name.to_str().is_some_and(|name| lengths.contains(&name.len()) && name.bytes().all(|byte| byte.is_ascii_hexdigit()))
    };
    if !objects.is_dir() {
        return Ok(false);
    }
    if objects.join("pack").is_dir() || objects.join("info/alternates").is_file() {
        return Ok(true);
    }
    for entry in entries(objects)? {
        let entry = entry.map_err(|err| format!("{}: {err}", objects.display()))?;
        if hex(&entry.file_name(), &[2]) && entry.path().is_dir() {
            for object in entries(&entry.path())? {
                // The rest of a SHA-1 or SHA-256 name.
                if hex(&object.map_err(|err| format!("{}: {err}", entry.path().display()))?.file_name(), &[38, 62]) {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// A path as git wrote it, byte for byte; an error where the system has no such name.
fn git_path(bytes: &[u8]) -> Result<PathBuf, String> {
    #[cfg(unix)]
    return Ok(PathBuf::from(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes)));
    #[cfg(not(unix))]
    std::str::from_utf8(bytes).map(PathBuf::from).map_err(|_| format!("{} is not UTF-8", String::from_utf8_lossy(bytes)))
}

/// The path that is git's whole answer.
fn git_line(dir: &Path, args: &[&str]) -> Result<PathBuf, String> {
    let output = git(dir, args)?;
    git_path(output.strip_suffix(b"\n").unwrap_or(&output))
}

fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = crate::command(dir, args).and_then(|cmd| crate::run(cmd, Duration::from_secs(60))).map_err(|err| err.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    Ok(output.stdout)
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
        assert_eq!(nested_repositories(&wt, "HEAD"), Ok(vec![]));
        for (folder, kind) in [("build/clone", "--no-hardlinks"), ("build/mirror.git", "--mirror")] {
            let held = wt.join(folder);
            git(&root, &["clone", "-q", kind, &repo.to_string_lossy(), &held.to_string_lossy()]).unwrap();
            assert_eq!(nested_repositories(&wt, "HEAD"), Ok(vec![(folder.to_string(), held.clone())]));
            std::fs::remove_dir_all(&held).unwrap();
        }
        assert!(nested_repositories(&wt, "no-such-commit").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_bare_repository_with_mixed_case_store_names_is_found() {
        let root = std::env::temp_dir().join(format!("ragon-safegit-store-case-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (repo, wt) = (root.join("repo"), root.join("wt"));
        repository(&repo);
        git(&repo, &["worktree", "add", "-q", "--detach", &wt.to_string_lossy(), "HEAD"]).unwrap();
        let held = wt.join("build/mirror.git");
        std::fs::create_dir_all(held.parent().unwrap()).unwrap();
        git(&root, &["clone", "-q", "--mirror", &wt.to_string_lossy(), &held.to_string_lossy()]).unwrap();
        std::fs::create_dir_all(held.join("refs/heads")).unwrap();

        // Move via a different path so this also changes the spelling on case-insensitive disks.
        std::fs::rename(held.join("objects"), root.join("objects")).unwrap();
        std::fs::rename(held.join("refs"), root.join("refs")).unwrap();
        let mut found = Vec::new();
        for (lowercase, mixed_case) in [("objects", "Objects"), ("refs", "Refs")] {
            let store = held.join(mixed_case);
            std::fs::rename(root.join(lowercase), &store).unwrap();
            found.push(nested_repositories(&wt, "HEAD"));
            std::fs::rename(store, root.join(lowercase)).unwrap();
        }
        let _ = std::fs::remove_dir_all(&root);
        let expected = Ok(vec![("build/mirror.git".to_string(), held)]);
        assert_eq!(found, [expected.clone(), expected]);
    }

    /// What is left of a store says that it is one; the names of its parts alone do not.
    #[test]
    fn a_damaged_store_is_found_and_ordinary_names_are_not() {
        let root = std::env::temp_dir().join(format!("ragon-safegit-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = root.join("store");
        let found = || {
            let mut found = Vec::new();
            repositories_under(&root, &mut found).map(|()| found)
        };
        for (file, is_store) in [
            ("objects", false),
            ("refs", false),
            ("objects/ab/tree.o", false),
            ("objects/index/abcdef", false),
            ("refs/index.txt", false),
            ("objects/ab/cdef0123456789abcdef0123456789abcdef01", true),
            ("objects/ab/cdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789", true),
            ("objects/pack/pack-1.pack", true),
            ("objects/info/alternates", true),
            ("refs/heads/main", true),
            ("refs/tags/v1", true),
        ] {
            let path = store.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "x").unwrap();
            std::fs::write(store.join("HEAD"), "x").unwrap();
            assert_eq!(found(), Ok(if is_store { vec![store.clone()] } else { vec![] }), "{file}");
            std::fs::remove_file(store.join("HEAD")).unwrap();
            assert_eq!(found(), Ok(if is_store { vec![store.clone()] } else { vec![] }), "{file} without HEAD");
            std::fs::remove_dir_all(&store).unwrap();
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The git data is found by the folder it names, also through a link and by a relative path.
    #[test]
    fn the_submodules_of_a_worktree_whose_folder_is_gone_are_found_in_its_own_git_data() {
        let root = std::env::temp_dir().join(format!("ragon-safegit-left-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("repo");
        repository(&repo);
        // Two worktrees of one name: git numbers the second one's data.
        let (one, two) = (root.join("one/wt"), root.join("two/wt"));
        for wt in [&one, &two] {
            git(&repo, &["worktree", "add", "-q", "--detach", &wt.to_string_lossy(), "HEAD"]).unwrap();
        }
        let git_dir = git_line(&two, &["rev-parse", "--path-format=absolute", "--git-dir"]).unwrap();
        let module = git_dir.join("modules/libs/sub");
        repository(&module);
        for wt in [&one, &two] {
            std::fs::remove_dir_all(wt).unwrap();
        }
        let expected = Ok(vec![("libs/sub".to_string(), module)]);
        assert_eq!(repositories_left_by(&repo, &one), Ok(vec![]));
        assert_eq!(repositories_left_by(&repo, &two), expected);
        std::fs::write(git_dir.join("gitdir"), "../../../../two/wt/.git\n").unwrap();
        assert_eq!(repositories_left_by(&repo, &two), expected);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("two"), root.join("link")).unwrap();
            assert_eq!(repositories_left_by(&repo, &root.join("link/wt")), expected);
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
