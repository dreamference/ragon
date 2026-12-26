//! The folder a `task` keeps its state in, and the folder of one task's copies.
//!
//! Nothing is made, counted or removed before the place is known: where it really is, that it is
//! this user's, and that no sandboxed command may write there. What is removed at the end is what
//! the task itself made and still finds as it made it.

use std::cell::RefCell;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use crate::exec::GitFolders;
use crate::folder::{Folder, Id};
use crate::paths::read_own;

/// The state folder, held open.
pub struct State {
    /// Where it really is.
    pub path: PathBuf,
    folder: Folder,
}

/// `path` with the links of the part that exists followed, and the names that do not exist yet.
fn real(path: &Path) -> Result<(PathBuf, Vec<String>), String> {
    let said = |path: &Path, e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let path = std::path::absolute(path).map_err(|e| said(path, &e))?;
    let mut missing = Vec::new();
    let mut there = path.as_path();
    loop {
        match std::fs::symlink_metadata(there) {
            Ok(_) => {
                let real = there.canonicalize().map_err(|e| said(there, &e))?;
                missing.reverse();
                return Ok((real, missing));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(said(there, &e)),
        }
        let name = match there.components().next_back() {
            Some(Component::Normal(name)) => name.to_str(),
            _ => None,
        };
        let above = name.zip(there.parent());
        let (name, above) = above.ok_or_else(|| said(&path, &"it cannot be made"))?;
        missing.push(name.to_string());
        there = above;
    }
}

impl State {
    /// The state folder `path`, made if it is not there. `open` says which folder that every
    /// sandboxed command may write holds a path.
    pub fn at(
        path: &Path,
        worktree: &Path,
        git: Option<&GitFolders>,
        open: &dyn Fn(&Path) -> Option<PathBuf>,
    ) -> Result<Self, String> {
        let refused = |why: String| format!("the state folder {} {why}", path.display());
        let (there, missing) = real(path).map_err(|e| refused(format!("cannot be used: {e}")))?;
        let full = missing
            .iter()
            .fold(there.clone(), |dir, name| dir.join(name));
        if let Some(dir) = open(&full) {
            return Err(refused(format!(
                "is in {}, which every sandboxed command may write; a task runs only with its state outside the temp folders",
                dir.display()
            )));
        }
        let within = [Some(worktree), git.map(|git| git.common.as_path())];
        if let Some(dir) = within
            .into_iter()
            .flatten()
            .find(|dir| full.starts_with(dir))
        {
            return Err(refused(format!("is in {}", dir.display())));
        }
        let made = || -> std::io::Result<Folder> {
            let mut folder = Folder::open(&there)?;
            for name in &missing {
                folder = folder
                    .make_folder(name, false)
                    .or_else(|e| match e.kind() {
                        // Another task made it at the same time.
                        ErrorKind::AlreadyExists => folder.folder(name),
                        _ => Err(e),
                    })?;
            }
            folder.is_own()?;
            Ok(folder)
        };
        let folder = made().map_err(|e| refused(format!("cannot be used: {e}")))?;
        Ok(Self { path: full, folder })
    }

    /// The folder `name` in it, made if it is not there; never a link.
    pub fn folder(&self, name: &str) -> Result<Folder, String> {
        let found = match self.folder.make_folder(name, false) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => self.folder.folder(name),
            made => made,
        };
        found
            .and_then(|folder| folder.is_own().map(|()| folder))
            .map_err(|e| {
                let path = self.path.join(name);
                format!("the state folder {} cannot be used: {e}", path.display())
            })
    }
}

/// The folder of one task's copies. It goes, with them, at the end.
pub struct Work {
    path: PathBuf,
    folder: Option<Folder>,
    id: Id,
    /// The repository's folder of worktrees.
    records: PathBuf,
    /// The copies git was asked to make.
    copies: RefCell<Vec<PathBuf>>,
}

impl Work {
    /// Makes `work/<id>` in the state folder, which must be new.
    pub fn new(state: &State, id: &str, git: &GitFolders) -> Result<Self, String> {
        let made = state.folder("work")?.make_folder(id, true);
        let said = |e: std::io::Error| format!("the folder for the copies: {e}");
        let folder = made.map_err(said)?;
        Ok(Self {
            path: state.path.join("work").join(id),
            id: folder.id().map_err(said)?,
            folder: Some(folder),
            records: git.common.join("worktrees"),
            copies: RefCell::default(),
        })
    }

    /// Where the copies are.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// An empty folder `name/<called>` for a copy, known from now on as one of this task.
    pub fn place(&self, name: &str, called: &str) -> Result<PathBuf, String> {
        let above = self.folder.as_ref().ok_or("the copies are gone")?;
        let made = above
            .make_folder(name, true)
            .and_then(|folder| folder.make_folder(called, true));
        made.map_err(|e| format!("the folder for a copy: {e}"))?;
        let path = self.path.join(name).join(called);
        self.copies.borrow_mut().push(path.clone());
        Ok(path)
    }

    /// Git's own folder for the copy at `path`: the one whose `gitdir` names it, if there is one.
    pub fn record(&self, path: &Path) -> Result<Option<PathBuf>, String> {
        let said = |e: std::io::Error| format!("{}: {e}", self.records.display());
        let entries = match std::fs::read_dir(&self.records) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            entries => entries.map_err(said)?,
        };
        for entry in entries {
            let dir = entry.map_err(said)?.path();
            // One that cannot be read is of another worktree: git has just written this one.
            let Ok(Some(text)) = read_own(&dir.join("gitdir")) else {
                continue;
            };
            let back = dir.join(text.trim());
            let holds = back.parent().and_then(|dir| dir.canonicalize().ok());
            if holds.as_deref() == Some(path) && back.file_name() == Some(".git".as_ref()) {
                return Ok(Some(dir));
            }
        }
        Ok(None)
    }

    /// Where older tasks left copies because their server was ended. `running` says which tasks run.
    pub fn left_behind(&self, running: &dyn Fn(&str) -> bool) -> Vec<PathBuf> {
        let all = self.path.parent().map(std::fs::read_dir);
        let names = all.into_iter().flatten().flatten().flatten();
        let mut left: Vec<PathBuf> = names
            .filter(|entry| entry.path() != self.path)
            .filter(|entry| !running(&entry.file_name().to_string_lossy()))
            .map(|entry| entry.path())
            .collect();
        left.sort();
        left
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        // The records first: they are known by the folders of the copies.
        for copy in self.copies.take() {
            if let Ok(Some(record)) = self.record(&copy) {
                let _ = std::fs::remove_dir_all(record);
            }
        }
        // Windows removes no folder that is held open.
        self.folder = None;
        let is_own = Folder::open(&self.path).and_then(|now| now.id());
        if is_own.is_ok_and(|now| now == self.id) && std::fs::remove_dir_all(&self.path).is_err() {
            // A folder the run left without rights.
            #[cfg(unix)]
            open_up(&self.path);
            let _ = std::fs::remove_dir_all(&self.path);
        }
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
