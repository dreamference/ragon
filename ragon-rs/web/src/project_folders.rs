//! A project's own folder (the New project dialog, owner rulings 2026-12-20): a project is made from
//! its name alone, and Ragon gives it a folder of its own on the node that serves the page,
//! `<home>/ragon-projects/<account>/<name made safe>`, where `<home>` holds `ragon`'s home
//! (`~/.ragon`) and `<account>` is the signed-in account this `ragon web` serves. The page never
//! sends or shows a path for it: it asks for a folder by the project's name, and the files the user
//! drops are written into that folder by a path relative to it.
//!
//! Every check is made here, on the node: a name that makes no folder name, a second project of the
//! same name in the account (refused, never numbered), a relative path that leaves the folder
//! (`..`, absolute, a drive, a backslash, a hidden `.git`), a symbolic link anywhere on the way, a
//! file over [`FILE_LIMIT`]. A folder of another account is never one of ours: it is not inside
//! this account's folder, and only a path whose canonical form is directly inside it is accepted.
//! The desktop app keeps the same rules for its own projects (desktop/electron/src/projectfolders.ts).

use std::io;
use std::path::Path;
use std::path::PathBuf;

/// The folder beside `ragon`'s home that holds every account's projects.
pub const PROJECTS_FOLDER: &str = "ragon-projects";
/// The largest file written into a project (the limit of a project's knowledge files in the app).
pub const FILE_LIMIT: u64 = 25 * 1024 * 1024;
/// The deepest a dropped folder's file may sit inside the project.
pub const MAX_DEPTH: usize = 32;
/// The longest folder name a project's name makes, in characters.
const MAX_NAME: usize = 64;
/// The account segment when the home serves no account (the app on its own, a node with no sign-in).
pub const NO_ACCOUNT: &str = "local";

/// Why a folder was not made or a file not written: said to the user as it is.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The name has no letter or digit to make a folder name from.
    NoName,
    /// The account already has a project of that name.
    Taken(String),
    /// The folder named is not one of this account's projects.
    NotOwn,
    /// The relative path leaves the folder or names something that cannot be written.
    BadPath(String),
    /// The file is larger than [`FILE_LIMIT`].
    TooLarge(String),
    /// The node could not do it (a full disk, a permission).
    Io(String),
}

impl Refusal {
    pub fn message(&self) -> String {
        match self {
            Refusal::NoName => "Give the project a name with at least one letter or digit.".to_string(),
            Refusal::Taken(name) => format!("You already have a project called {name}."),
            Refusal::NotOwn => "Files go into a project Ragon made for you, and that is not one.".to_string(),
            Refusal::BadPath(path) => format!("{path} cannot be added to the project."),
            Refusal::TooLarge(path) => format!("{path} is larger than {} MB.", FILE_LIMIT >> 20),
            Refusal::Io(error) => format!("The project's folder could not be written: {error}"),
        }
    }

    /// The short code the page tells refusals apart by.
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::NoName => "no-name",
            Refusal::Taken(_) => "taken",
            Refusal::NotOwn => "not-own",
            Refusal::BadPath(_) => "bad-path",
            Refusal::TooLarge(_) => "too-large",
            Refusal::Io(_) => "io",
        }
    }
}

/// Windows' reserved device names, which no folder may take (a node's home may be shared with it).
const RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2", "lpt3",
    "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Existing account directory spelling.
pub fn safe_name(name: &str) -> Option<String> {
    folder_slug(name.chars().flat_map(char::to_lowercase), |c| c.is_alphanumeric() || c == '_')
}

fn project_char(c: char) -> bool {
    static KEPT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^[\p{L}\p{N}_]$").expect("fixed Unicode category expression")
    });
    KEPT.is_match(c.encode_utf8(&mut [0; 4]))
}

fn folder_slug(lower: impl Iterator<Item = char>, kept: impl Fn(char) -> bool) -> Option<String> {
    let mut out = String::new();
    let mut gap = false;
    for c in lower {
        if kept(c) {
            if gap && !out.is_empty() {
                out.push('-');
            }
            gap = false;
            out.push(c);
        } else {
            gap = true;
        }
    }
    let out: String = out.chars().take(MAX_NAME).collect();
    let out = out.trim_matches(['-', '_']).to_string();
    if out.is_empty() {
        return None;
    }
    if RESERVED.contains(&out.as_str()) {
        return Some(format!("{out}-project"));
    }
    Some(out)
}

/// The account segment: the served account's user name made safe, else its id, else [`NO_ACCOUNT`].
pub fn account_segment(state_dir: &Path, codex_home: &Path) -> String {
    let named = std::fs::read_to_string(state_dir.join(crate::server::SERVED_ACCOUNT))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| value.get("username").and_then(serde_json::Value::as_str).map(str::to_string));
    named
        .or_else(|| crate::server::served_account_in(state_dir, codex_home))
        .and_then(|name| safe_name(&name))
        .unwrap_or_else(|| NO_ACCOUNT.to_string())
}

/// The folder holding every account's projects: `ragon-projects` beside `ragon`'s home.
pub fn projects_root(codex_home: &Path) -> PathBuf {
    codex_home.parent().unwrap_or(codex_home).join(PROJECTS_FOLDER)
}

/// The folder holding this account's projects.
pub fn account_dir(codex_home: &Path, account: &str) -> PathBuf {
    projects_root(codex_home).join(account)
}

/// Makes the project's own folder and answers its path; a name the account already has is refused.
/// The folder is made with a single `create_dir`, so two requests for one name cannot both win.
pub fn create(codex_home: &Path, account: &str, name: &str) -> Result<PathBuf, Refusal> {
    use unicode_normalization::UnicodeNormalization;

    // As on Desktop, normalize first and lowercase one scalar at a time.
    let normalized: String = name.nfc().collect();
    let folder = folder_slug(normalized.chars().flat_map(char::to_lowercase), project_char)
        .ok_or(Refusal::NoName)?;
    let dir = account_dir(codex_home, account);
    std::fs::create_dir_all(&dir).map_err(|error| Refusal::Io(error.to_string()))?;
    private(&projects_root(codex_home));
    private(&dir);
    let dir = real_dir(&dir).ok_or(Refusal::NotOwn)?;
    let decomposed: String = name.nfd().collect();
    for spelling in [name, &normalized, &decomposed] {
        let desktop = spelling.to_lowercase();
        let aliases = [safe_name(spelling), folder_slug(desktop.chars(), project_char)];
        for alias in aliases.into_iter().flatten().filter(|alias| alias != &folder) {
            match std::fs::symlink_metadata(dir.join(alias)) {
                Ok(_) => return Err(Refusal::Taken(name.trim().to_string())),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(Refusal::Io(error.to_string())),
            }
        }
    }
    let place = dir.join(&folder);
    match std::fs::create_dir(&place) {
        Ok(()) => Ok(place),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(Refusal::Taken(name.trim().to_string())),
        Err(error) => Err(Refusal::Io(error.to_string())),
    }
}

/// Only the owner of the node's user reads the projects' folders (other accounts' projects live
/// beside them).
#[cfg(unix)]
fn private(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn private(_dir: &Path) {}

/// A directory's canonical path when it is one and no link: a project's folders are never links.
fn real_dir(dir: &Path) -> Option<PathBuf> {
    let meta = std::fs::symlink_metadata(dir).ok()?;
    if !meta.is_dir() {
        return None;
    }
    dunce_canonical(dir)
}

fn dunce_canonical(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok()
}

/// The project folder `path` names when it is one of this account's: an existing directory, no
/// link, directly inside the account's folder, not hidden. Anything else (another account's
/// project, a folder somewhere else, the account folder itself) is None.
pub fn own_folder(codex_home: &Path, account: &str, path: &str) -> Option<PathBuf> {
    let asked = Path::new(path);
    if !asked.is_absolute() {
        return None;
    }
    let dir = real_dir(&account_dir(codex_home, account))?;
    let folder = real_dir(asked)?;
    let name = folder.file_name()?.to_str()?;
    (folder.parent() == Some(dir.as_path()) && !name.starts_with('.')).then_some(folder)
}

/// The parts of a path relative to the project: `/`-separated, each a plain name (no `.`, `..`,
/// backslash, colon, control character, empty part or trailing dot or space, which Windows drops), no `.git` folder or Windows device name (`con`, `nul.txt`) (a repository comes in by a
/// clone), at most [`MAX_DEPTH`] deep.
pub fn relative_parts(relative: &str) -> Result<Vec<String>, Refusal> {
    let bad = || Refusal::BadPath(relative.chars().filter(|c| !c.is_control()).take(200).collect());
    let parts: Vec<&str> = relative.split('/').collect();
    if relative.is_empty() || parts.len() > MAX_DEPTH {
        return Err(bad());
    }
    for part in &parts {
        if part.is_empty()
            || *part == "."
            || *part == ".."
            || part.eq_ignore_ascii_case(".git")
            || part.ends_with(['.', ' '])
            || ragon_node_package::manifest::windows_device(part)
            || part.chars().any(|c| c.is_control() || c == '\\' || c == ':')
            || part.len() > 255
        {
            return Err(bad());
        }
    }
    Ok(parts.into_iter().map(str::to_string).collect())
}

/// Makes the folders of `parts` (all but the last) inside `folder` and answers where the file goes:
/// a folder on the way that is a link or a file is refused, so nothing is written outside the
/// project; a file name already taken gets ` (2)`, ` (3)` … before its extension.
pub fn file_target(folder: &Path, parts: &[String]) -> Result<(PathBuf, String), Refusal> {
    let shown = parts.join("/");
    let (file, dirs) = parts.split_last().ok_or_else(|| Refusal::BadPath(shown.clone()))?;
    let mut place = folder.to_path_buf();
    for dir in dirs {
        place.push(dir);
        match std::fs::symlink_metadata(&place) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(Refusal::BadPath(shown)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                std::fs::create_dir(&place).map_err(|error| Refusal::Io(error.to_string()))?;
            }
            Err(error) => return Err(Refusal::Io(error.to_string())),
        }
    }
    let (stem, extension) = match file.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem.to_string(), format!(".{extension}")),
        _ => (file.clone(), String::new()),
    };
    for count in 1.. {
        let name = if count == 1 { file.clone() } else { format!("{stem} ({count}){extension}") };
        let target = place.join(&name);
        if std::fs::symlink_metadata(&target).is_err() {
            let mut written = dirs.to_vec();
            written.push(name);
            return Ok((target, written.join("/")));
        }
    }
    unreachable!("the counter never ends")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let codex_home = dir.path().join(".ragon");
        std::fs::create_dir_all(&codex_home).unwrap();
        (dir, codex_home)
    }

    #[test]
    fn a_name_makes_a_safe_folder_name_in_any_script() {
        assert_eq!(safe_name("API performance").as_deref(), Some("api-performance"));
        assert_eq!(safe_name("  ../../etc/passwd ").as_deref(), Some("etc-passwd"));
        assert_eq!(safe_name("Проект №1").as_deref(), Some("проект-1"));
        assert_eq!(safe_name("计划 Q3").as_deref(), Some("计划-q3"));
        assert_eq!(safe_name(".hidden").as_deref(), Some("hidden"));
        assert_eq!(safe_name("CON").as_deref(), Some("con-project"));
        assert_eq!(safe_name("!!! ..."), None);
        assert_eq!(safe_name(""), None);
        assert_eq!(safe_name(&"a".repeat(300)).map(|name| name.chars().count()), Some(64));
    }

    #[test]
    fn the_account_segment_is_the_served_user_name_else_local() {
        let (_dir, codex_home) = home();
        let state = crate::auth::state_dir(&codex_home);
        assert_eq!(account_segment(&state, &codex_home), NO_ACCOUNT);
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join(crate::server::SERVED_ACCOUNT), r#"{"user_id":"u-7","username":"Ann/../x"}"#).unwrap();
        assert_eq!(account_segment(&state, &codex_home), "ann-x");
    }

    #[test]
    fn a_project_gets_its_own_folder_and_a_second_of_the_same_name_is_refused() {
        let (dir, codex_home) = home();
        let made = create(&codex_home, "ann", "My App").unwrap();
        assert_eq!(made, std::fs::canonicalize(dir.path()).unwrap().join("ragon-projects/ann/my-app"));
        assert!(made.is_dir());
        assert_eq!(create(&codex_home, "ann", "my app"), Err(Refusal::Taken("my app".to_string())));
        assert_eq!(create(&codex_home, "ann", "???"), Err(Refusal::NoName));
        // Another account may have a project of the same name.
        assert!(create(&codex_home, "bob", "My App").is_ok());
    }

    #[test]
    fn unicode_project_names_match_desktop_rules() {
        #[derive(serde::Deserialize)]
        struct Case {
            title: String,
            equivalent: String,
            folder: String,
            legacy: String,
        }

        let cases: Vec<Case> =
            serde_json::from_str(include_str!("../../vectors/project-folder-names.json")).unwrap();
        let (_dir, codex_home) = home();
        for (index, case) in cases.into_iter().enumerate() {
            let account = format!("new-{index}");
            let made = create(&codex_home, &account, &case.title).unwrap();
            assert_eq!(made.file_name().unwrap(), case.folder.as_str());
            assert_eq!(
                create(&codex_home, &account, &case.equivalent),
                Err(Refusal::Taken(case.equivalent))
            );

            let account = format!("legacy-{index}");
            let legacy = account_dir(&codex_home, &account).join(&case.legacy);
            std::fs::create_dir_all(&legacy).unwrap();
            assert_eq!(
                create(&codex_home, &account, &case.title),
                Err(Refusal::Taken(case.title))
            );
            assert_eq!(
                own_folder(&codex_home, &account, legacy.to_str().unwrap()),
                Some(std::fs::canonicalize(&legacy).unwrap())
            );
            assert_eq!(std::fs::read_dir(legacy.parent().unwrap()).unwrap().count(), 1);
        }
    }

    #[test]
    fn only_this_accounts_project_folders_are_its_own() {
        let (dir, codex_home) = home();
        let ann = create(&codex_home, "ann", "one").unwrap();
        let bob = create(&codex_home, "bob", "two").unwrap();
        assert_eq!(own_folder(&codex_home, "ann", ann.to_str().unwrap()), Some(ann.clone()));
        assert_eq!(own_folder(&codex_home, "ann", bob.to_str().unwrap()), None);
        let sneaky = format!("{}/../../bob/two", ann.display());
        assert_eq!(own_folder(&codex_home, "ann", &sneaky), None);
        assert_eq!(own_folder(&codex_home, "ann", account_dir(&codex_home, "ann").to_str().unwrap()), None);
        assert_eq!(own_folder(&codex_home, "ann", dir.path().to_str().unwrap()), None);
        assert_eq!(own_folder(&codex_home, "ann", "ragon-projects/ann/one"), None);
        #[cfg(unix)]
        {
            let link = account_dir(&codex_home, "ann").join("link");
            std::os::unix::fs::symlink(&bob, &link).unwrap();
            assert_eq!(own_folder(&codex_home, "ann", link.to_str().unwrap()), None);
        }
    }

    #[test]
    fn a_relative_path_never_leaves_the_project() {
        assert_eq!(relative_parts("src/main.rs").unwrap(), vec!["src", "main.rs"]);
        assert!(relative_parts(".gitignore").is_ok());
        for bad in ["", "/etc/passwd", "../x", "a/../../x", "a//b", "./a", "a\\b", "C:x", ".git/config", "a/.GIT/x", "a\u{0}b", ".git.", "a/.git /x", "nul.txt", "conin$", "CONOUT$.txt", "CON", "a/aux", "com1.log", "x.", "x "] {
            assert!(relative_parts(bad).is_err(), "{bad:?}");
        }
        assert!(relative_parts(&vec!["d"; MAX_DEPTH + 1].join("/")).is_err());
    }

    #[test]
    fn a_file_target_makes_its_folders_numbers_a_taken_name_and_refuses_a_link_on_the_way() {
        let (_dir, codex_home) = home();
        let folder = create(&codex_home, "ann", "p").unwrap();
        let parts = relative_parts("docs/notes.md").unwrap();
        let (target, shown) = file_target(&folder, &parts).unwrap();
        assert_eq!((target.clone(), shown.as_str()), (folder.join("docs/notes.md"), "docs/notes.md"));
        std::fs::write(&target, "x").unwrap();
        let (_, shown) = file_target(&folder, &parts).unwrap();
        assert_eq!(shown, "docs/notes (2).md");
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(outside.path(), folder.join("out")).unwrap();
            assert!(matches!(file_target(&folder, &relative_parts("out/x.txt").unwrap()), Err(Refusal::BadPath(_))));
        }
    }
}
