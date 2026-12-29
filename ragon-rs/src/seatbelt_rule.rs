//! `ragon sandbox` on macOS: the rule that keeps a command from typing into the user's terminal.
//!
//! The command inherits the terminal, so Codex ends its Seatbelt profile with a rule against
//! `TIOCSTI`, which queues input for the shell that goes on afterwards. The sandbox language of
//! macOS 12.3 has no such name, and one unknown name refuses the whole profile (tracker #1037).
//! `sandbox-exec` is therefore asked first: where it does not know the name, nothing is started and
//! the reason is said. Any other answer keeps the rule, so nothing ever runs without it.

use std::process::Command;
use std::process::Stdio;

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";
const RULE: &str = "\n(deny file-ioctl (ioctl-command TIOCSTI))";
const UNKNOWN_NAME: &str = "unbound variable: TIOCSTI";

/// The rule to end the profile with; an error on a macOS whose sandbox does not know it.
pub fn terminal_rule() -> std::io::Result<&'static str> {
    let asked = Command::new(SANDBOX_EXEC)
        .args(["-p", &format!("(version 1)\n(allow default){RULE}"), "/usr/bin/true"])
        .stdin(Stdio::null())
        .output();
    match asked {
        Ok(answer) if !answer.status.success() && String::from_utf8_lossy(&answer.stderr).contains(UNKNOWN_NAME) => {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "the command was not started: the sandbox of this macOS cannot keep it from typing into this terminal (it does not know TIOCSTI). A newer macOS can",
            ))
        }
        _ => Ok(RULE),
    }
}
