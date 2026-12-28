//! `code_index_max_files` (spec §9.1): the one count of the files an index would read, asked by the
//! planner, by a request made inside the sandbox and by `status`. It is a number or the reason why
//! there is none; a repository without a number is not indexed.
//!
//! What counts is what the indexers read, not what one `git ls-files` prints. codebase-memory walks
//! the main checkout, and git lists a submodule, a repository inside the repository and a linked
//! worktree inside it as one entry each: they are listed from inside.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::config::Settings;
use crate::paths::Repo;
use crate::submodules::{self, Submodule};

/// Ragon's own state, which no index holds.
const STATE_DIR: &str = ".dreamference";

/// Why nothing of the repository is indexed, if that is so: its size without the user's yes, or its
/// files.
pub fn held(repo: &Repo, settings: &Settings) -> Option<String> {
    scope_hold(repo)
        .map(str::to_string)
        .or_else(|| submodules::large_repo_hold(repo, submodules::LARGE_REPO_BYTES))
        .or_else(|| too_many_files(repo, settings))
}

/// Refuse roots that would expose a home directory or the entire filesystem.
pub fn scope_hold(repo: &Repo) -> Option<&'static str> {
    let home = crate::paths::home();
    let home = home.canonicalize().unwrap_or(home);
    [&repo.root, &repo.main_root]
        .into_iter()
        .any(|path| {
            let root = path.canonicalize().unwrap_or_else(|_| path.clone());
            (root.has_root() && root.parent().is_none()) || root == home
        })
        .then_some("repository: home directory or filesystem root, never indexed")
}

/// Why the repository is never indexed, if it is over `code_index_max_files` or its files cannot
/// be counted.
pub fn too_many_files(repo: &Repo, settings: &Settings) -> Option<String> {
    let limit = settings.max_files;
    match count(repo, settings) {
        Ok(count) if count <= limit => None,
        Ok(_) => Some(format!(
            "repository: more than {limit} files, never indexed (`code_index_max_files` in the settings file is the limit)"
        )),
        Err(error) => Some(format!(
            "repository: not indexed, its files cannot be counted against `code_index_max_files`: {error:#}"
        )),
    }
}

/// The files an index of `repo` would read. Exact up to the limit; a folder without git is not
/// walked further than just past it.
fn count(repo: &Repo, settings: &Settings) -> Result<usize> {
    let limit = settings.max_files;
    if !repo.is_git {
        return count_tree(&repo.main_root, Some(STATE_DIR), limit);
    }
    // The graph is the main checkout's, the exact indexes are this worktree's: each with the
    // submodules it has checked out, and the larger counts.
    let main = Checkout {
        root: &repo.main_root,
        decisions: submodules::evaluate_main(repo, settings),
        limit,
        met: BTreeSet::new(),
    }
    .count()?;
    if repo.root == repo.main_root {
        return Ok(main);
    }
    let own = Checkout {
        root: &repo.root,
        decisions: submodules::evaluate(repo, settings),
        limit,
        met: BTreeSet::new(),
    }
    .count()?;
    Ok(main.max(own))
}

/// One checkout with its own submodule decisions.
struct Checkout<'a> {
    root: &'a Path,
    decisions: Vec<Submodule>,
    limit: usize,
    /// The declared submodules git's listings led to.
    met: BTreeSet<PathBuf>,
}

impl Checkout<'_> {
    fn count(mut self) -> Result<usize> {
        let mut count = self.listed(Path::new(""))?;
        // One that is indexed and in no listing (its path is ignored, and not tracked yet).
        let indexed = submodules::included(&self.decisions);
        for path in indexed.iter().map(Path::new) {
            if !self.met.contains(path) {
                count += self.inside(path)?;
            }
        }
        Ok(count)
    }

    /// The files of the git checkout at `rel`: tracked, and untracked but not ignored.
    fn listed(&mut self, rel: &Path) -> Result<usize> {
        let dir = self.root.join(rel);
        // By path: an unmerged file is listed once per side.
        let mut entries: BTreeMap<Vec<u8>, bool> = BTreeMap::new();
        for entry in ls_files(&dir, &["-s"])? {
            let tab = entry.iter().position(|b| *b == b'\t');
            let tab = tab.context("an entry of git ls-files without a path")?;
            let link = entry.starts_with(b"160000 ");
            *entries.entry(entry[tab + 1..].to_vec()).or_default() |= link;
        }
        let mut others = vec!["-o", "--exclude-standard"];
        if rel.as_os_str().is_empty() {
            // Written by Ragon, and excluded in `.git/info/exclude` only from the first run on.
            others.extend(["--exclude=/.dreamference/", "--exclude=/.cbmignore"]);
        }
        for mut path in ls_files(&dir, &others)? {
            // Only a repository inside this one is listed as a directory.
            let repository = path.last() == Some(&b'/');
            if repository {
                path.pop();
            }
            *entries.entry(path).or_default() |= repository;
        }
        let mut count = 0;
        for (path, repository) in entries {
            count += if repository {
                self.inside(&rel.join(native(&path)?))?
            } else {
                1
            };
        }
        Ok(count)
    }

    /// The files of the submodule or other repository at `rel`; none of a submodule left out, which
    /// `.cbmignore` names.
    fn inside(&mut self, rel: &Path) -> Result<usize> {
        if let Some(submodule) = self.decisions.iter().find(|s| Path::new(&s.path) == rel) {
            self.met.insert(rel.to_path_buf());
            if !submodule.indexed {
                return Ok(0);
            }
        }
        let dir = self.root.join(rel);
        let what = || format!("reading {}", rel.display());
        match std::fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(1), // a file or a link in its place
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error).with_context(what),
        }
        // Not checked out, or no repository of its own: git would answer for the one around it.
        let own = dir.join(".git").try_exists().with_context(what)?
            && crate::paths::git(&dir, &["rev-parse", "--show-prefix"])
                .with_context(what)?
                .trim()
                .is_empty();
        if own {
            self.listed(rel).with_context(what)
        } else {
            count_tree(&dir, None, self.limit)
        }
    }
}

/// The NUL-ended entries of `git ls-files <args>` in `dir`, as the bytes git prints: two names that
/// are not UTF-8 can have the same readable form.
fn ls_files(dir: &Path, args: &[&str]) -> Result<Vec<Vec<u8>>> {
    let mut all = vec!["--no-optional-locks", "ls-files", "-z"];
    all.extend_from_slice(args);
    let mut command = ragon_safegit::command(dir, &all).context("running git ls-files")?;
    // For the warning read below.
    command.env("LC_ALL", "C");
    let output = ragon_safegit::run(command, std::time::Duration::from_secs(600))
        .context("running git ls-files")?;
    let said = String::from_utf8_lossy(&output.stderr);
    // Git leaves a directory it may not read out of the listing and still ends well.
    let unread = said
        .lines()
        .find(|l| l.contains("could not open directory"));
    if !output.status.success() || unread.is_some() {
        bail!("git ls-files: {}", unread.unwrap_or(said.trim()));
    }
    Ok(output
        .stdout
        .split(|b| *b == 0)
        .filter(|entry| !entry.is_empty())
        .map(<[u8]>::to_vec)
        .collect())
}

/// A path git printed.
#[cfg(unix)]
fn native(path: &[u8]) -> Result<&Path> {
    Ok(Path::new(
        <OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(path),
    ))
}

#[cfg(not(unix))]
fn native(path: &[u8]) -> Result<&Path> {
    let path = std::str::from_utf8(path).context("a path that is not UTF-8")?;
    Ok(Path::new(OsStr::new(path)))
}

/// The files under `root`, no link followed, without git's directories and `root`'s own `except`.
/// Stops just past `limit`; a directory that cannot be read is an error, not an empty one.
fn count_tree(root: &Path, except: Option<&str>, limit: usize) -> Result<usize> {
    let mut count = 0;
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let what = || format!("reading {}", dir.display());
        for entry in std::fs::read_dir(&dir).with_context(what)? {
            let entry = entry.with_context(what)?;
            let name = entry.file_name();
            if !entry.file_type().with_context(what)?.is_dir() {
                count += 1;
                if count > limit {
                    return Ok(count);
                }
            } else if name != ".git" && !(dir == root && except.is_some_and(|e| name == e)) {
                dirs.push(entry.path());
            }
        }
    }
    Ok(count)
}
