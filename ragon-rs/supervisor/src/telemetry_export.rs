//! The exporter's life beside the telemetry store (specs/DREAMFERENCE_OBSERVABILITY.md O6): one run
//! of `ragon-telemetry-export`, given what the store has stored from now on. It decides by itself
//! whether anything may be sent and leaves when that changes; this module only starts it again.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, SyncSender, channel, sync_channel};

const PROGRAM: &str = "ragon-telemetry-export";
/// Beside the store's folder; the program's own `enable` writes the file.
const SETTINGS: &str = "telemetry-export/settings.json";
/// What the program is given of this process's environment: how to find the home folder and the
/// air-gap policy. No proxy and no variable of an OpenTelemetry SDK.
const ENVIRONMENT: [&str; 9] = [
    "HOME",
    "CODEX_HOME",
    "XDG_RUNTIME_DIR",
    "XDG_STATE_HOME",
    "DREAMFERENCE_CONFIG_PATH",
    "DREAMFERENCE_RAGON_AIRGAPPED",
    "USERPROFILE",
    "LOCALAPPDATA",
    "SystemRoot",
];

/// Where the program is: beside this one.
pub fn beside_this_program() -> Option<PathBuf> {
    let here = std::env::current_exe().ok()?;
    Some(here.with_file_name(format!("{PROGRAM}{}", std::env::consts::EXE_SUFFIX)))
}

/// Whether an admin has set a collector, for the store in `dir`.
pub fn collector_is_set(dir: &Path) -> bool {
    dir.parent().is_some_and(|logs| logs.join(SETTINGS).is_file())
}

/// Whether an exporter has nothing to do because the air gap was not confirmed: the program leaves the
/// first file then, and the second while it wants an answer from the next exporter, which sends nothing
/// as long as the first is there.
pub fn waits_for_the_admin(dir: &Path) -> bool {
    let there = |name: &str| dir.parent().map(|logs| logs.join("telemetry-export").join(name).try_exists());
    // One that cannot be looked at counts as there.
    let held = there("air-gap-not-confirmed").is_some_and(|found| found.unwrap_or(true));
    held && !there("air-gap-asked").is_some_and(|found| found.unwrap_or(false))
}

/// A running exporter; dropping it ends it, and with it its connection and its queue. Nothing here waits for
/// its end.
pub struct Exporter {
    child: Child,
    said: Receiver<String>,
    lines: SyncSender<Vec<String>>,
}

/// How often [`Exporter::give`] may be ahead of an exporter that does not read; each time brings no more than
/// the store's owner holds.
const AHEAD_MAX: usize = 8;

impl Exporter {
    pub fn start(program: &Path) -> Result<Exporter, String> {
        let mut command = Command::new(program);
        command
            .arg("run")
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for name in ENVIRONMENT {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        // It reads the air gap that Admin writes and, beside it, the one of this account.
        command.envs(crate::node_home::for_parts());
        // The exporter reads the switches where the supervisor does.
        if let Some(home) = ragon_log::telemetry::chosen_home() {
            command.env("CODEX_HOME", home);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("{}: {e}", program.display()))?;
        let (give, said) = channel();
        if let Some(out) = child.stdout.take() {
            std::thread::spawn(move || {
                let lines = BufReader::new(out).lines().map_while(Result::ok);
                lines.take_while(|line| give.send(line.clone()).is_ok()).count()
            });
        }
        let (lines, given) = sync_channel::<Vec<String>>(AHEAD_MAX);
        if let Some(mut to) = child.stdin.take() {
            // Ends with the program (a failed write) or with this exporter (no more lines).
            std::thread::spawn(move || {
                given.iter().flatten().take_while(|line| writeln!(to, "{line}").is_ok()).count()
            });
        }
        Ok(Exporter { child, said, lines })
    }

    /// Hands on what was stored, without waiting: an exporter that does not read loses it.
    pub fn give(&self, lines: Vec<String>) {
        if !lines.is_empty() {
            let _ = self.lines.try_send(lines);
        }
    }

    /// Ends it by force. It is gone, and reaped, once [`Exporter::running`] says so.
    pub fn end(&mut self) {
        let _ = self.child.kill();
    }

    pub fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// What it has said since the last call: its state, never a record.
    pub fn says(&self) -> impl Iterator<Item = String> + '_ {
        self.said.try_iter()
    }
}

impl Drop for Exporter {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1405: the line for the log holds no path of this machine.
    #[test]
    #[ignore = "bug #1405"]
    fn an_exporter_that_cannot_be_started_is_told_without_its_path() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("no-such-folder");
        let Err(said) = Exporter::start(&folder.join("ragon-telemetry-export")) else { panic!("it started") };
        assert!(!said.contains("no-such-folder"), "{said}");
    }
}
