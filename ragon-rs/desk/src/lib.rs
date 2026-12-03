//! Subcommand dispatch for desk work.

/// Runs a desk subcommand with the arguments following `ragon desk`.
pub fn run(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        _ => {
            eprintln!("Usage: ragon desk <subcommand>");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_and_unknown_subcommands_exit_with_usage_error() {
        assert_eq!(run(&[]), 2);
        assert_eq!(run(&["unknown".into()]), 2);
    }
}
