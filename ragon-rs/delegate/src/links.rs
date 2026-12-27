//! The other names the links of a worktree give its files.
//!
//! A link shows what it leads to under its own name: with `auth.md -> notes/a.md`, a change to
//! `notes/a.md` changes what `auth.md` says. [`Links`] is read before a task runs, and every path is
//! then asked under each of its names.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use crate::exec::Tracked;
use crate::folder::{Id, id_of};
use crate::paths::{as_disk, join, listed};

/// Links followed for one link at most, as the systems do.
const MAX_FOLLOWED: usize = 40;
/// Names of one path at most; with more, its names are unknown.
const MAX_NAMES: usize = 10_000;

/// One link of the worktree.
#[derive(Debug, Clone)]
struct Link {
    name: String,
    /// The other links passed on the way, as [`as_disk`] writes them.
    through: Vec<String>,
    /// Where it leads, as [`as_disk`] writes it; `None` outside the worktree. The root is the empty name.
    to: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Links {
    names: Vec<String>,
    /// Which links lead to a path (`true`) or pass it on their way.
    at: BTreeMap<String, Vec<(usize, bool)>>,
}

impl Links {
    /// Every link in `root` (canonical), whether git tracks it, ignores it or was told to look
    /// away. An error when one of them, or where it leads, cannot be known.
    pub fn of(root: &Path, tracked: &[Tracked]) -> Result<Self, String> {
        let own: BTreeSet<&str> = tracked
            .iter()
            .filter(|t| t.is_link())
            .map(|t| t.path.as_str())
            .collect();
        let mut names = links_in(root)?;
        // Where the system has no links, git keeps one as a file that holds the target.
        for name in &own {
            let kind = std::fs::symlink_metadata(root.join(name));
            if kind.is_ok_and(|kind| kind.is_file()) {
                names.push(name.to_string());
            }
        }
        let id = id_of(root).map_err(|e| unknown(root, &e))?;
        let mut way = Way {
            root,
            id,
            own,
            seen: HashMap::new(),
            lists: HashMap::new(),
        };
        let all = names.iter().map(|name| way.follow(name));
        Ok(Self::from(all.collect::<Result<Vec<_>, _>>()?))
    }

    fn from(all: Vec<Link>) -> Self {
        let mut links = Self::default();
        for (i, link) in all.into_iter().enumerate() {
            for (step, is_end) in link
                .through
                .into_iter()
                .map(|step| (step, false))
                .chain(link.to.map(|to| (to, true)))
            {
                links.at.entry(step).or_default().push((i, is_end));
            }
            links.names.push(link.name);
        }
        links
    }

    /// The names under which the links show a change to `path` (from [`as_disk`]), each with its link.
    fn shown(&self, path: &str) -> Vec<(usize, String)> {
        let mut found = Vec::new();
        // The path is where a link leads, or lies below it.
        let ends = path.match_indices('/').map(|(i, _)| i);
        for end in [0].into_iter().chain(ends).chain([path.len()]) {
            let here = self.at.get(&path[..end]).into_iter().flatten();
            for (i, _) in here.filter(|(_, is_end)| *is_end) {
                let name = &self.names[*i];
                found.push(match path[end..].trim_start_matches('/') {
                    "" => (*i, name.clone()),
                    rest => (*i, join(name, rest)),
                });
            }
        }
        // The path is on the way: a link passed, or a folder above.
        let below = format!("{path}/");
        let on = self.at.get(path).into_iter();
        let above = self
            .at
            .range(below.clone()..)
            .take_while(|(step, _)| !path.is_empty() && step.starts_with(&below))
            .map(|(_, links)| links);
        for (i, _) in on.chain(above).flatten() {
            found.push((*i, self.names[*i].clone()));
        }
        found
    }

    /// Every name `path` goes by, its own first. An error when they cannot all be known.
    pub fn names(&self, path: &str) -> Result<Vec<String>, String> {
        let mut known: HashSet<String> = [path.to_string()].into();
        let mut all: Vec<(String, Vec<usize>)> = vec![(path.to_string(), vec![])];
        let mut next = 0;
        while let Some((name, used)) = all.get(next).cloned() {
            next += 1;
            for (i, other) in self.shown(&as_disk(&name)) {
                // A link to a folder above itself would give names without end.
                if used.contains(&i) || !known.insert(other.clone()) {
                    continue;
                }
                if all.len() >= MAX_NAMES {
                    return Err(format!("{path} has too many names through links"));
                }
                let used = used.iter().copied().chain([i]).collect();
                all.push((other, used));
            }
        }
        Ok(all.into_iter().map(|(name, _)| name).collect())
    }
}

fn unknown(path: &Path, why: &dyn std::fmt::Display) -> String {
    format!(
        "what the links of the worktree show is unknown: {}: {why}",
        path.display()
    )
}

/// The names of the links below `root`; no link is followed.
fn links_in(root: &Path) -> Result<Vec<String>, String> {
    let mut found = Vec::new();
    // A folder whose name is no text has no name here, and then no link in it has one.
    let mut folders = vec![(root.to_path_buf(), Some(String::new()))];
    while let Some((folder, name)) = folders.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            // Gone meanwhile.
            Err(e) if e.kind() == ErrorKind::NotFound && folder != root => continue,
            Err(e) => return Err(unknown(&folder, &e)),
        };
        for entry in entries {
            let entry = entry.map_err(|e| unknown(&folder, &e))?;
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(unknown(&entry.path(), &e)),
            };
            if !kind.is_symlink() && !kind.is_dir() {
                continue;
            }
            let own = entry.file_name().into_string().ok();
            let name = name.as_ref().zip(own).map(|(name, own)| join(name, &own));
            if kind.is_dir() {
                folders.push((entry.path(), name));
            } else {
                found.push(name.ok_or_else(|| unknown(&entry.path(), &"its name is no text"))?);
            }
        }
    }
    found.sort();
    Ok(found)
}

/// What one name of a folder is.
#[derive(Clone)]
struct Step {
    /// As its folder lists it.
    name: OsString,
    /// Of a link: its target.
    target: Option<PathBuf>,
}

/// Follows links one name at a time, inside the worktree and outside of it: a way out may lead back.
struct Way<'a> {
    root: &'a Path,
    id: Id,
    /// The links git tracks.
    own: BTreeSet<&'a str>,
    seen: HashMap<PathBuf, Step>,
    lists: HashMap<PathBuf, HashSet<OsString>>,
}

impl Way<'_> {
    /// `path` relative to the root, joined by `/`; `None` outside.
    fn inner(&self, path: &Path) -> Result<Option<String>, String> {
        let Ok(rel) = path.strip_prefix(self.root) else {
            return Ok(None);
        };
        let mut name = String::new();
        for part in rel {
            let part = part.to_str().ok_or_else(|| unknown(path, &"no text"))?;
            name = join(&name, part);
        }
        Ok(Some(name))
    }

    fn step(&mut self, folder: &Path, part: &OsStr) -> Result<Step, String> {
        let full = folder.join(part);
        if let Some(step) = self.seen.get(&full) {
            return Ok(step.clone());
        }
        let missing =
            |e: &std::io::Error| matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory);
        let mut step = Step {
            name: part.to_os_string(),
            target: None,
        };
        match std::fs::symlink_metadata(&full) {
            Err(e) if missing(&e) => {}
            Err(e) => return Err(unknown(&full, &e)),
            Ok(kind) => {
                if cfg!(any(windows, target_os = "macos")) {
                    step.name = self.listed(folder, part)?;
                }
                if kind.is_symlink() {
                    let target = std::fs::read_link(&full).map_err(|e| unknown(&full, &e))?;
                    step.target = Some(target);
                } else if kind.is_file()
                    && let Some(name) = self.inner(&full)?
                    && self.own.contains(name.as_str())
                {
                    let text = std::fs::read_to_string(&full).map_err(|e| unknown(&full, &e))?;
                    step.target = Some(PathBuf::from(text));
                }
            }
        }
        self.seen.insert(full, step.clone());
        Ok(step)
    }

    /// The name `folder` lists for its entry `part`, which may be written in another case.
    fn listed(&mut self, folder: &Path, part: &OsStr) -> Result<OsString, String> {
        if !self.lists.contains_key(folder) {
            let entries = std::fs::read_dir(folder).map_err(|e| unknown(folder, &e))?;
            let names = entries.map(|entry| entry.map(|entry| entry.file_name()));
            let names = names.collect::<Result<_, _>>();
            let names = names.map_err(|e| unknown(folder, &e))?;
            self.lists.insert(folder.to_path_buf(), names);
        }
        if self.lists[folder].contains(part) {
            return Ok(part.to_os_string());
        }
        let name = listed(folder, part).ok_or_else(|| unknown(&folder.join(part), &"no name"))?;
        Ok(name.into())
    }

    /// Takes the way of a link in `at` with the target `to`: where it starts, and what is left to go.
    fn enter(at: &mut PathBuf, left: &mut Vec<OsString>, to: &Path) -> Result<(), String> {
        let mut parts = to.components().peekable();
        let mut start = PathBuf::new();
        while let Some(part @ (Component::Prefix(_) | Component::RootDir)) = parts.peek() {
            start.push(part);
            parts.next();
        }
        if to.has_root() {
            if !to.is_absolute() {
                // Windows: the drive is that of the link.
                start = at.ancestors().last().unwrap_or(at).to_path_buf();
            }
            *at = start.canonicalize().map_err(|e| unknown(to, &e))?;
        } else if start != Path::new("") {
            return Err(unknown(to, &"a folder of a drive without its path"));
        }
        let rest: Vec<OsString> = parts.map(|part| part.as_os_str().to_os_string()).collect();
        left.extend(rest.into_iter().rev());
        Ok(())
    }

    fn follow(&mut self, name: &str) -> Result<Link, String> {
        let mut link = Link {
            name: name.to_string(),
            through: vec![],
            to: None,
        };
        let mut at = self.root.to_path_buf();
        let mut left: Vec<OsString> = name.rsplit('/').map(OsString::from).collect();
        let mut followed = 0;
        while let Some(part) = left.pop() {
            if part == "." {
                continue;
            }
            if part == ".." {
                at.pop();
                continue;
            }
            let step = self.step(&at, &part)?;
            let here = at.join(step.name);
            let Some(target) = step.target else {
                at = here;
                // The worktree may go by another path (a mount, a share).
                if !at.starts_with(self.root)
                    && at.is_dir()
                    && id_of(&at).map_err(|e| unknown(&at, &e))? == self.id
                {
                    at = self.root.to_path_buf();
                }
                continue;
            };
            followed += 1;
            if followed > MAX_FOLLOWED {
                // It leads nowhere for the system either.
                return Ok(link);
            }
            if followed > 1
                && let Some(name) = self.inner(&here)?
            {
                link.through.push(as_disk(&name));
            }
            Self::enter(&mut at, &mut left, &target)?;
        }
        link.to = self.inner(&at)?.map(|to| as_disk(&to));
        Ok(link)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links(all: &[(&str, &[&str], Option<&str>)]) -> Links {
        let of = |(name, through, to): &(&str, &[&str], Option<&str>)| Link {
            name: name.to_string(),
            through: through.iter().map(|t| t.to_string()).collect(),
            to: to.map(String::from),
        };
        Links::from(all.iter().map(of).collect())
    }

    #[test]
    fn a_path_goes_by_the_name_of_every_link_that_shows_it() {
        let l = links(&[
            ("auth", &[], Some("lib")),
            ("top/x", &["way"], Some("lib/deep/a")),
            ("all", &[], Some("top")),
            ("self", &[], Some("")),
            ("away", &[], None),
        ]);
        let of = |path: &str| {
            let mut names = l.names(path).unwrap();
            names.retain(|n| !n.contains("self"));
            names.sort();
            names
        };
        assert_eq!(of("other"), ["other"]);
        assert_eq!(of("lib/b"), ["auth/b", "lib/b"]);
        assert_eq!(
            of("lib/deep/a"),
            ["all/x", "auth/deep/a", "lib/deep/a", "top/x"]
        );
        assert_eq!(of("way"), ["all/x", "top/x", "way"]);
        assert_eq!(of("lib"), ["all/x", "auth", "lib", "top/x"]);
        assert!(
            l.names("other")
                .unwrap()
                .contains(&"self/other".to_string())
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_followed_through_the_others() {
        let dir = crate::tools::tests::scratch_worktree("links")
            .canonicalize()
            .unwrap();
        std::fs::create_dir_all(dir.join("lib/deep")).unwrap();
        let made = [
            ("one", "crate/../two"),
            ("two", "lib/deep"),
            ("out", "../x"),
            ("loop", "loop"),
            ("new", "lib/none/yet"),
        ];
        for (name, to) in made {
            std::os::unix::fs::symlink(to, dir.join(name)).unwrap();
        }
        // Out of the worktree and back into it, by its path and by a link that stands outside.
        let beside = dir.with_extension("beside");
        let _ = std::fs::remove_file(&beside);
        std::os::unix::fs::symlink(dir.join("lib"), &beside).unwrap();
        let name = |path: &Path| path.file_name().unwrap().to_str().unwrap().to_string();
        let more = [
            ("full", dir.join("lib")),
            ("back", format!("../{}/lib/new", name(&dir)).into()),
            ("round", format!("../{}/deep", name(&beside)).into()),
        ];
        for (name, to) in more {
            std::os::unix::fs::symlink(to, dir.join(name)).unwrap();
        }
        let id = id_of(&dir).unwrap();
        let mut way = Way {
            root: &dir,
            id,
            own: BTreeSet::new(),
            seen: HashMap::new(),
            lists: HashMap::new(),
        };
        let mut of = |name: &str| way.follow(name).unwrap();
        for (name, to) in [
            ("one", Some("lib/deep")),
            ("two", Some("lib/deep")),
            ("out", None),
            ("loop", None),
            ("new", Some("lib/none/yet")),
            ("full", Some("lib")),
            ("back", Some("lib/new")),
            ("round", Some("lib/deep")),
        ] {
            assert_eq!(of(name).to.as_deref(), to, "{name}");
        }
        assert_eq!(of("one").through, ["two"]);
        assert_eq!(Links::of(&dir, &[]).unwrap().names.len(), 8);
        let _ = std::fs::remove_file(&beside);
    }
}
