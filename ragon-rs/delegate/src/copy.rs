//! The disposable copies a `task` works in, and the one way back into the worktree.
//!
//! The model, the acceptance test and the gates never run in the caller's worktree. Each gets a
//! copy of its own ([`Source::copy`]): a detached linked worktree under Ragon's state folder with
//! the tracked files as they are on disk, and no file git ignores. After a run the copy is walked
//! ([`Copy::changes`]): what changed is found by content, whatever git's status, ignore rules or
//! index flags would say, and read once. Those bytes are what the checks judge, in the next copy,
//! and what [`crate::takeover`] writes, so that nothing a leftover process does later counts.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{File, Permissions};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use crate::exec::{
    GitFolders, Runner, Tracked, git, git_file, ignored_paths, is_build_artifact,
};
use crate::folder::{Folder, Kind};
use crate::paths::{as_kept, at, is_git, join, read_own, second_name};
use crate::state::Work;
use crate::takeover::{TakeOver, possible};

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
    pub(crate) was: Option<What>,
    pub(crate) now: Option<Now>,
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
pub struct Sums([RandomState; 2]);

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

    /// What a file or link that `now` tells of is.
    pub fn of(&self, now: &Now) -> What {
        match now {
            Now::Link(to, _) => What::Link(to.clone()),
            Now::File { bytes, program } => {
                let mut sums = self.0.each_ref().map(BuildHasher::build_hasher);
                for sum in &mut sums {
                    sum.write(bytes);
                }
                What::File {
                    sum: sums.map(|sum| sum.finish()),
                    program: *program,
                }
            }
        }
    }

    /// What the entry `name` of `folder` is; `None` when it is not there.
    pub fn what(&self, folder: &Folder, name: &str) -> Result<Option<What>, String> {
        let said = |e: std::io::Error| e.to_string();
        match folder.kind(name).map_err(said)? {
            None => Ok(None),
            Some(Kind::Link) => Ok(Some(What::Link(folder.read_link(name).map_err(said)?))),
            Some(Kind::File) => {
                let (file, rights) = file_of(folder, name)?;
                let sum = self.pass(file, std::io::sink()).map_err(said)?;
                let program = is_program(&rights);
                Ok(Some(What::File { sum, program }))
            }
            Some(_) => Err("not an ordinary file".into()),
        }
    }

    /// [`Sums::what`] for a path below `root`.
    fn what_at(&self, root: &Folder, path: &str) -> Result<Option<What>, String> {
        match root.above(path).map_err(|e| e.to_string())? {
            Some((folder, name)) => self.what(&folder, name),
            None => Ok(None),
        }
    }
}

/// The ordinary file `name` of `folder`, opened, and its rights.
fn file_of(folder: &Folder, name: &str) -> Result<(File, Permissions), String> {
    let file = folder.file(name).map_err(|e| e.to_string())?;
    let kind = file.metadata().map_err(|e| e.to_string())?;
    if kind.is_file() {
        Ok((file, kind.permissions()))
    } else {
        Err("not an ordinary file".into())
    }
}

#[cfg(unix)]
fn is_program(rights: &Permissions) -> bool {
    std::os::unix::fs::PermissionsExt::mode(rights) & 0o111 != 0
}

#[cfg(not(unix))]
fn is_program(_rights: &Permissions) -> bool {
    false
}

/// `rights` with the right to run the file, for those who may read it, or without.
#[cfg(unix)]
pub fn rights(rights: Permissions, program: bool) -> Permissions {
    use std::os::unix::fs::PermissionsExt;
    let mode = rights.mode();
    let run = if program { (mode & 0o444) >> 2 } else { 0 };
    PermissionsExt::from_mode(mode & !0o111 | run)
}

#[cfg(not(unix))]
pub fn rights(rights: Permissions, _program: bool) -> Permissions {
    rights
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
pub(crate) fn plain(path: &Path) -> String {
    let text = path.display().to_string();
    match text.strip_prefix(r"\\?\") {
        Some(rest) => match rest.strip_prefix(r"UNC\") {
            Some(share) => format!(r"\\{share}"),
            None => rest.to_string(),
        },
        None => text,
    }
}

/// The worktree the copies are made of.
pub struct Source<'a> {
    runner: &'a dyn Runner,
    worktree: &'a Path,
    /// The worktree, held open from before the first copy to the taking over.
    root: Folder,
    git: &'a GitFolders,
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
    root: Folder,
    /// Its tracked files before anything ran in it, by [`as_kept`].
    base: BTreeMap<String, (String, What)>,
    git_file: String,
}

impl<'a> Source<'a> {
    pub fn new(
        runner: &'a dyn Runner,
        worktree: &'a Path,
        git: &'a GitFolders,
        commit: &'a str,
        tracked: &'a [Tracked],
        work: &'a Work,
    ) -> Result<Self, String> {
        let root = Folder::open(worktree).map_err(|e| format!("the worktree: {e}"))?;
        Ok(Self {
            runner,
            worktree,
            root,
            git,
            commit,
            tracked,
            packages: vec![],
            work,
            sums: Sums::default(),
        })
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
        let called = self.worktree.file_name().and_then(|name| name.to_str());
        let path = self.work.place(name, called.unwrap_or("worktree"))?;
        let add = ["worktree", "add", "--detach", "--no-checkout", "--"];
        let to = plain(&path);
        let args: Vec<&str> = add.into_iter().chain([to.as_str(), self.commit]).collect();
        git(self.runner, self.worktree, &args)?;
        let record = self.work.record(&path)?;
        let made = GitFolders::of(&path)?;
        if record.as_ref() != Some(&made.own) || made.common != self.git.common {
            return Err("git made the copy in another repository".into());
        }
        let mut copy = Copy {
            source: self,
            root: Folder::open(&path).map_err(|e| e.to_string())?,
            git_file: git_file(&path)?,
            path,
            base: BTreeMap::new(),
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
            copy.base.remove(&as_kept(&change.path));
            if let Some(now) = &change.now {
                let entry = (change.path.clone(), self.sums.of(now));
                copy.base.insert(as_kept(&change.path), entry);
            }
        }
        Ok(copy)
    }

    /// An error when the changes of a task could not go into the worktree. A copy that takes links is
    /// where one can come to be, so the worktree must take them then.
    pub fn can_take_over(&self) -> Result<(), String> {
        let link = self.work.path().join("link");
        let links = make_link(Path::new("nowhere"), &link, false).is_ok();
        if links {
            remove_link(&link).map_err(|e| format!("{}: {e}", link.display()))?;
        }
        possible(&self.root, links)
    }

    /// Writes `changes` into the worktree: each only where nothing changed since the copies were
    /// made, all or none ([`TakeOver`]).
    pub fn take_over(&self, changes: &[Change]) -> Result<TakeOver<'_>, String> {
        TakeOver::of(&self.sums, self.worktree, &self.root, changes)
    }
}

/// What stands at `path` below `root` (the folder at `base`), with its bytes.
fn now(root: &Folder, base: &Path, path: &str) -> Result<Option<Now>, String> {
    let said = |e: std::io::Error| e.to_string();
    let Some((folder, name)) = root.above(path).map_err(said)? else {
        return Ok(None);
    };
    match folder.kind(name).map_err(said)? {
        None => Ok(None),
        Some(Kind::Link) => {
            let to = folder.read_link(name).map_err(said)?;
            let folder = std::fs::metadata(at(base, path)).is_ok_and(|kind| kind.is_dir());
            Ok(Some(Now::Link(to, folder)))
        }
        Some(_) => {
            let (mut file, rights) = file_of(&folder, name)?;
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).map_err(said)?;
            let program = is_program(&rights);
            Ok(Some(Now::File { bytes, program }))
        }
    }
}

/// Puts what `changes` leave into the copy `root`, in which nothing runs yet: what goes first, then
/// files, then links, so that none is written through another.
fn write(root: &Path, changes: &[Change]) -> Result<(), String> {
    let said = |path: &str, e: std::io::Error| format!("{path}: {e}");
    let mut had = BTreeMap::new();
    for change in changes {
        let path = change.path.as_str();
        let full = at(root, path);
        match std::fs::symlink_metadata(&full) {
            Ok(kind) if kind.is_file() => had.insert(path, kind.permissions()),
            Ok(_) => None,
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                continue;
            }
            Err(e) => return Err(said(path, e)),
        };
        remove_link(&full).map_err(|e| said(path, e))?;
        // As git does: a folder goes with its last file.
        let mut above = path;
        while let Some((folder, _)) = above.rsplit_once('/') {
            if std::fs::remove_dir(at(root, folder)).is_err() {
                break;
            }
            above = folder;
        }
    }
    let (files, links): (Vec<_>, Vec<_>) = changes
        .iter()
        .filter_map(|c| c.now.as_ref().map(|now| (c.path.as_str(), now)))
        .partition(|(_, now)| matches!(now, Now::File { .. }));
    for (path, now) in files.into_iter().chain(links) {
        let full = at(root, path);
        let folder = full.parent().map_or(Ok(()), std::fs::create_dir_all);
        let put = folder.and_then(|()| match now {
            Now::Link(to, folder) => make_link(to, &full, *folder),
            Now::File { bytes, program } => {
                let mut file = File::create_new(&full)?;
                file.write_all(bytes)?;
                let own = file.metadata()?.permissions();
                let old = had.get(path).cloned();
                file.set_permissions(rights(old.unwrap_or(own), *program))
            }
        });
        put.map_err(|e| said(path, e))?;
    }
    Ok(())
}

/// Copies the folder `from` with all it holds; a link stays a link.
fn copy_folder(from: &Path, to: &Path, roots: (&Path, &Path)) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let (kind, to) = (entry.file_type()?, to.join(entry.file_name()));
        if kind.is_symlink() {
            copy_package_link(&entry.path(), &to, roots)?;
        } else if kind.is_dir() {
            copy_folder(&entry.path(), &to, roots)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

fn copy_package_link(from: &Path, to: &Path, _roots: (&Path, &Path)) -> std::io::Result<()> {
    #[cfg(windows)]
    if let Ok(target) = junction::get_target(from)
        && let Ok(target) = target.canonicalize()
        && let Ok(relative) = target.strip_prefix(_roots.0.canonicalize()?)
    {
        // An npm workspace junction names an absolute path. Retarget it into the disposable copy.
        return junction::create(_roots.1.join(relative), to);
    }

    let folder = std::fs::metadata(from).is_ok_and(|kind| kind.is_dir());
    make_link(&std::fs::read_link(from)?, to, folder)
}

/// A name in a folder, as text.
fn text_of(name: OsString) -> Result<String, String> {
    name.into_string()
        .map_err(|name| format!("{} is no readable name", name.display()))
}

impl Copy<'_> {
    /// Copies the tracked files. The folder of a submodule stays empty.
    fn fill(&mut self) -> Result<(), String> {
        let sums = &self.source.sums;
        for tracked in self.source.tracked {
            let path = &tracked.path;
            let to = at(&self.path, path);
            let failed = |e: &dyn std::fmt::Display| format!("{path} cannot be copied: {e}");
            let said = |e: std::io::Error| failed(&e);
            if tracked.is_submodule() {
                std::fs::create_dir_all(&to).map_err(said)?;
                continue;
            }
            // Only what is not there is left out: not checked out.
            let place = self.source.root.above(path).map_err(said)?;
            let kind = match &place {
                Some((folder, name)) => folder.kind(name).map_err(said)?,
                None => None,
            };
            let (Some((folder, name)), Some(kind)) = (place, kind) else {
                if path.contains(char::REPLACEMENT_CHARACTER) {
                    return Err(failed(&"its name is no text"));
                }
                continue;
            };
            to.parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .map_err(said)?;
            let what = if kind == Kind::Link {
                let target = folder.read_link(name).map_err(said)?;
                let from = at(self.source.worktree, path);
                let folder = std::fs::metadata(from).is_ok_and(|kind| kind.is_dir());
                make_link(&target, &to, folder).map_err(said)?;
                What::Link(target)
            } else {
                let (file, rights) = file_of(&folder, name).map_err(|e| failed(&e))?;
                let new = File::create_new(&to).map_err(said)?;
                let sum = sums.pass(file, &new).map_err(said)?;
                let program = is_program(&rights);
                new.set_permissions(rights).map_err(said)?;
                What::File { sum, program }
            };
            self.base.insert(as_kept(path), (path.clone(), what));
        }
        for path in &self.source.packages {
            copy_folder(
                &at(self.source.worktree, path),
                &at(&self.path, path),
                (self.source.worktree, &self.path),
            )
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
        let sums = &self.source.sums;
        let is = sums.what_at(&self.root, path).map_err(|e| said(&e))?;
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
        let now = now(&self.root, &self.path, path).map_err(|e| said(&e))?;
        if now.as_ref().map(|now| sums.of(now)) != is {
            return Err(format!("{path} changed while it was read"));
        }
        Ok(Seen::Change(Change {
            path: name,
            code,
            ignored: ignored && code == '?',
            was,
            now,
        }))
    }

    /// Tells the copy's git of the new files, as `git add -N` does, without their content.
    pub fn show_new(&self, changes: &[Change]) -> Result<(), String> {
        show_new(self.source.runner, &self.path, changes)
    }

    /// True when `change` still stands in the copy as it was put there.
    pub fn holds(&self, change: &Change) -> bool {
        let is = self.source.sums.what_at(&self.root, &change.path);
        let put = self.base.get(&as_kept(&change.path));
        is.is_ok_and(|is| is.as_ref() == put.map(|(_, what)| what))
    }

    /// The changes among `changes` in which git sees none: line endings it reads as the same, a
    /// right to run it does not keep. They are put back in the copy.
    pub fn drop_unseen(&mut self, changes: &mut Vec<Change>) -> Result<Vec<String>, String> {
        let seen = seen_by_git(self.source.runner, &self.path)?;
        let (kept, unseen): (Vec<_>, Vec<_>) = std::mem::take(changes)
            .into_iter()
            .partition(|c| c.code != 'M' || c.was.is_none() || seen.contains(&as_kept(&c.path)));
        *changes = kept;
        let mut back = Vec::new();
        for change in &unseen {
            let now = now(&self.source.root, self.source.worktree, &change.path)?;
            if now.as_ref().map(|now| self.source.sums.of(now)) != change.was {
                return Err(format!("{} changed in the worktree meanwhile", change.path));
            }
            back.push(Change {
                now,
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
pub fn seen_by_git(runner: &dyn Runner, dir: &Path) -> Result<Vec<String>, String> {
    let args = ["diff", "--name-only", "--no-renames", "-z", "HEAD"];
    let names = git(runner, dir, &args)?;
    Ok(names
        .split('\0')
        .filter(|n| !n.is_empty())
        .map(as_kept)
        .collect())
}

#[cfg(test)]
mod verbatim_path_tests {
    use super::plain;
    use std::path::Path;

    /// #6247: the prefix goes from a drive path and from a share's.
    #[test]
    fn a_verbatim_path_is_given_to_programs_plain() {
        assert_eq!(plain(Path::new(r"\\?\UNC\server\share\x")), r"\\server\share\x");
        assert_eq!(plain(Path::new(r"\\?\C:\repo")), r"C:\repo");
        assert_eq!(plain(Path::new("/var/tmp/repo")), "/var/tmp/repo");
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn npm_workspace_junction_points_into_the_copy() {
        let root = std::env::temp_dir().join(format!("ragon-copy-junction-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let source = root.join("source");
        let copy = root.join("copy");
        let original_package = source.join("packages/example");
        let copied_package = copy.join("packages/example");
        fs::create_dir_all(&original_package).unwrap();
        fs::write(original_package.join("original"), b"keep").unwrap();
        fs::create_dir_all(&copied_package).unwrap();
        fs::create_dir_all(source.join("node_modules")).unwrap();
        crate::tools::tests::link_folder(&original_package, &source.join("node_modules/example"));

        copy_folder(
            &source.join("node_modules"),
            &copy.join("node_modules"),
            (&source, &copy),
        )
        .unwrap();

        let copied_junction = copy.join("node_modules/example");
        let target = fs::read_link(&copied_junction).unwrap();
        assert_eq!(
            target.canonicalize().unwrap(),
            copied_package.canonicalize().unwrap()
        );
        fs::remove_dir_all(&copy).unwrap();
        assert_eq!(fs::read(original_package.join("original")).unwrap(), b"keep");
    }
}
