//! The disposable copies a `task` works in, and the one way back into the worktree.
//!
//! The model, the acceptance test and the gates never run in the caller's worktree. Each gets a
//! copy of its own ([`Source::copy`]): a detached linked worktree under Ragon's state folder with
//! the tracked files as they are on disk, and no file git ignores. After a run the copy is walked
//! ([`Copy::changes`]): what changed is found by content, whatever git's status, ignore rules or
//! index flags would say, and read once. Those bytes are what the checks judge, in the next copy,
//! and what [`take_over`] writes, so that nothing a leftover process does later counts.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{File, Metadata};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use crate::exec::{Runner, Tracked, git, git_alone, git_file, ignored_paths, is_build_artifact};
use crate::paths::{as_kept, at, is_git, join, no_plain_file, open, read_own, second_name};

/// Bytes of changed files taken over at most.
const MAX_CHANGED_BYTES: usize = 128 * 1024 * 1024;

/// What stands at a path. A file is known by a sum with a secret key, so equal sums are equal files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    File { sum: [u64; 2], program: bool },
    Link(PathBuf),
}

/// What a change leaves at its path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Now {
    File {
        bytes: Vec<u8>,
        program: bool,
    },
    /// The target, and whether it is a folder (Windows has two kinds of link).
    Link(PathBuf, bool),
}

/// One changed path of a copy.
#[derive(Debug, Clone)]
pub struct Change {
    pub path: String,
    /// `?` new, `M` changed, `D` gone, `T` a link where a file was or the reverse.
    pub code: char,
    /// A new file that git ignores.
    pub ignored: bool,
    was: Option<What>,
    now: Option<Now>,
}

/// What a run left in its copy.
#[derive(Debug, Default)]
pub struct Changes {
    /// Changes to tracked paths first, then new ones.
    pub list: Vec<Change>,
    /// Why the copy cannot be judged at all, if so.
    pub refused: Option<String>,
}

/// The sums of one task.
#[derive(Default)]
struct Sums([RandomState; 2]);

impl Sums {
    /// Reads `from` to its end into `to` and sums it.
    fn pass(&self, mut from: impl Read, mut to: impl Write) -> std::io::Result<[u64; 2]> {
        let mut sums = self.0.each_ref().map(BuildHasher::build_hasher);
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let n = match from.read(&mut chunk) {
                Ok(0) => return Ok(sums.map(|sum| sum.finish())),
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            to.write_all(&chunk[..n])?;
            for sum in &mut sums {
                sum.write(&chunk[..n]);
            }
        }
    }

    /// What stands at `path`; `None` when nothing does.
    fn what(&self, path: &Path) -> Result<Option<What>, String> {
        let kind = match std::fs::symlink_metadata(path) {
            Ok(kind) => kind,
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                return Ok(None);
            }
            Err(e) => return Err(e.to_string()),
        };
        if kind.is_symlink() {
            let to = std::fs::read_link(path).map_err(|e| e.to_string())?;
            return Ok(Some(What::Link(to)));
        }
        let (file, kind) = open_file(path)?;
        let sum = self
            .pass(file, std::io::sink())
            .map_err(|e| e.to_string())?;
        let program = is_program(&kind);
        Ok(Some(What::File { sum, program }))
    }
}

/// The ordinary file at `path`, opened without following a link.
fn open_file(path: &Path) -> Result<(File, Metadata), String> {
    let file = open(path, false).map_err(|e| e.to_string())?;
    let kind = file.metadata().map_err(|e| e.to_string())?;
    if kind.is_file() {
        Ok((file, kind))
    } else {
        Err("not an ordinary file".into())
    }
}

#[cfg(unix)]
fn is_program(kind: &Metadata) -> bool {
    std::os::unix::fs::PermissionsExt::mode(&kind.permissions()) & 0o111 != 0
}

#[cfg(not(unix))]
fn is_program(_kind: &Metadata) -> bool {
    false
}

/// Gives the file at `path` the right to run, for those who may read it, or takes it.
#[cfg(unix)]
fn set_program(path: &Path, program: bool) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path)?.permissions().mode();
    let run = if program { (mode & 0o444) >> 2 } else { 0 };
    std::fs::set_permissions(path, PermissionsExt::from_mode(mode & !0o111 | run))
}

#[cfg(not(unix))]
fn set_program(_path: &Path, _program: bool) -> std::io::Result<()> {
    Ok(())
}

fn make_link(to: &Path, link: &Path, _folder: bool) -> std::io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(to, link);
    #[cfg(windows)]
    if _folder {
        std::os::windows::fs::symlink_dir(to, link)
    } else {
        std::os::windows::fs::symlink_file(to, link)
    }
}

fn remove_link(link: &Path) -> std::io::Result<()> {
    std::fs::remove_file(link).or_else(|_| std::fs::remove_dir(link))
}

/// `path` as a program takes it: without the `\\?\` Windows puts before a canonical path.
fn plain(path: &Path) -> String {
    let text = path.display().to_string();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if cfg!(windows) && !rest.starts_with("UNC") => rest.to_string(),
        _ => text,
    }
}

/// The folder of one task's copies. It goes, with them, at the end.
pub struct Work(PathBuf);

impl Work {
    /// `state/work/<id>`. What an ended server left there (no `state/running/<id>.pid`) goes.
    pub fn new(state: &Path, id: &str) -> Result<Self, String> {
        let all = state.join("work");
        for old in std::fs::read_dir(&all).into_iter().flatten().flatten() {
            let name = old.file_name().to_string_lossy().into_owned();
            if name != id && !state.join("running").join(format!("{name}.pid")).exists() {
                discard(&old.path());
            }
        }
        let dir = all.join(id);
        let made = std::fs::create_dir_all(&dir).and_then(|()| dir.canonicalize());
        made.map(Self)
            .map_err(|e| format!("the folder for the copies: {e}"))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        discard(&self.0);
    }
}

/// Removes copies and git's record of them (`<name>.git-folder` beside a copy, written before
/// anything ran in it).
fn discard(work: &Path) {
    for entry in std::fs::read_dir(work).into_iter().flatten().flatten() {
        if entry.path().extension().is_some_and(|e| e == "git-folder")
            && let Ok(Some(text)) = read_own(&entry.path())
        {
            let record = PathBuf::from(text);
            if record
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|f| f == "worktrees")
            {
                let _ = std::fs::remove_dir_all(record);
            }
        }
    }
    if std::fs::remove_dir_all(work).is_err() {
        // A folder the run left without rights.
        #[cfg(unix)]
        open_up(work);
        let _ = std::fs::remove_dir_all(work);
    }
}

#[cfg(unix)]
fn open_up(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(dir, PermissionsExt::from_mode(0o700));
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            open_up(&entry.path());
        }
    }
}

/// The worktree the copies are made of.
pub struct Source<'a> {
    runner: &'a dyn Runner,
    worktree: &'a Path,
    commit: &'a str,
    tracked: &'a [Tracked],
    /// Installed packages (`node_modules`) to copy as well: no test of npm runs without them.
    packages: Vec<String>,
    work: &'a Work,
    sums: Sums,
}

/// One copy.
pub struct Copy<'a> {
    source: &'a Source<'a>,
    pub path: PathBuf,
    /// Its tracked files before anything ran in it, by [`as_kept`].
    base: BTreeMap<String, (String, What)>,
    git_file: String,
}

impl<'a> Source<'a> {
    pub fn new(
        runner: &'a dyn Runner,
        worktree: &'a Path,
        commit: &'a str,
        tracked: &'a [Tracked],
        work: &'a Work,
    ) -> Self {
        Self {
            runner,
            worktree,
            commit,
            tracked,
            packages: vec![],
            work,
            sums: Sums::default(),
        }
    }

    /// Copies the ignored `node_modules` folders too.
    pub fn with_packages(mut self) -> Result<Self, String> {
        let ignored = ignored_paths(self.runner, self.worktree)?;
        let is = |path: &str| path == "node_modules" || path.ends_with("/node_modules");
        self.packages = ignored
            .iter()
            .filter_map(|path| path.strip_suffix('/'))
            .filter(|path| is(path))
            .map(String::from)
            .collect();
        Ok(self)
    }

    /// A new copy of the worktree with the changes `also` made to it.
    pub fn copy(&'a self, name: &str, also: &[Change]) -> Result<Copy<'a>, String> {
        let folder = self.worktree.file_name().unwrap_or("worktree".as_ref());
        let path = self.work.path().join(name).join(folder);
        std::fs::create_dir_all(self.work.path().join(name)).map_err(|e| e.to_string())?;
        let add = ["worktree", "add", "--detach", "--no-checkout", "--"];
        let to = plain(&path);
        let args: Vec<&str> = add.into_iter().chain([to.as_str(), self.commit]).collect();
        git(self.runner, self.worktree, &args)?;
        let git_file = git_file(&path)?;
        let record = git_file.trim_start_matches("gitdir:").trim();
        let note = self.work.path().join(format!("{name}.git-folder"));
        std::fs::write(note, record).map_err(|e| e.to_string())?;
        let mut copy = Copy {
            source: self,
            path,
            base: BTreeMap::new(),
            git_file,
        };
        copy.fill()?;
        git(self.runner, &copy.path, &["read-tree", "HEAD"])?;
        // Only so that git need not read every file again; it says 1 for a file that differs.
        let _ = git(
            self.runner,
            &copy.path,
            &["update-index", "-q", "--refresh"],
        );
        for change in also {
            let key = as_kept(&change.path);
            if copy.base.get(&key).map(|(_, what)| what) != change.was.as_ref() {
                return Err(format!("{} changed in the worktree meanwhile", change.path));
            }
        }
        write(&copy.path, also)?;
        for change in also {
            let what = self.sums.what(&at(&copy.path, &change.path))?;
            copy.base.remove(&as_kept(&change.path));
            if let Some(what) = what {
                let entry = (change.path.clone(), what);
                copy.base.insert(as_kept(&change.path), entry);
            }
        }
        Ok(copy)
    }

    /// True when `path` stands in the worktree as the copies were made from it.
    fn unchanged(&self, change: &Change) -> Result<bool, String> {
        Ok(self.sums.what(&at(self.worktree, &change.path))? == change.was)
    }

    /// Writes `changes` into the worktree: each only where nothing changed since the copies were
    /// made, never through a link, never into a file that stands there. All or none.
    pub fn take_over(&self, changes: &[Change]) -> Result<TakenOver, String> {
        let mut before = Vec::new();
        for change in changes {
            let path = &change.path;
            if let Some(link) = link_above(self.worktree, path) {
                return Err(format!("{path}: {link} is a link in the worktree"));
            }
            if let Some(why) = no_plain_file(self.worktree, path) {
                return Err(why);
            }
            if !self.unchanged(change).map_err(|e| format!("{path}: {e}"))? {
                return Err(format!("{path} changed in the worktree meanwhile"));
            }
            before.push(Change {
                path: path.clone(),
                code: change.code,
                ignored: false,
                was: None,
                now: now(&at(self.worktree, path)).map_err(|e| format!("{path}: {e}"))?,
            });
        }
        let taken = TakenOver {
            worktree: self.worktree.to_path_buf(),
            before,
        };
        match write(self.worktree, changes) {
            Ok(()) => Ok(taken),
            Err(e) => Err(match taken.undo() {
                Ok(()) => e,
                Err(also) => format!("{e}; and it could not be put back: {also}"),
            }),
        }
    }
}

/// What [`Source::take_over`] replaced.
#[derive(Debug)]
pub struct TakenOver {
    worktree: PathBuf,
    before: Vec<Change>,
}

impl TakenOver {
    pub fn undo(&self) -> Result<(), String> {
        write(&self.worktree, &self.before)
    }
}

/// The first folder above `path` that is a link.
fn link_above(root: &Path, path: &str) -> Option<String> {
    let mut above = path;
    let mut found = None;
    while let Some((folder, _)) = above.rsplit_once('/') {
        if std::fs::symlink_metadata(at(root, folder)).is_ok_and(|kind| kind.is_symlink()) {
            found = Some(folder.to_string());
        }
        above = folder;
    }
    found
}

/// What stands at `path`, with its bytes.
fn now(path: &Path) -> Result<Option<Now>, String> {
    let kind = match std::fs::symlink_metadata(path) {
        Ok(kind) => kind,
        Err(_) => return Ok(None),
    };
    if kind.is_symlink() {
        let to = std::fs::read_link(path).map_err(|e| e.to_string())?;
        let folder = std::fs::metadata(path).is_ok_and(|kind| kind.is_dir());
        return Ok(Some(Now::Link(to, folder)));
    }
    let (mut file, kind) = open_file(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let program = is_program(&kind);
    Ok(Some(Now::File { bytes, program }))
}

/// Puts what `changes` leave into `root`: what goes first, then files, then links, so that none is
/// written through another.
fn write(root: &Path, changes: &[Change]) -> Result<(), String> {
    let said = |path: &str, e: std::io::Error| format!("{path}: {e}");
    for change in changes {
        let full = at(root, &change.path);
        let there = std::fs::symlink_metadata(&full);
        let keeps = matches!(&change.now, Some(Now::File { .. }))
            && there.as_ref().is_ok_and(Metadata::is_file);
        if keeps || there.is_err() {
            continue;
        }
        remove_link(&full).map_err(|e| said(&change.path, e))?;
        // As git does: a folder goes with its last file.
        let mut above = change.path.as_str();
        while let Some((folder, _)) = above.rsplit_once('/') {
            if std::fs::remove_dir(at(root, folder)).is_err() {
                break;
            }
            above = folder;
        }
    }
    for change in changes {
        if let Some(Now::File { bytes, program }) = &change.now {
            write_file(root, &change.path, bytes, *program).map_err(|e| said(&change.path, e))?;
        }
    }
    for change in changes {
        if let Some(Now::Link(to, folder)) = &change.now {
            let full = at(root, &change.path);
            full.parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| make_link(to, &full, *folder))
                .map_err(|e| said(&change.path, e))?;
        }
    }
    Ok(())
}

/// Writes a file beside its place and moves it there, so that what stands there is replaced and
/// never written into.
fn write_file(root: &Path, path: &str, bytes: &[u8], program: bool) -> std::io::Result<()> {
    let full = at(root, path);
    let folder = full.parent().unwrap_or(root);
    std::fs::create_dir_all(folder)?;
    let beside = folder.join(format!(".ragon-task-{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&beside);
    let moved = File::options()
        .write(true)
        .create_new(true)
        .open(&beside)
        .and_then(|mut file| file.write_all(bytes))
        .and_then(|()| match std::fs::symlink_metadata(&full) {
            Ok(kind) => std::fs::set_permissions(&beside, kind.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|()| set_program(&beside, program))
        .and_then(|()| std::fs::rename(&beside, &full));
    if moved.is_err() {
        let _ = std::fs::remove_file(&beside);
    }
    moved
}

/// Copies the folder `from` with all it holds; a link stays a link.
fn copy_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let (kind, to) = (entry.file_type()?, to.join(entry.file_name()));
        if kind.is_symlink() {
            let folder = std::fs::metadata(entry.path()).is_ok_and(|kind| kind.is_dir());
            make_link(&std::fs::read_link(entry.path())?, &to, folder)?;
        } else if kind.is_dir() {
            copy_folder(&entry.path(), &to)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

/// A name in a folder, as text.
fn text_of(name: OsString) -> Result<String, String> {
    name.into_string()
        .map_err(|name| format!("{} is no readable name", name.display()))
}

impl Copy<'_> {
    /// Copies the tracked files. The folder of a submodule stays empty.
    fn fill(&mut self) -> Result<(), String> {
        let (from, sums) = (self.source.worktree, &self.source.sums);
        for tracked in self.source.tracked {
            let path = &tracked.path;
            let (from, to) = (at(from, path), at(&self.path, path));
            let said = |e: std::io::Error| format!("{path} cannot be copied: {e}");
            if tracked.is_submodule() {
                std::fs::create_dir_all(&to).map_err(said)?;
                continue;
            }
            // Not checked out, or a name that is no text: not in the copy.
            let Ok(kind) = std::fs::symlink_metadata(&from) else {
                continue;
            };
            to.parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .map_err(said)?;
            let what = if kind.is_symlink() {
                let target = std::fs::read_link(&from).map_err(said)?;
                let folder = std::fs::metadata(&from).is_ok_and(|kind| kind.is_dir());
                make_link(&target, &to, folder).map_err(said)?;
                What::Link(target)
            } else {
                let (file, kind) =
                    open_file(&from).map_err(|e| format!("{path} cannot be copied: {e}"))?;
                let new = File::create_new(&to).map_err(said)?;
                let sum = sums.pass(file, new).map_err(said)?;
                std::fs::set_permissions(&to, kind.permissions()).map_err(said)?;
                let program = is_program(&kind);
                What::File { sum, program }
            };
            self.base.insert(as_kept(path), (path.clone(), what));
        }
        for path in &self.source.packages {
            copy_folder(&at(from, path), &at(&self.path, path))
                .map_err(|e| format!("{path} cannot be copied: {e}"))?;
        }
        Ok(())
    }

    /// Everything that is not as it was when the copy was made, but the build output git ignores.
    pub fn changes(&self) -> Changes {
        let mut found = Changes::default();
        let dot_git = read_own(&self.path.join(".git"));
        if dot_git.as_ref() != Ok(&Some(self.git_file.clone())) {
            found.refused = Some(".git was changed, and a task never does that".into());
        }
        // git is asked only while it reads the copy's own repository.
        let ignored = match &found.refused {
            None => ignored_paths(self.source.runner, &self.path),
            Some(_) => Ok(vec![]),
        };
        let ignored = ignored.unwrap_or_else(|e| {
            found.refused = Some(e);
            vec![]
        });
        let mut left = self.base.clone();
        let mut room = MAX_CHANGED_BYTES;
        let mut folders = vec![String::new()];
        while let Some(folder) = folders.pop() {
            let mut refuse = |why: String| {
                found.refused.get_or_insert(why);
            };
            let entries = match std::fs::read_dir(at(&self.path, &folder)) {
                Ok(entries) => entries,
                Err(e) => {
                    refuse(format!("{folder} cannot be read: {e}"));
                    continue;
                }
            };
            for entry in entries {
                let name = entry.map_err(|e| e.to_string());
                let path = match name.and_then(|entry| text_of(entry.file_name())) {
                    Ok(name) if folder.is_empty() && name == ".git" => continue,
                    Ok(name) if is_git(&name) => {
                        refuse(format!(
                            "{} is a git repository of its own",
                            join(&folder, &name)
                        ));
                        continue;
                    }
                    Ok(name) => join(&folder, &name),
                    Err(why) => {
                        refuse(why);
                        continue;
                    }
                };
                let is_ignored = ignored.iter().any(|i| match i.strip_suffix('/') {
                    Some(folder) => crate::paths::inside(&path, folder),
                    None => path == *i,
                });
                match self.look(&path, is_ignored, &mut left, &mut room) {
                    Ok(Seen::Nothing) => {}
                    Ok(Seen::Folder) => folders.push(path),
                    Ok(Seen::Change(change)) => found.list.push(change),
                    Err(why) => {
                        refuse(why);
                    }
                }
            }
        }
        for (path, was) in left.into_values() {
            found.list.push(Change {
                path,
                code: 'D',
                ignored: false,
                was: Some(was),
                now: None,
            });
        }
        found
            .list
            .sort_by(|a, b| (a.code == '?', &a.path).cmp(&(b.code == '?', &b.path)));
        found
    }

    fn look(
        &self,
        path: &str,
        ignored: bool,
        left: &mut BTreeMap<String, (String, What)>,
        room: &mut usize,
    ) -> Result<Seen, String> {
        let said = |e: &dyn std::fmt::Display| format!("{path} cannot be looked at: {e}");
        let full = at(&self.path, path);
        let kind = std::fs::symlink_metadata(&full).map_err(|e| said(&e))?;
        let before = left.remove(&as_kept(path));
        if kind.is_dir() {
            if let Some(before) = before {
                // Its files are new, and what stood here is gone.
                left.insert(as_kept(path), before);
            }
            let below = format!("{}/", as_kept(path));
            let holds = |(name, _): (&String, _)| name.starts_with(&below);
            let output = ignored && is_build_artifact(path);
            let tracked = self.base.range(below.clone()..).next().is_some_and(holds);
            return Ok(if output && !tracked {
                Seen::Nothing
            } else {
                Seen::Folder
            });
        }
        // A link is no build output.
        if before.is_none() && ignored && is_build_artifact(path) && !kind.is_symlink() {
            return Ok(Seen::Nothing);
        }
        if !kind.is_symlink() && !kind.is_file() {
            return Err(format!("{path} is not an ordinary file"));
        }
        let is = self.source.sums.what(&full).map_err(|e| said(&e))?;
        let (name, was) = before.map_or((path.to_string(), None), |(n, w)| (n, Some(w)));
        if is == was {
            return Ok(Seen::Nothing);
        }
        if !kind.is_symlink() && second_name(&full, &kind).map_err(|e| said(&e))? {
            return Err(format!("{path} has a second name (a hard link)"));
        }
        let size = usize::try_from(kind.len()).unwrap_or(usize::MAX);
        let Some(rest) = room.checked_sub(size) else {
            return Err(format!(
                "{path}: the changed files are too large to take over"
            ));
        };
        *room = rest;
        let is_tracked = |t: &Tracked| as_kept(&t.path) == as_kept(path);
        let code = match (&was, &is) {
            (Some(What::Link(_)), Some(What::File { .. }))
            | (Some(What::File { .. }), Some(What::Link(_))) => 'T',
            (Some(_), _) => 'M',
            // Tracked, but not checked out.
            (None, _) if self.source.tracked.iter().any(is_tracked) => 'M',
            (None, _) => '?',
        };
        Ok(Seen::Change(Change {
            path: name,
            code,
            ignored: ignored && code == '?',
            was,
            now: now(&full).map_err(|e| said(&e))?,
        }))
    }

    /// Tells the copy's git of the new files, as `git add -N` does, without their content.
    pub fn show_new(&self, changes: &[Change]) -> Result<(), String> {
        show_new(self.source.runner, &self.path, changes)
    }

    /// True when `change` still stands in the copy as it was put there.
    pub fn holds(&self, change: &Change) -> bool {
        let is = self.source.sums.what(&at(&self.path, &change.path));
        let put = self.base.get(&as_kept(&change.path));
        is.is_ok_and(|is| is.as_ref() == put.map(|(_, what)| what))
    }

    /// The changes among `changes` in which git sees none: line endings it reads as the same, a
    /// right to run it does not keep. They are put back in the copy.
    pub fn drop_unseen(&mut self, changes: &mut Vec<Change>) -> Result<Vec<String>, String> {
        let seen = seen_by_git(&self.path)?;
        let (kept, unseen): (Vec<_>, Vec<_>) = std::mem::take(changes)
            .into_iter()
            .partition(|c| c.code != 'M' || c.was.is_none() || seen.contains(&as_kept(&c.path)));
        *changes = kept;
        let mut back = Vec::new();
        for change in &unseen {
            back.push(Change {
                now: now(&at(self.source.worktree, &change.path))?,
                ..change.clone()
            });
            if let Some(was) = &change.was {
                let entry = (change.path.clone(), was.clone());
                self.base.insert(as_kept(&change.path), entry);
            }
        }
        write(&self.path, &back)?;
        Ok(unseen.into_iter().map(|c| c.path).collect())
    }
}

enum Seen {
    Nothing,
    Folder,
    Change(Change),
}

/// `git add -N` for the new files of `changes`, a few at a time (a command line has an end).
pub fn show_new(runner: &dyn Runner, dir: &Path, changes: &[Change]) -> Result<(), String> {
    let new: Vec<&str> = changes
        .iter()
        .filter(|c| c.code == '?' && !c.ignored)
        .map(|c| c.path.as_str())
        .collect();
    for some in new.chunks(50) {
        let args: Vec<&str> = ["add", "-N", "--"].iter().chain(some).copied().collect();
        git(runner, dir, &args)?;
    }
    Ok(())
}

/// The paths in which git sees a difference from `HEAD` in `dir`.
pub fn seen_by_git(dir: &Path) -> Result<Vec<String>, String> {
    let args = ["diff", "--name-only", "--no-renames", "-z", "HEAD"];
    let names = git_alone(dir, &args)?;
    Ok(names
        .split('\0')
        .filter(|n| !n.is_empty())
        .map(as_kept)
        .collect())
}
