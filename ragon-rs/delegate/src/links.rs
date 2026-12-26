//! The other names the links of a worktree give its files.
//!
//! A link shows what it leads to under its own name: with `auth.md -> notes/a.md`, a change to
//! `notes/a.md` changes what `auth.md` says. [`Links`] is read before a task runs, and every path is
//! then asked under each of its names.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::exec::Tracked;
use crate::paths::{as_disk, inside, listed, separators};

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
pub struct Links(Vec<Link>);

/// The target of the link at `path`. Where the system has no links, git keeps one as a file that
/// holds the target.
fn target(path: &Path, tracked_link: bool) -> Option<String> {
    let kind = std::fs::symlink_metadata(path).ok()?;
    if kind.is_symlink() {
        return Some(
            std::fs::read_link(path)
                .ok()?
                .to_string_lossy()
                .into_owned(),
        );
    }
    (tracked_link && kind.is_file())
        .then(|| std::fs::read_to_string(path).ok())
        .flatten()
}

impl Links {
    /// The links git tracks in `root`, and those among `more`.
    pub fn of(root: &Path, tracked: &[Tracked], more: &[String]) -> Self {
        let own: BTreeSet<&str> = tracked
            .iter()
            .filter(|t| t.is_link())
            .map(|t| t.path.as_str())
            .collect();
        let read = |name: &str| target(&root.join(name), own.contains(name));
        let names = own.iter().copied().chain(more.iter().map(String::as_str));
        Self(
            names
                .filter_map(|name| Some(follow(root, name, &read(name)?, &read)))
                .collect(),
        )
    }

    /// Every name `path` goes by, its own first. An error when they cannot all be known.
    pub fn names(&self, path: &str) -> Result<Vec<String>, String> {
        let mut all: Vec<(String, Vec<usize>)> = vec![(path.to_string(), vec![])];
        let mut next = 0;
        while let Some((name, used)) = all.get(next).cloned() {
            next += 1;
            let changed = as_disk(&name);
            for (i, link) in self.0.iter().enumerate() {
                // A link to a folder above itself would give names without end.
                if used.contains(&i) {
                    continue;
                }
                let Some(other) = link.shows(&changed) else {
                    continue;
                };
                if all.iter().any(|(known, _)| *known == other) {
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

impl Link {
    /// The name under which this link shows a change to `path` (from [`as_disk`]), if it does.
    fn shows(&self, path: &str) -> Option<String> {
        if let Some(to) = &self.to {
            if to.is_empty() {
                return Some(format!("{}/{path}", self.name));
            }
            if inside(path, to) {
                return Some(format!("{}{}", self.name, &path[to.len()..]));
            }
        }
        // The path is on the way: a link passed, or a folder above.
        let mut way = self.through.iter().chain(&self.to);
        way.any(|step| inside(step, path))
            .then(|| self.name.clone())
    }
}

/// Follows the link `name` with the target `text`, one part at a time.
fn follow(root: &Path, name: &str, text: &str, read: &dyn Fn(&str) -> Option<String>) -> Link {
    let mut link = Link {
        name: name.to_string(),
        through: vec![],
        to: None,
    };
    let mut at: Vec<String> = name.split('/').map(String::from).collect();
    at.pop();
    let mut left: Vec<String> = Vec::new();
    let enter = |text: &str, at: &mut Vec<String>, left: &mut Vec<String>| {
        let mut text = text.to_string();
        if Path::new(&text).is_absolute() {
            let is_root = |above: &&Path| above.canonicalize().is_ok_and(|real| real == root);
            let above = Path::new(&text).ancestors().filter(is_root).last();
            let inner = above.and_then(|above| Path::new(&text).strip_prefix(above).ok());
            let Some(inner) = inner.and_then(Path::to_str).map(String::from) else {
                return false;
            };
            text = inner;
            at.clear();
        }
        let parts = text
            .split(separators())
            .filter(|p| !p.is_empty() && *p != ".");
        left.extend(parts.rev().map(String::from));
        true
    };
    if !enter(text, &mut at, &mut left) {
        return link;
    }
    while let Some(part) = left.pop() {
        if part == ".." {
            if at.pop().is_none() {
                return link;
            }
            continue;
        }
        let folder = at
            .iter()
            .fold(PathBuf::from(root), |dir, part| dir.join(part));
        at.push(listed(&folder, part.as_ref()).unwrap_or(part));
        let here = at.join("/");
        if let Some(text) = read(&here) {
            if link.through.len() >= MAX_FOLLOWED {
                return link;
            }
            link.through.push(as_disk(&here));
            at.pop();
            if !enter(&text, &mut at, &mut left) {
                return link;
            }
        }
    }
    link.to = Some(as_disk(&at.join("/")));
    link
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
        Links(all.iter().map(of).collect())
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
        std::os::unix::fs::symlink(dir.join("lib"), dir.join("full")).unwrap();
        let more: Vec<String> = made
            .iter()
            .map(|(n, _)| n.to_string())
            .chain(["full".into()])
            .collect();
        let l = Links::of(&dir, &[], &more);
        let to: Vec<Option<&str>> = l.0.iter().map(|l| l.to.as_deref()).collect();
        assert_eq!(
            to,
            [
                Some("lib/deep"),
                Some("lib/deep"),
                None,
                None,
                Some("lib/none/yet"),
                Some("lib")
            ]
        );
        assert_eq!(l.0[0].through, ["two"]);
    }
}
