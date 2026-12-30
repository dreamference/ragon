//! The one way back into the worktree.
//!
//! The changes of a task go in together or not at all. Every folder on the way is looked up once,
//! from the worktree's root and past no link, and held open ([`Folder`]): each entry is made, moved
//! and removed in the folder that was checked, wherever its path leads by then. Nothing is written
//! over. What stands at a place is first moved into a folder of this task's own (`.ragon-task-…` in
//! the worktree) and looked at there, and a new file is moved to its place only when that is empty.
//! That folder is made for this account alone and shown to be so before anything is moved into it.
//! Windows differs twice: an account can open a file by its path past a folder that is closed to it,
//! so what was set aside is held against writing too; and a file keeps the access list of the folder
//! it was made in, so a new file is filled beside its destination and published there when whole.
//! Until [`TakeOver::keep`] everything can go back, and does when the value is dropped.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{BuildHasher, RandomState};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::copy::{Change, Now, Sums, What, rights};
use crate::folder::{Folder, Kind};
use crate::paths::has_second_name;

/// Something done in the worktree, to be undone in reverse.
#[derive(Debug)]
enum Step {
    /// What stood at `path` is `kept` in the task's folder.
    Aside { path: String, kept: String },
    /// A folder that went with its last file.
    Pruned {
        path: String,
        rights: std::fs::Permissions,
    },
    /// A folder made for a new file.
    Made { path: String },
    /// A new file or link.
    Put { path: String, what: What },
}

pub struct TakeOver<'a> {
    sums: &'a Sums,
    root: PathBuf,
    /// The folders in use, by their path; the root is the empty one.
    held: BTreeMap<String, Folder>,
    /// The task's folder, its name, and what this task has put there.
    aside: Option<Folder>,
    name: String,
    own: BTreeSet<String>,
    steps: Vec<Step>,
    numbers: usize,
    /// What nobody else may write as long as it is set aside, by its name there.
    kept: BTreeMap<String, std::fs::File>,
}

/// A folder in `root` for this account alone, and its name.
fn private(root: &Folder) -> Result<(String, Folder), String> {
    let name = format!(
        ".ragon-task-{}-{:016x}",
        std::process::id(),
        RandomState::new().hash_one(0)
    );
    let folder = root.make_private(&name).map_err(said(&name))?;
    #[cfg(test)]
    seam::reach("made");
    if let Err(e) = folder.is_private() {
        // Windows removes no folder that is held open.
        drop(folder);
        let _ = root.remove_folder(&name);
        return Err(format!(
            "the worktree takes no folder for this account alone: {e}"
        ));
    }
    Ok((name, folder))
}

/// An error when a taking over could not be made in the worktree `root`: asked before a task runs.
/// `links`: whether a task may come to have links.
pub fn possible(root: &Folder, links: bool) -> Result<(), String> {
    let (name, folder) = private(root)?;
    let link = || {
        folder.make_link("link", Path::new("nowhere"), false)?;
        folder.remove("link")
    };
    let linked = if links { link() } else { Ok(()) };
    // Every file a task changes is moved into place without replacing, which some file
    // systems cannot do.
    let moved = || {
        drop(folder.make_file("probe")?);
        let moved = folder.rename("probe", &folder, "moved");
        folder.remove(if moved.is_ok() { "moved" } else { "probe" })?;
        moved
    };
    let moved = moved();
    drop(folder);
    let gone = root.remove_folder(&name).map_err(said(&name))?;
    linked.map_err(|e| format!("no link can be made in the worktree: {e}"))?;
    moved.map_err(|e| format!("no file can be moved into place in the worktree: {e}"))?;
    if gone {
        Ok(())
    } else {
        Err(format!("{name} holds files that are not the task's"))
    }
}

fn above(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn said(path: &str) -> impl Fn(std::io::Error) -> String {
    move |e| format!("{path}: {e}")
}

fn moved_on(path: &str) -> String {
    format!("{path} changed in the worktree meanwhile")
}

impl<'a> TakeOver<'a> {
    /// Puts `changes` into the worktree `path`, held open as `root` since the copies were made of it.
    pub fn of(
        sums: &'a Sums,
        path: &Path,
        root: &Folder,
        changes: &[Change],
    ) -> Result<Self, String> {
        // Nothing is touched before every place was looked at.
        for change in changes {
            check(sums, root, change)?;
        }
        #[cfg(test)]
        seam::reach("checked");
        let root = root.again().map_err(said("the worktree"))?;
        let (name, aside) = private(&root)?;
        let mut taking = Self {
            sums,
            root: path.to_path_buf(),
            held: [(String::new(), root)].into(),
            aside: Some(aside),
            name,
            own: BTreeSet::new(),
            steps: vec![],
            numbers: 0,
            kept: BTreeMap::new(),
        };
        let put = taking.put_all(changes).and_then(|()| {
            #[cfg(test)]
            seam::reach("put");
            taking.stands()
        });
        match put {
            Ok(()) => Ok(taking),
            Err(e) => Err(match taking.undo() {
                Ok(()) => e,
                Err(also) => format!("{e}; and not all could be put back: {also}"),
            }),
        }
    }

    /// The changes stay; what stood there before goes.
    pub fn keep(mut self) -> Result<(), String> {
        for step in std::mem::take(&mut self.steps) {
            if let Step::Aside { kept, .. } = step {
                self.own.insert(kept);
            }
        }
        self.close()
    }

    /// Everything goes back. What another program has written at a place meanwhile stays there, and
    /// the error says where the content of before is.
    pub fn undo(mut self) -> Result<(), String> {
        self.back()
    }

    fn back(&mut self) -> Result<(), String> {
        #[cfg(test)]
        if !self.steps.is_empty() {
            seam::reach("undo");
        }
        let mut left = Vec::new();
        while let Some(step) = self.steps.pop() {
            if let Err(why) = self.back_one(&step) {
                left.push(match &step {
                    Step::Aside { path, kept } => {
                        format!("{why}; what {path} was is in {}/{kept}", self.name)
                    }
                    _ => why,
                });
            }
        }
        if left.is_empty() {
            return self.close();
        }
        let _ = self.close();
        Err(left.join("; "))
    }

    fn back_one(&mut self, step: &Step) -> Result<(), String> {
        match step {
            Step::Put { path, what } => {
                let to = self.number();
                self.aside_from(path, &to)?;
                let held = self.hold(&to);
                let is = held.and_then(|()| self.sums.what(self.aside()?, &to));
                if is.as_ref().is_ok_and(|is| is.as_ref() == Some(what)) {
                    self.own.insert(to);
                    return Ok(());
                }
                // Not what was put there.
                self.back_to(&to, path)?;
                Err(moved_on(path))
            }
            Step::Aside { path, kept } => self.back_to(kept, path),
            Step::Made { path } => {
                self.held.remove(path);
                let (folder, name) = above(path);
                // With something of another program in it, it stays.
                let gone = self.folder(folder)?.remove_folder(name);
                gone.map(|_| ()).map_err(said(path))
            }
            Step::Pruned { path, rights } => {
                let (folder, name) = above(path);
                let folder = self.folder(folder)?;
                let again = match folder.make_folder(name, false) {
                    Ok(again) => again.allow(rights.clone()).map(|()| again),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => folder.folder(name),
                    Err(e) => Err(e),
                };
                self.held.insert(path.clone(), again.map_err(said(path))?);
                Ok(())
            }
        }
    }

    /// Removes the task's folder and what the task put there. What is not its own stays.
    fn close(&mut self) -> Result<(), String> {
        let Some(aside) = self.aside.take() else {
            return Ok(());
        };
        self.kept.clear();
        for name in std::mem::take(&mut self.own) {
            aside.remove(&name).map_err(said(&self.name))?;
        }
        // Windows removes no folder that is held open.
        drop(aside);
        match self.held[""].remove_folder(&self.name) {
            Ok(true) => Ok(()),
            Ok(false) => Err(format!("{} holds files that are not the task's", self.name)),
            Err(e) => Err(said(&self.name)(e)),
        }
    }

    fn number(&mut self) -> String {
        self.numbers += 1;
        self.numbers.to_string()
    }

    fn aside(&self) -> Result<&Folder, String> {
        self.aside.as_ref().ok_or("it is over".into())
    }

    /// The folder `path`, looked up once.
    fn folder(&mut self, path: &str) -> Result<&Folder, String> {
        if !self.held.contains_key(path) {
            let (over, name) = above(path);
            let folder = self.folder(over)?.folder(name).map_err(said(path))?;
            self.held.insert(path.to_string(), folder);
        }
        Ok(&self.held[path])
    }

    /// Moves what stands at `path` into the task's folder as `to`.
    fn aside_from(&mut self, path: &str, to: &str) -> Result<(), String> {
        let (folder, name) = above(path);
        self.folder(folder)?;
        let from = &self.held[folder];
        from.rename(name, self.aside()?, to).map_err(said(path))
    }

    /// From now on nobody else writes `name` of the task's folder.
    fn hold(&mut self, name: &str) -> Result<(), String> {
        if let Some(held) = self.aside()?.hold(name).map_err(|e| e.to_string())? {
            self.kept.insert(name.to_string(), held);
        }
        Ok(())
    }

    /// Moves `name` of the task's folder to `path`, where nothing stands.
    fn back_to(&mut self, name: &str, path: &str) -> Result<(), String> {
        self.kept.remove(name);
        let (folder, to) = above(path);
        self.folder(folder)?;
        let into = &self.held[folder];
        self.aside()?.rename(name, into, to).map_err(said(path))
    }

    fn put_all(&mut self, changes: &[Change]) -> Result<(), String> {
        let mut kept = BTreeMap::new();
        for change in changes.iter().filter(|c| c.was.is_some()) {
            let path = &change.path;
            let to = self.number();
            self.aside_from(path, &to)?;
            self.steps.push(Step::Aside {
                path: path.clone(),
                kept: to.clone(),
            });
            // Looked at where nobody else writes it: it may have changed since the check.
            self.hold(&to).map_err(|e| format!("{path}: {e}"))?;
            if self.sums.what(self.aside()?, &to)? != change.was {
                return Err(moved_on(path));
            }
            kept.insert(path.as_str(), to);
        }
        for change in changes.iter().filter(|c| c.now.is_none()) {
            self.prune(&change.path, changes)?;
        }
        // Files before links, so that none is written through another.
        let (files, links): (Vec<_>, Vec<_>) = changes
            .iter()
            .filter_map(|c| c.now.as_ref().map(|now| (c, now)))
            .partition(|(_, now)| matches!(now, Now::File { .. }));
        for (change, now) in files.into_iter().chain(links) {
            let path = &change.path;
            let folder = above(path).0;
            self.make(folder)?;
            let what = self.sums.of(now);
            match now {
                Now::File { bytes, program } => {
                    let old = kept.get(path.as_str());
                    self.put_file(path, bytes, *program, old)?;
                }
                Now::Link(to, leads) => {
                    let made = self.folder(folder)?.make_link(above(path).1, to, *leads);
                    made.map_err(said(path))?;
                }
            }
            self.steps.push(Step::Put {
                path: path.clone(),
                what,
            });
        }
        Ok(())
    }

    /// Puts the new file `path` where nothing stands, with the rights of `old` if there was one.
    #[cfg(not(windows))]
    fn put_file(
        &mut self,
        path: &str,
        bytes: &[u8],
        program: bool,
        old: Option<&String>,
    ) -> Result<(), String> {
        let old = self.rights_of(old).map_err(said(path))?;
        let new = self.number();
        let mut file = self.aside()?.make_file(&new).map_err(said(path))?;
        self.own.insert(new.clone());
        write(&mut file, bytes, program, old).map_err(said(path))?;
        self.back_to(&new, path)?;
        self.own.remove(&new);
        Ok(())
    }

    /// Publishes a finished file that inherited its destination folder's access list.
    #[cfg(windows)]
    fn put_file(
        &mut self,
        path: &str,
        bytes: &[u8],
        program: bool,
        old: Option<&String>,
    ) -> Result<(), String> {
        let old = self.rights_of(old).map_err(said(path))?;
        let (folder, name) = above(path);
        self.folder(folder)?
            .publish_file(name, |file| write(file, bytes, program, old))
            .map_err(said(path))
    }

    /// The rights of the file `old` in the task's folder.
    fn rights_of(&self, old: Option<&String>) -> std::io::Result<Option<std::fs::Permissions>> {
        let aside = self.aside().map_err(std::io::Error::other)?;
        match old {
            Some(old) if aside.kind(old)? == Some(Kind::File) => {
                Ok(Some(aside.file(old)?.metadata()?.permissions()))
            }
            _ => Ok(None),
        }
    }

    /// Makes the folder `path` and those above it, as far as they are not there.
    fn make(&mut self, path: &str) -> Result<(), String> {
        if path.is_empty() || self.held.contains_key(path) {
            return Ok(());
        }
        let (over, name) = above(path);
        self.make(over)?;
        let folder = &self.held[over];
        if folder.kind(name).map_err(said(path))?.is_some() {
            return self.folder(path).map(|_| ());
        }
        let made = folder.make_folder(name, false).map_err(said(path))?;
        self.held.insert(path.to_string(), made);
        self.steps.push(Step::Made {
            path: path.to_string(),
        });
        Ok(())
    }

    /// As git does: a folder goes with its last file. One that a change goes into stays.
    fn prune(&mut self, path: &str, changes: &[Change]) -> Result<(), String> {
        let mut at = above(path).0;
        while !at.is_empty() {
            let below = |c: &Change| {
                c.now.is_some() && c.path.strip_prefix(at).is_some_and(|r| r.starts_with('/'))
            };
            let gone = |step: &Step| matches!(step, Step::Pruned { path, .. } if path == at);
            if changes.iter().any(below) || self.steps.iter().any(gone) {
                break;
            }
            let meta = self.folder(at)?.meta().map_err(said(at))?;
            self.held.remove(at);
            let (over, name) = above(at);
            let gone = self.folder(over)?.remove_folder(name).map_err(said(at))?;
            if !gone {
                break;
            }
            self.steps.push(Step::Pruned {
                path: at.to_string(),
                rights: meta.permissions(),
            });
            at = over;
        }
        Ok(())
    }

    /// An error unless every folder in use is still the one its path leads to.
    fn stands(&self) -> Result<(), String> {
        let root = Folder::open(&self.root).map_err(said("the worktree"))?;
        for (path, held) in &self.held {
            let there = if path.is_empty() {
                root.again().map(Some)
            } else {
                match root.above(path) {
                    Ok(Some((folder, name))) => folder.folder(name).map(Some),
                    Ok(None) => Ok(None),
                    Err(e) => Err(e),
                }
            };
            let there = there.and_then(|there| there.map(|there| there.id()).transpose());
            let same = there.map_err(said(path))? == Some(held.id().map_err(said(path))?);
            if !same {
                let path = if path.is_empty() {
                    "the worktree"
                } else {
                    path
                };
                return Err(format!("{path} was moved meanwhile"));
            }
        }
        Ok(())
    }
}

impl Drop for TakeOver<'_> {
    fn drop(&mut self) {
        if self.aside.is_some() {
            let _ = self.back();
        }
    }
}

/// Fills the new file `file`, with the rights `old` if there were some.
fn write(
    file: &mut std::fs::File,
    bytes: &[u8],
    program: bool,
    old: Option<std::fs::Permissions>,
) -> std::io::Result<()> {
    #[cfg(test)]
    seam::reach("writing");
    file.write_all(bytes)?;
    let own = file.metadata()?.permissions();
    file.set_permissions(rights(old.unwrap_or(own), program))
}

/// An error unless the place of `change` is as it was when the copies were made.
fn check(sums: &Sums, root: &Folder, change: &Change) -> Result<(), String> {
    let path = &change.path;
    let place = root.above(path).map_err(said(path))?;
    let is = match &place {
        Some((folder, name)) => sums
            .what(folder, name)
            .map_err(|e| format!("{path}: {e}"))?,
        None => None,
    };
    if is != change.was {
        return Err(moved_on(path));
    }
    if let (Some((folder, name)), Some(What::File { .. })) = (&place, &is)
        && folder
            .file(name)
            .and_then(|file| has_second_name(&file))
            .map_err(said(path))?
    {
        return Err(format!("{path} has a second name (a hard link)"));
    }
    Ok(())
}

/// Lets a test act between two steps of a taking over.
#[cfg(test)]
pub mod seam {
    use std::cell::RefCell;

    type Act = Box<dyn FnMut(&str)>;
    thread_local! {
        static ACT: RefCell<Option<Act>> = const { RefCell::new(None) };
    }

    pub fn set(act: impl FnMut(&str) + 'static) {
        ACT.set(Some(Box::new(act)));
    }

    pub fn clear() {
        ACT.set(None);
    }

    pub fn reach(point: &str) {
        // Taken out while it runs: what it does may come by here again.
        if let Some(mut act) = ACT.take() {
            act(point);
            ACT.set(Some(act));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read};
    use std::process::{Command, Stdio};

    #[test]
    fn possible_refuses_worktree_whose_filesystem_rejects_noreplace_rename() {
        let dir = std::env::temp_dir().join(format!("ragon-possible-rename-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).expect("folder");
        let root = Folder::open(&dir).expect("root");
        possible(&root, false).expect("a file system that can rename");
        crate::folder::refused::RENAME.set(true);
        let answer = possible(&root, false);
        crate::folder::refused::RENAME.set(false);
        assert!(answer.is_err(), "the refused rename went unnoticed");
        assert_eq!(std::fs::read_dir(&dir).expect("list").count(), 0);
        drop(root);
        std::fs::remove_dir(&dir).expect("remove");
    }

    #[test]
    fn interrupted_publication() {
        const POINT: &str = "RAGON_TEST_PUBLICATION_POINT";
        const READY: &str = "publication paused";
        const BYTES: &[u8] = b"the complete accepted contents\n";
        let target = "out/accepted";

        if let Ok(point) = std::env::var(POINT) {
            seam::set(move |at| {
                if at == point {
                    println!("{READY}");
                    std::io::stdout().flush().unwrap();
                    let _ = std::io::stdin().read_exact(&mut [0]);
                    panic!("the parent should terminate the writer");
                }
            });
            let path = std::env::current_dir().unwrap();
            let root = Folder::open(&path).unwrap();
            let change = Change {
                path: target.into(),
                code: '?',
                ignored: false,
                was: None,
                now: Some(Now::File {
                    bytes: BYTES.into(),
                    program: false,
                }),
            };
            TakeOver::of(&Sums::default(), &path, &root, &[change])
                .unwrap()
                .keep()
                .unwrap();
            panic!("publication never reached the requested point");
        }

        for point in ["writing", "put"] {
            let path = std::env::temp_dir().join(format!(
                "ragon-publish-{point}-{:016x}",
                RandomState::new().hash_one(0)
            ));
            std::fs::create_dir(&path).unwrap();
            std::fs::create_dir(path.join("out")).unwrap();
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "takeover::tests::interrupted_publication",
                    "--nocapture",
                ])
                .env(POINT, point)
                .current_dir(&path)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let output = BufReader::new(child.stdout.take().unwrap());
            let reached = output.lines().any(|line| line.unwrap().ends_with(READY));
            if reached {
                child.kill().unwrap();
            }
            let status = child.wait().unwrap();
            let contents = std::fs::read(path.join(target));
            let entries = std::fs::read_dir(path.join("out")).unwrap().count();
            std::fs::remove_dir_all(path).unwrap();

            assert!(reached, "child exited before {point}: {status}");
            assert!(!status.success());
            if point == "writing" {
                assert_eq!(
                    contents.unwrap_err().kind(),
                    std::io::ErrorKind::NotFound,
                    "before the file was filled"
                );
                assert_eq!(entries, 0, "unfinished staging file survived the writer");
            } else {
                assert_eq!(contents.unwrap(), BYTES, "after publication");
                assert_eq!(entries, 1, "only the accepted file should remain");
            }
        }
    }
}
