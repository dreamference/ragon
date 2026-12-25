//! One form for every path a `task` or a `run_test` is given.
//!
//! One file has many spellings: `a/./b`, `a//b`, a link, and on Windows and macOS another case;
//! on Windows also `a\b` and a short name. [`place`] reads a path by its components and by where
//! it leads on disk, and every check of the crate compares what it returns, never the caller's
//! text. A path that has no such form is refused.

use std::ffi::OsStr;
use std::fs::Metadata;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use crate::lookup::check_relative;

/// A path inside a worktree. Its names are relative to the root and joined by `/`, as git's are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// Where it leads, links followed; then, where they differ, its own name in its real folder
    /// (git names a link so) and its components as given. A check asks all of them.
    names: Vec<String>,
    /// The components as given, for a message.
    given: String,
    /// Given with a separator at the end: the folder and all it holds.
    folder: bool,
}

impl Place {
    /// Where it leads; empty for the root itself.
    pub fn path(&self) -> &str {
        &self.names[0]
    }

    /// Every name it goes by, [`Place::path`] first.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn is_folder(&self) -> bool {
        self.folder
    }

    /// The path as given, by its components; a folder ends in `/`.
    pub fn given(&self) -> String {
        format!("{}{}", self.given, if self.folder { "/" } else { "" })
    }

    /// True when `path`, as git reports it, is this file or lies in this folder.
    pub fn covers(&self, path: &str) -> bool {
        self.names.iter().any(|name| {
            if self.folder {
                inside(path, name) && path != name
            } else {
                path == name
            }
        })
    }

    /// True when this is `other` or lies in it.
    pub fn is_in(&self, other: &[String]) -> bool {
        self.names
            .iter()
            .any(|name| other.iter().any(|o| inside(&fold(name), &fold(o))))
    }
}

/// `path` is `folder` or lies in it.
fn inside(path: &str, folder: &str) -> bool {
    !folder.is_empty()
        && path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// A name that is not on disk has no case of its own where the file system ignores it.
fn fold(name: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) {
        name.to_lowercase()
    } else {
        name.to_string()
    }
}

/// The place `rel` names in `root`. A part that does not exist yet keeps the name it was given.
/// Refused: a path that leaves `root`, by its text or through a link; one that leads into `.git`;
/// a link that leads nowhere; and a name Windows would read as another one.
pub fn place(root: &Path, rel: &str, what: &str) -> Result<Place, String> {
    let root = &root
        .canonicalize()
        .map_err(|e| format!("{} is not readable: {e}", root.display()))?;
    let parts = components(rel, what)?;
    let refused = |why: String| format!("{what} {rel} {why}");
    let mut names = vec![resolve(root, &parts).map_err(refused)?];
    if let Some((last, above)) = parts.split_last() {
        let folder = resolve(root, above).map_err(refused)?;
        let last = listed(&at(root, &folder), OsStr::new(last)).unwrap_or(last.to_string());
        names.push(join(&folder, &last));
    }
    let given = parts.join("/");
    names.push(given.clone());
    if names.iter().any(|name| name.split('/').any(is_git)) {
        return Err(refused("leads into `.git`, which is never changed".into()));
    }
    let mut distinct: Vec<String> = Vec::new();
    for name in names {
        if !distinct.contains(&name) {
            distinct.push(name);
        }
    }
    Ok(Place {
        names: distinct,
        given,
        folder: rel.ends_with(separators()),
    })
}

/// The names of the file at `path` (absolute) in `root`: where it leads and its own. Empty when
/// it does not exist or lies elsewhere. `..` is read both ways, by the text and through links.
pub fn existing(root: &Path, path: &Path) -> Vec<String> {
    let Ok(root) = &root.canonicalize() else {
        return vec![];
    };
    let mut by_text = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                by_text.pop();
            }
            part => by_text.push(part),
        }
    }
    let mut names = Vec::new();
    for path in [path, by_text.as_path()] {
        let Ok(real) = path.canonicalize() else {
            continue;
        };
        names.extend(on_disk(root, &real));
        if let (Some(folder), Some(name)) = (path.parent(), path.file_name())
            && let Ok(folder) = folder.canonicalize()
        {
            names.extend(on_disk(root, &folder.join(name)));
        }
    }
    names
}

/// `path` (from [`Place::path`]) under `root`.
pub fn at(root: &Path, path: &str) -> PathBuf {
    path.split('/')
        .filter(|part| !part.is_empty())
        .fold(root.to_path_buf(), |dir, part| dir.join(part))
}

fn separators() -> &'static [char] {
    if cfg!(windows) { &['/', '\\'] } else { &['/'] }
}

/// The components of a relative path, `.` and doubled separators dropped.
fn components<'a>(rel: &'a str, what: &str) -> Result<Vec<&'a str>, String> {
    check_relative(rel, what)?;
    if rel.starts_with(separators()) {
        return Err(format!("{what} must be relative and inside the repository"));
    }
    let parts: Vec<&str> = rel
        .split(separators())
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    match parts
        .iter()
        .find(|part| cfg!(windows) && !plain_on_windows(part))
    {
        Some(part) => Err(format!(
            "{what} {rel}: Windows does not keep the name {part:?}"
        )),
        None => Ok(parts),
    }
}

/// True for a name Windows stores as it is written: no trailing dot or space (dropped), no `:`
/// (a stream or a drive) or other reserved character, not a device.
fn plain_on_windows(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            n.chars().count() == 1 && n.chars().all(|c| matches!(c, '0'..='9' | '¹' | '²' | '³'))
        })
    };
    !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|c| c.is_control() || r#"<>:"|?*"#.contains(c))
        && !matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        && !numbered("COM")
        && !numbered("LPT")
}

/// The shape of a Windows short name: `PROGRA~1`, `GIT~1.TXT`.
fn short_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("");
    stem.rsplit_once('~')
        .is_some_and(|(_, n)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// `.git` as git reads it: in any case, and without the characters HFS+ ignores.
fn is_git(name: &str) -> bool {
    let ignored = |c: &char| matches!(c, '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}');
    let name: String = name.chars().filter(|c| !ignored(c)).collect();
    name.eq_ignore_ascii_case(".git")
}

fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_string()
    } else {
        format!("{folder}/{name}")
    }
}

/// Where `parts` lead from `root`, relative to it: links followed as far as the path exists.
fn resolve(root: &Path, parts: &[&str]) -> Result<String, String> {
    let mut dir = root.to_path_buf();
    for (i, part) in parts.iter().enumerate() {
        let next = dir.join(part);
        match std::fs::symlink_metadata(&next) {
            Ok(_) => {
                dir = next
                    .canonicalize()
                    .map_err(|e| format!("cannot be followed: {e}"))?
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let new = &parts[i..];
                if cfg!(windows) && new.iter().any(|part| short_name(part)) {
                    return Err("holds a short name of nothing on disk".into());
                }
                return Ok(join(&on_disk(root, &dir)?, &new.join("/")));
            }
            Err(e) => return Err(format!("is not readable: {e}")),
        }
        if !dir.starts_with(root) {
            return Err("leaves the worktree through a link".into());
        }
    }
    on_disk(root, &dir)
}

/// The path of an existing `real` relative to `root`, each name as its folder lists it.
fn on_disk(root: &Path, real: &Path) -> Result<String, String> {
    let rel = real
        .strip_prefix(root)
        .map_err(|_| "leaves the worktree".to_string())?;
    let mut dir = root.to_path_buf();
    let mut out = String::new();
    for part in rel.components() {
        let name = listed(&dir, part.as_os_str())
            .ok_or_else(|| format!("has no readable name in {}", dir.display()))?;
        out = join(&out, &name);
        dir.push(&name);
    }
    Ok(out)
}

/// The name the folder `dir` lists for its entry `name`: another case or Unicode form of it finds
/// the same entry on some file systems.
fn listed(dir: &Path, name: &OsStr) -> Option<String> {
    let own = std::fs::symlink_metadata(dir.join(name)).ok()?;
    let given = name.to_str()?;
    let mut same: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let Ok(found) = entry.file_name().into_string() else {
            continue;
        };
        if found == given {
            return Some(found);
        }
        if entry
            .metadata()
            .is_ok_and(|m| same_entry(&m, &own, &found, given))
        {
            same.push(found);
        }
    }
    // Hard links share an entry's number; the one that differs by case alone is meant.
    let by_case = same
        .iter()
        .position(|n| n.to_lowercase() == given.to_lowercase());
    (!same.is_empty()).then(|| same.swap_remove(by_case.unwrap_or(0)))
}

#[cfg(unix)]
fn same_entry(a: &Metadata, b: &Metadata, _: &str, _: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

#[cfg(not(unix))]
fn same_entry(_: &Metadata, _: &Metadata, a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::{link_folder, scratch_worktree};

    #[test]
    fn a_place_is_named_by_its_components_and_by_where_it_leads() {
        let dir = scratch_worktree("place");
        let of = |rel: &str| place(&dir, rel, "path").unwrap();
        for rel in ["f.txt", "./f.txt", ".//f.txt", "././f.txt"] {
            assert_eq!(of(rel).names(), ["f.txt"], "{rel}");
        }
        assert_eq!(of(".").path(), "");
        assert_eq!(of("crate/new/x.rs").names(), ["crate/new/x.rs"]);
        assert_eq!(of("./crate//").given(), "crate/");
        link_folder(&dir.join("crate"), &dir.join("way"));
        assert_eq!(of("way/x.rs").names(), ["crate/x.rs", "way/x.rs"]);
        assert_eq!(of("way").names(), ["crate", "way"]);
        assert!(of("crate/").covers("crate/a/b.rs") && !of("crate/").covers("crates/b.rs"));
        assert!(!of("crate").covers("crate/a.rs"), "a file, not a folder");
        assert!(place(&dir, "/x", "path").is_err() && place(&dir, "crate/../x", "path").is_err());
    }

    #[test]
    fn the_names_windows_and_git_read_as_another_one_are_known() {
        for name in [
            "a.", "a ", "a:b", "x::$DATA", "NUL", "nul.txt", "com1", "LPT¹.x", "a?", "a\u{1}",
        ] {
            assert!(!plain_on_windows(name), "{name}");
        }
        for name in [
            "a",
            ".github",
            "[id].tsx",
            "a b",
            "console.rs",
            "com10",
            "aux_1.py",
            "é",
        ] {
            assert!(plain_on_windows(name), "{name}");
        }
        assert!(short_name("GIT~1") && short_name("PROGRA~12.TXT"));
        assert!(!short_name("a~") && !short_name("a~b") && !short_name("a.py~1"));
        assert!(is_git(".git") && is_git(".GIT") && is_git(".g\u{200c}it"));
        assert!(!is_git(".github") && !is_git(".gitignore"));
    }
}
