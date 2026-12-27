//! `ragon monitor …`: the session monitor (specs/DREAMFERENCE_RAGON_CLAUDE_PLUGIN.md Part B).
//! The commands are the `ragon-monitor` crate's (`monitor/src/cli.rs`); this module only tells it how
//! its timer starts it again: as this `ragon` with `monitor` in front of the command.

/// `ragon monitor …` from a shell or the timer. Returns the exit code.
pub fn run_cli(args: &[String]) -> i32 {
    match std::env::current_exe() {
        Ok(exe) => ragon_monitor::cli::run(args, &[exe.to_string_lossy().into_owned(), "monitor".to_string()]),
        Err(error) => {
            eprintln!("ragon monitor: this program's own path is unknown: {error}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wrapper_passes_the_exit_code_of_the_crate_through() {
        assert_eq!(run_cli(&["--help".to_string()]), 0, "help succeeds");
        assert_eq!(run_cli(&["help".to_string()]), 0);
    }
}
