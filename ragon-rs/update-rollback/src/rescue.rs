//! The program `ragon-rescue`: it finds the installations that were set up and runs [`cli`] on each.

use crate::cli::{self, Io, say};
#[cfg(target_os = "linux")]
use crate::containers;
use crate::engine::{Engine, NOT_SET_UP, OFF};
#[cfg(unix)]
use crate::entries;
#[cfg(target_os = "linux")]
use crate::machine::LOCK_PATIENCE;
use crate::machine::{Machine, PLACE, Place};
#[cfg(windows)]
use crate::{Record, State, services};
use crate::{Folders, RECORD, RECORD_MORE, Result, files, os, ours, stopping};
use std::path::Path;

/// One client-only installation of several.
const USER: &str = "--user=";
/// Which stores this version reads, and in which formats.
const STORES: &str = "--stores";
const START: &str = "--start=";
/// What `ragon-containers.service` asks for.
#[cfg(target_os = "linux")]
pub(crate) const CONTAINERS: &str = "--containers";
/// What the node's own set-up of a service asks after this was set up (`beside.rs` of ragon-supervisor).
#[cfg(windows)]
const GUARD: &str = "--guard=";
const WHICH: &str = "--which";
const WHICH_USAGE: &str = "usage: ragon-rescue --which -- <program>";

/// Run `ragon-rescue <args>` on this machine and return its exit code.
pub fn run(args: &[&str], io: &mut Io) -> i32 {
    match Folders::here() {
        #[cfg(windows)]
        Ok(folders) if args.first().is_some_and(|first| first.starts_with(START)) => {
            // Nobody sees what a service prints.
            let mut said = Vec::new();
            let mut inner = Io {
                input: &mut *io.input,
                out: &mut said,
                terminal: false,
            };
            let code = run_in(&folders, os::only_administrators_write, args, &mut inner);
            let said = String::from_utf8_lossy(&said);
            if !said.trim().is_empty() {
                os::log_error(said.trim());
                say(io, said.trim());
            }
            code
        }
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
    run_on(folders, trusted, &|machine| machine, args, io)
}

/// [`run_in`], on a machine whose services a test has replaced.
pub fn run_on(
    folders: &Folders,
    trusted: fn(&Path) -> Result<()>,
    replace: &dyn for<'a> Fn(Machine<'a>) -> Machine<'a>,
    args: &[&str],
    io: &mut Io,
) -> i32 {
    if let [first, "--", command @ ..] = args
        && let Some(service) = first.strip_prefix(START)
    {
        return start(folders, trusted, service, command).unwrap_or_else(|why| {
            say(io, &why);
            1
        });
    }
    // An updater asks the program of the new release this.
    if args == [STORES] {
        say(io, &serde_json::json!(crate::known_stores()).to_string());
        return 0;
    }
    if let [WHICH, rest @ ..] = args {
        let ["--", program] = rest else {
            say(io, WHICH_USAGE);
            return 2;
        };
        let (line, code) = match which(folders, trusted, program) {
            Ok(command) => (serde_json::json!(command).to_string(), 0),
            Err(why) => (why, 1),
        };
        say(io, &line);
        return code;
    }
    #[cfg(target_os = "linux")]
    if args == [CONTAINERS] {
        return match start_containers(folders, trusted, replace) {
            Ok(()) => 0,
            Err(why) => {
                say(io, &why);
                1
            }
        };
    }
    #[cfg(windows)]
    if let [arg] = args
        && let Some(service) = arg.strip_prefix(GUARD)
    {
        return match guard_service(folders, trusted, replace, service) {
            Ok(()) => 0,
            Err(why) => {
                say(io, &why);
                1
            }
        };
    }
    let user = args.iter().find_map(|arg| arg.strip_prefix(USER));
    let args: Vec<&str> = args
        .iter()
        .copied()
        .filter(|arg| !arg.starts_with(USER))
        .collect();
    let mut found = match folders.installations(RECORD) {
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
    let mut undone = 0;
    let count = found.len();
    for state in found {
        // The files too: a user's own file stays theirs in a folder that was closed later.
        let read = trusted_place(folders, trusted, &state, &state.join(RECORD));
        let asked = read.map(|place| {
            if args != ["--resume"] {
                return (
                    String::new(),
                    one(folders, trusted, replace, &place, &args, io),
                );
            }
            // It asks nothing, and says what it did at the end.
            let mut said = Vec::new();
            let mut inner = Io {
                input: &mut *io.input,
                out: &mut said,
                terminal: false,
            };
            let failed = one(folders, trusted, replace, &place, &args, &mut inner);
            (String::from_utf8_lossy(&said).trim().into(), failed)
        });
        let is_refused = match &asked {
            Ok((line, _)) => [NOT_SET_UP, OFF].contains(&line.as_str()),
            Err(_) => true,
        };
        // Its undo has ended since it was found.
        if is_refused && files::is_gone(&state.join(RECORD)) {
            undone += 1;
            continue;
        }
        let (line, failed) = asked.unwrap_or_else(|why| (why, 1));
        if !line.is_empty() {
            say(io, &line);
        }
        code = code.max(failed);
    }
    if undone == count {
        say(io, NOT_SET_UP);
        return 1;
    }
    code
}

fn one(
    folders: &Folders,
    trusted: fn(&Path) -> Result<()>,
    replace: &dyn for<'a> Fn(Machine<'a>) -> Machine<'a>,
    place: &Place,
    args: &[&str],
    io: &mut Io,
) -> i32 {
    let layout = place.layout(folders);
    let mut engine = Engine {
        layout: &layout,
        host: &mut replace(Machine {
            trusted,
            ..Machine::new(folders, place)
        }),
        enabled: place.enabled(),
    };
    cli::run(args, &mut engine, "ragon-rescue", io)
}

/// `--containers`: see [`Machine::start_containers_locked`]. Another run can finish the undo of an
/// installation at any time until the lock is held, and the saved list goes with it. So the list is looked
/// at and checked only then, and one that is gone means that nothing is left to do.
#[cfg(target_os = "linux")]
fn start_containers(
    folders: &Folders,
    trusted: fn(&Path) -> Result<()>,
    replace: &dyn for<'a> Fn(Machine<'a>) -> Machine<'a>,
) -> Result<()> {
    for state in folders.installations(containers::SAVED)? {
        // First the folder, which no undo removes: the lock is made and written in it.
        trusted(&state)?;
        let lock = state.join(containers::LOCK);
        let mut held = files::wait(&lock, LOCK_PATIENCE)?;
        let saved = state.join(containers::SAVED);
        if files::is_gone(&saved) {
            continue;
        }
        // The files too: a user's own file stays theirs in a folder that was closed later.
        [saved, state.join(PLACE)]
            .iter()
            .try_for_each(|path| trusted(path))?;
        let wanted = state.join(containers::launch::WANTED);
        if !files::is_gone(&wanted) {
            trusted(&wanted)?;
        }
        let place = Place::read(&state)?;
        held.sign(&lock)?;
        let machine = Machine {
            trusted,
            ..Machine::new(folders, &place)
        };
        replace(machine).start_containers_locked()?;
    }
    Ok(())
}

/// `--guard=<service>`: a service that was made after the set-up starts through its guard as well. Without
/// that it would start one version for ever, and no update or rollback would run beside it.
#[cfg(windows)]
fn guard_service(
    folders: &Folders,
    trusted: fn(&Path) -> Result<()>,
    replace: &dyn for<'a> Fn(Machine<'a>) -> Machine<'a>,
    service: &str,
) -> Result<()> {
    let found = folders.installations(RECORD)?;
    if found.is_empty() {
        return Err(NOT_SET_UP.into());
    }
    for state in found {
        trusted(&state)?;
        let place = trusted_place(folders, trusted, &state, &state.join(RECORD))?;
        let layout = place.layout(folders);
        let machine = replace(Machine {
            trusted,
            ..Machine::new(folders, &place)
        });
        let _locks = [
            files::lock(&layout.lock())?,
            files::lock(&layout.install_lock)?,
        ];
        // Read under the locks: no update, rollback or undo is under way, and none begins.
        let record = Record::read(&layout)?.ok_or(NOT_SET_UP)?;
        if !matches!(record.state, State::Stable | State::Adopting) {
            return Err("an update or rollback is unfinished; run ragon-rescue --resume first. Nothing was changed.".into());
        }
        if machine.guard_one(service)? {
            return Ok(());
        }
    }
    Err(format!("the service {service} starts no installed program"))
}

/// `--which -- <program>`: the command line that starts the installed version of the program at an old
/// path, for one that a person starts: `ragon-admin`, the desktop app or a command of
/// [`crate::hand_over_at_start`]. It changes nothing and takes no lock. A program of no old path is its
/// own answer, and so is every program without a record, also when an undo removes that meanwhile.
///
/// On Windows every user may create the state folder, so there an installation that a user could have
/// written does not count, as in [`crate::ignored`]. Elsewhere only root makes the folder, and it is an
/// error. The file beside the record is one everywhere: without it nobody knows what an installation that
/// counts would start (tracker #1867).
pub(crate) fn which(
    folders: &Folders,
    trusted: fn(&Path) -> Result<()>,
    program: &str,
) -> Result<Vec<String>> {
    if cfg!(windows) && folders.state.exists() && trusted(&folders.state).is_err() {
        return Ok(vec![program.into()]);
    }
    for state in folders.installations(RECORD)? {
        if cfg!(windows) && is_open(folders, trusted, &state) {
            continue;
        }
        let place = trusted_place(folders, trusted, &state, &state.join(RECORD));
        let found = place.and_then(|place| {
            let layout = place.layout(folders);
            #[cfg(unix)]
            return entries::installed(&layout, program);
            #[cfg(windows)]
            services::installed(&layout, program)
        });
        let command = match found {
            Ok(Some(command)) => command,
            Ok(None) => continue,
            Err(_) if files::is_gone(&state.join(RECORD)) => continue,
            Err(why) => return Err(why),
        };
        let missing = command.iter().find(|word| {
            // The rest of a script's first line is no path.
            word.starts_with(&*folders.generations.to_string_lossy()) && !Path::new(word).is_file()
        });
        return match missing {
            Some(word) => Err(format!("{word} is missing")),
            None => Ok(command),
        };
    }
    Ok(vec![program.into()])
}

/// Whether a user could have written the record in the folder `state`, the place beside it or the kept
/// versions. The place is read only if not, and one that cannot be read is for [`trusted_place`] to name.
fn is_open(folders: &Folders, trusted: fn(&Path) -> Result<()>, state: &Path) -> bool {
    let is_open = |path: &Path| !files::is_gone(path) && trusted(path).is_err();
    let [record, place] = [RECORD, PLACE].map(|name| state.join(name));
    [state, &record, &place, &folders.generations]
        .into_iter()
        .any(is_open)
        || Place::read(state).is_ok_and(|place| is_open(&place.layout(folders).generations))
}

/// The place in the folder `state`, if only administrators can write `record`, the place and the kept
/// versions. A client alone has its versions in a folder of its own, which the place names.
fn trusted_place(
    folders: &Folders,
    trusted: fn(&Path) -> Result<()>,
    state: &Path,
    record: &Path,
) -> Result<Place> {
    for path in [record, &state.join(PLACE), &folders.generations] {
        trusted(path)?;
    }
    let more = state.join(RECORD_MORE);
    if !files::is_gone(&more) {
        trusted(&more)?;
    }
    let place = Place::read(state)?;
    let kept = place.layout(folders).generations;
    if !files::is_gone(&kept) {
        trusted(&kept)?;
    }
    Ok(place)
}

/// `--start=<service> -- <command line>`: what a guarded service entry runs, in the account of its
/// service. On Windows it returns when the service has ended, with its exit code; elsewhere only if
/// nothing was started.
fn start(
    folders: &Folders,
    trusted: fn(&Path) -> Result<()>,
    service: &str,
    args: &[&str],
) -> Result<i32> {
    let lock = format!("services/{service}.lock");
    let found = folders.installations(&lock)?;
    let state = found
        .first()
        .ok_or_else(|| format!("{service} was not started: {NOT_SET_UP}"))?;
    let layout = trusted_place(folders, trusted, state, state)?.layout(folders);
    // The lock and the admission lie in it, and the second says which version may start.
    trusted(&state.join("services"))?;
    ours::check(&stopping::admission(&layout), &trusted)?;
    #[cfg(unix)]
    return Err(entries::start(&layout, service, args));
    #[cfg(windows)]
    services::start(&layout, service, args)
}
