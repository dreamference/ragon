//! Pre-write folder snapshot hook (`ragon desk snapshot`, `specs/DREAMFERENCE_RAGON_DESK_WORK.md`
//! §6.1, §7.1, §7.3): captures a `SnapshotStore` snapshot before `Bash` and `apply_patch` tool
//! calls in desk folders and exits `0` so Codex's native approval and sandbox handling runs
//! completely unchanged. Stdout stays empty unless the snapshot cannot be kept (no verified private
//! store on this platform, or a store failure): then it is one `systemMessage` saying Undo does not
//! cover the call.

use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::undo::{self, Limits, SnapshotOutcome, SnapshotStore};

/// Maximum `PreToolUse` JSON payload read from standard input (16 MiB).
const MAX_HOOK_INPUT_BYTES: u64 = 16 * 1024 * 1024;

/// Top-level entries that mark a folder as a code project rather than a plain desk folder
/// (`specs/DREAMFERENCE_RAGON_DESK_WORK.md` §6.1). Kept in sync with `PROJECT_FILES` in
/// `desktop/ui/src/desk.ts`; entries starting with `*.` match by file suffix.
pub const PROJECT_FILES: &[&str] = &[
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

/// `ragon desk snapshot`: reads `PreToolUse` JSON from stdin, records a pre-tool snapshot when the
/// working folder is a desk folder (or explicitly named by `RAGON_DESK_FOLDER`), writes nothing to
/// stdout (unless the snapshot is unavailable: one `systemMessage`), and always exits `0`.
pub fn run_hook(codex_home: Option<&Path>) -> i32 {
    let cwd = std::env::current_dir().ok();
    let user_home = crate::home_dir();
    let desk_folder = std::env::var_os(undo::DESK_FOLDER_ENV);
    let desk_task = std::env::var(undo::DESK_TASK_ENV).ok();
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    run_hook_with_io(
        stdin.lock(),
        &mut stdout,
        codex_home,
        cwd.as_deref(),
        user_home.as_deref(),
        desk_folder.as_deref(),
        desk_task.as_deref(),
        Limits::default(),
    )
}

/// Testable `PreToolUse` wire runner: consumes hook stdin, optionally records a snapshot, leaves
/// `stdout` empty (no `permissionDecision: "ask"` or `"deny"`), and returns `0`.
#[allow(clippy::too_many_arguments)]
pub fn run_hook_with_io(
    reader: impl Read,
    stdout: &mut dyn Write,
    codex_home: Option<&Path>,
    cwd_fallback: Option<&Path>,
    user_home: Option<&Path>,
    desk_folder_env: Option<&OsStr>,
    desk_task_env: Option<&str>,
    limits: Limits,
) -> i32 {
    let mut raw = String::new();
    if reader
        .take(MAX_HOOK_INPUT_BYTES)
        .read_to_string(&mut raw)
        .is_ok()
        && let Ok(input) = serde_json::from_str::<Value>(&raw)
    {
        // The hook never blocks the tool call (Codex's own approval and sandbox run unchanged),
        // but a desk folder whose snapshot cannot be kept is said so: the user must not believe
        // Undo covers this change. So are named streams that are not kept, once and not at each call.
        let message = match attempt(
            &input,
            codex_home,
            cwd_fallback,
            user_home,
            desk_folder_env,
            desk_task_env,
            limits,
        ) {
            Attempt::Unavailable(reason) => Some(format!(
                "Undo is unavailable for this change: {reason} Changes made by this tool call cannot be undone."
            )),
            Attempt::Taken(outcome) => unkept_message(&outcome.new_unkept_streams),
            Attempt::Skipped => None,
        };
        if let Some(message) = message {
            let answer = serde_json::json!({ "systemMessage": message });
            let _ = writeln!(stdout, "{answer}");
        }
    }
    let _ = stdout.flush();
    0
}

/// Says which named streams are not kept, the first three by name.
fn unkept_message(paths: &[String]) -> Option<String> {
    const NAMED: usize = 3;
    let mut lines: Vec<_> = paths.iter().take(NAMED).map(|path| undo::unkept_streams_notice(path)).collect();
    if let more @ 1.. = paths.len().saturating_sub(NAMED) {
        lines.push(format!("The same holds for {more} more."));
    }
    (!lines.is_empty()).then(|| lines.join(" "))
}

/// Evaluates one `PreToolUse` hook event and captures a snapshot when applicable.
pub fn handle_with_env(
    input: &Value,
    codex_home: Option<&Path>,
    cwd_fallback: Option<&Path>,
    user_home: Option<&Path>,
    desk_folder_env: Option<&OsStr>,
    desk_task_env: Option<&str>,
    limits: Limits,
) -> Option<SnapshotOutcome> {
    match attempt(input, codex_home, cwd_fallback, user_home, desk_folder_env, desk_task_env, limits) {
        Attempt::Taken(outcome) => Some(outcome),
        Attempt::Skipped | Attempt::Unavailable(_) => None,
    }
}

/// What one `PreToolUse` event came to.
enum Attempt {
    /// Not a desk folder, not a write tool, or nothing changed since the last snapshot.
    Skipped,
    Taken(SnapshotOutcome),
    /// A desk folder whose snapshot could not be kept, because the store failed: the guarantee of
    /// Undo does not hold for this call.
    Unavailable(String),
}

/// The sentence the hook says when the snapshot is not kept. The store's own error can carry a path.
fn unavailable_reason(_: &undo::UndoError) -> String {
    "The folder's snapshot store could not be used.".to_string()
}

fn attempt(
    input: &Value,
    codex_home: Option<&Path>,
    cwd_fallback: Option<&Path>,
    user_home: Option<&Path>,
    desk_folder_env: Option<&OsStr>,
    desk_task_env: Option<&str>,
    limits: Limits,
) -> Attempt {
    if let Some(event) = input.get("hook_event_name").and_then(Value::as_str)
        && event != "PreToolUse"
    {
        return Attempt::Skipped;
    }

    let tool_name = input
        .get("tool_name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if tool_name == "Bash"
        && let Some(command) = input.pointer("/tool_input/command").and_then(Value::as_str)
        && is_unchained_desk_check_or_undo(command)
    {
        return Attempt::Skipped;
    }

    let Some(codex_home) = codex_home.filter(|path| !path.as_os_str().is_empty()) else {
        return Attempt::Skipped;
    };

    let (folder, explicit_desk_folder) = match desk_folder_env.filter(|val| !val.is_empty()) {
        Some(explicit) => (PathBuf::from(explicit), true),
        None => {
            let Some(dir) = input
                .get("cwd")
                .and_then(Value::as_str)
                .filter(|cwd| !cwd.is_empty())
                .map(PathBuf::from)
                .or_else(|| cwd_fallback.map(Path::to_path_buf))
            else {
                return Attempt::Skipped;
            };
            (dir, false)
        }
    };

    if !explicit_desk_folder && !is_desk_folder_with_home(&folder, user_home) {
        return Attempt::Skipped;
    }

    let task_id = desk_task_env
        .map(str::trim)
        .filter(|task| !task.is_empty())
        .or_else(|| {
            input
                .get("session_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|session| !session.is_empty())
        });

    let store = match SnapshotStore::open_with_home_check(codex_home, &folder, limits, user_home) {
        Ok(store) => store,
        Err(error) => return Attempt::Unavailable(unavailable_reason(&error)),
    };
    match store.snapshot_if_changed(task_id) {
        Ok(outcome) => Attempt::Taken(outcome),
        Err(error) => Attempt::Unavailable(unavailable_reason(&error)),
    }
}

/// Whether `folder` is a desk folder rather than a code project (§6.1): an existing non-root,
/// non-home directory that is not inside a Git worktree and carries none of [`PROJECT_FILES`] at
/// its top level.
pub fn is_desk_folder(folder: &Path) -> bool {
    is_desk_folder_with_home(folder, crate::home_dir().as_deref())
}

/// Like [`is_desk_folder`], checking against an explicit `user_home` path.
pub fn is_desk_folder_with_home(folder: &Path, user_home: Option<&Path>) -> bool {
    let Ok(canonical) = fs::canonicalize(folder) else {
        return false;
    };
    if !canonical.is_dir() || canonical.parent().is_none() {
        return false;
    }
    if let Some(home) = user_home
        && let Ok(canon_home) = fs::canonicalize(home)
        && canon_home == canonical
    {
        return false;
    }

    let Ok(entries) = fs::read_dir(&canonical) else {
        return false;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        let Ok(ft) = entry.file_type() else {
            return false;
        };
        let name = entry.file_name();
        let name_lossy = name.to_string_lossy();
        let lower = name_lossy.to_ascii_lowercase();
        if lower.is_empty() {
            continue;
        }
        let is_dir_marker_candidate = lower == ".git"
            || lower == "git~1"
            || has_project_suffix(&lower, ".xcodeproj")
            || has_project_suffix(&lower, ".xcworkspace");
        let is_file_like = ft.is_file() || (ft.is_symlink() && !entry.path().is_dir());
        if !is_dir_marker_candidate && !is_file_like {
            continue;
        }
        if matches_project_marker(&lower) {
            return false;
        }
    }

    !in_git_worktree(&canonical)
}

fn matches_project_marker(lower_name: &str) -> bool {
    if lower_name == "git~1" {
        return true;
    }
    for marker in PROJECT_FILES {
        if let Some(suffix) = marker.strip_prefix('*') {
            if has_project_suffix(lower_name, &suffix.to_ascii_lowercase()) {
                return true;
            }
        } else if lower_name == marker.to_ascii_lowercase() {
            return true;
        }
    }
    false
}

fn has_project_suffix(lower_name: &str, lower_suffix: &str) -> bool {
    lower_name.len() > lower_suffix.len() && lower_name.ends_with(lower_suffix)
}

fn in_git_worktree(canonical_folder: &Path) -> bool {
    let temp_ceiling = fs::canonicalize(std::env::temp_dir()).ok();
    #[cfg(unix)]
    let root_dev = {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(canonical_folder).ok().map(|m| m.dev())
    };

    for ancestor in canonical_folder.ancestors().skip(1) {
        if temp_ceiling.as_deref() == Some(ancestor) {
            break;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let Some(dev) = fs::symlink_metadata(ancestor).ok().map(|m| m.dev()) else {
                break;
            };
            if Some(dev) != root_dev {
                break;
            }
        }
        if fs::symlink_metadata(ancestor.join(".git")).is_ok()
            || fs::symlink_metadata(ancestor.join("GIT~1")).is_ok()
        {
            return true;
        }
    }
    false
}

/// True only for a single, unchained `ragon desk undo …` or `ragon desk check <file>` command with
/// no shell operators, redirections, or expansions, so inspecting or undoing a file does not add a
/// post-change snapshot on top of the change being checked or undone.
fn is_unchained_desk_check_or_undo(command: &str) -> bool {
    let Some(words) = split_simple_shell_words(command) else {
        return false;
    };
    let Some(first) = words.first() else {
        return false;
    };
    let exe = first
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if exe != "ragon" && exe != "ragon.exe" {
        return false;
    }
    if words.get(1).map(String::as_str) != Some("desk") {
        return false;
    }
    match words.get(2).map(String::as_str) {
        Some("undo" | "look-hook" | "snapshot") => true,
        Some("check") => words.len() == 4,
        _ => false,
    }
}

fn split_simple_shell_words(command: &str) -> Option<Vec<String>> {
    if command
        .chars()
        .any(|c| matches!(c, ';' | '&' | '|' | '>' | '<' | '$' | '`' | '\n' | '\r'))
    {
        return None;
    }
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;

    for ch in command.chars() {
        match quote {
            Some(q) if ch == q => {
                quote = None;
            }
            Some(_) => {
                current.push(ch);
            }
            None if ch == '\'' || ch == '"' => {
                quote = Some(ch);
                in_word = true;
            }
            None if ch.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            None if matches!(ch, '(' | ')' | '{' | '}' | '\\') => {
                return None;
            }
            None => {
                current.push(ch);
                in_word = true;
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    if in_word {
        words.push(current);
    }
    Some(words)
}

#[cfg(all(test, windows))]
thread_local! {
    pub(crate) static STREAM_QUERY_ERROR: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn folder_test_accepts_plain_desk_folders_and_rejects_code_projects() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        fs::create_dir_all(&home).unwrap();

        // `$HOME` itself is never a desk task folder.
        assert!(!is_desk_folder_with_home(&home, Some(&home)));

        // Plain desk folder with documents and subdirectories named `build`/`workspace` (not Bazel files).
        let desk = home.join("Documents/Ragon");
        fs::create_dir_all(desk.join("build")).unwrap();
        fs::create_dir_all(desk.join("workspace")).unwrap();
        fs::write(desk.join("budget.xlsx"), b"sheet").unwrap();
        fs::write(desk.join("notes.docx"), b"doc").unwrap();
        assert!(is_desk_folder_with_home(&desk, Some(&home)));

        // Every exact project marker file rejects the folder.
        for marker in [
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
            "CMakeLists.txt",
            "Makefile",
            "BUILD",
            "WORKSPACE",
            "flake.nix",
            "Gemfile",
            "composer.json",
            "tsconfig.json",
        ] {
            let dir = root.path().join(format!("proj-{}", marker.replace('.', "_")));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(marker), b"").unwrap();
            assert!(
                !is_desk_folder_with_home(&dir, Some(&home)),
                "marker {marker} must classify as code project"
            );
        }

        // Suffix markers (`*.sln`, `*.csproj`, `*.xcodeproj` bundle dir, `*.xcworkspace` bundle dir).
        for (entry_name, is_dir) in [
            ("App.SLN", false),
            ("Service.csproj", false),
            ("Lib.fsproj", false),
            ("Legacy.vbproj", false),
            ("Mobile.xcodeproj", true),
            ("Suite.xcworkspace", true),
        ] {
            let dir = root
                .path()
                .join(format!("suffix-{}", entry_name.replace('.', "_")));
            fs::create_dir_all(&dir).unwrap();
            if is_dir {
                fs::create_dir_all(dir.join(entry_name)).unwrap();
            } else {
                fs::write(dir.join(entry_name), b"").unwrap();
            }
            assert!(
                !is_desk_folder_with_home(&dir, Some(&home)),
                "suffix marker {entry_name} must classify as code project"
            );
        }

        // `.git` directory, `.git` worktree pointer file, and nested subdirectory inside a git repo.
        let git_repo = root.path().join("git-repo");
        fs::create_dir_all(git_repo.join(".git")).unwrap();
        fs::create_dir_all(git_repo.join("docs/quarterly")).unwrap();
        assert!(!is_desk_folder_with_home(&git_repo, Some(&home)));
        assert!(!is_desk_folder_with_home(
            &git_repo.join("docs/quarterly"),
            Some(&home)
        ));

        let git_wt = root.path().join("git-worktree");
        fs::create_dir_all(&git_wt).unwrap();
        fs::write(git_wt.join(".git"), b"gitdir: /tmp/somewhere\n").unwrap();
        assert!(!is_desk_folder_with_home(&git_wt, Some(&home)));
    }

    #[cfg(unix)]
    #[test]
    fn pre_tool_use_snapshots_desk_writes_overwrites_and_deletes_and_restores_via_undo() {
        use std::os::unix::fs::DirBuilderExt;

        let root = tempfile::tempdir().unwrap();
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        let home = root.path().join("home");
        let codex_home = home.join(".ragon");
        let desk = home.join("Documents/Ragon");
        builder.create(&home).unwrap();
        builder.create(&codex_home).unwrap();
        fs::create_dir_all(&desk).unwrap();

        let budget = desk.join("budget.xlsx");
        let memo = desk.join("memo.txt");
        let draft = desk.join("new_summary.md");
        fs::write(&budget, b"budget-v0").unwrap();
        fs::write(&memo, b"memo-v0").unwrap();

        let run_pre_hook = |tool_name: &str, command: &str| -> (i32, Vec<u8>) {
            let payload = json!({
                "session_id": "thread-desk-1",
                "turn_id": "turn-1",
                "transcript_path": null,
                "cwd": desk.to_str().unwrap(),
                "hook_event_name": "PreToolUse",
                "model": "qwen3.8-27b",
                "permission_mode": "default",
                "tool_name": tool_name,
                "tool_input": { "command": command },
                "tool_use_id": "call-1",
            })
            .to_string();
            let mut stdout = Vec::new();
            let code = run_hook_with_io(
                payload.as_bytes(),
                &mut stdout,
                Some(&codex_home),
                Some(&desk),
                Some(&home),
                None,
                None,
                Limits::default(),
            );
            (code, stdout)
        };

        // 1. Read-only Bash call followed by overwrite + create via Bash: deduplicated to snapshot #1.
        let (code, out) = run_pre_hook("Bash", "ls -la");
        assert_eq!(code, 0);
        assert!(out.is_empty(), "hook must emit empty pass-through stdout");

        let (code, out) = run_pre_hook("Bash", "python3 update_budget.py");
        assert_eq!(code, 0);
        assert!(out.is_empty());
        fs::write(&budget, b"budget-v1").unwrap();
        fs::write(&draft, b"created-in-turn").unwrap();

        // Single `ragon desk check` after write does not add a post-write snapshot.
        let (code, out) = run_pre_hook("Bash", "ragon desk check budget.xlsx");
        assert_eq!(code, 0);
        assert!(out.is_empty());

        // 2. Delete `memo.txt` via `apply_patch`: captures snapshot #2 (`budget-v1`, `memo-v0`, `draft`).
        let (code, out) = run_pre_hook(
            "apply_patch",
            "*** Begin Patch\n*** Delete File: memo.txt\n*** End Patch\n",
        );
        assert_eq!(code, 0);
        assert!(out.is_empty());
        fs::remove_file(&memo).unwrap();

        let store = SnapshotStore::open_with_home_check(
            &codex_home,
            &desk,
            Limits::default(),
            Some(&home),
        )
        .unwrap();
        let records = store.list().unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].id, 1);
        assert!(records[0].task_start);
        assert_eq!(records[0].task_id, "thread-desk-1");
        assert_eq!(records[1].id, 2);
        assert!(!records[1].task_start);

        // 3. `ragon desk undo` (latest change) restores deleted `memo.txt` while keeping `budget-v1`.
        let mut undo_out = Vec::new();
        let mut undo_err = Vec::new();
        let undo_code = undo::run_cli_with_io(
            &[],
            Some(&desk),
            Some(codex_home.as_os_str()),
            Some(&home),
            None,
            None,
            &mut undo_out,
            &mut undo_err,
        );
        assert_eq!(
            undo_code,
            0,
            "stderr={}",
            String::from_utf8_lossy(&undo_err)
        );
        assert_eq!(fs::read(&memo).unwrap(), b"memo-v0");
        assert_eq!(fs::read(&budget).unwrap(), b"budget-v1");
        assert_eq!(fs::read(&draft).unwrap(), b"created-in-turn");

        // 4. `ragon desk undo --task` restores the entire task back to snapshot #1 (`budget-v0`, no `draft`).
        let mut task_out = Vec::new();
        let mut task_err = Vec::new();
        let task_code = undo::run_cli_with_io(
            &["--task".to_string()],
            Some(&desk),
            Some(codex_home.as_os_str()),
            Some(&home),
            None,
            Some("thread-desk-1"),
            &mut task_out,
            &mut task_err,
        );
        assert_eq!(
            task_code,
            0,
            "stderr={}",
            String::from_utf8_lossy(&task_err)
        );
        assert_eq!(fs::read(&budget).unwrap(), b"budget-v0");
        assert_eq!(fs::read(&memo).unwrap(), b"memo-v0");
        assert!(!draft.exists());
    }

    /// Runs one `PreToolUse` Bash event in `desk` with `codex_home` through the hook's wire runner.
    fn run_bash_hook(desk: &Path, home: &Path, codex_home: &Path) -> (i32, String) {
        let payload = json!({
            "session_id": "thread-desk-1",
            "cwd": desk.to_str().unwrap(),
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": { "command": "rm budget.xlsx" },
        })
        .to_string();
        let mut stdout = Vec::new();
        let code = run_hook_with_io(payload.as_bytes(), &mut stdout, Some(codex_home), Some(desk), Some(home), None, None, Limits::default());
        (code, String::from_utf8(stdout).unwrap())
    }

    // Regression for tracker #1076. Use the same hook and undo entry points as a desk session.
    #[cfg(windows)]
    #[test]
    fn windows_undo_restores_document_after_a_tool_call() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let desk = home.join("Documents").join("Ragon");
        let codex_home = home.join(".ragon");
        fs::create_dir_all(&desk).unwrap();
        fs::create_dir(&codex_home).unwrap();
        let document = desk.join("budget.xlsx");
        fs::write(&document, b"before").unwrap();

        let (hook_code, hook_out) = run_bash_hook(&desk, &home, &codex_home);
        assert_eq!(hook_code, 0);
        fs::remove_file(&document).unwrap();

        let mut undo_out = Vec::new();
        let mut undo_err = Vec::new();
        let undo_code = undo::run_cli_with_io(
            &[],
            Some(&desk),
            Some(codex_home.as_os_str()),
            Some(&home),
            None,
            None,
            &mut undo_out,
            &mut undo_err,
        );
        assert_eq!(
            undo_code,
            0,
            "hook stdout: {hook_out}; undo stderr: {}",
            String::from_utf8_lossy(&undo_err),
        );
        assert_eq!(fs::read(&document).unwrap(), b"before");
    }

    #[cfg(windows)]
    const MARK_OF_THE_WEB: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";

    /// A desk folder with `report.docx`, which has a stream `notes` and the Mark of the Web.
    #[cfg(windows)]
    struct Marked {
        _root: tempfile::TempDir,
        home: PathBuf,
        desk: PathBuf,
        codex_home: PathBuf,
        document: PathBuf,
    }

    #[cfg(windows)]
    impl Marked {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let home = root.path().join("home");
            let (desk, codex_home) = (home.join("Documents").join("Ragon"), home.join(".ragon"));
            fs::create_dir_all(&desk).unwrap();
            fs::create_dir(&codex_home).unwrap();
            let document = desk.join("report.docx");
            fs::write(&document, b"before").unwrap();
            let marked = Self { _root: root, home, desk, codex_home, document };
            fs::write(marked.stream("notes"), b"kept beside the text").unwrap();
            fs::write(marked.stream("Zone.Identifier"), MARK_OF_THE_WEB).unwrap();
            marked
        }

        fn stream(&self, name: &str) -> PathBuf {
            let mut path = self.document.clone().into_os_string();
            path.push(format!(":{name}"));
            path.into()
        }

        fn undo(&self) {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let env = Some(self.codex_home.as_os_str());
            let code = undo::run_cli_with_io(&[], Some(&self.desk), env, Some(&self.home), None, None, &mut out, &mut err);
            assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        }

        fn assert_whole(&self) {
            assert_eq!(fs::read(&self.document).unwrap(), b"before");
            assert_eq!(fs::read(self.stream("notes")).expect("the stream `notes`"), b"kept beside the text");
            assert_eq!(fs::read(self.stream("Zone.Identifier")).expect("the Mark of the Web"), MARK_OF_THE_WEB);
        }
    }

    // Regressions for the review of tracker #1076: a document is more than its unnamed stream.
    #[cfg(windows)]
    #[test]
    fn windows_undo_restores_the_named_streams_of_a_deleted_or_replaced_document() {
        let fx = Marked::new();
        assert_eq!(run_bash_hook(&fx.desk, &fx.home, &fx.codex_home), (0, String::new()));
        fs::remove_file(&fx.document).unwrap();
        fx.undo();
        fx.assert_whole();

        assert_eq!(run_bash_hook(&fx.desk, &fx.home, &fx.codex_home), (0, String::new()));
        fs::remove_file(&fx.document).unwrap();
        fs::write(&fx.document, b"another text").unwrap();
        fx.undo();
        fx.assert_whole();
    }

    #[cfg(windows)]
    #[test]
    fn windows_hook_reports_undo_unavailable_for_an_indeterminate_stream_inventory() {
        use windows_sys::Win32::Foundation::{
            ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED,
        };

        for error in [ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED] {
            let fx = Marked::new();
            assert_eq!(run_bash_hook(&fx.desk, &fx.home, &fx.codex_home), (0, String::new()));

            STREAM_QUERY_ERROR.set(Some(error as i32));
            let (code, out) = run_bash_hook(&fx.desk, &fx.home, &fx.codex_home);
            STREAM_QUERY_ERROR.set(None);

            assert_eq!(code, 0);
            let answer: Value = serde_json::from_str(out.trim()).expect("one hook message");
            let message = answer["systemMessage"].as_str().unwrap();
            assert!(message.contains("Undo is unavailable"), "{message}");
            fx.assert_whole();
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_undo_restores_a_removed_mark_of_the_web() {
        let fx = Marked::new();
        assert_eq!(run_bash_hook(&fx.desk, &fx.home, &fx.codex_home), (0, String::new()));
        fs::remove_file(fx.stream("Zone.Identifier")).unwrap();
        assert_eq!(fs::read(&fx.document).unwrap(), b"before");
        fx.undo();
        fx.assert_whole();
    }

    /// Undo does not bring back the streams of a folder. The user hears it before the tool runs, once,
    /// and again from the undo.
    #[cfg(windows)]
    #[test]
    fn windows_undo_says_that_the_named_streams_of_a_folder_are_not_kept() {
        let fx = Marked::new();
        let folder = fx.desk.join("pictures");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("a"), b"a").unwrap();
        let mut path = folder.clone().into_os_string();
        path.push(":color");
        fs::write(&path, b"red").unwrap();

        let (code, out) = run_bash_hook(&fx.desk, &fx.home, &fx.codex_home);
        assert_eq!(code, 0);
        let answer: Value = serde_json::from_str(out.trim()).expect("one JSON object on stdout");
        let message = answer["systemMessage"].as_str().unwrap();
        assert!(message.contains("named streams of pictures"), "{message}");
        assert!(!message.contains(fx.home.to_str().unwrap()), "no path in the message");
        fs::remove_file(&fx.document).unwrap();
        assert_eq!(run_bash_hook(&fx.desk, &fx.home, &fx.codex_home), (0, String::new()));

        fs::remove_dir_all(&folder).unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let env = Some(fx.codex_home.as_os_str());
        let code = undo::run_cli_with_io(&[], Some(&fx.desk), env, Some(&fx.home), None, None, &mut out, &mut err);
        let err = String::from_utf8(err).unwrap();
        assert_eq!(code, 0, "{err}");
        assert!(err.contains("Note: The named streams of pictures"), "{err}");
        assert_eq!(fs::read(folder.join("a")).unwrap(), b"a");
    }

    /// A desk folder whose snapshot cannot be kept is said so on stdout (one `systemMessage`), the
    /// tool call is never blocked (exit 0), and a folder that is not a desk folder stays silent.
    #[test]
    fn a_desk_folder_whose_snapshot_cannot_be_kept_says_undo_is_unavailable() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let desk = home.join("Documents/Ragon");
        fs::create_dir_all(&desk).unwrap();
        fs::write(desk.join("budget.xlsx"), b"sheet").unwrap();
        // A regular file where the codex home should be: the store cannot open on any platform.
        let broken_home = root.path().join("not-a-directory");
        fs::write(&broken_home, b"x").unwrap();
        let (code, out) = run_bash_hook(&desk, &home, &broken_home);
        assert_eq!(code, 0);
        let answer: Value = serde_json::from_str(out.trim()).expect("one JSON object on stdout");
        let message = answer["systemMessage"].as_str().unwrap();
        assert!(message.contains("Undo is unavailable"), "{message}");
        assert!(message.contains("cannot be undone"), "{message}");
        assert!(answer.get("permissionDecision").is_none() && answer.pointer("/hookSpecificOutput/permissionDecision").is_none());
        assert!(!message.contains(root.path().to_str().unwrap()), "no path in the message");

        // Not a desk folder (a code project): silent, as before.
        let project = home.join("code");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("Cargo.toml"), b"[package]").unwrap();
        let (code, out) = run_bash_hook(&project, &home, &broken_home);
        assert_eq!(code, 0);
        assert!(out.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn code_project_folders_do_not_snapshot_unless_ragon_desk_folder_overrides() {
        use std::os::unix::fs::DirBuilderExt;

        let root = tempfile::tempdir().unwrap();
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        let home = root.path().join("home");
        let codex_home = home.join(".ragon");
        builder.create(&home).unwrap();
        builder.create(&codex_home).unwrap();

        for (name, marker) in [
            ("rust-crate", "Cargo.toml"),
            ("node-app", "package.json"),
            ("py-pkg", "pyproject.toml"),
            ("git-repo", ".git"),
        ] {
            let repo = home.join(name);
            fs::create_dir_all(&repo).unwrap();
            if marker == ".git" {
                fs::create_dir_all(repo.join(".git")).unwrap();
            } else {
                fs::write(repo.join(marker), b"[project]\n").unwrap();
            }
            fs::write(repo.join("README.md"), b"hello").unwrap();

            let payload = json!({
                "session_id": "thread-code-1",
                "turn_id": "turn-1",
                "cwd": repo.to_str().unwrap(),
                "hook_event_name": "PreToolUse",
                "tool_name": "apply_patch",
                "tool_input": { "command": "*** Begin Patch\n*** Delete File: README.md\n*** End Patch\n" },
                "tool_use_id": "call-code",
            })
            .to_string();
            let mut stdout = Vec::new();
            let code = run_hook_with_io(
                payload.as_bytes(),
                &mut stdout,
                Some(&codex_home),
                Some(&repo),
                Some(&home),
                None,
                None,
                Limits::default(),
            );
            assert_eq!(code, 0);
            assert!(stdout.is_empty());
            assert!(
                !codex_home.join("desk/undo").exists(),
                "code project {name} ({marker}) must not create an undo store"
            );
        }

        // Explicit `RAGON_DESK_FOLDER` snapshots the named folder even when it carries a marker.
        let explicit_dir = home.join("py-pkg");
        let payload = json!({
            "session_id": "thread-override",
            "turn_id": "turn-1",
            "cwd": explicit_dir.to_str().unwrap(),
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": { "command": "rm README.md" },
            "tool_use_id": "call-override",
        })
        .to_string();
        let mut stdout = Vec::new();
        let code = run_hook_with_io(
            payload.as_bytes(),
            &mut stdout,
            Some(&codex_home),
            Some(&explicit_dir),
            Some(&home),
            Some(explicit_dir.as_os_str()),
            None,
            Limits::default(),
        );
        assert_eq!(code, 0);
        assert!(stdout.is_empty());
        let store = SnapshotStore::open_with_home_check(
            &codex_home,
            &explicit_dir,
            Limits::default(),
            Some(&home),
        )
        .unwrap();
        assert_eq!(store.list().unwrap().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn hook_never_emits_ask_or_deny_and_handles_oversized_files_without_blocking() {
        use std::os::unix::fs::DirBuilderExt;

        let root = tempfile::tempdir().unwrap();
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        let home = root.path().join("home");
        let codex_home = home.join(".ragon");
        let desk = home.join("Documents/Desk");
        builder.create(&home).unwrap();
        builder.create(&codex_home).unwrap();
        fs::create_dir_all(&desk).unwrap();

        fs::write(desk.join("report.docx"), b"before-overwrite").unwrap();
        let huge = desk.join("archive.zip");
        let huge_file = fs::File::create(&huge).unwrap();
        huge_file.set_len(undo::MAX_FILE_BYTES + 1).unwrap();
        drop(huge_file);

        // Destructive commands and patches, oversized >200 MiB file, chained desk check, bad JSON,
        // and missing codex_home must ALL exit 0 with empty stdout (never `ask`, `deny`, or `block`).
        let cases = [
            json!({
                "session_id": "s1",
                "turn_id": "t1",
                "cwd": desk.to_str().unwrap(),
                "hook_event_name": "PreToolUse",
                "tool_name": "Bash",
                "tool_input": { "command": "ragon desk check report.docx && rm -rf report.docx" },
                "tool_use_id": "c1",
            })
            .to_string(),
            json!({
                "session_id": "s1",
                "turn_id": "t1",
                "cwd": desk.to_str().unwrap(),
                "hook_event_name": "PreToolUse",
                "tool_name": "apply_patch",
                "tool_input": { "command": "*** Begin Patch\n*** Delete File: report.docx\n*** End Patch\n" },
                "tool_use_id": "c2",
            })
            .to_string(),
            "not-json".to_string(),
        ];

        for raw in &cases {
            let mut stdout = Vec::new();
            let code = run_hook_with_io(
                raw.as_bytes(),
                &mut stdout,
                Some(&codex_home),
                Some(&desk),
                Some(&home),
                None,
                None,
                Limits::default(),
            );
            let text = String::from_utf8_lossy(&stdout);
            assert_eq!(code, 0);
            assert!(text.is_empty(), "expected empty stdout, got {text:?}");
            assert!(!text.contains("ask") && !text.contains("deny") && !text.contains("block"));
        }

        // Verify the >200 MiB file followed P4.2's bounded store rules while `report.docx` was snapshotted.
        let store = SnapshotStore::open_with_home_check(
            &codex_home,
            &desk,
            Limits::default(),
            Some(&home),
        )
        .unwrap();
        let records = store.list().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].oversized.len(), 1);
        assert_eq!(records[0].oversized[0].path, "archive.zip");

        fs::remove_file(desk.join("report.docx")).unwrap();
        store.undo(undo::UndoTarget::Latest).unwrap();
        assert_eq!(fs::read(desk.join("report.docx")).unwrap(), b"before-overwrite");
        assert_eq!(fs::metadata(&huge).unwrap().len(), undo::MAX_FILE_BYTES + 1);
    }

    #[test]
    fn unchained_desk_check_or_undo_filter_never_skips_compound_or_redirected_commands() {
        assert!(is_unchained_desk_check_or_undo("ragon desk check report.docx"));
        assert!(is_unchained_desk_check_or_undo(r#"ragon desk check "Q4 Report (draft).docx""#));
        assert!(is_unchained_desk_check_or_undo("'/opt/Ragon/ragon' desk undo --task"));
        assert!(is_unchained_desk_check_or_undo(r#""C:\Program Files\Ragon\ragon.exe" desk undo"#));

        assert!(!is_unchained_desk_check_or_undo("ragon desk check report.docx && rm report.docx"));
        assert!(!is_unchained_desk_check_or_undo("ragon desk check report.docx; rm report.docx"));
        assert!(!is_unchained_desk_check_or_undo("ragon desk check report.docx > report.docx"));
        assert!(!is_unchained_desk_check_or_undo("ragon desk check $(rm report.docx)"));
        assert!(!is_unchained_desk_check_or_undo(r#"ragon desk check "unclosed.docx"#));
        assert!(!is_unchained_desk_check_or_undo("python3 write.py"));
        assert!(!is_unchained_desk_check_or_undo("rm -f report.docx"));
    }

    #[test]
    fn shell_words_split_on_blanks_and_keep_quoted_text_whole() {
        let split = |text: &str| split_simple_shell_words(text);
        assert_eq!(split("a b"), Some(vec!["a".to_string(), "b".to_string()]));
        assert_eq!(split("  a \t b  "), Some(vec!["a".to_string(), "b".to_string()]));
        assert_eq!(split(""), Some(vec![]));
        assert_eq!(split("   "), Some(vec![]));
        assert_eq!(split(r#"a "b c" 'd e'"#), Some(vec!["a".to_string(), "b c".to_string(), "d e".to_string()]));
        assert_eq!(split("a '' b"), Some(vec!["a".to_string(), String::new(), "b".to_string()]), "an empty quoted word is a word");
        assert_eq!(split(r#"x"y"z"#), Some(vec!["xyz".to_string()]), "quotes join with their neighbours");
        assert_eq!(split(r#"a "it's" b"#), Some(vec!["a".to_string(), "it's".to_string(), "b".to_string()]));
        assert_eq!(split(r#""C:\dir\f.docx""#), Some(vec![r"C:\dir\f.docx".to_string()]), "a backslash inside quotes is text");
    }

    #[test]
    fn shell_words_refuse_anything_a_shell_would_act_on() {
        for bad in [
            "a; b", "a & b", "a | b", "a > b", "a < b", "a $x", "a `b`", "a\nb", "a\rb", "(a)", "{a}", r"a\ b", "a 'b", r#"a "b"#,
            // an operator is refused even inside quotes: the filter is conservative
            r#"a "b;c""#, "a '$HOME'",
        ] {
            assert_eq!(split_simple_shell_words(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_desk_command_with_a_quoted_operator_or_a_wrong_shape_still_gets_its_snapshot() {
        assert!(!is_unchained_desk_check_or_undo(r#"ragon desk check "a;b.docx""#));
        assert!(!is_unchained_desk_check_or_undo("ragon desk check"));
        assert!(!is_unchained_desk_check_or_undo("ragon desk check a b"));
        assert!(!is_unchained_desk_check_or_undo("ragon desk"));
        assert!(!is_unchained_desk_check_or_undo("ragon desk redo"));
        assert!(!is_unchained_desk_check_or_undo("ragon server desk undo"));
        assert!(!is_unchained_desk_check_or_undo("sudo ragon desk undo"));
        assert!(!is_unchained_desk_check_or_undo("FOO=1 ragon desk undo"));
        assert!(!is_unchained_desk_check_or_undo("ragonx desk undo"));
        assert!(!is_unchained_desk_check_or_undo(""));
        assert!(is_unchained_desk_check_or_undo("RAGON.EXE desk snapshot"));
        assert!(is_unchained_desk_check_or_undo("./target/ragon desk look-hook"));
    }

    #[test]
    fn a_project_marker_matches_by_name_or_by_suffix_without_regard_to_case() {
        for name in ["package.json", "Cargo.toml", "MAKEFILE", "git~1", ".git", "app.xcodeproj", "App.XcWorkspace"] {
            assert!(matches_project_marker(&name.to_ascii_lowercase()), "{name}");
        }
        for name in ["notes.txt", "report.docx", "package.json.bak", "xpackage.json", ".xcodeproj", ".gitignore", ""] {
            assert!(!matches_project_marker(&name.to_ascii_lowercase()), "{name}");
        }
        assert!(has_project_suffix("a.sln", ".sln"));
        assert!(!has_project_suffix(".sln", ".sln"), "a bare suffix has no stem");
    }

    #[test]
    fn every_listed_project_file_marks_a_folder_as_a_project() {
        for marker in PROJECT_FILES {
            let name = marker.strip_prefix('*').map_or_else(|| (*marker).to_string(), |suffix| format!("demo{suffix}"));
            assert!(matches_project_marker(&name.to_ascii_lowercase()), "{marker}");
        }
    }

    #[test]
    fn the_word_splitter_joins_quotes_keeps_empty_words_and_refuses_shell_syntax() {
        let words = |text: &str| split_simple_shell_words(text);
        assert_eq!(words(""), Some(vec![]));
        assert_eq!(words("   "), Some(vec![]));
        assert_eq!(words("a  b\tc"), Some(vec!["a".into(), "b".into(), "c".into()]));
        assert_eq!(words(r#"a"b c"d"#), Some(vec!["ab cd".into()]));
        assert_eq!(words("x '' y"), Some(vec!["x".into(), "".into(), "y".into()]));
        assert_eq!(words(r#"'a "b" c'"#), Some(vec![r#"a "b" c"#.into()]));
        // Operators are refused even inside quotes; grouping and escapes outside them.
        for bad in ["a;b", "a&b", "a|b", "a>b", "a<b", "a$b", "a`b", "a\nb", "a\rb", "'a;b'", "\"$HOME\"", "(a)", "{a}", r"a\ b", "'unclosed"] {
            assert_eq!(words(bad), None, "{bad:?}");
        }
        assert_eq!(words("'(a)'"), Some(vec!["(a)".into()]));
    }

    #[test]
    fn the_filter_knows_the_program_the_subcommand_and_the_check_argument_count() {
        for yes in [
            "ragon desk undo",
            "RAGON.EXE desk look-hook",
            "/usr/bin/ragon desk snapshot",
            r#""C:\x\Ragon.exe" desk undo --task t1"#,
            "ragon desk check one.docx",
            "'ragon' 'desk' 'check' 'a b.docx'",
        ] {
            assert!(is_unchained_desk_check_or_undo(yes), "{yes:?}");
        }
        for no in [
            "",
            "ragon",
            "ragon desk",
            "ragon desk check",
            "ragon desk check a.docx b.docx",
            "ragon desk add numpy",
            "ragon exec desk undo",
            "ragon2 desk undo",
            "xragon.exe desk undo",
            "ragon desk undo (x)",
            r"C:\x\ragon.exe desk undo",
            "ragon desk undo 2>&1",
        ] {
            assert!(!is_unchained_desk_check_or_undo(no), "{no:?}");
        }
    }

    #[test]
    fn the_unavailable_sentence_never_quotes_a_store_error_that_can_carry_a_path() {
        let text = unavailable_reason(&undo::UndoError::UnsafeFolder("/secret/place".to_string()));
        assert_eq!(text, "The folder's snapshot store could not be used.");
        assert!(!text.contains("secret"));
    }
}
