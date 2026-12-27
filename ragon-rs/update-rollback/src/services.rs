//! The guarded service entries of Windows (§7 of the spec, tracker #1253). A service whose program is at an
//! old path starts `ragon-rescue --start=<service> -- <its own command line>` instead. That takes the lock
//! of the service, asks the record, and starts the program of the right version.
//!
//! No Windows program can become another one, so `ragon-rescue` stays as its parent. The service manager
//! lets a child of the program that it started be the service: that is how it runs one under a debugger.
//! It then watches the child, sends the stops there and starts the service again when it dies. It writes
//! one warning (7039) into the system log at each such start.

use crate::command_line::{below, names, words};
use crate::files::{self, at};
use crate::machine::{Service, Services};
use crate::record::{Entry, check_id, entry};
use crate::stopping::admitted;
use crate::{Layout, Result, os};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// The end of the name under which the command line of a guarded service is written down.
const SAVED: &str = "service";
/// A service has stopped for the service manager a moment before its program has ended. The manager
/// itself waits 30 seconds for a start.
const PATIENCE: Duration = Duration::from_secs(10);

pub(crate) struct Entries<'a> {
    pub layout: &'a Layout,
    pub rescue: &'a Path,
    pub services: &'a dyn Services,
}

impl Entries<'_> {
    /// Finds a service that cannot be guarded, and changes nothing.
    pub fn check(&self) -> Result<()> {
        self.unguarded().map(|_| ())
    }

    /// Guard every service. The original is saved first, so an interrupted run can be repeated or undone.
    pub fn guard(&self) -> Result<()> {
        self.unguarded()?
            .iter()
            .try_for_each(|found| self.guard_service(found))
    }

    /// Guard the one service `name`, which was made after the set-up. Whether it is guarded now; `false`
    /// for one that starts no installed program. When it fails, the service is as it was.
    pub fn guard_one(&self, name: &str) -> Result<bool> {
        let open = self.unguarded()?;
        if let Some(found) = open
            .iter()
            .find(|service| service.name.eq_ignore_ascii_case(name))
        {
            return self.guard_service(found).map(|()| true).inspect_err(|_| {
                // Without this, a service that starts as before would count as one that somebody changed.
                let _ = files::forget(&saved_file(&self.layout.state, &found.name));
            });
        }
        Ok(self
            .guarded()?
            .iter()
            .any(|(guarded, ..)| guarded.eq_ignore_ascii_case(name)))
    }

    fn guard_service(&self, found: &Service) -> Result<()> {
        let folder = self.folder();
        files::make_folder(&folder).map_err(|error| at(&folder, error))?;
        let saved = saved_file(&self.layout.state, &found.name);
        files::atomic_write(&saved, found.command.as_bytes()).map_err(|error| at(&saved, error))?;
        let lock = lock_file(&self.layout.state, &found.name);
        files::open_to_give(&lock)
            .and_then(|file| os::lock_belongs_to(&file, &found.account))
            .map_err(|error| at(&lock, error))?;
        let guarded = self.with_guard(&found.name, &found.command);
        self.services.set(&found.name, &guarded)
    }

    /// Put back what was there. A service that somebody removed or changed since stays as it is.
    pub fn restore(&self) -> Result<()> {
        let now = self.services.all()?;
        for (name, original) in self.originals()? {
            if now
                .iter()
                .any(|now| now.name == name && now.command == self.with_guard(&name, &original))
            {
                self.services.set(&name, &original)?;
            }
            files::forget(&saved_file(&self.layout.state, &name))?;
        }
        Ok(())
    }

    /// Every service that names an old path starts through its guard, unchanged, and its program is there.
    pub fn verify(&self) -> Result<()> {
        if let Some(open) = self.unguarded()?.first() {
            return Err(format!(
                "the service {} starts without asking the update record",
                open.name
            ));
        }
        let now = self.services.all()?;
        for (name, original) in self.originals()? {
            let wanted = self.with_guard(&name, &original);
            if !now
                .iter()
                .any(|now| now.name == name && now.command == wanted)
            {
                return Err(format!(
                    "the start of the service {name} was changed or removed"
                ));
            }
            let args = words(&original).unwrap_or_default();
            let program = args
                .first()
                .map(|program| moved(self.layout, &entry(self.layout)?, program));
            let program = program.transpose()?.unwrap_or_default();
            if !Path::new(&program).is_file() {
                return Err(format!(
                    "the service {name} cannot start: {program} is missing"
                ));
            }
        }
        Ok(())
    }

    /// The services that name an old path and have no guard. One that cannot get one is an error.
    fn unguarded(&self) -> Result<Vec<Service>> {
        let mut found = self.services.all()?;
        found.retain(|service| !service.command.starts_with(&self.guard_of(&service.name)));
        let mut open = Vec::new();
        for service in found {
            let args = words(&service.command).unwrap_or_default();
            let named = self.names_old(&service.command)
                || self.names_old(&os::expanded(&service.command))
                || args.iter().any(|arg| self.is_old(arg));
            if !named {
                continue;
            }
            self.can_be_guarded(&service, &args)
                .map_err(|why| format!("the service {} cannot be guarded: {why}", service.name))?;
            open.push(service);
        }
        open.sort_by(|one, other| one.name.cmp(&other.name));
        Ok(open)
    }

    fn can_be_guarded(&self, service: &Service, args: &[String]) -> Result<()> {
        check_id(&service.name)?;
        if !service.alone {
            return Err("it shares its program with other services".into());
        }
        // A whole word that is an old path can be moved to a generation; an old path anywhere else would
        // start the old files.
        let mut rest = service.command.clone();
        for arg in args.iter().filter(|arg| self.is_old(arg)) {
            rest = rest.replacen(arg.as_str(), "", 1);
        }
        let moves = args.first().is_some_and(|program| self.is_old(program))
            && !self.names_old(&rest)
            && !self.names_old(&os::expanded(&rest));
        // `ragon-rescue` has to receive the same words.
        let guarded = words(&self.with_guard(&service.name, &service.command));
        if !moves || guarded.is_none_or(|words| words.get(3..) != Some(args)) {
            return Err(
                "it names an installed program in a way that no version can replace".into(),
            );
        }
        Ok(())
    }

    fn is_old(&self, word: &str) -> bool {
        old_path(self.layout, word).is_some()
    }

    fn names_old(&self, text: &str) -> bool {
        self.layout
            .old
            .iter()
            .any(|old| names(&old.path.to_string_lossy(), text))
    }

    /// The services that start through their guard, each with its own command line, and whether it is
    /// disabled.
    pub fn guarded(&self) -> Result<Vec<(String, String, bool)>> {
        let now = self.services.all()?;
        let mut found = Vec::new();
        for (name, command) in self.originals()? {
            let now = now
                .iter()
                .find(|now| now.name == name && now.command == self.with_guard(&name, &command));
            if let Some(disabled) = now.map(|now| now.disabled) {
                found.push((name, command, disabled));
            }
        }
        Ok(found)
    }

    /// The home folders of the accounts of the guarded services.
    pub fn homes(&self) -> Result<Vec<PathBuf>> {
        let now = self.services.all()?;
        let mut homes = Vec::new();
        for (name, ..) in self.guarded()? {
            for service in now.iter().filter(|now| now.name == name) {
                homes.extend(self.services.home(&service.account)?);
            }
        }
        homes.sort();
        homes.dedup();
        Ok(homes)
    }

    fn guard_of(&self, name: &str) -> String {
        format!("\"{}\" --start={name} -- ", self.rescue.display())
    }

    fn with_guard(&self, name: &str, command: &str) -> String {
        format!("{}{command}", self.guard_of(name))
    }

    fn folder(&self) -> PathBuf {
        self.layout.state.join("services")
    }

    fn originals(&self) -> Result<Vec<(String, String)>> {
        let folder = self.folder();
        let items = match fs::read_dir(&folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            items => items.map_err(|error| at(&folder, error))?,
        };
        let mut found = Vec::new();
        for item in items {
            let path = item.map_err(|error| at(&folder, error))?.path();
            if path.extension().is_some_and(|end| end == SAVED) {
                let command = fs::read_to_string(&path).map_err(|error| at(&path, error))?;
                let name = path.file_stem().unwrap_or_default().to_string_lossy();
                found.push((name.into_owned(), command));
            }
        }
        found.sort();
        Ok(found)
    }
}

/// The lock of a service. It stays when the guard is taken away.
pub(crate) fn lock_file(state: &Path, name: &str) -> PathBuf {
    state.join("services").join(format!("{name}.lock"))
}

fn saved_file(state: &Path, name: &str) -> PathBuf {
    state.join("services").join(format!("{name}.{SAVED}"))
}

/// `ragon-rescue --start=<service> -- <command line>`, in the account of the service. Returns the exit
/// code of the service, or why it was not started.
pub(crate) fn start(layout: &Layout, name: &str, args: &[&str]) -> Result<i32> {
    run(layout, name, args).map_err(|why| format!("{name} was not started: {why}"))
}

fn run(layout: &Layout, name: &str, args: &[&str]) -> Result<i32> {
    check_id(name)?;
    let lock = take(&lock_file(&layout.state, name))?;
    // The set-up was undone: the program is at its old path, which never changed.
    let undone = !layout.record().exists() && !saved_file(&layout.state, name).exists();
    // Read once, so all of it is from one version.
    let entry = if undone {
        Entry::Old
    } else {
        entry(layout).or_else(|why| {
            // This start is part of the update or rollback that is unfinished.
            admitted(layout).map(Entry::Generation).ok_or(why)
        })?
    };
    let args = args
        .iter()
        .map(|arg| moved(layout, &entry, arg))
        .collect::<Result<Vec<_>>>()?;
    let (program, args) = args.split_first().ok_or("no program was named")?;
    let search = std::env::var("PATH").ok().map(|search| {
        let folders = search
            .split(';')
            .map(|folder| moved(layout, &entry, folder).unwrap_or_else(|_| folder.into()));
        folders.collect::<Vec<_>>().join(";")
    });
    // The lock is free only when both this program and the service have ended.
    let ran = os::end_with_this_program()
        .and_then(|()| os::inherit(&lock))
        .and_then(|()| {
            Command::new(program)
                .args(args)
                .envs(search.map(|search| ("PATH", search)))
                .status()
        });
    let status = ran.map_err(|error| format!("{program}: {error}"))?;
    Ok(status.code().unwrap_or(1))
}

fn take(path: &Path) -> Result<fs::File> {
    let until = Instant::now() + PATIENCE;
    loop {
        match os::open_alone(path) {
            Ok(lock) => return Ok(lock),
            Err(error) if !os::is_in_use(&error) => return Err(at(path, error)),
            Err(_) if Instant::now() > until => return Err("it runs already".into()),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// An old path as the same path in the installed generation, and any other word as it is.
pub(crate) fn moved(layout: &Layout, entry: &Entry, word: &str) -> Result<String> {
    let (Entry::Generation(folder), Some((name, rest))) = (entry, old_path(layout, word)) else {
        return Ok(word.into());
    };
    let path = folder.join(name);
    let path = if rest.is_empty() {
        path
    } else {
        path.join(rest)
    };
    path.into_os_string()
        .into_string()
        .map_err(|path| format!("{} is not text", path.display()))
}

/// The command line that starts the installed version of the program at an old path, or `None` for a
/// program of no old path.
pub(crate) fn installed(layout: &Layout, program: &str) -> Result<Option<Vec<String>>> {
    if old_path(layout, program).is_none() {
        return Ok(None);
    }
    Ok(Some(vec![moved(layout, &entry(layout)?, program)?]))
}

/// The part that holds the path `word`, and the path below that part. A link into a part counts as well:
/// `C:\Ragon\bin` is one.
pub(crate) fn old_path<'a>(layout: &'a Layout, word: &str) -> Option<(&'a str, String)> {
    let path = Path::new(word);
    if !path.is_absolute() {
        return None;
    }
    let find = |path: &str, real: bool| {
        layout.old.iter().find_map(|old| {
            let part = if real {
                old.path.canonicalize().ok()?
            } else {
                old.path.clone()
            };
            let rest = below(part.to_str()?, path)?;
            Some((old.name.as_str(), rest.to_string()))
        })
    };
    find(word, false).or_else(|| find(path.canonicalize().ok()?.to_str()?, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::Running;
    use std::cell::RefCell;

    /// One service, which nobody starts.
    struct One(RefCell<Service>);

    impl Services for One {
        fn all(&self) -> Result<Vec<Service>> {
            Ok(vec![self.0.borrow().clone()])
        }
        fn set(&self, _name: &str, command: &str) -> Result<()> {
            self.0.borrow_mut().command = command.into();
            Ok(())
        }
        fn running(&self, _name: &str) -> Result<Running> {
            Ok(Running::No)
        }
        fn start(&self, _name: &str) -> Result<()> {
            Ok(())
        }
        fn stop(&self, _name: &str) -> Result<()> {
            Ok(())
        }
        fn home(&self, _account: &str) -> Result<Option<PathBuf>> {
            Ok(None)
        }
    }

    #[test]
    fn a_lock_with_another_name_is_given_to_no_command_line() {
        let root = tempfile::tempdir().unwrap();
        let layout = Layout {
            generations: root.path().join("generations"),
            state: root.path().join("state"),
            install_lock: root.path().join("install.lock"),
            reserve_bytes: 0,
            old: vec![crate::Old::new(root.path().join("old"), "client")],
        };
        let one = One(RefCell::new(Service {
            name: "x".into(),
            command: format!("\"{}\"", root.path().join("old\\ragon.exe").display()),
            account: "LocalSystem".into(),
            alone: true,
            disabled: false,
        }));
        let entries = Entries {
            layout: &layout,
            rescue: &root.path().join("ragon-rescue.exe"),
            services: &one,
        };
        let lock = lock_file(&layout.state, "x");
        files::only_one_name_is_given(&lock, || entries.guard());
    }
}
