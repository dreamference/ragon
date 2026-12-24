//! Whether a working folder is a desk folder rather than a code project
//! (`specs/DREAMFERENCE_RAGON_DESK_WORK.md` §6.1): not inside a git repository and none of
//! [`PROJECT_FILES`] at its top. The window's plain view and the `PATH` of §4.2 use this one test;
//! the window's list is `PROJECT_FILES` in `desktop/ui/src/desk.ts`, and a test compares the two.

use std::fs;
use std::path::Path;

/// Top-level entries that mark a folder as a code project. An entry starting with `*.` matches by
/// file suffix. Names compare case-insensitively, as the window does.
pub const PROJECT_FILES: [&str; 38] = [
    ".git",
    "package.json",
    "Cargo.toml",
    "pyproject.toml",
    "setup.py",
    "setup.cfg",
    "Pipfile",
    "go.mod",
    "go.work",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
    "build.sbt",
    "CMakeLists.txt",
    "Makefile",
    "GNUmakefile",
    "meson.build",
    "BUILD",
    "BUILD.bazel",
    "WORKSPACE",
    "WORKSPACE.bazel",
    "flake.nix",
    "Gemfile",
    "composer.json",
    "mix.exs",
    "pubspec.yaml",
    "Package.swift",
    "deno.json",
    "deno.jsonc",
    "tsconfig.json",
    "*.sln",
    "*.csproj",
    "*.fsproj",
    "*.vbproj",
    "*.xcodeproj",
    "*.xcworkspace",
];

/// The per-folder choice of the window's header switch ("Show as code" / "Show as files"), which
/// overrides the folder test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderView {
    /// "Show as files": a desk folder whatever it holds.
    Files,
    /// "Show as code": a code project whatever it holds.
    Code,
}

impl FolderView {
    /// Parses the window's spelling (`files` or `code`).
    pub fn parse(text: &str) -> Option<FolderView> {
        match text {
            "files" => Some(FolderView::Files),
            "code" => Some(FolderView::Code),
            _ => None,
        }
    }
}

/// Whether a list of top-level entry names marks a code project.
pub fn has_project_marker<S: AsRef<str>>(names: &[S]) -> bool {
    names.iter().any(|name| {
        let lower = name.as_ref().to_lowercase();
        !lower.is_empty()
            && PROJECT_FILES.iter().any(|marker| match marker.strip_prefix('*') {
                Some(suffix) => {
                    let suffix = suffix.to_lowercase();
                    lower.len() > suffix.len() && lower.ends_with(&suffix)
                }
                None => lower == marker.to_lowercase(),
            })
    })
}

/// Whether a git repository holds `folder`: a `.git` (a directory, or the file of a worktree or
/// submodule) in it or any parent. An empty `.git` is not a repository to git either: the Linux
/// sandbox leaves one in a folder it protects, `/tmp` among them.
pub fn in_git_repository(folder: &Path) -> bool {
    folder.ancestors().any(|dir| {
        let git = dir.join(".git");
        match fs::metadata(&git) {
            Ok(found) if found.is_dir() => fs::symlink_metadata(git.join("HEAD")).is_ok(),
            Ok(found) => found.len() > 0,
            Err(_) => fs::symlink_metadata(&git).is_ok(),
        }
    })
}

/// Whether `folder` is a desk folder (§6.1). A `view` chosen in the window wins. A folder that
/// cannot be read is not one, so a failure leaves the user's own `PATH` alone.
pub fn is_desk_folder(folder: &Path, view: Option<FolderView>) -> bool {
    match view {
        Some(FolderView::Files) => return true,
        Some(FolderView::Code) => return false,
        None => {}
    }
    let Ok(entries) = fs::read_dir(folder) else { return false };
    let names: Vec<String> = entries.filter_map(Result::ok).map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
    !has_project_marker(&names) && !in_git_repository(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder_with(names: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for name in names {
            fs::write(dir.path().join(name), b"").unwrap();
        }
        dir
    }

    #[test]
    fn a_folder_of_documents_is_a_desk_folder_and_a_project_file_makes_it_code() {
        assert!(is_desk_folder(folder_with(&["budget.xlsx", "notes.txt"]).path(), None));
        assert!(is_desk_folder(folder_with(&[]).path(), None));
        for marker in ["package.json", "Cargo.toml", "pyproject.toml", "go.mod", "pom.xml", "build.gradle", "CMakeLists.txt", "Makefile"] {
            assert!(!is_desk_folder(folder_with(&["a.docx", marker]).path(), None), "{marker}");
        }
    }

    #[test]
    fn suffix_markers_and_case_are_matched_as_the_window_does() {
        assert!(!is_desk_folder(folder_with(&["app.sln"]).path(), None));
        assert!(!is_desk_folder(folder_with(&["APP.CSPROJ"]).path(), None));
        assert!(!is_desk_folder(folder_with(&["MAKEFILE"]).path(), None));
        assert!(is_desk_folder(folder_with(&[".sln", "sln"]).path(), None));
    }

    #[test]
    fn a_git_repository_above_or_at_the_folder_makes_it_code() {
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("docs/q3");
        fs::create_dir_all(&inner).unwrap();
        assert!(is_desk_folder(&inner, None));
        fs::create_dir(dir.path().join(".git")).unwrap();
        fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert!(!is_desk_folder(&inner, None));
        assert!(!is_desk_folder(dir.path(), None));
    }

    #[test]
    fn an_empty_git_entry_above_the_folder_is_no_repository() {
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("letters");
        fs::create_dir(&inner).unwrap();
        let git = dir.path().join(".git");
        fs::create_dir(&git).unwrap();
        assert!(is_desk_folder(&inner, None), "an empty directory");
        fs::remove_dir(&git).unwrap();
        fs::write(&git, "").unwrap();
        assert!(is_desk_folder(&inner, None), "an empty file");
        fs::write(&git, "gitdir: /elsewhere\n").unwrap();
        assert!(!is_desk_folder(&inner, None), "a worktree's file");
    }

    #[test]
    fn a_git_file_of_a_worktree_counts_too() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".git"), "gitdir: /elsewhere\n").unwrap();
        assert!(!is_desk_folder(dir.path(), None));
    }

    #[test]
    fn the_headers_choice_wins_and_an_unreadable_folder_is_not_a_desk_folder() {
        let code = folder_with(&["Cargo.toml"]);
        assert!(is_desk_folder(code.path(), Some(FolderView::Files)));
        assert!(!is_desk_folder(folder_with(&["a.docx"]).path(), Some(FolderView::Code)));
        assert!(!is_desk_folder(Path::new("/no/such/folder/anywhere"), None));
        assert_eq!(FolderView::parse("files"), Some(FolderView::Files));
        assert_eq!(FolderView::parse("code"), Some(FolderView::Code));
        assert_eq!(FolderView::parse("Files"), None);
    }

    /// The window opens every folder in the Work view and only the header switch changes it
    /// (`folderViewMode` in `desktop/ui/src/desk.ts`); the launcher's `--view` override is the same
    /// choice, so a saved `files` or `code` always wins over the folder's contents.
    #[test]
    fn the_window_and_the_launcher_agree_on_the_explicit_view_override() {
        let code = folder_with(&["Cargo.toml", "a.docx"]);
        let docs = folder_with(&["a.docx"]);
        assert_eq!(FolderView::parse("files"), Some(FolderView::Files));
        assert!(is_desk_folder(code.path(), Some(FolderView::Files)));
        assert!(!is_desk_folder(docs.path(), Some(FolderView::Code)));
        // Without a choice the folder's own files decide (the launcher's PATH rule).
        assert!(is_desk_folder(docs.path(), None));
        assert!(!is_desk_folder(code.path(), None));
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../desktop/ui/src/desk.ts");
        if let Ok(text) = fs::read_to_string(source) {
            // The window's side of the boundary: the saved choice is the only thing that switches it.
            assert!(text.contains("export function folderViewMode"));
            assert!(text.contains("picked === \"code\" || picked === \"files\""));
        }
    }
}
