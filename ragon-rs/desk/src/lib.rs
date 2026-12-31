//! Subcommand dispatch and file-safety stores for desk work (`specs/DREAMFERENCE_RAGON_DESK_WORK.md`).

pub mod add;
pub mod bundle;
pub mod env;
pub mod fetch;
pub mod folder;
pub mod look;
pub mod office;
pub mod office_install;
pub mod python;
pub mod setup;
pub mod shell_path;
pub mod snapshot;
pub mod undo;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

pub use env::{Env, SumsVerifier};

/// Reads the desk switch from `<codex_home>/config.toml`.
pub fn desk_work_enabled(codex_home: &Path) -> bool {
    std::fs::read_to_string(codex_home.join("config.toml"))
        .ok()
        .and_then(|text| text.trim_start_matches('\u{feff}').parse::<toml::Table>().ok())
        .and_then(|config| config.get("features")?.get("desk_work")?.as_bool())
        == Some(true)
}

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
            Ok(env) => setup::run_setup(&env, &args[1..], &office_install::OfficeInstaller::official()),
            Err(code) => code,
        },
        Some("shell-path") => shell_path::run_shell_path(&args[1..], codex_home),
        Some("python") => match process_env(codex_home, verifier) {
            Ok(env) => python::run_python(&env, &args[1..]),
            Err(code) => code,
        },
        Some("add") => match process_env(codex_home, verifier) {
            Ok(env) => add::run_add(&env, &args[1..]),
            Err(code) => code,
        },
        _ => usage(),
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
    if matches!(file.as_str(), "--help" | "-h") {
        println!("Usage: ragon desk check <file>");
        return 0;
    }
    let env = match process_env(codex_home, verifier) {
        Ok(env) => env,
        Err(code) => return code,
    };
    check_in(&env, file)
}

/// `ragon desk check <file>`; a missing environment is installed first (first use).
fn check_in(env: &Env, file: &str) -> i32 {
    check_with_office(env, file, &office_install::OfficeInstaller::official(), &env.office_host_paths)
}

/// The first check that needs LibreOffice offers its install (§4.3): the consent question is asked
/// (or `--yes`-less refusal text shown) here, not only under `ragon desk setup --office`. A refusal,
/// a failure or `/airgapped on` never stops the check: it runs, and says it looked at text only.
fn first_use_office(env: &Env, source: &dyn office::OfficeSource, host: &[PathBuf]) {
    if office::detect_for_env(env, host).is_some() {
        return;
    }
    if env.airgapped || !env.auto_fetch {
        eprintln!("{}", office::TEXT_ONLY_NOTE);
        return;
    }
    if let Err(error) = source.acquire(env, &env.desk_root(), &office::OfficeRequest::default()) {
        eprintln!("{error}\n{}", office::TEXT_ONLY_NOTE);
    }
}

fn check_with_office(env: &Env, file: &str, source: &dyn office::OfficeSource, host: &[PathBuf]) -> i32 {
    let root = env.desk_root();
    if let Err(message) = setup::ensure_installed(env) {
        eprintln!("{message}");
        return 2;
    }
    let python = root.join(setup::BUNDLED_PYTHON);
    let tool = root.join("bin/desk_tool.py");
    if !python.is_file() || !tool.is_file() {
        eprintln!("The desk tools are not installed. Run `ragon desk setup` or `ragon desk setup --from <bundle>`.");
        return 2;
    }
    // A PDF is rendered without LibreOffice.
    let extension = Path::new(file).extension().and_then(|extension| extension.to_str()).unwrap_or_default();
    if ["docx", "xlsx", "pptx"].iter().any(|office| extension.eq_ignore_ascii_case(office)) {
        first_use_office(env, source, host);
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
    ragon_airgapped::home_dir()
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
        "Usage: ragon desk check <file> | ragon desk undo [options] | ragon desk setup [--from <bundle>] [--office] [--memory-cap <size>] | ragon desk add <package or .whl file> | ragon desk python [args...] | ragon desk shell-path <folder> [--view files|code]"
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
    fn check_help_does_not_initialize_desk() {
        for flag in ["--help", "-h"] {
            assert_eq!(run(&["check".into(), flag.into()], None), 0, "{flag} should work without a desk home");
        }
    }

    #[test]
    fn first_use_at_airgapped_on_names_the_bundle_command_and_never_touches_the_network() {
        let home = tempfile::tempdir().unwrap();
        let env = env::testing::env_without_network(home.path(), true);
        assert_eq!(check_in(&env, "file.pdf"), 2);
        assert!(!home.path().join("desk").exists());
    }

    struct Office {
        asked: std::cell::Cell<u32>,
        accept: bool,
    }
    impl office::OfficeSource for Office {
        fn acquire(&self, _: &Env, root: &Path, _: &office::OfficeRequest) -> Result<(), String> {
            self.asked.set(self.asked.get() + 1);
            if !self.accept {
                return Err("LibreOffice was not installed (you declined)".to_string());
            }
            fs::create_dir_all(root.join("office")).unwrap();
            fs::write(root.join("office/soffice"), b"").unwrap();
            Ok(())
        }
    }

    /// A desk root whose python is a script that exits 0, so a check reaches its end.
    #[cfg(unix)]
    fn installed_desk(home: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let root = home.join("desk");
        fs::create_dir_all(root.join("python/bin")).unwrap();
        fs::create_dir_all(root.join("bin")).unwrap();
        let python = root.join("python/bin/python3");
        fs::write(&python, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&python, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(root.join("bin/desk_tool.py"), b"").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_first_check_offers_the_office_install_and_a_refusal_or_air_gap_still_checks_as_text() {
        let home = tempfile::tempdir().unwrap();
        installed_desk(home.path());
        let env = env::testing::env(home.path(), false, "http://127.0.0.1:9");
        // Consent: the install is offered once, then LibreOffice is there and the next check asks nothing.
        let yes = Office { asked: std::cell::Cell::new(0), accept: true };
        assert_eq!(check_with_office(&env, "a.docx", &yes, &[]), 0);
        assert_eq!(yes.asked.get(), 1);
        assert_eq!(check_with_office(&env, "a.docx", &yes, &[]), 0);
        assert_eq!(yes.asked.get(), 1);
        // Refusal: the check still runs (text only).
        fs::remove_dir_all(home.path().join("desk/office")).unwrap();
        let no = Office { asked: std::cell::Cell::new(0), accept: false };
        assert_eq!(check_with_office(&env, "a.docx", &no, &[]), 0);
        assert_eq!(no.asked.get(), 1);
        // Air-gapped: no question, no download, the check runs as text.
        let gapped = env::testing::env_without_network(home.path(), true);
        let never = Office { asked: std::cell::Cell::new(0), accept: true };
        assert_eq!(check_with_office(&gapped, "a.docx", &never, &[]), 0);
        assert_eq!(never.asked.get(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_pdf_check_never_offers_the_office_install() {
        let home = tempfile::tempdir().unwrap();
        installed_desk(home.path());
        let endpoint = format!("http://{}:9", std::net::Ipv4Addr::LOCALHOST);
        let env = env::testing::env(home.path(), false, &endpoint);
        let source = Office { asked: std::cell::Cell::new(0), accept: false };
        for file in ["packet.pdf", "PACKET.PDF"] {
            assert_eq!(check_with_office(&env, file, &source, &[]), 0);
        }
        assert_eq!(source.asked.get(), 0, "a PDF is rendered without LibreOffice");
        for file in ["a.docx", "a.XLSX", "a.pptx"] {
            assert_eq!(check_with_office(&env, file, &source, &[]), 0);
        }
        assert_eq!(source.asked.get(), 3);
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

    #[test]
    fn desk_work_enabled_reads_codex_home_config_toml_not_dreamference_user_config() {
        let root = tempfile::TempDir::new().unwrap();
        let codex_home = root.path().join(".ragon");
        let user_cfg = root.path().join(".config/dreamference/config.toml");
        fs::create_dir_all(&codex_home).unwrap();
        fs::create_dir_all(user_cfg.parent().unwrap()).unwrap();

        assert!(!desk_work_enabled(&codex_home));
        fs::write(&user_cfg, "[features]\ndesk_work = true\n").unwrap();
        assert!(!desk_work_enabled(&codex_home));
        assert!(!desk_work_enabled(root.path()));

        for (contents, expected) in [
            ("[features]\ndesk_work = true\n", true),
            ("\u{feff}[features]\ndesk_work = true\n", true),
            ("[features]\ndesk_work = false\n", false),
            ("[features]\ndesk_work = \"true\"\n", false),
            ("[features]\ndesk_work = 1\n", false),
            ("[features\n", false),
        ] {
            fs::write(codex_home.join("config.toml"), contents).unwrap();
            assert_eq!(desk_work_enabled(&codex_home), expected, "{contents:?}");
        }
    }
}
