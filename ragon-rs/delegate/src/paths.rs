//! One form for every path a `task` or a `run_test` is given.
//!
//! One file has many spellings: `a/./b`, `a//b`, a link, and on Windows and macOS another case;
//! on Windows also `a\b` and a short name. [`place`] reads a path by its components and by where
//! it leads on disk, and every check of the crate compares what it returns, never the caller's
//! text. A path that has no such form is refused.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use unicode_normalization::UnicodeNormalization;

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
        let path = as_kept(path);
        self.names.iter().any(|name| {
            let name = as_kept(name);
            if self.folder {
                inside(&path, &name) && path != name
            } else {
                path == name
            }
        })
    }

    /// True when this is `other` or lies in it.
    pub fn is_in(&self, other: &[String]) -> bool {
        self.names
            .iter()
            .any(|name| other.iter().any(|o| inside(&as_disk(name), &as_disk(o))))
    }
}

/// `name` as this system's file systems compare it: a name that is not on disk has no case of its
/// own where they ignore it.
pub fn as_disk(name: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) {
        fold(name)
    } else {
        name.to_string()
    }
}

/// `name` with its letters composed where the file system takes both forms for one name (macOS).
pub fn as_kept(name: &str) -> String {
    if cfg!(target_os = "macos") {
        name.nfc().collect()
    } else {
        name.to_string()
    }
}

/// `path` is `folder` or lies in it.
pub fn inside(path: &str, folder: &str) -> bool {
    !folder.is_empty()
        && path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// `name` in the one form names are compared in: without case, in every script and for the letters
/// with two small or capital forms (`\u{17f}` is an `s`, `\u{212a}` a `k`), without the characters
/// HFS+ ignores, and with a letter and its accent composed (macOS takes both forms for one name).
pub fn fold(name: &str) -> String {
    let ignored = |c: &char| matches!(c, '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}');
    name.nfd()
        .filter(|c| !ignored(c))
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
        .nfc()
        .collect()
}

/// The place `rel` names in `root`. A part that does not exist yet keeps the name it was given.
/// Refused: a path that leaves `root`, by its text or through a link; one that leads into `.git`;
/// a link that leads nowhere; and a name Windows would read as another one.
pub fn place(root: &Path, rel: &str, what: &str) -> Result<Place, String> {
    let root = &root
        .canonicalize()
        .map_err(|e| format!("{} is not readable: {e}", root.display()))?;
    let parts = components(rel, what)?;
    named(root, &parts, rel.ends_with(separators())).map_err(|why| format!("{what} {rel} {why}"))
}

/// The place `rel` names for a program started in `folder` (from [`Place::path`]) of `root`.
/// Unlike in [`place`], `rel` may hold `..`, and may be absolute. `..` is read both ways, by the
/// text and through links; refused as in `place` when either way leaves `root`.
pub fn place_from(root: &Path, folder: &str, rel: &str, what: &str) -> Result<Place, String> {
    let root = &root
        .canonicalize()
        .map_err(|e| format!("{} is not readable: {e}", root.display()))?;
    let refused = |why: String| format!("{what} {rel} {why}");
    let leaves = || refused("leaves the worktree".into());
    let (mut text, inner) = if Path::new(rel).is_absolute() {
        let is_root = |above: &&Path| above.canonicalize().is_ok_and(|real| real == *root);
        let above = Path::new(rel).ancestors().filter(is_root).last();
        let inner = above.and_then(|above| Path::new(rel).strip_prefix(above).ok());
        (vec![], inner.and_then(Path::to_str).ok_or_else(leaves)?)
    } else if rel.starts_with(separators()) {
        return Err(leaves());
    } else {
        let start = folder.split('/').filter(|part| !part.is_empty());
        (start.map(String::from).collect(), rel)
    };
    let mut led: Vec<String> = text.clone();
    for part in inner
        .split(separators())
        .filter(|p| !p.is_empty() && *p != ".")
    {
        if part == ".." {
            let real = resolve(root, &led).map_err(refused)?;
            led = real
                .split('/')
                .filter(|p| !p.is_empty())
                .map(String::from)
                .collect();
            if led.pop().is_none() || text.pop().is_none() {
                return Err(leaves());
            }
        } else if let Some(why) = unnamed(part) {
            return Err(refused(why));
        } else {
            text.push(part.to_string());
            led.push(part.to_string());
        }
    }
    let folder = rel.ends_with(separators());
    let mut out = named(root, &led, folder).map_err(refused)?;
    for name in named(root, &text, folder).map_err(refused)?.names {
        if !out.names.contains(&name) {
            out.names.push(name);
        }
    }
    Ok(out)
}

/// The place the components `parts` name in `root` (canonical).
fn named(root: &Path, parts: &[impl AsRef<str>], folder: bool) -> Result<Place, String> {
    let mut names = vec![resolve(root, parts)?];
    if let Some((last, above)) = parts.split_last() {
        let above = resolve(root, above)?;
        let (dir, last) = (at(root, &above), last.as_ref());
        let last = match std::fs::symlink_metadata(dir.join(last)) {
            Ok(_) => listed(&dir, OsStr::new(last)).ok_or("has no readable name")?,
            Err(_) => last.to_string(),
        };
        names.push(join(&above, &last));
    }
    let given = parts
        .iter()
        .map(AsRef::as_ref)
        .collect::<Vec<_>>()
        .join("/");
    names.push(given.clone());
    if names.iter().any(|name| name.split('/').any(is_git)) {
        return Err("leads into `.git`, which is never changed".into());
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
        folder,
    })
}

/// Bytes of a file of the worktree read at most.
const MAX_TEXT_BYTES: u64 = 16 * 1024 * 1024;

/// The text of the file at `path`; `None` when there is nothing of that name. What is no file (a
/// pipe, a device, a folder, a link that leads nowhere), is too large or is not text is an error.
pub fn read_text(path: &Path) -> Result<Option<String>, String> {
    if matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == ErrorKind::NotFound) {
        return Ok(None);
    }
    let file = open(path, true).map_err(|e| e.to_string())?;
    text_of(file).map(Some)
}

/// [`read_text`] for a file that tells git or a check where the worktree is: `path` itself must be
/// the file, never a link to one.
pub fn read_own(path: &Path) -> Result<Option<String>, String> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
        Ok(kind) if kind.is_symlink() => return Err("a link, not a file".into()),
        Ok(_) => {}
    }
    let file = open(path, false).map_err(|e| e.to_string())?;
    text_of(file).map(Some)
}

fn text_of(file: File) -> Result<String, String> {
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("not a file".into());
    }
    let mut text = String::new();
    file.take(MAX_TEXT_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > MAX_TEXT_BYTES {
        return Err("too large".into());
    }
    Ok(text)
}

/// Opens `path` to read and never waits for a pipe's other end. With `follow` false, a link is
/// not followed: the open fails, or what is opened is the link.
pub fn open(path: &Path, follow: bool) -> std::io::Result<File> {
    let mut how = File::options();
    how.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        how.custom_flags(libc::O_NONBLOCK | if follow { 0 } else { libc::O_NOFOLLOW });
    }
    #[cfg(windows)]
    if !follow {
        use std::os::windows::fs::OpenOptionsExt;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        how.custom_flags(OPEN_REPARSE_POINT);
    }
    how.open(path)
}

/// Why the file git names `path` cannot be judged by its name: it is no file and no link, it has a
/// second name (a hard link), so that a change to it changes another file too, or it cannot be
/// looked at. `None` too when nothing is there.
pub fn no_plain_file(root: &Path, path: &str) -> Option<String> {
    let full = root.join(path);
    let kind = match std::fs::symlink_metadata(&full) {
        Ok(kind) => kind,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return None;
        }
        Err(e) => return Some(format!("{path} cannot be looked at: {e}")),
    };
    if kind.is_symlink() || kind.is_dir() {
        return None;
    }
    if !kind.is_file() {
        return Some(format!("{path} is not an ordinary file"));
    }
    match second_name(&full, &kind) {
        Ok(false) => None,
        Ok(true) => Some(format!(
            "{path} has a second name (a hard link), so a change to it changes another file too"
        )),
        Err(e) => Some(format!("{path} cannot be looked at: {e}")),
    }
}

/// True when the file at `path` has another name (a hard link).
#[cfg(unix)]
pub fn second_name(_path: &Path, kind: &std::fs::Metadata) -> std::io::Result<bool> {
    Ok(std::os::unix::fs::MetadataExt::nlink(kind) > 1)
}

/// True when the file at `path` has another name (a hard link).
#[cfg(windows)]
pub fn second_name(path: &Path, _kind: &std::fs::Metadata) -> std::io::Result<bool> {
    use std::os::windows::fs::OpenOptionsExt;
    const READ_ATTRIBUTES: u32 = 0x80;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let file = File::options()
        .access_mode(READ_ATTRIBUTES)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)?;
    has_second_name(&file)
}

/// [`second_name`] of a file that is open.
#[cfg(unix)]
pub fn has_second_name(file: &File) -> std::io::Result<bool> {
    second_name(Path::new(""), &file.metadata()?)
}

/// [`second_name`] of a file that is open.
#[cfg(windows)]
pub fn has_second_name(file: &File) -> std::io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    // SAFETY: a plain structure the system fills.
    let mut found: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is open.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle() as isize, &mut found) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(found.nNumberOfLinks != 1)
}

/// `path` (from [`Place::path`]) under `root`.
pub fn at(root: &Path, path: &str) -> PathBuf {
    path.split('/')
        .filter(|part| !part.is_empty())
        .fold(root.to_path_buf(), |dir, part| dir.join(part))
}

pub fn separators() -> &'static [char] {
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
    match parts.iter().find_map(|part| unnamed(part)) {
        Some(why) => Err(format!("{what} {rel} {why}")),
        None => Ok(parts),
    }
}

/// Why this system keeps no file by the name `part`, if so.
fn unnamed(part: &str) -> Option<String> {
    (cfg!(windows) && !plain_on_windows(part))
        .then(|| format!("holds {part:?}, a name Windows does not keep"))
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

/// `.git` as git reads it.
pub fn is_git(name: &str) -> bool {
    fold(name) == ".git"
}

pub fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_string()
    } else {
        format!("{folder}/{name}")
    }
}

/// Where `parts` lead from `root`, relative to it: links followed as far as the path exists.
fn resolve(root: &Path, parts: &[impl AsRef<str>]) -> Result<String, String> {
    let parts: Vec<&str> = parts.iter().map(AsRef::as_ref).collect();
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
pub fn listed(dir: &Path, name: &OsStr) -> Option<String> {
    std::fs::symlink_metadata(dir.join(name)).ok()?;
    let given = name.to_str()?;
    let entries = std::fs::read_dir(dir).ok()?.flatten();
    let mut names = entries.filter_map(|entry| entry.file_name().into_string().ok());
    if names.any(|name| name == given) {
        return Some(given.to_string());
    }
    listed_otherwise(dir, given)
}

/// [`listed`] for a name the folder does not hold as it is written.
#[cfg(unix)]
fn listed_otherwise(dir: &Path, given: &str) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let own = std::fs::symlink_metadata(dir.join(given)).ok()?;
    let mut same: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| {
            e.metadata()
                .is_ok_and(|m| (m.dev(), m.ino()) == (own.dev(), own.ino()))
        })
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    // Hard links share an entry's number; the one that differs by case alone is meant.
    let by_case = same.iter().position(|n| fold(n) == fold(given));
    (!same.is_empty()).then(|| same.swap_remove(by_case.unwrap_or(0)))
}

/// [`listed`] for a name the folder does not hold as it is written: Windows itself says which entry
/// another case or a short name finds, and follows no link for it.
#[cfg(windows)]
fn listed_otherwise(dir: &Path, given: &str) -> Option<String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    /// `WIN32_FIND_DATAW`.
    #[repr(C)]
    struct Found {
        /// Attributes, three times, the size and two reserved numbers.
        head: [u32; 11],
        name: [u16; 260],
        short: [u16; 14],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn FindFirstFileW(name: *const u16, found: *mut Found) -> *mut c_void;
        fn FindClose(find: *mut c_void) -> i32;
    }
    // `*` and `?` would look for a pattern.
    if !plain_on_windows(given) {
        return None;
    }
    let path: Vec<u16> = dir
        .join(given)
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let mut found = Found {
        head: [0; 11],
        name: [0; 260],
        short: [0; 14],
    };
    // SAFETY: `path` ends in a zero, `found` has the layout Windows fills, the handle is closed once.
    unsafe {
        let find = FindFirstFileW(path.as_ptr(), &mut found);
        if find as isize == -1 {
            return None;
        }
        FindClose(find);
    }
    let end = found.name.iter().position(|c| *c == 0)?;
    String::from_utf16(&found.name[..end]).ok()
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
    fn a_name_has_one_form_however_its_accents_are_written() {
        for (one, other) in [
            ("caf\u{e9}", "cafe\u{301}"),
            ("CAF\u{c9}", "cafe\u{301}"),
            ("\u{1ed9}", "o\u{302}\u{323}"),
            ("\u{1ed9}", "o\u{323}\u{302}"),
        ] {
            assert_eq!(fold(one), fold(other));
        }
        assert_ne!(fold("caf\u{e9}"), fold("cafe"));
        assert_ne!(fold("caf\u{e9}"), fold("caf\u{e8}"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_file_in_scope_is_known_in_both_forms_of_its_name() {
        let dir = std::env::temp_dir().join(format!("ragon-form-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let new = place(&dir, "caf\u{e9}.py", "x").unwrap();
        assert!(new.covers("caf\u{e9}.py") && new.covers("cafe\u{301}.py"));
        assert!(!new.covers("cafe.py"));
        let folder = place(&dir, "cafe\u{301}/", "x").unwrap();
        assert!(folder.covers("caf\u{e9}/a.py"));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_looked_at_is_no_ordinary_one() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ragon-locked-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("locked")).unwrap();
        std::fs::write(dir.join("locked/a"), "x").unwrap();
        assert!(no_plain_file(&dir, "locked/a").is_none());
        assert!(no_plain_file(&dir, "locked/none").is_none());
        let to = |mode| PermissionsExt::from_mode(mode);
        std::fs::set_permissions(dir.join("locked"), to(0o000)).unwrap();
        // For root nothing is locked.
        let locked = std::fs::read_dir(dir.join("locked")).is_err();
        let said = no_plain_file(&dir, "locked/a");
        std::fs::set_permissions(dir.join("locked"), to(0o700)).unwrap();
        assert!(!locked || said.is_some());
        std::fs::remove_dir_all(&dir).unwrap();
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
        assert_eq!(
            fold("Te\u{17f}t.\u{212a}EY \u{c4}\u{3c2}"),
            "test.key \u{e4}\u{3c3}"
        );
    }
}
