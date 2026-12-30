//! `ragon automations …`: scheduled automations CLI (`specs/DREAMFERENCE_RAGON_AUTOMATIONS.md`
//! §1.4, §3.3, §4.1, §4.2, §6.3).
//!
//! The implementation lives in `ragon-rs/automations-cli` (`ragon-automations`, installed beside
//! `ragon` and never looked up on `PATH`). Help and usage checks answer directly when the binary
//! is not yet built.

use std::path::PathBuf;

pub const USAGE: &str = "\
Usage: ragon automations <command> [options]

Commands:
  list [--json]
      List automations (active, paused, invalid, foreign) and their next due times.
  show <id> [--json]
      Show an automation's definition, sidecar settings, next runs and recent history.
  add --name <name> --rrule <rrule> --cwd <dir> [--cwd <dir> ...]
      [--worktree | --local] [--model <id>] [--effort <level>]
      (--prompt-file <path> | --prompt <text>) [--id <id>] [--paused]
      [--node <primary>] [--notify <findings|always|never>]
      [--catch-up <once|skip>] [--catch-up-hours <hours>]
      [--max-minutes <1..90>] [--json]
      Create a standalone scheduled automation.
  edit <id>
      Open the automation's TOML in $VISUAL / $EDITOR and validate on close.
  pause <id> [--json]
      Pause an automation.
  resume <id> [--json]
      Resume a paused automation (without catching up missed times).
  run <id> [--json]
      Trigger an immediate run of an automation.
  rm <id> [--json]
      Move an automation and its sidecar to ~/.ragon/automations-trash/ (kept 30 days).
  import [--from <codex-home>] [--json]
      Import automations from ~/.codex/automations as PAUSED without touching originals.
  doctor [--json]
      Report the age of the scheduler's last tick, invalid files, requirements and blockers.
  enable [--dry-run]
      On Linux, keep the scheduler running as a systemd user unit without `ragon web`.
      Off unless `automations_wave2 = true` under [features].
";

/// Resolves `ragon-automations` beside `ragon` or under `~/.local/share/dreamference/ragon/bin`,
/// never from `PATH`.
pub fn binary() -> Option<PathBuf> {
    if let Some(override_path) = std::env::var_os("RAGON_AUTOMATIONS_BIN")
        && !override_path.is_empty()
    {
        let path = ragon_safegit::programs::chosen(&override_path, std::path::Path::new(".")).ok()?;
        return ragon_automations_sched::host::runner_is_executable(&path).then_some(path);
    }
    let name = if cfg!(windows) { "ragon-automations.exe" } else { "ragon-automations" };
    if let Ok(exe) = std::env::current_exe() {
        let resolved = std::fs::canonicalize(&exe).unwrap_or(exe);
        if let Some(dir) = resolved.parent() {
            let beside = dir.join(name);
            if ragon_automations_sched::host::runner_is_executable(&beside) {
                return Some(beside);
            }
        }
    }
    ragon_node_locator::home_dir()
        .map(|home| home.join(".local/share/dreamference/ragon/bin").join(name))
        .filter(|path| ragon_automations_sched::host::runner_is_executable(path))
}

/// Whether `args` names a subcommand that dispatches to the installed `ragon-automations` sibling
/// (when `RAGON_AUTOMATIONS_BIN` is not explicitly set).
pub fn needs_installed_binary(args: &[String]) -> bool {
    if std::env::var_os("RAGON_AUTOMATIONS_BIN").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    matches!(
        args.first().map(String::as_str),
        Some(
            "list"
                | "show"
                | "add"
                | "edit"
                | "pause"
                | "resume"
                | "run"
                | "rm"
                | "import"
                | "doctor"
                | "serve"
                | "run-one"
                | "enable"
        )
    )
}

/// Runs `ragon automations <args>`, returning the exit code.
pub fn run_cli(args: &[String]) -> i32 {
    let Some(first) = args.first().map(String::as_str) else {
        eprint!("{USAGE}");
        return 2;
    };
    if matches!(first, "help" | "--help" | "-h") {
        if args.len() == 1 {
            print!("{USAGE}");
            return 0;
        }
        eprintln!("ragon automations: unexpected argument `{}`\n\n{USAGE}", args[1]);
        return 2;
    }
    let Some(program) = binary() else {
        if !matches!(
            first,
            "list" | "show" | "add" | "edit" | "pause" | "resume" | "run" | "rm" | "import" | "doctor" | "serve" | "run-one" | "enable"
        ) {
            eprintln!("ragon automations: unknown command `{first}`\n\n{USAGE}");
            return 2;
        }
        if cfg!(target_os = "linux") {
            eprintln!("ragon automations: `ragon-automations` is not installed beside `ragon`.");
        } else {
            eprintln!("ragon automations: the scheduled automations CLI is available only on Linux.");
        }
        return 1;
    };
    match ragon_safegit::programs::given(&program).and_then(|mut command| command.args(args).status()) {
        Ok(status) => status.code().unwrap_or(1),
        Err(err) => {
            eprintln!("ragon automations: could not run `{}`: {err}", program.display());
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn help_and_missing_subcommand_exit_with_expected_codes() {
        assert_eq!(run_cli(&[]), 2);
        assert_eq!(run_cli(&words(&["--help"])), 0);
        assert_eq!(run_cli(&words(&["help"])), 0);
        assert_eq!(run_cli(&words(&["help", "extra"])), 2);
        assert_eq!(run_cli(&words(&["unknown-subcommand"])), 2);
    }

    #[test]
    fn needs_installed_binary_matches_known_subcommands_only() {
        assert!(!needs_installed_binary(&[]));
        assert!(!needs_installed_binary(&words(&["--help"])));
        assert!(!needs_installed_binary(&words(&["help"])));
        assert!(!needs_installed_binary(&words(&["unknown-subcommand"])));
        for known in [
            "list", "show", "add", "edit", "pause", "resume", "run", "rm", "import", "doctor",
            "serve", "run-one", "enable",
        ] {
            assert!(needs_installed_binary(&words(&[known])), "{known}");
        }
    }
}
