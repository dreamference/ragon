//! The guarded launchd services of a Mac while an update or a rollback stops and starts them (§7 of the
//! spec, tracker #1252). Nothing here needs the launcher.
//!
//! Between the stop and the new record every guarded entry refuses, whoever starts it. The services of
//! the version under test start through the same entries, so [`Services::start`] admits that one
//! generation in a file, whose lock it holds for as long as this program lives.

use crate::boot::{Tool, is_off};
use crate::entries::{Entries, Original};
use crate::files::{self, at};
use crate::record::{Record, State};
use crate::{Layout, Result, os};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// No program needs longer to say its version.
const ANSWER: Duration = Duration::from_secs(30);
/// Programs of the client or of the desktop app; the node's own are services.
const SESSIONS: [&str; 2] = ["client", "app"];

pub(crate) struct Services<'a> {
    pub layout: &'a Layout,
    pub entries: Entries<'a>,
    pub tool: Tool,
    /// The user in front of this Mac, whose session runs the agents.
    pub session: Option<u32>,
    /// How long a service may take to stop, and a version to answer: it may load the model.
    pub patience: Duration,
}

/// One guarded service of this Mac.
struct Service {
    label: String,
    file: PathBuf,
    /// Its own command line, with the old paths.
    args: Vec<String>,
    /// `system`, or `gui/<user>` for an agent.
    domain: String,
}

impl Service {
    fn target(&self) -> String {
        format!("{}/{}", self.domain, self.label)
    }

    /// It runs the model server, and the queue of jobs.
    fn is_node(&self) -> bool {
        self.args.windows(2).any(|two| two == ["server", "run"])
    }

    fn value(&self, option: &str) -> Option<&str> {
        let at = self.args.iter().position(|arg| arg == option)?;
        self.args.get(at + 1).map(String::as_str)
    }
}

impl Services<'_> {
    /// The services that a rollback stops.
    pub fn loaded(&self) -> Result<Vec<String>> {
        let running = self.running()?;
        Ok(running.into_iter().map(|service| service.label).collect())
    }

    /// Whether the model is loaded now, so that it loads again.
    pub fn model(&self) -> Result<bool> {
        Ok(self.running()?.iter().any(Service::is_node))
    }

    /// Names a job, or a session of a person, that a stop would end.
    pub fn busy(&self) -> Result<()> {
        let services = self.all()?;
        for service in services.iter().filter(|service| service.is_node()) {
            if let Some(folder) = service.value("--jobs-dir")
                && let Some(job) = unfinished_job(Path::new(folder))?
            {
                return Err(format!(
                    "The job {job} is running or queued on this node; try again when it has finished. Nothing was changed."
                ));
            }
        }
        let mut own = Vec::new();
        for service in &services {
            own.extend(self.print(service)?.as_deref().and_then(process));
        }
        let all = os::programs().map_err(|error| format!("the running programs: {error}"))?;
        for program in &all {
            let this = program.id == std::process::id();
            if this || !self.is_session(&program.path) {
                continue;
            }
            // What a service started ends with it.
            let mut id = program.id;
            for _ in 0..64 {
                if own.contains(&id) {
                    break;
                }
                id = all
                    .iter()
                    .find(|other| other.id == id)
                    .map_or(0, |other| other.parent);
            }
            if !own.contains(&id) {
                return Err(format!(
                    "{} is running (process {}); close it first. Nothing was changed.",
                    program.path.display(),
                    program.id
                ));
            }
        }
        Ok(())
    }

    /// A service that is switched off could be stopped, but not started again.
    pub fn can_return(&self) -> Result<()> {
        for service in self.running()? {
            if is_off(
                &(self.tool)(&["print-disabled", &service.domain])?,
                &service.label,
            ) {
                return Err(format!(
                    "{} runs although it is switched off, so it would not start again; nothing was stopped",
                    service.label
                ));
            }
        }
        Ok(())
    }

    /// Stop what runs and write it down first, because only that is started again. Repeatable: after an
    /// interruption the earlier list still counts.
    pub fn stop(&self) -> Result<()> {
        let mut stopped = self.stopped()?.unwrap_or_default();
        let running = self.running()?;
        for service in &running {
            if !stopped.contains(&service.label) {
                stopped.push(service.label.clone());
            }
        }
        let list = self.list();
        let folder = list.parent().unwrap_or(&self.layout.state);
        fs::create_dir_all(folder).map_err(|error| at(folder, error))?;
        let bytes = serde_json::to_vec(&stopped).map_err(|error| error.to_string())?;
        files::atomic_write(&list, &bytes).map_err(|error| at(&list, error))?;
        for service in &running {
            // It also fails when the service is still on its way out. What follows is what counts.
            let _ = (self.tool)(&["bootout", &service.target()]);
        }
        let services = self.all()?;
        self.wait(|| {
            for service in &services {
                if self.print(service)?.is_some() || self.is_locked(service)? {
                    return Err(format!("{} did not stop", service.label));
                }
            }
            Ok(())
        })
    }

    /// Start what [`Services::stop`] stopped, in the version of the generation `folder`. The admission
    /// ends with the returned file.
    pub fn start(&self, folder: &Path) -> Result<File> {
        let admission = self
            .admit(folder)
            .map_err(|error| at(&admission(self.layout), error))?;
        let stopped = self.stopped()?.unwrap_or_default();
        for service in self.all()? {
            if !stopped.contains(&service.label) {
                continue;
            }
            let file = service.file.to_string_lossy();
            if let Err(why) = (self.tool)(&["bootstrap", &service.domain, &file])
                && self.print(&service)?.is_none()
            {
                return Err(format!("{} did not start: {why}", service.label));
            }
        }
        Ok(admission)
    }

    /// A new file every time: nobody can hold a lock on it already.
    fn admit(&self, folder: &Path) -> std::io::Result<File> {
        let path = admission(self.layout);
        let new = path.with_extension("new");
        fs::create_dir_all(path.parent().unwrap_or(&path))?;
        match fs::remove_file(&new) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let mut file = File::create_new(&new)?;
        file.lock()?;
        file.write_all(folder.file_name().unwrap_or_default().as_encoded_bytes())?;
        os::publish(&new)?;
        fs::rename(&new, &path)?;
        Ok(file)
    }

    /// Whether the version in `folder` works: its programs start, and every service of it runs, the
    /// model server with an answer. After a start it gets the time to come up, and has to stay.
    pub fn healthy(&self, folder: &Path, started: bool) -> bool {
        if !started {
            return self.look(folder).is_ok();
        }
        self.wait(|| {
            let first = self.look(folder)?;
            sleep(self.patience / 120);
            // launchd starts a service that ended again and again.
            if self.look(folder)? == first {
                Ok(())
            } else {
                Err("a service started again".into())
            }
        })
        .is_ok()
    }

    /// The process of every service that should run, or what is wrong.
    fn look(&self, folder: &Path) -> Result<Vec<u32>> {
        let expected = self.stopped()?;
        let mut processes = Vec::new();
        for service in self.all()? {
            let state = self.print(&service)?;
            if !expected
                .as_ref()
                .map_or(state.is_some(), |labels| labels.contains(&service.label))
            {
                continue;
            }
            let running = state.as_deref().and_then(process);
            let id = running.ok_or_else(|| format!("{} does not run", service.label))?;
            if !self.is_locked(&service)? {
                return Err(format!("{} runs without its lock", service.label));
            }
            if service.is_node() {
                let mut args = crate::entries::resolve(
                    self.layout,
                    &crate::Entry::Generation(folder.into()),
                    &service.args,
                );
                if let Some(at) = args.windows(2).position(|two| two == ["server", "run"]) {
                    args[at + 1] = "status".into();
                    // What follows is the command line of the engine.
                    args.truncate(
                        args.iter()
                            .position(|arg| arg == "--")
                            .unwrap_or(args.len()),
                    );
                }
                answers(Command::new(&args[0]).args(&args[1..]))?;
            }
            processes.push(id);
        }
        for part in ["client", "node"] {
            let program = folder.join(part).join("ragon");
            if folder.join(part).exists() {
                answers(Command::new(&program).arg("--version"))?;
            }
        }
        Ok(processes)
    }

    /// The record is settled: every entry asks it again.
    pub fn open(&self) {
        // Neither counts without an unfinished record, and the next stop writes both again.
        let _ = files::forget(&admission(self.layout));
        let _ = files::forget(&self.list());
    }

    fn all(&self) -> Result<Vec<Service>> {
        let mut found = Vec::new();
        for Original { label, args, file } in self.entries.guarded()? {
            let agent = file
                .parent()
                .is_some_and(|folder| folder.ends_with("LaunchAgents"));
            let domain = match (agent, self.session) {
                (false, _) => "system".into(),
                (true, Some(user)) => format!("gui/{user}"),
                // Nobody signed in, so no agent runs.
                (true, None) => continue,
            };
            found.push(Service {
                label,
                file,
                args,
                domain,
            });
        }
        Ok(found)
    }

    fn running(&self) -> Result<Vec<Service>> {
        let mut running = Vec::new();
        for service in self.all()? {
            if self.print(&service)?.is_some() {
                running.push(service);
            }
        }
        Ok(running)
    }

    /// What launchd knows about a service that is loaded.
    fn print(&self, service: &Service) -> Result<Option<String>> {
        match (self.tool)(&["print", &service.target()]) {
            Ok(text) => Ok(Some(text)),
            Err(why) if why.contains("Could not find") => Ok(None),
            Err(why) => Err(why),
        }
    }

    fn is_locked(&self, service: &Service) -> Result<bool> {
        let path = crate::entries::lock_file(&self.layout.state, &service.label);
        let lock = os::open_not_followed(&path).map_err(|error| at(&path, error))?;
        Ok(lock.try_lock().is_err())
    }

    fn is_session(&self, program: &Path) -> bool {
        if program
            .file_name()
            .is_some_and(|name| name == "ragon-rescue")
        {
            return false;
        }
        let kept = program
            .strip_prefix(&self.layout.generations)
            .ok()
            .and_then(|path| path.iter().nth(1));
        kept.is_some_and(|part| SESSIONS.iter().any(|name| part == *name))
            || self
                .layout
                .old
                .iter()
                .any(|old| SESSIONS.contains(&old.name.as_str()) && program.starts_with(&old.path))
    }

    fn list(&self) -> PathBuf {
        self.layout.state.join("services").join("stopped.json")
    }

    fn stopped(&self) -> Result<Option<Vec<String>>> {
        let path = self.list();
        match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|error| at(&path, error)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(at(&path, error)),
        }
    }

    fn wait(&self, mut done: impl FnMut() -> Result<()>) -> Result<()> {
        let end = Instant::now() + self.patience;
        loop {
            match done() {
                Err(_) if Instant::now() < end => sleep(Duration::from_millis(200)),
                result => return result,
            }
        }
    }
}

fn admission(layout: &Layout) -> PathBuf {
    layout.state.join("services").join("admitted")
}

/// The generation that an update or a rollback is testing right now, for a guarded entry. `None` when
/// the program that admitted it is gone.
pub(crate) fn admitted(layout: &Layout) -> Option<PathBuf> {
    let record = Record::read(layout).ok()??;
    if !matches!(record.state, State::Held | State::Checking) {
        return None;
    }
    let path = admission(layout);
    let file = os::open_not_followed(&path).ok()?;
    if !matches!(
        file.try_lock_shared(),
        Err(std::fs::TryLockError::WouldBlock)
    ) {
        return None;
    }
    let id = std::io::read_to_string(file).ok()?;
    [Some(record.installed), record.target]
        .into_iter()
        .flatten()
        .find(|generation| generation.id == id)
        .map(|generation| layout.generation(&generation.id))
}

/// The process of a running service, from what `launchctl print` says about it.
fn process(text: &str) -> Option<u32> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix("pid = "))
        .and_then(|id| id.parse().ok())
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
fn answers(command: &mut Command) -> Result<()> {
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
