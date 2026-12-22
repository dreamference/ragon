#[derive(Debug)]
pub(crate) enum ArgumentError {
    UnknownCommand,
    Invalid(String),
}

/// Checks a Signal subcommand and its arguments before the CLI dispatches it.
pub(crate) fn validate_arguments(command: &str, rest: &[String]) -> Result<(), ArgumentError> {
    let (switches, valued): (&[&str], &[&str]) = match command {
        "sidecar" => (&[], &["--state", "--port"]),
        "serve" => (&[], &["--state", "--runtime"]),
        "init" => (
            &["--linked", "--vision"],
            &[
                "--state",
                "--account",
                "--signal-cli",
                "--own-uuid",
                "--own-device",
                "--port",
                "--node",
                "--version",
                "--instance",
                "--user",
                "--env",
            ],
        ),
        "retool" => (&[], &["--state", "--signal-cli", "--version", "--env"]),
        "pair" => (&[], &["--state", "--code", "--port", "--device"]),
        "bind" | "trust-owner" | "account" | "account-bind" | "account-unbind"
        | "forget-cookie" | "credential" => (&[], &["--state"]),
        "migrate" => (&["--dry-run"], &["--name", "--account", "--port", "--wait"]),
        "probe" | "set-port" => (&[], &["--state", "--port"]),
        "verify-signal-cli" => (&[], &["--file", "--signature"]),
        "trust" | "start" | "stop" | "unit" => (&[], &["--name"]),
        "delivery" => (&[], &["--name"]),
        "delivery-set" => (&[], &["--state"]),
        "group" => (&[], &["--name", "--label"]),
        "group-set" => (&["--confirmed"], &["--state", "--label"]),
        "status" => (&[], &["--name", "--runtime"]),
        "remove" => (&["--dry-run"], &["--name"]),
        "setup" => (
            &["--dry-run", "--refresh", "--voice"],
            &["--name", "--number", "--port"],
        ),
        _ => return Err(ArgumentError::UnknownCommand),
    };
    let mut words = rest.iter();
    while let Some(word) = words.next() {
        if valued.contains(&word.as_str()) {
            if words.next().is_none() {
                return Err(ArgumentError::Invalid(format!(
                    "`ragon signal {command} {word}` needs a value"
                )));
            }
        } else if !switches.contains(&word.as_str())
            && !((command.starts_with("delivery") || command.starts_with("group"))
                && !word.starts_with("--"))
        {
            return Err(ArgumentError::Invalid(format!(
                "`ragon signal {command}` takes no `{word}`"
            )));
        }
    }
    Ok(())
}
