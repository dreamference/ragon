//! The `PATH` of a thread whose working folder is a desk folder (`specs/DREAMFERENCE_RAGON_DESK_WORK.md`
//! §4.2): the desk environment's command directories first, ahead of what the process inherited, set
//! through Codex's `shell_environment_policy.set.PATH`. A code project is never touched: the user's
//! own `python3` stays first there. The override names directories, whether or not the environment is
//! installed yet; the first-use fetch belongs to `ragon desk check`, never to the start of a session.

use std::path::Path;

use crate::folder::{FolderView, is_desk_folder};

/// The key Codex reads: `[shell_environment_policy.set]`, `PATH`.
pub const POLICY_KEY: &str = "shell_environment_policy.set.PATH";

/// The commands the desk environment answers, by the names upstream skills call them (§4.2).
pub const COMMANDS: [&str; 9] = ["python3", "python", "pip", "uv", "pdfinfo", "pdftoppm", "pdftocairo", "pdftotext", "soffice"];

/// The path conventions a `PATH` value follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    /// Linux and macOS: `:` between entries, `/` inside them, case-sensitive.
    Unix,
    /// Windows: `;` between entries, `\` inside them, case-insensitive, `PATHEXT` for shims.
    Windows,
}

impl Platform {
    /// The platform this binary runs on.
    pub fn host() -> Platform {
        if cfg!(windows) { Platform::Windows } else { Platform::Unix }
    }

    fn list_separator(self) -> char {
        match self {
            Platform::Unix => ':',
            Platform::Windows => ';',
        }
    }

    fn separator(self) -> char {
        match self {
            Platform::Unix => '/',
            Platform::Windows => '\\',
        }
    }

    /// The directories of the desk environment, first on the `PATH`, in order. On Unix `bin/`
    /// (the launchers of §4.2) and `extra/bin/` (what `ragon desk add` installs); on Windows `bin\`,
    /// `Scripts\` and `extra\Scripts\`.
    pub fn directories(self, desk_root: &str) -> Vec<String> {
        let root = desk_root.trim_end_matches(['/', '\\']);
        let parts: &[&[&str]] = match self {
            Platform::Unix => &[&["bin"], &["extra", "bin"]],
            Platform::Windows => &[&["bin"], &["Scripts"], &["extra", "Scripts"]],
        };
        parts
            .iter()
            .map(|parts| {
                let mut dir = root.to_string();
                for part in *parts {
                    dir.push(self.separator());
                    dir.push_str(part);
                }
                dir
            })
            .collect()
    }

    fn same_entry(self, a: &str, b: &str) -> bool {
        match self {
            Platform::Unix => a == b,
            Platform::Windows => a.trim_end_matches('\\').eq_ignore_ascii_case(b.trim_end_matches('\\')),
        }
    }
}

/// The `PATH` value for a desk thread: the desk directories, then the inherited entries in their
/// order without a desk directory repeated and without empty entries (an empty entry means the
/// current folder). An unset or empty inherited `PATH` gives the desk directories alone.
pub fn desk_path(desk_root: &str, inherited: Option<&str>, platform: Platform) -> String {
    let desk = platform.directories(desk_root);
    let mut entries = desk.clone();
    for entry in inherited.unwrap_or("").split(platform.list_separator()) {
        if entry.is_empty() || desk.iter().any(|dir| platform.same_entry(dir, entry)) {
            continue;
        }
        entries.push(entry.to_string());
    }
    entries.join(&platform.list_separator().to_string())
}

/// The same value as one `-c` argument: `shell_environment_policy.set.PATH="…"`. The value is a JSON
/// string, which is also a valid TOML basic string (backslashes and quotes escaped), so a Windows
/// path survives.
pub fn config_setting(path: &str) -> String {
    format!("{POLICY_KEY}={}", serde_json::to_string(path).unwrap_or_else(|_| "\"\"".to_string()))
}

/// The `PATH` override for a thread that works in `folder`, or `None` in a code project (and when
/// the folder cannot be read): `view` is the window's per-folder choice, `inherited` the `PATH` of
/// the process that starts the thread.
pub fn override_for_folder(codex_home: &Path, folder: &Path, view: Option<FolderView>, inherited: Option<&str>, platform: Platform) -> Option<String> {
    if !is_desk_folder(folder, view) {
        return None;
    }
    let root = codex_home.join("desk");
    Some(desk_path(&root.to_string_lossy(), inherited, platform))
}

/// [`override_for_folder`] for what a thread opener names: an absolute `cwd` and the window's view
/// word, with the `PATH` of this process as the inherited one. `None` for a relative folder.
pub fn for_thread(codex_home: &Path, cwd: &str, view: Option<&str>) -> Option<String> {
    let folder = Path::new(cwd);
    if !folder.is_absolute() {
        return None;
    }
    override_for_folder(codex_home, folder, view.and_then(FolderView::parse), std::env::var("PATH").ok().as_deref(), Platform::host())
}

/// `ragon desk shell-path <folder> [--view files|code]`: prints the `PATH` a thread working in
/// `folder` gets, or nothing for a code project (the desktop app's main process asks this when it
/// vets a thread opener). Returns the exit code.
pub fn run_shell_path(args: &[String], codex_home: Option<&Path>) -> i32 {
    let (folder, view) = match args {
        [folder] => (folder, None),
        [folder, flag, view] if flag == "--view" && FolderView::parse(view).is_some() => (folder, Some(view.as_str())),
        _ => {
            eprintln!("Usage: ragon desk shell-path <absolute folder> [--view files|code]");
            return 2;
        }
    };
    let Some(home) = codex_home.filter(|path| !path.as_os_str().is_empty()) else {
        eprintln!("Could not find the desk tools directory.");
        return 2;
    };
    if let Some(path) = for_thread(home, folder, view) {
        println!("{path}");
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn unix_puts_bin_and_extra_bin_before_the_inherited_path() {
        assert_eq!(
            desk_path("/home/u/.ragon/desk", Some("/usr/local/bin:/usr/bin:/bin"), Platform::Unix),
            "/home/u/.ragon/desk/bin:/home/u/.ragon/desk/extra/bin:/usr/local/bin:/usr/bin:/bin"
        );
    }

    #[test]
    fn windows_uses_semicolons_backslashes_and_the_scripts_directories() {
        assert_eq!(
            desk_path(r"C:\Users\u\.ragon\desk", Some(r"C:\Windows\System32;C:\Windows"), Platform::Windows),
            r"C:\Users\u\.ragon\desk\bin;C:\Users\u\.ragon\desk\Scripts;C:\Users\u\.ragon\desk\extra\Scripts;C:\Windows\System32;C:\Windows"
        );
        // A drive letter in another case and a trailing separator do not repeat an entry.
        assert_eq!(
            desk_path(r"c:\Users\u\.ragon\desk\", Some(r"C:\USERS\U\.RAGON\DESK\BIN;D:\tools\"), Platform::Windows),
            r"c:\Users\u\.ragon\desk\bin;c:\Users\u\.ragon\desk\Scripts;c:\Users\u\.ragon\desk\extra\Scripts;D:\tools\"
        );
    }

    #[test]
    fn an_unset_or_empty_path_gives_only_the_desk_directories_and_no_current_folder_entry() {
        for inherited in [None, Some(""), Some("::"), Some(":")] {
            let path = desk_path("/d", inherited, Platform::Unix);
            assert_eq!(path, "/d/bin:/d/extra/bin", "{inherited:?}");
        }
        assert_eq!(desk_path(r"D:\d", Some(";;"), Platform::Windows), r"D:\d\bin;D:\d\Scripts;D:\d\extra\Scripts");
        assert_eq!(desk_path("/d", Some("/usr/bin::/bin"), Platform::Unix), "/d/bin:/d/extra/bin:/usr/bin:/bin");
    }

    #[test]
    fn running_twice_does_not_stack_the_directories() {
        let once = desk_path("/d", Some("/usr/bin"), Platform::Unix);
        assert_eq!(desk_path("/d", Some(&once), Platform::Unix), once);
    }

    #[test]
    fn the_setting_is_one_valid_toml_assignment_even_for_a_windows_path() {
        let path = desk_path(r"C:\Users\u\.ragon\desk", Some(r"C:\Program Files\Git\cmd"), Platform::Windows);
        let setting = config_setting(&path);
        assert!(setting.starts_with("shell_environment_policy.set.PATH=\""), "{setting}");
        let (key, value) = setting.split_once('=').unwrap();
        assert_eq!(key, POLICY_KEY);
        let parsed: serde_json::Value = serde_json::from_str(value).unwrap();
        assert_eq!(parsed, serde_json::Value::String(path));
        // Backslashes are doubled, quotes escaped: TOML basic-string rules.
        assert!(value.contains(r"C:\\Users"));
        assert!(config_setting("a\"b").ends_with(r#""a\"b""#));
    }

    /// Resolves `name` on a `PATH` as a shell would, over real files: on Windows with `PATHEXT`.
    fn which(path: &str, name: &str, platform: Platform, pathext: &[&str]) -> Option<String> {
        for dir in path.split(platform.list_separator()) {
            let candidates: Vec<String> = match platform {
                Platform::Unix => vec![name.to_string()],
                Platform::Windows => pathext.iter().map(|ext| format!("{name}{}", ext.to_lowercase())).collect(),
            };
            for file in candidates {
                let full = Path::new(dir).join(&file);
                if full.is_file() {
                    return Some(full.to_string_lossy().into_owned());
                }
            }
        }
        None
    }

    #[cfg(unix)]
    #[test]
    fn the_desk_commands_resolve_to_the_desk_environment_first_in_a_desk_folder_only() {
        let home = tempfile::tempdir().unwrap();
        let system = home.path().join("system/bin");
        let desk_bin = home.path().join("desk/bin");
        fs::create_dir_all(&system).unwrap();
        fs::create_dir_all(&desk_bin).unwrap();
        for command in COMMANDS {
            fs::write(system.join(command), b"").unwrap();
            fs::write(desk_bin.join(command), b"").unwrap();
        }
        let inherited = system.to_string_lossy().into_owned();
        let desk_folder = tempfile::tempdir().unwrap();
        let code_folder = tempfile::tempdir().unwrap();
        fs::write(code_folder.path().join("Cargo.toml"), b"").unwrap();

        let in_desk = override_for_folder(home.path(), desk_folder.path(), None, Some(&inherited), Platform::Unix).unwrap();
        for command in COMMANDS {
            assert_eq!(which(&in_desk, command, Platform::Unix, &[]).unwrap(), desk_bin.join(command).to_string_lossy(), "{command}");
        }
        assert_eq!(override_for_folder(home.path(), code_folder.path(), None, Some(&inherited), Platform::Unix), None);
        // "Show as code" keeps a document folder as it was; "Show as files" turns a project into one.
        assert_eq!(override_for_folder(home.path(), desk_folder.path(), Some(FolderView::Code), Some(&inherited), Platform::Unix), None);
        assert!(override_for_folder(home.path(), code_folder.path(), Some(FolderView::Files), Some(&inherited), Platform::Unix).is_some());
    }

    #[test]
    fn windows_resolves_the_exe_shims_through_pathext() {
        let root = tempfile::tempdir().unwrap();
        let desk_bin = root.path().join("desk/bin");
        fs::create_dir_all(&desk_bin).unwrap();
        for command in COMMANDS {
            fs::write(desk_bin.join(format!("{command}.exe")), b"").unwrap();
        }
        // The path is built on this machine's separators here; `which` splits on `;`.
        let path = format!("{};{}", desk_bin.to_string_lossy(), "Z:\\elsewhere");
        for command in COMMANDS {
            let found = which(&path, command, Platform::Windows, &[".COM", ".EXE", ".BAT", ".CMD"]).unwrap();
            assert!(found.ends_with(&format!("{command}.exe")), "{found}");
        }
    }

    #[test]
    fn a_thread_opener_needs_an_absolute_folder_and_a_known_view() {
        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().to_string_lossy().into_owned();
        assert!(for_thread(home.path(), &path, None).is_some());
        assert!(for_thread(home.path(), "relative/folder", None).is_none());
        assert!(for_thread(home.path(), &path, Some("code")).is_none());
        assert!(for_thread(home.path(), &path, Some("nonsense")).is_some());
        assert_eq!(run_shell_path(&[path.clone(), "--view".into(), "sideways".into()], Some(home.path())), 2);
        assert_eq!(run_shell_path(&[path], Some(home.path())), 0);
    }

    #[test]
    fn the_directories_follow_the_bundles_layout() {
        assert_eq!(Platform::Unix.directories("/r"), ["/r/bin", "/r/extra/bin"]);
        assert_eq!(Platform::Windows.directories(r"C:\r"), [r"C:\r\bin", r"C:\r\Scripts", r"C:\r\extra\Scripts"]);
    }

    #[test]
    fn shell_path_refuses_bad_arguments_and_a_missing_desk_directory() {
        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().to_string_lossy().into_owned();
        assert_eq!(run_shell_path(&[], Some(home.path())), 2, "no folder");
        assert_eq!(run_shell_path(&[path.clone(), "--view".into()], Some(home.path())), 2, "a flag without its word");
        assert_eq!(run_shell_path(&[path.clone(), "--mode".into(), "code".into()], Some(home.path())), 2, "an unknown flag");
        assert_eq!(run_shell_path(&[path.clone(), "--view".into(), "code".into(), "x".into()], Some(home.path())), 2, "trailing argument");
        assert_eq!(run_shell_path(&[path.clone()], None), 2, "no tools directory");
        assert_eq!(run_shell_path(&[path.clone()], Some(Path::new(""))), 2, "an empty tools directory");
        assert_eq!(run_shell_path(&[path.clone(), "--view".into(), "code".into()], Some(home.path())), 0, "a code view prints nothing but succeeds");
        assert_eq!(run_shell_path(&[path, "--view".into(), "files".into()], Some(home.path())), 0);
    }
}
