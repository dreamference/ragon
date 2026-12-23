//! The program `ragon-rescue`: it finds the installations that were set up and runs [`cli`] on each.

use crate::cli::{self, Io, say};
use crate::engine::{Engine, NOT_SET_UP};
use crate::files::at;
use crate::machine::{Machine, PLACE, Place};
use crate::{Folders, Layout, RECORD, Result, os};
use std::fs;
use std::path::{Path, PathBuf};

/// One client-only installation of several.
const USER: &str = "--user=";

/// Run `ragon-rescue <args>` on this Mac or Windows machine and return its exit code.
pub fn run(args: &[&str], io: &mut Io) -> i32 {
    match Folders::here() {
        Ok(folders) => run_in(&folders, os::only_administrators_write, args, io),
        Err(why) => {
            say(io, &why);
            1
        }
    }
}

/// `trusted` says whether nobody but an administrator can change a folder: this program runs as root or
/// SYSTEM and does what the files there say.
pub fn run_in(
    folders: &Folders,
    trusted: fn(&Path) -> Result<()>,
    args: &[&str],
    io: &mut Io,
) -> i32 {
    let user = args.iter().find_map(|arg| arg.strip_prefix(USER));
    let args: Vec<&str> = args
        .iter()
        .copied()
        .filter(|arg| !arg.starts_with(USER))
        .collect();
    let mut found = match installations(folders) {
        Ok(found) => found,
        Err(why) => {
            say(io, &why);
            return 1;
        }
    };
    if let Some(user) = user {
        found.retain(|state| state.file_name().is_some_and(|name| name == user));
    }
    match found.len() {
        0 => {
            say(io, NOT_SET_UP);
            return 1;
        }
        // The boot job finishes whatever is unfinished; a person says which one they mean.
        count if count > 1 && args != ["--resume"] => {
            let users: Vec<String> = found
                .iter()
                .filter_map(|state| Some(format!("{USER}{}", state.file_name()?.to_str()?)))
                .collect();
            say(
                io,
                &format!(
                    "Several installations are set up here. Add one of: {}",
                    users.join(" ")
                ),
            );
            return 2;
        }
        _ => {}
    }
    let mut code = 0;
    for state in found {
        // The files too: a user's own file stays theirs in a folder that was closed later.
        let read = [
            state.join(RECORD),
            state.join(PLACE),
            folders.generations.clone(),
        ]
        .iter()
        .try_for_each(|path| trusted(path))
        .and_then(|()| Place::read(&state));
        code = code.max(match read {
            Ok(place) => one(folders, trusted, &place, &args, io),
            Err(why) => {
                say(io, &why);
                1
            }
        });
    }
    code
}

fn one(
    folders: &Folders,
    trusted: fn(&Path) -> Result<()>,
    place: &Place,
    args: &[&str],
    io: &mut Io,
) -> i32 {
    let layout = place.layout(folders);
    let mut engine = Engine {
        layout: &layout,
        host: &mut Machine {
            trusted,
            ..Machine::new(folders, place)
        },
        enabled: place.enabled(),
    };
    cli::run(args, &mut engine, "ragon-rescue", io)
}

/// The folders with a record: the machine's own, or one for each user with a client alone.
fn installations(folders: &Folders) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    if Layout::has_record(&folders.state) {
        found.push(folders.state.clone());
    }
    match fs::read_dir(&folders.state) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(at(&folders.state, error)),
        Ok(items) => {
            for item in items {
                let path = item.map_err(|error| at(&folders.state, error))?.path();
                if path.is_dir() && Layout::has_record(&path) {
                    found.push(path);
                }
            }
        }
    }
    found.sort();
    Ok(found)
}
