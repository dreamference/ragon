//! `ragon chat …`: Ragon from a phone messenger (specs/DREAMFERENCE_RAGON_CHAT.md). The bridge is
//! the `ragon-chat` crate (`chat/`); this module only tells it where things are: the home folder, the
//! user's home (the user unit, the user-level config) and this binary (the unit runs it, and the
//! bridge starts `ragon web` with it when nothing answers).

use std::io::Write;
use std::path::Path;
use std::path::PathBuf;

pub const FULL_ACCESS_PROMPT: &str = "Phone threads may then run commands with no sandbox after the owner types FULL ACCESS <repo> in the page. Type yes to allow:";

const REPOS_USAGE: &str = "Usage: ragon chat repos full-access on | off";

/// One line from the terminal after `prompt`, without its line ending (only that: ` yes` is not
/// `yes`), or None at the end of input.
fn read_terminal_line(prompt: &str) -> Option<String> {
    print!("{prompt} ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .ok()
        .filter(|&n| n > 0)
        .map(|_| line.trim_end_matches(['\r', '\n']).to_string())
}

/// Writes `[chat_repos] full_access = <enabled>` into `path` with `toml_edit`, so every other
/// table, key and comment in the file is kept (an inline `chat_repos = { … }` is edited, not
/// replaced), creating the folder, the file and the table when missing. A file that cannot be read
/// for another reason than not existing is left alone, and the new text replaces the old in one
/// rename, so the air-gap check never reads a half-written file.
pub fn write_full_access(path: &Path, enabled: bool) -> Result<(), String> {
    let _held = ragon_airgapped::hold_user_config(path);
    let existing = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(format!("could not read {}: {err}", path.display())),
    };
    let mut document: toml_edit::DocumentMut = existing
        .parse()
        .map_err(|err| format!("{} is not valid TOML: {err}", path.display()))?;
    if !document.get("chat_repos").is_some_and(|item| item.is_table_like()) {
        document.insert("chat_repos", toml_edit::Item::Table(toml_edit::Table::new()));
    }
    let Some(table) = document.get_mut("chat_repos").and_then(toml_edit::Item::as_table_like_mut) else {
        return Err(format!("{}: [chat_repos] is not a table", path.display()));
    };
    table.insert("full_access", toml_edit::value(enabled));
    let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).map_err(|err| format!("could not create {}: {err}", parent.display()))?;
    let staged = parent.join(format!(".config.toml.{}.tmp", std::process::id()));
    std::fs::write(&staged, document.to_string()).map_err(|err| format!("could not write {}: {err}", staged.display()))?;
    std::fs::rename(&staged, path).map_err(|err| {
        let _ = std::fs::remove_file(&staged);
        format!("could not write {}: {err}", path.display())
    })
}

fn run_repos_cli(args: &[String]) -> i32 {
    if args.len() != 3 || args.get(1).map(String::as_str) != Some("full-access") {
        eprintln!("{REPOS_USAGE}");
        return 2;
    }
    let enabled = match args.get(2).map(String::as_str) {
        Some("on") => true,
        Some("off") => false,
        _ => {
            eprintln!("{REPOS_USAGE}");
            return 2;
        }
    };
    let Some(path) = ragon_airgapped::user_config_file() else {
        eprintln!("HOME is not set.");
        return 1;
    };
    if enabled {
        if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            eprintln!("`ragon chat repos full-access on` asks for confirmation at a terminal; run it in one.");
            return 1;
        }
        if read_terminal_line(FULL_ACCESS_PROMPT).as_deref() != Some("yes") {
            println!("Full Access for phone threads stays off.");
            return 1;
        }
    }
    match write_full_access(&path, enabled) {
        Ok(()) => {
            println!("Set [chat_repos] full_access = {enabled} in {}.", path.display());
            0
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

/// Extracts `chat` subcommand arguments from a process `argv`, skipping top-level launcher flags,
/// and returns the spec §2.2 secondary refusal sentence when this command must be refused before
/// `use_ragon_home()` creates `~/.ragon` or `arg0` writes helper files.
pub fn secondary_refusal_for_argv<I, S>(
    mut command: clap::Command,
    argv: I,
    home: Option<&Path>,
    service: Option<&Path>,
    browse: &(dyn Fn(&str) -> Option<String> + Sync),
) -> Option<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let argv = argv.into_iter().map(|arg| arg.as_ref().to_owned()).collect();
    let argv = crate::refine::without_flags(argv);
    let argv = crate::compat::without_flag(argv);
    let (argv, _) = crate::adapter::without_flag(argv);
    let words: Vec<_> = argv
        .iter()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    command.build();
    let index = crate::first_positional(&command, &words)?;
    match words.get(index).map(String::as_str) {
        Some("chat") => ragon_chat::check_primary_role_in(&words[index + 1..], home, service, browse).err(),
        Some("signal") => ragon_node_locator::signal_refusal(home, service, &words[index + 1..], browse),
        _ => None,
    }
}

pub(crate) fn browse_primary_name(id: &str) -> Option<String> {
    crate::node::browse_name_by_id(id, std::time::Duration::from_secs(2))
}

/// Refuses bridge starts before home creation, migration, and helper setup.
pub(crate) fn exit_if_secondary_bridge_argv(
    command: clap::Command,
    argv: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>,
    browse: &(dyn Fn(&str) -> Option<String> + Sync),
) {
    let home = ragon_node_locator::home_dir();
    if let Some(refusal) = secondary_refusal_for_argv(command, argv, home.as_deref(), ragon_node_locator::this_service_home().as_deref(), browse) {
        eprintln!("{refusal}");
        std::process::exit(2);
    }
}

/// Machine-wide folders for the supervised `bridge-telegram` sidecar on a Windows node
/// (`%ProgramData%\Ragon\bridge-telegram` and `%ProgramData%\Ragon\state`, I2).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NodeChatDirs {
    pub chat_dir: Option<PathBuf>,
    pub node_dir: Option<PathBuf>,
    pub state_dir: Option<PathBuf>,
    pub refusal: Option<String>,
}

/// The state folder of the node with its data in `node_root` (`ragon_supervisor::node_state_folder`).
/// Where it has the usual name and is missing, the older `state` counts.
fn node_state_dir(node_root: &Path, supervised: bool, windows: bool) -> Result<PathBuf, String> {
    use ragon_supervisor::node_state_folder;
    // Which services there are is asked only where they are this command's.
    let installed = || if windows && !cfg!(windows) { Ok(None) } else { ragon_supervisor::followed_primary::installed_now() };
    let state = node_state_folder::judge(node_root, node_state_folder::named(), supervised, installed).map_err(|unsure| unsure.to_string())?;
    let older = node_root.join("state");
    Ok(if state == node_root.join(node_state_folder::USUAL) && !state.exists() && older.exists() { older } else { state })
}

/// Whether `ragon chat <args>` sets up, asks or changes the node's own bridge.
fn manages_the_bridge(args: &[String]) -> bool {
    matches!(args.first().map(String::as_str), Some("start" | "stop" | "status" | "telegram" | "discord"))
        || args == ["serve"]
        || args.get(1).map(String::as_str) == Some("group")
}

fn unknown_state_dir(reason: &str) -> String {
    format!("This machine is a Ragon node, and which node's service runs its Telegram bridge is not known: {reason}.")
}

/// Resolves the supervised Windows node folders for `ragon chat <args>`.
///
/// - An explicit `RAGON_NODE_DIR` environment variable (set by the supervisor, I2) always wins.
/// - Otherwise, on Windows without an explicit `CODEX_HOME` override, when `%ProgramData%\Ragon\node-id`
///   or an installed service with its folder elsewhere marks the PC as a node, elevated commands act on
///   `bridge-telegram` beside the service's state folder and ordinary prompts get a clear note explaining
///   how to reach the node's bridge.
pub fn resolve_node_chat_dirs(
    args: &[String],
    windows: bool,
    explicit_codex_home: bool,
    explicit_node_dir: Option<&std::ffi::OsStr>,
    program_data: Option<&std::ffi::OsStr>,
) -> NodeChatDirs {
    let bridge_accessible = |node_root: &Path, bridge_dir: &Path| {
        if bridge_dir.exists() {
            std::fs::read_dir(bridge_dir).is_ok()
        } else {
            std::fs::read_dir(node_root).is_ok()
        }
    };
    resolve_node_chat_dirs_with_access(
        args,
        windows,
        explicit_codex_home,
        explicit_node_dir,
        program_data,
        &bridge_accessible,
    )
}

pub fn resolve_node_chat_dirs_with_access(
    args: &[String],
    windows: bool,
    explicit_codex_home: bool,
    explicit_node_dir: Option<&std::ffi::OsStr>,
    program_data: Option<&std::ffi::OsStr>,
    bridge_accessible: &dyn Fn(&Path, &Path) -> bool,
) -> NodeChatDirs {
    if let Some(dir) = explicit_node_dir.filter(|d| !d.is_empty()).map(PathBuf::from) {
        let state = node_state_dir(&dir, true, windows);
        // The bridge itself runs without that folder; its commands would ask another service's.
        let refusal = state.as_ref().err().filter(|_| manages_the_bridge(args) && args != ["serve"]).map(|why| unknown_state_dir(why));
        return NodeChatDirs {
            chat_dir: Some(dir.join(ragon_chat::sidecar::SIDECAR_ID)),
            state_dir: state.ok(),
            node_dir: Some(dir),
            refusal,
        };
    }
    if !windows || explicit_codex_home {
        return NodeChatDirs::default();
    }
    let usual_root = program_data
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
        .join("Ragon");
    let is_node = usual_root.join("node-id").exists();
    let state = match node_state_dir(&usual_root, false, windows) {
        Ok(state) => state,
        Err(why) => {
            let refusal = (is_node && manages_the_bridge(args)).then(|| unknown_state_dir(&why));
            return NodeChatDirs { refusal, ..NodeChatDirs::default() };
        }
    };
    let node_root = state.parent().map_or_else(|| usual_root.clone(), Path::to_path_buf);
    if node_root == usual_root && !is_node {
        return NodeChatDirs::default();
    }
    let bridge_dir = node_root.join(ragon_chat::sidecar::SIDECAR_ID);
    if bridge_accessible(&node_root, &bridge_dir) {
        return NodeChatDirs {
            chat_dir: Some(bridge_dir),
            state_dir: Some(state),
            node_dir: Some(node_root),
            refusal: None,
        };
    }
    let refusal = manages_the_bridge(args).then(|| {
        format!(
            "This PC is a Ragon node: its Telegram bridge runs under the node service ({}). Run this command from an elevated prompt (Run as administrator) to configure or inspect it.",
            bridge_dir.display()
        )
    });
    NodeChatDirs { refusal, ..NodeChatDirs::default() }
}

/// `ragon chat …` from a shell. Returns the exit code.
pub async fn run_cli(args: &[String]) -> i32 {
    if args.first().map(String::as_str) == Some("repos") {
        return run_repos_cli(args);
    }
    let Some(home) = ragon_node_locator::home_dir() else {
        eprintln!("HOME is not set.");
        return 1;
    };
    if let Err(refusal) = ragon_chat::check_primary_role(args, &home, &browse_primary_name) {
        eprintln!("{refusal}");
        return 2;
    }
    let Some(codex_home) = codex_utils_home_dir::find_codex_home().ok().map(|home| home.as_path().to_path_buf()) else {
        eprintln!("Could not resolve CODEX_HOME.");
        return 1;
    };
    let ragon = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            eprintln!("Could not find this program's path: {err}");
            return 1;
        }
    };
    let node_dirs = resolve_node_chat_dirs(
        args,
        cfg!(windows),
        crate::home::has_explicit_codex_home(&home),
        std::env::var_os("RAGON_NODE_DIR").as_deref(),
        std::env::var_os("ProgramData").as_deref(),
    );
    if let Some(refusal) = &node_dirs.refusal {
        if let Some(line) = ragon_chat::cli::secondary_status_line(args, &home, &browse_primary_name) {
            println!("{line}");
            return 0;
        }
        eprintln!("{refusal}");
        return 1;
    }
    let accounts = node_accounts(args).await;
    if accounts.is_none() {
        ragon_chat::sidecar::set_gate_ask(std::sync::Arc::new(|| Box::pin(ask_gate_once(TELEGRAM_SERVE_ASK_S))));
    }
    ragon_chat::cli::run_cli_with_browse_supervised(
        args,
        ragon_chat::Environment {
            codex_home,
            home,
            ragon,
            accounts,
        },
        ragon_chat::SupervisedDirs {
            chat_dir: node_dirs.chat_dir,
            node_dir: node_dirs.node_dir,
            state_dir: node_dirs.state_dir,
        },
        &browse_primary_name,
    )
    .await
}

/// Seconds `serve` keeps asking a gate that does not answer: the bridge's unit may start before it.
const SERVE_ASK_FOR_S: u64 = 30;

/// One ask of the web gate, giving up after `attempt_s` seconds.
async fn ask_gate_once(attempt_s: u64) -> Option<bool> {
    let host = tokio::time::timeout(std::time::Duration::from_secs(attempt_s), crate::node::resolve_host(false)).await;
    match host {
        Ok(Ok(host)) => crate::auth::gate_accounts(&host).await,
        _ => None,
    }
}

/// What the node's gate says of accounts (`auth::gate_accounts`), for the subcommands that depend
/// on it: `serve`, `telegram serve`, and the local `pair` codes. `None` when it never answered;
/// the bridge then goes by its folder and changes nothing in it.
async fn node_accounts(args: &[String]) -> Option<bool> {
    let pair = matches!(args.first().map(String::as_str), Some("telegram" | "discord")) && args.get(1).map(String::as_str) == Some("pair");
    let (ask_for_s, attempt_s) = match gate_ask_policy(args) {
        Some(policy) => policy,
        None if pair => (0, 15),
        None => return None,
    };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(ask_for_s);
    loop {
        let host = tokio::time::timeout(std::time::Duration::from_secs(attempt_s), crate::node::resolve_host(false)).await;
        if let Ok(Ok(host)) = host
            && let Some(answer) = crate::auth::gate_accounts(&host).await
        {
            return Some(answer);
        }
        if std::time::Instant::now() >= until {
            return None;
        }
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    }
}

/// Seconds one ask of the gate may take for the supervised `telegram serve`: it asks before it binds
/// its health port, and the supervisor kills a bridge that is silent for `start_timeout_s` (30).
const TELEGRAM_SERVE_ASK_S: u64 = 8;

/// `(seconds to keep asking, seconds per ask)` for a `serve` command; `None` for any other command.
/// `telegram serve` asks once, briefly: the sidecar must answer its health probe inside the
/// supervisor's start deadline whether or not the web gate is up yet (it then goes by its folder).
fn gate_ask_policy(args: &[String]) -> Option<(u64, u64)> {
    let first = args.first().map(String::as_str);
    if first == Some("telegram") && args.get(1).map(String::as_str) == Some("serve") {
        return Some((0, TELEGRAM_SERVE_ASK_S));
    }
    (first == Some("serve")).then_some((SERVE_ASK_FOR_S, 15))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telegram_serve_asks_the_gate_once_and_briefly_so_it_binds_inside_the_start_deadline() {
        let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        let (keep_asking, per_ask) = gate_ask_policy(&args(&["telegram", "serve", "--port", "3192"])).unwrap();
        assert_eq!(keep_asking, 0);
        assert!(keep_asking + per_ask < 30, "the descriptor's start_timeout_s is 30");
        assert_eq!(gate_ask_policy(&args(&["serve"])), Some((SERVE_ASK_FOR_S, 15)));
        assert_eq!(gate_ask_policy(&args(&["telegram", "pair"])), None);
        assert_eq!(gate_ask_policy(&args(&["status"])), None);
    }

    #[test]
    fn write_full_access_creates_table_and_preserves_existing_settings_and_comments() {
        let dir = std::env::temp_dir().join(format!("ragon-chat-repos-toml-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config = dir.join("nested/config.toml");

        // 1. Creates parent directory, file, and [chat_repos] table when missing.
        write_full_access(&config, true).unwrap();
        let created = std::fs::read_to_string(&config).unwrap();
        assert!(created.contains("[chat_repos]"), "{created}");
        assert!(created.contains("full_access = true"), "{created}");

        // 2. Preserves comments, other tables, and other keys in [chat_repos] when editing.
        // An inline table is edited where it stands: `allow_main` stays.
        std::fs::write(&config, "chat_repos = { allow_main = [\"org/widget\"] }\n").unwrap();
        write_full_access(&config, true).unwrap();
        let inline = std::fs::read_to_string(&config).unwrap();
        let parsed: toml::Table = inline.parse().unwrap();
        assert_eq!(parsed["chat_repos"]["full_access"].as_bool(), Some(true), "{inline}");
        assert_eq!(parsed["chat_repos"]["allow_main"][0].as_str(), Some("org/widget"), "{inline}");

        // A file that is not UTF-8 is left alone rather than replaced.
        std::fs::write(&config, [0xff_u8, 0xfe, 0x00]).unwrap();
        assert!(write_full_access(&config, true).is_err());
        assert_eq!(std::fs::read(&config).unwrap(), vec![0xff_u8, 0xfe, 0x00]);

        let initial = "# Top comment\nragon_airgapped = \"off\"\n\n[chat_repos]\n# Keep this comment\nallow_main = [\"org/widget\"]\nmax_checkouts = 15\n\n[chat]\napproval_timeout_s = 120\n";
        std::fs::write(&config, initial).unwrap();

        write_full_access(&config, true).unwrap();
        let after_on = std::fs::read_to_string(&config).unwrap();
        assert!(after_on.contains("# Top comment"), "{after_on}");
        assert!(after_on.contains("# Keep this comment"), "{after_on}");
        assert!(after_on.contains("allow_main = [\"org/widget\"]"), "{after_on}");
        assert!(after_on.contains("max_checkouts = 15"), "{after_on}");
        assert!(after_on.contains("approval_timeout_s = 120"), "{after_on}");
        assert!(after_on.contains("full_access = true"), "{after_on}");

        write_full_access(&config, false).unwrap();
        let after_off = std::fs::read_to_string(&config).unwrap();
        assert!(after_off.contains("# Top comment"), "{after_off}");
        assert!(after_off.contains("# Keep this comment"), "{after_off}");
        assert!(after_off.contains("allow_main = [\"org/widget\"]"), "{after_off}");
        assert!(after_off.contains("full_access = false"), "{after_off}");
        assert!(!after_off.contains("full_access = true"), "{after_off}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repos_cli_refuses_any_other_shape_before_it_reads_or_writes_anything() {
        let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        for words in [
            &["repos"][..],
            &["repos", "full-access"],
            &["repos", "full-access", "yes"],
            &["repos", "full-access", "ON"],
            &["repos", "full-access", "on", "now"],
            &["repos", "full_access", "on"],
            &["repos", "list", "off"],
        ] {
            assert_eq!(run_repos_cli(&args(words)), 2, "{words:?}");
        }
    }

    #[test]
    fn write_full_access_leaves_a_file_that_is_not_toml_as_it_was() {
        let dir = std::env::temp_dir().join(format!("ragon-chat-repos-bad-toml-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("config.toml");
        std::fs::write(&config, "[chat_repos\nfull_access = true\n").unwrap();
        assert!(write_full_access(&config, false).unwrap_err().contains("not valid TOML"));
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "[chat_repos\nfull_access = true\n");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no staged file is left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn startup_command() -> clap::Command {
        clap::Command::new("ragon")
            .arg(clap::Arg::new("config").short('c').num_args(1))
            .arg(clap::Arg::new("enable").long("enable").num_args(1))
    }

    #[test]
    fn startup_argv_guard_refuses_secondary_chat_before_creating_or_migrating_ragon_home() {
        let scratch = std::env::temp_dir().join(format!("ragon-chat-startup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let home = scratch.join("home");
        // Seed `~/.codex` so `use_ragon_home()` would create `~/.ragon` and emit a migration line if reached.
        let upstream = home.join(".codex");
        std::fs::create_dir_all(&upstream).unwrap();
        std::fs::write(upstream.join("history.jsonl"), "{}\n").unwrap();
        let advert = home.join(".config/dreamference/node-advertise.json");
        std::fs::create_dir_all(advert.parent().unwrap()).unwrap();
        std::fs::write(&advert, "{\"primary\": \"7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001\"}\n").unwrap();

        for (argv, rendered) in [
            (&["ragon", "chat", "start"][..], "ragon chat start"),
            (&["ragon", "chat", "serve"], "ragon chat serve"),
            (&["ragon", "--oss", "chat", "telegram", "setup"], "ragon chat telegram setup"),
            (&["ragon", "-c", "a=1", "chat", "discord", "setup"], "ragon chat discord setup"),
            (&["ragon", "--enable", "test", "--adapter", "test", "chat", "start"], "ragon chat start"),
        ] {
            assert_eq!(
                secondary_refusal_for_argv(startup_command(), argv, Some(&home), None, &|_| Some("primary-box".to_string())),
                Some(format!(
                    "Phone bridges run only on the primary node, primary-box; run `{rendered}` there."
                ))
            );
            assert_eq!(
                secondary_refusal_for_argv(startup_command(), argv, Some(&home), None, &|_| None),
                Some(format!(
                    "Phone bridges run only on the primary node, node-7c1e0c7a; run `{rendered}` there."
                ))
            );
        }
        for (argv, rendered) in [
            (&["ragon", "signal", "setup"][..], "ragon signal setup"),
            (&["ragon", "-c", "a=1", "signal", "start", "--name", "work"], "ragon signal start --name work"),
        ] {
            assert_eq!(
                secondary_refusal_for_argv(startup_command(), argv, Some(&home), None, &|_| Some("primary-box".to_string())),
                Some(format!("Phone bridges run only on the primary node, primary-box; run `{rendered}` there."))
            );
        }
        assert!(!home.join(".ragon").exists());
        assert_eq!(
            secondary_refusal_for_argv(startup_command(), &["ragon", "signal", "status"], Some(&home), None, &|_| panic!("no browse")),
            None
        );
        assert_eq!(
            secondary_refusal_for_argv(startup_command(), &["ragon", "chat", "status"], Some(&home), None, &|_| panic!("no browse")),
            None
        );
        assert_eq!(
            secondary_refusal_for_argv(startup_command(), &["ragon", "chat", "stop"], Some(&home), None, &|_| panic!("no browse")),
            None
        );
        // A Windows node: the role is in the service's home, the administrator's profile has none.
        let service = scratch.join("service");
        let paired = service.join(".config/dreamference/node-advertise.json");
        std::fs::create_dir_all(paired.parent().unwrap()).unwrap();
        std::fs::rename(&advert, &paired).unwrap();
        for command in ["chat", "signal"] {
            let argv = ["ragon", command, "start"];
            assert_eq!(
                secondary_refusal_for_argv(startup_command(), argv, Some(&home), Some(&service), &|_| None),
                Some(format!("Phone bridges run only on the primary node, node-7c1e0c7a; run `ragon {command} start` there."))
            );
            assert_eq!(secondary_refusal_for_argv(startup_command(), argv, Some(&home), None, &|_| None), None);
            // No profile (HOME and USERPROFILE unset): the service's home is enough by itself.
            assert!(secondary_refusal_for_argv(startup_command(), argv, None, Some(&service), &|_| None).is_some());
        }
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    #[ignore = "bug #6020"]
    fn a_prompt_after_the_separator_is_not_refused_on_a_secondary() {
        let home = tempfile::tempdir().unwrap();
        let advert = home.path().join(".config/dreamference/node-advertise.json");
        std::fs::create_dir_all(advert.parent().unwrap()).unwrap();
        std::fs::write(&advert, "{\"primary\": \"7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001\"}\n").unwrap();
        let refusal = |argv: &[&str]| secondary_refusal_for_argv(startup_command(), argv, Some(home.path()), None, &|_| None);
        for word in ["chat", "signal"] {
            assert!(refusal(&["ragon", word, "start"]).is_some(), "{word}");
            assert_eq!(refusal(&["ragon", "--", word, "start"]), None, "{word}");
        }
    }

    #[test]
    fn real_use_ragon_home_exits_2_on_secondary_chat_without_touching_disk_or_codex_home() {
        const CHILD_ENV: &str = "RAGON_HOME_STARTUP_REFUSAL_CHILD";
        if std::env::var_os(CHILD_ENV).is_some() {
            crate::home::use_ragon_home_for_argv(
                startup_command(),
                ["ragon", "chat", "start"],
                &|_| Some("Test Primary".to_string()),
            );
            std::process::exit(0);
        }

        let scratch = std::env::temp_dir().join(format!("ragon-home-sec-real-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let home = scratch.join("home");
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::write(home.join(".codex/history.jsonl"), "{}\n").unwrap();
        let advert = home.join(".config/dreamference/node-advertise.json");
        std::fs::create_dir_all(advert.parent().unwrap()).unwrap();
        std::fs::write(&advert, "{\"primary\": \"7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001\"}\n").unwrap();

        for codex_home in [None, Some("relative-invalid-codex-home")] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .arg("--exact")
                .arg("chat::tests::real_use_ragon_home_exits_2_on_secondary_chat_without_touching_disk_or_codex_home")
                .arg("--nocapture")
                .env(CHILD_ENV, "1")
                .env("HOME", &home)
                .env("USERPROFILE", &home);
            if let Some(value) = codex_home {
                child.env("CODEX_HOME", value);
            } else {
                child.env_remove("CODEX_HOME");
            }
            let out = child.output().unwrap();
            assert_eq!(out.status.code(), Some(2), "{codex_home:?}");
            assert_eq!(
                String::from_utf8_lossy(&out.stderr),
                "Phone bridges run only on the primary node, Test Primary; run `ragon chat start` there.\n"
            );
            assert!(!home.join(".ragon").exists());
        }
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn resolve_node_chat_dirs_targets_programdata_on_a_windows_node_and_respects_ragon_node_dir() {
        let scratch = std::env::temp_dir().join(format!("ragon-chat-win-dirs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let pd = scratch.join("ProgramData");
        let ragon_dir = pd.join("Ragon");
        std::fs::create_dir_all(&ragon_dir).unwrap();
        let args = vec!["telegram".to_string(), "setup".to_string()];

        // Not a node until `node-id` exists.
        assert_eq!(
            resolve_node_chat_dirs(&args, true, false, None, Some(pd.as_os_str())),
            NodeChatDirs::default()
        );

        std::fs::write(ragon_dir.join("node-id"), "node-uuid\n").unwrap();
        let resolved = resolve_node_chat_dirs(&args, true, false, None, Some(pd.as_os_str()));
        assert_eq!(resolved.chat_dir, Some(ragon_dir.join("bridge-telegram")));
        assert_eq!(resolved.node_dir, Some(ragon_dir.clone()));
        assert_eq!(resolved.state_dir, Some(ragon_dir.join("node")));
        assert_eq!(resolved.refusal, None);

        // Inaccessible node bridge directory refuses management commands instead of falling back
        // to the shell user's folder while the Windows service watches ProgramData.
        for managed in [
            &["telegram", "setup"][..],
            &["serve"],
            &["discord", "setup"],
            &["telegram", "group", "allow", "-100"],
        ] {
            let cmd: Vec<String> = managed.iter().map(|s| (*s).to_string()).collect();
            let unpriv = resolve_node_chat_dirs_with_access(
                &cmd,
                true,
                false,
                None,
                Some(pd.as_os_str()),
                &|_, _| false,
            );
            assert_eq!(unpriv.chat_dir, None, "{managed:?}");
            assert!(
                unpriv.refusal.as_deref().is_some_and(|msg| msg.contains("elevated prompt")),
                "{managed:?}"
            );
        }
        // Matrix node/sidecar internal `serve --matrix-*` flags carry their own explicit paths.
        let matrix_cmd = ["serve", "--matrix-sidecar", "6168", "C:\\data", "127.0.0.1"].map(str::to_string);
        assert_eq!(
            resolve_node_chat_dirs_with_access(&matrix_cmd, true, false, None, Some(pd.as_os_str()), &|_, _| false).refusal,
            None
        );

        // Explicit `CODEX_HOME` keeps isolated callers/tests off `ProgramData`.
        assert_eq!(
            resolve_node_chat_dirs(&args, true, true, None, Some(pd.as_os_str())),
            NodeChatDirs::default()
        );

        // `RAGON_NODE_DIR` from the supervisor wins on every platform (Q77/Q78).
        let sup = resolve_node_chat_dirs(&args, false, true, Some(ragon_dir.as_os_str()), None);
        assert_eq!(sup.chat_dir, Some(ragon_dir.join("bridge-telegram")));
        assert_eq!(sup.state_dir, Some(ragon_dir.join("node")));
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// Tracker #4320: a service with `--state-dir <root>/two` writes its state there, and the bridge's
    /// commands asked the folder `node`, which here says that the bridge stopped.
    #[test]
    fn the_bridges_commands_ask_the_state_folder_that_the_supervisor_names() {
        const CHILD: &str = "RAGON_TEST_NAMED_STATE_DIRS";
        if std::env::var_os(CHILD).is_some() {
            let args = ["telegram", "setup"].map(str::to_string);
            let dirs = resolve_node_chat_dirs(&args, false, true, std::env::var_os("RAGON_NODE_DIR").as_deref(), None);
            let state = dirs.state_dir.expect("a supervised node has a state folder");
            assert_eq!(ragon_chat::sidecar::sidecar_running_in_state(&state, "bridge-telegram"), Some(true), "{state:?}");
            return;
        }
        let root = std::env::temp_dir().join(format!("ragon-chat-named-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (folder, running) in [("node", false), ("two", true)] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
            let state = format!(r#"[{{"id": "bridge-telegram", "running": {running}}}]"#);
            std::fs::write(root.join(folder).join("sidecars-state.json"), state).unwrap();
        }
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "chat::tests::the_bridges_commands_ask_the_state_folder_that_the_supervisor_names", "--nocapture"])
            .env(CHILD, "1")
            .env("RAGON_NODE_DIR", &root)
            .env("RAGON_NODE_STATE_DIR", root.join("two"))
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let said = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success() && said.contains("1 passed"), "{said}{}", String::from_utf8_lossy(&child.stderr));
    }

    #[test]
    fn real_use_ragon_home_keeps_codex_home_implicit_so_windows_node_targets_programdata() {
        const CHILD_ENV: &str = "RAGON_HOME_IMPLICIT_NODE_DIRS_CHILD";
        if let Some(mode) = std::env::var_os(CHILD_ENV) {
            crate::home::use_ragon_home_for_argv(
                startup_command(),
                ["ragon", "chat", "status"],
                &|_| None,
            );
            let home = ragon_node_locator::home_dir().expect("home");
            let explicit = crate::home::has_explicit_codex_home(&home);
            let args = vec!["telegram".to_string(), "setup".to_string()];
            let dirs = resolve_node_chat_dirs(
                &args,
                true,
                explicit,
                std::env::var_os("RAGON_NODE_DIR").as_deref(),
                std::env::var_os("ProgramData").as_deref(),
            );
            if mode == "implicit" {
                assert_eq!(
                    std::env::var_os("CODEX_HOME"),
                    Some(home.join(".ragon").into_os_string()),
                    "use_ragon_home must populate default CODEX_HOME"
                );
                assert!(!explicit, "launcher-populated CODEX_HOME is not an explicit user override");
                let pd = PathBuf::from(std::env::var_os("ProgramData").unwrap());
                assert_eq!(dirs.chat_dir, Some(pd.join("Ragon/bridge-telegram")));
                assert_eq!(dirs.node_dir, Some(pd.join("Ragon")));
            } else {
                assert!(explicit, "caller-supplied CODEX_HOME must remain explicit");
                assert_eq!(dirs, NodeChatDirs::default());
            }
            std::process::exit(0);
        }

        let scratch = std::env::temp_dir().join(format!("ragon-home-win-node-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let home = scratch.join("home");
        let pd = scratch.join("ProgramData");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(pd.join("Ragon")).unwrap();
        std::fs::write(pd.join("Ragon/node-id"), "node-uuid\n").unwrap();

        // 1. Default invocation without `CODEX_HOME` or `RAGON_NODE_DIR`: `use_ragon_home` sets
        // `CODEX_HOME`, yet `chat` still targets `ProgramData\Ragon\bridge-telegram`.
        let out_implicit = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("chat::tests::real_use_ragon_home_keeps_codex_home_implicit_so_windows_node_targets_programdata")
            .arg("--nocapture")
            .env(CHILD_ENV, "implicit")
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("ProgramData", &pd)
            .env_remove("CODEX_HOME")
            .env_remove("RAGON_NODE_DIR")
            .output()
            .unwrap();
        assert!(
            out_implicit.status.success(),
            "implicit child failed: {}",
            String::from_utf8_lossy(&out_implicit.stderr)
        );

        // 2. Caller-provided `CODEX_HOME` is respected as an explicit override.
        let custom_codex = scratch.join("custom-codex-home");
        let out_explicit = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("chat::tests::real_use_ragon_home_keeps_codex_home_implicit_so_windows_node_targets_programdata")
            .arg("--nocapture")
            .env(CHILD_ENV, "explicit")
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("ProgramData", &pd)
            .env("CODEX_HOME", &custom_codex)
            .env_remove("RAGON_NODE_DIR")
            .output()
            .unwrap();
        assert!(
            out_explicit.status.success(),
            "explicit child failed: {}",
            String::from_utf8_lossy(&out_explicit.stderr)
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }
}
