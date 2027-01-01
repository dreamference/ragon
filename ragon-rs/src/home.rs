//! Ragon's own configuration folder, `~/.ragon`.
//!
//! Codex keeps its login, settings and session history in `$CODEX_HOME`, which defaults to
//! `~/.codex`, and upstream Codex writes a ChatGPT login there (`auth.json`). A Ragon sharing that
//! folder inherited the login, and with it every channel Codex opens to OpenAI when one is present:
//! usage analytics, token refresh, the hosted apps connectors, the remote plugin catalogue. Ragon
//! uses its own folder instead, so none of them has anything to authenticate with. The keyring is
//! covered too: Codex keys stored credentials by a hash of the home folder's path, so a new folder
//! has no entry.
//!
//! [`use_ragon_home`] runs first thing in Codex's `main()` (patch 0014). It has to: `arg0` reads
//! `.env` from the home folder and creates helper files there before the CLI parses anything, and
//! setting an environment variable is only sound before any other thread exists.

use std::io;
use std::io::IsTerminal;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

static CODEX_HOME_SETTLED: AtomicBool = AtomicBool::new(false);
static CODEX_HOME_WAS_EXPLICIT: AtomicBool = AtomicBool::new(false);

/// Ragon's configuration folder, relative to `$HOME`.
pub const RAGON_HOME_DIR: &str = ".ragon";

/// Written into `~/.ragon` after the first-run copy, listing what was carried over.
pub const MIGRATION_MARKER: &str = ".migrated-from-codex";
const IMPORT_FAILED_MARKER: &str = ".codex-import-failed";
const IMPORT_TOLD_MARKER: &str = ".codex-import-told";

#[path = "migrated_rollouts.rs"]
mod migrated_rollouts;

/// Entries carried over from `~/.codex` on first run. An allow-list, so that `auth.json`, and
/// anything a later Codex adds, is left behind unless named here.
const CARRY_OVER: &[&str] = &[
    "sessions",
    "archived_sessions",
    "history.jsonl",
    "config.toml",
    "AGENTS.md",
    "rules",
    "skills",
    "prompts",
    "plugins",
];

/// Session-state databases, matched by prefix so a Codex schema bump (`state_5` to `state_6`)
/// still carries over; each is copied with its `-wal` and `-shm` files. Debug logs (`logs_*`) are
/// not session state and stay behind.
const CARRY_OVER_DB_PREFIXES: &[&str] =
    &["state_", "thread_history_", "memories_", "goals_", "queue_"];

/// Points Codex at `~/.ragon`, creating it and carrying over session history on first run.
///
/// An explicit `CODEX_HOME` is respected, so tests and users can still choose a folder.
pub fn use_ragon_home(command: clap::Command) {
    let argv: Vec<_> = std::env::args_os().collect();
    crate::uninstall::exit_if_requested(&command, &argv);
    use_ragon_home_for_argv(command, argv, &crate::chat::browse_primary_name);
}

pub(crate) fn use_ragon_home_for_argv(
    command: clap::Command,
    argv: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>,
    browse: &(dyn Fn(&str) -> Option<String> + Sync),
) {
    crate::chat::exit_if_secondary_bridge_argv(command, argv, browse);
    configure_ragon_home();
}

fn configure_ragon_home() {
    // Refine mode's `--refine`/`--no-refine` become its variable here, for the same reason.
    crate::refine::export_flag();
    // The compatibility mode's `--compat` becomes its variable here too (compat.rs).
    crate::compat::export_flag();
    // Loopback and the model server never go through a proxy a shell left set (proxy.rs).
    crate::proxy::export();
    // A Windows update moved the binaries it replaced aside; this start is the first moment they
    // can be deleted.
    #[cfg(windows)]
    crate::update::sweep_replaced_binaries();
    set_codex_home();
    // Once `CODEX_HOME` is settled, since its `config.toml` is read: a "no network" the user chose
    // for the workspace-write sandbox holds for the read-only one too (airgapped.rs).
    crate::airgapped::export_read_only_network_choice();
}

/// The part of [`use_ragon_home`] that settles `CODEX_HOME`.
fn set_codex_home() {
    let mut stderr = io::stderr();
    set_codex_home_with_notice_output(stderr.is_terminal(), &mut stderr);
}

fn set_codex_home_with_notice_output(terminal: bool, notices: &mut dyn io::Write) {
    let raw_codex_home = std::env::var_os("CODEX_HOME");
    let explicit = raw_codex_home.as_ref().is_some_and(|value| !value.is_empty());
    CODEX_HOME_WAS_EXPLICIT.store(explicit, Ordering::SeqCst);
    CODEX_HOME_SETTLED.store(true, Ordering::SeqCst);
    if let Some(path) = raw_codex_home.as_deref().filter(|value| !value.is_empty()) {
        let path = Path::new(path);
        if !path.exists() {
            let _ = create_private_dir(path);
        }
        return;
    }
    let Some(home) = ragon_node_locator::home_dir() else {
        return;
    };
    let Some(ragon_home) = resolve(raw_codex_home.as_deref(), &home) else {
        return;
    };
    let upstream = home.join(".codex");
    if !ragon_home.exists() {
        if upstream.is_dir() {
            // Publish a whole first-run copy. A stopped copy must not look like a migrated home.
            match publish_first_home(&home, &upstream, &ragon_home) {
                Ok(carried) if carried > 0 => eprintln!(
                    "ragon: copied your session history from {} to {} ({carried} items). \
                     No cloud sign-in was copied: Ragon signs in to your node instead.",
                    upstream.display(),
                    ragon_home.display()
                ),
                Err(err) if !ragon_home.exists() => {
                    let notice = format!(
                        "Import failed: {err}. Earlier sessions are whole and untouched in {}. \
                         To import again, move {} away and start Ragon.",
                        upstream.display(), ragon_home.display()
                    );
                    let mut builder = std::fs::DirBuilder::new();
                    #[cfg(unix)]
                    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
                    match builder.create(&ragon_home) {
                        Ok(()) => {
                            if !terminal {
                                eprintln!("ragon: {notice}");
                            }
                            if let Err(failure) = std::fs::OpenOptions::new().write(true)
                                .create_new(true).open(ragon_home.join(IMPORT_FAILED_MARKER))
                                .and_then(|mut file| io::Write::write_all(&mut file, notice.as_bytes()))
                            {
                                eprintln!("ragon: {notice} Could not record the failed import: {failure}");
                            }
                        }
                        Err(failure) if failure.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(failure) => eprintln!("ragon: {notice} Could not create the private home: {failure}"),
                    }
                }
                _ => {}
            }
        } else {
            let _ = create_private_dir(&ragon_home);
        }
    }
    migrated_rollouts::repair(&upstream, &ragon_home, &ragon_home);
    if terminal {
        tell_of_failed_import(&ragon_home, notices);
    }
    if let Some(old) = ragon_airgapped::old_home_dir() {
        tell_of_old_home(&old, &ragon_home, terminal, notices);
    }
    // SAFETY: called first thing in Codex's `main()`, before the async runtime or any other thread
    // exists, so nothing can be reading the environment concurrently.
    unsafe {
        std::env::set_var("CODEX_HOME", &ragon_home);
    }
}

fn tell_of_failed_import(home: &Path, notices: &mut dyn io::Write) {
    let marker = home.join(IMPORT_FAILED_MARKER);
    let told = home.join(IMPORT_TOLD_MARKER);
    if told.exists() || !std::fs::symlink_metadata(&marker).is_ok_and(|meta| meta.is_file()) {
        return;
    }
    if let Ok(notice) = std::fs::read_to_string(marker)
        && writeln!(notices, "ragon: {}", notice.replace(char::is_control, " ")).is_ok()
    {
        let _ = std::fs::OpenOptions::new().write(true).create_new(true).open(told);
    }
}

fn publish_first_home(parent: &Path, old: &Path, home: &Path) -> io::Result<usize> {
    let staging = tempfile::Builder::new().prefix(".ragon-import-").tempdir_in(parent)?;
    let directory = staging.path().join("home");
    create_private_dir(&directory)?;
    let carried = migrate(old, &directory)?;
    migrated_rollouts::repair_databases(old, &directory, home).map_err(io::Error::other)?;
    std::fs::rename(directory, home)?;
    Ok(carried)
}

/// In `~/.ragon`: the old home folder that the user was told of, here or by the desktop app.
pub const OLD_HOME_MARKER: &str = ".old-home-told";

/// Says once where Ragon's files are that it kept in the `old` home folder, on Windows the one that
/// `HOME` names beside the profile folder. They stay there; only the settings that forbid the network
/// are still read. Without a `terminal` nobody would see it, so it waits for a start that has one.
fn tell_of_old_home(old: &Path, ragon_home: &Path, terminal: bool, to: &mut dyn io::Write) {
    let marker = ragon_home.join(OLD_HOME_MARKER);
    let name = old.to_string_lossy();
    if !terminal || std::fs::read_to_string(&marker).is_ok_and(|told| told.trim() == name) {
        return;
    }
    let data = old.join(RAGON_HOME_DIR);
    let config = old.join(".config").join("dreamference").join("config.toml");
    let has_data = std::fs::read_dir(&data).is_ok_and(|mut entries| entries.next().is_some());
    let left: Vec<String> = [(has_data, &data), (config.is_file(), &config)]
        .into_iter()
        .filter(|(there, _)| *there)
        .map(|(_, path)| path.display().to_string())
        .collect();
    if left.is_empty() {
        return;
    }
    let again = if has_data { format!(" To go on with them, set CODEX_HOME to {}.", data.display()) } else { String::new() };
    let said = writeln!(
        to,
        "ragon: on Windows Ragon now keeps its files in your profile folder ({}), not in the folder that HOME names. \
         Your earlier files are still in {}: nothing was copied, moved or deleted, so sign-in, sessions and settings start \
         anew.{again} An air gap or \"no network\" set there still holds.",
        ragon_home.display(),
        left.join(" and ")
    );
    if said.is_ok() {
        let _ = std::fs::write(&marker, name.as_bytes());
    }
}

/// Whether the `config.toml` of the old home folder takes the network from the workspace-write sandbox.
/// It holds beside the one in `~/.ragon`; a `CODEX_HOME` elsewhere is the user's own choice.
pub(crate) fn old_home_refuses_network() -> bool {
    let default = ragon_airgapped::home_dir().map(|home| home.join(RAGON_HOME_DIR));
    default.is_some_and(|home| ragon_airgapped::codex_home() == Some(home))
        && ragon_airgapped::old_home_dir().is_some_and(|old| refuses_network(&old.join(RAGON_HOME_DIR)))
}

/// `network_access = false` in the `config.toml` of `ragon_home`; one that cannot be read counts as that.
fn refuses_network(ragon_home: &Path) -> bool {
    match std::fs::read_to_string(ragon_home.join("config.toml")) {
        Ok(text) => text.trim_start_matches('\u{feff}').parse::<toml::Table>().map_or(true, |table| {
            let access = table.get("sandbox_workspace_write").and_then(|sandbox| sandbox.get("network_access"));
            access.and_then(toml::Value::as_bool) == Some(false)
        }),
        Err(err) => err.kind() != io::ErrorKind::NotFound,
    }
}

/// The folder Codex should use: `None` when `CODEX_HOME` is already set (leave it alone).
pub fn resolve(codex_home_env: Option<&std::ffi::OsStr>, home: &Path) -> Option<PathBuf> {
    match codex_home_env {
        Some(value) if !value.is_empty() => None,
        _ => Some(home.join(RAGON_HOME_DIR)),
    }
}

/// Whether the caller explicitly set `CODEX_HOME` before [`use_ragon_home`] populated the default
/// `~/.ragon` value into the process environment.
pub fn has_explicit_codex_home(home: &Path) -> bool {
    if CODEX_HOME_SETTLED.load(Ordering::SeqCst) {
        return CODEX_HOME_WAS_EXPLICIT.load(Ordering::SeqCst);
    }
    std::env::var_os("CODEX_HOME")
        .filter(|value| !value.is_empty())
        .is_some_and(|value| Path::new(&value) != home.join(RAGON_HOME_DIR))
}

#[cfg(unix)]
fn create_private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

/// On Windows the profile folder's ACLs already keep other users out.
#[cfg(not(unix))]
fn create_private_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)
}

/// Copies the allow-listed entries of `from` into `to` and records them in the marker file.
///
/// Returns how many top-level entries were copied. A failure on one entry skips it, not the rest.
pub fn migrate(from: &Path, to: &Path) -> io::Result<usize> {
    let mut carried = Vec::new();
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !should_carry_over(&name) {
            continue;
        }
        if copy_tree(&entry.path(), &to.join(&name)).is_ok() {
            carried.push(name);
        }
    }
    carried.sort();
    std::fs::write(
        to.join(MIGRATION_MARKER),
        format!("from {}\n{}\n", from.display(), carried.join("\n")),
    )?;
    Ok(carried.len())
}

/// Whether a top-level entry of `~/.codex` is carried over.
pub fn should_carry_over(name: &str) -> bool {
    if CARRY_OVER.contains(&name) {
        return true;
    }
    let base = name
        .strip_suffix("-wal")
        .or_else(|| name.strip_suffix("-shm"))
        .unwrap_or(name);
    base.ends_with(".sqlite")
        && CARRY_OVER_DB_PREFIXES
            .iter()
            .any(|prefix| base.starts_with(prefix))
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    let metadata = std::fs::symlink_metadata(from)?;
    if metadata.file_type().is_symlink() {
        copy_link(from, to)
    } else if metadata.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

#[cfg(unix)]
fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(std::fs::read_link(from)?, to)
}

/// A link cannot be made without a privilege on Windows; it is left behind, as the allow-list's
/// other misses are.
#[cfg(not(unix))]
fn copy_link(_from: &Path, _to: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-home-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_default();
        dir
    }

    #[test]
    fn an_explicit_codex_home_is_left_alone() {
        let home = Path::new("/home/u");
        assert_eq!(resolve(Some(std::ffi::OsStr::new("/elsewhere")), home), None);
        assert_eq!(resolve(None, home), Some(PathBuf::from("/home/u/.ragon")));
        assert_eq!(resolve(Some(std::ffi::OsStr::new("")), home), Some(PathBuf::from("/home/u/.ragon")));
    }

    #[test]
    fn explicit_codex_home_is_created_when_missing() {
        const CHILD: &str = "RAGON_TEST_CREATE_CODEX_HOME";
        if std::env::var_os(CHILD).is_some() {
            set_codex_home();
            codex_utils_home_dir::find_codex_home().expect("resolve the new explicit CODEX_HOME");
            return;
        }

        // Startup reads process-wide environment variables. Set them in a child
        // so other tests can run in parallel with their own homes.
        let root = tempfile::tempdir().unwrap();
        let upstream = root.path().join(".codex");
        std::fs::create_dir(&upstream).unwrap();
        std::fs::write(upstream.join("history.jsonl"), "{}\n").unwrap();
        let custom = root.path().join("custom").join("agent");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "home::tests::explicit_codex_home_is_created_when_missing",
                "--include-ignored",
            ])
            .env(CHILD, "1")
            .env("HOME", root.path())
            .env("USERPROFILE", root.path())
            .env("CODEX_HOME", &custom)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(custom.is_dir());
        assert!(!custom.join("history.jsonl").exists());
        assert!(!root.path().join(".ragon").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&custom).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    #[test]
    fn files_left_in_the_old_home_folder_are_named_once_and_stay() {
        let (old, home) = (scratch("old-home"), scratch("profile"));
        let ragon_home = home.join(RAGON_HOME_DIR);
        std::fs::create_dir_all(&ragon_home).unwrap();
        let told = |terminal| {
            let mut said = Vec::new();
            tell_of_old_home(&old, &ragon_home, terminal, &mut said);
            String::from_utf8(said).unwrap()
        };
        assert_eq!(told(true), "", "nothing was kept there");
        let data = old.join(RAGON_HOME_DIR);
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("auth.json"), "{}").unwrap();
        assert_eq!(told(false), "", "nobody would see it");
        let said = told(true);
        assert!(said.contains(&format!("set CODEX_HOME to {}", data.display())), "{said}");
        assert_eq!(told(true), "", "once is enough");
        assert!(data.join("auth.json").is_file() && !ragon_home.join("auth.json").exists());
        let _ = std::fs::remove_dir_all(&old);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_refusal_of_the_network_is_read_from_the_old_folder() {
        let old = scratch("old-network");
        let says = |text: &str| {
            std::fs::write(old.join("config.toml"), text).unwrap();
            refuses_network(&old)
        };
        assert!(!refuses_network(&old), "no file");
        assert!(says("[sandbox_workspace_write]\nnetwork_access = false\n"));
        assert!(says("\u{feff}[sandbox_workspace_write]\nnetwork_access = false\n"));
        assert!(!says("[sandbox_workspace_write]\nnetwork_access = true\n") && !says("model = \"x\"\n"));
        assert!(says("[sandbox_workspace_write\n"), "a file that does not parse");
        let _ = std::fs::remove_dir_all(&old);
    }

    #[test]
    fn the_chatgpt_login_and_openai_state_are_never_carried_over() {
        for name in ["auth.json", "installation_id", "packages", "cache", "logs_2.sqlite", "logs_2.sqlite-wal", "version.json", "log"] {
            assert!(!should_carry_over(name), "{name} must stay behind");
        }
        for name in ["sessions", "history.jsonl", "config.toml", "state_5.sqlite", "state_5.sqlite-wal", "thread_history_1.sqlite-shm", "memories_1.sqlite"] {
            assert!(should_carry_over(name), "{name} should be carried over");
        }
    }

    fn import_fixture(source: &Path) -> PathBuf {
        let session = PathBuf::from("sessions").join("rollout.jsonl");
        let rollout = source.join(&session);
        std::fs::create_dir_all(rollout.parent().unwrap()).unwrap();
        std::fs::write(
            &rollout,
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"thread-1\"}}\n",
        )
        .unwrap();
        let db = rusqlite::Connection::open(source.join("state_5.sqlite")).unwrap();
        db.execute_batch("CREATE TABLE threads(id TEXT, rollout_path TEXT, title TEXT)")
            .unwrap();
        db.execute(
            "INSERT INTO threads VALUES ('thread-1', ?1, 'Imported session')",
            [rollout.to_str().unwrap()],
        )
        .unwrap();
        session
    }

    fn assert_imported_session(home: &Path, session: &Path) {
        let db = rusqlite::Connection::open(home.join("state_5.sqlite")).unwrap();
        let row: String = db
            .query_row("SELECT rollout_path FROM threads", [], |row| row.get(0))
            .unwrap();
        assert_eq!(Path::new(&row), home.join(session));
        assert!(Path::new(&row).is_file());
    }

    #[cfg(unix)]
    #[test]
    fn first_import_rebases_sessions_from_a_linked_home() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join(".codex");
        let target = root.path().join("old-home");
        std::fs::create_dir(&target).unwrap();
        std::os::unix::fs::symlink(&target, &old).unwrap();
        let session = import_fixture(&old);
        let home = root.path().join(".ragon");
        publish_first_home(root.path(), &old, &home).unwrap();
        assert_imported_session(&home, &session);
        assert!(target.join(session).is_file());
    }

    #[test]
    fn first_import_keeps_healthy_databases_and_files() {
        for malformed in ["no threads table", "not a database"] {
            let root = tempfile::tempdir().unwrap();
            let old = root.path().join(".codex");
            let home = root.path().join(".ragon");
            let session = import_fixture(&old);
            let broken = old.join("state_1.sqlite");
            if malformed == "no threads table" {
                let db = rusqlite::Connection::open(&broken).unwrap();
                db.execute_batch("CREATE TABLE other(value TEXT)").unwrap();
            } else {
                std::fs::write(&broken, b"not a database").unwrap();
            }
            let original = std::fs::read(&broken).unwrap();
            publish_first_home(root.path(), &old, &home).expect("publish the healthy sessions");
            assert_imported_session(&home, &session);
            assert_eq!(std::fs::read(&broken).unwrap(), original);
            assert!(!home.join("state_1.sqlite").exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn first_import_leaves_linked_databases_in_the_old_home() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join(".codex");
        let home = root.path().join(".ragon");
        let session = import_fixture(&old);
        let linked = old.join("state_1.sqlite");
        std::os::unix::fs::symlink("state_5.sqlite", &linked).unwrap();
        publish_first_home(root.path(), &old, &home).expect("publish the healthy sessions");
        assert_imported_session(&home, &session);
        assert!(linked.is_symlink());
        assert!(!home.join("state_1.sqlite").exists());
    }

    #[test]
    fn first_import_failure_is_repeated_once_with_a_terminal() {
        const TERMINAL: &str = "RAGON_TEST_IMPORT_TERMINAL";
        if let Ok(terminal) = std::env::var(TERMINAL) {
            let mut notices = Vec::new();
            set_codex_home_with_notice_output(terminal == "yes", &mut notices);
            print!("{}", String::from_utf8(notices).unwrap());
            return;
        }

        let root = tempfile::tempdir().unwrap();
        let home = root.path().join(".ragon");
        std::fs::create_dir(&home).unwrap();
        let message = "Import failed: Earlier sessions are whole and untouched.";
        std::fs::write(home.join(".codex-import-failed"), message).unwrap();
        for (terminal, expected) in [("no", false), ("yes", true), ("yes", false)] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "home::tests::first_import_failure_is_repeated_once_with_a_terminal",
                    "--include-ignored",
                    "--nocapture",
                ])
                .env(TERMINAL, terminal)
                .env("HOME", root.path())
                .env("USERPROFILE", root.path())
                .env_remove("CODEX_HOME")
                .output()
                .unwrap();
            assert!(output.status.success());
            let stdout = String::from_utf8(output.stdout).unwrap();
            assert_eq!(stdout.contains(message), expected, "{stdout}");
        }
    }

    #[test]
    fn migration_copies_history_but_not_the_login() {
        let from = scratch("from");
        let to = scratch("to");
        std::fs::write(from.join("auth.json"), "{\"tokens\":\"secret\"}").unwrap_or_default();
        std::fs::write(from.join("history.jsonl"), "{}\n").unwrap_or_default();
        std::fs::create_dir_all(from.join("sessions/2015/09")).unwrap_or_default();
        std::fs::write(from.join("sessions/2015/09/a.jsonl"), "x").unwrap_or_default();

        assert_eq!(migrate(&from, &to).ok(), Some(2));
        assert!(to.join("history.jsonl").is_file());
        assert!(to.join("sessions/2015/09/a.jsonl").is_file());
        assert!(!to.join("auth.json").exists());
        let marker = std::fs::read_to_string(to.join(MIGRATION_MARKER)).unwrap_or_default();
        assert!(marker.contains("sessions") && !marker.contains("auth.json"));

        let _ = std::fs::remove_dir_all(&from);
        let _ = std::fs::remove_dir_all(&to);
    }

    #[test]
    fn a_database_moves_with_its_journal_and_the_logs_stay_behind() {
        let from = scratch("db-from");
        let to = scratch("db-to");
        for name in ["state_5.sqlite", "state_5.sqlite-wal", "state_5.sqlite-shm", "logs_2.sqlite", "logs_2.sqlite-wal"] {
            std::fs::write(from.join(name), name).unwrap_or_default();
        }

        assert_eq!(migrate(&from, &to).ok(), Some(3));
        for name in ["state_5.sqlite", "state_5.sqlite-wal", "state_5.sqlite-shm"] {
            assert_eq!(std::fs::read_to_string(to.join(name)).unwrap_or_default(), name);
        }
        assert!(!to.join("logs_2.sqlite").exists() && !to.join("logs_2.sqlite-wal").exists());

        let _ = std::fs::remove_dir_all(&from);
        let _ = std::fs::remove_dir_all(&to);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_history_is_copied_as_a_link_never_as_what_it_points_at() {
        let from = scratch("link-from");
        let to = scratch("link-to");
        std::fs::write(from.join("auth.json"), "{\"tokens\":\"secret\"}").unwrap_or_default();
        std::fs::create_dir_all(from.join("sessions")).unwrap_or_default();
        std::os::unix::fs::symlink(from.join("auth.json"), from.join("sessions/login.jsonl")).unwrap_or_default();

        assert_eq!(migrate(&from, &to).ok(), Some(1));
        let copied = to.join("sessions/login.jsonl");
        assert!(std::fs::symlink_metadata(&copied).is_ok_and(|metadata| metadata.file_type().is_symlink()));
        assert_eq!(std::fs::read_link(&copied).ok(), Some(from.join("auth.json")));
        assert!(!to.join("auth.json").exists());

        let _ = std::fs::remove_dir_all(&from);
        let _ = std::fs::remove_dir_all(&to);
    }

    #[cfg(unix)]
    #[test]
    fn the_new_home_and_its_parents_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let root = scratch("private");
        let home = root.join("a/.ragon");
        create_private_dir(&home).unwrap_or_default();
        for dir in [root.join("a"), home.clone()] {
            let mode = std::fs::metadata(&dir).map(|metadata| metadata.permissions().mode() & 0o777).unwrap_or_default();
            assert_eq!(mode, 0o700, "{}", dir.display());
        }
        // An existing folder is used as it is.
        assert!(create_private_dir(&home).is_ok());

        let _ = std::fs::remove_dir_all(&root);
    }
}
