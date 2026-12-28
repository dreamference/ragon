//! The guarded services of Windows while an update or a rollback stops and starts them (§7 of the spec,
//! tracker #217). What a Mac needs as well is in `stopping.rs`.

use crate::command_line::{below, words};
use crate::files::at;
use crate::machine::Running;
use crate::record::Entry;
use crate::services::{Entries, lock_file, moved, old_path};
use crate::stopping::{self, Part, answers};
use crate::{Layout, Result, os};
use std::fs::File;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

pub(crate) struct Control<'a> {
    pub layout: &'a Layout,
    pub entries: Entries<'a>,
    /// How long a service may take to stop, and a version to answer: it may load the model.
    pub patience: Duration,
}

/// One guarded service of this machine.
struct Guarded {
    name: String,
    /// Its own command line, with the old paths.
    args: Vec<String>,
    disabled: bool,
    now: Running,
}

impl Control<'_> {
    /// The services that a rollback stops, and starts again. One that failed is among them: it should
    /// run, and the other version may be the cure.
    pub fn loaded(&self) -> Result<Vec<String>> {
        let running = self.all()?.into_iter().filter(Guarded::should_run);
        Ok(running.map(|service| service.name).collect())
    }

    /// Whether the model is loaded now, so that it loads again.
    pub fn model(&self) -> Result<bool> {
        let mut running = self.all()?.into_iter().filter(Guarded::should_run);
        Ok(running.any(|service| stopping::is_node(&service.args)))
    }

    /// Names a job, or a session of a person, that a stop would end.
    pub fn busy(&self) -> Result<()> {
        let mut own = Vec::new();
        for service in self.all()? {
            if stopping::is_node(&service.args) {
                stopping::no_job(&service.args)?;
            }
            if let Running::Yes(id) = service.now {
                own.push(id);
            }
        }
        let all = os::programs().map_err(|error| format!("the running programs: {error}"))?;
        stopping::no_session(&own, &[], |path| self.part(path), &all, std::process::id())
    }

    /// A service that is disabled could be stopped, but not started again.
    pub fn can_return(&self) -> Result<()> {
        match self
            .all()?
            .iter()
            .find(|service| service.should_run() && service.disabled)
        {
            None => Ok(()),
            Some(service) => Err(format!(
                "{} runs although it is disabled, so it would not start again; nothing was stopped",
                service.name
            )),
        }
    }

    /// Stop what runs. Repeatable.
    pub fn stop(&self) -> Result<()> {
        stopping::will_stop(self.layout, self.loaded()?)?;
        stopping::wait(self.patience, || {
            let mut left = Ok(());
            for service in self.all()? {
                if !matches!(service.now, Running::No | Running::Failed) {
                    // Also refused by one that is still starting, or already on its way out.
                    let asked = self.entries.services.stop(&service.name);
                    let why = asked
                        .err()
                        .map_or_else(String::new, |why| format!(": {why}"));
                    left = Err(format!("{} did not stop{why}", service.name));
                } else if self.is_locked(&service.name)? {
                    left = Err(format!("{} did not end", service.name));
                }
            }
            left
        })
    }

    /// Start what [`Control::stop`] stopped, in the version of the generation `folder`. The admission
    /// ends with the returned file.
    pub fn start(&self, folder: &Path) -> Result<File> {
        let admission = stopping::admit(self.layout, folder)?;
        self.start_stopped()?;
        Ok(admission)
    }

    /// Start them in the version that the record names. While rollback is set up or that is undone, that is
    /// the one at the old paths.
    pub fn start_stopped(&self) -> Result<()> {
        let stopped = stopping::stopped(self.layout)?.unwrap_or_default();
        for service in self.all()? {
            if stopped.contains(&service.name) && !matches!(service.now, Running::Yes(_)) {
                self.entries
                    .services
                    .start(&service.name)
                    .map_err(|why| format!("{} did not start: {why}", service.name))?;
            }
        }
        Ok(())
    }

    /// Whether the version `entry` works: its programs start, and every service of it runs, the
    /// model server with an answer. After a start it gets the time to come up, and has to stay.
    pub fn healthy(&self, entry: &Entry, started: bool) -> bool {
        stopping::healthy(self.patience, started, || self.look(entry))
    }

    /// The process of every service that should run, or what is wrong.
    fn look(&self, entry: &Entry) -> Result<Vec<u32>> {
        let stopped = stopping::stopped(self.layout)?;
        let mut processes = Vec::new();
        for service in self.all()? {
            let expected = stopped
                .as_ref()
                .map_or(service.should_run(), |names| names.contains(&service.name));
            if !expected {
                continue;
            }
            let Running::Yes(id) = service.now else {
                return Err(format!("{} does not run", service.name));
            };
            if !self.is_locked(&service.name)? {
                return Err(format!("{} runs without its lock", service.name));
            }
            if stopping::is_node(&service.args) {
                let args = service
                    .args
                    .iter()
                    .map(|arg| moved(self.layout, entry, arg));
                let args = args.collect::<Result<_>>()?;
                answers(&mut stopping::status_of_node(args))?;
            }
            processes.push(id);
        }
        for (part, program) in [("client", "ragon.exe"), ("node", r"bin\ragon.exe")] {
            if let Some(folder) = self.layout.part(entry, part) {
                answers(Command::new(folder.join(program)).arg("--version"))?;
            }
        }
        Ok(processes)
    }

    fn all(&self) -> Result<Vec<Guarded>> {
        let mut found = Vec::new();
        for (name, command, disabled) in self.entries.guarded()? {
            let now = self.entries.services.running(&name)?;
            let args = words(&command).unwrap_or_default();
            found.push(Guarded {
                name,
                args,
                disabled,
                now,
            });
        }
        Ok(found)
    }

    fn is_locked(&self, name: &str) -> Result<bool> {
        let path = lock_file(&self.layout.state, name);
        // Not as the services open it: one that starts right now would find it in use.
        match os::open_not_followed(&path) {
            Ok(_) => Ok(false),
            Err(error) if os::is_in_use(&error) => Ok(true),
            Err(error) => Err(at(&path, error)),
        }
    }

    fn part(&self, program: &Path) -> Option<Part> {
        let generations = self.layout.generations.as_path();
        let kept = |path: &Path, generations: &Path| {
            let rest = below(generations.to_str()?, path.to_str()?)?;
            Some(rest.split(['\\', '/']).nth(1)?.to_string())
        };
        let real = || {
            kept(
                &program.canonicalize().ok()?,
                &generations.canonicalize().ok()?,
            )
        };
        if let Some(name) = kept(program, generations).or_else(real) {
            return Some(Part { name, kept: true });
        }
        let (name, _) = old_path(self.layout, program.to_str()?)?;
        Some(Part {
            name: name.into(),
            kept: false,
        })
    }
}

impl Guarded {
    fn should_run(&self) -> bool {
        self.now != Running::No
    }
}
