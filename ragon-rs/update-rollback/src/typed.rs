//! The commands beside `ragon` that a person or an agent starts by hand: `ragon-search`, `ragon-fetch` and
//! `ragon-code` (§7 of the spec, tracker #1253). At an old path they are the version of the set-up, so
//! the first thing each does is to start the installed version in its place.

use crate::{Folders, Result, os, rescue};
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::Command;

/// The first thing `main` of the command `name` does. Returns when this program is the installed version
/// or rollback was never set up; otherwise the installed one has run, or one line says why nothing did.
pub fn hand_over_at_start(name: &str) {
    let Ok(folders) = Folders::here() else { return };
    let Ok(own) = std::env::current_exe() else {
        return;
    };
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if let Err(why) = hand_over_in(&folders, os::only_administrators_write, &own, &args) {
        let rescue = folders.rescue();
        eprintln!(
            "❌ {name} was not started: {}. `{} --status` says more.",
            why.trim_end_matches('.'),
            rescue.display()
        );
        std::process::exit(1);
    }
}

/// Returns when the program `own` goes on itself, or with the reason why no version may start.
pub fn hand_over_in(
    folders: &Folders,
    trusted: fn(&Path) -> Result<()>,
    own: &Path,
    args: &[OsString],
) -> Result<()> {
    // An old path is written down as text, so a path that is none cannot be one.
    let Some(own) = own.to_str() else {
        return Ok(());
    };
    let line = rescue::which(folders, trusted, own)?;
    match line.split_first() {
        Some((program, first)) if program != own => {
            let mut command = Command::new(program);
            command.args(first).args(args);
            Err(format!("{program}: {}", become_program(&mut command)))
        }
        _ => Ok(()),
    }
}

/// Returns only if the program could not be started.
#[cfg(unix)]
fn become_program(command: &mut Command) -> io::Error {
    std::os::unix::process::CommandExt::exec(command)
}

/// No Windows program can become another one: this one waits, ends the other with itself, and passes its
/// exit code on.
#[cfg(windows)]
fn become_program(command: &mut Command) -> io::Error {
    match os::end_with_this_program().and_then(|()| command.status()) {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => error,
    }
}
