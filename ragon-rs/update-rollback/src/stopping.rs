//! What an update or a rollback needs while it stops and starts the services of a Mac or of Windows (§7
//! of the spec): the list of what it stopped, the generation that may start meanwhile, and what would be
//! lost by a stop. How services run is in `launchd.rs` and in `manager.rs`.
//!
//! Between the stop and the new record every guarded entry refuses, whoever starts it. The services of
//! the version under test start through the same entries, so [`admit`] writes down that one generation,
//! and that counts for as long as this program lives.

use crate::files::{self, at};
use crate::record::{Entry, Record, State, entry};
use crate::{Layout, Result, os};
use std::fs::{self, File};
use std::iter::successors;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// No program needs longer to say its version.
const ANSWER: Duration = Duration::from_secs(30);
/// Programs of the client or of the desktop app; the node's own are services.
pub(crate) const SESSIONS: [&str; 2] = ["client", "app"];

fn list(layout: &Layout) -> PathBuf {
    layout.state.join("services").join("stopped.json")
}

pub(crate) fn admission(layout: &Layout) -> PathBuf {
    layout.state.join("services").join("admitted")
}

/// The services that were stopped and have to run again; `None` when nothing was.
pub(crate) fn stopped(layout: &Layout) -> Result<Option<Vec<String>>> {
    let path = list(layout);
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| at(&path, error)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(at(&path, error)),
    }
}

/// Written before the first stop, because only what is on the list is started again. After an
/// interruption the earlier list still counts.
pub(crate) fn will_stop(layout: &Layout, running: Vec<String>) -> Result<()> {
    let mut names = stopped(layout)?.unwrap_or_default();
    for name in running {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let list = list(layout);
    let folder = list.parent().unwrap_or(&layout.state);
    files::make_folder(folder).map_err(|error| at(folder, error))?;
    let bytes = serde_json::to_vec(&names).map_err(|error| error.to_string())?;
    files::atomic_write(&list, &bytes).map_err(|error| at(&list, error))
}

/// Lets the guarded entries start the generation `folder`, for as long as the returned file is open. A
/// new file every time: nobody can hold it already.
pub(crate) fn admit(layout: &Layout, folder: &Path) -> Result<File> {
    let path = admission(layout);
    let write = || {
        let new = path.with_extension("new");
        files::make_folder(path.parent().unwrap_or(&path))?;
        match fs::remove_file(&new) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let id = folder.file_name().unwrap_or_default();
        let file = os::write_held(&new, id.as_encoded_bytes())?;
        os::publish(&new)?;
        os::rename(&new, &path)?;
        Ok(file)
    };
    write().map_err(|error| at(&path, error))
}

/// The generation that an update or a rollback is testing right now, for a guarded entry. `None` when
/// the program that admitted it is gone.
pub(crate) fn admitted(layout: &Layout) -> Option<PathBuf> {
    let record = Record::read(layout).ok()??;
    if !matches!(record.state, State::Held | State::Checking) {
        return None;
    }
    let id = os::read_held(&admission(layout)).ok()??;
    [Some(record.installed), record.target]
        .into_iter()
        .flatten()
        .find(|generation| generation.id == id)
        .map(|generation| layout.generation(&generation.id))
}

/// What the guarded entry of a service starts; `saved` is where its own command line is written down. `None`
/// when the set-up was undone: the program is at its old path, which never changed.
pub(crate) fn to_start(layout: &Layout, saved: &Path) -> Result<Option<Entry>> {
    to_start_by(layout, saved, || {
        // Without an entry this start can be part of the update or rollback that is unfinished.
        entry(layout).or_else(|why| admitted(layout).map(Entry::Generation).ok_or(why))
    })
}

fn to_start_by(
    layout: &Layout,
    saved: &Path,
    entry: impl FnOnce() -> Result<Entry>,
) -> Result<Option<Entry>> {
    // Only "not found" counts. The record goes last, so it is looked at last.
    let undone = || files::is_gone(saved) && files::is_gone(&layout.record());
    if undone() {
        return Ok(None);
    }
    match entry() {
        // The undo can end between the look and the reading of the record.
        Err(_) if undone() => Ok(None),
        entry => entry.map(Some),
    }
}

/// The record is settled: every entry asks it again.
pub(crate) fn open(layout: &Layout) {
    // Neither counts without an unfinished record, and the next stop writes both again.
    let _ = files::forget(&admission(layout));
    let _ = files::forget(&list(layout));
}

/// The service runs the model server, and the queue of jobs.
pub(crate) fn is_node(args: &[String]) -> bool {
    args.windows(2).any(|two| two == ["server", "run"])
}

/// The question whether the node works, from its own command line.
pub(crate) fn status_of_node(mut args: Vec<String>) -> Command {
    if let Some(at) = args.windows(2).position(|two| two == ["server", "run"]) {
        args[at + 1] = "status".into();
        // What follows is the command line of the engine.
        let end = args.iter().position(|arg| arg == "--");
        args.truncate(end.unwrap_or(args.len()));
    }
    let mut command = Command::new(&args[0]);
    command.args(&args[1..]);
    command
}

/// Names a job of the node with this command line that a stop would end.
pub(crate) fn no_job(args: &[String]) -> Result<()> {
    let option = args.iter().position(|arg| arg == "--jobs-dir");
    let folder = option.and_then(|at| args.get(at + 1));
    match folder.map(|folder| unfinished_job(Path::new(folder))) {
        None => Ok(()),
        Some(Ok(None)) => Ok(()),
        Some(Ok(Some(job))) => Err(format!(
            "The job {job} is running or queued on this node; try again when it has finished. Nothing was changed."
        )),
        Some(Err(why)) => Err(why),
    }
}

/// Names a session of a person that a stop would end. `services` are the processes of the services: what
/// one started ends with it. `agents` are other processes that a service manager starts again, each with what
/// to do about it. `part` says to which part of a version a program belongs.
pub(crate) fn no_session(
    services: &[u32],
    agents: &[(u32, String)],
    part: impl Fn(&Path) -> Option<Part>,
    programs: &[os::Program],
    this: u32,
) -> Result<()> {
    let find = |id: u32| programs.iter().find(|program| program.id == id);
    let session = |program: &os::Program| {
        if program
            .path
            .file_stem()
            .is_some_and(|name| name == "ragon-rescue")
        {
            return None;
        }
        part(&program.path).filter(|part| SESSIONS.contains(&part.name.as_str()))
    };
    // On Windows the program at the old path waits for the installed one that it started, which is this.
    let own = find(this);
    let waits = |program: &os::Program| {
        own.is_some_and(|own| {
            own.parent == program.id
                && session(own).is_some_and(|part| part.kept)
                && session(program).is_some_and(|part| !part.kept)
        })
    };
    for program in programs {
        if program.id == this || session(program).is_none() || waits(program) {
            continue;
        }
        let above = |id: &u32| find(*id).map(|program| program.parent);
        let line: Vec<u32> = successors(Some(program.id), above).take(64).collect();
        if !line.iter().any(|id| services.contains(id)) {
            let agent = agents.iter().find(|(id, _)| line.contains(id));
            return Err(format!(
                "{} is running (process {}); {}. Nothing was changed.",
                program.path.display(),
                program.id,
                agent.map_or("close it first", |(_, why)| why.as_str())
            ));
        }
    }
    Ok(())
}

/// Where a program is: the part of a version, and whether that version is a kept one or at the old paths.
pub(crate) struct Part {
    pub name: String,
    pub kept: bool,
}

fn unfinished_job(folder: &Path) -> Result<Option<String>> {
    let items = match fs::read_dir(folder) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        items => items.map_err(|error| at(folder, error))?,
    };
    for item in items {
        let item = item.map_err(|error| at(folder, error))?;
        let path = item.path().join("record.json");
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            // The repositories are beside the jobs.
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                continue;
            }
            Err(error) => return Err(at(&path, error)),
        };
        let job: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|error| at(&path, error))?;
        if matches!(job["status"].as_str(), Some("running" | "queued")) {
            return Ok(Some(item.file_name().to_string_lossy().into_owned()));
        }
    }
    Ok(None)
}

/// The program ends with success, and soon.
pub(crate) fn answers(command: &mut Command) -> Result<()> {
    let name = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("{name} did not start: {error}"))?;
    let end = Instant::now() + ANSWER;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("{name} failed: {status}")),
            Ok(None) if Instant::now() < end => sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{name} did not answer"));
            }
        }
    }
}

pub(crate) fn wait(patience: Duration, mut done: impl FnMut() -> Result<()>) -> Result<()> {
    let end = Instant::now() + patience;
    loop {
        match done() {
            Err(_) if Instant::now() < end => sleep(Duration::from_millis(200)),
            result => return result,
        }
    }
}

/// Whether `look` finds nothing wrong. After a start the version gets the time to come up, and its
/// processes have to stay: a service that ended is started again and again.
pub(crate) fn healthy(
    patience: Duration,
    started: bool,
    look: impl Fn() -> Result<Vec<u32>>,
) -> bool {
    let look_twice = || {
        let first = look()?;
        sleep(patience / 120);
        if look()? == first {
            Ok(())
        } else {
            Err("a service started again".into())
        }
    };
    let found = if started {
        wait(patience, look_twice)
    } else {
        look().map(|_| ())
    };
    // What comes back says only which version failed.
    if let Err(why) = &found {
        eprintln!("⚠️  {why}");
    }
    found.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(path: &Path) -> Option<Part> {
        let mut names = path.iter().rev().skip(1).map(|name| name.to_string_lossy());
        let name = names.next()?.into_owned();
        let kept = names.next()? != "old";
        Some(Part { name, kept })
    }

    fn program(id: u32, parent: u32, path: &str) -> os::Program {
        let path = path.into();
        os::Program { id, parent, path }
    }

    #[test]
    fn only_a_session_of_somebody_else_is_in_the_way() {
        let update = [
            program(1, 0, "/bin/shell"),
            program(2, 1, "/old/client/ragon"),
            program(3, 2, "/0.9.13/client/ragon"),
            program(4, 0, "/0.9.13/node/ragon"),
            program(5, 4, "/0.9.13/client/ragon"),
            program(6, 0, "/old/client/ragon-rescue"),
        ];
        // 3 is the update itself, 2 has started it and waits for it, 5 belongs to a service.
        no_session(&[4], &[], part, &update, 3).unwrap();
        let why = no_session(&[], &[], part, &update, 3).unwrap_err();
        assert!(why.contains("process 5"), "{why}");
        // A person's own session started the update.
        let mut nested = update;
        nested[0] = program(1, 0, "/0.9.13/client/ragon");
        let why = no_session(&[4], &[], part, &nested, 3).unwrap_err();
        assert!(why.contains("process 1)"), "{why}");
        nested[0] = program(1, 0, "/bin/shell");
        nested[1] = program(2, 1, "/0.9.12/client/ragon");
        let why = no_session(&[4], &[], part, &nested, 3).unwrap_err();
        assert!(why.contains("process 2)"), "{why}");
    }

    /// Tracker #1956: an undo takes away the guard of a service and then the record. A start that looked
    /// just before that is not refused for a missing record.
    #[test]
    fn a_start_during_the_undo_starts_the_old_program() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let layout = Layout {
            generations: root.join("generations"),
            state: root.join("state"),
            install_lock: root.join("lock"),
            reserve_bytes: 0,
            old: Vec::new(),
        };
        let saved = layout.state.join("services").join("ragon-node.saved");
        fs::create_dir_all(saved.parent().unwrap()).unwrap();
        // Only whether it is there counts here; the last case reads it.
        let record = || fs::write(layout.record(), "no record").unwrap();
        let undone_meanwhile = || {
            fs::remove_file(layout.record()).unwrap();
            entry(&layout)
        };

        record();
        assert_eq!(
            to_start_by(&layout, &saved, undone_meanwhile),
            Ok(None),
            "undone after the first look"
        );
        assert_eq!(to_start(&layout, &saved), Ok(None), "undone before it");

        record();
        fs::write(&saved, "").unwrap();
        let refused = to_start_by(&layout, &saved, undone_meanwhile);
        assert!(
            refused.is_err_and(|why| why.contains("missing")),
            "the guard is still on, so no undo took the record"
        );
        fs::remove_file(&saved).unwrap();

        record();
        assert!(
            to_start(&layout, &saved).is_err(),
            "a record that cannot be read is there"
        );
    }
}
