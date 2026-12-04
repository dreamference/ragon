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
    home: &Path,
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
    if words.get(index).map(String::as_str) != Some("chat") {
        return None;
    }
    ragon_chat::check_primary_role(&words[index + 1..], home, browse).err()
}

/// Refuses `ragon chat start|serve|<adapter> setup` on a secondary at the very start of `main()`,
/// before `~/.ragon` creation, `.codex` migration, `arg0`, or `CODEX_HOME` validation.
pub fn exit_if_secondary_bridge_argv<I, S>(command: clap::Command, argv: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    exit_if_secondary_bridge_argv_with_browse(command, argv, &|id| {
        crate::node::browse_name_by_id(id, std::time::Duration::from_secs(2))
    });
}

fn exit_if_secondary_bridge_argv_with_browse<I, S>(
    command: clap::Command,
    argv: I,
    browse: &(dyn Fn(&str) -> Option<String> + Sync),
) where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let Some(home) = ragon_node_locator::home_dir() else {
        return;
    };
    if let Some(refusal) = secondary_refusal_for_argv(command, argv, &home, browse) {
        eprintln!("{refusal}");
        std::process::exit(2);
    }
}

/// `ragon chat …` from a shell. Returns the exit code.
pub async fn run_cli(args: &[String]) -> i32 {
    if args.first().map(String::as_str) == Some("repos") {
        return run_repos_cli(args);
    }
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        eprintln!("HOME is not set.");
        return 1;
    };
    if let Err(refusal) = ragon_chat::check_primary_role(args, &home, &|id| {
        crate::node::browse_name_by_id(id, std::time::Duration::from_secs(2))
    }) {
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
    let accounts = node_accounts(args).await;
    ragon_chat::run_cli(args, ragon_chat::Environment { codex_home, home, ragon, accounts }).await
}

/// Seconds `serve` keeps asking a gate that does not answer: the bridge's unit may start before it.
const SERVE_ASK_FOR_S: u64 = 30;

/// What the node's gate says of accounts (`auth::gate_accounts`), for the subcommands that depend
/// on it: `serve` and the local `pair` codes. `None` when it never answered; the bridge then goes
/// by its folder and changes nothing in it.
async fn node_accounts(args: &[String]) -> Option<bool> {
    let serve = args.first().map(String::as_str) == Some("serve");
    let pair = matches!(args.first().map(String::as_str), Some("telegram" | "discord")) && args.get(1).map(String::as_str) == Some("pair");
    if !serve && !pair {
        return None;
    }
    let until = std::time::Instant::now() + std::time::Duration::from_secs(if serve { SERVE_ASK_FOR_S } else { 0 });
    loop {
        let host = tokio::time::timeout(std::time::Duration::from_secs(15), crate::node::resolve_host(false)).await;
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

#[cfg(test)]
mod tests {
    use super::*;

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
                secondary_refusal_for_argv(startup_command(), argv, &home, &|_| Some("primary-box".to_string())),
                Some(format!(
                    "Phone bridges run only on the primary node, primary-box; run `{rendered}` there."
                ))
            );
            assert_eq!(
                secondary_refusal_for_argv(startup_command(), argv, &home, &|_| None),
                Some(format!(
                    "Phone bridges run only on the primary node, node-7c1e0c7a; run `{rendered}` there."
                ))
            );
        }
        assert!(!home.join(".ragon").exists());
        assert_eq!(
            secondary_refusal_for_argv(startup_command(), &["ragon", "chat", "status"], &home, &|_| panic!("no browse")),
            None
        );
        assert_eq!(
            secondary_refusal_for_argv(startup_command(), &["ragon", "chat", "stop"], &home, &|_| panic!("no browse")),
            None
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn real_use_ragon_home_exits_2_on_secondary_chat_without_touching_disk_or_codex_home() {
        const CHILD_ENV: &str = "RAGON_HOME_STARTUP_REFUSAL_CHILD";
        if let Ok(home_str) = std::env::var(CHILD_ENV) {
            // Point HOME at the scratch secondary home and CODEX_HOME at a relative path that
            // `find_codex_home()` would reject if reached.
            assert!(!home_str.is_empty());
            crate::home::use_ragon_home_with_guard(|| {
                exit_if_secondary_bridge_argv_with_browse(
                    startup_command(),
                    ["ragon", "chat", "start"],
                    &|_| Some("Test Primary".to_string()),
                )
            });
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

        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("chat::tests::real_use_ragon_home_exits_2_on_secondary_chat_without_touching_disk_or_codex_home")
            .arg("--nocapture")
            .env(CHILD_ENV, &home)
            .env("HOME", &home)
            .env("CODEX_HOME", "relative-invalid-codex-home")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "Phone bridges run only on the primary node, Test Primary; run `ragon chat start` there.\n"
        );
        assert!(!home.join(".ragon").exists());
        let _ = std::fs::remove_dir_all(&scratch);
    }
}
