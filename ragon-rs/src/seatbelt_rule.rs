//! `ragon sandbox` on macOS: the rule that keeps a command from typing into the user's terminal.
//!
//! The command inherits the terminal, so Codex ends its Seatbelt profile with a rule against
//! `TIOCSTI`, which queues input for the shell that goes on afterwards. The sandbox language of
//! macOS 12.3 has no such name, and one unknown name refuses the whole profile: no command ran at
//! all (tracker #1037). `sandbox-exec` is therefore asked first. The rule is left out only when it
//! answers that it does not know the name, and that is said; any other answer keeps the rule.

use std::process::Command;
use std::process::Stdio;

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";
const RULE: &str = "\n(deny file-ioctl (ioctl-command TIOCSTI))";
const UNKNOWN_NAME: &str = "unbound variable: TIOCSTI";

/// The rule to end the profile with; empty on a macOS whose sandbox does not know it.
pub fn terminal_input() -> &'static str {
    let asked = Command::new(SANDBOX_EXEC)
        .args(["-p", &format!("(version 1)\n(allow default){RULE}"), "/usr/bin/true"])
        .stdin(Stdio::null())
        .output();
    match asked {
        Ok(answer) if !answer.status.success() && String::from_utf8_lossy(&answer.stderr).contains(UNKNOWN_NAME) => {
            eprintln!(
                "⚠️ This macOS cannot keep a sandboxed command from typing into this terminal: its sandbox does not know TIOCSTI. The other rules of the sandbox hold."
            );
            ""
        }
        _ => RULE,
    }
}
