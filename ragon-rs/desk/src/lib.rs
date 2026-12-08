//! Subcommand dispatch and file-safety stores for desk work (`specs/DREAMFERENCE_RAGON_DESK_WORK.md`).

pub mod look;
pub mod snapshot;
pub mod add;
pub mod bundle;
pub mod env;
pub mod fetch;
pub mod office;
pub mod office_tool;
pub mod setup;
pub mod undo;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

pub use env::{Env, SumsVerifier};

/// Runs a desk subcommand with the arguments following `ragon desk`. A download from the release is
/// refused here: it needs the signature check, which only the launcher can supply
/// ([`run_with`]).
pub fn run(args: &[String], codex_home: Option<&Path>) -> i32 {
    run_with(args, codex_home, None)
}

/// [`run`] with the release signature check `ragon update` uses, so `setup` and the first-use
/// fetch can download.
pub fn run_with(args: &[String], codex_home: Option<&Path>, verifier: Option<SumsVerifier>) -> i32 {
    match args.first().map(String::as_str) {
        Some("check") => run_check(&args[1..], codex_home, verifier),
        Some("undo") => run_undo(&args[1..], codex_home),
        Some("look-hook") if args.len() == 1 => look::run_hook(codex_home),
        Some("snapshot") if args.len() == 1 => snapshot::run_hook(codex_home),
        Some("setup") => match process_env(codex_home, verifier) {
            Ok(env) => run_setup(&env, &args[1..]),
            Err(code) => code,
        },
        Some("add") => match process_env(codex_home, verifier) {
            Ok(env) => add::run_add(&env, &args[1..]),
            Err(code) => code,
        },
        _ => usage(),
    }
}

/// `ragon desk setup`: `--office` acquires the suite through the desk tool when it is installed
/// (`--yes` once the user agreed elsewhere), else the source that says so.
fn run_setup(env: &Env, args: &[String]) -> i32 {
    match office_tool::PythonTool::of(&env.desk_root()) {
        Some(tool) => {
            let source = office_tool::DeskToolOffice { tool: &tool, asker: &office_tool::Terminal, yes: args.iter().any(|arg| arg == "--yes") };
            setup::run_setup(env, args, &source)
        }
        None => setup::run_setup(env, args, &office::NotYetAvailable),
    }
}

/// The environment of this process, or the exit code to return when it cannot be built.
fn process_env(codex_home: Option<&Path>, verifier: Option<SumsVerifier>) -> Result<Env, i32> {
    let Some(home) = codex_home.filter(|path| !path.as_os_str().is_empty()) else {
        eprintln!("Could not find the desk tools directory.");
        return Err(2);
    };
    Env::from_process(home, verifier).map_err(|error| {
        eprintln!("❌ {error}");
        2
    })
}

fn run_check(args: &[String], codex_home: Option<&Path>, verifier: Option<SumsVerifier>) -> i32 {
    let [file] = args else {
        return usage();
    };
    let env = match process_env(codex_home, verifier) {
        Ok(env) => env,
        Err(code) => return code,
    };
    check_in(&env, file)
}

/// `ragon desk check <file>`; a missing environment is installed first (first use).
fn check_in(env: &Env, file: &str) -> i32 {
    let root = env.desk_root();
    if let Err(message) = setup::ensure_installed(env) {
        eprintln!("{message}");
        return 2;
    }
    let python = root.join(if cfg!(windows) {
        "python/python.exe"
    } else {
        "python/bin/python3"
    });
    let tool = root.join("bin/desk_tool.py");
    if !python.is_file() || !tool.is_file() {
        eprintln!("The desk tools are not installed. Run `ragon desk setup` or `ragon desk setup --from <bundle>`.");
        return 2;
    }
    let mut command = Command::new(python);
    command
        .args(["-I", "-S", "-B"])
        .arg(tool)
        .args(["check", file]);
    // Resolve `ragon-docs` as `docs_index.rs` does: `RAGON_DOCS_BIN` or the install bin dir,
    // never PATH, so a desktop app binary in `resources/ragon` still finds `~/.local/share/...`.
    if let Some(docs) = docs_binary() {
        command.arg(docs);
    }
    match command.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            eprintln!("Could not start the desk checker: {error}");
            2
        }
    }
}

fn run_undo(args: &[String], codex_home: Option<&Path>) -> i32 {
    // Honor `codex_home` consistently with `check`: never fall back to `CODEX_HOME` or
    // `HOME/.ragon` when `codex_home` is absent or empty, while still supplying `home_dir()`
    // so `SnapshotStore` refuses `$HOME` itself as a desk folder when `codex_home` is set.
    let codex_home = codex_home.filter(|path| !path.as_os_str().is_empty());
    let cwd = std::env::current_dir().ok();
    let user_home = codex_home.and_then(|_| home_dir());
    let desk_folder = std::env::var_os(undo::DESK_FOLDER_ENV);
    let desk_task = std::env::var(undo::DESK_TASK_ENV).ok();
    let mut stdout = std::io::stdout();
    let mut stderr = std::io::stderr();
    undo::run_cli_with_io(
        args,
        cwd.as_deref(),
        codex_home.map(Path::as_os_str),
        user_home.as_deref(),
        desk_folder.as_deref(),
        desk_task.as_deref(),
        &mut stdout,
        &mut stderr,
    )
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|home| !home.is_empty()))
        .map(PathBuf::from)
}

fn docs_binary() -> Option<PathBuf> {
    docs_binary_from(std::env::var_os("RAGON_DOCS_BIN"), home_dir().as_deref())
}

fn docs_binary_from(env_bin: Option<OsString>, home: Option<&Path>) -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "ragon-docs.exe"
    } else {
        "ragon-docs"
    };
    let path = match env_bin {
        Some(path) => PathBuf::from(path),
        None if cfg!(windows) => {
            let installed = home.map(|dir| dir.join(".local/share/dreamference/ragon/bin").join(name));
            match installed.filter(|candidate| candidate.is_file()) {
                Some(candidate) => candidate,
                None => std::env::current_exe().ok()?.with_file_name(name),
            }
        }
        None => home?.join(".local/share/dreamference/ragon/bin").join(name),
    };
    let path = std::path::absolute(path).ok()?;
    path.is_file().then_some(path)
}

fn usage() -> i32 {
    eprintln!(
        "Usage: ragon desk check <file> | ragon desk undo [options] | ragon desk setup [--from <bundle>] [--office [--yes]] [--memory-cap <size>] | ragon desk add <package or .whl file>"
    );
    2
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn missing_and_unknown_subcommands_exit_with_usage_error() {
        assert_eq!(run(&[], None), 2);
        assert_eq!(run(&["unknown".into()], None), 2);
        assert_eq!(run(&["check".into()], None), 2);
        assert_eq!(run(&["check".into(), "file.pdf".into()], None), 2);
        assert_eq!(run(&["check".into(), "file.pdf".into()], Some(Path::new(""))), 2);
        assert_eq!(run(&["snapshot".into(), "--extra".into()], None), 2);
    }

    #[test]
    fn first_use_at_airgapped_on_names_the_bundle_command_and_never_touches_the_network() {
        let home = tempfile::tempdir().unwrap();
        let env = env::testing::env_without_network(home.path(), true);
        assert_eq!(check_in(&env, "file.pdf"), 2);
        assert!(!home.path().join("desk").exists());
    }

    #[test]
    fn setup_and_add_dispatch_and_refuse_without_a_home_or_a_verifier() {
        assert_eq!(run(&["setup".into()], None), 2);
        assert_eq!(run(&["add".into(), "x".into()], Some(Path::new(""))), 2);
        assert_eq!(run(&["setup".into(), "--bogus".into()], Some(Path::new("/nonexistent-ragon-home"))), 2);
    }

    #[test]
    fn undo_subcommand_dispatches_and_honors_codex_home() {
        assert_eq!(run(&["undo".into(), "--help".into()], None), 0);
        assert_eq!(run(&["undo".into(), "--bad-flag".into()], None), 2);
        assert_eq!(run(&["undo".into(), "--list".into()], None), 1);
        assert_eq!(
            run(&["undo".into(), "--list".into()], Some(Path::new(""))),
            1
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;

            let root = tempfile::TempDir::new().unwrap();
            let mut dir_builder = fs::DirBuilder::new();
            dir_builder.mode(0o700);
            let codex_home = root.path().join("codex-home");
            let other_home = root.path().join("other-home");
            let workspace = root.path().join("workspace");
            dir_builder.create(&codex_home).unwrap();
            dir_builder.create(&other_home).unwrap();
            dir_builder.create(&workspace).unwrap();

            let doc = workspace.join("report.txt");
            fs::write(&doc, b"v1").unwrap();
            let store = undo::SnapshotStore::open(&codex_home, &workspace).unwrap();
            store.snapshot(Some("task-1")).unwrap();
            fs::write(&doc, b"v2").unwrap();

            let ws_arg = workspace.to_str().unwrap().to_string();
            assert_eq!(
                run(
                    &["undo".into(), "-C".into(), ws_arg.clone()],
                    Some(&other_home),
                ),
                1
            );
            assert_eq!(fs::read(&doc).unwrap(), b"v2");

            assert_eq!(
                run(&["undo".into(), "-C".into(), ws_arg], Some(&codex_home)),
                0
            );
            assert_eq!(fs::read(&doc).unwrap(), b"v1");
        }
    }

    #[test]
    fn docs_binary_uses_override_or_install_dir_without_path_fallback() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let scratch = std::env::temp_dir().join(format!("ragon-desk-test-{}-{unique}", std::process::id()));
        let bin_dir = scratch.join(".local/share/dreamference/ragon/bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let name = if cfg!(windows) { "ragon-docs.exe" } else { "ragon-docs" };
        let installed = bin_dir.join(name);
        fs::write(&installed, b"").unwrap();
        let custom = scratch.join("custom-ragon-docs");
        fs::write(&custom, b"").unwrap();

        assert_eq!(docs_binary_from(None, Some(&scratch)), Some(installed));
        assert_eq!(
            docs_binary_from(Some(custom.clone().into_os_string()), Some(&scratch)),
            Some(custom)
        );
        assert_eq!(
            docs_binary_from(Some("Cargo.toml".into()), Some(&scratch)),
            Some(std::env::current_dir().unwrap().join("Cargo.toml"))
        );
        assert_eq!(docs_binary_from(Some(OsString::new()), Some(&scratch)), None);
        assert_eq!(
            docs_binary_from(Some(scratch.join("missing").into_os_string()), Some(&scratch)),
            None
        );

        let _ = fs::remove_dir_all(&scratch);
    }
}
